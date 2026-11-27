# CapyIO data plane

## M3 CDP1 audio playout

PCM uses the existing compact CPYA fragments. When reciprocal offers enable adaptive Opus, a deadline unit with first byte 2 carries one current access unit followed by at most one redundant preceding unit. Each unit starts with four big-endian u64 values (first sequence, first sample index, first timestamp and second timestamp), a discontinuity byte (0 or 1), a big-endian u16 compressed length and 1–480 compressed bytes. Each represents two consecutive 480-frame S16LE packets. The receiver validates bounds and consecutive indices before decoding. A single-byte reverse unit of value 3 reports missing packets or incomplete fragments after a two-packet reorder window. Value 4 requests PCM for the remaining epoch after three failed platform decode attempts. Loss reports are rate-limited and compression holds for three seconds after pressure. Only authenticated, mutually enabled bindings accept the extension.

The jitter target per input is 480 sample frames on USB, 720–1,200 on LAN and 1,200–2,880 on a pressured LAN or Tailscale. Smoothed arrival variation adjusts the target within those limits. The ASRC adjusts consumption using ClockDriftEstimator and occupancy feedback. A playback callback can conceal uncovered sample indices with a decaying signal. Device-clock stability and packet loss are evaluated separately. [ADR 1607](adr/1607-omnidirectional-mixing-audio-hub-and-asrc.md)


## Encrypted personal mesh bindings

The committed v2 Session negotiates CDP1 in `capyio-transport`. The 32-byte authenticated header contains magic, version, kind, zero flags, header size, inbound handle, generation, packet number and plaintext length. Data, cumulative delivery ACK, path challenge and path response use kinds 1 through 4. Counters and receive windows belong to directional keys across all carriers. Native workers use ordered delivery for CAVC and input records, and deadline datagrams for PCM fragments. A UDP record is bounded to 1,200 bytes. Framed streams use a four-byte big-endian record length. See the [wire vectors and key schedule](adr/1602-tri-path-encrypted-capy-data-plane.md).

A receive key commits its 1,024-packet replay window after authentication. OrderedReliable pipelines up to 512 units and 4 MiB across frame boundaries. The migrating receiver bounds ready plus reordered units to 4,096. It sends the next contiguous sequence at the end of a burst, every 16 contiguous records, immediately on a gap and under receive pressure. A producer services pending ACKs and retries while idle and flushes at clean end of stream. The 32-byte header and key schedule are specified by ADR 1602. [ADR 1609](adr/1609-cdp1-pipelined-sliding-window-and-coalesced-ack.md)

## Office display media

An ordered binding carries one 18-byte `CDV1` header unit followed by the
declared Annex-B access unit in slices of 1,144 bytes (the final slice may
be shorter). Integers use big endian. The header contains the four-byte
magic, a codec byte (1 AVC, 2 HEVC), a key-picture byte (0 or 1), an
eight-byte presentation time in microseconds and a four-byte payload size
bounded to 16 MiB. A partial record ends that stream.

The separate deadline binding carries type 1 position units of 38 bytes.
The visibility byte is followed by two unsigned 16-bit normalized hotspot
coordinates and a 32-byte SHA-256 shape ID. Type 2 units carry the shape ID,
four-byte total length, two-byte piece index and up to 1,024 shape bytes.
The hashed shape starts with kind (1 monochrome, 2 color, 4 masked color)
and four unsigned 16-bit fields for width, height, hotspot x and hotspot y.
The remaining bytes are tightly packed DXGI bitmap rows. The monochrome
height describes one mask. The AND plane precedes the XOR plane. Each axis
is bounded to 256 pixels. Cache entries and in-progress fragments expire
with the epoch. Type 3 echoes the 38-byte position with the type byte changed,
acknowledging both the position and its referenced shape. Type 4 is a one-byte
request from a replacement renderer for a fresh key picture and cursor state.
The source rate-limits this request. Session probes continue during video idle.
[ADR 1605](adr/1605-office-virtual-display-zero-idle-and-hardware-cursor.md)

## 1. Purpose

