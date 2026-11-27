# ADR 1602. Tri-path encrypted CapyDataPlane

Status: Accepted  
Date: 2026-11-24

## Decision

A native owner of the winning pinned TLS 1.3 connection supplies the M1 data root. The Android Service and Windows Node Host own record keys and carrier workers. The deterministic Core, UI, kernel drivers and privileged Broker remain outside the key schedule. A Route retains its existing profile, consent, epoch and leases. A switch changes its carrier. All CDP1 binding and path metadata travels over the committed v2 control channel.

The exporter context consists of the lower and higher Node UUIDs, Session UUID and committed connection UUID, each occupying 16 bytes. The exporter label is `EXPORTER-CapyIO-M1-DataRoot`. HKDF-SHA256 extracts from the 32-byte root using the ASCII salt `CapyIO/CDP1`. Key and IV expansion use `data-key` and `data-iv`, followed by Session, Route, Stream, epoch (8 bytes), sender Node, receiver Node and generation (4 bytes). Session proof keys use `probe-key` and `probe-iv` followed by Session, sender, receiver and generation. Integers use network byte order. The traffic nonce XORs the 12-byte IV with four zero bytes followed by the packet number.

The same CDP1 bytes travel over one UDP datagram or a TCP stream with a four-byte big-endian length prefix. The header is 32 bytes of associated data. The tag is 16 bytes. Datagram records fit within 1,200 bytes. The framed codec accepts at most 65,536 plaintext bytes. Native migrating bindings limit individual units to 1,144 bytes so a retry can fit every carrier. Reliable CAVC slices use bounded batches and cumulative ACKs. The decoder receives contiguous bytes through its inherited stdin. Audio fragments omit the constant CPYA prefix and the binding fields supplied by the negotiated stream. The Windows Node restores them before sending microphone fragments to the ring worker. The speaker path applies the inverse mapping. The Broker verifies that the media pipe server owns the lifecycle request, then passes the open handle to its child. The Node verifies the connecting Broker against SCM.

A receiver authenticates a record before committing its replay bitmap. Each direction owns one counter across paths. Data delivery has a separate unit sequence, bounded reliable retention, and a reverse cumulative ACK. An unacknowledged unit is resealed with a new packet number. The pair authority negotiates the next data-key generation and receives an acknowledgement. Previous receive keys overlap for up to two seconds. The record layer stops at the packet or time limit. [ADR 1609](1609-cdp1-pipelined-sliding-window-and-coalesced-ack.md) widens the replay bitmap to 1,024 packets and pipelines 512 reliable units within 4 MiB. Its cumulative ACK policy preserves the 32-byte header and key schedule.

Candidates are ordered ADB USB, USB RNDIS, LAN and Tailscale. A timed random challenge and authenticated echo must traverse the same candidate. A sender duplicates the same sealed record on the previous validated path for up to 100 ms during promotion. Session probe keys rotate independently through authenticated PathOffers. Interface inventory changes replace the affected socket and require new proof. Warm paths remain available during migration. A validated lower-tier path can take over on socket closure or after three missed probes. Promotion requires three successes and one second of stability. The Windows provider reads typed USB transport identity and authorization from an existing loopback ADB server. Older servers require a physical bus path. It uses a configured SDK executable and transport-scoped forward or reverse mappings with allocated ports. Bidirectional proof establishes which paired Node is accessible through a device. Android recognizes a named Tailscale interface or a tunnel interface carrying a local address in the provider's IPv6 prefix. Both platforms then require a reachable paired IPv4 endpoint and a successful path proof. [Tailscale address allocation](https://tailscale.com/docs/concepts/ipv6)

## Dependency decision

Promote the already locked `ring = 0.17.14` to a direct, exact workspace dependency. Rustls already uses this package in the shipped builds. It supplies ChaCha20-Poly1305, HKDF-SHA256 and OS randomness. Upstream maintains the cryptographic implementation and its platform assembly. The lockfile records the crates.io checksum. The locked package declares `Apache-2.0 AND ISC`. Its distribution includes the BoringSSL and once_cell license notices. The crate is used through Cargo without importing or modifying upstream source. Alternative independent AEAD/HKDF crates would introduce additional crypto implementation and maintenance review. TLS-only streams would leave the datagram and migration requirements unresolved. [Upstream release and license](https://docs.rs/crate/ring/0.17.14/source/LICENSE)

## Interoperability vectors

The root is 32 repetitions of byte 42 hex. The local, peer, Session, Route, Stream and connection UUIDs repeat bytes 01, 02, 03, 04, 05 and 07 respectively. Epoch is 6 and generation is 1. The fixture uses packet number 1, unit sequence 9 and ASCII payload `CDP1 byte fixture`. The independent oracle used Node's OpenSSL-backed HKDF and ChaCha20-Poly1305.

| Field | Hex |
| --- | --- |
| Exporter context | `01010101010101010101010101010101020202020202020202020202020202020303030303030303030303030303030307070707070707070707070707070707` |
| HKDF context | `0303030303030303030303030303030304040404040404040404040404040404050505050505050505050505050505050000000000000006010101010101010101010101010101010202020202020202020202020202020200000001` |
| Key | `26c5c0a7cf715b7419bc7075185b68e036fd4c42523023cbf7fe6e1a662845b3` |
| IV | `bef5b0e003569ecce17fa6f9` |
| Nonce | `bef5b0e003569ecce17fa6f8` |
| AAD | `4344503101010020112233445566778800000001000000000000000100000019` |
| Record with tag | `4344503101010020112233445566778800000001000000000000000100000019957fee575141e45bffffd7d5f05b3534f2e42b3b6f39e3968d475f6c59a1f6f6d4f3ea69e793c73d04` |

## Consequences

The carrier switch operates within the committed Ready control Session. Closing its winning TLS socket still closes the Session and fences its bindings. Retaining a Session across replacement of the control TLS connection requires the separate reciprocal ChannelAttach operation and control replay described in architecture plan §3.2. Old v2 peers cannot activate a new encrypted binding. Route workers stop on authority loss and report failure through their existing control lifecycle. The private unbound controller UDP route has no v2 mapping. Standalone lab tools retain their explicit lab entry points. Hardware performance and device-specific ADB and RNDIS enumeration require physical evidence distinct from the socket fixtures.
