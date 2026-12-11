use super::*;
use crate::media::Source;
use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, AtomicUsize},
        Arc,
    },
};
async fn pair() -> (Endpoint, Endpoint, DTLSConn, DTLSConn) {
    let a = Endpoint::new(Attempt::Direct, None, true).await.unwrap();
    let b = Endpoint::new(Attempt::Direct, None, true).await.unwrap();
    let (ad, bd) = tokio::join!(a.description(), b.description());
    let ad = ad.unwrap();
    let bd = bd.unwrap();
    let (ac, bc) = tokio::join!(a.establish(&bd, true), b.establish(&ad, false));
    (a, b, ac.unwrap(), bc.unwrap())
}
struct Fixture {
    frames: VecDeque<Vec<u8>>,
    requested: Arc<AtomicUsize>,
    finished: Arc<AtomicBool>,
}
impl Source for Fixture {
    fn poll(&mut self) -> Result<Option<Vec<u8>>> {
        if let Some(bytes) = self.frames.pop_front() {
            return Ok(Some(bytes));
        }
        if self.finished.load(Ordering::Relaxed) {
            bail!("synthetic source finished");
        }
        std::thread::sleep(Duration::from_millis(2));
        Ok(None)
    }
    fn request_keyframe(&self) -> Result<()> {
        self.requested.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }
}
fn fixture(frames: Vec<Vec<u8>>) -> (Worker, Arc<AtomicUsize>, Arc<AtomicBool>) {
    let requested = Arc::new(AtomicUsize::new(0));
    let finished = Arc::new(AtomicBool::new(false));
    let source = Fixture {
        frames: frames.into(),
        requested: requested.clone(),
        finished: finished.clone(),
    };
    (Worker::spawn(move || Ok(source)), requested, finished)
}
struct Writer {
    bytes: Vec<u8>,
    expected: usize,
    complete: Option<tokio::sync::oneshot::Sender<()>>,
}
impl AsyncWrite for Writer {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        bytes: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        self.bytes.extend_from_slice(bytes);
        if self.bytes.len() >= self.expected {
            if let Some(done) = self.complete.take() {
                let _ = done.send(());
            }
        }
        std::task::Poll::Ready(Ok(bytes.len()))
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}
#[tokio::test]
async fn fragmented_encoded_frames_cross_the_real_dtls_send_receive_path() {
    let (a, b, ac, bc) = pair().await;
    let mut idr = vec![7u8; 2200];
    idr[..5].copy_from_slice(&[0, 0, 0, 1, 0x65]);
    let delta = vec![0, 0, 1, 0x41, 9, 8, 7];
    let expected = [idr.clone(), delta.clone()].concat();
    let (worker, _, finished) = fixture(vec![idr, delta]);
    let (done, wait) = tokio::sync::oneshot::channel();
    let mut writer = Writer {
        bytes: vec![],
        expected: expected.len(),
        complete: Some(done),
    };
    let sender = async {
        let send = send_worker(&ac, Video::default(), 1100, worker);
        let stop = async {
            tokio::time::timeout(Duration::from_secs(3), wait)
                .await
                .unwrap()
                .unwrap();
            finished.store(true, Ordering::Relaxed);
        };
        let (result, ()) = tokio::join!(send, stop);
        assert!(result.is_err());
        let _ = ac.close().await;
    };
    let (_, received) = tokio::join!(sender, receive_video(&bc, &mut writer, 1100));
    assert!(received.is_err());
    assert_eq!(writer.bytes, expected);
    let _ = bc.close().await;
    a.close().await;
    b.close().await;
}
#[tokio::test]
async fn lost_reference_frames_request_idr_and_negotiated_limits_are_enforced() {
    let (a, b, ac, bc) = pair().await;
    let mut output = Vec::new();
    let mut packet = Vec::new();
    Header {
        channel: Channel::Video,
        keyframe: false,
        sequence: 0,
        frame: 0,
        part: 0,
        parts: 1,
        timestamp_us: 0,
        generation: 0,
    }
    .encode(&[0, 0, 1, 0x41], &mut packet)
    .unwrap();
    let peer = async {
        ac.write(&packet, None).await.unwrap();
        let mut feedback = [0u8; 100];
        let length = ac
            .read(&mut feedback, Some(Duration::from_secs(2)))
            .await
            .unwrap();
        let (header, payload) = Header::decode(&feedback[..length]).unwrap();
        assert_eq!(header.channel, Channel::Feedback);
        assert_eq!(payload, [1]);
        let _ = ac.close().await;
    };
    let (_, result) = tokio::join!(peer, receive_video(&bc, &mut output, 1100));
    assert!(result.is_err());
    assert!(output.is_empty());
    let _ = bc.close().await;
    a.close().await;
    b.close().await;
    let (a, b, ac, bc) = pair().await;
    Header {
        channel: Channel::Video,
        keyframe: true,
        sequence: 0,
        frame: 0,
        part: 0,
        parts: 1,
        timestamp_us: 0,
        generation: 0,
    }
    .encode(&vec![1; 600], &mut packet)
    .unwrap();
    ac.write(&packet, None).await.unwrap();
    assert!(receive_video(&bc, &mut output, 576).await.is_err());
    let _ = ac.close().await;
    let _ = bc.close().await;
    a.close().await;
    b.close().await;
}
#[tokio::test]
async fn authenticated_feedback_reaches_source_and_invalid_feedback_stops_session() {
    let (a, b, ac, bc) = pair().await;
    let (worker, requested, _) = fixture(vec![]);
    let peer = async {
        let mut feedback = Vec::new();
        let h = Header {
            channel: Channel::Feedback,
            keyframe: false,
            sequence: 0,
            frame: 0,
            part: 0,
            parts: 1,
            timestamp_us: 0,
            generation: 0,
        };
        h.encode(&[1], &mut feedback).unwrap();
        bc.write(&feedback, None).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            while requested.load(Ordering::Relaxed) == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        h.encode(&[2], &mut feedback).unwrap();
        bc.write(&feedback, None).await.unwrap();
    };
    let (result, ()) = tokio::join!(send_worker(&ac, Video::default(), 1100, worker), peer);
    assert!(result.is_err());
    assert_eq!(requested.load(Ordering::Relaxed), 1);
    assert!(send_video(
        &ac,
        Video {
            width: 0,
            ..Video::default()
        },
        1100
    )
    .await
    .is_err());
    let (worker, _, _) = fixture(vec![]);
    assert!(send_worker(&ac, Video::default(), 0, worker).await.is_err());
    let _ = ac.close().await;
    let _ = bc.close().await;
    a.close().await;
    b.close().await;
    for attempt in [
        Attempt::Direct,
        Attempt::TurnUdp,
        Attempt::TurnTcp,
        Attempt::TurnTls,
    ] {
        assert_eq!(route(route_id(attempt)).unwrap(), attempt);
    }
    assert!(route(4).is_err());
}
