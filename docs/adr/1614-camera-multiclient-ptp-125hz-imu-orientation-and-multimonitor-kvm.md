# ADR 1614. Multi-client MF camera, 125 Hz PTP hold, IMU frame & lock, multi-monitor KVM

Status: Accepted  
Date: 2026-11-27

## Context

Live validation on the paired Windows 11 host (`DESKTOP-AT8EVE9`, dual
physical monitors totaling `8960 × 2160` across `\\.\DISPLAY25` and
`\\.\DISPLAY1`) and Lenovo `TB323FU` tablet (Android 16) surfaced four
post-install defects:

1. **System Camera & Feishu Video**: `capyio-desktop` showed live preview
   frames from `Global\CapyIO.CameraIngress.v2`, while `Feishu.exe` showed
   8-bar placeholder video and Windows Camera (`WindowsCamera.exe`) reported
   another app held the camera. Three defects combined:
   - `manage_windows_installation.ps1` updated the COM `InprocServer32`
     registry path without restarting the running `FrameServer` service,
     leaving `svchost.exe -k Camera` pinned to an older `v1` DLL.
   - `BrokerPrincipal::camera_mapping_sddl` and `CAMERA_SHARED_INGRESS_SDDL`
     lacked read-only `ALL APPLICATION PACKAGES` (`AC`) access and used `ME`
     instead of `LW` mandatory integrity, blocking impersonated `AppContainer`
     reads (`ERROR_ACCESS_DENIED`).
   - `CapyIoMediaSource::Start` left the stream descriptor's
     `CurrentMediaType` unchanged, returned `E_INVALIDARG` on repeated `Start`
     calls with a different mode (such as multi-client `FrameServer` activation
     across 720p30/1080p30/1080p60 consumers), returned `E_NOTIMPL` on
     `SetD3DManager(NULL)`, required `IMF2DBuffer2` without fallback, and
     delayed shared-mapping probing by 15 placeholder frames after `Stop`/`Start`.
2. **Touchpad 3-Finger Hold Drops After ~1–2 Seconds**: Moving 3 fingers on a
   120 Hz screen updated at `8.33 ms`, opening the Windows 11 3-finger app
   switcher, but stationary held fingers dropped to `ACTIVE_HOLD_REFRESH_MILLIS = 16`
   (`62.5 Hz`). Microsoft Precision Touchpad requires `>= 100 Hz`
   (`<= 10 ms` `ScanTime` delta) for multi-contact reports. Compounding this,
   `capyio-vhf-renew` acquired `Mutex<InputClient>` every 2.0 seconds for a
   redundant JSON `Renew` exchange on the `PIPE_NOWAIT` pipe even though active
   `submit_frame` calls already renew the Broker lease, and `MAX_INFLIGHT_TOUCHPAD_ACKS = 8`
   (`64 ms` at `125 Hz`) stalled under Tailscale wireless RTT variance.
3. **Gamepad Gyro Offset When Horizontally Flat & Missing Screen Rotation Lock**:
   `ImuSourceAdapter` forwarded raw hardware sensor axes without rotating by
   `Display.getRotation()` and performed no stationary gyro zero-bias
   calibration. Furthermore, projecting screen-space coordinates
   `(+Xs right, +Ys up-edge, +Zs out-of-screen)` verbatim to DualShock 4 / DSU
   mapped a horizontally flat tablet's resting gravity `(0, 0, +1g)` to a 90°
   vertical controller pitch.
4. **Multi-Monitor Edge KVM & Personal Clipboard Usability**:
   `PrimaryMonitor` in `capyio-windows-input::kvm` and `workstation.rs` bound
   only the primary monitor (`5120 × 2160`), ignoring cursor travel onto
   `\\.\DISPLAY1` (`5120..8960`) and colliding at the internal monitor seam,
   while `Event::Enter` omitted `MOUSEEVENTF_VIRTUALDESK`. Separately, Android
   defaulted personal clipboard sync to off (discarding incoming offers with
   `&[0]`) and only checked text changes without triggering on focus return.

## Decision

- **Virtual Camera & Installer**:
  - `manage_windows_installation.ps1` stops `FrameServer` if running immediately
    after updating or restoring the COM `InprocServer32` registration so the
    next camera request loads the active `v2` DLL cleanly. When all three
    audio driver roles (`audio-apo`, `audio-extension`, `audio-base`) in the
    Driver Store already match the staged `local-lab-test-signed` bundle by
    INF, catalog, and `.sys`/`.dll` SHA-256, `Get-CapyAudioUpgrade` returns an
    empty upgrade list (`@()`) so software-only upgrades proceed without
    error, while `Update-CapyAudioDrivers` also supports binding candidates
    that were already staged in the Driver Store.
  - `BrokerPrincipal::camera_mapping_sddl` and `CAMERA_SHARED_INGRESS_SDDL`
    add read-only `(A;;GR;;;AC)` with `S:(ML;;NW;;;LW)` while keeping write
    access restricted strictly to `SY` and `{user_sid}` (`BA`/`OW` on local
    owner-created test mappings).
  - `CapyIoMediaSource::Start` updates `IMFMediaTypeHandler::SetCurrentMediaType`,
    reconfigures allocator/mode cleanly on repeated `Start` across shared
    clients, immediately probes live shared ingress when `Start` executes,
    accepts `SetD3DManager(None)`, and falls back from `IMF2DBuffer2` to
    `IMF2DBuffer` or `IMFMediaBuffer::Lock`.
