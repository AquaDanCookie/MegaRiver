//! Accounts: sign-ins, the files in each drive, checks, backups and mailboxes.

use crate::mega::account::{Drive, NodeKind, Session};
use crate::services::accounts::{
    export_accounts, parse_account_lines, read_account_backup, Account, AccountStatus,
};
use crate::services::automation::Event;
use crate::services::drive::{outermost, CheckResult, Hit};
use crate::services::{doctor, Core, UiEvent};
use crate::transfer::format_bytes;
use crate::ui::dialogs::{dialog_title, modal, Confirm, Dialogs};
use crate::ui::folder_picker::natural_cmp;
use crate::ui::theme::ThemeTokens;
use crate::ui::tree::{tree_row, TreeRow, ROW_H};
use crate::ui::widgets::{
    button_row, card, cell, checkbox, choice, count, date_time, focus_first, muted, named,
    page_title, primary_button, problem, secret_field, section_title,
};
use crate::ui::FieldExt;
use egui::{Align, Color32, CornerRadius, RichText, Sense, Stroke, Vec2};
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Default, PartialEq, Clone, Copy)]
enum Sort {
    #[default]
    Email,
    Free,
}

#[derive(Default)]
struct ImportDraft {
    text: String,
    update: bool,
    temporary: bool,
    /// A `.mb2accounts` backup or a MegaDoctor folder waiting for its password.
    file: Option<(PathBuf, bool)>,
    password: String,
    shown: bool,
    error: Option<String>,
}

enum Popup {
    Import(ImportDraft),
    Export {
        password: String,
        repeat: String,
        shown: bool,
        error: Option<String>,
    },
    NewFolder {
        parent: String,
        name: String,
    },
    Rename {
        handle: String,
        name: String,
    },
    Recovery {
        email: String,
        password: String,
        shown: bool,
    },
    RecoveryKey {
        email: String,
        key: String,
        since: Instant,
    },
    Report(Option<CheckResult>),
    Mail(MailView),
}

impl Popup {
    /// Separate names, so one popup doesn't start at the size of another.
    fn id(&self) -> &'static str {
        match self {
            Popup::Import(_) => "import",
            Popup::Export { .. } => "export",
            Popup::NewFolder { .. } => "new_folder",
            Popup::Rename { .. } => "rename",
            Popup::Recovery { .. } => "recovery",
            Popup::RecoveryKey { .. } => "recovery_key",
            Popup::Report(_) => "report",
            Popup::Mail(_) => "mail",
        }
    }
}

#[derive(Default)]
struct MailView {
    emails: Vec<String>,
    current: usize,
    password: String,
    shown: bool,
    message: Option<String>,
}

/// Files picked with Copy or Cut, waiting for a destination.
struct Clip {
    email: String,
    handles: Vec<String>,
    cut: bool,
}

#[derive(Default)]
pub struct AccountsUi {
    filter: String,
    sort: Sort,
    only_available: bool,
    checked: HashSet<String>,
    pub selected: Option<String>,
    open: HashSet<String>,
    nodes: HashSet<String>,
    #[cfg(test)]
    selected_name: Option<String>,
    /// Node to scroll to after a jump from another page.
    reveal: Option<String>,
    find: String,
    hits: Option<Vec<Hit>>,
    clip: Option<Clip>,
    popup: Option<Popup>,
    /// Folder sizes of the tree on screen, worked out again when it changes.
    sizes: Option<((String, u64), HashMap<String, u64>)>,
    focus_filter: bool,
}

impl AccountsUi {
    /// Opens the drive of `email` at one item.
    pub fn show_item(&mut self, core: &Core, email: &str, handle: &str) {
        self.selected = Some(email.to_string());
        self.filter.clear();
        self.hits = None;
        self.nodes = HashSet::from([handle.to_string()]);
        self.reveal = Some(handle.to_string());
        if let Some(tree) = core.accounts.tree(&core.vault, email) {
            let tree = tree.read().unwrap();
            let mut cur = tree.nodes.get(handle).map(|n| n.parent.clone());
            while let Some(h) = cur.filter(|h| !h.is_empty()) {
                cur = tree.nodes.get(&h).map(|n| n.parent.clone());
                self.open.insert(h);
            }
        }
    }

    pub fn show_recovery_key(&mut self, email: String, key: String) {
        self.popup = Some(Popup::RecoveryKey {
            email,
            key,
            since: Instant::now(),
        });
    }

    #[cfg(test)]
    pub fn open_popup(&mut self, export: bool) {
        self.popup = Some(if export {
            Popup::Export {
                password: String::new(),
                repeat: String::new(),
                shown: false,
                error: None,
            }
        } else {
            Popup::Import(ImportDraft::default())
        });
    }

    /// Name of the last single row that was clicked, for choosing how to open its menu.
    #[cfg(test)]
    pub fn has_selected(&self, name: &str) -> bool {
        self.nodes.len() == 1 && self.selected_name.as_deref() == Some(name)
    }

