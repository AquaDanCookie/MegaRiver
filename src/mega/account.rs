//! Signed-in MEGA accounts: login, the decrypted drive tree and changes to it.

use crate::mega::api::{Api, ApiError, ERR_MFA, ERR_NOT_FOUND};
use crate::mega::crypto::*;
use crate::mega::links::{parse_mega_link, MegaLink};
use crate::mega::ResolvedMegaFile;
use aes_gcm::aead::Aead;
use aes_gcm::KeyInit;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::RwLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoginError {
    /// The account has two-factor authentication and no (or a wrong) code was given.
    CodeRequired,
    BadCredentials,
    Api(ApiError),
    Other(String),
}

impl std::fmt::Display for LoginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CodeRequired => f.write_str("Enter the current two-factor code"),
            Self::BadCredentials => f.write_str("Wrong email or password"),
            Self::Api(e) => e.fmt(f),
            Self::Other(e) => f.write_str(e),
        }
    }
}

impl From<ApiError> for LoginError {
    fn from(e: ApiError) -> Self {
        match e.code() {
            Some(ERR_MFA) => Self::CodeRequired,
            Some(ERR_NOT_FOUND) => Self::BadCredentials,
            _ => Self::Api(e),
        }
    }
}

impl From<String> for LoginError {
    fn from(e: String) -> Self {
        Self::Other(e)
    }
}

/// What is stored to continue a session after a restart.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedSession {
    pub sid: String,
    pub master_key: String,
    pub user: String,
}

#[derive(Clone)]
pub struct Session {
    pub api: Api,
    pub email: String,
    pub user: String,
    pub master_key: [u8; 16],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum NodeKind {
    File,
    Folder,
    Root,
    Vault,
    Trash,
}

#[derive(Debug, Clone)]
pub struct Node {
    pub handle: String,
    pub parent: String,
    pub kind: NodeKind,
    pub name: String,
    pub size: u64,
    pub modified: i64,
    /// Decrypted node key: 32 bytes for files, 16 for folders, empty if unreadable.
    pub key: Vec<u8>,
    pub attrs: Map<String, Value>,
    /// Handle of the public link, when the node has one.
    pub public: Option<String>,
}

impl Node {
    pub fn is_dir(&self) -> bool {
        self.kind != NodeKind::File
    }

    fn attr_key(&self) -> Option<[u8; 16]> {
        match self.key.len() {
            16 => self.key[..].try_into().ok(),
            32 => parse_file_key(&encode_base64url(&self.key))
                .ok()
                .map(|k| k.aes_key),
            _ => None,
        }
    }
}

/// A drive tree used by several operations and the UI at once. Locks are only held between
/// requests, never while waiting for MEGA.
pub type SharedDrive = RwLock<Drive>;

#[derive(Debug, Clone, Default)]
pub struct Drive {
    pub nodes: HashMap<String, Node>,
    pub children: HashMap<String, Vec<String>>,
    pub root: String,
    pub trash: String,
    pub share_keys: HashMap<String, [u8; 16]>,
    /// Folders with a public link or a share, whether or not their key is known here.
    pub shared: Vec<String>,
    /// The account keeps its share keys in MEGA's newer key store.
    pub managed_keys: bool,
}

impl Drive {
    pub fn insert(&mut self, node: Node) {
        self.children
            .entry(node.parent.clone())
            .or_default()
            .push(node.handle.clone());
        self.nodes.insert(node.handle.clone(), node);
    }

    pub fn remove(&mut self, handle: &str) {
        let gone: Vec<String> = self
            .subtree(handle)
            .iter()
            .map(|n| n.handle.clone())
            .collect();
        if let Some(node) = self.nodes.get(handle) {
            if let Some(siblings) = self.children.get_mut(&node.parent) {
                siblings.retain(|h| h != handle);
            }
        }
        for h in gone {
            self.nodes.remove(&h);
            self.children.remove(&h);
            self.share_keys.remove(&h);
        }
    }

    fn reparent(&mut self, handle: &str, target: &str) {
        let Some(node) = self.nodes.get_mut(handle) else {
            return;
        };
        let old = std::mem::replace(&mut node.parent, target.to_string());
        if let Some(siblings) = self.children.get_mut(&old) {
            siblings.retain(|h| h != handle);
        }
        self.children
            .entry(target.to_string())
            .or_default()
            .push(handle.to_string());
    }

    pub fn children_of(&self, handle: &str) -> impl Iterator<Item = &Node> {
        self.children
            .get(handle)
            .into_iter()
            .flatten()
            .filter_map(|h| self.nodes.get(h))
    }

    pub fn child_named(&self, parent: &str, name: &str) -> Option<&Node> {
        self.children_of(parent).find(|n| n.name == name)
    }

    /// The node and everything below it, parents first.
    pub fn subtree(&self, handle: &str) -> Vec<&Node> {
        let mut out = Vec::new();
        let mut stack: Vec<&Node> = self.nodes.get(handle).into_iter().collect();
        while let Some(node) = stack.pop() {
            out.push(node);
            if node.is_dir() {
                stack.extend(self.children_of(&node.handle));
            }
        }
        out
    }

    pub fn total_size(&self, handle: &str) -> u64 {
        self.subtree(handle).iter().map(|n| n.size).sum()
    }

