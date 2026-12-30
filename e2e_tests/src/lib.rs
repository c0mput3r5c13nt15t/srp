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

//! Test harness for in-process end-to-end tests.
//!
//! Everything runs on `127.0.0.1` inside the test process:
//!
//! ```text
//! test client ──▶ Gateway ◀══QUIC══▶ Proxy ──▶ echo application
//! ```
//!
//! The harness is the only place that knows the gateway and proxy APIs, so
//! refactorings of those APIs only need to touch this file, not the tests.

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    time::Duration,
};

use anyhow::{Context, Result};
use ed25519_dalek::{SigningKey, VerifyingKey, pkcs8::DecodePrivateKey};
use shared::{
    protocol::{Protocol, ProxyConfigRequest},
    server_name::ServerName,
    syslog::{Syslog, SyslogTask},
};
use srp_gateway::Gateway;
use srp_proxy::{ProxyOptions, run_proxy};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    task::JoinHandle,
    time::{sleep, timeout},
};
use tokio_util::sync::CancellationToken;

/// Upper bound for anything a test waits for.
pub const TIMEOUT: Duration = Duration::from_secs(10);

const LOCALHOST: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// A proxy identity from `examples/keys`, known to the test gateway.
#[derive(Clone, Copy, Debug)]
pub enum SampleKey {
    Tcp,
    Udp,
}

impl SampleKey {
    pub fn proxy_name(self) -> &'static str {
        match self {
            SampleKey::Tcp => "tcp_proxy",
            SampleKey::Udp => "udp_proxy",
        }
    }

    fn file_stem(self) -> &'static str {
        match self {
            SampleKey::Tcp => "tcp",
            SampleKey::Udp => "udp",
        }
    }

    pub fn public_key_path(self) -> PathBuf {
        keys_dir().join(format!("sample_pubkey_{}.pem", self.file_stem()))
    }

    pub fn signing_key(self) -> SigningKey {
        let path = keys_dir().join(format!("sample_privkey_{}.pem", self.file_stem()));
        let pem = std::fs::read_to_string(&path).expect("read sample private key");
        SigningKey::from_pkcs8_pem(&pem).expect("parse sample private key")
    }
}

fn keys_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../examples/keys")
}

/// The public key the test gateway identifies itself with.
pub fn gateway_key() -> VerifyingKey {
    srp_proxy::load_gateway_key(&keys_dir().join("sample_pubkey_gateway.pem"))
        .expect("load sample gateway key")
}

/// A port on 127.0.0.1 that was free a moment ago.
///
/// Racy by nature, but good enough for tests: the OS does not hand out the
/// same ephemeral port again immediately.
pub fn free_port(protocol: Protocol) -> u16 {
    match protocol {
        Protocol::Tcp => std::net::TcpListener::bind((LOCALHOST, 0))
            .and_then(|l| l.local_addr())
            .expect("find free tcp port")
            .port(),
        Protocol::Udp => std::net::UdpSocket::bind((LOCALHOST, 0))
            .and_then(|s| s.local_addr())
            .expect("find free udp port")
            .port(),
    }
}

/// A running gateway that knows both sample proxies.
pub struct TestGateway {
    pub addr: SocketAddr,
    pub shutdown: CancellationToken,
    pub handle: JoinHandle<Result<()>>,
}

pub fn start_gateway() -> TestGateway {
    start_gateway_with(srp_gateway::DEFAULT_HANDSHAKE_TIMEOUT)
}

pub fn start_gateway_with(handshake_timeout: Duration) -> TestGateway {
    run_gateway(bind_gateway().with_handshake_timeout(handshake_timeout))
}

/// A gateway that knows both sample proxies, before it runs.
pub fn bind_gateway() -> Gateway {
    let pubkeys = [SampleKey::Tcp, SampleKey::Udp]
        .map(|key| (key.proxy_name().to_owned(), key.public_key_path()))
        .into();

    Gateway::bind(
        SocketAddr::from((LOCALHOST, 0)),
        &keys_dir().join("sample_privkey_gateway.pem"),
        pubkeys,
    )
    .expect("bind gateway")
}

pub fn run_gateway(gateway: Gateway) -> TestGateway {
    let addr = gateway.local_addr().expect("gateway address");
    let shutdown = CancellationToken::new();
    let run = gateway.run(shutdown.clone());
    let handle = tokio::spawn(async move { Ok(run.await?) });

    TestGateway {
        addr,
        shutdown,
        handle,
    }
}

/// Settings for one proxy under test.
pub struct ProxySpec {
    pub key: SampleKey,
    /// Name the proxy announces. Defaults to the key's proxy name.
    pub name: String,
    pub protocol: Protocol,
    pub app: SocketAddr,
    pub expose_port: u16,
    /// Share the port under these names. Defaults to the whole port.
    pub server_names: Vec<ServerName>,
    /// The gateway key the proxy trusts. Defaults to the test gateway's.
    pub gateway_key: VerifyingKey,
    /// Defaults to none.
    pub syslog: Syslog,
}

