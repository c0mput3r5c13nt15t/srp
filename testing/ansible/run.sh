#!/usr/bin/env bash
#  SRP - Secure Reverse Proxy
#  Copyright (C) 2026  SRP Team
#  SPDX-License-Identifier: AGPL-3.0-or-later
#
# Installs gateway and proxy on THIS machine with the Ansible playbook and
# checks the tunnel. It creates a system user, /etc/srp and systemd services,
# so run it only on a throwaway machine (CI does).
#
# Needs: root, systemd, ansible-playbook, openssl, python3, curl and
# release binaries (cargo build --release).

set -euo pipefail
cd "$(dirname "$0")/../.."

playbook() {
    # One host at a time: both inventory hosts are this machine.
    ansible-playbook --forks 1 -i testing/ansible/inventory.yml deploy/ansible/site.yml
}

WORK=$(mktemp -d)
echo "hello from the application" > "$WORK/index.html"
python3 -m http.server 5201 --bind 127.0.0.1 --directory "$WORK" > /dev/null 2>&1 &
APPS=($!)
python3 testing/syslog_server.py 127.0.0.1 5514 > "$WORK/syslog.log" 2>&1 &
APPS+=($!)
cleanup() {
    local status=$?
    if [[ $status -ne 0 ]]; then
        echo "----- services and listening ports -----"
        journalctl --no-pager -u srp_gateway -u 'srp_proxy@*' | tail -100
        ss -tlnp
    fi
    kill "${APPS[@]}" || true
    rm -rf "$WORK"
}
trap cleanup EXIT
# Two HTTPS applications that share port 443 (SNI routing).
for service in app:5443 www:5444; do
    name=${service%:*}
    openssl req -x509 -newkey ed25519 -nodes -days 1 -subj "/CN=$name.example.com" \
        -addext "subjectAltName=DNS:$name.example.com" \
        -keyout "$WORK/$name.key" -out "$WORK/$name.crt" 2> /dev/null
    openssl s_server -quiet -www -accept "127.0.0.1:${service#*:}" \
        -cert "$WORK/$name.crt" -key "$WORK/$name.key" > /dev/null 2>&1 &
    APPS+=($!)
done

echo "==> first run: install everything"
playbook

echo "==> HTTP request through the tunnel"
answer=$(curl --fail --silent --show-error --retry 20 --retry-delay 1 \
    --retry-all-errors http://127.0.0.1:80/)
[[ $answer == "hello from the application" ]]

echo "==> two HTTPS services on port 443"
for name in app www; do
    curl --fail --silent --show-error --retry 20 --retry-delay 1 --retry-all-errors \
        --cacert "$WORK/$name.crt" --resolve "$name.example.com:443:127.0.0.1" \
        --output /dev/null "https://$name.example.com/"
done

echo "==> both services report the request to syslog"
for program in srp_gateway srp_proxy; do
    for _ in {1..50}; do
        grep -q "$program .* FLOW .*result=closed" "$WORK/syslog.log" && continue 2
        sleep 0.2
    done
    echo "no FLOW event from $program:"
    cat "$WORK/syslog.log"
    exit 1
done

echo "==> second run: must not change anything"
playbook | tee "$WORK/second.log"
if grep -E 'changed=[1-9]' "$WORK/second.log"; then
    echo "the playbook is not idempotent"
    exit 1
fi
echo "==> all checks passed"
