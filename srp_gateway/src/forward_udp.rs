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
//! (see `shared::datagram` and `shared::fragmentation`).

use std::{collections::HashMap, net::SocketAddr, sync::Arc, time::Duration};

use anyhow::Result;
use bytes::Bytes;
use log::{debug, info, warn};
use quinn::{Connection, ConnectionError, SendDatagramError};
use shared::{
    client_table::ClientTable,
    datagram::{
        self, CLIENT_IDLE_TIMEOUT, CLIENT_SWEEP_INTERVAL, ClientId, MAX_CLIENTS, RECV_RETRY_DELAY,
        UDP_BUFFER_SIZE_BYTES,
    },
    fragmentation,
    traffic::{Flow, FlowResult, TunnelMonitor},
};
use tokio::{net::UdpSocket, time::Instant};
use tokio_util::sync::CancellationToken;

/// Forward datagrams between the clients on `socket` and the proxy until the
/// tunnel closes or `shutdown` is cancelled.
pub async fn forward_udp(
    connection: Connection,
    socket: UdpSocket,
    monitor: &Arc<TunnelMonitor>,
    shutdown: CancellationToken,
) -> Result<()> {
    let mut buf = vec![0u8; UDP_BUFFER_SIZE_BYTES];
    let mut sweep = tokio::time::interval(CLIENT_SWEEP_INTERVAL);
    let mut forwarder = Forwarder {
        connection,
        socket,
        clients: Clients::new(MAX_CLIENTS, Arc::clone(monitor)),
        sender: fragmentation::Sender::default(),
        receiver: fragmentation::Receiver::default(),
    };

    info!(
        "[udp] larger datagrams are sent in fragments; QUIC datagram size at the start: {:?}",
        forwarder.connection.max_datagram_size()
    );

    loop {
        tokio::select! {
            _ = shutdown.cancelled() => {
                info!("[udp] shutdown received");
                forwarder.connection.close(0u32.into(), b"shutdown".as_ref());
                break;
            }

            _ = forwarder.connection.closed() => {
                info!("[udp] tunnel closed by proxy");
                break;
            }

            _ = sweep.tick() => {
                let removed = forwarder.clients.remove_idle(Instant::now(), CLIENT_IDLE_TIMEOUT);
                if removed > 0 {
                    debug!("[udp] forgot {removed} idle clients");
                }
            }

            received = forwarder.socket.recv_from(&mut buf) => match received {
                Ok((len, addr)) => {
                    if forwarder.client_to_tunnel(addr, &buf[..len]).is_err() {
                        break;
                    }
                }
                Err(e) => {
                    debug!("[udp] recv error: {e}");
                    tokio::time::sleep(RECV_RETRY_DELAY).await;
                }
            },

            received = forwarder.connection.read_datagram() => match received {
                Ok(data) => forwarder.tunnel_to_client(data).await,
                Err(ConnectionError::LocallyClosed) => break,
                Err(e) => {
                    info!("[udp] tunnel lost: {e}");
                    break;
                }
            },
        }
    }

    Ok(())
}

/// Passes single datagrams on between the clients and the tunnel.
struct Forwarder {
    connection: Connection,
    socket: UdpSocket,
    clients: Clients,
    sender: fragmentation::Sender,
    receiver: fragmentation::Receiver,
}

impl Forwarder {
    /// Send a client's datagram into the tunnel. Fails only if the tunnel
    /// is lost.
    fn client_to_tunnel(
        &mut self,
        addr: SocketAddr,
        payload: &[u8],
    ) -> Result<(), ConnectionError> {
        let Some((id, client)) = self.clients.by_addr(addr, Instant::now()) else {
            return Ok(());
        };
        match self
            .sender
            .send(&self.connection, datagram::encode(id, payload))
        {
            Ok(()) => client.flow.count_in(payload.len()),
            Err(SendDatagramError::ConnectionLost(reason)) => return Err(reason),
            Err(e) => debug!("[udp] cannot forward datagram from {addr}: {e}"),
        }
        Ok(())
    }

    /// Send an answer from the tunnel to its client. A malformed datagram is
    /// dropped, it does not end the tunnel (BUG-6).
    async fn tunnel_to_client(&mut self, data: Bytes) {
        let message = match self.receiver.receive(data) {
            Ok(Some(message)) => message,
            Ok(None) => return, // more fragments to come
            Err(e) => {
                warn!("[udp] dropping malformed fragment from proxy: {e}");
                return;
            }
        };
        let (id, payload) = match datagram::decode(&message) {
            Ok(decoded) => decoded,
            Err(e) => {
                warn!("[udp] dropping malformed datagram from proxy: {e}");
                return;
            }
        };
        let Some(client) = self.clients.by_id(id, Instant::now()) else {
            debug!("[udp] dropping datagram for unknown or expired client {id}");
            return;
        };
        match self.socket.send_to(payload, client.addr).await {
            Ok(_) => client.flow.count_out(payload.len()),
            Err(e) => debug!("[udp] send to client {} failed: {e}", client.addr),
        }
    }
}

