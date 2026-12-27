//! MegaRiver draws its own window chrome (the native decorations are turned off in
//! main.rs). The compositor still does the actual moving and resizing: we only tell it
//! when a drag or edge-resize starts, so snapping and tiling keep working.

use crate::ui::icons::{paint_icon, IconKind};
use crate::ui::theme::ThemeTokens;
use egui::{
    Color32, CornerRadius, CursorIcon, Id, LayerId, Order, Pos2, Rect, ResizeDirection, Sense,
    Stroke, Vec2, ViewportCommand,
};

pub const TITLE_BAR_HEIGHT: f32 = 36.0;
const CONTROL_WIDTH: f32 = 46.0;
/// Fixed rather than `tokens.danger`: the dark theme's danger red is too light for a white
/// glyph (about 2.9:1). This one gives white 5.6:1 in both themes.
const CLOSE_HOVER: Color32 = Color32::from_rgb(196, 43, 28);
/// How far inside the window edge a press starts a resize.
const RESIZE_GRAB: f32 = 6.0;
/// Transparent ring left around the app when not maximized. With fractional display
/// scaling (e.g. 1.175) the window edge falls between physical pixels, and KWin bleeds
/// that edge into a column it does not repaint while the window moves. If that column
/// is opaque it leaves a trail of lines behind the window; a transparent ring makes the
/// bleed invisible. Same reason KWin's own decorations end in a transparent shadow.
const OUTER_INSET: i8 = 2;

fn is_maximized(ctx: &egui::Context) -> bool {
    ctx.input(|i| {
        i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false)
    })
}

/// Radius of the window's outer corners: the card radius, or square when maximized so
/// the window meets the screen edges. The window is transparent (main.rs), so each panel
/// rounds the corner it owns and the area outside the curve shows the desktop.
pub fn window_radius(ctx: &egui::Context, tokens: &ThemeTokens) -> u8 {
    if is_maximized(ctx) {
        0
    } else {
        tokens.card_radius as u8
    }
}

fn inset(ctx: &egui::Context) -> i8 {
    if is_maximized(ctx) {
        0
    } else {
        OUTER_INSET
    }
}

/// The rect the app is drawn in: the window minus the transparent ring.
fn app_rect(ctx: &egui::Context) -> Rect {
    ctx.screen_rect().shrink(inset(ctx) as f32)
}

/// Root panel that every other panel is placed inside (via `show_inside`). It paints one
/// rounded background under all of them, so the hairline seams between panels at
/// fractional scales show the app background instead of the desktop.
pub fn show_root<R>(
    ctx: &egui::Context,
    tokens: &ThemeTokens,
    add_contents: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::CentralPanel::default()
        .frame(egui::Frame::NONE)
        .show(ctx, |ui| {
            let rect = app_rect(ctx);
            ui.painter()
                .rect_filled(rect, window_radius(ctx, tokens), tokens.bg);
            // An explicit child bounded and clipped to the inset rect. A Frame margin alone
            // let nested panels size themselves past the bottom inset.
            let mut inner = ui.new_child(egui::UiBuilder::new().max_rect(rect));
            inner.set_clip_rect(rect);
            add_contents(&mut inner)
        })
        .inner
}

/// The space left for the main content after the title bar and side panels. A side panel
/// whose content overflows grows the root `Ui` past the window, and `CentralPanel`
/// would follow it (and its rounded corner would be cut off), so clamp to the app rect.
pub fn content_ui(root: &mut egui::Ui) -> egui::Ui {
    let rect = root
        .available_rect_before_wrap()
        .intersect(app_rect(root.ctx()));
    root.new_child(egui::UiBuilder::new().max_rect(rect))
}

/// Rounding for a panel that touches the given window corners.
pub fn outer_corners(
    ctx: &egui::Context,
    tokens: &ThemeTokens,
    nw: bool,
    ne: bool,
    sw: bool,
    se: bool,
) -> CornerRadius {
    let r = window_radius(ctx, tokens);
    let pick = |on: bool| if on { r } else { 0 };
    CornerRadius {
        nw: pick(nw),
        ne: pick(ne),
        sw: pick(sw),
        se: pick(se),
    }
}

fn hide_id(name: &str) -> Id {
    Id::new(("window_hide", name))
}

/// Makes the minimize button hide the window instead of minimizing it.
pub fn set_minimize_hides(ctx: &egui::Context, on: bool) {
    ctx.data_mut(|d| d.insert_temp(hide_id("on_minimize"), on));
}

/// Whether the minimize button asked to hide the window since the last call.
pub fn take_hide_request(ctx: &egui::Context) -> bool {
    ctx.data_mut(|d| d.remove_temp::<bool>(hide_id("request")))
        .unwrap_or(false)
}

