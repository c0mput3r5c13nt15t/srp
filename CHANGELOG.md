# Changelog

Versions follow [Semantic Versioning](https://semver.org). Gateway and proxy of the same version always work together.

## 1.2.0

**Update gateway and proxies together:** older versions do not understand the fragments of large UDP datagrams.

- UDP datagrams of any size are forwarded. Until now, those above about 1,400 bytes were dropped (BUG-7).
- Guide, Ansible role and automatic test for [VPN access with WireGuard](docs/user/wireguard.md).
- Higher TCP throughput with less CPU time: about 80 % more for downloads and 10 % more for uploads on a server with 4 cores ([benchmark](docs/benchmark.md)). The programs are also about 25 % smaller.
- One client address can have at most 128 TCP connections open at the same time, so that it cannot use up the gateway's memory. If many clients reach your gateway through one address (load balancer, CDN, rootless Docker), raise the new option [`max_connections_per_client`](docs/user/configuration.md#connections-per-client).
- Fixed: a proxy that was stopped while connecting could block its own restart for up to 30 s, because the gateway kept its port.

## 1.1.0

- Several HTTPS services can share one port: the gateway picks the proxy by the server name (SNI). New options `server_names` (proxy) and `allowed_server_names` (gateway), see the [user guide](docs/user/sni-routing.md). Update the gateway before you use `server_names`.
- Gateway and proxy can report tunnels, client connections, traffic and failed logins to a syslog server (`[syslog]`, [guide](docs/user/monitoring.md)).
- Fixed: the proxy kept running without a tunnel after the gateway had gone, if a client connection was half-closed at that moment.

## 1.0.0

First release.

- Expose TCP and UDP services of a private network through a gateway on a public server, over an encrypted QUIC tunnel.
- Gateway and proxies authenticate each other with Ed25519 keys.
- The gateway can limit which ports each proxy may expose.
- Monitoring with healthchecks.io-compatible heartbeats, logging to stdout and to a file.
- Deployment with systemd, Docker or Ansible.

Known limitations are listed in the [user guide](docs/user/README.md#limitations-of-version-1).
