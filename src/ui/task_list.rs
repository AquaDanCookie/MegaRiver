use crate::transfer::{
    format_bytes, format_eta, format_speed, TransferItem, TransferKind, TransferStatus,
    TransferStore,
};
use crate::ui::icons::{paint_icon, IconKind};
use crate::ui::sidebar::NavView;
use crate::ui::theme::{blend, ThemeTokens};
use crate::ui::FieldExt;
use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, UiBuilder, Vec2};
use uuid::Uuid;

pub enum TaskAction {
    OpenAddDownload,
    OpenAddUpload,
    OpenStreamDialog,
    TogglePause(Uuid),
    Retry(Uuid),
    MoveUp(Uuid),
    MoveDown(Uuid),
    MoveToTop(Uuid),
    MoveToBottom(Uuid),
    /// Stop the transfer and take it off the list.
    Cancel(Uuid),
    Remove(Uuid),
    OpenFolder(Uuid),
    Select(Uuid),
    PauseAll,
    ResumeAll,
    ClearFinished,
    ToggleClipboardMonitor,
    /// Ask for confirmation, then cancel and remove every unfinished transfer.
    RequestCancelAll,
}

/// Square icon buttons on each transfer card.
const ROW_BTN: f32 = 26.0;
/// Card height used until the first card has been measured.
const DEFAULT_CARD_H: f32 = 104.0;

#[derive(Clone, Copy, PartialEq)]
enum HeaderStyle {
    Plain,
    On,
    Danger,
}

struct HeaderButton {
    label: &'static str,
    tip: &'static str,
    style: HeaderStyle,
    enabled: bool,
    action: fn() -> TaskAction,
}