pub fn show_title_bar(parent: &mut egui::Ui, title: &str, tokens: &ThemeTokens) {
    let ctx = &parent.ctx().clone();
    let maximized = is_maximized(ctx);

    egui::TopBottomPanel::top("megariver_title_bar")
        .exact_height(TITLE_BAR_HEIGHT)
        .frame(
            egui::Frame::NONE
                .fill(tokens.sidebar_bg)
                .corner_radius(outer_corners(ctx, tokens, true, true, false, false)),
        )
        .show_inside(parent, |ui| {
            let bar = ui.max_rect();
            let close_corner = outer_corners(ctx, tokens, false, true, false, false);

            // The whole bar is the drag handle; buttons added afterwards sit on top of it.
            let drag = ui.interact(bar, Id::new("title_bar_drag"), Sense::click_and_drag());
            if drag.double_clicked() {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            } else if drag.drag_started_by(egui::PointerButton::Primary) {
                ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                hand_pointer_to_compositor(ctx);
            }

            ui.painter().text(
                Pos2::new(bar.left() + 14.0, bar.center().y),
                egui::Align2::LEFT_CENTER,
                title,
                egui::FontId::proportional(12.5),
                tokens.text_secondary,
            );

            let mut x = bar.right();
            let mut next_slot = || {
                x -= CONTROL_WIDTH;
                Rect::from_min_size(
                    Pos2::new(x, bar.top()),
                    Vec2::new(CONTROL_WIDTH, bar.height()),
                )
            };

            if window_button(
                ui,
                next_slot(),
                IconKind::WindowClose,
                "Close",
                tokens,
                Some(CLOSE_HOVER),
                close_corner,
            )
            .clicked()
            {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            let (max_icon, max_tip) = if maximized {
                (IconKind::WindowRestore, "Restore")
            } else {
                (IconKind::WindowMaximize, "Maximize")
            };
            if window_button(
                ui,
                next_slot(),
                max_icon,
                max_tip,
                tokens,
                None,
                CornerRadius::ZERO,
            )
            .clicked()
            {
                ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
            }
            if window_button(
                ui,
                next_slot(),
                IconKind::WindowMinimize,
                "Minimize",
                tokens,
                None,
                CornerRadius::ZERO,
            )
            .clicked()
            {
                let hides = ctx.data(|d| d.get_temp::<bool>(hide_id("on_minimize")));
                if hides == Some(true) {
                    ctx.data_mut(|d| d.insert_temp(hide_id("request"), true));
                    ctx.request_repaint();
                } else {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
                }
            }
        });
}

fn window_button(
    ui: &mut egui::Ui,
    rect: Rect,
    icon: IconKind,
    label: &str,
    tokens: &ThemeTokens,
    hover_fill: Option<Color32>,
    // The close button sits in the rounded top-right corner; its hover fill must follow it.
    corners: CornerRadius,
) -> egui::Response {
    let resp = ui
        .interact(rect, Id::new(("window_control", label)), Sense::click())
        .on_hover_text(label);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));

    let mut glyph = tokens.text_secondary;
    if resp.hovered() || resp.has_focus() {
        let fill = hover_fill.unwrap_or(tokens.surface_hover);
        ui.painter().rect_filled(rect, corners, fill);
        glyph = if hover_fill.is_some() {
            Color32::WHITE
        } else {
            tokens.text_primary
        };
    }
    paint_icon(
        ui.painter(),
        Rect::from_center_size(rect.center(), Vec2::splat(14.0)),
        icon,
        glyph,
    );
    resp
}

/// Call after all panels so the resize cursor wins over whatever widget sits at the edge.
pub fn handle_resize_edges(ctx: &egui::Context) {
    if is_maximized(ctx) {
        return;
    }
    // Measured from the real window edge, so the transparent ring is grabbable too.
    let screen = ctx.screen_rect();
    let (hover, pressed) = ctx.input(|i| (i.pointer.hover_pos(), i.pointer.primary_pressed()));
    let Some(pos) = hover else { return };

    let grab = RESIZE_GRAB + OUTER_INSET as f32;
    let left = pos.x - screen.left() <= grab;
    let right = screen.right() - pos.x <= grab;
    let top = pos.y - screen.top() <= grab;
    let bottom = screen.bottom() - pos.y <= grab;

    let (dir, cursor) = match (left, right, top, bottom) {
        (true, _, true, _) => (ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest),
        (_, true, true, _) => (ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast),
        (true, _, _, true) => (ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest),
        (_, true, _, true) => (ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast),
        (true, ..) => (ResizeDirection::West, CursorIcon::ResizeWest),
        (_, true, ..) => (ResizeDirection::East, CursorIcon::ResizeEast),
        (_, _, true, _) => (ResizeDirection::North, CursorIcon::ResizeNorth),
        (_, _, _, true) => (ResizeDirection::South, CursorIcon::ResizeSouth),
        _ => return,
    };

    ctx.set_cursor_icon(cursor);
    if pressed {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
        hand_pointer_to_compositor(ctx);
    }
}

fn release_pending_id() -> Id {
    Id::new("megariver_pointer_release_pending")
}

