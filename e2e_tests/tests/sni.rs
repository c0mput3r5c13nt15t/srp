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

//! SNI routing: several proxies share one exposed port, and the server name
//! in the TLS `ClientHello` decides which application a client reaches.
//!
//! The applications terminate TLS themselves with their own certificates, so
//! a successful handshake also shows that TLS is end-to-end.

use e2e_tests::*;
use rcgen::{CertifiedKey, generate_simple_self_signed};
use rustls::{
    AlertDescription, ClientConfig, RootCertStore, ServerConfig,
    pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName},
};
use shared::protocol::Protocol;
use std::{io, net::SocketAddr, sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    task::JoinHandle,
    time::{sleep, timeout},
};
use tokio_rustls::{TlsAcceptor, TlsConnector, client::TlsStream};
use tokio_util::sync::CancellationToken;

const APP: &str = "app.example.com";
const WWW: &str = "www.example.com";

/// An HTTPS-like application: greets with its name, then echoes.
struct TlsApp {
    addr: SocketAddr,
    certificate: CertificateDer<'static>,
}

async fn spawn_tls_app(name: &'static str) -> TlsApp {
    let CertifiedKey { cert, signing_key } =
        generate_simple_self_signed(vec![name.to_owned()]).unwrap();
    let certificate = cert.der().clone();
    let key = PrivatePkcs8KeyDer::from(signing_key.serialize_der());
    let config = ServerConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certificate.clone()], key.into())
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let acceptor = acceptor.clone();
            tokio::spawn(async move {
                let mut stream = acceptor.accept(stream).await?;
                stream.write_all(name.as_bytes()).await?;
                let (mut r, mut w) = tokio::io::split(stream);
                tokio::io::copy(&mut r, &mut w).await?;
                w.shutdown().await
            });
        }
    });
    TlsApp { addr, certificate }
}