    #[cfg(test)]
    pub fn popup_name(&self) -> Option<&'static str> {
        self.popup.as_ref().map(Popup::id)
    }

    #[cfg(test)]
    pub fn close_popup(&mut self) {
        self.popup = None;
    }

    fn visible(&self, core: &Core) -> Vec<Account> {
        let query = self.filter.trim().to_lowercase();
        let mut list: Vec<Account> = core
            .accounts
            .list
            .read()
            .unwrap()
            .iter()
            .filter(|a| query.is_empty() || a.email.contains(&query))
            .filter(|a| !self.only_available || !matches!(a.status, AccountStatus::Failed(_)))
            .cloned()
            .collect();
        match self.sort {
            Sort::Email => list.sort_by(|a, b| a.email.cmp(&b.email)),
            Sort::Free => list.sort_by_key(|a| std::cmp::Reverse(a.space.map_or(0, |s| s.free()))),
        }
        list
    }

    /// The ticked accounts, or every listed one when none is ticked.
    fn targets(&self, list: &[Account]) -> Vec<String> {
        let ticked: Vec<String> = list
            .iter()
            .filter(|a| self.checked.contains(&a.email))
            .map(|a| a.email.clone())
            .collect();
        if ticked.is_empty() {
            list.iter().map(|a| a.email.clone()).collect()
        } else {
            ticked
        }
    }

    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<Core>,
        dialogs: &mut Dialogs,
        tokens: &ThemeTokens,
    ) {
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::F)) {
            self.focus_filter = true;
        }
        let list = self.visible(core);
        let all = core.accounts.list.read().unwrap().len();
        let free: u64 = list.iter().filter_map(|a| a.space).map(|s| s.free()).sum();
        page_title(ui, tokens, "Accounts", "");
        ui.horizontal_wrapped(|ui| {
            if ui.add(primary_button(tokens, "Add Accounts")).clicked() {
                self.popup = Some(Popup::Import(ImportDraft::default()));
            }
            let targets = self.targets(&list);
            let ticked = list.iter().any(|a| self.checked.contains(&a.email));
            let scope = if ticked { "ticked" } else { "listed" };
            if ui
                .add_enabled(!targets.is_empty(), egui::Button::new("Check"))
                .on_hover_text(format!(
                    "Sign in to every {scope} account and refresh its free space and files"
                ))
                .clicked()
            {
                self.start_check(core, dialogs, targets.clone());
            }
            if ui
                .add_enabled(!targets.is_empty(), egui::Button::new("Copy Emails"))
                .on_hover_text(format!("Copy the address of every {scope} account"))
                .clicked()
            {
                let text = format!("{} copied", count(targets.len(), "email"));
                core.emit(UiEvent::Copy(targets.join("\n"), text));
            }
            if ui
                .add_enabled(!targets.is_empty(), egui::Button::new("Export"))
                .on_hover_text(format!(
                    "Save every {scope} account with its password to an encrypted file"
                ))
                .clicked()
            {
                self.popup = Some(Popup::Export {
                    password: String::new(),
                    repeat: String::new(),
                    shown: false,
                    error: None,
                });
            }
            if ticked {
                if ui
                    .button("Read Emails")
                    .on_hover_text("Open the Mail.tm mailboxes of the ticked accounts")
                    .clicked()
                {
                    self.open_mail(core, targets.clone());
                }
                if ui.button("Remove").clicked() {
                    let names = targets.join("\n");
                    let emails = targets.clone();
                    dialogs.confirm = Some(Confirm::new(
                        format!("Remove {}?", count(emails.len(), "account")),
                        format!(
                            "They are removed from MegaRiver only. Files on MEGA stay.\n\n{names}"
                        ),
                        "Remove",
                        move |core| {
                            for e in &emails {
                                core.accounts.remove(&core.vault, e);
                            }
                        },
                    ));
                }
            }
            if !core.check.read().unwrap().rows.is_empty() && ui.button("Last Check").clicked() {
                self.popup = Some(Popup::Report(None));
            }
        });
        if all == 0 {
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                section_title(ui, tokens, "No accounts yet");
                muted(
                    ui,
                    tokens,
                    "Public downloads work without one. Uploads and your own files need an account.",
                );
            });
            self.show_popup(ui.ctx(), core, dialogs, tokens);
            return;
        }
        ui.horizontal_wrapped(|ui| {
            let field = ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .field()
                    .desired_width(200.0)
                    .hint_text("Filter by email"),
            );
            if std::mem::take(&mut self.focus_filter) {
                field.request_focus();
            }
            for (sort, label) in [(Sort::Email, "By email"), (Sort::Free, "By free space")] {
                if choice(ui, tokens, self.sort == sort, label) {
                    self.sort = sort;
                }
            }
            checkbox(ui, tokens, &mut self.only_available, "Hide failed");
            let total = if list.iter().any(|a| a.space.is_some()) {
                format!("{} of {all}, {} free", list.len(), format_bytes(free))
            } else {
                format!("{} of {all}", list.len())
            };
            // Moves to the next line as a whole when there is no room.
            ui.add(
                egui::Label::new(
                    RichText::new(total)
                        .size(tokens.px(13.5))
                        .color(tokens.text_secondary),
                )
                .extend(),
            );
        });
        ui.horizontal(|ui| {
            let find = ui.add(
                egui::TextEdit::singleline(&mut self.find)
                    .field()
                    .desired_width(320.0)
                    .hint_text("Find files in every drive, by name or public link"),
            );
            let enter = find.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (ui.button("Find").clicked() || enter) && !self.find.trim().is_empty() {
                self.hits = Some(core.search_drives(&self.find));
                let core2 = Arc::clone(core);
                core.spawn(async move { core2.trigger(Event::Search) });
            }
            if self.hits.is_some() && ui.button("Close Results").clicked() {
                self.hits = None;
            }
        });

        if self.selected.is_none() {
            self.selected = list.first().map(|a| a.email.clone());
        }
        let size = ui.available_size();
        let gap = 12.0;
        if size.x >= 640.0 {
            let left = (size.x * 0.38).clamp(240.0, 380.0);
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                self.pane(ui, Vec2::new(left, size.y), tokens, |me, ui| {
                    me.account_rows(ui, core, dialogs, &list, tokens)
                });
                let right = Vec2::new(ui.available_width(), size.y);
                self.pane(ui, right, tokens, |me, ui| {
                    me.right(ui, core, dialogs, tokens)
                });
            });
        } else {
            let top = (size.y * 0.35).max(110.0);
            self.pane(ui, Vec2::new(size.x, top), tokens, |me, ui| {
                me.account_rows(ui, core, dialogs, &list, tokens)
            });
            let rest = Vec2::new(size.x, ui.available_height());
            self.pane(ui, rest, tokens, |me, ui| {
                me.right(ui, core, dialogs, tokens)
            });
        }
        self.show_popup(ui.ctx(), core, dialogs, tokens);
    }

    fn pane(
        &mut self,
        ui: &mut egui::Ui,
        size: Vec2,
        tokens: &ThemeTokens,
        add: impl FnOnce(&mut Self, &mut egui::Ui),
    ) {
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let radius = CornerRadius::same(tokens.card_radius as u8);
        ui.painter().rect_filled(rect, radius, tokens.surface);
        let inner = rect.shrink(8.0);
        // A detached child, so the pane itself decides where the next one starts.
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(inner)
                .layout(egui::Layout::top_down(Align::Min)),
        );
        child.set_clip_rect(inner.intersect(ui.clip_rect()));
        add(self, &mut child);
    }

    fn right(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<Core>,
        dialogs: &mut Dialogs,
        tokens: &ThemeTokens,
    ) {
        if self.hits.is_some() {
            self.results(ui, core, tokens);
        } else {
            self.drive(ui, core, dialogs, tokens);
        }
    }

    fn account_rows(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<Core>,
        dialogs: &mut Dialogs,
        list: &[Account],
        tokens: &ThemeTokens,
    ) {
        let row_h = tokens.scaled(46.0);
        if list.is_empty() {
            muted(ui, tokens, "No account matches the filter.");
            return;
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical()
            .id_salt("account_rows")
            .auto_shrink([false, false])
            .show_rows(ui, row_h, list.len(), |ui, range| {
                for a in &list[range] {
                    let id = ui.id().with(("account", &a.email));
                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new(ui.available_width(), row_h),
                        Sense::hover(),
                    );
                    let resp = ui.interact(rect, id, Sense::click());
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            self.selected.as_ref() == Some(&a.email),
                            &a.email,
                        )
                    });
                    let selected = self.selected.as_ref() == Some(&a.email);
                    let fill = if selected && resp.hovered() {
                        tokens.selected_hover()
                    } else if selected {
                        tokens.surface_selected
                    } else if resp.hovered() {
                        tokens.surface_hover
                    } else {
                        Color32::TRANSPARENT
                    };
                    ui.painter().rect_filled(rect, CornerRadius::same(4), fill);
                    if resp.has_focus() {
                        ui.painter().rect_stroke(
                            rect,
                            CornerRadius::same(4),
                            Stroke::new(1.5_f32, tokens.accent_text),
                            egui::StrokeKind::Inside,
                        );
                    }
                    let mut ticked = self.checked.contains(&a.email);
                    let tick = egui::Rect::from_min_size(
                        rect.min + Vec2::new(8.0, 0.0),
                        Vec2::new(20.0, row_h),
                    );
                    let changed = ui
                        .scope_builder(
                            egui::UiBuilder::new()
                                .max_rect(tick)
                                .layout(egui::Layout::left_to_right(Align::Center)),
                            |ui| {
                                let tick = checkbox(ui, tokens, &mut ticked, "");
                                named(tick, &format!("Tick {}", a.email)).changed()
                            },
                        )
                        .inner;
                    if changed {
                        if ticked {
                            self.checked.insert(a.email.clone());
                        } else {
                            self.checked.remove(&a.email);
                        }
                    }
                    let x = rect.left() + 38.0;
                    let line = |y: f32, h: f32| {
                        egui::Rect::from_min_max(
                            egui::pos2(x, rect.top() + y),
                            egui::pos2(rect.right() - 8.0, rect.top() + y + h),
                        )
                    };
                    cell(
                        ui,
                        line(tokens.scaled(4.0), tokens.scaled(20.0)),
                        RichText::new(&a.email)
                            .size(tokens.px(14.0))
                            .color(tokens.text_primary),
                        Align::Min,
                    );
                    let (state, color) = self.state_of(core, a, tokens);
                    let space = match a.space {
                        Some(s) => format!("{state}, {} free", format_bytes(s.free())),
                        None => state,
                    };
                    cell(
                        ui,
                        line(tokens.scaled(24.0), tokens.scaled(18.0)),
                        RichText::new(space).size(tokens.px(13.0)).color(color),
                        Align::Min,
                    );
                    if resp.clicked() {
                        self.selected = Some(a.email.clone());
                        self.nodes.clear();
                        self.hits = None;
                    }
                    resp.context_menu(|ui| self.account_menu(ui, core, dialogs, a, tokens));
                }
            });
    }

    fn state_of(&self, core: &Core, a: &Account, tokens: &ThemeTokens) -> (String, Color32) {
        if core.accounts.connected(&a.email).is_some() {
            return ("Signed in".into(), tokens.success);
        }
        match &a.status {
            AccountStatus::NeedsCode => ("Needs a two-factor code".into(), tokens.warning),
            AccountStatus::Failed(e) => (e.clone(), tokens.danger),
            AccountStatus::Checked => {
                let when = a.checked_at.map(date_time).unwrap_or_default();
                (format!("Checked {when}"), tokens.text_secondary)
            }
            AccountStatus::Unchecked if a.password.is_none() => {
                ("No password saved".into(), tokens.warning)
            }
            AccountStatus::Unchecked => ("Not checked yet".into(), tokens.text_secondary),
        }
    }

    fn account_menu(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<Core>,
        dialogs: &mut Dialogs,
        a: &Account,
        tokens: &ThemeTokens,
    ) {
        let email = a.email.clone();
        let connected = core.accounts.connected(&email).is_some();
        let mut close = true;
        if ui
            .button(if connected { "Refresh" } else { "Sign in" })
            .clicked()
        {
            core.refresh_account(&email);
        } else if connected && ui.button("Sign out").clicked() {
            let core2 = Arc::clone(core);
            core.spawn(async move { core2.close_account(&email, true).await });
        } else if ui.button("Copy email").clicked() {
            core.emit(UiEvent::Copy(email, "Address copied".into()));
        } else if ui.button("Copy all public links").clicked() {
            let links = core
                .accounts
                .connected(&email)
                .map(|o| {
                    let tree = o.drive.read().unwrap();
                    let mut l: Vec<String> = tree
                        .nodes
                        .keys()
                        .filter_map(|h| tree.public_url(h))
                        .collect();
                    l.sort();
                    l
                })
                .unwrap_or_default();
            if links.is_empty() {
                let why = if connected {
                    "This drive has no public links"
                } else {
                    "Sign in first: saved drives don't contain link keys"
                };
                core.fail(why);
            } else {
                let text = format!("{} copied", count(links.len(), "public link"));
                core.emit(UiEvent::Copy(links.join("\n"), text));
            }
        } else if ui.button("Create links for everything").clicked() {
            self.confirm_links(core, dialogs, &email, true);
        } else if ui.button("Remove all public links").clicked() {
            self.confirm_links(core, dialogs, &email, false);
        } else if ui.button("Read emails").clicked() {
            self.open_mail(core, vec![email]);
        } else if ui.button("Open MEGA in a private window").clicked() {
            if let Err(e) = crate::services::desktop::open_private("https://mega.nz/login") {
                core.fail(e);
            }
        } else if ui.button("Show recovery key").clicked() {
            self.popup = Some(Popup::Recovery {
                email,
                password: String::new(),
                shown: false,
            });
        } else if ui
            .button(RichText::new("Empty account").color(tokens.danger_on_control()))
            .clicked()
        {
            self.confirm_empty(core, dialogs, &email, false);
        } else {
            close = false;
        }
        if close {
            ui.close_menu();
        }
    }

    fn confirm_links(&self, core: &Core, dialogs: &mut Dialogs, email: &str, create: bool) {
        let Some(tree) = core.accounts.tree(&core.vault, email) else {
            core.fail("Sign in to this account first");
            return;
        };
        let tree = tree.read().unwrap();
        let handles: Vec<String> = if create {
            tree.children_of(&tree.root)
                .map(|n| n.handle.clone())
                .collect()
        } else {
            let with = tree.nodes.values().filter(|n| n.public.is_some());
            with.map(|n| n.handle.clone()).collect()
        };
        if handles.is_empty() {
            core.fail(if create {
                "This drive is empty"
            } else {
                "This drive has no public links"
            });
            return;
        }
        let dirs = handles.iter().filter(|h| tree.nodes[*h].is_dir()).count();
        let what = format!(
            "{} and {} in {email}",
            count(dirs, "folder"),
            count(handles.len() - dirs, "file")
        );
        let email = email.to_string();
        dialogs.confirm = Some(if create {
            Confirm::new(
                "Create public links?",
                format!("{what} get a link. Anyone with a link can open that item and everything in it."),
                "Create Links",
                move |core| core.drive_copy_links(&email, handles),
            )
            .harmless()
        } else {
            Confirm::new(
                "Remove public links?",
                format!("The links to {what} stop working."),
                "Remove Links",
                move |core| core.drive_revoke_links(&email, handles),
            )
        });
    }

    fn confirm_empty(&self, core: &Core, dialogs: &mut Dialogs, email: &str, trash_only: bool) {
        let Some(open) = core.accounts.connected(email) else {
            core.fail("Sign in to this account first");
            return;
        };
        let tree = open.drive.read().unwrap();
        let below = |h: &str| tree.subtree(h).len().saturating_sub(1);
        let trash = below(&tree.trash);
        let total = if trash_only {
            trash
        } else {
            trash + below(&tree.root)
        };
        if total == 0 {
            core.fail("There is nothing to delete");
            return;
        }
        let owner = email.to_string();
        let action = move |core: &Arc<Core>| core.drive_empty(&owner, total, trash_only);
        dialogs.confirm = Some(if trash_only {
            Confirm::new(
                "Empty the Rubbish Bin?",
                format!(
                    "{} of {email} will be deleted for good.",
                    count(total, "item")
                ),
                "Empty Rubbish Bin",
                action,
            )
        } else {
            Confirm::new(
                "Delete everything in this account?",
                format!(
                    "All {} in the Cloud Drive and Rubbish Bin of {email} will be deleted for \
                     good. MEGA cannot restore them.",
                    count(total, "item")
                ),
                "Delete Everything",
                action,
            )
            .typed(email)
        });
    }

    fn start_check(&mut self, core: &Arc<Core>, dialogs: &mut Dialogs, emails: Vec<String>) {
        let n = emails.len();
        let run = move |core: &Arc<Core>| core.spawn(Arc::clone(core).check_accounts(emails));
        if n == 1 {
            run(core);
            return;
        }
        dialogs.confirm = Some(
            Confirm::new(
                format!("Check {}?", count(n, "account")),
                "MegaRiver signs in to each one in turn and refreshes its free space and file \
                 list. MEGA may send a sign-in email for accounts without a saved session.",
                "Check",
                run,
            )
            .harmless(),
        );
    }

    fn open_mail(&mut self, core: &Core, emails: Vec<String>) {
        core.mail.clear();
        self.popup = Some(Popup::Mail(MailView {
            emails,
            ..Default::default()
        }));
    }

    fn results(&mut self, ui: &mut egui::Ui, core: &Arc<Core>, tokens: &ThemeTokens) {
        let hits = self.hits.clone().unwrap_or_default();
        ui.horizontal(|ui| {
            section_title(ui, tokens, &count(hits.len(), "result"));
            if !hits.is_empty() && ui.button("Copy Paths").clicked() {
                let text: Vec<String> = hits
                    .iter()
                    .map(|h| format!("{}  {}", h.email, h.path))
                    .collect();
                core.emit(UiEvent::Copy(text.join("\n"), "Paths copied".into()));
            }
        });
        if hits.is_empty() {
            muted(
                ui,
                tokens,
                "Nothing found in the saved drives. Check the accounts to update their file lists.",
            );
            return;
        }
        let mut jump = None;
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical()
            .id_salt("find_results")
            .auto_shrink([false, false])
            .show_rows(ui, ROW_H, hits.len(), |ui, range| {
                for h in &hits[range] {
                    let name = format!("{}  ({})", h.path, h.email);
                    let detail = if h.size > 0 {
                        format_bytes(h.size)
                    } else {
                        String::new()
                    };
                    let r = tree_row(
                        ui,
                        ui.id().with((&h.email, &h.handle)),
                        &TreeRow {
                            depth: 0,
                            name: &name,
                            detail,
                            check: None,
                            expanded: h.is_dir.then_some(false),
                            selected: false,
                            labels: &[],
                        },
                        tokens,
                    );
                    if r.response.on_hover_text("Show in its drive").clicked() {
                        jump = Some((h.email.clone(), h.handle.clone()));
                    }
                }
            });
        if let Some((email, handle)) = jump {
            self.show_item(core, &email, &handle);
        }
    }

    fn folder_sizes(&mut self, email: &str, tree: &Drive) -> &HashMap<String, u64> {
        // A sum over size and place, so moving a file changes it too.
        let state = tree.nodes.iter().fold(0u64, |sum, (handle, n)| {
            let mut h = std::hash::DefaultHasher::new();
            (handle, &n.parent, n.size).hash(&mut h);
            sum.wrapping_add(h.finish())
        });
        let key = (email.to_string(), state);
        if self.sizes.as_ref().is_none_or(|(k, _)| *k != key) {
            let mut sizes: HashMap<String, u64> = HashMap::new();
            for n in tree.nodes.values().filter(|n| !n.is_dir()) {
                let mut cur = &n.parent;
                for _ in 0..256 {
                    *sizes.entry(cur.clone()).or_default() += n.size;
                    match tree.nodes.get(cur) {
                        Some(p) => cur = &p.parent,
                        None => break,
                    }
                }
            }
            self.sizes = Some((key, sizes));
        }
        &self.sizes.as_ref().unwrap().1
    }

    fn rows(&self, tree: &Drive, sizes: &HashMap<String, u64>) -> Vec<(String, usize)> {
        fn walk(
            me: &AccountsUi,
            tree: &Drive,
            sizes: &HashMap<String, u64>,
            parent: &str,
            depth: usize,
            out: &mut Vec<(String, usize)>,
        ) {
            let mut kids: Vec<_> = tree.children_of(parent).collect();
            let size = |n: &crate::mega::account::Node| {
                if n.is_dir() {
                    sizes.get(&n.handle).copied().unwrap_or(0)
                } else {
                    n.size
                }
            };
            if parent == tree.root {
                // The largest entries first: that is what decides how to free space.
                kids.sort_by_key(|n| std::cmp::Reverse(size(n)));
            } else {
                kids.sort_by(|a, b| {
                    b.is_dir()
                        .cmp(&a.is_dir())
                        .then_with(|| natural_cmp(&a.name, &b.name))
                });
            }
            for n in kids {
                out.push((n.handle.clone(), depth));
                if n.is_dir() && me.open.contains(&n.handle) && depth < 256 {
                    walk(me, tree, sizes, &n.handle, depth + 1, out);
                }
            }
        }
        let mut out = Vec::new();
        for (root, default_open) in [(&tree.root, true), (&tree.trash, false)] {
            if !tree.nodes.contains_key(root) {
                continue;
            }
            out.push((root.clone(), 0));
            // The drive root starts open, so its marker in `open` means closed.
            if self.open.contains(root) != default_open {
                walk(self, tree, sizes, root, 1, &mut out);
            }
        }
        out
    }

    fn drive(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<Core>,
        dialogs: &mut Dialogs,
        tokens: &ThemeTokens,
    ) {
        let Some(email) = self.selected.clone() else {
            muted(ui, tokens, "Select an account to see its files.");
            return;
        };
        let live = core.accounts.connected(&email).is_some();
        let Some(shared) = core.accounts.tree(&core.vault, &email) else {
            muted(
                ui,
                tokens,
                "The files of this account are not known yet. Sign in to load them.",
            );
            if ui.add(primary_button(tokens, "Sign In")).clicked() {
                core.refresh_account(&email);
            }
            return;
        };
        let tree = shared.read().unwrap();
        // A jump opens every parent, which for the root would mean closing it.
        if self.reveal.is_some() {
            self.open.remove(&tree.root);
        }
        self.nodes.retain(|h| tree.nodes.contains_key(h));
        let sizes = self.folder_sizes(&email, &tree).clone();
        let rows = self.rows(&tree, &sizes);

        #[cfg(test)]
        {
            let only = self.nodes.iter().next().filter(|_| self.nodes.len() == 1);
            self.selected_name = only.map(|h| tree.nodes[h].name.clone());
        }
        self.toolbar(ui, core, dialogs, &email, &tree, live, tokens);
        ui.spacing_mut().item_spacing.y = 0.0;
        let mut area = egui::ScrollArea::vertical()
            .id_salt(("drive", &email))
            .auto_shrink([false, false]);
        if let Some(target) = self.reveal.take() {
            if let Some(i) = rows.iter().position(|(h, _)| *h == target) {
                area = area.vertical_scroll_offset((i as f32 - 3.0).max(0.0) * ROW_H);
            }
        }
        area.show_rows(ui, ROW_H, rows.len(), |ui, range| {
            for (handle, depth) in &rows[range] {
                let n = &tree.nodes[handle];
                let size = if n.is_dir() {
                    sizes.get(handle).copied().unwrap_or(0)
                } else {
                    n.size
                };
                let linked = if n.public.is_some() { "Link, " } else { "" };
                let is_open = if n.kind == NodeKind::Root {
                    !self.open.contains(handle)
                } else {
                    self.open.contains(handle)
                };
                let r = tree_row(
                    ui,
                    ui.id().with(("node", handle)),
                    &TreeRow {
                        depth: *depth,
                        name: &n.name,
                        detail: format!("{linked}{}", format_bytes(size)),
                        check: None,
                        expanded: n.is_dir().then_some(is_open),
                        selected: self.nodes.contains(handle),
                        labels: &[],
                    },
                    tokens,
                );
                if r.response.clicked() {
                    let many = ui.input(|i| i.modifiers.command);
                    let on_chevron = r
                        .response
                        .interact_pointer_pos()
                        .is_some_and(|p| p.x < r.box_rect.left());
                    if n.is_dir() && (on_chevron || r.response.double_clicked()) {
                        if !self.open.remove(handle) {
                            self.open.insert(handle.clone());
                        }
                    } else if many {
                        if !self.nodes.remove(handle) {
                            self.nodes.insert(handle.clone());
                        }
                    } else {
                        self.nodes = HashSet::from([handle.clone()]);
                    }
                }
                if r.response.has_focus() && n.is_dir() {
                    let (left, right) = ui.input(|i| {
                        (
                            i.key_pressed(egui::Key::ArrowLeft),
                            i.key_pressed(egui::Key::ArrowRight),
                        )
                    });
                    if (left && is_open) || (right && !is_open) {
                        if !self.open.remove(handle) {
                            self.open.insert(handle.clone());
                        }
                    }
                }
                if r.response.secondary_clicked() && !self.nodes.contains(handle) {
                    self.nodes = HashSet::from([handle.clone()]);
                }
                r.response.context_menu(|ui| {
                    ui.spacing_mut().item_spacing.y = 4.0;
                    if self.node_actions(ui, core, dialogs, &email, &tree, tokens) {
                        ui.close_menu();
                    }
                });
            }
        });
    }

    #[allow(clippy::too_many_arguments)]
    fn toolbar(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<Core>,
        dialogs: &mut Dialogs,
        email: &str,
        tree: &Drive,
        live: bool,
        tokens: &ThemeTokens,
    ) {
        ui.horizontal(|ui| {
            let label = if live { "Refresh" } else { "Sign In" };
            if ui.button(label).clicked() {
                core.refresh_account(email);
            }
            // Holds the same actions as the right-click menu, for keyboard use.
            ui.add_enabled_ui(!self.nodes.is_empty(), |ui| {
                ui.menu_button("Selected Items", |ui| {
                    if self.node_actions(ui, core, dialogs, email, tree, tokens) {
                        ui.close_menu();
                    }
                });
            });
            let selected = self.nodes.len();
            let account = core.accounts.get(email);
            let text = match (selected, live, account.and_then(|a| a.space)) {
                (n, _, _) if n > 1 => format!("{n} selected"),
                (_, false, _) => "Saved copy, sign in to change files".to_string(),
                (_, _, Some(s)) => {
                    format!("{} of {} used", format_bytes(s.used), format_bytes(s.total))
                }
                _ => String::new(),
            };
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .size(tokens.px(13.0))
                        .color(tokens.text_secondary),
                )
                .truncate(),
            );
        });
        if let Some(clip) = &self.clip {
            let text = format!(
                "{} ready to {}. Open the menu of a folder to paste.",
                count(clip.handles.len(), "item"),
                if clip.cut { "move" } else { "copy" }
            );
            let mut cancel = false;
            ui.horizontal(|ui| {
                muted(ui, tokens, text);
                cancel = ui.button("Cancel").clicked();
            });
            if cancel {
                self.clip = None;
            }
        }
        ui.add_space(4.0);
    }

    /// Buttons for the selected nodes. Returns true when one was used.
    fn node_actions(
        &mut self,
        ui: &mut egui::Ui,
        core: &Arc<Core>,
        dialogs: &mut Dialogs,
        email: &str,
        tree: &Drive,
        tokens: &ThemeTokens,
    ) -> bool {
        let handles: Vec<String> = self.nodes.iter().cloned().collect();
        let handles = outermost(tree, &handles);
        let single = match handles.as_slice() {
            [only] => tree.nodes.get(only),
            _ => None,
        };
        // Drive roots can be browsed and filled, but not renamed, moved or deleted.
        let plain = handles.iter().all(|h| {
            tree.nodes
                .get(h)
                .is_some_and(|n| matches!(n.kind, NodeKind::File | NodeKind::Folder))
        });
        let in_trash = |h: &String| tree.is_inside(h, &tree.trash);
        let danger = |s: &str| RichText::new(s.to_string()).color(tokens.danger_on_control());

        if let Some(folder) = single.filter(|n| n.is_dir() && !in_trash(&n.handle)) {
            if ui.button("Upload here").clicked() {
                let path = tree.path_of(&folder.handle);
                dialogs.open_upload(&core.cfg());
                let place =
                    (folder.kind == NodeKind::Folder).then(|| (folder.handle.clone(), path));
                dialogs.upload.set_target(email.to_string(), place);
                return true;
            }
            if ui.button("New folder").clicked() {
                self.popup = Some(Popup::NewFolder {
                    parent: folder.handle.clone(),
                    name: String::new(),
                });
                return true;
            }
            if self.clip.is_some() && ui.button("Paste here").clicked() {
                let clip = self.clip.take().expect("checked above");
                core.drive_transfer(
                    clip.email,
                    clip.handles,
                    email.to_string(),
                    folder.handle.clone(),
                    clip.cut,
                );
                return true;
            }
        }
        if ui.button("Download").clicked() {
            let dir = core.cfg().download_dir.clone();
            core.drive_download(email.to_string(), handles, dir);
            return true;
        }
        if single.is_some_and(|n| n.kind == NodeKind::Trash) {
            if ui.button(danger("Empty Rubbish Bin")).clicked() {
                self.confirm_empty(core, dialogs, email, true);
                return true;
            }
            return false;
        }
        if !plain {
            return false;
        }
        if ui.button("Copy public link").clicked() {
            let new: Vec<String> = handles
                .iter()
                .filter(|h| tree.nodes[*h].public.is_none())
                .map(|h| tree.nodes[h].name.clone())
                .collect();
            let owner = email.to_string();
            if new.is_empty() {
                core.drive_copy_links(&owner, handles);
            } else {
                dialogs.confirm = Some(
                    Confirm::new(
                        "Create a public link?",
                        format!(
                            "Anyone with the link can open these items in {email}:\n\n{}",
                            new.join("\n")
                        ),
                        "Create and Copy",
                        move |core| core.drive_copy_links(&owner, handles),
                    )
                    .harmless(),
                );
            }
            return true;
        }
        let linked: Vec<String> = handles
            .iter()
            .filter(|h| tree.nodes[*h].public.is_some())
            .cloned()
            .collect();
        if !linked.is_empty() && ui.button("Remove public link").clicked() {
            core.drive_revoke_links(email, linked);
            return true;
        }
        if let Some(n) = single {
            if ui.button("Rename").clicked() {
                self.popup = Some(Popup::Rename {
                    handle: n.handle.clone(),
                    name: n.name.clone(),
                });
                return true;
            }
        }
        for (label, by_path) in [("Copy name", false), ("Copy path", true)] {
            if ui.button(label).clicked() {
                let text: Vec<String> = handles
                    .iter()
                    .map(|h| {
                        if by_path {
                            tree.path_of(h)
                        } else {
                            tree.nodes[h].name.clone()
                        }
                    })
                    .collect();
                core.emit(UiEvent::Copy(text.join("\n"), "Copied".into()));
                return true;
            }
        }
        for (label, cut) in [
            ("Copy to another folder", false),
            ("Move to another folder", true),
        ] {
            if ui.button(label).clicked() {
                self.clip = Some(Clip {
                    email: email.to_string(),
                    handles,
                    cut,
                });
                return true;
            }
        }
        let names: Vec<String> = handles.iter().map(|h| tree.path_of(h)).collect();
        let owner = email.to_string();
        if !handles.iter().any(in_trash) && ui.button(danger("Delete")).clicked() {
            dialogs.confirm = Some(Confirm::new(
                format!("Delete {}?", count(handles.len(), "item")),
                format!(
                    "Moves to the Rubbish Bin of {email}:\n\n{}",
                    names.join("\n")
                ),
                "Delete",
                move |core| core.drive_delete(&owner, handles, false),
            ));
            return true;
        }
        if ui.button(danger("Permanently delete")).clicked() {
            dialogs.confirm = Some(Confirm::new(
                format!("Permanently delete {}?", count(handles.len(), "item")),
                format!(
                    "Folders are deleted with everything in them. MEGA cannot restore these items \
                     of {email}:\n\n{}",
                    names.join("\n")
                ),
                "Delete for Good",
                move |core| core.drive_delete(&owner, handles, true),
            ));
            return true;
        }
        false
    }

    fn show_popup(
        &mut self,
        ctx: &egui::Context,
        core: &Arc<Core>,
        dialogs: &Dialogs,
        tokens: &ThemeTokens,
    ) {
        // A question about this popup's action goes first.
        if dialogs.confirm.is_some() {
            return;
        }
        let Some(mut popup) = self.popup.take() else {
            return;
        };
        let mut done = false;
        let response = modal(ctx, tokens, popup.id(), |ui| match &mut popup {
            Popup::Import(d) => done = import_form(ui, core, d, tokens),
            Popup::Export {
                password,
                repeat,
                shown,
                error,
            } => {
                let list = self.visible(core);
                let accounts: Vec<(String, String)> = self
                    .targets(&list)
                    .iter()
                    .filter_map(|e| Some((e.clone(), core.accounts.get(e)?.password?)))
                    .collect();
                dialog_title(ui, tokens, "Export Accounts");
                muted(
                    ui,
                    tokens,
                    format!(
                        "{} with a saved password. The file opens in MegaRiver and MegaBasterd2. \
                         A lost backup password cannot be recovered.",
                        count(accounts.len(), "account")
                    ),
                );
                ui.horizontal(|ui| {
                    let field = secret_field(ui, password, shown, "Backup password", 260.0);
                    focus_first(ui, &field);
                });
                ui.add(
                    egui::TextEdit::singleline(repeat)
                        .field()
                        .password(!*shown)
                        .desired_width(260.0)
                        .hint_text("Repeat the password"),
                );
                if let Some(e) = error {
                    problem(ui, tokens, e.as_str());
                }
                buttons(
                    ui,
                    tokens,
                    "Export",
                    !accounts.is_empty(),
                    &mut done,
                    || {
                        if password.chars().count() < 8 {
                            *error = Some("Use at least 8 characters".into());
                            return false;
                        }
                        if password != repeat {
                            *error = Some("The passwords are not the same".into());
                            return false;
                        }
                        let Some(path) = crate::ui::outside::save_file(
                            "megariver.mb2accounts",
                            Some(("Account backup", &["mb2accounts"])),
                        ) else {
                            return false;
                        };
                        let saved = export_accounts(&accounts, password)
                            .and_then(|data| crate::config::write_private(&path, &data));
                        match saved {
                            Ok(()) => {
                                core.toast("Accounts exported");
                                true
                            }
                            Err(e) => {
                                *error = Some(e);
                                false
                            }
                        }
                    },
                );
            }
            Popup::NewFolder { parent, name } => {
                dialog_title(ui, tokens, "New Folder");
                name_field(ui, name);
                let ok = valid_name(name);
                buttons(ui, tokens, "Create", ok, &mut done, || {
                    if let Some(email) = &self.selected {
                        core.drive_new_folder(email, parent.clone(), name.trim().to_string());
                    }
                    true
                });
            }
            Popup::Rename { handle, name } => {
                dialog_title(ui, tokens, "Rename");
                name_field(ui, name);
                let ok = valid_name(name);
                buttons(ui, tokens, "Rename", ok, &mut done, || {
                    if let Some(email) = &self.selected {
                        core.drive_rename(email, handle.clone(), name.trim().to_string());
                    }
                    true
                });
            }
            Popup::Recovery {
                email,
                password,
                shown,
            } => {
                dialog_title(ui, tokens, "Show Recovery Key");
                muted(
                    ui,
                    tokens,
                    format!(
                        "Whoever has this key can reset the password of {email}. Enter the \
                         account's password to see it."
                    ),
                );
                ui.horizontal(|ui| {
                    let field = secret_field(ui, password, shown, "MEGA password", 260.0);
                    focus_first(ui, &field);
                });
                let ready = !password.is_empty();
                buttons(ui, tokens, "Show Key", ready, &mut done, || {
                    let work = Arc::clone(core).reveal_key(email.clone(), password.clone());
                    core.spawn(work);
                    true
                });
            }
            Popup::RecoveryKey { email, key, since } => {
                dialog_title(ui, tokens, "Recovery Key");
                muted(ui, tokens, email.as_str());
                ui.add_space(6.0);
                ui.label(
                    RichText::new(key.as_str())
                        .size(tokens.px(17.5))
                        .color(tokens.text_primary),
                );
                ui.add_space(6.0);
                let left = 30u64.saturating_sub(since.elapsed().as_secs());
                muted(ui, tokens, format!("Hides in {left}s"));
                ctx.request_repaint_after(Duration::from_millis(500));
                let hide = left == 0 || !ctx.input(|i| i.focused);
                ui.horizontal(|ui| {
                    if ui.button("Copy").clicked() {
                        core.emit(UiEvent::Copy(key.clone(), "Recovery key copied".into()));
                    }
                    done = ui.button("Close").clicked() || hide;
                });
            }
            Popup::Report(only) => done = report_view(ui, core, only, tokens),
            Popup::Mail(view) => done = mail_view(ui, core, view, tokens),
        });
        if response.should_close() {
            done = true;
        }
        if done {
            if matches!(popup, Popup::Mail(_)) {
                core.mail.clear();
            }
        } else {
            self.popup = Some(popup);
        }
    }
}

