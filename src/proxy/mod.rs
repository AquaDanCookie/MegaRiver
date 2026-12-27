//! SmartProxy: the proxy list, how each proxy has performed, and which one to use next.

pub mod parse;
pub mod test;

pub use parse::{display_url, list_scheme, normalize_proxy_url_with_scheme, parse_list_line};

use crate::config::{ProxyProtocolHint, SmartProxyConfig};
use crate::services::quota::now;
use rand::seq::SliceRandom;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

pub const FOREVER: i64 = i64::MAX;
/// Measured speeds stop counting after this long.
const SPEED_LIFETIME: i64 = 300;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Block {
    #[default]
    None,
    /// Backing off after a connection problem.
    Cooldown,
    /// MEGA's quota for this exit address ran out.
    Quota,
    /// The proxy refused its credentials twice.
    Credentials,
    /// It failed a connectivity test.
    Test,
}

/// How a request through a proxy ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Completed {
        bytes: u64,
        millis: u64,
    },
    /// Timed out or dropped mid-way.
    Dropped,
    /// DNS failure, refused connection or refused tunnel.
    Unavailable,
    /// HTTP 407.
    CredentialsRejected,
    Quota(i64),
    /// MEGA answered with an error that isn't the proxy's fault.
    Service,
    Cancelled,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProxyStats {
    pub successes: u64,
    pub failures: u64,
    /// The last 16 connection results, newest in bit 0.
    recent: u16,
    observations: u32,
    pub verified: bool,
    pub speed_bps: u64,
    speed_at: i64,
    pub blocked_until: i64,
    pub block: Block,
    streak: u32,
    credentials_refused: bool,
    pub latency_ms: Option<u64>,
    pub last_checked: Option<i64>,
    pub last_error: Option<String>,
    pub test_failed: bool,
}

impl ProxyStats {
    fn observe(&mut self, ok: bool) {
        self.recent = (self.recent << 1) | ok as u16;
        self.observations = (self.observations + 1).min(16);
    }

    pub fn is_blocked(&self, now: i64) -> bool {
        self.blocked_until > now
    }

    /// 0 to 100: reliability (60), measured speed (30) and confirmed successes (10).
    pub fn score(&self, now: i64, sharing: u64) -> u32 {
        if !self.verified || self.is_blocked(now) || self.observations == 0 {
            return 0;
        }
        let good = self.recent.count_ones();
        let reliability = 60 * good / self.observations;
        let rate = if now - self.speed_at < SPEED_LIFETIME {
            self.speed_bps / (sharing + 1)
        } else {
            0
        };
        let scale = rate + 512 * 1024;
        let speed = ((30 * rate + scale / 2) / scale) as u32;
        reliability + good.min(10) + speed
    }

    /// One star per 20 points, rounded up. `None` for proxies that were never tried.
    pub fn stars(&self, now: i64) -> Option<u32> {
        match self.score(now, 0) {
            0 => None,
            s => Some(s.div_ceil(20).min(5)),
        }
    }

    fn record(&mut self, outcome: Outcome, now: i64, max_block: i64) {
        match outcome {
            Outcome::Completed { bytes, millis } => {
                self.successes += 1;
                if self.is_blocked(now) {
                    return;
                }
                self.observe(true);
                self.verified = true;
                self.test_failed = false;
                self.credentials_refused = false;
                self.streak = 0;
                self.block = Block::None;
                self.last_error = None;
                // Small tails mostly measure connection setup.
                if bytes >= 64 * 1024 && millis > 0 {
                    let rate = bytes * 1000 / millis;
                    let fresh = self.speed_bps > 0 && now - self.speed_at < SPEED_LIFETIME;
                    self.speed_bps = if fresh {
                        (3 * self.speed_bps + rate) / 4
                    } else {
                        rate
                    };
                    self.speed_at = now;
                }
            }
            Outcome::Dropped | Outcome::Unavailable | Outcome::CredentialsRejected => {
                self.failures += 1;
                self.verified = false;
                self.speed_bps = 0;
                // Parallel failures of one incident count once.
                if self.is_blocked(now) {
                    return;
                }
                self.observe(false);
                let refused = outcome == Outcome::CredentialsRejected;
                if refused && self.credentials_refused {
                    self.block = Block::Credentials;
                    self.blocked_until = FOREVER;
                    return;
                }
                self.credentials_refused = refused;
                let delay = if outcome == Outcome::Dropped {
                    let first = if self.successes > 0 { 10 } else { 30 };
                    (first << self.streak).min(max_block)
                } else {
                    max_block
                };
                self.streak = (self.streak + 1).min(9);
                self.block = Block::Cooldown;
                self.blocked_until = now + delay;
            }
            Outcome::Quota(seconds) => {
                let until = now + seconds.max(60);
                if self.blocked_until < until {
                    self.block = Block::Quota;
                    self.blocked_until = until;
                }
            }
            Outcome::Service | Outcome::Cancelled => {}
        }
    }

