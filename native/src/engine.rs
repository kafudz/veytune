//! Keeps yt-dlp cheap: identical requests share one process, only a few run
//! at once, background work gives way to playback, and what it all cost is
//! counted.

use anyhow::{bail, Result};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How often a waiting job looks for cancellation.
const POLL: Duration = Duration::from_millis(100);
/// A video that never finishes loading must not hold back work for good.
const LOADING_HOLD: Duration = Duration::from_secs(30);
/// mpv's extraction stays usable for downloads this long; YouTube's media
/// URLs last hours.
const EXTRACTION_TTL: Duration = Duration::from_secs(60 * 60);

/// Who is asking, most urgent first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    /// Someone is looking at a spinner.
    Interactive,
    /// The extraction at the start of a download.
    Download,
    /// Subscription refresh and other catching up.
    Background,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Playback {
    #[default]
    Idle,
    /// mpv is extracting: nothing new starts behind it.
    Loading,
    Playing,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|p| p.into_inner())
}

/// Tests share a process, and one of them raises the shutdown flag.
fn stop_asked(cancel: Option<&AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(Ordering::Relaxed))
        || (!cfg!(test) && crate::lifecycle::shutdown_requested())
}

#[derive(Default)]
struct GateState {
    interactive: usize,
    background: usize,
    downloads_waiting: usize,
    playback: Playback,
    loading_since: Option<Instant>,
}

/// Bounds how many yt-dlp processes run at once.
pub struct Gate {
    cores: usize,
    state: Mutex<GateState>,
    changed: Condvar,
}

pub struct Permit<'a> {
    gate: &'a Gate,
    interactive: bool,
}

impl Gate {
    pub fn new(cores: usize) -> Self {
        Self {
            cores,
            state: Mutex::default(),
            changed: Condvar::new(),
        }
    }

    fn background_limit(&self, state: &GateState) -> usize {
        match state.playback {
            Playback::Loading
                if state
                    .loading_since
                    .is_some_and(|t| t.elapsed() < LOADING_HOLD) =>
            {
                0
            }
            Playback::Idle if self.cores >= 4 => 2,
            _ => 1,
        }
    }

    pub fn set_playback(&self, playback: Playback) {
        let mut state = lock(&self.state);
        if state.playback != playback {
            state.playback = playback;
            state.loading_since = (playback == Playback::Loading).then(Instant::now);
            self.changed.notify_all();
        }
    }

    /// Wait for a turn; fails if `cancel` is set or the app is closing.
    pub fn acquire(&self, priority: Priority, cancel: Option<&AtomicBool>) -> Result<Permit<'_>> {
        let interactive = priority == Priority::Interactive;
        let download = priority == Priority::Download;
        let mut state = lock(&self.state);
        state.downloads_waiting += usize::from(download);
        loop {
            if stop_asked(cancel) {
                state.downloads_waiting -= usize::from(download);
                bail!("yt-dlp operation cancelled");
            }
            let free = if interactive {
                state.interactive < 2
            } else {
                state.background < self.background_limit(&state)
                    && (download || state.downloads_waiting == 0)
            };
            if free {
                break;
            }
            state = self
                .changed
                .wait_timeout(state, POLL)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        state.downloads_waiting -= usize::from(download);
        if interactive {
            state.interactive += 1;
        } else {
            state.background += 1;
        }
        Ok(Permit {
            gate: self,
            interactive,
        })
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.gate.state);
        if self.interactive {
            state.interactive -= 1;
        } else {
            state.background -= 1;
        }
        self.gate.changed.notify_all();
    }
}

enum Entry<V> {
    Running,
    Ready(Instant, V),
}

/// Single-flight cache: callers asking for the same key while it is being
/// fetched wait for that fetch. Failures are never kept.
pub struct Flight<V> {
    entries: Mutex<HashMap<String, Entry<V>>>,
    changed: Condvar,
}

impl<V> Default for Flight<V> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            changed: Condvar::new(),
        }
    }
}

/// Forgets a fetch that failed or panicked, so a waiter can take over.
struct Running<'a, V> {
    flight: &'a Flight<V>,
    key: &'a str,
}