    pub fn path_of(&self, handle: &str) -> String {
        let mut parts = Vec::new();
        let mut cur = self.nodes.get(handle);
        while let Some(node) = cur.filter(|_| parts.len() < 256) {
            if matches!(node.kind, NodeKind::File | NodeKind::Folder) {
                parts.push(node.name.as_str());
            }
            cur = self.nodes.get(&node.parent);
        }
        parts.reverse();
        format!("/{}", parts.join("/"))
    }

    pub fn is_inside(&self, handle: &str, ancestor: &str) -> bool {
        let mut cur = handle;
        for _ in 0..256 {
            if cur == ancestor {
                return true;
            }
            match self.nodes.get(cur) {
                Some(n) => cur = &n.parent,
                None => return false,
            }
        }
        false
    }

    /// Share keys that apply to something placed in `parent`, nearest first.
    fn shares_above(&self, parent: &str) -> Vec<(String, [u8; 16])> {
        let mut out = Vec::new();
        let mut cur = parent.to_string();
        for _ in 0..256 {
            if let Some(key) = self.share_keys.get(&cur) {
                out.push((cur.clone(), *key));
            }
            match self.nodes.get(&cur) {
                Some(n) => cur = n.parent.clone(),
                None => break,
            }
        }
        out
    }

    /// `cr` element: node keys re-encrypted for every share the nodes end up in, so the
    /// share's other readers can open them.
    fn share_link_keys(&self, parent: &str, items: &[(String, Vec<u8>)]) -> Option<Value> {
        let shares = self.shares_above(parent);
        if shares.is_empty() {
            return None;
        }
        let mut keys = Vec::new();
        for (s, (_, share_key)) in shares.iter().enumerate() {
            for (i, (_, key)) in items.iter().enumerate() {
                keys.push(json!(s));
                keys.push(json!(i));
                keys.push(json!(encode_base64url(&encrypt_key(key, share_key))));
            }
        }
        let shares: Vec<&String> = shares.iter().map(|(h, _)| h).collect();
        let items: Vec<&String> = items.iter().map(|(h, _)| h).collect();
        Some(json!([shares, items, keys]))
    }

    pub fn public_url(&self, handle: &str) -> Option<String> {
        let node = self.nodes.get(handle)?;
        let public = node.public.as_ref()?;
        if node.is_dir() {
            let key = encode_base64url(self.share_keys.get(handle)?);
            Some(format!("https://mega.nz/folder/{public}#{key}"))
        } else {
            let key = encode_base64url(&node.key);
            Some(format!("https://mega.nz/file/{public}#{key}"))
        }
    }

    /// Files under `handle` as download entries, and the folders among them that are empty.
    pub fn download_entries(
        &self,
        handle: &str,
        email: &str,
    ) -> (Vec<ResolvedMegaFile>, Vec<Vec<String>>) {
        let mut files = Vec::new();
        let mut empty = Vec::new();
        let mut stack = vec![(handle.to_string(), Vec::new())];
        while let Some((h, path)) = stack.pop() {
            let Some(node) = self.nodes.get(&h) else {
                continue;
            };
            if node.is_dir() {
                let mut inner = path.clone();
                if node.kind == NodeKind::Folder {
                    inner.push(node.name.clone());
                }
                let before = stack.len();
                stack.extend(
                    self.children_of(&h)
                        .map(|c| (c.handle.clone(), inner.clone())),
                );
                if stack.len() == before && !inner.is_empty() {
                    empty.push(inner);
                }
            } else if let Ok(file_key) = parse_file_key(&encode_base64url(&node.key)) {
                files.push(ResolvedMegaFile {
                    handle: h,
                    name: node.name.clone(),
                    size: node.size,
                    file_key,
                    folder_path: path,
                    account: Some(email.to_string()),
                    private: true,
                    source_link: String::new(),
                    ..Default::default()
                });
            }
        }
        files.sort_by(|a, b| (&a.folder_path, &a.name).cmp(&(&b.folder_path, &b.name)));
        (files, empty)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Space {
    pub used: u64,
    pub total: u64,
}

impl Space {
    pub fn free(&self) -> u64 {
        self.total.saturating_sub(self.used)
    }
}

/// A finished upload waiting to become a node.
pub struct NewFile<'a> {
    pub name: &'a str,
    pub token: &'a str,
    pub key: &'a MegaFileKey,
    pub fingerprint: Option<String>,
}

pub async fn login(
    api: &Api,
    email: &str,
    password: &str,
    code: Option<&str>,
) -> Result<Session, LoginError> {
    let email = email.trim().to_lowercase();
    let pre = api.call(json!({ "a": "us0", "user": email })).await?;
    let (pass, version, salt) = (
        password.to_string(),
        pre["v"].as_i64().unwrap_or(1),
        pre["s"].as_str().unwrap_or("").to_string(),
    );
    let (mail, salt) = (email.clone(), decode_base64url(&salt)?);
    let (key, hash) = tokio::task::spawn_blocking(move || match version {
        2 => login_keys_v2(&pass, &salt),
        _ => login_keys_v1(&mail, &pass),
    })
    .await
    .map_err(|e| e.to_string())?;

    let mut request = json!({ "a": "us", "user": email, "uh": hash });
    if let Some(code) = code.map(str::trim).filter(|c| !c.is_empty()) {
        request["mfa"] = code.into();
    }
    let reply = api.call(request).await?;
    let wrapped = decode_base64url(reply["k"].as_str().unwrap_or(""))?;
    let master_key: [u8; 16] = decrypt_key(&wrapped, &key)
        .try_into()
        .map_err(|_| "MEGA returned no account key".to_string())?;
    let sid = match (reply["csid"].as_str(), reply["privk"].as_str()) {
        (Some(csid), Some(privk)) => decrypt_session_id(csid, privk, &master_key)?,
        _ => return Err(LoginError::Other("MEGA returned no session".into())),
    };
    let api = api.clone().with_sid(Some(sid));
    let user = api.call(json!({ "a": "ug" })).await?;
    Ok(Session {
        api,
        email,
        user: user["u"].as_str().unwrap_or("").to_string(),
        master_key,
    })
}

impl Session {
    /// Continues a saved session, confirming with MEGA that it still belongs to `email`.
    pub async fn resume(api: &Api, email: &str, saved: &SavedSession) -> Result<Self, LoginError> {
        let master_key: [u8; 16] = decode_base64url(&saved.master_key)?
            .try_into()
            .map_err(|_| "The saved session has no account key".to_string())?;
        let api = api.clone().with_sid(Some(saved.sid.clone()));
        let user = api.call(json!({ "a": "ug" })).await?;
        let handle = user["u"].as_str().unwrap_or("").to_string();
        let mail = user["email"].as_str().unwrap_or("");
        let same_user = saved.user.is_empty() || saved.user == handle;
        let same_mail = mail.is_empty() || mail.eq_ignore_ascii_case(email);
        if handle.is_empty() || !same_user || !same_mail {
            return Err(LoginError::Other(
                "The saved session belongs to a different account".into(),
            ));
        }
        Ok(Self {
            api,
            email: email.to_lowercase(),
            user: handle,
            master_key,
        })
    }

