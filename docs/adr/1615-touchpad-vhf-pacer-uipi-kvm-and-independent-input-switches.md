# ADR 1615. Touchpad 125 Hz VHF Pacer, First-Open Sync, UIPI-Resilient KVM, and Independent Pointer/Keyboard Switches

Status: Accepted  
Date: 2026-11-27

## Context

Live validation on the paired Windows 11 host (`DESKTOP-AT8EVE9`) and Android 16
tablet (`TB323FU`) surfaced three post-install defects and one usability gap:

1. **First-Open Touchpad Flash-Exit from Android Hub**: Launching Touchpad from
   `AndroidMeshHub` for the first time enabled `android.touchpad` publication
   and queued `v2::TouchpadUse(Action::Start)` in the same service lock. On
   Windows, `InputRoutes::tick` often ran before the accompanying
   `CatalogSnapshot` was applied from `receive_control_message`, failing the
   request immediately with `"平板尚未发布可用的触控板"`, while cold Keystore /
   Tailscale startup also approached the 2-second TLS data `io_timeout`.
2. **Touchpad 3-Finger Continuous Hold Drops After 1–2 Seconds**: Even with
   Android refreshing at 125 Hz (`8 ms`), Wi-Fi / Tailscale packet bursts
   regularly introduced 60–150 ms air-time gaps followed by back-to-back burst
   packets into `CapyIOBroker`, stalling Windows 11 `CPTPProcessor` multi-finger
   hold detection, while 30 Hz capacitive micro-jitter on 3+ contacts bypassed
   `TouchpadTuning`.
3. **Edge Flow KVM Zero Reaction Under Elevated Focus & Default Bottom Corner**:
   Windows 11 User Interface Privilege Isolation (UIPI) suppresses `WH_MOUSE_LL`
   and `WH_KEYBOARD_LL` delivery to Medium-integrity hooks whenever an elevated
   (Administrator) window owns foreground focus, and side changes previously
   pinned `offset_dip = 0`.
4. **Coupled Pointer/Keyboard Sharing & Manual Switching**: Users wanted
   independent Pointer and Keyboard Edge Flow sharing alongside configurable
   manual attention-switch triggers (`keyboard_follows_pointer`, Mouse L+R
   simultaneous chord, Touchpad 5-finger quick tap, configurable keyboard
   hotkeys, and continuous unmodified `A–Z` long-press with auto-repeat
   suppression and single-character Backspace cleanup).

## Decision

- **First-Open Touchpad Race & Cold-Open Resilience**:
  - `InputRoutes` on Windows buffers a `TouchpadUse(Action::Start)` intent in
    `deferred_tablet_start` for up to 4 seconds until the peer's
    `CatalogSnapshot` publishes its `Touchpad` capability instead of immediately
    rejecting it.
  - `AudioNodeService.startTouchpadUse` resets stale terminal `FAILED` state on
    `TouchpadNodeController` before submitting a new intent, and updates
    `publicationForeground` synchronously on selection change.
  - Secure touchpad listener/client `io_timeout` and
    `PrivateTouchpadReceiverLimits::active_idle_timeout_nanos` are raised from
    `2 s` to `5 s`.
