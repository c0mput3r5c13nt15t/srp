#!/usr/bin/env bash
#  SRP - Secure Reverse Proxy
#  Copyright (C) 2026  SRP Team
#  SPDX-License-Identifier: AGPL-3.0-or-later
#
# Installs gateway and proxy on THIS machine with the Ansible playbook and
# checks the tunnel. It creates a system user, /etc/srp and systemd services,
# so run it only on a throwaway machine (CI does).
#
# Needs: root, systemd, ansible-playbook, openssl, python3, curl, iproute2 and
# release binaries (cargo build --release). The playbook installs WireGuard.

set -euo pipefail
cd "$(dirname "$0")/../.."

playbook() {
    # One host at a time: both inventory hosts are this machine.
    ansible-playbook --forks 1 -i testing/ansible/inventory.yml \
        -e "srp_test_vpn_key=$(public_key)" deploy/ansible/site.yml
}

# WireGuard keys are X25519 keys: the last 32 bytes of the DER encoding.
private_key() { openssl pkey -in "$WORK/vpn.pem" -outform DER | tail -c 32 | base64; }
public_key() { openssl pkey -in "$WORK/vpn.pem" -pubout -outform DER | tail -c 32 | base64; }

WORK=$(mktemp -d)
openssl genpkey -algorithm x25519 -out "$WORK/vpn.pem"
echo "hello from the application" > "$WORK/index.html"
python3 -m http.server 5201 --bind 127.0.0.1 --directory "$WORK" > /dev/null 2>&1 &
APP=$!
trap 'kill "$APP"; ip netns del srp_client 2> /dev/null; rm -rf "$WORK"' EXIT

echo "==> first run: install everything"
playbook

echo "==> HTTP request through the tunnel"
if ! answer=$(curl --fail --silent --show-error --retry 20 --retry-delay 1 \
    --retry-all-errors http://127.0.0.1:80/); then
    journalctl --no-pager -u srp_gateway -u 'srp_proxy@*' | tail -50
    exit 1
fi
[[ $answer == "hello from the application" ]]

echo "==> VPN client in its own network namespace"
ip netns add srp_client
ip link add srp_test type veth peer name eth0 netns srp_client
ip addr add 172.28.0.1/24 dev srp_test
ip link set srp_test up
ip -n srp_client addr add 172.28.0.2/24 dev eth0
ip -n srp_client link set eth0 up
ip -n srp_client link add wg0 type wireguard
ip netns exec srp_client wg set wg0 private-key <(private_key) \
    peer "$(wg show srp0 public-key)" allowed-ips 10.8.0.1/32 endpoint 172.28.0.1:51821
ip -n srp_client addr add 10.8.0.2/24 dev wg0
ip -n srp_client link set wg0 up
if ! ip netns exec srp_client ping -c 3 -W 5 10.8.0.1; then
    wg show
    journalctl --no-pager -u srp_gateway -u 'srp_proxy@*' -u wg-quick@srp0 | tail -50
    exit 1
fi

echo "==> second run: must not change anything"
playbook | tee "$WORK/second.log"
if grep -E 'changed=[1-9]' "$WORK/second.log"; then
    echo "the playbook is not idempotent"
    exit 1
fi
echo "==> all checks passed"
