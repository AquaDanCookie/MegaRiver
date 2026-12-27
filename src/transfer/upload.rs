//! Turns what the user picked into separate uploads: whole files, numbered parts, folders
//! kept together or spread out, plus checksum and metadata files that travel with them.

use crate::mega::account::Space;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreeFile {
    /// Path below the folder, with `/` separators.
    pub rel: String,
    pub size: u64,
    pub modified: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    File {
        path: PathBuf,
        /// The byte range this upload covers. Whole files start at 0.
        offset: u64,
        len: u64,
        modified: i64,
        /// `(number, total)` of a split file.
        part: Option<(u32, u32)>,
    },
    Folder {
        root: PathBuf,
        files: Vec<TreeFile>,
        dirs: Vec<String>,
    },
    Text {
        body: String,
    },
    Import {
        link: String,
        size: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadSpec {
    pub account: String,
    /// Handle of the destination folder. `None` is the drive root.
    pub base: Option<String>,
    /// Folders to create below the destination.
    pub remote_dir: String,
    pub name: String,
    pub source: Source,
    pub public_link: bool,
    pub previews: bool,
    /// Delete the local original once it is uploaded in full.
    pub delete_source: bool,
    pub batch: Uuid,
}

impl UploadSpec {
    pub fn size(&self) -> u64 {
        match &self.source {
            Source::File { len, .. } => *len,
            Source::Folder { files, .. } => files.iter().map(|f| f.size).sum(),
            Source::Text { body } => body.len() as u64,
            Source::Import { size, .. } => *size,
        }
    }

    pub fn local_path(&self) -> PathBuf {
        match &self.source {
            Source::File { path, .. } => path.clone(),
            Source::Folder { root, .. } => root.clone(),
            _ => PathBuf::new(),
        }
    }
}

pub fn modified_secs(meta: &std::fs::Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    meta.mtime()
}

/// A file or folder picked for upload, with everything found inside it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Input {
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: i64,
    pub files: Vec<TreeFile>,
    pub dirs: Vec<String>,
}

impl Input {
    /// Reads a file or walks a folder. Symlinks are skipped so an upload never leaves the
    /// chosen folder.
    pub fn scan(path: &Path) -> Result<Self, String> {
        let fail = |e: std::io::Error| format!("Could not read {}: {e}", path.display());
        let meta = std::fs::metadata(path).map_err(fail)?;
        let mut input = Self {
            path: path.to_path_buf(),
            is_dir: meta.is_dir(),
            size: meta.len(),
            modified: modified_secs(&meta),
            ..Default::default()
        };
        if !input.is_dir {
            return Ok(input);
        }
        let mut stack = vec![String::new()];
        while let Some(rel) = stack.pop() {
            for entry in std::fs::read_dir(path.join(&rel)).map_err(fail)? {
                let entry = entry.map_err(fail)?;
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|n| format!("{n:?} is not a valid UTF-8 name"))?;
                let child = if rel.is_empty() {
                    name
                } else {
                    format!("{rel}/{name}")
                };
                let kind = entry.file_type().map_err(fail)?;
                if kind.is_dir() {
                    input.dirs.push(child.clone());
                    stack.push(child);
                } else if kind.is_file() {
                    let meta = entry.metadata().map_err(fail)?;
                    input.files.push(TreeFile {
                        rel: child,
                        size: meta.len(),
                        modified: modified_secs(&meta),
                    });
                }
            }
        }
        input.files.sort_by(|a, b| a.rel.cmp(&b.rel));
        input.dirs.sort();
        input.size = input.files.iter().map(|f| f.size).sum();
        Ok(input)
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map_or_else(|| "upload".into(), |n| n.to_string_lossy().into_owned())
    }

    /// Drops everything the user unticked, by path below the folder.
    pub fn without(&self, excluded: &HashSet<String>) -> Self {
        let kept = |rel: &str| {
            !excluded.iter().any(|x| {
                rel == x
                    || rel
                        .strip_prefix(x.as_str())
                        .is_some_and(|r| r.starts_with('/'))
            })
        };
        let mut out = self.clone();
        out.files.retain(|f| kept(&f.rel));
        out.dirs.retain(|d| kept(d));
        if out.is_dir {
            out.size = out.files.iter().map(|f| f.size).sum();
        }
        out
    }
}

