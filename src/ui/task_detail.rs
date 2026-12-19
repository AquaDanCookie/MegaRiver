use crate::transfer::{format_bytes, format_eta, format_speed, TransferItem};
use crate::ui::theme::ThemeTokens;
use egui::{Margin, RichText};

pub enum DetailAction {
    Close,
    OpenFolder,
    CopyStreamUrl(String),
    OpenStreamUrl(String),
}

pub fn show_task_detail(
    parent: &mut egui::Ui,
    item: &TransferItem,
    tokens: &ThemeTokens,
) -> Option<DetailAction> {
    let ctx = parent.ctx().clone();
    let mut action = None;

    egui::SidePanel::right("megariver_inspector")
        .resizable(true)
        .default_width(310.0)
        .min_width(250.0)
        .max_width(440.0)
        .frame(
            egui::Frame::NONE
                .fill(tokens.surface)
                .corner_radius(crate::ui::window_frame::outer_corners(
                    &ctx, tokens, false, false, false, true,
                ))
                .inner_margin(Margin::same(16)),
        )
        .show_inside(parent, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Transfer Details")
                        .size(15.0)
                        .strong()
                        .color(tokens.text_primary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        action = Some(DetailAction::Close);
                    }
                });
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(10.0);

            egui::ScrollArea::vertical().show(ui, |ui| {
                detail_row(ui, "File", &item.name, tokens);
                detail_row(ui, "Status", item.status.label(), tokens);
                detail_row(ui, "Added", &item.created_at, tokens);
                detail_row(ui, "Source", &item.source, tokens);
                detail_row(
                    ui,
                    "Size",
                    &format!(
                        "{} / {}",
                        format_bytes(item.completed_bytes),
                        format_bytes(item.total_bytes)
                    ),
                    tokens,
                );
                detail_row(ui, "Speed", &format_speed(item.speed_bps), tokens);
                detail_row(ui, "ETA", &format_eta(item.eta_seconds()), tokens);
                detail_row(
                    ui,
                    "Slots",
                    &format!(
                        "{} active / {} configured",
                        item.active_slots, item.configured_slots
                    ),
                    tokens,
                );
                detail_row(
                    ui,
                    "Proxy",
                    item.active_proxy.as_deref().unwrap_or("Direct connection"),
                    tokens,
                );
                detail_row(
                    ui,
                    "Destination",
                    &item.target_path.display().to_string(),
                    tokens,
                );

                if let Some(ref stream_url) = item.stream_url {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Local Stream URL")
                            .size(12.0)
                            .strong()
                            .color(tokens.text_secondary),
                    );
                    ui.label(
                        RichText::new(stream_url)
                            .size(12.0)
                            .color(tokens.accent_text),
                    );
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if ui.button("Copy URL").clicked() {
                            action = Some(DetailAction::CopyStreamUrl(stream_url.clone()));
                        }
                        if ui.button("Open in Player").clicked() {
                            action = Some(DetailAction::OpenStreamUrl(stream_url.clone()));
                        }
                    });
                }

                ui.add_space(10.0);
                if ui.button("Open Destination Folder").clicked() {
                    action = Some(DetailAction::OpenFolder);
                }

                ui.add_space(14.0);
                ui.label(
                    RichText::new("Activity Log")
                        .size(13.0)
                        .strong()
                        .color(tokens.text_primary),
                );
                ui.add_space(6.0);

                if item.logs.is_empty() {
                    ui.label(
                        RichText::new("No log entries recorded yet.")
                            .size(12.0)
                            .color(tokens.text_secondary),
                    );
                } else {
                    for line in item.logs.iter().rev().take(40) {
                        ui.label(RichText::new(line).size(11.5).color(tokens.text_secondary));
                    }
                }
            });
        });

    action
}

fn detail_row(ui: &mut egui::Ui, label: &str, value: &str, tokens: &ThemeTokens) {
    ui.label(RichText::new(label).size(11.5).color(tokens.text_secondary));
    ui.label(RichText::new(value).size(13.0).color(tokens.text_primary));
    ui.add_space(8.0);
}
