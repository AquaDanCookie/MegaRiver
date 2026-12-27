pub mod scheduler;
pub mod upload;

use crate::mega::ResolvedMegaFile;
use crate::transfer::upload::UploadSpec;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum TransferKind {
    Download,
    Upload,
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

#[derive(Debug, Clone, Default)]
pub struct TransferControl {
    pub paused: Arc<AtomicBool>,
    pub cancelled: Arc<AtomicBool>,
    pub bytes_done: Arc<AtomicU64>,
    /// The part of `bytes_done` that was already there, so it doesn't count as speed.
    pub bytes_reused: Arc<AtomicU64>,
    /// Goes up each time the user or the stall watchdog asks for fresh connections.
    pub reconnects: Arc<AtomicU64>,
    /// Open data connections right now.
    pub connections: Arc<AtomicUsize>,
}

impl TransferControl {
    pub fn add_reused(&self, bytes: u64) {
        self.bytes_reused.fetch_add(bytes, Ordering::Relaxed);
        self.bytes_done.fetch_add(bytes, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    /// Waits while paused. Returns false once the transfer is cancelled.
    pub async fn ready(&self) -> bool {
        while self.is_paused() && !self.is_cancelled() {
            tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        }
        !self.is_cancelled()
    }
}

/// Why a queued transfer isn't starting yet, and when it will be tried again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wait {
    pub until: i64,
    pub reason: String,
}

/// How a transfer task ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    Done(String),
    Failed(String),
    Cancelled,
    /// Back into the queue until the wait is over.
    Wait(Wait),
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
    pub created_at: String,
    pub logs: Vec<String>,
    pub control: TransferControl,
    /// What the scheduler needs to start a download. `None` for uploads and streams, and
    /// for downloads restored from an older queue file until their link is resolved again.
    pub file: Option<ResolvedMegaFile>,
    pub upload: Option<UploadSpec>,
    /// Kept in the queue until the user starts it: frozen on arrival or held by hand.
    pub held: bool,
    pub wait: Option<Wait>,
    pub smart_proxy: bool,
    pub temp_dir: Option<PathBuf>,
    /// Video badges such as `2160p` and `HLG`.
    pub labels: Vec<String>,
    pub report: Option<String>,
    pub remote: Option<String>,
    pub public_link: Option<String>,
    last_sampled_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedTransferEntry {
    #[serde(default)]
    pub id: Option<Uuid>,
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
    #[serde(default)]
    pub upload: Option<UploadSpec>,
    #[serde(default)]
    pub held: bool,
    #[serde(default)]
    pub smart_proxy: bool,
    #[serde(default)]
    pub temp_dir: Option<PathBuf>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub report: Option<String>,
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub public_link: Option<String>,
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
            created_at: chrono::Local::now().format("%H:%M:%S").to_string(),
            logs: Vec::new(),
            control: TransferControl::default(),
            file: None,
            upload: None,
            held: false,
            wait: None,
            smart_proxy: false,
            temp_dir: None,
            labels: Vec::new(),
            report: None,
            remote: None,
            public_link: None,
            last_sampled_bytes: 0,
        }
    }

    /// Puts a transfer back in the queue with fresh pause/cancel flags. Finished blocks are
    /// found again when it starts.
    pub fn requeue(&mut self) {
        self.control = TransferControl::default();
        self.completed_bytes = 0;
        self.last_sampled_bytes = 0;
        self.speed_bps = 0;
        self.active_slots = 0;
        self.active_proxy = None;
        self.wait = None;
        self.status = TransferStatus::Queued;
    }

    pub fn to_saved(&self) -> SavedTransferEntry {
        SavedTransferEntry {
            id: Some(self.id),
            kind: self.kind,
            name: self.name.clone(),
            source: self.source.clone(),
            target_path: self.target_path.clone(),
            total_bytes: self.total_bytes,
            completed_bytes: self.completed_bytes,
            status: self.status.clone(),
            configured_slots: self.configured_slots,
            file: self.file.clone(),
            upload: self.upload.clone(),
            held: self.held,
            smart_proxy: self.smart_proxy,
            temp_dir: self.temp_dir.clone(),
            labels: self.labels.clone(),
            report: self.report.clone(),
            remote: self.remote.clone(),
            public_link: self.public_link.clone(),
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
        item.id = entry.id.unwrap_or(item.id);
        item.held = entry.held;
        item.smart_proxy = entry.smart_proxy;
        item.temp_dir = entry.temp_dir;
        item.labels = entry.labels;
        item.report = entry.report;
        item.remote = entry.remote;
        item.public_link = entry.public_link;
        item.upload = entry.upload;
        item.file = entry.file.map(|mut f| {
            // Download URLs expire; a fresh one is requested when the download starts.
            f.download_url = None;
            f
        });
        if entry.status.is_active() {
            // A transfer the user had paused waits for them again.
            item.held |= entry.status == TransferStatus::Paused;
            if item.kind == TransferKind::Upload && item.upload.is_none() {
                item.status =
                    TransferStatus::Failed("Queued by an older version. Add it again".into());
            }
            item.push_log("Restored from the previous session");
            return item;
        }
        item.completed_bytes = entry.completed_bytes;
        item.control
            .bytes_done
            .store(entry.completed_bytes, Ordering::Relaxed);
        item.status = entry.status;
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
        let received = current.saturating_sub(self.control.bytes_reused.load(Ordering::Relaxed));
        if self.status == TransferStatus::Running && dt_secs > 0.05 {
            let delta = received.saturating_sub(self.last_sampled_bytes);
            let now = delta as f64 / dt_secs;
            // Smooth bursts so the number stays readable.
            self.speed_bps = if self.speed_bps == 0 {
                now as u64
            } else {
                (self.speed_bps as f64 * 0.6 + now * 0.4) as u64
            };
        } else {
            self.speed_bps = 0;
        }
        self.last_sampled_bytes = received;
        self.active_slots = self.control.connections.load(Ordering::Relaxed);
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
                    TransferKind::Download => dl = dl.saturating_add(item.speed_bps),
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

    /// Active, completed, all and upload counts for the sidebar.
    pub fn counts(&self) -> (usize, usize, usize, usize) {
        let n = |f: fn(&TransferItem) -> bool| self.items.iter().filter(|i| f(i)).count();
        (
            n(|i| i.status.is_active()),
            n(|i| i.status == TransferStatus::Completed),
            self.items.len(),
            n(|i| i.kind == TransferKind::Upload),
        )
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

    /// Whether an unfinished download already fetches `file` to `target`.
    pub fn is_queued(&self, file: &ResolvedMegaFile, target: &Path) -> bool {
        self.items.iter().any(|i| {
            i.status.is_active()
                && i.target_path == target
                && i.file.as_ref().is_some_and(|f| {
                    f.size == file.size && f.file_key.to_raw() == file.file_key.to_raw()
                })
        })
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

    pub fn get(&self, id: Uuid) -> Option<&TransferItem> {
        self.items.iter().find(|i| i.id == id)
    }

    pub fn get_mut(&mut self, id: Uuid) -> Option<&mut TransferItem> {
        self.items.iter_mut().find(|i| i.id == id)
    }

    /// Moves a queued transfer to just before another one of the same kind.
    pub fn move_before(&mut self, id: Uuid, before: Uuid) {
        let (Some((queue, at)), Some((_, to))) = (self.queue_of(id), self.queue_of(before)) else {
            return;
        };
        if at == to || self.items[queue[at]].kind != self.items[queue[to]].kind {
            return;
        }
        let item = self.items.remove(queue[at]);
        let target = queue[to] - usize::from(at < to);
        self.items.insert(target, item);
    }

    pub fn to_saved(&self) -> Vec<SavedTransferEntry> {
        self.items.iter().map(TransferItem::to_saved).collect()
    }

    /// Bytes still to be uploaded to an account, which its free space must leave room for.
    pub fn reserved_for(&self, email: &str) -> u64 {
        self.items
            .iter()
            .filter(|i| i.status.is_active())
            .filter(|i| i.upload.as_ref().is_some_and(|u| u.account == email))
            .map(|i| i.total_bytes.saturating_sub(i.completed_bytes))
            .sum()
    }
}

pub fn count(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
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
    fn restored_blocks_are_progress_but_not_speed() {
        let mut item = TransferItem::new(
            TransferKind::Download,
            "a".into(),
            String::new(),
            PathBuf::from("/tmp/a"),
            1000,
            1,
        );
        item.status = TransferStatus::Running;
        item.control.add_reused(700);
        item.control.bytes_done.fetch_add(100, Ordering::Relaxed);
        item.sample_speed(1.0);
        assert_eq!((item.completed_bytes, item.speed_bps), (800, 100));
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
        s.move_before(id(&s, "c"), id(&s, "a"));
        assert_eq!(names(&s), ["done", "c", "a", "run", "b"]);
        s.move_before(id(&s, "c"), id(&s, "b"));
        assert_eq!(names(&s), ["done", "a", "run", "c", "b"]);
        s.move_to_bottom(id(&s, "c"));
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
        assert_eq!((restored.id, restored.held), (item.id, false));

        item.status = TransferStatus::Paused;
        assert!(TransferItem::from_saved(item.to_saved()).held);

        item.status = TransferStatus::Completed;
        let done = TransferItem::from_saved(item.to_saved());
        assert_eq!(done.status, TransferStatus::Completed);
    }
}
