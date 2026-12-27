//! Encrypted, resumable uploads of files, parts, folders and generated text, plus copies of
//! public links made on MEGA's side.

use crate::config::ProxyScope;
use crate::mega::account::{fingerprint, preview_import, NewFile};
use crate::mega::api::{ApiError, ERR_AGAIN, ERR_RATE};
use crate::mega::crypto::{apply_file_ctr, chunk_end, chunk_mac, meta_mac, MegaFileKey};
use crate::proxy::{error_chain, short_failure};
use crate::services::accounts::{OpenAccount, OpenError};
use crate::services::log::Area;
use crate::services::quota::{account_key, now};
use crate::services::{Core, UiEvent};
use crate::transfer::upload::{modified_secs, Source, UploadSpec};
use crate::transfer::{End, TransferControl, Wait};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Data per request. Whole MAC chunks are grouped up to this size.
const REQUEST: u64 = 4 * 1024 * 1024;
/// Files of a folder that are uploaded at the same time.
const FOLDER_FILES: usize = 4;
const MAX_STRIKES: usize = 12;
const MAX_SLOW_RECONNECTS: usize = 10;

#[derive(Clone)]
pub struct UploadJob {
    pub id: Uuid,
    pub spec: UploadSpec,
    pub control: TransferControl,
}

/// What an interrupted upload needs to continue. Stored in the vault because it contains
/// the file key.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Progress {
    /// Handle of the folder created for a folder upload.
    folder: Option<String>,
    /// Published files by their path in the folder (or "" for a single file).
    done: HashMap<String, String>,
    partial: HashMap<String, Partial>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Partial {
    url: String,
    key: MegaFileKey,
    size: u64,
    modified: i64,
    macs: BTreeMap<u64, [u8; 16]>,
    token: Option<String>,
    created: i64,
}

struct Journal {
    core: Arc<Core>,
    name: String,
    state: Mutex<Progress>,
    saved: Mutex<Instant>,
}

impl Journal {
    fn open(core: &Arc<Core>, id: Uuid) -> Self {
        let name = format!("upload-{id}");
        Self {
            state: Mutex::new(core.vault.load(&name).unwrap_or_default()),
            core: Arc::clone(core),
            saved: Mutex::new(Instant::now()),
            name,
        }
    }

    fn change(&self, force: bool, f: impl FnOnce(&mut Progress)) {
        let snapshot = {
            let mut state = self.state.lock().unwrap();
            f(&mut state);
            let mut saved = self.saved.lock().unwrap();
            if !force && saved.elapsed() < Duration::from_secs(3) {
                return;
            }
            *saved = Instant::now();
            state.clone()
        };
        let _ = self.core.vault.save(&self.name, &snapshot);
    }
}

pub fn discard_journal(core: &Core, id: Uuid) {
    core.vault.remove(&format!("upload-{id}"));
}

/// A result that isn't success, from any level of an upload.
type Stop = End;

fn api_stop(e: ApiError, email: &str, core: &Core) -> Stop {
    match &e {
        ApiError::Code(-17) => End::Failed(format!("{email} has no storage space left")),
        ApiError::Code(ERR_AGAIN | ERR_RATE | -18) | ApiError::Http(_) | ApiError::Network(_) => {
            End::Wait(Wait {
                until: core.waits.hold(&account_key(email), 60),
                reason: e.to_string(),
            })
        }
        _ => End::Failed(e.to_string()),
    }
}

pub async fn run_upload(core: Arc<Core>, job: UploadJob) -> End {
    match upload(&core, &job).await {
        Ok(text) => {
            discard_journal(&core, job.id);
            End::Done(text)
        }
        Err(End::Cancelled) => {
            discard_journal(&core, job.id);
            End::Cancelled
        }
        Err(end) => end,
    }
}

