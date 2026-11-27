# ADR 1515: Daily bidirectional audio controls and capture-level summaries

Status: Accepted for this user-requested Android / Windows audio slice.

Use the existing audio API on both platforms. Windows maps it to authenticated
remote capabilities and the existing Route commands, not a new media owner.
The shared panel labels sound direction, keeps two independent stop controls,
explains application device selection and stores only last-selected public Node
IDs per direction in local application storage. Explicit resource selection wins;
an unavailable remembered target is not silently replaced. Remembering a target
does not connect, authorize or start hardware. Storage errors do not block use.

Android computes PCM16 peak summaries on its already-authorized capture worker.
The computation is bounded by the existing fixed work buffer, does not allocate,
log, block or retain samples, and publishes one coherent scalar snapshot. Zero
means a fresh silent sample; missing/stale observations do not mean silence.

Optional RouteStatus.audio_level (tag 6) carries peak_permille (0..1000) and a
nonzero source-local monotonically increasing sequence. This is low-rate status
metadata, never PCM. The sender is the authenticated Route Source; the receiver
is the Sink. Sending requires a current finite grant and matching audio Route.
Android publishes at most four summaries per second per Route; it does not resend
a previously sampled sequence. Windows checks its current Route/epoch, authorization,
peer direction and monotonic sequence, then timestamps receipt locally. UI snapshot
exposes at most 16 summaries, with a two-second freshness limit and removal on stop.
No dependency on synchronized clocks between devices is introduced.

This additive optional v1 field does not change Route readiness/state. Older peers
ignore it or provide no meter. A displayed source capture level does not prove
packet delivery or Windows application consumption. UI refresh does not start
recording, change system defaults, grant permissions or create another consumer.
Raw audio and codecs remain on the existing adapter media plane. No new native
Node API command, production dependency, permission declaration or driver change.

Validation includes PCM silence/full-scale/half-scale/reset/staleness, bounded
protocol summaries and legacy omission, target persistence and offline behavior,
direction mapping, stale UI responses and a short product-connected duplex run.
Long endurance and sleep/wake acceptance are explicitly excluded from this slice.
