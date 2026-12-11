//! Opt-in video-only adapter. Protocol, pairing and route policy are shared
//! with the experimental host; the existing native decoder owns every pixel.
use crate::{video_stream::Inspector, video_windows::Pipeline, window::Window};
use anyhow::{Context, Result};
use evoparseq_host::{
    config::Settings,
    session::{self, VideoSink},
};
use std::{
    path::Path,
    sync::{atomic::Ordering, Arc},
    time::Duration,
};

struct SessionWindow(Arc<Window>);
impl Drop for SessionWindow {
    fn drop(&mut self) {
        self.0.end_session();
        self.0.request_stop();
        self.0.close();
    }
}
struct Video<S, R> {
    submit: S,
    request: R,
    inspector: Inspector,
}
impl<S, R> VideoSink for Video<S, R>
where
    S: FnMut(&[u8], crate::video_stream::PacketInfo) -> bool,
    R: FnMut() -> bool,
{
    async fn frame(&mut self, bytes: &[u8]) -> Result<bool> {
        let info = self
            .inspector
            .receive(bytes)
            .context("Invalid EvoParseq H.264 access unit")?;
        Ok((self.submit)(bytes, info))
    }
    fn request_idr(&mut self) -> bool {
        (self.request)()
    }
}

pub(super) fn run(path: &Path) -> Result<()> {
    // Validate before creating a window or opening any network connection.
    let settings = Settings::read(path).context("Cannot read experimental client configuration")?;
    let lifecycle = create_window()?;
    let window = &lifecycle.0;
    let pipeline = Pipeline::start(
        window.clone(),
        crate::video_output::DisplayCatchUpPolicy::Fixed,
    );
    let mut video = Video {
        submit: |bytes: &[u8], info| pipeline.submit(bytes, info),
        request: || pipeline.take_keyframe_request().is_some(),
        inspector: Inspector::default(),
    };
    let result = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .context("Could not initialize EvoParseq runtime")?
        .block_on(session::receive_into(
            &settings,
            &mut video,
            local(window, || pipeline.native_failure()),
        ));
    pipeline.stop();
    result
}
pub(super) fn run_logged(path: &Path, log_path: &Path) -> Result<()> {
    anyhow::ensure!(
        log_path != path
            && log_path
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("jsonl")),
        "Use a separate .jsonl diagnostic log file"
    );
    crate::event_log::initialize(log_path.to_path_buf(), true)
        .context("Cannot open experimental diagnostic log")?;
    let _guard = crate::event_log::Guard;
    super::experimental_log::install()?;
    crate::event_log::record(
        "INFO",
        "experimental_connection_started",
        serde_json::json!({"protocol":"EvoParseq","diagnostic_schema":1}),
    );
    let result = run(path);
    crate::event_log::record(
        if result.is_ok() { "INFO" } else { "ERROR" },
        "experimental_connection_finished",
        serde_json::json!({"success":result.is_ok()}),
    );
    result
}
fn create_window() -> Result<SessionWindow> {
    let window = Window::create_native()?;
    let lifecycle = SessionWindow(window.clone());
    // This first opt-in viewer has no remote control menu or input capture.
    window.remote_controls.store(false, Ordering::Release);
    window.set_input_state(crate::input_state::State {
        detached: true,
        ..Default::default()
    });
    unsafe {
        let title: Vec<u16> = "EvoParseq — Experimental host (view only)"
            .encode_utf16()
            .chain(Some(0))
            .collect();
        windows_sys::Win32::UI::WindowsAndMessaging::SetWindowTextW(
            window.handle(),
            title.as_ptr(),
        );
    }
    Ok(lifecycle)
}
async fn local(window: &Window, mut failure: impl FnMut() -> Option<&'static str>) -> Result<()> {
    // Same UI/lifecycle cadence as the existing independent host adapter;
    // frames go directly to the decoder, without a second event queue.
    let mut tick = tokio::time::interval(Duration::from_millis(50));
    let mut events = std::collections::VecDeque::new();
    let mut fullscreen = window.native_fullscreen();
    loop {
        tick.tick().await;
        window.events.take_batch(&mut events);
        while let Some(event) = events.pop_front() {
            match event {
                crate::window::Event::Fullscreen(active) => {
                    fullscreen = active;
                    window.set_fullscreen(active);
                }
                crate::window::Event::Shortcut(crate::input::Shortcut::Fullscreen) => {
                    fullscreen = !fullscreen;
                    window.set_fullscreen(fullscreen);
                }
                crate::window::Event::Shortcut(crate::input::Shortcut::Disconnect) => return Ok(()),
                _ => {}
            }
        }
        if window.closing.load(Ordering::Acquire) || window.stop.stopped() {
            return Ok(());
        }
        if let Some(stage) = failure() {
            anyhow::bail!("EvoParseq video failed: {stage}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn encoded_h264_reuses_inspection_and_preserves_decoder_backpressure() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let mut frames = Vec::new();
        let mut accept = true;
        let idr = [0, 0, 1, 0x65, 0x88, 0x84];
        {
            let mut video = Video {
                submit: |bytes: &[u8], info: crate::video_stream::PacketInfo| {
                    frames.push((bytes.to_vec(), info.idr, info.codec));
                    let result = accept;
                    accept = false;
                    result
                },
                request: || true,
                inspector: Inspector::default(),
            };
            assert!(runtime.block_on(video.frame(&idr)).unwrap());
            assert!(!runtime
                .block_on(video.frame(&[0, 0, 1, 0x41, 0x88]))
                .unwrap());
            assert!(runtime.block_on(video.frame(&[99])).is_err());
            assert!(video.request_idr());
        }
        assert_eq!(frames.len(), 2);
        assert_eq!(
            frames[0],
            (idr.to_vec(), true, crate::video_stream::Codec::H264)
        );
        assert!(!frames[1].1);
    }
    #[test]
    fn missing_configuration_fails_before_network_or_desktop_access() {
        assert!(run(Path::new("missing-isolated-evoparseq-viewer-settings.json")).is_err());
        assert!(run_logged(
            Path::new("missing-isolated-evoparseq-viewer-settings.json"),
            Path::new("identity.dpapi")
        )
        .is_err());
        assert!(run_logged(Path::new("same.jsonl"), Path::new("same.jsonl")).is_err());
    }
    #[test]
    fn view_only_window_handles_local_controls_cancellation_and_decoder_failure() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let lifecycle = create_window().unwrap();
        let window = &lifecycle.0;
        assert!(!window.remote_controls.load(Ordering::Acquire));
        window.events.push(crate::window::Event::Fullscreen(false));
        window.events.push(crate::window::Event::Shortcut(
            crate::input::Shortcut::Fullscreen,
        ));
        window.events.push(crate::window::Event::Shortcut(
            crate::input::Shortcut::Disconnect,
        ));
        runtime.block_on(local(window, || None)).unwrap();
        // Fullscreen is posted to the owning UI thread. Wait for its actual
        // state transition, rather than assuming PostMessage completed it.
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !window.native_fullscreen() && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(window.native_fullscreen());
        window.set_fullscreen(false);
        assert!(runtime
            .block_on(local(window, || Some("video-native-synthetic-failure")))
            .is_err());
        window.request_stop();
        runtime.block_on(local(window, || None)).unwrap();
        drop(lifecycle);
    }
}
