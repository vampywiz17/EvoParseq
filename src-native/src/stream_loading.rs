//! Bounded, presentation-only startup indication. Never changes transport timers.
use std::time::{Duration, Instant};

pub const SIZE: f32 = 96.;
pub const FRAME_MS: u64 = 15;
/// Android status telemetry stays bounded independently of desktop redraws.
pub const STATUS_POLL_MS: u64 = 50;
pub const FONT_SIZE: f32 = 14.;
pub const TEXT_OFFSET: f32 = 88.;
pub const MAX_WAIT: Duration = Duration::from_secs(120);
const LOADING: &str = "Waiting for video…";
const STALLED: &str =
    "Video has not started. The connection may be stalled.\nDisconnect and try again.";

pub struct Loading {
    started: Instant,
    finished: bool,
    animation_unavailable: bool,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub angle: f32,
    pub scale: f32,
    pub animated: bool,
    pub text: &'static str,
}
impl Loading {
    pub fn new(now: Instant) -> Self {
        Self {
            started: now,
            finished: false,
            animation_unavailable: false,
        }
    }
    /// Terminal until a new session owns a new Loading. Renegotiation must not
    /// turn a stalled/failed live stream into a reassuring startup animation.
    pub fn disable_animation(&mut self) {
        self.animation_unavailable = true;
    }
    pub fn finish(&mut self) {
        self.finished = true;
    }
    /// Existing Android status boundary; startup/terminal interpretation and
    /// presentation values stay in Rust, never in the Compose presentation.
    pub fn annotate_status(&mut self, report: &mut serde_json::Value, stopped: bool, now: Instant) {
        if stopped
            || report["ended"] == true
            || report.get("error").is_some()
            || report["video"]["submitted"]
                .as_u64()
                .is_some_and(|count| count > 0)
        {
            self.finish();
        }
        report["loading"] = self
            .frame(now)
            .map(|frame| {
                serde_json::json!({
                    "angle": frame.angle.to_degrees(), "scale": frame.scale,
                    "text": frame.text, "animated": frame.animated,
                    "size": SIZE, "text_offset": TEXT_OFFSET, "font_size": FONT_SIZE,
                    "poll_ms": if frame.animated { STATUS_POLL_MS } else { 500 },
                })
            })
            .unwrap_or(serde_json::Value::Null);
    }
    pub fn frame(&self, now: Instant) -> Option<Frame> {
        if self.finished {
            return None;
        }
        // No animation timer means no guaranteed deadline repaint. Show all
        // actionable waiting/stall guidance immediately and keep it static.
        if self.animation_unavailable {
            return Some(Frame {
                angle: 0., scale: 1., animated: false,
                text: "Video has not started. Loading animation is unavailable.\nIf the connection is stalled, disconnect and try again.",
            });
        }
        let elapsed = now.saturating_duration_since(self.started);
        if elapsed >= MAX_WAIT {
            return Some(Frame {
                angle: 0.,
                scale: 1.,
                animated: false,
                text: STALLED,
            });
        }
        let seconds = elapsed.as_secs_f32();
        Some(Frame {
            angle: seconds.rem_euclid(4.) / 4. * std::f32::consts::TAU,
            scale: 1. - 0.06 * (seconds / 3. * std::f32::consts::TAU).cos(),
            animated: true,
            text: LOADING,
        })
    }
}
impl Frame {
    /// Top-left, top-right and bottom-left for the documented image transform.
    /// Desktop adapters use the same logical size, centre and rotation.
    pub fn corners(self, center: [f32; 2]) -> [[f32; 2]; 3] {
        let half = SIZE * self.scale / 2.;
        let (sin, cos) = self.angle.sin_cos();
        [[-half, -half], [half, -half], [-half, half]]
            .map(|[x, y]| [center[0] + x * cos - y * sin, center[1] + x * sin + y * cos])
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_rotates_and_pulses_with_bounded_shared_geometry() {
        let start = Instant::now();
        let loading = Loading::new(start);
        let first = loading.frame(start).unwrap();
        assert_eq!(first.angle, 0.);
        assert!((first.scale - 0.94).abs() < 0.0001);
        for ms in (0..120_000).step_by(50) {
            let f = loading.frame(start + Duration::from_millis(ms)).unwrap();
            assert!(f.animated && f.angle >= 0. && f.angle < std::f32::consts::TAU);
            assert!(f.scale >= 0.9399 && f.scale <= 1.0601);
            let [a, b, c] = f.corners([320., 240.]);
            assert!(((b[0] + c[0]) / 2. - 320.).abs() < 0.001);
            assert!(((b[1] + c[1]) / 2. - 240.).abs() < 0.001);
            assert!(((b[0] - a[0]).hypot(b[1] - a[1]) - SIZE * f.scale).abs() < 0.001);
        }
        assert!(
            loading
                .frame(start + Duration::from_millis(1500))
                .unwrap()
                .scale
                > first.scale
        );
        assert!(
            (loading.frame(start + Duration::from_secs(1)).unwrap().angle
                - std::f32::consts::FRAC_PI_2)
                .abs()
                < 0.0001
        );
        assert_eq!(loading.frame(start + Duration::from_secs(12)), Some(first));
        assert_eq!(loading.frame(start - Duration::from_secs(1)), Some(first));
    }
    #[test]
    fn status_boundary_uses_actual_surface_output_and_terminal_evidence() {
        let now = Instant::now();
        let mut loading = Loading::new(now);
        let mut report = serde_json::json!({"state":"Connecting…", "ended":false});
        loading.annotate_status(&mut report, false, now);
        assert_eq!(report["loading"]["poll_ms"], STATUS_POLL_MS);
        assert_eq!(report["loading"]["size"], SIZE);
        assert_eq!(report["loading"]["font_size"], FONT_SIZE);
        assert_eq!(report["loading"]["text_offset"], TEXT_OFFSET);
        assert_eq!(report["loading"]["angle"], 0.);
        assert_eq!(report["loading"]["animated"], true);
        loading.annotate_status(&mut report, false, now + MAX_WAIT);
        assert_eq!(report["loading"]["poll_ms"], 500);
        assert_eq!(report["loading"]["animated"], false);
        for (mut terminal, stopped) in [
            (serde_json::json!({"ended":true}), false),
            (serde_json::json!({"error":"fixture failure"}), false),
            (serde_json::json!({"video":{"submitted":1}}), false),
            (serde_json::json!({"ended":false}), true),
        ] {
            let mut loading = Loading::new(now);
            loading.annotate_status(&mut terminal, stopped, now);
            assert!(terminal["loading"].is_null());
            let mut fresh_report = serde_json::json!({"video":{"submitted":0}});
            loading.annotate_status(&mut fresh_report, false, now);
            assert!(fresh_report["loading"].is_null());
        }
        let mut no_evidence = serde_json::json!({"state":"Streaming","video":{"submitted":0}});
        Loading::new(now).annotate_status(&mut no_evidence, false, now);
        assert_eq!(no_evidence["loading"]["animated"], true);
    }
    #[test]
    fn unavailable_animation_is_static_without_inventing_a_connection_failure() {
        let now = Instant::now();
        let mut loading = Loading::new(now);
        loading.disable_animation();
        let frame = loading.frame(now).unwrap();
        assert!(!frame.animated);
        assert_eq!(frame.angle, 0.);
        assert_eq!(frame.scale, 1.);
        assert!(frame.text.contains("animation is unavailable"));
        assert_eq!(loading.frame(now + MAX_WAIT), Some(frame));
        loading.finish();
        assert!(loading.frame(now).is_none());
    }
    #[test]
    fn deadline_is_static_and_late_video_or_terminal_events_remove_it() {
        let start = Instant::now();
        for elapsed in [MAX_WAIT, MAX_WAIT + Duration::from_secs(3600)] {
            let mut loading = Loading::new(start);
            let stalled = loading.frame(start + elapsed).unwrap();
            assert!(!stalled.animated);
            assert_eq!(stalled.angle, 0.);
            assert_eq!(stalled.scale, 1.);
            assert!(stalled.text.contains("may be stalled"));
            loading.finish(); // Late first frame, failure, cancellation or end.
            assert_eq!(loading.frame(start + elapsed), None);
        }
        let mut loading = Loading::new(start);
        loading.finish();
        loading.finish();
        assert_eq!(loading.frame(start), None);
        assert_eq!(loading.frame(start + MAX_WAIT), None);
        assert!(
            Loading::new(start + MAX_WAIT)
                .frame(start + MAX_WAIT)
                .unwrap()
                .animated
        );
    }
}
