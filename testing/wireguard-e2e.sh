#!/usr/bin/env bash
#  SRP - Secure Reverse Proxy
#  Copyright (C) 2026  SRP Team
#  SPDX-License-Identifier: AGPL-3.0-or-later
#
# End-to-end test of a VPN through SRP (docs/user/wireguard.md): a standard
# WireGuard client reaches a standard WireGuard server next to the proxy.
# Each host is a network namespace:
#
#   VPN client ── 172.27.0.0/24 ── gateway ── 172.25.0.0/24 ── proxy, WireGuard server,
#   10.8.0.2                       (this namespace)            TCP echo on 10.8.0.1:80
#
# Checks that
# - data arrives undamaged in both directions with WireGuard's default MTU,
# - that still works after the path between proxy and gateway got narrower,
# - the gateway never sees the content,
# - a client with an unknown key gets no connection.
#
# Usage: testing/wireguard-e2e.sh [BIN_DIR]    (default: target/debug)
# Needs: root or unprivileged user namespaces, wg (wireguard-tools), unshare
# and nsenter (util-linux), ip (iproute2), iptables, ethtool, ping, python3.
# Uses the WireGuard of the kernel or, if it has none, wireguard-go.

set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
BIN_DIR=$(realpath "${1:-$REPO/target/debug}")

# Same as in netns-e2e.sh: a new namespace, as root without a user namespace.
if [[ "${SRP_NETNS_INSIDE:-}" != 1 ]]; then
    userns=(--map-root-user)
    [[ $EUID -eq 0 ]] && userns=()
    exec env SRP_NETNS_INSIDE=1 unshare "${userns[@]}" --net --mount "$0" "$BIN_DIR"
fi

