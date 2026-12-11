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

use std::{collections::HashMap, net::SocketAddr};

use anyhow::Result;
use log::{debug, info, warn};
use quinn::{Connection, ConnectionError, SendDatagramError};
use shared::datagram::{
    self, CLIENT_IDLE_TIMEOUT, CLIENT_SWEEP_INTERVAL, ClientId, MAX_CLIENTS, UDP_BUFFER_SIZE_BYTES,
};
use tokio::{net::UdpSocket, time::Instant};
use tokio_util::sync::CancellationToken;

/// Forward datagrams between the clients on `socket` and the proxy until the
/// tunnel closes or `shutdown` is cancelled.
pub async fn forward_udp(
    connection: Connection,
    socket: UdpSocket,
    shutdown: CancellationToken,
) -> Result<()> {
    let mut buf = vec![0u8; UDP_BUFFER_SIZE_BYTES];
    let mut clients = ClientTable::new(MAX_CLIENTS);
    let mut sweep = tokio::time::interval(CLIENT_SWEEP_INTERVAL);
    let mut warned_too_large = false;

    info!(
        "[udp] max datagram size through the tunnel: {:?}",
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
                info!("[udp] tunnel closed by proxy");
                break;
            }

            _ = sweep.tick() => {
                let removed = clients.remove_idle(Instant::now(), CLIENT_IDLE_TIMEOUT);
                if removed > 0 {
                    debug!("[udp] forgot {removed} idle clients");
                }
            }

            // Client -> tunnel
            recv = socket.recv_from(&mut buf) => {
                let (len, addr) = match recv {
                    Ok(v) => v,
                    Err(e) => {
                        // E.g. ICMP port unreachable from an earlier send.
                        debug!("[udp] recv error: {e}");
                        continue;
                    }
                };
                let Some(id) = clients.id_for(addr, Instant::now()) else {
                    debug!("[udp] client limit ({MAX_CLIENTS}) reached, dropping datagram from {addr}");
                    continue;
                };
                match connection.send_datagram(datagram::encode(id, &buf[..len])) {
                    Ok(()) => {}
                    Err(SendDatagramError::TooLarge) => {
                        // BUG-7: QUIC datagrams must fit into one packet.
                        if !warned_too_large {
                            warn!(
                                "[udp] dropping datagrams larger than {:?} bytes (from {addr}: {len} bytes)",
                                connection.max_datagram_size().map(|m| m - datagram::HEADER_SIZE)
                            );
                            warned_too_large = true;
                        }
                    }
                    Err(SendDatagramError::ConnectionLost(_)) => break,
                    Err(e) => debug!("[udp] cannot forward datagram from {addr}: {e}"),
                }
            }

            // Tunnel -> client
            received = connection.read_datagram() => {
                let data = match received {
                    Ok(d) => d,
                    Err(ConnectionError::LocallyClosed) => break,
                    Err(e) => {
                        info!("[udp] tunnel lost: {e}");
                        break;
                    }
                };
                // BUG-6: a malformed datagram is dropped, it does not end the tunnel.
                let (id, payload) = match datagram::decode(&data) {
                    Ok(v) => v,
                    Err(e) => {
                        warn!("[udp] dropping malformed datagram from proxy: {e}");
                        continue;
                    }
                };
                let Some(addr) = clients.addr_for(id, Instant::now()) else {
                    debug!("[udp] dropping datagram for unknown or expired client {id}");
                    continue;
                };
                if let Err(e) = socket.send_to(payload, addr).await {
                    debug!("[udp] send to client {addr} failed: {e}");
                }
            }
        }
    }

    Ok(())
}

/// Maps client addresses to tunnel client ids and back, with idle expiry and
/// a size limit. Ids are never reused.
struct ClientTable {
    by_addr: HashMap<SocketAddr, ClientId>,
    by_id: HashMap<ClientId, (SocketAddr, Instant)>,
    next_id: ClientId,
    max: usize,
}

impl ClientTable {
    fn new(max: usize) -> Self {
        Self {
            by_addr: HashMap::new(),
            by_id: HashMap::new(),
            next_id: 1,
            max,
        }
    }

    /// Id of `addr`, assigning a new one if needed. `None` if the table is full.
    fn id_for(&mut self, addr: SocketAddr, now: Instant) -> Option<ClientId> {
        if let Some(&id) = self.by_addr.get(&addr) {
            self.touch(id, now);
            return Some(id);
        }
        if self.by_id.len() >= self.max {
            return None;
        }
        let id = self.next_id;
        // u64 ids cannot realistically run out; wrapping would only matter
        // after 2^64 clients.
        self.next_id = self.next_id.wrapping_add(1);
        self.by_addr.insert(addr, id);
        self.by_id.insert(id, (addr, now));
        Some(id)
    }

    /// Address of client `id`, if it is still known.
    fn addr_for(&mut self, id: ClientId, now: Instant) -> Option<SocketAddr> {
        self.touch(id, now);
        self.by_id.get(&id).map(|(addr, _)| *addr)
    }

    fn touch(&mut self, id: ClientId, now: Instant) {
        if let Some((_, last_seen)) = self.by_id.get_mut(&id) {
            *last_seen = now;
        }
    }

    /// Forget clients idle for longer than `timeout`. Returns how many.
    fn remove_idle(&mut self, now: Instant, timeout: std::time::Duration) -> usize {
        let before = self.by_id.len();
        let by_addr = &mut self.by_addr;
        self.by_id.retain(|_, (addr, last_seen)| {
            let keep = now.duration_since(*last_seen) <= timeout;
            if !keep {
                by_addr.remove(addr);
            }
            keep
        });
        before - self.by_id.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([192, 0, 2, 1], port))
    }

    #[test]
    fn same_address_gets_same_id_and_ids_are_not_reused() {
        let now = Instant::now();
        let mut table = ClientTable::new(10);
        let a = table.id_for(addr(1), now).unwrap();
        let b = table.id_for(addr(2), now).unwrap();
        assert_ne!(a, b);
        assert_eq!(table.id_for(addr(1), now), Some(a));
        assert_eq!(table.addr_for(b, now), Some(addr(2)));

        table.remove_idle(now + Duration::from_secs(10), Duration::from_secs(1));
        let a_again = table
            .id_for(addr(1), now + Duration::from_secs(10))
            .unwrap();
        assert!(
            a_again != a && a_again != b,
            "expired ids must not be reused"
        );
    }

    #[test]
    fn idle_clients_expire_but_active_ones_stay() {
        let start = Instant::now();
        let mut table = ClientTable::new(10);
        let idle = table.id_for(addr(1), start).unwrap();
        let active = table.id_for(addr(2), start).unwrap();

        // Answers from the application keep a client alive, too.
        table.addr_for(active, start + Duration::from_secs(90));

        let removed = table.remove_idle(start + Duration::from_secs(150), Duration::from_secs(120));
        assert_eq!(removed, 1);
        assert_eq!(table.addr_for(idle, start), None);
        assert_eq!(table.addr_for(active, start), Some(addr(2)));
        assert_eq!(table.by_addr.len(), 1);
    }

    #[test]
    fn full_table_rejects_new_clients_but_serves_known_ones() {
        let now = Instant::now();
        let mut table = ClientTable::new(2);
        let a = table.id_for(addr(1), now).unwrap();
        table.id_for(addr(2), now).unwrap();
        assert_eq!(table.id_for(addr(3), now), None);
        assert_eq!(table.id_for(addr(1), now), Some(a));
    }
}
