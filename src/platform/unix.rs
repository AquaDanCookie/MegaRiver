use std::fs::{DirBuilder, File, Metadata, OpenOptions, Permissions};
use std::io::Result;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

pub fn read_exact_at(file: &File, buf: &mut [u8], offset: u64) -> Result<()> {
    file.read_exact_at(buf, offset)
}

pub fn write_all_at(file: &File, buf: &[u8], offset: u64) -> Result<()> {
    file.write_all_at(buf, offset)
}

/// Modification time in seconds since 1970.
pub fn modified_secs(meta: &Metadata) -> i64 {
    meta.mtime()
}

/// Creates or empties a file only this user can read.
pub fn create_private_file(path: &Path) -> Result<File> {
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
}

pub fn create_private_dir(path: &Path) -> Result<()> {
    DirBuilder::new().mode(0o700).create(path)
}

/// Creates the folder for a download's unfinished data. Its name starts with a dot.
pub fn create_hidden_dir(path: &Path) -> Result<()> {
    create_private_dir(path)
}

/// Whether other members of the folder's group can read it. Inherited rules can add that
/// access, so this first tries to take it away.
pub fn group_can_read(dir: &Path) -> Result<bool> {
    let mode = std::fs::metadata(dir)?.mode();
    if mode & 0o070 == 0 || mode & 0o007 != 0 {
        return Ok(false);
    }
    let _ = std::fs::set_permissions(dir, Permissions::from_mode(0o700));
    Ok(std::fs::metadata(dir)?.mode() & 0o070 != 0)
}

/// Moves a file without ever replacing another one.
pub fn rename_new(from: &Path, to: &Path) -> Result<()> {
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

/// Moves a file over an existing one in a single step.
pub fn replace_file(from: &Path, to: &Path) -> Result<()> {
    std::fs::rename(from, to)
}

/// Keeps a folder locked until it is dropped.
pub struct FolderLock(#[allow(dead_code)] File);

/// Locks an unfinished download's folder, so two transfers never write to the same blocks.
/// `None` means another one has it or the folder is gone.
pub fn lock_folder(dir: &Path) -> Result<Option<FolderLock>> {
    let lock = match File::open(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    match lock.try_lock() {
        // Some network drives cannot lock folders. Downloading still works there.
        Ok(()) | Err(std::fs::TryLockError::Error(_)) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
    }
    // The previous owner may have finished and removed the folder in between.
    let current = std::fs::symlink_metadata(dir).is_ok_and(|now| {
        lock.metadata()
            .is_ok_and(|m| (m.ino(), m.dev()) == (now.ino(), now.dev()))
    });
    Ok(current.then_some(FolderLock(lock)))
}

/// Removes an emptied folder and gives up its lock.
pub fn remove_locked_folder(dir: &Path, lock: FolderLock) {
    let _ = std::fs::remove_dir(dir);
    drop(lock);
}

/// Places a program may be installed in besides `PATH`.
#[cfg_attr(test, allow(dead_code))]
pub fn program_locations(_name: &str) -> Vec<PathBuf> {
    Vec::new()
}

/// Only Windows warns before opening files from the internet.
pub fn mark_downloaded(_path: &Path) {}

/// Marks `to` like a download if one of `from` is marked.
pub fn keep_download_mark(_from: &[PathBuf], _to: &Path) {}

/// Keeps a console window from appearing. Only Windows opens one.
pub fn hide_console(_command: &mut std::process::Command) {}
