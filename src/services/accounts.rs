//! Saved MEGA accounts: signing in, cached drive trees and backups.

use super::log::Area;
use super::vault::{open_with, password_key, seal_with, Vault};
use super::{Core, UiEvent};
use crate::config::ProxyScope;
use crate::mega::account::{
    login, Drive, LoginError, Node, NodeKind, SavedSession, Session, SharedDrive, Space,
};
use crate::mega::crypto::{decode_base64url, encode_base64url};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccountStatus {
    #[default]
    Unchecked,
    Checked,
    NeedsCode,
    Failed(String),
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Account {
    pub email: String,
    pub password: Option<String>,
    pub session: Option<SavedSession>,
    pub space: Option<Space>,
    pub checked_at: Option<i64>,
    pub status: AccountStatus,
    /// Keys of folder links created here, by folder handle.
    pub share_keys: HashMap<String, String>,
    /// Only for this run: never written to disk.
    #[serde(skip)]
    pub temporary: bool,
}

/// A connected account. Folder creation is serialized so parallel uploads into the same
/// path don't create it twice.
pub struct OpenAccount {
    pub session: Session,
    pub drive: Arc<SharedDrive>,
    pub folders: tokio::sync::Mutex<()>,
}

/// Drive tree as saved for browsing without signing in. It holds no keys.
#[derive(Serialize, Deserialize)]
struct Snapshot {
    root: String,
    trash: String,
    nodes: Vec<(String, String, NodeKind, String, u64, i64, Option<String>)>,
}

#[derive(Default)]
pub struct AccountBook {
    pub list: RwLock<Vec<Account>>,
    open: Mutex<HashMap<String, Arc<OpenAccount>>>,
    trees: RwLock<HashMap<String, Arc<SharedDrive>>>,
    gates: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    dirty: AtomicBool,
}

pub fn valid_email(text: &str) -> bool {
    text.split_once('@').is_some_and(|(user, host)| {
        !user.is_empty()
            && host.contains('.')
            && !host.starts_with('.')
            && !host.ends_with('.')
            && text.len() <= 320
            && !text.contains(char::is_whitespace)
            && !host.contains('@')
    })
}

/// Reads `email#password` lines. The first valid entry per address wins.
pub fn parse_account_lines(text: &str) -> Vec<(String, String)> {
    let mut out: Vec<(String, String)> = Vec::new();
    for line in text.lines() {
        let Some((email, password)) = line.trim().split_once('#') else {
            continue;
        };
        let email = email.trim().to_lowercase();
        if valid_email(&email) && !password.is_empty() && out.iter().all(|(e, _)| *e != email) {
            out.push((email, password.to_string()));
        }
    }
    out
}

fn snapshot_name(email: &str) -> String {
    use sha2::Digest;
    let hash = sha2::Sha256::digest(email.as_bytes());
    let hex: String = hash[..12].iter().map(|b| format!("{b:02x}")).collect();
    format!("drive-{hex}")
}

impl AccountBook {
    pub fn load(&self, vault: &Vault) {
        if let Some(saved) = vault.load::<Vec<Account>>("accounts") {
            *self.list.write().unwrap() = saved;
        }
    }

    fn touch(&self) {
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub fn save_if_changed(&self, vault: &Vault) {
        if !self.dirty.swap(false, Ordering::Relaxed) {
            return;
        }
        let list: Vec<Account> = self
            .list
            .read()
            .unwrap()
            .iter()
            .filter(|a| !a.temporary)
            .cloned()
            .collect();
        if vault.save("accounts", &list).is_err() {
            self.touch();
        }
    }

    pub fn emails(&self) -> Vec<String> {
        let list = self.list.read().unwrap();
        list.iter().map(|a| a.email.clone()).collect()
    }

    pub fn get(&self, email: &str) -> Option<Account> {
        let list = self.list.read().unwrap();
        list.iter().find(|a| a.email == email).cloned()
    }

    pub fn update(&self, email: &str, change: impl FnOnce(&mut Account)) {
        let mut list = self.list.write().unwrap();
        if let Some(a) = list.iter_mut().find(|a| a.email == email) {
            change(a);
            self.touch();
        }
    }

    pub fn add_known_address(&self, email: &str) {
        let email = email.trim().to_lowercase();
        if valid_email(&email) && self.get(&email).is_none() {
            self.list.write().unwrap().push(Account {
                email,
                ..Default::default()
            });
            self.touch();
        }
    }

    /// Adds accounts, or replaces the password of known ones when `update` is set. Returns
    /// how many were added and updated.
    pub fn import(
        &self,
        entries: &[(String, String)],
        update: bool,
        temporary: bool,
    ) -> (usize, usize) {
        let mut list = self.list.write().unwrap();
        let (mut added, mut updated) = (0, 0);
        for (email, password) in entries {
            match list.iter_mut().find(|a| a.email == *email) {
                Some(a)
                    if a.password.is_none()
                        || (update && a.password.as_ref() != Some(password)) =>
                {
                    a.password = Some(password.clone());
                    a.session = None;
                    a.status = AccountStatus::Unchecked;
                    updated += 1;
                }
                Some(_) => {}
                None => {
                    list.push(Account {
                        email: email.clone(),
                        password: Some(password.clone()),
                        temporary,
                        ..Default::default()
                    });
                    added += 1;
                }
            }
        }
        list.sort_by(|a, b| a.email.cmp(&b.email));
        self.touch();
        (added, updated)
    }

    pub fn remove(&self, vault: &Vault, email: &str) {
        self.list.write().unwrap().retain(|a| a.email != email);
        self.open.lock().unwrap().remove(email);
        self.trees.write().unwrap().remove(email);
        vault.remove(&snapshot_name(email));
        self.touch();
    }

    pub fn connected(&self, email: &str) -> Option<Arc<OpenAccount>> {
        self.open.lock().unwrap().get(email).cloned()
    }

    /// The drive tree to show: live if connected, otherwise the last saved copy.
    pub fn tree(&self, vault: &Vault, email: &str) -> Option<Arc<SharedDrive>> {
        if let Some(t) = self.trees.read().unwrap().get(email) {
            return Some(Arc::clone(t));
        }
        let saved: Snapshot = vault.load(&snapshot_name(email))?;
        let mut drive = Drive {
            root: saved.root,
            trash: saved.trash,
            ..Default::default()
        };
        for (handle, parent, kind, name, size, modified, public) in saved.nodes {
            drive.insert(Node {
                handle,
                parent,
                kind,
                name,
                size,
                modified,
                key: Vec::new(),
                attrs: Default::default(),
                public,
            });
        }
        let tree = Arc::new(RwLock::new(drive));
        self.trees
            .write()
            .unwrap()
            .insert(email.to_string(), Arc::clone(&tree));
        Some(tree)
    }

    pub fn save_tree(&self, vault: &Vault, email: &str) {
        if self.get(email).is_none_or(|a| a.temporary) {
            return;
        }
        let Some(tree) = self.trees.read().unwrap().get(email).cloned() else {
            return;
        };
        let tree = tree.read().unwrap();
        let nodes = tree
            .nodes
            .values()
            .map(|n| {
                (
                    n.handle.clone(),
                    n.parent.clone(),
                    n.kind,
                    n.name.clone(),
                    n.size,
                    n.modified,
                    n.public.clone(),
                )
            })
            .collect();
        let snapshot = Snapshot {
            root: tree.root.clone(),
            trash: tree.trash.clone(),
            nodes,
        };
        let _ = vault.save(&snapshot_name(email), &snapshot);
        let keys = tree
            .share_keys
            .iter()
            .map(|(h, k)| (h.clone(), encode_base64url(k)))
            .collect();
        self.update(email, |a| a.share_keys = keys);
    }
}

/// Why an account could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    CodeRequired,
    /// Trying again later may work.
    Network(String),
    Denied(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::CodeRequired => f.write_str("a two-factor code is needed to sign in"),
            Self::Network(e) | Self::Denied(e) => f.write_str(e),
        }
    }
}

