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

//! End-to-end behaviour of the tunnel: client -> gateway -> proxy -> application.
//!
//! Tests marked `#[ignore = "<ID>: ..."]` document known bugs from arc42
//! chapter 11. Remove the `ignore` together with the fix.

use e2e_tests::*;
use shared::protocol::Protocol;
use std::{io::ErrorKind, net::SocketAddr, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream, UdpSocket},
    sync::mpsc,
    time::timeout,
};
use tokio_util::sync::CancellationToken;

#[tokio::test]
async fn tcp_data_is_echoed_through_the_tunnel() {
    let tunnel = Tunnel::start(Protocol::Tcp).await;

    let answer = tcp_roundtrip(tunnel.exposed, b"hello through the tunnel").await;
    assert_eq!(answer, b"hello through the tunnel");

    tunnel.stop().await;
}

#[tokio::test]
async fn tcp_large_transfer_arrives_intact() {
    let tunnel = Tunnel::start(Protocol::Tcp).await;

    let payload: Vec<u8> = (0..4 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let answer = tcp_roundtrip(tunnel.exposed, &payload).await;
    assert!(answer == payload, "payload corrupted in transit");

    tunnel.stop().await;
}

#[tokio::test]
async fn tcp_concurrent_connections_are_kept_apart() {
    let tunnel = Tunnel::start(Protocol::Tcp).await;

    let clients = (0..20).map(|i| {
        let addr = tunnel.exposed;
        tokio::spawn(async move {
            let payload = format!("client {i} says hi").repeat(100).into_bytes();
            let answer = tcp_roundtrip(addr, &payload).await;
            assert_eq!(answer, payload, "client {i} got someone else's data");
        })
    });
    for client in clients {
        client.await.expect("client task");
    }

    tunnel.stop().await;
}

#[tokio::test]
async fn tcp_half_close_reaches_the_application() {
    let tunnel = Tunnel::start(Protocol::Tcp).await;

    let answer = tcp_roundtrip_half_close(tunnel.exposed, b"request, then EOF").await;
    assert_eq!(answer, b"request, then EOF");

    tunnel.stop().await;
}

/// How long the tests below wait for data or the end of a connection.
const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Read until the connection ends: the data, and the error if it was not a
/// normal end.
async fn read_to_end(stream: &mut TcpStream) -> (Vec<u8>, Option<ErrorKind>) {
    let mut data = Vec::new();
    let end = timeout(READ_TIMEOUT, stream.read_to_end(&mut data))
        .await
        .expect("connection did not end in time");
    (data, end.err().map(|e| e.kind()))
}

#[tokio::test]
async fn tcp_application_may_speak_first() {
    // BUG-18: SMTP, FTP and MySQL servers greet the client.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let _ = stream.write_all(b"220 ready").await;
        }
    });
    let tunnel = Tunnel::start_for(Protocol::Tcp, app).await;

    let mut client = connect_with_retry(tunnel.exposed).await;
    let (greeting, error) = read_to_end(&mut client).await;
    assert_eq!(greeting, b"220 ready");
    assert_eq!(error, None);

    drop(client);
    tunnel.stop().await;
}

#[tokio::test]
async fn tcp_reset_by_the_application_reaches_the_client() {
    // BUG-20: a truncated answer must not look complete.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let _ = stream.write_all(b"partial ans").await;
                // Reset only once the client confirms that it has the data.
                let _ = stream.read_u8().await;
                stream.set_zero_linger().unwrap();
            });
        }
    });
    let tunnel = Tunnel::start_for(Protocol::Tcp, app).await;

    let mut client = connect_with_retry(tunnel.exposed).await;
    let mut partial = [0; 11];
    timeout(READ_TIMEOUT, client.read_exact(&mut partial))
        .await
        .expect("no answer in time")
        .unwrap();
    client.write_all(b"x").await.unwrap();
    let (_, error) = read_to_end(&mut client).await;
    assert_eq!(error, Some(ErrorKind::ConnectionReset));

    drop(client);
    tunnel.stop().await;
}

