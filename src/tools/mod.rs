use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

/// Splits a file into fixed-size `.part001`, `.part002`, ... chunks (MegaBasterd File Splitter).
pub fn split_file(input: &Path, output_dir: &Path, part_size_mb: u64) -> Result<Vec<PathBuf>, String> {
    if part_size_mb == 0 {
        return Err("Part size must be at least 1 MB".into());
    }
    let part_bytes = part_size_mb * 1024 * 1024;
    let mut src = File::open(input).map_err(|e| format!("Could not open source file: {e}"))?;
    std::fs::create_dir_all(output_dir).map_err(|e| format!("Could not create output folder: {e}"))?;

    let base_name = input
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Invalid source filename".to_string())?;

    let mut created = Vec::new();
    let mut part_idx = 1usize;
    let mut buf = vec![0u8; 256 * 1024];

    loop {
        let mut written_this_part = 0u64;
        let part_path = output_dir.join(format!("{base_name}.part{part_idx:03}"));
        let mut out_file: Option<File> = None;

        while written_this_part < part_bytes {
            let remaining = (part_bytes - written_this_part) as usize;
            let to_read = buf.len().min(remaining);
            let n = src
                .read(&mut buf[..to_read])
                .map_err(|e| format!("Read failed: {e}"))?;
            if n == 0 {
                break;
            }
            let f = match out_file {
                Some(ref mut f) => f,
                None => {
                    let f = File::create(&part_path)
                        .map_err(|e| format!("Could not create {}: {e}", part_path.display()))?;
                    out_file = Some(f);
                    out_file.as_mut().unwrap()
                }
            };
            f.write_all(&buf[..n])
                .map_err(|e| format!("Write failed: {e}"))?;
            written_this_part += n as u64;
        }

        if let Some(mut f) = out_file {
            f.flush().map_err(|e| format!("Flush failed: {e}"))?;
            created.push(part_path);
            part_idx += 1;
        } else {
            break;
        }
    }

    if created.is_empty() {
        return Err("Source file is empty, nothing to split".into());
    }
    Ok(created)
}

/// Merges `.part001`, `.part002`, ... back into a single file (MegaBasterd File Merger).
pub fn merge_files(first_part: &Path, output_file: &Path) -> Result<u64, String> {
    let parent = first_part
        .parent()
        .ok_or_else(|| "Invalid part file path".to_string())?;
    let fname = first_part
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "Invalid part filename".to_string())?;

    let prefix = fname
        .rsplit_once(".part")
        .map(|(p, _)| format!("{p}.part"))
        .ok_or_else(|| "Selected file does not end with .partNNN".to_string())?;

    let mut parts: Vec<PathBuf> = std::fs::read_dir(parent)
        .map_err(|e| format!("Could not list folder: {e}"))?
        .filter_map(|e| e.ok().map(|ent| ent.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|s| s.to_str())
                .map(|s| s.starts_with(&prefix))
                .unwrap_or(false)
        })
        .collect();
    parts.sort();

    if parts.is_empty() {
        return Err("No matching .part files found".into());
    }

    if let Some(out_parent) = output_file.parent() {
        std::fs::create_dir_all(out_parent).map_err(|e| e.to_string())?;
    }

    let mut out = OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(output_file)
        .map_err(|e| format!("Could not create output file: {e}"))?;

    let mut total = 0u64;
    let mut buf = vec![0u8; 256 * 1024];
    for part in parts {
        let mut src = File::open(&part)
            .map_err(|e| format!("Could not open {}: {e}", part.display()))?;
        loop {
            let n = src
                .read(&mut buf)
                .map_err(|e| format!("Read failed: {e}"))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n])
                .map_err(|e| format!("Write failed: {e}"))?;
            total += n as u64;
        }
    }
    out.flush().map_err(|e| format!("Flush failed: {e}"))?;
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_and_merges_roundtrip() {
        let dir = std::env::temp_dir().join(format!("megariver_split_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let src = dir.join("payload.bin");
        let data = vec![42u8; 2 * 1024 * 1024 + 512];
        std::fs::write(&src, &data).unwrap();

        let parts = split_file(&src, &dir, 1).unwrap();
        assert_eq!(parts.len(), 3);

        let merged = dir.join("merged.bin");
        let total = merge_files(&parts[0], &merged).unwrap();
        assert_eq!(total as usize, data.len());
        assert_eq!(std::fs::read(&merged).unwrap(), data);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