/// After StartDrag/BeginResize the compositor owns the pointer and receives the button
/// release, so egui never sees it. egui then thinks the button is still held: the title
/// bar stays "dragged", and egui hovers nothing else while a button is down, so the close
/// button stopped turning red after moving the window. End the drag now and queue a
/// release for the next frame (fed in by `inject_pending_release`).
fn hand_pointer_to_compositor(ctx: &egui::Context) {
    ctx.stop_dragging();
    ctx.data_mut(|d| d.insert_temp(release_pending_id(), true));
}

/// Call from `eframe::App::raw_input_hook`. Adds the release the compositor swallowed.
/// The pointer first jumps far outside the window so the release can never count as a
/// click (two quick ones on the title bar would toggle maximize), then is marked gone;
/// the next real mouse movement restores hover as normal.
pub fn inject_pending_release(ctx: &egui::Context, raw: &mut egui::RawInput) {
    let pending = ctx.data_mut(|d| d.remove_temp::<bool>(release_pending_id()));
    if pending != Some(true) {
        return;
    }
    let away = Pos2::new(-10_000.0, -10_000.0);
    let release = egui::Event::PointerButton {
        pos: away,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: raw.modifiers,
    };
    raw.events.splice(
        0..0,
        [
            egui::Event::PointerMoved(away),
            release,
            egui::Event::PointerGone,
        ],
    );
}

/// A hairline around the window so it stays distinct from same-colored windows behind it.
/// Drawn over the outer edge of the panels themselves (Inside stroke on the app rect),
/// so there is no space between border and content.
pub fn paint_window_border(ctx: &egui::Context, tokens: &ThemeTokens) {
    if is_maximized(ctx) {
        return;
    }
    ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("window_border")))
        .rect_stroke(
            app_rect(ctx),
            window_radius(ctx, tokens),
            Stroke::new(1.0_f32, tokens.border),
            egui::StrokeKind::Inside,
        );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::UiCustomization;
    use egui::epaint::{RectShape, Shape};
    use egui::{Event, PointerButton, RawInput};

    fn has_fill(shapes: &[egui::epaint::ClippedShape], color: Color32) -> bool {
        fn walk(s: &Shape, color: Color32) -> bool {
            match s {
                Shape::Vec(v) => v.iter().any(|s| walk(s, color)),
                Shape::Rect(RectShape { fill, .. }) => *fill == color,
                _ => false,
            }
        }
        shapes.iter().any(|c| walk(&c.shape, color))
    }

    /// On Wayland, dragging the title bar hands the pointer to the compositor, and the
    /// button release goes to the compositor, not to us. egui then still believed the
    /// title bar was being dragged, and while something is dragged nothing else is
    /// hovered, so the close button stopped turning red after moving the window.
    #[test]
    fn close_button_hovers_after_window_move() {
        let cfg = UiCustomization::default();
        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 600.0));
        let frame = |events: Vec<Event>| {
            let mut raw = RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            // eframe calls App::raw_input_hook before every frame.
            inject_pending_release(&ctx, &mut raw);
            ctx.run(raw, |ctx| {
                let tokens = ThemeTokens::from_customization(&cfg);
                tokens.apply_to_egui(ctx, &cfg);
                show_root(ctx, &tokens, |root| {
                    show_title_bar(root, "MegaRiver", &tokens);
                });
            })
        };
        let press = |pos: Pos2, pressed: bool| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        let close = Pos2::new(900.0 - CONTROL_WIDTH / 2.0 - 2.0, 20.0);

        frame(vec![]);
        // Sanity: hovering close normally shows the red fill.
        frame(vec![Event::PointerMoved(close)]);
        assert!(
            has_fill(&frame(vec![]).shapes, CLOSE_HOVER),
            "no hover before the move"
        );

        // Press on the empty title bar and drag: the app asks the compositor to move.
        let start = Pos2::new(300.0, 20.0);
        frame(vec![Event::PointerMoved(start), press(start, true)]);
        frame(vec![Event::PointerMoved(Pos2::new(330.0, 22.0))]);
        frame(vec![Event::PointerMoved(Pos2::new(360.0, 24.0))]);
        // No release arrives (the compositor took it). Pointer comes back over close.
        frame(vec![Event::PointerMoved(close)]);
        let out = frame(vec![]);
        assert!(
            has_fill(&out.shapes, CLOSE_HOVER),
            "close button not hovered after a move"
        );

        // And the swallowed release must not have counted as a click: a second quick move
        // must not read as a double-click on the title bar (which would toggle maximize).
        frame(vec![Event::PointerMoved(start), press(start, true)]);
        frame(vec![Event::PointerMoved(Pos2::new(330.0, 22.0))]);
        frame(vec![Event::PointerMoved(Pos2::new(360.0, 24.0))]);
        let cmds = frame(vec![]).viewport_output;
        let toggled = cmds.values().any(|v| {
            v.commands
                .iter()
                .any(|c| matches!(c, ViewportCommand::Maximized(_)))
        });
        assert!(!toggled, "two window moves were treated as a double-click");
    }
}
