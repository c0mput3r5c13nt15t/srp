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

//! Traffic accounting for one tunnel, used on both sides.
//!
//! A [`Flow`] is one TCP connection or one UDP session of a client. It counts
//! the forwarded bytes and is reported to syslog when it ends. Only sizes and
//! addresses are recorded, never the content.

use std::{
    convert::Infallible,
    net::SocketAddr,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use quinn::{Connection, ConnectionError};

use crate::{
    protocol::Protocol,
    syslog::{EventKind, Fields, Syslog},
};

/// Describes a tunnel in the events about it.
pub struct TunnelInfo<'a> {
    pub proxy: &'a str,
    /// The other end of the tunnel.
    pub peer: SocketAddr,
    pub protocol: Protocol,
    /// The exposed port on the gateway.
    pub exposed: SocketAddr,
    /// The application, which only the proxy knows.
    pub app: Option<SocketAddr>,
}

/// Counts the traffic of one tunnel and reports it to syslog.
pub struct TunnelMonitor {
    syslog: Syslog,
    peer: SocketAddr,
    /// Fields that all events of the tunnel have in common.
    labels: Fields,
    started: Instant,
    totals: Counters,
}

/// Running totals of a tunnel.
#[derive(Default)]
struct Counters {
    opened: AtomicU64,
    ended: AtomicU64,
    aborted: AtomicU64,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Totals {
    opened: u64,
    ended: u64,
    aborted: u64,
    bytes_in: u64,
    bytes_out: u64,
}

impl Counters {
    fn load(&self) -> Totals {
        // `ended` first: a flow that starts and ends in between must not
        // make `ended` larger than `opened`.
        let ended = self.ended.load(Relaxed);
        Totals {
            opened: self.opened.load(Relaxed),
            ended,
            aborted: self.aborted.load(Relaxed),
            bytes_in: self.bytes_in.load(Relaxed),
            bytes_out: self.bytes_out.load(Relaxed),
        }
    }
}

impl TunnelMonitor {
    /// Start monitoring a tunnel that has just been established.
    pub fn start(syslog: Syslog, tunnel: TunnelInfo) -> Arc<Self> {
        let mut labels = Fields::default();
        labels
            .text("proxy", tunnel.proxy)
            .value("protocol", tunnel.protocol)
            .value("exposed", tunnel.exposed);
        if let Some(app) = tunnel.app {
            labels.value("app", app);
        }
        syslog.send(EventKind::TunnelUp, |f| {
            f.value("peer", tunnel.peer).append(&labels);
        });
        Arc::new(Self {
            syslog,
            peer: tunnel.peer,
            labels,
            started: Instant::now(),
            totals: Counters::default(),
        })
    }

    /// Start counting a new client connection or session. `client` is the
    /// client's address, which only the gateway knows.
    pub fn flow(self: &Arc<Self>, client: Option<SocketAddr>) -> Flow {
        self.totals.opened.fetch_add(1, Relaxed);
        Flow {
            tunnel: Arc::clone(self),
            client,
            id: None,
            started: Instant::now(),
            bytes_in: AtomicU64::new(0),
            bytes_out: AtomicU64::new(0),
            result: FlowResult::TunnelClosed,
        }
    }

    /// Report the tunnel's traffic at the configured interval, forever.
    /// Intervals without traffic are skipped.
    pub async fn send_summaries(&self) -> Infallible {
        match self.syslog.summary_interval() {
            Some(interval) => self.send_summaries_every(interval).await,
            None => std::future::pending().await,
        }
    }

    async fn send_summaries_every(&self, interval: Duration) -> Infallible {
        let mut last = Totals::default();
        loop {
            tokio::time::sleep(interval).await;
            let now = self.totals.load();
            if now == last {
                continue;
            }
            self.syslog.send(EventKind::Summary, |f| {
                f.append(&self.labels)
                    .value("interval_s", interval.as_secs())
                    .value("opened", now.opened - last.opened)
                    .value("ended", now.ended - last.ended)
                    .value("aborted", now.aborted - last.aborted)
                    .value("active", now.opened - now.ended)
                    .value("bytes_in", now.bytes_in - last.bytes_in)
                    .value("bytes_out", now.bytes_out - last.bytes_out);
            });
            last = now;
        }
    }

