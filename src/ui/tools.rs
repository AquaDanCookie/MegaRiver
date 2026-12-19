use crate::ui::FieldExt;
use crate::tools::{merge_files, split_file};
use crate::ui::theme::ThemeTokens;
use egui::{CornerRadius, Margin, RichText, Stroke};
use std::path::PathBuf;

#[derive(Default)]
pub struct ToolsState {
    pub split_source: String,
    pub split_output_dir: String,
    pub split_part_mb: u64,
    pub split_status: Option<Result<String, String>>,

    pub merge_first_part: String,
    pub merge_output_file: String,
    pub merge_status: Option<Result<String, String>>,
}

impl ToolsState {
    pub fn with_defaults(default_dir: PathBuf) -> Self {
        Self {
            split_output_dir: default_dir.display().to_string(),
            split_part_mb: 100,
            ..Default::default()
        }
    }
}

pub enum ToolsAction {
    ImportDlcFile(PathBuf),
    ImportElcFile(PathBuf),
}

pub fn show_tools_view(
    ui: &mut egui::Ui,
    state: &mut ToolsState,
    tokens: &ThemeTokens,
) -> Vec<ToolsAction> {
    let mut actions = Vec::new();

    ui.label(
        RichText::new("Tools")
            .size(20.0)
            .strong()
            .color(tokens.text_primary),
    );
    ui.label(
        RichText::new("MegaBasterd utilities for DLC/ELC link containers, splitting large files, and merging parts.")
            .size(13.0)
            .color(tokens.text_secondary),
    );
    ui.add_space(14.0);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // Link Containers (DLC / ELC)
            section_card(ui, tokens, |ui| {
                ui.label(
                    RichText::new("Link Containers (DLC / ELC)")
                        .size(14.5)
                        .strong()
                        .color(tokens.text_primary),
                );
                ui.label(
                    RichText::new("Import a .dlc or .elc / .txt container file to extract MEGA and MegaCrypter links into the download dialog.")
                        .size(12.5)
                        .color(tokens.text_secondary),
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let dlc_btn = egui::Button::new(
                        RichText::new("Import .DLC File").color(tokens.accent_fg),
                    )
                    .fill(tokens.accent)
                    .corner_radius(CornerRadius::same(tokens.control_radius as u8));
                    if ui.add(dlc_btn).clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("DLC Container", &["dlc"])
                            .pick_file()
                        {
                            actions.push(ToolsAction::ImportDlcFile(path));
                        }
                    }

                    if ui.button("Import .ELC / Text File").clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("ELC or Text", &["elc", "txt"])
                            .pick_file()
                        {
                            actions.push(ToolsAction::ImportElcFile(path));
                        }
                    }
                });
            });

            ui.add_space(12.0);

            // File Splitter
            section_card(ui, tokens, |ui| {
                ui.label(
                    RichText::new("File Splitter")
                        .size(14.5)
                        .strong()
                        .color(tokens.text_primary),
                );
                ui.label(
                    RichText::new("Split a large file into fixed-size .part001, .part002 chunks before uploading.")
                        .size(12.5)
                        .color(tokens.text_secondary),
                );
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label(RichText::new("Source file:").size(13.0).color(tokens.text_secondary));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.split_source).field()
                            .desired_width(340.0)
                            .hint_text("/path/to/large_file.iso"),
                    );
                    if ui.button("Browse").clicked() {
                        if let Some(f) = rfd::FileDialog::new().pick_file() {
                            state.split_source = f.display().to_string();
                        }
                    }
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Output folder:").size(13.0).color(tokens.text_secondary));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.split_output_dir).field()
                            .desired_width(340.0),
                    );
                    if ui.button("Browse").clicked() {
                        if let Some(d) = rfd::FileDialog::new().pick_folder() {
                            state.split_output_dir = d.display().to_string();
                        }
                    }
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Part size (MB):").size(13.0).color(tokens.text_secondary));
                    ui.add(
                        egui::DragValue::new(&mut state.split_part_mb)
                            .range(1..=10_000)
                            .speed(10),
                    );
                    if ui.button("Split File").clicked() {
                        let res = split_file(
                            &PathBuf::from(state.split_source.trim()),
                            &PathBuf::from(state.split_output_dir.trim()),
                            state.split_part_mb,
                        );
                        state.split_status = Some(res.map(|parts| {
                            format!("Created {} part file(s).", parts.len())
                        }));
                    }
                });

                if let Some(ref res) = state.split_status {
                    ui.add_space(6.0);
                    match res {
                        Ok(msg) => {
                            ui.label(RichText::new(msg).size(12.5).color(tokens.success));
                        }
                        Err(err) => {
                            ui.label(RichText::new(err).size(12.5).color(tokens.danger));
                        }
                    }
                }
            });

            ui.add_space(12.0);

            // File Merger
            section_card(ui, tokens, |ui| {
                ui.label(
                    RichText::new("File Merger")
                        .size(14.5)
                        .strong()
                        .color(tokens.text_primary),
                );
                ui.label(
                    RichText::new("Select the .part001 file to join all matching .partNNN chunks back into one file.")
                        .size(12.5)
                        .color(tokens.text_secondary),
                );
                ui.add_space(8.0);

                ui.horizontal(|ui| {
                    ui.label(RichText::new("First part (.part001):").size(13.0).color(tokens.text_secondary));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.merge_first_part).field()
                            .desired_width(310.0)
                            .hint_text("/path/to/archive.bin.part001"),
                    );
                    if ui.button("Browse").clicked() {
                        if let Some(f) = rfd::FileDialog::new().pick_file() {
                            state.merge_first_part = f.display().to_string();
                            if state.merge_output_file.is_empty() {
                                if let Some(stripped) =
                                    state.merge_first_part.rsplit_once(".part")
                                {
                                    state.merge_output_file = stripped.0.to_string();
                                }
                            }
                        }
                    }
                });

                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Output file:").size(13.0).color(tokens.text_secondary));
                    ui.add(
                        egui::TextEdit::singleline(&mut state.merge_output_file).field()
                            .desired_width(340.0)
                            .hint_text("/path/to/archive.bin"),
                    );
                    if ui.button("Merge Parts").clicked() {
                        let res = merge_files(
                            &PathBuf::from(state.merge_first_part.trim()),
                            &PathBuf::from(state.merge_output_file.trim()),
                        );
                        state.merge_status = Some(res.map(|bytes| {
                            format!(
                                "Merged {} successfully.",
                                crate::transfer::format_bytes(bytes)
                            )
                        }));
                    }
                });

                if let Some(ref res) = state.merge_status {
                    ui.add_space(6.0);
                    match res {
                        Ok(msg) => {
                            ui.label(RichText::new(msg).size(12.5).color(tokens.success));
                        }
                        Err(err) => {
                            ui.label(RichText::new(err).size(12.5).color(tokens.danger));
                        }
                    }
                }
            });
        });

    actions
}

fn section_card(ui: &mut egui::Ui, tokens: &ThemeTokens, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::NONE
        .fill(tokens.surface)
        .stroke(Stroke::new(1.0_f32, tokens.border))
        .corner_radius(CornerRadius::same(tokens.card_radius as u8))
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}
