# CapyIO integration completion matrix

Status values: **Done** means implemented and automatically verified in the
current integrated branch; **Partial** means a real bounded slice exists but the
ordinary-user end-to-end flow is incomplete; **Open** means no usable product
path exists yet.

| Original objective | Status | Current evidence | Remaining acceptance gate |
| --- | --- | --- | --- |
| One Android application for microphone, speaker, camera, IMU, gamepad, haptics, touchpad and display | Done for application composition | Unified Service, shared WebView UI, capability catalog and lifecycle contract tests; unified debug APK builds | Full regression on the current physical tablet and release packaging |
| One Windows application surface | Partial | Shared Tauri UI exposes existing audio, camera, IMU, gamepad, touchpad, display and paired-control actions; a release EXE builds and passes startup smoke | Several operations still depend on lab configuration, sidecars, services or fixture catalog; signed installer is absent |
| Same UI logic on Windows and Android | Done for presentation/navigation | One Vue/TypeScript source and schema-5 snapshot; both use Local sharing, Remote resources and Settings | Platform operations and available resources still differ, as expected, and must converge as hosts mature |
| Detect and select local hardware to share | Partial | Android has a real bounded hardware catalog, local Source selection and Service/JNI inventory replacement that preserves connected Runtime state | Windows catalog remains fixture-backed; Android selection is publication intent and is not transmitted yet |
| View remote nodes and their hardware pools | Partial | Shared remote-resource UI plus bidirectional publication-filtered catalog exchange and Runtime admission tested over real loopback mTLS; Windows Desktop now owns an outbound paired-candidate dial/exchange action | Android advertisement/listener and physical application directory exchange are not running |
| One connection/pairing for all capabilities | Partial | Shared preferred-peer hint, atomic paired-directory/platform credential stores on Windows and Android, typed credentials, leaf-pinned fresh Sessions, transactional Runtime lifecycle, and a Windows outbound application owner exist | Enrollment/issuance and credential-first commit UX, Android/inbound listener, credential rotation/recovery, reconnect and per-Capability grants |
| Automatic LAN discovery | Partial | Exact announcement, bounded/rate-limited ingress, multicast host, Windows interface inventory and receive lifecycle; shared remote page expires stale entries and distinguishes local unpaired/paired/revoked metadata without claiming authentication | Node advertisement, Android listener lifecycle, multi-network preference and authenticated follow-up |
| Controller or controlled node may initiate | Partial foundation | Architecture has no global client/server role, Ports retain direction, and Windows may dial a paired candidate | Android/inbound dial/listen parity and remote-configuration grant UX |
| Multi-controller occupancy and availability | Partial | Owner-authoritative Port leases and Session-bound commands are tested | Live lease exchange, UI occupancy owner/status and conflict/recovery flows |
| Remote resource detail, statistics and feedback | Partial | Unified detail pages show Ports, Routes, leases and metrics when present | Most physical Routes do not yet feed one common live telemetry model |
| Display integrated with other features | Partial | Display panels and sender/receiver foundations are in the unified UI/build | Physical RTSP/reconnect qualification and common pairing/control integration remain open |
| Ordinary-user delivery | Open | Unified debug APK plus an unsigned directly runnable Windows release EXE and extensive contract tests exist | Signed installer/APK, first-run pairing, firewall UX, upgrades, recovery, long-duration and physical acceptance |
| Reuse of existing/open-source projects | Partial by design | Proven mechanisms are wrapped behind Adapters/process boundaries with provenance records | CapyIO does not and should not claim full upstream migrations; each retained dependency still needs release qualification |

The project is therefore an integrated multi-capability engineering alpha, not
yet a finished consumer release. Credential storage now has a typed handoff to
control TLS, and paired mTLS can agree on a fresh Session ID. The shortest
critical path is: enrollment/issuance and atomic pairing commit → application-
owned authenticated connection lifecycle → catalog
exchange → lease/Route commands → Windows real hardware catalog → physical
regression and packaging.
