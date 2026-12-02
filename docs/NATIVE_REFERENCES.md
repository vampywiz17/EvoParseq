# EvoParseq development references

EvoParseq is an independent client for compatible Parsec and Phaze hosts.
See [interoperability and source provenance](INTEROPERABILITY.md) for the
research methods and distinction between local test authorization and vendor
approval.

## lowlat

[nomi-san/lowlat](https://github.com/nomi-san/lowlat), MIT, provides the pinned
parser, GPU-driver and compatible transport components identified in the local
`EVOPARSEQ.md` provenance notices. Original copyrights and licenses are retained.
Only the components required by this application are included; no lowlat SDK,
host, capture stack or second application/session implementation is embedded.

The GPU driver/parser reference is revision
`5f8db5689e55de0d396b0520824caa9fc053dd86`. TURN stream IO improvements also use
reviewed upstream revisions `befd5a29c7a331111f11378c0b5623de788e9769`,
`d5d8d9ed4b1208f00de9fe8f90286919b15a0240` and
`b174dc6ac8d4923f45abe0c3a0a0a41fc0b76c49`. The receive-only cursor cache
reference is `e548d48c81ae50937940b2b47f700557cd9d50a4`.

The AMF initialization guard follows the finding in
[`565f375`](https://github.com/nomi-san/lowlat/commit/565f375136c7fe3da925ae8c4e9cbbba0b43b87e):
AMF may accept dimensions that the decode engine cannot use. EvoParseq's own
HEVC-only adapter checks the coded size and Main/NV12 or Main10/P010 profile
with a temporary D3D11 decoder on that same device, releasing it before AMF
initialization. AMF keeps its visible-size initialization. There is no frame
submission, pixel copy, extra queue or per-frame probe; failure uses the existing
logged Media Foundation fallback. This is a D3D11 configuration check, not proof
that every compressed stream will decode successfully.

## Native APIs and protocols

- Microsoft documented D3D11 video, DXGI, Windows Presentation API, WASAPI,
  Win32 input and CurrentUser DPAPI.
- W3C/IETF WebRTC, ICE, STUN, TURN, DTLS and SCTP; local third-party patches
  retain their upstream licenses and document changes in `EVOPARSEQ.md`.
  The DTLS 0.13 patch upgrades its NIST and X25519 dependencies without replacing
  the protocol engine; see `src-native/vendor/dtls-0.13.0/EVOPARSEQ.md` for the
  exact scope and omitted, unused binary state export/import. The pinned lowlat
  crypto subset retains its credentials and ring record code while omitting
  lowlat's unrelated browser-certificate generator; see its `EVOPARSEQ.md`.
- Vendor codec documentation and runtime capability queries. Device vendor
  names alone never establish an implemented decoder/output format.

Refer to [native architecture](native-core.md) and the [root README](../README.md)
for implemented behavior and the distinction between live and synthetic testing.


## Stock Windows host display order

Single-stream output selection follows lowlat's
[owner configuration transaction](https://github.com/nomi-san/lowlat/blob/3a48023fc08492806fe10ea149f745a569599ff0/examples/client/session.cc#L147)
(application query/reply pairs 10/12 for outputs and 9/11 for settings; write 11).
No lowlat SDK/session/UI implementation or dependency was added.

Read-only inspection of stock `parsecd-150-105c.dll`, SHA-256
`dbd59739cfb84a239860a30480b91281f0ebd316dfb5bf58bd4539e82c92c425`,
corroborated the output reply at RVA `0x71988` and its enumerator `0x2a90`.
The enumerator calls `IDXGIFactory1::EnumAdapters1` (vtable slot 12), then
`IDXGIAdapter::EnumOutputs` (slot 7), appending outputs in that order. The reply
serializes this array without sorting. The settings-query handler at `0x71926`
passes `1` to the serializer at `0xa7c00`, which writes `hostOS` in each slot.
No stock binary bytes or implementation were copied into the client.

Microsoft documents primary-first order for both
[EnumAdapters1](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-idxgifactory1-enumadapters1)
and [EnumOutputs](https://learn.microsoft.com/en-us/windows/win32/api/dxgi/nf-dxgi-idxgiadapter-enumoutputs).
Together with the examined host enumeration, this supports interpreting its
first listed output as primary. This is a Windows stock-host compatibility
contract, not a general property of every remote JSON display list. Other host
OS values do not enable HID primary selection. Live multi-output verification
is still required, including virtual displays and primary/display hotplug changes.

## Stock session option presets

The current stock Windows host output reply contains output identifiers, names
and adapters; its settings reply reports configured values. Neither inspected
reply declares supported resolution, encoder-rate or bandwidth option lists.
A current setting is not treated as a capability limit. EvoParseq therefore uses
stock-client presets, not invented capability fields or a local-monitor scan.
The host still determines whether a requested mode can be fulfilled.

Read-only inspection of the same stock DLL and hash documented above found the
public UI resolution labels at file offsets `0x334640..0x335a80` (client/host
policies and 15 fixed sizes), and bandwidth labels at `0x336370..0x33715c`
(3, 5, 7, 10, 15, 20, 25, 30, 35, 40, 45, 50 Mbps). The FPS selector builds
six numeric choices, 30, 60, 100, 120, 144, 240, around RVA `0x15d2d..0x15fac`.
Only these option values were recorded; no binary bytes or implementation were
copied. The shared session model owns these presets; the Win32 view uses native
selection-only combo boxes. A previously saved non-preset value is shown as a
keep-current action and retained until the user explicitly selects a replacement;
this preserves an existing value without allowing entry of a new custom preset.

Parsec's [Windows documentation](https://support.parsec.app/hc/en-us/articles/32381199341716-Parsec-App-for-Windows)
also explains that resolution requests depend on Windows display support, and
that requesting an FPS does not establish support for that display refresh rate.

## Shared controller support

The 16-button full-state framing follows lowlat main revision
`b69a338db855ec6503090f5015e4f8019724e0d1`,
[protocol section 11.1](https://github.com/nomi-san/lowlat/blob/b69a338db855ec6503090f5015e4f8019724e0d1/docs/01-protocol.md#111-control-messages)
and `crates/client/src/input.rs`: opcode 23 names the pad in argument 0,
then three initialized padding bytes, big-endian button bits/four signed sticks,
and two byte triggers; vertical whole-state axes point up. Opcode 6 unplugs the
pad in argument 2; opcode 20 returns pad/low/high motor bytes. EvoParseq owns
its shared state, bounded event handoff, lifecycle and platform adapters; no
lowlat SDL/demo/SDK input implementation or extra controller dependency is added.

Parsec's [Setup Gamepad](https://support.parsec.app/hc/en-us/articles/32381705301908-Setup-Gamepad)
documents client face-button activation and host-side virtual controllers.
Read-only inspection of the stock Windows DLL with the hash above found an
`XInputSetState` symbol; that is a research clue, not proof of every input API
or of our wire compatibility. No stock binary code is copied or patched.
The official Android app is closed source; its documented controller behavior,
not unverified implementation details, is the comparison point.

Platform adapters use Microsoft's documented
[XInput](https://learn.microsoft.com/en-us/windows/win32/xinput/getting-started-with-xinput)
and Android's documented
[controller events](https://developer.android.com/games/sdk/game-controller/controller-input).
Synthetic wire/lifecycle tests do not establish stock-host live compatibility.

## Linux audio and input adapters

- PipeWire 0.8 Rust bindings use the public stream, registry, metadata and SPA raw
  audio APIs: https://pipewire.pages.freedesktop.org/pipewire-rs/pipewire/
  Speaker positions follow SPA audio channel definitions; unpositioned/unknown
  output layouts never imply surround capability.
- SDL2's public GameController API supplies Linux device state and motor output;
  the Freedesktop 25.08 runtime provides SDL2-compat/SDL3. Shared Rust retains
  controller activation, dead zones, reports and lifecycle. No SDL video backend,
  application controller thread, host input driver or mapping SDK is bundled.
  https://wiki.libsdl.org/SDL2/CategoryGameController
- Wayland keyboard shortcut inhibition is the documented optional extension in
  wayland-protocols, not a global keyboard hook or private compositor API:
  https://gitlab.freedesktop.org/wayland/wayland-protocols/-/blob/main/unstable/keyboard-shortcuts-inhibit/keyboard-shortcuts-inhibit-unstable-v1.xml
  Its active/inactive events are authoritative; the compositor may retain
  reserved shortcuts. Unsupported keyboard choices are disabled.
- Clipboard uses the existing eframe/egui-winit Wayland adapter. The shared text
  policy retains Windows' bounds, UTF-8 truncation, echo suppression and focus
  revocation. Linux synchronizes on activation/paste; it does not monitor the
  background clipboard or record its contents.

## Windows additional-display control

Read-only inspection of the same installed 150-105c runtime/hash above established
the directional opcode-27 contract. The client helper at RVA `0xa1920` sends
`(stream, enabled, 0, 27)` and is called for creation at `0x8e82b` and closure at
`0x8eb10`. The host sends opcode 27 back as `(stream, 0, status, 27)`. It is not
an acknowledgement of successful client-side window creation. The secondary
mouse encoder at `0x4aa39` uses opcode 26 with `(stream << 1) | relative` and
packed unsigned-horizontal/signed-vertical 16-bit coordinate halves. No binary
implementation is incorporated, no entitlement check is patched, and host
acceptance without Warp remains an explicit live validation question.

The initial Windows adapter opens streams 1/2 for the corresponding host-listed
outputs; physical/virtual output creation remains the host's responsibility.
Additional windows have fullscreen and Close screen controls; the original
window retains session settings/audio/Disconnect. Normal Parsec input is the
initial supported multi-display mode. Secondary HID desktop-coordinate mapping
is not inferred from local window positions.


## Parsec VDD provisioning versus additional streams

The official [Multiple Monitors and Virtual Displays](https://support.parsec.app/hc/en-us/articles/32381733729044-Multiple-Monitors-and-Virtual-Displays)
guide separates Add Screens (opening a window for an existing extended output)
from Virtual Displays (a host setting applied during owner connections).
[Advanced configuration](https://support.parsec.app/hc/en-us/articles/32381443626516-All-Advanced-Configuration-Options)
names `host_virtual_monitors` for the configured additional display count and
`host_virtual_monitor_fallback` for the separate single-display fallback.
These settings are not client stream-count requests.

Read-only inspection on 2026-11-13 of the same 150-105c runtime/hash above
corroborates that separation:

- The host settings UI writes `host_virtual_monitors` at RVA `0x15728`.
  The local configuration loader reads it at `0x52f0a` into configuration
  offset `0x5c8`.
- The host connection initializer at `0xa88f0` copies that host configuration;
  its guarded VDD path at `0xa8b77` supplies the configured count to
  `0xc0090`. That host-side routine initializes the installed Parsec display
  driver and adds the requested devices. The guard's full account/permission
  meaning has not been established; this is not evidence that entitlement
  checks are absent.
- The Add Screens helper at `0xa1920` sends the already documented opcode 27
  stream toggle. It is not the VDD provisioning routine.
- The examined remote configuration serializer (`0xa7c00`) and parser
  (`0xa7dc0..0xa8568`) expose `virtualTablet`, `virtualMicrophone` and per-stream
  video settings. They do not expose a virtual-monitor count. Supplying an
  invented `virtualMonitors` JSON field is not an implemented remote VDD API.

No compatible guest-side command for changing the stock host's VDD count has
been established. This bounded inspection does not prove that no other private
interface exists. EvoParseq therefore does not send guessed control messages,
modify the host's local configuration or install a driver on the client.
The lowlat client/protocol review likewise supplies no Parsec-VDD provisioning
contract; lowlat's own host/display driver is a different implementation.

For a live test, configure the desired virtual displays in the stock host's
Settings > Host > Virtual Displays first, reconnect, refresh the host display
list and use Add screen for the reported outputs. Fallback alone supplies only
one virtual output when no other displays exist. A successful settings change,
output-list response or local window is not proof that the host accepted an
additional encoder: validate an actual secondary keyframe/picture. The installed
VDD, owner/account policy, driver state and extended desktop remain host-side
requirements. There is no new VDD-creation feature in the client from this review.

## Experimental Phaze-compatible adapter

Linux HEVC 4:4:4 uses the same Vulkan Video decoder for both compatible host
protocols. See [format support, native plane adapter and validation](linux-vulkan-444.md).
The implementation uses documented Vulkan APIs and an explicitly documented
local read-only plane adapter in the already vendored Linux HAL. Proprietary
Phaze binaries/source are not incorporated. GPU processing remains distinct
from the project's Zero copy mode.

The [adapter](../src-native/crates/host-interop/README.md) is EvoParseq's Rust
implementation for compatible Phaze hosts. Its message layouts were derived from
observations on maintainer-controlled test systems. Authentication, DTLS and
wire parsing use EvoParseq code and open-source Rust dependencies. The crate
README records the scope of validation. Windows reuses the existing video
inspector, decoder and renderer.

## Phaze display descriptor refresh fields

Read-only inspection of the installed Phaze 0.14.3 `phzapp.exe`, SHA-256
`8e803f904fa4e03004800cc1d9c3b21434050d244e4c63d8a097739e42325d7f`,
corroborated the display structure field order through its embedded Cgo type
metadata and the serializer/deserializer instructions. No vendor binary bytes,
headers, SDK or implementation were copied into EvoParseq.

Offsets below are relative to the fixed 54-byte tail after the variable display
name, not to the start of the application message:

| Offset | Observed field | Encoding |
| --- | --- | --- |
| 28, 32 | PhysWidth, PhysHeight | two big-endian integers; physical size, not refresh |
| 36, 40 | Data, Vendor | two big-endian integers |
| 44 | RefreshRate | one big-endian integer, Hz × 10,000 |
| 48 | NativeRefreshRate | a separate big-endian integer, Hz × 10,000 |
| 52, 53 | Active, Primary | individual bytes |

The native structure has stride 0xBC; its two float32 refresh members are at
native offsets 0xB0 and 0xB4. Serializer RVAs 0x4B6BA1–0x4B6BE2 read these,
multiply by the 10,000.0 float constant at RVA 0x9BE3B0 and write tail words
0x2C/0x30. Decoder RVAs 0x4B7841–0x4B7891 read those words and divide each by
10,000.0 into the corresponding independent native float. The physical-size
members are separately mapped at serializer RVAs 0x4B6B61–0x4B6B7E.

The earlier assumption that words 28/32 formed a refresh fraction was wrong.
The earlier trailing 10,000/10,000 values were 1 Hz requests, not scale factors.
Synthetic regressions distinguish physical-size values, Data/Vendor sentinels,
24/60/120 Hz, fractional refresh, unknown zeros and the two independent rates.

This establishes the observed Phaze 0.14.3 encoding. It does not establish that
the host or virtual-display driver applied a requested mode, explain every
fallback choice, or guarantee a future vendor format. Compare host-reported
values with Windows desktop and active signal modes during live validation.
