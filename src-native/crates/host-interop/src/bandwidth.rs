use crate::{NetworkEvent, ReceiveTime};
#[cfg(test)]
use std::time::Instant;

const HISTORY: usize = 256;
const MAX_PROBES: usize = 19;
const MIN_INTERVALS: u32 = 10;
pub(crate) const MAX_PACKET: usize = 1230;

#[derive(Clone, Copy)]
struct Arrival {
    at: ReceiveTime,
    len: usize,
}

struct ProbeTrain {
    end: u64,
    ordinary_count: usize,
    probe_count: usize,
    arrivals: [Option<Arrival>; MAX_PROBES],
}

pub(crate) struct Bandwidth {
    recent: [Option<(u64, Arrival)>; HISTORY],
    probe: Option<ProbeTrain>,
    last_measured: Option<u64>,
    gaps: Option<(f64, f64)>,
    feedback: Option<(f64, f64)>,
    kernel_clock: Option<bool>,
    event: Option<NetworkEvent>,
}

impl Default for Bandwidth {
    fn default() -> Self {
        Self {
            recent: [None; HISTORY],
            probe: None,
            last_measured: None,
            gaps: None,
            feedback: None,
            kernel_clock: None,
            event: None,
        }
    }
}

impl Bandwidth {
    pub fn ordinary(&mut self, seq: u64, len: usize, at: impl Into<ReceiveTime>) {
        let at = at.into();
        if len <= MAX_PACKET {
            self.recent[seq as usize % HISTORY] = Some((seq, Arrival { at, len }));
        }
    }

    pub fn complete_message(&mut self, start: u64, count: u64) {
        if !(20..=HISTORY as u64).contains(&count) {
            return;
        }
        let end = start + count - 1;
        let arrivals = ordinary_arrivals(&self.recent, start, end);
        if let Some(sample) = train_gap(arrivals) {
            self.observe(end, sample);
        }
    }

    pub fn probe(&mut self, packet: &[u8], highest: u64, at: impl Into<ReceiveTime>) {
        let at = at.into();
        if !(13..=MAX_PACKET).contains(&packet.len()) {
            return;
        }
        let index = usize::from(packet[1]);
        let probe_count = usize::from(packet[2]);
        let ordinary_count = usize::from(u16::from_le_bytes([packet[3], packet[4]]));
        let end = u64::from_le_bytes(packet[5..13].try_into().unwrap());
        if !(1..=MAX_PROBES).contains(&probe_count)
            || !(1..=probe_count).contains(&index)
            || !(1..=HISTORY).contains(&ordinary_count)
            || end < ordinary_count as u64 - 1
            || end.abs_diff(highest) >= HISTORY as u64
            || self.last_measured.is_some_and(|last| end <= last)
            || self.probe.as_ref().is_some_and(|train| end < train.end)
        {
            return;
        }
        if self.probe.as_ref().is_none_or(|train| end > train.end) {
            self.probe = Some(ProbeTrain {
                end,
                ordinary_count,
                probe_count,
                arrivals: [None; MAX_PROBES],
            });
        }
        let train = self.probe.as_mut().unwrap();
        if train.ordinary_count != ordinary_count || train.probe_count != probe_count {
            return;
        }
        let entry = &mut train.arrivals[index - 1];
        if entry.is_some() {
            return;
        }
        *entry = Some(Arrival {
            at,
            len: packet.len(),
        });
        if train.arrivals[probe_count - 1].is_some() {
            let start = end - (ordinary_count as u64 - 1);
            let arrivals = ordinary_arrivals(&self.recent, start, end)
                .chain(train.arrivals[..probe_count].iter().copied());
            if let Some(sample) = train_gap(arrivals) {
                self.observe(end, sample);
            }
        }
    }

