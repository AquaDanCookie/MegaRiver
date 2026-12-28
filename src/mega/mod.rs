pub mod account;
pub mod api;
pub mod containers;
pub mod crypto;
pub mod downloader;
#[cfg(test)]
pub mod fake;
pub mod links;
pub mod streamer;
pub mod uploader;

use crate::mega::api::{Api, ApiError};
use crate::mega::crypto::{
    decode_base64url, decrypt_attributes, decrypt_node_key, encode_base64url, parse_file_key,
    MegaFileKey,
};
use crate::mega::links::{parse_mega_link, MegaLink, Selected};
use serde_json::{json, Value};
use std::collections::HashMap;

/// What a MegaCrypter site handed out with a file. New download addresses need it, even
/// after the link itself has expired.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct McAccess {
    pub token: Option<String>,
    /// Derived from the link's password, which itself is not kept.
    pub key: Option<[u8; 32]>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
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
    /// Account whose session and quota fetch this file. `None` downloads anonymously.
    pub account: Option<String>,
    /// The file is in `account`'s own drive rather than behind a public link.
    pub private: bool,
    pub mc_access: McAccess,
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
pub(crate) fn pick_node_key<'a>(field: &'a str, root_handle: &str) -> &'a str {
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
    let safe = if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "_"
    } else {
        trimmed
    };
    #[cfg(windows)]
    return crate::platform::windows_name(safe);
    #[cfg(not(windows))]
    safe.to_string()
}

/// Resolves a MEGA file or folder link into downloadable file descriptors with decrypted names and keys.
pub async fn resolve_link(api: &Api, raw_link: &str) -> Result<Vec<ResolvedMegaFile>, String> {
    let parsed = parse_mega_link(raw_link)?;
    let (file, folder) = match &parsed {
        MegaLink::File { handle, key_b64 } => (Some((handle, key_b64)), None),
        MegaLink::FolderFile {
            handle,
            key_b64,
            folder,
        } => (Some((handle, key_b64)), Some(folder.clone())),
        MegaLink::Folder { .. } => (None, None),
    };
    if let Some((handle, key_b64)) = file {
        let file_key = parse_file_key(key_b64)?;
        let field = if folder.is_some() { "n" } else { "p" };
        let res = api
            .in_folder(folder.as_deref())
            .call(json!({ "a": "g", "g": 1, "ssl": 2, field: handle }))
            .await?;
        let size = res["s"]
            .as_u64()
            .ok_or("MEGA did not return the file size")?;
        let at = res["at"]
            .as_str()
            .ok_or("MEGA did not return the file name")?;
        let attrs = decrypt_attributes(at, &file_key.aes_key)?;
        return Ok(vec![ResolvedMegaFile {
            handle: handle.clone(),
            parent_folder_handle: folder,
            name: attrs.name,
            size,
            file_key,
            download_url: res["g"].as_str().map(ToString::to_string),
            source_link: raw_link.to_string(),
            ..Default::default()
        }]);
    }
    let MegaLink::Folder {
        handle,
        key_b64,
        selected,
    } = parsed
    else {
        unreachable!("file links return above");
    };
    let folder_key = <[u8; 16]>::try_from(decode_base64url(&key_b64)?)
        .map_err(|_| "The folder link's key is incomplete".to_string())?;
    let res = api
        .in_folder(Some(&handle))
        .call(json!({ "a": "f", "c": 1, "ca": 1, "r": 1 }))
        .await?;
    let nodes = res["f"]
        .as_array()
        .ok_or("MEGA did not return the folder's contents")?;
    folder_files(nodes, &handle, &folder_key, selected.as_ref(), raw_link)
}

