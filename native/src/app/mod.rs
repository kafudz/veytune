use crate::{
    importer,
    model::{DownloadEvent, HistoryEntry, Video},
    player::{PlayerEvent, PlayerHandle},
    storage::{self, LibraryState, Settings},
    ytdlp::YtDlp,
};

mod browse;
mod downloads;
mod files;
mod manage;
mod playback;
mod update;
mod watch;
use crate::theme;
use eframe::egui::{self, Align, Color32, Layout, RichText, Stroke, Vec2};
use files::FileChooser;
use std::{
    path::PathBuf,
    process::Command,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, Sender, TryRecvError},
        Arc,
    },
    thread,
};

type ChannelReceiver = Receiver<(String, Result<Vec<Video>, String>)>;
type ChannelPlaylistReceiver =
    Receiver<(String, Result<Vec<crate::ytdlp::ChannelPlaylist>, String>)>;
type RemotePlaylistReceiver = Receiver<(String, String, Result<Vec<Video>, String>)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tab {
    Search,
    Music,
    Gaming,
    Movies,
    Trending,
    Shorts,
    Live,
    Feed,
    Playlists,
    History,
    Downloads,
    Library,
    Settings,
    Watch,
    Channel,
    Posts,
    Favorites,
    WatchLater,
}

impl Tab {
    /// CLI `--tab <name>` mapping (spawned windows, manual launches).
    pub(crate) fn from_name(name: &str) -> Option<Tab> {
        Some(match name.to_ascii_lowercase().as_str() {
            "home" | "search" => Tab::Search,
            "music" => Tab::Music,
            "gaming" => Tab::Gaming,
            "movies" => Tab::Movies,
            "trending" => Tab::Trending,
            "shorts" => Tab::Shorts,
            "live" => Tab::Live,
            "feed" | "subscriptions" => Tab::Feed,
            "playlists" => Tab::Playlists,
            "history" => Tab::History,
            "downloads" => Tab::Downloads,
            "library" => Tab::Library,
            "settings" => Tab::Settings,
            "posts" => Tab::Posts,
            "favorites" => Tab::Favorites,
            "watch-later" => Tab::WatchLater,
            _ => return None,
        })
    }

    /// The `--tab` name for a page that can be opened on its own.
    fn cli_name(self) -> Option<&'static str> {
        Some(match self {
            Tab::Search => "home",
            Tab::Music => "music",
            Tab::Gaming => "gaming",
            Tab::Movies => "movies",
            Tab::Trending => "trending",
            Tab::Shorts => "shorts",
            Tab::Live => "live",
            Tab::Feed => "subscriptions",
            Tab::Playlists => "playlists",
            Tab::History => "history",
            Tab::Downloads => "downloads",
            Tab::Library => "library",
            Tab::Settings => "settings",
            Tab::Posts => "posts",
            Tab::Favorites => "favorites",
            Tab::WatchLater => "watch-later",
            Tab::Watch | Tab::Channel => return None,
        })
    }
}
/// Sections of a channel page.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ChannelTab {
    Videos,
    Shorts,
    Live,
    Podcasts,
    Playlists,
    Posts,
    About,
}

/// A podcast/playlist opened from a channel tab, with its videos.
#[derive(Clone)]
struct RemotePlaylist {
    title: String,
    videos: Vec<Video>,
}

/// "+ List" playlist picker pop-up state.
pub(super) struct PlaylistPicker {
    video: Video,
    new_name: String,
    message: Option<String>,
    /// Library changed — caller persists it.
    dirty: bool,
    /// Done pressed — caller drops the picker.
    close: bool,
}

/// Picker body, shared by the floating window (other tabs) and the
/// inline Watch-page panel (which sits below the player instead of
/// overlapping the mpv child window).
pub(super) fn draw_playlist_picker_body(
    ui: &mut egui::Ui,
    picker: &mut PlaylistPicker,
    library: &mut storage::LibraryState,
    list_height: f32,
) {
    ui.label(RichText::new("Add to playlist").size(13.0).strong());
    ui.label(
        RichText::new(picker.video.title.clone())
            .size(9.0)
            .color(theme::p().text_dim),
    );
    ui.add_space(4.0);
    ui.separator();
    let video_id = picker.video.id.clone();
    let mut toggle: Option<String> = None;
    egui::ScrollArea::vertical()
        .id_salt("playlist-picker")
        .auto_shrink([false, false])
        .max_height(list_height)
        .show(ui, |ui| {
            if library.playlists.is_empty() {
                ui.label(
                    RichText::new("No playlists yet — create one below.")
                        .size(9.5)
                        .color(theme::p().text_muted),
                );
            }
            for playlist in &library.playlists {
                let in_it = playlist.videos.iter().any(|v| v.video_id == video_id);
                ui.horizontal(|ui| {
                    ui.set_min_width(ui.available_width());
                    ui.label(format!("{} ({})", playlist.name, playlist.videos.len()));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .small_button(if in_it { "✓ Remove" } else { "Add" })
                            .clicked()
                        {
                            toggle = Some(playlist.id.clone());
                        }
                    });
                });
            }
        });
    if let Some(pid) = toggle {
        let in_it = library
            .playlists
            .iter()
            .find(|p| p.id == pid)
            .is_some_and(|p| p.videos.iter().any(|v| v.video_id == video_id));
        let playlist_name = library
            .playlists
            .iter()
            .find(|p| p.id == pid)
            .map(|p| p.name.clone())
            .unwrap_or_default();
        let msg = if in_it {
            library.remove_from_playlist(&pid, &video_id);
            format!("Removed from {playlist_name}")
        } else if library.add_to_playlist(&pid, VeytuneApp::playlist_video(&picker.video)) {
            format!("Added to {playlist_name}")
        } else {
            "Already in playlist".to_owned()
        };
        picker.message = Some(msg);
        picker.dirty = true;
    }
    ui.separator();
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut picker.new_name)
                .hint_text("New playlist name…")
                .desired_width(240.0),
        );
        if ui.button("Create & add").clicked() {
            let name = picker.new_name.trim().to_owned();
            if !name.is_empty() {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let id = format!("pl-{now_ms}");
                if library.create_playlist(&id, &name)
                    && library.add_to_playlist(&id, VeytuneApp::playlist_video(&picker.video))
                {
                    picker.message = Some(format!("Created {name} and added video"));
                    picker.new_name.clear();
                    picker.dirty = true;
                } else {
                    picker.message = Some("Could not create playlist".to_owned());
                }
            }
        }
    });
    if let Some(msg) = &picker.message {
        ui.label(
            RichText::new(msg.clone())
                .size(9.0)
                .color(theme::p().success),
        );
    }
    ui.horizontal(|ui| {
        if ui.button("Done").clicked() {
            picker.close = true;
        }
    });
}

struct DownloadTask {
    id: u64,
    video_id: String,
    title: String,
    progress: f32,
    status: String,
    finished: bool,
    failed: bool,
    cancel: Arc<AtomicBool>,
    /// Delete the files once the worker reports it has stopped.
    delete_requested: bool,
    /// What the saved list keeps about this task.
    key: String,
    url: String,
    planned: Option<String>,
    saved: Option<String>,
    /// Process that runs (or ran) the download.
    owner: u32,
}

/// A search worker reply: `(generation, results)`.
type SearchReply = (u64, Result<Vec<Video>, String>);

/// A feed-refresh worker reply: `(generation, channel_id, videos)`.
use crate::feed::FeedReply;

/// One persistent, IPC-controlled mpv process plus its playback state.
/// The video surface is mpv's own window; transport controls and progress
/// live in this app's player bar (see `player` module docs).
/// Bounded worker pool: a fixed set of threads serving three bounded
/// queues (interactive first, then downloads, then background). Submitting
/// to a full queue fails (bool) instead of growing threads. A job may carry
/// a cancellation token — queued jobs whose token is set are skipped, and
/// jobs that panic are contained without losing the thread. Short-lived
/// process-reaper threads (mpv/new-window children) are not pool work and
/// stay in `reapers`, joined during normal operation and bounded at exit.
#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkQueue {
    Interactive,
    Download,
    Background,
}

type WorkJob = Box<dyn FnOnce() + Send + 'static>;

struct PoolState {
    interactive: std::collections::VecDeque<WorkJob>,
    download: std::collections::VecDeque<WorkJob>,
    background: std::collections::VecDeque<WorkJob>,
    active: usize,
    closed: bool,
}

struct Workers {
    state: Arc<(std::sync::Mutex<PoolState>, std::sync::Condvar)>,
    handles: Vec<thread::JoinHandle<()>>,
    reapers: Vec<thread::JoinHandle<()>>,
    panics: Arc<std::sync::atomic::AtomicU32>,
    submitted: Arc<std::sync::atomic::AtomicU64>,
    rejected: Arc<std::sync::atomic::AtomicU64>,
}

impl Workers {
    const MAX_QUEUE: usize = 24;
    const MAX_DOWNLOAD_QUEUE: usize = 8;

