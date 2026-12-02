//! Compressed, offline HEVC fixtures and independent FFmpeg pixel references.
//! These are test data, not a codec/runtime dependency of the application.
use crate::video_reference::Comparison;
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug)]
pub struct Clip {
    pub name: &'static str,
    pub width: u32,
    pub height: u32,
    pub ten_bit: bool,
    pub full_chroma: bool,
    bytes: &'static [u8],
    samples: &'static [u8],
}
pub const CLIPS: [Clip; 3] = [
    Clip {
        name: "HEVC Main",
        width: 144,
        height: 144,
        ten_bit: false,
        full_chroma: false,
        bytes: include_bytes!("video-data/hevc-ipp.bin"),
        samples: include_bytes!("video-data/hevc-ipp.samples"),
    },
    Clip {
        name: "HEVC Main10",
        width: 256,
        height: 256,
        ten_bit: true,
        full_chroma: false,
        bytes: include_bytes!("video-data/hevc-main10.bin"),
        samples: include_bytes!("video-data/hevc-main10.samples"),
    },
    Clip {
        name: "HEVC 4:4:4 10-bit",
        width: 256,
        height: 256,
        ten_bit: true,
        full_chroma: true,
        bytes: include_bytes!("video-data/hevc-444-main10.bin"),
        samples: include_bytes!("video-data/hevc-444-main10.samples"),
    },
];
#[derive(Debug)]
pub struct Sample {
    pub x: usize,
    pub y: usize,
    pub rgba: [u8; 4],
}
impl Clip {
    pub fn units(self) -> Result<Vec<&'static [u8]>, &'static str> {
        let mut bytes = self.bytes;
        let mut result = Vec::new();
        while !bytes.is_empty() {
            let size = u32::from_le_bytes(
                bytes
                    .get(..4)
                    .ok_or("truncated AU length")?
                    .try_into()
                    .unwrap(),
            ) as usize;
            bytes = bytes.get(4..).ok_or("missing AU")?;
            result.push(bytes.get(..size).ok_or("truncated AU")?);
            bytes = bytes.get(size..).ok_or("missing AU end")?;
        }
        if result.len() != 3 {
            return Err("wrong fixture frame count");
        }
        Ok(result)
    }
    pub fn samples(self, frame: usize) -> Result<Vec<Sample>, &'static str> {
        if frame >= 3 {
            return Err("invalid reference frame");
        }
        let mut bytes = self.samples;
        for index in 0..=frame {
            let count = u16::from_le_bytes(
                bytes
                    .get(..2)
                    .ok_or("truncated sample count")?
                    .try_into()
                    .unwrap(),
            ) as usize;
            bytes = bytes.get(2..).ok_or("missing samples")?;
            let points = bytes.get(..count * 8).ok_or("truncated samples")?;
            if index == frame {
                let mut result = Vec::new();
                for point in points.as_chunks::<8>().0 {
                    let x = u16::from_le_bytes([point[0], point[1]]) as usize;
                    let y = u16::from_le_bytes([point[2], point[3]]) as usize;
                    if x >= self.width as usize || y >= self.height as usize {
                        return Err("sample outside fixture");
                    }
                    result.push(Sample {
                        x,
                        y,
                        rgba: point[4..8].try_into().unwrap(),
                    });
                }
                if result.len() < 16 {
                    return Err("insufficient independent samples");
                }
                return Ok(result);
            }
            bytes = bytes.get(count * 8..).ok_or("missing next frame")?;
        }
        Err("missing reference frame")
    }
    pub fn check(
        self,
        frame: usize,
        mut read: impl FnMut(usize, usize) -> Option<[u8; 4]>,
    ) -> Result<Comparison, &'static str> {
        let mut report = Comparison {
            pixels: 0,
            mismatches: 0,
            max_error: 0.,
            capture_bits: 8,
            distinct_red: 0,
        };
        let mut red = BTreeSet::new();
        for sample in self.samples(frame)? {
            let actual = read(sample.x, sample.y).ok_or("truncated fixture capture")?;
            let error = actual
                .into_iter()
                .zip(sample.rgba)
                .map(|(a, b)| a.abs_diff(b))
                .max()
                .unwrap();
            report.pixels += 1;
            report.mismatches += usize::from(error > 8);
            report.max_error = report.max_error.max(f32::from(error) / 255.);
            red.insert(actual[0]);
        }
        report.distinct_red = red.len();
        Ok(report)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_compressed_fixtures_have_three_access_units_and_independent_pixel_checks() {
        for clip in CLIPS {
            assert!(!clip.name.is_empty());
            assert!(!clip.full_chroma || clip.ten_bit);
            assert_eq!(clip.units().unwrap().len(), 3);
            for frame in 0..3 {
                let samples = clip.samples(frame).unwrap();
                let read = |x, y| {
                    samples
                        .iter()
                        .find(|p| p.x == x && p.y == y)
                        .map(|p| p.rgba)
                };
                let correct = clip.check(frame, read).unwrap();
                assert_eq!(correct.mismatches, 0);
                assert_eq!(correct.capture_bits, 8); // even a Main10 source's RGB8 reference.
                assert!(clip.check(frame, |_, _| Some([0; 4])).unwrap().mismatches > 0);
                assert!(clip.check(frame, |_, _| None).is_err());
            }
            assert!(clip.samples(3).is_err());
        }
    }
}
