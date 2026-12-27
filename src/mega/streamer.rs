//! Local HTTP server that decrypts MEGA videos while a player reads them. Each video, or
//! set of numbered parts, gets its own address with seeking across part boundaries.

use crate::config::ProxyScope;
use crate::mega::containers::{megacrypter_url, resolve_megacrypter_link};
use crate::mega::crypto::apply_file_ctr;
use crate::mega::links::{extract_links, is_megacrypter_link};
use crate::mega::{fetch_download_url, resolve_link, ResolvedMegaFile};
use crate::proxy::{build_download_client, classify_error, error_chain, Outcome};
use crate::services::log::Area;
use crate::services::quota::now;
use crate::services::Core;
use crate::tools::parse_part_name;
use futures_util::StreamExt;
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

const BLOCK: u64 = 1024 * 1024;

pub struct Stream {
    pub name: String,
    pub size: u64,
    pub url: String,
    token: String,
    parts: Vec<ResolvedMegaFile>,
    /// Current address per part. Renewed when MEGA rejects it.
    urls: Mutex<HashMap<String, String>>,
}

#[derive(Default)]
pub struct StreamServer {
    pub streams: RwLock<Vec<Arc<Stream>>>,
    task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub readers: Arc<AtomicUsize>,
    pub served: Arc<AtomicU64>,
    /// Decrypted data waiting for players.
    pub buffered: Arc<AtomicU64>,
}

impl StreamServer {
    pub fn is_running(&self) -> bool {
        self.task.lock().unwrap().is_some()
    }

    pub fn stop(&self) {
        if let Some(t) = self.task.lock().unwrap().take() {
            t.abort();
        }
        self.streams.write().unwrap().clear();
    }
}

/// Groups `name.partN-M` files into one stream each. Everything else stands alone.
fn group_parts(
    files: Vec<ResolvedMegaFile>,
) -> Result<Vec<(String, Vec<ResolvedMegaFile>)>, String> {
    let mut out: Vec<(String, Vec<ResolvedMegaFile>)> = Vec::new();
    let mut sets: BTreeMap<(String, u32), BTreeMap<u32, ResolvedMegaFile>> = BTreeMap::new();
    for f in files {
        match parse_part_name(&f.name).map(|(b, n, c)| (b.to_string(), n, c)) {
            Some((base, n, count)) => {
                sets.entry((base, count)).or_default().insert(n, f);
            }
            None => out.push((f.name.clone(), vec![f])),
        }
    }
    for ((base, count), parts) in sets {
        if parts.len() != count as usize {
            return Err(format!(
                "\"{base}\" has {} of its {count} parts. Paste the links of all parts",
                parts.len()
            ));
        }
        out.push((base, parts.into_values().collect()));
    }
    Ok(out)
}

/// Inclusive byte range of a `Range` header, or `Err` if it lies outside the file.
fn parse_range(header: Option<&str>, size: u64) -> Result<Option<(u64, u64)>, ()> {
    let Some(spec) = header.and_then(|h| h.trim().strip_prefix("bytes=")) else {
        return Ok(None);
    };
    // Several ranges at once are answered with the whole file, which HTTP allows.
    let Some((a, b)) = spec.split_once('-').filter(|_| !spec.contains(',')) else {
        return Ok(None);
    };
    let last = size.checked_sub(1).ok_or(())?;
    let range = match (a.trim().parse::<u64>(), b.trim().parse::<u64>()) {
        (Ok(a), Ok(b)) if a <= b => (a, b.min(last)),
        (Ok(a), Err(_)) if b.trim().is_empty() => (a, last),
        (Err(_), Ok(n)) if a.trim().is_empty() && n > 0 => (size.saturating_sub(n), last),
        _ => return Ok(None),
    };
    if range.0 > last {
        return Err(());
    }
    Ok(Some(range))
}

fn content_type(name: &str) -> &'static str {
    match name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "mp4" | "m4v" => "video/mp4",
        "mkv" => "video/x-matroska",
        "webm" => "video/webm",
        "avi" => "video/x-msvideo",
        "mov" => "video/quicktime",
        "ts" | "m2ts" => "video/mp2t",
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "ogg" | "opus" => "audio/ogg",
        _ => "application/octet-stream",
    }
}