#[derive(Debug, Clone)]
pub struct BatchOptions {
    /// `None` lets free space decide.
    pub account: Option<String>,
    pub base: Option<String>,
    pub remote_dir: String,
    /// Different name on MEGA for a single selected folder.
    pub folder_name: String,
    pub split_files: bool,
    pub split_folders: bool,
    pub split_bytes: u64,
    /// Upload just this part of a single file.
    pub only_part: Option<u32>,
    pub keep_together: bool,
    pub public_link: bool,
    pub previews: bool,
    pub delete_source: bool,
    /// Checksums by source path, for the `.sha1` file next to part 1.
    pub checksums: HashMap<PathBuf, String>,
    /// Metadata reports by source path, uploaded as TXT next to the video.
    pub reports: HashMap<PathBuf, String>,
    pub imports: Vec<(String, String, u64)>,
}

/// Uploads that must land in the same account, such as part 1 and its checksum.
struct Group {
    bytes: u64,
    specs: Vec<UploadSpec>,
}

pub fn part_count(size: u64, part: u64) -> u32 {
    size.div_ceil(part.max(1)).max(1) as u32
}

fn join_remote(a: &str, b: &str) -> String {
    match (a.trim_end_matches('/'), b.trim_matches('/')) {
        (a, "") => a.to_string(),
        ("", b) if a.starts_with('/') => format!("/{b}"),
        ("", b) => b.to_string(),
        (a, b) => format!("{a}/{b}"),
    }
}

