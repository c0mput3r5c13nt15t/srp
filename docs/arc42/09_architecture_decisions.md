# Architecture Decisions

## Overview

The project’s architecture is based on a small number of deliberate decisions that focus on ensuring a secure and tansparent service exposure of a private service through the use of the proxy and gateway.

## Decision 1: split gateway and proxy responsibilities

The system is divided into `srp_gateway` and `srp_proxy`.

This separation is neccessary because:

- the public relay must be reachable from the internet
- the private proxy must connect out from the private network
- responsibilities are easier to reason about when split
- by separating these two, a 'trust boundary' is established, ensuring that no unneccessary information from the private service or proxy is exposed to the gateway or external client

## Decision 2: use QUIC as the tunnel transport

The connection between the public and private sides is based on QUIC. This gives the system a modern encrypted transport with support for reliable long-lived connections.

## Decision 3: keep the relay transparent

The relay does not rewrite application traffic or enforce application-specific logic. It forwards traffic as-is. This is a strong design choice because it makes the system compatible with many service types.

## Decision 4: keep configuration explicit

The project uses TOML configuration files to define addresses, ports, and protocol behavior. The proxy configures the gateway, so any additional configuration of the gateway is not neccessary. This reduces hidden behavior and keeps the setup understandable.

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

**Consequences:** every exposed port is public. A service that must be restricted needs its own login, or a tool such as an authenticating web server next to it. Decision 13 adds a way to restrict access with a VPN.

## Decision 12: split UDP datagrams that do not fit into a QUIC packet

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

## Decision 13: VPN access with a standard WireGuard server next to the proxy

**Context:** the project proposal asks for services that only authenticated users can reach, for example through a VPN, and lists a VPN client for users as an optional feature. Decision 11 left this open. The gateway must not be able to read the traffic (decision 1).

**Alternatives:**

- *WireGuard inside `srp_proxy`:* one program and one config file, but SRP would contain a second security protocol, need the right to create network interfaces, and manage users.
- *WireGuard on the gateway:* simple, but the gateway would decrypt all traffic.

**Decision:** SRP does not contain a VPN. A standard WireGuard server runs on the proxy host as the application of a UDP proxy, and users use the standard WireGuard apps. SRP provides the [guide](../user/wireguard.md), an optional Ansible role and an automatic test of the whole path.

**Consequences:** no new code in gateway or proxy, and the cryptography is WireGuard's. The gateway only sees encrypted packets, with the addresses of the devices, sizes and times. Users are managed in WireGuard's config, by their keys, not in SRP. The traffic between gateway and proxy is encrypted twice, which costs CPU time.
