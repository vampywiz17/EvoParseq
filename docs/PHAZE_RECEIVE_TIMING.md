# Phaze receive timing and Android bitrate

Issue #51 reports 10–15 Mbit/s on Android versus 30–35 Mbit/s on desktop
on the same network after the ARMv7 AEAD improvement. The configured maximum
is not an actual encoder target or measured payload rate. No fresh device log
or hardware comparison was available for this change.

## Confirmed estimation defect

The receive loop decrypts and dispatches a datagram before reading the next.
Measuring packet spacing after dequeue therefore includes local processing
when packets are already queued. A synthetic 1200-byte train with 300 us receive
spacing and 800 us application spacing reproduces 32 versus 12 Mbit/s feedback.
This establishes an estimator defect, not the cause of every hardware slowdown.

The shared Phaze carrier now retains receive metadata. Linux and Android request
`SO_TIMESTAMPNS_NEW` and read ancillary metadata with `recvmsg`, through Tokio's
documented `UdpSocket::async_io` readiness integration. The fixed time64 payload
supports both Android ABIs without the legacy 2038 limitation. This is a native
OS API, independent of WebRTC/IETF transport policy. Windows and carriers without
metadata retain monotonic application timing. Unsupported socket options do not
fail the connection. TURN retains the timestamp in its existing bounded queue;
TCP/TLS timestamps mean complete-frame arrival at the existing reader, not UDP
wire arrival. No extra task, queue or timer is introduced.

Each packet train uses one clock: all eligible samples must have kernel metadata,
otherwise the entire train uses application time. Clock-source changes reset
smoothing. Reversed timestamps and zero-span trains produce no estimate. Equal
timestamps count within a positive-span train, including coalesced DTLS records.
Missing packets still break adjacent intervals. Authentication, ACK layout,
sequence validation, RTT, liveness, routing and requested bitrate limits remain
unchanged. WebRTC and lowlat adapters are outside this change.

## Limits and diagnostics

Kernel timestamps are software receive timestamps, not verified NIC timestamps
or a guarantee of nanosecond accuracy. Driver batching can still affect spacing.
They use realtime: backward clock steps invalidate the train; forward steps can
produce conservatively low feedback. The fallback can still underestimate a
queued train. There is no invented minimum bandwidth or compensation factor.

At the existing 500 ms stats cadence, the shared `phaze_network` event
`bandwidth_feedback` records the latest newly generated low/high feedback in
bytes/second, its clock source, interval count, selected receive gap and
application gap. These are distinct from `received_mbps`, video payload rate
and the requested maximum. The actual host encoder target remains unknown.
All three clients consume the shared event; no credentials or server text is
included. A normal Android diagnostic report can establish whether kernel timing
is available and whether local processing previously distorted the feedback.

Regression tests are synthetic and run in CI: queued packet trains, incomplete
metadata, clock changes, batching, ACK serialization, TURN queue retention,
stream framing, time64 parsing and IPv4/IPv6 loopback. No diagnostic APK or
manual installation is required. Real device throughput improvement still needs
normal-client validation with comparable codec, resolution, FPS and content.

References:

- [Linux kernel timestamping documentation](https://docs.kernel.org/networking/timestamping.html)
- [Tokio UdpSocket::async_io](https://docs.rs/tokio/latest/tokio/net/struct.UdpSocket.html#method.async_io)

## Follow-up: stuttering after the estimate improves

The user confirmed that Android now sometimes reaches 30 Mbit/s, but the stream
stutters there while Parsec/BUD with the same codec, resolution and FPS does not.
Only the remote stream stutters; the host does not slow down locally. This does
not establish packet loss, decoder starvation or the CPU stage responsible.
Phaze and Parsec use the same Android MediaCodec pipeline; the Phaze DTLS and
reassembly path before it remains distinct.

The shared live Phaze receiver now uses the documented `Connection::recv_into`
API with a retained plaintext buffer. Each record is still authenticated and
dispatched before the next, including coalesced datagrams. The API retains both
DTLS engine and caller capacity. It appends compressed plaintext bytes into the
caller buffer, so this trades a small compressed-data copy for avoiding repeated
buffer allocation; it does not change decoded-frame processing or claim zero
copy. The synthetic timing comparison did not show a meaningful speedup from
buffer reuse alone, and no device jitter improvement is claimed.

Android's `opt-level = "s"` also applied to the DTLS engine despite the existing
speed overrides on the AES/GHASH crates. A narrow `purecrypto` package override
now uses level 3. Other application packages retain their original settings.
The existing isolated synthetic CI fixture compares both profiles, both receive
APIs and both AES-GCM suites, checking plaintext, pinned certificates, record
boundaries, replay rejection, tampered-tag rejection and retained caller capacity.
No installed test application or credentials are required.

Representative median times from [CI run 46982227041](https://github.com/vampywiz17/EvoParseq/actions/runs/46982227041)
on **emulated Cortex-A7**, 512 records/run, five runs, patched AEAD:

| Suite / API | Android size profile | DTLS level 3 | Reduction |
| --- | ---: | ---: | ---: |
| AES-128-GCM / recv_into | 63.04 us/record | 51.09 us/record | 19.0% |
| AES-256-GCM / recv_into | 87.89 us/record | 61.02 us/record | 30.6% |

These are comparative emulation results, not measured TV throughput, CPU
utilization or a guarantee of smoother playback. In particular they do not
measure the ARM64 decoder path. Normal-client diagnostic reports must still
distinguish transport delays from queue depth/wait, frame drops and MediaCodec
feed/output behavior if stuttering persists.

Profile API: [Cargo profiles and package overrides](https://doc.rust-lang.org/cargo/reference/profiles.html).

## Android log export follow-up

The next normal-client test reported only a slight improvement and continued
stuttering. Its device report confirmed a 32-bit ARMv7 Android 14 process. Across
123 logged train samples, unweighted mean application spacing was 206.7 us and
kernel spacing 19.7 us. These are selected train measurements, not a CPU profile,
full-session throughput measurement or proof that the network is loss-free.
They indicate local processing/scheduling/queue effects but do not identify the
responsible stage. The request was 60 FPS with a 50 Mbit/s maximum; the actual
encoded dimensions and actual video payload rate were absent from the log.

Inspection also found that Android's existing ZIP export included the event log
and device information but omitted the playback snapshots already visible to
the UI. Opt-in `phaze_playback` entries now retain whitelisted playback fields
every two seconds using the existing stats poll and bounded event logger. The
OS-free cadence and field selection live in shared Rust and have synthetic
regression tests. Disabled logging performs no extra queue snapshot or event
serialization; there is no new thread, timer, decoded-frame copy or readback.

Entries include observed codec/component/geometry, actual received/payload rates,
Surface output releases/skips, compressed queue depth/peak/bytes, accepted/dropped
compressed units, recovery state and measured queue wait. Queue wait is null
until a measurement exists. Compressed units include configuration units and
must not be treated as pictures. Surface releases are successful MediaCodec
release calls, not proof of compositor display or scanout. The component name
does not establish hardware execution. The stage is the last observed backend
stage, not a measured duration of a blocked operation. Raw errors, account data,
URLs and arbitrary status fields are excluded from the exported event.

The existing ZIP exporter already includes these events, including after
disconnect. No helper APK or special startup variable is needed. A fresh normal
session report can then distinguish queue starvation, queued-work buildup and
output skipping; the remaining cause is not declared fixed without that data.

## Receive-stage diagnostics after the 60/120 FPS comparison

The next report used **60 and 120 FPS**, both requesting a 50 Mbit/s maximum.
Both sessions observed HEVC, 2560x1440, 8-bit, and the same reported component
`c2.amlogic.hevc.decoder`. Excluding the first/last six seconds gives:

| Request | Window | Accepted compressed units/s | Surface releases/s | New queue drops | Output skips |
| --- | ---: | ---: | ---: | ---: | ---: |
| 60 FPS | 54.918 s | 54.94 | 54.88 | 0 | 3 |
| 120 FPS | 50.561 s | 82.59 | 82.53 | 0 | 3 |

Sampled queue depth was zero in both steady windows. Latest sampled queue waits
were below one millisecond. The 60 FPS startup had one queue-full recovery and
33 dropped compressed units; the steady-state drop count did not grow. This
does not establish the absence of brief unsampled stalls or compositor drops,
but it shows that the lower handoff rate already exists before the decoder
queue. Video payload samples averaged about 29.39 versus 24.27 Mbit/s, so raising
the requested FPS did not imply more actual video bytes. These sampled rates
are not full-session byte-counter averages. Separate user checks changing host
refresh and requesting PCM did not visibly improve the stutter.

The shared carrier now provides opt-in `phaze_network` / `receive_progress`
events at the existing 500 ms stats cadence. Windows, Linux and Android enable
the same Rust implementation only when their existing event logging is enabled.
No protocol, ACK bytes, routing, retry/transport timer, queue ownership or
decoded-frame path changes. There is no new thread, timer or dependency.

- Every 67th carrier datagram measures DTLS feed/read, reliable-message handling,
  ACK encryption, transport flush and the full receive iteration. Coalesced
  records are summed into the same sampled datagram. The iteration excludes the
  initial receive wait, but includes processing, housekeeping and write waits.
- While enabled, audio decode, video sink and platform poll operations are timed
  individually. `last_audio_codec` records the actual decoded codec, allowing a
  PCM request to be distinguished from its observed result.
- Valid fragment observations count retry-marked, duplicate and below-highest
  arrivals. `frontier_gap_span` counts sequence positions up to the highest seen
  packet, including already buffered positions; it is **not a lost-packet count**.
  Retransmission markers and reordering also do not identify their network cause.
- Video handoff intervals are separate from the kernel timestamps of the carrier
  datagrams that unblocked them. These are not host capture timestamps. Repairs
  and batching can unblock several units together. Missing kernel metadata stays
  unknown; reversed kernel intervals are counted rather than clamped to zero.
- Each duration includes its observation count; unobserved values are null.
  Sampled datagram means cannot simply be added to all-audio or all-video means.
  `interval_ms` describes the report window. Logging toggles reset the measurement
  epoch, taking effect by the next existing stats poll. CI builds may include
  `ci_revision` (GitHub's checkout revision, possibly a PR merge commit); local
  builds without this environment value report null.

These are elapsed wall times, **not CPU busy time**. Scheduling, native API and
I/O waits can contribute. Only documented Rust
[`Instant`](https://doc.rust-lang.org/std/time/struct.Instant.html) APIs are used;
their platform clock limitations still apply. Disabled tracing performs no new
diagnostic clock reads, serialization or packet-buffer copies. Each report
summary is boxed only when an enabled report is emitted, keeping the general
network/signaling event variants small; it is not an allocation per packet.
The synthetic
tests cover sampling/reset behavior, unknown/invalid clocks, observed duration
aggregation, unchanged ACK/frame results and the real encrypted receive loop
with generated identities and synthetic video/PCM packets. Device validation is
still needed to attribute the remaining stuttering to a measured stage.
