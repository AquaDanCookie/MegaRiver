use crate::mega::ResolvedMegaFile;
use crate::ui::folder_picker::{self, FolderPicker, PickerOutcome};
use crate::ui::theme::ThemeTokens;
use crate::ui::FieldExt;
use egui::{CornerRadius, RichText};
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ActiveDialog {
    #[default]
    None,
    AddDownload,
    AddUpload,
    AddStream,
    FolderPicker,
    ConfirmCancelAll,
}

#[derive(Default)]
pub struct DialogState {
    pub active: ActiveDialog,
    pub links_input: String,
    pub megacrypter_password: String,
    pub download_dir: PathBuf,
    pub upload_file_path: String,
    pub stream_link_input: String,
    pub validation_error: Option<String>,
    pub folder_picker: FolderPicker,
    /// Number of unfinished transfers the Cancel All confirmation will remove.
    pub cancel_all_count: usize,
}

pub enum DialogSubmit {
    Downloads {
        links: String,
        password: Option<String>,
        dir: PathBuf,
    },
    ImportDlc(PathBuf),
    FolderSelection {
        files: Vec<ResolvedMegaFile>,
        dir: PathBuf,
    },
    Upload {
        file_path: PathBuf,
    },
    Stream {
        link: String,
    },
    CancelAll,
}

