# Building Block View

## Level 1: Whitebox Overall System

```mermaid
flowchart LR
    client([Client]) -- TCP/UDP --> gw
    subgraph public["Public server (VPS)"]
        gw[srp_gateway]
    end
    subgraph private["Private network"]
        px[srp_proxy] -- TCP/UDP --> app([Application])
    end
    gw <== "QUIC tunnel<br/>(control streams, TCP streams, UDP datagrams)" ==> px
    shared[[shared]] -.used by.- gw
    shared -.used by.- px
```

**Motivation:** splitting the system into a public and a private part creates the trust boundary from decision 1 (chapter 9). Code that both sides need, above all the wire protocol, lives in one library, so the two sides cannot drift apart.

| Building block | Responsibility |
|---|---|
| `srp_gateway` | Public relay. Accepts proxies over QUIC, authenticates them, binds the exposed port (or shares it between proxies by TLS server name) and forwards client traffic into the tunnel. |
| `srp_proxy` | Private-side component. Connects *out* to the gateway, authenticates, requests the exposure and forwards tunnelled traffic to the application. |
| `shared` | Library used by both: control protocol, UDP framing, config files, CLI, logging, healthchecks, traffic accounting, syslog, service lifecycle. |
| `e2e_tests` | Test-only crate. Runs gateway, proxy and an echo application in one process on 127.0.0.1 (harness: `e2e_tests/src/lib.rs`). |

**Interfaces**

| Interface | Between | Defined in |
|---|---|---|
| Control protocol (authentication, config request) | proxy ↔ gateway | `shared::protocol` |
| UDP framing `[client id \| payload]`, in fragments if it is too large for a QUIC packet | proxy ↔ gateway | `shared::datagram`, `shared::fragmentation` |
| TCP forwarding: one bidirectional QUIC stream per client connection, starting with one opening byte | proxy ↔ gateway | `shared::tcp_relay` |
| Config files (TOML) | operator → both | `shared::config`, examples in `examples/` |
| Healthchecks pings (HTTP) | both → monitoring | `shared::healthchecks` |
| Events (syslog, RFC 5424 over UDP or TCP) | both → syslog server | `shared::syslog`; events in the [monitoring guide](../user/monitoring.md) |

Each binary is split into a library (`lib.rs`, all logic) and a thin `main.rs` (load config, set up logging, run). This keeps the logic testable without starting processes.

## Level 2

### Whitebox `srp_gateway`

| Module | Responsibility |
|---|---|
| `lib.rs` | `Gateway::bind` / `local_addr` / `run`: accept loop with a limit for pending handshakes. `GatewayError`. |
| `session.rs` | `serve_proxy`: the session of one proxy. Runs the handshake (with timeout), then forwards traffic until the tunnel ends. |
| `handshake.rs` | `handshake`: authentication, then the config request. `HandshakeError` and its report to syslog. |
| `exposure.rs` | Opens the TCP/UDP port a proxy asks for, if `Permissions` allow it, *before* the request is confirmed. |
| `auth.rs` | Gateway side of the challenge-response authentication (Ed25519, bound to the TLS session). `KeyStore`: the proxies' public keys, loaded once at startup. `AuthError`, `KeyError`. |
| `permissions.rs` | `Permissions`: which ports and server names each proxy may expose. |
| `shared_port.rs` | `SharedPorts`: TCP ports that several proxies share. Accepts the clients, finds the proxy for their server name and hands them to its forwarding loop. |
| `connection_limit.rs` | `ConnectionLimit`: how many TCP connections each client address may have open. `LimitedListener`: a TCP listener that applies it, used for whole and shared ports. |
| `client_hello.rs` | Reads a client's TLS `ClientHello` and extracts the server name, with the parser of `rustls`. Keeps the bytes for the application. |
| `endpoint.rs` | QUIC server endpoint: self-signed certificate for the gateway's permanent key, transport settings. |
| `forward_tcp.rs` | `TcpClients`: a proxy's clients, from its own or a shared port. Tunnels each over its own QUIC stream. |
| `forward_udp.rs` | `Clients`: maps client addresses to client ids and flows, with idle timeout and size limit; tunnels datagrams. |
| `main.rs` | CLI → `GatewayConfig` → `shared::service::run(Gateway…)`. |

### Whitebox `srp_proxy`

| Module | Responsibility |
|---|---|
| `lib.rs` | `connect` (QUIC connection incl. transport settings), `run_proxy(ProxyOptions, shutdown)`: connect, authenticate, send the config request, then forward. `ProxyOptions::from_settings` reads the key files. `ProxyError`. |
| `gateway_verification.rs` | `GatewayVerifier`: accepts only the gateway that holds the key from the config. |
| `forward_tcp.rs` | Turns each QUIC stream opened by the gateway into a TCP connection to the application. |
| `forward_udp.rs` | One UDP socket to the application per client id, closed after 120 s without traffic. |
| `main.rs` | CLI → `ProxyConfig` → `shared::service::run(run_proxy…)`, on a single thread (chapter 9, decision 17). |

### Whitebox `shared`

| Module | Responsibility |
|---|---|
| `protocol` | Wire format of the control protocol: message types, one function per handshake step, the signed authentication message, `ProtocolError`. Generic over `AsyncRead`/`AsyncWrite`. |
| `quic` | Transport settings of the tunnel and the channel binding of its TLS session, the same on both ends. |
| `server_name` | `ServerName`: a validated host name or wildcard, and which names it covers. |
| `datagram` | `encode`/`decode` of the UDP framing; limits for UDP client state. |
| `fragmentation` | Splits UDP messages that do not fit into one QUIC packet, and puts them together again, with limited memory. |
| `client_table` | The UDP clients of a tunnel: forgets idle ones and, when full, the one silent for longest. |
| `tcp_relay` | Forwards one TCP connection over one QUIC stream, used by both sides: opening byte, half-close, resets. `RelayError`. |
| `tasks` | Waits for child tasks in a `JoinSet` and logs those that panicked. |
| `config` | Config file structs, `load<T>()`, `ConfigError`, healthchecks fallback (`HEALTHCHECKS_URL`). |
| `cli` | Command line arguments (shared by both binaries). |
| `logging` | Logging to stdout and, optionally, a file. |
| `healthchecks` | healthchecks.io-compatible pings and heartbeat. |
| `traffic` | `TunnelMonitor` and `Flow`: count the forwarded bytes per tunnel and per client connection or UDP session, and report them as events. |
| `syslog` | `Syslog`: formats events and hands them to a background task that sends them. Limit per kind of event, bounded queue, reconnect. |
| `service` | Lifecycle: SIGINT (Ctrl+C) or SIGTERM → shutdown token, heartbeat, syslog connection, final ping, `error_chain`. |
