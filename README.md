# CapyIO

Earlier 0.5.24 installation candidate: [delivery and limits](docs/LOCAL_ALPHA_CURRENT.md).
Windows users: [first run](docs/FIRST_RUN_WINDOWS.md).

Current integration status: [CURRENT_STATUS](docs/CURRENT_STATUS.md).
Architecture navigation: [CURRENT_ARCHITECTURE](docs/CURRENT_ARCHITECTURE.md).
The [five-phase Alpha closeout](docs/ALPHA_CONSOLIDATION.md) freezes new hardware
features and separates software checks from physical and release acceptance.

> **v2 Personal Mesh Alpha Baseline (Windows 11 + Android).** Core
> cross-device capabilities are end-to-end verified in controlled local testing;
> public distribution, WHQL/production signing, and sleep/wake soak remain gated.

**CapyIO — Cross-device I/O Capability Fabric**
**CapyIO 跨设备 I/O 能力织网平台**

CapyIO connects I/O already built into phones, tablets, laptops, desktops and
embedded devices. A Node publishes user-understandable Capabilities; each
Capability owns typed Source, Sink or Control Ports; a Route connects compatible
Ports. When a platform supports it, an Adapter can expose a remote capability as
a system virtual device. Otherwise it can use an API, built-in Panel, standard
protocol or recording output.

CapyIO is not remote desktop, USB/IP with a GUI, one universal media transport,
or a collection of copied vertical tools. Existing projects may be integrated
behind isolated Adapter boundaries while the Core owns identity, catalogs,
Routes, lifecycle and diagnostics.

## Current executable scope

Windows starts an independent Node Host (`capyio-service`) from its persisted
identity; closing the Tauri Spatial Desk UI leaves the Host running. Android uses
a single application ID, `dev.capyio.android`, with a foreground service-owned
catalog and shared Vue UI.

The **v2 Personal Mesh baseline (`ADRs 1600–1615`)** integrates:

- **Enrollment & Control/Data Plane**: fileless SPAKE2/PIN pairing, N×N peer
  catalog exchange over mTLS 1.3 (`capyio.v1`), and `CDP1 ChaCha20-Poly1305`
  encrypted tri-path UDP transport across LAN, Overlay, and USB bearers.
- **Audio Hub**: bidirectional Speaker and Microphone routes with Opus+RED / PCM
  and ASRC drift compensation backed by the Windows Audio APO (`21.87.0.1`).
- **Camera**: 1080p CAVC system Virtual Camera via Windows `FrameServer`
  multi-client injection, lens/zoom control, and privacy blackout frame.
- **Display & Mirror**: Extended Virtual Display (`SudoVDA`) and mirror mode with
  GPU `NV12`/`AYUV` streaming and independent hardware cursor channel.
- **Edge Flow KVM & Clipboard**: independent Pointer and Keyboard lanes,
  UIPI-resilient hook handling, configurable manual switches (L+R click chord,
  5-finger touchpad tap, hotkey, letter long-press), and bidirectional Text/HTML/PNG clipboard.
- **Precision Touchpad & Gamepad**: 125 Hz paced VHF Precision Touchpad (including
  sustained 3-finger gestures) and pure-Rust `ViGEm` Virtual Gamepad (`DS4` with
  200 Hz 6-axis IMU + gyro calibration + orientation lock + dual-motor rumble, `Xbox 360`, and `DSU`).

See the [v2 decision](docs/adr/1600-v2-personal-mesh-baseline-and-legacy-purge.md),
the [latest hardware closeout ADR](docs/adr/1615-touchpad-vhf-pacer-uipi-kvm-and-independent-input-switches.md),
and the [system component inventory](docs/SYSTEM_COMPONENTS.md).

## Repository map

```text
crates/capyio-core          portable domain rules
crates/capyio-enrollment    fileless SPAKE2/PIN pairing and trust provisioning
crates/capyio-transport     CDP1 ChaCha20-Poly1305 encrypted tri-path transport and bearer selection
crates/capyio-audio         reusable audio frame/buffer primitives
crates/capyio-video         video packet/timing helpers
crates/capyio-display       virtual display control and encoding helpers
crates/capyio-input         touchpad, gamepad and Edge KVM domain models
crates/capyio-protocol      capyio.v1 control protocol
crates/capyio-runtime       deterministic route/catalog orchestration
crates/capyio-adapter-sdk   Adapter manifest and control contract
crates/capyio-adapter-host  desktop sidecar supervision
crates/capyio-testkit       stable fixtures
apps/capyio-node            headless four-Route demo
apps/desktop                Vue + Tauri Spatial Desk control surface
adapters/edge-kvm           Edge Flow KVM and clipboard state machine
adapters/native-audio-lan   bounded native audio UDP lab reference
adapters/vcamdroid          Android CAVC camera stream bridge
adapters/remote-touchpad    remote touchpad protocol/session adapter
adapters/dsu                DSU motion server adapter
adapters/mock-source        finite test Source Sidecar and manifest
adapters/mock-sink          finite test Sink Sidecar and manifest
platform/windows            Windows Node Service, audio-hub, camera, display and input workers
platform/windows/audio-hub  omnidirectional Audio Hub mixing and ASRC worker
platform/android            unified Android Node and capability modules
drivers/windows-audio       CapyIO Speaker/microphone controlled-lab package
protocol/                   Protobuf and JSON Schema sources
docs/                       normative requirements, architecture, ADRs and plans
```

## Validate and run

Prerequisites and pinned versions are in [docs/TOOLCHAIN.md](docs/TOOLCHAIN.md).

```text
cargo xtask doctor
cargo xtask ci
cargo xtask alpha-check
cargo xtask demo
cargo xtask adapter-smoke
cargo xtask android-check
pnpm dev
```

`cargo xtask android-check` builds and Lints an uninstalled debug APK without
ADB or device mutation. `cargo xtask demo` runs the explicit CLI fixture. The browser preview starts with an empty inventory. The
Tauri shell can expose real lab Quick Actions when their separately approved
host dependencies are installed and configured. See
[First Run on Windows](docs/FIRST_RUN_WINDOWS.md) and
[Android microphone sharing](docs/MICROPHONE_SHARING_WINDOWS_ANDROID.md).
For the current unified Android/Windows physical test order, UI map and
per-capability pass/fail criteria, use the
[physical acceptance guide](docs/PHYSICAL_ACCEPTANCE_GUIDE.md).

## Product modes

- **Quick Actions** present tasks such as “Use phone as microphone”.
- **Workspace / Lab** exposes Nodes, Capabilities, Ports, Routes, Adapters and
  Problems for developers and research users.

## Safety

Ordinary validation commands do not install a driver or APK. Driver/APK
deployment and permission changes remain separately approved operations under
the repository safety rules. Microphone capture requires visible,
platform-compliant permission and lifecycle handling.

## License

CapyIO source remains Apache-2.0. Retained third-party dependencies, pins,
licenses and local modifications are recorded in `third_party/THIRD_PARTY.yml`.
