//! Thumbnail loading: a disk cache, and one `curl` per batch so that
//! several images share a connection.

use crate::storage;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

/// How many images one `curl` process fetches.
pub const BATCH: usize = 6;
/// Creators change thumbnails, and live ones move; cached copies expire.
const MAX_AGE: Duration = Duration::from_secs(3 * 24 * 60 * 60);

/// The private cache folder, or `None` when there is nowhere safe to put it.
pub fn cache_dir() -> Option<PathBuf> {
    let base = dirs::cache_dir()?;
    fs::create_dir_all(&base).ok()?;
    let dir = storage::private_subdir(base)?.join("thumbnails");
    fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

/// Delete expired images and leftovers, which also bounds the cache size.
pub fn prune(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if !is_fresh(&entry.path()) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

fn is_fresh(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|at| at.elapsed().map_or(true, |age| age < MAX_AGE))
}

fn file_name(url: &str) -> String {
    let mut hasher = DefaultHasher::new();
    url.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// Load `(key, url)` pairs, calling `done` once for each. Cached images are
/// answered first; the rest are downloaded together. The caller has
/// already checked every URL against the host allowlist.
pub fn load<T>(
    items: &[(String, String)],
    dir: &Path,
    protocol: &str,
    decode: impl Fn(&[u8]) -> Option<T>,
    mut done: impl FnMut(String, Result<T, String>),
) {
    let mut missing = Vec::new();
    for (key, url) in items {
        let path = dir.join(file_name(url));
        let cached = is_fresh(&path)
            .then(|| fs::read(&path).ok())
            .flatten()
            .and_then(|bytes| decode(&bytes));
        match cached {
            Some(image) => done(key.clone(), Ok(image)),
            None => missing.push((key, url, path)),
        }
    }
    if missing.is_empty() {
        return;
    }

    // Partial files carry the process ID: two windows may share the cache.
    let part = |path: &Path| path.with_extension(format!("{}.part", std::process::id()));
    let mut command = Command::new("curl");
    crate::ytdlp::set_pdeathsig(&mut command);
    command.args([
        // No -L: a redirect would leave the host allowlist.
        "-fsS",
        "--proto",
        protocol,
        "--proto-redir",
        protocol,
        "--parallel",
        "--max-time",
        "15",
        "--max-filesize",
        "2097152",
    ]);
    for (_, url, path) in &missing {
        command.arg("-o").arg(part(path)).arg(url);
    }
    // One failed image makes curl exit non-zero; each file is judged below.
    let started = command.stdin(Stdio::null()).output();

    for (key, _, path) in missing {
        let partial = part(&path);
        let image = fs::read(&partial).ok().and_then(|bytes| decode(&bytes));
        match image {
            Some(image) => {
                let _ = fs::rename(&partial, &path);
                done(key.clone(), Ok(image));
            }
            None => {
                let _ = fs::remove_file(&partial);
                let reason = match &started {
                    Ok(out) => String::from_utf8_lossy(&out.stderr).trim().to_owned(),
                    Err(error) => error.to_string(),
                };
                done(key.clone(), Err(format!("thumbnail not loaded: {reason}")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn downloads_once_then_serves_from_disk() {
        let root = std::env::temp_dir().join(format!("veytune-thumbs-{}", std::process::id()));
        let dir = root.join("cache");
        std::fs::create_dir_all(&dir).unwrap();
        let source = root.join("a.jpg");
        std::fs::write(&source, b"picture").unwrap();
        let items = vec![
            ("a".to_owned(), format!("file://{}", source.display())),
            ("b".to_owned(), format!("file://{}/missing", root.display())),
        ];
        let run = || {
            let mut got = Vec::new();
            super::load(
                &items,
                &dir,
                "=file",
                |bytes| Some(bytes.to_vec()),
                |key, result| got.push((key, result.ok())),
            );
            got.sort();
            got
        };
        let expected = vec![
            ("a".to_owned(), Some(b"picture".to_vec())),
            ("b".to_owned(), None),
        ];
        assert_eq!(run(), expected);
        std::fs::remove_file(&source).unwrap();
        assert_eq!(run(), expected);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
