use crate::mega::crypto::apply_file_ctr;
use crate::mega::{fetch_download_url, ResolvedMegaFile};
use crate::proxy::build_http_client;
use crate::transfer::{TransferControl, TransferStatus, TransferStore};
use futures_util::StreamExt;
use std::sync::atomic::Ordering;
use std::sync::{Arc, RwLock};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use uuid::Uuid;

/// Starts a local HTTP server that decrypts a MEGA file on the fly with HTTP Range support for VLC/mpv.
pub async fn run_stream_server(
    transfer_id: Uuid,
    file: ResolvedMegaFile,
    port: u16,
    control: TransferControl,
    store: Arc<RwLock<TransferStore>>,
) {
    let bind_addr = format!("127.0.0.1:{port}");
    let listener = match TcpListener::bind(&bind_addr).await {
        Ok(l) => l,
        Err(_) => match TcpListener::bind("127.0.0.1:0").await {
            Ok(l) => l,
            Err(e) => {
                set_stream_error(
                    &store,
                    transfer_id,
                    format!("Could not bind local stream server: {e}"),
                );
                return;
            }
        },
    };

    let actual_port = listener.local_addr().map(|a| a.port()).unwrap_or(port);
    let safe_name = url::form_urlencoded::byte_serialize(file.name.as_bytes()).collect::<String>();
    let stream_url = format!("http://127.0.0.1:{actual_port}/{safe_name}");

    if let Ok(mut s) = store.write() {
        if let Some(item) = s.items.iter_mut().find(|i| i.id == transfer_id) {
            item.stream_url = Some(stream_url.clone());
            item.status = TransferStatus::Running;
            item.push_log(format!("Local stream ready at {stream_url}"));
        }
    }

    loop {
        if control.cancelled.load(Ordering::Relaxed) {
            break;
        }
        let accept =
            tokio::time::timeout(std::time::Duration::from_millis(400), listener.accept()).await;
        let Ok(Ok((socket, _))) = accept else {
            continue;
        };

        let file_clone = file.clone();
        let control_clone = control.clone();
        tokio::spawn(async move {
            let _ = handle_stream_client(socket, file_clone, control_clone).await;
        });
    }

    if let Ok(mut s) = store.write() {
        if let Some(item) = s.items.iter_mut().find(|i| i.id == transfer_id) {
            item.status = TransferStatus::Cancelled;
            item.push_log("Stream server stopped");
        }
    }
}

async fn handle_stream_client(
    mut socket: TcpStream,
    file: ResolvedMegaFile,
    control: TransferControl,
) -> Result<(), String> {
    let mut reader = BufReader::new(&mut socket);
    let mut request_line = String::new();
    reader
        .read_line(&mut request_line)
        .await
        .map_err(|e| e.to_string())?;

    let mut range_start = 0u64;
    let mut range_end = file.size.saturating_sub(1);
    let mut has_range = false;

    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(val) = lower.strip_prefix("range: bytes=") {
            has_range = true;
            let trimmed = val.trim();
            if let Some((s, e)) = trimmed.split_once('-') {
                if let Ok(parsed_s) = s.parse::<u64>() {
                    range_start = parsed_s.min(file.size.saturating_sub(1));
                }
                if !e.is_empty() {
                    if let Ok(parsed_e) = e.parse::<u64>() {
                        range_end = parsed_e.min(file.size.saturating_sub(1));
                    }
                }
            }
        }
    }

    let content_len = if file.size == 0 {
        0
    } else {
        range_end.saturating_sub(range_start) + 1
    };

    let client = build_http_client(None)?;
    let dl_url = match file.download_url {
        Some(u) => u,
        None => {
            fetch_download_url(&client, &file.handle, file.parent_folder_handle.as_deref()).await?
        }
    };

    let header = if has_range {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nContent-Range: bytes {range_start}-{range_end}/{}\r\nContent-Length: {content_len}\r\nConnection: close\r\n\r\n",
            file.size
        )
    } else {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nContent-Length: {content_len}\r\nConnection: close\r\n\r\n"
        )
    };

    socket
        .write_all(header.as_bytes())
        .await
        .map_err(|e| e.to_string())?;

    if request_line.starts_with("HEAD") || content_len == 0 {
        return Ok(());
    }

    let chunk_url = format!("{dl_url}/{range_start}-{range_end}");
    let resp = client
        .get(&chunk_url)
        .send()
        .await
        .map_err(|e| e.to_string())?;

    let mut stream = resp.bytes_stream();
    let mut current_offset = range_start;

    while let Some(part) = stream.next().await {
        if control.cancelled.load(Ordering::Relaxed) {
            break;
        }
        let mut data = part.map_err(|e| e.to_string())?.to_vec();
        apply_file_ctr(&file.file_key, current_offset, &mut data);
        current_offset += data.len() as u64;
        control
            .bytes_done
            .fetch_add(data.len() as u64, Ordering::Relaxed);
        if socket.write_all(&data).await.is_err() {
            break;
        }
    }

    Ok(())
}

fn set_stream_error(store: &Arc<RwLock<TransferStore>>, id: Uuid, err: String) {
    if let Ok(mut s) = store.write() {
        if let Some(item) = s.items.iter_mut().find(|i| i.id == id) {
            item.push_log(err.clone());
            item.status = TransferStatus::Failed(err);
        }
    }
}