`capyio-data-plane` provides bounded, transport-independent StandardPort
envelopes, per-consumer queues and fan-out used after a transport has
authenticated and decoded data. `capyio-audio` retains audio-specific frame,
selected-stream candidates, bounded QoS policy, common metrics, reordering and
drift primitives. It also owns the direction-neutral media-stream binding,
PCM/encoded packet and bounded worker-thread reference queue selected by ADR
0041. Neither crate opens sockets, accesses hardware, runs codecs or executes
inside a Windows driver.

The semantic envelope is not a public wire layout. It carries Profile identity,
typed stream identity, stream epoch, sequence, source/receive timestamps, clock
domain and a validated bounded payload. A concrete transport still owns
framing, authentication, replay defense, rate limits and MTU policy.

ADR 0030's Audio Share-compatible TCP/UDP sender is a deliberately private
`AdapterManaged` bridge to the pinned Android receiver. It strips CapyIO frame
metadata because the upstream protocol cannot carry it and therefore is not a
StandardPort implementation or a candidate production binding.
It validates the common `MediaBalanced` PCM stream specification and maps only
its observable counters into common metrics; this mapping does not add metadata
to or alter the private wire.

The MicYou compatibility path has the same architectural status: its private
TCP/UDP PCM/Opus transport remains AdapterManaged and does not become a
`capyio.audio.frames/1` network implementation. Both private paths remain
physical golden baselines while `CAPY-AUDIO-NATIVE-001` replaces their default
product dependencies one direction at a time.

## 2. StandardPort queue and fan-out semantics

`BoundedEnvelopeQueue` binds one Profile, StreamId and epoch to a fixed
capacity. Push outcomes explicitly distinguish accepted data, preceding gaps,
duplicates, late samples, wrong streams, stale/future epochs and full queues.
An epoch advances only through an explicit operation, which clears retained
data and resets sequence tracking. Timestamps are never rewritten to conceal a
gap or restart.

`BoundedFanout` gives each consumer its own queue and lifecycle state. A full or
stopped Recorder cannot block or mutate a Panel queue. Overflow rejects the
incoming envelope for that consumer and increments a saturating diagnostic
counter; it never silently evicts an older accepted envelope.

## 3. Fixture-first IMU specialization

`capyio.motion.imu-samples/1` preserves SI acceleration and angular velocity,
optional microtesla magnetic field, Android device coordinates, accuracy,
calibration, bounded sensor metadata and optional per-component source
timestamps. Per-component timestamps are necessary when an Adapter pairs
asynchronous accelerometer and gyroscope readings; the envelope timestamp is
the maximum included source timestamp, not a replacement for the originals.
The committed JSONL fixture is parsed
with line/record limits and replayed to a numeric Panel plus a bounded JSONL
Recorder. This path is deterministic test/demo evidence, not live phone data or
a network decoder.

The SensorServer protocol Adapter enforces a 4 KiB message bound before JSON
decode, exactly three finite axes, known Android accuracy values, positive and
strictly increasing per-sensor timestamps, a fixed pairing-skew limit and
one-time consumption of each required component. Replaced unpaired readings and
excessive skew are explicit outcomes. This parser/pairing behavior opens no
socket and makes no reconnect, authentication or physical-timing claim.

The next Adapter layer uses a synchronous Tungstenite worker connection. It
accepts only IP-literal local-lab endpoints and fixed SensorServer paths, applies
connect/read/write deadlines, limits frames/messages to 4 KiB and keeps JSON
mapping outside the WebSocket implementation. Ping/pong/close never become IMU
payloads. A connection timeout is retryable by caller policy; close/capacity and
other terminal errors require a fresh client and later a new stream epoch.

The physical-lab command composes two such clients with the deterministic
assembler and bounded fan-out. It waits for the accelerometer handshake before
starting the gyroscope worker, publishes each emitted envelope independently to
a numeric Panel and JSONL Recorder, and sends WebSocket Close before successful
exit. It is a bounded lab consumer, not Runtime reconnect policy or a public
wire protocol.

## 4. Audio frame semantics

