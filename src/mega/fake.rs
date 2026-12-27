//! In-process stand-in for the MEGA API and storage servers. It only stores what clients
//! send, so a test that reads a file back proves our own keys, MACs and node requests.

use crate::mega::account::NodeKind;
use crate::mega::crypto::*;
use num_bigint::BigUint;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

pub const EMAIL: &str = "test@example.com";
pub const PASSWORD: &str = "correct horse";
pub const MASTER: [u8; 16] = [0x21; 16];
const SID: [u8; 43] = [0x41; 43];
const USER: &str = "UserHandle0";
const RELEASES: &str = r#"[{"tag_name":"v99.0.0","draft":false,"prerelease":false,
    "html_url":"https://github.com/x/y/releases/tag/v99.0.0"}]"#;
const MESSAGES: &str = r#"[{"id":"m1","subject":"Welcome","createdAt":"2026-12-01T10:20:30Z",
    "from":{"name":"","address":"hello@example.com"}}]"#;

#[derive(Clone, Debug)]
pub struct FakeNode {
    pub parent: String,
    pub kind: NodeKind,
    pub attrs: String,
    pub key: String,
    pub data: String,
    pub size: u64,
    pub fa: String,
}

#[derive(Default)]
pub struct State {
    pub nodes: HashMap<String, FakeNode>,
    pub blobs: HashMap<String, Vec<u8>>,
    uploads: HashMap<String, Vec<u8>>,
    /// public handle -> node handle
    pub links: HashMap<String, String>,
    cr: HashMap<String, HashMap<String, String>>,
    owner_keys: HashMap<String, String>,
    counter: u32,
    pub mfa: Option<String>,
    /// Close storage downloads after this many more bytes, once.
    pub cut_after: Option<usize>,
    /// Answer this many storage requests with HTTP 509.
    pub quota_hits: usize,
    pub bytes_served: usize,
    pub commands: Vec<String>,
}

pub struct FakeMega {
    pub base: String,
    pub state: Arc<Mutex<State>>,
}

impl State {
    fn new_handle(&mut self) -> String {
        self.counter += 1;
        encode_base64url(&[&[0x77, 0x01][..], &self.counter.to_be_bytes()[..]].concat())
    }

    fn node_json(&self, h: &str, share: Option<&str>) -> Value {
        let n = &self.nodes[h];
        let t = match n.kind {
            NodeKind::File => 0,
            NodeKind::Folder => 1,
            NodeKind::Root => 2,
            NodeKind::Vault => 3,
            NodeKind::Trash => 4,
        };
        let k = match share {
            Some(s) => format!(
                "{s}:{}",
                self.cr
                    .get(s)
                    .and_then(|m| m.get(h))
                    .cloned()
                    .unwrap_or_default()
            ),
            None => format!("{USER}:{}", n.key),
        };
        json!({ "h": h, "p": n.parent, "t": t, "a": n.attrs, "k": k, "s": n.size, "ts": 1_700_000_000, "u": USER })
    }

    fn below(&self, root: &str) -> Vec<String> {
        let mut out = vec![root.to_string()];
        let mut i = 0;
        while i < out.len() {
            let mut kids: Vec<String> = self
                .nodes
                .iter()
                .filter(|(_, n)| n.parent == out[i])
                .map(|(h, _)| h.clone())
                .collect();
            kids.sort();
            out.extend(kids);
            i += 1;
        }
        out
    }

    fn store_cr(&mut self, cr: &Value, renamed: &HashMap<String, String>) {
        let strings = |v: &Value| -> Vec<String> {
            v.as_array()
                .into_iter()
                .flatten()
                .map(|s| s.as_str().unwrap().to_string())
                .collect()
        };
        let (shares, items) = (strings(&cr[0]), strings(&cr[1]));
        for triple in cr[2]
            .as_array()
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .chunks(3)
        {
            let share = &shares[triple[0].as_u64().unwrap() as usize];
            let item = &items[triple[1].as_u64().unwrap() as usize];
            let node = renamed.get(item).unwrap_or(item).clone();
            self.cr
                .entry(share.clone())
                .or_default()
                .insert(node, triple[2].as_str().unwrap().to_string());
        }
    }

