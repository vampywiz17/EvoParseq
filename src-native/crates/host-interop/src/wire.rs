use crate::display_layout::DisplayLayout;
use anyhow::{bail, ensure, Result};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};
type Received = (Vec<Vec<u8>>, Option<Vec<u8>>);
/// Protected peer heartbeat: separate from ordinary reliable/application frames.
pub const HEARTBEAT: [u8; 2] = [0xcd, 3];
pub enum Envelope<'a> {
    Close(crate::PeerClose),
    Reliable(&'a [u8]),
    Heartbeat,
}
pub fn envelope(bytes: &[u8]) -> Option<Envelope<'_>> {
    match bytes {
        [0xcd, 1, body @ ..] => Some(Envelope::Close(crate::PeerClose::decode(body))),
        [0xcd, 2, payload @ ..] => Some(Envelope::Reliable(payload)),
        [0xcd, 3, ..] => Some(Envelope::Heartbeat),
        _ => None,
    }
}
const MAX_FRAME: usize = 16 * 1024 * 1024;
#[derive(Serialize, Debug)]
pub struct Output {
    pub id: u32,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub active: bool,
    pub primary: bool,
    pub physical_size: [u32; 2],
    pub refresh_fields: crate::display_refresh::Fields,
}
pub(crate) fn be(b: &[u8], i: usize) -> u32 {
    u32::from_be_bytes(b[i..i + 4].try_into().unwrap())
}
pub fn outputs(b: &[u8]) -> Result<Vec<Output>> {
    ensure!(
        b.len() >= 12 && be(b, 0) as usize == b.len(),
        "Invalid output-list length"
    );
    let n = be(b, 4) as usize;
    ensure!(n <= 12, "Output list exceeds protocol limit");
    let mut p = 12;
    let mut out = Vec::new();
    for _ in 0..n {
        ensure!(p + 8 <= b.len(), "Truncated output entry");
        let id = be(b, p);
        let len = be(b, p + 4) as usize;
        p += 8;
        ensure!(
            len <= b.len() - p && b.len() - p - len >= 54,
            "Truncated output name/tail"
        );
        let name = String::from_utf8_lossy(&b[p..p + len])
            .chars()
            .take(128)
            .collect();
        p += len;
        out.push(Output {
            id,
            name,
            width: be(b, p + 8),
            height: be(b, p + 12),
            active: b[p + 52] != 0,
            primary: b[p + 53] != 0,
            physical_size: [be(b, p + 28), be(b, p + 32)],
            refresh_fields: crate::display_refresh::Fields {
                refresh_scaled: be(b, p + 44),
                native_refresh_scaled: be(b, p + 48),
            },
        });
        p += 54;
    }
    Ok(out)
}
/// Independent encoding of the six big-endian stream-request words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoConfig {
    pub hevc: bool,
    pub chroma_444: bool,
    pub mbps: u32,
    pub fps: u32,
}
impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            hevc: false,
            chroma_444: false,
            mbps: 10,
            fps: 30,
        }
    }
}
impl VideoConfig {
    pub fn validate(self) -> Result<()> {
        ensure!(
            (1..=100).contains(&self.mbps) && (1..=240).contains(&self.fps),
            "Invalid Phaze stream limits"
        );
        ensure!(!self.chroma_444 || self.hevc, "Phaze 4:4:4 requires HEVC");
        Ok(())
    }
    pub fn request(self, output: u32) -> Result<Vec<u8>> {
        self.validate()?;
        let mut b = vec![3];
        let caps = u32::from(self.hevc) | (u32::from(self.chroma_444) << 1);
        for x in [output, caps, self.mbps, self.fps, 4096, 4096] {
            b.extend(x.to_be_bytes());
        }
        Ok(b)
    }
}

pub(crate) fn ack_bandwidth(ack: &[u8]) -> Option<(f64, f64)> {
    if ack.len() != 62 || ack[0] != 4 {
        return None;
    }
    Some((
        f64::from_le_bytes(ack[34..42].try_into().unwrap()),
        f64::from_le_bytes(ack[42..50].try_into().unwrap()),
    ))
}

/// Phaze 0.14.3 layout observed in the client serializer. The option value
/// was corroborated by a successful stock session and an EvoParseq live test.
pub(crate) fn hello_with_refresh(
    raw_audio: bool,
    layout: DisplayLayout,
    refresh: crate::display_refresh::Probe,
) -> Vec<u8> {
    const CLIENT_DISPLAY_OPTION: u32 = 0x100;
    let mut flags = u32::from(raw_audio);
    if layout.enabled {
        flags |= CLIENT_DISPLAY_OPTION;
    }

    let mut b = vec![18];
    b.extend(flags.to_be_bytes());
    let count = if layout.enabled {
        layout.count.total()
    } else {
        0
    };
    b.extend((count as u32).to_be_bytes());
    let mut left = 0;
    for (index, resolution) in layout.resolutions().into_iter().take(count).enumerate() {
        let [width, height] = resolution.dimensions();
        const NAME: &[u8] = b"EvoParseq Display";
        let id = crate::display_refresh::descriptor_id(index);
        b.extend(id.to_be_bytes());
        b.extend((NAME.len() as u32).to_be_bytes());
        b.extend(NAME);
        // Arrange displays from left to right, with only the first primary.
        // x, y, logical size, rotation, native pixels, physical size, data/vendor.
        let fields = refresh.fields(index);
        for word in [
            left,
            0,
            width,
            height,
            0,
            width,
            height,
            crate::display_refresh::LEGACY_PHYSICAL_SIZE[0],
            crate::display_refresh::LEGACY_PHYSICAL_SIZE[1],
            0,
            0,
        ] {
            b.extend(word.to_be_bytes());
        }
        // Independent RefreshRate and NativeRefreshRate floats, in Hz x 10,000.
        b.extend(fields.refresh_scaled.to_be_bytes());
        b.extend(fields.native_refresh_scaled.to_be_bytes());
        b.extend([1, u8::from(index == 0)]);
        left += width;
    }
    b
}

#[cfg(test)]
fn hello(raw_audio: bool, layout: DisplayLayout) -> Vec<u8> {
    hello_with_refresh(raw_audio, layout, crate::display_refresh::Probe::default())
}

pub(crate) fn video_request(
    previous: Option<u32>,
    output: u32,
    config: VideoConfig,
    recovering: bool,
) -> Result<(Option<[u8; 5]>, Vec<u8>)> {
    let start = config.request(output)?;
    let stop = previous
        .filter(|&previous| previous != output || recovering)
        .map(stop_video);
    Ok((stop, start))
}

pub(crate) fn stop_video(output: u32) -> [u8; 5] {
    let mut command = [4; 5];
    command[1..].copy_from_slice(&output.to_be_bytes());
    command
}

#[cfg(test)]
#[test]
fn recovery_reopens_the_selected_output_without_changing_stream_settings() -> Result<()> {
    let config = VideoConfig {
        mbps: 50,
        fps: 60,
        ..Default::default()
    };
    let output = 0x12_34_56_78;
    let start = config.request(output)?;
    assert_eq!(
        video_request(None, output, config, false)?,
        (None, start.clone())
    );
    assert_eq!(
        video_request(Some(output), output, config, false)?,
        (None, start.clone())
    );
    assert_eq!(
        video_request(Some(output), output, config, true)?,
        (Some([4, 0x12, 0x34, 0x56, 0x78]), start.clone())
    );
    assert_eq!(
        video_request(Some(1), output, config, false)?,
        (Some([4, 0, 0, 0, 1]), start)
    );
    assert!(video_request(Some(output), output, VideoConfig { fps: 0, ..config }, true).is_err());
    Ok(())
}
#[derive(Default)]
pub(crate) struct DisplayHeaderProbe {
    output: Option<u32>,
    samples: u8,
}

impl DisplayHeaderProbe {
    const MAX_SAMPLES: u8 = 8;

    pub(crate) fn observe(&mut self, output: u32, header: &[u8]) -> Option<u8> {
        if self.output != Some(output) {
            self.output = Some(output);
            self.samples = 0;
        }
        if self.samples >= Self::MAX_SAMPLES {
            return None;
        }

        self.samples += 1;
        let mask = video_header_output_matches(header, output);
        if mask != 0 || self.samples == Self::MAX_SAMPLES {
            self.samples = Self::MAX_SAMPLES;
            Some(mask)
        } else {
            None
        }
    }
}

/// Report which aligned header words equal the selected output ID.
/// The match alone does not establish a frame-to-output routing contract.
fn video_header_output_matches(header: &[u8], output: u32) -> u8 {
    if output == 0 {
        return 0;
    }
    header
        .as_chunks::<4>()
        .0
        .iter()
        .take(5)
        .enumerate()
        .fold(0, |mask, (index, word)| {
            mask | (u8::from(u32::from_be_bytes(*word) == output) << index)
        })
}

