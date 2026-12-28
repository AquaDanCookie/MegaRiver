//! Dialogs shown over any page.

use crate::config::AppConfig;
use crate::mega::links::extract_links;
use crate::services::{Core, DownloadRequest};
use crate::ui::folder_picker::{self, FolderPicker, PickerOutcome};
use crate::ui::fonts;
use crate::ui::icons::{icon_button, IconKind};
use crate::ui::theme::ThemeTokens;
use crate::ui::upload::UploadDialog;
use crate::ui::widgets::{
    checkbox, count, filled_danger, form_row, muted, named, path_row, primary_button, problem,
};
use crate::ui::FieldExt;
use egui::{CornerRadius, RichText};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveDialog {
    #[default]
    None,
    AddDownload,
    AddUpload,
    FolderPicker,
}

type ConfirmAction = Box<dyn FnOnce(&Arc<Core>) + Send>;

/// Question with a single action. Shown above everything else.
pub struct Confirm {
    pub title: String,
    pub body: String,
    pub button: String,
    pub danger: bool,
    /// Text the user must type before the action unlocks.
    pub phrase: Option<String>,
    typed: String,
    action: ConfirmAction,
}

impl Confirm {
    pub fn new(
        title: impl Into<String>,
        body: impl Into<String>,
        button: impl Into<String>,
        action: impl FnOnce(&Arc<Core>) + Send + 'static,
    ) -> Self {
        Self {
            title: title.into(),
            body: body.into(),
            button: button.into(),
            danger: true,
            phrase: None,
            typed: String::new(),
            action: Box::new(action),
        }
    }

    pub fn harmless(mut self) -> Self {
        self.danger = false;
        self
    }

    pub fn typed(mut self, phrase: &str) -> Self {
        self.phrase = Some(phrase.into());
        self
    }
}

#[derive(Default)]
struct CodePrompt {
    email: String,
    code: String,
    refused: bool,
}

#[derive(Default)]
pub struct Dialogs {
    pub active: ActiveDialog,
    pub links: String,
    pub request: DownloadRequest,
    dir_text: String,
    note: Option<String>,
    error: Option<String>,
    pub picker: FolderPicker,
    picker_request: DownloadRequest,
    pub upload: UploadDialog,
    pub confirm: Option<Confirm>,
    codes: Vec<CodePrompt>,
    focus: bool,
    focus_password: bool,
}

impl Dialogs {
    /// Opens the download editor, adding `links` to an unfinished draft.
    pub fn open_download(&mut self, core: &Core, links: &str, note: Option<String>) {
        if self.active != ActiveDialog::AddDownload {
            let password = self.request.password.take();
            self.request = core.default_request();
            self.request.password = password;
            self.dir_text = self.request.dir.display().to_string();
            self.active = ActiveDialog::AddDownload;
            self.focus = true;
        }
        for line in links.lines().filter(|l| !l.trim().is_empty()) {
            if !self.links.contains(line) {
                if !self.links.is_empty() && !self.links.ends_with('\n') {
                    self.links.push('\n');
                }
                self.links.push_str(line);
            }
        }
        self.note = note;
        self.error = None;
    }

    /// Opens the download editor again for links that need a MegaCrypter password.
    pub fn ask_password(&mut self, core: &Core, links: &str, wrong: bool, req: DownloadRequest) {
        let note = if wrong {
            "Wrong MegaCrypter password. Try again."
        } else {
            "Enter the MegaCrypter password for this."
        };
        self.open_download(core, links, Some(note.into()));
        self.dir_text = req.dir.display().to_string();
        self.request = DownloadRequest {
            password: None,
            ..req
        };
        self.focus = false;
        self.focus_password = true;
    }

    pub fn open_upload(&mut self, cfg: &AppConfig) {
        if self.active != ActiveDialog::AddUpload {
            self.upload.prepare(cfg);
            self.active = ActiveDialog::AddUpload;
        }
    }

    pub fn open_picker(&mut self, picker: FolderPicker, request: DownloadRequest) {
        self.picker = picker;
        self.picker_request = request;
        self.active = ActiveDialog::FolderPicker;
    }