impl<V> Drop for Running<'_, V> {
    fn drop(&mut self) {
        let mut entries = lock(&self.flight.entries);
        if matches!(entries.get(self.key), Some(Entry::Running)) {
            entries.remove(self.key);
        }
        self.flight.changed.notify_all();
    }
}

impl<V: Clone> Flight<V> {
    const CAPACITY: usize = 64;

    /// The value and whether it was shared rather than fetched here. A `ttl`
    /// of zero only joins a fetch that is already running.
    pub fn get(
        &self,
        key: &str,
        ttl: Duration,
        cancel: Option<&AtomicBool>,
        fetch: impl FnOnce() -> Result<V>,
    ) -> Result<(V, bool)> {
        let arrived = Instant::now();
        let mut entries = lock(&self.entries);
        loop {
            match entries.get(key) {
                Some(Entry::Ready(at, value)) if *at >= arrived || at.elapsed() < ttl => {
                    return Ok((value.clone(), true));
                }
                Some(Entry::Running) => {
                    if stop_asked(cancel) {
                        bail!("yt-dlp operation cancelled");
                    }
                    entries = self
                        .changed
                        .wait_timeout(entries, POLL)
                        .unwrap_or_else(|p| p.into_inner())
                        .0;
                }
                _ => break,
            }
        }
        entries.insert(key.to_owned(), Entry::Running);
        drop(entries);

        let running = Running { flight: self, key };
        let value = fetch()?;
        let mut entries = lock(&self.entries);
        while entries.len() > Self::CAPACITY {
            let oldest = entries
                .iter()
                .filter_map(|(k, e)| match e {
                    Entry::Ready(at, _) => Some((*at, k.clone())),
                    Entry::Running => None,
                })
                .min();
            let Some((_, oldest)) = oldest else { break };
            entries.remove(&oldest);
        }
        entries.insert(key.to_owned(), Entry::Ready(Instant::now(), value.clone()));
        drop(entries);
        drop(running);
        Ok((value, false))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stat {
    /// Processes started.
    pub runs: u32,
    /// Requests answered without starting one.
    pub shared: u32,
    pub failed: u32,
    pub busy: Duration,
    pub waited: Duration,
}

#[derive(Default)]
pub struct Metrics(Mutex<BTreeMap<&'static str, Stat>>);

impl Metrics {
    pub fn ran(&self, kind: &'static str, waited: Duration, busy: Duration, ok: bool) {
        if std::env::var_os("VEYTUNE_PERF").is_some() {
            eprintln!(
                "veytune perf: {kind} waited={}ms ran={}ms ok={ok}",
                waited.as_millis(),
                busy.as_millis()
            );
        }
        let mut stats = lock(&self.0);
        let stat = stats.entry(kind).or_default();
        stat.runs += 1;
        stat.failed += u32::from(!ok);
        stat.busy += busy;
        stat.waited += waited;
    }

    pub fn shared(&self, kind: &'static str) {
        lock(&self.0).entry(kind).or_default().shared += 1;
    }

    pub fn snapshot(&self) -> Vec<(&'static str, Stat)> {
        lock(&self.0).iter().map(|(k, v)| (*k, *v)).collect()
    }
}

/// What mpv's yt-dlp run found out about recently played videos.
#[derive(Default)]
pub struct Extractions(Mutex<VecDeque<(String, Instant, String)>>);

impl Extractions {
    const CAPACITY: usize = 4;

    /// Keep `json` if it describes the video `id` and nothing else.
    pub fn remember(&self, id: &str, json: String) {
        let matches = serde_json::from_str::<serde_json::Value>(&json)
            .is_ok_and(|v| v["id"] == id && v["is_live"] != true && v["formats"].is_array());
        if !matches {
            return;
        }
        let mut kept = lock(&self.0);
        kept.retain(|(k, ..)| k != id);
        kept.push_back((id.to_owned(), Instant::now(), json));
        while kept.len() > Self::CAPACITY {
            kept.pop_front();
        }
    }

    pub fn recall(&self, id: &str) -> Option<String> {
        lock(&self.0)
            .iter()
            .find(|(k, at, _)| k == id && at.elapsed() < EXTRACTION_TTL)
            .map(|(.., json)| json.clone())
    }
}

/// Why this `qjs` would make every extraction slow, from the first line of
/// its help text. yt-dlp's own notes: old builds can take minutes.
pub fn quickjs_warning(help: &str) -> Option<String> {
    let line = help.lines().next()?.trim();
    let version = line.split_whitespace().last()?;
    let parts: Vec<u32> = version
        .split(['.', '-'])
        .filter_map(|p| p.parse().ok())
        .collect();
    let (minimum, wanted): (&[u32], &str) = if line.starts_with("QuickJS-ng") {
        (&[0, 12, 0], "quickjs-ng 0.12.0")
    } else if line.starts_with("QuickJS") {
        (&[2025, 4, 26], "QuickJS 2025-04-26")
    } else {
        return None;
    };
    (parts.as_slice() < minimum)
        .then(|| format!("{line} is very slow with YouTube; install {wanted} or newer"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn simultaneous_requests_fetch_once() {
        let flight = Flight::<u32>::default();
        let fetches = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let (value, _) = flight
                        .get("a", Duration::ZERO, None, || {
                            fetches.fetch_add(1, Ordering::Relaxed);
                            std::thread::sleep(Duration::from_millis(200));
                            Ok(7)
                        })
                        .unwrap();
                    assert_eq!(value, 7);
                });
            }
        });
        assert_eq!(fetches.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn failures_are_not_kept_and_the_ttl_applies() {
        let flight = Flight::<u32>::default();
        let long = Duration::from_secs(60);
        assert!(flight.get("a", long, None, || bail!("offline")).is_err());
        assert_eq!(flight.get("a", long, None, || Ok(1)).unwrap(), (1, false));
        assert_eq!(flight.get("a", long, None, || Ok(2)).unwrap(), (1, true));
        std::thread::sleep(Duration::from_millis(5));
        let fresh = flight.get("a", Duration::ZERO, None, || Ok(3)).unwrap();
        assert_eq!(fresh, (3, false));
    }

    #[test]
    fn a_video_loading_holds_background_work_but_not_searches() {
        let gate = Gate::new(2);
        let stop = AtomicBool::new(false);
        gate.set_playback(Playback::Loading);
        assert!(gate.acquire(Priority::Interactive, None).is_ok());
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| gate.acquire(Priority::Background, Some(&stop)).is_ok());
            std::thread::sleep(Duration::from_millis(250));
            assert!(!waiting.is_finished());
            gate.set_playback(Playback::Playing);
            assert!(waiting.join().unwrap());
        });
    }

    #[test]
    fn limits_follow_cores_and_playback_and_waits_can_be_cancelled() {
        let gate = Gate::new(8);
        let cancelled = AtomicBool::new(true);
        let first = gate.acquire(Priority::Background, None).unwrap();
        let _second = gate.acquire(Priority::Background, None).unwrap();
        assert!(gate
            .acquire(Priority::Background, Some(&cancelled))
            .is_err());
        gate.set_playback(Playback::Playing);
        drop(first);
        assert!(gate.acquire(Priority::Download, Some(&cancelled)).is_err());
        assert_eq!(lock(&gate.state).downloads_waiting, 0);
    }

    #[test]
    fn extractions_are_kept_only_for_the_video_they_describe() {
        let kept = Extractions::default();
        kept.remember("abc", r#"{"id":"other","formats":[]}"#.to_owned());
        kept.remember("abc", "not json".to_owned());
        assert!(kept.recall("abc").is_none());
        kept.remember("abc", r#"{"id":"abc","formats":[]}"#.to_owned());
        assert!(kept.recall("abc").is_some());
    }

    #[test]
    fn old_quickjs_builds_are_reported() {
        assert!(quickjs_warning("QuickJS version 2021-03-27\nusage").is_some());
        assert!(quickjs_warning("QuickJS-ng version 0.11.0").is_some());
        assert!(quickjs_warning("QuickJS-ng version 0.12.1").is_none());
        assert!(quickjs_warning("QuickJS version 2025-09-13").is_none());
        assert!(quickjs_warning("something else").is_none());
    }
}