    pub fn save(&self) -> SavedSession {
        SavedSession {
            sid: self.api.sid.clone().unwrap_or_default(),
            master_key: encode_base64url(&self.master_key),
            user: self.user.clone(),
        }
    }

    pub async fn logout(&self) {
        let _ = self.api.call(json!({ "a": "sml" })).await;
    }

    /// The recovery key shown on MEGA's site: the account's master key.
    pub fn recovery_key(&self) -> String {
        encode_base64url(&self.master_key)
    }

    pub async fn space(&self) -> Result<Space, ApiError> {
        let r = self.api.call(json!({ "a": "uq", "strg": 1 })).await?;
        Ok(Space {
            used: r["cstrg"].as_u64().unwrap_or(0),
            total: r["mstrg"].as_u64().unwrap_or(0),
        })
    }

    /// Downloads and decrypts the whole drive tree. `known` holds share keys saved earlier.
    pub async fn drive(&self, known: &HashMap<String, [u8; 16]>) -> Result<Drive, ApiError> {
        let r = self
            .api
            .call(json!({ "a": "f", "c": 1, "r": 1, "ca": 1 }))
            .await?;
        let mut drive = parse_drive(&r, &self.user, &self.master_key);
        if let Some(keys) = self.managed_share_keys().await {
            drive.managed_keys = true;
            drive.share_keys.extend(keys);
        }
        for (h, k) in known {
            drive.share_keys.entry(h.clone()).or_insert(*k);
        }
        Ok(drive)
    }

    /// Reads share keys from the account's `^!keys` store. It is only ever read: a wrong
    /// write would lock the user out of their shares.
    async fn managed_share_keys(&self) -> Option<HashMap<String, [u8; 16]>> {
        let r = self
            .api
            .call(json!({ "a": "uga", "u": self.user, "ua": "^!keys", "v": 1 }))
            .await
            .ok()?;
        let data = decode_base64url(r["av"].as_str()?).ok()?;
        parse_key_store(&data, &self.master_key)
    }

    pub async fn mkdir(
        &self,
        drive: &SharedDrive,
        parent: &str,
        name: &str,
    ) -> Result<String, ApiError> {
        let key: [u8; 16] = rand::random();
        let mut request = json!({ "a": "p", "t": parent, "n": [{
            "h": "xxxxxxxx",
            "t": 1,
            "a": encrypt_attributes(name, &key).map_err(ApiError::Invalid)?,
            "k": encode_base64url(&encrypt_key(&key, &self.master_key)),
        }]});
        let items = [("xxxxxxxx".to_string(), key.to_vec())];
        if let Some(cr) = drive.read().unwrap().share_link_keys(parent, &items) {
            request["cr"] = cr;
        }
        let handle = first_handle(&self.api.call(request).await?)?;
        drive.write().unwrap().insert(Node {
            handle: handle.clone(),
            parent: parent.to_string(),
            kind: NodeKind::Folder,
            name: name.to_string(),
            size: 0,
            modified: 0,
            key: key.to_vec(),
            attrs: Map::new(),
            public: None,
        });
        Ok(handle)
    }

    /// Walks `path` below `base`, creating what is missing. A leading slash starts at the
    /// drive root.
    pub async fn ensure_path(
        &self,
        drive: &SharedDrive,
        base: &str,
        path: &str,
    ) -> Result<String, ApiError> {
        let mut cur = if path.starts_with('/') {
            drive.read().unwrap().root.clone()
        } else {
            base.to_string()
        };
        for part in path.split('/').filter(|p| !p.is_empty() && *p != ".") {
            let existing = drive
                .read()
                .unwrap()
                .children_of(&cur)
                .find(|n| n.is_dir() && n.name == part)
                .map(|n| n.handle.clone());
            cur = match existing {
                Some(h) => h,
                None => self.mkdir(drive, &cur, part).await?,
            };
        }
        Ok(cur)
    }

