# ADR 1605 — Office virtual display, idle suppression and independent cursor

Status: Accepted

## Decision

Each Windows extended display publishes a separate Source for its intended peer's display Sink. A trusted Windows or Android receiver advertises exact native modes, refresh, scale and hardware decoder capabilities. A Route selects a mutually supported mode. At the selected size and rate, prefer shared 4:4:4 support. Prefer HEVC over AVC within the same chroma capability. An explicit Mirror request scopes capture to the selected desktop. An Extend failure must reach the user before capture of an existing desktop can begin.

DesktopHost owns interactive topology and the data workers. The SID-bound broker owns the SudoVDA lease and device watchdog. An Android quarter turn requests the transposed mode over the authenticated Session. The parties must agree on the current Route, owner fence and epoch. Quiesce the old workers, recreate the owned target, verify its CCD path and commit fresh stream keys and decoder configuration before presenting the new epoch. A failed change stops delivery and enters cleanup. A receiver clears the previous surface and cursor. Cleanup failures retain the broker fence until removal succeeds.

One ordered CDP1 stream carries codec access units. Another stream uses DeadlineDatagram for cursor coordinates and shape updates. A cursor stream carries no input authority. The mode parameters of a display Route participate in the exact StreamOpen and StreamAccept comparison. An old peer discarding these parameters cannot acknowledge the selected descriptor. The display profile requires them and the M1 binding previously rejected all parameterized formats.

On a verified output the sender acquires a D3D11 texture and its DXGI damage metadata. Send an initial picture, encode on damage or moves, then request one independently decodable low-QP picture when 100 ms has elapsed since the last change. Retain one GPU desktop image for that request. Pointer updates do not postpone the deadline. Following refinement, a static desktop generates zero video submissions and video units. Session probes, delivery acknowledgements and pointer traffic have separate counters.

The receiver composites a cursor at its own refresh cadence. Preserve monochrome AND/XOR and masked-color semantics. Windows can supply a pointer already composed into the desktop image. Rendering an extra pointer in that mode would duplicate it. Independent-cursor capability requires a separable pointer or a cursor-excluding capture path. End-to-end latency, visible chroma artifacts, hardware rate control and cleanup after abrupt host loss require device measurements. [Windows Desktop Duplication](https://learn.microsoft.com/en-us/windows/win32/direct3ddxgi/desktop-dup-api)

## Platform boundaries

The SudoVDA Add ABI accepts integral Hz. Extended display selection uses an
exact receiver-advertised whole-Hz mode. The picker-scoped WGC Mirror adapter
can carry fractional rates and requires dirty-region reporting. The system
picker can also select a window and supplies item-relative texture coordinates.
This fallback uses the cursor composed by WGC. The independent shape contract
applies to extended outputs that expose a separable DXGI pointer.

Windows stores receiver DPI with the layout and uses it for DIP-to-pixel
placement. The pinned SudoVDA Add request has no DPI field. Android composites
the external MediaCodec texture and a cached integer cursor texture on demand
in a GLSurfaceView. Windows performs the corresponding composition with D3D11.
The two compositors implement monochrome AND/XOR, masked color and alpha color.

The Windows encoder checks the D3D11 processor's RGB-to-YUV conversion on
the capture adapter. An AYUV render-target shader supplies full-resolution
BT.709 chroma when fixed-function conversion is unavailable. A synthetic
key picture must declare 4:4:4 in the actual AVC or HEVC sequence parameter
set before the host offers that profile. Android releases decoded pictures
from MediaCodec output callbacks even while its network worker waits for a
video access unit. [DXGI AYUV typed views](https://learn.microsoft.com/en-us/windows/win32/api/dxgiformat/ne-dxgiformat-dxgi_format)

## Dependencies and alternatives

Display framing uses the workspace's existing RustCrypto `sha2` 0.10.9 for shape content IDs, under MIT or Apache-2.0. The lockfile already resolves this maintained implementation. CDP1 supplies record authentication independently. Sequential shape IDs would need additional coordination to deduplicate across shape changes. The Windows adapter uses the locked Windows SDK bindings. Android uses platform MediaCodec and Surface APIs. The prior CPU staging codec and standalone lab TLS channel remain unsuitable for the GPU and mesh path.
