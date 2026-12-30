#!/usr/bin/env bash
#  SRP - Secure Reverse Proxy
#  Copyright (C) 2026  SRP Team
#  SPDX-License-Identifier: AGPL-3.0-or-later
#
# End-to-end test of the real binaries across separate network namespaces.
# It uses the same addresses and config files as testing/compose.yml
# (gateway.toml, proxy.toml, proxy-udp.toml), plus two proxies that share a
# port (proxy-tls-app.toml, proxy-tls-www.toml). It needs no Docker and no
# root (unprivileged user namespaces; in CI it runs under sudo):
#
#   client, gateway ── 172.25.0.0/24 ── proxies ── 172.26.0.0/24 ── applications
#   (this namespace)    "internet"      (ns 2)     "home"           (ns 3)
#   172.25.0.2                          .25.0.3    .26.0.3           .26.0.4 (HTTP :80, HTTPS :8443, :8444)
#   172.25.0.9 (syslog :5514)                                        .26.0.5 (UDP echo :5353)
#
# Checks TCP (HTTP via the tunnel), UDP (echo via the tunnel), SNI routing
# (two HTTPS applications on one port) and the syslog events, the limit of
# connections per client, and that gateway and UDP proxy survive running out of
# file descriptors.
#
# Usage: testing/netns-e2e.sh [BIN_DIR]    (default: target/debug)
# Needs: unshare, nsenter, prlimit (util-linux), ip (iproute2), python3, curl, openssl.

set -euo pipefail

REPO=$(cd "$(dirname "$0")/.." && pwd)
BIN_DIR=$(realpath "${1:-$REPO/target/debug}")

# Re-run this script inside a fresh network + mount namespace. Without root,
# a user namespace provides the privileges. As root (e.g. in CI), skip it:
# root in a user namespace cannot enter directories of unmapped users such
# as /home/runner (mode 750), so it could not even execute this script.
if [[ "${SRP_NETNS_INSIDE:-}" != 1 ]]; then
    userns=(--map-root-user)
    [[ $EUID -eq 0 ]] && userns=()
    exec env SRP_NETNS_INSIDE=1 unshare "${userns[@]}" --net --mount "$0" "$BIN_DIR"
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
in_ns() { local pid=$1; shift; nsenter --target "$pid" --net "$@"; }
# For background commands: `exec` makes $! the pid of the command itself
# instead of a subshell, so that cleanup reaches it.
exec_in_ns() { local pid=$1; shift; exec nsenter --target "$pid" --net "$@"; }

# Until `unshare` has run, the process is still in our own namespace.
for ns in "$PROXY_NS" "$APP_NS"; do
    for _ in {1..100}; do
        [[ $(readlink "/proc/$ns/ns/net") != "$(readlink /proc/self/ns/net)" ]] && continue 2
        sleep 0.1
    done
    echo "no network namespace after 10 s" >&2
    exit 1
done

# "internet": this namespace (gateway, client) <-> proxy
ip link add inet0 type veth peer name inet1
ip link set inet1 netns "$PROXY_NS"
ip addr add 172.25.0.2/24 dev inet0
ip addr add 172.25.0.9/24 dev inet0
ip link set inet0 up
in_ns "$PROXY_NS" sh -c 'ip link set lo up && ip addr add 172.25.0.3/24 dev inet1 && ip link set inet1 up'

# "home": proxy <-> application
in_ns "$PROXY_NS" ip link add home0 type veth peer name home1
in_ns "$PROXY_NS" ip link set home1 netns "$APP_NS"
in_ns "$PROXY_NS" sh -c 'ip addr add 172.26.0.3/24 dev home0 && ip link set home0 up'
in_ns "$APP_NS" sh -c 'ip link set lo up && ip addr add 172.26.0.4/24 dev home1 && ip addr add 172.26.0.5/24 dev home1 && ip link set home1 up'

# ------------------------------------------------------------ application
step "starting applications (HTTP on 172.26.0.4:80, UDP echo on 172.26.0.5:5353)"
mkdir "$WORK/www"
echo "hello from the application" > "$WORK/www/index.html"
exec_in_ns "$APP_NS" python3 -m http.server 80 --bind 172.26.0.4 --directory "$WORK/www" \
    > "$WORK/app-http.log" 2>&1 &
PIDS+=($!)
exec_in_ns "$APP_NS" python3 "$REPO/testing/udp_echo.py" 172.26.0.5 5353 > "$WORK/app-udp.log" 2>&1 &
PIDS+=($!)

step "starting HTTPS applications (app.example.com on 172.26.0.4:8443, www.example.com on :8444)"
for service in app:8443 www:8444; do
    name=${service%:*}
    openssl req -x509 -newkey ed25519 -nodes -days 1 -subj "/CN=$name.example.com" \
        -addext "subjectAltName=DNS:$name.example.com" \
        -keyout "$WORK/$name.key" -out "$WORK/$name.crt" 2> /dev/null
    mkdir "$WORK/tls-$name"
    echo "hello from $name" > "$WORK/tls-$name/index.html"
    (cd "$WORK/tls-$name" && exec_in_ns "$APP_NS" openssl s_server -quiet -WWW \
        -accept "172.26.0.4:${service#*:}" -cert "$WORK/$name.crt" -key "$WORK/$name.key") \
        > "$WORK/app-$name.log" 2>&1 &
    PIDS+=($!)
