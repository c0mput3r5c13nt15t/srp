# Installation

SRP consists of two binaries: `srp_gateway` for the public server and `srp_proxy` for the private side. Both run on Linux (x86_64). They have no runtime dependencies apart from the system's C library and, for healthchecks over HTTPS, the system's CA certificates.

## Option 1: prebuilt binaries

Every commit on `main` produces a prerelease on the [GitHub releases page](https://github.com/c0mput3r5c13nt15t/srp/releases). Download `srp_gateway` and/or `srp_proxy` and install them:

```bash
sudo install -m 0755 srp_gateway /usr/local/bin/   # on the gateway host
sudo install -m 0755 srp_proxy   /usr/local/bin/   # on the proxy host
srp_gateway --help
```

The binaries are built on the current Ubuntu LTS (`ubuntu-latest` on GitHub Actions) and need a glibc at least as new as the one there. If `srp_gateway --help` fails with a message like `GLIBC_2.39 not found`, build from source or use Docker.

## Option 2: build from source

You need Rust 1.88 or newer ([rustup](https://rustup.rs)) and a C toolchain (`build-essential` on Debian/Ubuntu).

```bash
git clone https://github.com/c0mput3r5c13nt15t/srp.git
cd srp
cargo build --release --locked
sudo install -m 0755 target/release/srp_gateway target/release/srp_proxy /usr/local/bin/
```

## Option 3: Docker

See [Running with Docker](docker.md).

## Network requirements

| Host | Direction | Port | Purpose |
|---|---|---|---|
| Gateway | inbound | `bind_port`/**UDP** (e.g. 7000) | Tunnels from proxies (QUIC) |
| Gateway | inbound | every `expose_port` of your proxies, TCP or UDP as configured | Clients |
| Proxy | outbound | the gateway's `bind_port`/UDP | Tunnel to the gateway |
| Proxy | outbound | the application's port | Forwarding to the application |

The proxy needs **no** inbound port. Note that the tunnel uses **UDP**: if a firewall or cloud security group only allows TCP, the proxy cannot connect.

Example with `ufw` on the gateway, for a tunnel port 7000 and a web service on 80 and 443:

```bash
sudo ufw allow 7000/udp
sudo ufw allow 80/tcp
sudo ufw allow 443/tcp
```

To expose ports below 1024, the gateway needs root or the capability `CAP_NET_BIND_SERVICE`; the [systemd unit](systemd.md) grants it.

## Next steps

1. [Create keys](authentication.md) for each proxy.
2. [Write the config files](configuration.md).
3. Run the binaries [as systemd services](systemd.md), or follow the complete [deployment guide](deployment.md).
