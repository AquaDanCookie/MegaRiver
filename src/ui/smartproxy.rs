use crate::config::AppConfig;
use crate::proxy::{infer_scheme_from_url, short_failure, ProxyHealth, SmartProxyPool};
use crate::ui::theme::ThemeTokens;
use crate::ui::widgets::checkbox;
use crate::ui::FieldExt;
use egui::{CornerRadius, Margin, RichText, Stroke};
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::time::Instant;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxyFilter {
    #[default]
    All,
    Working,
    Ready,
    Failed,
}

#[derive(Default)]
pub struct SmartProxyUiState {
    pub pool_filter: ProxyFilter,
    pub pool_search: String,
}

pub enum SmartProxyAction {
    FetchAllRemoteSources,
    ApplyManualList,
    ImportFile(PathBuf),
    TestAllProxies,
    StopTesting,
    RemoveFailed,
    ResetHealth,
    SaveConfig,
}

pub fn show_smartproxy_view(
    ui: &mut egui::Ui,
    cfg: &mut AppConfig,
    pool: &SmartProxyPool,
    manual_editor: &mut String,
    ui_state: &mut SmartProxyUiState,
    tokens: &ThemeTokens,
) -> Vec<SmartProxyAction> {
    let mut actions = Vec::new();

    ui.label(
        RichText::new("SmartProxy")
            .size(20.0)
            .strong()
            .color(tokens.text_primary),
    );
    ui.label(
        RichText::new(
            "Paste proxies or proxy list links to get around MEGA's download quota (HTTP 509).",
        )
        .size(13.0)
        .color(tokens.text_secondary),
    );
    ui.add_space(14.0);

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // The one place proxies go in: each line is a proxy or a link to a proxy list.
            section_card(ui, tokens, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Proxies")
                            .size(14.5)
                            .strong()
                            .color(tokens.text_primary),
                    );
                    if pool.refreshing {
                        ui.spinner();
                    }
                });
                ui.label(
                    RichText::new(
                        "One per line: a proxy (IP:Port, IP:Port:User:Pass, http://, socks4:// or \
                         socks5://) or a link to a proxy list, such as a raw GitHub .txt file. \
                         Lists are downloaded and tested against MEGA when you save. Their \
                         protocol comes from the file name (socks5.txt, socks4.txt, http.txt).",
                    )
                    .size(12.5)
                    .color(tokens.text_secondary),
                );
                ui.add_space(8.0);
                ui.add(
                    egui::TextEdit::multiline(manual_editor)
                        .field()
                        .desired_width(f32::INFINITY)
                        .desired_rows(6),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    let save = egui::Button::new(
                        RichText::new("Save & Load Proxies").color(tokens.accent_fg),
                    )
                    .fill(tokens.accent)
                    .corner_radius(CornerRadius::same(tokens.control_radius as u8));
                    if ui.add_enabled(!pool.refreshing, save).clicked() {
                        actions.push(SmartProxyAction::ApplyManualList);
                    }
                    if ui.button("Import .txt File").clicked() {
                        if let Some(path) = rfd::FileDialog::new()
                            .add_filter("Proxy list", &["txt", "list"])
                            .pick_file()
                        {
                            actions.push(SmartProxyAction::ImportFile(path));
                        }
                    }
                    if !cfg.smart_proxy.remote_sources.is_empty()
                        && ui
                            .add_enabled(!pool.refreshing, egui::Button::new("Refresh Lists"))
                            .clicked()
                    {
                        actions.push(SmartProxyAction::FetchAllRemoteSources);
                    }
                });

                if !cfg.smart_proxy.remote_sources.is_empty() {
                    ui.add_space(10.0);
                    for src in &cfg.smart_proxy.remote_sources {
                        let scheme = infer_scheme_from_url(&src.url, src.protocol);
                        let file = src.url.rsplit('/').next().unwrap_or(&src.url);
                        let count = if src.last_loaded_count > 0 {
                            format!("{} proxies", src.last_loaded_count)
                        } else {
                            "not loaded yet".to_string()
                        };
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("[{scheme}]"))
                                    .size(12.0)
                                    .strong()
                                    .color(tokens.accent_text),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{file}: {count}"))
                                        .size(12.5)
                                        .color(tokens.text_secondary),
                                )
                                .truncate(),
                            )
                            .on_hover_text(&src.url);
                        });
                    }
                }

                if let Some(ref status) = pool.last_refresh_status {
                    ui.add_space(6.0);
                    ui.label(RichText::new(status).size(12.5).color(tokens.success));
                }
                if let Some(ref err) = pool.last_refresh_error {
                    ui.add_space(6.0);
                    ui.label(RichText::new(err).size(12.5).color(tokens.danger));
                }
            });

            ui.add_space(12.0);

            // SmartProxy Behavior & Tuning
            section_card(ui, tokens, |ui| {
                ui.label(
                    RichText::new("SmartProxy Behavior")
                        .size(14.5)
                        .strong()
                        .color(tokens.text_primary),
                );
                ui.add_space(8.0);

                if checkbox(ui, tokens, &mut cfg.smart_proxy.enabled, "Enable SmartProxy for downloads")
                    .changed()
                {
                    actions.push(SmartProxyAction::SaveConfig);
                }
                if checkbox(ui, tokens,
                        &mut cfg.smart_proxy.auto_rotate_on_509,
                        "Auto-switch to next proxy when MEGA returns HTTP 509 quota exceeded",
                    )
                    .changed()
                {
                    actions.push(SmartProxyAction::SaveConfig);
                }
                if checkbox(ui, tokens,
                        &mut cfg.smart_proxy.force_smart_proxy,
                        "Force SmartProxy from byte 0 (do not use direct connection first)",
                    )
                    .changed()
                {
                    actions.push(SmartProxyAction::SaveConfig);
                }

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Timeout (s):").size(13.0).color(tokens.text_secondary));
                    if ui
                        .add(
                            egui::DragValue::new(&mut cfg.smart_proxy.timeout_seconds)
                                .range(1..=60)
                                .speed(1),
                        )
                        .changed()
                    {
                        actions.push(SmartProxyAction::SaveConfig);
                    }

                    ui.add_space(12.0);
                    ui.label(RichText::new("Ban time (s):").size(13.0).color(tokens.text_secondary));
                    if ui
                        .add(
                            egui::DragValue::new(&mut cfg.smart_proxy.ban_time_seconds)
                                .range(10..=7200)
                                .speed(10),
                        )
                        .changed()
                    {
                        actions.push(SmartProxyAction::SaveConfig);
                    }

                    ui.add_space(12.0);
                    ui.label(
                        RichText::new("Auto-refresh lists (minutes, 0 = off):")
                            .size(13.0)
                            .color(tokens.text_secondary),
                    );
                    if ui
                        .add(
                            egui::DragValue::new(&mut cfg.smart_proxy.refresh_interval_minutes)
                                .range(0..=1440)
                                .speed(1),
                        )
                        .changed()
                    {
                        actions.push(SmartProxyAction::SaveConfig);
                    }
                });
            });

            ui.add_space(12.0);

            // Virtualized Active Pool table (handles 10,000+ proxies at 60fps)
            section_card(ui, tokens, |ui| {
                let verified = pool.verified_working_count();
                let failed = pool.failed_count();
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "Active Pool ({} available, {} verified, {} failed / {} total)",
                            pool.available_count(),
                            verified,
                            failed,
                            pool.entries.len()
                        ))
                        .size(14.0)
                        .strong()
                        .color(tokens.text_primary),
                    );
                });

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if pool.testing {
                        if ui.button("Stop Testing").clicked() {
                            actions.push(SmartProxyAction::StopTesting);
                        }
                        let done = pool.tested_count.load(Ordering::Relaxed);
                        ui.spinner();
                        ui.label(
                            RichText::new(format!(
                                "Testing {done} / {} ({verified} working so far)",
                                pool.test_total
                            ))
                            .size(12.5)
                            .color(tokens.text_secondary),
                        );
                    } else {
                        let test_btn = egui::Button::new(
                            RichText::new("Test Proxies Against MEGA").color(tokens.accent_fg),
                        )
                        .fill(tokens.accent)
                        .corner_radius(CornerRadius::same(tokens.control_radius as u8));
                        if ui
                            .add_enabled(!pool.entries.is_empty(), test_btn)
                            .clicked()
                        {
                            actions.push(SmartProxyAction::TestAllProxies);
                        }
                    }

                    if ui.button("Remove Dead").clicked() {
                        actions.push(SmartProxyAction::RemoveFailed);
                    }
                    if ui.button("Reset Cooldowns").clicked() {
                        actions.push(SmartProxyAction::ResetHealth);
                    }
                });

                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    for (f, lbl) in [
                        (ProxyFilter::All, "All"),
                        (ProxyFilter::Working, "Verified Working"),
                        (ProxyFilter::Ready, "Ready"),
                        (ProxyFilter::Failed, "Failed"),
                    ] {
                        if ui.selectable_label(ui_state.pool_filter == f, lbl).clicked() {
                            ui_state.pool_filter = f;
                        }
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut ui_state.pool_search).field()
                            .desired_width(180.0)
                            .hint_text("Filter IP or scheme..."),
                    );
                });

                ui.add_space(8.0);

                let q = ui_state.pool_search.trim().to_ascii_lowercase();
                let filtered: Vec<&crate::proxy::ProxyEntry> = pool
                    .entries
                    .iter()
                    .filter(|e| match ui_state.pool_filter {
                        ProxyFilter::All => true,
                        ProxyFilter::Working => {
                            matches!(e.health, ProxyHealth::Ready | ProxyHealth::Active)
                                && e.latency_ms.is_some()
                        }
                        ProxyFilter::Ready => {
                            matches!(e.health, ProxyHealth::Ready | ProxyHealth::Active)
                        }
                        ProxyFilter::Failed => matches!(e.health, ProxyHealth::Failed(_)),
                    })
                    .filter(|e| q.is_empty() || e.url.to_ascii_lowercase().contains(&q))
                    .collect();

                if filtered.is_empty() {
                    let msg = if pool.entries.is_empty() {
                        "No proxies loaded yet. Add a proxy list URL above or paste proxies to populate the pool."
                    } else {
                        "No proxies match the current filter."
                    };
                    ui.label(RichText::new(msg).size(13.0).color(tokens.text_secondary));
                } else {
                    let now = Instant::now();
                    let row_height = 22.0;
                    egui::ScrollArea::vertical()
                        .id_salt("smartproxy_pool_rows")
                        .max_height(260.0)
                        .auto_shrink([false, false])
                        .show_rows(ui, row_height, filtered.len(), |ui, range| {
                            for idx in range {
                                let entry = filtered[idx];
                                let (status_text, tooltip, color) = match &entry.health {
                                    ProxyHealth::Ready => {
                                        let lat = entry
                                            .latency_ms
                                            .map(|ms| format!("Working ({ms}ms)"))
                                            .unwrap_or_else(|| "Ready".into());
                                        (lat, None, tokens.success)
                                    }
                                    ProxyHealth::Active => {
                                        ("In use".to_string(), None, tokens.accent_text)
                                    }
                                    ProxyHealth::Cooldown509 { until } => {
                                        let rem = until.saturating_duration_since(now).as_secs();
                                        (format!("509 ban ({rem}s)"), None, tokens.warning)
                                    }
                                    ProxyHealth::Failed(reason) => (
                                        format!("Failed: {}", short_failure(reason)),
                                        Some(reason.as_str()),
                                        tokens.danger,
                                    ),
                                };
                                // Fixed columns: address | status (truncated) | counts. Every
                                // label is truncated to its column, so a long error can never
                                // spill over the address or out of the card.
                                let (row, _) = ui.allocate_exact_size(
                                    egui::vec2(ui.available_width(), row_height),
                                    egui::Sense::hover(),
                                );
                                let counts_w = 90.0;
                                let status_w = (row.width() * 0.38).clamp(140.0, 300.0);
                                let url_w = (row.width() - counts_w - status_w - 16.0).max(60.0);
                                let col = |x: f32, w: f32| {
                                    egui::Rect::from_min_size(
                                        egui::pos2(x, row.top()),
                                        egui::vec2(w, row.height()),
                                    )
                                };
                                let url_rect = col(row.left(), url_w);
                                let status_rect = col(url_rect.right() + 8.0, status_w);
                                let counts_rect = col(row.right() - counts_w, counts_w);
                                let cell = |ui: &mut egui::Ui,
                                            rect: egui::Rect,
                                            text: RichText,
                                            align: egui::Align|
                                 -> egui::Response {
                                    // A child Ui per column: `ui.put` would centre the label.
                                    let layout = match align {
                                        egui::Align::Max => {
                                            egui::Layout::right_to_left(egui::Align::Center)
                                        }
                                        _ => egui::Layout::left_to_right(egui::Align::Center),
                                    };
                                    ui.scope_builder(
                                        egui::UiBuilder::new().max_rect(rect).layout(layout),
                                        |ui| ui.add(egui::Label::new(text).truncate()),
                                    )
                                    .inner
                                };
                                cell(
                                    ui,
                                    url_rect,
                                    RichText::new(&entry.url).size(12.5).color(tokens.text_primary),
                                    egui::Align::Min,
                                );
                                let status = cell(
                                    ui,
                                    status_rect,
                                    RichText::new(status_text).size(12.0).color(color),
                                    egui::Align::Min,
                                );
                                if let Some(full) = tooltip {
                                    status.on_hover_text(full);
                                }
                                cell(
                                    ui,
                                    counts_rect,
                                    RichText::new(format!(
                                        "{} ok / {} err",
                                        entry.successes, entry.failures
                                    ))
                                    .size(12.0)
                                    .color(tokens.text_secondary),
                                    egui::Align::Max,
                                );
                            }
                        });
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
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use egui::epaint::{RectShape, Shape, TextShape};
    use egui::{Pos2, Rect};

    fn flatten(shape: &Shape, clip: Rect, out: &mut Vec<(Shape, Rect)>) {
        match shape {
            Shape::Vec(v) => v.iter().for_each(|s| flatten(s, clip, out)),
            s => out.push((s.clone(), clip)),
        }
    }

    fn text_rect(shapes: &[(Shape, Rect)], pred: impl Fn(&str) -> bool) -> (Rect, Rect) {
        shapes
            .iter()
            .find_map(|(s, clip)| match s {
                Shape::Text(TextShape { pos, galley, .. }) if pred(galley.text()) => {
                    Some((galley.rect.translate(pos.to_vec2()), *clip))
                }
                _ => None,
            })
            .expect("text not rendered")
    }

    /// The smallest filled frame around a point: the control drawn behind a label.
    fn frame_around(shapes: &[(Shape, Rect)], p: Pos2, min_h: f32) -> Rect {
        shapes
            .iter()
            .filter_map(|(s, _)| match s {
                Shape::Rect(RectShape { rect, .. })
                    if rect.contains(p) && rect.height() > min_h && rect.height() < 80.0 =>
                {
                    Some(*rect)
                }
                _ => None,
            })
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .expect("no frame around text")
    }

    /// Color a text shape actually renders with: glyphs laid out without an explicit
    /// color carry the placeholder, which the painter replaces with the fallback color.
    fn effective_color(shapes: &[(Shape, Rect)], text: &str) -> egui::Color32 {
        shapes
            .iter()
            .find_map(|(s, _)| match s {
                Shape::Text(t) if t.galley.text() == text => {
                    let glyph = t.galley.rows[0].visuals.mesh.vertices[0].color;
                    Some(
                        t.override_text_color
                            .unwrap_or(if glyph == egui::Color32::PLACEHOLDER {
                                t.fallback_color
                            } else {
                                glyph
                            }),
                    )
                }
                _ => None,
            })
            .expect("text not rendered")
    }

    #[test]
    fn pool_row_lines_up_hints_are_dim_and_failures_stay_in_their_column() {
        let mut cfg = AppConfig::default();
        cfg.ui.font_scale = 0.85;
        let mut pool = SmartProxyPool::from_config(&cfg.smart_proxy);
        pool.replace_proxies(["38.7.207.92:80"].into_iter(), "http");
        let long = "Connect error: error sending request for url (https://g.api.mega.co.nz/): client error (Connect): tunnel error: failed to create underlying connection: tcp connect error: No route to host (os error 113)";
        pool.mark_tested("http://38.7.207.92:80", Err(long.into()));
        let mut ui_state = SmartProxyUiState::default();
        let mut editor = String::new();

        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1000.0, 1400.0)));
        let tokens = ThemeTokens::from_customization(&cfg.ui);
        let mut last = None;
        for _ in 0..3 {
            last = Some(ctx.run(raw.clone(), |ctx| {
                tokens.apply_to_egui(ctx, &cfg.ui);
                egui::CentralPanel::default().show(ctx, |ui| {
                    let _ = show_smartproxy_view(
                        ui,
                        &mut cfg,
                        &pool,
                        &mut editor,
                        &mut ui_state,
                        &tokens,
                    );
                });
            }));
        }
        let mut shapes = Vec::new();
        for c in &last.unwrap().shapes {
            flatten(&c.shape, c.clip_rect, &mut shapes);
        }

        // Filter chip and search field share a row and must be the same height.
        let (chip_text, _) = text_rect(&shapes, |t| t == "All");
        let (hint_text, _) = text_rect(&shapes, |t| t == "Filter IP or scheme...");
        let chip = frame_around(&shapes, chip_text.center(), chip_text.height());
        let field = frame_around(&shapes, hint_text.center(), hint_text.height());
        println!("chip {chip:?}\nfield {field:?}");
        assert!(
            (chip.top() - field.top()).abs() < 0.6,
            "chip {chip:?} vs field {field:?}"
        );
        assert!(
            (chip.bottom() - field.bottom()).abs() < 0.6,
            "chip {chip:?} vs field {field:?}"
        );

        // Hint text is a placeholder and must not look like typed text.
        let hint = effective_color(&shapes, "Filter IP or scheme...");
        println!("hint color {hint:?}, text color {:?}", tokens.text_primary);
        assert_ne!(hint, tokens.text_primary, "hint renders like real text");
        assert!(
            crate::ui::theme::contrast_ratio(hint, tokens.text_primary) > 1.8,
            "hint {hint:?} too close to text {:?}",
            tokens.text_primary
        );

        let (addr, _) = text_rect(&shapes, |t| t.starts_with("http://38.7.207.92"));
        let (status, status_clip) = text_rect(&shapes, |t| t.starts_with("Failed:"));
        let visible = status.intersect(status_clip);
        println!("address {addr:?}\nstatus {status:?} clip {status_clip:?}");
        assert!(
            visible.left() >= addr.right(),
            "failure text overlaps the address"
        );
        assert!(
            (status.center().y - addr.center().y).abs() < 1.0,
            "address and status are not on the same row"
        );
        assert!(
            addr.left() < 60.0,
            "address is not left-aligned in its column"
        );
        assert!(
            status_clip.right() <= 1000.0 && status.left() > 0.0,
            "failure text escapes the card"
        );
    }
}
