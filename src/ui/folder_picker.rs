//! File picker for MEGA folder links: the shared folder as a tree, like MegaBasterd's
//! folder dialog. Folders and files are sorted A to Z (numbers in natural order), folders
//! open and close, and every file and folder has a checkbox. A folder's checkbox ticks or
//! clears everything inside it, and shows a dash when only some of it is ticked.

use crate::mega::ResolvedMegaFile;
use crate::transfer::format_bytes;
use crate::ui::theme::ThemeTokens;
use crate::ui::tree::{tree_row, Check, TreeRow, ROW_H};
use crate::ui::FieldExt;
use egui::{CornerRadius, RichText};
use std::cmp::Ordering;
use std::collections::HashMap;
use std::path::PathBuf;

struct FolderNode {
    name: String,
    subfolders: Vec<usize>,
    files: Vec<usize>,
    /// Every file anywhere below this folder.
    all_files: Vec<usize>,
    size: u64,
    expanded: bool,
}

impl FolderNode {
    fn new(name: String) -> Self {
        Self {
            name,
            subfolders: Vec::new(),
            files: Vec::new(),
            all_files: Vec::new(),
            size: 0,
            expanded: false,
        }
    }
}

#[derive(Default)]
pub struct FolderPicker {
    files: Vec<ResolvedMegaFile>,
    selected: Vec<bool>,
    /// Folder 0 is an invisible top level holding the shared folder(s).
    folders: Vec<FolderNode>,
    pub dest_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowClick {
    Check,
    Row,
    /// Tick this branch and clear everything else.
    Only,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum RowKind {
    Folder(usize),
    File(usize),
}

#[derive(Debug, Clone, Copy)]
struct Row {
    depth: usize,
    kind: RowKind,
}

pub enum PickerOutcome {
    Download(Vec<ResolvedMegaFile>, PathBuf),
    /// Fetch the folder link again instead of using the saved listing.
    Reload(String),
    Cancel,
}

impl FolderPicker {
    pub fn new(files: Vec<ResolvedMegaFile>, dest_dir: PathBuf) -> Self {
        let mut folders = vec![FolderNode::new(String::new())];
        let mut index: HashMap<(usize, &str), usize> = HashMap::new();
        for (i, f) in files.iter().enumerate() {
            let mut cur = 0;
            for part in &f.folder_path {
                cur = *index.entry((cur, part.as_str())).or_insert_with(|| {
                    folders.push(FolderNode::new(part.clone()));
                    let id = folders.len() - 1;
                    folders[cur].subfolders.push(id);
                    id
                });
            }
            folders[cur].files.push(i);
        }

        for id in 0..folders.len() {
            let mut subs = std::mem::take(&mut folders[id].subfolders);
            subs.sort_by(|a, b| natural_cmp(&folders[*a].name, &folders[*b].name));
            folders[id].subfolders = subs;
            folders[id]
                .files
                .sort_by(|a, b| natural_cmp(&files[*a].name, &files[*b].name));
        }
        // A folder is always created after its parent, so walking ids backwards visits
        // children before parents.
        for id in (0..folders.len()).rev() {
            let mut all = folders[id].files.clone();
            let mut size: u64 = all.iter().map(|&i| files[i].size).sum();
            for sub in folders[id].subfolders.clone() {
                all.extend_from_slice(&folders[sub].all_files);
                size += folders[sub].size;
            }
            folders[id].all_files = all;
            folders[id].size = size;
        }

        // Open the shared folder itself so its contents show straight away.
        folders[0].expanded = true;
        if folders[0].subfolders.len() == 1 && folders[0].files.is_empty() {
            let top = folders[0].subfolders[0];
            folders[top].expanded = true;
        }

        Self {
            selected: vec![true; files.len()],
            files,
            folders,
            dest_dir,
        }
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    fn check(&self, folder: usize) -> Check {
        let all = &self.folders[folder].all_files;
        let n = all.iter().filter(|&&i| self.selected[i]).count();
        match n {
            0 => Check::None,
            n if n == all.len() => Check::All,
            _ => Check::Some,
        }
    }

    /// Ticks everything in the folder, or clears it if it was already fully ticked.
    fn toggle_folder(&mut self, folder: usize) {
        let value = self.check(folder) != Check::All;
        for &i in &self.folders[folder].all_files {
            self.selected[i] = value;
        }
    }

    fn select_all(&mut self, value: bool) {
        self.selected.iter_mut().for_each(|s| *s = value);
    }

    fn expand_all(&mut self, value: bool) {
        for f in self.folders.iter_mut().skip(1) {
            f.expanded = value;
        }
    }

    fn visible_rows(&self) -> Vec<Row> {
        let mut rows = Vec::new();
        self.push_rows(0, 0, false, &mut rows);
        rows
    }

    /// Folders first, then files, each already sorted A to Z. `all` ignores whether
    /// folders are open (used for the download order).
    fn push_rows(&self, folder: usize, depth: usize, all: bool, rows: &mut Vec<Row>) {
        for &sub in &self.folders[folder].subfolders {
            rows.push(Row {
                depth,
                kind: RowKind::Folder(sub),
            });
            if all || self.folders[sub].expanded {
                self.push_rows(sub, depth + 1, all, rows);
            }
        }
        rows.extend(self.folders[folder].files.iter().map(|&f| Row {
            depth,
            kind: RowKind::File(f),
        }));
    }

    fn selected_summary(&self) -> (usize, u64) {
        self.files
            .iter()
            .zip(&self.selected)
            .filter(|(_, s)| **s)
            .fold((0, 0), |(n, size), (f, _)| (n + 1, size + f.size))
    }

    /// The ticked files in the order shown in the tree.
    fn take_selected(&mut self) -> Vec<ResolvedMegaFile> {
        let mut order = Vec::new();
        self.push_rows(0, 0, true, &mut order);
        let mut slots: Vec<Option<ResolvedMegaFile>> = std::mem::take(&mut self.files)
            .into_iter()
            .map(Some)
            .collect();
        order
            .into_iter()
            .filter_map(|row| match row.kind {
                RowKind::File(i) if self.selected[i] => slots[i].take(),
                _ => None,
            })
            .collect()
    }
}

/// Case-insensitive A to Z order where runs of digits compare as numbers, so
/// "Track 2" comes before "Track 10".
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut x, mut y) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (x.peek().copied(), y.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(c), Some(d)) if c.is_ascii_digit() && d.is_ascii_digit() => {
                let take_number = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (n1, n2) = (take_number(&mut x), take_number(&mut y));
                let (t1, t2) = (n1.trim_start_matches('0'), n2.trim_start_matches('0'));
                let ord = t1.len().cmp(&t2.len()).then_with(|| t1.cmp(t2));
                if ord != Ordering::Equal {
                    return ord;
                }
            }
            (Some(c), Some(d)) => {
                let ord = c.to_lowercase().cmp(d.to_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
                x.next();
                y.next();
            }
        }
    }
}