/// Maps client addresses to tunnel client ids and back. Ids are never reused.
struct Clients {
    ids: HashMap<SocketAddr, ClientId>,
    clients: ClientTable<Client>,
    next_id: ClientId,
    monitor: Arc<TunnelMonitor>,
}

struct Client {
    addr: SocketAddr,
    flow: Flow,
}

impl Clients {
    fn new(max: usize, monitor: Arc<TunnelMonitor>) -> Self {
        Self {
            ids: HashMap::new(),
            clients: ClientTable::new(max),
            next_id: 1,
            monitor,
        }
    }

    /// The client at `addr`, which is added if it is new.
    fn by_addr(&mut self, addr: SocketAddr, now: Instant) -> Option<(ClientId, &Client)> {
        let id = match self.ids.get(&addr) {
            Some(&id) => id,
            None => self.add(addr, now),
        };
        Some((id, self.by_id(id, now)?))
    }

    /// Client `id`, if it is still known.
    fn by_id(&mut self, id: ClientId, now: Instant) -> Option<&Client> {
        self.clients.get(id, now).map(|client| &*client)
    }

    fn add(&mut self, addr: SocketAddr, now: Instant) -> ClientId {
        let id = self.next_id;
        // u64 ids cannot realistically run out; wrapping would only matter
        // after 2^64 clients.
        self.next_id = self.next_id.wrapping_add(1);
        let mut flow = self.monitor.flow(Some(addr));
        flow.set_id(id);
        self.ids.insert(addr, id);
        if let Some(mut evicted) = self.clients.insert(id, Client { addr, flow }, now) {
            debug!("[udp] client limit reached, forgot {}", evicted.addr);
            evicted.flow.set_result(FlowResult::Displaced);
            self.ids.remove(&evicted.addr);
        }
        id
    }

    /// Forget clients idle for longer than `timeout`. Returns how many.
    fn remove_idle(&mut self, now: Instant, timeout: Duration) -> usize {
        let mut removed = self.clients.remove_idle(now, timeout);
        for client in &mut removed {
            client.flow.set_result(FlowResult::Idle);
            self.ids.remove(&client.addr);
        }
        removed.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::{
        config::{SyslogFacility, SyslogSettings, SyslogTransport},
        protocol::Protocol,
        syslog::Syslog,
        traffic::TunnelInfo,
    };

    fn new_clients(max: usize) -> Clients {
        monitored_clients(max, Syslog::default())
    }

    fn monitored_clients(max: usize, syslog: Syslog) -> Clients {
        let tunnel = TunnelInfo {
            proxy: "test",
            peer: addr(7000),
            protocol: Protocol::Udp,
            exposed: addr(80),
            app: None,
        };
        Clients::new(max, TunnelMonitor::start(syslog, tunnel))
    }

    impl Clients {
        fn id_for(&mut self, addr: SocketAddr, now: Instant) -> ClientId {
            self.by_addr(addr, now).expect("known or added").0
        }

        fn addr_for(&mut self, id: ClientId, now: Instant) -> Option<SocketAddr> {
            self.by_id(id, now).map(|client| client.addr)
        }
    }

    fn addr(port: u16) -> SocketAddr {
        SocketAddr::from(([192, 0, 2, 1], port))
    }

    #[test]
    fn same_address_gets_same_id_and_ids_are_not_reused() {
        let now = Instant::now();
        let mut clients = new_clients(10);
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
        let mut clients = new_clients(10);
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
        let mut clients = new_clients(2);
        let active = clients.id_for(addr(1), now);
        for port in 1000..2000 {
            clients.id_for(addr(port), now);
            assert_eq!(clients.id_for(addr(1), now), active, "active client lost");
        }
        let new = clients.id_for(addr(2), now);
        assert_eq!(clients.addr_for(new, now), Some(addr(2)));
        assert_eq!((clients.ids.len(), clients.clients.len()), (2, 2));
    }

    #[tokio::test]
    async fn events_say_why_a_client_was_forgotten() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let settings = SyslogSettings {
            server: server.local_addr().unwrap(),
            transport: SyslogTransport::Udp,
            facility: SyslogFacility::Daemon,
            flows: true,
            summary_interval: 0,
            max_messages_per_minute: std::num::NonZeroU32::MAX,
        };
        let (syslog, task) = Syslog::start(&settings, "test");
        let now = Instant::now();
        let mut clients = monitored_clients(1, syslog);
        clients.id_for(addr(1), now);
        clients.id_for(addr(2), now); // takes the only place
        clients.remove_idle(now + Duration::from_secs(10), Duration::from_secs(1));
        clients.id_for(addr(3), now);
        drop(clients); // the tunnel ends
        task.finish().await;

        let mut buf = [0; 2048];
        for expected in ["TUNNEL_UP", "displaced", "idle", "tunnel_closed"] {
            let len = tokio::time::timeout(Duration::from_secs(5), server.recv(&mut buf))
                .await
                .expect("event is missing")
                .unwrap();
            let event = std::str::from_utf8(&buf[..len]).unwrap();
            assert!(event.contains(expected), "expected {expected}: {event}");
        }
    }
}
