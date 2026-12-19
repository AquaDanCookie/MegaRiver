use crate::config::security::decrypt_secret;
use crate::config::{AppConfig, ProxyProtocolHint, RemoteProxySource};
use crate::mega::containers::{
    extract_mega_urls_from_text, is_megacrypter_link, load_dlc_file, parse_elc_or_text_container,
    resolve_megacrypter_link,
};
use crate::mega::streamer::run_stream_server;
use crate::mega::uploader::{run_upload, UploadParams};
use crate::mega::{extract_mega_links, resolve_link, ResolvedMegaFile};
use crate::proxy::{
    batch_test_proxies, build_http_client, fetch_remote_proxy_list_with_hint, is_remote_list_url,
    to_raw_list_url, SmartProxyPool,
};
use crate::transfer::scheduler::{DownloadScheduler, DownloadSettings};
use crate::transfer::{TransferItem, TransferKind, TransferStatus, TransferStore};
use crate::ui::dialogs::{show_dialogs, ActiveDialog, DialogState, DialogSubmit};
use crate::ui::folder_picker::FolderPicker;
use crate::ui::settings::{show_settings_view, AccountDraft, SecurityDraft, SettingsTab};
use crate::ui::sidebar::{show_sidebar, NavView};
use crate::ui::smartproxy::{show_smartproxy_view, SmartProxyAction, SmartProxyUiState};
use crate::ui::task_detail::{show_task_detail, DetailAction};
use crate::ui::task_list::{show_task_workspace, TaskAction};
use crate::ui::theme::ThemeTokens;
use crate::ui::tools::{show_tools_view, ToolsAction, ToolsState};
use crate::ui::window_frame;
use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use tokio::runtime::Runtime;
use uuid::Uuid;

pub struct MegaRiverApp {
    pub cfg: AppConfig,
    pub runtime: Arc<Runtime>,
    pub store: Arc<RwLock<TransferStore>>,
    pub proxy_pool: Arc<RwLock<SmartProxyPool>>,
    pub scheduler: Arc<DownloadScheduler>,
    pub current_view: NavView,
    pub settings_tab: SettingsTab,
    pub selected_transfer: Option<Uuid>,
    pub search_query: String,
    pub dialog: DialogState,
    pub manual_proxy_editor: String,
    pub smartproxy_ui: SmartProxyUiState,
    pub account_draft: AccountDraft,
    pub security_draft: SecurityDraft,
    pub tools_state: ToolsState,
    pub resolving_count: Arc<AtomicUsize>,
    pub banner_error: Arc<RwLock<Option<String>>>,
    pub pending_folder_picks: Arc<RwLock<VecDeque<(Vec<ResolvedMegaFile>, PathBuf)>>>,
    pub pending_imported_links: Arc<RwLock<VecDeque<String>>>,
    pub pending_source_counts: Arc<RwLock<VecDeque<(String, usize)>>>,
    last_telemetry_tick: Instant,
    last_clipboard_poll: Instant,
    last_clipboard_text: String,
    last_queue_save: Instant,
}

impl MegaRiverApp {
    pub fn new(runtime: Arc<Runtime>) -> Self {
        let mut cfg = AppConfig::load();

        // Migrate legacy single `remote_list_url` into `remote_sources` automatically.
        if !cfg.smart_proxy.remote_list_url.trim().is_empty() {
            let legacy = cfg.smart_proxy.remote_list_url.trim().to_string();
            if !cfg
                .smart_proxy
                .remote_sources
                .iter()
                .any(|s| s.url == legacy)
            {
                cfg.smart_proxy.remote_sources.push(RemoteProxySource {
                    url: legacy,
                    protocol: ProxyProtocolHint::Auto,
                    last_loaded_count: 0,
                });
            }
            cfg.smart_proxy.remote_list_url.clear();
        }

        let proxy_pool = SmartProxyPool::from_config(&cfg.smart_proxy);
        let manual_proxy_editor = proxy_editor_text(&cfg.smart_proxy);
        let download_dir = cfg.download_dir.clone();
        let scheduler = DownloadScheduler::new(download_settings(&cfg));

        let mut store = TransferStore::default();
        if cfg.persist_queue {
            store.load_from_disk(&AppConfig::queue_path());
        }

        let mut app = Self {
            tools_state: ToolsState::with_defaults(download_dir.clone()),
            cfg,
            runtime,
            store: Arc::new(RwLock::new(store)),
            proxy_pool: Arc::new(RwLock::new(proxy_pool)),
            scheduler,
            current_view: NavView::Active,
            settings_tab: SettingsTab::Appearance,
            selected_transfer: None,
            search_query: String::new(),
            dialog: DialogState {
                download_dir,
                ..Default::default()
            },
            manual_proxy_editor,
            smartproxy_ui: SmartProxyUiState::default(),
            account_draft: AccountDraft::default(),
            security_draft: SecurityDraft::default(),
            resolving_count: Arc::new(AtomicUsize::new(0)),
            banner_error: Arc::new(RwLock::new(None)),
            pending_folder_picks: Arc::new(RwLock::new(VecDeque::new())),
            pending_imported_links: Arc::new(RwLock::new(VecDeque::new())),
            pending_source_counts: Arc::new(RwLock::new(VecDeque::new())),
            last_telemetry_tick: Instant::now(),
            last_clipboard_poll: Instant::now(),
            last_clipboard_text: String::new(),
            last_queue_save: Instant::now(),
        };

        app.runtime.spawn(
            Arc::clone(&app.scheduler).run(Arc::clone(&app.store), Arc::clone(&app.proxy_pool)),
        );
        // Queued downloads saved by an older version have no file keys: load their links
        // again so they can start.
        let unlinked: Vec<Uuid> = app
            .store
            .read()
            .map(|s| {
                s.items
                    .iter()
                    .filter(|i| {
                        i.kind == TransferKind::Download
                            && i.status == TransferStatus::Queued
                            && i.file.is_none()
                    })
                    .map(|i| i.id)
                    .collect()
            })
            .unwrap_or_default();
        app.relink_downloads(unlinked);

        // Auto-fetch saved remote proxy list URLs at startup when SmartProxy is enabled.
        if app.cfg.smart_proxy.enabled && !app.cfg.smart_proxy.remote_sources.is_empty() {
            app.fetch_all_remote_sources();
        }
        app
    }

