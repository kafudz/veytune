//! Integrated mpv control over mpv's JSON IPC socket.
//!
//! The video surface is still mpv's own window (embedding via `--wid` only
//! works on X11 and is brittle under Wayland), but playback is *combined*
//! with this application: one persistent mpv process is spawned with
//! `--input-ipc-server`, reused for every subsequent play (`loadfile`), and
//! driven from an in-app control bar (play/pause, seek, position).
//! Position events feed watch-history progress recording — something the
//! old fire-and-forget external launch could not do.
//!
//! Threading: the mpv process is owned by the caller (for kill/wait). One
//! reader thread owns the read half and forwards parsed events over a
//! channel; one writer thread owns the write half and serialises commands
//! from a channel. The UI thread only touches channels.
//!
//! Unix only: mpv's Windows IPC uses named pipes, for which std has no
//! stable client. `connect` returns an error there and callers fall back
//! to launching mpv fire-and-forget.

use serde_json::{json, Value};
use std::{
    io::{BufRead, BufReader, Write},
    path::Path,
    sync::mpsc::{self, Receiver, Sender},
    thread,
};

#[derive(Debug, Clone)]
pub enum PlayerEvent {
    /// An observed property changed (`time-pos`, `duration`, `pause`, …).
    Property { name: String, value: Value },
    /// mpv began the file of this `loadfile` call (1 for the first).
    Started(u64),
    /// The current file is open and playable.
    Loaded,
    /// Playback reached the end of the current file.
    Ended,
    /// mpv could not play the file (extraction, network or format error).
    Failed(String),
    /// An error line from mpv's yt-dlp hook: why a video could not load.
    ExtractorError(String),
    /// yt-dlp's JSON for the file that was just loaded.
    Extraction(String),
    /// The IPC socket never became available.
    ConnectFailed,
    /// The IPC connection closed (mpv exited or was stopped).
    Disconnected,
}

/// Handle used by the UI thread. Dropping it closes the command channel,
/// which ends the writer thread; the reader ends when mpv closes the socket.
/// `join_threads` (used at shutdown) waits — bounded — for both to finish.
pub struct PlayerHandle {
    commands: Option<Sender<String>>,
    /// Connects, writes commands and owns the reader thread.
    io: Option<thread::JoinHandle<()>>,
}

impl PlayerHandle {
    /// Ask for yt-dlp's JSON of the loaded file (`PlayerEvent::Extraction`).
    pub fn request_extraction(&self) {
        self.send(extraction_request());
    }

    fn send(&self, line: String) {
        if let Some(sender) = &self.commands {
            let _ = sender.send(line);
        }
    }

    /// Close the command channel and join reader/writer threads, waiting
    /// at most `timeout` in total. Threads still running after the deadline
    /// are detached (process exit reaps them).
    pub fn join_threads(mut self, timeout: std::time::Duration) {
        self.commands = None;
        let deadline = std::time::Instant::now() + timeout;
        if let Some(handle) = self.io.take() {
            while !handle.is_finished() && std::time::Instant::now() < deadline {
                thread::sleep(std::time::Duration::from_millis(10));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }

    pub fn loadfile(&self, url: &str) {
        self.send(json!({"command": ["loadfile", url]}).to_string());
    }

    pub fn set_pause(&self, paused: bool) {
        self.send(set_property("pause", json!(paused)));
    }

    pub fn seek_absolute(&self, seconds: f64) {
        self.send(json!({"command": ["seek", seconds, "absolute"]}).to_string());
    }

    pub fn seek_relative(&self, seconds: f64) {
        self.send(json!({"command": ["seek", seconds, "relative"]}).to_string());
    }

    pub fn set_speed(&self, speed: f64) {
        self.send(set_property("speed", json!(speed)));
    }

    /// Show subtitle track `id`, or `None` to turn captions off.
    pub fn set_subtitle(&self, id: Option<i64>) {
        self.send(set_property("sid", id.map_or(json!("no"), |id| json!(id))));
    }

    /// Preferred caption language for the files loaded from now on.
    pub fn set_caption_language(&self, lang: &str) {
        self.send(set_property("slang", json!(lang)));
        let track = if lang.is_empty() { "no" } else { "auto" };
        self.send(set_property("sid", json!(track)));
    }

    pub fn set_loop(&self, on: bool) {
        self.send(set_property("loop", json!(if on { "inf" } else { "no" })));
    }

    pub fn set_fullscreen(&self, on: bool) {
        self.send(set_property("fullscreen", json!(on)));
    }

    /// Capture the current video frame (no OSD/subtitles) to `path`.
    pub fn screenshot_to_file(&self, path: &str) {
        self.send(json!({"command": ["screenshot-to-file", path, "video"]}).to_string());
    }

    pub fn quit(&self) {
        self.send(json!({"command": ["quit"]}).to_string());
    }
}

fn set_property(name: &str, value: Value) -> String {
    json!({"command": ["set_property", name, value]}).to_string()
}

fn observe_property(name: &str, id: u64) -> String {
    json!({"command": ["observe_property", id, name]}).to_string()
}

const EXTRACTION_REQUEST: u64 = 100;

/// Asks for the JSON of the video mpv just opened.
fn extraction_request() -> String {
    json!({
        "command": ["get_property", "user-data/mpv/ytdl/json-subprocess-result"],
        "request_id": EXTRACTION_REQUEST,
    })
    .to_string()
}

/// The line of `ytdl_hook`'s log that says why yt-dlp failed. Extraction
/// errors start with "ERROR:", rejected options with "yt-dlp: error:"; the
/// hook's summary after them says nothing more.
fn extractor_error(text: &str) -> Option<String> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("ERROR") || line.starts_with("yt-dlp: error:"))?;
    if line.contains("no such option") && line.contains("js-runtimes") {
        return Some(
            "yt-dlp is too old for Veytune. Update it (yt-dlp -U) or remove \
             the old copy in ~/.local/bin"
                .to_owned(),
        );
    }
    Some(line.chars().take(200).collect())
}

