//! Phaze 0.15 authenticated packet repair. These are compressed wire packets,
//! never decoded frames. Parity is additional redundancy, not a reliable sequence.
use std::collections::BTreeMap;
use std::time::Instant;

pub(crate) const HISTORY: usize = 256;
pub(crate) const MAX_PACKET: usize = 1230;
pub(crate) const MAX_RECOVERIES: usize = 64;
const MAX_GROUPS: usize = 32;
const MAX_REPAIR_BYTES: usize = 512 * 1024;
const RECEIVE_WINDOW: u64 = 16384;
const SEQUENCE_MASK: u64 = (1 << 56) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Profile {
    id: u8,
    width: usize,
    members: usize,
    triangular: bool,
}
const EDGES4: [(usize, usize); 6] = [(2, 3), (0, 3), (0, 1), (1, 2), (1, 3), (0, 2)];
const EDGES5: [(usize, usize); 10] = [
    (3, 4),
    (2, 3),
    (0, 4),
    (1, 3),
    (0, 2),
    (1, 2),
    (2, 4),
    (0, 3),
    (0, 1),
    (1, 4),
];
const EDGES6: [(usize, usize); 15] = [
    (4, 5),
    (2, 5),
    (1, 5),
    (0, 2),
    (0, 3),
    (3, 4),
    (3, 5),
    (1, 2),
    (2, 3),
    (0, 4),
    (1, 4),
    (0, 5),
    (1, 3),
    (2, 4),
    (0, 1),
];
impl Profile {
    fn decode(id: u8) -> Option<Self> {
        let (width, members, triangular) = match id {
            1..=7 => (3, usize::from(id) + 2, false),
            8..=10 => (4, usize::from(id) - 1, false),
            11..=34 => (
                5 + usize::from(id - 11) / 2,
                7 + usize::from(id - 11) % 2,
                false,
            ),
            35..=48 => (usize::from(id) - 18, 7, false),
            49..=51 => (usize::from(id) - 45, usize::from(id) - 46, true),
            _ => return None,
        };
        Some(Self {
            id,
            width,
            members,
            triangular,
        })
    }
    fn data_count(self) -> usize {
        if self.triangular {
            self.width * (self.width - 1) / 2
        } else {
            self.width * self.members
        }
    }
    fn repair_count(self) -> usize {
        if self.triangular {
            self.width
        } else {
            2 * self.width
        }
    }
    fn edges(self) -> &'static [(usize, usize)] {
        match self.width {
            4 => &EDGES4,
            5 => &EDGES5,
            _ => &EDGES6,
        }
    }
    fn member(self, repair: usize, slot: usize) -> usize {
        if self.triangular {
            self.edges()
                .iter()
                .enumerate()
                .filter(|(_, (a, b))| *a == repair || *b == repair)
                .nth(slot)
                .unwrap()
                .0
        } else {
            let column = if repair < self.width {
                repair
            } else {
                (repair - slot % self.width) % self.width
            };
            slot * self.width + column
        }
    }
    fn repairs_for(self, data: usize) -> [usize; 2] {
        if self.triangular {
            let (a, b) = self.edges()[data];
            [a, b]
        } else {
            [
                data % self.width,
                self.width + (data / self.width + data % self.width) % self.width,
            ]
        }
    }
}

