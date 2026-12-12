//! Alluno user-mode APIs. Only open devices selected by an authorized session.
use crate::{
    config::Video,
    control::{State, ABSOLUTE},
    media::{Meters, Source},
    windows::Capture,
};
use alluno_input_core::{Host, Key, Keyboard, Mouse, MouseButton};
use alluno_input_windows::{scan, Input};
use alluno_vdd::{AddResult, AllunoVdd};
use anyhow::{ensure, Result};
use std::{
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc, Condvar, Mutex,
    },
    thread,
    time::{Duration, Instant},
};

// 0 is reserved for an invalid position (focus loss or no pointer yet).
fn physical(rect: [i32; 4], x: u16, y: u16) -> Option<(i32, i32)> {
    let axis = |start: i32, end: i32, n: u16| {
        if start >= end || n == 0 {
            return None;
        }
        let span = i64::from(end) - i64::from(start) - 1;
        Some((i64::from(start) + (i64::from(n - 1) * span + 32767) / 65534) as i32)
    };
    Some((axis(rect[0], rect[2], x)?, axis(rect[1], rect[3], y)?))
}

#[derive(Default)]
struct PointerGuard {
    output: Option<[i32; 4]>,
    blocked: u8,
}

impl PointerGuard {
    // An interrupted drag must not turn into a fresh press on another display.
    fn filter(&mut self, output: Option<[i32; 4]>, state: &mut State) {
        self.blocked &= state.buttons;
        if output.is_none() || (self.output.is_some() && self.output != output) {
            self.blocked |= state.buttons;
        }
        self.output = output;
        if output.is_none() || self.blocked != 0 {
            state.x = 0;
            state.y = 0;
            state.buttons = 0;
        }
    }
}

struct Seat {
    guard: PointerGuard,
    keyboard: Box<dyn Keyboard>,
    mouse: Box<dyn Mouse>,
    previous: State,
}
impl Seat {
    fn open(state: State) -> Result<Self> {
        let host = Input::open(Default::default())?;
        let (keyboard, mouse) = match state.input {
            1 | ABSOLUTE => (host.user_keyboard()?, host.user_mouse()?),
            2 => (host.bus_keyboard()?, host.bus_mouse()?),
            _ => anyhow::bail!("unknown input mode"),
        };
        let mut previous = state;
        previous.release();
        Ok(Self {
            guard: Default::default(),
            keyboard,
            mouse,
            previous,
        })
    }
    fn sync(&mut self, mut state: State, meters: &Meters) -> Result<()> {
        if state.keys != self.previous.keys {
            for &key in Key::ALL {
                let Some((code, extended)) = scan::of(key) else {
                    continue;
                };
                let index = usize::from(code) + 128 * usize::from(extended);
                let down = state.pressed(index);
                if down != self.previous.pressed(index) {
                    self.keyboard.key(key, down)?;
                    self.previous.key(index, down);
                }
            }
        }
        if state.input == ABSOLUTE {
            let output = *meters.output.lock().unwrap();
            self.guard.filter(output, &mut state);
            // Consume cumulative wheel updates without injecting them while
            // the pointer has no valid destination, including focus loss.
            if state.x == 0 {
                self.previous.wheel = state.wheel;
            }
            let press = state.buttons & !self.previous.buttons != 0;
            if state.x != self.previous.x
                || state.y != self.previous.y
                || press
                || state.wheel != self.previous.wheel
            {
                if let Some((x, y)) = output.and_then(|r| physical(r, state.x, state.y)) {
                    unsafe {
                        windows::Win32::UI::WindowsAndMessaging::SetPhysicalCursorPos(x, y)?;
                    }
                }
            }
        } else {
            let dx = state.x.wrapping_sub(self.previous.x) as i16;
            let dy = state.y.wrapping_sub(self.previous.y) as i16;
            if dx != 0 || dy != 0 {
                self.mouse.move_rel(i32::from(dx), i32::from(dy))?;
            }
        }
        for (i, &button) in MouseButton::ALL[..3].iter().enumerate() {
            let mask = 1 << i;
            if (self.previous.buttons ^ state.buttons) & mask != 0 {
                self.mouse.button(button, state.buttons & mask != 0)?;
                self.previous.buttons ^= mask;
            }
        }
        let steps = state.wheel.wrapping_sub(self.previous.wheel).clamp(-32, 32);
        if steps != 0 {
            self.mouse.wheel(0, i32::from(steps))?;
        }
        self.previous = state;
        Ok(())
    }
}
impl Drop for Seat {
    fn drop(&mut self) {
        for &key in Key::ALL {
            if let Some((c, e)) = scan::of(key) {
                if self.previous.pressed(usize::from(c) + 128 * usize::from(e)) {
                    let _ = self.keyboard.key(key, false);
                }
            }
        }
        for (i, &button) in MouseButton::ALL[..3].iter().enumerate() {
            if self.previous.buttons & (1 << i) != 0 {
                let _ = self.mouse.button(button, false);
            }
        }
    }
}

