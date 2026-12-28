//! Uses the whole app the way a person would, against a local stand-in for MEGA: clicks
//! every control, checks what it did, and fails if one was never clicked.

use super::*;
use crate::mega::fake::{FakeMega, EMAIL, PASSWORD};
use crate::services::accounts::AccountStatus;
use crate::services::vault::KeyStore;
use crate::ui::dialogs::ActiveDialog;
use crate::ui::outside::{CLIPBOARD, OPENED, PICKS};
use crate::ui::settings::{RETRY_KEYRING, USE_KEYRING};
use egui::accesskit::Role;
use egui::{Event as Input, Key, Modifiers, Order, PointerButton, Pos2, ViewportCommand};
use std::collections::BTreeSet;

struct Control {
    /// Where it is, what it is and its text, with numbers and file names made general.
    key: String,
    label: String,
    role: Role,
    rect: egui::Rect,
    order: Order,
    enabled: bool,
}

struct Walk {
    rt: tokio::runtime::Runtime,
    fake: FakeMega,
    app: MegaRiverApp,
    ctx: egui::Context,
    time: f64,
    /// Name of the dialog or menu on top.
    over: String,
    /// Names of files, accounts and other data. Their rows count as one control.
    data: Vec<&'static str>,
    controls: Vec<Control>,
    texts: Vec<String>,
    commands: Vec<ViewportCommand>,
    maximized: bool,
    /// The desktop asked the window to close.
    closing: bool,
    copied: String,
    /// What the window answers to Cut, Copy and Paste requests in the next frame.
    answers: Vec<Input>,
    seen: BTreeSet<String>,
    clicked: BTreeSet<String>,
    dir: PathBuf,
}

const SIZE: egui::Vec2 = egui::vec2(1500.0, 2600.0);

impl Walk {
    fn new(name: &str) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let fake = rt.block_on(FakeMega::start());
        let core = rt.block_on(Core::for_tests(&fake.base));
        let dir =
            std::env::temp_dir().join(format!("megariver_walk_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("down")).unwrap();
        let mut cfg = (*core.cfg()).clone();
        cfg.download_dir = dir.join("down");
        cfg.desktop.copy_feedback = true;
        core.set_cfg(cfg);
        {
            let _guard = rt.enter();
            core.spawn_loops();
        }
        let mut walk = Self {
            app: MegaRiverApp::new(core, Arc::default()),
            rt,
            fake,
            ctx: egui::Context::default(),
            time: 0.0,
            over: "?".into(),
            data: Vec::new(),
            controls: Vec::new(),
            texts: Vec::new(),
            commands: Vec::new(),
            maximized: false,
            closing: false,
            copied: String::new(),
            answers: Vec::new(),
            seen: BTreeSet::new(),
            clicked: BTreeSet::new(),
            dir,
        };
        walk.ctx.enable_accesskit();
        walk.app.window_opened(&walk.ctx.clone());
        walk.frames(3);
        walk
    }

    /// Closes the app and starts it again with the same profile.
    fn restart(self) -> Self {
        let mut next = Self::new("again");
        let _ = std::fs::remove_dir_all(&self.dir);
        next.seen = self.seen.clone();
        next.clicked = self.clicked.clone();
        next.data = self.data.clone();
        next
    }

    /// Opens a question twice: cancels the first and answers the second.
    fn asks(&mut self, open: impl Fn(&mut Self), answer: &str) {
        open(self);
        assert!(
            self.app.dialogs.confirm.is_some(),
            "no question before {answer}"
        );
        self.click("Cancel");
        assert!(self.app.dialogs.confirm.is_none());
        open(self);
        self.click(answer);
        assert!(self.app.dialogs.confirm.is_none());
    }

    fn popup(&self) -> Option<&'static str> {
        self.app.accounts.popup_name()
    }

    fn core(&self) -> Arc<Core> {
        Arc::clone(&self.app.core)
    }

    fn cfg(&self) -> Arc<AppConfig> {
        self.app.core.cfg()
    }

    fn general(&self, label: &str) -> String {
        let label: String = label
            .chars()
            .map(|c| if c.is_ascii_digit() { '#' } else { c })
            .collect();
        let plain = |t: &str| t.replace(|c: char| c.is_ascii_digit(), "#");
        if self.data.iter().any(|d| label.contains(&plain(d))) {
            return "(a row)".into();
        }
        label
    }

    /// The page and the dialog on screen, from the app's own state.
    fn places(&self) -> (String, String) {
        let page = match self.app.view {
            NavView::Active | NavView::Completed | NavView::AllTransfers | NavView::Uploads => {
                "Transfers".to_string()
            }
            NavView::Settings => format!("Settings {:?}", self.app.settings.tab),
            other => format!("{other:?}"),
        };
        let dialogs = &self.app.dialogs;
        let dialog = if let Some(c) = &dialogs.confirm {
            format!("Question: {}", self.general(&c.title))
        } else if dialogs.is_asking_code() {
            "Two-factor code".into()
        } else if let Some(name) = self.app.accounts.popup_name() {
            format!("Accounts, {name}")
        } else {
            self.over.clone()
        };
        (page, dialog)
    }