#[tokio::test]
async fn tcp_reset_by_the_client_reaches_the_application() {
    // BUG-20, other direction: e.g. an aborted upload.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app = listener.local_addr().unwrap();
    let (ends_tx, mut ends) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let ends = ends_tx.clone();
            tokio::spawn(async move {
                let mut first = [0; 6];
                // The readiness check of the tunnel sends nothing.
                if stream.read_exact(&mut first).await.is_ok() {
                    let _ = stream.write_all(b"got it").await;
                    let _ = ends.send(read_to_end(&mut stream).await);
                }
            });
        }
    });
    let tunnel = Tunnel::start_for(Protocol::Tcp, app).await;

    let mut client = connect_with_retry(tunnel.exposed).await;
    client.write_all(b"upload").await.unwrap();
    client.read_exact(&mut [0; 6]).await.unwrap();
    client.set_zero_linger().unwrap();
    drop(client);

    let (_, error) = timeout(READ_TIMEOUT, ends.recv())
        .await
        .expect("the application did not notice the reset")
        .unwrap();
    assert_eq!(error, Some(ErrorKind::ConnectionReset));

    tunnel.stop().await;
}

#[tokio::test]
async fn tcp_client_is_reset_when_the_application_is_down() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let app = listener.local_addr().unwrap();
    drop(listener);
    let tunnel = Tunnel::start_for(Protocol::Tcp, app).await;

    let mut client = connect_with_retry(tunnel.exposed).await;
    let (_, error) = read_to_end(&mut client).await;
    assert_eq!(error, Some(ErrorKind::ConnectionReset));

    drop(client);
    tunnel.stop().await;
}

#[tokio::test]
async fn udp_datagrams_are_echoed_through_the_tunnel() {
    let tunnel = Tunnel::start(Protocol::Udp).await;

    let answer = udp_roundtrip(tunnel.exposed, b"ping").await.unwrap();
    assert_eq!(answer, b"ping");

    tunnel.stop().await;
}

#[tokio::test]
async fn udp_clients_are_kept_apart() {
    let tunnel = Tunnel::start(Protocol::Udp).await;

    let alice = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let bob = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    for round in 0..5 {
        let a = format!("alice {round}");
        let b = format!("bob {round}");
        assert_eq!(
            udp_roundtrip_from(&alice, tunnel.exposed, a.as_bytes())
                .await
                .unwrap(),
            a.as_bytes()
        );
        assert_eq!(
            udp_roundtrip_from(&bob, tunnel.exposed, b.as_bytes())
                .await
                .unwrap(),
            b.as_bytes()
        );
    }

    tunnel.stop().await;
}

#[tokio::test]
async fn proxy_with_wrong_key_is_rejected() {
    let gateway = start_gateway();
    let app = spawn_tcp_echo().await;

    // Claims to be tcp_proxy but signs with udp_proxy's key.
    let mut spec = ProxySpec::new(SampleKey::Udp, Protocol::Tcp, app);
    spec.name = SampleKey::Tcp.proxy_name().to_owned();

    let result = run_proxy_to_completion(gateway.addr, &spec).await;
    assert!(result.is_err(), "proxy with wrong key was accepted");

    gateway.shutdown.cancel();
}

#[tokio::test]
async fn proxy_with_unknown_name_is_rejected() {
    let gateway = start_gateway();
    let app = spawn_tcp_echo().await;

    let mut spec = ProxySpec::new(SampleKey::Tcp, Protocol::Tcp, app);
    spec.name = "nobody".to_owned();

    let result = run_proxy_to_completion(gateway.addr, &spec).await;
    assert!(result.is_err(), "proxy with unknown name was accepted");

    gateway.shutdown.cancel();
}

#[tokio::test]
async fn config_request_for_a_taken_tcp_port_is_rejected() {
    let gateway = start_gateway();
    let app = spawn_tcp_echo().await;

    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut spec = ProxySpec::new(SampleKey::Tcp, Protocol::Tcp, app);
    spec.expose_port = taken.local_addr().unwrap().port();

    let result = run_proxy_to_completion(gateway.addr, &spec).await;
    assert!(
        result.is_err(),
        "config request for a taken port was accepted"
    );

    gateway.shutdown.cancel();
}

#[tokio::test]
async fn config_rejection_reason_reaches_the_proxy() {
    let gateway = start_gateway();
    let app = spawn_tcp_echo().await;

    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut spec = ProxySpec::new(SampleKey::Tcp, Protocol::Tcp, app);
    spec.expose_port = taken.local_addr().unwrap().port();

    let error = run_proxy_to_completion(gateway.addr, &spec)
        .await
        .expect_err("config request for a taken port was accepted");
    assert!(
        format!("{error:#}").contains("cannot expose"),
        "unexpected error: {error:#}"
    );

    gateway.shutdown.cancel();
}

#[tokio::test]
async fn shutdown_stops_gateway_and_proxy_cleanly() {
    let tunnel = Tunnel::start(Protocol::Tcp).await;
    // Leave a connection open while shutting down.
    let _open = connect_with_retry(tunnel.exposed).await;

    tunnel.stop().await;
}

