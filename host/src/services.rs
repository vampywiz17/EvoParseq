//! Side channels share only the authenticated DTLS session with video.
use crate::{
    congestion::Controller,
    control::{Panel, State, Stats},
    media::Worker,
    protocol::{newer, Channel, Header},
    repair::Repair,
    sound,
};
use anyhow::{ensure, Result};
use dtls::conn::DTLSConn;
use std::{
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

pub async fn send(conn: &DTLSConn, channel: Channel, sequence: u32, bytes: &[u8]) -> Result<()> {
    let mut packet = Vec::with_capacity(crate::protocol::HEADER + bytes.len());
    Header {
        channel,
        keyframe: false,
        sequence,
        frame: 0,
        part: 0,
        parts: 1,
        timestamp_us: 0,
        generation: 0,
        budget_10ms: 0,
    }
    .encode(bytes, &mut packet)?;
    conn.write(&packet, Some(Duration::from_secs(2))).await?;
    Ok(())
}
pub async fn controls(conn: &DTLSConn, panel: Option<Arc<Panel>>) -> Result<()> {
    let Some(panel) = panel else {
        return std::future::pending().await;
    };
    let mut seq = 0u32;
    loop {
        let state = panel.next().await;
        send(conn, Channel::Control, seq, &state.encode()).await?;
        seq = seq.wrapping_add(1);
    }
}
#[derive(Default)]
pub struct Host {
    last: Option<u32>,
    next_stats: u64,
    last_cursor: Option<u8>,
    cursor: crate::cursor::Poll,
    #[cfg(feature = "devices")]
    input: Option<crate::devices::InputWorker>,
    audio: Option<sound::Task>,
}
impl Host {
    pub fn apply(
        &mut self,
        worker: &Worker,
        seq: u32,
        bytes: &[u8],
        tx: &tokio::sync::mpsc::Sender<Vec<u8>>,
    ) -> Result<()> {
        if self.last.is_some_and(|last| !newer(seq, last)) {
            return Ok(());
        }
        let s = State::decode(bytes)?.allowed(worker.permissions);
        self.last = Some(seq);
        #[cfg(feature = "devices")]
        if s.input != 0 || self.input.is_some() {
            self.input
                .get_or_insert_with(|| crate::devices::InputWorker::spawn(worker.meters.clone()))
                .send(s);
        }
        worker.meters.desired.store(s.display, Ordering::Relaxed);
        if s.audio {
            self.audio
                .get_or_insert_with(|| sound::Task::capture(tx.clone()));
        } else {
            self.audio = None;
        }
        Ok(())
    }
    pub fn report(
        &mut self,
        now: u64,
        worker: &Worker,
        c: &Controller,
        r: &Repair,
    ) -> Option<(u32, Stats)> {
        let seq = self.last?;
        let cursor = self.cursor.read(now, crate::cursor::sample);
        if now < self.next_stats && cursor == self.last_cursor {
            return None;
        }
        self.last_cursor = cursor;
        self.next_stats = now.saturating_add(500_000);
        let sample = |n: u32| (n > 0).then_some(u64::from(n));
        let p = worker.permissions;
        #[cfg(feature = "devices")]
        let input = self
            .input
            .as_ref()
            .map_or(0, |i| i.mode.load(Ordering::Relaxed));
        #[cfg(not(feature = "devices"))]
        let input = 0;
        Some((
            seq,
            Stats {
                cursor,
                input,
                display: worker.meters.active.load(Ordering::Relaxed),
                audio: self
                    .audio
                    .as_ref()
                    .is_some_and(|a| a.live.load(Ordering::Relaxed)),
                permissions: [p.input, p.audio, p.display],
                capture_us: sample(worker.meters.capture.load(Ordering::Relaxed)),
                encode_us: sample(worker.meters.encode.load(Ordering::Relaxed)),
                rtt_us: c.rtt_us(),
                jitter_us: c.jitter_us(),
                bitrate: c.bitrate(),
                parity: r.parity,
                retries: r.retries,
            },
        ))
    }
}
#[derive(Default)]
pub struct Receiver {
    pub panel: Option<Arc<Panel>>,
    playback: Option<sound::Playback>,
    last: Option<u32>,
    audio_seq: Option<u32>,
}
impl Receiver {
    pub fn receive(&mut self, h: Header, payload: &[u8]) -> Result<()> {
        let Some(panel) = &self.panel else {
            return Ok(());
        };
        match h.channel {
            Channel::Control => {
                if self.last.is_none_or(|seq| newer(h.sequence, seq)) {
                    let report: Stats = serde_json::from_slice(payload)?;
                    self.last = Some(h.sequence);
                    if !report.audio || !panel.state().audio {
                        self.playback = None;
                    }
                    log::info!(target:crate::diagnostics::TARGET,"host_stats bitrate={} capture_us={:?} encode_us={:?} rtt_us={:?} jitter_us={:?} retries={} parity={} input={} audio={} display={} requested_input={} input_allowed={}",report.bitrate,report.capture_us,report.encode_us,report.rtt_us,report.jitter_us,report.retries,report.parity,report.input,report.audio,report.display,panel.state().input,report.permissions[0]);
                    panel.playback.store(
                        self.playback
                            .as_ref()
                            .is_some_and(|p| p.task.live.load(Ordering::Relaxed)),
                        Ordering::Relaxed,
                    );
                    *panel.stats.lock().unwrap() = Some(report);
                }
            }
            Channel::Audio => {
                ensure!(sound::valid(payload), "invalid PCM packet");
                if panel.state().audio && self.audio_seq.is_none_or(|seq| newer(h.sequence, seq)) {
                    self.audio_seq = Some(h.sequence);
                    self.playback
                        .get_or_insert_with(sound::Playback::open)
                        .submit(payload);
                }
            }
            _ => anyhow::bail!("unexpected service channel"),
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn denied_controls_do_not_open_devices_or_override_newer_state() {
        let mut host = Host::default();
        let worker =
            Worker::spawn(|| -> Result<crate::windows::Capture> { anyhow::bail!("synthetic") });
        let (tx, _) = tokio::sync::mpsc::channel(1);
        let c = Controller::new(1_000_000, 0).unwrap();
        let r = Repair::default();
        assert!(host.report(0, &worker, &c, &r).is_none());
        let s = State {
            display: 2,
            input: 2,
            audio: true,
            ..Default::default()
        };
        host.apply(&worker, 12, &s.encode(), &tx).unwrap();
        host.apply(&worker, 11, &[], &tx).unwrap();
        let (seq, report) = host.report(0, &worker, &c, &r).unwrap();
        assert_eq!(seq, 12);
        assert_eq!(report.permissions, [false; 3]);
        assert!(!report.audio);
        assert_eq!(report.input, 0);
        assert_eq!(worker.meters.desired.load(Ordering::Relaxed), 0);
        assert!(host.report(1, &worker, &c, &r).is_none());
        let panel = Arc::new(Panel::default());
        let mut receiver = Receiver {
            panel: Some(panel.clone()),
            ..Default::default()
        };
        let h = Header {
            channel: Channel::Control,
            keyframe: false,
            sequence: seq,
            frame: 0,
            part: 0,
            parts: 1,
            timestamp_us: 0,
            generation: 0,
            budget_10ms: 0,
        };
        let payload = serde_json::to_vec(&report).unwrap();
        assert!(payload.len() <= 544);
        receiver.receive(h, &payload).unwrap();
        receiver.receive(h, &[]).unwrap();
        assert_eq!(
            panel.stats.lock().unwrap().as_ref().unwrap().bitrate,
            1_000_000
        );
        assert!(receiver
            .receive(
                Header {
                    channel: Channel::Audio,
                    ..h
                },
                &[0]
            )
            .is_err());
    }
}
