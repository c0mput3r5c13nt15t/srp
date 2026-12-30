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
//! TCP connections clients may have open at the same time.
//!
//! The gateway buffers data for every client that reads more slowly than the
//! application sends. Without a limit, one client with many connections could
//! use up the gateway's memory (SEC-12).

use std::{
    collections::HashMap,
    io,
    net::{IpAddr, SocketAddr},
    num::NonZeroUsize,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
};

use log::{debug, warn};
use tokio::net::{TcpListener, TcpStream};

/// Limits the open connections of each client address, across all ports.
///
/// Loopback addresses are exempt: a program on the gateway host, such as a
/// web server, may forward the connections of many clients.
#[derive(Default)]
pub(crate) struct ConnectionLimit {
    /// `None`: no limit.
    max_per_client: Option<NonZeroUsize>,
    /// Only addresses with at least one open connection.
    open: Mutex<HashMap<IpAddr, usize>>,
    has_warned: AtomicBool,
}

impl ConnectionLimit {
    /// Allow `max_per_client` connections per address; 0 means no limit.
    pub(crate) fn new(max_per_client: usize) -> Self {
        Self {
            max_per_client: NonZeroUsize::new(max_per_client),
            ..Self::default()
        }
    }

    /// Count a new connection of `client`, unless it has too many already.
    fn admit(self: &Arc<Self>, client: IpAddr) -> Option<ConnectionPermit> {
        let mut open = self.open();
        let count = open.get(&client).copied().unwrap_or(0);
        let is_full = self.max_per_client.is_some_and(|max| count >= max.get());
        if is_full && !client.is_loopback() {
            return None;
        }
        open.insert(client, count + 1);
        Some(ConnectionPermit {
            limit: Arc::clone(self),
            client,
        })
    }

    fn release(&self, client: IpAddr) {
        let mut open = self.open();
        if let Some(count) = open.get_mut(&client) {
            *count -= 1;
            if *count == 0 {
                open.remove(&client);
            }
        }
    }

    /// Warn once, because strangers can cause this as often as they like.
    fn log_refusal(&self, client: IpAddr) {
        if self.has_warned.swap(true, Ordering::Relaxed) {
            debug!("[tcp] too many connections from {client}, refusing another one");
        } else {
            warn!(
                "[tcp] too many connections from {client}, refusing another one \
                 (max_connections_per_client; further cases are logged at debug level)"
            );
        }
    }

    /// No code panics while it holds the lock.
    fn open(&self) -> MutexGuard<'_, HashMap<IpAddr, usize>> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Counts as one open connection of a client until it is dropped.
pub(crate) struct ConnectionPermit {
    limit: Arc<ConnectionLimit>,
    client: IpAddr,
}

impl Drop for ConnectionPermit {
    fn drop(&mut self) {
        self.limit.release(self.client);
    }
}

/// A TCP listener that closes the connections beyond a [`ConnectionLimit`].
pub(crate) struct LimitedListener {
    listener: TcpListener,
    limit: Arc<ConnectionLimit>,
}

impl LimitedListener {
    pub(crate) async fn bind(addr: SocketAddr, limit: Arc<ConnectionLimit>) -> io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        Ok(Self { listener, limit })
    }

    /// Wait for the next connection within the limit.
    pub(crate) async fn accept(&self) -> io::Result<(TcpStream, SocketAddr, ConnectionPermit)> {
        loop {
            let (stream, peer) = self.listener.accept().await?;
            match self.limit.admit(peer.ip()) {
                Some(permit) => return Ok((stream, peer, permit)),
                None => self.limit.log_refusal(peer.ip()),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLIENT: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 1));
    const OTHER_CLIENT: IpAddr = IpAddr::V4(std::net::Ipv4Addr::new(192, 0, 2, 2));
    const LOOPBACK: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

    #[test]
    fn each_client_has_its_own_limit() {
        let limit = Arc::new(ConnectionLimit::new(2));
        let _open = [limit.admit(CLIENT), limit.admit(CLIENT)].map(Option::unwrap);

        assert!(limit.admit(CLIENT).is_none());
        assert!(limit.admit(OTHER_CLIENT).is_some());
    }

    #[test]
    fn a_closed_connection_makes_room_and_leaves_nothing_behind() {
        let limit = Arc::new(ConnectionLimit::new(1));
        let first = limit.admit(CLIENT).unwrap();
        assert!(limit.admit(CLIENT).is_none());

        drop(first);
        let second = limit.admit(CLIENT).expect("the place is free again");

        drop(second);
        assert!(limit.open().is_empty(), "addresses must not pile up");
    }

    #[test]
    fn zero_means_no_limit() {
        let limit = Arc::new(ConnectionLimit::new(0));
        let open: Vec<_> = (0..1000).map_while(|_| limit.admit(CLIENT)).collect();
        assert_eq!(open.len(), 1000);
    }

    #[test]
    fn programs_on_the_gateway_host_are_exempt() {
        let limit = Arc::new(ConnectionLimit::new(1));
        let _first = limit.admit(LOOPBACK).unwrap();
        assert!(limit.admit(LOOPBACK).is_some());
    }
}