impl Core {
    /// Shows the recovery key after checking the account password.
    async fn reveal_key(self: Arc<Self>, email: String, password: String) {
        let _job = self.job("Checking the password");
        let result = async {
            let open = self.with_account(&email).await?;
            let saved = self.accounts.get(&email).and_then(|a| a.password);
            let right = match saved {
                Some(p) => p == password,
                None => {
                    let api = self.api(crate::config::ProxyScope::Accounts)?;
                    let fresh: Result<Session, _> =
                        crate::mega::account::login(&api, &email, &password, None).await;
                    match fresh {
                        Ok(s) => {
                            s.logout().await;
                            true
                        }
                        // MEGA only asks for the code after the password was right.
                        Err(e) => e == crate::mega::account::LoginError::CodeRequired,
                    }
                }
            };
            if !right {
                return Err("Wrong password".to_string());
            }
            Ok(open.session.recovery_key())
        }
        .await;
        match result {
            Ok(key) => self.emit(UiEvent::ShowRecoveryKey(email, key)),
            Err(e) => self.fail(e),
        }
    }
}

fn valid_name(name: &str) -> bool {
    let n = name.trim();
    !n.is_empty() && n != "." && n != ".." && !n.contains('/')
}

fn name_field(ui: &mut egui::Ui, name: &mut String) {
    let field = ui.add(
        egui::TextEdit::singleline(name)
            .field()
            .desired_width(f32::INFINITY)
            .hint_text("Name"),
    );
    focus_first(ui, &field);
}

