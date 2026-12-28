//! Tray icon, notifications and the single running instance.

#[cfg(unix)]
mod linux;
#[cfg(unix)]
use linux as system;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as system;

pub use system::{claim_instance, listen_for_launches, notify, release_instance};
#[cfg(windows)]
pub use windows::{handle_messages, show_fatal};

use super::Core;
use crate::transfer::{format_speed, TransferKind, TransferStatus};
use std::sync::atomic::{AtomicBool, Ordering};

/// Requests from the tray or a second launch, picked up by the window.
#[derive(Default)]
pub struct DesktopRequests {
    pub show: AtomicBool,
    pub quit: AtomicBool,
}

/// Tells instances with different profile folders apart.
fn profile_id() -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    crate::config::AppConfig::data_dir().hash(&mut h);
    h.finish()
}

/// Opens an address in a private browser window, so a second account doesn't replace the
/// one signed in to the normal browser.
pub fn open_private(url: &str) -> Result<(), String> {
    for (program, flag) in system::BROWSERS {
        if crate::ui::outside::launch(program, &[flag, url]) {
            return Ok(());
        }
    }
    Err("No browser with a private window was found".into())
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
}
