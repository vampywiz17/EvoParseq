# EvoParseq session and client audit

## Client boundaries

Scope covers the Windows package in `client/`, its Cargo lock, shared Rust
modules included by path, their tests, the host library and a release string
inspection of the native Windows artifact from b229947. A text match alone
cannot establish an active transport.

| Area | Finding |
| --- | --- |
| Entry points | The GUI uses host keys, `client/src/session.rs` and the independent host library. No selectable account or legacy session engine. The presentation test now checks the allowed values directly. |
| Dependencies | No lowlat SDK or host-interop package in the client lock. The webrtc-ice, webrtc-util and webrtc-mdns crates provide networking components. The file-level imports in `client/src/lib.rs` retain the shared media, codec, color and diagnostics implementations. Iced owns the new application UI. |
| UI | `client/src/desktop.rs` and `client/src/gui/` define the Iced light/dark application and glass toolbar/flyout. The client no longer imports `app_style.rs`, `desktop_forms.rs`, the old widget factory or session badge. The former Win32 host-manager and session-dialog files were deleted. The retained Windows video HWND adapter translates platform events and preserves the documented MF/D3D11 surface lifetime. |
| Framing | `video_stream.rs` includes the old metadata inspector, its header/configuration tests, codec detection and Annex B tools. The GUI constructs the default inspector without configuring a proprietary header. Preserve H.264, HEVC, SPS parsing and parameter caches. |
| Queues | `video_windows.rs` enables the optional overflow policy only when the window requests it. `client/src/gui/video_window.rs` returns false and tests that choice. `video_output.rs` retains that policy and its four Phaze-specific regression tests. |
| Provenance | `codec_initialization.rs` and `frame_timing.rs` mention lowlat in comments. Preserve attribution and licensing. LowLatency denotes a presentation mode. The shared host library also has historical comparisons in session, protocol, transport and recovery comments. |
| Binary | ASCII and UTF-16 scans found `phaze_compressed_queue_full` from the shared queue. Case-insensitive hits in ParseCertificate, ParseComponent and a split lowLatency string do not identify old engines. Short binary matches for BUD are inconclusive. |

Recheck with `cargo tree --locked --manifest-path client/Cargo.toml`, inspect
the path imports including nested modules, then check the Windows artifact
and surrounding strings. Keep the older packages and media regressions
independent of GUI protocol selection.

## Transport decisions

The reference review used [native references](NATIVE_REFERENCES.md),
`src-native/src/bud_media.rs`, `lowlat_ingress.rs` and
`src-native/crates/host-interop/src/wire.rs`. Their reusable ideas are a
generation boundary, decoder-triggered keyframe requests, bounded delivery,
timing feedback and separate loss-repair accounting. EvoParseq retains its
own authenticated datagram format. Live generation stays at zero until
dynamic stream changes exist.

* Keep one in-flight encoded frame and one bounded worker handoff. Check
  pacing credit before building the datagram. An expired reference requires
  recovery. Dropping arbitrary deltas can corrupt later pictures.
* An ACK already due gets priority over another read. Preserve the 32-packet
  or 10 ms policy and 64-bit history. Only new transmissions arm a new
  500 ms feedback timeout after backoff. An older hole alone should not
  keep reducing the bitrate after newer data was acknowledged.
* Replace the per-fragment tree and payload allocations with an indexed
  range table and contiguous encoded bytes. The in-order path transfers
  ownership to the caller. Out-of-order completion can require another
  buffer of up to 4 MiB. Duplicate checks and the total size limit remain.
  Decoder surfaces, GPU conversion and presentation are unchanged.
* The receiver retains one incomplete frame. Cross-frame reordering can
  therefore trigger IDR recovery. A delayed or lost large IDR remains costly.
  The adaptive controller still scans pending records per ACK. Profile this
  under high RTT and high bitrate before adding a more complex index.

## Validation still needed

Compare the same screen recording at fixed resolution, FPS, bitrate cap and
GPU on direct, forced TURN/UDP, TCP and TLS. Include window drags after idle,
fast motion, short bursts of loss, reordering and abrupt client termination.
Record first presentation, p50/p95/p99 inter-presentation gaps, time to
recover, IDR frequency, actual bitrate and CPU. Use an external high-speed
camera for glass-to-glass latency and identical offline source frames for
quality comparisons. No live pixel readback. Missing counters stay unknown.

Only consider deadline-aware selective repair if a measured RTT plus decode
margin fits the remaining frame budget. Compare bounded parity for burst
loss against its bandwidth cost before negotiating a new capability.
Synthetic loopback validates protocol behavior and buffer ownership.
It cannot establish physical GPU quality, carrier performance or scanout.