- **Precision Touchpad 125 Hz Hold & Zero-Contention Lease**:
  - Set `TouchpadTransportGeneration.ACTIVE_HOLD_REFRESH_MILLIS = 8` (`125 Hz`,
    satisfying the `<= 10 ms` multi-contact `ScanTime` cadence), raise
    `MAX_INFLIGHT_TOUCHPAD_ACKS` to `32`, and raise `PrivateTouchpadReceiverLimits`
    `max_packets_per_second` on the production receiver to `400`.
  - Track `last_submit_ms` in `delegated_touchpad` so `capyio-vhf-renew` skips
    JSON `InputOp::Renew` while `submit_frame` has renewed the Broker lease
    within `1,500 ms`. Replace `RETRY_INTERVAL` (`10 ms` / OS timer quantum)
    sleeps on the `PIPE_NOWAIT` `CapyIO.Input.Control.v2` `DATA` path in
    `capyio-windows-service` with bounded spin/yield and high-resolution
    waitable timers (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`), cache the verified
    pipe client logon per exclusive lease handle, avoid per-frame
    `catalog_runtimes` mutex re-validation while a secure Android route is
    actively streaming, and suspend non-essential WebView background catalog/controller
    polls during immersive touchpad input.
- **Screen-Aligned IMU, Stationary Zero-Bias Calibration, Handheld Frame & Lock**:
  - `ImuSourceAdapter` tracks bounded stationary gyro zero-bias (`±0.20 rad/s`)
    in raw hardware sensor coordinates (preserving bias across screen rotations)
    with fast initial convergence, slow stationary tracking, and an explicit
    1-tap `calibrateGamepadGyro()` trigger, then rotates both acceleration and
    bias-corrected angular velocity by `Display.getRotation()` into canonical
    screen coordinates (`+Xs` right, `+Ys` up, `+Zs` out of screen).
  - Windows `DualShock4` ViGEm and `DSU` projections apply the right-handed
    screen-to-handheld controller permutation `(Xc, Yc, Zc) = (+Xs, +Zs, -Ys)`,
    mapping horizontal flat rest gravity to `(0, +1g, 0)`.
  - `MainActivity`, `GamepadSurface.vue`, `AndroidMeshHub.vue`, and the
    Android controller view in `App.vue` expose persistent manual screen
    orientation lock (`auto`, `locked`, `landscape`, `reverse_landscape`,
    `sensor_landscape`) and 1-tap gyro calibration.
- **Multi-Monitor Edge KVM & Personal Clipboard Default**:
  - Windows `kvm::DesktopBounds` enumerates all active desktop monitors via
    `EnumDisplayMonitors` + `GetMonitorInfoW`, captures across the full
    virtual desktop outer rectangle, confines remote capture inside the primary
    monitor's `park_rect`, clamps cached `self.previous` coordinates on physical
    monitors after computing deltas from unclamped `MSLLHOOKSTRUCT.pt` (preserving
    overshot edge sliding and `dwell_ms` dwell timers while ignoring excluded
    virtual SudoVDA monitors), injects `Event::Enter` with `MOUSEEVENTF_VIRTUALDESK`,
    reconciles saved default `DeskLayout` local dimensions when monitor geometry
    changes, exposes an inline 4-side edge selector inside `EdgeControls.vue`,
    and sets `S:(ML;;NW;;;ME)` on `--node-host`'s local control pipe so Medium-Integrity
    UI instances can attach across elevation boundaries for the same user SID.
  - Android personal clipboard defaults to enabled for `TrustedPersonal` peers
    via an opt-out `"disabled"` set in `"capyio-edge"`, observes both text and
    PNG image clips, and triggers sync when `MainActivity` gains window focus.

## Consequences and verification

All kernel driver packages (`.sys`/`.inf`), `AndroidManifest.xml` permissions and
foreground-service declarations, and `capyio-core` pure-Rust invariants remain
unchanged. Unit and integration tests cover camera SDDL/multi-client MF start,
125 Hz stationary hold cadence and 24-slot ACK window, `ImuSourceAdapter`
4-orientation transform + zero-bias convergence, flat-tablet DS4/DSU axis
projection, dual-monitor KVM capture bounds, and Vue toolbar controls.
