/*
 *  SRP - Secure Reverse Proxy
 *  Copyright (C) 2026  SRP Team
 *
 *  This program is free software: you can redistribute it and/or modify
 *  it under the terms of the GNU Affero General Public License as
 *  published by the Free Software Foundation, either version 3 of the
 *  License, or (at your option) any later version.
 *
 *  This program is distributed in the hope that it will be useful,
 *  but WITHOUT ANY WARRANTY; without even the implied warranty of
 *  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
 *  GNU Affero General Public License for more details.
 *
 *  You should have received a copy of the GNU Affero General Public License
 *  along with this program.  If not, see <https://www.gnu.org/licenses/>.
 */

//! TCP ports that several proxies share. The server name in a client's TLS
//! `ClientHello` (SNI) decides which proxy gets the client.

use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    time::Duration,
};

use log::debug;
use shared::server_name::ServerName;
use thiserror::Error;
use tokio::{
    io::AsyncWriteExt,
    net::TcpStream,
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::JoinSet,
};

use crate::{
    client_hello::{ClientHelloError, read_client_hello},
    connection_limit::{ConnectionLimit, ConnectionPermit, LimitedListener},
    forward_tcp::TcpClient,
};

/// How long a client may take to send its `ClientHello`.
const CLIENT_HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// Clients per port whose server name is not known yet. Further ones wait in
/// the queue of the operating system, so silent clients cannot use up the
/// gateway's memory and file descriptors.
const MAX_UNIDENTIFIED_CLIENTS: usize = 1024;

/// Clients that wait for their proxy's forwarding loop.
const CLIENT_QUEUE: usize = 64;

/// Fatal TLS alert `unrecognized_name` (RFC 6066 §3). It lets the client show
/// a better error than "connection closed".
const UNRECOGNIZED_NAME_ALERT: [u8; 7] = [21, 3, 3, 0, 2, 2, 112];

#[derive(Debug, Error)]
pub(crate) enum JoinError {
    #[error(transparent)]
    Bind(#[from] io::Error),

    #[error("the server name {0} is already in use on this port")]
    NameTaken(ServerName),
}

#[derive(Debug, Error)]
enum RouteError {
    #[error(transparent)]
    ClientHello(#[from] ClientHelloError),

    #[error("no proxy for the server name {0}")]
    UnknownName(ServerName),

    #[error("the client sent no server name")]
    NoName,

    #[error("the proxy has just disconnected")]
    ProxyGone,
}

/// All shared ports of a gateway.
#[derive(Default)]
pub(crate) struct SharedPorts {
    /// Weak, because a port belongs to its members: it is closed as soon as
    /// the last [`SharedPortClients`] is dropped.
    ports: tokio::sync::Mutex<HashMap<SocketAddr, Weak<SharedPort>>>,
    connection_limit: Arc<ConnectionLimit>,
}

impl SharedPorts {
    pub(crate) fn new(connection_limit: Arc<ConnectionLimit>) -> Self {
        Self {
            ports: Default::default(),
            connection_limit,
        }
    }

    /// Receive the clients on `addr` that ask for one of `names`. Opens the
    /// port if no other proxy shares it yet.
    pub(crate) async fn join(
        &self,
        addr: SocketAddr,
        names: Vec<ServerName>,
    ) -> Result<SharedPortClients, JoinError> {
        let mut ports = self.ports.lock().await;
        ports.retain(|_, port| port.strong_count() > 0);

        let port = match ports.get(&addr).and_then(Weak::upgrade) {
            Some(port) => port,
            None => {
                let limit = Arc::clone(&self.connection_limit);
                let listener = LimitedListener::bind(addr, limit).await?;
                let port = Arc::new(SharedPort::new(listener));
                ports.insert(addr, Arc::downgrade(&port));
                port
            }
        };
        let clients = port.routes.add(&names)?;
        Ok(SharedPortClients {
            port,
            names,
            clients,
        })
    }
}

struct SharedPort {
    listener: LimitedListener,
    routes: Arc<Routes>,
    unidentified: Arc<Semaphore>,
    /// Reads the server names. Belongs to the port and not to a member, so
    /// a proxy that leaves does not take other proxies' clients with it.
    identifications: Mutex<JoinSet<()>>,
}

impl SharedPort {
    fn new(listener: LimitedListener) -> Self {
        Self {
            listener,
            routes: Arc::default(),
            unidentified: Arc::new(Semaphore::new(MAX_UNIDENTIFIED_CLIENTS)),
            identifications: Mutex::default(),
        }
    }

    async fn accept(&self) -> io::Result<UnidentifiedClient> {
        let place = Arc::clone(&self.unidentified)
            .acquire_owned()
            .await
            .map_err(io::Error::other)?;
        let (stream, peer, permit) = self.listener.accept().await?;
        Ok(UnidentifiedClient {
            stream,
            peer,
            permit,
            _place: place,
        })
    }

