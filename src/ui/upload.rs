//! New Upload: pick files, folders or public links, choose what goes along and where it
//! ends up.

use crate::config::AppConfig;
use crate::mega::account::Space;
use crate::mega::links::extract_links;
use crate::services::video::is_video;
use crate::services::Core;
use crate::transfer::format_bytes;
use crate::transfer::scheduler::upload_item;
use crate::transfer::upload::{part_count, plan, BatchOptions, Input};
use crate::ui::theme::ThemeTokens;
use crate::ui::tree::{tree_row, Check, TreeRow, ROW_H};
use crate::ui::widgets::{
    checkbox, count, fold, form_row, muted, named, primary_button, problem, section_title,
};
use crate::ui::FieldExt;
use egui::Stroke;
use futures_util::StreamExt;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const MB: u64 = 1024 * 1024;

/// A picked file or folder. Folders are read in the background.
struct Pick {
    path: PathBuf,
    input: Option<Input>,
    error: Option<String>,
    /// Children by folder path, built once so opening a branch is instant.
    children: BTreeMap<String, Vec<(String, bool)>>,
    sizes: HashMap<String, u64>,
    open: HashSet<String>,
    excluded: HashSet<String>,
    included: bool,
}

impl Pick {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            input: None,
            error: None,
            children: BTreeMap::new(),
            sizes: HashMap::new(),
            open: HashSet::new(),
            excluded: HashSet::new(),
            included: true,
        }
    }

    fn set_input(&mut self, input: Input) {
        let split = |rel: &str| match rel.rsplit_once('/') {
            Some((dir, name)) => (dir.to_string(), name.to_string()),
            None => (String::new(), rel.to_string()),
        };
        for d in &input.dirs {
            let (parent, name) = split(d);
            self.children.entry(parent).or_default().push((name, true));
        }
        for f in &input.files {
            let (parent, name) = split(&f.rel);
            self.children.entry(parent).or_default().push((name, false));
            self.sizes.insert(f.rel.clone(), f.size);
            let mut dir = f.rel.as_str();
            while let Some((up, _)) = dir.rsplit_once('/') {
                *self.sizes.entry(up.to_string()).or_default() += f.size;
                dir = up;
            }
        }
        for list in self.children.values_mut() {
            list.sort_by(|a, b| {
                b.1.cmp(&a.1)
                    .then_with(|| crate::ui::folder_picker::natural_cmp(&a.0, &b.0))
            });
        }
        self.input = Some(input);
    }

    fn is_excluded(&self, rel: &str) -> bool {
        !self.included
            || self.excluded.iter().any(|x| {
                rel == x
                    || rel
                        .strip_prefix(x.as_str())
                        .is_some_and(|r| r.starts_with('/'))
            })
    }

    fn check(&self, rel: &str) -> Check {
        if self.is_excluded(rel) {
            return Check::None;
        }
        let partly = self
            .excluded
            .iter()
            .any(|x| rel.is_empty() || x.starts_with(&format!("{rel}/")));
        if partly {
            Check::Some
        } else {
            Check::All
        }
    }

    fn toggle(&mut self, rel: &str) {
        let value = self.check(rel) != Check::All;
        if rel.is_empty() {
            self.included = value;
            self.excluded.clear();
            return;
        }
        let inside = format!("{rel}/");
        self.excluded.retain(|x| !x.starts_with(&inside));
        if value {
            // Ticking something inside a cleared branch reopens the branch around it.
            while let Some(top) = self
                .excluded
                .iter()
                .find(|x| rel == *x || rel.starts_with(&format!("{x}/")))
                .cloned()
            {
                self.excluded.remove(&top);
                if top == rel {
                    break;
                }
                for (name, _) in self.children.get(&top).into_iter().flatten() {
                    let child = format!("{top}/{name}");
                    if child != rel {
                        self.excluded.insert(child);
                    }
                }
            }
            self.included = true;
        } else {
            self.excluded.insert(rel.to_string());
        }
    }

    fn selection(&self) -> Option<Input> {
        let input = self.input.as_ref().filter(|_| self.included)?;
        Some(input.without(&self.excluded))
    }

    fn rows(&self, index: usize, out: &mut Vec<Row>) {
        out.push(Row {
            pick: index,
            rel: String::new(),
            depth: 0,
            dir: self.input.as_ref().is_some_and(|i| i.is_dir),
        });
        if self.open.contains("") {
            self.push_rows(index, "", 1, out);
        }
    }

    fn push_rows(&self, index: usize, dir: &str, depth: usize, out: &mut Vec<Row>) {
        for (name, is_dir) in self.children.get(dir).into_iter().flatten() {
            let rel = if dir.is_empty() {
                name.clone()
            } else {
                format!("{dir}/{name}")
            };
            let open = *is_dir && self.open.contains(&rel);
            out.push(Row {
                pick: index,
                rel: rel.clone(),
                depth,
                dir: *is_dir,
            });
            if open {
                self.push_rows(index, &rel, depth + 1, out);
            }
        }
    }
}

