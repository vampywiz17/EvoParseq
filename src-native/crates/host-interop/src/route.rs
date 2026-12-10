//! Initial Phaze carrier policy. This is not ICE and never switches a live session.
use anyhow::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Automatic,
    DirectOnly,
    ForceRelay,
}
impl Mode {
    pub const LABELS: [&'static str; 3] = [
        "Automatic (direct or TURN)",
        "Direct only (STUN / LAN / VPN)",
        "Force TURN relay",
    ];
    pub fn from_flags(direct_only: bool, force_relay: bool) -> Self {
        // A contradictory saved direct-only flag must not bypass Force TURN's
        // existing validation and accidentally permit a direct connection.
        if force_relay {
            Self::ForceRelay
        } else if direct_only {
            Self::DirectOnly
        } else {
            Self::Automatic
        }
    }
}

/// Only candidate reachability failures carry this type. Signaling, certificate,
/// authentication and established-session errors must never be tagged with it.
#[derive(Debug)]
pub struct CandidateUnavailable(pub(crate) String);
impl std::fmt::Display for CandidateUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CandidateUnavailable {}

// Static dispatch keeps the real network service testable without credentials,
// extra tasks, queues, or speculative transport interfaces.
pub trait Connector {
    fn direct(&mut self) -> impl std::future::Future<Output = Result<()>>;
    fn relay(&mut self) -> impl std::future::Future<Output = Result<()>>;
}

pub async fn connect(mode: Mode, connector: &mut impl Connector) -> Result<()> {
    if mode == Mode::ForceRelay {
        return connector.relay().await;
    }
    let result = connector.direct().await;
    match result {
        Err(direct) if mode == Mode::Automatic && direct.is::<CandidateUnavailable>() => {
            connector.relay().await.map_err(|relay| {
                let message = format!(
                    "Phaze TURN session failed ({relay}); direct probing failed earlier ({direct:#})"
                );
                relay.context(message)
            })
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture {
        direct: Option<Result<()>>,
        relay: Option<Result<()>>,
        calls: Vec<&'static str>,
    }
    impl Connector for Fixture {
        async fn direct(&mut self) -> Result<()> {
            self.calls.push("direct");
            self.direct.take().unwrap()
        }
        async fn relay(&mut self) -> Result<()> {
            self.calls.push("relay");
            self.relay.take().unwrap()
        }
    }
    fn unreachable() -> anyhow::Error {
        CandidateUnavailable("fixture candidate timeout".into()).into()
    }
    #[tokio::test]
    async fn initial_route_respects_explicit_modes_and_only_retries_candidate_failures() {
        for mode in [Mode::Automatic, Mode::DirectOnly, Mode::ForceRelay] {
            let mut f = Fixture {
                direct: Some(Ok(())),
                relay: Some(Ok(())),
                calls: vec![],
            };
            connect(mode, &mut f).await.unwrap();
            assert_eq!(
                f.calls,
                if mode == Mode::ForceRelay {
                    vec!["relay"]
                } else {
                    vec!["direct"]
                }
            );
        }
        for mode in [Mode::Automatic, Mode::DirectOnly] {
            let mut f = Fixture {
                direct: Some(Err(unreachable().context("probing"))),
                relay: Some(Ok(())),
                calls: vec![],
            };
            assert_eq!(connect(mode, &mut f).await.is_ok(), mode == Mode::Automatic);
            assert_eq!(
                f.calls,
                if mode == Mode::Automatic {
                    vec!["direct", "relay"]
                } else {
                    vec!["direct"]
                }
            );
        }
        for reason in [
            "signaling rejected",
            "certificate mismatch",
            "DTLS handshake timeout",
            "reliable command acknowledgment timed out",
        ] {
            let mut f = Fixture {
                direct: Some(Err(anyhow::anyhow!(reason))),
                relay: Some(Ok(())),
                calls: vec![],
            };
            assert!(connect(Mode::Automatic, &mut f).await.is_err());
            assert_eq!(f.calls, ["direct"]);
        }
        let mut f = Fixture {
            direct: Some(Err(unreachable())),
            relay: Some(Err(anyhow::anyhow!("relay fixture failed"))),
            calls: vec![],
        };
        let error = connect(Mode::Automatic, &mut f).await.unwrap_err();
        // The product logs Display, not the full anyhow chain. Its primary
        // message must include the actual relay session failure as well.
        assert!(error.to_string().contains("relay fixture failed"));
        assert!(error.to_string().contains("fixture candidate timeout"));
        assert_eq!(error.root_cause().to_string(), "relay fixture failed");
        assert_eq!(f.calls, ["direct", "relay"]);
    }
    #[test]
    fn persisted_flags_keep_explicit_modes_and_fail_closed_on_conflicts() {
        assert_eq!(Mode::from_flags(false, false), Mode::Automatic);
        assert_eq!(Mode::from_flags(true, false), Mode::DirectOnly);
        assert_eq!(Mode::from_flags(false, true), Mode::ForceRelay);
        assert_eq!(Mode::from_flags(true, true), Mode::ForceRelay);
        assert_eq!(Mode::LABELS.len(), 3);
        assert_eq!(unreachable().to_string(), "fixture candidate timeout");
    }
    #[tokio::test]
    async fn cancellation_drops_the_active_attempt_without_starting_relay() {
        struct Pending {
            direct: usize,
            relay: usize,
        }
        impl Connector for Pending {
            async fn direct(&mut self) -> Result<()> {
                self.direct += 1;
                std::future::pending().await
            }
            async fn relay(&mut self) -> Result<()> {
                self.relay += 1;
                Ok(())
            }
        }
        let mut pending = Pending {
            direct: 0,
            relay: 0,
        };
        assert!(tokio::time::timeout(
            std::time::Duration::from_millis(10),
            connect(Mode::Automatic, &mut pending)
        )
        .await
        .is_err());
        assert_eq!((pending.direct, pending.relay), (1, 0));
    }
}