    fn observe(&mut self, end: u64, sample: TrainGap) {
        let TrainGap {
            len,
            gap,
            kernel,
            intervals,
            application_gap,
        } = sample;
        if self.last_measured.is_some_and(|last| end <= last) {
            return;
        }
        self.last_measured = Some(end);
        // Smooth the mean packet spacing and keep a slower-recovering,
        // conservative spacing for the lower bandwidth estimate.
        let (typical, conservative) = self
            .gaps
            .filter(|_| self.kernel_clock == Some(kernel))
            .unwrap_or((gap, gap));
        self.kernel_clock = Some(kernel);
        let typical = typical * 0.8 + gap * 0.2;
        let conservative = gap.max(conservative * 0.8 + gap * 0.2).max(typical);
        self.gaps = Some((typical, conservative));
        let low = len as f64 / conservative;
        let high = len as f64 / typical;
        self.feedback = Some((low, high));
        self.event = Some(NetworkEvent::BandwidthFeedback {
            lower_bytes_per_second: low,
            upper_bytes_per_second: high,
            timing: if kernel {
                "kernel_software"
            } else {
                "application"
            },
            intervals,
            receive_gap_us: gap * 1e6,
            application_gap_us: application_gap * 1e6,
        });
    }

    pub fn take_event(&mut self) -> Option<NetworkEvent> {
        self.event.take()
    }

    pub fn take_feedback(&mut self) -> Option<(f64, f64)> {
        self.feedback.take()
    }
}

fn ordinary_arrivals(
    recent: &[Option<(u64, Arrival)>; HISTORY],
    start: u64,
    end: u64,
) -> impl Iterator<Item = Option<Arrival>> + Clone + '_ {
    (start..=end).map(|seq| {
        recent[seq as usize % HISTORY]
            .filter(|(seen, _)| *seen == seq)
            .map(|(_, arrival)| arrival)
    })
}

struct TrainGap {
    len: usize,
    gap: f64,
    application_gap: f64,
    intervals: u32,
    kernel: bool,
}