#[allow(clippy::too_many_arguments)]
pub fn show_task_workspace(
    ui: &mut egui::Ui,
    view: NavView,
    store: &TransferStore,
    search_query: &mut String,
    selected_id: Option<Uuid>,
    resolving_count: usize,
    clipboard_monitor: bool,
    banner_error: Option<&str>,
    tokens: &ThemeTokens,
) -> Vec<TaskAction> {
    let mut actions = Vec::new();

    let heading = match view {
        NavView::Active => "Active Transfers",
        NavView::Completed => "Completed",
        NavView::AllTransfers => "All Transfers",
        NavView::Uploads => "Uploads",
        NavView::Streams => "Media Streams",
        _ => "Transfers",
    };
    let unfinished = store.items.iter().filter(|i| i.status.is_active()).count();
    let any_running = store
        .items
        .iter()
        .any(|i| i.status == TransferStatus::Running);
    let any_paused = store
        .items
        .iter()
        .any(|i| i.status == TransferStatus::Paused);
    let any_finished = store.items.iter().any(|i| !i.status.is_active());

    // Left to right. Cancel All sits at the far right.
    let buttons = [
        HeaderButton {
            label: if clipboard_monitor {
                "Clipboard: On"
            } else {
                "Clipboard: Off"
            },
            tip: "Watch the clipboard for MEGA and MegaCrypter links",
            style: if clipboard_monitor {
                HeaderStyle::On
            } else {
                HeaderStyle::Plain
            },
            enabled: true,
            action: || TaskAction::ToggleClipboardMonitor,
        },
        HeaderButton {
            label: "Pause All",
            tip: "Pause every running transfer",
            style: HeaderStyle::Plain,
            enabled: any_running,
            action: || TaskAction::PauseAll,
        },
        HeaderButton {
            label: "Resume All",
            tip: "Resume every paused transfer",
            style: HeaderStyle::Plain,
            enabled: any_paused,
            action: || TaskAction::ResumeAll,
        },
        HeaderButton {
            label: "Clear Finished",
            tip: "Remove completed, failed and cancelled transfers from the list. Files stay on disk.",
            style: HeaderStyle::Plain,
            enabled: any_finished,
            action: || TaskAction::ClearFinished,
        },
        HeaderButton {
            label: "Upload File",
            tip: "Upload a file to your MEGA account",
            style: HeaderStyle::Plain,
            enabled: true,
            action: || TaskAction::OpenAddUpload,
        },
        HeaderButton {
            label: "Stream URL",
            tip: "Play a MEGA video or audio file in a media player without downloading it",
            style: HeaderStyle::Plain,
            enabled: true,
            action: || TaskAction::OpenStreamDialog,
        },
        HeaderButton {
            label: "Cancel All",
            tip: "Stop every unfinished transfer and remove it from the list. Asks first.",
            style: HeaderStyle::Danger,
            enabled: unfinished > 0,
            action: || TaskAction::RequestCancelAll,
        },
    ];

    // Header: Cancel All always sits at the top right. The other buttons share the
    // heading's row when they fit, and move to a wrapping row of their own when they don't
    // (for example with the details panel open), so nothing ever overlaps.
    let (cancel_all, others) = buttons.split_last().expect("header buttons");
    let heading_text = RichText::new(heading)
        .size(20.0)
        .strong()
        .color(tokens.text_primary);
    let heading_w = text_width(ui, heading, egui::FontId::proportional(20.0));
    let gap = ui.spacing().item_spacing.x;
    let buttons_w: f32 = buttons
        .iter()
        .map(|b| header_button_width(ui, b.label) + gap)
        .sum();
    let one_row = heading_w + 24.0 + buttons_w <= ui.available_width();
    ui.horizontal(|ui| {
        ui.label(heading_text);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let shown: Vec<&HeaderButton> = if one_row {
                buttons.iter().rev().collect()
            } else {
                vec![cancel_all]
            };
            for b in shown {
                if header_button(ui, b, tokens) {
                    actions.push((b.action)());
                }
            }
        });
    });
    if !one_row {
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            for b in others {
                if header_button(ui, b, tokens) {
                    actions.push((b.action)());
                }
            }
        });
    }

    ui.add_space(10.0);

    // Search filter input
    ui.horizontal(|ui| {
        let search_resp = ui.add(
            egui::TextEdit::singleline(search_query)
                .field()
                .desired_width(280.0)
                .hint_text("Filter transfers by filename or status..."),
        );
        if search_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            search_query.clear();
        }
        if !search_query.is_empty() && ui.button("Clear").clicked() {
            search_query.clear();
        }

        if resolving_count > 0 {
            ui.add_space(8.0);
            ui.spinner();
            ui.label(
                RichText::new(format!("Resolving {resolving_count} link(s)..."))
                    .size(12.5)
                    .color(tokens.text_secondary),
            );
        }
    });

    if let Some(err) = banner_error {
        ui.add_space(8.0);
        egui::Frame::NONE
            .fill(blend(tokens.surface, tokens.danger, 0.12))
            .stroke(Stroke::new(1.0_f32, tokens.danger))
            .corner_radius(CornerRadius::same(tokens.control_radius as u8))
            .inner_margin(Margin::same(10))
            .show(ui, |ui| {
                ui.label(RichText::new(err).size(13.0).color(tokens.text_primary));
            });
    }

    ui.add_space(12.0);

    let query_lower = search_query.trim().to_ascii_lowercase();
    let filtered = display_order(
        store
            .items
            .iter()
            .filter(|item| match view {
                NavView::Active => item.status.is_active(),
                NavView::Completed => item.status == TransferStatus::Completed,
                NavView::AllTransfers => true,
                NavView::Uploads => item.kind == TransferKind::Upload,
                NavView::Streams => item.kind == TransferKind::Stream,
                _ => true,
            })
            .filter(|item| {
                query_lower.is_empty()
                    || item.name.to_ascii_lowercase().contains(&query_lower)
                    || item
                        .status
                        .label()
                        .to_ascii_lowercase()
                        .contains(&query_lower)
            }),
    );

    if filtered.is_empty() {
        show_empty_state(ui, view, !query_lower.is_empty(), tokens, &mut actions);
        return actions;
    }

    let queue_ends = store.queue_ends(TransferKind::Download);
    // Every card has the same height, so only the visible ones are laid out. That keeps
    // a queue of thousands of files as fast as a short one.
    let height_id = egui::Id::new("task_card_height");
    let card_h = ui
        .ctx()
        .data(|d| d.get_temp::<f32>(height_id))
        .unwrap_or(DEFAULT_CARD_H);
    ui.spacing_mut().item_spacing.y = tokens.item_spacing;
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, card_h, filtered.len(), |ui, range| {
            for item in &filtered[range] {
                let is_selected = selected_id == Some(item.id);
                let h = show_task_card(ui, item, is_selected, queue_ends, tokens, &mut actions);
                if (h - card_h).abs() > 0.5 {
                    ui.ctx().data_mut(|d| d.insert_temp(height_id, h));
                    ui.ctx().request_repaint();
                }
            }
        });

    actions
}

