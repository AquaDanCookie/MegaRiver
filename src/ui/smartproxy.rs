//! SmartProxy: the proxy list, its tests and how downloads use it.

use crate::config::{AppConfig, ProxyProtocolHint, RemoteProxySource};
use crate::proxy::{
    display_url, normalize_proxy_url_with_scheme, parse_list_line, short_failure, Block,
    ProxyEntry, SmartProxyPool, FOREVER,
};
use crate::services::quota::now;
use crate::transfer::format_speed;
use crate::ui::dialogs::{Confirm, Dialogs};
use crate::ui::field::{self, FieldExt};
use crate::ui::theme::ThemeTokens;
use crate::ui::widgets::{
    card, cell, checkbox, choice, count, date_time, fold, form_row, muted, named, page_end,
    page_title, primary_button, problem, remaining, section_title,
};
use egui::{Align, RichText, Sense, Vec2};
use std::collections::HashSet;
use std::sync::atomic::Ordering;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProxyFilter {
    #[default]
    All,
    Working,
    Untested,
    Blocked,
}

#[derive(Default)]
pub struct SmartProxyUiState {
    pub filter: ProxyFilter,
    pub search: String,
    /// Proxy lines being edited, loaded from the settings when the page opens.
    pub proxies: String,
    /// List address and protocol per row.
    pub lists: Vec<(String, ProxyProtocolHint)>,
    loaded: bool,
    error: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SmartProxyAction {
    /// Settings changed; the list may need rebuilding.
    Save {
        rebuild: bool,
        refresh: bool,
    },
    Refresh,
    TestAll,
    TestOne(String),
    StopTest,
    Unblock(String),
    UnblockAll,
    Remove(HashSet<String>),
    RemoveFailed,
    ResetRanking,
    // The app opens these pickers itself: the page is drawn while the pool is locked.
    Import,
    /// Saves addresses, only the working ones when true.
    Export(bool),
}

impl SmartProxyUiState {
    pub fn load(&mut self, cfg: &AppConfig) {
        self.proxies = cfg.smart_proxy.manual_proxies.join("\n");
        self.lists = cfg
            .smart_proxy
            .remote_sources
            .iter()
            .map(|s| (s.url.clone(), s.protocol))
            .collect();
        self.loaded = true;
        self.error = None;
    }

