use crate::ui::theme::{blend, ThemeTokens};
use egui::{CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};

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
    // Same height as other controls so a checkbox sits level with buttons beside it.
    let height = galley.size().y.max(BOX).max(ui.spacing().interact_size.y);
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

    let fill = blend(tokens.surface, tokens.accent, t);
    let border = if t > 0.5 {
        tokens.accent
    } else if hovered {
        tokens.accent_text
    } else {
        tokens.border
    };
    let painter = ui.painter();
    painter.rect_filled(box_rect, radius, fill);
    if t < 1.0 {
        painter.rect_stroke(
            box_rect,
            radius,
            Stroke::new(1.5_f32, border),
            egui::StrokeKind::Inside,
        );
    }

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
        painter.rect_filled(rail, pill, tokens.border);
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

    let number = ui.add(
        egui::DragValue::new(value)
            .range(range)
            .speed(step)
            .fixed_decimals(decimals)
            .suffix(suffix),
    );
    changed |= number.changed();

    resp.widget_info(|| egui::WidgetInfo::slider(ui.is_enabled(), value.to_f64(), label));
    if changed {
        resp.mark_changed();
    }
    resp
}
