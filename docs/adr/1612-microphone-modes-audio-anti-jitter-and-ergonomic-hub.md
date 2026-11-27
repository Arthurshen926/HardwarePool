# ADR 1612. Microphone modes, audio anti-jitter and ergonomic Hub

Status: Accepted  
Date: 2026-11-26

## Context

The virtual microphone advertised RAW and low-rate Speech modes while its ring
and Mode Effect supported only 48 kHz mono. RAW could bypass the effect and
expose silent SysVAD input. ADR 1611 kept PCM on quiet Tailscale paths and used
a three-second recovery window. On lossy links, a dropped fragment could erase
an entire PCM packet and repeated recovery could make playback oscillate.
Stationary touchpad contacts and Edge Flow also need independent liveness.

## Decision

- Remove RAW from the virtual microphone's SystemCapturePin. DEFAULT, SPEECH,
  COMMUNICATIONS and FAR_FIELD_SPEECH select 48 kHz on the pin. The capture APO
  reads the existing 48 kHz mono float ring and uses bounded linear
  interpolation for 16, 24 and 44.1 kHz engine output. Stereo output duplicates
  the mono signal. The host's opt-in `defaultInput` records and restores the
  three Windows capture roles beside the render roles.
- In Auto, Tailscale (100.64.0.0/10), measured packet pressure, or RTT above
  40 ms selects single-datagram Opus with negotiated FEC. Hi-Fi uses 256 kbps
  stereo or 128 kbps mono, with 64 kbps for legacy Opus. Healthy direct LAN
  can return to PCM after 30 seconds. `codingMode` allows Auto, Opus or PCM.
  Android SpeakerMixer queues up to 64 packets and uses 24 reassembly slots.
- Refresh held touchpad contacts every 16 ms and idle contacts every 250 ms.
  Edge Flow sends idle Alive every 200 ms and releases input after a 3000 ms
  watchdog. Live personal Routes renew their grants, Port leases and ordered
  stream authorization. Crossings preserve exact DIP overlap and proportionally
  map a non-corner push past that overlap to an eligible peer on the same edge.
- With both endpoints opted in, clipboard Routes send changes automatically.
  Windows polls GetClipboardSequenceNumber and Android listens for primary clip
  changes where Android grants clipboard access. Inbound writes are suppressed
  to avoid echoes. Android persists opted-in peers in SharedPreferences.
- Publish Camera when CAMERA permission is granted. Admit encrypted Camera
  and controller companion Phone IMU and Phone Vibration Routes for trusted
  personal peers in the applicable session. Camera capture still uses the
  existing platform lifecycle. Wave 5B owns the seven-card Desktop split and
  ergonomic DS4 handheld layout.
- Stage audio driver 21.87.0.1 (11/26/2026) with SHA-256 lab signatures, matching catalogs,
  and a manifest that pins every payload hash. A separately approved elevated
  `manage_windows_installation.ps1 -Mode Install` run owns deployment.
  `-Mode Rollback` uses the recorded prior audio driver packages. ADR 0029
  governs recovery, exact-target approval and the controlled lab exception.

## Compatibility

The Broker named-pipe, capture ring and CDP1 audio/input wire records retain
their existing layouts. Codec overrides require peer codec support. Android
clipboard access follows the platform focus and sensitive-item restrictions.
Hardware acceptance requires an installed-driver audio and input test and a
paired physical tablet run.
