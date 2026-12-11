//! Bounded Annex B inspection, not a decoder or a hardware-execution claim.
use anyhow::{ensure, Result};
pub fn idr(bytes: &[u8]) -> Result<bool> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= crate::protocol::MAX_FRAME,
        "invalid H.264 access unit length"
    );
    let mut found = false;
    let mut keyframe = false;
    let mut zeros = 0;
    for (index, byte) in bytes.iter().copied().enumerate() {
        if byte == 1 && zeros >= 2 {
            let header = *bytes
                .get(index + 1)
                .ok_or_else(|| anyhow::anyhow!("truncated Annex B NAL"))?;
            ensure!(
                header & 0x80 == 0 && header & 0x1f != 0,
                "invalid H.264 NAL header"
            );
            if !found {
                ensure!(
                    bytes[..index].iter().all(|b| *b == 0),
                    "not an Annex B access unit"
                );
            }
            found = true;
            keyframe |= header & 0x1f == 5;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
    }
    ensure!(found, "encoder did not return Annex B H.264");
    Ok(keyframe)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn three_and_four_byte_nals_classify_idr_without_guessing_from_frame_order() {
        assert!(idr(&[0, 0, 0, 1, 0x67, 9, 0, 0, 1, 0x65, 7]).unwrap());
        assert!(!idr(&[0, 0, 1, 0x41, 0, 0, 3, 1, 0x65]).unwrap());
        for bytes in [
            &[][..],
            &[0, 0, 1][..],
            &[0, 0, 1, 0x80][..],
            &[1, 2, 0, 0, 1, 0x65][..],
            &[0, 0, 0, 5, 0x65][..],
        ] {
            assert!(idr(bytes).is_err());
        }
    }
}
