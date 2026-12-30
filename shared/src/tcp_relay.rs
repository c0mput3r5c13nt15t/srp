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

use quinn::{Connection, ConnectionError, RecvStream, SendStream, VarInt};
use thiserror::Error;
use tokio::{
    io::{self, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpStream,
};
use tokio_util::io::InspectWriter;

/// First byte the gateway sends on every client stream.
///
/// QUIC announces a stream to the peer only once it carries data. Without
/// this byte the proxy would not learn about a client that waits for the
/// application to speak first, as in SMTP or MySQL (BUG-18).
const STREAM_OPENED: u8 = 1;

/// Size of the buffer for each direction of a connection. Larger than tokio's
/// default of 8 KiB, which needs more system calls (PERF-4).
const COPY_BUFFER_BYTES: usize = 32 * 1024;

/// QUIC application error code for a client stream that was aborted.
const ABORTED: VarInt = VarInt::from_u32(1);

#[derive(Debug, Error)]
pub enum RelayError {
    #[error("connection aborted")]
    Io(#[from] io::Error),

    #[error("stream already closed")]
    Closed(#[from] quinn::ClosedStream),

    #[error("tunnel closed")]
    TunnelClosed(#[source] ConnectionError),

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
///
/// It also ends when `tunnel`, the connection the stream belongs to, closes.
/// The streams alone do not show that while there is nothing to write, e.g.
/// after the client has finished sending (BUG-22).
///
/// `into_tunnel` and `out_of_tunnel` are told how many bytes were forwarded
/// in each direction.
pub async fn relay(
    tunnel: &Connection,
    tcp: TcpStream,
    send: SendStream,
    recv: RecvStream,
    into_tunnel: impl Fn(usize),
    out_of_tunnel: impl Fn(usize),
) -> Result<(), RelayError> {
    relay_after(&[], tunnel, tcp, send, recv, into_tunnel, out_of_tunnel).await
}

/// Like [`relay`], for a connection from which `received` has already been
/// read. Sends these bytes into the tunnel first and counts them, too.
pub async fn relay_after(
    received: &[u8],
    tunnel: &Connection,
    mut tcp: TcpStream,
    mut send: SendStream,
    mut recv: RecvStream,
    into_tunnel: impl Fn(usize),
    out_of_tunnel: impl Fn(usize),
) -> Result<(), RelayError> {
    let (mut tcp_read, mut tcp_write) = tcp.split();

    let tcp_to_tunnel = async {
        let mut counted = InspectWriter::new(&mut send, |data: &[u8]| into_tunnel(data.len()));
        counted.write_all(received).await?;
        copy_until_end(&mut tcp_read, &mut counted).await?;
        send.finish()?;
        Ok::<_, RelayError>(())
    };
    let tunnel_to_tcp = async {
        let mut counted =
            InspectWriter::new(&mut tcp_write, |data: &[u8]| out_of_tunnel(data.len()));
        copy_until_end(&mut recv, &mut counted).await?;
        tcp_write.shutdown().await?;
        Ok::<_, RelayError>(())
    };

    let result = tokio::select! {
        biased;
        result = async { tokio::try_join!(tcp_to_tunnel, tunnel_to_tcp) } => result.map(|_| ()),
        reason = tunnel.closed() => Err(RelayError::TunnelClosed(reason)),
    };
    if result.is_err() {
        abort_stream(send, recv);
        // Closing with zero linger sends a TCP reset instead of a normal
        // end. It fails only if the socket is already unusable.
        let _ = tcp.set_zero_linger();
    }
    result
}

/// Copy everything from `reader` to `writer`.
async fn copy_until_end(
    reader: &mut (impl AsyncRead + Unpin),
    writer: &mut (impl AsyncWrite + Unpin),
) -> io::Result<()> {
    let mut reader = BufReader::with_capacity(COPY_BUFFER_BYTES, reader);
    io::copy_buf(&mut reader, writer).await?;
    Ok(())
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