    fn unblock(&mut self) {
        self.block = Block::None;
        self.blocked_until = 0;
        self.streak = 0;
        self.credentials_refused = false;
    }
}

#[derive(Debug, Clone)]
pub struct ProxyEntry {
    pub url: String,
    pub stats: ProxyStats,
    pub active: u64,
}

/// What is saved between runs.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SavedPool {
    stats: HashMap<String, ProxyStats>,
    /// Last good contents of each remote list.
    lists: HashMap<String, Vec<String>>,
}

#[derive(Default)]
pub struct SmartProxyPool {
    pub cfg: SmartProxyConfig,
    pub entries: Vec<ProxyEntry>,
    index: HashMap<String, usize>,
    lists: HashMap<String, Vec<String>>,
    /// Stats of proxies that are not in the current list, in case they come back.
    parked: HashMap<String, ProxyStats>,
    pub refreshing: bool,
    pub last_refresh: Option<i64>,
    pub status: Option<String>,
    pub error: Option<String>,
    pub test: test::TestState,
    dirty: bool,
}

impl SmartProxyPool {
    pub fn new(cfg: &SmartProxyConfig, saved: SavedPool) -> Self {
        let mut pool = Self {
            cfg: cfg.clone(),
            lists: saved.lists,
            parked: saved.stats,
            ..Default::default()
        };
        pool.rebuild();
        pool
    }

    pub fn configure(&mut self, cfg: &SmartProxyConfig) {
        self.cfg = cfg.clone();
    }

    /// Rebuilds the list from the manual entries and every saved list. Manual entries win
    /// over the same address in a list, and results are kept for unchanged proxies.
    pub fn rebuild(&mut self) {
        let active: HashMap<String, u64> = self
            .entries
            .drain(..)
            .map(|e| {
                self.parked.insert(e.url.clone(), e.stats);
                (e.url, e.active)
            })
            .collect();
        let mut seen = HashSet::new();
        let mut urls = Vec::new();
        for line in &self.cfg.manual_proxies {
            urls.extend(normalize_proxy_url_with_scheme(line, "http"));
        }
        let sources: Vec<String> = self
            .cfg
            .remote_sources
            .iter()
            .map(|s| s.url.clone())
            .collect();
        self.lists.retain(|url, _| sources.contains(url));
        for source in &sources {
            urls.extend(self.lists.get(source).into_iter().flatten().cloned());
        }
        // A list that rotates a blocked proxy out must not silently unblock it later.
        if !sources.is_empty() {
            urls.extend(
                self.parked
                    .iter()
                    .filter(|(_, s)| s.blocked_until == FOREVER)
                    .map(|(u, _)| u.clone()),
            );
        }
        for url in urls {
            if seen.insert(display_url(&url)) {
                let stats = self.parked.remove(&url).unwrap_or_default();
                let active = active.get(&url).copied().unwrap_or(0);
                self.entries.push(ProxyEntry { url, stats, active });
            }
        }
        self.reindex();
        self.dirty = true;
    }

    fn reindex(&mut self) {
        self.index = self
            .entries
            .iter()
            .enumerate()
            .map(|(i, e)| (e.url.clone(), i))
            .collect();
    }

    pub fn set_list(&mut self, source: &str, proxies: Vec<String>) {
        self.lists.insert(source.to_string(), proxies);
    }

