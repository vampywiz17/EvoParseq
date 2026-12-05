//! Session-local compressed receive storage. No decoded pixels or OS resources.
//! Idle capacity is bounded independently of the active reassembly limit.
const FRAGMENT_SLOTS: usize = 64;
const FRAGMENT_BYTES: usize = 128 * 1024;
const MESSAGE_SLOTS: usize = 4;
const MESSAGE_BYTES: usize = 2 * 1024 * 1024;
const BATCH_SLOTS: usize = 64;

#[derive(Default)]
struct Cache {
    free: Vec<Vec<u8>>,
    bytes: usize,
    #[cfg(test)]
    growths: usize,
}
impl Cache {
    fn take(&mut self, needed: usize) -> Vec<u8> {
        let mut buffer = self.free.pop().unwrap_or_default();
        self.bytes -= buffer.capacity();
        if buffer.capacity() < needed {
            #[cfg(test)]
            {
                self.growths += 1;
            }
            buffer.reserve_exact(needed);
        }
        buffer
    }

    fn recycle(&mut self, mut buffer: Vec<u8>, slots: usize, budget: usize) {
        let capacity = buffer.capacity();
        if capacity == 0 || self.free.len() >= slots || capacity > budget.saturating_sub(self.bytes)
        {
            return;
        }
        buffer.clear();
        self.bytes += capacity;
        self.free.push(buffer);
    }
}

#[derive(Default)]
pub(crate) struct ReceiveBuffers {
    fragments: Cache,
    messages: Cache,
    batch: Vec<Vec<u8>>,
}
impl ReceiveBuffers {
    pub(crate) fn fragment(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut buffer = self.fragments.take(bytes.len());
        buffer.extend_from_slice(bytes);
        buffer
    }

    pub(crate) fn recycle_fragment(&mut self, buffer: Vec<u8>) {
        self.fragments
            .recycle(buffer, FRAGMENT_SLOTS, FRAGMENT_BYTES);
    }

    /// `needed` is the sum of already validated, present fragment payloads,
    /// never a reservation derived only from an untrusted fragment count.
    pub(crate) fn message(&mut self, needed: usize) -> Vec<u8> {
        self.messages.take(needed)
    }

    pub(crate) fn take_batch(&mut self) -> Vec<Vec<u8>> {
        std::mem::take(&mut self.batch)
    }

    pub(crate) fn recycle_batch(&mut self, mut batch: Vec<Vec<u8>>) {
        for buffer in batch.drain(..) {
            self.messages.recycle(buffer, MESSAGE_SLOTS, MESSAGE_BYTES);
        }
        if batch.capacity() <= BATCH_SLOTS && batch.capacity() >= self.batch.capacity() {
            self.batch = batch;
        }
    }

    #[cfg(test)]
    pub(crate) fn growths(&self) -> (usize, usize) {
        (self.fragments.growths, self.messages.growths)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buffers_retain_capacity_but_never_expose_previous_contents() {
        let mut buffers = ReceiveBuffers::default();
        let first = buffers.fragment(&[91; 1200]);
        let pointer = first.as_ptr();
        buffers.recycle_fragment(first);
        assert_eq!(buffers.fragments.bytes, 1200);
        let next = buffers.fragment(&[7; 30]);
        assert_eq!(next, [7; 30]);
        assert_eq!(next.as_ptr(), pointer);
        assert_eq!(buffers.fragments.bytes, 0);
        buffers.recycle_fragment(next);

        let mut batch = buffers.take_batch();
        let mut message = buffers.message(8000);
        message.extend([11; 8000]);
        let pointer = message.as_ptr();
        batch.push(message);
        let batch_pointer = batch.as_ptr();
        buffers.recycle_batch(batch);
        let mut batch = buffers.take_batch();
        assert!(batch.is_empty());
        assert_eq!(batch.as_ptr(), batch_pointer);
        let mut message = buffers.message(10);
        assert!(message.is_empty());
        assert_eq!(message.as_ptr(), pointer);
        message.extend([2; 10]);
        batch.push(message);
        buffers.recycle_batch(batch);
        assert_eq!(buffers.growths(), (1, 1));
    }

    #[test]
    fn caches_enforce_both_capacity_and_slot_limits() {
        let mut cache = Cache::default();
        cache.recycle(Vec::with_capacity(3), 2, 7);
        cache.recycle(Vec::with_capacity(4), 2, 7);
        cache.recycle(Vec::with_capacity(1), 2, 7);
        assert_eq!(cache.free.len(), 2);
        assert_eq!(cache.bytes, 7);
        let buffer = cache.take(4);
        assert_eq!(cache.bytes, 3);
        cache.recycle(buffer, 2, 7);
        assert_eq!(cache.bytes, 7);

        let mut cache = Cache::default();
        cache.recycle(Vec::new(), 4, 7);
        cache.recycle(Vec::with_capacity(8), 4, 7);
        cache.recycle(Vec::with_capacity(5), 4, 7);
        cache.recycle(Vec::with_capacity(3), 4, 7);
        assert_eq!(cache.free.len(), 1);
        assert_eq!(cache.bytes, 5);
        assert!(cache.take(6).capacity() >= 6);
        assert_eq!(cache.bytes, 0);
    }

    #[test]
    fn large_spikes_and_large_batch_metadata_are_not_retained() {
        let mut buffers = ReceiveBuffers::default();
        buffers.recycle_fragment(Vec::with_capacity(FRAGMENT_BYTES + 1));
        let mut batch = Vec::with_capacity(BATCH_SLOTS + 1);
        batch.push(buffers.message(MESSAGE_BYTES + 1));
        buffers.recycle_batch(batch);
        assert_eq!(buffers.fragments.bytes, 0);
        assert_eq!(buffers.messages.bytes, 0);
        assert_eq!(buffers.batch.capacity(), 0);

        let mut batch = Vec::new();
        for _ in 0..MESSAGE_SLOTS + 1 {
            batch.push(buffers.message(100));
        }
        buffers.recycle_batch(batch);
        assert_eq!(buffers.messages.free.len(), MESSAGE_SLOTS);
        let small = vec![buffers.message(10)];
        buffers.recycle_batch(small);
        assert!(buffers.batch.capacity() >= 4);
    }

    #[test]
    fn steady_compressed_payloads_need_no_additional_buffer_growth() {
        let mut buffers = ReceiveBuffers::default();
        for _ in 0..1000 {
            let fragment = buffers.fragment(&[5; 1184]);
            let mut message = buffers.message(6000);
            message.extend_from_slice(&fragment[14..]);
            buffers.recycle_fragment(fragment);
            let mut batch = buffers.take_batch();
            batch.push(message);
            buffers.recycle_batch(batch);
        }
        assert_eq!(buffers.growths(), (1, 1));
        assert!(buffers.fragments.bytes <= FRAGMENT_BYTES);
        assert!(buffers.messages.bytes <= MESSAGE_BYTES);
    }
}