fn plan_groups(inputs: &[Input], opt: &BatchOptions) -> Result<Vec<Group>, String> {
    let batch = Uuid::new_v4();
    let spec = |name: String, remote_dir: String, source: Source| UploadSpec {
        account: String::new(),
        base: opt.base.clone(),
        remote_dir,
        name,
        source,
        public_link: opt.public_link,
        previews: opt.previews,
        delete_source: opt.delete_source,
        batch,
    };
    let group = |specs: Vec<UploadSpec>| Group {
        bytes: specs.iter().map(UploadSpec::size).sum(),
        specs,
    };
    let mut groups = Vec::new();
    let add_file = |groups: &mut Vec<Group>, path: &Path, size: u64, modified: i64, dir: &str| {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let count = if opt.split_files {
            part_count(size, opt.split_bytes)
        } else {
            1
        };
        let report = |dir: &str| {
            opt.reports.get(path).map(|body| {
                let mut s = spec(
                    format!("{name}.txt"),
                    dir.to_string(),
                    Source::Text { body: body.clone() },
                );
                s.delete_source = false;
                s.public_link = false;
                s
            })
        };
        if count == 1 {
            let whole = Source::File {
                path: path.to_path_buf(),
                offset: 0,
                len: size,
                modified,
                part: None,
            };
            let mut specs = vec![spec(name.clone(), dir.to_string(), whole)];
            specs.extend(report(dir));
            groups.push(group(specs));
            return;
        }
        // Parts share a folder named after the file unless a folder was typed with a
        // trailing slash.
        let dir = if opt.remote_dir.ends_with('/') {
            dir.to_string()
        } else {
            join_remote(dir, &name)
        };
        let wanted = |n: &u32| opt.only_part.is_none_or(|only| only == *n);
        for (i, n) in (1..=count).filter(wanted).enumerate() {
            let offset = (n as u64 - 1) * opt.split_bytes;
            let source = Source::File {
                path: path.to_path_buf(),
                offset,
                len: opt.split_bytes.min(size - offset),
                modified,
                part: Some((n, count)),
            };
            let mut part = spec(format!("{name}.part{n}-{count}"), dir.clone(), source);
            part.previews = false;
            // One part of several never justifies deleting the original.
            part.delete_source = opt.delete_source && opt.only_part.is_none();
            let mut specs = vec![part];
            if i == 0 {
                specs.extend(report(&dir));
                if let Some(sum) = opt.checksums.get(path).filter(|_| n == 1) {
                    let body = Source::Text { body: sum.clone() };
                    let mut s = spec(format!("{name}.sha1"), dir.clone(), body);
                    s.delete_source = false;
                    s.public_link = false;
                    specs.push(s);
                }
            }
            groups.push(group(specs));
        }
    };

    for input in inputs {
        if !input.is_dir {
            add_file(
                &mut groups,
                &input.path,
                input.size,
                input.modified,
                &opt.remote_dir,
            );
            continue;
        }
        let renamed = opt.folder_name.trim();
        let folder_name = if inputs.len() == 1 && !renamed.is_empty() {
            renamed.to_string()
        } else {
            input.name()
        };
        if !opt.split_folders {
            let source = Source::Folder {
                root: input.path.clone(),
                files: input.files.clone(),
                dirs: input.dirs.clone(),
            };
            groups.push(group(vec![spec(
                folder_name,
                opt.remote_dir.clone(),
                source,
            )]));
            continue;
        }
        split_folder(
            input,
            "",
            &join_remote(&opt.remote_dir, &folder_name),
            opt,
            &mut groups,
            &spec,
            &add_file,
        );
    }
    for (link, name, size) in &opt.imports {
        let source = Source::Import {
            link: link.clone(),
            size: *size,
        };
        let mut s = spec(name.clone(), opt.remote_dir.clone(), source);
        s.delete_source = false;
        groups.push(group(vec![s]));
    }

    let mut names = HashSet::new();
    for s in groups.iter().flat_map(|g| &g.specs) {
        if s.name.is_empty() || s.name.contains('/') {
            return Err(format!("\"{}\" cannot be used as a name on MEGA", s.name));
        }
        if !names.insert((s.remote_dir.clone(), s.name.clone())) {
            return Err(format!(
                "Two selected items would both be named \"{}\"",
                s.name
            ));
        }
    }
    if groups.is_empty() {
        return Err("Nothing is selected to upload".into());
    }
    Ok(groups)
}

/// Each first-level file and subfolder becomes its own upload. Subfolders over the size
/// limit are divided again.
fn split_folder(
    input: &Input,
    prefix: &str,
    remote: &str,
    opt: &BatchOptions,
    groups: &mut Vec<Group>,
    spec: &impl Fn(String, String, Source) -> UploadSpec,
    add_file: &impl Fn(&mut Vec<Group>, &Path, u64, i64, &str),
) {
    let below = |rel: &str| -> Option<String> {
        if prefix.is_empty() {
            Some(rel.to_string())
        } else {
            rel.strip_prefix(prefix)?
                .strip_prefix('/')
                .map(str::to_string)
        }
    };
    let mut sub = std::collections::BTreeSet::new();
    for f in &input.files {
        match below(&f.rel) {
            Some(rest) => match rest.split_once('/') {
                Some((dir, _)) => {
                    sub.insert(dir.to_string());
                }
                None => add_file(groups, &input.path.join(&f.rel), f.size, f.modified, remote),
            },
            None => continue,
        }
    }
    sub.extend(
        input
            .dirs
            .iter()
            .filter_map(|d| below(d))
            .filter(|d| !d.contains('/')),
    );
    for dir in sub {
        let full = if prefix.is_empty() {
            dir.clone()
        } else {
            format!("{prefix}/{dir}")
        };
        let inside = |rel: &str| {
            rel.strip_prefix(full.as_str())
                .and_then(|r| r.strip_prefix('/'))
                .map(str::to_string)
        };
        let files: Vec<TreeFile> = input
            .files
            .iter()
            .filter_map(|f| {
                Some(TreeFile {
                    rel: inside(&f.rel)?,
                    ..f.clone()
                })
            })
            .collect();
        let size: u64 = files.iter().map(|f| f.size).sum();
        if size > opt.split_bytes && files.len() > 1 {
            split_folder(
                input,
                &full,
                &format!("{remote}/{dir}"),
                opt,
                groups,
                spec,
                add_file,
            );
        } else {
            let source = Source::Folder {
                root: input.path.join(&full),
                files,
                dirs: input.dirs.iter().filter_map(|d| inside(d)).collect(),
            };
            let specs = vec![spec(dir, remote.to_string(), source)];
            groups.push(Group { bytes: size, specs });
        }
    }
}

