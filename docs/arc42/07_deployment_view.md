# Deployment View

## Overview

The deployment model is intentionally simple and self-hosted. The project separates the public relay from the private side, with the gateway deployed on a public server and the proxy deployed near the internal service.

## Typical topology

```text
External client
      |
      v
Public gateway (VPS)
      |
      | QUIC tunnel
      v
Private proxy
      |
      v
Internal service
```
## Public side

The gateway runs on a public server or VPS and is responsible for:

- listening on a public address
- accepting proxy connections
- validating requested exposure
- exposing TCP or UDP ports

## Private side

The proxy runs in the private network and is responsible for:

- establishing outbound connectivity to the gateway
- registering the service configuration
- forwarding traffic to the local app

## Deployment variants

### Single service deployment

A common deployment is:

- one public gateway
- one private proxy
- one internal application

This is the baseline model for exposing a service behind NAT.

### Multiple services

Multiple services can be exposed by running multiple proxies or by assigning multiple public ports. The architecture supports this as long as ports and exposure configuration remain explicit.

HTTPS services can also share one public port, usually 443. Each proxy then names the host names of its service, and the gateway tells the clients apart by SNI. The services can be in different private networks. See the [user guide](../user/sni-routing.md).

### UDP deployment

The same topology can be used for UDP services, with the gateway binding a public UDP socket and relaying datagrams to the local application.

### VPN deployment

A WireGuard server on the proxy host is the application of a UDP proxy. Users reach all services on that host through one exposed port, with the standard WireGuard apps:

```mermaid
flowchart LR
    device["Device with<br/>WireGuard app"] -- "UDP 51820" --> gw
    subgraph public["Public server (VPS)"]
        gw[srp_gateway]
    end
    subgraph private["Proxy host"]
        px[srp_proxy] -- "UDP 51820" --> wg["WireGuard server"] --> services([Services])
    end
    gw <== "QUIC tunnel" ==> px
```

See the [guide](../user/wireguard.md). The Ansible playbook can install the server.

## Configuration model

Both components are configured via TOML files. The configuration defines:

- bind addresses and ports
- gateway connection details
- keys: each side has its own private key and knows the public key of the other side
- local application target
- public exposure target
- optionally, the server names for which a proxy receives clients on a shared port
- optionally, which ports and server names each proxy may expose
- optionally, how many TCP connections one client address may have open
- protocol type
- optionally, a syslog server for events about the forwarded traffic

## Packaging and operation

| Option | Description | Guide |
|---|---|---|
| Linux binaries | Built by CI for every version tag (`release.yml`), and as a prerelease for every commit on `main` | [Installation](../user/installation.md) |
| systemd service | `deploy/systemd/`: `srp_gateway.service` and the template `srp_proxy@.service` (one instance per exposed service). Unprivileged user, sandboxed; the proxy is restarted after network interruptions. | [systemd](../user/systemd.md) |
| Docker images | `srp_*/Dockerfile`: multi-stage build, slim Debian runtime, non-root user. Published on `ghcr.io` for every version. Compose files for each host in `deploy/docker/`. | [Docker](../user/docker.md) |
| Ansible playbook | `deploy/ansible/`: installs gateway and proxies with the systemd units, creates the keys on their hosts and exchanges the public keys. Optionally sets up a WireGuard server. | [Ansible](../user/ansible.md) |

The gateway needs one UDP port for the tunnel (QUIC, `bind_port`) plus the exposed ports. The proxy only needs outbound UDP to the gateway; no inbound port is opened in the private network. If syslog is used, each component also connects to its syslog server; because that connection is not encrypted, the server should be on the same host or in a trusted network.

## Summary

The deployment view reflects the main design idea of the project: keep the service private, host the relay publicly, and connect both through a secure tunnel. This creates a lightweight and understandable self-hosted deployment model.