    fn new(threads: usize) -> Self {
        let threads = threads.clamp(1, 16);
        let state = Arc::new((
            std::sync::Mutex::new(PoolState {
                interactive: std::collections::VecDeque::new(),
                download: std::collections::VecDeque::new(),
                background: std::collections::VecDeque::new(),
                active: 0,
                closed: false,
            }),
            std::sync::Condvar::new(),
        ));
        let panics = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let shared = state.clone();
            let panics = panics.clone();
            handles.push(thread::spawn(move || {
                let (lock, ready) = &*shared;
                loop {
                    let job = {
                        let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
                        loop {
                            if guard.closed {
                                return;
                            }
                            if let Some(job) = guard.interactive.pop_front() {
                                guard.active += 1;
                                break job;
                            }
                            if let Some(job) = guard.download.pop_front() {
                                guard.active += 1;
                                break job;
                            }
                            if let Some(job) = guard.background.pop_front() {
                                guard.active += 1;
                                break job;
                            }
                            guard = ready.wait(guard).unwrap_or_else(|p| p.into_inner());
                        }
                    };
                    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
                    if outcome.is_err() {
                        panics.fetch_add(1, Ordering::Relaxed);
                        eprintln!("veytune: worker panicked; thread recovered");
                    }
                    let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
                    guard.active -= 1;
                    ready.notify_all();
                }
            }));
        }
        Self {
            state,
            handles,
            reapers: Vec::new(),
            panics,
            submitted: Arc::new(std::sync::atomic::AtomicU64::new(0)),
            rejected: Arc::new(std::sync::atomic::AtomicU64::new(0)),
        }
    }

    fn submit(&mut self, queue: WorkQueue, work: WorkJob) -> bool {
        let (lock, ready) = &*self.state;
        let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let closed = guard.closed;
        let (queue_ref, limit) = match queue {
            WorkQueue::Interactive | WorkQueue::Background => {
                let limit = Self::MAX_QUEUE;
                match queue {
                    WorkQueue::Interactive => (&mut guard.interactive, limit),
                    _ => (&mut guard.background, limit),
                }
            }
            WorkQueue::Download => (&mut guard.download, Self::MAX_DOWNLOAD_QUEUE),
        };
        if closed || queue_ref.len() >= limit {
            self.rejected.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        queue_ref.push_back(work);
        self.submitted.fetch_add(1, Ordering::Relaxed);
        ready.notify_one();
        true
    }

    fn spawn_interactive<F>(&mut self, work: F) -> bool
    where
        F: FnOnce() + Send + 'static,
    {
        self.submit(WorkQueue::Interactive, Box::new(work))
    }

    fn spawn_background<F>(&mut self, work: F) -> bool
    where
        F: FnOnce() + Send + 'static,
    {
        self.submit(WorkQueue::Background, Box::new(work))
    }

    fn spawn_download<F>(&mut self, work: F) -> bool
    where
        F: FnOnce() + Send + 'static,
    {
        self.submit(WorkQueue::Download, Box::new(work))
    }

    /// Backward-compatible entry point: treats the job as interactive.
    fn spawn<F>(&mut self, work: F) -> bool
    where
        F: FnOnce() + Send + 'static,
    {
        self.spawn_interactive(work)
    }

    /// A one-shot process reaper (mpv child / new app window). These are
    /// OS threads outside the pool, but still registered and joined.
    fn spawn_reaper<F>(&mut self, work: F)
    where
        F: FnOnce() + Send + 'static,
    {
        self.reapers.push(thread::spawn(work));
    }

    fn stats(&self) -> (usize, usize, usize, usize, u32, u64, u64) {
        let (lock, _) = &*self.state;
        let s = lock.lock().unwrap_or_else(|p| p.into_inner());
        (
            s.interactive.len(),
            s.download.len(),
            s.background.len(),
            s.active,
            self.panics.load(Ordering::Relaxed),
            self.submitted.load(Ordering::Relaxed),
            self.rejected.load(Ordering::Relaxed),
        )
    }

    fn reap(&mut self) {
        let mut reapers = std::mem::take(&mut self.reapers);
        let mut keep = Vec::with_capacity(reapers.len());
        while let Some(handle) = reapers.pop() {
            if handle.is_finished() {
                let _ = handle.join();
            } else {
                keep.push(handle);
            }
        }
        self.reapers = keep;
    }

    fn shutdown(&mut self, timeout: std::time::Duration) {
        {
            let (lock, ready) = &*self.state;
            let mut guard = lock.lock().unwrap_or_else(|p| p.into_inner());
            guard.closed = true;
            ready.notify_all();
        }
        let deadline = std::time::Instant::now() + timeout;
        for handle in self.handles.drain(..) {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            let started = std::time::Instant::now();
            while !handle.is_finished() && started.elapsed() < remaining {
                thread::sleep(std::time::Duration::from_millis(10));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
        self.reap();
        if !self.reapers.is_empty() {
            eprintln!(
                "veytune: {} process-reaper thread(s) still running at shutdown; detaching",
                self.reapers.len()
            );
            self.reapers.clear();
        }
    }
}

impl Default for Workers {
    fn default() -> Self {
        Self::new(6)
    }
}

#[cfg(test)]
mod worker_tests {
    use super::*;

    #[test]
    fn pool_is_bounded_and_recovers_from_panics() {
        // One thread: the job after the panicking one proves the thread
        // survived, and the panic counter is already bumped by then.
        let mut pool = Workers::new(1);
        let (tx, rx) = mpsc::channel::<()>();
        assert!(pool.submit(
            WorkQueue::Interactive,
            Box::new(move || {
                let _ = tx.send(());
            })
        ));
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        // A panicking job must not kill the pool thread.
        assert!(pool.spawn_interactive(|| panic!("boom")));
        let (tx2, rx2) = mpsc::channel::<u8>();
        assert!(pool.spawn_background(move || {
            let _ = tx2.send(7);
        }));
        assert_eq!(
            rx2.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
            7
        );
        assert!(pool.panics.load(Ordering::Relaxed) >= 1);
        pool.shutdown(std::time::Duration::from_secs(5));
    }

    #[test]
    fn full_queue_rejects_instead_of_growing() {
        let mut pool = Workers::new(1);
        let started = Arc::new(AtomicBool::new(false));
        let release = Arc::new(AtomicBool::new(false));
        let s = started.clone();
        let r = release.clone();
        assert!(pool.spawn_interactive(move || {
            s.store(true, Ordering::Relaxed);
            while !r.load(Ordering::Relaxed) {
                thread::sleep(std::time::Duration::from_millis(5));
            }
        }));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !started.load(Ordering::Relaxed) {
            assert!(std::time::Instant::now() < deadline);
            thread::sleep(std::time::Duration::from_millis(5));
        }
        let mut accepted = 0usize;
        for _ in 0..Workers::MAX_QUEUE + 4 {
            if pool.spawn_background(|| {}) {
                accepted += 1;
            }
        }
        assert_eq!(accepted, Workers::MAX_QUEUE);
        release.store(true, Ordering::Relaxed);
        pool.shutdown(std::time::Duration::from_secs(5));
    }
}

/// Outcome of one toolbar render, applied by the caller afterwards
/// (keeps the controls function free of whole-`self` borrows).
#[derive(Default)]
struct PlayerActions {
    pip_toggle: bool,
    quality_toggle: bool,
    stop: bool,
    fullscreen_toggle: bool,
    quality_pick: Option<String>,
    pip_size: Option<u32>,
    screenshot_toggle: bool,
    screenshot_pick: Option<u32>,
    cc_toggle: bool,
    cc_pick: Option<CcPick>,
}

/// A choice made on the caption row.
enum CcPick {
    Off,
    Track(i64, String),
    /// Reload with YouTube's auto-generated captions.
    Auto,
}

struct PlayerSession {
    handle: PlayerHandle,
    events: std::sync::mpsc::Receiver<PlayerEvent>,
    child: std::process::Child,
    video_id: String,
    title: String,
    position: f64,
    duration: f64,
    paused: bool,
    ended: bool,
    speed: f64,
    loop_on: bool,
    fullscreen: bool,
    video_w: u32,
    video_h: u32,
    subtitles: Vec<crate::player::SubTrack>,
    /// Select the auto-generated track once it is listed.
    pick_auto: bool,
    /// yt-dlp's reason, if the current video could not be loaded.
    extractor_error: Option<String>,
    /// This session already runs with the mweb/web fallback clients
    /// (one-shot bot-wall retry); never retry again with them.
    client_fallback: bool,
    /// Seek target applied once the (re)loaded file reports a duration.
    seek_on_load: f64,
    last_saved_progress: f64,
    /// Kept so that a restart does not depend on what page is open.
    video: Video,
    /// `loadfile` calls made, and the one mpv is now playing. While they
    /// differ, what mpv reports belongs to the previous video.
    loads: u64,
    started: u64,
    loaded: bool,
    buffering: bool,
    live: bool,
    /// mpv's `hwdec-current`: empty while decoding in software.
    hwdec: String,
    /// Caption language to restore after a restart (`None`: captions off).
    restore_captions: Option<Option<String>>,
    /// (start seconds, title), as mpv reports them for the loaded file.
    chapters: Vec<(f64, String)>,
    /// Control socket, removed when the session ends.
    ipc: Option<PathBuf>,
}

/// How often open windows look for each other's changes.
const SYNC_EVERY: std::time::Duration = std::time::Duration::from_secs(2);

impl VeytuneApp {
    /// Show what other windows saved, without a restart.
    fn sync_other_windows(&mut self, ctx: &egui::Context) {
        // egui sleeps when idle, so ask to be woken for the next look.
        ctx.request_repaint_after(SYNC_EVERY);
        if self.last_sync.elapsed() < SYNC_EVERY {
            return;
        }
        self.last_sync = std::time::Instant::now();
        if storage::library_changed() {
            // An older queued snapshot must not be written after the merge.
            self.flush_library();
            if let Some(library) = storage::refresh_library(&self.library) {
                self.library = library;
            }
        }
        if let Some(settings) = storage::refresh_settings(&self.settings) {
            let looks = (&settings.theme, &settings.custom_colors)
                != (&self.settings.theme, &self.settings.custom_colors);
            self.settings = settings;
            if looks {
                theme::apply(ctx, &self.settings.theme, &self.settings.custom_colors);
            }
        }
        self.sync_downloads();
    }
}

impl Drop for VeytuneApp {
    /// Also covers teardown paths that never reach `on_exit`.
    fn drop(&mut self) {
        self.flush_library();
    }
}

/// Textures kept in memory: comfortably more than any screen shows.
const MAX_THUMBNAILS: usize = 600;
const THUMB_RETRY: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// A list row that is only laid out near the screen. Off screen it takes
/// the height it had last time. Returns whether it was drawn.
pub(super) fn lazy_row(
    ui: &mut egui::Ui,
    key: impl std::hash::Hash + std::fmt::Debug,
    draw: impl FnOnce(&mut egui::Ui),
) -> bool {
    let id = ui.scope_id().with(key);
    if let Some(height) = ui.data(|data| data.get_temp::<f32>(id)) {
        let size = egui::Vec2::new(ui.available_width(), height);
        let rect = egui::Rect::from_min_size(ui.cursor().min, size);
        if !ui.clip_rect().expand(200.0).intersects(rect) {
            ui.allocate_space(size);
            return false;
        }
    }
    let height = ui.scope(draw).response.rect.height();
    ui.data_mut(|data| data.insert_temp(id, height));
    true
}

/// Thumbnail hosts we are willing to fetch from (HTTPS only; the fetch
/// does not follow redirects).
fn valid_thumbnail_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https" || parsed.port().is_some() || !parsed.username().is_empty() {
        return false;
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    host == "i.ytimg.com"
        || host.ends_with(".ytimg.com")
        || host.ends_with(".googleusercontent.com")
        || host.ends_with(".ggpht.com")
        || host == "dearrow-thumb.ajay.app"
}

const MAX_TEXTURE_SIDE: u32 = 2048;

fn decode_thumbnail(bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    // A small file can declare an enormous picture.
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let mut image = reader.decode().ok()?;
    // Larger than any GPU needs for a preview, and than some accept.
    if image.width().max(image.height()) > MAX_TEXTURE_SIDE {
        image = image.thumbnail(MAX_TEXTURE_SIDE, MAX_TEXTURE_SIDE);
    }
    let image = image.to_rgba8();
    let (width, height) = image.dimensions();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [width as usize, height as usize],
        image.as_raw(),
    ))
}

/// YouTube-style compact counts: 999, 1.2K, 3.4M, 1.1B.
pub(super) fn fmt_compact(count: u64) -> String {
    const UNITS: [&str; 4] = ["", "K", "M", "B"];
    let mut value = count as f64;
    let mut unit = 0;
    while value >= 1000.0 && unit < 3 {
        value /= 1000.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{count}")
    } else if value >= 10.0 {
        format!("{:.0}{}", value, UNITS[unit])
    } else {
        format!("{value:.1}{}", UNITS[unit])
    }
}

/// Relative age for a Unix-seconds timestamp: "3 days ago", "2 months ago".
pub(super) fn age_label(timestamp_secs: i64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(timestamp_secs);
    let diff = (now - timestamp_secs).max(0);
    const MINUTE: i64 = 60;
    const HOUR: i64 = 60 * MINUTE;
    const DAY: i64 = 24 * HOUR;
    match diff {
        d if d < HOUR => {
            let n = (d / MINUTE).max(1);
            format!("{n} minute{} ago", if n == 1 { "" } else { "s" })
        }
        d if d < DAY => {
            let n = d / HOUR;
            format!("{n} hour{} ago", if n == 1 { "" } else { "s" })
        }
        d if d < 30 * DAY => {
            let n = d / DAY;
            format!("{n} day{} ago", if n == 1 { "" } else { "s" })
        }
        d if d < 365 * DAY => {
            let n = d / (30 * DAY);
            format!("{n} month{} ago", if n == 1 { "" } else { "s" })
        }
        d => {
            let n = d / (365 * DAY);
            format!("{n} year{} ago", if n == 1 { "" } else { "s" })
        }
    }
}

/// Absolute calendar date for a Unix-seconds timestamp: "2 Jan 2027"
/// (UTC), via the shared civil-from-days conversion further down.
pub(super) fn date_label(timestamp_secs: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (year, month, day) = civil_ymd(timestamp_secs.div_euclid(86_400));
    format!("{day} {} {year}", MONTHS[(month - 1) as usize])
}