    fn custom_proxy_url(&self) -> Option<String> {
        if self.cfg.custom_proxy.enabled && !self.cfg.custom_proxy.proxy_url.trim().is_empty() {
            Some(self.cfg.custom_proxy.proxy_url.trim().to_string())
        } else {
            None
        }
    }

    fn append_diagnostic_log(&self, line: &str) {
        if !self.cfg.enable_log_file {
            return;
        }
        let path = AppConfig::log_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
        {
            let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S");
            let _ = writeln!(f, "[{ts}] {line}");
        }
    }

    /// Adds downloads to the end of the queue, like MegaBasterd. The scheduler starts them
    /// from the top of the list as slots free up.
    fn spawn_resolved_files(&mut self, files: Vec<ResolvedMegaFile>, dest_dir: PathBuf) {
        if let Ok(mut s) = self.store.write() {
            for file in files {
                s.items.push(download_item(
                    file,
                    &dest_dir,
                    self.cfg.slots_per_download,
                    "Queued for download",
                ));
            }
        }
        self.scheduler.wake();
    }

    /// Resolves the source links of downloads that have no file details (restored from an
    /// older queue file, or retried before that) and fills them in so they can start.
    /// Each distinct link is resolved once.
    fn relink_downloads(&mut self, ids: Vec<Uuid>) {
        let mut groups: HashMap<String, Vec<(Uuid, PathBuf)>> = HashMap::new();
        if let Ok(s) = self.store.read() {
            for item in s.items.iter().filter(|i| ids.contains(&i.id)) {
                groups
                    .entry(item.source.clone())
                    .or_default()
                    .push((item.id, item.target_path.clone()));
            }
        }
        let cproxy = self.custom_proxy_url();
        for (source, entries) in groups {
            let store = Arc::clone(&self.store);
            let scheduler = Arc::clone(&self.scheduler);
            let resolving = Arc::clone(&self.resolving_count);
            let cproxy = cproxy.clone();
            resolving.fetch_add(1, Ordering::Relaxed);
            self.runtime.spawn(async move {
                let resolved = match build_http_client(cproxy.as_deref()) {
                    Err(e) => Err(e),
                    Ok(client) if is_megacrypter_link(&source) => {
                        resolve_megacrypter_link(&client, &source, None)
                            .await
                            .map(|f| vec![f])
                    }
                    Ok(client) => resolve_link(&client, &source).await,
                };
                resolving.fetch_sub(1, Ordering::Relaxed);
                if let Ok(mut s) = store.write() {
                    for (id, target) in entries {
                        let Some(item) = s.items.iter_mut().find(|i| i.id == id) else {
                            continue;
                        };
                        match &resolved {
                            Ok(files) => {
                                match files.iter().find(|f| target.ends_with(f.relative_path())) {
                                    Some(f) => {
                                        item.file = Some(f.clone());
                                        item.push_log("Link loaded again, waiting in queue");
                                    }
                                    None => {
                                        let msg =
                                            "This file is no longer in the shared link".to_string();
                                        item.push_log(msg.clone());
                                        item.status = TransferStatus::Failed(msg);
                                    }
                                }
                            }
                            Err(e) => {
                                let msg = format!("Couldn't load the link again: {e}");
                                item.push_log(msg.clone());
                                item.status = TransferStatus::Failed(msg);
                            }
                        }
                    }
                }
                scheduler.wake();
            });
        }
    }

    fn queue_mega_downloads(
        &mut self,
        raw_links: String,
        password: Option<String>,
        dest_dir: PathBuf,
    ) {
        let links = extract_mega_links(&raw_links);
        if links.is_empty() {
            return;
        }
        if let Ok(mut err) = self.banner_error.write() {
            *err = None;
        }
        self.append_diagnostic_log(&format!("Resolving {} link(s)", links.len()));

        let slots = self.cfg.slots_per_download;
        let custom_proxy = self.custom_proxy_url();

        for link in links {
            let store = Arc::clone(&self.store);
            let scheduler = Arc::clone(&self.scheduler);
            let resolving = Arc::clone(&self.resolving_count);
            let banner_error = Arc::clone(&self.banner_error);
            let folder_picks = Arc::clone(&self.pending_folder_picks);
            let dir = dest_dir.clone();
            let pw = password.clone();
            let cproxy = custom_proxy.clone();

            resolving.fetch_add(1, Ordering::Relaxed);
            self.runtime.spawn(async move {
                let client = match build_http_client(cproxy.as_deref()) {
                    Ok(c) => c,
                    Err(e) => {
                        if let Ok(mut b) = banner_error.write() {
                            *b = Some(e);
                        }
                        resolving.fetch_sub(1, Ordering::Relaxed);
                        return;
                    }
                };

                let resolved = if is_megacrypter_link(&link) {
                    resolve_megacrypter_link(&client, &link, pw.as_deref())
                        .await
                        .map(|f| vec![f])
                } else {
                    resolve_link(&client, &link).await
                };
                resolving.fetch_sub(1, Ordering::Relaxed);

                match resolved {
                    // Folder links always open the picker, even with a single file.
                    Ok(files)
                        if files.len() > 1 || files.iter().any(|f| !f.folder_path.is_empty()) =>
                    {
                        if let Ok(mut q) = folder_picks.write() {
                            q.push_back((files, dir));
                        }
                    }
                    Ok(files) => {
                        if let Ok(mut s) = store.write() {
                            for file in files {
                                s.items
                                    .push(download_item(file, &dir, slots, "Resolved metadata"));
                            }
                        }
                        scheduler.wake();
                    }
                    Err(e) => {
                        if let Ok(mut b) = banner_error.write() {
                            *b = Some(format!("Link error: {e}"));
                        }
                    }
                }
            });
        }
    }

