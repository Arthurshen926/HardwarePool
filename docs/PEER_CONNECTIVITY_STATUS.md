# Peer connection status — 2026-09-19

This is a narrow integrated-alpha evidence snapshot, not a completed
peer-to-peer or public-release claim.

## Implemented in this slice

- The Windows shared UI remembers a numeric endpoint only after a native
  authenticated control connection succeeds. Discovery has priority; an
  active paired peer may fall back to the last authenticated endpoint with
  bounded retries. Revoked and unpaired peers cannot use the cache.
- Android control listening prefers TCP 43193 and falls back to an ephemeral
  port on address-in-use. The actual bound port remains visible and announced.
- The Windows Settings page no longer confuses the first-pairing name field
  with the existing paired-device selector.
- `scripts/build_windows_desktop_debug.ps1` uses Tauri's embedded-UI build.
  Plain `cargo build -p capyio-desktop` produces a development executable that
  tries `127.0.0.1:1420` and is not a standalone user-test artifact.

## Checks and physical evidence

- Desktop TypeScript typecheck, Vite build and eight focused UI tests passed.
- `cargo test -p capyio-desktop`: 83 passed, 10 physical tests ignored.
- `cargo test -p capyio-android-jni control_bind_tests`: fallback test passed.
- Android `:app:assembleDebug` and `:app:verifyIntegratedDebugApk` passed.
  The installed debug APK SHA-256 was
  `5F910EA2F1191610EE4FAA830B0865EFB338A1C0ECB61C5BA9F688F4C34DC52F`.
- On the authorized Lenovo TB323FU, the updated APK installed successfully.
  Its control listener bound `0.0.0.0:43193` after launch and again after an
  app force-stop/relaunch. Windows TCP reachability to that port was true.
- The rebuilt `target/debug/capyio-desktop.exe` loaded the embedded CapyIO
  interface without a local dev server. The paired-device selector visibly
  showed `Lenovo Y700`; the separate new-device remark field was empty.
- With CapyIO foreground on the tablet, the existing control-only CLI gate
  ran under the actual paired Windows account and reported
  `CAPYIO_CONTROL_VERIFY_PASSED capabilities=2`. This covers pinned mTLS,
  authenticated catalog exchange and one heartbeat without starting hardware.
  Running the same gate under the isolated build account cannot decrypt the
  user's DPAPI credential and is not evidence of a broken peer certificate.

## Not yet proved or implemented

- This run did not complete a physical touchpad Route. The control-only gate
  is not evidence of a working input data channel.
- First-time pairing is still an offline `.cpi` invitation, not a PIN/QR
  confirmation flow. The current credential issuance remains asymmetric.
- Windows is still primarily discovery receiver/control dialer; Android is
  still control listener/discovery announcer. Either node cannot yet initiate
  a new connection in the same way. Simultaneous-dial arbitration, bilateral
  resource proposals and symmetrical UI authorization remain future slices.
- If an address changes and multicast discovery is unavailable, the user
  still needs to provide a new endpoint. A preferred port is not a rendezvous
  service or overlay-network discovery mechanism.
- The tablet listener exited when CapyIO was backgrounded without a published
  Source; bringing the app forward restored it. A whole-node background
  networking switch is not yet implemented, so automatic reconnect cannot be
  promised while an idle, unshared Android node is backgrounded.