    fn frame(&mut self, mut events: Vec<Input>) {
        self.time += 0.1;
        events.splice(0..0, std::mem::take(&mut self.answers));
        let before = (self.places(), self.app.dialogs.active);
        let mut raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, SIZE)),
            time: Some(self.time),
            modifiers: match events.last() {
                Some(Input::Key { modifiers, .. }) => *modifiers,
                _ => Modifiers::NONE,
            },
            events,
            ..Default::default()
        };
        let window = raw.viewports.entry(egui::ViewportId::ROOT).or_default();
        window.maximized = Some(self.maximized);
        if std::mem::take(&mut self.closing) {
            window.events.push(egui::ViewportEvent::Close);
        }
        // As wide as this frame draws it; a click in it can change the scale.
        let sidebar = 232.0 * self.app.cfg.ui.text_scale.max(1.0);
        let app = &mut self.app;
        let out = self.ctx.clone().run(raw, |ctx| app.frame(ctx));
        for command in &out.platform_output.commands {
            if let egui::OutputCommand::CopyText(t) = command {
                self.copied = t.clone();
            }
        }
        for view in out.viewport_output.values() {
            self.commands.extend(view.commands.iter().cloned());
            for command in &view.commands {
                match command {
                    ViewportCommand::RequestCut => self.answers.push(Input::Cut),
                    ViewportCommand::RequestCopy => self.answers.push(Input::Copy),
                    ViewportCommand::RequestPaste => {
                        let text = CLIPBOARD.with_borrow(String::clone);
                        self.answers.push(Input::Paste(text));
                    }
                    _ => {}
                }
            }
        }
        let nodes: std::collections::HashMap<u64, _> = out
            .platform_output
            .accesskit_update
            .expect("enabled above")
            .nodes
            .into_iter()
            .map(|(id, node)| (id.0, node))
            .collect();
        let widgets: Vec<(Order, egui::WidgetRect)> = self.ctx.viewport(|v| {
            let layers = v.prev_pass.widgets.layers();
            layers
                .flat_map(|(layer, list)| list.iter().map(|w| (layer.order, *w)))
                .collect()
        });
        // A frame in which something opened or closed shows a mix of both.
        let steady = before == (self.places(), self.app.dialogs.active);
        let (page, over) = self.places();
        let tabs: Vec<&str> = SettingsTab::ALL.iter().map(|t| t.1).collect();
        self.controls.clear();
        self.texts.clear();
        for node in nodes.values() {
            if let Some(t) = node.value().or(node.label()) {
                self.texts.push(t.to_string());
            }
        }
        for (order, w) in widgets {
            let Some(node) = nodes.get(&w.id.value()) else {
                continue;
            };
            // egui calls its own links labels. Unlike plain text they take the focus.
            let link = w.sense.contains(egui::Sense::FOCUSABLE);
            let role = match node.role() {
                Role::Label if link => Role::Link,
                role => role,
            };
            let control = matches!(
                role,
                Role::Button
                    | Role::CheckBox
                    | Role::RadioButton
                    | Role::ComboBox
                    | Role::Link
                    | Role::ColorWell
                    | Role::SpinButton
                    | Role::Slider
                    | Role::TextInput
                    | Role::PasswordInput
                    | Role::MultilineTextInput
            );
            if !control || w.interact_rect.width() < 3.0 || w.interact_rect.height() < 3.0 {
                continue;
            }
            let place = match order {
                Order::Background if w.rect.bottom() <= 48.0 => "Title bar",
                Order::Background if w.rect.right() <= sidebar => "Sidebar",
                Order::Background
                    if role == Role::RadioButton
                        && self.app.view == NavView::Settings
                        && tabs.contains(&node.label().unwrap_or("")) =>
                {
                    "Settings tabs"
                }
                Order::Background => &page,
                Order::Tooltip => "Status",
                Order::Middle => match self.app.dialogs.active {
                    ActiveDialog::AddDownload => "New Download",
                    ActiveDialog::AddUpload => "New Upload",
                    ActiveDialog::FolderPicker => "Folder picker",
                    // Closing, but still drawn in this frame.
                    ActiveDialog::None => continue,
                },
                _ => &over,
            };
            let text = if role == Role::Link {
                node.value()
            } else {
                None
            };
            let label = text.or(node.label()).unwrap_or("").to_string();
            let key = format!("{place} | {role:?} | {}", self.general(&label));
            if steady
                && !matches!(
                    role,
                    Role::TextInput | Role::MultilineTextInput | Role::PasswordInput
                )
            {
                self.seen.insert(key.clone());
            }
            self.controls.push(Control {
                key,
                label,
                role,
                rect: w.interact_rect,
                order,
                enabled: w.enabled && !node.is_disabled(),
            });
        }
    }

    fn frames(&mut self, n: usize) {
        for _ in 0..n {
            self.frame(Vec::new());
        }
    }

    /// Enabled controls with this text on the topmost layer that has one, in reading order.
    fn find(&self, label: &str) -> Vec<&Control> {
        let mut found: Vec<&Control> = self
            .controls
            .iter()
            .filter(|c| c.enabled && c.label == label)
            .filter(|c| {
                !matches!(
                    c.role,
                    Role::TextInput | Role::MultilineTextInput | Role::PasswordInput
                )
            })
            .collect();
        let rank = |o: Order| {
            if o == Order::Tooltip {
                Order::Background
            } else {
                o
            }
        };
        let top = found.iter().map(|c| rank(c.order)).max();
        found.retain(|c| Some(rank(c.order)) == top);
        found.sort_by(|a, b| {
            let (a, b) = (a.rect.center(), b.rect.center());
            (a.y.round(), a.x).partial_cmp(&(b.y.round(), b.x)).unwrap()
        });
        found
    }

    fn has(&self, label: &str) -> bool {
        !self.find(label).is_empty()
    }

    fn press(&mut self, at: Pos2, button: PointerButton) {
        let event = |pressed| Input::PointerButton {
            pos: at,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(vec![Input::PointerMoved(at)]);
        self.frame(vec![event(true)]);
        self.frame(vec![event(false)]);
        self.frames(2);
    }

    /// Turns the mouse wheel over the topmost layer until `label` comes into view.
    fn scroll_to(&mut self, label: &str) {
        let top = self
            .controls
            .iter()
            .map(|c| c.order)
            .filter(|o| *o != Order::Tooltip);
        let top = top.max().unwrap_or(Order::Background);
        for step in 0..60 {
            if self.has(label) {
                return;
            }
            let area = self.controls.iter().filter(|c| c.order == top);
            let area = area.fold(egui::Rect::NOTHING, |all, c| all.union(c.rect));
            // Down through the whole layer first, then back up.
            let y = if step < 30 { -120.0 } else { 120.0 };
            self.frame(vec![
                Input::PointerMoved(area.center()),
                Input::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, y),
                    modifiers: Modifiers::NONE,
                },
            ]);
            self.frames(2);
        }
    }

    fn at(&mut self, label: &str, nth: usize, button: PointerButton) {
        // Rows can still move while something loads.
        self.frames(1);
        self.scroll_to(label);
        let found = self.find(label);
        let Some(c) = found.get(nth) else {
            let mut all: Vec<String> = self
                .controls
                .iter()
                .map(|c| format!("{}{}", c.key, if c.enabled { "" } else { " (disabled)" }))
                .collect();
            all.sort();
            all.dedup();
            panic!(
                "no \"{label}\" #{nth} on {} / {}:\n{}\nerrors: {:?}",
                self.places().0,
                self.over,
                all.join("\n"),
                self.app.errors
            );
        };
        let (key, at) = (c.key.clone(), c.rect.center());
        if button == PointerButton::Primary {
            self.clicked.insert(key);
        }
        self.press(at, button);
    }

    fn click(&mut self, label: &str) {
        self.at(label, 0, PointerButton::Primary);
    }

    /// Clicks a control of the details panel on the right.
    fn panel(&mut self, label: &str) {
        self.frames(1);
        let found = self.find(label);
        let nth = found
            .iter()
            .position(|c| c.rect.left() > SIZE.x - 312.0 && c.rect.top() > 40.0);
        let nth = nth.unwrap_or_else(|| panic!("no \"{label}\" in the details"));
        self.at(label, nth, PointerButton::Primary);
    }

    fn id(&self, name: &str) -> Uuid {
        let store = self.app.core.store.read().unwrap();
        store.items.iter().find(|i| i.name == name).expect(name).id
    }

    fn status(&self, name: &str) -> TransferStatus {
        let store = self.app.core.store.read().unwrap();
        store.get(self.id(name)).unwrap().status.clone()
    }

    fn change(&self, name: &str, f: impl FnOnce(&mut crate::transfer::TransferItem)) {
        let id = self.id(name);
        f(self.app.core.store.write().unwrap().get_mut(id).unwrap());
    }

    fn queue(&self) -> Vec<String> {
        let store = self.app.core.store.read().unwrap();
        store.items.iter().map(|i| i.name.clone()).collect()
    }

    fn menu(&mut self, label: &str, name: &str) {
        self.over = name.into();
        self.at(label, 0, PointerButton::Secondary);
    }

    /// Clicks a control that opens something called `name`.
    fn open(&mut self, label: &str, name: &str) {
        self.over = name.into();
        self.click(label);
    }

    /// Opens a drop-down list and picks an entry.
    fn choose(&mut self, list: &str, entry: &str) {
        let before = std::mem::replace(&mut self.over, format!("{list} list"));
        self.click(list);
        self.frames(3);
        self.scroll_to(entry);
        let open = |w: &Self| w.find(entry).iter().any(|c| c.order != Order::Background);
        self.until(entry, open);
        self.click(entry);
        self.over = before;
        self.frames(1);
    }

    fn key(&mut self, key: Key, modifiers: Modifiers) {
        self.frame(vec![Input::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        }]);
        self.frames(2);
    }

    /// Replaces the text of the `nth` text field on the topmost layer that has one.
    fn fill(&mut self, nth: usize, text: &str) {
        self.frames(1);
        let is_text = |c: &&Control| {
            matches!(
                c.role,
                Role::TextInput | Role::MultilineTextInput | Role::PasswordInput
            )
        };
        let mut fields: Vec<&Control> = self.controls.iter().filter(is_text).collect();
        let top = fields.iter().map(|c| c.order).max();
        fields.retain(|c| Some(c.order) == top && c.enabled);
        fields.sort_by(|a, b| {
            let (a, b) = (a.rect.min, b.rect.min);
            (a.y.round(), a.x).partial_cmp(&(b.y.round(), b.x)).unwrap()
        });
        let at = fields
            .get(nth)
            .unwrap_or_else(|| panic!("no field #{nth} on {}", self.places().0));
        self.press(at.rect.center(), PointerButton::Primary);
        self.key(Key::A, Modifiers::COMMAND);
        self.frame(vec![Input::Text(text.into())]);
        self.frames(2);
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let start = Instant::now();
        while !done(self) {
            assert!(
                start.elapsed() < Duration::from_secs(20),
                "waited for: {what} on {} / {}\nerrors: {:?}\ntoasts: {:?}\ntexts: {:?}",
                self.places().0,
                self.over,
                self.app.errors,
                self.app.toasts,
                self.texts
            );
            std::thread::sleep(Duration::from_millis(15));
            self.frames(1);
        }
    }

    /// Waits for a confirmation at the bottom of the window.
    fn says(&mut self, text: &str) {
        self.until(text, |w| w.app.toasts.iter().any(|(_, t)| t.contains(text)));
        self.app.toasts.clear();
    }

    fn fails(&mut self, text: &str) {
        self.until(text, |w| w.app.errors.iter().any(|e| e.contains(text)));
        self.click("Dismiss");
        assert!(self.app.errors.is_empty());
    }

    fn shows(&self, text: &str) -> bool {
        self.texts.iter().any(|t| t.contains(text))
    }

    fn quiet(&mut self) {
        self.until("background work to end", |w| {
            w.app.core.jobs.lock().unwrap().is_empty()
        });
        self.frames(2);
    }

    /// Clicks a switch twice and checks that the setting follows both times.
    fn switch(&mut self, label: &str, get: impl Fn(&AppConfig) -> bool) {
        let before = get(&self.cfg());
        self.click(label);
        assert_eq!(get(&self.cfg()), !before, "{label} on {}", self.places().0);
        self.click(label);
        assert_eq!(get(&self.cfg()), before, "{label} on {}", self.places().0);
    }

    /// Types a number and checks that the setting takes it.
    fn number(&mut self, label: &str, value: u64, get: impl Fn(&AppConfig) -> u64) {
        self.click(label);
        self.key(Key::A, Modifiers::COMMAND);
        self.frame(vec![Input::Text(value.to_string())]);
        self.key(Key::Enter, Modifiers::NONE);
        assert_eq!(get(&self.cfg()), value, "{label} on {}", self.places().0);
    }

    fn go(&mut self, label: &str, view: NavView) {
        let label = {
            let hit = |c: &&Control| c.key.starts_with("Sidebar") && c.label.starts_with(label);
            let found = self.controls.iter().find(hit);
            found
                .unwrap_or_else(|| panic!("no {label} in the sidebar"))
                .label
                .clone()
        };
        self.click(&label);
        assert_eq!(self.app.view, view);
    }

    fn tab(&mut self, label: &str, tab: SettingsTab) {
        self.click(label);
        assert!(self.app.settings.tab == tab);
        self.frames(1);
    }

    fn opened(&self) -> String {
        OPENED.with_borrow_mut(|o| std::mem::take(o).join("\n"))
    }

    fn pick(&self, name: &str) {
        PICKS.with_borrow_mut(|p| p.push(self.dir.join(name)));
    }

    fn file(&self, name: &str, body: &[u8]) -> PathBuf {
        let path = self.dir.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    fn missing(&self) -> Vec<&String> {
        // How "Add 1 Account", "Upload" and "Cancel" read while they are greyed out.
        let greyed = [
            "Accounts, import | Button | Add",
            "New Upload | Button | Preparing",
            "Status | Button | Stopping",
        ];
        let left = self.seen.difference(&self.clicked);
        left.filter(|k| !greyed.contains(&k.as_str())).collect()
    }

    fn sign_in(&mut self) {
        let accounts = [(EMAIL.to_string(), PASSWORD.to_string())];
        self.core().accounts.import(&accounts, false, false);
        let core = self.core();
        let opened = self
            .rt
            .block_on(async { core.open_account(EMAIL, None).await });
        assert!(opened.is_ok());
        self.frames(2);
    }
}

