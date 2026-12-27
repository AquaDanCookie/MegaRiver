pub mod accounts;
pub mod dialogs;
pub mod folder_picker;
pub mod history;
pub mod icons;
pub mod outside;
pub mod settings;
pub mod sidebar;
pub mod smartproxy;
pub mod speed_graph;
pub mod streaming;
pub mod task_detail;
pub mod task_list;
pub mod theme;
pub mod tools;
pub mod tree;
pub mod upload;
pub mod widgets;
pub mod window_frame;

/// egui hardcodes a 4x2 px text margin on every `TextEdit`, which leaves typed text
/// pressed against the border. `.field()` swaps in the app-wide margin so fields line
/// up with buttons (both resolve to roughly 33 px tall at the default text scale).
pub trait FieldExt {
    fn field(self) -> Self;
}

impl FieldExt for egui::TextEdit<'_> {
    fn field(self) -> Self {
        self.margin(theme::FIELD_MARGIN)
    }
}