pub fn encoded(b: &[u8]) -> Result<&[u8]> {
    ensure!(b.len() >= 24, "Short video header");
    let n = be(b, 20) as usize;
    ensure!(n <= b.len() - 24, "Compressed length exceeds message");
    Ok(&b[24..24 + n])
}
#[cfg(test)]
fn nal_types(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < b.len() {
        let n = if b[i..].starts_with(&[0, 0, 0, 1]) {
            4
        } else if b[i..].starts_with(&[0, 0, 1]) {
            3
        } else {
            i += 1;
            continue;
        };
        if i + n < b.len() {
            out.push(b[i + n] & 31)
        }
        i += n + 1;
    }
    out
}
#[derive(Default)]
pub struct Reliable {
    /// First packet of the next message to deliver.
    next: u64,
    /// First missing packet. This can advance before a fragmented message is complete.
    frontier: u64,
    highest: Option<u64>,
    serial: u64,
    packets: BTreeMap<u64, Vec<u8>>,
    receive_buffers: crate::receive_buffers::ReceiveBuffers,
    ack_bitmap: u64,
    loss: ReceiveLoss,
    bandwidth: crate::bandwidth::Bandwidth,
    tx_next: u64,
    outgoing: BTreeMap<u64, Pending>,
    rtt: Option<(Instant, Duration)>,
    buffered: usize,
    input_packets: u64,
    input_retries: u64,
    fec_rx: crate::fec::Receiver,
    fec_tx: crate::fec::Sender,
    repaired: BTreeSet<u64>,
}
/// Cumulative receiver counters appended to Phaze 0.15 timing ACKs.
/// Count each packet once as the contiguous frontier advances. Repair packets
/// are optional parity and do not consume reliable sequence numbers. This
/// receiver marks retransmitted and FEC-recovered packets as loss.
#[derive(Default)]
struct ReceiveLoss {
    processed: u32,
    loss_marked: u32,
    bursts: u32,
    previous_loss_marked: bool,
}
impl ReceiveLoss {
    fn observe(&mut self, loss_marked: bool) {
        self.processed = self.processed.wrapping_add(1);
        if loss_marked {
            self.loss_marked = self.loss_marked.wrapping_add(1);
            if !self.previous_loss_marked {
                self.bursts = self.bursts.wrapping_add(1);
            }
        }
        self.previous_loss_marked = loss_marked;
    }
}