umask 077 # for the WireGuard keys
WORK=$(mktemp -d)
PIDS=()
cleanup() {
    local status=$?
    for pid in "${PIDS[@]}"; do kill "$pid" 2>/dev/null || true; done
    wait 2>/dev/null || true
    [[ $status -eq 0 ]] || tail -n 50 "$WORK"/*.log
    rm -rf "$WORK"
}
trap cleanup EXIT

step() { echo "==> $*"; }

wait_for() { # DESCRIPTION COMMAND...
    local what=$1
    shift
    for _ in {1..100}; do
        "$@" > /dev/null 2>&1 && return
        sleep 0.1
    done
    echo "timeout: $what" >&2
    return 1
}

# ---------------------------------------------------------------- network
step "creating network namespaces"
unshare --net sleep infinity > /dev/null 2>&1 &
CLIENT_NS=$!
unshare --net sleep infinity > /dev/null 2>&1 &
PROXY_NS=$!
PIDS+=("$CLIENT_NS" "$PROXY_NS")
in_ns() { local pid=$1; shift; nsenter --target "$pid" --net "$@"; }
exec_in_ns() { local pid=$1; shift; exec nsenter --target "$pid" --net "$@"; }
is_separate() { [[ $(readlink "/proc/$1/ns/net") != "$(readlink /proc/self/ns/net)" ]]; }

connect() { # NAMESPACE INTERFACE SUBNET: .2 is the gateway, .3 the namespace
    wait_for "network namespace" is_separate "$1"
    ip link add "$2" type veth peer name eth0 netns "$1"
    ip addr add "$3.2/24" dev "$2"
    ip link set "$2" up
    in_ns "$1" ip link set lo up
    in_ns "$1" ip addr add "$3.3/24" dev eth0
    in_ns "$1" ip link set eth0 up
}
ip link set lo up
connect "$CLIENT_NS" internet0 172.27.0
connect "$PROXY_NS" internet1 172.25.0

# -------------------------------------------------------------------- SRP
cd "$REPO" # the configs contain paths relative to the repository
step "starting gateway and proxy (testing/gateway.toml, testing/proxy-wireguard.toml)"
"$BIN_DIR/srp_gateway" -c testing/gateway.toml -d > "$WORK/gateway.log" 2>&1 &
PIDS+=($!)
wait_for "gateway" grep -q "listening" "$WORK/gateway.log"
exec_in_ns "$PROXY_NS" "$BIN_DIR/srp_proxy" -c testing/proxy-wireguard.toml -d > "$WORK/proxy.log" 2>&1 &
PIDS+=($!)
wait_for "tunnel" grep -q "configuration succeeded" "$WORK/proxy.log"

# -------------------------------------------------------------- WireGuard
for name in server client stranger; do
    wg genkey > "$WORK/$name.key"
    wg pubkey < "$WORK/$name.key" > "$WORK/$name.pub"
done

# wireguard-go puts its control sockets here; hide the ones of the host.
mount -t tmpfs tmpfs /run

# Ubuntu's AppArmor profile does not let wg read files in /tmp, so use a pipe.
set_private_key() { # NAMESPACE INTERFACE NAME WG_SET_ARGUMENTS...
    in_ns "$1" wg set "$2" private-key <(cat "$WORK/$3.key") "${@:4}"
}

add_wireguard() { # NAMESPACE NAME ADDRESS WG_SET_ARGUMENTS...
    local ns=$1 name=$2 address=$3
    local dev=wg-$name
    shift 3
    if ! in_ns "$ns" ip link add "$dev" type wireguard 2> /dev/null; then
        exec_in_ns "$ns" wireguard-go -f "$dev" > "$WORK/wireguard-$name.log" 2>&1 &
        PIDS+=($!)
        wait_for "wireguard-go" in_ns "$ns" wg show "$dev"
    fi
    set_private_key "$ns" "$dev" "$name" "$@"
    in_ns "$ns" ip addr add "$address/24" dev "$dev"
    in_ns "$ns" ip link set "$dev" mtu 1420 up # wg-quick's default for a 1,500 byte path
}

step "starting the WireGuard server next to the proxy, and the client"
add_wireguard "$PROXY_NS" server 10.8.0.1 listen-port 51820 \
    peer "$(cat "$WORK/client.pub")" allowed-ips 10.8.0.2/32
add_wireguard "$CLIENT_NS" client 10.8.0.2 \
    peer "$(cat "$WORK/server.pub")" allowed-ips 10.8.0.0/24 endpoint 172.27.0.2:8081

exec_in_ns "$PROXY_NS" python3 - > "$WORK/app.log" 2>&1 <<'EOF' &
import socketserver

class Echo(socketserver.BaseRequestHandler):
    def handle(self):
        while data := self.request.recv(65536):
            self.request.sendall(data)

socketserver.ThreadingTCPServer(("10.8.0.1", 80), Echo).serve_forever()
EOF
PIDS+=($!)

# ------------------------------------------------------------------ tests
transfer() { # sends 10 MB to the application and compares the echo
    in_ns "$CLIENT_NS" python3 - <<'EOF'
import os, socket, threading, time

start = time.time()
deadline = start + 10
while True:
    try:
        s = socket.create_connection(("10.8.0.1", 80), timeout=2)
        break
    except OSError as e:
        if time.time() > deadline:
            raise SystemExit(f"cannot connect through the VPN: {e}")
        time.sleep(0.1)
s.settimeout(20)
data = b"visible inside the VPN only" + os.urandom(10_000_000)
threading.Thread(target=s.sendall, args=(data,), daemon=True).start()
received = bytearray()
while len(received) < len(data):
    part = s.recv(65536)
    assert part, "connection closed early"
    received += part
assert received == data, "the data arrived damaged"
print(f"    ok ({time.time() - start:.1f} s)")
EOF
}

# Writes all packets of an interface to a file.
capture() { # NAMESPACE INTERFACE FILE
    exec_in_ns "$1" python3 - "$2" "$3" 2> "$3.log" <<'EOF' &
import socket, sys

ETH_P_ALL = 3
s = socket.socket(socket.AF_PACKET, socket.SOCK_RAW, socket.htons(ETH_P_ALL))
s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 64 << 20)
s.bind((sys.argv[1], 0))
with open(sys.argv[2], "wb", buffering=0) as f:
    while True:
        f.write(s.recv(1 << 18))
EOF
    CAPTURE=$!
    PIDS+=("$CAPTURE")
    wait_for "capture" test -e "$3"
}

capture "$CLIENT_NS" wg-client "$WORK/vpn.pcap"
capture $$ internet0 "$WORK/gateway-client.pcap"
capture $$ internet1 "$WORK/gateway-proxy.pcap"

step "10 MB in both directions with WireGuard's default MTU"
transfer

step "the gateway only sees encrypted traffic"
sleep 0.5
marker="visible inside the VPN only"
grep -q "$marker" "$WORK/vpn.pcap" || { echo "the capture does not work" >&2; exit 1; }
for file in gateway-client gateway-proxy; do
    [[ $(stat -c %s "$WORK/$file.pcap") -gt 10000000 ]] ||
        { echo "$file: captured too little" >&2; exit 1; }
    if grep -q "$marker" "$WORK/$file.pcap"; then
        echo "$file: content is readable on the gateway" >&2
        exit 1
    fi
done
echo "    ok"

step "the path between proxy and gateway gets narrower (1,300 bytes)"
# Drop what is too large for the path, as a router would. The kernel must split
# the large buffers of QUIC into packets first, as it does on a real network.
narrow=(INPUT -p udp -m udp -m length --length 1301: -j DROP)
ethtool -K internet1 tx-udp-segmentation off
in_ns "$PROXY_NS" ethtool -K eth0 tx-udp-segmentation off
iptables -A "${narrow[@]}" -i internet1
in_ns "$PROXY_NS" iptables -A "${narrow[@]}" -i eth0
transfer

step "a client with an unknown key gets no connection"
set_private_key "$CLIENT_NS" wg-client stranger
if in_ns "$CLIENT_NS" ping -c 3 -W 1 10.8.0.1 > /dev/null; then
    echo "a client with an unknown key was accepted" >&2
    exit 1
fi
set_private_key "$CLIENT_NS" wg-client client
wait_for "the known client" in_ns "$CLIENT_NS" ping -c 1 -W 1 10.8.0.1
echo "    ok"

step "all VPN checks passed"
