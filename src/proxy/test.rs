//! Checks proxies against MEGA: a real 256-byte download when an account is available,
//! otherwise a plain HTTPS request.

use super::{classify_error, display_url, error_chain, short_failure, with_proxy, Outcome};
use crate::config::ProxyScope;
use crate::mega::account::NewFile;
use crate::mega::api::Api;
use crate::mega::crypto::{apply_file_ctr, chunk_mac, meta_mac, MegaFileKey};
use crate::services::accounts::OpenAccount;
use crate::services::log::Area;
use crate::services::quota::now;
use crate::services::Core;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const SIZE: usize = 256;

#[derive(Default)]
pub struct TestState {
    pub running: bool,
    /// Proxies being checked right now, by URL.
    pub total: usize,
    pub done: Arc<AtomicUsize>,
    pub stop: Arc<AtomicBool>,
    pub download_check: bool,
}

/// Public file every proxy fetches during one run.
struct Sample {
    public: String,
    handle: String,
    cipher: Vec<u8>,
    account: Arc<OpenAccount>,
}

type Checked = Result<u64, (Outcome, String)>;

impl Core {
    /// An account that can hold the test file: a connected one, else any with a login.
    fn test_account(&self) -> Option<String> {
        let list = self.accounts.list.read().unwrap();
        list.iter()
            .find(|a| self.accounts.connected(&a.email).is_some())
            .or_else(|| {
                list.iter()
                    .find(|a| a.password.is_some() || a.session.is_some())
            })
            .map(|a| a.email.clone())
    }

    pub fn can_test_downloads(&self) -> bool {
        self.test_account().is_some()
    }

    async fn make_sample(self: &Arc<Self>) -> Result<Sample, String> {
        let email = self.test_account().ok_or("No account is available")?;
        let account = self.with_account(&email).await?;
        let plain: Vec<u8> = (0..SIZE).map(|_| rand::random()).collect();
        let mut key = MegaFileKey::random();
        key.meta_mac = meta_mac(&key.aes_key, [chunk_mac(&key, &plain)].iter());
        let mut cipher = plain;
        apply_file_ctr(&key, 0, &mut cipher);
        let session = &account.session;
        let target = session
            .api
            .call(serde_json::json!({ "a": "u", "s": SIZE, "ssl": 2 }))
            .await?;
        let url = target["p"].as_str().ok_or("MEGA gave no upload address")?;
        let token = session
            .api
            .http
            .post(format!("{url}/0"))
            .timeout(Duration::from_secs(30))
            .body(cipher.clone())
            .send()
            .await
            .map_err(|e| e.without_url().to_string())?
            .text()
            .await
            .map_err(|e| e.without_url().to_string())?;
        let name = format!("smart_proxy_test_do_not_remove_{}", uuid::Uuid::new_v4());
        let root = account.drive.read().unwrap().root.clone();
        let new = NewFile {
            name: &name,
            token: token.trim(),
            key: &key,
            fingerprint: None,
        };
        let handle = session
            .publish(&account.drive, &root, new, SIZE as u64)
            .await?;
        let link = session.create_link(&account.drive, &handle).await;
        let public = link.as_ref().ok().and_then(|_| {
            let tree = account.drive.read().unwrap();
            tree.nodes.get(&handle)?.public.clone()
        });
        match public {
            Some(public) => Ok(Sample {
                public,
                handle,
                cipher,
                account: Arc::clone(&account),
            }),
            None => {
                let _ = session.delete(&account.drive, &handle).await;
                Err(link.err().unwrap_or_else(|| "MEGA gave no link".into()))
            }
        }
    }

