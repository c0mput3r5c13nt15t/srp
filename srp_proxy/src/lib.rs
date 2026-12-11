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
use ed25519_dalek::{Signature, Signer, SigningKey};
use log::{debug, info};
use quinn::crypto::rustls::QuicClientConfig;
use quinn::{ClientConfig, Connection, Endpoint};
use shared::protocol::{self, GatewayResponse, Protocol, ProxyConfigRequest};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::Arc,
};
use tokio_util::sync::CancellationToken;

mod certificate_validation;
use certificate_validation::SkipServerVerification;

mod proxy_tcp;
use proxy_tcp::proxy_tcp_stream;

mod proxy_udp;
use proxy_udp::proxy_udp_stream;

/// Send the config request on the second control stream and wait for the
/// gateway's answer.
async fn configure_gateway(connection: &Connection, request: &ProxyConfigRequest) -> Result<()> {
    let (mut send, mut recv) = connection.open_bi().await?;

    debug!("sending config request to gateway: {request:?}");
    protocol::send_message(&mut send, request).await?;

    let response: GatewayResponse = protocol::recv_message(&mut recv).await?;
    debug!("received response {:?} from gateway", response);
    response.into_result()?;
    Ok(())
}

/// Authenticate to the gateway on the first control stream by signing its
/// challenge.
async fn authenticate_to_gateway(
    connection: &Connection,
    signing_key: &SigningKey,
    name: &str,
) -> Result<()> {
    info!("Trying to authenticate to gateway");
    let (mut send, mut recv) = connection.open_bi().await?;

    protocol::send_hello(&mut send, name).await?;
    let nonce = protocol::recv_challenge(&mut recv).await?;
    let signature: Signature = signing_key.sign(&nonce);
    protocol::send_signature(&mut send, &signature.to_bytes()).await?;
    info!("Signature Sent");

    let response: GatewayResponse = protocol::recv_message(&mut recv)
        .await
        .map_err(|e| anyhow::anyhow!("Failed reading gateway response: {e:?}"))?;
    info!("Got valid response");
    response.into_result()?;
    Ok(())
}

pub async fn run_proxy(
    gateway_socket: SocketAddr,
    app_socket: SocketAddr,
    config_request: ProxyConfigRequest,
    shutdown: CancellationToken,
    signing_key: SigningKey,
    name: String,
) -> Result<()> {
    let mut endpoint = Endpoint::client(SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0))?;

    // Installing fails if a provider is already installed (e.g. when several
    // proxies run in one process, as in tests). That is fine: keep it.
    let _ = crypto_provider().install_default();

    let client_config = ClientConfig::new(Arc::new(QuicClientConfig::try_from(
        rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(SkipServerVerification::new())
            .with_no_client_auth(),
    )?));

    endpoint.set_default_client_config(client_config);

    info!("connecting to {}", gateway_socket);

    let connection = endpoint.connect(gateway_socket, "localhost")?.await?;

    info!("connected to {}", connection.remote_address());

    authenticate_to_gateway(&connection, &signing_key, &name).await?;

    info!("successfully authenticated to gateway");
    info!("configuring gateway via config request");

    configure_gateway(&connection, &config_request).await?;

    info!("gateway configuration succeeded");

    tokio::select! {
        _ = shutdown.cancelled() => {
            info!("shutdown before proxy start");
            connection.close(0u32.into(), b"shutdown");
        }

        res = async {
            match config_request.protocol {
                Protocol::Udp => {
                    proxy_udp_stream(connection.clone(), app_socket, shutdown.clone()).await
                }
                Protocol::Tcp => {
                    proxy_tcp_stream(connection.clone(), app_socket, shutdown.clone()).await
                }
            }
        } => {
            res?;
        }
    }

    endpoint.wait_idle().await;
    Ok(())
}

/// The rustls crypto provider used for the QUIC tunnel.
// TODO(TD-9): `ring::default_provider` is deprecated since rustls 0.23.48
// (no post-quantum key exchange). Decide whether to move to aws-lc-rs.
#[allow(deprecated)]
pub(crate) fn crypto_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}
