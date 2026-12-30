# Deployment guide

This guide exposes a web application that runs at home, behind a router without port forwarding, on port 80 of a public server. It uses the systemd setup; with Docker, follow the same steps with the [Docker guide](docker.md). To automate the steps, use the [Ansible playbook](ansible.md).

| | Gateway host | Proxy host |
|---|---|---|
| Where | VPS with a public IPv4 address, here `203.0.113.10` | Machine in the home network |
| Runs | `srp_gateway` | `srp_proxy`, next to the application on `127.0.0.1:8000` |
| Needs | inbound `7000/udp` and `80/tcp` | outbound `7000/udp` to the gateway |

## 1. Install the binaries

On both hosts, follow [Installation](installation.md) and the "Install" section of [Running with systemd](systemd.md). In short:

```bash
sudo install -m 0755 srp_gateway /usr/local/bin/   # or srp_proxy on the proxy host
sudo useradd --system --no-create-home --shell /usr/sbin/nologin srp
sudo install -d -m 0750 -o root -g srp /etc/srp /etc/srp/keys
sudo cp deploy/systemd/srp_gateway.service /etc/systemd/system/   # or srp_proxy@.service
sudo systemctl daemon-reload
```

## 2. Create the keys

The proxy and the gateway each get a key pair, and each side receives the public key of the other.

On the **proxy host**:

```bash
cd /tmp
openssl genpkey -algorithm ed25519 -out web.pem -outpubkey web.pub.pem
sudo install -m 0640 -o root -g srp web.pem /etc/srp/keys/web.pem
shred -u web.pem
cat web.pub.pem      # copy this to the gateway host
```

On the **gateway host**, save the public key as `/etc/srp/keys/web.pub.pem`:

```bash
sudo install -m 0640 -o root -g srp web.pub.pem /etc/srp/keys/web.pub.pem
```

Then create the gateway's own key pair there:

```bash
cd /tmp
openssl genpkey -algorithm ed25519 -out gateway.pem -outpubkey gateway.pub.pem
sudo install -m 0640 -o root -g srp gateway.pem /etc/srp/keys/gateway.pem
shred -u gateway.pem
cat gateway.pub.pem  # copy this to the proxy host
```

Back on the **proxy host**, save the gateway's public key as `/etc/srp/keys/gateway.pub.pem`:

```bash
sudo install -m 0640 -o root -g srp gateway.pub.pem /etc/srp/keys/gateway.pub.pem
```

## 3. Configure the gateway

`/etc/srp/gateway.toml`:

```toml
[gateway]
bind_addr = "0.0.0.0"
bind_port = 7000
private_key = "keys/gateway.pem"

[gateway.pubkeys]
"web" = "keys/web.pub.pem"

[gateway.allowed_ports]
"web" = [80]
```

Open the firewall and start the service:

```bash
sudo ufw allow 7000/udp
sudo ufw allow 80/tcp
sudo chown root:srp /etc/srp/gateway.toml && sudo chmod 0640 /etc/srp/gateway.toml
sudo systemctl enable --now srp_gateway
journalctl -u srp_gateway
```

The log should show `listening for proxies on 0.0.0.0:7000/quic`. If your provider has its own firewall (security groups), open the same ports there.

## 4. Configure the proxy

`/etc/srp/proxy-web.toml`:

```toml
[proxy]
name = "web"
gateway_addr = "203.0.113.10"
gateway_port = 7000
gateway_pubkey = "keys/gateway.pub.pem"
app_addr = "127.0.0.1"
app_port = 8000
expose_addr = "0.0.0.0"
expose_port = 80
protocol = "tcp"
private_key = "keys/web.pem"
```

Start it:

```bash
sudo chown root:srp /etc/srp/proxy-web.toml && sudo chmod 0640 /etc/srp/proxy-web.toml
sudo systemctl enable --now srp_proxy@web
journalctl -u srp_proxy@web
```

The proxy log should end with `gateway configuration succeeded`, the gateway log with `listening on 0.0.0.0:80/tcp`.

## 5. Test

From any machine on the internet:

```bash
curl http://203.0.113.10/
```

