//! Safe JSON persistence shared by every window: an exclusive file lock,
//! a three-way merge with whatever another process wrote, private atomic
//! writes, rotating backups and a background writer for the library.

use anyhow::{Context, Result};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
    sync::Mutex,
};

/// How many earlier good copies of each file are kept.
const BACKUPS: usize = 3;

pub trait Stored: Serialize + DeserializeOwned + Default {
    /// Format of the file, kept in its `schema_version` field.
    const VERSION: u32 = 1;
    /// Change an older file's JSON into the current shape. Fields that were
    /// only added need nothing: they load with their defaults.
    fn migrate(_value: &mut Value, _from: u32) {}
    /// Restore ordering and size limits after a merge.
    fn normalize(&mut self) {}
}

/// What this process last read or wrote, per destination file. `None`
/// marks a file that could not be read and must not be overwritten.
static BASES: Mutex<Option<HashMap<PathBuf, Option<Value>>>> = Mutex::new(None);
static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// Identity of a file's contents as of the last time we agreed with it.
static SEEN: Mutex<Option<HashMap<PathBuf, Option<Stamp>>>> = Mutex::new(None);

type Stamp = (std::time::SystemTime, u64, u64);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = fs::metadata(path).ok()?;
    // Atomic replacement gives every save a new inode.
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let inode = 0;
    Some((meta.modified().ok()?, meta.len(), inode))
}

fn mark_seen(path: &Path, stamp: Option<Stamp>) {
    lock(&SEEN)
        .get_or_insert_with(HashMap::new)
        .insert(path.to_path_buf(), stamp);
}

/// Whether the file may hold changes from another window. Only a `stat`.
pub fn changed(path: &Path) -> bool {
    let current = stamp(path);
    current.is_some() && lock(&SEEN).as_ref().and_then(|seen| seen.get(path)) != Some(&current)
}

