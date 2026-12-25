//! Paired devices: apps (such as the Android app) that sign in once with the
//! password and then use a token of their own, so the password is never
//! stored on the device.
//!
//! A device sends `Authorization: Bearer <token>`. Only a hash of each token
//! is kept, in `devices.json` (owner-only). The hash covers the password, so
//! changing `BLOCKSEQ_PASSWORD` unpairs every device, as it signs every
//! browser out. A device can be revoked from Settings → Security.
//!
//! Dashboard keys (see `api::dashboard`) are kept the same way, in their own
//! file (`dashboard-keys.json`) with their own prefix (`bsqd_`). They are
//! checked only on the dashboard routes, so a dashboard key never opens the
//! rest of the API, and a device token is never taken for one. Capture keys
//! (`capture-keys.json`, `bsqc_`, see `api::capture`) are the same again, for
//! the one address that adds a line to today's journal.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::Result;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Devices kept at most; pairing past this is refused.
const MAX_DEVICES: usize = 32;
/// `last_seen` is written to disk at most this often per device.
const TOUCH_EVERY_MS: i64 = 3600 * 1000;
const MAX_NAME_CHARS: usize = 64;

#[derive(Clone, Serialize, Deserialize)]
struct Device {
    id: String,
    name: String,
    created: i64,
    last_seen: i64,
}

/// What the device list shows (never the token or its hash).
#[derive(Serialize)]
pub struct DeviceInfo {
    pub id: String,
    pub name: String,
    pub created: i64,
    pub last_seen: i64,
}

pub struct Devices {
    file: PathBuf,
    /// What every token starts with: `bsq_` for devices, `bsqd_` for
    /// dashboard keys, `bsqc_` for capture keys.
    prefix: &'static str,
    /// Hex hash of (password, token) → device.
    map: Mutex<HashMap<String, Device>>,
    /// Held for a whole save (see `save`).
    saving: Mutex<()>,
}

fn hash(password: &str, token: &str) -> String {
    let mut h = Sha256::new();
    h.update(b"blockseq-device\0");
    h.update(password.as_bytes());
    h.update(b"\0");
    h.update(token.as_bytes());
    h.finalize().iter().fold(String::with_capacity(64), |mut out, b| {
        let _ = write!(out, "{b:02x}");
        out
    })
}

/// 244 random bits from two v4 UUIDs (the OS random source), as hex, with a
/// prefix so a leaked token is recognisable.
fn new_token(prefix: &str) -> String {
    format!("{prefix}{}{}", uuid::Uuid::new_v4().simple(), uuid::Uuid::new_v4().simple())
}

/// A device name as typed, trimmed to something sensible to show.
fn clean_name(name: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(MAX_NAME_CHARS).collect();
    let name = name.trim();
    if name.is_empty() { "Device".into() } else { name.to_string() }
}

impl Devices {
    /// Loads `devices.json` from the data folder. A missing or damaged file
    /// means no devices: each one pairs again, nothing else is lost.
    pub fn load(data_dir: &Path) -> Self {
        Self::load_file(data_dir.join("devices.json"), "bsq_")
    }

    /// Loads `dashboard-keys.json`: read-only keys for dashboards. A missing
    /// or damaged file means no keys; each dashboard gets a new one.
    pub fn load_dashboards(data_dir: &Path) -> Self {
        Self::load_file(data_dir.join("dashboard-keys.json"), "bsqd_")
    }

    /// Loads `capture-keys.json`: keys that only add a line to today's
    /// journal. A missing or damaged file means no keys.
    pub fn load_captures(data_dir: &Path) -> Self {
        Self::load_file(data_dir.join("capture-keys.json"), "bsqc_")
    }

    fn load_file(file: PathBuf, prefix: &'static str) -> Self {
        let map = std::fs::read_to_string(&file).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Devices { file, prefix, map: Mutex::new(map), saving: Mutex::new(()) }
    }

    /// Pairs a new device; returns its id and token (shown to the device once).
    pub fn pair(&self, password: &str, name: &str, now: i64) -> Result<(String, String)> {
        let mut map = self.map.lock();
        if map.len() >= MAX_DEVICES {
            anyhow::bail!("too many already; revoke one in Settings → Security first");
        }
        let token = new_token(self.prefix);
        let id = uuid::Uuid::new_v4().simple().to_string()[..12].to_string();
        map.insert(hash(password, &token), Device { id: id.clone(), name: clean_name(name), created: now, last_seen: now });
        Ok((id, token))
    }

    /// The device id when the token is a paired device. The second value
    /// says the file should be written (`last_seen` moved on by an hour).
    pub fn check(&self, password: &str, token: &str, now: i64) -> Option<(String, bool)> {
        if !token.starts_with(self.prefix) {
            return None;
        }
        let mut map = self.map.lock();
        let d = map.get_mut(&hash(password, token))?;
        let stale = now - d.last_seen >= TOUCH_EVERY_MS;
        d.last_seen = now;
        Some((d.id.clone(), stale))
    }

    pub fn list(&self) -> Vec<DeviceInfo> {
        let mut out: Vec<DeviceInfo> = self
            .map
            .lock()
            .values()
            .map(|d| DeviceInfo { id: d.id.clone(), name: d.name.clone(), created: d.created, last_seen: d.last_seen })
            .collect();
        out.sort_by_key(|d| std::cmp::Reverse(d.last_seen));
        out
    }