/// An application that reads requests to their end, but never answers or
/// closes. Reports each time it has seen `b"request"`.
async fn spawn_silent_app() -> (SocketAddr, mpsc::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (seen, requests) = mpsc::channel(1);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let seen = seen.clone();
            tokio::spawn(async move {
                let mut request = Vec::new();
                let _ = stream.read_to_end(&mut request).await;
                if request == b"request" {
                    let _ = seen.send(()).await;
                }
                std::future::pending::<()>().await;
            });
        }
    });
    (addr, requests)
}

/// Send a request and close the sending direction. From then on, nothing is
/// written to the tunnel, so only watching the tunnel itself shows its end.
async fn half_closed_client(exposed: SocketAddr, requests: &mut mpsc::Receiver<()>) -> TcpStream {
    let mut client = connect_with_retry(exposed).await;
    client.write_all(b"request").await.unwrap();
    client.shutdown().await.unwrap();
    timeout(TIMEOUT, requests.recv())
        .await
        .expect("the application did not see the end of the request");
    client
}

#[tokio::test]
async fn shutdown_is_not_blocked_by_a_half_closed_connection() {
    let (app, mut requests) = spawn_silent_app().await;
    let tunnel = Tunnel::start_for(Protocol::Tcp, app).await;
    let _client = half_closed_client(tunnel.exposed, &mut requests).await;

    tunnel.stop().await;
}

#[tokio::test]
async fn proxy_with_a_half_closed_connection_notices_that_the_gateway_is_gone() {
    // BUG-22: the proxy did not exit, so its supervisor did not restart it.
    let (app, mut requests) = spawn_silent_app().await;
    let gateway = start_gateway();
    let spec = ProxySpec::new(SampleKey::Tcp, Protocol::Tcp, app);
    let proxy = spawn_proxy(gateway.addr, &spec, CancellationToken::new());
    let exposed = SocketAddr::from(([127, 0, 0, 1], spec.expose_port));
    let _client = half_closed_client(exposed, &mut requests).await;

    gateway.shutdown.cancel();
    let result = timeout(TIMEOUT, proxy)
        .await
        .expect("proxy still runs without a tunnel")
        .expect("proxy task panicked");
    assert!(result.is_err());
}

#[tokio::test]
async fn tcp_proxy_fails_when_the_gateway_goes_away() {
    proxy_fails_when_the_gateway_goes_away(Protocol::Tcp).await;
}

#[tokio::test]
async fn udp_proxy_fails_when_the_gateway_goes_away() {
    proxy_fails_when_the_gateway_goes_away(Protocol::Udp).await;
}

/// A supervisor (systemd, Docker) only restarts the proxy if it exits with
/// an error, so losing the tunnel must not look like a clean stop.
async fn proxy_fails_when_the_gateway_goes_away(protocol: Protocol) {
    let gateway = start_gateway();
    let (key, app) = match protocol {
        Protocol::Tcp => (SampleKey::Tcp, spawn_tcp_echo().await),
        Protocol::Udp => (SampleKey::Udp, spawn_udp_echo().await),
    };
    let spec = ProxySpec::new(key, protocol, app);
    let proxy = spawn_proxy(gateway.addr, &spec, CancellationToken::new());
    let exposed = SocketAddr::from(([127, 0, 0, 1], spec.expose_port));
    match protocol {
        Protocol::Tcp => drop(connect_with_retry(exposed).await),
        Protocol::Udp => drop(udp_roundtrip(exposed, b"up?").await.unwrap()),
    }

    gateway.shutdown.cancel();
    let result = tokio::time::timeout(TIMEOUT, proxy)
        .await
        .expect("proxy did not notice that the gateway is gone")
        .expect("proxy task panicked");
    assert!(
        result.is_err(),
        "proxy reported success after losing the tunnel"
    );
}

#[tokio::test]
async fn udp_oversized_datagram_does_not_break_the_tunnel() {
    let tunnel = Tunnel::start(Protocol::Udp).await;
    let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();

    // Larger than any QUIC datagram (BUG-7): dropped, but nothing else breaks.
    client
        .send_to(&vec![0u8; 8000], tunnel.exposed)
        .await
        .unwrap();
    let answer = udp_roundtrip_from(&client, tunnel.exposed, b"still there?")
        .await
        .unwrap();
    assert_eq!(answer, b"still there?");

    tunnel.stop().await;
}