/// Builds the uploads and gives each one an account. `accounts` lists candidates in order
/// with the space left after everything already queued.
pub fn plan(
    inputs: &[Input],
    opt: &BatchOptions,
    accounts: &[(String, Space)],
) -> Result<Vec<UploadSpec>, String> {
    let groups = plan_groups(inputs, opt)?;
    let mut free: Vec<(&String, u64)> = accounts.iter().map(|(e, s)| (e, s.free())).collect();
    let mut out = Vec::new();
    if opt.account.is_some() || opt.keep_together {
        let total: u64 = groups.iter().map(|g| g.bytes).sum();
        let account = match &opt.account {
            Some(a) => {
                if let Some((_, left)) = free.iter().find(|(e, _)| *e == a) {
                    if *left < total {
                        return Err(format!(
                            "{a} has {} free, but this upload needs {}",
                            super::format_bytes(*left),
                            super::format_bytes(total)
                        ));
                    }
                }
                a.clone()
            }
            None => free
                .iter()
                .find(|(_, left)| *left >= total)
                .map(|(e, _)| e.to_string())
                .ok_or_else(|| no_room(total, &free))?,
        };
        for g in groups {
            out.extend(g.specs.into_iter().map(|mut s| {
                s.account = account.clone();
                s
            }));
        }
        return Ok(out);
    }
    for g in groups {
        let slot = free
            .iter_mut()
            .find(|(_, left)| *left >= g.bytes)
            .map(|(e, left)| {
                *left -= g.bytes;
                e.to_string()
            });
        let account = slot.ok_or_else(|| no_room(g.bytes, &free))?;
        for mut s in g.specs {
            s.account = account.clone();
            // Automatic placement always targets the drive root.
            s.base = None;
            out.push(s);
        }
    }
    Ok(out)
}