    fn import_dlc_path(&mut self, path: PathBuf) {
        let resolving = Arc::clone(&self.resolving_count);
        let banner_error = Arc::clone(&self.banner_error);
        let imported = Arc::clone(&self.pending_imported_links);
        let cproxy = self.custom_proxy_url();

        resolving.fetch_add(1, Ordering::Relaxed);
        self.runtime.spawn(async move {
            let client = match build_http_client(cproxy.as_deref()) {
                Ok(c) => c,
                Err(e) => {
                    if let Ok(mut b) = banner_error.write() {
                        *b = Some(e);
                    }
                    resolving.fetch_sub(1, Ordering::Relaxed);
                    return;
                }
            };
            let res = load_dlc_file(&client, &path).await;
            resolving.fetch_sub(1, Ordering::Relaxed);
            match res {
                Ok(links) => {
                    if let Ok(mut q) = imported.write() {
                        q.push_back(links.join("\n"));
                    }
                }
                Err(e) => {
                    if let Ok(mut b) = banner_error.write() {
                        *b = Some(format!("DLC import failed: {e}"));
                    }
                }
            }
        });
    }

    fn import_elc_path(&mut self, path: PathBuf) {
        match std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read file: {e}"))
            .and_then(|raw| parse_elc_or_text_container(&raw))
        {
            Ok(links) => {
                if !self.dialog.links_input.is_empty() && !self.dialog.links_input.ends_with('\n') {
                    self.dialog.links_input.push('\n');
                }
                self.dialog.links_input.push_str(&links.join("\n"));
                self.dialog.download_dir = self.cfg.download_dir.clone();
                self.dialog.active = ActiveDialog::AddDownload;
            }
            Err(e) => {
                if let Ok(mut b) = self.banner_error.write() {
                    *b = Some(format!("ELC/Text import failed: {e}"));
                }
            }
        }
    }

    fn queue_upload(&mut self, local_path: PathBuf) {
        let name = local_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("upload.bin")
            .to_string();
        let total = std::fs::metadata(&local_path).map(|m| m.len()).unwrap_or(0);
        let raw_sid = self
            .cfg
            .accounts
            .first()
            .and_then(|a| a.session_id.clone())
            .unwrap_or_default();

        let session_id = if raw_sid.starts_with("enc:") {
            match self.security_draft.unlocked_password.as_deref() {
                Some(mp) => decrypt_secret(&raw_sid, mp).unwrap_or_default(),
                None => {
                    if let Ok(mut b) = self.banner_error.write() {
                        *b = Some(
                            "MEGA account session is locked. Unlock Master Password in Settings -> Advanced."
                                .into(),
                        );
                    }
                    return;
                }
            }
        } else {
            raw_sid
        };

        let item = TransferItem::new(
            TransferKind::Upload,
            name,
            local_path.display().to_string(),
            local_path.clone(),
            total,
            1,
        );
        let id = item.id;
        let control = item.control.clone();
        if let Ok(mut s) = self.store.write() {
            s.items.insert(0, item);
        }

        let store = Arc::clone(&self.store);
        let speed_limit = self.cfg.upload_speed_limit_kbps;
        self.runtime.spawn(async move {
            run_upload(
                UploadParams {
                    transfer_id: id,
                    local_path,
                    session_id,
                    speed_limit_kbps: speed_limit,
                    control,
                },
                store,
            )
            .await;
        });
    }

    fn start_stream(&mut self, raw_link: String) {
        let store = Arc::clone(&self.store);
        let resolving = Arc::clone(&self.resolving_count);
        let banner_error = Arc::clone(&self.banner_error);
        let port = self.cfg.stream_port;
        let cproxy = self.custom_proxy_url();

        resolving.fetch_add(1, Ordering::Relaxed);
        self.runtime.spawn(async move {
            let client = match build_http_client(cproxy.as_deref()) {
                Ok(c) => c,
                Err(e) => {
                    if let Ok(mut b) = banner_error.write() {
                        *b = Some(e);
                    }
                    resolving.fetch_sub(1, Ordering::Relaxed);
                    return;
                }
            };

            let resolved = resolve_link(&client, &raw_link).await;
            resolving.fetch_sub(1, Ordering::Relaxed);

            match resolved {
                Ok(mut files) if !files.is_empty() => {
                    let file = files.remove(0);
                    let item = TransferItem::new(
                        TransferKind::Stream,
                        file.name.clone(),
                        file.source_link.clone(),
                        PathBuf::from("Local HTTP Stream"),
                        file.size,
                        1,
                    );
                    let id = item.id;
                    let control = item.control.clone();
                    if let Ok(mut s) = store.write() {
                        s.items.insert(0, item);
                    }
                    run_stream_server(id, file, port, control, store).await;
                }
                Ok(_) => {
                    if let Ok(mut b) = banner_error.write() {
                        *b = Some("No streamable file found at this MEGA link.".into());
                    }
                }
                Err(e) => {
                    if let Ok(mut b) = banner_error.write() {
                        *b = Some(format!("Stream link error: {e}"));
                    }
                }
            }
        });
    }

    fn poll_clipboard_if_enabled(&mut self) {
        if !self.cfg.clipboard_monitor {
            return;
        }
        let now = Instant::now();
        if now.duration_since(self.last_clipboard_poll) < Duration::from_secs(2) {
            return;
        }
        self.last_clipboard_poll = now;

        let Ok(mut clipboard) = arboard::Clipboard::new() else {
            return;
        };
        let Ok(text) = clipboard.get_text() else {
            return;
        };
        if text == self.last_clipboard_text || text.trim().is_empty() {
            return;
        }
        self.last_clipboard_text = text.clone();

        let found = extract_mega_urls_from_text(&text);
        if found.is_empty() {
            return;
        }
        let joined = found.join("\n");
        self.append_diagnostic_log(&format!(
            "Clipboard monitor detected {} link(s)",
            found.len()
        ));

        if self.cfg.auto_start_clipboard_links {
            let dir = self.cfg.download_dir.clone();
            self.queue_mega_downloads(joined, None, dir);
        } else {
            if !self.dialog.links_input.is_empty() && !self.dialog.links_input.ends_with('\n') {
                self.dialog.links_input.push('\n');
            }
            self.dialog.links_input.push_str(&joined);
            self.dialog.download_dir = self.cfg.download_dir.clone();
            self.dialog.active = ActiveDialog::AddDownload;
        }
    }