/// Parse one IPC JSON line into an event. Returns `None` for command
/// replies (`error`/`request_id` acknowledgements) and unrecognised lines.
pub fn parse_event_line(line: &str) -> Option<PlayerEvent> {
    let value: Value = serde_json::from_str(line).ok()?;
    if value.get("request_id").and_then(Value::as_u64) == Some(EXTRACTION_REQUEST) {
        // mpv 0.39+ keeps what its yt-dlp printed; older ones reply with
        // an error and no data.
        let json = value.get("data")?.get("stdout")?.as_str()?;
        return Some(PlayerEvent::Extraction(json.to_owned()));
    }
    match value.get("event")?.as_str()? {
        "property-change" => Some(PlayerEvent::Property {
            name: value.get("name")?.as_str()?.to_owned(),
            value: value.get("data")?.clone(),
        }),
        "log-message" => {
            if value.get("prefix")?.as_str()? != "ytdl_hook" {
                return None;
            }
            extractor_error(value.get("text")?.as_str()?).map(PlayerEvent::ExtractorError)
        }
        "start-file" => Some(PlayerEvent::Started(
            value.get("playlist_entry_id")?.as_u64()?,
        )),
        "file-loaded" => Some(PlayerEvent::Loaded),
        "end-file" => {
            // reason: eof | stop | quit | error | redirect
            match value.get("reason").and_then(Value::as_str) {
                Some("eof") => Some(PlayerEvent::Ended),
                Some("error") => Some(PlayerEvent::Failed(
                    value
                        .get("file_error")
                        .and_then(Value::as_str)
                        .unwrap_or("unknown error")
                        .chars()
                        .take(200)
                        .collect(),
                )),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Connect to a starting mpv's IPC socket, send `loadfile` and the property
/// observers. Returns at once: commands queue until the socket is up, and
/// `ConnectFailed` is reported if it never is.
#[cfg(unix)]
pub fn connect(
    ipc_path: &Path,
    initial_url: &str,
) -> anyhow::Result<(PlayerHandle, Receiver<PlayerEvent>)> {
    let (cmd_tx, cmd_rx) = mpsc::channel::<String>();
    let (event_tx, event_rx) = mpsc::channel::<PlayerEvent>();
    let path = ipc_path.to_owned();
    let io = thread::spawn(move || run_ipc(&path, cmd_rx, event_tx));
    let handle = PlayerHandle {
        commands: Some(cmd_tx),
        io: Some(io),
    };
    // Before loading, so no error is missed.
    handle.send(json!({"command": ["request_log_messages", "error"]}).to_string());
    handle.loadfile(initial_url);
    for (id, name) in [
        (1, "time-pos"),
        (2, "duration"),
        (3, "pause"),
        (4, "percent-pos"),
        (5, "fullscreen"),
        (6, "video-params"),
        (7, "eof-reached"),
        (8, "chapter-list"),
        (9, "track-list"),
        (10, "paused-for-cache"),
        (11, "hwdec-current"),
    ] {
        handle.send(observe_property(name, id));
    }
    Ok((handle, event_rx))
}

#[cfg(unix)]
fn run_ipc(path: &Path, commands: Receiver<String>, events: Sender<PlayerEvent>) {
    use std::os::unix::net::UnixStream;

    // mpv creates the socket shortly after launch; retry for up to 5 s.
    let streams = (0..100).find_map(|_| {
        let streams = UnixStream::connect(path).and_then(|s| Ok((s.try_clone()?, s)));
        if streams.is_err() {
            thread::sleep(std::time::Duration::from_millis(50));
        }
        streams.ok()
    });
    let Some((mut writer, stream)) = streams else {
        let _ = events.send(PlayerEvent::ConnectFailed);
        return;
    };

    // Reader thread: owns the read half, forwards parsed events.
    let reader = thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if let Some(event) = parse_event_line(line.trim()) {
                        if events.send(event).is_err() {
                            break;
                        }
                    }
                }
            }
        }
        let _ = events.send(PlayerEvent::Disconnected);
    });

    for line in commands {
        if writer.write_all(line.as_bytes()).is_err() || writer.write_all(b"\n").is_err() {
            break;
        }
        let _ = writer.flush();
    }
    // Ends the reader even if mpv is wedged and keeps its end open.
    let _ = writer.shutdown(std::net::Shutdown::Read);
    let _ = reader.join();
}

#[cfg(not(unix))]
pub fn connect(
    _ipc_path: &Path,
    _initial_url: &str,
) -> anyhow::Result<(PlayerHandle, Receiver<PlayerEvent>)> {
    anyhow::bail!("mpv IPC control is not available on this platform")
}

/// Whether keyboard focus is on our window, the video surface (also while
/// it floats as PiP) or one of their descendants. The key state polled from
/// X is global, so keys typed into other applications must be ignored.
#[cfg(all(unix, not(target_os = "macos")))]
fn focus_is_ours(
    conn: &impl x11rb::protocol::xproto::ConnectionExt,
    parent: u32,
    child: u32,
) -> bool {
    let Some(focus) = conn.get_input_focus().ok().and_then(|c| c.reply().ok()) else {
        return false;
    };
    let mut window = focus.focus;
    for _ in 0..16 {
        if window == parent || window == child {
            return true;
        }
        match conn.query_tree(window).ok().and_then(|c| c.reply().ok()) {
            Some(tree) if tree.parent != 0 => window = tree.parent,
            _ => break,
        }
    }
    false
}

/// An X11 child window of our top-level window, used as mpv's `--wid`
/// video surface so playback renders *inside* the app window (Watch page
/// player area) instead of a separate mpv window.
///
/// Works only under X11 (Wayland has no equivalent embedding). Creation
/// or display failures are reported as errors and callers fall back to
/// mpv's own window. Geometry is synced by the UI loop: `sync(Some(rect))`
/// maps+moves the child to the physical-pixel rect, `sync(None)` unmaps it.
/// Sidebar widths (logical points), shared by the UI layout and the
/// embed resize-replication thread — they must agree exactly or the
/// replicated player rect drifts during window drags.
pub const SIDEBAR_W_EXPANDED: f32 = 144.0;
pub const SIDEBAR_W_COLLAPSED: f32 = 48.0;

/// Logical layout basis for thread-side player rect replication.
#[derive(Clone, Copy)]
pub struct EmbedBasis {
    /// Player rect left minus sidebar width (constant across resizes).
    pub dx: f32,
    /// Player rect top (logical points; unaffected by width changes).
    pub top: f32,
    /// Pinned-player control strip height reserved below the video
    /// (logical points; 0 unless pinned under the header while scrolled).
    pub controls_inset: f32,
    /// Manual sidebar-collapsed preference at sync time.
    pub manual_collapsed: bool,
    /// Logical-to-physical scale (pixels per point) at sync time.
    pub ppp: f32,
    /// Actual content avail width (logical) at sync time.
    pub avail: f32,
    /// Sidebar width assumed at sync time (see `SIDEBAR_W_*`).
    pub sidebar_w: f32,
    /// Logical window width at sync time.
    pub logical_w: f32,
}