fn no_room(need: u64, free: &[(&String, u64)]) -> String {
    let largest = free.iter().map(|(_, l)| *l).max().unwrap_or(0);
    format!(
        "No account has room for {}. The most free space on one account is {}",
        super::format_bytes(need),
        super::format_bytes(largest)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> BatchOptions {
        BatchOptions {
            account: None,
            base: None,
            remote_dir: String::new(),
            folder_name: String::new(),
            split_files: false,
            split_folders: false,
            split_bytes: 100,
            only_part: None,
            keep_together: false,
            public_link: true,
            previews: true,
            delete_source: true,
            checksums: HashMap::new(),
            reports: HashMap::new(),
            imports: Vec::new(),
        }
    }

    fn file(name: &str, size: u64) -> Input {
        Input {
            path: PathBuf::from("/data").join(name),
            size,
            ..Default::default()
        }
    }

    fn tree(files: &[(&str, u64)], dirs: &[&str]) -> Input {
        Input {
            path: "/data/Show".into(),
            is_dir: true,
            size: files.iter().map(|f| f.1).sum(),
            files: files
                .iter()
                .map(|(rel, size)| TreeFile {
                    rel: rel.to_string(),
                    size: *size,
                    modified: 0,
                })
                .collect(),
            dirs: dirs.iter().map(|d| d.to_string()).collect(),
            ..Default::default()
        }
    }

    fn accounts(free: &[u64]) -> Vec<(String, Space)> {
        free.iter()
            .enumerate()
            .map(|(i, f)| (format!("a{i}"), Space { used: 0, total: *f }))
            .collect()
    }

    fn placed(specs: &[UploadSpec]) -> Vec<(String, String, String)> {
        specs
            .iter()
            .map(|s| (s.account.clone(), s.remote_dir.clone(), s.name.clone()))
            .collect()
    }

    #[test]
    fn split_parts_fill_accounts_and_the_checksum_stays_with_part_one() {
        let mut opt = options();
        opt.split_files = true;
        opt.checksums.insert("/data/big.bin".into(), "a".repeat(40));
        let specs = plan(&[file("big.bin", 250)], &opt, &accounts(&[150, 1000])).unwrap();
        let s = |a: &str, n: &str| (a.to_string(), "big.bin".to_string(), n.to_string());
        assert_eq!(
            placed(&specs),
            [
                s("a0", "big.bin.part1-3"),
                s("a0", "big.bin.sha1"),
                s("a1", "big.bin.part2-3"),
                s("a1", "big.bin.part3-3"),
            ]
        );
        assert_eq!(specs[3].size(), 50);
        assert!(specs[0].delete_source && !specs[1].delete_source);

        opt.only_part = Some(2);
        let one = plan(&[file("big.bin", 250)], &opt, &accounts(&[1000])).unwrap();
        assert_eq!(one.len(), 1);
        assert!(
            !one[0].delete_source,
            "uploading one part keeps the original"
        );
    }

    #[test]
    fn folders_stay_whole_or_split_by_size() {
        let show = tree(
            &[
                ("readme.txt", 5),
                ("s1/e1", 60),
                ("s1/e2", 70),
                ("s2/e1", 40),
            ],
            &["empty", "s1", "s2"],
        );
        let mut opt = options();
        opt.folder_name = "Renamed".into();
        let whole = plan(&[show.clone()], &opt, &accounts(&[1000])).unwrap();
        assert_eq!(placed(&whole), [("a0".into(), "".into(), "Renamed".into())]);

        opt.folder_name.clear();
        opt.split_folders = true;
        opt.remote_dir = "/Backup".into();
        let specs = plan(&[show.clone()], &opt, &accounts(&[75, 80, 1000])).unwrap();
        let p = |a: &str, d: &str, n: &str| (a.to_string(), d.to_string(), n.to_string());
        assert_eq!(
            placed(&specs),
            [
                p("a0", "/Backup/Show", "readme.txt"),
                p("a0", "/Backup/Show", "empty"),
                p("a0", "/Backup/Show/s1", "e1"),
                p("a1", "/Backup/Show/s1", "e2"),
                p("a2", "/Backup/Show", "s2"),
            ]
        );

        opt.keep_together = true;
        let together = plan(&[show], &opt, &accounts(&[75, 80, 1000])).unwrap();
        assert!(together.iter().all(|s| s.account == "a2"));
    }

    #[test]
    fn reports_conflicts_and_missing_space() {
        let opt = options();
        let twice = [file("a", 1), file("a", 1)];
        assert!(plan(&twice, &opt, &accounts(&[10]))
            .unwrap_err()
            .contains("both be named"));
        let err = plan(&[file("a", 5000)], &opt, &accounts(&[10, 2048])).unwrap_err();
        assert!(err.contains("2.0 KB"), "{err}");
        assert!(plan(&[], &opt, &accounts(&[10])).is_err());
    }

    #[test]
    fn unticked_branches_are_left_out() {
        let show = tree(
            &[("s1/e1", 60), ("s10/e1", 1), ("s1/x/e2", 7)],
            &["s1", "s1/x", "s10"],
        );
        let kept = show.without(&HashSet::from(["s1".to_string()]));
        assert_eq!((kept.files.len(), kept.size, kept.dirs.len()), (1, 1, 1));
    }
}
