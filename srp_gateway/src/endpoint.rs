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

//! The QUIC endpoint the proxies connect to.

use ed25519_dalek::{SigningKey, pkcs8::DecodePrivateKey};
use quinn::{Endpoint, ServerConfig, TransportConfig};
use rcgen::{CertificateParams, KeyPair};
use rustls::pki_types::PrivatePkcs8KeyDer;
use std::{net::SocketAddr, path::Path, sync::Arc, time::Duration};

use crate::GatewayError;

const QUIC_KEEP_ALIVE_INTERVAL_SEC: Duration = Duration::from_secs(10);
const QUIC_DATAGRAM_BUFFER_BYTES: usize = 1_048_576;

/// Bind the endpoint. The gateway identifies itself with the Ed25519 key in
/// `private_key`, which the proxies know (SEC-2).
pub(crate) fn make_gateway_endpoint(
    bind_addr: SocketAddr,
    private_key: &Path,
) -> Result<Endpoint, GatewayError> {
    let key = load_key_pair(private_key)?;
    Endpoint::server(configure_gateway(&key)?, bind_addr).map_err(GatewayError::Bind)
}

/// Read the gateway's PKCS#8 PEM Ed25519 private key.
fn load_key_pair(path: &Path) -> Result<KeyPair, GatewayError> {
    let pem = std::fs::read_to_string(path).map_err(|source| GatewayError::ReadPrivateKey {
        path: path.to_owned(),
        source,
    })?;
    // rcgen would accept other key types, too; proxies only accept Ed25519.
    SigningKey::from_pkcs8_pem(&pem).map_err(|source| GatewayError::InvalidPrivateKey {
        path: path.to_owned(),
        source,
    })?;
    Ok(KeyPair::from_pem(&pem)?)
}

fn configure_gateway(key: &KeyPair) -> Result<ServerConfig, GatewayError> {
    // The proxies check the key, not the certificate, so a new certificate
    // on every start is fine.
    let cert = CertificateParams::new(vec!["localhost".into()])?.self_signed(key)?;
    let private_key = PrivatePkcs8KeyDer::from(key.serialize_der());

    let mut transport = TransportConfig::default();
    transport.max_concurrent_uni_streams(0_u8.into());
    transport.keep_alive_interval(Some(QUIC_KEEP_ALIVE_INTERVAL_SEC));
    transport.datagram_receive_buffer_size(Some(QUIC_DATAGRAM_BUFFER_BYTES));
    transport.datagram_send_buffer_size(QUIC_DATAGRAM_BUFFER_BYTES);

    let mut server_config = ServerConfig::with_single_cert(vec![cert.into()], private_key.into())?;
    server_config.transport_config(Arc::new(transport));

    Ok(server_config)
}
