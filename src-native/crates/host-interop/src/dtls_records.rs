//! Borrowed DTLS 1.2 record boundaries (RFC 6347 §4.1, RFC 9146 §4).
//! Framing is not authentication: every record still goes through purecrypto.
//! Its public recv() concatenates application plaintext until drained, so the
//! adapter must drain between records to retain Phaze message boundaries.
pub(crate) struct Records<'a> {
    remaining: &'a [u8],
    cid_len: usize,
}
impl<'a> Records<'a> {
    pub(crate) fn new(datagram: &'a [u8], cid_len: usize) -> Self {
        Self {
            remaining: datagram,
            cid_len,
        }
    }
}
impl<'a> Iterator for Records<'a> {
    type Item = &'a [u8];
    fn next(&mut self) -> Option<Self::Item> {
        let bytes = std::mem::take(&mut self.remaining);
        let header = 13usize.checked_add(if bytes.first() == Some(&25) {
            self.cid_len
        } else {
            0
        })?;
        let length = bytes.get(header - 2..header)?;
        let total = header + usize::from(u16::from_be_bytes([length[0], length[1]]));
        let record = bytes.get(..total)?;
        self.remaining = &bytes[total..];
        Some(record)
    }
}

#[test]
fn record_boundaries_are_borrowed_bounded_and_do_not_claim_authentication() {
    let mut plain = vec![22, 0xfe, 0xfd];
    plain.extend([0; 8]);
    plain.extend([0, 3, 10, 11, 12]);
    let mut cid = vec![25, 0xfe, 0xfd];
    cid.extend([0; 8]);
    cid.extend([7; 8]);
    cid.extend([0, 2, 20, 21]);
    let datagram = [plain.as_slice(), cid.as_slice()].concat();
    let records = Records::new(&datagram, 8).collect::<Vec<_>>();
    assert_eq!(records, [plain.as_slice(), cid.as_slice()]);
    assert_eq!(records[0].as_ptr(), datagram.as_ptr());
    for len in 0..cid.len() {
        assert!(Records::new(&cid[..len], 8).next().is_none());
    }
    assert!(Records::new(&cid, usize::MAX).next().is_none());
    let tail = [plain.as_slice(), &[25, 0xfe]].concat();
    let mut records = Records::new(&tail, 8);
    assert_eq!(records.next(), Some(plain.as_slice()));
    assert!(records.next().is_none());
    assert!(records.next().is_none());
    // Unknown types and empty records are framed, not accepted as authenticated.
    let mut unknown = vec![199; 13];
    unknown[11..].copy_from_slice(&[0, 0]);
    assert_eq!(Records::new(&unknown, 8).next(), Some(unknown.as_slice()));
}

/// A different source may carry this established security association's CID.
/// This is only demultiplexing: DTLS must still authenticate/decrypt every
/// record, and successful receipt never changes the selected sending address.
pub(crate) fn admits_source(
    datagram: &[u8],
    selected_source: bool,
    local_cid: Option<&[u8]>,
) -> bool {
    if selected_source {
        return true;
    }
    let Some(cid) = local_cid.filter(|cid| !cid.is_empty()) else {
        return false;
    };
    Records::new(datagram, cid.len())
        .any(|record| record.first() == Some(&25) && record.get(11..11 + cid.len()) == Some(cid))
}

