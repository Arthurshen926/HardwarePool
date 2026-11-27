# ADR 1606 — Edge Flow, clipboard and Android native input

Status: Accepted

Date: 2026-11-25

## Decision

The interactive Windows Node owns the hooks and cursor confinement. A personal workstation operation binds separate keyboard and pointer Routes to the same paired peer. Each uses an exact CDP1 OrderedReliable binding and an exclusive local Port lease. The master waits for both channels. DeskLayout maps the shared edge in each direction at the respective screen DPIs. Corner resistance uses physical pixels. The lock chord returns control to the originating screen. Each Sink tracks accepted transitions and releases held input on reset and shutdown. Windows injection is subject to UIPI. [Microsoft SendInput](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-sendinput)

A clipboard item has up to three alternative representations. A separately authorized byte Route offers a SHA-256 content ID and a bounded size. The receiver can skip matching content before transfer. It verifies the completed item before handing it to the platform. Encoded clipboard items have a 16 MiB limit. Expanded BGRA surfaces have a separate 64 MiB pixel limit to support compressed 4K screenshots. A keyboard paste can wait for the matching clipboard write receipt while the capture thread continues handling the release hotkey. The active KVM pair can negotiate both byte lanes while the toggle is off. Each endpoint checks its per-peer toggle before reading, requesting a body or applying data, so the setting can take effect within the current session. With the 2026-11-26 clipboard revision, an explicit per-peer clipboard setting, personal trust and a finite byte Route grant and lease govern access. Users may connect and stop the two byte Routes separately from keyboard and pointer. A manual send snapshots the platform clipboard on the requesting device. Android users enable the peer again when upgrading from the earlier helper-dependent preference. Focus and paste remain additional triggers during KVM.

The optional Android shell helper resolves the installed application UID and enforces kernel peer credentials. The application checks the shell UID and a fresh challenge on each abstract Unix socket. Each socket carries one lane with a closed event vocabulary. A timeout or end of stream triggers neutral release. The helper probes InputManager before listening. Its entry point is dev.capyio.android.input.CapyInputAgent in the installed APK and it runs under the user's existing debugging shell. When the user enables Edge Flow, a proven USB data path can select the installed APK through the existing ADB server. The launcher compares the selected serial's transport ID on the same connection before starting the packaged entry point. A successful local probe publishes the input Sinks. Android clipboard access belongs to the application. PNG items use a read-only URI grant on a private provider. Android's focus rules apply to clipboard reads. [Android clipboard API](https://developer.android.com/reference/android/content/ClipboardManager)

Touchpad preferences belong to the Android Source. Both interfaces edit its revisioned settings. A gesture snapshots its configuration on first contact. Scaling happens before the five-contact snapshots enter the existing encrypted Route. The signed-in DesktopHost opens the existing broker lease. Windows gesture settings determine the final interpretation of admitted contacts.

## Dependencies and alternatives

The adapter uses the locked png 0.17.16 encoder/decoder and sha2 0.10.9, both licensed MIT OR Apache-2.0 and maintained upstream. Portable PNG conversion supports bounded decoding and pixel round-trip tests on both platforms. WIC would require a second conversion implementation. The Android client uses the locked libc 0.2.189 bindings, licensed MIT OR Apache-2.0, for kernel UID credentials. An IP loopback connection cannot supply those credentials. CDP1 supplies encryption, key rotation, reliable delivery and session fencing.

## Acceptance

Software tests cover geometry, byte contracts, duplicate suppression, rejected input, gesture transforms and watchdog cleanup. Visible system cursors, vendor shell input support, five-finger Shell gestures and cleanup under physical link loss require device evidence.
