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

//! `srp_proxy`: runs next to the application in the private network,
//! connects out to the gateway and forwards the tunnelled traffic to the
//! application (arc42 chapter 5).

use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use ed25519_dalek::{
    Signature, Signer, SigningKey, VerifyingKey,
    pkcs8::{DecodePrivateKey, DecodePublicKey, spki},
};
use log::{debug, info};
use quinn::crypto::rustls::QuicClientConfig;
use quinn::{
    ClientConfig, Connection, ConnectionError, Endpoint, TransportConfig, TransportErrorCode,
    VarInt,
};
use shared::{
    config::ProxySettings,
    protocol::{self, GatewayResponse, Protocol, ProtocolError, ProxyConfigRequest},
    service::error_chain,
    syslog::{EventKind, Syslog},
    traffic::{TunnelInfo, TunnelMonitor},
};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

mod forward_tcp;
mod forward_udp;
mod gateway_verification;

use forward_tcp::forward_tcp;
use forward_udp::forward_udp;
use gateway_verification::GatewayVerifier;

#[derive(Debug, Error)]
pub enum ProxyError {
    #[error("cannot read key file {path:?}")]
    ReadKey {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("invalid private key in {path:?} (expected PKCS#8 PEM)")]
    InvalidKey {
        path: PathBuf,
        source: ed25519_dalek::pkcs8::Error,
    },

    #[error("invalid gateway public key in {path:?} (expected Ed25519, SubjectPublicKeyInfo PEM)")]
    InvalidGatewayKey { path: PathBuf, source: spki::Error },

