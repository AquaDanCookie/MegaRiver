//! JSON API transport: retries, MEGA's proof-of-work challenge and session/folder scoping.

use crate::mega::crypto::{decode_base64url, encode_base64url};
use reqwest::Client;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

const MEGA_API: &str = "https://g.api.mega.co.nz";
static REQ_SEQ: AtomicU64 = AtomicU64::new(0);

pub const ERR_AGAIN: i64 = -3;
pub const ERR_RATE: i64 = -4;
pub const ERR_NOT_FOUND: i64 = -9;
pub const ERR_SESSION: i64 = -15;
pub const ERR_MFA: i64 = -26;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    Code(i64),
    Http(u16),
    Network(String),
    Invalid(String),
}

impl ApiError {
    pub fn code(&self) -> Option<i64> {
        match self {
            Self::Code(c) => Some(*c),
            _ => None,
        }
    }

    /// The saved session was rejected, so signing in again is the way forward.
    pub fn session_expired(&self) -> bool {
        self.code() == Some(ERR_SESSION)
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Code(c) => f.write_str(&error_message(*c)),
            Self::Http(s) => write!(f, "MEGA API returned HTTP {s}"),
            Self::Network(e) => write!(f, "Could not reach the MEGA API: {e}"),
            Self::Invalid(e) => write!(f, "Unexpected MEGA API reply: {e}"),
        }
    }
}

impl From<ApiError> for String {
    fn from(e: ApiError) -> Self {
        e.to_string()
    }
}

pub fn error_message(code: i64) -> String {
    let text = match code {
        -1 => "Internal MEGA error",
        -2 => "Invalid API arguments",
        -3 => "MEGA is congested, try again shortly",
        -4 => "MEGA rate limit reached",
        -6 => "Too many connections to this file",
        -8 => "The link has expired",
        -9 => "Not found on MEGA. It was removed, replaced or the link is wrong",
        -11 => "Access denied",
        -12 => "Already exists",
        -13 => "The account registration was never completed",
        -14 => "Wrong decryption key",
        -15 => "The MEGA session has expired",
        -16 => "Blocked by MEGA",
        -17 => "MEGA quota exceeded",
        -18 => "Temporarily unavailable",
        -26 => "A two-factor code is required",
        _ => return format!("MEGA API error {code}"),
    };
    format!("{text} ({code})")
}

#[derive(Clone)]
pub struct Api {
    pub http: Client,
    base: String,
    pub sid: Option<String>,
    /// Handle of the public folder link the request is scoped to (`n=`).
    folder: Option<String>,
}

impl Api {
    pub fn new(http: Client) -> Self {
        Self {
            http,
            base: MEGA_API.into(),
            sid: None,
            folder: None,
        }
    }

    pub fn with_base(mut self, base: &str) -> Self {
        self.base = base.into();
        self
    }

    #[cfg(test)]
    pub fn at(base: &str) -> Self {
        Self::new(Client::new()).with_base(base)
    }

    pub fn with_sid(mut self, sid: Option<String>) -> Self {
        self.sid = sid.filter(|s| !s.is_empty());
        self
    }

    pub fn in_folder(&self, handle: Option<&str>) -> Self {
        Self {
            folder: handle.map(ToString::to_string),
            ..self.clone()
        }
    }

    /// Runs one command and returns its result object.
    pub async fn call(&self, command: Value) -> Result<Value, ApiError> {
        let reply = self.batch(vec![command]).await?;
        let first = reply
            .into_iter()
            .next()
            .ok_or_else(|| ApiError::Invalid("empty".into()))?;
        match first.as_i64() {
            Some(code) if code < 0 => Err(ApiError::Code(code)),
            _ => Ok(first),
        }
    }

