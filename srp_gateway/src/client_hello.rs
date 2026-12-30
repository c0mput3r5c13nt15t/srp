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

//! Reads the first TLS message of a client, to learn which server it wants.
//!
//! The message is parsed with rustls, but never answered: the gateway holds
//! no certificate, and TLS still ends at the application.

use rustls::server::Acceptor;
use shared::server_name::ServerName;
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncReadExt};

/// Upper bound for what a client may send before its `ClientHello` is
/// complete. Usual ones have 0.5 to 2 KiB.
const MAX_CLIENT_HELLO_SIZE: usize = 16 * 1024;

const READ_SIZE: usize = 2 * 1024;

#[derive(Debug)]
pub(crate) struct ClientHello {
    /// The name from the SNI extension. With Encrypted Client Hello this is
    /// the public name; the real one is not visible to the gateway.
    pub server_name: Option<ServerName>,
    /// Everything read so far. The application needs these bytes, too.
    pub received: Vec<u8>,
}

#[derive(Debug, Error)]
pub(crate) enum ClientHelloError {
    #[error("connection lost before the TLS ClientHello was complete")]
    Io(#[from] std::io::Error),

    #[error("connection closed before the TLS ClientHello was complete")]
    Closed,

    #[error("no TLS ClientHello within {MAX_CLIENT_HELLO_SIZE} bytes")]
    TooLarge,

    #[error("not a valid TLS ClientHello")]
    Invalid(#[source] rustls::Error),
}

pub(crate) async fn read_client_hello<R>(client: &mut R) -> Result<ClientHello, ClientHelloError>
where
    R: AsyncRead + Unpin,
{
    let mut acceptor = Acceptor::default();
    let mut received = Vec::new();
    loop {
        let start = received.len();
        received.reserve(READ_SIZE);
        if client.read_buf(&mut received).await? == 0 {
            return Err(ClientHelloError::Closed);
        }

        let mut unparsed = &received[start..];
        while !unparsed.is_empty() {
            acceptor.read_tls(&mut unparsed)?;
            let accepted = acceptor
                .accept()
                .map_err(|(e, _alert)| ClientHelloError::Invalid(e))?;
            if let Some(accepted) = accepted {
                let server_name = accepted
                    .client_hello()
                    .server_name()
                    .and_then(|name| name.parse().ok());
                return Ok(ClientHello {
                    server_name,
                    received,
                });
            }
        }
        if received.len() > MAX_CLIENT_HELLO_SIZE {
            return Err(ClientHelloError::TooLarge);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::{ClientConfig, ClientConnection, RootCertStore};
    use std::sync::Arc;
    use tokio::io::{AsyncWriteExt, duplex};

    /// What a real TLS client sends first when it connects to `server`.
    #[allow(deprecated)] // TD-9
    fn client_hello(server: &str) -> Vec<u8> {
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_root_certificates(RootCertStore::empty())
            .with_no_client_auth();
        let server = server.to_owned().try_into().unwrap();
        let mut client = ClientConnection::new(Arc::new(config), server).unwrap();
        let mut bytes = Vec::new();
        client.write_tls(&mut bytes).unwrap();
        bytes
    }

    async fn read(bytes: &[u8]) -> Result<ClientHello, ClientHelloError> {
        read_client_hello(&mut &bytes[..]).await
    }

    #[tokio::test]
    async fn finds_the_server_name_and_keeps_all_bytes() {
        let mut bytes = client_hello("App.Example.com");
        // TLS 1.3 clients may send early data right behind the ClientHello.
        bytes.extend([0x17, 3, 3, 0, 4, 1, 2, 3, 4]);

        let hello = read(&bytes).await.unwrap();
        assert_eq!(hello.server_name, Some("app.example.com".parse().unwrap()));
        assert_eq!(hello.received, bytes);
    }

    #[tokio::test]
    async fn a_client_may_omit_the_server_name() {
        // Clients that connect to an IP address do.
        let hello = read(&client_hello("192.0.2.1")).await.unwrap();
        assert_eq!(hello.server_name, None);
    }

    #[tokio::test]
    async fn the_message_may_arrive_byte_by_byte() {
        let bytes = client_hello("app.example.com");
        let (mut client, mut gateway) = duplex(1);
        let sent = bytes.clone();
        tokio::spawn(async move { client.write_all(&sent).await });

        let hello = read_client_hello(&mut gateway).await.unwrap();
        assert!(hello.server_name.is_some());
        assert_eq!(hello.received, bytes);
    }

    #[tokio::test]
    async fn the_message_may_be_split_into_several_tls_records() {
        let whole = client_hello("app.example.com");
        let (header, message) = whole.split_at(5);
        let mut bytes = Vec::new();
        for part in message.chunks(100) {
            bytes.extend(&header[..3]);
            bytes.extend((part.len() as u16).to_be_bytes());
            bytes.extend(part);
        }

        let hello = read(&bytes).await.unwrap();
        assert_eq!(hello.server_name, Some("app.example.com".parse().unwrap()));
        assert_eq!(hello.received, bytes);
    }

    #[tokio::test]
    async fn rejects_other_protocols() {
        let result = read(b"GET / HTTP/1.1\r\nHost: app.example.com\r\n\r\n").await;
        assert!(
            matches!(result, Err(ClientHelloError::Invalid(_))),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn rejects_a_truncated_message() {
        let bytes = client_hello("app.example.com");
        let result = read(&bytes[..bytes.len() - 1]).await;
        assert!(
            matches!(result, Err(ClientHelloError::Closed)),
            "{result:?}"
        );
    }

    #[tokio::test]
    async fn does_not_buffer_an_endless_message() {
        // One handshake message of 60,000 bytes, in records of 1,000 bytes.
        let mut message = vec![0u8; 60_000];
        message[..4].copy_from_slice(&[1, 0, 0xea, 0x5c]);
        let mut bytes = Vec::new();
        for part in message.chunks(1000) {
            bytes.extend([0x16, 3, 1]);
            bytes.extend((part.len() as u16).to_be_bytes());
            bytes.extend(part);
        }
        let result = read(&bytes).await;
        assert!(
            matches!(result, Err(ClientHelloError::TooLarge)),
            "{result:?}"
        );
    }
}
