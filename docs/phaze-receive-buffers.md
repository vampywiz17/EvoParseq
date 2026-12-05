# Shared Phaze compressed receive buffers

This change reuses fragment and completed-message payload capacity in the common
Rust `host-interop` receiver used by Windows, Linux and Android. It is independent
of the DTLS plaintext/timestamp work in PR #53. No platform-specific receiver,
dependency, thread, timer, synchronization or public client API is added.

## Ownership and memory limits

Each reliable session owns two small free-buffer caches. Validated fragments
borrow capacity from one cache; consumed fragments return it. Completed messages
borrow capacity from the other cache. The existing transport dispatches those
messages by reference and returns the entire batch after synchronous sinks have
finished. Existing media adapters still own their compressed decoder-queue copy;
no borrow is kept across callbacks, and no decoded GPU surface is changed.

- Idle fragment payload capacity: at most 64 buffers and 128 KiB total.
- Idle message payload capacity: at most 4 buffers and 2 MiB total.
- Empty completed-batch metadata: at most 64 vector entries.
- Zero-capacity buffers and buffers exceeding the remaining idle budget are
  dropped. A large one-off message/batch is not retained indefinitely.
- All cache accounting uses allocated capacity, not only the current length.
  Returning a buffer clears its visible length; the next payload overwrites its
  bytes before delivery. No prior payload is exposed as part of a shorter one.

The existing 16 MiB active fragment-byte limit and 16,384-sequence receive window
remain unchanged. The bounded idle caches add up to 2 MiB + 128 KiB payload
capacity, plus vector metadata, independently of active storage. They start empty
and release all retained capacity when the reliable session is dropped. A full
message reserves only the summed payload length of fragments already present
after the contiguous frontier check, never `fragment_count * MTU` from an
untrusted header. Fragment type/count consistency checks remain mandatory.

The BTreeMap sequence/reassembly model remains in place. Its node allocations,
ACK allocation, DTLS allocation and necessary compressed-data copies are not
eliminated by this step. This is bounded capacity reuse, not an allocation-free
receiver or a change to the application's Zero copy mode. Keeping the map
separates this memory-lifetime change from a future sequence-container change.

## Protocol and lifecycle preservation

ACK bytes, bandwidth measurement timestamps, duplicate handling, out-of-order
delivery, padding, reliable retries, input order/releases and the per-message
outgoing datagrams from PR #54 are preserved. Error/cancellation paths may drop
in-flight owned buffers normally; reuse is not required for correctness. Nothing
changes WebRTC, Parsec/lowlat, HID policy or the decoding/presentation backends.

## Synthetic validation and limits

The tests cover exact ACK/frame equivalence between a recycled receiver and a
receiver whose delivered buffers are never returned, reversed fragments,
duplicates, alternating message sizes, held message ownership and padding.
Malformed headers, inconsistent fragment groups, the receive-window boundary,
and the active byte limit with a hostile large fragment count remain rejected.
The hostile-count case also verifies no completed-message buffer reservation.

Cache tests cover stale-length clearing, pointer/capacity reuse, capacity and
slot limits, zero-sized buffers, oversized spikes and bounded batch metadata.
After warm-up, repeated 5,000-byte fragmented messages request no additional
fragment/message payload capacity growth. A separate 1,000-iteration pool test
checks the same property. Test-only counters count capacity-growth requests;
they do not count global allocations or prove a CPU/latency improvement.

CI measures new-code coverage with the existing minimum of 80%. Live acceptance
still needs comparable normal-client sessions on actual hardware. Compare
microstutter and high-percentile receive/dispatch duration where available;
an improved synthetic allocation profile alone is not a measured FPS gain.
