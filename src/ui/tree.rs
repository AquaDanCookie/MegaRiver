//! One row of a file tree: indentation, chevron, optional checkbox, icon, name and detail.
//! Shared by the folder picker, the upload dialog and account drives.

use crate::ui::icons::{paint_icon, IconKind};
use crate::ui::theme::{blend, ThemeTokens};
use egui::text::{LayoutJob, TextWrapping};
use egui::{CornerRadius, Pos2, Rect, Sense, Stroke, Vec2};

pub const ROW_H: f32 = 28.0;
const INDENT: f32 = 20.0;
const BOX: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Check {
    None,
    Some,
    All,
}

pub struct TreeRow<'a> {
    pub depth: usize,
    pub name: &'a str,
    pub detail: String,
    /// `None` hides the checkbox.
    pub check: Option<Check>,
    /// Whether a folder is open. `None` for files.
    pub expanded: Option<bool>,
    pub selected: bool,
    /// Tags in front of the name, such as a video's resolution.
    pub labels: &'a [String],
}

pub struct RowResponse {
    pub response: egui::Response,
    pub checkbox_clicked: bool,
    /// Rectangle of the checkbox, for tests.
    pub box_rect: Rect,
}

pub fn tree_row(
    ui: &mut egui::Ui,
    id: egui::Id,
    row: &TreeRow,
    tokens: &ThemeTokens,
) -> RowResponse {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ROW_H), Sense::hover());
    // Interacted before the checkbox so the checkbox sits on top and gets its own clicks.
    let mut resp = ui.interact(rect, id, Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::WidgetType::SelectableLabel,
            true,
            row.selected,
            row.name,
        )
    });

    let mut x = rect.left() + 6.0 + row.depth as f32 * INDENT;
    let chevron = Rect::from_min_size(Pos2::new(x, rect.center().y - 7.0), Vec2::splat(14.0));
    x += 18.0;
    let box_rect = Rect::from_min_size(Pos2::new(x, rect.center().y - BOX / 2.0), Vec2::splat(BOX));
    let mut box_hovered = false;
    let mut checkbox_clicked = false;
    if row.check.is_some() {
        let b = ui.interact(box_rect.expand(4.0), id.with("check"), Sense::click());
        (box_hovered, checkbox_clicked) = (b.hovered() || b.has_focus(), b.clicked());
        x += BOX + 8.0;
    }
    let icon_rect = Rect::from_min_size(Pos2::new(x, rect.center().y - 8.0), Vec2::splat(16.0));
    x += 16.0 + 8.0;

    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        if row.selected && (resp.hovered() || box_hovered) {
            painter.rect_filled(rect, CornerRadius::same(4), tokens.selected_hover());
        } else if row.selected {
            painter.rect_filled(rect, CornerRadius::same(4), tokens.surface_selected);
        } else if resp.hovered() || box_hovered {
            painter.rect_filled(rect, CornerRadius::same(4), tokens.surface_hover);
        }
        if resp.has_focus() {
            painter.rect_stroke(
                rect,
                CornerRadius::same(4),
                Stroke::new(1.5_f32, tokens.accent_text),
                egui::StrokeKind::Inside,
            );
        }
        if let Some(open) = row.expanded {
            let c = chevron.center();
            let s = 3.5;
            let pts = if open {
                vec![
                    Pos2::new(c.x - s, c.y - s * 0.5),
                    Pos2::new(c.x, c.y + s * 0.5),
                    Pos2::new(c.x + s, c.y - s * 0.5),
                ]
            } else {
                vec![
                    Pos2::new(c.x - s * 0.5, c.y - s),
                    Pos2::new(c.x + s * 0.5, c.y),
                    Pos2::new(c.x - s * 0.5, c.y + s),
                ]
            };
            painter.add(egui::Shape::line(
                pts,
                Stroke::new(1.6_f32, tokens.text_secondary),
            ));
        }
        if let Some(check) = row.check {
            paint_check(painter, box_rect, check, box_hovered, tokens);
        }
        if row.expanded.is_some() {
            paint_folder(painter, icon_rect, tokens.accent_text);
        } else {
            paint_icon(painter, icon_rect, IconKind::File, tokens.text_secondary);
        }

        let font = egui::TextStyle::Body.resolve(ui.style());
        let detail_galley =
            painter.layout_no_wrap(row.detail.clone(), font.clone(), tokens.text_secondary);
        let detail_x = rect.right() - 10.0 - detail_galley.size().x;
        painter.galley(
            Pos2::new(detail_x, rect.center().y - detail_galley.size().y / 2.0),
            detail_galley,
            tokens.text_secondary,
        );
        for label in row.labels {
            let g = painter.layout_no_wrap(
                label.clone(),
                egui::FontId::proportional(11.0),
                tokens.text_primary,
            );
            let size = g.size() + Vec2::new(10.0, 4.0);
            let r = Rect::from_min_size(Pos2::new(x, rect.center().y - size.y / 2.0), size);
            painter.rect_filled(
                r,
                CornerRadius::same(3),
                blend(tokens.surface, tokens.text_primary, 0.12),
            );
            painter.galley(r.min + Vec2::new(5.0, 2.0), g, tokens.text_primary);
            x += size.x + 6.0;
        }
        let name_color = if row.check == Some(Check::None) {
            tokens.text_secondary
        } else {
            tokens.text_primary
        };
        let mut job = LayoutJob::simple_singleline(row.name.to_owned(), font, name_color);
        job.wrap = TextWrapping::truncate_at_width((detail_x - 16.0 - x).max(20.0));
        let name_galley = ui.fonts(|f| f.layout_job(job));
        let elided = name_galley.elided;
        painter.galley(
            Pos2::new(x, rect.center().y - name_galley.size().y / 2.0),
            name_galley,
            name_color,
        );
        if elided {
            resp = resp.on_hover_text(row.name);
        }
    }
    RowResponse {
        response: resp,
        checkbox_clicked,
        box_rect,
    }
}

