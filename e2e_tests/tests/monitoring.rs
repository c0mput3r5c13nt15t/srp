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

//! Monitoring: which events gateway and proxy send to a syslog server (#21).

use e2e_tests::*;
use shared::{protocol::Protocol, syslog::Syslog};
use std::time::Duration;
use tokio::{io::AsyncWriteExt, net::TcpListener};

/// The value of `key` in an event's `key=value` pairs.
fn field<'a>(event: &'a str, key: &str) -> &'a str {
    event
        .split(' ')
        .find_map(|pair| pair.strip_prefix(key)?.strip_prefix('='))
        .unwrap_or_else(|| panic!("no {key} in {event:?}"))
}

#[tokio::test]
async fn tcp_connection_is_reported_by_both_sides() {
    let (at_gateway, at_proxy) = (SyslogServer::start().await, SyslogServer::start().await);
    let (gateway_syslog, _g) = at_gateway.connect("");
    let (proxy_syslog, _p) = at_proxy.connect("");
    let app = spawn_tcp_echo().await;
    let tunnel = Tunnel::start_monitored(Protocol::Tcp, app, gateway_syslog, proxy_syslog).await;

    let mut client = connect_with_retry(tunnel.exposed).await;
    let client_addr = client.local_addr().unwrap().to_string();
    client.write_all(b"12345").await.unwrap();
    client.shutdown().await.unwrap();
    let mut answer = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut client, &mut answer)
        .await
        .unwrap();
    assert_eq!(answer, b"12345");

    let by_gateway = at_gateway
        .next("FLOW", &format!("client={client_addr} "))
        .await;
    assert_eq!(field(&by_gateway, "proxy"), "\"tcp_proxy\"");
    assert_eq!(field(&by_gateway, "protocol"), "tcp");
    assert_eq!(field(&by_gateway, "exposed"), tunnel.exposed.to_string());
    assert_eq!(field(&by_gateway, "bytes_in"), "5");
    assert_eq!(field(&by_gateway, "bytes_out"), "5");
    assert_eq!(field(&by_gateway, "result"), "closed");

    // The same flow has the same number on both sides.
    let number = format!(" flow={} ", field(&by_gateway, "flow"));
    let by_proxy = at_proxy.next("FLOW", &number).await;
    assert_eq!(field(&by_proxy, "app"), app.to_string());
    assert_eq!(field(&by_proxy, "bytes_in"), "5");
    assert_eq!(field(&by_proxy, "bytes_out"), "5");
    assert_eq!(field(&by_proxy, "result"), "closed");
    // Trust boundary: each side only reports what it knows.
    assert!(!by_proxy.contains("client="), "{by_proxy}");
    assert!(!by_gateway.contains("app="), "{by_gateway}");

    tunnel.stop().await;
}

#[tokio::test]
async fn udp_session_and_tunnel_are_reported_on_shutdown() {
    let (at_gateway, at_proxy) = (SyslogServer::start().await, SyslogServer::start().await);
    let (gateway_syslog, gateway_task) = at_gateway.connect("");
    let (proxy_syslog, proxy_task) = at_proxy.connect("");
    let app = spawn_udp_echo().await;
    let tunnel = Tunnel::start_monitored(Protocol::Udp, app, gateway_syslog, proxy_syslog).await;
    // `start` has sent "ready?" from one client, possibly more than once.
    tunnel.stop().await;
    gateway_task.finish().await;
    proxy_task.finish().await;

    for server in [at_gateway, at_proxy] {
        let up = server.next("TUNNEL_UP", "").await;
        assert_eq!(field(&up, "protocol"), "udp");

        let flow = server.next("FLOW", "").await;
        assert_eq!(field(&flow, "flow"), "1");
        assert_eq!(field(&flow, "result"), "tunnel_closed");
        let bytes_in: usize = field(&flow, "bytes_in").parse().unwrap();
        assert!(bytes_in > 0 && bytes_in.is_multiple_of(b"ready?".len()));

        let down = server.next("TUNNEL_DOWN", "").await;
        assert_eq!(field(&down, "flows"), "1");
        assert_eq!(field(&down, "bytes_in"), bytes_in.to_string());
    }
}