- **Windows 125 Hz (`8 ms`) Local VHF Report Pacer & 3-Finger Deadband**:
  - `delegated_touchpad::Sink` embeds a local high-resolution
    (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`) Windows VHF report pacer
    (`capyio-vhf-pacer`) with monotonic Windows-stamped HID `ScanTime` deltas,
    4 ms burst coalescing (immediate flush for contact/button transitions),
    continuous `8 ms` (`125 Hz`) hold-refresh frames resilient to Tailscale
    jitter, a `2.5 s` upstream silence neutral-release failsafe, and quick
    Stationary 5-finger tap (`<= 380 ms`) detection.
  - `TouchpadTuning.java` adds a 14-unit radial deadband for 3+ simultaneous
    contacts and `TouchpadSurface.vue` shortens `ADDED_CONTACT_SETTLE_MS` to
    `24 ms`.
- **UIPI-Resilient & SendInput-Compatible Edge Flow Capture**:
  - `capyio-windows-input::kvm::inject` tags CapyIO's own synthetic mouse and
    keyboard events with `CAPYIO_INJECT_EXTRA_INFO`, allowing `State::mouse` and
    `State::key` to accept external `SendInput` events from remote desktop or
    input-remapping tools (e.g. Sunshine Virtual Display, GameViewer,
    Logi Options+) without feedback loops, while auto-detecting relative vs.
    absolute injected pointer trajectories (`InjectedPointerMode`) relative to a
    separated park anchor (`choose_anchor_physical`).
  - `kvm::capture` polls `GetCursorPos` only as a UIPI fallback when
    `!saw_hook_move` (sleeping 16 ms when idle locally vs. 4 ms while remote or
    running chord/hold timers), pumps all pending Win32 messages via
    `PeekMessageW` + `TranslateMessage`/`DispatchMessageW`, keeps
    `FocusGuardWindow` non-activating (`WS_EX_NOACTIVATE`, `SWP_NOACTIVATE`,
    plus no-Z-order/no-move hide flags), caches `RIDI_PREPARSEDDATA` per
    `hDevice` for Precision Touchpads (`0x000D / 0x0005`, `RIDEV_INPUTSINK`),
    defers `place_cursor` (`SetCursorPos`) outside `WH_MOUSE_LL` callbacks via
    `pending_cursor_warp`, and tracks local held modifier keys
    (`local_modifiers`) to release them cleanly when switching to remote
    keyboard mode (`Ctrl+Alt+K`). `edge_routes::Coordinator` caches
    `DesktopBounds::query()` for 5 s while capture hooks remain attached to
    avoid repeated display-driver enumeration contention with DWM/WGC.
  - Mouse Left+Right chord detection passes `WM_LBUTTONDOWN` through
    immediately (`0 ms` click/drag latency), defers only `WM_RBUTTONDOWN` for
    `65 ms` while armed, enforces strict `[DOWN, UP]` local `SendInput`
    ordering via `local_deferred_down_mask`, and covers `L -> R` chord
    transitions on the PC with a post-warp `FocusGuardWindow` `LEFTUP` cleanup.
  - `edge_routes::source_loop` restricts `focus_generation` filtering to
    clipboard-paste-delayed keys (`first.paste > 0`) so `alpha_hold` Backspace
    cleanup keys emitted just before `Capture::Focus(false)` reach Android, and
    `toggle_edge_target_and_wait` synchronizes with `state_epoch`.
  - `centeredPlacement` centers peer monitors along the chosen anchor edge.
- **Independent Pointer/Keyboard Sharing & Manual Triggers**:
  - `DesktopHost::edge_flow_lanes`, `WorkstationStore::desired_edge_lanes`,
    and `edge_routes::Coordinator` allow starting, stopping, and restoring
    `Pointer` and `Keyboard` outbound lanes independently.
  - `EdgePreferences` (backward-compatible `#[serde(default)]`) and
    `EdgeControls.vue` add `keyboard_follows_pointer`,
    `mouse_lr_chord_switch`, `touchpad_five_finger_tap_switch`,
    `keyboard_switch_hotkey` (`off`, `ctrl_alt_k`, `ctrl_alt_space`,
    `scroll_lock`), and `alpha_hold_switch_ms` (`0` or `400..=3000 ms`), plus
    live target status and 1-click UI toggles (`get_edge_live_status`,
    `toggle_edge_target`).

## Consequences and Verification

- `capyio-core` remains deterministic pure Rust with zero OS or network
  dependencies, and no production dependencies were added.
- Automated hardware-free tests cover deferred touchpad snapshot lookup,
  125 Hz local VHF pacing/burst coalescing/5-finger tap detection, 3+ finger
  capacitive deadband, independent pointer/keyboard KVM state transitions,
  zero-defer Left-click + 65 ms Right-defer Mouse L+R chord suppression with
  strict `[DOWN, UP]` local injection ordering, continuous `A–Z` hold switching with
  auto-repeat suppression + Backspace cleanup, legacy `EdgePreferences`
  deserialization, and `EdgeControls` UI behavior.
