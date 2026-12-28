//! File and process details that differ between Linux and Windows.

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::*;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::*;

/// Characters Windows does not allow in names. `:` would also write to a hidden stream.
const FORBIDDEN: [char; 7] = ['<', '>', ':', '"', '|', '?', '*'];

/// Changes a name that is already a single path component into one Windows accepts.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn windows_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| {
            if FORBIDDEN.contains(&c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    // Windows drops these silently, so "a.txt." would land on "a.txt".
    let clean = clean.trim_end_matches(['.', ' ']);
    if clean.is_empty() {
        return "_".into();
    }
    // "con.txt" opens the console just like "CON" does.
    let stem = clean.split('.').next().unwrap_or("").trim_end();
    if is_device(&stem.to_uppercase()) {
        format!("_{clean}")
    } else {
        clean.to_string()
    }
}

fn is_device(stem: &str) -> bool {
    if ["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"].contains(&stem) {
        return true;
    }
    let number = stem.strip_prefix("COM").or(stem.strip_prefix("LPT"));
    let mut number = number.unwrap_or("").chars();
    matches!(
        (number.next(), number.next()),
        (Some('0'..='9' | '¹' | '²' | '³'), None)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_become_safe_for_windows() {
        for (name, want) in [
            ("film.mkv", "film.mkv"),
            ("film.mkv.part2-5", "film.mkv.part2-5"),
            (
                "What? A \"test\": 1 < 2 | 3 > *",
                "What_ A _test__ 1 _ 2 _ 3 _ _",
            ),
            ("setup.exe:hidden", "setup.exe_hidden"),
            ("C:", "C_"),
            ("notes.txt. . ", "notes.txt"),
            ("...", "_"),
            ("tab\there\u{7}", "tab_here_"),
            ("CON", "_CON"),
            ("nul.tar.gz", "_nul.tar.gz"),
            ("Aux .txt", "_Aux .txt"),
            ("com1.log", "_com1.log"),
            ("LPT³", "_LPT³"),
            ("conin$", "_conin$"),
            ("COM10.log", "COM10.log"),
            ("console.log", "console.log"),
            ("Mañana 日本.txt", "Mañana 日本.txt"),
        ] {
            assert_eq!(windows_name(name), want, "{name}");
        }
    }

    #[test]
    fn positioned_reads_and_writes_do_not_depend_on_each_other() {
        let path = std::env::temp_dir().join(format!("megariver_at_{}", std::process::id()));
        let file = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(&path)
            .unwrap();
        std::thread::scope(|s| {
            for n in 0..8u8 {
                let file = &file;
                s.spawn(move || {
                    for i in 0..50u64 {
                        let at = (i * 8 + u64::from(n)) * 512;
                        write_all_at(file, &[n + 1; 512], at).unwrap();
                        let mut back = [0; 512];
                        read_exact_at(file, &mut back, at).unwrap();
                        assert_eq!(back, [n + 1; 512]);
                    }
                });
            }
        });
        let whole = std::fs::read(&path).unwrap();
        assert_eq!(whole.len(), 8 * 50 * 512);
        for (i, block) in whole.chunks(512).enumerate() {
            assert!(block.iter().all(|b| usize::from(*b) == i % 8 + 1));
        }
        assert!(read_exact_at(&file, &mut [0; 2], whole.len() as u64 - 1).is_err());
        drop(file);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn moving_never_replaces_and_a_folder_has_one_owner() {
        let dir = std::env::temp_dir().join(format!("megariver_move_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        create_hidden_dir(&dir).unwrap();
        let (a, b) = (dir.join("a"), dir.join("b"));
        std::fs::write(&a, "a").unwrap();
        std::fs::write(&b, "b").unwrap();
        let taken = rename_new(&a, &b).unwrap_err();
        assert_eq!(taken.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&b).unwrap(), b"b");
        // Deep enough to need the long form of a Windows path.
        let deep = (0..4).fold(dir.clone(), |d, _| d.join("d".repeat(80)));
        std::fs::create_dir_all(&deep).unwrap();
        rename_new(&a, &deep.join("a")).unwrap();
        assert!(!a.exists() && deep.join("a").exists());

        let lock = lock_folder(&dir).unwrap().expect("free");
        assert!(lock_folder(&dir).unwrap().is_none());
        drop(lock);
        let lock = lock_folder(&dir).unwrap().expect("free again");
        std::fs::remove_dir_all(dir.join("d".repeat(80))).unwrap();
        std::fs::remove_file(b).unwrap();
        remove_locked_folder(&dir, lock);
        assert!(!dir.exists());
        assert!(lock_folder(&dir).unwrap().is_none());
    }
}
