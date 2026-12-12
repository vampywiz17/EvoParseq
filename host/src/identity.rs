//! CurrentUser DPAPI, no plaintext Nostr identity file or machine-wide key.
use anyhow::{ensure, Result};
use nostr::prelude::*;
use std::{
    io::{Read, Write},
    path::Path,
};
use windows::{
    core::w,
    Win32::{
        Foundation::{LocalFree, HLOCAL},
        Security::Cryptography::*,
    },
};
use zeroize::Zeroizing;

unsafe fn crypt(bytes: &[u8], protect: bool) -> Result<Zeroizing<Vec<u8>>> {
    ensure!(
        !bytes.is_empty() && bytes.len() <= 16 * 1024,
        "invalid protected identity length"
    );
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len() as u32,
        pbData: bytes.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    if protect {
        CryptProtectData(
            &input,
            w!("EvoParseq host identity v1"),
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )?;
    } else {
        CryptUnprotectData(
            &input,
            None,
            None,
            None,
            None,
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )?;
    }
    let data = std::slice::from_raw_parts_mut(output.pbData, output.cbData as usize);
    let copy = Zeroizing::new(data.to_vec());
    // DPAPI plaintext buffers are cleared before their documented LocalFree.
    if !protect {
        zeroize::Zeroize::zeroize(data);
    }
    LocalFree(Some(HLOCAL(output.pbData.cast())));
    Ok(copy)
}
pub fn create(path: &Path) -> Result<PublicKey> {
    let keys = Keys::generate();
    let secret = Zeroizing::new(keys.secret_key().to_secret_bytes());
    let protected = unsafe { crypt(secret.as_slice(), true)? };
    // Never replace an established identity as a side effect of init.
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    file.write_all(&protected)?;
    file.sync_all()?;
    Ok(keys.public_key())
}
/// CurrentUser-protected local application secret; never a signaling payload.
pub fn protect_secret(bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    unsafe { crypt(bytes, true) }
}
pub fn unprotect_secret(bytes: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
    unsafe { crypt(bytes, false) }
}
pub fn load(path: &Path) -> Result<Keys> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(16 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    let secret = unsafe { crypt(&bytes, false)? };
    ensure!(secret.len() == 32, "unexpected Nostr identity size");
    Ok(Keys::new(SecretKey::from_slice(&secret)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dpapi_synthetic_secret_roundtrip_tamper_and_bounds() {
        let plain = [17u8; 32];
        let encrypted = unsafe { crypt(&plain, true).unwrap() };
        assert_ne!(encrypted.as_slice(), plain);
        assert_eq!(&**unsafe { crypt(&encrypted, false).unwrap() }, &plain);
        let mut tampered = encrypted.to_vec();
        let index = tampered.len() / 2;
        tampered[index] ^= 1;
        assert!(unsafe { crypt(&tampered, false) }.is_err());
        assert!(unsafe { crypt(&[], true) }.is_err());
        assert!(unsafe { crypt(&vec![0; 16385], false) }.is_err());
        let path = std::env::temp_dir().join(format!(
            "evoparseq-offline-{}.dpapi",
            crate::signaling::session_id().unwrap()
        ));
        let public = create(&path).unwrap();
        assert_eq!(load(&path).unwrap().public_key(), public);
        assert!(create(&path).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
