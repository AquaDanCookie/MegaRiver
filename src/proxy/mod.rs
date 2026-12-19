use crate::config::{ProxyProtocolHint, SmartProxyConfig};
use reqwest::Client;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyHealth {
    Ready,
    Active,
    Cooldown509 { until: Instant },
    Failed(String),
}

#[derive(Debug, Clone)]
pub struct ProxyEntry {
    pub url: String,
    pub health: ProxyHealth,
    pub latency_ms: Option<u64>,
    pub successes: u64,
    pub failures: u64,
}

#[derive(Debug)]
pub struct SmartProxyPool {
    pub enabled: bool,
    pub force_smart_proxy: bool,
    pub auto_rotate_on_509: bool,
    pub timeout_seconds: u64,
    pub ban_time_seconds: u64,
    pub entries: Vec<ProxyEntry>,
    cursor: usize,
    pub last_refresh_error: Option<String>,
    pub last_refresh_status: Option<String>,
    pub refreshing: bool,
    pub testing: bool,
    pub test_stop_flag: Arc<AtomicBool>,
    pub tested_count: Arc<AtomicUsize>,
    pub test_total: usize,
    pub last_refreshed_at: Option<Instant>,
}

impl Default for SmartProxyPool {
    fn default() -> Self {
        Self {
            enabled: false,
            force_smart_proxy: false,
            auto_rotate_on_509: true,
            timeout_seconds: 5,
            ban_time_seconds: 300,
            entries: Vec::new(),
            cursor: 0,
            last_refresh_error: None,
            last_refresh_status: None,
            refreshing: false,
            testing: false,
            test_stop_flag: Arc::new(AtomicBool::new(false)),
            tested_count: Arc::new(AtomicUsize::new(0)),
            test_total: 0,
            last_refreshed_at: None,
        }
    }
}

impl SmartProxyPool {
    pub fn from_config(cfg: &SmartProxyConfig) -> Self {
        let mut pool = Self {
            enabled: cfg.enabled,
            force_smart_proxy: cfg.force_smart_proxy,
            auto_rotate_on_509: cfg.auto_rotate_on_509,
            timeout_seconds: cfg.timeout_seconds.max(1),
            ban_time_seconds: cfg.ban_time_seconds.max(10),
            ..Default::default()
        };
        pool.replace_proxies(cfg.manual_proxies.iter().map(String::as_str), "http");
        pool
    }

    pub fn sync_settings(&mut self, cfg: &SmartProxyConfig) {
        self.enabled = cfg.enabled;
        self.force_smart_proxy = cfg.force_smart_proxy;
        self.auto_rotate_on_509 = cfg.auto_rotate_on_509;
        self.timeout_seconds = cfg.timeout_seconds.max(1);
        self.ban_time_seconds = cfg.ban_time_seconds.max(10);
    }

