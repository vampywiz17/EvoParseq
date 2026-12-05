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