    /// Lets the user add a text file to the editor.
    pub fn import_file(&mut self) {
        let picked = crate::ui::outside::pick_file(Some(("Proxy list", &["txt", "list"])), None);
        let Some(path) = picked else { return };
        match crate::services::sources::read_text(&path) {
            Ok(text) => {
                if !self.proxies.is_empty() && !self.proxies.ends_with('\n') {
                    self.proxies.push('\n');
                }
                self.proxies.push_str(&text);
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// Moves list links pasted among the proxies to the list rows, and several lines
    /// pasted into one row to rows of their own.
    fn tidy(&mut self) {
        let mut found = Vec::new();
        let keep: Vec<&str> = self
            .proxies
            .lines()
            .filter(|l| match parse_list_line(l) {
                Some(list) => {
                    found.push(list);
                    false
                }
                None => true,
            })
            .collect();
        self.proxies = keep.join("\n");
        let mut rows: Vec<(String, ProxyProtocolHint)> = Vec::new();
        for (text, hint) in self.lists.drain(..) {
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                rows.push(match parse_list_line(line) {
                    Some((url, ProxyProtocolHint::Auto)) => (url, hint),
                    Some(typed) => typed,
                    // Kept as typed so the mistake can be corrected.
                    None => (line.to_string(), hint),
                });
            }
        }
        for new in found.into_iter().chain(std::mem::take(&mut rows)) {
            if self.lists.iter().all(|(u, _)| *u != new.0) {
                self.lists.push(new);
            }
        }
    }

    /// Writes the editor to the settings. Lines that are no proxy are reported, not lost.
    fn apply(&mut self, cfg: &mut AppConfig) -> bool {
        self.tidy();
        if let Some((bad, _)) = self
            .lists
            .iter()
            .find(|(u, _)| parse_list_line(u).is_none())
        {
            self.error = Some(format!("\"{bad}\" is not a link to a list"));
            return false;
        }
        let mut good = Vec::new();
        let mut bad = Vec::new();
        for line in self.proxies.lines().map(str::trim) {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if normalize_proxy_url_with_scheme(line, "http").is_some() {
                good.push(line.to_string());
            } else {
                bad.push(line.to_string());
            }
        }
        self.error = (!bad.is_empty()).then(|| {
            let sample: Vec<&str> = bad.iter().take(3).map(String::as_str).collect();
            format!(
                "{} not understood and left in the box: {}",
                count(bad.len(), "line"),
                sample.join(", ")
            )
        });
        let sp = &mut cfg.smart_proxy;
        let first_use = sp.manual_proxies.is_empty() && sp.remote_sources.is_empty();
        sp.manual_proxies = good;
        sp.remote_sources = self
            .lists
            .iter()
            .map(|(url, protocol)| RemoteProxySource {
                url: url.clone(),
                protocol: *protocol,
                last_loaded_count: 0,
            })
            .collect();
        // Adding the first proxies is a clear sign SmartProxy should be on.
        if first_use && !(sp.manual_proxies.is_empty() && sp.remote_sources.is_empty()) {
            sp.enabled = true;
        }
        true
    }
}

pub fn show_smartproxy_view(
    ui: &mut egui::Ui,
    cfg: &mut AppConfig,
    pool: &SmartProxyPool,
    state: &mut SmartProxyUiState,
    dialogs: &mut Dialogs,
    tokens: &ThemeTokens,
) -> Vec<SmartProxyAction> {
    let mut actions = Vec::new();
    if !state.loaded {
        state.load(cfg);
    }
    page_title(
        ui,
        tokens,
        "SmartProxy",
        "Continues downloads through other addresses when MEGA's free quota runs out.",
    );
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            card(ui, tokens, |ui| {
                editor(ui, cfg, pool, state, &mut actions, tokens)
            });
            ui.add_space(8.0);
            card(ui, tokens, |ui| behavior(ui, cfg, &mut actions, tokens));
            ui.add_space(8.0);
            card(ui, tokens, |ui| {
                pool_card(ui, cfg, pool, state, dialogs, &mut actions, tokens)
            });
            page_end(ui);
        });
    actions
}

fn editor(
    ui: &mut egui::Ui,
    cfg: &mut AppConfig,
    pool: &SmartProxyPool,
    state: &mut SmartProxyUiState,
    actions: &mut Vec<SmartProxyAction>,
    tokens: &ThemeTokens,
) {
    section_title(ui, tokens, "Proxies");
    muted(
        ui,
        tokens,
        "One per line: host:port, host:port:user:password or user:password@host:port, with \
         http://, https://, socks4://, socks4a:// or socks5:// in front if needed. Only use \
         proxies you are allowed to use.",
    );
    egui::ScrollArea::vertical()
        .id_salt("proxy_editor")
        .max_height(150.0)
        .show(ui, |ui| {
            ui.add(
                egui::TextEdit::multiline(&mut state.proxies)
                    .field()
                    .desired_width(f32::INFINITY)
                    .desired_rows(4)
                    .hint_text("203.0.113.5:8080"),
            );
        });
    section_title(ui, tokens, "Lists From the Web");
    muted(
        ui,
        tokens,
        "Links to text files with proxies. Auto takes the protocol of bare host:port entries from \
         the file name, such as socks5.txt.",
    );
    let mut remove = None;
    for (i, (url, protocol)) in state.lists.iter_mut().enumerate() {
        ui.horizontal(|ui| {
            let combo = egui::ComboBox::from_id_salt(("list_protocol", i))
                .height(320.0)
                .selected_text(protocol.label())
                .width(90.0)
                .show_ui(ui, |ui| {
                    for p in ProxyProtocolHint::ALL {
                        ui.selectable_value(protocol, p, p.label());
                    }
                });
            named(combo.response, "List protocol");
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Remove").clicked() {
                    remove = Some(i);
                }
                let loaded = pool.list_len(url);
                if loaded > 0 {
                    muted(ui, tokens, format!("{loaded} loaded"));
                }
                ui.add(
                    egui::TextEdit::singleline(url)
                        .field()
                        .desired_width(ui.available_width())
                        .hint_text("https://example.org/socks5.txt"),
                );
            });
        });
    }
    if let Some(i) = remove {
        state.lists.remove(i);
    }
    ui.horizontal_wrapped(|ui| {
        if ui.button("Add List").clicked() {
            state.lists.push((String::new(), ProxyProtocolHint::Auto));
        }
        if ui.button("Import TXT File").clicked() {
            actions.push(SmartProxyAction::Import);
        }
        if ui
            .add_enabled(!pool.refreshing, primary_button(tokens, "Save"))
            .clicked()
            && state.apply(cfg)
        {
            actions.push(SmartProxyAction::Save {
                rebuild: true,
                refresh: !cfg.smart_proxy.remote_sources.is_empty(),
            });
        }
        if pool.refreshing {
            ui.spinner();
            muted(ui, tokens, "Loading the lists");
        } else if !cfg.smart_proxy.remote_sources.is_empty() && ui.button("Refresh Lists").clicked()
        {
            actions.push(SmartProxyAction::Refresh);
        }
    });
    if let Some(e) = &state.error {
        problem(ui, tokens, e);
    }
}

