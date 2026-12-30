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

//! Control protocol between proxy and gateway.
//!
//! Both sides use the functions in this module, so the wire format is defined
//! in exactly one place. All functions are generic over tokio's
//! `AsyncRead`/`AsyncWrite`: in production they run on QUIC streams, in unit
//! tests on in-memory pipes.
//!
//! # Handshake (see arc42 chapter 6)
//!
//! 1. Authentication, on the first bidirectional stream (opened by the proxy):
//!    - proxy → gateway: [`send_hello`]: `u32` big-endian length + UTF-8 proxy name
//!    - gateway → proxy: [`send_challenge`]: [`NONCE_SIZE`] random bytes
//!    - proxy → gateway: [`send_signature`]: Ed25519 signature over
//!      [`auth_message`]`(nonce, channel binding)`
//!    - gateway → proxy: [`send_message`]: a JSON [`GatewayResponse`], then end of stream
//! 2. Configuration, on the second bidirectional stream:
//!    - proxy → gateway: [`send_message`]: a JSON [`ProxyConfigRequest`], then end of stream
//!    - gateway → proxy: [`send_message`]: a JSON [`GatewayResponse`], then end of stream

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use crate::server_name::ServerName;

/// Length of the random challenge the gateway sends to the proxy.
pub const NONCE_SIZE: usize = 32;

pub type Nonce = [u8; NONCE_SIZE];

/// Length of an Ed25519 signature.
pub const SIGNATURE_SIZE: usize = 64;

pub type SignatureBytes = [u8; SIGNATURE_SIZE];

/// Allowed length of a proxy name in bytes.
pub const PROXY_NAME_LEN: std::ops::RangeInclusive<usize> = 1..=128;

/// Upper bound for a JSON control message.
pub const MAX_MESSAGE_SIZE: usize = 64 * 1024;

/// Length of the channel binding value, see [`auth_message`].
pub const CHANNEL_BINDING_SIZE: usize = 32;

/// TLS exporter label for the channel binding (RFC 5705 / RFC 8446 §7.5).
pub const CHANNEL_BINDING_LABEL: &[u8] = b"EXPORTER-srp-proxy-authentication-v1";

pub type ChannelBinding = [u8; CHANNEL_BINDING_SIZE];

/// The message the proxy signs to authenticate.
///
/// It contains the gateway's nonce and a *channel binding*: a value both
/// sides derive from their TLS session (see [`crate::quic::channel_binding`]). A man in the middle has two different TLS
/// sessions, so a signature it relays from the proxy is invalid at the real
/// gateway (SEC-2). The context string keeps the signature from being valid
/// in any other protocol.
pub fn auth_message(nonce: &Nonce, binding: &ChannelBinding) -> Vec<u8> {
    const CONTEXT: &[u8] = b"srp proxy authentication v1\0";
    [CONTEXT, nonce, binding].concat()
}

/// Transport protocol of the exposed service.
#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Copy, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    Tcp,
    Udp,
}

impl std::fmt::Display for Protocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        })
    }
}

/// Sent by the proxy after authentication: what the gateway should expose.
#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Debug)]
pub struct ProxyConfigRequest {
    pub expose_addr: Ipv4Addr,
    pub expose_port: u16,
    pub protocol: Protocol,
    /// Share the port with other proxies and only receive the clients that
    /// ask for one of these names (TLS SNI). Empty: the whole port.
    ///
    /// Gateways of version 1.0 do not know this field and expose the whole
    /// port, so the gateway has to be updated first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub server_names: Vec<ServerName>,
}

impl ProxyConfigRequest {
    /// The address the gateway should open.
    pub fn expose_socket(&self) -> SocketAddr {
        SocketAddr::new(IpAddr::V4(self.expose_addr), self.expose_port)
    }
}

/// The gateway's answer to an authentication attempt or a config request.
#[derive(Serialize, Deserialize, PartialEq, Eq, Clone, Debug)]
pub struct GatewayResponse {
    pub success: bool,
    pub error_message: Option<String>,
}

impl GatewayResponse {
    pub fn success() -> Self {
        Self {
            success: true,
            error_message: None,
        }
    }

    pub fn error(msg: impl Into<String>) -> Self {
        Self {
            success: false,
            error_message: Some(msg.into()),
        }
    }