/// Failure-only telemetry distinguishes carrier/source/framing/DTLS progress.
/// Counts do not establish why a record produced no plaintext (for example,
/// authentication, replay rejection and handshake records can all do that).
#[derive(Default)]
pub(crate) struct ReceiveProgress {
    pub datagrams: u64,
    pub rejected_sources: u64,
    pub records: u64,
    pub decrypted_messages: u64,
    pub alternate_source_messages: u64,
    pub last_datagram: Option<std::time::Instant>,
    pub last_record: Option<std::time::Instant>,
    pub last_decrypted: Option<std::time::Instant>,
}
impl ReceiveProgress {
    pub fn event(&self, now: std::time::Instant) -> crate::NetworkEvent {
        let age = |at: Option<std::time::Instant>| {
            at.map(|at| now.saturating_duration_since(at).as_millis() as u64)
        };
        crate::NetworkEvent::PeerReceiveProgress {
            datagrams: self.datagrams,
            rejected_sources: self.rejected_sources,
            records: self.records,
            decrypted_messages: self.decrypted_messages,
            alternate_source_messages: self.alternate_source_messages,
            last_datagram_age_ms: age(self.last_datagram),
            last_record_age_ms: age(self.last_record),
            last_decrypted_age_ms: age(self.last_decrypted),
        }
    }
}

#[test]
fn alternate_sources_require_a_complete_record_with_the_negotiated_cid() {
    let mut record = vec![25, 0xfe, 0xfd];
    record.extend([0; 8]);
    record.extend([7; 8]);
    record.extend([0, 2, 20, 21]);
    let cid = [7; 8];
    assert!(admits_source(&record, true, None));
    assert!(admits_source(&record, false, Some(&cid)));
    assert!(!admits_source(&record, false, None));
    assert!(!admits_source(&record, false, Some(&[])));
    assert!(!admits_source(&record, false, Some(&[8; 8])));
    for len in 0..record.len() {
        assert!(!admits_source(&record[..len], false, Some(&cid)));
    }
    record[0] = 22;
    let body = (record.len() - 13) as u16;
    record[11..13].copy_from_slice(&body.to_be_bytes());
    assert!(!admits_source(&record, false, Some(&cid)));
    let now = std::time::Instant::now();
    let progress = ReceiveProgress {
        datagrams: 10,
        rejected_sources: 2,
        records: 8,
        decrypted_messages: 6,
        alternate_source_messages: 1,
        last_datagram: Some(now - std::time::Duration::from_millis(10)),
        last_record: Some(now - std::time::Duration::from_millis(20)),
        last_decrypted: Some(now - std::time::Duration::from_millis(5000)),
    };
    let event = serde_json::to_value(progress.event(now)).unwrap();
    assert_eq!(event["event"], "peer_receive_progress");
    assert_eq!(event["datagrams"], 10);
    assert_eq!(event["rejected_sources"], 2);
    assert_eq!(event["records"], 8);
    assert_eq!(event["decrypted_messages"], 6);
    assert_eq!(event["alternate_source_messages"], 1);
    assert_eq!(event["last_datagram_age_ms"], 10);
    assert_eq!(event["last_record_age_ms"], 20);
    assert_eq!(event["last_decrypted_age_ms"], 5000);
}

#[test]
fn receive_progress_keeps_missing_telemetry_unknown() {
    let event =
        serde_json::to_value(ReceiveProgress::default().event(std::time::Instant::now())).unwrap();
    for key in [
        "last_datagram_age_ms",
        "last_record_age_ms",
        "last_decrypted_age_ms",
    ] {
        assert!(event[key].is_null());
    }
}

#[test]
fn mixed_datagrams_only_admit_each_matching_cid_record() {
    let cid = [7; 8];
    let mut valid = vec![25, 0xfe, 0xfd];
    valid.extend([0; 8]);
    valid.extend(cid);
    valid.extend([0, 2, 20, 21]);
    let mut wrong = valid.clone();
    wrong[11] = 8;
    let mut handshake = vec![22, 0xfe, 0xfd];
    handshake.extend([0; 10]);
    let datagram = [
        wrong.as_slice(),
        handshake.as_slice(),
        valid.as_slice(),
        handshake.as_slice(),
    ]
    .concat();
    assert!(admits_source(&datagram, false, Some(&cid)));
    let admitted = Records::new(&datagram, cid.len())
        .filter(|record| admits_source(record, false, Some(&cid)))
        .collect::<Vec<_>>();
    assert_eq!(admitted, [valid.as_slice()]);
}
