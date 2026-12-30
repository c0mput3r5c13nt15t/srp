# Cross-cutting Concepts

## 8.1 Security: authentication and trust boundary

- **Proxy authentication** is a challenge-response with Ed25519 keys. Each proxy has its own key pair. The gateway only knows the public keys (`[gateway.pubkeys]`), which it loads once at startup.
- The proxy signs `context ‖ nonce ‖ channel binding`. The channel binding is derived from the TLS session of the QUIC connection (TLS exporter), so a signature cannot be relayed into another session (chapter 9, decision 7).
- **No information leaks:** a proxy that fails to authenticate only learns *that* it failed. Unknown names and wrong signatures get the same answer and take the same time (a random placeholder key is verified for unknown names). Signatures are checked with `verify_strict`, which rejects weak keys.
- **Authorization:** the gateway config can limit the ports each proxy may expose (`[gateway.allowed_ports]`) and the server names it may use on shared ports (`[gateway.allowed_server_names]`). A proxy limited to certain names cannot expose a whole port. A proxy without a public key in one of these tables is a startup error, so a typo cannot silently remove a limit.
- **Limits against abuse:** the handshake must finish within 10 s, and at most 256 connections may be in the handshake at once. UDP client state is limited to 4,096 clients per tunnel with a 120 s idle timeout, and at most 64 incomplete datagrams (about 4 MiB) are kept per tunnel. Control messages are limited to 64 KiB. On a shared port, a client must send its `ClientHello` (at most 16 KiB) within 10 s, and at most 1,024 clients per port may be in this phase. One client address may have 128 TCP connections open (`max_connections_per_client`; chapter 9, decision 18).
- **Gateway authentication:** the gateway has its own Ed25519 key pair (`private_key`). The proxy knows the public key (`gateway_pubkey`) and refuses every other gateway during the TLS handshake, before it sends its name (chapter 9, decision 10).

## 8.2 Transparency

The gateway never changes application traffic: TCP bytes and UDP payloads are forwarded unchanged. TLS between client and application is end-to-end, so the gateway cannot decrypt it. The tunnel itself ends at the gateway: traffic that the application does not encrypt, such as plain HTTP, is readable there and on the way to the client. The only framing is inside the tunnel: an 8-byte client id in front of each UDP datagram, and a 6-byte header on each fragment of a datagram that is too large for one QUIC packet.

The gateway reads traffic in one case only: on ports shared by server name, it parses the TLS `ClientHello`, which every client sends unencrypted, and then forwards it unchanged (chapter 9, decision 12). Ports that belong to one proxy are forwarded unread.

## 8.3 Error handling

- Libraries return typed errors (`thiserror` enums per module: `ProtocolError`, `ConfigError`, `GatewayError`, `AuthError`, `KeyError`, `ProxyError`). The binaries report them with the full chain of causes and exit with a non-zero status.
- Configuration errors (missing file, invalid TOML, unreadable or invalid keys) are detected **at startup**, not on the first connection.
- An aborted TCP connection is passed on as a reset, never as a normal end of data (`shared::tcp_relay`).
- Errors of a single client connection or datagram never end a tunnel; errors of a single proxy session never stop the gateway.

## 8.4 Lifecycle and shutdown

- Both binaries run through `shared::service::run`: SIGINT (Ctrl+C) or SIGTERM (`systemctl stop`, `docker stop`) cancels a `CancellationToken`, which every loop checks in its `tokio::select!`. Child tasks live in `JoinSet`s, which are reaped while running and drained on shutdown.
- The proxy exits with an **error** when it loses the tunnel and with success only when it is stopped on purpose. Reconnecting is left to the supervisor (systemd `Restart=on-failure`, Docker `restart: unless-stopped`).
- The gateway uses one thread per CPU core, the proxy a single one (chapter 9, decision 17). Tasks must therefore never block their thread: in the proxy, that would stop all clients.

## 8.5 Logging and monitoring

