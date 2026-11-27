# ADR 1610. Android accessibility KVM and Windows installation directory ACLs

Status: Accepted  
Date: 2026-11-26

## Context

A PC acting as a Bluetooth keyboard or mouse would require a second, proximity-bound association. It cannot follow an existing Tailscale/LAN Route through roaming or a switch between personal PCs. Windows exposes Classic HID through its driver stack. We found no public user-mode Classic HID peripheral API on bthport.sys. BLE HOGP requires the standard HID service UUID 0x1812. GattServiceProvider.CreateAsync applies Windows service restrictions. Microsoft's published restricted list does not include 0x1812, and the local non-advertising probe returned RadioNotAvailable. A blanket Windows 11 policy refusal for this UUID is unverified. We reject Bluetooth for this architecture independently of that result. [Windows GATT server](https://learn.microsoft.com/en-us/windows/apps/develop/devices-sensors/gatt-server) · [Bluetooth driver stack](https://learn.microsoft.com/en-us/windows-hardware/drivers/bluetooth/using-the-bluetooth-driver-stack)

The Android 16 lab previously recorded an SELinux denial from untrusted_app to the shell helper. An enabled accessibility service can perform gestures and editor operations within the installed application's own UID. On Chinese Windows 11 the installation root includes application package group SIDs and CREATOR OWNER. A rule's identity may already be a SID and account name resolution is unnecessary.

## Decision

On API 33 and later the Android Hub links to the system accessibility settings. Once enabled, CapyAccessibilityKvmService binds an abstract Unix socket at `@dev.capyio.android.accessibility.input.<uid>`. Each end checks the kernel peer UID. The client checks a fresh challenge. Lane zero is a short probe. Each input lane has one owner and a 750 ms read watchdog. The existing optional shell endpoint `dev.capyio.android.input.v1` requires UID 2000 on the server side and the installed UID on the client side. Paired personal Route grants and leases remain necessary. The service needs no network listener or access to window contents.

A non-touchable TYPE_ACCESSIBILITY_OVERLAY marks the pointer. Click, continued drag and wheel use dispatchGesture. Back, Home and Recents use performGlobalAction. The API 33 accessibility InputMethod shares the focused editor with the user's current IME. Printable characters, editing actions and key events use its AccessibilityInputConnection. Editor availability governs typing. Loss of focus, lane ownership or service binding clears held input as applicable. [Android accessibility service](https://developer.android.com/reference/android/accessibilityservice/AccessibilityService) · [Editor connection](https://developer.android.com/reference/android/accessibilityservice/InputMethod.AccessibilityInputConnection)

AssertProtectedRoot reads the DACL with GetAccessRules(true, true, SecurityIdentifier). It checks allow ACEs against SYSTEM, built-in Administrators, CREATOR OWNER and TrustedInstaller by SID. For all other trustees it rejects write data, attributes, delete, delete-child, permission and ownership changes, plus GENERIC_WRITE or GENERIC_ALL (0x50000000). Read/execute access and inherit-only generic read/execute for Users, ALL APPLICATION PACKAGES and ALL RESTRICTED APPLICATION PACKAGES remain valid. Modify includes read bits, so the decision uses its individual mutation rights.

## Verification

Exercise genuine NTFS descriptors in Windows PowerShell 5.1 and PowerShell 7. Device acceptance requires a bound service, live catalog and Route evidence, a visible cursor and verified text in a focused editor. Record the observed API level and OEM behavior. A successful APK build establishes compilation only.
