//! Opt-in offline EOS adapter. Never built in normal playback libraries.
use super::*;

impl Pipeline {
    pub(crate) fn reference_eos(&self) {
        self.state.reference_eos.store(true, Ordering::Release);
        if let Some(worker) = self.state.thread.get() {
            worker.unpark();
        }
    }
}
pub(super) fn finish(state: &State, decoder: Option<&mut Decoder>) -> Result<()> {
    if !state.reference_eos.load(Ordering::Acquire) {
        return Ok(());
    }
    // The JNI producer publishes this request only after queuing the last AU,
    // and accepts no further fixture input. Re-read the queue after Acquire:
    // the worker's earlier empty pop may predate that final enqueue. This is
    // the only worker, so an empty queue here also means no AU is pending.
    {
        let queue = state.queue.lock().unwrap_or_else(|e| e.into_inner());
        if queue.stopped || queue.report.queue_depth != 0 {
            return Ok(());
        }
    }
    let Some(decoder) = decoder else {
        return Ok(());
    };
    let Some(index) = decoder
        .callbacks
        .slots
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pop_front()
    else {
        return Ok(());
    };
    // SAFETY: documented empty EOS input on this decoder's available input slot.
    // This drains a finite fixture; it is not used by the live stream.
    let status = unsafe {
        ndk::AMediaCodec_queueInputBuffer(
            decoder.codec,
            index,
            0,
            0,
            0,
            ndk::AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM,
        )
        .0
    };
    state.counters.check("reference-eos", status)?;
    state.reference_eos.store(false, Ordering::Release);
    Ok(())
}
pub(super) fn render(normal: bool, info: &ndk::AMediaCodecBufferInfo) -> bool {
    normal && !(info.flags & ndk::AMEDIACODEC_BUFFER_FLAG_END_OF_STREAM != 0 && info.size == 0)
}
pub(crate) fn idle() -> bool {
    ACTIVE.load(Ordering::Acquire) == 0
}