Before frames flow, each endpoint advertises a bounded list of complete
`AudioStreamSpec` candidates. The selected candidate binds decoded format,
encoding identity, use case, QoS bounds and processing request. Initial
negotiation uses exact deterministic intersection and therefore requires an
explicit Converter for resampling, transcoding or processing changes.

Every decoded frame contains:

- `stream_id` — prevents one stream from entering another stream's buffer;
- `stream_epoch` — changes whenever a stream restarts or its format changes;
- `sequence` — packet/frame ordering and loss detection;
- `source_timestamp_micros` — source monotonic-clock timestamp, never wall-clock time;
- `first_sample_index` — exact position in the source audio sample timeline;
- `sample_count` — samples per channel in this frame;
- `discontinuity` — explicit source discontinuity marker;
- bounded PCM payload.

Payload length is validated against the negotiated `AudioFormat`:

```text
sample_count × channel_count × bytes_per_sample
```

The bootstrap code rejects zero-sample frames, arithmetic overflow, payload-size mismatch and payloads over the conservative one-megabyte semantic limit. A concrete transport must impose a smaller MTU/fragmentation policy where appropriate.

## 5. Audio media binding and packets

Before a platform audio engine enters a concrete transport, one
`AudioMediaStreamBinding` fixes the typed Session, directed Route, Stream,
positive epoch and exact `AudioStreamSpec`. The value has no microphone,
Speaker, Source or Sink role. Two opposite Routes can therefore share one
Session while retaining independent binding, queue, authorization and failure
state.

`AudioMediaPacket` carries sequence, source timestamp, first-sample index,
sample count, discontinuity and bounded payload. Encoding is fixed by the
binding rather than repeated per packet. PCM payload length is exact; encoded
payload is opaque, non-empty and bounded until an Adapter-owned codec handles
it. PCM packet/frame conversion preserves every field and byte.

`BoundedAudioPacketQueue` rejects wrong Stream and epoch data before insertion,
has independent packet-count and aggregate-byte limits and never silently
evicts an accepted packet. It is a deterministic worker-thread/conformance
implementation, not a final callback ring or a network jitter buffer.

`AudioTransportBackendContract` describes what happens after this seam. It
distinguishes full common-packet access, decoded-PCM payload-only access and an
opaque external process; records PCM/Opus capability; and declares each common
identity/timing/spec/payload field exact, partial, absent or opaque. The
contract also records observable transport-security properties. Validation
prevents a partial/opaque backend from advertising StandardPort semantics.

The Audio Share compatibility wrapper validates one bound common packet and
then sends only its PCM payload through the unchanged private queue/wire. The
MicYou compatibility binding carries Route/epoch identity only in CapyIO
lifecycle state; the external process does not expose a packet/payload boundary.

### Native audio LAN reference

ADR 0044 defines the first executable CapyIO-owned audio transport fixture.
`dev.capyio.audio.lan-lab/1` consumes the full common packet and retains exact
Session, Route, Stream, epoch, sequence, source timestamp, first-sample index,
sample count, discontinuity and payload. The exact selected format remains in
the pre-bound control seam rather than being renegotiated per datagram.

The version-1 UDP layout is fixed and big-endian: a 104-byte header plus at most
1,096 payload bytes in a 1,200-byte datagram. A packet has at most 64 canonical
fragments/70,144 payload bytes; a Rust receiver holds at most eight partial
packets. Wrong peer, wrong binding, malformed/non-canonical fragments,
duplicates and capacity eviction have explicit outcomes or counters. One
shared 120-byte golden datagram is checked by Rust and Java.

This implementation runs only on media workers and currently stops before the
platform audio queues. It has no jitter deadline, loss concealment,
retransmission, congestion control, clock correction, codec implementation or
security. Therefore it remains `AdapterManaged` and trusted-lab-only; it is not
the final `CapyDataPlane` or a StandardPort interoperability declaration.

ADR 0045 supplies the Android-side worker pipeline. A PCM packetizer emits only
exact frame-duration packets into a queue bounded by both packet count and
aggregate bytes. Queue pressure does not block capture: rejected packets
advance the timeline and the next accepted packet is discontinuous. A one-shot
sender drains that queue to UDP. In the opposite direction a one-shot receiver
uses bounded reassembly and offers complete immutable packets to another
bounded queue. Output pressure remains observable through queue metrics and
sequence gaps for the later jitter/render policy.

