# CLAUDE.md

Guidance for AI coding agents (and humans) working in this repository.

## Architecture documentation: arc42

The architecture is documented with the [arc42](https://arc42.org) template in [docs/arc42/](docs/arc42/). Treat it as the **source of truth**. Read the relevant chapter before you design a change, and keep it up to date afterwards (see "Keeping arc42 in sync" below).

> If `docs/arc42/` is missing, the docs have not been merged yet. They are on branch `50-documentation-document-architecture`. Read them with `git show origin/50-documentation-document-architecture:docs/arc42/<file>`.

| Chapter | Use it for |
|---|---|
| [01 Introduction and Goals](docs/arc42/01_introduction_and_goals.md) | Requirements (MoSCoW), quality goals, stakeholders. Check here whether a feature is in scope. |
| [02 Architecture Constraints](docs/arc42/02_architecture_constraints.md) | Technical, security, operational and design constraints you must not violate |
| [03 Context and Scope](docs/arc42/03_context_and_scope.md) | Actors and what is in or out of scope |
| [04 Solution Strategy](docs/arc42/04_solution_strategy.md) | Core approach: gateway/proxy split, QUIC, TCP and UDP, explicit configuration |
| [05 Building Block View](docs/arc42/05_building_block_view.md) | Static structure (*still template*; see the code map below) |
| [06 Runtime View](docs/arc42/06_runtime_view.md) | Registration, TCP, UDP and shutdown flows |
| [07 Deployment View](docs/arc42/07_deployment_view.md) | Topology and deployment variants |
| [08 Concepts](docs/arc42/08_concepts.md) | Cross-cutting concepts (*still template*; see the conventions below) |
| [09 Architecture Decisions](docs/arc42/09_architecture_decisions.md) | Decisions made so far. Don't silently reverse them. |
| [10 Quality Requirements](docs/arc42/10_quality_requirements.md) | Security, reliability, performance, transparency, operability, maintainability |
| [11 Risks and Technical Debts](docs/arc42/11_technical_risks.md) | (*still template*; see the known debts below) |
| [12 Glossary](docs/arc42/12_glossary.md) | Use these terms in code, comments, docs and PRs |

### Terminology (from the glossary)

Use these terms exactly as the glossary defines them:

- **Gateway** (`srp_gateway`): the public relay on a VPS. Accepts proxy connections and exposes ports.
- **Proxy** (`srp_proxy`): the private-side component next to the application. Connects *out* to the gateway.
- **Client**: an external user or system that connects to the gateway's exposed port. This is not the proxy.
- **Application**: the private service being exposed.
- **Tunnel**: the QUIC connection between gateway and proxy.

```
Client ──TCP/UDP──▶ Gateway ◀══QUIC tunnel══▶ Proxy ──TCP/UDP──▶ Application
```

### Guardrails derived from arc42

- **Quality goal priority** (ch. 1): **Security > Reliability > Performance**. Resolve trade-offs in that order.
- **The gateway stays transparent and lightweight** (ch. 2, decision 3): it forwards bytes as they are. Do not add application-layer logic, traffic rewriting or protocol translation to the gateway.
- **Explicit configuration** (ch. 2, decision 4): addresses, ports and protocol are set in TOML, and the proxy configures the gateway. Do not add dynamic service discovery.
- **Out of scope** (ch. 1 "Won't have", ch. 3): client application, fancy UI, user management, multi-tenant or SaaS features, application-specific routing. Ask before you build anything in these areas.
- **Trust boundary** (decision 1): the gateway must not learn more about the private side than it needs to forward traffic.

### Keeping arc42 in sync

When a change affects the architecture, update the matching chapter in the same PR:

| Change | Update |
|---|---|
| New or changed component, module or crate | ch. 5 Building Block View |
| New or changed flow (handshake, protocol, shutdown) | ch. 6 Runtime View (and the wire protocol section below) |
| New deployment option (Docker, systemd, …) | ch. 7 Deployment View |
| A significant design choice | New entry in ch. 9 Architecture Decisions (context, decision, consequences) |
| New risk or a shortcut you took | ch. 11 Risks and Technical Debts |
| New domain term | ch. 12 Glossary |
| A requirement got implemented or rescoped | ch. 1 Requirements Overview |

Keep the existing style: Markdown, one file per chapter, short sections. Don't change the arc42 template text or images in chapters that are still templates. Replace the template with real content only when you fill in that chapter.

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

End-to-end test with Docker (gateway, proxy, and a Caddy application on two separate networks):

```bash
cd testing && docker compose up --build    # then: curl http://127.0.0.1:8080
```

Before you say a change is done, run `cargo build`, `cargo clippy --all-targets` and `cargo test`, and fix any new warnings. For changes to networking or the protocol, also run the gateway and proxy locally with the `examples/` configs (see [docs/benchmark.md](docs/benchmark.md) for `iperf3`).

## Code map (complements arc42 ch. 5)

| File | Purpose |
|---|---|
| `shared/src/lib.rs` | Wire types (`ProxyConfigRequest`, `GatewayConfigResponse`, `Protocol`), config structs, `Args`, constants (`MAX_MSG_SIZE`, `NONCE_SIZE`) |
| `shared/src/config.rs` | TOML config parsing, `HEALTHCHECKS_URL` env fallback |
| `shared/src/logging.rs` | stdout and optional file logging |
| `shared/src/healthchecks.rs` | healthchecks.io heartbeat and start/fail/log pings |
| `shared/src/proxy_udp.rs` | UDP datagram framing (`parse_quic_data`) |
| `srp_gateway/src/main.rs` | Accept loop, `authenticate_proxy`, `receive_configuration_from_proxy`, binding the exposed listener |
| `srp_gateway/src/configuration.rs` | QUIC server endpoint, self-signed cert, transport settings |
| `srp_gateway/src/proxy_{tcp,udp}.rs` | Gateway side of forwarding |
| `srp_proxy/src/main.rs` | Connect, `authenticate_to_gateway`, `configure_gateway`, start forwarding |
| `srp_proxy/src/certificate_validation.rs` | `SkipServerVerification` (accepts any cert, see the known debts below) |
| `srp_proxy/src/proxy_{tcp,udp}.rs` | Proxy side of forwarding |

## Wire protocol (details for arc42 ch. 6)

If you change one side of the protocol, change the other side in the same PR. Gateway and proxy must stay in sync.

1. **Authentication** (first bidirectional stream, opened by the proxy):
   proxy → `u32` big-endian name length (1..=128) + UTF-8 proxy name;
   gateway → 32-byte random nonce;
   proxy → 64-byte Ed25519 signature over the nonce;
   gateway → JSON `GatewayConfigResponse`, then finishes the stream.
   Keys: see [docs/authentication.md](docs/authentication.md).
2. **Config request** (second bidirectional stream): proxy → JSON `ProxyConfigRequest`, then finish; gateway → JSON `GatewayConfigResponse`.
3. **TCP forwarding**: one QUIC bidirectional stream per client TCP connection, opened by the gateway, with `tokio::io::copy` in both directions.
4. **UDP forwarding**: QUIC datagrams framed as `[client_id: u64 BE][payload]`. The gateway maps client `SocketAddr` ↔ id.

**Security invariant in `authenticate_proxy`:** the gateway must not reveal *why* authentication failed. An unknown proxy name must not cause an early return. It is checked against a placeholder all-zero key, so the timing and the response look the same as for a wrong signature. Only gateway misconfiguration (unreadable or invalid pubkey file) may exit early.

## Code conventions (candidates for arc42 ch. 8)

- **License header**: every `.rs` file starts with the AGPL-3.0 header block ("SRP - Secure Reverse Proxy, Copyright (C) 2026 SRP Team"). Add it to new files.
- **Errors**: use `anyhow::Result` and `anyhow::anyhow!(...)` in binaries, and `thiserror` for typed errors in `shared` (`shared/src/errors.rs`). Prefer `?` over `unwrap()`/`expect()` outside of startup code.
- **Async and shutdown**: tokio. Shutdown goes through a `CancellationToken` that is passed down and checked in `tokio::select!` loops. Child tasks run in a `JoinSet` that is drained on exit. New long-running loops must follow the same pattern.
- **Logging**: the `log` macros (`error!/warn!/info!/debug!`). Do not use `println!`.
- **Config**: TOML, deserialized into structs in `shared/src/lib.rs`. When you add a config field, update the examples in `examples/` and `testing/`, and ch. 7 "Configuration model".
- **Editions**: `shared` uses edition 2021, the binaries use edition 2024 (`let`-chains are used). Docker images use `rust:1.88`.
- Code comments and docs are in English.

## Known risks and technical debts (move to arc42 ch. 11 once it is filled in)

- **No unit tests yet** (ch. 1 asks for "High test coverage"). Good candidates: `parse_quic_data`, `resolve_healthchecks`, the logging level argument check, config parsing, and an auth round-trip over a local QUIC endpoint.
- The proxy skips gateway certificate verification (`SkipServerVerification`) because the gateway uses a fresh self-signed cert on each start. This weakens the Security quality goal and needs cert pinning or real certs.
- `app_addr` must be an IPv4 address. Docker service names are not resolved (TODO in `shared/src/lib.rs`).
- The gateway checks whether the port is free for TCP only, not for UDP.
- `parse_gateway_config` / `parse_proxy_config` duplicate each other and panic on errors.
- The gateway reads the pubkey with `.as_str().unwrap()`, which panics on a non-string TOML value.

## Git and PR workflow

- Never commit or push directly to `main`. CI publishes a prerelease on every push to `main`.
- Branch names follow `<issue-number>-<type>-<short-slug>`, for example `6-feature-integration-of-monitoring-tools`.
- PR titles usually start with `[PR] ...`. Reference the issue (`Closes #N`).
- Keep PRs focused. CI (`cargo test --release`, then a build) must pass. Include arc42 updates in the same PR as the code change.
- `Cargo.lock` is gitignored. Do not commit it.

## Sensitive files

`examples/keys/*.pem` are **sample keys for local testing only**. Never reuse them in real deployments, and never commit real private keys or real healthchecks URLs.