impl From<LoginError> for OpenError {
    fn from(e: LoginError) -> Self {
        use crate::mega::api::{ApiError, ERR_AGAIN, ERR_RATE};
        match &e {
            LoginError::CodeRequired => Self::CodeRequired,
            LoginError::Api(ApiError::Network(_) | ApiError::Http(_))
            | LoginError::Api(ApiError::Code(ERR_AGAIN | ERR_RATE)) => Self::Network(e.to_string()),
            _ => Self::Denied(e.to_string()),
        }
    }
}

impl Core {
    /// Connects an account, reusing the open or saved session before the password.
    pub async fn open_account(
        self: &Arc<Self>,
        email: &str,
        code: Option<&str>,
    ) -> Result<Arc<OpenAccount>, OpenError> {
        let gate = {
            let mut gates = self.accounts.gates.lock().unwrap();
            Arc::clone(gates.entry(email.to_string()).or_default())
        };
        let _one_at_a_time = gate.lock().await;
        if let Some(open) = self.accounts.connected(email) {
            return Ok(open);
        }
        let result = self.connect(email, code).await;
        self.accounts.update(email, |a| {
            a.status = match &result {
                Ok(_) => AccountStatus::Checked,
                Err(OpenError::CodeRequired) => AccountStatus::NeedsCode,
                Err(OpenError::Network(_)) => a.status.clone(),
                Err(OpenError::Denied(e)) => AccountStatus::Failed(e.clone()),
            };
            if result.is_ok() {
                a.checked_at = Some(super::quota::now());
            }
        });
        self.add_log(
            Area::Account,
            match &result {
                Ok(_) => "Signed in".to_string(),
                Err(OpenError::CodeRequired) => "Sign-in needs a two-factor code".into(),
                Err(OpenError::Network(_)) => "Sign-in failed: MEGA could not be reached".into(),
                Err(OpenError::Denied(_)) => "Sign-in refused".into(),
            },
        );
        self.repaint();
        result
    }

