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

//! Table of the UDP clients of one tunnel, used on both sides.
//!
//! UDP has no connections, so clients never say goodbye, and source addresses
//! can be forged. The table therefore forgets idle clients and has a size
//! limit. When it is full, the client that has been silent the longest makes
//! room for the new one: rejecting new clients instead would let an attacker
//! lock them out by keeping the table full (SEC-6).

use std::{
    collections::{BTreeMap, HashMap},
    time::Duration,
};

use tokio::time::Instant;

use crate::datagram::ClientId;

/// Clients with a value of type `T` each, ordered by their last activity.
/// All operations take at most logarithmic time, so a flood of forged
/// addresses does not make them slow.
pub struct ClientTable<T> {
    clients: HashMap<ClientId, Client<T>>,
    /// Turn of the last activity → client; the first entry is the client
    /// that has been silent the longest.
    by_activity: BTreeMap<u64, ClientId>,
    next_turn: u64,
    max: usize,
}

struct Client<T> {
    value: T,
    last_seen: Instant,
    turn: u64,
}

impl<T> ClientTable<T> {
    /// A table for at most `max` clients.
    pub fn new(max: usize) -> Self {
        Self {
            clients: HashMap::new(),
            by_activity: BTreeMap::new(),
            next_turn: 0,
            max,
        }
    }

    pub fn len(&self) -> usize {
        self.clients.len()
    }

    pub fn is_empty(&self) -> bool {
        self.clients.is_empty()
    }

    /// The value of client `id`. Counts as activity of that client.
    pub fn get(&mut self, id: ClientId, now: Instant) -> Option<&mut T> {
        let client = self.clients.get_mut(&id)?;
        self.by_activity.remove(&client.turn);
        client.turn = self.next_turn;
        client.last_seen = now;
        self.by_activity.insert(client.turn, id);
        self.next_turn += 1;
        Some(&mut client.value)
    }

    /// Add a client. If the table is full, the client that has been silent
    /// the longest is removed and returned.
    pub fn insert(&mut self, id: ClientId, value: T, now: Instant) -> Option<T> {
        self.remove(id);
        let evicted = if self.len() >= self.max {
            self.remove_oldest()
        } else {
            None
        };
        let turn = self.next_turn;
        self.next_turn += 1;
        self.by_activity.insert(turn, id);
        self.clients.insert(
            id,
            Client {
                value,
                last_seen: now,
                turn,
            },
        );
        evicted
    }

    /// Remove the client that has been silent the longest.
    pub fn remove_oldest(&mut self) -> Option<T> {
        let (_, id) = self.by_activity.pop_first()?;
        self.clients.remove(&id).map(|client| client.value)
    }

    /// Remove all clients that have been silent for longer than `timeout`.
    pub fn remove_idle(&mut self, now: Instant, timeout: Duration) -> Vec<T> {
        let mut removed = Vec::new();
        while let Some((_, id)) = self.by_activity.first_key_value()
            && let Some(client) = self.clients.get(id)
            && now.duration_since(client.last_seen) > timeout
        {
            removed.extend(self.remove_oldest());
        }
        removed
    }

    fn remove(&mut self, id: ClientId) {
        if let Some(client) = self.clients.remove(&id) {
            self.by_activity.remove(&client.turn);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_table_replaces_the_client_silent_for_longest() {
        let now = Instant::now();
        let mut table = ClientTable::new(2);
        assert_eq!(table.insert(1, "a", now), None);
        assert_eq!(table.insert(2, "b", now), None);
        table.get(1, now); // now client 2 is the oldest

        assert_eq!(table.insert(3, "c", now), Some("b"));
        assert_eq!(table.len(), 2);
        assert_eq!(table.get(1, now), Some(&mut "a"));
        assert_eq!(table.get(2, now), None);
        assert_eq!(table.get(3, now), Some(&mut "c"));
    }

    #[test]
    fn idle_clients_expire_but_active_ones_stay() {
        let start = Instant::now();
        let mut table = ClientTable::new(10);
        table.insert(1, "idle", start);
        table.insert(2, "active", start);
        table.get(2, start + Duration::from_secs(90));

        let later = start + Duration::from_secs(150);
        assert_eq!(table.remove_idle(later, Duration::from_secs(120)), ["idle"]);
        assert_eq!(table.len(), 1);
        assert_eq!(table.by_activity.len(), 1);
        assert_eq!(table.get(2, later), Some(&mut "active"));
    }

    #[test]
    fn inserting_a_known_client_replaces_its_value() {
        let now = Instant::now();
        let mut table = ClientTable::new(1);
        table.insert(1, "old", now);
        assert_eq!(table.insert(1, "new", now), None);
        assert_eq!(table.remove_oldest(), Some("new"));
        assert!(table.is_empty() && table.by_activity.is_empty());
    }
}
