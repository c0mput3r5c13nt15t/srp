# VPN access with WireGuard

By default, every exposed port is public. With a VPN, only people whose devices you have registered can reach your services. SRP does not contain a VPN; you run a standard [WireGuard](https://www.wireguard.com) server next to the proxy, and SRP carries its packets:

```
WireGuard app ──▶ Gateway:51820/udp ◀══QUIC tunnel══▶ Proxy ──▶ WireGuard server ──▶ your services
   (device)            (VPS)                            (one host in the private network)
```

Users install the normal WireGuard app for Linux, Windows, macOS, Android or iOS. One exposed UDP port is enough for all users and all services.

**What the gateway can see:** WireGuard encrypts between the device and the WireGuard server, and the keys never touch the gateway. It only sees encrypted packets, with the IP addresses of the devices, packet sizes and times. A device without a registered key gets no answer at all.

This page assumes that gateway and proxy are already set up as in the [deployment guide](deployment.md). To set up the server with Ansible instead, see [below](#with-ansible).

## 1. Expose the WireGuard port

Create another proxy on the proxy host, with its own key pair ([Authentication and keys](authentication.md)). `/etc/srp/proxy-vpn.toml`:

```toml
[proxy]
name = "vpn"
gateway_addr = "203.0.113.10"
gateway_port = 7000
gateway_pubkey = "keys/gateway.pub.pem"
app_addr = "127.0.0.1"       # the WireGuard server on this host
app_port = 51820
expose_addr = "0.0.0.0"
expose_port = 51820
protocol = "udp"
private_key = "keys/vpn.pem"
```

On the gateway, add the public key to `[gateway.pubkeys]` and, if you use it, `"vpn" = [51820]` to `[gateway.allowed_ports]`. Restart the gateway, open the port with `sudo ufw allow 51820/udp`, and start the proxy with `sudo systemctl enable --now srp_proxy@vpn`.

## 2. Create the keys

Install `wireguard-tools` on the proxy host. Each side needs a key pair:

```bash
sudo sh -c 'umask 077; wg genkey > /etc/wireguard/srp0.key'
sudo sh -c 'wg pubkey < /etc/wireguard/srp0.key'      # the server's public key
```

The WireGuard app on each device creates its own key pair when you add an empty tunnel. Only the public keys need to be exchanged.

## 3. Configure the server

`/etc/wireguard/srp0.conf` on the proxy host, with one `[Peer]` section per device:

```ini
[Interface]
Address = 10.8.0.1/24
ListenPort = 51820
PostUp = wg set %i private-key /etc/wireguard/srp0.key

[Peer]
# laptop
PublicKey = <public key of the laptop>
AllowedIPs = 10.8.0.2/32
```

```bash
sudo chmod 0600 /etc/wireguard/srp0.conf
sudo systemctl enable --now wg-quick@srp0
```

To remove a user, delete the `[Peer]` section and run `sudo systemctl restart wg-quick@srp0`.

## 4. Configure the devices

In the WireGuard app:

```ini
[Interface]
PrivateKey = <created by the app>
Address = 10.8.0.2/32

[Peer]
PublicKey = <public key of the server>
Endpoint = 203.0.113.10:51820
AllowedIPs = 10.8.0.1/32
PersistentKeepalive = 25
```

`Endpoint` is the **gateway**, not the proxy host. `PersistentKeepalive` keeps the connection open while it is idle; without it, the server cannot reach a device that has been silent for two minutes.

## 5. Test it

Activate the tunnel on the device and run `ping 10.8.0.1`. On the proxy host, `sudo wg show` lists the time of the latest handshake for each device.

Services on the proxy host are now reachable at `10.8.0.1`, if they listen on that address or on all addresses. To make a service reachable **only** through the VPN, let it listen on `10.8.0.1` and do not expose it with a proxy of its own.

A connected device can reach every port on the proxy host that listens on all addresses. Limit this with the firewall of the proxy host if you do not trust all users equally.

### Reaching other machines in the private network

The proxy host must then forward packets. Add this to `[Interface]` in `srp0.conf`, with the network interface of the proxy host instead of `eth0`:

```ini
PostUp = sysctl -w net.ipv4.ip_forward=1
PostUp = iptables -t nat -A POSTROUTING -s 10.8.0.0/24 -o eth0 -j MASQUERADE
PostDown = iptables -t nat -D POSTROUTING -s 10.8.0.0/24 -o eth0 -j MASQUERADE
```

On the devices, add the network to `AllowedIPs`, e.g. `10.8.0.1/32, 192.168.1.0/24`. If the firewall of the proxy host blocks forwarding, allow it for `srp0`. This part is not covered by SRP's automatic tests.

## Packet size (MTU)

You do not have to configure anything: WireGuard's default MTU of 1,420 works. SRP splits packets that do not fit into its tunnel.

For more speed, avoid the splitting with `MTU = 1360` in the `[Interface]` section on **both** sides. On connections with a smaller packet size than usual (some DSL, mobile or nested VPN connections), `MTU = 1280` is the safe choice; the apps for mobile devices often use it anyway.

| WireGuard MTU | Largest packet for SRP | Packets in the SRP tunnel | Throughput |
|---|---|---|---|
| 1,420 (default) | 1,452 bytes | 2 | 689 Mbit/s |
| 1,360 | 1,392 bytes | 1 | 854 Mbit/s |
| 1,280 | 1,312 bytes | 1 | 848 Mbit/s |

Measured on 29 December 2026 with `iperf3` over one TCP connection (median of three runs of 3 s) and `wireguard-go`, with everything on one 4-core virtual server. The values show the effect of the MTU, not the speed of a real network. Why the limit exists is explained in [arc42 chapter 9, decision 15](../arc42/09_architecture_decisions.md#decision-15-split-udp-datagrams-that-do-not-fit-into-a-quic-packet).

**Gateway and proxy must both be version 1.2 or newer.** Older versions drop the large packets: the VPN connects and `ping` works, but downloads hang.

## With Ansible

The [playbook](ansible.md) can install the server. In the inventory, add an entry for the WireGuard port to `srp_services` of the proxy host, and list the devices:

```yaml
srp_services:
  - {name: vpn, app_port: 51820, expose_port: 51820, protocol: udp}
srp_wireguard_clients:
  - {name: laptop, public_key: "<public key of the laptop>", address: 10.8.0.2}
```

At the end, the playbook prints the server's public key and the other values for step 4. It does not set up access to other machines in the private network.

## If it does not work

| Symptom | Likely cause |
|---|---|
| No handshake in `wg show` | `Endpoint` does not point to the gateway, port `51820/udp` is closed in a firewall of the gateway, or a public key is wrong. WireGuard reports none of these. Check the log of `srp_proxy@vpn` for `new client`: if it appears, the packets reach the proxy host. |
| `ping` works, downloads hang | Gateway or proxy is older than 1.2. Update both, or set `MTU = 1280` on both sides. |
| VPN works, a service does not answer | The service listens on `127.0.0.1` only, or the firewall of the proxy host blocks it. |
