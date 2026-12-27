//! Everything that puts downloads in the queue, and the loops that keep running in the
//! background: watched folder, proxy lists and saving.

use super::log::Area;
use super::vault::{open_with, seal_with};
use super::{Core, DownloadRequest, UiEvent};
use crate::config::{write_private, AppConfig, ProxyScope};
use crate::mega::containers::{
    inline_dlc, open_dlc, resolve_megacrypter_link, PASSWORD_REQUIRED, WRONG_PASSWORD,
};
use crate::mega::links::{extract_links, is_megacrypter_link};
use crate::mega::{resolve_link, safe_path_part, ResolvedMegaFile};
use crate::proxy::fetch_proxy_list;
use crate::services::quota::now;
use crate::transfer::{TransferItem, TransferKind};
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

const FOLDER_CACHE_SECONDS: i64 = 24 * 3600;
const MAX_TEXT_FILE: u64 = 2 * 1024 * 1024;

fn is_folder(files: &[ResolvedMegaFile]) -> bool {
    files.len() > 1 || files.iter().any(|f| !f.folder_path.is_empty())
}

/// Folder listings are sealed with a key made from the link itself, so the cache is only
/// readable by someone who already has the link.
fn cache_entry(link: &str) -> (PathBuf, [u8; 32]) {
    let key: [u8; 32] = Sha256::digest(link.as_bytes()).into();
    let id: String = Sha256::digest(key)[..12]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let path = AppConfig::data_dir()
        .join("folders")
        .join(format!("{id}.sealed"));
    (path, key)
}

fn cached_folder(link: &str) -> Option<Vec<ResolvedMegaFile>> {
    let (path, key) = cache_entry(link);
    let plain = open_with(&key, &std::fs::read(path).ok()?)?;
    let (time, files): (i64, Vec<ResolvedMegaFile>) = serde_json::from_slice(&plain).ok()?;
    (now() - time < FOLDER_CACHE_SECONDS).then_some(files)
}

fn cache_folder(link: &str, files: &[ResolvedMegaFile]) {
    let (path, key) = cache_entry(link);
    if let Ok(plain) = serde_json::to_vec(&(now(), files)) {
        let _ = write_private(&path, &seal_with(&key, &plain));
    }
}

/// `Links 2 to 5: reason` for runs of the same error.
fn group_errors(errors: &[(usize, String)], total: usize) -> String {
    if total == 1 {
        return errors.first().map(|(_, e)| e.clone()).unwrap_or_default();
    }
    let mut out = Vec::new();
    let mut i = 0;
    while i < errors.len() {
        let mut j = i;
        while j + 1 < errors.len()
            && errors[j + 1].1 == errors[i].1
            && errors[j + 1].0 == errors[j].0 + 1
        {
            j += 1;
        }
        let (a, b) = (errors[i].0 + 1, errors[j].0 + 1);
        out.push(if a == b {
            format!("Link {a}: {}", errors[i].1)
        } else {
            format!("Links {a} to {b}: {}", errors[i].1)
        });
        i = j + 1;
    }
    out.join("\n")
}

