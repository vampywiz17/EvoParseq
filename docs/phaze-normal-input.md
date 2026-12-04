# Phaze normal input datagram boundaries

## Observed problem

The maintainer's 2026-12-04 Windows report used dev revision `2c62803`.
During the normal-input session at 12:38-12:41 Europe/Budapest, 67 input
retransmissions were recorded. Of these, 62 fell in the same approximately
500 ms samples as simultaneous mouse and keyboard activity. The oldest
unacknowledged transmission attempt reached 243.86 ms. At most six input
packets were outstanding in the samples, below the 48-packet motion guard.
Presentation counters remained approximately 59 frames/s during combined input.

These observations associate the symptom with input delivery, but do not
establish packet loss, host injection latency or a physical display frame rate.
The later HID session uses USB messages outside the ordinary input counters;
its small input retry count cannot establish HID delivery quality.

## Shared correction

The public purecrypto 0.10.4 DTLS `send` and `pop` APIs already preserve outgoing
application datagrams. EvoParseq's handshake workaround subsequently combined
these datagrams up to the MTU, including mouse and keyboard messages queued in
one input poll. A peer exposing the same one-feed/one-receive API can then
observe concatenated application plaintext rather than separate Phaze messages.
Phaze's reliable-fragment length describes one message; it does not describe
an arbitrary concatenation of application envelopes.

Once the handshake is complete, the shared sender now passes independently
CID-routable datagrams through without joining them. The original handshake
gathering and MTU bounds remain in place, including a pending handshake batch
which is not independently routable. Incoming coalesced records are still
accepted through the existing authenticated record parser.

This changes no input opcode, relative delta, ordering, target display,
key repeat, release behavior, retry deadline, ACK rule or route selection.
There is no new queue, task, timer or dependency. HID device/report policy,
WebRTC and Parsec/lowlat are unchanged. The shared Phaze transport is consumed
by Windows, Linux and Android. Separate datagrams can add carrier headers and
socket sends compared with the old aggregation; they do not add DTLS encryption
operations, and avoid the old ciphertext concatenation copy on this path.

DTLS permits multiple records in one datagram; preserving one application
datagram is an interoperability choice, not a claim that coalescing violates
[RFC 6347 section 4.1.1](https://www.rfc-editor.org/rfc/rfc6347.html#section-4.1.1).
CID framing follows [RFC 9146](https://www.rfc-editor.org/rfc/rfc9146.html).

## Evidence and validation limits

Read-only inspection reused the maintainer-supplied Linux Phaze 0.14.5 executable
with SHA-256 `6541402983cba740323aa432c66dd538564a0530126180f7d74b1d07f5d8320f`.
Its application send path at VA 0x914100 constructs a single envelope, invokes
the encryption routine at 0x947150, then the native send callback at 0x8a56e0.
This supports preserving per-message datagrams; it does not prove that every
stock host ignores later records or that this alone caused the live stutter.
No vendor implementation, binary or disassembly is included in the repository.

The encrypted synthetic regression uses generated pinned identities and the
actual DTLS, input serialization, fragmentation and ACK implementations. It
interleaves 48 key/mouse/button/release messages across two outputs with six
heartbeats, crossing an MTU. Both normal and reversed carrier delivery must
produce the exact original input sequence, acknowledge every input packet and
require no retry. The peer uses the public feed/receive API without compensating
for the sender's previous aggregation. Existing handshake, close, heartbeat,
focus-release and input lifecycle tests remain required.

Live acceptance still requires the normal Windows client: hold movement keys
while moving the mouse in the same game, using the previous video and network
settings. Check that the input feels smooth and that combined activity no longer
coincides with repeated input retransmissions. HID smoothness is a separate task.
