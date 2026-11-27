# CapyIO Windows Camera Share

This crate owns the Windows-only decoded-frame shared-memory ABI between a
background camera producer and the Media Foundation consumer DLL. It has no COM
class factory, virtual-camera registration, codec, network or Android API.

The broker creates `Global\\CapyIO.CameraIngress.v2` with a 256-byte header
and four slots. Each slot holds 64 bytes of metadata and up to 3,110,400 bytes
of limited-range BT.709 NV12. The total size is 12,442,112 bytes. One producer
claims a generation. Readers map it read-only and keep their own last sequence.
An overwritten slot or generation change discards a partial copy and the next
read acquires the newest committed publication.

The optional `test-support` feature exposes only bounded `Local\\...test...`
names for cross-crate process tests. It cannot redirect production APIs to an
arbitrary global object.