    /// Turns uploaded data into a file in `parent`. Returns the new node's handle.
    pub async fn publish(
        &self,
        drive: &SharedDrive,
        parent: &str,
        file: NewFile<'_>,
        size: u64,
    ) -> Result<String, ApiError> {
        let raw = file.key.to_raw();
        let mut attrs = Map::new();
        if let Some(c) = file.fingerprint {
            attrs.insert("c".into(), c.into());
        }
        let at = encrypt_attribute_map(file.name, &attrs, &file.key.aes_key)
            .map_err(ApiError::Invalid)?;
        let mut request = json!({ "a": "p", "t": parent, "n": [{
            "h": file.token,
            "t": 0,
            "a": at,
            "k": encode_base64url(&encrypt_key(&raw, &self.master_key)),
        }]});
        let items = [(file.token.to_string(), raw.to_vec())];
        if let Some(cr) = drive.read().unwrap().share_link_keys(parent, &items) {
            request["cr"] = cr;
        }
        let handle = first_handle(&self.api.call(request).await?)?;
        drive.write().unwrap().insert(Node {
            handle: handle.clone(),
            parent: parent.to_string(),
            kind: NodeKind::File,
            name: file.name.to_string(),
            size,
            modified: 0,
            key: raw.to_vec(),
            attrs,
            public: None,
        });
        Ok(handle)
    }

    /// Uploads and attaches a thumbnail (0) and preview (1) to a published file.
    pub async fn attach_images(
        &self,
        handle: &str,
        key: &MegaFileKey,
        images: &[(u8, Vec<u8>)],
    ) -> Result<(), String> {
        let mut parts = Vec::new();
        for (kind, jpeg) in images {
            let body = encrypt_file_attribute(jpeg, &key.aes_key);
            let r = self
                .api
                .call(json!({ "a": "ufa", "s": body.len(), "h": handle, "ssl": 2 }))
                .await?;
            let url = r["p"].as_str().ok_or("MEGA gave no preview address")?;
            let reply = self
                .api
                .http
                .post(format!("{url}/{kind}"))
                .timeout(std::time::Duration::from_secs(60))
                .body(body)
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .map_err(|e| e.without_url().to_string())?
                .bytes()
                .await
                .map_err(|e| e.without_url().to_string())?;
            if reply.len() != 8 {
                return Err("MEGA rejected the preview".into());
            }
            parts.push(format!("{kind}*{}", encode_base64url(&reply)));
        }
        if !parts.is_empty() {
            self.api
                .call(json!({ "a": "pfa", "n": handle, "fa": parts.join("/") }))
                .await?;
        }
        Ok(())
    }

    pub async fn rename(
        &self,
        drive: &SharedDrive,
        handle: &str,
        name: &str,
    ) -> Result<(), ApiError> {
        let node = drive.read().unwrap().nodes.get(handle).cloned();
        let node = node.ok_or(ApiError::Code(ERR_NOT_FOUND))?;
        let key = node
            .attr_key()
            .ok_or_else(|| ApiError::Invalid("this item's key is not readable".into()))?;
        let at = encrypt_attribute_map(name, &node.attrs, &key).map_err(ApiError::Invalid)?;
        self.api
            .call(json!({ "a": "a", "n": node.handle, "at": at }))
            .await?;
        if let Some(n) = drive.write().unwrap().nodes.get_mut(handle) {
            n.name = name.to_string();
        }
        Ok(())
    }

    pub async fn move_node(
        &self,
        drive: &SharedDrive,
        handle: &str,
        target: &str,
    ) -> Result<(), ApiError> {
        let mut request = json!({ "a": "m", "n": handle, "t": target });
        {
            let tree = drive.read().unwrap();
            let items: Vec<(String, Vec<u8>)> = tree
                .subtree(handle)
                .iter()
                .filter(|n| !n.key.is_empty())
                .map(|n| (n.handle.clone(), n.key.clone()))
                .collect();
            if let Some(cr) = tree.share_link_keys(target, &items) {
                request["cr"] = cr;
            }
        }
        self.api.call(request).await?;
        drive.write().unwrap().reparent(handle, target);
        Ok(())
    }

    /// Deletes permanently, including everything inside a folder.
    pub async fn delete(&self, drive: &SharedDrive, handle: &str) -> Result<(), ApiError> {
        self.api.call(json!({ "a": "d", "n": handle })).await?;
        drive.write().unwrap().remove(handle);
        Ok(())
    }

    /// Creates (or reads) the public link of a file or folder.
    pub async fn create_link(&self, drive: &SharedDrive, handle: &str) -> Result<String, String> {
        let share = {
            let tree = drive.read().unwrap();
            if let Some(url) = tree.public_url(handle) {
                return Ok(url);
            }
            let node = tree
                .nodes
                .get(handle)
                .ok_or("This item is no longer in the drive")?;
            if node.is_dir() && !tree.share_keys.contains_key(handle) {
                if tree.shared.iter().any(|h| h == handle) {
                    return Err(
                        "This folder is already shared and its key is only known to \
                                MEGA's own apps. Copy the link there."
                            .into(),
                    );
                }
                Some(self.new_share(&tree, handle))
            } else {
                None
            }
        };
        if let Some((share_key, request)) = share {
            self.api.call(request).await?;
            let mut tree = drive.write().unwrap();
            tree.share_keys.insert(handle.to_string(), share_key);
            tree.shared.push(handle.to_string());
        }
        let r = self.api.call(json!({ "a": "l", "n": handle })).await?;
        let public = r.as_str().ok_or("MEGA returned no link")?.to_string();
        let mut tree = drive.write().unwrap();
        if let Some(n) = tree.nodes.get_mut(handle) {
            n.public = Some(public);
        }
        tree.public_url(handle)
            .ok_or_else(|| "The link was created but its key is not available".into())
    }

