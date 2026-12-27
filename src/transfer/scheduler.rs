//! Starts queued transfers in list order and settles them when they end: history, joining
//! downloaded parts, deleting uploaded originals and automation.

use crate::mega::downloader::{run_download, DownloadJob};
use crate::mega::uploader::{run_upload, UploadJob};
use crate::services::automation::Event;
use crate::services::history::{HistoryEntry, HistoryKind, Outcome};
use crate::services::log::Area;
use crate::services::quota::{account_key, now, DIRECT};
use crate::services::{desktop, Core, UiEvent};
use crate::transfer::upload::{modified_secs, Source, UploadSpec};
use crate::transfer::{End, TransferItem, TransferKind, TransferStatus, Wait};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use uuid::Uuid;

/// Uploaded parts per split original, so it is deleted only once every part is safe.
type PartCounts = HashMap<String, HashSet<u32>>;

static ENDING: Mutex<()> = Mutex::new(());

/// What finished since the queue was last empty.
#[derive(Default)]
struct Run {
    downloads: usize,
    uploads: usize,
    problems: usize,
}

struct Scheduler {
    core: Arc<Core>,
    /// Transfers with a running task, paused ones included: a paused transfer keeps its
    /// place, so pausing everything does not start the rest of the queue.
    started: Mutex<HashSet<Uuid>>,
    run: Mutex<Run>,
}

pub async fn run(core: Arc<Core>) {
    let me = Arc::new(Scheduler {
        core,
        started: Mutex::default(),
        run: Mutex::default(),
    });
    loop {
        me.start_next();
        me.check_drained();
        tokio::select! {
            _ = me.core.woken() => {}
            _ = tokio::time::sleep(Duration::from_millis(500)) => {}
        }
    }
}

/// Topmost queued transfers of a kind that can start now.
pub fn pick_next(
    items: &[TransferItem],
    kind: TransferKind,
    started: &HashSet<Uuid>,
    max_parallel: usize,
    now: i64,
) -> Vec<Uuid> {
    let running = items
        .iter()
        .filter(|i| i.kind == kind && started.contains(&i.id))
        .count();
    items
        .iter()
        .filter(|i| {
            i.kind == kind
                && i.status == TransferStatus::Queued
                && !i.held
                && (i.file.is_some() || i.upload.is_some())
                && i.wait.as_ref().is_none_or(|w| w.until <= now)
                && !started.contains(&i.id)
        })
        .take(max_parallel.max(1).saturating_sub(running))
        .map(|i| i.id)
        .collect()
}

/// A wait MEGA imposed on everything this transfer would use.
fn shared_wait(core: &Core, item: &TransferItem) -> Option<Wait> {
    if let Some(u) = &item.upload {
        let until = core.waits.until(&account_key(&u.account))?;
        return Some(Wait {
            until,
            reason: "MEGA asked this account to wait".into(),
        });
    }
    let file = item.file.as_ref()?;
    if let (Some(email), false) = (&file.account, file.is_megacrypter()) {
        let until = core.waits.until(&account_key(email))?;
        return Some(Wait {
            until,
            reason: format!("The transfer quota of {email} is used up"),
        });
    }
    let smart = &core.cfg().smart_proxy;
    if item.smart_proxy && smart.enabled && (smart.force_smart_proxy || smart.auto_rotate_on_509) {
        return None;
    }
    Some(Wait {
        until: core.waits.until(DIRECT)?,
        reason: "MEGA's free transfer quota is used up".into(),
    })
}

