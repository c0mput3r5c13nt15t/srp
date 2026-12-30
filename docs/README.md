# SRP documentation

SRP (Secure Reverse Proxy) exposes self-hosted services to the internet through a small relay on a public server. The **gateway** runs on the public server; the **proxy** runs next to the application and connects out to the gateway through a QUIC tunnel.

```
Client ──TCP/UDP──▶ Gateway ◀══QUIC tunnel══▶ Proxy ──TCP/UDP──▶ Application
```

## For users

- [User guide](user/README.md): what SRP does, a local quick start, limitations
- [Installation](user/installation.md)
- [Deployment guide](user/deployment.md): from zero to a public service, step by step
- [Configuration reference](user/configuration.md)
- [Several HTTPS services on one port](user/sni-routing.md)
- [Authentication and keys](user/authentication.md)
- [Monitoring traffic with syslog](user/monitoring.md)
- [Running with systemd](user/systemd.md)
- [Running with Docker](user/docker.md)
- [Deploying with Ansible](user/ansible.md)
- [VPN access with WireGuard](user/wireguard.md)

## For developers

- Architecture documentation following [arc42](arc42/about-arc42.md):
  1. [Introduction and goals](arc42/01_introduction_and_goals.md)
  2. [Architecture constraints](arc42/02_architecture_constraints.md)
  3. [Context and scope](arc42/03_context_and_scope.md)
  4. [Solution strategy](arc42/04_solution_strategy.md)
  5. [Building block view](arc42/05_building_block_view.md)
  6. [Runtime view](arc42/06_runtime_view.md)
  7. [Deployment view](arc42/07_deployment_view.md)
  8. [Concepts](arc42/08_concepts.md)
  9. [Architecture decisions](arc42/09_architecture_decisions.md)
  10. [Quality requirements](arc42/10_quality_requirements.md)
  11. [Risks and technical debts](arc42/11_technical_risks.md)
  12. [Glossary](arc42/12_glossary.md)
- [Benchmark](benchmark.md): throughput and latency compared with rathole and frp
- Contributing: see `CONTRIBUTING.md` in the [repository](https://github.com/c0mput3r5c13nt15t/srp/blob/main/CONTRIBUTING.md)