/// State shared between the UI thread (authoritative per-frame sync) and
/// the resize-listener thread (immediate tracking of parent resizes).
struct EmbedShared {
    basis: std::sync::Mutex<Option<EmbedBasis>>,
    /// Floating PiP geometry on the root window (x, y, w, h in root
    /// coordinates); updated by drags and size presets.
    pip_geom: std::sync::Mutex<Option<(i32, i32, u32, u32)>>,
    pip: std::sync::atomic::AtomicBool,
    mapped: std::sync::atomic::AtomicBool,
    alive: std::sync::atomic::AtomicBool,
    /// Embedded fullscreen is active (listener thread polls Esc).
    in_fullscreen: std::sync::atomic::AtomicBool,
    /// Esc pressed while fullscreen (consumed by the UI thread).
    exit_requested: std::sync::atomic::AtomicBool,
    /// 'q' pressed while PiP active (consumed by the UI thread).
    pip_close_requested: std::sync::atomic::AtomicBool,
    /// UI thread allows Q polling (false while a text field has focus,
    /// so typing "q" in search doesn't close PiP).
    q_poll_enabled: std::sync::atomic::AtomicBool,
    /// egui context (optional): woken via request_repaint on parent
    /// resizes so an exact frame sync follows the thread's approximate
    /// one immediately, even if the WM stalls frames during a drag.
    ctx: std::sync::Mutex<Option<eframe::egui::Context>>,
    /// Listener thread reconfigured the child behind sync's back; the
    /// next sync must reconfigure even if the requested rect is unchanged
    /// (otherwise the thread's approximate geometry persists forever).
    dirty: std::sync::atomic::AtomicBool,
}

pub struct X11Embed {
    conn: x11rb::rust_connection::RustConnection,
    child: u32,
    parent: u32,
    root: u32,
    screen_w: u16,
    screen_h: u16,
    mapped: bool,
    last_rect: Option<(i32, i32, u32, u32)>,
    /// Last rect we actually configured (post-clamp); compared against
    /// the child's real X geometry each sync to catch mpv-side resizes.
    last_applied: Option<(i32, i32, u32, u32)>,
    shared: std::sync::Arc<EmbedShared>,
    resize_thread: Option<std::thread::JoinHandle<()>>,
}