impl Scheduler {
    fn start_next(self: &Arc<Self>) {
        let cfg = self.core.cfg();
        let mut store = self.core.store.write().unwrap();
        let mut started = self.started.lock().unwrap();
        for (kind, limit) in [
            (TransferKind::Download, cfg.max_concurrent_downloads),
            (TransferKind::Upload, cfg.max_concurrent_uploads),
        ] {
            for id in pick_next(&store.items, kind, &started, limit, now()) {
                let Some(item) = store.get_mut(id) else {
                    continue;
                };
                if let Some(wait) = shared_wait(&self.core, item) {
                    item.wait = Some(wait);
                    continue;
                }
                item.requeue();
                item.status = TransferStatus::Running;
                item.push_log("Started");
                started.insert(id);
                let me = Arc::clone(self);
                if let Some(file) = item.file.clone() {
                    item.configured_slots = cfg.slots_per_download;
                    let job = DownloadJob {
                        id,
                        file,
                        dest: item.target_path.clone(),
                        temp_dir: item.temp_dir.clone(),
                        smart_proxy: item.smart_proxy,
                        slots: cfg.slots_per_download,
                        control: item.control.clone(),
                    };
                    tokio::spawn(async move {
                        let end = run_download(Arc::clone(&me.core), job).await;
                        me.settle(id, end);
                    });
                } else if let Some(spec) = item.upload.clone() {
                    let job = UploadJob {
                        id,
                        spec,
                        control: item.control.clone(),
                    };
                    tokio::spawn(async move {
                        let end = run_upload(Arc::clone(&me.core), job).await;
                        me.settle(id, end);
                    });
                }
            }
        }
    }

    fn settle(self: &Arc<Self>, id: Uuid, end: End) {
        self.started.lock().unwrap().remove(&id);
        let kind = self.core.store.read().unwrap().get(id).map(|i| i.kind);
        {
            let mut run = self.run.lock().unwrap();
            match (&end, kind) {
                (End::Done(_), Some(TransferKind::Upload)) => run.uploads += 1,
                (End::Done(_), _) => run.downloads += 1,
                (End::Failed(_) | End::Cancelled, _) => run.problems += 1,
                (End::Wait(_), _) => {}
            }
        }
        self.core.finish_transfer(id, end);
        self.core.wake();
    }

    fn check_drained(&self) {
        let (downloading, uploading) = {
            let store = self.core.store.read().unwrap();
            let busy = |kind| {
                store
                    .items
                    .iter()
                    .any(|i| i.kind == kind && i.status.is_active())
            };
            (busy(TransferKind::Download), busy(TransferKind::Upload))
        };
        let mut run = self.run.lock().unwrap();
        if !downloading && run.downloads > 0 {
            self.core.trigger(Event::Downloads);
        }
        if !uploading && run.uploads > 0 {
            self.core.trigger(Event::Uploads);
        }
        let finished = run.downloads + run.uploads;
        if downloading || uploading {
            // Each direction reports once per run, but failures count until both are idle.
            if !downloading {
                run.downloads = 0;
            }
            if !uploading {
                run.uploads = 0;
            }
            return;
        }
        if finished + run.problems == 0 {
            return;
        }
        let clean = run.problems == 0;
        if clean {
            self.core.trigger(Event::Transfers);
        }
        let text = match run.problems {
            0 => format!("{finished} finished"),
            p => format!("{finished} finished, {p} failed or cancelled"),
        };
        *run = Run::default();
        drop(run);
        let cfg = self.core.cfg();
        if cfg.desktop.notifications {
            desktop::notify(Arc::clone(&self.core), "Transfers finished", text);
        }
        let idle = self.core.jobs.lock().unwrap().is_empty();
        if cfg.desktop.exit_when_done && clean && idle {
            self.core.emit(UiEvent::Exit);
        }
    }
}