/// `current` with other windows' changes merged in, or `None` if there are
/// none. Nothing of ours may still be queued for writing when this runs.
pub fn refresh<T: Stored>(path: &Path, current: &T) -> Option<T> {
    let mut bases = lock(&BASES);
    let base = bases.as_mut()?.get_mut(path)?.as_mut()?;
    // Taken before reading: a write in between is seen next time.
    let seen = stamp(path);
    let Decoded::Ok(disk) = decode::<T>(&fs::read(path).ok()?) else {
        return None;
    };
    mark_seen(path, seen);
    let disk = serde_json::to_value(disk).ok()?;
    if disk == *base {
        return None;
    }
    let ours = serde_json::to_value(current).ok()?;
    let mut merged: T = serde_json::from_value(merge(Some(base), &ours, &disk, "")).ok()?;
    merged.normalize();
    // What is on disk is now common ground; our unsaved edits stay edits.
    *base = disk;
    (serde_json::to_value(&merged).ok()? != ours).then_some(merged)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn warn(message: String) {
    eprintln!("veytune: {message}");
    let mut warnings = lock(&WARNINGS);
    if !warnings.contains(&message) {
        warnings.push(message);
    }
}

/// Problems to show the user since the last call.
pub fn take_warnings() -> Vec<String> {
    std::mem::take(&mut *lock(&WARNINGS))
}

/// A problem that cost, or could have cost, data: shown to the user and
/// also appended to `recovery.log` beside the file.
fn report(destination: &Path, message: String) {
    let log = destination.with_file_name("recovery.log");
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let mut options = fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    if let Ok(mut file) = options.open(log) {
        let _ = writeln!(file, "{seconds} {message}");
    }
    warn(message);
}

/// What the bytes of a stored file turned out to be.
pub enum Decoded<T> {
    Ok(T),
    /// Written by a newer Veytune. What could be read, never to be saved.
    Newer(T, u32),
    /// Readable apart from this many values, which were left out.
    Salvaged(T, usize),
    /// Not a JSON object at all; why.
    Broken(String),
}

pub fn decode<T: Stored>(bytes: &[u8]) -> Decoded<T> {
    let mut value: Value = match serde_json::from_slice(bytes) {
        Ok(value @ Value::Object(_)) => value,
        Ok(_) => return Decoded::Broken("not a JSON object".to_owned()),
        Err(error) => return Decoded::Broken(error.to_string()),
    };
    let version = value
        .get("schema_version")
        .and_then(Value::as_u64)
        .map_or(0, |v| u32::try_from(v).unwrap_or(u32::MAX));
    if version < T::VERSION {
        T::migrate(&mut value, version);
        value["schema_version"] = T::VERSION.into();
    }
    let (parsed, dropped) = match serde_json::from_value::<T>(value.clone()) {
        Ok(parsed) => (parsed, 0),
        Err(_) => salvage(value),
    };
    if version > T::VERSION {
        Decoded::Newer(parsed, version)
    } else if dropped > 0 {
        Decoded::Salvaged(parsed, dropped)
    } else {
        Decoded::Ok(parsed)
    }
}

/// Keep every field, list item and map entry that can be read by itself.
fn salvage<T: Stored>(value: Value) -> (T, usize) {
    let readable = |name: &str, part: Value| {
        let mut object = Map::new();
        object.insert(name.to_owned(), part);
        serde_json::from_value::<T>(Value::Object(object)).is_ok()
    };
    let mut dropped = 0;
    let mut kept = Map::new();
    let Value::Object(fields) = value else {
        return (T::default(), 1);
    };
    for (name, field) in fields {
        if readable(&name, field.clone()) {
            kept.insert(name, field);
            continue;
        }
        let before = dropped;
        let repaired = match field {
            Value::Array(items) => {
                let total = items.len();
                let good: Vec<Value> = items
                    .into_iter()
                    .filter(|item| readable(&name, Value::Array(vec![item.clone()])))
                    .collect();
                dropped += total - good.len();
                Some(Value::Array(good))
            }
            Value::Object(entries) => {
                let mut good = Map::new();
                for (key, entry) in entries {
                    let items = match entry {
                        Value::Array(items) => items,
                        _ => {
                            dropped += 1;
                            continue;
                        }
                    };
                    let total = items.len();
                    let items: Vec<Value> = items
                        .into_iter()
                        .filter(|item| {
                            let mut one = Map::new();
                            one.insert(key.clone(), Value::Array(vec![item.clone()]));
                            readable(&name, Value::Object(one))
                        })
                        .collect();
                    dropped += total - items.len();
                    good.insert(key, Value::Array(items));
                }
                Some(Value::Object(good))
            }
            _ => None,
        };
        match repaired.filter(|part| readable(&name, part.clone())) {
            Some(part) => {
                kept.insert(name, part);
            }
            None => dropped = dropped.max(before + 1),
        }
    }
    match serde_json::from_value(Value::Object(kept)) {
        Ok(parsed) => (parsed, dropped),
        Err(_) => (T::default(), dropped + 1),
    }
}

/// Read `source` (which may be a legacy location) for a file that is saved
/// to `destination`.
pub fn load<T: Stored>(source: &Path, destination: &Path) -> T {
    let (value, writable) = read_or_recover::<T>(source, destination);
    let base = writable
        .then(|| serde_json::to_value(&value).ok())
        .flatten();
    lock(&BASES)
        .get_or_insert_with(HashMap::new)
        .insert(destination.to_path_buf(), base);
    value
}

/// The newest backup that can be read in full.
fn newest_backup<T: Stored>(destination: &Path) -> Option<(usize, T)> {
    (1..=BACKUPS).find_map(
        |n| match decode::<T>(&fs::read(backup_path(destination, n)).ok()?) {
            Decoded::Ok(value) => Some((n, value)),
            _ => None,
        },
    )
}

/// Put a recovered state on disk at once, so that it is not recovered (and
/// reported) again at every start.
fn write_back<T: Stored>(destination: &Path, value: &T) {
    let written = serde_json::to_vec_pretty(value)
        .map_err(anyhow::Error::from)
        .and_then(|bytes| {
            let _guard = lock_file(destination)?;
            write_atomic(destination, &bytes)
        });
    if let Err(error) = written {
        warn(format!(
            "Could not write {}: {error:#}",
            destination.display()
        ));
    }
}

/// The stored state, and whether it may be saved over.
fn read_or_recover<T: Stored>(source: &Path, destination: &Path) -> (T, bool) {
    let name = source.display();
    let contents = match fs::read(source) {
        Ok(contents) => contents,
        Err(error) if error.kind() == ErrorKind::NotFound => {
            let Some((n, value)) = newest_backup::<T>(destination) else {
                return (T::default(), true);
            };
            report(
                destination,
                format!("{name} was missing. Restored backup {n}."),
            );
            write_back(destination, &value);
            return (value, true);
        }
        Err(error) => {
            report(
                destination,
                format!("Could not read {name} ({error}). Nothing will be saved over it."),
            );
            return (T::default(), false);
        }
    };
    match decode::<T>(&contents) {
        Decoded::Ok(value) => {
            keep_before_migration::<T>(destination, &contents);
            if let Err(error) = rotate_backups(destination, &contents) {
                eprintln!("veytune: could not back up {name}: {error}");
            }
            (value, true)
        }
        Decoded::Newer(value, version) => {
            report(
                destination,
                format!(
                    "{name} was written by a newer Veytune (format {version}). \
                     It is left as it is and changes will not be saved."
                ),
            );
            (value, false)
        }
        Decoded::Salvaged(value, dropped) => {
            let kept = keep_corrupt(source);
            report(
                destination,
                format!("{name}: {dropped} unreadable values were left out; {kept}."),
            );
            write_back(destination, &value);
            (value, true)
        }
        Decoded::Broken(error) => {
            let kept = keep_corrupt(source);
            match newest_backup::<T>(destination) {
                Some((n, value)) => {
                    report(
                        destination,
                        format!("{name} was damaged ({error}). Restored backup {n}; {kept}."),
                    );
                    write_back(destination, &value);
                    (value, true)
                }
                None => {
                    report(
                        destination,
                        format!(
                            "{name} was damaged ({error}) and has no backup. Starting empty; {kept}."
                        ),
                    );
                    (T::default(), true)
                }
            }
        }
    }
}

/// Keep the file as an older format left it, for going back.
fn keep_before_migration<T: Stored>(destination: &Path, contents: &[u8]) {
    let old = serde_json::from_slice::<Value>(contents)
        .ok()
        .and_then(|value| value.get("schema_version")?.as_u64())
        .is_some_and(|version| version > 0 && version < u64::from(T::VERSION));
    let copy = destination.with_extension(format!("before-v{}.json", T::VERSION));
    if old && !copy.exists() {
        if let Err(error) = write_atomic(&copy, contents) {
            warn(format!("Could not keep {}: {error:#}", copy.display()));
        }
    }
}

/// Copy a damaged file aside under a name that is not yet taken.
fn keep_corrupt(path: &Path) -> String {
    let mut kept = path.with_extension("json.corrupt");
    let mut n = 1;
    while kept.exists() {
        n += 1;
        kept = path.with_extension(format!("json.corrupt-{n}"));
    }
    match fs::copy(path, &kept) {
        Ok(_) => format!("the damaged copy is {}", kept.display()),
        Err(error) => format!("the damaged copy could not be kept ({error})"),
    }
}

fn backup_path(path: &Path, n: usize) -> PathBuf {
    path.with_extension(format!("backup-{n}.json"))
}

/// Held while a file or its backups change, across every window.
fn lock_file(path: &Path) -> Result<fs::File> {
    let guard = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.with_extension("lock"))
        .context("could not open the lock file")?;
    guard.lock().context("could not lock the file")?;
    Ok(guard)
}

