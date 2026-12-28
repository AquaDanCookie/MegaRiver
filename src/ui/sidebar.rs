use crate::config::{AppConfig, ThemeMode};
use crate::transfer::{format_speed, TransferStore};
use crate::ui::icons::{icon_widget, paint_icon, IconKind};
use crate::ui::speed_graph::show_speed_sparkline;
use crate::ui::theme::ThemeTokens;
use egui::{CornerRadius, Margin, RichText, Sense, Stroke, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavView {
    Active,
    Completed,
    AllTransfers,
    Uploads,
    History,
    Streaming,
    Accounts,
    SmartProxy,
    Tools,
    Settings,
}

/// Counts that live outside the transfer list.
#[derive(Default, Clone)]
pub struct SidebarBadges {
    pub proxies: usize,
    pub accounts: usize,
    pub streams: usize,
    /// Version of a newer release, once one was found.
    pub update: Option<String>,
    /// Parts of the app using the general proxy.
    pub proxied: Vec<&'static str>,
}

pub struct SidebarOutput {
    pub open_add_download: bool,
    pub theme_toggled: bool,
    pub open_updates: bool,
}

pub fn show_sidebar(
    parent: &mut egui::Ui,
    current_view: &mut NavView,
    cfg: &mut AppConfig,
    store: &TransferStore,
    badges: SidebarBadges,
    tokens: &ThemeTokens,
) -> SidebarOutput {
    let ctx = parent.ctx().clone();
    let mut out = SidebarOutput {
        open_add_download: false,
        theme_toggled: false,
        open_updates: false,
    };

    let width = tokens.scaled(228.0);
    let (active_cnt, completed_cnt, all_cnt, uploads_cnt) = store.counts();

    egui::SidePanel::left("megariver_sidebar")
        .show_separator_line(false)
        .resizable(false)
        .exact_width(width)
        .frame(
            egui::Frame::NONE
                .fill(tokens.sidebar_bg)
                .corner_radius(crate::ui::window_frame::outer_corners(
                    &ctx, tokens, false, false, true, false,
                ))
                .inner_margin(Margin::same(14)),
        )
        .show_inside(parent, |ui| {
            // Footer first, as its own bottom panel: the nav list above then gets only the
            // remaining height and scrolls when the window is short, instead of pushing the
            // footer (and the panel's rounded corner) past the bottom of the window.
            egui::TopBottomPanel::bottom("megariver_sidebar_footer")
                .frame(egui::Frame::NONE)
                .show_separator_line(false)
                .resizable(false)
                .show_inside(ui, |ui| {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        // In line with the icons and counts of the page list.
                        ui.add_space(10.0);
                        icon_widget(ui, 16.0, IconKind::Download, tokens.text_secondary);
                        ui.label(
                            RichText::new(format_speed(store.total_download_bps))
                                .size(tokens.px(13.0))
                                .color(tokens.text_primary),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(10.0);
                            ui.label(
                                RichText::new(format_speed(store.total_upload_bps))
                                    .size(tokens.px(13.0))
                                    .color(tokens.text_secondary),
                            );
                            icon_widget(ui, 16.0, IconKind::Upload, tokens.text_secondary);
                        });
                    });
                    if !badges.proxied.is_empty() {
                        ui.label(
                            RichText::new("General proxy on")
                                .size(tokens.px(13.0))
                                .color(tokens.warning),
                        )
                        .on_hover_text(format!("Used for: {}", badges.proxied.join(", ")));
                    }
                    if let Some(version) = &badges.update {
                        let text = format!("MegaRiver {version} is available");
                        if ui.link(RichText::new(text).size(tokens.px(13.0))).clicked() {
                            out.open_updates = true;
                        }
                    }
                    // A short window needs the room for the page list.
                    if cfg.ui.show_speed_graph && ctx.screen_rect().height() >= 620.0 {
                        ui.add_space(6.0);
                        show_speed_sparkline(ui, &store.speed_history_bps, tokens);
                    }
                    ui.add_space(8.0);
                    let dark = cfg.ui.theme_mode == ThemeMode::Dark;
                    let (icon, label, tip) = if dark {
                        (IconKind::Sun, "Dark theme", "Switch to light theme")
                    } else {
                        (IconKind::Moon, "Light theme", "Switch to dark theme")
                    };
                    let resp = row(ui, icon, label, None, false, tokens);
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tip)
                    });
                    if resp.on_hover_text(tip).clicked() {
                        cfg.ui.theme_mode = if dark {
                            ThemeMode::Light
                        } else {
                            ThemeMode::Dark
                        };
                        out.theme_toggled = true;
                    }
                });

            egui::ScrollArea::vertical()
                .id_salt("megariver_sidebar_nav")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    // Primary action button (one deliberate accent focal point)
                    let add_btn_size = Vec2::new(ui.available_width(), tokens.scaled(36.0));
                    let (btn_rect, btn_resp) = ui.allocate_exact_size(add_btn_size, Sense::click());
                    btn_resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Add MEGA Link")
                    });
                    let fill = if btn_resp.hovered() {
                        crate::ui::theme::shifted(tokens.accent, tokens.accent_fg, 0.16)
                    } else {
                        tokens.accent
                    };
                    ui.painter().rect_filled(
                        btn_rect,
                        CornerRadius::same(tokens.control_radius as u8),
                        fill,
                    );
                    if btn_resp.has_focus() {
                        ui.painter().rect_stroke(
                            btn_rect.expand(2.0),
                            CornerRadius::same((tokens.control_radius + 2.0) as u8),
                            Stroke::new(1.5_f32, tokens.text_primary),
                            egui::StrokeKind::Outside,
                        );
                    }
                    let icon_rect = egui::Rect::from_center_size(
                        egui::pos2(btn_rect.left() + 18.0, btn_rect.center().y),
                        Vec2::splat(20.0),
                    );
                    paint_icon(ui.painter(), icon_rect, IconKind::Plus, tokens.accent_fg);
                    ui.painter().text(
                        egui::pos2(btn_rect.left() + 36.0, btn_rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        "Add MEGA Link",
                        egui::FontId::proportional(tokens.px(14.5)),
                        tokens.accent_fg,
                    );
                    if btn_resp
                        .on_hover_text("Add MEGA file or folder link (Ctrl+N)")
                        .clicked()
                    {
                        out.open_add_download = true;
                    }

                    ui.add_space(16.0);
                    ui.spacing_mut().item_spacing.y = 2.0;

                    // Task navigation items
                    nav_item(
                        ui,
                        current_view,
                        NavView::Active,
                        IconKind::Download,
                        "Active",
                        if active_cnt > 0 {
                            Some(active_cnt)
                        } else {
                            None
                        },
                        tokens,
                    );
                    nav_item(
                        ui,
                        current_view,
                        NavView::Completed,
                        IconKind::CheckCircle,
                        "Completed",
                        if completed_cnt > 0 {
                            Some(completed_cnt)
                        } else {
                            None
                        },
                        tokens,
                    );
                    nav_item(
                        ui,
                        current_view,
                        NavView::AllTransfers,
                        IconKind::ListAll,
                        "All Transfers",
                        if all_cnt > 0 { Some(all_cnt) } else { None },
                        tokens,
                    );
                    nav_item(
                        ui,
                        current_view,
                        NavView::Uploads,
                        IconKind::Upload,
                        "Uploads",
                        if uploads_cnt > 0 {
                            Some(uploads_cnt)
                        } else {
                            None
                        },
                        tokens,
                    );
                    let mut item = |ui: &mut egui::Ui, view, icon, label, n: usize| {
                        let badge = (n > 0).then_some(n);
                        nav_item(ui, current_view, view, icon, label, badge, tokens);
                    };
                    item(ui, NavView::History, IconKind::History, "History", 0);

                    ui.add_space(16.0);

                    let b = &badges;
                    item(
                        ui,
                        NavView::Accounts,
                        IconKind::Accounts,
                        "Accounts",
                        b.accounts,
                    );
                    item(
                        ui,
                        NavView::Streaming,
                        IconKind::Stream,
                        "Streaming",
                        b.streams,
                    );
                    let proxies = if cfg.smart_proxy.enabled {
                        b.proxies
                    } else {
                        0
                    };
                    item(
                        ui,
                        NavView::SmartProxy,
                        IconKind::SmartProxy,
                        "SmartProxy",
                        proxies,
                    );
                    nav_item(
                        ui,
                        current_view,
                        NavView::Tools,
                        IconKind::Tools,
                        "Tools",
                        None,
                        tokens,
                    );
                    nav_item(
                        ui,
                        current_view,
                        NavView::Settings,
                        IconKind::Settings,
                        "Settings",
                        None,
                        tokens,
                    );
                });
        });

    out
}

