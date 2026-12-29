# Benchmark

SRP forwards about 2.4 Gbit/s of TCP traffic on a small server and 5.3 Gbit/s on a current laptop. That is slightly less than rathole with encryption, and 55 to 76 % of what frp reaches. SRP adds about 0.1 ms or less to a round trip, less than frp.

## Small server

| | Throughput (Gbit/s) | min to max | Round trip (µs) |
|---|---|---|---|
| Direct, without a tunnel | 18.09 | 17.83 to 19.20 | 34 |
| **SRP** | **2.38** | 2.31 to 2.45 | **149** |
| rathole 0.5.0, not encrypted | 8.37 | 8.18 to 9.24 | 108 |
| rathole 0.5.0, noise encryption | 2.83 | 2.56 to 3.21 | 111 |
| frp 0.65.0, TLS (default) | 4.36 | 4.24 to 4.58 | 247 |

Measured on 22 December 2026 on a virtual machine with 4 cores (Intel Xeon, 2.1 GHz) at version 1.0.0. The throughput is the median of three runs of 4 seconds with one TCP connection (`iperf3`), the round trip the median for messages of 64 bytes.

## Laptop

| | Throughput (Gbit/s) | min to max | Round trip (µs) |
|---|---|---|---|
| Direct, without a tunnel | 36.97 | 34.95 to 37.09 | 15 |
| **SRP** | **5.31** | 5.29 to 5.38 | **60** |
| rathole, not encrypted | 12.67 | 8.60 to 14.79 | 48 |
| rathole, noise encryption | 5.66 | 5.37 to 5.76 | 56 |
| frp, TLS (default) | 7.00 | 6.90 to 7.47 | 76 |

Measured with the same script (`testing/benchmark.py`) on 29 December 2026 on a laptop with an AMD Ryzen 7 255 and EndeavourOS. The versions of rathole and frp were not recorded.

## What the numbers mean

- Client, gateway, proxy and application share one machine and its CPU cores. The numbers compare the programs; they do not predict the speed over a real network.
- Compare the programs within one table, not across the two: the laptop is faster for all of them. The order by throughput is the same on both machines.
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