    pub fn replace_proxies<'a>(
        &mut self,
        raw_list: impl Iterator<Item = &'a str>,
        default_scheme: &str,
    ) {
        let mut seen = HashSet::new();
        let mut next = Vec::new();
        for item in raw_list {
            if let Some(normalized) = normalize_proxy_url_with_scheme(item, default_scheme) {
                if seen.insert(normalized.clone()) {
                    next.push(ProxyEntry {
                        url: normalized,
                        health: ProxyHealth::Ready,
                        latency_ms: None,
                        successes: 0,
                        failures: 0,
                    });
                }
            }
        }
        self.entries = next;
        self.cursor = 0;
    }

    pub fn append_proxies<'a>(
        &mut self,
        raw_list: impl Iterator<Item = &'a str>,
        default_scheme: &str,
    ) -> usize {
        let mut seen: HashSet<String> = self.entries.iter().map(|e| e.url.clone()).collect();
        let mut added = 0usize;
        for item in raw_list {
            if let Some(normalized) = normalize_proxy_url_with_scheme(item, default_scheme) {
                if seen.insert(normalized.clone()) {
                    self.entries.push(ProxyEntry {
                        url: normalized,
                        health: ProxyHealth::Ready,
                        latency_ms: None,
                        successes: 0,
                        failures: 0,
                    });
                    added += 1;
                }
            }
        }
        added
    }

    /// Returns the next available proxy URL, prioritizing verified low-latency proxies first.
    pub fn next_available(&mut self) -> Option<String> {
        if !self.enabled || self.entries.is_empty() {
            return None;
        }
        let now = Instant::now();
        let count = self.entries.len();

        // First pass: prefer already-verified working proxies.
        for offset in 0..count {
            let idx = (self.cursor + offset) % count;
            let entry = &mut self.entries[idx];
            if entry.latency_ms.is_none() {
                continue;
            }
            match &entry.health {
                ProxyHealth::Cooldown509 { until } if *until > now => continue,
                ProxyHealth::Cooldown509 { .. } => entry.health = ProxyHealth::Ready,
                ProxyHealth::Failed(_) => continue,
                ProxyHealth::Ready | ProxyHealth::Active => {}
            }
            entry.health = ProxyHealth::Active;
            self.cursor = (idx + 1) % count;
            return Some(entry.url.clone());
        }

        // Second pass: fall back to any ready untested proxy.
        for offset in 0..count {
            let idx = (self.cursor + offset) % count;
            let entry = &mut self.entries[idx];
            match &entry.health {
                ProxyHealth::Cooldown509 { until } if *until > now => continue,
                ProxyHealth::Cooldown509 { .. } => entry.health = ProxyHealth::Ready,
                ProxyHealth::Failed(_) => continue,
                ProxyHealth::Ready | ProxyHealth::Active => {}
            }
            entry.health = ProxyHealth::Active;
            self.cursor = (idx + 1) % count;
            return Some(entry.url.clone());
        }
        None
    }

    pub fn mark_509(&mut self, proxy_url: &str) {
        let until = Instant::now() + Duration::from_secs(self.ban_time_seconds.max(10));
        if let Some(entry) = self.entries.iter_mut().find(|e| e.url == proxy_url) {
            entry.health = ProxyHealth::Cooldown509 { until };
            entry.failures += 1;
        }
    }

    pub fn mark_failed(&mut self, proxy_url: &str, reason: String) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.url == proxy_url) {
            entry.health = ProxyHealth::Failed(reason);
            entry.latency_ms = None;
            entry.failures += 1;
        }
    }

    pub fn mark_success(&mut self, proxy_url: &str) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.url == proxy_url) {
            entry.health = ProxyHealth::Ready;
            entry.successes += 1;
        }
    }

    pub fn mark_tested(&mut self, proxy_url: &str, latency_ms: Result<u64, String>) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.url == proxy_url) {
            match latency_ms {
                Ok(ms) => {
                    entry.health = ProxyHealth::Ready;
                    entry.latency_ms = Some(ms);
                    entry.successes += 1;
                }
                Err(reason) => {
                    entry.health = ProxyHealth::Failed(reason);
                    entry.latency_ms = None;
                    entry.failures += 1;
                }
            }
        }
    }

    pub fn sort_by_fastest(&mut self) {
        self.entries
            .sort_by_key(|e| match (&e.health, e.latency_ms) {
                (ProxyHealth::Ready | ProxyHealth::Active, Some(ms)) => (0u8, ms),
                (ProxyHealth::Ready | ProxyHealth::Active, None) => (1u8, u64::MAX),
                (ProxyHealth::Cooldown509 { .. }, _) => (2u8, u64::MAX),
                (ProxyHealth::Failed(_), _) => (3u8, u64::MAX),
            });
        self.cursor = 0;
    }

    pub fn reset_all_health(&mut self) {
        for entry in &mut self.entries {
            entry.health = ProxyHealth::Ready;
        }
    }

    pub fn remove_failed(&mut self) {
        self.entries
            .retain(|e| !matches!(e.health, ProxyHealth::Failed(_)));
        self.cursor = 0;
    }

    pub fn available_count(&self) -> usize {
        let now = Instant::now();
        self.entries
            .iter()
            .filter(|e| match &e.health {
                ProxyHealth::Ready | ProxyHealth::Active => true,
                ProxyHealth::Cooldown509 { until } => *until <= now,
                ProxyHealth::Failed(_) => false,
            })
            .count()
    }

    pub fn verified_working_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| {
                matches!(e.health, ProxyHealth::Ready | ProxyHealth::Active)
                    && e.latency_ms.is_some()
            })
            .count()
    }

    pub fn failed_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| matches!(e.health, ProxyHealth::Failed(_)))
            .count()
    }
}

