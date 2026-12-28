pub use crate::transfer::count;
use crate::ui::fonts;
use crate::ui::theme::{blend, shifted, ThemeTokens};
use egui::{Color32, CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};

const BOX: f32 = 18.0;
const GAP: f32 = 10.0;

/// Replacement for `ui.checkbox`. egui's default is a small flat square that reads as
/// unstyled next to the rest of the app. This one is a rounded box that fills with the
/// accent and draws a check mark when ticked, with hover and keyboard-focus states.
/// Clicking the label toggles it too. Returns a response that is `changed()` on toggle.
pub fn checkbox(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    checked: &mut bool,
    label: &str,
) -> egui::Response {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let wrap_width = (ui.available_width() - BOX - GAP).max(40.0);
    let galley = ui
        .painter()
        .layout(label.to_owned(), font, tokens.text_primary, wrap_width);
    let height = galley.size().y.max(BOX) + 8.0;
    let (rect, mut resp) = ui.allocate_exact_size(
        Vec2::new(BOX + GAP + galley.size().x, height),
        Sense::click(),
    );

    if resp.clicked() {
        *checked = !*checked;
        resp.mark_changed();
    }
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), *checked, label)
    });

    if !ui.is_rect_visible(rect) {
        return resp;
    }

    let t = ui.ctx().animate_bool_responsive(resp.id, *checked);
    let box_rect = Rect::from_min_size(
        Pos2::new(rect.left(), rect.center().y - BOX / 2.0),
        Vec2::splat(BOX),
    );
    let radius = CornerRadius::same((tokens.control_radius * 0.5).clamp(3.0, 6.0) as u8);
    let hovered = resp.hovered();

    let mut fill = blend(tokens.control, tokens.accent, t);
    if hovered {
        let mark = if t > 0.5 {
            tokens.accent_fg
        } else {
            tokens.text_primary
        };
        fill = shifted(fill, mark, 0.18);
    }
    let painter = ui.painter();
    painter.rect_filled(box_rect, radius, fill);

    if t > 0.0 {
        // Check mark grows from the short stroke to the long one as the box fills.
        let r = box_rect;
        let a = Pos2::new(r.left() + r.width() * 0.26, r.top() + r.height() * 0.53);
        let b = Pos2::new(r.left() + r.width() * 0.43, r.top() + r.height() * 0.70);
        let c = Pos2::new(r.left() + r.width() * 0.75, r.top() + r.height() * 0.32);
        let mark = Stroke::new(2.0_f32, tokens.accent_fg.gamma_multiply(t));
        let first = (t * 2.0).min(1.0);
        let second = ((t - 0.5) * 2.0).clamp(0.0, 1.0);
        painter.line_segment([a, a + (b - a) * first], mark);
        if second > 0.0 {
            painter.line_segment([b, b + (c - b) * second], mark);
        }
    }

    if resp.has_focus() {
        painter.rect_stroke(
            box_rect.expand(3.0),
            CornerRadius::same(radius.nw.saturating_add(3)),
            Stroke::new(1.5_f32, tokens.accent_text),
            egui::StrokeKind::Outside,
        );
    }

    let text_pos = Pos2::new(
        box_rect.right() + GAP,
        rect.center().y - galley.size().y / 2.0,
    );
    painter.galley(text_pos, galley, tokens.text_primary);

    resp
}