struct Retained {
    sequence: u64,
    packet: Vec<u8>,
}
#[derive(Default)]
struct History {
    slots: Vec<Option<Retained>>,
    bytes: usize,
}
impl History {
    fn get(&self, sequence: u64) -> Option<&[u8]> {
        self.slots
            .get(sequence as usize % HISTORY)?
            .as_ref()
            .filter(|entry| entry.sequence == sequence)
            .map(|entry| entry.packet.as_slice())
    }
    fn remember(&mut self, sequence: u64, mut packet: Vec<u8>) -> Option<Vec<u8>> {
        if !(14..=MAX_PACKET).contains(&packet.len()) {
            return Some(packet);
        }
        if packet.capacity() > MAX_PACKET {
            packet.shrink_to_fit();
        }
        if packet.capacity() > MAX_PACKET {
            return Some(packet);
        }
        if self.slots.is_empty() {
            self.slots.resize_with(HISTORY, || None);
        }
        let slot = &mut self.slots[sequence as usize % HISTORY];
        if slot.as_ref().is_some_and(|entry| entry.sequence > sequence) {
            return Some(packet);
        }
        let old = slot.take();
        self.bytes -= old.as_ref().map_or(0, |entry| entry.packet.capacity());
        self.bytes += packet.capacity();
        *slot = Some(Retained { sequence, packet });
        old.map(|entry| entry.packet)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RepairKey {
    base: u64,
    profile: u8,
    index: usize,
}
pub(crate) struct Recovery {
    pub(crate) packet: Vec<u8>,
    pub(crate) sequence: u64,
    pub(crate) key: RepairKey,
}
struct Repair {
    bytes: Vec<u8>,
    deferred: bool,
}
struct Group {
    base: u64,
    profile: Profile,
    parity: Vec<Option<Repair>>,
}
impl Group {
    fn end(&self) -> u64 {
        self.base + self.profile.data_count() as u64
    }
    fn bytes(&self) -> usize {
        self.parity
            .iter()
            .flatten()
            .map(|p| p.bytes.capacity())
            .sum()
    }
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ReceiveStats {
    pub(crate) repairs: u64,
    pub(crate) recovered: u64,
    pub(crate) ignored: u64,
    pub(crate) retained_bytes: usize,
}
#[derive(Default)]
pub(crate) struct Receiver {
    history: History,
    groups: Vec<Group>,
    repair_bytes: usize,
    stats: ReceiveStats,
    has_deferred: bool,
}
impl Receiver {
    pub(crate) fn remember(&mut self, sequence: u64, packet: Vec<u8>) -> Option<Vec<u8>> {
        self.history.remember(sequence, packet)
    }
    pub(crate) fn has_repairs(&self) -> bool {
        self.repair_bytes != 0
    }
    pub(crate) fn stats(&self) -> ReceiveStats {
        ReceiveStats {
            retained_bytes: self.history.bytes + self.repair_bytes,
            ..self.stats
        }
    }
    pub(crate) fn defer(&mut self, key: RepairKey) {
        if let Some(repair) = self
            .groups
            .iter_mut()
            .find(|g| g.base == key.base && g.profile.id == key.profile)
            .and_then(|g| g.parity[key.index].as_mut())
        {
            repair.deferred = true;
            self.has_deferred = true;
        }
    }
    // Retry only after ordinary data or a validated recovery may establish a
    // missing boundary/free memory. Empty state has no scan or allocation.
    pub(crate) fn resume_deferred(&mut self) -> Vec<RepairKey> {
        if !std::mem::take(&mut self.has_deferred) {
            return Vec::new();
        }
        let mut keys = Vec::new();
        for group in &mut self.groups {
            for (index, repair) in group.parity.iter_mut().enumerate() {
                if let Some(repair) = repair {
                    if std::mem::take(&mut repair.deferred) {
                        keys.push(RepairKey {
                            base: group.base,
                            profile: group.profile.id,
                            index,
                        });
                    }
                }
            }
        }
        keys
    }
    pub(crate) fn accepted(&mut self) {
        self.stats.recovered = self.stats.recovered.saturating_add(1);
    }
    fn evict(&mut self, index: usize) {
        self.repair_bytes -= self.groups.remove(index).bytes();
    }
    pub(crate) fn prune(&mut self, next: u64) {
        let mut i = 0;
        while i < self.groups.len() {
            if self.groups[i].end() <= next {
                self.evict(i);
            } else {
                i += 1;
            }
        }
    }
    pub(crate) fn repair(&mut self, bytes: &[u8], next: u64) -> Option<RepairKey> {
        self.stats.repairs = self.stats.repairs.saturating_add(1);
        let key = self.insert_repair(bytes, next);
        if key.is_none() {
            self.stats.ignored = self.stats.ignored.saturating_add(1);
        }
        key
    }
    fn insert_repair(&mut self, bytes: &[u8], next: u64) -> Option<RepairKey> {
        if !(14..=MAX_PACKET).contains(&bytes.len()) || bytes[0] != 7 {
            return None;
        }
        let profile = Profile::decode(bytes[1])?;
        let packed = u64::from_le_bytes(bytes[2..10].try_into().unwrap());
        let base = packed & SEQUENCE_MASK;
        let index = (packed >> 56) as usize;
        let end = base.checked_add(profile.data_count() as u64)?;
        if index >= profile.repair_count()
            || end > SEQUENCE_MASK + 1
            || end <= next
            || end > next.saturating_add(RECEIVE_WINDOW)
        {
            return None;
        }
        self.prune(next);
        if self
            .groups
            .iter()
            .find(|g| g.base == base && g.profile == profile)
            .is_some_and(|g| g.parity[index].is_some())
        {
            return None;
        }
        let packet = bytes.to_vec();
        while self.repair_bytes + packet.capacity() > MAX_REPAIR_BYTES {
            self.evict(0);
        }
        let pos = if let Some(pos) = self
            .groups
            .iter()
            .position(|g| g.base == base && g.profile == profile)
        {
            pos
        } else {
            if self.groups.len() == MAX_GROUPS {
                self.evict(0);
            }
            self.groups.push(Group {
                base,
                profile,
                parity: (0..profile.repair_count()).map(|_| None).collect(),
            });
            self.groups.len() - 1
        };
        self.repair_bytes += packet.capacity();
        self.groups[pos].parity[index] = Some(Repair {
            bytes: packet,
            deferred: false,
        });
        Some(RepairKey {
            base,
            profile: profile.id,
            index,
        })
    }
    pub(crate) fn discard(&mut self, key: RepairKey) {
        if let Some(group) = self
            .groups
            .iter_mut()
            .find(|g| g.base == key.base && g.profile.id == key.profile)
        {
            if let Some(packet) = group.parity[key.index].take() {
                self.repair_bytes -= packet.bytes.capacity();
                self.stats.ignored = self.stats.ignored.saturating_add(1);
            }
        }
    }
    pub(crate) fn for_data(
        &mut self,
        sequence: u64,
        next: u64,
        highest: u64,
        pending: &BTreeMap<u64, Vec<u8>>,
    ) -> Option<Recovery> {
        for g in 0..self.groups.len() {
            if sequence < self.groups[g].base || sequence >= self.groups[g].end() {
                continue;
            }
            let base = self.groups[g].base;
            let profile = self.groups[g].profile;
            let repairs = profile.repairs_for((sequence - base) as usize);
            for index in repairs {
                let key = RepairKey {
                    base,
                    profile: profile.id,
                    index,
                };
                if let Some(recovery) = self.for_repair(key, next, highest, pending) {
                    return Some(recovery);
                }
            }
        }
        None
    }
    pub(crate) fn for_repair(
        &mut self,
        key: RepairKey,
        next: u64,
        highest: u64,
        pending: &BTreeMap<u64, Vec<u8>>,
    ) -> Option<Recovery> {
        let group = self
            .groups
            .iter()
            .find(|g| g.base == key.base && g.profile.id == key.profile)?;
        let repair = group.parity[key.index].as_ref()?;
        if repair.deferred {
            return None;
        }
        let parity = &repair.bytes;
        let lookup = |seq| {
            pending
                .get(&seq)
                .map(Vec::as_slice)
                .or_else(|| self.history.get(seq))
        };
        let mut missing = None;
        for slot in 0..group.profile.members {
            let seq = group.base + group.profile.member(key.index, slot) as u64;
            if lookup(seq).is_none() {
                if missing.is_some() {
                    return None;
                }
                missing = Some(seq);
            }
        }
        let sequence = missing?;
        // Match the observed stock guard: do not synthesize unseen future data.
        if sequence < next || sequence >= highest {
            return None;
        }
        let mut packet = Vec::with_capacity(parity.len());
        packet.extend([1, 0]);
        packet.extend(sequence.to_le_bytes());
        packet.extend_from_slice(&parity[10..]);
        for slot in 0..group.profile.members {
            let seq = group.base + group.profile.member(key.index, slot) as u64;
            if seq == sequence {
                continue;
            }
            let ordinary = lookup(seq)?;
            // Native padding occupies a sequence but contributes zero to parity.
            if ordinary[0] == 5 {
                continue;
            }
            for (dst, src) in packet[10..].iter_mut().zip(&ordinary[10..]) {
                *dst ^= src;
            }
        }
        let count = u16::from_le_bytes(packet[10..12].try_into().unwrap());
        let len = usize::from(u16::from_le_bytes(packet[12..14].try_into().unwrap()));
        if count == 0 || !(14..=packet.len()).contains(&len) {
            self.discard(key);
            return None;
        }
        packet.truncate(len);
        Some(Recovery {
            packet,
            sequence,
            key,
        })
    }
}

// Observed sender partition thresholds: (ordinary packet count, repair profile).
const TX_PROFILES: [(usize, u8); 50] = [
    (2, 49),
    (5, 50),
    (10, 51),
    (12, 2),
    (15, 3),
    (18, 4),
    (21, 5),
    (24, 6),
    (26, 7),
    (28, 8),
    (32, 9),
    (33, 10),
    (35, 11),
    (39, 12),
    (42, 13),
    (46, 14),
    (49, 15),
    (53, 16),
    (56, 17),
    (59, 18),
    (63, 19),
    (66, 20),
    (70, 21),
    (73, 22),
    (77, 23),
    (79, 24),
    (84, 25),
    (86, 26),
    (91, 27),
    (93, 28),
    (98, 29),
    (99, 30),
    (105, 31),
    (106, 32),
    (112, 33),
    (113, 34),
    (119, 35),
    (126, 36),
    (133, 37),
    (139, 38),
    (146, 39),
    (153, 40),
    (159, 41),
    (166, 42),
    (173, 43),
    (179, 44),
    (186, 45),
    (193, 46),
    (199, 47),
    (200, 48),
];
#[derive(Default)]
pub(crate) struct Sender {
    history: History,
    previous: Option<(u64, [u32; 3])>,
    at: Option<Instant>,
    bursts: f64,
    enabled: bool,
    last_end: u64,
    pub(crate) repairs: u64,
}
impl Sender {
    pub(crate) fn remember(&mut self, sequence: u64, packet: Vec<u8>) {
        drop(self.history.remember(sequence, packet));
    }
    pub(crate) fn retained_bytes(&self) -> usize {
        self.history.bytes
    }
    pub(crate) fn enabled(&self) -> bool {
        self.enabled
    }
    pub(crate) fn feedback(&mut self, serial: u64, counts: [u32; 3], now: Instant) {
        if self.previous.is_some_and(|(old, _)| serial <= old) {
            return;
        }
        let old = self.previous.map_or([0; 3], |(_, counts)| counts);
        let delta = std::array::from_fn::<_, 3, _>(|i| counts[i].wrapping_sub(old[i]));
        self.previous = Some((serial, counts));
        if delta[1] > delta[0] || delta[2] > delta[1] {
            return;
        }
        let decay = self.at.map_or(1.0, |at| {
            (-now.saturating_duration_since(at).as_secs_f64() / 60.0).exp()
        });
        self.bursts = (self.bursts * decay + f64::from(delta[2])).min(74.0);
        self.at = Some(now);
        if self.bursts >= 20.0 {
            self.enabled = true;
        } else if self.bursts < 10.0 {
            self.enabled = false;
        }
    }
    pub(crate) fn parity<'a>(
        &mut self,
        start: u64,
        end: u64,
        mut pending: impl FnMut(u64) -> Option<&'a [u8]>,
    ) -> Vec<Vec<u8>> {
        if !self.enabled || start >= end || end > SEQUENCE_MASK {
            return Vec::new();
        }
        let extra = start.saturating_sub(self.last_end).min(20);
        let total = end - start + extra;
        // Reliable's 64-packet window bounds production calls; also bound this
        // standalone interface against accidentally enormous input ranges.
        if total > RECEIVE_WINDOW {
            return Vec::new();
        }
        self.last_end = end;
        let chunks = total.div_ceil(200);
        let size = total / chunks;
        let remainder = total % chunks;
        let mut cursor = end - total;
        let mut packets = Vec::new();
        let history = &self.history;
        for i in 0..chunks {
            let count = size + u64::from(i < remainder);
            cursor += count;
            let id = TX_PROFILES
                .iter()
                .find(|(limit, _)| count <= *limit as u64)
                .unwrap()
                .1;
            let profile = Profile::decode(id).unwrap();
            let Some(base) = cursor.checked_sub(profile.data_count() as u64) else {
                continue;
            };
            for index in 0..profile.repair_count() {
                let mut bytes = vec![0; 10];
                let mut complete = true;
                for member in 0..profile.members {
                    let seq = base + profile.member(index, member) as u64;
                    let Some(data) = pending(seq).or_else(|| history.get(seq)) else {
                        complete = false;
                        break;
                    };
                    if !(14..=MAX_PACKET).contains(&data.len()) {
                        complete = false;
                        break;
                    }
                    if data[0] == 5 {
                        continue;
                    }
                    if bytes.len() < data.len() {
                        bytes.resize(data.len(), 0);
                    }
                    for (dst, src) in bytes[10..].iter_mut().zip(&data[10..]) {
                        *dst ^= src;
                    }
                }
                if !complete || bytes.len() < 14 {
                    continue;
                }
                bytes[0] = 7;
                bytes[1] = id;
                bytes[2..10].copy_from_slice(&(base | ((index as u64) << 56)).to_le_bytes());
                packets.push(bytes);
                self.repairs = self.repairs.saturating_add(1);
            }
        }
        packets
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn data(seq: u64, payload: &[u8]) -> Vec<u8> {
        let mut bytes = vec![1, 0];
        bytes.extend(seq.to_le_bytes());
        bytes.extend(1u16.to_le_bytes());
        bytes.extend(((14 + payload.len()) as u16).to_le_bytes());
        bytes.extend(payload);
        bytes
    }
    fn six() -> BTreeMap<u64, Vec<u8>> {
        (0..6)
            .map(|seq| (seq, data(seq, &[16 + seq as u8])))
            .collect()
    }
    fn independent_repair(
        profile: Profile,
        base: u64,
        index: usize,
        ordinary: &BTreeMap<u64, Vec<u8>>,
    ) -> Vec<u8> {
        let mut bytes = vec![7, profile.id];
        bytes.extend((base | ((index as u64) << 56)).to_le_bytes());
        for (seq, packet) in ordinary {
            if *seq < base || *seq >= base + profile.data_count() as u64 {
                continue;
            }
            // Deliberately use the inverse membership relation, not the decoder's
            // member() enumeration. The literal stock-layout fixtures below
            // additionally pin membership and parity bytes independently.
            if !profile.repairs_for((*seq - base) as usize).contains(&index) || packet[0] == 5 {
                continue;
            }
            if bytes.len() < packet.len() {
                bytes.resize(packet.len(), 0);
            }
            for (dst, src) in bytes[10..].iter_mut().zip(&packet[10..]) {
                *dst ^= src;
            }
        }
        bytes
    }
    #[test]
    fn all_observed_profiles_have_two_distinct_equations_per_packet() {
        assert!(Profile::decode(0).is_none());
        assert!(Profile::decode(52).is_none());
        for id in 1..=51 {
            let p = Profile::decode(id).unwrap();
            assert!(p.data_count() <= 210);
            assert!(p.repair_count() <= 60);
            for d in 0..p.data_count() {
                let expected = p.repairs_for(d);
                assert_ne!(expected[0], expected[1]);
                let mut actual = Vec::new();
                for r in 0..p.repair_count() {
                    let members: Vec<_> = (0..p.members).map(|slot| p.member(r, slot)).collect();
                    assert!(members.iter().all(|member| *member < p.data_count()));
                    let mut unique = members.clone();
                    unique.sort_unstable();
                    unique.dedup();
                    assert_eq!(unique.len(), p.members);
                    if members.contains(&d) {
                        actual.push(r);
                    }
                }
                let mut expected = expected.to_vec();
                expected.sort_unstable();
                assert_eq!(actual, expected);
            }
        }
        assert_eq!(
            (
                Profile::decode(1).unwrap().width,
                Profile::decode(1).unwrap().members
            ),
            (3, 3)
        );
        assert_eq!(
            (
                Profile::decode(10).unwrap().width,
                Profile::decode(10).unwrap().members
            ),
            (4, 9)
        );
        assert_eq!(
            (
                Profile::decode(34).unwrap().width,
                Profile::decode(34).unwrap().members
            ),
            (16, 8)
        );
        assert_eq!(Profile::decode(48).unwrap().data_count(), 210);
        assert_eq!(Profile::decode(51).unwrap().data_count(), 15);
    }
    #[test]
    fn literal_native_parity_recovers_two_holes_by_peeling() {
        // Profile 49, base=0. Row 0 protects data 1,2,5; row 1 protects 2,3,4.
        let row0 = [7, 49, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 15, 0, 0x16];
        let row1 = [7, 49, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 15, 0, 0x15];
        let packets = six();
        let mut rx = Receiver::default();
        for seq in [0, 1, 4, 5] {
            drop(rx.remember(seq, packets[&seq].clone()));
        }
        let pending = BTreeMap::new();
        let key1 = rx.repair(&row1, 0).unwrap();
        assert!(rx.for_repair(key1, 0, 5, &pending).is_none());
        let key0 = rx.repair(&row0, 0).unwrap();
        let first = rx.for_repair(key0, 0, 5, &pending).unwrap();
        assert_eq!(first.sequence, 2);
        assert_eq!(first.packet, packets[&2]);
        rx.accepted();
        drop(rx.remember(first.sequence, first.packet));
        let second = rx.for_data(2, 0, 5, &pending).unwrap();
        assert_eq!(second.sequence, 3);
        assert_eq!(second.packet, packets[&3]);
        rx.accepted();
        drop(rx.remember(second.sequence, second.packet));
        assert!(rx.for_data(3, 0, 5, &pending).is_none());
        assert_eq!(rx.stats().recovered, 2);
        assert!(rx.repair(&row0, 0).is_none());
        assert_eq!(rx.stats().ignored, 1);
        rx.prune(6);
        assert_eq!(rx.repair_bytes, 0);
    }
    #[test]
    fn every_profile_recovers_variable_length_data_from_history_or_pending() {
        for id in 1..=51 {
            let profile = Profile::decode(id).unwrap();
            let n = profile.data_count() as u64;
            let missing = n / 2;
            let packets: BTreeMap<_, _> = (0..n)
                .map(|seq| (seq, data(seq, &vec![seq as u8; 1 + seq as usize % 31])))
                .collect();
            let repair_index = profile.repairs_for(missing as usize)[0];
            let parity = independent_repair(profile, 0, repair_index, &packets);
            for use_history in [true, false] {
                let mut rx = Receiver::default();
                let mut pending = BTreeMap::new();
                let key = rx.repair(&parity, 0).unwrap();
                assert!(rx.for_repair(key, 0, n - 1, &pending).is_none());
                for (&seq, packet) in &packets {
                    if seq == missing {
                        continue;
                    }
                    if use_history {
                        drop(rx.remember(seq, packet.clone()));
                    } else {
                        pending.insert(seq, packet.clone());
                    }
                }
                let recovered = rx.for_repair(key, 0, n - 1, &pending).unwrap();
                assert_eq!(recovered.sequence, missing);
                assert_eq!(recovered.packet, packets[&missing]);
                rx.discard(recovered.key);
                assert_eq!(rx.repair_bytes, 0);
                assert!(rx.for_repair(key, 0, n - 1, &pending).is_none());
            }
        }
    }
    #[test]
    fn padding_is_zero_and_future_or_corrupt_reconstructions_are_not_delivered() {
        let profile = Profile::decode(49).unwrap();
        let mut packets = six();
        packets.insert(5, {
            let mut p = data(5, &[]);
            p[0] = 5;
            p
        });
        let mut rx = Receiver::default();
        for seq in [0, 1, 3, 4, 5] {
            drop(rx.remember(seq, packets[&seq].clone()));
        }
        let parity = independent_repair(profile, 0, 0, &packets);
        let key = rx.repair(&parity, 0).unwrap();
        assert!(rx.for_repair(key, 0, 2, &BTreeMap::new()).is_none());
        assert_eq!(
            rx.for_repair(key, 0, 5, &BTreeMap::new()).unwrap().packet,
            packets[&2]
        );
        rx.discard(key);
        for field in [10, 12] {
            let mut bad = parity.clone();
            bad[field] ^= if field == 10 { 1 } else { 255 };
            let key = rx.repair(&bad, 0).unwrap();
            assert!(rx.for_repair(key, 0, 5, &BTreeMap::new()).is_none());
            assert_eq!(rx.repair_bytes, 0);
        }
        let mut rx = Receiver::default();
        for seq in [0, 1, 2, 3, 4] {
            drop(rx.remember(seq, packets[&seq].clone()));
        }
        let key = rx.repair(&parity, 0).unwrap();
        assert!(rx.for_repair(key, 0, 6, &BTreeMap::new()).is_none()); // absent padding has no payload to reconstruct
        assert_eq!(rx.stats().recovered, 0);
    }
    #[test]
    fn malformed_expired_distant_and_duplicate_repairs_cannot_grow_state() {
        let mut rx = Receiver::default();
        for size in [0, 1, 13, MAX_PACKET + 1] {
            assert!(rx.repair(&vec![7; size], 0).is_none());
        }
        for (kind, id, index, base, next) in [
            (1, 49, 0, 0, 0),
            (7, 0, 0, 0, 0),
            (7, 52, 0, 0, 0),
            (7, 49, 4, 0, 0),
            (7, 49, 0, SEQUENCE_MASK, 0),
            (7, 49, 0, RECEIVE_WINDOW, 0),
            (7, 49, 0, 0, 6),
        ] {
            let mut p = vec![kind, id];
            p.extend((base | ((index as u64) << 56)).to_le_bytes());
            p.extend([0; 4]);
            assert!(rx.repair(&p, next).is_none());
        }
        assert!(rx.groups.is_empty());
        assert_eq!(rx.stats().retained_bytes, 0);
        let p = independent_repair(Profile::decode(49).unwrap(), 0, 0, &six());
        let key = rx.repair(&p, 0).unwrap();
        let bytes = rx.repair_bytes;
        assert!(rx.repair(&p, 0).is_none());
        assert_eq!(rx.repair_bytes, bytes);
        rx.discard(key);
        rx.discard(key);
        assert_eq!(rx.repair_bytes, 0);
        rx.discard(RepairKey { base: 999, ..key });
    }
    #[test]
    fn packet_history_is_bounded_and_stale_arrivals_cannot_replace_newer_slots() {
        let mut history = History::default();
        assert!(history.remember(0, vec![1; MAX_PACKET + 1]).is_some());
        let mut oversized_capacity = Vec::with_capacity(64 * 1024);
        oversized_capacity.extend(data(0, &[1]));
        drop(history.remember(0, oversized_capacity));
        assert!(history.bytes <= MAX_PACKET);
        drop(history.remember(HISTORY as u64, data(HISTORY as u64, &[2])));
        assert!(history.remember(0, data(0, &[3])).is_some());
        assert!(history.get(0).is_none());
        assert_eq!(history.get(HISTORY as u64).unwrap()[14], 2);
        for seq in HISTORY as u64 + 1..HISTORY as u64 * 4 {
            drop(history.remember(seq, data(seq, &[4; MAX_PACKET - 14])));
            assert!(history.bytes <= HISTORY * MAX_PACKET);
        }
    }
    #[test]
    fn repair_cache_enforces_packet_bytes_and_group_count_independently() {
        let mut rx = Receiver::default();
        for group in 0..40u64 {
            for index in 0..60u64 {
                let mut packet = vec![0; MAX_PACKET];
                packet[0] = 7;
                packet[1] = 48;
                packet[2..10].copy_from_slice(&((group * 210) | (index << 56)).to_le_bytes());
                rx.repair(&packet, 0);
                assert!(rx.groups.len() <= MAX_GROUPS);
                assert!(rx.repair_bytes <= MAX_REPAIR_BYTES);
            }
        }
        rx.prune(RECEIVE_WINDOW);
        assert_eq!(rx.repair_bytes, 0);
        for group in 0..MAX_GROUPS + 1 {
            let mut p = vec![7, 49];
            p.extend((group as u64).to_le_bytes());
            p.extend([0; 4]);
            rx.repair(&p, 0);
        }
        assert_eq!(rx.groups.len(), MAX_GROUPS);
        assert_eq!(rx.groups[0].base, 1);
    }
    #[test]
    fn feedback_hysteresis_wrap_and_serial_validation_control_sender_overhead() {
        let at = Instant::now();
        let mut tx = Sender::default();
        assert!(!tx.enabled());
        tx.feedback(1, [20, 20, 20], at);
        assert!(tx.enabled());
        tx.feedback(1, [40, 40, 40], at);
        assert_eq!(tx.bursts, 20.0);
        tx.feedback(0, [40, 40, 40], at);
        assert_eq!(tx.bursts, 20.0);
        tx.feedback(2, [20, 20, 20], at + Duration::from_secs(30));
        assert!(tx.enabled());
        tx.feedback(3, [20, 20, 20], at + Duration::from_secs(60));
        assert!(!tx.enabled());
        tx.feedback(4, [200, 200, 200], at + Duration::from_secs(60));
        assert_eq!(tx.bursts, 74.0);
        tx.previous = Some((5, [u32::MAX - 2; 3]));
        tx.feedback(6, [2; 3], at + Duration::from_secs(60));
        assert!(tx.enabled());
        let mut tx = Sender::default();
        tx.feedback(1, [10, 11, 1], at);
        assert_eq!(tx.bursts, 0.0);
        tx.feedback(2, [20, 15, 2], at);
        assert_eq!(tx.bursts, 1.0);
        tx.feedback(3, [21, 15, 4], at);
        assert_eq!(tx.bursts, 1.0);
    }
    #[test]
    fn sender_matches_literal_parity_and_skips_missing_or_zero_only_equations() {
        let packets = six();
        let mut tx = Sender {
            enabled: true,
            last_end: 5,
            ..Default::default()
        };
        let repair = tx.parity(5, 6, |seq| packets.get(&seq).map(Vec::as_slice));
        assert_eq!(
            repair[0],
            [7, 49, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 15, 0, 0x16]
        );
        assert_eq!(
            repair[1],
            [7, 49, 0, 0, 0, 0, 0, 0, 0, 1, 1, 0, 15, 0, 0x15]
        );
        assert_eq!(repair.len(), 4);
        assert_eq!(tx.repairs, 4);
        for (&seq, p) in &packets {
            tx.remember(seq, p.clone());
        }
        tx.last_end = 5;
        assert_eq!(tx.parity(5, 6, |_| None), repair);
        assert!(tx.retained_bytes() <= HISTORY * MAX_PACKET);
        let mut tx = Sender {
            enabled: true,
            last_end: 5,
            ..Default::default()
        };
        assert!(tx.parity(5, 6, |_| None).is_empty());
        let padding: BTreeMap<_, _> = packets
            .iter()
            .map(|(&seq, _)| {
                let mut p = data(seq, &[]);
                p[0] = 5;
                (seq, p)
            })
            .collect();
        tx.last_end = 5;
        assert!(tx
            .parity(5, 6, |s| padding.get(&s).map(Vec::as_slice))
            .is_empty());
        let bad = BTreeMap::from([(0, vec![]), (1, vec![1; MAX_PACKET + 1])]);
        tx.last_end = 5;
        tx.parity(5, 6, |s| bad.get(&s).map(Vec::as_slice));
    }
    #[test]
    fn sender_partitions_large_messages_with_bounded_ranges() {
        let packets: BTreeMap<_, _> = (0..700).map(|seq| (seq, data(seq, &[seq as u8]))).collect();
        let mut tx = Sender::default();
        assert!(tx
            .parity(0, 6, |s| packets.get(&s).map(Vec::as_slice))
            .is_empty());
        tx.enabled = true;
        assert!(tx.parity(1, 1, |_| None).is_empty());
        assert!(tx.parity(2, 1, |_| None).is_empty());
        assert!(tx.parity(0, SEQUENCE_MASK + 1, |_| None).is_empty());
        assert!(tx.parity(0, RECEIVE_WINDOW + 1, |_| None).is_empty());
        assert!(tx
            .parity(0, 1, |s| packets.get(&s).map(Vec::as_slice))
            .is_empty());
        tx.last_end = 100;
        let repair = tx.parity(100, 501, |s| packets.get(&s).map(Vec::as_slice));
        assert!(!repair.is_empty());
        let mut ends = Vec::new();
        for p in repair {
            let profile = Profile::decode(p[1]).unwrap();
            let packed = u64::from_le_bytes(p[2..10].try_into().unwrap());
            let base = packed & SEQUENCE_MASK;
            let end = base + profile.data_count() as u64;
            assert!(p.len() <= MAX_PACKET);
            assert!(end <= 501);
            ends.push(end);
        }
        ends.sort_unstable();
        ends.dedup();
        assert_eq!(ends, [234, 368, 501]);
    }
}
