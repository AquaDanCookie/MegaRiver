//! Final results of transfers and file operations, kept until the user clears them.

use crate::mega::ResolvedMegaFile;
use crate::services::vault::Vault;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::RwLock;
use uuid::Uuid;

const LIMIT: usize = 20_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HistoryKind {
    Download,
    Upload,
    Split,
    Join,
}

impl HistoryKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Download => "Download",
            Self::Upload => "Upload",
            Self::Split => "Split",
            Self::Join => "Join",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Completed,
    Failed,
    Cancelled,
}

impl Outcome {
    pub fn label(self) -> &'static str {
        match self {
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: Uuid,
    pub time: i64,
    pub kind: HistoryKind,
    pub outcome: Outcome,
    pub name: String,
    pub bytes: u64,
    /// Saved file for downloads, source for uploads.
    pub path: PathBuf,
    #[serde(default)]
    pub detail: String,
    /// Original link of a download.
    #[serde(default)]
    pub link: String,
    #[serde(default)]
    pub file: Option<ResolvedMegaFile>,
    #[serde(default)]
    pub account: Option<String>,
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub public_link: Option<String>,
    /// Video badges such as `2160p` and `Dolby Vision`.
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub deleted_remotely: bool,
    #[serde(default)]
    pub upload: Option<crate::transfer::upload::UploadSpec>,
    #[serde(default)]
    pub temp_dir: Option<PathBuf>,
    /// Id of the transfer, which names its saved upload progress.
    #[serde(default)]
    pub transfer: Option<Uuid>,
}

impl HistoryEntry {
    pub fn new(
        kind: HistoryKind,
        outcome: Outcome,
        name: String,
        bytes: u64,
        path: PathBuf,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            time: crate::services::quota::now(),
            kind,
            outcome,
            name,
            bytes,
            path,
            detail: String::new(),
            link: String::new(),
            file: None,
            account: None,
            remote: None,
            public_link: None,
            labels: Vec::new(),
            deleted_remotely: false,
            upload: None,
            temp_dir: None,
            transfer: None,
        }
    }

    /// Link to copy: the public link of an upload or the original of a download.
    pub fn copyable_link(&self) -> Option<String> {
        let link = self
            .public_link
            .clone()
            .or_else(|| Some(self.link.clone()).filter(|l| !l.is_empty()))?;
        Some(format!("{}{link}", label_prefix(&self.labels)))
    }
}

/// `[2160p] [Dolby Vision] ` in front of copied links.
pub fn label_prefix(labels: &[String]) -> String {
    labels.iter().map(|l| format!("[{l}] ")).collect()
}

#[derive(Default)]
pub struct History {
    /// Newest first.
    pub entries: RwLock<Vec<HistoryEntry>>,
    dirty: AtomicBool,
}

impl History {
    pub fn load(&self, vault: &Vault) {
        if let Some(saved) = vault.load::<Vec<HistoryEntry>>("history") {
            let mut entries = self.entries.write().unwrap();
            let fresh = std::mem::replace(&mut *entries, saved);
            entries.splice(0..0, fresh);
        }
    }

    pub fn add(&self, entry: HistoryEntry) {
        let mut entries = self.entries.write().unwrap();
        entries.insert(0, entry);
        entries.truncate(LIMIT);
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub fn update(&self, id: Uuid, change: impl FnOnce(&mut HistoryEntry)) {
        if let Some(e) = self
            .entries
            .write()
            .unwrap()
            .iter_mut()
            .find(|e| e.id == id)
        {
            change(e);
            self.dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn get(&self, id: Uuid) -> Option<HistoryEntry> {
        self.entries
            .read()
            .unwrap()
            .iter()
            .find(|e| e.id == id)
            .cloned()
    }

    pub fn remove(&self, ids: &[Uuid]) {
        self.entries
            .write()
            .unwrap()
            .retain(|e| !ids.contains(&e.id));
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub fn save_if_changed(&self, vault: &Vault) {
        if self.dirty.swap(false, Ordering::Relaxed)
            && vault
                .save("history", &*self.entries.read().unwrap())
                .is_err()
        {
            self.dirty.store(true, Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copied_links_carry_video_labels() {
        let mut e = HistoryEntry::new(
            HistoryKind::Upload,
            Outcome::Completed,
            "a.mkv".into(),
            1,
            PathBuf::new(),
        );
        assert_eq!(e.copyable_link(), None);
        e.public_link = Some("https://mega.nz/file/x#y".into());
        e.labels = vec!["2160p".into(), "HLG".into()];
        assert_eq!(
            e.copyable_link().unwrap(),
            "[2160p] [HLG] https://mega.nz/file/x#y"
        );
    }
}
