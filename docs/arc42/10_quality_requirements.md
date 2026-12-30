# Quality Requirements

## Overview

The system’s quality goals are driven by the need for secure, reliable, and simple service exposure in private networks.

## Security

The communication between gateway and proxy must be encrypted and protected from casual interception. This is essential because the relay is a public network entry point.

## Reliability

The system must keep the relay stable enough for ongoing use. Port validation, clean shutdown behavior, and clear error handling contribute to this.

## Performance

The architecture must forward traffic efficiently so that the relay does not become a bottleneck for typical self-hosted services. This is especially important for both TCP and UDP use cases.

## Transparency

The system should not require application-level changes or protocol rewriting. Clients and internal services should continue to operate as expected.

## Operability

The deployment must remain simple enough for self-hosted use. Clear configuration, low external dependency, and understandable runtime behavior are key quality goals.

## Maintainability

The system should remain easy to understand and extend as the project grows. This is supported by modular separation between gateway, proxy, and shared logic.

## Quality scenarios

| ID | Quality | Scenario (stimulus → expected response) | Checked by |
|---|---|---|---|
| Q-1 | Security | A peer with an unknown proxy name sends forged signatures → it is never accepted | unit test `rejects_forged_signature_for_weak_placeholder_key` |
| Q-2 | Security | A peer sends a wrong signature or an unknown name → identical answer, no hint which one | unit test `rejects_unknown_proxy_with_the_same_answer` |
| Q-3 | Security | A man in the middle relays a valid signature from another TLS session → rejected | unit test `rejects_signature_relayed_from_another_tls_session` |
| Q-4 | Security | A peer connects and stays silent → disconnected after the handshake timeout | e2e `silent_peer_is_disconnected_after_the_handshake_timeout` |
| Q-5 | Security | Datagrams from thousands of spoofed sources → memory bounded (4,096 clients, 120 s idle timeout) | unit tests of the UDP client table |
| Q-6 | Reliability | The gateway goes away → the proxy exits with an error so its supervisor restarts it | e2e `*_proxy_fails_when_the_gateway_goes_away` |
| Q-7 | Reliability | A malformed datagram or fragment arrives through the tunnel → dropped, tunnel keeps working | unit tests of `shared::datagram` and `shared::fragmentation` |
| Q-8 | Reliability | The requested port is taken → the proxy receives the reason and exits with an error | e2e `config_request_for_a_taken_*_port_is_rejected*` |
| Q-9 | Reliability | Ctrl+C or SIGTERM while connections or handshakes are open → both components stop promptly and cleanly | e2e `shutdown_*` |
| Q-10 | Performance | 150 simultaneous TCP connections through one tunnel → all served | e2e `tcp_more_than_100_simultaneous_connections` |
| Q-11 | Transparency | A client half-closes its TCP connection → the application sees EOF and can still answer | e2e `tcp_half_close_reaches_the_application` |
| Q-12 | Operability | Gateway, proxy and application in separate networks (Docker or namespaces) → HTTP and UDP work | `testing/netns-e2e.sh` (CI), `testing/compose.yml` |
| Q-13 | Transparency | The application speaks first (SMTP, MySQL) → the client receives the greeting without sending anything | e2e `tcp_application_may_speak_first` |
| Q-14 | Security (integrity) | One side resets its TCP connection → the other side sees a reset, not a complete transfer | e2e `tcp_reset_by_*` |
| Q-15 | Reliability | Clients use up the gateway's file descriptors → no busy loop, service resumes when they leave | `testing/netns-e2e.sh` |
| Q-16 | Security | Someone answers at the gateway's address without the gateway's key → the proxy refuses the connection | e2e `proxy_refuses_a_gateway_with_another_key` |
| Q-17 | Security | A proxy asks for a port outside its `allowed_ports` → rejected with a reason, the port stays closed | e2e `proxy_may_only_expose_its_allowed_ports` |
| Q-18 | Security | Many peers connect without logging in → at most 256 are kept, tunnels keep working | e2e `pending_handshakes_are_limited` |
| Q-19 | Operability | An administrator runs the Ansible playbook on fresh hosts → a working tunnel without manual steps; a second run changes nothing | `testing/ansible/run.sh` (CI) |
| Q-20 | Performance | One client downloads or uploads through the tunnel on a 4-core server → at least 1 Gbit/s, less than 1 ms added to a round trip | [`testing/benchmark.py`](../benchmark.md) (by hand) |
| Q-21 | Security | Forged source addresses fill the UDP client table, or the proxy runs out of file descriptors → new clients are still served | Unit test `flood_of_addresses_does_not_lock_out_new_clients`; `testing/netns-e2e.sh` |
| Q-22 | Transparency | Two HTTPS services with their own certificates share one port → each client reaches the service it asks for, with TLS end-to-end | e2e `clients_reach_the_application_they_ask_for`; `testing/netns-e2e.sh` |
| Q-23 | Reliability | On a shared port, clients stay silent or another proxy disconnects → the other services keep working | e2e `silent_clients_do_not_block_others`, `a_proxy_that_leaves_does_not_affect_the_others` |
| Q-24 | Security | A proxy asks for a server name outside its `allowed_server_names`, or for the whole port → rejected with a reason | e2e `a_proxy_may_only_use_its_allowed_server_names` |
| Q-25 | Operability | An administrator wants to know who used a service → gateway and proxy report each connection with matching number and sizes | e2e `tcp_connection_is_reported_by_both_sides`; `testing/netns-e2e.sh` (CI) |
| Q-26 | Security | Someone fails to log in → the syslog server learns address and reason, and a crafted proxy name cannot forge an event | e2e `failed_logins_are_reported_with_the_address` |
| Q-27 | Security, Operability | A flood of connections → at most `max_messages_per_minute` events of that kind, others still arrive, the rest is counted | unit test `flood_is_limited_reported_and_does_not_hide_other_events` |
| Q-28 | Reliability | The syslog server hangs or is unreachable → forwarding and shutdown are not delayed, memory stays bounded | e2e `tunnel_works_while_the_syslog_server_hangs`; unit test `unreachable_server_neither_blocks_nor_uses_up_memory` |
| Q-29 | Transparency | A client sends UDP datagrams of up to 65,507 bytes → they arrive unchanged | e2e `udp_datagrams_larger_than_a_quic_packet_arrive` |
| Q-30 | Security | A user transfers data through the VPN → the content is not readable on the gateway; a device with an unknown key gets no connection | `testing/wireguard-e2e.sh` (CI) |
| Q-31 | Reliability | The path between proxy and gateway gets narrower during operation → VPN transfers continue without a restart | `testing/wireguard-e2e.sh` (CI) |
| Q-32 | Security | Fragments are lost or never completed → at most 64 incomplete datagrams are kept, later ones still arrive | unit test `lost_fragments_do_not_use_up_memory_or_block_later_messages` |
| Q-33 | Reliability | One client of a tunnel stops reading during a download → the other clients of the tunnel are still served | e2e `tcp_client_that_stops_reading_does_not_block_others` |
| Q-34 | Security | One client opens more than 128 TCP connections → the further ones are closed, and it is served again after closing some | `testing/netns-e2e.sh` (CI); unit tests of `connection_limit` |
