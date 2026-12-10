//! Units for the existing protocol wait. No cadence, retry or routing policy.
use std::time::Duration;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Wait(Duration);
impl Wait {
    pub(crate) fn udp(millis: f64) -> Self {
        // The shell already bounds this value. Preserve its one-ms floor,
        // including the old float max behavior for a missing/NaN value.
        let nanos = (millis.max(crate::shell::MIN_WAIT_MS) * 1_000_000.).ceil();
        Self(Duration::from_nanos(nanos.min(u64::MAX as f64) as u64))
    }
    pub(crate) fn stream(duration: Duration) -> Self {
        Self(duration)
    }
    pub(crate) fn duration(self) -> Duration {
        self.0
    }
    pub(crate) fn millis(self) -> u32 {
        u32::try_from(self.0.as_nanos().div_ceil(1_000_000)).unwrap_or(u32::MAX)
    }
    #[cfg(windows)]
    pub(crate) fn relative_ticks(self) -> i64 {
        -i64::try_from(self.0.as_nanos().div_ceil(100)).unwrap_or(i64::MAX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn udp_preserves_the_protocol_floor_without_whole_ms_quantization() {
        for value in [f64::NAN, -10., 0., 0.1, 1.] {
            let wait = Wait::udp(value);
            assert_eq!(wait.duration(), Duration::from_millis(1));
            assert_eq!(wait.millis(), 1);
        }
        for (value, nanos) in [
            (1.01, 1_010_000),
            (1.5, 1_500_000),
            (20.25, 20_250_000),
            (30.75, 30_750_000),
            (1000.125, 1_000_125_000),
        ] {
            let wait = Wait::udp(value);
            assert_eq!(wait.duration(), Duration::from_nanos(nanos));
            assert_eq!(f64::from(wait.millis()), value.ceil());
        }
    }
    #[test]
    fn stream_immediate_waits_remain_immediate_and_fallbacks_never_round_down() {
        for nanos in [0, 1, 99, 100, 101, 999_999, 1_000_000, 1_000_001] {
            let duration = Duration::from_nanos(nanos);
            let wait = Wait::stream(duration);
            assert_eq!(wait.duration(), duration);
            assert!(Duration::from_millis(u64::from(wait.millis())) >= duration);
            assert_eq!(
                wait.millis(),
                if nanos == 0 {
                    0
                } else if nanos <= 1_000_000 {
                    1
                } else {
                    2
                }
            );
            #[cfg(windows)]
            {
                assert!(wait.relative_ticks() <= 0);
                assert!((-wait.relative_ticks()) as u128 * 100 >= duration.as_nanos());
            }
        }
        assert_eq!(Wait::stream(Duration::MAX).millis(), u32::MAX);
        #[cfg(windows)]
        assert_eq!(Wait::stream(Duration::MAX).relative_ticks(), -i64::MAX);
    }
}
