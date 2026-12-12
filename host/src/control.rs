//! Session-scoped desired state, authenticated inside DTLS. No OS handles on wire.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, sync::Mutex};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Permissions {
    pub input: bool,
    pub audio: bool,
    pub display: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub input: u8,
    pub display: u8,
    pub audio: bool,
    pub buttons: u8,
    pub keys: [u8; 32],
    pub x: u16,
    pub y: u16,
    pub wheel: i16,
}
pub const ABSOLUTE: u8 = 3;
impl State {
    pub fn release(&mut self) {
        if self.input == ABSOLUTE {
            self.x = 0;
            self.y = 0;
        }
        self.keys = [0; 32];
        self.buttons = 0;
    }
    pub fn key(&mut self, index: usize, down: bool) {
        if index >= 256 {
            return;
        }
        let mask = 1 << (index % 8);
        if down {
            self.keys[index / 8] |= mask
        } else {
            self.keys[index / 8] &= !mask
        }
    }
    pub fn pressed(&self, index: usize) -> bool {
        index < 256 && self.keys[index / 8] & (1 << (index % 8)) != 0
    }
    pub fn encode(self) -> [u8; 42] {
        let mut b = [0; 42];
        b[..4].copy_from_slice(&[self.input, self.display, u8::from(self.audio), self.buttons]);
        b[4..36].copy_from_slice(&self.keys);
        b[36..38].copy_from_slice(&self.x.to_be_bytes());
        b[38..40].copy_from_slice(&self.y.to_be_bytes());
        b[40..].copy_from_slice(&self.wheel.to_be_bytes());
        b
    }
    pub fn decode(b: &[u8]) -> Result<Self> {
        ensure!(
            b.len() == 42 && b[0] <= ABSOLUTE && b[1] <= 2 && b[2] <= 1 && b[3] < 8,
            "invalid controls"
        );
        let x = u16::from_be_bytes(b[36..38].try_into()?);
        let y = u16::from_be_bytes(b[38..40].try_into()?);
        if b[0] == ABSOLUTE {
            ensure!(
                (x != 0 && y != 0) || (x == 0 && y == 0 && b[3] == 0),
                "invalid pointer position"
            );
        }
        Ok(Self {
            input: b[0],
            display: b[1],
            audio: b[2] != 0,
            buttons: b[3],
            keys: b[4..36].try_into()?,
            x,
            y,
            wheel: i16::from_be_bytes(b[40..].try_into()?),
        })
    }
    pub fn allowed(mut self, p: Permissions) -> Self {
        if !p.input {
            self.input = 0;
        }
        if self.input == 0 {
            self.release();
            self.x = 0;
            self.y = 0;
            self.wheel = 0;
        }
        if !p.display {
            self.display = 0;
        }
        self.audio &= p.audio;
        self
    }
}
#[derive(Default, Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Stats {
    #[serde(default)]
    pub cursor: Option<u8>,
    pub bitrate: u32,
    pub rtt_us: Option<u64>,
    pub jitter_us: Option<u64>,
    pub capture_us: Option<u64>,
    pub encode_us: Option<u64>,
    pub parity: u64,
    pub retries: u64,
    pub input: u8,
    pub display: u8,
    pub audio: bool,
    pub permissions: [bool; 3],
}
#[derive(Default)]
pub struct Panel {
    pub absolute: std::sync::atomic::AtomicBool,
    inner: Mutex<(State, VecDeque<State>)>,
    wheel_remainder: Mutex<i32>,
    wake: tokio::sync::Notify,
    pub stats: Mutex<Option<Stats>>,
    pub route: Mutex<String>,
    pub recovered: std::sync::atomic::AtomicU64,
    pub playback: std::sync::atomic::AtomicBool,
}
impl Panel {
    pub fn state(&self) -> State {
        self.inner.lock().unwrap().0
    }
    pub fn change(&self, apply: impl FnOnce(&mut State)) {
        let mut guard = self.inner.lock().unwrap();
        let (state, q) = &mut *guard;
        let old = *state;
        apply(state);
        if *state == old {
            return;
        }
        if q.len() >= 64 {
            q.clear();
            state.release();
        }
        if let Some(last) = q.back_mut().filter(|last| {
            last.keys == state.keys && last.buttons == state.buttons && last.input == state.input
        }) {
            *last = *state;
        } else {
            q.push_back(*state);
        }
        self.wake.notify_one();
    }
    pub fn wheel(&self, delta: i16) {
        let mut remainder = self.wheel_remainder.lock().unwrap();
        *remainder += i32::from(delta);
        let steps = (*remainder / 120) as i16;
        *remainder %= 120;
        if steps != 0 {
            self.change(|s| s.wheel = s.wheel.wrapping_add(steps));
        }
    }
    pub fn release(&self) {
        *self.wheel_remainder.lock().unwrap() = 0;
        let mut guard = self.inner.lock().unwrap();
        guard.1.clear();
        guard.0.release();
        self.wake.notify_one();
    }
    pub async fn next(&self) -> State {
        if let Some(state) = self.inner.lock().unwrap().1.pop_front() {
            return state;
        }
        let _ =
            tokio::time::timeout(std::time::Duration::from_millis(150), self.wake.notified()).await;
        let mut g = self.inner.lock().unwrap();
        g.1.pop_front().unwrap_or(g.0)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn smooth_scroll_preserves_signed_remainder_until_focus_loss() {
        let panel = Panel::default();
        for delta in [40, 40, -20, 60] {
            panel.wheel(delta);
        }
        assert_eq!(panel.state().wheel, 1);
        panel.wheel(-210);
        assert_eq!(panel.state().wheel, 0);
        panel.release();
        panel.wheel(-30);
        assert_eq!(panel.state().wheel, 0);
        panel.wheel(-90);
        assert_eq!(panel.state().wheel, -1);
    }
    #[tokio::test(start_paused = true)]
    async fn permissions_transitions_and_lost_focus_are_bounded() {
        let panel = Panel::default();
        for down in [true, false] {
            panel.change(|s| {
                s.input = 2;
                s.key(30, down);
                s.key(256, true);
                s.buttons = u8::from(down);
                s.audio = true;
                s.display = 1;
            });
        }
        let a = panel.next().await;
        assert!(a.pressed(30) && !a.pressed(256));
        assert_eq!(State::decode(&a.encode()).unwrap(), a);
        assert_eq!(a.allowed(Permissions::default()), State::default());
        assert_eq!(
            a.allowed(Permissions {
                input: true,
                audio: true,
                display: true
            }),
            a
        );
        assert!(!panel.next().await.pressed(30));
        for n in 0..100 {
            panel.change(|s| s.x = n);
        }
        assert_eq!(panel.next().await.x, 99);
        for n in 0..100 {
            panel.change(|s| s.key(2, n % 2 == 0));
        }
        panel.release();
        assert_eq!(panel.next().await.keys, [0; 32]);
        assert_eq!(panel.next().await, panel.state());
        let mut absolute = State {
            input: ABSOLUTE,
            x: 1,
            y: u16::MAX,
            ..Default::default()
        };
        assert_eq!(State::decode(&absolute.encode()).unwrap(), absolute);
        absolute.release();
        assert_eq!((absolute.x, absolute.y), (0, 0));
        absolute.buttons = 1;
        assert!(State::decode(&absolute.encode()).is_err());
        assert!(State::decode(&[0; 25]).is_err());
        assert!(State::decode(&[3; 42]).is_err());
    }
}
