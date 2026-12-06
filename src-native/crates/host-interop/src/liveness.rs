//! Independently implemented policy observed in stock Linux/Windows 0.14.5.
//! These are Phaze application timings, not WebSocket/DTLS standard constants.
use serde::Serialize;
use std::time::{Duration, Instant};

pub(crate) const PEER_HEARTBEAT: Duration = Duration::from_millis(200);
pub(crate) const PEER_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const SIGNAL_PING: Duration = Duration::from_secs(10);
pub(crate) const SIGNAL_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const SIGNAL_CONNECT: Duration = Duration::from_secs(10);
const STABLE_AFTER: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PeerClose {
    Unspecified,
    Normal,
    RemoteTimeout,
    Unknown(u8),
}
impl PeerClose {
    pub(crate) fn decode(body: &[u8]) -> Self {
        match body.first() {
            None => Self::Unspecified,
            Some(1) => Self::Normal,
            Some(2) => Self::RemoteTimeout,
            Some(code) => Self::Unknown(*code),
        }
    }
}

/// Sanitized connection events: no URLs, credentials or server-provided text.
#[derive(Clone, Debug, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum NetworkEvent {
    ReceiveProgress {
        interval_ms: f64,
        progress: Box<crate::ReceiveProgress>,
    },
    BandwidthFeedback {
        lower_bytes_per_second: f64,
        upper_bytes_per_second: f64,
        timing: &'static str,
        intervals: u32,
        receive_gap_us: f64,
        application_gap_us: f64,
    },
    SignalingLost {
        cause: &'static str,
        close_code: Option<u16>,
    },
    SignalingRetry {
        attempt: u32,
        delay_ms: u64,
    },
    SignalingRestored,
    SignalingStopped {
        cause: &'static str,
        close_code: Option<u16>,
    },
    PeerClosed {
        reason: PeerClose,
        heartbeat_age_ms: u64,
        pending_commands: usize,
    },
    PeerHeartbeatTimeout {
        heartbeat_age_ms: u64,
        pending_commands: usize,
    },
    CommandRetryFailed {
        heartbeat_age_ms: u64,
        pending_commands: usize,
    },
}

pub(crate) struct Health {
    last_pong: Instant,
    pub(crate) next_ping: Instant,
}
impl Health {
    pub(crate) fn new(now: Instant) -> Self {
        Self {
            last_pong: now,
            next_ping: now + SIGNAL_PING,
        }
    }
    pub(crate) fn pong(&mut self, now: Instant) {
        self.last_pong = now;
    }
    pub(crate) fn ping_sent(&mut self, now: Instant) {
        self.next_ping = now + SIGNAL_PING;
    }
    pub(crate) fn deadline(&self) -> Instant {
        self.last_pong + SIGNAL_TIMEOUT
    }
}

#[derive(Default)]
pub(crate) struct Backoff {
    attempt: u32,
}
impl Backoff {
    pub(crate) fn stable(&mut self, uptime: Duration) {
        if uptime >= STABLE_AFTER {
            self.attempt = 0;
        }
    }
    pub(crate) fn next(&mut self, jitter: u8) -> (u32, Duration) {
        let base = 1000u64 * (1u64 << self.attempt.min(5));
        self.attempt = self.attempt.saturating_add(1);
        // RFC 6455 §7.2.3: bounded randomized backoff, no busy reconnect loop.
        let millis = (base + base * u64::from(jitter) / 1020).min(30_000);
        (self.attempt, Duration::from_millis(millis))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stock_clock_requires_peer_evidence_and_does_not_burst_after_a_pause() {
        let now = Instant::now();
        let mut h = Health::new(now);
        assert_eq!(h.next_ping, now + Duration::from_secs(10));
        assert_eq!(h.deadline(), now + Duration::from_secs(30));
        h.ping_sent(now + Duration::from_secs(25));
        assert_eq!(h.next_ping, now + Duration::from_secs(35));
        assert_eq!(h.deadline(), now + Duration::from_secs(30));
        h.pong(now + Duration::from_secs(26));
        assert_eq!(h.deadline(), now + Duration::from_secs(56));
        assert_eq!(PEER_HEARTBEAT, Duration::from_millis(200));
        assert_eq!(PEER_TIMEOUT, Duration::from_secs(5));
    }
    #[test]
    fn reconnects_back_off_reset_only_after_stability_and_remain_bounded() {
        let mut b = Backoff::default();
        for expected in [1000, 2000, 4000, 8000, 16000, 30000, 30000] {
            assert_eq!(b.next(0).1, Duration::from_millis(expected));
            b.stable(Duration::from_secs(9));
        }
        b.stable(Duration::from_secs(10));
        assert_eq!(b.next(255), (1, Duration::from_millis(1250)));
        b.attempt = u32::MAX;
        assert_eq!(b.next(255), (u32::MAX, Duration::from_secs(30)));
    }
    #[test]
    fn close_reasons_and_safe_diagnostics_preserve_unknown_numeric_values() {
        for (bytes, expected) in [
            (vec![], PeerClose::Unspecified),
            (vec![1], PeerClose::Normal),
            (vec![2], PeerClose::RemoteTimeout),
            (vec![199, 0, 1], PeerClose::Unknown(199)),
        ] {
            assert_eq!(PeerClose::decode(&bytes), expected);
            let event = NetworkEvent::PeerClosed {
                reason: expected,
                heartbeat_age_ms: 4,
                pending_commands: 2,
            };
            let value = serde_json::to_value(event).unwrap();
            assert_eq!(value["event"], "peer_closed");
            assert_eq!(value["pending_commands"], 2);
        }
    }
}
