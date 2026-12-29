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

**Consequences:** every exposed port is public. A service that must be restricted needs its own login, or a tool such as an authenticating web server next to it. The proposal's requirement is met only for proxies.

## Decision 12: report traffic as syslog events, leave detection to other tools

**Context:** operators want to see who uses an exposed service and to connect an intrusion detection or prevention system (#21). Such a system could be built into the gateway, attached to a metrics interface (Prometheus), or be fed with logs.

**Decision:** gateway and proxy send events in the syslog format (RFC 5424, UDP or TCP) with `key=value` pairs. SRP reports, but it does not analyse or block. One event describes a finished flow, instead of one for its start and one for its end; a summary per tunnel covers flows that are still open. Each kind of event has its own limit per minute. TLS for syslog is not built in.

**Consequences:**

- Existing tools (rsyslog, fail2ban, SIEM systems) can be used without an adapter, and the gateway stays lightweight and transparent (decision 3).
- Flows are numbered per tunnel with ids that QUIC and the UDP framing already have, so the wire protocol did not change.
- Very long connections appear in detail only when they end.
- Events are unencrypted. For a remote syslog server, a local rsyslog has to forward them over TLS (SEC-10 in chapter 11).
- Events can be lost if the syslog server is down for long. They are for monitoring, not an audit trail.
- Counting the bytes had no measurable effect on throughput or round trip (`testing/benchmark.py`, 29 December 2026, 4 cores: medians of two runs 2.64 and 2.59 Gbit/s before, 2.53 and 2.62 after; round trip 130 and 127 µs before, 123 and 130 µs after). This was measured without a `[syslog]` section.