fn behavior(
    ui: &mut egui::Ui,
    cfg: &mut AppConfig,
    actions: &mut Vec<SmartProxyAction>,
    tokens: &ThemeTokens,
) {
    section_title(ui, tokens, "How Downloads Use It");
    let sp = &mut cfg.smart_proxy;
    let mut changed = false;
    let mut check = |ui: &mut egui::Ui, value: &mut bool, label: &str| {
        changed |= checkbox(ui, tokens, value, label).changed();
    };
    check(ui, &mut sp.enabled, "Use SmartProxy for new downloads");
    check(
        ui,
        &mut sp.auto_rotate_on_509,
        "Switch to a proxy when the direct connection hits MEGA's quota",
    );
    check(
        ui,
        &mut sp.force_smart_proxy,
        "Never use the direct connection (usually much slower)",
    );
    fold(ui, "More options", false, |ui| {
        let mut check = |ui: &mut egui::Ui, value: &mut bool, label: &str| {
            changed |= checkbox(ui, tokens, value, label).changed();
        };
        check(
            ui,
            &mut sp.rotate_after_success,
            "Use a different proxy for every block",
        );
        check(
            ui,
            &mut sp.random_order,
            "Choose at random among equally good proxies",
        );
        check(
            ui,
            &mut sp.refresh_on_start,
            "Reload the lists when MegaRiver starts",
        );
        let mut number = |ui: &mut egui::Ui, label, value: &mut u64, range, suffix: &str| {
            form_row(ui, tokens, label, |ui| {
                let drag = egui::DragValue::new(value).range(range).suffix(suffix);
                changed |= field::number(ui, drag, label).changed();
            });
        };
        number(
            ui,
            "Connection timeout",
            &mut sp.timeout_seconds,
            1..=120,
            " s",
        );
        number(
            ui,
            "Longest pause after errors",
            &mut sp.ban_time_seconds,
            1..=3600,
            " s",
        );
        number(
            ui,
            "Reload lists every (0 = never)",
            &mut sp.refresh_interval_minutes,
            0..=10_080,
            " min",
        );
        number(
            ui,
            "Try direct again after",
            &mut sp.direct_hold_minutes,
            1..=1440,
            " min",
        );
    });
    if changed {
        actions.push(SmartProxyAction::Save {
            rebuild: false,
            refresh: false,
        });
    }
}

