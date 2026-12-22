//! PIN and pairing math: the PIN key, the challenge proof, the pairing code and the lockout rule.

use argon2::{Algorithm, Argon2, Params, Version};
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};

use crate::store::Device;

/// Wrong answers in a row that start a lockout.
const FAILURES_PER_LOCK: u32 = 5;
/// The first lockout, in seconds; each further one doubles.
const FIRST_LOCK_SECS: u64 = 60;
/// The longest lockout, in seconds.
const MAX_LOCK_SECS: u64 = 3600;

/// 4 to 8 ASCII digits.
pub fn pin_valid(pin: &str) -> bool {
    (4..=8).contains(&pin.len()) && pin.bytes().all(|b| b.is_ascii_digit())
}

/// Argon2id (19456 KiB, 2 passes, 1 lane) of the PIN with the salt, 32 bytes.
pub fn pin_key(pin: &str, salt: &[u8; 16]) -> [u8; 32] {
    let params = Params::new(19456, 2, 1, Some(32)).expect("fixed argon2 parameters");
    let mut out = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(pin.as_bytes(), salt, &mut out)
        .expect("argon2 with a 16-byte salt");
    out
}

/// HMAC-SHA256, keyed with the PIN key, over the server's nonce followed by the client's id.
pub fn proof(key: &[u8; 32], nonce: &[u8; 32], client_id: &str) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("hmac takes any key length");
    mac.update(nonce);
    mac.update(client_id.as_bytes());
    mac.finalize().into_bytes().into()
}

/// Compares two proofs without stopping at the first difference.
pub fn proof_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// The six digits both screens show while pairing.
pub fn pair_code(server_id: &str, client_id: &str, secret: &[u8; 32]) -> String {
    let mut h = Sha256::new();
    h.update(b"inalterm-pair");
    h.update(server_id.as_bytes());
    h.update(client_id.as_bytes());
    h.update(secret);
    let d = h.finalize();
    let n = u32::from_be_bytes([d[0], d[1], d[2], d[3]]) % 1_000_000;
    format!("{n:06}")
}

/// Hex SHA-256 of a remembered-PIN token (what the store keeps).
pub fn token_hash(token: &[u8; 32]) -> String {
    hex::encode(Sha256::digest(token))
}

/// Records a wrong PIN answer; every 5th in a row locks the device, each lock twice as long, up to an hour.
pub fn register_failure(dev: &mut Device, now: u64) {
    dev.failures = dev.failures.saturating_add(1);
    if dev.failures.is_multiple_of(FAILURES_PER_LOCK) {
        let locks = dev.failures / FAILURES_PER_LOCK;
        let secs = (FIRST_LOCK_SECS << (locks - 1).min(10)).min(MAX_LOCK_SECS);
        dev.locked_until = now + secs;
    }
}

/// Seconds left of a lockout, if the device is locked at `now`.
pub fn is_locked(dev: &Device, now: u64) -> Option<u64> {
    dev.locked_until.checked_sub(now).filter(|left| *left > 0)
}

/// A right answer clears the failures.
pub fn register_success(dev: &mut Device) {
    dev.failures = 0;
    dev.locked_until = 0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::DeviceKind;
    use crate::store::Device;

    fn dev() -> Device {
        Device {
            id: "x".into(),
            name: "n".into(),
            kind: DeviceKind::Phone,
            paired_at: 0,
            last_seen: 0,
            token_hashes: vec![],
            failures: 0,
            locked_until: 0,
        }
    }

    #[test]
    fn pin_valid_bounds() {
        assert!(!pin_valid("123"));
        assert!(pin_valid("1234"));
        assert!(pin_valid("12345678"));
        assert!(!pin_valid("123456789"));
        assert!(!pin_valid("12a4"));
        assert!(!pin_valid(""));
        assert!(!pin_valid("١٢٣٤"), "only ASCII digits");
    }

    #[test]
    fn proof_matches_only_with_same_pin() {
        let salt = [3u8; 16];
        let nonce = [4u8; 32];
        let a = proof(&pin_key("1234", &salt), &nonce, "client");
        assert_eq!(a, proof(&pin_key("1234", &salt), &nonce, "client"));
        assert_ne!(a, proof(&pin_key("1235", &salt), &nonce, "client"));
        assert_ne!(a, proof(&pin_key("1234", &salt), &[5u8; 32], "client"));
        assert_ne!(a, proof(&pin_key("1234", &salt), &nonce, "other"));
        assert_ne!(pin_key("1234", &salt), pin_key("1234", &[9u8; 16]));
        assert!(proof_eq(&a, &a));
        assert!(!proof_eq(&a, &[0u8; 32]));
    }

    #[test]
    fn pair_code_is_six_digits_and_symmetric_inputs_matter() {
        let secret = [1u8; 32];
        let c = pair_code("server", "client", &secret);
        assert_eq!(c.len(), 6);
        assert!(c.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(c, pair_code("server", "client", &secret));
        assert_ne!(c, pair_code("client", "server", &secret), "swapping ids changes it");
        assert_ne!(c, pair_code("server", "client", &[2u8; 32]));
    }

    #[test]
    fn lockout_after_five_failures_then_doubles() {
        let mut d = dev();
        for _ in 0..4 {
            register_failure(&mut d, 100);
        }
        assert_eq!(is_locked(&d, 100), None);
        register_failure(&mut d, 100);
        assert_eq!(is_locked(&d, 100), Some(60));
        assert_eq!(is_locked(&d, 130), Some(30));
        assert_eq!(is_locked(&d, 160), None);
        for _ in 0..5 {
            register_failure(&mut d, 1000);
        }
        assert_eq!(is_locked(&d, 1000), Some(120));
        for _ in 0..5 {
            register_failure(&mut d, 5000);
        }
        assert_eq!(is_locked(&d, 5000), Some(240));
        for _ in 0..100 {
            register_failure(&mut d, 9000);
        }
        assert!(is_locked(&d, 9000).unwrap() <= 3600, "capped at an hour");
    }

    #[test]
    fn success_resets_failures() {
        let mut d = dev();
        for _ in 0..5 {
            register_failure(&mut d, 100);
        }
        register_success(&mut d);
        assert_eq!(d.failures, 0);
        assert_eq!(is_locked(&d, 100), None);
    }
}