    fn command(&mut self, base: &str, c: &Value, folder: Option<&str>, sid: bool) -> Value {
        let s = |k: &str| c[k].as_str().unwrap_or("").to_string();
        let own = |v: Value| if sid { v } else { json!(-15) };
        let name = s("a");
        self.commands.push(name.clone());
        match name.as_str() {
            "us0" => json!({ "v": 2, "s": encode_base64url(b"salt salt salt!!") }),
            "us" => {
                let (key, hash) = login_keys_v2(PASSWORD, b"salt salt salt!!");
                if s("uh") != hash {
                    return json!(-9);
                }
                if self.mfa.is_some() && self.mfa != Some(s("mfa")) {
                    return json!(-26);
                }
                let mpi = |n: &BigUint| {
                    [(n.bits() as u16).to_be_bytes().to_vec(), n.to_bytes_be()].concat()
                };
                let p = (BigUint::from(1u8) << 607) - 1u8;
                let q = (BigUint::from(1u8) << 521) - 1u8;
                let e = BigUint::from(65537u32);
                let d = e.modinv(&((&p - 1u8) * (&q - 1u8))).unwrap();
                let mut private = [mpi(&p), mpi(&q), mpi(&d)].concat();
                private.resize(private.len().div_ceil(16) * 16, 0);
                let mut plain = SID.to_vec();
                plain.extend([0u8; 60]);
                let csid = BigUint::from_bytes_be(&plain).modpow(&e, &(p * q));
                json!({
                    "k": encode_base64url(&encrypt_key(&MASTER, &key)),
                    "privk": encode_base64url(&encrypt_key(&private, &MASTER)),
                    "csid": encode_base64url(&mpi(&csid)),
                    "u": USER,
                })
            }
            "ug" => own(json!({ "u": USER, "email": EMAIL })),
            "uq" => {
                let used: u64 = self.nodes.values().map(|n| n.size).sum();
                own(json!({ "cstrg": used, "mstrg": 20_000_000_000u64 }))
            }
            "sml" => own(json!(0)),
            "uga" => json!(-9),
            "f" => match folder {
                Some(public) => match self.links.get(public).cloned() {
                    Some(root) => {
                        let list: Vec<Value> = self
                            .below(&root)
                            .iter()
                            .map(|h| self.node_json(h, Some(&root)))
                            .collect();
                        json!({ "f": list })
                    }
                    None => json!(-9),
                },
                None => {
                    let mut handles: Vec<&String> = self.nodes.keys().collect();
                    handles.sort();
                    let list: Vec<Value> =
                        handles.iter().map(|h| self.node_json(h, None)).collect();
                    let ph: Vec<Value> = self
                        .links
                        .iter()
                        .map(|(p, h)| json!({ "h": h, "ph": p }))
                        .collect();
                    let ok: Vec<Value> = self
                        .owner_keys
                        .iter()
                        .map(|(h, k)| json!({ "h": h, "ha": "", "k": k }))
                        .collect();
                    own(json!({ "f": list, "ph": ph, "ok": ok }))
                }
            },
            "u" => {
                let id = self.new_handle();
                self.uploads
                    .insert(id.clone(), vec![0; c["s"].as_u64().unwrap() as usize]);
                own(json!({ "p": format!("{base}/ul/{id}") }))
            }
            "p" => {
                let mut created = Vec::new();
                let mut renamed = HashMap::new();
                for n in c["n"].as_array().unwrap() {
                    let g = |k: &str| n[k].as_str().unwrap_or("").to_string();
                    let h = self.new_handle();
                    let source = if n["ph"].is_string() {
                        match self.links.get(&g("ph")) {
                            Some(h) => h.clone(),
                            None => return json!(-9),
                        }
                    } else {
                        g("h")
                    };
                    let (data, size) = match self.nodes.get(&source) {
                        Some(src) => (src.data.clone(), src.size),
                        None => (
                            source.clone(),
                            self.blobs.get(&source).map_or(0, Vec::len) as u64,
                        ),
                    };
                    let parent = match n["p"].as_str() {
                        Some(p) => renamed.get(p).cloned().unwrap_or_else(|| p.to_string()),
                        None => s("t"),
                    };
                    renamed.insert(
                        if n["ph"].is_string() { g("ph") } else { g("h") },
                        h.clone(),
                    );
                    self.nodes.insert(
                        h.clone(),
                        FakeNode {
                            parent,
                            kind: if n["t"] == 1 {
                                NodeKind::Folder
                            } else {
                                NodeKind::File
                            },
                            attrs: g("a"),
                            key: g("k"),
                            data,
                            size,
                            fa: String::new(),
                        },
                    );
                    created.push(h);
                }
                if !c["cr"].is_null() {
                    self.store_cr(&c["cr"], &renamed);
                }
                let list: Vec<Value> = created.iter().map(|h| self.node_json(h, None)).collect();
                own(json!({ "f": list }))
            }
            "a" => {
                self.nodes.get_mut(&s("n")).unwrap().attrs = s("at");
                own(json!(0))
            }
            "m" => {
                self.nodes.get_mut(&s("n")).unwrap().parent = s("t");
                own(json!(0))
            }
            "d" => {
                for h in self.below(&s("n")) {
                    self.nodes.remove(&h);
                    self.links.retain(|_, n| *n != h);
                }
                own(json!(0))
            }
            "s2" => {
                if c["s"][0]["r"].is_null() {
                    self.owner_keys.remove(&s("n"));
                } else {
                    self.owner_keys.insert(s("n"), s("ok"));
                    self.store_cr(&c["cr"], &HashMap::new());
                }
                own(json!({ "r": [0] }))
            }
            "l" => {
                let n = s("n");
                if c["d"] == 1 {
                    self.links.retain(|_, h| *h != n);
                    return own(json!(0));
                }
                if let Some((p, _)) = self.links.iter().find(|(_, h)| **h == n) {
                    return json!(p);
                }
                let p = self.new_handle();
                self.links.insert(p.clone(), n);
                own(json!(p))
            }
            "g" => {
                let h = if c["p"].is_string() {
                    self.links.get(&s("p")).cloned()
                } else {
                    Some(s("n")).filter(|h| self.nodes.contains_key(h) && (sid || folder.is_some()))
                };
                match h.and_then(|h| self.nodes.get(&h)) {
                    Some(n) => {
                        let g = format!("{base}/dl/{}", n.data);
                        json!({ "s": n.size, "at": n.attrs, "g": g })
                    }
                    None => json!(-9),
                }
            }
            "ufa" => own(json!({ "p": format!("{base}/fa") })),
            "pfa" => {
                self.nodes.get_mut(&s("n")).unwrap().fa = s("fa");
                own(json!(s("fa")))
            }
            _ => json!(-2),
        }
    }
}