- Logging with the `log` facade and `fern`: stdout (level via `-q`/`-v`/`-d`, default `WARN`) and optionally a file (`[logging]`).
- Healthchecks.io-compatible monitoring: a heartbeat at a fixed interval, and a final `log` or `fail` ping on exit. The ping URL is a secret and is never logged.
- Traffic monitoring: with `[syslog]`, both components send events to a syslog server (chapter 9, decision 14). This is separate from the log, which is meant for people who look for errors: events have a stable format, their own limit and their own destination.
  - **Useful:** one event per flow with addresses, sizes, duration and result, failed logins with address and reason, and a summary per tunnel.
  - **Bounded:** at most `max_messages_per_minute` per kind of event. Flows and failed handshakes, which strangers can cause, have separate budgets, so a flood of one cannot hide the other. Left-out events are counted and reported.
  - **Safe:** text from outside is quoted and cleaned, so it cannot forge fields or lines. Each side reports only what it knows anyway: the gateway does not learn the application's address, and the proxy does not learn the clients'.

## 8.6 Configuration

Explicit TOML files, one per component (chapter 9, decision 4). Relative paths in the config are resolved against the **working directory** of the process. The user guide documents every option: [configuration reference](../user/configuration.md).

## 8.7 Testing

| Level | Where | What |
|---|---|---|
| Unit tests | next to the code | protocol codec (over in-memory pipes), authentication incl. attack scenarios, permissions, server names, `ClientHello` parsing (with messages of a real TLS client), config files, UDP client table, syslog format, limits and reconnect, CLI |
| In-process end-to-end | `e2e_tests/` | gateway, proxy and echo application on 127.0.0.1: TCP, UDP, SNI routing with real TLS connections, rejections, timeouts, shutdown, limits, syslog events |
| Real binaries across networks | `testing/netns-e2e.sh` | three network namespaces with the Docker configs and a syslog server, in CI |
| VPN | `testing/wireguard-e2e.sh` | standard WireGuard server and client through the real binaries: transfer in both directions with the default MTU, a path that gets narrower, no readable content on the gateway, unknown keys, in CI |
| Automatic deployment | `testing/ansible/run.sh` | installs gateway and proxies with the Ansible playbook and real systemd, checks the tunnels on port 80 and on a shared port 443, a WireGuard client, and that a second run changes nothing, in CI |
| Docker | `testing/compose.yml` | the same topology with the Docker images |

**Coverage:** the unit and in-process tests run 92 % of all lines (`cargo llvm-cov --workspace --ignore-filename-regex e2e_tests`, 30 December 2026, version 1.2.0; the unit test code itself counts too). Not covered are mainly the two `main.rs` files and the log setup; `testing/netns-e2e.sh` runs those with the real binaries.

Known bugs are documented as tests marked `#[ignore = "<ID>"]` until they are fixed.

Static checks in CI (`.github/workflows/`): `rustfmt`, `clippy -D warnings` (with the stricter rules from section 8.8), rustdoc warnings, `shellcheck`, `cargo deny` (security advisories, licenses, crate sources; `deny.toml`), `cargo machete` (unused dependencies), a build with the minimum supported Rust version, and naming checks for pull requests (branch, title, commit subjects; the check script has its own tests).

## 8.8 Code conventions

The same things look the same in every crate. Where a tool can check a rule, CI does.

| Rule | Checked by |
|---|---|
| One module, one responsibility, described in its first doc comment. Code that both sides need is in `shared`. | review |
| Names say what a thing is, with the terms of the glossary. Structs for config sections end in `Settings`, error enums in `Error`. Durations are of type `Duration`, without a unit in the name. | review |
| No `unwrap()` outside tests, no output with `println!` | clippy: `unwrap_used`, `print_stdout`, `print_stderr` |
| Uniform style of format strings, closures, `Self` and semicolons | clippy: the other rules in `[workspace.lints]` of the root `Cargo.toml` |
| Formatting | `rustfmt` with its defaults |
| Log messages start in lower case, like error messages, because they are often joined to a chain. `info` reports state changes, `debug` single steps. | review |
