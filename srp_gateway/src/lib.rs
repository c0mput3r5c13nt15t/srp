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

//! `srp_gateway`: the public relay. Accepts proxies over QUIC, authenticates
//! them and exposes the port each proxy asks for (arc42 chapter 5).

use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use log::{debug, error, info, warn};
use quinn::{Connection, Endpoint, VarInt};
use shared::protocol::{
    self, CHANNEL_BINDING_LABEL, CHANNEL_BINDING_SIZE, ChannelBinding, GatewayResponse, Protocol,
    ProtocolError, ProxyConfigRequest,
};
use shared::{
    syslog::{EventKind, Syslog},
    traffic::{TunnelInfo, TunnelMonitor},
};
use thiserror::Error;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::UdpSocket,
    sync::{OwnedSemaphorePermit, Semaphore},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

mod auth;
mod client_hello;
mod connection_limit;
mod endpoint;
mod forward_tcp;
mod forward_udp;
mod permissions;
mod shared_port;

pub use auth::{AuthError, KeyError};
use auth::{KeyStore, authenticate_proxy};
use connection_limit::{ConnectionLimit, LimitedListener};
use endpoint::make_gateway_endpoint;
use forward_tcp::{TcpClients, forward_tcp};
use forward_udp::forward_udp;
use permissions::Permissions;
pub use permissions::{AllowedPorts, AllowedServerNames};
use shared_port::SharedPorts;

/// Proxy name → path of the proxy's public key.
pub type PublicKeys = HashMap<String, PathBuf>;

/// Errors that stop the gateway as a whole.
#[derive(Debug, Error)]
pub enum GatewayError {
    #[error("cannot read private key file {path:?}")]
    ReadPrivateKey {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("invalid private key in {path:?} (expected Ed25519, PKCS#8 PEM)")]
    InvalidPrivateKey {
        path: PathBuf,
        source: ed25519_dalek::pkcs8::Error,
    },

