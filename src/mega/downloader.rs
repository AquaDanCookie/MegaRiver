//! Resumable downloads. Data arrives in MEGA's MAC chunks, and each finished chunk is
//! recorded with its MAC. After a restart the saved chunks are checked again and only the
//! missing ones are requested. The whole file's MAC is verified before it is published.

use crate::config::ProxyScope;
use crate::mega::api::ApiError;
use crate::mega::containers::megacrypter_url;
use crate::mega::crypto::{apply_file_ctr, chunk_end, chunk_mac, meta_mac};
use crate::mega::{fetch_download_url, ResolvedMegaFile};
use crate::proxy::{
    build_download_client, classify_error, display_url, error_chain, short_failure, Outcome,
};
use crate::services::automation::Event;
use crate::services::log::Area;
use crate::services::quota::{account_key, now, DIRECT};
use crate::services::Core;
use crate::tools::{rename_new, unused_path};
use crate::transfer::{End, TransferControl, Wait};
use futures_util::StreamExt;
use reqwest::Client;
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Requests grow from 2.5 MB to 20 MB, as in MegaBasterd: small files still spread over
/// several slots and big ones need few requests.
const STEP: u64 = 128 * 1024 * 20;
const MAX_REQUEST: u64 = STEP * 8;
/// Direct-connection failures in a row, without any progress, before giving up.
const MAX_STRIKES: usize = 30;
const RECEIPT: usize = 24;

#[derive(Clone)]
pub struct DownloadJob {
    pub id: Uuid,
    pub file: ResolvedMegaFile,
    pub dest: PathBuf,
    pub temp_dir: Option<PathBuf>,
    pub smart_proxy: bool,
    pub slots: usize,
    pub control: TransferControl,
}