    /// Tests the given proxies, or the whole list. Skips blocked ones unless configured
    /// otherwise; a single proxy is always tested.
    pub async fn test_proxies(self: Arc<Self>, only: Option<String>, https_only: bool) {
        let (urls, stop, done, timeout, parallel) = {
            let mut pool = self.proxies.write().unwrap();
            if pool.test.running {
                return;
            }
            let now = now();
            let urls: Vec<String> = match &only {
                Some(u) => vec![u.clone()],
                None => pool
                    .entries
                    .iter()
                    .filter(|e| {
                        // A running quota wait can't be shortened by asking again.
                        let quota = e.stats.block == super::Block::Quota;
                        !e.stats.is_blocked(now) || (pool.cfg.test_blocked && !quota)
                    })
                    .map(|e| e.url.clone())
                    .collect(),
            };
            if urls.is_empty() {
                pool.status =
                    Some("Nothing to test: every proxy is blocked or waiting".to_string());
                return;
            }
            pool.test = TestState {
                running: true,
                total: urls.len(),
                download_check: !https_only,
                ..Default::default()
            };
            pool.error = None;
            (
                urls,
                Arc::clone(&pool.test.stop),
                Arc::clone(&pool.test.done),
                Duration::from_secs(pool.cfg.timeout_seconds.clamp(1, 120)),
                pool.cfg.parallel_tests.clamp(1, 100),
            )
        };
        let total = urls.len();
        let sample = if https_only {
            None
        } else {
            match self.make_sample().await {
                Ok(s) => Some(Arc::new(s)),
                Err(e) => {
                    let mut pool = self.proxies.write().unwrap();
                    pool.test.running = false;
                    pool.error = Some(format!(
                        "The test file could not be created, so no proxy was tested: {e}"
                    ));
                    drop(pool);
                    self.repaint();
                    return;
                }
            }
        };
        self.add_log(Area::Proxy, format!("Testing {total} proxies"));

        let gate = Arc::new(tokio::sync::Semaphore::new(parallel));
        let mut tasks = tokio::task::JoinSet::new();
        for (n, url) in urls.into_iter().enumerate() {
            let permit = Arc::clone(&gate).acquire_owned().await;
            if stop.load(Ordering::Relaxed) {
                break;
            }
            let (core, sample, stop, done) = (
                Arc::clone(&self),
                sample.clone(),
                Arc::clone(&stop),
                Arc::clone(&done),
            );
            tasks.spawn(async move {
                let _permit = permit;
                let check = async {
                    let limited = tokio::time::timeout(
                        timeout,
                        probe(&core, &url, sample.as_deref(), timeout),
                    );
                    limited.await.unwrap_or_else(|_| {
                        let text = format!("Timed out after {}s", timeout.as_secs());
                        Err((Outcome::Dropped, text))
                    })
                };
                let stopped = async {
                    while !stop.load(Ordering::Relaxed) {
                        tokio::time::sleep(Duration::from_millis(100)).await;
                    }
                };
                // An interrupted check says nothing about the proxy.
                let result = tokio::select! {
                    r = check => r,
                    _ = stopped => return,
                };
                core.add_log(
                    Area::Proxy,
                    match &result {
                        Ok(ms) => format!("Proxy {}: passed in {ms} ms", n + 1),
                        Err((_, e)) => format!("Proxy {}: {}", n + 1, short_failure(e)),
                    },
                );
                core.proxies.write().unwrap().finish_test(&url, result);
                done.fetch_add(1, Ordering::Relaxed);
                core.repaint();
            });
        }
        while tasks.join_next().await.is_some() {}

        let mut warning = None;
        if let Some(s) = sample {
            let session = &s.account.session;
            let _ = session.revoke_link(&s.account.drive, &s.handle).await;
            if session.delete(&s.account.drive, &s.handle).await.is_err() {
                warning = Some(
                    "The 256-byte test file could not be removed from your drive. Its name starts with smart_proxy_test_do_not_remove"
                        .to_string(),
                );
            }
        }
        let mut pool = self.proxies.write().unwrap();
        pool.test.running = false;
        let tested = done.load(Ordering::Relaxed);
        pool.status = Some(match &only {
            Some(url) => match pool.get(url).map(|e| e.stats.test_failed) {
                Some(false) => format!("{} works", display_url(url)),
                _ => format!("{} failed the test", display_url(url)),
            },
            None => format!(
                "{tested} of {total} tested, {} working",
                pool.working().count()
            ),
        });
        pool.error = warning;
        drop(pool);
        self.repaint();
        self.wake();
    }
}

