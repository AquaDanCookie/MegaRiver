//! Settings, one tab per part of the app. Changes apply immediately.

use crate::config::{
    AccentPreset, AppConfig, CornerStyle, DensityMode, ProxyProfile, ThemeMode, UiCustomization,
};
use crate::proxy::{display_url, normalize_proxy_url_with_scheme};
use crate::services::accounts::valid_email;
use crate::services::automation::{split_command, valid_webhook, Event, Rules};
use crate::services::log::Area;
use crate::services::update::{UpdateState, STATE};
use crate::services::vault::KeyStore;
use crate::services::{Core, UiEvent};
use crate::ui::dialogs::{Confirm, Dialogs};
use crate::ui::theme::{resolve_accent, ThemeTokens};
use crate::ui::widgets::{
    card, checkbox, count, danger_button, focus_first, form_row, muted, named, page_title,
    path_row, primary_button, problem, secret_field, section_title, slider, tabs,
};
use crate::ui::FieldExt;
use egui::{Color32, CornerRadius, RichText, Sense, Stroke, Vec2};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    General,
    Downloads,
    Uploads,
    Appearance,
    Proxy,
    Automation,
    Security,
    Log,
    About,
}

impl SettingsTab {
    pub const ALL: [(Self, &'static str); 9] = [
        (Self::General, "General"),
        (Self::Downloads, "Downloads"),
        (Self::Uploads, "Uploads"),
        (Self::Appearance, "Appearance"),
        (Self::Proxy, "General Proxy"),
        (Self::Automation, "Automation"),
        (Self::Security, "Security"),
        (Self::Log, "Debug Log"),
        (Self::About, "About"),
    ];
}

/// Result of a background task a settings card is waiting for.
type Answer = Arc<Mutex<Option<Result<String, String>>>>;

#[derive(Default)]
struct Pending {
    slot: Option<Answer>,
    shown: Option<Result<String, String>>,
}

impl Pending {
    fn start(&mut self) -> Answer {
        let slot = Answer::default();
        self.slot = Some(Arc::clone(&slot));
        self.shown = None;
        slot
    }

    fn poll(&mut self) -> bool {
        let done = self.slot.as_ref().and_then(|s| s.lock().unwrap().take());
        if done.is_some() {
            self.shown = done;
            self.slot = None;
        }
        self.slot.is_some()
    }

    fn show(&mut self, ui: &mut egui::Ui, tokens: &ThemeTokens) {
        if self.poll() {
            ui.spinner();
        }
        match &self.shown {
            Some(Ok(t)) => {
                ui.label(RichText::new(t).size(12.5).color(tokens.success));
            }
            Some(Err(e)) => problem(ui, tokens, e),
            None => {}
        }
    }
}

#[derive(Default)]
struct ProfileDraft {
    /// Name of the profile being changed. Empty for a new one.
    original: String,
    name: String,
    url: String,
    shown: bool,
    test: Pending,
    error: Option<String>,
}

#[derive(Default)]
pub struct SettingsUi {
    pub tab: SettingsTab,
    new_host: String,
    excluded: Option<String>,
    excluded_error: Option<String>,
    profile: Option<ProfileDraft>,
    rules: Option<Rules>,
    rule_result: std::collections::HashMap<(Event, bool), Pending>,
    password: String,
    password_shown: bool,
    security: Pending,
    backup_password: String,
    backup_repeat: String,
    backup_shown: bool,
    backup: Pending,
    pub log_area: Option<Area>,
    log_query: String,
}

/// Shows the page. Returns true when the settings changed.
pub fn show_settings_view(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    state: &mut SettingsUi,
    cfg: &mut AppConfig,
    dialogs: &mut Dialogs,
    tokens: &ThemeTokens,
) -> bool {
    page_title(ui, tokens, "Settings", "");
    tabs(ui, tokens, &mut state.tab, &SettingsTab::ALL);
    ui.add_space(6.0);
    if state.tab == SettingsTab::Log {
        // Has its own scrolling list.
        return log_tab(ui, core, state, cfg, tokens);
    }
    let mut changed = false;
    egui::ScrollArea::vertical()
        .id_salt(("settings", state.tab as u8))
        .auto_shrink([false, false])
        .show(ui, |ui| {
            changed = match state.tab {
                SettingsTab::General => general_tab(ui, core, state, cfg, dialogs, tokens),
                SettingsTab::Downloads => downloads_tab(ui, core, state, cfg, dialogs, tokens),
                SettingsTab::Uploads => uploads_tab(ui, core, state, cfg, tokens),
                SettingsTab::Appearance => show_appearance_tab(ui, &mut cfg.ui, tokens),
                SettingsTab::Proxy => proxy_tab(ui, core, state, cfg, tokens),
                SettingsTab::Automation => {
                    automation_tab(ui, core, state, tokens);
                    false
                }
                SettingsTab::Security => {
                    security_tab(ui, core, state, tokens);
                    false
                }
                SettingsTab::Log => false,
                SettingsTab::About => about_tab(ui, core, cfg, tokens),
            };
        });
    changed
}

/// Checkbox that records a change.
fn toggle(ui: &mut egui::Ui, tokens: &ThemeTokens, value: &mut bool, label: &str, c: &mut bool) {
    *c |= checkbox(ui, tokens, value, label).changed();
}

fn number<N: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    label: &str,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    suffix: &str,
    changed: &mut bool,
) {
    form_row(ui, tokens, label, |ui| {
        let drag = egui::DragValue::new(value).range(range).suffix(suffix);
        *changed |= named(ui.add(drag), label).changed();
    });
}

