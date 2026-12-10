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

## Phaze 0.15.2 client queue-pressure behavior

Read-only comparison on 2026-12-10 used the operator-supplied latest Linux
package and installed Windows client. Both identify as 0.15.2:

- Linux `phzapp` SHA-256 `4e5ee24c85ed53d57d51d5fb7e2060671ef0f127f500741efc9d807242236ef3`.
  The encoded-picture enqueue branch at VA `0x8eb98a..0x8eb9ca` logs queue
  pressure and returns to message processing when the incoming allocation
  cannot be queued. Existing queued pictures remain in place.
- Windows `phzapp.exe` SHA-256 `e74c4b7d584b75c19292317b21bafc76005bcdf0a392c2fc3374b80c9d0c6224`.
  The encoded-picture branch at RVA `0x4ba38d` uses the queue helper at
  `0x4bb910..0x4bb984`: allocation failure logs the named queue and returns.
  This branch does not clear the queue, recreate the decoder, send a video
  stop/start pair, consume a recovery attempt or disconnect the session.

EvoParseq therefore explicitly selects drop-incoming behavior for Phaze video
queues on Windows, Linux (primary and additional outputs), and Android TV.
Queued compressed work, ordering and queue/memory limits remain bounded.
Dropped incoming buffers use the existing bounded reuse pool. A cumulative,
exponentially sampled overflow log avoids emitting a record for every dropped
picture. Other transports keep their previous overflow/recovery policy.

The stock Windows start/stop entry points at RVAs `0x4a4ba0`/`0x4a4c30`
reach helpers `0x4ba930`/`0x4bab20`, which send application messages 3/4.
This corroborates the existing interoperable stop/start commands, but does
not establish that queue pressure should trigger them. The 3-attempt limit,
30-second/30-progress-frame replenishment, 1-second request throttle, 5-second
recovery deadline and native-operation watchdogs are EvoParseq policy; no
matching stock policy has been established. They remain for actual decoder
failures and bounded native operations, rather than ordinary Phaze queue pressure.

These are observations of selected binary paths, not a published Phaze standard,
a complete reconstruction of every decoder error path, or a live validation of
all drivers. The inspected native decode paths can recreate decoder state on
stream initialization flags and continue processing after a failed decode; this
does not by itself establish equivalence with EvoParseq's HRESULT handling.
No vendor binary or implementation is incorporated into the repository.

## Phaze 0.15.2 decoder-error paths

The 2026-12-10 read-only review used the same two 0.15.2 client hashes above.
It followed decoder result propagation as well as the queue-pressure branch;
strings alone were not treated as proof of the caller's recovery behavior.

| Observed native path | Established behavior | EvoParseq applicability |
| --- | --- | --- |
| Windows client decode dispatch, RVA `0x4babd0`; failure continuation `0x4bad5e..0x4baf49` | A false decoder result retires the compressed queue entry and continues input processing, without sending stream stop/start from this path. Decoder state is recreated when the stream-initialization flag is present. | Preserve an initialized MF decoder for the specifically identifiable corrupt-stream-data error. |
| Windows MF software decoder, `0x4f5650..0x4f5a22` | ProcessInput failure (`0x4f56ee..0x4f5710`) or ProcessOutput failure (`0x4f59a4..0x4f59bf`) returns false after releasing temporary COM references. Stream-change negotiation is handled separately. | Reuse the result-handling principle, not the software decoder's CPU-buffer/readback path. |
| Windows Intel VPL (`0x4f3160..0x4f33d6`), NVIDIA parse (`0x4effd0..0x4f00bf`), AMD AMF (`0x4f3bb0..0x4f3d7f`) | Observed SDK failure arms report failure to the common caller. The boolean does not preserve a portable distinction between corrupt data, device loss, allocation and API failures. | Do not map opaque vendor errors to harmless damaged samples. Retain the existing backend fallback/error policy. |
| Linux common decode dispatch, VA `0x8eb3c0`; failure continuation `0x8eb522..0x8eb54d` | A false decode result retires the queue entry and continues processing; no network stop/start is issued in this branch. | Corroborates retaining stream/decoder state for an isolated rejected media sample. |
| Linux FFmpeg/VA-API, `0x94f799..0x94f80a` | While the hardware flag is active, the observed send-packet error arm increments a counter; the third such error marks software fallback at the next I-frame. This is not a three-error session disconnect rule. | Not adopted: EvoParseq Linux uses Vulkan Video, not FFmpeg/VA-API, and this work adds no CPU-decoded live-frame path. |

### Bounded implementation and supported APIs

Only Windows Phaze MF ProcessInput/ProcessOutput returning
`MF_E_INVALID_STREAM_DATA` (`0xC00D36CB`) is newly treated as a rejected sample.
Microsoft's [SDK error definition](https://github.com/microsoft/win32metadata/blob/main/generation/WinSDK/RecompiledIdlHeaders/um/Mferror.h)
identifies this as corrupt stream data. The documented
[ProcessInput contract](https://learn.microsoft.com/en-us/windows/win32/api/mftransform/nf-mftransform-imftransform-processinput)
describes recovering from nonfatal input-data errors by receiving further input.
This supports a narrow classification; it does not make arbitrary failed HRESULTs
safe to ignore. These are native Windows APIs, not W3C WebRTC guarantees.

The shared Phaze video policy retains the queued reference chain, decoder state,
generations and any pending recovery deadline. Rejected input increments the
known dropped-input count. An output error may concern older buffered input,
so it does not assert that the current input was dropped. A sampled
`video_invalid_sample_discarded` event counts the identified error operations.
Only timing-correlation metadata is forgotten after rejection, avoiding a later
output being assigned a misleading decode-residence measurement. No rejected
call is reported as a successful decoded frame or successful recovery.

Existing NEED_MORE_INPUT, stream-change negotiation and NOTACCEPTING drain/retry
handling remain. Device loss/reset/hang, memory/allocation errors, initialization,
presentation, parser/texture-validation and unknown failures retain their
existing handling, as do non-Phaze transports. Native-operation watchdogs and
recovery deadlines remain bounded. There is no new retry timer/thread, host
request, decoded-frame copy or CPU readback.

Linux Vulkan and Android MediaCodec errors are not reclassified from unrelated
FFmpeg, VPL, CUDA, AMF or MF codes. Complete stock-client error equivalence and
live behavior on every driver are not established. The tests inject SDK results
at the real MF result boundary without creating a live decoder; hardware/session
validation remains required. No vendor implementation/binary is included.