/// List order: completed transfers first, like MegaBasterd, then everything else in queue
/// order. The sort is stable, so each group keeps its order.
pub fn display_order<'a>(items: impl Iterator<Item = &'a TransferItem>) -> Vec<&'a TransferItem> {
    let mut out: Vec<&TransferItem> = items.collect();
    out.sort_by_key(|i| i.status != TransferStatus::Completed);
    out
}

fn text_width(ui: &egui::Ui, text: &str, font: egui::FontId) -> f32 {
    ui.fonts(|f| {
        f.layout_no_wrap(text.to_owned(), font, Color32::WHITE)
            .size()
            .x
    })
}

fn header_button_width(ui: &egui::Ui, label: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    text_width(ui, label, font) + 2.0 * ui.spacing().button_padding.x
}

fn header_button(ui: &mut egui::Ui, b: &HeaderButton, tokens: &ThemeTokens) -> bool {
    let radius = CornerRadius::same(tokens.control_radius as u8);
    let btn = match b.style {
        HeaderStyle::Plain => egui::Button::new(b.label),
        HeaderStyle::On => egui::Button::new(RichText::new(b.label).color(tokens.accent_fg))
            .fill(tokens.accent)
            .corner_radius(radius),
        HeaderStyle::Danger => egui::Button::new(RichText::new(b.label).color(tokens.danger))
            .stroke(Stroke::new(1.0_f32, tokens.danger))
            .corner_radius(radius),
    };
    let resp = ui.add_enabled(b.enabled, btn);
    let resp = if b.enabled {
        resp.on_hover_text(b.tip)
            .on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp.on_disabled_hover_text(b.tip)
    };
    resp.clicked()
}

fn show_empty_state(
    ui: &mut egui::Ui,
    view: NavView,
    has_search_filter: bool,
    tokens: &ThemeTokens,
    actions: &mut Vec<TaskAction>,
) {
    ui.add_space(48.0);
    ui.vertical_centered(|ui| {
        let (title, subtitle, cta) = if has_search_filter {
            (
                "No matching transfers",
                "Clear the search filter to see all transfers in this view.",
                None,
            )
        } else {
            match view {
                NavView::Uploads => (
                    "No uploads queued",
                    "Choose a local file to encrypt and upload to your MEGA account.",
                    Some(("Upload File", TaskAction::OpenAddUpload)),
                ),
                NavView::Streams => (
                    "No active media streams",
                    "Paste a MEGA video or audio link to stream directly in VLC or mpv.",
                    Some(("Start MEGA Stream", TaskAction::OpenStreamDialog)),
                ),
                NavView::Completed => (
                    "No completed transfers yet",
                    "Finished downloads and uploads will appear here once complete.",
                    None,
                ),
                _ => (
                    "No transfers yet",
                    "Paste a MEGA, MegaCrypter, or DLC link to start a multi-slot download.",
                    Some(("Add MEGA Link", TaskAction::OpenAddDownload)),
                ),
            }
        };

        ui.label(
            RichText::new(title)
                .size(16.0)
                .strong()
                .color(tokens.text_primary),
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new(subtitle)
                .size(13.0)
                .color(tokens.text_secondary),
        );
        if let Some((label, action)) = cta {
            ui.add_space(14.0);
            let btn = egui::Button::new(RichText::new(label).size(13.5).color(tokens.accent_fg))
                .fill(tokens.accent)
                .corner_radius(CornerRadius::same(tokens.control_radius as u8));
            if ui.add_sized([164.0, 34.0], btn).clicked() {
                actions.push(action);
            }
        }
    });
}

