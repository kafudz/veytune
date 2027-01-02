//! Playback: mpv spawn/control, player bars (in-flow and pinned),
//! quality application, screenshots, PiP exit.

use super::*;
use crate::playstate::Phase;

/// Player-toolbar icons from the bundled Nerd Font (FontAwesome
/// codepoints, same set as the sidebar): play/pause/stop, seek-back /
/// seek-forward (with the 10s suffix in the label), loop, fullscreen
/// expand/compress, picture-in-picture, and camera.
const ICON_PLAY: &str = "\u{f04b}";
const ICON_PAUSE: &str = "\u{f04c}";
const ICON_STOP: &str = "\u{f04d}";
const ICON_BACKWARD: &str = "\u{f04a}";
const ICON_FORWARD: &str = "\u{f051}";
const ICON_LOOP: &str = "\u{f01e}";
const ICON_EXPAND: &str = "\u{f065}";
const ICON_COMPRESS: &str = "\u{f066}";
const ICON_PIP: &str = "\u{f03e}";
const ICON_CAMERA: &str = "\u{f030}";

/// Whether a video gets the Shorts export/playback preset (vertical)
/// rather than the regular-video one.
fn is_short_video(video: &Video) -> bool {
    video.is_short || video.url.contains("/shorts/")
}

/// Quality-menu choices: persisted `quality_override` value → button label.
const QUALITY_CHOICES: [(&str, &str); 9] = [
    ("auto", "Auto"),
    ("2160", "2160p"),
    ("1440", "1440p"),
    ("1080", "1080p"),
    ("720", "720p"),
    ("480", "480p"),
    ("360", "360p"),
    ("240", "240p"),
    ("audio", "Audio"),
];

impl VeytuneApp {
    /// Toolbar button label for the current quality cap: the menu
    /// toggle reads `HD` on Auto, else the cap itself (e.g. `1080p`).
    pub(super) fn quality_button_label(quality_override: &str) -> String {
        match quality_override {
            "auto" => "HD".to_owned(),
            "audio" => "audio".to_owned(),
            v => format!("{v}p"),
        }
    }

    /// What the player is waiting for, or else the resolution
    /// (`1920×1080`) once mpv reports it.
    fn resolution_label(session: &PlayerSession) -> Option<String> {
        match crate::playstate::phase(session.loaded, session.paused, session.buffering) {
            Phase::Loading => Some("Loading…".to_owned()),
            Phase::Buffering => Some("Buffering…".to_owned()),
            Phase::Playing | Phase::Paused => (session.video_w > 0 && session.video_h > 0)
                .then(|| format!("{}×{}", session.video_w, session.video_h)),
        }
    }

    fn decoder_hint(session: &PlayerSession) -> String {
        match session.hwdec.as_str() {
            "" => "Decoding in software".to_owned(),
            method => format!("Hardware decoding: {method}"),
        }
    }

    /// Persist the current player's position for its video (if any).
    pub(super) fn save_player_progress(&mut self) {
        if let Some(session) = &self.player {
            if session.position > 0.0 {
                let (video_id, position) = (session.video_id.clone(), session.position);
                if self.library.update_watch_progress(&video_id, position) {
                    self.save_library_best_effort();
                }
            }
        }
        if let Some(session) = &mut self.player {
            session.last_saved_progress = session.position;
        }
    }

    pub(super) fn clear_embed(&mut self) {
        if let Some(embed) = self.embed.take() {
            embed.destroy();
        }
        self.pip = false;
        self.video_rect = None;
    }

    /// Stop the integrated mpv session: save progress, quit mpv, join its
    /// IPC threads (bounded), reap the process via the worker registry,
    /// and only then destroy the embed child window. Destroying the X11
    /// surface first leaves mpv stuck in X teardown and orphaned.
    pub(super) fn stop_player(&mut self) {
        self.end_session();
        self.clear_embed();
    }

    /// Stop mpv but keep the video surface, and with it PiP and
    /// fullscreen, for a player that is about to take over.
    fn end_session(&mut self) {
        self.save_player_progress();
        if let Some(session) = self.player.take() {
            let PlayerSession {
                handle,
                mut child,
                ipc,
                ..
            } = session;
            handle.quit();
            handle.join_threads(std::time::Duration::from_secs(2));
            // mpv can wedge in X teardown if its window dies mid-quit;
            // escalate to SIGKILL so shutdown never orpans it.
            if matches!(child.try_wait(), Ok(None)) {
                let _ = child.kill();
            }
            self.workers.spawn_reaper(move || {
                let _ = child.wait();
            });
            if let Some(ipc) = ipc {
                let _ = std::fs::remove_file(ipc);
            }
        }
    }