/// The date portion of a video's meta line. Live streams read "LIVE",
/// upcoming/future-dated ones get their absolute date (an age label
/// would clamp them to "1 minute ago"), past streams show the date
/// they streamed, and uploads keep the relative age.
pub(super) fn video_date_label(video: &Video) -> String {
    if video.is_live_now() {
        return "LIVE".to_owned();
    }
    let Some(ts) = video.timestamp else {
        return String::new();
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(ts);
    if video.is_upcoming() || ts > now {
        let date = date_label(ts);
        return if video.is_upcoming() || video.is_stream {
            format!("Upcoming · {date}")
        } else {
            date
        };
    }
    if video.is_stream {
        format!("Streamed {}", date_label(ts))
    } else {
        age_label(ts)
    }
}

/// Circular channel avatar placeholder: filled circle + initial letter.
/// Parse mpv's `chapter-list` property.
pub(super) fn chapters_from(value: &serde_json::Value) -> Vec<(f64, String)> {
    let Some(list) = value.as_array() else {
        return Vec::new();
    };
    list.iter()
        .enumerate()
        .filter_map(|(index, chapter)| {
            let start = chapter.get("time")?.as_f64()?;
            let title = chapter
                .get("title")
                .and_then(serde_json::Value::as_str)
                .filter(|t| !t.is_empty())
                .map_or_else(|| format!("Chapter {}", index + 1), str::to_owned);
            Some((start, title))
        })
        .collect()
}

/// Image-cache key of a channel picture (video IDs cannot contain `:`).
pub(super) fn avatar_key(channel_id: &str) -> String {
    format!("avatar:{channel_id}")
}

pub(super) fn draw_avatar(ui: &mut egui::Ui, name: &str, size: f32) {
    let initial = name.chars().next().unwrap_or('?').to_ascii_uppercase();
    let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(size), egui::Sense::hover());
    let painter = ui.painter();
    painter.circle_filled(rect.center(), size / 2.0, theme::p().chip_hover);
    let text = initial.to_string();
    let galley = painter.layout_no_wrap(
        text,
        egui::FontId::proportional(size * 0.5),
        theme::p().text,
    );
    painter.galley(rect.center() - galley.size() / 2.0, galley, Color32::WHITE);
}

/// Cover-crop UVs: centre-crop the source so it fills `dst` without
/// distortion (hqdefault thumbs are 4:3, cards are 16:9).
pub(super) fn cover_uv(src_size: egui::Vec2, dst: egui::Rect) -> egui::Rect {
    if src_size.x <= 0.0 || src_size.y <= 0.0 || dst.height() <= 0.0 {
        return egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
    }
    let src_aspect = src_size.x / src_size.y;
    let dst_aspect = dst.width() / dst.height();
    if src_aspect > dst_aspect {
        let keep_w = dst_aspect / src_aspect;
        let x0 = (1.0 - keep_w) / 2.0;
        egui::Rect::from_min_max(egui::pos2(x0, 0.0), egui::pos2(x0 + keep_w, 1.0))
    } else {
        let keep_h = src_aspect / dst_aspect;
        let y0 = (1.0 - keep_h) / 2.0;
        egui::Rect::from_min_max(egui::pos2(0.0, y0), egui::pos2(1.0, y0 + keep_h))
    }
}

/// Egui temp-data key carrying the arguments of a requested new window.
fn new_window_request() -> egui::Id {
    egui::Id::unique("veytune-new-window")
}

/// Right-click menu entry that asks for a window started with `args`.
fn open_in_new_window_item(ui: &mut egui::Ui, args: impl FnOnce() -> Vec<String>) {
    if ui.button("Open in new window").clicked() {
        let args = args();
        ui.data_mut(|data| data.insert_temp(new_window_request(), args));
        ui.close();
    }
}

/// Right-click menu of a video thumbnail or title.
pub(super) fn video_context_menu(response: &egui::Response, video: &Video) {
    response.context_menu(|ui| {
        open_in_new_window_item(ui, || match serde_json::to_string(video) {
            Ok(json) => vec!["--video-json".to_owned(), json],
            Err(_) => vec!["--video".to_owned(), video.id.clone()],
        });
        if ui.button("Copy link").clicked() {
            ui.ctx().copy_text(video.display_url());
            ui.close();
        }
    });
}

/// Thumbnail-only rendering (16:9, duration badge). Returns clicked.
pub(super) fn draw_thumbnail(
    ui: &mut egui::Ui,
    video: &Video,
    texture: Option<(&egui::TextureHandle, egui::Vec2)>,
    width: f32,
) -> bool {
    let mut clicked = false;
    let thumb_h = width * 9.0 / 16.0;
    let (rect, response) =
        ui.allocate_exact_size(egui::Vec2::new(width, thumb_h), egui::Sense::click());
    if response.clicked() {
        clicked = true;
    }
    video_context_menu(&response, video);
    let painter = ui.painter().clone();
    painter.rect_filled(rect, egui::CornerRadius::same(3), theme::p().placeholder);
    match texture {
        Some((texture, size)) => {
            painter.image(texture.id(), rect, cover_uv(size, rect), Color32::WHITE);
        }
        None => {
            let galley = painter.layout_no_wrap(
                "▶".to_owned(),
                egui::FontId::proportional(26.0),
                theme::p().text_muted,
            );
            painter.galley(
                rect.center() - galley.size() / 2.0,
                galley,
                theme::p().text_muted,
            );
        }
    }
    // Duration badge (bottom-right, YouTube-style); live/upcoming
    // streams get a status badge instead of a duration.
    let badge = if video.is_live_now() {
        "LIVE".to_owned()
    } else if video.is_upcoming() {
        "UPCOMING".to_owned()
    } else {
        video.duration_label()
    };
    let badge_bg = if video.is_live_now() {
        Color32::from_rgb(204, 0, 0)
    } else {
        Color32::from_black_alpha(200)
    };
    if badge != "Duration unavailable" {
        let galley =
            painter.layout_no_wrap(badge, egui::FontId::proportional(10.0), Color32::WHITE);
        let badge_rect = egui::Rect::from_min_size(
            egui::pos2(
                rect.right() - galley.size().x - 12.0,
                rect.bottom() - galley.size().y - 10.0,
            ),
            galley.size() + egui::Vec2::new(8.0, 3.0),
        );
        painter.rect_filled(badge_rect, egui::CornerRadius::same(3), badge_bg);
        painter.galley(
            badge_rect.center() - galley.size() / 2.0,
            galley,
            Color32::WHITE,
        );
    }
    clicked
}

/// YouTube-style video card: 16:9 thumbnail with duration badge, title,
/// channel row and compact meta. Returns true when clicked.
pub(super) fn draw_video_card(
    ui: &mut egui::Ui,
    video: &Video,
    texture: Option<(&egui::TextureHandle, egui::Vec2)>,
    width: f32,
) -> bool {
    let mut clicked = false;
    ui.vertical(|ui| {
        ui.set_width(width);
        clicked = draw_thumbnail(ui, video, texture, width);
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let channel = if video.uploader.is_empty() {
                "Unknown channel"
            } else {
                &video.uploader
            };
            draw_avatar(ui, channel, 30.0);
            ui.add_space(4.0);
            ui.vertical(|ui| {
                let title_resp = ui.add(
                    egui::Label::new(RichText::new(video.title.as_str()).size(11.0).strong())
                        .sense(egui::Sense::click()),
                );
                if title_resp.clicked() {
                    clicked = true;
                }
                video_context_menu(&title_resp, video);
                ui.label(RichText::new(channel).size(9.5).color(theme::p().text_dim));
                let mut meta = video.duration_label();
                if let Some(views) = video.view_count {
                    meta = format!("{} views", fmt_compact(views));
                }
                let date = video_date_label(video);
                if !date.is_empty() {
                    meta.push_str(&format!(" · {date}"));
                }
                ui.label(RichText::new(meta).size(9.5).color(theme::p().text_dim));
            });
        });
    });
    clicked
}

/// Shared state for a category-browse feed tab (Music/Gaming/Movies).
#[derive(Default)]
struct CategoryFeed {
    videos: Vec<Video>,
    loading: bool,
    tried: bool,
    error: Option<String>,
    receiver: Option<Receiver<Result<Vec<Video>, String>>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CategoryKind {
    Music,
    Gaming,
    Movies,
    Trending,
}

impl CategoryKind {
    fn title(self) -> &'static str {
        match self {
            CategoryKind::Music => "YouTube Music",
            CategoryKind::Gaming => "YouTube Gaming",
            CategoryKind::Movies => "YouTube Movies",
            CategoryKind::Trending => "Trending: most viewed this week",
        }
    }
    fn label(self) -> &'static str {
        match self {
            CategoryKind::Music => "music",
            CategoryKind::Gaming => "gaming",
            CategoryKind::Movies => "movies",
            CategoryKind::Trending => "trending",
        }
    }
}