/// Folder holding a download's unfinished data, derived from the file and destination so
/// adding the same link again finds it.
pub fn workspace_dir(file: &ResolvedMegaFile, dest: &Path, temp: Option<&Path>) -> PathBuf {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(file.file_key.to_raw());
    h.update(file.size.to_le_bytes());
    h.update(dest.as_os_str().as_encoded_bytes());
    let id: String = h.finalize()[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    temp.or(dest.parent())
        .unwrap_or(Path::new("."))
        .join(format!(".megariver-{id}"))
}

/// Removes unfinished data, touching only files this module creates.
pub fn discard_workspace(dir: &Path) {
    for name in ["data", "receipts"] {
        let _ = std::fs::remove_file(dir.join(name));
    }
    let _ = std::fs::remove_dir(dir);
}

/// Like `discard_workspace`, but leaves data a running download is using.
pub fn discard_idle_workspace(dir: &Path) {
    if let Ok(Some(_lock)) = lock_folder(dir) {
        discard_workspace(dir);
    }
}

/// Locks an unfinished download's folder until the returned file closes, so two transfers
/// never write to the same blocks. `None` means another one has it.
fn lock_folder(dir: &Path) -> std::io::Result<Option<File>> {
    let lock = match File::open(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    match lock.try_lock() {
        // Some network drives cannot lock folders. Downloading still works there.
        Ok(()) | Err(std::fs::TryLockError::Error(_)) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
    }
    // The previous owner may have finished and removed the folder in between.
    let current = std::fs::symlink_metadata(dir).is_ok_and(|now| {
        lock.metadata()
            .is_ok_and(|m| (m.ino(), m.dev()) == (now.ino(), now.dev()))
    });
    Ok(current.then_some(lock))
}

/// A file inside a locked folder. The lock lasts until the final write is done.
struct Guarded {
    file: File,
    _lock: Arc<File>,
}

impl std::ops::Deref for Guarded {
    type Target = File;

    fn deref(&self) -> &File {
        &self.file
    }
}

struct Workspace {
    dir: PathBuf,
    data: Arc<Guarded>,
    receipts: Arc<Guarded>,
    macs: BTreeMap<u64, [u8; 16]>,
}

impl Workspace {
    fn open(dir: PathBuf, allow_group: bool) -> Result<Self, String> {
        // A transfer that just stopped may need a moment to finish its last write.
        for _ in 0..30 {
            if let Some(ws) = Self::try_open(&dir, allow_group)? {
                return Ok(ws);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("Another transfer is already downloading this file to the same folder".into())
    }

    fn try_open(dir: &Path, allow_group: bool) -> Result<Option<Self>, String> {
        let fail = |e: std::io::Error| format!("Could not use the temporary folder: {e}");
        if !dir.exists() {
            std::fs::DirBuilder::new()
                .mode(0o700)
                .create(dir)
                .map_err(fail)?;
        }
        let meta = std::fs::symlink_metadata(dir).map_err(fail)?;
        if !meta.is_dir() {
            return Err("The temporary folder is not a folder".into());
        }
        // Inherited rules can add group access. Try to take it away before refusing.
        if meta.mode() & 0o070 != 0 && meta.mode() & 0o007 == 0 && !allow_group {
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
            if std::fs::metadata(dir).map_err(fail)?.mode() & 0o070 != 0 {
                let _ = std::fs::remove_dir(dir);
                return Err(
                    "Other members of the group can read this folder. Allow it under \
                     Settings, Downloads, or choose another temporary folder"
                        .into(),
                );
            }
        }
        let Some(lock) = lock_folder(dir).map_err(fail)?.map(Arc::new) else {
            return Ok(None);
        };
        let open = |name: &str| {
            let file = File::options()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(dir.join(name))
                .map_err(fail)?;
            Ok::<_, String>(Arc::new(Guarded {
                file,
                _lock: Arc::clone(&lock),
            }))
        };
        Ok(Some(Self {
            data: open("data")?,
            receipts: open("receipts")?,
            macs: BTreeMap::new(),
            dir: dir.to_path_buf(),
        }))
    }

    /// Reads the receipts and keeps the chunks whose data still matches.
    fn restore(
        &mut self,
        file: &ResolvedMegaFile,
        control: &TransferControl,
    ) -> Result<(), String> {
        let mut raw = Vec::new();
        (&self.receipts.file)
            .read_to_end(&mut raw)
            .map_err(|e| format!("Disk read failed: {e}"))?;
        let mut buf = Vec::new();
        for r in raw.chunks_exact(RECEIPT) {
            if control.is_cancelled() {
                return Ok(());
            }
            let start = u64::from_le_bytes(r[..8].try_into().unwrap());
            let mac: [u8; 16] = r[8..].try_into().unwrap();
            if start >= file.size || self.macs.contains_key(&start) {
                continue;
            }
            buf.resize((chunk_end(start, file.size) - start) as usize, 0);
            if self.data.read_exact_at(&mut buf, start).is_ok()
                && chunk_mac(&file.file_key, &buf) == mac
            {
                self.macs.insert(start, mac);
                control.add_reused(buf.len() as u64);
            }
        }
        // Rewrite so a torn or outdated tail can't shift later records.
        let mut clean = Vec::with_capacity(self.macs.len() * RECEIPT);
        for (start, mac) in &self.macs {
            clean.extend(start.to_le_bytes());
            clean.extend(mac);
        }
        self.receipts
            .set_len(0)
            .and_then(|_| self.receipts.write_all_at(&clean, 0))
            .map_err(|e| format!("Disk write failed: {e}"))
    }
}

/// Byte ranges still to fetch, each made of whole MAC chunks.
pub fn missing_ranges(size: u64, have: &BTreeMap<u64, [u8; 16]>) -> Vec<(u64, u64)> {
    let mut out: Vec<(u64, u64)> = Vec::new();
    let mut pos = 0;
    let mut limit = STEP;
    while pos < size {
        let end = chunk_end(pos, size);
        if !have.contains_key(&pos) {
            match out.last_mut() {
                Some(last) if last.1 == pos && end - last.0 <= limit => last.1 = end,
                _ => {
                    if !out.is_empty() {
                        limit = (limit + STEP).min(MAX_REQUEST);
                    }
                    out.push((pos, end));
                }
            }
        }
        pos = end;
    }
    out
}

/// Why a request stopped before its range was complete.
#[derive(Debug)]
enum Fault {
    Stopped,
    Reconnect,
    Slow,
    Quota(i64),
    Rate(i64),
    /// The temporary address no longer works: the status and which renewal it was.
    Expired(u16, u64),
    Http(u16),
    Network(String),
    Disk(String),
}

struct Shared {
    core: Arc<Core>,
    job: DownloadJob,
    data: Arc<Guarded>,
    receipts: Arc<Guarded>,
    receipt_pos: Mutex<u64>,
    macs: Mutex<BTreeMap<u64, [u8; 16]>>,
    /// Reversed, so popping yields the start of the file first.
    work: Mutex<Vec<(u64, u64)>>,
    /// Current address and how many times it was renewed.
    url: tokio::sync::Mutex<(u64, String)>,
    end: Mutex<Option<End>>,
    stopped: AtomicBool,
    strikes: AtomicUsize,
    /// Until when this job avoids the direct connection.
    direct_hold: AtomicI64,
    leases: AtomicUsize,
    last_data: AtomicI64,
}

impl Shared {
    fn finish(&self, end: End) {
        self.end.lock().unwrap().get_or_insert(end);
        self.stopped.store(true, Ordering::Relaxed);
    }

    fn running(&self) -> bool {
        !self.stopped.load(Ordering::Relaxed) && !self.job.control.is_cancelled()
    }

    fn log(&self, text: impl Into<String>) {
        push_log(&self.core, self.job.id, text);
    }

    fn uses_direct_quota(&self) -> bool {
        self.job.file.account.is_none() || self.job.file.is_megacrypter()
    }
}

fn push_log(core: &Core, id: Uuid, text: impl Into<String>) {
    if let Some(item) = core.store.write().unwrap().get_mut(id) {
        item.push_log(text);
    }
}

/// Gets a fresh download address.
async fn fetch_url(core: &Arc<Core>, file: &ResolvedMegaFile) -> Result<String, End> {
    let failed = |e: String| End::Failed(e);
    if file.is_megacrypter() {
        let host = url::Url::parse(&file.source_link)
            .ok()
            .and_then(|u| u.host_str().map(str::to_string))
            .unwrap_or_default();
        let trusted = core.cfg().downloads.megacrypter_hosts.contains(&host);
        let sid = match &file.account {
            Some(email) if trusted => {
                let open = core.with_account(email).await.map_err(failed)?;
                open.session.api.sid.clone()
            }
            _ => None,
        };
        let http = core.http(ProxyScope::Downloads).map_err(failed)?;
        return megacrypter_url(&http, file, sid.as_deref())
            .await
            .map_err(failed);
    }
    let api = core.api(ProxyScope::Downloads).map_err(failed)?;
    let api = match &file.account {
        Some(email) => match core.open_account(email, None).await {
            Ok(open) => api.with_sid(open.session.api.sid.clone()),
            Err(e) => {
                if e == crate::services::accounts::OpenError::CodeRequired {
                    core.emit(crate::services::UiEvent::AskCode(email.clone(), false));
                }
                return Err(End::Wait(Wait {
                    until: now() + 3600,
                    reason: format!("Waiting for {email}: {e}"),
                }));
            }
        },
        None => api,
    };
    fetch_download_url(&api, file).await.map_err(|e| match e {
        // Congestion and rate limits pass; the queue tries again.
        ApiError::Code(-3 | -4 | -18) | ApiError::Http(_) | ApiError::Network(_) => {
            End::Wait(Wait {
                until: now() + 60,
                reason: e.to_string(),
            })
        }
        e => End::Failed(e.to_string()),
    })
}

pub async fn run_download(core: Arc<Core>, job: DownloadJob) -> End {
    if job.control.is_cancelled() {
        return End::Cancelled;
    }
    let cfg = core.cfg();
    if let Some(temp) = &job.temp_dir {
        if !temp.is_dir() {
            return End::Failed(format!(
                "The temporary folder {} is not available. Reconnect it and retry",
                temp.display()
            ));
        }
    }
    let Some(parent) = job.dest.parent().map(Path::to_path_buf) else {
        return End::Failed("The destination has no folder".into());
    };
    if let Err(e) = std::fs::create_dir_all(&parent) {
        return End::Failed(format!("Could not create {}: {e}", parent.display()));
    }

    let dir = workspace_dir(&job.file, &job.dest, job.temp_dir.as_deref());
    let (file, control) = (job.file.clone(), job.control.clone());
    let allow_group = cfg.downloads.allow_group_access;
    let opened = tokio::task::spawn_blocking(move || {
        let mut ws = Workspace::open(dir, allow_group)?;
        ws.restore(&file, &control)?;
        Ok::<_, String>(ws)
    })
    .await;
    let ws = match opened {
        Ok(Ok(ws)) => ws,
        Ok(Err(e)) => return End::Failed(e),
        Err(e) => return End::Failed(e.to_string()),
    };
    let reused: u64 = job.control.bytes_done.load(Ordering::Relaxed);
    if reused > 0 {
        let text = format!(
            "Continuing with {} already on disk",
            crate::transfer::format_bytes(reused)
        );
        push_log(&core, job.id, text);
    }

    let mut ranges = missing_ranges(job.file.size, &ws.macs);
    ranges.reverse();
    let url = if ranges.is_empty() {
        String::new()
    } else {
        match job.file.download_url.clone() {
            Some(u) => u.trim_end_matches('/').to_string(),
            None => match fetch_url(&core, &job.file).await {
                Ok(u) => u,
                Err(end) => return end,
            },
        }
    };

    let shared = Arc::new(Shared {
        data: Arc::clone(&ws.data),
        receipts: Arc::clone(&ws.receipts),
        receipt_pos: Mutex::new((ws.macs.len() * RECEIPT) as u64),
        macs: Mutex::new(ws.macs),
        work: Mutex::new(ranges),
        url: tokio::sync::Mutex::new((0, url)),
        end: Mutex::new(None),
        stopped: AtomicBool::new(false),
        strikes: AtomicUsize::new(0),
        direct_hold: AtomicI64::new(0),
        leases: AtomicUsize::new(0),
        last_data: AtomicI64::new(now()),
        core: Arc::clone(&core),
        job: job.clone(),
    });
    let watchdog = tokio::spawn(watch_for_stalls(Arc::clone(&shared)));
    // A slot that gives a range back may be the last one running, so start another round
    // until nothing is left.
    while shared.running() && !shared.work.lock().unwrap().is_empty() {
        let count = job
            .slots
            .clamp(1, 16)
            .min(shared.work.lock().unwrap().len());
        let slots: Vec<_> = (0..count)
            .map(|_| tokio::spawn(Slot::run(Arc::clone(&shared))))
            .collect();
        for s in slots {
            let _ = s.await;
        }
    }
    watchdog.abort();
    if let Some(item) = core.store.write().unwrap().get_mut(job.id) {
        item.active_proxy = None;
    }

    if job.control.is_cancelled() {
        if !cfg.downloads.keep_blocks_on_cancel {
            discard_workspace(&ws.dir);
        }
        return End::Cancelled;
    }
    if let Some(end) = shared.end.lock().unwrap().take() {
        return end;
    }

    let macs = std::mem::take(&mut *shared.macs.lock().unwrap());
    if cfg.verify_file_mac
        && meta_mac(&job.file.file_key.aes_key, macs.values()) != job.file.file_key.meta_mac
    {
        discard_workspace(&ws.dir);
        return End::Failed(
            "MEGA's integrity check failed, so the data was discarded. Retry to download it again"
                .into(),
        );
    }
    let (dir, dest) = (ws.dir.clone(), job.dest.clone());
    let data = Arc::clone(&ws.data);
    let size = job.file.size;
    match tokio::task::spawn_blocking(move || publish(&dir, &data, size, &dest)).await {
        Ok(Ok(path)) => {
            job.control.bytes_done.store(size, Ordering::Relaxed);
            if let Some(item) = core.store.write().unwrap().get_mut(job.id) {
                item.target_path = path.clone();
            }
            End::Done(format!("Saved to {}", path.display()))
        }
        Ok(Err(e)) => End::Failed(e),
        Err(e) => End::Failed(e.to_string()),
    }
}

/// Moves the finished data to its destination, never replacing an existing file.
fn publish(dir: &Path, data: &File, size: u64, dest: &Path) -> Result<PathBuf, String> {
    let fail = |e: std::io::Error| format!("Could not save the finished file: {e}");
    // A resumed workspace could hold trailing bytes from an interrupted write.
    data.set_len(size).map_err(fail)?;
    data.sync_all().map_err(fail)?;
    let source = dir.join("data");
    for _ in 0..100 {
        let target = unused_path(dest);
        match rename_new(&source, &target) {
            Ok(()) => {
                discard_workspace(dir);
                return Ok(target);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                // Another drive: copy next to the destination first, so an interrupted copy
                // never looks like the finished file.
                let parent = target.parent().unwrap_or(Path::new("."));
                let staged = parent.join(format!(".megariver-{}.copy", Uuid::new_v4()));
                let copied = std::fs::copy(&source, &staged)
                    .and_then(|_| File::open(&staged)?.sync_all())
                    .and_then(|_| rename_new(&staged, &target));
                if let Err(e) = copied {
                    let _ = std::fs::remove_file(&staged);
                    if e.kind() == std::io::ErrorKind::AlreadyExists {
                        continue;
                    }
                    return Err(fail(e));
                }
                discard_workspace(dir);
                return Ok(target);
            }
            Err(e) => return Err(fail(e)),
        }
    }
    Err("Could not find a free file name in the destination".into())
}

/// Asks for new connections when nothing has arrived for the configured time.
async fn watch_for_stalls(shared: Arc<Shared>) {
    loop {
        tokio::time::sleep(Duration::from_secs(10)).await;
        let cfg = shared.core.cfg();
        if shared.job.control.is_paused() {
            shared.last_data.store(now(), Ordering::Relaxed);
            continue;
        }
        let quiet = now() - shared.last_data.load(Ordering::Relaxed);
        if cfg.downloads.reconnect_stalled
            && quiet >= cfg.downloads.stall_minutes.max(1) as i64 * 60
        {
            shared.last_data.store(now(), Ordering::Relaxed);
            shared.log("No data for a while, reconnecting");
            shared.core.add_log(
                Area::Download,
                format!("Stalled for {quiet}s, reconnecting"),
            );
            shared
                .job
                .control
                .reconnects
                .fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// How a slot reaches MEGA's storage servers.
#[derive(Clone, PartialEq)]
enum Route {
    /// Directly, or through the general proxy.
    Direct(Option<String>),
    Smart(String),
}

struct Slot {
    shared: Arc<Shared>,
    route: Option<Route>,
    client: Option<Client>,
    /// The proxy to skip when choosing the next one.
    avoid: Option<String>,
    last_handoff: Instant,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.release(Outcome::Cancelled);
    }
}

impl Slot {
    async fn run(shared: Arc<Shared>) {
        let mut slot = Self {
            shared,
            route: None,
            client: None,
            avoid: None,
            last_handoff: Instant::now(),
        };
        while slot.shared.running() && slot.shared.job.control.ready().await {
            let Some((start, end)) = slot.shared.work.lock().unwrap().pop() else {
                return;
            };
            if !slot.choose_route() {
                slot.shared.work.lock().unwrap().push((start, end));
                return;
            }
            let mut pos = start;
            let began = Instant::now();
            let result = slot.fetch(&mut pos, end).await;
            if pos > start {
                slot.shared.strikes.store(0, Ordering::Relaxed);
            }
            if pos < end {
                slot.shared.work.lock().unwrap().push((pos, end));
            }
            match result {
                Ok(()) => slot.report_success(pos - start, began.elapsed()),
                Err(fault) => {
                    if !slot.handle(fault).await {
                        return;
                    }
                }
            }
        }
    }

    fn release(&mut self, outcome: Outcome) {
        if let Some(Route::Smart(url)) = self.route.take() {
            self.shared.leases.fetch_sub(1, Ordering::Relaxed);
            self.shared
                .core
                .proxies
                .write()
                .unwrap()
                .release(&url, outcome);
        }
        self.client = None;
    }

    fn report_success(&mut self, bytes: u64, took: Duration) {
        let Some(Route::Smart(url)) = &self.route else {
            return;
        };
        // A speed limit would make every proxy look slow.
        let millis = if self.shared.core.down.is_limited() {
            0
        } else {
            took.as_millis() as u64
        };
        let outcome = Outcome::Completed { bytes, millis };
        let rotate = {
            let mut pool = self.shared.core.proxies.write().unwrap();
            pool.report(url, outcome);
            pool.cfg.rotate_after_success && pool.has_idle_spare()
        };
        if rotate {
            self.avoid = Some(url.clone());
            self.release(Outcome::Cancelled);
        }
    }

    /// Picks direct or a proxy. Returns false when this slot has nothing to use.
    fn choose_route(&mut self) -> bool {
        let shared = Arc::clone(&self.shared);
        let cfg = shared.core.cfg();
        let smart = shared.job.smart_proxy && cfg.smart_proxy.enabled && shared.uses_direct_quota();
        let held = shared.direct_hold.load(Ordering::Relaxed) > now()
            || (cfg.smart_proxy.auto_rotate_on_509 && shared.core.waits.until(DIRECT).is_some());
        if !(smart && (cfg.smart_proxy.force_smart_proxy || held)) {
            let direct = Route::Direct(cfg.general_proxy.url_for(ProxyScope::Downloads));
            if self.route.as_ref() != Some(&direct) {
                self.release(Outcome::Cancelled);
                self.route = Some(direct);
            }
            return true;
        }
        if let Some(Route::Smart(url)) = &self.route {
            let pool = shared.core.proxies.read().unwrap();
            if pool.get(url).is_some_and(|e| !e.stats.is_blocked(now())) {
                return true;
            }
        }
        self.release(Outcome::Cancelled);
        let mut pool = shared.core.proxies.write().unwrap();
        let avoid = self.avoid.take();
        let chosen = pool
            .acquire(avoid.as_deref())
            .or_else(|| avoid.and_then(|_| pool.acquire(None)));
        if let Some(url) = chosen {
            shared.leases.fetch_add(1, Ordering::Relaxed);
            drop(pool);
            if let Some(item) = shared.core.store.write().unwrap().get_mut(shared.job.id) {
                item.active_proxy = Some(display_url(&url));
            }
            self.route = Some(Route::Smart(url));
            return true;
        }
        // Slots that do have a proxy carry on without this one.
        if shared.leases.load(Ordering::Relaxed) == 0 {
            let end = match (pool.entries.is_empty(), pool.next_ready()) {
                (true, _) => {
                    End::Failed("SmartProxy has no proxies. Add some on the SmartProxy page".into())
                }
                (false, None) => End::Failed(
                    "Every proxy is blocked. Unblock or replace them on the SmartProxy page".into(),
                ),
                (false, Some(until)) => End::Wait(Wait {
                    until: until.max(now() + 5),
                    reason: "Waiting for a proxy to become available".into(),
                }),
            };
            drop(pool);
            shared.finish(end);
        }
        false
    }

    fn client(&mut self) -> Result<Client, Fault> {
        if let Some(c) = &self.client {
            return Ok(c.clone());
        }
        let built = match &self.route {
            Some(Route::Smart(url)) => {
                let seconds = self.shared.core.cfg().smart_proxy.timeout_seconds;
                build_download_client(Some(url), seconds)
            }
            Some(Route::Direct(proxy)) => build_download_client(proxy.as_deref(), 20),
            None => return Err(Fault::Stopped),
        };
        let client = built.map_err(Fault::Network)?;
        self.client = Some(client.clone());
        Ok(client)
    }

    /// Downloads `*pos..end`, advancing `*pos` past every chunk that is on disk.
    async fn fetch(&mut self, pos: &mut u64, end: u64) -> Result<(), Fault> {
        let client = self.client()?;
        let shared = Arc::clone(&self.shared);
        let control = &shared.job.control;
        let generation = control.reconnects.load(Ordering::Relaxed);
        let (renewal, url) = shared.url.lock().await.clone();
        let request = client.get(format!("{url}/{pos}-{}", end - 1)).send();
        let network = |e: reqwest::Error| Fault::Network(error_chain(&e.without_url()));
        let resp = tokio::select! {
            r = request => r.map_err(network)?,
            _ = interrupted(&shared, generation) => return Err(Fault::Reconnect),
        };
        let header = |name: &str| -> Option<i64> {
            resp.headers().get(name)?.to_str().ok()?.trim().parse().ok()
        };
        match resp.status().as_u16() {
            200 | 206 => {}
            509 => return Err(Fault::Quota(header("X-MEGA-Time-Left").unwrap_or(3600))),
            429 => return Err(Fault::Rate(header("Retry-After").unwrap_or(10))),
            s @ (403 | 404 | 410) => return Err(Fault::Expired(s, renewal)),
            s => return Err(Fault::Http(s)),
        }

        control.connections.fetch_add(1, Ordering::Relaxed);
        struct Connected<'a>(&'a AtomicUsize);
        impl Drop for Connected<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        let _connected = Connected(&control.connections);

        let mut chunk = Chunk {
            control,
            buf: Vec::with_capacity(1024 * 1024),
        };
        let mut boundary = chunk_end(*pos, shared.job.file.size).min(end);
        let mut stream = resp.bytes_stream();
        let mut window = (Instant::now(), 0u64);
        let mut slow_windows = 0;
        loop {
            let part = tokio::select! {
                p = stream.next() => p,
                _ = interrupted(&shared, generation) => return Err(Fault::Reconnect),
            };
            let Some(part) = part else {
                return Err(Fault::Network("the connection closed early".into()));
            };
            let mut data = &part.map_err(network)?[..];
            shared.last_data.store(now(), Ordering::Relaxed);
            shared.core.down.take(data.len()).await;
            window.1 += data.len() as u64;
            while !data.is_empty() && *pos < end {
                let room = (boundary - *pos) as usize - chunk.buf.len();
                let (now_part, later) = data.split_at(room.min(data.len()));
                chunk.push(now_part);
                data = later;
                if *pos + chunk.buf.len() as u64 == boundary {
                    shared.commit(*pos, &mut chunk).await?;
                    *pos = boundary;
                    boundary = chunk_end(*pos, shared.job.file.size).min(end);
                }
            }
            if *pos >= end {
                return Ok(());
            }
            if window.0.elapsed() >= Duration::from_secs(10) {
                let trickle = window.1 < 10 * 1024 && !shared.core.down.is_limited();
                slow_windows = if trickle { slow_windows + 1 } else { 0 };
                window = (Instant::now(), 0);
                let left = end - *pos - chunk.buf.len() as u64;
                if slow_windows >= 2
                    && left >= 64 * 1024
                    && matches!(self.route, Some(Route::Smart(_)))
                    && self.last_handoff.elapsed() > Duration::from_secs(10)
                    && shared.core.proxies.read().unwrap().has_idle_spare()
                {
                    return Err(Fault::Slow);
                }
            }
        }
    }

    /// Reacts to a failed request. Returns false if this slot should stop.
    async fn handle(&mut self, fault: Fault) -> bool {
        let shared = Arc::clone(&self.shared);
        let proxy = match &self.route {
            Some(Route::Smart(url)) => Some(url.clone()),
            _ => None,
        };
        match fault {
            Fault::Stopped => {}
            Fault::Reconnect => self.client = None,
            Fault::Slow => {
                shared.log("Proxy slowed to a trickle, switching to another one");
                self.last_handoff = Instant::now();
                self.avoid = proxy;
                self.release(Outcome::Cancelled);
            }
            Fault::Disk(e) => {
                shared.finish(End::Failed(e));
                return false;
            }
            Fault::Quota(seconds) => {
                if let Some(url) = proxy {
                    shared.core.add_log(
                        Area::Proxy,
                        format!("MEGA quota reached through a proxy, {seconds}s left"),
                    );
                    self.avoid = Some(url);
                    self.release(Outcome::Quota(seconds));
                    return true;
                }
                return self.direct_quota(seconds);
            }
            Fault::Rate(seconds) => {
                shared
                    .core
                    .add_log(Area::Download, format!("HTTP 429, waiting {seconds}s"));
                self.client = None;
                pause(&shared, Duration::from_secs(seconds.clamp(1, 300) as u64)).await;
            }
            Fault::Expired(status, renewal) => {
                if shared.strikes.fetch_add(1, Ordering::Relaxed) >= 4 {
                    shared.finish(End::Failed(format!(
                        "MEGA's storage server returned HTTP {status}"
                    )));
                    return false;
                }
                let mut url = shared.url.lock().await;
                // Another slot may have renewed it while this one waited for the lock.
                if url.0 == renewal {
                    match fetch_url(&shared.core, &shared.job.file).await {
                        Ok(fresh) => *url = (renewal + 1, fresh),
                        Err(end) => {
                            drop(url);
                            shared.finish(end);
                            return false;
                        }
                    }
                }
            }
            Fault::Http(_) | Fault::Network(_) => {
                let text = match &fault {
                    Fault::Http(s) => format!("HTTP {s}"),
                    Fault::Network(e) => e.clone(),
                    _ => unreachable!(),
                };
                if let Some(url) = proxy {
                    let outcome = match fault {
                        Fault::Http(_) => Outcome::Service,
                        _ => classify_error(&text),
                    };
                    shared.core.add_log(
                        Area::Proxy,
                        format!("Proxy failed: {}", short_failure(&text)),
                    );
                    shared.core.proxies.write().unwrap().note_error(&url, &text);
                    self.avoid = Some(url);
                    self.release(outcome);
                    pause(&shared, Duration::from_millis(200)).await;
                    return true;
                }
                let strikes = shared.strikes.fetch_add(1, Ordering::Relaxed);
                if strikes >= MAX_STRIKES {
                    shared.finish(End::Failed(format!("The connection kept failing: {text}")));
                    return false;
                }
                shared.core.add_log(
                    Area::Download,
                    format!("Request failed: {}", short_failure(&text)),
                );
                self.client = None;
                pause(&shared, Duration::from_millis(250 << strikes.min(5))).await;
            }
        }
        true
    }

    /// The quota of the direct connection or the account ran out.
    fn direct_quota(&mut self, seconds: i64) -> bool {
        let shared = &self.shared;
        let cfg = shared.core.cfg();
        if !shared.uses_direct_quota() {
            let email = shared.job.file.account.clone().unwrap_or_default();
            let until = shared.core.waits.hold(&account_key(&email), seconds);
            shared.finish(End::Wait(Wait {
                until,
                reason: format!("The transfer quota of {email} is used up"),
            }));
            return false;
        }
        let until = shared.core.waits.hold(DIRECT, seconds);
        shared.core.add_log(
            Area::Download,
            format!("HTTP 509 on the direct connection, {seconds}s left"),
        );
        shared.core.trigger(Event::Quota);
        if shared.job.smart_proxy && cfg.smart_proxy.enabled && cfg.smart_proxy.auto_rotate_on_509 {
            let hold = now() + seconds.max(cfg.smart_proxy.direct_hold_minutes as i64 * 60);
            if shared.direct_hold.swap(hold, Ordering::Relaxed) < now() {
                shared.log("MEGA quota reached, continuing through SmartProxy");
            }
            return true;
        }
        shared.finish(End::Wait(Wait {
            until,
            reason: "MEGA's free transfer quota is used up".into(),
        }));
        false
    }
}

/// Resolves once the current request should be dropped.
async fn interrupted(shared: &Shared, generation: u64) {
    let control = &shared.job.control;
    while shared.running()
        && !control.is_paused()
        && control.reconnects.load(Ordering::Relaxed) == generation
    {
        tokio::time::sleep(Duration::from_millis(150)).await;
    }
}

async fn pause(shared: &Shared, time: Duration) {
    let until = Instant::now() + time;
    while Instant::now() < until && shared.running() {
        let left = until.saturating_duration_since(Instant::now());
        tokio::time::sleep(left.min(Duration::from_millis(200))).await;
    }
}

/// The MAC chunk being received. Its bytes count as progress and are taken back if the
/// chunk is dropped unfinished.
struct Chunk<'a> {
    control: &'a TransferControl,
    buf: Vec<u8>,
}

impl Chunk<'_> {
    fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
        self.control
            .bytes_done
            .fetch_add(data.len() as u64, Ordering::Relaxed);
    }
}

impl Drop for Chunk<'_> {
    fn drop(&mut self) {
        self.control
            .bytes_done
            .fetch_sub(self.buf.len() as u64, Ordering::Relaxed);
    }
}

impl Shared {
    /// Decrypts a finished chunk, writes it and records its MAC.
    async fn commit(&self, start: u64, chunk: &mut Chunk<'_>) -> Result<(), Fault> {
        let mut buf = std::mem::take(&mut chunk.buf);
        let len = buf.len() as u64;
        let key = self.job.file.file_key.clone();
        let data = Arc::clone(&self.data);
        let written = tokio::task::spawn_blocking(move || {
            apply_file_ctr(&key, start, &mut buf);
            let mac = chunk_mac(&key, &buf);
            data.write_all_at(&buf, start).map(|_| (mac, buf))
        })
        .await;
        let uncount = || {
            self.job
                .control
                .bytes_done
                .fetch_sub(len, Ordering::Relaxed);
        };
        let disk = |e: String| {
            uncount();
            Fault::Disk(format!("Could not write to disk: {e}"))
        };
        let (mac, mut buf) = written
            .map_err(|e| disk(e.to_string()))?
            .map_err(|e| disk(e.to_string()))?;
        let mut record = start.to_le_bytes().to_vec();
        record.extend(mac);
        {
            let mut at = self.receipt_pos.lock().unwrap();
            self.receipts
                .write_all_at(&record, *at)
                .map_err(|e| disk(e.to_string()))?;
            *at += RECEIPT as u64;
        }
        self.macs.lock().unwrap().insert(start, mac);
        buf.clear();
        chunk.buf = buf;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mega::fake::FakeMega;
    use crate::mega::resolve_link;

    #[test]
    fn ranges_cover_the_file_in_whole_chunks_and_skip_finished_ones() {
        let mb = 1024 * 1024;
        let size = 100 * mb + 17;
        let all = missing_ranges(size, &BTreeMap::new());
        assert!(all[0].1 <= STEP && all.iter().all(|(a, b)| b - a <= MAX_REQUEST));
        assert_eq!((all[0].0, all.last().unwrap().1), (0, size));
        assert!(all.windows(2).all(|w| w[0].1 == w[1].0));
        assert!(all.len() < 20, "{} requests", all.len());

        let mut have = BTreeMap::new();
        have.insert(0, [0; 16]);
        have.insert(chunk_end(chunk_end(0, size), size), [0; 16]);
        let rest = missing_ranges(size, &have);
        assert_eq!(rest[0], (128 * 1024, 384 * 1024));
        assert_eq!(rest[1].0, 768 * 1024);
        assert!(missing_ranges(0, &BTreeMap::new()).is_empty());
    }

    struct Setup {
        fake: FakeMega,
        core: Arc<Core>,
        dir: PathBuf,
        data: Vec<u8>,
        job: DownloadJob,
    }

    async fn setup(name: &str, len: usize) -> Setup {
        let fake = FakeMega::start().await;
        let core = Core::for_tests(&fake.base).await;
        let dir = std::env::temp_dir().join(format!("megariver_dl_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let data: Vec<u8> = (0..len).map(|i| (i * 7 % 253) as u8).collect();
        let link = fake.add_public_file("film.mkv", &data);
        let api = core.api(ProxyScope::Downloads).unwrap();
        let file = resolve_link(&api, &link).await.unwrap().remove(0);
        let job = DownloadJob {
            id: Uuid::new_v4(),
            file,
            dest: dir.join("sub/film.mkv"),
            temp_dir: None,
            smart_proxy: false,
            slots: 4,
            control: TransferControl::default(),
        };
        Setup {
            fake,
            core,
            dir,
            data,
            job,
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn downloads_verifies_and_never_overwrites() {
        let mut s = setup("basic", 6_000_123).await;
        std::fs::create_dir_all(s.dir.join("sub")).unwrap();
        std::fs::write(&s.job.dest, b"mine").unwrap();
        let end = run_download(Arc::clone(&s.core), s.job.clone()).await;
        assert!(matches!(end, End::Done(_)), "{end:?}");
        assert_eq!(std::fs::read(&s.job.dest).unwrap(), b"mine");
        assert_eq!(
            std::fs::read(s.dir.join("sub/film (2).mkv")).unwrap(),
            s.data
        );
        assert_eq!(s.job.control.bytes_done.load(Ordering::Relaxed), 6_000_123);
        assert_eq!(std::fs::read_dir(s.dir.join("sub")).unwrap().count(), 2);

        // Corrupted data is caught by the file MAC and thrown away.
        for blob in s.fake.state.lock().unwrap().blobs.values_mut() {
            blob[3_000_000] ^= 1;
        }
        s.job.dest = s.dir.join("other.mkv");
        s.job.control = TransferControl::default();
        let end = run_download(Arc::clone(&s.core), s.job.clone()).await;
        assert!(
            matches!(&end, End::Failed(e) if e.contains("integrity")),
            "{end:?}"
        );
        assert!(!s.job.dest.exists());
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn resumes_from_verified_chunks() {
        let mut s = setup("resume", 5_000_000).await;
        // Interrupt after some data by reporting the quota as used up.
        s.job.slots = 1;
        s.fake.state.lock().unwrap().cut_after = Some(1_500_000);
        let state = Arc::clone(&s.fake.state);
        let stopper = tokio::spawn(async move {
            loop {
                {
                    let mut st = state.lock().unwrap();
                    if st.bytes_served >= 1_500_000 {
                        st.quota_hits = 50;
                        return;
                    }
                }
                tokio::task::yield_now().await;
            }
        });
        let end = run_download(Arc::clone(&s.core), s.job.clone()).await;
        stopper.await.unwrap();
        assert!(
            matches!(&end, End::Wait(w) if w.until > now() + 3000),
            "{end:?}"
        );
        assert!(s.core.waits.until(DIRECT).is_some());
        s.core.waits.clear(DIRECT);

        // Damage one saved chunk: only it and the missing ones are fetched again.
        let ws = workspace_dir(&s.job.file, &s.job.dest, None);
        let f = File::options().write(true).open(ws.join("data")).unwrap();
        f.write_all_at(&[0xEE; 4], 10).unwrap();
        let served = {
            let mut st = s.fake.state.lock().unwrap();
            st.quota_hits = 0;
            st.bytes_served
        };
        s.job.control = TransferControl::default();
        let end = run_download(Arc::clone(&s.core), s.job.clone()).await;
        assert!(matches!(end, End::Done(_)), "{end:?}");
        assert_eq!(std::fs::read(&s.job.dest).unwrap(), s.data);
        let again = s.fake.state.lock().unwrap().bytes_served - served;
        assert!(
            again > 3_000_000 && again < 4_500_000,
            "fetched {again} bytes"
        );
        assert!(!ws.exists());
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_second_copy_cannot_touch_a_running_download() {
        let s = setup("twice", 3_000_000).await;
        let mut cfg = (*s.core.cfg()).clone();
        cfg.download_speed_limit_kbps = 400;
        s.core.set_cfg(cfg);
        let first = tokio::spawn(run_download(Arc::clone(&s.core), s.job.clone()));
        while s.job.control.bytes_done.load(Ordering::Relaxed) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let mut second = s.job.clone();
        second.control = TransferControl::default();
        let end = run_download(Arc::clone(&s.core), second).await;
        assert!(
            matches!(&end, End::Failed(e) if e.contains("already")),
            "{end:?}"
        );
        discard_idle_workspace(&workspace_dir(&s.job.file, &s.job.dest, None));
        assert!(matches!(first.await.unwrap(), End::Done(_)));
        assert_eq!(std::fs::read(&s.job.dest).unwrap(), s.data);
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn cancelling_keeps_or_drops_blocks_as_configured() {
        for keep in [true, false] {
            let s = setup(&format!("cancel{keep}"), 3_000_000).await;
            let mut cfg = (*s.core.cfg()).clone();
            cfg.downloads.keep_blocks_on_cancel = keep;
            cfg.download_speed_limit_kbps = 500;
            s.core.set_cfg(cfg);
            let control = s.job.control.clone();
            tokio::spawn(async move {
                while control.bytes_done.load(Ordering::Relaxed) < 200_000 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                control.cancelled.store(true, Ordering::Relaxed);
            });
            let end = run_download(Arc::clone(&s.core), s.job.clone()).await;
            assert_eq!(end, End::Cancelled);
            assert_eq!(workspace_dir(&s.job.file, &s.job.dest, None).exists(), keep);
            assert!(!s.job.dest.exists());
            let _ = std::fs::remove_dir_all(&s.dir);
        }
    }
}