    /// Whether `error` only repeats what an open code prompt asks for.
    pub fn asks_code_for(&self, error: &str) -> bool {
        let needed = crate::services::accounts::OpenError::CodeRequired;
        let mut open = self.codes.iter();
        open.any(|c| error == format!("{}: {needed}", c.email))
    }

    #[cfg(test)]
    pub fn is_asking_code(&self) -> bool {
        !self.codes.is_empty()
    }

    pub fn ask_code(&mut self, email: String, refused: bool) {
        if self.codes.iter().all(|c| c.email != email) {
            self.codes.push(CodePrompt {
                email,
                code: String::new(),
                refused,
            });
        }
    }

    pub fn is_open(&self) -> bool {
        self.active != ActiveDialog::None || self.confirm.is_some() || !self.codes.is_empty()
    }

    fn close(&mut self) {
        self.active = ActiveDialog::None;
        self.error = None;
        self.note = None;
        self.picker = FolderPicker::default();
    }

    pub fn show(&mut self, ctx: &egui::Context, core: &Arc<Core>, tokens: &ThemeTokens) {
        if self.confirm.is_some() {
            self.show_confirm(ctx, core, tokens);
        } else if !self.codes.is_empty() {
            self.show_code(ctx, core, tokens);
        } else if self.active != ActiveDialog::None
            && ctx.input(|i| i.key_pressed(egui::Key::Escape))
            && ctx.memory(|m| !m.any_popup_open())
        {
            self.close();
            return;
        }
        match self.active {
            ActiveDialog::None => {}
            ActiveDialog::AddDownload => self.show_download(ctx, core, tokens),
            ActiveDialog::AddUpload => {
                if self.upload.show(ctx, core, tokens) {
                    self.close();
                }
            }
            ActiveDialog::FolderPicker => {
                let outcome = folder_picker::show_window(
                    ctx,
                    &mut self.picker,
                    &mut self.picker_request.smart_proxy,
                    tokens,
                );
                match outcome {
                    Some(PickerOutcome::Download(files, dir)) => {
                        self.picker_request.dir = dir;
                        core.queue_files(files, &self.picker_request);
                        self.close();
                    }
                    Some(PickerOutcome::Reload(link)) => {
                        let req = DownloadRequest {
                            dir: self.picker.dest_dir.clone(),
                            ..self.picker_request.clone()
                        };
                        core.spawn(Arc::clone(core).reload_folder(link, req));
                        self.close();
                    }
                    Some(PickerOutcome::Cancel) => self.close(),
                    None => {}
                }
            }
        }
    }