fn general_tab(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    state: &mut SettingsUi,
    cfg: &mut AppConfig,
    dialogs: &mut Dialogs,
    tokens: &ThemeTokens,
) -> bool {
    let mut c = false;
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Desktop");
        let d = &mut cfg.desktop;
        toggle(
            ui,
            tokens,
            &mut d.tray_icon,
            "Show an icon in the system tray",
            &mut c,
        );
        ui.add_enabled_ui(d.tray_icon, |ui| {
            toggle(
                ui,
                tokens,
                &mut d.minimize_to_tray,
                "Minimize to the tray",
                &mut c,
            );
            toggle(
                ui,
                tokens,
                &mut d.close_to_tray,
                "Keep running in the tray when the window is closed",
                &mut c,
            );
        });
        toggle(
            ui,
            tokens,
            &mut d.notifications,
            "Notify me when transfers finish",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut d.copy_feedback,
            "Confirm when something is copied",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut d.exit_when_done,
            "Quit when all transfers finish without failures",
            &mut c,
        );
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Clipboard");
        toggle(
            ui,
            tokens,
            &mut cfg.clipboard_monitor,
            "Watch the clipboard for MEGA and MegaCrypter links",
            &mut c,
        );
        ui.add_enabled_ui(cfg.clipboard_monitor, |ui| {
            toggle(
                ui,
                tokens,
                &mut cfg.auto_start_clipboard_links,
                "Add found links to the queue without asking",
                &mut c,
            );
        });
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Streaming");
        number(
            ui,
            tokens,
            "Port",
            &mut cfg.stream_port,
            1024..=65535,
            "",
            &mut c,
        );
        number(
            ui,
            tokens,
            "Read ahead",
            &mut cfg.stream_buffer_mb,
            4..=1024,
            " MB",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut cfg.stream_smart_proxy,
            "Stream through SmartProxy when no account is used",
            &mut c,
        );
        muted(ui, tokens, "Changes apply the next time streaming starts.");
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Backup");
        muted(
            ui,
            tokens,
            "One encrypted file with settings, accounts, sessions, queue, history, automation and \
             proxies. Downloaded files are not included.",
        );
        ui.horizontal(|ui| {
            secret_field(
                ui,
                &mut state.backup_password,
                &mut state.backup_shown,
                "Backup password",
                220.0,
            );
        });
        ui.add(
            egui::TextEdit::singleline(&mut state.backup_repeat)
                .field()
                .password(!state.backup_shown)
                .desired_width(220.0)
                .hint_text("Repeat it to export"),
        );
        let pw = state.backup_password.clone();
        let busy = state.backup.poll();
        ui.horizontal(|ui| {
            let ready = !busy && pw.chars().count() >= 8 && pw == state.backup_repeat;
            if ui
                .add_enabled(ready, egui::Button::new("Export Settings"))
                .on_disabled_hover_text("Enter the same password twice, at least 8 characters")
                .clicked()
            {
                let picked = crate::ui::outside::save_file(
                    "megariver.mrbackup",
                    Some(("MegaRiver backup", &["mrbackup"])),
                );
                if let Some(path) = picked {
                    let (slot, core2, pw) = (state.backup.start(), Arc::clone(core), pw.clone());
                    core.spawn(async move {
                        let work = Arc::clone(&core2);
                        let r =
                            tokio::task::spawn_blocking(move || work.export_profile(&path, &pw))
                                .await
                                .unwrap_or_else(|e| Err(e.to_string()));
                        *slot.lock().unwrap() = Some(r.map(|()| "Settings exported".into()));
                        core2.repaint();
                    });
                }
            }
            if ui
                .add_enabled(
                    !busy && !pw.is_empty(),
                    egui::Button::new("Import Settings"),
                )
                .on_disabled_hover_text("Enter the backup's password first")
                .clicked()
            {
                let picked =
                    crate::ui::outside::pick_file(Some(("MegaRiver backup", &["mrbackup"])), None);
                if let Some(path) = picked {
                    dialogs.confirm = Some(Confirm::new(
                        "Replace this profile?",
                        "Settings, accounts, queue and history are replaced by the backup. Your \
                         proxies are kept and merged. Only import backups you trust, because saved \
                         automation can run commands. MegaRiver closes afterwards.",
                        "Import and Quit",
                        move |core| {
                            let core2 = Arc::clone(core);
                            core.spawn(async move {
                                let work = Arc::clone(&core2);
                                let r = tokio::task::spawn_blocking(move || {
                                    work.import_profile(&path, &pw)
                                })
                                .await
                                .unwrap_or_else(|e| Err(e.to_string()));
                                match r {
                                    Ok(()) => core2.emit(UiEvent::Exit),
                                    Err(e) => core2.fail(e),
                                }
                            });
                        },
                    ));
                }
            }
            state.backup.show(ui, tokens);
        });
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Reset");
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Restore Default Settings")
                .on_hover_text("Keeps accounts, queue, history, proxies and automation")
                .clicked()
            {
                dialogs.confirm = Some(
                    Confirm::new(
                        "Restore the default settings?",
                        "Accounts, queue, history, proxies, automation and your download folder stay.",
                        "Restore Defaults",
                        |core| {
                            let old = core.cfg();
                            let mut cfg = AppConfig {
                                smart_proxy: old.smart_proxy.clone(),
                                general_proxy: old.general_proxy.clone(),
                                download_dir: old.download_dir.clone(),
                                ..AppConfig::default()
                            };
                            cfg.uploads.excluded_accounts = old.uploads.excluded_accounts.clone();
                            core.emit(UiEvent::SetConfig(Box::new(cfg)));
                            core.toast("Default settings restored");
                        },
                    )
                    .harmless(),
                );
            }
            for (everything, label, body) in [
                (
                    false,
                    "Remove All Accounts",
                    "Deletes the accounts, passwords and sessions saved on this computer.",
                ),
                (
                    true,
                    "Reset MegaRiver",
                    "Deletes accounts, settings, queue, history, proxies and automation from this \
                     computer.",
                ),
            ] {
                if ui.add(danger_button(tokens, label)).clicked() {
                    let busy = {
                        let store = core.store.read().unwrap();
                        store.items.iter().any(|i| i.status.is_active())
                    };
                    if busy {
                        core.fail("Finish or cancel the transfers in the queue first");
                        continue;
                    }
                    dialogs.confirm = Some(
                        Confirm::new(
                            format!("{label}?"),
                            format!("{body} Files on MEGA and downloads stay. MegaRiver closes."),
                            label,
                            move |core| match core.reset_profile(everything) {
                                Ok(()) => core.emit(UiEvent::Exit),
                                Err(e) => core.fail(e),
                            },
                        )
                        .typed("MegaRiver"),
                    );
                }
            }
        });
    });
    c
}

