//! The window: pages, dialogs and what connects them to the background services.

use crate::config::AppConfig;
use crate::mega::links::extract_links;
use crate::services::desktop::DesktopRequests;
use crate::services::log::Area;
use crate::services::quota::DIRECT;
use crate::services::update::{UpdateState, STATE};
use crate::services::{Core, UiEvent};
use crate::transfer::{TransferKind, TransferStatus};
use crate::ui::accounts::AccountsUi;
use crate::ui::dialogs::{Confirm, Dialogs};
use crate::ui::folder_picker::FolderPicker;
use crate::ui::history::{delete_question, HistoryUi};
use crate::ui::settings::{show_settings_view, SettingsTab, SettingsUi};
use crate::ui::sidebar::{show_sidebar, NavView, SidebarBadges};
use crate::ui::smartproxy::{show_smartproxy_view, SmartProxyAction, SmartProxyUiState};
use crate::ui::streaming::StreamingUi;
use crate::ui::task_detail::{show_task_detail, DetailAction};
use crate::ui::task_list::{
    banner, copyable_link, show_task_workspace, TaskAction, WorkspaceStatus,
};
use crate::ui::theme::ThemeTokens;
use crate::ui::tools::ToolsUi;
use crate::ui::widgets::count;
use crate::ui::window_frame;
use egui::RichText;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// What should happen after the window closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AfterClose {
    Quit,
    /// Keep working in the tray until the window is asked for again.
    Hide,
}

pub struct MegaRiverApp {
    pub core: Arc<Core>,
    /// Working copy the pages edit. Applied and saved when a page reports a change.
    pub cfg: AppConfig,
    pub view: NavView,
    pub requests: Arc<DesktopRequests>,
    pub tray_visible: Arc<AtomicBool>,
    pub after_close: AfterClose,
    pub dialogs: Dialogs,
    selected: Option<Uuid>,
    search: String,
    settings: SettingsUi,
    accounts: AccountsUi,
    history: HistoryUi,
    streaming: StreamingUi,
    proxies: SmartProxyUiState,
    tools: ToolsUi,
    toasts: Vec<(Instant, String)>,
    errors: Vec<String>,
    /// Messages that arrived while the window was closed.
    waiting: Vec<UiEvent>,
    /// The user confirmed quitting, or nothing needs confirming.
    quit_confirmed: Arc<AtomicBool>,
    first_frame: bool,
    last_tick: Instant,
    last_clipboard_poll: Instant,
    last_clipboard: String,
}

impl MegaRiverApp {
    pub fn new(core: Arc<Core>, requests: Arc<DesktopRequests>) -> Self {
        let cfg = (*core.cfg()).clone();
        Self {
            core,
            cfg,
            view: NavView::Active,
            requests,
            tray_visible: Arc::default(),
            after_close: AfterClose::Quit,
            dialogs: Dialogs::default(),
            selected: None,
            search: String::new(),
            settings: SettingsUi::default(),
            accounts: AccountsUi::default(),
            history: HistoryUi::default(),
            streaming: StreamingUi::default(),
            proxies: SmartProxyUiState::default(),
            tools: ToolsUi::default(),
            toasts: Vec::new(),
            errors: Vec::new(),
            waiting: Vec::new(),
            quit_confirmed: Arc::default(),
            first_frame: true,
            last_tick: Instant::now(),
            last_clipboard_poll: Instant::now(),
            last_clipboard: String::new(),
        }
    }

    /// Called for each new window, including one opened from the tray.
    pub fn window_opened(&mut self, ctx: &egui::Context) {
        self.core.set_repaint(ctx);
        crate::ui::fonts::install(ctx);
        self.first_frame = true;
        self.after_close = AfterClose::Quit;
        self.requests.show.store(false, Ordering::Relaxed);
    }

    /// Work that continues without a window. Returns false when the app should quit.
    pub fn tick_hidden(&mut self) -> bool {
        self.tick();
        self.poll_clipboard();
        for event in self.core.take_events() {
            if matches!(event, UiEvent::Exit) {
                return false;
            }
            self.waiting.push(event);
        }
        !self.requests.quit.load(Ordering::Relaxed)
    }

    fn tick(&mut self) {
        let dt = self.last_tick.elapsed().as_secs_f64();
        if dt >= 0.5 {
            self.core.store.write().unwrap().tick_telemetry(dt);
            self.last_tick = Instant::now();
        }
    }

    fn apply_config(&mut self) {
        self.core.set_cfg(self.cfg.clone());
        if self.core.is_frozen() {
            return;
        }
        if let Err(e) = self.cfg.save() {
            self.core.fail(e);
        }
    }

    fn poll_clipboard(&mut self) {
        if !self.cfg.clipboard_monitor
            || self.last_clipboard_poll.elapsed() < Duration::from_secs(2)
        {
            return;
        }
        self.last_clipboard_poll = Instant::now();
        let Some(text) = crate::ui::outside::clipboard_text() else {
            return;
        };
        if text.trim().is_empty() || text == self.last_clipboard {
            return;
        }
        let links = extract_links(&text);
        self.last_clipboard = text;
        if links.is_empty() {
            return;
        }
        let n = links.len();
        self.core
            .add_log(Area::App, format!("Clipboard: {} found", count(n, "link")));
        let links = links.join("\n");
        if self.cfg.auto_start_clipboard_links {
            let req = self.core.default_request();
            self.core
                .spawn(Arc::clone(&self.core).add_links(links, req));
            self.core
                .toast(format!("{} from the clipboard", count(n, "link")));
        } else {
            self.core.emit(UiEvent::AddLinks(links));
        }
    }