struct Row {
    pick: usize,
    rel: String,
    depth: usize,
    dir: bool,
}

type Scanned = Arc<Mutex<Vec<(PathBuf, Result<Input, String>)>>>;

#[derive(Default)]
pub struct UploadDialog {
    picks: Vec<Pick>,
    scanned: Scanned,
    links: String,
    /// `None` lets free space decide.
    account: Option<String>,
    base: Option<(String, String)>,
    remote_dir: String,
    folder_name: String,
    split_files: bool,
    split_mb: u64,
    only_part: u32,
    split_folders: bool,
    keep_together: bool,
    public_link: bool,
    previews: bool,
    delete_source: bool,
    checksum: bool,
    metadata_txt: bool,
    error: Option<String>,
    /// Set while the plan is being made; holds its result when done.
    planning: Option<Arc<Mutex<Option<Result<usize, String>>>>>,
    details: Option<PathBuf>,
    defaults_loaded: bool,
}

impl UploadDialog {
    /// Applies the saved defaults the first time the dialog opens for a batch.
    pub fn prepare(&mut self, cfg: &AppConfig) {
        if std::mem::replace(&mut self.defaults_loaded, true) {
            return;
        }
        let u = &cfg.uploads;
        self.split_mb = u.split_size_mb;
        self.public_link = u.public_links;
        self.previews = u.previews;
        self.checksum = u.sha1_with_first_part;
        self.metadata_txt = u.metadata_txt;
    }

    pub fn set_target(&mut self, email: String, folder: Option<(String, String)>) {
        self.account = Some(email);
        self.base = folder;
    }

    pub fn add_paths(&mut self, core: &Arc<Core>, paths: Vec<PathBuf>) {
        for path in paths {
            if self.picks.iter().any(|p| p.path == path) {
                continue;
            }
            self.picks.push(Pick::new(path.clone()));
            let (core2, results) = (Arc::clone(core), Arc::clone(&self.scanned));
            core.spawn(async move {
                let target = path.clone();
                let input = tokio::task::spawn_blocking(move || Input::scan(&target))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                let videos: Vec<PathBuf> = match &input {
                    Ok(i) if i.is_dir => i
                        .files
                        .iter()
                        .filter(|f| is_video(&f.rel))
                        .map(|f| path.join(&f.rel))
                        .collect(),
                    _ => vec![path.clone()],
                };
                results.lock().unwrap().push((path, input));
                core2.repaint();
                core2.probe_videos(videos).await;
            });
        }
    }

    fn selected(&self) -> Vec<Input> {
        self.picks.iter().filter_map(Pick::selection).collect()
    }