    /// Replace mpv and carry on from `position` as the user left it.
    fn restart_player(&mut self, position: f64) {
        let Some(session) = &self.player else {
            return;
        };
        let video = session.video.clone();
        let (paused, speed, loop_on, fullscreen) = (
            session.paused,
            session.speed,
            session.loop_on,
            session.fullscreen,
        );
        // Before the tracks are listed there is nothing new to remember.
        let captions = if session.subtitles.is_empty() {
            session.restore_captions.clone()
        } else {
            Some(
                session
                    .subtitles
                    .iter()
                    .find(|track| track.selected)
                    .map(|track| track.lang.clone()),
            )
        };
        self.end_session();
        self.pending_seek = position;
        self.play_video(&video);
        let Some(session) = &mut self.player else {
            self.pending_seek = 0.0;
            self.pending_client_fallback = false;
            self.clear_embed();
            return;
        };
        session.paused = paused;
        session.speed = speed;
        session.loop_on = loop_on;
        session.fullscreen = fullscreen;
        session.restore_captions = captions;
        session.handle.set_pause(paused);
        session.handle.set_speed(speed);
        session.handle.set_loop(loop_on);
        if fullscreen {
            session.handle.set_fullscreen(true);
        }
    }

    /// One-shot bot-wall retry: respawn mpv with the mweb/web fallback
    /// clients (spawn-time option, so a restart is required), keeping
    /// the position. The new session is marked so it never loops.
    pub(super) fn restart_with_fallback_client(&mut self) {
        let Some(session) = &self.player else {
            return;
        };
        let position = session.position.max(session.seek_on_load);
        self.pending_client_fallback = true;
        self.restart_player(position);
        if self.player.is_some() {
            self.notify("Retrying with an alternate YouTube client…".to_owned());
        }
    }

    /// Restart after a crash or a lost connection, a limited number of
    /// times; after that the user decides.
    pub(super) fn recover_playback(&mut self, reason: &str) {
        let Some(session) = &self.player else {
            return;
        };
        let position = session.position.max(session.seek_on_load);
        if self.recovery.allow(&session.video_id, position) {
            self.restart_player(position);
            if self.player.is_some() {
                self.notify(format!("{reason}. Resuming…"));
            }
        } else {
            self.fail_playback(reason);
        }
    }

    /// Stop after mpv reported a failure and offer to try again.
    pub(super) fn fail_playback(&mut self, reason: &str) {
        let retry = self.player.as_ref().map(|session| {
            let position = session.position.max(session.seek_on_load);
            (session.video.clone(), position)
        });
        self.stop_player();
        self.retry = retry;
        self.error_message = Some(format!("Playback failed: {reason}"));
    }

    /// Change the playback quality preference and restart the current
    /// video at the chosen format (position preserved via `pending_seek`).
    /// Restart the current video (position preserved) so spawn-time mpv
    /// options, such as the quality format, take effect.
    pub(super) fn restart_current_playback(&mut self) {
        let Some(session) = &self.player else {
            return;
        };
        let position = session.position.max(session.seek_on_load);
        self.restart_player(position);
        self.status_message = format!("Restarted at {}", crate::player::format_time(position));
    }

    /// Switch captions now and remember the language for later videos.
    fn apply_captions(&mut self, pick: CcPick) {
        let language = match pick {
            CcPick::Auto => {
                self.auto_captions = true;
                if let Some(session) = &mut self.player {
                    // The new track is the point; do not restore the old.
                    session.subtitles.clear();
                    session.restore_captions = None;
                }
                self.restart_current_playback();
                return;
            }
            CcPick::Off => {
                self.auto_captions = false;
                if let Some(session) = &mut self.player {
                    session.pick_auto = false;
                    session.handle.set_caption_language("");
                }
                String::new()
            }
            CcPick::Track(id, lang) => {
                let language = lang.trim_end_matches("-orig").to_owned();
                if let Some(session) = &self.player {
                    session.handle.set_subtitle(Some(id));
                }
                language
            }
        };
        self.settings.caption_lang = language;
        if let Err(error) = storage::save_settings(&self.settings) {
            self.error_message = Some(error.to_string());
        }
    }

    pub(super) fn apply_quality(&mut self, quality: String) {
        self.settings.quality_override = quality;
        if let Err(error) = storage::save_settings(&self.settings) {
            eprintln!("veytune: could not save quality preference: {error}");
        }
        self.restart_current_playback();
    }