impl FakeMega {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let mut state = State::default();
        for (h, kind) in [("RootNode", NodeKind::Root), ("BinNode0", NodeKind::Trash)] {
            state.nodes.insert(
                h.into(),
                FakeNode {
                    parent: String::new(),
                    kind,
                    attrs: String::new(),
                    key: String::new(),
                    data: String::new(),
                    size: 0,
                    fa: String::new(),
                },
            );
        }
        let state = Arc::new(Mutex::new(state));
        let (shared, url) = (Arc::clone(&state), base.clone());
        tokio::spawn(async move {
            while let Ok((socket, _)) = listener.accept().await {
                let (state, base) = (Arc::clone(&shared), url.clone());
                tokio::spawn(async move {
                    let _ = serve(socket, state, base).await;
                });
            }
        });
        Self { base, state }
    }

    /// Stores `data` as a public file and returns its link.
    pub fn add_public_file(&self, name: &str, data: &[u8]) -> String {
        let mut key = MegaFileKey::random();
        let mut macs = Vec::new();
        let mut pos = 0;
        while pos < data.len() {
            let end = chunk_end(pos as u64, data.len() as u64) as usize;
            macs.push(chunk_mac(&key, &data[pos..end]));
            pos = end;
        }
        key.meta_mac = meta_mac(&key.aes_key, macs.iter());
        let mut cipher = data.to_vec();
        apply_file_ctr(&key, 0, &mut cipher);
        let mut s = self.state.lock().unwrap();
        let (blob, node, public) = (s.new_handle(), s.new_handle(), s.new_handle());
        s.blobs.insert(blob.clone(), cipher);
        s.nodes.insert(
            node.clone(),
            FakeNode {
                parent: "RootNode".into(),
                kind: NodeKind::File,
                attrs: encrypt_attributes(name, &key.aes_key).unwrap(),
                key: encode_base64url(&encrypt_key(&key.to_raw(), &MASTER)),
                data: blob,
                size: data.len() as u64,
                fa: String::new(),
            },
        );
        s.links.insert(public.clone(), node);
        format!(
            "https://mega.nz/file/{public}#{}",
            encode_base64url(&key.to_raw())
        )
    }
}