    fn check_smartproxy_auto_refresh(&mut self) {
        let mins = self.cfg.smart_proxy.refresh_interval_minutes;
        if !self.cfg.smart_proxy.enabled
            || mins == 0
            || self.cfg.smart_proxy.remote_sources.is_empty()
        {
            return;
        }
        let should_refresh = self
            .proxy_pool
            .read()
            .map(|p| {
                !p.refreshing
                    && p.last_refreshed_at
                        .map(|t| t.elapsed() >= Duration::from_secs(mins * 60))
                        .unwrap_or(true)
            })
            .unwrap_or(false);

        if should_refresh {
            self.fetch_all_remote_sources();
        }
    }

    /// Saves the SmartProxy box. Each line is a proxy or a link to a proxy list; the
    /// lines decide both lists, so deleting a link line removes that list.
    fn apply_proxy_editor(&mut self) {
        let (manual, urls) = split_proxy_editor(&self.manual_proxy_editor);
        let sp = &mut self.cfg.smart_proxy;
        let had_new_list = urls
            .iter()
            .any(|u| sp.remote_sources.iter().all(|s| &s.url != u));
        let previous = std::mem::take(&mut sp.remote_sources);
        sp.remote_sources = urls
            .into_iter()
            .map(|url| {
                previous
                    .iter()
                    .find(|s| s.url == url)
                    .cloned()
                    .unwrap_or(RemoteProxySource {
                        url,
                        protocol: ProxyProtocolHint::Auto,
                        last_loaded_count: 0,
                    })
            })
            .collect();
        sp.manual_proxies = manual;
        // Adding a list is a clear sign SmartProxy should be on (same as MegaBasterd).
        if had_new_list {
            sp.enabled = true;
        }
        let _ = self.cfg.save();
        self.manual_proxy_editor = proxy_editor_text(&self.cfg.smart_proxy);

        if let Ok(mut pool) = self.proxy_pool.write() {
            pool.sync_settings(&self.cfg.smart_proxy);
        }
        if self.cfg.smart_proxy.remote_sources.is_empty() {
            let has_proxies = {
                let Ok(mut pool) = self.proxy_pool.write() else {
                    return;
                };
                let manual = &self.cfg.smart_proxy.manual_proxies;
                pool.replace_proxies(manual.iter().map(String::as_str), "http");
                pool.last_refresh_error = None;
                pool.last_refresh_status = None;
                !pool.entries.is_empty()
            };
            if has_proxies {
                let pool_arc = Arc::clone(&self.proxy_pool);
                self.runtime.spawn(async move {
                    batch_test_proxies(pool_arc).await;
                });
            }
        } else {
            // Rebuilds the pool from the manual proxies plus every list, then tests it.
            self.fetch_all_remote_sources();
        }
    }

    fn fetch_all_remote_sources(&mut self) {
        let sources = self.cfg.smart_proxy.remote_sources.clone();
        if sources.is_empty() {
            return;
        }
        if let Ok(mut pool) = self.proxy_pool.write() {
            pool.refreshing = true;
            pool.last_refresh_error = None;
            pool.last_refresh_status = None;
        }
        let pool_arc = Arc::clone(&self.proxy_pool);
        let counts_arc = Arc::clone(&self.pending_source_counts);
        let manual_lines = self.cfg.smart_proxy.manual_proxies.clone();

        self.runtime.spawn(async move {
            let mut combined = Vec::new();
            let mut errors = Vec::new();

            for src in sources {
                match fetch_remote_proxy_list_with_hint(&src.url, src.protocol).await {
                    Ok((list, _scheme)) => {
                        let n = list.len();
                        if let Ok(mut q) = counts_arc.write() {
                            q.push_back((src.url.clone(), n));
                        }
                        combined.extend(list);
                    }
                    Err(e) => errors.push(format!("{}: {e}", src.url)),
                }
            }

            let mut loaded_any = false;
            if let Ok(mut pool) = pool_arc.write() {
                pool.refreshing = false;
                pool.last_refreshed_at = Some(Instant::now());
                pool.replace_proxies(manual_lines.iter().map(String::as_str), "http");
                let added = pool.append_proxies(combined.iter().map(String::as_str), "http");
                if !combined.is_empty() {
                    pool.last_refresh_status = Some(format!(
                        "Loaded {added} proxies across remote URLs. Testing them against MEGA."
                    ));
                }
                if !errors.is_empty() {
                    pool.last_refresh_error = Some(errors.join(" | "));
                }
                loaded_any = !pool.entries.is_empty();
            }
            if loaded_any {
                batch_test_proxies(pool_arc).await;
            }
        });
    }

