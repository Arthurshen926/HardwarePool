# ADR 1518 — Bounded audio self-check

Status: Accepted for the user-requested P1 slice.

Append optional RouteStatus.audio_check metadata (minor 9). It binds an operation
UUID to the enclosing authorized audio Route/Session/epoch. The Android endpoint
can request or cancel; Windows executes and reports bounded summaries. Duplicate
requests never replay sound. Only one task per direction is admitted. Existing
Route consent and leases remain required; the check neither grants authority nor
starts a Route. Old peers ignore the field and the requester times out explicitly.

Windows uses its existing native API dependency to open only a unique CapyIO
virtual endpoint. Fixed durations, worker-owned buffers and cancellation keep
WebView lifetime out of resource ownership. Check results describe sample delivery
and signal separately; third-party application capture and human audibility are
never inferred. No PCM is retained, no global default device is changed, and no
new production dependency or Android permission is introduced.
