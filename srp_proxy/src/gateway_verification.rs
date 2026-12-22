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

//! Verification of the gateway's identity (SEC-2).

use ed25519_dalek::{VerifyingKey, pkcs8::EncodePublicKey};
use rustls::{
    CertificateError, OtherError,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    pki_types::{CertificateDer, ServerName, UnixTime},
    server::ParsedCertificate,
};
use std::sync::Arc;
use thiserror::Error;

#[derive(Debug, Error)]
#[error("the gateway's key does not match gateway_pubkey")]
struct WrongGatewayKey;

/// Accepts exactly one gateway: the one that holds the private key to
/// `gateway_pubkey` from the proxy's config.
///
/// The certificate is only a container for that key, so its name, validity
/// and issuer do not matter. That the gateway really holds the private key
/// is proven by its signature over the TLS handshake (`verify_tls13_signature`).
#[derive(Debug)]
pub struct GatewayVerifier {
    /// DER-encoded SubjectPublicKeyInfo of the expected key.
    expected_key: Vec<u8>,
    provider: rustls::crypto::CryptoProvider,
}

impl GatewayVerifier {
    pub fn new(gateway_key: &VerifyingKey) -> Result<Arc<Self>, ed25519_dalek::pkcs8::spki::Error> {
        Ok(Arc::new(Self {
            expected_key: gateway_key.to_public_key_der()?.into_vec(),
            provider: crate::crypto_provider(),
        }))
    }
}

impl ServerCertVerifier for GatewayVerifier {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        let key = ParsedCertificate::try_from(end_entity)?.subject_public_key_info();
        if key.as_ref() == self.expected_key {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(CertificateError::Other(OtherError(Arc::new(WrongGatewayKey))).into())
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}