    fn show_download(&mut self, ctx: &egui::Context, core: &Arc<Core>, tokens: &ThemeTokens) {
        let mut done = false;
        let cfg = core.cfg();
        let screen = ctx.screen_rect();
        let short = ctx.screen_rect().height() < 600.0;
        egui::Window::new("New Download")
            .title_bar(false)
            .collapsible(false)
            .resizable(true)
            .default_width(620.0)
            .max_height(screen.height() - 60.0)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(screen.center())
            .show(ctx, |ui| {
                done = window_title(ui, tokens, "New Download");
                muted(
                    ui,
                    tokens,
                    "Paste any text with MEGA or MegaCrypter links in it. Folder links, \
                     encoded links and dlc:// entries work too.",
                );
                egui::ScrollArea::vertical()
                    .id_salt("link_draft")
                    .max_height(220.0)
                    .show(ui, |ui| {
                        let field = ui.add(
                            egui::TextEdit::multiline(&mut self.links)
                                .field()
                                .desired_width(f32::INFINITY)
                                .desired_rows(if short { 4 } else { 7 })
                                .hint_text("https://mega.nz/file/..."),
                        );
                        if std::mem::take(&mut self.focus) {
                            field.request_focus();
                        }
                    });
                if let Some(note) = &self.note {
                    ui.label(
                        RichText::new(note)
                            .size(tokens.px(13.5))
                            .color(tokens.warning),
                    );
                }
                form_row(ui, tokens, "Save to", |ui| {
                    if path_row(ui, &mut self.dir_text, "Download folder", true) {
                        self.request.dir = PathBuf::from(self.dir_text.trim());
                    }
                });
                form_row(ui, tokens, "Download with", |ui| {
                    let current = self.request.account.clone();
                    let combo = egui::ComboBox::from_id_salt("download_account")
                        .selected_text(current.as_deref().unwrap_or("No account (anonymous)"))
                        .width(260.0)
                        .show_ui(ui, |ui| {
                            let slot = &mut self.request.account;
                            ui.selectable_value(slot, None, "No account (anonymous)");
                            for email in core.accounts.emails() {
                                ui.selectable_value(slot, Some(email.clone()), email);
                            }
                        });
                    named(combo.response, "Download with");
                });
                form_row(ui, tokens, "MegaCrypter password", |ui| {
                    let mut password = self.request.password.take().unwrap_or_default();
                    let field = ui.add(
                        egui::TextEdit::singleline(&mut password)
                            .field()
                            .password(true)
                            .desired_width(260.0)
                            .hint_text("Only for protected links"),
                    );
                    if std::mem::take(&mut self.focus_password) {
                        field.request_focus();
                    }
                    self.request.password = Some(password).filter(|p| !p.is_empty());
                });
                ui.add_enabled_ui(cfg.smart_proxy.enabled, |ui| {
                    checkbox(
                        ui,
                        tokens,
                        &mut self.request.smart_proxy,
                        "Use SmartProxy when MEGA's quota runs out",
                    )
                    .on_disabled_hover_text("Turn SmartProxy on first, on its own page");
                });
                checkbox(
                    ui,
                    tokens,
                    &mut self.request.whole_folders,
                    "Add whole folders without choosing files",
                );
                if cfg.downloads.freeze {
                    muted(
                        ui,
                        tokens,
                        "New downloads are frozen: they wait on hold until you start them.",
                    );
                }
                if let Some(e) = &self.error {
                    problem(ui, tokens, e);
                }
                ui.add_space(4.0);
                let found = extract_links(&self.links).len()
                    + crate::mega::containers::inline_dlc(&self.links).len();
                ui.horizontal(|ui| {
                    if ui.button("Open DLC File").clicked() {
                        if let Some(path) =
                            crate::ui::outside::pick_file(Some(("Link containers", &["dlc"])), None)
                        {
                            core.spawn(Arc::clone(core).import_dlc(path));
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let label = match found {
                            0 => "Add Links".to_string(),
                            n => format!("Add {}", count(n, "Link")),
                        };
                        if ui.add(primary_button(tokens, label)).clicked() {
                            if found == 0 {
                                self.error = Some("There are no links in this text yet".into());
                            } else if self.request.dir.as_os_str().is_empty() {
                                self.error = Some("Choose a download folder".into());
                            } else {
                                let text = std::mem::take(&mut self.links);
                                core.spawn(Arc::clone(core).add_links(text, self.request.clone()));
                                self.request.password = None;
                                done = true;
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            done = true;
                        }
                    });
                });
                if !crate::mega::containers::inline_dlc(&self.links).is_empty() {
                    muted(ui, tokens, DLC_NOTE);
                }
            });
        if done {
            self.close();
        }
    }

    fn show_confirm(&mut self, ctx: &egui::Context, core: &Arc<Core>, tokens: &ThemeTokens) {
        let Some(c) = &mut self.confirm else { return };
        let mut choice = None;
        let modal = modal(ctx, tokens, "confirm", |ui| {
            dialog_title(ui, tokens, &c.title);
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(&c.body)
                            .size(tokens.px(14.0))
                            .color(tokens.text_secondary),
                    );
                });
            let mut ready = true;
            if let Some(phrase) = &c.phrase {
                ui.add_space(8.0);
                muted(ui, tokens, format!("Type {phrase} to continue"));
                let field = ui.add(
                    egui::TextEdit::singleline(&mut c.typed)
                        .field()
                        .desired_width(220.0),
                );
                crate::ui::widgets::focus_first(ui, &field);
                ready = c.typed.trim() == phrase;
            }
            ui.add_space(12.0);
            crate::ui::widgets::button_row(ui, |ui| {
                let button = if c.danger {
                    filled_danger(tokens, &c.button)
                } else {
                    primary_button(tokens, &c.button)
                };
                if ui.add_enabled(ready, button).clicked() {
                    choice = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(false);
                }
            });
        });
        if modal.should_close() {
            choice = choice.or(Some(false));
        }
        if let Some(confirmed) = choice {
            let c = self.confirm.take().expect("checked above");
            if confirmed {
                (c.action)(core);
            }
        }
    }

    fn show_code(&mut self, ctx: &egui::Context, core: &Arc<Core>, tokens: &ThemeTokens) {
        let Some(p) = self.codes.first_mut() else {
            return;
        };
        let mut choice = None;
        let modal = modal(ctx, tokens, "two_factor", |ui| {
            dialog_title(ui, tokens, "Two-Factor Code");
            ui.label(
                RichText::new(format!(
                    "Enter the current code from the authenticator app for {}.",
                    p.email
                ))
                .size(tokens.px(14.0))
                .color(tokens.text_secondary),
            );
            if p.refused {
                problem(
                    ui,
                    tokens,
                    "MEGA did not accept that code. Enter the newest one.",
                );
            }
            ui.add_space(8.0);
            let field = ui.add(
                egui::TextEdit::singleline(&mut p.code)
                    .field()
                    .desired_width(160.0)
                    .hint_text("6 digits"),
            );
            if !field.has_focus() && !field.lost_focus() {
                field.request_focus();
            }
            let valid =
                p.code.trim().len() == 6 && p.code.trim().bytes().all(|b| b.is_ascii_digit());
            let entered = field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.add_space(12.0);
            crate::ui::widgets::button_row(ui, |ui| {
                let sign_in = ui.add_enabled(valid, primary_button(tokens, "Sign In"));
                if sign_in.clicked() || (entered && valid) {
                    choice = Some(true);
                }
                if ui.button("Cancel").clicked() {
                    choice = Some(false);
                }
            });
        });
        if modal.should_close() {
            choice = choice.or(Some(false));
        }
        if let Some(sign_in) = choice {
            let p = self.codes.remove(0);
            if sign_in {
                let core2 = Arc::clone(core);
                core.spawn(async move {
                    let _job = core2.job("Signing in");
                    match core2.open_account(&p.email, Some(p.code.trim())).await {
                        Ok(_) => core2.toast(format!("Signed in to {}", p.email)),
                        Err(crate::services::accounts::OpenError::CodeRequired) => {
                            core2.emit(crate::services::UiEvent::AskCode(p.email, true));
                        }
                        Err(e) => core2.fail(format!("{}: {e}", p.email)),
                    }
                });
            }
        }
    }
}

