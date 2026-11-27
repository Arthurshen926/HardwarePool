# Android / Windows daily audio experience — 2026-11-06

Status: Software Gate, two short physical duplex cycles and bounded speech/level
acceptance passed. The user confirmed target memory and guidance readability on r8c.
Human observations are distinguished from software counters below.
The final r8c display-precision correction is built and running on Windows;
the approved Android r8c APK is installed on TB323FU with a verified hash.

## Delivered behavior

- Both platforms expose one shared duplex audio panel. It labels microphone
  Source → Windows recording application and Windows application → Android
  speaker, and keeps each direction's application/stop controls independent.
- Pending consent, preparation/waiting for a Windows application, activity,
  stopping and retained failure records are distinguished. Read failures preserve
  last-known stop controls and do not turn unavailable readings into silence.
- Android's existing authorized PCM16 capture worker computes bounded peak
  summaries without another recorder, allocation/logging in the capture loop,
  raw-sample storage or a new permission/foreground-service declaration.
- Optional RouteStatus.audio_level carries only 0..1000 peak and a monotonic
  source sequence. The Android publisher limits updates to four per second.
  Windows checks authenticated Source/Sink, current Route/epoch and grant, rejects
  old sequences, timestamps receipt locally, and projects at most 16 fresh
  summaries through the existing snapshot. Stopped/stale data is hidden.
- Both UIs label the meter as Android source-capture peak, not proof of Windows
  application consumption. Fresh zero and missing/stale data have different text.
  Final r8c retains 0.1% precision: a nonzero 1-permille sample displays 0.1%,
  avoiding a rounded 0% being mislabeled silent. The boundary assertion passes.
- Each direction remembers only its selected public Node ID. Explicit resource
  targets take priority; an unavailable remembered target is not silently replaced.
  A restored choice does not connect or start recording. Storage failure remains
  visible and does not block a user-requested start. Browser Mock saves no targets.
- Windows input/output selection instructions name both common device labels and
  the actual controlled-lab driver name `CapyIO Speaker with Render Bridge`.
  Users select in the application's input or output list; system defaults are not
  changed. Windows detail forms are recreated when target/direction changes.

Implementation: AudioUsePanel.vue, App.vue, audio-experience.ts,
windows-audio-experience.ts, API/DTO/mock implementations; Android PcmLevelMeter,
MicrophoneSourceAdapter, AndroidAudioUseModule/native catalog JNI; protocol codec,
control-link Source validation, and Windows native_audio_route/snapshot projection.
Design and security boundaries are recorded in ADR 1515 and normative docs.

## Software checks

- `cargo xtask alpha-check`: PASS. Rust fmt/check/strict Clippy/workspace tests,
  docs/manifests/repository checks, adapter smoke, release tooling, frontend build,
  112 Node tests and Android capyioCheck all completed. Rust output reports 1127
  passing invocations and 31 ignored, including intentional child-test repetition;
  this is not a count of unique tests.
- Final shared UI Node rerun: 112 passed, 0 failed. Readiness-era ordering and
  visibility regressions remain covered. Five new daily-audio cases exercise
  per-direction persistence, storage errors, offline/explicit targets, genuine
  silence versus stale data and authenticated duplex mapping.
- Protocol audio_offer tests: 7 passed, including additive legacy omission,
  summary bounds, stopped/revoked/foreign-profile rejection and unchanged readiness.
- Android capability composition: 340 assertions passed, including PCM zero,
  full/half scale, stale timestamps, odd blocks and reset.
- Final pairingLab assembly and lint: PASS. Windows custom-protocol build: PASS.
- Browser mock: directions, input/output instructions, keyboard traversal and
  390px layout checked. Content did not exceed viewport; simulated state remained
  labeled. This is not native-device media acceptance.

Evidence: test-results/audio-daily-alpha-check.log, audio-daily-node-final.log,
audio-daily-targeted-node.log, audio-daily-protocol-tests.log,
audio-daily-android-build.log, audio-daily-android-final.log,
audio-daily-windows-final.log and audio-daily-ui-build.log.
The full software run logged existing Vite HMR-port warnings; assertions passed.

## Short physical regression

All connection, consent and Route operations use CapyIO's own authenticated
connection to the paired TB323FU. ADB is used only for verified approved package
installation/identity, not as the functional connection or audio transport.
The existing Windows driver and service were not redeployed.

Two cycles passed on r8b:

1. CapyIO starts before ordinary Windows capture/playback applications.
2. Applications start before CapyIO audio requests.

Both reached two Active Routes. Each produced 12 fresh bounded microphone summaries.
Independent stops in opposite orders and repeated stops passed. Final snapshots
had no test Routes/leases or levels left active. All sampled peaks in these two
cycles were zero: this proves fresh silent capture summaries, not successful
speech capture or human-audible playback.

