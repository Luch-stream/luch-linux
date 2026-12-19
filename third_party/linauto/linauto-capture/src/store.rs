//! Names and size limit of a recording directory.

use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Creates the recording directory (mode 0700 for a new one).
pub fn ensure_root(root: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root)
}

/// A name below `root` that does not exist yet: `<prefix>-<local time>`
/// followed by `suffix`, with `-2`, `-3`, ... before the suffix if needed.
pub fn new_path(root: &Path, prefix: &str, suffix: &str) -> PathBuf {
    let base = format!("{prefix}-{}", crate::file_time(crate::realtime_ns()));
    let mut p = root.join(format!("{base}{suffix}"));
    let mut n = 2;
    while p.exists() {
        p = root.join(format!("{base}-{n}{suffix}"));
        n += 1;
    }
    p
}

/// Creates a new file for appending; fails if it exists.
pub fn create_new(path: &Path, mode: u32) -> io::Result<File> {
    OpenOptions::new()
        .append(true)
        .create_new(true)
        .mode(mode)
        .open(path)
}

/// Creates a new directory; fails if it exists.
pub fn create_dir(path: &Path) -> io::Result<()> {
    fs::DirBuilder::new().mode(0o700).create(path)
}

fn size(p: &Path) -> u64 {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::read_dir(p)
            .map(|rd| rd.flatten().map(|e| size(&e.path())).sum())
            .unwrap_or(0),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

/// Sort key of an entry: the time in its name (after the first `-`).
fn stamp(name: &str) -> &str {
    name.split_once('-').map(|(_, s)| s).unwrap_or(name)
}

/// Removes the oldest entries of `root` until it holds at most `max_bytes`.
/// Entries in `keep` stay. Only names of the form `<word>-<digits>...`
/// are considered, other files in the directory are left alone.
pub fn prune(root: &Path, max_bytes: u64, keep: &[&Path]) -> Vec<PathBuf> {
    let Ok(rd) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut entries: Vec<(String, PathBuf, u64)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let s = stamp(&name);
            (s.len() >= 8 && s[..8].bytes().all(|b| b.is_ascii_digit())).then(|| {
                let p = e.path();
                let sz = size(&p);
                (name, p, sz)
            })
        })
        .collect();
    entries.sort_by(|a, b| stamp(&a.0).cmp(stamp(&b.0)).then(a.0.cmp(&b.0)));
    let mut total: u64 = entries.iter().map(|e| e.2).sum();
    let mut removed = Vec::new();
    for (_, p, sz) in entries {
        if total <= max_bytes {
            break;
        }
        if keep.iter().any(|k| *k == p) {
            continue;
        }
        let r = if p.is_dir() {
            fs::remove_dir_all(&p)
        } else {
            fs::remove_file(&p)
        };
        if r.is_ok() {
            total = total.saturating_sub(sz);
            removed.push(p);
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prune_oldest_first() {
        let root =
            std::env::temp_dir().join(format!("linauto-capture-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        ensure_root(&root).unwrap();
        for (n, len) in [
            ("car-20261204-100000", 100),
            ("session-20261204-090000.log", 100),
            ("car-20261204-110000", 100),
        ] {
            let p = root.join(n);
            if n.starts_with("car") {
                fs::create_dir(&p).unwrap();
                fs::write(p.join("messages.cap"), vec![0u8; len]).unwrap();
            } else {
                fs::write(&p, vec![0u8; len]).unwrap();
            }
        }
        fs::write(root.join("notes.txt"), vec![0u8; 1000]).unwrap();
        let keep = root.join("session-20261204-090000.log");
        let removed = prune(&root, 200, &[&keep]);
        assert_eq!(removed, vec![root.join("car-20261204-100000")]);
        assert!(
            root.join("car-20261204-110000").exists()
                && keep.exists()
                && root.join("notes.txt").exists()
        );
        let p = new_path(&root, "car", "");
        assert!(p.file_name().unwrap().to_str().unwrap().starts_with("car-"));
        fs::remove_dir_all(&root).unwrap();
    }
}