fn pool_card(
    ui: &mut egui::Ui,
    cfg: &mut AppConfig,
    pool: &SmartProxyPool,
    state: &mut SmartProxyUiState,
    dialogs: &mut Dialogs,
    actions: &mut Vec<SmartProxyAction>,
    tokens: &ThemeTokens,
) {
    let now = now();
    let working = pool.working().count();
    let blocked = pool.blocked_count();
    section_title(
        ui,
        tokens,
        &format!(
            "{}, {working} working, {blocked} blocked",
            match pool.entries.len() {
                1 => "1 proxy".to_string(),
                n => format!("{n} proxies"),
            }
        ),
    );
    ui.horizontal_wrapped(|ui| {
        if pool.test.running {
            if ui.button("Stop Test").clicked() {
                actions.push(SmartProxyAction::StopTest);
            }
            ui.spinner();
            let done = pool.test.done.load(Ordering::Relaxed);
            let how = if pool.test.download_check {
                "256-byte download"
            } else {
                "HTTPS"
            };
            muted(
                ui,
                tokens,
                format!("{done} of {} tested ({how})", pool.test.total),
            );
        } else if ui
            .add_enabled(
                !pool.entries.is_empty(),
                primary_button(tokens, "Test Proxies"),
            )
            .clicked()
        {
            actions.push(SmartProxyAction::TestAll);
        }
        ui.add_enabled_ui(!pool.entries.is_empty() && !pool.test.running, |ui| {
            if blocked > 0 && ui.button("Unblock All").clicked() {
                actions.push(SmartProxyAction::UnblockAll);
            }
            if ui.button("Remove Failed").clicked() {
                actions.push(SmartProxyAction::RemoveFailed);
            }
            ui.menu_button("More", |ui| {
                for (label, only_working, enabled) in [
                    ("Export all addresses", false, true),
                    ("Export working addresses", true, working > 0),
                ] {
                    if ui.add_enabled(enabled, egui::Button::new(label)).clicked() {
                        actions.push(SmartProxyAction::Export(only_working));
                        ui.close_menu();
                    }
                }
                if ui.button("Reset ranking").clicked() {
                    actions.push(SmartProxyAction::ResetRanking);
                    ui.close_menu();
                }
                if ui.button("Remove all proxies").clicked() {
                    dialogs.confirm = Some(Confirm::new(
                        "Remove all proxies?",
                        "Clears the list and its test results. Saved web lists fill it again at \
                         their next refresh.",
                        "Remove All",
                        |core| {
                            let mut cfg = (*core.cfg()).clone();
                            cfg.smart_proxy.manual_proxies.clear();
                            core.emit(crate::services::UiEvent::SetConfig(Box::new(cfg)));
                            let mut pool = core.proxies.write().unwrap();
                            let all = pool.entries.iter().map(|e| e.url.clone()).collect();
                            pool.remove(&all);
                        },
                    ));
                    ui.close_menu();
                }
            });
        });
    });
    ui.horizontal_wrapped(|ui| {
        let sp = &mut cfg.smart_proxy;
        muted(ui, tokens, "Test at once");
        let drag = egui::DragValue::new(&mut sp.parallel_tests).range(1..=100);
        let mut changed = field::number(ui, drag, "Test at once").changed();
        changed |= checkbox(ui, tokens, &mut sp.test_blocked, "Also test blocked").changed();
        changed |= checkbox(
            ui,
            tokens,
            &mut sp.block_failed_tests,
            "Block proxies that fail",
        )
        .changed();
        if changed {
            actions.push(SmartProxyAction::Save {
                rebuild: false,
                refresh: false,
            });
        }
    });
    if let Some(s) = &pool.status {
        muted(ui, tokens, s);
    }
    if let Some(e) = &pool.error {
        problem(ui, tokens, e);
    }
    ui.horizontal_wrapped(|ui| {
        for (f, label) in [
            (ProxyFilter::All, "All"),
            (ProxyFilter::Working, "Working"),
            (ProxyFilter::Untested, "Untested"),
            (ProxyFilter::Blocked, "Blocked"),
        ] {
            if choice(ui, tokens, state.filter == f, label) {
                state.filter = f;
            }
        }
        ui.add(
            egui::TextEdit::singleline(&mut state.search)
                .field()
                .desired_width(180.0)
                .hint_text("Filter IP or scheme..."),
        );
    });
    ui.add_space(4.0);

    let q = state.search.trim().to_ascii_lowercase();
    let filtered: Vec<&ProxyEntry> = pool
        .entries
        .iter()
        .filter(|e| match state.filter {
            ProxyFilter::All => true,
            ProxyFilter::Working => e.stats.verified && !e.stats.is_blocked(now),
            ProxyFilter::Untested => {
                !e.stats.verified && !e.stats.is_blocked(now) && e.stats.failures == 0
            }
            ProxyFilter::Blocked => e.stats.is_blocked(now),
        })
        .filter(|e| q.is_empty() || display_url(&e.url).to_ascii_lowercase().contains(&q))
        .collect();
    if filtered.is_empty() {
        muted(
            ui,
            tokens,
            if pool.entries.is_empty() {
                "No proxies yet. Paste some above, or add a link to a list, and save."
            } else {
                "No proxies match the filter."
            },
        );
        return;
    }
    let height = ui.spacing().interact_size.y.max(26.0);
    egui::ScrollArea::vertical()
        .id_salt("proxy_rows")
        .max_height(320.0)
        .min_scrolled_height(320.0)
        .auto_shrink([false, true])
        .show_rows(ui, height, filtered.len(), |ui, range| {
            for e in &filtered[range] {
                proxy_row(ui, e, pool.test.running, height, now, actions, tokens);
            }
        });
}