    pub fn list_len(&self, source: &str) -> usize {
        self.lists.get(source).map_or(0, Vec::len)
    }

    pub fn get(&self, url: &str) -> Option<&ProxyEntry> {
        self.entries.get(*self.index.get(url)?)
    }

    fn get_mut(&mut self, url: &str) -> Option<&mut ProxyEntry> {
        let i = *self.index.get(url)?;
        self.dirty = true;
        self.entries.get_mut(i)
    }

    /// Reserves the best proxy that is free right now. Idle proxies come first, ranked by
    /// score; a proven busy one is shared only when nothing idle is left.
    pub fn acquire(&mut self, avoid: Option<&str>) -> Option<String> {
        let now = now();
        let usable: Vec<usize> = (0..self.entries.len())
            .filter(|&i| {
                let e = &self.entries[i];
                !e.stats.is_blocked(now) && Some(e.url.as_str()) != avoid
            })
            .collect();
        let rank = |i: &usize| {
            let e = &self.entries[*i];
            e.stats.score(now, e.active)
        };
        let idle: Vec<usize> = usable
            .iter()
            .copied()
            .filter(|&i| self.entries[i].active == 0)
            .collect();
        let best = idle.iter().map(rank).max();
        let chosen = match best {
            Some(best) => {
                let equal: Vec<usize> = idle.into_iter().filter(|i| rank(i) == best).collect();
                if self.cfg.random_order {
                    equal.choose(&mut rand::thread_rng()).copied()
                } else {
                    equal.first().copied()
                }
            }
            None => usable
                .into_iter()
                .filter(|&i| self.entries[i].stats.verified)
                .max_by_key(|i| (rank(i), std::cmp::Reverse(self.entries[*i].active))),
        }?;
        self.entries[chosen].active += 1;
        Some(self.entries[chosen].url.clone())
    }

    pub fn release(&mut self, url: &str, outcome: Outcome) {
        let max_block = self.cfg.ban_time_seconds.clamp(1, 3600) as i64;
        if let Some(e) = self.get_mut(url) {
            e.active = e.active.saturating_sub(1);
            e.stats.record(outcome, now(), max_block);
        }
    }

    /// Records a finished block while keeping the reservation.
    pub fn report(&mut self, url: &str, outcome: Outcome) {
        if let Some(e) = self.get_mut(url) {
            e.active += 1;
        }
        self.release(url, outcome);
    }

    pub fn has_idle_spare(&self) -> bool {
        let now = now();
        self.entries
            .iter()
            .any(|e| e.active == 0 && !e.stats.is_blocked(now))
    }

    /// When the first timed block ends, if every proxy is blocked right now.
    pub fn next_ready(&self) -> Option<i64> {
        self.entries
            .iter()
            .map(|e| e.stats.blocked_until)
            .filter(|t| *t != FOREVER)
            .min()
    }

    pub fn note_error(&mut self, url: &str, text: &str) {
        if let Some(e) = self.get_mut(url) {
            e.stats.last_error = Some(text.to_string());
        }
    }

    pub fn finish_test(&mut self, url: &str, result: Result<u64, (Outcome, String)>) {
        let max_block = self.cfg.ban_time_seconds.clamp(1, 3600) as i64;
        let block_failures = self.cfg.block_failed_tests;
        let Some(e) = self.get_mut(url) else {
            return;
        };
        let now = now();
        let stats = &mut e.stats;
        stats.last_checked = Some(now);
        match result {
            Ok(ms) => {
                stats.unblock();
                stats.latency_ms = Some(ms);
                stats.record(
                    Outcome::Completed {
                        bytes: 0,
                        millis: ms,
                    },
                    now,
                    max_block,
                );
            }
            Err((outcome, text)) => {
                stats.unblock();
                stats.record(outcome, now, max_block);
                stats.verified = false;
                stats.test_failed = true;
                stats.latency_ms = None;
                stats.last_error = Some(text);
                if block_failures {
                    stats.block = Block::Test;
                    stats.blocked_until = FOREVER;
                }
            }
        }
    }