fn data(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

fn frame_controls(w: &mut Walk) {
    w.click("Minimize");
    assert!(w.commands.contains(&ViewportCommand::Minimized(true)));
    w.click("Maximize");
    assert!(w.commands.contains(&ViewportCommand::Maximized(true)));
    w.maximized = true;
    w.frames(2);
    w.click("Restore");
    assert!(w.commands.contains(&ViewportCommand::Maximized(false)));
    w.maximized = false;
    w.frames(2);
    w.click("Close");
    assert!(w.commands.contains(&ViewportCommand::Close));
    for theme in ["Switch to light theme", "Switch to dark theme"] {
        let before = w.cfg().ui.theme_mode;
        w.click(theme);
        assert_ne!(w.cfg().ui.theme_mode, before);
    }
}

/// The right-click menu of text and number fields.
fn text_menus(w: &mut Walk) {
    let pick = |w: &mut Walk, at: Pos2, entry: &str| {
        w.over = "Text menu".into();
        w.press(at, PointerButton::Secondary);
        w.click(entry);
        w.over = "?".into();
        w.frames(2);
    };
    let field = |w: &Walk, role: Role| {
        let found = w.controls.iter().find(|c| c.role == role);
        found.expect("a field").rect
    };
    w.go("All Transfers", NavView::AllTransfers);
    let search = field(w, Role::TextInput);
    let text = search.left_center() + egui::vec2(20.0, 0.0);
    CLIPBOARD.with_borrow_mut(|c| *c = "holiday".into());
    pick(w, text, "Paste");
    assert_eq!(w.app.search, "holiday");
    w.over = "Text menu".into();
    w.press(text, PointerButton::Secondary);
    let copy = w.controls.iter().find(|c| c.label == "Copy").unwrap();
    assert!(!copy.enabled, "nothing is selected yet");
    w.key(Key::Escape, Modifiers::NONE);
    assert!(!w.has("Paste") && w.app.search == "holiday");
    // The next right click lands on the selected text and must keep the selection.
    pick(w, text, "Select All");
    w.copied.clear();
    pick(w, text, "Copy");
    assert_eq!(
        (w.copied.as_str(), w.app.search.as_str()),
        ("holiday", "holiday")
    );
    w.copied.clear();
    pick(w, text, "Cut");
    assert_eq!((w.copied.as_str(), w.app.search.as_str()), ("holiday", ""));

    // Passwords can be pasted but not copied out.
    w.go("Settings", NavView::Settings);
    w.tab("Security", SettingsTab::Security);
    let password = field(w, Role::PasswordInput).left_center() + egui::vec2(20.0, 0.0);
    pick(w, password, "Paste");
    pick(w, password, "Select All");
    w.over = "Text menu".into();
    w.press(password, PointerButton::Secondary);
    for label in ["Cut", "Copy"] {
        let entry = w.controls.iter().find(|c| c.label == label).unwrap();
        assert!(!entry.enabled, "{label} works on a password");
    }
    w.key(Key::Escape, Modifiers::NONE);
    w.press(password, PointerButton::Primary);
    w.key(Key::A, Modifiers::COMMAND);
    w.key(Key::Delete, Modifiers::NONE);

    w.tab("Downloads", SettingsTab::Downloads);
    let limit = w.find("Speed limit (0 = none)")[0].rect.center();
    let before = w.cfg().download_speed_limit_kbps;
    w.copied.clear();
    pick(w, limit, "Copy");
    assert_eq!(w.copied, before.to_string());
    CLIPBOARD.with_borrow_mut(|c| *c = "750".into());
    pick(w, limit, "Paste");
    w.key(Key::Enter, Modifiers::NONE);
    assert_eq!(w.cfg().download_speed_limit_kbps, 750);
    w.app.cfg.download_speed_limit_kbps = before;
    w.app.apply_config();
    CLIPBOARD.with_borrow_mut(String::clear);
}

fn new_download(w: &mut Walk) {
    let link = w.fake.add_public_file("Notes.txt", &data(2_000));
    w.file("links.dlc", link.as_bytes());
    w.open("Add MEGA Link", "New Download");
    assert_eq!(w.app.dialogs.active, ActiveDialog::AddDownload);
    w.click("Add Links");
    assert!(w.shows("There are no links in this text yet"));
    w.pick("links.dlc");
    w.click("Open DLC File");
    w.until("the links of the DLC", |w| {
        w.app.dialogs.links.contains("mega.nz")
    });
    w.pick("other");
    w.click("Browse");
    assert!(w.app.dialogs.request.dir.ends_with("other"));
    w.choose("Download with", EMAIL);
    assert_eq!(w.app.dialogs.request.account.as_deref(), Some(EMAIL));
    w.choose("Download with", "No account (anonymous)");
    assert_eq!(w.app.dialogs.request.account, None);
    w.click("Add whole folders without choosing files");
    assert!(w.app.dialogs.request.whole_folders);
    w.click("Add whole folders without choosing files");
    w.click("Cancel");
    assert_eq!(w.app.dialogs.active, ActiveDialog::None);
    w.open("Add MEGA Link", "New Download");
    w.click("Close window");
    assert_eq!(w.app.dialogs.active, ActiveDialog::None);

    let mut cfg = (*w.cfg()).clone();
    cfg.smart_proxy.enabled = true;
    w.app.cfg = cfg;
    w.app.apply_config();
    w.open("Add MEGA Link", "New Download");
    w.app.dialogs.request.smart_proxy = true;
    w.click("Use SmartProxy when MEGA's quota runs out");
    assert!(!w.app.dialogs.request.smart_proxy);
    w.app.cfg.smart_proxy.enabled = false;
    w.app.apply_config();
    w.app.dialogs.request.dir = w.dir.join("down");
    w.click("Add 1 Link");
    w.until("the file", |w| w.dir.join("down/Notes.txt").exists());
}

fn settings(w: &mut Walk) {
    w.go("Settings", NavView::Settings);

    w.tab("Downloads", SettingsTab::Downloads);
    w.pick("elsewhere");
    w.click("Browse");
    assert!(w.cfg().download_dir.ends_with("elsewhere"));
    w.app.cfg.download_dir = w.dir.join("down");
    w.app.apply_config();
    w.pick("unfinished");
    w.at("Browse", 1, PointerButton::Primary);
    assert!(w.cfg().downloads.temp_dir.is_some());
    w.app.cfg.downloads.temp_dir = None;
    w.app.apply_config();
    #[cfg(unix)]
    {
        let nas = "Allow folders whose group can read unfinished files (some NAS shares need this)";
        w.switch(nas, |c| c.downloads.allow_group_access);
    }
    for (label, value, get) in [
        (
            "Downloads at once",
            5,
            (|c| c.max_concurrent_downloads as u64) as fn(&AppConfig) -> u64,
        ),
        ("Connections per download", 4, |c| {
            c.slots_per_download as u64
        }),
    ] {
        // The middle of the slider, then a typed number.
        let before = get(&w.cfg());
        w.click(label);
        assert_ne!(get(&w.cfg()), before);
        w.number(&format!("{label}, exact value"), value, get);
    }
    w.number("Speed limit (0 = none)", 77, |c| {
        c.download_speed_limit_kbps
    });
    w.number("Speed limit (0 = none)", 0, |c| c.download_speed_limit_kbps);
    w.switch("Hold new downloads until I start them", |c| {
        c.downloads.freeze
    });
    let direct = "Add whole folders without choosing files";
    w.switch(direct, |c| c.downloads.add_folders_directly);
    let again = "Always read folder links again instead of using a listing from the last day";
    w.switch(again, |c| c.downloads.always_reload_folders);
    w.switch("Keep finished downloads in the list", |c| {
        c.downloads.keep_finished
    });
    w.switch("Keep the queue after a restart", |c| c.persist_queue);
    w.switch("Verify finished files with MEGA's integrity code", |c| {
        c.verify_file_mac
    });
    let keep = "Keep finished blocks when a download is cancelled, so Retry can continue";
    w.switch(keep, |c| c.downloads.keep_blocks_on_cancel);
    w.switch("Reconnect downloads that receive nothing", |c| {
        c.downloads.reconnect_stalled
    });
    w.number("Reconnect after", 7, |c| c.downloads.stall_minutes);
    w.switch("Delete the parts after the joined file is verified", |c| {
        c.downloads.auto_join_delete
    });
    w.switch("Join numbered parts once all of them are downloaded", |c| {
        c.downloads.auto_join
    });
    w.choose("Download with", EMAIL);
    assert_eq!(w.cfg().downloads.account.as_deref(), Some(EMAIL));
    w.choose("Download with", "No account (anonymous)");
    assert_eq!(w.cfg().downloads.account, None);
    w.fill(2, "mc.example.org");
    w.open("Authorize", "Share a session");
    w.click("Cancel");
    assert!(w.cfg().downloads.megacrypter_hosts.is_empty());
    w.fill(2, "mc.example.org");
    w.click("Authorize");
    w.click("Authorize");
    assert_eq!(w.cfg().downloads.megacrypter_hosts, ["mc.example.org"]);
    w.click("Revoke");
    assert!(w.cfg().downloads.megacrypter_hosts.is_empty());
    w.pick("watched");
    w.at("Browse", 2, PointerButton::Primary);
    assert!(w.cfg().downloads.watch_folder.is_some());
    w.switch("Watch this folder", |c| c.downloads.watch_enabled);
    w.number("Look every", 9, |c| c.downloads.watch_seconds);
    w.app.cfg.downloads.watch_folder = None;
    w.app.apply_config();

    w.tab("Uploads", SettingsTab::Uploads);
    for (label, value, get) in [
        (
            "Uploads at once",
            2,
            (|c| c.max_concurrent_uploads as u64) as fn(&AppConfig) -> u64,
        ),
        ("Connections per file", 3, |c| c.uploads.slots as u64),
    ] {
        let before = get(&w.cfg());
        w.click(label);
        assert_ne!(get(&w.cfg()), before);
        w.number(&format!("{label}, exact value"), value, get);
    }
    w.number("Speed limit (0 = none)", 88, |c| c.upload_speed_limit_kbps);
    w.number("Speed limit (0 = none)", 0, |c| c.upload_speed_limit_kbps);
    w.click("Reconnect uploads that stay slow for 30 seconds");
    assert!(w.cfg().uploads.reconnect_slow);
    w.number("Slow means below", 33, |c| c.uploads.slow_kbps);
    w.click("Reconnect uploads that stay slow for 30 seconds");
    w.switch("Create public links", |c| c.uploads.public_links);
    w.switch("Add thumbnails and previews for photos and videos", |c| {
        c.uploads.previews
    });
    w.switch("Upload a TXT with each video's technical details", |c| {
        c.uploads.metadata_txt
    });
    w.switch("Add a .sha1 checksum to split files", |c| {
        c.uploads.sha1_with_first_part
    });
    w.number("Split size", 500, |c| c.uploads.split_size_mb);
    w.switch("Hold new uploads until I start them", |c| c.uploads.freeze);
    w.switch("Keep finished uploads in the list", |c| {
        c.uploads.keep_finished
    });
    w.fill(0, "nobody@example.com");
    w.click("Save");
    assert!(w.shows("nobody@example.com is not one of your accounts"));
    w.fill(0, EMAIL);
    w.click("Save");
    assert_eq!(w.cfg().uploads.excluded_accounts, [EMAIL]);
    w.app.cfg.uploads.excluded_accounts.clear();
    w.app.apply_config();

    w.tab("Appearance", SettingsTab::Appearance);
    use crate::config::{AccentPreset, CornerStyle, DensityMode, ThemeMode};
    w.click("Light");
    assert_eq!(w.cfg().ui.theme_mode, ThemeMode::Light);
    w.click("Dark");
    assert_eq!(w.cfg().ui.theme_mode, ThemeMode::Dark);
    for preset in AccentPreset::PRESETS.iter().rev() {
        w.click(preset.label());
        assert_eq!(w.cfg().ui.accent_preset, *preset);
    }
    w.open("Custom accent color", "Color");
    w.frames(2);
    w.key(Key::Escape, Modifiers::NONE);
    for d in [
        DensityMode::Compact,
        DensityMode::Comfortable,
        DensityMode::Standard,
    ] {
        w.click(d.label());
        assert_eq!(w.cfg().ui.density, d);
    }
    for (c, nth) in [
        (CornerStyle::Sharp, 0),
        (CornerStyle::Soft, 0),
        (CornerStyle::Standard, 1),
    ] {
        w.at(c.label(), nth, PointerButton::Primary);
        assert_eq!(w.cfg().ui.corner_style, c);
    }
    let before = w.cfg().ui.text_scale;
    w.click("Text scale");
    assert_ne!(w.cfg().ui.text_scale, before);
    w.click("Text scale, exact value");
    w.key(Key::A, Modifiers::COMMAND);
    w.frame(vec![Input::Text("1.1".into())]);
    w.key(Key::Enter, Modifiers::NONE);
    assert!((w.cfg().ui.text_scale - 1.1).abs() < 0.01);
    w.switch("Show 60s speed graph in sidebar", |c| c.ui.show_speed_graph);
    w.click("Reset Appearance to Defaults");
    assert_eq!(w.cfg().ui.text_scale, 1.0);

    w.tab("General Proxy", SettingsTab::Proxy);
    w.click("New Proxy");
    w.click("Cancel");
    w.click("New Proxy");
    w.fill(0, "Local");
    let address = w.fake.base.clone();
    w.fill(1, &address);
    w.click("Show");
    w.click("Hide");
    w.click("Test");
    w.until("the proxy's answer", |w| w.shows("MEGA answered in"));
    w.click("Save");
    assert_eq!(w.cfg().general_proxy.profiles.len(), 1);
    w.click("Edit");
    w.fill(0, "Router");
    w.click("Save");
    assert_eq!(w.cfg().general_proxy.profiles[0].name, "Router");
    w.choose("Use", "Router");
    assert_eq!(w.cfg().general_proxy.selected, "Router");
    assert!(w.shows("General proxy on") || !w.cfg().general_proxy.all);
    for (label, get) in [
        (
            "Downloads",
            (|c| c.general_proxy.downloads) as fn(&AppConfig) -> bool,
        ),
        ("Uploads", |c| c.general_proxy.uploads),
        ("Accounts", |c| c.general_proxy.accounts),
        ("Streaming", |c| c.general_proxy.streaming),
        (
            "Everything else (updates, mail, webhooks, DLC, proxy lists)",
            |c| c.general_proxy.misc,
        ),
        ("Everything", |c| c.general_proxy.all),
    ] {
        let find = |w: &Walk| {
            let all = w.find(label);
            all.iter().position(|c| c.role == Role::CheckBox).unwrap()
        };
        if w.cfg().general_proxy.all && label != "Everything" {
            let nth = w
                .find("Everything")
                .iter()
                .position(|c| c.role == Role::CheckBox);
            w.at("Everything", nth.unwrap(), PointerButton::Primary);
        }
        let before = get(&w.cfg());
        let nth = find(w);
        w.at(label, nth, PointerButton::Primary);
        assert_eq!(get(&w.cfg()), !before, "{label}");
    }
    w.choose("Use", "Direct connection");
    assert!(w.cfg().general_proxy.selected.is_empty());
    w.click("Remove");
    assert!(w.cfg().general_proxy.profiles.is_empty());

    w.tab("Automation", SettingsTab::Automation);
    let program = w.file("hook.sh", b"#!/bin/sh\n");
    let hook = format!("{}/hook", w.fake.base);
    for nth in 0..crate::services::automation::Event::ALL.len() {
        w.pick("hook.sh");
        w.at("Browse", nth, PointerButton::Primary);
    }
    assert!(program.exists());
    w.fill(0, if cfg!(windows) { "whoami" } else { "true" });
    w.click("Test");
    w.until("the command", |w| w.shows("Started"));
    w.fill(1, &hook);
    w.at("Test", 1, PointerButton::Primary);
    w.until("the web address", |w| w.shows("Answered"));
    w.click("On");
    w.at("On", 1, PointerButton::Primary);
    w.click("Save Automation");
    w.says("Automation saved");
    {
        let core = w.core();
        let rules = core.automation.rules.read().unwrap();
        assert!(rules
            .values()
            .any(|r| r.command.enabled && r.webhook.enabled));
    }
    w.core().automation.rules.write().unwrap().clear();

    w.tab("Security", SettingsTab::Security);
    let other = |s: KeyStore| {
        if s == KeyStore::File {
            USE_KEYRING
        } else {
            "Use a Private File"
        }
    };
    for _ in 0..2 {
        let before = w.core().vault.store();
        w.click(other(before));
        w.until("the key to move", |w| {
            w.app.core.vault.store() != before && w.has(other(w.app.core.vault.store()))
        });
    }
    w.fill(0, "long enough");
    w.click("Show");
    w.click("Hide");
    w.click("Set Master Password");
    w.until("the password", |w| {
        w.app.core.vault.store() == KeyStore::Password && w.shows("Saved")
    });
    w.fill(0, "even longer than that");
    w.click("Change Master Password");
    w.until("the new password", |w| w.has("Use a Private File"));
    w.click("Use a Private File");
    w.until("the file", |w| {
        w.app.core.vault.store() == KeyStore::File && w.has(USE_KEYRING)
    });

    w.tab("Debug Log", SettingsTab::Log);
    w.switch("Also write megariver.log", |c| c.enable_log_file);
    w.click("Record");
    w.core().add_log(Area::App, "Something happened");
    w.frames(2);
    for area in Area::ALL {
        w.choose("Area", area.label());
        assert!(w.app.settings.log_area == Some(area));
    }
    w.choose("Area", "Every area");
    w.click("Copy");
    assert!(w.copied.contains("Something happened"));
    w.pick("log.txt");
    w.click("Save");
    assert!(std::fs::read_to_string(w.dir.join("log.txt"))
        .unwrap()
        .contains("Something"));
    w.click("Clear");
    assert!(w.core().log.filtered(None, "").len() < 2);

    w.tab("About", SettingsTab::About);
    w.switch("Check for updates on GitHub when MegaRiver starts", |c| {
        c.desktop.check_updates
    });
    w.click("Check for Updates");
    w.until("the newer version", |w| w.has("Open Release Page"));
    w.click("Open Release Page");
    assert!(w.opened().ends_with("v99.0.0"));
    w.click("General");
    w.click("MegaRiver 99.0.0 is available");
    assert!(w.app.settings.tab == SettingsTab::About);

    w.tab("General", SettingsTab::General);
    w.switch("Minimize to the tray", |c| c.desktop.minimize_to_tray);
    w.switch("Keep running in the tray when the window is closed", |c| {
        c.desktop.close_to_tray
    });
    w.switch("Show an icon in the system tray", |c| c.desktop.tray_icon);
    w.switch("Notify me when transfers finish", |c| {
        c.desktop.notifications
    });
    w.switch("Confirm when something is copied", |c| {
        c.desktop.copy_feedback
    });
    w.switch("Quit when all transfers finish without failures", |c| {
        c.desktop.exit_when_done
    });
    w.click("Watch the clipboard for MEGA and MegaCrypter links");
    w.switch("Add found links to the queue without asking", |c| {
        c.auto_start_clipboard_links
    });
    w.click("Watch the clipboard for MEGA and MegaCrypter links");
    assert!(!w.cfg().clipboard_monitor);
    w.number("Port", 9191, |c| c.stream_port as u64);
    w.number("Read ahead", 32, |c| c.stream_buffer_mb as u64);
    w.switch("Stream through SmartProxy when no account is used", |c| {
        c.stream_smart_proxy
    });
    w.fill(0, "backup password");
    w.click("Show");
    w.click("Hide");
    w.fill(1, "backup password");
    w.pick("all.mrbackup");
    w.click("Export Settings");
    w.until("the backup", |w| w.shows("Settings exported"));
    w.open("Restore Default Settings", "Restore defaults");
    w.click("Cancel");
    assert_eq!(w.cfg().stream_port, 9191);
    w.click("Restore Default Settings");
    w.click("Restore Defaults");
    assert_ne!(w.cfg().stream_port, 9191);
}

fn transfers(w: &mut Walk) {
    let mut cfg = (*w.cfg()).clone();
    cfg.max_concurrent_downloads = 1;
    cfg.download_speed_limit_kbps = 60;
    w.app.cfg = cfg;
    w.app.apply_config();
    w.core().store.write().unwrap().items.clear();
    w.go("Active", NavView::Active);
    w.over = "New Download".into();
    let nth = w.find("Add MEGA Link").len() - 1;
    w.at("Add MEGA Link", nth, PointerButton::Primary);
    assert_eq!(w.app.dialogs.active, ActiveDialog::AddDownload);
    w.click("Cancel");

    let links: Vec<String> = ["One.bin", "Two.bin", "Three.bin"]
        .iter()
        .map(|n| w.fake.add_public_file(n, &data(3_000_000)))
        .collect();
    let add = |w: &mut Walk| {
        let core = w.core();
        w.rt.block_on(Arc::clone(&core).add_links(links.join("\n"), core.default_request()));
        w.until("a running download", |w| {
            w.status("One.bin") == TransferStatus::Running
        });
    };
    add(w);
    w.click("Move down: start later");
    assert_eq!(w.queue(), ["One.bin", "Three.bin", "Two.bin"]);
    w.click("Move up: start sooner");
    assert_eq!(w.queue(), ["One.bin", "Two.bin", "Three.bin"]);
    w.click("Move to the bottom of the queue");
    assert_eq!(w.queue(), ["One.bin", "Three.bin", "Two.bin"]);
    w.click("Move to the top of the queue: start next");
    assert_eq!(w.queue()[1], "Two.bin");

    let again = |w: &Walk| {
        let store = w.app.core.store.read().unwrap();
        store
            .get(w.id("One.bin"))
            .unwrap()
            .control
            .reconnects
            .load(Ordering::Relaxed)
    };
    let before = again(w);
    w.click("Reconnect: drop the connections and continue from the last finished block");
    w.click("Reconnect");
    assert!(again(w) >= before + 2);
    w.click("Pause");
    assert_eq!(w.status("One.bin"), TransferStatus::Paused);
    w.click("Resume");
    assert_eq!(w.status("One.bin"), TransferStatus::Running);
    w.click("Pause All");
    assert_eq!(w.status("One.bin"), TransferStatus::Paused);
    w.click("Resume All");
    assert_eq!(w.status("One.bin"), TransferStatus::Running);
    w.click("Open the folder this file is saved in");
    assert!(w.opened().ends_with("down"));
    w.click("Copy Links");
    assert_eq!(w.copied.lines().count(), 3);

    w.fill(0, "Two");
    assert!(w.has("Two.bin") && !w.has("Three.bin"));
    w.click("Clear");
    assert!(w.has("Three.bin"));

    CLIPBOARD.with_borrow_mut(|c| *c = w.fake.add_public_file("Copied.txt", &data(10)));
    w.click("Clipboard: Off");
    w.until("the copied link", |w| {
        w.app.dialogs.active == ActiveDialog::AddDownload
    });
    w.click("Cancel");
    w.click("Clipboard: On");
    assert!(!w.cfg().clipboard_monitor);
    w.open("New Upload", "New Upload");
    assert_eq!(w.app.dialogs.active, ActiveDialog::AddUpload);
    w.click("Close window");
    w.open("New Upload", "New Upload");
    w.click("Cancel");
    assert_eq!(w.app.dialogs.active, ActiveDialog::None);

    w.go("All Transfers", NavView::AllTransfers);
    // Every action exists in the right-click menu and in the details panel.
    for panel in [false, true] {
        let act = |w: &mut Walk, name: &str, label: &str| {
            if panel {
                if w.app.selected != Some(w.id(name)) {
                    w.click(name);
                }
                w.panel(label);
            } else {
                w.menu(name, "Transfer menu");
                w.click(label);
            }
        };
        act(w, "One.bin", "Pause");
        assert_eq!(w.status("One.bin"), TransferStatus::Paused);
        act(w, "One.bin", "Resume");
        assert_eq!(w.status("One.bin"), TransferStatus::Running);
        let before = again(w);
        act(w, "One.bin", "Reconnect");
        assert!(again(w) > before);
        w.copied.clear();
        act(w, "One.bin", "Copy original link");
        assert_eq!(w.copied, links[0]);
        act(w, "One.bin", "Open folder");
        assert!(w.opened().ends_with("down"));
        act(w, "Two.bin", "Hold");
        assert!(
            w.core()
                .store
                .read()
                .unwrap()
                .get(w.id("Two.bin"))
                .unwrap()
                .held
        );
        act(w, "Two.bin", "Start");
        assert!(
            !w.core()
                .store
                .read()
                .unwrap()
                .get(w.id("Two.bin"))
                .unwrap()
                .held
        );
        act(w, "Two.bin", "Hold");
        if panel {
            w.click("Start");
        } else {
            w.click("Start All");
        }
        assert!(
            !w.core()
                .store
                .read()
                .unwrap()
                .get(w.id("Two.bin"))
                .unwrap()
                .held
        );
        w.change("Three.bin", |i| {
            i.wait = Some(crate::transfer::Wait {
                until: crate::services::quota::now() + 900,
                reason: "MEGA is busy".into(),
            });
        });
        act(w, "Three.bin", "Try now");
        assert!(w
            .core()
            .store
            .read()
            .unwrap()
            .get(w.id("Three.bin"))
            .unwrap()
            .wait
            .is_none());
        w.change("Three.bin", |i| {
            i.status = TransferStatus::Failed("HTTP 500".into())
        });
        act(w, "Three.bin", "Retry");
        assert_eq!(w.status("Three.bin"), TransferStatus::Queued);
        w.change("Three.bin", |i| {
            i.status = TransferStatus::Failed("HTTP 500".into())
        });
        if panel {
            w.click("Retry: continue with the blocks already finished");
            assert_eq!(w.status("Three.bin"), TransferStatus::Queued);
            w.change("Three.bin", |i| {
                i.status = TransferStatus::Failed("HTTP 500".into())
            });
        }
        act(w, "Three.bin", "Remove from the list");
        assert!(!w.queue().contains(&"Three.bin".to_string()));
        act(w, "Two.bin", "Cancel");
        assert!(!w.queue().contains(&"Two.bin".to_string()));
        w.core().cancel_transfers(&[w.id("One.bin")]);
        w.until("the end of the download", |w| w.queue().is_empty());
        if !panel {
            add(w);
        }
    }

    add(w);
    w.click("One.bin");
    w.panel("Close");
    assert_eq!(w.app.selected, None);
    w.change("Two.bin", |i| i.status = TransferStatus::Completed);
    w.change("Three.bin", |i| i.status = TransferStatus::Completed);
    w.go("All Transfers", NavView::AllTransfers);
    w.click("Remove from the list (the file stays on disk)");
    w.click("Clear Finished");
    assert_eq!(w.queue(), ["One.bin"]);
    w.click("Cancel and take off the list. It stays in History.");
    w.until("the end of the download", |w| w.queue().is_empty());
    add(w);
    w.open("Cancel All", "Cancel all transfers");
    w.click("Cancel");
    assert_eq!(w.queue().len(), 3);
    w.click("Cancel All");
    w.click("Cancel 3 transfers");
    w.until("an empty list", |w| w.queue().is_empty());

    w.core().waits.hold(DIRECT, 600);
    w.frames(2);
    w.click("Retry Now");
    assert_eq!(w.core().waits.until(DIRECT), None);
    w.core().fail("Something went wrong");
    w.fails("Something went wrong");
    w.go("Completed", NavView::Completed);
    w.go("Uploads", NavView::Uploads);
    w.over = "New Upload".into();
    let nth = w.find("New Upload").len() - 1;
    w.at("New Upload", nth, PointerButton::Primary);
    assert_eq!(w.app.dialogs.active, ActiveDialog::AddUpload);
    w.click("Cancel");
    w.app.cfg.download_speed_limit_kbps = 0;
    w.app.cfg.max_concurrent_downloads = 3;
    w.app.apply_config();
}

fn uploads(w: &mut Walk) {
    w.file("Album/raw.bin", &data(3_000_000));
    w.file("Album/deep/inner.txt", b"inside");
    w.file("big.dat", &data(2_500_000));
    let clip = w.dir.join("clip.mp4");
    let made = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc=size=1280x720:duration=1:rate=5",
        ])
        .arg(&clip)
        .status();
    let video = made.is_ok_and(|s| s.success());
    assert!(video, "this test needs ffmpeg");

    w.open("New Upload", "New Upload");
    w.pick("clip.mp4");
    w.click("Add Files");
    w.pick("Album");
    w.click("Add Folder");
    w.until("the folder and the video's details", |w| {
        w.shows("720p")
            || w.app
                .core
                .video
                .read()
                .unwrap()
                .values()
                .any(Option::is_some)
    });
    w.until("both rows", |w| {
        w.has("Album") && w.has("clip.mp4") && w.shows("2 files") || w.shows("3 files")
    });
    w.click("Select None");
    w.click("Select All");
    w.click("Album");
    assert!(w.has("raw.bin"));
    w.menu("raw.bin", "Upload row menu");
    w.click("Upload only this");
    w.over = "New Upload".into();
    w.click("Select All");
    w.menu("clip.mp4", "Upload row menu");
    w.click("Video details");
    w.over = "New Upload".into();
    w.click("Copy");
    assert!(w.copied.contains("720"));
    w.click("Close");
    w.click("Split folders into separate uploads for each file and subfolder");
    w.click("Split folders into separate uploads for each file and subfolder");
    w.click("Upload a TXT with each video's technical details");
    w.click("Upload a TXT with each video's technical details");
    w.click("Copy public MEGA links instead of uploading");
    w.menu("clip.mp4", "Upload row menu");
    w.click("Remove");
    w.over = "New Upload".into();
    assert!(!w.has("clip.mp4"));
    w.click("Clear List");
    assert!(!w.has("Album"));

    w.pick("big.dat");
    w.click("Add Files");
    w.until("the file", |w| w.shows("1 file"));
    w.click("Split files over");
    w.click("Split size");
    w.key(Key::A, Modifiers::COMMAND);
    w.frame(vec![Input::Text("1".into())]);
    w.key(Key::Enter, Modifiers::NONE);
    w.choose("Parts to upload", "only part 2");
    w.choose("Parts to upload", "all parts");
    w.click("Add a .sha1 checksum file next to part 1");
    w.click("Add a .sha1 checksum file next to part 1");
    w.click("Keep everything in one account");
    w.click("Keep everything in one account");
    let mine = {
        let core = w.core();
        let space = core.accounts.get(EMAIL).unwrap().space.unwrap();
        format!(
            "{EMAIL}, {} free",
            crate::transfer::format_bytes(space.free())
        )
    };
    w.choose("Account", &mine);
    w.choose("Account", "Choose by free space");
    w.click("Create public links");
    w.click("Add thumbnails and previews for photos and videos");
    w.click("Add thumbnails and previews for photos and videos");
    w.click("Delete the local originals after they are uploaded");
    w.click("Upload");
    w.says("queued");
    w.until("the parts on MEGA", |w| {
        let store = w.app.core.store.read().unwrap();
        store.items.len() == 3
            && store
                .items
                .iter()
                .all(|i| i.status == TransferStatus::Completed)
    });
    w.until("the original to go", |w| !w.dir.join("big.dat").exists());

    w.core().store.write().unwrap().items.clear();
    w.open("New Upload", "New Upload");
    w.pick("clip.mp4");
    w.click("Add Files");
    w.pick("Album");
    w.click("Add Folder");
    w.until("both", |w| {
        w.has("Album") && w.has("clip.mp4") && w.has("Upload")
    });
    w.quiet();
    w.click("Create public links");
    assert!(w.shows("Anyone with a link can open that item."));
    w.click("Upload");
    w.says("queued");
    w.until("both uploads", |w| {
        let store = w.app.core.store.read().unwrap();
        store.items.len() == 2
            && store
                .items
                .iter()
                .all(|i| i.status == TransferStatus::Completed)
    });
    for panel in [false, true] {
        let act = |w: &mut Walk, name: &str, label: &str| {
            w.go("Uploads", NavView::Uploads);
            if panel {
                if w.app.selected != Some(w.id(name)) {
                    w.click(name);
                }
                w.panel(label);
            } else {
                w.menu(name, "Transfer menu");
                w.click(label);
            }
        };
        w.copied.clear();
        act(w, "Album", "Copy public link");
        assert!(w.copied.contains("/folder/"));
        w.copied.clear();
        act(w, "clip.mp4", "Copy video details");
        assert!(w.copied.contains("720"));
        act(w, "Album", "Show in Accounts");
        assert_eq!(w.app.view, NavView::Accounts);
        w.over = "Delete from MEGA".into();
        act(
            w,
            if panel { "clip.mp4" } else { "Album" },
            "Delete from MEGA",
        );
        w.over = "Delete from MEGA".into();
        w.click("Cancel");
        if panel {
            act(w, "clip.mp4", "Delete from MEGA");
            w.over = "Delete from MEGA".into();
            w.click("Delete from MEGA");
            w.quiet();
            assert!(w
                .core()
                .history
                .entries
                .read()
                .unwrap()
                .iter()
                .any(|e| e.deleted_remotely));
        }
    }
}

