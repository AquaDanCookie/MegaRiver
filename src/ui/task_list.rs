use crate::services::quota::now;
use crate::transfer::{
    format_bytes, format_eta, format_speed, TransferItem, TransferKind, TransferStatus,
    TransferStore,
};
use crate::ui::fonts;
use crate::ui::icons::{paint_icon, IconKind};
use crate::ui::sidebar::NavView;
use crate::ui::theme::{blend, ThemeTokens};
use crate::ui::widgets::{clock, count, danger_button, primary_button, remaining, tag};
use crate::ui::FieldExt;
use egui::{Color32, CornerRadius, Margin, RichText, Sense, Stroke, UiBuilder, Vec2};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub enum TaskAction {
    OpenAddDownload,
    OpenAddUpload,
    TogglePause(Uuid),
    /// Start a held transfer, or let a waiting one try now.
    Start(Uuid),
    Hold(Uuid),
    StartAllHeld,
    /// Lift the wait for MEGA's quota and try again.
    RetryQuota,
    Reconnect(Uuid),
    ReconnectAll,
    Retry(Uuid),
    MoveUp(Uuid),
    MoveDown(Uuid),
    MoveToTop(Uuid),
    MoveToBottom(Uuid),
    MoveBefore(Uuid, Uuid),
    /// Stop the transfer and take it off the list.
    Cancel(Uuid),
    Remove(Uuid),
    OpenFolder(Uuid),
    CopyLink(Uuid),
    CopyAllLinks,
    CopyVideoDetails(Uuid),
    ShowInAccount(Uuid),
    DeleteFromMega(Uuid),
    Select(Uuid),
    PauseAll,
    ResumeAll,
    ClearFinished,
    ToggleClipboardMonitor,
    /// Ask for confirmation, then cancel and remove every unfinished transfer.
    RequestCancelAll,
}

/// Square icon buttons on each transfer card.
const ROW_BTN: f32 = 28.0;
/// Card height used until the first card has been measured.
const DEFAULT_CARD_H: f32 = 94.0;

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
    action: TaskAction,
}

/// What the page shows besides the list itself.
#[derive(Default)]
pub struct WorkspaceStatus {
    pub clipboard_monitor: bool,
    /// When MEGA's quota for direct downloads is expected back.
    pub quota_until: Option<i64>,
}

