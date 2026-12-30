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
use quinn::{Endpoint, ServerConfig};
use rcgen::{CertificateParams, KeyPair};
use rustls::pki_types::PrivatePkcs8KeyDer;
use shared::quic;
use std::{net::SocketAddr, path::Path, sync::Arc};

use crate::GatewayError;

/// Bind the endpoint. The gateway identifies itself with the Ed25519 key in
/// `private_key`, which the proxies know (SEC-2).
pub(crate) fn make_gateway_endpoint(
    bind_addr: SocketAddr,
    private_key: &Path,
) -> Result<Endpoint, GatewayError> {
    let key = load_key_pair(private_key)?;
    Endpoint::server(server_config(&key)?, bind_addr).map_err(GatewayError::Bind)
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

fn server_config(key: &KeyPair) -> Result<ServerConfig, GatewayError> {
    // The proxies check the key, not the certificate, so a new certificate
    // on every start is fine.
    let cert = CertificateParams::new(vec!["localhost".into()])?.self_signed(key)?;
    let private_key = PrivatePkcs8KeyDer::from(key.serialize_der());

    let mut config = ServerConfig::with_single_cert(vec![cert.into()], private_key.into())?;
    config.transport_config(Arc::new(quic::transport_config()));

    Ok(config)
}
