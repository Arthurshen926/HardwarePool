# TB323FU integrated Android regression

Device: Lenovo TB323FU, Android 16. Transport: authorized wireless ADB at the
time of the run. Package: `dev.capyio.android` 0.5.11-dev (versionCode 23).

Observed after `adb install -r`:

- the process launched and the app-private Node ID remained
  `5408cdfe-1dd6-4a40-bda5-4e07a1769f5f`;
- notification, camera and record-audio grants remained present;
- the shared WebView opened on the unified local-hardware page, not a legacy
  audio-only screen;
- the native catalog exposed seven non-simulated capabilities: microphone,
  speaker, camera, IMU, gamepad, haptics and touchpad;
- microphone, speaker, camera, IMU, gamepad and haptics each accepted a short
  Start, reported `active` without a problem code, accepted Stop and returned
  to `idle`;
- touchpad Start correctly failed closed with
  `CAPY.ANDROID.TOUCHPAD_RECEIVER_UNAVAILABLE` because no Windows receiver/Route
  was active. This is not a touchpad end-to-end pass.

No audio/video recording was retained. This run does not prove media contents,
Windows projection, display frames, first-pairing import, authenticated catalog
exchange or cross-device Route throughput.