fn folder_picker(w: &mut Walk) {
    let link = {
        let core = w.core();
        let tree = core.accounts.connected(EMAIL).unwrap();
        let tree = tree.drive.read().unwrap();
        let album = tree.nodes.values().find(|n| n.name == "Album").unwrap();
        tree.public_url(&album.handle).unwrap()
    };
    let core = w.core();
    core.spawn(Arc::clone(&core).add_links(link, core.default_request()));
    w.over = "Folder picker".into();
    let open = |w: &Walk| w.app.dialogs.active == ActiveDialog::FolderPicker;
    w.until("the picker", open);
    w.click("Collapse All");
    w.click("Expand All");
    assert!(w.has("inner.txt"));
    w.click("Select None");
    w.click("Select All");
    w.menu("inner.txt", "Picker menu");
    w.click("Select only this");
    w.over = "Folder picker".into();
    w.click("Reload");
    w.quiet();
    w.until("the picker again", open);
    w.click("Cancel");
    assert_eq!(w.app.dialogs.active, ActiveDialog::None);
    let link = w
        .core()
        .history
        .entries
        .read()
        .unwrap()
        .iter()
        .find_map(|e| e.copyable_link().filter(|l| l.contains("/folder/")));
    core.spawn(Arc::clone(&core).add_links(link.unwrap(), core.default_request()));
    w.until("the picker", open);
    w.click("Close window");
    assert_eq!(w.app.dialogs.active, ActiveDialog::None);
    let link = w
        .core()
        .history
        .entries
        .read()
        .unwrap()
        .iter()
        .find_map(|e| e.copyable_link().filter(|l| l.contains("/folder/")));
    core.spawn(Arc::clone(&core).add_links(link.unwrap(), core.default_request()));
    w.until("the picker", open);
    w.pick("picked");
    w.click("Browse");
    w.click("Download 2 Files");
    w.until("the folder", |w| {
        w.dir.join("picked/Album/deep/inner.txt").exists()
            && w.dir.join("picked/Album/raw.bin").exists()
    });
}