#[tokio::test]
async fn config_request_for_a_taken_udp_port_is_rejected_with_reason() {
    let gateway = start_gateway();
    let app = spawn_udp_echo().await;

    let taken = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let mut spec = ProxySpec::new(SampleKey::Udp, Protocol::Udp, app);
    spec.expose_port = taken.local_addr().unwrap().port();

    let error = run_proxy_to_completion(gateway.addr, &spec)
        .await
        .expect_err("config request for a taken UDP port was accepted");
    assert!(
        format!("{error:#}").contains("cannot expose"),
        "unexpected error: {error:#}"
    );

    gateway.shutdown.cancel();
}

#[tokio::test]
async fn silent_peer_is_disconnected_after_the_handshake_timeout() {
    let gateway = start_gateway_with(std::time::Duration::from_millis(300));
    let (_endpoint, connection) = silent_connection(gateway.addr).await;

    let reason = tokio::time::timeout(TIMEOUT, connection.closed())
        .await
        .expect("gateway kept a silent connection open");
    assert!(
        matches!(reason, quinn::ConnectionError::ApplicationClosed(_)),
        "unexpected close reason: {reason}"
    );

    gateway.shutdown.cancel();
}

#[tokio::test]
async fn shutdown_is_not_blocked_by_a_pending_handshake() {
    let gateway = start_gateway();
    let (_endpoint, _connection) = silent_connection(gateway.addr).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    gateway.shutdown.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(3), gateway.handle)
        .await
        .expect("gateway shutdown waited for the handshake")
        .expect("gateway task panicked")
        .expect("gateway returned an error");
}

#[tokio::test]
async fn proxy_shutdown_is_not_blocked_while_connecting() {
    // A UDP socket that never answers: the proxy waits for the QUIC
    // handshake, which only times out after 30 s. SIGINT/SIGTERM in that
    // phase used to be ignored until then (BUG-17).
    let silent_gateway = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let app: SocketAddr = "127.0.0.1:9".parse().unwrap();
    let spec = ProxySpec::new(SampleKey::Tcp, Protocol::Tcp, app);
    let shutdown = CancellationToken::new();
    let proxy = spawn_proxy(
        silent_gateway.local_addr().unwrap(),
        &spec,
        shutdown.clone(),
    );
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    shutdown.cancel();
    tokio::time::timeout(std::time::Duration::from_secs(3), proxy)
        .await
        .expect("proxy shutdown waited for the connection attempt")
        .expect("proxy task panicked")
        .expect("proxy returned an error");
}

#[tokio::test]
async fn tcp_more_than_100_simultaneous_connections() {
    // quinn's default limit of 100 concurrent streams used to stall the
    // 101st client (PERF-1).
    let tunnel = Tunnel::start(Protocol::Tcp).await;

    let mut open = Vec::new();
    for _ in 0..150 {
        open.push(connect_with_retry(tunnel.exposed).await);
    }
    // All are connected end to end: the last one gets an echo.
    let answer = tcp_roundtrip(tunnel.exposed, b"number 151").await;
    assert_eq!(answer, b"number 151");
    let mut last = open.pop().unwrap();
    let mut buf = [0u8; 4];
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    last.write_all(b"150?").await.unwrap();
    tokio::time::timeout(TIMEOUT, last.read_exact(&mut buf))
        .await
        .expect("150th connection got no echo")
        .unwrap();
    assert_eq!(&buf, b"150?");

    drop(open);
    tunnel.stop().await;
}

/// The first byte with which a client asks [`spawn_flooding_app`] for data.
const FLOOD_REQUEST: u8 = b'F';

/// An application that echoes what it receives, except to a client that sends
/// [`FLOOD_REQUEST`]. This one gets data until it stops taking any, which is
/// reported through the channel.
async fn spawn_flooding_app() -> (SocketAddr, mpsc::Receiver<()>) {
    const STALLED_AFTER: Duration = Duration::from_millis(500);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stalled, on_stalled) = mpsc::channel(1);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let stalled = stalled.clone();
            tokio::spawn(async move {
                let Ok(first) = stream.read_u8().await else {
                    return;
                };
                if first == FLOOD_REQUEST {
                    let data = [0u8; 64 * 1024];
                    while let Ok(written) = timeout(STALLED_AFTER, stream.write(&data)).await {
                        written.expect("the connection of the flooded client broke");
                    }
                    stalled.send(()).await.unwrap();
                    // Keep the connection open until the client leaves.
                    let _ = stream.read_u8().await;
                } else {
                    let (mut read, mut write) = stream.split();
                    let _ = write.write_u8(first).await;
                    let _ = tokio::io::copy(&mut read, &mut write).await;
                }
            });
        }
    });
    (addr, on_stalled)
}

