//! State and services shared by the window and the background tasks.

pub mod accounts;
pub mod automation;
pub mod backup;
pub mod bandwidth;
pub mod desktop;
pub mod doctor;
pub mod drive;
pub mod history;
pub mod log;
pub mod mail;
pub mod quota;
pub mod sources;
pub mod update;
pub mod vault;
pub mod video;

use crate::config::{AppConfig, ProxyScope};
use crate::mega::api::Api;
use crate::mega::ResolvedMegaFile;
use crate::proxy::{build_http_client, SavedPool, SmartProxyPool};
use crate::transfer::{SavedTransferEntry, TransferItem, TransferStore};
use accounts::AccountBook;
use automation::Automation;
use bandwidth::Bandwidth;
use history::History;
use log::{Area, DebugLog};
use quota::Waits;
use reqwest::Client;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tokio::sync::Notify;
use vault::Vault;

/// How one batch of links should be downloaded.
#[derive(Debug, Clone, Default)]
pub struct DownloadRequest {
    pub dir: PathBuf,
    pub password: Option<String>,
    pub smart_proxy: bool,
    pub account: Option<String>,
    /// Queue folder links in full without opening the picker.
    pub whole_folders: bool,
}

/// Messages from background work to the window.
pub enum UiEvent {
    Toast(String),
    Error(String),
    PickFolder(Vec<ResolvedMegaFile>, DownloadRequest),
    /// Opens the download editor with these links.
    AddLinks(String),
    /// A MegaCrypter link needs a password; the links go back into the editor.
    /// Links to retry, whether a wrong password was given, and the choices made for them.
    AskPassword(String, bool, DownloadRequest),
    /// Account that needs a two-factor code, and whether one was just refused.
    AskCode(String, bool),
    /// Text to place on the clipboard and what to say about it.
    Copy(String, String),
    ShowRecoveryKey(String, String),
    /// Background work changed the settings.
    SetConfig(Box<AppConfig>),
    Exit,
}

/// A long operation shown in the status line with a Cancel button.
pub struct Job {
    id: u64,
    pub label: Mutex<String>,
    pub cancelled: AtomicBool,
}

impl Job {
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn set_label(&self, label: impl Into<String>) {
        *self.label.lock().unwrap() = label.into();
    }
}

/// Keeps a job in the status line for as long as it lives.
pub struct JobGuard {
    core: Arc<Core>,
    pub job: Arc<Job>,
}

impl std::ops::Deref for JobGuard {
    type Target = Job;
    fn deref(&self) -> &Job {
        &self.job
    }
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        let id = self.job.id;
        self.core.jobs.lock().unwrap().retain(|j| j.id != id);
        self.core.repaint();
    }
}

pub struct Core {
    cfg: RwLock<Arc<AppConfig>>,
    pub vault: Vault,
    pub log: DebugLog,
    pub history: History,
    pub waits: Waits,
    pub accounts: AccountBook,
    pub automation: Automation,
    pub store: RwLock<TransferStore>,
    pub proxies: RwLock<SmartProxyPool>,
    pub down: Bandwidth,
    pub up: Bandwidth,
    pub streams: crate::mega::streamer::StreamServer,
    pub video: video::VideoCache,
    pub mail: Arc<mail::MailState>,
    pub check: RwLock<drive::CheckReport>,
    rt: tokio::runtime::Handle,
    wake: Notify,
    events: Mutex<VecDeque<UiEvent>>,
    repaint: RwLock<Option<egui::Context>>,
    clients: Mutex<HashMap<Option<String>, Client>>,
    pub jobs: Mutex<Vec<Arc<Job>>>,
    /// Set once the queue has been read, so an early exit never saves an empty one.
    loaded: AtomicBool,
    pub api_base: String,
    pub urls: Urls,
}

/// Web services besides MEGA itself.
pub struct Urls {
    pub releases: String,
    pub mail: String,
    pub dlc_keys: String,
}

