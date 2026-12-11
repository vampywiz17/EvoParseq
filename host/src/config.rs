use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

/// Encoding policy is shared; Windows only translates it to documented APIs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Video {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate: u32,
}
impl Video {
    pub fn validate(self) -> Result<Self> {
        if self.width < 64 || self.height < 64 || self.width > 7680 || self.height > 4320 {
            bail!("video size outside 64..7680 x 64..4320");
        }
        if !self.width.is_multiple_of(2) || !self.height.is_multiple_of(2) {
            bail!("H.264 NV12 dimensions must be even");
        }
        if !(1..=240).contains(&self.fps) || !(100_000..=200_000_000).contains(&self.bitrate) {
            bail!("invalid frame rate or bitrate");
        }
        Ok(self)
    }
    pub fn duration_100ns(self) -> i64 {
        10_000_000 / i64::from(self.fps)
    }
}
impl Default for Video {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60,
            bitrate: 20_000_000,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn geometry_rate_and_time_are_checked_before_platform_calls() {
        let valid = Video::default();
        assert_eq!(valid.validate().unwrap(), valid);
        assert_eq!(valid.duration_100ns(), 166_666);
        for (width, height) in [
            (0, 1080),
            (1920, 0),
            (7682, 1080),
            (1920, 4322),
            (1919, 1080),
            (1920, 1079),
        ] {
            assert!(Video {
                width,
                height,
                ..valid
            }
            .validate()
            .is_err());
        }
        for fps in [0, 241] {
            assert!(Video { fps, ..valid }.validate().is_err());
        }
        for bitrate in [0, 99_999, 200_000_001] {
            assert!(Video { bitrate, ..valid }.validate().is_err());
        }
        for fps in [1, 240] {
            assert!(Video { fps, ..valid }.validate().is_ok());
        }
        for bitrate in [100_000, 200_000_000] {
            assert!(Video { bitrate, ..valid }.validate().is_ok());
        }
        assert!(serde_json::from_str::<Video>(
            r#"{"width":1920,"height":1080,"fps":60,"bitrate":20000000,"software":true}"#
        )
        .is_err());
    }
}
