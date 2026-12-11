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
    path::PathBuf,
    sync::Arc,
};

use log::{debug, error, info, warn};
use port_check::is_local_port_free;
use quinn::{Connection, Endpoint};
use shared::protocol::{self, GatewayResponse, Protocol, ProtocolError, ProxyConfigRequest};
use thiserror::Error;
use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, UdpSocket},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;

mod auth;
mod endpoint;
mod forward_tcp;
mod forward_udp;

pub use auth::{AuthError, KeyError};
use auth::{KeyStore, authenticate_proxy};
use endpoint::make_gateway_endpoint;
use forward_tcp::forward_tcp;
use forward_udp::forward_udp;

/// Proxy name → path of the proxy's public key.
pub type PublicKeys = HashMap<String, PathBuf>;

/// Errors that stop the gateway as a whole.
#[derive(Debug, Error)]
pub enum GatewayError {
    #[error("failed to generate self-signed certificate")]
    Certificate(#[from] rcgen::Error),

    #[error("invalid TLS configuration")]
    Tls(#[from] rustls::Error),

    #[error("cannot bind QUIC endpoint")]
    Bind(#[source] std::io::Error),

    #[error("cannot determine local address of QUIC endpoint")]
    LocalAddr(#[source] std::io::Error),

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

    #[error("config request failed")]
    Config(#[source] ProtocolError),
}

/// A bound gateway that is ready to accept proxies.
///
/// Binding and running are separate steps so that callers (e.g. tests) can
/// bind to port 0 and query the actual address with [`Gateway::local_addr`].
pub struct Gateway {
    endpoint: Endpoint,
    keys: Arc<KeyStore>,
}

impl Gateway {
    /// Load the proxies' public keys and bind the QUIC endpoint the proxies
    /// connect to.
    pub fn bind(bind_addr: SocketAddr, pubkeys: PublicKeys) -> Result<Self, GatewayError> {
        let keys = KeyStore::load(&pubkeys)?;
        let (endpoint, _cert) = make_gateway_endpoint(bind_addr)?;
        Ok(Self {
            endpoint,
            keys: Arc::new(keys),
        })
    }

    /// The address the QUIC endpoint is bound to.
    pub fn local_addr(&self) -> Result<SocketAddr, GatewayError> {
        self.endpoint.local_addr().map_err(GatewayError::LocalAddr)
    }

    /// Accept and serve proxies until `shutdown` is cancelled.
    pub async fn run(self, shutdown: CancellationToken) -> Result<(), GatewayError> {
        info!("listening for proxies on {}/quic", self.local_addr()?);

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
                    let keys = Arc::clone(&self.keys);
                    let shutdown = shutdown.clone();
                    tasks.spawn(async move {
                        match incoming.await {
                            Ok(connection) => serve_proxy(connection, &keys, shutdown).await,
                            Err(e) => error!("connection failed: {e}"),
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

        self.endpoint.wait_idle().await;
        Ok(())
    }
}

/// Serve one connected proxy: handshake, then forward traffic until the
/// tunnel closes or `shutdown` is cancelled.
async fn serve_proxy(connection: Connection, keys: &KeyStore, shutdown: CancellationToken) {
    info!("connection from {}", connection.remote_address());

    let config = match handshake(&connection, keys).await {
        Ok(config) => config,
        Err(e) => {
            warn!("{}", shared::service::error_chain(&e));
            return;
        }
    };

    let addr = SocketAddr::new(IpAddr::V4(config.expose_addr), config.expose_port);
    match config.protocol {
        Protocol::Tcp => {
            let listener = match TcpListener::bind(addr).await {
                Ok(l) => l,
                Err(e) => {
                    error!("bind failed {addr}: {e}");
                    return;
                }
            };
            info!("listening on {addr}/tcp");
            if let Err(e) = forward_tcp(connection, listener, shutdown).await {
                error!("tcp proxy error: {e:?}");
            }
        }
        Protocol::Udp => {
            let socket = match UdpSocket::bind(addr).await {
                Ok(s) => s,
                Err(e) => {
                    error!("bind failed {addr}: {e}");
                    return;
                }
            };
            info!("listening on {addr}/udp");
            if let Err(e) = forward_udp(connection, socket, shutdown).await {
                error!("udp proxy error: {e:?}");
            }
        }
    }
}

/// Run the control handshake (authentication, then config request) with a
/// freshly connected proxy.
async fn handshake(
    connection: &Connection,
    keys: &KeyStore,
) -> Result<ProxyConfigRequest, HandshakeError> {
    let (mut send, mut recv) = connection.accept_bi().await?;
    let name = authenticate_proxy(&mut recv, &mut send, keys).await?;
    info!(
        "proxy {name} at {} authenticated",
        connection.remote_address()
    );

    let (mut send, mut recv) = connection.accept_bi().await?;
    receive_configuration_from_proxy(&mut recv, &mut send)
        .await
        .map_err(HandshakeError::Config)
}

/// Receive the proxy's config request on its second control stream and
/// answer whether the gateway can serve it.
async fn receive_configuration_from_proxy<R, W>(
    recv: &mut R,
    send: &mut W,
) -> Result<ProxyConfigRequest, ProtocolError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let config: ProxyConfigRequest = protocol::recv_message(recv).await?;

    info!("received config request from proxy: {:?}", config);

    // Early check, so the proxy gets an error before the gateway tries to
    // bind. TODO(BUG-4): racy, only checks TCP on 127.0.0.1.
    let response = if config.protocol == Protocol::Tcp && !is_local_port_free(config.expose_port) {
        debug!("pre-check: requested port is already taken");
        GatewayResponse::error("port already taken")
    } else {
        debug!("pre-check: config request is valid");
        GatewayResponse::success()
    };

    debug!("sending response to config request: {response:?}");
    protocol::send_message(send, &response).await?;

    response.into_result()?;
    Ok(config)
}
