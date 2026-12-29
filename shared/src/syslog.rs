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

//! Events for a syslog server (RFC 5424), so that forwarded traffic can be
//! monitored centrally, e.g. by an intrusion detection system (#21).
//!
//! Every event is one line of `key=value` pairs; its kind is the syslog
//! message id:
//!
//! ```text
//! <30>1 2026-12-29T02:10:28.123Z vps srp_gateway 812 FLOW - client=198.51.100.7:50112 proxy="web" …
//! ```
//!
//! Forwarding never waits for the syslog server: events go into a bounded
//! queue that a background task empties. A limit protects the server
//! from floods. Events that do not fit are counted and reported.

use std::{
    fmt::{Display, Write},
    io,
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
    time::Duration,
};

use log::{info, warn};
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use tokio::{
    io::AsyncWriteExt,
    net::{TcpStream, UdpSocket},
    sync::mpsc,
    task::JoinHandle,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

use crate::config::{SyslogSettings, SyslogTransport};

/// Events waiting to be sent, e.g. while a TCP syslog server is unreachable.
const QUEUE: usize = 1024;

/// The period [`SyslogSettings::max_messages_per_minute`] refers to.
const LIMIT_WINDOW: Duration = Duration::from_secs(60);

/// How long connecting or sending may take, and the longest pause between
/// two connection attempts.
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const FIRST_RETRY_DELAY: Duration = Duration::from_millis(500);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(30);

/// How long a shutdown waits for the remaining events to be sent.
const FLUSH_TIMEOUT: Duration = Duration::from_secs(2);

/// Longest text value in an event, in characters.
const MAX_TEXT_LEN: usize = 200;

/// What an event is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    TunnelUp,
    TunnelDown,
    /// Proxy only: the tunnel could not be established.
    TunnelFailed,
    /// Gateway only: a peer connected, but did not get a tunnel.
    HandshakeFailed,
    /// A client's TCP connection or UDP session has ended.
    Flow,
    /// Traffic of one tunnel in the last interval.
    Summary,
    /// Events were left out because of the limit.
    Suppressed,
}

impl EventKind {
    fn message_id(self) -> &'static str {
        match self {
            Self::TunnelUp => "TUNNEL_UP",
            Self::TunnelDown => "TUNNEL_DOWN",
            Self::TunnelFailed => "TUNNEL_FAILED",
            Self::HandshakeFailed => "HANDSHAKE_FAILED",
            Self::Flow => "FLOW",
            Self::Summary => "SUMMARY",
            Self::Suppressed => "SUPPRESSED",
        }
    }

    /// Syslog severity: 4 = warning, 5 = notice, 6 = informational.
    fn severity(self) -> u8 {
        match self {
            Self::TunnelFailed | Self::HandshakeFailed | Self::Suppressed => 4,
            Self::TunnelUp | Self::TunnelDown => 5,
            Self::Flow | Self::Summary => 6,
        }
    }
}

/// The `key=value` pairs of an event.
#[derive(Clone, Debug, Default)]
pub struct Fields(String);

impl Fields {
    /// Add a number, an address or another value without spaces.
    pub fn value(&mut self, key: &str, value: impl Display) -> &mut Self {
        self.separate();
        // Writing to a String cannot fail.
        let _ = write!(self.0, "{key}={value}");
        self
    }

    /// Add a text in double quotes. It may come from an attacker (such as
    /// the name in a failed login), so characters that could end the value
    /// or the line are replaced and its length is limited.
    pub fn text(&mut self, key: &str, text: &str) -> &mut Self {
        self.separate();
        let _ = write!(self.0, "{key}=\"");
        self.0.extend(text.chars().take(MAX_TEXT_LEN).map(|c| {
            if c.is_control() || matches!(c, '"' | '\\') {
                '?'
            } else {
                c
            }
        }));
        self.0.push('"');
        self
    }

    /// Add all pairs of `other`.
    pub fn append(&mut self, other: &Fields) -> &mut Self {
        self.separate();
        self.0.push_str(&other.0);
        self
    }

    fn separate(&mut self) {
        if !self.0.is_empty() {
            self.0.push(' ');
        }
    }
}

