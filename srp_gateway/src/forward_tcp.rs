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

//! Gateway side of TCP forwarding: every client connection on the exposed
//! port gets its own bidirectional QUIC stream to the proxy.

use anyhow::Result;
use log::{debug, error, info};
use quinn::Connection;
use shared::{
    tcp_relay,
    traffic::{Flow, FlowResult, TunnelMonitor},
};
use std::{io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{net::TcpStream, task::JoinSet};
use tokio_util::sync::CancellationToken;

use crate::{
    connection_limit::{ConnectionPermit, LimitedListener},
    shared_port::SharedPortClients,
};

/// Pause after a failed `accept`. The usual cause is that the process has no
/// file descriptors left. The waiting client stays in the queue, so an
/// immediate retry would fail again and spin (BUG-19).
const ACCEPT_RETRY_DELAY: Duration = Duration::from_secs(1);

/// A client that wants to reach the application.
pub(crate) struct TcpClient {
    pub stream: TcpStream,
    pub peer: SocketAddr,
    /// Bytes already read from `stream`.
    pub received: Vec<u8>,
    /// Held for as long as the connection is open.
    pub permit: ConnectionPermit,
}

/// Where a proxy's clients come from.
pub(crate) enum TcpClients {
    /// Everyone who connects to the port.
    WholePort(LimitedListener),
    /// Those who ask for one of the proxy's server names.
    SharedPort(SharedPortClients),
}

impl TcpClients {
    async fn accept(&mut self) -> io::Result<TcpClient> {
        match self {
            Self::WholePort(listener) => {
                let (stream, peer, permit) = listener.accept().await?;
                Ok(TcpClient {
                    stream,
                    peer,
                    received: Vec::new(),
                    permit,
                })
            }
            Self::SharedPort(clients) => clients.accept().await,
        }
    }
}

pub(crate) async fn forward_tcp(
    connection: Connection,
    mut clients: TcpClients,
    monitor: &Arc<TunnelMonitor>,
    shutdown: CancellationToken,
) -> Result<()> {
    let mut tasks = JoinSet::new();

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                info!("[tcp] shutdown received");
                connection.close(0u32.into(), b"shutdown".as_ref());
                break;
            }

            _ = connection.closed() => {
                info!("[tcp] tunnel closed by proxy");
                break;
            }

            accept = clients.accept() => {
                let client = match accept {
                    Ok(v) => v,
                    Err(e) => {
                        error!("[tcp] accept error, retrying in {ACCEPT_RETRY_DELAY:?}: {e}");
                        tokio::select! {
                            _ = shutdown.cancelled() => {}
                            _ = connection.closed() => {}
                            _ = tokio::time::sleep(ACCEPT_RETRY_DELAY) => {}
                        }
                        continue;
                    }
                };
                let peer = client.peer;
                debug!("[tcp] client {peer} connected");
                let connection = connection.clone();
                let flow = monitor.flow(Some(peer));
                tasks.spawn(async move {
                    if let Err(e) = tunnel_client(connection, client, flow).await {
                        debug!("[tcp] client {peer}: {e}");
                    }
                });
            }

            // Reap finished connections, otherwise their results pile up
            // in the JoinSet for as long as the tunnel lives (BUG-15).
            Some(res) = tasks.join_next(), if !tasks.is_empty() => {
                if let Err(e) = res {
                    error!("[tcp] task join error: {e:?}");
                }
            }
        }
    }

    // Free the port (or the server names) before the last connections end.
    drop(clients);
    while let Some(res) = tasks.join_next().await {
        if let Err(e) = res {
            error!("[tcp] task join error: {e:?}");
        }
    }

    Ok(())
}

/// Forward one client connection over its own QUIC stream.
async fn tunnel_client(connection: Connection, client: TcpClient, mut flow: Flow) -> Result<()> {
    let TcpClient {
        stream,
        received,
        permit: _permit,
        ..
    } = client;
    flow.set_result(FlowResult::Aborted);
    let (mut send, recv) = connection.open_bi().await?;
    flow.set_id(send.id().index());
    tcp_relay::announce(&mut send).await?;
    let (count_in, count_out) = (|n| flow.count_in(n), |n| flow.count_out(n));
    tcp_relay::relay_after(
        &received,
        &connection,
        stream,
        send,
        recv,
        count_in,
        count_out,
    )
    .await?;
    flow.set_result(FlowResult::Closed);
    Ok(())
}