const DLC_NOTE: &str = "Opening a DLC sends only its key identifier to JDownloader's key service.";

pub fn modal<R>(
    ctx: &egui::Context,
    tokens: &ThemeTokens,
    id: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> egui::ModalResponse<R> {
    egui::Modal::new(egui::Id::new(("modal", id)))
        .frame(
            egui::Frame::NONE
                .fill(tokens.raised)
                .shadow(tokens.shadow())
                .corner_radius(CornerRadius::same(tokens.card_radius as u8))
                .inner_margin(egui::Margin::same(20)),
        )
        .show(ctx, |ui| {
            ui.set_width(420.0_f32.min(ctx.screen_rect().width() - 80.0));
            add(ui)
        })
}

/// Title and close button at the top of a window. Returns true when it should close.
pub fn window_title(ui: &mut egui::Ui, tokens: &ThemeTokens, title: &str) -> bool {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .font(fonts::medium(ui.ctx(), tokens.px(17.5)))
                .color(tokens.text_primary),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            icon_button(ui, IconKind::Close, "Close window", tokens).clicked()
        })
        .inner
    })
    .inner
}

pub fn dialog_title(ui: &mut egui::Ui, tokens: &ThemeTokens, text: &str) {
    ui.label(
        RichText::new(text)
            .font(fonts::medium(ui.ctx(), tokens.px(17.5)))
            .color(tokens.text_primary),
    );
    ui.add_space(6.0);
}
