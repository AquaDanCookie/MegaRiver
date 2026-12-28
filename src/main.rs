// The debug build keeps its console for messages.
#![cfg_attr(
    all(windows, not(debug_assertions), not(test)),
    windows_subsystem = "windows"
)]

mod app;
mod config;
mod mega;
mod platform;
mod proxy;
mod services;
mod tools;
mod transfer;
mod ui;

use crate::app::{AfterClose, MegaRiverApp};
use crate::config::AppConfig;
use crate::services::{desktop, Core};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const APP_ID: &str = "megariver";

/// One window onto the app. The app itself outlives it while MegaRiver is in the tray.
struct Window(Arc<Mutex<MegaRiverApp>>);

impl eframe::App for Window {
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        ui::window_frame::inject_pending_release(ctx, raw_input);
    }

    /// Transparent so the desktop shows through outside the rounded window corners.
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0; 4]
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.0.lock().unwrap().frame(ctx);
    }
}

fn window_options() -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        // Wayland compositors pick the taskbar icon by matching app_id to a
        // megariver.desktop file; without it KDE shows its generic placeholder.
        .with_app_id(APP_ID)
        .with_title("MegaRiver")
        // MegaRiver draws its own title bar and border (src/ui/window_frame.rs).
        .with_decorations(false)
        .with_transparent(true)
        .with_inner_size([1120.0, 720.0])
        .with_min_inner_size([720.0, 480.0]);
    // X11 and Windows read the icon from the window itself.
    match eframe::icon_data::from_png_bytes(include_bytes!("../assets/megariver-256.png")) {
        Ok(icon) => viewport = viewport.with_icon(icon),
        Err(err) => tracing::warn!("Window icon failed to load: {err}"),
    }
    eframe::NativeOptions {
        viewport,
        // The window can be closed to the tray and opened again.
        run_and_return: true,
        ..Default::default()
    }
}

/// winit only takes a Wayland window off the screen when its event loop turns again, so a
/// closed window would stay visible in the tray. This run stops before drawing anything.
fn finish_closing_window() {
    if std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty()) {
        let stop = Box::new(|_: &eframe::CreationContext<'_>| Err("window closed".into()));
        let _ = eframe::run_native("MegaRiver", window_options(), stop);
    }
}

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("megariver=info")),
        )
        .init();

    let Some(listener) = desktop::claim_instance() else {
        println!("MegaRiver is already running. Its window was asked to come forward.");
        return Ok(());
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("Failed to initialize Tokio runtime");
    let core = runtime.block_on(Core::start(AppConfig::load()));
    let requests = Arc::new(desktop::DesktopRequests::default());
    if let Some(listener) = listener {
        desktop::listen_for_launches(listener, Arc::clone(&requests), Arc::clone(&core));
    }

    let app = MegaRiverApp::new(Arc::clone(&core), Arc::clone(&requests));
    let tray_visible = Arc::clone(&app.tray_visible);
    runtime.block_on(async { core.spawn_loops() });
    runtime.spawn(Arc::clone(&core).relink_old_downloads());
    runtime.spawn(Arc::clone(&core).run_tray(Arc::clone(&requests), tray_visible));

    let app = Arc::new(Mutex::new(app));
    let result = loop {
        let shared = Arc::clone(&app);
        let closed = eframe::run_native(
            "MegaRiver",
            window_options(),
            Box::new(move |cc| {
                shared.lock().unwrap().window_opened(&cc.egui_ctx);
                Ok(Box::new(Window(shared)))
            }),
        );
        if closed.is_err() || app.lock().unwrap().after_close == AfterClose::Quit {
            break closed;
        }
        finish_closing_window();
        // In the tray: keep statistics and the clipboard going until someone wants the
        // window back.
        let reopen = loop {
            if requests.show.load(Ordering::Relaxed) {
                break true;
            }
            if !app.lock().unwrap().tick_hidden() {
                break false;
            }
            #[cfg(windows)]
            desktop::handle_messages();
            std::thread::sleep(Duration::from_millis(150));
        };
        if !reopen {
            break Ok(());
        }
    };
    app.lock().unwrap().shut_down(&runtime);
    runtime.shutdown_timeout(Duration::from_secs(2));
    #[cfg(windows)]
    if let Err(e) = &result {
        desktop::show_fatal(&format!(
            "The window could not be opened. MegaRiver needs a graphics driver with OpenGL 2.0 \
             or newer.\n\n{e}"
        ));
    }
    result
}