impl Core {
    /// Applies the result of a transfer to the list, the history and the disk.
    pub fn finish_transfer(self: &Arc<Self>, id: Uuid, end: End) {
        let cfg = self.cfg();
        let item = {
            let mut store = self.store.write().unwrap();
            let Some(item) = store.get_mut(id) else {
                return;
            };
            let area = match item.kind {
                TransferKind::Upload => Area::Upload,
                _ => Area::Download,
            };
            let keep = match item.kind {
                TransferKind::Upload => cfg.uploads.keep_finished,
                _ => cfg.downloads.keep_finished,
            };
            match &end {
                End::Wait(wait) => {
                    self.log.add(area, format!("Waiting: until {}", wait.until));
                    item.push_log(wait.reason.clone());
                    let done = item.completed_bytes;
                    item.requeue();
                    item.completed_bytes = done;
                    item.wait = Some(wait.clone());
                    return;
                }
                End::Done(text) => {
                    item.status = TransferStatus::Completed;
                    item.completed_bytes = item.total_bytes;
                    item.push_log(text.clone());
                    self.log.add(area, "Finished");
                }
                End::Failed(e) => {
                    item.status = TransferStatus::Failed(e.clone());
                    item.push_log(e.clone());
                    self.log.add(area, "Failed");
                }
                End::Cancelled => {
                    item.status = TransferStatus::Cancelled;
                    item.push_log("Cancelled");
                    self.log.add(area, "Cancelled");
                }
            }
            item.speed_bps = 0;
            let item = item.clone();
            // Cancelling takes a transfer off the list, like MegaBasterd's X. It stays in
            // the history, where it can be retried.
            let keep = keep && end != End::Cancelled;
            if !keep {
                store.items.retain(|i| i.id != id);
            }
            item
        };
        // Parts can end at the same moment, and only one of them may see the set complete.
        let _one_at_a_time = ENDING.lock().unwrap();
        self.history.add(history_entry(&item));
        if item.status == TransferStatus::Completed {
            match (&item.file, &item.upload) {
                (Some(_), _) if cfg.downloads.auto_join => self.join_if_complete(&item.target_path),
                (_, Some(spec)) => self.clean_up_source(spec),
                _ => {}
            }
        }
        self.repaint();
    }

    /// Cancels transfers. Queued ones have no task, so they are settled right here.
    pub fn cancel_transfers(self: &Arc<Self>, ids: &[Uuid]) {
        let mut idle = Vec::new();
        {
            let store = self.store.read().unwrap();
            for item in store.items.iter().filter(|i| ids.contains(&i.id)) {
                item.control
                    .cancelled
                    .store(true, std::sync::atomic::Ordering::Relaxed);
                if item.status == TransferStatus::Queued {
                    idle.push(item.id);
                }
            }
        }
        for id in idle {
            if !self.cfg().downloads.keep_blocks_on_cancel {
                if let Some(e) = self.store.read().unwrap().get(id).map(history_entry) {
                    discard_partial(&e);
                }
            }
            self.finish_transfer(id, End::Cancelled);
        }
        self.wake();
    }

