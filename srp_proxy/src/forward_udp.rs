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

use std::{collections::HashMap, net::SocketAddr, sync::Arc};

use anyhow::Result;
use bytes::Bytes;
use log::{debug, info, warn};
use quinn::{Connection, ConnectionError, SendDatagramError};
use shared::datagram::{
    self, CLIENT_IDLE_TIMEOUT, CLIENT_SWEEP_INTERVAL, ClientId, MAX_CLIENTS, UDP_BUFFER_SIZE_BYTES,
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
    shutdown: CancellationToken,
) -> Result<()> {
    let mut clients: HashMap<ClientId, AppSocket> = HashMap::new();
    let (response_tx, mut response_rx) = mpsc::channel::<(ClientId, Bytes)>(RESPONSE_QUEUE);
    let mut sweep = tokio::time::interval(CLIENT_SWEEP_INTERVAL);
    let mut warned_too_large = false;

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                info!("[udp] shutdown received, closing tunnel");
                connection.close(0u32.into(), b"shutdown");
                return Ok(());
            }

            reason = connection.closed() => {
                return tunnel_closed(reason);
            }

            _ = sweep.tick() => {
                let now = Instant::now();
                let before = clients.len();
                clients.retain(|_, c| now.duration_since(c.last_seen) <= CLIENT_IDLE_TIMEOUT);
                if clients.len() < before {
                    debug!("[udp] closed {} idle application sockets", before - clients.len());
                }
            }

            // Tunnel -> application
            received = connection.read_datagram() => {
                let data = match received {
                    Ok(data) => data,
                    Err(reason) => return tunnel_closed(reason),
                };
                // BUG-6: a malformed datagram is dropped, it does not end the tunnel.
                let (id, payload) = match datagram::decode(&data) {
                    Ok(v) => v,
                    Err(e) => {
                        warn!("[udp] dropping malformed datagram from gateway: {e}");
                        continue;
                    }
                };

                let client = match clients.get_mut(&id) {
                    Some(client) => client,
                    None => {
                        if clients.len() >= MAX_CLIENTS {
                            debug!("[udp] client limit ({MAX_CLIENTS}) reached, dropping datagram for client {id}");
                            continue;
                        }
                        match AppSocket::connect(id, app_addr, response_tx.clone()).await {
                            Ok(socket) => {
                                info!("[udp] new client {id}");
                                clients.entry(id).or_insert(socket)
                            }
                            Err(e) => {
                                warn!("[udp] cannot open socket to application {app_addr}: {e}");
                                continue;
                            }
                        }
                    }
                };
                client.last_seen = Instant::now();
                if let Err(e) = client.socket.send(payload).await {
                    debug!("[udp] send to application for client {id} failed: {e}");
                }
            }

            // Application -> tunnel
            Some((id, msg)) = response_rx.recv() => {
                if let Some(client) = clients.get_mut(&id) {
                    client.last_seen = Instant::now();
                }
                match connection.send_datagram(msg) {
                    Ok(()) => {}
                    Err(SendDatagramError::TooLarge) => {
                        // BUG-7: QUIC datagrams must fit into one packet.
                        if !warned_too_large {
                            warn!(
                                "[udp] dropping answers larger than {:?} bytes from the application",
                                connection.max_datagram_size().map(|m| m - datagram::HEADER_SIZE)
                            );
                            warned_too_large = true;
                        }
                    }
                    Err(SendDatagramError::ConnectionLost(reason)) => return tunnel_closed(reason),
                    Err(e) => debug!("[udp] cannot forward answer for client {id}: {e}"),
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

/// The socket towards the application for one client, plus the task that
/// reads the application's answers from it.
struct AppSocket {
    socket: Arc<UdpSocket>,
    reader: JoinHandle<()>,
    last_seen: Instant,
}

impl AppSocket {
    async fn connect(
        id: ClientId,
        app_addr: SocketAddr,
        responses: mpsc::Sender<(ClientId, Bytes)>,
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
                    Err(e) => debug!("[udp] receive from application for client {id}: {e}"),
                }
            }
        });

        Ok(Self {
            socket,
            reader,
            last_seen: Instant::now(),
        })
    }
}

impl Drop for AppSocket {
    fn drop(&mut self) {
        // Stops the reader, which closes the socket (SEC-6).
        self.reader.abort();
    }
}
