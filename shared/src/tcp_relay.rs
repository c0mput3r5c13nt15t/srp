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

//! Forwarding between one TCP connection and one QUIC stream.
//!
//! Gateway and proxy do the same thing once a client connection has its own
//! stream, so both use [`relay`].

use quinn::{RecvStream, SendStream, VarInt};
use thiserror::Error;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
};

/// First byte the gateway sends on every client stream.
///
/// QUIC announces a stream to the peer only once it carries data. Without
/// this byte the proxy would not learn about a client that waits for the
/// application to speak first, as in SMTP or MySQL (BUG-18).
const STREAM_OPENED: u8 = 1;

/// QUIC application error code for a client stream that was aborted.
const ABORTED: VarInt = VarInt::from_u32(1);

#[derive(Debug, Error)]
pub enum RelayError {
    #[error("connection aborted")]
    Io(#[from] std::io::Error),

    #[error("stream already closed")]
    Closed(#[from] quinn::ClosedStream),

    #[error("unexpected first byte {0} on a client stream")]
    UnexpectedOpening(u8),
}

/// Gateway side: make a new client stream visible to the proxy.
pub async fn announce(send: &mut SendStream) -> Result<(), RelayError> {
    send.write_u8(STREAM_OPENED).await?;
    Ok(())
}

/// Proxy side of [`announce`].
pub async fn expect_announcement(recv: &mut RecvStream) -> Result<(), RelayError> {
    match recv.read_u8().await? {
        STREAM_OPENED => Ok(()),
        other => Err(RelayError::UnexpectedOpening(other)),
    }
}

/// Copy data in both directions until both have ended.
///
/// Each direction is closed as soon as it ends, so a half-close by either
/// side (e.g. a request followed by `shutdown(SHUT_WR)`) reaches the other
/// side (BUG-3). An error in either direction aborts both, and the abort is
/// passed on as a reset: a truncated transfer must not look like a complete
/// one (BUG-20).
pub async fn relay(tcp: TcpStream, send: SendStream, recv: RecvStream) -> Result<(), RelayError> {
    relay_after(&[], tcp, send, recv).await
}

/// Like [`relay`], for a connection from which `received` has already been
/// read. Sends these bytes into the tunnel first.
pub async fn relay_after(
    received: &[u8],
    mut tcp: TcpStream,
    mut send: SendStream,
    mut recv: RecvStream,
) -> Result<(), RelayError> {
    let (mut tcp_read, mut tcp_write) = tcp.split();

    let tcp_to_tunnel = async {
        AsyncWriteExt::write_all(&mut send, received).await?;
        tokio::io::copy(&mut tcp_read, &mut send).await?;
        send.finish()?;
        Ok::<_, RelayError>(())
    };
    let tunnel_to_tcp = async {
        tokio::io::copy(&mut recv, &mut tcp_write).await?;
        tcp_write.shutdown().await?;
        Ok::<_, RelayError>(())
    };

    let result = tokio::try_join!(tcp_to_tunnel, tunnel_to_tcp);
    if result.is_err() {
        abort_stream(send, recv);
        // Closing with zero linger sends a TCP reset instead of a normal
        // end. It fails only if the socket is already unusable.
        let _ = tcp.set_zero_linger();
    }
    result.map(|_| ())
}

/// Abort both directions of a client stream.
///
/// Merely dropping a `SendStream` finishes it, which the peer cannot tell
/// from a complete transfer.
pub fn abort_stream(mut send: SendStream, mut recv: RecvStream) {
    // Both fail only if the stream has already ended, which is fine.
    let _ = send.reset(ABORTED);
    let _ = recv.stop(ABORTED);
}
