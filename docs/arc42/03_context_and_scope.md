# Context and Scope

## Context

The project addresses a common self-hosting problem: how to expose a service running in a private network to the internet without exposing the service host directly. The system provides a secure relay architecture in which a public gateway forwards traffic to a private proxy, which then forwards it to the local application.

The system consists of:

- a public relay on an external host (for example a VPS)
- a private proxy close to the service
- a QUIC tunnel between both endpoints
- the internal application that is being exposed

## Actors and systems

### External client

An external user or system connects to the public endpoint exposed by the gateway.

### Gateway

The gateway runs on the public side. It accepts connections from proxies, validates the requested exposure, and forwards traffic to the appropriate local service.

### Proxy

The proxy runs in the private network next to the service. It connects to the gateway, registers the service exposure configuration, and forwards traffic to the internal application.

### Internal application

The actual service being exposed, such as a web service, API, or UDP-based service.

### Monitoring systems

Optional and run by the operator: a healthchecks.io-compatible service that learns whether SRP is running, and a syslog server that receives events about the forwarded traffic. From there, an intrusion detection system or a tool such as fail2ban can use them.

## Business and technical motivation

The project is designed for users who want to:

- expose self-hosted services without opening ports directly on the private network
- keep services running behind NAT or home-network boundaries
- avoid per-service public IP requirements
- operate a simple, self-hosted relay system

## In scope

- public relay on a VPS or other reachable host
- outbound connection from private proxy to public gateway
- encrypted communication between gateway and proxy
- TCP and UDP forwarding
- explicit IP/port mapping
- several TLS services on one port, told apart by their configured server names (SNI)
- configuration-driven deployment
- transparent forwarding of traffic
- reporting forwarded traffic (addresses, sizes, times) to a syslog server
- carrying a WireGuard VPN whose server runs next to the proxy (chapter 9, decision 16)

## Out of scope

- application-specific routing logic, e.g. by HTTP path or header
- user management and authentication of users (the application does that; chapter 9, decision 11)
- multi-tenant cloud relay platform features
- advanced service discovery
- protocol translation
- inspecting traffic, or detecting and blocking attacks
- managed SaaS gateway functionality

## Scope boundaries

The system is a reverse-proxy and tunneling solution. It focuses on exposing private services through a relay without modifying the service itself. It is not intended to replace a full API gateway, ingress controller, or hosted cloud reverse-proxy platform.

## Summary

The project solves the problem of secure service exposure from private environments through a lightweight relay model. The scope is intentionally limited to tunnel-based forwarding and forwarding infrastructure, not to broader platform features.