/// Draws one transfer card and returns its height.
fn show_task_card(
    ui: &mut egui::Ui,
    item: &TransferItem,
    selected: bool,
    (first_queued, last_queued): (Option<Uuid>, Option<Uuid>),
    tokens: &ThemeTokens,
    actions: &mut Vec<TaskAction>,
) -> f32 {
    // The card's click area is registered before its contents, so the buttons inside sit
    // on top of it and get their own hover and clicks.
    let scope = ui.scope_builder(
        UiBuilder::new().id_salt(item.id).sense(Sense::click()),
        |ui| {
            let card_hovered = ui.response().contains_pointer();
            let fill = if selected {
                tokens.surface_selected
            } else {
                tokens.surface
            };
            let border = if selected {
                Stroke::new(1.25_f32, tokens.accent_text)
            } else if card_hovered {
                Stroke::new(1.0_f32, blend(tokens.border, tokens.text_secondary, 0.5))
            } else {
                Stroke::new(1.0_f32, tokens.border)
            };

            egui::Frame::NONE
                .fill(fill)
                .stroke(border)
                .corner_radius(CornerRadius::same(tokens.card_radius as u8))
                .inner_margin(Margin::same(tokens.row_padding as i8))
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 0.0;
                    ui.horizontal(|ui| {
                        ui.set_min_height(ROW_BTN);
                        let kind_icon = match item.kind {
                            TransferKind::Download => IconKind::Download,
                            TransferKind::Upload => IconKind::Upload,
                            TransferKind::Stream => IconKind::Stream,
                        };
                        let (icon_rect, _) =
                            ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                        paint_icon(ui.painter(), icon_rect, kind_icon, tokens.accent_text);
                        ui.add_space(4.0);

                        // Buttons and status from the right first; the name gets what is
                        // left and is cut short with "..." instead of running under them.
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 2.0;
                            card_buttons(
                                ui,
                                item,
                                fill,
                                (first_queued, last_queued),
                                tokens,
                                actions,
                            );
                            ui.add_space(8.0);
                            let status_color = match &item.status {
                                TransferStatus::Completed => tokens.success,
                                TransferStatus::Failed(_) => tokens.danger,
                                TransferStatus::Paused => tokens.warning,
                                TransferStatus::Running => tokens.accent_text,
                                _ => tokens.text_secondary,
                            };
                            ui.label(
                                RichText::new(item.status.label())
                                    .size(12.0)
                                    .strong()
                                    .color(status_color),
                            );
                            ui.add_space(10.0);
                            ui.with_layout(
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&item.name)
                                                .size(14.0)
                                                .strong()
                                                .color(tokens.text_primary),
                                        )
                                        .truncate()
                                        .selectable(false),
                                    );
                                },
                            );
                        });
                    });

                    ui.add_space(8.0);
                    progress_bar(ui, item, tokens);
                    ui.add_space(8.0);

                    ui.horizontal(|ui| {
                        let pct = item.progress() * 100.0;
                        let small =
                            |t: String| RichText::new(t).size(12.0).color(tokens.text_secondary);
                        ui.label(small(format!(
                            "{} / {} ({pct:.1}%)",
                            format_bytes(item.completed_bytes),
                            format_bytes(item.total_bytes)
                        )));
                        if item.active_slots > 0 {
                            ui.label(small(format!("{} slots", item.active_slots)));
                        }
                        if let Some(ref proxy) = item.active_proxy {
                            ui.label(small(format!("Proxy: {proxy}")));
                        }
                        ui.add_space(12.0);
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if item.status == TransferStatus::Running {
                                ui.label(
                                    RichText::new(format!(
                                        "{}  ETA {}",
                                        format_speed(item.speed_bps),
                                        format_eta(item.eta_seconds())
                                    ))
                                    .size(12.0)
                                    .color(tokens.text_primary),
                                );
                            } else if let TransferStatus::Failed(ref err) = item.status {
                                // Long errors are cut short; hovering shows the whole text.
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(err).size(12.0).color(tokens.danger),
                                    )
                                    .truncate()
                                    .selectable(false),
                                );
                            }
                        });
                    });
                });
        },
    );
    let resp = scope.response;
    if resp.clicked() {
        actions.push(TaskAction::Select(item.id));
    }
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(("task_card", item.id)), resp.rect));
    resp.rect.height()
}

fn progress_bar(ui: &mut egui::Ui, item: &TransferItem, tokens: &ThemeTokens) {
    let progress = item.progress();
    let bar_height = 6.0;
    let (bar_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), bar_height), Sense::hover());
    let pill = bar_height / 2.0;
    ui.painter().rect_filled(bar_rect, pill, tokens.bg);
    if progress > 0.0 {
        let fill_w = (bar_rect.width() * progress).max(bar_height);
        let fill_rect =
            egui::Rect::from_min_size(bar_rect.min, Vec2::new(fill_w, bar_rect.height()));
        let bar_color = match &item.status {
            TransferStatus::Completed => tokens.success,
            TransferStatus::Failed(_) => tokens.danger,
            TransferStatus::Paused => tokens.warning,
            _ => tokens.accent,
        };
        ui.painter().rect_filled(fill_rect, pill, bar_color);
    }
}

