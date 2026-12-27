//! Tray icon, notifications and the single running instance.

use super::Core;
use crate::transfer::{format_speed, TransferKind, TransferStatus};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Requests from the tray or a second launch, picked up by the window.
#[derive(Default)]
pub struct DesktopRequests {
    pub show: AtomicBool,
    pub quit: AtomicBool,
}

fn notification<'a>(
    title: &'a str,
    body: &'a str,
) -> impl serde::Serialize + zbus::zvariant::DynamicType + 'a {
    let hints: std::collections::HashMap<&str, zbus::zvariant::Value> =
        [("desktop-entry", "megariver".into())].into();
    // A `Vec`, because an empty fixed-size array is sent as a single byte.
    let actions: Vec<&str> = Vec::new();
    let replaces = 0u32;
    let timeout = -1i32;
    (
        "MegaRiver",
        replaces,
        "megariver",
        title,
        body,
        actions,
        hints,
        timeout,
    )
}

/// Shows a desktop notification.
pub fn notify(core: Arc<Core>, title: &str, body: String) {
    if cfg!(test) {
        return;
    }
    let title = title.to_string();
    tokio::spawn(async move {
        let send = async {
            const NAME: &str = "org.freedesktop.Notifications";
            let path = "/org/freedesktop/Notifications";
            let bus = zbus::Connection::session().await?;
            let args = notification(&title, &body);
            bus.call_method(Some(NAME), path, Some(NAME), "Notify", &args)
                .await
        };
        if let Err(e) = send.await {
            core.add_log(
                super::log::Area::App,
                format!("The desktop did not accept a notification: {e}"),
            );
        }
    });
}

/// Opens an address in a private browser window, so a second account doesn't replace the
/// one signed in to the normal browser.
pub fn open_private(url: &str) -> Result<(), String> {
    const BROWSERS: [(&str, &str); 9] = [
        ("firefox", "--private-window"),
        ("librewolf", "--private-window"),
        ("brave", "--incognito"),
        ("brave-browser", "--incognito"),
        ("chromium", "--incognito"),
        ("google-chrome-stable", "--incognito"),
        ("google-chrome", "--incognito"),
        ("vivaldi", "--incognito"),
        ("microsoft-edge-stable", "--inprivate"),
    ];
    for (program, flag) in BROWSERS {
        if crate::ui::outside::launch(program, &[flag, url]) {
            return Ok(());
        }
    }
    Err("No browser with a private window was found".into())
}

struct Tray {
    requests: Arc<DesktopRequests>,
    core: Arc<Core>,
    summary: String,
    icon: ksni::Icon,
}

impl Tray {
    fn ask(&self, flag: &AtomicBool) {
        flag.store(true, Ordering::Relaxed);
        self.core.repaint();
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        "megariver".into()
    }

    fn title(&self) -> String {
        "MegaRiver".into()
    }

    fn icon_name(&self) -> String {
        "megariver".into()
    }

