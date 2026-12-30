# Architecture Decisions

## Overview

The project’s architecture is based on a small number of deliberate decisions that focus on ensuring a secure and transparent service exposure of a private service through the use of the proxy and gateway.

## Decision 1: split gateway and proxy responsibilities

The system is divided into `srp_gateway` and `srp_proxy`.

This separation is necessary because:

- the public relay must be reachable from the internet
- the private proxy must connect out from the private network
- responsibilities are easier to reason about when split
- by separating these two, a 'trust boundary' is established, ensuring that no unnecessary information from the private service or proxy is exposed to the gateway or external client

## Decision 2: use QUIC as the tunnel transport

The connection between the public and private sides is based on QUIC. This gives the system a modern encrypted transport with support for reliable long-lived connections.

## Decision 3: keep the relay transparent

The relay does not rewrite application traffic or enforce application-specific logic. It forwards traffic as-is. This is a strong design choice because it makes the system compatible with many service types.

## Decision 4: keep configuration explicit

The project uses TOML configuration files to define addresses, ports, and protocol behavior. Each proxy tells the gateway what to expose, so the gateway only has to know the public keys of the proxies and, optionally, what each of them may expose. This reduces hidden behavior and keeps the setup understandable.

## Decision 5: use Rust

The implementation is in Rust because the project is a networking-heavy, concurrency-sensitive system. Rust provides good performance and memory safety for this kind of relay work.

## Decision 6: support both TCP and UDP

The system is not limited to HTTP-style traffic. It supports both stream-based and datagram-based services, which fits the self-hosting use case.

## Decision 7: bind the proxy's signature to the TLS session

**Context:** the proxy authenticates by signing a nonce from the gateway. When this was decided, the proxy did not verify the gateway's certificate. A man in the middle could relay the nonce and the signature between the proxy and the real gateway and take over the session.

**Decision:** the proxy signs `context ‖ nonce ‖ channel binding`. Both sides derive the channel binding from their own TLS session with the TLS exporter (label `EXPORTER-srp-proxy-authentication-v1`).

**Consequences:** a relayed signature is invalid, without any extra configuration. Gateway and proxy of different protocol versions are incompatible. The signature alone does not let the proxy recognise a fake gateway; decision 10 adds that.

## Decision 8: no reconnect loop in the proxy, rely on the supervisor

**Context:** the proxy must recover from network interruptions (chapter 1). A reconnect loop inside the proxy would duplicate what systemd and Docker already do well (backoff, logging, restart limits).

**Decision:** for v1 the proxy exits with an error status when the tunnel is lost, and the deployment guides configure a restart policy (`Restart=on-failure`, `restart: unless-stopped`).

**Consequences:** simple, predictable behaviour and one place to configure restarts. A short downtime (restart delay plus handshake) after each interruption. A built-in reconnect can be added later without changing the protocol.

## Decision 9: bind the exposed port before confirming the config request

**Context:** the gateway used to check whether a port is free and bind it later. That check was racy and incomplete (TCP only, 127.0.0.1 only).

**Decision:** the gateway binds the requested TCP or UDP port first and only then confirms the request. If binding fails, the proxy receives the reason.

**Consequences:** the answer is always right, and errors such as "address already in use" reach the operator of the proxy.

## Decision 10: the proxy trusts one gateway key

**Context:** the proxy accepted any gateway certificate, so whoever could redirect its traffic could pose as the gateway and reach the application (SEC-2). Certificates from a public authority would need a domain name and renewal, and the proxy would have to trust every authority.

**Decision:** the gateway has a permanent Ed25519 key pair. The proxy config contains the path of the gateway's public key, and the proxy accepts only a gateway that proves it holds the private key. Both settings are required; there is no insecure mode. The gateway still creates a self-signed certificate on every start, but only as a container for the key.

**Consequences:** gateway and proxies authenticate each other with the same kind of key, created by the same command. The operator must copy the gateway's public key to every proxy, and replacing the gateway's key means updating every proxy.

