//! Takes pictures of every page with example data, for the README and for checking the
//! look of a change. Needs a display; a virtual one works:
//!
//! PICTURES=/tmp/pictures xvfb-run -s "-screen 0 1920x1200x24" \
//!     cargo test --release -- --ignored take_pictures

use super::*;
use crate::config::ThemeMode;
use crate::mega::fake::{FakeMega, EMAIL, PASSWORD};
use crate::transfer::TransferItem;
use crate::ui::dialogs::ActiveDialog;
use eframe::icon_data::IconDataExt;
#[cfg(windows)]
use winit::platform::windows::EventLoopBuilderExtWindows;
#[cfg(unix)]
use winit::platform::x11::EventLoopBuilderExtX11;

const MB: u64 = 1024 * 1024;

type Scene = (String, Box<dyn Fn(&mut MegaRiverApp)>);

struct Camera {
    app: MegaRiverApp,
    scenes: Vec<Scene>,
    dir: PathBuf,
    current: usize,
    frame: usize,
}

impl eframe::App for Camera {
    /// Without this, whatever lies under the mouse would look hovered.
    fn raw_input_hook(&mut self, _: &egui::Context, raw: &mut egui::RawInput) {
        raw.events.push(egui::Event::PointerGone);
    }

    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let shot = ctx.input(|i| {
            i.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(Arc::clone(image)),
                _ => None,
            })
        });
        if let Some(image) = shot {
            let png = egui::IconData {
                rgba: image.pixels.iter().flat_map(|p| p.to_array()).collect(),
                width: image.width() as u32,
                height: image.height() as u32,
            };
            let name = format!("{}.png", self.scenes[self.current].0);
            std::fs::write(self.dir.join(name), png.to_png_bytes().unwrap()).unwrap();
            self.current += 1;
            self.frame = 0;
        }
        let Some((_, set)) = self.scenes.get(self.current) else {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        };
        if self.frame == 0 {
            self.app.dialogs = Dialogs::default();
            self.app.selected = None;
            set(&mut self.app);
        }
        // Keeps the example speeds.
        self.app.last_tick = Instant::now();
        self.app.frame(ctx);
        self.frame += 1;
        if self.frame == 12 {
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(Default::default()));
        }
        ctx.request_repaint();
    }
}

fn transfers() -> Vec<TransferItem> {
    let item = |name: &str, status, done: u64, total: u64, speed: u64| {
        let path = PathBuf::from("/home/you/Downloads").join(name);
        let link = "https://mega.nz/file/example".into();
        let mut i = TransferItem::new(TransferKind::Download, name.into(), link, path, total, 6);
        i.status = status;
        i.completed_bytes = done;
        i.speed_bps = speed;
        i.active_slots = if speed > 0 { 6 } else { 0 };
        i
    };
    use TransferStatus::*;
    let mut film = item(
        "Summer Recording.mkv",
        Running,
        812 * MB,
        2_340 * MB,
        9 * MB,
    );
    film.labels = vec!["2160p".into(), "HDR10".into()];
    film.push_log("Connected");
    let mut photos = item("Photos 2026.zip", Running, 96 * MB, 640 * MB, 3 * MB);
    photos.active_proxy = Some("203.0.113.5:8080".into());
    let failed = Failed("The link was removed by its owner".into());
    vec![
        item("Notes.txt", Completed, 2_048, 2_048, 0),
        film,
        photos,
        item("Backup.tar.gz", Paused, 150 * MB, 410 * MB, 0),
        item("Album.flac", Queued, 0, 380 * MB, 0),
        item("Lecture 04.mp4", Queued, 0, 720 * MB, 0),
        item("Old Archive.rar", failed, 0, 90 * MB, 0),
    ]
}

fn example_app(rt: &tokio::runtime::Runtime, fake: &FakeMega) -> MegaRiverApp {
    let core = rt.block_on(Core::for_tests(&fake.base));
    for (name, size) in [
        ("Holiday.mp4", 900_000),
        ("Invoice March.pdf", 48_000),
        ("Notes.txt", 2_000),
        ("Playlist.m3u", 700),
    ] {
        fake.add_public_file(name, &vec![7; size]);
    }
    let accounts = [(EMAIL.to_string(), PASSWORD.to_string())];
    core.accounts.import(&accounts, false, false);
    rt.block_on(async { core.open_account(EMAIL, None).await })
        .unwrap();
    let more = ["archive@example.com", "work@example.com"].map(|e| (e.into(), "x".into()));
    core.accounts.import(&more, false, true);

    let items = transfers();
    for i in &items {
        if !i.status.is_active() {
            core.history
                .add(crate::transfer::scheduler::history_entry(i));
        }
    }
    {
        let mut store = core.store.write().unwrap();
        store.total_download_bps = items.iter().map(|i| i.speed_bps).sum();
        store.items = items;
        store.speed_history_bps = (0..60_u32)
            .map(|i| {
                let wave = (f64::from(i) / 5.0).sin() + (f64::from(i) / 2.3).cos() * 0.4;
                ((9.0 + 2.0 * wave) * f64::from(i.min(12)) / 12.0 * MB as f64) as u64
            })
            .collect();
    }
    let mut app = MegaRiverApp::new(core, Arc::default());
    app.cfg.smart_proxy.enabled = true;
    app.cfg.smart_proxy.manual_proxies = ["203.0.113.5:8080", "socks5://198.51.100.7:1080"]
        .into_iter()
        .chain(["192.0.2.44:3128"])
        .map(String::from)
        .collect();
    app.core.set_cfg(app.cfg.clone());
    let mut pool = app.core.proxies.write().unwrap();
    pool.rebuild();
    pool.finish_test("http://203.0.113.5:8080", Ok(142));
    let refused = (
        crate::proxy::Outcome::Unavailable,
        "Connection refused".into(),
    );
    pool.finish_test("http://192.0.2.44:3128", Err(refused));
    drop(pool);
    app.proxies.load(&app.cfg);
    app
}