/// Solid folder: a tab on the top left and the body below it.
fn paint_folder(painter: &egui::Painter, r: Rect, color: egui::Color32) {
    let (l, rt) = (r.left(), r.right());
    let (t, b) = (r.top() + 1.5, r.bottom() - 1.5);
    let h = b - t;
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(l, t),
            Pos2::new(l + r.width() * 0.45, t + h * 0.4),
        ),
        CornerRadius::same(2),
        color,
    );
    painter.rect_filled(
        Rect::from_min_max(Pos2::new(l, t + h * 0.2), Pos2::new(rt, b)),
        CornerRadius::same(2),
        color,
    );
}

fn paint_check(
    painter: &egui::Painter,
    r: Rect,
    check: Check,
    hovered: bool,
    tokens: &ThemeTokens,
) {
    let radius = CornerRadius::same((tokens.control_radius * 0.4).clamp(3.0, 5.0) as u8);
    if check == Check::None {
        painter.rect_filled(r, radius, tokens.surface);
        let border = if hovered {
            tokens.accent_text
        } else {
            tokens.border
        };
        painter.rect_stroke(
            r,
            radius,
            Stroke::new(1.5_f32, border),
            egui::StrokeKind::Inside,
        );
        return;
    }
    let fill = if hovered {
        blend(tokens.accent, tokens.accent_fg, 0.12)
    } else {
        tokens.accent
    };
    painter.rect_filled(r, radius, fill);
    let mark = Stroke::new(2.0_f32, tokens.accent_fg);
    if check == Check::All {
        let a = Pos2::new(r.left() + r.width() * 0.25, r.top() + r.height() * 0.53);
        let b = Pos2::new(r.left() + r.width() * 0.43, r.top() + r.height() * 0.71);
        let c = Pos2::new(r.left() + r.width() * 0.76, r.top() + r.height() * 0.31);
        painter.line_segment([a, b], mark);
        painter.line_segment([b, c], mark);
    } else {
        let y = r.center().y;
        painter.line_segment(
            [
                Pos2::new(r.left() + r.width() * 0.27, y),
                Pos2::new(r.right() - r.width() * 0.27, y),
            ],
            mark,
        );
    }
}
