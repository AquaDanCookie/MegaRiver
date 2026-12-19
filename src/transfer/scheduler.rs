//! Starts queued downloads in list order, like MegaBasterd: the topmost queued downloads
//! run first, up to the concurrent download limit. Reordering the list (Up, Down, Top,
//! Bottom) therefore changes what downloads next.

use crate::mega::downloader::{run_download, DownloadParams};
use crate::proxy::SmartProxyPool;
use crate::transfer::{TransferItem, TransferKind, TransferStatus, TransferStore};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::sync::Notify;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq)]
pub struct DownloadSettings {
    pub max_parallel: usize,
    pub slots: usize,
    pub speed_limit_kbps: u64,
    pub custom_proxy: Option<String>,
}

pub struct DownloadScheduler {
    settings: RwLock<DownloadSettings>,
    /// Downloads with a running task, paused ones included: a paused download keeps its
    /// place, so pausing everything does not start the rest of the queue.
    started: Mutex<HashSet<Uuid>>,
    wake: Notify,
}

impl DownloadScheduler {
    pub fn new(settings: DownloadSettings) -> Arc<Self> {
        Arc::new(Self {
            settings: RwLock::new(settings),
            started: Mutex::new(HashSet::new()),
            wake: Notify::new(),
        })
    }

    pub fn set_settings(&self, settings: DownloadSettings) {
        if let Ok(mut s) = self.settings.write() {
            *s = settings;
        }
        self.wake();
    }

    /// Checks the queue now instead of at the next half-second poll.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    pub async fn run(
        self: Arc<Self>,
        store: Arc<RwLock<TransferStore>>,
        proxy_pool: Arc<RwLock<SmartProxyPool>>,
    ) {
        loop {
            for params in self.take_next(&store) {
                let me = Arc::clone(&self);
                let store = Arc::clone(&store);
                let pool = Arc::clone(&proxy_pool);
                tokio::spawn(async move {
                    let id = params.transfer_id;
                    run_download(params, store, pool).await;
                    if let Ok(mut started) = me.started.lock() {
                        started.remove(&id);
                    }
                    me.wake();
                });
            }
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_millis(500)) => {}
            }
        }
    }

    /// Claims the next downloads to start and builds their parameters.
    fn take_next(&self, store: &RwLock<TransferStore>) -> Vec<DownloadParams> {
        let Ok(settings) = self.settings.read().map(|s| s.clone()) else {
            return Vec::new();
        };
        let Ok(mut store) = store.write() else {
            return Vec::new();
        };
        let Ok(mut started) = self.started.lock() else {
            return Vec::new();
        };
        let ids = pick_next(&store.items, &started, settings.max_parallel);
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            let Some(item) = store.items.iter_mut().find(|i| i.id == id) else {
                continue;
            };
            let Some(file) = item.file.clone() else {
                continue;
            };
            started.insert(id);
            item.configured_slots = settings.slots;
            out.push(DownloadParams {
                transfer_id: id,
                file,
                dest_path: item.target_path.clone(),
                slots: settings.slots,
                speed_limit_kbps: settings.speed_limit_kbps,
                custom_proxy: settings.custom_proxy.clone(),
                control: item.control.clone(),
            });
        }
        out
    }
}

/// Topmost queued downloads that can start now, given which ones are already running.
pub fn pick_next(
    items: &[TransferItem],
    started: &HashSet<Uuid>,
    max_parallel: usize,
) -> Vec<Uuid> {
    let free = max_parallel.max(1).saturating_sub(started.len());
    items
        .iter()
        .filter(|i| {
            i.kind == TransferKind::Download
                && i.status == TransferStatus::Queued
                && i.file.is_some()
                && !started.contains(&i.id)
        })
        .take(free)
        .map(|i| i.id)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mega::crypto::MegaFileKey;
    use crate::mega::ResolvedMegaFile;
    use std::path::PathBuf;

    fn download(name: &str, status: TransferStatus) -> TransferItem {
        let mut item = TransferItem::new(
            TransferKind::Download,
            name.into(),
            String::new(),
            PathBuf::from(name),
            1,
            1,
        );
        item.status = status;
        item.file = Some(ResolvedMegaFile {
            handle: "h".into(),
            parent_folder_handle: None,
            name: name.into(),
            size: 1,
            file_key: MegaFileKey {
                aes_key: [0; 16],
                nonce: [0; 8],
                meta_mac: [0; 8],
            },
            download_url: None,
            source_link: String::new(),
            folder_path: Vec::new(),
        });
        item
    }

    #[test]
    fn starts_the_topmost_queued_downloads_up_to_the_limit() {
        use TransferStatus::*;
        let items = vec![
            download("done", Completed),
            download("a", Queued),
            download("b", Queued),
            download("c", Queued),
        ];
        let name = |id: &Uuid| items.iter().find(|i| i.id == *id).unwrap().name.clone();
        let picked: Vec<String> = pick_next(&items, &HashSet::new(), 2)
            .iter()
            .map(name)
            .collect();
        assert_eq!(picked, ["a", "b"]);

        // One slot taken by a running download: only one more starts, and it skips the
        // download that is already started.
        let started: HashSet<Uuid> = [items[1].id].into();
        let picked: Vec<String> = pick_next(&items, &started, 2).iter().map(name).collect();
        assert_eq!(picked, ["b"]);
        assert!(pick_next(&items, &[items[1].id, items[2].id].into(), 2).is_empty());
    }

    #[test]
    fn waits_for_downloads_whose_link_is_still_being_resolved() {
        let mut waiting = download("waiting", TransferStatus::Queued);
        waiting.file = None;
        let items = vec![waiting, download("ready", TransferStatus::Queued)];
        let picked = pick_next(&items, &HashSet::new(), 4);
        assert_eq!(picked, [items[1].id]);
    }
}
