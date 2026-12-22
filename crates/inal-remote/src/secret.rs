//! The endpoint's secret key, in `remote.key`: protected with DPAPI for the current user on Windows, raw with file
//! mode 0600 elsewhere.

use std::path::Path;

use iroh::SecretKey;

/// Loads the key at `path`, or creates it (a new random key) when there is none or it cannot be read.
pub fn load_or_create_key(path: &Path) -> SecretKey {
    if let Ok(raw) = std::fs::read(path)
        && let Some(bytes) = unprotect(&raw)
        && let Ok(bytes) = <[u8; 32]>::try_from(bytes.as_slice())
    {
        return SecretKey::from_bytes(&bytes);
    }
    let key = SecretKey::generate();
    let blob = protect(&key.to_bytes());
    if let Err(e) = write_private(path, &blob) {
        eprintln!("inal-remote: cannot save {}: {e}", path.display());
    }
    key
}

/// The key this computer connects out with: derived from its own key (so it is as stable and as private), but not the
/// same, so that a computer that shares its terminals and also opens another's has two endpoints that do not fight over
/// one identity at the relay.
pub fn client_key(key: &SecretKey) -> SecretKey {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(b"inalterm-client-key");
    hash.update(key.to_bytes());
    SecretKey::from_bytes(&hash.finalize().into())
}

#[cfg(windows)]
fn protect(data: &[u8]) -> Vec<u8> {
    use windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData},
    };
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: `input` points at `data` for the call; `out` is filled by the system and freed with LocalFree below.
    unsafe {
        CryptProtectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            .expect("DPAPI protect for the current user");
        let blob = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        blob
    }
}

#[cfg(windows)]
fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    use windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData},
    };
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: as in `protect`.
    unsafe {
        CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out).ok()?;
        let blob = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as *mut _)));
        Some(blob)
    }
}

#[cfg(not(windows))]
fn protect(data: &[u8]) -> Vec<u8> {
    data.to_vec()
}

#[cfg(not(windows))]
fn unprotect(data: &[u8]) -> Option<Vec<u8>> {
    Some(data.to_vec())
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut f =
            std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
        f.write_all(bytes)
    }
    #[cfg(not(unix))]
    {
        crate::store::write_atomic(path, bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_key_is_stable_and_not_the_server_key() {
        let key = SecretKey::from_bytes(&[3; 32]);
        assert_eq!(client_key(&key).public(), client_key(&key).public());
        assert_ne!(client_key(&key).public(), key.public());
        assert_ne!(client_key(&key).public(), client_key(&SecretKey::from_bytes(&[4; 32])).public());
    }

    #[test]
    fn key_round_trip() {
        let dir = std::env::temp_dir().join(format!("inal-remote-{}-key", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("remote.key");
        let _ = std::fs::remove_file(&path);
        let a = load_or_create_key(&path);
        let b = load_or_create_key(&path);
        assert_eq!(a.public(), b.public());
        #[cfg(windows)]
        {
            let raw = std::fs::read(&path).unwrap();
            assert!(!raw.windows(32).any(|w| w == a.to_bytes()), "the key is not stored in the clear");
        }
    }
}