    /// Joins a downloaded set once history shows every part was saved in this folder.
    fn join_if_complete(self: &Arc<Self>, path: &std::path::Path) {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return;
        };
        let Some((base, _, count)) = crate::tools::parse_part_name(name) else {
            return;
        };
        if count < 2 {
            return;
        }
        let saved: HashSet<PathBuf> = {
            let entries = self.history.entries.read().unwrap();
            entries
                .iter()
                .filter(|e| e.kind == HistoryKind::Download && e.outcome == Outcome::Completed)
                .map(|e| e.path.clone())
                .collect()
        };
        let complete = (1..=count)
            .map(|n| path.with_file_name(format!("{base}.part{n}-{count}")))
            .all(|p| saved.contains(&p) && p.is_file());
        if complete && !path.with_file_name(base).exists() {
            let core = Arc::clone(self);
            let (path, delete) = (path.to_path_buf(), self.cfg().downloads.auto_join_delete);
            tokio::spawn(async move { core.join_files(path, None, delete).await });
        }
    }

    /// Joins parts in the background, showing progress and recording the result.
    pub async fn join_files(
        self: Arc<Self>,
        any: PathBuf,
        output: Option<PathBuf>,
        delete: bool,
    ) -> Result<crate::tools::Joined, String> {
        use crate::tools::Checksum;
        let guard = self.job("Joining parts");
        let job = Arc::clone(&guard.job);
        let source = any.clone();
        let result = tokio::task::spawn_blocking(move || {
            crate::tools::join_parts(&any, output.as_deref(), delete, &mut |done, total| {
                job.set_label(format!("Joining parts: {}%", done * 100 / total.max(1)));
                !job.is_cancelled()
            })
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        let mut entry = match &result {
            Ok(j) => HistoryEntry::new(
                HistoryKind::Join,
                if j.checksum == Checksum::Mismatch {
                    Outcome::Failed
                } else {
                    Outcome::Completed
                },
                j.path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into(),
                j.bytes,
                j.path.clone(),
            ),
            Err(_) => HistoryEntry::new(
                HistoryKind::Join,
                Outcome::Failed,
                source
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into(),
                0,
                source,
            ),
        };
        entry.detail = match &result {
            Ok(j) => match j.checksum {
                Checksum::Matches => "SHA-1 checksum matches".into(),
                Checksum::Missing => "No checksum file to compare with".into(),
                Checksum::Mismatch => "SHA-1 checksum does not match. The parts were kept".into(),
            },
            Err(e) => e.clone(),
        };
        if entry.outcome == Outcome::Failed {
            self.fail(format!("{}: {}", entry.name, entry.detail));
        }
        self.history.add(entry);
        result
    }

    /// Deletes an uploaded original if the user asked for it and it hasn't changed.
    fn clean_up_source(&self, spec: &UploadSpec) {
        let Source::File {
            path,
            modified,
            part,
            ..
        } = &spec.source
        else {
            if let (Source::Folder { root, files, dirs }, true) = (&spec.source, spec.delete_source)
            {
                delete_uploaded_folder(root, files, dirs);
            }
            return;
        };
        if !spec.delete_source {
            return;
        }
        if let Some((n, count)) = part {
            let key = format!("{}:{}", spec.batch, path.display());
            let mut counts: PartCounts = self.vault.load("upload-parts").unwrap_or_default();
            let done = counts.entry(key.clone()).or_default();
            done.insert(*n);
            let complete = done.len() == *count as usize;
            if complete {
                counts.remove(&key);
            }
            let _ = self.vault.save("upload-parts", &counts);
            if !complete {
                return;
            }
        }
        if std::fs::metadata(path).is_ok_and(|m| modified_secs(&m) == *modified) {
            let _ = std::fs::remove_file(path);
        }
    }

    /// Puts a failed or cancelled result back in the queue as a new attempt.
    pub fn retry_history(&self, id: Uuid) -> Result<(), String> {
        let entry = self.history.get(id).ok_or("This entry no longer exists")?;
        let mut item = if let Some(file) = entry.file {
            if self.store.read().unwrap().is_queued(&file, &entry.path) {
                return Err(format!("\"{}\" is already in the queue", entry.name));
            }
            let mut item = TransferItem::new(
                TransferKind::Download,
                entry.name,
                entry.link,
                entry.path,
                file.size,
                self.cfg().slots_per_download,
            );
            item.smart_proxy = self.cfg().smart_proxy.enabled;
            item.temp_dir = entry.temp_dir;
            item.file = Some(crate::mega::ResolvedMegaFile {
                download_url: None,
                ..file
            });
            item
        } else if let Some(mut spec) = entry.upload {
            refresh_source(&mut spec)?;
            let mut item = upload_item(spec);
            // The same id lets the new attempt continue from the saved progress.
            item.id = entry.transfer.unwrap_or(item.id);
            item
        } else {
            return Err("This entry has nothing to retry".into());
        };
        item.labels = entry.labels;
        item.push_log("Retried from the history");
        self.store.write().unwrap().items.push(item);
        self.wake();
        Ok(())
    }
}

/// Accepts the file as it is now, as long as it still exists with the same size.
fn refresh_source(spec: &mut UploadSpec) -> Result<(), String> {
    if let Source::File {
        path,
        offset,
        len,
        modified,
        ..
    } = &mut spec.source
    {
        let meta = std::fs::metadata(&*path)
            .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
        if meta.len() < *offset + *len {
            return Err(format!("{} is smaller than before", path.display()));
        }
        *modified = modified_secs(&meta);
    }
    Ok(())
}

/// Deletes only what was uploaded and is unchanged. Folders go last and only when empty.
fn delete_uploaded_folder(
    root: &std::path::Path,
    files: &[crate::transfer::upload::TreeFile],
    dirs: &[String],
) {
    for f in files {
        let path = root.join(&f.rel);
        let same = std::fs::metadata(&path)
            .is_ok_and(|m| m.len() == f.size && modified_secs(&m) == f.modified);
        if same {
            let _ = std::fs::remove_file(path);
        }
    }
    let mut dirs: Vec<&String> = dirs.iter().collect();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.len()));
    for d in dirs {
        let _ = std::fs::remove_dir(root.join(d));
    }
    let _ = std::fs::remove_dir(root);
}

