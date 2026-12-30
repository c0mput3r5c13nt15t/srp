# Several HTTPS services on one port

Browsers expect HTTPS on port 443, but a gateway has only one port 443. With **SNI routing**, several proxies share it, and each service keeps its own host name:

```
                                          ┌─▶ Proxy "app" ──▶ app.example.com
Client ──▶ Gateway :443 ◀══ tunnels ══════┤
                                          └─▶ Proxy "www" ──▶ www.example.com
```

A TLS client names the server it wants in its first message (Server Name Indication, SNI). The gateway reads this name, picks the proxy and forwards everything unchanged, including that first message. It has no certificates and cannot read anything after it: TLS still ends at your application.

## Set it up

Point the DNS names of all services at the gateway. Then give each proxy the same `expose_addr` and `expose_port`, and its own `server_names`:

```toml
# proxy-app.toml                        # proxy-www.toml
[proxy]                                 [proxy]
name = "app"                            name = "www"
expose_addr = "0.0.0.0"                 expose_addr = "0.0.0.0"
expose_port = 443                       expose_port = 443
protocol = "tcp"                        protocol = "tcp"
server_names = ["app.example.com"]      server_names = ["www.example.com", "example.com"]
# …                                     # …
```

On the gateway, limit each proxy to its own names, so that one proxy cannot receive the clients of another:

```toml
[gateway.allowed_ports]
"app" = [443]
"www" = [443]

[gateway.allowed_server_names]
"app" = ["app.example.com"]
"www" = ["www.example.com", "example.com"]
```

The folder [`examples/sni/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/examples/sni) contains a complete local example.

## Rules

- **Names** are host names or wildcards. As in certificates, `*.example.com` covers `app.example.com`, but neither `example.com` nor `a.b.example.com`. An exact name wins over a wildcard. Write international names in their `xn--` form.
- **Each name belongs to one proxy.** A second proxy that asks for it is rejected with `the server name … is already in use on this port`. After a lost connection, a restarted proxy can get this message until the gateway has noticed that the old tunnel is gone (up to 30 s). Its supervisor simply tries again.
- **A port is either shared or not.** A proxy without `server_names` needs the whole port for itself.
- **Clients without a matching name** are disconnected with the TLS alert `unrecognized_name`. That includes clients that connect to the IP address, because they send no name.
- **Only TLS over TCP** can be shared. Plain HTTP and protocols that start without encryption (such as SMTP with STARTTLS) contain no SNI, and neither does UDP, so HTTP/3 is not possible on a shared port. Browsers then use HTTP/2.
- **Update the gateway first.** A gateway of version 1.0 does not know `server_names` and would give the proxy the whole port.

## Certificates

Each application obtains its own certificate. The TLS-ALPN-01 challenge works through the shared port 443 without further setup, and Caddy, for example, uses it automatically. The HTTP-01 challenge needs port 80, which only one proxy can expose.

## Alternative: one web server for everything

If all services are in the same network, you can also expose port 443 with a single proxy (without `server_names`) and let a web server such as Caddy or nginx distribute the requests. It holds all certificates and can serve port 80 for all names, too. SNI routing is the better choice if the services are in different networks or should not depend on a common web server.

## Encrypted Client Hello (ECH)

With ECH ([RFC 9849](https://www.rfc-editor.org/rfc/rfc9849.html)), a client encrypts the name it wants. The gateway then only sees a replacement, the *public name*, and cannot route by the real one.

**You decide whether this happens.** A client can only encrypt the name if it has found an ECH key for the domain, normally in the domain's DNS records ([RFC 9848](https://www.rfc-editor.org/rfc/rfc9848.html)). Without a key, it sends the real name as usual. Many browsers then add a dummy ECH extension, which does no harm.

To check a domain, look for `ech=` in its HTTPS record. No output, or output without `ech=`, means that ECH is off:

```bash
dig +short HTTPS app.example.com
```

If ECH is on for one of your domains, there are two solutions:

1. **Turn it off** (recommended). Remove the ECH key from the DNS record. Caddy and nginx use ECH only if you configure it (`ech` in Caddy, `ssl_ech_file` in nginx). [Cloudflare](https://developers.cloudflare.com/ssl/edge-certificates/ech/) turns it on by default for zones on the free plan; the switch is under *Edge Certificates*. The name of the service is then visible on the network, as with any HTTPS site without ECH.
2. **Route by the public name.** Choose a different public name for each proxy and add it to that proxy's `server_names`, for example `["app.example.com", "ech-app.example.com"]`. Clients with and without ECH then reach the same proxy. If several services use the same public name, they must be behind the same proxy, and the web server there holds the ECH key and distributes the requests.

A proxy that exposes a whole port is not affected by ECH: the gateway does not read the names there.

## Troubleshooting

Start the gateway with `--debug`. It logs why it could not route a client:

| Message | Cause |
|---|---|
| `no proxy for the server name …` | No connected proxy has this name in `server_names`. If you do not know the name, it can be the public name of ECH. |
| `the client sent no server name` | The client connected to the IP address, or it is very old. |
| `not a valid TLS ClientHello` | The client does not speak TLS, for example plain HTTP. |
| `no TLS ClientHello in time` | The client sent nothing for 10 s. Port scanners do this. |