/// Where events are sent. Cheap to clone. The default discards all events,
/// which is also what happens without a `[syslog]` section.
#[derive(Clone, Default)]
pub struct Syslog(Option<Arc<Inner>>);

struct Inner {
    queue: mpsc::Sender<String>,
    limiter: Limiter,
    flows: bool,
    summary_interval: Option<Duration>,
    facility: u8,
    /// `hostname app-name process-id`
    origin: String,
}

impl Syslog {
    /// Start sending events of the program `app` as configured. Call
    /// [`SyslogTask::finish`] before the process exits.
    pub fn start(settings: &SyslogSettings, app: &str) -> (Self, SyslogTask) {
        Self::start_with_window(settings, app, LIMIT_WINDOW)
    }

    fn start_with_window(
        settings: &SyslogSettings,
        app: &str,
        window: Duration,
    ) -> (Self, SyslogTask) {
        info!(
            "sending events to syslog server {} ({:?})",
            settings.server, settings.transport
        );
        let (queue, events) = mpsc::channel(QUEUE);
        let syslog = Self(Some(Arc::new(Inner {
            queue,
            limiter: Limiter::new(settings.max_messages_per_minute.get()),
            flows: settings.flows,
            summary_interval: (settings.summary_interval > 0)
                .then(|| Duration::from_secs(settings.summary_interval)),
            facility: settings.facility.code(),
            origin: format!("{} {app} {}", hostname(), std::process::id()),
        })));
        let closing = CancellationToken::new();
        let server = Server::new(settings.server, settings.transport);
        let task = tokio::spawn(deliver(
            syslog.clone(),
            events,
            server,
            window,
            closing.clone(),
        ));
        (syslog, SyslogTask { closing, task })
    }

    /// Send an event. `fill` adds its fields and is only called if the event
    /// is really sent. Never blocks.
    pub fn send(&self, kind: EventKind, fill: impl FnOnce(&mut Fields)) {
        let Some(inner) = &self.0 else { return };
        if kind == EventKind::Flow && !inner.flows {
            return;
        }
        if !inner.limiter.admit(kind) {
            return;
        }
        if inner.queue.try_send(inner.render(kind, fill)).is_err() {
            inner.limiter.count_suppressed(kind);
        }
    }

    /// Time between two [`EventKind::Summary`] events, if they are wanted.
    pub fn summary_interval(&self) -> Option<Duration> {
        self.0.as_ref()?.summary_interval
    }
}

impl Inner {
    /// The complete syslog message (RFC 5424, section 6).
    fn render(&self, kind: EventKind, fill: impl FnOnce(&mut Fields)) -> String {
        let mut fields = Fields::default();
        fill(&mut fields);
        format!(
            "<{}>1 {} {} {} - {}",
            self.facility * 8 + kind.severity(),
            timestamp(OffsetDateTime::now_utc()),
            self.origin,
            kind.message_id(),
            fields.0
        )
    }

    /// Start a new limit window. Returns the report about the last one if
    /// events were left out.
    fn next_window(&self) -> Option<String> {
        let [flows, handshakes, others] = self.limiter.reset();
        (flows + handshakes + others > 0).then(|| {
            self.render(EventKind::Suppressed, |f| {
                f.value("flows", flows)
                    .value("failed_handshakes", handshakes)
                    .value("others", others);
            })
        })
    }
}

/// Limits the number of events per window.
///
/// Strangers can cause flows and failed handshakes in any number. Each of
/// these has its own budget, so that a flood of one kind cannot hide the
/// events of another.
struct Limiter {
    max: u32,
    budgets: [Budget; 3],
}

#[derive(Default)]
struct Budget {
    used: AtomicU32,
    suppressed: AtomicU32,
}

impl Limiter {
    fn new(max: u32) -> Self {
        Self {
            max,
            budgets: Default::default(),
        }
    }

    fn budget(&self, kind: EventKind) -> &Budget {
        let [flows, handshakes, others] = &self.budgets;
        match kind {
            EventKind::Flow => flows,
            EventKind::HandshakeFailed => handshakes,
            _ => others,
        }
    }

    /// Whether another event of this kind may be sent in this window.
    fn admit(&self, kind: EventKind) -> bool {
        let admitted = self.budget(kind).used.fetch_add(1, Relaxed) < self.max;
        if !admitted {
            self.count_suppressed(kind);
        }
        admitted
    }