impl Core {
    /// Resolves the links in `text` and starts serving them.
    pub async fn start_streams(self: &Arc<Self>, text: &str) -> Result<usize, String> {
        let links = extract_links(text);
        if links.is_empty() {
            return Err("Paste at least one MEGA or MegaCrypter file link".into());
        }
        let cfg = self.cfg();
        let account = cfg.downloads.account.clone();
        let mut api = self.api(ProxyScope::Streaming)?;
        if let Some(email) = &account {
            let open = self.with_account(email).await?;
            api = api.with_sid(open.session.api.sid.clone());
        }
        let mut files = Vec::new();
        for link in &links {
            let mut found = if is_megacrypter_link(link) {
                vec![resolve_megacrypter_link(&api.http, link, None, None).await?]
            } else {
                resolve_link(&api, link).await?
            };
            for f in &mut found {
                f.account = account.clone().filter(|_| !f.is_megacrypter());
            }
            files.append(&mut found);
        }
        let groups = group_parts(files)?;

        self.streams.stop();
        let listener = TcpListener::bind(("127.0.0.1", cfg.stream_port))
            .await
            .map_err(|e| {
                format!(
                    "Port {} is not available ({e}). Choose another one in Settings, General",
                    cfg.stream_port
                )
            })?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let streams: Vec<Arc<Stream>> = groups
            .into_iter()
            .map(|(name, parts)| {
                // The token keeps other local programs from guessing addresses.
                let token = uuid::Uuid::new_v4().simple().to_string();
                let safe: String = url::form_urlencoded::byte_serialize(name.as_bytes()).collect();
                Arc::new(Stream {
                    size: parts.iter().map(|p| p.size).sum(),
                    url: format!(
                        "http://127.0.0.1:{port}/{token}/{}",
                        safe.replace('+', "%20")
                    ),
                    urls: Mutex::new(
                        parts
                            .iter()
                            .filter_map(|p| Some((p.handle.clone(), p.download_url.clone()?)))
                            .collect(),
                    ),
                    name,
                    token,
                    parts,
                })
            })
            .collect();
        let count = streams.len();
        *self.streams.streams.write().unwrap() = streams;
        self.streams.served.store(0, Ordering::Relaxed);
        let core = Arc::clone(self);
        let task = tokio::spawn(async move {
            // Owned here so stopping the server also drops every connection.
            let mut clients = tokio::task::JoinSet::new();
            loop {
                tokio::select! {
                    accepted = listener.accept() => {
                        if let Ok((socket, _)) = accepted {
                            if clients.len() < 32 {
                                let core = Arc::clone(&core);
                                clients.spawn(async move {
                                    core.streams.readers.fetch_add(1, Ordering::Relaxed);
                                    let _reader = Counted(Arc::clone(&core.streams.readers));
                                    if core.serve_player(socket).await.is_err() {
                                        core.add_log(Area::Stream, "A player request ended early");
                                    }
                                });
                            }
                        }
                    }
                    Some(_) = clients.join_next() => {}
                }
            }
        });
        *self.streams.task.lock().unwrap() = Some(task);
        self.add_log(
            Area::Stream,
            format!("Serving {}", crate::transfer::count(count, "stream")),
        );
        Ok(count)
    }

    async fn serve_player(self: &Arc<Self>, socket: TcpStream) -> Result<(), String> {
        let (read, mut write) = socket.into_split();
        let mut reader = BufReader::new(read);
        let mut line = String::new();
        let io = |e: std::io::Error| e.to_string();
        reader.read_line(&mut line).await.map_err(io)?;
        let mut words = line.split_whitespace();
        let (method, path) = (
            words.next().unwrap_or("").to_string(),
            words.next().unwrap_or("").to_string(),
        );
        let mut range = None;
        for _ in 0..100 {
            let mut header = String::new();
            if reader.read_line(&mut header).await.map_err(io)? == 0 || header.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':') {
                if name.eq_ignore_ascii_case("range") {
                    range = Some(value.trim().to_string());
                }
            }
        }
        let token = path.trim_start_matches('/').split('/').next().unwrap_or("");
        let stream = {
            let list = self.streams.streams.read().unwrap();
            list.iter().find(|s| s.token == token).cloned()
        };
        let mut simple = async |status: &str, extra: String| {
            let text = format!(
                "HTTP/1.1 {status}\r\n{extra}Content-Length: 0\r\nConnection: close\r\n\r\n"
            );
            write.write_all(text.as_bytes()).await.map_err(io)
        };
        let Some(stream) = stream else {
            return simple("404 Not Found", String::new()).await;
        };
        if method != "GET" && method != "HEAD" {
            return simple("405 Method Not Allowed", "Allow: GET, HEAD\r\n".into()).await;
        }
        let Ok(range) = parse_range(range.as_deref(), stream.size) else {
            let extra = format!("Content-Range: bytes */{}\r\n", stream.size);
            return simple("416 Range Not Satisfiable", extra).await;
        };
        let (start, end) = match range {
            Some((a, b)) => (a, b + 1),
            None => (0, stream.size),
        };
        let mut head = String::from(if range.is_some() {
            "HTTP/1.1 206 Partial Content\r\n"
        } else {
            "HTTP/1.1 200 OK\r\n"
        });
        head.push_str(&format!(
            "Content-Type: {}\r\nAccept-Ranges: bytes\r\nContent-Length: {}\r\nConnection: close\r\n",
            content_type(&stream.name),
            end - start
        ));
        if range.is_some() {
            head.push_str(&format!(
                "Content-Range: bytes {start}-{}/{}\r\n",
                end - 1,
                stream.size
            ));
        }
        head.push_str("\r\n");
        write.write_all(head.as_bytes()).await.map_err(io)?;
        if method == "HEAD" || start == end {
            return Ok(());
        }