/// Replacement for `egui::Slider`. egui sizes the slider handle from the control height
/// (radius = height / 2.5), which at the app's taller controls became a large hollow
/// circle, and it draws the rail in the card color so the rail disappears. This one has a
/// visible rail, an accent fill up to the value, a compact solid handle, and a number box
/// beside it for typing exact values. Arrow keys step the value while it has focus.
#[allow(clippy::too_many_arguments)]
pub fn slider<N: egui::emath::Numeric>(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    value: &mut N,
    range: std::ops::RangeInclusive<N>,
    step: f64,
    decimals: usize,
    suffix: &str,
    label: &str,
) -> egui::Response {
    const HANDLE_R: f32 = 7.0;
    const RAIL_H: f32 = 4.0;
    let (min, max) = (range.start().to_f64(), range.end().to_f64());
    let snap = |v: f64| (min + ((v - min) / step).round() * step).clamp(min, max);
    let old = value.to_f64();
    let mut v = old;

    let size = Vec2::new(
        ui.spacing().slider_width.max(160.0),
        ui.spacing().interact_size.y,
    );
    let (rect, mut resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let (x0, x1) = (rect.left() + HANDLE_R, rect.right() - HANDLE_R);

    if resp.is_pointer_button_down_on() || resp.dragged() {
        if let Some(p) = resp.interact_pointer_pos() {
            let t = ((p.x - x0) / (x1 - x0)).clamp(0.0, 1.0) as f64;
            v = snap(min + t * (max - min));
        }
    }
    if resp.has_focus() {
        let (dec, inc, home, end) = ui.input(|i| {
            (
                i.key_pressed(egui::Key::ArrowLeft) || i.key_pressed(egui::Key::ArrowDown),
                i.key_pressed(egui::Key::ArrowRight) || i.key_pressed(egui::Key::ArrowUp),
                i.key_pressed(egui::Key::Home),
                i.key_pressed(egui::Key::End),
            )
        });
        if dec {
            v = snap(v - step);
        }
        if inc {
            v = snap(v + step);
        }
        if home {
            v = min;
        }
        if end {
            v = max;
        }
    }

    let mut changed = false;
    if v != old {
        *value = N::from_f64(v);
        changed = true;
    }

    if ui.is_rect_visible(rect) {
        let t = if max > min {
            ((value.to_f64() - min) / (max - min)) as f32
        } else {
            0.0
        };
        let cx = x0 + (x1 - x0) * t.clamp(0.0, 1.0);
        let cy = rect.center().y;
        let rail = Rect::from_min_max(
            Pos2::new(x0, cy - RAIL_H / 2.0),
            Pos2::new(x1, cy + RAIL_H / 2.0),
        );
        let painter = ui.painter();
        let pill = CornerRadius::same((RAIL_H / 2.0) as u8);
        painter.rect_filled(rail, pill, tokens.control);
        painter.rect_filled(
            Rect::from_min_max(rail.min, Pos2::new(cx, rail.max.y)),
            pill,
            tokens.accent,
        );
        let active = resp.hovered() || resp.dragged();
        let r = if active { HANDLE_R + 1.0 } else { HANDLE_R };
        // A ring in the card color separates the handle from the filled rail behind it.
        painter.circle(
            Pos2::new(cx, cy),
            r,
            tokens.accent,
            Stroke::new(2.0_f32, tokens.surface),
        );
        if resp.has_focus() {
            painter.circle_stroke(
                Pos2::new(cx, cy),
                r + 4.0,
                Stroke::new(1.5_f32, tokens.accent_text),
            );
        }
    }

    let exact = egui::DragValue::new(value)
        .range(range)
        .speed(step)
        .fixed_decimals(decimals)
        .suffix(suffix);
    let name = format!("{label}, exact value");
    changed |= crate::ui::field::number(ui, exact, &name).changed();

    resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), value.to_f64(), label));
    if changed {
        resp.mark_changed();
    }
    resp
}

pub fn page_title(ui: &mut egui::Ui, tokens: &ThemeTokens, title: &str, subtitle: &str) {
    // As tall as a row of buttons, so the title stays in place on pages that have some.
    ui.horizontal(|ui| {
        ui.set_min_height(ui.spacing().interact_size.y);
        ui.label(
            egui::RichText::new(title)
                .font(fonts::medium(ui.ctx(), tokens.px(22.0)))
                .color(tokens.text_primary),
        );
    });
    if !subtitle.is_empty() {
        muted(ui, tokens, subtitle);
    }
    ui.add_space(4.0);
}

/// Gap below the last card of a page that scrolls.
pub fn page_end(ui: &mut egui::Ui) {
    ui.add_space(12.0);
}

pub fn section_title(ui: &mut egui::Ui, tokens: &ThemeTokens, text: &str) {
    ui.label(
        egui::RichText::new(text)
            .font(fonts::medium(ui.ctx(), tokens.px(15.5)))
            .color(tokens.text_primary),
    );
}

pub fn muted(ui: &mut egui::Ui, tokens: &ThemeTokens, text: impl Into<String>) -> egui::Response {
    ui.label(
        egui::RichText::new(text)
            .size(tokens.px(13.5))
            .color(tokens.text_secondary),
    )
}

