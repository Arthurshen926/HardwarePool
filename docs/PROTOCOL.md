# CapyIO Protocol v1

## M3 audio capability negotiation

NativeAudioDataOffer field 6 (`adaptive_opus`) advertises local codec support for the offered direction and channel count. A CDP1 sender enables encoded units only after a matching reciprocal offer with that flag. Omission defaults to false. The negotiated Port format and sample timeline describe decoded PCM. Each packet explicitly identifies its media representation inside the authenticated CDP1 record. Field 7 (`hifi_opus`) requires field 6 and a matching reciprocal offer. It raises the access-unit bound from 480 to 960 bytes. Omission retains the 480-byte bound and the existing record layout. Appending optional redundancy requires the complete encrypted datagram to fit within 1120 bytes. The legacy trusted-lab path accepts PCM only. The sender applies the negotiated codec and the local codingMode policy without any new wire fields. [ADR 1611](adr/1611-live-hardware-fixes-hifi-audio-and-unified-ux.md) · [ADR 1607](adr/1607-omnidirectional-mixing-audio-hub-and-asrc.md)


## Edge Flow records

Each ordered CDP1 input unit consists of a tag followed by two big-endian 16-bit fields. Alive (0) and Reset (1) have zero fields. Pointer Enter (2) uses normalized unsigned X/Y. Motion (3) uses signed relative X/Y. Button (4) uses left/right/middle/back/forward indices 0–4 and a 0/1 state. Wheel (5) uses signed horizontal/vertical 120ths of a detent. Key (6) uses a physical set-1 make code with bit 8 for E0, followed by a 0/1 state. Pointer Leave (7) has zero fields and signals return. Surface (8) supplies the positive 16-bit width and height of the remote layout before Enter. The Sink integrates relative displacement in those pixels and maps the result to its native display. Unknown tags or invalid fields terminate the binding. The Source sends Alive first and awaits the same unit from the ready Sink before accepting physical input. The idle Source sends Alive every 200 ms. The Sink watchdog and ordered Edge binding outage grace are 3,000 ms. The authenticated owners renew finite Route grants and Port leases under the existing Session and epoch.

The clipboard offer is a 32-byte SHA-256 and a big-endian u32 size, at most 16 MiB including the representation header. The receiver replies with a single byte, 0 to skip or 1 to request. The body starts with three big-endian u32 lengths for text, HTML and PNG followed by their contents in that order. An absent field has length 0xffffffff. Body units contain 1–1100 bytes. The receiver acknowledges a completed write with the exact digest. Clipboard change observation and suppression of inbound echoes are local behavior. [ADR 1612](adr/1612-microphone-modes-audio-anti-jitter-and-ergonomic-hub.md)

ControllerSettingsRequest field 5 and ControllerSettingsState field 6 optionally carry `touchpad_options`. Bits 0–8 hold integer gain in percent (25–300). Bits 9–12 select acceleration, native scroll direction, single-finger tap and two-finger tap. Other bits are reserved and rejected. Older publishers omit the field. Edits use the existing revision and request acknowledgement. [ADR 1606](adr/1606-edge-kvm-clipboard-and-android-native-input.md)

The versioned Windows Node API exposes a workstation snapshot with the current
layout, preset revisions and selected revision. The tray requests a compact
peer count and preset index. Both Windows and Android mesh status can report the
selected data bearer with a measured RTT, or an explicitly labeled control
path when no data lane is active. Mesh status omits socket addresses and bearer
credentials. [ADR 1604](adr/1604-spatial-desk-tray-and-android-hub.md)

## Office display control (M2A)

Display StreamBinding field 11 carries up to 16 key/value pairs for the exact
selected display format. Keys are strictly increasing and both fields use
bounded nonempty labels of at most 128 UTF-8 bytes. StreamAccept echoes the
entire binding, including the parameters. Parameterless bindings retain their
prior encoding. Old display provisioning and launch messages cannot authorize
an office display. [ADR 1605](adr/1605-office-virtual-display-zero-idle-and-hardware-cursor.md)

