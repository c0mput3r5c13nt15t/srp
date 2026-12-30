# Runtime View

## Overview

The most relevant runtime behavior is the establishment of a QUIC connection between the private proxy and the public gateway, followed by transparent forwarding to the internal application.

## Proxy registration and connection setup

1. The proxy reads its configuration.
2. It connects to the gateway via QUIC and checks the gateway's key against its config. If the key differs, the proxy stops with an error and sends nothing about itself.
3. It authenticates: it sends its name, the gateway answers with a random nonce, and the proxy signs the nonce together with a value derived from the TLS session (channel binding). The gateway checks the signature with the proxy's public key.
4. It sends a config request describing the service to be exposed.
5. The gateway checks that the proxy may expose this port (`allowed_ports`) and use these server names (`allowed_server_names`). It binds the port (TCP or UDP) or, if the request contains server names, joins the proxies that already share it.
6. If that worked, it confirms and starts forwarding. Otherwise it answers with the reason (e.g. port not allowed, port or server name already in use) and closes the connection.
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

## TCP flow on a shared port (SNI routing)

If proxies have configured `server_names`, step 3 of the TCP flow is preceded by the choice of the proxy:

```mermaid
sequenceDiagram
    participant C as Client
    participant G as Gateway
    participant P as Proxy "app"
    participant A as Application
    C->>G: TCP connection, TLS ClientHello (SNI: app.example.com)
    G->>G: read the server name, find the proxy
    G->>P: new QUIC stream: opening byte, then the ClientHello, unchanged
    P->>A: TCP connection, ClientHello
    A-->>C: TLS handshake and data, end-to-end (not readable for gateway and proxy)
```

- An exact name wins over a wildcard. The gateway asks no proxy; it only looks at the names the proxies have registered.
- If no proxy has the name, or the client sent none, the gateway answers with the TLS alert `unrecognized_name` and closes the connection. Clients that do not speak TLS, or send no complete `ClientHello` within 10 s, are disconnected.
- The port is opened for the first proxy and closed when the last one leaves. A proxy that leaves gives its names back; clients of the other proxies are not affected.
- With Encrypted Client Hello, the gateway sees only the public name (chapter 9, decision 13).

## UDP flow

For UDP services:

1. the gateway binds a public UDP socket
2. the proxy forwards incoming datagrams to the local service
3. responses are relayed back through the same tunnel path

A datagram that does not fit into one QUIC packet is split into fragments and put together on the other side before it is forwarded (chapter 9, decision 15):

```mermaid
sequenceDiagram
    participant C as Client
    participant G as Gateway
    participant P as Proxy
    participant A as Application
    C->>G: UDP, 1,452 bytes
    G->>P: fragment 1 of 2
    G->>P: fragment 2 of 2
    P->>A: UDP, 1,452 bytes
```

If a fragment is lost, the whole datagram is lost, as with any UDP packet.

This supports datagram-based services such as game servers or custom UDP protocols.

## VPN flow

For access through a VPN, the application behind a UDP proxy is a WireGuard server (chapter 9, decision 16):

1. the WireGuard app on the user's device sends its handshake to the exposed port of the gateway
2. gateway and proxy forward it like any other UDP datagram; the WireGuard server recognises the device by its key, and stays silent if it does not know the key
3. the device and the WireGuard server exchange encrypted packets through SRP, and the server passes the content on to the services

The gateway takes part in steps 1 to 3 without any key of the VPN.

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
