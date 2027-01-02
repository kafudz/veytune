//! Frame update and background-event polling: the eframe App
//! lifecycle plus all worker-reply draining (player, search,
//! thumbnails, downloads, feeds, comments, channel).

use super::*;
use crate::engine::Playback;
use std::sync::mpsc::RecvTimeoutError;

impl VeytuneApp {
    fn receive_background_events(&mut self, ctx: &egui::Context) {
        self.workers.reap();
        self.receive_thumbnails(ctx);
        // `.as_ref().map(...)` materialises the result as an owned value
        // first, so the arms below may assign `self.*_receiver = None`.
        if let Some(version_result) = self.version_receiver.as_ref().map(Receiver::try_recv) {
            match version_result {
                Ok(Ok(version)) => {
                    self.yt_dlp_version = Some(version);
                    self.version_checked = true;
                    self.version_receiver = None;
                    if self
                        .error_message
                        .as_deref()
                        .is_some_and(|message| message.starts_with("yt-dlp not found:"))
                    {
                        self.error_message = None;
                    }
                }
                Ok(Err(error)) => {
                    self.yt_dlp_version = Some("not installed".to_owned());
                    self.version_checked = true;
                    self.version_receiver = None;
                    self.error_message = Some(format!("yt-dlp not found: {error}"));
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.version_checked = true;
                    self.version_receiver = None;
                    if self.yt_dlp_version.is_none() {
                        self.yt_dlp_version = Some("not detected".to_owned());
                        self.error_message =
                            Some("Could not check the yt-dlp installation".to_owned());
                    }
                }
            }
        }

        if let Some(search_result) = self.search_receiver.as_ref().map(Receiver::try_recv) {
            match search_result {
                Ok((generation, Ok(videos))) => {
                    self.search_receiver = None;
                    // Stale reply (newer search started, or user cancelled):
                    // discard silently instead of clobbering current state.
                    if generation == self.search_generation {
                        self.videos = videos;
                        self.searched = true;
                        self.busy = false;
                        self.status_message = format!("{} results", self.videos.len());
                        self.error_message = None;
                        if self.search_was_url {
                            if let Some(video) = self.videos.first().cloned() {
                                let queue = self.videos.clone();
                                self.open_watch(video, queue);
                            }
                        } else {
                            let now_ms = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .map(|d| d.as_millis() as i64)
                                .unwrap_or(0);
                            let query = self.search_text.clone();
                            self.library.record_search(&query, now_ms);
                            self.save_library_best_effort();
                        }
                    }
                }
                Ok((generation, Err(error))) => {
                    self.search_receiver = None;
                    if generation == self.search_generation {
                        self.busy = false;
                        self.status_message = "Search failed".to_owned();
                        self.error_message = Some(error);
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.busy = false;
                    self.error_message = Some("The search worker stopped unexpectedly".to_owned());
                    self.search_receiver = None;
                }
            }
        }

        if let Some(import_result) = self.import_receiver.as_ref().map(Receiver::try_recv) {
            match import_result {
                Ok(Ok(mut data)) => {
                    self.import_receiver = None;
                    let report = std::mem::take(&mut data.report);
                    // Portable settings subset applies before the library merge.
                    if let Some(height) = data.settings_hint.max_height {
                        self.settings.max_height = height;
                    }
                    if let Some(profile) = data.settings_hint.active_profile.clone() {
                        self.settings.active_profile = profile;
                    }
                    match storage::save_settings(&self.settings) {
                        Ok(()) => {}
                        Err(error) => {
                            eprintln!("veytune: could not save imported settings: {error}")
                        }
                    }
                    // Older queued snapshots must not be written after this.
                    self.flush_library();
                    let stats = self.library.merge_import(data);
                    match storage::save_library(&self.library) {
                        Ok(()) => {
                            self.notify(format!(
                                "Imported {} subscriptions, {} history, {} profiles, {} playlists ({} videos), \
                                 {} search entries, {} feed videos (legacy found: {} subs / {} history / {} playlists; \
                                 {} malformed lines skipped, {} operator-update lines skipped{})",
                                stats.channels,
                                stats.history,
                                stats.profiles,
                                stats.playlists,
                                report.playlist_video_count,
                                stats.search_history,
                                stats.feed_videos,
                                report.subscription_count,
                                report.history_count,
                                report.playlist_count,
                                report.malformed_lines,
                                report.skipped_operator_lines,
                                if report.missing_files.is_empty() {
                                    String::new()
                                } else {
                                    format!("; missing: {}", report.missing_files.join(", "))
                                },
                            ));
                            self.error_message = None;
                        }
                        Err(error) => {
                            self.error_message =
                                Some(format!("Imported data could not be saved: {error}"));
                        }
                    }
                }
                Ok(Err(error)) => {
                    self.import_receiver = None;
                    self.error_message = Some(format!("Legacy import failed: {error}"));
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.import_receiver = None;
                    self.error_message = Some("The import worker stopped unexpectedly".to_owned());
                }
            }
        }

        if let Some(r) = self.screenshot_receiver.as_ref().map(Receiver::try_recv) {
            match r {
                Ok(Ok(path)) => {
                    self.screenshot_receiver = None;
                    self.notify(format!("Screenshot saved: {}", path.display()));
                }
                Ok(Err(e)) => {
                    self.screenshot_receiver = None;
                    self.error_message = Some(format!("Screenshot failed: {e}"));
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    self.screenshot_receiver = None;
                }
            }
        }

        while let Ok((video_id, Some(branding))) = self.dearrow_receiver.try_recv() {
            let is_current = self.watch.as_ref().is_some_and(|w| w.id == video_id);
            if is_current {
                self.dearrow_state = Some((video_id, branding));
            }
        }

        while let Ok((channel_id, description, followers)) = self.channel_desc_receiver.try_recv() {
            let text = description.unwrap_or_default();
            let mut changed = false;
            if let Some(channel) = self
                .library
                .subscriptions
                .iter_mut()
                .find(|c| c.id == channel_id)
            {
                if !text.trim().is_empty() && channel.description != text {
                    channel.description = text.clone();
                    changed = true;
                }
            }
            if changed {
                self.save_library_best_effort();
            }
            self.channel_desc = Some((channel_id, text, followers));
        }

        while let Ok((channel_id, latest)) = self.watch_latest_receiver.try_recv() {
            if let Some(video) = latest {
                self.watch_latest = Some((channel_id, video));
            }
        }

        if let Some((tab, receiver)) = &self.channel_playlist_receiver {
            let tab = *tab;
            match receiver.try_recv() {
                Ok((channel_id, result)) => {
                    self.channel_playlist_receiver = None;
                    let shown = self.channel_page.as_ref().map(|(id, _)| id.clone());
                    if shown == Some(channel_id) {
                        let playlists = result.unwrap_or_else(|error| {
                            self.error_message = Some(error);
                            Vec::new()
                        });
                        if tab == ChannelTab::Podcasts {
                            self.channel_podcasts = Some(playlists);
                        } else {
                            self.channel_playlists = Some(playlists);
                        }
                    }
                }
                Err(TryRecvError::Disconnected) => self.channel_playlist_receiver = None,
                Err(TryRecvError::Empty) => {}
            }
        }

        if let Some(receiver) = &self.remote_playlist_receiver {
            match receiver.try_recv() {
                Ok((_id, title, result)) => {
                    self.remote_playlist_receiver = None;
                    match result {
                        Ok(videos) => {
                            self.remote_playlist = Some(RemotePlaylist { title, videos });
                        }
                        Err(error) => self.error_message = Some(error),
                    }
                }
                Err(TryRecvError::Disconnected) => self.remote_playlist_receiver = None,
                Err(TryRecvError::Empty) => {}
            }
        }

        while let Ok((video_id, result)) = self.comments_receiver.try_recv() {
            if self.comments_for.as_deref() != Some(video_id.as_str()) {
                continue;
            }
            self.comments_loading = false;
            match result {
                Ok(comments) => {
                    self.status_message = format!("Loaded {} comments", comments.len());
                    self.comments = comments;
                }
                Err(error) => self.error_message = Some(error),
            }
        }

        if let Some(polled) = self.channel_receiver.as_ref().map(Receiver::try_recv) {
            match polled {
                Ok((channel_id, Ok(videos))) => {
                    self.channel_receiver = None;
                    if self
                        .channel_page
                        .as_ref()
                        .is_some_and(|(id, _)| id == &channel_id)
                    {
                        self.channel_videos = videos;
                    }
                }
                Ok((_, Err(error))) => {
                    self.channel_receiver = None;
                    self.error_message = Some(error);
                }
                Err(TryRecvError::Disconnected) => {
                    self.channel_receiver = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }

        if let Some((tab, receiver)) = &self.channel_list_receiver {
            let tab = *tab;
            let polled = receiver.try_recv();
            if !matches!(polled, Err(TryRecvError::Empty)) {
                self.channel_list_receiver = None;
                let shown = self.channel_page.as_ref().map(|(id, _)| id.clone());
                if let Ok((channel_id, result)) = polled {
                    if shown == Some(channel_id) {
                        let videos = result.unwrap_or_else(|error| {
                            self.error_message = Some(error);
                            Vec::new()
                        });
                        if tab == ChannelTab::Live {
                            self.channel_live = Some(videos);
                        } else {
                            self.channel_shorts = Some(videos);
                        }
                    }
                }
            }
        }

        if let Some(polled) = self.channel_posts_receiver.as_ref().map(Receiver::try_recv) {
            if !matches!(polled, Err(TryRecvError::Empty)) {
                self.channel_posts_receiver = None;
                let shown = self.channel_page.as_ref().map(|(id, _)| id.clone());
                if let Ok((channel_id, result)) = polled {
                    if shown == Some(channel_id) {
                        self.channel_posts = Some(result);
                    }
                }
            }
        }

        if let Some(Ok((channel_id, avatar))) =
            self.avatar_receiver.as_ref().map(Receiver::try_recv)
        {
            self.avatar_receiver = None;
            if self.set_avatar(&channel_id, avatar) {
                self.save_library_best_effort();
            }
        }

        if let Some(polled) = self.posts_receiver.as_ref().map(Receiver::try_recv) {
            if !matches!(polled, Err(TryRecvError::Empty)) {
                self.posts_receiver = None;
                match polled {
                    Ok((_, Ok(posts))) if !posts.is_empty() => {
                        self.posts_found += posts.len();
                        self.library.merge_posts(posts);
                        self.save_library_best_effort();
                    }
                    Ok((id, Err(error))) => {
                        self.posts_failed += 1;
                        eprintln!("veytune: posts of {id}: {error}");
                        self.posts_error = error;
                    }
                    _ => {}
                }
                self.next_posts_job();
            }
        }

        for kind in [
            CategoryKind::Music,
            CategoryKind::Gaming,
            CategoryKind::Movies,
            CategoryKind::Trending,
        ] {
            let polled = {
                let feed = self.feed_mut(kind);
                feed.receiver.as_ref().map(Receiver::try_recv)
            };
            if let Some(result) = polled {
                match result {
                    Ok(Ok(videos)) => {
                        let count = videos.len();
                        {
                            let feed = self.feed_mut(kind);
                            feed.receiver = None;
                            feed.loading = false;
                            feed.videos = videos;
                        }
                        self.status_message = format!("Loaded {} {} videos", count, kind.label());
                    }
                    Ok(Err(error)) => {
                        {
                            let feed = self.feed_mut(kind);
                            feed.receiver = None;
                            feed.loading = false;
                            feed.error = Some(error.clone());
                        }
                        self.error_message = Some(error);
                    }
                    Err(TryRecvError::Empty) => {}
                    Err(TryRecvError::Disconnected) => {
                        let feed = self.feed_mut(kind);
                        feed.receiver = None;
                        feed.loading = false;
                    }
                }
            }
        }

        // Background extraction gives way while a video opens and plays.
        self.ytdlp.set_playback(match &self.player {
            None => Playback::Idle,
            Some(s) if !s.loaded && s.extractor_error.is_none() => Playback::Loading,
            Some(_) => Playback::Playing,
        });

        // Dead-process poll: mpv can die without its IPC socket reporting,
        // which would leave a false "playing" session forever. The exit is
        // only judged below, after mpv's last messages were read: they say
        // why it quit.
        let exit = match self.player.as_mut().map(|s| s.child.try_wait()) {
            Some(Ok(status)) => status,
            Some(Err(error)) => {
                self.fail_playback(&format!("Could not check the video player: {error}"));
                None
            }
            None => None,
        };

        // Integrated mpv player events.
        if self.player.is_some() {
            let mut drained: Vec<PlayerEvent> = Vec::new();
            let mut disconnected = false;
            if let Some(session) = &self.player {
                disconnected = drain_events(&session.events, exit.is_some(), &mut drained);
            }
            let mut ended = false;
            let mut failure: Option<String> = None;
            for event in drained {
                match event {
                    PlayerEvent::Property { name, value } => {
                        if let Some(session) = &mut self.player {
                            if session.started < session.loads
                                && matches!(name.as_str(), "time-pos" | "duration" | "eof-reached")
                            {
                                continue;
                            }
                            match name.as_str() {
                                "time-pos" => {
                                    if let Some(v) = value.as_f64() {
                                        session.position = v;
                                    }
                                }
                                "duration" => {
                                    if let Some(v) = value.as_f64() {
                                        session.live |= crate::playstate::grew(session.duration, v);
                                        session.duration = v;
                                        if session.seek_on_load > 0.0 && v > 0.0 {
                                            let target = session.seek_on_load.min(v);
                                            session.handle.seek_absolute(target);
                                            session.seek_on_load = 0.0;
                                        }
                                    }
                                }
                                "fullscreen" => {
                                    if let Some(v) = value.as_bool() {
                                        session.fullscreen = v;
                                    }
                                }
                                "video-params" => {
                                    if let Some(w) =
                                        value.get("w").and_then(serde_json::Value::as_u64)
                                    {
                                        session.video_w = w as u32;
                                    }
                                    if let Some(h) =
                                        value.get("h").and_then(serde_json::Value::as_u64)
                                    {
                                        session.video_h = h as u32;
                                    }
                                }
                                "pause" => {
                                    if let Some(v) = value.as_bool() {
                                        session.paused = v;
                                    }
                                }
                                // With --keep-open=yes mpv pauses at
                                // EOF and may not emit end-file (e.g.
                                // when a seek lands past the end), but
                                // eof-reached is reliable. Treat it
                                // as ended; the loop guard below keeps
                                // loop mode playing (mpv restarts and
                                // clears the flag).
                                "track-list" => {
                                    session.subtitles = crate::player::subtitle_tracks(&value);
                                    if let Some(wanted) = session.restore_captions.clone() {
                                        let id = wanted.as_ref().and_then(|lang| {
                                            let mut tracks = session.subtitles.iter();
                                            tracks.find(|t| t.lang == *lang).map(|t| t.id)
                                        });
                                        // Keep waiting until the language is listed.
                                        if wanted.is_none() || id.is_some() {
                                            session.handle.set_subtitle(id);
                                            session.pick_auto = false;
                                            if !session.subtitles.is_empty() {
                                                session.restore_captions = None;
                                            }
                                        }
                                    }
                                    let auto = session
                                        .subtitles
                                        .iter()
                                        .find(|track| track.lang.ends_with("-orig"));
                                    if session.pick_auto {
                                        if let Some(track) = auto {
                                            session.handle.set_subtitle(Some(track.id));
                                            session.pick_auto = false;
                                        }
                                    }
                                }
                                "paused-for-cache" => {
                                    session.buffering = value.as_bool() == Some(true);
                                }
                                "hwdec-current" => {
                                    session.hwdec = match value.as_str() {
                                        Some("no") | None => String::new(),
                                        Some(method) => method.to_owned(),
                                    };
                                }
                                "chapter-list" => {
                                    session.chapters = chapters_from(&value);
                                }
                                "eof-reached" if value.as_bool() == Some(true) => ended = true,
                                _ => {}
                            }
                        }
                    }
                    PlayerEvent::Started(load) => {
                        if let Some(session) = &mut self.player {
                            session.started = load;
                            session.ended = false;
                        }
                    }
                    PlayerEvent::Loaded => {
                        if let Some(session) = &mut self.player {
                            session.loaded = session.started >= session.loads;
                            if session.loaded {
                                session.handle.request_extraction();
                            }
                        }
                    }
                    PlayerEvent::Ended => {
                        let current = self.player.as_ref().is_some_and(|s| s.started >= s.loads);
                        ended |= current;
                    }
                    PlayerEvent::ExtractorError(text) => {
                        if let Some(session) = &mut self.player {
                            session.extractor_error.get_or_insert(text);
                        }
                    }
                    PlayerEvent::Failed(reason) => {
                        if self.player.as_ref().is_some_and(|s| s.started < s.loads) {
                            continue;
                        }
                        failure = Some(reason);
                    }
                    PlayerEvent::Extraction(json) => {
                        if let Some(session) = self.player.as_ref().filter(|s| s.loaded) {
                            self.ytdlp.remember_extraction(&session.video_id, json);
                        }
                    }
                    PlayerEvent::ConnectFailed => {
                        failure = Some("mpv did not open its control socket".to_owned());
                    }
                    PlayerEvent::Disconnected => disconnected = true,
                }
            }
            // An end without the end being reached is a fault, not a cue
            // for the next video.
            let mut interrupted = false;
            if let Some(session) = self.player.as_ref().filter(|_| ended) {
                if session.live {
                    failure.get_or_insert_with(|| {
                        "the live stream ended or was interrupted".to_owned()
                    });
                    ended = false;
                } else if !session.loop_on
                    && crate::playstate::cut_short(session.position, session.duration)
                {
                    interrupted = true;
                    ended = false;
                }
            }
            let finished = self
                .player
                .as_ref()
                .is_some_and(|s| !s.ended && !s.loop_on && s.duration > 0.0);
            if ended && finished && self.settings.autoplay {
                self.save_player_progress();
                if self.play_next() {
                    ended = false;
                }
            }
            if ended {
                if let Some(session) = &mut self.player {
                    session.ended = true;
                    if session.duration > 0.0 {
                        session.position = session.duration;
                    }
                }
                self.save_player_progress();
                // Auto-close at end of playback (unless looping):
                // stop the player and, if still on Watch, return to
                // the tab the user came from. PiP browsing elsewhere
                // just stops in place without yanking the tab.
                let loop_on = self.player.as_ref().is_some_and(|s| s.loop_on);
                if !loop_on {
                    self.stop_player();
                    if self.current_tab == Tab::Watch {
                        let origin = self.watch_origin_tab;
                        self.current_tab = if origin == Tab::Watch {
                            Tab::Search
                        } else {
                            origin
                        };
                    }
                    self.status_message = "Playback ended".to_owned();
                }
            } else if self.player.is_some() {
                // Persist progress at most every ~15s of playback.
                let due = self
                    .player
                    .as_ref()
                    .is_some_and(|s| s.position - s.last_saved_progress >= 15.0);
                if due {
                    self.save_player_progress();
                }
            }
            // One-shot bot-wall fallback: the default clients were
            // refused, so respawn once with mweb/web instead of
            // failing. `client_fallback` on the new session stops any
            // loop; a second refusal falls through to the error below.
            let bot_fallback = self.player.as_ref().is_some_and(|s| {
                !s.client_fallback
                    && !s.loaded
                    && s.extractor_error
                        .as_deref()
                        .is_some_and(crate::player::is_bot_wall)
            });
            // What yt-dlp said beats mpv's "loading failed". A player that
            // quit or lost its socket may only have left that.
            if failure.is_some() || exit.is_some() || disconnected {
                failure = self
                    .player
                    .as_mut()
                    .and_then(|s| s.extractor_error.take())
                    .or(failure);
            }
            if bot_fallback {
                self.restart_with_fallback_client();
            } else if let Some(reason) = failure {
                self.fail_playback(&reason);
            } else if let Some((status, session)) = exit.zip(self.player.as_ref()) {
                // Live streams have no meaningful seek target: never
                // "resume" them at a stale position.
                if session.live {
                    self.fail_playback("the live stream ended or was interrupted");
                } else if status.success() && session.ended {
                    self.stop_player();
                    self.status_message = "Playback ended".to_owned();
                } else if status.success() {
                    self.recover_playback("The video player stopped unexpectedly");
                } else {
                    self.recover_playback(&format!(
                        "The video player stopped unexpectedly ({status})"
                    ));
                }
            } else if interrupted {
                self.recover_playback("The connection was lost");
            } else if disconnected && self.player.is_some() {
                // Closing mpv's own window is a clean exit; anything else
                // is a crash.
                if self.player.as_mut().is_some_and(exited_cleanly) {
                    self.stop_player();
                    self.status_message = "Playback ended".to_owned();
                } else {
                    self.recover_playback("The video player stopped unexpectedly");
                }
            }
        }

        if self.feed_receiver.is_some() {
            let mut drain = Vec::new();
            let mut disconnected = false;
            if let Some(receiver) = &self.feed_receiver {
                loop {
                    match receiver.try_recv() {
                        Ok(item) => drain.push(item),
                        Err(TryRecvError::Empty) => break,
                        Err(TryRecvError::Disconnected) => {
                            disconnected = true;
                            break;
                        }
                    }
                }
            }
            let mut added_total = 0usize;
            for (generation, channel_id, result) in drain {
                if generation != self.feed_generation {
                    continue;
                }
                self.feed_done += 1;
                match result {
                    Ok((videos, avatar)) => {
                        if self.set_avatar(&channel_id, avatar) {
                            self.save_library_best_effort();
                        }
                        let now_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as i64)
                            .unwrap_or(0);
                        let mut feed_videos: Vec<crate::model::FeedVideo> =
                            videos.iter().map(crate::model::FeedVideo::from).collect();
                        let short_ids: Vec<&str> = videos
                            .iter()
                            .filter(|v| v.is_short)
                            .map(|v| v.id.as_str())
                            .collect();
                        let cached = self.library.feed_cache.get(&channel_id);
                        crate::storage::date_undated(
                            cached.map_or(&[], Vec::as_slice),
                            &mut feed_videos,
                            &short_ids,
                            now_ms,
                        );
                        for video in &mut feed_videos {
                            if video.author.is_empty() {
                                if let Some(channel) = self
                                    .library
                                    .subscriptions
                                    .iter()
                                    .find(|c| c.id == channel_id)
                                {
                                    video.author = channel.name.clone();
                                }
                            }
                            if video.author_id.is_empty() {
                                video.author_id = channel_id.clone();
                            }
                        }
                        added_total += self.library.merge_feed(&channel_id, feed_videos);
                    }
                    Err(error) => {
                        self.feed_failed += 1;
                        let name = self
                            .library
                            .subscriptions
                            .iter()
                            .find(|c| c.id == channel_id)
                            .map_or_else(|| channel_id.clone(), |c| c.name.clone());
                        self.feed_failed_names.push(name);
                        eprintln!("veytune: feed fetch for {channel_id} failed: {error}");
                    }
                }
            }
            if added_total > 0 {
                self.feed_added += added_total;
                self.save_library_best_effort();
            }
            if self.feed_receiver.is_some() {
                self.feed_status = format!(
                    "Refreshing feeds: {}/{} channels ({} new videos, {} failed)",
                    self.feed_done, self.feed_total, self.feed_added, self.feed_failed
                );
            }
            if disconnected {
                self.feed_receiver = None;
                self.feed_cancel = None;
                self.save_library_best_effort();
                self.feed_status = format!(
                    "Feed refresh finished: {}/{} channels processed",
                    self.feed_done, self.feed_total
                );
                if !self.feed_failed_names.is_empty() {
                    let names = self.feed_failed_names.join(", ");
                    self.feed_status.push_str(&format!(". Failed: {names}"));
                }
                self.status_message = self.feed_status.clone();
                // Posts wait their turn so the two do not add up.
                self.start_posts_refresh();
            }
        }

        let mut any_download_finished = false;
        let mut downloads_changed = false;
        while let Ok(event) = self.download_receiver.try_recv() {
            if let Some(task) = self
                .downloads
                .iter_mut()
                .find(|task| task.id == event.task_id)
            {
                if let Some(progress) = event.progress {
                    task.progress = progress;
                }
                task.status = event.message;
                if event.planned.is_some() || event.saved.is_some() {
                    task.planned = event.planned.or(task.planned.take());
                    task.saved = event.saved.or(task.saved.take());
                    downloads_changed = true;
                }
                if event.finished && !task.finished {
                    any_download_finished = true;
                    downloads_changed = true;
                }
                task.finished = event.finished;
                task.failed = event.failed;
            }
        }
        if downloads_changed {
            self.save_downloads();
        }
        if any_download_finished {
            let doomed: Vec<u64> = self
                .downloads
                .iter()
                .filter(|t| t.finished && t.delete_requested)
                .map(|t| t.id)
                .collect();
            for id in doomed {
                self.delete_download(id);
            }
            self.refresh_library_files();
        }
    }
}

impl eframe::App for VeytuneApp {
    /// Central worker shutdown: signal cancellation to downloads and the
    /// feed refresh, quit+join the mpv IPC threads via `stop_player`, then
    /// join every registered worker (search, version, import, thumbnails,
    /// reapers) with a bounded deadline. Anything still running past the
    /// deadline is detached — process exit reaps it — rather than hanging
    /// shutdown (a single yt-dlp call can legitimately take up to its 60s
    /// internal timeout).
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        for task in &self.downloads {
            if !task.finished {
                task.cancel.store(true, Ordering::Relaxed);
            }
        }
        for cancel in [&self.feed_cancel, &self.search_cancel]
            .into_iter()
            .flatten()
        {
            cancel.store(true, Ordering::Relaxed);
        }
        self.cancel_comments();
        self.stop_player();
        self.workers.shutdown(std::time::Duration::from_secs(5));
        self.flush_library();
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = &ui.ctx().clone();
        // 1.0 is the comfortable default: the raw compact layout was
        // tuned at 11px body / 9px small, which reads too small on a
        // normal desktop display. Scale the whole interface (fonts,
        // spacing and widgets) so 1.0 renders at roughly 16.5px body.
        const BASE_UI_SCALE: f32 = 1.50;
        ctx.set_zoom_factor(self.settings.ui_scale.clamp(0.7, 1.6) * BASE_UI_SCALE);
        if crate::lifecycle::shutdown_requested() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        self.receive_background_events(ctx);
        self.sync_other_windows(ctx);
        let warnings = crate::persist::take_warnings();
        if !warnings.is_empty() {
            self.error_message = Some(warnings.join("  "));
        }
        // Set by a right-click menu during the previous frame.
        if let Some(args) =
            ctx.data_mut(|data| data.remove_temp::<Vec<String>>(new_window_request()))
        {
            self.spawn_new_window(&args);
        }
        // Embedded fullscreen: the app window itself goes fullscreen and
        // only the video surface is drawn (mpv's own fullscreen property
        // is a no-op for a --wid child). Esc (or playback stopping) exits.
        let esc_exit = self
            .embed
            .as_ref()
            .is_some_and(|e| e.take_fullscreen_exit());
        if self.player_fullscreen
            && (self.player.is_none()
                || esc_exit
                || ctx.input(|i| i.key_pressed(egui::Key::Escape)))
        {
            self.player_fullscreen = false;
            if let Some(embed) = &self.embed {
                embed.set_fullscreen_active(false);
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(false));
        }
        // Q closes PiP (re-embeds + shows Watch). Checked via egui input
        // and via the listener thread's keymap poll (works even when the
        // mpv child holds keyboard focus); both are suppressed while a
        // text field (search box) has focus so typing "q" is safe.
        let text_focused = ctx.memory(|m| m.focused().is_some());
        if let Some(embed) = &self.embed {
            embed.set_q_poll_enabled(!text_focused);
        }
        let pip_close = self.embed.as_ref().is_some_and(|e| e.take_pip_close());
        if self.pip && (pip_close || (!text_focused && ctx.input(|i| i.key_pressed(egui::Key::Q))))
        {
            self.close_pip();
        }
        if !text_focused {
            self.handle_player_keys(ctx);
        }
        if self.player_fullscreen {
            let mut captured: Option<(i32, i32, u32, u32)> = None;
            egui::CentralPanel::default()
                .frame(
                    egui::Frame::default()
                        .fill(Color32::BLACK)
                        .inner_margin(egui::Margin::ZERO),
                )
                .show(ui, |ui| {
                    let rect = ui.available_rect_before_wrap();
                    let ppi = ui.ctx().pixels_per_point();
                    let x = (rect.left() * ppi).round() as i32;
                    let y = (rect.top() * ppi).round() as i32;
                    let right = (rect.right() * ppi).round() as i32;
                    let bottom = (rect.bottom() * ppi).round() as i32;
                    let w = (right - x).max(0) as u32;
                    let h = (bottom - y).max(0) as u32;
                    captured = Some((x, y, w, h));
                    ui.painter()
                        .rect_filled(rect, egui::CornerRadius::ZERO, Color32::BLACK);
                });
            self.video_rect = captured;
            if let Some(embed) = &mut self.embed {
                embed.sync(captured);
            }
            ctx.request_repaint_after(std::time::Duration::from_millis(120));
            return;
        }
        // Esc cancels an in-flight search. The worker thread keeps running
        // yt-dlp to completion (60s cap) but its reply is discarded via the
        // generation counter — the UI is responsive immediately.
        if self.busy && ctx.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.search_generation = self.search_generation.wrapping_add(1);
            if let Some(cancel) = &self.search_cancel {
                cancel.store(true, Ordering::Relaxed);
            }
            self.search_receiver = None;
            self.busy = false;
            self.status_message = "Search cancelled".to_owned();
        }
        self.draw_header(ui);
        self.draw_navigation(ui);

        self.draw_player_panel(ui);

        // Status bar only surfaces errors now (the green playing dot moved
        // into the sidebar under Settings; routine status text is gone).
        if self.error_message.is_some() {
            let mut dismiss = false;
            let mut retry = false;
            egui::Panel::bottom("status")
                .frame(
                    egui::Frame::default()
                        .fill(theme::p().bar)
                        .inner_margin(egui::Margin::symmetric(14, 5)),
                )
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("●").color(theme::p().error));
                        if let Some(error) = &self.error_message {
                            ui.label(
                                RichText::new(error.clone())
                                    .size(9.0)
                                    .color(theme::p().error),
                            );
                        }
                        retry = self.retry.is_some()
                            && self
                                .error_message
                                .as_ref()
                                .is_some_and(|e| e.starts_with("Playback failed"))
                            && ui.small_button("Retry").clicked();
                        dismiss = ui.small_button("✕").on_hover_text("Dismiss").clicked();
                    });
                });
            if retry {
                if let Some((video, position)) = self.retry.take() {
                    self.recovery.reset();
                    self.pending_seek = position;
                    self.current_tab = Tab::Watch;
                    self.play_video(&video);
                }
            } else if dismiss {
                self.error_message = None;
                self.retry = None;
            }
        }

        egui::CentralPanel::default()
            .frame(
                egui::Frame::default()
                    .fill(theme::p().panel)
                    .inner_margin(egui::Margin::symmetric(16, 12)),
            )
            .show(ui, |ui| {
                if self.current_tab == Tab::Watch {
                    // Watch manages its own panes (fixed player,
                    // independently scrolling center column and rail).
                    self.draw_watch(ui);
                    return;
                }
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| match self.current_tab {
                        Tab::Search => self.draw_search(ui),
                        Tab::Trending | Tab::Music | Tab::Gaming | Tab::Movies => {
                            self.draw_trending_tabs(ui)
                        }
                        Tab::Feed | Tab::Shorts | Tab::Live => self.draw_feed(ui, self.current_tab),
                        Tab::Playlists => self.draw_playlists(ui),
                        Tab::History => self.draw_history(ui),
                        Tab::Watch => self.draw_watch(ui),
                        Tab::Channel => self.draw_channel(ui),
                        Tab::Posts => self.draw_posts(ui),
                        Tab::Favorites => self.draw_special_playlist(ui, "favorites", "Favorites"),
                        Tab::WatchLater => {
                            self.draw_special_playlist(ui, "watchLater", "Watch Later")
                        }
                        Tab::Downloads => self.draw_downloads(ui),
                        Tab::Library => self.draw_library(ui),
                        Tab::Settings => self.draw_settings(ui),
                    });
            });

        // On Watch the picker is drawn inline below the player in
        // draw_watch (avoids overlapping the X11 mpv child window).
        if self.current_tab != Tab::Watch {
            self.draw_playlist_picker(ctx);
        }
        self.draw_file_chooser(ctx);
        if let Some((msg, at)) = &self.toast {
            if at.elapsed() < std::time::Duration::from_secs(3) {
                let msg = msg.clone();
                egui::Area::new(egui::Id::unique("toast"))
                    .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -16.0])
                    .order(egui::Order::Foreground)
                    .show(ctx, |ui| {
                        egui::Frame::default()
                            .fill(theme::p().card)
                            .stroke(Stroke::new(1.0_f32, theme::p().border))
                            .corner_radius(egui::CornerRadius::same(6))
                            .inner_margin(egui::Margin::symmetric(14, 8))
                            .show(ui, |ui| {
                                ui.label(RichText::new(msg).size(11.0));
                            });
                    });
            } else {
                self.toast = None;
            }
        }

        // Auto-PiP: leaving the Watch page while embedded playback is
        // running floats the video (instead of unmapping it to audio-only);
        // returning to Watch re-embeds it.
        if self.prev_tab != self.current_tab {
            let playing = self.player.is_some();
            if self.prev_tab == Tab::Watch && self.current_tab != Tab::Watch {
                if playing && self.embed.is_some() && !self.pip {
                    if let Some(embed) = &mut self.embed {
                        embed.set_pip(true);
                    }
                    self.pip = true;
                    self.status_message = "Picture-in-picture — open Watch to re-embed".to_owned();
                }
            } else if self.current_tab == Tab::Watch && self.pip {
                if let Some(embed) = &mut self.embed {
                    embed.set_pip(false);
                }
                self.pip = false;
            }
            if self.current_tab == Tab::Watch && self.prev_tab != Tab::Watch {
                self.watch_origin_tab = self.prev_tab;
            }
            self.prev_tab = self.current_tab;
        }

        // Sync the embedded mpv surface to the Watch-page player rect
        // (skipped in PiP, where the window floats independently).
        if self.embed.is_some() && !self.pip {
            let target = if self.current_tab == Tab::Watch && self.player.is_some() {
                self.video_rect
            } else {
                None
            };
            if let Some(embed) = &mut self.embed {
                embed.sync(target);
            }
        }

        if !self.version_checked
            || self.busy
            || self.music_feed.loading
            || self.gaming_feed.loading
            || self.movies_feed.loading
            || self.trending_feed.loading
            || self.player.is_some()
            || self.import_receiver.is_some()
            || self.screenshot_receiver.is_some()
            || self.feed_receiver.is_some()
            || self.avatar_receiver.is_some()
            || self.posts_receiver.is_some()
            || self.channel_list_receiver.is_some()
            || self.channel_posts_receiver.is_some()
            || self.downloads.iter().any(|task| !task.finished)
        {
            // A paused player only needs its IPC events picked up now and then.
            let paused = self.player.as_ref().is_some_and(|p| p.paused)
                && !self.busy
                && self.downloads.iter().all(|task| task.finished);
            let wait = if paused { 500 } else { 120 };
            ctx.request_repaint_after(std::time::Duration::from_millis(wait));
        }
    }
}

