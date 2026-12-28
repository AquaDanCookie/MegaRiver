//! History: how every transfer and file operation ended, with links and retries.

use crate::services::history::{HistoryEntry, HistoryKind, Outcome};
use crate::services::{Core, UiEvent};
use crate::transfer::format_bytes;
use crate::transfer::scheduler::discard_partial;
use crate::ui::accounts::AccountsUi;
use crate::ui::dialogs::{Confirm, Dialogs};
use crate::ui::fonts;
use crate::ui::theme::ThemeTokens;
use crate::ui::widgets::{
    cell, checkbox, choice, count, danger_button, date_time, muted, named, page_title,
    section_title, tag,
};
use crate::ui::FieldExt;
use egui::{Align, CornerRadius, RichText, Sense, Vec2};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Default, Clone, Copy, PartialEq)]
enum Filter {
    #[default]
    All,
    Kind(HistoryKind),
    Failed,
}

#[derive(Default)]
pub struct HistoryUi {
    query: String,
    filter: Filter,
    checked: HashSet<Uuid>,
    /// Entries to retry once the list is no longer borrowed.
    retry: Vec<Uuid>,
}

const ROW: f32 = 52.0;

impl HistoryUi {
    /// Returns true when the page wants to switch to Accounts.
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<Core>,
        dialogs: &mut Dialogs,
        accounts: &mut AccountsUi,
        tokens: &ThemeTokens,
    ) -> bool {
        let mut jump = false;
        page_title(ui, tokens, "History", "");
        let entries = core.history.entries.read().unwrap();
        let query = self.query.trim().to_lowercase();
        let shown: Vec<&HistoryEntry> = entries
            .iter()
            .filter(|e| match self.filter {
                Filter::All => true,
                // Splits and joins share one filter.
                Filter::Kind(HistoryKind::Split) => {
                    matches!(e.kind, HistoryKind::Split | HistoryKind::Join)
                }
                Filter::Kind(k) => e.kind == k,
                Filter::Failed => e.outcome != Outcome::Completed,
            })
            .filter(|e| query.is_empty() || e.name.to_lowercase().contains(&query))
            .collect();

        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.query)
                    .field()
                    .desired_width(220.0)
                    .hint_text("Filter by name"),
            );
            for (f, label) in [
                (Filter::All, "All"),
                (Filter::Kind(HistoryKind::Download), "Downloads"),
                (Filter::Kind(HistoryKind::Upload), "Uploads"),
                (Filter::Kind(HistoryKind::Split), "Split and join"),
                (Filter::Failed, "Failed or cancelled"),
            ] {
                if choice(ui, tokens, self.filter == f, label) {
                    self.filter = f;
                }
            }
        });
        ui.horizontal_wrapped(|ui| {
            let ticked: Vec<&HistoryEntry> = shown
                .iter()
                .copied()
                .filter(|e| self.checked.contains(&e.id))
                .collect();
            let source = if ticked.is_empty() { &shown } else { &ticked };
            let links: Vec<String> = source.iter().filter_map(|e| e.copyable_link()).collect();
            let scope = if ticked.is_empty() {
                "listed"
            } else {
                "ticked"
            };
            if ui
                .add_enabled(!links.is_empty(), egui::Button::new("Copy Links"))
                .on_hover_text(format!(
                    "Copy the links of the {scope} entries. Private uploads stay private."
                ))
                .clicked()
            {
                let text = format!("{} copied", count(links.len(), "link"));
                core.emit(UiEvent::Copy(links.join("\n"), text));
            }
            if !ticked.is_empty() {
                let failed: Vec<Uuid> = ticked
                    .iter()
                    .filter(|e| can_retry(e))
                    .map(|e| e.id)
                    .collect();
                if !failed.is_empty() && ui.button("Retry").clicked() {
                    self.retry.extend(failed);
                }
                if ui.button("Remove").clicked() {
                    dialogs.confirm = Some(remove_question(&ticked));
                }
            }
            if !entries.is_empty() && ui.add(danger_button(tokens, "Clear History")).clicked() {
                let all: Vec<&HistoryEntry> = entries.iter().collect();
                dialogs.confirm = Some(remove_question(&all));
            }
            muted(ui, tokens, count(shown.len(), "result"));
        });

        if shown.is_empty() {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                if entries.is_empty() {
                    section_title(ui, tokens, "No history yet");
                    muted(
                        ui,
                        tokens,
                        "Finished, failed and cancelled transfers are kept here.",
                    );
                } else {
                    section_title(ui, tokens, "Nothing matches the filter");
                }
            });
            return false;
        }

        ui.add_space(4.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, tokens.scaled(ROW), shown.len(), |ui, range| {
                for e in &shown[range] {
                    jump |= self.row(ui, core, dialogs, accounts, e, tokens);
                }
            });
        drop(shown);
        drop(entries);
        for id in std::mem::take(&mut self.retry) {
            match core.retry_history(id) {
                Ok(()) => core.toast("Added to the queue again"),
                Err(e) => core.fail(e),
            }
        }
        jump
    }

    fn row(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<Core>,
        dialogs: &mut Dialogs,
        accounts: &mut AccountsUi,
        e: &HistoryEntry,
        tokens: &ThemeTokens,
    ) -> bool {
        let (rect, _) = ui.allocate_exact_size(
            Vec2::new(ui.available_width(), tokens.scaled(ROW)),
            Sense::hover(),
        );
        let resp = ui.interact(rect, ui.id().with(e.id), Sense::click());
        let radius = CornerRadius::same(tokens.control_radius as u8);
        let fill = if resp.hovered() {
            tokens.surface_hover
        } else {
            tokens.surface
        };
        ui.painter().rect_filled(rect, radius, fill);
        let mut jump = false;
        let inner = rect.shrink2(Vec2::new(12.0, 0.0));
        ui.scope_builder(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::left_to_right(Align::Center)),
            |ui| {
                let mut ticked = self.checked.contains(&e.id);
                let tick = checkbox(ui, tokens, &mut ticked, "");
                if named(tick, &format!("Tick {}", e.name)).changed() {
                    if ticked {
                        self.checked.insert(e.id);
                    } else {
                        self.checked.remove(&e.id);
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                    ui.menu_button("More", |ui| {
                        jump |= menu(ui, core, dialogs, accounts, e, tokens);
                    });
                    if can_retry(e) && ui.button("Retry").clicked() {
                        self.retry.push(e.id);
                    }
                    let (outcome, color) = if e.deleted_remotely {
                        ("Deleted from MEGA", tokens.danger)
                    } else {
                        let color = match e.outcome {
                            Outcome::Completed => tokens.success,
                            Outcome::Failed => tokens.danger,
                            Outcome::Cancelled => tokens.text_secondary,
                        };
                        (e.outcome.label(), color)
                    };
                    ui.label(
                        RichText::new(outcome)
                            .font(fonts::medium(ui.ctx(), tokens.px(13.0)))
                            .color(color),
                    );
                    let left = ui.available_rect_before_wrap();
                    let half = left.height() / 2.0;
                    let line = tokens.scaled(21.0);
                    let top = egui::Rect::from_min_size(
                        left.min + Vec2::new(0.0, half - line),
                        Vec2::new(left.width() - 8.0, line),
                    );
                    ui.scope_builder(
                        egui::UiBuilder::new()
                            .max_rect(top)
                            .layout(egui::Layout::left_to_right(Align::Center)),
                        |ui| {
                            for l in &e.labels {
                                tag(ui, tokens, l);
                            }
                            let name = RichText::new(&e.name)
                                .size(tokens.px(14.5))
                                .color(tokens.text_primary);
                            ui.add(egui::Label::new(name).truncate().selectable(false));
                        },
                    );
                    let mut detail = format!(
                        "{}, {}, {}",
                        e.kind.label(),
                        date_time(e.time),
                        format_bytes(e.bytes)
                    );
                    if let Some(a) = &e.account {
                        detail.push_str(&format!(", {a}"));
                    }
                    if !e.detail.is_empty() {
                        detail.push_str(&format!(". {}", e.detail));
                    }
                    let bottom = top.translate(Vec2::new(0.0, line - 1.0));
                    let text = RichText::new(&detail)
                        .size(tokens.px(13.0))
                        .color(tokens.text_secondary);
                    cell(ui, bottom, text, Align::Min).on_hover_text(detail);
                });
            },
        );
        resp.context_menu(|ui| jump |= menu(ui, core, dialogs, accounts, e, tokens));
        jump
    }
}

