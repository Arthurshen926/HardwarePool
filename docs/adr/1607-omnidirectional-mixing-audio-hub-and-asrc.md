# ADR 1607 — Omnidirectional mixing audio hub and ASRC

Status: Accepted

Date: 2026-11-25

## Decision

A speaker can publish an AudioMixerSink with eight independently leased inputs. The physical Windows playback device or Android AudioTrack has one render owner. Each Route gets a fresh PCM ring, clock estimator, fractional phase, post-fader meters and atomic gain and mute controls. Closing one Route retires only that input. The existing Windows virtual microphone retains its exclusive application-facing capture ring.

The mixer accepts 48 kHz stereo floats. Platform workers convert S16LE and duplicate mono samples at ingress. Each single-producer ring has 8,192 stamped sample frames. A render quantum advances each source by its estimated rate relative to playout plus bounded fill feedback. The combined correction is limited to ±500 ppm. Fractional interpolation uses an eight-tap Hann-windowed sinc with 256 phases. Integer-phase reads preserve PCM values. Missing samples decay from the last value. The limiter preserves unity below 0.8 full scale and approaches full scale smoothly above it. Render takes borrowed output storage and performs no allocation, locking, platform calls or I/O. Adapter workers handle OS writes and authenticated transport separately.

The logged-in Windows Node opens WASAPI for physical microphone capture, physical playback and explicit process-tree capture. Session enumeration supplies active render PIDs. Include and exclude both apply to the selected PID and its children. The existing virtual speaker continues through the broker-owned APO ring. Microphone capture requires an explicit start and does not participate in reconnect restoration. [Windows application loopback](https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/)

An explicit virtual speaker start can acquire current-user default output ownership. The host identifies the active render endpoint by its CapyIO PnP hardware ID and records console, multimedia and communications endpoint IDs before changing any role. While the virtual endpoint is default, physical playback prefers the saved multimedia device if it remains active. Stop, disconnect and ordinary teardown release ownership. The next singleton host start retries an interrupted restore. Restore reapplies each exact pre-Route endpoint ID, including if a different device was selected while the Route was active. A failed restore leaves its journal for retry. The Windows adapter isolates the undocumented IPolicyConfig ABI behind EndpointPolicy. Automated restore tests use a mock.

Android promotes the microphone foreground service before opening AudioRecord. The worker checks both initialization and recording state, reads the privacy-sensitive attribute on API 30+, and checks the active recording configuration for platform silencing. Twelve 10-ms blocks of digital zero trigger one clean reopen per explicit start. Each attempt has a 350-ms warmup deadline. A second quiet recording can carry genuine silence. Policy silencing produces a distinct diagnostic. The service reports the cumulative reopen count. [Android sharing audio input](https://developer.android.com/media/platform/sharing-audio-input)

## Transport and codec

Reciprocal authenticated offers may negotiate adaptive Opus as a CDP1 payload representation of the decoded PCM contract. Both ends must support the required encoder or decoder at the selected channel count. The absent capability selects the existing PCM framing. USB and clean LAN carry 10-ms PCM. A Tailscale path, elevated LAN RTT or a recent loss indication can select 20-ms Opus. A short redundant previous access unit provides single-datagram loss recovery. An encoder failure selects PCM immediately. Repeated decoder failures request PCM for the remainder of the epoch. Meters and the sample timeline continue across switches. Software tests inject a deterministic block codec. Windows uses installed synchronous Media Foundation transforms. Android uses the platform MediaCodec through its NDK API. Availability is directional and device-specific. [Microsoft audio subtype identifiers](https://learn.microsoft.com/en-us/windows/win32/medfound/audio-subtype-guids) · [Android codec configuration](https://developer.android.com/reference/android/media/MediaCodec)

## Dependencies and alternatives

The Windows adapter builds its SDK-only C++ bindings with the existing locked cc 1.4.3 build dependency, maintained by rust-lang/cc-rs under MIT OR Apache-2.0. Existing workspace serde and serde_json encode the local recovery journal. The Android adapter links the system mediandk library. No codec source or binary is redistributed. A bundled encoder would improve Windows send-side availability and would require a separate third-party import decision.

## Acceptance

Deterministic coverage includes Route isolation, allocation counting, independently skewed clocks, PCM/encoded switching, redundant access-unit recovery, startup silence and partial role restoration. Android publishes the microphone Source. Capturing media played by other Android apps needs MediaProjection consent and a mediaProjection foreground service, outside the unchanged manifest. [Android playback capture](https://developer.android.com/media/platform/av-capture) · [Foreground service types](https://developer.android.com/develop/background-work/services/fgs/service-types#media-projection)

Physical capture, audio-driver behavior, Android vendor codec latency and multi-device listening require device evidence. Measurements and remaining limits belong in the M3 verification report.
