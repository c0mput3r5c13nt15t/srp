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

//! Proxy side of TCP forwarding: every QUIC stream opened by the gateway
//! becomes a TCP connection to the application.

use anyhow::Result;
use log::{debug, error, info};
use quinn::{Connection, ConnectionError};
use std::net::SocketAddr;
use tokio::{io::AsyncWriteExt, net::TcpStream, task::JoinSet};
use tokio_util::sync::CancellationToken;

/// Accept the streams the gateway opens (one per client connection) and
/// connect each to the application.
///
/// Returns `Ok` when stopped via `shutdown`, and an error if the tunnel is
/// lost, so that the process exits with a failure status and a supervisor
/// (systemd, Docker) can restart it.
pub async fn forward_tcp(
    connection: Connection,
    app_addr: SocketAddr,
    shutdown: CancellationToken,
) -> Result<()> {
    let mut tasks = JoinSet::new();

    let result = loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                info!("[tcp] shutdown received, closing tunnel");
                connection.close(0u32.into(), b"proxy shutdown".as_ref());
                break Ok(());
            }

            accept = connection.accept_bi() => {
                let (send, recv) = match accept {
                    Ok(v) => v,
                    Err(ConnectionError::LocallyClosed) => break Ok(()),
                    Err(e) => break Err(anyhow::Error::new(e).context("tunnel lost")),
                };
                tasks.spawn(async move {
                    if let Err(e) = tunnel_stream(send, recv, app_addr).await {
                        debug!("[tcp] stream to application {app_addr}: {e}");
                    }
                });
            }

            // Reap finished streams so the JoinSet does not grow (BUG-15).
            Some(res) = tasks.join_next(), if !tasks.is_empty() => {
                if let Err(e) = res {
                    error!("[tcp] task join error: {e}");
                }
            }
        }
    };

    while let Some(res) = tasks.join_next().await {
        if let Err(e) = res {
            error!("[tcp] task join error: {e}");
        }
    }

    result
}

/// Connect one tunnelled stream to the application. Each direction is
/// closed as soon as it ends, so half-closes are forwarded.
async fn tunnel_stream(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    app_addr: SocketAddr,
) -> Result<()> {
    let app = TcpStream::connect(app_addr).await?;
    let (mut app_r, mut app_w) = app.into_split();

    let tunnel_to_app = async {
        tokio::io::copy(&mut recv, &mut app_w).await?;
        app_w.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    };
    let app_to_tunnel = async {
        tokio::io::copy(&mut app_r, &mut send).await?;
        send.finish()?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(tunnel_to_app, app_to_tunnel)?;
    Ok(())
}
