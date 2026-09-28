# CapyIO Protocol v1

ADR 1472 refines touchpad control policy without changing wire fields: an owner
may return a Draft/Pending Route while local consent is outstanding. A caller
must not treat Pending as Authorized or acquire a lease; it may retransmit the
same bound Route after confirmation. Denied remains a distinct terminal decision
for that proposal. Authorization, lease acquisition and data-plane readiness
remain separate stages.

## Purpose

`capyio.v1` represents Node identity/catalogs, Sessions, Route intent/status,
authorization and structured Problems. It is independent of sockets and data
planes. Canonical definitions live under `protocol/proto/capyio/v1/` and are
compiled with vendored `protoc`.

## Versioning

Each Envelope has protocol major/minor, typed message ID, optional Session ID
and one payload. Major mismatch is rejected without an explicit compatibility
implementation. Minor evolution appends optional fields. Removed field numbers
are reserved forever within v1. Profile and Adapter-control versions negotiate
independently.

Envelope constants are now `1.4`. Minor 4 appends optional
`RouteStatus.native_audio_data` at field 3 (ADR 1494). This metadata names a
nonzero port, Stream UUID and Source/Sink endpoint, with explicit mono
48 kHz S16LE/10 ms preset and **trusted-lab UDP v1** transport enums. Zero or
unknown enum values fail closed; audio and touchpad offers cannot coexist.
The offer requires a finitely authorized Starting/Active AdapterManaged audio
Route and an Android-compatible epoch. The authenticated sender must own the
named endpoint, and the other endpoint must belong to the local peer. IP comes
from the authenticated control connection, not an offer field. These checks
do not grant hardware permission, verify current leases or secure the UDP data.
Control owners must require explicit lab-transport policy and exact negotiated
format, match both offers' Stream/Route/epoch and recheck live state before
starting workers. Older peers may ignore the optional offer; missing reciprocal
metadata is not permission to use fixed lab identities or report Active.

Minor 3 appends optional `RouteStatus.touchpad_data`
at field 2. It contains a nonzero listener port and fresh Stream UUID, never a
host address or input payload. It is valid only for a finitely authorized,
nonzero-epoch Starting/Active AdapterManaged touchpad Route. The recipient uses
the authenticated control peer's address and pins the same paired identity on
a separate TLS connection (`capyio-touchpad/1`). Missing offers cannot establish
real touchpad readiness. Minor 1 appends owner-authoritative Port
lease request/response payloads. Minor 2 appends `ControlHeartbeat` at Envelope
field 47. It carries a nonzero connection-local sequence and acknowledgement
flag under an authenticated Session ID, but no clock, authorization, catalog or
hardware payload. A receiver echoes the sequence with acknowledgement set;
missing bounded acknowledgements are liveness evidence only. Long-lived link
owners dispatch heartbeat and CatalogSnapshot by payload type, so a complete
catalog update may appear before the acknowledgement without violating wire
order or changing either message's semantics. The pre-alpha package rename from
`hardwarepool.v1` to `capyio.v1` is intentionally breaking and recorded in ADR
0009/0011. No released external consumer exists.

## Identifiers

Node, AdapterInstance, Capability, Port, Route, Session, Message and Problem IDs
are UUID strings at the wire boundary. Type context is validated; equal storage
shape does not make IDs substitutable.

## Catalog messages

- `Hello`: Node identity and supported protocol versions;
- `CatalogSnapshot`: Node metadata, Adapter instances and Capability/Port
  catalog;
- catalog updates may replace an Adapter-owned subset after restart;
- both peers send catalogs; neither is structurally provider-only.

The Rust protocol boundary exposes symmetric complete-catalog encoding and
decoding helpers. Encoding requires a typed Session ID and validated Core
`NodeDescriptor`, converts it to the public wire descriptor and applies the
1 MiB control-envelope bound. Decoding requires a non-empty typed Session ID,
an exact `CatalogSnapshot` payload and a complete `NodeDescriptor`, then
performs the existing wire-to-Core validation before returning a host value.
These are structural/semantic codec operations only: the host must authenticate
the connection, apply replay policy and pass the decoded value to the Runtime's
exact-Session peer-catalog admission method.

The shared control-host composition performs that decoder-to-Runtime handoff
for a caller-supplied admitted Session/peer binding. Its fixed 256-message
recent-ID set only suppresses immediate duplicate delivery; it is not the
transport replay window and does not survive process restart.

For outbound publication, the control host projects the complete local Core
catalog before calling the encoder. Unselected Source-bearing Capabilities are
absent from the wire snapshot, Sink/Control-only Capabilities remain visible,
and Adapter ownership is adjusted and revalidated. The wire schema is unchanged.
The bound host API derives the outbound Session ID from its admitted inbound
peer binding rather than accepting another caller-selected ID.