fn streaming(w: &mut Walk) {
    w.go("Streaming", NavView::Streaming);
    w.click("Settings");
    w.go("Streaming", NavView::Streaming);
    w.fill(0, "nothing");
    w.click("Start Streaming");
    w.until("an error", |w| {
        w.has("Start Streaming") && !w.app.core.streams.is_running()
    });
    let link = w.fake.add_public_file("movie.mp4", &data(400_000));
    w.fill(0, &link);
    w.click("Start Streaming");
    w.until("the stream", |w| w.has("Copy Address"));
    w.click("Copy Address");
    assert!(w.copied.starts_with("http://127.0.0.1:"));
    w.click("Open in Player");
    assert!(w.opened().contains(&w.copied));
    let (url, client) = (w.copied.clone(), reqwest::Client::new());
    let body =
        w.rt.block_on(async { client.get(url).send().await.unwrap().bytes().await.unwrap() });
    assert_eq!(body.len(), 400_000);
    w.click("Stop Streaming");
    assert!(!w.core().streams.is_running());
}

fn tools(w: &mut Walk) {
    w.go("Tools", NavView::Tools);
    let whole = data(2_500_000);
    w.file("tools/film.mkv", &whole);
    w.pick("tools/film.mkv");
    w.click("Browse");
    w.pick("tools");
    w.at("Browse", 1, PointerButton::Primary);
    w.click("Part size");
    w.key(Key::A, Modifiers::COMMAND);
    w.frame(vec![Input::Text("1".into())]);
    w.key(Key::Enter, Modifiers::NONE);
    w.click("Add a .sha1 checksum file");
    w.click("Add a .sha1 checksum file");
    w.click("Delete the original after splitting");
    w.click("Split File");
    w.until("the parts", |w| w.shows("3 parts written"));
    assert!(!w.dir.join("tools/film.mkv").exists());
    w.pick("tools/film.mkv.part2-3");
    w.at("Browse", 2, PointerButton::Primary);
    w.click("Delete the parts after the joined file is verified");
    w.click("Join Parts");
    w.until("the joined file", |w| w.shows("The checksum matches"));
    assert_eq!(std::fs::read(w.dir.join("tools/film.mkv")).unwrap(), whole);
    assert!(!w.dir.join("tools/film.mkv.part2-3").exists());
    for button in ["Open DLC", "Open ELC or Text File"] {
        w.pick("links.dlc");
        w.click(button);
        w.over = "New Download".into();
        w.until("the links", |w| {
            w.app.dialogs.active == ActiveDialog::AddDownload
        });
        w.click("Cancel");
        w.app.dialogs.links.clear();
    }
}