    /// Returns true when the dialog should close.
    pub fn show(&mut self, ctx: &egui::Context, core: &Arc<Core>, tokens: &ThemeTokens) -> bool {
        for (path, result) in std::mem::take(&mut *self.scanned.lock().unwrap()) {
            if let Some(p) = self.picks.iter_mut().find(|p| p.path == path) {
                match result {
                    Ok(input) => p.set_input(input),
                    Err(e) => p.error = Some(e),
                }
            }
        }
        if let Some(slot) = &self.planning {
            let finished = slot.lock().unwrap().take();
            if let Some(result) = finished {
                self.planning = None;
                match result {
                    Ok(n) => {
                        core.toast(format!("{} queued", count(n, "upload")));
                        *self = Self::default();
                        return true;
                    }
                    Err(e) => self.error = Some(e),
                }
            }
        }
        let mut open = true;
        let mut close = false;
        let screen = ctx.screen_rect();
        egui::Window::new("New Upload")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width((screen.width() - 80.0).min(700.0))
            .max_width(screen.width() - 40.0)
            .default_height((screen.height() - 190.0).clamp(300.0, 640.0))
            .max_height(screen.height() - 130.0)
            .pivot(egui::Align2::CENTER_CENTER)
            .default_pos(screen.center())
            .show(ctx, |ui| {
                egui::TopBottomPanel::bottom("upload_footer")
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin {
                        top: 10,
                        ..Default::default()
                    }))
                    .show_separator_line(false)
                    .show_inside(ui, |ui| close |= self.footer(ui, core, tokens));
                egui::CentralPanel::default()
                    .frame(egui::Frame::NONE)
                    .show_inside(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.add_enabled_ui(self.planning.is_none(), |ui| {
                                    self.sources(ui, core, tokens);
                                    ui.add_space(6.0);
                                    self.destination(ui, core, tokens);
                                    ui.add_space(6.0);
                                    self.options(ui, tokens);
                                });
                            });
                    });
            });
        close || !open
    }

    fn footer(&mut self, ui: &mut egui::Ui, core: &Arc<Core>, tokens: &ThemeTokens) -> bool {
        let mut close = false;
        let inputs = self.selected();
        let files: usize = inputs
            .iter()
            .map(|i| if i.is_dir { i.files.len() } else { 1 })
            .sum();
        let folders: usize = inputs
            .iter()
            .filter(|i| i.is_dir)
            .map(|i| i.dirs.len() + 1)
            .sum();
        let bytes: u64 = inputs.iter().map(|i| i.size).sum();
        let links = extract_links(&self.links).len();
        let scanning = self
            .picks
            .iter()
            .any(|p| p.input.is_none() && p.error.is_none());
        if let Some(e) = &self.error {
            problem(ui, tokens, e);
        }
        ui.horizontal(|ui| {
            if scanning || self.planning.is_some() {
                ui.spinner();
            }
            let mut parts = Vec::new();
            if files + folders > 0 || self.picks.is_empty() && links == 0 {
                parts.push(format!(
                    "{}, {}, {}",
                    count(files, "file"),
                    count(folders, "folder"),
                    format_bytes(bytes)
                ));
            }
            if links > 0 {
                parts.push(count(links, "link"));
            }
            muted(ui, tokens, parts.join(" + "));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let ready = !scanning && self.planning.is_none() && files + folders + links > 0;
                let label = if self.planning.is_some() {
                    "Preparing"
                } else {
                    "Upload"
                };
                if ui
                    .add_enabled(ready, primary_button(tokens, label))
                    .clicked()
                {
                    self.submit(core, inputs);
                }
                if ui.button("Cancel").clicked() {
                    close = true;
                }
            });
        });
        close
    }

    fn sources(&mut self, ui: &mut egui::Ui, core: &Arc<Core>, tokens: &ThemeTokens) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("Add Files").clicked() {
                self.add_paths(core, crate::ui::outside::pick_files());
            }
            if ui.button("Add Folder").clicked() {
                self.add_paths(core, crate::ui::outside::pick_folders());
            }
            if !self.picks.is_empty() {
                let all = self.picks.iter().all(|p| p.check("") == Check::All);
                let label = if all { "Select None" } else { "Select All" };
                if ui.button(label).clicked() {
                    for p in &mut self.picks {
                        p.included = !all;
                        p.excluded.clear();
                    }
                }
                if ui.button("Clear List").clicked() {
                    self.picks.clear();
                }
            }
        });
        if self.picks.is_empty() {
            muted(ui, tokens, "Nothing selected yet.");
        } else {
            self.tree(ui, core, tokens);
        }
        let open = !self.links.is_empty();
        fold(
            ui,
            "Copy public MEGA links instead of uploading",
            open,
            |ui| {
                muted(
                    ui,
                    tokens,
                    "MEGA copies the files straight into the account. Nothing is downloaded.",
                );
                ui.add(
                    egui::TextEdit::multiline(&mut self.links)
                        .field()
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .hint_text("https://mega.nz/folder/..."),
                );
            },
        );
        if let Some(path) = self.details.clone() {
            self.video_details(ui, core, tokens, &path);
        }
    }

    fn tree(&mut self, ui: &mut egui::Ui, core: &Arc<Core>, tokens: &ThemeTokens) {
        let mut rows = Vec::new();
        for (i, p) in self.picks.iter().enumerate() {
            p.rows(i, &mut rows);
        }
        enum Act {
            Toggle,
            Open,
            Only,
            Remove,
            Details(PathBuf),
        }
        let mut act: Option<(usize, String, Act)> = None;
        let height = (rows.len() as f32 * ROW_H).clamp(ROW_H, 240.0);
        egui::Frame::NONE
            .fill(tokens.bg)
            .stroke(Stroke::new(1.0_f32, tokens.border))
            .corner_radius(tokens.control_radius)
            .inner_margin(4)
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                egui::ScrollArea::vertical()
                    .id_salt("upload_tree")
                    .max_height(height)
                    .auto_shrink([false, true])
                    .show_rows(ui, ROW_H, rows.len(), |ui, range| {
                        for row in &rows[range] {
                            let p = &self.picks[row.pick];
                            let full = if row.rel.is_empty() {
                                p.path.clone()
                            } else {
                                p.path.join(&row.rel)
                            };
                            let name = full
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            let detail = match (&p.error, &p.input) {
                                (Some(e), _) => e.clone(),
                                (_, None) => "Reading".into(),
                                (_, Some(i)) if row.rel.is_empty() => format_bytes(i.size),
                                _ => format_bytes(p.sizes.get(&row.rel).copied().unwrap_or(0)),
                            };
                            let info = core.video.read().unwrap().get(&full).cloned().flatten();
                            let r = tree_row(
                                ui,
                                ui.id().with(("upload", &full)),
                                &TreeRow {
                                    depth: row.depth,
                                    name: &name,
                                    detail,
                                    check: Some(p.check(&row.rel)),
                                    expanded: row.dir.then(|| p.open.contains(&row.rel)),
                                    selected: false,
                                    labels: info.as_ref().map_or(&[], |i| &i.labels),
                                },
                                tokens,
                            );
                            let mut set = |a| act = Some((row.pick, row.rel.clone(), a));
                            if r.checkbox_clicked || (r.response.clicked() && !row.dir) {
                                set(Act::Toggle);
                            } else if r.response.clicked() {
                                set(Act::Open);
                            }
                            r.response.context_menu(|ui| {
                                if ui.button("Upload only this").clicked() {
                                    set(Act::Only);
                                    ui.close_menu();
                                }
                                if info.is_some() && ui.button("Video details").clicked() {
                                    set(Act::Details(full.clone()));
                                    ui.close_menu();
                                }
                                if row.rel.is_empty() && ui.button("Remove").clicked() {
                                    set(Act::Remove);
                                    ui.close_menu();
                                }
                            });
                        }
                    });
            });
        let Some((i, rel, act)) = act else { return };
        match act {
            Act::Toggle => self.picks[i].toggle(&rel),
            Act::Open => {
                let open = &mut self.picks[i].open;
                if !open.remove(&rel) {
                    open.insert(rel);
                }
            }
            Act::Only => {
                for p in &mut self.picks {
                    p.included = false;
                    p.excluded.clear();
                }
                let p = &mut self.picks[i];
                p.included = true;
                if !rel.is_empty() {
                    // Clear every sibling on the way down to the chosen item.
                    let mut dir = String::new();
                    for part in rel.split('/') {
                        for (name, _) in p.children.get(&dir).cloned().into_iter().flatten() {
                            if name != part {
                                let path = if dir.is_empty() {
                                    name
                                } else {
                                    format!("{dir}/{name}")
                                };
                                p.excluded.insert(path);
                            }
                        }
                        dir = if dir.is_empty() {
                            part.to_string()
                        } else {
                            format!("{dir}/{part}")
                        };
                    }
                }
            }
            Act::Remove => {
                self.picks.remove(i);
            }
            Act::Details(path) => self.details = Some(path),
        }
    }

    fn video_details(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<Core>,
        tokens: &ThemeTokens,
        path: &PathBuf,
    ) {
        let info = core.video.read().unwrap().get(path).cloned().flatten();
        let Some(info) = info else { return };
        crate::ui::widgets::card(ui, tokens, |ui| {
            ui.horizontal(|ui| {
                section_title(ui, tokens, &info.summary);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Close").clicked() {
                        self.details = None;
                    }
                    if ui.button("Copy").clicked() {
                        core.emit(crate::services::UiEvent::Copy(
                            info.report.clone(),
                            "Video details copied".into(),
                        ));
                    }
                });
            });
            egui::ScrollArea::vertical()
                .id_salt("video_report")
                .max_height(160.0)
                .show(ui, |ui| muted(ui, tokens, &info.report));
        });
    }

    fn destination(&mut self, ui: &mut egui::Ui, core: &Arc<Core>, tokens: &ThemeTokens) {
        section_title(ui, tokens, "Destination");
        let accounts = core.accounts.list.read().unwrap().clone();
        if accounts.is_empty() {
            problem(
                ui,
                tokens,
                "Add a MEGA account on the Accounts page first. Uploads need one.",
            );
            return;
        }
        form_row(ui, tokens, "Account", |ui| {
            let auto = "Choose by free space";
            let shown = self.account.as_deref().unwrap_or(auto).to_string();
            let combo = egui::ComboBox::from_id_salt("upload_account")
                .selected_text(shown)
                .width(320.0)
                .show_ui(ui, |ui| {
                    let before = self.account.clone();
                    ui.selectable_value(&mut self.account, None, auto);
                    for a in &accounts {
                        let free = a
                            .space
                            .map(|s| format!(", {} free", format_bytes(s.free())))
                            .unwrap_or_default();
                        ui.selectable_value(
                            &mut self.account,
                            Some(a.email.clone()),
                            format!("{}{free}", a.email),
                        );
                    }
                    if self.account != before {
                        self.base = None;
                    }
                });
            named(combo.response, "Account");
        });
        if let Some((_, path)) = &self.base {
            let path = path.clone();
            form_row(ui, tokens, "Into folder", |ui| {
                muted(ui, tokens, path);
                if ui.button("Use Drive Root").clicked() {
                    self.base = None;
                }
            });
        }
        form_row(ui, tokens, "Create in subfolder", |ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.remote_dir)
                    .field()
                    .desired_width(320.0)
                    .hint_text("Optional, for example Backups/2026"),
            )
            .on_hover_text("Missing folders are created. A leading / starts at the drive root.");
        });
        if self.picks.len() == 1 && self.picks[0].input.as_ref().is_some_and(|i| i.is_dir) {
            form_row(ui, tokens, "Folder name on MEGA", |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.folder_name)
                        .field()
                        .desired_width(320.0)
                        .hint_text("Leave empty to keep the name"),
                );
            });
        }
    }

    fn options(&mut self, ui: &mut egui::Ui, tokens: &ThemeTokens) {
        section_title(ui, tokens, "Options");
        let inputs = self.selected();
        let has_dir = inputs.iter().any(|i| i.is_dir);
        let part = self.split_mb.max(1) * MB;
        let large = inputs.iter().filter(|i| !i.is_dir && i.size > part).count();

        ui.horizontal(|ui| {
            checkbox(ui, tokens, &mut self.split_files, "Split files over");
            named(
                ui.add(
                    egui::DragValue::new(&mut self.split_mb)
                        .range(1..=1_000_000)
                        .speed(50)
                        .suffix(" MB"),
                ),
                "Split size",
            );
            muted(
                ui,
                tokens,
                match large {
                    0 => "No selected file is larger".to_string(),
                    n => format!("{} will be split", count(n, "file")),
                },
            );
        });
        if self.split_files && large > 0 {
            if let [only] = inputs.as_slice() {
                let parts = part_count(only.size, part);
                self.only_part = self.only_part.min(parts);
                ui.horizontal(|ui| {
                    muted(ui, tokens, "Upload");
                    let shown = match self.only_part {
                        0 => format!("all {parts} parts"),
                        n => format!("only part {n} of {parts}"),
                    };
                    let combo = egui::ComboBox::from_id_salt("only_part")
                        .selected_text(shown)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut self.only_part, 0, "all parts");
                            for n in 1..=parts {
                                let text = format!("only part {n}");
                                ui.selectable_value(&mut self.only_part, n, text);
                            }
                        });
                    named(combo.response, "Parts to upload");
                });
            }
            checkbox(
                ui,
                tokens,
                &mut self.checksum,
                "Add a .sha1 checksum file next to part 1",
            );
        }
        if has_dir {
            checkbox(
                ui,
                tokens,
                &mut self.split_folders,
                "Split folders into separate uploads for each file and subfolder",
            );
        }
        if self.account.is_none() {
            checkbox(
                ui,
                tokens,
                &mut self.keep_together,
                "Keep everything in one account",
            );
        }
        checkbox(ui, tokens, &mut self.public_link, "Create public links");
        if self.public_link {
            muted(ui, tokens, "Anyone with a link can open that item.");
        }
        checkbox(
            ui,
            tokens,
            &mut self.previews,
            "Add thumbnails and previews for photos and videos",
        );
        if inputs.iter().any(|i| !i.is_dir && is_video(&i.name())) {
            checkbox(
                ui,
                tokens,
                &mut self.metadata_txt,
                "Upload a TXT with each video's technical details",
            );
        }
        checkbox(
            ui,
            tokens,
            &mut self.delete_source,
            "Delete the local originals after they are uploaded",
        );
        if self.delete_source && self.split_files && self.only_part > 0 {
            muted(
                ui,
                tokens,
                "The original is kept because only one of its parts is uploaded.",
            );
        }
    }

    fn submit(&mut self, core: &Arc<Core>, inputs: Vec<Input>) {
        self.error = None;
        let slot = Arc::new(Mutex::new(None));
        self.planning = Some(Arc::clone(&slot));
        let options = BatchOptions {
            account: self.account.clone(),
            base: self.base.as_ref().map(|(h, _)| h.clone()),
            remote_dir: self.remote_dir.trim().to_string(),
            folder_name: self.folder_name.clone(),
            split_files: self.split_files,
            split_folders: self.split_folders,
            split_bytes: self.split_mb.max(1) * MB,
            only_part: Some(self.only_part).filter(|n| *n > 0 && self.split_files),
            keep_together: self.keep_together,
            public_link: self.public_link,
            previews: self.previews,
            delete_source: self.delete_source,
            checksums: HashMap::new(),
            reports: HashMap::new(),
            imports: Vec::new(),
        };
        let extras = (self.checksum, self.metadata_txt);
        let links = extract_links(&self.links);
        let core2 = Arc::clone(core);
        core.spawn(async move {
            let result = core2.queue_uploads(inputs, options, links, extras).await;
            *slot.lock().unwrap() = Some(result);
            core2.repaint();
        });
    }
}