## Decision 11: users are not authenticated by SRP

**Context:** the project proposal asks for services that are either public or restricted to authenticated users, for example through a VPN. That needs a client application on every user's device, or a login at the gateway.

**Decision:** SRP authenticates gateway and proxies, but not the users of a service. A client application is out of scope for v1 (chapter 1), and a login at the gateway would contradict decision 3, because the gateway would have to understand the application's protocol.

**Consequences:** every exposed port is public. A service that must be restricted needs its own login, or a tool such as an authenticating web server next to it. Decision 16 adds a way to restrict access with a VPN.

## Decision 12: route by TLS server name on shared ports

**Context:** every proxy needed a public port of its own, but browsers expect every HTTPS service on port 443 (#45). A web server behind a single proxy can distribute the requests, but only if all services are in the same network. The gateway must stay transparent (decision 3) and must not hold certificates.

**Decision:** a proxy can register `server_names` for a TCP port. Proxies that do so share the port, and the gateway chooses between them by the server name (SNI) in the client's TLS `ClientHello`. It parses the message with `rustls`, which is already part of the gateway, instead of a parser of our own, because this is untrusted input on a public port. It forwards the message unchanged. Names are configured explicitly (decision 4), and the gateway can limit them per proxy with `allowed_server_names`.

**Consequences:**

- TLS stays end-to-end. The gateway learns the name of the requested service, which anyone on the network path can read as well.
- Ports without `server_names` work as before, and their traffic remains unread.
- Only TLS over TCP can be shared. We decided against routing plain HTTP by its `Host` header, since that would be application-layer logic.
- The message to the gateway has a new optional field. A proxy without `server_names` works with a gateway of version 1.0 and vice versa. A gateway of version 1.0 ignores the field, so it has to be updated first.

## Decision 13: no fallback for Encrypted Client Hello

**Context:** with Encrypted Client Hello (ECH, RFC 9849), a client encrypts the server name, and the gateway sees only a public name. As a fallback, the gateway could ask every proxy whether it is responsible for a client and remember the answer ("responsibility-based routing", #47).

**Decision:** we do not build this fallback, and document how operators deal with ECH instead ([user guide](../user/sni-routing.md#encrypted-client-hello-ech)). ECH is under their control: clients use it only for domains whose owner has published an ECH key, normally in DNS. Operators can leave it off, or give each proxy its own public name and route by that.

**Consequences:** no additional protocol between gateway and proxies. The fallback would also have had disadvantages: the proxy cannot decrypt the name either, so it would have to try the connection with its application. Each new client would be shown to every proxy, against the trust boundary (decision 1), and would wait for the answers. An operator who enables ECH with one public name for services behind different proxies cannot use SNI routing for them.

## Decision 14: report traffic as syslog events, leave detection to other tools

**Context:** operators want to see who uses an exposed service and to connect an intrusion detection or prevention system (#21). Such a system could be built into the gateway, attached to a metrics interface (Prometheus), or be fed with logs.

**Decision:** gateway and proxy send events in the syslog format (RFC 5424, UDP or TCP) with `key=value` pairs. SRP reports, but it does not analyse or block. One event describes a finished flow, instead of one for its start and one for its end; a summary per tunnel covers flows that are still open. Each kind of event has its own limit per minute. TLS for syslog is not built in.

**Consequences:**

- Existing tools (rsyslog, fail2ban, SIEM systems) can be used without an adapter, and the gateway stays lightweight and transparent (decision 3).
- Flows are numbered per tunnel with ids that QUIC and the UDP framing already have, so the wire protocol did not change.
- Very long connections appear in detail only when they end.
- Events are unencrypted. For a remote syslog server, a local rsyslog has to forward them over TLS (SEC-11 in chapter 11).
- Events can be lost if the syslog server is down for long. They are for monitoring, not an audit trail.
- Counting the bytes had no measurable effect on throughput or round trip (`testing/benchmark.py`, 29 December 2026, 4 cores: medians of two runs 2.64 and 2.59 Gbit/s before, 2.53 and 2.62 after; round trip 130 and 127 µs before, 123 and 130 µs after). This was measured without a `[syslog]` section.

## Decision 15: split UDP datagrams that do not fit into a QUIC packet

**Context:** SRP sends each UDP datagram in a QUIC datagram, which must fit into one packet and cannot be split by QUIC (RFC 9221). On a normal internet path, that leaves 1,406 bytes:

| | Bytes |
|---|---|
| Ethernet and most internet paths | 1,500 |
| IP and UDP headers, for IPv6 (IPv4 needs 20 less) | − 48 |
| Largest QUIC packet, found by path MTU discovery | = 1,452 |
| QUIC header (1), connection id (8), packet number (4), authentication tag (16) | − 29 |
| QUIC datagram header (upper bound assumed by `quinn`) | − 9 |
| Client id of SRP | − 8 |
| **Largest UDP payload** | **= 1,406** |

The limit is lower on narrow paths (1,311 bytes at an MTU of 1,400). It also falls to 1,154 bytes for a minute or more when `quinn` takes packet loss for a narrower path, which we saw under full load without any real narrowing. Larger datagrams were dropped (BUG-7). A full WireGuard packet has 1,452 bytes by default, so a VPN connected, but transfers hung.

**Alternatives:**

- *Larger QUIC packets:* `quinn` could try up to 1,472 bytes over IPv4. That gains 20 bytes, and 46 are missing. More is only possible in networks with jumbo frames, not on the internet.
- *QUIC streams for large datagrams:* streams repeat lost data and keep the order. WireGuard and most other UDP protocols do that themselves where they need it, and doing it twice adds delay.
- *A smaller MTU in WireGuard:* solves it for WireGuard only, must be set by every user, and still fails whenever the limit falls.

**Decision:** SRP splits such datagrams into fragments, each in its own QUIC datagram, and the other side puts them together (`shared::fragmentation`). Datagrams that fit are sent as before.

**Consequences:** UDP datagrams of every size (up to 65,507 bytes) work, and a falling limit costs speed instead of the connection. A split datagram needs two or more packets and is lost if one of them is lost. In our measurement, a VPN reached 689 Mbit/s with WireGuard's default MTU and 854 Mbit/s with an MTU that avoids splitting ([guide](../user/wireguard.md#packet-size-mtu)). Versions before 1.2 do not understand fragments, so gateway and proxy must be updated together.

## Decision 16: VPN access with a standard WireGuard server next to the proxy

**Context:** the project proposal asks for services that only authenticated users can reach, for example through a VPN, and lists a VPN client for users as an optional feature. Decision 11 left this open. The gateway must not be able to read the traffic (decision 1).

**Alternatives:**

- *WireGuard inside `srp_proxy`:* one program and one config file, but SRP would contain a second security protocol, need the right to create network interfaces, and manage users.
- *WireGuard on the gateway:* simple, but the gateway would decrypt all traffic.

**Decision:** SRP does not contain a VPN. A standard WireGuard server runs on the proxy host as the application of a UDP proxy, and users use the standard WireGuard apps. SRP provides the [guide](../user/wireguard.md), an optional Ansible role and an automatic test of the whole path.

**Consequences:** no new code in gateway or proxy, and the cryptography is WireGuard's. The gateway only sees encrypted packets, with the addresses of the devices, sizes and times. Users are managed in WireGuard's config, by their keys, not in SRP. The traffic between gateway and proxy is encrypted twice, which costs CPU time.

## Decision 17: one thread in the proxy, and other results of the performance work

**Context:** SRP was slower than rathole and frp (#35, [benchmark](../benchmark.md)). In a CPU profile of version 1.1.0, encryption took less than 10 % of the time. The largest entries were kernel functions for waking up and switching threads: each packet was handed over between the threads of the async runtime. We tried the following ideas one at a time, on a virtual machine with 4 cores. Security and reliability come before performance (chapter 1), so a gain alone was not enough.

**Decision:** we keep what helps without a cost for the other quality goals.

| Adopted | Effect |
|---|---|
| The proxy runs on a single thread. It has only one tunnel, whose packets QUIC processes one after the other anyway. | Downloads + 34 %, with 30 % less CPU time per byte. No loss for uploads, 8 connections at once, or 3 proxies at one gateway. |
| Release builds are optimised across crates (`lto = "fat"`, `codegen-units = 1`). | Downloads + 9 %, uploads + 7 %, programs about 25 % smaller. `lto = "thin"` gave about half the total gain for downloads. |
| TCP data is copied in chunks of 32 KiB instead of 8 KiB. | Downloads + 11 %, uploads unchanged. |

Together, downloads rose from 2.38 to 4.26 Gbit/s and uploads from 2.30 to 2.52 Gbit/s, and CPU time per downloaded byte fell by almost half (medians of 6 alternating runs). In all measurements, single runs differed by 10 to 20 %. On a laptop, downloads now match frp, but uploads did not get faster ([benchmark](../benchmark.md)).

| Not adopted | Result | Reason |
|---|---|---|
| A single thread in the gateway, too | One upload + 48 %, but 3 tunnels at once − 29 % | The gateway serves many proxies, and one busy tunnel would slow down the others. |
| Larger QUIC windows (8 MB per stream) | At a simulated round trip of 50 ms, 0.33 instead of 0.18 Gbit/s for one connection | Four times the memory for each client that does not read (SEC-12). Most home connections are slower than that. |
| BBR congestion control | With larger windows, 0.66 instead of 0.33 Gbit/s at 50 ms; no gain without delay | `quinn` marks its implementation as experimental. |
| Passing on QUIC's data without copying it | Not faster than 32 KiB chunks | More code |
| AES-128 instead of AES-256, ChaCha20 | No difference; ChaCha20 23 % slower | |
| Fewer acknowledgements, larger UDP socket buffers | No gain | |
| Larger QUIC packets (9,000 and 65,000 bytes) | 16 to 22 % slower, and possible only in special networks | |

**Consequences:**

- Code in the proxy must not block its thread (chapter 8.4). A proxy cannot use more than one CPU core; several proxies, one per exposed port, still use several.
- A release build takes 2:00 instead of 1:30 minutes on 4 cores.
- The remaining gap has structural causes. rathole and frp use TCP, for which the kernel handles acknowledgements and passes on up to 64 KB at a time. QUIC does this work in the program, for packets of about 1,450 bytes ([study](https://arxiv.org/abs/2310.09423)). We keep QUIC (decision 2): without it, SRP would need its own multiplexing and encryption for TCP and UDP.

## Decision 18: limit TCP connections per client address

**Context:** QUIC lets the gateway receive up to 1.25 MB per client connection before the client has taken the data. If the client does not read, the gateway keeps it. With 100 such downloads, the gateway used about 300 MB instead of 10 MB, and a tunnel allows 4,096 connections. A single client could therefore exhaust the memory of a small server and stop all tunnels (SEC-12).

**Alternatives:**

- *A limit for the data of a whole tunnel:* bounds the memory, but clients that do not read would use up the shared limit and block all others.
- *Smaller windows:* less memory per client, but every connection becomes slower over long distances (PERF-1).
- *Ending connections that make no progress:* also ends downloads that a user has paused, and an attacker avoids it by reading very slowly.

**Decision:** a client address may have at most 128 TCP connections open at the same time, counted over all tunnels. The operator can change the limit or turn it off (`max_connections_per_client`). Connections from the gateway host itself are exempt, because a local web server may forward many clients.

**Consequences:**

- One address can occupy about 350 MB at most: 400 downloads that nobody reads took 349 MB instead of 703 MB. An attacker with many addresses is not stopped (SEC-12 in chapter 11).
- Operators whose clients share one address, for example behind a CDN, have to raise the limit. A warning in the log points to it.
- The gateway still does not look at the traffic (decision 3); it only counts connections.
