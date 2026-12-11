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

use anyhow::Result;
use log::{debug, error, info, warn};
use port_check::is_local_port_free;
use quinn::{Connection, Endpoint};
use shared::protocol::{self, GatewayResponse, Protocol, ProxyConfigRequest};
use std::net::{IpAddr, SocketAddr};
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, UdpSocket},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;
use toml::Table;

mod auth;
use auth::authenticate_proxy;

mod configuration;
use configuration::make_gateway_endpoint;

mod proxy_tcp;
use proxy_tcp::proxy_tcp_stream;

mod proxy_udp;
use proxy_udp::proxy_udp_stream;

/// Receive the proxy's config request on its second control stream and
/// answer whether the gateway can serve it.
async fn receive_configuration_from_proxy<R, W>(
    recv: &mut R,
    send: &mut W,
) -> Result<ProxyConfigRequest>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let config: ProxyConfigRequest = protocol::recv_message(recv).await?;

    info!("received config request from proxy: {:?}", config);

    // Run early check of config to return config error before actually trying to connect
    let response = if config.protocol == Protocol::Tcp {
        if !is_local_port_free(config.expose_port) {
            debug!(
                "pre-check indicates received config request is invalid because the requested port is already taken"
            );
            GatewayResponse::error("port already taken")
        } else {
            debug!("pre-check indicates received config request is valid");
            GatewayResponse::success()
        }
    } else {
        // TODO: Check if UDP port is free
        debug!("pre-check indicates received config request is valid");
        GatewayResponse::success()
    };

    debug!("sending response to config request: {response:?}");
    protocol::send_message(send, &response).await?;

    response.into_result()?;
    Ok(config)
}

/// Run the control handshake (authentication, then config request) with a
/// freshly connected proxy.
async fn handshake(connection: &Connection, pubkeys: &Table) -> Result<ProxyConfigRequest> {
    let (mut send, mut recv) = connection
        .accept_bi()
        .await
        .map_err(|e| anyhow::anyhow!("accept bi failed: {e}"))?;
    let name = authenticate_proxy(&mut recv, &mut send, pubkeys)
        .await
        .map_err(|e| anyhow::anyhow!("authentication error: {e}"))?;
    info!(
        "proxy {name} at {} authenticated",
        connection.remote_address()
    );

    let (mut send, mut recv) = connection
        .accept_bi()
        .await
        .map_err(|e| anyhow::anyhow!("accept bi failed: {e}"))?;
    receive_configuration_from_proxy(&mut recv, &mut send)
        .await
        .map_err(|e| anyhow::anyhow!("config request from proxy was rejected: {e}"))
}

/// A bound gateway that is ready to accept proxies.
///
/// Binding and running are separate steps so that callers (e.g. tests) can
/// bind to port 0 and query the actual address with [`Gateway::local_addr`].
pub struct Gateway {
    endpoint: Endpoint,
    pubkeys: Table,
}

impl Gateway {
    /// Bind the QUIC endpoint the proxies connect to.
    pub fn bind(bind_addr: SocketAddr, pubkeys: Table) -> Result<Self> {
        let (endpoint, _cert) = make_gateway_endpoint(bind_addr)
            .map_err(|e| anyhow::anyhow!("failed to create endpoint: {e}"))?;
        Ok(Self { endpoint, pubkeys })
    }

    /// The address the QUIC endpoint is bound to.
    pub fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.endpoint.local_addr()
    }

    /// Accept and serve proxies until `shutdown` is cancelled.
    pub async fn run(self, shutdown: CancellationToken) -> Result<()> {
        run_gateway(self.endpoint, shutdown, self.pubkeys).await
    }
}

async fn run_gateway(
    endpoint: Endpoint,
    shutdown: CancellationToken,
    pubkeys: Table,
) -> Result<()> {
    info!("listening for proxies on {}/quic", endpoint.local_addr()?);

    let mut tasks = JoinSet::new();

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                info!("shutdown received");
                break;
            }

            incoming = endpoint.accept() => {
                let Some(connecting) = incoming else {
                    break;
                };

                let shutdown = shutdown.clone();
                let pubkeys = pubkeys.clone();
                tasks.spawn(async move {
                    match connecting.await {
                        Ok(connection) => {
                            info!("connection from {}", connection.remote_address());

                            let config = match handshake(&connection, &pubkeys).await {
                                Ok(c) => c,
                                Err(e) => {
                                    warn!("{e}");
                                    return;
                                }
                            };

                            let addr = SocketAddr::new(
                                IpAddr::V4(config.expose_addr),
                                config.expose_port,
                            );


                            if config.protocol == Protocol::Tcp {
                                let listener = match TcpListener::bind(addr).await {
                                    Ok(l) => l,
                                    Err(e) => {
                                        error!("bind failed {}: {e}", addr);
                                        return;
                                    }
                                };

                                info!("listening on {}/tcp", addr);

                                if let Err(e) = proxy_tcp_stream(
                                    connection,
                                    listener,
                                    shutdown,
                                ).await {
                                    error!("tcp proxy error: {e:?}");
                                }
                            } else {
                                let listener = match UdpSocket::bind(addr).await {
                                    Ok(l) => l,
                                    Err(e) => {
                                        error!("bind failed {}: {e}", addr);
                                        return;
                                    }
                                };

                                info!("listening on {}/udp", addr);

                                if let Err(e) = proxy_udp_stream(
                                    connection,
                                    listener,
                                    shutdown,
                                ).await {
                                    error!("udp proxy error: {e:?}");
                                }
                            }
                        }

                        Err(e) => {
                            error!("connection failed: {e}");
                        }
                    }
                });
            }
        }
    }

    while let Some(res) = tasks.join_next().await {
        if let Err(e) = res {
            error!("task error: {e:?}");
        }
    }

    endpoint.wait_idle().await;
    Ok(())
}