impl Core {
    /// Reads the details of videos in the background, a few at a time.
    pub async fn probe_videos(self: Arc<Self>, paths: Vec<PathBuf>) {
        let known: Vec<PathBuf> = {
            let cache = self.video.read().unwrap();
            paths
                .into_iter()
                .filter(|p| !cache.contains_key(p))
                .collect()
        };
        futures_util::stream::iter(known)
            .for_each_concurrent(3, |path| {
                let core = Arc::clone(&self);
                async move {
                    let info = crate::services::video::probe(&path).await.map(Arc::new);
                    core.video.write().unwrap().insert(path, info);
                    core.repaint();
                }
            })
            .await;
    }

    /// Gathers checksums, reports, link contents and free space, plans the batch and adds
    /// it to the queue. Returns how many uploads were added.
    async fn queue_uploads(
        self: &Arc<Self>,
        inputs: Vec<Input>,
        mut options: BatchOptions,
        links: Vec<String>,
        (checksum, metadata): (bool, bool),
    ) -> Result<usize, String> {
        let job = self.job("Preparing the upload");
        let files: Vec<PathBuf> = inputs
            .iter()
            .filter(|i| !i.is_dir)
            .map(|i| i.path.clone())
            .collect();
        Arc::clone(self).probe_videos(files.clone()).await;
        if metadata {
            let cache = self.video.read().unwrap();
            for path in &files {
                if let Some(Some(info)) = cache.get(path) {
                    if !info.report.is_empty() {
                        options.reports.insert(path.clone(), info.report.clone());
                    }
                }
            }
        }
        if checksum && options.split_files && options.only_part.is_none_or(|n| n == 1) {
            for i in inputs
                .iter()
                .filter(|i| !i.is_dir && i.size > options.split_bytes)
            {
                let (path, shown) = (i.path.clone(), Arc::clone(&job.job));
                let sum = tokio::task::spawn_blocking(move || {
                    crate::tools::sha1_of(&path, &mut |done, total| {
                        shown.set_label(format!(
                            "Calculating the checksum: {}%",
                            done * 100 / total.max(1)
                        ));
                        !shown.is_cancelled()
                    })
                })
                .await
                .map_err(|e| e.to_string())??;
                options.checksums.insert(i.path.clone(), sum);
            }
        }
        let api = self.api(crate::config::ProxyScope::Accounts)?;
        for (n, link) in links.iter().enumerate() {
            job.set_label(format!("Reading link {} of {}", n + 1, links.len()));
            let found = crate::mega::account::preview_import(&api, link)
                .await
                .map_err(|e| format!("Link {}: {e}", n + 1))?;
            options
                .imports
                .push((link.clone(), found.name().to_string(), found.size));
        }

        let accounts = self.upload_candidates(&options, &job).await?;
        let specs = plan(&inputs, &options, &accounts)?;
        let frozen = self.cfg().uploads.freeze;
        let count = specs.len();
        let cache = self.video.read().unwrap();
        let mut store = self.store.write().unwrap();
        for spec in specs {
            let info = cache.get(&spec.local_path()).cloned().flatten();
            let mut item = upload_item(spec);
            item.held = frozen;
            if let Some(info) = info {
                item.labels = info.labels.clone();
                item.report = Some(info.report.clone()).filter(|r| !r.is_empty());
            }
            store.items.push(item);
        }
        drop(store);
        drop(cache);
        self.wake();
        Ok(count)
    }