    async fn connect(
        self: &Arc<Self>,
        email: &str,
        code: Option<&str>,
    ) -> Result<Arc<OpenAccount>, OpenError> {
        let denied = |s: &str| OpenError::Denied(s.to_string());
        let account = self
            .accounts
            .get(email)
            .ok_or_else(|| denied("This account is not saved here"))?;
        let api = self.api(ProxyScope::Accounts).map_err(OpenError::Denied)?;
        let resumed = match &account.session {
            Some(saved) => match Session::resume(&api, email, saved).await {
                Ok(s) => Some(s),
                Err(e) => match OpenError::from(e) {
                    e @ OpenError::Network(_) => return Err(e),
                    _ => None,
                },
            },
            None => None,
        };
        let session = match resumed {
            Some(s) => s,
            None => {
                let password = account
                    .password
                    .as_deref()
                    .ok_or_else(|| denied("No password is saved for this account"))?;
                login(&api, email, password, code).await?
            }
        };
        let saved = session.save();
        self.accounts.update(email, |a| a.session = Some(saved));
        let drive = Arc::new(RwLock::new(Drive::default()));
        let open = Arc::new(OpenAccount {
            session,
            drive,
            folders: Default::default(),
        });
        self.reload_drive(&open).await?;
        self.accounts
            .open
            .lock()
            .unwrap()
            .insert(email.to_string(), Arc::clone(&open));
        self.resume_waiting_uploads(email);
        Ok(open)
    }

    /// Fetches the drive tree and free space again.
    pub async fn reload_drive(&self, open: &OpenAccount) -> Result<(), OpenError> {
        let email = open.session.email.clone();
        let known: HashMap<String, [u8; 16]> = self
            .accounts
            .get(&email)
            .map(|a| a.share_keys)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|(h, k)| Some((h, decode_base64url(&k).ok()?.try_into().ok()?)))
            .collect();
        let fail = |e| OpenError::from(LoginError::from(e));
        let drive = open.session.drive(&known).await.map_err(fail)?;
        let space = open.session.space().await.map_err(fail)?;
        *open.drive.write().unwrap() = drive;
        self.accounts
            .trees
            .write()
            .unwrap()
            .insert(email.clone(), Arc::clone(&open.drive));
        self.accounts.update(&email, |a| {
            a.space = Some(space);
            a.checked_at = Some(super::quota::now());
        });
        self.accounts.save_tree(&self.vault, &email);
        self.repaint();
        Ok(())
    }

    pub async fn refresh_space(&self, open: &OpenAccount) -> Option<Space> {
        let space = open.session.space().await.ok()?;
        let email = &open.session.email;
        self.accounts.update(email, |a| a.space = Some(space));
        Some(space)
    }

    /// Drops the connection. `forget` also ends the session at MEGA and deletes it here.
    pub async fn close_account(&self, email: &str, forget: bool) {
        let open = self.accounts.open.lock().unwrap().remove(email);
        self.accounts.save_tree(&self.vault, email);
        if forget {
            if let Some(open) = open {
                open.session.logout().await;
            }
            self.accounts.update(email, |a| a.session = None);
        }
        self.repaint();
    }

    fn resume_waiting_uploads(&self, email: &str) {
        let mut store = self.store.write().unwrap();
        for item in &mut store.items {
            let account = item
                .upload
                .as_ref()
                .map(|u| u.account.as_str())
                .or_else(|| item.file.as_ref()?.account.as_deref());
            if account == Some(email) {
                item.wait = None;
            }
        }
        drop(store);
        self.wake();
    }

    /// Runs an operation on an account, asking for a two-factor code if it needs one.
    pub async fn with_account(self: &Arc<Self>, email: &str) -> Result<Arc<OpenAccount>, String> {
        self.open_account(email, None).await.map_err(|e| {
            if e == OpenError::CodeRequired {
                self.emit(UiEvent::AskCode(email.to_string(), false));
            }
            format!("{email}: {e}")
        })
    }
}