pub struct VeytuneApp {
    ytdlp: YtDlp,
    yt_dlp_version: Option<String>,
    query: String,
    videos: Vec<Video>,
    /// `(generation, result)` — a reply whose generation is no longer
    /// current (superseded by a newer search or cancelled) is discarded,
    /// so a slow stale query cannot overwrite fresh results.
    search_receiver: Option<Receiver<SearchReply>>,
    search_cancel: Option<Arc<AtomicBool>>,
    comments_cancel: Arc<AtomicBool>,
    search_generation: u64,
    download_sender: Sender<DownloadEvent>,
    download_receiver: Receiver<DownloadEvent>,
    /// `None` once the version probe has answered (or its thread died):
    /// polling a disconnected channel every frame is wasted work.
    version_receiver: Option<Receiver<Result<String, String>>>,
    version_checked: bool,
    downloads: Vec<DownloadTask>,
    next_task_id: u64,
    settings: Settings,
    download_directory_edit: String,
    current_tab: Tab,
    busy: bool,
    status_message: String,
    error_message: Option<String>,
    /// Failed video and position, offered as Retry in the error bar.
    retry: Option<(Video, f64)>,
    recovery: crate::playstate::Recovery,
    /// Subscriptions + history (native `library.json`, legacy-imported or
    /// recorded locally when a video is played).
    library: LibraryState,
    library_writer: Option<crate::persist::Writer<LibraryState>>,
    /// Cached media-file listing for the Library tab. Refreshing this on
    /// every egui frame (the previous behaviour) meant a `read_dir` +
    /// sort + allocations 60×/second; it only changes on refresh events.
    library_files: Vec<PathBuf>,
    import_receiver: Option<Receiver<Result<importer::ImportData, String>>>,
    /// Feed-refresh worker replies: `(generation, channel_id, result)`.
    feed_receiver: Option<Receiver<FeedReply>>,
    feed_cancel: Option<Arc<AtomicBool>>,
    feed_generation: u64,
    feed_status: String,
    feed_done: usize,
    feed_total: usize,
    feed_added: usize,
    feed_failed: usize,
    feed_failed_names: Vec<String>,
    /// Last submitted search text + whether it was a URL (history rules).
    search_text: String,
    search_was_url: bool,
    /// Integrated mpv session, if one is running.
    player: Option<PlayerSession>,
    /// X11 top-level window ID (for mpv --wid embedding), if on X11.
    x11_parent: Option<u64>,
    /// Embedded mpv child window, if created.
    embed: Option<crate::player::X11Embed>,
    embed_failed: bool,
    /// Physical-pixel rect of the Watch page player area (last frame).
    video_rect: Option<(i32, i32, u32, u32)>,
    /// Hysteresis state for the pinned player (see watch.rs capture):
    /// pin threshold and unpin threshold differ by a dead band so
    /// wheel jitter at the boundary can't flip the state per-frame.
    player_pinned: bool,
    /// Previous frame's tab, for auto-PiP transitions.
    prev_tab: Tab,
    /// Counter for unique mpv IPC socket paths.
    mpv_counter: u64,
    /// Position to seek to after a quality-change respawn.
    pending_seek: f64,
    /// Next spawned player uses the mweb/web fallback clients (set by
    /// the one-shot bot-wall retry; consumed by `play_video`).
    pending_client_fallback: bool,
    /// All detached worker threads (see `Workers`).
    workers: Workers,
    /// YouTube-style layout state.
    sidebar_collapsed: bool,
    /// Header profile strip (select/add/remove profiles) is showing.
    profile_menu_open: bool,
    searched: bool,
    watch: Option<Video>,
    watch_queue: Vec<Video>,
    /// Tab the user came from when entering Watch; playback ending
    /// auto-closes back to it.
    watch_origin_tab: Tab,
    /// Open channel page: `(channel_id, display_name)`.
    channel_page: Option<(String, String)>,
    channel_videos: Vec<Video>,
    channel_receiver: Option<ChannelReceiver>,
    /// Set when another channel is opened, to stop the last one's requests.
    channel_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The channel page's Shorts, fetched when that tab is first opened.
    channel_tab: ChannelTab,
    /// Shorts and streams of the open channel, loaded when first shown.
    channel_shorts: Option<Vec<Video>>,
    channel_live: Option<Vec<Video>>,
    channel_list_receiver: Option<(ChannelTab, ChannelReceiver)>,
    /// Podcast/playlist listings of the open channel, loaded on demand.
    channel_podcasts: Option<Vec<crate::ytdlp::ChannelPlaylist>>,
    channel_playlists: Option<Vec<crate::ytdlp::ChannelPlaylist>>,
    channel_playlist_receiver: Option<(ChannelTab, ChannelPlaylistReceiver)>,
    /// Playlist opened from a channel tab, shown in place of the tab.
    remote_playlist: Option<RemotePlaylist>,
    remote_playlist_receiver: Option<RemotePlaylistReceiver>,
    channel_posts: Option<Result<Vec<crate::model::CommunityPost>, String>>,
    channel_posts_receiver: Option<Receiver<crate::posts::PostsReply>>,
    /// Channel pictures learnt this session, by channel ID.
    channel_avatars: std::collections::HashMap<String, String>,
    avatar_receiver: Option<Receiver<(String, Option<String>)>>,
    /// Post IDs expanded on the Posts page.
    expanded_posts: std::collections::HashSet<String>,
    /// Decoded thumbnail textures by video ID.
    thumbnails: std::collections::HashMap<String, (egui::TextureHandle, egui::Vec2)>,
    /// Where downloaded thumbnails are kept between runs.
    thumb_dir: PathBuf,
    /// A theme change not yet written to the settings file.
    theme_unsaved: bool,
    thumb_loading: std::collections::HashSet<String>,
    thumb_failed: std::collections::HashMap<String, std::time::Instant>,
    /// Loaded thumbnails, oldest first, for eviction.
    thumb_order: std::collections::VecDeque<String>,
    /// When we last looked for other windows' changes.
    last_sync: std::time::Instant,
    /// Community posts shown so far ("Show more" raises it).
    posts_shown: usize,
    thumb_sender: Sender<(String, Result<egui::ColorImage, String>)>,
    thumb_receiver: Receiver<(String, Result<egui::ColorImage, String>)>,
    /// Picture-in-picture mode (X11 embed floating window).
    pip: bool,
    /// Embedded fullscreen: app window itself is fullscreen and only
    /// the video surface is drawn (mpv's fullscreen property is a no-op
    /// on a --wid child window).
    player_fullscreen: bool,
    dearrow_sender: Sender<(String, Option<crate::dearrow::Branding>)>,
    dearrow_receiver: Receiver<(String, Option<crate::dearrow::Branding>)>,
    /// Branding for the currently-watched video: `(video_id, branding)`.
    dearrow_state: Option<(String, crate::dearrow::Branding)>,
    comments_sender: Sender<(String, Result<Vec<crate::model::Comment>, String>)>,
    comments_receiver: Receiver<(String, Result<Vec<crate::model::Comment>, String>)>,
    channel_desc_sender: Sender<(String, Option<String>, Option<u64>)>,
    channel_desc_receiver: Receiver<(String, Option<String>, Option<u64>)>,
    /// `(channel_id, description, subscribers)` last fetched/shown
    /// (empty description = none known).
    channel_desc: Option<(String, String, Option<u64>)>,
    watch_latest_sender: Sender<(String, Option<Video>)>,
    watch_latest_receiver: Receiver<(String, Option<Video>)>,
    /// `(channel_id, newest video)` for the Watch page latest card.
    watch_latest: Option<(String, Video)>,
    /// Channels still to read in the running posts refresh, one job at a
    /// time so searches can run in between.
    posts_queue: std::collections::VecDeque<String>,
    posts_receiver: Option<Receiver<crate::posts::PostsReply>>,
    posts_requested: bool,
    /// Which tab of the Home page is showing.
    home_tab: Tab,
    posts_failed: usize,
    posts_found: usize,
    posts_error: String,
    posts_status: String,
    comments: Vec<crate::model::Comment>,
    comments_loading: bool,
    comments_for: Option<String>,
    new_playlist_name: String,
    new_profile_name: String,
    renaming_playlist: Option<String>,
    rename_text: String,
    delete_confirm: Option<String>,
    invidious_instance_edit: String,
    subscriptions_import_path_edit: String,
    file_chooser: Option<FileChooser>,
    playlist_picker: Option<PlaylistPicker>,
    /// Transient bottom-center confirmation ("Link copied", …).
    toast: Option<(String, std::time::Instant)>,
    music_feed: CategoryFeed,
    gaming_feed: CategoryFeed,
    movies_feed: CategoryFeed,
    trending_feed: CategoryFeed,
    history_confirm_clear: bool,
    quality_open: bool,
    cc_open: bool,
    /// Ask yt-dlp for auto-generated captions when playing.
    auto_captions: bool,
    screenshot_open: bool,
    screenshot_receiver: Option<Receiver<Result<PathBuf, String>>>,
    egui_ctx: egui::Context,
    /// Header badge and wordmark.
    header_logo: Option<HeaderImage>,
    header_wordmark: Option<HeaderImage>,
}

/// An embedded header image, resampled to the exact pixel height it is drawn
/// at: letting the GPU shrink it several times over looks soft.
struct HeaderImage {
    name: &'static str,
    /// Premultiplied, so that resampling does not fringe the edges.
    source: image::RgbaImage,
    texture: Option<(u32, egui::TextureHandle)>,
}

impl HeaderImage {
    fn new(name: &'static str, png: &[u8]) -> Option<Self> {
        let mut source = image::load_from_memory(png).ok()?.to_rgba8();
        for pixel in source.pixels_mut() {
            let alpha = u16::from(pixel[3]);
            for channel in &mut pixel.0[..3] {
                *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            }
        }
        Some(Self {
            name,
            source,
            texture: None,
        })
    }

    /// The image `height` physical pixels tall, made when first needed.
    fn at_height(&mut self, ctx: &egui::Context, height: u32) -> &egui::TextureHandle {
        if self.texture.as_ref().is_none_or(|(h, _)| *h != height) {
            let (w, h) = self.source.dimensions();
            let width = ((w * height + h / 2) / h).max(1);
            let scaled = image::imageops::resize(
                &self.source,
                width,
                height,
                image::imageops::FilterType::Lanczos3,
            );
            let image = egui::ColorImage::from_rgba_premultiplied(
                [width as usize, height as usize],
                scaled.as_raw(),
            );
            let texture = ctx.load_texture(self.name, image, egui::TextureOptions::LINEAR);
            self.texture = Some((height, texture));
        }
        &self.texture.as_ref().expect("made above").1
    }
}

/// `(year, month, day)` for a count of days since 1970-01-01
/// (Howard Hinnant's civil_from_days algorithm).
fn civil_ymd(days_since_epoch: i64) -> (i64, i64, i64) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    if month <= 2 {
        year += 1;
    }
    (year, month, day)
}

/// Civil date (`YYYY-MM-DD`) for a count of days since 1970-01-01.
fn civil_from_days(days_since_epoch: i64) -> String {
    let (year, month, day) = civil_ymd(days_since_epoch);
    format!("{year:04}-{month:02}-{day:02}")
}

fn today_civil_string() -> String {
    let days = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| (d.as_secs() / 86_400) as i64)
        .unwrap_or(0);
    civil_from_days(days)
}

/// Interpret pill input as an address when it looks like one: full or
/// bare YouTube URLs (watch/shorts/embed/live/youtu.be), bare video
/// IDs, or any scheme-ful URL. Returns the URL to resolve, or None to
/// treat the input as search text.
fn normalize_address_input(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return None;
    }
    let is_id = |s: &str| {
        s.len() == 11
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    };
    // Bare video ID. IDs look random (mixed case with digits, or several
    // lower-to-upper turns); "Programming" or "PlayStation" must search.
    let looks_random = || {
        let has = |test: fn(&u8) -> bool| t.bytes().any(|b| test(&b));
        let turns = t
            .as_bytes()
            .windows(2)
            .filter(|w| w[0].is_ascii_lowercase() && w[1].is_ascii_uppercase())
            .count();
        has(u8::is_ascii_lowercase)
            && has(u8::is_ascii_uppercase)
            && (has(u8::is_ascii_digit) || turns >= 2)
    };
    if is_id(t) && looks_random() {
        return Some(format!("https://www.youtube.com/watch?v={t}"));
    }
    let stripped = t
        .strip_prefix("https://")
        .or_else(|| t.strip_prefix("http://"))
        .unwrap_or(t);
    let had_scheme = stripped.len() != t.len();
    let host = stripped
        .split('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let yt_host = matches!(
        host.as_str(),
        "youtube.com"
            | "www.youtube.com"
            | "m.youtube.com"
            | "music.youtube.com"
            | "youtu.be"
            | "www.youtu.be"
            | "youtube-nocookie.com"
            | "www.youtube-nocookie.com"
    );
    if yt_host {
        let path = stripped[host.len()..]
            .split(['?', '#'])
            .next()
            .unwrap_or("");
        let segments: Vec<&str> = path.split('/').collect();
        let mut id: Option<&str> = None;
        if host.contains("youtu.be") {
            id = segments.get(1).copied();
        } else if segments.get(1) == Some(&"watch") {
            id = stripped
                .split('?')
                .nth(1)
                .and_then(|q| q.split('&').find_map(|pair| pair.strip_prefix("v=")));
        } else if matches!(
            segments.get(1).copied(),
            Some("shorts" | "embed" | "live" | "v")
        ) {
            id = segments.get(2).copied();
        }
        if let Some(id) = id.filter(|id| is_id(id)) {
            return Some(format!("https://www.youtube.com/watch?v={id}"));
        }
        return Some(format!("https://{stripped}"));
    }
    if had_scheme {
        Some(t.to_owned())
    } else {
        None
    }
}

/// Where distributions install the color emoji font.
const COLOR_EMOJI: &[&str] = &[
    "/usr/share/fonts/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/truetype/noto/NotoColorEmoji.ttf",
    "/usr/share/fonts/noto-emoji/NotoColorEmoji.ttf",
    "/usr/share/fonts/google-noto-color-emoji-fonts/NotoColorEmoji.ttf",
    "/usr/share/fonts/google-noto-emoji/NotoColorEmoji.ttf",
    "/usr/share/fonts/TTF/NotoColorEmoji.ttf",
];

