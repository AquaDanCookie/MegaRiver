//! Text and number fields with a right-click menu, which egui does not have.

use crate::ui::theme::FIELD_MARGIN;
use egui::text::{CCursor, CCursorRange};
use egui::text_edit::TextEditState;
use egui::{Button, Id, Response, TextEdit, Ui, ViewportCommand, Widget, WidgetText};

/// Text field with the app's margin and a Cut, Copy, Paste and Select All menu.
///
/// egui hardcodes a 4x2 px text margin on every `TextEdit`, which leaves typed text
/// pressed against the border. The margin here lines fields up with the buttons beside them.
#[must_use = "add it with `ui.add`"]
pub struct Field<'t> {
    edit: TextEdit<'t>,
    password: bool,
}

pub trait FieldExt<'t> {
    fn field(self) -> Field<'t>;
}

impl<'t> FieldExt<'t> for TextEdit<'t> {
    fn field(self) -> Field<'t> {
        Field {
            edit: self.margin(FIELD_MARGIN),
            password: false,
        }
    }
}

impl Field<'_> {
    pub fn desired_width(mut self, width: f32) -> Self {
        self.edit = self.edit.desired_width(width);
        self
    }

    pub fn desired_rows(mut self, rows: usize) -> Self {
        self.edit = self.edit.desired_rows(rows);
        self
    }

    pub fn hint_text(mut self, hint: impl Into<WidgetText>) -> Self {
        self.edit = self.edit.hint_text(hint);
        self
    }

    pub fn password(mut self, hidden: bool) -> Self {
        self.edit = self.edit.password(hidden);
        self.password = hidden;
        self
    }
}

impl Widget for Field<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let out = self.edit.show(ui);
        let (resp, mut state) = (out.response, out.state);
        let id = resp.id;

        // egui moves the cursor on every mouse press, so a right click on selected text
        // would drop the selection the menu is about to act on.
        let before = id.with("selection");
        if resp.hovered() && ui.input(|i| i.pointer.secondary_pressed()) {
            let old = ui.data(|d| d.get_temp::<CCursorRange>(before));
            let now = state.cursor.char_range();
            if let (Some(old), Some(now)) = (old, now) {
                let [start, end] = old.sorted();
                if start != end && (start.index..=end.index).contains(&now.primary.index) {
                    state.cursor.set_char_range(Some(old));
                    state.clone().store(ui.ctx(), id);
                }
            }
        }
        let selection = state.cursor.char_range();
        // Asked outside the closure: egui locks itself up when both need its state.
        let focused = resp.has_focus();
        ui.data_mut(|d| match selection.filter(|_| focused) {
            Some(range) => d.insert_temp(before, range),
            None => d.remove::<CCursorRange>(before),
        });

        let selected = selection.is_some_and(|s| s.primary.index != s.secondary.index);
        let length = out.galley.text().chars().count();
        let readable = selected && !self.password;
        resp.context_menu(|ui| {
            menu_open(ui);
            if entry(ui, "Cut", "Ctrl+X", readable) {
                send(ui, id, ViewportCommand::RequestCut);
            }
            if entry(ui, "Copy", "Ctrl+C", readable) {
                send(ui, id, ViewportCommand::RequestCopy);
            }
            if entry(ui, "Paste", "Ctrl+V", true) {
                send(ui, id, ViewportCommand::RequestPaste);
            }
            if entry(ui, "Select All", "Ctrl+A", length > 0) {
                select(ui, id, length);
                ui.memory_mut(|m| m.request_focus(id));
            }
        });
        resp
    }
}

/// Number box with a Copy and Paste menu. `label` tells screen readers what it is for.
pub fn number(ui: &mut Ui, value: egui::DragValue<'_>, label: &str) -> Response {
    let resp = crate::ui::widgets::named(ui.add(value), label);
    let id = resp.id;
    resp.context_menu(|ui| {
        menu_open(ui);
        for (label, keys, command) in [
            ("Copy", "Ctrl+C", ViewportCommand::RequestCopy),
            ("Paste", "Ctrl+V", ViewportCommand::RequestPaste),
        ] {
            if entry(ui, label, keys, true) {
                // Taking the focus turns the box into a text field. egui limits the
                // selection to the text that is there.
                select(ui, id, usize::MAX);
                send(ui, id, command);
            }
        }
    });
    resp
}

fn menu_id(what: &str) -> Id {
    Id::new(("field_menu", what))
}

/// Call before anything else in a frame. Escape closes an open field menu and nothing more;
/// otherwise it would also empty the search box or close the dialog behind the menu.
pub fn catch_escape(ctx: &egui::Context) {
    let open = ctx.data_mut(|d| d.remove_temp::<bool>(menu_id("open")).is_some());
    let none = egui::Modifiers::NONE;
    if open && ctx.input_mut(|i| i.consume_key(none, egui::Key::Escape)) {
        ctx.data_mut(|d| d.insert_temp(menu_id("close"), true));
    }
}

/// Goes first in every field menu.
fn menu_open(ui: &mut Ui) {
    ui.set_min_width(150.0);
    ui.spacing_mut().item_spacing.y = 2.0;
    ui.data_mut(|d| d.insert_temp(menu_id("open"), true));
    if ui.data_mut(|d| d.remove_temp::<bool>(menu_id("close")).is_some()) {
        ui.close_menu();
    }
}

fn entry(ui: &mut Ui, label: &str, keys: &str, enabled: bool) -> bool {
    let button = Button::new(label).shortcut_text(keys);
    let clicked = ui.add_enabled(enabled, button).clicked();
    if clicked {
        ui.close_menu();
    }
    clicked
}

/// Does what the keyboard shortcut would do, in the field `id`. The window answers in the
/// next frame, and only the focused field takes the answer.
fn send(ui: &Ui, id: Id, command: ViewportCommand) {
    ui.memory_mut(|m| m.request_focus(id));
    ui.ctx().send_viewport_cmd(command);
}

fn select(ui: &Ui, id: Id, end: usize) {
    let mut state = TextEditState::load(ui.ctx(), id).unwrap_or_default();
    let all = CCursorRange::two(CCursor::new(0), CCursor::new(end));
    state.cursor.set_char_range(Some(all));
    state.store(ui.ctx(), id);
}
