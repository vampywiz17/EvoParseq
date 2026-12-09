# Phaze 0.15 reliable framing compatibility

The installed Windows host/client updated from 0.14.8 to 0.15.1 on 2026-12-08.
The [official 0.15.0 release notes](https://phaze.app/changelog/app) describe
additional recovery of delayed/lost network packets without waiting for retransmit.
Read-only inspection of operator-provided 0.15.1 Linux and Windows binaries
established the following interoperability fields. No vendor implementation,
binary or disassembly is included; see [research boundaries](INTEROPERABILITY.md).

## Observed packet changes

The DTLS CD02 application envelope, CD03 heartbeat and existing pinning/CID
behavior remain the same. In reliable data/padding packets (types 1 and 5),
the 14-byte header now places the little-endian u64 sequence at bytes 2..10 and
the little-endian u16 fragment count at 10..12. The retry byte remains at 1,
the length remains at 12..14, and the payload still starts at 14.
The former 0.14 count-at-2/sequence-at-4 initial command is therefore rejected
by the current host as having zero fragments. Receiving heartbeats does not
establish that a reliable command was accepted.

Individual ACKs remain 18 bytes and ordinary bulk ACKs 34 bytes. A type-4 timing
ACK is now 62 bytes: the two f64 bandwidth values remain at 34..50, followed by
three cumulative u32 receiver words (processed packets, retry/repair-marked
packets, and loss bursts). The receiver counts contiguous ordinary data once, marking both retransmitted
and validated FEC-recovered packets as loss. Recovered packets are excluded
from ordinary arrival-rate sampling. The 13-byte type-6
bandwidth probe fields are unchanged.

Type 7 carries additional FEC repair/parity for ordinary reliable sequences.
The adapter now implements bounded authenticated parity recovery and automatic
outgoing redundancy; see [packet repair](phaze-fec.md). Parity itself never
consumes a reliable sequence. Only a reconstructed packet that passes reliable
fragment validation can advance the receive frontier or acknowledge missing data.
Ordinary bounded ARQ remains the fallback when repair is unavailable.
This adapter targets the current 0.15 wire format; no unauthenticated version
heuristic, speculative legacy probe, timer change or route switch is added.

## Evidence and validation

- Linux phzapp SHA-256 `96f5181f00551019e9bbfd885f3953f5dfbb9316106bcb63d8a470bb0d5bd9c6`;
  CD02 dispatch VA `0x925729`, data header reads at `0x94fe02..0x94fe10`.
- Linux phzhost SHA-256 `34ed3ab70a073eec0d4eb5f1f941f231e5ef42e0691ef244f94f6ba13cb762a6`.
- Windows phzapp.exe SHA-256 `19168039698eabd0e7d231d4fe170134b52bd368917837e84db0e75d64f12eff`;
  reliable dispatch RVA `0x4b9d20`, data header reads `0x4bc556..0x4bc565`,
  62-byte timing ACK serializer `0x4bb570`, parity dispatch `0x4da280`.
- Windows phzhost.exe SHA-256 `5b91fd7802cce2f37d0cd95387274c2324aa31bf9e41c8bbe48987f31474b1f0`.

Tests use independent header/ACK bytes, malformed and out-of-window ACKs,
reordering/duplicate/counter-wrap cases, parity isolation, and an actual
STUN/pinned-DTLS lifecycle whose peer independently checks the Hello header
and returns a hand-built 62-byte ACK. Existing loss/retry and memory-bound tests
use the current header layout. New-code coverage remains subject to the existing
80% CI gate. Live stock-host confirmation is still required.

The reported official-client display errors (Access lost/Access denied) are a
separate host capture problem. Correcting reliable framing does not establish
that those display errors are fixed.