fn history(w: &mut Walk) {
    w.go("History", NavView::History);
    for (label, kind) in [
        ("Downloads", "Download"),
        ("Uploads", "Upload"),
        ("Split and join", "Split"),
        ("Failed or cancelled", "Cancelled"),
        ("All", "Upload"),
    ] {
        w.at(label, 0, PointerButton::Primary);
        assert!(w.shows(kind), "{label}");
    }
    w.click("Copy Links");
    assert!(w.copied.contains("mega.nz"));

    // One finished upload without a link, one with, and one failed download.
    let find = |w: &Walk, f: &dyn Fn(&crate::services::history::HistoryEntry) -> bool| {
        let core = w.core();
        let entries = core.history.entries.read().unwrap();
        entries.iter().find(|e| f(e)).cloned().expect("an entry")
    };
    let album = find(w, &|e| e.name == "Album");
    let failed = find(w, &|e| e.name == "Two.bin");
    let split = find(w, &|e| e.name == "film.mkv");
    w.core()
        .history
        .entries
        .write()
        .unwrap()
        .retain(|e| [album.id, failed.id, split.id].contains(&e.id));
    w.frames(2);
    let row = |w: &Walk, id: Uuid| {
        let core = w.core();
        let entries = core.history.entries.read().unwrap();
        entries.iter().position(|e| e.id == id).unwrap()
    };
    let more = |w: &mut Walk, id: Uuid| {
        w.over = "History menu".into();
        let nth = row(w, id);
        w.at("More", nth, PointerButton::Primary);
    };
    more(w, album.id);
    w.copied.clear();
    w.click("Copy link");
    assert!(w.copied.contains("/folder/"));
    w.core().history.update(album.id, |e| e.public_link = None);
    more(w, album.id);
    w.click("Create public link");
    w.over = "Create a link".into();
    w.frames(1);
    w.click("Cancel");
    more(w, album.id);
    w.click("Create public link");
    w.over = "Create a link".into();
    w.copied.clear();
    w.click("Create and Copy");
    w.until("the new link", |w| w.copied.contains("mega.nz"));
    more(w, split.id);
    w.click("Open folder");
    assert!(w.opened().ends_with("tools"));
    more(w, album.id);
    w.click("Show in Accounts");
    assert_eq!(w.app.view, NavView::Accounts);
    w.go("History", NavView::History);
    more(w, album.id);
    w.click("Delete from MEGA");
    w.over = "Delete from MEGA".into();
    w.frames(1);
    w.click("Cancel");

    let count = |w: &Walk| w.app.core.history.entries.read().unwrap().len();
    w.click("Retry");
    w.until("the download", |w| w.dir.join("down/Two.bin").exists());
    w.until("its result", |w| count(w) == 4);
    let tick = |w: &mut Walk, name: &str| w.click(&format!("Tick {name}"));
    w.core().history.entries.write().unwrap().retain(|e| {
        e.outcome != crate::services::history::Outcome::Completed || e.name != "Two.bin"
    });
    std::fs::remove_file(w.dir.join("down/Two.bin")).unwrap();
    w.frames(1);
    tick(w, "Two.bin");
    w.click("Retry");
    w.until("the download", |w| w.dir.join("down/Two.bin").exists());
    more(w, split.id);
    w.click("Remove from History");
    w.click("Cancel");
    w.open("Remove", "Remove from history");
    w.click("Remove");
    assert!(!w
        .core()
        .history
        .entries
        .read()
        .unwrap()
        .iter()
        .any(|e| e.id == failed.id));
    w.asks(|w| w.click("Clear History"), "Remove");
    assert_eq!(count(w), 0);
}

fn smartproxy(w: &mut Walk) {
    w.go("SmartProxy", NavView::SmartProxy);
    let good = w.fake.base.trim_start_matches("http://").to_string();
    w.file("proxies.txt", format!("{good}\n127.0.0.1:1\n").as_bytes());
    w.pick("proxies.txt");
    w.click("Import TXT File");
    w.click("Add List");
    w.click("Remove");
    w.click("Add List");
    use crate::config::ProxyProtocolHint;
    for p in ProxyProtocolHint::ALL.iter().rev() {
        w.choose("List protocol", p.label());
        assert_eq!(w.app.proxies.lists[0].1, *p);
    }
    let list = format!("{}/proxies.txt", w.fake.base);
    w.fill(1, &list);
    w.click("Save");
    assert_eq!(w.cfg().smart_proxy.manual_proxies.len(), 2);
    w.until("the list", |w| w.has("Refresh Lists"));
    w.click("Refresh Lists");
    w.until("the list again", |w| w.has("Refresh Lists"));
    w.app.errors.clear();
    w.app.cfg.smart_proxy.remote_sources.clear();
    w.app.apply_config();

    w.click("Use SmartProxy for new downloads");
    w.click("Use SmartProxy for new downloads");
    let quota = "Switch to a proxy when the direct connection hits MEGA's quota";
    w.switch(quota, |c| c.smart_proxy.auto_rotate_on_509);
    let never = "Never use the direct connection (usually much slower)";
    w.switch(never, |c| c.smart_proxy.force_smart_proxy);
    w.click("More options");
    w.switch("Use a different proxy for every block", |c| {
        c.smart_proxy.rotate_after_success
    });
    w.switch("Choose at random among equally good proxies", |c| {
        c.smart_proxy.random_order
    });
    w.switch("Reload the lists when MegaRiver starts", |c| {
        c.smart_proxy.refresh_on_start
    });
    w.number("Connection timeout", 3, |c| c.smart_proxy.timeout_seconds);
    w.number("Longest pause after errors", 44, |c| {
        c.smart_proxy.ban_time_seconds
    });
    w.number("Reload lists every (0 = never)", 0, |c| {
        c.smart_proxy.refresh_interval_minutes
    });
    w.number("Try direct again after", 5, |c| {
        c.smart_proxy.direct_hold_minutes
    });
    w.number("Test at once", 2, |c| c.smart_proxy.parallel_tests as u64);
    w.switch("Also test blocked", |c| c.smart_proxy.test_blocked);
    w.switch("Block proxies that fail", |c| {
        c.smart_proxy.block_failed_tests
    });

    w.click("Test Proxies");
    let done = |w: &Walk| !w.app.core.proxies.read().unwrap().test.running;
    w.until("the results", |w| {
        done(w) && w.app.core.proxies.read().unwrap().working().count() == 1
    });
    assert_eq!(w.core().proxies.read().unwrap().blocked_count(), 1);
    for (label, rows) in [("Working", 1), ("Untested", 0), ("Blocked", 1), ("All", 2)] {
        w.click(label);
        assert_eq!(w.find("Test").len(), rows, "{label}");
    }
    w.click("Unblock");
    assert_eq!(w.core().proxies.read().unwrap().blocked_count(), 0);
    w.at("Test", 1, PointerButton::Primary);
    w.until("the single test", |w| {
        done(w) && w.app.core.proxies.read().unwrap().blocked_count() == 1
    });
    w.open("Unblock All", "Unblock all");
    w.click("Cancel");
    w.click("Unblock All");
    w.click("Unblock All");
    assert_eq!(w.core().proxies.read().unwrap().blocked_count(), 0);

    for (label, lines) in [("Export all addresses", 2), ("Export working addresses", 1)] {
        w.pick("export.txt");
        w.open("More", "Proxy menu");
        w.click(label);
        let text = std::fs::read_to_string(w.dir.join("export.txt")).unwrap();
        assert_eq!(text.lines().count(), lines, "{label}");
    }
    w.open("More", "Proxy menu");
    w.click("Reset ranking");
    w.over = "Reset ranking".into();
    w.frames(1);
    w.click("Cancel");
    w.open("More", "Proxy menu");
    w.click("Reset ranking");
    w.over = "Reset ranking".into();
    w.click("Reset Ranking");
    assert_eq!(w.core().proxies.read().unwrap().working().count(), 0);

    // A server that accepts but never answers keeps the test busy until it is stopped.
    let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let slow = silent.local_addr().unwrap().to_string();
    w.fill(0, &format!("{good}\n127.0.0.1:1\n{slow}"));
    w.click("Save");
    w.click("Test Proxies");
    w.click("Stop Test");
    w.until("the test to stop", done);
    w.at("Remove", 2, PointerButton::Primary);
    assert_eq!(w.core().proxies.read().unwrap().entries.len(), 2);
    w.click("Test Proxies");
    w.until("the results", |w| {
        done(w) && w.app.core.proxies.read().unwrap().blocked_count() == 1
    });
    w.click("Remove Failed");
    assert_eq!(w.core().proxies.read().unwrap().entries.len(), 1);
    w.open("More", "Proxy menu");
    w.click("Remove all proxies");
    w.over = "Remove all proxies".into();
    w.frames(1);
    w.click("Cancel");
    w.open("More", "Proxy menu");
    w.click("Remove all proxies");
    w.over = "Remove all proxies".into();
    w.click("Remove All");
    assert!(w.core().proxies.read().unwrap().entries.is_empty());

    // Without an account only the connection can be tested, so it asks first.
    w.fill(0, &good);
    w.click("Save");
    w.app.cfg.smart_proxy.enabled = false;
    w.app.apply_config();
}

