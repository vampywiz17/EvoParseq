# Phaze 0.15 packet repair

The [0.15.0 release notes](https://phaze.app/changelog/app) describe recovery of
lost/delayed packets without waiting for retransmission. This independent Rust
implementation uses interoperability facts from the operator-provided 0.15.1
Windows/Linux binaries identified in [framing evidence](phaze-015-interop.md).
No vendor implementation, binary or disassembly is distributed. The profile and
sender-threshold tables also match byte-for-byte in the Linux client.

## Wire behavior

Authenticated type-7 packets contain a profile byte at 1 and a little-endian u64
at 2..10: low 56 bits are the base ordinary sequence, high 8 bits the equation.
The remaining bytes XOR ordinary type-1 bytes 10..end, zero-extended to the
largest member. Type-5 padding contributes zero, including its count/length.
Profiles 1..48 use rectangular/diagonal equations, with each data member in two
equations. Profiles 49..51 use the edges of complete graphs with 4..6 vertices;
each equation covers the edges incident to one vertex. All 51 geometries and
the variable-length/padding rules have isolated regression fixtures.

An equation with exactly one missing member can reconstruct it if its sequence
is below the highest observed ordinary sequence and at/after the delivery head.
The fragment count, length, receive/memory bounds and identifiable message group
are checked before mutation or ACK. If an earlier unknown message boundary
prevents validation or reassembly capacity is temporarily exhausted, the parity
is retained within the same cache limits and reconsidered after ordinary data or
another validated recovery. Only definite inconsistency discards it. A recovered
member may unlock another equation. At most 64 candidate evaluations occur per
incoming packet. Invalid optional parity is dropped without ending the session.
Normal ordering, exactly-once delivery and reliable ACK handling are retained.
Repaired packets count as loss in timing ACKs, without invented arrival timing.

Automatic sending follows loss-burst deltas in current valid type-4 feedback:
60-second exponential decay, capped at 74 bursts, enable at 20, disable below 10.
Stale/duplicate serials and impossible cumulative deltas cannot change the mode.
No feedback means standby, not measured absence of loss. No extra probe or timer
is introduced. New application batches use the observed profile thresholds and
up to 20 preceding ordinary packets; incomplete equations are omitted. Parity is
additional first-send redundancy, never a pending/retried command or input count.
It can consume additional bandwidth when automatic sending is active.

## Resource bounds and visibility

Each direction retains at most 256 ordinary compressed packets of at most 1230
bytes (314,880 bytes per history). RX moves consumed packet buffers into history;
TX moves acknowledged buffers. There is no ordinary RX payload clone for history.
The repair cache has separate limits of 32 groups and 512 KiB packet capacity.
History and parity are session-local and released with the reliable transport.
The existing 16 MiB active reassembly and buffer-pool limits remain separate.
No decoded video frames, GPU surfaces, media path, threads or transport timers
are changed. These compressed-packet histories are necessary additional memory.

The shared Rust Connection stats model reports FEC repair packets received and
sent, validated packets recovered, and automatic sender state. Desktop statistics
show N/A until measured and when stale; Android displays the same Rust-generated
labels/values in its stats panel. A zero recovery count is a real measured zero;
received parity alone does not establish that a loss was recovered. Sent counts
are redundancy framed for submission to the authenticated carrier, not remote
acknowledgment of those optional packets.

## Validation

Independent literal parity fixtures recover two holes by cascading, before any
retry deadline, and verify exact delivery and ACK removal. Tests also cover all
profiles, malformed data, padding, duplicates, cache bounds, counter wrap,
activation/hysteresis, native sender partitions, fragmented repair and unchanged
ARQ/RTT behavior. The loopback STUN/pinned-DTLS fixture sends native-layout parity
and verifies a receive frontier of 6 while ordinary sequences 2 and 3 never arrive.
CI builds/tests the shared implementation on Windows/Linux and compiles Android
ARM64/ARMv7; measured new-code coverage must pass the existing 80% gate.
Live validation against the user's host remains necessary; no end-to-end latency
or throughput gain is claimed from synthetic tests alone. WebRTC and lowlat
connection policy, signaling, routes, authentication and retry timing are untouched.