struct Pending {
    bytes: Vec<u8>,
    last_sent: Option<Instant>,
    retries: u8,
    input: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputDelivery {
    pub sent: u64,
    /// Acknowledged by the remote transport, independently of OS injection.
    pub acknowledged: u64,
    pub retransmitted: u64,
    pub oldest_unacknowledged_attempt: Option<Duration>,
}

/// Authenticated session counters. Sent repairs are framed redundancy, never
/// pending reliable commands; recovered counts only validated missing packets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct FecDelivery {
    pub repairs_received: u64,
    pub repairs_sent: u64,
    pub recovered: u64,
    pub ignored: u64,
    pub retained_packet_bytes: usize,
    pub sender_repair_enabled: bool,
}
impl FecDelivery {
    /// Shared presentation consumed by desktop and TV adapters.
    pub fn rows(self) -> [(&'static str, String); 4] {
        [
            (
                "FEC sending",
                if self.sender_repair_enabled {
                    "Active (automatic)"
                } else {
                    "Standby (automatic)"
                }
                .into(),
            ),
            (
                "FEC repair packets received",
                self.repairs_received.to_string(),
            ),
            ("FEC repair packets sent", self.repairs_sent.to_string()),
            ("FEC packets recovered", self.recovered.to_string()),
        ]
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RecoveryCheck {
    Valid,
    Deferred,
    Invalid,
}

const RETRY_INTERVAL: Duration = Duration::from_millis(250);
const MAX_RETRIES: u8 = 20;
impl Reliable {
    pub fn fits(&self, len: usize, limit: usize) -> bool {
        self.outgoing.len() + len.div_ceil(1170) <= limit
    }

    pub fn frame(&mut self, payload: &[u8]) -> Result<Vec<Vec<u8>>> {
        ensure!(payload.len() <= MAX_FRAME, "Outgoing frame too large");
        ensure!(
            self.fits(payload.len(), 64),
            "Outgoing reliable window exceeded"
        );
        let count = payload.len().div_ceil(1170);
        ensure!(
            count > 0 && count <= u16::MAX as usize,
            "Invalid fragment count"
        );
        let input = matches!(payload.first(), Some(8..=11 | 13));
        let start = self.tx_next;
        let mut out = Vec::new();
        for chunk in payload.chunks(1170) {
            let mut b = vec![1, 0];
            // Phaze 0.15 moved the sequence before the fragment count.
            b.extend(self.tx_next.to_le_bytes());
            b.extend((count as u16).to_le_bytes());
            b.extend(((chunk.len() + 14) as u16).to_le_bytes());
            b.extend(chunk);
            self.outgoing.insert(
                self.tx_next,
                Pending {
                    bytes: b.clone(),
                    last_sent: None,
                    retries: 0,
                    input,
                },
            );
            self.tx_next += 1;
            out.push(b)
        }
        if input {
            self.input_packets += count as u64;
        }
        out.extend(self.fec_tx.parity(start, self.tx_next, |seq| {
            self.outgoing.get(&seq).map(|p| p.bytes.as_slice())
        }));
        Ok(out)
    }
    pub fn pending(&self) -> impl Iterator<Item = &[u8]> {
        self.outgoing.values().map(|p| p.bytes.as_slice())
    }
    /// Commit timestamps only after the carrier successfully flushed the batch.
    pub fn transmitted(&mut self, started: Instant) {
        for packet in self.outgoing.values_mut() {
            packet.last_sent.get_or_insert(started);
        }
    }
    pub fn retry_due(
        &mut self,
        now: Instant,
        mut send: impl FnMut(&[u8]) -> Result<()>,
    ) -> Result<()> {
        for packet in self.outgoing.values_mut() {
            if !packet
                .last_sent
                .is_some_and(|sent| now.saturating_duration_since(sent) >= RETRY_INTERVAL)
            {
                continue;
            }
            ensure!(
                packet.retries < MAX_RETRIES,
                "Phaze reliable command acknowledgment timed out"
            );
            let retry = packet.retries + 1;
            packet.bytes[1] = retry;
            send(&packet.bytes)?;
            self.input_retries += u64::from(packet.input);
            packet.retries = retry;
            packet.last_sent = Some(now);
        }
        Ok(())
    }
    pub fn input_delivery(&self, now: Instant) -> InputDelivery {
        let mut outstanding = 0;
        let mut oldest = None;
        for packet in self.outgoing.values().filter(|packet| packet.input) {
            outstanding += 1;
            if let Some(sent) = packet.last_sent {
                oldest = Some(oldest.map_or(sent, |old: Instant| old.min(sent)));
            }
        }
        InputDelivery {
            sent: self.input_packets,
            acknowledged: self.input_packets - outstanding,
            retransmitted: self.input_retries,
            oldest_unacknowledged_attempt: oldest.map(|sent| now.saturating_duration_since(sent)),
        }
    }
    pub fn rtt(&self, now: Instant) -> Option<Duration> {
        self.rtt
            .filter(|(at, _)| now.saturating_duration_since(*at) < Duration::from_secs(10))
            .map(|(_, elapsed)| elapsed)
    }
    /// Call after all synchronous sinks have consumed the borrowed messages.
    pub(crate) fn recycle_received(&mut self, frames: Vec<Vec<u8>>) {
        self.receive_buffers.recycle_batch(frames);
    }
    #[cfg(test)]
    fn receive(&mut self, b: &[u8]) -> Result<Received> {
        self.receive_at(b, Instant::now())
    }
    pub(crate) fn receive_at(&mut self, b: &[u8], now: Instant) -> Result<Received> {
        let repair = if b.first() == Some(&7) {
            self.fec_rx.repair(b, self.next)
        } else {
            None
        };
        let mut result = if b.first() == Some(&7) {
            (Vec::new(), None)
        } else {
            self.receive_plain_at(b, now, false)?
        };
        if !self.fec_rx.has_repairs() {
            return Ok(result);
        }
        let Some(highest) = self.highest else {
            return Ok(result);
        };
        let mut seeds = [0; crate::fec::MAX_RECOVERIES + 1];
        let mut count = 0;
        if matches!(b.first(), Some(1 | 5)) && b.len() >= 14 {
            seeds[0] = u64::from_le_bytes(b[2..10].try_into().unwrap());
            count = 1;
        }
        let mut deferred = if count > 0 {
            self.fec_rx.resume_deferred()
        } else {
            Vec::new()
        };
        let mut recovered = false;
        let mut feedback = result.1.as_deref().and_then(ack_bandwidth);
        for _ in 0..crate::fec::MAX_RECOVERIES {
            let candidate = repair
                .and_then(|key| {
                    self.fec_rx
                        .for_repair(key, self.next, highest, &self.packets)
                })
                .or_else(|| {
                    seeds[..count].iter().find_map(|&seq| {
                        self.fec_rx.for_data(seq, self.next, highest, &self.packets)
                    })
                });
            let candidate = candidate.or_else(|| {
                deferred.iter().find_map(|&key| {
                    self.fec_rx
                        .for_repair(key, self.next, highest, &self.packets)
                })
            });
            let Some(candidate) = candidate else {
                break;
            };
            match self.recovery_check(&candidate.packet, candidate.sequence) {
                RecoveryCheck::Valid => {}
                RecoveryCheck::Invalid => {
                    self.fec_rx.discard(candidate.key);
                    continue;
                }
                RecoveryCheck::Deferred => {
                    self.fec_rx.defer(candidate.key);
                    continue;
                }
            }
            let (mut frames, ack) = self.receive_plain_at(&candidate.packet, now, true)?;
            result.0.append(&mut frames);
            self.receive_buffers.recycle_batch(frames);
            feedback = feedback.or_else(|| ack.as_deref().and_then(ack_bandwidth));
            self.fec_rx.accepted();
            recovered = true;
            deferred.extend(self.fec_rx.resume_deferred());
            seeds[count] = candidate.sequence;
            count += 1;
        }
        if recovered {
            result.1 = self.ack(feedback);
        }
        self.fec_rx.prune(self.next);
        Ok(result)
    }

    // Validate optional repair before changing ACK, loss or application state.
    // Establish the message boundary from known headers; unknown earlier holes
    // defer validation without losing parity instead of guessing a group.
    fn recovery_check(&self, bytes: &[u8], sequence: u64) -> RecoveryCheck {
        if bytes.len() < 14 || sequence < self.next {
            return RecoveryCheck::Invalid;
        }
        if self.buffered + bytes.len() > MAX_FRAME {
            return RecoveryCheck::Deferred;
        }
        let mut start = self.next;
        while start <= sequence {
            let first = if start == sequence {
                bytes
            } else {
                let Some(first) = self.packets.get(&start) else {
                    return RecoveryCheck::Deferred;
                };
                first.as_slice()
            };
            let count = if first[0] == 5 {
                1
            } else {
                u64::from(u16::from_le_bytes(first[10..12].try_into().unwrap()))
            };
            if count == 0 || count > 16384 {
                return RecoveryCheck::Invalid;
            }
            let end = start.saturating_add(count);
            if sequence < end {
                if u64::from(u16::from_le_bytes(bytes[10..12].try_into().unwrap())) != count {
                    return RecoveryCheck::Invalid;
                }
                return if self.packets.range(start..end).all(|(_, part)| {
                    part[0] == 1
                        && u64::from(u16::from_le_bytes(part[10..12].try_into().unwrap())) == count
                }) {
                    RecoveryCheck::Valid
                } else {
                    RecoveryCheck::Invalid
                };
            }
            start = end;
        }
        RecoveryCheck::Invalid
    }

    pub fn fec_delivery(&self) -> FecDelivery {
        let rx = self.fec_rx.stats();
        FecDelivery {
            repairs_received: rx.repairs,
            repairs_sent: self.fec_tx.repairs,
            recovered: rx.recovered,
            ignored: rx.ignored,
            retained_packet_bytes: rx.retained_bytes + self.fec_tx.retained_bytes(),
            sender_repair_enabled: self.fec_tx.enabled(),
        }
    }

    fn retain_received(&mut self, seq: u64, part: Vec<u8>) {
        if let Some(old) = self.fec_rx.remember(seq, part) {
            self.receive_buffers.recycle_fragment(old);
        }
    }

    fn receive_plain_at(&mut self, b: &[u8], now: Instant, repaired: bool) -> Result<Received> {
        if b.is_empty() {
            bail!("Empty reliable packet")
        }
        if b[0] == 2 {
            ensure!(b.len() >= 18, "Invalid individual acknowledgment length");
            let seq = u64::from_le_bytes(b[2..10].try_into().unwrap());
            let frontier = u64::from_le_bytes(b[10..18].try_into().unwrap());
            ensure!(
                seq < self.tx_next && frontier <= self.tx_next,
                "Acknowledgment outside sent window"
            );
            // A late duplicate or retransmission ACK covers one packet and
            // the contiguous receive frontier. A replaced transmission is
            // never used for an RTT sample.
            if let Some(packet) = self.outgoing.get(&seq) {
                if let Some(elapsed) = packet
                    .last_sent
                    .filter(|_| b[1] == 0 && packet.retries == 0)
                    .and_then(|sent| now.checked_duration_since(sent))
                {
                    self.rtt = Some((now, elapsed));
                }
                self.outgoing.retain(|&id, packet| {
                    let keep = id != seq && id >= frontier;
                    if !keep {
                        self.fec_tx.remember(id, std::mem::take(&mut packet.bytes));
                    }
                    keep
                });
            }
            return Ok((Vec::new(), None));
        }
        if matches!(b[0], 3 | 4) {
            ensure!(
                b.len() == if b[0] == 3 { 34 } else { 62 },
                "Invalid acknowledgment length"
            );
            let frontier = u64::from_le_bytes(b[10..18].try_into().unwrap());
            let anchor = u64::from_le_bytes(b[18..26].try_into().unwrap());
            let bitmap = u64::from_le_bytes(b[26..34].try_into().unwrap());
            ensure!(
                frontier <= self.tx_next && (self.tx_next == 0 || anchor < self.tx_next),
                "Acknowledgment outside sent window"
            );
            let mut latest_sent = None;
            self.outgoing.retain(|seq, packet| {
                let acknowledged = *seq < frontier
                    || anchor
                        .checked_sub(*seq)
                        .is_some_and(|d| d < 64 && bitmap & (1 << d) != 0);
                // Karn's rule: an ACK cannot identify which transmission it acknowledges.
                if acknowledged && packet.retries == 0 {
                    latest_sent = latest_sent.max(packet.last_sent);
                }
                if acknowledged {
                    self.fec_tx
                        .remember(*seq, std::mem::take(&mut packet.bytes));
                }
                !acknowledged
            });
            if b[0] == 4 {
                let serial = u64::from_le_bytes(b[2..10].try_into().unwrap());
                let counts = std::array::from_fn(|i| {
                    u32::from_le_bytes(b[50 + i * 4..54 + i * 4].try_into().unwrap())
                });
                self.fec_tx.feedback(serial, counts, now);
            }
            // One sample per ACK, from its newest newly acknowledged packet.
            // Duplicate ACKs and packets never flushed provide no measurement.
            if let Some(elapsed) = latest_sent.and_then(|sent| now.checked_duration_since(sent)) {
                self.rtt = Some((now, elapsed));
            }
            return Ok((Vec::new(), None));
        }
        if b[0] == 6 {
            let ack = if let Some(highest) = self.highest {
                self.bandwidth.probe(b, highest, now);
                self.bandwidth
                    .take_feedback()
                    .and_then(|sample| self.ack(Some(sample)))
            } else {
                None
            };
            return Ok((Vec::new(), ack));
        }
        if !matches!(b[0], 1 | 5) {
            // Unknown optional packet types do not consume reliable sequences.
            return Ok((Vec::new(), None));
        }
        ensure!(b.len() >= 14, "Truncated fragment");
        let count = u16::from_le_bytes(b[10..12].try_into().unwrap()) as usize;
        let seq = u64::from_le_bytes(b[2..10].try_into().unwrap());
        let len = u16::from_le_bytes(b[12..14].try_into().unwrap()) as usize;
        ensure!(
            len >= 14 && len <= b.len() && count > 0,
            "Invalid fragment bounds"
        );
        ensure!(
            seq < self.next.saturating_add(16384),
            "Sequence outside bounded receive window"
        );
        let anchor = self.highest.unwrap_or(seq);
        if seq > anchor {
            self.ack_bitmap = self
                .ack_bitmap
                .checked_shl((seq - anchor).min(64) as u32)
                .unwrap_or(0)
                | 1;
            self.highest = Some(seq);
        } else {
            self.highest = Some(anchor);
            if anchor - seq < 64 {
                self.ack_bitmap |= 1 << (anchor - seq);
            }
        }
        let duplicate = seq < self.next || self.packets.contains_key(&seq);
        if !duplicate {
            ensure!(self.buffered + len <= MAX_FRAME, "Reassembly memory limit");
            self.buffered += len;
            let fragment = self.receive_buffers.fragment(&b[..len]);
            self.packets.insert(seq, fragment);
            if repaired {
                self.repaired.insert(seq);
            }
            if b[1] == 0 && !repaired {
                self.bandwidth.ordinary(seq, b.len(), now);
            }
        }
        if seq == self.frontier {
            while let Some(packet) = self.packets.get(&self.frontier) {
                self.loss
                    .observe((packet[1] != 0) | self.repaired.remove(&self.frontier));
                self.frontier += 1;
            }
        }
        let mut frames = self.receive_buffers.take_batch();
        while let Some(first) = self.packets.get(&self.next) {
            let count = u16::from_le_bytes(first[10..12].try_into().unwrap()) as u64;
            if first[0] == 5 {
                let part = self.packets.remove(&self.next).unwrap();
                self.buffered -= part.len();
                self.retain_received(self.next, part);
                self.next += 1;
                continue;
            }
            if self.frontier - self.next < count {
                break;
            }
            let payload_bytes = self
                .packets
                .range(self.next..)
                .take(count as usize)
                .map(|(_, part)| part.len() - 14)
                .sum();
            let mut frame = self.receive_buffers.message(payload_bytes);
            for i in 0..count {
                let part = self.packets.remove(&(self.next + i)).unwrap();
                self.buffered -= part.len();
                ensure!(
                    part[0] == 1
                        && u16::from_le_bytes(part[10..12].try_into().unwrap()) as u64 == count,
                    "Inconsistent fragment group"
                );
                frame.extend(&part[14..]);
                self.retain_received(self.next + i, part);
            }
            self.bandwidth.complete_message(self.next, count);
            self.next += count;
            frames.push(frame);
        }
        let feedback = self.bandwidth.take_feedback();
        if feedback.is_none() && (duplicate || b[1] != 0) {
            let mut ack = Vec::with_capacity(18);
            ack.extend([2, b[1]]);
            ack.extend(seq.to_le_bytes());
            ack.extend(self.frontier.to_le_bytes());
            return Ok((frames, Some(ack)));
        }
        Ok((frames, self.ack(feedback)))
    }

    fn ack(&mut self, feedback: Option<(f64, f64)>) -> Option<Vec<u8>> {
        let anchor = self.highest?;
        let mut ack = vec![if feedback.is_some() { 4 } else { 3 }, 0];
        ack.extend(self.serial.to_le_bytes());
        self.serial += 1;
        ack.extend(self.frontier.to_le_bytes());
        ack.extend(anchor.to_le_bytes());
        ack.extend(self.ack_bitmap.to_le_bytes());
        if let Some((low, high)) = feedback {
            ack.extend(low.to_le_bytes());
            ack.extend(high.to_le_bytes());
            ack.extend(self.loss.processed.to_le_bytes());
            ack.extend(self.loss.loss_marked.to_le_bytes());
            ack.extend(self.loss.bursts.to_le_bytes());
        }
        Some(ack)
    }
}
#[cfg(test)]
#[test]
fn client_display_hello_uses_observed_options_and_one_descriptor() {
    let display = DisplayLayout {
        enabled: true,
        ..DisplayLayout::default()
    };
    let hello_with_display = hello(false, display);
    assert_eq!(hello_with_display[0], 18);
    assert_eq!(be(&hello_with_display, 1), 0x100);
    assert_eq!(be(&hello(true, display), 1), 0x101);
    assert_eq!(be(&hello_with_display, 5), 1);
    assert_eq!(be(&hello_with_display, 9), 0x4556_5031);
    let name_end = 17 + be(&hello_with_display, 13) as usize;
    assert_eq!(&hello_with_display[17..name_end], b"EvoParseq Display");
    let tail = &hello_with_display[name_end..];
    assert_eq!(tail.len(), 54);
    let words = [
        0, 0, 1920, 1200, 0, 1920, 1200, 60, 1, 0, 0, 600_000, 600_000,
    ];
    for (index, word) in words.into_iter().enumerate() {
        assert_eq!(be(tail, index * 4), word);
    }
    assert_eq!(&tail[52..], &[1, 1]);

    let hd = DisplayLayout {
        resolution: crate::display_layout::Resolution::Hd,
        ..display
    };
    let hd_hello = hello(false, hd);
    assert_eq!(be(&hd_hello, name_end + 8), 1280);
    assert_eq!(be(&hd_hello, name_end + 12), 720);
    assert_eq!(be(&hd_hello, name_end + 20), 1280);
    assert_eq!(be(&hd_hello, name_end + 24), 720);
    assert_eq!(
        hello(
            false,
            DisplayLayout {
                enabled: false,
                ..hd
            }
        ),
        hello(false, DisplayLayout::default())
    );
}

#[cfg(test)]
#[test]
fn display_layout_serializes_four_distinct_outputs() -> Result<()> {
    use crate::display_layout::{DisplayCount, Resolution};

    let mut layout = DisplayLayout {
        enabled: true,
        count: DisplayCount::Four,
        ..DisplayLayout::default()
    };
    layout.set_resolution(1, Resolution::Hd);
    layout.set_resolution(2, Resolution::Qhd);
    layout.set_resolution(3, Resolution::FullHd);
    let hello_bytes = hello(false, layout);
    assert_eq!(be(&hello_bytes, 5), 4);
    // The descriptors have the same format as a host output list.
    let mut list = Vec::new();
    list.extend((hello_bytes.len() as u32 + 3).to_be_bytes());
    list.extend(&hello_bytes[5..9]);
    list.extend(0u32.to_be_bytes());
    list.extend(&hello_bytes[9..]);
    let outputs = outputs(&list)?;
    assert_eq!(outputs.len(), 4);
    for (index, (output, (width, height))) in outputs
        .iter()
        .zip([(1920, 1200), (1280, 720), (2560, 1440), (1920, 1080)])
        .enumerate()
    {
        assert_eq!(output.id, 0x4556_5031 + index as u32);
        assert_eq!((output.width, output.height), (width, height));
        assert_eq!(output.primary, index == 0);
        assert!(output.active);
    }
    let name_len = be(&hello_bytes, 13) as usize;
    let entry_len = 8 + name_len + 54;
    for (index, left) in [0, 1920, 3200, 5760].into_iter().enumerate() {
        assert_eq!(be(&hello_bytes, 17 + name_len + entry_len * index), left);
    }
    assert_eq!(be(&hello(false, layout.single_display()), 5), 1);
    Ok(())
}

#[cfg(test)]
#[test]
fn video_header_diagnostics_report_word_matches_without_assuming_a_field() {
    let output = 0x1a2b_3c4du32;
    let header: Vec<u8> = [output, 0, output, 0, 0, output]
        .into_iter()
        .flat_map(u32::to_be_bytes)
        .collect();
    assert_eq!(video_header_output_matches(&header, output), 0b00101);
    assert_eq!(video_header_output_matches(&header, 0), 0);
    assert_eq!(video_header_output_matches(&header, 7), 0);
}

#[cfg(test)]
#[test]
fn display_header_probe_is_bounded_and_resets_when_switching_outputs() {
    let mut probe = DisplayHeaderProbe::default();
    let header = [0x1234_5678u32.to_be_bytes(), 42u32.to_be_bytes()].concat();
    for _ in 1..DisplayHeaderProbe::MAX_SAMPLES {
        assert_eq!(probe.observe(7, &header), None);
    }
    assert_eq!(probe.observe(7, &header), Some(0));
    assert_eq!(probe.observe(7, &header), None);
    assert_eq!(probe.observe(42, &header), Some(2));
    assert_eq!(probe.observe(42, &header), None);
    assert_eq!(probe.observe(0x1234_5678, &header), Some(1));
}

#[cfg(test)]
#[test]
fn wire_contracts() -> Result<()> {
    let data: Vec<u8> = (0..3000).map(|i| (i % 251) as u8).collect();
    let mut a = Reliable::default();
    let p = a.frame(&data)?;
    let mut b = Reliable::default();
    ensure!(b.receive(&p[2])?.0.is_empty(), "Reorder test");
    ensure!(b.receive(&p[0])?.0.is_empty(), "Gap test");
    ensure!(b.receive(&p[0])?.0.is_empty(), "Duplicate test");
    ensure!(b.receive(&p[1])?.0 == vec![data], "Reassembly test");
    ensure!(b.receive(&[1]).is_err(), "Truncation test");
    ensure!(
        hello(true, DisplayLayout::default()) == vec![18, 0, 0, 0, 1, 0, 0, 0, 0],
        "Hello/raw audio test"
    );
    ensure!(
        hello(false, DisplayLayout::default()) == vec![18, 0, 0, 0, 0, 0, 0, 0, 0],
        "Hello/AAC test"
    );
    ensure!(
        VideoConfig::default().request(7)?.len() == 25,
        "Request test"
    );
    ensure!(outputs(&[0; 12]).is_err(), "Output bounds test");
    ensure!(encoded(&[0; 23]).is_err(), "Video bounds test");
    ensure!(
        nal_types(&[0, 0, 0, 1, 0x67, 9, 0, 0, 1, 0x68]) == vec![7, 8],
        "NAL test"
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn recycled_receive_storage_preserves_reordering_duplicates_and_exact_acks() -> Result<()> {
    let mut sender = Reliable::default();
    let mut reused = Reliable::default();
    let mut cold = Reliable::default();
    let at = Instant::now();
    for (cycle, size) in [3000, 3, 5000, 20, 3000, 1, 5000].into_iter().enumerate() {
        let body = vec![cycle as u8; size];
        let packets = sender.frame(&body)?;
        sender.transmitted(at);
        let mut delivered = Vec::new();
        // A duplicate arrives before the hole is filled, then all fragments
        // arrive backwards. Compare every ACK against a receiver which never
        // gets its delivered storage back, at the same receive timestamp.
        for packet in std::iter::once(packets.last().unwrap()).chain(packets.iter().rev()) {
            let (frames, ack) = reused.receive_at(packet, at)?;
            let (reference, reference_ack) = cold.receive_at(packet, at)?;
            assert_eq!(frames, reference);
            assert_eq!(ack, reference_ack);
            delivered.extend(frames.iter().cloned());
            reused.recycle_received(frames);
            if let Some(ack) = ack {
                sender.receive_at(&ack, at)?;
            }
        }
        assert_eq!(delivered, [body]);
        assert_eq!(sender.pending().count(), 0);
        assert_eq!(reused.buffered, 0);
        assert!(reused.packets.is_empty());
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn fragmented_messages_reuse_payload_capacity_after_warmup() -> Result<()> {
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let at = Instant::now();
    let body = vec![17; 5000];
    let mut warmed = None;
    for cycle in 0..crate::fec::HISTORY + 50 {
        let mut messages = 0;
        for packet in sender.frame(&body)?.iter().rev() {
            let (frames, ack) = receiver.receive_at(packet, at)?;
            for frame in &frames {
                assert_eq!(frame, &body);
                messages += 1;
            }
            receiver.recycle_received(frames);
            sender.receive_at(&ack.unwrap(), at)?;
        }
        assert_eq!(messages, 1);
        let growths = receiver.receive_buffers.growths();
        if cycle >= crate::fec::HISTORY {
            assert_eq!(growths, *warmed.get_or_insert(growths));
        }
    }
    // Keep the original unequal fragment sizes. In addition to the retained
    // ring and five in-flight buffers, its short-tail buffers grow at most once
    // when reused for a full fragment after a ring rotation.
    assert_eq!(
        warmed,
        Some((crate::fec::HISTORY + 5 + crate::fec::HISTORY.div_ceil(5), 1))
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn held_frames_stay_owned_and_padding_storage_can_be_reused() -> Result<()> {
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let first = sender.frame(b"held message")?.remove(0);
    let (held, _) = receiver.receive(&first)?;
    let mut padding = sender.frame(b"padding")?.remove(0);
    padding[0] = 5;
    let (frames, _) = receiver.receive(&padding)?;
    assert!(frames.is_empty());
    receiver.recycle_received(frames);
    let second = sender.frame(b"next")?.remove(0);
    let (frames, _) = receiver.receive(&second)?;
    assert_eq!(held, [b"held message".to_vec()]);
    assert_eq!(frames, [b"next".to_vec()]);
    assert_eq!(receiver.buffered, 0);
    receiver.recycle_received(held);
    receiver.recycle_received(frames);
    Ok(())
}

#[cfg(test)]
#[test]
fn malformed_fragments_cannot_reserve_messages_from_untrusted_counts() -> Result<()> {
    let mut receiver = Reliable::default();
    assert!(receiver.receive(&[1; 13]).is_err());
    let mut packet = vec![1; u16::MAX as usize];
    packet[1] = 0;
    packet[10..12].copy_from_slice(&u16::MAX.to_le_bytes());
    packet[2..10].copy_from_slice(&16384u64.to_le_bytes());
    packet[12..14].copy_from_slice(&u16::MAX.to_le_bytes());
    assert!(receiver.receive(&packet).is_err());
    assert_eq!(receiver.receive_buffers.growths(), (0, 0));
    let count = MAX_FRAME / packet.len();
    for seq in 0..count {
        packet[2..10].copy_from_slice(&(seq as u64).to_le_bytes());
        let (frames, _) = receiver.receive(&packet)?;
        assert!(frames.is_empty());
        receiver.recycle_received(frames);
    }
    packet[2..10].copy_from_slice(&(count as u64).to_le_bytes());
    assert!(receiver.receive(&packet).is_err());
    assert_eq!(receiver.buffered, count * packet.len());
    assert_eq!(receiver.receive_buffers.growths(), (count, 0));
    Ok(())
}

#[cfg(test)]
#[test]
fn inconsistent_fragment_groups_remain_rejected_with_recycled_storage() -> Result<()> {
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let mut packets = sender.frame(&vec![4; 2000])?;
    packets[1][10..12].copy_from_slice(&1u16.to_le_bytes());
    let (frames, _) = receiver.receive(&packets[1])?;
    receiver.recycle_received(frames);
    assert!(receiver.receive(&packets[0]).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn receive_frontier_releases_buffered_frames_and_keeps_ack_window() -> Result<()> {
    let mut sender = Reliable::default();
    let first = sender.frame(&vec![42; 3_000])?;
    let later = sender.frame(b"later")?;
    let mut receiver = Reliable::default();
    let (frames, ack) = receiver.receive(&first[0])?;
    assert!(frames.is_empty());
    assert_eq!(&ack.unwrap()[10..18], &1u64.to_le_bytes());
    for packet in [&later[0], &first[2]] {
        let (frames, ack) = receiver.receive(packet)?;
        assert!(frames.is_empty());
        assert_eq!(&ack.unwrap()[10..18], &1u64.to_le_bytes());
    }
    let (frames, ack) = receiver.receive(&first[1])?;
    assert_eq!(frames, [vec![42; 3_000], b"later".to_vec()]);
    assert_eq!(
        &ack.unwrap()[10..],
        &[4u64, 3, 15].map(u64::to_le_bytes).concat()
    );
    let mut far = later[0].clone();
    far[2..10].copy_from_slice(&67u64.to_le_bytes());
    let (_, ack) = receiver.receive(&far)?;
    assert_eq!(
        &ack.unwrap()[10..],
        &[4u64, 67, 1].map(u64::to_le_bytes).concat()
    );
    let (_, ack) = receiver.receive(&first[0])?;
    let ack = ack.unwrap();
    assert_eq!(&ack[..2], &[2, 0]);
    assert_eq!(&ack[2..], &[0u64, 4].map(u64::to_le_bytes).concat());
    far[2..10].copy_from_slice(&68u64.to_le_bytes());
    let (_, ack) = receiver.receive(&far)?;
    assert_eq!(
        &ack.unwrap()[10..],
        &[4u64, 68, 3].map(u64::to_le_bytes).concat()
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn a_measured_train_extends_ack_without_advancing_sequence_for_probes() -> Result<()> {
    let start = Instant::now();
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let packets = sender.frame(&vec![9; 1170 * 5])?;
    for (index, packet) in packets.iter().enumerate() {
        let (_, ack) =
            receiver.receive_at(packet, start + Duration::from_micros(index as u64 * 200))?;
        assert_eq!(ack.unwrap()[0], 3);
    }
    let mut probe = vec![0; packets[0].len()];
    probe[..5].copy_from_slice(&[6, 1, 7, 5, 0]);
    probe[5..13].copy_from_slice(&4u64.to_le_bytes());
    for i in 1..=7 {
        probe[1] = i;
        let (frames, ack) = receiver.receive_at(
            &probe,
            start + Duration::from_micros((4 + u64::from(i)) * 200),
        )?;
        assert!(frames.is_empty());
        if i == 7 {
            let ack = ack.unwrap();
            assert_eq!(ack.len(), 62);
            assert_eq!(ack[0], 4);
            assert_eq!(&ack[10..18], &5u64.to_le_bytes());
            let (lower_rate, upper_rate) = ack_bandwidth(&ack).unwrap();
            for estimate in [lower_rate, upper_rate] {
                assert!((estimate - 5_920_000.0).abs() < 0.01);
            }
            sender.receive(&ack)?;
            assert!(sender.pending().next().is_none());
        } else {
            assert!(ack.is_none());
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn retries_follow_each_command_during_continuous_input() -> Result<()> {
    let start = Instant::now();
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let mut previous = sender.frame(b"first motion")?.remove(0);
    sender.transmitted(start);
    for step in 1..=u32::from(MAX_RETRIES) + 1 {
        let at = start + RETRY_INTERVAL * step;
        let next = sender.frame(b"next motion")?.remove(0);
        sender.transmitted(at);
        let mut resent = Vec::new();
        sender.retry_due(at, |packet| {
            resent.push(packet.to_vec());
            Ok(())
        })?;
        previous[1] = 1;
        assert_eq!(resent, [previous.clone()]);
        let (_, ack) = receiver.receive(&resent[0])?;
        assert_eq!(ack.as_ref().unwrap()[..2], [2, 1]);
        sender.receive_at(&ack.unwrap(), at)?;
        assert_eq!(sender.pending().count(), 1);
        previous = next;
    }

    let mut at = start + RETRY_INTERVAL * (u32::from(MAX_RETRIES) + 1);
    for _ in 0..MAX_RETRIES {
        at += RETRY_INTERVAL;
        sender.retry_due(at, |_| Ok(()))?;
    }
    assert!(sender.retry_due(at + RETRY_INTERVAL, |_| Ok(())).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn individual_acknowledges_a_retry_without_covering_a_gap() -> Result<()> {
    let at = Instant::now();
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let first = sender.frame(b"first")?.remove(0);
    let mut second = sender.frame(b"second")?.remove(0);
    sender.transmitted(at);
    second[1] = 2;
    let (frames, ack) = receiver.receive_at(&second, at)?;
    assert!(frames.is_empty());
    let ack = ack.unwrap();
    assert_eq!(ack, [2, 2, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
    assert!(sender.receive_at(&ack[..17], at).is_err());
    sender.receive_at(&ack, at)?;
    assert_eq!(sender.pending().collect::<Vec<_>>(), [first.as_slice()]);
    assert_eq!(sender.rtt(at), None);
    let (frames, ack) = receiver.receive_at(&first, at)?;
    assert_eq!(frames, [b"first".to_vec(), b"second".to_vec()]);
    sender.receive_at(&ack.unwrap(), at)?;
    assert_eq!(sender.pending().count(), 0);
    Ok(())
}

#[cfg(test)]
#[test]
fn ack_rtt_handles_selective_cumulative_duplicate_and_expired_samples() -> Result<()> {
    let start = Instant::now();
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let first = sender.frame(b"first")?;
    sender.transmitted(start);
    let second = sender.frame(b"second")?;
    sender.transmitted(start + Duration::from_millis(10));
    assert_eq!(sender.rtt(start), None);
    let (_, ack) = receiver.receive(&second[0])?;
    let ack = ack.unwrap();
    sender.receive_at(&ack, start + Duration::from_millis(40))?;
    assert_eq!(
        sender.rtt(start + Duration::from_millis(40)),
        Some(Duration::from_millis(30))
    );
    assert_eq!(sender.pending().count(), 1);
    // A duplicate must neither change the sample nor refresh its expiry.
    sender.receive_at(&ack, start + Duration::from_millis(50))?;
    assert_eq!(
        sender.rtt(start + Duration::from_millis(50)),
        Some(Duration::from_millis(30))
    );
    let (_, ack) = receiver.receive(&first[0])?;
    let mut extended = ack.unwrap();
    extended[0] = 4;
    extended.extend([0; 28]); // Unmapped feedback fields are not RTT measurements.
    sender.receive_at(&extended, start + Duration::from_millis(70))?;
    assert_eq!(
        sender.rtt(start + Duration::from_millis(70)),
        Some(Duration::from_millis(70))
    );
    assert_eq!(sender.pending().count(), 0);
    sender.receive_at(&extended, start + Duration::from_secs(9))?;
    assert_eq!(sender.rtt(start + Duration::from_millis(10070)), None);
    Ok(())
}

#[cfg(test)]
#[test]
fn ack_rtt_ignores_retries_unsent_packets_and_invalid_feedback() -> Result<()> {
    let start = Instant::now();
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let packets = sender.frame(b"retry")?;
    sender.transmitted(start);
    sender.retry_due(start + Duration::from_millis(250), |_| Ok(()))?;
    let (_, ack) = receiver.receive(&packets[0])?;
    sender.receive_at(&ack.unwrap(), start + Duration::from_millis(300))?;
    assert_eq!(sender.rtt(start + Duration::from_millis(300)), None);
    let packets = sender.frame(b"not flushed")?;
    let (_, ack) = receiver.receive(&packets[0])?;
    sender.receive_at(&ack.unwrap(), start)?;
    assert_eq!(sender.rtt(start), None);
    let packets = sender.frame(b"fresh")?;
    sender.transmitted(start);
    let (_, ack) = receiver.receive(&packets[0])?;
    let ack = ack.unwrap();
    assert!(sender.receive_at(&ack[..33], start).is_err());
    let mut invalid = ack.clone();
    invalid[10..18].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(sender.receive_at(&invalid, start).is_err());
    assert_eq!(sender.pending().count(), 1);
    assert_eq!(sender.rtt(start), None);
    sender.receive_at(&ack, start + Duration::from_millis(15))?;
    assert_eq!(
        sender.rtt(start + Duration::from_millis(15)),
        Some(Duration::from_millis(15))
    );
    Ok(())
}

#[cfg(test)]
#[test]
fn ack_rtt_uses_newest_packet_in_a_cumulative_batch() -> Result<()> {
    let start = Instant::now();
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let first = sender.frame(b"first")?;
    sender.transmitted(start);
    let second = sender.frame(b"second")?;
    sender.transmitted(start + Duration::from_millis(20));
    receiver.receive(&first[0])?;
    let (_, ack) = receiver.receive(&second[0])?;
    sender.receive_at(&ack.unwrap(), start + Duration::from_millis(35))?;
    assert_eq!(
        sender.rtt(start + Duration::from_millis(35)),
        Some(Duration::from_millis(15))
    );
    assert_eq!(sender.pending().count(), 0);
    Ok(())
}

#[cfg(test)]
#[test]
fn outgoing_acknowledgments_and_bounded_retry_state() -> Result<()> {
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let packets = sender.frame(&vec![42; 2000])?;
    assert_eq!(sender.pending().count(), 2);
    let (_, ack) = receiver.receive(&packets[1])?;
    sender.receive(&ack.unwrap())?;
    assert_eq!(sender.pending().count(), 1);
    let (frames, ack) = receiver.receive(&packets[0])?;
    assert_eq!(frames, vec![vec![42; 2000]]);
    sender.receive(&ack.unwrap())?;
    assert_eq!(sender.pending().count(), 0);
    assert_eq!(receiver.buffered, 0);
    assert!(sender.receive(&[3]).is_err());
    let mut bad = vec![3; 34];
    bad[10..18].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(sender.receive(&bad).is_err());
    Ok(())
}

#[cfg(test)]
#[test]
fn input_delivery_distinguishes_acknowledged_and_retransmitted_packets() -> Result<()> {
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let start = Instant::now();
    let control = sender.frame(&[18])?;
    sender.frame(&[8])?;
    sender.transmitted(start);
    let (_, ack) = receiver.receive(&control[0])?;
    sender.receive_at(&ack.unwrap(), start)?;
    assert_eq!(sender.input_delivery(start).sent, 1);
    assert_eq!(sender.input_delivery(start).acknowledged, 0);

    let retry = start + RETRY_INTERVAL;
    sender.retry_due(retry, |packet| {
        let (_, ack) = receiver.receive_at(packet, retry)?;
        assert!(ack.is_some());
        Ok(())
    })?;
    let delivery = sender.input_delivery(retry);
    assert_eq!(delivery.retransmitted, 1);
    assert_eq!(delivery.oldest_unacknowledged_attempt, Some(Duration::ZERO));
    let (_, ack) = receiver.receive_at(sender.pending().next().unwrap(), retry)?;
    sender.receive_at(&ack.unwrap(), retry)?;
    let delivery = sender.input_delivery(retry);
    assert_eq!(delivery.acknowledged, 1);
    assert_eq!(delivery.oldest_unacknowledged_attempt, None);
    Ok(())
}

#[cfg(test)]
#[test]
fn protected_heartbeat_is_not_reliable_or_application_data() {
    assert_eq!(HEARTBEAT, [0xcd, 3]);
    assert!(matches!(envelope(&HEARTBEAT), Some(Envelope::Heartbeat)));
    assert!(matches!(
        envelope(&[0xcd, 1]),
        Some(Envelope::Close(crate::PeerClose::Unspecified))
    ));
    match envelope(&[0xcd, 2, 1, 9]) {
        Some(Envelope::Reliable(payload)) => assert_eq!(payload, [1, 9]),
        _ => panic!("Reliable envelope was not recognized"),
    }
    for bytes in [&[][..], &[0xcd][..], &[0, 3][..], &[0xcd, 4][..]] {
        assert!(envelope(bytes).is_none());
    }
}

#[cfg(test)]
#[test]
fn raw_audio_checks_encoding_sample_count_and_stereo_alignment() {
    let mut audio = crate::audio::Audio::default();
    let mut packet = vec![0, 0, 0, 0, 2, 0, 128, 255, 127, 1, 0, 255, 255];
    assert_eq!(audio.decode(&packet).unwrap().1, &[-32768, 32767, 1, -1]);
    packet[0] = 1;
    assert!(audio.decode(&packet).is_err());
    packet[0] = 0;
    packet.pop();
    assert!(audio.decode(&packet).is_err());
    assert!(audio.decode(&[0, 255, 255, 255, 255]).is_err());
    assert!(audio.decode(&[]).is_err());
}

#[cfg(test)]
#[test]
fn timing_feedback_also_acknowledges_outgoing_input() -> Result<()> {
    let mut sender = Reliable::default();
    let mut receiver = Reliable::default();
    let packet = sender.frame(&crate::Input::Release.encode(0))?.remove(0);
    let (_, ack) = receiver.receive(&packet)?;
    let mut timing = ack.unwrap();
    timing[0] = 4;
    timing.extend([0; 28]);
    sender.receive(&timing)?;
    assert_eq!(sender.pending().count(), 0);
    timing.pop();
    assert!(sender.receive(&timing).is_err());
    Ok(())
}

#[cfg(test)]
mod stream_tests {
    use super::*;
    #[test]
    fn stream_options_have_bounded_independent_wire_encoding() -> Result<()> {
        let config = VideoConfig {
            hevc: true,
            chroma_444: true,
            mbps: 50,
            fps: 144,
        };
        let packet = config.request(7)?;
        let mut expected = vec![3];
        for word in [7u32, 3, 50, 144, 4096, 4096] {
            expected.extend(word.to_be_bytes());
        }
        assert_eq!(packet, expected);
        assert!(VideoConfig { fps: 0, ..config }.validate().is_err());
        assert!(VideoConfig {
            mbps: 101,
            ..config
        }
        .validate()
        .is_err());
        assert!(VideoConfig {
            hevc: false,
            ..config
        }
        .validate()
        .is_err());
        assert!(VideoConfig {
            hevc: false,
            chroma_444: false,
            ..config
        }
        .validate()
        .is_ok());
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn refresh_probe_changes_only_two_hz_words_and_keeps_physical_size_separate() -> Result<()> {
    use crate::{
        display_layout::DisplayCount,
        display_refresh::{Fields, Probe},
    };
    let layout = DisplayLayout {
        enabled: true,
        count: DisplayCount::Two,
        ..Default::default()
    };
    let probe = Probe::parse(layout, Some(std::ffi::OsStr::new("60,120")))?;
    let baseline = hello(false, layout);
    let request = hello_with_refresh(false, layout, probe);
    assert_eq!(baseline.len(), request.len());
    let name_len = be(&request, 13) as usize;
    let stride = 8 + name_len + 54;
    let second_tail = 17 + name_len + stride;
    let second_refresh = second_tail + 44;
    for (index, (&old, &new)) in baseline.iter().zip(&request).enumerate() {
        if !(second_refresh..second_refresh + 8).contains(&index) {
            assert_eq!(old, new, "unrelated hello byte {index}");
        }
    }
    assert_eq!(be(&request, second_refresh), 1_200_000);
    assert_eq!(be(&request, second_refresh + 4), 1_200_000);
    assert_eq!(be(&request, second_tail + 28), 60);
    assert_eq!(be(&request, second_tail + 32), 1);
    let mut reply = Vec::new();
    reply.extend((request.len() as u32 + 3).to_be_bytes());
    reply.extend(&request[5..9]);
    reply.extend(0u32.to_be_bytes());
    reply.extend(&request[9..]);
    let second_entry = 12 + stride;
    reply[second_entry..second_entry + 4].copy_from_slice(&17u32.to_be_bytes());
    let tail = second_entry + 8 + name_len;
    // Independent, synthetic native-layout fixture: physical size, data/vendor,
    // and the two refresh values are deliberately distinguishable.
    for (offset, value) in [
        (28, 600u32),
        (32, 340),
        (36, 770_000),
        (40, 880_000),
        (44, 240_000),
        (48, 1_200_000),
    ] {
        reply[tail + offset..tail + offset + 4].copy_from_slice(&value.to_be_bytes());
    }
    let parsed = outputs(&reply)?;
    assert_eq!(
        parsed[0].refresh_fields,
        Fields {
            refresh_scaled: 600_000,
            native_refresh_scaled: 600_000
        }
    );
    assert_eq!(parsed[1].id, 17);
    assert_eq!(parsed[1].physical_size, [600, 340]);
    assert_eq!(parsed[1].refresh_fields.refresh_hz(), Some(24.));
    assert_eq!(parsed[1].refresh_fields.native_refresh_hz(), Some(120.));
    reply[tail + 48..tail + 52].fill(0);
    let unknown = outputs(&reply)?;
    assert_eq!(unknown[1].refresh_fields.refresh_hz(), Some(24.));
    assert_eq!(unknown[1].refresh_fields.native_refresh_hz(), None);
    reply[tail + 44..tail + 48].fill(0);
    reply[tail + 48..tail + 52].copy_from_slice(&600_000u32.to_be_bytes());
    let unknown = outputs(&reply)?;
    assert_eq!(unknown[1].refresh_fields.refresh_hz(), None);
    assert_eq!(unknown[1].refresh_fields.native_refresh_hz(), Some(60.));
    assert_eq!(
        hello_with_refresh(false, DisplayLayout::default(), probe),
        hello(false, DisplayLayout::default())
    );
    Ok(())
}

#[cfg(test)]
mod phaze_015_tests {
    use super::*;

    #[test]
    fn current_header_matches_independent_native_layout() -> Result<()> {
        let mut tx = Reliable {
            tx_next: 0x0102_0304_0506_0708,
            ..Default::default()
        };
        assert_eq!(
            tx.frame(&[18])?[0],
            [1, 0, 8, 7, 6, 5, 4, 3, 2, 1, 1, 0, 15, 0, 18]
        );

        let mut rx = Reliable::default();
        // Independent 0.15 fixture: type, retry, u64 sequence, u16 count/size.
        let first = [1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 15, 0, 18];
        let (frames, ack) = rx.receive(&first)?;
        assert_eq!(frames, [vec![18]]);
        assert_eq!(&ack.unwrap()[10..18], &1u64.to_le_bytes());
        assert_eq!(rx.loss.processed, 1);

        // The formerly emitted header has count=0 under the current format.
        let old = [1, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 15, 0, 18];
        let mut clean = Reliable::default();
        assert!(clean
            .receive(&old)
            .unwrap_err()
            .to_string()
            .contains("Invalid fragment bounds"));
        assert_eq!(clean.frontier, 0);
        assert!(clean.packets.is_empty());
        Ok(())
    }

    #[test]
    fn native_extended_ack_covers_sent_commands_and_keeps_bounds() -> Result<()> {
        let mut tx = Reliable::default();
        tx.frame(&[18])?;
        tx.frame(&[20])?;
        let mut ack = vec![4, 0];
        for word in [0u64, 1, 1, 1] {
            ack.extend(word.to_le_bytes());
        }
        ack.extend(1234.0f64.to_le_bytes());
        ack.extend(5678.0f64.to_le_bytes());
        for word in [2u32, 0, 0] {
            ack.extend(word.to_le_bytes());
        }
        assert_eq!(ack.len(), 62);
        assert_eq!(ack_bandwidth(&ack), Some((1234.0, 5678.0)));
        for size in 0..62 {
            assert!(tx.receive(&ack[..size]).is_err());
        }
        assert!(ack_bandwidth(&ack[..50]).is_none());
        ack[0] = 3;
        assert!(tx.receive(&ack).is_err());
        ack[0] = 4;
        ack[10..18].copy_from_slice(&3u64.to_le_bytes());
        assert!(tx.receive(&ack).is_err());
        assert_eq!(tx.pending().count(), 2);
        ack[10..18].copy_from_slice(&1u64.to_le_bytes());
        tx.receive(&ack)?;
        assert_eq!(tx.pending().count(), 0);
        Ok(())
    }

    #[test]
    fn loss_feedback_counts_contiguous_packets_once_and_retry_bursts() -> Result<()> {
        let mut tx = Reliable::default();
        let mut packets = (0..5)
            .map(|_| tx.frame(&[18]).map(|mut p| p.remove(0)))
            .collect::<Result<Vec<_>>>()?;
        for index in [1, 2, 4] {
            packets[index][1] = 1;
        }
        let mut rx = Reliable::default();
        rx.receive(&packets[4])?;
        assert_eq!(rx.loss.processed, 0);
        for packet in &packets[..4] {
            rx.receive(packet)?;
        }
        let ack = rx.ack(Some((1.0, 2.0))).unwrap();
        assert_eq!(&ack[50..], &[5, 0, 0, 0, 3, 0, 0, 0, 2, 0, 0, 0]);
        rx.receive(&packets[4])?;
        assert_eq!(&rx.ack(Some((1.0, 2.0))).unwrap()[50..], &ack[50..]);
        Ok(())
    }

    #[test]
    fn cumulative_loss_words_wrap_like_native_u32_counters() {
        let mut loss = ReceiveLoss {
            processed: u32::MAX,
            loss_marked: u32::MAX,
            bursts: u32::MAX,
            previous_loss_marked: false,
        };
        loss.observe(true);
        assert_eq!((loss.processed, loss.loss_marked, loss.bursts), (0, 0, 0));
        loss.observe(false);
        loss.observe(true);
        assert_eq!((loss.processed, loss.loss_marked, loss.bursts), (2, 1, 1));
    }

    #[test]
    fn repair_parity_never_delivers_data_or_acknowledges_a_missing_packet() -> Result<()> {
        let mut tx = Reliable::default();
        let mut rx = Reliable::default();
        let first = tx.frame(&[18])?.remove(0);
        let second = tx.frame(&[20])?.remove(0);
        let mut parity = vec![7, 1, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 15, 0, 255];
        assert_eq!(rx.receive(&parity)?, (Vec::new(), None));
        assert!(rx.highest.is_none());
        let (_, ack) = rx.receive(&first)?;
        tx.receive(&ack.unwrap())?;
        assert_eq!(tx.pending().count(), 1);
        parity[2..10].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(rx.receive(&parity)?, (Vec::new(), None));
        assert_eq!(rx.frontier, 1);
        // A missing ordinary packet is delivered/ACKed only when it arrives.
        let (frames, ack) = rx.receive(&second)?;
        assert_eq!(frames, [vec![20]]);
        tx.receive(&ack.unwrap())?;
        assert_eq!(tx.pending().count(), 0);
        Ok(())
    }
}

#[cfg(test)]
mod fec_integration_tests {
    use super::*;

    const ROW0: [u8; 15] = [7, 49, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 15, 0, 0x16];
    const ROW1: [u8; 15] = [7, 49, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 15, 0, 0x15];
    fn six(tx: &mut Reliable) -> Result<Vec<Vec<u8>>> {
        (16..22)
            .map(|value| Ok(tx.frame(&[value])?.remove(0)))
            .collect()
    }

    #[test]
    fn native_parity_cascades_before_retry_and_acks_each_packet_once() -> Result<()> {
        for parity_first in [false, true] {
            let at = Instant::now();
            let mut tx = Reliable::default();
            let packets = six(&mut tx)?;
            tx.transmitted(at);
            let mut rx = Reliable::default();
            let mut delivered = Vec::new();
            let mut feed = |rx: &mut Reliable, packet: &[u8]| -> Result<()> {
                let (frames, ack) = rx.receive_at(packet, at)?;
                delivered.extend(frames.iter().cloned());
                rx.recycle_received(frames);
                if let Some(ack) = ack {
                    tx.receive_at(&ack, at)?;
                }
                Ok(())
            };
            if parity_first {
                feed(&mut rx, &ROW0)?;
                feed(&mut rx, &ROW1)?;
            }
            for i in [0, 1, 4, 5] {
                feed(&mut rx, &packets[i])?;
            }
            if !parity_first {
                feed(&mut rx, &ROW0)?;
                feed(&mut rx, &ROW1)?;
            }
            assert_eq!(rx.fec_delivery().recovered, 2);
            assert_eq!(rx.loss.processed, 6);
            assert_eq!(rx.loss.loss_marked, 2);
            assert_eq!(rx.loss.bursts, 1);
            for i in [2, 3] {
                feed(&mut rx, &packets[i])?;
            }
            assert_eq!(delivered, (16..22).map(|v| vec![v]).collect::<Vec<_>>());
            assert_eq!(tx.pending().count(), 0);
            assert!(rx.repaired.is_empty());
            assert_eq!(rx.fec_delivery().recovered, 2);
            tx.retry_due(at + RETRY_INTERVAL, |_| panic!("FEC already acknowledged"))?;
        }
        Ok(())
    }

    #[test]
    fn measured_feedback_enables_sender_and_repairs_fragmented_message() -> Result<()> {
        let at = Instant::now();
        let mut tx = Reliable::default();
        let mut rx = Reliable::default();
        for i in 0..40 {
            let packets = tx.frame(&[18])?;
            assert_eq!(packets.len(), 1);
            if i % 2 == 1 {
                let (frames, ack) = rx.receive_at(&packets[0], at)?;
                rx.recycle_received(frames);
                tx.receive_at(&ack.unwrap(), at)?;
            }
        }
        tx.transmitted(at);
        let mut retries = Vec::new();
        tx.retry_due(at + RETRY_INTERVAL, |b| {
            retries.push(b.to_vec());
            Ok(())
        })?;
        assert_eq!(retries.len(), 20);
        for packet in retries {
            let (frames, _) = rx.receive_at(&packet, at + RETRY_INTERVAL)?;
            rx.recycle_received(frames);
        }
        assert_eq!(
            (rx.loss.processed, rx.loss.loss_marked, rx.loss.bursts),
            (40, 20, 20)
        );
        tx.receive_at(&rx.ack(Some((1.0, 2.0))).unwrap(), at + RETRY_INTERVAL)?;
        assert!(tx.fec_delivery().sender_repair_enabled);
        assert_eq!(tx.pending().count(), 0);
        let body = vec![17; 3000];
        let packets = tx.frame(&body)?;
        assert_eq!(packets.iter().filter(|p| p[0] == 1).count(), 3);
        assert!(packets.iter().any(|p| p[0] == 7));
        assert_eq!(tx.pending().count(), 3);
        assert_eq!(tx.input_delivery(at).sent, 0);
        let mut messages = Vec::new();
        for packet in packets
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != 1)
            .map(|(_, p)| p)
        {
            let (frames, ack) = rx.receive_at(packet, at + RETRY_INTERVAL)?;
            messages.extend(frames);
            if let Some(ack) = ack {
                tx.receive_at(&ack, at + RETRY_INTERVAL)?;
            }
        }
        assert_eq!(messages, [body]);
        assert_eq!(rx.fec_delivery().recovered, 1);
        assert_eq!(tx.pending().count(), 0);
        assert_eq!(rx.loss.loss_marked, 21);
        assert!(
            rx.fec_delivery().retained_packet_bytes
                <= 2 * crate::fec::HISTORY * crate::fec::MAX_PACKET + 512 * 1024
        );
        Ok(())
    }

    #[test]
    fn incomplete_or_invalid_optional_repair_keeps_arq_state() -> Result<()> {
        let mut tx = Reliable::default();
        let packets = six(&mut tx)?;
        let mut rx = Reliable::default();
        for i in [0, 1, 4, 5] {
            rx.receive(&packets[i])?;
        }
        // Missing data 2 claims two fragments while its message boundary is one.
        let mut invalid = ROW0;
        invalid[10] ^= 2;
        assert!(rx.receive(&invalid)?.0.is_empty());
        assert_eq!(rx.frontier, 2);
        assert_eq!(rx.fec_delivery().recovered, 0);
        assert_eq!(rx.fec_delivery().ignored, 1);
        assert!(rx.receive(&[7])?.0.is_empty());
        assert!(rx.receive(&ROW1)?.0.is_empty()); // two missing members
        let delivered = rx.receive(&packets[2])?.0;
        // The ordinary arrival unlocks recovery of 3, then buffered 4/5.
        assert_eq!(rx.fec_delivery().recovered, 1);
        assert_eq!(delivered, [vec![18], vec![19], vec![20], vec![21]]);
        assert_eq!(rx.frontier, 6);
        assert!(Reliable::default()
            .fec_delivery()
            .rows()
            .iter()
            .all(|(_, v)| !v.is_empty()));
        assert_eq!(
            FecDelivery {
                sender_repair_enabled: true,
                ..Default::default()
            }
            .rows()[0]
                .1,
            "Active (automatic)"
        );
        Ok(())
    }

    #[test]
    fn deferred_parity_survives_unknown_boundary_and_resumes_after_data_or_repair() -> Result<()> {
        let at = Instant::now();
        let mut tx = Reliable::default();
        let packets = six(&mut tx)?;
        let row3 = [7, 49, 0, 0, 0, 0, 0, 0, 0, 3, 1, 0, 15, 0, 0x15];
        for repair_earlier in [false, true] {
            let mut rx = Reliable::default();
            for i in [0, 1, 3, 5] {
                rx.receive_at(&packets[i], at)?;
            }
            assert!(rx.receive_at(&row3, at)?.0.is_empty());
            assert_eq!(rx.fec_delivery().ignored, 0);
            let cached = rx.fec_delivery().retained_packet_bytes;
            let (frames, ack) =
                rx.receive_at(if repair_earlier { &ROW0 } else { &packets[2] }, at)?;
            assert_eq!(frames, [vec![18], vec![19], vec![20], vec![21]]);
            assert_eq!(
                rx.fec_delivery().recovered,
                if repair_earlier { 2 } else { 1 }
            );
            assert_eq!(rx.fec_delivery().ignored, 0);
            assert_eq!(&ack.unwrap()[10..18], &6u64.to_le_bytes());
            assert!(cached > 0);
            assert_eq!(rx.fec_rx.resume_deferred().len(), 0);
        }
        Ok(())
    }

    #[test]
    fn deferred_memory_pressure_keeps_parity_until_capacity_is_available() -> Result<()> {
        let mut tx = Reliable::default();
        let packets = six(&mut tx)?;
        let mut rx = Reliable::default();
        for i in [0, 1, 3, 4, 5] {
            rx.receive(&packets[i])?;
        }
        let actual = rx.buffered;
        rx.buffered = MAX_FRAME;
        assert!(rx.receive(&ROW0)?.0.is_empty());
        assert_eq!(rx.fec_delivery().ignored, 0);
        rx.buffered = actual;
        // Sequence 0 is not a member of this equation. Boundary/capacity
        // retries must also work when the new ordinary seed is unrelated.
        assert_eq!(
            rx.receive(&packets[0])?.0,
            [vec![18], vec![19], vec![20], vec![21]]
        );
        assert_eq!(rx.fec_delivery().recovered, 1);
        assert_eq!(rx.fec_delivery().ignored, 0);
        Ok(())
    }

    #[test]
    fn recovery_preflight_requires_known_consistent_bounded_group() -> Result<()> {
        let mut tx = Reliable::default();
        let packets = six(&mut tx)?;
        let mut rx = Reliable::default();
        assert_eq!(rx.recovery_check(&[], 0), RecoveryCheck::Invalid);
        assert_eq!(rx.recovery_check(&packets[2], 2), RecoveryCheck::Deferred);
        let mut invalid = packets[0].clone();
        for count in [0u16, 16385] {
            invalid[10..12].copy_from_slice(&count.to_le_bytes());
            assert_eq!(rx.recovery_check(&invalid, 0), RecoveryCheck::Invalid);
        }
        rx.receive(&packets[0])?;
        assert_eq!(rx.recovery_check(&packets[0], 0), RecoveryCheck::Invalid);
        rx.buffered = MAX_FRAME;
        assert_eq!(rx.recovery_check(&packets[1], 1), RecoveryCheck::Deferred);
        rx.buffered = 0;
        let mut second = packets[2].clone();
        second[10..12].copy_from_slice(&2u16.to_le_bytes());
        rx.receive(&second)?;
        assert_eq!(rx.recovery_check(&packets[1], 1), RecoveryCheck::Valid);
        let mut candidate = packets[1].clone();
        candidate[10..12].copy_from_slice(&2u16.to_le_bytes());
        assert_eq!(rx.recovery_check(&candidate, 1), RecoveryCheck::Valid);
        candidate[10..12].copy_from_slice(&3u16.to_le_bytes());
        assert_eq!(rx.recovery_check(&candidate, 1), RecoveryCheck::Invalid);
        Ok(())
    }
}
