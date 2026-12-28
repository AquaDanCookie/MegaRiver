//! One password-protected file with the whole profile: settings, accounts, queue, history,
//! automation and proxy results. Downloaded data is not part of it.

use super::vault::{open_with, password_key, seal_with};
use super::Core;
use crate::config::{write_private, AppConfig, RemoteProxySource};
use crate::transfer::{SavedTransferEntry, TransferKind};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

const MAGIC: &[u8] = b"MRBACK01";
const MAX_SIZE: u64 = 512 * 1024 * 1024;
const RECORDS: [&str; 6] = [
    "accounts",
    "automation",
    "history",
    "queue",
    "proxies",
    "upload-parts",
];

#[derive(Serialize, Deserialize)]
struct Profile {
    config: AppConfig,
    records: BTreeMap<String, Value>,
}

/// A backup made on Windows has folders that mean nothing on Linux, and the other way
/// round. Those fall back to the folders in use here.
fn adopt_paths(new: &mut AppConfig, here: &AppConfig, records: &mut BTreeMap<String, Value>) {
    if !new.download_dir.is_absolute() {
        new.download_dir = here.download_dir.clone();
    }
    new.downloads.temp_dir.take_if(|d| !d.is_absolute());
    new.downloads.watch_folder.take_if(|d| !d.is_absolute());
    let Some(queue) = records.get_mut("queue") else {
        return;
    };
    let Ok(mut entries) = serde_json::from_value::<Vec<SavedTransferEntry>>(queue.clone()) else {
        return;
    };
    for e in &mut entries {
        e.temp_dir.take_if(|d| !d.is_absolute());
        if let (TransferKind::Download, false, Some(file)) =
            (e.kind, e.target_path.is_absolute(), &e.file)
        {
            e.target_path = new.download_dir.join(file.relative_path());
        }
    }
    if let Ok(changed) = serde_json::to_value(entries) {
        *queue = changed;
    }
}

impl Core {
    pub fn export_profile(&self, path: &Path, password: &str) -> Result<(), String> {
        if self.vault.is_locked() {
            return Err("Unlock the vault first".into());
        }
        if password.chars().count() < 8 {
            return Err("Use at least 8 characters for the backup password".into());
        }
        self.save_state();
        let records = RECORDS
            .iter()
            .filter_map(|r| Some((r.to_string(), self.vault.load::<Value>(r)?)))
            .collect();
        let profile = Profile {
            config: (*self.cfg()).clone(),
            records,
        };
        let plain = serde_json::to_vec(&profile).map_err(|e| e.to_string())?;
        let salt: [u8; 16] = rand::random();
        let mut out = MAGIC.to_vec();
        out.extend(salt);
        out.extend(seal_with(&password_key(password, &salt)?, &plain));
        write_private(path, &out)
    }

    /// Replaces the profile with a backup. Existing proxies and lists are kept and merged.
    /// The caller must close the app afterwards so nothing overwrites the result.
    pub fn import_profile(self: &Arc<Self>, path: &Path, password: &str) -> Result<(), String> {
        if self.vault.is_locked() {
            return Err("Unlock the vault first".into());
        }
        let meta = std::fs::metadata(path).map_err(|e| format!("Could not read the file: {e}"))?;
        if meta.len() > MAX_SIZE {
            return Err("The file is too large to be a backup".into());
        }
        let raw = std::fs::read(path).map_err(|e| format!("Could not read the file: {e}"))?;
        let body = raw
            .strip_prefix(MAGIC)
            .ok_or("This is not a MegaRiver backup")?;
        let (salt, sealed) = body.split_at_checked(16).ok_or("The backup is damaged")?;
        let plain = open_with(&password_key(password, salt)?, sealed)
            .ok_or("Wrong backup password, or the file is damaged")?;
        let mut profile: Profile =
            serde_json::from_slice(&plain).map_err(|e| format!("The backup is damaged: {e}"))?;

        let here = self.cfg();
        let (new, old) = (&mut profile.config, &here);
        for p in &old.smart_proxy.manual_proxies {
            if !new.smart_proxy.manual_proxies.contains(p) {
                new.smart_proxy.manual_proxies.push(p.clone());
            }
        }
        let mut sources: Vec<RemoteProxySource> = old.smart_proxy.remote_sources.clone();
        for s in std::mem::take(&mut new.smart_proxy.remote_sources) {
            if sources.iter().all(|o| o.url != s.url) {
                sources.push(s);
            }
        }
        new.smart_proxy.remote_sources = sources;
        for p in &old.general_proxy.profiles {
            new.general_proxy.profiles.retain(|n| n.name != p.name);
            new.general_proxy.profiles.push(p.clone());
        }
        // Folders and permissions from another machine need a fresh look.
        new.downloads.watch_enabled = false;
        new.downloads.allow_group_access = false;
        adopt_paths(new, old, &mut profile.records);

        // Frozen first, so the regular save can't write over what is being restored.
        self.freeze_state();
        let write = || {
            for name in RECORDS {
                match profile.records.get(name) {
                    Some(v) => self.vault.save(name, v)?,
                    None => self.vault.remove(name),
                }
            }
            profile.config.save()
        };
        let result = write();
        if result.is_err() {
            self.loaded.store(true, Ordering::Relaxed);
        }
        result
    }

