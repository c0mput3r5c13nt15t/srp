# SRP: Secure Reverse Proxy

[![Rust](https://github.com/c0mput3r5c13nt15t/srp/actions/workflows/rust.yml/badge.svg)](https://github.com/c0mput3r5c13nt15t/srp/actions/workflows/rust.yml)
[![License: AGPL v3](https://img.shields.io/badge/License-AGPL_v3-blue.svg)](LICENSE)

Expose self-hosted services to the internet through a small relay on a public server, without opening a single port in your own network.

```
Client ──TCP/UDP──▶ Gateway ◀══QUIC tunnel══▶ Proxy ──TCP/UDP──▶ Application
          internet    (VPS)                     (your network)
```

- **Any TCP or UDP service**: from a web server to a game server.
- **Transparent gateway**: it forwards bytes without changing them. TLS ends at your application, not at the relay.
- **Several HTTPS services on port 443**: the gateway can pick the proxy by the [server name](docs/user/sni-routing.md) (SNI), without decrypting anything.
- **Works behind NAT**: the proxy connects *out* to the gateway; no port forwarding on your router.
- **VPN access**: restrict services to your own devices with a standard WireGuard server; the gateway only sees encrypted packets ([guide](docs/user/wireguard.md)).
- **Authenticated tunnels**: gateway and proxies verify each other with Ed25519 keys; the tunnel is a QUIC (TLS 1.3) connection.
- **Small and simple**: two static-config binaries, one TOML file each. Runs as a systemd service or in Docker.
- **Monitoring**: optional heartbeats to [healthchecks.io](https://healthchecks.io) (or a self-hosted instance), and events about connections and failed logins for a [syslog server](docs/user/monitoring.md).

## Quick start

On one machine, with Rust 1.88 or newer:

```bash
git clone https://github.com/c0mput3r5c13nt15t/srp.git && cd srp
python3 -m http.server 5201 --bind 127.0.0.1 &                      # an application
cargo run -p srp_gateway -- -c examples/tcp/gateway.toml -v &        # the gateway
cargo run -p srp_proxy   -- -c examples/tcp/proxy.toml   -v &        # the proxy
curl http://127.0.0.1:8080/                                          # a client
```

For a real setup with a public server, follow the **[deployment guide](docs/user/deployment.md)**.

## Documentation

The documentation is also published as a website: **<https://c0mput3r5c13nt15t.github.io/srp/>**

| | |
|---|---|
| [User guide](docs/user/README.md) | Installation, [configuration](docs/user/configuration.md), [several HTTPS services on one port](docs/user/sni-routing.md), [keys](docs/user/authentication.md), [monitoring](docs/user/monitoring.md), [systemd](docs/user/systemd.md), [Docker](docs/user/docker.md), [Ansible](docs/user/ansible.md), [VPN](docs/user/wireguard.md) |
| [Architecture (arc42)](docs/arc42/01_introduction_and_goals.md) | Goals, building blocks, runtime flows, decisions, [known risks](docs/arc42/11_technical_risks.md) |
| [Contributing](CONTRIBUTING.md) | Development setup, tests, branch and commit conventions |

## Status

SRP is a university software-engineering project, now at version 1.2 (see the [changelog](CHANGELOG.md)). Read the [limitations of version 1](docs/user/README.md#limitations-of-version-1) before you use it for anything important. Security issues: please report them privately (see [Contributing](CONTRIBUTING.md#security-issues)), not in a public issue.

## Related projects

[rathole](https://github.com/rathole-org/rathole), [frp](https://github.com/fatedier/frp) and [Pangolin](https://github.com/fosrl/pangolin) solve similar problems.

## License

[GNU Affero General Public License v3.0](LICENSE) or later.