fn group_thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{} {one}s", group_thousands(n))
    }
}

/// Shows the picker window. Returns what the user chose once they press a button or
/// close the window.
pub fn show_window(
    ctx: &egui::Context,
    picker: &mut FolderPicker,
    smart_proxy: &mut bool,
    tokens: &ThemeTokens,
) -> Option<PickerOutcome> {
    let mut outcome = None;
    let screen = ctx.screen_rect();
    let title = match picker.folders.get(0).map(|f| f.subfolders.as_slice()) {
        Some([only]) if picker.folders[0].files.is_empty() => {
            format!(
                "Download from \u{201C}{}\u{201D}",
                picker.folders[*only].name
            )
        }
        _ => "Download from MEGA folder".to_string(),
    };
    egui::Window::new(&title)
        .id(egui::Id::new("folder_picker"))
        .title_bar(false)
        .collapsible(false)
        .resizable(true)
        .default_size([760.0, (screen.height() - 160.0).clamp(320.0, 620.0)])
        .min_size([520.0, 320.0])
        .max_height(screen.height() - 60.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            let close = crate::ui::dialogs::window_title(ui, tokens, &title);
            outcome = show_contents(ui, picker, smart_proxy, tokens);
            if close {
                outcome = Some(PickerOutcome::Cancel);
            }
        });
    outcome
}

