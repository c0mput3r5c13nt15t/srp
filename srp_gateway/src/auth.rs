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

//! Gateway side of the proxy authentication (challenge-response, Ed25519).

use ed25519_dalek::{
    Signature, SigningKey, VerifyingKey,
    pkcs8::{DecodePublicKey, spki},
};
use log::{debug, info};
use rand::Rng;
use shared::protocol::{self, GatewayResponse, NONCE_SIZE, ProtocolError};
use std::path::PathBuf;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::PublicKeys;

#[derive(Debug, Error)]
pub enum AuthError {
    #[error(transparent)]
    Protocol(#[from] ProtocolError),

    #[error("cannot read public key file {path:?}")]
    ReadKey {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("invalid public key in {path:?}")]
    InvalidKey { path: PathBuf, source: spki::Error },

    #[error("proxy {0:?} sent an invalid signature or is unknown")]
    Rejected(String),
}

/// Authenticate a proxy on its first control stream.
///
/// Returns the proxy's name if the signature is valid. The proxy is told
/// whether authentication succeeded, but never why it failed.
pub(crate) async fn authenticate_proxy<R, W>(
    recv: &mut R,
    send: &mut W,
    pubkeys: &PublicKeys,
) -> Result<String, AuthError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    info!("Starting authentication of proxy");

    let proxy_name = protocol::recv_hello(recv).await?;
    info!("Proxy identified as {}", proxy_name);

    let mut nonce = [0u8; NONCE_SIZE];
    rand::rng().fill_bytes(&mut nonce);
    protocol::send_challenge(send, &nonce).await?;

    let signature = Signature::from(&protocol::recv_signature(recv).await?);
    debug!("Received signature {:?}", signature);

    /* In order to make sure that the proxy does not know why the authentication fails,
     * this section mustn't prematurely terminate UNLESS there is an issue with the
     * gateway configuration.
     * This section results in a premature exit iff
     * 1) The filepath for the pubkey.pem can't be resolved
     * 2) The filepath for the pubkey can be resolved but the file is not a valid PKCS#8 format
     *
     * This section may in particular not prematurely exit if
     * 1) The hostname is unknown
     * as this would give a potential attacker the ability to brute-force hostnames
     */

    let known_key = match pubkeys.get(&proxy_name) {
        Some(path) => {
            let pem = std::fs::read_to_string(path).map_err(|source| AuthError::ReadKey {
                path: path.clone(),
                source,
            })?;
            Some(VerifyingKey::from_public_key_pem(&pem).map_err(|source| {
                AuthError::InvalidKey {
                    path: path.clone(),
                    source,
                }
            })?)
        }
        None => None,
    };
    let name_is_known = known_key.is_some();

    /* Validate the signature.
     * For unknown names the signature is checked against a random, valid
     * placeholder key, so that the work done (and the answer) is the same as
     * for a known name with a wrong signature. The result is discarded via
     * `name_is_known`: an unknown name is never accepted, whatever was sent.
     *
     * `verify_strict` rejects weak (small-order) keys and signature points.
     * Plain `verify` accepts forged signatures for such keys (SEC-1).
     */
    let verifying_key = known_key.unwrap_or_else(placeholder_key);
    let signature_is_valid = verifying_key.verify_strict(&nonce, &signature).is_ok();

    let response = if name_is_known & signature_is_valid {
        info!("Proxy {proxy_name} authenticated successfully");
        GatewayResponse::success()
    } else {
        GatewayResponse::error("Failed to Authenticate Proxy")
    };

    protocol::send_message(send, &response).await?;
    info!("Sent response to proxy");

    if response.success {
        Ok(proxy_name)
    } else {
        Err(AuthError::Rejected(proxy_name))
    }
}

