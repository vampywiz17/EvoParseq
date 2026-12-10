# Pinned native protocol core with isolated TURN stream additions

MIT-licensed nomi-san/lowlat core at
`5f8db5689e55de0d396b0520824caa9fc053dd86`. The original license is retained.
This is the pinned open-source protocol dependency.

Only `relay.rs`, `turn.rs` and new `turn/stream.rs` receive the TURN changes from
[lowlat PR #2](https://github.com/nomi-san/lowlat/pull/2), pinned to
`befd5a29c7a331111f11378c0b5623de788e9769`. All other retained protocol code
stays at the original pin, apart from the documented omissions and local
transaction-identifier hardening below, avoiding unrelated newer upstream changes. Unused
cursor/PNG decoding, controller report conversion, microphone and inactive
PMTU-probe modules and their fixtures are omitted. Existing framed input remains
forwarded untouched by the transport-only client.

The unused host encoder bitrate controller and its experimental strategies/tests
are also omitted from `congestion.rs`. The send ring's original window floor,
three staleness levels and default resolution are retained without tuning changes.

The changes distinguish reliable client-to-TURN transactions from UDP retries,
bound their deadlines, preserve nonce/authentication recovery and frame TURN
STUN/ChannelData on streams. Allocation and peer traffic remain UDP. The existing
240-second permission/channel renewal policy is retained. Tests cover both modes.
No SDK ABI, decoder, host encoder, renderer or account API is imported.

## Native core branch (2026-10-24)

The receive-only cursor parser/cache is adapted from upstream revision
`e548d48c81ae50937940b2b47f700557cd9d50a4` (MIT). The cursor cache is
only enabled by the native-core feature; no upstream PNG decoder, SDK, renderer,
host-side cursor encoder or extra dependency is imported. Existing Win32 cursor
creation and PNG decoding remain the application's.

## SHA-256 transaction identifiers (2026-12-09)

`conn::derive_transaction_id` now truncates SHA-256(seed || counter_be) to
12 bytes instead of using SHA-1. The native shell still supplies an independently
random 128-bit seed per attempt. Connectivity checks, reflexive discovery and
TURN share this local derivation. A server/peer echoes the opaque identifier;
it does not compute it. Wire length, transaction correlation, retransmission
reuse, authentication, timers, carrier selection and fallback are unchanged.
The no_std/no-alloc SHA-256 primitive uses RustCrypto sha2 0.10, already present
in application graphs. SHA-1 is retained solely for protocol HMAC authentication.
Independent digest vectors and existing transaction/lifecycle fixtures cover it.
See [hash review](../../../../../docs/lowlat-hash-review.md) for the TURN MD5
constraint and the observed Cloudflare algorithm advertisement.
