# ADR 1613. Speaker reassembly budget, pipelined touchpad ACK and mode handoff

Status: Accepted  
Date: 2026-11-26

## Context

Wave 5C found four live gaps on the paired Windows and Android path.
SpeakerMixer requested 24 reassembly slots from a constructor capped at eight.
Stationary touchpad refresh paid a synchronous round trip after every 16 ms
wait and reached only about 23 Hz. Android controller mode changes could send
a new Draft ahead of the old terminal status or reach a mode without a stored
capability grant. After an APK upgrade the accessibility setting could remain
enabled while Android left the service unbound.

## Decision

- NativeLanPacketReassembler accepts 1 through 24 in-flight packets. Each
  SpeakerMixer input uses 24 slots, with at most 8192 bytes of payload per
  partial packet, or 192 KiB of partial payload per input. Completed packet
  storage is separately bounded. Tests cover both constructor limits and actual
  mixer input preparation.
- The Android secure touchpad sender may have at most eight unacknowledged
  motion records. It polls for and validates ready ACKs in order before sending,
  waits for an ACK before sending into a full window, and synchronizes on the
  first motion ACK before activating a Starting Route. The receiver publishes
  the ACK after applying motion without waiting for transport confirmation.
  An orderly cancel/close drains outstanding ACKs while Route admission still
  holds. Revocation and transport failure continue to cancel immediately.
  Held contacts follow monotonic 16 ms deadlines, compensating for producer
  work and avoiding catch-up bursts after stalls. Idle refresh stays 250 ms.
  At Tailscale RTTs of 20–80 ms, motion need not wait for an RTT each tick.
- Android sends Stopped, Failed, Offline and Denied Route statuses before
  other pending Route statuses on the same authenticated control link, regardless
  of Route UUID. Windows releases an existing same-peer handoff before reserving
  the new projection. Personal trust or a saved permission admits DS4, Xbox 360
  and DSU requests. During a synchronous companion-route exchange, the bounded
  control inbox retains controller statuses for their coordinator. Other peers
  still require capability consent.
- Android reports accessibility as ready when enabled and bound with a started
  endpoint, unbound when enabled without that endpoint, and disabled when the
  setting is off. The Hub refreshes when the service changes and on return from
  settings. Older hosts can supply the boolean readiness API.

## Compatibility and verification

The wire record layouts, Route and Port lease authority, and manifest permissions
and foreground-service types retain their existing contracts. ACKs retain
their existing motion sequence. Unit tests cover the bounded window, sequence
validation, close draining, tick pacing, publication order, controller handoff
and Hub states. Paired-device acceptance measures applied touchpad refresh,
live controller transitions, speaker transport and service readiness.


## Proposed follow-up for Opus FEC

Wave 5D observed Auto selecting stereo Hi-Fi Opus at 256 kbps. ADR 1612
also calls for negotiated FEC. The current Windows Media Foundation codec
setup and libopus fallback configure bitrate but expose no FEC negotiation
or recovery result for this Route. A separate ADR should define the supported
encoder/decoder settings, compatibility with a peer lacking FEC, and a bounded
packet-loss test that distinguishes FEC recovery from ordinary concealment.