pub fn show_dialogs(
    ctx: &egui::Context,
    state: &mut DialogState,
    tokens: &ThemeTokens,
) -> Option<DialogSubmit> {
    if state.active == ActiveDialog::None {
        return None;
    }

    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        state.active = ActiveDialog::None;
        state.validation_error = None;
        state.folder_picker = FolderPicker::default();
        return None;
    }

    let mut submit = None;

    match state.active {
        ActiveDialog::None => {}
        ActiveDialog::AddDownload => {
            let mut open = true;
            egui::Window::new("Add MEGA / MegaCrypter Download")
                .open(&mut open)
                .collapsible(false)
                .resizable(true)
                .default_width(540.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new(
                            "Paste MEGA file/folder links or MegaCrypter links (one per line):",
                        )
                        .size(13.0)
                        .color(tokens.text_secondary),
                    );
                    ui.add_space(6.0);
                    ui.add(
                        egui::TextEdit::multiline(&mut state.links_input)
                            .field()
                            .desired_width(f32::INFINITY)
                            .desired_rows(5)
                            .hint_text("Paste MEGA or MegaCrypter links, one per line"),
                    );

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("MegaCrypter password (optional):")
                                .size(12.5)
                                .color(tokens.text_secondary),
                        );
                        ui.add(
                            egui::TextEdit::singleline(&mut state.megacrypter_password)
                                .field()
                                .desired_width(220.0)
                                .password(true)
                                .hint_text("Leave blank if none"),
                        );
                    });

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Save to:")
                                .size(13.0)
                                .color(tokens.text_secondary),
                        );
                        let mut dir_str = state.download_dir.display().to_string();
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut dir_str)
                                    .field()
                                    .desired_width(330.0),
                            )
                            .changed()
                        {
                            state.download_dir = PathBuf::from(dir_str);
                        }
                        if ui.button("Browse").clicked() {
                            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                                state.download_dir = folder;
                            }
                        }
                    });

                    if let Some(ref err) = state.validation_error {
                        ui.add_space(6.0);
                        ui.label(RichText::new(err).size(12.5).color(tokens.danger));
                    }

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui.button("Import .DLC").clicked() {
                            if let Some(path) = rfd::FileDialog::new()
                                .add_filter("DLC Container", &["dlc"])
                                .pick_file()
                            {
                                submit = Some(DialogSubmit::ImportDlc(path));
                            }
                        }

                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let start_btn = egui::Button::new(
                                RichText::new("Start Download").color(tokens.accent_fg),
                            )
                            .fill(tokens.accent)
                            .corner_radius(CornerRadius::same(tokens.control_radius as u8));

                            if ui.add(start_btn).clicked() {
                                if state.links_input.trim().is_empty() {
                                    state.validation_error =
                                        Some("Paste at least one MEGA or MegaCrypter link.".into());
                                } else {
                                    let pw = if state.megacrypter_password.trim().is_empty() {
                                        None
                                    } else {
                                        Some(state.megacrypter_password.clone())
                                    };
                                    submit = Some(DialogSubmit::Downloads {
                                        links: state.links_input.clone(),
                                        password: pw,
                                        dir: state.download_dir.clone(),
                                    });
                                    state.links_input.clear();
                                    state.megacrypter_password.clear();
                                    state.validation_error = None;
                                    state.active = ActiveDialog::None;
                                }
                            }
                            if ui.button("Cancel").clicked() {
                                state.validation_error = None;
                                state.active = ActiveDialog::None;
                            }
                        });
                    });
                });
            if !open {
                state.active = ActiveDialog::None;
                state.validation_error = None;
            }
        }
        ActiveDialog::FolderPicker => {
            match folder_picker::show_window(ctx, &mut state.folder_picker, tokens) {
                Some(PickerOutcome::Download(files, dir)) => {
                    submit = Some(DialogSubmit::FolderSelection { files, dir });
                    state.folder_picker = FolderPicker::default();
                    state.active = ActiveDialog::None;
                }
                Some(PickerOutcome::Cancel) => {
                    state.folder_picker = FolderPicker::default();
                    state.active = ActiveDialog::None;
                }
                None => {}
            }
        }
        ActiveDialog::ConfirmCancelAll => {
            let n = state.cancel_all_count;
            let modal = egui::Modal::new(egui::Id::new("confirm_cancel_all"))
                .frame(
                    egui::Frame::NONE
                        .fill(tokens.surface)
                        .stroke(egui::Stroke::new(1.0_f32, tokens.border))
                        .corner_radius(CornerRadius::same(tokens.card_radius as u8))
                        .inner_margin(egui::Margin::same(20)),
                )
                .show(ctx, |ui| {
                    ui.set_width(380.0);
                    let mut choice = None;
                    let noun = if n == 1 { "transfer" } else { "transfers" };
                    ui.label(
                        RichText::new(format!("Cancel all {n} {noun}?"))
                            .size(16.0)
                            .strong()
                            .color(tokens.text_primary),
                    );
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(
                            "Every queued, running and paused transfer stops and is removed \
                             from the list. Partly downloaded files are deleted. Finished \
                             downloads are kept.",
                        )
                        .size(13.0)
                        .color(tokens.text_secondary),
                    );
                    ui.add_space(16.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let dark = egui::Color32::from_rgb(20, 20, 22);
                        let fg = if crate::ui::theme::contrast_ratio(
                            egui::Color32::WHITE,
                            tokens.danger,
                        ) >= crate::ui::theme::contrast_ratio(dark, tokens.danger)
                        {
                            egui::Color32::WHITE
                        } else {
                            dark
                        };
                        let confirm = egui::Button::new(
                            RichText::new(format!("Cancel {n} {noun}")).color(fg),
                        )
                        .fill(tokens.danger)
                        .corner_radius(CornerRadius::same(tokens.control_radius as u8));
                        if ui.add(confirm).clicked() {
                            choice = Some(true);
                        }
                        if ui.button("Keep Them").clicked() {
                            choice = Some(false);
                        }
                    });
                    choice
                });
            let choice = modal.inner.or(modal.should_close().then_some(false));
            if let Some(confirmed) = choice {
                state.active = ActiveDialog::None;
                if confirmed {
                    submit = Some(DialogSubmit::CancelAll);
                }
            }
        }
        ActiveDialog::AddUpload => {
            let mut open = true;
            egui::Window::new("Upload File to MEGA")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(480.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new("Select a local file to encrypt client-side and upload to your configured MEGA account.")
                            .size(13.0)
                            .color(tokens.text_secondary),
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut state.upload_file_path).field()
                                .desired_width(340.0)
                                .hint_text("/path/to/file"),
                        );
                        if ui.button("Browse").clicked() {
                            if let Some(file) = rfd::FileDialog::new().pick_file() {
                                state.upload_file_path = file.display().to_string();
                            }
                        }
                    });

                    if let Some(ref err) = state.validation_error {
                        ui.add_space(6.0);
                        ui.label(RichText::new(err).size(12.5).color(tokens.danger));
                    }

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let upload_btn = egui::Button::new(
                                RichText::new("Queue Upload").color(tokens.accent_fg),
                            )
                            .fill(tokens.accent)
                            .corner_radius(CornerRadius::same(tokens.control_radius as u8));

                            if ui.add(upload_btn).clicked() {
                                let p = PathBuf::from(state.upload_file_path.trim());
                                if state.upload_file_path.trim().is_empty() || !p.exists() {
                                    state.validation_error =
                                        Some("Select an existing local file first.".into());
                                } else {
                                    submit = Some(DialogSubmit::Upload { file_path: p });
                                    state.upload_file_path.clear();
                                    state.validation_error = None;
                                    state.active = ActiveDialog::None;
                                }
                            }
                            if ui.button("Cancel").clicked() {
                                state.validation_error = None;
                                state.active = ActiveDialog::None;
                            }
                        });
                    });
                });
            if !open {
                state.active = ActiveDialog::None;
                state.validation_error = None;
            }
        }
        ActiveDialog::AddStream => {
            let mut open = true;
            egui::Window::new("Stream MEGA Media")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .default_width(480.0)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.label(
                        RichText::new("Paste a MEGA file link to expose a local HTTP Range stream for VLC, mpv, or your browser.")
                            .size(13.0)
                            .color(tokens.text_secondary),
                    );
                    ui.add_space(8.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut state.stream_link_input).field()
                            .desired_width(f32::INFINITY)
                            .hint_text("https://mega.nz/file/..."),
                    );

                    if let Some(ref err) = state.validation_error {
                        ui.add_space(6.0);
                        ui.label(RichText::new(err).size(12.5).color(tokens.danger));
                    }

                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let stream_btn = egui::Button::new(
                                RichText::new("Start Stream").color(tokens.accent_fg),
                            )
                            .fill(tokens.accent)
                            .corner_radius(CornerRadius::same(tokens.control_radius as u8));

                            if ui.add(stream_btn).clicked() {
                                if state.stream_link_input.trim().is_empty() {
                                    state.validation_error =
                                        Some("Paste a valid MEGA file link first.".into());
                                } else {
                                    submit = Some(DialogSubmit::Stream {
                                        link: state.stream_link_input.trim().to_string(),
                                    });
                                    state.stream_link_input.clear();
                                    state.validation_error = None;
                                    state.active = ActiveDialog::None;
                                }
                            }
                            if ui.button("Cancel").clicked() {
                                state.validation_error = None;
                                state.active = ActiveDialog::None;
                            }
                        });
                    });
                });
            if !open {
                state.active = ActiveDialog::None;
                state.validation_error = None;
            }
        }
    }

    submit
}