impl VeytuneApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        // Compact theme: dense spacing, small radii, thin scrollbars.
        // Colours come from the saved theme (see `theme`).
        let settings = storage::load_settings();
        theme::apply(&cc.egui_ctx, &settings.theme, &settings.custom_colors);
        // Default font: Noto Sans (noto-fonts package) when present,
        // first in the proportional family; DejaVu remains as fallback
        // for icon glyphs (⌂ ▦ ♫ …) Noto may lack. Silently skipped
        // where the files are absent.
        {
            let mut fonts = egui::FontDefinitions::default();
            let load_into =
                |fonts: &mut egui::FontDefinitions, name: &str, paths: &[&str]| -> bool {
                    for path in paths {
                        if let Ok(bytes) = std::fs::read(path) {
                            fonts.font_data.insert(
                                name.into(),
                                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
                            );
                            return true;
                        }
                    }
                    false
                };
            let noto = load_into(
                &mut fonts,
                "noto",
                &[
                    "/usr/share/fonts/noto/NotoSans-Regular.ttf",
                    "/usr/share/fonts/TTF/NotoSans-Regular.ttf",
                ],
            );
            let noto_cjk = load_into(
                &mut fonts,
                "noto-cjk",
                &[
                    "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
                    "/usr/share/fonts/noto/NotoSansCJK-Regular.ttc",
                    "/usr/share/fonts/TTF/NotoSansCJK-Regular.ttc",
                ],
            );
            let noto_cjk_bold = load_into(
                &mut fonts,
                "noto-cjk-bold",
                &[
                    "/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc",
                    "/usr/share/fonts/noto/NotoSansCJK-Bold.ttc",
                    "/usr/share/fonts/TTF/NotoSansCJK-Bold.ttc",
                ],
            );
            let noto_bold = load_into(
                &mut fonts,
                "noto-bold",
                &[
                    "/usr/share/fonts/noto/NotoSans-Bold.ttf",
                    "/usr/share/fonts/TTF/NotoSans-Bold.ttf",
                ],
            );
            let dejavu = load_into(
                &mut fonts,
                "dejavu",
                &["/usr/share/fonts/TTF/DejaVuSans.ttf"],
            );
            let dejavu_bold = load_into(
                &mut fonts,
                "dejavu-bold",
                &["/usr/share/fonts/TTF/DejaVuSans-Bold.ttf"],
            );
            let noto_mono = load_into(
                &mut fonts,
                "noto-mono",
                &[
                    "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
                    "/usr/share/fonts/TTF/NotoSansMono-Regular.ttf",
                ],
            );
            let _ = (noto_bold, noto_cjk_bold, dejavu_bold);
            // Bundled Nerd Font supplies UI icons (FontAwesome codpoints
            // in U+F000.. range); emoji remains for video/channel content
            // only. System path first, bundled file as fallback.
            let nerd = load_into(
                &mut fonts,
                "nerd",
                &[
                    "/usr/share/fonts/TTF/JetBrainsMonoNerdFont-Regular.ttf",
                    "/usr/share/fonts/TTF/HackNerdFont-Regular.ttf",
                ],
            ) || {
                fonts.font_data.insert(
                    "nerd".into(),
                    std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
                        "../../assets/fonts/JetBrainsMonoNerdFont-Regular.ttf"
                    ))),
                );
                true
            };
            // Bundled so Hindi works without any system font (OFL).
            fonts.font_data.insert(
                "noto-devanagari".into(),
                std::sync::Arc::new(egui::FontData::from_static(include_bytes!(
                    "../../assets/fonts/NotoSansDevanagari-Regular.ttf"
                ))),
            );
            let family = fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default();
            if noto {
                family.insert(0, "noto".into());
            }
            if noto_cjk {
                family.insert(if noto { 1 } else { 0 }, "noto-cjk".into());
            }
            if dejavu {
                family.push("dejavu".into());
            }
            if dejavu_bold {
                family.push("dejavu-bold".into());
            }
            if nerd {
                family.push("nerd".into());
            }
            // Color emoji, ahead of egui's black-and-white ones but behind
            // the text fonts, whose digits and symbols must win.
            if load_into(&mut fonts, "emoji", COLOR_EMOJI) {
                for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                    let names = fonts.families.entry(family).or_default();
                    let at = names
                        .iter()
                        .position(|name| name == "NotoEmoji-Regular")
                        .unwrap_or(names.len());
                    names.insert(at, "emoji".into());
                }
            }
            // Last, so it only supplies what the others lack.
            for family in [egui::FontFamily::Proportional, egui::FontFamily::Monospace] {
                fonts
                    .families
                    .entry(family)
                    .or_default()
                    .push("noto-devanagari".into());
            }
            if noto_mono {
                fonts
                    .families
                    .entry(egui::FontFamily::Monospace)
                    .or_default()
                    .insert(0, "noto-mono".into());
            }
            cc.egui_ctx.set_fonts(fonts);
        }
        cc.egui_ctx.all_styles_mut(|style| {
            style
                .text_styles
                .insert(egui::TextStyle::Body, egui::FontId::proportional(11.0));
            style
                .text_styles
                .insert(egui::TextStyle::Button, egui::FontId::proportional(11.0));
            style
                .text_styles
                .insert(egui::TextStyle::Small, egui::FontId::proportional(9.0));
            style.spacing.item_spacing = Vec2::new(8.0, 6.0);
            style.spacing.button_padding = Vec2::new(9.0, 5.0);
            // Scrollbars stay slim, also while hovered.
            let mut scroll = egui::style::ScrollStyle::floating();
            scroll.bar_width = 4.0;
            scroll.floating_width = 2.0;
            style.spacing.scroll = scroll;
        });

        let x11_parent = {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            cc.window_handle()
                .ok()
                .and_then(|handle| match handle.as_raw() {
                    RawWindowHandle::Xlib(x) => Some(x.window),
                    RawWindowHandle::Xcb(x) => Some(x.window.get() as u64),
                    _ => None,
                })
        };
        let (thumb_tx, thumb_rx) = mpsc::channel();
        let (dearrow_tx, dearrow_rx) = mpsc::channel();
        let (comments_tx, comments_rx) = mpsc::channel();
        let (channel_desc_tx, channel_desc_rx) = mpsc::channel();
        let (watch_latest_tx, watch_latest_rx) = mpsc::channel();
        let download_directory_edit = settings.download_directory.clone();
        let invidious_instance_edit = settings.invidious_instance.clone();
        let (download_sender, download_receiver) = mpsc::channel();
        let ytdlp = YtDlp::new();
        let version_probe = ytdlp.clone();
        let (version_tx, version_rx) = mpsc::channel();
        let mut workers = Workers::new(settings.worker_threads);
        workers.spawn(move || {
            crate::ytdlp::check_quickjs();
            let result = version_probe.version().map_err(|error| error.to_string());
            let _ = version_tx.send(result);
        });

        let library = storage::load_library();

        Self {
            ytdlp,
            yt_dlp_version: None,
            query: String::new(),
            videos: Vec::new(),
            search_receiver: None,
            search_cancel: None,
            comments_cancel: Arc::default(),
            search_generation: 0,
            download_sender,
            download_receiver,
            version_receiver: Some(version_rx),
            version_checked: false,
            downloads: downloads::load_tasks(),
            next_task_id: 1_000_000,
            settings,
            download_directory_edit,
            current_tab: Tab::Search,
            busy: false,
            status_message: "Ready".to_owned(),
            error_message: None,
            retry: None,
            recovery: Default::default(),
            library_files: Vec::new(),
            library,
            library_writer: None,
            import_receiver: None,
            feed_receiver: None,
            feed_cancel: None,
            feed_generation: 0,
            feed_status: String::new(),
            feed_done: 0,
            feed_total: 0,
            feed_added: 0,
            feed_failed: 0,
            feed_failed_names: Vec::new(),
            search_text: String::new(),
            search_was_url: false,
            player: None,
            x11_parent,
            embed: None,
            embed_failed: false,
            video_rect: None,
            player_pinned: false,
            prev_tab: Tab::Search,
            mpv_counter: 0,
            pending_seek: 0.0,
            pending_client_fallback: false,
            workers,
            sidebar_collapsed: false,
            profile_menu_open: false,
            searched: false,
            watch: None,
            watch_queue: Vec::new(),
            watch_origin_tab: Tab::Search,
            channel_page: None,
            channel_videos: Vec::new(),
            channel_receiver: None,
            channel_cancel: Default::default(),
            channel_tab: ChannelTab::Videos,
            channel_shorts: None,
            channel_live: None,
            channel_list_receiver: None,
            channel_podcasts: None,
            channel_playlists: None,
            channel_playlist_receiver: None,
            remote_playlist: None,
            remote_playlist_receiver: None,
            channel_posts: None,
            channel_posts_receiver: None,
            channel_avatars: std::collections::HashMap::new(),
            avatar_receiver: None,
            expanded_posts: std::collections::HashSet::new(),
            thumbnails: std::collections::HashMap::new(),
            thumb_dir: {
                // With no private folder at all, use a path that cannot be
                // written, never a relative one.
                let dir = crate::thumbs::cache_dir()
                    .unwrap_or_else(|| PathBuf::from("/dev/null/veytune"));
                crate::thumbs::prune(&dir);
                dir
            },
            theme_unsaved: false,
            thumb_loading: std::collections::HashSet::new(),
            thumb_failed: std::collections::HashMap::new(),
            thumb_order: std::collections::VecDeque::new(),
            last_sync: std::time::Instant::now(),
            posts_shown: 50,
            thumb_sender: thumb_tx,
            thumb_receiver: thumb_rx,
            pip: false,
            player_fullscreen: false,
            dearrow_sender: dearrow_tx,
            dearrow_receiver: dearrow_rx,
            dearrow_state: None,
            comments_sender: comments_tx,
            comments_receiver: comments_rx,
            channel_desc_sender: channel_desc_tx,
            channel_desc_receiver: channel_desc_rx,
            channel_desc: None,
            watch_latest_sender: watch_latest_tx,
            watch_latest_receiver: watch_latest_rx,
            watch_latest: None,
            posts_queue: std::collections::VecDeque::new(),
            posts_receiver: None,
            posts_requested: false,
            home_tab: Tab::Feed,
            posts_failed: 0,
            posts_found: 0,
            posts_error: String::new(),
            posts_status: String::new(),
            comments: Vec::new(),
            comments_loading: false,
            comments_for: None,
            new_playlist_name: String::new(),
            new_profile_name: String::new(),
            renaming_playlist: None,
            rename_text: String::new(),
            delete_confirm: None,
            invidious_instance_edit,
            subscriptions_import_path_edit: String::new(),
            file_chooser: None,
            playlist_picker: None,
            toast: None,
            music_feed: CategoryFeed::default(),
            gaming_feed: CategoryFeed::default(),
            movies_feed: CategoryFeed::default(),
            trending_feed: CategoryFeed::default(),
            history_confirm_clear: false,
            quality_open: false,
            cc_open: false,
            auto_captions: false,
            screenshot_open: false,
            screenshot_receiver: None,
            egui_ctx: cc.egui_ctx.clone(),
            header_logo: HeaderImage::new(
                "header-logo",
                include_bytes!("../../assets/header-logo.png"),
            ),
            header_wordmark: HeaderImage::new(
                "header-wordmark",
                include_bytes!("../../assets/header-wordmark.png"),
            ),
        }
    }

    fn refresh_library_files(&mut self) {
        let directory = PathBuf::from(self.settings.download_directory.trim());
        self.library_files = match std::fs::read_dir(&directory) {
            Ok(entries) => {
                let mut files: Vec<PathBuf> = entries
                    .filter_map(Result::ok)
                    .map(|entry| entry.path())
                    .filter(|path| {
                        path.is_file()
                            && path.extension().is_some_and(|extension| {
                                matches!(
                                    extension.to_string_lossy().to_ascii_lowercase().as_str(),
                                    "mkv" | "mp4" | "webm" | "m4a" | "mp3" | "opus" | "wav"
                                )
                            })
                    })
                    .collect();
                files.sort();
                files
            }
            Err(_) => Vec::new(),
        };
    }

    /// Record a play in local history (newest first, capped). Best-effort:
    /// a failed write keeps the in-memory entry and the next record retries
    /// persistence; it must never block playback.
    fn record_history(&mut self, video: &Video) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        self.library.history.retain(|h| h.video_id != video.id);
        self.library.history.insert(
            0,
            HistoryEntry {
                video_id: video.id.clone(),
                title: video.title.clone(),
                author: video.uploader.clone(),
                author_id: video.channel_id.clone().unwrap_or_default(),
                time_watched: now,
                duration: video.duration,
                view_count: video.view_count,
                watch_progress: None,
            },
        );
        self.library.history.truncate(500);
        self.save_library_best_effort();
    }

    fn start_search(&mut self) {
        let query = self.query.trim().to_owned();
        if query.is_empty() {
            self.error_message = Some("Enter a search term first".to_owned());
            return;
        }
        // Bring the user to the results (spinner, then rows) wherever
        // they submitted from — otherwise a search started from Watch/
        // Settings/etc. runs invisibly, and clicking Home afterwards
        // resets `searched`, making the results unreachable: Enter
        // appeared to do nothing.
        self.current_tab = Tab::Search;

        self.search_generation = self.search_generation.wrapping_add(1);
        let generation = self.search_generation;
        let address = normalize_address_input(&query);
        let is_url = address.is_some();
        self.search_text = query.clone();
        self.search_was_url = is_url;
        let (sender, receiver) = mpsc::channel();
        let ytdlp = self.ytdlp.clone();
        let invidious = self
            .settings
            .invidious_enabled
            .then(|| self.settings.invidious_instance.clone());
        // Kill any superseded search's yt-dlp child instead of letting it
        // burn a full extraction in the background.
        if let Some(previous) = &self.search_cancel {
            previous.store(true, Ordering::Relaxed);
        }
        let search_cancel = Arc::new(AtomicBool::new(false));
        self.search_cancel = Some(search_cancel.clone());
        // Backpressure: if the interactive queue is saturated the search
        // is refused rather than growing threads; generation/cancel tokens
        // make superseded work a no-op when it eventually runs.
        if !self.workers.spawn(move || {
            if search_cancel.load(Ordering::Relaxed) {
                let _ = sender.send((generation, Err("Search cancelled".to_owned())));
                return;
            }
            // Addresses (bare or scheme-ful) resolve through video_info
            // instead of being treated as search text.
            let search = || match &invidious {
                Some(instance) => crate::invidious::search(instance, &query, 20),
                None => ytdlp.search_with_cancel(&query, 20, &search_cancel),
            };
            let result = if let Some(url) = &address {
                match ytdlp.video_info_with_cancel(url, &search_cancel) {
                    Ok(video) => Ok(vec![video]),
                    // A bare word that only looked like a video ID.
                    Err(_) if !query.contains('/') && !search_cancel.load(Ordering::Relaxed) => {
                        search()
                    }
                    Err(error) => Err(error),
                }
            } else {
                search()
            }
            .map_err(|error| error.to_string());
            let _ = sender.send((generation, result));
        }) {
            self.error_message =
                Some("Too many background tasks queued; please wait a moment and retry".to_owned());
            return;
        }
        self.search_receiver = Some(receiver);
        self.busy = true;
        self.error_message = None;
        self.status_message = if is_url {
            "Resolving video URL…".to_owned()
        } else {
            // `self.query` may have been edited while the search runs; the
            // query the worker is using was moved into the closure.
            format!("Searching for “{}”…", self.query.trim())
        };
    }

    /// Import legacy Electron/NeDB data (read-only) on a worker thread.
    fn start_import(&mut self, directory: PathBuf) {
        if self.import_receiver.is_some() {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        self.status_message = format!(
            "Importing legacy data from {} (read-only)…",
            directory.display()
        );
        self.workers.spawn(move || {
            let result = importer::import_from(&directory).map_err(|e| format!("{e:#}"));
            let _ = sender.send(result);
        });
        self.import_receiver = Some(receiver);
        self.error_message = None;
    }

    /// Queue a snapshot for the writer thread. Failures show in the error bar.
    fn save_library_best_effort(&mut self) {
        self.library_writer
            .get_or_insert_with(storage::library_writer)
            .write(self.library.clone());
    }

    /// Block until queued library changes are on disk.
    fn flush_library(&mut self) {
        if let Some(writer) = self.library_writer.take() {
            writer.finish();
        }
    }

    /// Switch the active profile and persist the choice.
    pub(super) fn activate_profile(&mut self, id: String) {
        self.settings.active_profile = id;
        match storage::save_settings(&self.settings) {
            Err(error) => self.error_message = Some(error.to_string()),
            Ok(()) => self.notify("Active profile changed".to_owned()),
        }
    }

    /// Create a profile from `new_profile_name`, switch to it, and
    /// clear the input. Shared by the header menu and Library.
    pub(super) fn add_profile_from_input(&mut self) {
        let name = self.new_profile_name.trim().to_owned();
        match self.library.add_profile(&name) {
            Some(profile) => {
                self.new_profile_name.clear();
                self.save_library_best_effort();
                self.activate_profile(profile.id);
            }
            None => {
                self.error_message = Some(
                    "Could not add profile: name is empty, too long, or already exists.".to_owned(),
                );
            }
        }
    }

    /// Remove a profile; when the active one goes away, fall back to
    /// "All Channels" (or the first remaining profile).
    pub(super) fn remove_profile_by_id(&mut self, id: &str) {
        if !self.library.remove_profile(id) {
            self.error_message = Some("That profile cannot be removed.".to_owned());
            return;
        }
        self.save_library_best_effort();
        if self.settings.active_profile == id {
            let fallback = self
                .library
                .profiles
                .iter()
                .find(|p| p.id == "allChannels")
                .or_else(|| self.library.profiles.first())
                .map(|p| p.id.clone())
                .unwrap_or_else(|| "allChannels".to_owned());
            self.activate_profile(fallback);
        } else {
            self.notify("Profile removed".to_owned());
        }
    }

    /// Channel IDs visible under the active profile (all subscriptions
    /// when the profile has none recorded, e.g. pre-import state).
    fn active_channel_ids(&self) -> Vec<String> {
        match self.library.active_profile(&self.settings.active_profile) {
            Some(profile) if !profile.channel_ids.is_empty() => profile
                .channel_ids
                .iter()
                .filter(|id| self.library.subscriptions.iter().any(|c| &c.id == *id))
                .cloned()
                .collect(),
            _ => self
                .library
                .subscriptions
                .iter()
                .map(|c| c.id.clone())
                .collect(),
        }
    }

    /// Channels visible under the active profile (export source).
    fn active_channels(&self) -> Vec<crate::model::Channel> {
        let ids = self.active_channel_ids();
        ids.iter()
            .filter_map(|id| {
                self.library
                    .subscriptions
                    .iter()
                    .find(|c| &c.id == id)
                    .cloned()
            })
            .collect()
    }

    fn export_dir(&self) -> PathBuf {
        let configured = self.settings.download_directory.trim();
        let configured_path = PathBuf::from(configured);
        if !configured.is_empty() && configured_path.is_absolute() {
            configured_path
        } else {
            dirs::download_dir().unwrap_or_else(|| PathBuf::from("."))
        }
    }

    /// Write the active profile's subscriptions to `path` in the
    /// requested format (see `importer`).
    fn export_subscriptions_to(&mut self, kind: importer::SubscriptionExport, path: PathBuf) {
        let channels = self.active_channels();
        if channels.is_empty() {
            self.error_message = Some("No subscriptions to export".to_owned());
            return;
        }
        let contents = match kind {
            importer::SubscriptionExport::Opml => importer::export_opml(&channels),
            importer::SubscriptionExport::YoutubeJson => importer::export_youtube_json(&channels),
            importer::SubscriptionExport::Csv => importer::export_csv(&channels),
            importer::SubscriptionExport::NewPipeJson => importer::export_newpipe_json(&channels),
            importer::SubscriptionExport::VeytuneDb => {
                importer::export_profiles_db(&self.library.profiles, &self.library.subscriptions)
            }
        };
        let path_name = path.to_string_lossy().into_owned();
        let expected = importer::parse_subscription_file(&contents, &path_name).map(|c| c.len());
        match write_verified(&path, &contents).and_then(|written| {
            let read = importer::parse_subscription_file(&written, &path_name).map(|c| c.len());
            (read == expected)
                .then_some(())
                .ok_or_else(|| "the file does not read back correctly".to_owned())
        }) {
            Ok(()) => {
                let msg = format!(
                    "Exported {} subscriptions to {}",
                    channels.len(),
                    path.display()
                );
                self.notify(msg);
                self.error_message = None;
            }
            Err(error) => {
                self.error_message = Some(format!("Could not export subscriptions: {error}"))
            }
        }
    }

    /// Write everything to one file.
    fn export_backup_to(&mut self, path: PathBuf) {
        let result = crate::backup::export(&self.library, &self.settings)
            .and_then(|text| write_verified(&path, &text))
            .and_then(|written| crate::backup::parse(&written));
        match result {
            Ok(backup) => {
                self.notify(format!(
                    "Backed up {} subscriptions, {} history entries and {} playlists to {}",
                    backup.library.subscriptions.len(),
                    backup.library.history.len(),
                    backup.library.playlists.len(),
                    path.display()
                ));
                self.error_message = None;
            }
            Err(error) => self.error_message = Some(format!("Could not back up: {error}")),
        }
    }

    fn restore_backup_from(&mut self, path: PathBuf, ctx: &egui::Context) {
        let read = std::fs::metadata(&path)
            .and_then(|meta| {
                if meta.is_file() && meta.len() <= crate::backup::MAX_BYTES {
                    std::fs::read_to_string(&path)
                } else {
                    Err(std::io::Error::other("not a file of at most 64 MB"))
                }
            })
            .map_err(|error| error.to_string())
            .and_then(|text| crate::backup::parse(&text));
        let backup = match read {
            Ok(backup) => backup,
            Err(error) => {
                self.error_message = Some(format!("Could not restore {}: {error}", path.display()));
                return;
            }
        };
        crate::backup::restore_library(&mut self.library, backup.library);
        self.save_library_best_effort();
        self.error_message = None;
        if let Some(settings) = backup.settings {
            crate::backup::restore_settings(&mut self.settings, settings);
            theme::apply(ctx, &self.settings.theme, &self.settings.custom_colors);
            if let Err(error) = storage::save_settings(&self.settings) {
                self.error_message = Some(error.to_string());
            }
        }
        let skipped = match backup.skipped {
            0 => String::new(),
            count => format!("; {count} invalid records skipped"),
        };
        self.notify(format!("Restored from {}{skipped}", path.display()));
    }

    /// Import subscriptions from a file (OPML/XML, YouTube/NewPipe
    /// JSON, CSV, or legacy Veytune .db) at the Settings path field.
    fn import_subscriptions_file(&mut self) {
        let path_str = self.subscriptions_import_path_edit.trim().to_owned();
        if path_str.is_empty() {
            self.error_message = Some("Enter a subscription file path first".to_owned());
            return;
        }
        let path = PathBuf::from(&path_str);
        // Subscription lists are tiny; refuse anything that is not.
        const MAX_BYTES: u64 = 5 * 1024 * 1024;
        let read = std::fs::metadata(&path).and_then(|meta| {
            if meta.is_file() && meta.len() <= MAX_BYTES {
                std::fs::read_to_string(&path)
            } else {
                Err(std::io::Error::other("not a file of at most 5 MB"))
            }
        });
        let contents = match read {
            Ok(contents) => contents,
            Err(error) => {
                self.error_message = Some(format!("Could not read {}: {error}", path.display()));
                return;
            }
        };
        match importer::parse_subscription_file(&contents, &path_str) {
            Ok(channels) => {
                let total = channels.len();
                let mut added = 0;
                for channel in channels {
                    if self.library.subscribe(channel.clone()) {
                        added += 1;
                    }
                    self.library
                        .add_to_profiles(&channel.id, &self.settings.active_profile);
                }
                self.save_library_best_effort();
                let msg = format!(
                    "Imported {total} subscriptions ({added} new) from {}",
                    path.display()
                );
                self.notify(msg);
                self.error_message = None;
            }
            Err(error) => self.error_message = Some(error),
        }
    }

    fn subscribe(&mut self, channel_id: String, name: String) {
        let channel = crate::model::Channel {
            id: channel_id.clone(),
            name,
            thumbnail: None,
            description: String::new(),
        };
        if self.library.subscribe(channel) {
            self.library
                .add_to_profiles(&channel_id, &self.settings.active_profile);
            self.save_library_best_effort();
            self.notify("Subscribed".to_owned());
        }
    }

    /// Visible confirmation: status text (also logged) + transient
    /// bottom-center toast. `status_message` alone renders nowhere.
    pub(super) fn notify(&mut self, msg: String) {
        eprintln!("veytune: {msg}");
        self.status_message = msg.clone();
        self.toast = Some((msg, std::time::Instant::now()));
    }

    fn playlist_video(video: &Video) -> crate::model::PlaylistVideo {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        crate::model::PlaylistVideo {
            video_id: video.id.clone(),
            title: video.title.clone(),
            author: video.uploader.clone(),
            author_id: video.channel_id.clone().unwrap_or_default(),
            duration: video.duration,
            time_added: now_ms,
        }
    }

    fn in_watch_later(&self, video_id: &str) -> bool {
        self.library
            .playlists
            .iter()
            .find(|p| p.id == "watchLater")
            .is_some_and(|p| p.videos.iter().any(|v| v.video_id == video_id))
    }

    fn toggle_watch_later(&mut self, video: &Video) {
        self.library
            .ensure_builtin_playlist("watchLater", "Watch Later");
        if self.library.remove_from_playlist("watchLater", &video.id) {
            self.save_library_best_effort();
            self.notify("Removed from Watch Later".to_owned());
        } else if self
            .library
            .add_to_playlist("watchLater", Self::playlist_video(video))
        {
            self.save_library_best_effort();
            self.notify("Added to Watch Later".to_owned());
        }
    }

    fn open_playlist_picker(&mut self, video: Video) {
        self.playlist_picker = Some(PlaylistPicker {
            video,
            new_name: String::new(),
            message: None,
            dirty: false,
            close: false,
        });
    }

    /// "+ List" pop-up for non-Watch tabs: toggle this video in any
    /// playlist, or create a new playlist and add it there. On the
    /// Watch tab the picker is drawn inline below the player instead
    /// (see `draw_watch`) so it can never overlap the mpv child window.
    fn draw_playlist_picker(&mut self, ctx: &egui::Context) {
        let Some(mut picker) = self.playlist_picker.take() else {
            return;
        };
        egui::Window::new("Add to playlist")
            .collapsible(false)
            .resizable(false)
            .fixed_size([440.0, 330.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.set_min_width(ui.available_width());
                draw_playlist_picker_body(ui, &mut picker, &mut self.library, 170.0);
            });
        if picker.dirty {
            self.save_library_best_effort();
            picker.dirty = false;
        }
        if !picker.close {
            self.playlist_picker = Some(picker);
        }
    }

    /// Refresh subscription feeds: one sequential yt-dlp invocation per
    /// subscribed channel on a worker thread, results merged into the
    /// persistent feed cache as they arrive. Cancellable between channels.
    fn start_posts_refresh(&mut self) {
        self.posts_requested = true;
        if self.posts_receiver.is_some() {
            return;
        }
        self.posts_queue = self.active_channel_ids().into_iter().collect();
        self.posts_failed = 0;
        self.posts_found = 0;
        self.posts_error.clear();
        self.next_posts_job();
    }

    fn next_posts_job(&mut self) {
        let Some(channel_id) = self.posts_queue.pop_front() else {
            self.posts_status = match self.posts_failed {
                // Every request succeeding yet nothing parsing is suspicious.
                0 if self.posts_found == 0 && self.active_channel_ids().len() >= 5 => {
                    "No posts found in any channel. YouTube may have changed its page format."
                        .to_owned()
                }
                0 => format!("Updated: {} posts read", self.posts_found),
                n => format!(
                    "{} posts read, {n} channels failed: {}",
                    self.posts_found,
                    self.posts_error.lines().next().unwrap_or_default()
                ),
            };
            return;
        };
        self.posts_status = format!("Fetching posts… {} left", self.posts_queue.len() + 1);
        let (reply, receiver) = mpsc::channel();
        self.posts_receiver = Some(receiver);
        self.workers.spawn_background(move || {
            let result = crate::posts::fetch(&channel_id);
            let _ = reply.send((channel_id, result));
        });
    }

    fn start_feed_refresh(&mut self) {
        if self.feed_receiver.is_some() {
            return;
        }
        let channel_ids = self.active_channel_ids();
        if channel_ids.is_empty() {
            self.error_message =
                Some("Subscribe to channels first (or import legacy data)".to_owned());
            return;
        }
        self.feed_generation = self.feed_generation.wrapping_add(1);
        let generation = self.feed_generation;
        self.feed_total = channel_ids.len();
        self.feed_done = 0;
        self.feed_added = 0;
        self.feed_failed = 0;
        self.feed_failed_names.clear();
        self.feed_status = format!("Refreshing {} channels…", channel_ids.len());
        let cancel = Arc::new(AtomicBool::new(false));
        self.feed_cancel = Some(cancel.clone());
        let (sender, receiver) = mpsc::channel();
        let ytdlp = self.ytdlp.clone();
        let invidious = self
            .settings
            .invidious_enabled
            .then(|| self.settings.invidious_instance.clone());
        self.workers.spawn_background(move || {
            crate::feed::refresh(
                &channel_ids,
                generation,
                &cancel,
                &ytdlp,
                invidious.as_deref(),
                &sender,
            );
        });
        self.feed_receiver = Some(receiver);
        self.error_message = None;
    }

    /// Queue thumbnail fetches for videos not yet loaded/loading/failed.
    /// Bytes arrive on `thumb_receiver` and are decoded in
    /// `receive_thumbnails`. Fetching uses `curl` (system tool, argv-only)
    /// against allowlisted image hosts — no HTTP stack of our own.
    fn request_thumbnails(&mut self, ctx: &egui::Context, items: &[(String, String)]) {
        const MAX_INFLIGHT: usize = 24;
        let mut wanted = Vec::new();
        for (video_id, url) in items {
            if self.thumb_loading.len() >= MAX_INFLIGHT {
                break;
            }
            if url.is_empty()
                || self.thumbnails.contains_key(video_id)
                || self.thumb_loading.contains(video_id)
                || self
                    .thumb_failed
                    .get(video_id)
                    .is_some_and(|at| at.elapsed() < THUMB_RETRY)
            {
                continue;
            }
            if !valid_thumbnail_url(url) {
                self.thumb_failed
                    .insert(video_id.clone(), std::time::Instant::now());
                continue;
            }
            self.thumb_loading.insert(video_id.clone());
            wanted.push((video_id.clone(), url.clone()));
        }
        for batch in wanted.chunks(crate::thumbs::BATCH) {
            let batch = batch.to_vec();
            let dir = self.thumb_dir.clone();
            let sender = self.thumb_sender.clone();
            // Wake egui when a picture lands: without this the app sleeps
            // between events and completed downloads are never drained.
            let repaint_ctx = ctx.clone();
            // Decoding happens on this worker too: a grid of 20 JPEG
            // decodes on the UI thread causes visible jank.
            self.workers.spawn_background(move || {
                crate::thumbs::load(&batch, &dir, "=https", decode_thumbnail, |id, result| {
                    let _ = sender.send((id, result));
                    repaint_ctx.request_repaint();
                });
            });
        }
    }

    fn receive_thumbnails(&mut self, ctx: &egui::Context) {
        let mut arrived = false;
        while let Ok((video_id, result)) = self.thumb_receiver.try_recv() {
            self.thumb_loading.remove(&video_id);
            arrived = true;
            match result {
                Ok(image) => {
                    let size =
                        egui::Vec2::new(image.resolution()[0] as f32, image.resolution()[1] as f32);
                    let texture = ctx.load_texture(
                        format!("thumb-{video_id}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    );
                    self.thumb_failed.remove(&video_id);
                    if self
                        .thumbnails
                        .insert(video_id.clone(), (texture, size))
                        .is_none()
                    {
                        self.thumb_order.push_back(video_id);
                    }
                    // Evicted pictures reload from the disk cache when seen.
                    while self.thumb_order.len() > MAX_THUMBNAILS {
                        if let Some(oldest) = self.thumb_order.pop_front() {
                            self.thumbnails.remove(&oldest);
                        }
                    }
                }
                Err(error) => {
                    eprintln!("veytune: thumbnail fetch failed for {video_id}: {error}");
                    self.thumb_failed
                        .insert(video_id, std::time::Instant::now());
                }
            }
        }
        if arrived {
            ctx.request_repaint();
        }
    }

    /// Open another app window as a separate process (each window is
    /// a full instance with its own player/embed; egui immediate
    /// viewports crash winit's X11 close path, observed in testing).
    /// Settings/library files are shared; saves are locked and merged
    /// (see `persist`).
    pub(crate) fn spawn_new_window(&mut self, args: &[String]) {
        // The new window reads the library from disk.
        self.flush_library();
        let exe = match std::env::current_exe() {
            Ok(exe) => exe,
            Err(error) => {
                self.error_message = Some(format!("Could not locate own executable: {error}"));
                return;
            }
        };
        match std::process::Command::new(exe).args(args).spawn() {
            Ok(mut child) => {
                // Reap the child so closed windows don't linger as zombies.
                self.workers.spawn_reaper(move || {
                    let _ = child.wait();
                });
                self.status_message = "Opened new window".to_owned();
            }
            Err(error) => self.error_message = Some(format!("Could not open new window: {error}")),
        }
    }

    /// Apply CLI startup page (`--tab <name>`, `--video <id>`) used by
    /// spawned windows and manual launches alike.
    pub(crate) fn apply_initial_page(&mut self, tab: Option<Tab>, video: Option<Video>) {
        if let Some(tab) = tab {
            self.current_tab = tab;
            self.prev_tab = tab;
        }
        if let Some(video) = video {
            if crate::ytdlp::is_valid_video_id(&video.id) {
                self.open_watch(video, Vec::new());
            }
        }
    }

    fn open_watch(&mut self, video: Video, queue: Vec<Video>) {
        self.recovery.reset();
        if self.current_tab != Tab::Watch {
            self.watch_origin_tab = self.current_tab;
        }
        self.watch = Some(video.clone());
        self.watch_queue = queue;
        self.current_tab = Tab::Watch;
        self.dearrow_state = None;
        self.comments.clear();
        self.comments_for = None;
        self.comments_loading = false;
        self.cancel_comments();
        if self.settings.dearrow {
            let sender = self.dearrow_sender.clone();
            let video_id = video.id.clone();
            self.workers.spawn(move || {
                let branding = crate::dearrow::fetch(&video_id).ok();
                let _ = sender.send((video_id, branding));
            });
        }
        if let Some(channel_id) = &video.channel_id {
            self.request_watch_latest(channel_id);
        }
        self.play_video(&video);
    }

    /// Fetch (once per channel per session) the channel's newest
    /// posting, for the Watch page latest card. The cached subscription
    /// feed (already newest-first) is used when it has the channel.
    pub(super) fn request_watch_latest(&mut self, channel_id: &str) {
        if channel_id.trim().is_empty() {
            return;
        }
        if self
            .watch_latest
            .as_ref()
            .is_some_and(|(id, _)| id == channel_id)
        {
            return;
        }
        if let Some(cached) = self.library.feed_cache.get(channel_id).and_then(|videos| {
            videos
                .iter()
                .filter(|v| !v.is_short)
                .max_by_key(|v| v.published.unwrap_or(0))
                .cloned()
        }) {
            let mut video = Video::from(&cached);
            video.channel_id = Some(channel_id.to_owned());
            self.watch_latest = Some((channel_id.to_owned(), video));
            return;
        }
        let sender = self.watch_latest_sender.clone();
        let ytdlp = self.ytdlp.clone();
        let channel_id = channel_id.to_owned();
        let owner = channel_id.clone();
        self.workers.spawn(move || {
            let latest = ytdlp
                .channel_videos(&owner, 1, None)
                .ok()
                .and_then(|mut videos| {
                    if videos.is_empty() {
                        None
                    } else {
                        Some(videos.remove(0))
                    }
                });
            let _ = sender.send((channel_id, latest));
        });
    }

    /// Fetch (once per channel per session) and show the channel's
    /// "About" description for the channel page. A subscribed
    /// channel's stored description is used directly and refreshed
    /// results are persisted back to the subscription.
    pub(super) fn request_channel_description(&mut self, channel_id: &str) {
        if channel_id.trim().is_empty() {
            return;
        }
        if self
            .channel_desc
            .as_ref()
            .is_some_and(|(id, _, _)| id == channel_id)
        {
            return;
        }
        if let Some(stored) = self
            .library
            .subscriptions
            .iter()
            .find(|c| c.id == channel_id)
            .map(|c| c.description.clone())
            .filter(|text| !text.trim().is_empty())
        {
            self.channel_desc = Some((channel_id.to_owned(), stored, None));
            return;
        }
        let sender = self.channel_desc_sender.clone();
        let ytdlp = self.ytdlp.clone();
        let channel_id = channel_id.to_owned();
        self.workers.spawn(move || {
            let (description, followers) = ytdlp
                .channel_about(&channel_id, None)
                .unwrap_or((None, None));
            let _ = sender.send((channel_id, description, followers));
        });
    }

    /// Stop loading comments nobody is waiting for.
    fn cancel_comments(&mut self) {
        self.comments_cancel.store(true, Ordering::Relaxed);
        self.comments_cancel = Arc::default();
    }

    /// A video finished: go on to the next one of the list, staying on
    /// whichever page is open. False when there is nothing to play.
    fn play_next(&mut self) -> bool {
        let Some(current) = self.player.as_ref().map(|s| s.video_id.clone()) else {
            return false;
        };
        let Some(next) = next_in_queue(&self.watch_queue, &current).cloned() else {
            return false;
        };
        if self.current_tab == Tab::Watch {
            let queue = self.watch_queue.clone();
            self.open_watch(next, queue);
        } else {
            self.watch = Some(next.clone());
            self.dearrow_state = None;
            self.comments.clear();
            self.comments_for = None;
            self.comments_loading = false;
            self.cancel_comments();
            self.play_video(&next);
        }
        true
    }

    /// Remember a channel's picture; true when a subscription changed.
    fn set_avatar(&mut self, channel_id: &str, avatar: Option<String>) -> bool {
        let Some(url) = avatar else {
            return false;
        };
        self.channel_avatars
            .insert(channel_id.to_owned(), url.clone());
        match self
            .library
            .subscriptions
            .iter_mut()
            .find(|c| c.id == channel_id)
        {
            Some(channel) if channel.thumbnail.as_deref() != Some(url.as_str()) => {
                channel.thumbnail = Some(url);
                true
            }
            _ => false,
        }
    }

    /// Newest cached uploads of the active profile; `tab` narrows them to
    /// plain videos, Shorts or streams, and any other page gets all.
    fn feed_snapshot(&self, tab: Tab, limit: usize) -> Vec<Video> {
        let channel_ids = self.active_channel_ids();
        let mut refs: Vec<&crate::model::FeedVideo> = Vec::new();
        for id in &channel_ids {
            if let Some(videos) = self.library.feed_cache.get(id) {
                refs.extend(videos.iter().filter(|v| match tab {
                    Tab::Feed => !v.is_short && !v.is_stream,
                    Tab::Shorts => v.is_short,
                    Tab::Live => v.is_stream,
                    _ => true,
                }));
            }
        }
        refs.sort_by_key(|v| std::cmp::Reverse(v.published.unwrap_or(0)));
        refs.truncate(limit);
        refs.iter().map(|v| Video::from(*v)).collect()
    }
}

/// The entry after `current`; the list does not wrap around.
fn next_in_queue<'a>(queue: &'a [Video], current: &str) -> Option<&'a Video> {
    let at = queue.iter().position(|v| v.id == current)?;
    queue.get(at + 1).filter(|v| v.id != current)
}

