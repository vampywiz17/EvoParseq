# Offline native video references

These are synthetic, account-free diagnostics. They do not capture live sessions,
change transport selection, or enable readback in a normal release. Shared Rust
owns pattern generation, native plane packing, expected pixels and comparison.
Windows/D3D11, Linux/Vulkan and Android/MediaCodec provide native adapters only.
No encoder or new production dependency is introduced.

`ci-tests/video_reference.rs` provides moving color edges, gray ramps, frame
identity, 4:2:0/4:4:4, 8/10-bit and limited/full BT.709 references. Negative tests
reject stale frames, swapped channels, malformed row strides and truncated data.
The 4:2:0 pattern has constant chroma, avoiding assumptions about a driver's
chroma reconstruction filter. A separate 1024-level ramp detects 8-bit collapse.

Compressed HEVC clips and independently decoded sample pixels are shared too;
see `ci-tests/video-data/README.md` for provenance and regeneration. They exercise
actual decoder submission, parameter parsing and presentation, rather than only
testing a synthetic shader input. Samples compare flat interior regions, with a
fixed eight-code-value RGB8 tolerance. Capture output never defines its reference.

## Execution and limits

- Windows: `cargo test --locked --manifest-path src-native/Cargo.toml reference_tests -- --nocapture --test-threads=1`.
  Raw inputs pass through the production VideoProcessorBlt and pre-Present
  backbuffer capture. With the default `vendor-video` feature, compressed clips
  pass through the direct D3D11 decoder and the same presenter. Native decoder
  capabilities gate unsupported cases. RGB10 ramp captures require over 256
  distinct levels; an RGB8 capture cannot establish 10-bit output precision.
- Linux: `cargo test --locked --manifest-path linux/Cargo.toml --test video_planes -- --ignored --nocapture`.
  This required offscreen test also runs on Mesa software Vulkan in CI. It uses
  the production plane bindings and WGSL on moving 4:4:4 input, plus an Rgba16Float
  ramp capture. `cargo test --locked --manifest-path linux/Cargo.toml linux_known_hevc -- --nocapture`
  additionally exercises the production Vulkan Video decoder if the device
  advertises the required extensions and per-format capabilities. No Vulkan
  Video hardware on a runner is reported as UNSUPPORTED, not verified decoding.
- Android: CI builds both ABIs and an isolated offline instrumentation APK using
  `--features video-reference-tests`, separate JNI output in
  `android-tv/app/src/reference/jniLibs`, and
  `gradle -PvideoReferenceTests assembleReference assembleReferenceAndroidTest lintReference`.
  Install both APKs from `EvoParseq-Android-TV-offline-video-tests`, then run:

  ```sh
  adb shell am instrument -w app.evoparseq.tv.videoReference.test/app.evoparseq.tv.VideoReferenceInstrumentation
  ```

  The test application ID is `app.evoparseq.tv.videoReference`; it does not open
  the normal client's profile. MediaCodec receives all three units and a test-only
  EOS drains its finite input. PixelCopy checks the final SurfaceView picture
  against the shared final-frame samples, allowing asynchronous Surface updates
  only until the shared Rust deadline. Android's current adapter explicitly
  reports 4:4:4 unsupported. PixelCopy ARGB8888 checks Main10 decoding/color only,
  not 10-bit presentation precision. No runnable case returns a failed diagnostic,
  not a fabricated success. Normal APKs omit the fixture data and EOS/capture hooks.

Compressed RGB samples establish agreement within their fixed tolerance, not
exact presentation timestamps: visually similar consecutive pictures can match
the same RGB8 reference. The separate moving synthetic patterns have deliberately
distinct frame identities and test stale-frame rejection without that ambiguity.

Native setup or pixel mismatch after a capability was advertised fails the test.
UNSUPPORTED messages are deliberate hardware/profile limits; CI build success
does not establish Android hardware decoding or NVIDIA 4:4:4 support. These need
separate runs on the target hardware. Offscreen float precision proves the tested
render target only, not compositor, monitor, HDR or scanout precision.

Readbacks are limited to these offline tests. Conversion and backbuffer capture
are GPU processing and diagnostic copies, not the application's Zero copy mode.
The normal client's decoder-surface and presentation paths retain their existing
behavior.
