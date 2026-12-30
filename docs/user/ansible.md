# Deploying with Ansible

The playbook in [`deploy/ansible/`](https://github.com/c0mput3r5c13nt15t/srp/tree/main/deploy/ansible) installs one gateway and any number of proxies as [systemd services](systemd.md). It does the same as the [deployment guide](deployment.md), and it also creates the keys and exchanges the public ones. Private keys never leave the host they belong to.

## Requirements

- Your machine: Ansible (ansible-core 2.16 or newer), the repository, and the release binaries, either built with `cargo build --release --locked` or downloaded (see [Installation](installation.md)).
- The hosts: Linux (x86_64) with systemd, Python 3 and OpenSSL, reachable by SSH with a user that may use `sudo`.

## Run it

```bash
cd deploy/ansible
cp inventory.example.yml inventory.yml     # then edit it
ansible-playbook site.yml --ask-become-pass
```

If you downloaded the binaries, make them known with `-e srp_binary_dir=/path/to/directory`.

Always run the playbook for **all** hosts, not with `--limit`: the gateway needs the public keys of all proxies, and the proxies need the gateway's.

## Inventory

| Variable | Where | Required | Meaning |
|---|---|---|---|
| `srp_gateway_addr` | `srp_proxy` | yes | Public IPv4 address of the gateway |
| `srp_services` | each proxy host | yes | List of services to expose, see below |
| `srp_gateway_bind_addr` | `srp_gateway` | no (`0.0.0.0`) | Address on which the gateway accepts tunnels |
| `srp_gateway_bind_port` | `srp_gateway` | no (`7000`) | UDP port for the tunnels |
| `srp_gateway_max_connections_per_client` | `srp_gateway` | no | TCP connections per client address, see [`max_connections_per_client`](configuration.md#connections-per-client) |
| `srp_syslog` | all hosts or a single one | no | Options of the [`[syslog]` section](configuration.md#syslog-both-components-optional), e.g. `{server: "192.0.2.5:514"}` |
| `srp_wireguard_clients` | a proxy host | no | Devices for the optional [VPN](wireguard.md#with-ansible): `name`, `public_key` and `address` of each. Installs a WireGuard server on this host. |
| `srp_wireguard_address` | a proxy host | no (`10.8.0.1/24`) | Address of the server in the VPN, and the size of its network |
| `srp_wireguard_port` | a proxy host | no (`51820`) | UDP port of the WireGuard server. An entry in `srp_services` must have it as `app_port`. |
| `srp_binary_dir` | any | no (`target/release`) | Directory on your machine that contains the binaries |

Each entry in `srp_services` becomes one proxy (`srp_proxy@<name>`):

| Key | Required | Meaning |
|---|---|---|
| `name` | yes | Name of the proxy, unique across all hosts |
| `app_port` | yes | Port of the application |
| `app_addr` | no (`127.0.0.1`) | IPv4 address of the application |
| `expose_port` | yes | Port to open on the gateway. The gateway allows this proxy no other port. |
| `expose_addr` | no (`0.0.0.0`) | Address to open on the gateway |
| `protocol` | yes | `tcp` or `udp` |
| `server_names` | no | List of host names. Services with the same `expose_port` then [share the port](sni-routing.md). The gateway allows this proxy no other names. |

## Changes and updates

Edit the inventory or build new binaries and run the playbook again. It restarts only what has changed.

The playbook does **not**:

- configure firewalls: open the tunnel port (UDP) and every `expose_port` on the gateway yourself (see [Installation](installation.md#network-requirements)),
- stop a proxy that you remove from `srp_services`. The gateway no longer accepts it, but you should disable it on its host with `sudo systemctl disable --now srp_proxy@<name>`.

To remove the VPN from a host, run `sudo systemctl disable --now wg-quick@srp0` there. Removing `srp_wireguard_clients` from the inventory does not stop it.

To replace a key, delete the private key in `/etc/srp/keys/` on its host, run the playbook again and restart the service on that host.