    fn count_suppressed(&self, kind: EventKind) {
        self.budget(kind).suppressed.fetch_add(1, Relaxed);
    }

    /// Start a new window. Returns how many events were suppressed in the
    /// last one, per budget.
    fn reset(&self) -> [u32; 3] {
        self.budgets.each_ref().map(|budget| {
            budget.used.store(0, Relaxed);
            budget.suppressed.swap(0, Relaxed)
        })
    }
}

/// The background task that sends the events.
pub struct SyslogTask {
    closing: CancellationToken,
    task: JoinHandle<()>,
}

impl SyslogTask {
    /// Send the events that are still waiting, then stop. Gives up after
    /// two seconds if the server does not accept them.
    pub async fn finish(mut self) {
        self.closing.cancel();
        if timeout(FLUSH_TIMEOUT, &mut self.task).await.is_err() {
            warn!("the syslog server did not accept the last events in time");
            self.task.abort();
        }
    }
}

/// Send events from the queue to `server` until `closing` is cancelled and
/// the queue is empty.
async fn deliver(
    syslog: Syslog,
    mut events: mpsc::Receiver<String>,
    mut server: Server,
    window: Duration,
    closing: CancellationToken,
) {
    let Some(inner) = syslog.0 else { return };
    let mut window = tokio::time::interval_at(tokio::time::Instant::now() + window, window);
    window.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        let event = tokio::select! {
            event = events.recv() => event,
            _ = window.tick() => match inner.next_window() {
                Some(report) => Some(report),
                None => continue,
            },
            _ = closing.cancelled(), if !events.is_closed() => {
                events.close();
                continue;
            }
        };
        let Some(event) = event else { break };
        server.send(&event).await;
    }
    if let Some(report) = inner.next_window() {
        server.send(&report).await;
    }
}

/// The connection to the syslog server.
struct Server {
    addr: SocketAddr,
    transport: SyslogTransport,
    link: Option<Link>,
    /// The operator has been told that the server is unreachable.
    warned: bool,
}

enum Link {
    Udp(UdpSocket),
    Tcp(TcpStream),
}

impl Server {
    fn new(addr: SocketAddr, transport: SyslogTransport) -> Self {
        Self {
            addr,
            transport,
            link: None,
            warned: false,
        }
    }

    /// Send one message. With TCP, repeat until the server has taken it;
    /// UDP offers no such guarantee, so a failed message is dropped.
    async fn send(&mut self, message: &str) {
        let mut delay = FIRST_RETRY_DELAY;
        loop {
            let error = match timeout(IO_TIMEOUT, self.try_send(message)).await {
                Ok(Ok(())) => {
                    if self.warned {
                        info!("syslog server {} is reachable again", self.addr);
                        self.warned = false;
                    }
                    return;
                }
                Ok(Err(e)) => e,
                Err(_) => io::ErrorKind::TimedOut.into(),
            };
            self.link = None;
            if !self.warned {
                warn!("cannot send events to syslog server {}: {error}", self.addr);
                self.warned = true;
            }
            if self.transport == SyslogTransport::Udp {
                return;
            }
            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(MAX_RETRY_DELAY);
        }
    }

    async fn try_send(&mut self, message: &str) -> io::Result<()> {
        if let Some(Link::Tcp(stream)) = &self.link
            && closed_by_server(stream)
        {
            self.link = None;
        }
        let link = match &mut self.link {
            Some(link) => link,
            None => self.link.insert(match self.transport {
                SyslogTransport::Udp => {
                    let local: SocketAddr = match self.addr {
                        SocketAddr::V4(_) => (Ipv4Addr::UNSPECIFIED, 0).into(),
                        SocketAddr::V6(_) => (Ipv6Addr::UNSPECIFIED, 0).into(),
                    };
                    Link::Udp(UdpSocket::bind(local).await?)
                }
                SyslogTransport::Tcp => Link::Tcp(TcpStream::connect(self.addr).await?),
            }),
        };
        match link {
            Link::Udp(socket) => socket
                .send_to(message.as_bytes(), self.addr)
                .await
                .map(|_| ()),
            // Octet counting (RFC 6587, section 3.4.1).
            Link::Tcp(stream) => {
                let frame = format!("{} {message}", message.len());
                stream.write_all(frame.as_bytes()).await
            }
        }
    }
}