#[allow(clippy::too_many_arguments)]
fn nav_item(
    ui: &mut egui::Ui,
    current: &mut NavView,
    target: NavView,
    icon: IconKind,
    label: &str,
    badge: Option<usize>,
    tokens: &ThemeTokens,
) {
    let selected = *current == target;
    let resp = row(ui, icon, label, badge, selected, tokens);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, label)
    });
    if resp.gained_focus() {
        resp.scroll_to_me(None);
    }
    if resp.clicked() {
        *current = target;
    }
}

/// Icon, label and count across the sidebar.
fn row(
    ui: &mut egui::Ui,
    icon: IconKind,
    label: &str,
    badge: Option<usize>,
    selected: bool,
    tokens: &ThemeTokens,
) -> egui::Response {
    let size = Vec2::new(ui.available_width(), tokens.scaled(34.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());

    let bg = if selected && resp.hovered() {
        crate::ui::theme::blend(tokens.accent_tint, tokens.text_primary, 0.08)
    } else if selected {
        tokens.accent_tint
    } else if resp.hovered() {
        tokens.sidebar_hover
    } else {
        egui::Color32::TRANSPARENT
    };

    if bg != egui::Color32::TRANSPARENT {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(tokens.control_radius as u8), bg);
    }

    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(tokens.control_radius as u8),
            Stroke::new(1.5_f32, tokens.accent_text),
            egui::StrokeKind::Inside,
        );
    }

    let fg = if selected {
        tokens.accent_text
    } else {
        tokens.text_secondary
    };

    let icon_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 18.0, rect.center().y),
        Vec2::splat(20.0),
    );
    paint_icon(ui.painter(), icon_rect, icon, fg);
    ui.painter().text(
        egui::pos2(rect.left() + 36.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(tokens.px(14.5)),
        if selected {
            tokens.text_primary
        } else {
            tokens.text_secondary
        },
    );

    if let Some(count) = badge {
        ui.painter().text(
            egui::pos2(rect.right() - 10.0, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            count.to_string(),
            egui::FontId::proportional(tokens.px(13.0)),
            if selected {
                tokens.accent_text
            } else {
                tokens.text_secondary
            },
        );
    }

    resp
}
