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

//! What both ends of the QUIC tunnel have in common.

use std::time::Duration;

use quinn::{Connection, TransportConfig, VarInt};

use crate::protocol::{CHANNEL_BINDING_LABEL, CHANNEL_BINDING_SIZE, ChannelBinding, ProtocolError};

const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(10);
const DATAGRAM_BUFFER_BYTES: usize = 1024 * 1024;

/// The transport settings of both ends. The tunnel uses bidirectional
/// streams and datagrams, but no unidirectional streams.
pub fn transport_config() -> TransportConfig {
    let mut transport = TransportConfig::default();
    transport.max_concurrent_uni_streams(VarInt::from_u32(0));
    transport.keep_alive_interval(Some(KEEP_ALIVE_INTERVAL));
    transport.datagram_receive_buffer_size(Some(DATAGRAM_BUFFER_BYTES));
    transport.datagram_send_buffer_size(DATAGRAM_BUFFER_BYTES);
    transport
}

/// The channel binding of the connection's TLS session, see
/// [`crate::protocol::auth_message`]. Both ends get the same value.
pub fn channel_binding(connection: &Connection) -> Result<ChannelBinding, ProtocolError> {
    let mut binding = [0u8; CHANNEL_BINDING_SIZE];
    connection
        .export_keying_material(&mut binding, CHANNEL_BINDING_LABEL, b"")
        .map_err(|_| ProtocolError::ChannelBinding)?;
    Ok(binding)
}
