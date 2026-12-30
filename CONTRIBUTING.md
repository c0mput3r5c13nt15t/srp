# Contributing to SRP

Thank you for your interest! This page explains how to set up the project, which checks a change must pass, and how branches, commits and pull requests are named.

## Before you start

- Read the architecture documentation in [`docs/arc42/`](docs/arc42/). It is the source of truth for the design. In particular:
  - [chapter 1](docs/arc42/01_introduction_and_goals.md): what is in scope (and what is not),
  - [chapter 2](docs/arc42/02_architecture_constraints.md): constraints, e.g. the gateway stays transparent,
  - [chapter 9](docs/arc42/09_architecture_decisions.md): decisions you should not reverse silently,
  - [chapter 11](docs/arc42/11_technical_risks.md): known problems, each with an ID.
- Use the terms from the [glossary](docs/arc42/12_glossary.md): *gateway*, *proxy*, *client*, *application*, *tunnel*.
- Every change starts with a GitHub issue. Comment on it before you start larger work.

## Development setup

You need Rust 1.88 or newer ([rustup](https://rustup.rs)) and a C toolchain (`build-essential` on Debian/Ubuntu).

```bash
cargo build                                              # all crates
cargo run -p srp_gateway -- -c examples/tcp/gateway.toml -v
cargo run -p srp_proxy   -- -c examples/tcp/proxy.toml -v
```

| Crate | Content |
|---|---|
| `shared` | Wire protocol, config, CLI, logging, healthchecks, service lifecycle |
| `srp_gateway` | The gateway (library + thin `main.rs`) |
| `srp_proxy` | The proxy (library + thin `main.rs`) |
| `e2e_tests` | End-to-end tests: application, gateway and proxy in one process |

[arc42 chapter 5](docs/arc42/05_building_block_view.md) describes the modules.

## Checks

CI runs these on every push and pull request; run them locally first:

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
shellcheck testing/*.sh .github/scripts/*.sh

# when you add or update dependencies (cargo install --locked cargo-deny cargo-machete)
cargo deny check        # security advisories, licenses, sources (deny.toml)
cargo machete           # unused dependencies
```

CI also builds with the minimum supported Rust version (`rust-version` in `Cargo.toml`) and checks the names of the branch, the pull request title and the commit subjects (`.github/scripts/check-pr-formalities.sh`, tested by `test-check-pr-formalities.sh` in the same folder).

For changes to networking or the protocol, also run the real binaries:

```bash
cargo build && testing/netns-e2e.sh        # gateway, proxies and applications in separate network namespaces
testing/wireguard-e2e.sh                    # a WireGuard VPN through the tunnel (needs wireguard-tools, ethtool, iptables)
cd testing && docker compose up --build     # the same topology with Docker
```

`testing/netns-e2e.sh` needs neither Docker nor root on most distributions (on Ubuntu, run it with `sudo` because of AppArmor). For throughput, see [docs/benchmark.md](docs/benchmark.md).

## Tests

- **Unit tests** live next to the code (`#[cfg(test)]`). The control protocol works on any `AsyncRead`/`AsyncWrite`, so test it with `tokio::io::duplex` instead of QUIC.
- **End-to-end tests** are in [`e2e_tests/tests/`](e2e_tests/tests/). Only the harness `e2e_tests/src/lib.rs` uses the gateway and proxy APIs; when an API changes, adapt the harness, not the tests.
- **Every bug fix comes with a test** that fails without the fix.
- A known bug that is not fixed yet can be documented as a test with `#[ignore = "<ID>: …"]`. `cargo test -p e2e_tests -- --ignored` shows them.
- Every config file in `examples/`, `testing/` and `deploy/` is parsed by a unit test in `shared/src/config.rs`. Add new example files there.

## Code conventions

- Every `.rs` file starts with the AGPL-3.0 license header (copy it from an existing file).
- Library code returns typed errors (`thiserror`); `anyhow` only in `main.rs`. No `unwrap()`/`expect()` on runtime input.
- Long-running loops take a `CancellationToken` and check it in `tokio::select!`; child tasks run in a `JoinSet`.
- Log with the `log` macros, never `println!`. Messages start in lower case.
- Clippy also checks the rules in `[workspace.lints]` (root `Cargo.toml`); see [arc42 chapter 8](docs/arc42/08_concepts.md).
- Declare dependency versions only in the root `Cargo.toml` (`[workspace.dependencies]`); `Cargo.lock` is committed.
- Mark known open problems in the code with `TODO(<ID>)`, using the ID from arc42 chapter 11.
- Code, comments and documentation are written in English.

## Branches, commits and pull requests

- Never commit directly to `main`: every push to `main` publishes a prerelease.
- **Branch name:** `<issue-number>-<type>-<short-slug>`, e.g. `19-feature-systemd-service` or `49-bug-docker-test-setup`.
- **Commit messages:** imperative subject with a type prefix and the issue number, ch. 11 IDs in the body:

  ```
  fix(proxy): don't let connection setup block a shutdown (#19)

  Connecting to the gateway did not watch the shutdown token, …

  BUG-17
  ```

  Types: `feat`, `fix`, `refactor`, `test`, `docs`, `ci`, `build`, `chore`.
- **Pull request:** title starts with `[PR]`, the description references the issue (`Closes #N`). Keep it focused on one issue.
- **Documentation website:** `docs/` is published on GitHub Pages with [mdBook](https://rust-lang.github.io/mdBook/) (`docs/book.toml`). New pages must be added to `docs/SUMMARY.md`. Preview with `mdbook serve docs --open`; CI checks the links of every pull request that touches `docs/`.
- **Documentation in the same PR:** update arc42 when the architecture changes (see the table "Keeping arc42 in sync" in [CLAUDE.md](CLAUDE.md)), and the [user guide](docs/user/) when behaviour or configuration changes. A new config option needs updates in `examples/`, `testing/`, the [configuration reference](docs/user/configuration.md) and arc42 chapter 7.

## Releases

1. In a pull request, set the new version in `Cargo.toml` (`[workspace.package]`), run `cargo check` to update `Cargo.lock`, and describe the changes in `CHANGELOG.md`.
2. After the merge, tag the commit on `main` and push the tag:

   ```bash
   git tag -a v1.0.0 -m "SRP 1.0.0" && git push origin v1.0.0
   ```

The workflow `release.yml` checks that the tag matches `Cargo.toml` and is on `main`, runs the tests, and publishes the binaries and the Docker images. A tag such as `v1.1.0-rc.1` becomes a prerelease.

After the first release, make the two packages public once (GitHub profile → Packages → package settings), otherwise nobody else can pull the images.

## Security issues

Please do **not** open a public issue for a vulnerability. Use GitHub's private vulnerability reporting ("Security" tab → "Report a vulnerability") or contact the maintainers directly.

Never commit real private keys or real healthchecks URLs. The keys in `examples/keys/` are public samples for tests only.

## License

By contributing you agree that your contribution is licensed under the [GNU Affero General Public License v3.0](LICENSE) or later.
