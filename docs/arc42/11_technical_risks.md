# Risks and Technical Debts

This chapter lists what is still open in version 1.2 and, in section 11.2, the problems that were found and fixed on the way there. Most of them come from a code review of `main` at commit `61ce3a5`, before the refactoring for version 1.0.

Priority: **P0** = fix immediately, **P1** = fix before the next release, **P2** = should fix, **P3** = nice to have.

The code refers to entries by ID; `TODO(<ID>)` marks open ones. When you fix an entry, move it to section 11.2: one sentence for the problem and one for the solution.

## 11.1 Open

| ID | Prio | Risk or debt | Possible measure |
|---|---|---|---|
| SEC-4 | P2 | **Login can be blocked.** At most 256 connections may be in the handshake at a time, for at most 10 s each. An attacker who keeps all slots busy stops proxies from logging in during the attack. Established tunnels are not affected. | Limit pending handshakes per source address. |
| SEC-5 | P2 | **Unrestricted ports by default.** A proxy without an entry in `allowed_ports` may expose any port of the gateway. Likewise, a proxy without an entry in `allowed_server_names` may use any server name on a shared port, for example a more specific name than another proxy's wildcard. | Make the entries mandatory in the next major version. |
| SEC-6 | P2 | **UDP sessions can be displaced.** The number of UDP clients per tunnel is limited, and a new client replaces the one that has been silent the longest. With a flood of forged source addresses, an attacker can therefore displace real clients that pause between datagrams. Such a client is served again at once, but the application sees it as a new one. | Limit the rate of new clients per tunnel. |
| SEC-10 | P2 | **New clients of a shared port can be delayed.** At most 1,024 clients per shared port may be waiting to be identified, for at most 10 s each. An attacker needs at least 8 addresses to keep all places busy (SEC-12), which delays new clients on this port. Established connections and other ports are not affected. | Lower the limit per source address (SEC-12) for this phase. |
| SEC-11 | P3 | **Syslog is not encrypted.** Events contain client addresses and proxy names, and anyone on the path to the syslog server can read or forge them. The user guide recommends a server on the same host or in a trusted network. | Syslog over TLS (RFC 5425). |
| SEC-12 | P2 | **Many clients can use up memory together.** The gateway buffers up to about 3 MB for each client that reads more slowly than the application sends. One address is limited to 128 connections (about 350 MB), but an attacker with several addresses can still exhaust a small server. | Limit the memory of all clients together, by ending the connections that have been stuck for longest. |
| BUG-8 | P2 | **No built-in reconnect.** The proxy exits with an error when the tunnel is lost and relies on systemd or Docker to restart it (chapter 9, decision 8). They cannot tell a wrong configuration from an outage, so a misconfigured proxy is restarted every 5 s, too. | Reconnect loop with increasing delays; separate exit code for configuration errors. |
| BUG-12 | P3 | **Relative paths depend on the working directory**, not on the location of the config file. Documented in the user guide; a change would break existing setups. | Resolve paths relative to the config file in the next major version. |
| PERF-1 | P2 | **One connection is slow over long distances.** QUIC's default window of 1.25 MB per stream limits it to about 180 Mbit/s at a round trip of 50 ms, and to more on shorter paths. Several connections together are faster. Larger windows were measured and rejected for now (chapter 9, decision 17). | Limit the memory of all clients together (SEC-12), then use larger windows. |
| PERF-6 | P3 | **Uploads gain little from the single thread in the proxy.** The gateway hands packets over between its threads. | One thread per tunnel in the gateway, instead of one pool for all. |
| PERF-3 | P3 | The UDP path copies every datagram once more than necessary. | Read directly into the buffer that is sent. |
| TD-4 | P3 | The forwarding loops use `anyhow` internally. All library APIs have typed errors (#57). | Typed errors there, too. |
| TD-6 | P2 | **IPv4 addresses only.** Host names, such as Docker service names, cannot be used as `app_addr`. | Accept host names and resolve them. |
| TD-9 | P3 | `rustls::crypto::ring::default_provider` is deprecated since rustls 0.23.48 (no post-quantum key exchange). The warning is suppressed in `srp_proxy::crypto_provider`. | Decide between `aws-lc-rs`, which needs a C toolchain, and keeping `ring`, for both binaries. |
| TD-10 | P3 | `srp_proxy/src/lib.rs` holds the options, the key files, the QUIC connection, the handshake and the run loop. The gateway has a module for each. The choice of the unspecified local address (`0.0.0.0` or `::`) exists three times (`srp_proxy::lib`, `srp_proxy::forward_udp`, `shared::syslog`). | Split it into `endpoint`, `handshake` and `lib`, like the gateway; one helper in `shared` for the address. |
| TD-11 | P3 | **Long functions in the UDP path.** `forward_udp` has almost 100 lines in the gateway and in the proxy, because the loop also handles every single datagram. | One small function per direction; the loop only decides what to do next. |

## 11.2 Fixed

### Security

| ID | Prio | Problem | Solution |
|---|---|---|---|
| SEC-1 | P0 | Unknown proxy names were checked against an invalid placeholder key, for which about a quarter of all forged signatures were accepted. Anyone could log in. | Valid random placeholder key, `verify_strict`, and unknown names always fail. Test `rejects_forged_signature_for_weak_placeholder_key`. |
| SEC-2 | P1 | The proxy accepted every gateway certificate, so an attacker on the network path could take over a session. | The proxy checks the gateway's public key (chapter 9, decision 10), and its signature is bound to the TLS session (decision 7). Test `proxy_refuses_a_gateway_with_another_key`. |
| SEC-3 | P1 | The time an answer took revealed whether a proxy name exists. | All keys are loaded at startup (`KeyStore`), and both cases do the same work. |
| SEC-4 | P1 | Peers that never completed the handshake used up memory without limit. | Timeout of 10 s and at most 256 pending handshakes. Test `pending_handshakes_are_limited`. Remaining risk: section 11.1. |
| SEC-5 | P2 | A proxy could expose any port, and the gateway had no means to prevent it. | `allowed_ports` in the gateway config. Test `proxy_may_only_expose_its_allowed_ports`. Two sessions under one name remain possible on purpose: a restarted proxy must be able to log in before its old session has timed out. |
| SEC-6 | P2 | Forged UDP source addresses used up memory and file descriptors without limit. After a first fix, they could still lock out new clients by keeping the client table full. | Idle timeout of 120 s, at most 4,096 clients per tunnel, and the client silent for longest makes room for a new one, also when file descriptors run out (`shared::client_table`). Test `flood_of_addresses_does_not_lock_out_new_clients`; `testing/netns-e2e.sh`. Remaining risk: section 11.1. |
| SEC-7 | P3 | The healthchecks URL, which contains a secret, could end up in the log. | The URL is removed from error messages. |
| SEC-8 | P3 | The Docker images ran as root and contained the Rust toolchain. | Multi-stage build, slim base image, unprivileged user (uid 10001). |
| SEC-12 | P2 | One client could use up the gateway's memory with downloads that it does not read: about 300 MB for 100 connections, and a tunnel allows 4,096. | At most 128 connections per client address (chapter 9, decision 18). Unit tests of `connection_limit`; `testing/netns-e2e.sh`. Remaining risk: section 11.1. |
| SEC-9 | P3 | `humantime` depends on an unmaintained crate (RUSTSEC-2026-0542). | Timestamps are formatted with `time`. |

### Functional errors

| ID | Prio | Problem | Solution |
|---|---|---|---|
| BUG-1 | P0 | The proxy only worked with a gateway on localhost, because its socket was bound to `127.0.0.1` (#49). | Bind to the unspecified address. Checked by `testing/netns-e2e.sh`. |
| BUG-2 | P1 | Names, keys and ports in the Docker test setup did not match (#49). | Consistent configuration, plus a UDP service. |
| BUG-3 | P1 | When a client closed only its sending direction, the application never saw the end of the data. | Each direction ends on its own. Test `tcp_half_close_reaches_the_application`. |
| BUG-4 | P1 | The gateway checked whether a port was free, but bound it only after it had confirmed the tunnel. The bind could still fail. | The port is bound before the answer is sent. |
| BUG-5 | P2 | Peers in the handshake could delay a shutdown of the gateway. | The handshake reacts to the shutdown signal. |
| BUG-6 | P2 | One malformed datagram ended the whole UDP tunnel. | The datagram is logged and dropped. |
| BUG-7 | P2 | UDP datagrams above 1,406 bytes were dropped, and temporarily above 1,154 bytes after packet loss. A WireGuard VPN with default settings connected, but transfers hung. | Large datagrams are split (chapter 9, decision 15). Tests `udp_datagrams_larger_than_a_quic_packet_arrive` and `testing/wireguard-e2e.sh`. |
| BUG-9 | P2 | Conflicting log flags were accepted, help texts and `--version` were missing (#60). | Defined with `clap`. |
| BUG-10 | P3 | Starting two proxies in one process caused a panic. | An installed crypto provider is kept. |
| BUG-11 | P3 | CI uploaded a file that did not exist. | Path corrected. |
| BUG-13 | P2 | The proxy did not learn why the gateway had rejected it. | The gateway waits until the answer has arrived. Test `config_rejection_reason_reaches_the_proxy`. |
| BUG-14 | P2 | The environment variable `HEALTHCHECKS_URL` was ignored. | Read in `shared::service::run`. |
| BUG-15 | P2 | The gateway kept a record of every finished connection (memory leak). | Finished tasks are removed at once. |
| BUG-16 | P2 | `systemctl stop` and `docker stop` killed the process without a clean shutdown. | SIGTERM is handled like Ctrl+C. |
| BUG-17 | P2 | The proxy ignored a shutdown while it was connecting. | The setup reacts to the shutdown signal. Test `proxy_shutdown_is_not_blocked_while_connecting`. |
| BUG-18 | P1 | Applications that speak first (SMTP, FTP, MySQL) hung, because the proxy learned about a client only from its first data. | The gateway sends one byte when it opens a client stream (`shared::tcp_relay`). Test `tcp_application_may_speak_first`. |
| BUG-19 | P1 | When file descriptors ran out, the gateway retried `accept` without a pause: one CPU core at 100 % and about 40 MB of log in 3 s. | Pause of 1 s after a failed `accept`. Checked by `testing/netns-e2e.sh`. |
| BUG-20 | P1 | A connection reset reached the other side as a normal end, so a truncated transfer looked complete. | Resets are passed on. Tests `tcp_reset_by_*`. |
| BUG-21 | P3 | A lasting error on a UDP socket would have been retried without a pause. Found by reading the code, not observed. | Pause of 100 ms. |
| BUG-22 | P1 | The proxy did not exit after losing the gateway if a client had finished sending and the application stayed silent, so its supervisor did not restart it. | Every connection also watches the tunnel (`shared::tcp_relay`). Test `proxy_with_a_half_closed_connection_notices_that_the_gateway_is_gone`. |
| BUG-23 | P2 | A proxy that was stopped while it was still connecting exited without telling the gateway. If the gateway had already opened the port, it kept it for up to 30 s and rejected the restarted proxy with "Address already in use". | The proxy closes the connection and waits until this is sent. Test `the_gateway_learns_about_a_shutdown_during_the_handshake`. |

### Performance and technical debt

| ID | Prio | Problem | Solution |
|---|---|---|---|
| PERF-1 | P2 | A tunnel could only carry 100 TCP connections at a time. | 4,096 connections, and keep-alives. Remaining: section 11.1. |
| PERF-2 | P2 | Every login read a key file inside the async runtime. | Loaded at startup, see SEC-3. |
| PERF-3 | P3 | The queue for UDP answers could grow without limit. | Bounded queue. Remaining: section 11.1. |
| PERF-4 | P3 | TCP data was copied in chunks of 8 KiB. | Chunks of 32 KiB (chapter 9, decision 17). |
| PERF-5 | P3 | CI and Docker builds compiled everything from scratch. | Build caches. |
| TD-1 | P1 | There were no tests (#24). | Unit tests, in-process end-to-end tests (`e2e_tests/`), and tests of the real binaries across network namespaces (`testing/netns-e2e.sh`). |
| TD-2 | P1 | The handshake was implemented twice, in both `main.rs` files (#55, #56). | `shared::protocol`. |
| TD-3 | P1 | Config loading, startup and UDP framing were duplicated (#56). | `config::load`, `service::run`, `shared::datagram`. |
| TD-5 | P2 | CI did not check code quality (#17, #26). | CI jobs for formatting, clippy, documentation, dependencies, the minimum Rust version and names. |
| TD-7 | P2 | Builds were not reproducible, and crate settings differed (#55). | `Cargo.lock` is committed; shared settings in the workspace manifest. |
| TD-8 | P3 | Misleading names, dead code and typos (#55). | Cleaned up. |