const BACKUP_MAGIC: &[u8] = b"MB2ACCT1";

/// Password-protected account export. The format is MegaBasterd2's `.mb2accounts`, so
/// backups move between both apps.
pub fn export_accounts(accounts: &[(String, String)], password: &str) -> Result<Vec<u8>, String> {
    let mut clear = (accounts.len() as u32).to_be_bytes().to_vec();
    for (email, secret) in accounts {
        for part in [email, secret] {
            let len = u16::try_from(part.len()).map_err(|_| "An entry is too long")?;
            clear.extend(len.to_be_bytes());
        }
        clear.extend(email.as_bytes());
        clear.extend(secret.as_bytes());
    }
    let salt: [u8; 16] = rand::random();
    let mut out = BACKUP_MAGIC.to_vec();
    out.extend(salt);
    out.extend(seal_with(&password_key(password, &salt)?, &clear));
    Ok(out)
}

pub fn read_account_backup(data: &[u8], password: &str) -> Result<Vec<(String, String)>, String> {
    let bad = || "This is not a valid account backup".to_string();
    let body = data.strip_prefix(BACKUP_MAGIC).ok_or_else(bad)?;
    let (salt, sealed) = body.split_at_checked(16).ok_or_else(bad)?;
    let clear = open_with(&password_key(password, salt)?, sealed).ok_or("Wrong backup password")?;
    let mut rest = clear.as_slice();
    let mut take = |n: usize| -> Option<Vec<u8>> {
        let (a, b) = rest.split_at_checked(n)?;
        rest = b;
        Some(a.to_vec())
    };
    let count = u32::from_be_bytes(take(4).ok_or_else(bad)?.try_into().unwrap());
    let mut out = Vec::new();
    for _ in 0..count.min(100_000) {
        let head = take(4).ok_or_else(bad)?;
        let name = take(u16::from_be_bytes([head[0], head[1]]) as usize).ok_or_else(bad)?;
        let pass = take(u16::from_be_bytes([head[2], head[3]]) as usize).ok_or_else(bad)?;
        out.push((
            String::from_utf8(name).map_err(|_| bad())?.to_lowercase(),
            String::from_utf8(pass).map_err(|_| bad())?,
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mega::fake::{FakeMega, EMAIL, PASSWORD};

    #[test]
    fn reads_account_lines_and_round_trips_backups() {
        let text = "A@Example.com#pa#ss\nbad line\nno-at#x\n a@example.com#other\nb@example.org#x";
        let list = parse_account_lines(text);
        assert_eq!(
            list,
            [
                ("a@example.com".to_string(), "pa#ss".to_string()),
                ("b@example.org".to_string(), "x".to_string())
            ]
        );
        let file = export_accounts(&list, "backup password").unwrap();
        assert!(!file.windows(5).any(|w| w == b"pa#ss"));
        assert_eq!(read_account_backup(&file, "backup password").unwrap(), list);
        assert!(read_account_backup(&file, "wrong").is_err());
        assert!(read_account_backup(b"MB2ACCT1", "x").is_err());
    }

    #[tokio::test]
    async fn accounts_connect_cache_their_tree_and_ask_for_codes() {
        let fake = FakeMega::start().await;
        let core = Core::for_tests(&fake.base).await;
        core.accounts
            .import(&[(EMAIL.into(), PASSWORD.into())], false, false);
        fake.state.lock().unwrap().mfa = Some("111111".into());
        assert!(core.with_account(EMAIL).await.is_err());
        assert!(matches!(
            core.take_events()[..],
            [UiEvent::AskCode(_, false)]
        ));
        let open = core.open_account(EMAIL, Some("111111")).await.unwrap();
        let root = open.drive.read().unwrap().root.clone();
        open.session
            .mkdir(&open.drive, &root, "Films")
            .await
            .unwrap();
        core.reload_drive(&open).await.unwrap();
        assert!(core.accounts.get(EMAIL).unwrap().space.unwrap().total > 0);

        // The saved session connects again without a code, and the tree can be browsed
        // offline.
        core.close_account(EMAIL, false).await;
        core.accounts.trees.write().unwrap().clear();
        let cached = core.accounts.tree(&core.vault, EMAIL).unwrap();
        assert!(cached.read().unwrap().child_named(&root, "Films").is_some());
        assert!(core.open_account(EMAIL, None).await.is_ok());

        core.close_account(EMAIL, true).await;
        assert_eq!(
            core.open_account(EMAIL, None).await.err(),
            Some(OpenError::CodeRequired)
        );
        core.accounts.remove(&core.vault, EMAIL);
        assert!(core.accounts.tree(&core.vault, EMAIL).is_none());
    }
}