/// Decrypts a public folder listing into files with their folder paths.
fn folder_files(
    nodes: &[Value],
    folder_handle: &str,
    folder_key: &[u8; 16],
    selected: Option<&Selected>,
    raw_link: &str,
) -> Result<Vec<ResolvedMegaFile>, String> {
    // The shared root is the node whose parent isn't in the response. A node shared
    // more than once has several keys ("id:key/id:key"); the one for this link is
    // the entry whose id is the root's handle.
    let handles: std::collections::HashSet<&str> =
        nodes.iter().filter_map(|n| n["h"].as_str()).collect();
    let root_handle = nodes
        .iter()
        .find(|n| n["p"].as_str().is_none_or(|p| !handles.contains(p)))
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
            .and_then(|k| decrypt_node_key(k, folder_key).ok())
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

    let inside = |parent: Option<&str>, target: &str| {
        let mut cur = parent;
        for _ in 0..256 {
            match cur {
                Some(h) if h == target => return true,
                Some(h) => cur = folders.get(h).and_then(|(up, _)| up.as_deref()),
                None => return false,
            }
        }
        false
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
        match selected {
            Some(Selected::File(h)) if *h != node_handle => continue,
            Some(Selected::Folder(h)) if !inside(node["p"].as_str(), h) => continue,
            _ => {}
        }
        let size = node["s"].as_u64().unwrap_or(0);
        let Some(enc_key_b64) = node_key(node, root_handle) else {
            continue;
        };

        let Ok(dec_key_bytes) = decrypt_node_key(enc_key_b64, folder_key) else {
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
        let folder_path = match selected {
            Some(Selected::File(_)) => Vec::new(),
            // A link to a subfolder starts at that subfolder.
            Some(Selected::Folder(h)) => {
                let skip = folders
                    .get(h)
                    .map_or(0, |(up, _)| folder_path_of(up.as_deref()).len());
                folder_path_of(node["p"].as_str()).split_off(skip)
            }
            None => folder_path_of(node["p"].as_str()),
        };
        files.push(ResolvedMegaFile {
            handle: node_handle,
            parent_folder_handle: Some(folder_handle.to_string()),
            name,
            size,
            file_key,
            download_url: None,
            source_link: raw_link.to_string(),
            folder_path,
            ..Default::default()
        });
    }

    if files.is_empty() {
        return Err("No downloadable files found in this MEGA folder".into());
    }
    Ok(files)
}

/// Fetches a fresh temporary download URL. `api` must carry the session when the file
/// belongs to an account.
pub async fn fetch_download_url(api: &Api, file: &ResolvedMegaFile) -> Result<String, ApiError> {
    let in_drive = file.private || file.parent_folder_handle.is_some();
    let field = if in_drive { "n" } else { "p" };
    let res = api
        .in_folder(file.parent_folder_handle.as_deref())
        .call(json!({ "a": "g", "g": 1, "ssl": 2, field: file.handle }))
        .await?;
    res["g"]
        .as_str()
        .map(|u| u.trim_end_matches('/').to_string())
        .ok_or_else(|| ApiError::Invalid("no download address".into()))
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
    fn a_subfolder_link_lists_only_that_branch() {
        use crate::mega::crypto::{encrypt_attributes, encrypt_key};
        let share = [5u8; 16];
        let dir = |h: &str, p: &str, name: &str| {
            let key = [h.as_bytes()[0]; 16];
            json!({ "h": h, "p": p, "t": 1,
                "k": format!("root:{}", encode_base64url(&encrypt_key(&key, &share))),
                "a": encrypt_attributes(name, &key).unwrap() })
        };
        let file = |h: &str, p: &str, name: &str| {
            let key = MegaFileKey::random();
            json!({ "h": h, "p": p, "t": 0, "s": 3,
                "k": format!("root:{}", encode_base64url(&encrypt_key(&key.to_raw(), &share))),
                "a": encrypt_attributes(name, &key.aes_key).unwrap() })
        };
        let nodes = [
            dir("root", "outside", "Show"),
            dir("s1", "root", "Season 1"),
            dir("x", "s1", "Extras"),
            file("a", "root", "readme.txt"),
            file("b", "s1", "e1.mkv"),
            file("c", "x", "bts.mkv"),
        ];
        let paths = |sel: Option<Selected>| -> Vec<String> {
            folder_files(&nodes, "Fold1234", &share, sel.as_ref(), "link")
                .unwrap()
                .iter()
                .map(|f| f.relative_path().display().to_string().replace('\\', "/"))
                .collect()
        };
        assert_eq!(
            paths(None),
            [
                "Show/readme.txt",
                "Show/Season 1/e1.mkv",
                "Show/Season 1/Extras/bts.mkv"
            ]
        );
        assert_eq!(
            paths(Some(Selected::Folder("s1".into()))),
            ["Season 1/e1.mkv", "Season 1/Extras/bts.mkv"]
        );
        assert_eq!(paths(Some(Selected::File("c".into()))), ["bts.mkv"]);
    }
}

#[cfg(test)]
mod live_tests {
    use super::api::Api;

    /// Resolves a real public folder link over the network. Run by hand:
    /// `MEGA_TEST_LINK=... cargo test --release -- --ignored resolves_live_folder --nocapture`
    #[tokio::test]
    #[ignore = "needs network and MEGA_TEST_LINK"]
    async fn resolves_live_folder() {
        let link = std::env::var("MEGA_TEST_LINK").unwrap();
        let api = Api::new(reqwest::Client::new());
        let files = super::resolve_link(&api, &link).await.unwrap();
        println!("{} files", files.len());
        let mut dirs = std::collections::BTreeMap::new();
        for f in &files {
            *dirs.entry(f.folder_path.join(" / ")).or_insert(0) += 1;
        }
        for (d, n) in &dirs {
            println!("{n:5}  {d}");
        }
    }

    /// Downloads the largest file under 40 MB from MEGA_TEST_LINK directly (no proxy).
    /// Success means MEGA's own file MAC matched. Run by hand:
    /// `MEGA_TEST_LINK=... MEGA_TEST_OUT=/tmp/x cargo test --release -- --ignored live_download --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs network, MEGA_TEST_LINK and MEGA_TEST_OUT"]
    async fn live_download() {
        use crate::mega::downloader::{run_download, DownloadJob};
        use crate::transfer::{End, TransferControl};

        let link = std::env::var("MEGA_TEST_LINK").unwrap();
        let out = std::path::PathBuf::from(std::env::var("MEGA_TEST_OUT").unwrap());
        let core = crate::services::Core::for_tests("https://g.api.mega.co.nz").await;
        let api = core.api(crate::config::ProxyScope::Downloads).unwrap();
        let file = super::resolve_link(&api, &link)
            .await
            .unwrap()
            .into_iter()
            .filter(|f| f.size < 40 * 1024 * 1024)
            .max_by_key(|f| f.size)
            .unwrap();
        let size = file.size;
        let started = std::time::Instant::now();
        let job = DownloadJob {
            id: uuid::Uuid::new_v4(),
            dest: out.join(file.relative_path()),
            file,
            temp_dir: None,
            smart_proxy: false,
            slots: 6,
            control: TransferControl::default(),
        };
        let end = run_download(core, job).await;
        let secs = started.elapsed().as_secs_f64();
        println!("{end:?}");
        assert!(matches!(end, End::Done(_)));
        println!(
            "{:.1} MB in {secs:.2}s = {:.2} MB/s",
            size as f64 / 1048576.0,
            size as f64 / 1048576.0 / secs
        );
    }

    /// Uploads to a real account and downloads the file back through its public link, then
    /// deletes it. Run by hand with an account you own:
    /// `MEGA_TEST_EMAIL=... MEGA_TEST_PASSWORD=... cargo test --release -- --ignored live_upload --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs network, MEGA_TEST_EMAIL and MEGA_TEST_PASSWORD"]
    async fn live_upload_round_trip() {
        use crate::mega::uploader::{run_upload, UploadJob};
        use crate::transfer::upload::{Source, UploadSpec};
        use crate::transfer::{scheduler::upload_item, End};

        let email = std::env::var("MEGA_TEST_EMAIL").unwrap().to_lowercase();
        let password = std::env::var("MEGA_TEST_PASSWORD").unwrap();
        let core = crate::services::Core::for_tests("https://g.api.mega.co.nz").await;
        core.accounts
            .import(&[(email.clone(), password)], false, true);
        let code = std::env::var("MEGA_TEST_CODE").ok();
        core.open_account(&email, code.as_deref()).await.unwrap();
        let spec = UploadSpec {
            account: email.clone(),
            base: None,
            remote_dir: String::new(),
            name: format!("megariver_test_{}.txt", uuid::Uuid::new_v4()),
            source: Source::Text {
                body: "MegaRiver live test. ".repeat(20_000),
            },
            public_link: true,
            previews: false,
            delete_source: false,
            batch: uuid::Uuid::new_v4(),
        };
        let item = upload_item(spec.clone());
        let (id, control) = (item.id, item.control.clone());
        core.store.write().unwrap().items.push(item);
        let end = run_upload(core.clone(), UploadJob { id, spec, control }).await;
        println!("{end:?}");
        assert!(matches!(end, End::Done(_)));
        let (link, remote) = {
            let store = core.store.read().unwrap();
            let i = store.get(id).unwrap();
            (i.public_link.clone().unwrap(), i.remote.clone().unwrap())
        };
        let api = core.api(crate::config::ProxyScope::Downloads).unwrap();
        let files = super::resolve_link(&api, &link).await.unwrap();
        assert_eq!(files[0].size, 420_000);
        let open = core.open_account(&email, None).await.unwrap();
        open.session.delete(&open.drive, &remote).await.unwrap();
        core.close_account(&email, true).await;
    }
}