    /// Find out in the background which proxy the client belongs to.
    fn identify(&self, client: UnidentifiedClient) {
        let peer = client.peer;
        let routes = Arc::clone(&self.routes);
        let mut identifications = lock(&self.identifications);
        // Forget the finished ones (compare BUG-15).
        while identifications.try_join_next().is_some() {}
        identifications.spawn(async move {
            match tokio::time::timeout(CLIENT_HELLO_TIMEOUT, routes.dispatch(client)).await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => debug!("[sni] client {peer}: {}", shared::service::error_chain(&e)),
                Err(_) => debug!("[sni] client {peer}: no TLS ClientHello in time"),
            }
        });
    }
}

/// A client whose server name is not known yet.
struct UnidentifiedClient {
    stream: TcpStream,
    peer: SocketAddr,
    permit: ConnectionPermit,
    /// One of the [`MAX_UNIDENTIFIED_CLIENTS`] places.
    _place: OwnedSemaphorePermit,
}

/// Which proxy gets the clients for which server name.
#[derive(Default)]
struct Routes(Mutex<HashMap<ServerName, mpsc::Sender<TcpClient>>>);

impl Routes {
    /// Add all `names`, or none if one of them is taken.
    fn add(&self, names: &[ServerName]) -> Result<mpsc::Receiver<TcpClient>, JoinError> {
        let mut routes = lock(&self.0);
        if let Some(taken) = names.iter().find(|name| routes.contains_key(name)) {
            return Err(JoinError::NameTaken(taken.clone()));
        }
        let (sender, receiver) = mpsc::channel(CLIENT_QUEUE);
        routes.extend(names.iter().map(|name| (name.clone(), sender.clone())));
        Ok(receiver)
    }

    fn remove(&self, names: &[ServerName]) {
        let mut routes = lock(&self.0);
        for name in names {
            routes.remove(name);
        }
    }

    /// An exact name wins over a wildcard.
    fn find(&self, name: &ServerName) -> Option<mpsc::Sender<TcpClient>> {
        let routes = lock(&self.0);
        routes
            .get(name)
            .or_else(|| routes.get(&name.wildcard()?))
            .cloned()
    }

    async fn dispatch(&self, mut client: UnidentifiedClient) -> Result<(), RouteError> {
        let hello = read_client_hello(&mut client.stream).await?;
        let proxy = hello.server_name.as_ref().and_then(|name| self.find(name));
        let Some(proxy) = proxy else {
            // Only a courtesy: the client may already be gone.
            let _ = client.stream.write_all(&UNRECOGNIZED_NAME_ALERT).await;
            return Err(hello
                .server_name
                .map_or(RouteError::NoName, RouteError::UnknownName));
        };
        proxy
            .send(TcpClient {
                stream: client.stream,
                peer: client.peer,
                received: hello.received,
                permit: client.permit,
            })
            .await
            .map_err(|_| RouteError::ProxyGone)
    }
}

/// One proxy's share of a [`SharedPort`]. Dropping it frees the names.
pub(crate) struct SharedPortClients {
    port: Arc<SharedPort>,
    names: Vec<ServerName>,
    clients: mpsc::Receiver<TcpClient>,
}

impl SharedPortClients {
    /// Wait for the next client of this proxy.
    ///
    /// While they wait, the members of a port also accept connections for
    /// each other. So the port needs no task of its own, and it is closed at
    /// the moment the last member leaves.
    pub(crate) async fn accept(&mut self) -> io::Result<TcpClient> {
        loop {
            tokio::select! {
                Some(client) = self.clients.recv() => return Ok(client),
                accepted = self.port.accept() => {
                    self.port.identify(accepted?);
                }
            }
        }
    }
}

impl Drop for SharedPortClients {
    fn drop(&mut self) {
        self.port.routes.remove(&self.names);
    }
}

/// Lock `mutex`. No code panics while it holds one of these locks, and the
/// data would still be consistent if it did.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    fn names(names: &[&str]) -> Vec<ServerName> {
        names.iter().map(|name| name.parse().unwrap()).collect()
    }

    #[test]
    fn exact_names_win_over_wildcards() {
        let routes = Routes::default();
        let _wildcard = routes.add(&names(&["*.example.com"])).unwrap();
        let wildcard = routes.find(&names(&["www.example.com"])[0]).unwrap();
        let _app = routes.add(&names(&["app.example.com"])).unwrap();
        let app = routes.find(&names(&["app.example.com"])[0]).unwrap();

        assert!(!app.same_channel(&wildcard));
        assert!(routes.find(&names(&["example.com"])[0]).is_none());

        routes.remove(&names(&["app.example.com"]));
        let app = routes.find(&names(&["app.example.com"])[0]).unwrap();
        assert!(app.same_channel(&wildcard));
    }

    #[test]
    fn a_conflict_adds_no_name_at_all() {
        let routes = Routes::default();
        let _first = routes.add(&names(&["app.example.com"])).unwrap();

        let result = routes.add(&names(&["www.example.com", "app.example.com"]));
        assert!(
            matches!(result, Err(JoinError::NameTaken(name)) if name.to_string() == "app.example.com")
        );
        assert!(routes.find(&names(&["www.example.com"])[0]).is_none());
    }

    #[tokio::test]
    async fn the_port_is_open_as_long_as_it_has_members() {
        let ports = SharedPorts::default();
        let addr = std::net::TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();

        let app = ports.join(addr, names(&["app.example.com"])).await.unwrap();
        let www = ports.join(addr, names(&["www.example.com"])).await.unwrap();
        drop(app);
        assert!(TcpListener::bind(addr).await.is_err(), "port was closed");
        // The name is free again.
        let app = ports.join(addr, names(&["app.example.com"])).await.unwrap();

        drop((app, www));
        let _exclusive = TcpListener::bind(addr).await.expect("port is still open");
        let result = ports.join(addr, names(&["app.example.com"])).await;
        assert!(matches!(result, Err(JoinError::Bind(_))));
    }
}