fn show_contents(
    ui: &mut egui::Ui,
    picker: &mut FolderPicker,
    smart_proxy: &mut bool,
    tokens: &ThemeTokens,
) -> Option<PickerOutcome> {
    let mut outcome = None;

    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Save to:")
                .size(tokens.px(14.0))
                .color(tokens.text_secondary),
        );
        // Right to left: the button first, then the path field takes exactly what's left.
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Browse").clicked() {
                if let Some(folder) = crate::ui::outside::pick_folder(Some(&picker.dest_dir)) {
                    picker.dest_dir = folder;
                }
            }
            let mut dir = picker.dest_dir.display().to_string();
            if ui
                .add(
                    egui::TextEdit::singleline(&mut dir)
                        .field()
                        .desired_width(ui.available_width()),
                )
                .changed()
            {
                picker.dest_dir = PathBuf::from(dir);
            }
        });
    });

    ui.add_space(8.0);
    ui.horizontal(|ui| {
        if ui.button("Expand All").clicked() {
            picker.expand_all(true);
        }
        if ui.button("Collapse All").clicked() {
            picker.expand_all(false);
        }
        let link = picker.files.first().map(|f| f.source_link.clone());
        if let Some(link) = link.filter(|l| !l.is_empty()) {
            let reload = ui
                .button("Reload")
                .on_hover_text("Listings are kept for a day. Read this folder from MEGA again.");
            if reload.clicked() {
                outcome = Some(PickerOutcome::Reload(link));
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Select None").clicked() {
                picker.select_all(false);
            }
            if ui.button("Select All").clicked() {
                picker.select_all(true);
            }
        });
    });
    ui.add_space(8.0);

    // Footer in a bottom panel and the tree in the space left over, so the tree fills the
    // window exactly. Sizing the tree from an estimate made the window grow every frame.
    let (count, size) = picker.selected_summary();
    egui::TopBottomPanel::bottom("folder_picker_footer")
        .frame(egui::Frame::NONE.inner_margin(egui::Margin {
            top: 10,
            ..Default::default()
        }))
        .show_separator_line(false)
        .resizable(false)
        .show_inside(ui, |ui| {
            crate::ui::widgets::checkbox(
                ui,
                tokens,
                smart_proxy,
                "Use SmartProxy when MEGA's quota runs out",
            );
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} of {} selected, {}",
                        group_thousands(count),
                        plural(picker.file_count(), "file"),
                        format_bytes(size)
                    ))
                    .size(tokens.px(14.0))
                    .color(tokens.text_secondary),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if count == 1 {
                        "Download 1 File".to_string()
                    } else {
                        format!("Download {} Files", group_thousands(count))
                    };
                    let dl_btn = crate::ui::widgets::primary_button(tokens, label);
                    if ui.add_enabled(count > 0, dl_btn).clicked() {
                        let dir = picker.dest_dir.clone();
                        outcome = Some(PickerOutcome::Download(picker.take_selected(), dir));
                    }
                    if ui.button("Cancel").clicked() {
                        outcome = Some(PickerOutcome::Cancel);
                    }
                });
            });
        });
    if outcome.is_some() {
        return outcome;
    }

    let rows = picker.visible_rows();
    let mut clicks: Vec<(RowKind, RowClick)> = Vec::new();
    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(tokens.field)
                .corner_radius(CornerRadius::same(tokens.control_radius as u8))
                .inner_margin(4),
        )
        .show_inside(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show_rows(ui, ROW_H, rows.len(), |ui, range| {
                    for row in &rows[range] {
                        if let Some(click) = show_row(ui, picker, *row, tokens) {
                            clicks.push((row.kind, click));
                        }
                    }
                });
        });

    if !clicks.is_empty() {
        // The footer was drawn before these clicks; redraw so its count is current.
        ui.ctx().request_repaint();
    }
    for (kind, click) in clicks {
        match (kind, click) {
            (_, RowClick::Only) => {
                picker.select_all(false);
                match kind {
                    RowKind::Folder(id) => picker.toggle_folder(id),
                    RowKind::File(i) => picker.selected[i] = true,
                }
            }
            (RowKind::Folder(id), RowClick::Check) => picker.toggle_folder(id),
            (RowKind::Folder(id), RowClick::Row) => picker.folders[id].expanded ^= true,
            (RowKind::File(i), _) => picker.selected[i] ^= true,
        }
    }
    outcome
}