Protocol v1 appends `CAPABILITY_CLASS_TOUCHPAD = 16` without changing existing
enum numbers. It identifies an Adapter-owned touchpad Capability in catalogs;
continuous `capyio.input.touchpad-frames/1` data remains outside Protobuf
control envelopes.

## Route control

- `OpenSessionRequest/Response`;
- `RouteDescriptor`: Source/Sink Port references, backend, compatible and
  selected format/QoS, authorization, epoch, state and diagnostics;
- `RouteCommand`: session-bound start/stop intent for an existing mirrored
  Route;
- `RouteStatus`: a session-bound pending proposal or current mirrored Route
  state, authorization, selected values and diagnostic reference;
- `ProblemDescriptor`: structured, typed diagnostic context.

ADR 1471 admits these existing messages on the live authenticated control link.
A new peer proposal must be Draft/Pending and resolve to the exact TLS-bound
Session and its two Nodes. Each platform independently authorizes its mirror;
Start additionally requires a live owner-authoritative lease for the local Port.
This transition does not carry payload data or bind a concrete Adapter endpoint.

One Route is one direction. Duplex behavior uses multiple Routes.

## Port lease control

Protocol v1.1 appends `PortLeaseRequest` and `PortLeaseResponse`. A request
names one existing Route and one exact local PortRef and selects acquire, renew
or release. Acquire/renew carry a relative TTL from 1 second through 5 minutes;
release carries zero. The owner derives the absolute expiry from its own clock.
Responses correlate the original Message ID and expose only acquired, renewed,
released, conflict or denied plus an expiry for successful acquire/renew.

ADR 1486 uses these existing renew messages for active touchpad sessions. The
consent grant remains finite (at most eight hours), while each lease is at most
five minutes and bounded by that grant. Renewal does not reauthorize a Route
or change its TLS data binding. Catalogs and heartbeat requests may precede a
correlated response and are dispatched within a fixed message-count bound.

The shared control host accepts these messages only on its fixed admitted
Session/peer binding. The Runtime Session must be Ready, the Route must belong
to that Session and the requested Port must be owned locally. Existing Route
authorization and owner-configured lease policy remain mandatory. The request
cannot create or authorize a Route, select a policy, start hardware or lease a
Port owned by another Node. Recent duplicate suppression is shared with catalog
messages and remains only a bounded host safeguard, not cryptographic replay
protection. No production socket or authentication handshake is implemented by
the protocol codec or control-host slice. ADR 1436 adds a separate mTLS 1.3
transport capable of carrying these Envelopes once paired credentials and an
exact Session/Node binding are supplied by a platform host.

## Transport separation

ADR 1448 requires the platform's paired leaf-certificate fingerprint on both
sides of the TLS transport. Chain verification alone is insufficient; the exact
leaf must match before application binding records are sent or accepted. This
changes host configuration, not the version-1 control wire format.

Node control requires ordered reliable delivery, mutual authentication,
confidentiality/integrity, replay/downgrade defense, bounded messages and
identity binding before production use. The foundation selects no production
credential-enrollment mechanism. The generic control transport now supplies
TLS 1.3, mutual certificate verification, a dedicated ALPN, exact
Session/server/client Node binding and bounded length-prefixed Envelope I/O.
Credential enrollment, secure storage, rotation, revocation, reconnect and
multi-peer listener scheduling remain platform/product work.

ADR 1455 retains the same fixed binding bytes while permitting a paired mTLS
listener to accept a fresh random Session ID proposed by the dialer after TLS
authentication. The listener still requires its preconfigured server/client
Node IDs and acknowledges the exact complete record. This removes out-of-band
Session precoordination; it is not `OpenSessionResponse`, Runtime admission,
Capability authorization or reconnect policy. Active Session-ID uniqueness and
transactional Runtime creation remain host-owned.

High-rate audio/video/sensor data never travels in an Envelope. A Route backend
selects CapyDataPlane, AdapterManaged, LocalPipeline or ExternalProtocol.

For audio, ADR 0041 defines a separate in-process media binding containing the
typed Session, Route, Stream, epoch and exact selected stream specification.
That binding is the control-to-data seam; `AudioMediaPacket` is not a
`capyio.v1` payload or a public network serialization. A future transport must
authenticate and bind the same identities rather than trusting values supplied
by an unauthenticated media peer.

ADR 0042 adds a backend contract beside that seam. It records full-packet,
PCM-payload-only or opaque access plus field fidelity and observable security;
it is neither serialized in `capyio.v1` nor permission to claim a partial
compatibility wire as a StandardPort.