pub fn show_task_workspace(
    ui: &mut egui::Ui,
    view: NavView,
    store: &TransferStore,
    search_query: &mut String,
    selected_id: Option<Uuid>,
    status: &WorkspaceStatus,
    tokens: &ThemeTokens,
) -> Vec<TaskAction> {
    let mut actions = Vec::new();

    let heading = match view {
        NavView::Active => "Active Transfers",
        NavView::Completed => "Completed",
        NavView::Uploads => "Uploads",
        _ => "All Transfers",
    };
    let any = |f: fn(&TransferItem) -> bool| store.items.iter().any(f);
    let running = |i: &TransferItem| i.status == TransferStatus::Running;

    // Left to right. Cancel All sits at the far right.
    let clipboard = status.clipboard_monitor;
    let buttons = [
        HeaderButton {
            label: if clipboard {
                "Clipboard: On"
            } else {
                "Clipboard: Off"
            },
            tip: "Watch the clipboard for MEGA and MegaCrypter links",
            style: if clipboard {
                HeaderStyle::On
            } else {
                HeaderStyle::Plain
            },
            enabled: true,
            action: TaskAction::ToggleClipboardMonitor,
        },
        HeaderButton {
            label: "Pause All",
            tip: "Pause every running transfer",
            style: HeaderStyle::Plain,
            enabled: any(running),
            action: TaskAction::PauseAll,
        },
        HeaderButton {
            label: "Resume All",
            tip: "Resume every paused transfer",
            style: HeaderStyle::Plain,
            enabled: any(|i| i.status == TransferStatus::Paused),
            action: TaskAction::ResumeAll,
        },
        HeaderButton {
            label: "Reconnect",
            tip: "Give every running transfer new connections. Finished blocks are kept.",
            style: HeaderStyle::Plain,
            enabled: any(running),
            action: TaskAction::ReconnectAll,
        },
        HeaderButton {
            label: "Copy Links",
            tip: "Copy the links of every transfer in the list, without duplicates",
            style: HeaderStyle::Plain,
            enabled: any(|i| copyable_link(i).is_some()),
            action: TaskAction::CopyAllLinks,
        },
        HeaderButton {
            label: "Clear Finished",
            tip: "Take completed, failed and cancelled transfers off the list. Files and history stay.",
            style: HeaderStyle::Plain,
            enabled: any(|i| !i.status.is_active()),
            action: TaskAction::ClearFinished,
        },
        HeaderButton {
            label: "New Upload",
            tip: "Upload files, folders or public links to a MEGA account (Ctrl+U)",
            style: HeaderStyle::Plain,
            enabled: true,
            action: TaskAction::OpenAddUpload,
        },
        HeaderButton {
            label: "Cancel All",
            tip: "Stop every unfinished transfer and remove it from the list. Asks first.",
            style: HeaderStyle::Danger,
            enabled: any(|i| i.status.is_active()),
            action: TaskAction::RequestCancelAll,
        },
    ];

    // Header: Cancel All always sits at the top right. The other buttons share the
    // heading's row when they fit, and move to a wrapping row of their own when they don't
    // (for example with the details panel open), so nothing ever overlaps.
    let (cancel_all, others) = buttons.split_last().expect("header buttons");
    let heading_text = RichText::new(heading)
        .font(fonts::medium(ui.ctx(), tokens.px(22.0)))
        .color(tokens.text_primary);
    let heading_w = text_width(ui, heading, fonts::medium(ui.ctx(), tokens.px(22.0)));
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
                    actions.push(b.action.clone());
                }
            }
        });
    });
    if !one_row {
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            for b in others {
                if header_button(ui, b, tokens) {
                    actions.push(b.action.clone());
                }
            }
        });
    }

    ui.add_space(10.0);

    ui.horizontal(|ui| {
        let search_resp = ui.add(
            egui::TextEdit::singleline(search_query)
                .field()
                .desired_width(tokens.scaled(290.0))
                .hint_text("Filter transfers by filename or status..."),
        );
        if search_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            search_query.clear();
        }
        if !search_query.is_empty() && ui.button("Clear").clicked() {
            search_query.clear();
        }
    });

    if let Some(until) = status.quota_until {
        let text = format!(
            "MEGA's free transfer quota is used up. Downloads try again at {} (in {}).",
            clock(until),
            remaining(until)
        );
        if banner(ui, tokens, tokens.warning, &text, Some("Retry Now")) {
            actions.push(TaskAction::RetryQuota);
        }
    }
    let held = store
        .items
        .iter()
        .filter(|i| i.held && i.status == TransferStatus::Queued)
        .count();
    if held > 0 {
        let verb = if held == 1 { "is" } else { "are" };
        let text = format!(
            "{} {verb} on hold until you start {}.",
            count(held, "transfer"),
            if held == 1 { "it" } else { "them" }
        );
        if banner(ui, tokens, tokens.text_secondary, &text, Some("Start All")) {
            actions.push(TaskAction::StartAllHeld);
        }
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
                NavView::Uploads => item.kind == TransferKind::Upload,
                _ => true,
            })
            .filter(|item| {
                query_lower.is_empty()
                    || item.name.to_ascii_lowercase().contains(&query_lower)
                    || status_label(item)
                        .to_ascii_lowercase()
                        .contains(&query_lower)
            }),
    );

    if filtered.is_empty() {
        show_empty_state(ui, view, !query_lower.is_empty(), tokens, &mut actions);
        return actions;
    }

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
                let ends = store.queue_ends(item.kind);
                let h = show_task_card(ui, item, is_selected, ends, tokens, &mut actions);
                if (h - card_h).abs() > 0.5 {
                    ui.ctx().data_mut(|d| d.insert_temp(height_id, h));
                    ui.ctx().request_repaint();
                }
            }
        });

    actions
}

/// The link worth copying for a transfer: an upload's public link or a download's original.
pub fn copyable_link(item: &TransferItem) -> Option<String> {
    let link = match item.kind {
        TransferKind::Upload => item.public_link.clone()?,
        TransferKind::Download => {
            let link = &item.file.as_ref()?.source_link;
            if link.is_empty() {
                return None;
            }
            link.clone()
        }
    };
    let prefix = crate::services::history::label_prefix(&item.labels);
    Some(format!("{prefix}{link}"))
}