    /// Deletes local accounts, and with `everything` the whole profile. Files on MEGA and
    /// downloads are untouched.
    pub fn reset_profile(&self, everything: bool) -> Result<(), String> {
        for email in self.accounts.emails() {
            self.accounts.remove(&self.vault, &email);
        }
        self.vault.remove("accounts");
        self.freeze_state();
        if !everything {
            return Ok(());
        }
        let dir = AppConfig::data_dir();
        for entry in std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            // Only files MegaRiver writes, in case the folder holds something else.
            let ours = name.ends_with(".sealed")
                || ["config.json", "vault.key", "waits.json", "megariver.log"]
                    .contains(&name.as_str());
            if ours {
                std::fs::remove_file(entry.path()).map_err(|e| e.to_string())?;
            }
        }
        let _ = std::fs::remove_dir_all(dir.join("folders"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::services::automation::{Event, Rule};

    #[test]
    fn folders_from_another_system_are_replaced() {
        let foreign = if cfg!(windows) {
            "/home/me/Downloads"
        } else {
            r"C:\Users\me\Downloads"
        };
        let dir = std::env::temp_dir();
        let here = AppConfig {
            download_dir: dir.clone(),
            ..Default::default()
        };
        let mut new = AppConfig {
            download_dir: foreign.into(),
            ..Default::default()
        };
        new.downloads.temp_dir = Some(foreign.into());
        let entry = |target: std::path::PathBuf| {
            let mut item = crate::transfer::TransferItem::new(
                TransferKind::Download,
                "a.txt".into(),
                String::new(),
                target,
                1,
                1,
            );
            item.file = Some(crate::mega::ResolvedMegaFile {
                name: "a.txt".into(),
                folder_path: vec!["Shared".into()],
                ..Default::default()
            });
            item.to_saved()
        };
        let queue = [entry(foreign.into()), entry(dir.join("kept.txt"))];
        let mut records =
            BTreeMap::from([("queue".to_string(), serde_json::to_value(queue).unwrap())]);
        adopt_paths(&mut new, &here, &mut records);
        assert_eq!(
            (new.download_dir, new.downloads.temp_dir),
            (dir.clone(), None)
        );
        let queue: Vec<SavedTransferEntry> =
            serde_json::from_value(records.remove("queue").unwrap()).unwrap();
        assert_eq!(queue[0].target_path, dir.join("Shared").join("a.txt"));
        assert_eq!(queue[1].target_path, dir.join("kept.txt"));
    }

    #[tokio::test]
    async fn a_backup_restores_accounts_and_merges_proxies() {
        let core = Core::for_tests("http://127.0.0.1:1").await;
        core.accounts
            .import(&[("a@example.com".into(), "pw".into())], false, false);
        core.automation
            .save(&core.vault, [(Event::Quota, Rule::default())].into())
            .unwrap();
        let mut cfg = (*core.cfg()).clone();
        cfg.smart_proxy.manual_proxies = vec!["10.0.0.1:80".into()];
        cfg.downloads.watch_enabled = true;
        core.set_cfg(cfg.clone());
        let file = std::env::temp_dir().join(format!("megariver_{}.mrbackup", std::process::id()));
        assert!(core.export_profile(&file, "short").is_err());
        core.export_profile(&file, "good password").unwrap();
        assert!(!String::from_utf8_lossy(&std::fs::read(&file).unwrap()).contains("example.com"));

        core.accounts.remove(&core.vault, "a@example.com");
        core.save_state();
        cfg.smart_proxy.manual_proxies = vec!["10.0.0.2:80".into()];
        core.set_cfg(cfg);
        assert!(core.import_profile(&file, "wrong password").is_err());
        core.import_profile(&file, "good password").unwrap();
        let restored = AppConfig::load();
        assert_eq!(
            restored.smart_proxy.manual_proxies,
            ["10.0.0.1:80", "10.0.0.2:80"]
        );
        assert!(!restored.downloads.watch_enabled);
        core.accounts.load(&core.vault);
        assert!(core
            .accounts
            .get("a@example.com")
            .unwrap()
            .password
            .is_some());
        core.vault.remove("accounts");
        let _ = std::fs::remove_file(AppConfig::config_path());
        let _ = std::fs::remove_file(file);
    }
}
