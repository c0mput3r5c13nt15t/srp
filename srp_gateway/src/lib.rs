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
use ed25519_dalek::{
    PUBLIC_KEY_LENGTH, SIGNATURE_LENGTH, Signature, Verifier, VerifyingKey, pkcs8::DecodePublicKey,
};
use log::{debug, error, info, warn};
use port_check::is_local_port_free;
use quinn::{Connection, Endpoint};
use rand::Rng;
use shared::{GatewayConfigResponse, MAX_CONFIG_SIZE, NONCE_SIZE, Protocol, ProxyConfigRequest};
use std::{
    fs::File,
    io::Read,
    net::{IpAddr, SocketAddr},
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, UdpSocket},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;
use toml::Table;
mod configuration;
use configuration::make_gateway_endpoint;

mod proxy_tcp;
use proxy_tcp::proxy_tcp_stream;

mod proxy_udp;
use proxy_udp::proxy_udp_stream;

async fn authenticate_proxy(connection: Connection, pubkeys: &Table) -> Result<()> {
    info!("Starting authentication of proxy");

    let (mut send, mut recv) = connection
        .accept_bi()
        .await
        .map_err(|e: quinn::ConnectionError| anyhow::anyhow!("accept bi failed: {e}"))?;

    // Receive the proxy's name

    // Receive len
    let name_len = recv.read_u32().await? as usize;
    if !(1..=128).contains(&name_len) {
        return Err(anyhow::anyhow!("Invalid Name length"));
    }
    // Allocate Buffer
    let mut buffer = vec![0u8; name_len];

    // Read name to buffer
    recv.read_exact(&mut buffer).await?;
    let proxy_name = String::from_utf8(buffer)?;
    info!("Proxy identified as {}", proxy_name);

    // Create random nonce
    let mut nonce = [0u8; NONCE_SIZE];
    rand::rng().fill_bytes(&mut nonce);

    // Send nonce
    send.write_all(&nonce).await?;

    // Recieve signature for nonce from proxy
    let mut signature_bytes = [0u8; SIGNATURE_LENGTH];
    recv.read_exact(&mut signature_bytes).await?;
    let signature: Signature = Signature::from(&signature_bytes);
    debug!("Recieved signature {:?}", signature);

    /* In order to make sure that the proxy does not know why the authentication fails,
     * this section mustn't prematurely terminate UNLESS there is an issue with the
     * gateway configuration.
     * This secion results in a premature exit iff
     * 1) The filepath for the pubkey.pem can't be resolved
     * 2) The filepath for the pubkey can be resolved but the file is not a valid PKCS#8 format
     *
     * This section may in particular not prematurely exit if
     * 1) The hostname is unknown
     * as this would give a potential attacker the ability to brute-force hostnames
     */

    // Get pubkey from config
    let pubkey_filepath = pubkeys
        .get(&proxy_name)
        .map(|filepath| filepath.as_str().unwrap());

    let verifying_key = if let Some(pubkey_filepath) = pubkey_filepath {
        let mut pubkey_pem_file = File::open(pubkey_filepath)?;
        let mut pubkey_pem_string = String::new();
        pubkey_pem_file.read_to_string(&mut pubkey_pem_string)?;
        VerifyingKey::from_public_key_pem(&pubkey_pem_string)?
    } else {
        VerifyingKey::from_bytes(&[0u8; PUBLIC_KEY_LENGTH])?
    };

    /* Validate Signature
     * Note that this calculation is performed with a placeholder key when no other key is found
     * to avoid timing-sidechannels
     */
    let accept_signature = if verifying_key.verify(&nonce, &signature).is_ok() {
        info!(
            "Proxy {} authenticated successfully",
            connection.remote_address()
        );
        GatewayConfigResponse::success()
    } else {
        GatewayConfigResponse::error(String::from("Failed to Authenticate Proxy"))
    };

    let resp_bytes = serde_json::to_vec(&accept_signature)?;

    send.write_all(&resp_bytes).await?;
    send.finish()?;
    info!("Sent response to proxy");

    if accept_signature.success {
        Ok(())
    } else {
        Err(anyhow::anyhow!(
            "Proxy signature rejected: {}",
            accept_signature.error_message.unwrap_or_default()
        ))
    }
}

async fn receive_configuration_from_proxy(connection: Connection) -> Result<ProxyConfigRequest> {
    let (mut send, mut recv) = connection
        .accept_bi()
        .await
        .map_err(|e| anyhow::anyhow!("accept bi failed: {e}"))?;

    let bytes = recv
        .read_to_end(MAX_CONFIG_SIZE)
        .await
        .map_err(|e| anyhow::anyhow!("read config failed: {e}"))?;

    let config: ProxyConfigRequest =
        serde_json::from_slice(&bytes).map_err(|e| anyhow::anyhow!("invalid config JSON: {e}"))?;

    info!("received config request from proxy: {:?}", config);

    // Run early check of config to return config error before actually trying to connect
    let response = if config.protocol == Protocol::Tcp {
        if !is_local_port_free(config.expose_port) {
            debug!(
                "pre-check indicates received config request is invalid because the requested port is already taken"
            );
            GatewayConfigResponse::error(String::from("port already taken"))
        } else {
            debug!("pre-check indicates received config request is valid");
            GatewayConfigResponse::success()
        }
    } else {
        // TODO: Check if UDP port is free
        debug!("pre-check indicates received config request is valid");
        GatewayConfigResponse::success()
    };

    let resp_bytes = serde_json::to_vec(&response)?;

    debug!("sending response to config request: '{:?}'", resp_bytes);
    send.write_all(&resp_bytes).await?;
    send.finish()?;

    if response.success {
        Ok(config)
    } else {
        Err(anyhow::anyhow!(response.error_message.unwrap_or_default()))
    }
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

                            match authenticate_proxy(connection.clone(), &pubkeys).await {
                                Ok(_) => {
                                }
                                Err(e) => {
                                    error!("authentication error: {e}");
                                    return;
                                }
                            }
                            let config = match receive_configuration_from_proxy(connection.clone()).await {
                                Ok(c) => c,
                                Err(e) => {
                                    warn!("config request from proxy was rejected: {e}");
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