fn can_retry(e: &HistoryEntry) -> bool {
    e.outcome != Outcome::Completed && (e.file.is_some() || e.upload.is_some())
}

/// Removing entries also drops the unfinished data only they could resume.
fn remove_question(entries: &[&HistoryEntry]) -> Confirm {
    let entries: Vec<HistoryEntry> = entries.iter().map(|e| (*e).clone()).collect();
    Confirm::new(
        format!("Remove {}?", count(entries.len(), "history result")),
        "Saved links and the unfinished data of failed or cancelled downloads are deleted too. \
         Finished files, running transfers and everything on MEGA stay.",
        "Remove",
        move |core| {
            // A download that is back in the queue still needs its finished blocks.
            let active: HashSet<std::path::PathBuf> = {
                let store = core.store.read().unwrap();
                store.items.iter().map(|i| i.target_path.clone()).collect()
            };
            for e in &entries {
                if !active.contains(&e.path) {
                    discard_partial(e);
                }
            }
            let ids: Vec<Uuid> = entries.iter().map(|e| e.id).collect();
            core.history.remove(&ids);
        },
    )
}

/// Actions for one entry. Returns true when it switches to the Accounts page.
fn menu(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    dialogs: &mut Dialogs,
    accounts: &mut AccountsUi,
    e: &HistoryEntry,
    tokens: &ThemeTokens,
) -> bool {
    let mut jump = false;
    let mut used = true;
    let uploaded = e.outcome == Outcome::Completed && !e.deleted_remotely;
    let remote = e.remote.clone().filter(|_| uploaded);
    if e.copyable_link().is_some() && ui.button("Copy link").clicked() {
        let link = e.copyable_link().unwrap_or_default();
        core.emit(UiEvent::Copy(link, "Link copied".into()));
    } else if let (Some(handle), Some(email), None, true) = (
        &remote,
        &e.account,
        &e.public_link,
        e.kind == HistoryKind::Upload && ui.button("Create public link").clicked(),
    ) {
        let (id, handle, owner) = (e.id, handle.clone(), email.clone());
        dialogs.confirm = Some(
            Confirm::new(
                "Create a public link?",
                format!("Anyone with the link can open \"{}\" in {email}.", e.name),
                "Create and Copy",
                move |core| {
                    let core2 = Arc::clone(core);
                    core.spawn(async move {
                        let _job = core2.job("Creating the link");
                        let made = async {
                            let open = core2.with_account(&owner).await?;
                            open.session.create_link(&open.drive, &handle).await
                        };
                        match made.await {
                            Ok(link) => {
                                core2
                                    .history
                                    .update(id, |e| e.public_link = Some(link.clone()));
                                core2.emit(UiEvent::Copy(link, "Public link copied".into()));
                            }
                            Err(e) => core2.fail(e),
                        }
                    });
                },
            )
            .harmless(),
        );
    } else if remote.is_some() && ui.button("Show in Accounts").clicked() {
        if let (Some(h), Some(email)) = (&remote, &e.account) {
            accounts.show_item(core, email, h);
            jump = true;
        }
    } else if !e.path.as_os_str().is_empty() && ui.button("Open folder").clicked() {
        let folder = e.path.parent().unwrap_or(&e.path);
        if let Err(err) = crate::ui::outside::open(folder) {
            core.fail(format!("Could not open {}: {err}", folder.display()));
        }
    } else if ui.button("Remove from History").clicked() {
        dialogs.confirm = Some(remove_question(&[e]));
    } else if remote.is_some()
        && ui
            .button(RichText::new("Delete from MEGA").color(tokens.danger_on_control()))
            .clicked()
    {
        if let (Some(h), Some(email)) = (remote, e.account.clone()) {
            dialogs.confirm = Some(delete_question(&e.name, email, h));
        }
    } else {
        used = false;
    }
    if used {
        ui.close_menu();
    }
    jump
}

pub fn delete_question(name: &str, email: String, handle: String) -> Confirm {
    Confirm::new(
        "Delete from MEGA?",
        format!(
            "\"{name}\" is deleted from {email} for good, with everything in it if it is a \
             folder. Local files stay."
        ),
        "Delete from MEGA",
        move |core| core.delete_uploaded(email, handle),
    )
}
