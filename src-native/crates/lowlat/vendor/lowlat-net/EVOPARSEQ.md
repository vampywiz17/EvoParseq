# Native UDP accounting seam

Wine/CrossOver compatibility is an isolated Windows-backend fallback. Shared
repository-local source (`src-native/crates/windows_compat.rs`) checks the
process-resident ntdll export without calling it. It is included by the app and
Winsock backend; only the existing windows-sys LibraryLoader feature is enabled,
with no dependency version change. Native Windows retains mandatory socket
options and strict ordered IPv4/IPv6 TTL setup/probe/restoration.

Only detected Wine may omit WSAEINVAL/WSAENOPROTOOPT/WSAEOPNOTSUPP options;
resource, permission and transient failures remain fatal. TTL support is fixed
from initial default-TTL calls. Every later change/restore on a supported family
must succeed; the other family's success never masks a failure. Under Wine,
unsupported IPv4 TTL does not establish that short-TTL IPv4 probes are enforced.
This limitation needs live CrossOver validation and does not apply on native
Windows. Offload is disabled only under Wine. See docs/wine-fallback.md.

The precise native wait adaptation is documented in
`docs/lowlat-waits.md` at the repository root. The Windows timer derives from
MIT upstream da1c774766a2ed7d7e2605faefbd3181c2af91b0; shared unit conversion,
Linux/Android ppoll and the local TCP integration preserve existing protocol
intervals, cancellation and carrier policy. Original upstream license retained.

MIT source from nomi-san/lowlat feat/win-seams,
revision 5f8db5689e55de0d396b0520824caa9fc053dd86, crates/net/src.
Original copyright and license are retained in LICENSE.

This copy keeps native socket IO, batching/offload, wakeups, interface discovery
and the BUD shell with the local changes below. Unused browser/SCTP and standalone NAT-probe modules
and their dependencies are omitted. The normal WebRTC client does not use it.
The unused direct lowlat-crypto dependency is omitted; the client seam retains
the required cryptography. Unused direct dependencies are checked by a crate lint.

The initial data-path addition was byte accounting: Batch increments a plain u64
only after a successful OS send, by the existing buffer length (or datagram
length on the fallback path). Failed sends and empty flushes do not count.
Shell counts each received UDP payload before parsing/authentication. Successful
offload and ordinary sends have identical byte-count semantics.

The counters include encrypted BUD records, acknowledgements, retransmissions,
STUN and TURN framing/control on this UDP socket. They exclude IP/UDP headers
and the separate account HTTPS/WSS connection. OS send acceptance is not proof
of remote delivery. No extra syscalls, payload copies, locks or GPU operations
are introduced. The client publishes the existing cumulative counters once per
protocol pass. Real loopback byte checks run with offload allowed and disabled;
failed sends, empty flushes, receive accounting and direct/coturn propagation
are tested separately.

Optional turn-stream originally added the mio/rustls carrier, framing output,
wake dispatch and shell integration from lowlat PR #2 at
befd5a29c7a331111f11378c0b5623de788e9769. UDP batching/accounting is retained.
Stream counters measure TURN plaintext frames including padding, excluding TLS
and network headers. There is no additional SDK, browser transport or decoder.

TLS backpressure/deadline correction from lowlat commit
`d5d8d9ed4b1208f00de9fe8f90286919b15a0240` is applied on top (2026-10-17).
Pending output includes rustls ciphertext. No new core datagram is consumed
until the previous frame drains through both framing and TLS. The original
frame age survives plaintext acceptance and partial socket progress; poll waits
are capped by write deadlines, and TLS control records after idle get a fresh
deadline. The 32 KiB TLS cap is retained. Four upstream regression tests are
included; EvoParseq byte accounting and pending-connect handling are retained.

EvoParseq's native stream IO adaptation (2026-10-17) replaces the direct Mio
dependency with Linux poll/eventfd and Windows ConnectEx/WSARecv/WSASend on the
existing wake completion port. Rustls, framing, deadlines, ordering and UDP
remain unchanged. Windows owns one reusable 32 KiB network send buffer until its
overlapped completion; it is ciphertext for TLS, not a decoded-frame copy. A
pending overlapped send retains the carrier's pending state and original age.
Cancellation drains outstanding completions before releasing their storage.
Tests cover both Windows completion notification modes and cancellation.

Post-turn application output can be drained without a second wait/receive
pass. This reuses the existing carrier drain and shared output accounting;
TCP/TLS backpressure is unchanged. The real loopback regression checks
ordered delivery and byte/datagram accounting without an added sender wake.
Carrier acceptance is not proof of peer receipt. No new dependency is added.

This notice documents the application-owned changes used by EvoParseq.

The 2026-10-26 dependency refresh raises the webpki-roots minimum to 1.0.10
(RUSTSEC-2026-0381). Application and BUD lockfiles also select rustls-webpki
0.103.16 (RUSTSEC-2026-0382) and Tokio 1.53.3 (RUSTSEC-2026-0386).
Rustls remains 0.23.46 with the same providers and certificate policy.

Android TV reuses the Linux socket/poll/eventfd and batched UDP implementation
through explicit Android cfg gates, with libc's Android ABI declarations (API 29+).
Windows cfg selection and IO remain unchanged. No new network implementation,
frame copy or media decoder is added. Direct UDP is the first exposed Android
route; the application has not exposed Android TURN configuration yet.