        // Blocks are fetched ahead of the player, in parallel but delivered in order.
        let budget = (self.cfg().stream_buffer_mb.clamp(4, 1024) * 1024 * 1024 / BLOCK) as usize;
        let ahead = budget.clamp(2, 16);
        let mut blocks = futures_util::stream::iter(split_blocks(&stream.parts, start, end))
            .map(|b| {
                let (core, stream) = (Arc::clone(self), Arc::clone(&stream));
                async move { core.fetch_block(&stream, b).await }
            })
            .buffered(ahead);
        while let Some(block) = blocks.next().await {
            let block = block?;
            self.streams
                .buffered
                .fetch_add(block.len() as u64, Ordering::Relaxed);
            let sent = write.write_all(&block).await;
            self.streams
                .buffered
                .fetch_sub(block.len() as u64, Ordering::Relaxed);
            sent.map_err(io)?;
            self.streams
                .served
                .fetch_add(block.len() as u64, Ordering::Relaxed);
        }
        Ok(())
    }

    async fn fetch_block(self: &Arc<Self>, stream: &Stream, b: Block) -> Result<Vec<u8>, String> {
        let part = &stream.parts[b.part];
        let cfg = self.cfg();
        let anonymous = part.account.is_none();
        let mut last = String::new();
        for attempt in 0..8 {
            let url = self
                .part_url(stream, part, attempt > 0 && last.starts_with("HTTP 40"))
                .await?;
            let smart = cfg.stream_smart_proxy && anonymous && cfg.smart_proxy.enabled;
            let proxy = if smart {
                let chosen = self.proxies.write().unwrap().acquire(None);
                Some(chosen.ok_or("No SmartProxy route is available")?)
            } else {
                None
            };
            let general = cfg.general_proxy.url_for(ProxyScope::Streaming);
            let client = build_download_client(proxy.as_deref().or(general.as_deref()), 15)?;
            let result = async {
                let resp = client
                    .get(format!("{url}/{}-{}", b.start, b.end - 1))
                    .send()
                    .await
                    .map_err(|e| (Outcome::Dropped, error_chain(&e.without_url())))?;
                match resp.status().as_u16() {
                    200 | 206 => {}
                    509 => return Err((Outcome::Quota(3600), "HTTP 509".to_string())),
                    s => return Err((Outcome::Service, format!("HTTP {s}"))),
                }
                let data = resp
                    .bytes()
                    .await
                    .map_err(|e| (Outcome::Dropped, error_chain(&e.without_url())))?;
                if data.len() as u64 != b.end - b.start {
                    return Err((Outcome::Dropped, "the reply was incomplete".into()));
                }
                Ok(data.to_vec())
            }
            .await;
            if let Some(p) = &proxy {
                let outcome = match &result {
                    Ok(d) => Outcome::Completed {
                        bytes: d.len() as u64,
                        millis: 0,
                    },
                    Err((Outcome::Dropped, text)) => classify_error(text),
                    Err((o, _)) => *o,
                };
                self.proxies.write().unwrap().release(p, outcome);
            }
            match result {
                Ok(mut data) => {
                    apply_file_ctr(&part.file_key, b.start, &mut data);
                    return Ok(data);
                }
                Err((Outcome::Quota(s), _)) if proxy.is_none() => {
                    if anonymous {
                        self.waits.hold(crate::services::quota::DIRECT, s);
                    }
                    self.fail("Streaming stopped: MEGA's transfer quota is used up");
                    return Err("quota".into());
                }
                Err((_, text)) => last = text,
            }
            tokio::time::sleep(Duration::from_millis(200 << attempt.min(4))).await;
        }
        self.add_log(
            Area::Stream,
            format!("Gave up on a block at {}: {last}", now()),
        );
        Err(last)
    }

    async fn part_url(
        self: &Arc<Self>,
        stream: &Stream,
        part: &ResolvedMegaFile,
        renew: bool,
    ) -> Result<String, String> {
        if !renew {
            if let Some(u) = stream.urls.lock().unwrap().get(&part.handle) {
                return Ok(u.trim_end_matches('/').to_string());
            }
        }
        let url = if part.is_megacrypter() {
            let http = self.http(ProxyScope::Streaming)?;
            megacrypter_url(&http, part, None).await?
        } else {
            let mut api = self.api(ProxyScope::Streaming)?;
            if let Some(email) = &part.account {
                let open = self.with_account(email).await?;
                api = api.with_sid(open.session.api.sid.clone());
            }
            fetch_download_url(&api, part).await?
        };
        stream
            .urls
            .lock()
            .unwrap()
            .insert(part.handle.clone(), url.clone());
        Ok(url)
    }
}