impl ProxySpec {
    pub fn new(key: SampleKey, protocol: Protocol, app: SocketAddr) -> Self {
        Self {
            key,
            name: key.proxy_name().to_owned(),
            protocol,
            app,
            expose_port: free_port(protocol),
            server_names: vec![],
            gateway_key: gateway_key(),
            syslog: Syslog::default(),
        }
    }
}

pub fn spawn_proxy(
    gateway: SocketAddr,
    spec: &ProxySpec,
    shutdown: CancellationToken,
) -> JoinHandle<Result<()>> {
    let options = ProxyOptions {
        name: spec.name.clone(),
        signing_key: spec.key.signing_key(),
        gateway,
        gateway_key: spec.gateway_key,
        app: spec.app,
        request: ProxyConfigRequest {
            expose_addr: LOCALHOST,
            expose_port: spec.expose_port,
            protocol: spec.protocol,
            server_names: spec.server_names.clone(),
        },
        syslog: spec.syslog.clone(),
    };
    tokio::spawn(async move { Ok(run_proxy(options, shutdown).await?) })
}

/// Run a proxy and wait for it to give up, e.g. because it was rejected.
pub async fn run_proxy_to_completion(gateway: SocketAddr, spec: &ProxySpec) -> Result<()> {
    let handle = spawn_proxy(gateway, spec, CancellationToken::new());
    timeout(TIMEOUT, handle)
        .await
        .context("proxy did not finish in time")?
        .expect("proxy task panicked")
}

/// A complete tunnel: echo application, gateway and proxy.
pub struct Tunnel {
    /// Where clients connect to: the port the gateway exposes.
    pub exposed: SocketAddr,
    gateway: TestGateway,
    proxy: JoinHandle<Result<()>>,
}

impl Tunnel {
    pub async fn start(protocol: Protocol) -> Self {
        let app = match protocol {
            Protocol::Tcp => spawn_tcp_echo().await,
            Protocol::Udp => spawn_udp_echo().await,
        };
        Self::start_for(protocol, app).await
    }

    /// Like [`Tunnel::start`], but for the application at `app`.
    ///
    /// Opens one TCP connection to `app` through the tunnel to check that it
    /// is ready. A UDP application must answer datagrams.
    pub async fn start_for(protocol: Protocol, app: SocketAddr) -> Self {
        Self::start_monitored(protocol, app, Syslog::default(), Syslog::default()).await
    }

    /// Like [`Tunnel::start_for`], with gateway and proxy sending their
    /// events to the given syslog connections.
    pub async fn start_monitored(
        protocol: Protocol,
        app: SocketAddr,
        gateway_syslog: Syslog,
        proxy_syslog: Syslog,
    ) -> Self {
        let key = match protocol {
            Protocol::Tcp => SampleKey::Tcp,
            Protocol::Udp => SampleKey::Udp,
        };

        let gateway = run_gateway(bind_gateway().with_syslog(gateway_syslog));
        let mut spec = ProxySpec::new(key, protocol, app);
        spec.syslog = proxy_syslog;
        let proxy = spawn_proxy(gateway.addr, &spec, gateway.shutdown.clone());
        let exposed = SocketAddr::from((LOCALHOST, spec.expose_port));

        let tunnel = Self {
            exposed,
            gateway,
            proxy,
        };
        tunnel.wait_until_ready(protocol).await;
        tunnel
    }

    async fn wait_until_ready(&self, protocol: Protocol) {
        match protocol {
            Protocol::Tcp => {
                connect_with_retry(self.exposed).await;
            }
            Protocol::Udp => {
                udp_roundtrip(self.exposed, b"ready?")
                    .await
                    .expect("udp tunnel did not become ready");
            }
        }
    }

    /// Shut gateway and proxy down and assert that both stop without error.
    pub async fn stop(self) {
        self.gateway.shutdown.cancel();
        timeout(TIMEOUT, self.gateway.handle)
            .await
            .expect("gateway did not shut down in time")
            .expect("gateway task panicked")
            .expect("gateway returned an error");
        timeout(TIMEOUT, self.proxy)
            .await
            .expect("proxy did not shut down in time")
            .expect("proxy task panicked")
            .expect("proxy returned an error");
    }
}

/// TCP application that echoes everything back and closes when the peer
/// closes its write half.
pub async fn spawn_tcp_echo() -> SocketAddr {
    let listener = TcpListener::bind((LOCALHOST, 0)).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let (mut r, mut w) = stream.split();
                let _ = tokio::io::copy(&mut r, &mut w).await;
                let _ = w.shutdown().await;
            });
        }
    });
    addr
}

/// UDP application that echoes every datagram back to its sender.
pub async fn spawn_udp_echo() -> SocketAddr {
    let socket = UdpSocket::bind((LOCALHOST, 0)).await.unwrap();
    let addr = socket.local_addr().unwrap();
    tokio::spawn(async move {
        let mut buf = vec![0u8; 65_535];
        loop {
            let Ok((len, peer)) = socket.recv_from(&mut buf).await else {
                return;
            };
            let _ = socket.send_to(&buf[..len], peer).await;
        }
    });
    addr
}

