//! Reads existing Mail.tm mailboxes. Tokens and messages stay in memory.

use super::Core;
use crate::config::ProxyScope;
use reqwest::Client;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

const MAX_COMBINED: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct MailMessage {
    pub id: String,
    pub from: String,
    pub subject: String,
    pub date: String,
    pub body: Option<String>,
}

#[derive(Debug, Clone, Default)]
pub struct Mailbox {
    token: String,
    pub messages: Vec<MailMessage>,
    pub error: Option<String>,
    pub loading: bool,
}

#[derive(Default)]
pub struct MailState {
    pub boxes: RwLock<HashMap<String, Mailbox>>,
    /// Every opened mailbox as one text.
    pub combined: RwLock<String>,
}

impl Mailbox {
    pub fn is_open(&self) -> bool {
        !self.token.is_empty()
    }
}

fn entries(v: &Value) -> Vec<Value> {
    v.as_array()
        .or_else(|| v["hydra:member"].as_array())
        .cloned()
        .unwrap_or_default()
}

fn message(v: &Value) -> MailMessage {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let (name, address) = (s(&v["from"]["name"]), s(&v["from"]["address"]));
    MailMessage {
        id: s(&v["id"]),
        from: if name.is_empty() {
            address
        } else {
            format!("{name} <{address}>")
        },
        subject: s(&v["subject"]),
        date: s(&v["createdAt"])
            .replace('T', " ")
            .chars()
            .take(16)
            .collect(),
        body: None,
    }
}

/// Plain text of a message. HTML-only mails are reduced to their visible text.
fn body_text(v: &Value) -> String {
    if let Some(t) = v["text"].as_str().filter(|t| !t.trim().is_empty()) {
        return t.trim().to_string();
    }
    let html: String = v["html"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    static HIDDEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?is)<(?:style|script|head)\b.*?</(?:style|script|head)>").unwrap()
    });
    static BREAKS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?i)<(?:br|/p|/div|/tr|/h\d)\b[^>]*>").unwrap()
    });
    static TAGS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"(?s)<[^>]*>").unwrap());
    let text = HIDDEN.replace_all(&html, "");
    let text = BREAKS.replace_all(&text, "\n");
    let text = TAGS.replace_all(&text, "");
    let text = text
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    lines.join("\n")
}

async fn get(client: &Client, token: Option<&str>, url: String) -> Result<Value, String> {
    let mut req = client.get(url).timeout(Duration::from_secs(15));
    if let Some(t) = token {
        req = req.bearer_auth(t);
    }
    let resp = req.send().await.map_err(|e| e.without_url().to_string())?;
    match resp.status().as_u16() {
        200 => resp.json().await.map_err(|_| "Unreadable reply".into()),
        401 => Err("Access denied. Open the mailbox again".into()),
        429 => Err("Mail.tm is limiting requests. Wait a moment".into()),
        s => Err(format!("Mail.tm returned HTTP {s}")),
    }
}

impl MailState {
    fn edit(&self, email: &str, f: impl FnOnce(&mut Mailbox)) {
        f(self
            .boxes
            .write()
            .unwrap()
            .entry(email.to_string())
            .or_default());
    }

    pub fn clear(&self) {
        self.boxes.write().unwrap().clear();
        self.combined.write().unwrap().clear();
    }

    pub async fn open(self: Arc<Self>, core: Arc<Core>, email: String, password: String) {
        self.edit(&email, |b| {
            *b = Mailbox {
                loading: true,
                ..Default::default()
            }
        });
        let result = async {
            let client = core.http(ProxyScope::Misc)?;
            let resp = client
                .post(format!("{}/token", core.urls.mail))
                .timeout(Duration::from_secs(15))
                .json(&json!({ "address": email, "password": password }))
                .send()
                .await
                .map_err(|e| e.without_url().to_string())?;
            match resp.status().as_u16() {
                200 => {}
                401 => return Err("Wrong mailbox address or password".into()),
                s => return Err(format!("Mail.tm returned HTTP {s}")),
            }
            let reply: Value = resp.json().await.map_err(|_| "Unreadable reply")?;
            let token = reply["token"]
                .as_str()
                .ok_or("Unreadable reply")?
                .to_string();
            let mut messages = Vec::new();
            for page in 1..=20 {
                let list = get(
                    &client,
                    Some(&token),
                    format!("{}/messages?page={page}", core.urls.mail),
                )
                .await?;
                let found = entries(&list);
                let last = found.len() < 30;
                messages.extend(found.iter().map(message));
                if last {
                    break;
                }
            }
            Ok::<_, String>((token, messages))
        }
        .await;
        self.edit(&email, |b| {
            b.loading = false;
            match result {
                Ok((token, messages)) => {
                    b.token = token;
                    b.messages = messages;
                }
                Err(e) => b.error = Some(e),
            }
        });
        core.repaint();
    }

