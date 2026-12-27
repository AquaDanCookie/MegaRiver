//! Splits files into numbered volumes and joins them again.

use sha1::{Digest, Sha1};
use std::fs::File;
use std::io::{BufReader, Read, Write};
use std::path::{Path, PathBuf};

const BUFFER: usize = 1024 * 1024;

/// Called with bytes done and in total. Returning false stops the operation.
pub type Progress<'a> = &'a mut dyn FnMut(u64, u64) -> bool;

/// Splits `film.mkv.part2-5` into `("film.mkv", 2, 5)`.
pub fn parse_part_name(name: &str) -> Option<(&str, u32, u32)> {
    let at = name.to_ascii_lowercase().rfind(".part")?;
    let (n, count) = name[at + 5..].split_once('-')?;
    let number = |s: &str| {
        (!s.starts_with('0') && s.len() <= 5 && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u32>().ok())
            .flatten()
    };
    let (n, count) = (number(n)?, number(count)?);
    (at > 0 && n <= count).then_some((&name[..at], n, count))
}

pub fn strip_part_suffix(name: &str) -> &str {
    parse_part_name(name).map_or(name, |(base, _, _)| base)
}

fn sibling(path: &Path, name: &str) -> PathBuf {
    path.with_file_name(name)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A path that doesn't exist yet: `name.ext`, then `name (2).ext` and so on.
pub fn unused_path(path: &Path) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let ext = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (2..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !p.exists())
        .expect("some number is free")
}

/// Moves a file without ever replacing another one.
pub fn rename_new(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |p: &Path| std::ffi::CString::new(p.as_os_str().as_bytes());
    let (a, b) = (c(from)?, c(to)?);
    // SAFETY: both arguments are NUL-terminated strings that outlive the call.
    let done = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            a.as_ptr(),
            libc::AT_FDCWD,
            b.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if done == 0 {
        return Ok(());
    }
    let err = std::io::Error::last_os_error();
    match err.raw_os_error() {
        // Some network and FUSE filesystems lack the flag.
        Some(libc::EINVAL | libc::ENOSYS | libc::ENOTSUP) if !to.exists() => {
            std::fs::rename(from, to)
        }
        _ => Err(err),
    }
}

pub fn sha1_of(path: &Path, progress: Progress) -> Result<String, String> {
    let file = File::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    let total = file.metadata().map_err(|e| e.to_string())?.len();
    let mut reader = BufReader::with_capacity(BUFFER, file);
    let mut hash = Sha1::new();
    let mut buf = vec![0u8; BUFFER];
    let mut done = 0;
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("Read failed: {e}"))?;
        if n == 0 {
            return Ok(hex(&hash.finalize()));
        }
        hash.update(&buf[..n]);
        done += n as u64;
        if !progress(done, total) {
            return Err("Cancelled".into());
        }
    }
}

/// Files made by an operation that hasn't finished: deleted again unless it does.
struct Unfinished(Vec<PathBuf>);

