pub mod containers;
pub mod crypto;
pub mod downloader;
pub mod streamer;
pub mod uploader;

use crate::mega::crypto::{
    decode_base64url, decrypt_attributes, decrypt_node_key, encode_base64url, parse_file_key,
    MegaFileKey,
};
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

const MEGA_API_URL: &str = "https://g.api.mega.co.nz/cs";
static REQ_SEQ: AtomicU64 = AtomicU64::new(100_000);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MegaLink {
    File {
        handle: String,
        key_b64: String,
    },
    Folder {
        handle: String,
        key_b64: String,
        subfile_handle: Option<String>,
    },
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResolvedMegaFile {
    pub handle: String,
    pub parent_folder_handle: Option<String>,
    pub name: String,
    pub size: u64,
    pub file_key: MegaFileKey,
    pub download_url: Option<String>,
    pub source_link: String,
    /// Folders from the shared root folder down to the file's parent, e.g.
    /// `["Show", "Season 1"]`. Empty for plain file links.
    pub folder_path: Vec<String>,
}

impl ResolvedMegaFile {
    /// MegaCrypter files carry their own download URL and have no MEGA handle to refresh it.
    pub fn is_megacrypter(&self) -> bool {
        self.handle.starts_with("mc-")
    }

    /// Path to save the file at, relative to the chosen download folder. Every part is
    /// made safe first so a name on MEGA can't point outside that folder.
    pub fn relative_path(&self) -> std::path::PathBuf {
        self.folder_path
            .iter()
            .chain(std::iter::once(&self.name))
            .map(|part| safe_path_part(part))
            .collect()
    }
}

/// Picks the encrypted key for a public folder link out of a node's `k` field, which is
/// `id:key` or, for nodes shared several times, `id:key/id:key/...`.
fn pick_node_key<'a>(field: &'a str, root_handle: &str) -> &'a str {
    let entries = || field.split('/').filter_map(|e| e.split_once(':'));
    entries()
        .find(|(id, _)| *id == root_handle)
        .or_else(|| entries().next())
        .map(|(_, key)| key)
        .unwrap_or(field)
}

/// Makes one MEGA node name usable as a single path component.
pub fn safe_path_part(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if matches!(c, '/' | '\\' | '\0') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "_".into()
    } else {
        trimmed.to_string()
    }
}

/// Parses modern (`/file/`, `/folder/`) and legacy (`#!`, `#F!`) MEGA public URLs.
pub fn parse_mega_link(raw: &str) -> Result<MegaLink, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Empty link".into());
    }

    // Check `/folder/` before `/file/` because folder links can contain `/file/<subhandle>`.
    if let Some(idx) = trimmed.find("/folder/") {
        let rest = &trimmed[idx + 8..];
        let (handle, after_hash) = rest
            .split_once('#')
            .ok_or_else(|| "Missing folder key after '#' in MEGA folder link".to_string())?;
        let (key_b64, subfile_handle) = if let Some((k, sub)) = after_hash.split_once("/file/") {
            (k.trim().to_string(), Some(sub.trim().to_string()))
        } else {
            (after_hash.trim().to_string(), None)
        };
        return Ok(MegaLink::Folder {
            handle: handle.trim().to_string(),
            key_b64,
            subfile_handle,
        });
    }

    // Modern format: https://mega.nz/file/<handle>#<key>
    if let Some(idx) = trimmed.find("/file/") {
        let rest = &trimmed[idx + 6..];
        let (handle, key) = rest
            .split_once('#')
            .ok_or_else(|| "Missing decryption key after '#' in MEGA file link".to_string())?;
        return Ok(MegaLink::File {
            handle: handle.trim().to_string(),
            key_b64: key.trim().to_string(),
        });
    }

    // Legacy file format: https://mega.nz/#!<handle>!<key>
    if let Some(idx) = trimmed.find("#!") {
        let rest = &trimmed[idx + 2..];
        let (handle, key) = rest
            .split_once('!')
            .ok_or_else(|| "Invalid legacy MEGA file link format".to_string())?;
        return Ok(MegaLink::File {
            handle: handle.trim().to_string(),
            key_b64: key.trim().to_string(),
        });
    }

    // Legacy folder format: https://mega.nz/#F!<handle>!<key>
    if let Some(idx) = trimmed.find("#F!") {
        let rest = &trimmed[idx + 3..];
        let (handle, key) = rest
            .split_once('!')
            .ok_or_else(|| "Invalid legacy MEGA folder link format".to_string())?;
        return Ok(MegaLink::Folder {
            handle: handle.trim().to_string(),
            key_b64: key.trim().to_string(),
            subfile_handle: None,
        });
    }

    Err(format!("Unrecognized MEGA link format: {trimmed}"))
}