impl Default for Urls {
    fn default() -> Self {
        Self {
            releases: "https://api.github.com/repos/AquaDanCookie/MegaRiver/releases?per_page=20"
                .into(),
            mail: "https://api.mail.tm".into(),
            dlc_keys: "https://service.jdownloader.org/dlcrypt/service.php".into(),
        }
    }
}

impl Core {
    pub async fn start(cfg: AppConfig) -> Arc<Self> {
        let (vault, problem) = Vault::open(&AppConfig::data_dir()).await;
        let proxies = SmartProxyPool::new(&cfg.smart_proxy, SavedPool::default());
        let core = Arc::new(Self {
            log: DebugLog::default(),
            history: History::default(),
            waits: Waits::load(),
            accounts: AccountBook::default(),
            automation: Automation::default(),
            store: RwLock::new(TransferStore::default()),
            proxies: RwLock::new(proxies),
            down: Bandwidth::new(cfg.download_speed_limit_kbps),
            up: Bandwidth::new(cfg.upload_speed_limit_kbps),
            streams: Default::default(),
            video: Default::default(),
            mail: Default::default(),
            check: Default::default(),
            rt: tokio::runtime::Handle::current(),
            wake: Notify::new(),
            events: Mutex::default(),
            repaint: RwLock::default(),
            clients: Mutex::default(),
            jobs: Mutex::default(),
            loaded: AtomicBool::new(false),
            api_base: "https://g.api.mega.co.nz".into(),
            urls: Urls::default(),
            cfg: RwLock::new(Arc::new(cfg)),
            vault,
        });
        core.apply_config();
        if let Some(e) = problem {
            core.emit(UiEvent::Error(format!(
                "{e}. Saved accounts, queue and history stay locked until this is fixed under Settings, Security."
            )));
        }
        core.load_vault();
        core
    }

    /// Reads everything the vault protects. Runs at startup and again after unlocking.
    pub fn load_vault(self: &Arc<Self>) {
        static LOADING: Mutex<()> = Mutex::new(());
        let _one_at_a_time = LOADING.lock().unwrap();
        if self.vault.is_locked() || self.loaded.load(Ordering::Relaxed) {
            return;
        }
        self.accounts.load(&self.vault);
        for old in &self.cfg().accounts {
            self.accounts.add_known_address(&old.email);
        }
        self.automation.load(&self.vault);
        self.history.load(&self.vault);
        if let Some(saved) = self.vault.load::<SavedPool>("proxies") {
            let cfg = self.cfg();
            let mut pool = self.proxies.write().unwrap();
            *pool = SmartProxyPool::new(&cfg.smart_proxy, saved);
        }
        // The queue of version 0.2 was a plain file. It is removed after the first save.
        let old_queue = AppConfig::data_dir().join("queue.json");
        let queue = self
            .vault
            .load::<Vec<SavedTransferEntry>>("queue")
            .or_else(|| serde_json::from_slice(&std::fs::read(&old_queue).ok()?).ok());
        if let (Some(entries), true) = (queue, self.cfg().persist_queue) {
            let mut store = self.store.write().unwrap();
            let mut items: Vec<TransferItem> =
                entries.into_iter().map(TransferItem::from_saved).collect();
            items.append(&mut store.items);
            store.items = items;
        }
        // Only now, or a save in between would replace the stored queue with an empty one.
        self.loaded.store(true, Ordering::Relaxed);
        if old_queue.exists() && self.save_queue().is_ok() {
            let _ = std::fs::remove_file(old_queue);
        }
        self.wake();
    }

    fn save_queue(&self) -> Result<(), String> {
        let entries = if self.cfg().persist_queue {
            self.store.read().unwrap().to_saved()
        } else {
            Vec::new()
        };
        self.vault.save("queue", &entries)
    }

    /// Writes everything that changed. Called every few seconds and on exit.
    pub fn save_state(&self) {
        if !self.loaded.load(Ordering::Relaxed) || self.vault.is_locked() {
            return;
        }
        let _ = self.save_queue();
        self.history.save_if_changed(&self.vault);
        self.accounts.save_if_changed(&self.vault);
        let changes = self.proxies.write().unwrap().take_changes();
        if let Some(pool) = changes {
            let _ = self.vault.save("proxies", &pool);
        }
    }

