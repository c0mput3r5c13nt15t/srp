# Installation

SRP consists of two binaries: `srp_gateway` for the public server and `srp_proxy` for the private side. Both run on Linux (x86_64). They have no runtime dependencies apart from the system's C library and, for healthchecks over HTTPS, the system's CA certificates.

## Option 1: prebuilt binaries

Download `srp-x86_64-linux.tar.gz` and `SHA256SUMS` of the latest version from the [GitHub releases page](https://github.com/c0mput3r5c13nt15t/srp/releases/latest), check the download and install what you need:

```bash
sha256sum -c SHA256SUMS
tar -xzf srp-x86_64-linux.tar.gz
sudo install -m 0755 srp_gateway /usr/local/bin/   # on the gateway host
sudo install -m 0755 srp_proxy   /usr/local/bin/   # on the proxy host
srp_gateway --version
```

The binaries need glibc 2.36 or newer, for example Debian 12 or Ubuntu 24.04. If you see a message like `GLIBC_2.36 not found`, build from source or use Docker.

Use the same version on the gateway and all proxies. Every commit on `main` also produces a prerelease (`main-<commit>`) for testing.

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
