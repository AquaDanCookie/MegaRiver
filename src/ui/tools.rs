//! File tools: split large files, join parts and open link containers.

use crate::mega::containers::parse_elc_or_text_container;
use crate::services::history::{HistoryEntry, HistoryKind, Outcome};
use crate::services::sources::read_text;
use crate::services::{Core, UiEvent};
use crate::tools::{find_parts, split_file, Checksum};
use crate::transfer::format_bytes;
use crate::ui::theme::ThemeTokens;
use crate::ui::widgets::{
    card, checkbox, count, form_row, muted, page_end, page_title, path_row, primary_button,
    problem, section_title,
};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

type Outcomes = Arc<Mutex<Option<Result<String, String>>>>;

/// One running or finished operation.
#[derive(Default)]
struct Work {
    pending: Option<Outcomes>,
    result: Option<Result<String, String>>,
}

impl Work {
    fn begin(&mut self) -> Outcomes {
        let slot = Outcomes::default();
        self.pending = Some(Arc::clone(&slot));
        self.result = None;
        slot
    }

    fn show(&mut self, ui: &mut egui::Ui, tokens: &ThemeTokens) {
        if let Some(slot) = &self.pending {
            let done = slot.lock().unwrap().take();
            if done.is_some() {
                self.result = done;
                self.pending = None;
            }
        }
        match &self.result {
            Some(Ok(t)) => {
                ui.label(
                    egui::RichText::new(t)
                        .size(tokens.px(13.5))
                        .color(tokens.success),
                );
            }
            Some(Err(e)) => problem(ui, tokens, e),
            None => {}
        }
    }
}

pub struct ToolsUi {
    split_input: String,
    split_dir: String,
    split_mb: u64,
    checksum: bool,
    split_delete: bool,
    split: Work,
    join_input: String,
    join_delete: bool,
    join: Work,
}

impl Default for ToolsUi {
    fn default() -> Self {
        Self {
            split_input: String::new(),
            split_dir: String::new(),
            split_mb: 1024,
            checksum: true,
            split_delete: false,
            split: Work::default(),
            join_input: String::new(),
            join_delete: false,
            join: Work::default(),
        }
    }
}