/// Removes unfinished download data that belongs to a history entry.
pub fn discard_partial(entry: &HistoryEntry) {
    if let (Some(file), true) = (&entry.file, entry.outcome != Outcome::Completed) {
        let dir =
            crate::mega::downloader::workspace_dir(file, &entry.path, entry.temp_dir.as_deref());
        crate::mega::downloader::discard_idle_workspace(&dir);
    }
}

pub fn upload_item(spec: UploadSpec) -> TransferItem {
    let mut item = TransferItem::new(
        TransferKind::Upload,
        spec.name.clone(),
        match &spec.source {
            Source::Import { .. } => "Public MEGA link".into(),
            Source::Text { .. } => "Generated by MegaRiver".into(),
            _ => spec.local_path().display().to_string(),
        },
        spec.local_path(),
        spec.size(),
        1,
    );
    item.upload = Some(spec);
    item
}

pub fn history_entry(item: &TransferItem) -> HistoryEntry {
    let kind = match item.kind {
        TransferKind::Upload => HistoryKind::Upload,
        _ => HistoryKind::Download,
    };
    let outcome = match item.status {
        TransferStatus::Completed => Outcome::Completed,
        TransferStatus::Failed(_) => Outcome::Failed,
        _ => Outcome::Cancelled,
    };
    let mut e = HistoryEntry::new(
        kind,
        outcome,
        item.name.clone(),
        item.total_bytes,
        item.target_path.clone(),
    );
    if let TransferStatus::Failed(text) = &item.status {
        e.detail = text.clone();
    }
    e.transfer = Some(item.id);
    e.temp_dir = item.temp_dir.clone();
    e.file = item.file.clone();
    e.upload = item.upload.clone();
    e.link = item
        .file
        .as_ref()
        .map(|f| f.source_link.clone())
        .unwrap_or_default();
    e.account = item
        .upload
        .as_ref()
        .map(|u| u.account.clone())
        .or_else(|| item.file.as_ref()?.account.clone());
    e.remote = item.remote.clone();
    e.public_link = item.public_link.clone();
    e.labels = item.labels.clone();
    e
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mega::ResolvedMegaFile;

    fn download(name: &str, status: TransferStatus) -> TransferItem {
        let mut item = TransferItem::new(
            TransferKind::Download,
            name.into(),
            String::new(),
            PathBuf::from(name),
            1,
            1,
        );
        item.status = status;
        item.file = Some(ResolvedMegaFile {
            name: name.into(),
            size: 1,
            ..Default::default()
        });
        item
    }

    fn pick(items: &[TransferItem], started: &[usize], max: usize) -> Vec<String> {
        let started = started.iter().map(|i| items[*i].id).collect();
        pick_next(items, TransferKind::Download, &started, max, 1000)
            .iter()
            .map(|id| items.iter().find(|i| i.id == *id).unwrap().name.clone())
            .collect()
    }

    #[test]
    fn starts_the_topmost_queued_downloads_up_to_the_limit() {
        use TransferStatus::*;
        let items = vec![
            download("done", Completed),
            download("a", Queued),
            download("b", Queued),
            download("c", Queued),
        ];
        assert_eq!(pick(&items, &[], 2), ["a", "b"]);
        // One slot taken by a running download: only one more starts, and it skips the
        // download that is already started.
        assert_eq!(pick(&items, &[1], 2), ["b"]);
        assert!(pick(&items, &[1, 2], 2).is_empty());
    }

    #[test]
    fn skips_held_waiting_and_unresolved_downloads() {
        let mut items: Vec<TransferItem> = ["held", "waiting", "over", "no link", "ready"]
            .iter()
            .map(|n| download(n, TransferStatus::Queued))
            .collect();
        items[0].held = true;
        for (i, until) in [(1, 2000), (2, 500)] {
            items[i].wait = Some(Wait {
                until,
                reason: String::new(),
            });
        }
        items[3].file = None;
        assert_eq!(pick(&items, &[], 9), ["over", "ready"]);
    }

    /// Ends every transfer at the same moment, each on its own thread.
    fn finish_together(core: &Arc<Core>, items: Vec<TransferItem>) {
        let ids: Vec<Uuid> = items.iter().map(|i| i.id).collect();
        core.store.write().unwrap().items.extend(items);
        let start = std::sync::Barrier::new(ids.len());
        let runtime = tokio::runtime::Handle::current();
        std::thread::scope(|s| {
            for id in ids {
                let (start, runtime) = (&start, &runtime);
                s.spawn(move || {
                    let _guard = runtime.enter();
                    start.wait();
                    core.finish_transfer(id, End::Done(String::new()));
                });
            }
        });
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn parts_that_end_together_are_all_counted() {
        let core = Core::for_tests("http://127.0.0.1:1").await;
        let dir = std::env::temp_dir().join(format!("megariver_together_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for round in 0..20 {
            let path = dir.join(format!("up{round}.bin"));
            std::fs::write(&path, [0; 6]).unwrap();
            let modified = modified_secs(&std::fs::metadata(&path).unwrap());
            let batch = Uuid::new_v4();
            let part = |n: u32| {
                upload_item(UploadSpec {
                    account: String::new(),
                    base: None,
                    remote_dir: String::new(),
                    name: format!("part{n}"),
                    source: Source::File {
                        path: path.clone(),
                        offset: n as u64 - 1,
                        len: 1,
                        modified,
                        part: Some((n, 6)),
                    },
                    public_link: false,
                    previews: false,
                    delete_source: true,
                    batch,
                })
            };
            finish_together(&core, (1..=5).map(part).collect());
            assert!(path.exists(), "round {round}: deleted before the last part");
            finish_together(&core, vec![part(6)]);
            assert!(!path.exists(), "round {round}: a part was not counted");
        }

        for round in 0..20 {
            let part = |n: u32| {
                let mut item = download(&format!("down{round}.part{n}-4"), TransferStatus::Running);
                item.target_path = dir.join(&item.name);
                std::fs::write(&item.target_path, [n as u8]).unwrap();
                item
            };
            finish_together(&core, (1..=4).map(part).collect());
        }
        let joins = || {
            let entries = core.history.entries.read().unwrap();
            let joins = entries.iter().filter(|e| e.kind == HistoryKind::Join);
            joins.map(|e| e.outcome).collect::<Vec<_>>()
        };
        for _ in 0..500 {
            if joins().len() >= 20 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(joins(), vec![Outcome::Completed; 20]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn joins_a_set_after_its_last_part_and_retries_from_history() {
        let core = Core::for_tests("http://127.0.0.1:1").await;
        let dir = std::env::temp_dir().join(format!("megariver_join_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for n in 1..=2 {
            let mut item = download(&format!("f.bin.part{n}-2"), TransferStatus::Running);
            item.target_path = dir.join(&item.name);
            std::fs::write(&item.target_path, [n as u8; 3]).unwrap();
            let id = item.id;
            core.store.write().unwrap().items.push(item);
            core.finish_transfer(id, End::Done(String::new()));
        }
        for _ in 0..200 {
            tokio::time::sleep(Duration::from_millis(10)).await;
            if core.history.entries.read().unwrap()[0].kind == HistoryKind::Join {
                break;
            }
        }
        assert_eq!(
            std::fs::read(dir.join("f.bin")).unwrap(),
            [1, 1, 1, 2, 2, 2]
        );
        assert!(!dir.join("f.bin.part1-2").exists());

        let mut item = download("x", TransferStatus::Running);
        item.temp_dir = Some(dir.clone());
        let id = item.id;
        core.store.write().unwrap().items.push(item);
        core.cancel_transfers(&[id]);
        core.finish_transfer(id, End::Cancelled);
        assert!(core.store.read().unwrap().get(id).is_none());
        let entry = core.history.entries.read().unwrap()[0].clone();
        assert_eq!(entry.outcome, Outcome::Cancelled);
        core.retry_history(entry.id).unwrap();
        let store = core.store.read().unwrap();
        let again = store.items.last().unwrap();
        assert_eq!(
            (again.name.as_str(), &again.temp_dir),
            ("x", &Some(dir.clone()))
        );
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