#[allow(deprecated)] // TD-9
fn crypto_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn client_config(trusted: &[&TlsApp]) -> ClientConfig {
    let mut roots = RootCertStore::empty();
    for app in trusted {
        roots.add(app.certificate.clone()).unwrap();
    }
    ClientConfig::builder_with_provider(crypto_provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth()
}

async fn tls_connect(
    addr: SocketAddr,
    name: &str,
    config: ClientConfig,
) -> io::Result<TlsStream<TcpStream>> {
    let name = ServerName::try_from(name.to_owned()).unwrap();
    let tcp = TcpStream::connect(addr).await?;
    timeout(
        TIMEOUT,
        TlsConnector::from(Arc::new(config)).connect(name, tcp),
    )
    .await
    .expect("no answer to the ClientHello in time")
}

/// Connect to `name` and check that its application answers. `app` is the
/// only one whose certificate the client trusts.
async fn assert_reaches(exposed: SocketAddr, name: &str, app: &TlsApp, greeting: &str) {
    let mut stream = tls_connect(exposed, name, client_config(&[app]))
        .await
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let mut answer = vec![0; greeting.len()];
    timeout(TIMEOUT, stream.read_exact(&mut answer))
        .await
        .expect("no greeting in time")
        .unwrap();
    assert_eq!(answer, greeting.as_bytes());
}

fn spec(key: SampleKey, app: SocketAddr, port: u16, names: &[&str]) -> ProxySpec {
    let mut spec = ProxySpec::new(key, Protocol::Tcp, app);
    spec.expose_port = port;
    spec.server_names = names.iter().map(|name| name.parse().unwrap()).collect();
    spec
}

/// Two applications behind two proxies that share one port.
struct SharedPort {
    exposed: SocketAddr,
    gateway: TestGateway,
    app: TlsApp,
    www: TlsApp,
    app_shutdown: CancellationToken,
    app_proxy: JoinHandle<anyhow::Result<()>>,
}

impl SharedPort {
    async fn start() -> Self {
        let gateway = start_gateway();
        let (app, www) = (spawn_tls_app(APP).await, spawn_tls_app(WWW).await);
        let port = free_port(Protocol::Tcp);
        let exposed = SocketAddr::from(([127, 0, 0, 1], port));

        let app_shutdown = CancellationToken::new();
        let app_proxy = spawn_proxy(
            gateway.addr,
            &spec(SampleKey::Tcp, app.addr, port, &[APP]),
            app_shutdown.clone(),
        );
        spawn_proxy(
            gateway.addr,
            &spec(SampleKey::Udp, www.addr, port, &[WWW]),
            gateway.shutdown.clone(),
        );
        let shared = Self {
            exposed,
            gateway,
            app,
            www,
            app_shutdown,
            app_proxy,
        };
        wait_for(exposed, APP, &shared.app).await;
        wait_for(exposed, WWW, &shared.www).await;
        shared
    }
}

/// Wait until the proxy for `name` has registered.
async fn wait_for(exposed: SocketAddr, name: &str, app: &TlsApp) {
    timeout(TIMEOUT, async {
        while tls_connect(exposed, name, client_config(&[app]))
            .await
            .is_err()
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{name} did not become reachable"));
}

fn tls_alert(error: &io::Error) -> Option<AlertDescription> {
    match error.get_ref()?.downcast_ref()? {
        rustls::Error::AlertReceived(alert) => Some(*alert),
        _ => None,
    }
}

#[tokio::test]
async fn clients_reach_the_application_they_ask_for() {
    let shared = SharedPort::start().await;

    for _ in 0..5 {
        tokio::join!(
            assert_reaches(shared.exposed, APP, &shared.app, APP),
            assert_reaches(shared.exposed, WWW, &shared.www, WWW),
            assert_reaches(shared.exposed, "WWW.Example.com", &shared.www, WWW),
        );
    }

    shared.gateway.shutdown.cancel();
}

#[tokio::test]
async fn large_transfers_arrive_intact() {
    let shared = SharedPort::start().await;
    let payload: Vec<u8> = (0..2 * 1024 * 1024).map(|i| (i % 251) as u8).collect();

    let stream = tls_connect(shared.exposed, APP, client_config(&[&shared.app]))
        .await
        .unwrap();
    let (mut r, mut w) = tokio::io::split(stream);
    let mut answer = vec![0; APP.len() + payload.len()];
    timeout(TIMEOUT, async {
        tokio::try_join!(
            async {
                w.write_all(&payload).await?;
                w.flush().await
            },
            r.read_exact(&mut answer)
        )
    })
    .await
    .expect("transfer timed out")
    .unwrap();
    assert!(answer[APP.len()..] == payload, "payload corrupted");

    shared.gateway.shutdown.cancel();
}

#[tokio::test]
async fn unknown_and_missing_names_get_a_tls_alert() {
    let shared = SharedPort::start().await;

    // An unknown name; clients send none at all when they use an IP address.
    for name in ["other.example.com", "127.0.0.1"] {
        let error = tls_connect(shared.exposed, name, client_config(&[&shared.app]))
            .await
            .expect_err("connection was accepted");
        assert_eq!(
            tls_alert(&error),
            Some(AlertDescription::UnrecognisedName),
            "{name}: {error}"
        );
    }

    shared.gateway.shutdown.cancel();
}

#[tokio::test]
async fn other_protocols_are_disconnected() {
    let shared = SharedPort::start().await;

    let mut client = TcpStream::connect(shared.exposed).await.unwrap();
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: app.example.com\r\n\r\n")
        .await
        .unwrap();
    let mut answer = Vec::new();
    let _ = timeout(TIMEOUT, client.read_to_end(&mut answer))
        .await
        .expect("the connection stayed open");
    assert!(answer.is_empty());

    shared.gateway.shutdown.cancel();
}

#[tokio::test]
async fn silent_clients_do_not_block_others() {
    let shared = SharedPort::start().await;

    let mut silent = Vec::new();
    for _ in 0..100 {
        silent.push(TcpStream::connect(shared.exposed).await.unwrap());
    }
    assert_reaches(shared.exposed, APP, &shared.app, APP).await;

    // Nor do they delay the shutdown.
    shared.gateway.shutdown.cancel();
    timeout(Duration::from_secs(3), shared.gateway.handle)
        .await
        .expect("gateway shutdown waited for silent clients")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn a_proxy_that_leaves_does_not_affect_the_others() {
    let shared = SharedPort::start().await;
    let mut open = tls_connect(shared.exposed, WWW, client_config(&[&shared.www]))
        .await
        .unwrap();

    shared.app_shutdown.cancel();
    timeout(TIMEOUT, shared.app_proxy)
        .await
        .expect("proxy did not stop")
        .unwrap()
        .unwrap();
    timeout(TIMEOUT, async {
        while tls_connect(shared.exposed, APP, client_config(&[&shared.app]))
            .await
            .is_ok()
        {
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the name is still routed");

    // Existing and new connections to the other application still work.
    open.write_all(b"still here").await.unwrap();
    let mut answer = vec![0; WWW.len() + 10];
    timeout(TIMEOUT, open.read_exact(&mut answer))
        .await
        .expect("the open connection hangs")
        .unwrap();
    assert!(answer.ends_with(b"still here"));
    assert_reaches(shared.exposed, WWW, &shared.www, WWW).await;

    // The name can be used again, as after a restart of the proxy.
    spawn_proxy(
        shared.gateway.addr,
        &spec(
            SampleKey::Tcp,
            shared.app.addr,
            shared.exposed.port(),
            &[APP],
        ),
        shared.gateway.shutdown.clone(),
    );
    wait_for(shared.exposed, APP, &shared.app).await;

    shared.gateway.shutdown.cancel();
}

/// Run a proxy that the gateway must reject, and return the reason.
async fn rejection(gateway: &TestGateway, spec: &ProxySpec) -> String {
    let error = run_proxy_to_completion(gateway.addr, spec)
        .await
        .expect_err("the config request was accepted");
    format!("{error:#}")
}

#[tokio::test]
async fn conflicting_requests_are_rejected_with_a_reason() {
    let shared = SharedPort::start().await;
    let port = shared.exposed.port();
    let app = shared.app.addr;

    let taken = spec(SampleKey::Udp, app, port, &["new.example.com", APP]);
    let reason = rejection(&shared.gateway, &taken).await;
    assert!(
        reason.contains("app.example.com is already in use"),
        "{reason}"
    );

    let whole_port = spec(SampleKey::Udp, app, port, &[]);
    let reason = rejection(&shared.gateway, &whole_port).await;
    assert!(reason.contains("in use"), "{reason}");

    let mut udp = spec(SampleKey::Udp, app, port, &["new.example.com"]);
    udp.protocol = Protocol::Udp;
    let reason = rejection(&shared.gateway, &udp).await;
    assert!(reason.contains("server_names only work with"), "{reason}");

    shared.gateway.shutdown.cancel();
}

#[tokio::test]
async fn a_proxy_may_only_use_its_allowed_server_names() {
    let name = SampleKey::Tcp.proxy_name().to_owned();
    let allowed = [(name, vec![APP.parse().unwrap()])].into();
    let gateway = run_gateway(bind_gateway().with_allowed_server_names(allowed).unwrap());
    let app = spawn_tls_app(APP).await;
    let port = free_port(Protocol::Tcp);

    let other_name = spec(SampleKey::Tcp, app.addr, port, &[APP, WWW]);
    let reason = rejection(&gateway, &other_name).await;
    assert!(reason.contains("not in allowed_server_names"), "{reason}");

    let whole_port = spec(SampleKey::Tcp, app.addr, port, &[]);
    let reason = rejection(&gateway, &whole_port).await;
    assert!(reason.contains("must set server_names"), "{reason}");

    let allowed = spec(SampleKey::Tcp, app.addr, port, &[APP]);
    spawn_proxy(gateway.addr, &allowed, gateway.shutdown.clone());
    wait_for(SocketAddr::from(([127, 0, 0, 1], port)), APP, &app).await;

    gateway.shutdown.cancel();
}

#[tokio::test]
async fn allowed_server_names_for_an_unknown_proxy_are_an_error() {
    let allowed = [("typo".to_owned(), vec![APP.parse().unwrap()])].into();
    let result = bind_gateway().with_allowed_server_names(allowed);
    assert!(result.is_err());
}

#[tokio::test]
async fn syslog_events_name_the_service_and_count_the_client_hello() {
    let (at_gateway, at_proxy) = (SyslogServer::start().await, SyslogServer::start().await);
    let (gateway_syslog, _g) = at_gateway.connect("");
    let (proxy_syslog, _p) = at_proxy.connect("");
    let gateway = run_gateway(bind_gateway().with_syslog(gateway_syslog));
    let app = spawn_tls_app(APP).await;
    let port = free_port(Protocol::Tcp);
    let exposed = SocketAddr::from(([127, 0, 0, 1], port));
    let mut proxy = spec(SampleKey::Tcp, app.addr, port, &[APP]);
    proxy.syslog = proxy_syslog;
    spawn_proxy(gateway.addr, &proxy, gateway.shutdown.clone());
    wait_for(exposed, APP, &app).await;

    let mut client = tls_connect(exposed, APP, client_config(&[&app]))
        .await
        .unwrap();
    let client_addr = client.get_ref().0.local_addr().unwrap();
    client.shutdown().await.unwrap();
    let mut greeting = Vec::new();
    timeout(TIMEOUT, client.read_to_end(&mut greeting))
        .await
        .expect("connection did not end in time")
        .unwrap();

    let by_gateway = at_gateway
        .next("FLOW", &format!("client={client_addr} "))
        .await;
    assert!(by_gateway.contains("proxy=\"tcp_proxy\""), "{by_gateway}");
    // The gateway has read the ClientHello before the flow began. The proxy
    // sees it like any other data, so both must count the same.
    let (_, numbers) = by_gateway.split_once(" flow=").unwrap();
    let flow = numbers.split(' ').next().unwrap();
    let (_, bytes) = numbers.split_once(" bytes_in=").unwrap();
    let by_proxy = at_proxy.next("FLOW", &format!(" flow={flow} ")).await;
    assert!(
        by_proxy.ends_with(&format!(" bytes_in={bytes}")),
        "gateway: {by_gateway}\nproxy: {by_proxy}"
    );

    gateway.shutdown.cancel();
}