/// Connect to `addr`, retrying until the gateway has bound the port.
pub async fn connect_with_retry(addr: SocketAddr) -> TcpStream {
    timeout(TIMEOUT, async {
        loop {
            match TcpStream::connect(addr).await {
                Ok(stream) => return stream,
                Err(_) => sleep(Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .expect("exposed tcp port did not open in time")
}

/// Send `payload` over a fresh TCP connection, half-close, and read the
/// complete answer until EOF.
///
/// Relies on the tunnel propagating the half-close to the application.
pub async fn tcp_roundtrip_half_close(addr: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let mut stream = connect_with_retry(addr).await;
    let (mut r, mut w) = stream.split();
    let mut answer = Vec::new();
    timeout(TIMEOUT, async {
        let write = async {
            w.write_all(payload).await?;
            w.shutdown().await
        };
        let read = r.read_to_end(&mut answer);
        tokio::try_join!(write, read)
    })
    .await
    .expect("tcp roundtrip timed out")
    .expect("tcp roundtrip failed");
    answer
}

/// Send `payload` over a fresh TCP connection and read exactly as many bytes
/// back, without half-closing.
pub async fn tcp_roundtrip(addr: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let mut stream = connect_with_retry(addr).await;
    let (mut r, mut w) = stream.split();
    let mut answer = vec![0u8; payload.len()];
    timeout(TIMEOUT, async {
        tokio::try_join!(w.write_all(payload), r.read_exact(&mut answer))
    })
    .await
    .expect("tcp roundtrip timed out")
    .expect("tcp roundtrip failed");
    answer
}

/// Send one datagram from a fresh socket and wait for the answer.
///
/// UDP is lossy, so the datagram is resent a few times.
pub async fn udp_roundtrip(addr: SocketAddr, payload: &[u8]) -> Result<Vec<u8>> {
    let socket = UdpSocket::bind((LOCALHOST, 0)).await?;
    udp_roundtrip_from(&socket, addr, payload).await
}

/// Like [`udp_roundtrip`], but from a given socket (i.e. the same client).
pub async fn udp_roundtrip_from(
    socket: &UdpSocket,
    addr: SocketAddr,
    payload: &[u8],
) -> Result<Vec<u8>> {
    let mut buf = vec![0u8; 65_535];
    timeout(TIMEOUT, async {
        loop {
            socket.send_to(payload, addr).await?;
            if let Ok(Ok((len, _))) =
                timeout(Duration::from_millis(200), socket.recv_from(&mut buf)).await
            {
                return Ok(buf[..len].to_vec());
            }
        }
    })
    .await
    .context("udp roundtrip timed out")?
}

/// A QUIC connection to the gateway that never starts the handshake.
pub async fn silent_connection(gateway: SocketAddr) -> (quinn::Endpoint, quinn::Connection) {
    srp_proxy::connect(gateway, &gateway_key())
        .await
        .expect("connect to gateway")
}

/// A syslog server that receives the events of one component over UDP.
pub struct SyslogServer {
    socket: UdpSocket,
    addr: SocketAddr,
}

impl SyslogServer {
    pub async fn start() -> Self {
        let socket = UdpSocket::bind((LOCALHOST, 0)).await.unwrap();
        let addr = socket.local_addr().unwrap();
        Self { socket, addr }
    }

    /// Connect a component to the server. `options` are further lines of the
    /// `[syslog]` config section.
    pub fn connect(&self, options: &str) -> (Syslog, SyslogTask) {
        connect_syslog(self.addr, options)
    }

    /// Wait for the next event of `kind` (e.g. `FLOW`) that contains `text`.
    /// Skips all others. Returns the event's `key=value` pairs.
    pub async fn next(&self, kind: &str, text: &str) -> String {
        let mut buf = [0u8; 2048];
        timeout(TIMEOUT, async {
            loop {
                let len = self.socket.recv(&mut buf).await.expect("receive event");
                let event = std::str::from_utf8(&buf[..len]).expect("event is UTF-8");
                if let Some((_, fields)) = event.split_once(&format!(" {kind} - "))
                    && fields.contains(text)
                {
                    return fields.to_owned();
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("no {kind} event with {text:?}"))
    }

    /// All events received so far.
    pub fn received(&self) -> Vec<String> {
        let mut buf = [0u8; 2048];
        std::iter::from_fn(|| {
            self.socket
                .try_recv(&mut buf)
                .ok()
                .map(|len| String::from_utf8_lossy(&buf[..len]).into_owned())
        })
        .collect()
    }
}

pub fn connect_syslog(server: SocketAddr, options: &str) -> (Syslog, SyslogTask) {
    let settings = toml::from_str(&format!("server = \"{server}\"\n{options}"))
        .expect("valid syslog settings");
    Syslog::start(&settings, "srp_test")
}