    pub(super) fn play_video(&mut self, video: &Video) {
        self.retry = None;
        let url = video.display_url();
        if let Err(error) = crate::ytdlp::validate_youtube_url(&url) {
            self.error_message = Some(error.to_string());
            return;
        }

        // Reuse the running integrated mpv: load the new file into it.
        if self.player.is_some() {
            // Re-opening the video that is already playing (e.g. returning
            // to the Watch page after browsing elsewhere) must not restart
            // it — just resume.
            if self.player.as_ref().is_some_and(|s| s.video_id == video.id) {
                if let Some(session) = &mut self.player {
                    session.handle.set_pause(false);
                }
                self.status_message = format!("Playing {}", video.title);
                self.error_message = None;
                return;
            }
            // Switching between regular and Shorts changes the preset
            // format, which is a spawn-time mpv option: respawn instead
            // of loadfile so playback matches the download preset.
            if self
                .player
                .as_ref()
                .is_some_and(|s| is_short_video(&s.video) != is_short_video(video))
            {
                self.save_player_progress();
                self.end_session();
            } else {
                self.save_player_progress();
                if let Some(session) = &mut self.player {
                    session.handle.loadfile(&url);
                    session.handle.set_pause(false);
                    session.video = video.clone();
                    session.loads += 1;
                    session.loaded = false;
                    session.buffering = false;
                    session.live = false;
                    session.paused = false;
                    session.restore_captions = None;
                    session.video_id = video.id.clone();
                    session.title = video.title.clone();
                    session.position = 0.0;
                    session.duration = 0.0;
                    session.ended = false;
                    session.video_w = 0;
                    session.video_h = 0;
                    session.seek_on_load = std::mem::take(&mut self.pending_seek);
                    session.chapters.clear();
                    session.extractor_error = None;
                    // The running mpv keeps its spawn-time clients; a new
                    // video starts the bot-wall fallback story afresh.
                    session.client_fallback = false;
                    self.pending_client_fallback = false;
                    session.subtitles.clear();
                    session.pick_auto = self.auto_captions;
                    // A track number picked before would mean another language.
                    session
                        .handle
                        .set_caption_language(&self.settings.caption_lang);
                    session.handle.set_speed(1.0);
                    session.speed = 1.0;
                    session.last_saved_progress = 0.0;
                }
                self.status_message = format!("Playing {}", video.title);
                self.error_message = None;
                self.record_history(video);
                return;
            }
        }

        let client_fallback = std::mem::take(&mut self.pending_client_fallback);
        let mut command = Command::new("mpv");
        for arg in crate::player::base_args_with_client(
            &crate::ytdlp::playback_format(
                &self.settings.quality_override,
                self.settings.max_height,
                is_short_video(video),
                self.settings.download_regular_height,
                self.settings.download_shorts_height,
            ),
            client_fallback,
        ) {
            command.arg(arg);
        }
        for arg in crate::player::caption_args(&self.settings.caption_lang) {
            command.arg(arg);
        }
        // Embedded video surface (X11): create/reuse the child window and
        // hand it to mpv via --wid so playback renders inside our window.
        // Any failure falls back to mpv's own window (previous behaviour).
        let wid = match self.x11_parent {
            Some(_) if self.embed.is_some() => self.embed.as_ref().map(|e| e.child_id()),
            Some(parent) if !self.embed_failed => match crate::player::X11Embed::new(parent) {
                Ok(embed) => {
                    embed.set_context(self.egui_ctx.clone());
                    let id = embed.child_id();
                    self.embed = Some(embed);
                    Some(id)
                }
                Err(error) => {
                    self.embed_failed = true;
                    eprintln!("veytune: X11 embed unavailable ({error}); using mpv window");
                    None
                }
            },
            _ => None,
        };
        match wid {
            Some(id) => {
                command.arg(format!("--wid={id}"));
                // Keep keyboard focus with the app window (egui Esc
                // exits embedded fullscreen; mpv would otherwise grab
                // keys on its VO window).
                command.arg("--input-vo-keyboard=no");
            }
            None => {
                command.arg("--force-window=yes");
            }
        }
        if self.auto_captions {
            for arg in crate::player::auto_caption_args(&self.settings.caption_lang) {
                command.arg(arg);
            }
        }
        command.arg("--screenshot-format=png");
        for arg in crate::player::performance_args(wid.is_some()) {
            command.arg(arg);
        }
        // IPC socket for integrated control (Unix; see player module).
        #[cfg(unix)]
        let ipc_path = {
            self.mpv_counter = self.mpv_counter.wrapping_add(1);
            // Private per-user runtime dir (0700 subdir): a predictable
            // /tmp socket name could be pre-bound by another local
            // user to take over playback control. With no runtime dir
            // we refuse the socket entirely — playback falls back to
            // the external-window launch below without IPC control.
            let path = storage::private_runtime_dir().map(|base| {
                let path = base.join(format!(
                    "veytune-mpv-{}-{}.sock",
                    std::process::id(),
                    self.mpv_counter
                ));
                let _ = std::fs::remove_file(&path);
                path
            });
            if let Some(path) = &path {
                command
                    .arg(format!("--input-ipc-server={}", path.display()))
                    .arg("--keep-open=yes");
            }
            path
        };
        #[cfg(not(unix))]
        let ipc_path: Option<PathBuf> = None;
        // Only pass an explicit yt-dlp path for a non-PATH executable.
        // mpv parses this option value itself and embedded `=`/`,`/spaces
        // in a path corrupt it; a bare `yt-dlp` is found via PATH anyway.
        if !self.ytdlp.is_bare_name() {
            command.arg(format!(
                "--script-opts=ytdl_hook-ytdl_path={}",
                self.ytdlp.executable().to_string_lossy()
            ));
        }
        // SIGKILL (not TERM) for mpv: an embedded mpv whose X window dies
        // with us can wedge in teardown ignoring SIGTERM; SIGKILL cannot
        // be blocked. Graceful quit still runs first on the normal path.
        crate::ytdlp::set_pdeathsig_with_signal(&mut command, libc::SIGKILL);
        // With a control socket the URL is sent once, over IPC, so no event
        // is missed; `--idle=once` makes mpv wait for it.
        if ipc_path.is_some() {
            command.arg("--idle=once");
        } else {
            command.arg(&url);
        }
        match command.spawn() {
            Ok(mut child) => {
                let session = ipc_path
                    .as_deref()
                    .map(|path| crate::player::connect(path, &url));
                match session {
                    Some(Ok((handle, events))) => {
                        self.player = Some(PlayerSession {
                            handle,
                            events,
                            child,
                            video_id: video.id.clone(),
                            title: video.title.clone(),
                            position: 0.0,
                            duration: 0.0,
                            paused: false,
                            ended: false,
                            speed: 1.0,
                            loop_on: false,
                            fullscreen: false,
                            video_w: 0,
                            video_h: 0,
                            seek_on_load: self.pending_seek,
                            last_saved_progress: 0.0,
                            chapters: Vec::new(),
                            subtitles: Vec::new(),
                            pick_auto: self.auto_captions,
                            extractor_error: None,
                            client_fallback,
                            ipc: ipc_path,
                            video: video.clone(),
                            loads: 1,
                            started: 0,
                            loaded: false,
                            buffering: false,
                            live: false,
                            hwdec: String::new(),
                            restore_captions: None,
                        });
                        self.pending_seek = 0.0;
                        self.status_message = format!("Playing {} (mpv)", video.title);
                        self.error_message = None;
                    }
                    Some(Err(error)) => {
                        // Uncontrollable and idle: do not leave it running.
                        let _ = child.kill();
                        self.workers.spawn_reaper(move || {
                            let _ = child.wait();
                        });
                        self.clear_embed();
                        self.error_message = Some(format!("Could not control mpv: {error}"));
                        return;
                    }
                    None => {
                        // External window without IPC. Reap mpv: dropping a
                        // `Child` leaves a zombie until this process exits.
                        self.workers.spawn_reaper(move || {
                            let _ = child.wait();
                        });
                        self.status_message = format!("Opened {} in mpv", video.title);
                        self.error_message = None;
                    }
                }
                self.record_history(video);
            }
            Err(error) => {
                self.error_message = Some(format!(
                    "Could not launch mpv: {error}. Install mpv to play videos."
                ));
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw_player_controls(
        session: Option<&mut PlayerSession>,
        embed_present: bool,
        pip_active: bool,
        pip_width: u32,
        quality_open: bool,
        screenshot_open: bool,
        cc_open: bool,
        auto_captions: bool,
        quality_label: &str,
        ui: &mut egui::Ui,
    ) -> PlayerActions {
        let Some(session) = session else {
            // Normal (stopped) mode: keep the toolbar present but disabled,
            // so the layout doesn't jump when playback starts/stops.
            ui.spacing_mut().item_spacing = egui::Vec2::new(6.0, 4.0);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(false, |ui| {
                    ui.add_sized([34.0, 28.0], egui::Button::new(ICON_PLAY));
                    ui.add_sized([34.0, 28.0], egui::Button::new(ICON_STOP));
                    ui.add_sized(
                        [34.0, 24.0],
                        egui::Button::new(format!("{ICON_BACKWARD}10")).small(),
                    );
                    ui.add_sized(
                        [34.0, 24.0],
                        egui::Button::new(format!("{ICON_FORWARD}10")).small(),
                    );
                    ui.add_sized([34.0, 24.0], egui::Button::new("1x").small());
                    ui.add_sized([34.0, 24.0], egui::Button::new("CC").small());
                    ui.add_sized(
                        [34.0, 24.0],
                        egui::Button::new(RichText::new(ICON_LOOP).size(11.0)).small(),
                    );
                    ui.add_sized([34.0, 24.0], egui::Button::new(ICON_EXPAND).small());
                    ui.add_sized([34.0, 24.0], egui::Button::new(ICON_CAMERA).small());
                    ui.add_sized(
                        [34.0, 24.0],
                        egui::Button::new(RichText::new(quality_label).size(9.0).strong()).small(),
                    );
                });
                ui.label(
                    RichText::new("No video playing — select a video")
                        .size(9.0)
                        .color(theme::p().text_muted),
                );
            });
            return PlayerActions::default();
        };
        let mut stop_clicked = false;
        let mut pip_toggle = false;
        let mut quality_toggle = false;
        let mut fullscreen_toggle = false;
        let mut quality_pick: Option<String> = None;
        let mut pip_size_pick: Option<u32> = None;
        let mut screenshot_toggle = false;
        let mut screenshot_pick: Option<u32> = None;
        let mut cc_toggle = false;
        let mut cc_pick: Option<CcPick> = None;
        ui.spacing_mut().item_spacing = egui::Vec2::new(6.0, 4.0);
        ui.horizontal(|ui| {
            if ui
                .add_sized(
                    [34.0, 28.0],
                    egui::Button::new(if session.paused {
                        ICON_PLAY
                    } else {
                        ICON_PAUSE
                    }),
                )
                .on_hover_text(if session.paused { "Play" } else { "Pause" })
                .clicked()
            {
                session.handle.set_pause(!session.paused);
            }
            if ui
                .add_sized([34.0, 28.0], egui::Button::new(ICON_STOP))
                .on_hover_text("Stop")
                .clicked()
            {
                stop_clicked = true;
            }
            if embed_present
                && ui
                    .add_sized(
                        [34.0, 28.0],
                        egui::Button::new(RichText::new(ICON_PIP).size(11.0)).fill(if pip_active {
                            theme::p().accent
                        } else {
                            Color32::TRANSPARENT
                        }),
                    )
                    .on_hover_text("Picture-in-picture")
                    .clicked()
            {
                pip_toggle = true;
            }
            // (single toolbar row: transport + skip/speed/loop/fullscreen/quality)
            if ui
                .add_sized(
                    [34.0, 24.0],
                    egui::Button::new(format!("{ICON_BACKWARD}10")).small(),
                )
                .on_hover_text("Back 10 seconds")
                .clicked()
            {
                session.handle.seek_relative(-10.0);
            }
            if ui
                .add_sized(
                    [34.0, 24.0],
                    egui::Button::new(format!("{ICON_FORWARD}10")).small(),
                )
                .on_hover_text("Forward 10 seconds")
                .clicked()
            {
                session.handle.seek_relative(10.0);
            }
            if ui
                .add_sized(
                    [34.0, 24.0],
                    egui::Button::new(format!("{}x", session.speed)).small(),
                )
                .clicked()
            {
                const PRESETS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
                let next = PRESETS
                    .iter()
                    .find(|p| **p > session.speed + 0.01)
                    .copied()
                    .unwrap_or(PRESETS[0]);
                session.speed = next;
                session.handle.set_speed(next);
            }
            let loop_btn = egui::Button::new(RichText::new(ICON_LOOP).size(11.0))
                .fill(if session.loop_on {
                    theme::p().accent
                } else {
                    theme::p().chip
                })
                .small();
            if ui
                .add_sized([34.0, 24.0], loop_btn)
                .on_hover_text("Loop")
                .clicked()
            {
                session.loop_on = !session.loop_on;
                session.handle.set_loop(session.loop_on);
            }
            if ui
                .add_sized(
                    [34.0, 24.0],
                    egui::Button::new(if session.fullscreen {
                        ICON_COMPRESS
                    } else {
                        ICON_EXPAND
                    })
                    .small(),
                )
                .on_hover_text("Fullscreen")
                .clicked()
            {
                fullscreen_toggle = true;
            }
            if ui
                .add_sized(
                    [34.0, 24.0],
                    egui::Button::new(ICON_CAMERA)
                        .small()
                        .fill(if screenshot_open {
                            theme::p().accent
                        } else {
                            Color32::TRANSPARENT
                        }),
                )
                .clicked()
            {
                screenshot_toggle = true;
            }
            let captions_on = session.subtitles.iter().any(|track| track.selected);
            let cc = egui::Button::new(RichText::new("CC").size(9.0).strong()).fill(
                if cc_open || captions_on {
                    theme::p().accent
                } else {
                    Color32::TRANSPARENT
                },
            );
            if ui
                .add_sized([34.0, 24.0], cc)
                .on_hover_text("Captions")
                .clicked()
            {
                cc_toggle = true;
            }
            if let Some(res) = Self::resolution_label(session) {
                ui.label(RichText::new(res).size(9.0).color(theme::p().text_dim))
                    .on_hover_text(Self::decoder_hint(session));
            }
            if ui
                .add_sized(
                    [34.0, 24.0],
                    egui::Button::new(RichText::new(quality_label).size(9.0).strong())
                        .fill(theme::p().accent),
                )
                .clicked()
            {
                quality_toggle = true;
            }
            // No title text in the toolbar (it squeezed the row at
            // narrow widths); the title is directly below the video.
        });
        // Inline expanding selector rows (popups would be hidden under the
        // embedded mpv X window, which composites above egui popups).
        if quality_open {
            ui.horizontal_wrapped(|ui| {
                for (value, label) in QUALITY_CHOICES {
                    if ui.small_button(label).clicked() {
                        quality_pick = Some(value.to_owned());
                    }
                }
            });
        }
        if cc_open {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new("Captions:")
                        .size(9.0)
                        .color(theme::p().text_dim),
                );
                let off = session.subtitles.iter().all(|track| !track.selected);
                if ui.selectable_label(off, "Off").clicked() {
                    cc_pick = Some(CcPick::Off);
                }
                for track in &session.subtitles {
                    let label = match track.lang.strip_suffix("-orig") {
                        Some(lang) => format!("{lang} (auto)"),
                        None => track.lang.clone(),
                    };
                    if ui.selectable_label(track.selected, label).clicked() {
                        cc_pick = Some(CcPick::Track(track.id, track.lang.clone()));
                    }
                }
                if !auto_captions && ui.small_button("Auto-generated").clicked() {
                    cc_pick = Some(CcPick::Auto);
                }
            });
        }
        if screenshot_open {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Screenshot:")
                        .size(9.0)
                        .color(theme::p().text_dim),
                );
                for (w, label) in [
                    (0u32, "Original"),
                    (1920, "1920"),
                    (1280, "1280"),
                    (854, "854"),
                    (640, "640"),
                    (480, "480"),
                ] {
                    if ui.small_button(label).clicked() {
                        screenshot_pick = Some(w);
                    }
                }
                ui.label(
                    RichText::new("px wide → ~/Pictures")
                        .size(9.0)
                        .color(theme::p().text_muted),
                );
            });
        }
        if pip_active {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("PiP size:")
                        .size(9.0)
                        .color(theme::p().text_dim),
                );
                for w in [240u32, 320, 480, 640] {
                    let btn = egui::Button::new(format!("{w}"))
                        .small()
                        .fill(if w == pip_width {
                            theme::p().accent
                        } else {
                            Color32::TRANSPARENT
                        });
                    if ui.add_sized([44.0, 24.0], btn).clicked() {
                        pip_size_pick = Some(w);
                    }
                }
                ui.label(
                    RichText::new("(or drag the PiP window / its bottom-right corner)")
                        .size(9.0)
                        .color(theme::p().text_muted),
                );
            });
        }
        PlayerActions {
            pip_toggle,
            quality_toggle,
            stop: stop_clicked,
            fullscreen_toggle,
            quality_pick,
            pip_size: pip_size_pick,
            screenshot_toggle,
            screenshot_pick,
            cc_toggle,
            cc_pick,
        }
    }

    /// Compact single-row controls for the pinned player (shown while
    /// the Watch page is scrolled and the video is pinned under the
    /// header): transport, skip, seek slider, time, speed cycle,
    /// fullscreen, PiP, and the quality (HD) menu. Perf/screenshot/
    /// loop stay on the in-flow bar, reachable again at the top.
    pub(super) fn draw_pinned_controls(
        session: &mut PlayerSession,
        pip_active: bool,
        quality_open: bool,
        quality_label: &str,
        ui: &mut egui::Ui,
    ) -> PlayerActions {
        let mut stop_clicked = false;
        let mut pip_toggle = false;
        let mut fullscreen_toggle = false;
        let mut quality_toggle = false;
        let mut quality_pick: Option<String> = None;
        ui.spacing_mut().item_spacing = egui::Vec2::new(5.0, 4.0);
        ui.horizontal(|ui| {
            if ui
                .add_sized(
                    [28.0, 22.0],
                    egui::Button::new(if session.paused {
                        ICON_PLAY
                    } else {
                        ICON_PAUSE
                    }),
                )
                .on_hover_text(if session.paused { "Play" } else { "Pause" })
                .clicked()
            {
                session.handle.set_pause(!session.paused);
            }
            if ui
                .add_sized([28.0, 22.0], egui::Button::new(ICON_STOP))
                .on_hover_text("Stop")
                .clicked()
            {
                stop_clicked = true;
            }
            if ui
                .add_sized(
                    [28.0, 22.0],
                    egui::Button::new(RichText::new(ICON_PIP).size(11.0)).fill(if pip_active {
                        theme::p().accent
                    } else {
                        Color32::TRANSPARENT
                    }),
                )
                .on_hover_text("Picture-in-picture")
                .clicked()
            {
                pip_toggle = true;
            }
            if ui
                .add_sized(
                    [28.0, 22.0],
                    egui::Button::new(format!("{ICON_BACKWARD}10")).small(),
                )
                .on_hover_text("Back 10 seconds")
                .clicked()
            {
                session.handle.seek_relative(-10.0);
            }
            if ui
                .add_sized(
                    [28.0, 22.0],
                    egui::Button::new(format!("{ICON_FORWARD}10")).small(),
                )
                .on_hover_text("Forward 10 seconds")
                .clicked()
            {
                session.handle.seek_relative(10.0);
            }
            // Seek slider takes the remaining width (time label, speed,
            // resolution label, quality button and fullscreen are
            // reserved after it).
            let mut pos = session.position;
            let slider_w = (ui.available_width() - 220.0).max(60.0);
            let resp = ui.add_sized(
                [slider_w, 22.0],
                egui::Slider::new(&mut pos, 0.0..=session.duration.max(0.01)).show_value(false),
            );
            if resp.drag_stopped() {
                session.handle.seek_absolute(pos);
            }
            ui.label(
                RichText::new(format!(
                    "{} / {}",
                    crate::player::format_time(session.position),
                    crate::player::format_time(session.duration)
                ))
                .size(9.0)
                .color(theme::p().text_dim),
            );
            if ui
                .add_sized(
                    [36.0, 22.0],
                    egui::Button::new(format!("{}x", session.speed)).small(),
                )
                .clicked()
            {
                const PRESETS: [f64; 6] = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0];
                let next = PRESETS
                    .iter()
                    .find(|p| **p > session.speed + 0.01)
                    .copied()
                    .unwrap_or(PRESETS[0]);
                session.speed = next;
                session.handle.set_speed(next);
            }
            if let Some(res) = Self::resolution_label(session) {
                ui.label(RichText::new(res).size(9.0).color(theme::p().text_dim))
                    .on_hover_text(Self::decoder_hint(session));
            }
            if ui
                .add_sized(
                    [36.0, 22.0],
                    egui::Button::new(RichText::new(quality_label).size(9.0).strong())
                        .small()
                        .fill(theme::p().accent),
                )
                .clicked()
            {
                quality_toggle = true;
            }
            if ui
                .add_sized(
                    [28.0, 22.0],
                    egui::Button::new(if session.fullscreen {
                        ICON_COMPRESS
                    } else {
                        ICON_EXPAND
                    })
                    .small(),
                )
                .on_hover_text("Fullscreen")
                .clicked()
            {
                fullscreen_toggle = true;
            }
        });
        if quality_open {
            ui.horizontal_wrapped(|ui| {
                for (value, label) in QUALITY_CHOICES {
                    if ui.small_button(label).clicked() {
                        quality_pick = Some(value.to_owned());
                    }
                }
            });
        }
        PlayerActions {
            pip_toggle,
            stop: stop_clicked,
            fullscreen_toggle,
            quality_toggle,
            quality_pick,
            ..PlayerActions::default()
        }
    }

    /// Exit PiP mode: re-embed the video and show the Watch page.
    /// Used by the Home sidebar item and the Q keybind.
    pub(super) fn close_pip(&mut self) {
        if !self.pip {
            return;
        }
        if let Some(embed) = &mut self.embed {
            embed.set_pip(false);
        }
        self.pip = false;
        self.current_tab = Tab::Watch;
        self.prev_tab = Tab::Watch;
    }

    /// Capture a screenshot via mpv and (optionally) downscale it to
    /// `target_w` px wide on a worker thread; result lands in
    /// `screenshot_receiver` and is reported in receive_background_events.
    pub(super) fn take_screenshot(&mut self, target_w: u32) {
        let Some(session) = &self.player else {
            return;
        };
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        // Private 0700 directory: no other local user can guess or squat
        // the path mpv writes to.
        let Some(scratch) = storage::private_scratch_dir() else {
            self.error_message = Some("Screenshot failed: no private directory".to_owned());
            return;
        };
        let tmp = scratch.join(format!("veytune-shot-{}-{stamp}.png", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        session.handle.screenshot_to_file(&tmp.to_string_lossy());
        let (tx, rx) = mpsc::channel();
        self.screenshot_receiver = Some(rx);
        self.workers.spawn(move || {
            let send = |r: Result<PathBuf, String>| {
                let _ = tx.send(r);
            };
            // mpv writes asynchronously; wait for the file, then a beat
            // for the PNG write to finish before decoding it.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while !tmp.exists() && std::time::Instant::now() < deadline {
                thread::sleep(std::time::Duration::from_millis(25));
            }
            thread::sleep(std::time::Duration::from_millis(150));
            let mut decoded = None;
            for _ in 0..5 {
                match image::open(&tmp) {
                    Ok(i) => {
                        decoded = Some(i);
                        break;
                    }
                    Err(_) => thread::sleep(std::time::Duration::from_millis(100)),
                }
            }
            let Some(img) = decoded else {
                let _ = std::fs::remove_file(&tmp);
                send(Err("mpv wrote no screenshot".to_owned()));
                return;
            };
            let dir = dirs::picture_dir().unwrap_or_else(|| {
                dirs::home_dir()
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join("Pictures")
            });
            if let Err(e) = std::fs::create_dir_all(&dir) {
                send(Err(e.to_string()));
                return;
            }
            let secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let resized = target_w > 0 && img.width() > target_w;
            let make_name = |n: u32| {
                let suffix = if n > 1 {
                    format!("-{n}")
                } else {
                    String::new()
                };
                if resized {
                    format!("veytune-{secs}{suffix}-{target_w}w.png")
                } else {
                    format!("veytune-{secs}{suffix}.png")
                }
            };
            let mut final_path = dir.join(make_name(1));
            let mut n = 1;
            while final_path.exists() {
                n += 1;
                final_path = dir.join(make_name(n));
            }
            let result = if resized {
                let h =
                    ((img.height() as u64 * target_w as u64) / img.width() as u64).max(1) as u32;
                match img
                    .resize(target_w, h, image::imageops::FilterType::Lanczos3)
                    .save(&final_path)
                {
                    Ok(()) => {
                        let _ = std::fs::remove_file(&tmp);
                        Ok(final_path)
                    }
                    Err(e) => Err(e.to_string()),
                }
            } else {
                let moved = std::fs::rename(&tmp, &final_path).or_else(|_| {
                    std::fs::copy(&tmp, &final_path).map(|_| {
                        let _ = std::fs::remove_file(&tmp);
                    })
                });
                match moved {
                    Ok(()) => Ok(final_path),
                    Err(e) => Err(e.to_string()),
                }
            };
            send(result);
        });
        self.status_message = "Screenshot requested".to_owned();
    }

    /// K pauses or resumes, C turns captions on or off, F toggles
    /// fullscreen. The caller skips this while a text field has focus.
    pub(super) fn handle_player_keys(&mut self, ctx: &egui::Context) {
        // One action per press: a held key must not flicker.
        let pressed = |wanted: egui::Key| {
            ctx.input(|input| {
                input.events.iter().any(|event| {
                    matches!(event, egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. }
                        if *key == wanted && modifiers.is_none())
                })
            })
        };
        let (pause, captions, fullscreen) = (
            pressed(egui::Key::K),
            pressed(egui::Key::C),
            pressed(egui::Key::F),
        );
        let Some(session) = &mut self.player else {
            return;
        };
        if pause {
            session.handle.set_pause(!session.paused);
        }
        if captions {
            match crate::player::caption_toggle(&session.subtitles, &self.settings.caption_lang) {
                Some(track) => {
                    session.pick_auto = false;
                    session.handle.set_subtitle(track);
                }
                // Nothing to toggle: show the menu, which can load
                // auto-generated captions.
                None => self.cc_open = true,
            }
        }
        if fullscreen {
            self.apply_player_actions(
                ctx,
                PlayerActions {
                    fullscreen_toggle: true,
                    ..Default::default()
                },
            );
        }
    }

    pub(super) fn apply_player_actions(&mut self, ctx: &egui::Context, actions: PlayerActions) {
        if actions.cc_toggle {
            self.cc_open = !self.cc_open;
            if self.cc_open {
                self.quality_open = false;
                self.screenshot_open = false;
            }
        }
        if let Some(pick) = actions.cc_pick {
            self.cc_open = false;
            self.apply_captions(pick);
        }
        if actions.quality_toggle {
            self.quality_open = !self.quality_open;
            if self.quality_open {
                self.cc_open = false;
                self.screenshot_open = false;
            }
        }
        if actions.screenshot_toggle {
            self.screenshot_open = !self.screenshot_open;
            if self.screenshot_open {
                self.cc_open = false;
                self.quality_open = false;
            }
        }
        if let Some(w) = actions.screenshot_pick {
            self.screenshot_open = false;
            self.take_screenshot(w);
        }
        if actions.pip_toggle {
            let new_pip = !self.pip;
            if let Some(embed) = &mut self.embed {
                embed.set_pip(new_pip);
            }
            self.pip = new_pip;
        }
        if let Some(w) = actions.pip_size {
            if let Some(embed) = &self.embed {
                embed.set_pip_size(w);
            }
        }
        if actions.fullscreen_toggle {
            if self.embed.is_some() {
                // Embedded mpv ignores its own fullscreen property (no
                // top-level window of its own), so fullscreen the app
                // window and draw only the video surface (see update()).
                let next = !self.player_fullscreen;
                if next && self.pip {
                    if let Some(embed) = &mut self.embed {
                        embed.set_pip(false);
                    }
                    self.pip = false;
                }
                self.player_fullscreen = next;
                if let Some(embed) = &self.embed {
                    embed.set_fullscreen_active(next);
                    if next {
                        embed.focus_parent();
                    }
                }
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(next));
            } else if let Some(session) = &mut self.player {
                // Non-embedded: mpv has its own window, its property works.
                let next = !session.fullscreen;
                session.fullscreen = next;
                session.handle.set_fullscreen(next);
            }
        }
        if let Some(quality) = actions.quality_pick {
            self.quality_open = false;
            if quality != self.settings.quality_override {
                self.apply_quality(quality);
            }
        }
        if actions.stop {
            self.recovery.reset();
            self.stop_player();
            self.status_message = "Playback stopped".to_owned();
        }
    }

    /// Shared player-toolbar frame: the in-page top bar and the bottom
    /// PiP-browsing bar are the same simple flat bar.
    pub(super) fn player_bar_frame() -> egui::Frame {
        egui::Frame::default()
            .fill(theme::p().card)
            .stroke(Stroke::new(1.0_f32, theme::p().border))
            .inner_margin(egui::Margin::symmetric(12, 4))
    }

    pub(super) fn draw_player_panel(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        // On the Watch page the toolbar lives in-page; the bottom bar
        // only shows while browsing other tabs with PiP playback running.
        if self.current_tab == Tab::Watch || self.player.is_none() {
            return;
        }
        let mut actions = PlayerActions::default();
        egui::Panel::bottom("player")
            .frame(Self::player_bar_frame())
            .show(ui, |ui| {
                let embed_present = self.embed.is_some();
                let pip_active = self.pip;
                let pip_width = self.embed.as_ref().map(|e| e.pip_width()).unwrap_or(320);
                let quality_open = self.quality_open;
                let screenshot_open = self.screenshot_open;
                let (cc_open, auto_captions) = (self.cc_open, self.auto_captions);
                let quality_label = Self::quality_button_label(&self.settings.quality_override);
                actions = Self::draw_player_controls(
                    self.player.as_mut(),
                    embed_present,
                    pip_active,
                    pip_width,
                    quality_open,
                    screenshot_open,
                    cc_open,
                    auto_captions,
                    &quality_label,
                    ui,
                );
            });
        self.apply_player_actions(ctx, actions);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_button_labels() {
        assert_eq!(VeytuneApp::quality_button_label("auto"), "HD");
        assert_eq!(VeytuneApp::quality_button_label("1080"), "1080p");
        assert_eq!(VeytuneApp::quality_button_label("720"), "720p");
        assert_eq!(VeytuneApp::quality_button_label("audio"), "audio");
    }
}
