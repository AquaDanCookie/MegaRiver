pub mod scheduler;

use crate::mega::ResolvedMegaFile;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferKind {
    Download,
    Upload,
    Stream,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferStatus {
    Queued,
    Running,
    Paused,
    Completed,
    Failed(String),
    Cancelled,
}

impl TransferStatus {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Paused)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Paused => "Paused",
            Self::Completed => "Completed",
            Self::Failed(_) => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TransferControl {
    pub paused: Arc<AtomicBool>,
    pub cancelled: Arc<AtomicBool>,
    pub bytes_done: Arc<AtomicU64>,
}

impl Default for TransferControl {
    fn default() -> Self {
        Self {
            paused: Arc::new(AtomicBool::new(false)),
            cancelled: Arc::new(AtomicBool::new(false)),
            bytes_done: Arc::new(AtomicU64::new(0)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct TransferItem {
    pub id: Uuid,
    pub kind: TransferKind,
    pub name: String,
    pub source: String,
    pub target_path: PathBuf,
    pub total_bytes: u64,
    pub completed_bytes: u64,
    pub speed_bps: u64,
    pub status: TransferStatus,
    pub active_slots: usize,
    pub configured_slots: usize,
    pub active_proxy: Option<String>,
    pub stream_url: Option<String>,
    pub created_at: String,
    pub logs: Vec<String>,
    pub control: TransferControl,
    /// What the scheduler needs to start a download. `None` for uploads and streams, and
    /// for downloads restored from an older queue file until their link is resolved again.
    pub file: Option<ResolvedMegaFile>,
    last_sampled_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedTransferEntry {
    pub kind: TransferKind,
    pub name: String,
    pub source: String,
    pub target_path: PathBuf,
    pub total_bytes: u64,
    pub completed_bytes: u64,
    pub status: TransferStatus,
    pub configured_slots: usize,
    #[serde(default)]
    pub file: Option<ResolvedMegaFile>,
}

impl TransferItem {
    pub fn new(
        kind: TransferKind,
        name: String,
        source: String,
        target_path: PathBuf,
        total_bytes: u64,
        configured_slots: usize,
    ) -> Self {
        Self {
            id: Uuid::new_v4(),
            kind,
            name,
            source,
            target_path,
            total_bytes,
            completed_bytes: 0,
            speed_bps: 0,
            status: TransferStatus::Queued,
            active_slots: 0,
            configured_slots,
            active_proxy: None,
            stream_url: None,
            created_at: chrono::Local::now().format("%H:%M:%S").to_string(),
            logs: Vec::new(),
            control: TransferControl::default(),
            file: None,
            last_sampled_bytes: 0,
        }
    }

    /// Puts a download back in the queue from the start, with fresh pause/cancel flags.
    pub fn requeue(&mut self) {
        self.control = TransferControl::default();
        self.completed_bytes = 0;
        self.last_sampled_bytes = 0;
        self.speed_bps = 0;
        self.active_slots = 0;
        self.active_proxy = None;
        self.status = TransferStatus::Queued;
    }

    pub fn to_saved(&self) -> SavedTransferEntry {
        SavedTransferEntry {
            kind: self.kind,
            name: self.name.clone(),
            source: self.source.clone(),
            target_path: self.target_path.clone(),
            total_bytes: self.total_bytes,
            completed_bytes: self.completed_bytes,
            status: self.status.clone(),
            configured_slots: self.configured_slots,
            file: self.file.clone(),
        }
    }

    pub fn from_saved(entry: SavedTransferEntry) -> Self {
        let mut item = Self::new(
            entry.kind,
            entry.name,
            entry.source,
            entry.target_path,
            entry.total_bytes,
            entry.configured_slots,
        );
        item.completed_bytes = entry.completed_bytes;
        item.control
            .bytes_done
            .store(entry.completed_bytes, Ordering::Relaxed);
        item.file = entry.file.map(|mut f| {
            // MEGA download URLs expire; a fresh one is requested when the download starts.
            if !f.is_megacrypter() {
                f.download_url = None;
            }
            f
        });
        if item.kind == TransferKind::Download && entry.status.is_active() {
            // Unfinished downloads go back in the queue and start over from the beginning.
            item.requeue();
            item.push_log("Restored from previous session, queued to start over");
            return item;
        }
        // Interrupted running transfers restore as Paused/Queued so user can resume cleanly.
        item.status = match entry.status {
            TransferStatus::Running => TransferStatus::Paused,
            other => other,
        };
        if item.status == TransferStatus::Paused {
            item.control.paused.store(true, Ordering::Relaxed);
        }
        item.push_log("Restored from previous session");
        item
    }

    pub fn progress(&self) -> f32 {
        if self.total_bytes == 0 {
            if self.status == TransferStatus::Completed {
                1.0
            } else {
                0.0
            }
        } else {
            (self.completed_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0) as f32
        }
    }

    pub fn eta_seconds(&self) -> Option<u64> {
        if self.speed_bps == 0 || self.completed_bytes >= self.total_bytes {
            return None;
        }
        Some((self.total_bytes - self.completed_bytes) / self.speed_bps)
    }

    pub fn push_log(&mut self, msg: impl Into<String>) {
        let ts = chrono::Local::now().format("%H:%M:%S");
        self.logs.push(format!("[{ts}] {}", msg.into()));
        if self.logs.len() > 200 {
            self.logs.drain(0..50);
        }
    }

    pub fn sample_speed(&mut self, dt_secs: f64) {
        let current = self.control.bytes_done.load(Ordering::Relaxed);
        self.completed_bytes = current.min(self.total_bytes.max(current));
        if self.status == TransferStatus::Running && dt_secs > 0.05 {
            let delta = self.completed_bytes.saturating_sub(self.last_sampled_bytes);
            self.speed_bps = (delta as f64 / dt_secs) as u64;
        } else {
            self.speed_bps = 0;
        }
        self.last_sampled_bytes = self.completed_bytes;
    }
}

#[derive(Debug)]
pub struct TransferStore {
    pub items: Vec<TransferItem>,
    pub speed_history_bps: VecDeque<u64>,
    pub total_download_bps: u64,
    pub total_upload_bps: u64,
}

impl Default for TransferStore {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            speed_history_bps: VecDeque::from(vec![0; 60]),
            total_download_bps: 0,
            total_upload_bps: 0,
        }
    }
}

impl TransferStore {
    pub fn tick_telemetry(&mut self, dt_secs: f64) {
        let mut dl = 0u64;
        let mut ul = 0u64;
        for item in &mut self.items {
            item.sample_speed(dt_secs);
            if item.status == TransferStatus::Running {
                match item.kind {
                    TransferKind::Download | TransferKind::Stream => {
                        dl = dl.saturating_add(item.speed_bps)
                    }
                    TransferKind::Upload => ul = ul.saturating_add(item.speed_bps),
                }
            }
        }
        self.total_download_bps = dl;
        self.total_upload_bps = ul;
        self.speed_history_bps.push_back(dl.saturating_add(ul));
        while self.speed_history_bps.len() > 60 {
            self.speed_history_bps.pop_front();
        }
    }

    pub fn counts(&self) -> (usize, usize, usize, usize, usize) {
        let active = self.items.iter().filter(|i| i.status.is_active()).count();
        let completed = self
            .items
            .iter()
            .filter(|i| i.status == TransferStatus::Completed)
            .count();
        let uploads = self
            .items
            .iter()
            .filter(|i| i.kind == TransferKind::Upload)
            .count();
        let streams = self
            .items
            .iter()
            .filter(|i| i.kind == TransferKind::Stream)
            .count();
        (active, completed, self.items.len(), uploads, streams)
    }

    /// Positions of the queued transfers of the same kind as `id`, in queue order, and
    /// where `id` sits among them. Moves only reorder this queue, so finished and running
    /// transfers never shift around.
    fn queue_of(&self, id: Uuid) -> Option<(Vec<usize>, usize)> {
        let kind = self.items.iter().find(|i| i.id == id)?.kind;
        let queue: Vec<usize> = (0..self.items.len())
            .filter(|&p| {
                self.items[p].kind == kind && self.items[p].status == TransferStatus::Queued
            })
            .collect();
        let at = queue.iter().position(|&p| self.items[p].id == id)?;
        Some((queue, at))
    }

    pub fn move_up(&mut self, id: Uuid) {
        if let Some((queue, at)) = self.queue_of(id) {
            if at > 0 {
                self.items.swap(queue[at], queue[at - 1]);
            }
        }
    }

    pub fn move_down(&mut self, id: Uuid) {
        if let Some((queue, at)) = self.queue_of(id) {
            if at + 1 < queue.len() {
                self.items.swap(queue[at], queue[at + 1]);
            }
        }
    }

    pub fn move_to_top(&mut self, id: Uuid) {
        if let Some((queue, at)) = self.queue_of(id) {
            if at > 0 {
                let item = self.items.remove(queue[at]);
                self.items.insert(queue[0], item);
            }
        }
    }

    pub fn move_to_bottom(&mut self, id: Uuid) {
        if let Some((queue, at)) = self.queue_of(id) {
            let last = *queue.last().unwrap();
            if queue[at] != last {
                let item = self.items.remove(queue[at]);
                // `last` shifted down by one when the item above it was removed.
                self.items.insert(last, item);
            }
        }
    }

    /// First and last queued transfer of each kind, for greying out move buttons.
    pub fn queue_ends(&self, kind: TransferKind) -> (Option<Uuid>, Option<Uuid>) {
        let mut queued = self
            .items
            .iter()
            .filter(|i| i.kind == kind && i.status == TransferStatus::Queued);
        let first = queued.next().map(|i| i.id);
        let last = queued.last().map(|i| i.id).or(first);
        (first, last)
    }

    pub fn save_to_disk(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let entries: Vec<SavedTransferEntry> = self
            .items
            .iter()
            .filter(|i| i.kind != TransferKind::Stream)
            .map(TransferItem::to_saved)
            .collect();
        let body = serde_json::to_string_pretty(&entries).map_err(|e| e.to_string())?;
        std::fs::write(path, body).map_err(|e| e.to_string())
    }

    pub fn load_from_disk(&mut self, path: &Path) {
        if let Ok(raw) = std::fs::read_to_string(path) {
            if let Ok(entries) = serde_json::from_str::<Vec<SavedTransferEntry>>(&raw) {
                self.items = entries.into_iter().map(TransferItem::from_saved).collect();
            }
        }
    }
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.1} {}", UNITS[idx])
    }
}

pub fn format_speed(bps: u64) -> String {
    if bps == 0 {
        "0 B/s".into()
    } else {
        format!("{}/s", format_bytes(bps))
    }
}

pub fn format_eta(secs: Option<u64>) -> String {
    match secs {
        None => "-".into(),
        Some(s) if s < 60 => format!("{s}s"),
        Some(s) if s < 3600 => format!("{}m {:02}s", s / 60, s % 60),
        Some(s) => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store_with(statuses: &[(&str, TransferStatus)]) -> TransferStore {
        let mut store = TransferStore::default();
        for (name, status) in statuses {
            let mut item = TransferItem::new(
                TransferKind::Download,
                name.to_string(),
                String::new(),
                PathBuf::from(name),
                1,
                1,
            );
            item.status = status.clone();
            store.items.push(item);
        }
        store
    }

    fn names(store: &TransferStore) -> Vec<&str> {
        store.items.iter().map(|i| i.name.as_str()).collect()
    }

    fn id(store: &TransferStore, name: &str) -> Uuid {
        store.items.iter().find(|i| i.name == name).unwrap().id
    }

    #[test]
    fn moves_reorder_only_the_queue() {
        use TransferStatus::*;
        let mut s = store_with(&[
            ("done", Completed),
            ("a", Queued),
            ("run", Running),
            ("b", Queued),
            ("c", Queued),
        ]);
        // Up skips over the running download to the previous queued one.
        s.move_up(id(&s, "b"));
        assert_eq!(names(&s), ["done", "b", "run", "a", "c"]);
        s.move_down(id(&s, "b"));
        assert_eq!(names(&s), ["done", "a", "run", "b", "c"]);
        s.move_to_top(id(&s, "c"));
        assert_eq!(names(&s), ["done", "c", "a", "run", "b"]);
        s.move_to_bottom(id(&s, "c"));
        assert_eq!(names(&s), ["done", "a", "run", "b", "c"]);
        // Already at an end: nothing moves.
        s.move_up(id(&s, "a"));
        s.move_down(id(&s, "c"));
        s.move_to_bottom(id(&s, "c"));
        assert_eq!(names(&s), ["done", "a", "run", "b", "c"]);
        assert_eq!(
            s.queue_ends(TransferKind::Download),
            (Some(id(&s, "a")), Some(id(&s, "c")))
        );
    }

    #[test]
    fn unfinished_downloads_restore_into_the_queue() {
        let mut item = TransferItem::new(
            TransferKind::Download,
            "x".into(),
            String::new(),
            PathBuf::from("x"),
            100,
            6,
        );
        item.completed_bytes = 40;
        item.status = TransferStatus::Running;
        let restored = TransferItem::from_saved(item.to_saved());
        assert_eq!(restored.status, TransferStatus::Queued);
        assert_eq!(restored.completed_bytes, 0);
        assert!(!restored.control.paused.load(Ordering::Relaxed));

        item.status = TransferStatus::Completed;
        let done = TransferItem::from_saved(item.to_saved());
        assert_eq!(done.status, TransferStatus::Completed);
    }
}