    /// Runs several commands in one request. Each entry of the result is that command's
    /// reply, which can itself be a negative error number.
    pub async fn batch(&self, commands: Vec<Value>) -> Result<Vec<Value>, ApiError> {
        // The same id on a retry lets MEGA recognise a repeated request.
        let seq = REQ_SEQ
            .fetch_add(1, Ordering::Relaxed)
            .wrapping_add(session_offset());
        let mut url = format!("{}/cs?id={seq}", self.base);
        if let Some(folder) = &self.folder {
            url.push_str(&format!("&n={folder}"));
        }
        if let Some(sid) = &self.sid {
            url.push_str(&format!("&sid={sid}"));
        }
        let mut stamp: Option<String> = None;
        let mut delay = Duration::from_millis(400);
        let mut last = ApiError::Code(ERR_AGAIN);
        for attempt in 0..8 {
            if attempt > 0 && stamp.is_none() {
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(10));
            }
            let mut req = self
                .http
                .post(&url)
                .timeout(Duration::from_secs(90))
                .json(&commands);
            if let Some(s) = stamp.take() {
                req = req.header("X-Hashcash", s);
            }
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => {
                    last = ApiError::Network(crate::proxy::error_chain(&e.without_url()));
                    if attempt >= 3 {
                        return Err(last);
                    }
                    continue;
                }
            };
            let status = resp.status().as_u16();
            if status == 402 {
                let challenge = resp
                    .headers()
                    .get("X-Hashcash")
                    .and_then(|v| v.to_str().ok())
                    .and_then(parse_challenge);
                let Some((easiness, token)) = challenge else {
                    return Err(ApiError::Http(402));
                };
                stamp = tokio::task::spawn_blocking(move || solve_challenge(easiness, &token))
                    .await
                    .ok()
                    .flatten();
                if stamp.is_none() {
                    return Err(ApiError::Http(402));
                }
                continue;
            }
            if status >= 500 {
                last = ApiError::Http(status);
                continue;
            }
            if status != 200 {
                return Err(ApiError::Http(status));
            }
            let body: Value = match resp.json().await {
                Ok(v) => v,
                Err(e) => {
                    last = ApiError::Network(e.without_url().to_string());
                    continue;
                }
            };
            let code = body
                .as_i64()
                .or_else(|| match body.as_array().map(Vec::as_slice) {
                    Some([only]) => only.as_i64(),
                    _ => None,
                });
            if code == Some(ERR_AGAIN) {
                last = ApiError::Code(ERR_AGAIN);
                continue;
            }
            return match body {
                Value::Array(items) => Ok(items),
                other => Err(match other.as_i64() {
                    Some(c) => ApiError::Code(c),
                    None => ApiError::Invalid("not a list".into()),
                }),
            };
        }
        Err(last)
    }
}

/// Request ids start at a random number per run, as MEGA expects.
fn session_offset() -> u64 {
    static START: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *START.get_or_init(|| rand::random::<u32>() as u64)
}

/// `X-Hashcash: 1:<easiness>:<timestamp>:<token>`
fn parse_challenge(header: &str) -> Option<(u8, String)> {
    let mut parts = header.trim().split(':');
    if parts.next()? != "1" {
        return None;
    }
    let easiness = parts.next()?.parse().ok()?;
    parts.next()?;
    let token = parts.next()?.trim().chars().take(64).collect::<String>();
    Some((easiness, token))
}

/// Finds the 4-byte prefix whose SHA-256 over the repeated token is below the threshold.
fn solve_challenge(easiness: u8, token: &str) -> Option<String> {
    const REPEAT: usize = 262_144;
    let raw = decode_base64url(token).ok().filter(|t| t.len() == 48)?;
    let e = easiness as u32;
    let threshold = (((e & 63) << 1) + 1) << ((e >> 6) * 7 + 3);
    let area = Arc::new(raw.repeat(REPEAT));
    let found = Arc::new(AtomicBool::new(false));
    let workers = std::thread::available_parallelism()
        .map_or(2, |n| n.get())
        .clamp(1, 8) as u32;
    let answer = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..workers)
            .map(|start| {
                let (area, found) = (Arc::clone(&area), Arc::clone(&found));
                scope.spawn(move || {
                    let mut n = start;
                    while !found.load(Ordering::Relaxed) {
                        let mut h = Sha256::new();
                        h.update(n.to_be_bytes());
                        h.update(area.as_slice());
                        let digest = h.finalize();
                        if u32::from_be_bytes(digest[..4].try_into().unwrap()) <= threshold {
                            found.store(true, Ordering::Relaxed);
                            return Some(n);
                        }
                        n = n.checked_add(workers)?;
                    }
                    None
                })
            })
            .collect();
        handles.into_iter().find_map(|h| h.join().ok().flatten())
    })?;
    Some(format!(
        "1:{token}:{}",
        encode_base64url(&answer.to_be_bytes())
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn solves_the_login_challenge() {
        let token = encode_base64url(&[5u8; 48]);
        let (easiness, parsed) =
            parse_challenge(&format!("1:192:1700000000:{token}")).expect("challenge");
        assert_eq!((easiness, &parsed), (192, &token));
        let stamp = solve_challenge(255, &token).unwrap();
        let nonce = decode_base64url(stamp.rsplit(':').next().unwrap()).unwrap();
        let mut h = Sha256::new();
        h.update(&nonce);
        h.update([5u8; 48].repeat(262_144));
        let first = u32::from_be_bytes(h.finalize()[..4].try_into().unwrap());
        assert!(first <= 127 << 24);
    }

    #[test]
    fn known_errors_read_as_sentences() {
        assert!(ApiError::Code(-9)
            .to_string()
            .starts_with("Not found on MEGA"));
        assert_eq!(ApiError::Code(-99).to_string(), "MEGA API error -99");
    }
}
