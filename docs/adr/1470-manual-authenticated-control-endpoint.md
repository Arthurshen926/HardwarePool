# ADR 1470: Manual authenticated control endpoint fallback

## Status

Accepted for the integrated alpha.

## Context

IPv4 multicast discovery is not carried by many overlay VPNs, guest networks or
AP-isolation configurations. A paired device must remain reachable without
turning a typed IP address into authority.

## Decision

The Windows Settings page may accept an exact Node UUID, numeric IP address and
control port. The backend resolves credentials and the pinned peer leaf only
from the existing active paired directory, then runs the identical mTLS Node
binding, catalog admission and heartbeat path used by discovered candidates.
Unpaired, revoked, nil, multicast and unspecified targets fail closed.

Android publishes its current ephemeral control listen port in the shared
control-plane status after pairing. The port is routing metadata, not a secret.

## Consequences

- One manual IP/port entry works on networks where multicast is unavailable.
- The fallback does not bypass pairing, certificate pinning or Session binding.
- Port persistence and endpoint migration remain UI/user concerns in this alpha;
  a future rendezvous mechanism may remove the need to type the ephemeral port.

