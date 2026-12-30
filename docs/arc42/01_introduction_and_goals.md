# Introduction and Goals
Expose self-hosted apps from your home network to the internet via an external gateway server (hosted on a VPS).

+ Expose anything from a basic HTTP(S) endpoint to a game server using UDP
+ Fully transparent gateway server: TLS connections of clients only terminate at the application behind the proxy
+ Easy configuration and deployment
+ Minimal resources required by relay server
+ Monitor service health
+ Build open source with self-hosting at heart

## Requirements Overview
### Functional
#### Must have
+ Proxy UDP connections
+ Proxy TCP connections
+ Proxy HTTP + HTTPS connections
+ Secure authentication of proxies to gateway
+ Logging -> configurable
#### Should have
+ Monitoring via Healthchecks
#### Could have
+ Automatic TLS certificates (letsencrypt certbot)
+ IDS/IPS integration: monitoring of the forwarded traffic with syslog
+ Several HTTPS services on one port (SNI routing)
+ VPN access for users, with existing WireGuard clients
#### Won't have
+ Client application
+ Authentication of users at the gateway (chapter 9, decision 11)

### Non-Functional
#### Must have
+ Configuration via .toml config file
+ CLI interface
+ End-to-end TLS: HTTPS connections terminate at the application, neither at the gateway nor at the proxy
+ Usage documentation (Manpage for CLI)
+ Proxying is transparent to clients
#### Should have
+ Offer pre-built GNU/Linux binaries
+ Resilience to network interruptions
+ Low resource demand
+ Network performance (jitter, latency, throughput) comparable to competitors (rathole, frp)
+ High test coverage
+ Run as systemd-Service
#### Could have
+ Resilience to (D)DOS-Attacks
+ Offer docker images
+ Automatic deployment, e.g. with Ansible
#### Won't have
+ Fancy UI


## Status of the requirements

| Requirement | Priority | Status |
|---|---|---|
| Proxy TCP connections (incl. HTTP/HTTPS, end-to-end TLS) | Must | ✅ |
| Proxy UDP connections | Must | ✅ Datagrams of any size (since 1.2; chapter 9, decision 15) |
| Secure authentication of proxies to the gateway | Must | ✅ Ed25519 challenge-response bound to the TLS session. The proxy also verifies the gateway's key |
| Configurable logging | Must | ✅ stdout + optional log file |
| Configuration via TOML, CLI | Must | ✅ |
| Usage documentation | Must | ✅ [User guide](../user/README.md) (installation, deployment, configuration reference, systemd, Docker, Ansible, VPN); `--help` instead of a manpage |
| Monitoring via healthchecks | Should | ✅ healthchecks.io compatible |
| Pre-built GNU/Linux binaries | Should | ✅ CI publishes binaries for every version and every commit on `main` |
| Resilience to network interruptions | Should | ⚠️ Partly: the proxy exits with an error and is restarted by its supervisor (systemd, Docker); no built-in reconnect (BUG-8) |
| Low resource demand | Should | ✅ |
| Performance comparable to rathole/frp | Should | ⚠️ Partly: downloads (3.7 Gbit/s on a small server, 7.2 on a laptop) are at least as fast as with rathole with encryption and reach 85 to 100 % of frp; uploads (2.5 and 5.2 Gbit/s) reach 79 to 90 % and 61 to 71 % ([benchmark](../benchmark.md)) |
| High test coverage | Should | ✅ 92 % of all lines (chapter 8.7); unit tests, in-process e2e tests, network-namespace and Docker e2e |
| Run as systemd service | Should | ✅ [Guide](../user/systemd.md) with unit files |
| Docker images | Could | ✅ Published on `ghcr.io` for every version |
| Automatic deployment (Ansible) | Could | ✅ [Playbook](../user/ansible.md) for gateway and proxies |
| Several HTTPS services on one port | Could | ✅ since 1.1: SNI routing (chapter 9, decision 12) |
| Resilience to (D)DoS | Could | ⚠️ Partly: handshake timeout, limited pending handshakes, bounded UDP state, limited connections per client (SEC-4, SEC-6, SEC-12) |
| VPN access for users (project proposal) | Could | ✅ since 1.2: with a standard WireGuard server next to the proxy (chapter 9, decision 16; [guide](../user/wireguard.md)) |
| IDS/IPS integration | Could | ✅ since 1.1: gateway and proxy report connections, traffic and failed logins to a [syslog server](../user/monitoring.md) (chapter 9, decision 14). SRP does not detect or block attacks itself. |
| Automatic TLS certificates | Could | ❌ Not planned for v1 |

## Quality Goals

Ordered by priority. Resolve conflicts between them in this order. Chapter 10 has more scenarios.

| Priority | Quality goal | Scenario |
|---|---|---|
| 1 | **Security** | An attacker on the internet who knows the gateway's address and any proxy name, but has no private key, cannot make the gateway expose a port. They also cannot tell which proxy names exist. |
| 2 | **Reliability** | If the connection between proxy and gateway breaks, the proxy exits with an error and its supervisor restarts it. The tunnel is usable again within seconds after the network is back. A misbehaving client does not affect other clients or the tunnel. |
| 3 | **Performance** | Forwarding through the tunnel adds little latency and supports hundreds of simultaneous TCP connections per tunnel, with modest CPU and memory use on a small VPS. |

## Stakeholders
+ Product Owners/Developers - Deliver a working product according to specified requirements, good grade  
+ Lecturers - Adherence to pre-established software development methodology
+ Users - A secure and easy to use product
+ Contributors - Low bar of entry, good documentation, timely responses to requests