fn downloads_tab(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    state: &mut SettingsUi,
    cfg: &mut AppConfig,
    dialogs: &mut Dialogs,
    tokens: &ThemeTokens,
) -> bool {
    let mut c = false;
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Folders");
        form_row(ui, tokens, "Download folder", |ui| {
            let mut text = cfg.download_dir.display().to_string();
            if path_row(ui, &mut text, "Folder", true) {
                cfg.download_dir = PathBuf::from(text.trim());
                c = true;
            }
        });
        form_row(ui, tokens, "Unfinished files in", |ui| {
            let temp = &mut cfg.downloads.temp_dir;
            let mut text = temp
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            if path_row(ui, &mut text, "Next to the finished file", true) {
                *temp = Some(PathBuf::from(text.trim())).filter(|p| !p.as_os_str().is_empty());
                c = true;
            }
        });
        muted(
            ui,
            tokens,
            "Applies to new downloads. Unfinished files are already decrypted, so use a folder only \
             you can read.",
        );
        toggle(
            ui,
            tokens,
            &mut cfg.downloads.allow_group_access,
            "Allow folders whose group can read unfinished files (some NAS shares need this)",
            &mut c,
        );
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Speed");
        form_row(ui, tokens, "Downloads at once", |ui| {
            let v = &mut cfg.max_concurrent_downloads;
            c |= slider(ui, tokens, v, 1..=10, 1.0, 0, "", "Downloads at once").changed();
        });
        form_row(ui, tokens, "Connections per download", |ui| {
            let v = &mut cfg.slots_per_download;
            c |= slider(
                ui,
                tokens,
                v,
                1..=16,
                1.0,
                0,
                "",
                "Connections per download",
            )
            .changed();
        });
        let limit = &mut cfg.download_speed_limit_kbps;
        number(
            ui,
            tokens,
            "Speed limit (0 = none)",
            limit,
            0..=10_000_000,
            " KB/s",
            &mut c,
        );
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Queue");
        let d = &mut cfg.downloads;
        toggle(
            ui,
            tokens,
            &mut d.freeze,
            "Hold new downloads until I start them",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut d.add_folders_directly,
            "Add whole folders without choosing files",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut d.always_reload_folders,
            "Always read folder links again instead of using a listing from the last day",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut d.keep_finished,
            "Keep finished downloads in the list",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut cfg.persist_queue,
            "Keep the queue after a restart",
            &mut c,
        );
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Reliability");
        toggle(
            ui,
            tokens,
            &mut cfg.verify_file_mac,
            "Verify finished files with MEGA's integrity code",
            &mut c,
        );
        let d = &mut cfg.downloads;
        toggle(
            ui,
            tokens,
            &mut d.keep_blocks_on_cancel,
            "Keep finished blocks when a download is cancelled, so Retry can continue",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut d.reconnect_stalled,
            "Reconnect downloads that receive nothing",
            &mut c,
        );
        ui.add_enabled_ui(d.reconnect_stalled, |ui| {
            number(
                ui,
                tokens,
                "Reconnect after",
                &mut d.stall_minutes,
                1..=60,
                " min",
                &mut c,
            );
        });
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Split Files");
        let d = &mut cfg.downloads;
        toggle(
            ui,
            tokens,
            &mut d.auto_join,
            "Join numbered parts once all of them are downloaded",
            &mut c,
        );
        ui.add_enabled_ui(d.auto_join, |ui| {
            toggle(
                ui,
                tokens,
                &mut d.auto_join_delete,
                "Delete the parts after the joined file is verified",
                &mut c,
            );
        });
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Account");
        form_row(ui, tokens, "Download with", |ui| {
            let slot = &mut cfg.downloads.account;
            let none = "No account (anonymous)";
            let combo = egui::ComboBox::from_id_salt("default_account")
                .selected_text(slot.clone().unwrap_or_else(|| none.into()))
                .width(260.0)
                .show_ui(ui, |ui| {
                    c |= ui.selectable_value(slot, None, none).changed();
                    for e in core.accounts.emails() {
                        c |= ui.selectable_value(slot, Some(e.clone()), e).changed();
                    }
                });
            named(combo.response, "Download with");
        });
        muted(
            ui,
            tokens,
            "Also used for streaming. New downloads can choose another one.",
        );
        ui.add_space(4.0);
        muted(
            ui,
            tokens,
            "MegaCrypter sites get no account access unless you add their exact host name here.",
        );
        let hosts = &mut cfg.downloads.megacrypter_hosts;
        let mut remove = None;
        for (i, h) in hosts.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(h).color(tokens.text_primary));
                if ui.button("Revoke").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            hosts.remove(i);
            c = true;
        }
        if !hosts.is_empty() {
            ui.label(
                RichText::new("These sites receive your MEGA session and can use the account.")
                    .size(12.5)
                    .color(tokens.warning),
            );
        }
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.new_host)
                    .field()
                    .desired_width(220.0)
                    .hint_text("mc.example.org"),
            );
            let host = state.new_host.trim().to_lowercase();
            let valid = url::Host::parse(&host).is_ok() && host.contains('.');
            if ui
                .add_enabled(valid, egui::Button::new("Authorize"))
                .clicked()
            {
                dialogs.confirm = Some(Confirm::new(
                    format!("Share your MEGA session with {host}?"),
                    "The site receives the session id of the account you download with. Until that \
                     session ends it could read, change or delete everything in the account. \
                     Revoking here stops future sharing but cannot take back a session.",
                    "Authorize",
                    move |core| {
                        let mut cfg = (*core.cfg()).clone();
                        if !cfg.downloads.megacrypter_hosts.contains(&host) {
                            cfg.downloads.megacrypter_hosts.push(host);
                        }
                        core.emit(UiEvent::SetConfig(Box::new(cfg)));
                    },
                ));
                state.new_host.clear();
            }
        });
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Watched Folder");
        muted(
            ui,
            tokens,
            "Text files with links that appear in this folder are added to the queue and moved to \
             its \"processed\" subfolder.",
        );
        let d = &mut cfg.downloads;
        form_row(ui, tokens, "Folder", |ui| {
            let mut text = d
                .watch_folder
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_default();
            if path_row(ui, &mut text, "Choose a folder", true) {
                d.watch_folder =
                    Some(PathBuf::from(text.trim())).filter(|p| !p.as_os_str().is_empty());
                c = true;
            }
        });
        ui.add_enabled_ui(d.watch_folder.is_some(), |ui| {
            toggle(
                ui,
                tokens,
                &mut d.watch_enabled,
                "Watch this folder",
                &mut c,
            );
            number(
                ui,
                tokens,
                "Look every",
                &mut d.watch_seconds,
                5..=3600,
                " s",
                &mut c,
            );
        });
    });
    c
}

