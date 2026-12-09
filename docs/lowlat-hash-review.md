# lowlat hash review

## Transaction identifiers: SHA-256

The SHA-1 finding in `lowlat-core/src/conn.rs` is a local identifier derivation,
not the protocol's MESSAGE-INTEGRITY authentication algorithm. It is replaced
with the first 12 bytes of SHA-256(seed || counter_be). The shell continues to
supply CSPRNG-generated 128-bit per-attempt seeds; core stays no_std/no-alloc.
The peer only echoes the opaque 96-bit transaction identifier. Connectivity
checks, reflexive discovery and TURN reuse this shared function. There is no
change to message integrity, credential handling, transaction matching, resend
identity, routing or timers. Independent SHA-256 vectors cover counter zero,
one, byte order and u32::MAX; existing core lifecycle/nonce tests remain in CI.

[RFC 8489 section 6](https://www.rfc-editor.org/rfc/rfc8489.html#section-6)
specifies the identifier's size/randomness and echo behavior, not SHA-1 derivation.
SHA-1 remains for protocol-mandated HMAC-SHA1. This change does not replace that
MAC with a different wire attribute or alter WebRTC/Phaze connection policy.

## TURN SHA-256 negotiation investigation

[RFC 8489](https://www.rfc-editor.org/rfc/rfc8489.html#section-9.2.5) and
[RFC 8656](https://www.rfc-editor.org/rfc/rfc8656.html#section-7.1) define
PASSWORD-ALGORITHMS, PASSWORD-ALGORITHM, MESSAGE-INTEGRITY-SHA256 and nonce-cookie
bid-down protection. SHA-256 cannot be substituted into the legacy MD5 key
formula unilaterally. The current pinned lowlat adapter reads only REALM/NONCE
from challenges and constructs legacy MESSAGE-INTEGRITY. It does not implement
this negotiation. Adding it would require a separately validated protocol change,
including advertised-algorithm selection, nonce-cookie checks, new key/MAC sizes,
authenticated replies and stale-nonce handling across UDP/TCP/TLS.

On 2026-12-09 at 12:14 UTC, a credential-free capability probe sent one ordinary
Allocate request to turn.cloudflare.com over each of UDP/3478, TCP/3478 and
TLS/5349. Each correctly correlated 401 response contained ERROR-CODE, NONCE and
REALM, with no PASSWORD-ALGORITHMS attribute and no nonce cookie advertising the
password-algorithm security feature. The TLS probe verified the public hostname
and certificate chain using the platform trust store. No credentials, account
keys, production profiles or successful allocations were involved; response
nonces and realm values were not retained in the report.

This observation establishes that these three tested challenges did not advertise
SHA-256 negotiation. It is not a permanent or global statement about Cloudflare
support. Its [TURN documentation](https://developers.cloudflare.com/realtime/turn/)
and [credential documentation](https://developers.cloudflare.com/realtime/turn/generate-credentials/)
do not establish PASSWORD-ALGORITHMS support; TLS cipher-suite SHA-256 is a
separate operation. Removing legacy MD5 now would break the supported auth path.

## Narrow, documented MD5 risk acceptance

The approved acceptance scope is the existing Sonar dev issue
[AaGw8H5kBcITuYa_0INE](https://sonarcloud.io/project/issues?id=vampywiz17_EvoParseq&issues=AaGw8H5kBcITuYa_0INE&branch=dev),
`rust:S4790`, in `lowlat-core/src/turn.rs`, corresponding to
[GitHub alert 80](https://github.com/vampywiz17/EvoParseq/security/code-scanning/80).
MD5 derives exactly the legacy TURN long-term HMAC key from username, realm and
password as specified by [RFC 8489 section 9.2.2](https://www.rfc-editor.org/rfc/rfc8489.html#section-9.2.2).
It is not a password database hash, signature, download-integrity check or a
new general-purpose cryptographic API. The derived key is redacted in Debug
and zeroized on drop; the independent RFC request fixture remains byte-exact.

Residual risk remains: this is a legacy fast password-derived key, not a modern
password KDF. Low-entropy or reused credentials permit guessing attacks; network
and relay threats remain relevant. Prefer high-entropy short-lived credentials
and TURN/TLS where selected and supported; this review does not change policy or
claim that TLS upgrades the TURN password algorithm. Cloudflare documents
expiring generated credentials. Revisit this acceptance when supported relay
challenges advertise modern negotiation and the adapter implements/tests it,
or when relevant protocol/security guidance changes.

The requested Sonar disposition is Accepted with this rationale, not False
Positive: the weak primitive is really present. Do not disable S4790, exclude
files, add NOSONAR, hide MD5 behind another API, filter SARIF, bypass required
checks, or dismiss unrelated findings. The SHA-1 finding is addressed in code.
