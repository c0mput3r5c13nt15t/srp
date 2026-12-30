# CLAUDE.md

Guidance for AI coding agents (and humans) working in this repository.

## Architecture documentation: arc42

The architecture is documented with the [arc42](https://arc42.org) template in [docs/arc42/](docs/arc42/). Treat it as the **source of truth**. Read the relevant chapter before you design a change, and keep it up to date afterwards (see "Keeping arc42 in sync" below).
| Chapter | Use it for |
|---|---|
| [01 Introduction and Goals](docs/arc42/01_introduction_and_goals.md) | Requirements (MoSCoW), quality goals, stakeholders. Check here whether a feature is in scope. |
| [02 Architecture Constraints](docs/arc42/02_architecture_constraints.md) | Technical, security, operational and design constraints you must not violate |
| [03 Context and Scope](docs/arc42/03_context_and_scope.md) | Actors and what is in or out of scope |
| [04 Solution Strategy](docs/arc42/04_solution_strategy.md) | Core approach: gateway/proxy split, QUIC, TCP and UDP, explicit configuration |
| [05 Building Block View](docs/arc42/05_building_block_view.md) | Crates, modules and their interfaces |
| [06 Runtime View](docs/arc42/06_runtime_view.md) | Registration, TCP, UDP and shutdown flows |
| [07 Deployment View](docs/arc42/07_deployment_view.md) | Topology and deployment variants |
| [08 Concepts](docs/arc42/08_concepts.md) | Security, error handling, lifecycle, logging, configuration, testing |
| [09 Architecture Decisions](docs/arc42/09_architecture_decisions.md) | Decisions made so far. Don't silently reverse them. |
| [10 Quality Requirements](docs/arc42/10_quality_requirements.md) | Security, reliability, performance, transparency, operability, maintainability |
| [11 Risks and Technical Debts](docs/arc42/11_technical_risks.md) | Prioritised list of known security risks, bugs, performance issues and tech debt |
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
- **The gateway stays transparent and lightweight** (ch. 2, decision 3): it forwards bytes as they are. It reads only the TLS `ClientHello`, and only on shared ports (decision 12). Do not add application-layer logic, traffic rewriting or protocol translation to the gateway.
- **Explicit configuration** (ch. 2, decision 4): addresses, ports and protocol are set in TOML, and the proxy configures the gateway. Do not add dynamic service discovery.
- **Out of scope** (ch. 1 "Won't have", ch. 3): client application, fancy UI, user management, multi-tenant or SaaS features, application-specific routing. Ask before you build anything in these areas.
- **Trust boundary** (decision 1): the gateway must not learn more about the private side than it needs to forward traffic.

### Keeping arc42 in sync

When a change affects the architecture, update the matching chapter in the same PR:

| Change | Update |
|---|---|
| New or changed component, module or crate | ch. 5 Building Block View |
| New or changed flow (handshake, protocol, shutdown) | ch. 6 Runtime View (and the wire protocol section below) |
| New deployment option (Docker, systemd, …) | ch. 7 Deployment View, the user guide in `docs/user/` and the files in `deploy/` |
| A significant design choice | New entry in ch. 9 Architecture Decisions (context, decision, consequences) |
| New risk or a shortcut you took | ch. 11 Risks and Technical Debts |
| New domain term | ch. 12 Glossary |
| A requirement got implemented or rescoped | ch. 1 Requirements Overview |
| Behaviour users notice (config option, CLI flag, error message, limit) | User guide in [docs/user/](docs/user/), mainly the [configuration reference](docs/user/configuration.md) |

Keep the existing style: Markdown, one file per chapter, short sections. Don't change the arc42 template text or images in chapters that are still templates. Replace the template with real content only when you fill in that chapter.

## Commands

Cargo workspace (`resolver = "3"`, edition 2024, MSRV 1.88). Run from the repo root:

```bash
cargo build                                              # debug build of all crates
cargo test --workspace                                   # unit + in-process e2e tests
cargo clippy --workspace --all-targets -- -D warnings    # lint (CI fails on warnings)
cargo fmt --all                                          # format (CI runs --check)
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps  # doc comments (CI)
cargo deny check && cargo machete                        # advisories, licenses, unused deps (CI; install both with cargo install --locked)

cargo run -p srp_gateway -- -c examples/tcp/gateway.toml -v
cargo run -p srp_proxy   -- -c examples/tcp/proxy.toml -v
```

If `cargo` is not found, it is in `~/.cargo/bin`.

CLI flags (both binaries): `-c/--config <file>` (required), `-q` quiet, `-v` verbose (info), `-d` debug, `-V`/`--version`. The log flags are mutually exclusive.

Before you say a change is done, `cargo fmt --all --check`, `cargo clippy … -D warnings` and `cargo test --workspace` must pass; when you change dependencies, also `cargo deny check` and `cargo machete`. CI additionally checks rustdoc, shell scripts (`shellcheck`), the MSRV build and the PR naming (`.github/scripts/check-pr-formalities.sh`). For changes to networking or the protocol, also run the real binaries with the `examples/` configs (see [docs/benchmark.md](docs/benchmark.md) for `testing/benchmark.py`).

## Tests

- **Unit tests** live next to the code (`#[cfg(test)]`). The control protocol is generic over `AsyncRead`/`AsyncWrite`, so test it with `tokio::io::duplex`, not with QUIC (see `shared/src/protocol.rs`, `srp_gateway/src/auth.rs`).
- **End-to-end tests** are in [e2e_tests/](e2e_tests/). They run echo application → gateway → proxy in one process on `127.0.0.1`. Only the harness `e2e_tests/src/lib.rs` knows the gateway and proxy APIs. When an API changes, adapt the harness, not the tests.
- **Known bugs** are documented as tests with `#[ignore = "<ID>: …"]`. When you fix the bug, remove the `ignore`. `cargo test -p e2e_tests -- --ignored` shows what is still broken.
- Every config file in `examples/`, `testing/` and `deploy/` is parsed by a unit test in `shared/src/config.rs`. Add new example files there.
- **Real binaries across networks**: `testing/netns-e2e.sh` runs gateway, proxies and applications in three network namespaces, using the Docker configs `testing/*.toml`. It checks TCP, UDP, SNI routing and the syslog events. It needs no Docker and no root (`cargo build` first). CI runs it in the job `e2e-netns`.
- **VPN**: `testing/wireguard-e2e.sh` runs a standard WireGuard server and client through the real binaries. It needs `wg`, `iptables`, `ethtool` and WireGuard in the kernel or `wireguard-go`. Also in the job `e2e-netns`.
- Docker setup with the same topology: `cd testing && docker compose up --build`, then `curl http://127.0.0.1:8080/`.
- **Ansible playbook**: `testing/ansible/run.sh` installs both components on the machine it runs on (root, systemd). Use it only on a throwaway machine; CI runs it in the job `ansible`.

## Code map

See [arc42 ch. 5](docs/arc42/05_building_block_view.md) for the building blocks and the role of each module. In short:
`shared::{protocol, datagram, fragmentation, client_table, tcp_relay, config, cli, logging, healthchecks, traffic, syslog, service, server_name, quic, tasks}`,
`srp_gateway::{lib (Gateway), session, handshake, exposure, auth, permissions, connection_limit, shared_port, client_hello, endpoint, forward_tcp, forward_udp}`,
`srp_proxy::{lib (run_proxy, ProxyOptions), gateway_verification, forward_tcp, forward_udp}`.
Each `main.rs` only loads the config and calls `shared::service::run`.

Other folders: `docs/arc42/` (architecture), `docs/user/` (user guide: installation, deployment, configuration, SNI routing, keys, monitoring, systemd, Docker, Ansible, VPN), `deploy/` (systemd units, Docker Compose files, Ansible playbook for real deployments), `examples/` (local example configs and sample keys), `testing/` (Docker and network-namespace test setups). `docs/` is published as a website with mdBook (`docs/book.toml`, `docs/SUMMARY.md`); add new pages to `SUMMARY.md`.

## Wire protocol

Defined once in `shared::protocol` (the module docs describe the handshake); arc42 ch. 6 describes the flows. If you change the wire format, change both sides in the same PR, and update the test `wire_format_is_stable`. Keys: see [docs/user/authentication.md](docs/user/authentication.md).

**Security invariant in `srp_gateway::auth`:** the gateway must not reveal *why* authentication failed. An unknown proxy name must give the same answer, with the same timing, as a wrong signature. Keys are loaded once at startup (`KeyStore`), so authentication does no I/O. Unknown names are checked against a random placeholder key and then always rejected. Always use `verify_strict`, never `verify` (SEC-1 in ch. 11).

## Code conventions (see also arc42 ch. 8)

- **License header**: every `.rs` file starts with the AGPL-3.0 header block ("SRP - Secure Reverse Proxy, Copyright (C) 2026 SRP Team"). Add it to new files.
- **Errors**: libraries (`shared`, `srp_gateway`, `srp_proxy` `lib.rs`) return typed `thiserror` enums (`ProtocolError`, `ConfigError`, `GatewayError`, `AuthError`, `ProxyError`). `anyhow` is only used in `main.rs` and, for now, inside the forwarding loops. No `unwrap()`/`expect()` on runtime input. Format error chains with `shared::service::error_chain`.
- **Async and shutdown**: tokio. Shutdown goes through a `CancellationToken` that is passed down and checked in `tokio::select!` loops. Child tasks run in a `JoinSet` that is drained on exit. New long-running loops must follow the same pattern.
- **Logging**: the `log` macros (`error!/warn!/info!/debug!`). Do not use `println!`. Messages start in lower case.
- **Lints**: `[workspace.lints]` in the root `Cargo.toml` applies to all crates except `e2e_tests`. Fix a warning instead of allowing it.
- **Config**: TOML, deserialized into the structs in `shared/src/config.rs`. When you add a config field, update the examples in `examples/`, `testing/` and `deploy/docker/`, ch. 7 "Configuration model" and [docs/user/configuration.md](docs/user/configuration.md).
- **Dependencies**: declare versions only in `[workspace.dependencies]` in the root `Cargo.toml`. In crates, use `foo.workspace = true`.
- **Known open issues** are marked in the code with `TODO(<ID>)`, using the ID from ch. 11.
- Code comments and docs are in English.

## Known risks and technical debts

See [arc42 ch. 11](docs/arc42/11_technical_risks.md). Each item there has an ID (`SEC-1`, `BUG-3`, `TD-2`, …) and a priority. Reference the ID in commits and PRs, and update the chapter when you fix an item.

## Git and PR workflow

- Never commit or push directly to `main`. CI publishes a prerelease on every push to `main`. Pushing a tag `v*` publishes a release (see CONTRIBUTING.md): only maintainers do that.
- Branch names follow `<issue-number>-<type>-<short-slug>`, for example `6-feature-integration-of-monitoring-tools`.
- PR titles usually start with `[PR] ...`. Reference the issue (`Closes #N`).
- Keep PRs focused. CI (fmt + clippy, `cargo test --workspace --release --locked`, then a build) must pass. Include arc42 updates in the same PR as the code change.
- Commit messages: imperative subject with a type prefix (`refactor:`, `fix:`, `test:`, `ci:`, `build:`, `docs:`), issue numbers in the subject or body, and ch. 11 IDs in the body.
- `Cargo.lock` is committed. Commit dependency updates together with the change that needs them.

## Sensitive files

`examples/keys/*.pem` are **sample keys for local testing only**. Never reuse them in real deployments, and never commit real private keys or real healthchecks URLs. `deploy/docker/*/keys/` is git-ignored for that reason.
