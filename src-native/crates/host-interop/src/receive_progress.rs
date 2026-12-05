//! Opt-in receive diagnostics. Wall time includes scheduling and I/O waits;
//! none of these measurements changes transport policy or proves packet loss.
use crate::ReceiveTime;
use serde::Serialize;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct FragmentCounts {
    pub(crate) received: u64,
    pub(crate) retry_marked: u64,
    pub(crate) duplicates: u64,
    pub(crate) reordered: u64,
}

#[derive(Default)]
struct Timing {
    count: u64,
    total_ns: u128,
    maximum: Duration,
}
impl Timing {
    fn record(&mut self, elapsed: Duration) {
        self.count += 1;
        self.total_ns += elapsed.as_nanos();
        self.maximum = self.maximum.max(elapsed);
    }
    fn take(&mut self) -> MeasuredTime {
        let value = MeasuredTime {
            count: self.count,
            mean_us: (self.count > 0).then(|| self.total_ns as f64 / self.count as f64 / 1000.0),
            maximum_us: (self.count > 0).then(|| self.maximum.as_nanos() as f64 / 1000.0),
        };
        *self = Self::default();
        value
    }
}

#[derive(Clone, Debug, Serialize)]
struct MeasuredTime {
    count: u64,
    mean_us: Option<f64>,
    maximum_us: Option<f64>,
}

/// A report interval, not lifetime totals. No credentials, packet contents,
/// addresses or server-provided strings are retained.
#[derive(Clone, Debug, Serialize)]
pub struct ReceiveProgress {
    ci_revision: Option<&'static str>,
    datagrams: u64,
    sampled_dtls_read_wall: MeasuredTime,
    sampled_reliable_receive_wall: MeasuredTime,
    sampled_ack_encrypt_wall: MeasuredTime,
    sampled_transport_write_wall: MeasuredTime,
    sampled_receive_iteration_wall: MeasuredTime,
    platform_poll_wall: MeasuredTime,
    video_sink_wall: MeasuredTime,
    audio_decode_wall: MeasuredTime,
    last_audio_codec: Option<&'static str>,
    video_handoffs: u64,
    video_handoff_intervals: MeasuredTime,
    video_trigger_kernel_intervals: MeasuredTime,
    reversed_kernel_intervals: u64,
    fragments: FragmentCounts,
    buffered_fragments: usize,
    frontier_gap_span: u64,
}

