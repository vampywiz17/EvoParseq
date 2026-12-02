//! Shared offline fixtures only. Never compile this module into live playback.
//! Native adapters upload/capture synthetic pictures; this file owns every
//! sample, reference conversion, comparison and precision classification.
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug)]
pub struct Case {
    pub width: u32,
    pub height: u32,
    pub frame: u32,
    pub full_chroma: bool,
    pub ten_bit: bool,
    pub full_range: bool,
    ramp: bool,
}
#[derive(Debug)]
pub struct Comparison {
    pub pixels: usize,
    pub mismatches: usize,
    pub max_error: f32,
    /// Actual capture encoding; an eight-bit capture cannot prove ten-bit output.
    pub capture_bits: u8,
    pub distinct_red: usize,
}
impl Case {
    pub fn moving(frame: u32, full_chroma: bool, ten_bit: bool, full_range: bool) -> Self {
        Self {
            width: 16,
            height: 8,
            frame,
            full_chroma,
            ten_bit,
            full_range,
            ramp: false,
        }
    }
    pub fn ramp(full_chroma: bool, full_range: bool) -> Self {
        Self {
            width: 1024,
            height: 16,
            frame: 0,
            full_chroma,
            ten_bit: true,
            full_range,
            ramp: true,
        }
    }
    pub fn sample(self, x: u32, y: u32) -> [u16; 3] {
        let scale = if self.ten_bit { 4 } else { 1 };
        if self.ramp {
            return [x.min(1023) as u16, 512, 512];
        }
        let position = (x + (self.frame % self.width) * 2) % self.width;
        let chroma_x = if self.full_chroma { x } else { x & !1 };
        let bar = (chroma_x + (self.frame % self.width) * 2) % self.width < 4;
        let gray = y >= self.height / 2;
        let luma = if gray {
            64 + position * 128 / self.width
        } else if position < 4 {
            160
        } else {
            96
        };
        let fine = if self.ten_bit {
            (x + y + self.frame % 4) % 4
        } else {
            0
        };
        // The 4:2:0 reference uses constant chroma, avoiding a claim about a
        // driver's unmeasured chroma reconstruction filter. Full chroma has edges.
        let (u, v) = if !self.full_chroma {
            (112, 144)
        } else if gray {
            (128, 128)
        } else if bar {
            (96, 160)
        } else {
            (144, 112)
        };
        [
            (luma * scale + fine) as u16,
            (u * scale) as u16,
            (v * scale) as u16,
        ]
    }
    pub fn rgb(self, x: u32, y: u32) -> [f32; 4] {
        let [y, u, v] = self.sample(x, y).map(f32::from);
        let scale = if self.ten_bit { 4. } else { 1. };
        let max = if self.ten_bit { 1023. } else { 255. };
        let (y, u, v) = if self.full_range {
            (y / max, (u - 128. * scale) / max, (v - 128. * scale) / max)
        } else {
            (
                (y - 16. * scale) / (219. * scale),
                (u - 128. * scale) / (224. * scale),
                (v - 128. * scale) / (224. * scale),
            )
        };
        [
            y + 1.5748 * v,
            y - 0.187324 * u - 0.468124 * v,
            y + 1.8556 * u,
            1.,
        ]
        .map(|v| v.clamp(0., 1.))
    }
    pub fn plane(self, channel: usize) -> Result<Vec<u8>, &'static str> {
        if channel > 2 {
            return Err("invalid reference plane");
        }
        let step = if channel != 0 && !self.full_chroma {
            2
        } else {
            1
        };
        let mut bytes = Vec::new();
        for y in (0..self.height).step_by(step) {
            for x in (0..self.width).step_by(step) {
                let value = self.sample(x, y)[channel];
                if self.ten_bit {
                    bytes.extend_from_slice(&(value << 6).to_le_bytes());
                } else {
                    bytes.push(value as u8);
                }
            }
        }
        Ok(bytes)
    }
    /// The original decoder texture's documented DXGI packing, not RGB upload.
    pub fn dxgi(self) -> (Vec<u8>, u32) {
        if !self.full_chroma {
            let mut bytes = self.plane(0).unwrap();
            for y in (0..self.height).step_by(2) {
                for x in (0..self.width).step_by(2) {
                    for value in &self.sample(x, y)[1..] {
                        if self.ten_bit {
                            bytes.extend_from_slice(&(*value << 6).to_le_bytes());
                        } else {
                            bytes.push(*value as u8);
                        }
                    }
                }
            }
            (bytes, self.width * if self.ten_bit { 2 } else { 1 })
        } else {
            let mut bytes = Vec::new();
            for y in 0..self.height {
                for x in 0..self.width {
                    let [y, u, v] = self.sample(x, y);
                    if self.ten_bit {
                        bytes.extend_from_slice(
                            &(u32::from(u)
                                | (u32::from(y) << 10)
                                | (u32::from(v) << 20)
                                | (3 << 30))
                                .to_le_bytes(),
                        );
                    } else {
                        bytes.extend_from_slice(&[v as u8, u as u8, y as u8, 255]);
                    }
                }
            }
            (bytes, self.width * 4)
        }
    }
    fn compare(
        self,
        capture_bits: u8,
        tolerance: f32,
        mut read: impl FnMut(usize, usize) -> Option<[f32; 4]>,
    ) -> Result<Comparison, &'static str> {
        let mut report = Comparison {
            pixels: 0,
            mismatches: 0,
            max_error: 0.,
            capture_bits,
            distinct_red: 0,
        };
        let mut red = BTreeSet::new();
        for y in 0..self.height as usize {
            for x in 0..self.width as usize {
                let actual = read(x, y).ok_or("truncated reference capture")?;
                let expected = self.rgb(x as u32, y as u32);
                let error = actual
                    .into_iter()
                    .zip(expected)
                    .map(|(a, b)| {
                        if a.is_finite() {
                            (a - b).abs()
                        } else {
                            f32::INFINITY
                        }
                    })
                    .fold(0., f32::max);
                report.pixels += 1;
                report.mismatches += usize::from(error > tolerance);
                report.max_error = report.max_error.max(error);
                red.insert((actual[0].clamp(0., 1.) * 65535.).round() as u16);
            }
        }
        report.distinct_red = red.len();
        Ok(report)
    }
    pub fn rgba8(self, bytes: &[u8], pitch: usize, bgra: bool) -> Result<Comparison, &'static str> {
        if pitch < self.width as usize * 4 {
            return Err("short reference row");
        }
        self.compare(8, 3. / 255., |x, y| {
            let p = bytes
                .get(y.checked_mul(pitch)?.checked_add(x * 4)?..)?
                .get(..4)?;
            let rgb = if bgra {
                [p[2], p[1], p[0], p[3]]
            } else {
                [p[0], p[1], p[2], p[3]]
            };
            Some(rgb.map(|v| f32::from(v) / 255.))
        })
    }
    pub fn rgba16f(self, bytes: &[u8], pitch: usize) -> Result<Comparison, &'static str> {
        if pitch < self.width as usize * 8 {
            return Err("short reference row");
        }
        self.compare(16, 0.00055, |x, y| {
            let p = bytes
                .get(y.checked_mul(pitch)?.checked_add(x * 8)?..)?
                .get(..8)?;
            Some(std::array::from_fn(|c| {
                half(u16::from_le_bytes([p[c * 2], p[c * 2 + 1]]))
            }))
        })
    }
    pub fn rgb10(self, bytes: &[u8], pitch: usize) -> Result<Comparison, &'static str> {
        if pitch < self.width as usize * 4 {
            return Err("short reference row");
        }
        self.compare(10, 3. / 1023., |x, y| {
            let p = bytes
                .get(y.checked_mul(pitch)?.checked_add(x * 4)?..)?
                .get(..4)?;
            let p = u32::from_le_bytes(p.try_into().ok()?);
            Some([
                (p & 1023) as f32 / 1023.,
                ((p >> 10) & 1023) as f32 / 1023.,
                ((p >> 20) & 1023) as f32 / 1023.,
                ((p >> 30) & 3) as f32 / 3.,
            ])
        })
    }
}
fn half(bits: u16) -> f32 {
    let sign = if bits & 0x8000 == 0 { 1. } else { -1. };
    let exponent = (bits >> 10) & 31;
    let fraction = f32::from(bits & 1023) / 1024.;
    sign * match exponent {
        0 => fraction * 2f32.powi(-14),
        31 => {
            if fraction == 0. {
                f32::INFINITY
            } else {
                f32::NAN
            }
        }
        e => (1. + fraction) * 2f32.powi(i32::from(e) - 15),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn rgba(case: Case) -> Vec<u8> {
        (0..case.height)
            .flat_map(|y| {
                (0..case.width).flat_map(move |x| case.rgb(x, y).map(|v| (v * 255.).round() as u8))
            })
            .collect()
    }
    #[test]
    fn shared_reference_detects_wrong_frames_planes_stride_and_eight_bit_capture_limits() {
        for full in [false, true] {
            for ten in [false, true] {
                for range in [false, true] {
                    let first = Case::moving(0, full, ten, range);
                    let next = Case::moving(1, full, ten, range);
                    let bytes = rgba(first);
                    let checked = first.rgba8(&bytes, 64, false).unwrap();
                    assert_eq!(checked.mismatches, 0);
                    assert_eq!(checked.pixels, 128);
                    assert_eq!(checked.capture_bits, 8);
                    assert!(next.rgba8(&bytes, 64, false).unwrap().mismatches > 0);
                    assert!(first.rgba8(&bytes[..100], 64, false).is_err());
                    assert!(first.rgba8(&bytes, 63, false).is_err());
                    assert!(first.plane(3).is_err());
                    for channel in 0..3 {
                        let expected = 128 * if ten { 2 } else { 1 }
                            / if channel > 0 && !full { 4 } else { 1 };
                        assert_eq!(first.plane(channel).unwrap().len(), expected);
                    }
                    let (native, pitch) = first.dxgi();
                    assert_eq!(native.len(), pitch as usize * if full { 8 } else { 12 });
                    let mut swapped = bytes.clone();
                    for pixel in swapped.as_chunks_mut::<4>().0 {
                        pixel.swap(0, 2);
                    }
                    assert!(first.rgba8(&swapped, 64, false).unwrap().mismatches > 0);
                    assert_eq!(first.rgba8(&swapped, 64, true).unwrap().mismatches, 0);
                }
            }
        }
    }
    #[test]
    fn half_reference_handles_finite_subnormal_and_nonfinite_encodings() {
        assert_eq!(half(0), 0.);
        assert_eq!(half(0x3c00), 1.);
        assert_eq!(half(0xbc00), -1.);
        assert_eq!(half(1), 2f32.powi(-24));
        assert!(half(0x7c00).is_infinite());
        assert!(half(0x7c01).is_nan());
        let case = Case::ramp(true, true);
        assert_eq!(case.sample(0, 0), [0, 512, 512]);
        assert_eq!(case.sample(1023, 0), [1023, 512, 512]);
        assert!(case.rgba16f(&[], 8192).is_err());
        assert!(case.rgb10(&[], 4096).is_err());
        assert!(case.rgba16f(&[], 1).is_err());
        assert!(case.rgb10(&[], 1).is_err());
    }

    #[test]
    fn a_ten_bit_container_does_not_prove_more_than_eight_bit_precision() {
        // Full-range neutral chroma makes BT.709 RGB exactly equal to Y.
        // Build native RGB10 words directly, independent of the RGB reference.
        let case = Case::ramp(true, true);
        let pack = |collapsed: bool| -> Vec<u8> {
            (0..case.height)
                .flat_map(|_| {
                    (0..1024u32).flat_map(move |level| {
                        let level = if collapsed {
                            let eight = (level * 255 + 511) / 1023;
                            (eight * 1023 + 127) / 255
                        } else {
                            level
                        };
                        (level | (level << 10) | (level << 20) | (3 << 30)).to_le_bytes()
                    })
                })
                .collect()
        };
        let precise = case.rgb10(&pack(false), 4096).unwrap();
        assert_eq!(precise.mismatches, 0);
        assert_eq!(precise.distinct_red, 1024);
        let collapsed = case.rgb10(&pack(true), 4096).unwrap();
        assert_eq!(collapsed.capture_bits, 10);
        assert_eq!(collapsed.distinct_red, 256);
        // Pixel tolerance alone cannot distinguish all 8-bit rounding errors;
        // the native ramp tests must also enforce the distinct-level criterion.
        assert_eq!(collapsed.mismatches, 0);
    }
}
