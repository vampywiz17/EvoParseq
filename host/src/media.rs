//! One bounded handoff between a thread-affine platform source and the network.
//! Static dispatch keeps policy testable without a second queue or runtime.
use anyhow::Result;
use std::sync::{
    atomic::{AtomicBool, AtomicU32, Ordering},
    Arc,
};

pub trait Source {
    fn poll(&mut self) -> Result<Option<Vec<u8>>>;
    fn request_keyframe(&self) -> Result<()>;
    fn set_bitrate(&mut self, bitrate: u32) -> Result<()>;
}
#[derive(Default)]
pub struct Meters {
    pub slice_rows: u32,
    pub output: std::sync::Mutex<Option<[i32; 4]>>,
    pub desired: std::sync::atomic::AtomicU8,
    pub active: std::sync::atomic::AtomicU8,
    pub capture: AtomicU32,
    pub encode: AtomicU32,
}
pub struct Worker {
    pub permissions: crate::control::Permissions,
    pub meters: Arc<Meters>,
    pub frames: tokio::sync::mpsc::Receiver<Result<Vec<u8>>>,
    pub force: Arc<AtomicBool>,
    pub bitrate: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Worker {
    pub fn spawn<S: Source + 'static>(open: impl FnOnce() -> Result<S> + Send + 'static) -> Self {
        let (tx, frames) = tokio::sync::mpsc::channel(1);
        let stop = Arc::new(AtomicBool::new(false));
        let force = Arc::new(AtomicBool::new(false));
        let bitrate = Arc::new(AtomicU32::new(0));
        let worker_bitrate = bitrate.clone();
        let worker_stop = stop.clone();
        let worker_force = force.clone();
        let thread = std::thread::spawn(move || {
            let result = (|| -> Result<()> {
                // Construction and destruction both occur on the media thread;
                // the source itself does not need Send or an unsafe Send impl.
                let mut source = open()?;
                while !worker_stop.load(Ordering::Relaxed) {
                    let rate = worker_bitrate.swap(0, Ordering::Relaxed);
                    if rate > 0 {
                        source.set_bitrate(rate)?;
                    }
                    if worker_force.swap(false, Ordering::Relaxed) {
                        source.request_keyframe()?;
                    }
                    if let Some(bytes) = source.poll()? {
                        if tx.blocking_send(Ok(bytes)).is_err() {
                            break;
                        }
                    }
                }
                Ok(())
            })();
            if let Err(error) = result {
                let _ = tx.blocking_send(Err(error));
            }
        });
        Self {
            permissions: Default::default(),
            meters: Default::default(),
            frames,
            force,
            bitrate,
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Close before join, including when a network future is cancelled.
        // This releases a producer blocked on the one-slot handoff.
        self.frames.close();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Saturating {
        produced: Arc<std::sync::atomic::AtomicUsize>,
        dropped: Arc<AtomicBool>,
    }
    impl Source for Saturating {
        fn poll(&mut self) -> Result<Option<Vec<u8>>> {
            self.produced.fetch_add(1, Ordering::Relaxed);
            Ok(Some(vec![1]))
        }
        fn request_keyframe(&self) -> Result<()> {
            Ok(())
        }
        fn set_bitrate(&mut self, _: u32) -> Result<()> {
            Ok(())
        }
    }
    impl Drop for Saturating {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::Relaxed);
        }
    }
    #[test]
    fn dropping_a_backpressured_worker_releases_thread_and_source() {
        let produced = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let dropped = Arc::new(AtomicBool::new(false));
        let source = Saturating {
            produced: produced.clone(),
            dropped: dropped.clone(),
        };
        let worker = Worker::spawn(move || Ok(source));
        let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while produced.load(Ordering::Relaxed) < 2 {
            assert!(std::time::Instant::now() < until);
            std::thread::yield_now();
        }
        drop(worker);
        assert!(dropped.load(Ordering::Relaxed));
        assert_eq!(produced.load(Ordering::Relaxed), 2);
    }
    #[tokio::test]
    async fn initialization_errors_cross_the_same_bounded_handoff() {
        let mut worker = Worker::spawn(|| -> Result<Saturating> {
            anyhow::bail!("synthetic initialization failure")
        });
        assert!(worker.frames.recv().await.unwrap().is_err());
    }
}