    fn handle_task_actions(&mut self, actions: Vec<TaskAction>) {
        for action in actions {
            match action {
                TaskAction::OpenAddDownload => {
                    self.dialog.download_dir = self.cfg.download_dir.clone();
                    self.dialog.active = ActiveDialog::AddDownload;
                }
                TaskAction::OpenAddUpload => {
                    self.dialog.active = ActiveDialog::AddUpload;
                }
                TaskAction::OpenStreamDialog => {
                    self.dialog.active = ActiveDialog::AddStream;
                }
                TaskAction::ToggleClipboardMonitor => {
                    self.cfg.clipboard_monitor = !self.cfg.clipboard_monitor;
                    let _ = self.cfg.save();
                }
                TaskAction::TogglePause(id) => {
                    if let Ok(mut s) = self.store.write() {
                        if let Some(item) = s.items.iter_mut().find(|i| i.id == id) {
                            let now_paused = !item.control.paused.load(Ordering::Relaxed);
                            item.control.paused.store(now_paused, Ordering::Relaxed);
                            item.status = if now_paused {
                                item.push_log("Paused by user");
                                TransferStatus::Paused
                            } else {
                                item.push_log("Resumed by user");
                                TransferStatus::Running
                            };
                        }
                    }
                }
                TaskAction::Retry(id) => {
                    // Same file, same place: back into the queue, at its current position.
                    let needs_link = self.store.write().ok().and_then(|mut s| {
                        let item = s.items.iter_mut().find(|i| i.id == id)?;
                        item.requeue();
                        item.push_log("Retry requested, queued again");
                        Some(item.file.is_none())
                    });
                    if needs_link == Some(true) {
                        self.relink_downloads(vec![id]);
                    }
                    self.scheduler.wake();
                }
                TaskAction::MoveUp(id)
                | TaskAction::MoveDown(id)
                | TaskAction::MoveToTop(id)
                | TaskAction::MoveToBottom(id) => {
                    if let Ok(mut s) = self.store.write() {
                        match action {
                            TaskAction::MoveUp(_) => s.move_up(id),
                            TaskAction::MoveDown(_) => s.move_down(id),
                            TaskAction::MoveToTop(_) => s.move_to_top(id),
                            _ => s.move_to_bottom(id),
                        }
                    }
                    self.scheduler.wake();
                }
                TaskAction::Cancel(id) => {
                    // Stops the transfer and takes it off the list, like MegaBasterd's X.
                    if let Ok(mut s) = self.store.write() {
                        if let Some(item) = s.items.iter().find(|i| i.id == id) {
                            item.control.cancelled.store(true, Ordering::Relaxed);
                        }
                        s.items.retain(|i| i.id != id);
                    }
                    if self.selected_transfer == Some(id) {
                        self.selected_transfer = None;
                    }
                    self.scheduler.wake();
                }
                TaskAction::RequestCancelAll => {
                    let count = self
                        .store
                        .read()
                        .map(|s| s.items.iter().filter(|i| i.status.is_active()).count())
                        .unwrap_or(0);
                    if count > 0 {
                        self.dialog.cancel_all_count = count;
                        self.dialog.active = ActiveDialog::ConfirmCancelAll;
                    }
                }
                TaskAction::Remove(id) => {
                    if let Ok(mut s) = self.store.write() {
                        s.items.retain(|i| i.id != id);
                    }
                    if self.selected_transfer == Some(id) {
                        self.selected_transfer = None;
                    }
                }
                TaskAction::OpenFolder(id) => {
                    if let Ok(s) = self.store.read() {
                        if let Some(item) = s.items.iter().find(|i| i.id == id) {
                            let target =
                                item.target_path.parent().unwrap_or(&self.cfg.download_dir);
                            let _ = open::that(target);
                        }
                    }
                }
                TaskAction::Select(id) => {
                    self.selected_transfer = if self.selected_transfer == Some(id) {
                        None
                    } else {
                        Some(id)
                    };
                }
                TaskAction::PauseAll => {
                    if let Ok(mut s) = self.store.write() {
                        for item in &mut s.items {
                            if item.status == TransferStatus::Running {
                                item.control.paused.store(true, Ordering::Relaxed);
                                item.status = TransferStatus::Paused;
                            }
                        }
                    }
                }
                TaskAction::ResumeAll => {
                    if let Ok(mut s) = self.store.write() {
                        for item in &mut s.items {
                            if item.status == TransferStatus::Paused {
                                item.control.paused.store(false, Ordering::Relaxed);
                                item.status = TransferStatus::Running;
                            }
                        }
                    }
                }
                TaskAction::ClearFinished => {
                    if let Ok(mut s) = self.store.write() {
                        s.items.retain(|i| i.status.is_active());
                    }
                    if let Some(sel) = self.selected_transfer {
                        let exists = self
                            .store
                            .read()
                            .map(|s| s.items.iter().any(|i| i.id == sel))
                            .unwrap_or(false);
                        if !exists {
                            self.selected_transfer = None;
                        }
                    }
                }
            }
        }
    }

    /// Stops every unfinished transfer and removes it from the list. Finished, failed and
    /// cancelled entries stay so their history is kept.
    fn cancel_all(&mut self) {
        if let Ok(mut s) = self.store.write() {
            for item in s.items.iter().filter(|i| i.status.is_active()) {
                item.control.cancelled.store(true, Ordering::Relaxed);
            }
            s.items.retain(|i| !i.status.is_active());
            if let Some(sel) = self.selected_transfer {
                if !s.items.iter().any(|i| i.id == sel) {
                    self.selected_transfer = None;
                }
            }
        }
        self.scheduler.wake();
    }

    fn handle_smartproxy_actions(&mut self, actions: Vec<SmartProxyAction>) {
        for action in actions {
            match action {
                SmartProxyAction::FetchAllRemoteSources => {
                    self.fetch_all_remote_sources();
                }
                SmartProxyAction::ApplyManualList => self.apply_proxy_editor(),
                SmartProxyAction::ImportFile(path) => match std::fs::read_to_string(&path) {
                    Ok(content) => {
                        if !self.manual_proxy_editor.is_empty()
                            && !self.manual_proxy_editor.ends_with('\n')
                        {
                            self.manual_proxy_editor.push('\n');
                        }
                        self.manual_proxy_editor.push_str(&content);
                        self.apply_proxy_editor();
                    }
                    Err(e) => {
                        if let Ok(mut pool) = self.proxy_pool.write() {
                            pool.last_refresh_error =
                                Some(format!("Could not read {}: {e}", path.display()));
                        }
                    }
                },
                SmartProxyAction::TestAllProxies => {
                    let pool_arc = Arc::clone(&self.proxy_pool);
                    self.runtime.spawn(async move {
                        batch_test_proxies(pool_arc).await;
                    });
                }
                SmartProxyAction::StopTesting => {
                    if let Ok(pool) = self.proxy_pool.read() {
                        pool.test_stop_flag.store(true, Ordering::Relaxed);
                    }
                }
                SmartProxyAction::RemoveFailed => {
                    if let Ok(mut pool) = self.proxy_pool.write() {
                        pool.remove_failed();
                    }
                }
                SmartProxyAction::ResetHealth => {
                    if let Ok(mut pool) = self.proxy_pool.write() {
                        pool.reset_all_health();
                    }
                }
                SmartProxyAction::SaveConfig => {
                    if let Ok(mut pool) = self.proxy_pool.write() {
                        pool.sync_settings(&self.cfg.smart_proxy);
                    }
                    let _ = self.cfg.save();
                }
            }
        }
    }
}

