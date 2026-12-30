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

//! Proxy side of UDP forwarding: one UDP socket towards the application per
//! client id, so the application sees each client as a separate peer.

use std::{io::ErrorKind, net::SocketAddr, sync::Arc};

use anyhow::Result;
use bytes::Bytes;
use log::{debug, info, warn};
use quinn::{Connection, ConnectionError, SendDatagramError};
use shared::{
    client_table::ClientTable,
    datagram::{
        self, CLIENT_IDLE_TIMEOUT, CLIENT_SWEEP_INTERVAL, ClientId, MAX_CLIENTS, RECV_RETRY_DELAY,
        UDP_BUFFER_SIZE_BYTES,
    },
    fragmentation,
    traffic::{Flow, FlowResult, TunnelMonitor},
};
use tokio::{net::UdpSocket, sync::mpsc, task::JoinHandle, time::Instant};
use tokio_util::sync::CancellationToken;

/// Answers from the application waiting to be sent into the tunnel. When
/// full, the per-client readers wait, and the kernel drops further datagrams
/// (PERF-3: this used to be unbounded).
const RESPONSE_QUEUE: usize = 1024;

/// Forward datagrams between the tunnel and the application until the tunnel
/// closes or `shutdown` is cancelled.
///
/// Returns `Ok` when stopped via `shutdown`, and an error if the tunnel is
/// lost, so that a supervisor can restart the proxy.
pub async fn forward_udp(
    connection: Connection,
    app_addr: SocketAddr,
    monitor: &Arc<TunnelMonitor>,
    shutdown: CancellationToken,
) -> Result<()> {
    let (responses, mut waiting_responses) = mpsc::channel(RESPONSE_QUEUE);
    let mut sweep = tokio::time::interval(CLIENT_SWEEP_INTERVAL);
    let mut forwarder = Forwarder {
        connection,
        app_addr,
        monitor,
        clients: ClientTable::new(MAX_CLIENTS),
        responses,
        sender: fragmentation::Sender::default(),
        receiver: fragmentation::Receiver::default(),
    };

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                info!("[udp] shutdown received, closing tunnel");
                forwarder.connection.close(0u32.into(), b"shutdown");
                return Ok(());
            }

            reason = forwarder.connection.closed() => return tunnel_closed(reason),

            _ = sweep.tick() => forwarder.remove_idle_clients(),

            received = forwarder.connection.read_datagram() => match received {
                Ok(data) => forwarder.tunnel_to_app(data).await,
                Err(reason) => return tunnel_closed(reason),
            },

            Some((id, message)) = waiting_responses.recv() => {
                if let Err(reason) = forwarder.app_to_tunnel(id, message) {
                    return tunnel_closed(reason);
                }
            }
        }
    }
}

fn tunnel_closed(reason: ConnectionError) -> Result<()> {
    match reason {
        ConnectionError::LocallyClosed => Ok(()),
        reason => Err(anyhow::Error::new(reason).context("tunnel lost")),
    }
}

/// Passes single datagrams on between the tunnel and the application.
struct Forwarder<'a> {
    connection: Connection,
    app_addr: SocketAddr,
    monitor: &'a Arc<TunnelMonitor>,
    clients: ClientTable<AppSocket>,
    /// Where the clients' sockets put the application's answers.
    responses: mpsc::Sender<(ClientId, Bytes)>,
    sender: fragmentation::Sender,
    receiver: fragmentation::Receiver,
}

