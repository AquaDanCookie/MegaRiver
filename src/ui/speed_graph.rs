use crate::ui::theme::ThemeTokens;
use egui::{Pos2, Sense, Stroke, Vec2};
use std::collections::VecDeque;

/// Renders a compact sparkline answering: aggregate transfer speed over the last 60 seconds.
pub fn show_speed_sparkline(ui: &mut egui::Ui, history: &VecDeque<u64>, tokens: &ThemeTokens) {
    let desired = Vec2::new(ui.available_width(), 38.0);
    let (rect, _) = ui.allocate_exact_size(desired, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }

    let painter = ui.painter();
    painter.rect_filled(rect, tokens.control_radius, tokens.bg);
    painter.rect_stroke(
        rect,
        tokens.control_radius,
        Stroke::new(1.0_f32, tokens.border),
        egui::StrokeKind::Inside,
    );

    if history.len() < 2 {
        return;
    }

    let max_val = history.iter().copied().max().unwrap_or(0).max(1024);
    let inner = rect.shrink2(Vec2::new(4.0, 5.0));
    let n = history.len();
    let step_x = inner.width() / (n - 1) as f32;

    let mut points = Vec::with_capacity(n);
    for (idx, &val) in history.iter().enumerate() {
        let ratio = (val as f64 / max_val as f64).clamp(0.0, 1.0) as f32;
        let x = inner.left() + idx as f32 * step_x;
        let y = inner.bottom() - ratio * inner.height();
        points.push(Pos2::new(x, y));
    }

    // Subtle baseline when idle; crisp accent stroke when traffic flows.
    let stroke_color = if history.iter().any(|&v| v > 0) {
        tokens.accent
    } else {
        tokens.border
    };
    painter.add(egui::Shape::line(
        points,
        Stroke::new(1.6_f32, stroke_color),
    ));
}
