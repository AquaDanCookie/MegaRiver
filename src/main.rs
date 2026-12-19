mod app;
mod config;
mod mega;
mod proxy;
mod tools;
mod transfer;
mod ui;

use crate::app::MegaRiverApp;
use std::sync::Arc;

const APP_ID: &str = "megariver";

fn main() -> eframe::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("megariver=info")),
        )
        .init();

    let runtime = Arc::new(
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("Failed to initialize Tokio runtime"),
    );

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

    let native_options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };

    eframe::run_native(
        "MegaRiver",
        native_options,
        Box::new(move |_cc| Ok(Box::new(MegaRiverApp::new(Arc::clone(&runtime))))),
    )
}
