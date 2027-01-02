use crate::engine::{Extractions, Flight, Gate, Metrics, Outcome, Playback, Priority, Run, Stat};
use crate::lifecycle::{collect, drain, kill_group, supervised};
use crate::model::{Chapter, Comment, DownloadEvent, Video};
use crate::profile::{Monitor, Usage};
use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{RecvTimeoutError, Sender},
        Arc,
    },
    time::{Duration, Instant},
};
use url::Url;

/// How long a foreground yt-dlp invocation may run before we kill it.
/// Without a deadline a stalled network read (bot wall, dead connection)
/// leaves the UI in "Searching…" forever with a live child process.
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(60);
const VERSION_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug)]
pub struct YtDlp {
    executable: PathBuf,
    engine: Arc<Engine>,
}

/// State shared by every clone: one app, one set of limits.
struct Engine {
    gate: Gate,
    videos: Flight<Video>,
    comments: Flight<Vec<Comment>>,
    listings: Flight<Listing>,
    extractions: Extractions,
    metrics: Metrics,
    /// Download processes alive, extracting or transferring.
    downloading: AtomicUsize,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Engine")
    }
}

impl Default for Engine {
    fn default() -> Self {
        Self {
            gate: Gate::new(std::thread::available_parallelism().map_or(1, |n| n.get())),
            videos: Flight::default(),
            comments: Flight::default(),
            listings: Flight::default(),
            extractions: Extractions::default(),
            metrics: Metrics::default(),
            downloading: AtomicUsize::new(0),
        }
    }
}

/// A channel or list page: its videos and, for a channel, the picture.
/// (videos, channel avatar URL, channel description, subscriber count)
type Listing = (Vec<Video>, Option<String>, Option<String>, Option<u64>);

/// One playlist as listed on a channel's Podcasts/Playlists tab.
#[derive(Clone, Debug)]
pub struct ChannelPlaylist {
    pub id: String,
    pub title: String,
    pub thumbnail: Option<String>,
}

pub(crate) fn is_valid_playlist_id(value: &str) -> bool {
    value.starts_with("PL")
        && value.len() >= 10
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// Playlist entries of a Podcasts/Playlists tab dump (IDs are `PL…`,
/// which video listings would filter out).
fn playlists_from_entries(entries: Vec<Option<VideoDump>>) -> Vec<ChannelPlaylist> {
    let mut seen = std::collections::HashSet::new();
    entries
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = entry.id?.trim().to_owned();
            let title = entry.title?.trim().to_owned();
            if !is_valid_playlist_id(&id) || title.is_empty() || !seen.insert(id.clone()) {
                return None;
            }
            let thumbnail = entry.thumbnail.filter(|url| !url.is_empty()).or_else(|| {
                entry
                    .thumbnails
                    .iter()
                    .find(|image| !image.url.is_empty())
                    .map(|image| image.url.clone())
            });
            Some(ChannelPlaylist {
                id,
                title,
                thumbnail,
            })
        })
        .collect()
}

/// Part of the timeout message; also how timeouts are counted.
const TIMED_OUT: &str = "timed out after";

/// Metadata and comments need no media URLs, so YouTube's JavaScript (the
/// expensive part) is not run for them.
const NO_PLAYER_JS: &str = "player_skip=js";
const VIDEO_TTL: Duration = Duration::from_secs(10 * 60);
const COMMENTS_TTL: Duration = Duration::from_secs(5 * 60);
const TAB_TTL: Duration = Duration::from_secs(2 * 60);

#[derive(Debug, Deserialize)]
struct SearchDump {
    #[serde(default)]
    webpage_url: String,
    #[serde(default)]
    entries: Vec<Option<VideoDump>>,
    /// Page art of a channel listing: banners and the avatar.
    #[serde(default)]
    thumbnails: Vec<PageImage>,
    /// The channel's own description (channel listings only).
    #[serde(default)]
    description: Option<String>,
    /// Subscriber count (channel listings only).
    #[serde(default)]
    channel_follower_count: Option<u64>,
}

/// yt-dlp runs YouTube's JavaScript with QuickJS (`qjs`) and nothing else.
/// By default it would look for Deno only. The packaged builds ship a
/// pinned static `qjs` next to yt-dlp (`/usr/lib/veytune/qjs`); prefer it
/// so no system quickjs-ng is needed. Source builds fall back to `PATH`.
const PACKAGED_QJS: &str = "/usr/lib/veytune/qjs";

fn js_args() -> Vec<String> {
    let bundled = std::path::Path::new(PACKAGED_QJS);
    if bundled.is_file() {
        vec![
            "--no-js-runtimes".to_owned(),
            format!("--js-runtimes=quickjs:{PACKAGED_QJS}"),
        ]
    } else {
        vec![
            "--no-js-runtimes".to_owned(),
            "--js-runtimes".to_owned(),
            "quickjs".to_owned(),
        ]
    }
}

/// The single `--js-runtimes` value for yt-dlp/mpv: the bundled `qjs`
/// path when packaged, else plain `quickjs` (found on `PATH`).
pub fn js_runtime_option() -> String {
    if std::path::Path::new(PACKAGED_QJS).is_file() {
        format!("--js-runtimes=quickjs:{PACKAGED_QJS}")
    } else {
        "--js-runtimes=quickjs".to_owned()
    }
}

/// The `qjs` binary yt-dlp will use (bundled if present, else `qjs`).
pub fn quickjs_executable() -> PathBuf {
    let bundled = Path::new(PACKAGED_QJS);
    if bundled.is_file() {
        bundled.to_path_buf()
    } else {
        PathBuf::from("qjs")
    }
}

/// Fallback YouTube player clients, used only after the default clients
/// hit YouTube's bot wall ("Sign in to confirm you're not a bot"). The
/// default clients offer the full HD format ladder, while `mweb` caps
/// many videos at 360p, so `mweb,web` must never be the first choice —
/// only the one-shot retry. No cookies are read either way.
pub const FALLBACK_PLAYER_CLIENT_ARGS: [&str; 2] =
    ["--extractor-args", "youtube:player_client=mweb,web"];

/// Whether `text` (yt-dlp stderr, an error chain, or our own friendly
/// bot-wall wording) is YouTube's bot check — the one failure where
/// retrying with the fallback clients can succeed.
pub fn is_bot_wall(text: &str) -> bool {
    (text.contains("Sign in to confirm") && text.contains("not a bot"))
        || text.contains("bot check")
        || text.contains("not a bot")
}

/// The mpv `--ytdl-raw-options-append` value for the fallback clients,
/// or `None` for the default (HD-capable) clients.
pub fn fallback_client_option() -> &'static str {
    "extractor-args=youtube:player_client=mweb,web"
}

/// A warning if the `qjs` yt-dlp will find is one of the very slow ones.
pub fn check_quickjs() {
    let _ = QUICKJS.set(probe_quickjs());
}

/// What `check_quickjs` found wrong, once it has run.
pub fn quickjs_problem() -> Option<&'static str> {
    QUICKJS.get()?.as_deref()
}

static QUICKJS: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

fn probe_quickjs() -> Option<String> {
    match Command::new(quickjs_executable())
        .arg("--help")
        .stdin(Stdio::null())
        .output()
    {
        Ok(out) => crate::engine::quickjs_warning(&String::from_utf8_lossy(&out.stdout)),
        Err(_) => Some("QuickJS (qjs) was not found; YouTube playback needs it".to_owned()),
    }
}

/// Joins the one-JSON-document-per-line output of a multi-tab listing.
/// The flag says whether the Videos tab was among them.
fn merge_tabs(
    stdout: &[u8],
) -> (
    Vec<Video>,
    Option<String>,
    bool,
    Option<String>,
    Option<u64>,
) {
    let mut videos: Vec<Video> = Vec::new();
    let mut avatar = None;
    let mut description = None;
    let mut followers = None;
    let mut has_videos_tab = false;
    for line in stdout.split(|b| *b == b'\n') {
        let Ok(dump) = serde_json::from_slice::<SearchDump>(line) else {
            continue;
        };
        let url = dump.webpage_url.trim_end_matches('/');
        let is_short = url.ends_with("/shorts");
        let is_stream = url.ends_with("/streams");
        has_videos_tab |= url.ends_with("/videos");
        avatar = avatar.or_else(|| pick_avatar(&dump.thumbnails));
        if description.is_none() {
            description = dump
                .description
                .map(|text| text.trim().to_owned())
                .filter(|text| !text.is_empty());
        }
        followers = followers.or(dump.channel_follower_count);
        let limit = if is_short || is_stream { 5 } else { 15 };
        for mut entry in entries_to_videos(dump.entries).into_iter().take(limit) {
            entry.is_short = is_short;
            entry.is_stream = is_stream;
            match videos.iter_mut().find(|v| v.id == entry.id) {
                Some(listed) => {
                    listed.is_short |= is_short;
                    listed.is_stream |= is_stream;
                }
                None => videos.push(entry),
            }
        }
    }
    (videos, avatar, has_videos_tab, description, followers)
}

/// Videos of every document, first occurrence wins.
fn merge_lists(stdout: &[u8]) -> Vec<Video> {
    let mut seen = std::collections::HashSet::new();
    stdout
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<SearchDump>(line).ok())
        .flat_map(|dump| entries_to_videos(dump.entries))
        .filter(|video| seen.insert(video.id.clone()))
        .collect()
}

#[derive(Debug, Deserialize)]
struct PageImage {
    #[serde(default)]
    id: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
}

/// The channel picture among a listing's images, at a small size.
fn pick_avatar(images: &[PageImage]) -> Option<String> {
    let image = images
        .iter()
        .find(|i| i.id == "avatar_uncropped")
        .or_else(|| {
            images
                .iter()
                .find(|i| i.width.is_some() && i.width == i.height)
        })?;
    // Google image URLs take the size as a `=s…` suffix.
    let base = image.url.split('=').next().unwrap_or_default();
    (!base.is_empty()).then(|| format!("{base}=s176"))
}

