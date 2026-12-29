# Runtime View

## Overview

The most relevant runtime behavior is the establishment of a QUIC connection between the private proxy and the public gateway, followed by transparent forwarding to the internal application.

## Proxy registration and connection setup

1. The proxy reads its configuration.
2. It connects to the gateway via QUIC and checks the gateway's key against its config. If the key differs, the proxy stops with an error and sends nothing about itself.
3. It authenticates: it sends its name, the gateway answers with a random nonce, and the proxy signs the nonce together with a value derived from the TLS session (channel binding). The gateway checks the signature with the proxy's public key.
4. It sends a config request describing the service to be exposed.
5. The gateway checks that the proxy may expose this port (`allowed_ports`) and binds it (TCP or UDP).
6. If that worked, it confirms and starts forwarding. Otherwise it answers with the reason (e.g. port not allowed or already in use) and closes the connection.
7. If rejected, the proxy stops with an error. The whole handshake must finish within 10 seconds.

This creates the runtime contract between gateway and proxy.

## TCP flow

For TCP services:

1. the proxy connects to the gateway
2. the gateway binds a public TCP listener
3. for each client connection, the gateway opens a QUIC stream and sends one opening byte, so that the proxy learns about the client even if the application has to speak first
4. the proxy connects to the local application
5. data is forwarded in both directions until both have ended

If one side ends its direction normally, the other side sees a normal end. If a connection is reset, or the proxy cannot reach the application, the other side sees a reset. A truncated transfer therefore never looks complete.

This is suitable for typical web services and APIs.

## UDP flow

For UDP services:

1. the gateway binds a public UDP socket
2. the proxy forwards incoming datagrams to the local service
3. responses are relayed back through the same tunnel path

This supports datagram-based services such as game servers or custom UDP protocols.

## Monitoring flow

With a `[syslog]` section, gateway and proxy each report to a syslog server, independently of each other:

```mermaid
sequenceDiagram
    participant C as Client
    participant G as Gateway
    participant P as Proxy
    participant S as Syslog server
    P->>G: handshake
    G--)S: TUNNEL_UP
    P--)S: TUNNEL_UP
    C->>G: connection
    G->>P: QUIC stream 4
    Note over G,P: both count the bytes
    C->>G: end of connection
    G--)S: FLOW client=… flow=4
    P--)S: FLOW app=… flow=4
```

1. A flow (one TCP connection or one UDP session) is reported when it ends. Its number is the index of its QUIC stream, or the UDP client id. Both sides know it already, so nothing is added to the wire protocol.
2. Open flows appear in a summary per tunnel at a fixed interval.
3. An event is dropped and counted if the limit for its kind is used up. Otherwise it goes into a bounded queue. A background task sends it, so a slow or unreachable syslog server does not slow down forwarding.
4. On shutdown, the task has two seconds to send what is left.

A failed handshake is reported by the gateway, with the reason that the proxy is not told.

## Shutdown flow

Both gateway and proxy handle shutdown using cancellation tokens. They stop new work, close active connections, and finish cleanly before exiting.

## Summary

At runtime, the system behaves like a secure tunnel with a simple control flow: connect, validate, expose, and forward. The core runtime behavior is transparent forwarding of service traffic across the public/private boundary.