impl Core {
    /// Starts the background loops. Called once.
    pub fn spawn_loops(self: &Arc<Self>) {
        tokio::spawn(crate::transfer::scheduler::run(Arc::clone(self)));
        let core = Arc::clone(self);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(Duration::from_secs(5)).await;
                let core = Arc::clone(&core);
                let _ = tokio::task::spawn_blocking(move || core.save_state()).await;
            }
        });
        tokio::spawn(Arc::clone(self).watch_folder());
        tokio::spawn(Arc::clone(self).keep_proxies_fresh());
        if self.cfg().desktop.check_updates {
            let core = Arc::clone(self);
            tokio::spawn(async move { core.check_for_updates(false).await });
        }
    }

    pub fn default_request(&self) -> DownloadRequest {
        let cfg = self.cfg();
        DownloadRequest {
            dir: cfg.download_dir.clone(),
            password: None,
            smart_proxy: cfg.smart_proxy.enabled,
            account: cfg.downloads.account.clone(),
            whole_folders: cfg.downloads.add_folders_directly,
        }
    }

    async fn resolve_one(
        self: &Arc<Self>,
        link: &str,
        req: &DownloadRequest,
        fresh: bool,
    ) -> Result<Vec<ResolvedMegaFile>, String> {
        let scope = ProxyScope::Downloads;
        if is_megacrypter_link(link) {
            let http = self.http(scope)?;
            let mut file =
                resolve_megacrypter_link(&http, link, req.password.as_deref(), None).await?;
            // A session is only ever shared with hosts the user listed.
            let host = url::Url::parse(link)
                .ok()
                .and_then(|u| u.host_str().map(str::to_string));
            let trusted = &self.cfg().downloads.megacrypter_hosts;
            if host.is_some_and(|h| trusted.contains(&h)) {
                file.account = req.account.clone();
                file.download_url = None;
            }
            return Ok(vec![file]);
        }
        if !fresh {
            if let Some(files) = cached_folder(link) {
                return Ok(self.with_owner(files, req));
            }
        }
        let mut api = self.api(scope)?;
        if let Some(email) = &req.account {
            let open = self.with_account(email).await?;
            api = api.with_sid(open.session.api.sid.clone());
        }
        let files = resolve_link(&api, link).await?;
        if is_folder(&files) {
            cache_folder(link, &files);
        }
        Ok(self.with_owner(files, req))
    }

    fn with_owner(
        &self,
        mut files: Vec<ResolvedMegaFile>,
        req: &DownloadRequest,
    ) -> Vec<ResolvedMegaFile> {
        for f in &mut files {
            f.account = req.account.clone();
        }
        files
    }

    /// Resolves every link and queues the files. Folders open the picker unless the batch
    /// asked for whole folders. Links that failed go back to the user with the reason.
    pub async fn add_links(self: Arc<Self>, text: String, req: DownloadRequest) {
        let mut links = extract_links(&text);
        for dlc in inline_dlc(&text) {
            match self.read_dlc(&dlc).await {
                Ok(found) => links.extend(found),
                Err(e) => self.fail(e),
            }
        }
        if links.is_empty() {
            self.fail("No MEGA or MegaCrypter links found in this text");
            return;
        }
        let total = links.len();
        let label = if total == 1 {
            "Reading the link".to_string()
        } else {
            format!("Reading {total} links")
        };
        let job = self.job(label);
        let fresh = self.cfg().downloads.always_reload_folders || req.whole_folders;
        let mut results = futures_util::stream::iter(links.clone().into_iter().enumerate())
            .map(|(i, link)| {
                let (core, req) = (Arc::clone(&self), req.clone());
                async move { (i, core.resolve_one(&link, &req, fresh).await) }
            })
            .buffered(4);
        let mut errors = Vec::new();
        let mut locked = Vec::new();
        let mut wrong = false;
        let mut queued = 0;
        while let Some((i, result)) = results.next().await {
            if job.is_cancelled() {
                return;
            }
            job.set_label(format!("Reading links: {} of {total}", i + 1));
            match result {
                Ok(files) if is_folder(&files) && !req.whole_folders => {
                    self.emit(UiEvent::PickFolder(files, req.clone()));
                }
                Ok(files) => queued += self.queue_files(files, &req),
                Err(e) if e == PASSWORD_REQUIRED || e == WRONG_PASSWORD => {
                    locked.push(links[i].clone());
                    wrong |= e == WRONG_PASSWORD;
                }
                Err(e) => errors.push((i, e)),
            }
        }
        self.add_log(
            Area::Download,
            format!(
                "{} queued, {} failed",
                crate::transfer::count(queued, "file"),
                crate::transfer::count(errors.len() + locked.len(), "link")
            ),
        );
        if !errors.is_empty() {
            self.fail(group_errors(&errors, total));
        }
        if !locked.is_empty() {
            self.emit(UiEvent::AskPassword(locked.join("\n"), wrong, req.clone()));
        }
    }

    /// Reads a folder link again, bypassing the saved listing.
    pub async fn reload_folder(self: Arc<Self>, link: String, req: DownloadRequest) {
        let _job = self.job("Reading the folder again");
        match self.resolve_one(&link, &req, true).await {
            Ok(files) => self.emit(UiEvent::PickFolder(files, req)),
            Err(e) => self.fail(e),
        }
    }

    /// Adds files to the end of the queue and returns how many were added.
    pub fn queue_files(&self, files: Vec<ResolvedMegaFile>, req: &DownloadRequest) -> usize {
        let cfg = self.cfg();
        let total = files.len();
        let mut count = 0;
        let mut store = self.store.write().unwrap();
        for file in files {
            let target = req.dir.join(file.relative_path());
            if store.is_queued(&file, &target) {
                continue;
            }
            count += 1;
            let mut item = TransferItem::new(
                TransferKind::Download,
                file.name.clone(),
                if file.private {
                    format!("Drive of {}", file.account.as_deref().unwrap_or("account"))
                } else {
                    file.source_link.clone()
                },
                target,
                file.size,
                cfg.slots_per_download,
            );
            item.held = cfg.downloads.freeze;
            item.smart_proxy = req.smart_proxy;
            item.temp_dir = cfg.downloads.temp_dir.clone();
            item.file = Some(file);
            store.items.push(item);
        }
        drop(store);
        if count < total {
            let skipped = crate::transfer::count(total - count, "file");
            self.toast(format!("{skipped} already in the queue"));
        }
        self.wake();
        count
    }

    /// Queues files and folders from an account's own drive.
    pub async fn queue_from_drive(
        self: Arc<Self>,
        email: String,
        handles: Vec<String>,
        dir: PathBuf,
    ) -> Result<(), String> {
        let open = self.with_account(&email).await?;
        let mut files: Vec<ResolvedMegaFile> = Vec::new();
        let mut folders = Vec::new();
        {
            let tree = open.drive.read().unwrap();
            for h in &handles {
                // A selected folder already covers a selection inside it.
                let nested = handles.iter().any(|o| o != h && tree.is_inside(h, o));
                if !nested {
                    let (f, empty) = tree.download_entries(h, &email);
                    files.extend(f);
                    folders.extend(empty);
                }
            }
        }
        for path in folders {
            let rel: PathBuf = path.iter().map(|p| safe_path_part(p)).collect();
            std::fs::create_dir_all(dir.join(rel)).map_err(|e| e.to_string())?;
        }
        let req = DownloadRequest {
            dir,
            ..self.default_request()
        };
        let n = self.queue_files(files, &req);
        self.toast(format!(
            "{} added to downloads",
            crate::transfer::count(n, "file")
        ));
        Ok(())
    }

    /// Resolves the links of downloads restored from version 0.2 without file details.
    pub async fn relink_old_downloads(self: Arc<Self>) {
        let mut groups: HashMap<String, Vec<(uuid::Uuid, PathBuf)>> = HashMap::new();
        for item in &self.store.read().unwrap().items {
            if item.kind == TransferKind::Download && item.status.is_active() && item.file.is_none()
            {
                groups
                    .entry(item.source.clone())
                    .or_default()
                    .push((item.id, item.target_path.clone()));
            }
        }
        for (link, items) in groups {
            let resolved = self.resolve_one(&link, &self.default_request(), true).await;
            for (id, target) in items {
                let found = match &resolved {
                    Ok(files) => files
                        .iter()
                        .find(|f| target.ends_with(f.relative_path()))
                        .cloned()
                        .ok_or("This file is no longer in the shared link".to_string()),
                    Err(e) => Err(e.clone()),
                };
                match found {
                    Ok(f) => {
                        if let Some(i) = self.store.write().unwrap().get_mut(id) {
                            i.file = Some(f);
                        }
                    }
                    Err(e) => self.finish_transfer(id, crate::transfer::End::Failed(e)),
                }
            }
        }
        self.wake();
    }

    pub async fn read_dlc(&self, raw: &str) -> Result<Vec<String>, String> {
        open_dlc(&self.http(ProxyScope::Misc)?, &self.urls.dlc_keys, raw).await
    }

    /// Opens a DLC file and puts its links in the editor.
    pub async fn import_dlc(self: Arc<Self>, path: PathBuf) {
        let _job = self.job("Opening the DLC container");
        let result = match read_text(&path) {
            Ok(raw) => self.read_dlc(&raw).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(links) => self.emit(UiEvent::AddLinks(links.join("\n"))),
            Err(e) => self.fail(e),
        }
    }

    async fn watch_folder(self: Arc<Self>) {
        // Files that failed are only tried again after they change.
        let mut failed: HashMap<PathBuf, std::time::SystemTime> = HashMap::new();
        let mut last: Option<Instant> = None;
        loop {
            // Short steps, so a changed folder or interval doesn't wait for the old one.
            tokio::time::sleep(Duration::from_secs(1)).await;
            let cfg = self.cfg();
            let every = Duration::from_secs(cfg.downloads.watch_seconds.clamp(5, 3600));
            if last.is_some_and(|t| t.elapsed() < every) {
                continue;
            }
            let Some(dir) = cfg
                .downloads
                .watch_folder
                .clone()
                .filter(|_| cfg.downloads.watch_enabled)
            else {
                continue;
            };
            last = Some(Instant::now());
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let is_txt = path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("txt"));
                let Some(meta) = entry.metadata().ok().filter(|m| m.is_file() && is_txt) else {
                    continue;
                };
                let modified = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                if failed.get(&path) == Some(&modified) {
                    continue;
                }
                if let Err(e) = self.import_watched(&dir, &path).await {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    self.fail(format!("Watched file {name}: {e}"));
                    failed.insert(path, modified);
                }
            }
        }
    }

    /// Queues every link of a watched file, or none, then moves it to `processed/`.
    async fn import_watched(self: &Arc<Self>, dir: &Path, path: &Path) -> Result<(), String> {
        let links = extract_links(&read_text(path)?);
        if links.is_empty() {
            return Err("it contains no links".into());
        }
        let req = DownloadRequest {
            whole_folders: true,
            ..self.default_request()
        };
        let mut files = Vec::new();
        for link in &links {
            files.extend(self.resolve_one(link, &req, true).await?);
        }
        let done = dir.join("processed");
        std::fs::create_dir_all(&done).map_err(|e| e.to_string())?;
        let target = crate::tools::unused_path(&done.join(path.file_name().unwrap_or_default()));
        std::fs::rename(path, target).map_err(|e| e.to_string())?;
        let n = self.queue_files(files, &req);
        self.toast(format!(
            "{} added from the watched folder",
            crate::transfer::count(n, "file")
        ));
        Ok(())
    }

    async fn keep_proxies_fresh(self: Arc<Self>) {
        let mut first = true;
        loop {
            let cfg = self.cfg();
            let sp = &cfg.smart_proxy;
            let due = if std::mem::take(&mut first) {
                sp.refresh_on_start
            } else {
                let last = self.proxies.read().unwrap().last_refresh.unwrap_or(0);
                let every = sp.refresh_interval_minutes as i64 * 60;
                every > 0 && now() - last >= every
            };
            if due && sp.enabled && !sp.remote_sources.is_empty() {
                self.refresh_proxy_lists().await;
            }
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    }

    /// Downloads every remote list again. A list that fails keeps its last contents.
    pub async fn refresh_proxy_lists(self: &Arc<Self>) {
        let sources = {
            let mut pool = self.proxies.write().unwrap();
            if pool.refreshing {
                return;
            }
            pool.refreshing = true;
            pool.error = None;
            pool.cfg.remote_sources.clone()
        };
        let http = self.http(ProxyScope::Misc);
        let results: Vec<_> = futures_util::stream::iter(sources)
            .map(|s| {
                let http = http.clone();
                async move {
                    let list = match http {
                        Ok(c) => fetch_proxy_list(&c, &s.url, s.protocol).await,
                        Err(e) => Err(e),
                    };
                    (s.url, list)
                }
            })
            .buffer_unordered(8)
            .collect()
            .await;
        let mut pool = self.proxies.write().unwrap();
        let mut errors = Vec::new();
        for (url, list) in results {
            match list {
                Ok(l) => pool.set_list(&url, l),
                Err(e) => {
                    let file = url.rsplit('/').next().unwrap_or(&url).to_string();
                    errors.push(format!("{file}: {e}"));
                }
            }
        }
        pool.rebuild();
        pool.refreshing = false;
        pool.last_refresh = Some(now());
        pool.status = Some(format!("{} proxies loaded", pool.entries.len()));
        pool.error = (!errors.is_empty()).then(|| errors.join("\n"));
        self.log.add(
            Area::Proxy,
            format!(
                "Lists refreshed: {} proxies, {} failed",
                pool.entries.len(),
                errors.len()
            ),
        );
        drop(pool);
        self.repaint();
        self.wake();
    }
}

