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
Cloudflare is configured only on the client (see below). The host needs no
Cloudflare key, credentials or allocation. No manual relay list is required.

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
forces LAN setup to wait for complete gathering. Signaling v4 and the required
Trickle capability require a matching new host/client build. Older experimental
builds are intentionally incompatible.

Startup advances on the first anonymously verified relay. Cached candidates
race bootstrap probes; a 250 ms startup hedge also starts catalogue discovery
if no socket has won yet. Discovery candidates have reserved probe capacity,
so stalled known relays cannot occupy every slot. The whole startup, including
the signed inbox announcement, has one eight-second deadline; this is a failure
bound, not a promise of an image within eight seconds. Remaining pool expansion
is background work, targeting ten healthy relays.
Catalogue refresh never holds the live request receiver. Replacement handoff
retains replay protection, early replies and owned publication work.

Every host start has a fresh random instance ID. Its signed NIP-65 list carries
an application-specific `evoparseq-instance` tag alongside the standard relay
tags. The client includes that value inside its encrypted connection request.
A request for an earlier host instance is ignored before ICE or offer waiting
starts. The pinned peer key and signature remain mandatory; the public instance
ID grants no access. Explicit manual-relay mode uses an authenticated encrypted
discovery/challenge exchange instead. Both peers must be updated together.
An automatic offer still missing after 750 ms triggers one such liveness exchange
to repair stale signed instance metadata, within the original 30-second offer
budget. The normal fast path adds no handshake round trip.
The optional probe runs in the bounded publication task set, so its slow ACK
cannot hold up an offer already in flight. Standard persistent NIP-65 subscriptions
provide signed peer-list updates; an actually observed valid list is reused for
the following signals while a shared bootstrap subscription remains live.
Non-anchor-only inboxes retain explicit discovery. Newer observed empty lists revoke it. Missing/closed
subscriptions use signed-query fallback, and cached disk data alone does not
enable reuse. Non-overlapping recipient relays can reuse one publication socket
instead of opening TCP/TLS for every message; destination/age checks and exact
ACK matching remain required. Nostr TCP sockets use TCP_NODELAY. ICE/TURN policy
and deadlines are unchanged.
Diagnostics include a shortened hash of the attempt ID as `trace` to correlate
the two logs without logging public keys, ICE/TURN credentials or payloads.

Build with Rust 1.98.1 and the Windows SDK:

```powershell
cargo build --locked --release --manifest-path client/Cargo.toml
```

CI publishes `EvoParseq-native-client-win64`. Shared Rust contains host validation,
storage decisions, presentation copy, bounds and protocol policy. Win32 adapters
own widgets and OS clipboard operations; existing documented media APIs own
decoded surfaces. Protocol-specific legacy source remains outside this client's
dependency graph for retained regression coverage and reusable platform backends.

## Cloudflare and TURN video tests

Before connecting, open **Settings → Network**. Leave **Automatic (direct
preferred)** selected for normal use. To enable fallback, enable Cloudflare,
enter the TURN Key ID and its TURN key secret in **API token**, and save.
This is the TURN key secret, not an account-wide Cloudflare API token.
Temporary credential TTL is 120–86400 seconds. The optional credential cache
is memory-only; the persistent key secret is protected with CurrentUser DPAPI.
Leaving the token field blank preserves the saved secret; Forget clears it.

For a forced video test choose **TURN test: UDP**, **TURN test: TCP** or
**TURN test: TLS**, save, then connect to the normal host. Each test permits
only its selected relay carrier, with no silent direct or carrier fallback.
The selected authenticated ICE connection must have a local relay candidate.
UDP uses port 3478, TCP 3478 and TLS 443. Client and host must both be updated
for signaling v4; restart the current one-session host before each test.
No separate diagnostic receiver or host-side Cloudflare setup is needed.

Credentials are requested lazily only for a TURN attempt. Direct connection
never waits for the Cloudflare credential API. The API has a 20-second failure
bound and can increase TURN startup time. Secrets are not sent through Nostr
or to the host. Settings are editable before connecting, not during a session.
Real Cloudflare routes and image presentation still need live user validation;
isolated regression tests exercise authenticated UDP/TCP/TLS relay traffic.