async fn serve(
    mut socket: TcpStream,
    state: Arc<Mutex<State>>,
    base: String,
) -> std::io::Result<()> {
    let mut buf = Vec::new();
    loop {
        let head_end = loop {
            if let Some(i) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break i + 4;
            }
            let mut part = [0u8; 16384];
            let n = socket.read(&mut part).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&part[..n]);
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).to_string();
        let length: usize = head
            .lines()
            .find_map(|l| {
                l.to_ascii_lowercase()
                    .strip_prefix("content-length:")?
                    .trim()
                    .parse()
                    .ok()
            })
            .unwrap_or(0);
        while buf.len() < head_end + length {
            let mut part = [0u8; 65536];
            let n = socket.read(&mut part).await?;
            if n == 0 {
                return Ok(());
            }
            buf.extend_from_slice(&part[..n]);
        }
        let body = buf[head_end..head_end + length].to_vec();
        buf.drain(..head_end + length);

        let target = head.split_whitespace().nth(1).unwrap_or("/").to_string();
        // Servers must accept absolute URLs, which is what a forwarding proxy passes on.
        let target = target.strip_prefix(&base).unwrap_or(&target);
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let param = |name: &str| {
            query
                .split('&')
                .find_map(|p| p.strip_prefix(name)?.strip_prefix('='))
        };
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let mut cut = false;
        let (status, extra, reply) = match parts.as_slice() {
            ["cs"] => {
                let sid = param("sid") == Some(encode_base64url(&SID).as_str());
                let commands: Vec<Value> = serde_json::from_slice(&body).unwrap();
                let mut s = state.lock().unwrap();
                let replies: Vec<Value> = commands
                    .iter()
                    .map(|c| s.command(&base, c, param("n"), sid))
                    .collect();
                (200, "", serde_json::to_vec(&replies).unwrap())
            }
            ["ul", id, offset] => {
                let mut s = state.lock().unwrap();
                let offset: usize = offset.parse().unwrap();
                let total = {
                    let up = s.uploads.get_mut(*id).unwrap();
                    up[offset..offset + body.len()].copy_from_slice(&body);
                    up.len()
                };
                let key = format!("{id}-got");
                let got = s.blobs.entry(key).or_default();
                got.extend(std::iter::repeat_n(0, body.len()));
                if got.len() >= total {
                    let data = s.uploads.remove(*id).unwrap();
                    let token = encode_base64url(&[7u8; 36][..]).replace('B', "C") + id;
                    s.blobs.insert(token.clone(), data);
                    (200, "", token.into_bytes())
                } else {
                    (200, "", Vec::new())
                }
            }
            ["fa", _] => (200, "", vec![6u8; 8]),
            ["hook"] => (200, "", Vec::new()),
            ["releases"] => (200, "", RELEASES.into()),
            ["mail", "token"] if body.windows(9).any(|w| w == b"mail pass") => {
                (200, "", br#"{"token":"t"}"#.to_vec())
            }
            ["mail", "token"] => (401, "", Vec::new()),
            ["mail", "messages"] => (200, "", MESSAGES.into()),
            ["mail", "messages", _] => (200, "", br#"{"text":"The code is 42"}"#.to_vec()),
            ["dl", blob, range] => {
                let mut s = state.lock().unwrap();
                if s.quota_hits > 0 {
                    s.quota_hits -= 1;
                    (509, "X-MEGA-Time-Left: 3600\r\n", Vec::new())
                } else {
                    let (a, b) = range.split_once('-').unwrap();
                    let data = &s.blobs[*blob];
                    let end = b.parse::<usize>().unwrap() + 1;
                    let mut data = data[a.parse::<usize>().unwrap()..end].to_vec();
                    if let Some(left) = s.cut_after {
                        if data.len() > left {
                            data.truncate(left);
                            s.cut_after = None;
                            cut = true;
                        } else {
                            s.cut_after = Some(left - data.len());
                        }
                    }
                    s.bytes_served += data.len();
                    (200, "", data)
                }
            }
            _ => (404, "", Vec::new()),
        };
        // A cut response promises more than it sends, like a dropped connection.
        let promised = reply.len() + if cut { 1000 } else { 0 };
        let head = format!("HTTP/1.1 {status} X\r\n{extra}Content-Length: {promised}\r\n\r\n");
        socket.write_all(head.as_bytes()).await?;
        socket.write_all(&reply).await?;
        if cut {
            return Ok(());
        }
    }
}
