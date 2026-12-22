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

use log::{error, info};
use quinn::Connection;
use std::net::SocketAddr;
use tokio::{io::AsyncWriteExt, net::TcpStream, task::JoinSet};
use tokio_util::sync::CancellationToken;

async fn handle_tcp_stream(
    mut send: quinn::SendStream,
    mut recv: quinn::RecvStream,
    app_addr: SocketAddr,
) {
    let result = async {
        let tcp = TcpStream::connect(app_addr).await?;
        let (mut tcp_r, mut tcp_w) = tcp.into_split();

        let quic_to_tcp = async {
            tokio::io::copy(&mut recv, &mut tcp_w).await?;
            tcp_w.shutdown().await
        };

        let tcp_to_quic = async {
            tokio::io::copy(&mut tcp_r, &mut send).await?;
            send.finish()?;
            Ok::<_, std::io::Error>(())
        };

        tokio::try_join!(quic_to_tcp, tcp_to_quic)?;

        Ok::<(), anyhow::Error>(())
    }
    .await;

    if let Err(e) = result {
        error!("tcp proxy stream error: {e}");
    }
}

pub async fn forward_tcp(
    connection: Connection,
    app_addr: SocketAddr,
    shutdown: CancellationToken,
) -> anyhow::Result<()> {
    let mut tasks = JoinSet::new();

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                info!("shutdown received, closing QUIC connection");
                connection.close(0u32.into(), b"proxy shutdown".as_ref());
                break;
            }

            accept = connection.accept_bi() => {
                let (send, recv) = match accept {
                    Ok(v) => v,
                    Err(e) => {
                        error!("accept_bi error: {e}");
                        break;
                    }
                };

                let addr = app_addr;

                tasks.spawn(async move {
                    handle_tcp_stream(send, recv, addr).await;
                });
            }
        }
    }

    while let Some(res) = tasks.join_next().await {
        if let Err(e) = res {
            error!("task join error: {e}");
        }
    }

    Ok(())
}