You should get the answer of your application. Point a DNS name at the gateway's address if you like.

## 6. HTTPS

The gateway forwards bytes unchanged; it has no certificates. For HTTPS, expose port 443 with a second proxy and let your application, or a web server such as Caddy in front of it, obtain the certificate. Because TLS ends on your side, the gateway cannot read the traffic.

Certificate authorities validate domains through the gateway, so the validation must reach your web server: with the HTTP-01 challenge, port 80 must be exposed as well (as in this guide); the TLS-ALPN-01 challenge works through port 443 alone.

## 7. Monitoring (optional)

Create a check per component on [healthchecks.io](https://healthchecks.io) (or a self-hosted instance) and set its URL in `/etc/srp/gateway.env` and `/etc/srp/proxy-web.env` (see [systemd](systemd.md#healthchecks)). You then get an alert when a component stops sending heartbeats or reports a failure.

To see who connects and how much traffic they cause, let gateway and proxy report to a [syslog server](monitoring.md).

## More services

For each additional service, create a key pair, add the public key to `[gateway.pubkeys]` and the port to `[gateway.allowed_ports]` (and restart the gateway), publish/open the new port on the gateway, and start another proxy instance (`srp_proxy@<name>` with `/etc/srp/proxy-<name>.toml`). Several HTTPS services can share port 443, see [Several HTTPS services on one port](sni-routing.md). A UDP service is configured the same way with `protocol = "udp"`.

## Troubleshooting

| Symptom | Cause and fix |
|---|---|
| Proxy: `connection to gateway lost … timed out` | The proxy cannot reach the gateway over **UDP**. Check `gateway_addr`/`gateway_port`, the gateway's firewall and the provider's security group for UDP. |
| Proxy: `authentication to gateway failed` … `rejected by gateway` | The gateway does not accept the proxy. Check that the proxy's `name` matches the entry in `[gateway.pubkeys]` exactly and that the public key belongs to the private key. The gateway deliberately does not say which of the two is wrong. |
| Proxy: `the gateway's key does not match gateway_pubkey` | The file in `gateway_pubkey` does not belong to the gateway's `private_key`, for example after the gateway got a new key. Copy the current public key from the gateway host. If the key has not changed, someone else may be answering at the gateway's address. |
| Proxy: `gateway rejected the config request` … `cannot expose 0.0.0.0:80/tcp: Address already in use` | Something else on the gateway host uses the port (e.g. a web server), or another proxy exposes it already. |
| Proxy: `cannot expose …: Permission denied` | Ports below 1024 need `CAP_NET_BIND_SERVICE`; the systemd unit grants it. If you start the gateway by hand, use a port from 1024 up or `sudo setcap cap_net_bind_service=+ep /usr/local/bin/srp_gateway`. |
| Proxy: `cannot expose …: the port is not in allowed_ports for this proxy` | Add the port to the proxy's entry in `[gateway.allowed_ports]` and restart the gateway. |
| Proxy: `cannot expose …: the server name … is already in use on this port` | Another proxy has the same name in `server_names`, or the gateway has not yet noticed that the proxy's previous tunnel is gone (up to 30 s). |
| HTTPS clients fail with `unrecognized name` | No connected proxy has this name in `server_names`, see [Several HTTPS services on one port](sni-routing.md#troubleshooting). |
| Gateway does not start: `cannot load proxy public keys` (`cannot read public key file …` or `invalid public key in …`) | A path in `[gateway.pubkeys]` is wrong or not readable for the `srp` user. Relative paths start from `/etc/srp`. |
| Clients get a connection that is reset at once | The proxy cannot reach the application. Check `app_addr`/`app_port` from the proxy host (`curl http://127.0.0.1:8000/`). |
| Some connections are closed at once, and the gateway logs `too many connections from …` | Many clients share one address. Raise [`max_connections_per_client`](configuration.md#connections-per-client). |
| Large UDP packets are lost | Datagrams above about 1200 bytes do not fit through the tunnel (see [limitations](README.md#limitations-of-version-1)). The gateway and proxy logs show a warning. |

Start both components with `--debug` (see [systemd: customise](systemd.md#customise)) for more detail.