#[cfg(test)]
mod tests {
    #[test]
    fn autoplay_takes_the_next_entry_and_stops_at_the_end() {
        let queue: Vec<crate::model::Video> = ["a", "b"]
            .iter()
            .map(|id| crate::model::Video {
                id: (*id).to_owned(),
                ..Default::default()
            })
            .collect();
        let next = |id| super::next_in_queue(&queue, id).map(|v| v.id.as_str());
        assert_eq!(next("a"), Some("b"));
        assert_eq!(next("b"), None);
        assert_eq!(next("missing"), None);
    }

    use super::{
        age_label, civil_from_days, fmt_compact, normalize_address_input, valid_thumbnail_url,
    };

    #[test]
    fn mpv_chapter_list_parses() {
        let value = serde_json::json!([
            {"time": 0.0, "title": "Intro"},
            {"time": 61.5},
            {"title": "no start time"}
        ]);
        assert_eq!(
            super::chapters_from(&value),
            [(0.0, "Intro".to_owned()), (61.5, "Chapter 2".to_owned())]
        );
        assert!(super::chapters_from(&serde_json::Value::Null).is_empty());
    }

    #[test]
    fn civil_dates() {
        assert_eq!(civil_from_days(0), "1970-01-01");
        assert_eq!(civil_from_days(20_000), "2024-10-04");
        assert_eq!(civil_from_days(19_782), "2024-02-29");
    }