pub fn extract_mega_links(multiline_input: &str) -> Vec<String> {
    multiline_input
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(ToString::to_string)
        .collect()
}

pub fn mega_error_message(code: i64) -> String {
    match code {
        -1 => "Internal MEGA error (-1)".into(),
        -2 => "Invalid API arguments (-2)".into(),
        -3 => "Temporary MEGA congestion, retry shortly (-3)".into(),
        -4 => "MEGA rate limit exceeded (-4)".into(),
        -9 => "File or folder not found on MEGA (-9)".into(),
        -11 => "Access denied (-11)".into(),
        -14 => "Invalid decryption key (-14)".into(),
        -16 => "Account blocked (-16)".into(),
        -17 => "Bandwidth quota exceeded (-17)".into(),
        -18 => "Resource temporarily unavailable (-18)".into(),
        other => format!("MEGA API returned error code {other}"),
    }
}

pub async fn api_call(
    client: &Client,
    payload: Value,
    extra_query: Option<&str>,
) -> Result<Value, String> {
    let seq = REQ_SEQ.fetch_add(1, Ordering::Relaxed);
    let url = match extra_query {
        Some(q) if !q.is_empty() => format!("{MEGA_API_URL}?id={seq}&{q}"),
        _ => format!("{MEGA_API_URL}?id={seq}"),
    };

    let resp = client
        .post(&url)
        .json(&json!([payload]))
        .send()
        .await
        .map_err(|e| format!("Network request to MEGA API failed: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("MEGA API HTTP status {}", resp.status()));
    }

    let body: Value = resp
        .json()
        .await
        .map_err(|e| format!("Failed to decode MEGA API JSON: {e}"))?;

    if let Some(code) = body.as_i64() {
        return Err(mega_error_message(code));
    }

    let first = body
        .as_array()
        .and_then(|arr| arr.first())
        .ok_or_else(|| "Empty response from MEGA API".to_string())?;

    if let Some(code) = first.as_i64() {
        return Err(mega_error_message(code));
    }

    Ok(first.clone())
}

/// Resolves a MEGA file or folder link into downloadable file descriptors with decrypted names and keys.
pub async fn resolve_link(
    client: &Client,
    raw_link: &str,
) -> Result<Vec<ResolvedMegaFile>, String> {
    let parsed = parse_mega_link(raw_link)?;
    match parsed {
        MegaLink::File { handle, key_b64 } => {
            let file_key = parse_file_key(&key_b64)?;
            let res = api_call(
                client,
                json!({
                    "a": "g",
                    "g": 1,
                    "p": handle
                }),
                None,
            )
            .await?;

            let size = res["s"]
                .as_u64()
                .ok_or_else(|| "MEGA response missing file size".to_string())?;
            let at = res["at"]
                .as_str()
                .ok_or_else(|| "MEGA response missing file attributes".to_string())?;
            let attrs = decrypt_attributes(at, &file_key.aes_key)?;
            let download_url = res["g"].as_str().map(ToString::to_string);

            Ok(vec![ResolvedMegaFile {
                handle,
                parent_folder_handle: None,
                name: attrs.name,
                size,
                file_key,
                download_url,
                source_link: raw_link.to_string(),
                folder_path: Vec::new(),
            }])
        }
        MegaLink::Folder {
            handle,
            key_b64,
            subfile_handle,
        } => {
            let folder_key_vec = decode_base64url(&key_b64)?;
            if folder_key_vec.len() != 16 {
                return Err(format!(
                    "Expected 16-byte MEGA folder key, got {} bytes",
                    folder_key_vec.len()
                ));
            }
            let mut folder_key = [0u8; 16];
            folder_key.copy_from_slice(&folder_key_vec);

            let res = api_call(
                client,
                json!({
                    "a": "f",
                    "c": 1,
                    "ca": 1,
                    "r": 1
                }),
                Some(&format!("n={handle}")),
            )
            .await?;

            let nodes = res["f"]
                .as_array()
                .ok_or_else(|| "MEGA folder response missing file list".to_string())?;

            // The shared root is the node whose parent isn't in the response. A node shared
            // more than once has several keys ("id:key/id:key"); the one for this link is
            // the entry whose id is the root's handle.
            let handles: std::collections::HashSet<&str> =
                nodes.iter().filter_map(|n| n["h"].as_str()).collect();
            let root_handle = nodes
                .iter()
                .find(|n| n["p"].as_str().map_or(true, |p| !handles.contains(p)))
                .and_then(|n| n["h"].as_str())
                .unwrap_or_default();
            fn node_key<'a>(node: &'a Value, root_handle: &str) -> Option<&'a str> {
                node["k"].as_str().map(|k| pick_node_key(k, root_handle))
            }

            // Folder nodes first: handle -> (parent handle, decrypted name), so each
            // file can get its folder path.
            let mut folders: HashMap<String, (Option<String>, String)> = HashMap::new();
            for node in nodes.iter().filter(|n| n["t"].as_i64() == Some(1)) {
                let Some(h) = node["h"].as_str() else {
                    continue;
                };
                let name = node_key(node, root_handle)
                    .and_then(|k| decrypt_node_key(k, &folder_key).ok())
                    .and_then(|key| <[u8; 16]>::try_from(&key[..16]).ok())
                    .and_then(|key| {
                        node["a"]
                            .as_str()
                            .and_then(|at| decrypt_attributes(at, &key).ok())
                    })
                    .map(|a| a.name)
                    .unwrap_or_else(|| h.to_string());
                folders.insert(
                    h.to_string(),
                    (node["p"].as_str().map(ToString::to_string), name),
                );
            }
            let folder_path_of = |parent: Option<&str>| {
                let mut path = Vec::new();
                let mut cur = parent;
                while let Some((up, name)) = cur.and_then(|h| folders.get(h)) {
                    // Guards against a malformed response whose parents form a loop.
                    if path.len() >= 256 {
                        break;
                    }
                    path.push(name.clone());
                    cur = up.as_deref();
                }
                path.reverse();
                path
            };

            let mut files = Vec::new();
            for node in nodes {
                // Node type 0 = file, 1 = directory
                if node["t"].as_i64() != Some(0) {
                    continue;
                }
                let node_handle = match node["h"].as_str() {
                    Some(h) => h.to_string(),
                    None => continue,
                };
                if let Some(ref target) = subfile_handle {
                    if &node_handle != target {
                        continue;
                    }
                }
                let size = node["s"].as_u64().unwrap_or(0);
                let Some(enc_key_b64) = node_key(node, root_handle) else {
                    continue;
                };

                let Ok(dec_key_bytes) = decrypt_node_key(enc_key_b64, &folder_key) else {
                    continue;
                };
                let Ok(file_key) = parse_file_key(&encode_base64url(&dec_key_bytes)) else {
                    continue;
                };
                let name = node["a"]
                    .as_str()
                    .and_then(|at| decrypt_attributes(at, &file_key.aes_key).ok())
                    .map(|a| a.name)
                    .unwrap_or_else(|| format!("{node_handle}.bin"));

                // A link to one file inside a folder saves just that file, like a file link.
                let folder_path = if subfile_handle.is_some() {
                    Vec::new()
                } else {
                    folder_path_of(node["p"].as_str())
                };
                files.push(ResolvedMegaFile {
                    handle: node_handle,
                    parent_folder_handle: Some(handle.clone()),
                    name,
                    size,
                    file_key,
                    download_url: None,
                    source_link: raw_link.to_string(),
                    folder_path,
                });
            }

            if files.is_empty() {
                return Err("No downloadable files found in this MEGA folder".into());
            }
            Ok(files)
        }
    }
}