fn rotate_backups(path: &Path, contents: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let _guard = lock_file(path)?;
    if fs::read(backup_path(path, 1)).is_ok_and(|newest| newest == contents) {
        return Ok(());
    }
    for n in (1..BACKUPS).rev() {
        let from = backup_path(path, n);
        if from.exists() {
            fs::rename(from, backup_path(path, n + 1))?;
        }
    }
    write_atomic(&backup_path(path, 1), contents)
}

/// Save `value`, keeping changes other processes made since we last looked.
pub fn save<T: Stored>(path: &Path, value: &T) -> Result<()> {
    let mut bases = lock(&BASES);
    let bases = bases.get_or_insert_with(HashMap::new);
    let base = match bases.get(path) {
        Some(Some(base)) => Some(base),
        Some(None) => anyhow::bail!("{} could not be read, so it is kept as is", path.display()),
        None => None,
    };
    let ours = save_merged(path, base, value)?;
    bases.insert(path.to_path_buf(), Some(ours));
    Ok(())
}

/// The locked read-merge-write step. Returns our own state, which is the
/// base of the next save: anything only on disk then still counts as
/// another window's addition, not as something we deleted.
fn save_merged<T: Stored>(path: &Path, base: Option<&Value>, value: &T) -> Result<Value> {
    let parent = path.parent().context("path has no parent directory")?;
    fs::create_dir_all(parent).context("could not create the config directory")?;
    let _guard = lock_file(path)?;

    let ours = serde_json::to_value(value).context("could not serialize")?;
    let disk = match fs::read(path) {
        Ok(bytes) => {
            let disk = match decode::<T>(&bytes) {
                Decoded::Ok(disk) => Some(disk),
                Decoded::Newer(..) => anyhow::bail!(
                    "{} was written by a newer VeyTune, so it is kept as is",
                    path.display()
                ),
                Decoded::Salvaged(disk, dropped) => {
                    let kept = keep_corrupt(path);
                    report(
                        path,
                        format!(
                            "{}: {dropped} unreadable values were left out; {kept}.",
                            path.display()
                        ),
                    );
                    Some(disk)
                }
                Decoded::Broken(error) => {
                    let kept = keep_corrupt(path);
                    report(
                        path,
                        format!("{} was damaged ({error}); {kept}.", path.display()),
                    );
                    None
                }
            };
            match disk {
                Some(disk) => Some(serde_json::to_value(disk).context("could not serialize")?),
                None => None,
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error).context("could not read the file before saving"),
    };
    let merged = match (base, disk) {
        (Some(base), Some(disk)) if disk != *base => merge(Some(base), &ours, &disk, ""),
        _ => ours.clone(),
    };
    let mut merged: T = serde_json::from_value(merged).context("could not merge")?;
    merged.normalize();
    let bytes = serde_json::to_vec_pretty(&merged).context("could not serialize")?;
    write_atomic(path, &bytes)?;
    // If nothing foreign was merged in, there is nothing to reload.
    if serde_json::to_value(&merged).is_ok_and(|written| written == ours) {
        mark_seen(path, stamp(path));
    }
    Ok(ours)
}

/// Temp file (unique per process, readable only by the owner), fsync,
/// rename, then fsync the directory.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&temporary)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temporary, path));
    if let Err(error) = written {
        let _ = fs::remove_file(&temporary);
        return Err(error).context("could not write the file");
    }
    #[cfg(unix)]
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        if let Ok(directory) = fs::File::open(parent) {
            let _ = directory.sync_all();
        }
    }
    Ok(())
}