    /// Accounts to place uploads in, with the space left after what is already queued.
    async fn upload_candidates(
        self: &Arc<Self>,
        options: &BatchOptions,
        job: &crate::services::Job,
    ) -> Result<Vec<(String, Space)>, String> {
        let reserve = |email: &str, mut space: Space| {
            space.used += self.store.read().unwrap().reserved_for(email);
            space
        };
        if let Some(email) = &options.account {
            job.set_label("Checking free space");
            let open = self.with_account(email).await?;
            let space = self
                .refresh_space(&open)
                .await
                .ok_or("MEGA did not report the account's free space")?;
            return Ok(vec![(email.clone(), reserve(email, space))]);
        }
        let excluded = &self.cfg().uploads.excluded_accounts;
        let mut emails = self.accounts.emails();
        emails.retain(|e| !excluded.contains(e));
        if emails.is_empty() {
            return Err("Every account is excluded from automatic placement".into());
        }
        let total = emails.len();
        job.set_label(format!(
            "Checking free space on {}",
            count(total, "account")
        ));
        let found: Vec<Option<(String, Space)>> = futures_util::stream::iter(emails)
            .map(|email| {
                let core = Arc::clone(self);
                async move {
                    let open = core.open_account(&email, None).await.ok()?;
                    let space = core.refresh_space(&open).await?;
                    Some((email, space))
                }
            })
            .buffered(4)
            .collect()
            .await;
        let usable: Vec<(String, Space)> = found
            .into_iter()
            .flatten()
            .map(|(e, s)| {
                let s = reserve(&e, s);
                (e, s)
            })
            .collect();
        if usable.is_empty() {
            return Err(
                "None of the accounts could be signed in to. Check them on the Accounts page"
                    .into(),
            );
        }
        Ok(usable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transfer::upload::TreeFile;

    fn pick() -> Pick {
        let mut p = Pick::new("/d/Show".into());
        let file = |rel: &str, size| TreeFile {
            rel: rel.into(),
            size,
            modified: 0,
        };
        p.set_input(Input {
            path: "/d/Show".into(),
            is_dir: true,
            size: 6,
            modified: 0,
            files: vec![file("a", 1), file("s/b", 2), file("s/x/c", 3)],
            dirs: vec!["s".into(), "s/x".into()],
        });
        p
    }

    #[test]
    fn branch_checkboxes_follow_what_is_inside() {
        let mut p = pick();
        assert_eq!(p.sizes["s"], 5);
        p.toggle("s/x");
        assert_eq!(
            (p.check("s/x"), p.check("s"), p.check("")),
            (Check::None, Check::Some, Check::Some)
        );
        assert_eq!(p.selection().unwrap().size, 3);
        p.toggle("s");
        assert_eq!(p.check("s"), Check::All);
        // Ticking one item inside a cleared branch brings back only that item.
        p.toggle("s");
        p.toggle("s/x/c");
        let kept: Vec<String> = p
            .selection()
            .unwrap()
            .files
            .iter()
            .map(|f| f.rel.clone())
            .collect();
        assert_eq!(kept, ["a", "s/x/c"]);
        p.toggle("");
        assert_eq!(p.check(""), Check::All);
        p.toggle("");
        assert!(p.selection().is_none());
    }

    #[test]
    fn rows_list_folders_first_and_only_when_open() {
        let mut p = pick();
        let names = |p: &Pick| {
            let mut rows = Vec::new();
            p.rows(0, &mut rows);
            rows.iter().map(|r| r.rel.clone()).collect::<Vec<_>>()
        };
        assert_eq!(names(&p), [""]);
        p.open.insert(String::new());
        p.open.insert("s".into());
        assert_eq!(names(&p), ["", "s", "s/x", "s/b", "a"]);
    }
}