#[test]
#[ignore = "needs a display and PICTURES, the folder to save to"]
fn take_pictures() {
    let dir = PathBuf::from(std::env::var("PICTURES").expect("set PICTURES to a folder"));
    std::fs::create_dir_all(&dir).unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let fake = rt.block_on(FakeMega::start());
    let app = example_app(&rt, &fake);

    let mut scenes: Vec<Scene> = Vec::new();
    for mode in [ThemeMode::Dark, ThemeMode::Light] {
        let mut add = |name: &str, set: Box<dyn Fn(&mut MegaRiverApp)>| {
            let set = move |app: &mut MegaRiverApp| {
                app.cfg.ui.theme_mode = mode;
                app.view = NavView::AllTransfers;
                set(app);
            };
            let name = format!("{name} {mode:?}").to_lowercase().replace(' ', "-");
            scenes.push((name, Box::new(set)));
        };
        for view in [
            NavView::AllTransfers,
            NavView::History,
            NavView::Accounts,
            NavView::Streaming,
            NavView::SmartProxy,
            NavView::Tools,
        ] {
            add(
                &format!("{view:?}"),
                Box::new(move |a| {
                    a.view = view;
                    a.accounts.selected = Some(EMAIL.into());
                }),
            );
        }
        for (tab, label) in SettingsTab::ALL {
            add(
                &format!("settings {label}"),
                Box::new(move |a| {
                    a.view = NavView::Settings;
                    a.settings.tab = tab;
                }),
            );
        }
        add(
            "details",
            Box::new(|a| a.selected = a.core.store.read().unwrap().items.get(1).map(|i| i.id)),
        );
        add(
            "empty",
            Box::new(|a| {
                a.view = NavView::Uploads;
            }),
        );
        add(
            "new download",
            Box::new(|a| a.dialogs.open_download(&a.core.clone(), "", None)),
        );
        add(
            "new upload",
            Box::new(|a| {
                a.dialogs.open_upload(&a.cfg);
                assert!(a.dialogs.active == ActiveDialog::AddUpload);
            }),
        );
        add(
            "question",
            Box::new(|a| a.handle_task(TaskAction::RequestCancelAll)),
        );
        add(
            "picker",
            Box::new(|a| {
                let file = |name: &str, folder: &str, size| crate::mega::ResolvedMegaFile {
                    name: name.into(),
                    size,
                    folder_path: vec!["Shared".into(), folder.into()],
                    ..Default::default()
                };
                let files = vec![
                    file("Episode 1.mkv", "Season 1", 700 * MB),
                    file("Episode 2.mkv", "Season 1", 710 * MB),
                    file("Cover.jpg", "Extras", 2 * MB),
                ];
                let picker = FolderPicker::new(files, PathBuf::from("/home/you/Downloads"));
                a.dialogs.open_picker(picker, Default::default());
            }),
        );
    }

    let zoom = 1.5;
    let size = egui::vec2(1120.0, 720.0) * zoom;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size(size)
            .with_decorations(false)
            .with_transparent(true)
            .with_clamp_size_to_monitor_size(false),
        // Tests don't run on the main thread.
        event_loop_builder: Some(Box::new(|b| {
            b.with_any_thread(true);
            #[cfg(unix)]
            b.with_x11();
        })),
        ..Default::default()
    };
    let start = move |cc: &eframe::CreationContext<'_>| {
        let mut app = app;
        app.window_opened(&cc.egui_ctx);
        app.cfg.ui.zoom = zoom;
        let camera = Camera {
            app,
            scenes,
            dir,
            current: 0,
            frame: 0,
        };
        Ok(Box::new(camera) as Box<dyn eframe::App>)
    };
    eframe::run_native("MegaRiver", options, Box::new(start)).unwrap();
}
