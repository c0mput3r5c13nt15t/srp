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

use std::{collections::HashMap, path::PathBuf};

use ed25519_dalek::{
    Signature, SigningKey, VerifyingKey,
    pkcs8::{DecodePublicKey, spki},
};
use log::{debug, info};
use rand::Rng;
use shared::protocol::{self, ChannelBinding, GatewayResponse, NONCE_SIZE, ProtocolError};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};

use crate::PublicKeys;

#[derive(Debug, Error)]
pub enum AuthError {
    #[error(transparent)]
    Protocol(#[from] ProtocolError),

    #[error("proxy {0:?} sent an invalid signature or is unknown")]
    Rejected(String),
}

/// A proxy public key from the gateway config that cannot be used.
#[derive(Debug, Error)]
pub enum KeyError {
    #[error("cannot read public key file {path:?} of proxy {proxy:?}")]
    Read {
        proxy: String,
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("invalid public key in {path:?} of proxy {proxy:?}")]
    Invalid {
        proxy: String,
        path: PathBuf,
        source: spki::Error,
    },

    #[error("weak (small-order) public key in {path:?} of proxy {proxy:?}")]
    Weak { proxy: String, path: PathBuf },
}

/// The proxies' public keys, loaded once when the gateway starts.
///
/// Loading up front means authentication does no file I/O, so a known and
/// an unknown proxy name take the same time to process (SEC-3).
pub(crate) struct KeyStore {
    keys: HashMap<String, VerifyingKey>,
    /// Stands in for unknown names, see [`authenticate_proxy`].
    placeholder: VerifyingKey,
}

impl KeyStore {
    pub(crate) fn load(pubkeys: &PublicKeys) -> Result<Self, KeyError> {
        let mut keys = HashMap::with_capacity(pubkeys.len());
        for (proxy, path) in pubkeys {
            let pem = std::fs::read_to_string(path).map_err(|source| KeyError::Read {
                proxy: proxy.clone(),
                path: path.clone(),
                source,
            })?;
            let key =
                VerifyingKey::from_public_key_pem(&pem).map_err(|source| KeyError::Invalid {
                    proxy: proxy.clone(),
                    path: path.clone(),
                    source,
                })?;
            if key.is_weak() {
                return Err(KeyError::Weak {
                    proxy: proxy.clone(),
                    path: path.clone(),
                });
            }
            keys.insert(proxy.clone(), key);
        }
        Ok(Self {
            keys,
            placeholder: placeholder_key(),
        })
    }

    pub(crate) fn contains(&self, name: &str) -> bool {
        self.keys.contains_key(name)
    }

    /// The key for `name`, or the placeholder key. The flag says which.
    fn get(&self, name: &str) -> (&VerifyingKey, bool) {
        match self.keys.get(name) {
            Some(key) => (key, true),
            None => (&self.placeholder, false),
        }
    }
}

/// Authenticate a proxy on its first control stream.
///
/// Returns the proxy's name if the signature is valid. The proxy is told
/// whether authentication succeeded, but never why it failed.
pub(crate) async fn authenticate_proxy<R, W>(
    recv: &mut R,
    send: &mut W,
    keys: &KeyStore,
    binding: &ChannelBinding,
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

    /* The proxy must not learn why authentication failed: an unknown name
     * must look exactly like a known name with a wrong signature, in the
     * answer and in timing, so names cannot be brute-forced.
     *
     * For unknown names the signature is therefore checked against a random,
     * valid placeholder key, and the result is discarded via
     * `name_is_known`: an unknown name is never accepted, whatever was sent.
     *
     * `verify_strict` rejects weak (small-order) keys and signature points.
     * Plain `verify` accepts forged signatures for such keys (SEC-1).
     */
    let (verifying_key, name_is_known) = keys.get(&proxy_name);
    let message = protocol::auth_message(&nonce, binding);
    let signature_is_valid = verifying_key.verify_strict(&message, &signature).is_ok();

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

    fn keys() -> KeyStore {
        let pubkeys = PublicKeys::from([("tcp_proxy".into(), key_path("sample_pubkey_tcp.pem"))]);
        KeyStore::load(&pubkeys).unwrap()
    }

    /// Run the gateway side against a scripted proxy that signs with `key`.
    async fn run(
        name: &str,
        key: &SigningKey,
    ) -> (Result<String, AuthError>, Result<(), ProtocolError>) {
        run_with_bindings(name, key, &[7; 32], &[7; 32]).await
    }

    /// `gateway_binding` / `proxy_binding` differ when a man in the middle
    /// relays the handshake between two TLS sessions.
    async fn run_with_bindings(
        name: &str,
        key: &SigningKey,
        gateway_binding: &ChannelBinding,
        proxy_binding: &ChannelBinding,
    ) -> (Result<String, AuthError>, Result<(), ProtocolError>) {
        let (gateway_io, proxy_io) = duplex(4096);
        let (mut g_recv, mut g_send) = split(gateway_io);
        let (mut p_recv, mut p_send) = split(proxy_io);
        let keys = keys();

        let gateway = authenticate_proxy(&mut g_recv, &mut g_send, &keys, gateway_binding);
        let proxy = async {
            protocol::send_hello(&mut p_send, name).await?;
            let nonce = protocol::recv_challenge(&mut p_recv).await?;
            let message = protocol::auth_message(&nonce, proxy_binding);
            protocol::send_signature(&mut p_send, &key.sign(&message).to_bytes()).await?;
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

    #[tokio::test]
    async fn rejects_signature_relayed_from_another_tls_session() {
        // SEC-2: a valid signature, but for a different TLS session.
        let key = signing_key("sample_privkey_tcp.pem");
        let (gateway, proxy) = run_with_bindings("tcp_proxy", &key, &[1; 32], &[2; 32]).await;
        assert!(gateway.is_err());
        assert!(matches!(proxy, Err(ProtocolError::Rejected(_))));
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
            let keys = keys();

            let gateway = authenticate_proxy(&mut g_recv, &mut g_send, &keys, &[7; 32]);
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

    #[test]
    fn loading_fails_for_missing_invalid_and_weak_keys() {
        let dir = std::env::temp_dir().join(format!("srp-keys-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let missing = PublicKeys::from([("p".into(), dir.join("missing.pem"))]);
        assert!(matches!(
            KeyStore::load(&missing),
            Err(KeyError::Read { .. })
        ));

        // A private key is not a public key.
        let invalid = PublicKeys::from([("p".into(), key_path("sample_privkey_tcp.pem"))]);
        assert!(matches!(
            KeyStore::load(&invalid),
            Err(KeyError::Invalid { .. })
        ));

        use ed25519_dalek::pkcs8::{EncodePublicKey, spki::der::pem::LineEnding};
        let weak = VerifyingKey::from_bytes(&[0u8; 32]).unwrap();
        let weak_path = dir.join("weak.pem");
        std::fs::write(&weak_path, weak.to_public_key_pem(LineEnding::LF).unwrap()).unwrap();
        let weak = PublicKeys::from([("p".into(), weak_path)]);
        assert!(matches!(KeyStore::load(&weak), Err(KeyError::Weak { .. })));

        std::fs::remove_dir_all(dir).unwrap();
    }
}
