# ADR 1600 — Personal mesh baseline and M0 retirement

Status: Accepted

Date: 2026-11-24

## Decision

CapyIO v2 targets a personal symmetric N×N mesh of Windows and Android Nodes.
Each pair can authenticate independently, including Windows ↔ Windows. Every
Node can publish and consume typed Ports. A logical peer Session owns its Routes
across bearer changes. Select authenticated paths in order USB > LAN > Tailscale.
CapyDataPlane encrypts media and input records with ChaCha20-Poly1305 using
Session-derived per-Route, per-epoch keys and replay protection. A reachable IP
address alone grants no authority.

Each Node has one persistent TLS identity and a multi-peer trust pool binding
peer certificates to Node IDs. Protect Windows keys with DPAPI and Android keys
with Keystore. Migration requires explicit one-time re-pairing of each peer.
The ordinary-user Windows Node daemon starts at login and exposes system tray
controls. A spatial desk topology UI stores device placement for both extended
display layout and keyboard/pointer edge crossing. Closing a window leaves
the daemon in charge. Reconnection must never automatically start camera or
microphone capture.

A provisioned CapyIOBroker delegates narrowly scoped device operations to the
configured user SID, giving everyday operation a zero-UAC boundary. The SCM
image and approved native worker images belong in an administrator-controlled
installation. The install step is separate from ordinary use. M0 retains scoped
native audio Route ownership and the camera allocation handoff specified by
[ADR 1511](1511-camera-ingress-allocation.md). Future VHF and virtual monitor
delegation need their own contracts.

## Retirement sequence

M0 retires the following production integrations and entry points.

- Audio Share, MicYou, its micyou-host-config utility and capyio-microphone-host.
- SensorServer, VIIPER, usbip-win2 and the .NET ViGEm Sidecar.
- External Vibepollo/Moonlight GameStream provisioning, supervision and launch.
- The CPU-copy display prototype in mf_pipeline.rs and the hardcoded pair in
  media_lab_endpoints.rs.
- Production DemoLab simulated bootstrap and Android's duplicate pairingLab
  buildType. The main Android application is dev.capyio.android.

M0.1 removes compatibility authority from the Windows service and disconnects
the corresponding desktop entry points. A camera allocator and a native audio
Route listener each become ready independently. SCM accepts
`--camera-ingress-user-sid SID` and `--audio-route-control-user-sid SID`
individually or together. Only the latter creates the baseline capture ring
and verifies both fixed sibling worker images against the SHA-256 digests in
the protected version directory’s windows-installation.json package receipt.
SCM reports Running after all configured listeners open. A bounded `--console --run-for-ms N` probe opens
no privileged resources. The v1 audio command remains
closed and keyed. Read-only readiness and capture progress use an independently
versioned query on the same SID-restricted pipe. Capture progress is available
only for the current microphone Route, Session and epoch.

Through M1 the desktop publishes no GameStream display Port. Starting display
returns CAPY.DISPLAY.ENGINE_UNAVAILABLE before acquiring a lease or creating a
monitor or Route. Stop and close are idempotent. A future native display engine
must prove presentation before publishing a usable display capability.

M0.2 removes the remaining compatibility crates, legacy packaging and
production fixture startup. Both Node hosts omit routable display Ports. M1 delivers identity, encrypted migration and the mesh UI.
This decision supersedes the compiled compatibility requirement of
[ADR 1510](1510-system-components.md) and the production transport direction of
[ADR 1516](1516-paired-audio-endpoints.md). Their physical evidence remains
specific to the earlier implementations. M0.1's retained native audio worker
contract describes the existing controlled-lab transport.