const OTHER: &str = "second@example.org";

fn add_accounts(w: &mut Walk) {
    w.click("Add Accounts");
    assert_eq!(w.popup(), Some("import"));
    w.click("Cancel");
    assert_eq!(w.popup(), None);
    w.click("Add Accounts");
    w.pick("nothing");
    w.click("MegaDoctor Folder");
    assert!(w.shows("This folder has no megadoctor_accounts file"));
    w.click("Replace the saved password of accounts I already have");
    w.click("Forget them when MegaRiver closes");
    w.fill(0, &format!("{OTHER}#wrong"));
    w.click("Add 1 Account");
    assert_eq!(w.core().accounts.emails().len(), 2);

    w.click("Export");
    w.click("Cancel");
    w.click("Export");
    w.fill(0, "backup pass");
    w.click("Show");
    w.click("Hide");
    w.fill(1, "another");
    w.click("Export");
    assert!(w.shows("The passwords are not the same"));
    w.fill(1, "backup pass");
    w.pick("all.mb2accounts");
    w.click("Export");
    w.says("Accounts exported");
    w.core().accounts.remove(&w.core().vault, OTHER);
    w.click("Add Accounts");
    w.pick("all.mb2accounts");
    w.click("Backup File");
    w.fill(0, "not it");
    w.click("Show");
    w.click("Hide");
    w.click("Import");
    assert_eq!(w.popup(), Some("import"));
    w.fill(0, "backup pass");
    w.click("Import");
    w.says("1 account added");
    assert_eq!(w.core().accounts.emails().len(), 2);
}

fn check_accounts(w: &mut Walk) {
    w.asks(|w| w.click("Check"), "Check");
    w.says("1 checked, 1 with problems");
    let session = w.core().accounts.get(EMAIL).unwrap().session;
    assert!(session.is_some());
    w.core().accounts.update(OTHER, |a| {
        a.session = session;
        a.status = AccountStatus::Failed("The session ended".into());
    });
    w.click("Last Check");
    assert_eq!(w.popup(), Some("report"));
    let labels: Vec<String> = w.controls.iter().map(|c| c.label.clone()).collect();
    for label in labels.iter().filter(|l| l.ends_with("(1)")) {
        w.click(label);
        assert!(w.shows("@example"));
    }
    w.click("All (2)");
    w.click("Clear 1 Rejected Session");
    assert_eq!(w.core().accounts.get(OTHER).unwrap().session, None);
    w.click("Copy Report");
    assert!(w.copied.contains(OTHER));
    w.click("Close");
    assert_eq!(w.popup(), None);

    w.click("Hide failed");
    assert!(!w.has(OTHER));
    w.click("Hide failed");
    w.click("By free space");
    w.click("By email");
    w.click("Copy Emails");
    assert_eq!(w.copied.lines().count(), 2);
}

fn mail(w: &mut Walk) {
    let tick = [EMAIL, OTHER].map(|e| format!("Tick {e}"));
    w.click(&tick[0]);
    w.click(&tick[1]);
    w.click("Read Emails");
    assert_eq!(w.popup(), Some("mail"));
    w.choose("Mailbox", OTHER);
    w.choose("Mailbox", EMAIL);
    w.click("Use MEGA Password");
    w.until("the refusal", |w| {
        w.shows("Wrong mailbox address or password")
    });
    w.fill(0, "mail pass");
    w.click("Show");
    w.click("Hide");
    w.click("Open Mailbox");
    w.until("the messages", |w| w.has("2026-12-01 10:20  Welcome"));
    w.click("2026-12-01 10:20  Welcome");
    w.until("the message", |w| w.shows("The code is 42"));
    w.click("Read All Opened (1)");
    w.until("the text", |w| w.has("Copy All Text"));
    w.click("Copy All Text");
    assert!(w.copied.contains("The code is 42"));
    w.click("Close");
    assert_eq!(w.popup(), None);
    w.click(&tick[0]);
    w.asks(|w| w.click("Remove"), "Remove");
    assert_eq!(w.core().accounts.emails(), [EMAIL]);
}

fn drive(w: &mut Walk) {
    let tree = |w: &Walk| {
        w.core()
            .accounts
            .connected(EMAIL)
            .unwrap()
            .drive
            .read()
            .unwrap()
            .clone()
    };
    let named = |w: &Walk, name: &str| tree(w).nodes.values().find(|n| n.name == name).cloned();
    // The same actions are in the right-click menu and behind "Selected Items".
    let act = |w: &mut Walk, item: &str, label: &str| {
        if w.app.accounts.has_selected(item) {
            w.over = "Drive menu".into();
            w.click("Selected Items");
        } else {
            w.menu(item, "Drive menu");
        }
        w.click(label);
    };
    w.click("Rubbish Bin");
    w.click("Cloud Drive");
    act(w, "Cloud Drive", "New folder");
    assert_eq!(w.popup(), Some("new_folder"));
    w.click("Cancel");
    act(w, "Cloud Drive", "New folder");
    w.fill(0, "Papers");
    w.click("Create");
    w.until("the folder", |w| w.has("Papers"));

    w.fake.add_public_file("clip.mp4", &data(5_000));
    w.click("Refresh");
    w.quiet();
    w.click("clip.mp4");
    act(w, "clip.mp4", "Copy name");
    assert_eq!(w.copied, "clip.mp4");
    act(w, "clip.mp4", "Copy path");
    assert_eq!(w.copied, "/clip.mp4");
    act(w, "clip.mp4", "Remove public link");
    w.quiet();
    assert!(named(w, "clip.mp4").unwrap().public.is_none());
    w.copied.clear();
    w.asks(
        |w| act(w, "clip.mp4", "Copy public link"),
        "Create and Copy",
    );
    w.until("the link", |w| w.copied.contains("mega.nz"));
    w.quiet();
    act(w, "clip.mp4", "Rename");
    w.click("Cancel");
    act(w, "clip.mp4", "Rename");
    w.fill(0, "Renamed clip.mp4");
    w.click("Rename");
    w.until("the new name", |w| w.has("Renamed clip.mp4"));
    let clip = "Renamed clip.mp4";
    act(w, clip, "Copy to another folder");
    w.click("Cancel");
    act(w, clip, "Copy to another folder");
    act(w, "Papers", "Paste here");
    w.quiet();
    assert_eq!(tree(w).nodes.values().filter(|n| n.name == clip).count(), 2);
    act(w, clip, "Move to another folder");
    act(w, "Album", "Paste here");
    w.quiet();
    act(w, "Papers", "Download");
    w.until("the download", |w| {
        w.dir.join("down/Papers").join(clip).exists()
    });
    act(w, "Papers", "Upload here");
    assert_eq!(w.app.dialogs.active, ActiveDialog::AddUpload);
    w.click("Use Drive Root");
    w.click("Cancel");
    w.asks(|w| act(w, "Papers", "Delete"), "Delete");
    w.quiet();
    let trash = tree(w).trash.clone();
    assert_eq!(named(w, "Papers").unwrap().parent, trash);
    w.asks(|w| act(w, "Album", "Permanently delete"), "Delete for Good");
    w.quiet();
    assert!(named(w, "Album").is_none());
    w.asks(
        |w| act(w, "Rubbish Bin", "Empty Rubbish Bin"),
        "Empty Rubbish Bin",
    );
    w.quiet();
    assert!(named(w, "Papers").is_none());

    w.fill(1, "movie");
    w.click("Find");
    assert!(w.shows("1 result"));
    w.click("Copy Paths");
    assert!(w.copied.contains("/movie.mp4"));
    let row = format!("/movie.mp4  ({EMAIL})");
    w.click(&row);
    assert!(w.has("Refresh"));
    w.click("Find");
    w.click("Close Results");
    w.click("Refresh");
    w.quiet();
}

fn account_menu(w: &mut Walk) {
    let act = |w: &mut Walk, label: &str| {
        w.menu(EMAIL, "Account menu");
        w.click(label);
    };
    let links = |w: &Walk| {
        let open = w.core().accounts.connected(EMAIL).unwrap();
        let tree = open.drive.read().unwrap();
        tree.nodes.values().filter(|n| n.public.is_some()).count()
    };
    act(w, "Refresh");
    w.quiet();
    act(w, "Copy email");
    assert_eq!(w.copied, EMAIL);
    act(w, "Copy all public links");
    assert!(w.copied.lines().count() == links(w) && links(w) > 0);
    w.asks(|w| act(w, "Remove all public links"), "Remove Links");
    w.quiet();
    assert_eq!(links(w), 0);
    w.asks(|w| act(w, "Create links for everything"), "Create Links");
    w.quiet();
    assert!(links(w) > 0);
    act(w, "Read emails");
    assert_eq!(w.popup(), Some("mail"));
    w.click("Close");
    act(w, "Open MEGA in a private window");
    assert!(w.opened().contains("https://mega.nz/login"));
    act(w, "Show recovery key");
    w.click("Cancel");
    act(w, "Show recovery key");
    w.fill(0, PASSWORD);
    w.click("Show");
    w.click("Hide");
    w.click("Show Key");
    w.until("the key", |w| w.popup() == Some("recovery_key"));
    w.click("Copy");
    assert_eq!(w.copied.len(), 22);
    w.click("Close");
    act(w, "Sign out");
    w.until("the end of the session", |w| {
        w.app.core.accounts.connected(EMAIL).is_none()
    });
    act(w, "Sign in");
    w.until("the session", |w| {
        w.app.core.accounts.connected(EMAIL).is_some()
    });
    w.quiet();
    act(w, "Sign out");
    w.until("the end of the session", |w| {
        w.app.core.accounts.connected(EMAIL).is_none()
    });
    w.click("Sign In");
    w.until("the session", |w| {
        w.app.core.accounts.connected(EMAIL).is_some()
    });
    w.quiet();
    act(w, "Empty account");
    w.click("Cancel");
    act(w, "Empty account");
    w.fill(0, EMAIL);
    w.click("Delete Everything");
    w.quiet();
    let open = w.core().accounts.connected(EMAIL).unwrap();
    assert_eq!(open.drive.read().unwrap().nodes.len(), 2);
}

