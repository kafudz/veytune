//! Keeps yt-dlp cheap: identical requests share one process, only a few
//! extractions run at once, background work gives way to playback, and what it all cost is
//! counted.

use crate::profile::Usage;
use anyhow::{bail, Result};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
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

/// Who is asking, most urgent first (the order is the queue order).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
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
    /// Those waiting; the smallest (priority, arrival) goes next.
    queue: BTreeSet<(Priority, u64)>,
    arrivals: u64,
    playback: Playback,
    loading_since: Option<Instant>,
}

impl GateState {
    fn loading(&self) -> bool {
        self.playback == Playback::Loading
            && self
                .loading_since
                .is_some_and(|t| t.elapsed() < LOADING_HOLD)
    }
}

/// Bounds how many extractions run at once, of every kind together. A
/// download counts until its transfer starts; transfers have their own limit.
pub struct Gate {
    cores: usize,
    state: Mutex<GateState>,
    changed: Condvar,
}

/// A look at the gate, for diagnostics.
#[derive(Clone, Copy, Debug)]
pub struct Load {
    pub limit: usize,
    pub running: usize,
    pub waiting: usize,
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

    pub fn limit(&self) -> usize {
        if self.cores >= 4 {
            3
        } else {
            2
        }
    }

    pub fn load(&self) -> Load {
        let state = lock(&self.state);
        Load {
            limit: self.limit(),
            running: state.interactive + state.background,
            waiting: state.queue.len(),
        }
    }