/// Fetches a fresh temporary download URL for a MEGA file (standalone or inside a public folder).
pub async fn fetch_download_url(
    client: &Client,
    handle: &str,
    parent_folder_handle: Option<&str>,
) -> Result<String, String> {
    let (payload, query) = match parent_folder_handle {
        Some(folder) => (
            json!({ "a": "g", "g": 1, "n": handle }),
            Some(format!("n={folder}")),
        ),
        None => (json!({ "a": "g", "g": 1, "p": handle }), None),
    };

    let res = api_call(client, payload, query.as_deref()).await?;
    res["g"]
        .as_str()
        .map(ToString::to_string)
        .ok_or_else(|| "MEGA API did not return a download URL".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_key_for_this_share_when_a_node_has_several() {
        // Real shape from a public folder: the node is also shared elsewhere.
        let k =
            "XupCgART:wOsz_KBhRdOthwKa-PXTRi30NYC7TtOa1n65MXB42fg/f7gm2aSZ:7iWFddYkI_pPVqPkEUJSLA";
        assert_eq!(pick_node_key(k, "f7gm2aSZ"), "7iWFddYkI_pPVqPkEUJSLA");
        assert_eq!(pick_node_key("abc:KEY", "f7gm2aSZ"), "KEY");
    }

    #[test]
    fn parses_modern_and_legacy_mega_links() {
        let f = parse_mega_link("https://mega.nz/file/AbCd1234#XyZ98765").unwrap();
        assert_eq!(
            f,
            MegaLink::File {
                handle: "AbCd1234".into(),
                key_b64: "XyZ98765".into(),
            }
        );

        let legacy_f = parse_mega_link("https://mega.nz/#!AbCd1234!XyZ98765").unwrap();
        assert_eq!(legacy_f, f);

        let folder = parse_mega_link("https://mega.nz/folder/Fld123#FldKey99/file/Sub456").unwrap();
        assert_eq!(
            folder,
            MegaLink::Folder {
                handle: "Fld123".into(),
                key_b64: "FldKey99".into(),
                subfile_handle: Some("Sub456".into()),
            }
        );

        assert!(parse_mega_link("https://example.com/not-mega").is_err());
    }
}

#[cfg(test)]
mod live_tests {
    /// Resolves a real public folder link over the network. Run by hand:
    /// `MEGA_TEST_LINK=... cargo test --release -- --ignored resolves_live_folder --nocapture`
    #[test]
    #[ignore = "needs network and MEGA_TEST_LINK"]
    fn resolves_live_folder() {
        let link = std::env::var("MEGA_TEST_LINK").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let client = reqwest::Client::new();
        let files = rt.block_on(super::resolve_link(&client, &link)).unwrap();
        println!("{} files", files.len());
        let mut dirs = std::collections::BTreeMap::new();
        for f in &files {
            *dirs.entry(f.folder_path.join(" / ")).or_insert(0) += 1;
        }
        for (d, n) in &dirs {
            println!("{n:5}  {d}");
        }
    }

    /// Downloads the largest file under 40 MB from MEGA_TEST_LINK directly (no proxy)
    /// through the real downloader and reports its speed. Run by hand:
    /// `MEGA_TEST_LINK=... MEGA_TEST_OUT=/tmp/x cargo test --release -- --ignored live_download --nocapture`
    #[test]
    #[ignore = "needs network, MEGA_TEST_LINK and MEGA_TEST_OUT"]
    fn live_download() {
        use crate::mega::downloader::{run_download, DownloadParams};
        use crate::proxy::SmartProxyPool;
        use crate::transfer::{TransferItem, TransferKind, TransferStatus, TransferStore};
        use std::sync::{Arc, RwLock};

        let link = std::env::var("MEGA_TEST_LINK").unwrap();
        let out = std::path::PathBuf::from(std::env::var("MEGA_TEST_OUT").unwrap());
        let slots: usize = std::env::var("MEGA_TEST_SLOTS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(6);
        let rt = tokio::runtime::Runtime::new().unwrap();
        let files = rt
            .block_on(super::resolve_link(&reqwest::Client::new(), &link))
            .unwrap();
        let file = files
            .into_iter()
            .filter(|f| f.size < 40 * 1024 * 1024)
            .max_by_key(|f| f.size)
            .unwrap();
        let dest = out.join(super::safe_path_part(&file.name));
        let item = TransferItem::new(
            TransferKind::Download,
            file.name.clone(),
            link.clone(),
            dest.clone(),
            file.size,
            slots,
        );
        let (id, control) = (item.id, item.control.clone());
        let mut store = TransferStore::default();
        store.items.push(item);
        let store = Arc::new(RwLock::new(store));
        let pool = Arc::new(RwLock::new(
            SmartProxyPool::from_config(&Default::default()),
        ));
        let size = file.size;
        let started = std::time::Instant::now();
        rt.block_on(run_download(
            DownloadParams {
                transfer_id: id,
                file,
                dest_path: dest.clone(),
                slots,
                speed_limit_kbps: 0,
                custom_proxy: None,
                control,
            },
            Arc::clone(&store),
            pool,
        ));
        let secs = started.elapsed().as_secs_f64();
        let s = store.read().unwrap();
        let item = &s.items[0];
        println!("status {:?}", item.status);
        for l in &item.logs {
            println!("  {l}");
        }
        assert_eq!(item.status, TransferStatus::Completed);
        let data = std::fs::read(&dest).unwrap();
        assert_eq!(data.len() as u64, size);
        println!(
            "{:.1} MB in {secs:.2}s = {:.2} MB/s with {slots} slots, starts with {:02X?}",
            size as f64 / 1048576.0,
            size as f64 / 1048576.0 / secs,
            &data[..4]
        );
        // MP3 files start with an ID3 tag or an MPEG frame sync.
        assert!(data.starts_with(b"ID3") || (data[0] == 0xFF && data[1] & 0xE0 == 0xE0));
    }
}
