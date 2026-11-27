# ADR 1611. Live hardware fixes, Hi-Fi audio and unified Mesh Hub UX

Status: Accepted  
Date: 2026-11-26

## Context

A 5120 × 2160 Windows display at 250% scaling can expose 2048 × 864 logical
coordinates to a DPI-unaware process. Edge Flow compares the capture surface
against a physical DeskLayout and must survive authenticated reconnects.
Extended display capture can produce shader-resource-only RGB textures.
The D3D11 video processor rejects that input binding with E_INVALIDARG
(0x80070057). SudoVDA can also briefly report an overlapping desktop rectangle
during attachment. The Android display Hub previously acquired its receiver
catalog and presentation surface in the same explicit action.

CDP1 can negotiate Opus to relieve packet pressure. A Tailscale bearer alone
does not indicate pressure. Android AudioTrack advances its reported playback
head in bursts, and very small clock and fill errors do not justify resampling
unity-rate PCM.

## Decision

**Edge Flow.** The desktop entry point requests Per-Monitor DPI Awareness v2
before the Node Host or Tauri starts. KVM capture queries the primary physical
rectangle with MonitorFromPoint and GetMonitorInfoW, translates hook positions
to monitor-relative pixels, and restores the physical origin for cursor warps.
SendInput entry maps normalized positions over the same primary display. The
first enable saves a right-hand DeskLayout placement using the current primary
mode and the peer's advertised mode when available. Existing peer placements
keep their side and offset.

An explicit enable records the desired peer for the lifetime of the Host.
Explicit disable clears it. Each fresh authenticated personal Session can make
one attempt after both input Sinks become available. Android permits keyboard
and pointer restoration only while its local input projection is published
under personal trust. Restoration uses a fresh grant and lease, respects
displacement and cannot take over an occupied Port. Clipboard Routes continue
to use their explicit independent policy. Diagnostics preserve the failing
adapter, admission or cleanup detail.

**Office display.** The retained capture textures carry compatible render-target
and shader-resource bindings. A shader-resource-only SDR texture can feed the
fixed-function processor through a reusable same-device render-target copy.
NV12 output uses even dimensions, one mip, one array slice and one sample.
On rejected RGB conversion and FP16 or packed 10-bit input, the shader writes
studio-range BT.709 luma and interleaved chroma directly to NV12 plane views.
FP16 linear scRGB is mapped to the 8-bit SDR range. Both paths feed the
same-adapter hardware encoder from GPU memory. SudoVDA placement rechecks the
exact owned output under physical geometry every 100 ms for up to 4000 ms,
retrying transient overlap and positioning errors.

MainActivity publishes the oriented display and hardware decoder inventory on
service binding and resume, and refreshes it on configuration changes. An
authorized incoming Starting or Active display Route opens the Office display
dialog while the Activity is resumed. Dismissal stops that Route, fences its
media and asks the Windows Route owner to release the virtual monitor. The
display Sink stays advertised while the Activity stays available. Android's
existing foreground-service contract and CapyIOBroker named-pipe messages
retain their current formats.

**Hi-Fi audio.** Low-loss LAN and direct Tailscale use lossless 48 kHz, 16-bit
stereo PCM at 1,536 kbps through 80 ms RTT. Packet pressure or RTT above 80 ms
selects negotiated Opus, with a three-second healthy interval before returning
to PCM. Matching Hi-Fi offers select 256 kbps stereo or 128 kbps mono.
The existing CPYA/Opus record layout is retained. The negotiated access-unit
limit is 960 bytes with legacy peers limited to 480 bytes. Redundant data is
included only when the resulting authenticated datagram fits within 1120 bytes.
Android supplies monotonic microsecond arrivals. The mixer snaps the ASRC
phase to unity below 3 ppm and within 120 frames of the jitter target. A
single unity-gain input then preserves sample bits through the mixer.

**Mesh Hub (Wave 4B).** The shared PC/Android experience exposes a six-card
DeviceInspector, Windows live camera preview and one-tap touchpad controls
backed by startTouchpadUse and stopTouchpadUse. The 空间桌面 view keeps placement
and status visible and removes setup prerequisites for the normal one-click
flows. The UI requests and observes the existing Runtime-owned Routes.

## Windows Opus dependency

Windows first probes the system Media Foundation Opus transform. The local
Windows installation supplies a decoder and lacks an encoder. The audio Hub
uses the safe `opus` crate pinned to 0.4.0 with `opusic-sys` 0.7.7 and its bundled
libopus 1.6.1 when the transform is unavailable. Static linkage avoids loading an
external codec DLL, and the dependency stays in the Windows user-mode Hub.
The wrapper is MIT/Apache-2.0 and libopus is BSD-3-Clause. Both packages
published recent releases at selection. The build uses CMake and the existing
Windows C compiler. Media Foundation alone leaves capable peers without a
fallback on this installation. A separately installed codec would introduce a
deployment requirement. Exact resolved versions are recorded in Cargo.lock.

## Verification

Exercise capture rectangle offsets, default placement, reconnect gating and
diagnostics in Windows unit tests. The RTX 4090 gate converts synthetic
3040 × 1904 BGRA and FP16 SRV-only inputs and requires a HEVC key picture for
each. Stabilization tests cover delayed enumeration, transient placement errors
and timeout. Android Java and ARM64 JNI builds verify the application boundary.
Live tablet wake and virtual monitor cleanup require a paired-device run.
Audio tests cover threshold recovery, the legacy access-unit limit, datagram
bounds and bit-exact unity playback.

### Wave 4B implementation

The Windows Host uses the workspace-owned Apache-2.0 camera-share crate in its
Windows production build. Its read-only cursor validates the stream, epoch and
slot publication independently of the Frame Server. Reusing this maintained
workspace boundary avoids a second unsafe mapping reader. Preview thumbnails
travel over the current-user Node UI pipe. The broker contract stays at its
existing version. Android touchpad intent is scoped to one authenticated
personal Session and operation. The Windows control worker owns the ordinary
finite grant, exclusive lease, data acknowledgement and neutral-input cleanup.
