//! Browse pages: header/sidebar chrome, Home/Search/Feed/category/
//! history pages and their shared row/grid widgets.

use super::*;

impl VeytuneApp {
    pub(super) fn draw_header(&mut self, ctx: &egui::Context) {
        let mut submit = false;
        let mut go_feed = false;
        let mut go_library = false;
        let mut toggle_sidebar = false;
        let mut new_window = false;
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::default()
                    .fill(Color32::from_rgb(15, 15, 15))
                    .inner_margin(egui::Margin::symmetric(10, 3)),
            )
            .show(ctx, |ui| {
                // Absolute slots (left group / centred pill / right group):
                // the pill is centred on the panel rect itself, so it stays
                // dead-centre at every window width. Flow-layout slots
                // drifted it left (measured ~240px off-centre).
                let avail = ui.available_rect_before_wrap();
                let row_h = 26.0;
                let (row, _) = ui.allocate_exact_size(
                    egui::Vec2::new(avail.width(), row_h),
                    egui::Sense::hover(),
                );
                let side_w = 260.0;
                {
                    let mut left = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(egui::Rect::from_min_size(
                                row.min,
                                egui::Vec2::new(side_w, row_h),
                            ))
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    if left
                        .add(
                            egui::Button::new(RichText::new("☰").size(13.0))
                                .fill(Color32::TRANSPARENT),
                        )
                        .clicked()
                    {
                        toggle_sidebar = true;
                    }
                    left.add_space(4.0);
                    // Logo: custom gear/play emblem (embedded asset),
                    // falling back to the red play badge.
                    if let Some(logo) = &self.header_logo {
                        let (rect, _) =
                            left.allocate_exact_size(egui::Vec2::splat(26.0), egui::Sense::hover());
                        left.painter().image(
                            logo.id(),
                            rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            Color32::WHITE,
                        );
                    } else {
                        egui::Frame::default()
                            .fill(Color32::from_rgb(255, 0, 51))
                            .inner_margin(egui::Margin::symmetric(6, 3))
                            .show(&mut left, |ui| {
                                ui.label(
                                    RichText::new("▶").color(Color32::WHITE).size(9.0).strong(),
                                );
                            });
                    }
                    left.label(
                        RichText::new("Veytune")
                            .size(14.0)
                            .strong()
                            .color(Color32::from_rgb(241, 241, 241)),
                    );
                }
                {
                    // Keep the pill clear of the left logo group (~185px)
                    // and the right icon group at narrow widths: centred
                    // pill edges must stay >=185px from the left edge and
                    // symmetrically from the right edge.
                    let pill_w = (row.width() - 370.0).clamp(60.0, 440.0);
                    let pill_rect =
                        egui::Rect::from_center_size(row.center(), egui::Vec2::new(pill_w, row_h));
                    let mut pill = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(pill_rect)
                            .layout(Layout::centered_and_justified(egui::Direction::LeftToRight)),
                    );
                    egui::Frame::default()
                        .fill(Color32::from_rgb(18, 18, 18))
                        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(48, 48, 48)))
                        .corner_radius(egui::CornerRadius::same(3))
                        .inner_margin(egui::Margin::symmetric(8, 2))
                        .show(&mut pill, |ui| {
                            ui.horizontal(|ui| {
                                let response = ui.add(
                                    egui::TextEdit::singleline(&mut self.query)
                                        .frame(false)
                                        .hint_text("Search")
                                        .desired_width((pill_w - 68.0).max(60.0)),
                                );
                                if response.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    submit = true;
                                }
                                if ui
                                    .add(
                                        egui::Button::new("🔍")
                                            .small()
                                            .fill(Color32::from_rgb(34, 34, 34)),
                                    )
                                    .clicked()
                                {
                                    submit = true;
                                }
                            });
                        });
                }
                {
                    let mut right = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(egui::Rect::from_min_size(
                                egui::pos2(row.right() - side_w, row.top()),
                                egui::Vec2::new(side_w, row_h),
                            ))
                            .layout(Layout::right_to_left(Align::Center)),
                    );
                    // Avatar button -> Library.
                    if right
                        .add(
                            egui::Button::new(RichText::new("F").strong())
                                .fill(Color32::from_rgb(39, 39, 39)),
                        )
                        .clicked()
                    {
                        go_library = true;
                    }
                    if right
                        .add(egui::Button::new("🔔").fill(Color32::TRANSPARENT))
                        .clicked()
                    {
                        go_feed = true;
                    }
                    if right
                        .add(egui::Button::new("⧉").fill(Color32::TRANSPARENT))
                        .on_hover_text("Open new window")
                        .clicked()
                    {
                        new_window = true;
                    }
                }
            });
        if toggle_sidebar {
            self.sidebar_collapsed = !self.sidebar_collapsed;
        }
        if new_window {
            self.spawn_new_window();
        }
        if go_feed {
            self.current_tab = Tab::Feed;
        }
        if go_library {
            self.current_tab = Tab::Library;
            self.refresh_library_files();
        }
        if submit {
            // start_search supersedes any in-flight search (cancels its
            // yt-dlp child; the generation guard discards its reply), so
            // Enter/🔍 stay responsive while a search is running instead
            // of being silently swallowed.
            self.start_search();
        }
    }

    pub(super) fn draw_navigation(&mut self, ctx: &egui::Context) {
        // Auto-collapse on narrow windows (the manual toggle is honoured
        // again as soon as the window is wide enough).
        let auto_collapsed = ctx.available_rect().width() < 720.0;
        let collapsed = self.sidebar_collapsed || auto_collapsed;
        let width = if collapsed {
            crate::player::SIDEBAR_W_COLLAPSED
        } else {
            crate::player::SIDEBAR_W_EXPANDED
        };
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(width)
            .frame(
                egui::Frame::default()
                    .fill(Color32::from_rgb(15, 15, 15))
                    .inner_margin(egui::Margin::symmetric(6, 6)),
            )
            .show(ctx, |ui| {
                ui.vertical(|ui| {
                    self.sidebar_item(ui, collapsed, Tab::Search, "⌂", "Home");
                    self.sidebar_item(ui, collapsed, Tab::Music, "♫", "Music");
                    self.sidebar_item(ui, collapsed, Tab::Gaming, "🎮", "Gaming");
                    self.sidebar_item(ui, collapsed, Tab::Movies, "🎬", "Movies");
                    self.sidebar_item(ui, collapsed, Tab::Feed, "▦", "Subscriptions");
                    self.sidebar_item(ui, collapsed, Tab::Playlists, "≣", "Playlists");
                    self.sidebar_item(ui, collapsed, Tab::History, "◷", "History");
                    self.sidebar_item(ui, collapsed, Tab::Downloads, "↓", "Downloads");
                    self.sidebar_item(ui, collapsed, Tab::Library, "▤", "Library");
                    self.sidebar_item(ui, collapsed, Tab::Posts, "✉", "Posts");
                    self.sidebar_item(ui, collapsed, Tab::Favorites, "♥", "Favorites");
                    self.sidebar_item(ui, collapsed, Tab::WatchLater, "🕐", "Watch Later");
                    ui.separator();
                    self.sidebar_item(ui, collapsed, Tab::Settings, "⚙", "Settings");
                    if self.player.is_some() {
                        ui.add_space(4.0);
                        let (rect, _) = ui.allocate_exact_size(
                            egui::Vec2::new(ui.available_width(), 12.0),
                            egui::Sense::hover(),
                        );
                        let cx = if collapsed {
                            rect.center().x
                        } else {
                            rect.left() + 18.0
                        };
                        ui.painter().circle_filled(
                            egui::pos2(cx, rect.center().y),
                            4.5,
                            Color32::from_rgb(80, 200, 120),
                        );
                    }
                    if !collapsed {
                        ui.add_space(10.0);
                        ui.label(
                            RichText::new(format!(
                                "{} subscriptions · {} playlists",
                                self.library.subscriptions.len(),
                                self.library.playlists.len()
                            ))
                            .size(9.0)
                            .color(Color32::from_gray(120)),
                        );
                    }
                });
            });
    }

    pub(super) fn sidebar_item(
        &mut self,
        ui: &mut egui::Ui,
        collapsed: bool,
        tab: Tab,
        icon: &str,
        label: &str,
    ) {
        let selected =
            self.current_tab == tab || (tab == Tab::Search && self.current_tab == Tab::Watch);
        let fill = if selected {
            Color32::from_rgb(39, 39, 39)
        } else {
            Color32::TRANSPARENT
        };
        let clicked = if collapsed {
            let mut clicked = false;
            ui.vertical_centered(|ui| {
                if ui
                    .add_sized(
                        [32.0, 26.0],
                        egui::Button::new(RichText::new(icon).size(13.0)).fill(fill),
                    )
                    .clicked()
                {
                    clicked = true;
                }
                // Icon-only in compact mode (no text label under the icon).
            });
            clicked
        } else {
            // Left-aligned row (Button centres its text): custom paint.
            let (rect, response) = ui.allocate_exact_size(
                egui::Vec2::new(ui.available_width(), 30.0),
                egui::Sense::click(),
            );
            let painter = ui.painter().clone();
            if selected || response.hovered() {
                painter.rect_filled(rect, egui::CornerRadius::same(3), fill);
            }
            let font = egui::FontId::proportional(11.0);
            let text_color = Color32::from_rgb(241, 241, 241);
            let icon_galley = painter.layout_no_wrap(icon.to_owned(), font.clone(), text_color);
            painter.galley(
                egui::pos2(
                    rect.left() + 12.0,
                    rect.center().y - icon_galley.size().y / 2.0,
                ),
                icon_galley,
                text_color,
            );
            let label_galley = painter.layout_no_wrap(label.to_owned(), font, text_color);
            painter.galley(
                egui::pos2(
                    rect.left() + 40.0,
                    rect.center().y - label_galley.size().y / 2.0,
                ),
                label_galley,
                text_color,
            );
            response.clicked()
        };
        if clicked {
            // Clicking Home while a video is playing in PiP goes back
            // to the playing player (Watch tab; the tab-transition logic
            // in update() re-embeds the floating window) instead of the
            // Home feed.
            if tab == Tab::Search && self.pip && self.player.is_some() {
                self.close_pip();
                return;
            }
            self.current_tab = tab;
            if tab == Tab::Search {
                self.searched = false;
            }
            // The one place a directory scan is warranted: entering the tab.
            if tab == Tab::Library {
                self.refresh_library_files();
            }
        }
    }

    /// YouTube-style responsive card grid. Returns the clicked video.
    pub(super) fn draw_video_grid(&self, ui: &mut egui::Ui, videos: &[Video]) -> Option<Video> {
        let avail = ui.available_width();
        let cols = ((avail / 240.0) as usize).clamp(1, 6);
        let gap = 14.0;
        let card_w = ((avail - gap * (cols - 1) as f32) / cols as f32).max(150.0);
        let mut clicked = None;
        for chunk in videos.chunks(cols) {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for video in chunk {
                    let texture = self.thumbnails.get(&video.id).map(|(h, s)| (h, *s));
                    if draw_video_card(ui, video, texture, card_w) {
                        clicked = Some(video.clone());
                    }
                }
            });
            ui.add_space(18.0);
        }
        clicked
    }

    pub(super) fn queue_thumbnails(&mut self, ctx: &egui::Context, videos: &[Video]) {
        let items: Vec<(String, String)> = videos
            .iter()
            .map(|v| (v.id.clone(), v.thumbnail.clone().unwrap_or_default()))
            .collect();
        self.request_thumbnails(ctx, &items);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn search_row_texts(
        &mut self,
        ui: &mut egui::Ui,
        video: &Video,
        index: usize,
        open_index: &mut Option<usize>,
        download_index: &mut Option<usize>,
        list_index: &mut Option<usize>,
        subscribe_index: &mut Option<usize>,
    ) {
        let title_resp = ui.add(
            egui::Label::new(RichText::new(video.title.as_str()).size(13.0).strong())
                .sense(egui::Sense::click()),
        );
        if title_resp.clicked() {
            *open_index = Some(index);
        }
        let views = video
            .view_count
            .map(|n| format!("{} views", fmt_compact(n)))
            .unwrap_or_else(|| "views unavailable".to_owned());
        let age = video.timestamp.map(age_label).unwrap_or_default();
        let meta = if age.is_empty() {
            views
        } else {
            format!("{views} · {age}")
        };
        ui.label(
            RichText::new(meta)
                .size(10.0)
                .color(Color32::from_rgb(170, 170, 170)),
        );
        ui.add_space(4.0);
        let channel = if video.uploader.is_empty() {
            "Unknown channel"
        } else {
            video.uploader.as_str()
        };
        ui.horizontal(|ui| {
            draw_avatar(ui, channel, 22.0);
            ui.label(
                RichText::new(channel)
                    .size(10.0)
                    .color(Color32::from_rgb(170, 170, 170)),
            );
        });
        if !video.chapters.is_empty() || !video.caption_languages.is_empty() {
            let mut extra = Vec::new();
            if !video.chapters.is_empty() {
                extra.push(format!("{} chapters", video.chapters.len()));
            }
            if !video.caption_languages.is_empty() {
                extra.push(format!(
                    "Captions: {}",
                    video
                        .caption_languages
                        .iter()
                        .take(4)
                        .cloned()
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
            ui.label(
                RichText::new(extra.join(" · "))
                    .size(10.0)
                    .color(Color32::from_rgb(170, 170, 170)),
            );
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            if ui.small_button("▶ Watch").clicked() {
                *open_index = Some(index);
            }
            if ui.small_button("Download").clicked() {
                *download_index = Some(index);
            }
            if ui.small_button("+ List").clicked() {
                *list_index = Some(index);
            }
            let already = video
                .channel_id
                .as_ref()
                .is_some_and(|cid| self.library.subscriptions.iter().any(|c| &c.id == cid));
            if video.channel_id.is_some() && !already && ui.small_button("Subscribe").clicked() {
                *subscribe_index = Some(index);
            }
        });
    }

    pub(super) fn feed_mut(&mut self, kind: CategoryKind) -> &mut CategoryFeed {
        match kind {
            CategoryKind::Music => &mut self.music_feed,
            CategoryKind::Gaming => &mut self.gaming_feed,
            CategoryKind::Movies => &mut self.movies_feed,
        }
    }

    pub(super) fn start_category(&mut self, kind: CategoryKind) {
        if self.feed_mut(kind).loading {
            return;
        }
        let (sender, receiver) = mpsc::channel();
        let ytdlp = self.ytdlp.clone();
        let invidious = self
            .settings
            .invidious_enabled
            .then(|| self.settings.invidious_instance.clone());
        self.feed_mut(kind).error = None;
        self.workers.spawn(move || {
            let result = match &invidious {
                Some(instance) => match kind {
                    CategoryKind::Music => crate::invidious::music(instance, 24),
                    CategoryKind::Gaming => crate::invidious::gaming(instance, 24),
                    CategoryKind::Movies => crate::invidious::movies(instance, 24),
                },
                None => match kind {
                    CategoryKind::Music => ytdlp.music(24),
                    CategoryKind::Gaming => ytdlp.gaming(24),
                    CategoryKind::Movies => ytdlp.movies(24),
                },
            }
            .map_err(|e| e.to_string());
            let _ = sender.send(result);
        });
        let feed = self.feed_mut(kind);
        feed.receiver = Some(receiver);
        feed.loading = true;
        feed.tried = true;
        self.status_message = format!("Loading {}…", kind.label());
    }

    pub(super) fn draw_category(&mut self, ui: &mut egui::Ui, kind: CategoryKind) {
        let (tried, loading) = {
            let feed = self.feed_mut(kind);
            (feed.tried, feed.loading)
        };
        if !tried && !loading {
            self.start_category(kind);
        }
        ui.label(
            RichText::new(kind.title())
                .size(15.0)
                .strong()
                .color(Color32::from_rgb(241, 241, 241)),
        );
        ui.horizontal(|ui| {
            let loading_now = self.feed_mut(kind).loading;
            if ui
                .add_enabled(!loading_now, egui::Button::new("↻ Refresh"))
                .clicked()
            {
                self.start_category(kind);
            }
            if loading_now {
                ui.spinner();
            }
        });
        ui.add_space(10.0);
        let (empty, loading_now, error) = {
            let feed = self.feed_mut(kind);
            (feed.videos.is_empty(), feed.loading, feed.error.clone())
        };
        if empty && !loading_now {
            if let Some(error) = error {
                ui.label(
                    RichText::new(format!("Could not load {}: {error}", kind.label()))
                        .color(Color32::from_rgb(240, 120, 110)),
                );
                ui.label(
                    RichText::new(format!(
                        "{} loads from YouTube search (US) by default, or via a configured Invidious instance (Settings → type={}, region US). Retry if the network hiccups.",
                        kind.title(), kind.label()
                    ))
                    .color(Color32::from_gray(160)),
                );
            } else {
                ui.label(
                    RichText::new("Nothing loaded yet — press Refresh.")
                        .color(Color32::from_gray(160)),
                );
            }
            return;
        }
        let snapshot = self.feed_mut(kind).videos.clone();
        self.queue_thumbnails(ui.ctx(), &snapshot);
        if let Some(video) = self.draw_video_grid(ui, &snapshot) {
            self.open_watch(video, snapshot);
        }
    }

    pub(super) fn draw_history(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new(format!("Watch history ({})", self.library.history.len()))
                .size(15.0)
                .strong()
                .color(Color32::from_rgb(241, 241, 241)),
        );
        ui.horizontal(|ui| {
            if self.history_confirm_clear {
                if ui
                    .add(egui::Button::new(
                        RichText::new("Confirm clear all").color(Color32::from_rgb(255, 120, 110)),
                    ))
                    .clicked()
                {
                    self.library.clear_history();
                    self.save_library_best_effort();
                    self.history_confirm_clear = false;
                    self.status_message = "History cleared".to_owned();
                }
                if ui.button("Cancel").clicked() {
                    self.history_confirm_clear = false;
                }
            } else if !self.library.history.is_empty() && ui.button("Clear all").clicked() {
                self.history_confirm_clear = true;
            }
        });
        ui.add_space(10.0);
        if self.library.history.is_empty() {
            ui.label(
                RichText::new("Nothing here yet — videos you play are recorded automatically. Imported legacy history appears here too.")
                    .color(Color32::from_gray(160)),
            );
            return;
        }
        let entries = self.library.history.clone();
        let snapshot: Vec<Video> = entries
            .iter()
            .map(|h| Video {
                id: h.video_id.clone(),
                title: h.title.clone(),
                url: format!("https://www.youtube.com/watch?v={}", h.video_id),
                uploader: h.author.clone(),
                duration: h.duration,
                thumbnail: Some(crate::model::canonical_thumbnail_url(&h.video_id)),
                channel_id: Some(h.author_id.clone()),
                view_count: h.view_count,
                timestamp: if h.time_watched > 0 {
                    Some(h.time_watched)
                } else {
                    None
                },
                ..Video::default()
            })
            .collect();
        self.queue_thumbnails(ui.ctx(), &snapshot);

        let mut open_index: Option<usize> = None;
        let mut remove_index: Option<usize> = None;
        for (index, (entry, video)) in entries.iter().zip(snapshot.iter()).enumerate() {
            ui.horizontal(|ui| {
                let clicked = draw_thumbnail(
                    ui,
                    video,
                    self.thumbnails.get(&video.id).map(|(h, s)| (h, *s)),
                    200.0,
                );
                if clicked {
                    open_index = Some(index);
                }
                ui.add_space(10.0);
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 60.0).max(120.0));
                    let resp = ui.add(
                        egui::Label::new(RichText::new(video.title.as_str()).size(11.5).strong())
                            .sense(egui::Sense::click()),
                    );
                    if resp.clicked() {
                        open_index = Some(index);
                    }
                    let author = if entry.author.is_empty() {
                        "Unknown channel"
                    } else {
                        &entry.author
                    };
                    let when = if entry.time_watched > 0 {
                        format!(" · {}", age_label(entry.time_watched))
                    } else {
                        String::new()
                    };
                    ui.label(
                        RichText::new(format!("{author}{when}"))
                            .size(10.0)
                            .color(Color32::from_rgb(170, 170, 170)),
                    );
                    if let (Some(progress), Some(duration)) = (entry.watch_progress, entry.duration)
                    {
                        if duration > 0.0 {
                            let frac = (progress / duration).clamp(0.0, 1.0) as f32;
                            ui.add(egui::ProgressBar::new(frac).desired_height(5.0));
                            ui.label(
                                RichText::new(format!(
                                    "{} watched",
                                    crate::player::format_time(progress)
                                ))
                                .size(9.5)
                                .color(Color32::from_gray(150)),
                            );
                        }
                    }
                });
                if ui.small_button("✕").clicked() {
                    remove_index = Some(index);
                }
            });
            ui.add_space(10.0);
        }
        if let Some(index) = remove_index {
            if let Some(entry) = entries.get(index) {
                if self.library.remove_history(&entry.video_id.clone()) {
                    self.save_library_best_effort();
                    self.status_message = "Removed from history".to_owned();
                }
            }
        }
        if let Some(index) = open_index {
            if let Some(video) = snapshot.get(index).cloned() {
                self.open_watch(video, snapshot.clone());
            }
        }
    }

    /// Open a channel page (from the Watch channel row): fetch its
    /// latest videos via the embedded-JS backend when enabled
    /// (yt-dlp fallback inside that worker), else yt-dlp directly.
    pub(super) fn open_channel(&mut self, channel_id: String, name: String) {
        if channel_id.trim().is_empty() {
            return;
        }
        self.channel_page = Some((channel_id.clone(), name));
        self.channel_videos.clear();
        self.current_tab = Tab::Channel;
        let (tx, rx) = mpsc::channel();
        self.channel_receiver = Some(rx);
        if self.settings.ytjs_enabled {
            let _ = self.ytjs_sender.send(crate::ytjs::YtJsJob::ChannelVideos {
                channel_id: channel_id.clone(),
                ytdlp: self.ytdlp.clone(),
                reply: tx,
            });
        } else {
            let ytdlp = self.ytdlp.clone();
            self.workers.spawn(move || {
                let result = ytdlp
                    .channel_videos(&channel_id, 30)
                    .map_err(|e| e.to_string());
                let _ = tx.send((channel_id, result));
            });
        }
    }

    pub(super) fn draw_channel(&mut self, ui: &mut egui::Ui) {
        let Some((channel_id, name)) = self.channel_page.clone() else {
            ui.label("No channel selected.");
            return;
        };
        let mut back = false;
        let mut toggle_subscribe = false;
        ui.horizontal(|ui| {
            if ui.small_button("← Back").clicked() {
                back = true;
            }
            draw_avatar(ui, &name, 40.0);
            ui.add_space(8.0);
            ui.vertical(|ui| {
                ui.label(RichText::new(name.clone()).size(14.0).strong());
                ui.label(
                    RichText::new(channel_id.clone())
                        .size(9.0)
                        .color(Color32::from_gray(140)),
                );
            });
        });
        ui.add_space(8.0);
        let subscribed = self
            .library
            .subscriptions
            .iter()
            .any(|c| c.id == channel_id);
        if ui
            .small_button(if subscribed {
                "Subscribed ✓"
            } else {
                "Subscribe"
            })
            .clicked()
        {
            toggle_subscribe = true;
        }
        ui.add_space(12.0);
        if self.channel_receiver.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading channel videos…");
            });
        } else if self.channel_videos.is_empty() {
            ui.label("No videos found for this channel.");
        } else if let Some(video) = self.draw_video_grid(ui, &self.channel_videos.clone()) {
            let queue = self.channel_videos.clone();
            self.open_watch(video, queue);
        }
        if back {
            self.current_tab = if self.watch.is_some() {
                Tab::Watch
            } else {
                Tab::Search
            };
        }
        if toggle_subscribe {
            if subscribed {
                if self.library.unsubscribe(&channel_id) {
                    self.save_library_best_effort();
                    self.status_message = "Unsubscribed".to_owned();
                }
            } else {
                self.subscribe(channel_id.clone(), name.clone());
            }
        }
    }

    /// Community posts from subscribed channels (legacy cache import;
    /// live fetching is unavailable — YouTube restricts community-tab
    /// extraction, so this page is cache-backed like the feed).
    pub(super) fn draw_posts(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Community posts").size(14.0).strong());
        ui.label(
            RichText::new(
                "Latest posts from subscribed channels (imported legacy cache — use Settings → Import legacy to fill this page).",
            )
            .size(9.0)
            .color(Color32::from_gray(140)),
        );
        ui.add_space(10.0);
        if self.library.community_posts.is_empty() {
            ui.label("No community posts cached yet.");
            return;
        }
        let posts = self.library.community_posts.clone();
        let mut thumb_reqs: Vec<(String, String)> = Vec::new();
        for post in &posts {
            for (i, url) in post.image_urls.iter().enumerate() {
                let key = if i == 0 {
                    post.post_id.clone()
                } else {
                    format!("{}#{i}", post.post_id)
                };
                thumb_reqs.push((key, url.clone()));
            }
        }
        self.request_thumbnails(ui.ctx(), &thumb_reqs);
        let mut open_video: Option<Video> = None;
        for post in &posts {
            let expanded = self.expanded_posts.contains(&post.post_id);
            egui::Frame::default()
                .fill(Color32::from_rgb(24, 25, 30))
                .stroke(Stroke::new(1.0_f32, Color32::from_rgb(42, 44, 52)))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        draw_avatar(ui, &post.author, 32.0);
                        ui.add_space(8.0);
                        ui.vertical(|ui| {
                            ui.label(RichText::new(post.author.clone()).size(11.5).strong());
                            let mut meta = String::new();
                            if let Some(ms) = post.published_ms {
                                meta.push_str(&age_label(ms / 1000));
                            }
                            if let Some(v) = post.vote_count {
                                if !meta.is_empty() {
                                    meta.push_str(" · ");
                                }
                                meta.push_str(&format!("{v} votes"));
                            }
                            if let Some(c) = post.comment_count {
                                if !meta.is_empty() {
                                    meta.push_str(" · ");
                                }
                                meta.push_str(&format!("{c} comments"));
                            }
                            if !meta.is_empty() {
                                ui.label(
                                    RichText::new(meta).size(9.0).color(Color32::from_gray(160)),
                                );
                            }
                        });
                    });
                    ui.add_space(6.0);
                    let text = if expanded {
                        post.text.clone()
                    } else {
                        let mut lines = post.text.lines();
                        let head: Vec<&str> = lines.by_ref().take(6).collect();
                        let joined = head.join("\n");
                        if lines.next().is_some() {
                            format!("{joined}\n…")
                        } else {
                            joined
                        }
                    };
                    ui.label(RichText::new(text).size(10.0));
                    let image_keys: Vec<String> = post
                        .image_urls
                        .iter()
                        .enumerate()
                        .map(|(i, _)| {
                            if i == 0 {
                                post.post_id.clone()
                            } else {
                                format!("{}#{i}", post.post_id)
                            }
                        })
                        .collect();
                    let shown_count = if expanded {
                        image_keys.len()
                    } else {
                        image_keys.len().min(1)
                    };
                    for key in &image_keys[..shown_count] {
                        if let Some((tex, size)) = self.thumbnails.get(key) {
                            ui.add_space(6.0);
                            let avail_w = ui.available_width().min(560.0);
                            let aspect = size.x / size.y.max(1.0);
                            let w = avail_w.min(300.0 * aspect);
                            let h = w / aspect;
                            let (rect, _) =
                                ui.allocate_exact_size(egui::Vec2::new(w, h), egui::Sense::hover());
                            ui.painter().image(
                                tex.id(),
                                rect,
                                cover_uv(*size, rect),
                                Color32::WHITE,
                            );
                        }
                    }
                    if !post.poll_options.is_empty() {
                        ui.add_space(6.0);
                        let total = post
                            .poll_total_votes
                            .map(|t| format!(" · {t} votes"))
                            .unwrap_or_default();
                        ui.label(RichText::new(format!("Poll{total}")).size(10.0).strong());
                        for opt in &post.poll_options {
                            ui.label(format!("• {opt}"));
                        }
                    }
                    if let Some(vid) = &post.video_id {
                        ui.add_space(6.0);
                        if ui.small_button("▶ Watch video").clicked() {
                            open_video = Some(Video {
                                id: vid.clone(),
                                title: post.text.lines().next().unwrap_or_default().to_owned(),
                                uploader: post.author.clone(),
                                ..Default::default()
                            });
                        }
                    }
                    let expandable = post.text.lines().count() > 6 || post.image_urls.len() > 1;
                    if expandable {
                        ui.add_space(4.0);
                        if ui
                            .small_button(if expanded { "Show less" } else { "Show more" })
                            .clicked()
                        {
                            if expanded {
                                self.expanded_posts.remove(&post.post_id);
                            } else {
                                self.expanded_posts.insert(post.post_id.clone());
                            }
                        }
                    }
                });
            ui.add_space(10.0);
        }
        if let Some(video) = open_video {
            self.open_watch(video, vec![]);
        }
    }

    /// Built-in playlist page (Favorites / Watch Later): ensures the
    /// protected playlist exists, then shows its videos as a grid.
    pub(super) fn draw_special_playlist(&mut self, ui: &mut egui::Ui, id: &str, title: &str) {
        if self.library.ensure_builtin_playlist(id, title) {
            self.save_library_best_effort();
        }
        let playlist = self
            .library
            .playlists
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .unwrap_or_default();
        ui.label(RichText::new(title).size(15.0).strong());
        ui.label(
            RichText::new(format!("{} videos", playlist.videos.len()))
                .size(9.0)
                .color(Color32::from_gray(140)),
        );
        ui.add_space(12.0);
        if playlist.videos.is_empty() {
            ui.label(format!(
                "No videos yet — use “+ List” on a video and pick {title}, or the Watch Later button on the Watch page."
            ));
            return;
        }
        let videos: Vec<Video> = playlist
            .videos
            .iter()
            .map(|pv| Video {
                id: pv.video_id.clone(),
                title: pv.title.clone(),
                uploader: pv.author.clone(),
                channel_id: if pv.author_id.is_empty() {
                    None
                } else {
                    Some(pv.author_id.clone())
                },
                duration: pv.duration,
                ..Default::default()
            })
            .collect();
        self.queue_thumbnails(ui.ctx(), &videos);
        if let Some(video) = self.draw_video_grid(ui, &videos) {
            self.open_watch(video, videos.clone());
        }
    }

    pub(super) fn draw_search(&mut self, ui: &mut egui::Ui) {
        if self.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Searching YouTube via yt-dlp…");
            });
            ui.add_space(10.0);
        }
        if !self.searched {
            // Home: topic chips + recommended grid (latest subscription
            // videos when available — the cache we already maintain).
            let mut go_feed = false;
            let mut go_downloads = false;
            ui.horizontal(|ui| {
                let chip = |ui: &mut egui::Ui, label: &str, selected: bool| -> bool {
                    ui.add(
                        egui::Button::new(RichText::new(label).size(10.0))
                            .fill(if selected {
                                Color32::from_rgb(241, 241, 241)
                            } else {
                                Color32::from_rgb(39, 39, 39)
                            })
                            .corner_radius(egui::CornerRadius::same(3)),
                    )
                    .clicked()
                };
                chip(ui, "All", true);
                if chip(ui, "Subscriptions", false) {
                    go_feed = true;
                }
                if chip(ui, "Downloads", false) {
                    go_downloads = true;
                }
                ui.label(
                    RichText::new("Latest from your subscriptions")
                        .size(9.0)
                        .color(Color32::from_gray(140)),
                );
            });
            if go_feed {
                self.current_tab = Tab::Feed;
                return;
            }
            if go_downloads {
                self.current_tab = Tab::Downloads;
                return;
            }
            ui.add_space(12.0);
            let snapshot = self.feed_snapshot(24);
            self.queue_thumbnails(ui.ctx(), &snapshot);
            if snapshot.is_empty() {
                ui.label(
                    RichText::new("Search for videos above, or import your legacy FreeTube data (Settings) to fill Home with your subscriptions.")
                        .color(Color32::from_gray(160))
                        .size(11.0),
                );
            } else if let Some(video) = self.draw_video_grid(ui, &snapshot) {
                self.open_watch(video, snapshot);
            }
            return;
        }

        // Search results: YouTube-style wide rows.
        let snapshot = self.videos.clone();
        self.queue_thumbnails(ui.ctx(), &snapshot);
        let mut open_index: Option<usize> = None;
        let mut download_index: Option<usize> = None;
        let mut list_index: Option<usize> = None;
        let mut subscribe_index: Option<usize> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for (index, video) in snapshot.iter().enumerate() {
                    let row_w = ui.available_width();
                    if row_w < 680.0 {
                        // Narrow window: stack thumbnail over text (YouTube mobile style).
                        ui.vertical(|ui| {
                            let clicked = draw_thumbnail(
                                ui,
                                video,
                                self.thumbnails.get(&video.id).map(|(h, s)| (h, *s)),
                                row_w,
                            );
                            if clicked {
                                open_index = Some(index);
                            }
                            ui.add_space(8.0);
                            self.search_row_texts(
                                ui,
                                video,
                                index,
                                &mut open_index,
                                &mut download_index,
                                &mut list_index,
                                &mut subscribe_index,
                            );
                        });
                    } else {
                        ui.horizontal(|ui| {
                            let thumb_w = (ui.available_width() * 0.36).clamp(200.0, 300.0);
                            let clicked = draw_thumbnail(
                                ui,
                                video,
                                self.thumbnails.get(&video.id).map(|(h, s)| (h, *s)),
                                thumb_w,
                            );
                            if clicked {
                                open_index = Some(index);
                            }
                            ui.add_space(12.0);
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                self.search_row_texts(
                                    ui,
                                    video,
                                    index,
                                    &mut open_index,
                                    &mut download_index,
                                    &mut list_index,
                                    &mut subscribe_index,
                                );
                            });
                        });
                    }
                    ui.add_space(14.0);
                }
                if snapshot.is_empty() && !self.busy {
                    ui.label(
                        RichText::new("No results. Try different terms.")
                            .color(Color32::from_gray(160)),
                    );
                }
            });
        if let Some(index) = open_index {
            if let Some(video) = snapshot.get(index) {
                let video = video.clone();
                self.open_watch(video, snapshot.clone());
            }
        }
        if let Some(index) = download_index {
            if let Some(video) = snapshot.get(index).cloned() {
                self.start_download(video);
            }
        }
        if let Some(index) = list_index {
            if let Some(video) = snapshot.get(index).cloned() {
                self.open_playlist_picker(video);
            }
        }
        if let Some(index) = subscribe_index {
            if let Some(video) = snapshot.get(index).cloned() {
                if let Some(channel_id) = video.channel_id.clone() {
                    let name = if video.uploader.is_empty() {
                        channel_id.clone()
                    } else {
                        video.uploader.clone()
                    };
                    self.subscribe(channel_id, name);
                }
            }
        }
    }

    pub(super) fn draw_feed(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Subscriptions")
                .size(15.0)
                .strong()
                .color(Color32::from_rgb(241, 241, 241)),
        );
        let profile_name = self
            .library
            .active_profile(&self.settings.active_profile)
            .map(|p| p.name.as_str())
            .unwrap_or("All Channels");
        ui.label(
            RichText::new(format!(
                "Latest videos from {} subscribed channels (profile: {}). Cached locally; refresh runs one yt-dlp call per channel.",
                self.active_channel_ids().len(),
                profile_name
            ))
            .size(10.0)
            .color(Color32::from_gray(160)),
        );
        ui.add_space(8.0);
        let refreshing = self.feed_receiver.is_some();
        ui.horizontal(|ui| {
            if ui
                .add_enabled(!refreshing, egui::Button::new("↻ Refresh feeds"))
                .clicked()
            {
                self.start_feed_refresh();
            }
            if refreshing && ui.button("Cancel").clicked() {
                if let Some(cancel) = &self.feed_cancel {
                    cancel.store(true, Ordering::Relaxed);
                }
                self.feed_status = "Cancelling after current channel…".to_owned();
            }
            if !self.feed_status.is_empty() {
                ui.label(
                    RichText::new(&self.feed_status)
                        .size(9.0)
                        .color(Color32::from_gray(160)),
                );
            }
            if refreshing {
                ui.spinner();
            }
        });
        ui.add_space(12.0);

        let snapshot = self.feed_snapshot(60);
        self.queue_thumbnails(ui.ctx(), &snapshot);
        if snapshot.is_empty() {
            ui.label(
                RichText::new("No cached feed videos yet. Import legacy FreeTube data (Settings) or press “Refresh feeds”.")
                    .color(Color32::from_gray(160)),
            );
        } else if let Some(video) = self.draw_video_grid(ui, &snapshot) {
            self.open_watch(video, snapshot);
        }
    }
}