async fn probe(core: &Core, proxy: &str, sample: Option<&Sample>, timeout: Duration) -> Checked {
    let failed = |e: reqwest::Error| {
        let text = error_chain(&e.without_url());
        (classify_error(&text), text)
    };
    // MEGA answers the plain check with a redirect. That already proves the proxy works;
    // following it would open a second connection and fail slow proxies on the timeout.
    let builder = reqwest::Client::builder()
        .no_proxy()
        .connect_timeout(timeout)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(super::USER_AGENT);
    let client = with_proxy(builder, proxy)
        .and_then(|b| b.build().map_err(|e| e.to_string()))
        .map_err(|e| (Outcome::Unavailable, e))?;
    let started = Instant::now();
    let Some(sample) = sample else {
        let resp = client
            .head(format!("{}/", core.api_base))
            .send()
            .await
            .map_err(failed)?;
        return match resp.status().as_u16() {
            509 => Err((Outcome::Quota(3600), "HTTP 509 quota".into())),
            _ => Ok(started.elapsed().as_millis() as u64),
        };
    };
    let api = Api::new(client.clone()).with_base(&core.api_base);
    let reply = api
        .call(serde_json::json!({ "a": "g", "g": 1, "ssl": 2, "p": sample.public }))
        .await
        .map_err(|e| {
            let text = e.to_string();
            let outcome = match e {
                crate::mega::api::ApiError::Network(_) => classify_error(&text),
                _ => Outcome::Service,
            };
            (outcome, text)
        })?;
    let url = reply["g"].as_str().ok_or((
        Outcome::Service,
        "MEGA gave no download address".to_string(),
    ))?;
    let resp = client
        .get(format!("{url}/0-{}", SIZE - 1))
        .send()
        .await
        .map_err(failed)?;
    match resp.status().as_u16() {
        200 | 206 => {}
        509 => return Err((Outcome::Quota(3600), "HTTP 509 quota".into())),
        s => return Err((Outcome::Service, format!("MEGA storage returned HTTP {s}"))),
    }
    let data = resp.bytes().await.map_err(failed)?;
    if data != sample.cipher {
        return Err((
            Outcome::Dropped,
            "The proxy changed the downloaded data".into(),
        ));
    }
    Ok(started.elapsed().as_millis() as u64)
}

impl Core {
    /// Checks HTTPS access to mega.nz through one address without saving anything.
    pub async fn test_general_proxy(&self, url: &str) -> Result<u64, String> {
        let timeout = Duration::from_secs(self.cfg().smart_proxy.timeout_seconds.clamp(1, 120));
        match tokio::time::timeout(timeout, probe(self, url, None, timeout)).await {
            Ok(Ok(ms)) => Ok(ms),
            Ok(Err((_, e))) => Err(short_failure(&e)),
            Err(_) => Err("timed out".into()),
        }
    }

    /// Names of the app's parts that currently use the general proxy.
    pub fn proxy_scopes_in_use(&self) -> Vec<&'static str> {
        let p = &self.cfg().general_proxy;
        [
            ("Downloads", ProxyScope::Downloads),
            ("Uploads", ProxyScope::Uploads),
            ("Accounts", ProxyScope::Accounts),
            ("Streaming", ProxyScope::Streaming),
            ("Everything else", ProxyScope::Misc),
        ]
        .into_iter()
        .filter(|(_, s)| p.url_for(*s).is_some())
        .map(|(n, _)| n)
        .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::mega::fake::{FakeMega, EMAIL, PASSWORD};
    use crate::proxy::Block;
    use crate::services::Core;
    use std::sync::Arc;
    use tokio::io::{copy_bidirectional, AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream};

    /// Forwards plain HTTP requests the way an HTTP proxy does.
    async fn forward_proxy() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut client, _)) = listener.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let n = client.read(&mut buf).await.unwrap_or(0);
                    let text = String::from_utf8_lossy(&buf[..n]).to_string();
                    let Some(target) = text.split_whitespace().nth(1) else {
                        return;
                    };
                    let rest = target.trim_start_matches("http://");
                    let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
                    let mut server = TcpStream::connect(host).await.unwrap();
                    let fixed = text.replacen(target, &format!("/{path}"), 1);
                    server.write_all(fixed.as_bytes()).await.unwrap();
                    let _ = copy_bidirectional(&mut client, &mut server).await;
                });
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn tests_download_a_sample_and_remove_it_again() {
        let fake = FakeMega::start().await;
        let core = Core::for_tests(&fake.base).await;
        core.accounts
            .import(&[(EMAIL.into(), PASSWORD.into())], false, true);
        let good = forward_proxy().await;
        let dead = "http://127.0.0.1:9".to_string();
        let mut cfg = (*core.cfg()).clone();
        cfg.smart_proxy.manual_proxies = vec![good.clone(), dead.clone()];
        core.set_cfg(cfg);
        core.proxies.write().unwrap().rebuild();
        Arc::clone(&core).test_proxies(None, false).await;
        {
            let pool = core.proxies.read().unwrap();
            assert_eq!(pool.error, None);
            let ok = &pool.get(&good).unwrap().stats;
            assert!(
                ok.verified && ok.last_checked.is_some(),
                "{:?}",
                ok.last_error
            );
            let bad = &pool.get(&dead).unwrap().stats;
            assert_eq!((bad.block, bad.verified), (Block::Test, false));
        }
        let state = fake.state.lock().unwrap();
        assert_eq!(state.nodes.len(), 2, "only the drive's own folders remain");
        assert!(state.links.is_empty() && state.bytes_served == 256);
    }
}
