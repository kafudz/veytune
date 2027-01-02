//! Browse pages: header/sidebar chrome, Home/Search/Feed/category/
//! history pages and their shared row/grid widgets.

use super::*;

const TRENDING_TABS: [(&str, Tab); 4] = [
    ("Trending", Tab::Trending),
    ("Music", Tab::Music),
    ("Gaming", Tab::Gaming),
    ("Movies", Tab::Movies),
];

/// A row of buttons choosing which part of a page is shown.
fn tab_bar(ui: &mut egui::Ui, tabs: &[(&str, Tab)], shown: &mut Tab) {
    ui.horizontal(|ui| {
        for &(title, tab) in tabs {
            let (color, fill) = if *shown == tab {
                (theme::p().bar, theme::p().text)
            } else {
                (theme::p().text, theme::p().chip)
            };
            let button = egui::Button::new(RichText::new(title).size(11.0).color(color))
                .fill(fill)
                .corner_radius(egui::CornerRadius::same(3))
                .min_size(egui::vec2(72.0, 26.0));
            if ui.add(button).clicked() {
                *shown = tab;
            }
        }
    });
    ui.add_space(12.0);
}

impl VeytuneApp {
    pub(super) fn draw_header(&mut self, ui: &mut egui::Ui) {
        let mut submit = false;
        let mut go_feed = false;
        let mut toggle_sidebar = false;
        let mut new_window = false;
        let mut profile_activate: Option<String> = None;
        let mut profile_remove: Option<String> = None;
        let mut profile_add = false;
        egui::Panel::top("header")
            .frame(
                egui::Frame::default()
                    .fill(theme::p().bar)
                    .inner_margin(egui::Margin::symmetric(10, 3)),
            )
            .show(ui, |ui| {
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
                    // The logo: red badge, then the wordmark. The wordmark
                    // is a white shape, darkened on light themes.
                    let height = 20.0;
                    let ink = if theme::p().light {
                        theme::p().text
                    } else {
                        Color32::WHITE
                    };
                    let ppp = left.ctx().pixels_per_point();
                    let pixels = (height * ppp).round().max(1.0) as u32;
                    for (header, tint) in [
                        (&mut self.header_logo, Color32::WHITE),
                        (&mut self.header_wordmark, ink),
                    ] {
                        let Some(header) = header else { continue };
                        let texture = header.at_height(left.ctx(), pixels);
                        let size = texture.resolution_vec2() / ppp;
                        let (rect, _) = left.allocate_exact_size(size, egui::Sense::hover());
                        // One texel per screen pixel: start on a pixel edge.
                        let min = ((rect.min.to_vec2() * ppp).round() / ppp).to_pos2();
                        let rect = egui::Rect::from_min_size(min, size);
                        let whole =
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
                        left.painter().image(texture.id(), rect, whole, tint);
                    }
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
                        .fill(theme::p().input)
                        .stroke(Stroke::new(1.0_f32, theme::p().border))
                        .corner_radius(egui::CornerRadius::same(3))
                        .inner_margin(egui::Margin::symmetric(8, 2))
                        .show(&mut pill, |ui| {
                            ui.horizontal(|ui| {
                                let response = ui.add(
                                    egui::TextEdit::singleline(&mut self.query)
                                        .frame(egui::Frame::NONE)
                                        .hint_text("Search")
                                        .align(egui::Align2::LEFT_CENTER)
                                        .desired_width((pill_w - 68.0).max(60.0)),
                                );
                                if response.lost_focus()
                                    && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                {
                                    submit = true;
                                }
                                if ui
                                    .add(egui::Button::new("🔍").small().fill(theme::p().chip))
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
                    // Profile button: initial of the active profile.
                    // Toggles the inline profile strip under the header
                    // (popup menus here are unreliable, and can also
                    // hide under the embedded mpv window).
                    let active_profile_name = self
                        .library
                        .active_profile(&self.settings.active_profile)
                        .map(|p| p.name.clone());
                    let initial = active_profile_name
                        .as_deref()
                        .and_then(|name| name.chars().next())
                        .map(|c| c.to_ascii_uppercase().to_string())
                        .unwrap_or_else(|| "F".to_owned());
                    if right
                        .add(
                            egui::Button::new(RichText::new(initial).strong())
                                .fill(theme::p().chip),
                        )
                        .on_hover_text(
                            active_profile_name
                                .as_deref()
                                .unwrap_or("Profile (select or add)"),
                        )
                        .clicked()
                    {
                        self.profile_menu_open = !self.profile_menu_open;
                    }
                    if right
                        .add(egui::Button::new("🔔").fill(Color32::TRANSPARENT))
                        .clicked()
                    {
                        go_feed = true;
                    }
                    if right
                        .add(egui::Button::new("🗗").fill(Color32::TRANSPARENT))
                        .on_hover_text("Open new window")
                        .clicked()
                    {
                        new_window = true;
                    }
                }
                // Inline profile strip (toggled by the avatar button):
                // select a profile, add one, or remove one.
                if self.profile_menu_open {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Profile:").size(10.0).strong());
                        for profile in self.library.profiles.clone() {
                            let active = profile.id == self.settings.active_profile;
                            if ui.selectable_label(active, profile.name.clone()).clicked()
                                && !active
                            {
                                profile_activate = Some(profile.id.clone());
                            }
                            if profile.id != "allChannels"
                                && ui
                                    .small_button("Remove")
                                    .on_hover_text(format!("Remove profile {}", profile.name))
                                    .clicked()
                            {
                                profile_remove = Some(profile.id.clone());
                            }
                        }
                        if self.library.profiles.is_empty() {
                            ui.label(
                                RichText::new("none yet")
                                    .size(10.0)
                                    .color(theme::p().text_dim),
                            );
                        }
                        ui.label(RichText::new("New:").size(10.0));
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.new_profile_name)
                                .desired_width(140.0)
                                .hint_text("Profile name"),
                        );
                        if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                            profile_add = true;
                        }
                        if ui.small_button("Add profile").clicked() {
                            profile_add = true;
                        }
                    });
                }
            });
        if toggle_sidebar {
            self.sidebar_collapsed = !self.sidebar_collapsed;
        }
        if new_window {
            self.spawn_new_window(&[]);
        }
        if go_feed {
            self.current_tab = Tab::Feed;
        }
        if let Some(id) = profile_activate {
            self.activate_profile(id);
        }
        if profile_add {
            self.add_profile_from_input();
        }
        if let Some(id) = profile_remove {
            self.remove_profile_by_id(&id);
        }
        if submit {
            // start_search supersedes any in-flight search (cancels its
            // yt-dlp child; the generation guard discards its reply), so
            // Enter/🔍 stay responsive while a search is running instead
            // of being silently swallowed.
            self.start_search();
        }
    }

    pub(super) fn draw_navigation(&mut self, ui: &mut egui::Ui) {
        // Auto-collapse on narrow windows (the manual toggle is honoured
        // again as soon as the window is wide enough).
        let auto_collapsed = ui.available_rect_before_wrap().width() < 720.0;
        let collapsed = self.sidebar_collapsed || auto_collapsed;
        let width = if collapsed {
            crate::player::SIDEBAR_W_COLLAPSED
        } else {
            crate::player::SIDEBAR_W_EXPANDED
        };
        egui::Panel::left("sidebar")
            .resizable(false)
            .exact_size(width)
            .frame(
                egui::Frame::default()
                    .fill(theme::p().bar)
                    .inner_margin(egui::Margin::symmetric(6, 6)),
            )
            .show(ui, |ui| {
                // Wheel and touchpad still scroll; the bar is not drawn.
                egui::ScrollArea::vertical()
                    .auto_shrink(false)
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                    .show(ui, |ui| {
                        self.sidebar_item(ui, collapsed, Tab::Search, "\u{f015}", "Home");
                        self.sidebar_item(ui, collapsed, Tab::Trending, "\u{f06d}", "Trending");
                        ui.separator();
                        self.sidebar_item(ui, collapsed, Tab::Playlists, "\u{f0ca}", "Playlists");
                        self.sidebar_item(ui, collapsed, Tab::History, "\u{f1da}", "History");
                        self.sidebar_item(ui, collapsed, Tab::Downloads, "\u{f019}", "Downloads");
                        self.sidebar_item(ui, collapsed, Tab::Library, "\u{f07b}", "Library");
                        self.sidebar_item(ui, collapsed, Tab::Favorites, "\u{f004}", "Favorites");
                        self.sidebar_item(
                            ui,
                            collapsed,
                            Tab::WatchLater,
                            "\u{f017}",
                            "Watch Later",
                        );
                        self.sidebar_item(ui, collapsed, Tab::Settings, "\u{f013}", "Settings");
                        self.sidebar_channels(ui, collapsed);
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
                                theme::p().success,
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
                                .color(theme::p().text_muted),
                            );
                        }
                    });
            });
    }

    /// Subscribed channels with their pictures.
    fn sidebar_channels(&mut self, ui: &mut egui::Ui, collapsed: bool) {
        if self.library.subscriptions.is_empty() {
            return;
        }
        ui.separator();
        if !collapsed {
            ui.label(RichText::new("Channels").size(10.0).strong());
        }
        let mut channels: Vec<_> = self.library.subscriptions.iter().collect();
        channels.sort_by_cached_key(|c| c.name.to_lowercase());
        let mut open = None;
        let mut unsubscribe = None;
        let mut visible = Vec::new();
        for channel in &channels {
            let (rect, response) = ui.allocate_exact_size(
                egui::Vec2::new(ui.available_width(), 28.0),
                egui::Sense::click(),
            );
            if !ui.is_rect_visible(rect) {
                continue;
            }
            let current = self.current_tab == Tab::Channel
                && self
                    .channel_page
                    .as_ref()
                    .is_some_and(|(id, _)| id == &channel.id);
            if current || response.hovered() {
                ui.painter()
                    .rect_filled(rect, egui::CornerRadius::same(3), theme::p().chip);
            }
            let left = if collapsed {
                rect.center().x - 11.0
            } else {
                rect.left() + 6.0
            };
            let picture = egui::Rect::from_min_size(
                egui::pos2(left, rect.center().y - 11.0),
                egui::Vec2::splat(22.0),
            );
            let url = self.avatar_url(&channel.id);
            self.paint_avatar(ui, picture, &channel.id, &channel.name);
            if let Some(url) = url {
                visible.push((avatar_key(&channel.id), url));
            }
            if !collapsed {
                ui.painter()
                    .with_clip_rect(rect.intersect(ui.clip_rect()))
                    .text(
                        egui::pos2(picture.right() + 8.0, rect.center().y),
                        egui::Align2::LEFT_CENTER,
                        &channel.name,
                        egui::FontId::proportional(11.0),
                        theme::p().text,
                    );
            }
            if response.clicked() {
                open = Some((channel.id.clone(), channel.name.clone()));
            }
            response.on_hover_text(&channel.name).context_menu(|ui| {
                if ui.button("Unsubscribe").clicked() {
                    unsubscribe = Some(channel.id.clone());
                    ui.close();
                }
            });
        }
        self.request_thumbnails(ui.ctx(), &visible);
        if let Some((id, name)) = open {
            self.open_channel(id, name);
        }
        if let Some(id) = unsubscribe {
            if self.library.unsubscribe(&id) {
                self.save_library_best_effort();
                self.notify("Unsubscribed".to_owned());
            }
        }
    }

    fn avatar_url(&self, channel_id: &str) -> Option<String> {
        self.channel_avatars.get(channel_id).cloned().or_else(|| {
            self.library
                .subscriptions
                .iter()
                .find(|c| c.id == channel_id)
                .and_then(|c| c.thumbnail.clone())
        })
    }

    /// The channel picture in a circle, or its initial until one arrives.
    fn paint_avatar(&self, ui: &egui::Ui, rect: egui::Rect, channel_id: &str, name: &str) {
        match self.thumbnails.get(&avatar_key(channel_id)) {
            Some((texture, size)) => {
                egui::Image::from_texture(egui::load::SizedTexture::new(texture.id(), *size))
                    .corner_radius(egui::CornerRadius::same((rect.width() / 2.0) as u8))
                    .paint_at(ui, rect);
            }
            None => {
                ui.painter().circle_filled(
                    rect.center(),
                    rect.width() / 2.0,
                    theme::p().chip_hover,
                );
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    name.chars().next().unwrap_or('?').to_uppercase(),
                    egui::FontId::proportional(rect.width() * 0.5),
                    theme::p().text,
                );
            }
        }
    }

    pub(super) fn sidebar_item(
        &mut self,
        ui: &mut egui::Ui,
        collapsed: bool,
        tab: Tab,
        icon: &str,
        label: &str,
    ) {
        let selected = self.current_tab == tab
            || (tab == Tab::Search && self.current_tab == Tab::Watch)
            || (tab == Tab::Trending && TRENDING_TABS.iter().any(|t| t.1 == self.current_tab));
        let fill = if selected {
            theme::p().chip
        } else {
            Color32::TRANSPARENT
        };
        let clicked = if collapsed {
            // Same full-width 28px row (and corner radius) as the
            // channel rows below, so every card background in icon
            // mode spans the sidebar evenly instead of small centred
            // buttons next to full-width channel cards.
            let (rect, response) = ui.allocate_exact_size(
                egui::Vec2::new(ui.available_width(), 28.0),
                egui::Sense::click(),
            );
            let painter = ui.painter().clone();
            if selected || response.hovered() {
                painter.rect_filled(
                    rect,
                    egui::CornerRadius::same(3),
                    if selected {
                        theme::p().chip
                    } else {
                        theme::p().chip_hover
                    },
                );
            }
            let font = egui::FontId::proportional(13.0);
            let icon_galley = painter.layout_no_wrap(icon.to_owned(), font, theme::p().text);
            painter.galley(
                rect.center() - icon_galley.size() / 2.0,
                icon_galley,
                theme::p().text,
            );
            let clicked = response.clicked();
            response.on_hover_text(label);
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
            let text_color = theme::p().text;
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
            if let Some(name) = tab.cli_name() {
                response.context_menu(|ui| {
                    open_in_new_window_item(ui, || vec!["--tab".to_owned(), name.to_owned()]);
                });
            }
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
    pub(super) fn draw_video_grid(&mut self, ui: &mut egui::Ui, videos: &[Video]) -> Option<Video> {
        let avail = ui.available_width();
        let cols = ((avail / 240.0) as usize).clamp(1, 6);
        let gap = 14.0;
        let card_w = ((avail - gap * (cols - 1) as f32) / cols as f32).max(150.0);
        let mut clicked = None;
        let mut visible: Vec<Video> = Vec::new();
        for (row, chunk) in videos.chunks(cols).enumerate() {
            let drawn = lazy_row(ui, ("grid", row, card_w as u32), |ui| {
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
            });
            if drawn {
                visible.extend_from_slice(chunk);
            }
        }
        self.queue_thumbnails(ui.ctx(), &visible);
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
        video_context_menu(&title_resp, video);
        let views = video
            .view_count
            .map(|n| format!("{} views", fmt_compact(n)))
            .unwrap_or_else(|| "views unavailable".to_owned());
        let date = video_date_label(video);
        let meta = if date.is_empty() {
            views
        } else {
            format!("{views} · {date}")
        };
        ui.label(RichText::new(meta).size(10.0).color(theme::p().text_dim));
        ui.add_space(4.0);
        let channel = if video.uploader.is_empty() {
            "Unknown channel"
        } else {
            video.uploader.as_str()
        };
        ui.horizontal(|ui| {
            draw_avatar(ui, channel, 22.0);
            ui.label(RichText::new(channel).size(10.0).color(theme::p().text_dim));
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
                    .color(theme::p().text_dim),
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
            CategoryKind::Trending => &mut self.trending_feed,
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
        self.workers.spawn_background(move || {
            let result = match &invidious {
                Some(instance) => match kind {
                    CategoryKind::Music => crate::invidious::music(instance, 24),
                    CategoryKind::Gaming => crate::invidious::gaming(instance, 24),
                    CategoryKind::Movies => crate::invidious::movies(instance, 24),
                    // Invidious has nothing to offer here any more.
                    CategoryKind::Trending => ytdlp.trending(24),
                },
                None => match kind {
                    CategoryKind::Music => ytdlp.music(24),
                    CategoryKind::Gaming => ytdlp.gaming(24),
                    CategoryKind::Movies => ytdlp.movies(24),
                    CategoryKind::Trending => ytdlp.trending(24),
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

    /// The Trending section: one tab per category.
    pub(super) fn draw_trending_tabs(&mut self, ui: &mut egui::Ui) {
        let mut shown = self.current_tab;
        tab_bar(ui, &TRENDING_TABS, &mut shown);
        self.current_tab = shown;
        let kind = match shown {
            Tab::Music => CategoryKind::Music,
            Tab::Gaming => CategoryKind::Gaming,
            Tab::Movies => CategoryKind::Movies,
            _ => CategoryKind::Trending,
        };
        self.draw_category(ui, kind);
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
                .color(theme::p().text),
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
                        .color(theme::p().error),
                );
                ui.label(
                    RichText::new(format!(
                        "{} loads from YouTube search (US) by default, or via a configured Invidious instance (Settings → type={}, region US). Retry if the network hiccups.",
                        kind.title(), kind.label()
                    ))
                    .color(theme::p().text_dim),
                );
            } else {
                ui.label(
                    RichText::new("Nothing loaded yet — press Refresh.").color(theme::p().text_dim),
                );
            }
            return;
        }
        let snapshot = self.feed_mut(kind).videos.clone();
        if let Some(video) = self.draw_video_grid(ui, &snapshot) {
            self.open_watch(video, snapshot);
        }
    }

    pub(super) fn draw_history(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new(format!("Watch history ({})", self.library.history.len()))
                .size(15.0)
                .strong()
                .color(theme::p().text),
        );
        ui.horizontal(|ui| {
            if self.history_confirm_clear {
                if ui
                    .add(egui::Button::new(
                        RichText::new("Confirm clear all").color(theme::p().error),
                    ))
                    .clicked()
                {
                    self.library.clear_history();
                    self.save_library_best_effort();
                    self.history_confirm_clear = false;
                    self.notify("History cleared".to_owned());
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
                    .color(theme::p().text_dim),
            );
            return;
        }
        let mut open_index: Option<usize> = None;
        let mut remove_index: Option<usize> = None;
        let mut visible = Vec::new();
        for (index, entry) in self.library.history.iter().enumerate() {
            let drawn = lazy_row(ui, ("history", index), |ui| {
                ui.horizontal(|ui| {
                    let video = &history_video(entry);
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
                            egui::Label::new(
                                RichText::new(video.title.as_str()).size(11.5).strong(),
                            )
                            .sense(egui::Sense::click()),
                        );
                        if resp.clicked() {
                            open_index = Some(index);
                        }
                        video_context_menu(&resp, video);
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
                                .color(theme::p().text_dim),
                        );
                        if let (Some(progress), Some(duration)) =
                            (entry.watch_progress, entry.duration)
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
                                    .color(theme::p().text_dim),
                                );
                            }
                        }
                    });
                    if ui.small_button("✕").clicked() {
                        remove_index = Some(index);
                    }
                });
                ui.add_space(10.0);
            });
            if drawn {
                visible.push(history_video(entry));
            }
        }
        self.queue_thumbnails(ui.ctx(), &visible);
        if let Some(index) = remove_index {
            if let Some(entry) = self.library.history.get(index) {
                if self.library.remove_history(&entry.video_id.clone()) {
                    self.save_library_best_effort();
                    self.notify("Removed from history".to_owned());
                }
            }
        }
        if let Some(index) = open_index {
            let queue: Vec<Video> = self.library.history.iter().map(history_video).collect();
            if let Some(video) = queue.get(index).cloned() {
                self.open_watch(video, queue);
            }
        }
    }

    /// Open a channel page (from the Watch channel row): fetch its
    /// latest videos with yt-dlp.
    pub(super) fn open_channel(&mut self, channel_id: String, name: String) {
        if channel_id.trim().is_empty() {
            return;
        }
        self.channel_cancel
            .store(true, std::sync::atomic::Ordering::Relaxed);
        self.channel_cancel = Default::default();
        self.channel_page = Some((channel_id.clone(), name));
        self.channel_videos.clear();
        self.channel_tab = ChannelTab::Videos;
        self.channel_shorts = None;
        self.channel_live = None;
        self.channel_podcasts = None;
        self.channel_playlists = None;
        self.channel_playlist_receiver = None;
        self.remote_playlist = None;
        self.remote_playlist_receiver = None;
        self.channel_list_receiver = None;
        self.channel_posts = None;
        self.channel_posts_receiver = None;
        self.request_channel_description(&channel_id);
        self.current_tab = Tab::Channel;
        if self.avatar_url(&channel_id).is_none() {
            let (sender, receiver) = mpsc::channel();
            self.avatar_receiver = Some(receiver);
            let ytdlp = self.ytdlp.clone();
            let id = channel_id.clone();
            self.workers.spawn_background(move || {
                let avatar = ytdlp.channel_avatar(&id).unwrap_or_default();
                let _ = sender.send((id, avatar));
            });
        }
        let (tx, rx) = mpsc::channel();
        self.channel_receiver = Some(rx);
        let ytdlp = self.ytdlp.clone();
        let cancel = self.channel_cancel.clone();
        self.workers.spawn(move || {
            let result = ytdlp
                .channel_videos(&channel_id, 30, Some(&cancel))
                .map_err(|e| e.to_string());
            let _ = tx.send((channel_id, result));
        });
    }

    pub(super) fn draw_channel(&mut self, ui: &mut egui::Ui) {
        let Some((channel_id, name)) = self.channel_page.clone() else {
            ui.label("No channel selected.");
            return;
        };
        let mut back = false;
        let mut toggle_subscribe = false;
        if ui.small_button("← Back").clicked() {
            back = true;
        }
        let subscribed = self
            .library
            .subscriptions
            .iter()
            .any(|c| c.id == channel_id);
        if let Some(url) = self.avatar_url(&channel_id) {
            self.request_thumbnails(ui.ctx(), &[(avatar_key(&channel_id), url)]);
        }
        ui.vertical_centered(|ui| {
            let (picture, _) =
                ui.allocate_exact_size(egui::Vec2::splat(88.0), egui::Sense::hover());
            self.paint_avatar(ui, picture, &channel_id, &name);
            ui.add_space(6.0);
            let label = if subscribed {
                "Unsubscribe"
            } else {
                "Subscribe"
            };
            if ui.button(label).clicked() {
                toggle_subscribe = true;
            }
            ui.add_space(6.0);
            ui.label(RichText::new(name.clone()).size(14.0).strong());
            let description = self
                .channel_desc
                .as_ref()
                .filter(|(id, _, _)| id == &channel_id)
                .map(|(_, text, _)| text.clone())
                .unwrap_or_default();
            if !description.trim().is_empty() {
                let shown: String = description.trim().chars().take(600).collect();
                ui.add_space(4.0);
                ui.set_max_width(560.0);
                ui.label(RichText::new(shown).size(10.0).color(theme::p().text_dim));
            }
        });
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            for (tab, label) in [
                (ChannelTab::Videos, "Videos"),
                (ChannelTab::Shorts, "Shorts"),
                (ChannelTab::Live, "Live"),
                (ChannelTab::Podcasts, "Podcasts"),
                (ChannelTab::Playlists, "Playlists"),
                (ChannelTab::Posts, "Posts"),
                (ChannelTab::About, "About"),
            ] {
                ui.selectable_value(&mut self.channel_tab, tab, label);
            }
        });
        ui.add_space(8.0);
        match self.channel_tab {
            ChannelTab::Posts => self.draw_channel_posts(ui, &channel_id),
            ChannelTab::Podcasts | ChannelTab::Playlists => {
                self.draw_channel_playlists(ui, &channel_id, self.channel_tab)
            }
            ChannelTab::About => self.draw_channel_about(ui, &channel_id),
            tab => self.draw_channel_videos(ui, &channel_id, tab),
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
                    self.notify("Unsubscribed".to_owned());
                }
            } else {
                self.subscribe(channel_id.clone(), name.clone());
            }
        }
    }

    fn draw_channel_videos(&mut self, ui: &mut egui::Ui, channel_id: &str, tab: ChannelTab) {
        self.remote_playlist = None;
        let videos = match tab {
            ChannelTab::Shorts => self.channel_shorts.clone(),
            ChannelTab::Live => self.channel_live.clone(),
            _ => self
                .channel_receiver
                .is_none()
                .then(|| self.channel_videos.clone()),
        };
        let Some(videos) = videos else {
            if tab != ChannelTab::Videos && self.channel_list_receiver.is_none() {
                self.load_channel_list(channel_id.to_owned(), tab);
            }
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading…");
            });
            return;
        };
        let mut videos = videos;
        // A channel's own listing does not repeat its name on each entry.
        if let Some((id, name)) = &self.channel_page {
            for video in &mut videos {
                if video.uploader.is_empty() {
                    video.uploader.clone_from(name);
                    video.channel_id = Some(id.clone());
                }
            }
        }
        if videos.is_empty() {
            ui.label("Nothing found here for this channel.");
            return;
        }
        if let Some(video) = self.draw_video_grid(ui, &videos) {
            self.open_watch(video, videos);
        }
    }

    fn load_channel_list(&mut self, channel_id: String, tab: ChannelTab) {
        let (sender, receiver) = mpsc::channel();
        self.channel_list_receiver = Some((tab, receiver));
        let ytdlp = self.ytdlp.clone();
        let cancel = self.channel_cancel.clone();
        self.workers.spawn(move || {
            let result = if tab == ChannelTab::Live {
                ytdlp.channel_streams(&channel_id, 30, Some(&cancel))
            } else {
                ytdlp.channel_shorts(&channel_id, 30, Some(&cancel))
            }
            .map_err(|e| e.to_string());
            let _ = sender.send((channel_id, result));
        });
    }

    fn load_channel_playlists(&mut self, channel_id: String, tab: ChannelTab) {
        let (sender, receiver) = mpsc::channel();
        self.channel_playlist_receiver = Some((tab, receiver));
        let ytdlp = self.ytdlp.clone();
        let cancel = self.channel_cancel.clone();
        let tab_name = if tab == ChannelTab::Podcasts {
            "podcasts"
        } else {
            "playlists"
        };
        self.workers.spawn(move || {
            let result = ytdlp
                .channel_playlists(&channel_id, tab_name, 30, Some(&cancel))
                .map_err(|e| e.to_string());
            let _ = sender.send((channel_id, result));
        });
    }

    fn open_remote_playlist(&mut self, playlist: crate::ytdlp::ChannelPlaylist) {
        let (sender, receiver) = mpsc::channel();
        self.remote_playlist_receiver = Some(receiver);
        let ytdlp = self.ytdlp.clone();
        let cancel = self.channel_cancel.clone();
        let id = playlist.id.clone();
        let title = playlist.title.clone();
        self.workers.spawn(move || {
            let result = ytdlp
                .playlist_videos(&id, 30, Some(&cancel))
                .map_err(|e| e.to_string());
            let _ = sender.send((id, title, result));
        });
    }

    fn draw_channel_playlists(&mut self, ui: &mut egui::Ui, channel_id: &str, tab: ChannelTab) {
        // An opened playlist replaces the tab listing until backed out.
        if let Some(remote) = self.remote_playlist.clone() {
            if ui.small_button("← Back to playlists").clicked() {
                self.remote_playlist = None;
                return;
            }
            ui.add_space(6.0);
            ui.label(RichText::new(remote.title.clone()).size(13.0).strong());
            ui.add_space(8.0);
            if remote.videos.is_empty() {
                ui.label("Nothing found in this playlist.");
                return;
            }
            let videos = remote.videos.clone();
            if let Some(video) = self.draw_video_grid(ui, &videos) {
                self.open_watch(video, videos);
            }
            return;
        }
        if self.remote_playlist_receiver.is_some() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading playlist…");
            });
            return;
        }
        let list = match tab {
            ChannelTab::Podcasts => self.channel_podcasts.clone(),
            _ => self.channel_playlists.clone(),
        };
        let Some(list) = list else {
            if self.channel_playlist_receiver.is_none() {
                self.load_channel_playlists(channel_id.to_owned(), tab);
            }
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Loading…");
            });
            return;
        };
        if list.is_empty() {
            ui.label(if tab == ChannelTab::Podcasts {
                "This channel has no podcasts."
            } else {
                "This channel has no playlists."
            });
            return;
        }
        let thumb_reqs: Vec<(String, String)> = list
            .iter()
            .filter_map(|p| p.thumbnail.clone().map(|url| (p.id.clone(), url)))
            .collect();
        self.request_thumbnails(ui.ctx(), &thumb_reqs);
        let mut clicked: Option<crate::ytdlp::ChannelPlaylist> = None;
        for playlist in &list {
            ui.horizontal(|ui| {
                let (rect, response) =
                    ui.allocate_exact_size(egui::Vec2::new(180.0, 101.0), egui::Sense::click());
                let painter = ui.painter().clone();
                painter.rect_filled(rect, egui::CornerRadius::same(3), theme::p().placeholder);
                if let Some((texture, size)) = self.thumbnails.get(&playlist.id) {
                    painter.image(texture.id(), rect, cover_uv(*size, rect), Color32::WHITE);
                }
                if response.clicked() {
                    clicked = Some(playlist.clone());
                }
                ui.add_space(10.0);
                let title_resp = ui.add(
                    egui::Label::new(RichText::new(playlist.title.as_str()).size(11.5).strong())
                        .sense(egui::Sense::click()),
                );
                if title_resp.clicked() {
                    clicked = Some(playlist.clone());
                }
            });
            ui.add_space(10.0);
        }
        if let Some(playlist) = clicked {
            self.open_remote_playlist(playlist);
        }
    }

    fn draw_channel_about(&mut self, ui: &mut egui::Ui, channel_id: &str) {
        self.remote_playlist = None;
        self.request_channel_description(channel_id);
        let (description, followers) = match &self.channel_desc {
            Some((id, text, count)) if id == channel_id => (text.clone(), *count),
            _ => (String::new(), None),
        };
        let known = self
            .channel_desc
            .as_ref()
            .is_some_and(|(id, _, _)| id == channel_id);
        if let Some(count) = followers {
            ui.label(
                RichText::new(format!("{} subscribers", fmt_compact(count)))
                    .size(11.0)
                    .strong(),
            );
            ui.add_space(8.0);
        }
        if description.trim().is_empty() {
            if known {
                ui.label("This channel has no description.");
            } else {
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Loading…");
                });
            }
        } else {
            ui.label(RichText::new(description.trim()).size(11.0));
        }
    }

    fn draw_channel_posts(&mut self, ui: &mut egui::Ui, channel_id: &str) {
        self.remote_playlist = None;
        match self.channel_posts.clone() {
            None => {
                if self.channel_posts_receiver.is_none() {
                    let (reply, receiver) = mpsc::channel();
                    self.channel_posts_receiver = Some(receiver);
                    let channel_id = channel_id.to_owned();
                    self.workers.spawn_background(move || {
                        let result = crate::posts::fetch(&channel_id);
                        let _ = reply.send((channel_id, result));
                    });
                }
                ui.horizontal(|ui| {
                    ui.spinner();
                    ui.label("Loading…");
                });
            }
            Some(Err(error)) => {
                // One line is enough to say what went wrong.
                ui.colored_label(theme::p().error, error.lines().next().unwrap_or_default());
                if ui.button("Try again").clicked() {
                    self.channel_posts = None;
                }
            }
            Some(Ok(posts)) if posts.is_empty() => {
                ui.label("This channel has no posts.");
            }
            Some(Ok(posts)) => self.draw_post_cards(ui, &posts),
        }
    }

    /// Community posts from subscribed channels, newest first.
    pub(super) fn draw_posts(&mut self, ui: &mut egui::Ui) {
        if !self.posts_requested && !self.library.subscriptions.is_empty() {
            self.start_posts_refresh();
        }
        ui.label(RichText::new("Community posts").size(14.0).strong());
        ui.horizontal(|ui| {
            let idle = self.posts_receiver.is_none();
            if ui
                .add_enabled(idle, egui::Button::new("↻ Refresh posts"))
                .clicked()
            {
                self.start_posts_refresh();
            }
            ui.label(
                RichText::new(&self.posts_status)
                    .size(9.0)
                    .color(theme::p().text_muted),
            );
        });
        ui.add_space(10.0);
        if self.library.community_posts.is_empty() {
            ui.label("No community posts cached yet.");
            return;
        }
        let total = self.library.community_posts.len();
        let shown = total.min(self.posts_shown);
        let posts = self.library.community_posts[..shown].to_vec();
        self.draw_post_cards(ui, &posts);
        if shown < total && ui.button("Show more posts").clicked() {
            self.posts_shown += 50;
        }
    }

    fn draw_post_cards(&mut self, ui: &mut egui::Ui, posts: &[crate::model::CommunityPost]) {
        let mut thumb_reqs: Vec<(String, String)> = Vec::new();
        for post in posts {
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
        for post in posts {
            let expanded = self.expanded_posts.contains(&post.post_id);
            egui::Frame::default()
                .fill(theme::p().card)
                .stroke(Stroke::new(1.0_f32, theme::p().border))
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
                                ui.label(RichText::new(meta).size(9.0).color(theme::p().text_dim));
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
                .color(theme::p().text_muted),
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
        if let Some(video) = self.draw_video_grid(ui, &videos) {
            self.open_watch(video, videos.clone());
        }
    }

    /// Home: one tab per kind of subscription content.
    fn draw_home_tabs(&mut self, ui: &mut egui::Ui) {
        let tabs = [
            ("Videos", Tab::Feed),
            ("Shorts", Tab::Shorts),
            ("Live", Tab::Live),
            ("Posts", Tab::Posts),
        ];
        tab_bar(ui, &tabs, &mut self.home_tab);
        match self.home_tab {
            Tab::Posts => self.draw_posts(ui),
            tab => self.draw_feed(ui, tab),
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
            self.draw_home_tabs(ui);
            return;
        }

        // Search results: YouTube-style wide rows, optionally newest-first.
        let mut sort_newest = false;
        ui.horizontal(|ui| {
            ui.label(RichText::new("Sort:").size(10.0).color(theme::p().text_dim));
            if ui
                .selectable_label(!self.settings.search_sort_newest, "Relevance")
                .clicked()
            {
                self.settings.search_sort_newest = false;
                if let Err(error) = storage::save_settings(&self.settings) {
                    eprintln!("veytune: could not save sort preference: {error}");
                }
            }
            if ui
                .selectable_label(self.settings.search_sort_newest, "Newest first")
                .clicked()
            {
                self.settings.search_sort_newest = true;
                sort_newest = true;
                if let Err(error) = storage::save_settings(&self.settings) {
                    eprintln!("veytune: could not save sort preference: {error}");
                }
            }
            sort_newest |= self.settings.search_sort_newest;
        });
        ui.add_space(6.0);
        let mut snapshot = self.videos.clone();
        if sort_newest {
            snapshot.sort_by_key(|v| std::cmp::Reverse(v.timestamp.unwrap_or(i64::MIN)));
        }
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
                            .color(theme::p().text_dim),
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

    pub(super) fn draw_feed(&mut self, ui: &mut egui::Ui, tab: Tab) {
        ui.label(
            RichText::new(match tab {
                Tab::Shorts => "Subscriptions · Shorts",
                Tab::Live => "Subscriptions · Live",
                _ => "Subscriptions · Videos",
            })
            .size(15.0)
            .strong()
            .color(theme::p().text),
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
            .color(theme::p().text_dim),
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
                        .color(theme::p().text_dim),
                );
            }
            if refreshing {
                ui.spinner();
            }
        });
        ui.add_space(12.0);

        let snapshot = self.feed_snapshot(tab, 60);
        if snapshot.is_empty() {
            ui.label(
                RichText::new("Nothing cached here yet. Press “Refresh feeds”, or import legacy FreeTube data (Settings).")
                    .color(theme::p().text_dim),
            );
        } else if let Some(video) = self.draw_video_grid(ui, &snapshot) {
            self.open_watch(video, snapshot);
        }
    }
}

fn history_video(h: &crate::model::HistoryEntry) -> Video {
    Video {
        id: h.video_id.clone(),
        title: h.title.clone(),
        url: format!("https://www.youtube.com/watch?v={}", h.video_id),
        uploader: h.author.clone(),
        duration: h.duration,
        thumbnail: Some(crate::model::canonical_thumbnail_url(&h.video_id)),
        channel_id: Some(h.author_id.clone()),
        view_count: h.view_count,
        timestamp: (h.time_watched > 0).then_some(h.time_watched),
        ..Video::default()
    }
}