/// Status text on a card. Queued transfers say why they aren't starting.
pub fn status_label(item: &TransferItem) -> &'static str {
    match &item.status {
        TransferStatus::Queued if item.held => "On hold",
        TransferStatus::Queued if is_waiting(item) => "Waiting",
        s => s.label(),
    }
}

fn is_waiting(item: &TransferItem) -> bool {
    item.wait.as_ref().is_some_and(|w| w.until > now())
}

/// Message across the page with an optional button. Returns true when it is clicked.
pub fn banner(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    color: Color32,
    text: &str,
    button: Option<&str>,
) -> bool {
    ui.add_space(8.0);
    let mut clicked = false;
    egui::Frame::NONE
        .fill(blend(tokens.surface, color, 0.16))
        .corner_radius(CornerRadius::same(tokens.control_radius as u8))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            let font = egui::TextStyle::Button.resolve(ui.style());
            let gap = ui.spacing().item_spacing.x;
            let button_w = button.map_or(0.0, |label| {
                text_width(ui, label, font) + 2.0 * ui.spacing().button_padding.x + gap + 2.0
            });
            let text_w = (ui.available_width() - button_w).max(80.0);
            let galley = ui.fonts(|f| {
                let font = egui::FontId::proportional(tokens.px(14.0));
                f.layout(text.to_owned(), font, tokens.text_primary, text_w)
            });
            ui.horizontal(|ui| {
                let down = egui::Layout::top_down(egui::Align::Min);
                let size = egui::vec2(text_w, galley.size().y);
                ui.allocate_ui_with_layout(size, down, |ui| {
                    ui.set_width(text_w);
                    ui.label(galley);
                });
                if let Some(label) = button {
                    clicked = ui.button(label).clicked();
                }
            });
        });
    clicked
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
    let resp = match b.style {
        HeaderStyle::Plain => ui.add_enabled(b.enabled, egui::Button::new(b.label)),
        HeaderStyle::On => ui.add_enabled(b.enabled, primary_button(tokens, b.label)),
        HeaderStyle::Danger => ui.add_enabled(b.enabled, danger_button(tokens, b.label)),
    };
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
                "Clear the filter to see everything in this view.",
                None,
            )
        } else {
            match view {
                NavView::Uploads => (
                    "No uploads queued",
                    "Pick files or folders in New Upload and choose an account for them.",
                    Some(("New Upload", TaskAction::OpenAddUpload)),
                ),
                NavView::Completed => (
                    "No completed transfers",
                    "Finished downloads and uploads show up here. Older ones are in History.",
                    None,
                ),
                NavView::Active => (
                    "Nothing in progress",
                    "Paste MEGA or MegaCrypter links, or open a DLC file.",
                    Some(("Add MEGA Link", TaskAction::OpenAddDownload)),
                ),
                _ => (
                    "No transfers yet",
                    "Paste MEGA or MegaCrypter links, or open a DLC file.",
                    Some(("Add MEGA Link", TaskAction::OpenAddDownload)),
                ),
            }
        };

        ui.label(
            RichText::new(title)
                .font(fonts::medium(ui.ctx(), tokens.px(17.5)))
                .color(tokens.text_primary),
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new(subtitle)
                .size(tokens.px(14.0))
                .color(tokens.text_secondary),
        );
        if let Some((label, action)) = cta {
            ui.add_space(14.0);
            if ui
                .add_sized([164.0, 34.0], primary_button(tokens, label))
                .clicked()
            {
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
    let queued = item.status == TransferStatus::Queued;
    // Queued cards can be dragged to a new place in the queue.
    let sense = if queued {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    // The card's click area is registered before its contents, so the buttons inside sit
    // on top of it and get their own hover and clicks.
    let scope = ui.scope_builder(UiBuilder::new().id_salt(item.id).sense(sense), |ui| {
        let card_hovered = ui.response().contains_pointer();
        let fill = match (selected, card_hovered) {
            (true, true) => tokens.selected_hover(),
            (true, false) => tokens.surface_selected,
            (false, true) => tokens.surface_hover,
            (false, false) => tokens.surface,
        };

        egui::Frame::NONE
            .fill(fill)
            .corner_radius(CornerRadius::same(tokens.card_radius as u8))
            .inner_margin(Margin::same(tokens.row_padding as i8))
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.horizontal(|ui| {
                    ui.set_min_height(ROW_BTN);
                    let kind_icon = match item.kind {
                        TransferKind::Download => IconKind::Download,
                        TransferKind::Upload => IconKind::Upload,
                    };
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                    paint_icon(ui.painter(), icon_rect, kind_icon, tokens.accent_text);
                    ui.add_space(4.0);

                    // Buttons and status from the right first; the name gets what is
                    // left and is cut short with "..." instead of running under them.
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 2.0;
                        card_buttons(ui, item, fill, (first_queued, last_queued), tokens, actions);
                        ui.add_space(8.0);
                        let status_color = match &item.status {
                            TransferStatus::Completed => tokens.success,
                            TransferStatus::Failed(_) => tokens.danger,
                            TransferStatus::Paused => tokens.warning,
                            TransferStatus::Running => tokens.accent_text,
                            TransferStatus::Queued if is_waiting(item) => tokens.warning,
                            _ => tokens.text_secondary,
                        };
                        ui.label(
                            RichText::new(status_label(item))
                                .font(fonts::medium(ui.ctx(), tokens.px(13.0)))
                                .color(status_color),
                        );
                        ui.add_space(10.0);
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            for label in &item.labels {
                                tag(ui, tokens, label);
                                ui.add_space(4.0);
                            }
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&item.name)
                                        .font(fonts::medium(ui.ctx(), tokens.px(15.0)))
                                        .color(tokens.text_primary),
                                )
                                .truncate()
                                .selectable(false),
                            );
                        });
                    });
                });

                ui.add_space(8.0);
                progress_bar(ui, item, tokens);
                ui.add_space(8.0);
                card_details(ui, item, tokens);
            });
    });
    let resp = scope.response;
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            true,
            selected,
            &item.name,
        )
    });
    if resp.clicked() {
        actions.push(TaskAction::Select(item.id));
    }
    if queued {
        if resp.dragged() {
            resp.dnd_set_drag_payload(item.id);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        if resp
            .dnd_hover_payload::<Uuid>()
            .is_some_and(|p| *p != item.id)
        {
            ui.painter().hline(
                resp.rect.x_range(),
                resp.rect.top() - tokens.item_spacing / 2.0,
                Stroke::new(2.0_f32, tokens.accent_text),
            );
        }
        if let Some(dropped) = resp.dnd_release_payload::<Uuid>() {
            if *dropped != item.id {
                actions.push(TaskAction::MoveBefore(*dropped, item.id));
            }
        }
    }
    resp.context_menu(|ui| {
        for (label, action, danger) in menu_actions(item) {
            let text = RichText::new(label);
            let text = if danger {
                text.color(tokens.danger_on_control())
            } else {
                text
            };
            if ui.button(text).clicked() {
                actions.push(action);
                ui.close_menu();
            }
        }
    });
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(("task_card", item.id)), resp.rect));
    resp.rect.height()
}

