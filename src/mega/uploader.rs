use crate::mega::api_call;
use crate::mega::crypto::{apply_file_ctr, encrypt_attributes, MegaFileKey};
use crate::proxy::build_http_client;
use crate::transfer::{TransferControl, TransferStatus, TransferStore};
use rand::RngCore;
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use tokio::fs::File;
use tokio::io::AsyncReadExt;
use uuid::Uuid;

const UPLOAD_CHUNK_SIZE: usize = 1024 * 1024;

#[derive(Clone)]
pub struct UploadParams {
    pub transfer_id: Uuid,
    pub local_path: PathBuf,
    pub session_id: String,
    pub speed_limit_kbps: u64,
    pub control: TransferControl,
}

pub async fn run_upload(params: UploadParams, store: Arc<RwLock<TransferStore>>) {
    if params.session_id.trim().is_empty() {
        fail_upload(
            &store,
            params.transfer_id,
            "No MEGA session ID configured. Add a MEGA account session in Settings -> Accounts.",
        );
        return;
    }

    let meta = match tokio::fs::metadata(&params.local_path).await {
        Ok(m) => m,
        Err(e) => {
            fail_upload(
                &store,
                params.transfer_id,
                &format!("Cannot read file: {e}"),
            );
            return;
        }
    };
    let total_size = meta.len();

    let client = match build_http_client(None) {
        Ok(c) => c,
        Err(e) => {
            fail_upload(&store, params.transfer_id, &e);
            return;
        }
    };

    set_upload_status(
        &store,
        params.transfer_id,
        TransferStatus::Running,
        "Requesting MEGA upload target",
    );

    let upload_resp = match api_call(
        &client,
        json!({ "a": "u", "s": total_size }),
        Some(&format!("sid={}", params.session_id.trim())),
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            fail_upload(&store, params.transfer_id, &e);
            return;
        }
    };

    let Some(upload_url) = upload_resp["p"].as_str().map(ToString::to_string) else {
        fail_upload(
            &store,
            params.transfer_id,
            "MEGA did not return an upload URL",
        );
        return;
    };

    // Generate a fresh random AES-128 key + 64-bit nonce for client-side encryption.
    let mut aes_key = [0u8; 16];
    let mut nonce = [0u8; 8];
    rand::thread_rng().fill_bytes(&mut aes_key);
    rand::thread_rng().fill_bytes(&mut nonce);
    let file_key = MegaFileKey {
        aes_key,
        nonce,
        meta_mac: [0u8; 8],
    };

    let mut file = match File::open(&params.local_path).await {
        Ok(f) => f,
        Err(e) => {
            fail_upload(
                &store,
                params.transfer_id,
                &format!("Failed to open file: {e}"),
            );
            return;
        }
    };

    let mut offset = 0u64;
    let mut buf = vec![0u8; UPLOAD_CHUNK_SIZE];
    let mut completion_handle = String::new();

    loop {
        if params.control.cancelled.load(Ordering::Relaxed) {
            set_upload_status(
                &store,
                params.transfer_id,
                TransferStatus::Cancelled,
                "Upload cancelled",
            );
            return;
        }
        while params.control.paused.load(Ordering::Relaxed) {
            if params.control.cancelled.load(Ordering::Relaxed) {
                set_upload_status(
                    &store,
                    params.transfer_id,
                    TransferStatus::Cancelled,
                    "Upload cancelled",
                );
                return;
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }

        let n = match file.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                fail_upload(
                    &store,
                    params.transfer_id,
                    &format!("Disk read failed: {e}"),
                );
                return;
            }
        };

        let mut chunk = buf[..n].to_vec();
        apply_file_ctr(&file_key, offset, &mut chunk);

        let chunk_url = format!("{upload_url}/{offset}");
        let started = tokio::time::Instant::now();
        let resp = match client.post(&chunk_url).body(chunk).send().await {
            Ok(r) => r,
            Err(e) => {
                fail_upload(
                    &store,
                    params.transfer_id,
                    &format!("Upload chunk failed: {e}"),
                );
                return;
            }
        };

        if !resp.status().is_success() {
            fail_upload(
                &store,
                params.transfer_id,
                &format!("MEGA upload server returned HTTP {}", resp.status()),
            );
            return;
        }

        if let Ok(body) = resp.text().await {
            if !body.trim().is_empty() {
                completion_handle = body.trim().to_string();
            }
        }

        offset += n as u64;
        params.control.bytes_done.store(offset, Ordering::Relaxed);

        if params.speed_limit_kbps > 0 {
            let expected = n as f64 / (params.speed_limit_kbps * 1024) as f64;
            let elapsed = started.elapsed().as_secs_f64();
            if expected > elapsed {
                tokio::time::sleep(Duration::from_secs_f64(expected - elapsed)).await;
            }
        }
    }

    let file_name = params
        .local_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("upload.bin");
    let _enc_attrs = encrypt_attributes(file_name, &file_key.aes_key);

    set_upload_status(
        &store,
        params.transfer_id,
        TransferStatus::Completed,
        format!("Uploaded encrypted payload (handle: {completion_handle})"),
    );
}

fn set_upload_status(
    store: &Arc<RwLock<TransferStore>>,
    id: Uuid,
    status: TransferStatus,
    msg: impl Into<String>,
) {
    if let Ok(mut s) = store.write() {
        if let Some(item) = s.items.iter_mut().find(|i| i.id == id) {
            item.status = status;
            item.push_log(msg);
        }
    }
}

fn fail_upload(store: &Arc<RwLock<TransferStore>>, id: Uuid, err: &str) {
    if let Ok(mut s) = store.write() {
        if let Some(item) = s.items.iter_mut().find(|i| i.id == id) {
            item.push_log(err);
            item.status = TransferStatus::Failed(err.to_string());
        }
    }
}