impl ToolsUi {
    pub fn show(&mut self, ui: &mut egui::Ui, core: &Arc<Core>, tokens: &ThemeTokens) {
        page_title(ui, tokens, "File Tools", "");
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                card(ui, tokens, |ui| self.split_card(ui, core, tokens));
                ui.add_space(8.0);
                card(ui, tokens, |ui| self.join_card(ui, core, tokens));
                ui.add_space(8.0);
                card(ui, tokens, |ui| containers(ui, core, tokens));
                page_end(ui);
            });
    }

    fn split_card(&mut self, ui: &mut egui::Ui, core: &Arc<Core>, tokens: &ThemeTokens) {
        section_title(ui, tokens, "Split a File");
        muted(
            ui,
            tokens,
            "Writes numbered parts such as film.mkv.part1-3. MegaRiver and MegaBasterd2 can join them.",
        );
        let busy = self.split.pending.is_some();
        ui.add_enabled_ui(!busy, |ui| {
            form_row(ui, tokens, "File", |ui| {
                if path_row(ui, &mut self.split_input, "Choose a file", false) {
                    self.split_delete = false;
                    let folder = PathBuf::from(self.split_input.trim());
                    if let Some(p) = folder.parent() {
                        self.split_dir = p.display().to_string();
                    }
                }
            });
            form_row(ui, tokens, "Save parts in", |ui| {
                path_row(ui, &mut self.split_dir, "Folder", true)
            });
            form_row(ui, tokens, "Part size", |ui| {
                crate::ui::field::number(
                    ui,
                    egui::DragValue::new(&mut self.split_mb)
                        .range(1..=1_000_000)
                        .speed(10)
                        .suffix(" MB"),
                    "Part size",
                );
            });
            checkbox(ui, tokens, &mut self.checksum, "Add a .sha1 checksum file");
            checkbox(
                ui,
                tokens,
                &mut self.split_delete,
                "Delete the original after splitting",
            );
            let input = PathBuf::from(self.split_input.trim());
            let ready = input.is_file() && !self.split_dir.trim().is_empty();
            if ui
                .add_enabled(ready, primary_button(tokens, "Split File"))
                .clicked()
            {
                self.start_split(core, input);
            }
        });
        self.split.show(ui, tokens);
    }

    fn start_split(&mut self, core: &Arc<Core>, input: PathBuf) {
        let slot = self.split.begin();
        let dir = PathBuf::from(self.split_dir.trim());
        let (bytes, checksum) = (self.split_mb * 1024 * 1024, self.checksum);
        let delete = std::mem::take(&mut self.split_delete);
        let core2 = Arc::clone(core);
        core.spawn(async move {
            let guard = core2.job("Splitting");
            let size = std::fs::metadata(&input).map_or(0, |m| m.len());
            let (job, source) = (Arc::clone(&guard.job), input.clone());
            let result = tokio::task::spawn_blocking(move || {
                let before = std::fs::metadata(&source).and_then(|m| Ok((m.len(), m.modified()?)));
                let made = split_file(&source, &dir, bytes, checksum, &mut |done, total| {
                    job.set_label(format!("Splitting: {}%", done * 100 / total.max(1)));
                    !job.is_cancelled()
                })?;
                let mut note = "";
                if delete {
                    let after =
                        std::fs::metadata(&source).and_then(|m| Ok((m.len(), m.modified()?)));
                    let parts = &made[..made.len() - usize::from(checksum)];
                    let same = matches!((&before, &after), (Ok(a), Ok(b)) if a == b);
                    let verified = same
                        && parts_match(&source, parts, &mut |done, total| {
                            job.set_label(format!(
                                "Checking the parts: {}%",
                                done * 100 / total.max(1)
                            ));
                            !job.is_cancelled()
                        });
                    note = if verified && std::fs::remove_file(&source).is_ok() {
                        ". The original was deleted"
                    } else {
                        ". The original was kept because the parts could not be verified"
                    };
                }
                Ok::<_, String>((made.len() - usize::from(checksum), note))
            })
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
            let name = input.file_name().unwrap_or_default().to_string_lossy();
            let outcome = if result.is_ok() {
                Outcome::Completed
            } else {
                Outcome::Failed
            };
            let mut entry = HistoryEntry::new(
                HistoryKind::Split,
                outcome,
                name.into(),
                size,
                input.clone(),
            );
            let shown = result.map(|(n, note)| format!("{} written{note}", count(n, "part")));
            entry.detail = shown.clone().unwrap_or_else(|e| e);
            core2.history.add(entry);
            *slot.lock().unwrap() = Some(shown);
            core2.repaint();
        });
    }

    fn join_card(&mut self, ui: &mut egui::Ui, core: &Arc<Core>, tokens: &ThemeTokens) {
        section_title(ui, tokens, "Join Parts");
        muted(
            ui,
            tokens,
            "Choose any part of a set. The others are found in the same folder, and the result is \
             checked against its .sha1 file if there is one.",
        );
        let busy = self.join.pending.is_some();
        ui.add_enabled_ui(!busy, |ui| {
            form_row(ui, tokens, "Any part", |ui| {
                if path_row(ui, &mut self.join_input, "film.mkv.part1-3", false) {
                    self.join_delete = false;
                    self.join.result = None;
                }
            });
            checkbox(
                ui,
                tokens,
                &mut self.join_delete,
                "Delete the parts after the joined file is verified",
            );
            let input = PathBuf::from(self.join_input.trim());
            let set = if self.join_input.trim().is_empty() {
                None
            } else {
                Some(find_parts(&input))
            };
            let ready = match &set {
                Some(Ok((name, parts))) => {
                    muted(
                        ui,
                        tokens,
                        format!("{} make {name}", count(parts.len(), "part")),
                    );
                    true
                }
                Some(Err(e)) => {
                    problem(ui, tokens, e);
                    false
                }
                None => false,
            };
            if ui
                .add_enabled(ready, primary_button(tokens, "Join Parts"))
                .clicked()
            {
                let slot = self.join.begin();
                let delete = std::mem::take(&mut self.join_delete);
                let core2 = Arc::clone(core);
                core.spawn(async move {
                    let result = Arc::clone(&core2).join_files(input, None, delete).await;
                    let shown = result.and_then(|j| {
                        let text = format!("{} ({})", j.path.display(), format_bytes(j.bytes));
                        match j.checksum {
                            Checksum::Matches => Ok(format!("Joined {text}. The checksum matches")),
                            Checksum::Missing => Ok(format!("Joined {text}")),
                            Checksum::Mismatch => Err(format!(
                                "{text} does not match its .sha1 checksum. All files were kept"
                            )),
                        }
                    });
                    *slot.lock().unwrap() = Some(shown);
                    core2.repaint();
                });
            }
        });
        self.join.show(ui, tokens);
    }
}

/// Whether the parts together are byte for byte the source.
fn parts_match(
    source: &std::path::Path,
    parts: &[PathBuf],
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> bool {
    use std::io::Read;
    let mut compare = || -> std::io::Result<bool> {
        let mut whole = std::fs::File::open(source)?;
        let total = whole.metadata()?.len();
        let (mut a, mut b) = (vec![0u8; 1 << 20], vec![0u8; 1 << 20]);
        let mut done = 0;
        for p in parts {
            let mut part = std::fs::File::open(p)?;
            loop {
                let n = part.read(&mut a)?;
                if n == 0 {
                    break;
                }
                whole.read_exact(&mut b[..n])?;
                done += n as u64;
                if a[..n] != b[..n] || !progress(done, total) {
                    return Ok(false);
                }
            }
        }
        Ok(done == total)
    };
    compare().unwrap_or(false)
}

fn containers(ui: &mut egui::Ui, core: &Arc<Core>, tokens: &ThemeTokens) {
    section_title(ui, tokens, "Link Containers");
    muted(
        ui,
        tokens,
        "Puts the links of a DLC, ELC or text file in the download editor. Opening a DLC sends \
         its key identifier to JDownloader's key service.",
    );
    ui.horizontal(|ui| {
        if ui.button("Open DLC").clicked() {
            let picked = crate::ui::outside::pick_file(Some(("DLC container", &["dlc"])), None);
            if let Some(p) = picked {
                core.spawn(Arc::clone(core).import_dlc(p));
            }
        }
        if ui.button("Open ELC or Text File").clicked() {
            let picked =
                crate::ui::outside::pick_file(Some(("ELC or text", &["elc", "txt"])), None);
            if let Some(p) = picked {
                match read_text(&p).and_then(|t| parse_elc_or_text_container(&t)) {
                    Ok(links) => core.emit(UiEvent::AddLinks(links.join("\n"))),
                    Err(e) => core.fail(e),
                }
            }
        }
    });
}