/// Bottom line of a card: size and connections on the left, speed or reason on the right.
fn card_details(ui: &mut egui::Ui, item: &TransferItem, tokens: &ThemeTokens) {
    let small = |text: String, color| {
        let text = RichText::new(text).size(tokens.px(13.0)).color(color);
        egui::Label::new(text).truncate().selectable(false)
    };
    let size = format!(
        "{} / {} ({:.1}%)",
        format_bytes(item.completed_bytes),
        format_bytes(item.total_bytes),
        item.progress() * 100.0
    );
    let mut more = Vec::new();
    if item.status == TransferStatus::Running {
        if item.active_slots > 0 {
            more.push(count(item.active_slots, "connection"));
        }
        if let Some(proxy) = &item.active_proxy {
            more.push(format!("Proxy: {proxy}"));
        }
    }
    if let Some(u) = &item.upload {
        more.push(format!("To {}", u.account));
    }
    let more = |ui: &mut egui::Ui| {
        for text in more {
            ui.add(small(text, tokens.text_secondary));
        }
    };
    let right = egui::Layout::right_to_left(egui::Align::Center);
    ui.spacing_mut().interact_size.y = 0.0;
    ui.horizontal(|ui| {
        ui.add(small(size, tokens.text_secondary));
        if item.status == TransferStatus::Running {
            // The speed always fits; the rest is cut short when there is no room.
            let speed = format!(
                "{}  ETA {}",
                format_speed(item.speed_bps),
                format_eta(item.eta_seconds())
            );
            ui.with_layout(right, |ui| {
                ui.add(small(speed, tokens.text_primary));
                ui.add_space(12.0);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), more);
            });
            return;
        }
        more(ui);
        let (text, color) = match (&item.status, &item.wait) {
            (TransferStatus::Failed(err), _) => (err.clone(), tokens.danger),
            (TransferStatus::Queued, Some(w)) if w.until > now() => (
                format!("{}. Next try in {}", w.reason, remaining(w.until)),
                tokens.text_secondary,
            ),
            _ => return,
        };
        ui.add_space(12.0);
        // Long reasons are cut short; hovering shows the whole text.
        ui.with_layout(right, |ui| ui.add(small(text, color)));
    });
}

