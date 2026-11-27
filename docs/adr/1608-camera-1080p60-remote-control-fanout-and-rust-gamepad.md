# ADR 1608 — Remote camera controls, broadcast NV12 ingress and Rust gamepad projection

Status: Accepted

Date: 2026-11-25

## Decision

One Android camera Route owns its encoder, GL window and stream epoch. The paired Windows Sink offers HEVC only when its platform decoder can be instantiated. Android selects a hardware surface encoder with a matching regular Camera2 capture mode. AVC remains the baseline. The ordered encrypted media stream carries codec configuration and access units. Rotation, mirroring and letterboxing occur before encoding. Lens selection reconfigures capture against the same compositor input. An unsupported mode or lens command returns an unavailable response.

The camera Source publishes a sibling typed Control Port. Commands bind an authenticated peer, video Route, epoch, Control Port and individual request ID. The Android service applies commands only during the finite Source grant and lease. A client can query the current zoom bound. Limits, lens selection and torch availability are device properties.

The Windows broker reserves one v2 file mapping for the producer. Four generation-stamped slots carry complete limited-range BT.709 NV12 frames up to 1920 × 1080. Each MF activation has a local publication cursor, negotiated output type and presentation clock. Overwrite is permitted. Readers can skip publications while a slower application processes its previous frame.

A Windows controller projection consumes complete gamepad state from Android. A second, explicitly admitted measurement Route delivers timestamped acceleration and angular velocity for DS4 and DSU. Only the live paired controller may consume this motion. Deadline datagrams carry input in both profiles. An independently authorized reverse haptics Route carries two amplitudes or explicit stop and acknowledges actuator execution. A single Android vibrator combines the bands using the existing device policy.

The Windows ViGEm client owns a bus handle and target serial, negotiates the bus version and submits neutral state before use and on teardown. DS4 extended and compact reports share the upstream submit IOCTL. The extended request size identifies the report. Overlapped motor notifications use the respective XUSB and DS4 registration control codes. DSU v1001 remains available on loopback.

## Platform boundaries

OLED blackout keeps capture in the existing camera foreground service, minimizes window brightness and hides the controls. The Android manifest has no WAKE_LOCK permission. Explicit CPU wake-lock acquisition requires a separately approved manifest change. Physical screen-lock continuity depends on device power policy and requires a device run. [Android wake-lock requirements](https://developer.android.com/develop/background-work/background-tasks/awake/wakelock/set)

The checked-in VHF miniport and broker ABI expose a precision touchpad. A gamepad collection requires a compatible HID source, a reviewed report descriptor and a versioned broker operation. The touchpad interface cannot accept gamepad reports. This decision reserves that boundary. Installed-device acceptance for either driver belongs to a separately approved lab run. [Microsoft VHF source-driver architecture](https://learn.microsoft.com/en-us/windows-hardware/drivers/hid/virtual-hid-framework--vhf-)

## Dependencies and alternatives

Input report layouts follow ViGEmClient revision b66d02d57e32cc8595369c53418b843e958649b4. The archived MIT project supplies ABI documentation. CapyIO does not import a client library or vendor its source. The OS codecs and existing locked Rust Windows bindings supply the platform APIs. A managed client sidecar would add an extra process and runtime. Independent reader cursors avoid a blocking fan-out queue for each consumer. [ViGEm bus declarations](https://github.com/nefarius/ViGEmClient/blob/b66d02d57e32cc8595369c53418b843e958649b4/include/ViGEm/km/BusShared.h)

## Acceptance evidence

The M4 report records host-local shared memory, projection ABI and control tests separately from physical capture, sustained frame rate, Windows application interoperability and actuator measurements. A successful build alone cannot establish those device properties.