fn uploads_tab(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    state: &mut SettingsUi,
    cfg: &mut AppConfig,
    tokens: &ThemeTokens,
) -> bool {
    let mut c = false;
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Speed");
        form_row(ui, tokens, "Uploads at once", |ui| {
            let v = &mut cfg.max_concurrent_uploads;
            c |= slider(ui, tokens, v, 1..=10, 1.0, 0, "", "Uploads at once").changed();
        });
        form_row(ui, tokens, "Connections per file", |ui| {
            let v = &mut cfg.uploads.slots;
            c |= slider(ui, tokens, v, 1..=8, 1.0, 0, "", "Connections per file").changed();
        });
        let limit = &mut cfg.upload_speed_limit_kbps;
        number(
            ui,
            tokens,
            "Speed limit (0 = none)",
            limit,
            0..=10_000_000,
            " KB/s",
            &mut c,
        );
        let u = &mut cfg.uploads;
        toggle(
            ui,
            tokens,
            &mut u.reconnect_slow,
            "Reconnect uploads that stay slow for 30 seconds",
            &mut c,
        );
        ui.add_enabled_ui(u.reconnect_slow, |ui| {
            number(
                ui,
                tokens,
                "Slow means below",
                &mut u.slow_kbps,
                1..=100_000,
                " KB/s",
                &mut c,
            );
        });
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Defaults for New Uploads");
        let u = &mut cfg.uploads;
        toggle(
            ui,
            tokens,
            &mut u.public_links,
            "Create public links",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut u.previews,
            "Add thumbnails and previews for photos and videos",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut u.metadata_txt,
            "Upload a TXT with each video's technical details",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut u.sha1_with_first_part,
            "Add a .sha1 checksum to split files",
            &mut c,
        );
        number(
            ui,
            tokens,
            "Split size",
            &mut u.split_size_mb,
            1..=1_000_000,
            " MB",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut u.freeze,
            "Hold new uploads until I start them",
            &mut c,
        );
        toggle(
            ui,
            tokens,
            &mut u.keep_finished,
            "Keep finished uploads in the list",
            &mut c,
        );
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Accounts Left Out of Automatic Placement");
        muted(
            ui,
            tokens,
            "One email per line. You can still choose them by hand.",
        );
        let text = state
            .excluded
            .get_or_insert_with(|| cfg.uploads.excluded_accounts.join("\n"));
        ui.add(
            egui::TextEdit::multiline(text)
                .field()
                .desired_rows(3)
                .desired_width(f32::INFINITY),
        );
        let wanted: Vec<String> = text
            .lines()
            .map(|l| l.trim().to_lowercase())
            .filter(|l| !l.is_empty())
            .collect();
        let dirty = wanted != cfg.uploads.excluded_accounts;
        if ui.add_enabled(dirty, egui::Button::new("Save")).clicked() {
            let known = core.accounts.emails();
            // One mistyped address must not change the rest of the list.
            let unknown = wanted
                .iter()
                .find(|e| !valid_email(e) || !known.contains(e));
            state.excluded_error = unknown.map(|e| format!("{e} is not one of your accounts"));
            if state.excluded_error.is_none() {
                cfg.uploads.excluded_accounts = wanted;
                state.excluded = None;
                c = true;
            }
        }
        if let Some(e) = &state.excluded_error {
            problem(ui, tokens, e);
        }
    });
    c
}

