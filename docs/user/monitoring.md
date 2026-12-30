# Monitoring traffic with syslog

Gateway and proxy can report what they forward to a syslog server. Use this to see who connects to your services, how much traffic they cause and who fails to log in, or to feed an intrusion detection system or a tool such as fail2ban.

SRP reports **addresses, sizes and times, never content**. To learn whether SRP itself is running, use [healthchecks](configuration.md#healthchecks-both-components-optional) instead.

## Turn it on

Add this section to the config of the gateway, of a proxy, or of both, and restart it:

```toml
[syslog]
server = "127.0.0.1:514"
```

All options are in the [configuration reference](configuration.md#syslog-both-components-optional). Complete files are in [`examples/syslog/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/examples/syslog).

**Which side?** The gateway knows the clients' addresses, so start there. The proxy does not know the clients, but it knows whether the application could be reached. If both report, their events for the same client connection have the same `proxy` and `flow` number. The numbers start again with each new tunnel.

## Events

Events are standard syslog messages (RFC 5424). The event name is the message id (`MSGID`), the message consists of `key=value` pairs:

```
<30>1 2026-12-29T03:15:04.772Z vps srp_gateway 812 FLOW - client=198.51.100.7:53622 proxy="web" protocol=tcp exposed=0.0.0.0:80 flow=4 duration_ms=6 bytes_in=77 bytes_out=188 result=closed
<30>1 2026-12-29T03:15:04.773Z home srp_proxy 455 FLOW - proxy="web" protocol=tcp exposed=0.0.0.0:80 app=127.0.0.1:8000 flow=4 duration_ms=5 bytes_in=77 bytes_out=188 result=closed
```

| Event | Severity | Sent by | When |
|---|---|---|---|
| `FLOW` | info | both | A client's TCP connection or UDP session has **ended**. |
| `SUMMARY` | info | both | Every `summary_interval` seconds, one per tunnel. Left out if there was no traffic. Includes connections that are still open. |
| `TUNNEL_UP`, `TUNNEL_DOWN` | notice | both | A tunnel was established or has ended. `TUNNEL_DOWN` contains its totals and the reason. |
| `HANDSHAKE_FAILED` | warning | gateway | Someone connected to the tunnel port, but did not get a tunnel. |
| `TUNNEL_FAILED` | warning | proxy | The proxy could not establish its tunnel. It exits afterwards. |
| `SUPPRESSED` | warning | both | Events were left out (see [below](#how-much-is-sent)), with their number per kind. |

| Field | Meaning |
|---|---|
| `client` | Address and port of the client (gateway only) |
| `peer` | The other end of the tunnel: the proxy's public address (gateway) or the gateway's address (proxy) |
| `proxy`, `protocol`, `exposed` | Proxy name, `tcp` or `udp`, and the exposed port |
| `app` | Address of the application (proxy only) |
| `flow` | Number of the connection or session within the tunnel. Missing if it ended before it got one. |
| `bytes_in`, `bytes_out` | Bytes from the client to the application, and back |
| `result` (`FLOW`) | TCP: `closed` (normal end), `aborted` (reset or cut off), `app_unreachable` (proxy only; the gateway reports `aborted`). UDP: `idle` (no traffic for 120 s), `displaced` (made room for a new client), `tunnel_closed`. |
| `opened`, `ended`, `aborted`, `active` (`SUMMARY`) | Flows that started, ended, and ended abnormally in the interval; flows open right now |
| `reason` (`HANDSHAKE_FAILED`) | `bad_credentials` (unknown name or wrong key), `exposure_rejected` (port taken or not allowed, see `detail`), `timeout`, `protocol_error` |

Text in double quotes may come from outside. SRP replaces control characters, quotes and backslashes in it with `?`, so it cannot fake other fields or events.

On a port that several proxies share ([SNI routing](sni-routing.md)), a client that asks for an unknown server name reaches no proxy and causes no `FLOW` event. The gateway's log shows it at debug level. For all others, `proxy` names the service, and `duration_ms` starts when the gateway has read the server name.

## How much is sent

The defaults send one message per client connection, which is fine for most self-hosted services. For a busy web server you have two options:

- `flows = false` sends only summaries, tunnel events and failed logins: with the default interval, at most 12 summaries per hour and tunnel.
- `max_messages_per_minute` (default 300) limits what a flood can cause. It applies **separately** to `FLOW`, to `HANDSHAKE_FAILED` and to all other events, so many connections cannot hide a failed login. Whatever exceeds the limit is counted and reported once per minute as `SUPPRESSED`. Summaries still include all traffic.

Forwarding never waits for the syslog server. If the server is unreachable, up to 1024 events wait (with TCP); further ones are counted as suppressed.

## Security and privacy

- **SRP sends syslog unencrypted.** Send it to a syslog server on the same host or in a trusted network. To collect the gateway's events at home, let rsyslog on the gateway host receive them and forward them over TLS or a VPN.
- **UDP or TCP?** UDP (default) can lose messages and is fine on the same host. Use TCP across a network.
- Client addresses are personal data in the EU. Keep the logs only as long as you need them.

## Example: rsyslog

This receives the events on the same host and writes them to their own file. Put it in `/etc/rsyslog.d/30-srp.conf`, create `/var/log/srp-events.log` if rsyslog may not do so itself, restart rsyslog and set `server = "127.0.0.1:5514"` in SRP:

```
module(load="imudp")
input(type="imudp" address="127.0.0.1" port="5514" ruleset="srp")
template(name="srp" type="string"
         string="%timereported:::date-rfc3339% %hostname% %app-name% %msgid% %msg%\n")
ruleset(name="srp") {
    action(type="omfile" file="/var/log/srp-events.log" template="srp")
}
```

## Example: block failed logins with fail2ban

With the rsyslog example above, fail2ban can block addresses that repeatedly fail to log in to the gateway. `/etc/fail2ban/filter.d/srp.conf`:

```ini
[Definition]
failregex = ^\s*\S+ srp_gateway HANDSHAKE_FAILED\s+peer=<HOST>:\d+ reason=(?:bad_credentials|timeout|protocol_error)\b
```

`/etc/fail2ban/jail.d/srp.conf` (`port` is the gateway's `bind_port`):

```ini
[srp]
enabled  = true
filter   = srp
backend  = polling
logpath  = /var/log/srp-events.log
port     = 7000
protocol = udp
maxretry = 5
findtime = 10m
bantime  = 1h
```

A misconfigured proxy of your own also fails every few seconds and gets blocked. Add its address to `ignoreip` if it is fixed.

`FLOW` events of UDP services are not suited for blocking: the source address of a UDP datagram can be forged. `HANDSHAKE_FAILED` contains only addresses that have answered the gateway.
