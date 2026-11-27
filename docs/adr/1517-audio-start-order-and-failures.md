# ADR 1517 — Audio startup order and failure recovery

Status: Accepted for this user-requested Android/Windows slice.

The Render APO may start before the service-owned render mapping exists.
A thread-pool timer retries mapping attachment while the APO is locked for
processing. Mapping opens, validation and timer teardown occur outside the audio
callback. A release/acquire publication exposes only a complete attachment.
Unlock cancels and drains the timer before releasing the mapping.

Audio failures use bounded optional metadata on authenticated RouteStatus.
Only the two owners of the matching audio Route can exchange it. The receiver
validates Session and Route binding before recording the failure. Codes remain
diagnostic identifiers; the originating endpoint supplies the human-readable
cause and recovery guidance. Peer-supplied text never becomes an executable action.
Stopping releases media and leases while retaining the failure for explicit
retry. A retry creates a fresh Route and requires the ordinary authorization.