/// Fixed columns: address, state (cut short), rank, buttons. A long error can never spill
/// over the address or out of the card.
fn proxy_row(
    ui: &mut egui::Ui,
    e: &ProxyEntry,
    testing: bool,
    height: f32,
    now: i64,
    actions: &mut Vec<SmartProxyAction>,
    tokens: &ThemeTokens,
) {
    let s = &e.stats;
    let error = s.last_error.as_deref();
    let failure = || error.map(short_failure).unwrap_or_else(|| "failed".into());
    let (text, color) = if s.is_blocked(now) {
        let wait = if s.blocked_until == FOREVER {
            String::new()
        } else {
            format!(", {}", remaining(s.blocked_until))
        };
        match s.block {
            Block::Quota => (format!("MEGA quota used{wait}"), tokens.warning),
            Block::Cooldown => (format!("Pause: {}{wait}", failure()), tokens.warning),
            Block::Credentials => ("Blocked: login refused twice".into(), tokens.danger),
            _ => (format!("Failed: {}", failure()), tokens.danger),
        }
    } else if e.active > 0 {
        ("In use".into(), tokens.accent_text)
    } else if s.verified {
        let text = match (s.speed_bps, s.latency_ms) {
            (b, _) if b > 0 => format!("Works, {}", format_speed(b)),
            (_, Some(ms)) => format!("Works, {ms} ms"),
            _ => "Works".into(),
        };
        (text, tokens.success)
    } else if s.failures > 0 {
        (format!("Failed: {}", failure()), tokens.danger)
    } else {
        ("Not tested".into(), tokens.text_secondary)
    };

    let (row, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    let (buttons_w, rank_w) = (tokens.scaled(220.0), 64.0);
    let state_w = (row.width() * 0.32).clamp(110.0, 280.0);
    let url_w = (row.width() - buttons_w - rank_w - state_w - 24.0).max(60.0);
    let col = |x: f32, w: f32| {
        egui::Rect::from_min_size(egui::pos2(x, row.top()), Vec2::new(w, row.height()))
    };
    let url_rect = col(row.left(), url_w);
    let state_rect = col(url_rect.right() + 8.0, state_w);
    let rank_rect = col(state_rect.right() + 8.0, rank_w);
    let shown = display_url(&e.url);
    let address = RichText::new(&shown)
        .size(tokens.px(13.5))
        .color(tokens.text_primary);
    cell(ui, url_rect, address, Align::Min).on_hover_text(shown);
    let mut tip = format!("{} ok, {} failed", s.successes, s.failures);
    if let Some(t) = s.last_checked {
        tip.push_str(&format!("\nLast tested {}", date_time(t)));
    }
    if let Some(e) = error {
        tip.push_str(&format!("\n{e}"));
    }
    let state = RichText::new(text).size(tokens.px(13.0)).color(color);
    cell(ui, state_rect, state, Align::Min).on_hover_text(tip);
    let stars = s.stars(now).unwrap_or(0);
    if stars > 0 {
        // Filled out of five: how much this proxy is preferred.
        for i in 0..5 {
            let c = egui::pos2(
                rank_rect.left() + 6.0 + i as f32 * 12.0,
                rank_rect.center().y,
            );
            let color = if i < stars {
                tokens.success
            } else {
                tokens.control
            };
            ui.painter().circle_filled(c, 3.5, color);
        }
        ui.interact(rank_rect, ui.id().with(("rank", &e.url)), Sense::hover())
            .on_hover_text(format!("Rank {stars} of 5, from reliability and speed"));
    }
    let buttons_rect = col(row.right() - buttons_w, buttons_w);
    ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(buttons_rect)
            .layout(egui::Layout::right_to_left(Align::Center)),
        |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.spacing_mut().button_padding = Vec2::new(8.0, 2.0);
            ui.spacing_mut().interact_size.y = height - 4.0;
            let small = |t: &str| egui::Button::new(RichText::new(t).size(tokens.px(13.0)));
            if ui.add(small("Remove")).clicked() {
                actions.push(SmartProxyAction::Remove(HashSet::from([e.url.clone()])));
            }
            if s.is_blocked(now) && ui.add(small("Unblock")).clicked() {
                actions.push(SmartProxyAction::Unblock(e.url.clone()));
            }
            if ui.add_enabled(!testing, small("Test")).clicked() {
                actions.push(SmartProxyAction::TestOne(e.url.clone()));
            }
        },
    );
}