/// Whether the server has closed the connection. Without this check, the
/// first message after a restart of the server would be lost: writing to a
/// connection that the other side has closed succeeds once.
fn closed_by_server(stream: &TcpStream) -> bool {
    match stream.try_read(&mut [0; 64]) {
        Ok(received) => received == 0,
        Err(e) => e.kind() != io::ErrorKind::WouldBlock,
    }
}

/// RFC 3339 in UTC with milliseconds.
fn timestamp(now: OffsetDateTime) -> String {
    now.replace_millisecond(now.millisecond())
        .ok()
        .and_then(|t| t.format(&Rfc3339).ok())
        .unwrap_or_else(|| "-".to_owned())
}

/// This machine's name, or `-` ("unknown" in syslog).
fn hostname() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|name| name.trim().to_owned())
        .filter(|name| !name.is_empty() && name.chars().all(|c| c.is_ascii_graphic()))
        .unwrap_or_else(|| "-".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        io::{AsyncReadExt, BufReader},
        net::TcpListener,
    };

    const TIMEOUT: Duration = Duration::from_secs(5);

    fn settings(server: SocketAddr, extra: &str) -> SyslogSettings {
        toml::from_str(&format!("server = \"{server}\"\n{extra}")).unwrap()
    }

    async fn udp_server() -> (UdpSocket, SocketAddr) {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let addr = socket.local_addr().unwrap();
        (socket, addr)
    }

    async fn receive(server: &UdpSocket) -> String {
        let mut buf = [0; 2048];
        let len = timeout(TIMEOUT, server.recv(&mut buf))
            .await
            .expect("no syslog message")
            .unwrap();
        String::from_utf8(buf[..len].to_vec()).unwrap()
    }

    /// Read one octet-counted message.
    async fn receive_frame(stream: &mut BufReader<TcpStream>) -> String {
        timeout(TIMEOUT, async {
            let mut len = 0;
            loop {
                match stream.read_u8().await.unwrap() {
                    b' ' => break,
                    digit => len = len * 10 + usize::from(digit - b'0'),
                }
            }
            let mut message = vec![0; len];
            stream.read_exact(&mut message).await.unwrap();
            String::from_utf8(message).unwrap()
        })
        .await
        .expect("no syslog message")
    }

    #[tokio::test]
    async fn message_has_the_rfc_5424_format() {
        let (server, addr) = udp_server().await;
        let (syslog, _task) = Syslog::start(&settings(addr, "facility = \"local1\""), "srp_test");
        syslog.send(EventKind::HandshakeFailed, |f| {
            f.value("peer", "192.0.2.1:5").text("proxy", "web");
        });

        let message = receive(&server).await;
        let parts: Vec<&str> = message.splitn(8, ' ').collect();
        // local1 = 17, warning = 4: 17 * 8 + 4
        assert_eq!(parts[0], "<140>1");
        assert!(
            parts[1].starts_with("20") && parts[1].ends_with('Z'),
            "{message}"
        );
        assert_eq!(parts[2], hostname());
        assert_eq!(parts[3], "srp_test");
        assert_eq!(parts[4], std::process::id().to_string());
        assert_eq!(parts[5], "HANDSHAKE_FAILED");
        assert_eq!(parts[6], "-");
        assert_eq!(parts[7], "peer=192.0.2.1:5 proxy=\"web\"");
    }

    #[test]
    fn timestamp_has_at_most_milliseconds() {
        // RFC 5424 allows six digits, `time` would print nine.
        let t = OffsetDateTime::from_unix_timestamp_nanos(1_797_000_000_123_456_789).unwrap();
        assert_eq!(timestamp(t), "2026-12-11T14:40:00.123Z");
    }

    #[test]
    fn text_cannot_forge_fields_or_lines() {
        let mut fields = Fields::default();
        fields.text("proxy", "x\" peer=192.0.2.9:1\n<30>1 \\");
        assert_eq!(fields.0, "proxy=\"x? peer=192.0.2.9:1?<30>1 ?\"");

        let mut long = Fields::default();
        long.text("k", &"ä".repeat(10_000));
        assert_eq!(long.0.chars().count(), MAX_TEXT_LEN + "k=\"\"".len());
    }

    #[tokio::test]
    async fn flood_is_limited_reported_and_does_not_hide_other_events() {
        let (server, addr) = udp_server().await;
        let (syslog, task) =
            Syslog::start(&settings(addr, "max_messages_per_minute = 3"), "srp_test");
        for _ in 0..100 {
            syslog.send(EventKind::Flow, |_| {});
        }
        syslog.send(EventKind::HandshakeFailed, |_| {});
        syslog.send(EventKind::TunnelDown, |_| {});
        task.finish().await;

        for expected in ["FLOW", "FLOW", "FLOW", "HANDSHAKE_FAILED", "TUNNEL_DOWN"] {
            let message = receive(&server).await;
            assert!(message.contains(expected), "{message}");
        }
        let report = receive(&server).await;
        assert!(
            report.ends_with("SUPPRESSED - flows=97 failed_handshakes=0 others=0"),
            "{report}"
        );
        assert!(server.try_recv(&mut [0; 10]).is_err(), "more messages");
    }

    #[tokio::test]
    async fn limit_applies_per_window() {
        let (server, addr) = udp_server().await;
        let (syslog, _task) = Syslog::start_with_window(
            &settings(addr, "max_messages_per_minute = 1"),
            "srp_test",
            Duration::from_millis(100),
        );
        syslog.send(EventKind::Flow, |f| {
            f.value("n", 1);
        });
        syslog.send(EventKind::Flow, |f| {
            f.value("n", 2);
        });
        assert!(receive(&server).await.ends_with("n=1"));
        assert!(receive(&server).await.contains("SUPPRESSED - flows=1 "));

        syslog.send(EventKind::Flow, |f| {
            f.value("n", 3);
        });
        assert!(receive(&server).await.ends_with("n=3"));
    }

    #[tokio::test]
    async fn flows_can_be_turned_off() {
        let (server, addr) = udp_server().await;
        let (syslog, task) = Syslog::start(&settings(addr, "flows = false"), "srp_test");
        syslog.send(EventKind::Flow, |_| {});
        syslog.send(EventKind::Summary, |_| {});
        task.finish().await;
        // Nor does it count as suppressed.
        assert!(receive(&server).await.contains("SUMMARY"));
        assert!(server.try_recv(&mut [0; 10]).is_err(), "more messages");
    }

    #[tokio::test]
    async fn tcp_reconnects_after_the_server_restarted() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (syslog, task) = Syslog::start(&settings(addr, "transport = \"tcp\""), "srp_test");
        for n in [1, 2] {
            syslog.send(EventKind::Flow, |f| {
                f.value("n", n);
            });
        }
        let (stream, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(stream);
        assert!(receive_frame(&mut stream).await.ends_with("n=1"));
        assert!(receive_frame(&mut stream).await.ends_with("n=2"));

        drop(stream);
        tokio::time::sleep(Duration::from_millis(100)).await;
        syslog.send(EventKind::Flow, |f| {
            f.value("n", 3);
        });
        let (stream, _) = timeout(TIMEOUT, listener.accept())
            .await
            .expect("no new connection")
            .unwrap();
        assert!(
            receive_frame(&mut BufReader::new(stream))
                .await
                .ends_with("n=3")
        );
        task.finish().await;
    }

    #[tokio::test]
    async fn unreachable_server_neither_blocks_nor_uses_up_memory() {
        // Nobody listens on this port any more.
        let addr = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap();
        let (syslog, task) = Syslog::start(
            &settings(
                addr,
                "transport = \"tcp\"\nmax_messages_per_minute = 1000000",
            ),
            "srp_test",
        );
        for _ in 0..QUEUE * 3 {
            syslog.send(EventKind::Flow, |_| {});
        }
        let inner = syslog.0.as_ref().unwrap();
        assert_eq!(inner.queue.capacity(), 0);
        assert!(inner.limiter.budgets[0].suppressed.load(Relaxed) as usize >= QUEUE);

        timeout(TIMEOUT, task.finish())
            .await
            .expect("shutdown waits for the syslog server");
    }
}