/// Infers the default proxy scheme from a remote proxy list URL (e.g. `socks5.txt` -> `socks5h`).
pub fn infer_scheme_from_url(url: &str, hint: ProxyProtocolHint) -> &'static str {
    match hint {
        ProxyProtocolHint::Http => "http",
        ProxyProtocolHint::Socks4 => "socks4",
        ProxyProtocolHint::Socks5 => "socks5h",
        ProxyProtocolHint::Auto => {
            let lower = url.to_ascii_lowercase();
            if lower.contains("socks5") {
                "socks5h"
            } else if lower.contains("socks4") {
                // SOCKS4 servers reject a SOCKS5 handshake, so these must keep their own scheme.
                "socks4"
            } else if lower.contains("socks") && !lower.contains("http.txt") {
                "socks5h"
            } else {
                "http"
            }
        }
    }
}

#[cfg(test)]
pub fn normalize_proxy_url(raw: &str) -> Option<String> {
    normalize_proxy_url_with_scheme(raw, "http")
}

/// Parses proxy lines: `IP:Port`, `IP:Port:User:Pass`, `http://...`, `socks5://...`, `socks5h://...`.
pub fn normalize_proxy_url_with_scheme(raw: &str, default_scheme: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('#') {
        return None;
    }
    // Skip remote list URLs that end in .txt/.list or point to github/pastebin rather than a proxy port.
    if is_remote_list_url(trimmed) {
        return None;
    }
    if trimmed.contains("://") {
        // Upgrade plain `socks5://` to `socks5h://` so DNS queries also route through the proxy.
        if let Some(rest) = trimmed.strip_prefix("socks5://") {
            return Some(format!("socks5h://{rest}"));
        }
        return Some(trimmed.to_string());
    }
    let parts: Vec<&str> = trimmed.split(':').collect();
    match parts.len() {
        2 => {
            let host = parts[0].trim();
            let port: u16 = parts[1].trim().parse().ok()?;
            if host.is_empty() || port == 0 {
                return None;
            }
            Some(format!("{default_scheme}://{host}:{port}"))
        }
        4 => {
            let host = parts[0].trim();
            let port: u16 = parts[1].trim().parse().ok()?;
            if host.is_empty() || port == 0 {
                return None;
            }
            Some(format!(
                "{default_scheme}://{}:{}@{host}:{port}",
                parts[2].trim(),
                parts[3].trim()
            ))
        }
        _ => None,
    }
}

pub fn is_remote_list_url(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }
    if let Ok(parsed) = url::Url::parse(line.trim()) {
        // A proxy address has host + explicit port and empty or "/" path; a list URL has a path.
        let path = parsed.path();
        if path.len() > 1 || parsed.query().is_some() {
            return true;
        }
    }
    false
}

pub fn build_http_client(proxy_url: Option<&str>) -> Result<Client, String> {
    build_http_client_with_timeout(proxy_url, 20)
}

pub fn build_http_client_with_timeout(
    proxy_url: Option<&str>,
    timeout_secs: u64,
) -> Result<Client, String> {
    let secs = timeout_secs.max(1);
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(secs))
        .user_agent("MegaRiver/0.2");

    if let Some(p) = proxy_url {
        builder = with_proxy(builder, p)?;
    }

    builder
        .build()
        .map_err(|e| format!("Failed to construct HTTP client: {e}"))
}

/// Client for one download slot. It is kept for every chunk the slot fetches, so the
/// connection stays open between chunks instead of reconnecting for each one. A stalled
/// transfer fails after 30 seconds without data rather than hanging the slot.
pub fn build_download_client(proxy_url: Option<&str>, connect_secs: u64) -> Result<Client, String> {
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(connect_secs.max(1)))
        .read_timeout(Duration::from_secs(30))
        .tcp_nodelay(true)
        .user_agent("MegaRiver/0.2");
    if let Some(p) = proxy_url {
        builder = with_proxy(builder, p)?;
    }
    builder
        .build()
        .map_err(|e| format!("Failed to construct HTTP client: {e}"))
}

