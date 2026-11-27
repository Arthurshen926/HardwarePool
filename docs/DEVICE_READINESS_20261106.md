# Android / Windows device readiness — 2026-11-06

Status: This readiness slice is complete. Software regression and scoped physical
UI acceptance passed. Final UI observations below were confirmed by the user;
they are not represented as automated observations.

## Scope and implementation

Unified Device Readiness is accessible from main navigation and Settings on both
platforms. It shows actual local package/build/process identity, separate Windows
UI and Node Host identities, and authenticated peer catalog runtime versions.
Remote versions are self-reported, not binary attestation.

Android checks node-service binding and current microphone/camera/notification
grants and distinguishes the pairing-lab installation. A fixed action opens only
the current package's system application-details settings. No permission or
foreground-service declaration changes were made.

Windows checks current-account broker-status access, present exact audio/VHF
hardware IDs and problem/start state, and helper-file presence. It deliberately
does not claim that file presence verifies helper versions, APO/camera registration
or a target application's access. Unchecked conditions remain unknown.

Pairing, authentication/catalog exchange, consent/preparation and adapter media
activity are separate. Failed/offline/denied Windows media keeps a resource recovery
entry. Android retains its reported failure detail. Refresh uses independent read
methods; failed reads do not hide successful checks. Old-host compatibility,
late-response ordering and navigation away from pending reads are covered.

Recovery actions open existing connection/resource flows or current-app settings.
They do not automatically start hardware, re-pair, install components or grant access.
See ADR 1514 and updated Protocol, Security Model and Testing documentation.

Primary files: desktop DeviceReadiness.vue, lib/device-readiness.ts, types/api/mock
and resource-navigation; Tauri device_readiness.rs, diagnostics.rs, node_process.rs,
desktop identity projection; Android MainActivity, AndroidCatalogModule,
AndroidUiSnapshotJson and native catalog projection.

## Software regression

- `cargo xtask alpha-check`: PASS. Includes fmt, workspace check, strict Clippy,
  workspace tests, docs/manifests/repository validation, adapter smoke, release-tool
  tests, frontend build, 107 Node tests and Android capyioCheck.
  Rust output reports 1126 passing invocations and 31 ignored (includes intentional
  child-process test repetition; this is not a unique-test count).
- Readiness-specific Node tests: 9 pass in the full run. Covers bounded/closed DTOs,
  partial failures, read-only calls, separate versions, media stages and recovery,
  stale/unmounted refreshes and direct-entry/back navigation.
- `:app:assemblePairingLab :app:lintPairingLab`: PASS for the archived r7 APK.
  Capability composition, control recovery and pairing import contracts also passed.
- Initial strict Clippy module-order finding and identity-metadata assertion were
  corrected. One earlier full run encountered Windows TCP bind error 10013 in three
  audio transport tests; standalone retry passed 14/14 applicable tests and the
  final full run passed. No firewall or network policy was changed.

Evidence: test-results/readiness-alpha-check.log, readiness-frontend-build.log,
readiness-android-build.log, readiness-android-build-final.log,
readiness-audio-transport-retry.log and readiness-windows-build.log.

## Actual host / package checks

- Windows new executable launched; native accessibility tree contains the new
  Device Readiness navigation entry. Native UI automation could read the tree but
  could not obtain click geometry/focus. The user subsequently confirmed that both
  Windows version cards display normally: PASS (manual). Browser mock navigation, connection recovery entry
  and keyboard traversal were exercised; mock state stays explicitly unverified.
- Windows existing Node API diagnostics: PASS. Actual build is
  `307d5e4-dirty-readiness-r7-20261106`, Node PID 128812 at sample time.
  Broker access, two fixed hardware identities/health and helper presence were
  observed. Projection/application access stays unknown as designed.
- Before/after diagnostic reads: 8 Routes both times, 0 active media both times.
  Evidence: test-results/readiness-windows-readonly-smoke.json.
- Android r7: exact APK hash/signature/packaged UI/native library verified;
  installed with explicit user approval on TB323FU, preserving application data.
  Evidence: test-results/readiness-android-install.log (`Success`).
- Android runtime page/package/build identity: PASS by user confirmation after
  reopening r7. Opening this app's system permission settings and returning refreshes
  normally: PASS by the user's final manual confirmation. No grant change was required.
- Renewed CapyIO authentication and peer catalog: PASS after app reopen, using the
  product's own connection to 43193. One authenticated connection and active catalog
  exchange were observed; the Android peer reports
  `0.5.24-alpha.1-pairing-lab+307d5e4-dirty-readiness-r7-20261106`.
  The earlier connection-refused result occurred before app reopen and is superseded
  by this successful retry. Evidence: test-results/readiness-peer-connect.json and
  readiness-peer-version.json. No media start was requested.

## Immutable artifacts

- target/device-readiness-20261106/CapyIO-pairinglab-readiness-r7.apk
  SHA-256 C4ABED806B4F149E1AC0272E5E4CCBE3DC5DB51FD29499C328385038AE05ABA9
  Package dev.capyio.android.pairinglab; version 0.5.24-alpha.1-pairing-lab (36).
  Debug signer SHA-256 29307555e525e46a29150bb85d0b73e3fde7270865b215d07b5a95805cc41007,
  matching r6. Not a production-signed release.
- target/device-readiness-20261106/CapyIO-windows-readiness-r7.exe
  SHA-256 253D7676515FEA8DD8F7C0F447B7B0E58D332DE9B9B3FB8203A1EBAC6582E702.
  This is an executable archive, not a standalone full installer. Live test uses
  target/debug with existing helper files and existing approved service/driver setup.

## Remaining limits

Scoped physical UI acceptance is complete based on the user confirmations above.
Do not infer successful audible
playback/recording from adapter activity or from these read-only checks.
Previously paused Windows sleep/wake and two-hour endurance tests remain pending;
this slice does not resume or relabel them. No driver/service deployment, permission
changes, commit, push or publication was performed.
