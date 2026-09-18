# Integrated alpha packaging report

The Windows desktop now defaults to an NSIS bundle. The verified local command
`pnpm --filter @capyio/desktop tauri build --bundles nsis` produced
`target/release/bundle/nsis/CapyIO_0.1.0_x64-setup.exe` and the standalone
`target/release/capyio-desktop.exe`.

SHA-256 evidence for this build:

- desktop executable: `5BB300D67E38488E0A9475558F126D0D0630624350FE9CBBAB833B60E24B1677`
- NSIS installer: `40996724453E06A4F2A2B2A497E698A99F9CFEDB99C973A354BD82D7F1512D75`
- debug APK: `B03079214AB459DC2F63035FAF7C33B834DF41BD066C00B3C98FB21911029980`

The Android `capyioCheck` build produced
`platform/android/app/build/outputs/apk/debug/app-debug.apk`. This APK is signed
with the Android debug identity and is installable for alpha testing; it is not
a production-signed release. No production signing key, Windows Authenticode
certificate, update feed or rollback service is configured. Therefore Windows
SmartScreen warnings and manual Android sideload confirmation remain expected.

Upgrade evidence currently covers `adb install -r` preserving the app-private
Node identity and previously granted runtime permissions on TB323FU / Android
16. Windows installer upgrade/uninstall, failed-update recovery and signed update
provenance remain release gates rather than inferred passes.
