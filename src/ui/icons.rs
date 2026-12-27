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
}

/// Paints crisp geometric vector icons directly in egui at any DPI with consistent stroke weight.
pub fn paint_icon(painter: &Painter, rect: Rect, kind: IconKind, color: Color32) {
    let c = rect.center();
    let r = rect.width().min(rect.height()) * 0.42;
    let stroke = Stroke::new(1.75_f32, color);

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
        IconKind::Download => {
            painter.line_segment(
                [Pos2::new(c.x, c.y - r), Pos2::new(c.x, c.y + r * 0.55)],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.5, c.y + r * 0.1),
                    Pos2::new(c.x, c.y + r * 0.6),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.5, c.y + r * 0.1),
                    Pos2::new(c.x, c.y + r * 0.6),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.75, c.y + r * 0.9),
                    Pos2::new(c.x + r * 0.75, c.y + r * 0.9),
                ],
                stroke,
            );
        }
        IconKind::Upload => {
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y + r * 0.6),
                    Pos2::new(c.x, c.y - r * 0.85),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.5, c.y - r * 0.35),
                    Pos2::new(c.x, c.y - r * 0.85),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.5, c.y - r * 0.35),
                    Pos2::new(c.x, c.y - r * 0.85),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.75, c.y + r * 0.9),
                    Pos2::new(c.x + r * 0.75, c.y + r * 0.9),
                ],
                stroke,
            );
        }
        IconKind::Stream => {
            let tri = vec![
                Pos2::new(c.x - r * 0.45, c.y - r * 0.65),
                Pos2::new(c.x + r * 0.7, c.y),
                Pos2::new(c.x - r * 0.45, c.y + r * 0.65),
            ];
            painter.add(egui::Shape::closed_line(tri, stroke));
        }
        IconKind::CheckCircle => {
            painter.circle_stroke(c, r * 0.9, stroke);
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.4, c.y),
                    Pos2::new(c.x - r * 0.1, c.y + r * 0.35),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.1, c.y + r * 0.35),
                    Pos2::new(c.x + r * 0.45, c.y - r * 0.3),
                ],
                stroke,
            );
        }
        IconKind::ListAll => {
            for y in [-0.55, 0.0, 0.55] {
                painter.line_segment(
                    [
                        Pos2::new(c.x - r * 0.75, c.y + r * y),
                        Pos2::new(c.x + r * 0.75, c.y + r * y),
                    ],
                    stroke,
                );
            }
        }
        IconKind::SmartProxy => {
            // Globe: the usual symbol for network and proxy settings.
            let gr = r * 0.92;
            painter.circle_stroke(c, gr, stroke);
            let meridian: Vec<Pos2> = (0..=32)
                .map(|i| {
                    let t = i as f32 / 32.0 * std::f32::consts::TAU;
                    Pos2::new(c.x + gr * 0.42 * t.cos(), c.y + gr * t.sin())
                })
                .collect();
            painter.add(egui::Shape::closed_line(meridian, stroke));
            // Outline, meridian and equator only: latitude lines blur together at 15px.
            painter.line_segment([Pos2::new(c.x - gr, c.y), Pos2::new(c.x + gr, c.y)], stroke);
        }
        IconKind::Tools => {
            // Open-end wrench drawn as one outline: C-shaped head at the top right, handle
            // running to a rounded end at the bottom left.
            use std::f32::consts::{FRAC_PI_4, PI, TAU};
            let head = Pos2::new(c.x + r * 0.36, c.y - r * 0.36);
            let end = Pos2::new(c.x - r * 0.66, c.y + r * 0.66);
            let (r_out, r_in, half_w) = (r * 0.56, r * 0.24, r * 0.19);
            let jaw = 0.62; // half-angle of the jaw opening, centred on the top right
            let axis = (end - head).normalized();
            let axis_angle = axis.y.atan2(axis.x);
            let delta = (half_w / r_out).asin();
            let at = |center: Pos2, rad: f32, ang: f32| center + Vec2::angled(ang) * rad;

            let mut pts = Vec::new();
            arc(&mut pts, head, r_out, -FRAC_PI_4 + jaw, axis_angle - delta);
            let pa = at(head, r_out, axis_angle - delta);
            let side = pa - head - axis * (r_out * delta.cos());
            pts.push(end + side);
            let side_angle = side.y.atan2(side.x);
            // Rounded end: half circle from one side of the handle to the other.
            let sweep = if Vec2::angled(side_angle + PI / 2.0).dot(axis) > 0.0 {
                PI
            } else {
                -PI
            };
            arc(&mut pts, end, half_w, side_angle, side_angle + sweep);
            pts.push(at(head, r_out, axis_angle + delta));
            arc(
                &mut pts,
                head,
                r_out,
                axis_angle + delta,
                TAU - FRAC_PI_4 - jaw,
            );
            arc(
                &mut pts,
                head,
                r_in,
                TAU - FRAC_PI_4 - jaw,
                -FRAC_PI_4 + jaw,
            );
            painter.add(egui::Shape::closed_line(pts, stroke));
        }
        IconKind::Settings => {
            // Cog: eight trapezoid teeth around a centre hole.
            let (tip, root, teeth) = (r * 0.98, r * 0.72, 8);
            let (tip_half, root_half) = (0.2_f32, 0.31_f32);
            let step = std::f32::consts::TAU / teeth as f32;
            let mut pts = Vec::new();
            for i in 0..teeth {
                let a0 = i as f32 * step;
                pts.push(c + Vec2::angled(a0 - root_half) * root);
                pts.push(c + Vec2::angled(a0 - tip_half) * tip);
                pts.push(c + Vec2::angled(a0 + tip_half) * tip);
                pts.push(c + Vec2::angled(a0 + root_half) * root);
                arc(&mut pts, c, root, a0 + root_half, a0 + step - root_half);
            }
            painter.add(egui::Shape::closed_line(pts, stroke));
            painter.circle_stroke(c, r * 0.3, stroke);
        }
        IconKind::Plus => {
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.75, c.y),
                    Pos2::new(c.x + r * 0.75, c.y),
                ],
                stroke,
            );
            painter.line_segment(
                [
                    Pos2::new(c.x, c.y - r * 0.75),
                    Pos2::new(c.x, c.y + r * 0.75),
                ],
                stroke,
            );
        }
        IconKind::Pause => {
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.35, c.y - r * 0.65),
                    Pos2::new(c.x - r * 0.35, c.y + r * 0.65),
                ],
                Stroke::new(2.2_f32, color),
            );
            painter.line_segment(
                [
                    Pos2::new(c.x + r * 0.35, c.y - r * 0.65),
                    Pos2::new(c.x + r * 0.35, c.y + r * 0.65),
                ],
                Stroke::new(2.2_f32, color),
            );
        }
        IconKind::Play => {
            let tri = vec![
                Pos2::new(c.x - r * 0.4, c.y - r * 0.65),
                Pos2::new(c.x + r * 0.65, c.y),
                Pos2::new(c.x - r * 0.4, c.y + r * 0.65),
            ];
            painter.add(egui::Shape::convex_polygon(tri, color, Stroke::NONE));
        }
        IconKind::Trash => {
            // Lid with a handle, and a bin that narrows towards the bottom with two ribs.
            let lid_y = c.y - r * 0.55;
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.85, lid_y),
                    Pos2::new(c.x + r * 0.85, lid_y),
                ],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.3, lid_y),
                    Pos2::new(c.x - r * 0.3, c.y - r * 0.85),
                    Pos2::new(c.x + r * 0.3, c.y - r * 0.85),
                    Pos2::new(c.x + r * 0.3, lid_y),
                ],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.62, lid_y),
                    Pos2::new(c.x - r * 0.48, c.y + r * 0.9),
                    Pos2::new(c.x + r * 0.48, c.y + r * 0.9),
                    Pos2::new(c.x + r * 0.62, lid_y),
                ],
                stroke,
            ));
            for x in [-0.18_f32, 0.18] {
                painter.line_segment(
                    [
                        Pos2::new(c.x + r * x, c.y - r * 0.2),
                        Pos2::new(c.x + r * x, c.y + r * 0.55),
                    ],
                    stroke,
                );
            }
        }
        IconKind::File => {
            // Page with the top-right corner folded over.
            let (l, rt, t, b) = (c.x - r * 0.6, c.x + r * 0.6, c.y - r * 0.85, c.y + r * 0.85);
            let fold = r * 0.42;
            painter.add(egui::Shape::closed_line(
                vec![
                    Pos2::new(l, t),
                    Pos2::new(rt - fold, t),
                    Pos2::new(rt, t + fold),
                    Pos2::new(rt, b),
                    Pos2::new(l, b),
                ],
                stroke,
            ));
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(rt - fold, t),
                    Pos2::new(rt - fold, t + fold),
                    Pos2::new(rt, t + fold),
                ],
                stroke,
            ));
        }
        IconKind::Folder => {
            // One outline: a tab on the top left, then the folder body.
            let (l, rt) = (c.x - r * 0.9, c.x + r * 0.9);
            let (tab_top, body_top, b) = (c.y - r * 0.7, c.y - r * 0.4, c.y + r * 0.7);
            painter.add(egui::Shape::closed_line(
                vec![
                    Pos2::new(l, b),
                    Pos2::new(l, tab_top),
                    Pos2::new(c.x - r * 0.2, tab_top),
                    Pos2::new(c.x + r * 0.05, body_top),
                    Pos2::new(rt, body_top),
                    Pos2::new(rt, b),
                ],
                stroke,
            ));
        }
        IconKind::ChevronUp | IconKind::ChevronDown => {
            let d = if kind == IconKind::ChevronUp {
                1.0
            } else {
                -1.0
            };
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.65, c.y + d * r * 0.32),
                    Pos2::new(c.x, c.y - d * r * 0.33),
                    Pos2::new(c.x + r * 0.65, c.y + d * r * 0.32),
                ],
                stroke,
            ));
        }
        IconKind::MoveTop | IconKind::MoveBottom => {
            // Chevron pointing at a bar: "all the way to the top/bottom".
            let d = if kind == IconKind::MoveTop { 1.0 } else { -1.0 };
            painter.line_segment(
                [
                    Pos2::new(c.x - r * 0.7, c.y - d * r * 0.72),
                    Pos2::new(c.x + r * 0.7, c.y - d * r * 0.72),
                ],
                stroke,
            );
            painter.add(egui::Shape::line(
                vec![
                    Pos2::new(c.x - r * 0.6, c.y + d * r * 0.6),
                    Pos2::new(c.x, c.y - d * r * 0.05),
                    Pos2::new(c.x + r * 0.6, c.y + d * r * 0.6),
                ],
                stroke,
            ));
        }
        IconKind::History => {
            painter.circle_stroke(c, r * 0.95, stroke);
            painter.line_segment([c, Pos2::new(c.x, c.y - r * 0.6)], stroke);
            painter.line_segment([c, Pos2::new(c.x + r * 0.45, c.y + r * 0.2)], stroke);
        }
        IconKind::Accounts => {
            painter.circle_stroke(Pos2::new(c.x, c.y - r * 0.45), r * 0.42, stroke);
            let shoulders: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let a = std::f32::consts::PI * (1.0 + i as f32 / 12.0);
                    Pos2::new(c.x + r * 0.85 * a.cos(), c.y + r * 0.95 + r * 0.8 * a.sin())
                })
                .collect();
            painter.add(egui::Shape::line(shoulders, stroke));
        }
        IconKind::Reconnect => {
            // Two plugs pulled apart: the connection is dropped and made again.
            for side in [-1.0, 1.0] {
                painter.line_segment(
                    [
                        Pos2::new(c.x + side * r, c.y),
                        Pos2::new(c.x + side * r * 0.45, c.y),
                    ],
                    stroke,
                );
                painter.line_segment(
                    [
                        Pos2::new(c.x + side * r * 0.4, c.y - r * 0.55),
                        Pos2::new(c.x + side * r * 0.4, c.y + r * 0.55),
                    ],
                    stroke,
                );
            }
        }
        IconKind::Retry => {
            // Clockwise refresh arrow: an arc open at the top right, arrowhead at its end
            // pointing the way it turns.
            let rad = r * 0.72;
            let (a0, a1) = (0.0_f32, std::f32::consts::TAU - 1.0);
            let mut pts = Vec::new();
            arc(&mut pts, c, rad, a0, a1);
            painter.add(egui::Shape::line(pts, stroke));
            let tip = c + Vec2::angled(a1) * rad;
            let dir = Vec2::new(-a1.sin(), a1.cos());
            let side = Vec2::new(-dir.y, dir.x);
            let h = r * 0.42;
            painter.add(egui::Shape::line(
                vec![tip + (side - dir) * h, tip, tip + (-side - dir) * h],
                stroke,
            ));
        }
        IconKind::Sun => {
            // Small disc and long separated rays, so it can't be mistaken for the cog.
            painter.circle_stroke(c, r * 0.36, stroke);
            for i in 0..8 {
                let dir = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
                painter.line_segment([c + dir * (r * 0.62), c + dir * (r * 0.98)], stroke);
            }
        }
        IconKind::Moon => {
            painter.circle_stroke(c, r * 0.72, stroke);
            painter.circle_filled(Pos2::new(c.x + r * 0.3, c.y - r * 0.2), r * 0.45, color);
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
    }
}

pub fn icon_widget(ui: &mut egui::Ui, size: f32, kind: IconKind, color: Color32) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    if ui.is_rect_visible(rect) {
        paint_icon(ui.painter(), rect, kind, color);
    }
    response
}

/// Appends points along a circular arc from angle `a0` to `a1` (radians, either direction).
fn arc(pts: &mut Vec<Pos2>, center: Pos2, radius: f32, a0: f32, a1: f32) {
    let steps = (((a1 - a0).abs() / 0.12).ceil() as usize).max(2);
    for i in 0..=steps {
        let t = a0 + (a1 - a0) * i as f32 / steps as f32;
        pts.push(center + Vec2::angled(t) * radius);
    }
}