    #[error("cannot encode the gateway's public key")]
    EncodeGatewayKey(#[source] spki::Error),

    #[error("cannot bind local QUIC endpoint")]
    Bind(#[source] std::io::Error),

    #[error("invalid TLS configuration")]
    Tls(#[from] quinn::crypto::rustls::NoInitialCipherSuite),

    #[error("cannot connect to gateway")]
    Connect(#[from] quinn::ConnectError),

    #[error("connection to gateway lost")]
    Connection(#[from] quinn::ConnectionError),

    #[error("the gateway's key does not match gateway_pubkey: wrong key, or not the real gateway")]
    WrongGatewayKey,

    #[error("authentication to gateway failed")]
    Auth(#[source] ProtocolError),

    #[error("gateway rejected the config request")]
    Config(#[source] ProtocolError),

    #[error("forwarding failed: {0:#}")]
    Forwarding(anyhow::Error),
}

/// Everything a proxy needs to run.
pub struct ProxyOptions {
    pub name: String,
    pub signing_key: SigningKey,
    pub gateway: SocketAddr,
    /// The only gateway the proxy trusts.
    pub gateway_key: VerifyingKey,
    pub app: SocketAddr,
    pub request: ProxyConfigRequest,
    /// Where events about the tunnel and its traffic go.
    pub syslog: Syslog,
}

impl ProxyOptions {
    /// Build the options from the `[proxy]` config section. Reads the key
    /// files. Events are discarded unless `syslog` is set afterwards.
    pub fn from_settings(settings: &ProxySettings) -> Result<Self, ProxyError> {
        Ok(Self {
            name: settings.name.clone(),
            signing_key: load_signing_key(&settings.private_key)?,
            gateway: settings.gateway_socket(),
            gateway_key: load_gateway_key(&settings.gateway_pubkey)?,
            app: settings.app_socket(),
            request: settings.config_request(),
            syslog: Syslog::default(),
        })
    }
}

/// Read a PKCS#8 PEM Ed25519 private key.
pub fn load_signing_key(path: &Path) -> Result<SigningKey, ProxyError> {
    let pem = std::fs::read_to_string(path).map_err(|source| ProxyError::ReadKey {
        path: path.to_owned(),
        source,
    })?;
    SigningKey::from_pkcs8_pem(&pem).map_err(|source| ProxyError::InvalidKey {
        path: path.to_owned(),
        source,
    })
}

/// Read the gateway's Ed25519 public key (SubjectPublicKeyInfo PEM).
pub fn load_gateway_key(path: &Path) -> Result<VerifyingKey, ProxyError> {
    let pem = std::fs::read_to_string(path).map_err(|source| ProxyError::ReadKey {
        path: path.to_owned(),
        source,
    })?;
    VerifyingKey::from_public_key_pem(&pem).map_err(|source| ProxyError::InvalidGatewayKey {
        path: path.to_owned(),
        source,
    })
}

/// Connect to the gateway, authenticate, request the exposure and forward
/// traffic until the tunnel closes or `shutdown` is cancelled.
pub async fn run_proxy(
    options: ProxyOptions,
    shutdown: CancellationToken,
) -> Result<(), ProxyError> {
    let mut tunnel = None;
    let setup = async {
        let (_, connection) = tunnel.insert(connect(options.gateway, &options.gateway_key).await?);

        authenticate_to_gateway(connection, &options.signing_key, &options.name).await?;
        info!("successfully authenticated to gateway");

        info!("configuring gateway via config request");
        configure_gateway(connection, &options.request).await?;
        info!("gateway configuration succeeded");
        Ok::<_, ProxyError>(())
    };

    // Connecting to an unreachable gateway only times out after the QUIC
    // idle timeout (30 s): don't make a shutdown wait for that (BUG-17).
    let stopped = tokio::select! {
        _ = shutdown.cancelled() => true,
        res = setup => {
            res.inspect_err(|e| {
                options.syslog.send(EventKind::TunnelFailed, |f| {
                    f.value("peer", options.gateway)
                        .text("proxy", &options.name)
                        .text("reason", &error_chain(e));
                });
            })?;
            false
        }
    };
    let Some((endpoint, connection)) = tunnel else {
        info!("shutdown before the gateway was reached");
        return Ok(());
    };
    if stopped {
        info!("shutdown before the tunnel was established");
        // The gateway may already have opened the port. Tell it before the
        // process exits, otherwise it keeps the port until the connection
        // times out, and a restarted proxy is rejected (BUG-23).
        connection.close(0u32.into(), b"shutdown");
        endpoint.wait_idle().await;
        return Ok(());
    }

    let request = &options.request;
    let monitor = TunnelMonitor::start(
        options.syslog.clone(),
        TunnelInfo {
            proxy: &options.name,
            peer: options.gateway,
            protocol: request.protocol,
            exposed: SocketAddr::new(IpAddr::V4(request.expose_addr), request.expose_port),
            app: Some(options.app),
        },
    );

    let result = tokio::select! {
        res = async {
            match request.protocol {
                Protocol::Udp => {
                    forward_udp(connection.clone(), options.app, &monitor, shutdown.clone()).await
                }
                Protocol::Tcp => {
                    forward_tcp(connection.clone(), options.app, &monitor, shutdown.clone()).await
                }
            }
        } => res,

        never = monitor.send_summaries() => match never {},
    };
    monitor.finish(&connection);
    result.map_err(ProxyError::Forwarding)?;

    endpoint.wait_idle().await;
    Ok(())
}

/// Simultaneous client connections (= QUIC streams opened by the gateway)
/// per TCP tunnel. quinn's default of 100 was too low for a reverse proxy
/// (PERF-1).
const MAX_CONCURRENT_STREAMS: u32 = 4096;
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(10);
const DATAGRAM_BUFFER_BYTES: usize = 1_048_576;

/// TLS alert `certificate_unknown` (RFC 8446 §6).
const CERTIFICATE_UNKNOWN: u8 = 46;

/// Open the QUIC connection to the gateway, without any handshake. Fails if
/// the gateway does not hold the private key to `gateway_key`.
///
/// Returns the endpoint too: it must stay alive as long as the connection.
pub async fn connect(
    gateway: SocketAddr,
    gateway_key: &VerifyingKey,
) -> Result<(Endpoint, Connection), ProxyError> {
    let mut endpoint = Endpoint::client(local_bind_addr(gateway)).map_err(ProxyError::Bind)?;

    // Installing fails if a provider is already installed (e.g. when several
    // proxies run in one process, as in tests). That is fine: keep it.
    let _ = crypto_provider().install_default();

    let mut transport = TransportConfig::default();
    transport.max_concurrent_bidi_streams(VarInt::from_u32(MAX_CONCURRENT_STREAMS));
    transport.max_concurrent_uni_streams(VarInt::from_u32(0));
    transport.keep_alive_interval(Some(KEEP_ALIVE_INTERVAL));
    transport.datagram_receive_buffer_size(Some(DATAGRAM_BUFFER_BYTES));
    transport.datagram_send_buffer_size(DATAGRAM_BUFFER_BYTES);

    // "Dangerous" because it replaces the usual check against certificate
    // authorities. The verifier is stricter: it accepts a single key.
    let verifier = GatewayVerifier::new(gateway_key).map_err(ProxyError::EncodeGatewayKey)?;
    let mut client_config = ClientConfig::new(Arc::new(QuicClientConfig::try_from(
        rustls::ClientConfig::builder()
            .dangerous()
            .with_custom_certificate_verifier(verifier)
            .with_no_client_auth(),
    )?));
    client_config.transport_config(Arc::new(transport));
    endpoint.set_default_client_config(client_config);

    info!("connecting to {gateway}");
    let connection = endpoint
        .connect(gateway, "localhost")?
        .await
        .map_err(|e| match e {
            // `CertificateError::Other`, which only our verifier returns.
            ConnectionError::TransportError(e)
                if e.code == TransportErrorCode::crypto(CERTIFICATE_UNKNOWN) =>
            {
                ProxyError::WrongGatewayKey
            }
            e => e.into(),
        })?;
    info!("connected to {}", connection.remote_address());
    Ok((endpoint, connection))
}

/// Local address for the proxy's QUIC socket: any interface, any port, in
/// the gateway's address family.
///
/// Binding to `127.0.0.1` (as before) only works if the gateway is reachable
/// over loopback; for any other gateway `sendmsg` fails with EINVAL (#49).
fn local_bind_addr(gateway: SocketAddr) -> SocketAddr {
    let ip = match gateway {
        SocketAddr::V4(_) => IpAddr::V4(Ipv4Addr::UNSPECIFIED),
        SocketAddr::V6(_) => IpAddr::V6(Ipv6Addr::UNSPECIFIED),
    };
    SocketAddr::new(ip, 0)
}

/// Authenticate to the gateway on the first control stream by signing its
/// challenge.
async fn authenticate_to_gateway(
    connection: &Connection,
    signing_key: &SigningKey,
    name: &str,
) -> Result<(), ProxyError> {
    info!("Trying to authenticate to gateway");
    let (mut send, mut recv) = connection.open_bi().await?;

    let result = async {
        protocol::send_hello(&mut send, name).await?;
        let nonce = protocol::recv_challenge(&mut recv).await?;
        let mut binding = [0u8; protocol::CHANNEL_BINDING_SIZE];
        connection
            .export_keying_material(&mut binding, protocol::CHANNEL_BINDING_LABEL, b"")
            .map_err(|_| {
                ProtocolError::Io(std::io::Error::other("cannot derive TLS channel binding"))
            })?;
        let signature: Signature = signing_key.sign(&protocol::auth_message(&nonce, &binding));
        protocol::send_signature(&mut send, &signature.to_bytes()).await?;
        info!("Signature Sent");

        let response: GatewayResponse = protocol::recv_message(&mut recv).await?;
        info!("Got valid response");
        response.into_result()
    };
    result.await.map_err(ProxyError::Auth)
}

/// Send the config request on the second control stream and wait for the
/// gateway's answer.
async fn configure_gateway(
    connection: &Connection,
    request: &ProxyConfigRequest,
) -> Result<(), ProxyError> {
    let (mut send, mut recv) = connection.open_bi().await?;

    let result = async {
        debug!("sending config request to gateway: {request:?}");
        protocol::send_message(&mut send, request).await?;

        let response: GatewayResponse = protocol::recv_message(&mut recv).await?;
        debug!("received response {:?} from gateway", response);
        response.into_result()
    };
    result.await.map_err(ProxyError::Config)
}

/// The rustls crypto provider used for the QUIC tunnel.
// TODO(TD-9): `ring::default_provider` is deprecated since rustls 0.23.48
// (no post-quantum key exchange). Decide whether to move to aws-lc-rs.
#[allow(deprecated)]
pub(crate) fn crypto_provider() -> rustls::crypto::CryptoProvider {
    rustls::crypto::ring::default_provider()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rcgen::{CertificateParams, KeyPair, PKCS_ED25519};
    use rustls::pki_types::PrivatePkcs8KeyDer;

    #[test]
    fn binds_to_any_interface_in_the_gateways_address_family() {
        assert_eq!(
            local_bind_addr("172.25.0.2:7000".parse().unwrap()),
            "0.0.0.0:0".parse().unwrap()
        );
        assert_eq!(
            local_bind_addr("127.0.0.1:7000".parse().unwrap()),
            "0.0.0.0:0".parse().unwrap()
        );
        assert_eq!(
            local_bind_addr("[2001:db8::1]:7000".parse().unwrap()),
            "[::]:0".parse().unwrap()
        );
    }

    /// A gateway that accepts the connection and then never answers.
    fn silent_gateway() -> (Endpoint, VerifyingKey) {
        let _ = crypto_provider().install_default();
        let key = KeyPair::generate_for(&PKCS_ED25519).unwrap();
        let cert = CertificateParams::new(vec!["localhost".into()])
            .unwrap()
            .self_signed(&key)
            .unwrap();
        let config = quinn::ServerConfig::with_single_cert(
            vec![cert.into()],
            PrivatePkcs8KeyDer::from(key.serialize_der()).into(),
        )
        .unwrap();
        let endpoint = Endpoint::server(config, "127.0.0.1:0".parse().unwrap()).unwrap();
        let public_key = VerifyingKey::from_public_key_pem(&key.public_key_pem()).unwrap();
        (endpoint, public_key)
    }

    #[tokio::test]
    async fn the_gateway_learns_about_a_shutdown_during_the_handshake() {
        // BUG-23
        let (gateway, gateway_key) = silent_gateway();
        let options = ProxyOptions {
            name: "web".into(),
            signing_key: SigningKey::from_bytes(&[1; 32]),
            gateway: gateway.local_addr().unwrap(),
            gateway_key,
            app: "127.0.0.1:9".parse().unwrap(),
            request: ProxyConfigRequest {
                expose_addr: Ipv4Addr::LOCALHOST,
                expose_port: 8080,
                protocol: Protocol::Tcp,
                server_names: vec![],
            },
            syslog: Syslog::default(),
        };
        let shutdown = CancellationToken::new();
        let stop = shutdown.clone();
        // With a runtime of its own, the proxy cannot send anything after
        // `run_proxy` has returned, as if the process had exited.
        let proxy = std::thread::spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(run_proxy(options, stop))
        });

        let connection = gateway.accept().await.unwrap().await.unwrap();
        // The proxy has started to authenticate.
        let _stream = connection.accept_bi().await.unwrap();
        shutdown.cancel();

        let reason = tokio::time::timeout(Duration::from_secs(5), connection.closed())
            .await
            .expect("the gateway was not told that the proxy has stopped");
        assert!(
            matches!(reason, ConnectionError::ApplicationClosed(_)),
            "{reason}"
        );
        proxy.join().unwrap().unwrap();
    }
}