done
step "starting syslog server on 172.25.0.9:5514"
python3 "$REPO/testing/syslog_server.py" 172.25.0.9 5514 > "$WORK/syslog.log" 2>&1 &
PIDS+=($!)

# ---------------------------------------------------- gateway and proxies
# The configs use paths relative to the repository root, like the Docker
# images (WORKDIR /app).
cd "$REPO"

step "starting gateway on 172.25.0.2:7000 (testing/gateway.toml)"
"$BIN_DIR/srp_gateway" -c testing/gateway.toml -d > "$WORK/gateway.log" 2>&1 &
GATEWAY=$!
PIDS+=("$GATEWAY")
for _ in {1..100}; do
    grep -q "listening" "$WORK/gateway.log" && break
    sleep 0.1
done

step "starting proxies in their own namespace (testing/proxy*.toml)"
for config in proxy proxy-tls-app proxy-tls-www proxy-udp; do
    exec_in_ns "$PROXY_NS" "$BIN_DIR/srp_proxy" -c "testing/$config.toml" -d > "$WORK/$config.log" 2>&1 &
    PROXY=$! # in the end: the UDP proxy
    PIDS+=("$PROXY")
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

step "SNI: two HTTPS applications share 172.25.0.2:8443"
for name in app www; do
    # Each certificate is only valid for its own application.
    answer=$(curl --silent --show-error --fail --max-time 5 --retry 15 --retry-delay 1 --retry-all-errors \
        --noproxy '*' --cacert "$WORK/$name.crt" --resolve "$name.example.com:8443:172.25.0.2" \
        "https://$name.example.com:8443/index.html")
    [[ $answer == "hello from $name" ]] || { echo "SNI: unexpected answer '$answer'" >&2; exit 1; }
done
if curl --silent --insecure --max-time 5 --noproxy '*' --resolve "other.example.com:8443:172.25.0.2" \
    https://other.example.com:8443/; then
    echo "SNI: a client with an unknown server name was accepted" >&2
    exit 1
fi
echo "    ok"

step "syslog: gateway (UDP) and proxy (TCP) report the HTTP request (#21)"
python3 - "$WORK/syslog.log" <<'EOF'
import re, sys, time

deadline = time.time() + 10
while True:
    log = open(sys.argv[1]).read()
    at_gateway = re.search(r"srp_gateway \d+ FLOW - client=172\.25\.0\.2:\d+ .* (flow=\d+) .*"
                           r"(bytes_in=[1-9]\d* bytes_out=[1-9]\d*) result=closed", log)
    # The proxy reports the same flow number and the same byte counts.
    if at_gateway and re.search(rf"srp_proxy \d+ FLOW - .* app=172\.26\.0\.4:80 {at_gateway[1]} "
                                rf".*{at_gateway[2]} result=closed", log):
        break
    if time.time() > deadline:
        raise SystemExit("syslog: no matching FLOW events of gateway and proxy")
    time.sleep(0.2)
print("    ok")
EOF

step "connection limit: one client cannot use up the gateway's memory (SEC-12)"
python3 - <<'EOF'
import select, socket, time

LIMIT = 128  # default of max_connections_per_client
clients = [socket.create_connection(("172.25.0.2", 8080)) for _ in range(LIMIT + 20)]
time.sleep(1)
# The application waits for a request, so only closed connections are readable.
closed, _, _ = select.select(clients, [], [], 0)
assert len(closed) == 20, f"{len(closed)} connections were closed instead of 20"

for client in clients:
    client.close()
deadline = time.time() + 15
while True:
    client = socket.create_connection(("172.25.0.2", 8080), timeout=2)
    try:
        client.sendall(b"GET / HTTP/1.0\r\n\r\n")
        if client.recv(100).startswith(b"HTTP/1.0 200"):
            break
    except OSError:
        pass
    if time.time() > deadline:
        raise SystemExit("the client was not admitted again after closing its connections")
    time.sleep(0.2)
print("    ok")
EOF

step "file descriptors: the gateway neither spins nor stays broken (BUG-19)"
prlimit --pid "$GATEWAY" --nofile=40:40
python3 - "$WORK/gateway.log" <<'EOF'
import socket, sys, time, urllib.request

log = sys.argv[1]
clients = [socket.create_connection(("172.25.0.2", 8080)) for _ in range(60)]
time.sleep(3)
errors = open(log).read().count("accept error")
assert errors > 0, "the gateway did not run out of file descriptors"
assert errors < 10, f"the gateway retries accept without a pause: {errors} errors in 3 s"

for client in clients:
    client.close()
deadline = time.time() + 15
while True:
    try:
        urllib.request.urlopen("http://172.25.0.2:8080/", timeout=2).read()
        break
    except OSError as e:
        if time.time() > deadline:
            raise SystemExit(f"the gateway did not recover: {e}")
        time.sleep(0.2)
print("    ok")
EOF

step "file descriptors: the UDP proxy still serves new clients (SEC-6)"
prlimit --pid "$PROXY" --nofile=40:40
python3 - <<'EOF'
import socket

for i in range(60):
    client = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    client.settimeout(1)
    message = f"client {i}".encode()
    for attempt in range(3):
        client.sendto(message, ("172.25.0.2", 8081))
        try:
            answer = client.recv(100)
            break
        except TimeoutError:
            pass
    else:
        raise SystemExit(f"UDP: client {i} got no answer")
    assert answer == message, f"UDP: unexpected answer {answer!r}"
print("    ok")
EOF

step "all end-to-end checks passed"
