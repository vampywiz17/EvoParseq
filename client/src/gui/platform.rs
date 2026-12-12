//! Supported Win32 adapters for DWM material and the retained video HWND.
use super::video_window::Window;
use raw_window_handle::RawWindowHandle;
use std::sync::{Arc, Mutex};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::{Dwm::*, Gdi::*},
    UI::WindowsAndMessaging::*,
};
pub fn configure_renderer() {
    // Called at the executable entry before Iced, logging or session threads.
    // Backends::from_env is documented in the pinned wgpu public API.
    if let Some(backend) =
        crate::desktop::renderer_default(std::env::var_os("WGPU_BACKEND").is_some())
    {
        std::env::set_var("WGPU_BACKEND", backend);
    }
}
pub fn fatal(message: &str) {
    unsafe {
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        MessageBoxW(
            std::ptr::null_mut(),
            wide(message).as_ptr(),
            wide("EvoParseq").as_ptr(),
            MB_OK | MB_ICONERROR,
        );
    }
}
pub fn material(raw: RawWindowHandle, dark: bool, overlay: bool) {
    if let RawWindowHandle::Win32(raw) = raw {
        unsafe {
            let hwnd = raw.hwnd.get() as HWND;
            let mode = i32::from(dark);
            let backdrop = if overlay { 3u32 } else { 2u32 };
            // Windows 11 can supply the native material. Older systems retain
            // Iced's translucent fill when a documented DWM attribute is rejected.
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
                (&mode as *const i32).cast(),
                4,
            );
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE as u32,
                (&backdrop as *const u32).cast(),
                4,
            );
            let margins = windows_sys::Win32::UI::Controls::MARGINS {
                cxLeftWidth: -1,
                cxRightWidth: -1,
                cyTopHeight: -1,
                cyBottomHeight: -1,
            };
            let _ = DwmExtendFrameIntoClientArea(hwnd, &margins);
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Anchor {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub visible: bool,
}
pub fn anchor(
    window: &Window,
    expanded: bool,
    overlay: Option<usize>,
    flyout: Option<usize>,
) -> Option<Anchor> {
    unsafe {
        let hwnd = window.handle();
        if hwnd.is_null() || IsWindow(hwnd) == 0 {
            return None;
        }
        let mut r = RECT::default();
        if GetClientRect(hwnd, &mut r) == 0 {
            return None;
        }
        let mut p = POINT::default();
        if ClientToScreen(hwnd, &mut p) == 0 {
            return None;
        }
        let dpi = windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd).max(96) as f32 / 96.;
        let (width, height) = crate::desktop::overlay_size(expanded);
        let w = (width * dpi).round() as i32;
        let h = (height * dpi).round() as i32;
        let foreground = GetForegroundWindow() as usize;
        Some(Anchor {
            x: p.x + (r.right - w) / 2,
            y: p.y + (18. * dpi) as i32,
            width: w,
            height: h,
            visible: IsWindowVisible(hwnd) != 0
                && IsIconic(hwnd) == 0
                && (foreground == hwnd as usize
                    || overlay == Some(foreground)
                    || flyout == Some(foreground)),
        })
    }
}
pub fn flyout_anchor(bar: Anchor) -> Anchor {
    let scale = bar.width as f32 / crate::desktop::OVERLAY_WIDTH;
    let (w, h) = crate::desktop::overlay_size(true);
    let width = (w * scale).round() as i32;
    Anchor {
        x: bar.x + bar.width - width,
        y: bar.y + (60. * scale).round() as i32,
        width,
        height: (h * scale).round() as i32,
        visible: bar.visible,
    }
}
pub fn bounds(raw: RawWindowHandle) -> Option<Anchor> {
    let RawWindowHandle::Win32(raw) = raw else {
        return None;
    };
    unsafe {
        let hwnd = raw.hwnd.get() as HWND;
        let mut r = RECT::default();
        if GetWindowRect(hwnd, &mut r) == 0 {
            return None;
        }
        Some(Anchor {
            x: r.left,
            y: r.top,
            width: r.right - r.left,
            height: r.bottom - r.top,
            visible: IsWindowVisible(hwnd) != 0,
        })
    }
}
pub fn position(raw: RawWindowHandle, anchor: Anchor) {
    if let RawWindowHandle::Win32(raw) = raw {
        unsafe {
            SetWindowPos(
                raw.hwnd.get() as HWND,
                HWND_TOPMOST,
                anchor.x,
                anchor.y,
                anchor.width,
                anchor.height,
                SWP_NOACTIVATE
                    | if anchor.visible {
                        SWP_SHOWWINDOW
                    } else {
                        SWP_HIDEWINDOW
                    },
            );
        }
    }
}
pub struct Session {
    pub window: Arc<Window>,
    pub result: Arc<Mutex<Option<Result<(), String>>>>,
    owner: Option<std::thread::JoinHandle<()>>,
}
impl Session {
    #[cfg(any(test, feature = "ui-preview"))]
    pub(super) fn fixture(window: Arc<Window>) -> Self {
        Self {
            window,
            result: Arc::new(Mutex::new(None)),
            owner: None,
        }
    }

