# CLAUDE.md

Guidance for AI coding agents (and humans) working in this repository.

## Project

**srp (Secure Reverse Proxy)** exposes self-hosted services (TCP or UDP) through a relay on a public server. Two binaries talk over a QUIC tunnel (`quinn`):

```
client ──TCP/UDP──▶ srp_gateway ◀══QUIC══▶ srp_proxy ──TCP/UDP──▶ app
```

- `srp_gateway`: runs on the public server (VPS). Accepts QUIC connections from proxies, authenticates them, then listens on the requested public port and forwards traffic into the tunnel.
- `srp_proxy`: runs next to the app in the private network. Dials out to the gateway, so the private network needs no inbound ports.
- `shared`: library crate with config structs and parsing, CLI args (`clap`), logging (`fern`), healthchecks.io pings, and UDP framing helpers.

More docs: [docs/README.md](docs/README.md), [docs/authentication.md](docs/authentication.md), [docs/benchmark.md](docs/benchmark.md).

## Commands

Cargo workspace (`resolver = "1"`). Run from the repo root:

```bash
cargo build                         # debug build of all crates
cargo test --release                # what CI runs (.github/workflows/rust.yml)
cargo clippy --all-targets          # lint
cargo fmt --all                     # format (default rustfmt settings)

cargo run -p srp_gateway -- -c examples/tcp/gateway.toml -v
cargo run -p srp_proxy   -- -c examples/tcp/proxy.toml -v
```

CLI flags (both binaries): `-c/--config <file>` (required), `-q` quiet, `-v` verbose (info), `-d` debug. These three are mutually exclusive.

End-to-end test with Docker (gateway + proxy + Caddy app on two separate networks):

```bash
cd testing && docker compose up --build    # then: curl http://127.0.0.1:8080
```

Before you say a change is done, run `cargo build`, `cargo clippy --all-targets` and `cargo test`, and fix any new warnings. For changes to networking or the protocol, also run the gateway and proxy locally with the `examples/` configs (see docs/benchmark.md for `iperf3`).

## Code map

| File | Purpose |
|---|---|
| `shared/src/lib.rs` | Wire types (`ProxyConfigRequest`, `GatewayConfigResponse`, `Protocol`), config structs, `Args`, constants (`MAX_MSG_SIZE`, `NONCE_SIZE`) |
| `shared/src/config.rs` | TOML config parsing, `HEALTHCHECKS_URL` env fallback |
| `shared/src/logging.rs` | stdout and optional file logging |
| `shared/src/healthchecks.rs` | healthchecks.io heartbeat and start/fail/log pings |
| `shared/src/proxy_udp.rs` | UDP datagram framing (`parse_quic_data`) |
| `srp_gateway/src/main.rs` | Accept loop, `authenticate_proxy`, `receive_configuration_from_proxy`, binding the public listener |
| `srp_gateway/src/configuration.rs` | QUIC server endpoint, self-signed cert, transport settings |
| `srp_gateway/src/proxy_{tcp,udp}.rs` | Gateway side of forwarding |
| `srp_proxy/src/main.rs` | Connect, `authenticate_to_gateway`, `configure_gateway`, start forwarding |
| `srp_proxy/src/certificate_validation.rs` | `SkipServerVerification` (accepts any cert, see Known gaps) |
| `srp_proxy/src/proxy_{tcp,udp}.rs` | Proxy side of forwarding |

## Wire protocol

If you change one side of the protocol, change the other side in the same PR. Proxy and gateway must stay in sync.

1. **Auth** (first bidirectional stream, opened by the proxy):
   proxy → `u32` big-endian name length (1..=128) + UTF-8 name;
   gateway → 32-byte random nonce;
   proxy → 64-byte Ed25519 signature over the nonce;
   gateway → JSON `GatewayConfigResponse`, then finishes the stream.
2. **Config** (second bidirectional stream): proxy → JSON `ProxyConfigRequest`, then finish; gateway → JSON `GatewayConfigResponse`.
3. **TCP forwarding**: one QUIC bidirectional stream per client TCP connection, opened by the gateway, with `tokio::io::copy` in both directions.
4. **UDP forwarding**: QUIC datagrams framed as `[client_id: u64 BE][payload]`. The gateway maps client `SocketAddr` ↔ id.

### Security invariant in `authenticate_proxy`
The gateway must not reveal *why* authentication failed. An unknown proxy name must not cause an early return. It is checked against a placeholder all-zero key, so the timing and the response look the same as for a wrong signature. Only gateway misconfiguration (unreadable or invalid pubkey file) may exit early. Keep this behaviour when you change the code.

## Conventions

- **License header**: every `.rs` file starts with the AGPL-3.0 header block ("SRP - Secure Reverse Proxy, Copyright (C) 2026 SRP Team"). Add it to new files.
- **Errors**: use `anyhow::Result` and `anyhow::anyhow!(...)` in binaries, and `thiserror` for typed errors in `shared` (`shared/src/errors.rs`). Prefer `?` over `unwrap()`/`expect()` outside of startup code.
- **Async**: tokio. Shutdown goes through a `CancellationToken` that is passed down and checked in `tokio::select!` loops. Child tasks run in a `JoinSet` that is drained on exit. New long-running loops must follow the same pattern.
- **Logging**: the `log` macros (`error!/warn!/info!/debug!`). Do not use `println!`.
- **Config**: TOML, deserialized into structs in `shared/src/lib.rs`. When you add a config field, update the examples in `examples/` and `testing/`.
- **Editions**: `shared` uses edition 2021, the binaries use edition 2024 (`let`-chains are used). Docker images use `rust:1.88`.
- Code comments and docs are in English.

## Git and PR workflow

- Never commit or push directly to `main`. CI publishes a prerelease on every push to `main`.
- Branch names follow `<issue-number>-<type>-<short-slug>`, for example `6-feature-integration-of-monitoring-tools`.
- PR titles usually start with `[PR] ...`. Reference the issue (`Closes #N`).
- Keep PRs focused. CI (`cargo test --release`, then a build) must pass.
- `Cargo.lock` is gitignored. Do not commit it.

## Known gaps / TODOs (useful first tasks)

- **No unit tests yet.** Good candidates: `parse_quic_data`, `resolve_healthchecks`, the logging level argument check, config parsing, and an auth round-trip over a local QUIC endpoint.
- The proxy skips gateway certificate verification (`SkipServerVerification`) because the gateway uses a fresh self-signed cert on each start. This is insecure; real cert handling or pinning is planned.
- `app_addr` must be an IPv4 address. Docker service names are not resolved (TODO in `shared/src/lib.rs`).
- The gateway checks whether the port is free for TCP only, not for UDP.
- `parse_gateway_config` / `parse_proxy_config` duplicate each other and panic on errors.
- The gateway reads the pubkey with `.as_str().unwrap()`, which panics on a non-string TOML value.

## Sensitive files

`examples/keys/*.pem` are **sample keys for local testing only**. Never reuse them in real deployments, and never commit real private keys or real healthchecks URLs.
