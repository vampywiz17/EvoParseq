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