#[derive(Debug, Deserialize)]
struct VideoDump {
    id: Option<String>,
    title: Option<String>,
    uploader: Option<String>,
    channel: Option<String>,
    #[serde(default)]
    channel_id: Option<String>,
    duration: Option<f64>,
    thumbnail: Option<String>,
    #[serde(default)]
    view_count: Option<u64>,
    #[serde(default)]
    timestamp: Option<i64>,
    #[serde(default)]
    live_status: Option<String>,
    /// Artwork list (playlist entries carry only this, no single thumb).
    #[serde(default)]
    thumbnails: Vec<PageImage>,
    #[serde(default)]
    chapters: Option<Vec<ChapterDump>>,
    /// Subtitle tracks by language code (full dumps only). Keys are what we
    /// keep; track details are yt-dlp's business.
    #[serde(default)]
    subtitles: Option<std::collections::BTreeMap<String, serde_json::Value>>,
}

#[derive(Debug, Deserialize)]
struct ChapterDump {
    title: Option<String>,
    start_time: Option<f64>,
    end_time: Option<f64>,
}

/// Knobs for a download invocation (grouped so the signature stays small).
#[derive(Clone, Copy, Debug, Default)]
pub struct DownloadOptions {
    pub max_height: u32,
    pub sponsorblock: bool,
    /// The video is a Short (vertical): export preset differs.
    pub shorts: bool,
    /// Export height cap for regular videos (0 = use `max_height`).
    pub regular_height: u32,
    /// Export height cap for Shorts (0 = use `max_height`).
    pub shorts_height: u32,
}

/// Recommended export format selection: H.264 (avc1, High profile)
/// video with AAC-LC (`mp4a.40.2`, falling back to any `mp4a`) audio,
/// landscape for regular videos and vertical for Shorts, capped at
/// the per-type height (or `max_height`). Frame rate and color space
/// are left untouched, so they match the source (BT.709 for SDR).
pub fn export_format_selector(options: &DownloadOptions) -> String {
    let cap = if options.shorts {
        if options.shorts_height > 0 {
            options.shorts_height
        } else {
            options.max_height
        }
    } else if options.regular_height > 0 {
        options.regular_height
    } else {
        options.max_height
    };
    let aspect = if options.shorts {
        "aspect_ratio<1"
    } else {
        "aspect_ratio>1"
    };
    if cap == 0 {
        format!(
            "bv*[{aspect}][vcodec^=avc1]+ba[acodec^=mp4a.40.2]\
             /bv*[{aspect}][vcodec^=avc1]+ba/bv*+ba[acodec^=mp4a.40.2]/b"
        )
    } else {
        format!(
            "bv*[height<={cap}][{aspect}][vcodec^=avc1]+ba[acodec^=mp4a.40.2]\
             /bv*[height<={cap}][{aspect}][vcodec^=avc1]+ba\
             /b[height<={cap}]/bv*[height<={cap}]+ba/b"
        )
    }
}

/// Effective playback format for a quality preference. Playback uses
/// the same preset as downloads (`export_format_selector`): `"auto"`
/// → the per-type export height (regular vs Shorts), `"audio"` →
/// audio-only, otherwise a numeric height cap (`"1080"`, `"720"`, …)
/// applied through the same preset selector. Unparseable values fall
/// back to the auto preset.
pub fn playback_format(
    quality: &str,
    settings_max_height: u32,
    shorts: bool,
    regular_height: u32,
    shorts_height: u32,
) -> String {
    let preset = |cap_regular: u32, cap_shorts: u32| {
        export_format_selector(&DownloadOptions {
            max_height: settings_max_height,
            shorts,
            regular_height: cap_regular,
            shorts_height: cap_shorts,
            ..Default::default()
        })
    };
    match quality.trim() {
        "audio" => "ba/b".to_owned(),
        "auto" | "" => preset(regular_height, shorts_height),
        other => match other.parse::<u32>() {
            Ok(height) if height > 0 => preset(height, height),
            _ => preset(regular_height, shorts_height),
        },
    }
}

/// SponsorBlock arguments for yt-dlp (`--sponsorblock-mark all` annotates
/// downloaded files with segment chapters). Empty when disabled.
pub fn sponsorblock_args(enabled: bool) -> Vec<String> {
    if enabled {
        vec!["--sponsorblock-mark".to_owned(), "all".to_owned()]
    } else {
        Vec::new()
    }
}

pub(crate) fn is_valid_channel_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn entries_to_videos(entries: Vec<Option<VideoDump>>) -> Vec<Video> {
    entries
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let id = entry.id?.trim().to_owned();
            let title = entry.title?.trim().to_owned();
            if !is_valid_video_id(&id) || title.is_empty() {
                return None;
            }
            // Always construct a canonical single-video URL from the
            // validated ID; never carry playlist or arbitrary extractor URLs.
            let url = format!("https://www.youtube.com/watch?v={id}");
            // Flat search/channel entries omit thumbnails; fall back to
            // the canonical i.ytimg.com pattern for the validated ID.
            let thumbnail = entry
                .thumbnail
                .or_else(|| Some(crate::model::canonical_thumbnail_url(&id)));
            Some(Video {
                id,
                title,
                url,
                uploader: entry.uploader.or(entry.channel).unwrap_or_default(),
                duration: entry.duration,
                thumbnail,
                channel_id: entry.channel_id,
                view_count: entry.view_count,
                timestamp: entry.timestamp,
                is_short: false,
                is_stream: false,
                live_status: entry.live_status.unwrap_or_default(),
                chapters: entry
                    .chapters
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|c| {
                        Some(Chapter {
                            title: c.title?,
                            start: c.start_time?,
                            end: c.end_time?,
                        })
                    })
                    .collect(),
                caption_languages: entry
                    .subtitles
                    .map(|subs| subs.into_keys().collect())
                    .unwrap_or_default(),
            })
        })
        .collect()
}