pub fn read_text(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("Could not read the file: {e}"))?;
    if meta.len() > MAX_TEXT_FILE {
        return Err("The file is larger than 2 MB".into());
    }
    let raw = std::fs::read(path).map_err(|e| format!("Could not read the file: {e}"))?;
    String::from_utf8(raw).map_err(|_| "The file is not UTF-8 text".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mega::fake::FakeMega;

    #[test]
    fn repeated_errors_are_grouped() {
        let e = |i, s: &str| (i, s.to_string());
        let errors = [e(0, "gone"), e(1, "gone"), e(3, "gone"), e(4, "bad key")];
        assert_eq!(
            group_errors(&errors, 9),
            "Links 1 to 2: gone\nLink 4: gone\nLink 5: bad key"
        );
        assert_eq!(group_errors(&errors[..1], 1), "gone");
    }

    #[tokio::test]
    async fn watched_text_files_are_queued_and_moved() {
        let fake = FakeMega::start().await;
        let core = Core::for_tests(&fake.base).await;
        let mut cfg = (*core.cfg()).clone();
        cfg.downloads.freeze = true;
        core.set_cfg(cfg);
        let dir = std::env::temp_dir().join(format!("megariver_watch_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let list = dir.join("list.txt");
        let good = fake.add_public_file("a.bin", b"abc");
        let gone = "https://mega.nz/file/AbCd1234#abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQ";
        std::fs::write(&list, format!("{good}\n{gone}")).unwrap();
        // One dead link keeps the whole file for another try.
        assert!(core.import_watched(&dir, &list).await.is_err());
        assert!(list.exists() && core.store.read().unwrap().items.is_empty());
        std::fs::write(&list, format!("name: {good}")).unwrap();
        core.import_watched(&dir, &list).await.unwrap();
        assert!(!list.exists() && dir.join("processed/list.txt").exists());
        let store = core.store.read().unwrap();
        assert_eq!(store.items.len(), 1);
        assert!(store.items[0].held, "frozen downloads wait for the user");
        drop(store);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