    pub async fn read(self: Arc<Self>, core: Arc<Core>, email: String, id: String) {
        let token = match self.boxes.read().unwrap().get(&email) {
            Some(b) => b.token.clone(),
            None => return,
        };
        let result = match core.http(ProxyScope::Misc) {
            Ok(client) => {
                get(
                    &client,
                    Some(&token),
                    format!("{}/messages/{id}", core.urls.mail),
                )
                .await
            }
            Err(e) => Err(e),
        };
        self.edit(&email, |b| match result {
            Ok(v) => {
                b.error = None;
                if let Some(m) = b.messages.iter_mut().find(|m| m.id == id) {
                    m.body = Some(body_text(&v));
                }
            }
            Err(e) => b.error = Some(e),
        });
        core.repaint();
    }

    /// Reads every opened mailbox and joins the messages into one text.
    pub async fn collect(self: Arc<Self>, core: Arc<Core>) {
        let boxes: Vec<(String, Vec<String>)> = self
            .boxes
            .read()
            .unwrap()
            .iter()
            .filter(|(_, b)| !b.token.is_empty())
            .map(|(e, b)| {
                let unread = b.messages.iter().filter(|m| m.body.is_none());
                (e.clone(), unread.map(|m| m.id.clone()).collect())
            })
            .collect();
        let job = core.job("Reading mailboxes");
        for (email, ids) in &boxes {
            for id in ids {
                if job.is_cancelled() {
                    return;
                }
                Arc::clone(&self)
                    .read(Arc::clone(&core), email.clone(), id.clone())
                    .await;
                tokio::time::sleep(Duration::from_millis(350)).await;
            }
        }
        let mut out = String::new();
        let list = self.boxes.read().unwrap();
        for (email, _) in &boxes {
            out.push_str(&format!("=== {email} ===\n"));
            let Some(b) = list.get(email) else { continue };
            for m in &b.messages {
                let body = m.body.as_deref().unwrap_or("");
                out.push_str(&format!(
                    "{}  {}\n{}\n\n{body}\n\n",
                    m.date, m.from, m.subject
                ));
            }
            if b.messages.is_empty() {
                out.push_str("No messages\n\n");
            }
            if out.len() > MAX_COMBINED {
                out = "The mailboxes hold more text than can be shown together".into();
                break;
            }
        }
        *self.combined.write().unwrap() = out;
        core.repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_message_lists_and_html_bodies() {
        let list = json!({ "hydra:member": [{ "id": "1", "subject": "Hi", "createdAt": "2026-12-01T10:20:30Z",
            "from": { "name": "MEGA", "address": "welcome@mega.nz" } }] });
        let m = message(&entries(&list)[0]);
        assert_eq!(
            (m.from.as_str(), m.date.as_str()),
            ("MEGA <welcome@mega.nz>", "2026-12-01 10:20")
        );
        assert_eq!(entries(&list["hydra:member"]).len(), 1);
        let html = json!({ "text": "", "html": ["<head><style>x{}</style></head><p>Code:&nbsp;<b>42</b></p><p>a &amp; b</p>"] });
        assert_eq!(body_text(&html), "Code: 42\na & b");
    }

    /// Opens a real mailbox. Run by hand:
    /// `MAIL_TEST_ADDRESS=... MAIL_TEST_PASSWORD=... cargo test --release -- --ignored live_mailbox --nocapture`
    #[tokio::test(flavor = "multi_thread")]
    #[ignore = "needs network, MAIL_TEST_ADDRESS and MAIL_TEST_PASSWORD"]
    async fn live_mailbox() {
        let address = std::env::var("MAIL_TEST_ADDRESS").unwrap();
        let password = std::env::var("MAIL_TEST_PASSWORD").unwrap();
        let core = Core::for_tests("http://127.0.0.1:1").await;
        let mut core = Arc::into_inner(core).unwrap();
        core.urls = Default::default();
        let core = Arc::new(core);
        let mailbox = |core: &Core| core.mail.boxes.read().unwrap()[&address].clone();
        let open = |password: String| {
            let mail = Arc::clone(&core.mail);
            mail.open(Arc::clone(&core), address.clone(), password)
        };
        open("not the password".into()).await;
        assert_eq!(
            mailbox(&core).error.as_deref(),
            Some("Wrong mailbox address or password")
        );
        open(password).await;
        let found = mailbox(&core);
        assert!(found.is_open(), "{:?}", found.error);
        println!("{} messages", found.messages.len());
        for m in &found.messages {
            let mail = Arc::clone(&core.mail);
            mail.read(Arc::clone(&core), address.clone(), m.id.clone())
                .await;
        }
        assert!(mailbox(&core).messages.iter().all(|m| m.body.is_some()));
        Arc::clone(&core.mail).collect(Arc::clone(&core)).await;
        assert!(core.mail.combined.read().unwrap().contains(&address));
    }
}
