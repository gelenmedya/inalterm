//! `remote.toml`: the paired devices, the PIN record and the relay in use.
//!
//! Lockout state lives on each device, so a restart does not reset it. Writes are atomic (a temp file renamed over
//! the old one). A missing or unreadable file loads as an empty store.

use std::{
    io::{self, Write},
    path::Path,
};

use serde::{Deserialize, Serialize};

use crate::proto::DeviceKind;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub devices: Vec<Device>,
    pub pin: Option<PinRecord>,
    pub relay: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// The device's endpoint id, as its string form.
    pub id: String,
    pub name: String,
    pub kind: DeviceKind,
    /// Seconds since the Unix epoch.
    pub paired_at: u64,
    pub last_seen: u64,
    /// Hex SHA-256 of each remembered-PIN token handed to this device.
    #[serde(default)]
    pub token_hashes: Vec<String>,
    /// Consecutive wrong PIN answers.
    #[serde(default)]
    pub failures: u32,
    /// Seconds since the Unix epoch; locked out while in the future.
    #[serde(default)]
    pub locked_until: u64,
}

/// The salt and the Argon2id-derived key of the PIN (the PIN itself is never kept).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinRecord {
    #[serde(with = "hex_array")]
    pub salt: [u8; 16],
    #[serde(with = "hex_array")]
    pub key: [u8; 32],
}

mod hex_array {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer, const N: usize>(v: &[u8; N], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>, const N: usize>(d: D) -> Result<[u8; N], D::Error> {
        let text = String::deserialize(d)?;
        hex::decode(&text)
            .map_err(D::Error::custom)?
            .try_into()
            .map_err(|_| D::Error::custom(format!("expected {N} bytes of hex")))
    }
}

impl Store {
    pub fn load(path: &Path) -> Store {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| toml::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let text = toml::to_string_pretty(self).map_err(io::Error::other)?;
        write_atomic(path, text.as_bytes())
    }
}

/// Writes `bytes` to `path` through a temp file in the same folder.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::File::create(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth;

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("inal-remote-{}-{}", std::process::id(), name));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("remote.toml")
    }

    fn device(id: &str) -> Device {
        Device {
            id: id.into(),
            name: "Pixel".into(),
            kind: DeviceKind::Phone,
            paired_at: 100,
            last_seen: 200,
            token_hashes: vec!["ab".repeat(32)],
            failures: 0,
            locked_until: 0,
        }
    }

    #[test]
    fn store_round_trip() {
        let path = temp("round-trip");
        let mut s = Store::default();
        s.devices.push(device("aaa"));
        s.pin = Some(PinRecord { salt: [9; 16], key: [8; 32] });
        s.relay = Some("https://relay.example".into());
        s.save(&path).unwrap();
        assert_eq!(Store::load(&path), s);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains(&"08".repeat(32)), "the key is hex in the file");
    }

    #[test]
    fn missing_or_broken_file_loads_empty() {
        let path = temp("broken");
        assert_eq!(Store::load(&path), Store::default());
        std::fs::write(&path, "not [ toml").unwrap();
        assert_eq!(Store::load(&path), Store::default());
    }

    #[test]
    fn lockout_survives_reload() {
        let path = temp("lockout");
        let mut s = Store::default();
        s.devices.push(device("aaa"));
        for _ in 0..5 {
            auth::register_failure(&mut s.devices[0], 1000);
        }
        s.save(&path).unwrap();
        let loaded = Store::load(&path);
        assert_eq!(auth::is_locked(&loaded.devices[0], 1010), Some(50));
        assert_eq!(auth::is_locked(&loaded.devices[0], 1060), None);
    }
}