ADR 0044 defines `dev.capyio.audio.lan-lab/1`, a separate versioned UDP golden
wire for transport conformance. It is not an Envelope payload, does not change
`capyio.v1`, and is not a production/public StandardPort. Its header repeats
the control-approved Session/Route/Stream/epoch so a bound endpoint can reject
cross-Route data, but those unauthenticated fields are not proof of peer
identity or authorization.

Remote touchpad packet v1 is a private `AdapterManaged` data record, not a
Protobuf Envelope or sidecar message. Its surrounding transport must bind an
authenticated/authorized Route and Stream before decoding; the packet codec
itself opens no transport and supplies no trust policy. The Adapter receiver
adds bounded per-session sequence, fixed-window rate and active-idle guards,
but those do not replace authenticated transport replay defense or admission.
The private Adapter ingress additionally binds a fixed-capacity queue to a
current Runtime-owned Core Route snapshot and rechecks its Active,
authorization/expiry and epoch state; this remains process-local lifecycle
validation, not a public wire or bearer credential.

## Sidecar protocol

Sidecar control is a separate JSON-RPC 2.0/NDJSON request/response contract on
stdin/stdout. Gate 3 implements Adapter initialize/probe/catalog/health/shutdown
and Route prepare/start/stop/status. Normal logs go to stderr. The Host is
sequential and has explicit `Running`, `Poisoned` and `Stopped` states; it does
not multiplex concurrent requests.

`route.prepare` carries bounded Route control metadata: Route ID, Source/Sink
PortRefs, Profile, selected format/QoS, backend, epoch, optional data-endpoint
descriptor and optional Adapter configuration. Start/stop/status use generic
bounded request/results. These objects negotiate lifecycle and endpoint
metadata only; continuous media or sensor samples are forbidden.

The Mock Source may attach one finite, low-frequency test sample as a
Mock-private extension to its start response. `SmokeSample` is not part of the
generic Adapter SDK/Host API, and generic consumers receive only the
`RouteStartResult` acknowledgement. Unsolicited Adapter events remain future
control work.

The stdout reader rejects a control line as soon as it exceeds 64 KiB, including
a newline-free stream, before its buffer can grow past the limit. Stderr uses a
separate 2 KiB policy: retain a bounded UTF-8 prefix plus a truncation marker,
then drain through the newline/EOF so the next diagnostic stays aligned. At
most 8 stdout lines and 128 stderr lines are retained/buffered; the SDK permits
at most 64 pending correlation IDs. The default response deadline is five
seconds.

Timeout, unexpected response ID, malformed/oversized response or unexpected
stdout closure is terminal for the sequential channel. The Host becomes
`Poisoned`, closes stdin, terminates and reaps the child while retaining bounded
stderr, and rejects every later request. It never attempts to consume a late
response as a later request's result. A well-formed JSON-RPC error response is a
request failure and does not itself desynchronize the channel.

## Parser limits

The Rust envelope codec rejects messages larger than 1 MiB before decode. A
CatalogSnapshot additionally permits at most 64 Adapters, 256 Capabilities, 32
Ports per Capability, 32 formats per Port, 64 Capability metadata entries or
format parameters, and 16 protocol versions. Adapter ownership references are
bounded by the Capability limit; QoS and Route-mode enum lists are limited to
16. Every catalog string is limited to 2 KiB. The same checks run on the
canonical encoder and checked/decode paths before Core conversion; Core then
validates required IDs, enum values, ownership and Port/Profile semantics.
These allocation/semantic bounds do not make a transport authenticated or safe
by themselves. Sidecar control uses the smaller dedicated stdout/stderr limits
and terminal desynchronization policy above.

## Error behavior

An authenticated control channel becomes terminal after any received-frame or
transport I/O failure. Its socket is shut down and later operations return
`ChannelFailed`; partial traffic cannot be resumed or resent on that stream.
Local outbound validation errors occur before I/O and leave a healthy channel
usable. Reconnect and command reconciliation remain host-owned (ADR 1444).

Zero/unknown enums, invalid UUIDs, missing semantic fields, unsupported Profile
majors and incompatible Route endpoints return typed errors. Unknown optional
Protobuf fields remain forward-compatible. Human messages are not parsed.

## Compatibility tests

- Core ↔ Protobuf catalog round trip;
- bounded Session-bound complete-catalog encode/decode round trip;
- Envelope binary round trip and unsupported major;
- Capability/Port/Route/Problem round trips;
- malformed UUID and missing fields;
- unknown/zero enum values;
- size boundaries.

Unknown-field compatibility fixtures and golden wire fixtures remain required
before external protocol consumption.

Diagnostic/UI JSON snapshots are not automatically public protocol schemas.