#[derive(Default)]
pub(crate) struct Trace {
    enabled: bool,
    phase: u32,
    datagrams: u64,
    dtls: Timing,
    reliable: Timing,
    ack: Timing,
    write: Timing,
    iteration: Timing,
    poll: Timing,
    video_sink: Timing,
    audio: Timing,
    codec: Option<&'static str>,
    video_handoffs: u64,
    last_video: Option<(ReceiveTime, Instant)>,
    handoff_gaps: Timing,
    kernel_gaps: Timing,
    reversed_kernel: u64,
}
impl Trace {
    pub(crate) fn set_enabled(&mut self, enabled: bool) {
        if self.enabled != enabled {
            *self = Self {
                enabled,
                ..Self::default()
            };
        }
    }
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }

    /// Sample one complete iteration per 67 carrier datagrams. A prime period
    /// avoids always selecting the same position in common 40/80-fragment units.
    /// The caller performs no diagnostic clock reads when this returns false.
    pub(crate) fn datagram(&mut self) -> bool {
        if !self.enabled {
            return false;
        }
        self.datagrams += 1;
        let sample = self.phase == 0;
        self.phase = (self.phase + 1) % 67;
        sample
    }
    pub(crate) fn packet_times(
        &mut self,
        dtls: Duration,
        reliable: Duration,
        ack: Duration,
        write: Duration,
        iteration: Duration,
    ) {
        self.dtls.record(dtls);
        self.reliable.record(reliable);
        self.ack.record(ack);
        self.write.record(write);
        self.iteration.record(iteration);
    }
    pub(crate) fn poll(&mut self, elapsed: Duration) {
        self.poll.record(elapsed);
    }
    pub(crate) fn video_sink(&mut self, elapsed: Duration) {
        self.video_sink.record(elapsed);
    }
    pub(crate) fn audio(&mut self, codec: crate::AudioCodec, elapsed: Duration) {
        self.codec = Some(codec.label());
        self.audio.record(elapsed);
    }
    /// The kernel time belongs to the datagram that unblocked this handoff. It
    /// is not a host capture timestamp, especially with retransmission/batching.
    pub(crate) fn video(&mut self, arrival: ReceiveTime, handoff: Instant) {
        if !self.enabled {
            return;
        }
        self.video_handoffs += 1;
        if let Some((previous, delivered)) = self.last_video {
            if let Some(elapsed) = handoff.checked_duration_since(delivered) {
                self.handoff_gaps.record(elapsed);
            }
            if let (Some(a), Some(b)) = (previous.kernel_ns, arrival.kernel_ns) {
                if let Some(nanos) = b.checked_sub(a) {
                    self.kernel_gaps.record(Duration::from_nanos(nanos));
                } else {
                    self.reversed_kernel += 1;
                }
            }
        }
        self.last_video = Some((arrival, handoff));
    }
    pub(crate) fn report(
        &mut self,
        fragments: FragmentCounts,
        buffered: usize,
        gap_span: u64,
    ) -> ReceiveProgress {
        ReceiveProgress {
            ci_revision: option_env!("GITHUB_SHA"),
            datagrams: std::mem::take(&mut self.datagrams),
            sampled_dtls_read_wall: self.dtls.take(),
            sampled_reliable_receive_wall: self.reliable.take(),
            sampled_ack_encrypt_wall: self.ack.take(),
            sampled_transport_write_wall: self.write.take(),
            sampled_receive_iteration_wall: self.iteration.take(),
            platform_poll_wall: self.poll.take(),
            video_sink_wall: self.video_sink.take(),
            audio_decode_wall: self.audio.take(),
            last_audio_codec: self.codec,
            video_handoffs: std::mem::take(&mut self.video_handoffs),
            video_handoff_intervals: self.handoff_gaps.take(),
            video_trigger_kernel_intervals: self.kernel_gaps.take(),
            reversed_kernel_intervals: std::mem::take(&mut self.reversed_kernel),
            fragments,
            buffered_fragments: buffered,
            frontier_gap_span: gap_span,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sampling_is_opt_in_and_phase_survives_report_boundaries() {
        let mut trace = Trace::default();
        for _ in 0..100 {
            assert!(!trace.datagram());
        }
        trace.set_enabled(true);
        let mut samples = 0;
        for n in 0..135 {
            if trace.datagram() {
                samples += 1;
            }
            if n == 20 {
                assert_eq!(trace.report(Default::default(), 0, 0).datagrams, 21);
            }
        }
        assert_eq!(samples, 3);
        assert_eq!(trace.report(Default::default(), 0, 0).datagrams, 114);
        trace.set_enabled(false);
        assert!(!trace.enabled());
        assert!(!trace.datagram());
        trace.set_enabled(true);
        assert!(trace.datagram());
    }

    #[test]
    fn stage_reports_are_measured_and_reset_without_inventing_zero_values() {
        let mut trace = Trace::default();
        let empty = serde_json::to_value(trace.report(Default::default(), 0, 0)).unwrap();
        assert!(empty["sampled_dtls_read_wall"]["mean_us"].is_null());
        trace.set_enabled(true);
        trace.packet_times(
            Duration::from_micros(20),
            Duration::from_micros(10),
            Duration::from_micros(5),
            Duration::from_micros(3),
            Duration::from_micros(100),
        );
        trace.packet_times(
            Duration::from_micros(40),
            Duration::from_micros(20),
            Duration::from_micros(10),
            Duration::from_micros(6),
            Duration::from_micros(200),
        );
        trace.poll(Duration::from_micros(80));
        trace.video_sink(Duration::from_micros(90));
        trace.audio(crate::AudioCodec::Aac, Duration::from_millis(3));
        let report = trace.report(
            FragmentCounts {
                received: 12,
                retry_marked: 2,
                duplicates: 1,
                reordered: 1,
            },
            3,
            7,
        );
        assert_eq!(report.sampled_dtls_read_wall.count, 2);
        assert_eq!(report.sampled_dtls_read_wall.mean_us, Some(30.));
        assert_eq!(report.sampled_receive_iteration_wall.maximum_us, Some(200.));
        assert_eq!(report.sampled_reliable_receive_wall.mean_us, Some(15.));
        assert_eq!(report.sampled_ack_encrypt_wall.mean_us, Some(7.5));
        assert_eq!(report.sampled_transport_write_wall.mean_us, Some(4.5));
        assert_eq!(report.platform_poll_wall.mean_us, Some(80.));
        assert_eq!(report.video_sink_wall.mean_us, Some(90.));
        assert_eq!(report.audio_decode_wall.maximum_us, Some(3000.));
        assert_eq!(report.buffered_fragments, 3);
        assert_eq!(report.frontier_gap_span, 7);
        assert_eq!(report.fragments.retry_marked, 2);
        let next = trace.report(Default::default(), 0, 0);
        assert_eq!(next.last_audio_codec, Some("AAC-LC"));
        assert_eq!(next.audio_decode_wall.count, 0);
        assert!(next.audio_decode_wall.maximum_us.is_none());
        trace.set_enabled(false);
        assert!(trace
            .report(Default::default(), 0, 0)
            .last_audio_codec
            .is_none());
    }

    #[test]
    fn kernel_trigger_and_application_handoff_gaps_remain_distinct() {
        let start = Instant::now();
        let mut trace = Trace::default();
        trace.video(start.into(), start);
        assert_eq!(trace.report(Default::default(), 0, 0).video_handoffs, 0);
        trace.set_enabled(true);
        let arrival = |n| ReceiveTime {
            application: start,
            kernel_ns: n,
        };
        trace.video(arrival(Some(1_000_000)), start);
        trace.video(arrival(Some(3_000_000)), start + Duration::from_millis(8));
        let report = trace.report(Default::default(), 0, 0);
        assert_eq!(report.video_handoffs, 2);
        assert_eq!(report.video_handoff_intervals.mean_us, Some(8000.));
        assert_eq!(report.video_trigger_kernel_intervals.mean_us, Some(2000.));
        // Same-datagram handoffs have a valid zero gap. Missing metadata stays
        // missing; backward realtime steps are counted, never clamped to zero.
        trace.video(arrival(Some(3_000_000)), start + Duration::from_millis(8));
        trace.video(arrival(Some(2_000_000)), start + Duration::from_millis(9));
        trace.video(arrival(None), start + Duration::from_millis(10));
        let report = trace.report(Default::default(), 0, 0);
        assert_eq!(report.video_trigger_kernel_intervals.count, 1);
        assert_eq!(report.video_trigger_kernel_intervals.mean_us, Some(0.));
        assert_eq!(report.reversed_kernel_intervals, 1);
        assert_eq!(report.video_handoff_intervals.count, 3);
    }

    #[test]
    fn missing_metadata_and_backward_handoff_clocks_are_not_reported_as_zero_gaps() {
        let start = Instant::now();
        let mut trace = Trace::default();
        trace.set_enabled(true);
        trace.video(start.into(), start);
        trace.video(start.into(), start - Duration::from_millis(1));
        let report = trace.report(Default::default(), 0, 0);
        assert_eq!(report.video_handoffs, 2);
        assert_eq!(report.video_handoff_intervals.count, 0);
        assert!(report.video_handoff_intervals.mean_us.is_none());
        assert_eq!(report.video_trigger_kernel_intervals.count, 0);
        assert!(report.video_trigger_kernel_intervals.maximum_us.is_none());
    }
}
