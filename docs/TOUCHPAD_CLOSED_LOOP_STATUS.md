# Touchpad closed-loop status — 2026-09-18

## Scope and acceptance

Current priority: either device initiates, the tablet controls Windows through
the unified applications, and disconnect leaves no retained native contacts.
This acceptance is **not yet passed**. Other media feature integration is not
expanded in this slice. New data encryption is deferred per the current user
direction; existing mTLS control trust is retained. Plaintext touchpad records
remain restricted to the paired ADB loopback lab, not newly exposed on a LAN.

## Implemented in this slice

- Desktop Settings exposes the actual connection action above legacy per-feature
  address preferences. It selects native paired-device metadata rather than
  requiring UUID transcription, distinguishes CapyIO from ADB ports, and shows
  actionable failure hints while retaining the technical cause.
- Manual and discovered mTLS connection work runs off the Tauri UI thread.
  Backend trust, revoked-peer rejection and exact certificate binding remain.
  Manual/automatic frontend attempts no longer race with one another.
- Android touchpad workers own separate queues and sockets. Stop closes a
  blocked socket; stale generation tokens cannot close a retry. JNI handles are
  released on the worker on failures as well as ordinary completion.
- Held contacts are refreshed every 250 ms. The Windows lab receiver bounds
  reads to two seconds with active contacts, explicitly disconnects on boundary
  EOF, and still rejects partial records. Existing native Sink cleanup remains
  authoritative; no new driver was installed.

## Executed evidence

- Shared Vue typecheck and production web build: pass.
- Node connection/discovery UI tests: 9 pass.
- Desktop Rust library: 80 pass, 10 opt-in physical tests ignored.
- Remote-touchpad crate: 77 pass, 15 opt-in physical tests ignored.
- Desktop library and touchpad all-target Clippy, warnings denied: pass.
- Android transport-generation contract, Java compilation, Lint and debug APK:
  pass. Sandbox build initially failed accessing SDK `core-lambda-stubs.jar`;
  the same offline tasks passed in the approved normal-user build context.
- Real paired Y700 control diagnostic: mTLS, bound catalog exchange and
  heartbeat passed; two currently published capabilities were received.
- Installed APK SHA-256:
  `CE216F8CEC856C122B521D19B2E09EA6AFDFEE75B28B6B76B9905C69C56D4EB4`.
- On the installed Y700 APK, the loopback fault fixture withheld ACK three times.
  No false Active state was observed; Stop returned idle and closed the peer in
  466, 448 and 507 ms (host-observed bounds, not latency benchmarks).
  A fourth session accepted a held contact, observed three complete stationary
  frames, then stopped to idle with peer closure. No Windows input was injected.
  The gate's ADB reverse mapping was removed.
- Windows UI automation can read CapyIO but input actions repeatedly fail with
  `GetCursorPos: access denied (0x80070005)`. Consequently actual new-button
  operation and physical cursor/contact cleanup are **not** marked passed.

Debug desktop executable: `target/debug/capyio-desktop.exe` (packaged web assets).
The old running release executable was not replaced. Android package:
`platform/android/app/build/outputs/apk/debug/app-debug.apk`.

## Remaining work, in order

1. Verify the rebuilt desktop connection form in the interactive Windows
   session. The command-line result proves transport, not user-interface input.
   Overlay multicast remains unavailable; selecting an overlay adapter does not
   provide automatic discovery over that overlay.
2. Add online first-pair confirmation and per-resource consent. The existing
   offline `.cpi` invitation is not the proposed two-sided confirmation UX.
   Windows must independently consent before accepting tablet-initiated input.
3. Bind actual touchpad data endpoints and a fresh Route/Session/Stream epoch
   to authorization and owner leases. Remove fixed lab identities from that new
   path; do not treat a logical Active Route or a fixture Sink as working input.
4. Drive start/stop from either node over that admitted control connection,
   open the foreground tablet surface, expose real peer/resource/occupancy state,
   and clean up on denial, expiry, restart, suspension and transport loss.
5. Perform real one-/two-/multi-finger interaction and active-contact network-loss
   checks against the Windows projection. Validate no retained contacts, buttons
   or owned receiver/mapping after stop. The installed VHF privilege boundary and
   ordinary-user broker/package flow still need product integration.

No claim of zero-configuration discovery, online pairing, resource consent,
two-ended initiation, fully wired touchpad Route or final delivery is made here.
