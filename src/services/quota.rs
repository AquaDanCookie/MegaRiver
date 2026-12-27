//! Waits MEGA asked for, kept across restarts. Transfers that use the same service share
//! one wait.

use crate::config::{write_private, AppConfig};
use std::collections::HashMap;
use std::sync::Mutex;

/// Anonymous MEGA and MegaCrypter data over the direct connection.
pub const DIRECT: &str = "direct";

pub fn account_key(email: &str) -> String {
    format!("account:{}", email.to_lowercase())
}

pub fn now() -> i64 {
    chrono::Utc::now().timestamp()
}

pub struct Waits {
    until: Mutex<HashMap<String, i64>>,
}

impl Waits {
    fn path() -> std::path::PathBuf {
        AppConfig::data_dir().join("waits.json")
    }

    pub fn load() -> Self {
        let saved: HashMap<String, i64> = std::fs::read(Self::path())
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        let now = now();
        Self {
            until: Mutex::new(saved.into_iter().filter(|(_, t)| *t > now).collect()),
        }
    }

    fn save(map: &HashMap<String, i64>) {
        if let Ok(body) = serde_json::to_vec(map) {
            let _ = write_private(&Self::path(), &body);
        }
    }

    /// Holds `key` for `seconds`. A longer wait already in place is kept.
    pub fn hold(&self, key: &str, seconds: i64) -> i64 {
        let mut map = self.until.lock().unwrap();
        let until = now() + seconds.clamp(5, 7 * 24 * 3600);
        let entry = map.entry(key.to_string()).or_insert(until);
        *entry = until.max(*entry);
        let until = *entry;
        Self::save(&map);
        until
    }

    pub fn until(&self, key: &str) -> Option<i64> {
        let now = now();
        self.until
            .lock()
            .unwrap()
            .get(key)
            .copied()
            .filter(|t| *t > now)
    }

    pub fn clear(&self, key: &str) {
        let mut map = self.until.lock().unwrap();
        if map.remove(key).is_some() {
            Self::save(&map);
        }
    }
}