    /// Stops writing to the profile, so files replaced on disk survive until the restart.
    pub fn freeze_state(&self) {
        self.loaded.store(false, Ordering::Relaxed);
    }

    pub fn is_frozen(&self) -> bool {
        !self.loaded.load(Ordering::Relaxed) && !self.vault.is_locked()
    }

    pub fn cfg(&self) -> Arc<AppConfig> {
        Arc::clone(&self.cfg.read().unwrap())
    }

    pub fn set_cfg(&self, cfg: AppConfig) {
        *self.cfg.write().unwrap() = Arc::new(cfg);
        self.apply_config();
        self.wake();
    }

    fn apply_config(&self) {
        let cfg = self.cfg();
        self.down.set_limit(cfg.download_speed_limit_kbps);
        self.up.set_limit(cfg.upload_speed_limit_kbps);
        self.log
            .configure(cfg.record_debug_log, cfg.enable_log_file);
        self.proxies.write().unwrap().configure(&cfg.smart_proxy);
    }

    pub fn set_repaint(&self, ctx: &egui::Context) {
        *self.repaint.write().unwrap() = Some(ctx.clone());
    }

    pub fn repaint(&self) {
        if let Some(ctx) = &*self.repaint.read().unwrap() {
            ctx.request_repaint();
        }
    }

    pub fn emit(&self, event: UiEvent) {
        self.events.lock().unwrap().push_back(event);
        self.repaint();
    }

    pub fn toast(&self, text: impl Into<String>) {
        self.emit(UiEvent::Toast(text.into()));
    }

    pub fn fail(&self, text: impl Into<String>) {
        self.emit(UiEvent::Error(text.into()));
    }

    pub fn take_events(&self) -> Vec<UiEvent> {
        self.events.lock().unwrap().drain(..).collect()
    }

    pub fn add_log(&self, area: Area, text: impl Into<String>) {
        self.log.add(area, text);
    }

    /// Lets the scheduler look at the queue now instead of at its next check.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    pub async fn woken(&self) {
        self.wake.notified().await;
    }

    /// Runs background work from the window's thread.
    pub fn spawn(&self, work: impl std::future::Future<Output = ()> + Send + 'static) {
        self.rt.spawn(work);
    }

    pub fn job(self: &Arc<Self>, label: impl Into<String>) -> JobGuard {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let job = Arc::new(Job {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            label: Mutex::new(label.into()),
            cancelled: AtomicBool::new(false),
        });
        self.jobs.lock().unwrap().push(Arc::clone(&job));
        self.repaint();
        JobGuard {
            core: Arc::clone(self),
            job,
        }
    }

    /// HTTP client for a part of the app, following the general proxy settings.
    pub fn http(&self, scope: ProxyScope) -> Result<Client, String> {
        let proxy = self.cfg().general_proxy.url_for(scope);
        let mut clients = self.clients.lock().unwrap();
        if let Some(c) = clients.get(&proxy) {
            return Ok(c.clone());
        }
        let client = build_http_client(proxy.as_deref())?;
        clients.insert(proxy, client.clone());
        Ok(client)
    }

    /// Anonymous MEGA API access.
    pub fn api(&self, scope: ProxyScope) -> Result<Api, String> {
        Ok(Api::new(self.http(scope)?).with_base(&self.api_base))
    }

    #[cfg(test)]
    pub async fn for_tests(api_base: &str) -> Arc<Self> {
        let mut cfg = AppConfig::default();
        cfg.persist_queue = false;
        let core = Self::start(cfg).await;
        let mut core = Arc::into_inner(core).expect("nothing else holds it yet");
        core.api_base = api_base.into();
        core.urls = Urls {
            releases: format!("{api_base}/releases"),
            mail: format!("{api_base}/mail"),
            dlc_keys: format!("{api_base}/dlc"),
        };
        Arc::new(core)
    }
}
