//! Checks GitHub for a newer MegaRiver release.

use super::Core;
use crate::config::ProxyScope;
use std::sync::{Arc, RwLock};
use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq)]
pub enum UpdateState {
    #[default]
    Unknown,
    Checking,
    Current,
    Available {
        version: String,
        page: String,
    },
    Failed(String),
}

pub static STATE: RwLock<UpdateState> = RwLock::new(UpdateState::Unknown);

fn numbers(version: &str) -> Option<(u32, u32, u32)> {
    let mut parts = version.trim().trim_start_matches('v').split('.');
    let mut next = || parts.next()?.parse().ok();
    let v = (next()?, next()?, next()?);
    parts.next().is_none().then_some(v)
}

/// The newest stable release above `current`, from GitHub's release list.
fn newest(list: &serde_json::Value, current: &str) -> Option<(String, String)> {
    let current = numbers(current)?;
    list.as_array()?
        .iter()
        .filter(|r| r["draft"] == false && r["prerelease"] == false)
        .filter_map(|r| {
            let tag = r["tag_name"].as_str()?;
            Some((numbers(tag)?, tag, r["html_url"].as_str()?))
        })
        .filter(|(v, _, page)| *v > current && page.starts_with("https://github.com/"))
        .max_by_key(|(v, _, _)| *v)
        .map(|(_, tag, page)| (tag.trim_start_matches('v').to_string(), page.to_string()))
}

impl Core {
    pub async fn check_for_updates(self: &Arc<Self>, manual: bool) {
        *STATE.write().unwrap() = UpdateState::Checking;
        self.repaint();
        let fetch = async {
            let resp = self
                .http(ProxyScope::Misc)?
                .get(&self.urls.releases)
                .timeout(Duration::from_secs(20))
                .send()
                .await
                .map_err(|e| crate::proxy::error_chain(&e.without_url()))?;
            if !resp.status().is_success() {
                return Err(format!("GitHub returned HTTP {}", resp.status()));
            }
            resp.json::<serde_json::Value>()
                .await
                .map_err(|_| "GitHub sent an unreadable reply".to_string())
        };
        let state = match fetch.await {
            Ok(list) => match newest(&list, env!("CARGO_PKG_VERSION")) {
                Some((version, page)) => {
                    if !manual {
                        self.toast(format!("MegaRiver {version} is available"));
                    }
                    UpdateState::Available { version, page }
                }
                None => UpdateState::Current,
            },
            Err(e) => UpdateState::Failed(e),
        };
        *STATE.write().unwrap() = state;
        self.repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_the_newest_stable_release() {
        let r = |tag: &str, pre: bool| {
            json!({ "tag_name": tag, "draft": false, "prerelease": pre,
                    "html_url": format!("https://github.com/x/y/releases/tag/{tag}") })
        };
        let list = json!([
            r("v0.10.0", false),
            r("v0.9.0", false),
            r("v1.0.0", true),
            r("odd", false)
        ]);
        assert_eq!(newest(&list, "0.3.0").unwrap().0, "0.10.0");
        assert_eq!(newest(&list, "0.10.0"), None);
        assert_eq!(newest(&json!({}), "0.3.0"), None);
    }
}