#[tokio::test]
async fn tcp_client_that_stops_reading_does_not_block_others() {
    let (app, mut stalled) = spawn_flooding_app().await;
    let tunnel = Tunnel::start_for(Protocol::Tcp, app).await;

    let mut not_reading = connect_with_retry(tunnel.exposed).await;
    not_reading.write_u8(FLOOD_REQUEST).await.unwrap();
    timeout(TIMEOUT, stalled.recv())
        .await
        .expect("the tunnel buffers data without limit")
        .unwrap();

    let answer = tcp_roundtrip(tunnel.exposed, b"still served").await;
    assert_eq!(answer, b"still served");

    drop(not_reading);
    tunnel.stop().await;
}

#[tokio::test]
async fn proxy_refuses_a_gateway_with_another_key() {
    // SEC-2: whoever answers at the gateway's address must hold its key.
    let gateway = start_gateway();
    let app = spawn_tcp_echo().await;
    let mut spec = ProxySpec::new(SampleKey::Tcp, Protocol::Tcp, app);
    spec.gateway_key = SampleKey::Udp.signing_key().verifying_key();

    let error = run_proxy_to_completion(gateway.addr, &spec)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("does not match gateway_pubkey"),
        "unexpected error: {error:#}"
    );
    // The proxy gave up before asking for the port.
    assert!(
        TcpStream::connect(("127.0.0.1", spec.expose_port))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn proxy_may_only_expose_its_allowed_ports() {
    let app = spawn_tcp_echo().await;
    let mut spec = ProxySpec::new(SampleKey::Tcp, Protocol::Tcp, app);
    let allowed = [("tcp_proxy".to_owned(), vec![spec.expose_port])].into();
    let gateway = run_gateway(bind_gateway().with_allowed_ports(allowed).unwrap());

    let _proxy = spawn_proxy(gateway.addr, &spec, gateway.shutdown.clone());
    let exposed = SocketAddr::from(([127, 0, 0, 1], spec.expose_port));
    assert_eq!(tcp_roundtrip(exposed, b"allowed").await, b"allowed");

    spec.expose_port = free_port(Protocol::Tcp);
    let error = run_proxy_to_completion(gateway.addr, &spec)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("not in allowed_ports"),
        "unexpected error: {error:#}"
    );

    // A proxy without an entry is not limited.
    let other = ProxySpec::new(SampleKey::Udp, Protocol::Tcp, app);
    let _other = spawn_proxy(gateway.addr, &other, gateway.shutdown.clone());
    let exposed = SocketAddr::from(([127, 0, 0, 1], other.expose_port));
    assert_eq!(tcp_roundtrip(exposed, b"unlimited").await, b"unlimited");

    gateway.shutdown.cancel();
}

#[tokio::test]
async fn allowed_ports_for_an_unknown_proxy_are_an_error() {
    let typo = [("tcp_proxi".to_owned(), vec![80])].into();
    assert!(bind_gateway().with_allowed_ports(typo).is_err());
}

#[tokio::test]
async fn pending_handshakes_are_limited() {
    // SEC-4: connections that never log in must not pile up.
    let gateway = run_gateway(bind_gateway().with_max_pending_handshakes(1));
    let app = spawn_tcp_echo().await;
    let spec = ProxySpec::new(SampleKey::Tcp, Protocol::Tcp, app);

    let (_endpoint, silent) = silent_connection(gateway.addr).await;
    let error = run_proxy_to_completion(gateway.addr, &spec)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("refused"),
        "unexpected error: {error:#}"
    );

    // Logged-in proxies do not count: two of them fit once the silent
    // connection is gone.
    silent.close(0u32.into(), b"");
    for key in [SampleKey::Tcp, SampleKey::Udp] {
        let spec = ProxySpec::new(key, Protocol::Tcp, app);
        let exposed = SocketAddr::from(([127, 0, 0, 1], spec.expose_port));
        timeout(TIMEOUT, async {
            // The gateway may need a moment to notice the closed connection.
            while TcpStream::connect(exposed).await.is_err() {
                let proxy = spawn_proxy(gateway.addr, &spec, gateway.shutdown.clone());
                tokio::time::sleep(Duration::from_millis(100)).await;
                drop(proxy);
            }
        })
        .await
        .expect("a proxy could not log in after the silent connection was gone");
    }

    gateway.shutdown.cancel();
}