/// Text for the SmartProxy box: the manual proxies followed by the list links.
fn download_settings(cfg: &AppConfig) -> DownloadSettings {
    DownloadSettings {
        max_parallel: cfg.max_concurrent_downloads.max(1),
        slots: cfg.slots_per_download,
        speed_limit_kbps: cfg.download_speed_limit_kbps,
        custom_proxy: (cfg.custom_proxy.enabled && !cfg.custom_proxy.proxy_url.trim().is_empty())
            .then(|| cfg.custom_proxy.proxy_url.trim().to_string()),
    }
}

/// A queued download for `file`, saved under `dest_dir` at the file's folder path.
fn download_item(
    file: ResolvedMegaFile,
    dest_dir: &std::path::Path,
    slots: usize,
    log: &str,
) -> TransferItem {
    let mut item = TransferItem::new(
        TransferKind::Download,
        file.name.clone(),
        file.source_link.clone(),
        dest_dir.join(file.relative_path()),
        file.size,
        slots,
    );
    item.push_log(log);
    item.file = Some(file);
    item
}

fn proxy_editor_text(sp: &crate::config::SmartProxyConfig) -> String {
    let (mut lines, _) = split_proxy_editor(&sp.manual_proxies.join("\n"));
    for src in &sp.remote_sources {
        if !lines.contains(&src.url) {
            lines.push(src.url.clone());
        }
    }
    lines.join("\n")
}

/// Splits the SmartProxy box into (proxy lines, list links). A line is a list link if it
/// is an http(s) URL with a path (a proxy address has none) or MegaBasterd's
/// `#PROXY_LIST_URL <link>`. GitHub page links are rewritten to the raw file.
fn split_proxy_editor(text: &str) -> (Vec<String>, Vec<String>) {
    let mut proxies: Vec<String> = Vec::new();
    let mut urls: Vec<String> = Vec::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let url = if let Some(rest) = line.strip_prefix("#PROXY_LIST_URL") {
            Some(rest.trim())
        } else if is_remote_list_url(line) {
            Some(line)
        } else {
            None
        };
        match url {
            Some(u) if !u.is_empty() => {
                let u = to_raw_list_url(u);
                if !urls.contains(&u) {
                    urls.push(u);
                }
            }
            Some(_) => {}
            None if line.starts_with('#') => {}
            None => {
                if !proxies.iter().any(|p| p == line) {
                    proxies.push(line.to_string());
                }
            }
        }
    }
    (proxies, urls)
}