    /// Unpairs a device; false when no device has that id.
    pub fn revoke(&self, id: &str) -> bool {
        let mut map = self.map.lock();
        let before = map.len();
        map.retain(|_, d| d.id != id);
        map.len() != before
    }

    /// Writes the devices to disk: temp file (owner-only), fsync, rename.
    /// Saves run one at a time, so a snapshot taken before a revoke can't be
    /// renamed over the one taken after it (which would pair the device again
    /// on the next start), and two saves never share the temp file.
    pub fn save(&self) -> Result<()> {
        let _one_at_a_time = self.saving.lock();
        let json = serde_json::to_string(&*self.map.lock())?;
        crate::session::write_private(&self.file, &json)
    }
}

/// The token from `Authorization: Bearer <token>`, if any.
pub fn bearer(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers
        .get(axum::http::header::AUTHORIZATION)?
        .to_str()
        .ok()?
        .strip_prefix("Bearer ")
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.len() <= 128)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices_pair_check_revoke_and_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("bq-devices-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = Devices::load(&dir);
        let (id, token) = d.pair("pw", "  Pixel 9\n", 1).unwrap();
        assert!(token.starts_with("bsq_"));
        assert_eq!(d.check("pw", &token, 2).map(|c| c.0), Some(id.clone()));
        assert!(d.check("pw", "bsq_wrong", 2).is_none());
        assert_eq!(d.list()[0].name, "Pixel 9");
        d.save().unwrap();
        let text = std::fs::read_to_string(dir.join("devices.json")).unwrap();
        assert!(!text.contains(&token));
        let mode = std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(dir.join("devices.json")).unwrap().permissions());
        assert_eq!(mode & 0o777, 0o600);
        let again = Devices::load(&dir);
        assert!(again.check("pw", &token, 3).is_some());
        // A new password unpairs every device.
        assert!(again.check("new", &token, 3).is_none());
        assert!(again.revoke(&id));
        assert!(!again.revoke(&id));
        assert!(again.check("pw", &token, 4).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_dashboard_key_is_not_a_device_token_and_lives_in_its_own_file() {
        let dir = std::env::temp_dir().join(format!("bq-dash-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let devices = Devices::load(&dir);
        let dashboards = Devices::load_dashboards(&dir);
        let (_, key) = dashboards.pair("pw", "Homepage", 1).unwrap();
        let (_, token) = devices.pair("pw", "Phone", 1).unwrap();
        assert!(key.starts_with("bsqd_") && token.starts_with("bsq_") && !token.starts_with("bsqd_"));
        assert!(dashboards.check("pw", &key, 2).is_some());
        assert!(devices.check("pw", &key, 2).is_none(), "a dashboard key never works as a device");
        assert!(dashboards.check("pw", &token, 2).is_none(), "a device token never works as a dashboard key");
        dashboards.save().unwrap();
        devices.save().unwrap();
        assert!(!std::fs::read_to_string(dir.join("dashboard-keys.json")).unwrap().contains(&key));
        assert!(Devices::load_dashboards(&dir).check("pw", &key, 3).is_some(), "kept across a restart");
        assert!(Devices::load(&dir).check("pw", &key, 3).is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_capture_key_is_no_other_kind_of_key() {
        let dir = std::env::temp_dir().join(format!("bq-capture-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let (devices, dashboards, captures) = (Devices::load(&dir), Devices::load_dashboards(&dir), Devices::load_captures(&dir));
        let (_, key) = captures.pair("pw", "Homepage", 1).unwrap();
        let (_, dash) = dashboards.pair("pw", "Homepage", 1).unwrap();
        assert!(key.starts_with("bsqc_"));
        assert!(captures.check("pw", &key, 2).is_some());
        assert!(devices.check("pw", &key, 2).is_none() && dashboards.check("pw", &key, 2).is_none());
        assert!(captures.check("pw", &dash, 2).is_none(), "a dashboard key stays read-only");
        assert!(captures.check("new", &key, 2).is_none(), "a new password revokes it");
        captures.save().unwrap();
        assert!(!std::fs::read_to_string(dir.join("capture-keys.json")).unwrap().contains(&key));
        assert!(Devices::load_captures(&dir).check("pw", &key, 3).is_some(), "kept across a restart");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pairing_is_capped_and_bearer_is_parsed() {
        let dir = std::env::temp_dir();
        let d = Devices { file: dir.join("unused-devices.json"), prefix: "bsq_", map: Mutex::new(HashMap::new()), saving: Mutex::new(()) };
        for i in 0..MAX_DEVICES {
            d.pair("pw", &format!("d{i}"), 0).unwrap();
        }
        assert!(d.pair("pw", "one more", 0).is_err());
        let mut h = axum::http::HeaderMap::new();
        h.insert(axum::http::header::AUTHORIZATION, "Bearer bsq_abc".parse().unwrap());
        assert_eq!(bearer(&h), Some("bsq_abc"));
        h.insert(axum::http::header::AUTHORIZATION, "Basic eDp5".parse().unwrap());
        assert_eq!(bearer(&h), None);
    }
}
