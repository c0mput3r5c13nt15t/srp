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
use tokio::{
    io::AsyncWriteExt,
    net::{TcpListener, TcpStream},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

pub async fn forward_tcp(
    connection: Connection,
    listener: TcpListener,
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

            accept = listener.accept() => {
                let (client, peer) = match accept {
                    Ok(v) => v,
                    Err(e) => {
                        error!("[tcp] accept error: {e}");
                        continue;
                    }
                };
                debug!("[tcp] client {peer} connected");
                let connection = connection.clone();
                tasks.spawn(async move {
                    if let Err(e) = tunnel_client(connection, client).await {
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

    while let Some(res) = tasks.join_next().await {
        if let Err(e) = res {
            error!("[tcp] task join error: {e:?}");
        }
    }

    Ok(())
}

/// Forward one client connection over its own QUIC stream.
///
/// Each direction is closed as soon as it ends, so a half-close by either
/// side (e.g. a request followed by `shutdown(SHUT_WR)`) reaches the other
/// side (BUG-3).
async fn tunnel_client(connection: Connection, client: TcpStream) -> Result<()> {
    let (mut send, mut recv) = connection.open_bi().await?;
    let (mut client_r, mut client_w) = client.into_split();

    let client_to_tunnel = async {
        tokio::io::copy(&mut client_r, &mut send).await?;
        send.finish()?;
        Ok::<_, anyhow::Error>(())
    };
    let tunnel_to_client = async {
        tokio::io::copy(&mut recv, &mut client_w).await?;
        client_w.shutdown().await?;
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(client_to_tunnel, tunnel_to_client)?;
    Ok(())
}