fn proxy_tab(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    state: &mut SettingsUi,
    cfg: &mut AppConfig,
    tokens: &ThemeTokens,
) -> bool {
    let mut c = false;
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "General Proxy");
        muted(
            ui,
            tokens,
            "One fixed proxy for the parts of the app you choose. SmartProxy still takes over when a \
             download uses it.",
        );
        let g = &mut cfg.general_proxy;
        form_row(ui, tokens, "Use", |ui| {
            let direct = "Direct connection";
            let shown = if g.selected.is_empty() {
                direct
            } else {
                &g.selected
            }
            .to_string();
            let combo = egui::ComboBox::from_id_salt("proxy_profile")
                .selected_text(shown)
                .width(220.0)
                .show_ui(ui, |ui| {
                    c |= ui
                        .selectable_value(&mut g.selected, String::new(), direct)
                        .changed();
                    for p in &g.profiles {
                        c |= ui
                            .selectable_value(&mut g.selected, p.name.clone(), &p.name)
                            .changed();
                    }
                });
            named(combo.response, "Use");
        });
        ui.add_enabled_ui(!g.selected.is_empty(), |ui| {
            toggle(ui, tokens, &mut g.all, "Everything", &mut c);
            ui.add_enabled_ui(!g.all, |ui| {
                toggle(ui, tokens, &mut g.downloads, "Downloads", &mut c);
                toggle(ui, tokens, &mut g.uploads, "Uploads", &mut c);
                toggle(ui, tokens, &mut g.accounts, "Accounts", &mut c);
                toggle(ui, tokens, &mut g.streaming, "Streaming", &mut c);
                toggle(
                    ui,
                    tokens,
                    &mut g.misc,
                    "Everything else (updates, mail, webhooks, DLC, proxy lists)",
                    &mut c,
                );
            });
        });
    });
    ui.add_space(8.0);
    card(ui, tokens, |ui| {
        section_title(ui, tokens, "Saved Proxies");
        let g = &mut cfg.general_proxy;
        let mut remove = None;
        for (i, p) in g.profiles.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.label(RichText::new(&p.name).strong().color(tokens.text_primary));
                let url = normalize_proxy_url_with_scheme(&p.url, "http");
                muted(ui, tokens, display_url(url.as_deref().unwrap_or(&p.url)));
                if ui.button("Edit").clicked() {
                    state.profile = Some(ProfileDraft {
                        original: p.name.clone(),
                        name: p.name.clone(),
                        url: p.url.clone(),
                        ..Default::default()
                    });
                }
                if ui.button("Remove").clicked() {
                    remove = Some(i);
                }
            });
        }
        if let Some(i) = remove {
            let gone = g.profiles.remove(i);
            if g.selected == gone.name {
                g.selected.clear();
            }
            c = true;
        }
        let Some(d) = &mut state.profile else {
            if ui.button("New Proxy").clicked() {
                state.profile = Some(ProfileDraft::default());
            }
            return;
        };
        ui.separator();
        form_row(ui, tokens, "Name", |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut d.name)
                    .field()
                    .desired_width(280.0)
                    .hint_text("Home router"),
            );
        });
        form_row(ui, tokens, "Address", |ui| {
            let hint = "socks5://user:password@host:1080";
            secret_field(ui, &mut d.url, &mut d.shown, hint, 280.0);
        });
        let url = normalize_proxy_url_with_scheme(&d.url, "http");
        if url.is_none() && !d.url.trim().is_empty() {
            problem(ui, tokens, "This is not a complete proxy address");
        }
        if let Some(e) = &d.error {
            problem(ui, tokens, e);
        }
        let mut close = false;
        ui.horizontal(|ui| {
            let named = !d.name.trim().is_empty();
            if ui
                .add_enabled(url.is_some() && named, primary_button(tokens, "Save"))
                .clicked()
            {
                let name = d.name.trim().to_string();
                if name != d.original && g.profiles.iter().any(|p| p.name == name) {
                    d.error = Some(format!("There is already a proxy named \"{name}\""));
                } else {
                    let new = ProxyProfile {
                        name: name.clone(),
                        url: d.url.trim().to_string(),
                    };
                    match g.profiles.iter_mut().find(|p| p.name == d.original) {
                        Some(p) => *p = new,
                        None => g.profiles.push(new),
                    }
                    if g.selected == d.original && !d.original.is_empty() {
                        g.selected = name;
                    }
                    (c, close) = (true, true);
                }
            }
            let busy = d.test.poll();
            if ui
                .add_enabled(url.is_some() && !busy, egui::Button::new("Test"))
                .clicked()
            {
                let (slot, core2) = (d.test.start(), Arc::clone(core));
                let url = url.clone().unwrap_or_default();
                core.spawn(async move {
                    let r = core2.test_general_proxy(&url).await;
                    *slot.lock().unwrap() = Some(match r {
                        Ok(ms) => Ok(format!("MEGA answered in {ms} ms")),
                        Err(e) => Err(format!("MEGA could not be reached: {e}")),
                    });
                    core2.repaint();
                });
            }
            close |= ui.button("Cancel").clicked();
            d.test.show(ui, tokens);
        });
        if close {
            state.profile = None;
        }
    });
    c
}