/// Cancel and the main button of a popup. `act` returns whether the popup can close.
fn buttons(
    ui: &mut egui::Ui,
    tokens: &ThemeTokens,
    label: &str,
    enabled: bool,
    done: &mut bool,
    act: impl FnOnce() -> bool,
) {
    ui.add_space(10.0);
    button_row(ui, |ui| {
        let main = ui.add_enabled(enabled, primary_button(tokens, label));
        let enter = enabled && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if main.clicked() || enter {
            *done = act();
        }
        if ui.button("Cancel").clicked() {
            *done = true;
        }
    });
}

fn import_form(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    d: &mut ImportDraft,
    tokens: &ThemeTokens,
) -> bool {
    let mut done = false;
    let mut add = |entries: &[(String, String)], excluded: &[String], update, temporary| {
        let (added, updated) = core.accounts.import(entries, update, temporary);
        if !excluded.is_empty() {
            let mut cfg = (*core.cfg()).clone();
            for e in excluded {
                if !cfg.uploads.excluded_accounts.contains(e) {
                    cfg.uploads.excluded_accounts.push(e.clone());
                }
            }
            core.emit(UiEvent::SetConfig(Box::new(cfg)));
        }
        core.toast(match updated {
            0 => format!("{} added", count(added, "account")),
            n => format!("{} added, {n} updated", count(added, "account")),
        });
        core.save_state();
        done = true;
    };
    dialog_title(ui, tokens, "Add Accounts");

    if let Some((path, is_doctor)) = d.file.clone() {
        muted(
            ui,
            tokens,
            if is_doctor {
                "This MegaDoctor profile is protected. Enter its master password."
            } else {
                "Enter the password this backup was exported with."
            },
        );
        ui.horizontal(|ui| {
            let field = secret_field(ui, &mut d.password, &mut d.shown, "Password", 260.0);
            focus_first(ui, &field);
        });
        checkbox(
            ui,
            tokens,
            &mut d.temporary,
            "Forget them when MegaRiver closes",
        );
        if let Some(e) = &d.error {
            problem(ui, tokens, e);
        }
        let mut close = false;
        let mut confirmed = false;
        let ready = !d.password.is_empty();
        buttons(ui, tokens, "Import", ready, &mut close, || {
            confirmed = true;
            false
        });
        if confirmed {
            let found = if is_doctor {
                doctor::read(&path, Some(&d.password)).map(|p| (p.accounts, p.excluded))
            } else {
                std::fs::read(&path)
                    .map_err(|e| format!("Could not read the file: {e}"))
                    .and_then(|raw| read_account_backup(&raw, &d.password))
                    .map(|a| (a, Vec::new()))
            };
            match found {
                Ok((accounts, excluded)) => add(&accounts, &excluded, false, d.temporary),
                Err(e) => d.error = Some(e),
            }
        }
        return done || close;
    }

    muted(ui, tokens, "One account per line, as email#password.");
    egui::ScrollArea::vertical()
        .id_salt("import_accounts")
        .max_height(180.0)
        .show(ui, |ui| {
            let field = ui.add(
                egui::TextEdit::multiline(&mut d.text)
                    .field()
                    .desired_rows(6)
                    .desired_width(f32::INFINITY)
                    .hint_text("you@example.com#password"),
            );
            focus_first(ui, &field);
        });
    let entries = parse_account_lines(&d.text);
    checkbox(
        ui,
        tokens,
        &mut d.update,
        "Replace the saved password of accounts I already have",
    );
    checkbox(
        ui,
        tokens,
        &mut d.temporary,
        "Forget them when MegaRiver closes",
    );
    if let Some(e) = &d.error {
        problem(ui, tokens, e);
    }
    ui.horizontal_wrapped(|ui| {
        muted(ui, tokens, "Or import from");
        if ui.button("Backup File").clicked() {
            let picked =
                crate::ui::outside::pick_file(Some(("Account backup", &["mb2accounts"])), None);
            if let Some(p) = picked {
                d.file = Some((p, false));
                d.error = None;
            }
        }
        if ui.button("MegaDoctor Folder").clicked() {
            if let Some(p) = crate::ui::outside::pick_folder(None) {
                match doctor::read(&p, None) {
                    Ok(found) => add(&found.accounts, &found.excluded, false, d.temporary),
                    Err(e) if e == doctor::PASSWORD_NEEDED => {
                        d.file = Some((p, true));
                        d.error = None;
                    }
                    Err(e) => d.error = Some(e),
                }
            }
        }
    });
    ui.add_space(10.0);
    let mut cancel = false;
    button_row(ui, |ui| {
        let label = match entries.len() {
            0 => "Add".to_string(),
            n => format!("Add {}", count(n, "Account")),
        };
        if ui
            .add_enabled(!entries.is_empty(), primary_button(tokens, label))
            .clicked()
        {
            add(&entries, &[], d.update, d.temporary);
        }
        cancel = ui.button("Cancel").clicked();
    });
    done || cancel
}

