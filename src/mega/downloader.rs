use crate::mega::crypto::{apply_file_ctr, MegaFileKey};
use crate::mega::{fetch_download_url, ResolvedMegaFile};
use crate::proxy::{build_download_client, build_http_client_with_timeout, SmartProxyPool};
use crate::transfer::{TransferControl, TransferStatus, TransferStore};
use futures_util::StreamExt;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::fs::{File, OpenOptions};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use tokio::sync::Mutex;
use uuid::Uuid;

/// MegaBasterd's chunk sizes: the first chunk is 2.5 MB and each one after grows by 2.5 MB
/// up to 20 MB. Small files still spread over several slots, and big files need few
/// requests.
const CHUNK_STEP: u64 = 128 * 1024 * 20;
const MAX_CHUNK: u64 = CHUNK_STEP * 8;
/// Data is decrypted and written in blocks of this size while it arrives, so memory use
/// stays flat however large the chunks are.
const WRITE_BLOCK: usize = 1024 * 1024;
/// Request attempts per chunk before the download fails.
const MAX_ATTEMPTS: usize = 30;

#[derive(Clone)]
pub struct DownloadParams {
    pub transfer_id: Uuid,
    pub file: ResolvedMegaFile,
    pub dest_path: PathBuf,
    pub slots: usize,
    pub speed_limit_kbps: u64,
    pub custom_proxy: Option<String>,
    pub control: TransferControl,
}

/// Inclusive byte ranges covering a file of `size` bytes.
pub fn chunk_ranges(size: u64) -> Vec<(u64, u64)> {
    let mut ranges = Vec::new();
    let mut offset = 0u64;
    let mut n = 1u64;
    while offset < size {
        let len = (CHUNK_STEP * n).min(MAX_CHUNK);
        let end = (offset + len - 1).min(size - 1);
        ranges.push((offset, end));
        offset = end + 1;
        n += 1;
    }
    ranges
}

pub async fn run_download(
    params: DownloadParams,
    store: Arc<RwLock<TransferStore>>,
    proxy_pool: Arc<RwLock<SmartProxyPool>>,
) {
    if params.control.cancelled.load(Ordering::Relaxed) {
        return;
    }
    set_status(
        &store,
        params.transfer_id,
        TransferStatus::Running,
        "Starting download",
    );

    if let Some(parent) = params.dest_path.parent() {
        if let Err(e) = tokio::fs::create_dir_all(parent).await {
            set_failed(
                &store,
                params.transfer_id,
                format!("Could not create directory: {e}"),
            );
            return;
        }
    }

    let base_url = match params.file.download_url.clone() {
        Some(u) => u,
        None => {
            let client = match build_http_client_with_timeout(params.custom_proxy.as_deref(), 20) {
                Ok(c) => c,
                Err(e) => {
                    set_failed(&store, params.transfer_id, e);
                    return;
                }
            };
            match fetch_download_url(
                &client,
                &params.file.handle,
                params.file.parent_folder_handle.as_deref(),
            )
            .await
            {
                Ok(u) => u,
                Err(e) => {
                    set_failed(&store, params.transfer_id, e);
                    return;
                }
            }
        }
    };

    let file_handle = match OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&params.dest_path)
        .await
    {
        Ok(f) => f,
        Err(e) => {
            set_failed(
                &store,
                params.transfer_id,
                format!("Could not create output file: {e}"),
            );
            return;
        }
    };

    if params.file.size == 0 {
        set_status(
            &store,
            params.transfer_id,
            TransferStatus::Completed,
            "Empty file written",
        );
        return;
    }
    if let Err(e) = file_handle.set_len(params.file.size).await {
        set_failed(
            &store,
            params.transfer_id,
            format!("Failed to pre-allocate file: {e}"),
        );
        let _ = tokio::fs::remove_file(&params.dest_path).await;
        return;
    }

    let mut ranges = chunk_ranges(params.file.size);
    // Reversed so pop() hands out chunks from the start of the file forward.
    ranges.reverse();
    let queue = Arc::new(Mutex::new(ranges));
    let shared_file = Arc::new(Mutex::new(file_handle));
    let worker_count = params.slots.clamp(1, 16);
    set_active_slots(&store, params.transfer_id, worker_count);

    let per_worker_limit_bps = if params.speed_limit_kbps > 0 {
        (params.speed_limit_kbps * 1024) / worker_count as u64
    } else {
        0
    };
    let first_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));

    let mut handles = Vec::with_capacity(worker_count);
    for worker_idx in 0..worker_count {
        let slot = Slot {
            idx: worker_idx,
            transfer_id: params.transfer_id,
            url: base_url.clone(),
            key: params.file.file_key.clone(),
            file: Arc::clone(&shared_file),
            control: params.control.clone(),
            store: Arc::clone(&store),
            proxy_pool: Arc::clone(&proxy_pool),
            custom_proxy: params.custom_proxy.clone(),
            limit_bps: per_worker_limit_bps,
        };
        let queue = Arc::clone(&queue);
        let first_error = Arc::clone(&first_error);
        handles.push(tokio::spawn(async move {
            if let Err(e) = slot.run(&queue).await {
                first_error.lock().await.get_or_insert(e);
                // Stop the other slots: the download has failed.
                queue.lock().await.clear();
            }
        }));
    }
    for h in handles {
        let _ = h.await;
    }
    set_active_slots(&store, params.transfer_id, 0);
    set_active_proxy(&store, params.transfer_id, None);

    if params.control.cancelled.load(Ordering::Relaxed) {
        // The file is pre-allocated to full size, so a partial one would look complete.
        drop(shared_file);
        let _ = tokio::fs::remove_file(&params.dest_path).await;
        set_status(
            &store,
            params.transfer_id,
            TransferStatus::Cancelled,
            "Cancelled by user, partial file deleted",
        );
        return;
    }

    if let Some(err) = first_error.lock().await.clone() {
        drop(shared_file);
        let _ = tokio::fs::remove_file(&params.dest_path).await;
        set_failed(&store, params.transfer_id, err);
        return;
    }

    if let Err(e) = shared_file.lock().await.flush().await {
        set_failed(
            &store,
            params.transfer_id,
            format!("Failed to flush output file: {e}"),
        );
        return;
    }

    params
        .control
        .bytes_done
        .store(params.file.size, Ordering::Relaxed);
    set_status(
        &store,
        params.transfer_id,
        TransferStatus::Completed,
        format!("Saved to {}", params.dest_path.display()),
    );
}