    /// Request that shares a folder publicly: every key inside it, encrypted to a new key.
    fn new_share(&self, tree: &Drive, handle: &str) -> ([u8; 16], Value) {
        let share_key: [u8; 16] = rand::random();
        // Accounts with a key store ignore these two fields, so they stay zeroed there.
        let (ok, ha) = if tree.managed_keys {
            (vec![0u8; 16], vec![0u8; 16])
        } else {
            let twice = [handle.as_bytes(), handle.as_bytes()].concat();
            (
                encrypt_key(&share_key, &self.master_key),
                encrypt_key(&twice, &self.master_key),
            )
        };
        let mut nodes = tree.subtree(handle);
        nodes.retain(|n| !n.key.is_empty());
        let mut keys = Vec::new();
        for (i, n) in nodes.iter().enumerate() {
            keys.push(json!(0));
            keys.push(json!(i));
            keys.push(json!(encode_base64url(&encrypt_key(&n.key, &share_key))));
        }
        let handles: Vec<&str> = nodes.iter().map(|n| n.handle.as_str()).collect();
        let request = json!({
            "a": "s2", "n": handle,
            "s": [{ "u": "EXP", "r": 0 }],
            "ok": encode_base64url(&ok),
            "ha": encode_base64url(&ha),
            "cr": [[handle], handles, keys],
        });
        (share_key, request)
    }

    pub async fn revoke_link(&self, drive: &SharedDrive, handle: &str) -> Result<(), ApiError> {
        let is_dir = drive
            .read()
            .unwrap()
            .nodes
            .get(handle)
            .is_some_and(Node::is_dir);
        self.api
            .call(json!({ "a": "l", "n": handle, "d": 1 }))
            .await?;
        if is_dir {
            self.api
                .call(json!({ "a": "s2", "n": handle, "s": [{ "u": "EXP" }] }))
                .await?;
        }
        let mut tree = drive.write().unwrap();
        if is_dir {
            tree.share_keys.remove(handle);
            tree.shared.retain(|h| h != handle);
        }
        if let Some(n) = tree.nodes.get_mut(handle) {
            n.public = None;
        }
        Ok(())
    }

    /// Copies the contents of a public link into `parent` on MEGA's side, without
    /// downloading anything. Returns the handle of the copied file or folder.
    pub async fn import(
        &self,
        drive: &SharedDrive,
        preview: &ImportPreview,
        parent: &str,
    ) -> Result<String, String> {
        let nodes: Vec<Value> = preview
            .nodes
            .iter()
            .enumerate()
            .map(|(i, n)| {
                let key = n.attr_key().ok_or("The link contains an unreadable item")?;
                let id = if preview.single_file { "ph" } else { "h" };
                let mut entry = json!({
                    id: n.handle,
                    "t": if n.is_dir() { 1 } else { 0 },
                    "a": encrypt_attribute_map(&n.name, &n.attrs, &key)?,
                    "k": encode_base64url(&encrypt_key(&n.key, &self.master_key)),
                });
                if i > 0 {
                    entry["p"] = n.parent.as_str().into();
                }
                Ok(entry)
            })
            .collect::<Result<_, String>>()?;
        let mut request = json!({ "a": "p", "t": parent, "n": nodes });
        let items: Vec<(String, Vec<u8>)> = preview
            .nodes
            .iter()
            .map(|n| (n.handle.clone(), n.key.clone()))
            .collect();
        if let Some(cr) = drive.read().unwrap().share_link_keys(parent, &items) {
            request["cr"] = cr;
        }
        let reply = self.api.call(request).await?;
        let handle = first_handle(&reply)?;
        // The reply lists the copies in request order, each pointing at its new parent.
        let mut tree = drive.write().unwrap();
        let created = reply["f"].as_array().map(Vec::as_slice).unwrap_or(&[]);
        for (raw, source) in created.iter().zip(&preview.nodes) {
            if let (Some(h), Some(p)) = (raw["h"].as_str(), raw["p"].as_str()) {
                tree.insert(Node {
                    handle: h.to_string(),
                    parent: p.to_string(),
                    public: None,
                    ..source.clone()
                });
            }
        }
        Ok(handle)
    }

    /// Copies a node to another folder of the same account.
    pub async fn copy_node(
        &self,
        drive: &SharedDrive,
        handle: &str,
        parent: &str,
    ) -> Result<String, String> {
        let nodes: Vec<Node> = {
            let tree = drive.read().unwrap();
            tree.subtree(handle).into_iter().cloned().collect()
        };
        if nodes.is_empty() {
            return Err("This item is no longer in the drive".into());
        }
        self.import(drive, &ImportPreview::of(nodes, false), parent)
            .await
    }
}

/// Contents of a public link, checked before it is imported.
#[derive(Debug, Clone)]
pub struct ImportPreview {
    pub size: u64,
    single_file: bool,
    /// The linked item first, then everything inside it.
    pub nodes: Vec<Node>,
}

impl ImportPreview {
    fn of(nodes: Vec<Node>, single_file: bool) -> Self {
        Self {
            size: nodes.iter().map(|n| n.size).sum(),
            single_file,
            nodes,
        }
    }