    #[test]
    fn video_date_labels_cover_streams_and_future_dates() {
        use super::{date_label, video_date_label};
        assert_eq!(date_label(0), "1 Jan 1970");
        assert_eq!(date_label(1_700_000_000), "14 Nov 2023");
        let video = |timestamp, is_stream, live_status: &str| crate::model::Video {
            timestamp,
            is_stream,
            live_status: live_status.to_owned(),
            ..Default::default()
        };
        // Past stream: absolute streamed date.
        assert_eq!(
            video_date_label(&video(Some(1_700_000_000), true, "was_live")),
            "Streamed 14 Nov 2023"
        );
        // Currently live: LIVE regardless of the (start) timestamp.
        assert_eq!(
            video_date_label(&video(Some(1_700_000_000), true, "is_live")),
            "LIVE"
        );
        // Upcoming: absolute date, never a clamped "1 minute ago".
        assert_eq!(
            video_date_label(&video(Some(4_102_444_800), true, "is_upcoming")),
            "Upcoming · 1 Jan 2100"
        );
        // Plain upload keeps the relative age; undated stays empty.
        assert!(video_date_label(&video(Some(1_700_000_000), false, "")).ends_with("ago"));
        assert_eq!(video_date_label(&video(None, true, "was_live")), "");
    }