fn with_proxy(
    builder: reqwest::ClientBuilder,
    proxy_url: &str,
) -> Result<reqwest::ClientBuilder, String> {
    let proxy =
        reqwest::Proxy::all(proxy_url).map_err(|e| format!("Invalid proxy '{proxy_url}': {e}"))?;
    let builder = builder.proxy(proxy);
    // Plain SOCKS4 resolves the target locally and sends the first address. MEGA publishes
    // AAAA records first, and SOCKS4 cannot carry IPv6, so those proxies would all fail.
    if proxy_url.starts_with("socks4://") {
        Ok(builder.dns_resolver(Arc::new(Ipv4OnlyResolver)))
    } else {
        Ok(builder)
    }
}

struct Ipv4OnlyResolver;

impl reqwest::dns::Resolve for Ipv4OnlyResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        Box::pin(async move {
            let addrs = tokio::net::lookup_host((name.as_str(), 0)).await?;
            let v4: Vec<std::net::SocketAddr> = addrs.filter(|a| a.is_ipv4()).collect();
            if v4.is_empty() {
                return Err(format!("{} has no IPv4 address for SOCKS4", name.as_str()).into());
            }
            Ok(Box::new(v4.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// GitHub "blob" links (what you get copying the address bar on a file page) return the
/// HTML page that displays the file, which contains no proxies. Rewrites
/// `https://github.com/<owner>/<repo>/blob/<ref>/<path>` (or `/raw/`) to the raw file URL.
/// Any other URL is returned trimmed and unchanged.
pub fn to_raw_list_url(url: &str) -> String {
    let trimmed = url.trim();
    if let Ok(parsed) = url::Url::parse(trimmed) {
        if matches!(
            parsed.host_str(),
            Some("github.com") | Some("www.github.com")
        ) {
            let segs: Vec<&str> = parsed.path().trim_start_matches('/').split('/').collect();
            if segs.len() >= 5 && matches!(segs[2], "blob" | "raw") {
                return format!(
                    "https://raw.githubusercontent.com/{}/{}/{}",
                    segs[0],
                    segs[1],
                    segs[3..].join("/")
                );
            }
        }
    }
    trimmed.to_string()
}

/// Fetches a remote proxy list URL and normalizes every entry with the inferred or chosen protocol.
pub async fn fetch_remote_proxy_list_with_hint(
    url: &str,
    hint: ProxyProtocolHint,
) -> Result<(Vec<String>, &'static str), String> {
    let raw_url = to_raw_list_url(url);
    let trimmed = raw_url.as_str();
    if trimmed.is_empty() {
        return Err("Enter a proxy list URL first.".into());
    }
    let client = build_http_client(None)?;
    let resp = client
        .get(trimmed)
        .send()
        .await
        .map_err(|e| format!("Failed to fetch proxy list: {e}"))?;

    if !resp.status().is_success() {
        return Err(format!("Proxy list server returned HTTP {}", resp.status()));
    }

    let text = resp
        .text()
        .await
        .map_err(|e| format!("Failed to read proxy list body: {e}"))?;

    let scheme = infer_scheme_from_url(trimmed, hint);
    let mut seen = HashSet::new();
    let mut proxies = Vec::new();
    for line in text.lines() {
        if let Some(norm) = normalize_proxy_url_with_scheme(line, scheme) {
            if seen.insert(norm.clone()) {
                proxies.push(norm);
            }
        }
    }

    if proxies.is_empty() {
        return Err("Remote proxy list contained no valid IP:Port or proxy URL entries".into());
    }
    Ok((proxies, scheme))
}

/// Concurrently probes proxies against MEGA's API host, supporting cancellation and live progress.
pub async fn batch_test_proxies(pool_arc: Arc<RwLock<SmartProxyPool>>) {
    let (urls, timeout_secs, stop_flag, tested_counter) = {
        let Ok(mut pool) = pool_arc.write() else {
            return;
        };
        if pool.testing {
            return;
        }
        pool.testing = true;
        pool.test_stop_flag.store(false, Ordering::Relaxed);
        pool.tested_count.store(0, Ordering::Relaxed);
        let urls: Vec<String> = pool.entries.iter().map(|e| e.url.clone()).collect();
        pool.test_total = urls.len();
        (
            urls,
            pool.timeout_seconds.max(2),
            Arc::clone(&pool.test_stop_flag),
            Arc::clone(&pool.tested_count),
        )
    };

    let sem = Arc::new(tokio::sync::Semaphore::new(128));
    let mut handles = Vec::with_capacity(urls.len());

    for url in urls {
        let sem = Arc::clone(&sem);
        let pool_inner = Arc::clone(&pool_arc);
        let stop = Arc::clone(&stop_flag);
        let counter = Arc::clone(&tested_counter);
        handles.push(tokio::spawn(async move {
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let _permit = sem.acquire().await;
            if stop.load(Ordering::Relaxed) {
                return;
            }
            let result = probe_single_proxy(&url, timeout_secs).await;
            counter.fetch_add(1, Ordering::Relaxed);
            if let Ok(mut pool) = pool_inner.write() {
                pool.mark_tested(&url, result);
            }
        }));
    }

    for h in handles {
        let _ = h.await;
    }

    if let Ok(mut pool) = pool_arc.write() {
        pool.sort_by_fastest();
        pool.testing = false;
        let working = pool.verified_working_count();
        let total = pool.entries.len();
        if working == 0 && total > 0 {
            pool.last_refresh_status = None;
            pool.last_refresh_error = Some(format!(
                "None of the {total} proxies reached MEGA. Try another list or a longer timeout."
            ));
        } else {
            pool.last_refresh_status = Some(format!(
                "{working} of {total} proxies reached MEGA. Downloads use the fastest first."
            ));
        }
    }
}

/// A few words for the pool list; the full chain from `error_chain` goes in the tooltip.
pub fn short_failure(reason: &str) -> String {
    let lower = reason.to_ascii_lowercase();
    let known = [
        ("509", "MEGA quota (509)"),
        ("timed out", "timed out"),
        ("deadline has elapsed", "timed out"),
        ("no route to host", "no route to host"),
        ("connection refused", "connection refused"),
        ("connection reset", "connection reset"),
        ("network is unreachable", "network unreachable"),
        ("ipv6 is not supported", "SOCKS4 cannot reach IPv6"),
        ("handshake", "handshake failed"),
        ("certificate", "TLS certificate error"),
        ("tls", "TLS error"),
        ("invalid proxy", "invalid proxy address"),
    ];
    for (needle, summary) in known {
        if lower.contains(needle) {
            return summary.to_string();
        }
    }
    // Unknown: the innermost cause is usually the informative part.
    let last = reason.rsplit(": ").next().unwrap_or(reason).trim();
    let mut s: String = last.chars().take(40).collect();
    if last.chars().count() > 40 {
        s.push_str("...");
    }
    s
}

/// reqwest's top-level message ("error sending request") hides the useful cause,
/// such as a SOCKS handshake rejection or TLS failure, which lives in `source()`.
fn error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut src = err.source();
    while let Some(cause) = src {
        out.push_str(": ");
        out.push_str(&cause.to_string());
        src = cause.source();
    }
    out
}

async fn probe_single_proxy(proxy_url: &str, timeout_secs: u64) -> Result<u64, String> {
    // MEGA answers this HEAD with a 301. That response already proves the proxy works;
    // following the redirect would add a second connection through the proxy and fail
    // slow-but-working free proxies on the timeout.
    let builder = Client::builder()
        .connect_timeout(Duration::from_secs(timeout_secs.max(1)))
        .user_agent("MegaRiver/0.2")
        .redirect(reqwest::redirect::Policy::none());
    let client = with_proxy(builder, proxy_url)?
        .build()
        .map_err(|e| format!("Failed to construct HTTP client: {e}"))?;
    let started = Instant::now();
    let resp = tokio::time::timeout(
        Duration::from_secs(timeout_secs),
        client.head("https://g.api.mega.co.nz/").send(),
    )
    .await
    .map_err(|_| format!("Timed out ({timeout_secs}s)"))?
    .map_err(|e| format!("Connect error: {}", error_chain(&e)))?;

    let ms = started.elapsed().as_millis() as u64;
    if resp.status().as_u16() == 509 {
        return Err("HTTP 509 quota".into());
    }
    Ok(ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_socks5_from_github_url_and_normalizes_plain_lines() {
        let url = "https://raw.githubusercontent.com/TheSpeedX/SOCKS-List/master/socks5.txt";
        let scheme = infer_scheme_from_url(url, ProxyProtocolHint::Auto);
        assert_eq!(scheme, "socks5h");
        assert_eq!(
            normalize_proxy_url_with_scheme("88.204.19.8:7080\r", scheme),
            Some("socks5h://88.204.19.8:7080".into())
        );

        let http_url = "https://raw.githubusercontent.com/TheSpeedX/PROXY-List/master/http.txt";
        assert_eq!(
            infer_scheme_from_url(http_url, ProxyProtocolHint::Auto),
            "http"
        );
        assert_eq!(
            infer_scheme_from_url(http_url, ProxyProtocolHint::Socks5),
            "socks5h"
        );

        let socks4_url = "https://raw.githubusercontent.com/TheSpeedX/SOCKS-List/master/socks4.txt";
        assert_eq!(
            infer_scheme_from_url(socks4_url, ProxyProtocolHint::Auto),
            "socks4"
        );
        assert_eq!(
            normalize_proxy_url_with_scheme("1.2.3.4:4145", "socks4"),
            Some("socks4://1.2.3.4:4145".into())
        );
        assert!(build_http_client(Some("socks4://1.2.3.4:4145")).is_ok());
    }

    #[test]
    fn summarizes_long_proxy_failures() {
        let long = "Connect error: error sending request for url (https://g.api.mega.co.nz/): client error (Connect): tunnel error: failed to create underlying connection: tcp connect error: No route to host (os error 113)";
        assert_eq!(short_failure(long), "no route to host");
        assert_eq!(short_failure("Timed out (5s)"), "timed out");
        assert_eq!(
            short_failure("Connect error: x: tcp connect error: deadline has elapsed"),
            "timed out"
        );
        assert_eq!(short_failure("weird: thing happened"), "thing happened");
    }

    #[test]
    fn rewrites_github_blob_links_to_raw_files() {
        assert_eq!(
            to_raw_list_url("https://github.com/TheSpeedX/PROXY-List/blob/master/http.txt"),
            "https://raw.githubusercontent.com/TheSpeedX/PROXY-List/master/http.txt"
        );
        assert_eq!(
            to_raw_list_url(" https://github.com/o/r/raw/main/lists/socks5.txt "),
            "https://raw.githubusercontent.com/o/r/main/lists/socks5.txt"
        );
        let raw = "https://raw.githubusercontent.com/TheSpeedX/SOCKS-List/master/socks5.txt";
        assert_eq!(to_raw_list_url(raw), raw);
        assert_eq!(
            to_raw_list_url("https://github.com/TheSpeedX/PROXY-List"),
            "https://github.com/TheSpeedX/PROXY-List"
        );
    }

    #[test]
    fn parses_megabasterd_auth_and_bare_remote_urls() {
        assert_eq!(
            normalize_proxy_url("192.168.1.5:8080"),
            Some("http://192.168.1.5:8080".into())
        );
        assert_eq!(
            normalize_proxy_url("192.168.1.5:8080:alice:s3cr3t"),
            Some("http://alice:s3cr3t@192.168.1.5:8080".into())
        );
        assert_eq!(
            normalize_proxy_url("socks5://127.0.0.1:1080"),
            Some("socks5h://127.0.0.1:1080".into())
        );
        assert_eq!(
            normalize_proxy_url(
                "https://raw.githubusercontent.com/TheSpeedX/SOCKS-List/master/socks5.txt"
            ),
            None
        );
    }

    #[test]
    fn rotates_and_skips_509_cooldown() {
        let cfg = SmartProxyConfig {
            enabled: true,
            force_smart_proxy: false,
            auto_rotate_on_509: true,
            timeout_seconds: 5,
            ban_time_seconds: 120,
            refresh_interval_minutes: 0,
            remote_list_url: String::new(),
            remote_sources: Vec::new(),
            manual_proxies: vec!["127.0.0.1:8080".into(), "socks5://127.0.0.1:1080".into()],
        };
        let mut pool = SmartProxyPool::from_config(&cfg);
        assert_eq!(pool.available_count(), 2);

        let first = pool.next_available().unwrap();
        assert_eq!(first, "http://127.0.0.1:8080");
        pool.mark_509(&first);
        assert_eq!(pool.available_count(), 1);

        let second = pool.next_available().unwrap();
        assert_eq!(second, "socks5h://127.0.0.1:1080");
        pool.mark_509(&second);
        assert!(pool.next_available().is_none());

        pool.reset_all_health();
        assert_eq!(pool.available_count(), 2);
    }

    #[tokio::test]
    #[ignore = "Live network verification against GitHub raw proxy list"]
    async fn fetches_real_github_socks5_list() {
        let url = "https://raw.githubusercontent.com/TheSpeedX/SOCKS-List/master/socks5.txt";
        let (list, scheme) = fetch_remote_proxy_list_with_hint(url, ProxyProtocolHint::Auto)
            .await
            .expect("should fetch socks5.txt");
        assert_eq!(scheme, "socks5h");
        assert!(
            list.len() > 100,
            "expected >100 proxies, got {}",
            list.len()
        );
        assert!(list.iter().all(|p| p.starts_with("socks5h://")));
        println!(
            "Fetched {} verified-format {} proxies from GitHub.",
            list.len(),
            scheme
        );
    }

    /// Fetches a real list with protocol auto-detection, probes every entry against MEGA,
    /// and checks that rotation hands out a verified proxy with the expected scheme.
    async fn live_list_reaches_mega(url: &str, expected_scheme: &str) {
        let (list, scheme) = fetch_remote_proxy_list_with_hint(url, ProxyProtocolHint::Auto)
            .await
            .unwrap_or_else(|e| panic!("fetch {url}: {e}"));
        assert_eq!(scheme, expected_scheme, "auto-detected scheme for {url}");
        let cfg = SmartProxyConfig {
            enabled: true,
            timeout_seconds: 6,
            ..Default::default()
        };
        let mut pool = SmartProxyPool::from_config(&cfg);
        pool.replace_proxies(list.iter().map(String::as_str), scheme);
        let total = pool.entries.len();
        let pool = Arc::new(RwLock::new(pool));

        let started = Instant::now();
        batch_test_proxies(Arc::clone(&pool)).await;
        let mut pool = pool.write().unwrap();
        let working = pool.verified_working_count();
        println!(
            "[{expected_scheme}] {working} of {total} proxies reached MEGA in {:.0}s",
            started.elapsed().as_secs_f32()
        );
        assert!(working > 0, "no proxy from {url} reached MEGA");
        let fastest_ms = pool.entries[0].latency_ms;
        let first = pool.next_available().expect("a verified proxy");
        assert!(
            first.starts_with(&format!("{expected_scheme}://")),
            "{first}"
        );
        println!("[{expected_scheme}] fastest: {first} ({fastest_ms:?} ms)");
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "Live network: probes TheSpeedX socks5.txt against MEGA"]
    async fn live_socks5_list_reaches_mega() {
        live_list_reaches_mega(
            "https://raw.githubusercontent.com/TheSpeedX/SOCKS-List/master/socks5.txt",
            "socks5h",
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "Live network: probes TheSpeedX socks4.txt against MEGA"]
    async fn live_socks4_list_reaches_mega() {
        live_list_reaches_mega(
            "https://raw.githubusercontent.com/TheSpeedX/SOCKS-List/master/socks4.txt",
            "socks4",
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "Live network: probes TheSpeedX http.txt against MEGA"]
    async fn live_http_list_reaches_mega() {
        live_list_reaches_mega(
            "https://raw.githubusercontent.com/TheSpeedX/SOCKS-List/master/http.txt",
            "http",
        )
        .await;
    }
}