    #[error("failed to generate self-signed certificate")]
    Certificate(#[from] rcgen::Error),

    #[error("invalid TLS configuration")]
    Tls(#[from] rustls::Error),

    #[error("cannot bind QUIC endpoint")]
    Bind(#[source] std::io::Error),

    #[error("cannot determine local address of QUIC endpoint")]
    LocalAddr(#[source] std::io::Error),

    #[error("allowed_ports names the proxy {0:?}, which is not in pubkeys")]
    AllowedPortsForUnknownProxy(String),

    #[error("allowed_server_names names the proxy {0:?}, which is not in pubkeys")]
    AllowedServerNamesForUnknownProxy(String),

    #[error("cannot load proxy public keys")]
    Keys(#[from] KeyError),
}

/// Errors in the handshake with a single proxy. They end that proxy's
/// session, not the gateway.
#[derive(Debug, Error)]
enum HandshakeError {
    #[error("connection lost during handshake")]
    Connection(#[from] quinn::ConnectionError),

    #[error("authentication failed")]
    Auth(#[from] AuthError),

    #[error("config request of proxy {proxy:?} failed")]
    Config {
        proxy: String,
        source: ProtocolError,
    },

    #[error("cannot derive the TLS channel binding")]
    ChannelBinding,

    #[error("timed out after {0:?}")]
    Timeout(Duration),
}

impl HandshakeError {
    /// Report the failure to syslog. `reason` is one of a few fixed words, so
    /// that tools such as fail2ban can filter by it.
    fn report(&self, peer: SocketAddr, syslog: &Syslog) {
        let (reason, proxy, detail) = match self {
            Self::Auth(AuthError::Rejected(name)) => ("bad_credentials", Some(name), None),
            Self::Config {
                proxy,
                source: ProtocolError::Rejected(detail),
            } => ("exposure_rejected", Some(proxy), Some(detail)),
            Self::Config { proxy, .. } => ("protocol_error", Some(proxy), None),
            Self::Timeout(_) => ("timeout", None, None),
            Self::Auth(_) | Self::Connection(_) | Self::ChannelBinding => {
                ("protocol_error", None, None)
            }
        };
        syslog.send(EventKind::HandshakeFailed, |f| {
            f.value("peer", peer).value("reason", reason);
            if let Some(proxy) = proxy {
                f.text("proxy", proxy);
            }
            if let Some(detail) = detail {
                f.text("detail", detail);
            }
        });
    }
}

/// A bound gateway that is ready to accept proxies.
///
/// Binding and running are separate steps so that callers (e.g. tests) can
/// bind to port 0 and query the actual address with [`Gateway::local_addr`].
pub struct Gateway {
    endpoint: Endpoint,
    keys: Arc<KeyStore>,
    permissions: Permissions,
    handshake_timeout: Duration,
    /// One permit per connection that has not completed its handshake.
    pending_handshakes: Arc<Semaphore>,
    max_connections_per_client: usize,
    syslog: Syslog,
}

/// How long a connected proxy may take to authenticate and send its config
/// request (SEC-4).
pub const DEFAULT_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// How many connections may be in the handshake at the same time. Further
/// ones are refused, so strangers cannot use up the gateway's memory (SEC-4).
pub const DEFAULT_MAX_PENDING_HANDSHAKES: usize = 256;

/// How many TCP connections one client address may have open at the same time,
/// so that one client cannot use up the gateway's memory (SEC-12).
pub const DEFAULT_MAX_CONNECTIONS_PER_CLIENT: usize = 128;

impl Gateway {
    /// Load the gateway's private key and the proxies' public keys, and bind
    /// the QUIC endpoint the proxies connect to.
    pub fn bind(
        bind_addr: SocketAddr,
        private_key: &Path,
        pubkeys: PublicKeys,
    ) -> Result<Self, GatewayError> {
        let keys = KeyStore::load(&pubkeys)?;
        let endpoint = make_gateway_endpoint(bind_addr, private_key)?;
        Ok(Self {
            endpoint,
            keys: Arc::new(keys),
            permissions: Permissions::default(),
            handshake_timeout: DEFAULT_HANDSHAKE_TIMEOUT,
            pending_handshakes: Arc::new(Semaphore::new(DEFAULT_MAX_PENDING_HANDSHAKES)),
            max_connections_per_client: DEFAULT_MAX_CONNECTIONS_PER_CLIENT,
            syslog: Syslog::default(),
        })
    }

    /// Limit which ports the named proxies may expose (SEC-5). Proxies that
    /// are not named may expose any port.
    ///
    /// Fails for names without a public key: a typo would otherwise leave
    /// the proxy without a limit.
    pub fn with_allowed_ports(mut self, allowed: AllowedPorts) -> Result<Self, GatewayError> {
        if let Some(name) = allowed.keys().find(|name| !self.keys.contains(name)) {
            return Err(GatewayError::AllowedPortsForUnknownProxy(name.clone()));
        }
        self.permissions.ports = allowed;
        Ok(self)
    }

    /// Limit which server names the named proxies may use on shared ports
    /// (SEC-5). They can then no longer expose a whole port. Proxies that are
    /// not named may use any name.
    ///
    /// Fails for names without a public key, like
    /// [`Gateway::with_allowed_ports`].
    pub fn with_allowed_server_names(
        mut self,
        allowed: AllowedServerNames,
    ) -> Result<Self, GatewayError> {
        if let Some(name) = allowed.keys().find(|name| !self.keys.contains(name)) {
            return Err(GatewayError::AllowedServerNamesForUnknownProxy(
                name.clone(),
            ));
        }
        self.permissions.server_names = allowed;
        Ok(self)
    }

    /// Change the limit of simultaneous handshakes (default
    /// [`DEFAULT_MAX_PENDING_HANDSHAKES`]).
    pub fn with_max_pending_handshakes(mut self, max: usize) -> Self {
        self.pending_handshakes = Arc::new(Semaphore::new(max));
        self
    }

    /// Change the limit of simultaneous TCP connections per client address
    /// (default [`DEFAULT_MAX_CONNECTIONS_PER_CLIENT`]); 0 means no limit.
    pub fn with_max_connections_per_client(mut self, max: usize) -> Self {
        self.max_connections_per_client = max;
        self
    }

    /// Change the handshake timeout (default [`DEFAULT_HANDSHAKE_TIMEOUT`]).
    pub fn with_handshake_timeout(mut self, timeout: Duration) -> Self {
        self.handshake_timeout = timeout;
        self
    }

    /// Send events about tunnels and their traffic to `syslog`.
    pub fn with_syslog(mut self, syslog: Syslog) -> Self {
        self.syslog = syslog;
        self
    }

    /// The address the QUIC endpoint is bound to.
    pub fn local_addr(&self) -> Result<SocketAddr, GatewayError> {
        self.endpoint.local_addr().map_err(GatewayError::LocalAddr)
    }

    /// Accept and serve proxies until `shutdown` is cancelled.
    pub async fn run(self, shutdown: CancellationToken) -> Result<(), GatewayError> {
        info!("listening for proxies on {}/quic", self.local_addr()?);

        let connection_limit = Arc::new(ConnectionLimit::new(self.max_connections_per_client));
        let exposure = Arc::new(Exposure {
            permissions: self.permissions,
            shared_ports: SharedPorts::new(Arc::clone(&connection_limit)),
            connection_limit,
        });
        let mut tasks = JoinSet::new();
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => {
                    info!("shutdown received");
                    break;
                }

                incoming = self.endpoint.accept() => {
                    let Some(incoming) = incoming else {
                        break;
                    };
                    let Ok(pending) = Arc::clone(&self.pending_handshakes).try_acquire_owned()
                    else {
                        debug!("too many pending handshakes, refusing {}", incoming.remote_address());
                        incoming.refuse();
                        continue;
                    };
                    let keys = Arc::clone(&self.keys);
                    let exposure = Arc::clone(&exposure);
                    let shutdown = shutdown.clone();
                    let handshake_timeout = self.handshake_timeout;
                    let syslog = self.syslog.clone();
                    tasks.spawn(async move {
                        let connection = tokio::select! {
                            _ = shutdown.cancelled() => return,
                            connection = incoming => connection,
                        };
                        match connection {
                            Ok(connection) => {
                                serve_proxy(connection, &keys, &exposure, handshake_timeout, pending, syslog, shutdown).await
                            }
                            Err(e) => warn!("incoming connection failed: {e}"),
                        }
                    });
                }

                // Reap finished sessions, including failed handshakes (BUG-15).
                Some(res) = tasks.join_next(), if !tasks.is_empty() => {
                    if let Err(e) = res {
                        error!("task error: {e:?}");
                    }
                }
            }
        }

        while let Some(res) = tasks.join_next().await {
            if let Err(e) = res {
                error!("task error: {e:?}");
            }
        }

        self.endpoint.wait_idle().await;
        Ok(())
    }
}

/// Serve one connected proxy: handshake, then forward traffic until the
/// tunnel closes or `shutdown` is cancelled.
async fn serve_proxy(
    connection: Connection,
    keys: &KeyStore,
    exposure: &Exposure,
    handshake_timeout: Duration,
    pending: OwnedSemaphorePermit,
    syslog: Syslog,
    shutdown: CancellationToken,
) {
    info!("connection from {}", connection.remote_address());

    // SEC-4: a peer that never completes the handshake must not hold the
    // connection forever. BUG-5: nor may it delay shutdown.
    let handshake = tokio::select! {
        _ = shutdown.cancelled() => {
            connection.close(CLOSE_SHUTDOWN, b"gateway shutting down");
            return;
        }
        result = tokio::time::timeout(handshake_timeout, handshake(&connection, keys, exposure)) => {
            result.unwrap_or(Err(HandshakeError::Timeout(handshake_timeout)))
        }
    };
    let (proxy, request, exposed) = match handshake {
        Ok(established) => established,
        Err(e) => {
            let peer = connection.remote_address();
            warn!(
                "handshake with {peer} failed: {}",
                shared::service::error_chain(&e)
            );
            e.report(peer, &syslog);
            connection.close(CLOSE_HANDSHAKE_FAILED, b"handshake failed");
            return;
        }
    };

    drop(pending);

    let monitor = TunnelMonitor::start(
        syslog,
        TunnelInfo {
            proxy: &proxy,
            peer: connection.remote_address(),
            protocol: request.protocol,
            exposed: exposed_addr(&request),
            app: None,
        },
    );
    let forward = async {
        let connection = connection.clone();
        match exposed {
            Exposed::Tcp(clients) => forward_tcp(connection, clients, &monitor, shutdown).await,
            Exposed::Udp(socket) => forward_udp(connection, socket, &monitor, shutdown).await,
        }
    };
    let result = tokio::select! {
        result = forward => result,
        never = monitor.send_summaries() => match never {},
    };
    monitor.finish(&connection);
    if let Err(e) = result {
        error!("forwarding error: {e:#}");
    }
}

/// QUIC application close codes used by the gateway.
const CLOSE_SHUTDOWN: VarInt = VarInt::from_u32(0);
const CLOSE_HANDSHAKE_FAILED: VarInt = VarInt::from_u32(1);

/// What the gateway needs to open the port a proxy asks for.
struct Exposure {
    permissions: Permissions,
    shared_ports: SharedPorts,
    connection_limit: Arc<ConnectionLimit>,
}

/// The port the gateway opened for a proxy.
enum Exposed {
    Tcp(TcpClients),
    Udp(UdpSocket),
}

/// Run the control handshake (authentication, then config request) with a
/// freshly connected proxy. On success, returns the proxy's name and its
/// request; the requested port is already bound.
async fn handshake(
    connection: &Connection,
    keys: &KeyStore,
    exposure: &Exposure,
) -> Result<(String, ProxyConfigRequest, Exposed), HandshakeError> {
    let binding = channel_binding(connection)?;
    let (mut send, mut recv) = connection.accept_bi().await?;
    let auth = authenticate_proxy(&mut recv, &mut send, keys, &binding).await;
    if auth.is_err() {
        deliver(send).await;
    }
    let name = auth?;
    info!(
        "proxy {name} at {} authenticated",
        connection.remote_address()
    );

    let (mut send, mut recv) = connection.accept_bi().await?;
    let result = expose_requested_port(&mut recv, &mut send, &name, exposure).await;
    if result.is_err() {
        deliver(send).await;
    }
    match result {
        Ok((request, exposed)) => Ok((name, request, exposed)),
        Err(source) => Err(HandshakeError::Config {
            proxy: name,
            source,
        }),
    }
}

/// The address the proxy asks the gateway to open.
fn exposed_addr(request: &ProxyConfigRequest) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(request.expose_addr), request.expose_port)
}

/// The TLS session's channel binding value, see [`protocol::auth_message`].
fn channel_binding(connection: &Connection) -> Result<ChannelBinding, HandshakeError> {
    let mut binding = [0u8; CHANNEL_BINDING_SIZE];
    connection
        .export_keying_material(&mut binding, CHANNEL_BINDING_LABEL, b"")
        .map_err(|_| HandshakeError::ChannelBinding)?;
    Ok(binding)
}

/// Wait (briefly) until the proxy has received everything sent on `send`.
///
/// Used before closing the connection after a rejection: closing right away
/// discards data still in flight, and the proxy never learns why it was
/// rejected (BUG-13).
async fn deliver(send: quinn::SendStream) {
    let _ = tokio::time::timeout(Duration::from_secs(2), send.stopped()).await;
}

/// Receive the proxy's config request on its second control stream, open
/// the requested port and tell the proxy whether that worked.
///
/// The port is bound *before* the answer is sent, so the answer is always
/// right (BUG-4: a separate "is the port free?" check was racy and only
/// covered TCP on 127.0.0.1).
///
/// `proxy` is the name under which the proxy has authenticated.
async fn expose_requested_port<R, W>(
    recv: &mut R,
    send: &mut W,
    proxy: &str,
    exposure: &Exposure,
) -> Result<(ProxyConfigRequest, Exposed), ProtocolError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let request: ProxyConfigRequest = protocol::recv_message(recv).await?;
    info!("received config request from proxy: {request:?}");

    let addr = exposed_addr(&request);
    let protocol = request.protocol;
    let bound = match exposure.permissions.check(proxy, &request) {
        Ok(()) => open_port(addr, request.clone(), exposure).await,
        Err(denied) => Err(denied.to_string()),
    };

    match bound {
        Ok(exposed) => {
            protocol::send_message(send, &GatewayResponse::success()).await?;
            info!("listening on {addr}/{protocol}");
            Ok((request, exposed))
        }
        Err(e) => {
            let response = GatewayResponse::error(format!("cannot expose {addr}/{protocol}: {e}"));
            warn!("rejecting config request: {response:?}");
            protocol::send_message(send, &response).await?;
            Err(response.into_result().unwrap_err())
        }
    }
}

/// Open the requested port, or join the proxies that already share it.
async fn open_port(
    addr: SocketAddr,
    request: ProxyConfigRequest,
    exposure: &Exposure,
) -> Result<Exposed, String> {
    match (request.protocol, request.server_names) {
        (Protocol::Tcp, names) if names.is_empty() => {
            LimitedListener::bind(addr, Arc::clone(&exposure.connection_limit))
                .await
                .map(|listener| Exposed::Tcp(TcpClients::WholePort(listener)))
                .map_err(|e| e.to_string())
        }
        (Protocol::Tcp, names) => exposure
            .shared_ports
            .join(addr, names)
            .await
            .map(|clients| Exposed::Tcp(TcpClients::SharedPort(clients)))
            .map_err(|e| e.to_string()),
        (Protocol::Udp, names) if names.is_empty() => UdpSocket::bind(addr)
            .await
            .map(Exposed::Udp)
            .map_err(|e| e.to_string()),
        (Protocol::Udp, _) => Err("server_names only work with protocol = \"tcp\"".to_owned()),
    }
}