    fn handle_events(&mut self, ctx: &egui::Context) {
        let mut events = std::mem::take(&mut self.waiting);
        events.extend(self.core.take_events());
        for event in events {
            match event {
                UiEvent::Toast(t) => self.toasts.push((Instant::now(), t)),
                // The open code prompt already says this.
                UiEvent::Error(e) if self.dialogs.asks_code_for(&e) => {}
                UiEvent::Error(e) => {
                    if !self.errors.contains(&e) {
                        self.errors.push(e);
                    }
                    if self.errors.len() > 3 {
                        self.errors.remove(0);
                    }
                }
                // One folder at a time: the next picker waits for the open dialog.
                UiEvent::PickFolder(..) if self.dialogs.is_open() => self.waiting.push(event),
                UiEvent::PickFolder(files, req) => {
                    let picker = FolderPicker::new(files, req.dir.clone());
                    self.dialogs.open_picker(picker, req);
                }
                UiEvent::AddLinks(links) => self.dialogs.open_download(&self.core, &links, None),
                UiEvent::AskPassword(links, wrong, req) => {
                    self.dialogs.ask_password(&self.core, &links, wrong, req);
                }
                UiEvent::AskCode(email, refused) => self.dialogs.ask_code(email, refused),
                UiEvent::Copy(text, message) => {
                    // Our own copies must not come back through the clipboard monitor.
                    self.last_clipboard = text.clone();
                    ctx.copy_text(text);
                    if self.cfg.desktop.copy_feedback {
                        self.toasts.push((Instant::now(), message));
                    }
                }
                UiEvent::ShowRecoveryKey(email, key) => {
                    self.view = NavView::Accounts;
                    self.accounts.show_recovery_key(email, key);
                }
                UiEvent::SetConfig(cfg) => {
                    self.cfg = *cfg;
                    self.proxies.load(&self.cfg);
                    self.apply_config();
                }
                UiEvent::Exit => {
                    self.quit_confirmed.store(true, Ordering::Relaxed);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
        }
    }

    /// Hides, quits or asks first when the window is about to close.
    fn handle_close(&mut self, ctx: &egui::Context) {
        if self.requests.quit.swap(false, Ordering::Relaxed) {
            self.after_close = AfterClose::Quit;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            // Remembered so close-to-tray doesn't catch a Quit from the tray.
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("quit_asked"), true));
        }
        let hide_now = window_frame::take_hide_request(ctx);
        let tray = self.tray_visible.load(Ordering::Relaxed);
        if hide_now {
            self.after_close = AfterClose::Hide;
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        if !ctx.input(|i| i.viewport().close_requested()) || self.after_close == AfterClose::Hide {
            return;
        }
        if self.quit_confirmed.load(Ordering::Relaxed) {
            return;
        }
        let asked = ctx.data(|d| d.get_temp::<bool>(egui::Id::new("quit_asked")));
        if self.cfg.desktop.close_to_tray && tray && asked != Some(true) {
            self.after_close = AfterClose::Hide;
            return;
        }
        let (down, up) = {
            let store = self.core.store.read().unwrap();
            let busy = |k| {
                let active = |s: &TransferStatus| {
                    matches!(s, TransferStatus::Running | TransferStatus::Paused)
                };
                let items = store.items.iter();
                items.filter(|i| i.kind == k && active(&i.status)).count()
            };
            (busy(TransferKind::Download), busy(TransferKind::Upload))
        };
        if down + up == 0 {
            return;
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        ctx.data_mut(|d| d.remove::<bool>(egui::Id::new("quit_asked")));
        let confirmed = Arc::clone(&self.quit_confirmed);
        self.dialogs.confirm = Some(Confirm::new(
            "Quit MegaRiver?",
            format!(
                "In progress: {}. Finished blocks are kept, and the rest continues the next time \
                 you start MegaRiver.",
                match (down, up) {
                    (d, 0) => count(d, "download"),
                    (0, u) => count(u, "upload"),
                    (d, u) => format!("{} and {}", count(d, "download"), count(u, "upload")),
                }
            ),
            "Quit",
            move |core| {
                confirmed.store(true, Ordering::Relaxed);
                core.emit(UiEvent::Exit);
            },
        ));
    }

    fn handle_drops(&mut self, ctx: &egui::Context) {
        let paths: Vec<PathBuf> = ctx.input(|i| {
            let files = i.raw.dropped_files.iter();
            files.filter_map(|f| f.path.clone()).collect()
        });
        let is_dlc = |p: &PathBuf| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("dlc"));
        let (containers, files): (Vec<PathBuf>, Vec<PathBuf>) = paths.into_iter().partition(is_dlc);
        for p in containers {
            self.core.spawn(Arc::clone(&self.core).import_dlc(p));
        }
        if !files.is_empty() {
            self.dialogs.open_upload(&self.cfg);
            self.dialogs.upload.add_paths(&self.core, files);
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.dialogs.is_open() {
            return;
        }
        let pressed = |key| ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, key));
        if pressed(egui::Key::N) || pressed(egui::Key::L) {
            self.dialogs.open_download(&self.core, "", None);
        }
        if pressed(egui::Key::U) {
            self.dialogs.open_upload(&self.cfg);
        }
    }