    /// `Ok(())` on success, otherwise [`ProtocolError::Rejected`] with the
    /// gateway's reason.
    pub fn into_result(self) -> Result<(), ProtocolError> {
        if self.success {
            Ok(())
        } else {
            Err(ProtocolError::Rejected(
                self.error_message
                    .unwrap_or_else(|| "no reason given".to_owned()),
            ))
        }
    }
}

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("control stream I/O failed")]
    Io(#[from] std::io::Error),

    #[error("cannot derive the TLS channel binding")]
    ChannelBinding,

    #[error("invalid proxy name length {0} (allowed: {min}..={max} bytes)", min = PROXY_NAME_LEN.start(), max = PROXY_NAME_LEN.end())]
    InvalidNameLength(usize),

    #[error("proxy name is not valid UTF-8")]
    InvalidNameEncoding(#[from] std::string::FromUtf8Error),

    #[error("control message is larger than {MAX_MESSAGE_SIZE} bytes")]
    MessageTooLarge,

    #[error("malformed control message")]
    MalformedMessage(#[from] serde_json::Error),

    #[error("rejected by gateway: {0}")]
    Rejected(String),
}

/// Proxy → gateway: announce the proxy's name.
pub async fn send_hello<W>(w: &mut W, name: &str) -> Result<(), ProtocolError>
where
    W: AsyncWrite + Unpin,
{
    if !PROXY_NAME_LEN.contains(&name.len()) {
        return Err(ProtocolError::InvalidNameLength(name.len()));
    }
    // The range check above guarantees that the length fits into a u32.
    w.write_u32(name.len() as u32).await?;
    w.write_all(name.as_bytes()).await?;
    Ok(())
}

/// Gateway side of [`send_hello`].
pub async fn recv_hello<R>(r: &mut R) -> Result<String, ProtocolError>
where
    R: AsyncRead + Unpin,
{
    let len = r.read_u32().await? as usize;
    if !PROXY_NAME_LEN.contains(&len) {
        return Err(ProtocolError::InvalidNameLength(len));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf).await?;
    Ok(String::from_utf8(buf)?)
}

/// Gateway → proxy: the challenge the proxy has to sign.
pub async fn send_challenge<W>(w: &mut W, nonce: &Nonce) -> Result<(), ProtocolError>
where
    W: AsyncWrite + Unpin,
{
    w.write_all(nonce).await?;
    Ok(())
}

/// Proxy side of [`send_challenge`].
pub async fn recv_challenge<R>(r: &mut R) -> Result<Nonce, ProtocolError>
where
    R: AsyncRead + Unpin,
{
    let mut nonce = [0u8; NONCE_SIZE];
    r.read_exact(&mut nonce).await?;
    Ok(nonce)
}

/// Proxy → gateway: the signature over the challenge.
pub async fn send_signature<W>(w: &mut W, signature: &SignatureBytes) -> Result<(), ProtocolError>
where
    W: AsyncWrite + Unpin,
{
    w.write_all(signature).await?;
    Ok(())
}

/// Gateway side of [`send_signature`].
pub async fn recv_signature<R>(r: &mut R) -> Result<SignatureBytes, ProtocolError>
where
    R: AsyncRead + Unpin,
{
    let mut signature = [0u8; SIGNATURE_SIZE];
    r.read_exact(&mut signature).await?;
    Ok(signature)
}

/// Send `msg` as JSON and end the stream (on QUIC: `finish`).
pub async fn send_message<W, T>(w: &mut W, msg: &T) -> Result<(), ProtocolError>
where
    W: AsyncWrite + Unpin,
    T: Serialize,
{
    let bytes = serde_json::to_vec(msg)?;
    w.write_all(&bytes).await?;
    w.shutdown().await?;
    Ok(())
}

/// Read a JSON message that ends with the end of the stream.
pub async fn recv_message<R, T>(r: &mut R) -> Result<T, ProtocolError>
where
    R: AsyncRead + Unpin,
    T: DeserializeOwned,
{
    let mut buf = Vec::new();
    r.take(MAX_MESSAGE_SIZE as u64 + 1)
        .read_to_end(&mut buf)
        .await?;
    if buf.len() > MAX_MESSAGE_SIZE {
        return Err(ProtocolError::MessageTooLarge);
    }
    Ok(serde_json::from_slice(&buf)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::duplex;

    #[tokio::test]
    async fn hello_roundtrip() {
        let (mut a, mut b) = duplex(1024);
        send_hello(&mut a, "tcp_proxy").await.unwrap();
        assert_eq!(recv_hello(&mut b).await.unwrap(), "tcp_proxy");
    }

    #[tokio::test]
    async fn hello_accepts_the_longest_allowed_name() {
        let name = "x".repeat(*PROXY_NAME_LEN.end());
        let (mut a, mut b) = duplex(1024);
        send_hello(&mut a, &name).await.unwrap();
        assert_eq!(recv_hello(&mut b).await.unwrap(), name);
    }

    #[tokio::test]
    async fn send_hello_rejects_invalid_name_lengths() {
        let (mut a, _b) = duplex(1024);
        for name in [String::new(), "x".repeat(129)] {
            assert!(matches!(
                send_hello(&mut a, &name).await,
                Err(ProtocolError::InvalidNameLength(_))
            ));
        }
    }

    #[tokio::test]
    async fn recv_hello_rejects_invalid_name_lengths() {
        for len in [0u32, 129, u32::MAX] {
            let (mut a, mut b) = duplex(1024);
            a.write_u32(len).await.unwrap();
            assert!(matches!(
                recv_hello(&mut b).await,
                Err(ProtocolError::InvalidNameLength(l)) if l == len as usize
            ));
        }
    }

    #[tokio::test]
    async fn recv_hello_rejects_invalid_utf8() {
        let (mut a, mut b) = duplex(1024);
        a.write_u32(2).await.unwrap();
        a.write_all(&[0xff, 0xfe]).await.unwrap();
        assert!(matches!(
            recv_hello(&mut b).await,
            Err(ProtocolError::InvalidNameEncoding(_))
        ));
    }

    #[tokio::test]
    async fn recv_hello_fails_on_truncated_name() {
        let (mut a, mut b) = duplex(1024);
        a.write_u32(10).await.unwrap();
        a.write_all(b"short").await.unwrap();
        drop(a);
        assert!(matches!(
            recv_hello(&mut b).await,
            Err(ProtocolError::Io(_))
        ));
    }

    #[tokio::test]
    async fn challenge_and_signature_roundtrip() {
        let (mut a, mut b) = duplex(1024);
        let nonce = [7u8; NONCE_SIZE];
        let signature = [9u8; SIGNATURE_SIZE];
        send_challenge(&mut a, &nonce).await.unwrap();
        send_signature(&mut a, &signature).await.unwrap();
        assert_eq!(recv_challenge(&mut b).await.unwrap(), nonce);
        assert_eq!(recv_signature(&mut b).await.unwrap(), signature);
    }

    #[tokio::test]
    async fn config_request_roundtrip() {
        let request = ProxyConfigRequest {
            expose_addr: Ipv4Addr::new(0, 0, 0, 0),
            expose_port: 8080,
            protocol: Protocol::Udp,
            server_names: vec!["*.example.com".parse().unwrap()],
        };
        let (mut a, mut b) = duplex(1024);
        send_message(&mut a, &request).await.unwrap();
        let received: ProxyConfigRequest = recv_message(&mut b).await.unwrap();
        assert_eq!(received, request);
    }

    #[tokio::test]
    async fn wire_format_is_stable() {
        // Changing this breaks compatibility between gateway and proxy versions.
        let mut request = ProxyConfigRequest {
            expose_addr: Ipv4Addr::new(127, 0, 0, 1),
            expose_port: 8080,
            protocol: Protocol::Tcp,
            server_names: vec![],
        };
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"expose_addr":"127.0.0.1","expose_port":8080,"protocol":"tcp"}"#
        );
        request.server_names = vec!["app.example.com".parse().unwrap()];
        assert_eq!(
            serde_json::to_string(&request).unwrap(),
            r#"{"expose_addr":"127.0.0.1","expose_port":8080,"protocol":"tcp","server_names":["app.example.com"]}"#
        );
        assert_eq!(
            serde_json::to_string(&GatewayResponse::error("nope")).unwrap(),
            r#"{"success":false,"error_message":"nope"}"#
        );
    }

    #[test]
    fn config_requests_of_version_1_0_are_understood() {
        let request: ProxyConfigRequest = serde_json::from_str(
            r#"{"expose_addr":"127.0.0.1","expose_port":8080,"protocol":"tcp"}"#,
        )
        .unwrap();
        assert!(request.server_names.is_empty());
    }

    #[tokio::test]
    async fn recv_message_rejects_oversized_messages() {
        let (mut a, mut b) = duplex(MAX_MESSAGE_SIZE * 2);
        a.write_all(&vec![b' '; MAX_MESSAGE_SIZE + 1])
            .await
            .unwrap();
        drop(a);
        assert!(matches!(
            recv_message::<_, GatewayResponse>(&mut b).await,
            Err(ProtocolError::MessageTooLarge)
        ));
    }

    #[tokio::test]
    async fn recv_message_rejects_malformed_json() {
        let (mut a, mut b) = duplex(1024);
        a.write_all(b"{not json").await.unwrap();
        drop(a);
        assert!(matches!(
            recv_message::<_, GatewayResponse>(&mut b).await,
            Err(ProtocolError::MalformedMessage(_))
        ));
    }

    #[test]
    fn auth_message_depends_on_nonce_and_binding() {
        let base = auth_message(&[1; NONCE_SIZE], &[2; CHANNEL_BINDING_SIZE]);
        assert_ne!(
            base,
            auth_message(&[9; NONCE_SIZE], &[2; CHANNEL_BINDING_SIZE])
        );
        assert_ne!(
            base,
            auth_message(&[1; NONCE_SIZE], &[9; CHANNEL_BINDING_SIZE])
        );
        assert!(base.starts_with(b"srp proxy authentication v1\0"));
    }

    #[test]
    fn gateway_response_into_result() {
        assert!(GatewayResponse::success().into_result().is_ok());
        match GatewayResponse::error("port already taken").into_result() {
            Err(ProtocolError::Rejected(reason)) => assert_eq!(reason, "port already taken"),
            other => panic!("unexpected {other:?}"),
        }
        let no_reason = GatewayResponse {
            success: false,
            error_message: None,
        };
        assert!(matches!(
            no_reason.into_result(),
            Err(ProtocolError::Rejected(_))
        ));
    }
}