A foreground receiver may send field 75, DisplayUseRequest, on its authenticated
Session. Zero dimensions and refresh select automatic negotiation. A specific
mode must match the Sink catalog. The Windows host checks personal trust and
starts the ordinary fenced PreemptRoute exchange on that same Session. A Mirror
request opens a local system picker before a capture target can be used.

Field 74, DisplayQuarterTurn, names a Route and its prior epoch. The Sink drains
its decoder and asks for the exact transposed format already in both catalogs.
The Source validates its local claim, current epoch and live grant, retires both
substreams and acknowledges the prior epoch. Each endpoint advances exactly once.
The broker reconfigures the original lease with the successor binding and the
first picture on new keys initializes the receiver. Stale messages confer no
authority. A missing acknowledgement expires the change.

## Workstation authority (M1.3)

The local endpoints `CapyIO.Input.Control.v2` and `CapyIO.Monitor.Control.v2` use little-endian length prefixes and a 4096-byte maximum. The personal v2 link binds PreemptRoute and PreemptResult to the requesting Session, operation, replacement Route, current owner fence and local Port. Committed results include a fresh Route epoch. A stale fence yields Conflict. See [ADR 1603](adr/1603-zero-uac-broker-preemption-and-spatial-presets.md).

The broker binds control operations to the verified connection and logon. Input supports `open_touchpad`, `renew` and `close`. Its fixed binary event contains the tag, random lease ID, broker fence, Route epoch and canonical VHF v1 data record. The broker validates sequence and negotiated contact count before submitting to its protected device handle. Monitor supports `create`, `reconfigure`, `renew`, `remove` and `remove_binding`. A client uses the original binding to resolve an ambiguous Create reply. A recreated target returns its new adapter and target identifiers. Control and event messages use separate framing on the local Input pipe.

Authenticated envelope fields 72 and 73 carry `PreemptRoute` and `PreemptResult`. The request binds both PortRefs, profile, trigger and expected replacement epoch. Prepared, Committed, Conflict, Denied, CleanupPending and Failed are explicit outcomes. A committed response carries the new epoch and finite grant deadline. Duplicate requests on the same Session can recover the recorded result. Adapters receive data only under the current binding. The requester can use a Conflict response to learn the latest owner fence.

For retained audio and camera use commands on an authenticated v2 connection, field 9 of the retained RouteStatus body carries a current manual user intent. The sender sets it only on a fresh pending Draft with epoch zero. Receiving hosts require this marker before reusing personal trust or remembered audio/camera consent for an incoming proposal. An unmarked incoming proposal requires a local action. Preset restoration always uses the typed PreemptRoute trigger.

## Personal mesh v2

Enrollment v4 binds persistent certificates to fresh PIN/SPAKE2 attempts. Control v2 negotiates capyio-control/2 over TLS 1.3. After the authenticated Node bind, the lower UUID selects a candidate and completes Select / Selected / Commit before exchanging catalogs. Duplicate sockets cannot end the winning Session. See [ADR 1601](adr/1601-node-identity-v2-and-symmetric-control-mesh.md).

The canonical [v2 schema](../protocol/proto/capyio/v2/control.proto) uses a
four-byte big-endian frame length. Admission frames are bounded to 512 bytes.
Bind identifies sender, recipient, dialer-generated connection UUID and sender
boot UUID. Bound echoes the connection and both process incarnations. Selection
messages additionally bind the authority-generated Session ID and generation 1.
Both endpoints verify the complete response tuple. Ready traffic carries the
existing catalog, heartbeat and Route message definitions inside a major-2
Envelope with a 1 MiB ceiling on the outer frame. Exporter output remains
inside the native owner of the committed TLS connection.