/// Field that identifies a record inside a list.
fn record_key(value: &Value) -> Option<&str> {
    let object = value.as_object()?;
    ["post_id", "video_id", "query", "id"]
        .iter()
        .find_map(|name| object.get(*name)?.as_str())
}

/// Three-way merge: a side that did not change from `base` yields to the
/// other; when both changed, records and fields merge and our scalars win.
fn merge(base: Option<&Value>, ours: &Value, theirs: &Value, field: &str) -> Value {
    if ours == theirs || Some(theirs) == base {
        return ours.clone();
    }
    if Some(ours) == base {
        return theirs.clone();
    }
    match (ours, theirs) {
        (Value::Object(ours), Value::Object(theirs)) => {
            Value::Object(merge_objects(base.and_then(Value::as_object), ours, theirs))
        }
        (Value::Array(ours), Value::Array(theirs)) => {
            let base = base
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            let mut all = ours.iter().chain(theirs).chain(base).peekable();
            if all.peek().is_some() && all.all(|item| record_key(item).is_some()) {
                Value::Array(merge_records(base, ours, theirs))
            } else if field == "channel_ids" {
                Value::Array(merge_set(base, ours, theirs))
            } else {
                Value::Array(ours.clone())
            }
        }
        _ => ours.clone(),
    }
}

