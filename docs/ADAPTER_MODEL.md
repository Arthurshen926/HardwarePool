# CapyIO Adapter Model

> Status: normative control/failure boundary for foundation Adapters.

## Adapter kinds

- `Physical`: local hardware or platform API.
- `Projection`: system device, route, injection or protocol outlet.
- `Connection`: existing vertical project or protocol.
- `Composite`: a multi-channel system such as game streaming or scrcpy.
- `Export`: Recorder, ROS, Foxglove, MCAP, USB/IP or local API.
- `Panel`: built-in visualization or interaction surface.

Kinds are descriptive; shared lifecycle and ownership are identical.

## Integration preference

```text
external Sidecar wrapper
  -> vendored vertical slice
    -> thin native Adapter
      -> new complete data plane/driver only when necessary
```

Upstream functions are not copied piecemeal into Core. A vendored slice retains
the upstream threading, buffering, protocol and lifecycle boundaries required
for correctness and records removed UI/updater/store code.

## Deployment

- `InProcess`: mobile/platform restriction or small trusted Adapter.
- `Sidecar`: preferred desktop isolation for substantial components.
- `ExternalService`: independently managed system or project.
- `DriverBacked`: minimal user-mode Adapter controls a separate driver boundary.

## Manifest

The versioned manifest declares ID, name, version, control protocol version,
kind, deployment modes, platforms, mode-specific bindings, permissions,
declared Capability/Route Templates, integration mode, license metadata and
upstream metadata. Unknown required manifest versions fail explicitly.

Manifest v2 is an intentionally breaking pre-alpha contract. `platforms` is the
union of supported platforms, while each declared deployment mode has exactly
one matching section under `mode_bindings`. Every top-level platform must be
covered by at least one mode-specific binding, and a binding cannot name an
undeclared platform. This permits one Adapter to use an Android `InProcess`
binding and desktop `Sidecar` bindings without inventing executables for the
mobile platform.

Mode-specific requirements are:

- `InProcess`: at least one platform binding with a non-empty module identifier,
  library identifier, or both;
- `Sidecar`: a direct executable entrypoint for every platform assigned to the
  Sidecar binding;
- `ExternalService`: a typed probe target and typed connection endpoint for
  every assigned platform;
- `DriverBacked`: a user-mode controller entrypoint/control interface plus
  driver dependency identifier, version requirement and interface metadata.

Entrypoints are opaque paths passed directly to a platform process API, not
shell command lines. Driver dependency records are descriptive prerequisites;
the manifest contains no installation command or privileged deployment action.
All manifest objects deny unknown fields so misspelled or unsupported required
semantics fail explicitly.

Rust semantic validation is canonical for cross-field rules such as mode/binding
and platform coverage. The committed JSON Schema is the distribution-facing
structural contract; repository tests check its version, required sections,
closed object shapes and committed examples against the Rust validator.

Canonical JSON Schema: `protocol/schemas/adapter-manifest.schema.json`.

## Sidecar control contract

The first desktop contract is newline-delimited JSON request/response over
stdin/stdout. Each non-empty line is one complete bounded message. Logs use
stderr only.

Required methods:

```text
adapter.initialize
adapter.probe
adapter.catalog
adapter.health
route.prepare
route.start
route.stop
route.status
adapter.shutdown
```

Events use `adapter.event`, `capability.changed`, `route.state_changed` and
`diagnostic.reported`. Requests have a correlation ID; success has a result;
failure has stable code/message/retryability/data. Malformed or oversized lines
produce protocol errors rather than panics.

## Data-plane rule

The control channel never carries continuous audio, video, display frames or
high-rate sensor payloads. A Mock Adapter may send a small finite test sample,
which must be labeled a smoke-test channel rather than a production data plane.

In M0 the Windows controller Adapter publishes its DSU Sink. The Android
IMU and typed sample contract are independently reusable. Native audio uses
the SID-scoped worker interface and an explicitly enabled trusted-lab UDP path.
Camera ingress allocation and display topology remain independent platform
services. A platform primitive alone does not qualify a display Port for
publication. See [ADR 1600](adr/1600-v2-personal-mesh-baseline-and-legacy-purge.md).

ADR 0044 introduced a native `AdapterManaged` backend as a CapyIO-authored reference,
not another compatibility wrapper. It consumes the complete common packet and
preserves its metadata over a fixed, bounded UDP lab wire. Rust and Android
implementations share a golden datagram, but the absence of peer
authentication, encryption, replay defense and production loss/clock behavior
prevents a StandardPort claim. Platform audio callbacks never own its socket;
the fixed-capacity workers added by 001D2 mediate its Android composition.

ADR 0045 implements that mediation on Android as exact PCM packetization,
packet/aggregate-byte bounded queues, bounded reassembly (24 partial packets of
up to 8192 bytes per Android SpeakerMixer input, see [ADR 1613](adr/1613-speaker-reassembly-budget-pipelined-touchpad-ack-and-mode-handoff.md)) and independently
owned one-shot UDP workers. This remains an Adapter-internal lab mechanism;
neither the Activity nor the current platform audio Adapters receive raw peer
or Route authority in this slice.

## Failure isolation

Adapter Host owns child process handles, stdin/stdout/stderr tasks, deadlines
and bounded diagnostic retention. Unexpected exit produces a structured Problem
and fails only the Adapter's owned Routes. Shutdown is idempotent; orphaned
children are not left running after a completed smoke test.

## StandardPort vs AdapterManaged

- `StandardPort`: declared Profile/format is genuinely interoperable with other
  compatible CapyIO Ports.
- `AdapterManaged`: the Adapter owns end-to-end setup and data plane; Core
  controls lifecycle and UX only.

UI must label AdapterManaged limitations and must not imply arbitrary routing.