V2 Envelope fields 3 and 4 bind transport negotiation to the current Session and a nonzero message UUID. The oneof uses 67 StreamOpen, 68 StreamAccept, 69 PathOffer, 70 PathSwitch and 71 KeyUpdate. Each stream names both complete PortRefs, Route, Stream, epoch, profile, format, QoS and delivery. Each endpoint allocates its own inbound handle. Accept echoes the original proposal. PathOffer carries up to eight endpoint hints, the receiving probe handle and its key generation. The first generation is one. An updated offer replaces the previous inventory. Each side installs the new receive key before offering a generation and waits for the peer to offer the same generation before switching its sender. PathSwitch carries an increasing revision and an acknowledgement. KeyUpdate permits the lower Node UUID to propose a generation, the other Node to request rotation and the recipient to acknowledge installation. CDP1 media uses separate bounded sockets. [ADR 1602](adr/1602-tri-path-encrypted-capy-data-plane.md)

M0 preserves legacy display wire field numbers for compatibility. Android
consumes retired display controls without launching media or closing the healthy
control Session. Both platforms omit routable display Ports through M1. Schema
6 UI snapshots and remote-use requests qualify resource identity by owner Node.

ADR 1518 adds optional RouteStatus.audio_check (tag 8, minor 9), containing an
operation UUID, one fixed action (start/cancel/running/completed/failed/cancelled),
four boolean observations and at most 512 bytes of diagnostic text. It is valid
only on authorized Starting/Active audio Routes. Windows revalidates the exact
Session, epoch, local endpoint and current lease before opening its finite
consumer. Results cannot activate a Route or authorize capture. Android accepts
only matching operation results; absent support times out rather than passing.
The local Node API adds audio_self_check(routeId, requestId, cancel); snapshots
include bounded audioChecks. No PCM crosses either control API.

ADR 1515 adds optional RouteStatus.audio_level (tag 6): peak_permille 0..1000 and
a nonzero source-local sequence. It is a low-rate capture summary, not media or
readiness proof. Source identity, current finite authorization and Route/epoch
binding remain mandatory. Missing summaries on older peers mean no meter data.

ADR 1514 adds optional local diagnostics `readiness` v1 (build identities and
bounded semantic checks) and projects existing peer runtime_version metadata.
It adds no Node API command or cross-device wire field. Peer versions are
self-reported; missing metadata is unknown rather than a compatibility pass.

ADR 1509 defines the Windows local Node API v1 (not the cross-device protocol).
A current-user/session named pipe carries length-prefixed UTF-8 JSON control frames
up to 1 MiB: `{ "version": 1, "command": "get_snapshot", "args": {} }`.
Responses use `{ "Ok": <existing DTO> }` or `{ "Err": <message> }`; the client sends
one byte `1` after reading the complete response before the instance disconnects.
Unknown versions/commands and invalid typed arguments fail before dispatch. The
53 existing Desktop command names and camelCase arguments are preserved in
`host_commands.rs`; only local `host_status` and `host_shutdown` manage process
lifetime. This API never carries media. SECURITY_MODEL.md describes OS identity
checks and limits; existing cross-device Session/Route/lease/epoch rules still apply.

Minor 7 adds Start-only `DisplaySessionControl.automatic` (field 11, default
false). When true, the request selection is a placeholder; the receiver returns
its screen-fitting, decoder-probed final selection with Capabilities. The host
checks its adapter policy and exact capability intersection before Launch;
Launch confirms that exact selection. Missing final selection fails automatic
startup rather than silently treating it as manual. Manual requests keep exact
selection semantics. This is startup selection, not dynamic network adaptation.
Both nodes must be updated to use automatic mode.

The staged display launch adapter also has dedicated `capyio-display-launch/1`
ALPN with `CPYDSP01` route binding. It reuses paired-node TLS certificate pins,
finite grants, Session/Route/Stream/epoch and Source/Sink binding. It carries
bounded 176-byte GameStream launch material and its acknowledgement, not video.
It is not yet advertised by node catalogs or connected to the product workflow.

