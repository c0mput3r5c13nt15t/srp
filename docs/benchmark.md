# Benchmark

SRP forwards about 2.4 Gbit/s of TCP traffic on a small server, slightly less than rathole with encryption (2.8 Gbit/s) and about half of what frp reaches (4.4 Gbit/s). It adds about 0.1 ms to a round trip, less than frp.

| | Throughput (Gbit/s) | min to max | Round trip (µs) |
|---|---|---|---|
| Direct, without a tunnel | 18.09 | 17.83 to 19.20 | 34 |
| **SRP** | **2.38** | 2.31 to 2.45 | **149** |
| rathole 0.5.0, not encrypted | 8.37 | 8.18 to 9.24 | 108 |
| rathole 0.5.0, noise encryption | 2.83 | 2.56 to 3.21 | 111 |
| frp 0.65.0, TLS (default) | 4.36 | 4.24 to 4.58 | 247 |

Measured on 22 December 2026 on a virtual machine with 4 cores (Intel Xeon, 2.1 GHz) at version 1.0.0. The throughput is the median of three runs of 4 seconds with one TCP connection (`iperf3`), the round trip the median for messages of 64 bytes.

## What the numbers mean

- Client, gateway, proxy and application share one machine and its 4 cores. The numbers compare the programs; they do not predict the speed over a real network.
- SRP always encrypts, so compare it with the encrypted variants. QUIC runs in user space on top of UDP and needs more CPU time per byte than TLS over TCP.
- Most home internet connections are slower than 1 Gbit/s, so SRP is not the bottleneck there.
- Over long distances, a single connection is limited by QUIC's flow-control window (PERF-1 in [arc42 chapter 11](arc42/11_technical_risks.md)). This was not measured.

## Repeat the measurement

```bash
cargo build --release --locked
testing/benchmark.py                                                   # SRP and direct
testing/benchmark.py --rathole path/to/rathole --frp path/to/frp_dir   # with the others
```

It needs `iperf3` and Python 3 and takes about 15 seconds per program. Download [rathole](https://github.com/rathole-org/rathole/releases) and [frp](https://github.com/fatedier/frp/releases) from their release pages.