impl Drop for Unfinished {
    fn drop(&mut self) {
        for p in &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Writes `name.part1-N` ... `name.partN-N` into `dir`, plus `name.sha1` when asked.
/// Existing files are never replaced.
pub fn split_file(
    input: &Path,
    dir: &Path,
    part_bytes: u64,
    checksum: bool,
    progress: Progress,
) -> Result<Vec<PathBuf>, String> {
    let name = input
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Choose a file to split")?;
    let mut src = File::open(input).map_err(|e| format!("Could not open the file: {e}"))?;
    let total = src.metadata().map_err(|e| e.to_string())?.len();
    let count = crate::transfer::upload::part_count(total, part_bytes);
    if part_bytes == 0 || count < 2 {
        return Err("The file already fits in one part".into());
    }
    if count > 10_000 {
        return Err("That would make more than 10,000 parts. Use a larger part size".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("Could not create the folder: {e}"))?;

    let mut made = Unfinished(Vec::new());
    let mut hash = checksum.then(Sha1::new);
    let mut buf = vec![0u8; BUFFER];
    let mut done = 0u64;
    let create = |path: &Path| {
        File::options()
            .write(true)
            .create_new(true)
            .open(path)
            .map_err(|e| format!("Could not create {}: {e}", path.display()))
    };
    for n in 1..=count {
        let path = dir.join(format!("{name}.part{n}-{count}"));
        let mut out = create(&path)?;
        made.0.push(path);
        let mut left = part_bytes.min(total - done);
        while left > 0 {
            let want = left.min(BUFFER as u64) as usize;
            src.read_exact(&mut buf[..want])
                .map_err(|e| format!("The file changed or could not be read: {e}"))?;
            out.write_all(&buf[..want])
                .map_err(|e| format!("Write failed: {e}"))?;
            if let Some(h) = &mut hash {
                h.update(&buf[..want]);
            }
            left -= want as u64;
            done += want as u64;
            if !progress(done, total) {
                return Err("Cancelled".into());
            }
        }
        out.sync_all().map_err(|e| format!("Write failed: {e}"))?;
    }
    if let Some(h) = hash {
        let path = dir.join(format!("{name}.sha1"));
        create(&path)?
            .write_all(hex(&h.finalize()).as_bytes())
            .map_err(|e| format!("Write failed: {e}"))?;
        made.0.push(path);
    }
    Ok(std::mem::take(&mut made.0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Checksum {
    Matches,
    Missing,
    Mismatch,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Joined {
    pub path: PathBuf,
    pub bytes: u64,
    pub checksum: Checksum,
}

/// Every part of the set `any` belongs to, in order. Understands `.partN-M` and the older
/// `.part001` names.
pub fn find_parts(any: &Path) -> Result<(String, Vec<PathBuf>), String> {
    let name = any
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Choose one of the parts")?;
    if let Some((base, _, count)) = parse_part_name(name) {
        let parts: Vec<PathBuf> = (1..=count)
            .map(|n| sibling(any, &format!("{base}.part{n}-{count}")))
            .collect();
        if let Some(missing) = parts.iter().position(|p| !p.is_file()) {
            return Err(format!("Part {} of {count} is missing", missing + 1));
        }
        return Ok((base.to_string(), parts));
    }
    let (base, digits) = name
        .rsplit_once(".part")
        .filter(|(b, d)| !b.is_empty() && !d.is_empty() && d.bytes().all(|c| c.is_ascii_digit()))
        .ok_or("This is not a numbered part")?;
    let width = digits.len();
    let parts: Vec<PathBuf> = (1..)
        .map(|n| sibling(any, &format!("{base}.part{n:0width$}")))
        .take_while(|p| p.is_file())
        .collect();
    if parts.is_empty() {
        return Err("Part 1 is missing".into());
    }
    Ok((base.to_string(), parts))
}

fn same_content(joined: &Path, parts: &[PathBuf], stop: &mut dyn FnMut(u64) -> bool) -> bool {
    let compare = || -> std::io::Result<bool> {
        let mut whole = File::open(joined)?;
        let (mut a, mut b) = (vec![0u8; BUFFER], vec![0u8; BUFFER]);
        let mut done = 0;
        for part in parts {
            let mut file = File::open(part)?;
            loop {
                let n = file.read(&mut a)?;
                if n == 0 {
                    break;
                }
                whole.read_exact(&mut b[..n])?;
                if a[..n] != b[..n] {
                    return Ok(false);
                }
                done += n as u64;
                if !stop(done) {
                    return Ok(false);
                }
            }
        }
        Ok(whole.read(&mut a[..1])? == 0)
    };
    let mut compare = compare;
    compare().unwrap_or(false)
}

/// Joins a complete set next to its parts and checks it against `name.sha1` if there is
/// one. Parts are only deleted after reading the joined file back and comparing it.
pub fn join_parts(
    any: &Path,
    output: Option<&Path>,
    delete_parts: bool,
    progress: Progress,
) -> Result<Joined, String> {
    let (base, parts) = find_parts(any)?;
    let output = match output {
        Some(p) => p.to_path_buf(),
        None => sibling(any, &base),
    };
    if output.exists() {
        return Err(format!("{} already exists", output.display()));
    }
    let sizes: Vec<u64> = parts
        .iter()
        .map(|p| std::fs::metadata(p).map(|m| m.len()))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("Could not read a part: {e}"))?;
    let total: u64 = sizes.iter().sum();
    let work = if delete_parts { total * 2 } else { total };

    let mut staged_name = output.file_name().ok_or("Invalid output name")?.to_owned();
    staged_name.push(".joining");
    let staged = output.with_file_name(staged_name);
    let guard = Unfinished(vec![staged.clone()]);
    let mut out =
        File::create(&staged).map_err(|e| format!("Could not create {}: {e}", staged.display()))?;
    let mut hash = Sha1::new();
    let mut buf = vec![0u8; BUFFER];
    let mut done = 0;
    for part in &parts {
        let mut src =
            File::open(part).map_err(|e| format!("Could not open {}: {e}", part.display()))?;
        loop {
            let n = src
                .read(&mut buf)
                .map_err(|e| format!("Read failed: {e}"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])
                .map_err(|e| format!("Write failed: {e}"))?;
            hash.update(&buf[..n]);
            done += n as u64;
            if !progress(done, work) {
                return Err("Cancelled".into());
            }
        }
    }
    if done != total {
        return Err("A part changed while it was being joined".into());
    }
    out.sync_all().map_err(|e| format!("Write failed: {e}"))?;
    drop(out);

    let actual = hex(&hash.finalize());
    let checksum = match std::fs::read_to_string(sibling(any, &format!("{base}.sha1"))) {
        Ok(text) => {
            let expected = text.split_whitespace().next().unwrap_or("").to_lowercase();
            if expected == actual {
                Checksum::Matches
            } else {
                Checksum::Mismatch
            }
        }
        Err(_) => Checksum::Missing,
    };
    let clean = delete_parts && checksum != Checksum::Mismatch;
    if clean && !same_content(&staged, &parts, &mut |n| progress(total + n, work)) {
        return Err("The joined file could not be verified. The parts were kept".into());
    }
    rename_new(&staged, &output)
        .map_err(|e| format!("Could not save {}: {e}", output.display()))?;
    drop(guard);
    if clean {
        for part in &parts {
            let _ = std::fs::remove_file(part);
        }
    }
    Ok(Joined {
        path: output,
        bytes: total,
        checksum,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("megariver_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    const GO: fn(u64, u64) -> bool = |_, _| true;

    #[test]
    fn part_names() {
        assert_eq!(parse_part_name("a.b.part2-5"), Some(("a.b", 2, 5)));
        assert_eq!(parse_part_name("a.PART10-10"), Some(("a", 10, 10)));
        for bad in [
            "a.part6-5",
            "a.part0-5",
            "a.part01-5",
            ".part1-2",
            "a.part1",
            "a",
        ] {
            assert_eq!(parse_part_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn splits_checks_and_joins() {
        let dir = workdir("split");
        let src = dir.join("payload.bin");
        let data: Vec<u8> = (0..2 * 1024 * 1024 + 512u32)
            .map(|i| (i % 251) as u8)
            .collect();
        std::fs::write(&src, &data).unwrap();
        let made = split_file(&src, &dir, 1024 * 1024, true, &mut GO.clone()).unwrap();
        assert_eq!(made.len(), 4);
        assert!(made[2].ends_with("payload.bin.part3-3") && made[3].ends_with("payload.bin.sha1"));
        // A second split must not touch the first one's parts.
        assert!(split_file(&src, &dir, 1024 * 1024, false, &mut GO.clone()).is_err());
        assert!(made.iter().all(|p| p.exists()));

        assert!(
            join_parts(&made[1], None, false, &mut GO.clone()).is_err(),
            "output exists"
        );
        std::fs::remove_file(&src).unwrap();
        let joined = join_parts(&made[1], None, true, &mut GO.clone()).unwrap();
        assert_eq!(joined.checksum, Checksum::Matches);
        assert_eq!(std::fs::read(&src).unwrap(), data);
        assert!(!made[0].exists() && made[3].exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_wrong_checksum_keeps_everything_and_cancel_leaves_nothing() {
        let dir = workdir("mismatch");
        for n in 1..=2 {
            std::fs::write(dir.join(format!("f.part{n}-2")), [n as u8; 10]).unwrap();
        }
        std::fs::write(dir.join("f.sha1"), "0".repeat(40)).unwrap();
        let joined = join_parts(&dir.join("f.part1-2"), None, true, &mut GO.clone()).unwrap();
        assert_eq!(joined.checksum, Checksum::Mismatch);
        assert!(dir.join("f.part1-2").exists() && dir.join("f").exists());

        std::fs::remove_file(dir.join("f.part2-2")).unwrap();
        let err = join_parts(&dir.join("f.part1-2"), None, false, &mut GO.clone()).unwrap_err();
        assert_eq!(err, "Part 2 of 2 is missing");

        let src = dir.join("big");
        std::fs::write(&src, [1u8; 100]).unwrap();
        let mut stop = |_: u64, _: u64| false;
        assert!(split_file(&src, &dir, 10, true, &mut stop).is_err());
        assert!(!dir.join("big.part1-10").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn still_joins_old_style_parts() {
        let dir = workdir("old");
        for (n, b) in [(1, b"ab"), (2, b"cd")] {
            std::fs::write(dir.join(format!("x.bin.part{n:03}")), b).unwrap();
        }
        let joined = join_parts(&dir.join("x.bin.part002"), None, false, &mut GO.clone()).unwrap();
        assert_eq!(std::fs::read(&joined.path).unwrap(), b"abcd");
        assert_eq!(unused_path(&joined.path), dir.join("x (2).bin"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