impl eframe::App for MegaRiverApp {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        window_frame::inject_pending_release(ctx, raw_input);
    }

    /// Transparent so the desktop shows through outside the rounded window corners.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        let _ = self.cfg.save();
        if self.cfg.persist_queue {
            if let Ok(s) = self.store.read() {
                let _ = s.save_to_disk(&AppConfig::queue_path());
            }
        }
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let now = Instant::now();
        let dt = now.duration_since(self.last_telemetry_tick).as_secs_f64();
        if dt >= 0.5 {
            if let Ok(mut s) = self.store.write() {
                s.tick_telemetry(dt);
            }
            self.last_telemetry_tick = now;
        }
        if self.cfg.persist_queue
            && now.duration_since(self.last_queue_save) >= Duration::from_secs(15)
        {
            if let Ok(s) = self.store.read() {
                let _ = s.save_to_disk(&AppConfig::queue_path());
            }
            self.last_queue_save = now;
        }
        ctx.request_repaint_after(Duration::from_millis(500));

        self.poll_clipboard_if_enabled();
        self.check_smartproxy_auto_refresh();

        // Update loaded proxy counts on saved remote sources.
        if let Ok(mut q) = self.pending_source_counts.write() {
            let mut updated = false;
            while let Some((url, count)) = q.pop_front() {
                if let Some(src) = self
                    .cfg
                    .smart_proxy
                    .remote_sources
                    .iter_mut()
                    .find(|s| s.url == url)
                {
                    src.last_loaded_count = count;
                    updated = true;
                }
            }
            if updated {
                let _ = self.cfg.save();
            }
        }

        if self.dialog.active == ActiveDialog::None {
            if let Some((files, dir)) = self
                .pending_folder_picks
                .write()
                .ok()
                .and_then(|mut q| q.pop_front())
            {
                self.dialog.folder_picker = FolderPicker::new(files, dir);
                self.dialog.active = ActiveDialog::FolderPicker;
            }
        }

        if let Some(links_text) = self
            .pending_imported_links
            .write()
            .ok()
            .and_then(|mut q| q.pop_front())
        {
            if !self.dialog.links_input.is_empty() && !self.dialog.links_input.ends_with('\n') {
                self.dialog.links_input.push('\n');
            }
            self.dialog.links_input.push_str(&links_text);
            self.dialog.download_dir = self.cfg.download_dir.clone();
            self.dialog.active = ActiveDialog::AddDownload;
        }

        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::N)) {
            self.dialog.download_dir = self.cfg.download_dir.clone();
            self.dialog.active = ActiveDialog::AddDownload;
        }
        if ctx.input(|i| i.modifiers.ctrl && i.key_pressed(egui::Key::U)) {
            self.dialog.active = ActiveDialog::AddUpload;
        }

        let tokens = ThemeTokens::from_customization(&self.cfg.ui);
        tokens.apply_to_egui(ctx, &self.cfg.ui);

        let proxy_available = self
            .proxy_pool
            .read()
            .map(|p| p.available_count())
            .unwrap_or(0);

        let mut pending_task_actions = Vec::new();
        let mut pending_proxy_actions = Vec::new();
        let mut pending_tools_actions = Vec::new();
        let mut settings_changed = false;

        // Everything sits inside one root panel; see window_frame::show_root.
        window_frame::show_root(ctx, &tokens, |root| {
            // Before the sidebar so the title bar spans the full window width.
            window_frame::show_title_bar(root, "MegaRiver", &tokens);

            let sidebar_out = {
                let store_guard = self.store.read().unwrap();
                show_sidebar(
                    root,
                    &mut self.current_view,
                    &mut self.cfg,
                    &store_guard,
                    proxy_available,
                    &tokens,
                )
            };
            if sidebar_out.open_add_download {
                self.dialog.download_dir = self.cfg.download_dir.clone();
                self.dialog.active = ActiveDialog::AddDownload;
            }
            if sidebar_out.theme_toggled {
                let _ = self.cfg.save();
            }

            let mut inspector_shown = false;
            if matches!(
                self.current_view,
                NavView::Active
                    | NavView::Completed
                    | NavView::AllTransfers
                    | NavView::Uploads
                    | NavView::Streams
            ) {
                if let Some(sel_id) = self.selected_transfer {
                    let selected_item = self
                        .store
                        .read()
                        .ok()
                        .and_then(|s| s.items.iter().find(|i| i.id == sel_id).cloned());
                    if let Some(item) = selected_item {
                        inspector_shown = true;
                        if let Some(detail_action) = show_task_detail(root, &item, &tokens) {
                            match detail_action {
                                DetailAction::Close => self.selected_transfer = None,
                                DetailAction::OpenFolder => {
                                    let target =
                                        item.target_path.parent().unwrap_or(&self.cfg.download_dir);
                                    let _ = open::that(target);
                                }
                                DetailAction::CopyStreamUrl(u) => {
                                    ctx.copy_text(u);
                                }
                                DetailAction::OpenStreamUrl(u) => {
                                    let _ = open::that(u);
                                }
                            }
                        }
                    }
                }
            }

            egui::CentralPanel::default()
                .frame(
                    egui::Frame::NONE
                        .fill(tokens.bg)
                        .corner_radius(window_frame::outer_corners(
                            ctx,
                            &tokens,
                            false,
                            false,
                            false,
                            !inspector_shown,
                        ))
                        .inner_margin(egui::Margin::same(20)),
                )
                .show_inside(&mut window_frame::content_ui(root), |ui| {
                    match self.current_view {
                        NavView::Active
                        | NavView::Completed
                        | NavView::AllTransfers
                        | NavView::Uploads
                        | NavView::Streams => {
                            let store_guard = self.store.read().unwrap();
                            let err_text = self.banner_error.read().ok().and_then(|g| g.clone());
                            pending_task_actions = show_task_workspace(
                                ui,
                                self.current_view,
                                &store_guard,
                                &mut self.search_query,
                                self.selected_transfer,
                                self.resolving_count.load(Ordering::Relaxed),
                                self.cfg.clipboard_monitor,
                                err_text.as_deref(),
                                &tokens,
                            );
                        }
                        NavView::SmartProxy => {
                            let pool_guard = self.proxy_pool.read().unwrap();
                            pending_proxy_actions = show_smartproxy_view(
                                ui,
                                &mut self.cfg,
                                &pool_guard,
                                &mut self.manual_proxy_editor,
                                &mut self.smartproxy_ui,
                                &tokens,
                            );
                        }
                        NavView::Tools => {
                            pending_tools_actions =
                                show_tools_view(ui, &mut self.tools_state, &tokens);
                        }
                        NavView::Settings => {
                            settings_changed = show_settings_view(
                                ui,
                                &mut self.settings_tab,
                                &mut self.cfg,
                                &mut self.account_draft,
                                &mut self.security_draft,
                                &tokens,
                            );
                        }
                    }
                });
        });

        self.handle_task_actions(pending_task_actions);
        self.handle_smartproxy_actions(pending_proxy_actions);
        for act in pending_tools_actions {
            match act {
                ToolsAction::ImportDlcFile(p) => self.import_dlc_path(p),
                ToolsAction::ImportElcFile(p) => self.import_elc_path(p),
            }
        }
        if settings_changed {
            self.scheduler.set_settings(download_settings(&self.cfg));
            let _ = self.cfg.save();
        }

        if let Some(submitted) = show_dialogs(ctx, &mut self.dialog, &tokens) {
            match submitted {
                DialogSubmit::Downloads {
                    links,
                    password,
                    dir,
                } => {
                    self.current_view = NavView::Active;
                    self.queue_mega_downloads(links, password, dir);
                }
                DialogSubmit::ImportDlc(path) => {
                    self.import_dlc_path(path);
                }
                DialogSubmit::FolderSelection { files, dir } => {
                    self.current_view = NavView::Active;
                    self.spawn_resolved_files(files, dir);
                }
                DialogSubmit::Upload { file_path } => {
                    self.current_view = NavView::Uploads;
                    self.queue_upload(file_path);
                }
                DialogSubmit::Stream { link } => {
                    self.current_view = NavView::Streams;
                    self.start_stream(link);
                }
                DialogSubmit::CancelAll => self.cancel_all(),
            }
        }

        window_frame::paint_window_border(ctx, &tokens);
        window_frame::handle_resize_edges(ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AccentPreset, CornerStyle, DensityMode, ThemeMode};

    #[test]
    fn renders_all_views_themes_and_modals_without_panics() {
        let rt = Arc::new(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        );
        let mut app = MegaRiverApp::new(rt);
        let ctx = egui::Context::default();

        let sample = TransferItem::new(
            TransferKind::Download,
            "sample.iso".into(),
            "https://mega.nz/file/AbCd#Key".into(),
            PathBuf::from("/tmp/sample.iso"),
            10_485_760,
            6,
        );
        let sample_id = sample.id;
        app.store.write().unwrap().items.push(sample);
        app.selected_transfer = Some(sample_id);

        let views = [
            NavView::Active,
            NavView::Completed,
            NavView::AllTransfers,
            NavView::Uploads,
            NavView::Streams,
            NavView::SmartProxy,
            NavView::Tools,
            NavView::Settings,
        ];

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            app.cfg.ui.theme_mode = mode;
            for accent in AccentPreset::PRESETS {
                app.cfg.ui.accent_preset = accent;
                for view in views {
                    app.current_view = view;
                    let _ = ctx.run(egui::RawInput::default(), |ctx| {
                        let tokens = ThemeTokens::from_customization(&app.cfg.ui);
                        tokens.apply_to_egui(ctx, &app.cfg.ui);
                        window_frame::show_root(ctx, &tokens, |root| {
                            window_frame::show_title_bar(root, "MegaRiver", &tokens);
                            let store_guard = app.store.read().unwrap();
                            let _ = show_sidebar(
                                root,
                                &mut app.current_view,
                                &mut app.cfg,
                                &store_guard,
                                0,
                                &tokens,
                            );
                            egui::CentralPanel::default().show_inside(
                                &mut window_frame::content_ui(root),
                                |ui| match view {
                                    NavView::SmartProxy => {
                                        let pool = app.proxy_pool.read().unwrap();
                                        let _ = show_smartproxy_view(
                                            ui,
                                            &mut app.cfg,
                                            &pool,
                                            &mut app.manual_proxy_editor,
                                            &mut app.smartproxy_ui,
                                            &tokens,
                                        );
                                    }
                                    NavView::Tools => {
                                        let _ = show_tools_view(ui, &mut app.tools_state, &tokens);
                                    }
                                    NavView::Settings => {
                                        for tab in [
                                            SettingsTab::Appearance,
                                            SettingsTab::Transfers,
                                            SettingsTab::Accounts,
                                            SettingsTab::Advanced,
                                        ] {
                                            app.settings_tab = tab;
                                            let _ = show_settings_view(
                                                ui,
                                                &mut app.settings_tab,
                                                &mut app.cfg,
                                                &mut app.account_draft,
                                                &mut app.security_draft,
                                                &tokens,
                                            );
                                        }
                                    }
                                    _ => {
                                        let _ = show_task_workspace(
                                            ui,
                                            view,
                                            &store_guard,
                                            &mut app.search_query,
                                            app.selected_transfer,
                                            0,
                                            app.cfg.clipboard_monitor,
                                            None,
                                            &tokens,
                                        );
                                    }
                                },
                            );
                        });
                        window_frame::paint_window_border(ctx, &tokens);
                        window_frame::handle_resize_edges(ctx);
                    });
                }
            }
        }

        for dlg in [
            ActiveDialog::AddDownload,
            ActiveDialog::AddUpload,
            ActiveDialog::AddStream,
            ActiveDialog::FolderPicker,
            ActiveDialog::ConfirmCancelAll,
        ] {
            app.dialog.active = dlg;
            app.cfg.ui.density = DensityMode::Compact;
            app.cfg.ui.corner_style = CornerStyle::Sharp;
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
            let _ = ctx.run(input, |ctx| {
                let tokens = ThemeTokens::from_customization(&app.cfg.ui);
                let _ = show_dialogs(ctx, &mut app.dialog, &tokens);
            });
            assert_eq!(app.dialog.active, ActiveDialog::None);
        }
    }
}