    pub fn name(&self) -> &str {
        self.nodes.first().map_or("", |n| n.name.as_str())
    }
}

pub async fn preview_import(api: &Api, link: &str) -> Result<ImportPreview, String> {
    match parse_mega_link(link)? {
        MegaLink::File { handle, key_b64 } => {
            let key = parse_file_key(&key_b64)?;
            let r = api.call(json!({ "a": "g", "p": handle })).await?;
            let attrs = decrypt_attributes(r["at"].as_str().unwrap_or(""), &key.aes_key)?;
            let size = r["s"].as_u64().unwrap_or(0);
            Ok(ImportPreview::of(
                vec![Node {
                    handle,
                    parent: String::new(),
                    kind: NodeKind::File,
                    name: attrs.name,
                    size,
                    modified: 0,
                    key: key.to_raw().to_vec(),
                    attrs: attrs.extra,
                    public: None,
                }],
                true,
            ))
        }
        MegaLink::Folder {
            handle,
            key_b64,
            selected: None,
        } => {
            let share: [u8; 16] = decode_base64url(&key_b64)?
                .try_into()
                .map_err(|_| "The folder link's key is incomplete".to_string())?;
            let r = api
                .in_folder(Some(&handle))
                .call(json!({ "a": "f", "c": 1, "r": 1, "ca": 1 }))
                .await?;
            let list = r["f"].as_array().ok_or("MEGA returned no folder")?;
            let root = list
                .iter()
                .find(|n| {
                    let p = n["p"].as_str().unwrap_or("");
                    !list.iter().any(|m| m["h"].as_str() == Some(p))
                })
                .and_then(|n| n["h"].as_str())
                .ok_or("MEGA returned an empty folder")?
                .to_string();
            let mut drive = Drive::default();
            for raw in list {
                if let Some(node) = parse_node(raw, |field| {
                    let key = super::pick_node_key(field, &root);
                    decrypt_node_key(key, &share).ok()
                }) {
                    drive.insert(node);
                }
            }
            let nodes: Vec<Node> = drive.subtree(&root).into_iter().cloned().collect();
            if nodes.iter().any(|n| n.key.is_empty()) || nodes.is_empty() {
                return Err("The folder has items that cannot be decrypted".into());
            }
            Ok(ImportPreview::of(nodes, false))
        }
        _ => Err("Only links to a whole file or folder can be imported".into()),
    }
}

fn first_handle(reply: &Value) -> Result<String, ApiError> {
    // Version 2+ replies list errors per node in "e"; older ones return the node in "f".
    if let Some(code) = reply["e"][0].as_i64().filter(|c| *c < 0) {
        return Err(ApiError::Code(code));
    }
    reply["f"][0]["h"]
        .as_str()
        .map(ToString::to_string)
        .ok_or_else(|| ApiError::Invalid("no item was created".into()))
}

fn parse_node(raw: &Value, unwrap_key: impl Fn(&str) -> Option<Vec<u8>>) -> Option<Node> {
    let kind = match raw["t"].as_i64()? {
        0 => NodeKind::File,
        1 => NodeKind::Folder,
        2 => NodeKind::Root,
        3 => NodeKind::Vault,
        4 => NodeKind::Trash,
        _ => return None,
    };
    let mut node = Node {
        handle: raw["h"].as_str()?.to_string(),
        parent: raw["p"].as_str().unwrap_or("").to_string(),
        kind,
        name: match kind {
            NodeKind::Root => "Cloud Drive".into(),
            NodeKind::Vault => "Vault".into(),
            NodeKind::Trash => "Rubbish Bin".into(),
            _ => String::new(),
        },
        size: raw["s"].as_u64().unwrap_or(0),
        modified: raw["ts"].as_i64().unwrap_or(0),
        key: Vec::new(),
        attrs: Map::new(),
        public: None,
    };
    if matches!(kind, NodeKind::File | NodeKind::Folder) {
        let wanted = if kind == NodeKind::File { 32 } else { 16 };
        node.key = raw["k"]
            .as_str()
            .and_then(unwrap_key)
            .filter(|k| k.len() == wanted)
            .unwrap_or_default();
        let attrs = node
            .attr_key()
            .and_then(|k| decrypt_attributes(raw["a"].as_str()?, &k).ok());
        match attrs {
            Some(a) => {
                node.name = a.name;
                node.attrs = a.extra;
            }
            None => node.name = format!("Unreadable item {}", node.handle),
        }
    }
    Some(node)
}

fn parse_drive(reply: &Value, user: &str, master: &[u8; 16]) -> Drive {
    let mut drive = Drive::default();
    let list = |name: &str| reply[name].as_array().cloned().unwrap_or_default();
    for entry in list("ok") {
        let (Some(h), Some(k)) = (entry["h"].as_str(), entry["k"].as_str()) else {
            continue;
        };
        let key = decrypt_node_key(k, master).ok();
        let blank = decode_base64url(k).is_ok_and(|raw| raw.iter().all(|b| *b == 0));
        if let (Some(key), false) = (key.and_then(|k| k.try_into().ok()), blank) {
            drive.share_keys.insert(h.to_string(), key);
        }
    }
    for entry in list("s") {
        if let Some(h) = entry["h"].as_str() {
            drive.shared.push(h.to_string());
        }
    }
    for raw in list("f") {
        let node = parse_node(&raw, |field| {
            // "user:key" for own nodes, plus "share:key" entries for shared folders.
            field.split('/').find_map(|entry| {
                let (id, key) = entry.split_once(':')?;
                let with = if id == user {
                    master
                } else {
                    drive.share_keys.get(id)?
                };
                decrypt_node_key(key, with).ok()
            })
        });
        let Some(node) = node else { continue };
        match node.kind {
            NodeKind::Root => drive.root = node.handle.clone(),
            NodeKind::Trash => drive.trash = node.handle.clone(),
            _ => {}
        }
        drive.insert(node);
    }
    for entry in list("ph") {
        if let (Some(h), Some(p)) = (entry["h"].as_str(), entry["ph"].as_str()) {
            if let Some(n) = drive.nodes.get_mut(h) {
                n.public = Some(p.to_string());
            }
        }
    }
    drive
}

/// Share keys out of the encrypted `^!keys` container: a header, a 12-byte IV, then
/// AES-GCM over tag/length/value records.
fn parse_key_store(data: &[u8], master: &[u8; 16]) -> Option<HashMap<String, [u8; 16]>> {
    const TAG_SHARE_KEYS: u8 = 48;
    if data.len() < 14 || data[0] != 20 {
        return None;
    }
    let mut derived = [0u8; 16];
    hkdf::Hkdf::<sha2::Sha256>::new(None, master)
        .expand(&[1], &mut derived)
        .ok()?;
    let plain = aes_gcm::Aes128Gcm::new(&derived.into())
        .decrypt(data[2..14].into(), &data[14..])
        .ok()?;
    let mut keys = HashMap::new();
    let mut rest = plain.as_slice();
    while rest.len() >= 4 {
        let len = u32::from_be_bytes([0, rest[1], rest[2], rest[3]]) as usize;
        let body = rest.get(4..4 + len)?;
        if rest[0] == TAG_SHARE_KEYS {
            for record in body.chunks_exact(23) {
                keys.insert(
                    encode_base64url(&record[..6]),
                    record[6..22].try_into().unwrap(),
                );
            }
        }
        rest = &rest[4 + len..];
    }
    Some(keys)
}

/// MEGA's file fingerprint: sparse CRCs plus the modification time. Its own apps read the
/// file date from it and use it to recognise unchanged files.
pub fn fingerprint(file: &std::fs::File, offset: u64, size: u64, modified: i64) -> Option<String> {
    use crate::platform::read_exact_at;
    const FULL: u64 = 8192;
    let mut crc = [0u8; 16];
    if size <= 16 {
        read_exact_at(file, &mut crc[..size as usize], offset).ok()?;
    } else if size <= FULL {
        let mut buf = vec![0u8; size as usize];
        read_exact_at(file, &mut buf, offset).ok()?;
        for i in 0..4 {
            let part = &buf[i * buf.len() / 4..(i + 1) * buf.len() / 4];
            crc[i * 4..][..4].copy_from_slice(&crc32(part, !0).to_be_bytes());
        }
    } else {
        for i in 0..4u64 {
            let mut state = !0;
            for j in 0..32u64 {
                let at = ((size - 64) as u128 * (i * 32 + j) as u128 / 127) as u64;
                let mut block = [0u8; 64];
                read_exact_at(file, &mut block, offset + at).ok()?;
                state = crc32_update(&block, state);
            }
            crc[i as usize * 4..][..4].copy_from_slice(&(!state).to_be_bytes());
        }
    }
    let mut out = crc.to_vec();
    let time = modified.max(0) as u64;
    let len = (64 - time.leading_zeros()).div_ceil(8) as usize;
    out.push(len as u8);
    out.extend(&time.to_le_bytes()[..len]);
    Some(encode_base64url(&out))
}

fn crc32(data: &[u8], state: u32) -> u32 {
    !crc32_update(data, state)
}

fn crc32_update(data: &[u8], mut state: u32) -> u32 {
    for &b in data {
        state ^= b as u32;
        for _ in 0..8 {
            state = (state >> 1) ^ (0xEDB8_8320 & (state & 1).wrapping_neg());
        }
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mega::fake::{FakeMega, EMAIL, MASTER, PASSWORD};

    #[test]
    fn crc_and_fingerprint_layout() {
        assert_eq!(crc32(b"123456789", !0), 0xCBF4_3926);
        let path = std::env::temp_dir().join(format!("megariver_fp_{}", std::process::id()));
        std::fs::write(&path, b"tiny").unwrap();
        let f = std::fs::File::open(&path).unwrap();
        let raw = decode_base64url(&fingerprint(&f, 0, 4, 0x0102).unwrap()).unwrap();
        assert_eq!(&raw[..5], b"tiny\0");
        assert_eq!(&raw[16..], [2, 2, 1]);
        let _ = std::fs::remove_file(path);
    }

    async fn signed_in() -> (FakeMega, Session) {
        let fake = FakeMega::start().await;
        let api = Api::at(&fake.base);
        let session = login(&api, "Test@Example.com ", PASSWORD, None)
            .await
            .unwrap();
        (fake, session)
    }

    async fn load(session: &Session) -> SharedDrive {
        RwLock::new(session.drive(&HashMap::new()).await.unwrap())
    }

    #[tokio::test]
    async fn signs_in_with_two_factor_and_resumes_the_session() {
        let fake = FakeMega::start().await;
        let api = Api::at(&fake.base);
        assert_eq!(
            login(&api, EMAIL, "wrong", None).await.err(),
            Some(LoginError::BadCredentials)
        );
        fake.state.lock().unwrap().mfa = Some("123456".into());
        assert_eq!(
            login(&api, EMAIL, PASSWORD, None).await.err(),
            Some(LoginError::CodeRequired)
        );
        let session = login(&api, EMAIL, PASSWORD, Some("123456")).await.unwrap();
        assert_eq!(session.master_key, MASTER);

        let saved = session.save();
        let again = Session::resume(&api, EMAIL, &saved).await.unwrap();
        assert_eq!(again.user, session.user);
        assert!(Session::resume(&api, "other@example.com", &saved)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn manages_folders_links_and_imports() {
        let (fake, session) = signed_in().await;
        let api = Api::at(&fake.base);
        let drive = load(&session).await;
        let path = |d: &SharedDrive, h: &str| d.read().unwrap().path_of(h);
        let root = drive.read().unwrap().root.clone();
        let sub = session
            .ensure_path(&drive, &root, "Shows/Season 1")
            .await
            .unwrap();
        assert_eq!(path(&drive, &sub), "/Shows/Season 1");
        // Walking the same path again creates nothing.
        let again = session.ensure_path(&drive, &sub, "/Shows/Season 1").await;
        assert_eq!(again.unwrap(), sub);

        // A public file copied into the drive keeps its name and content reference.
        let link = fake.add_public_file("episode.mkv", &[1, 2, 3]);
        let file = preview_import(&api, &link).await.unwrap();
        assert_eq!(
            (file.name(), file.nodes.len(), file.size),
            ("episode.mkv", 1, 3)
        );
        let copy = session.import(&drive, &file, &sub).await.unwrap();
        assert_eq!(path(&drive, &copy), "/Shows/Season 1/episode.mkv");
        assert_eq!(path(&load(&session).await, &copy), path(&drive, &copy));

        session.rename(&drive, &copy, "pilot.mkv").await.unwrap();
        let shows = drive
            .read()
            .unwrap()
            .child_named(&root, "Shows")
            .unwrap()
            .handle
            .clone();
        let url = session.create_link(&drive, &shows).await.unwrap();
        let files = crate::mega::resolve_link(&api, &url).await.unwrap();
        assert_eq!(
            files[0]
                .relative_path()
                .display()
                .to_string()
                .replace('\\', "/"),
            "Shows/Season 1/pilot.mkv"
        );

        // Anything added later is readable through the same link.
        let extra = session.mkdir(&drive, &shows, "Extras").await.unwrap();
        session.import(&drive, &file, &extra).await.unwrap();
        assert_eq!(
            crate::mega::resolve_link(&api, &url).await.unwrap().len(),
            2
        );

        // After signing in again the link can still be rebuilt from the stored share key.
        let drive = load(&session).await;
        assert_eq!(
            drive.read().unwrap().public_url(&shows).as_deref(),
            Some(url.as_str())
        );

        // Importing a whole folder link recreates its structure.
        let target = session.mkdir(&drive, &root, "Copy").await.unwrap();
        let folder = preview_import(&api, &url).await.unwrap();
        session.import(&drive, &folder, &target).await.unwrap();
        for tree in [&drive, &load(&session).await] {
            let (files, _) = tree.read().unwrap().download_entries(&target, EMAIL);
            assert_eq!(files.len(), 2);
            assert!(files
                .iter()
                .any(|f| f.relative_path().ends_with("Shows/Season 1/pilot.mkv")));
        }

        session.revoke_link(&drive, &shows).await.unwrap();
        assert!(crate::mega::resolve_link(&api, &url).await.is_err());
        let trash = drive.read().unwrap().trash.clone();
        session.move_node(&drive, &shows, &trash).await.unwrap();
        session.delete(&drive, &target).await.unwrap();
        for tree in [&drive, &load(&session).await] {
            let tree = tree.read().unwrap();
            assert!(tree.is_inside(&shows, &trash));
            assert!(!tree.nodes.contains_key(&target));
        }
    }

    #[test]
    fn reads_share_keys_from_the_key_store() {
        let master = [4u8; 16];
        let mut derived = [0u8; 16];
        hkdf::Hkdf::<sha2::Sha256>::new(None, &master)
            .expand(&[1], &mut derived)
            .unwrap();
        let mut plain = vec![1, 0, 0, 1, 1, 48, 0, 0, 23];
        plain.extend([9u8; 6]);
        plain.extend([8u8; 16]);
        plain.push(0);
        let iv = [3u8; 12];
        let sealed = aes_gcm::Aes128Gcm::new(&derived.into())
            .encrypt(&iv.into(), plain.as_slice())
            .unwrap();
        let mut blob = vec![20, 0];
        blob.extend(iv);
        blob.extend(sealed);
        let keys = parse_key_store(&blob, &master).unwrap();
        assert_eq!(keys[&encode_base64url(&[9; 6])], [8; 16]);
        blob[20] ^= 1;
        assert!(parse_key_store(&blob, &master).is_none());
    }
}
