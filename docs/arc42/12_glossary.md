# Glossary

## Gateway

The public-side relay component (`srp_gateway`) that accepts proxy connections and exposes services through configured ports.

## Proxy

The private-side component (`srp_proxy`) that connects to the gateway and forwards traffic to the local application.

## Client

An external user or system that connects to a port exposed by the gateway, e.g. a web browser or a game client. Not to be confused with the proxy.

## Application

The private service that is exposed through srp, e.g. a web server or a game server. It runs next to the proxy and needs no changes to be used with srp.

## Flow

One TCP connection or one UDP session of a client. A UDP session is all datagrams to and from one client address until there has been no traffic for 120 seconds.

## Event

A message to the syslog server about a tunnel, a flow or a failed login. Not to be confused with the log.

## Syslog

A standard (RFC 5424) for sending log messages to a central server.

## Exposed port

The public TCP or UDP port the gateway opens on behalf of a proxy (`expose_addr`/`expose_port` in the proxy config).

## Shared port

An exposed TCP port that several proxies use together. The gateway tells their clients apart by the server name.

## Server name (SNI)

The host name a TLS client sends unencrypted in its first message, the `ClientHello` (Server Name Indication). A proxy registers the names of its application with `server_names`.

## Encrypted Client Hello (ECH)

A TLS extension with which a client encrypts the server name. An observer, including the gateway, sees only the *public name* that the domain's owner has chosen.

## Proxy name

The name a proxy authenticates with. The gateway maps it to the proxy's public key in `[gateway.pubkeys]`.

## Nonce

A random 32-byte challenge the gateway sends to a proxy during authentication. The proxy proves its identity by signing it.

## Channel binding

A value both sides derive from their TLS session. The proxy signs it together with the nonce, so a signature is only valid within one connection.

## Reverse proxy

A pattern in which traffic arriving at a public endpoint is forwarded to a private service without exposing that service directly.

## QUIC

A modern transport protocol used for encrypted and low-latency communication between gateway and proxy.

## TCP

Transmission Control Protocol, used for connection-oriented stream-based communication.

## UDP

User Datagram Protocol, used for datagram-based communication.

## Tunnel

The encrypted QUIC connection between a proxy and the gateway. It carries the traffic of all clients of this proxy.

## Public relay

The externally reachable infrastructure used to connect internet clients to private services.

## Private service

The service running in a local or private network and not directly exposed to the internet.

## MTU

Maximum transmission unit: the largest packet a network path can carry, 1,500 bytes on most of the internet.

## Fragment

One part of a UDP datagram that is too large for a single QUIC packet. The other side of the tunnel puts the fragments together.

## VPN

Virtual private network: gives a user's device access to a private network through an encrypted connection.

## WireGuard

A widely used VPN protocol based on UDP. Its standard server and apps can be used with srp; they are not part of it.