    fn admits(&self, state: &GateState, priority: Priority) -> bool {
        // While a video opens, mpv's own extraction takes one of the places.
        let used = state.interactive + state.background + usize::from(state.loading());
        if priority == Priority::Interactive {
            return used < self.limit();
        }
        // Catching up never takes the last place, so a click is not kept
        // waiting behind it.
        let most = match state.playback {
            _ if state.loading() => 0,
            Playback::Idle if self.cores >= 4 => 2,
            _ => 1,
        };
        state.background < most && used < self.limit() - 1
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
        let mut state = lock(&self.state);
        state.arrivals += 1;
        let ticket = (priority, state.arrivals);
        state.queue.insert(ticket);
        loop {
            if stop_asked(cancel) {
                state.queue.remove(&ticket);
                self.changed.notify_all();
                bail!("yt-dlp operation cancelled");
            }
            if state.queue.first() == Some(&ticket) && self.admits(&state, priority) {
                break;
            }
            state = self
                .changed
                .wait_timeout(state, POLL)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        state.queue.remove(&ticket);
        let interactive = priority == Priority::Interactive;
        if interactive {
            state.interactive += 1;
        } else {
            state.background += 1;
        }
        // The next in line may fit as well.
        self.changed.notify_all();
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
    /// `(stored-at, insertion sequence, value)`. The sequence breaks
    /// ties when several entries share an `Instant` (coarse clocks),
    /// so "oldest" is always well-defined and the cap is exact.
    Ready(Instant, u64, V),
}

/// Single-flight cache: callers asking for the same key while it is being
/// fetched wait for that fetch. Failures are never kept.
pub struct Flight<V> {
    entries: Mutex<HashMap<String, Entry<V>>>,
    changed: Condvar,
    next_seq: Mutex<u64>,
}

impl<V> Default for Flight<V> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            changed: Condvar::new(),
            next_seq: Mutex::new(0),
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
                Some(Entry::Ready(at, _, value)) if *at >= arrived || at.elapsed() < ttl => {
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
        // Hard capacity: evict the oldest *stored* entries (by sequence,
        // never by wall-clock guesswork) until the cache fits. *Running*
        // entries are never evicted; if everything is running, this
        // entry is simply not retained as Ready (callers still get it).
        let seq = {
            let mut next = lock(&self.next_seq);
            let seq = *next;
            *next = next.wrapping_add(1);
            seq
        };
        entries.insert(
            key.to_owned(),
            Entry::Ready(Instant::now(), seq, value.clone()),
        );
        loop {
            let ready = entries
                .values()
                .filter(|entry| matches!(entry, Entry::Ready(..)))
                .count();
            if ready <= Self::CAPACITY {
                break;
            }
            let oldest = entries
                .iter()
                .filter_map(|(k, e)| match e {
                    Entry::Ready(_, seq, _) => Some((*seq, k.clone())),
                    Entry::Running => None,
                })
                .min();
            let Some((_, oldest)) = oldest else { break };
            entries.remove(&oldest);
        }
        drop(entries);
        drop(running);
        Ok((value, false))
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Stat {
    /// Processes started (cache misses).
    pub runs: u32,
    /// Requests answered without starting one (cache hits).
    pub shared: u32,
    pub failed: u32,
    pub timed_out: u32,
    pub cancelled: u32,
    pub busy: Duration,
    pub waited: Duration,
    pub cpu: Duration,
    pub js: Duration,
    pub peak_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Ok,
    Failed,
    TimedOut,
    Cancelled,
}

/// One finished process.
#[derive(Clone, Copy, Debug)]
pub struct Run {
    pub waited: Duration,
    pub busy: Duration,
    pub outcome: Outcome,
    pub usage: Usage,
}

#[derive(Default)]
pub struct Metrics(
    Mutex<BTreeMap<&'static str, Stat>>,
    /// Why the latest failed run of each kind failed.
    Mutex<BTreeMap<&'static str, String>>,
);

impl Metrics {
    pub fn ran(&self, kind: &'static str, run: Run) {
        if std::env::var_os("VEYTUNE_PERF").is_some() {
            eprintln!(
                "veytune perf: {kind} waited={}ms ran={}ms cpu={}ms js={}ms peak={}MiB {:?}",
                run.waited.as_millis(),
                run.busy.as_millis(),
                run.usage.cpu.as_millis(),
                run.usage.js.as_millis(),
                run.usage.peak_bytes >> 20,
                run.outcome,
            );
        }
        let mut stats = lock(&self.0);
        let stat = stats.entry(kind).or_default();
        stat.runs += 1;
        stat.failed += u32::from(run.outcome == Outcome::Failed);
        stat.timed_out += u32::from(run.outcome == Outcome::TimedOut);
        stat.cancelled += u32::from(run.outcome == Outcome::Cancelled);
        stat.busy += run.busy;
        stat.waited += run.waited;
        stat.cpu += run.usage.cpu;
        stat.js += run.usage.js;
        stat.peak_bytes = stat.peak_bytes.max(run.usage.peak_bytes);
    }

    pub fn shared(&self, kind: &'static str) {
        lock(&self.0).entry(kind).or_default().shared += 1;
    }

    pub fn failed_because(&self, kind: &'static str, reason: String) {
        lock(&self.1).insert(kind, reason);
    }

    pub fn last_failures(&self) -> Vec<(&'static str, String)> {
        lock(&self.1).iter().map(|(k, v)| (*k, v.clone())).collect()
    }

    pub fn clear(&self) {
        lock(&self.1).clear();
        lock(&self.0).clear();
    }

    pub fn snapshot(&self) -> Vec<(&'static str, Stat)> {
        lock(&self.0).iter().map(|(k, v)| (*k, *v)).collect()
    }
}

/// The figures as text, for a bug report.
pub fn report(load: Load, downloads: usize, stats: &[(&'static str, Stat)]) -> String {
    let mut text = format!(
        "extractions running {}/{}, waiting {}, download processes {downloads}\n",
        load.running, load.limit, load.waiting
    );
    for (task, s) in stats {
        let runs = s.runs.max(1);
        text += &format!(
            "{task}: runs={} reused={} failed={} timeouts={} cancelled={} \
             avg={:.1}s waited={:.1}s cpu/run={:.1}s js/run={:.1}s peak={}MiB\n",
            s.runs,
            s.shared,
            s.failed,
            s.timed_out,
            s.cancelled,
            (s.busy / runs).as_secs_f32(),
            s.waited.as_secs_f32(),
            (s.cpu / runs).as_secs_f32(),
            (s.js / runs).as_secs_f32(),
            s.peak_bytes >> 20,
        );
    }
    text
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
    fn flight_capacity_is_exact_even_with_coarse_clocks() {
        // Fill past capacity back-to-back (same `Instant` on coarse clocks
        // such as this host's): exactly CAPACITY entries may be retained.
        let flight = Flight::<u32>::default();
        let long = Duration::from_secs(600);
        for i in 0..80u32 {
            let key = format!("k{i}");
            flight.get(&key, long, None, || Ok(i)).unwrap();
        }
        let stored = flight
            .entries
            .lock()
            .unwrap()
            .values()
            .filter(|e| matches!(e, Entry::Ready(..)))
            .count();
        assert_eq!(stored, Flight::<u32>::CAPACITY);
        // The newest entries survive; the oldest are gone.
        assert_eq!(flight.get("k79", long, None, || Ok(0)).unwrap(), (79, true));
        assert_eq!(flight.get("k0", long, None, || Ok(0)).unwrap(), (0, false));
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
        drop(gate.acquire(Priority::Interactive, None).unwrap());
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| gate.acquire(Priority::Background, Some(&stop)).is_ok());
            std::thread::sleep(Duration::from_millis(250));
            assert!(!waiting.is_finished());
            gate.set_playback(Playback::Playing);
            assert!(waiting.join().unwrap());
        });
    }

    #[test]
    fn all_kinds_together_never_exceed_the_limit() {
        for cores in [1, 8] {
            let gate = Gate::new(cores);
            let running = AtomicUsize::new(0);
            let most = AtomicUsize::new(0);
            std::thread::scope(|scope| {
                for i in 0..36 {
                    let (gate, running, most) = (&gate, &running, &most);
                    scope.spawn(move || {
                        let priority = [
                            Priority::Interactive,
                            Priority::Download,
                            Priority::Background,
                        ][i % 3];
                        if i == 18 {
                            gate.set_playback(Playback::Playing);
                        }
                        let _permit = gate.acquire(priority, None).unwrap();
                        let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                        most.fetch_max(now, Ordering::SeqCst);
                        assert!(gate.load().running <= gate.limit());
                        std::thread::sleep(Duration::from_millis(5));
                        running.fetch_sub(1, Ordering::SeqCst);
                    });
                }
            });
            assert!(most.load(Ordering::SeqCst) <= gate.limit());
            assert_eq!(gate.load().running, 0);
            assert_eq!(gate.load().waiting, 0);
        }
    }

    #[test]
    fn the_most_urgent_waiter_goes_first_then_by_arrival() {
        let gate = Gate::new(1);
        let first = gate.acquire(Priority::Interactive, None).unwrap();
        let second = gate.acquire(Priority::Interactive, None).unwrap();
        let order = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for (name, priority) in [
                ("refresh", Priority::Background),
                ("download", Priority::Download),
                ("search 1", Priority::Interactive),
                ("search 2", Priority::Interactive),
            ] {
                let (gate, order) = (&gate, &order);
                let ahead = gate.load().waiting;
                scope.spawn(move || {
                    let _permit = gate.acquire(priority, None).unwrap();
                    lock(order).push(name);
                    std::thread::sleep(Duration::from_millis(30));
                });
                while gate.load().waiting == ahead {
                    std::thread::yield_now();
                }
            }
            drop(first);
            std::thread::sleep(Duration::from_millis(300));
            drop(second);
        });
        assert_eq!(
            *lock(&order),
            ["search 1", "search 2", "download", "refresh"]
        );
    }

    #[test]
    fn background_work_leaves_a_place_free_and_waits_can_be_cancelled() {
        let gate = Gate::new(8);
        let cancelled = AtomicBool::new(true);
        let _first = gate.acquire(Priority::Background, None).unwrap();
        let _second = gate.acquire(Priority::Background, None).unwrap();
        assert!(gate
            .acquire(Priority::Background, Some(&cancelled))
            .is_err());
        assert!(gate.acquire(Priority::Interactive, None).is_ok());
        assert_eq!(gate.load().waiting, 0);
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