#[cfg(test)]
mod editor_tests {
    use super::*;

    #[test]
    fn pasted_lists_become_rows_and_bad_lines_stay_visible() {
        let mut state = SmartProxyUiState {
            proxies: "10.0.0.1:80\nsocks5h https://example.org/a.txt\nnonsense\nhttps://github.com/o/r/blob/main/http.txt".into(),
            lists: vec![(
                "https://example.org/b.txt\nsocks4 https://example.org/c.txt".into(),
                ProxyProtocolHint::Http,
            )],
            ..Default::default()
        };
        let mut cfg = AppConfig::default();
        assert!(state.apply(&mut cfg));
        assert_eq!(cfg.smart_proxy.manual_proxies, ["10.0.0.1:80"]);
        assert!(cfg.smart_proxy.enabled);
        let lists: Vec<(&str, ProxyProtocolHint)> = cfg
            .smart_proxy
            .remote_sources
            .iter()
            .map(|s| (s.url.as_str(), s.protocol))
            .collect();
        assert_eq!(
            lists,
            [
                ("https://example.org/a.txt", ProxyProtocolHint::Socks5),
                (
                    "https://raw.githubusercontent.com/o/r/main/http.txt",
                    ProxyProtocolHint::Auto
                ),
                ("https://example.org/b.txt", ProxyProtocolHint::Http),
                ("https://example.org/c.txt", ProxyProtocolHint::Socks4),
            ]
        );
        assert!(state.error.as_ref().unwrap().contains("nonsense"));
        assert!(state.proxies.contains("nonsense"));
        state
            .lists
            .push(("not a link".into(), ProxyProtocolHint::Auto));
        assert!(!state.apply(&mut cfg));
    }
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
        cfg.ui.text_scale = 0.85;
        cfg.smart_proxy.manual_proxies = vec!["38.7.207.92:80".into()];
        let mut pool = SmartProxyPool::new(&cfg.smart_proxy, Default::default());
        let long = "Connect error: error sending request for url (https://g.api.mega.co.nz/): client error (Connect): tunnel error: failed to create underlying connection: tcp connect error: No route to host (os error 113)";
        pool.finish_test(
            "http://38.7.207.92:80",
            Err((crate::proxy::Outcome::Unavailable, long.into())),
        );
        let mut ui_state = SmartProxyUiState::default();
        let mut dialogs = Dialogs::default();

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
                        &mut ui_state,
                        &mut dialogs,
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
