# ADR 1514: Read-only device readiness and running-build identity

Status: Accepted for the Android / Windows readiness slice.

The user requested one place to identify running versions, inspect permissions
and components, distinguish connection from media, and find recovery actions.

Extend existing local `get_diagnostics` with optional `readiness` v1: bounded,
closed build identities and semantic checks, without credentials, raw handles,
arbitrary paths or repair commands. The desktop shell adds UI identity separately
from Node Host identity. An old/unavailable Host stays unknown/blocked; do not
invent its identity. Older clients may ignore the optional field.

Project NodeDescriptor.runtime_version into UI nodes and advertise a public build
revision there. Peer wire schema is unchanged. Authenticated peer catalog versions
are self-reported metadata, not binary attestation.

Windows reads broker status, bounded SetupAPI present-device inventory with exact
hardware IDs and health, and fixed helper-file presence. Enumeration/access failure
is unknown rather than absent. Presence does not prove APO/camera registration,
application access, resource consent or media; unchecked conditions stay unknown.
Android reads the actual package/build/process, service binding and microphone,
camera and notification grants. No permission/foreground-service declaration changes.

The shared page uses CapyIOApi read methods, preserves independent partial results,
and refreshes while visible. Pairing, authenticated/catalog connection, resource
consent/preparation and adapter-reported activity are distinct. Simulated state
cannot pass real readiness. Recovery navigates to existing connection/resource
flows. Refresh does not reconnect, start hardware, grant permissions or repair
drivers. The sole added Android action opens the current package's application
details through a fixed intent, without granting access or accepting a target.

No production dependency is added. Existing windows-sys enables its SetupAPI
feature. No local Node API operation is added; command allowlist and the separate
media/control boundary remain unchanged.

Validation covers closed DTO bounds, old/unavailable hosts, process identities,
partial reads, late responses/unmount, mock exclusion, media failure recovery,
Windows identity/health fixtures and narrow/keyboard navigation. Physical acceptance
and package installation are recorded separately.