fn automation_tab(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    state: &mut SettingsUi,
    tokens: &ThemeTokens,
) {
    muted(
        ui,
        tokens,
        "Run a program or call a web address when something happens. Nothing about your files or \
         accounts is passed along.",
    );
    if core.vault.is_locked() {
        problem(ui, tokens, "Unlock the vault on the Security tab first.");
        return;
    }
    let saved = core.automation.rules.read().unwrap().clone();
    let rules = state.rules.get_or_insert_with(|| saved.clone());
    for event in Event::ALL {
        ui.add_space(8.0);
        card(ui, tokens, |ui| {
            section_title(ui, tokens, event.label());
            muted(ui, tokens, event.explain());
            let rule = rules.entry(event).or_default();
            for webhook in [false, true] {
                let action = if webhook {
                    &mut rule.webhook
                } else {
                    &mut rule.command
                };
                let label = if webhook { "Web address" } else { "Command" };
                let text = action.text.trim().to_string();
                let invalid = if text.is_empty() {
                    None
                } else if webhook {
                    valid_webhook(&text).err()
                } else {
                    split_command(&text).err()
                };
                form_row(ui, tokens, label, |ui| {
                    let usable = !text.is_empty() && invalid.is_none();
                    ui.add_enabled_ui(usable, |ui| {
                        checkbox(ui, tokens, &mut action.enabled, "On");
                    });
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let pending = state.rule_result.entry((event, webhook)).or_default();
                        let busy = pending.poll();
                        if ui
                            .add_enabled(usable && !busy, egui::Button::new("Test"))
                            .clicked()
                        {
                            let (slot, core2) = (pending.start(), Arc::clone(core));
                            let text = text.clone();
                            core.spawn(async move {
                                let r = if webhook {
                                    core2.call_webhook(&text).await
                                } else {
                                    core2.run_command(&text)
                                };
                                let ok = if webhook { "Answered" } else { "Started" };
                                *slot.lock().unwrap() = Some(r.map(|()| ok.into()));
                                core2.repaint();
                            });
                        }
                        if !webhook && ui.button("Browse").clicked() {
                            if let Some(p) = crate::ui::outside::pick_file(None, None) {
                                action.text = format!("\"{}\"", p.display());
                            }
                        }
                        let hint = if webhook {
                            "https://example.org/hook"
                        } else {
                            "/path/to/script --option"
                        };
                        ui.add(
                            egui::TextEdit::singleline(&mut action.text)
                                .field()
                                .desired_width(ui.available_width())
                                .hint_text(hint),
                        );
                    });
                });
                if let Some(e) = invalid {
                    action.enabled = false;
                    problem(ui, tokens, e);
                } else if text.is_empty() {
                    action.enabled = false;
                }
                if let Some(p) = state.rule_result.get_mut(&(event, webhook)) {
                    p.show(ui, tokens);
                }
            }
        });
    }
    ui.add_space(8.0);
    let blank = |r: &Rules| {
        let mut r = r.clone();
        r.retain(|_, v| *v != Default::default());
        r
    };
    let dirty = blank(rules) != blank(&saved);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(dirty, primary_button(tokens, "Save Automation"))
            .clicked()
        {
            match core.automation.save(&core.vault, blank(rules)) {
                Ok(()) => core.toast("Automation saved"),
                Err(e) => core.fail(e),
            }
        }
        if dirty {
            muted(ui, tokens, "Changes are not active until you save them.");
        }
    });
}

fn security_tab(ui: &mut egui::Ui, core: &Arc<Core>, state: &mut SettingsUi, tokens: &ThemeTokens) {
    let locked = core.vault.is_locked();
    let store = core.vault.store();
    // Separate ids, so focus on the unlock field can't land on a button that moves the key.
    ui.push_id(locked, |ui| {
        card(ui, tokens, |ui| {
            section_title(ui, tokens, "Vault");
            muted(
            ui,
            tokens,
            "Accounts, sessions, queue, history and automation are encrypted on disk. This decides \
             where the key is kept.",
        );
            let busy = state.security.poll();
            if locked {
                ui.label(RichText::new("The vault is locked.").color(tokens.warning));
                if store == KeyStore::Password {
                    ui.horizontal(|ui| {
                        let (text, shown) = (&mut state.password, &mut state.password_shown);
                        let field = secret_field(ui, text, shown, "Master password", 240.0);
                        if !busy {
                            focus_first(ui, &field);
                        }
                    });
                    let typed = !state.password.is_empty();
                    vault_button(ui, core, state, typed && !busy, "Unlock", None);
                } else {
                    vault_button(ui, core, state, !busy, "Try the Keyring Again", None);
                }
            } else {
                let current = match store {
                KeyStore::Keyring => "The key is in your system keyring.",
                KeyStore::File => {
                    "The key is in a file only your user can read. Anyone with your user account \
                     can open the vault."
                }
                KeyStore::Password => "The key is protected by your master password.",
            };
                ui.label(RichText::new(current).size(13.0).color(tokens.text_primary));
                ui.horizontal_wrapped(|ui| {
                    if store != KeyStore::Keyring {
                        let to = Some(KeyStore::Keyring);
                        vault_button(ui, core, state, !busy, "Use the System Keyring", to);
                    }
                    if store != KeyStore::File {
                        let to = Some(KeyStore::File);
                        vault_button(ui, core, state, !busy, "Use a Private File", to);
                    }
                });
                ui.add_space(6.0);
                muted(
                    ui,
                    tokens,
                    "A master password is asked for at every start. It cannot be recovered.",
                );
                ui.horizontal(|ui| {
                    let (text, shown) = (&mut state.password, &mut state.password_shown);
                    secret_field(ui, text, shown, "At least 8 characters", 240.0);
                });
                let long = state.password.chars().count() >= 8;
                let label = if store == KeyStore::Password {
                    "Change Master Password"
                } else {
                    "Set Master Password"
                };
                let to = Some(KeyStore::Password);
                vault_button(ui, core, state, long && !busy, label, to);
            }
            state.security.show(ui, tokens);
        });
    });
}

