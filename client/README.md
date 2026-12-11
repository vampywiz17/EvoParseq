# EvoParseq native client

This is the next EvoParseq client on `codex/experimental-windows-host`. It
connects only to the independent EvoParseq host. No account login, Parsec/Phaze
session runtime, lowlat SDK or browser is linked into this executable.

Run **EvoParseq.exe**, select **Add host**, and enter the host's public key
(64-character hex or `npub`). The list is saved locally. **My client key** and
**Copy client key** expose only this client's public key: put that key in the
host configuration's existing `peer` setting and restart the host. Knowing the
host key does not grant access without that host-side permission.

The client creates its own CurrentUser-DPAPI identity at
`%LOCALAPPDATA%\EvoParseq\client-identity.dpapi` only if no identity exists.
It never replaces a key that cannot be decrypted. The public host book is
`%LOCALAPPDATA%\EvoParseq\evoparseq-hosts.json`. Do not copy a protected identity
from another machine/user. To reuse an identity already created **on this client**:

```powershell
.\EvoParseq.exe --identity .\client-identity.dpapi
```

Select a saved host and **Connect**. One automatic connection policy covers LAN,
VPN and Internet: direct ICE first, Cloudflare TURN fallback when required.
Public Nostr relays carry authenticated, NIP-59 encrypted signaling, not video.
Cloudflare short-lived TURN credentials stay configured on the host as described
in [the host guide](../host/README.md). No manual relay list is required.

F11 toggles fullscreen. Esc exits fullscreen or disconnects. The draggable,
translucent session icon opens the session panel. Closing the video window
requests cancellation; its graphics surface remains alive until the shared
decoder has released its resources. The current host serve process still
handles one session; restart it before the next connection.

H.264 uses the existing Media Foundation/D3D11 decoder and GPU presentation
backend. Its HEVC/profile/color-format capability code is retained for later
protocol integration. Live decoded frames are not read back to the CPU. The
current presentation path includes GPU processing and is **not** the application's
Zero copy mode. Audio and remote input are not wired into EvoParseq sessions
yet. Their reusable platform implementations remain in the repository; the
GUI leaves unsupported controls disabled and unmeasured statistics at N/A.
Settings, menus and session controls are a native desktop skeleton; disabled
settings do not affect a connection.

For controlled, bounded diagnostics (disabled by default):

```powershell
.\EvoParseq.exe --log .\client-connection.jsonl
```

`first_presentation_elapsed_ms` records local elapsed setup time when the
renderer first reports a successful presentation, sampled by the existing
50 ms lifecycle cadence. It is not a measurement of monitor scanout. The
3–4 second target requires live validation; relay/DNS/TLS availability, TURN
allocation and GPU initialization can increase setup time.

Startup reuses the Nostr probe/inbox sockets for subscriptions, signed relay-list
lookups and primary publication ACKs. At most eight authenticated early messages
are retained. Full Trickle ICE starts connectivity checks with initial candidates
and continues gathering during connection/video; a slow STUN response no longer
forces LAN setup to wait for complete gathering. Signaling v2 and the required
Trickle capability require a matching new host/client build. Older experimental
builds are intentionally incompatible.

Build with Rust 1.98.1 and the Windows SDK:

```powershell
cargo build --locked --release --manifest-path client/Cargo.toml
```

CI publishes `EvoParseq-native-client-win64`. Shared Rust contains host validation,
storage decisions, presentation copy, bounds and protocol policy. Win32 adapters
own widgets and OS clipboard operations; existing documented media APIs own
decoded surfaces. Protocol-specific legacy source remains outside this client's
dependency graph for retained regression coverage and reusable platform backends.
