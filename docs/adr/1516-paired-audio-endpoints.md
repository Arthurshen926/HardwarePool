# ADR 1516 — Negotiate audio endpoints on paired connections

Status: Accepted for Android and Windows audio.

Replace ADR 1501's desktop lab address allowlist for audio with an address
policy shared by Android and Windows. Each endpoint takes the local and peer IP
from the live authenticated TCP socket. Both must be RFC 1918 or RFC 6598 IPv4
unicast addresses on a trusted network. Audio still uses plaintext UDP. This
change grants no public-network, IPv6, relay, or camera transport support.

Keep the existing reciprocal offers and exact Session, Route, stream, epoch,
direction, format, grant and lease checks. Offers advertise OS-assigned UDP
ports and have no IP field. Android hands its bound socket to the worker.
Windows keeps its socket reserved through negotiation and releases it immediately
before the installed service binds that exact address and port. If another
process wins the bind race, fail the Route and release its leases. The user can
start again to negotiate new ports. Keep offers immutable within an epoch.

When a control connection closes, stop its workers and release its Routes.
A newly authenticated connection supplies its own addresses. Restarting audio
requires an explicit start and fresh negotiation.
