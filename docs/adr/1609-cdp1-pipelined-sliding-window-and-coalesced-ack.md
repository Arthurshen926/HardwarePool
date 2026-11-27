# ADR 1609. CDP1 pipelined sliding window and coalesced ACK

Status: Accepted  
Date: 2026-11-26

## Context

The Wave 2A Tailscale camera run measured 3.41 published 1080p frames/s with a nominal 30 fps source. Each write waited for its last reliable slice to be acknowledged. A 64-unit receive bound included unread contiguous slices, and a full queue discarded new slices without reporting the accepted prefix.

## Decision

Each directional receive key tracks the highest authenticated packet number and 1,024 replay bits across its carriers. An unseen packet up to 1,023 behind that number is eligible for authentication. Only successful AEAD verification commits the bitmap. Rotation gives each key its own window.

OrderedReliable retains at most 512 units and 4 MiB of sequenced plaintext. The receiver admits up to 511 units ahead of its next contiguous sequence under the same byte budget. Migrating channels use at most 1,144 application bytes per unit. Unread and out-of-order application units together occupy at most 4,096 slots on a channel. Under pressure the receiver reports its accepted contiguous prefix and relies on retransmission for the rest.

A frame writer may stream an iterator spanning several windows. Writes advance on cumulative ACKs and return with their tail outstanding. Receivers ACK every 16 contiguous data records or at the end of the available burst and immediately report gaps. ACKs carry the existing eight-byte next expected unit sequence. Senders service ACKs and repair the oldest unacknowledged prefix after two active-path RTTs, clamped to 20–100 ms, with a 30 ms initial estimate. Retries use fresh packet numbers. Idle producers service their retained tail. Clean completion waits for confirmation up to its deadline. Revocation still fences the binding immediately.

## Compatibility and limits

The 32-byte CDP1 wire header, record kinds, cipher, key schedule and interoperability vectors retain the ADR 1602 definitions. Window sizes are local limits with no negotiation field. Deploy both endpoints together for large bursts because older receivers can reject out-of-order units beyond their 64-unit horizon. The native reliable-media demultiplexer can queue one 512-record window of datagram-sized records, including on the framed carrier. Raw stream ports retain their separate 64-record bound. The Android camera exporter passes one CAVC record per JNI write, bounded to a 56-byte header and 4 MiB payload. The 512 full datagrams carry 585,728 application bytes per window. This capacity is a ceiling. Delivered FPS depends on both endpoints, codec, packet loss and path.