/// Unlocks the vault, or with `to` moves its key there.
fn vault_button(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    state: &mut SettingsUi,
    enabled: bool,
    label: &str,
    to: Option<KeyStore>,
) {
    let clicked = ui.add_enabled(enabled, egui::Button::new(label)).clicked();
    let enter = enabled && to.is_none() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    if !clicked && !enter {
        return;
    }
    let password = std::mem::take(&mut state.password);
    let (slot, core2) = (state.security.start(), Arc::clone(core));
    core.spawn(async move {
        let r = match to {
            None => core2.vault.unlock(&password).await.map(|()| "Unlocked"),
            Some(s) => core2.vault.set_store(s, &password).await.map(|()| "Saved"),
        };
        if r.is_ok() {
            core2.load_vault();
        }
        *slot.lock().unwrap() = Some(r.map(Into::into));
        core2.repaint();
    });
}

fn log_tab(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    state: &mut SettingsUi,
    cfg: &mut AppConfig,
    tokens: &ThemeTokens,
) -> bool {
    let mut c = false;
    muted(
        ui,
        tokens,
        "Records what MegaRiver does without account names, addresses, paths or links, so you can \
         attach it to a bug report.",
    );
    ui.horizontal_wrapped(|ui| {
        toggle(ui, tokens, &mut cfg.record_debug_log, "Record", &mut c);
        toggle(
            ui,
            tokens,
            &mut cfg.enable_log_file,
            "Also write megariver.log",
            &mut c,
        );
    });
    let events = core.log.filtered(state.log_area, &state.log_query);
    ui.horizontal_wrapped(|ui| {
        let combo = egui::ComboBox::from_id_salt("log_area")
            .height(480.0)
            .selected_text(state.log_area.map_or("Every area", Area::label))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut state.log_area, None, "Every area");
                for a in Area::ALL {
                    ui.selectable_value(&mut state.log_area, Some(a), a.label());
                }
            });
        named(combo.response, "Area");
        ui.add(
            egui::TextEdit::singleline(&mut state.log_query)
                .field()
                .desired_width(200.0)
                .hint_text("Filter"),
        );
        let text = || {
            let lines: Vec<String> = events.iter().map(|e| e.line()).collect();
            lines.join("\n") + "\n"
        };
        ui.add_enabled_ui(!events.is_empty(), |ui| {
            if ui.button("Copy").clicked() {
                core.emit(UiEvent::Copy(text(), "Log copied".into()));
            }
            if ui.button("Save").clicked() {
                let picked = crate::ui::outside::save_file("megariver-debug.txt", None);
                if let Some(p) = picked {
                    if let Err(e) = std::fs::write(&p, text()) {
                        core.fail(format!("Could not save the log: {e}"));
                    }
                }
            }
            if ui.button("Clear").clicked() {
                core.log.clear();
            }
        });
        muted(ui, tokens, count(events.len(), "event"));
    });
    if events.is_empty() {
        muted(
            ui,
            tokens,
            if cfg.record_debug_log {
                "No events yet."
            } else {
                "Recording is off. Turn it on, then repeat what went wrong."
            },
        );
        return c;
    }
    card(ui, tokens, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        // Follows new events until the user scrolls up.
        egui::ScrollArea::both()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show_rows(ui, 16.0, events.len(), |ui, range| {
                for e in &events[range] {
                    let line = RichText::new(e.line()).monospace().size(12.0);
                    ui.add(
                        egui::Label::new(line.color(tokens.text_primary))
                            .wrap_mode(egui::TextWrapMode::Extend),
                    );
                }
            });
    });
    c
}

fn about_tab(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    cfg: &mut AppConfig,
    tokens: &ThemeTokens,
) -> bool {
    let mut c = false;
    card(ui, tokens, |ui| {
        section_title(ui, tokens, concat!("MegaRiver ", env!("CARGO_PKG_VERSION")));
        muted(
            ui,
            tokens,
            "An unofficial MEGA client based on MegaBasterd and MegaBasterd2 by tonikelope. Free \
             software under the GPL 3.0 or later.",
        );
        let state = STATE.read().unwrap().clone();
        match &state {
            UpdateState::Unknown => {}
            UpdateState::Checking => {
                ui.spinner();
            }
            UpdateState::Current => {
                muted(ui, tokens, "This is the newest version.");
            }
            UpdateState::Available { version, .. } => {
                ui.label(
                    RichText::new(format!("MegaRiver {version} is available."))
                        .color(tokens.text_primary),
                );
            }
            UpdateState::Failed(e) => problem(ui, tokens, format!("Could not check: {e}")),
        }
        ui.horizontal(|ui| {
            if let UpdateState::Available { page, .. } = &state {
                if ui
                    .add(primary_button(tokens, "Open Release Page"))
                    .clicked()
                {
                    let _ = crate::ui::outside::open(page);
                }
            }
            let checking = state == UpdateState::Checking;
            if ui
                .add_enabled(!checking, egui::Button::new("Check for Updates"))
                .clicked()
            {
                let core2 = Arc::clone(core);
                core.spawn(async move { core2.check_for_updates(true).await });
            }
        });
        toggle(
            ui,
            tokens,
            &mut cfg.desktop.check_updates,
            "Check for updates on GitHub when MegaRiver starts",
            &mut c,
        );
    });
    c
}