struct Counted(Arc<AtomicUsize>);

impl Drop for Counted {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Block {
    part: usize,
    start: u64,
    end: u64,
}

/// Cuts a range of the joined video into requests inside single parts.
fn split_blocks(parts: &[ResolvedMegaFile], start: u64, end: u64) -> Vec<Block> {
    let mut out = Vec::new();
    let mut base = 0;
    for (i, p) in parts.iter().enumerate() {
        let (mut a, b) = (start.max(base), end.min(base + p.size));
        while a < b {
            let next = (a + BLOCK).min(b);
            out.push(Block {
                part: i,
                start: a - base,
                end: next - base,
            });
            a = next;
        }
        base += p.size;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mega::fake::FakeMega;

    #[test]
    fn reads_http_ranges() {
        let r = |h| parse_range(Some(h), 100);
        assert_eq!(parse_range(None, 100), Ok(None));
        assert_eq!(r("bytes=0-9"), Ok(Some((0, 9))));
        assert_eq!(r("bytes=90-"), Ok(Some((90, 99))));
        assert_eq!(r("bytes=-5"), Ok(Some((95, 99))));
        assert_eq!(r("bytes=50-500"), Ok(Some((50, 99))));
        assert_eq!(r("bytes=0-1,5-6"), Ok(None));
        assert_eq!(r("bytes=100-"), Err(()));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn plays_a_split_video_with_seeking_across_parts() {
        let fake = FakeMega::start().await;
        let core = Core::for_tests(&fake.base).await;
        let mut cfg = (*core.cfg()).clone();
        cfg.stream_port = 0;
        core.set_cfg(cfg);
        let data: Vec<u8> = (0..2_500_000u32).map(|i| (i % 239) as u8).collect();
        let (a, b) = data.split_at(1_300_000);
        let two = fake.add_public_file("clip.mp4.part2-2", b);
        let one = fake.add_public_file("clip.mp4.part1-2", a);
        let solo = fake.add_public_file("other.mkv", &data[..10]);
        assert!(core
            .start_streams(&one)
            .await
            .unwrap_err()
            .contains("1 of its 2 parts"));
        let n = core
            .start_streams(&format!("{two}\n{solo}\n{one}"))
            .await
            .unwrap();
        assert_eq!(n, 2);
        let list = core.streams.streams.read().unwrap().clone();
        let clip = list.iter().find(|s| s.name == "clip.mp4").unwrap();
        assert_eq!(clip.size, 2_500_000);

        let http = reqwest::Client::new();
        let whole = http.get(&clip.url).send().await.unwrap();
        assert_eq!(whole.headers()["content-type"], "video/mp4");
        assert_eq!(whole.bytes().await.unwrap(), data);
        let seek = http
            .get(&clip.url)
            .header("Range", "bytes=1299990-1300009")
            .send()
            .await
            .unwrap();
        assert_eq!(seek.status().as_u16(), 206);
        assert_eq!(seek.bytes().await.unwrap(), data[1_299_990..1_300_010]);
        let head = http.head(&clip.url).send().await.unwrap();
        assert_eq!(head.headers()["content-length"], "2500000");
        let guess = clip.url.replace(&clip.token, "guess");
        assert_eq!(http.get(guess).send().await.unwrap().status().as_u16(), 404);
        core.streams.stop();
        assert!(http.get(&clip.url).send().await.is_err());
    }
}