/// Whether mpv, having closed its socket, also exits successfully.
/// Collect what mpv has sent. After it has quit or a load failed, wait a
/// moment for the rest: mpv can deliver its log lines after the failure
/// they explain. True once the channel is closed.
fn drain_events(
    events: &std::sync::mpsc::Receiver<PlayerEvent>,
    quit: bool,
    into: &mut Vec<PlayerEvent>,
) -> bool {
    const PATIENCE: std::time::Duration = std::time::Duration::from_millis(500);
    let mut deadline = quit.then(|| std::time::Instant::now() + PATIENCE);
    loop {
        let next = match deadline {
            Some(deadline) => {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                match events.recv_timeout(left) {
                    Ok(event) => Some(event),
                    Err(RecvTimeoutError::Timeout) => return false,
                    Err(RecvTimeoutError::Disconnected) => None,
                }
            }
            None => match events.try_recv() {
                Ok(event) => Some(event),
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => None,
            },
        };
        match next {
            // The reader's last word; nothing follows it.
            Some(PlayerEvent::Disconnected) | None => return true,
            Some(event) => {
                if matches!(event, PlayerEvent::Failed(_)) {
                    deadline.get_or_insert_with(|| std::time::Instant::now() + PATIENCE);
                }
                into.push(event);
            }
        }
    }
}

fn exited_cleanly(session: &mut PlayerSession) -> bool {
    for _ in 0..50 {
        match session.child.try_wait() {
            Ok(Some(status)) => return status.success(),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    false
}

#[cfg(test)]
mod player_report_tests {
    use super::*;

    #[test]
    fn what_follows_a_failure_is_still_read() {
        let (sender, events) = std::sync::mpsc::channel();
        sender
            .send(PlayerEvent::Failed("loading failed".into()))
            .unwrap();
        let late = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(50));
            sender
                .send(PlayerEvent::ExtractorError("ERROR: why".into()))
                .unwrap();
            sender.send(PlayerEvent::Disconnected).unwrap();
        });
        let mut got = Vec::new();
        assert!(drain_events(&events, false, &mut got));
        assert!(matches!(got.last(), Some(PlayerEvent::ExtractorError(_))));
        late.join().unwrap();
    }

    #[test]
    fn a_running_player_is_not_waited_for() {
        let (sender, events) = std::sync::mpsc::channel();
        sender.send(PlayerEvent::Loaded).unwrap();
        let mut got = Vec::new();
        assert!(!drain_events(&events, false, &mut got));
        assert_eq!(got.len(), 1);
    }
}