/// A random, valid (not small-order) key that no proxy can sign for.
fn placeholder_key() -> VerifyingKey {
    let mut secret = [0u8; ed25519_dalek::SECRET_KEY_LENGTH];
    rand::rng().fill_bytes(&mut secret);
    SigningKey::from_bytes(&secret).verifying_key()
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, pkcs8::DecodePrivateKey};
    use std::path::PathBuf;
    use tokio::io::{duplex, split};

    fn key_path(file: &str) -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../examples/keys")
            .join(file)
    }

    fn signing_key(file: &str) -> SigningKey {
        SigningKey::from_pkcs8_pem(&std::fs::read_to_string(key_path(file)).unwrap()).unwrap()
    }

    fn pubkeys() -> PublicKeys {
        PublicKeys::from([("tcp_proxy".into(), key_path("sample_pubkey_tcp.pem"))])
    }

    /// Run the gateway side against a scripted proxy that signs with `key`.
    async fn run(
        name: &str,
        key: &SigningKey,
    ) -> (Result<String, AuthError>, Result<(), ProtocolError>) {
        let (gateway_io, proxy_io) = duplex(4096);
        let (mut g_recv, mut g_send) = split(gateway_io);
        let (mut p_recv, mut p_send) = split(proxy_io);
        let table = pubkeys();

        let gateway = authenticate_proxy(&mut g_recv, &mut g_send, &table);
        let proxy = async {
            protocol::send_hello(&mut p_send, name).await?;
            let nonce = protocol::recv_challenge(&mut p_recv).await?;
            protocol::send_signature(&mut p_send, &key.sign(&nonce).to_bytes()).await?;
            protocol::recv_message::<_, GatewayResponse>(&mut p_recv)
                .await?
                .into_result()
        };
        tokio::join!(gateway, proxy)
    }

    #[tokio::test]
    async fn accepts_known_proxy_with_matching_key() {
        let (gateway, proxy) = run("tcp_proxy", &signing_key("sample_privkey_tcp.pem")).await;
        assert_eq!(gateway.unwrap(), "tcp_proxy");
        proxy.unwrap();
    }

    #[tokio::test]
    async fn rejects_known_proxy_with_wrong_key() {
        let (gateway, proxy) = run("tcp_proxy", &signing_key("sample_privkey_udp.pem")).await;
        assert!(gateway.is_err());
        assert!(matches!(proxy, Err(ProtocolError::Rejected(_))));
    }

    #[tokio::test]
    async fn rejects_unknown_proxy_with_the_same_answer() {
        let (_, wrong_key) = run("tcp_proxy", &signing_key("sample_privkey_udp.pem")).await;
        let (gateway, unknown) = run("nobody", &signing_key("sample_privkey_tcp.pem")).await;
        assert!(gateway.is_err());
        // The proxy must not be able to tell an unknown name from a wrong key.
        assert_eq!(
            unknown.unwrap_err().to_string(),
            wrong_key.unwrap_err().to_string()
        );
    }

    /// Regression test for SEC-1.
    ///
    /// Signature `(R = identity, s = 0)` satisfies the cofactorless check
    /// `[s]B == R + [k]A` whenever `[k]A` is the identity. For a small-order
    /// key `A` that happens for roughly a quarter of all nonces. The gateway
    /// must reject it, for unknown names and for every key.
    ///
    /// Before the fix this was accepted within a few attempts.
    #[tokio::test]
    async fn rejects_forged_signature_for_weak_placeholder_key() {
        let mut forged = [0u8; 64];
        forged[0] = 1; // compressed Edwards identity point (y = 1); s = 0

        for attempt in 0..64 {
            let (gateway_io, proxy_io) = duplex(4096);
            let (mut g_recv, mut g_send) = split(gateway_io);
            let (mut p_recv, mut p_send) = split(proxy_io);
            let table = pubkeys();

            let gateway = authenticate_proxy(&mut g_recv, &mut g_send, &table);
            let attacker = async {
                protocol::send_hello(&mut p_send, "nobody").await?;
                protocol::recv_challenge(&mut p_recv).await?;
                protocol::send_signature(&mut p_send, &forged).await?;
                protocol::recv_message::<_, GatewayResponse>(&mut p_recv).await
            };
            let (gateway, answer) = tokio::join!(gateway, attacker);
            assert!(
                gateway.is_err() && !answer.unwrap().success,
                "forged signature accepted for an unknown proxy name (attempt {attempt})"
            );
        }
    }
}