    // Used when the icon theme has no megariver icon, such as when run without installing.
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        vec![self.icon.clone()]
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip {
            title: "MegaRiver".into(),
            description: self.summary.clone(),
            ..Default::default()
        }
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        self.ask(&self.requests.show);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::StandardItem;
        vec![
            StandardItem {
                label: "Show MegaRiver".into(),
                activate: Box::new(|t: &mut Self| t.ask(&t.requests.show)),
                ..Default::default()
            }
            .into(),
            ksni::MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|t: &mut Self| t.ask(&t.requests.quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

fn tray_icon() -> ksni::Icon {
    let png = include_bytes!("../../assets/megariver-256.png");
    let mut icon = ksni::Icon {
        width: 0,
        height: 0,
        data: Vec::new(),
    };
    if let Ok(img) = eframe::icon_data::from_png_bytes(png) {
        icon.width = img.width as i32;
        icon.height = img.height as i32;
        // The tray protocol wants ARGB.
        icon.data = img
            .rgba
            .chunks_exact(4)
            .flat_map(|p| [p[3], p[0], p[1], p[2]])
            .collect();
    }
    icon
}

impl Core {
    fn tray_summary(&self) -> String {
        let store = self.store.read().unwrap();
        let running = |kind| {
            store
                .items
                .iter()
                .filter(|i| i.kind == kind && i.status == TransferStatus::Running)
                .count()
        };
        let mut lines = Vec::new();
        for (kind, name, speed) in [
            (
                TransferKind::Download,
                "downloading",
                store.total_download_bps,
            ),
            (TransferKind::Upload, "uploading", store.total_upload_bps),
        ] {
            let n = running(kind);
            if n > 0 {
                lines.push(format!("{n} {name}, {}", format_speed(speed)));
            }
        }
        let readers = self.streams.readers.load(Ordering::Relaxed);
        if self.streams.is_running() {
            lines.push(format!(
                "Streaming, {}",
                crate::transfer::count(readers, "active reader")
            ));
        }
        if lines.is_empty() {
            lines.push("Idle".into());
        }
        lines.join("\n")
    }

    /// Keeps the tray icon in step with the settings and the current speeds.
    pub async fn run_tray(
        self: Arc<Self>,
        requests: Arc<DesktopRequests>,
        visible: Arc<AtomicBool>,
    ) {
        use ksni::TrayMethods;
        let mut handle: Option<ksni::Handle<Tray>> = None;
        loop {
            let wanted = self.cfg().desktop.tray_icon;
            match (&handle, wanted) {
                (None, true) => {
                    let tray = Tray {
                        requests: Arc::clone(&requests),
                        core: Arc::clone(&self),
                        summary: self.tray_summary(),
                        icon: tray_icon(),
                    };
                    handle = tray.spawn().await.ok();
                }
                (Some(h), false) => {
                    h.shutdown().await;
                    handle = None;
                }
                (Some(h), true) => {
                    let summary = self.tray_summary();
                    if h.update(|t| t.summary = summary).await.is_none() {
                        handle = None;
                    }
                }
                (None, false) => {}
            }
            visible.store(handle.is_some(), Ordering::Relaxed);
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    }
}

fn socket_path() -> std::path::PathBuf {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(crate::config::AppConfig::data_dir);
    let mut h = DefaultHasher::new();
    crate::config::AppConfig::data_dir().hash(&mut h);
    dir.join(format!("megariver-{:x}.sock", h.finish()))
}

/// Claims this profile for the current process. If MegaRiver already runs, its window is
/// raised instead and `None` comes back.
pub fn claim_instance() -> Option<Option<UnixListener>> {
    let path = socket_path();
    if let Ok(mut other) = UnixStream::connect(&path) {
        let _ = other.set_read_timeout(Some(Duration::from_secs(2)));
        let mut reply = [0u8; 2];
        if other.write_all(b"show").is_ok() && other.read_exact(&mut reply).is_ok() {
            return None;
        }
    }
    let _ = std::fs::remove_file(&path);
    Some(UnixListener::bind(&path).ok())
}

pub fn listen_for_launches(
    listener: UnixListener,
    requests: Arc<DesktopRequests>,
    core: Arc<Core>,
) {
    std::thread::spawn(move || {
        for client in listener.incoming().flatten() {
            let mut client = client;
            let _ = client.set_read_timeout(Some(Duration::from_secs(1)));
            let mut word = [0u8; 4];
            if client.read_exact(&mut word).is_ok() && &word == b"show" {
                requests.show.store(true, Ordering::Relaxed);
                core.repaint();
                let _ = client.write_all(b"ok");
            }
        }
    });
}

pub fn release_instance() {
    let _ = std::fs::remove_file(socket_path());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_notification_has_the_arguments_desktops_expect() {
        use zbus::zvariant::DynamicType;
        let args = notification("Transfers finished", "2 finished");
        assert_eq!(args.signature().to_string_no_parens(), "susssasa{sv}i");
    }
}