#[tokio::test]
async fn failed_logins_are_reported_with_the_address() {
    let at_gateway = SyslogServer::start().await;
    let (syslog, _task) = at_gateway.connect("");
    let gateway = run_gateway(
        bind_gateway()
            .with_syslog(syslog)
            .with_handshake_timeout(Duration::from_millis(500)),
    );
    let at_proxy = SyslogServer::start().await;
    let (proxy_syslog, _p) = at_proxy.connect("");
    let app = spawn_tcp_echo().await;

    // Wrong key, with a name that tries to forge a field.
    let mut spec = ProxySpec::new(SampleKey::Udp, Protocol::Tcp, app);
    spec.name = "x\" peer=192.0.2.9:1".to_owned();
    spec.syslog = proxy_syslog;
    assert!(run_proxy_to_completion(gateway.addr, &spec).await.is_err());
    let event = at_gateway.next("HANDSHAKE_FAILED", "").await;
    assert!(event.starts_with("peer=127.0.0.1:"), "{event}");
    assert_eq!(field(&event, "reason"), "bad_credentials");
    assert!(
        event.ends_with("proxy=\"x? peer=192.0.2.9:1\""),
        "forged field: {event}"
    );
    let event = at_proxy.next("TUNNEL_FAILED", "").await;
    assert!(
        event.contains("authentication to gateway failed"),
        "{event}"
    );

    // Right key, but the port is taken.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut spec = ProxySpec::new(SampleKey::Tcp, Protocol::Tcp, app);
    spec.expose_port = taken.local_addr().unwrap().port();
    assert!(run_proxy_to_completion(gateway.addr, &spec).await.is_err());
    let event = at_gateway.next("HANDSHAKE_FAILED", "").await;
    assert_eq!(field(&event, "reason"), "exposure_rejected");
    assert_eq!(field(&event, "proxy"), "\"tcp_proxy\"");

    // Never logs in.
    let _silent = silent_connection(gateway.addr).await;
    let event = at_gateway.next("HANDSHAKE_FAILED", "").await;
    assert_eq!(field(&event, "reason"), "timeout");

    gateway.shutdown.cancel();
}

#[tokio::test]
async fn unreachable_application_is_reported_by_the_proxy() {
    let at_proxy = SyslogServer::start().await;
    let (syslog, _task) = at_proxy.connect("");
    let nobody = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let tunnel = Tunnel::start_monitored(Protocol::Tcp, nobody, Syslog::default(), syslog).await;

    let event = at_proxy.next("FLOW", "").await;
    assert_eq!(field(&event, "result"), "app_unreachable");

    tunnel.stop().await;
}

#[tokio::test]
async fn summary_covers_open_connections_and_replaces_flow_events() {
    let at_gateway = SyslogServer::start().await;
    let (syslog, _task) = at_gateway.connect("flows = false\nsummary_interval = 1");
    let app = spawn_tcp_echo().await;
    let tunnel = Tunnel::start_monitored(Protocol::Tcp, app, syslog, Syslog::default()).await;

    // Stays open: only a summary can show its traffic.
    let mut client = connect_with_retry(tunnel.exposed).await;
    client.write_all(b"1234567").await.unwrap();

    let summary = at_gateway.next("SUMMARY", "bytes_in=7 ").await;
    assert_eq!(field(&summary, "active"), "1");
    assert_eq!(field(&summary, "interval_s"), "1");

    // Without traffic, there is nothing to report.
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let events = at_gateway.received();
    assert!(events.len() <= 1, "events without traffic: {events:?}");

    drop(client);
    tunnel.stop().await;
}

#[tokio::test]
async fn tunnel_works_while_the_syslog_server_hangs() {
    // Accepts connections (in the kernel), but never reads.
    let hanging = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let options = "transport = \"tcp\"";
    let (gateway_syslog, _g) = connect_syslog(hanging.local_addr().unwrap(), options);
    // Refuses connections.
    let gone = std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap();
    let (proxy_syslog, _p) = connect_syslog(gone, options);

    let app = spawn_tcp_echo().await;
    let tunnel = Tunnel::start_monitored(Protocol::Tcp, app, gateway_syslog, proxy_syslog).await;
    for _ in 0..50 {
        assert_eq!(
            tcp_roundtrip(tunnel.exposed, b"still works").await,
            b"still works"
        );
    }
    tunnel.stop().await;
}
