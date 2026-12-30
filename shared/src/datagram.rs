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

//! Framing of UDP traffic inside QUIC datagrams.
//!
//! Every QUIC datagram carries one UDP datagram of one client:
//!
//! ```text
//! [ client id: u64 big-endian | UDP payload ]
//! ```
//!
//! If that does not fit into one QUIC packet, see [`crate::fragmentation`].
//!
//! The gateway assigns the client id per client address. The proxy uses it
//! to keep one UDP socket per client towards the application.

use bytes::{BufMut, Bytes, BytesMut};
use thiserror::Error;

/// Largest UDP payload over IPv4 (65,535 − 8 byte UDP header − 20 byte IP header).
pub const UDP_BUFFER_SIZE_BYTES: usize = 65_507;

/// Size of the client id prefix.
pub const HEADER_SIZE: usize = 8;

pub type ClientId = u64;

/// A UDP client that has sent nothing and received nothing for this long is
/// forgotten (gateway: its id; proxy: its socket towards the application).
/// Typical NAT timeouts for UDP are 30 s to a few minutes.
pub const CLIENT_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Upper bound for UDP clients tracked per tunnel, so spoofed source addresses
/// cannot exhaust memory (SEC-6). See [`crate::client_table`] for what happens
/// when it is reached.
pub const MAX_CLIENTS: usize = 4096;

/// How often idle clients are looked for.
pub const CLIENT_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(15);

/// Pause after a UDP socket failed to receive. A lasting error would otherwise
/// be retried without end, at 100 % CPU.
pub const RECV_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(100);

#[derive(Debug, Error, PartialEq, Eq)]
#[error("datagram of {0} bytes is too short to contain a client id")]
pub struct DatagramTooShort(pub usize);

/// Prefix `payload` with the client id.
pub fn encode(id: ClientId, payload: &[u8]) -> Bytes {
    let mut msg = BytesMut::with_capacity(HEADER_SIZE + payload.len());
    msg.put_u64(id);
    msg.extend_from_slice(payload);
    msg.freeze()
}

/// Split a datagram into client id and payload.
pub fn decode(data: &[u8]) -> Result<(ClientId, &[u8]), DatagramTooShort> {
    let (id, payload) = data
        .split_first_chunk::<HEADER_SIZE>()
        .ok_or(DatagramTooShort(data.len()))?;
    Ok((u64::from_be_bytes(*id), payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let msg = encode(42, b"payload");
        assert_eq!(decode(&msg), Ok((42, &b"payload"[..])));
    }

    #[test]
    fn empty_payload_is_allowed() {
        let msg = encode(u64::MAX, b"");
        assert_eq!(msg.len(), HEADER_SIZE);
        assert_eq!(decode(&msg), Ok((u64::MAX, &b""[..])));
    }

    #[test]
    fn id_is_big_endian() {
        assert_eq!(&encode(1, b"x")[..], &[0, 0, 0, 0, 0, 0, 0, 1, b'x']);
    }

    #[test]
    fn too_short_datagrams_are_rejected() {
        assert_eq!(decode(&[]), Err(DatagramTooShort(0)));
        assert_eq!(decode(&[0; 7]), Err(DatagramTooShort(7)));
    }
}
