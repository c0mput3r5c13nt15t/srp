#!/usr/bin/env python3
#  SRP - Secure Reverse Proxy
#  Copyright (C) 2026  SRP Team
#  SPDX-License-Identifier: AGPL-3.0-or-later
"""Compare SRP with a direct connection, rathole and frp on this machine.

Measures TCP throughput in both directions with iperf3 and the round trip of a
small message.
Everything runs on 127.0.0.1, so the result shows the cost of the programs,
not of a real network. See docs/benchmark.md.

Usage: testing/benchmark.py [--rathole PATH] [--frp DIR] [--rounds N] [--seconds N]
Needs: iperf3, and SRP built with `cargo build --release`.
"""

import argparse
import dataclasses
import json
import pathlib
import socket
import statistics
import subprocess
import tempfile
import threading
import time

REPO = pathlib.Path(__file__).resolve().parent.parent
KEYS = REPO / "examples/keys"
IPERF, ECHO = 5201, 5202  # ports of the two applications


def srp(work, _, tunnel, ports):
    """Two proxies, because each SRP proxy exposes one port."""
    (work / "gateway.toml").write_text(f"""
[gateway]
bind_addr = "127.0.0.1"
bind_port = {tunnel}
private_key = "{KEYS}/sample_privkey_gateway.pem"
[gateway.pubkeys]
tcp_proxy = "{KEYS}/sample_pubkey_tcp.pem"
""")
    commands = [[REPO / "target/release/srp_gateway", "-c", work / "gateway.toml"]]
    for app, exposed in ports.items():
        config = work / f"proxy-{app}.toml"
        config.write_text(f"""
[proxy]
name = "tcp_proxy"
gateway_addr = "127.0.0.1"
gateway_port = {tunnel}
gateway_pubkey = "{KEYS}/sample_pubkey_gateway.pem"
app_addr = "127.0.0.1"
app_port = {app}
expose_addr = "127.0.0.1"
expose_port = {exposed}
protocol = "tcp"
private_key = "{KEYS}/sample_privkey_tcp.pem"
""")
        commands.append([REPO / "target/release/srp_proxy", "-c", config])
    return commands


def rathole(work, binary, tunnel, ports, noise=False):
    server = client = ""
    if noise:
        out = subprocess.run([binary, "--genkey"], capture_output=True, text=True, check=True)
        keys = [line.strip() for line in out.stdout.splitlines() if line and " " not in line.strip()]
        private, public = keys[:2]
        kind = '[{0}.transport]\ntype = "noise"\n[{0}.transport.noise]\n'
        server = kind.format("server") + f'local_private_key = "{private}"\n'
        client = kind.format("client") + f'remote_public_key = "{public}"\n'
    s = f'[server]\nbind_addr = "127.0.0.1:{tunnel}"\ndefault_token = "t"\n{server}'
    c = f'[client]\nremote_addr = "127.0.0.1:{tunnel}"\ndefault_token = "t"\n{client}'
    for app, exposed in ports.items():
        s += f'[server.services.s{app}]\nbind_addr = "127.0.0.1:{exposed}"\n'
        c += f'[client.services.s{app}]\nlocal_addr = "127.0.0.1:{app}"\n'
    (work / "server.toml").write_text(s)
    (work / "client.toml").write_text(c)
    return [[binary, "--server", work / "server.toml"], [binary, "--client", work / "client.toml"]]


def rathole_noise(work, binary, tunnel, ports):
    return rathole(work, binary, tunnel, ports, noise=True)


def frp(work, directory, tunnel, ports):
    (work / "frps.toml").write_text(f'bindAddr = "127.0.0.1"\nbindPort = {tunnel}\n')
    config = f'serverAddr = "127.0.0.1"\nserverPort = {tunnel}\n'
    for app, exposed in ports.items():
        config += f'[[proxies]]\nname = "p{app}"\ntype = "tcp"\nlocalPort = {app}\nremotePort = {exposed}\n'
    (work / "frpc.toml").write_text(config)
    directory = pathlib.Path(directory)
    return [[directory / "frps", "-c", work / "frps.toml"], [directory / "frpc", "-c", work / "frpc.toml"]]