/// The card's icon buttons, added right to left: remove first, so it is always rightmost.
fn card_buttons(
    ui: &mut egui::Ui,
    item: &TransferItem,
    card_fill: Color32,
    (first_queued, last_queued): (Option<Uuid>, Option<Uuid>),
    tokens: &ThemeTokens,
    actions: &mut Vec<TaskAction>,
) {
    let id = item.id;
    let btn = |ui: &mut egui::Ui, icon: IconKind, tip: &str, enabled: bool, danger: bool| {
        row_button(ui, (id, icon), tip, enabled, danger, card_fill, tokens)
    };

    let (remove_tip, remove_action) = if item.status.is_active() {
        ("Cancel and remove from the list", TaskAction::Cancel(id))
    } else {
        (
            "Remove from the list (the file stays on disk)",
            TaskAction::Remove(id),
        )
    };
    if btn(ui, IconKind::Trash, remove_tip, true, true) {
        actions.push(remove_action);
    }

    let is_download = item.kind == TransferKind::Download;
    if is_download && item.status != TransferStatus::Queued {
        if btn(
            ui,
            IconKind::Folder,
            "Open the folder this file is saved in",
            true,
            false,
        ) {
            actions.push(TaskAction::OpenFolder(id));
        }
    }

    match &item.status {
        TransferStatus::Running | TransferStatus::Paused => {
            let (icon, tip) = if item.status == TransferStatus::Paused {
                (IconKind::Play, "Resume")
            } else {
                (IconKind::Pause, "Pause")
            };
            if btn(ui, icon, tip, true, false) {
                actions.push(TaskAction::TogglePause(id));
            }
        }
        TransferStatus::Failed(_) | TransferStatus::Cancelled if is_download => {
            if btn(
                ui,
                IconKind::Retry,
                "Retry: download this file again",
                true,
                false,
            ) {
                actions.push(TaskAction::Retry(id));
            }
        }
        TransferStatus::Queued if is_download => {
            // Queue order decides what downloads next. Greyed out at the ends of the queue.
            let not_last = last_queued != Some(id);
            let not_first = first_queued != Some(id);
            if btn(
                ui,
                IconKind::MoveBottom,
                "Move to the bottom of the queue",
                not_last,
                false,
            ) {
                actions.push(TaskAction::MoveToBottom(id));
            }
            if btn(
                ui,
                IconKind::ChevronDown,
                "Move down: download later",
                not_last,
                false,
            ) {
                actions.push(TaskAction::MoveDown(id));
            }
            if btn(
                ui,
                IconKind::ChevronUp,
                "Move up: download sooner",
                not_first,
                false,
            ) {
                actions.push(TaskAction::MoveUp(id));
            }
            if btn(
                ui,
                IconKind::MoveTop,
                "Move to the top of the queue: download next",
                not_first,
                false,
            ) {
                actions.push(TaskAction::MoveToTop(id));
            }
        }
        _ => {}
    }
}

