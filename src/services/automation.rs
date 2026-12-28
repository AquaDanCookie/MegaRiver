//! Commands and webhooks that run when something finishes or the quota runs out.

use super::log::Area;
use super::quota::DIRECT;
use super::vault::Vault;
use super::Core;
use crate::config::ProxyScope;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

const COOLDOWN: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Event {
    Quota,
    Downloads,
    Uploads,
    Transfers,
    Checks,
    Search,
}

impl Event {
    pub const ALL: [Self; 6] = [
        Self::Quota,
        Self::Downloads,
        Self::Uploads,
        Self::Transfers,
        Self::Checks,
        Self::Search,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Quota => "Download quota reached",
            Self::Downloads => "Downloads finished",
            Self::Uploads => "Uploads finished",
            Self::Transfers => "All transfers finished",
            Self::Checks => "Account check finished",
            Self::Search => "File search finished",
        }
    }

    pub fn explain(self) -> &'static str {
        match self {
            Self::Quota => {
                "MEGA reported its download limit (509). If the command exits with code 0, \
                 MegaRiver checks the connection and retries, for example after a VPN reconnect."
            }
            Self::Downloads => "The download queue is empty and at least one file was saved.",
            Self::Uploads => "The upload queue is empty and at least one item was uploaded.",
            Self::Transfers => "Both queues are empty after a run without failures.",
            Self::Checks => "An account check ended.",
            Self::Search => "A search across saved drives ended.",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Action {
    pub text: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Rule {
    pub command: Action,
    pub webhook: Action,
}

pub type Rules = HashMap<Event, Rule>;

#[derive(Default)]
pub struct Automation {
    pub rules: RwLock<Rules>,
    last: Mutex<HashMap<(Event, bool), Instant>>,
    quota_running: AtomicBool,
}

/// Splits a command line into arguments. Quotes group words; nothing is passed to a shell.
/// Windows paths are full of backslashes, so there they are ordinary characters.
pub fn split_command(text: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote = None;
    let mut started = false;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match (c, quote) {
            (c, Some(q)) if c == q => quote = None,
            ('\\', q) if cfg!(unix) && q != Some('\'') => {
                cur.push(chars.next().ok_or("The command ends with a backslash")?);
                started = true;
            }
            ('"' | '\'', None) => {
                quote = Some(c);
                started = true;
            }
            (c, None) if c.is_whitespace() => {
                if std::mem::take(&mut started) {
                    out.push(std::mem::take(&mut cur));
                }
            }
            (c, _) => {
                cur.push(c);
                started = true;
            }
        }
    }
    if quote.is_some() {
        return Err("A quote is not closed".into());
    }
    if started {
        out.push(cur);
    }
    if out.first().is_none_or(String::is_empty) {
        return Err("Enter a program to run".into());
    }
    Ok(out)
}

pub fn valid_webhook(text: &str) -> Result<url::Url, String> {
    let url = url::Url::parse(text.trim()).map_err(|e| format!("Invalid address: {e}"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err("Use an http:// or https:// address".into());
    }
    Ok(url)
}

fn spawn(text: &str) -> Result<tokio::process::Child, String> {
    // A path with spaces that exists is a program, not a command line.
    let args = if std::path::Path::new(text.trim()).is_file() {
        vec![text.trim().to_string()]
    } else {
        split_command(text)?
    };
    let mut command = std::process::Command::new(&args[0]);
    crate::platform::hide_console(&mut command);
    tokio::process::Command::from(command)
        .args(&args[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("Could not start {}: {e}", args[0]))
}

impl Automation {
    pub fn load(&self, vault: &Vault) {
        if let Some(rules) = vault.load::<Vec<(Event, Rule)>>("automation") {
            *self.rules.write().unwrap() = rules.into_iter().collect();
        }
    }

    pub fn save(&self, vault: &Vault, rules: Rules) -> Result<(), String> {
        let list: Vec<(Event, Rule)> = rules.clone().into_iter().collect();
        vault.save("automation", &list)?;
        *self.rules.write().unwrap() = rules;
        Ok(())
    }

    fn off_cooldown(&self, event: Event, webhook: bool) -> bool {
        // Only events that can repeat quickly need a pause between runs.
        if webhook && event != Event::Quota {
            return true;
        }
        let mut last = self.last.lock().unwrap();
        let ready = last
            .get(&(event, webhook))
            .is_none_or(|t| t.elapsed() >= COOLDOWN);
        if ready {
            last.insert((event, webhook), Instant::now());
        }
        ready
    }
}

impl Core {
    pub fn trigger(self: &Arc<Self>, event: Event) {
        let rule = self
            .automation
            .rules
            .read()
            .unwrap()
            .get(&event)
            .cloned()
            .unwrap_or_default();
        if rule.webhook.enabled && self.automation.off_cooldown(event, true) {
            let core = Arc::clone(self);
            tokio::spawn(async move {
                let result = core.call_webhook(&rule.webhook.text).await;
                core.log_automation(event, "webhook", &result);
            });
        }
        if !rule.command.enabled || !self.automation.off_cooldown(event, false) {
            return;
        }
        let core = Arc::clone(self);
        tokio::spawn(async move {
            let result = if event == Event::Quota {
                if core.automation.quota_running.swap(true, Ordering::Relaxed) {
                    return;
                }
                let result = core.run_quota_command(&rule.command.text).await;
                core.automation
                    .quota_running
                    .store(false, Ordering::Relaxed);
                result
            } else {
                core.run_command(&rule.command.text)
            };
            core.log_automation(event, "command", &result);
        });
    }

    fn log_automation(&self, event: Event, what: &str, result: &Result<(), String>) {
        let outcome = if result.is_ok() { "ok" } else { "failed" };
        self.add_log(
            Area::Automation,
            format!("{} {what}: {outcome}", event.label()),
        );
    }

    pub fn run_command(&self, text: &str) -> Result<(), String> {
        let mut child = spawn(text)?;
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
        Ok(())
    }

    /// Sends one GET with no account or file data. Redirects count as failures.
    pub async fn call_webhook(&self, text: &str) -> Result<(), String> {
        let url = valid_webhook(text)?;
        let proxy = self.cfg().general_proxy.url_for(ProxyScope::Misc);
        let mut builder = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15));
        if let Some(p) = proxy {
            builder = crate::proxy::with_proxy(builder, &p)?;
        }
        let client = builder.build().map_err(|e| e.to_string())?;
        let resp = client
            .get(url)
            .send()
            .await
            .map_err(|e| crate::proxy::error_chain(&e.without_url()))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(format!("The server returned HTTP {}", resp.status()))
        }
    }

    /// Runs the quota command, then lifts the wait if MEGA answers over the new connection.
    async fn run_quota_command(self: &Arc<Self>, text: &str) -> Result<(), String> {
        let mut child = spawn(text)?;
        let status = match tokio::time::timeout(Duration::from_secs(300), child.wait()).await {
            Ok(status) => status.map_err(|e| e.to_string())?,
            Err(_) => {
                let _ = child.kill().await;
                return Err("The command ran longer than five minutes".into());
            }
        };
        if !status.success() {
            return Err(format!("The command ended with {status}"));
        }
        for attempt in 1..=3 {
            tokio::time::sleep(Duration::from_secs(15)).await;
            let reached = self
                .http(ProxyScope::Downloads)?
                .head("https://mega.nz/")
                .timeout(Duration::from_secs(5))
                .send()
                .await;
            let status = reached.as_ref().ok().map(|r| r.status().as_u16());
            self.add_log(
                Area::Automation,
                format!("Connection check {attempt} of 3: {status:?}"),
            );
            match status {
                Some(429 | 509) => return Err("MEGA is still limiting this connection".into()),
                Some(_) => {
                    self.waits.clear(DIRECT);
                    self.clear_download_waits();
                    return Ok(());
                }
                None => {}
            }
        }
        Err("MEGA could not be reached after the command".into())
    }

    /// Lets waiting downloads try again now. Held ones stay held.
    pub fn clear_download_waits(&self) {
        let mut store = self.store.write().unwrap();
        for item in &mut store.items {
            if item.kind == crate::transfer::TransferKind::Download {
                item.wait = None;
            }
        }
        drop(store);
        self.wake();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_commands_without_a_shell() {
        #[cfg(windows)]
        assert_eq!(
            split_command(r#""C:\my tools\" C:\run.exe 'a "b"' "" %PATH%"#).unwrap(),
            [r"C:\my tools\", r"C:\run.exe", "a \"b\"", "", "%PATH%"]
        );
        #[cfg(unix)]
        assert_eq!(
            split_command(r#""/opt/my app/run" --name 'a b' c\ d "" $HOME"#).unwrap(),
            ["/opt/my app/run", "--name", "a b", "c d", "", "$HOME"]
        );
        assert!(split_command("run \"open").is_err());
        assert!(split_command("   ").is_err());
        assert!(valid_webhook("https://example.org/hook?x=1").is_ok());
        assert!(valid_webhook("file:///etc/passwd").is_err());
    }

    #[tokio::test]
    async fn completion_command_runs_once_per_cooldown() {
        let core = Core::for_tests("http://127.0.0.1:1").await;
        let out = std::env::temp_dir().join(format!("megariver_auto_{}", std::process::id()));
        let _ = std::fs::remove_file(&out);
        let rule = Rule {
            command: Action {
                text: if cfg!(windows) {
                    format!("cmd /d /c echo ran>> {}", out.display())
                } else {
                    format!("sh -c \"echo ran >> {}\"", out.display())
                },
                enabled: true,
            },
            ..Default::default()
        };
        core.automation
            .rules
            .write()
            .unwrap()
            .insert(Event::Downloads, rule);
        core.trigger(Event::Downloads);
        core.trigger(Event::Downloads);
        core.trigger(Event::Uploads);
        for _ in 0..100 {
            tokio::time::sleep(Duration::from_millis(20)).await;
            if out.exists() {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(std::fs::read_to_string(&out).unwrap().trim_end(), "ran");
        let _ = std::fs::remove_file(out);
    }
}