ADR 1505 adds `DisplayStreamCapabilities`, `DisplayStreamMode` and
`DisplayStreamSelection` for exact H.264 SDR mode/bitrate negotiation. Envelope
64 (`DisplaySessionControl`) carries a fresh operation UUID and, once assigned,
the authorized Route ID/epoch. Start, Capabilities, Launch, Ack, Presented, Stop
and Failed are distinct operations; Ready (8) follows the service's worker-start
acknowledgement and permits the receiver to begin media negotiation. The shared `negotiate_display_settings`
rejects unsupported explicit selections without fallback. Launch carries one
176-byte secret-bearing adapter record; Ack carries exactly 64 bytes. Neither
record may be logged, persisted, included in diagnostics or exposed to WebView.
These are bounded session setup messages over the existing authenticated node
TLS connection, not video. Video remains on the GameStream adapter transport.
Pairing authenticates the peer but does not authorize capture or reception;
the runtime checks local resource consent, Route binding and finite leases.
Presented requires positive receiver frame evidence; a listener or successful
launch acknowledgement must not be represented as delivered video. Both peers
need the coordinated display-workflow update. Legacy display provisioning is a
separate compatibility path, not an automatic fallback for this workflow.

ADR 1503 adds optional `RouteStatus.camera_data` (tag 5): fixed TCP port 38173
and nonzero Stream UUID. Only the Route Sink sends it to its authenticated Source.
The enclosing AdapterManaged `capyio.video.frames/1` Route must be Starting or
Active, select `cavc-avc-access-unit-v1`, and carry a positive bounded epoch and
finite grant. It is mutually exclusive with other data offers. Absent fields
retain existing audio/touchpad behavior. This configures the controlled-lab CAVC
worker, not a production encrypted video transport or proof of frame delivery.

Android's local management consent DTO recognizes `resourceKind: gamepad` with
an exact Capability ID (ADR 1500). This is not a new wire envelope or a data-path
readiness claim. Gamepad Route Start without its admitted data worker reports
Offline with `CAPY.GAMEPAD.DATA_WORKER_UNAVAILABLE`; it never dispatches to the
touchpad/haptics worker or becomes Active from consent alone.

ADR 1499 adds Envelope fields 62/63 for controller settings requests and applied
state. An authenticated peer may request motion-enabled and strength (0..100)
preferences using a nonzero request ID and expected owner revision. Android
returns its persisted applied values/revision and the matching request ID, or a
bounded error and unchanged current values on conflict/failure. These messages
never authorize/start hardware or create a haptics Route. Requests are scoped to
the Ready TLS Session. Both applications require the coordinated 0.5.22 update;
older workers reject these new payloads. Sensor data remains outside control RPC.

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

ADR 1497 versions the private Android controller UDP payload independently:
Android 0.5.19 sends version 2 with mandatory `motionAvailable` and
`gamepadMotionEnabled` booleans. Unavailable motion has zero component timestamps;
available samples retain original positive source timestamps, no more than
350 ms older than the packet timestamp. Controls remain usable without motion.
The updated Windows decoder accepts v1 controls but marks sentinel/stale motion
unavailable. It gates DS4 motion separately from independent sensor availability
and stops DSU export on motion loss. This requires paired app updates; older
Windows rejects v2, with no automatic data-version negotiation or v1 downgrade.
It does not change the authentication, authorization or trusted-network scope.

Each Envelope has protocol major/minor, typed message ID, optional Session ID
and one payload. Major mismatch is rejected without an explicit compatibility
implementation. Minor evolution appends optional fields. Removed field numbers
are reserved forever within v1. Profile and Adapter-control versions negotiate
independently.

Envelope constants are now `1.9`. Minor 6 adds `DisplaySessionControl` at field
64; reserved fields are unchanged. Minor 5 adds `ControllerReceiverOffer` at
Envelope field 61 (the reserved 48–60 range is unchanged). An authenticated
Session transports the adapter-managed receiver host, UDP port and random token.
Port zero with an empty token withdraws controller reception while retaining
the peer address for the camera compatibility adapter. Android replaces the
offered host with the actual authenticated socket peer IP; neither discovery nor the
public catalog contains the token. Windows explicitly starts its receiver;
Android only configures its destination and still requires local hardware Start.
Session closure clears that destination. This is compatibility configuration,
not Route authorization/lease negotiation or encrypted UDP; use is limited to
the existing trusted-lab/Tailscale path and requires updated apps on both peers.

