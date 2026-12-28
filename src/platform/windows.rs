use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::{Error, ErrorKind, Result};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::os::windows::io::FromRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::OnceLock;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    CloseHandle, LocalFree, ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION,
    GENERIC_WRITE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{
    GetTokenInformation, TokenUser, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, CreateFileW, MoveFileExW, SetFileAttributesW, CREATE_ALWAYS,
    FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
};
use windows_sys::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcess, OpenProcessToken, CREATE_NO_WINDOW,
};

/// Text for a Windows call, ending in a zero.
pub fn wide(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref().encode_wide().chain([0]).collect()
}

/// A path for a Windows call. Long ones need a prefix that lifts the 260 character limit.
fn wide_path(path: &Path) -> Result<Vec<u16>> {
    let full = std::path::absolute(path)?;
    let text = full.as_os_str();
    if text.encode_wide().any(|c| c == 0) {
        return Err(ErrorKind::InvalidInput.into());
    }
    if text.len() < 240 || text.as_encoded_bytes().starts_with(br"\\?\") {
        return Ok(wide(text));
    }
    let mut long = std::ffi::OsString::new();
    let mut rest: Vec<u16> = text.encode_wide().collect();
    if rest.starts_with(&[u16::from(b'\\'); 2]) {
        long.push(r"\\?\UNC\");
        rest.drain(..2);
    } else {
        long.push(r"\\?\");
    }
    long.push(std::ffi::OsString::from_wide(&rest));
    Ok(wide(long))
}

/// Every call names its own position. The shared file position moves too, but nothing
/// relies on it.
pub fn read_exact_at(file: &File, mut buf: &mut [u8], mut offset: u64) -> Result<()> {
    while !buf.is_empty() {
        match file.seek_read(buf, offset) {
            Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
            Ok(n) => {
                buf = &mut buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

pub fn write_all_at(file: &File, mut buf: &[u8], mut offset: u64) -> Result<()> {
    while !buf.is_empty() {
        match file.seek_write(buf, offset) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => {
                buf = &buf[n..];
                offset += n as u64;
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Modification time in seconds since 1970. Windows counts 100 ns steps since 1601.
pub fn modified_secs(meta: &Metadata) -> i64 {
    (meta.last_write_time() / 10_000_000) as i64 - 11_644_473_600
}

/// The current user's security identifier as text.
fn user_sid() -> Result<String> {
    // SAFETY: the buffer is aligned for TOKEN_USER and as large as Windows asked for, and
    // the text is copied before it is freed.
    unsafe {
        let mut token = null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(Error::last_os_error());
        }
        let mut size = 0;
        GetTokenInformation(token, TokenUser, null_mut(), 0, &mut size);
        let mut buf = vec![0u64; (size as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), size, &mut size);
        let failed = Error::last_os_error();
        CloseHandle(token);
        if ok == 0 {
            return Err(failed);
        }
        let user = &*buf.as_ptr().cast::<TOKEN_USER>();
        let mut text = null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut text) == 0 {
            return Err(Error::last_os_error());
        }
        let len = (0..).take_while(|&i| *text.add(i) != 0).count();
        let sid = String::from_utf16_lossy(std::slice::from_raw_parts(text, len));
        LocalFree(text.cast());
        Ok(sid)
    }
}

/// Runs `create` with access rules for this user and Windows itself, inheriting nothing.
/// `flags` say whether files inside get the same rules.
fn with_private_access<T>(
    flags: &str,
    create: impl FnOnce(&SECURITY_ATTRIBUTES) -> Result<T>,
) -> Result<T> {
    static SID: OnceLock<String> = OnceLock::new();
    let sid = match SID.get() {
        Some(sid) => sid,
        None => {
            let sid = user_sid()?;
            SID.get_or_init(|| sid)
        }
    };
    let rules = wide(format!("D:P(A;{flags};FA;;;{sid})(A;{flags};FA;;;SY)"));
    let mut descriptor = null_mut();
    // SAFETY: the descriptor stays valid until it is freed after `create` returned.
    unsafe {
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            rules.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            null_mut(),
        ) == 0
        {
            return Err(Error::last_os_error());
        }
        let result = create(&SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor,
            bInheritHandle: 0,
        });
        LocalFree(descriptor);
        result
    }
}

/// Creates or empties a file only this user can read.
pub fn create_private_file(path: &Path) -> Result<File> {
    let path = wide_path(path)?;
    with_private_access("", |access| {
        // SAFETY: the path ends in a zero, and the returned handle has no other owner.
        unsafe {
            let handle = CreateFileW(
                path.as_ptr(),
                GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_DELETE,
                access,
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            if handle == INVALID_HANDLE_VALUE {
                Err(Error::last_os_error())
            } else {
                Ok(File::from_raw_handle(handle))
            }
        }
    })
}

pub fn create_private_dir(path: &Path) -> Result<()> {
    let path = wide_path(path)?;
    // SAFETY: the path ends in a zero.
    with_private_access("OICI", |access| {
        check(unsafe { CreateDirectoryW(path.as_ptr(), access) })
    })
}

/// Creates the folder for a download's unfinished data. It keeps the access rules of the
/// folder around it, because the finished file takes them along when it moves out.
pub fn create_hidden_dir(path: &Path) -> Result<()> {
    std::fs::create_dir(path)?;
    let path = wide_path(path)?;
    // SAFETY: the path ends in a zero.
    unsafe { SetFileAttributesW(path.as_ptr(), FILE_ATTRIBUTE_HIDDEN) };
    Ok(())
}

/// Folders on Windows have no group like the one this asks about.
pub fn group_can_read(_dir: &Path) -> Result<bool> {
    Ok(false)
}

fn check(done: i32) -> Result<()> {
    if done == 0 {
        Err(Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Virus scanners and the search index open new files for a moment, which blocks moving
/// them.
fn while_busy(mut action: impl FnMut() -> Result<()>) -> Result<()> {
    const BUSY: [u32; 3] = [
        ERROR_ACCESS_DENIED,
        ERROR_SHARING_VIOLATION,
        ERROR_LOCK_VIOLATION,
    ];
    for _ in 0..10 {
        match action() {
            Err(e) if e.raw_os_error().is_some_and(|c| BUSY.contains(&(c as u32))) => {
                std::thread::sleep(Duration::from_millis(50));
            }
            other => return other,
        }
    }
    action()
}

/// Moves a file without ever replacing another one.
pub fn rename_new(from: &Path, to: &Path) -> Result<()> {
    let (from, to) = (wide_path(from)?, wide_path(to)?);
    // SAFETY: both paths end in a zero. Without flags the call refuses to replace a file
    // or to leave the drive.
    while_busy(|| check(unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) }))
}

/// Moves a file over an existing one in a single step.
pub fn replace_file(from: &Path, to: &Path) -> Result<()> {
    while_busy(|| std::fs::rename(from, to))
}

/// Keeps a folder locked until it is dropped.
pub struct FolderLock(#[allow(dead_code)] File);

/// Locks an unfinished download's folder, so two transfers never write to the same blocks.
/// `None` means another one has it or the folder is gone. Windows cannot lock a folder
/// itself, so a file in it that nobody else may open stands in.
pub fn lock_folder(dir: &Path) -> Result<Option<FolderLock>> {
    let lock = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(dir.join("lock"));
    match lock {
        Ok(file) => Ok(Some(FolderLock(file))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) => Ok(None),
        Err(e) => Err(e),
    }
}

/// Removes an emptied folder and gives up its lock. If another transfer takes the lock in
/// between, neither the file nor the folder can be removed.
pub fn remove_locked_folder(dir: &Path, lock: FolderLock) {
    drop(lock);
    let _ = std::fs::remove_file(dir.join("lock"));
    let _ = std::fs::remove_dir(dir);
}

/// Places a program may be installed in besides `PATH`, which most installers leave alone.
pub fn program_locations(name: &str) -> Vec<PathBuf> {
    let key = wide(format!(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{name}.exe"
    ));
    let mut found: Vec<PathBuf> = [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE]
        .into_iter()
        .filter_map(|root| {
            let mut buf = [0u16; 1024];
            let mut size = size_of_val(&buf) as u32;
            // SAFETY: Windows writes at most `size` bytes and ends the text with a zero.
            let status = unsafe {
                RegGetValueW(
                    root,
                    key.as_ptr(),
                    null(),
                    RRF_RT_REG_SZ,
                    null_mut(),
                    buf.as_mut_ptr().cast(),
                    &mut size,
                )
            };
            let len = buf.iter().position(|c| *c == 0)?;
            let path = String::from_utf16_lossy(&buf[..len]);
            (status == 0 && len > 0).then(|| PathBuf::from(path.trim_matches('"')))
        })
        .collect();
    let folders: &[&str] = match name {
        "vlc" => &[r"VideoLAN\VLC"],
        "mpv" => &["mpv", "MPV Player"],
        "mpvnet" => &["mpv.net"],
        "librewolf" => &["LibreWolf"],
        _ => &[],
    };
    let roots = [
        std::env::var_os("ProgramFiles").map(PathBuf::from),
        std::env::var_os("ProgramFiles(x86)").map(PathBuf::from),
        std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Programs")),
    ];
    for root in roots.iter().flatten() {
        found.extend(
            folders
                .iter()
                .map(|f| root.join(f).join(format!("{name}.exe"))),
        );
    }
    found.retain(|p| p.is_absolute() && p.is_file());
    found
}

/// The hidden stream in which Windows keeps where a file came from.
fn zone_stream(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(":Zone.Identifier");
    name.into()
}

/// Marks a file as coming from the internet, so Windows warns before running it. The link
/// stays out of the mark, because it holds the key to the file.
pub fn mark_downloaded(path: &Path) {
    // Drives without hidden streams, such as FAT32 ones, cannot keep the mark.
    if let Err(e) = std::fs::write(zone_stream(path), "[ZoneTransfer]\r\nZoneId=3\r\n") {
        tracing::debug!("Could not mark a download as coming from the internet: {e}");
    }
}

/// Marks `to` like a download if one of `from` is marked.
pub fn keep_download_mark(from: &[PathBuf], to: &Path) {
    if from.iter().any(|p| zone_stream(p).exists()) {
        mark_downloaded(to);
    }
}

/// Keeps a console window from appearing when a command line program starts.
pub fn hide_console(command: &mut std::process::Command) {
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_count_from_1970() {
        let path = std::env::temp_dir().join(format!("megariver_time_{}", std::process::id()));
        let file = File::create(&path).unwrap();
        let time = std::time::UNIX_EPOCH + Duration::from_millis(1_700_000_000_900);
        file.set_modified(time).unwrap();
        assert_eq!(modified_secs(&file.metadata().unwrap()), 1_700_000_000);
        drop(file);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn the_download_mark_survives_moves_and_copies() {
        let dir = std::env::temp_dir().join(format!("megariver_mark_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let [plain, data, moved, copied] =
            ["plain", "data", "setup.exe", "copy.exe"].map(|n| dir.join(n));
        std::fs::write(&plain, b"mine").unwrap();
        std::fs::write(&data, b"theirs").unwrap();
        mark_downloaded(&data);
        rename_new(&data, &moved).unwrap();
        std::fs::copy(&moved, &copied).unwrap();
        for path in [&moved, &copied] {
            let mark = std::fs::read_to_string(zone_stream(path)).unwrap();
            assert_eq!(mark, "[ZoneTransfer]\r\nZoneId=3\r\n");
            assert_eq!(std::fs::read(path).unwrap(), b"theirs");
        }
        keep_download_mark(std::slice::from_ref(&plain), &plain);
        assert!(!zone_stream(&plain).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn finds_a_program_by_its_registered_path() {
        assert!(program_locations("no-such-program-here").is_empty());
        for path in program_locations("msedge") {
            assert!(path.is_file());
        }
    }
}
