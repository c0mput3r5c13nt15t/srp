# Configuration reference

Each component reads one TOML file, given with `-c/--config`. The gateway learns everything else from its proxies: each proxy tells the gateway which port to expose and for which protocol. There is no service discovery; all addresses are written down explicitly.

Unknown keys are ignored, so check the spelling if an option seems to have no effect.

## Paths

Relative paths in a config file (keys, log file) are resolved against the **working directory of the process**, *not* against the location of the config file. Use absolute paths, or start the binary from a fixed directory. The [systemd units](systemd.md) use `WorkingDirectory=/etc/srp`, the [Docker images](docker.md) use `/app`.

## Gateway

```toml
[gateway]
bind_addr = "0.0.0.0"     # address to listen on for proxies
bind_port = 7000          # UDP port for the QUIC tunnels
max_connections_per_client = 128  # optional: TCP connections per client address
private_key = "keys/gateway.pem"  # the gateway's Ed25519 private key (PEM, PKCS#8)

# One entry per proxy: name = path of its public key (PEM)
[gateway.pubkeys]
"web"  = "keys/web.pub.pem"
"game" = "keys/game.pub.pem"

# Optional: the ports each proxy may expose
[gateway.allowed_ports]
"web" = [80, 443]

# Optional: the server names each proxy may use on shared ports
[gateway.allowed_server_names]
"web" = ["www.example.com", "*.apps.example.com"]

[logging]                 # optional
log_file = "/var/log/srp/gateway.log"
log_level = "info"

[healthchecks]            # optional
url = "https://hc-ping.com/<uuid>"
interval = 60

[syslog]                  # optional
server = "127.0.0.1:514"
```

