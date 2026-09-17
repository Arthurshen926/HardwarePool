# ADR 1432: Bounded unauthenticated LAN discovery candidate

Status: Accepted

## Context

The shared UI needs automatic nearby-node discovery, while the current product
has no authenticated control transport. A discovery message must not be treated
as proof of Node identity, authorization, reachability or catalog ownership.

## Decision

Add a transport-free `capyio-discovery` contract with one exact 32-byte,
version-1 announcement. It contains only magic/version/reserved flags, a
non-zero proposed control port, a non-nil Node ID and a non-zero random
per-process instance nonce. It contains no IP address, name, capability list,
credential, pairing code or stable secret. The receiving platform must take the
candidate IP from the datagram source address and must authenticate the later
control connection before opening a Session or admitting a catalog.

The codec accepts exactly 32 bytes. Unknown magic, versions, flags, trailing
bytes, zero ports, nil identities and zero nonces fail closed. The nonce only
distinguishes process restarts; it is not authentication or replay protection.
This slice opens no socket, chooses no multicast group/UDP port, changes no
Android permission and performs no background work.

## Consequences

Windows and Android can later share one candidate format without placing
network behavior in Core or the UI. The platform discovery host must still add
bounded rate/retention/expiry, self-filtering and interface policy. Production
use additionally requires authenticated encrypted control transport, pairing,
replay/downgrade defense and explicit catalog/Route authorization.

Four unit tests cover exact round trip, framing/version/flags and invalid
identity/port/nonce rejection. Warnings-denied Clippy passes without adding an
external dependency.