fn merge_objects(
    base: Option<&Map<String, Value>>,
    ours: &Map<String, Value>,
    theirs: &Map<String, Value>,
) -> Map<String, Value> {
    let mut merged = Map::new();
    let names = ours
        .keys()
        .chain(theirs.keys().filter(|k| !ours.contains_key(*k)));
    for name in names {
        let was = base.and_then(|b| b.get(name));
        match (ours.get(name), theirs.get(name)) {
            (Some(a), Some(b)) => {
                merged.insert(name.clone(), merge(was, a, b, name));
            }
            // Present on one side only: keep it if it is new there, or if
            // that side edited it after the other removed it.
            (Some(only), None) | (None, Some(only)) if was != Some(only) => {
                merged.insert(name.clone(), only.clone());
            }
            _ => {}
        }
    }
    merged
}

fn merge_records(base: &[Value], ours: &[Value], theirs: &[Value]) -> Vec<Value> {
    fn index(list: &[Value]) -> HashMap<&str, &Value> {
        list.iter()
            .filter_map(|item| Some((record_key(item)?, item)))
            .collect()
    }
    let (was, mine, other) = (index(base), index(ours), index(theirs));
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    for item in ours.iter().chain(theirs) {
        let Some(key) = record_key(item) else {
            continue;
        };
        if !seen.insert(key) {
            continue;
        }
        let before = was.get(key).copied();
        match (mine.get(key), other.get(key)) {
            (Some(a), Some(b)) => merged.push(merge(before, a, b, "")),
            (Some(only), None) | (None, Some(only)) if before != Some(*only) => {
                merged.push((*only).clone());
            }
            _ => {}
        }
    }
    merged
}

fn merge_set(base: &[Value], ours: &[Value], theirs: &[Value]) -> Vec<Value> {
    let mut merged: Vec<Value> = ours
        .iter()
        .filter(|item| theirs.contains(item) || !base.contains(item))
        .cloned()
        .collect();
    for item in theirs {
        if !ours.contains(item) && !base.contains(item) {
            merged.push(item.clone());
        }
    }
    merged
}

/// Single background thread so large saves never stall the UI. Newer
/// snapshots replace queued ones.
pub struct Writer<T> {
    sender: std::sync::mpsc::Sender<T>,
    thread: std::thread::JoinHandle<()>,
}