pub fn problem(ui: &mut egui::Ui, tokens: &ThemeTokens, text: impl Into<String>) {
    ui.label(
        egui::RichText::new(text)
            .size(tokens.px(13.5))
            .color(tokens.danger),
    );
}

pub fn card<R>(ui: &mut egui::Ui, tokens: &ThemeTokens, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::NONE
        .fill(tokens.surface)
        .corner_radius(CornerRadius::same(tokens.card_radius as u8))
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// Button with its own colors. Unlike `egui::Button::fill`, which freezes the fill, these
/// also change when hovered and pressed.
pub struct ColorButton {
    label: String,
    text: Color32,
    /// At rest, hovered and pressed.
    fills: [Color32; 3],
}

impl ColorButton {
    fn filled(label: String, fill: Color32, text: Color32) -> Self {
        Self {
            label,
            text,
            fills: [fill, shifted(fill, text, 0.16), shifted(fill, text, 0.26)],
        }
    }
}

impl egui::Widget for ColorButton {
    fn ui(self, ui: &mut egui::Ui) -> egui::Response {
        let before = std::sync::Arc::clone(ui.style());
        let w = &mut ui.visuals_mut().widgets;
        for (state, fill) in [&mut w.inactive, &mut w.hovered, &mut w.active]
            .into_iter()
            .zip(self.fills)
        {
            state.weak_bg_fill = fill;
            state.fg_stroke.color = self.text;
        }
        let resp = ui.button(self.label);
        ui.set_style(before);
        resp
    }
}

/// Button for the main action of a page or dialog.
pub fn primary_button(tokens: &ThemeTokens, label: impl Into<String>) -> ColorButton {
    ColorButton::filled(label.into(), tokens.accent, tokens.accent_fg)
}

/// Red-tinted button for actions that delete or stop something.
pub fn danger_button(tokens: &ThemeTokens, label: impl Into<String>) -> ColorButton {
    ColorButton {
        label: label.into(),
        text: tokens.danger_on_tint(),
        fills: [0.18, 0.26, 0.32].map(|a| blend(tokens.surface, tokens.danger, a)),
    }
}

/// One of several choices next to each other. Returns true when it is clicked.
pub fn choice(ui: &mut egui::Ui, tokens: &ThemeTokens, selected: bool, label: &str) -> bool {
    let resp = if selected {
        ui.add(ColorButton::filled(
            label.into(),
            tokens.chosen(),
            tokens.text_primary,
        ))
    } else {
        ui.button(label)
    };
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, label)
    });
    resp.clicked()
}

/// Filled red button that confirms a destructive action.
pub fn filled_danger(tokens: &ThemeTokens, label: impl Into<String>) -> ColorButton {
    let text = crate::ui::theme::best_text_on(tokens.danger);
    ColorButton::filled(label.into(), tokens.danger, text)
}

/// Heading that folds its contents in and out.
pub fn fold(ui: &mut egui::Ui, label: &str, open: bool, add: impl FnOnce(&mut egui::Ui)) {
    egui::CollapsingHeader::new(label)
        .default_open(open)
        .show_background(true)
        .show(ui, add);
}

/// Label in a fixed column, so the controls of a form line up below each other.
pub fn form_row<R>(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    label: &str,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let label_w = tokens.scaled(190.0);
    let inner = ui.horizontal(|ui| {
        let height = ui.spacing().interact_size.y;
        ui.allocate_ui_with_layout(
            Vec2::new(label_w, height),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_min_width(label_w);
                ui.add(
                    egui::Label::new(
                        egui::RichText::new(label)
                            .size(tokens.px(14.0))
                            .color(tokens.text_secondary),
                    )
                    .wrap(),
                );
            },
        );
        add(ui)
    });
    inner.inner
}

/// Text field with a Browse button that fills the rest of the row. Returns true when the
/// path changed.
pub fn path_row(ui: &mut egui::Ui, text: &mut String, hint: &str, folder: bool) -> bool {
    use crate::ui::FieldExt;
    let mut changed = false;
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.button("Browse").clicked() {
            let start = std::path::Path::new(text.trim());
            let picked = if folder {
                crate::ui::outside::pick_folder(Some(start))
            } else {
                crate::ui::outside::pick_file(None, Some(start))
            };
            if let Some(p) = picked {
                *text = p.display().to_string();
                changed = true;
            }
        }
        let field = egui::TextEdit::singleline(text)
            .field()
            .desired_width(ui.available_width())
            .hint_text(hint);
        changed |= ui.add(field).changed();
    });
    changed
}