fn report_view(
    ui: &mut egui::Ui,
    core: &Arc<Core>,
    only: &mut Option<CheckResult>,
    tokens: &ThemeTokens,
) -> bool {
    let report = core.check.read().unwrap().clone();
    dialog_title(ui, tokens, "Account Check");
    ui.horizontal_wrapped(|ui| {
        let all = format!("All ({})", report.rows.len());
        ui.selectable_value(only, None, all);
        for (r, n) in report.counts() {
            ui.selectable_value(only, Some(r), format!("{} ({n})", r.label()));
        }
    });
    let text = report.text(*only);
    egui::ScrollArea::vertical()
        .id_salt("check_report")
        .max_height(260.0)
        .show(ui, |ui| muted(ui, tokens, text.trim_end()));
    let expired = core.expired_sessions();
    if report.finished && !expired.is_empty() {
        let label = format!("Clear {}", count(expired.len(), "Rejected Session"));
        if ui
            .button(label)
            .on_hover_text("Deletes the saved sign-ins MEGA no longer accepts. Accounts stay.")
            .clicked()
        {
            for e in &expired {
                core.accounts.update(e, |a| a.session = None);
            }
        }
    }
    ui.add_space(8.0);
    let mut close = false;
    ui.horizontal(|ui| {
        if ui.button("Copy Report").clicked() {
            core.emit(UiEvent::Copy(text, "Report copied".into()));
        }
        close = ui.button("Close").clicked();
    });
    close
}

