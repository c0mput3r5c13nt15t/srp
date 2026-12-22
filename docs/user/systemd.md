# Running with systemd

The repository contains two unit files in [`deploy/systemd/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/deploy/systemd):

| Unit | Runs | Config |
|---|---|---|
| `srp_gateway.service` | the gateway | `/etc/srp/gateway.toml` |
| `srp_proxy@.service` | one proxy per instance, e.g. `srp_proxy@web` | `/etc/srp/proxy-<instance>.toml`, e.g. `/etc/srp/proxy-web.toml` |

Both run as the unprivileged system user `srp`, use `/etc/srp` as working directory (so relative paths in the configs point there), log to the journal and are hardened with systemd's sandboxing options.

## Install

The steps are the same on the gateway host and on the proxy host; install only the binary and unit you need there.

```bash
# Binaries (see installation.md)
sudo install -m 0755 srp_gateway /usr/local/bin/   # gateway host
sudo install -m 0755 srp_proxy   /usr/local/bin/   # proxy host

# System user and config directory
sudo useradd --system --no-create-home --shell /usr/sbin/nologin srp
sudo install -d -m 0750 -o root -g srp /etc/srp /etc/srp/keys

# Unit files
sudo cp deploy/systemd/srp_gateway.service /etc/systemd/system/   # gateway host
sudo cp deploy/systemd/srp_proxy@.service  /etc/systemd/system/   # proxy host
sudo systemctl daemon-reload
```

Then put the config and keys in place (see [configuration](configuration.md) and [keys](authentication.md)) and make them readable for the group `srp` only:

```bash
# sh -c: your own shell cannot list /etc/srp, so let root expand the globs
sudo sh -c 'chown root:srp /etc/srp/*.toml /etc/srp/keys/* && chmod 0640 /etc/srp/*.toml /etc/srp/keys/*'
```

## Start

Gateway:

```bash
sudo systemctl enable --now srp_gateway
```

Proxy (instance `web`, reads `/etc/srp/proxy-web.toml`):

```bash
sudo systemctl enable --now srp_proxy@web
```

More proxies on the same host: create `/etc/srp/proxy-<name>.toml` and enable `srp_proxy@<name>`.

## Check and read logs

```bash
systemctl status srp_gateway
journalctl -u srp_gateway -f
journalctl -u 'srp_proxy@*' -f
```

The units start the binaries with `--verbose`, so the journal shows connections and tunnels. Change `ExecStart` (`sudo systemctl edit --full …`) for `--quiet` or `--debug`.

If you also want a log file, set `log_file` below `/var/log/srp/`. systemd creates that directory for the `srp` user (`LogsDirectory=srp`); other locations are read-only for the service.

## Restarts

| Situation | What happens |
|---|---|
| Gateway crashes or fails | `Restart=on-failure`: restarted after 5 s |
| Tunnel lost (network outage, gateway restarted) | The proxy exits with an error; `Restart=on-failure` starts it again after 5 s, and it reconnects |
| Gateway unreachable for a long time | The proxy keeps trying; `StartLimitIntervalSec=0` stops systemd from giving up |
| `systemctl stop` | Clean shutdown on SIGTERM: tunnels are closed, a final healthchecks `log` ping is sent, exit code 0 |

While the gateway is down, each connection attempt of the proxy takes a while to time out, so the proxy is usually back within a few seconds to half a minute after the gateway.

## Healthchecks

The units read an optional environment file: `/etc/srp/gateway.env` for the gateway, `/etc/srp/proxy-<instance>.env` for a proxy. Use it to set the ping URL without putting it in the config:

```bash
echo 'HEALTHCHECKS_URL=https://hc-ping.com/<uuid>' | sudo tee /etc/srp/gateway.env
sudo chmod 0600 /etc/srp/gateway.env
sudo systemctl restart srp_gateway
```

## Privileged ports

The gateway unit grants `CAP_NET_BIND_SERVICE`, so proxies can expose ports below 1024 (80, 443, …) although the gateway does not run as root. The proxy unit has no capabilities at all.

## Customise

Do not edit the installed unit files; use drop-ins instead, which survive updates:

```bash
sudo systemctl edit srp_gateway
```

```ini
[Service]
ExecStart=
ExecStart=/usr/local/bin/srp_gateway --config /etc/srp/gateway.toml --debug
```

`systemd-analyze security srp_gateway` shows the effect of the sandboxing options (the shipped units are rated "OK").

## Uninstall

```bash
sudo systemctl disable --now srp_gateway       # gateway host
sudo systemctl disable --now srp_proxy@web     # proxy host, once per instance
sudo rm /etc/systemd/system/srp_gateway.service /etc/systemd/system/srp_proxy@.service
sudo systemctl daemon-reload
```
