# ADR 1603 — Zero-UAC broker, owner preemption and spatial presets

Status: Accepted

## Decision

An administrator can delegate the local Input and Monitor v2 pipe separately to one Windows account. DesktopHost verifies the SCM process before sending any binding. The broker uses a local-only exclusive pipe, verifies the effective client token and interactive session, and retains every protected device handle. A connection carries only closed, size-limited operations. Each lease has a random identifier, a checked owner fence, a bounded lifetime and connection ownership. A failed driver cleanup fences the resource until quiescence. The interactive desktop applies display positions. SudoVDA 0.2.1 changes its preferred mode by removing and recreating the owned target.

A pinned, locally trusted personal peer can obtain finite renewable grants for published resources under local policy. Automatic intents need explicit restore opt-in and an eligible resource at both endpoints. Camera and microphone require a current manual action. The exclusive Port owner arbitrates a takeover using its current fence, a prepared replacement Route and a replayable operation ID. It invalidates the previous data epoch before draining workers and committing the new claim. Adapter readiness determines when the replacement becomes active. Cleanup failure cannot reinstate an old grant.

Workstation presets contain stable PortRefs and profiles. A revisioned rooted tree in 96-DPI units supplies both interactive display placement and the overlapping normalized crossing intervals for KVM. A disconnected surface retains its desired placement. Each preset reports per-intent outcomes. A displaced workstation requires fresh explicit intent before reclaim.

## Operational limits

The broker bounds each control frame to 4 KiB. One input connection owns one touchpad lease and a monitor connection can own up to eight independent targets. The lease watchdog interval is eight seconds. A new VHF file must acknowledge neutral before admitting input. Device restart reconciliation uses eight stable reserved monitor GUIDs. Only a confirmed cleanup allows reuse of a target. The Windows power callback advances a generation that forces established peer workers to release and reauthenticate after a suspend or resume. [Power transition notifications](https://learn.microsoft.com/en-us/windows/win32/api/powerbase/nf-powerbase-powerregistersuspendresumenotification)

The initial geometry contract places the local anchor at the Windows desktop origin, resolves a remote display surface by its sink Capability ID, and uses 60 Hz for an omitted refresh rate. Display layout and KVM use the same oriented placements and offsets. Mixed DPI layouts must admit both a non-overlapping DIP arrangement and a non-overlapping physical arrangement. A manual preset switch can release and acquire separate Routes on several Nodes. Each result reports the admission or cleanup outcome for its own Route.

## Dependencies and verification

The service reuses the workspace input contract, Windows VHF and Windows display crates under the repository license and maintenance policy. Keeping the driver wire codecs in their existing crates avoids duplicating their ABI in the service. No new external package is required. Test state transitions and geometry with fixtures. Validate Session 0 cleanup, ordinary-user console display application and absence of elevation prompts in an isolated configured Windows installation.

[Windows pipe access rights](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights) · [Client token identification](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-impersonatenamedpipeclient) · [Interactive display configuration](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setdisplayconfig)
