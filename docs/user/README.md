# User guide

SRP (Secure Reverse Proxy) makes a service in a private network reachable from the internet, without opening any port in that network. It has two components:

- **Gateway** (`srp_gateway`) runs on a public server, for example a small VPS. It accepts tunnels from proxies and opens the ports they ask for.
- **Proxy** (`srp_proxy`) runs next to your application. It connects *out* to the gateway, so it works behind NAT and firewalls.

```
Client ──TCP/UDP──▶ Gateway ◀══QUIC tunnel══▶ Proxy ──TCP/UDP──▶ Application
         (internet)    (VPS)                   (private network)
```

A client connects to the **exposed port** on the gateway. The gateway forwards the bytes unchanged through the **tunnel** (one QUIC connection per proxy) to the proxy, which passes them on to the application. If you want HTTPS, terminate TLS in your application or in a web server in front of it; the gateway only sees encrypted bytes.

Each proxy exposes **one** port, for TCP or UDP. To expose several services, run one proxy per service. They can share a host and a gateway, and HTTPS services can also [share a port](sni-routing.md).

## Contents

| Page | What it covers |
|---|---|
| [Installation](installation.md) | Download or build the binaries, open the firewall |
| [Deployment guide](deployment.md) | Step by step: gateway on a VPS, proxy at home, first test |
| [Configuration reference](configuration.md) | Every option of the config files, command line flags, environment |
| [Several HTTPS services on one port](sni-routing.md) | SNI routing, and what to do about Encrypted Client Hello |
| [Authentication and keys](authentication.md) | Generate, install and rotate the proxy keys |
| [Monitoring traffic](monitoring.md) | Events for a syslog server, examples for rsyslog and fail2ban |
| [Running with systemd](systemd.md) | Unit files, restarts, logs |
| [Running with Docker](docker.md) | Images and a Compose example |
| [Deploying with Ansible](ansible.md) | Install gateway and proxies on several hosts automatically |
| [VPN access with WireGuard](wireguard.md) | Make services reachable for registered devices only |

## Try it locally

You can run everything on one machine to see how it works. You need a Rust toolchain (1.88 or newer). From the repository root:

```bash
# 1. An application: here a small web server on port 5201
python3 -m http.server 5201 --bind 127.0.0.1 &

# 2. The gateway, listening for proxies on 127.0.0.1:7000 (UDP, QUIC)
cargo run -p srp_gateway -- -c examples/tcp/gateway.toml -v &

# 3. The proxy: exposes the application on the gateway's port 8080
cargo run -p srp_proxy -- -c examples/tcp/proxy.toml -v &

# 4. A client
curl http://127.0.0.1:8080/
```

The example configs use the sample keys in `examples/keys/`. They are public, so use them **only** for local tests. For a real deployment, generate your own (see [Authentication and keys](authentication.md)).

The example configs also contain a `[healthchecks]` section with a placeholder URL. The warnings about failed healthchecks pings are expected; remove the section if they bother you.

## Limitations of version 1

Know these before you rely on SRP (details in [arc42 chapter 11](../arc42/11_technical_risks.md)):

- **Exposed ports are public.** SRP does not authenticate the users of your service. Use the login of the application, and treat it as if it were directly on the internet, or allow access only through a [VPN](wireguard.md).
- **Only the tunnel is encrypted by SRP.** Traffic that your application does not encrypt, such as plain HTTP, is readable on the gateway and on the way to the client. Use HTTPS, or a [VPN](wireguard.md).
- **A proxy may expose any port** on the gateway unless you limit it with [`allowed_ports`](configuration.md#gateway) and `allowed_server_names` (SEC-5).
- **The proxy does not reconnect by itself** (BUG-8). It exits when the tunnel is lost; let systemd or Docker restart it (both guides configure that).
- **IPv4 only** (TD-6). All addresses in the config files are IPv4 addresses, not host names.