    pub fn handle_task(&mut self, action: TaskAction) {
        let core = Arc::clone(&self.core);
        let edit = |id: Uuid, f: &mut dyn FnMut(&mut crate::transfer::TransferItem)| {
            if let Some(item) = core.store.write().unwrap().get_mut(id) {
                f(item);
            }
            core.wake();
        };
        match action {
            TaskAction::OpenAddDownload => self.dialogs.open_download(&core, "", None),
            TaskAction::OpenAddUpload => self.dialogs.open_upload(&self.cfg),
            TaskAction::ToggleClipboardMonitor => {
                self.cfg.clipboard_monitor ^= true;
                self.apply_config();
            }
            TaskAction::TogglePause(id) => edit(id, &mut |i| set_paused(i, None)),
            TaskAction::PauseAll | TaskAction::ResumeAll => {
                let pause = action == TaskAction::PauseAll;
                for i in &mut core.store.write().unwrap().items {
                    set_paused(i, Some(pause));
                }
            }
            TaskAction::Start(id) => edit(id, &mut |i| {
                i.held = false;
                i.wait = None;
            }),
            TaskAction::Hold(id) => edit(id, &mut |i| i.held = true),
            TaskAction::StartAllHeld => {
                for i in &mut core.store.write().unwrap().items {
                    i.held = false;
                }
                core.wake();
            }
            TaskAction::RetryQuota => {
                core.waits.clear(DIRECT);
                core.clear_download_waits();
            }
            TaskAction::Reconnect(id) => edit(id, &mut |i| {
                i.control.reconnects.fetch_add(1, Ordering::Relaxed);
                i.push_log("Reconnecting");
            }),
            TaskAction::ReconnectAll => {
                for i in &core.store.read().unwrap().items {
                    if i.status == TransferStatus::Running {
                        i.control.reconnects.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            TaskAction::Retry(id) => {
                edit(id, &mut |i| {
                    i.requeue();
                    i.held = false;
                    i.push_log("Retry requested");
                });
                let unresolved = core
                    .store
                    .read()
                    .unwrap()
                    .get(id)
                    .is_some_and(|i| i.kind == TransferKind::Download && i.file.is_none());
                if unresolved {
                    core.spawn(Arc::clone(&core).relink_old_downloads());
                }
            }
            TaskAction::MoveUp(id) => core.store.write().unwrap().move_up(id),
            TaskAction::MoveDown(id) => core.store.write().unwrap().move_down(id),
            TaskAction::MoveToTop(id) => core.store.write().unwrap().move_to_top(id),
            TaskAction::MoveToBottom(id) => core.store.write().unwrap().move_to_bottom(id),
            TaskAction::MoveBefore(id, other) => core.store.write().unwrap().move_before(id, other),
            TaskAction::Cancel(id) => core.cancel_transfers(&[id]),
            TaskAction::RequestCancelAll => {
                let store = core.store.read().unwrap();
                let active = store.items.iter().filter(|i| i.status.is_active());
                let ids: Vec<Uuid> = active.map(|i| i.id).collect();
                let blocks = if self.cfg.downloads.keep_blocks_on_cancel {
                    "Finished blocks are kept, so Retry in History can continue them."
                } else {
                    "Unfinished files are deleted."
                };
                let n = count(ids.len(), "transfer");
                self.dialogs.confirm = Some(Confirm::new(
                    format!("Cancel {n}?"),
                    format!(
                        "Queued, running and paused transfers stop and leave the list. {blocks} \
                         Finished downloads stay."
                    ),
                    format!("Cancel {n}"),
                    move |core| core.cancel_transfers(&ids),
                ));
            }
            TaskAction::Remove(id) => core.store.write().unwrap().items.retain(|i| i.id != id),
            TaskAction::ClearFinished => {
                let mut store = core.store.write().unwrap();
                store.items.retain(|i| i.status.is_active());
            }
            TaskAction::OpenFolder(id) => {
                let path = core.store.read().unwrap().get(id).map(|i| {
                    let p = &i.target_path;
                    p.parent().unwrap_or(p).to_path_buf()
                });
                if let Some(p) = path {
                    if let Err(e) = crate::ui::outside::open(&p) {
                        core.fail(format!("Could not open {}: {e}", p.display()));
                    }
                }
            }
            TaskAction::CopyLink(id) => {
                let link = core.store.read().unwrap().get(id).and_then(copyable_link);
                if let Some(l) = link {
                    core.emit(UiEvent::Copy(l, "Link copied".into()));
                }
            }
            TaskAction::CopyAllLinks => {
                let store = core.store.read().unwrap();
                let mut seen = HashSet::new();
                let links = store.items.iter().filter_map(copyable_link);
                let links: Vec<String> = links.filter(|l| seen.insert(l.clone())).collect();
                let text = format!("{} copied", count(links.len(), "link"));
                core.emit(UiEvent::Copy(links.join("\n"), text));
            }
            TaskAction::CopyVideoDetails(id) => {
                let report = core
                    .store
                    .read()
                    .unwrap()
                    .get(id)
                    .and_then(|i| i.report.clone());
                if let Some(r) = report {
                    core.emit(UiEvent::Copy(r, "Video details copied".into()));
                }
            }
            TaskAction::ShowInAccount(id) => {
                let place = core.store.read().unwrap().get(id).and_then(|i| {
                    let u = i.upload.as_ref()?;
                    Some((u.account.clone(), i.remote.clone().or(u.base.clone())))
                });
                if let Some((email, handle)) = place {
                    self.accounts
                        .show_item(&core, &email, handle.as_deref().unwrap_or(""));
                    self.view = NavView::Accounts;
                }
            }
            TaskAction::DeleteFromMega(id) => {
                let store = core.store.read().unwrap();
                let found = store.get(id).and_then(|i| {
                    let account = i.upload.as_ref()?.account.clone();
                    Some((i.name.clone(), account, i.remote.clone()?))
                });
                if let Some((name, email, handle)) = found {
                    self.dialogs.confirm = Some(delete_question(&name, email, handle));
                }
            }
            TaskAction::Select(id) => {
                self.selected = if self.selected == Some(id) {
                    None
                } else {
                    Some(id)
                };
            }
        }
        let store = core.store.read().unwrap();
        if self.selected.is_some_and(|id| store.get(id).is_none()) {
            self.selected = None;
        }
    }

    fn handle_proxy(&mut self, action: SmartProxyAction) {
        let core = Arc::clone(&self.core);
        let refresh = |core: &Arc<Core>| {
            let core2 = Arc::clone(core);
            core.spawn(async move { core2.refresh_proxy_lists().await });
        };
        match action {
            SmartProxyAction::Save {
                rebuild,
                refresh: load,
            } => {
                self.apply_config();
                if rebuild {
                    core.proxies.write().unwrap().rebuild();
                }
                if load {
                    refresh(&core);
                }
            }
            SmartProxyAction::Refresh => refresh(&core),
            SmartProxyAction::TestAll => self.start_test(None),
            SmartProxyAction::TestOne(url) => self.start_test(Some(url)),
            SmartProxyAction::StopTest => {
                let pool = core.proxies.read().unwrap();
                pool.test.stop.store(true, Ordering::Relaxed);
            }
            SmartProxyAction::Unblock(url) => core.proxies.write().unwrap().unblock(&url),
            SmartProxyAction::UnblockAll => {
                let n = core.proxies.read().unwrap().blocked_count();
                let question = Confirm::new(
                    format!("Unblock {n} of the proxies?"),
                    "Ends every block and wait, including waits for MEGA's quota. Proxies that \
                     failed are tried again.",
                    "Unblock All",
                    |core| {
                        core.proxies.write().unwrap().unblock_all();
                        core.wake();
                    },
                );
                self.dialogs.confirm = Some(question.harmless());
            }
            SmartProxyAction::Remove(urls) => self.remove_proxies(&urls),
            SmartProxyAction::RemoveFailed => {
                let urls = core.proxies.read().unwrap().failed_urls();
                self.remove_proxies(&urls);
            }
            SmartProxyAction::ResetRanking => {
                self.dialogs.confirm = Some(Confirm::new(
                    "Reset the ranking?",
                    "Clears scores, speeds and test results. Blocks from failed tests stay.",
                    "Reset Ranking",
                    |core| core.proxies.write().unwrap().reset_ranking(),
                ));
            }
            SmartProxyAction::Import => self.proxies.import_file(),
            SmartProxyAction::Export(only_working) => {
                let name = if only_working {
                    "working-proxies.txt"
                } else {
                    "proxies.txt"
                };
                let picked = crate::ui::outside::save_file(name, None);
                let Some(path) = picked else { return };
                let text = core.proxies.read().unwrap().export(only_working);
                match std::fs::write(&path, text) {
                    Ok(()) => core.toast("Addresses exported without credentials"),
                    Err(e) => core.fail(format!("Could not save the file: {e}")),
                }
            }
        }
        core.wake();
    }

    fn remove_proxies(&mut self, urls: &HashSet<String>) {
        use crate::proxy::normalize_proxy_url_with_scheme as normalize;
        self.cfg
            .smart_proxy
            .manual_proxies
            .retain(|l| normalize(l, "http").is_none_or(|u| !urls.contains(&u)));
        self.apply_config();
        self.proxies.load(&self.cfg);
        self.core.proxies.write().unwrap().remove(urls);
        self.core.toast(match urls.len() {
            1 => "1 proxy removed".to_string(),
            n => format!("{n} proxies removed"),
        });
    }

    fn start_test(&mut self, only: Option<String>) {
        // The log shows why each proxy failed.
        if !self.cfg.record_debug_log {
            self.cfg.record_debug_log = true;
            self.apply_config();
        }
        let core = &self.core;
        if core.can_test_downloads() {
            core.spawn(Arc::clone(core).test_proxies(only, false));
            return;
        }
        self.dialogs.confirm = Some(
            Confirm::new(
                "Test without an account?",
                "With a MEGA account, each proxy downloads a temporary 256-byte file from your \
                 drive, which shows whether downloads really work. Without one, MegaRiver only \
                 checks that mega.nz can be reached.",
                "Test HTTPS Only",
                move |core| core.spawn(Arc::clone(core).test_proxies(only, true)),
            )
            .harmless(),
        );
    }

    fn badges(&self) -> SidebarBadges {
        let update = match &*STATE.read().unwrap() {
            UpdateState::Available { version, .. } => Some(version.clone()),
            _ => None,
        };
        SidebarBadges {
            proxies: self.core.proxies.read().unwrap().available_count(),
            accounts: self.core.accounts.list.read().unwrap().len(),
            streams: self.core.streams.streams.read().unwrap().len(),
            update,
            proxied: self.core.proxy_scopes_in_use(),
        }
    }

    fn notices(&mut self, ui: &mut egui::Ui, tokens: &ThemeTokens) {
        let mut dismiss = None;
        for (i, e) in self.errors.iter().enumerate() {
            if banner(ui, tokens, tokens.danger, e, Some("Dismiss")) {
                dismiss = Some(i);
            }
        }
        if let Some(i) = dismiss {
            self.errors.remove(i);
        }
        let on_security =
            self.view == NavView::Settings && self.settings.tab == SettingsTab::Security;
        if self.core.vault.is_locked() && !on_security {
            let text =
                "The vault is locked. Accounts, queue and history appear once you unlock it.";
            if banner(ui, tokens, tokens.warning, text, Some("Unlock")) {
                self.view = NavView::Settings;
                self.settings.tab = SettingsTab::Security;
            }
        }
        if !self.errors.is_empty() || (self.core.vault.is_locked() && !on_security) {
            ui.add_space(8.0);
        }
    }

    fn page(&mut self, ui: &mut egui::Ui, tokens: &ThemeTokens) {
        self.notices(ui, tokens);
        let core = Arc::clone(&self.core);
        match self.view {
            NavView::Active | NavView::Completed | NavView::AllTransfers | NavView::Uploads => {
                let actions = {
                    let store = core.store.read().unwrap();
                    let status = WorkspaceStatus {
                        clipboard_monitor: self.cfg.clipboard_monitor,
                        quota_until: core.waits.until(DIRECT),
                    };
                    show_task_workspace(
                        ui,
                        self.view,
                        &store,
                        &mut self.search,
                        self.selected,
                        &status,
                        tokens,
                    )
                };
                for a in actions {
                    self.handle_task(a);
                }
            }
            NavView::History => {
                let (dialogs, accounts) = (&mut self.dialogs, &mut self.accounts);
                if self.history.show(ui, &core, dialogs, accounts, tokens) {
                    self.view = NavView::Accounts;
                }
            }
            NavView::Accounts => self.accounts.show(ui, &core, &mut self.dialogs, tokens),
            NavView::Streaming => self.streaming.show(ui, &core, tokens),
            NavView::SmartProxy => {
                let actions = {
                    let pool = core.proxies.read().unwrap();
                    let (cfg, state) = (&mut self.cfg, &mut self.proxies);
                    show_smartproxy_view(ui, cfg, &pool, state, &mut self.dialogs, tokens)
                };
                for a in actions {
                    self.handle_proxy(a);
                }
            }
            NavView::Tools => self.tools.show(ui, &core, tokens),
            NavView::Settings => {
                let (state, cfg) = (&mut self.settings, &mut self.cfg);
                if show_settings_view(ui, &core, state, cfg, &mut self.dialogs, tokens) {
                    self.apply_config();
                }
            }
        }
    }

    /// Running background jobs and short confirmations, at the bottom of the window.
    fn status_area(&mut self, ctx: &egui::Context, tokens: &ThemeTokens) {
        self.toasts
            .retain(|(t, _)| t.elapsed() < Duration::from_secs(4));
        let job = self.core.jobs.lock().unwrap().last().cloned();
        if job.is_none() && self.toasts.is_empty() {
            return;
        }
        ctx.request_repaint_after(Duration::from_millis(250));
        egui::Area::new(egui::Id::new("status_area"))
            .order(egui::Order::Tooltip)
            .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -20.0])
            .show(ctx, |ui| {
                let frame = || {
                    egui::Frame::NONE
                        .fill(tokens.raised)
                        .shadow(tokens.shadow())
                        .corner_radius(tokens.control_radius)
                        .inner_margin(egui::Margin::symmetric(14, 8))
                };
                ui.vertical_centered(|ui| {
                    for (_, text) in &self.toasts {
                        frame().show(ui, |ui| {
                            ui.set_max_width(480.0);
                            let text = RichText::new(text)
                                .size(tokens.px(14.0))
                                .color(tokens.text_primary);
                            let mode = if text.text().chars().count() < 60 {
                                egui::TextWrapMode::Extend
                            } else {
                                egui::TextWrapMode::Wrap
                            };
                            ui.add(egui::Label::new(text).wrap_mode(mode));
                        });
                    }
                    if let Some(job) = job {
                        frame().show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                let label = job.label.lock().unwrap().clone();
                                ui.label(
                                    RichText::new(label)
                                        .size(tokens.px(14.0))
                                        .color(tokens.text_primary),
                                );
                                let cancelled = job.is_cancelled();
                                let text = if cancelled { "Stopping" } else { "Cancel" };
                                if ui
                                    .add_enabled(!cancelled, egui::Button::new(text))
                                    .clicked()
                                {
                                    job.cancelled.store(true, Ordering::Relaxed);
                                }
                            });
                        });
                    }
                });
            });
    }

    pub fn frame(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.first_frame) {
            ctx.set_zoom_factor(self.cfg.ui.zoom.clamp(0.5, 3.0));
        } else if (ctx.zoom_factor() - self.cfg.ui.zoom).abs() > 0.001 {
            // Ctrl with +, - or 0 is handled by egui; keep the result for the next start.
            self.cfg.ui.zoom = ctx.zoom_factor();
            self.apply_config();
        }
        crate::ui::field::catch_escape(ctx);
        self.tick();
        self.poll_clipboard();
        self.handle_events(ctx);
        self.handle_close(ctx);
        self.handle_drops(ctx);
        self.shortcuts(ctx);
        if self.requests.show.swap(false, Ordering::Relaxed) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        let to_tray =
            self.cfg.desktop.minimize_to_tray && self.tray_visible.load(Ordering::Relaxed);
        window_frame::set_minimize_hides(ctx, to_tray);
        ctx.request_repaint_after(Duration::from_millis(500));

        let tokens = ThemeTokens::from_customization(&self.cfg.ui);
        tokens.apply_to_egui(ctx, &self.cfg.ui);

        // Everything sits inside one root panel; see window_frame::show_root.
        window_frame::show_root(ctx, &tokens, |root| {
            // Before the sidebar so the title bar spans the full window width.
            window_frame::show_title_bar(root, &tokens);
            let badges = self.badges();
            let side = {
                let store = self.core.store.read().unwrap();
                show_sidebar(root, &mut self.view, &mut self.cfg, &store, badges, &tokens)
            };
            if side.open_add_download {
                self.dialogs.open_download(&self.core, "", None);
            }
            if side.theme_toggled {
                self.apply_config();
            }
            if side.open_updates {
                self.view = NavView::Settings;
                self.settings.tab = SettingsTab::About;
            }

            let on_transfers = matches!(
                self.view,
                NavView::Active | NavView::Completed | NavView::AllTransfers | NavView::Uploads
            );
            let item = self.selected.filter(|_| on_transfers).and_then(|id| {
                let store = self.core.store.read().unwrap();
                store.get(id).cloned()
            });
            if let Some(item) = &item {
                match show_task_detail(root, item, &tokens) {
                    Some(DetailAction::Close) => self.selected = None,
                    Some(DetailAction::Task(a)) => self.handle_task(a),
                    None => {}
                }
            }
            let corners =
                window_frame::outer_corners(ctx, &tokens, false, false, false, item.is_none());
            // Pages of cards run to the window's edge and end with a gap of their own
            // (widgets::page_end). The others hold lists that fill the page.
            let page_bottom = match self.view {
                NavView::Settings if self.settings.tab != SettingsTab::Log => 0,
                NavView::Streaming | NavView::SmartProxy | NavView::Tools => 0,
                NavView::Settings | NavView::Accounts => 20,
                _ => 10,
            };
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::NONE
                        .fill(tokens.bg)
                        .corner_radius(corners)
                        .inner_margin(egui::Margin {
                            bottom: page_bottom,
                            ..egui::Margin::same(20)
                        }),
                )
                .show_inside(&mut window_frame::content_ui(root), |ui| {
                    // Each page keeps its own scroll position.
                    let id = self.view as u8;
                    ui.push_id(id, |ui| self.page(ui, &tokens));
                });
        });

        self.dialogs.show(ctx, &self.core, &tokens);
        self.status_area(ctx, &tokens);
        window_frame::handle_resize_edges(ctx);
    }

    /// Last work before the process ends.
    pub fn shut_down(&mut self, runtime: &tokio::runtime::Runtime) {
        // A running proxy test still has its file on MEGA to remove.
        let testing = {
            let pool = self.core.proxies.read().unwrap();
            pool.test.stop.store(true, Ordering::Relaxed);
            pool.test.running
        };
        if testing {
            let core = Arc::clone(&self.core);
            let _ = runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(8), async {
                    while core.proxies.read().unwrap().test.running {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                })
                .await
            });
        }
        self.core.streams.stop();
        self.core.save_state();
        if !self.core.is_frozen() {
            let _ = self.cfg.save();
        }
        crate::services::desktop::release_instance();
    }
}