/// Square icon button. Hovering darkens or lightens its background, brightens the icon
/// (red for remove), shows a hand cursor, and after a moment a tooltip saying what it does.
fn row_button(
    ui: &mut egui::Ui,
    key: (Uuid, IconKind),
    tooltip: &str,
    enabled: bool,
    danger: bool,
    card_fill: Color32,
    tokens: &ThemeTokens,
) -> bool {
    // Disabled buttons still take the click, so it doesn't fall through and select the card.
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(ROW_BTN), Sense::click());
    let radius = CornerRadius::same(tokens.control_radius.min(8.0) as u8);
    let hovered = enabled && resp.hovered();
    if hovered {
        let pressed = resp.is_pointer_button_down_on();
        let fill = if danger {
            blend(card_fill, tokens.danger, if pressed { 0.28 } else { 0.18 })
        } else {
            blend(
                card_fill,
                tokens.text_primary,
                if pressed { 0.18 } else { 0.10 },
            )
        };
        ui.painter().rect_filled(rect, radius, fill);
    }
    let color = if !enabled {
        tokens.text_secondary.gamma_multiply(0.35)
    } else if hovered && danger {
        tokens.danger
    } else if hovered {
        tokens.text_primary
    } else {
        tokens.text_secondary
    };
    paint_icon(
        ui.painter(),
        egui::Rect::from_center_size(rect.center(), Vec2::splat(15.0)),
        key.1,
        color,
    );
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(("row_button", key)), rect));

    let resp = resp.on_hover_text(tooltip);
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
    } else {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::AppConfig;
    use egui::epaint::{Shape, TextShape};
    use egui::{Pos2, Rect};
    use std::path::PathBuf;

    fn item(name: &str, status: TransferStatus) -> TransferItem {
        let mut i = TransferItem::new(
            TransferKind::Download,
            name.into(),
            String::new(),
            PathBuf::from(name),
            5_000_000,
            6,
        );
        i.status = status;
        i
    }

    struct Harness {
        ctx: egui::Context,
        raw: egui::RawInput,
        cfg: AppConfig,
        store: TransferStore,
    }

    impl Harness {
        fn new(width: f32, items: Vec<TransferItem>) -> Self {
            let mut cfg = AppConfig::default();
            cfg.ui.font_scale = 0.85;
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 700.0)));
            let mut store = TransferStore::default();
            store.items = items;
            Self {
                ctx: egui::Context::default(),
                raw,
                cfg,
                store,
            }
        }

        fn frame(
            &mut self,
            view: NavView,
            events: Vec<egui::Event>,
        ) -> (Vec<TaskAction>, egui::FullOutput) {
            let mut raw = self.raw.clone();
            raw.events = events;
            let mut actions = Vec::new();
            let tokens = ThemeTokens::from_customization(&self.cfg.ui);
            let out = self.ctx.run(raw, |ctx| {
                tokens.apply_to_egui(ctx, &self.cfg.ui);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let mut q = String::new();
                    actions = show_task_workspace(
                        ui,
                        view,
                        &self.store,
                        &mut q,
                        None,
                        0,
                        false,
                        None,
                        &tokens,
                    );
                });
            });
            (actions, out)
        }

        fn rect(&self, key: impl std::hash::Hash) -> Rect {
            self.ctx
                .data(|d| d.get_temp::<Rect>(egui::Id::new(key)))
                .expect("widget not drawn")
        }
    }

    fn texts(out: &egui::FullOutput) -> Vec<(String, Rect, Rect)> {
        fn walk(s: &Shape, clip: Rect, out: &mut Vec<(String, Rect, Rect)>) {
            match s {
                Shape::Vec(v) => v.iter().for_each(|s| walk(s, clip, out)),
                Shape::Text(TextShape { pos, galley, .. }) => out.push((
                    galley.text().to_string(),
                    galley.rect.translate(pos.to_vec2()),
                    clip,
                )),
                _ => {}
            }
        }
        let mut v = Vec::new();
        for c in &out.shapes {
            walk(&c.shape, c.clip_rect, &mut v);
        }
        v
    }

    #[test]
    fn completed_transfers_list_first_and_the_rest_keep_queue_order() {
        use TransferStatus::*;
        let items = [
            item("q1", Queued),
            item("done1", Completed),
            item("run", Running),
            item("done2", Completed),
            item("q2", Queued),
        ];
        let order: Vec<&str> = display_order(items.iter())
            .iter()
            .map(|i| i.name.as_str())
            .collect();
        assert_eq!(order, ["done1", "done2", "q1", "run", "q2"]);
    }

    #[test]
    fn row_buttons_get_hover_and_clicks_instead_of_the_card() {
        use TransferStatus::*;
        let items = vec![
            item("a.mp3", Queued),
            item("b.mp3", Queued),
            item("c.mp3", Queued),
        ];
        let b = items[1].id;
        let mut h = Harness::new(1000.0, items);
        for _ in 0..3 {
            h.frame(NavView::Active, vec![]);
        }

        let up = h.rect(("row_button", (b, IconKind::ChevronUp)));
        let p = up.center();
        h.frame(NavView::Active, vec![egui::Event::PointerMoved(p)]);
        let (_, out) = h.frame(NavView::Active, vec![egui::Event::PointerMoved(p)]);
        assert_eq!(
            out.platform_output.cursor_icon,
            egui::CursorIcon::PointingHand,
            "hovering a row button shows no hand cursor"
        );

        let press = |pressed| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        h.frame(NavView::Active, vec![press(true)]);
        let (actions, _) = h.frame(NavView::Active, vec![press(false)]);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, TaskAction::MoveUp(id) if *id == b)),
            "clicking Up did not move the transfer"
        );
        assert!(
            !actions.iter().any(|a| matches!(a, TaskAction::Select(_))),
            "clicking Up also selected the card"
        );

        // Clicking the card itself, away from the buttons, still selects it.
        let card = h.rect(("task_card", b));
        let p = Pos2::new(card.center().x, card.bottom() - 8.0);
        let click = |pressed| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        h.frame(NavView::Active, vec![egui::Event::PointerMoved(p)]);
        h.frame(NavView::Active, vec![click(true)]);
        let (actions, _) = h.frame(NavView::Active, vec![click(false)]);
        assert!(actions
            .iter()
            .any(|a| matches!(a, TaskAction::Select(id) if *id == b)));
    }

    #[test]
    fn first_and_last_queued_cannot_move_further() {
        use TransferStatus::*;
        let items = vec![item("a", Queued), item("b", Queued)];
        let (a, b) = (items[0].id, items[1].id);
        let mut h = Harness::new(1000.0, items);
        for _ in 0..3 {
            h.frame(NavView::Active, vec![]);
        }
        let up = h.rect(("row_button", (a, IconKind::ChevronUp)));
        let click = |pressed| egui::Event::PointerButton {
            pos: up.center(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        h.frame(
            NavView::Active,
            vec![egui::Event::PointerMoved(up.center())],
        );
        h.frame(NavView::Active, vec![click(true)]);
        let (actions, _) = h.frame(NavView::Active, vec![click(false)]);
        assert!(
            actions.is_empty(),
            "the first item's Up button should do nothing"
        );
        // The last one can't move down.
        let down = h.rect(("row_button", (b, IconKind::ChevronDown)));
        let click = |pressed| egui::Event::PointerButton {
            pos: down.center(),
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        h.frame(
            NavView::Active,
            vec![egui::Event::PointerMoved(down.center())],
        );
        h.frame(NavView::Active, vec![click(true)]);
        let (actions, _) = h.frame(NavView::Active, vec![click(false)]);
        assert!(
            actions.is_empty(),
            "the last item's Down button should do nothing"
        );
    }

    #[test]
    fn names_header_and_buttons_never_overlap_in_a_narrow_list() {
        use TransferStatus::*;
        let long = "01 - Young Thug - Come Out (feat. Gunna) [Extended Unreleased Version].mp3";
        let mut failed = item("failed.mp3", Failed("Connect error: error sending request for url (https://g.api.mega.co.nz/): client error (Connect): tcp connect error: No route to host (os error 113)".into()));
        failed.completed_bytes = 0;
        let items = vec![item(long, Queued), failed];
        let id = items[0].id;
        for width in [560.0, 700.0, 1000.0] {
            let mut h = Harness::new(width, items.clone());
            let mut out = None;
            for _ in 0..3 {
                out = Some(h.frame(NavView::AllTransfers, vec![]).1);
            }
            let t = texts(&out.unwrap());
            let find = |pred: &dyn Fn(&str) -> bool| {
                t.iter()
                    .find(|(s, _, _)| pred(s))
                    .map(|(_, r, c)| r.intersect(*c))
                    .unwrap_or_else(|| panic!("text not drawn at width {width}"))
            };

            // Heading against every header button.
            let heading = find(&|s| s == "All Transfers");
            for label in [
                "Clipboard: Off",
                "Pause All",
                "Resume All",
                "Clear Finished",
                "Upload File",
                "Stream URL",
                "Cancel All",
            ] {
                let r = find(&|s| s == label);
                assert!(
                    !heading.intersects(r),
                    "{label} overlaps the heading at width {width}"
                );
                assert!(r.right() <= width, "{label} is cut off at width {width}");
            }

            // Name, status and buttons on the card's top row.
            let name = find(&|s| s.starts_with("01 - Young Thug"));
            let status = find(&|s| s == "Queued");
            let first_button = h.rect(("row_button", (id, IconKind::MoveTop)));
            assert!(
                name.right() <= status.left(),
                "name runs into the status at width {width}"
            );
            assert!(
                status.right() <= first_button.left(),
                "status runs into the buttons at width {width}"
            );

            // Failure text stays right of the size text.
            let size = find(&|s| s.starts_with("0 B / 4.8 MB"));
            let err = t
                .iter()
                .filter(|(s, _, _)| s.starts_with("Connect error"))
                .map(|(_, r, c)| r.intersect(*c))
                .next()
                .expect("error text not drawn");
            assert!(
                err.left() >= size.right(),
                "error overlaps the size at width {width}"
            );
        }
    }
}
