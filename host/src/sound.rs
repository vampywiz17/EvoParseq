//! WASAPI shared-mode 48 kHz stereo PCM16. COM objects stay on their owner.
use anyhow::{ensure, Result};
use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};
use tokio::sync::mpsc;
use windows::Win32::{Media::Audio::*, System::Com::*};

pub const BLOCK: usize = 480; // 2.5 ms, fits the minimum negotiated packet.
pub fn valid(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.len() <= BLOCK && bytes.len().is_multiple_of(4)
}
struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}
struct Stream {
    client: IAudioClient,
    _com: Apartment,
}
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}
impl Stream {
    fn start(capture: bool) -> Result<Self> {
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok()?;
            let com = Apartment;
            let devices: IMMDeviceEnumerator =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let fmt = WAVEFORMATEX {
                wFormatTag: 1,
                nChannels: 2,
                nSamplesPerSec: 48000,
                nAvgBytesPerSec: 192000,
                nBlockAlign: 4,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
                | if capture {
                    AUDCLNT_STREAMFLAGS_LOOPBACK
                } else {
                    0
                };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 300_000, 0, &fmt, None)?;
            client.Start()?;
            Ok(Self { client, _com: com })
        }
    }
}
pub struct Task {
    pub live: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Task {
    fn spawn(run: impl FnOnce(&AtomicBool, &AtomicBool) -> Result<()> + Send + 'static) -> Self {
        let live = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let (a, b) = (live.clone(), stop.clone());
        let thread = thread::spawn(move || {
            if run(&a, &b).is_err() {
                log::warn!(target:crate::diagnostics::TARGET,"wasapi=unavailable");
            }
            a.store(false, Ordering::Relaxed);
        });
        Self {
            live,
            stop,
            thread: Some(thread),
        }
    }
    pub fn capture(tx: mpsc::Sender<Vec<u8>>) -> Self {
        Self::spawn(move |live, stop| {
            let stream = Stream::start(true)?;
            unsafe {
                let input: IAudioCaptureClient = stream.client.GetService()?;
                live.store(true, Ordering::Relaxed);
                while !stop.load(Ordering::Relaxed) {
                    if input.GetNextPacketSize()? == 0 {
                        thread::sleep(Duration::from_millis(3));
                        continue;
                    }
                    let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0, 0);
                    input.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                    if frames == 0 {
                        continue;
                    }
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 == 0 && !data.is_null() {
                        // The borrowed packet expires at ReleaseBuffer.
                        let bytes = std::slice::from_raw_parts(data, frames as usize * 4);
                        for chunk in bytes.chunks(BLOCK) {
                            let _ = tx.try_send(chunk.to_vec());
                        }
                    }
                    input.ReleaseBuffer(frames)?;
                }
            }
            Ok(())
        })
    }
}
impl Drop for Task {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
pub struct Playback {
    tx: std::sync::mpsc::SyncSender<Vec<u8>>,
    pub task: Task,
}
impl Playback {
    pub fn open() -> Self {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(12);
        let task = Task::spawn(move |live, stop| {
            let stream = Stream::start(false)?;
            unsafe {
                let render: IAudioRenderClient = stream.client.GetService()?;
                let size = stream.client.GetBufferSize()?;
                live.store(true, Ordering::Relaxed);
                while !stop.load(Ordering::Relaxed) {
                    let Ok(bytes) = rx.recv_timeout(Duration::from_millis(10)) else {
                        continue;
                    };
                    ensure!(valid(&bytes), "invalid PCM");
                    let n = (bytes.len() / 4) as u32;
                    if size.saturating_sub(stream.client.GetCurrentPadding()?) < n {
                        continue;
                    }
                    let dst = render.GetBuffer(n)?;
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
                    render.ReleaseBuffer(n, 0)?;
                }
            }
            Ok(())
        });
        Self { tx, task }
    }
    pub fn submit(&self, bytes: &[u8]) {
        if valid(bytes) {
            let _ = self.tx.try_send(bytes.to_vec());
        }
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn bounded_interleaved_pcm() {
        for n in 0..=500 {
            assert_eq!(super::valid(&vec![0; n]), n > 0 && n <= 480 && n % 4 == 0);
        }
    }
}