The final Windows build additionally keys its resource-detail form by target and
direction (Windows-only presentation branch; the installed Android APK is unchanged).
After this addition, frontend build and all 112 Node tests passed again. The same
two short cycles were repeated on the final executable: both passed with 12 fresh
summaries each and clean independent stops/leases/levels. Final evidence is in
test-results/audio-daily-20261106/final/. An initial attempt to separate that evidence
directory misdirected the test harness's repository path; normal finally cleanup
ran, the harness path was corrected, and the complete final retry passed. This was
a test harness failure, not a product pass or a product-code fix.

Evidence: test-results/audio-daily-20261106/result.json, media-samples.jsonl,
final-snapshot.json and audio-daily-short-regression.log. Test helpers consume only
CapyIO's projected Windows endpoints; they do not start the Android hardware.
Only verified helper PIDs/path/start times are cleaned up.

A separate bounded two-minute run passed: 111 fresh summaries, peak range 0..70
permille. The ordinary Windows capture consumer reported 2,880,480 samples at its
60-second checkpoint. The user confirmed audible tablet playback and microphone
level changes while speaking. This is user-observed acceptance, not an automated
hearing/recording-quality score; no raw recording is saved. Both directions were
stopped automatically afterwards and test Routes, leases and levels were clear.
Evidence: manual-result.json, manual-samples.jsonl, manual-capture.log and cleanup.json
in the same evidence directory. The user confirmed r8c target memory and guidance
readability after reopening the audio page.

## Artifacts and installation

Final Android: target/audio-daily-20261106/CapyIO-pairinglab-audio-daily-r8b.apk

- SHA-256: 22F414C365236B8C3A6461B6224CDE21A9326A67F1C5C257CFA7337B0D9543E6.
- Package dev.capyio.android.pairinglab, 0.5.24-alpha.1-pairing-lab (36).
- Debug certificate SHA-256:
  29307555e525e46a29150bb85d0b73e3fde7270865b215d07b5a95805cc41007 (matches r7).
- User approved this exact final file; verified TB323FU installation returned
  Success, preserving data/pairing/permissions. User reopened it for regression.
- The earlier r8 artifact was superseded before installation after checking the
  lab driver device name. It was not installed.

Final Windows executable archive:
target/audio-daily-20261106/CapyIO-windows-audio-daily-r8b-final.exe.
SHA-256: 7D1CCE349478A73BD20DA982F9F437C6D4D0743B829EBA76486467AFF533F840.
The live application uses target/debug with existing workers and service setup;
the archived EXE is not a complete installer. The earlier r8b EXE remains an
intermediate artifact and is superseded by this final file.

### r8c display-precision follow-up

On 2026-11-13 (Asia/Shanghai), the Windows r8c executable hash matched the
archived build. A fresh launch returned the expected Node revision, zero active
audio Routes, and zero levels. All five `scripts/audio_daily.test.mjs` tests
passed again. The Android r8c APK hash matched the candidate below. The last
wireless debugging endpoint timed out and ADB listed no devices. The user then
provided a reachable endpoint and approved installation. ADB reported `Success`
after `install -r`, and the installed base APK matched the approved SHA-256.
The first CapyIO control connection after installation was refused while the
Android app process was absent. After opening r8c and revisiting the audio page,
the user confirmed that both targets were retained, audio stayed stopped, and
the Windows input and output instructions were clear. The paired connection then
authenticated and synchronized the resource catalog. The Android peer reported
r8c online, with zero active audio routes and zero live levels in the snapshot.
Evidence is in `test-results/audio-daily-20261106/r8c-paired-closeout.json` and
`test-results/audio-daily-20261106/r8c-windows-smoke-20261113.json`.

- Windows current artifact: target/audio-daily-20261106/CapyIO-windows-audio-daily-r8c.exe.
  SHA-256 5FB1469FBE701E3DDC3F9619A094BE2282349818BAD851C090C33A0F0FCDE75C.
  Running identity verified as audio-daily-r8c, with 0 active audio Routes and
  0 levels. Initial local API reads timed out during startup; subsequent strict
  reads confirmed identity and state. No cause beyond startup timing is established.
  Evidence: r8c-windows-smoke.json and audio-daily-windows-r8c.log.
- Android candidate: target/audio-daily-20261106/CapyIO-pairinglab-audio-daily-r8c.apk.
  SHA-256 B99085F979BB8F967B9F1987C987ED6A35CC899DE674751528BDFD6EF659A42D.
  Same package/signature; build, lint and all 112 Node tests passed after the
  precision fix. The verified build is installed with user approval. Installation
  evidence is in `test-results/audio-daily-20261106/r8c-android-install-20261113.log`.
- r8c changes presentation precision only, not the native audio/data path.
  r8b physical observations above retain their own artifact scope and are not
  silently relabeled as an r8c Android device run.

## Scope limits

Long endurance and Windows sleep/wake remain paused/pending at the user's request.
The fixed trusted-lab media endpoint policy and lack of general application-layer
audio encryption are unchanged. These results do not claim multi-peer acceptance,
new-machine driver installation or public-release readiness. No driver deployment,
permission change, production signing, commit, push or publication was performed.
