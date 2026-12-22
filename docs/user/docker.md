# Running with Docker

There is one image per component, published for every version: `ghcr.io/c0mput3r5c13nt15t/srp_gateway` and `ghcr.io/c0mput3r5c13nt15t/srp_proxy`. The Compose files below build the images from the repository instead (`srp_gateway/Dockerfile`, `srp_proxy/Dockerfile`).

| Property | Value |
|---|---|
| Base image | `debian:bookworm-slim` (about 100 MB) |
| User | `srp`, uid 10001 (not root) |
| Working directory | `/app`; relative paths in the config are resolved from here |
| Default command | `-c /app/gateway.toml` or `-c /app/proxy.toml` |
| Stop signal | SIGTERM (`docker stop`) gives a clean shutdown and exit code 0 |

## Build

From the repository root:

```bash
docker build -f srp_gateway/Dockerfile -t srp_gateway .
docker build -f srp_proxy/Dockerfile   -t srp_proxy .
```

## Docker Compose

Ready-to-use Compose files are in [`deploy/docker/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/deploy/docker), one for each host. Both build the image from the repository, so clone it on both hosts.

### Gateway (public server)

[`deploy/docker/gateway/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/deploy/docker/gateway) contains `compose.yml` and `gateway.toml`.

1. Put the public key of each proxy in `deploy/docker/gateway/keys/` and list it in `gateway.toml`. Put the gateway's own private key there as `gateway.pem`, readable for the container user (`sudo chown 10001 keys/gateway.pem`).
2. In `compose.yml`, publish the tunnel port (`7000/udp`) and **every port that your proxies expose**, with the right protocol. The gateway opens the exposed ports inside its container, so Docker must forward them.
3. Start it:

```bash
cd deploy/docker/gateway
docker compose up -d --build
docker compose logs -f
```

```yaml
    ports:
      - "7000:7000/udp"   # tunnels (bind_port)
      - "80:80/tcp"       # exposed by proxy "web"
      - "27015:27015/udp" # exposed by another proxy, e.g. a game server
```

In the container, `bind_addr` and each proxy's `expose_addr` should be `0.0.0.0`. To make an exposed port reachable only on the gateway host, restrict the published port instead: `"127.0.0.1:80:80/tcp"`.

Exposing ports below 1024 works although the container does not run as root: Docker allows unprivileged ports inside a container's own network namespace. With `network_mode: host` that does not apply; then only ports from 1024 up work.

### Proxy (private side)

[`deploy/docker/proxy/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/deploy/docker/proxy) contains `compose.yml`, which runs the proxy next to an example application (nginx), and `proxy.toml`.

1. Copy the proxy's private key to `deploy/docker/proxy/keys/web.pem` and make it readable for the container user:

   ```bash
   sudo chown 10001 keys/web.pem
   sudo chmod 0400  keys/web.pem
   ```

   Put the gateway's public key next to it as `gateway.pub.pem`.

2. In `proxy.toml`, set `gateway_addr` to the public IPv4 address of the gateway.
3. Replace the `app` service with your own application. The proxy needs the application's **IPv4 address** (host names are not supported yet), so `compose.yml` gives it a fixed address in its own network.
4. Start it:

```bash
cd deploy/docker/proxy
docker compose up -d --build
```

The proxy uses `restart: unless-stopped`: when the tunnel is lost, it exits and Docker starts it again.

If the application runs directly on the host instead of in a container, use `network_mode: host` for the proxy and `app_addr = "127.0.0.1"`.

## Without Compose

```bash
docker run -d --name srp_proxy --restart unless-stopped \
  -v "$PWD/proxy.toml:/app/proxy.toml:ro" \
  -v "$PWD/keys:/app/keys:ro" \
  srp_proxy
```

Command line flags replace the default command, so repeat `-c`:

```bash
docker run … srp_proxy -c /app/proxy.toml --verbose
```

## Healthchecks

Pass the ping URL as an environment variable instead of writing it into the config (see [configuration](configuration.md#healthchecks-both-components-optional)):

```yaml
    environment:
      HEALTHCHECKS_URL: https://hc-ping.com/<uuid>
```

## Test setup

[`testing/compose.yml`](https://github.com/c0mput3r5c13nt15t/srp/blob/main/testing/compose.yml) runs a complete setup on one host: a gateway, a TCP and a UDP proxy in a separate network, and two applications. It is meant for testing, not as a template:

```bash
cd testing
docker compose up --build
curl http://127.0.0.1:8080/              # TCP through the tunnel
echo hi | nc -u -w1 127.0.0.1 8081       # UDP through the tunnel
```

Note: Docker isolates Compose projects from each other. If you run `deploy/docker/gateway` and `deploy/docker/proxy` on the **same** host for a test, the proxy cannot reach the gateway through the host's IP address. On two hosts, as intended, this is not a problem.
