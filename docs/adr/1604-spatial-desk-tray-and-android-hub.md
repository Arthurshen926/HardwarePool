# ADR 1604 — Spatial Desk, Windows tray and Android Hub

Status: Accepted

## Windows shell

The existing single-instance Tauri shell registers a native notification-area
icon. A launch with `--tray` or `--node-host --tray` starts or reconnects to the
same headless Node Host with the window closed. Bare `--node-host` remains the
headless worker entry point. The shell uses the verified current-user/session
pipe for status, preset switches, media Stop, peer disconnect and Node shutdown.
Quit waits for the acknowledged Host process to exit. The tray and WebView
have no Runtime ownership.

Login startup is off until enabled in Settings. The Run value holds the
canonical path of the running executable and only the two fixed mode flags.
Disable removes only CapyIO's value. The release executable uses the Windows
subsystem for hidden startup. Explicit CLI entry points attach to the caller's
console when no standard output/error handles are already available.
[Windows Run keys](https://learn.microsoft.com/en-us/windows/win32/setupapi/run-and-runonce-registry-keys)

## Workspaces

The canvas uses the persisted DIP tree and retains placements for offline
devices. The editor supplies an initial size for peers without a published
display mode. Geometry validation checks both DIP and physical rectangles.
Saving uses the observed layout revision. New preset creation commits the
layout capture and its preset in one store update. Preset switches use a manual
intent and return per-Route outcomes. A single-resource takeover uses the
existing owner comparison with a bounded observation retry when the UI has no
current fence.

Transport badges read the selected CapyDataPlane carrier and its measured RTT.
When a selected data carrier is absent, the UI labels measurements from the
authenticated control connection as control. Paired devices stay visible when
both are unavailable.

Android reuses the Service-owned touchpad, controller, and camera workflows in
immersive views. A touchpad waits for a peer request and user consent as
required. The touch controller needs a configured compatible receiver, and the
paired DSU route remains motion-only. The display view reports the M1 engine
availability from ADR 1600. The camera surface offers black, dimmed presentation
while the existing camera Service is active and restores Android's normal
screen timeout. Physical screen-off/lock behavior,
decoder presentation and the later controller projection require their
respective capability milestones and real-device acceptance.
[M1 display boundary](1600-v2-personal-mesh-baseline-and-legacy-purge.md)

## Dependencies

The Windows target enables Tauri's tray feature using the existing lockfile
resolution of Tauri 2.11.5 and tray-icon 0.24.2 under MIT/Apache-2.0. This reuses
the versioned shell's icon and menu lifecycle. Managing a separate native
notification window with Shell_NotifyIconW was considered. The Windows registry
and console functions use features of the existing windows-sys crate.
