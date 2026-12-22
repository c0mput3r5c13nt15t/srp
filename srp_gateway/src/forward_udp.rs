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

use std::{collections::HashMap, net::SocketAddr, time::Duration};

use anyhow::Result;
use log::{debug, info, warn};
use quinn::{Connection, ConnectionError, SendDatagramError};
use shared::{
    client_table::ClientTable,
    datagram::{
        self, CLIENT_IDLE_TIMEOUT, CLIENT_SWEEP_INTERVAL, ClientId, MAX_CLIENTS, RECV_RETRY_DELAY,
        UDP_BUFFER_SIZE_BYTES,
    },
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
    let mut clients = Clients::new(MAX_CLIENTS);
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
                        debug!("[udp] recv error: {e}");
                        tokio::time::sleep(RECV_RETRY_DELAY).await;
                        continue;
                    }
                };
                let id = clients.id_for(addr, Instant::now());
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

/// Maps client addresses to tunnel client ids and back. Ids are never reused.
struct Clients {
    ids: HashMap<SocketAddr, ClientId>,
    addrs: ClientTable<SocketAddr>,
    next_id: ClientId,
}

impl Clients {
    fn new(max: usize) -> Self {
        Self {
            ids: HashMap::new(),
            addrs: ClientTable::new(max),
            next_id: 1,
        }
    }

    /// Id of `addr`, assigning a new one if needed.
    fn id_for(&mut self, addr: SocketAddr, now: Instant) -> ClientId {
        if let Some(&id) = self.ids.get(&addr) {
            self.addrs.get(id, now);
            return id;
        }
        let id = self.next_id;
        // u64 ids cannot realistically run out; wrapping would only matter
        // after 2^64 clients.
        self.next_id = self.next_id.wrapping_add(1);
        self.ids.insert(addr, id);
        if let Some(evicted) = self.addrs.insert(id, addr, now) {
            debug!("[udp] client limit reached, forgot {evicted}");
            self.ids.remove(&evicted);
        }
        id
    }

    /// Address of client `id`, if it is still known.
    fn addr_for(&mut self, id: ClientId, now: Instant) -> Option<SocketAddr> {
        self.addrs.get(id, now).copied()
    }

    /// Forget clients idle for longer than `timeout`. Returns how many.
    fn remove_idle(&mut self, now: Instant, timeout: Duration) -> usize {
        let removed = self.addrs.remove_idle(now, timeout);
        for addr in &removed {
            self.ids.remove(addr);
        }
        removed.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([192, 0, 2, 1], port))
    }

    #[test]
    fn same_address_gets_same_id_and_ids_are_not_reused() {
        let now = Instant::now();
        let mut clients = Clients::new(10);
        let a = clients.id_for(addr(1), now);
        let b = clients.id_for(addr(2), now);
        assert_ne!(a, b);
        assert_eq!(clients.id_for(addr(1), now), a);
        assert_eq!(clients.addr_for(b, now), Some(addr(2)));

        let later = now + Duration::from_secs(10);
        assert_eq!(clients.remove_idle(later, Duration::from_secs(1)), 2);
        assert!(clients.ids.is_empty());
        let a_again = clients.id_for(addr(1), later);
        assert!(
            a_again != a && a_again != b,
            "expired ids must not be reused"
        );
    }

    #[test]
    fn answers_from_the_application_keep_a_client_alive() {
        let start = Instant::now();
        let mut clients = Clients::new(10);
        let id = clients.id_for(addr(1), start);
        clients.addr_for(id, start + Duration::from_secs(90));

        let later = start + Duration::from_secs(150);
        assert_eq!(clients.remove_idle(later, Duration::from_secs(120)), 0);
        assert_eq!(clients.addr_for(id, later), Some(addr(1)));
    }

    /// Regression test for SEC-6: a full table must not lock out new clients.
    #[test]
    fn flood_of_addresses_does_not_lock_out_new_clients() {
        let now = Instant::now();
        let mut clients = Clients::new(2);
        let active = clients.id_for(addr(1), now);
        for port in 1000..2000 {
            clients.id_for(addr(port), now);
            assert_eq!(clients.id_for(addr(1), now), active, "active client lost");
        }
        let new = clients.id_for(addr(2), now);
        assert_eq!(clients.addr_for(new, now), Some(addr(2)));
        assert_eq!((clients.ids.len(), clients.addrs.len()), (2, 2));
    }
}