Minor 8 adds optional RouteStatus.audio_failure (field 7, ADR 1517). It carries
a code of at most 96 ASCII uppercase/digit/dot/underscore bytes and a nonempty
message of at most 1024 UTF-8 bytes without control characters. It is valid only
on terminal audio Routes. Both authenticated nodes must own the named endpoints
and the receiver must match the existing Session and Route before cleanup and
retaining the diagnostic. It grants no permission and starts no retry. Older
peers ignore this additive metadata.

Minor 4 appends optional
`RouteStatus.native_audio_data` at field 3 (ADR 1494). This metadata names a
nonzero port, Stream UUID and Source/Sink endpoint, with explicit mono
48 kHz S16LE/10 ms preset (value 1) and **trusted-lab UDP v1** transport enums.
ADR 1502 adds stereo 48 kHz S16LE/10 ms preset value 2 without changing mono.
Reciprocal offers must agree on preset and the selected format must exactly
match `pcm-s16le-48000-mono` or `pcm-s16le-48000-stereo`. Older peers reject the
new stereo value; there is no implicit mono fallback or channel conversion. Zero or
unknown enum values fail closed; audio and touchpad offers cannot coexist.
The offer requires a finitely authorized Starting/Active AdapterManaged audio
Route and an Android-compatible epoch. The authenticated sender must own the
named endpoint, and the other endpoint must belong to the local peer. IP comes
from the authenticated control connection, not an offer field. These checks
do not grant hardware permission, verify current leases or secure the UDP data.
ADR 1516 requires both socket addresses to be trusted private or shared-overlay
IPv4 for Android/Windows audio. Owners match both offers' Stream/Route/epoch,
recheck live state before starting workers and keep offers immutable within the
epoch. A new authenticated connection supplies its own addresses and an explicit
new start negotiates fresh ports. Missing reciprocal metadata prevents startup.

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

On the secure Android touchpad path, up to eight motion records can await
application acknowledgements. The first motion still awaits its acknowledgement
before the sender activates the Route. The receiver publishes acknowledgements
after applying motion. Orderly close drains and validates all outstanding
motion acknowledgements. Android sends terminal Route statuses (Stopped, Failed,
Offline or Denied) before other pending statuses on the same link. [ADR 1613](adr/1613-speaker-reassembly-budget-pipelined-touchpad-ack-and-mode-handoff.md)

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

### Resource consent UI scope (ADR 1498)

Android resource-confirmation JSON adds `capabilityId` and `resourceKind`
(`touchpad`, `gamepad` or `haptics`) to the existing Route/peer/name/expiry fields. These are
native-host-authored scope metadata, not new control Envelope fields. Both must
be present together. The UI still parses the earlier touchpad-only shape;
remembered permissions on the updated host require exact resource identity and
pair generation. Legacy touchpad permission never authorizes a haptics Sink.

### AdapterManaged haptics data offer (ADR 1498)

RouteStatus optional field 4 is `HapticsDataOffer { port, stream_id }`.
It is mutually exclusive with other data offers and only valid for a finite,
authorized, Starting/Active AdapterManaged `capyio.haptics.feedback/1` Route.
The port is 1–65535; no alternate IP or credentials can be supplied by the offer.
An old peer may ignore this appended optional field, but the new initiator must
not claim data readiness without the offer and execution acknowledgement.

The private TLS channel uses ALPN `capyio-haptics/1`, binding magic `CPYHAP01`,
and the existing exact Session/Route/Source/Sink/Stream/epoch/expiry binding.
This framing is not a StandardPort interoperability claim. Each application
record is exactly 24 bytes, big-endian: bytes 0–3 `CPHF`, byte 4 version 1,
byte 5 kind (0 Stop, 1 Rumble, 2 Ack), bytes 6–7 duration milliseconds,
bytes 8–15 sequence, bytes 16–17 low-frequency motor, bytes 18–19 high-frequency
motor, bytes 20–23 reserved zero. Motors use 0–65535; Rumble requires a nonzero
motor and duration 1–160 ms. Stop/Ack require zero duration and motor fields.
Sequence begins with Stop 0, then increases exactly by one; Sink returns Ack
only after command execution. There is one outstanding command, no replay or
resend after timeout, and channel loss cancels the owned actuator. Control
envelopes never carry these continuous feedback records.