/// Pauses or resumes a transfer that has started. `None` switches between the two.
fn set_paused(item: &mut crate::transfer::TransferItem, pause: Option<bool>) {
    let paused = match item.status {
        TransferStatus::Running => false,
        TransferStatus::Paused => true,
        _ => return,
    };
    let pause = pause.unwrap_or(!paused);
    if pause == paused {
        return;
    }
    item.control.paused.store(pause, Ordering::Relaxed);
    item.push_log(if pause { "Paused" } else { "Resumed" });
    item.status = if pause {
        TransferStatus::Paused
    } else {
        TransferStatus::Running
    };
}

#[cfg(test)]
mod pictures;
#[cfg(test)]
mod walk;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AccentPreset, CornerStyle, DensityMode, ThemeMode};
    use crate::transfer::TransferItem;
    use crate::ui::dialogs::ActiveDialog;

    /// Current-thread runtime that is only driven while the core starts: background work
    /// never runs, so these tests stay offline.
    fn app() -> (tokio::runtime::Runtime, MegaRiverApp) {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let core = rt.block_on(Core::for_tests("http://127.0.0.1:1"));
        let mut app = MegaRiverApp::new(Arc::clone(&core), Arc::default());
        app.view = NavView::Active;
        core.accounts.import(
            &[
                ("one@example.com".into(), "a".into()),
                ("two@example.com".into(), "b".into()),
            ],
            false,
            true,
        );
        let mut item = TransferItem::new(
            TransferKind::Download,
            "sample.iso".into(),
            String::new(),
            PathBuf::from("/tmp/sample.iso"),
            10_485_760,
            6,
        );
        item.labels = vec!["2160p".into(), "HDR10".into()];
        app.selected = Some(item.id);
        let mut done = item.clone();
        done.status = TransferStatus::Failed("HTTP 500".into());
        core.history
            .add(crate::transfer::scheduler::history_entry(&done));
        core.store.write().unwrap().items.push(item);
        (rt, app)
    }

    fn input(w: f32, h: f32) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(w, h),
            )),
            ..Default::default()
        }
    }

    const VIEWS: [NavView; 10] = [
        NavView::Active,
        NavView::Completed,
        NavView::AllTransfers,
        NavView::Uploads,
        NavView::History,
        NavView::Streaming,
        NavView::Accounts,
        NavView::SmartProxy,
        NavView::Tools,
        NavView::Settings,
    ];

    #[test]
    fn renders_every_page_theme_and_settings_tab() {
        let (_rt, mut app) = app();
        let ctx = egui::Context::default();
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            app.cfg.ui.theme_mode = mode;
            app.cfg.ui.accent_preset = AccentPreset::Teal;
            for view in VIEWS {
                app.view = view;
                let tabs = if view == NavView::Settings {
                    SettingsTab::ALL.map(|t| t.0).to_vec()
                } else {
                    vec![SettingsTab::General]
                };
                for tab in tabs {
                    app.settings.tab = tab;
                    for (w, h) in [(1120.0, 720.0), (720.0, 480.0)] {
                        let _ = ctx.run(input(w, h), |ctx| app.frame(ctx));
                    }
                }
            }
        }
    }

    #[test]
    fn dialogs_open_and_close_with_escape() {
        let (_rt, mut app) = app();
        app.cfg.ui.density = DensityMode::Compact;
        app.cfg.ui.corner_style = CornerStyle::Sharp;
        let ctx = egui::Context::default();
        let run = |app: &mut MegaRiverApp, key: Option<(egui::Key, bool)>| {
            let mut raw = input(1120.0, 720.0);
            if let Some((key, ctrl)) = key {
                let modifiers = if ctrl {
                    egui::Modifiers::CTRL
                } else {
                    egui::Modifiers::NONE
                };
                raw.modifiers = modifiers;
                raw.events.push(egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                });
            }
            let _ = ctx.run(raw, |ctx| app.frame(ctx));
        };
        run(&mut app, None);
        for (key, dialog) in [
            (egui::Key::N, ActiveDialog::AddDownload),
            (egui::Key::L, ActiveDialog::AddDownload),
            (egui::Key::U, ActiveDialog::AddUpload),
        ] {
            run(&mut app, Some((key, true)));
            assert_eq!(app.dialogs.active, dialog);
            run(&mut app, None);
            run(&mut app, Some((egui::Key::Escape, false)));
            run(&mut app, None);
            assert_eq!(app.dialogs.active, ActiveDialog::None);
        }
        app.handle_task(TaskAction::RequestCancelAll);
        assert!(app.dialogs.confirm.is_some());
        run(&mut app, None);
        run(&mut app, Some((egui::Key::Escape, false)));
        run(&mut app, None);
        assert!(app.dialogs.confirm.is_none());
        assert_eq!(app.core.store.read().unwrap().items.len(), 1);
    }

    #[test]
    fn holding_starting_and_cancelling_from_the_list() {
        let (_rt, mut app) = app();
        let id = app.selected.unwrap();
        app.handle_task(TaskAction::Hold(id));
        assert!(app.core.store.read().unwrap().get(id).unwrap().held);
        app.handle_task(TaskAction::StartAllHeld);
        assert!(!app.core.store.read().unwrap().get(id).unwrap().held);
        app.handle_task(TaskAction::Cancel(id));
        assert!(app.core.store.read().unwrap().items.is_empty());
        assert_eq!(
            (app.selected, app.core.history.entries.read().unwrap().len()),
            (None, 2)
        );
    }

    /// What is painted inside `area`, as text that changes with any color or line.
    fn painted(shapes: &[egui::epaint::ClippedShape], area: egui::Rect) -> Vec<String> {
        fn walk(shape: &egui::Shape, area: egui::Rect, out: &mut Vec<String>) {
            use egui::Shape;
            match shape {
                Shape::Vec(list) => list.iter().for_each(|s| walk(s, area, out)),
                Shape::Noop | Shape::Mesh(_) | Shape::Callback(_) => {}
                s if !area.contains_rect(s.visual_bounding_rect()) => {}
                Shape::Text(t) => out.push(format!("{:?}{:?}", t.pos, t.fallback_color)),
                s => out.push(format!("{s:?}")),
            }
        }
        let mut out = Vec::new();
        for s in shapes {
            walk(&s.shape, area, &mut out);
        }
        out
    }

    /// Hovers every enabled button on screen and returns the ones that look the same.
    fn without_hover(app: &mut MegaRiverApp, seen: &mut HashSet<egui::Id>) -> (usize, Vec<String>) {
        use egui::accesskit::Role;
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut time = 0.0;
        let mut show = |app: &mut MegaRiverApp, at: egui::Pos2| {
            let mut out = None;
            for _ in 0..3 {
                time += 0.2;
                let mut raw = input(1120.0, 720.0);
                raw.time = Some(time);
                raw.events.push(egui::Event::PointerMoved(at));
                out = Some(ctx.run(raw, |ctx| app.frame(ctx)));
            }
            out.unwrap()
        };
        let away = egui::pos2(700.0, 3.0);
        let rest = show(app, away);
        let nodes = rest.platform_output.accesskit_update.unwrap().nodes;
        let widgets: Vec<egui::WidgetRect> = ctx.viewport(|v| {
            let layers = v.prev_pass.widgets.layers();
            layers.flat_map(|(_, list)| list.iter().copied()).collect()
        });
        let mut checked = 0;
        let mut flat = Vec::new();
        for w in widgets {
            let Some((_, node)) = nodes.iter().find(|(id, _)| id.0 == w.id.value()) else {
                continue;
            };
            let button = matches!(
                node.role(),
                Role::Button
                    | Role::CheckBox
                    | Role::RadioButton
                    | Role::ComboBox
                    | Role::Link
                    | Role::ColorWell
                    | Role::SpinButton
                    | Role::Slider
                    | Role::DisclosureTriangle
            );
            let visible = w.interact_rect.width() > 4.0 && w.interact_rect.height() > 12.0;
            let enabled = w.enabled && !node.is_disabled();
            if !button || !visible || !enabled || !w.sense.senses_click() || !seen.insert(w.id) {
                continue;
            }
            let hovered = show(app, w.interact_rect.center());
            if !ctx.read_response(w.id).is_some_and(|r| r.hovered()) {
                // Something else is on top of it.
                seen.remove(&w.id);
                continue;
            }
            checked += 1;
            let area = w.rect.expand(4.0);
            if painted(&rest.shapes, area) == painted(&hovered.shapes, area) {
                flat.push(format!(
                    "{:?} {:?} at {:?}",
                    node.role(),
                    node.label(),
                    w.rect
                ));
            }
        }
        (checked, flat)
    }

    #[test]
    fn every_button_reacts_to_the_pointer() {
        let (_rt, mut app) = app();
        for i in 0..3 {
            let mut item = app.core.store.read().unwrap().items[0].clone();
            item.id = Uuid::new_v4();
            item.held = i == 0;
            item.status = [
                TransferStatus::Queued,
                TransferStatus::Running,
                TransferStatus::Failed("HTTP 500".into()),
            ][i]
                .clone();
            app.core.store.write().unwrap().items.push(item);
        }
        app.cfg
            .general_proxy
            .profiles
            .push(crate::config::ProxyProfile {
                name: "Home".into(),
                url: "http://10.0.0.1:80".into(),
            });
        app.cfg.smart_proxy.manual_proxies = vec!["10.0.0.1:80".into(), "10.0.0.2:80".into()];
        app.core.set_cfg(app.cfg.clone());
        app.core.proxies.write().unwrap().rebuild();
        let mut total = 0;
        let mut flat = Vec::new();
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            app.cfg.ui.theme_mode = mode;
            let mut seen = HashSet::new();
            let mut check = |app: &mut MegaRiverApp, place: &str| {
                let (n, bad) = without_hover(app, &mut seen);
                total += n;
                flat.extend(bad.into_iter().map(|b| format!("{mode:?} {place}: {b}")));
            };
            for view in VIEWS {
                app.view = view;
                if view == NavView::Settings {
                    for (tab, name) in SettingsTab::ALL {
                        app.settings.tab = tab;
                        check(&mut app, name);
                    }
                } else {
                    check(&mut app, &format!("{view:?}"));
                }
            }
            app.view = NavView::Active;
            app.dialogs.open_download(&app.core.clone(), "", None);
            check(&mut app, "New Download");
            app.dialogs.active = ActiveDialog::None;
            app.dialogs.open_upload(&app.cfg);
            check(&mut app, "New Upload");
            app.dialogs.active = ActiveDialog::None;
            app.handle_task(TaskAction::RequestCancelAll);
            check(&mut app, "Confirm");
            app.dialogs.confirm = None;
            let file = crate::mega::ResolvedMegaFile {
                name: "a.txt".into(),
                size: 5,
                folder_path: vec!["Shared".into()],
                ..Default::default()
            };
            let picker = FolderPicker::new(vec![file], PathBuf::from("/tmp"));
            app.dialogs.open_picker(picker, Default::default());
            check(&mut app, "Folder picker");
            app.dialogs.active = ActiveDialog::None;
            app.dialogs.ask_code("one@example.com".into(), false);
            check(&mut app, "Two-factor code");
            app.dialogs = Dialogs::default();
            app.view = NavView::Accounts;
            for export in [false, true] {
                app.accounts.open_popup(export);
                check(&mut app, "Account popup");
            }
            app.accounts.close_popup();
        }
        assert!(flat.is_empty(), "no hover effect:\n{}", flat.join("\n"));
        assert!(total > 200, "{total}");
    }

    /// Nothing may be visible in the transparent ring around the window (see
    /// window_frame::OUTER_INSET), at the default and minimum window sizes. Catches panels
    /// whose content overflows and drags the layout past the edge.
    #[test]
    fn nothing_draws_past_the_window_inset() {
        let (_rt, mut app) = app();
        app.core.fail("A long error that has to wrap inside the page instead of running past its right edge, even in a small window");
        for (w, h) in [(1120.0, 720.0), (720.0, 480.0)] {
            for view in VIEWS {
                app.view = view;
                let ctx = egui::Context::default();
                let mut out = None;
                for _ in 0..3 {
                    out = Some(ctx.run(input(w, h), |ctx| app.frame(ctx)));
                }
                for clipped in &out.unwrap().shapes {
                    let r = clipped
                        .shape
                        .visual_bounding_rect()
                        .intersect(clipped.clip_rect);
                    let past = r.max.y > h - 1.5 || r.max.x > w - 1.5;
                    assert!(
                        !r.is_positive() || !past,
                        "{view:?} at {w}x{h} draws past the inset: {r:?}"
                    );
                }
            }
        }
    }
}
