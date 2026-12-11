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

//! Gateway side of UDP forwarding: datagrams from clients on the exposed
//! port are tagged with a per-client id and sent as QUIC datagrams
//! (see `shared::datagram`).

use anyhow::Result;
use log::{debug, error, info};
use quinn::Connection;
use std::{collections::HashMap, net::SocketAddr};
use tokio::net::UdpSocket;
use tokio_util::sync::CancellationToken;

use shared::datagram::{self, UDP_BUFFER_SIZE_BYTES};

pub async fn forward_udp(
    connection: Connection,
    socket: UdpSocket,
    shutdown: CancellationToken,
) -> Result<()> {
    let mut buf = vec![0u8; UDP_BUFFER_SIZE_BYTES];
    // two maps for O(1) access to the id / addr for incoming UDP / QUIC packets
    let mut addr_to_id: HashMap<SocketAddr, u64> = HashMap::new();
    let mut id_to_addr: HashMap<u64, SocketAddr> = HashMap::new();
    let mut next_id: u64 = 1;

    info!(
        "[quic] max datagram size: {:?}",
        connection.max_datagram_size()
    );

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                info!("[udp] shutdown received");
                connection.close(0u32.into(), b"shutdown".as_ref());
                break;
            }

            _ = connection.closed() => {
                info!("[udp] connection closed");
                break;
            }

            // UDP -> QUIC
            recv = socket.recv_from(&mut buf) => {
                let (len, addr) = match recv {
                    Ok((len, addr)) => {
                        debug!("{:?} bytes received from {:?}", len, addr);
                        (len, addr)
                    },
                    Err(e) => {
                        error!("[udp] recv error: {e}");
                        continue;
                    }
                };

                // Assign or reuse client ID
                let id = match addr_to_id.get(&addr) {
                    Some(&id) => id,
                    None => {
                        let id = next_id;
                        next_id = next_id.checked_add(1)
                            .ok_or_else(|| anyhow::anyhow!("client ID exhausted"))?;

                        addr_to_id.insert(addr, id);
                        id_to_addr.insert(id, addr);
                        id
                    }
                };
                let msg = datagram::encode(id, &buf[..len]);

                if let Err(e) = connection.send_datagram(msg) {
                    error!("[udp] send_datagram error: {e}");
                }
            }

            // QUIC -> UDP
            datagram = connection.read_datagram() => {
                let data = match datagram {
                    Ok(d) => d,
                    Err(e) => {
                        error!("[udp] read_datagram error: {e}");
                        continue;
                    }
                };

                let Ok((id, payload)) = datagram::decode(&data) else {
                    error!("[udp proxy] QUIC parse error");
                    break;
                };

                if let Some(addr) = id_to_addr.get(&id) && let Err(e) = socket.send_to(payload, addr).await {
                    error!("[udp gateway] send error: {e}");
                }
            }
        }
    }

    Ok(())
}