fn train_gap(arrivals: impl Iterator<Item = Option<Arrival>> + Clone) -> Option<TrainGap> {
    let len = arrivals.clone().flatten().map(|sample| sample.len).max()?;
    // Use a single clock for the complete train, including mixed metadata
    // fallback. Never combine realtime timestamps with monotonic instants.
    let kernel = arrivals
        .clone()
        .flatten()
        .filter(|a| a.len == len)
        .all(|a| a.at.kernel_ns.is_some());
    let mut previous: Option<Arrival> = None;
    let mut intervals = 0;
    let mut seconds = 0.0;
    let mut application_seconds = 0.0;
    for arrival in arrivals {
        if let (Some(a), Some(b)) = (previous, arrival) {
            if a.len == len && b.len == len {
                let app =
                    b.at.application
                        .checked_duration_since(a.at.application)?
                        .as_secs_f64();
                let elapsed = if kernel {
                    b.at.kernel_ns?.checked_sub(a.at.kernel_ns?)? as f64 / 1e9
                } else {
                    app
                };
                // Equal timestamps are valid for coalesced DTLS records and
                // receive batching, provided the whole train has positive span.
                intervals += 1;
                seconds += elapsed;
                application_seconds += app;
            }
        }
        previous = arrival;
    }
    (intervals >= MIN_INTERVALS && seconds > 0.0).then(|| TrainGap {
        len,
        gap: seconds / f64::from(intervals),
        application_gap: application_seconds / f64::from(intervals),
        intervals,
        kernel,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn samples(kernel: bool) -> Vec<Option<Arrival>> {
        let start = Instant::now();
        (0..20)
            .map(|i| {
                Some(Arrival {
                    len: 1200,
                    at: ReceiveTime {
                        application: start + Duration::from_micros(i * 800),
                        kernel_ns: kernel.then_some(1_000_000_000 + i * 300_000),
                    },
                })
            })
            .collect()
    }

    #[test]
    fn queued_processing_does_not_limit_kernel_feedback() {
        let mut bandwidth = Bandwidth::default();
        for (i, sample) in samples(true).into_iter().enumerate() {
            bandwidth.ordinary(i as u64, 1200, sample.unwrap().at);
        }
        bandwidth.complete_message(0, 20);
        let (low, high) = bandwidth.take_feedback().unwrap();
        // 32 Mbit/s receive spacing versus 12 Mbit/s application processing.
        assert!((low * 8.0 / 1e6 - 32.0).abs() < 1e-6);
        assert_eq!(low, high);
        let event = bandwidth.take_event().unwrap();
        let json = serde_json::to_value(event).unwrap();
        assert_eq!(json["timing"], "kernel_software");
        assert_eq!(json["intervals"], 19);
        assert!((json["application_gap_us"].as_f64().unwrap() - 800.0).abs() < 1e-6);
        assert!(bandwidth.take_event().is_none());
    }

    #[test]
    fn partial_metadata_falls_back_to_one_application_clock() {
        let mut data = samples(true);
        data[8].as_mut().unwrap().at.kernel_ns = None;
        let sample = train_gap(data.into_iter()).unwrap();
        assert!(!sample.kernel);
        assert!((1200.0 / sample.gap - 1_500_000.0).abs() < 1e-6);
        let legacy = train_gap(samples(false).into_iter()).unwrap();
        assert_eq!(sample.gap, legacy.gap);
    }

    #[test]
    fn repeated_receive_times_count_without_inventing_bandwidth() {
        let mut data = samples(true);
        for (i, entry) in data.iter_mut().enumerate() {
            entry.as_mut().unwrap().at.kernel_ns = Some(1_000_000_000 + (i / 4) as u64 * 1_200_000);
        }
        let measured = train_gap(data.clone().into_iter()).unwrap();
        assert_eq!(measured.intervals, 19);
        assert!((measured.gap - 0.0048 / 19.0).abs() < 1e-12);
        for entry in &mut data {
            entry.as_mut().unwrap().at.kernel_ns = Some(1);
        }
        assert!(train_gap(data.into_iter()).is_none());
        let start = Instant::now();
        let data = [Some(Arrival {
            len: 1200,
            at: start.into(),
        }); 20];
        assert!(train_gap(data.into_iter()).is_none());
    }

    #[test]
    fn reversed_clocks_and_missing_or_short_trains_are_rejected() {
        let mut data = samples(true);
        data[10].as_mut().unwrap().at.kernel_ns = Some(1);
        assert!(train_gap(data.into_iter()).is_none());
        let mut data = samples(false);
        let earlier = data[0].unwrap().at.application;
        data[10].as_mut().unwrap().at.application = earlier;
        assert!(train_gap(data.into_iter()).is_none());
        let mut data = samples(true);
        for i in (0..20).step_by(2) {
            data[i] = None;
        }
        assert!(train_gap(data.into_iter()).is_none());
        assert!(train_gap(samples(true).into_iter().take(10)).is_none());
        assert!(train_gap(std::iter::empty()).is_none());
    }

    #[test]
    fn source_change_resets_smoothing_and_old_samples_do_not_repeat() {
        let mut bandwidth = Bandwidth::default();
        let app = train_gap(samples(false).into_iter()).unwrap();
        bandwidth.observe(19, app);
        let kernel = train_gap(samples(true).into_iter()).unwrap();
        bandwidth.observe(39, kernel);
        let (low, high) = bandwidth.take_feedback().unwrap();
        assert!((low - 4_000_000.0).abs() < 1e-6);
        assert_eq!(low, high);
        bandwidth.observe(39, train_gap(samples(false).into_iter()).unwrap());
        assert!(bandwidth.take_feedback().is_none());
        bandwidth.complete_message(0, 19);
        bandwidth.complete_message(0, 257);
        bandwidth.ordinary(40, MAX_PACKET + 1, Instant::now());
        assert!(bandwidth.recent[40].is_none());
    }

    #[test]
    fn probe_feedback_uses_measured_equal_size_packet_intervals() {
        let mut bandwidth = Bandwidth::default();
        let start = Instant::now();
        let mut packet = [0; 1200];
        packet[..5].copy_from_slice(&[6, 1, 7, 5, 0]);
        packet[5..13].copy_from_slice(&4u64.to_le_bytes());
        for i in 0..5 {
            bandwidth.ordinary(i, 1200, start + Duration::from_micros(i * 200));
        }
        for i in 1..=7 {
            packet[1] = i;
            bandwidth.probe(
                &packet,
                4,
                start + Duration::from_micros((4 + u64::from(i)) * 200),
            );
            if i < 7 {
                assert!(bandwidth.take_feedback().is_none());
            }
        }
        let (low, high) = bandwidth.take_feedback().unwrap();
        assert!((low - 6_000_000.0).abs() < 0.01);
        assert!((low - high).abs() < 0.01);
        bandwidth.probe(&packet, 4, start + Duration::from_millis(5));
        assert!(bandwidth.take_feedback().is_none());
    }
}