    #[test]
    fn address_inputs_normalize() {
        let n = normalize_address_input;
        let watch = Some("https://www.youtube.com/watch?v=dQw4w9WgXcQ".to_owned());
        assert_eq!(n("dQw4w9WgXcQ"), watch);
        assert_eq!(n("youtu.be/dQw4w9WgXcQ"), watch);
        assert_eq!(n("  youtu.be/dQw4w9WgXcQ?si=xyz  "), watch);
        assert_eq!(n("www.youtube.com/watch?v=dQw4w9WgXcQ&t=10s"), watch);
        assert_eq!(n("https://youtube.com/shorts/dQw4w9WgXcQ"), watch);
        assert_eq!(n("m.youtube.com/watch?v=dQw4w9WgXcQ"), watch);
        assert_eq!(
            n("https://example.com/page").as_deref(),
            Some("https://example.com/page")
        );
        assert_eq!(n("rust programming"), None);
        assert_eq!(n("hello"), None);
        assert_eq!(n(""), None);
        for word in ["Programming", "PlayStation", "lofi-hiphop", "windows-xp2"] {
            assert_eq!(n(word), None, "{word}");
        }
    }

    #[test]
    fn compact_counts_like_youtube() {
        assert_eq!(fmt_compact(999), "999");
        assert_eq!(fmt_compact(1_234), "1.2K");
        assert_eq!(fmt_compact(12_345), "12K");
        assert_eq!(fmt_compact(3_400_000), "3.4M");
        assert_eq!(fmt_compact(1_100_000_000), "1.1B");
    }

    #[test]
    fn relative_age_buckets() {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        assert_eq!(age_label(now - 30), "1 minute ago");
        assert_eq!(age_label(now - 5 * 3600), "5 hours ago");
        assert_eq!(age_label(now - 3 * 86_400), "3 days ago");
        assert_eq!(age_label(now - 90 * 86_400), "3 months ago");
        assert_eq!(age_label(now + 3600), "1 minute ago"); // future clamps
    }

    #[test]
    fn thumbnail_decode_roundtrip() {
        use super::decode_thumbnail;
        let mut png = Vec::new();
        let img = image::RgbaImage::new(2, 2);
        image::DynamicImage::ImageRgba8(img)
            .write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)
            .unwrap();
        let decoded = decode_thumbnail(&png).expect("png should decode");
        assert_eq!(decoded.resolution(), [2, 2]);
        assert!(decode_thumbnail(b"not an image").is_none());
    }

    #[test]
    fn cover_uv_crops_4_3_into_16_9() {
        use super::cover_uv;
        use eframe::egui;
        // 480x360 (4:3) into 16:9: keep full width, crop height to 9/16 of aspect.
        let uv = cover_uv(
            egui::Vec2::new(480.0, 360.0),
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::Vec2::new(160.0, 90.0)),
        );
        assert!((uv.width() - 1.0).abs() < 1e-4);
        assert!((uv.height() - 0.75).abs() < 1e-4);
        assert!((uv.top() - 0.125).abs() < 1e-4);
        // Already 16:9: no crop.
        let uv2 = cover_uv(
            egui::Vec2::new(1280.0, 720.0),
            egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::Vec2::new(160.0, 90.0)),
        );
        assert!((uv2.width() - 1.0).abs() < 1e-4 && (uv2.height() - 1.0).abs() < 1e-4);
    }

    #[test]
    fn thumbnail_hosts_are_allowlisted() {
        assert!(valid_thumbnail_url(
            "https://i.ytimg.com/vi/dQw4w9WgXcQ/hqdefault.jpg"
        ));
        assert!(valid_thumbnail_url("https://yt3.ggpht.com/abc"));
        assert!(!valid_thumbnail_url("http://i.ytimg.com/vi/x.jpg"));
        assert!(!valid_thumbnail_url("https://evil.example.com/x.jpg"));
        assert!(!valid_thumbnail_url("https://i.ytimg.com:8443/x.jpg"));
        assert!(!valid_thumbnail_url("not a url"));
    }
}

#[cfg(test)]
mod decode_tests {
    use super::{decode_thumbnail, MAX_TEXTURE_SIDE};

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(width, height)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn oversized_pictures_are_shrunk_or_refused() {
        let wide = decode_thumbnail(&png(4000, 10)).unwrap();
        assert_eq!(wide.width(), MAX_TEXTURE_SIDE as usize);
        assert!(decode_thumbnail(&png(9000, 1)).is_none());
    }
}

/// Write an export, never over Veytune's own files, and read it back.
fn write_verified(path: &std::path::Path, contents: &str) -> Result<String, String> {
    if storage::is_own_file(path) {
        return Err("that is one of VeyTune's own data files".to_owned());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    crate::persist::write_atomic(path, contents.as_bytes()).map_err(|e| format!("{e:#}"))?;
    let written = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
    if written != contents {
        return Err("the file does not read back correctly".to_owned());
    }
    Ok(written)
}