/// One download slot: takes chunks off the shared queue until it is empty.
struct Slot {
    idx: usize,
    transfer_id: Uuid,
    url: String,
    key: MegaFileKey,
    file: Arc<Mutex<File>>,
    control: TransferControl,
    store: Arc<RwLock<TransferStore>>,
    proxy_pool: Arc<RwLock<SmartProxyPool>>,
    custom_proxy: Option<String>,
    limit_bps: u64,
}

enum Fetch {
    /// Reached the end of the response; `pos` says how far the chunk got.
    Done,
    Cancelled,
    /// Connection failed partway. Bytes already written stay written.
    Broken(String),
}

impl Slot {
    async fn run(self, queue: &Mutex<Vec<(u64, u64)>>) -> Result<(), String> {
        // Same as MegaBasterd: connect directly unless Force SmartProxy is on.
        let (mut proxy, mut timeout_secs) = match self.proxy_pool.write() {
            Ok(mut pool) if pool.enabled && pool.force_smart_proxy => {
                let t = pool.timeout_seconds.max(2);
                (pool.next_available().or(self.custom_proxy.clone()), t)
            }
            _ => (self.custom_proxy.clone(), 20),
        };
        set_active_proxy(&self.store, self.transfer_id, proxy.clone());
        let mut client: Option<reqwest::Client> = None;

        loop {
            if !self.wait_while_paused().await {
                return Ok(());
            }
            let Some((start, end)) = queue.lock().await.pop() else {
                return Ok(());
            };

            let mut pos = start;
            let mut attempts = 0usize;
            while pos <= end {
                if self.control.cancelled.load(Ordering::Relaxed) {
                    return Ok(());
                }
                attempts += 1;
                if attempts > MAX_ATTEMPTS {
                    return Err(format!(
                        "Gave up on bytes {pos}-{end} after {MAX_ATTEMPTS} attempts"
                    ));
                }

                let c = match &client {
                    Some(c) => c.clone(),
                    None => match build_download_client(proxy.as_deref(), timeout_secs) {
                        Ok(c) => {
                            client = Some(c.clone());
                            c
                        }
                        Err(e) => {
                            self.rotate_after_failure(&mut proxy, &e);
                            continue;
                        }
                    },
                };

                let resp = c.get(format!("{}/{pos}-{end}", self.url)).send().await;
                match resp {
                    Ok(r) if r.status().as_u16() == 509 => {
                        if let Some(ref p) = proxy {
                            if let Ok(mut pool) = self.proxy_pool.write() {
                                pool.mark_509(p);
                            }
                        }
                        let next = self.proxy_pool.write().ok().and_then(|mut p| {
                            let t = p.timeout_seconds.max(2);
                            (p.enabled && p.auto_rotate_on_509)
                                .then(|| p.next_available())
                                .flatten()
                                .map(|np| (np, t))
                        });
                        let Some((np, t)) = next else {
                            return Err("MEGA HTTP 509 Bandwidth Limit Exceeded. Enable SmartProxy and load working proxies to bypass quota.".into());
                        };
                        push_log(
                            &self.store,
                            self.transfer_id,
                            format!(
                                "Slot {}: HTTP 509 quota hit, rotated to SmartProxy {np}",
                                self.idx
                            ),
                        );
                        set_active_proxy(&self.store, self.transfer_id, Some(np.clone()));
                        proxy = Some(np);
                        timeout_secs = t;
                        client = None;
                    }
                    Ok(r) if r.status().is_success() => {
                        match self.stream_into_file(r, &mut pos, end).await {
                            Fetch::Done => {
                                if let Some(ref p) = proxy {
                                    if let Ok(mut pool) = self.proxy_pool.write() {
                                        pool.mark_success(p);
                                    }
                                }
                                if pos <= end {
                                    // Response ended early: fetch the rest.
                                    continue;
                                }
                            }
                            Fetch::Cancelled => return Ok(()),
                            Fetch::Broken(e) if e.starts_with("Disk ") => return Err(e),
                            Fetch::Broken(e) => {
                                if self.rotate_after_failure(&mut proxy, &e) {
                                    client = None;
                                }
                                tokio::time::sleep(Duration::from_millis(200)).await;
                            }
                        }
                    }
                    Ok(r) => {
                        let status = r.status();
                        if attempts >= 4 {
                            return Err(format!(
                                "MEGA returned HTTP {status} for bytes {pos}-{end}"
                            ));
                        }
                        tokio::time::sleep(Duration::from_millis(500)).await;
                    }
                    Err(e) => {
                        let e = e.to_string();
                        if self.rotate_after_failure(&mut proxy, &e) {
                            client = None;
                        } else if attempts % 3 == 0 {
                            // Repeated direct failures: start over with a new connection.
                            client = None;
                        }
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                }
            }
        }
    }

    /// Returns false if the download was cancelled while paused.
    async fn wait_while_paused(&self) -> bool {
        while self.control.paused.load(Ordering::Relaxed) {
            if self.control.cancelled.load(Ordering::Relaxed) {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        !self.control.cancelled.load(Ordering::Relaxed)
    }

    /// Marks the current proxy as failed and switches to another one. Returns true if the
    /// proxy changed, which needs a new client.
    fn rotate_after_failure(&self, proxy: &mut Option<String>, err: &str) -> bool {
        let Some(p) = proxy.clone() else {
            return false;
        };
        if let Ok(mut pool) = self.proxy_pool.write() {
            pool.mark_failed(&p, err.to_string());
            *proxy = pool.next_available();
        }
        set_active_proxy(&self.store, self.transfer_id, proxy.clone());
        true
    }

    /// Decrypts and writes the response body from `*pos` on, a block at a time, advancing
    /// `*pos` past every byte written.
    async fn stream_into_file(&self, resp: reqwest::Response, pos: &mut u64, end: u64) -> Fetch {
        let mut stream = resp.bytes_stream();
        let mut buf: Vec<u8> = Vec::with_capacity(WRITE_BLOCK);
        let started = tokio::time::Instant::now();
        let mut received = 0u64;
        let wanted = end - *pos + 1;

        let result = loop {
            if self.control.cancelled.load(Ordering::Relaxed) {
                break Fetch::Cancelled;
            }
            let Some(part) = stream.next().await else {
                break Fetch::Done;
            };
            let bytes = match part {
                Ok(b) => b,
                Err(e) => break Fetch::Broken(format!("Stream error: {e}")),
            };
            let take = bytes.len().min((wanted - received) as usize);
            buf.extend_from_slice(&bytes[..take]);
            received += take as u64;
            self.control
                .bytes_done
                .fetch_add(take as u64, Ordering::Relaxed);

            if self.limit_bps > 0 {
                let expected = received as f64 / self.limit_bps as f64;
                let elapsed = started.elapsed().as_secs_f64();
                if expected > elapsed {
                    tokio::time::sleep(Duration::from_secs_f64(expected - elapsed)).await;
                }
            }
            if buf.len() >= WRITE_BLOCK {
                if let Err(e) = self.write_block(*pos, &mut buf).await {
                    break Fetch::Broken(e);
                }
                *pos += buf.len() as u64;
                buf.clear();
            }
            if received >= wanted {
                break Fetch::Done;
            }
        };

        if matches!(result, Fetch::Done) && !buf.is_empty() {
            if let Err(e) = self.write_block(*pos, &mut buf).await {
                self.unsend(buf.len());
                return Fetch::Broken(e);
            }
            *pos += buf.len() as u64;
        } else if !buf.is_empty() {
            // These bytes were counted but never written; they get downloaded again.
            self.unsend(buf.len());
        }
        result
    }

    fn unsend(&self, n: usize) {
        self.control
            .bytes_done
            .fetch_sub(n as u64, Ordering::Relaxed);
    }

    async fn write_block(&self, offset: u64, buf: &mut [u8]) -> Result<(), String> {
        apply_file_ctr(&self.key, offset, buf);
        let mut f = self.file.lock().await;
        f.seek(std::io::SeekFrom::Start(offset))
            .await
            .map_err(|e| format!("Disk seek failed: {e}"))?;
        f.write_all(buf)
            .await
            .map_err(|e| format!("Disk write failed: {e}"))
    }
}

fn set_status(
    store: &Arc<RwLock<TransferStore>>,
    id: Uuid,
    status: TransferStatus,
    log_msg: impl Into<String>,
) {
    if let Ok(mut s) = store.write() {
        if let Some(item) = s.items.iter_mut().find(|i| i.id == id) {
            item.status = status;
            item.push_log(log_msg);
        }
    }
}

fn set_failed(store: &Arc<RwLock<TransferStore>>, id: Uuid, err: String) {
    if let Ok(mut s) = store.write() {
        if let Some(item) = s.items.iter_mut().find(|i| i.id == id) {
            item.push_log(err.clone());
            item.status = TransferStatus::Failed(err);
        }
    }
}

fn set_active_slots(store: &Arc<RwLock<TransferStore>>, id: Uuid, slots: usize) {
    if let Ok(mut s) = store.write() {
        if let Some(item) = s.items.iter_mut().find(|i| i.id == id) {
            item.active_slots = slots;
        }
    }
}

fn set_active_proxy(store: &Arc<RwLock<TransferStore>>, id: Uuid, proxy: Option<String>) {
    if let Ok(mut s) = store.write() {
        if let Some(item) = s.items.iter_mut().find(|i| i.id == id) {
            item.active_proxy = proxy;
        }
    }
}

fn push_log(store: &Arc<RwLock<TransferStore>>, id: Uuid, msg: String) {
    if let Ok(mut s) = store.write() {
        if let Some(item) = s.items.iter_mut().find(|i| i.id == id) {
            item.push_log(msg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunks_grow_like_megabasterd_and_cover_the_file_exactly() {
        let mb = 1024 * 1024;
        let r = chunk_ranges(100 * mb);
        assert_eq!(r[0], (0, CHUNK_STEP - 1));
        assert_eq!(r[1].1 - r[1].0 + 1, 2 * CHUNK_STEP);
        assert!(r.iter().all(|(s, e)| e - s + 1 <= MAX_CHUNK));
        for w in r.windows(2) {
            assert_eq!(w[0].1 + 1, w[1].0, "gap or overlap between chunks");
        }
        assert_eq!(r.last().unwrap().1, 100 * mb - 1);
        assert_eq!(chunk_ranges(10), [(0, 9)]);
        assert!(chunk_ranges(0).is_empty());
    }
}