All endpoint, queue and reassembler bindings must match before either worker
starts, and stop closes/interrupts then joins for at most two seconds. The
hardware-free Java composition was tested end to end before the 001E speaker
consumer was added; `AudioRecord` remains disconnected.

ADR 0046 adds the first platform consumer. The speaker-only lab accepts exact
48 kHz stereo S16LE packets. A dedicated worker validates `sample_count * 4`
against payload length and handles partial `AudioTrack.WRITE_NON_BLOCKING`
writes. Sequence/sample gaps or explicit discontinuity reset the streaming
sink; they do not yet invoke a jitter deadline, concealment or resampler.
Windows render-ring blocks are accumulated under a 64 KiB ceiling and split
into the same exact 480-frame packets before UDP send.

## 6. Reordering and loss

`ReorderBuffer` is bound to exactly one `stream_id` and one `stream_epoch`. It has a fixed frame capacity and accepts only sequences inside the current reorder window.

Outcomes are explicit:

- accepted;
- duplicate;
- late;
- wrong stream;
- wrong epoch;
- too far ahead;
- full.

The queue never silently evicts an earlier frame. A caller may wait for its jitter deadline and then invoke `skip_gap_and_pop`; only that explicit operation counts the missing sequence range as lost.

This container is intended for a worker/network thread. It is not the final lock-free platform audio-callback ring.

## 7. Clock drift

`ClockDriftEstimator` correlates source sample index with receiver monotonic time and reports:

- observed source rate;
- rate ratio relative to nominal sample rate;
- signed parts-per-million drift.

It establishes a measurable baseline for later dynamic resampling. Production work still needs robust filtering, window rotation, outlier handling and integration with buffer-fill control.

## 8. Transport evolution

The semantic frame is not itself a public binary wire layout. ADR 0044 fixes a
lab reference layout so implementations can be compared; a production
transport ADR must still define:

- byte order and fixed header layout;
- authentication/encryption relationship;
- MTU and fragmentation;
- PCM versus codec payload identifiers;
- replay window;
- stream/epoch binding;
- maximum packet and aggregate rates;
- fuzz and golden-fixture strategy.

ADR 1103's 152-byte remote-touchpad packet is deliberately narrower than this
future public binding. It is a private `AdapterManaged` record codec with no
socket, authentication, encryption, cryptographic replay window or
cross-Adapter interoperability claim. Its Adapter receiver enforces bounded
single-session sequence/rate/idle lifecycle policy after Route binding. A
fixed-capacity ingress rechecks the current Runtime-owned Route before enqueue
and pump, but still chooses no transport and grants no network trust. It
exists to test and later connect the two touchpad platform boundaries without
changing the transport-independent semantic envelope contract.

The private touchpad worker makes scheduling inputs explicit without choosing a
transport. Each caller-driven packet or tick reads one current Route snapshot
and one coherent local clock sample before entering the fixed queue. This closes
manual Route/time injection at the Adapter API boundary, detects lifecycle and
clock rollback, and still leaves authentication, socket I/O, reconnect and task
scheduling to a future composition slice.

ADR 0045 additionally fixes a private bounded record envelope for a future
pre-authenticated reliable stream: a 160-byte full-binding Hello, up to 176-byte
Data, and exact 24-byte Ack/Close. This does not select authentication,
encryption, socket or public CapyDataPlane interoperability. Its purpose is to
make stream framing, binding confirmation and delivery ambiguity testable before
the live Android transport composition is introduced.

The Windows kernel driver and render APO never receive this network frame. For
a virtual render endpoint, the preferred first path is a bounded copy from the
endpoint-associated render APO into a pre-opened shared-memory/SPSC staging
ring consumed by the Broker. SysVAD WASAPI loopback is synthetic and cannot
prove real render PCM. A smaller versioned driver IPC remains available only
if isolated-target APO lifecycle or certification evidence fails.