    pub fn start(
        settings: evoparseq_host::config::Settings,
        network: crate::network::Settings,
        turn: crate::network::Service,
    ) -> anyhow::Result<Self> {
        let (ready, rx) = std::sync::mpsc::sync_channel(1);
        let result = Arc::new(Mutex::new(None));
        let done = result.clone();
        let owner = std::thread::Builder::new()
            .name("evoparseq-video-ui".into())
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                    || -> anyhow::Result<()> {
                        let window = Window::create_native()?;
                        if ready.send(window.clone()).is_err() {
                            window.close();
                            return Ok(());
                        }
                        let video = window.clone();
                        let worker = std::thread::Builder::new()
                            .name("evoparseq-session".into())
                            .spawn(move || {
                                let outcome =
                                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                        crate::session::run(settings, network, turn, video.clone())
                                    }))
                                    .unwrap_or_else(|_| {
                                        Err(anyhow::anyhow!("Session worker failed"))
                                    });
                                video.close();
                                outcome
                            });
                        let worker = match worker {
                            Ok(w) => w,
                            Err(e) => {
                                window.close();
                                return Err(e.into());
                            }
                        };
                        unsafe {
                            let mut message = std::mem::zeroed();
                            while !window.handle().is_null() {
                                let n = GetMessageW(&mut message, std::ptr::null_mut(), 0, 0);
                                if n <= 0 {
                                    window.request_stop();
                                    break;
                                }
                                TranslateMessage(&message);
                                DispatchMessageW(&message);
                            }
                        }
                        let outcome = worker
                            .join()
                            .map_err(|_| anyhow::anyhow!("Session worker stopped unexpectedly"))?;
                        outcome
                    },
                ))
                .unwrap_or_else(|_| Err(anyhow::anyhow!("Video window stopped unexpectedly")));
                *done.lock().unwrap() = Some(outcome.map_err(|e| format!("{e:#}")));
            })?;
        match rx.recv() {
            Ok(window) => Ok(Self {
                window,
                result,
                owner: Some(owner),
            }),
            Err(_) => {
                let _ = owner.join();
                anyhow::bail!("Cannot open the native video surface")
            }
        }
    }
    pub fn finished(&mut self) -> Option<Result<(), String>> {
        let outcome = self.result.lock().unwrap().take()?;
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
        Some(outcome)
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.window.request_stop();
        if let Some(owner) = self.owner.take() {
            let _ = owner.join();
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flyout_tracks_toolbar_edge_at_physical_dpi_and_preserves_visibility() {
        for scale in [1., 1.5, 2.] {
            let bar = Anchor {
                x: 120,
                y: 80,
                width: (crate::desktop::OVERLAY_WIDTH * scale) as i32,
                height: (crate::desktop::OVERLAY_COLLAPSED * scale) as i32,
                visible: false,
            };
            let panel = flyout_anchor(bar);
            assert_eq!(panel.x + panel.width, bar.x + bar.width);
            assert_eq!(panel.y, bar.y + (60. * scale) as i32);
            assert_eq!(panel.width, (420. * scale) as i32);
            assert!(!panel.visible);
            assert!(panel.height > bar.height);
        }
    }
}
