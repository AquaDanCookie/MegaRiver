use crate::transfer::{format_bytes, format_eta, format_speed, TransferItem};
use crate::ui::fonts;
use crate::ui::task_list::{menu_actions, status_label, TaskAction};
use crate::ui::theme::ThemeTokens;
use egui::{Margin, RichText};

pub enum DetailAction {
    Close,
    Task(TaskAction),
}

pub fn show_task_detail(
    parent: &mut egui::Ui,
    item: &TransferItem,
    tokens: &ThemeTokens,
) -> Option<DetailAction> {
    let ctx = parent.ctx().clone();
    let mut action = None;

    egui::SidePanel::right("megariver_inspector")
        .show_separator_line(false)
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
                .inner_margin(Margin {
                    left: 18,
                    right: 14,
                    top: 20,
                    bottom: 12,
                }),
        )
        .show_inside(parent, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Transfer Details")
                        .font(fonts::medium(ui.ctx(), tokens.px(16.0)))
                        .color(tokens.text_primary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        action = Some(DetailAction::Close);
                    }
                });
            });

            ui.add_space(12.0);

            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    detail_row(ui, "File", &item.name, tokens);
                    let status = match (&item.status, &item.wait) {
                        (crate::transfer::TransferStatus::Failed(e), _) => format!("Failed: {e}"),
                        (_, Some(w)) if status_label(item) == "Waiting" => {
                            format!("Waiting: {}", w.reason)
                        }
                        _ => status_label(item).to_string(),
                    };
                    detail_row(ui, "Status", &status, tokens);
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
                        "Connections",
                        &format!(
                            "{} open / {} configured",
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

                    if let Some(link) = &item.public_link {
                        detail_row(ui, "Public link", link, tokens);
                    }
                    if !item.labels.is_empty() {
                        detail_row(ui, "Video", &item.labels.join(", "), tokens);
                    }

                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
                        for (label, task, danger) in menu_actions(item) {
                            let text = RichText::new(label);
                            let text = if danger {
                                text.color(tokens.danger_on_control())
                            } else {
                                text
                            };
                            if ui.button(text).clicked() {
                                action = Some(DetailAction::Task(task));
                            }
                        }
                    });

                    ui.add_space(14.0);
                    ui.label(
                        RichText::new("Activity Log")
                            .font(fonts::medium(ui.ctx(), tokens.px(14.0)))
                            .color(tokens.text_primary),
                    );
                    ui.add_space(6.0);

                    if item.logs.is_empty() {
                        ui.label(
                            RichText::new("No log entries recorded yet.")
                                .size(tokens.px(13.0))
                                .color(tokens.text_secondary),
                        );
                    } else {
                        for line in item.logs.iter().rev().take(40) {
                            ui.label(
                                RichText::new(line)
                                    .size(tokens.px(13.0))
                                    .color(tokens.text_secondary),
                            );
                        }
                    }
                });
        });

    action
}

fn detail_row(ui: &mut egui::Ui, label: &str, value: &str, tokens: &ThemeTokens) {
    ui.label(
        RichText::new(label)
            .size(tokens.px(13.0))
            .color(tokens.text_secondary),
    );
    ui.label(
        RichText::new(value)
            .size(tokens.px(14.0))
            .color(tokens.text_primary),
    );
    ui.add_space(8.0);
}