    pub fn unblock(&mut self, url: &str) {
        if let Some(e) = self.get_mut(url) {
            e.stats.unblock();
        }
    }

    pub fn unblock_all(&mut self) {
        self.entries.iter_mut().for_each(|e| e.stats.unblock());
        self.dirty = true;
    }

    /// Clears scores, statistics and test results. Blocks from tests and running waits stay.
    pub fn reset_ranking(&mut self) {
        let now = now();
        for e in &mut self.entries {
            let old = std::mem::take(&mut e.stats);
            if old.is_blocked(now) && old.block != Block::Credentials {
                e.stats.block = old.block;
                e.stats.blocked_until = old.blocked_until;
                e.stats.test_failed = old.block == Block::Test;
                e.stats.last_error = old.last_error;
            }
        }
        self.dirty = true;
    }

    /// Removes a proxy from the list. Entries that came from a remote list return at the
    /// next refresh.
    pub fn remove(&mut self, urls: &HashSet<String>) {
        self.entries.retain(|e| !urls.contains(&e.url));
        self.parked.retain(|u, _| !urls.contains(u));
        for list in self.lists.values_mut() {
            list.retain(|u| !urls.contains(u));
        }
        self.reindex();
        self.dirty = true;
    }

    pub fn failed_urls(&self) -> HashSet<String> {
        self.entries
            .iter()
            .filter(|e| e.stats.test_failed || e.stats.blocked_until == FOREVER)
            .map(|e| e.url.clone())
            .collect()
    }

    pub fn available_count(&self) -> usize {
        let now = now();
        let free = |e: &&ProxyEntry| !e.stats.is_blocked(now);
        self.entries.iter().filter(free).count()
    }

    pub fn blocked_count(&self) -> usize {
        self.entries.len() - self.available_count()
    }

    pub fn working(&self) -> impl Iterator<Item = &ProxyEntry> {
        let now = now();
        self.entries
            .iter()
            .filter(move |e| e.stats.verified && !e.stats.is_blocked(now))
    }

    /// Addresses only: exports never contain credentials.
    pub fn export(&self, working_only: bool) -> String {
        let lines: Vec<String> = if working_only {
            self.working().map(|e| display_url(&e.url)).collect()
        } else {
            self.entries.iter().map(|e| display_url(&e.url)).collect()
        };
        lines.join("\n") + "\n"
    }

    pub fn take_changes(&mut self) -> Option<SavedPool> {
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        let mut stats: HashMap<String, ProxyStats> = self
            .entries
            .iter()
            .filter(|e| e.stats != ProxyStats::default())
            .map(|e| (e.url.clone(), e.stats.clone()))
            .collect();
        stats.extend(
            self.parked
                .iter()
                .filter(|(_, s)| s.successes > 0 || s.blocked_until == FOREVER)
                .take(20_000)
                .map(|(u, s)| (u.clone(), s.clone())),
        );
        Some(SavedPool {
            stats,
            lists: self.lists.clone(),
        })
    }
}

const USER_AGENT: &str = concat!("MegaRiver/", env!("CARGO_PKG_VERSION"));

pub fn build_http_client(proxy_url: Option<&str>) -> Result<Client, String> {
    build(proxy_url, 20, None)
}

/// Client for one download slot. It is kept for every block the slot fetches, so the
/// connection stays open between them. A stalled transfer fails after 30 seconds without
/// data rather than hanging the slot.
pub fn build_download_client(proxy_url: Option<&str>, connect_secs: u64) -> Result<Client, String> {
    build(proxy_url, connect_secs, Some(Duration::from_secs(30)))
}

fn build(proxy_url: Option<&str>, connect: u64, read: Option<Duration>) -> Result<Client, String> {
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(connect.max(1)))
        .tcp_nodelay(true)
        // Only the proxies configured in the app apply, never the environment's.
        .no_proxy()
        .user_agent(USER_AGENT);
    if let Some(t) = read {
        // One connection per slot: HTTP/2 would fold the slots into a single stream.
        builder = builder.read_timeout(t).http1_only();
    }
    if let Some(p) = proxy_url {
        builder = with_proxy(builder, p)?;
    }
    builder
        .build()
        .map_err(|e| format!("Failed to construct HTTP client: {e}"))
}

