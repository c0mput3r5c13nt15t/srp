#!/usr/bin/env bash
#  SRP - Secure Reverse Proxy
#  Copyright (C) 2026  SRP Team
#  SPDX-License-Identifier: AGPL-3.0-or-later
#
# End-to-end test of the real binaries across separate network namespaces.
# The topology mirrors testing/compose.yml, but needs no Docker and no root
# (it uses unprivileged user namespaces; in CI it runs under sudo):
#
#   client, gateway ── 172.25.0.0/24 ── proxy ── 172.26.0.0/24 ── application
#   (this namespace)    "internet"     (ns 2)    "home"           (ns 3)
#
# Checks TCP (HTTP via the tunnel) and UDP (echo via the tunnel).
#
# Usage: testing/netns-e2e.sh [BIN_DIR]    (default: target/debug)
# Needs: unshare, nsenter, ip (iproute2), python3.

set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
BIN_DIR=$(realpath "${1:-$REPO/target/debug}")

# Re-run this script inside a fresh user + network + mount namespace.
if [[ "${SRP_NETNS_INSIDE:-}" != 1 ]]; then
    exec env SRP_NETNS_INSIDE=1 unshare --map-root-user --net --mount "$0" "$BIN_DIR"
fi

WORK=$(mktemp -d)
PIDS=()
cleanup() {
    local status=$?
    for pid in "${PIDS[@]}"; do kill "$pid" 2>/dev/null || true; done
    wait 2>/dev/null || true
    if [[ $status -ne 0 ]]; then
        for log in "$WORK"/*.log; do
            echo "----- $(basename "$log") -----"
            cat "$log"
        done
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT

step() { echo "==> $*"; }

# ---------------------------------------------------------------- network
step "creating network namespaces"
ip link set lo up

new_ns() { # sets NS to the pid of a process that owns a new network namespace
    unshare --net sleep infinity > /dev/null 2>&1 &
    NS=$!
    PIDS+=("$NS")
}
new_ns; PROXY_NS=$NS
new_ns; APP_NS=$NS
sleep 0.2
in_ns() { local pid=$1; shift; nsenter --target "$pid" --net "$@"; }

# "internet": this namespace (gateway, client) <-> proxy
ip link add inet0 type veth peer name inet1
ip link set inet1 netns "$PROXY_NS"
ip addr add 172.25.0.2/24 dev inet0
ip link set inet0 up
in_ns "$PROXY_NS" sh -c 'ip link set lo up && ip addr add 172.25.0.3/24 dev inet1 && ip link set inet1 up'

# "home": proxy <-> application
in_ns "$PROXY_NS" ip link add home0 type veth peer name home1
in_ns "$PROXY_NS" ip link set home1 netns "$APP_NS"
in_ns "$PROXY_NS" sh -c 'ip addr add 172.26.0.3/24 dev home0 && ip link set home0 up'
in_ns "$APP_NS" sh -c 'ip link set lo up && ip addr add 172.26.0.4/24 dev home1 && ip link set home1 up'

# ------------------------------------------------------------ application
step "starting applications (HTTP on 172.26.0.4:80, UDP echo on 172.26.0.4:5353)"
mkdir "$WORK/www"
echo "hello from the application" > "$WORK/www/index.html"
in_ns "$APP_NS" python3 -m http.server 80 --bind 172.26.0.4 --directory "$WORK/www" \
    > "$WORK/app-http.log" 2>&1 &
PIDS+=($!)
in_ns "$APP_NS" python3 -c '
import socket
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.bind(("172.26.0.4", 5353))
while True:
    data, peer = s.recvfrom(65535)
    s.sendto(data, peer)
' > "$WORK/app-udp.log" 2>&1 &
PIDS+=($!)

# ---------------------------------------------------------------- configs
cat > "$WORK/gateway.toml" <<EOF
[gateway]
bind_addr = "172.25.0.2"
bind_port = 7000

[gateway.pubkeys]
"tcp_proxy" = "$REPO/examples/keys/sample_pubkey_tcp.pem"
"udp_proxy" = "$REPO/examples/keys/sample_pubkey_udp.pem"
EOF

proxy_config() { # name protocol app_port expose_port
    cat <<EOF
[proxy]
name = "$1"
gateway_addr = "172.25.0.2"
gateway_port = 7000
app_addr = "172.26.0.4"
app_port = $3
expose_addr = "0.0.0.0"
expose_port = $4
protocol = "$2"
private_key = "$REPO/examples/keys/sample_privkey_${2}.pem"
EOF
}
proxy_config tcp_proxy tcp 80 8080 > "$WORK/proxy-tcp.toml"
proxy_config udp_proxy udp 5353 8081 > "$WORK/proxy-udp.toml"

# ---------------------------------------------------- gateway and proxies
step "starting gateway on 172.25.0.2:7000"
"$BIN_DIR/srp_gateway" -c "$WORK/gateway.toml" -d > "$WORK/gateway.log" 2>&1 &
PIDS+=($!)
sleep 0.5

step "starting proxies in their own namespace"
for proto in tcp udp; do
    in_ns "$PROXY_NS" "$BIN_DIR/srp_proxy" -c "$WORK/proxy-$proto.toml" -d \
        > "$WORK/proxy-$proto.log" 2>&1 &
    PIDS+=($!)
done

# ------------------------------------------------------------------ tests
step "TCP: HTTP request to 172.25.0.2:8080"
python3 - <<'EOF'
import time, urllib.request
deadline = time.time() + 15
while True:
    try:
        body = urllib.request.urlopen("http://172.25.0.2:8080/", timeout=2).read().decode()
        break
    except OSError as e:
        if time.time() > deadline:
            raise SystemExit(f"TCP: no answer through the tunnel: {e}")
        time.sleep(0.2)
assert body == "hello from the application\n", f"TCP: unexpected body {body!r}"
print("    ok")
EOF

step "UDP: echo via 172.25.0.2:8081"
python3 - <<'EOF'
import socket, time
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
s.settimeout(0.3)
deadline = time.time() + 15
while True:
    s.sendto(b"ping through the tunnel", ("172.25.0.2", 8081))
    try:
        data, _ = s.recvfrom(65535)
        break
    except OSError:
        if time.time() > deadline:
            raise SystemExit("UDP: no answer through the tunnel")
assert data == b"ping through the tunnel", f"UDP: unexpected answer {data!r}"
print("    ok")
EOF

step "all end-to-end checks passed"
