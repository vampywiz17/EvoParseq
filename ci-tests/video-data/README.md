# Compressed reference data

MIT-licensed lowlat decoder fixtures, pinned to
`5f8db5689e55de0d396b0520824caa9fc053dd86` in
https://github.com/nomi-san/lowlat/tree/5f8db5689e55de0d396b0520824caa9fc053dd86/crates/decode/tests/data/fixtures
(license retained in `LICENSE-lowlat`). Only the first three access units are used:

| Local name | Upstream name | Visible size | Input |
| --- | --- | --- | --- |
| hevc-ipp | hevc-ipp | 144 x 144 | 4:2:0, 8 bit |
| hevc-main10 | hevc-main10 | 256 x 256 | 4:2:0, 10 bit |
| hevc-444-main10 | hevc-nvenc-444-10 | 256 x 256 | 4:4:4, 10 bit |

`prepare_video_fixtures.rs` uses FFmpeg `hevc_metadata` to insert AUD and explicit
limited-range BT.709 VUI; compressed picture data is not re-encoded. FFmpeg then
independently decodes RGBA8 references. Used version:
`deployment-762-g504a455` (FFmpeg Copyright 2000-2021). No upstream executable,
host encoder, account or credentials are used.

Regenerate with `rustc --edition=2021 ci-tests/prepare_video_fixtures.rs -o prepare-video-fixtures`,
then `prepare-video-fixtures <lowlat-checkout-containing-the-pin> ci-tests/video-data`
with FFmpeg on PATH. The tool selects fixed flat 5x5 neighborhoods on an 8-pixel
grid from the independent reference, never from a GPU capture. Different FFmpeg
versions may require an explicit reference review; do not silently replace data
or increase tolerances to accept a failing native result.

`.bin`: three u32 little-endian lengths, each followed by an Annex-B access unit.
`.samples`: for each of three frames, u16 little-endian point count, then
`x:u16, y:u16, R:u8, G:u8, B:u8, A:u8`. These RGB8 samples cannot prove 10-bit
output precision; the independent synthetic ramp handles that separately.

SHA-256:

```text
91fce7bfb08b9efd3dbe9bdcd716e0fac42ea81bc3038c496fbac81f0717fd09  hevc-444-main10.bin
24fa3f6b23efc6b9c0f1ce4ff69c18d0b8efd1efe997267606c8510b7979b2bd  hevc-444-main10.samples
287a00872be33d718d77d41674bcaa89f4550a9e954f83118209b781ecc23b28  hevc-ipp.bin
168d44743c98d19c171c3b534c0497d32f68fa2bede17386de2bde97f796abb8  hevc-ipp.samples
867babaecb410ce351d27108e4ed693fae4efd3205c1d366a3bc8e6a1d394744  hevc-main10.bin
ce225b4e9f6d4b0d57d6d01f688accc32c1da785584b1d03090142803704a09c  hevc-main10.samples
```