// Each snapshot includes held keys/buttons and cumulative pointer counters.
// Under pressure prefer the latest state over replaying a stale backlog.
struct Pending {
    queue: Mutex<Option<std::collections::VecDeque<State>>>,
    wake: Condvar,
}
impl Pending {
    fn new() -> Self {
        Self {
            queue: Mutex::new(Some(Default::default())),
            wake: Condvar::new(),
        }
    }
    fn send(&self, state: State) {
        if let Some(q) = self.queue.lock().unwrap().as_mut() {
            if state.input == 0 || q.len() >= 64 {
                q.clear();
            }
            q.push_back(state);
            self.wake.notify_one();
        }
    }
    fn next(&self, timeout: Duration) -> Option<State> {
        let (mut guard, _) = self
            .wake
            .wait_timeout_while(self.queue.lock().unwrap(), timeout, |queue| {
                queue.as_ref().is_some_and(|q| q.is_empty())
            })
            .unwrap();
        Some(guard.as_mut()?.pop_front().unwrap_or_default())
    }
    fn close(&self) {
        *self.queue.lock().unwrap() = None;
        self.wake.notify_one();
    }
}

pub struct InputWorker {
    sender: Arc<Pending>,
    thread: Option<thread::JoinHandle<()>>,
    pub mode: Arc<AtomicU8>,
}
impl InputWorker {
    pub fn spawn(meters: Arc<Meters>) -> Self {
        let tx = Arc::new(Pending::new());
        let rx = tx.clone();
        let mode = Arc::new(AtomicU8::new(0));
        let active = mode.clone();
        let thread = thread::spawn(move || {
            let mut seat = None;
            let mut requested = 0;
            while let Some(s) = rx.next(Duration::from_millis(750)) {
                if s.input != requested {
                    drop(seat.take());
                    requested = s.input;
                    if requested != 0 {
                        seat = Seat::open(s).ok();
                    }
                }
                if let Some(device) = seat.as_mut() {
                    if device.sync(s, &meters).is_err() {
                        seat = None;
                    }
                }
                active.store(
                    if seat.is_some() { requested } else { 0 },
                    Ordering::Relaxed,
                );
            }
        });
        Self {
            sender: tx,
            thread: Some(thread),
            mode,
        }
    }
    pub fn send(&self, s: State) {
        self.sender.send(s);
    }
}
impl Drop for InputWorker {
    fn drop(&mut self) {
        self.sender.close();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
struct Monitor {
    driver: AllunoVdd,
    added: AddResult,
    last_ping: Instant,
}
impl Monitor {
    fn open(video: Video, mode: u8) -> Result<Self> {
        let driver = AllunoVdd::new()?;
        ensure!(driver.is_compatible()?, "incompatible AllunoVDD");
        let (w, h, hz) = dimensions(video, mode);
        let added = driver.add_display(w, h, hz, "EvoParseq", 8, 0)?;
        Ok(Self {
            driver,
            added,
            last_ping: Instant::now(),
        })
    }
    fn output(&self) -> Option<String> {
        alluno_vdd::resolve_gdi_device_name(self.added.adapter_luid, self.added.target_id)
    }
}
impl Drop for Monitor {
    fn drop(&mut self) {
        if self
            .driver
            .remove_display(&self.added.monitor_guid)
            .is_err()
        {
            log::warn!(target:crate::diagnostics::TARGET,"vdd_remove=failed");
        }
    }
}
fn dimensions(v: Video, mode: u8) -> (u32, u32, u32) {
    if mode == 1 {
        (v.width.min(1280), v.height.min(720), v.fps.min(60))
    } else {
        (v.width, v.height, v.fps)
    }
}
pub struct Desktop {
    capture: Option<Capture>,
    monitor: Option<Monitor>,
    video: Video,
    meters: Arc<Meters>,
    requested: u8,
}
impl Desktop {
    pub fn open(video: Video, meters: Arc<Meters>) -> Result<Self> {
        Ok(Self {
            capture: Some(Capture::target(video, None, meters.clone())?),
            monitor: None,
            video,
            meters,
            requested: 0,
        })
    }
    fn switch(&mut self, mode: u8) -> Result<()> {
        self.requested = mode;
        self.meters.active.store(0, Ordering::Relaxed);
        *self.meters.output.lock().unwrap() = None;
        self.capture.take();
        self.monitor.take();
        if mode != 0 {
            self.monitor = Some(Monitor::open(self.video, mode)?);
        }
        for _ in 0..20 {
            let name = self.monitor.as_ref().and_then(Monitor::output);
            if mode == 0 || name.is_some() {
                if let Ok(capture) =
                    Capture::target(self.video, name.as_deref(), self.meters.clone())
                {
                    self.capture = Some(capture);
                    self.meters.active.store(mode, Ordering::Relaxed);
                    return Ok(());
                }
            }
            thread::sleep(Duration::from_millis(100));
        }
        anyhow::bail!("requested display is not available on the physical capture GPU")
    }
}
impl Source for Desktop {
    fn poll(&mut self) -> Result<Option<Vec<u8>>> {
        let desired = self.meters.desired.load(Ordering::Relaxed);
        if desired != self.requested {
            if let Err(e) = self.switch(desired) {
                self.monitor.take();
                log::warn!(target:crate::diagnostics::TARGET,"vdd_switch=failed");
                if desired == 0 {
                    return Err(e);
                }
                self.capture = Some(Capture::target(self.video, None, self.meters.clone())?);
            }
        }
        if let Some(m) = &mut self.monitor {
            if m.last_ping.elapsed() >= Duration::from_secs(1) {
                m.driver.ping()?;
                m.last_ping = Instant::now();
            }
        }
        self.capture.as_mut().unwrap().poll()
    }
    fn request_keyframe(&self) -> Result<()> {
        self.capture.as_ref().unwrap().request_keyframe()
    }
    fn set_bitrate(&mut self, rate: u32) -> Result<()> {
        self.capture.as_mut().unwrap().set_bitrate(rate)?;
        self.video.bitrate = rate;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn absolute_position_respects_capture_origin_and_both_edges() {
        let r = [-1920, 200, 0, 1280];
        assert_eq!(physical(r, 1, 1), Some((-1920, 200)));
        assert_eq!(physical(r, 32768, 32768), Some((-960, 740)));
        assert_eq!(physical(r, 65535, 65535), Some((-1, 1279)));
        assert_eq!(physical(r, 0, 100), None);
        assert_eq!(physical([0; 4], 1, 1), None);
    }
    #[test]
    fn switching_outputs_requires_release_before_a_new_drag() {
        let mut guard = PointerGuard::default();
        let mut filter = |output, buttons| {
            let mut s = State {
                input: ABSOLUTE,
                x: 1,
                y: 2,
                buttons,
                ..Default::default()
            };
            guard.filter(output, &mut s);
            (s.x, s.buttons)
        };
        let a = Some([0, 0, 800, 600]);
        let b = Some([800, 0, 1600, 600]);
        assert_eq!(filter(a, 1), (1, 1));
        assert_eq!(filter(None, 1), (0, 0));
        assert_eq!(filter(b, 1), (0, 0));
        assert_eq!(filter(b, 0), (1, 0));
        assert_eq!(filter(b, 1), (1, 1));
        assert_eq!(filter(a, 1), (0, 0));
    }
    #[test]
    fn bounded_display_profiles_and_physical_keys() {
        assert_eq!(dimensions(Video::default(), 1), (1280, 720, 60));
        assert_eq!(dimensions(Video::default(), 2), (1920, 1080, 60));
        assert_eq!(scan::of(Key::A), Some((30, false)));
        assert_eq!(scan::of(Key::ControlRight), Some((29, true)));
        assert!(Seat::open(State::default()).is_err());
    }

    #[test]
    fn simulated_devices_release_every_held_key_and_button() {
        use std::{cell::RefCell, rc::Rc};
        #[derive(Clone, Default)]
        struct Fake(Rc<RefCell<Vec<String>>>);
        impl Keyboard for Fake {
            fn key(&mut self, key: Key, down: bool) -> alluno_input_core::Result<()> {
                self.0.borrow_mut().push(format!("{key:?} {down}"));
                Ok(())
            }
        }
        impl Mouse for Fake {
            fn move_abs(&mut self, _: u16, _: u16) -> alluno_input_core::Result<()> {
                unreachable!()
            }
            fn move_rel(&mut self, x: i32, y: i32) -> alluno_input_core::Result<()> {
                self.0.borrow_mut().push(format!("move {x} {y}"));
                Ok(())
            }
            fn button(&mut self, b: MouseButton, down: bool) -> alluno_input_core::Result<()> {
                self.0.borrow_mut().push(format!("{b:?} {down}"));
                Ok(())
            }
            fn wheel(&mut self, _: i32, y: i32) -> alluno_input_core::Result<()> {
                self.0.borrow_mut().push(format!("wheel {y}"));
                Ok(())
            }
        }
        let f = Fake::default();
        let mut seat = Seat {
            guard: Default::default(),
            keyboard: Box::new(f.clone()),
            mouse: Box::new(f.clone()),
            previous: Default::default(),
        };
        let mut state = State {
            x: u16::MAX,
            y: 4,
            buttons: 1,
            wheel: 53,
            ..Default::default()
        };
        state.key(30, true);
        seat.sync(state, &Meters::default()).unwrap();
        seat.sync(state, &Meters::default()).unwrap();
        drop(seat);
        assert_eq!(
            *f.0.borrow(),
            [
                "A true",
                "move -1 4",
                "Left true",
                "wheel 32",
                "A false",
                "Left false"
            ]
        );
        let g = Fake::default();
        let mut switching = Seat {
            guard: Default::default(),
            keyboard: Box::new(g.clone()),
            mouse: Box::new(g.clone()),
            previous: State {
                input: ABSOLUTE,
                buttons: 1,
                ..Default::default()
            },
        };
        let absolute = State {
            x: 1,
            y: 1,
            wheel: 53,
            ..switching.previous
        };
        switching.sync(absolute, &Meters::default()).unwrap();
        assert_eq!(switching.previous.buttons, 0);
        assert_eq!(switching.previous.wheel, 53);
        let ready = Meters::default();
        *ready.output.lock().unwrap() = Some([0, 0, 800, 600]);
        switching
            .sync(
                State {
                    wheel: 55,
                    ..absolute
                },
                &ready,
            )
            .unwrap();
        switching
            .sync(
                State {
                    buttons: 0,
                    x: 0,
                    y: 0,
                    wheel: 55,
                    ..absolute
                },
                &ready,
            )
            .unwrap();
        assert_eq!(switching.previous.wheel, 55);
        assert_eq!(*g.0.borrow(), ["Left false"]);
        let idle = InputWorker::spawn(Default::default());
        idle.send(State::default());
        drop(idle);
    }

    #[test]
    fn backlog_converges_on_latest_state_and_disable_preempts_work() {
        let queue = Pending::new();
        for x in 0..=64 {
            queue.send(State {
                input: 1,
                x,
                ..Default::default()
            });
        }
        assert_eq!(queue.next(Duration::ZERO).unwrap().x, 64);
        assert_eq!(queue.next(Duration::ZERO), Some(State::default()));
        queue.send(State {
            input: 2,
            buttons: 1,
            ..Default::default()
        });
        queue.send(State::default());
        assert_eq!(queue.next(Duration::ZERO), Some(State::default()));
        queue.send(State {
            input: 1,
            ..Default::default()
        });
        queue.close();
        queue.send(State::default());
        assert_eq!(queue.next(Duration::ZERO), None);
    }
}
