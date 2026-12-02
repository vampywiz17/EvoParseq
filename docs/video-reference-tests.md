# Automated synthetic video tests

These tests run automatically in the existing GitHub CI workflows. They use generated data and require no user-installed test app, ADB connection, host, account, recorded video, external codec, or physical GPU/TV validation step. The normal Windows, Linux and Android clients retain their playback behavior.

## Shared Rust checks

`ci-tests/video_reference.rs` generates moving color edges, gray ramps and distinct frame identities in memory. The same source is included under `cfg(test)` in Windows, Linux and Android's Rust core. It covers:

- 4:2:0 and 4:4:4, 8-bit and 10-bit plane dimensions and packing;
- limited/full-range BT.709 conversion and RGB/BGRA interpretation;
- rejected stale frames, swapped channels, truncated data and wrong row strides;
- a 1024-level ramp that distinguishes genuine sample precision from 8-bit values stored in a 10-bit container;
- finite, subnormal and nonfinite half-float encodings used by the comparator.

The shared `codec_initialization` tests construct HEVC metadata headers directly in Rust. They exercise the production inspector, parameter cache and system decoder configuration model across changing geometry, chroma and bit depth. These deliberately bounded syntax prefixes are parser inputs, not decodable video clips. They never invoke a codec or claim successful hardware decoding. The existing synthetic H.264 parameter checks run alongside them.

## Software Vulkan check in CI

The existing Linux `video_planes` integration test uploads generated 4:4:4 planes to the production plane adapter and shader. It checks three distinct moving frames at each supported test depth/range and a 1024-level precision ramp. The reference owns the expected pixels; captured output does not define its own reference. The unused array layer stays black to detect wrong layer selection. RGB8 and float captures have separate precision expectations.

CI explicitly runs this test using the isolated Mesa software Vulkan driver already provisioned by the Linux workflow. The ordinary unit-test invocation keeps its existing separate-renderer-test marker; the required CI command executes it with `--ignored`. Missing software-renderer setup or a pixel mismatch fails that CI step. No optional physical-device case is reported as a successful test.

Windows's normal measured suite, Android's host-side Rust tests and Linux's measured suite run the shared CPU checks. Linux includes the source as `linux_video_reference` so the existing `linux_` CI/Flatpak filter selects every shared CPU case. Linux also runs the shader check in its existing coverage job. Changes to the shared test source trigger the Android and Flatpak workflows too. There is no additional instrumentation APK, test-only Android build feature, JNI capture path or hardware decoder adapter.

## Meaning of a passing result

A pass establishes the tested parsing, generated sample layout, comparison rules and software-rendered conversion. It does not establish NVIDIA or MediaCodec decoding capability, physical 10-bit output, HDR, compositor, monitor or scanout precision. No end-user test is needed to complete this PR.

Pixel readback remains confined to the synthetic software-renderer test. That conversion and readback are diagnostic processing, not the application's Zero copy mode. No live-session readback or transport behavior is added.