fn leftovers(w: &mut Walk) {
    // The color picker is egui's own.
    w.go("Settings", NavView::Settings);
    w.tab("Appearance", SettingsTab::Appearance);
    w.open("Custom accent color", "Color");
    let label = |w: &Walk, text: &str| {
        let hit = |c: &&Control| c.key.starts_with("Color") && c.label.starts_with(text);
        w.controls.iter().find(hit).map(|c| c.label.clone())
    };
    let mode = label(w, "U").or_else(|| label(w, "F")).unwrap();
    w.click(&mode);
    let copy = label(w, "\u{1f4cb}").unwrap();
    w.click(&copy);
    assert!(!w.copied.is_empty());
    let numbers = |w: &Walk| {
        let hit = |c: &&Control| c.key.starts_with("Color") && c.role == Role::SpinButton;
        w.controls
            .iter()
            .filter(hit)
            .map(|c| (c.key.clone(), c.rect.center()))
            .collect::<Vec<_>>()
    };
    for (key, at) in numbers(w) {
        w.clicked.insert(key);
        w.press(at, PointerButton::Primary);
        w.key(Key::Enter, Modifiers::NONE);
    }
    w.key(Key::Escape, Modifiers::NONE);

    // Two links at once, and a job that is cancelled.
    let two = [("A.bin", 10), ("B.bin", 20)].map(|(n, len)| w.fake.add_public_file(n, &data(len)));
    w.open("Add MEGA Link", "?");
    w.fill(0, &two.join("\n"));
    w.click("Add 2 Links");
    w.until("both files", |w| {
        w.dir.join("down/A.bin").exists() && w.dir.join("down/B.bin").exists()
    });
    w.quiet();
    let job = w.core().job("Something slow");
    w.frames(2);
    w.click("Cancel");
    assert!(job.is_cancelled());
    drop(job);
    w.frames(2);

    let core = w.core();
    let mut cfg = (*core.cfg()).clone();
    cfg.smart_proxy.enabled = true;
    w.app.cfg = cfg;
    w.app.apply_config();
    let files = {
        let key = crate::mega::crypto::MegaFileKey::random();
        let file = |name: &str| crate::mega::ResolvedMegaFile {
            handle: name.into(),
            name: name.into(),
            size: 5,
            file_key: key.clone(),
            folder_path: vec!["Album".into()],
            ..Default::default()
        };
        vec![file("inner.txt"), file("raw.bin")]
    };
    w.app.dialogs.open_picker(
        FolderPicker::new(files, w.dir.join("x")),
        core.default_request(),
    );
    w.frames(3);
    if w.has("Use SmartProxy when MEGA's quota runs out") {
        w.click("Use SmartProxy when MEGA's quota runs out");
    }
    w.click("inner.txt");
    w.click("Download 1 File");
    assert_eq!(w.app.dialogs.active, ActiveDialog::None);
    core.store.write().unwrap().items.clear();
}

/// Everything that ends the session, one start of the app for each.
fn endings(mut w: Walk) -> Walk {
    let leave = |w: &mut Walk| {
        w.until("the window to close", |w| {
            w.commands.contains(&ViewportCommand::Close)
        });
    };
    // Two-factor sign-in, without a saved session that would skip the question.
    let core = w.core();
    for email in core.accounts.emails() {
        core.accounts.remove(&core.vault, &email);
    }
    drop(core);
    w.fake.state.lock().unwrap().mfa = Some("123456".into());
    w.core()
        .accounts
        .import(&[(EMAIL.into(), PASSWORD.into())], false, false);
    w.go("Accounts", NavView::Accounts);
    w.click("Sign In");
    let asks = |w: &Walk| w.app.dialogs.is_asking_code();
    w.until("the question", asks);
    w.click("Cancel");
    w.quiet();
    w.click("Sign In");
    w.until("the question", asks);
    w.fill(0, "000000");
    w.click("Sign In");
    w.until("the second try", |w| {
        w.shows("MEGA did not accept that code")
    });
    w.fill(0, "123456");
    w.click("Sign In");
    w.until("the session", |w| {
        w.app.core.accounts.connected(EMAIL).is_some()
    });
    w.says("Signed in to");
    w.quiet();

    // Backup, then both resets, then the backup again.
    w.go("Settings", NavView::Settings);
    w.tab("General", SettingsTab::General);
    let backup =
        std::env::temp_dir().join(format!("megariver_walk_{}.mrbackup", std::process::id()));
    w.fill(0, "backup password");
    w.fill(1, "backup password");
    PICKS.with_borrow_mut(|p| p.push(backup.clone()));
    w.click("Export Settings");
    w.until("the backup", |w| w.shows("Settings exported"));
    w.click("Remove All Accounts");
    w.click("Cancel");
    w.click("Remove All Accounts");
    w.fill(0, "MegaRiver");
    w.click("Remove All Accounts");
    leave(&mut w);

    let mut w = w.restart();
    assert!(w.core().accounts.emails().is_empty());
    // Without an account a proxy test only checks the connection, so it asks first.
    w.go("SmartProxy", NavView::SmartProxy);
    let good = w.fake.base.trim_start_matches("http://").to_string();
    w.fill(0, &good);
    w.click("Save");
    w.asks(|w| w.click("Test Proxies"), "Test HTTPS Only");
    w.until("the result", |w| {
        let pool = w.app.core.proxies.read().unwrap();
        !pool.test.running && pool.working().count() + pool.blocked_count() == 1
    });
    w.go("Settings", NavView::Settings);
    w.click("Reset MegaRiver");
    w.click("Cancel");
    w.click("Reset MegaRiver");
    w.fill(0, "MegaRiver");
    w.click("Reset MegaRiver");
    leave(&mut w);

    let mut w = w.restart();
    w.go("Settings", NavView::Settings);
    w.fill(0, "backup password");
    for answer in ["Cancel", "Import and Quit"] {
        PICKS.with_borrow_mut(|p| p.push(backup.clone()));
        w.click("Import Settings");
        w.click(answer);
    }
    leave(&mut w);
    let _ = std::fs::remove_file(backup);

    // A vault behind a password, then one whose key is missing from the keyring.
    let w = w.restart();
    assert_eq!(w.core().accounts.emails(), [EMAIL]);
    let core = w.core();
    w.rt.block_on(core.vault.set_store(KeyStore::Password, "master pass"))
        .unwrap();
    drop(core);
    let mut w = w.restart();
    assert!(w.core().vault.is_locked());
    w.click("Unlock");
    assert!(w.app.settings.tab == SettingsTab::Security);
    w.fill(0, "nope nope");
    w.click("Show");
    w.click("Hide");
    w.click("Unlock");
    w.until("the refusal", |w| w.shows("Wrong master password"));
    w.fill(0, "master pass");
    w.click("Unlock");
    w.until("the vault", |w| w.app.core.accounts.emails() == [EMAIL]);
    assert!(!w.core().vault.is_locked());
    let core = w.core();
    w.rt.block_on(core.vault.set_store(KeyStore::Keyring, ""))
        .unwrap();
    drop(core);
    let key = crate::services::vault::hide_keyring(true);
    let mut w = w.restart();
    crate::services::vault::hide_keyring(false);
    assert!(key && w.core().vault.is_locked());
    w.app.errors.clear();
    w.click("Unlock");
    w.click(RETRY_KEYRING);
    w.until("the vault", |w| w.app.core.accounts.emails() == [EMAIL]);
    assert!(!w.core().vault.is_locked());
    // Closing while something is still downloading.
    w.app.cfg.download_speed_limit_kbps = 50;
    w.app.apply_config();
    let link = w.fake.add_public_file("One.bin", &data(3_000_000));
    let core = w.core();
    w.rt.block_on(Arc::clone(&core).add_links(link, core.default_request()));
    w.until("a running download", |w| {
        w.status("One.bin") == TransferStatus::Running
    });
    w.commands.clear();
    let close = |w: &mut Walk| {
        w.closing = true;
        w.frames(2);
    };
    w.asks(close, "Quit");
    assert!(w.commands.contains(&ViewportCommand::CancelClose));
    leave(&mut w);
    w
}

#[test]
#[ignore = "changes the profile other tests share; every_control_does_something runs it alone"]
fn walk() {
    let mut w = Walk::new("all");
    w.data = vec![
        EMAIL,
        OTHER,
        "Notes.txt",
        "One.bin",
        "Two.bin",
        "Three.bin",
        "clip.mp4",
        "Album",
        "raw.bin",
        "deep",
        "inner.txt",
        "big.dat",
        "film.mkv",
        "movie.mp4",
        "Papers",
        "Copied.txt",
        "A.bin",
        "B.bin",
    ];
    w.sign_in();
    frame_controls(&mut w);
    text_menus(&mut w);
    new_download(&mut w);
    settings(&mut w);
    transfers(&mut w);
    uploads(&mut w);
    folder_picker(&mut w);
    streaming(&mut w);
    tools(&mut w);
    history(&mut w);
    smartproxy(&mut w);
    w.go("Accounts", NavView::Accounts);
    add_accounts(&mut w);
    check_accounts(&mut w);
    mail(&mut w);
    drive(&mut w);
    account_menu(&mut w);
    leftovers(&mut w);
    let w = endings(w.restart());
    let missing = w.missing();
    println!("{} controls clicked", w.clicked.len());
    for key in &w.clicked {
        println!("  {key}");
    }
    let _ = std::fs::remove_dir_all(&w.dir);
    assert!(missing.is_empty(), "never clicked:\n{missing:#?}");
}

#[test]
fn every_control_does_something() {
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "app::walk::walk", "--ignored", "--nocapture"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout) + String::from_utf8_lossy(&out.stderr);
    println!("{text}");
    assert!(out.status.success(), "{text}");
}
