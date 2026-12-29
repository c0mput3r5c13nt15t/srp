# Changelog

Versions follow [Semantic Versioning](https://semver.org). Gateway and proxy of the same version always work together.

## 1.2.0 (unreleased)

**Update gateway and proxies together:** older versions do not understand the fragments of large UDP datagrams.

- UDP datagrams of any size are forwarded. Until now, those above about 1,400 bytes were dropped (BUG-7).
- Guide, Ansible role and automatic test for [VPN access with WireGuard](docs/user/wireguard.md).

## 1.0.0

First release.

- Expose TCP and UDP services of a private network through a gateway on a public server, over an encrypted QUIC tunnel.
- Gateway and proxies authenticate each other with Ed25519 keys.
- The gateway can limit which ports each proxy may expose.
- Monitoring with healthchecks.io-compatible heartbeats, logging to stdout and to a file.
- Deployment with systemd, Docker or Ansible.

Known limitations are listed in the [user guide](docs/user/README.md#limitations-of-version-1).