impl Forwarder<'_> {
    /// Send a datagram from the tunnel to the application. A malformed one is
    /// dropped, it does not end the tunnel (BUG-6).
    async fn tunnel_to_app(&mut self, data: Bytes) {
        let message = match self.receiver.receive(data) {
            Ok(Some(message)) => message,
            Ok(None) => return, // more fragments to come
            Err(e) => {
                warn!("[udp] dropping malformed fragment from gateway: {e}");
                return;
            }
        };
        let (id, payload) = match datagram::decode(&message) {
            Ok(decoded) => decoded,
            Err(e) => {
                warn!("[udp] dropping malformed datagram from gateway: {e}");
                return;
            }
        };
        if self.clients.get(id, Instant::now()).is_none()
            && let Err(e) = self.add_client(id).await
        {
            let app_addr = self.app_addr;
            warn!("[udp] cannot open socket to application {app_addr}: {e}");
            return;
        }
        let Some(client) = self.clients.get(id, Instant::now()) else {
            return;
        };
        match client.socket.send(payload).await {
            Ok(_) => client.flow.count_in(payload.len()),
            Err(e) => debug!("[udp] send to application for client {id} failed: {e}"),
        }
    }

    /// Send an answer of the application, already encoded as `message`, into
    /// the tunnel. Fails only if the tunnel is lost.
    fn app_to_tunnel(&mut self, id: ClientId, message: Bytes) -> Result<(), ConnectionError> {
        // An answer counts as activity of the client.
        let client = self.clients.get(id, Instant::now());
        let payload_len = message.len() - datagram::HEADER_SIZE;
        match self.sender.send(&self.connection, message) {
            Ok(()) => {
                if let Some(client) = client {
                    client.flow.count_out(payload_len);
                }
            }
            Err(SendDatagramError::ConnectionLost(reason)) => return Err(reason),
            Err(e) => debug!("[udp] cannot forward answer for client {id}: {e}"),
        }
        Ok(())
    }

    async fn add_client(&mut self, id: ClientId) -> std::io::Result<()> {
        let socket = self.open_app_socket(id).await?;
        info!("[udp] new client {id}");
        if let Some(mut oldest) = self.clients.insert(id, socket, Instant::now()) {
            oldest.flow.set_result(FlowResult::Displaced);
        }
        Ok(())
    }

    /// Open the socket towards the application for a new client.
    ///
    /// The process may run out of file descriptors long before the table is
    /// full (the usual limit is 1024). Then the client that has been silent
    /// the longest makes room, as it does when the table is full (SEC-6).
    async fn open_app_socket(&mut self, id: ClientId) -> std::io::Result<AppSocket> {
        let error = match self.connect_app_socket(id).await {
            Ok(socket) => return Ok(socket),
            Err(e) => e,
        };
        let Some(mut oldest) = self.clients.remove_oldest() else {
            return Err(error);
        };
        debug!("[udp] {error}; closing the application socket that was silent for longest");
        oldest.flow.set_result(FlowResult::Displaced);
        oldest.close().await;
        self.connect_app_socket(id).await
    }

    async fn connect_app_socket(&self, id: ClientId) -> std::io::Result<AppSocket> {
        AppSocket::connect(id, self.app_addr, self.responses.clone(), self.monitor).await
    }

    fn remove_idle_clients(&mut self) {
        let mut removed = self
            .clients
            .remove_idle(Instant::now(), CLIENT_IDLE_TIMEOUT);
        for client in &mut removed {
            client.flow.set_result(FlowResult::Idle);
        }
        if !removed.is_empty() {
            debug!("[udp] closed {} idle application sockets", removed.len());
        }
    }
}

/// The socket towards the application for one client, plus the task that
/// reads the application's answers from it.
struct AppSocket {
    socket: Arc<UdpSocket>,
    reader: JoinHandle<()>,
    flow: Flow,
}

impl AppSocket {
    async fn connect(
        id: ClientId,
        app_addr: SocketAddr,
        responses: mpsc::Sender<(ClientId, Bytes)>,
        monitor: &Arc<TunnelMonitor>,
    ) -> std::io::Result<Self> {
        let unspecified: SocketAddr = match app_addr {
            SocketAddr::V4(_) => ([0, 0, 0, 0], 0).into(),
            SocketAddr::V6(_) => (std::net::Ipv6Addr::UNSPECIFIED, 0).into(),
        };
        let socket = Arc::new(UdpSocket::bind(unspecified).await?);
        socket.connect(app_addr).await?;

        let reader_socket = Arc::clone(&socket);
        let reader = tokio::spawn(async move {
            let mut buf = vec![0u8; UDP_BUFFER_SIZE_BYTES];
            loop {
                match reader_socket.recv(&mut buf).await {
                    Ok(len) => {
                        let msg = datagram::encode(id, &buf[..len]);
                        if responses.send((id, msg)).await.is_err() {
                            return; // forwarding has ended
                        }
                    }
                    // E.g. ICMP port unreachable: the application is not
                    // (yet) listening. Keep the socket, later datagrams may work.
                    Err(e) => {
                        debug!("[udp] receive from application for client {id}: {e}");
                        if e.kind() != ErrorKind::ConnectionRefused {
                            tokio::time::sleep(RECV_RETRY_DELAY).await;
                        }
                    }
                }
            }
        });

        let mut flow = monitor.flow(None);
        flow.set_id(id);
        Ok(Self {
            socket,
            reader,
            flow,
        })
    }

    /// Close the socket and wait until its file descriptor is free.
    async fn close(mut self) {
        self.reader.abort();
        // Fails with "cancelled", which is what we want.
        let _ = (&mut self.reader).await;
    }
}

impl Drop for AppSocket {
    fn drop(&mut self) {
        // Stops the reader, which closes the socket (SEC-6).
        self.reader.abort();
    }
}
