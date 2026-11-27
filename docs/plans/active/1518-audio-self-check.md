# Audio self-check and application handoff

User-requested P1: bounded speaker test and staged Android-to-Windows microphone
check in the shared audio panel, followed by short physical regression.

Use an existing authorized Starting/Active audio Route. Do not auto-start another
direction or replace the selected peer. Windows owns a finite native endpoint
consumer (3-second quiet pulsed tone or 5-second input sample counter, no saved
PCM). Explicit cancel, Route stop, authority expiry and disconnect cancel checks.
Android can request the same check over authenticated, bound control metadata.
Only fixed check operations and summaries cross control; no audio payload does.

Separate source capture, Windows ring ingress, virtual-input sample delivery,
nonzero signal and unverified third-party app selection. Silence is not failure
of sample delivery and successful local delivery is not proof of audible sound.
Keep missing/old-peer results unknown with a finite response timeout.

Test protocol bounds and ownership, finite cancellation and stale-result handling,
UI accessibility/narrow layout, real virtual endpoint short checks and user sound
confirmation. No long soak, sleep/wake, camera, permissions or driver changes.
An updated APK requires approval of its concrete artifact before installation.