| Key | Type | Required | Meaning |
|---|---|---|---|
| `gateway.bind_addr` | IPv4 address | yes | Local address on which the gateway accepts tunnels. `0.0.0.0` means all interfaces. |
| `gateway.bind_port` | port | yes | UDP port for the tunnels (QUIC). Open it in the firewall. |
| `gateway.private_key` | path | yes | The gateway's own private key, which identifies it to the proxies. See [Authentication and keys](authentication.md). |
| `gateway.pubkeys` | table name → path | yes | The proxies that may connect. The key is the proxy's `name`, the value the path of its Ed25519 public key. Only these proxies can log in. |
| `gateway.allowed_ports` | table name → list of ports | no | The ports a proxy may expose, for TCP and UDP. A proxy **without an entry may expose any port**; an empty list allows none. Every name must also be in `gateway.pubkeys`. |
| `gateway.allowed_server_names` | table name → list of server names | no | The `server_names` a proxy may use. A wildcard also allows every name it covers. A proxy with an entry **must** set `server_names`; it cannot expose a whole port, nor UDP. A proxy without an entry may use any name. Every proxy must also be in `gateway.pubkeys`. |
| `gateway.max_connections_per_client` | number | no (`128`) | TCP connections that one client address may have open at the same time, over all exposed TCP ports. Further ones are closed at once. `0` turns the limit off. Connections from the gateway host itself (`127.0.0.0/8`) are not limited. See [below](#connections-per-client). |

### Connections per client

The gateway buffers up to about 3 MB for each client that reads more slowly than the application sends. The limit keeps one client from using up the gateway's memory with many connections. A browser opens fewer than ten connections per server, so 128 is enough for an office behind one address.

Raise the limit or turn it off if many clients reach the gateway **through one address**, for example:

- a load balancer or CDN in front of the gateway
- Docker setups in which the container sees the address of the Docker network instead of the client's (rootless Docker, Docker Desktop)

The gateway logs a warning the first time it closes a connection for this reason.

All key files are read once at startup. If one of them is missing or invalid, the gateway does not start. To add or remove a proxy, edit the table and restart the gateway.

## Proxy

```toml
[proxy]
name = "web"                      # must match a key in the gateway's [gateway.pubkeys]
gateway_addr = "203.0.113.10"     # public IPv4 address of the gateway
gateway_port = 7000               # the gateway's bind_port
gateway_pubkey = "keys/gateway.pub.pem"  # the gateway's public key (PEM)
app_addr = "127.0.0.1"            # where the application listens
app_port = 8000
expose_addr = "0.0.0.0"           # address on the gateway host to open
expose_port = 443                 # port on the gateway host to open
protocol = "tcp"                  # "tcp" or "udp"
server_names = ["www.example.com"]  # optional: share the port, see below
private_key = "keys/web.pem"      # the proxy's Ed25519 private key (PEM, PKCS#8)

[logging]                         # optional
log_file = "/var/log/srp/proxy-web.log"
log_level = "info"

[healthchecks]                    # optional
url = "https://hc-ping.com/<uuid>"
interval = 60

[syslog]                          # optional
server = "127.0.0.1:514"
```

| Key | Type | Required | Meaning |
|---|---|---|---|
| `proxy.name` | string, 1 to 128 bytes | yes | Name of this proxy. The gateway looks up the public key under this name. |
| `proxy.gateway_addr` | IPv4 address | yes | Address of the gateway. Host names are not supported. |
| `proxy.gateway_port` | port | yes | The gateway's `bind_port`. |
| `proxy.gateway_pubkey` | path | yes | The gateway's public key. The proxy refuses any gateway with another key. |
| `proxy.app_addr` | IPv4 address | yes | Address of the application, as seen from the proxy host. |
| `proxy.app_port` | port | yes | Port of the application. |
| `proxy.expose_addr` | IPv4 address | yes | Address **on the gateway host** where clients connect. `0.0.0.0` for all interfaces; `127.0.0.1` makes the service reachable only on the gateway host itself (useful behind a local web server). |
| `proxy.expose_port` | port | yes | Port **on the gateway host** where clients connect. |
| `proxy.protocol` | `"tcp"` or `"udp"` | yes | Protocol of the application, and therefore of the exposed port. |
| `proxy.server_names` | list of host names | no | Share `expose_port` with other proxies and receive only the TLS clients that ask for one of these names. Wildcards such as `*.example.com` are allowed. Needs `protocol = "tcp"`. Without it, the proxy gets the whole port. See [Several HTTPS services on one port](sni-routing.md). |
| `proxy.private_key` | path | yes | The proxy's private key. See [Authentication and keys](authentication.md). |

The proxy sends `expose_addr`, `expose_port`, `protocol` and `server_names` to the gateway when it connects. The gateway opens the port before it confirms, so a mistake shows up immediately. For example, if the port is already in use:

```
Error: gateway rejected the config request

Caused by:
    rejected by gateway: cannot expose 0.0.0.0:80/tcp: Address already in use (os error 98)
```

The port stays open while the tunnel exists and is closed when the proxy disconnects. A shared port is closed when its last proxy disconnects.

## Logging (both components, optional)

Both components always log to standard output. The `[logging]` section adds a log file.

| Key | Type | Required | Meaning |
|---|---|---|---|
| `logging.log_file` | path | yes, if the section exists | File to append log messages to. It is created if it does not exist; its directory must exist. |
| `logging.log_level` | `off`, `error`, `warn`, `info`, `debug`, `trace` | no (default `warn`) | Level for the **file**. Case does not matter. |

The level for standard output is set on the command line (see below), independently of the file.

Each line looks like this:

```
2026-12-11T02:10:28Z INFO listening on 0.0.0.0:80/tcp (srp_gateway)
```

## Healthchecks (both components, optional)

SRP can report its state to a [healthchecks.io](https://healthchecks.io) compatible service (also self-hosted). Create one check per component and put its ping URL in the config:

| Key | Type | Required | Meaning |
|---|---|---|---|
| `healthchecks.url` | URL | yes, if the section exists | Ping URL of the check, without a trailing suffix. |
| `healthchecks.interval` | seconds | no (default `60`) | Time between two heartbeats. Set the check's period to the same value. |

What is sent:

| When | Ping | Body |
|---|---|---|
| At startup and then every `interval` seconds | `<url>` (success) | – |
| On a clean stop (SIGINT/SIGTERM) | `<url>/log` | `srp_gateway stopped` / `srp_proxy stopped` |
| When the component fails | `<url>/fail` | the error, e.g. `srp_proxy failed: …` |

Each ping is tried up to three times. A failed ping only produces a warning; SRP keeps running. The URL contains a secret, so SRP keeps it out of its logs. Do not commit real ping URLs to a repository.

Instead of the config section you can set the environment variable `HEALTHCHECKS_URL` (then the interval is 60 s). If both are set, the config file wins.

## Syslog (both components, optional)

Reports tunnels, client connections, traffic and failed logins to a syslog server. The [monitoring guide](monitoring.md) explains the events and shows how to use them.

```toml
[syslog]
server = "127.0.0.1:514"
```

| Key | Type | Required | Meaning |
|---|---|---|---|
| `syslog.server` | IP address and port | yes, if the section exists | The syslog server. Host names are not supported. |
| `syslog.transport` | `"udp"` or `"tcp"` | no (default `"udp"`) | How messages are sent: one per datagram (RFC 5426), or over a connection with octet counting (RFC 6587). Both are unencrypted. |
| `syslog.facility` | `user`, `daemon`, `auth`, `authpriv`, `local0` to `local7` | no (default `"daemon"`) | Category under which the server files the messages. |
| `syslog.flows` | boolean | no (default `true`) | Send a `FLOW` event for every client connection or UDP session that has ended. |
| `syslog.summary_interval` | seconds | no (default `300`) | Time between two `SUMMARY` events of a tunnel. `0` turns them off. |
| `syslog.max_messages_per_minute` | number, at least 1 | no (default `300`) | Limit against floods. It applies separately to `FLOW`, to `HANDSHAKE_FAILED` and to all other events. What exceeds it is counted and reported. |

The `[logging]` section and the command line flags do not affect these events.

## Command line

```
srp_gateway -c <CONFIG_FILE> [-q | -v | -d]
srp_proxy   -c <CONFIG_FILE> [-q | -v | -d]
```

| Flag | Meaning |
|---|---|
| `-c`, `--config <CONFIG_FILE>` | Config file (required) |
| `-q`, `--quiet` | Only print errors |
| *(none)* | Print errors and warnings |
| `-v`, `--verbose` | Also print informational messages (recommended for services) |
| `-d`, `--debug` | Also print debug messages |
| `-h`, `--help` | Show help |
| `-V`, `--version` | Show the version |

`-q`, `-v` and `-d` are mutually exclusive.

## Exit codes

| Code | Meaning |
|---|---|
| `0` | Stopped by SIGINT (Ctrl+C) or SIGTERM |
| `1` | Error: invalid config or key, port in use, authentication failed, gateway rejected the request, tunnel lost, … The reason is printed on standard error. Once the config is loaded, it is also sent as a healthchecks `fail` ping. |
| `2` | Invalid command line |

## Limits

| What | Value |
|---|---|
| Proxy name | 1 to 128 bytes |
| Concurrent TCP connections per tunnel | 4096 |
| UDP clients per tunnel | 4096; a client is forgotten after 120 s without traffic, or when a new client needs its place |
| UDP datagram size | 65,507 bytes, the maximum of UDP. Datagrams above 1,406 bytes (less on narrow paths) are split inside the tunnel, which costs some speed. |
| Shared ports | A client must send its TLS `ClientHello` (at most 16 KiB) within 10 s. At most 1024 clients per port may be in this phase; further ones wait. |
| Handshake | must finish within 10 s, otherwise the gateway closes the connection |

## Examples

The repository contains working examples:

- [`examples/tcp/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/examples/tcp): TCP service, gateway and proxy on one host
- [`examples/udp/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/examples/udp): UDP service
- [`examples/sni/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/examples/sni): two HTTPS services on one port
- [`examples/logging/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/examples/logging): gateway with a log file
- [`examples/syslog/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/examples/syslog): gateway and proxy that report to a syslog server
- [`testing/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/testing): gateway with a TCP and a UDP proxy in separate networks (Docker Compose)