fn show_appearance_tab(
    ui: &mut egui::Ui,
    ui_cfg: &mut UiCustomization,
    tokens: &ThemeTokens,
) -> bool {
    let mut changed = false;

    card(ui, tokens, |ui| {
        ui.label(
            RichText::new("Theme & Accent")
                .size(14.5)
                .strong()
                .color(tokens.text_primary),
        );
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Mode:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            for (mode, label) in [(ThemeMode::Light, "Light"), (ThemeMode::Dark, "Dark")] {
                if ui
                    .selectable_label(ui_cfg.theme_mode == mode, label)
                    .clicked()
                {
                    ui_cfg.theme_mode = mode;
                    changed = true;
                }
            }
        });

        ui.add_space(10.0);
        ui.label(
            RichText::new("Accent color:")
                .size(13.0)
                .color(tokens.text_secondary),
        );
        ui.add_space(6.0);

        let is_dark = ui_cfg.theme_mode == ThemeMode::Dark;
        ui.horizontal_wrapped(|ui| {
            for preset in AccentPreset::PRESETS {
                let swatch = resolve_accent(preset, ui_cfg.custom_accent_rgb, is_dark);
                let selected = ui_cfg.accent_preset == preset;
                if accent_swatch(ui, swatch, preset.label(), selected, tokens) {
                    ui_cfg.accent_preset = preset;
                    changed = true;
                }
            }

            let custom_color = Color32::from_rgb(
                ui_cfg.custom_accent_rgb[0],
                ui_cfg.custom_accent_rgb[1],
                ui_cfg.custom_accent_rgb[2],
            );
            let mut rgb = [custom_color.r(), custom_color.g(), custom_color.b()];
            let picker = ui.color_edit_button_srgb(&mut rgb);
            if named(picker, "Custom accent color").changed() {
                ui_cfg.custom_accent_rgb = rgb;
                ui_cfg.accent_preset = AccentPreset::Custom;
                changed = true;
            }
            ui.label(
                RichText::new("Custom")
                    .size(12.5)
                    .color(tokens.text_secondary),
            );
        });
    });

    ui.add_space(12.0);

    card(ui, tokens, |ui| {
        ui.label(
            RichText::new("Layout & Surfaces")
                .size(14.5)
                .strong()
                .color(tokens.text_primary),
        );
        ui.add_space(10.0);

        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Row density:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            for d in [
                DensityMode::Compact,
                DensityMode::Standard,
                DensityMode::Comfortable,
            ] {
                if ui
                    .selectable_label(ui_cfg.density == d, d.label())
                    .clicked()
                {
                    ui_cfg.density = d;
                    changed = true;
                }
            }
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Corner radius:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            for c in [CornerStyle::Sharp, CornerStyle::Standard, CornerStyle::Soft] {
                if ui
                    .selectable_label(ui_cfg.corner_style == c, c.label())
                    .clicked()
                {
                    ui_cfg.corner_style = c;
                    changed = true;
                }
            }
        });

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                RichText::new("Text scale:")
                    .size(13.0)
                    .color(tokens.text_secondary),
            );
            if slider(
                ui,
                tokens,
                &mut ui_cfg.font_scale,
                0.85..=1.25,
                0.05,
                2,
                "x",
                "Text scale",
            )
            .changed()
            {
                changed = true;
            }
        });

        ui.add_space(8.0);
        if checkbox(
            ui,
            tokens,
            &mut ui_cfg.show_speed_graph,
            "Show 60s speed graph in sidebar",
        )
        .changed()
        {
            changed = true;
        }

        ui.add_space(10.0);
        if ui.button("Reset Appearance to Defaults").clicked() {
            *ui_cfg = UiCustomization::default();
            changed = true;
        }
    });

    changed
}

fn accent_swatch(
    ui: &mut egui::Ui,
    color: Color32,
    label: &str,
    selected: bool,
    tokens: &ThemeTokens,
) -> bool {
    // Sized to the label so longer names like "MegaBasterd" don't run past the border.
    let font = egui::FontId::proportional(12.0);
    let text_w = ui
        .painter()
        .layout_no_wrap(label.to_owned(), font.clone(), tokens.text_primary)
        .size()
        .x;
    let width = (26.0 + text_w + 12.0).max(76.0);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(width, 30.0), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, label)
    });
    let bg = if selected && resp.hovered() {
        tokens.selected_hover()
    } else if selected {
        tokens.surface_selected
    } else if resp.hovered() {
        tokens.surface_hover
    } else {
        tokens.bg
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(tokens.control_radius as u8), bg);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(tokens.control_radius as u8),
        Stroke::new(
            if selected { 1.5_f32 } else { 1.0_f32 },
            if selected { color } else { tokens.border },
        ),
        egui::StrokeKind::Inside,
    );
    let dot_center = egui::pos2(rect.left() + 14.0, rect.center().y);
    ui.painter().circle_filled(dot_center, 6.0, color);
    ui.painter().text(
        egui::pos2(rect.left() + 26.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        font,
        tokens.text_primary,
    );
    resp.clicked()
}
