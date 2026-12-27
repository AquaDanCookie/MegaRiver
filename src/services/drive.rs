//! Operations on account drives: files, folders, links, checks and search.

use super::accounts::{AccountStatus, OpenAccount, OpenError};
use super::automation::Event;
use super::log::Area;
use super::{Core, Job, UiEvent};
use crate::config::ProxyScope;
use crate::mega::account::preview_import;
use crate::mega::links::{extract_links, parse_mega_link, MegaLink};
use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hit {
    pub email: String,
    pub handle: String,
    pub path: String,
    pub size: u64,
    pub is_dir: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum CheckResult {
    Ok,
    NeedsCode,
    Refused,
    Unreachable,
}

impl CheckResult {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ok => "Checked",
            Self::NeedsCode => "Needs a two-factor code",
            Self::Refused => "Sign-in refused",
            Self::Unreachable => "MEGA could not be reached",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CheckReport {
    pub rows: Vec<(String, CheckResult, String)>,
    pub finished: bool,
}

impl CheckReport {
    pub fn counts(&self) -> BTreeMap<CheckResult, usize> {
        let mut out = BTreeMap::new();
        for (_, r, _) in &self.rows {
            *out.entry(*r).or_default() += 1;
        }
        out
    }

    pub fn text(&self, only: Option<CheckResult>) -> String {
        self.rows
            .iter()
            .filter(|(_, r, _)| only.is_none_or(|o| o == *r))
            .map(|(email, r, detail)| {
                if detail.is_empty() {
                    format!("{email}: {}\n", r.label())
                } else {
                    format!("{email}: {} ({detail})\n", r.label())
                }
            })
            .collect()
    }
}

/// Drops handles that lie inside another selected folder.
pub fn outermost(tree: &crate::mega::account::Drive, handles: &[String]) -> Vec<String> {
    let set: HashSet<&String> = handles.iter().collect();
    handles
        .iter()
        .filter(|h| {
            let mut cur = tree.nodes.get(*h).map(|n| &n.parent);
            while let Some(p) = cur {
                if set.contains(p) {
                    return false;
                }
                cur = tree.nodes.get(p).map(|n| &n.parent);
            }
            tree.nodes.contains_key(*h)
        })
        .cloned()
        .collect()
}

impl Core {
    /// Runs `work` on an account in the background and reports how it went.
    fn on_drive<F, R>(self: &Arc<Self>, email: &str, label: &str, work: F)
    where
        F: FnOnce(Arc<Self>, Arc<OpenAccount>, Arc<Job>) -> R + Send + 'static,
        R: std::future::Future<Output = Result<String, String>> + Send + 'static,
    {
        let (core, email, guard) = (Arc::clone(self), email.to_string(), self.job(label));
        self.spawn(async move {
            let result = match core.with_account(&email).await {
                Ok(open) => work(Arc::clone(&core), open, Arc::clone(&guard.job)).await,
                Err(e) => Err(e),
            };
            core.accounts.save_tree(&core.vault, &email);
            match result {
                Ok(text) if text.is_empty() => {}
                Ok(text) => core.toast(text),
                Err(e) => core.fail(e),
            }
            core.repaint();
        });
    }

    pub fn drive_new_folder(self: &Arc<Self>, email: &str, parent: String, name: String) {
        self.on_drive(
            email,
            "Creating the folder",
            move |_, open, _job| async move {
                open.session.mkdir(&open.drive, &parent, &name).await?;
                Ok(format!("Created \"{name}\""))
            },
        );
    }

    pub fn drive_rename(self: &Arc<Self>, email: &str, handle: String, name: String) {
        self.on_drive(email, "Renaming", move |_, open, _job| async move {
            open.session.rename(&open.drive, &handle, &name).await?;
            Ok(format!("Renamed to \"{name}\""))
        });
    }

    /// Moves items to the Rubbish Bin, or deletes them for good.
    pub fn drive_delete(self: &Arc<Self>, email: &str, handles: Vec<String>, permanent: bool) {
        self.on_drive(email, "Deleting", move |core, open, job| async move {
            let (handles, trash) = {
                let tree = open.drive.read().unwrap();
                (outermost(&tree, &handles), tree.trash.clone())
            };
            let total = handles.len();
            for (i, h) in handles.iter().enumerate() {
                if job.is_cancelled() {
                    return Err(format!("Stopped after deleting {i} of {total}"));
                }
                job.set_label(format!("Deleting {} of {total}", i + 1));
                if permanent {
                    open.session.delete(&open.drive, h).await?;
                } else {
                    open.session.move_node(&open.drive, h, &trash).await?;
                }
            }
            core.refresh_space(&open).await;
            Ok(if permanent {
                format!("{} deleted for good", crate::transfer::count(total, "item"))
            } else {
                format!(
                    "{} moved to the Rubbish Bin",
                    crate::transfer::count(total, "item")
                )
            })
        });
    }

    /// Creates links where needed and copies them all.
    pub fn drive_copy_links(self: &Arc<Self>, email: &str, handles: Vec<String>) {
        self.on_drive(email, "Creating links", move |core, open, job| async move {
            let mut links = Vec::new();
            for (i, h) in handles.iter().enumerate() {
                if job.is_cancelled() {
                    return Err(format!(
                        "Stopped after {}. Nothing was copied",
                        crate::transfer::count(i, "link")
                    ));
                }
                job.set_label(format!("Creating link {} of {}", i + 1, handles.len()));
                links.push(open.session.create_link(&open.drive, h).await?);
            }
            let text = match links.len() {
                1 => "Public link copied".to_string(),
                n => format!("{n} public links copied"),
            };
            core.emit(UiEvent::Copy(links.join("\n"), text));
            Ok(String::new())
        });
    }

    pub fn drive_revoke_links(self: &Arc<Self>, email: &str, handles: Vec<String>) {
        self.on_drive(email, "Removing links", move |_, open, job| async move {
            for (i, h) in handles.iter().enumerate() {
                if job.is_cancelled() {
                    return Err(format!(
                        "Stopped after removing {}",
                        crate::transfer::count(i, "link")
                    ));
                }
                open.session.revoke_link(&open.drive, h).await?;
            }
            Ok(format!(
                "{} removed",
                crate::transfer::count(handles.len(), "link")
            ))
        });
    }

    /// Copies or moves items to a folder in the same or another account. Between accounts
    /// the copy goes through a temporary link, and originals only leave after every copy
    /// was confirmed.
    pub fn drive_transfer(
        self: &Arc<Self>,
        from: String,
        handles: Vec<String>,
        to: String,
        target: String,
        remove: bool,
    ) {
        let label = if remove { "Moving" } else { "Copying" };
        let done = if remove { "moved" } else { "copied" };
        self.on_drive(&from.clone(), label, move |core, source, job| async move {
            let handles = {
                let tree = source.drive.read().unwrap();
                if from == to && handles.iter().any(|h| tree.is_inside(&target, h)) {
                    return Err("A folder cannot be placed inside itself".into());
                }
                outermost(&tree, &handles)
            };
            let total = handles.len();
            if from == to {
                for h in &handles {
                    if job.is_cancelled() {
                        return Err("Stopped".into());
                    }
                    if remove {
                        source.session.move_node(&source.drive, h, &target).await?;
                    } else {
                        source.session.copy_node(&source.drive, h, &target).await?;
                    }
                }
                core.refresh_space(&source).await;
                return Ok(format!("{} {done}", crate::transfer::count(total, "item")));
            }
            let dest = core.with_account(&to).await?;
            let api = core.api(ProxyScope::Accounts)?;
            for (i, h) in handles.iter().enumerate() {
                if job.is_cancelled() {
                    return Err(format!(
                        "Stopped after {i} of {total}. No original was removed"
                    ));
                }
                job.set_label(format!("{label} {} of {total}", i + 1));
                let (had_link, size) = {
                    let tree = source.drive.read().unwrap();
                    (tree.public_url(h).is_some(), tree.total_size(h))
                };
                let link = source.session.create_link(&source.drive, h).await?;
                let copied = async {
                    let found = preview_import(&api, &link).await?;
                    if found.size != size {
                        return Err("The source changed while it was copied".to_string());
                    }
                    let copy = dest.session.import(&dest.drive, &found, &target).await?;
                    let tree = dest.drive.read().unwrap();
                    if tree.total_size(&copy) != size {
                        return Err("The copy is incomplete".into());
                    }
                    Ok(())
                }
                .await;
                if !had_link {
                    let _ = source.session.revoke_link(&source.drive, h).await;
                }
                copied?;
            }
            if remove {
                let trash = source.drive.read().unwrap().trash.clone();
                for h in &handles {
                    source.session.move_node(&source.drive, h, &trash).await?;
                }
            }
            core.refresh_space(&source).await;
            core.refresh_space(&dest).await;
            core.accounts.save_tree(&core.vault, &to);
            let note = if remove {
                ". The originals are in the Rubbish Bin"
            } else {
                ""
            };
            Ok(format!(
                "{} {done} to {to}{note}",
                crate::transfer::count(total, "item")
            ))
        });
    }

    /// Permanently deletes everything in the drive and its Rubbish Bin, but only if the
    /// contents are still what the user reviewed.
    pub fn drive_empty(self: &Arc<Self>, email: &str, reviewed: usize, trash_only: bool) {
        self.on_drive(email, "Emptying", move |core, open, job| async move {
            core.reload_drive(&open).await.map_err(|e| e.to_string())?;
            let (items, count) = {
                let tree = open.drive.read().unwrap();
                let mut items: Vec<String> = Vec::new();
                let mut count = 0;
                let roots = if trash_only {
                    vec![&tree.trash]
                } else {
                    vec![&tree.root, &tree.trash]
                };
                for root in roots {
                    count += tree.subtree(root).len().saturating_sub(1);
                    items.extend(tree.children_of(root).map(|n| n.handle.clone()));
                }
                (items, count)
            };
            if count != reviewed {
                return Err(
                    "The drive's contents changed since you reviewed them. Nothing was deleted"
                        .into(),
                );
            }
            for h in items {
                if job.is_cancelled() {
                    return Err("Stopped. Some items were already deleted".into());
                }
                open.session.delete(&open.drive, &h).await?;
            }
            core.refresh_space(&open).await;
            Ok(format!("{} deleted", crate::transfer::count(count, "item")))
        });
    }

    pub fn drive_download(self: &Arc<Self>, email: String, handles: Vec<String>, dir: PathBuf) {
        let (core, job) = (Arc::clone(self), self.job("Reading the drive"));
        self.spawn(async move {
            let _job = job;
            if let Err(e) = Arc::clone(&core)
                .queue_from_drive(email, handles, dir)
                .await
            {
                core.fail(e);
            }
        });
    }

    pub fn refresh_account(self: &Arc<Self>, email: &str) {
        self.on_drive(
            email,
            "Refreshing the account",
            |core, open, _job| async move {
                core.reload_drive(&open).await.map_err(|e| e.to_string())?;
                Ok(String::new())
            },
        );
    }

    /// Deletes the item behind a finished upload.
    pub fn delete_uploaded(self: &Arc<Self>, email: String, handle: String) {
        let done = handle.clone();
        self.on_drive(
            &email,
            "Deleting from MEGA",
            move |core, open, _job| async move {
                open.session.delete(&open.drive, &handle).await?;
                core.refresh_space(&open).await;
                let ids: Vec<uuid::Uuid> = core
                    .history
                    .entries
                    .read()
                    .unwrap()
                    .iter()
                    .filter(|e| e.remote.as_ref() == Some(&done))
                    .map(|e| e.id)
                    .collect();
                for id in ids {
                    core.history.update(id, |e| {
                        e.deleted_remotely = true;
                        e.public_link = None;
                    });
                }
                core.store
                    .write()
                    .unwrap()
                    .items
                    .retain(|i| i.remote.as_ref() != Some(&done));
                Ok("Deleted from MEGA".into())
            },
        );
    }

    /// Signs in to each account, refreshing its space and saved tree. Accounts without a
    /// saved session are signed out again afterwards.
    pub async fn check_accounts(self: Arc<Self>, emails: Vec<String>) {
        let total = emails.len();
        let job = self.job(format!(
            "Checking {}",
            crate::transfer::count(total, "account")
        ));
        *self.check.write().unwrap() = CheckReport::default();
        for (i, email) in emails.iter().enumerate() {
            if job.is_cancelled() {
                break;
            }
            job.set_label(format!("Checking account {} of {total}", i + 1));
            let was_open = self.accounts.connected(email).is_some();
            let had_session = self
                .accounts
                .get(email)
                .is_some_and(|a| a.session.is_some());
            let result = match self.open_account(email, None).await {
                Ok(open) if was_open => self.reload_drive(&open).await,
                Ok(_) => Ok(()),
                Err(e) => Err(e),
            };
            if !was_open && result.is_ok() {
                self.close_account(email, !had_session).await;
            }
            let row = match result {
                Ok(()) => (CheckResult::Ok, String::new()),
                Err(OpenError::CodeRequired) => (CheckResult::NeedsCode, String::new()),
                Err(OpenError::Denied(e)) => (CheckResult::Refused, e),
                Err(OpenError::Network(e)) => (CheckResult::Unreachable, e),
            };
            self.check
                .write()
                .unwrap()
                .rows
                .push((email.clone(), row.0, row.1));
            self.repaint();
        }
        let (ok, asked) = {
            let mut report = self.check.write().unwrap();
            report.finished = true;
            let ok = report.rows.iter().filter(|r| r.1 == CheckResult::Ok);
            (ok.count(), report.rows.len())
        };
        self.toast(match asked - ok {
            0 => format!("{} checked", crate::transfer::count(ok, "account")),
            bad => format!("{ok} checked, {bad} with problems. See Last Check"),
        });
        self.add_log(Area::Account, "Account check finished");
        self.trigger(Event::Checks);
        self.repaint();
    }

    /// Accounts whose saved session MEGA rejected.
    pub fn expired_sessions(&self) -> Vec<String> {
        let list = self.accounts.list.read().unwrap();
        list.iter()
            .filter(|a| a.session.is_some() && matches!(a.status, AccountStatus::Failed(_)))
            .map(|a| a.email.clone())
            .collect()
    }

    /// Finds names, or the owners of pasted public links, in every saved drive.
    pub fn search_drives(&self, query: &str) -> Vec<Hit> {
        const LIMIT: usize = 500;
        let links: HashSet<String> = extract_links(query)
            .iter()
            .filter_map(|l| match parse_mega_link(l).ok()? {
                MegaLink::File { handle, .. } | MegaLink::Folder { handle, .. } => Some(handle),
                MegaLink::FolderFile { .. } => None,
            })
            .collect();
        let words: Vec<String> = query
            .to_lowercase()
            .split_whitespace()
            .map(str::to_string)
            .collect();
        let mut hits = Vec::new();
        for email in self.accounts.emails() {
            let Some(tree) = self.accounts.tree(&self.vault, &email) else {
                continue;
            };
            let tree = tree.read().unwrap();
            let mut found: Vec<Hit> = tree
                .nodes
                .values()
                .filter(|n| {
                    use crate::mega::account::NodeKind;
                    if !matches!(n.kind, NodeKind::File | NodeKind::Folder) {
                        return false;
                    }
                    if !links.is_empty() {
                        return n.public.as_ref().is_some_and(|p| links.contains(p));
                    }
                    let name = n.name.to_lowercase();
                    !words.is_empty() && words.iter().all(|w| name.contains(w))
                })
                .take(LIMIT)
                .map(|n| Hit {
                    email: email.clone(),
                    handle: n.handle.clone(),
                    path: tree.path_of(&n.handle),
                    size: n.size,
                    is_dir: n.is_dir(),
                })
                .collect();
            found.sort_by(|a, b| a.path.cmp(&b.path));
            hits.extend(found);
            if hits.len() >= LIMIT {
                hits.truncate(LIMIT);
                break;
            }
        }
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mega::fake::{FakeMega, EMAIL, PASSWORD};
    use std::time::Duration;

    async fn idle(core: &Core) {
        tokio::time::sleep(Duration::from_millis(30)).await;
        while !core.jobs.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn drive_operations_end_to_end() {
        let fake = FakeMega::start().await;
        let core = Core::for_tests(&fake.base).await;
        core.accounts
            .import(&[(EMAIL.into(), PASSWORD.into())], false, true);
        let open = core.with_account(EMAIL).await.unwrap();
        let root = open.drive.read().unwrap().root.clone();
        core.drive_new_folder(EMAIL, root.clone(), "A".into());
        core.drive_new_folder(EMAIL, root.clone(), "B".into());
        idle(&core).await;
        let find = |name: &str| {
            let tree = open.drive.read().unwrap();
            tree.nodes
                .values()
                .find(|n| n.name == name)
                .map(|n| n.handle.clone())
        };
        let (a, b) = (find("A").unwrap(), find("B").unwrap());

        // Moving a folder into itself is refused, moving into a sibling works.
        core.drive_transfer(EMAIL.into(), vec![a.clone()], EMAIL.into(), a.clone(), true);
        idle(&core).await;
        assert!(core
            .take_events()
            .iter()
            .any(|e| matches!(e, UiEvent::Error(_))));
        core.drive_transfer(EMAIL.into(), vec![a.clone()], EMAIL.into(), b.clone(), true);
        idle(&core).await;
        assert_eq!(open.drive.read().unwrap().path_of(&a), "/B/A");

        let hits = core.search_drives("a");
        assert_eq!(
            hits.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(),
            ["/B/A"]
        );
        core.take_events();
        core.drive_copy_links(EMAIL, vec![b.clone()]);
        idle(&core).await;
        let link = core
            .take_events()
            .into_iter()
            .find_map(|e| match e {
                UiEvent::Copy(link, _) => Some(link),
                _ => None,
            })
            .unwrap();
        assert_eq!(core.search_drives(&link)[0].handle, b);

        // A selected child is covered by its selected parent.
        assert_eq!(
            outermost(&open.drive.read().unwrap(), &[a.clone(), b.clone()]),
            [b.clone()]
        );
        core.drive_delete(EMAIL, vec![a.clone(), b.clone()], false);
        idle(&core).await;
        let trash = open.drive.read().unwrap().trash.clone();
        assert!(open.drive.read().unwrap().is_inside(&a, &trash));
        core.drive_empty(EMAIL, 99, false);
        idle(&core).await;
        assert!(find("B").is_some(), "a changed drive is left alone");
        core.drive_empty(EMAIL, 2, false);
        idle(&core).await;
        assert!(find("B").is_none());

        Arc::clone(&core)
            .check_accounts(vec![EMAIL.into(), "x@example.com".into()])
            .await;
        let report = core.check.read().unwrap().clone();
        assert_eq!(report.counts()[&CheckResult::Ok], 1);
        assert_eq!(report.counts()[&CheckResult::Refused], 1);
        assert!(report.text(Some(CheckResult::Ok)).starts_with(EMAIL));
    }
}