impl<T: Stored + Send + 'static> Writer<T> {
    pub fn start(path: PathBuf) -> Self {
        let (sender, receiver) = std::sync::mpsc::channel::<T>();
        let thread = std::thread::spawn(move || {
            while let Ok(mut latest) = receiver.recv() {
                while let Ok(newer) = receiver.try_recv() {
                    latest = newer;
                }
                if let Err(error) = save(&path, &latest) {
                    warn(format!("Could not save {}: {error:#}", path.display()));
                }
            }
        });
        Self { sender, thread }
    }

    pub fn write(&self, value: T) {
        if self.sender.send(value).is_err() {
            warn("The save thread stopped; changes are not being saved".to_owned());
        }
    }

    /// Write everything queued and stop the thread.
    pub fn finish(self) {
        drop(self.sender);
        let _ = self.thread.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Channel, Playlist, PlaylistVideo};
    use crate::storage::LibraryState;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("veytune-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("library.json")
    }

    fn channel(id: &str) -> Channel {
        Channel {
            id: id.into(),
            ..Default::default()
        }
    }

    fn read(path: &Path) -> LibraryState {
        serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
    }

    #[test]
    fn windows_starting_together_keep_the_backups_intact() {
        let path = scratch("rotate");
        let versions: Vec<String> = (0..8).map(|n| format!("version {n}")).collect();
        std::thread::scope(|scope| {
            for version in &versions {
                let path = &path;
                scope.spawn(move || rotate_backups(path, version.as_bytes()).unwrap());
            }
        });
        let kept: HashSet<String> = (1..=BACKUPS)
            .map(|n| fs::read_to_string(backup_path(&path, n)).unwrap())
            .collect();
        assert_eq!(kept.len(), BACKUPS);
        assert!(kept.iter().all(|copy| versions.contains(copy)));
    }

    #[test]
    fn two_windows_keep_each_others_changes() {
        let path = scratch("merge");
        let mut start = LibraryState::default();
        start.subscribe(channel("UCold"));
        start.playlists.push(Playlist {
            id: "favorites".into(),
            ..Default::default()
        });
        let base = save_merged(&path, None, &start).unwrap();

        let video = |id: &str| PlaylistVideo {
            video_id: id.into(),
            ..Default::default()
        };
        let mut a = read(&path);
        a.subscribe(channel("UCa"));
        a.add_to_playlist("favorites", video("fromA"));
        let mut b = read(&path);
        b.unsubscribe("UCold");
        b.add_to_playlist("favorites", video("fromB"));

        let a_base = save_merged(&path, Some(&base), &a).unwrap();
        save_merged(&path, Some(&base), &b).unwrap();
        // A saves again without knowing about B: B's work must survive.
        a.subscribe(channel("UCa2"));
        save_merged(&path, Some(&a_base), &a).unwrap();

        let disk = read(&path);
        let mut ids: Vec<_> = disk.subscriptions.iter().map(|c| c.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["UCa", "UCa2"]);
        assert_eq!(disk.playlists[0].videos.len(), 2);
    }

    #[test]
    fn an_open_window_picks_up_other_windows_changes() {
        let path = scratch("refresh");
        let mut start = LibraryState::default();
        start.subscribe(channel("UCold"));
        save_merged(&path, None, &start).unwrap();
        let mut a: LibraryState = load(&path, &path);
        assert!(refresh(&path, &a).is_none());

        let mut b = read(&path);
        b.unsubscribe("UCold");
        b.subscribe(channel("UCb"));
        write_atomic(&path, &serde_json::to_vec(&b).unwrap()).unwrap();
        a.subscribe(channel("UCa")); // not saved yet
        assert!(changed(&path));
        let a2 = refresh(&path, &a).unwrap();
        let mut ids: Vec<_> = a2.subscriptions.iter().map(|c| c.id.as_str()).collect();
        ids.sort_unstable();
        assert_eq!(ids, ["UCa", "UCb"]);
        assert!(!changed(&path));
        save(&path, &a2).unwrap();
        assert_eq!(read(&path).subscriptions.len(), 2);
    }

    #[test]
    fn damaged_file_is_restored_from_backup() {
        let path = scratch("recover");
        let mut library = LibraryState::default();
        library.subscribe(channel("UCkeep"));
        save_merged(&path, None, &library).unwrap();
        let _: LibraryState = read_or_recover(&path, &path).0;
        fs::write(&path, b"{ broken").unwrap();
        let restored: LibraryState = read_or_recover(&path, &path).0;
        assert_eq!(restored.subscriptions[0].id, "UCkeep");
        assert!(path.with_extension("json.corrupt").exists());
    }

    #[test]
    fn unreadable_file_is_never_overwritten() {
        // Reading a directory fails with something other than NotFound.
        let path = scratch("unreadable");
        fs::create_dir(&path).unwrap();
        let _: LibraryState = load(&path, &path);
        assert!(save(&path, &LibraryState::default()).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn saved_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let path = scratch("mode");
        write_atomic(&path, b"{}").unwrap();
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[derive(Default, serde::Serialize, serde::Deserialize)]
    #[serde(default)]
    struct Versioned {
        schema_version: u32,
        names: Vec<String>,
        groups: std::collections::BTreeMap<String, Vec<u32>>,
    }

    impl Stored for Versioned {
        const VERSION: u32 = 2;
    }

    fn data_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("veytune-data-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn one_bad_record_does_not_cost_the_rest() {
        let dir = data_dir("salvage");
        let path = dir.join("data.json");
        let text = br#"{"schema_version":2,"names":["a",5,"b"],"groups":{"x":[1,"no"],"y":[2]}}"#;
        fs::write(&path, text).unwrap();

        let loaded: Versioned = load(&path, &path);

        assert_eq!(loaded.names, ["a", "b"]);
        assert_eq!(loaded.groups["x"], [1]);
        assert_eq!(loaded.groups["y"], [2]);
        assert_eq!(fs::read(dir.join("data.json.corrupt")).unwrap(), text);
        assert!(fs::read_to_string(dir.join("recovery.log"))
            .unwrap()
            .contains("2 unreadable"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_newer_file_is_read_but_never_saved_over() {
        let dir = data_dir("newer");
        let path = dir.join("data.json");
        let text = br#"{"schema_version":3,"names":["a"],"added":true}"#;
        fs::write(&path, text).unwrap();

        let loaded: Versioned = load(&path, &path);

        assert_eq!(loaded.names, ["a"]);
        assert!(save(&path, &loaded).is_err());
        assert_eq!(fs::read(&path).unwrap(), text);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_older_file_is_copied_before_being_upgraded() {
        let dir = data_dir("migrate");
        let path = dir.join("data.json");
        let text = br#"{"schema_version":1,"names":["a"]}"#;
        fs::write(&path, text).unwrap();

        let loaded: Versioned = load(&path, &path);

        assert_eq!(loaded.schema_version, 2);
        assert_eq!(fs::read(dir.join("data.before-v2.json")).unwrap(), text);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_missing_or_truncated_file_comes_back_from_a_backup() {
        for damage in [None, Some(&br#"{"schema_version":2,"na"#[..])] {
            let dir = data_dir("backup");
            let path = dir.join("data.json");
            fs::write(&path, br#"{"schema_version":2,"names":["a"]}"#).unwrap();
            let _: Versioned = load(&path, &path);
            match damage {
                Some(bytes) => fs::write(&path, bytes).unwrap(),
                None => fs::remove_file(&path).unwrap(),
            }

            let loaded: Versioned = load(&path, &path);

            assert_eq!(loaded.names, ["a"]);
            // Written back, so the next start finds a good file.
            assert!(matches!(
                decode::<Versioned>(&fs::read(&path).unwrap()),
                Decoded::Ok(_)
            ));
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn many_writers_at_once_lose_nothing() {
        let dir = data_dir("concurrent");
        let path = dir.join("data.json");
        std::thread::scope(|scope| {
            for window in 0..8 {
                let path = &path;
                scope.spawn(move || {
                    let mine = Versioned {
                        schema_version: 2,
                        names: Vec::new(),
                        groups: [(format!("w{window}"), vec![window])].into(),
                    };
                    let base = serde_json::to_value(Versioned::default()).unwrap();
                    save_merged(path, Some(&base), &mine).unwrap();
                });
            }
        });
        let Decoded::Ok(all) = decode::<Versioned>(&fs::read(&path).unwrap()) else {
            panic!("unreadable");
        };
        assert_eq!(all.groups.len(), 8);
        fs::remove_dir_all(dir).unwrap();
    }
}