/// Password field with a Show toggle.
pub fn secret_field(
    ui: &mut egui::Ui,
    text: &mut String,
    shown: &mut bool,
    hint: &str,
    width: f32,
) -> egui::Response {
    use crate::ui::FieldExt;
    let resp = ui.add(
        egui::TextEdit::singleline(text)
            .field()
            .password(!*shown)
            .desired_width(width)
            .hint_text(hint),
    );
    if ui.button(if *shown { "Hide" } else { "Show" }).clicked() {
        *shown = !*shown;
    }
    resp
}

/// Row of tabs with one selected. Returns true when the selection changed.
pub fn tabs<T: PartialEq + Copy>(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        // Tight enough for the settings to fit in one line at the default window size.
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().button_padding.x = 10.0;
        for (value, label) in options {
            let selected = *current == *value;
            let clicked = choice(ui, tokens, selected, label);
            if clicked && !selected {
                *current = *value;
                changed = true;
            }
        }
    });
    changed
}

/// Small filled tag, used for real properties such as a video's resolution.
pub fn tag(ui: &mut egui::Ui, tokens: &ThemeTokens, text: &str) {
    let font = egui::FontId::proportional(tokens.px(12.5));
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, tokens.text_primary);
    let size = galley.size() + Vec2::new(10.0, 4.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(
        rect,
        CornerRadius::same((tokens.control_radius * 0.4) as u8),
        blend(tokens.surface, tokens.text_primary, 0.12),
    );
    ui.painter()
        .galley(rect.min + Vec2::new(5.0, 2.0), galley, tokens.text_primary);
}

/// Text cut to one line in a cell of fixed width, so columns never run into each other.
pub fn cell(
    ui: &mut egui::Ui,
    rect: Rect,
    text: impl Into<egui::WidgetText>,
    align: egui::Align,
) -> egui::Response {
    let layout = match align {
        egui::Align::Max => egui::Layout::right_to_left(egui::Align::Center),
        _ => egui::Layout::left_to_right(egui::Align::Center),
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect).layout(layout), |ui| {
        ui.set_clip_rect(rect.intersect(ui.clip_rect()));
        ui.add(egui::Label::new(text).truncate().selectable(false))
    })
    .inner
}

/// `14:32` today, `28 Dec, 14:32` otherwise.
pub fn clock(time: i64) -> String {
    use chrono::TimeZone;
    let Some(t) = chrono::Local.timestamp_opt(time, 0).single() else {
        return String::new();
    };
    if t.date_naive() == chrono::Local::now().date_naive() {
        t.format("%H:%M").to_string()
    } else {
        t.format("%-d %b, %H:%M").to_string()
    }
}

pub fn date_time(time: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(time, 0)
        .single()
        .map(|t| t.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// Remaining time as `45s`, `12 min` or `3 h 05 min`.
pub fn remaining(until: i64) -> String {
    let left = (until - crate::services::quota::now()).max(0);
    match left {
        0..=59 => format!("{left}s"),
        60..=3599 => format!("{} min", (left + 59) / 60),
        _ => format!("{} h {:02} min", left / 3600, left % 3600 / 60),
    }
}

/// Tells screen readers what a number or drop-down list without a text of its own is for.
pub fn named(resp: egui::Response, label: &str) -> egui::Response {
    resp.ctx
        .accesskit_node_builder(resp.id, |node| node.set_label(label));
    resp
}

/// Puts the cursor in a dialog's first field when nothing else has it.
pub fn focus_first(ui: &egui::Ui, field: &egui::Response) {
    if ui.memory(|m| m.focused().is_none()) {
        field.request_focus();
    }
}

/// One row of dialog buttons from the right edge. Takes no more than a button's height.
pub fn button_row<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let layout = egui::Layout::right_to_left(egui::Align::Center);
    ui.horizontal(|ui| ui.with_layout(layout, add).inner).inner
}