    /// Report the end of the tunnel with its totals. All flows must have
    /// ended.
    pub fn finish(&self, connection: &Connection) {
        let totals = self.totals.load();
        let reason = match connection.close_reason() {
            Some(ConnectionError::LocallyClosed) | None => "shutdown".to_owned(),
            Some(reason) => reason.to_string(),
        };
        self.syslog.send(EventKind::TunnelDown, |f| {
            f.value("peer", self.peer)
                .append(&self.labels)
                .value("duration_ms", self.started.elapsed().as_millis())
                .value("flows", totals.opened)
                .value("bytes_in", totals.bytes_in)
                .value("bytes_out", totals.bytes_out)
                .text("reason", &reason);
        });
    }
}

/// How a [`Flow`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowResult {
    /// TCP: both directions ended normally.
    Closed,
    /// TCP: reset by either side, or cut off by the end of the tunnel.
    Aborted,
    /// The proxy could not connect to the application.
    AppUnreachable,
    /// UDP: no traffic for some time.
    Idle,
    /// UDP: made room for a new client (SEC-6).
    Displaced,
    /// UDP: the tunnel ended.
    TunnelClosed,
}

impl FlowResult {
    fn as_str(self) -> &'static str {
        match self {
            Self::Closed => "closed",
            Self::Aborted => "aborted",
            Self::AppUnreachable => "app_unreachable",
            Self::Idle => "idle",
            Self::Displaced => "displaced",
            Self::TunnelClosed => "tunnel_closed",
        }
    }
}

/// One TCP connection or UDP session of a client. Reported when dropped.
pub struct Flow {
    tunnel: Arc<TunnelMonitor>,
    client: Option<SocketAddr>,
    id: Option<u64>,
    started: Instant,
    bytes_in: AtomicU64,
    bytes_out: AtomicU64,
    result: FlowResult,
}

impl Flow {
    /// Set the number that identifies the flow within the tunnel. Gateway
    /// and proxy use the same one, so that their events can be matched.
    pub fn set_id(&mut self, id: u64) {
        self.id = Some(id);
    }

    /// Set how the flow ended (default: [`FlowResult::TunnelClosed`]).
    pub fn set_result(&mut self, result: FlowResult) {
        self.result = result;
    }

    /// Count bytes forwarded from the client to the application.
    pub fn count_in(&self, bytes: usize) {
        self.bytes_in.fetch_add(bytes as u64, Relaxed);
        self.tunnel.totals.bytes_in.fetch_add(bytes as u64, Relaxed);
    }

    /// Count bytes forwarded from the application to the client.
    pub fn count_out(&self, bytes: usize) {
        self.bytes_out.fetch_add(bytes as u64, Relaxed);
        self.tunnel
            .totals
            .bytes_out
            .fetch_add(bytes as u64, Relaxed);
    }
}

impl Drop for Flow {
    fn drop(&mut self) {
        let totals = &self.tunnel.totals;
        totals.ended.fetch_add(1, Relaxed);
        if matches!(
            self.result,
            FlowResult::Aborted | FlowResult::AppUnreachable
        ) {
            totals.aborted.fetch_add(1, Relaxed);
        }
        self.tunnel.syslog.send(EventKind::Flow, |f| {
            if let Some(client) = self.client {
                f.value("client", client);
            }
            f.append(&self.tunnel.labels);
            if let Some(id) = self.id {
                f.value("flow", id);
            }
            f.value("duration_ms", self.started.elapsed().as_millis())
                .value("bytes_in", self.bytes_in.load(Relaxed))
                .value("bytes_out", self.bytes_out.load(Relaxed))
                .value("result", self.result.as_str());
        });
    }
}
