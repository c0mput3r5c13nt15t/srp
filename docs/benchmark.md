# Benchmark

SRP forwards 3.7 Gbit/s of downloads and 2.5 Gbit/s of uploads over TCP on a small server, and 7.2 and 5.2 Gbit/s on a current laptop. Downloads are at least as fast as with rathole with encryption and reach 85 to 100 % of frp. Uploads reach 79 to 90 % of rathole and 61 to 71 % of frp. SRP adds about 0.1 ms or less to a round trip, less than frp.

## Small server

| | Download (Gbit/s) | Upload (Gbit/s) | Round trip (µs) |
|---|---|---|---|
| Direct, without a tunnel | 17.03 (14.46 to 17.33) | 17.24 (16.65 to 17.72) | 43 |
| **SRP** | **3.73** (3.10 to 3.82) | **2.47** (2.17 to 2.50) | **156** |
| rathole 0.5.0, not encrypted | 9.24 (8.37 to 9.90) | 9.21 (8.13 to 9.67) | 123 |
| rathole 0.5.0, noise encryption | 3.25 (3.00 to 3.62) | 3.14 (3.03 to 3.68) | 136 |
| frp 0.65.0, TLS (default) | 4.38 (4.02 to 4.61) | 4.08 (4.06 to 4.26) | 301 |

Measured on 30 December 2026 on a virtual machine with 4 cores (Intel Xeon, 2.6 GHz) with the changes for version 1.2.0. The throughput is the median of three runs of 3 seconds with one TCP connection (`iperf3`), with the lowest and highest value; the round trip is the median for messages of 64 bytes. A download goes from the application to the client.

Compared with version 1.1.0 on the same machine, downloads are about 80 % and uploads about 10 % faster. [arc42 chapter 9](arc42/09_architecture_decisions.md), decision 17, describes what we tried, what helped and what did not.

## Laptop

| | Download (Gbit/s) | Upload (Gbit/s) | Round trip (µs) |
|---|---|---|---|
| Direct, without a tunnel | 35.83 (35.82 to 36.85) | 36.93 (36.58 to 37.45) | 16 |
| **SRP** | **7.18** (7.14 to 7.30) | **5.18** (5.08 to 5.29) | **56** |
| rathole 0.5.0, not encrypted | 16.10 (14.97 to 16.49) | 11.08 (11.05 to 11.81) | 48 |
| rathole 0.5.0, noise encryption | 5.84 (5.80 to 5.86) | 5.73 (5.65 to 5.75) | 56 |
| frp 0.65.0, TLS (default) | 7.19 (6.19 to 7.50) | 7.33 (7.27 to 7.54) | 75 |

Measured on 30 December 2026 with version 1.2.0 before its release, on a laptop with an AMD Ryzen 7 255 and EndeavourOS, with three runs of 4 seconds. Uploads did not get faster here: version 1.0.0 reached 5.31 Gbit/s the day before. Downloads were not measured then.

## What the numbers mean

- Client, gateway, proxy and application share one machine and its CPU cores. The numbers compare the programs; they do not predict the speed over a real network.
- Compare the programs within one table, not across the two: the laptop is faster for all of them.
- SRP always encrypts, so compare it with the encrypted variants. QUIC runs in user space on top of UDP and needs more CPU time per byte than TLS over TCP.
- Most home internet connections are slower than 1 Gbit/s, so SRP is not the bottleneck there.
- Over long distances, a single connection is limited by QUIC's flow-control window (PERF-1 in [arc42 chapter 11](arc42/11_technical_risks.md)): with a simulated round trip of 50 ms to about 180 Mbit/s.

## Repeat the measurement

```bash
cargo build --release --locked
testing/benchmark.py                                                   # SRP and direct
testing/benchmark.py --rathole path/to/rathole --frp path/to/frp_dir   # with the others
```

It needs `iperf3` and Python 3 and takes about 30 seconds per program. Download [rathole](https://github.com/rathole-org/rathole/releases) and [frp](https://github.com/fatedier/frp/releases) from their release pages.
