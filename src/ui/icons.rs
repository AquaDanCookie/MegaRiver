use egui::{Color32, Painter, Pos2, Rect, Stroke, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconKind {
    RiverMark,
    Download,
    Upload,
    Stream,
    CheckCircle,
    ListAll,
    SmartProxy,
    Tools,
    Settings,
    Plus,
    Pause,
    Play,
    Trash,
    Folder,
    File,
    Sun,
    Moon,
    WindowMinimize,
    WindowMaximize,
    WindowRestore,
    WindowClose,
    ChevronUp,
    ChevronDown,
    MoveTop,
    MoveBottom,
    Retry,
    History,
    Accounts,
    Reconnect,
    Close,
}

impl IconKind {
    /// Character in the icon font. `None` for icons drawn as shapes.
    fn glyph(self) -> Option<char> {
        Some(match self {
            Self::Download => '\u{f090}',
            Self::Upload => '\u{f09b}',
            Self::Stream => '\u{e1c4}',
            Self::CheckCircle => '\u{e86c}',
            Self::ListAll => '\u{e8e9}',
            Self::SmartProxy => '\u{e80b}',
            Self::Tools => '\u{e869}',
            Self::Settings => '\u{e8b8}',
            Self::Plus => '\u{e145}',
            Self::Pause => '\u{e034}',
            Self::Play => '\u{e037}',
            Self::Trash => '\u{e872}',
            Self::Folder => '\u{e2c7}',
            Self::File => '\u{e24d}',
            Self::Sun => '\u{e518}',
            Self::Moon => '\u{e51c}',
            Self::Retry => '\u{e5d5}',
            Self::History => '\u{e924}',
            Self::Accounts => '\u{e7ef}',
            Self::Reconnect => '\u{e63c}',
            Self::Close => '\u{e5cd}',
            _ => return None,
        })
    }
}

/// Paints an icon in the square `rect`: solid shapes, sharp at any display scale.
pub fn paint_icon(painter: &Painter, rect: Rect, kind: IconKind, color: Color32) {
    if let Some(glyph) = kind.glyph() {
        if let Some(font) = crate::ui::fonts::icons(painter.ctx(), rect.height()) {
            let middle = egui::Align2::CENTER_CENTER;
            painter.text(rect.center(), middle, glyph, font, color);
        }
        return;
    }
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.42;
    match kind {
        IconKind::RiverMark => {
            // Two calm horizontal wave curves forming MegaRiver's geometric brand motif.
            let draw_wave = |y_off: f32, w_stroke: Stroke| {
                let pts = [
                    Pos2::new(c.x - r, c.y + y_off),
                    Pos2::new(c.x - r * 0.35, c.y + y_off - r * 0.32),
                    Pos2::new(c.x + r * 0.35, c.y + y_off + r * 0.32),
                    Pos2::new(c.x + r, c.y + y_off),
                ];
                painter.add(egui::Shape::line(pts.to_vec(), w_stroke));
            };
            draw_wave(-r * 0.28, Stroke::new(2.2_f32, color));
            draw_wave(r * 0.28, Stroke::new(2.2_f32, color));
        }
        IconKind::ChevronUp | IconKind::ChevronDown => {
            let up = kind == IconKind::ChevronUp;
            triangle(painter, c, r, if up { -1.0 } else { 1.0 }, color);
        }
        IconKind::MoveTop | IconKind::MoveBottom => {
            // Triangle pointing at a bar: all the way to the top or bottom.
            let d = if kind == IconKind::MoveTop { -1.0 } else { 1.0 };
            let bar = Rect::from_center_size(
                Pos2::new(c.x, c.y + d * r * 0.78),
                Vec2::new(r * 1.6, r * 0.3),
            );
            painter.rect_filled(bar, r * 0.15, color);
            triangle(painter, Pos2::new(c.x, c.y - d * r * 0.15), r, d, color);
        }
        // Window controls use a lighter stroke so they read as chrome, not content.
        IconKind::WindowMinimize => {
            let s = Stroke::new(1.2_f32, color);
            painter.line_segment(
                [Pos2::new(c.x - r * 0.8, c.y), Pos2::new(c.x + r * 0.8, c.y)],
                s,
            );
        }
        IconKind::WindowMaximize => {
            let s = Stroke::new(1.2_f32, color);
            let sq = Rect::from_center_size(c, Vec2::splat(r * 1.6));
            painter.rect_stroke(sq, 2.0, s, egui::StrokeKind::Inside);
        }
        IconKind::WindowRestore => {
            // Two rounded squares: the front one bottom-left, and only the top and right
            // edges of the one behind it, with a small gap where it passes behind.
            let s = Stroke::new(1.2_f32, color);
            // Slightly larger than the maximize square so each part stays legible.
            let total = r * 1.85;
            let off = (total * 0.26).round().max(2.0);
            let side = total - off;
            let bounds = Rect::from_center_size(c, Vec2::splat(total));
            let front = Rect::from_min_size(
                Pos2::new(bounds.left(), bounds.top() + off),
                Vec2::splat(side),
            );
            let back = Rect::from_min_size(
                Pos2::new(bounds.left() + off, bounds.top()),
                Vec2::splat(side),
            );
            painter.rect_stroke(front, 2.0, s, egui::StrokeKind::Inside);
            let gap = 1.5;
            let above = Rect::from_min_max(
                Pos2::new(back.left() - 1.0, back.top() - 1.0),
                Pos2::new(back.right() + 1.0, front.top() - gap),
            );
            let right = Rect::from_min_max(
                Pos2::new(front.right() + gap, back.top() - 1.0),
                Pos2::new(back.right() + 1.0, back.bottom() + 1.0),
            );
            for clip in [above, right] {
                painter
                    .with_clip_rect(clip)
                    .rect_stroke(back, 2.0, s, egui::StrokeKind::Inside);
            }
        }
        IconKind::WindowClose => {
            let s = Stroke::new(1.2_f32, color);
            let d = r * 0.75;
            painter.line_segment(
                [Pos2::new(c.x - d, c.y - d), Pos2::new(c.x + d, c.y + d)],
                s,
            );
            painter.line_segment(
                [Pos2::new(c.x + d, c.y - d), Pos2::new(c.x - d, c.y + d)],
                s,
            );
        }
        _ => {}
    }
}

/// Solid triangle pointing down (`d` = 1) or up (`d` = -1).
fn triangle(painter: &Painter, c: Pos2, r: f32, d: f32, color: Color32) {
    let mut points = vec![
        Pos2::new(c.x - r * 0.75, c.y - d * r * 0.4),
        Pos2::new(c.x + r * 0.75, c.y - d * r * 0.4),
        Pos2::new(c.x, c.y + d * r * 0.45),
    ];
    // egui expects clockwise points.
    if d < 0.0 {
        points.reverse();
    }
    painter.add(egui::Shape::convex_polygon(points, color, Stroke::NONE));
}

pub fn icon_widget(ui: &mut egui::Ui, size: f32, kind: IconKind, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_icon(ui.painter(), rect, kind, color);
    }
    response
}

/// Square button with an icon. `tooltip` is also its name for screen readers.
pub fn icon_button(
    ui: &mut egui::Ui,
    icon: IconKind,
    tooltip: &str,
    tokens: &crate::ui::theme::ThemeTokens,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(30.0), egui::Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, tooltip));
    if resp.has_focus() {
        ui.painter().rect_stroke(
            rect,
            egui::CornerRadius::same(tokens.control_radius as u8),
            Stroke::new(1.5_f32, tokens.accent_text),
            egui::StrokeKind::Inside,
        );
    }
    if resp.hovered() {
        ui.painter().rect_filled(
            rect,
            egui::CornerRadius::same(tokens.control_radius as u8),
            tokens.control_hover,
        );
    }
    paint_icon(
        ui.painter(),
        egui::Rect::from_center_size(rect.center(), Vec2::splat(20.0)),
        icon,
        tokens.text_secondary,
    );
    resp.on_hover_text(tooltip)
}