def serve_echo():
    server = socket.create_server(("127.0.0.1", ECHO))

    def echo(connection):
        connection.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        while data := connection.recv(4096):
            connection.sendall(data)

    while True:
        threading.Thread(target=echo, args=(server.accept()[0],), daemon=True).start()


def throughput(port, seconds, download):
    """Gbit/s from application to client (download) or the other way round."""
    direction = ["--reverse"] if download else []
    out = subprocess.run(
        ["iperf3", "-c", "127.0.0.1", "-p", str(port), "-t", str(seconds), "-J", *direction],
        capture_output=True, text=True, check=True,
    )
    return json.loads(out.stdout)["end"]["sum_received"]["bits_per_second"] / 1e9


def round_trip(port, count=2000):
    """Median round trip of 64 bytes in microseconds."""
    with socket.create_connection(("127.0.0.1", port), timeout=10) as s:
        s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        times = []
        for _ in range(count):
            start = time.perf_counter()
            s.sendall(b"x" * 64)
            received = 0
            while received < 64:
                received += len(s.recv(64))
            times.append(time.perf_counter() - start)
    return statistics.median(times) * 1e6


@dataclasses.dataclass
class Measurements:
    """One value per round."""
    downloads: list = dataclasses.field(default_factory=list)
    uploads: list = dataclasses.field(default_factory=list)
    round_trips: list = dataclasses.field(default_factory=list)


def median_and_range(values):
    return f"{statistics.median(values):.2f} ({min(values):.2f} to {max(values):.2f})"


def wait_until_ready(port):
    deadline = time.time() + 15
    while True:
        try:
            return round_trip(port, 1)
        except OSError:
            if time.time() > deadline:
                raise
            time.sleep(0.1)


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--rathole", help="path of the rathole binary")
    parser.add_argument("--frp", help="directory with frps and frpc")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--seconds", type=int, default=4)
    args = parser.parse_args()

    candidates = {"direct": None, "srp": (srp, None)}
    if args.rathole:
        path = pathlib.Path(args.rathole).resolve()
        candidates["rathole (not encrypted)"] = (rathole, path)
        candidates["rathole (noise)"] = (rathole_noise, path)
    if args.frp:
        candidates["frp (TLS)"] = (frp, pathlib.Path(args.frp).resolve())

    processes = []

    def start(command):
        processes.append(subprocess.Popen(
            [str(c) for c in command], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL))

    results = {name: Measurements() for name in candidates}
    with tempfile.TemporaryDirectory() as directory:
        try:
            start(["iperf3", "-s", "-B", "127.0.0.1", "-p", IPERF])
            threading.Thread(target=serve_echo, daemon=True).start()
            targets = {}
            for i, (name, candidate) in enumerate(candidates.items()):
                ports = {IPERF: IPERF, ECHO: ECHO}
                if candidate:
                    setup, binary = candidate
                    ports = {IPERF: 18000 + 10 * i, ECHO: 18001 + 10 * i}
                    work = pathlib.Path(directory) / str(i)
                    work.mkdir()
                    for command in setup(work, binary, 18002 + 10 * i, ports):
                        start(command)
                        time.sleep(0.5)
                wait_until_ready(ports[ECHO])
                targets[name] = ports
            # Alternate between the candidates, so that a change in the load
            # of the machine affects all of them.
            for _ in range(args.rounds):
                for name, ports in targets.items():
                    result = results[name]
                    result.downloads.append(throughput(ports[IPERF], args.seconds, download=True))
                    result.uploads.append(throughput(ports[IPERF], args.seconds, download=False))
                    result.round_trips.append(round_trip(ports[ECHO]))
        finally:
            for process in processes:
                process.kill()

    print("| | Download (Gbit/s) | Upload (Gbit/s) | Round trip (µs) |\n|---|---|---|---|")
    for name, result in results.items():
        print(f"| {name} | {median_and_range(result.downloads)} | {median_and_range(result.uploads)} "
              f"| {statistics.median(result.round_trips):.0f} |")


if __name__ == "__main__":
    main()