/// Every action that applies to a transfer. The context menu and the details panel both
/// use this, so nothing is reachable by mouse only.
pub fn menu_actions(item: &TransferItem) -> Vec<(&'static str, TaskAction, bool)> {
    let id = item.id;
    let mut out = Vec::new();
    let mut add = |label, action, danger| out.push((label, action, danger));
    let download = item.kind == TransferKind::Download;
    match &item.status {
        TransferStatus::Queued if item.held => add("Start", TaskAction::Start(id), false),
        TransferStatus::Queued => {
            if item.wait.is_some() {
                add("Try now", TaskAction::Start(id), false);
            }
            add("Hold", TaskAction::Hold(id), false);
        }
        TransferStatus::Running => {
            add("Pause", TaskAction::TogglePause(id), false);
            add("Reconnect", TaskAction::Reconnect(id), false);
        }
        TransferStatus::Paused => add("Resume", TaskAction::TogglePause(id), false),
        TransferStatus::Failed(_) | TransferStatus::Cancelled => {
            add("Retry", TaskAction::Retry(id), false)
        }
        TransferStatus::Completed => {}
    }
    if copyable_link(item).is_some() {
        let label = if download {
            "Copy original link"
        } else {
            "Copy public link"
        };
        add(label, TaskAction::CopyLink(id), false);
    }
    if item.report.is_some() {
        add(
            "Copy video details",
            TaskAction::CopyVideoDetails(id),
            false,
        );
    }
    let account = item.upload.as_ref().map(|u| &u.account);
    if account.is_some() {
        add("Show in Accounts", TaskAction::ShowInAccount(id), false);
    }
    if download || !item.target_path.as_os_str().is_empty() {
        add("Open folder", TaskAction::OpenFolder(id), false);
    }
    if item.remote.is_some() && item.status == TransferStatus::Completed {
        add("Delete from MEGA", TaskAction::DeleteFromMega(id), true);
    }
    if item.status.is_active() {
        add("Cancel", TaskAction::Cancel(id), true);
    } else {
        add("Remove from the list", TaskAction::Remove(id), false);
    }
    out
}