### Controller single initiation (ADR 1500)

The one-click controller operation reuses RouteStatus, RouteCommand and Port
leases on the authenticated Session. Android publishes one Gamepad Source whose
private AdapterManaged packet contains controls and optional motion. Windows
publishes distinct DS4, Xbox 360 and motion-only DSU Sinks. Selecting DSU does
not create a virtual controller; it projects motion to the local emulator port.
No independent IMU Route is implied by the combined gamepad input grant.

Either endpoint may propose the Route. A proposal is not permission to start
hardware. The owner of the receiving resource obtains finite resource consent;
the exact source and sink leases must be acquired before startup. A locally
initiated Android proposal is consent only for that exact operation, not future
requests from every paired peer. Pairing alone remains insufficient.

ControllerReceiverOffer is endpoint configuration, not a start command. It is
scoped to the selected authenticated peer and current operation. Android starts
the sender only for the admitted Route with a matching Session offer, valid
authorization and live Source lease. Starting and Active are distinct: the
sender must send input and the receiver must observe live input before the UI
reports usable. Stop and Session invalidation end the owned operation.

The existing token-bearing controller UDP packet remains an adapter-private
transport; this work does not claim a new StandardPort or application-layer
encrypted input protocol. Deployment currently uses the user's Tailscale path.

## M4 camera and motion records

The negotiated `cavc-access-unit-v2` format permits either codec. The legacy `cavc-avc-access-unit-v1` format permits only AVC. The camera offer adds the optional HEVC capability. Its absence selects AVC. In private CAVC framing, AVC retains the 1.1 config and access-unit layout. An HEVC config uses minor 2 with payload bytes 18–19 equal to 01 00 and Annex-B codec-specific data. Subsequent access units retain the same bounded 1.1 envelope. A codec change requires a new encoder session.

Transport envelope field 76 carries a scoped camera command. The request carries Route, epoch, Control Port, request UUID and one bounded kind/value pair. Lens values 1–4 select front, rear main, ultrawide and telephoto. Rotation is 0/90/180/270 degrees, zoom is in thousandths, and mirror, torch, focus lock and exposure lock use 0/1. An acknowledged limits query returns the maximum zoom. Only a response matching the outstanding request can update the UI.

The gamepad Route sends complete controls over CDP1 deadline datagrams. Raw sensor values travel on a separately leased motion Route. Its 48-byte little-endian record contains three u64 values (monotonic sample sequence, accelerometer timestamp, gyro timestamp), three acceleration f32 values in m/s² and three gyro f32 values in rad/s. Timestamps are Android elapsed-realtime nanoseconds. Output reports are composed only at the local projection. Reverse haptics uses separately bound ordered reliable records and per-command execution acknowledgements. See [ADR 1608](adr/1608-camera-1080p60-remote-control-fanout-and-rust-gamepad.md).

Both endpoints bind the same absolute expiry for a personal Route. The owner reserves five seconds within its one-hour grant for clock lead and handshake time. The initiator rejects an expired deadline or one beyond its existing local grant or one-hour limit.

### Android touchpad UI intent

An encrypted v2 Session can carry TouchpadUse (field 77). START and STOP
name a nonzero 16-byte operation. ACCEPTED acknowledges scheduling; ordinary
touchpad first-frame acknowledgement determines Active. FAILED carries up to
1024 bytes of UTF-8 error detail. STOPPED acknowledges cleanup. Each endpoint
checks its own personal trust. STOP matches the initiating session and operation.
A UI intent never grants a lease or changes a CapyIOBroker message.

CameraControl CAPTURE_RESOLUTION (9) selects the Camera2 acquisition height,
720 or 1080, at 16:9. The compositor preserves the current encoder and virtual
camera output contract. The Source confirms the first capture at the selected
size or reports the mode unsupported.

DisplayUseRequest may carry a nonzero operation UUID. Dismissing a receiver
before its Route appears sends cancel for that operation on the same Session.
The sender releases the matching monitor even if admission finishes later.