impl X11Embed {
    pub fn new(parent_window: u64) -> anyhow::Result<Self> {
        use anyhow::Context as _;
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;
        use x11rb::protocol::xproto::{CreateWindowAux, EventMask, Gravity, WindowClass};

        let (conn, screen_num) =
            x11rb::connect(None::<&str>).context("no X11 display for embedding")?;
        let (root, screen_w, screen_h) = {
            let setup = conn.setup();
            let screen = &setup.roots[screen_num];
            (screen.root, screen.width_in_pixels, screen.height_in_pixels)
        };
        let parent = parent_window as u32;
        let attrs = conn
            .get_window_attributes(parent)
            .context("could not read parent window attributes")?
            .reply()?;
        let geom = conn
            .get_geometry(parent)
            .context("could not read parent window geometry")?
            .reply()?;
        let child = conn.generate_id().context("could not allocate X11 id")?;
        // Reuse the parent's colormap (same visual) — simplest correct setup.
        let aux = CreateWindowAux::new()
            .background_pixel(0u32)
            // Keep the picture across a resize. By default X clears the
            // whole window to black each time, which blinks until mpv's
            // next frame.
            .bit_gravity(Gravity::NORTH_WEST)
            .colormap(attrs.colormap)
            .event_mask(EventMask::EXPOSURE);
        conn.create_window(
            geom.depth,
            child,
            parent,
            0,
            0,
            640,
            360,
            0,
            WindowClass::INPUT_OUTPUT,
            attrs.visual,
            &aux,
        )
        .context("could not create embed child window")?
        .check()?;
        conn.flush().context("could not flush X11 requests")?;
        let shared = std::sync::Arc::new(EmbedShared {
            basis: std::sync::Mutex::new(None),
            pip_geom: std::sync::Mutex::new(None),
            pip: std::sync::atomic::AtomicBool::new(false),
            mapped: std::sync::atomic::AtomicBool::new(false),
            alive: std::sync::atomic::AtomicBool::new(true),
            in_fullscreen: std::sync::atomic::AtomicBool::new(false),
            exit_requested: std::sync::atomic::AtomicBool::new(false),
            pip_close_requested: std::sync::atomic::AtomicBool::new(false),
            q_poll_enabled: std::sync::atomic::AtomicBool::new(false),
            ctx: std::sync::Mutex::new(None),
            dirty: std::sync::atomic::AtomicBool::new(false),
        });
        // Resize-tracking thread: egui only repaints on its own frames,
        // and some WMs deliver a stream of parent ConfigureNotify events
        // during an interactive drag without a matching frame each time.
        // Listening here reconfigures the mpv child at X-event speed so
        // it follows every intermediate window size; the UI thread's
        // per-frame sync then corrects any fractional approximation.
        // (Event masks are per-connection, so this cannot disturb
        // winit's own selection on the parent window.)
        let resize_thread = {
            let shared = std::sync::Arc::clone(&shared);
            std::thread::spawn(move || {
                use std::sync::atomic::Ordering::Relaxed;
                use x11rb::connection::Connection as _;
                use x11rb::protocol::xproto::ConfigureWindowAux;
                use x11rb::protocol::xproto::ConnectionExt as _;
                let Ok((conn, screen_num)) = x11rb::connect(None::<&str>) else {
                    return;
                };
                let (screen_w, screen_h, root) = {
                    let setup = conn.setup();
                    let screen = &setup.roots[screen_num];
                    (
                        screen.width_in_pixels as i32,
                        screen.height_in_pixels as i32,
                        screen.root,
                    )
                };
                let _ = conn.change_window_attributes(
                    parent,
                    &x11rb::protocol::xproto::ChangeWindowAttributesAux::new()
                        .event_mask(x11rb::protocol::xproto::EventMask::STRUCTURE_NOTIFY),
                );
                // Button events on the child itself drive PiP move/resize
                // drags (per-connection mask; mpv keeps its own).
                let _ = conn.flush();
                // Active PiP drag: move (grab offset) or corner-resize
                // (root start point + geometry at grab time).
                enum PipGrab {
                    Move {
                        dx: i32,
                        dy: i32,
                    },
                    Resize {
                        start_root: (i16, i16),
                        geom: (i32, i32, u32, u32),
                    },
                }
                let mut grab: Option<PipGrab> = None;
                // Keycode for Escape (keysym 0xff1b), for fullscreen exit
                // polling: in embedded fullscreen the mpv child window
                // holds keyboard focus, so egui never sees the keypress.
                // XQueryKeymap reports physical key state regardless of
                // focus, so the UI thread can still exit fullscreen.
                let esc_keycode: Option<u8> = (8u16..=255).find_map(|kc| {
                    let kc = kc as u8;
                    match conn.get_keyboard_mapping(kc, 1) {
                        Ok(cookie) => match cookie.reply() {
                            Ok(map) if map.keysyms.contains(&0xff1b) => Some(kc),
                            _ => None,
                        },
                        Err(_) => None,
                    }
                });
                let q_keycode: Option<u8> = (8u16..=255).find_map(|kc| {
                    let kc = kc as u8;
                    match conn.get_keyboard_mapping(kc, 1) {
                        Ok(cookie) => match cookie.reply() {
                            Ok(map) if map.keysyms.contains(&0x71) => Some(kc),
                            _ => None,
                        },
                        Err(_) => None,
                    }
                });
                let mut last_size: Option<(u16, u16)> = None;
                let mut poll_button_down = false;
                while shared.alive.load(Relaxed) {
                    if shared.in_fullscreen.load(Relaxed) && focus_is_ours(&conn, parent, child) {
                        if let Some(kc) = esc_keycode {
                            if let Ok(cookie) = conn.query_keymap() {
                                if let Ok(reply) = cookie.reply() {
                                    let byte = reply.keys[(kc / 8) as usize];
                                    if byte & (1 << (kc % 8)) != 0 {
                                        shared.exit_requested.store(true, Relaxed);
                                    }
                                }
                            }
                        }
                    }
                    // PiP drag by pointer polling: core button events may
                    // never reach the PiP window (mpv's VO input shape can
                    // exclude it entirely — verified: XQueryPointer reports
                    // root over the PiP area and xev sees no events there).
                    // QueryPointer reports physical pointer position and
                    // button state regardless of shapes, masks, focus, or
                    // grabs, so drags work everywhere.
                    if shared.pip.load(Relaxed)
                        && shared.q_poll_enabled.load(Relaxed)
                        && focus_is_ours(&conn, parent, child)
                    {
                        if let Some(kc) = q_keycode {
                            if let Ok(cookie) = conn.query_keymap() {
                                if let Ok(reply) = cookie.reply() {
                                    let byte = reply.keys[(kc / 8) as usize];
                                    if byte & (1 << (kc % 8)) != 0 {
                                        shared.pip_close_requested.store(true, Relaxed);
                                    }
                                }
                            }
                        }
                    }
                    if shared.pip.load(Relaxed) {
                        if let Ok(cookie) = conn.query_pointer(root) {
                            if let Ok(reply) = cookie.reply() {
                                let down = reply
                                    .mask
                                    .contains(x11rb::protocol::xproto::KeyButMask::BUTTON1);
                                let (rx, ry) = (reply.root_x as i32, reply.root_y as i32);
                                if down && !poll_button_down {
                                    let geom = match shared.pip_geom.lock() {
                                        Ok(g) => *g,
                                        Err(_) => None,
                                    };
                                    if let Some((gx, gy, gw, gh)) = geom {
                                        if rx >= gx
                                            && rx < gx + gw as i32
                                            && ry >= gy
                                            && ry < gy + gh as i32
                                        {
                                            grab = Some(
                                                if rx > gx + gw as i32 - 18
                                                    && ry > gy + gh as i32 - 18
                                                {
                                                    PipGrab::Resize {
                                                        start_root: (rx as i16, ry as i16),
                                                        geom: (gx, gy, gw, gh),
                                                    }
                                                } else {
                                                    PipGrab::Move {
                                                        dx: rx - gx,
                                                        dy: ry - gy,
                                                    }
                                                },
                                            );
                                        }
                                    }
                                } else if down {
                                    if let Some(g) = &grab {
                                        let geom = match shared.pip_geom.lock() {
                                            Ok(g2) => *g2,
                                            Err(_) => None,
                                        };
                                        if let Some((_, _, gw, gh)) = geom {
                                            let (nx, ny, nw, nh) = match g {
                                                PipGrab::Move { dx, dy } => (
                                                    (rx - dx)
                                                        .clamp(0, (screen_w - gw as i32).max(0)),
                                                    (ry - dy)
                                                        .clamp(0, (screen_h - gh as i32).max(0)),
                                                    gw,
                                                    gh,
                                                ),
                                                PipGrab::Resize { start_root, geom } => {
                                                    let (gx, gy, gw0, _) = *geom;
                                                    let nw = (gw0 as i32
                                                        + (rx - start_root.0 as i32))
                                                        .clamp(160, screen_w)
                                                        .max(160)
                                                        as u32;
                                                    let nh = (((nw as f32 * 9.0 / 16.0).round())
                                                        as u32)
                                                        .max(90);
                                                    (
                                                        gx.min((screen_w - nw as i32).max(0)),
                                                        gy.min((screen_h - nh as i32).max(0)),
                                                        nw,
                                                        nh,
                                                    )
                                                }
                                            };
                                            let aux = ConfigureWindowAux::new()
                                                .x(nx)
                                                .y(ny)
                                                .width(nw)
                                                .height(nh);
                                            let _ = conn.configure_window(child, &aux);
                                            let _ = conn.flush();
                                            shared.dirty.store(true, Relaxed);
                                            if let Ok(mut pg) = shared.pip_geom.lock() {
                                                *pg = Some((nx, ny, nw, nh));
                                            }
                                        }
                                    }
                                } else if poll_button_down {
                                    grab = None;
                                }
                                poll_button_down = down;
                            }
                        }
                    } else {
                        grab = None;
                        poll_button_down = false;
                    }
                    match conn.poll_for_event() {
                        Ok(Some(x11rb::protocol::Event::ConfigureNotify(ev)))
                            if ev.window == parent =>
                        {
                            let size = (ev.width, ev.height);
                            if last_size == Some(size) {
                                continue;
                            }
                            last_size = Some(size);
                            if let Ok(g) = shared.ctx.lock() {
                                if let Some(ctx) = &*g {
                                    ctx.request_repaint();
                                }
                            }
                            if shared.pip.load(Relaxed) || !shared.mapped.load(Relaxed) {
                                continue;
                            }
                            if shared.in_fullscreen.load(Relaxed) {
                                continue;
                            }
                            let basis = match shared.basis.lock() {
                                Ok(g) => *g,
                                Err(_) => None,
                            };
                            let Some(basis) = basis else {
                                continue;
                            };
                            if basis.ppp <= 0.0 {
                                continue;
                            }
                            // Replicate the Watch layout at the new width:
                            // sidebar collapses below 720 logical px,
                            // content stacks below 900px, height is
                            // width-derived (16:9). Vertical-only drags
                            // leave the rect unchanged (no stretch/leak).
                            let lw = size.0 as f32 / basis.ppp;
                            let collapsed = basis.manual_collapsed || lw < 720.0;
                            let sidebar_w = if collapsed {
                                SIDEBAR_W_COLLAPSED
                            } else {
                                SIDEBAR_W_EXPANDED
                            };
                            // Delta-exact from the measured sync-time avail:
                            // only the window-width and sidebar-mode deltas
                            // change it, so no assumed margin constants can
                            // drift the rect during drags.
                            let avail = (basis.avail + (lw - basis.logical_w)
                                - (sidebar_w - basis.sidebar_w))
                                .max(0.0);
                            let left_w = if avail < 900.0 { avail } else { avail * 0.67 };
                            let lx = sidebar_w + basis.dx;
                            let ly = basis.top;
                            // Subtract the pinned control strip when the
                            // basis was captured pinned, so drag-time
                            // replication doesn't cover the strip either
                            // (the UI thread's exact sync corrects the
                            // bottom clamp on the next frame regardless).
                            let lh = (left_w * 9.0 / 16.0 - basis.controls_inset).max(1.0);
                            // Same calibrated conversion as the capture
                            // site, then clamp inside the parent.
                            let x = ((lx * basis.ppp).round() as i32).clamp(0, size.0 as i32);
                            let y = ((ly * basis.ppp).round() as i32).clamp(0, size.1 as i32);
                            let right =
                                (((lx + left_w) * basis.ppp).round() as i32).min(size.0 as i32);
                            let bottom =
                                (((ly + lh) * basis.ppp).round() as i32).min(size.1 as i32);
                            let cw = ((right - x).max(0) as u32).max(1);
                            let ch = ((bottom - y).max(0) as u32).max(1);
                            let aux = ConfigureWindowAux::new().x(x).y(y).width(cw).height(ch);
                            let _ = conn.configure_window(child, &aux);
                            let _ = conn.flush();
                            shared.dirty.store(true, Relaxed);
                        }
                        Ok(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                        Err(_) => break,
                    }
                }
            })
            .into()
        };
        Ok(Self {
            conn,
            child,
            parent,
            root,
            screen_w,
            screen_h,
            mapped: false,
            last_rect: None,
            last_applied: None,
            shared,
            resize_thread,
        })
    }

    pub fn child_id(&self) -> u32 {
        self.child
    }

    /// Mark embedded-fullscreen active/inactive (enables Esc polling in
    /// the resize-listener thread, which works regardless of which
    /// window holds keyboard focus).
    pub fn set_fullscreen_active(&self, on: bool) {
        self.shared
            .in_fullscreen
            .store(on, std::sync::atomic::Ordering::Relaxed);
        if !on {
            self.shared
                .exit_requested
                .store(false, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Enable/disable 'q' polling (disabled while typing in a text field).
    pub fn set_q_poll_enabled(&self, on: bool) {
        self.shared
            .q_poll_enabled
            .store(on, std::sync::atomic::Ordering::Relaxed);
    }

    /// Consume a pending Q-close-PiP request from the listener thread.
    pub fn take_pip_close(&self) -> bool {
        self.shared
            .pip_close_requested
            .swap(false, std::sync::atomic::Ordering::Relaxed)
    }

    /// Consume a pending Esc-exit request from the listener thread.
    pub fn take_fullscreen_exit(&self) -> bool {
        self.shared
            .exit_requested
            .swap(false, std::sync::atomic::Ordering::Relaxed)
    }

    /// Store the logical layout basis used by the listener thread to
    /// replicate the player rect during window drags.
    pub fn set_basis(&self, basis: EmbedBasis) {
        if let Ok(mut g) = self.shared.basis.lock() {
            *g = Some(basis);
        }
    }

    /// Register the egui context so parent resizes can wake repaints.
    pub fn set_context(&self, ctx: eframe::egui::Context) {
        if let Ok(mut g) = self.shared.ctx.lock() {
            *g = Some(ctx);
        }
    }

    /// Give keyboard focus to the app (parent) window. Used when entering
    /// embedded fullscreen so egui keys (Esc) work when possible; the
    /// keymap poll covers the case where mpv keeps focus anyway.
    /// Current floating PiP width in physical pixels (320 default).
    pub fn pip_width(&self) -> u32 {
        match self.shared.pip_geom.lock() {
            Ok(g) => match *g {
                Some((_, _, w, _)) => w,
                None => 320,
            },
            Err(_) => 320,
        }
    }

    /// Resize the floating PiP window, keeping its bottom-right corner
    /// anchored and its 16:9 ratio. No-op unless PiP is active.
    pub fn set_pip_size(&self, width: u32) {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;
        if !self.shared.pip.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let geom = match self.shared.pip_geom.lock() {
            Ok(g) => *g,
            Err(_) => None,
        };
        let Some((gx, gy, gw, gh)) = geom else {
            return;
        };
        let nw = width.clamp(160, self.screen_w as u32).max(160);
        let nh = (((nw as f32 * 9.0 / 16.0).round()) as u32).max(90);
        let nx = (gx + gw as i32 - nw as i32).clamp(0, (self.screen_w as i32 - nw as i32).max(0));
        let ny = (gy + gh as i32 - nh as i32).clamp(0, (self.screen_h as i32 - nh as i32).max(0));
        let aux = x11rb::protocol::xproto::ConfigureWindowAux::new()
            .x(nx)
            .y(ny)
            .width(nw)
            .height(nh);
        let _ = self.conn.configure_window(self.child, &aux);
        let _ = self.conn.flush();
        if let Ok(mut g) = self.shared.pip_geom.lock() {
            *g = Some((nx, ny, nw, nh));
        }
    }

    pub fn focus_parent(&self) {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;
        let _ = self.conn.set_input_focus(
            x11rb::protocol::xproto::InputFocus::PARENT,
            self.parent,
            0u32,
        );
        let _ = self.conn.flush();
    }

    fn parent_size(&self) -> Option<(u32, u32)> {
        use x11rb::protocol::xproto::ConnectionExt as _;
        match self.conn.get_geometry(self.parent) {
            Ok(reply) => match reply.reply() {
                Ok(geom) => Some((geom.width as u32, geom.height as u32)),
                Err(_) => None,
            },
            Err(_) => None,
        }
    }

    /// Map/move to `rect` (physical pixels, relative to parent origin), or
    /// unmap when `None`. No-op when the requested state already applies.
    pub fn sync(&mut self, rect: Option<(i32, i32, u32, u32)>) {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConfigureWindowAux;
        use x11rb::protocol::xproto::ConnectionExt as _;
        match rect {
            Some((x, y, w, h)) if w > 0 && h > 0 => {
                // Force a configure on the unmapped->mapped transition even
                // if the rect is unchanged: mpv may not redraw into a
                // remapped window without a fresh ConfigureNotify.
                // mpv itself may resize its VO window (first load,
                // format change): verify actual child geometry against
                // what we last applied and reconfigure on any mismatch,
                // so such overlaps self-correct within a frame instead
                // of persisting while the requested rect is unchanged.
                let child_mismatch = self.mapped
                    && self.last_applied.is_some()
                    && match self.conn.get_geometry(self.child) {
                        Ok(reply) => match reply.reply() {
                            Ok(g) => {
                                Some((g.x as i32, g.y as i32, g.width as u32, g.height as u32))
                                    != self.last_applied
                            }
                            Err(_) => false,
                        },
                        Err(_) => false,
                    };
                if child_mismatch
                    || self
                        .shared
                        .dirty
                        .swap(false, std::sync::atomic::Ordering::Relaxed)
                    || !self.mapped
                    || self.last_rect != Some((x, y, w, h))
                {
                    self.last_rect = Some((x, y, w, h));
                    // Clamp to the parent's bounds before configuring:
                    // a stale/scrolled rect must never spill the video
                    // past the window's left/bottom edges (or over the
                    // toolbar/title below the player area).
                    let (cx, cy, cw, ch) = match self.parent_size() {
                        Some((pw, ph)) if pw > 0 && ph > 0 => {
                            let cx = x.clamp(0, pw as i32);
                            let cy = y.clamp(0, ph as i32);
                            let cw = w.min((pw as i32 - cx).max(0) as u32);
                            let ch = h.min((ph as i32 - cy).max(0) as u32);
                            (cx, cy, cw, ch)
                        }
                        _ => (x, y, w, h),
                    };
                    if cw > 0 && ch > 0 {
                        let aux = ConfigureWindowAux::new().x(cx).y(cy).width(cw).height(ch);
                        let _ = self.conn.configure_window(self.child, &aux);
                        self.last_applied = Some((cx, cy, cw, ch));
                    }
                }
                if !self.mapped && self.conn.map_window(self.child).is_ok() {
                    self.mapped = true;
                }
            }
            _ => {
                if self.mapped && self.conn.unmap_window(self.child).is_ok() {
                    self.mapped = false;
                }
            }
        }
        self.shared
            .mapped
            .store(self.mapped, std::sync::atomic::Ordering::Relaxed);
        let _ = self.conn.flush();
    }

    /// Picture-in-picture: reparent the child to the root window as a
    /// small floating override-redirect window (bottom-right), or back
    /// into the app window when `on` is false. While in PiP the caller
    /// must not `sync` geometry (the window is no longer ours to place).
    pub fn set_pip(&mut self, on: bool) {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;
        use x11rb::protocol::xproto::{ChangeWindowAttributesAux, ConfigureWindowAux};
        self.shared
            .pip
            .store(on, std::sync::atomic::Ordering::Relaxed);
        if on {
            let _ = self.conn.change_window_attributes(
                self.child,
                &ChangeWindowAttributesAux::new().override_redirect(Some(1u32)),
            );
            // Reuse the last PiP size (drag/preset) if there is one.
            let (w, h) = {
                let stored = match self.shared.pip_geom.lock() {
                    Ok(g) => *g,
                    Err(_) => None,
                };
                match stored {
                    Some((_, _, w, h)) if w >= 160 && h >= 90 => (w, h),
                    _ => (320, 180),
                }
            };
            let x = (self.screen_w as i32 - w as i32 - 20).max(0);
            let y = (self.screen_h as i32 - h as i32 - 40).max(0);
            let _ = self
                .conn
                .reparent_window(self.child, self.root, x as i16, y as i16);
            let aux = ConfigureWindowAux::new().width(w).height(h);
            let _ = self.conn.configure_window(self.child, &aux);
            let _ = self.conn.map_window(self.child);
            self.mapped = true;
            self.last_applied = None;
            if let Ok(mut g) = self.shared.pip_geom.lock() {
                *g = Some((x, y, w, h));
            }
        } else {
            let _ = self.conn.change_window_attributes(
                self.child,
                &ChangeWindowAttributesAux::new().override_redirect(Some(0u32)),
            );
            let _ = self.conn.reparent_window(self.child, self.parent, 0, 0);
            self.mapped = false;
            self.last_rect = None;
            self.last_applied = None;
        }
        let _ = self.conn.flush();
    }

    pub fn destroy(mut self) {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::ConnectionExt as _;
        self.shared
            .alive
            .store(false, std::sync::atomic::Ordering::Relaxed);
        if let Some(handle) = self.resize_thread.take() {
            let _ = handle.join();
        }
        let _ = self.conn.destroy_window(self.child);
        let _ = self.conn.flush();
        self.child = 0;
    }
}

/// Whether this machine needs the light settings: no graphics device to
/// decode on, or few CPU threads for when a codec falls back to software.
fn is_low_power(has_gpu: bool, threads: usize) -> bool {
    !has_gpu || threads <= 4
}

fn has_gpu() -> bool {
    // Only Linux exposes this; elsewhere assume there is one.
    !cfg!(target_os = "linux")
        || std::fs::read_dir("/dev/dri").is_ok_and(|devices| {
            devices
                .flatten()
                .any(|d| d.file_name().to_string_lossy().starts_with("renderD"))
        })
}

/// mpv performance arguments, chosen for this machine.
pub fn performance_args(embedded: bool) -> Vec<String> {
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get());
    args_for(is_low_power(has_gpu(), threads), embedded)
}

/// Options every player launch starts with. Only mpv options belong here:
/// mpv exits on one it does not know, and then nothing plays.
pub fn base_args(format: &str) -> Vec<String> {
    vec![
        "--no-config".to_owned(),
        "--ytdl=yes".to_owned(),
        // The same JavaScript runtime as our own yt-dlp calls. mpv does
        // not keep the order of separate options, and clearing the list
        // must come first: the second flag travels as the first's value.
        "--ytdl-raw-options-append=no-js-runtimes=--js-runtimes=quickjs".to_owned(),
        format!("--ytdl-format={format}"),
        "--title=Veytune".to_owned(),
        // Ride out a dropped connection instead of ending the video, and
        // give up on a silent one.
        "--network-timeout=30".to_owned(),
        "--stream-lavf-o-append=reconnect=1".to_owned(),
        "--stream-lavf-o-append=reconnect_streamed=1".to_owned(),
        "--stream-lavf-o-append=reconnect_delay_max=5".to_owned(),
    ]
}

/// What the caption key should select: `Some(None)` turns captions off,
/// `Some(Some(id))` turns a track on (the preferred language if there is
/// one), and `None` means the video has no tracks.
pub fn caption_toggle(tracks: &[SubTrack], preferred: &str) -> Option<Option<i64>> {
    if tracks.iter().any(|track| track.selected) {
        return Some(None);
    }
    tracks
        .iter()
        .find(|track| !preferred.is_empty() && track.lang.starts_with(preferred))
        .or_else(|| tracks.first())
        .map(|track| Some(track.id))
}

/// Hardware decoding always (VA-API first). Weaker machines also get cheap
/// scaling, software-decoder shortcuts (they do nothing while decoding in
/// hardware), frame dropping and a larger stream buffer.
///
/// Embedded mode always forces OpenGL VO: mpv's default Vulkan VO cannot
/// create a swapchain on the embedded child window.
fn args_for(low_power: bool, embedded: bool) -> Vec<String> {
    let mut args = vec!["--hwdec=vaapi,auto-safe".to_owned()];
    if low_power {
        args.extend(
            [
                "--vd-lavc-fast",
                "--vd-lavc-skiploopfilter=all",
                "--framedrop=vo",
                "--scale=bilinear",
                "--dscale=bilinear",
                "--cscale=bilinear",
                "--demuxer-max-bytes=256M",
            ]
            .map(str::to_owned),
        );
    }
    if embedded {
        args.push("--vo=gpu".to_owned());
        args.push("--gpu-api=opengl".to_owned());
    }
    args
}

/// mpv subtitle language preference arg (`--sub-lang=<lang>`), empty when
/// no preference is set (mpv then picks its default track).
pub fn caption_args(lang: &str) -> Vec<String> {
    let lang = lang.trim();
    if lang.is_empty() {
        Vec::new()
    } else {
        vec![format!("--slang={lang}")]
    }
}

/// Extra yt-dlp options that add YouTube's auto-generated captions in the
/// spoken language (`xx-orig`), plus the preferred language if set.
pub fn auto_caption_args(lang: &str) -> Vec<String> {
    let lang = lang.trim();
    let mut langs = ".*-orig".to_owned();
    if !lang.is_empty() {
        langs = format!("{langs},{lang}");
    }
    [
        "write-subs=".to_owned(),
        "write-auto-subs=".to_owned(),
        format!("sub-langs={langs}"),
    ]
    .iter()
    .map(|option| format!("--ytdl-raw-options-append={option}"))
    .collect()
}

#[derive(Debug, PartialEq)]
pub struct SubTrack {
    pub id: i64,
    pub lang: String,
    pub selected: bool,
}

/// The subtitle entries of mpv's `track-list` property.
pub fn subtitle_tracks(value: &Value) -> Vec<SubTrack> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter(|track| track.get("type").and_then(Value::as_str) == Some("sub"))
        .filter_map(|track| {
            let id = track.get("id")?.as_i64()?;
            let text = |key| track.get(key).and_then(Value::as_str);
            Some(SubTrack {
                id,
                lang: text("lang")
                    .or_else(|| text("title"))
                    .map_or_else(|| format!("Track {id}"), str::to_owned),
                selected: track.get("selected").and_then(Value::as_bool) == Some(true),
            })
        })
        .collect()
}

/// Format seconds as `m:ss` or `h:mm:ss` for the player bar.
pub fn format_time(seconds: f64) -> String {
    if !seconds.is_finite() || seconds < 0.0 {
        return "0:00".to_owned();
    }
    let total = seconds.round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rejected_option_is_reported_as_an_old_yt_dlp() {
        let event = parse_event_line(
            r#"{"event":"log-message","prefix":"ytdl_hook","level":"error","text":"yt-dlp: error: no such option: --no-js-runtimes \n"}"#,
        );
        assert!(matches!(event, Some(PlayerEvent::ExtractorError(t)) if t.contains("too old")));
        assert_eq!(
            extractor_error("Usage: yt-dlp [OPTIONS] URL [URL...]"),
            None
        );
        assert_eq!(
            extractor_error("WARNING: x\nERROR: private video").as_deref(),
            Some("ERROR: private video")
        );
    }

    #[test]
    fn mpvs_extraction_reply_is_passed_on() {
        let reply = r#"{"data":{"status":0,"stdout":"{}"},"request_id":100,"error":"success"}"#;
        assert!(matches!(
            parse_event_line(reply),
            Some(PlayerEvent::Extraction(json)) if json == "{}"
        ));
        let old_mpv = r#"{"request_id":100,"error":"property not found"}"#;
        assert!(parse_event_line(old_mpv).is_none());
    }

    #[test]
    fn parses_property_and_end_events() {
        let ev =
            parse_event_line(r#"{"event":"property-change","id":1,"name":"time-pos","data":12.5}"#);
        assert!(matches!(ev, Some(PlayerEvent::Property { ref name, .. }) if name == "time-pos"));
        let end = parse_event_line(r#"{"event":"end-file","reason":"eof"}"#);
        assert!(matches!(end, Some(PlayerEvent::Ended)));
        // stop/quit end-file and command replies are not Ended.
        assert!(parse_event_line(r#"{"event":"end-file","reason":"quit"}"#).is_none());
        assert!(parse_event_line(r#"{"request_id":0,"error":"success"}"#).is_none());
        assert!(parse_event_line("not json").is_none());
    }

    #[test]
    fn performance_is_chosen_from_the_machine() {
        use super::{args_for, is_low_power};
        assert!(is_low_power(false, 16));
        assert!(is_low_power(true, 4));
        assert!(!is_low_power(true, 8));
        assert_eq!(args_for(false, false), ["--hwdec=vaapi,auto-safe"]);
        assert!(args_for(true, false).contains(&"--framedrop=vo".to_owned()));
        assert!(args_for(false, true).contains(&"--gpu-api=opengl".to_owned()));
    }

    #[test]
    fn subtitle_tracks_are_read_from_the_track_list() {
        use super::{auto_caption_args, subtitle_tracks, SubTrack};
        let list = serde_json::json!([
            {"type": "video", "id": 1},
            {"type": "sub", "id": 2, "lang": "en-orig", "selected": true},
            {"type": "sub", "id": 3}
        ]);
        let track = |id, lang: &str, selected| SubTrack {
            id,
            lang: lang.into(),
            selected,
        };
        assert_eq!(
            subtitle_tracks(&list),
            [track(2, "en-orig", true), track(3, "Track 3", false)]
        );
        assert!(auto_caption_args("de")
            .contains(&"--ytdl-raw-options-append=sub-langs=.*-orig,de".to_owned()));
    }

    #[test]
    fn caption_args_empty_unless_language_set() {
        assert!(caption_args("").is_empty());
        assert!(caption_args("  ").is_empty());
        assert_eq!(caption_args("en"), ["--slang=en"]);
        assert_eq!(caption_args(" de "), ["--slang=de"]);
    }

    /// Asks the installed mpv; skipped on machines without it.
    #[test]
    fn mpv_accepts_every_launch_option() {
        let mut args = base_args("best");
        args.extend(caption_args("de"));
        args.extend(auto_caption_args("de"));
        args.extend(args_for(true, true));
        let Ok(output) = std::process::Command::new("mpv")
            .args(&args)
            .arg("--version")
            .output()
        else {
            return;
        };
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
    }

    #[test]
    fn only_extractor_errors_are_read_from_the_log() {
        let line = |prefix: &str, text: &str| {
            json!({"event": "log-message", "prefix": prefix, "level": "error", "text": text})
                .to_string()
        };
        assert!(matches!(
            parse_event_line(&line("ytdl_hook", "ERROR: [youtube] x: Sign in\n")),
            Some(PlayerEvent::ExtractorError(text)) if text == "ERROR: [youtube] x: Sign in"
        ));
        assert!(parse_event_line(&line("ytdl_hook", "youtube-dl failed")).is_none());
        assert!(parse_event_line(&line("cplayer", "ERROR: other")).is_none());
    }

    #[test]
    fn caption_key_turns_captions_off_and_back_on() {
        let track = |id, lang: &str, selected| SubTrack {
            id,
            lang: lang.to_owned(),
            selected,
        };
        let off = [track(1, "de", false), track(2, "en-orig", false)];
        assert_eq!(caption_toggle(&off, "en"), Some(Some(2)));
        assert_eq!(caption_toggle(&off, ""), Some(Some(1)));
        assert_eq!(caption_toggle(&[track(1, "de", true)], "en"), Some(None));
        assert_eq!(caption_toggle(&[], "en"), None);
    }

    #[test]
    fn command_builders_serialise_expected_json() {
        assert_eq!(
            set_property("pause", json!(true)),
            r#"{"command":["set_property","pause",true]}"#
        );
        assert_eq!(
            observe_property("time-pos", 1),
            r#"{"command":["observe_property",1,"time-pos"]}"#
        );
        assert_eq!(format_time(65.0), "1:05");
        assert_eq!(format_time(3661.0), "1:01:01");
        assert_eq!(format_time(-3.0), "0:00");
    }

    /// End-to-end over a real socket with a fake mpv: server reads the
    /// loadfile + observers, replies with property events; client commands
    /// arrive at the server verbatim.
    #[cfg(unix)]
    #[test]
    fn ipc_roundtrip_with_fake_mpv_server() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        let dir = std::env::temp_dir().join(format!("veytune-player-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("mpv.sock");
        let _ = std::fs::remove_file(&sock);

        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let server_done = Arc::new(AtomicBool::new(false));
        let server_done2 = server_done.clone();
        let server_thread = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            use std::io::BufRead as _;
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut received: Vec<String> = Vec::new();
            // log request + loadfile + 11 observers, then one client command.
            let mut line = String::new();
            for _ in 0..14 {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 {
                    break;
                }
                received.push(line.trim().to_owned());
            }
            stream
                .write_all(b"{\"event\":\"property-change\",\"id\":2,\"name\":\"duration\",\"data\":212.0}\n")
                .unwrap();
            stream
                .write_all(b"{\"event\":\"property-change\",\"id\":1,\"name\":\"time-pos\",\"data\":5.0}\n")
                .unwrap();
            server_done2.store(true, Ordering::Relaxed);
            // Return (closing the socket) rather than blocking on a read:
            // the client's reader thread holds its half open, so waiting
            // for client EOF here would deadlock.
            received
        });

        let (handle, events) =
            connect(&sock, "https://www.youtube.com/watch?v=dQw4w9WgXcQ").unwrap();
        handle.set_pause(true);

        let mut saw_duration = false;
        let mut saw_position = false;
        for _ in 0..10 {
            match events.recv_timeout(std::time::Duration::from_secs(2)) {
                Ok(PlayerEvent::Property { name, value }) if name == "duration" => {
                    assert_eq!(value, json!(212.0));
                    saw_duration = true;
                }
                Ok(PlayerEvent::Property { name, .. }) if name == "time-pos" => {
                    saw_position = true;
                }
                Ok(_) => {}
                Err(_) => break,
            }
            if saw_duration && saw_position {
                break;
            }
        }
        assert!(saw_duration && saw_position, "missing property events");

        // Drop the client first so the server's blocking read sees EOF
        // and the thread can finish (joining before this deadlocks).
        drop(handle);
        let received = server_thread.join().unwrap();
        assert!(
            received.iter().any(|l| l.contains("loadfile")),
            "{received:?}"
        );
        assert!(
            received.iter().any(|l| l.contains("observe_property")),
            "{received:?}"
        );
        assert!(
            received
                .iter()
                .any(|l| l.contains("\"set_property\",\"pause\",true")),
            "{received:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_start_and_load_events_are_reported() {
        assert!(matches!(
            parse_event_line(r#"{"event":"start-file","playlist_entry_id":2}"#),
            Some(PlayerEvent::Started(2))
        ));
        assert!(matches!(
            parse_event_line(r#"{"event":"file-loaded"}"#),
            Some(PlayerEvent::Loaded)
        ));
    }

    #[test]
    #[cfg(all(unix, not(target_os = "macos")))]
    #[ignore = "needs an X server"]
    fn resizing_the_video_surface_keeps_its_picture() {
        use x11rb::connection::Connection as _;
        use x11rb::protocol::xproto::*;
        let (conn, screen) = x11rb::connect(None).unwrap();
        let screen = &conn.setup().roots[screen];
        let parent = conn.generate_id().unwrap();
        let values = CreateWindowAux::new();
        conn.create_window(
            screen.root_depth,
            parent,
            screen.root,
            0,
            0,
            900,
            600,
            0,
            WindowClass::INPUT_OUTPUT,
            screen.root_visual,
            &values,
        )
        .unwrap();
        conn.map_window(parent).unwrap().check().unwrap();
        let mut embed = X11Embed::new(u64::from(parent)).unwrap();
        embed.sync(Some((0, 0, 320, 180)));
        let child = embed.child_id();
        let gc = conn.generate_id().unwrap();
        conn.create_gc(
            gc,
            child,
            &CreateGCAux::new().foreground(screen.white_pixel),
        )
        .unwrap();
        let whole = Rectangle {
            x: 0,
            y: 0,
            width: 320,
            height: 180,
        };
        conn.poly_fill_rectangle(child, gc, &[whole])
            .unwrap()
            .check()
            .unwrap();
        embed.sync(Some((0, 0, 400, 220)));
        // A round trip on the embed's own connection, so the resize is done.
        embed.conn.get_input_focus().unwrap().reply().unwrap();
        let pixel = conn
            .get_image(ImageFormat::Z_PIXMAP, child, 10, 10, 1, 1, u32::MAX)
            .unwrap()
            .reply()
            .unwrap();
        assert_ne!(pixel.data[..3], [0, 0, 0], "the picture was cleared");
    }
}