fn progress_bar(ui: &mut egui::Ui, item: &TransferItem, tokens: &ThemeTokens) {
    let progress = item.progress();
    let bar_height = 6.0;
    let (bar_rect, _) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), bar_height), Sense::hover());
    let pill = bar_height / 2.0;
    ui.painter().rect_filled(bar_rect, pill, tokens.field);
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
    let mut btn = |icon: IconKind, tip: &str, enabled: bool, action: TaskAction| {
        let danger = icon == IconKind::Trash;
        if row_button(ui, (id, icon), tip, enabled, danger, card_fill, tokens) {
            actions.push(action);
        }
    };

    if item.status.is_active() {
        btn(
            IconKind::Trash,
            "Cancel and take off the list. It stays in History.",
            true,
            TaskAction::Cancel(id),
        );
    } else {
        btn(
            IconKind::Trash,
            "Remove from the list (the file stays on disk)",
            true,
            TaskAction::Remove(id),
        );
    }

    let is_download = item.kind == TransferKind::Download;
    if is_download && item.status != TransferStatus::Queued {
        btn(
            IconKind::Folder,
            "Open the folder this file is saved in",
            true,
            TaskAction::OpenFolder(id),
        );
    }

    match &item.status {
        TransferStatus::Running => {
            btn(IconKind::Pause, "Pause", true, TaskAction::TogglePause(id));
            btn(
                IconKind::Reconnect,
                "Reconnect: drop the connections and continue from the last finished block",
                true,
                TaskAction::Reconnect(id),
            );
        }
        TransferStatus::Paused => {
            btn(IconKind::Play, "Resume", true, TaskAction::TogglePause(id));
        }
        TransferStatus::Failed(_) | TransferStatus::Cancelled => {
            btn(
                IconKind::Retry,
                "Retry: continue with the blocks already finished",
                true,
                TaskAction::Retry(id),
            );
        }
        TransferStatus::Queued => {
            // Queue order decides what runs next. Greyed out at the ends of the queue.
            let not_last = last_queued != Some(id);
            let not_first = first_queued != Some(id);
            btn(
                IconKind::MoveBottom,
                "Move to the bottom of the queue",
                not_last,
                TaskAction::MoveToBottom(id),
            );
            btn(
                IconKind::ChevronDown,
                "Move down: start later",
                not_last,
                TaskAction::MoveDown(id),
            );
            btn(
                IconKind::ChevronUp,
                "Move up: start sooner",
                not_first,
                TaskAction::MoveUp(id),
            );
            btn(
                IconKind::MoveTop,
                "Move to the top of the queue: start next",
                not_first,
                TaskAction::MoveToTop(id),
            );
            if item.held {
                btn(IconKind::Play, "Start", true, TaskAction::Start(id));
            }
        }
        TransferStatus::Completed => {}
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
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, tooltip));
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
        egui::Rect::from_center_size(rect.center(), Vec2::splat(19.0)),
        key.1,
        color,
    );
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(("row_button", key)), rect));

    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(1.5_f32, tokens.accent_text),
            egui::StrokeKind::Inside,
        );
    }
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
            cfg.ui.text_scale = 0.85;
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
                        &WorkspaceStatus::default(),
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
    fn a_banner_is_only_as_tall_as_its_text() {
        let tokens = ThemeTokens::from_customization(&Default::default());
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(700.0, 700.0),
            )),
            ..Default::default()
        };
        let long = "A long message that wraps. ".repeat(8);
        for (text, max) in [("Short", 60.0), (long.as_str(), 100.0)] {
            let mut height = 0.0;
            let _ = ctx.run(raw.clone(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let top = ui.cursor().top();
                    banner(ui, &tokens, tokens.warning, text, Some("Unlock"));
                    height = ui.cursor().top() - top;
                    assert!(ui.min_rect().right() <= 700.0);
                });
            });
            assert!(height > 20.0 && height < max, "{height}");
        }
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
    fn dragging_a_queued_card_moves_it_and_the_menu_matches_the_state() {
        use TransferStatus::*;
        let items = vec![item("a", Queued), item("b", Queued), item("c", Queued)];
        let (a, c) = (items[0].id, items[2].id);
        let mut h = Harness::new(1000.0, items);
        for _ in 0..3 {
            h.frame(NavView::Active, vec![]);
        }
        let grab = |h: &Harness, id| {
            let r = h.rect(("task_card", id));
            Pos2::new(r.center().x, r.bottom() - 8.0)
        };
        let (from, to) = (grab(&h, c), grab(&h, a));
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        h.frame(NavView::Active, vec![egui::Event::PointerMoved(from)]);
        h.frame(NavView::Active, vec![button(from, true)]);
        h.frame(NavView::Active, vec![egui::Event::PointerMoved(to)]);
        h.frame(NavView::Active, vec![egui::Event::PointerMoved(to)]);
        let (actions, _) = h.frame(NavView::Active, vec![button(to, false)]);
        assert_eq!(actions, [TaskAction::MoveBefore(c, a)]);

        let labels = |i: &TransferItem| -> Vec<&str> {
            menu_actions(i).iter().map(|(l, _, _)| *l).collect()
        };
        let mut it = item("x", Queued);
        assert_eq!(labels(&it), ["Hold", "Open folder", "Cancel"]);
        it.held = true;
        assert_eq!((labels(&it)[0], status_label(&it)), ("Start", "On hold"));
        it.status = Failed("x".into());
        assert!(labels(&it).contains(&"Retry"));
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
                "Reconnect",
                "Copy Links",
                "Clear Finished",
                "New Upload",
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