/// Background work gives way to playback and the rest of the desktop.
fn lower_priority(cmd: &mut Command, nice: i32) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt as _;
        // SAFETY: `setpriority` is async-signal-safe, as pre_exec requires.
        unsafe {
            cmd.pre_exec(move || {
                libc::setpriority(libc::PRIO_PROCESS, 0, nice);
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (cmd, nice);
}

/// Forward the file names recorded so far; true once one is known.
fn report_files(record: Option<&Path>, task_id: u64, events: &Sender<DownloadEvent>) -> bool {
    let Some(text) = record.and_then(|path| std::fs::read_to_string(path).ok()) else {
        return false;
    };
    // Only complete lines: yt-dlp may be in the middle of writing one.
    let value = |key: &str| {
        text.split_inclusive('\n')
            .filter_map(|line| {
                line.strip_suffix('\n')?
                    .strip_prefix(key)?
                    .strip_prefix('\t')
            })
            .next_back()
            .map(str::to_owned)
    };
    let (planned, saved) = (value("planned"), value("saved"));
    if planned.is_none() && saved.is_none() {
        return false;
    }
    let _ = events.send(DownloadEvent {
        task_id,
        message: match &saved {
            Some(_) => "Saved".to_owned(),
            None => "Downloading…".to_owned(),
        },
        planned,
        saved,
        ..Default::default()
    });
    true
}

/// Ask the kernel to signal the child when the spawning thread dies (Linux
/// `PR_SET_PDEATHSIG`): covers a killed veytune, where `on_exit` never runs.
pub(crate) fn set_pdeathsig(cmd: &mut std::process::Command) {
    set_pdeathsig_with_signal(cmd, libc::SIGTERM);
}

pub fn set_pdeathsig_with_signal(cmd: &mut std::process::Command, signal: i32) {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt as _;
        // SAFETY: the closure only calls async-signal-safe `prctl` between
        // fork and exec, as pre_exec requires.
        unsafe {
            cmd.pre_exec(move || {
                if libc::prctl(libc::PR_SET_PDEATHSIG, signal) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (cmd, signal);
    }
}

struct CapturedOutput {
    status_success: bool,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

/// The upstream release our packages install.
const PACKAGED_YT_DLP: &str = "/usr/lib/veytune/yt-dlp";

/// The user's own copy (which `yt-dlp -U` can update), else the packaged
/// one, else whatever `PATH` offers.
fn default_executable(home: Option<PathBuf>, packaged: &Path) -> PathBuf {
    home.map(|home| home.join(".local/bin/yt-dlp"))
        .into_iter()
        .chain([packaged.to_owned()])
        .find(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("yt-dlp"))
}

impl YtDlp {
    pub fn new() -> Self {
        // VEYTUNE_YT_DLP_PATH preferred; RUSTUBE_/FREETUBE_ (pre-rename) still honoured.
        let executable = std::env::var_os("VEYTUNE_YT_DLP_PATH")
            .or_else(|| std::env::var_os("RUSTUBE_YT_DLP_PATH"))
            .or_else(|| std::env::var_os("FREETUBE_YT_DLP_PATH"))
            .map(PathBuf::from)
            .unwrap_or_else(|| default_executable(dirs::home_dir(), Path::new(PACKAGED_YT_DLP)));
        Self {
            executable,
            engine: Arc::default(),
        }
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    /// True when the executable is a bare program name (`yt-dlp`) resolved
    /// through `PATH` rather than a filesystem path. Callers handing the
    /// binary to another program (mpv's ytdl hook) can then omit an explicit
    /// path instead of fighting that program's option-value quoting rules.
    pub fn is_bare_name(&self) -> bool {
        self.executable
            .parent()
            .is_none_or(|parent| parent.as_os_str().is_empty())
    }

    #[cfg(test)]
    pub(crate) fn with_executable(executable: PathBuf) -> Self {
        Self {
            executable,
            engine: Arc::default(),
        }
    }

    pub fn set_playback(&self, playback: Playback) {
        self.engine.gate.set_playback(playback);
    }

    /// mpv's yt-dlp already did the work of extracting this video.
    pub fn remember_extraction(&self, video_id: &str, json: String) {
        self.engine.extractions.remember(video_id, json);
    }

    pub fn stats(&self) -> Vec<(&'static str, Stat)> {
        self.engine.metrics.snapshot()
    }

    /// Start the figures over.
    pub fn clear_stats(&self) {
        self.engine.metrics.clear();
    }

    /// The current figures as text.
    pub fn diagnostics(&self) -> String {
        let mut text = crate::engine::report(
            self.engine.gate.load(),
            self.engine.downloading.load(Ordering::Relaxed),
            &self.stats(),
        );
        for (task, reason) in self.engine.metrics.last_failures() {
            text += &format!("last {task} failure: {reason}\n");
        }
        text
    }

    /// One bounded, counted yt-dlp run.
    fn run_job(
        &self,
        kind: &'static str,
        priority: Priority,
        args: &[String],
        timeout: Duration,
        cancel: Option<&AtomicBool>,
    ) -> Result<CapturedOutput> {
        let queued = Instant::now();
        let _permit = self.engine.gate.acquire(priority, cancel)?;
        let started = Instant::now();
        let nice = match priority {
            Priority::Background => 15,
            _ if args.iter().any(|a| a == "--flat-playlist") => 10,
            _ => 0,
        };
        let mut usage = Usage::default();
        let output = self.run_capture_inner(args, timeout, cancel, nice, Some(&mut usage));
        let outcome = match &output {
            Ok(out) if out.status_success || only_missing_tabs(&out.stderr) => Outcome::Ok,
            _ if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) => Outcome::Cancelled,
            Err(error) if error.to_string().contains(TIMED_OUT) => Outcome::TimedOut,
            _ => Outcome::Failed,
        };
        if outcome == Outcome::Failed {
            let reason = match &output {
                Ok(out) => failure_reason(&out.stderr),
                Err(error) => error.to_string(),
            };
            self.engine.metrics.failed_because(kind, reason);
        }
        self.engine.metrics.ran(
            kind,
            Run {
                waited: started - queued,
                busy: started.elapsed(),
                outcome,
                usage,
            },
        );
        output
    }

    /// Share `fetch` with anyone else asking for `key`.
    fn shared<V: Clone>(
        &self,
        kind: &'static str,
        flight: &Flight<V>,
        key: &str,
        ttl: Duration,
        cancel: Option<&AtomicBool>,
        fetch: impl FnOnce() -> Result<V>,
    ) -> Result<V> {
        let (value, shared) = flight.get(key, ttl, cancel, fetch)?;
        if shared {
            self.engine.metrics.shared(kind);
        }
        Ok(value)
    }

    /// Run yt-dlp capturing stdout/stderr, killing it after `timeout`.
    fn run_capture(&self, args: &[String], timeout: Duration) -> Result<CapturedOutput> {
        self.run_capture_inner(args, timeout, None, 0, None)
    }

    /// Reader threads drain both pipes concurrently: polling `try_wait`
    /// without reading would deadlock once the child fills a pipe buffer.
    /// When `cancel` is set the child is killed promptly (superseded
    /// searches must not burn a full extraction to completion).
    fn run_capture_inner(
        &self,
        args: &[String],
        timeout: Duration,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        nice: i32,
        mut usage: Option<&mut Usage>,
    ) -> Result<CapturedOutput> {
        // HD first: the default clients carry the full format ladder.
        // Only a bot-wall failure earns one retry with the fallback
        // clients (either way no cookies are read).
        let first =
            self.run_capture_attempt(args, timeout, cancel, nice, usage.as_deref_mut(), false)?;
        if first.status_success || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            return Ok(first);
        }
        let stderr = String::from_utf8_lossy(&first.stderr);
        if !is_bot_wall(&stderr) {
            return Ok(first);
        }
        self.run_capture_attempt(args, timeout, cancel, nice, usage, true)
    }

    fn run_capture_attempt(
        &self,
        args: &[String],
        timeout: Duration,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        nice: i32,
        usage: Option<&mut Usage>,
        fallback_client: bool,
    ) -> Result<CapturedOutput> {
        let mut command = Command::new(&self.executable);
        set_pdeathsig(&mut command);
        // Its own group, so cancelling also reaches the JavaScript runtime.
        std::os::unix::process::CommandExt::process_group(&mut command, 0);
        if nice > 0 {
            lower_priority(&mut command, nice);
        }
        if fallback_client {
            command.args(FALLBACK_PLAYER_CLIENT_ARGS);
        }
        let mut child = command
            .args(js_args())
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .with_context(|| format!("could not start {}", self.executable.display()))?;

        let out_pipe = drain(child.stdout.take().context("stdout was not piped")?);
        let err_pipe = drain(child.stderr.take().context("stderr was not piped")?);

        let start = Instant::now();
        let monitor = usage.is_some().then(|| Monitor::start(child.id()));
        let (status, timed_out, cancelled) = loop {
            match child.try_wait().context("could not poll yt-dlp")? {
                Some(status) => break (status, false, false),
                None if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) => {
                    kill_group(&mut child);
                    let status = child.wait().context("could not wait for yt-dlp")?;
                    break (status, false, true);
                }
                None if start.elapsed() > timeout => {
                    kill_group(&mut child);
                    let status = child.wait().context("could not wait for yt-dlp")?;
                    break (status, true, false);
                }
                None => std::thread::sleep(Duration::from_millis(25)),
            }
        };

        if let (Some(usage), Some(monitor)) = (usage, monitor) {
            *usage = monitor.finish();
        }

        let (stdout, stderr) = if cancelled || timed_out {
            (Vec::new(), Vec::new())
        } else {
            (
                collect(&out_pipe, &child).context("yt-dlp output never closed")?,
                collect(&err_pipe, &child).unwrap_or_default(),
            )
        };
        if cancelled {
            bail!("yt-dlp operation cancelled");
        }
        if timed_out {
            bail!("yt-dlp {TIMED_OUT} {}s (network stall?)", timeout.as_secs());
        }
        Ok(CapturedOutput {
            status_success: status.success(),
            stdout,
            stderr,
        })
    }

    pub fn version(&self) -> Result<String> {
        let output = self.run_capture(
            &["--ignore-config".into(), "--version".into()],
            VERSION_TIMEOUT,
        )?;
        if !output.status_success {
            bail!("yt-dlp returned an error while checking its version");
        }
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    }

    pub fn search_with_cancel(
        &self,
        query: &str,
        limit: usize,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Vec<Video>> {
        self.search_inner(query, limit, Some(cancel))
    }

    fn search_inner(
        &self,
        query: &str,
        limit: usize,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Vec<Video>> {
        let query = query.trim();
        if query.is_empty() {
            bail!("Enter a search term first");
        }
        if query.chars().count() > 200 {
            bail!("Search terms must be 200 characters or fewer");
        }

        let limit = limit.clamp(1, 30);
        let mut args: Vec<String> = [
            "--ignore-config",
            "--dump-single-json",
            "--flat-playlist",
            "--skip-download",
            "--no-warnings",
            "--no-progress",
            "--no-colors",
            "--ignore-errors",
            "--playlist-end",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        args.push(limit.to_string());
        args.push(format!("ytsearch{limit}:{query}"));

        let output = self.run_job(
            "search",
            Priority::Interactive,
            &args,
            CAPTURE_TIMEOUT,
            cancel,
        )?;
        if !output.status_success {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let details = last_line(&stderr).unwrap_or("unknown yt-dlp error");
            bail!("Search failed: {details}");
        }

        if output.stdout.iter().all(u8::is_ascii_whitespace) {
            return Ok(Vec::new());
        }
        let dump: SearchDump = serde_json::from_slice(&output.stdout)
            .context("yt-dlp returned invalid JSON for the search results")?;

        Ok(entries_to_videos(dump.entries))
    }

    /// Merged, deduped US category searches via yt-dlp (YouTube
    /// removed its trending/music-home pages and this yt-dlp build
    /// has no ytmsearch, so search is the remaining path).
    fn merged_search(&self, queries: &[&str], limit: usize) -> Result<Vec<Video>> {
        let limit = limit.clamp(1, 50);
        let per = (limit / queries.len().max(1)).clamp(1, 30);
        let targets = queries.iter().map(|q| format!("ytsearch{per}:{q}"));
        self.merged_lists(&["--geo-bypass-country", "US"], targets, per, limit)
    }

    /// Several list pages from one yt-dlp process: starting it is the
    /// costly part. It prints one JSON document per page.
    fn merged_lists(
        &self,
        extra: &[&str],
        targets: impl Iterator<Item = String>,
        per: usize,
        limit: usize,
    ) -> Result<Vec<Video>> {
        let targets: Vec<String> = targets.collect();
        let key = format!("{limit} {}", targets.join(" "));
        let listing = self.shared(
            "category",
            &self.engine.listings,
            &key,
            Duration::ZERO,
            None,
            || {
                let mut args: Vec<String> = [
                    "--ignore-config",
                    "--dump-single-json",
                    "--flat-playlist",
                    "--skip-download",
                    "--no-warnings",
                    "--no-progress",
                    "--no-colors",
                    "--ignore-errors",
                    "--extractor-args",
                    "youtubetab:approximate_date",
                    "--playlist-end",
                ]
                .map(str::to_owned)
                .to_vec();
                args.push(per.to_string());
                args.extend(extra.iter().map(|s| (*s).to_owned()));
                args.extend(targets.iter().cloned());
                let output = self.run_job(
                    "category",
                    Priority::Interactive,
                    &args,
                    CAPTURE_TIMEOUT,
                    None,
                )?;
                let mut merged = merge_lists(&output.stdout);
                merged.truncate(limit);
                if merged.is_empty() && !output.status_success {
                    let stderr = String::from_utf8_lossy(&output.stderr);
                    bail!(
                        "Listing failed: {}",
                        last_line(&stderr).unwrap_or("unknown yt-dlp error")
                    );
                }
                Ok((merged, None, None, None))
            },
        )?;
        Ok(listing.0)
    }

    /// YouTube Music default feed (US searches, merged).
    pub fn music(&self, limit: usize) -> Result<Vec<Video>> {
        self.merged_search(
            &[
                "top music videos",
                "billboard hot 100",
                "trending songs USA",
            ],
            limit,
        )
    }

    /// YouTube Gaming default feed (US searches, merged).
    pub fn gaming(&self, limit: usize) -> Result<Vec<Video>> {
        self.merged_search(
            &[
                "top gaming videos",
                "trending video games",
                "new game trailers",
            ],
            limit,
        )
    }

    /// YouTube Movies default feed (US searches, merged).
    pub fn movies(&self, limit: usize) -> Result<Vec<Video>> {
        self.merged_search(
            &["official movie trailers", "top movies", "trending movies"],
            limit,
        )
    }

    /// "Trending" feed: YouTube removed its Trending page, so this merges the
    /// most-viewed videos uploaded this week for a few broad topics.
    pub fn trending(&self, limit: usize) -> Result<Vec<Video>> {
        // `sp` = sort by view count, uploaded this week, videos only.
        let urls = ["music", "gaming", "news", "trailer"].map(|topic| {
            format!("https://www.youtube.com/results?search_query={topic}&sp=CAMSBAgDEAE%253D")
        });
        let per = (limit / urls.len()).max(1);
        self.merged_lists(&[], urls.into_iter(), per, limit.max(per * 4))
    }

    /// What a subscription refresh reads: the newest uploads, plus streams and
    /// Shorts, which YouTube lists on separate tabs.
    pub fn channel_uploads(
        &self,
        channel_id: &str,
        cancel: &AtomicBool,
    ) -> Result<(Vec<Video>, Option<String>)> {
        if !is_valid_channel_id(channel_id) {
            bail!("Invalid channel ID");
        }
        // One process for all three tabs: starting yt-dlp is the costly
        // part of a refresh, and it used to happen once per tab.
        let base = format!("https://www.youtube.com/channel/{channel_id}");
        let mut args: Vec<String> = [
            "--ignore-config",
            "--dump-single-json",
            "--flat-playlist",
            "--skip-download",
            "--no-warnings",
            "--no-progress",
            "--no-colors",
            "--ignore-errors",
            "--extractor-args",
            "youtubetab:approximate_date",
            "--playlist-end",
            "15",
        ]
        .map(str::to_owned)
        .to_vec();
        args.extend(["videos", "streams", "shorts"].map(|tab| format!("{base}/{tab}")));

        let (videos, avatar, _description, _followers) = self.shared(
            "refresh",
            &self.engine.listings,
            &format!("refresh {channel_id}"),
            Duration::ZERO,
            Some(cancel),
            // One retry: transient failures were silently dropping channels.
            || {
                self.list_tabs(&args, cancel)
                    .or_else(|_| self.list_tabs(&args, cancel))
            },
        )?;
        Ok((videos, avatar))
    }

    fn list_tabs(&self, args: &[String], cancel: &AtomicBool) -> Result<Listing> {
        if cancel.load(Ordering::Relaxed) {
            bail!("yt-dlp operation cancelled");
        }
        let output = self.run_job(
            "refresh",
            Priority::Background,
            args,
            CAPTURE_TIMEOUT,
            Some(cancel),
        )?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        let (videos, avatar, has_videos_tab, description, followers) = merge_tabs(&output.stdout);
        // A channel without that tab is empty, not a failure.
        if !has_videos_tab
            && !output.status_success
            && !stderr.contains("does not have a videos tab")
        {
            bail!(
                "Listing failed: {}",
                last_line(&stderr).unwrap_or("unknown yt-dlp error")
            );
        }
        Ok((videos, avatar, description, followers))
    }

    /// The channel's picture, for channels a refresh has not covered yet.
    pub fn channel_avatar(&self, channel_id: &str) -> Result<Option<String>> {
        if !is_valid_channel_id(channel_id) {
            bail!("Invalid channel ID");
        }
        let url = format!("https://www.youtube.com/channel/{channel_id}/videos");
        Ok(self.flat_list(&url, 1, None)?.1)
    }

    /// `(description, subscriber count)` for the channel About tab.
    pub fn channel_about(
        &self,
        channel_id: &str,
        cancel: Option<&AtomicBool>,
    ) -> Result<(Option<String>, Option<u64>)> {
        if !is_valid_channel_id(channel_id) {
            bail!("Invalid channel ID");
        }
        let url = format!("https://www.youtube.com/channel/{channel_id}/videos");
        let listing = self.flat_list(&url, 1, cancel)?;
        Ok((listing.2, listing.3))
    }

    /// Latest videos from a channel page, via one flat yt-dlp invocation
    /// per channel. Feed refresh calls this sequentially per subscription
    /// and persists results to the cache, so the cost is paid once per
    /// refresh rather than on every view.
    pub fn channel_videos(
        &self,
        channel_id: &str,
        limit: usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Video>> {
        if !is_valid_channel_id(channel_id) {
            bail!("Invalid channel ID");
        }
        let limit = limit.clamp(1, 30);
        let url = format!("https://www.youtube.com/channel/{channel_id}/videos");
        Ok(self.flat_list(&url, limit, cancel)?.0)
    }

    /// A channel's Shorts; empty for a channel without that tab.
    pub fn channel_shorts(
        &self,
        channel_id: &str,
        limit: usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Video>> {
        let mut videos = self.optional_tab(channel_id, "shorts", limit, cancel)?;
        for video in &mut videos {
            video.is_short = true;
        }
        Ok(videos)
    }

    /// A channel's live and past streams; empty without that tab.
    pub fn channel_streams(
        &self,
        channel_id: &str,
        limit: usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Video>> {
        let mut videos = self.optional_tab(channel_id, "streams", limit, cancel)?;
        for video in &mut videos {
            video.is_stream = true;
        }
        Ok(videos)
    }

    fn optional_tab(
        &self,
        channel_id: &str,
        tab: &str,
        limit: usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Video>> {
        if !is_valid_channel_id(channel_id) {
            bail!("Invalid channel ID");
        }
        let url = format!("https://www.youtube.com/channel/{channel_id}/{tab}");
        match self.flat_list(&url, limit.clamp(1, 30), cancel) {
            Ok((videos, _, _, _)) => Ok(videos),
            Err(error)
                if error
                    .to_string()
                    .contains(&format!("does not have a {tab} tab")) =>
            {
                Ok(Vec::new())
            }
            Err(error) => Err(error),
        }
    }

    /// A channel's Podcasts or Playlists tab: the playlists it lists
    /// (both tabs enumerate `PL…` playlists). Empty when the channel
    /// has no such tab.
    pub fn channel_playlists(
        &self,
        channel_id: &str,
        tab: &str,
        limit: usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<ChannelPlaylist>> {
        if !is_valid_channel_id(channel_id) {
            bail!("Invalid channel ID");
        }
        if tab != "podcasts" && tab != "playlists" {
            bail!("Invalid channel tab");
        }
        let url = format!("https://www.youtube.com/channel/{channel_id}/{tab}");
        let mut args: Vec<String> = [
            "--ignore-config",
            "--dump-single-json",
            "--flat-playlist",
            "--skip-download",
            "--no-warnings",
            "--no-progress",
            "--no-colors",
            "--ignore-errors",
            "--playlist-end",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        args.push(limit.clamp(1, 30).to_string());
        args.push(url);
        let output = self.run_job(
            "channel",
            Priority::Interactive,
            &args,
            CAPTURE_TIMEOUT,
            cancel,
        )?;
        if !output.status_success {
            let stderr = String::from_utf8_lossy(&output.stderr);
            if stderr.contains(&format!("does not have a {tab} tab")) {
                return Ok(Vec::new());
            }
            bail!(
                "Listing failed: {}",
                last_line(&stderr).unwrap_or("unknown yt-dlp error")
            );
        }
        if output.stdout.iter().all(u8::is_ascii_whitespace) {
            return Ok(Vec::new());
        }
        let dump: SearchDump = serde_json::from_slice(&output.stdout)
            .context("yt-dlp returned invalid JSON for the list")?;
        Ok(playlists_from_entries(dump.entries))
    }

    /// Videos of one YouTube playlist (`PL…`), for the channel
    /// Podcasts/Playlists tabs.
    pub fn playlist_videos(
        &self,
        playlist_id: &str,
        limit: usize,
        cancel: Option<&AtomicBool>,
    ) -> Result<Vec<Video>> {
        if !is_valid_playlist_id(playlist_id) {
            bail!("Invalid playlist ID");
        }
        let url = format!("https://www.youtube.com/playlist?list={playlist_id}");
        Ok(self.flat_list(&url, limit.clamp(1, 50), cancel)?.0)
    }

    /// Flat listing of a YouTube list page, with approximate upload dates.
    fn flat_list(&self, url: &str, limit: usize, cancel: Option<&AtomicBool>) -> Result<Listing> {
        self.shared(
            "channel",
            &self.engine.listings,
            &format!("{limit} {url}"),
            TAB_TTL,
            cancel,
            || self.fetch_list(url, limit, cancel),
        )
    }

    fn fetch_list(&self, url: &str, limit: usize, cancel: Option<&AtomicBool>) -> Result<Listing> {
        let mut args: Vec<String> = [
            "--ignore-config",
            "--dump-single-json",
            "--flat-playlist",
            "--skip-download",
            "--no-warnings",
            "--no-progress",
            "--no-colors",
            "--ignore-errors",
            "--extractor-args",
            "youtubetab:approximate_date",
            "--playlist-end",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        args.push(limit.to_string());
        args.push(url.to_owned());

        let output = self.run_job(
            "channel",
            Priority::Interactive,
            &args,
            CAPTURE_TIMEOUT,
            cancel,
        )?;
        if !output.status_success {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "Listing failed: {}",
                last_line(&stderr).unwrap_or("unknown yt-dlp error")
            );
        }
        if output.stdout.iter().all(u8::is_ascii_whitespace) {
            return Ok((Vec::new(), None, None, None));
        }
        let dump: SearchDump = serde_json::from_slice(&output.stdout)
            .context("yt-dlp returned invalid JSON for the list")?;
        let avatar = pick_avatar(&dump.thumbnails);
        let description = dump
            .description
            .map(|text| text.trim().to_owned())
            .filter(|text| !text.is_empty());
        Ok((
            entries_to_videos(dump.entries),
            avatar,
            description,
            dump.channel_follower_count,
        ))
    }

    pub fn video_info_with_cancel(
        &self,
        url: &str,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<Video> {
        self.video_info_inner(url, Some(cancel))
    }

    fn video_info_inner(
        &self,
        url: &str,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Video> {
        validate_youtube_url(url)?;
        self.shared(
            "video info",
            &self.engine.videos,
            url,
            VIDEO_TTL,
            cancel,
            || self.fetch_video_info(url, cancel),
        )
    }

    fn fetch_video_info(&self, url: &str, cancel: Option<&AtomicBool>) -> Result<Video> {
        let player_skip = format!("youtube:{NO_PLAYER_JS}");
        let args: Vec<String> = [
            "--ignore-config",
            "--dump-single-json",
            "--skip-download",
            "--no-warnings",
            "--no-progress",
            "--no-colors",
            "--no-playlist",
            "--ignore-no-formats-error",
            "--extractor-args",
            &player_skip,
            url,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();

        let output = self.run_job(
            "video info",
            Priority::Interactive,
            &args,
            CAPTURE_TIMEOUT,
            cancel,
        )?;
        if !output.status_success {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "Could not read video information: {}",
                last_line(&stderr).unwrap_or("unknown error")
            );
        }

        let dump: VideoDump = serde_json::from_slice(&output.stdout)
            .context("yt-dlp returned invalid JSON for this video")?;
        let id = dump.id.ok_or_else(|| anyhow!("video ID is missing"))?;
        if !is_valid_video_id(&id) {
            bail!("yt-dlp returned an invalid video ID");
        }
        let title = dump
            .title
            .clone()
            .unwrap_or_else(|| "Untitled video".to_owned());
        // Reuse the entry conversion for chapters/captions, then fix the
        // fields whose fallbacks differ for a single-video dump.
        let converted = entries_to_videos(vec![Some(VideoDump {
            id: Some(id.clone()),
            title: Some(title.clone()),
            uploader: dump.uploader.clone(),
            channel: dump.channel.clone(),
            channel_id: dump.channel_id.clone(),
            duration: dump.duration,
            thumbnail: dump.thumbnail.clone(),
            view_count: dump.view_count,
            timestamp: dump.timestamp,
            live_status: dump.live_status.clone(),
            thumbnails: dump.thumbnails,
            chapters: dump.chapters,
            subtitles: dump.subtitles,
        })]);
        match converted.into_iter().next() {
            Some(mut video) => {
                video.title = title;
                Ok(video)
            }
            None => bail!("yt-dlp returned an invalid video"),
        }
    }

    /// Download with progress events on `events`.
    ///
    /// Progress/info lines go to **stdout** (verified against yt-dlp
    /// 2026.x: piping stdout to null, as a previous version did, silently
    /// discards every `[download] N%` line and the UI sits at 0% until the
    /// download finishes). Errors go to stderr, drained by a side thread so
    /// the pipe cannot fill and block the child.
    ///
    /// Setting `cancel` kills yt-dlp and its helpers (ffmpeg) within a
    /// fraction of a second, even while they print nothing.
    pub fn download(
        &self,
        url: &str,
        destination: &Path,
        options: &DownloadOptions,
        task_id: u64,
        events: &Sender<DownloadEvent>,
        cancel: &Arc<AtomicBool>,
    ) -> Result<()> {
        // HD first (default clients); one retry with the fallback
        // clients only when YouTube's bot wall stopped the extraction.
        match self.download_attempt(url, destination, options, task_id, events, cancel, false) {
            Err(error) if !cancel.load(Ordering::Relaxed) && is_bot_wall(&error.to_string()) => {
                let _ = events.send(DownloadEvent {
                    task_id,
                    message: "Retrying with an alternate YouTube client…".to_owned(),
                    ..Default::default()
                });
                self.download_attempt(url, destination, options, task_id, events, cancel, true)
            }
            other => other,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn download_attempt(
        &self,
        url: &str,
        destination: &Path,
        options: &DownloadOptions,
        task_id: u64,
        events: &Sender<DownloadEvent>,
        cancel: &Arc<AtomicBool>,
        fallback_client: bool,
    ) -> Result<()> {
        validate_youtube_url(url)?;
        if !destination.is_absolute() {
            bail!("Download destination must be an absolute path");
        }
        std::fs::create_dir_all(destination)
            .with_context(|| format!("could not create {}", destination.display()))?;

        // yt-dlp appends the file names it chose here, so that deleting a
        // download removes exactly those files.
        static RECORD: AtomicU64 = AtomicU64::new(0);
        let record = crate::storage::private_scratch_dir().map(|dir| {
            dir.join(format!(
                "download-{}-{}.txt",
                std::process::id(),
                RECORD.fetch_add(1, Ordering::Relaxed)
            ))
        });

        // A video that was just played needs no second extraction. yt-dlp
        // extracts afresh by itself if the saved media URLs no longer work.
        let video_id = url_video_id(url);
        let info = video_id
            .and_then(|id| self.engine.extractions.recall(&id))
            .zip(record.as_ref().map(|r| r.with_extension("info.json")))
            .and_then(|(json, path)| {
                // The scratch directory is private to this user.
                std::fs::write(&path, json)
                    .is_ok()
                    .then_some(ScratchFile(path))
            });
        // Extraction is the CPU-heavy start of a download and takes a turn;
        // the transfer and ffmpeg's merge that follow do not.
        let queued = Instant::now();
        let mut permit = match &info {
            Some(_) => {
                self.engine.metrics.shared("download extraction");
                None
            }
            None => Some(
                self.engine
                    .gate
                    .acquire(Priority::Download, Some(cancel))
                    .map_err(|_| anyhow!("Download cancelled"))?,
            ),
        };
        let extracting = Instant::now();

        let format = export_format_selector(options);
        let mut download_command = supervised(self.executable.as_os_str());
        set_pdeathsig(&mut download_command);
        lower_priority(&mut download_command, 10);
        // Its own process group, so cancelling also reaches ffmpeg.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut download_command, 0);
        if let Some(record) = &record {
            let _ = std::fs::remove_file(record);
            for template in [
                "before_dl:planned\t%(filename)s",
                "after_move:saved\t%(filepath)s",
            ] {
                download_command
                    .arg("--print-to-file")
                    .arg(template)
                    .arg(record);
            }
        }
        if fallback_client {
            download_command.args(FALLBACK_PLAYER_CLIENT_ARGS);
        }
        let mut child = download_command
            .args(js_args())
            .args([
                "--ignore-config",
                "--newline",
                "--progress",
                // At most one progress line per second: the default emits
                // per network chunk, flooding the UI channel for nothing
                // egui can repaint that fast.
                "--progress-delta",
                "1",
                "--no-colors",
                "--no-warnings",
                "--continue",
                "--socket-timeout",
                "30",
                "--no-overwrites",
                "--no-playlist",
                "--format",
            ])
            .arg(&format)
            .args(sponsorblock_args(options.sponsorblock))
            // Regular exports: MP4 with the moov atom up front
            // (fast start streaming). Shorts: plain MP4.
            .args(if options.shorts {
                Vec::new()
            } else {
                vec![
                    "--postprocessor-args".to_owned(),
                    "ffmpeg:-movflags +faststart".to_owned(),
                ]
            })
            .args([
                "--merge-output-format",
                "mp4",
                "--trim-filenames",
                "180",
                "--paths",
            ])
            .arg(destination)
            .arg("--output")
            .arg("%(title).160B [%(id)s].%(ext)s")
            .args(match &info {
                Some(info) => vec!["--load-info-json".into(), info.0.clone().into_os_string()],
                None => vec![url.into()],
            })
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("could not start yt-dlp download")?;
        let mut recorder = DownloadRecorder::start(&self.engine, child.id(), cancel);

        // Drain stderr on a side thread; forward only ERROR lines (genuine
        // failures) so routine chatter does not overwrite the progress line.
        // Keep the last error so a failed exit still explains *why* (disk
        // full, permissions, network) instead of a bare status code.
        let err_events = events.clone();
        let (err_last_tx, err_last_rx) = std::sync::mpsc::channel::<String>();
        let mut err_pipe = child
            .stderr
            .take()
            .context("yt-dlp stderr was unavailable")?;
        let err_thread = std::thread::spawn(move || {
            let mut reader = BufReader::new(&mut err_pipe);
            // Bytes, not `read_line`: a title that is not UTF-8 must not
            // stop the draining and leave yt-dlp blocked on a full pipe.
            let mut line = Vec::new();
            let mut last_error: Option<String> = None;
            while reader.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                let text = String::from_utf8_lossy(&line);
                let trimmed = text.trim();
                if trimmed.starts_with("ERROR") || trimmed.starts_with("error") {
                    let bounded: String = trimmed.chars().take(240).collect();
                    last_error = Some(bounded.clone());
                    let _ = err_events.send(DownloadEvent {
                        task_id,
                        progress: None,
                        message: bounded,
                        ..Default::default()
                    });
                }
                line.clear();
            }
            if let Some(last) = last_error {
                let _ = err_last_tx.send(last);
            }
        });

        let mut stdout = BufReader::new(
            child
                .stdout
                .take()
                .context("yt-dlp stdout was unavailable")?,
        );
        let (line_tx, line_rx) = std::sync::mpsc::channel::<String>();
        std::thread::spawn(move || {
            let mut line = Vec::new();
            while stdout.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
                if line_tx
                    .send(String::from_utf8_lossy(&line).into_owned())
                    .is_err()
                {
                    break;
                }
                line.clear();
            }
        });

        let mut last_sent_percent: Option<u32> = None;
        let mut planned_sent = false;
        let mut exited_at: Option<Instant> = None;
        loop {
            if cancel.load(Ordering::Relaxed) {
                kill_group(&mut child);
                report_files(record.as_deref(), task_id, events);
                if let Some(record) = &record {
                    let _ = std::fs::remove_file(record);
                }
                bail!("Download cancelled");
            }
            if !planned_sent {
                planned_sent = report_files(record.as_deref(), task_id, events);
            }
            let line = match line_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(line) => line,
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    // A helper that outlives yt-dlp must not hold us here.
                    if child.try_wait().context("could not poll yt-dlp")?.is_some()
                        && exited_at.get_or_insert_with(Instant::now).elapsed()
                            > Duration::from_secs(2)
                    {
                        kill_group(&mut child);
                        break;
                    }
                    continue;
                }
            };
            let clean = line.trim();
            if clean.is_empty() {
                continue;
            }
            let progress = parse_progress(clean);
            if clean.starts_with("[download]") {
                if let Some(permit) = permit.take() {
                    drop(permit);
                    self.engine.metrics.ran(
                        "download extraction",
                        Run {
                            waited: extracting - queued,
                            busy: extracting.elapsed(),
                            outcome: Outcome::Ok,
                            usage: Usage::default(),
                        },
                    );
                }
            }
            // Throttle: forward a progress event only when the integer
            // percent changes; always forward informational lines.
            let send = match progress {
                Some(pct) => {
                    let whole = pct as u32;
                    last_sent_percent != Some(whole) || pct >= 100.0
                }
                None => true,
            };
            if send {
                if let Some(pct) = progress {
                    last_sent_percent = Some(pct as u32);
                }
                let bounded: String = clean.chars().take(240).collect();
                let _ = events.send(DownloadEvent {
                    task_id,
                    progress,
                    message: bounded,
                    ..Default::default()
                });
            }
        }

        // stdout can close before the process is gone: stay cancellable.
        let status = loop {
            if let Some(status) = child.try_wait().context("could not wait for yt-dlp")? {
                break status;
            }
            if cancel.load(Ordering::Relaxed) {
                kill_group(&mut child);
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        // Ends with the pipe; give it a moment rather than joining blindly.
        for attempt in 0..80 {
            if err_thread.is_finished() {
                let _ = err_thread.join();
                break;
            }
            // Something yt-dlp started still holds the pipe.
            if attempt == 40 {
                kill_group(&mut child);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let last_stderr_error = err_last_rx.try_recv().ok();
        report_files(record.as_deref(), task_id, events);
        if let Some(record) = &record {
            let _ = std::fs::remove_file(record);
        }
        if cancel.load(Ordering::Relaxed) {
            bail!("Download cancelled");
        }
        recorder.succeeded = status.success();
        if !status.success() {
            match last_stderr_error {
                Some(detail) => bail!("{detail}"),
                None => bail!("yt-dlp download failed with status {status}"),
            }
        }

        let _ = events.send(DownloadEvent {
            task_id,
            progress: Some(100.0),
            message: "Download completed".to_owned(),
            finished: true,
            failed: false,
            ..Default::default()
        });
        Ok(())
    }
}

impl Default for YtDlp {
    fn default() -> Self {
        Self::new()
    }
}

/// Fetch a URL with curl (argv-only, no shell) and return the body.
/// Used for the Invidious and DeArrow APIs and thumbnail images —
/// callers construct and validate URLs themselves.
pub(crate) fn http_get(url: &str, max_secs: u32, max_bytes: u64) -> Result<Vec<u8>> {
    let mut command = Command::new("curl");
    set_pdeathsig(&mut command);
    let output = command
        .args([
            "-fsSL",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--max-time",
            &max_secs.to_string(),
            "--max-filesize",
            &max_bytes.to_string(),
            url,
        ])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("could not start curl for {url}"))?;
    if !output.status.success() {
        bail!("GET {url} failed with {}", output.status);
    }
    Ok(output.stdout)
}

#[derive(Debug, Deserialize)]
struct CommentsDump {
    #[serde(default)]
    comments: Option<Vec<CommentDump>>,
}

#[derive(Debug, Deserialize)]
struct CommentDump {
    author: Option<String>,
    text: Option<String>,
    like_count: Option<u64>,
    time: Option<i64>,
}

impl YtDlp {
    /// Top comments for a video via yt-dlp comment extraction. This is
    /// markedly slower than metadata/search (it paginates YouTube's
    /// comment API), hence the generous timeout and caller-initiated use.
    pub fn comments(&self, url: &str, limit: usize, cancel: &AtomicBool) -> Result<Vec<Comment>> {
        validate_youtube_url(url)?;
        let limit = limit.clamp(1, 100);
        self.shared(
            "comments",
            &self.engine.comments,
            &format!("{limit} {url}"),
            COMMENTS_TTL,
            Some(cancel),
            || self.fetch_comments(url, limit, cancel),
        )
    }

    fn fetch_comments(&self, url: &str, limit: usize, cancel: &AtomicBool) -> Result<Vec<Comment>> {
        let args: Vec<String> = [
            "--ignore-config",
            "--write-comments",
            "--skip-download",
            "--dump-single-json",
            "--no-warnings",
            "--no-progress",
            "--no-colors",
            "--no-playlist",
            "--ignore-no-formats-error",
            "--extractor-args",
            &format!("youtube:comment_sort=top;max_comments={limit};{NO_PLAYER_JS}"),
            url,
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let output = self.run_job(
            "comments",
            Priority::Interactive,
            &args,
            Duration::from_secs(120),
            Some(cancel),
        )?;
        if !output.status_success {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!(
                "Could not load comments: {}",
                last_line(&stderr).unwrap_or("unknown yt-dlp error")
            );
        }
        let dump: CommentsDump = serde_json::from_slice(&output.stdout)
            .context("yt-dlp returned invalid JSON for comments")?;
        Ok(dump
            .comments
            .unwrap_or_default()
            .into_iter()
            .filter_map(|c| {
                let text = c.text?.trim().to_owned();
                if text.is_empty() {
                    return None;
                }
                Some(Comment {
                    author: c.author.unwrap_or_else(|| "Unknown".to_owned()),
                    text,
                    likes: c.like_count,
                    time: c.time,
                })
            })
            .collect())
    }
}

fn last_line(text: &str) -> Option<&str> {
    text.lines().rfind(|line| !line.trim().is_empty())
}

/// The video ID of a canonical watch URL.
fn url_video_id(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    let id = url.query_pairs().find(|(k, _)| k == "v")?.1.into_owned();
    is_valid_video_id(&id).then_some(id)
}

/// Counts a download process and records its cost however it ends.
struct DownloadRecorder<'a> {
    engine: &'a Engine,
    cancel: &'a AtomicBool,
    started: Instant,
    monitor: Option<Monitor>,
    succeeded: bool,
}

impl<'a> DownloadRecorder<'a> {
    fn start(engine: &'a Engine, pid: u32, cancel: &'a AtomicBool) -> Self {
        engine.downloading.fetch_add(1, Ordering::Relaxed);
        Self {
            engine,
            cancel,
            started: Instant::now(),
            monitor: Some(Monitor::start(pid)),
            succeeded: false,
        }
    }
}

impl Drop for DownloadRecorder<'_> {
    fn drop(&mut self) {
        self.engine.downloading.fetch_sub(1, Ordering::Relaxed);
        let outcome = if self.succeeded {
            Outcome::Ok
        } else if self.cancel.load(Ordering::Relaxed) {
            Outcome::Cancelled
        } else {
            Outcome::Failed
        };
        self.engine.metrics.ran(
            "download",
            Run {
                waited: Duration::ZERO,
                busy: self.started.elapsed(),
                outcome,
                usage: self.monitor.take().map(Monitor::finish).unwrap_or_default(),
            },
        );
    }
}

/// Removed when the download ends, however it ends.
struct ScratchFile(PathBuf);

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

pub fn validate_youtube_url(value: &str) -> Result<Url> {
    if value.len() > 2048 {
        bail!("Video URLs must be 2048 bytes or fewer");
    }
    let parsed = Url::parse(value.trim()).context("Enter a valid HTTPS YouTube URL")?;
    if parsed.scheme() != "https" {
        bail!("Only HTTPS video URLs are accepted");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() || parsed.port().is_some() {
        bail!("Credentials and custom ports are not accepted in video URLs");
    }
    let host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let allowed = host == "youtu.be"
        || host == "youtube.com"
        || host.ends_with(".youtube.com")
        || host == "youtube-nocookie.com"
        || host.ends_with(".youtube-nocookie.com");
    if !allowed {
        bail!("This build currently accepts YouTube and youtu.be URLs only");
    }
    Ok(parsed)
}

pub(crate) fn is_valid_video_id(value: &str) -> bool {
    (6..=20).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

fn parse_progress(line: &str) -> Option<f32> {
    for token in line.split_whitespace() {
        let value = token.trim_end_matches('%');
        if token.ends_with('%') {
            if let Ok(progress) = value.parse::<f32>() {
                if progress.is_finite() {
                    return Some(progress.clamp(0.0, 100.0));
                }
            }
        }
    }
    None
}

/// `--ignore-errors` over several tabs still exits with a failure when a
/// channel has no Live or Shorts tab. That run read everything there was.
fn only_missing_tabs(stderr: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stderr);
    let mut errors = text.lines().filter(|l| l.starts_with("ERROR")).peekable();
    errors.peek().is_some() && errors.all(|l| l.contains("does not have a ") && l.ends_with(" tab"))
}

/// The last error line, short, and without any proxy password.
fn failure_reason(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .rev()
        .find(|l| l.starts_with("ERROR"))
        .or_else(|| text.lines().rev().find(|l| !l.trim().is_empty()))
        .unwrap_or("unknown yt-dlp error");
    let words: Vec<String> = line
        .split(' ')
        .map(|word| match (word.find("://"), word.rfind('@')) {
            (Some(start), Some(at)) if at > start => {
                format!("{}***{}", &word[..start + 3], &word[at..])
            }
            _ => word.to_owned(),
        })
        .collect();
    words.join(" ").chars().take(160).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_missing_tab_is_not_a_failure_but_other_errors_are() {
        use super::{failure_reason, only_missing_tabs};
        let missing = b"ERROR: [youtube:tab] UCx: This channel does not have a streams tab\n";
        assert!(only_missing_tabs(missing));
        let mixed = [&missing[..], b"ERROR: HTTP Error 429: Too Many Requests\n"].concat();
        assert!(!only_missing_tabs(&mixed));
        assert!(!only_missing_tabs(b""));
        assert_eq!(
            failure_reason(b"ERROR: proxy http://me:secret@host:1 refused"),
            "ERROR: proxy http://***@host:1 refused"
        );
    }

    #[test]
    fn a_multi_tab_listing_is_merged_and_flagged() {
        let out = br#"{"webpage_url":"https://www.youtube.com/channel/c/videos","entries":[{"id":"aaaaaaaaaaa","title":"A"},{"id":"bbbbbbbbbbb","title":"B"}]}
null
{"webpage_url":"https://www.youtube.com/channel/c/shorts","entries":[{"id":"bbbbbbbbbbb","title":"B"},{"id":"ccccccccccc","title":"C"}]}
"#;
        let (videos, _, has_videos_tab, _, _) = super::merge_tabs(out);
        assert!(has_videos_tab);
        let flags: Vec<bool> = videos.iter().map(|v| v.is_short).collect();
        assert_eq!(flags, [false, true, true]);
    }

    use super::{
        entries_to_videos, export_format_selector, is_valid_channel_id, is_valid_playlist_id,
        is_valid_video_id, parse_progress, playback_format, playlists_from_entries,
        sponsorblock_args, validate_youtube_url, DownloadOptions,
    };

    #[test]
    fn accepts_youtube_watch_and_short_urls() {
        assert!(validate_youtube_url("https://www.youtube.com/watch?v=abc123").is_ok());
        assert!(validate_youtube_url("https://youtu.be/abc123").is_ok());
    }

    #[test]
    fn rejects_non_youtube_and_non_https_urls() {
        assert!(validate_youtube_url("http://youtube.com/watch?v=abc").is_err());
        assert!(validate_youtube_url("https://example.com/video").is_err());
        assert!(validate_youtube_url("https://youtube.com.attacker.example/video").is_err());
        assert!(validate_youtube_url("javascript:alert(1)").is_err());
    }

    #[test]
    fn rejects_credentials_custom_ports_and_malformed_ids() {
        assert!(validate_youtube_url("https://user@youtube.com/watch?v=abc123").is_err());
        assert!(validate_youtube_url("https://youtube.com:8443/watch?v=abc123").is_err());
        assert!(is_valid_video_id("dQw4w9WgXcQ"));
        assert!(!is_valid_video_id("../etc/passwd"));
    }

    #[test]
    fn parses_download_progress_without_panicking() {
        assert_eq!(parse_progress("[download]  34.7% of 10MiB"), Some(34.7));
        assert_eq!(parse_progress("[download] 100%"), Some(100.0));
        assert_eq!(parse_progress("[download] Destination: file.webm"), None);
    }

    /// Regression test: yt-dlp writes `[download] N%` progress to stdout,
    /// not stderr. A stub binary reproducing that stream placement must
    /// produce progress events — the previous implementation piped stdout
    /// to null and the UI stayed at 0% for the whole download.
    #[cfg(unix)]
    #[test]
    fn download_parses_progress_from_stdout() {
        use std::sync::{atomic::AtomicBool, mpsc, Arc};

        let dir = std::env::temp_dir().join(format!("veytune-ytdlp-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("yt-dlp-stub");
        std::fs::write(
            &stub,
            "#!/bin/sh\n\
             echo '[youtube] abc123: Downloading webpage'\n\
             echo '[download] Destination: /tmp/x.mkv'\n\
             echo '[download]  34.7% of   10.00MiB at    1.00MiB/s ETA 00:06'\n\
             echo '[download] 100.0% of   10.00MiB in 00:00:10 at    1.00MiB/s'\n",
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();

        std::env::set_var("FREETUBE_YT_DLP_PATH", &stub);
        let ytdlp = super::YtDlp::new();
        std::env::remove_var("FREETUBE_YT_DLP_PATH");

        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        ytdlp
            .download(
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                &dir,
                &super::DownloadOptions {
                    max_height: 1080,
                    sponsorblock: false,
                    ..Default::default()
                },
                7,
                &tx,
                &cancel,
            )
            .unwrap();

        let mut saw_progress = false;
        let mut saw_finished = false;
        while let Ok(event) = rx.try_recv() {
            assert_eq!(event.task_id, 7);
            if event.progress == Some(34.7) {
                saw_progress = true;
            }
            if event.finished && event.progress == Some(100.0) {
                saw_finished = true;
            }
        }
        assert!(
            saw_progress,
            "stdout progress line was not forwarded as an event"
        );
        assert!(saw_finished, "missing terminal completion event");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn playback_format_matches_the_download_preset() {
        let opts = |shorts, regular_height, shorts_height| DownloadOptions {
            max_height: 1080,
            shorts,
            regular_height,
            shorts_height,
            ..Default::default()
        };
        // Auto: the per-type export preset, exactly as downloads use.
        assert_eq!(
            playback_format("auto", 1080, false, 2160, 1920),
            export_format_selector(&opts(false, 2160, 1920))
        );
        assert_eq!(
            playback_format("", 1080, true, 2160, 1920),
            export_format_selector(&opts(true, 2160, 1920))
        );
        // An explicit quality pick caps through the same preset selector.
        assert_eq!(
            playback_format("480", 1080, false, 2160, 1920),
            export_format_selector(&opts(false, 480, 480))
        );
        assert_eq!(playback_format("audio", 1080, false, 2160, 1920), "ba/b");
        // Unparseable values fall back to the auto preset.
        assert_eq!(
            playback_format("bogus", 720, false, 1080, 1920),
            playback_format("auto", 720, false, 1080, 1920)
        );
        assert_eq!(
            playback_format("0", 720, true, 1080, 1920),
            playback_format("auto", 720, true, 1080, 1920)
        );
    }

    /// A superseded search must kill its yt-dlp child promptly instead of
    /// burning a full extraction to completion.
    #[cfg(unix)]
    #[test]
    fn search_cancellation_kills_child_promptly() {
        use std::sync::{
            atomic::{AtomicBool, Ordering},
            Arc,
        };
        let dir = std::env::temp_dir().join(format!("veytune-cancel-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("yt-dlp-sleep");
        std::fs::write(&stub, "#!/bin/sh\nsleep 30\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();

        let ytdlp = super::YtDlp::with_executable(stub);
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel2 = cancel.clone();
        let handle = std::thread::spawn(move || ytdlp.search_with_cancel("anything", 5, &cancel2));
        std::thread::sleep(std::time::Duration::from_millis(300));
        let started = std::time::Instant::now();
        cancel.store(true, Ordering::Relaxed);
        let result = handle.join().unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(10),
            "took {:?}",
            started.elapsed()
        );
        assert!(result.is_err(), "cancelled search must error");
        assert!(result.unwrap_err().to_string().contains("cancelled"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sponsorblock_args_only_when_enabled() {
        assert!(sponsorblock_args(false).is_empty());
        assert_eq!(sponsorblock_args(true), ["--sponsorblock-mark", "all"]);
    }

    #[test]
    fn channel_id_validation() {
        assert!(is_valid_channel_id("UCzIO0iX4yKW2P4NkmmKq1PA"));
        assert!(!is_valid_channel_id("../etc/passwd"));
        assert!(!is_valid_channel_id(""));
        assert!(!is_valid_channel_id("a b"));
    }

    #[test]
    fn entries_parse_chapters_and_captions() {
        let dump: super::SearchDump = serde_json::from_str(
            r#"{"description":"About this channel","entries":[{"id":"dQw4w9WgXcQ","title":"Song","channel_id":"UCtest1234567890","view_count":42,"timestamp":1700000000,"live_status":"was_live","chapters":[{"title":"Intro","start_time":0.0,"end_time":10.5}],"subtitles":{"en":[],"de":[]}}]}"#,
        )
        .unwrap();
        let videos = entries_to_videos(dump.entries);
        assert_eq!(videos.len(), 1);
        assert_eq!(videos[0].chapters.len(), 1);
        assert_eq!(videos[0].chapters[0].title, "Intro");
        assert_eq!(videos[0].caption_languages, ["de", "en"]); // BTreeMap sorts keys
        assert_eq!(videos[0].view_count, Some(42));
        assert_eq!(videos[0].live_status, "was_live");
        assert_eq!(dump.description.as_deref(), Some("About this channel"));
    }

    #[test]
    fn playlist_entries_parse_podcasts_and_playlists_tabs() {
        let dump: super::SearchDump = serde_json::from_str(
            r#"{"entries":[
                {"id":"PLcKP282Ii48tD7cQ3LVL8T552VJ7yrqGQ","title":"The Sideload","thumbnails":[{"url":"https://i.ytimg.com/vi/x/hqdefault.jpg","width":480,"height":270}]},
                {"id":"dQw4w9WgXcQ","title":"A video, not a playlist"},
                {"id":"PLcKP282Ii48tD7cQ3LVL8T552VJ7yrqGQ","title":"Duplicate"}
            ]}"#,
        )
        .unwrap();
        let playlists = playlists_from_entries(dump.entries);
        assert_eq!(playlists.len(), 1);
        assert_eq!(playlists[0].title, "The Sideload");
        assert_eq!(
            playlists[0].thumbnail.as_deref(),
            Some("https://i.ytimg.com/vi/x/hqdefault.jpg")
        );
        assert!(is_valid_playlist_id("PLcKP282Ii48tD7cQ3LVL8T552VJ7yrqGQ"));
        assert!(!is_valid_playlist_id("dQw4w9WgXcQ"));
        assert!(!is_valid_playlist_id("../etc/passwd"));
    }

    #[test]
    fn export_selector_matches_the_recommended_presets() {
        let regular = DownloadOptions {
            max_height: 1080,
            regular_height: 2160,
            ..Default::default()
        };
        let sel = export_format_selector(&regular);
        assert!(
            sel.starts_with(
                "bv*[height<=2160][aspect_ratio>1][vcodec^=avc1]+ba[acodec^=mp4a.40.2]/"
            ),
            "{sel}"
        );
        let shorts = DownloadOptions {
            max_height: 1080,
            shorts: true,
            shorts_height: 1920,
            ..Default::default()
        };
        let sel = export_format_selector(&shorts);
        assert!(
            sel.starts_with("bv*[height<=1920][aspect_ratio<1][vcodec^=avc1]"),
            "{sel}"
        );
        // No fps/colour filters: source frame rate and BT.709 pass through.
        assert!(!sel.contains("fps") && !sel.contains("color"));
    }

    #[cfg(unix)]
    #[test]
    fn silent_download_and_its_helpers_can_be_cancelled() {
        use super::DownloadOptions;
        use std::os::unix::fs::PermissionsExt;
        use std::sync::{atomic::AtomicBool, Arc};
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("veytune-cancel-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("yt-dlp");
        // Prints nothing while a child process keeps the pipes open.
        std::fs::write(&stub, "#!/bin/sh\nsleep 30 &\nwait\n").unwrap();
        std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ytdlp = super::YtDlp::with_executable(stub);
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(500));
            flag.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        let (events, _receiver) = std::sync::mpsc::channel();
        let start = Instant::now();
        let result = ytdlp.download(
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
            &dir,
            &DownloadOptions {
                max_height: 720,
                sponsorblock: false,
                ..Default::default()
            },
            1,
            &events,
            &cancel,
        );
        assert!(result.unwrap_err().to_string().contains("cancelled"));
        assert!(start.elapsed() < Duration::from_secs(5));
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod executable_tests {
    use super::default_executable;
    use std::path::PathBuf;

    #[test]
    fn own_copy_beats_packaged_beats_path() {
        let root = std::env::temp_dir().join(format!("veytune-exe-{}", std::process::id()));
        let packaged = root.join("packaged");
        let own = root.join(".local/bin/yt-dlp");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        let pick = || default_executable(Some(root.clone()), &packaged);
        assert_eq!(pick(), PathBuf::from("yt-dlp"));
        std::fs::write(&packaged, "").unwrap();
        assert_eq!(pick(), packaged);
        std::fs::write(&own, "").unwrap();
        assert_eq!(pick(), own);
        std::fs::remove_dir_all(&root).unwrap();
    }
}

#[cfg(all(test, unix))]
mod lifecycle_tests {
    use super::{DownloadOptions, YtDlp};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::{atomic::AtomicBool, Arc};
    use std::time::{Duration, Instant};

    fn stub(name: &str, script: &str) -> (std::path::PathBuf, YtDlp) {
        let dir = std::env::temp_dir().join(format!("veytune-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("yt-dlp");
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        (dir, YtDlp::with_executable(path))
    }

    #[test]
    fn a_helper_holding_the_pipes_does_not_hang_a_call() {
        let (dir, ytdlp) = stub("pipes", "sleep 30 &\necho 2026.01.01");
        let start = Instant::now();
        assert_eq!(ytdlp.version().unwrap(), "2026.01.01");
        assert!(start.elapsed() < Duration::from_secs(10));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Far more than a pipe holds, starting with bytes that are not UTF-8.
    #[test]
    fn unreadable_error_output_does_not_block_a_download() {
        let (dir, ytdlp) = stub(
            "stderr",
            r"printf '\377\376\n' >&2; head -c 300000 /dev/zero >&2; exit 0",
        );
        let cancel = Arc::new(AtomicBool::new(false));
        let watchdog = cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(8));
            watchdog.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        let (events, _receiver) = std::sync::mpsc::channel();
        let options = DownloadOptions {
            max_height: 720,
            sponsorblock: false,
            ..Default::default()
        };
        ytdlp
            .download(
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                &dir,
                &options,
                1,
                &events,
                &cancel,
            )
            .unwrap();
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Appends its arguments to `log`, then behaves as `then`.
    fn logging_stub(name: &str, then: &str) -> (std::path::PathBuf, YtDlp) {
        let dir = std::env::temp_dir().join(format!("veytune-{name}-{}", std::process::id()));
        let log = dir.join("log");
        let _ = std::fs::remove_file(&log);
        stub(name, &format!("echo \"$*\" >> {}\n{then}", log.display()))
    }

    fn calls(dir: &std::path::Path) -> Vec<String> {
        let log = std::fs::read_to_string(dir.join("log")).unwrap_or_default();
        log.lines().map(str::to_owned).collect()
    }

    #[test]
    fn one_extraction_serves_simultaneous_requests_without_player_js() {
        let (dir, ytdlp) = logging_stub(
            "single",
            r#"sleep 0.3
echo '{"id":"dQw4w9WgXcQ","title":"T"}'"#,
        );
        let url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        let never = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..10 {
                scope.spawn(|| ytdlp.video_info_with_cancel(url, &never).unwrap());
            }
        });
        ytdlp.video_info_with_cancel(url, &never).unwrap();
        let calls = calls(&dir);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert!(calls[0].contains("youtube:player_skip=js"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn several_category_pages_come_from_one_process() {
        let (dir, ytdlp) = logging_stub(
            "category",
            r#"echo '{"entries":[{"id":"aaaaaaaaaaa","title":"A"}]}'
echo '{"entries":[{"id":"aaaaaaaaaaa","title":"A"},{"id":"bbbbbbbbbbb","title":"B"}]}'"#,
        );
        assert_eq!(ytdlp.trending(24).unwrap().len(), 2);
        assert_eq!(ytdlp.music(24).unwrap().len(), 2);
        assert_eq!(calls(&dir).len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_played_video_is_downloaded_from_its_saved_extraction() {
        let (dir, ytdlp) = logging_stub("reuse", "echo '[download] 100%'");
        ytdlp.remember_extraction(
            "dQw4w9WgXcQ",
            r#"{"id":"dQw4w9WgXcQ","formats":[]}"#.to_owned(),
        );
        let (events, _received) = std::sync::mpsc::channel();
        ytdlp
            .download(
                "https://www.youtube.com/watch?v=dQw4w9WgXcQ",
                &dir,
                &DownloadOptions::default(),
                1,
                &events,
                &Arc::new(AtomicBool::new(false)),
            )
            .unwrap();
        let line = calls(&dir).remove(0);
        let mut words = line.split(' ').skip_while(|w| *w != "--load-info-json");
        let info = words.nth(1).expect("saved extraction was not used");
        assert!(!std::path::Path::new(info).exists(), "scratch file left");
        assert!(!line.contains("watch?v="));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The most stubs alive at once, from their "in"/"out" lines.
    fn most_at_once(dir: &std::path::Path) -> usize {
        let (mut now, mut most) = (0usize, 0);
        for line in std::fs::read_to_string(dir.join("seen")).unwrap().lines() {
            if line == "in" {
                now += 1;
                most = most.max(now);
            } else {
                now -= 1;
            }
        }
        most
    }

    fn counting_stub(name: &str) -> (std::path::PathBuf, YtDlp) {
        let dir = std::env::temp_dir().join(format!("veytune-{name}-{}", std::process::id()));
        let seen = dir.join("seen");
        let _ = std::fs::remove_file(&seen);
        stub(
            name,
            &format!(
                "echo in >> {seen}; sleep 0.05; echo out >> {seen}\necho '{{\"id\":\"dQw4w9WgXcQ\",\"title\":\"T\",\"entries\":[]}}'",
                seen = seen.display()
            ),
        )
    }

    #[test]
    fn different_videos_and_a_hundred_subscriptions_stay_bounded() {
        let (dir, ytdlp) = counting_stub("bounded");
        let never = AtomicBool::new(false);
        let limit = ytdlp.engine.gate.limit();
        std::thread::scope(|scope| {
            for i in 0..10 {
                let (ytdlp, never) = (&ytdlp, &never);
                scope.spawn(move || {
                    let url = format!("https://www.youtube.com/watch?v=dQw4w9WgX{i:02}");
                    ytdlp.video_info_with_cancel(&url, never).unwrap();
                });
            }
            for worker in 0..4 {
                let (ytdlp, never) = (&ytdlp, &never);
                scope.spawn(move || {
                    for i in 0..25 {
                        let id = format!("UC{:022}", worker * 25 + i);
                        ytdlp.channel_uploads(&id, never).unwrap();
                    }
                });
            }
        });
        let most = most_at_once(&dir);
        assert!(most <= limit, "{most} at once, limit {limit}");
        assert!(ytdlp.diagnostics().contains("refresh: runs=100"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn cancelling_an_extraction_also_stops_its_helpers() {
        let dir = std::env::temp_dir().join(format!("veytune-helpers-{}", std::process::id()));
        let pid_file = dir.join("helper");
        let _ = std::fs::remove_file(&pid_file);
        let (dir, ytdlp) = stub(
            "helpers",
            &format!("sleep 30 &\necho $! > {}\nwait", pid_file.display()),
        );
        let cancel = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let call = scope.spawn(|| {
                ytdlp.video_info_with_cancel("https://www.youtube.com/watch?v=dQw4w9WgXcQ", &cancel)
            });
            while std::fs::read_to_string(&pid_file).map_or(true, |s| !s.ends_with('\n')) {
                std::thread::sleep(Duration::from_millis(10));
            }
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(call.join().unwrap().is_err());
        });
        let pid = std::fs::read_to_string(&pid_file).unwrap();
        let stat = format!("/proc/{}/stat", pid.trim());
        let alive = || std::fs::read_to_string(&stat).is_ok_and(|s| !s.contains(") Z "));
        for _ in 0..100 {
            if !alive() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!alive(), "helper survived");
        assert!(ytdlp.diagnostics().contains("cancelled=1"));
        assert_eq!(ytdlp.engine.gate.load().running, 0);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_network_failure_is_reported_and_the_retry_works() {
        let dir = std::env::temp_dir().join(format!("veytune-retry-{}", std::process::id()));
        let flag = dir.join("failed-once");
        let _ = std::fs::remove_file(&flag);
        let (dir, ytdlp) = stub(
            "retry",
            &format!(
                "if [ ! -e {flag} ]; then : > {flag}; echo 'ERROR: unable to reach' >&2; exit 1; fi\necho '{{\"id\":\"dQw4w9WgXcQ\",\"title\":\"T\"}}'",
                flag = flag.display()
            ),
        );
        let url = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";
        let never = AtomicBool::new(false);
        assert!(ytdlp.video_info_with_cancel(url, &never).is_err());
        assert!(ytdlp.video_info_with_cancel(url, &never).is_ok());
        assert!(ytdlp
            .diagnostics()
            .contains("video info: runs=2 reused=0 failed=1"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