async fn upload(core: &Arc<Core>, job: &UploadJob) -> Result<String, Stop> {
    let spec = &job.spec;
    let account = match core.open_account(&spec.account, None).await {
        Ok(a) => a,
        Err(OpenError::Denied(e)) => {
            return Err(End::Failed(format!(
                "Could not sign in to {}: {e}",
                spec.account
            )))
        }
        Err(e) => {
            if e == OpenError::CodeRequired {
                core.emit(UiEvent::AskCode(spec.account.clone(), false));
            }
            let delay = if e == OpenError::CodeRequired {
                3600
            } else {
                60
            };
            return Err(End::Wait(Wait {
                until: now() + delay,
                reason: format!("Waiting for {}: {e}", spec.account),
            }));
        }
    };
    let stop = |e| api_stop(e, &spec.account, core);
    let parent = {
        let _guard = account.folders.lock().await;
        let base = {
            let tree = account.drive.read().unwrap();
            match &spec.base {
                Some(h) if tree.nodes.contains_key(h) => h.clone(),
                Some(_) => {
                    return Err(End::Failed(
                        "The destination folder no longer exists on MEGA".into(),
                    ))
                }
                None => tree.root.clone(),
            }
        };
        account
            .session
            .ensure_path(&account.drive, &base, &spec.remote_dir)
            .await
            .map_err(stop)?
    };

    let journal = Journal::open(core, job.id);
    let handle = match &spec.source {
        Source::File {
            path,
            offset,
            len,
            modified,
            ..
        } => {
            let piece = Piece {
                key: String::new(),
                name: spec.name.clone(),
                path: path.clone(),
                offset: *offset,
                len: *len,
                modified: *modified,
            };
            upload_piece(core, job, &account, &journal, &parent, piece).await?
        }
        Source::Folder { root, files, dirs } => {
            upload_folder(core, job, &account, &journal, &parent, root, files, dirs).await?
        }
        Source::Text { body } => {
            let dir = tempdir().map_err(End::Failed)?;
            let path = dir.0.join("text");
            std::fs::write(&path, body).map_err(|e| End::Failed(e.to_string()))?;
            let meta = std::fs::metadata(&path).map_err(|e| End::Failed(e.to_string()))?;
            let piece = Piece {
                key: String::new(),
                name: spec.name.clone(),
                path,
                offset: 0,
                len: body.len() as u64,
                modified: modified_secs(&meta),
            };
            upload_piece(core, job, &account, &journal, &parent, piece).await?
        }
        Source::Import { link, size } => {
            let api = core.api(ProxyScope::Accounts).map_err(End::Failed)?;
            let found = preview_import(&api, link).await.map_err(End::Failed)?;
            if found.name() != spec.name || found.size != *size {
                return Err(End::Failed(
                    "The link's contents changed since it was added".into(),
                ));
            }
            let _guard = account.folders.lock().await;
            let handle = account
                .session
                .import(&account.drive, &found, &parent)
                .await
                .map_err(End::Failed)?;
            job.control.add_reused(*size);
            handle
        }
    };
    if let Some(item) = core.store.write().unwrap().get_mut(job.id) {
        item.remote = Some(handle.clone());
    }
    core.refresh_space(&account).await;
    core.accounts.save_tree(&core.vault, &spec.account);

    let mut text = format!("Uploaded to {}", spec.account);
    if spec.public_link {
        match account.session.create_link(&account.drive, &handle).await {
            Ok(url) => {
                if let Some(item) = core.store.write().unwrap().get_mut(job.id) {
                    item.public_link = Some(url);
                }
            }
            // The file itself is safely uploaded.
            Err(e) => text.push_str(&format!(". No public link: {e}")),
        }
    }
    Ok(text)
}

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn tempdir() -> Result<TempDir, String> {
    use std::os::unix::fs::DirBuilderExt;
    let dir = std::env::temp_dir().join(format!("megariver-{}", Uuid::new_v4()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&dir)
        .map_err(|e| e.to_string())?;
    Ok(TempDir(dir))
}

/// One file on MEGA made from a byte range of one local file.
#[derive(Clone)]
struct Piece {
    /// Name of its record in the journal.
    key: String,
    name: String,
    path: PathBuf,
    offset: u64,
    len: u64,
    modified: i64,
}

#[allow(clippy::too_many_arguments)]
async fn upload_folder(
    core: &Arc<Core>,
    job: &UploadJob,
    account: &Arc<OpenAccount>,
    journal: &Journal,
    parent: &str,
    root: &Path,
    files: &[crate::transfer::upload::TreeFile],
    dirs: &[String],
) -> Result<String, Stop> {
    let stop = |e| api_stop(e, &job.spec.account, core);
    let drive = &account.drive;
    let saved = journal.state.lock().unwrap().folder.clone();
    let mut handles: HashMap<String, String> = HashMap::new();
    let top = {
        let _guard = account.folders.lock().await;
        let known = saved.filter(|h| drive.read().unwrap().nodes.contains_key(h));
        let top = match known {
            Some(h) => h,
            None => {
                // A folder that already has this name could hold unrelated files.
                let taken = drive
                    .read()
                    .unwrap()
                    .child_named(parent, &job.spec.name)
                    .is_some();
                if taken {
                    return Err(End::Failed(format!(
                        "\"{}\" already exists in the destination",
                        job.spec.name
                    )));
                }
                let h = account
                    .session
                    .mkdir(drive, parent, &job.spec.name)
                    .await
                    .map_err(stop)?;
                journal.change(true, |p| {
                    *p = Progress {
                        folder: Some(h.clone()),
                        ..Default::default()
                    }
                });
                h
            }
        };
        handles.insert(String::new(), top.clone());
        let mut wanted: Vec<&str> = dirs.iter().map(String::as_str).collect();
        wanted.extend(files.iter().filter_map(|f| Some(f.rel.rsplit_once('/')?.0)));
        wanted.sort();
        wanted.dedup();
        for dir in wanted {
            let h = account
                .session
                .ensure_path(drive, &top, dir)
                .await
                .map_err(stop)?;
            handles.insert(dir.to_string(), h);
        }
        top
    };

    // Files confirmed earlier count only if they are still there.
    let done: HashMap<String, String> = journal
        .state
        .lock()
        .unwrap()
        .done
        .iter()
        .filter(|(_, h)| drive.read().unwrap().nodes.contains_key(*h))
        .map(|(r, h)| (r.clone(), h.clone()))
        .collect();
    let mut left = Vec::new();
    for f in files.iter().rev() {
        if done.contains_key(&f.rel) {
            job.control.add_reused(f.size);
        } else {
            left.push(f);
        }
    }
    let left = Mutex::new(left);
    let first_stop: Mutex<Option<Stop>> = Mutex::new(None);
    let worker = || async {
        loop {
            if first_stop.lock().unwrap().is_some() {
                return;
            }
            let Some(f) = left.lock().unwrap().pop() else {
                return;
            };
            let (dir, name) = f.rel.rsplit_once('/').unwrap_or(("", &f.rel));
            let piece = Piece {
                key: f.rel.clone(),
                name: name.to_string(),
                path: root.join(&f.rel),
                offset: 0,
                len: f.size,
                modified: f.modified,
            };
            if let Err(e) = upload_piece(core, job, account, journal, &handles[dir], piece).await {
                first_stop.lock().unwrap().get_or_insert(e);
                return;
            }
        }
    };
    futures_util::future::join_all((0..FOLDER_FILES).map(|_| worker())).await;
    match first_stop.into_inner().unwrap() {
        Some(stop) => Err(stop),
        None => Ok(top),
    }
}

/// State shared by the connections uploading one file.
struct Sending {
    core: Arc<Core>,
    control: TransferControl,
    file: Arc<File>,
    piece: Piece,
    url: String,
    key: MegaFileKey,
    work: Mutex<Vec<(u64, u64)>>,
    macs: Mutex<BTreeMap<u64, [u8; 16]>>,
    token: Mutex<Option<String>>,
    failed: Mutex<Option<Stop>>,
    /// The upload address expired, so the file has to start again.
    restart: AtomicBool,
    strikes: AtomicUsize,
    sent: AtomicU64,
    generation: AtomicU64,
}

async fn upload_piece(
    core: &Arc<Core>,
    job: &UploadJob,
    account: &Arc<OpenAccount>,
    journal: &Journal,
    parent: &str,
    piece: Piece,
) -> Result<String, Stop> {
    if let Some(h) = journal.state.lock().unwrap().done.get(&piece.key) {
        if account.drive.read().unwrap().nodes.contains_key(h) {
            job.control
                .bytes_done
                .fetch_add(piece.len, Ordering::Relaxed);
            return Ok(h.clone());
        }
    }
    let changed = || {
        End::Failed(format!(
            "\"{}\" changed since it was added. Add it again",
            piece.path.file_name().unwrap_or_default().to_string_lossy()
        ))
    };
    let file = File::open(&piece.path)
        .map_err(|e| End::Failed(format!("Could not open {}: {e}", piece.path.display())))?;
    let unchanged = |f: &File| {
        f.metadata().is_ok_and(|m| {
            modified_secs(&m) == piece.modified && m.len() >= piece.offset + piece.len
        })
    };
    if !unchanged(&file) {
        return Err(changed());
    }
    let file = Arc::new(file);
    let stop = |e| api_stop(e, &job.spec.account, core);

    for attempt in 0..3 {
        let counted = job.control.bytes_done.load(Ordering::Relaxed);
        let reused = job.control.bytes_reused.load(Ordering::Relaxed);
        // MEGA keeps unfinished uploads for about a day.
        let saved = journal
            .state
            .lock()
            .unwrap()
            .partial
            .get(&piece.key)
            .filter(|p| p.size == piece.len && p.modified == piece.modified)
            .filter(|p| attempt == 0 && now() - p.created < 20 * 3600)
            .cloned();
        let state = match saved {
            Some(p) => p,
            None => {
                let r = account
                    .session
                    .api
                    .call(serde_json::json!({ "a": "u", "s": piece.len, "ssl": 2 }))
                    .await
                    .map_err(stop)?;
                let fresh = Partial {
                    url: r["p"]
                        .as_str()
                        .ok_or_else(|| End::Failed("MEGA gave no upload address".into()))?
                        .to_string(),
                    key: MegaFileKey::random(),
                    size: piece.len,
                    modified: piece.modified,
                    macs: BTreeMap::new(),
                    token: None,
                    created: now(),
                };
                journal.change(true, |p| {
                    p.partial.insert(piece.key.clone(), fresh.clone());
                });
                fresh
            }
        };
        let already: u64 = state
            .macs
            .keys()
            .map(|s| chunk_end(*s, piece.len) - s)
            .sum();
        job.control.add_reused(already);

        let mut work = Vec::new();
        let mut pos = 0;
        while pos < piece.len {
            let end = chunk_end(pos, piece.len);
            if !state.macs.contains_key(&pos) {
                match work.last_mut() {
                    Some((a, b)) if *b == pos && end - *a <= REQUEST => *b = end,
                    _ => work.push((pos, end)),
                }
            }
            pos = end;
        }
        if piece.len == 0 && state.token.is_none() {
            work.push((0, 0));
        }
        work.reverse();
        let sending = Sending {
            core: Arc::clone(core),
            control: job.control.clone(),
            file: Arc::clone(&file),
            piece: piece.clone(),
            url: state.url.clone(),
            key: state.key.clone(),
            work: Mutex::new(work),
            macs: Mutex::new(state.macs),
            token: Mutex::new(state.token),
            failed: Mutex::new(None),
            restart: AtomicBool::new(false),
            strikes: AtomicUsize::new(0),
            sent: AtomicU64::new(0),
            generation: AtomicU64::new(0),
        };
        let slots = core.cfg().uploads.slots.clamp(1, 8);
        let transfer = async {
            while !sending.work.lock().unwrap().is_empty() && sending.running() {
                let n = slots.min(sending.work.lock().unwrap().len());
                futures_util::future::join_all((0..n).map(|_| sending.connection(journal))).await;
            }
        };
        tokio::select! {
            _ = transfer => {}
            _ = sending.watch_speed() => {}
        }
        // Keep what finished in the last seconds for a later resume.
        journal.change(true, |_| {});
        if job.control.is_cancelled() {
            return Err(End::Cancelled);
        }
        if sending.restart.load(Ordering::Relaxed) {
            job.control.bytes_done.store(counted, Ordering::Relaxed);
            job.control.bytes_reused.store(reused, Ordering::Relaxed);
            journal.change(true, |p| {
                p.partial.remove(&piece.key);
            });
            core.add_log(
                Area::Upload,
                "The upload address expired, starting the file again",
            );
            continue;
        }
        if let Some(stop) = sending.failed.lock().unwrap().take() {
            return Err(stop);
        }
        if !unchanged(&file) {
            return Err(changed());
        }
        let Some(token) = sending.token.lock().unwrap().clone() else {
            // Everything was sent but the confirmation got lost.
            job.control.bytes_done.store(counted, Ordering::Relaxed);
            job.control.bytes_reused.store(reused, Ordering::Relaxed);
            journal.change(true, |p| {
                p.partial.remove(&piece.key);
            });
            continue;
        };
        let mut key = sending.key.clone();
        key.meta_mac = meta_mac(&key.aes_key, sending.macs.lock().unwrap().values());
        let new = NewFile {
            name: &piece.name,
            token: &token,
            key: &key,
            fingerprint: fingerprint(&file, piece.offset, piece.len, piece.modified),
        };
        let handle = account
            .session
            .publish(&account.drive, parent, new, piece.len)
            .await
            .map_err(stop)?;
        journal.change(true, |p| {
            p.partial.remove(&piece.key);
            p.done.insert(piece.key.clone(), handle.clone());
        });
        if job.spec.previews && piece.offset == 0 {
            let images = crate::services::video::previews(&piece.path).await;
            if !images.is_empty() {
                let attached = account.session.attach_images(&handle, &key, &images).await;
                if attached.is_err() {
                    core.add_log(Area::Upload, "A preview image could not be attached");
                }
            }
        }
        return Ok(handle);
    }
    Err(End::Failed("MEGA did not confirm the upload".into()))
}

impl Sending {
    fn running(&self) -> bool {
        !self.control.is_cancelled()
            && !self.restart.load(Ordering::Relaxed)
            && self.failed.lock().unwrap().is_none()
    }

    /// Reconnects an upload that stays below the configured speed for 30 seconds.
    async fn watch_speed(&self) {
        let mut reconnects = 0;
        let mut last = self.sent.load(Ordering::Relaxed);
        loop {
            tokio::time::sleep(Duration::from_secs(30)).await;
            let cfg = self.core.cfg();
            let sent = self.sent.load(Ordering::Relaxed);
            let speed = (sent - std::mem::replace(&mut last, sent)) / 30;
            if cfg.uploads.reconnect_slow
                && !self.control.is_paused()
                && !self.core.up.is_limited()
                && reconnects < MAX_SLOW_RECONNECTS
                && speed < cfg.uploads.slow_kbps * 1024
            {
                reconnects += 1;
                self.core.add_log(
                    Area::Upload,
                    format!("Slow upload, reconnecting ({reconnects})"),
                );
                self.generation.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    async fn connection(&self, journal: &Journal) {
        let mut client = None;
        while self.running() && self.control.ready().await {
            let Some((start, end)) = self.work.lock().unwrap().pop() else {
                return;
            };
            let give_back = || self.work.lock().unwrap().push((start, end));
            let block = match self.read_block(start, end).await {
                Ok(b) => b,
                Err(e) => {
                    self.fail(End::Failed(e));
                    return;
                }
            };
            let http = match &client {
                Some(c) => c,
                None => {
                    let proxy = self.core.cfg().general_proxy.url_for(ProxyScope::Uploads);
                    match crate::proxy::build_download_client(proxy.as_deref(), 20) {
                        Ok(c) => client.insert(c),
                        Err(e) => {
                            self.fail(End::Failed(e));
                            return;
                        }
                    }
                }
            };
            self.control.connections.fetch_add(1, Ordering::Relaxed);
            let result = self.send(http, start, block.data).await;
            self.control.connections.fetch_sub(1, Ordering::Relaxed);
            match result {
                Ok(reply) => {
                    self.strikes.store(0, Ordering::Relaxed);
                    let macs = {
                        let mut macs = self.macs.lock().unwrap();
                        macs.extend(block.macs);
                        macs.clone()
                    };
                    let token = Some(reply).filter(|r| !r.is_empty());
                    let finished = token.is_some();
                    if finished {
                        *self.token.lock().unwrap() = token.clone();
                    }
                    journal.change(finished, |p| {
                        if let Some(partial) = p.partial.get_mut(&self.piece.key) {
                            partial.macs = macs;
                            partial.token = token.or(partial.token.take());
                        }
                    });
                }
                Err(SendError::Interrupted) => {
                    give_back();
                    client = None;
                }
                Err(SendError::Expired) => {
                    self.restart.store(true, Ordering::Relaxed);
                    return;
                }
                Err(SendError::Network(e)) => {
                    give_back();
                    client = None;
                    let strikes = self.strikes.fetch_add(1, Ordering::Relaxed);
                    self.core.add_log(
                        Area::Upload,
                        format!("Request failed: {}", short_failure(&e)),
                    );
                    if strikes >= MAX_STRIKES {
                        self.fail(End::Wait(Wait {
                            until: now() + 60,
                            reason: format!("The connection kept failing: {}", short_failure(&e)),
                        }));
                        return;
                    }
                    let wait = Duration::from_millis(300 << strikes.min(5));
                    tokio::time::sleep(wait).await;
                }
            }
        }
    }

    fn fail(&self, stop: Stop) {
        self.failed.lock().unwrap().get_or_insert(stop);
    }

    async fn read_block(&self, start: u64, end: u64) -> Result<Block, String> {
        let (file, key) = (Arc::clone(&self.file), self.key.clone());
        let (offset, size) = (self.piece.offset, self.piece.len);
        tokio::task::spawn_blocking(move || {
            let mut data = vec![0u8; (end - start) as usize];
            file.read_exact_at(&mut data, offset + start)
                .map_err(|e| format!("Could not read the file: {e}"))?;
            let mut macs = Vec::new();
            let mut pos = start;
            while pos < end {
                let next = chunk_end(pos, size);
                let part = &data[(pos - start) as usize..(next - start) as usize];
                macs.push((pos, chunk_mac(&key, part)));
                pos = next;
            }
            apply_file_ctr(&key, start, &mut data);
            Ok(Block { data, macs })
        })
        .await
        .map_err(|e| e.to_string())?
    }

    /// Posts one block. The reply to the last one is the token that publishes the file.
    async fn send(
        &self,
        http: &reqwest::Client,
        start: u64,
        data: Vec<u8>,
    ) -> Result<String, SendError> {
        const PIECE: usize = 64 * 1024;
        let len = data.len();
        // Bytes counted as sent are taken back unless the server accepts the block.
        let counted = Arc::new(AtomicU64::new(0));
        let body = {
            let (core, counted) = (Arc::clone(&self.core), Arc::clone(&counted));
            let done = Arc::clone(&self.control.bytes_done);
            let data = bytes::Bytes::from(data);
            let parts = futures_util::stream::unfold((0usize, data), move |(at, data)| {
                let (core, counted) = (Arc::clone(&core), Arc::clone(&counted));
                let done = Arc::clone(&done);
                async move {
                    if at >= data.len() {
                        return None;
                    }
                    let end = (at + PIECE).min(data.len());
                    core.up.take(end - at).await;
                    counted.fetch_add((end - at) as u64, Ordering::Relaxed);
                    done.fetch_add((end - at) as u64, Ordering::Relaxed);
                    let part = data.slice(at..end);
                    Some((Ok::<_, std::io::Error>(part), (end, data)))
                }
            });
            reqwest::Body::wrap_stream(parts)
        };
        let request = http
            .post(format!("{}/{start}", self.url))
            .header(reqwest::header::CONTENT_LENGTH, len)
            .body(body)
            .send();
        let result = tokio::select! {
            r = request => match r {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    match (status, resp.text().await) {
                        (200, Ok(text)) if !text.trim().starts_with('-') || text.len() > 4 => {
                            Ok(text.trim().to_string())
                        }
                        (200, Ok(text)) => Err(match text.trim() {
                            // Codes for a lost or expired upload session.
                            "-8" | "-9" | "-2" => SendError::Expired,
                            code => SendError::Network(format!("MEGA storage error {code}")),
                        }),
                        (403 | 404 | 410, _) => Err(SendError::Expired),
                        (s, _) => Err(SendError::Network(format!("HTTP {s}"))),
                    }
                }
                Err(e) => Err(SendError::Network(error_chain(&e.without_url()))),
            },
            _ = self.interrupted() => Err(SendError::Interrupted),
        };
        if result.is_err() {
            let n = counted.load(Ordering::Relaxed);
            self.control.bytes_done.fetch_sub(n, Ordering::Relaxed);
        } else {
            self.sent.fetch_add(len as u64, Ordering::Relaxed);
        }
        result
    }

    async fn interrupted(&self) {
        let manual = self.control.reconnects.load(Ordering::Relaxed);
        let slow = self.generation.load(Ordering::Relaxed);
        while self.running()
            && !self.control.is_paused()
            && self.control.reconnects.load(Ordering::Relaxed) == manual
            && self.generation.load(Ordering::Relaxed) == slow
        {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
    }
}

struct Block {
    data: Vec<u8>,
    macs: Vec<(u64, [u8; 16])>,
}

enum SendError {
    Interrupted,
    Expired,
    Network(String),
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mega::downloader::{run_download, DownloadJob};
    use crate::mega::fake::{FakeMega, EMAIL, PASSWORD};
    use crate::mega::resolve_link;
    use crate::transfer::upload::Input;
    use crate::transfer::{TransferItem, TransferKind};

    async fn setup(name: &str) -> (FakeMega, Arc<Core>, PathBuf) {
        let fake = FakeMega::start().await;
        let core = Core::for_tests(&fake.base).await;
        core.accounts
            .import(&[(EMAIL.into(), PASSWORD.into())], false, true);
        let dir = std::env::temp_dir().join(format!("megariver_ul_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (fake, core, dir)
    }

    fn job(core: &Core, name: &str, remote_dir: &str, source: Source) -> UploadJob {
        let spec = UploadSpec {
            account: EMAIL.into(),
            base: None,
            remote_dir: remote_dir.into(),
            name: name.into(),
            source,
            public_link: true,
            previews: false,
            delete_source: false,
            batch: Uuid::new_v4(),
        };
        let item = TransferItem::new(
            TransferKind::Upload,
            name.into(),
            String::new(),
            PathBuf::new(),
            spec.size(),
            1,
        );
        let job = UploadJob {
            id: item.id,
            spec,
            control: item.control.clone(),
        };
        core.store.write().unwrap().items.push(item);
        job
    }

    fn file_source(path: &Path, offset: u64, len: u64) -> Source {
        Source::File {
            path: path.to_path_buf(),
            offset,
            len,
            modified: modified_secs(&std::fs::metadata(path).unwrap()),
            part: None,
        }
    }

    fn link_of(core: &Core, id: Uuid) -> String {
        let store = core.store.read().unwrap();
        store.get(id).unwrap().public_link.clone().expect("link")
    }

    /// Downloads through the public link with a fresh, signed-out client. The downloader
    /// checks the file MAC, so this proves the upload is a valid MEGA file.
    async fn fetch(core: &Arc<Core>, link: &str, dir: &Path) -> Vec<(String, Vec<u8>)> {
        let api = core.api(ProxyScope::Downloads).unwrap();
        let mut out = Vec::new();
        for file in resolve_link(&api, link).await.unwrap() {
            let rel = file.relative_path();
            let dest = dir.join(Uuid::new_v4().to_string()).join(&rel);
            let end = run_download(
                Arc::clone(core),
                DownloadJob {
                    id: Uuid::new_v4(),
                    file,
                    dest: dest.clone(),
                    temp_dir: None,
                    smart_proxy: false,
                    slots: 3,
                    control: TransferControl::default(),
                },
            )
            .await;
            assert!(matches!(end, End::Done(_)), "{end:?}");
            out.push((rel.display().to_string(), std::fs::read(dest).unwrap()));
        }
        out.sort();
        out
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn an_uploaded_file_downloads_back_through_its_link() {
        let (_fake, core, dir) = setup("file").await;
        let path = dir.join("data.bin");
        let data: Vec<u8> = (0..9_000_321u32).map(|i| (i % 241) as u8).collect();
        std::fs::write(&path, &data).unwrap();
        let j = job(
            &core,
            "data.bin",
            "Backups/2026",
            file_source(&path, 0, data.len() as u64),
        );
        let end = run_upload(Arc::clone(&core), j.clone()).await;
        assert!(matches!(end, End::Done(_)), "{end:?}");
        assert_eq!(
            j.control.bytes_done.load(Ordering::Relaxed),
            data.len() as u64
        );
        assert_eq!(
            fetch(&core, &link_of(&core, j.id), &dir).await,
            [("data.bin".to_string(), data.clone())]
        );

        // A part covers exactly its range, and an empty file works too.
        let part = job(
            &core,
            "data.bin.part2-3",
            "",
            file_source(&path, 3_000_000, 3_000_000),
        );
        run_upload(Arc::clone(&core), part.clone()).await;
        let got = fetch(&core, &link_of(&core, part.id), &dir).await;
        assert_eq!(got[0].1, data[3_000_000..6_000_000]);
        let empty = job(
            &core,
            "empty.txt",
            "",
            Source::Text {
                body: String::new(),
            },
        );
        let end = run_upload(Arc::clone(&core), empty.clone()).await;
        assert!(matches!(end, End::Done(_)), "{end:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_folder_keeps_its_structure_and_resumes_after_a_stop() {
        let (fake, core, dir) = setup("folder").await;
        let root = dir.join("Show");
        std::fs::create_dir_all(root.join("Season 1/Extras")).unwrap();
        std::fs::create_dir_all(root.join("Empty")).unwrap();
        std::fs::write(root.join("a.txt"), b"alpha").unwrap();
        std::fs::write(root.join("Season 1/b.bin"), vec![7u8; 700_000]).unwrap();
        std::fs::write(root.join("Season 1/Extras/c.txt"), b"gamma").unwrap();
        let input = Input::scan(&root).unwrap();
        let source = Source::Folder {
            root: root.clone(),
            files: input.files.clone(),
            dirs: input.dirs.clone(),
        };
        let j = job(&core, "Show", "", source);
        // The last file is missing on the first try.
        std::fs::rename(root.join("a.txt"), dir.join("a.txt")).unwrap();
        let end = run_upload(Arc::clone(&core), j.clone()).await;
        assert!(matches!(end, End::Failed(_)), "{end:?}");
        std::fs::rename(dir.join("a.txt"), root.join("a.txt")).unwrap();
        let before = fake
            .state
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|c| *c == "u")
            .count();

        let retry = UploadJob {
            control: TransferControl::default(),
            ..j.clone()
        };
        let end = run_upload(Arc::clone(&core), retry).await;
        assert!(matches!(end, End::Done(_)), "{end:?}");
        let after = fake
            .state
            .lock()
            .unwrap()
            .commands
            .iter()
            .filter(|c| *c == "u")
            .count();
        assert!(
            after - before <= 3,
            "finished files were not uploaded again"
        );
        let got = fetch(&core, &link_of(&core, j.id), &dir).await;
        let names: Vec<&str> = got.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(
            names,
            [
                "Show/Season 1/Extras/c.txt",
                "Show/Season 1/b.bin",
                "Show/a.txt"
            ]
        );
        let open = core.open_account(EMAIL, None).await.unwrap();
        let tree = open.drive.read().unwrap();
        let show = tree.child_named(&tree.root, "Show").unwrap();
        assert!(tree.child_named(&show.handle, "Empty").is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn copies_a_public_link_and_notices_changed_sources() {
        let (fake, core, dir) = setup("import").await;
        let link = fake.add_public_file("song.flac", &[1, 2, 3, 4]);
        let j = job(
            &core,
            "song.flac",
            "Music",
            Source::Import {
                link: link.clone(),
                size: 4,
            },
        );
        let end = run_upload(Arc::clone(&core), j.clone()).await;
        assert!(matches!(end, End::Done(_)), "{end:?}");
        assert_eq!(
            fetch(&core, &link_of(&core, j.id), &dir).await[0].1,
            [1, 2, 3, 4]
        );

        let path = dir.join("x");
        std::fs::write(&path, b"12345").unwrap();
        let j = job(&core, "x", "", file_source(&path, 0, 9));
        let end = run_upload(Arc::clone(&core), j).await;
        assert!(
            matches!(&end, End::Failed(e) if e.contains("changed")),
            "{end:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
