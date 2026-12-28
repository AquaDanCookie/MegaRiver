//! Everything that leaves the window: file pickers, the file manager and other programs.
//! Tests answer the pickers themselves and only record what would have been opened.

use std::path::{Path, PathBuf};

/// A name for a kind of file and its extensions.
pub type Filter<'a> = (&'a str, &'a [&'a str]);

#[cfg(not(test))]
fn dialog(filter: Option<Filter>, dir: Option<&Path>) -> rfd::FileDialog {
    let mut dialog = rfd::FileDialog::new();
    if let Some((name, extensions)) = filter {
        dialog = dialog.add_filter(name, extensions);
    }
    // The Windows dialog does not open at all when it starts in a file.
    let dir = dir.and_then(|d| {
        if cfg!(windows) && !d.is_dir() {
            d.parent().filter(|p| p.is_dir())
        } else {
            Some(d)
        }
    });
    if let Some(dir) = dir {
        dialog = dialog.set_directory(dir);
    }
    dialog
}

#[cfg(not(test))]
mod real {
    use super::*;

    pub fn pick_file(filter: Option<Filter>, dir: Option<&Path>) -> Option<PathBuf> {
        dialog(filter, dir).pick_file()
    }

    pub fn pick_files() -> Vec<PathBuf> {
        dialog(None, None).pick_files().unwrap_or_default()
    }

    pub fn pick_folder(dir: Option<&Path>) -> Option<PathBuf> {
        dialog(None, dir).pick_folder()
    }

    pub fn pick_folders() -> Vec<PathBuf> {
        dialog(None, None).pick_folders().unwrap_or_default()
    }

    pub fn save_file(name: &str, filter: Option<Filter>) -> Option<PathBuf> {
        dialog(filter, None).set_file_name(name).save_file()
    }

    pub fn clipboard_text() -> Option<String> {
        arboard::Clipboard::new()
            .and_then(|mut c| c.get_text())
            .ok()
    }

    /// Opens a folder or web page with the desktop's default program.
    pub fn open(target: impl AsRef<std::ffi::OsStr>) -> std::io::Result<()> {
        // Windows would run "Show.exe" when asked for a folder "Show" that is gone.
        #[cfg(windows)]
        {
            let target = target.as_ref();
            let page = target.to_str().is_some_and(|t| t.starts_with("https://"));
            if !page && !Path::new(target).is_dir() {
                return Err(std::io::ErrorKind::NotFound.into());
            }
        }
        open::that_detached(target)
    }

    /// Starts a program without waiting for it. False if it isn't installed.
    pub fn launch(program: &str, args: &[&str]) -> bool {
        use std::process::{Command, Stdio};
        let mut places = vec![PathBuf::from(program)];
        places.extend(crate::platform::program_locations(program));
        places.iter().any(|place| {
            let mut command = Command::new(place);
            crate::platform::hide_console(&mut command);
            let started = command
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
            match started {
                Ok(mut child) => {
                    std::thread::spawn(move || child.wait());
                    true
                }
                Err(_) => false,
            }
        })
    }
}

#[cfg(not(test))]
pub use real::*;

#[cfg(test)]
mod fake {
    use super::*;
    use std::cell::RefCell;

    thread_local! {
        /// Answers for the next pickers, first one first.
        pub static PICKS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
        pub static CLIPBOARD: RefCell<String> = const { RefCell::new(String::new()) };
        pub static OPENED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn next() -> Option<PathBuf> {
        PICKS.with_borrow_mut(|p| (!p.is_empty()).then(|| p.remove(0)))
    }

    pub fn pick_file(_: Option<Filter>, _: Option<&Path>) -> Option<PathBuf> {
        next()
    }

    pub fn pick_files() -> Vec<PathBuf> {
        next().into_iter().collect()
    }

    pub fn pick_folder(_: Option<&Path>) -> Option<PathBuf> {
        next()
    }

    pub fn pick_folders() -> Vec<PathBuf> {
        next().into_iter().collect()
    }

    pub fn save_file(_: &str, _: Option<Filter>) -> Option<PathBuf> {
        next()
    }

    pub fn clipboard_text() -> Option<String> {
        Some(CLIPBOARD.with_borrow(String::clone))
    }

    pub fn open(target: impl AsRef<std::ffi::OsStr>) -> std::io::Result<()> {
        let target = target.as_ref().to_string_lossy().into_owned();
        OPENED.with_borrow_mut(|o| o.push(target));
        Ok(())
    }

    pub fn launch(program: &str, args: &[&str]) -> bool {
        OPENED.with_borrow_mut(|o| o.push(format!("{program} {}", args.join(" "))));
        true
    }
}

#[cfg(test)]
pub use fake::*;