#[cfg(test)]
mod proxy_editor_tests {
    use super::*;

    #[test]
    fn splits_proxies_from_list_links_one_per_line() {
        let text = "#PROXY_LIST_URL https://example.com/list.txt
  https://github.com/TheSpeedX/PROXY-List/blob/master/http.txt
127.0.0.1:8080

10.0.0.2:3128:user:pass
socks5://127.0.0.1:1080
# a comment
127.0.0.1:8080
https://raw.githubusercontent.com/TheSpeedX/SOCKS-List/master/socks5.txt";
        let (proxies, urls) = split_proxy_editor(text);
        assert_eq!(
            proxies,
            vec![
                "127.0.0.1:8080",
                "10.0.0.2:3128:user:pass",
                "socks5://127.0.0.1:1080"
            ]
        );
        assert_eq!(
            urls,
            vec![
                "https://example.com/list.txt",
                "https://raw.githubusercontent.com/TheSpeedX/PROXY-List/master/http.txt",
                "https://raw.githubusercontent.com/TheSpeedX/SOCKS-List/master/socks5.txt",
            ]
        );
    }

    #[test]
    fn box_shows_saved_proxies_and_list_links() {
        let mut sp = crate::config::SmartProxyConfig::default();
        sp.manual_proxies = vec!["127.0.0.1:8080".into()];
        sp.remote_sources.push(RemoteProxySource {
            url: "https://raw.githubusercontent.com/TheSpeedX/PROXY-List/master/http.txt".into(),
            protocol: ProxyProtocolHint::Auto,
            last_loaded_count: 2064,
        });
        assert_eq!(
            proxy_editor_text(&sp),
            "127.0.0.1:8080\nhttps://raw.githubusercontent.com/TheSpeedX/PROXY-List/master/http.txt"
        );
    }
}

#[cfg(test)]
mod window_inset_tests {
    use super::*;

    /// Nothing may be visible in the transparent ring around the window (see
    /// window_frame::OUTER_INSET), at the default and minimum window sizes. Catches panels
    /// whose content overflows and drags the layout past the bottom edge.
    #[test]
    fn nothing_draws_past_the_window_inset() {
        // Current-thread runtime that is never driven: startup tasks (remote proxy list
        // fetches) never run, so the test stays offline and never rewrites the config.
        let runtime = Arc::new(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap(),
        );
        let mut app = MegaRiverApp::new(runtime);
        let ctx = egui::Context::default();
        for (w, h) in [(1120.0, 720.0), (720.0, 480.0)] {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w, h),
            ));
            let mut frame_out = None;
            for _ in 0..3 {
                frame_out = Some(ctx.run(raw.clone(), |ctx| {
                    eframe::App::update(&mut app, ctx, &mut eframe::Frame::_new_kittest());
                }));
            }
            let out = frame_out.unwrap();
            let mut n = 0;
            for clipped in &out.shapes {
                let r = clipped
                    .shape
                    .visual_bounding_rect()
                    .intersect(clipped.clip_rect);
                if r.is_positive() && (r.max.y > h - 2.0 + 0.5 || r.max.x > w - 2.0 + 0.5) {
                    n += 1;
                    let kind = format!("{:?}", clipped.shape)
                        .chars()
                        .take(90)
                        .collect::<String>();
                    println!("{w}x{h} visible past inset: {r:?} {kind}");
                }
            }
            assert_eq!(n, 0, "{w}x{h}: shapes drawn past the window inset");
        }
    }
}