pub(crate) fn with_proxy(
    builder: reqwest::ClientBuilder,
    proxy_url: &str,
) -> Result<reqwest::ClientBuilder, String> {
    let proxy = reqwest::Proxy::all(proxy_url)
        .map_err(|_| format!("Invalid proxy address {}", display_url(proxy_url)))?;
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

/// Downloads a proxy list and normalizes every entry.
pub async fn fetch_proxy_list(
    client: &Client,
    url: &str,
    hint: ProxyProtocolHint,
) -> Result<Vec<String>, String> {
    const MAX_LIST: usize = 16 * 1024 * 1024;
    let mut resp = client
        .get(url)
        .timeout(Duration::from_secs(60))
        .send()
        .await
        .map_err(|e| format!("could not be downloaded: {}", error_chain(&e.without_url())))?;
    if !resp.status().is_success() {
        return Err(format!("the server returned HTTP {}", resp.status()));
    }
    let mut body = Vec::new();
    while let Some(part) = resp
        .chunk()
        .await
        .map_err(|e| e.without_url().to_string())?
    {
        body.extend_from_slice(&part);
        if body.len() > MAX_LIST {
            return Err("the list is larger than 16 MB".into());
        }
    }
    let scheme = list_scheme(url, hint);
    let mut seen = HashSet::new();
    let proxies: Vec<String> = String::from_utf8_lossy(&body)
        .trim_start_matches('\u{feff}')
        .lines()
        .filter_map(|line| normalize_proxy_url_with_scheme(line, scheme))
        .filter(|p| seen.insert(display_url(p)))
        .collect();
    if proxies.is_empty() {
        return Err("it contains no proxies".into());
    }
    Ok(proxies)
}

/// A few words for the list; the full reason goes in the tooltip.
pub fn short_failure(reason: &str) -> String {
    let lower = reason.to_ascii_lowercase();
    let known = [
        ("509", "MEGA quota (509)"),
        ("407", "login refused (407)"),
        ("proxy authentication required", "login refused (407)"),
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
        ("unsuccessful", "tunnel refused"),
        ("invalid proxy", "invalid address"),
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

/// Sorts a failed request into who caused it.
pub fn classify_error(text: &str) -> Outcome {
    let lower = text.to_ascii_lowercase();
    if lower.contains("proxy authentication required") || lower.contains("407") {
        Outcome::CredentialsRejected
    } else if [
        "refused",
        "unsuccessful",
        "dns error",
        "failed to lookup",
        "no route",
        "invalid proxy",
    ]
    .iter()
    .any(|s| lower.contains(s))
    {
        Outcome::Unavailable
    } else {
        Outcome::Dropped
    }
}

/// reqwest's top-level message ("error sending request") hides the useful cause,
/// such as a SOCKS handshake rejection or TLS failure, which lives in `source()`.
pub fn error_chain(err: &dyn std::error::Error) -> String {
    let mut out = err.to_string();
    let mut src = err.source();
    while let Some(cause) = src {
        out.push_str(": ");
        out.push_str(&cause.to_string());
        src = cause.source();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pool(lines: &[&str]) -> SmartProxyPool {
        let cfg = SmartProxyConfig {
            enabled: true,
            manual_proxies: lines.iter().map(|s| s.to_string()).collect(),
            ..Default::default()
        };
        SmartProxyPool::new(&cfg, SavedPool::default())
    }

    const GOOD: Outcome = Outcome::Completed {
        bytes: 8 << 20,
        millis: 1000,
    };

    #[test]
    fn summarizes_long_proxy_failures() {
        let long = "Connect error: error sending request for url (https://g.api.mega.co.nz/): client error (Connect): tunnel error: failed to create underlying connection: tcp connect error: No route to host (os error 113)";
        assert_eq!(short_failure(long), "no route to host");
        assert_eq!(short_failure("Timed out (5s)"), "timed out");
        assert_eq!(short_failure("weird: thing happened"), "thing happened");
        assert_eq!(classify_error(long), Outcome::Unavailable);
        assert_eq!(classify_error("operation timed out"), Outcome::Dropped);
    }

    #[test]
    fn proven_fast_proxies_go_first_and_busy_ones_are_shared_last() {
        let mut p = pool(&["10.0.0.1:80", "10.0.0.2:80", "10.0.0.3:80"]);
        let (a, b, c) = (
            "http://10.0.0.1:80",
            "http://10.0.0.2:80",
            "http://10.0.0.3:80",
        );
        assert_eq!(p.acquire(None).as_deref(), Some(a));
        p.release(a, Outcome::Dropped);
        p.report(c, GOOD);
        p.release(c, Outcome::Cancelled);
        assert_eq!(p.acquire(None).as_deref(), Some(c));
        assert_eq!(p.acquire(None).as_deref(), Some(b));
        // a cools down, b is busy and unproven, so the proven one is shared.
        assert_eq!(p.acquire(None).as_deref(), Some(c));
        assert_eq!(p.get(c).unwrap().active, 2);
        assert_eq!(p.acquire(Some(c)), None);
        assert!(p.get(c).unwrap().stats.stars(now()).unwrap() >= 4);
    }

    #[test]
    fn waits_double_and_credentials_suspend_after_two_refusals() {
        let mut s = ProxyStats::default();
        s.record(Outcome::Dropped, 100, 300);
        assert_eq!(s.blocked_until, 130);
        // A second failure of the same incident changes nothing.
        s.record(Outcome::Dropped, 101, 300);
        assert_eq!(s.blocked_until, 130);
        s.record(Outcome::Dropped, 130, 300);
        assert_eq!(s.blocked_until, 190);
        s.record(Outcome::Unavailable, 200, 300);
        assert_eq!(s.blocked_until, 500);

        let mut s = ProxyStats::default();
        s.record(Outcome::CredentialsRejected, 0, 300);
        assert_eq!(s.blocked_until, 300);
        s.record(Outcome::CredentialsRejected, 300, 300);
        assert_eq!((s.block, s.blocked_until), (Block::Credentials, FOREVER));
    }

    #[test]
    fn failed_tests_block_until_a_test_passes() {
        let mut p = pool(&["10.0.0.1:80"]);
        let url = "http://10.0.0.1:80";
        p.finish_test(url, Err((Outcome::Dropped, "timed out".into())));
        assert_eq!(p.acquire(None), None);
        assert_eq!(p.next_ready(), None);
        p.reset_ranking();
        assert_eq!(p.blocked_count(), 1);
        p.finish_test(url, Ok(80));
        assert_eq!(p.acquire(None).as_deref(), Some(url));
        assert_eq!(p.export(true), "http://10.0.0.1:80\n");
    }

    #[test]
    fn results_and_blocks_survive_list_changes_and_restarts() {
        let source = crate::config::RemoteProxySource {
            url: "https://example.org/l.txt".into(),
            protocol: ProxyProtocolHint::Auto,
            last_loaded_count: 0,
        };
        let mut p = pool(&["user:pw@10.0.0.1:80"]);
        p.cfg.remote_sources.push(source.clone());
        p.set_list(
            &source.url,
            vec!["http://10.0.0.1:80".into(), "http://10.0.0.2:80".into()],
        );
        p.rebuild();
        assert_eq!(
            p.entries.len(),
            2,
            "the manual entry wins over the same address"
        );
        p.finish_test(
            "http://10.0.0.2:80",
            Err((Outcome::Unavailable, "refused".into())),
        );
        p.set_list(&source.url, vec!["http://10.0.0.3:80".into()]);
        p.rebuild();
        assert!(p.get("http://10.0.0.2:80").unwrap().stats.is_blocked(now()));

        let saved = serde_json::to_vec(&p.take_changes().unwrap()).unwrap();
        let p2 = SmartProxyPool::new(&p.cfg, serde_json::from_slice(&saved).unwrap());
        assert_eq!(p2.entries.len(), 3);
        assert_eq!(p2.blocked_count(), 1);
        assert!(!p2.export(false).contains("pw"));
    }
}