/// Draws one row and returns what the user did with it.
fn show_row(
    ui: &mut egui::Ui,
    picker: &FolderPicker,
    row: Row,
    tokens: &ThemeTokens,
) -> Option<RowClick> {
    let id = ui.id().with(match row.kind {
        RowKind::Folder(i) => ("folder", i),
        RowKind::File(i) => ("file", i),
    });
    let (name, detail, check, expanded) = match row.kind {
        RowKind::Folder(i) => {
            let f = &picker.folders[i];
            (
                f.name.as_str(),
                format!(
                    "{}, {}",
                    plural(f.all_files.len(), "file"),
                    format_bytes(f.size)
                ),
                picker.check(i),
                Some(f.expanded),
            )
        }
        RowKind::File(i) => (
            picker.files[i].name.as_str(),
            format_bytes(picker.files[i].size),
            if picker.selected[i] {
                Check::All
            } else {
                Check::None
            },
            None,
        ),
    };
    let r = tree_row(
        ui,
        id,
        &TreeRow {
            depth: row.depth,
            name,
            detail,
            check: Some(check),
            expanded,
            selected: false,
            labels: &[],
        },
        tokens,
    );
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(egui::Id::new(("picker_box", row.kind)), r.box_rect);
        d.insert_temp(egui::Id::new(("picker_row", row.kind)), r.response.rect);
    });
    let mut click = None;
    if r.checkbox_clicked {
        click = Some(RowClick::Check);
    } else if r.response.clicked() {
        click = Some(RowClick::Row);
    }
    r.response.context_menu(|ui| {
        if ui.button("Select only this").clicked() {
            click = Some(RowClick::Only);
            ui.close_menu();
        }
    });
    click
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mega::crypto::parse_file_key;
    use egui::{Pos2, Rect, Vec2};

    fn file(path: &[&str], name: &str, size: u64) -> ResolvedMegaFile {
        ResolvedMegaFile {
            handle: name.into(),
            parent_folder_handle: Some("root".into()),
            name: name.into(),
            size,
            file_key: parse_file_key("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").unwrap(),
            download_url: None,
            source_link: String::new(),
            folder_path: path.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        }
    }

    fn sample() -> FolderPicker {
        FolderPicker::new(
            vec![
                file(&["Comp", "b Era"], "Track 10.mp3", 10),
                file(&["Comp", "b Era"], "track 2.mp3", 2),
                file(&["Comp", "A Era", "Feats"], "zeta.mp3", 5),
                file(&["Comp"], "cover.jpg", 1),
                file(&["Comp", "A Era"], "Alpha.mp3", 3),
            ],
            PathBuf::from("/tmp"),
        )
    }

    fn names(p: &FolderPicker) -> Vec<String> {
        p.visible_rows()
            .iter()
            .map(|r| {
                let name = match r.kind {
                    RowKind::Folder(i) => format!("[{}]", p.folders[i].name),
                    RowKind::File(i) => p.files[i].name.clone(),
                };
                format!("{}{}", "  ".repeat(r.depth), name)
            })
            .collect()
    }

    #[test]
    fn natural_order_is_case_insensitive_and_numeric() {
        let mut v = vec!["Track 10", "track 2", "Alpha", "beta", "Track 1"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["Alpha", "beta", "Track 1", "track 2", "Track 10"]);
    }

    #[test]
    fn tree_is_sorted_with_folders_first_and_opens_and_closes() {
        let mut p = sample();
        // Only the shared folder starts open.
        assert_eq!(
            names(&p),
            ["[Comp]", "  [A Era]", "  [b Era]", "  cover.jpg"]
        );
        p.expand_all(true);
        assert_eq!(
            names(&p),
            [
                "[Comp]",
                "  [A Era]",
                "    [Feats]",
                "      zeta.mp3",
                "    Alpha.mp3",
                "  [b Era]",
                "    track 2.mp3",
                "    Track 10.mp3",
                "  cover.jpg",
            ]
        );
        p.expand_all(false);
        assert_eq!(names(&p), ["[Comp]"]);
    }

    #[test]
    fn folder_checkbox_ticks_everything_inside_and_shows_partial() {
        let mut p = sample();
        let comp = p.folders[0].subfolders[0];
        let a_era = p.folders[comp].subfolders[0];
        assert_eq!(p.check(comp), Check::All);
        p.toggle_folder(a_era);
        assert_eq!(p.check(a_era), Check::None);
        assert_eq!(p.check(comp), Check::Some);
        assert_eq!(p.selected_summary(), (3, 13));
        // Partial folder: one click ticks everything again.
        p.toggle_folder(comp);
        assert_eq!(p.check(comp), Check::All);
        p.toggle_folder(comp);
        assert_eq!(p.selected_summary(), (0, 0));
        p.select_all(true);
        assert_eq!(p.selected_summary(), (5, 21));
        assert_eq!(p.folders[comp].size, 21);
    }

    #[test]
    fn download_keeps_tree_order_and_folder_paths() {
        let mut p = sample();
        let comp = p.folders[0].subfolders[0];
        let b_era = p.folders[comp].subfolders[1];
        p.toggle_folder(b_era);
        let chosen = p.take_selected();
        let paths: Vec<String> = chosen
            .iter()
            .map(|f| f.relative_path().display().to_string().replace('\\', "/"))
            .collect();
        assert_eq!(
            paths,
            [
                "Comp/A Era/Feats/zeta.mp3",
                "Comp/A Era/Alpha.mp3",
                "Comp/cover.jpg"
            ]
        );
    }

    #[test]
    fn unsafe_names_stay_inside_the_download_folder() {
        let f = file(&["..", "a/b"], "../../etc/passwd", 1);
        assert_eq!(f.relative_path(), PathBuf::from("_/a_b/.._.._etc_passwd"));
    }

    fn frame(ctx: &egui::Context, p: &mut FolderPicker, events: Vec<egui::Event>) {
        let cfg = crate::config::AppConfig::default();
        let tokens = ThemeTokens::from_customization(&cfg.ui);
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0)));
        raw.events = events;
        let _ = ctx.run(raw, |ctx| {
            tokens.apply_to_egui(ctx, &cfg.ui);
            assert!(show_window(ctx, p, &mut false, &tokens).is_none());
        });
    }

    fn click(ctx: &egui::Context, p: &mut FolderPicker, what: &str, kind: RowKind) {
        let rect: Rect = ctx
            .data(|d| d.get_temp(egui::Id::new((what, kind))))
            .expect("row not drawn");
        // Click the left part of a row: the name, clear of the size column.
        let pos = if what == "picker_row" {
            Pos2::new(rect.left() + rect.width() * 0.4, rect.center().y)
        } else {
            rect.center()
        };
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        frame(ctx, p, vec![egui::Event::PointerMoved(pos), button(true)]);
        frame(ctx, p, vec![button(false)]);
        frame(ctx, p, vec![]);
    }

    #[test]
    fn clicking_opens_folders_and_ticks_boxes_and_the_window_keeps_its_size() {
        let mut p = sample();
        let ctx = egui::Context::default();
        for _ in 0..3 {
            frame(&ctx, &mut p, vec![]);
        }
        let area = |ctx: &egui::Context| {
            ctx.memory(|m| m.area_rect(egui::Id::new("folder_picker")))
                .expect("picker window not shown")
        };
        let settled = area(&ctx);
        for _ in 0..30 {
            frame(&ctx, &mut p, vec![]);
        }
        assert_eq!(area(&ctx), settled, "window keeps resizing itself");

        let comp = p.folders[0].subfolders[0];
        let (a_era, b_era) = (p.folders[comp].subfolders[0], p.folders[comp].subfolders[1]);

        click(&ctx, &mut p, "picker_box", RowKind::Folder(a_era));
        assert_eq!(p.check(a_era), Check::None, "folder checkbox didn't untick");
        assert_eq!(p.check(comp), Check::Some, "parent doesn't show partial");
        assert!(
            !p.folders[a_era].expanded,
            "checkbox click also opened the folder"
        );

        click(&ctx, &mut p, "picker_row", RowKind::Folder(b_era));
        assert!(
            p.folders[b_era].expanded,
            "clicking a folder row didn't open it"
        );
        assert_eq!(
            p.check(b_era),
            Check::All,
            "opening a folder changed its ticks"
        );

        let track = p.folders[b_era].files[0];
        click(&ctx, &mut p, "picker_box", RowKind::File(track));
        assert!(!p.selected[track], "file checkbox didn't untick");
        click(&ctx, &mut p, "picker_row", RowKind::File(track));
        assert!(p.selected[track], "clicking a file row didn't tick it");

        click(&ctx, &mut p, "picker_row", RowKind::Folder(b_era));
        assert!(
            !p.folders[b_era].expanded,
            "clicking an open folder didn't close it"
        );
    }
}