fn mail_view(ui: &mut egui::Ui, core: &Arc<Core>, v: &mut MailView, tokens: &ThemeTokens) -> bool {
    let Some(email) = v.emails.get(v.current).cloned() else {
        return true;
    };
    let boxes = core.mail.boxes.read().unwrap().clone();
    let opened = boxes.values().filter(|b| b.is_open()).count();
    dialog_title(ui, tokens, "Mail.tm Mailboxes");
    if v.emails.len() > 1 {
        let combo = egui::ComboBox::from_id_salt("mailbox")
            .selected_text(&email)
            .width(300.0)
            .show_ui(ui, |ui| {
                for (i, e) in v.emails.iter().enumerate() {
                    if ui.selectable_value(&mut v.current, i, e).clicked() {
                        v.password.clear();
                        v.message = None;
                    }
                }
            });
        named(combo.response, "Mailbox");
    } else {
        muted(ui, tokens, &email);
    }
    let state = boxes.get(&email).cloned().unwrap_or_default();
    if let Some(e) = &state.error {
        problem(ui, tokens, e);
    }
    if state.loading {
        ui.horizontal(|ui| {
            ui.spinner();
            muted(ui, tokens, "Opening the mailbox");
        });
    } else if !state.is_open() {
        muted(
            ui,
            tokens,
            "Enter the password of the mailbox. It can differ from the MEGA password.",
        );
        ui.horizontal(|ui| {
            secret_field(ui, &mut v.password, &mut v.shown, "Mailbox password", 220.0);
        });
        ui.horizontal(|ui| {
            let mut password = None;
            if ui
                .add_enabled(
                    !v.password.is_empty(),
                    primary_button(tokens, "Open Mailbox"),
                )
                .clicked()
            {
                password = Some(std::mem::take(&mut v.password));
            }
            let saved = core.accounts.get(&email).and_then(|a| a.password);
            if ui
                .add_enabled(saved.is_some(), egui::Button::new("Use MEGA Password"))
                .on_hover_text("Sends the saved MEGA password to mail.tm")
                .clicked()
            {
                password = saved;
            }
            if let Some(p) = password {
                let mail = Arc::clone(&core.mail);
                core.spawn(mail.open(Arc::clone(core), email.clone(), p));
            }
        });
    } else if state.messages.is_empty() {
        muted(ui, tokens, "This mailbox is empty.");
    } else {
        egui::ScrollArea::vertical()
            .id_salt("messages")
            .max_height(300.0)
            .show(ui, |ui| {
                for m in &state.messages {
                    let open = v.message.as_ref() == Some(&m.id);
                    let title = format!("{}  {}", m.date, m.subject);
                    if ui.selectable_label(open, title).clicked() {
                        v.message = (!open).then(|| m.id.clone());
                        if !open && m.body.is_none() {
                            let mail = Arc::clone(&core.mail);
                            core.spawn(mail.read(Arc::clone(core), email.clone(), m.id.clone()));
                        }
                    }
                    if open {
                        card(ui, tokens, |ui| {
                            muted(ui, tokens, &m.from);
                            match &m.body {
                                Some(b) => {
                                    ui.label(
                                        RichText::new(b)
                                            .size(tokens.px(14.0))
                                            .color(tokens.text_primary),
                                    );
                                }
                                None => {
                                    ui.spinner();
                                }
                            }
                        });
                    }
                }
            });
    }
    ui.add_space(8.0);
    let combined = core.mail.combined.read().unwrap().clone();
    let mut close = false;
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                opened > 0,
                egui::Button::new(format!("Read All Opened ({opened})")),
            )
            .clicked()
        {
            let mail = Arc::clone(&core.mail);
            core.spawn(mail.collect(Arc::clone(core)));
        }
        if !combined.is_empty() && ui.button("Copy All Text").clicked() {
            core.emit(UiEvent::Copy(combined, "Messages copied".into()));
        }
        close = ui.button("Close").clicked();
    });
    close
}
