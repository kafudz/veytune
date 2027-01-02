//! Watch page: layout (including the pinned-player capture), chapters/
//! captions card, and comment loading.

use super::*;

impl VeytuneApp {
    pub(super) fn load_comments(&mut self, video: &Video) {
        if self.comments_loading {
            return;
        }
        self.comments_loading = true;
        self.comments_for = Some(video.id.clone());
        self.comments.clear();
        let sender = self.comments_sender.clone();
        let video_id = video.id.clone();
        let url = video.display_url();
        let ytdlp = self.ytdlp.clone();
        let cancel = self.comments_cancel.clone();
        self.workers.spawn(move || {
            let result = ytdlp.comments(&url, 20, &cancel).map_err(|e| e.to_string());
            let _ = sender.send((video_id, result));
        });
        self.status_message = "Loading comments (yt-dlp extraction can take a while)…".to_owned();
    }

    pub(super) fn draw_watch(&mut self, ui: &mut egui::Ui) {
        let Some(current) = self.watch.clone() else {
            ui.label("Select a video from Home, Search, or Subscriptions.");
            if ui.button("← Back to Home").clicked() {
                self.current_tab = Tab::Search;
                self.searched = false;
            }
            return;
        };
        self.queue_thumbnails(ui.ctx(), std::slice::from_ref(&current));
        let dearrow_branding = self
            .dearrow_state
            .as_ref()
            .filter(|(id, _)| id == &current.id)
            .map(|(_, branding)| branding.clone());
        if let Some(thumb_url) = dearrow_branding
            .as_ref()
            .and_then(|b| b.thumbnail_url.clone())
        {
            let key = format!("{}#dearrow", current.id);
            self.request_thumbnails(ui.ctx(), &[(key, thumb_url)]);
        }
        let display_title = dearrow_branding
            .as_ref()
            .and_then(|b| b.title.clone())
            .unwrap_or_else(|| current.title.clone());
        let using_dearrow_title = display_title != current.title;
        // What plays next comes first, then what came before.
        let at = self.watch_queue.iter().position(|v| v.id == current.id);
        let (before, after) = self.watch_queue.split_at(at.unwrap_or(0));
        let queue: Vec<Video> = after
            .iter()
            .chain(before)
            .filter(|v| v.id != current.id)
            .cloned()
            .collect();
        self.queue_thumbnails(ui.ctx(), &queue[..queue.len().min(100)]);
        // Thumbnail for the latest-posting card below the player.
        if let Some((_, latest)) = self
            .watch_latest
            .clone()
            .filter(|(id, _)| current.channel_id.as_deref() == Some(id.as_str()))
        {
            self.queue_thumbnails(ui.ctx(), std::slice::from_ref(&latest));
        }

        let playing_this = self
            .player
            .as_ref()
            .is_some_and(|s| s.video_id == current.id);
        let subscribed = current
            .channel_id
            .as_ref()
            .is_some_and(|cid| self.library.subscriptions.iter().any(|c| &c.id == cid));
        let in_watch_later = self.in_watch_later(&current.id);

        // mpv knows the chapters of whatever it plays; the video's own
        // metadata covers the page before playback starts.
        let session = self.player.as_ref().filter(|s| s.video_id == current.id);
        let chapters: Vec<(f64, String)> = match session {
            Some(s) if !s.chapters.is_empty() => s.chapters.clone(),
            _ => current
                .chapters
                .iter()
                .map(|c| (c.start, c.title.clone()))
                .collect(),
        };
        let playing_at = session.map(|s| s.position);
        let mut chapter_pick: Option<f64> = None;
        let mut play = false;
        let mut download = false;
        let mut list = false;
        let mut share = false;
        let mut watch_later = false;
        let mut toggle_subscribe = false;
        let mut open_channel_requested: Option<(String, String)> = None;
        let mut open_id: Option<String> = None;
        let mut open_latest: Option<Video> = None;
        let mut caption_pick: Option<String> = None;
        let mut load_comments_clicked = false;
        let mut player_actions: Option<PlayerActions> = None;

        let avail = ui.available_width();
        let stacked = avail < 900.0;
        let left_w = if stacked { avail } else { avail * 0.67 };
        // Player display size: 16:9 from the column width, capped at
        // 1280px wide (ultrawide) and shrunk to fit the pane height
        // while keeping a minimum strip below for title/comments,
        // then centered in the column. The embed capture reads the
        // actual allocated rect, so geometry stays exact at any ratio.
        let pane_h = ui.available_rect_before_wrap().height();
        let mut disp_w = left_w.min(1280.0);
        let mut disp_h = disp_w * 9.0 / 16.0;
        let max_disp_h = (pane_h - 40.0 - 140.0).max(120.0);
        if disp_h > max_disp_h {
            disp_h = max_disp_h;
            disp_w = disp_h * 16.0 / 9.0;
        }
        let disp_off = ((left_w - disp_w) / 2.0).max(0.0);
        let picker_open = self.playlist_picker.is_some();
        let picker_list_h = (pane_h - disp_h - 40.0 - 140.0).clamp(70.0, 200.0);
        let mut captured_rect: Option<(i32, i32, u32, u32)> = None;
        // Logical rect of the pinned-player control strip (screen coords),
        // set during capture when the player is pinned under the header;
        // drawn afterwards as a Foreground area (see below).
        let mut pinned_strip: Option<egui::Rect> = None;
        const PINNED_CONTROLS_H: f32 = 30.0;
        let mut draw_player = |ui: &mut egui::Ui| {
            ui.vertical(|ui| {
                // Main column: player area, title, channel/action row, description.
                ui.set_width(left_w);
                let (rect, _) = ui
                    .horizontal(|ui| {
                        if disp_off > 0.5 {
                            ui.add_space(disp_off);
                        }
                        ui.allocate_exact_size(
                            egui::Vec2::new(disp_w, disp_h),
                            egui::Sense::hover(),
                        )
                    })
                    .inner;
                let ppi = ui.ctx().pixels_per_point();
                // Snap the player rect to whole physical pixels before
                // painting. The thumbnail is a raw textured mesh (not
                // pixel-rounded by the tessellator): at a half-pixel edge
                // (e.g. ui_scale 1.0 at ppi 1.5 gives top 67.5) the mesh
                // rasterizes the pixel row above the rounded X11 child,
                // leaking a 1px strip of thumbnail along the top. Snapping
                // the logical rect once makes image, placeholder, and embed
                // child share the exact same device-pixel edges.
                let snap = |v: f32| (v * ppi).round() / ppi;
                let rect = egui::Rect::from_min_max(
                    egui::pos2(snap(rect.left()), snap(rect.top())),
                    egui::pos2(snap(rect.right()), snap(rect.bottom())),
                );
                // Opaque placeholder behind the mpv child: when the child
                // shrinks (e.g. while the "+ List" picker is open), plain
                // X11 servers can leave stale video pixels in the exposed
                // area unless egui paints it — this repaints it every
                // frame. Hidden under the child during normal playback.
                ui.painter().rect_filled(
                    rect,
                    egui::CornerRadius::same(4),
                    Color32::from_rgb(8, 9, 12),
                );
                {
                    // Physical-pixel rect for the X11 embed child.
                    // Convert with pixels_per_point(): that is the scale
                    // egui's painter rasterizes the placeholder at.
                    // (The X-geometry ratio differs by a fraction of a
                    // percent and put the embed 1px outside the painted
                    // rect on the left/right/bottom.)
                    //
                    // Sticky pin: clamp the target to the scroll
                    // viewport (just below the header panel). Without
                    // this, scrolling the page up (e.g. down to the
                    // comments) moves the placeholder above the header
                    // and sync's window-bounds clamp parked the embed
                    // at y=0, painting the video over the search pill.
                    // Clamping the top to the viewport top instead pins
                    // the player under the header while the rest of the
                    // page (title, comments) scrolls beneath it, and it
                    // stays put when async comment loading changes the
                    // content height below it. The bottom clamp keeps a
                    // taller-than-viewport player off the status bar.
                    let clip = ui.clip_rect();
                    // Pinned = placeholder scrolled above the viewport
                    // top. Only the playing video gets the strip: the
                    // mpv child composites above every egui layer, so
                    // controls overlaid on the video would be hidden
                    // underneath it — reserving a strip below the
                    // (shrunken) pinned video keeps them visible and
                    // clickable. In-flow controls are skipped while
                    // pinned (they'd scroll away under the video).
                    // Hysteresis: pin as soon as the placeholder crosses
                    // the viewport top; unpin only 8px back past it.
                    // Without a dead band, scroll jitter at the boundary
                    // flips pinned<->unpinned per frame (strip inset and
                    // the in-flow bar toggle with it) — screen shaking.
                    let pinned_now = if self.player_pinned {
                        rect.top() < clip.top() + 8.0
                    } else {
                        rect.top() < clip.top() - 0.5
                    };
                    let pinned = pinned_now && playing_this && self.embed.is_some() && !self.pip;
                    self.player_pinned = pinned;
                    let inset = if pinned { PINNED_CONTROLS_H } else { 0.0 };
                    let eff_top = rect.top().max(clip.top());
                    let eff_bottom = (eff_top + rect.height() - inset).min(clip.bottom() - inset);
                    let left = (rect.left() * ppi).round() as i32;
                    let top = (eff_top * ppi).round() as i32;
                    let right = (rect.right() * ppi).round() as i32;
                    let bottom = (eff_bottom * ppi).round() as i32;
                    let w = (right - left).max(0) as u32;
                    let h = (bottom - top).max(0) as u32;
                    captured_rect = if w > 0 && h > 0 {
                        Some((left, top, w, h))
                    } else {
                        None
                    };
                    pinned_strip = if pinned && w > 0 && h > 40 {
                        Some(egui::Rect::from_min_max(
                            egui::pos2(rect.left(), eff_bottom),
                            egui::pos2(rect.right(), eff_bottom + PINNED_CONTROLS_H),
                        ))
                    } else {
                        None
                    };
                }
                let painter = ui.painter().clone();
                painter.rect_filled(rect, egui::CornerRadius::same(3), theme::p().placeholder);
                let player_texture = self
                    .thumbnails
                    .get(&format!("{}#dearrow", current.id))
                    .or_else(|| self.thumbnails.get(&current.id));
                match player_texture {
                    Some((texture, size)) => {
                        painter.image(texture.id(), rect, cover_uv(*size, rect), Color32::WHITE);
                    }
                    None => {
                        let galley = painter.layout_no_wrap(
                            "\u{f04b}".to_owned(),
                            egui::FontId::proportional(48.0),
                            theme::p().text_muted,
                        );
                        painter.galley(
                            rect.center() - galley.size() / 2.0,
                            galley,
                            theme::p().text_muted,
                        );
                    }
                }
                // NOTE: no ui.put() here — put() allocates a new Ui at the rect
                // and drags the layout cursor to it, which laid the title out
                // from inside the player rect (hidden under the embed). Painter
                // + interact overlays do not move the cursor.
                if playing_this {
                    let label_rect =
                        egui::Rect::from_center_size(rect.center(), egui::Vec2::new(360.0, 36.0));
                    painter.rect_filled(
                        label_rect,
                        egui::CornerRadius::same(3),
                        Color32::from_black_alpha(180),
                    );
                    let galley = painter.layout_no_wrap(
                        "\u{f04b} Now playing in mpv — controls in the bar below".to_owned(),
                        egui::FontId::proportional(11.0),
                        Color32::WHITE,
                    );
                    painter.galley(
                        label_rect.center() - galley.size() / 2.0,
                        galley,
                        Color32::WHITE,
                    );
                } else {
                    let btn_rect =
                        egui::Rect::from_center_size(rect.center(), egui::Vec2::new(110.0, 38.0));
                    let response = ui.interact(
                        btn_rect,
                        ui.scope_id().with("watch-play-overlay"),
                        egui::Sense::click(),
                    );
                    let fill = if response.hovered() {
                        theme::p().chip_hover
                    } else {
                        theme::p().chip
                    };
                    painter.rect_filled(btn_rect, egui::CornerRadius::same(3), fill);
                    let galley = painter.layout_no_wrap(
                        "\u{f04b} Play".to_owned(),
                        egui::FontId::proportional(13.0),
                        theme::p().text,
                    );
                    painter.galley(
                        btn_rect.center() - galley.size() / 2.0,
                        galley,
                        theme::p().text,
                    );
                    if response.clicked() {
                        play = true;
                    }
                }

                // Pinned: controls live in the strip under the shrunken
                // video (drawn after this column as a Foreground area);
                // the in-flow bar would scroll away beneath the embed.
                if pinned_strip.is_none() {
                    let embed_present = self.embed.is_some();
                    let pip_active = self.pip;
                    let pip_width = self.embed.as_ref().map(|e| e.pip_width()).unwrap_or(320);
                    let quality_open = self.quality_open;
                    let screenshot_open = self.screenshot_open;
                    let (cc_open, auto_captions) = (self.cc_open, self.auto_captions);
                    let quality_label = Self::quality_button_label(&self.settings.quality_override);
                    let acts = Self::draw_player_controls(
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
                    player_actions = Some(acts);
                }
            });
        };

        let mut draw_below = |ui: &mut egui::Ui| {
            ui.vertical(|ui| {
                ui.set_width(left_w);
                if !chapters.is_empty() {
                    ui.add_space(6.0);
                    chapter_pick = chapter_toolbar(ui, &chapters, playing_at);
                }
                ui.add_space(18.0);
                ui.label(
                    RichText::new(display_title.as_str())
                        .size(14.0)
                        .strong()
                        .color(theme::p().text),
                );
                if using_dearrow_title {
                    ui.label(
                        RichText::new(format!("DeArrow title · original: {}", current.title))
                            .size(9.0)
                            .color(theme::p().text_muted),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let channel = if current.uploader.is_empty() {
                        "Unknown channel"
                    } else {
                        current.uploader.as_str()
                    };
                    draw_avatar(ui, channel, 36.0);
                    ui.add_space(6.0);
                    ui.vertical(|ui| {
                        // Channel name is a link to the channel page
                        // (when a channel ID is known).
                        let name_resp = ui.add(
                            egui::Label::new(RichText::new(channel).size(11.5).strong()).sense(
                                if current.channel_id.is_some() {
                                    egui::Sense::click()
                                } else {
                                    egui::Sense::hover()
                                },
                            ),
                        );
                        if name_resp.clicked() {
                            if let Some(cid) = &current.channel_id {
                                open_channel_requested = Some((cid.clone(), channel.to_owned()));
                            }
                        }
                        if current.channel_id.is_some() {
                            name_resp.on_hover_cursor(egui::CursorIcon::PointingHand);
                        }
                        let sub_meta = match (current.view_count, video_date_label(&current)) {
                            (Some(v), d) if d.is_empty() => {
                                format!("{} views", fmt_compact(v))
                            }
                            (Some(v), d) => format!("{} views · {d}", fmt_compact(v)),
                            (None, d) if !d.is_empty() => d,
                            _ => current.duration_label(),
                        };
                        ui.label(RichText::new(sub_meta).size(9.0).color(theme::p().text_dim));
                    });
                    ui.add_space(16.0);
                    if current.channel_id.is_some() {
                        let (label, bg, fg) = if subscribed {
                            ("Subscribed ✓", theme::p().chip, theme::p().text)
                        } else {
                            ("Subscribe", theme::p().text, theme::p().bar)
                        };
                        if ui
                            .add(
                                egui::Button::new(RichText::new(label).color(fg).strong()).fill(bg),
                            )
                            .clicked()
                        {
                            toggle_subscribe = true;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let pill = |ui: &mut egui::Ui, label: &str| -> bool {
                            ui.add(
                                egui::Button::new(RichText::new(label).size(10.0))
                                    .fill(theme::p().chip)
                                    .corner_radius(egui::CornerRadius::same(3)),
                            )
                            .clicked()
                        };
                        if pill(ui, "Share") {
                            share = true;
                        }
                        if pill(ui, "+ List") {
                            list = true;
                        }
                        if pill(ui, "⬇ Download") {
                            download = true;
                        }
                        let wl_label = if in_watch_later {
                            "✓ Watch Later"
                        } else {
                            "Watch Later"
                        };
                        if pill(ui, wl_label) {
                            watch_later = true;
                        }
                    });
                });
                ui.add_space(12.0);
                // The channel owner's newest posting (replaces the old
                // About-this-channel card). Clicking it opens that video.
                let latest_video = self
                    .watch_latest
                    .clone()
                    .filter(|(id, _)| current.channel_id.as_deref() == Some(id.as_str()))
                    .map(|(_, video)| video);
                if let Some(latest) = latest_video {
                    egui::Frame::default()
                        .fill(theme::p().chip)
                        .corner_radius(egui::CornerRadius::same(3))
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_width(left_w - 24.0);
                            let channel_name = if current.uploader.is_empty() {
                                "this channel"
                            } else {
                                current.uploader.as_str()
                            };
                            ui.label(
                                RichText::new(format!("Latest from {channel_name}"))
                                    .size(10.0)
                                    .strong()
                                    .color(theme::p().text),
                            );
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                let texture = self.thumbnails.get(&latest.id).map(|(h, s)| (h, *s));
                                if draw_thumbnail(ui, &latest, texture, 140.0) {
                                    open_latest = Some(latest.clone());
                                }
                                ui.add_space(8.0);
                                ui.vertical(|ui| {
                                    let resp = ui.add(
                                        egui::Label::new(
                                            RichText::new(latest.title.as_str())
                                                .size(11.0)
                                                .strong(),
                                        )
                                        .sense(egui::Sense::click()),
                                    );
                                    if resp.clicked() {
                                        open_latest = Some(latest.clone());
                                    }
                                    let date = video_date_label(&latest);
                                    let meta = match (latest.view_count, date.is_empty()) {
                                        (Some(v), true) => {
                                            format!("{} views", fmt_compact(v))
                                        }
                                        (Some(v), false) => {
                                            format!("{} views · {date}", fmt_compact(v))
                                        }
                                        (None, false) => date,
                                        _ => latest.duration_label(),
                                    };
                                    ui.label(
                                        RichText::new(meta).size(9.0).color(theme::p().text_dim),
                                    );
                                });
                            });
                        });
                    ui.add_space(10.0);
                }
                // Chapters/captions card (views + URL text removed by request).
                if !current.caption_languages.is_empty() {
                    egui::Frame::default()
                        .fill(theme::p().chip)
                        .corner_radius(egui::CornerRadius::same(3))
                        .inner_margin(egui::Margin::symmetric(12, 10))
                        .show(ui, |ui| {
                            ui.set_width(left_w - 24.0);
                            if !current.caption_languages.is_empty() {
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new("Captions:")
                                            .size(10.0)
                                            .color(theme::p().text),
                                    );
                                    for lang in &current.caption_languages {
                                        let selected = self.settings.caption_lang == *lang;
                                        let mut text = RichText::new(lang.as_str()).size(9.0);
                                        if selected {
                                            text = text.color(theme::p().bar);
                                        }
                                        let btn = egui::Button::new(text)
                                            .fill(if selected {
                                                theme::p().text
                                            } else {
                                                theme::p().chip_hover
                                            })
                                            .corner_radius(egui::CornerRadius::same(3));
                                        if ui.add(btn).clicked() {
                                            caption_pick = Some(lang.clone());
                                        }
                                    }
                                    if !self.settings.caption_lang.is_empty()
                                        && ui.small_button("Auto").clicked()
                                    {
                                        caption_pick = Some(String::new());
                                    }
                                });
                                ui.label(
                                    RichText::new(
                                        "Applies from the next video. Use CC to switch now.",
                                    )
                                    .size(9.0)
                                    .color(theme::p().text_dim),
                                );
                            }
                        });
                }
                ui.add_space(14.0);
                ui.separator();
                ui.add_space(6.0);
                // Comments (loaded on demand via yt-dlp extraction).
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Comments").size(11.5).strong());
                    if self.comments_loading {
                        ui.spinner();
                        ui.label("Loading comments…");
                    } else if self.comments_for.as_deref() == Some(current.id.as_str())
                        && !self.comments.is_empty()
                    {
                        ui.label(
                            RichText::new(format!("({})", self.comments.len()))
                                .size(9.0)
                                .color(theme::p().text_dim),
                        );
                        if ui.small_button("↻ Reload").clicked() {
                            load_comments_clicked = true;
                        }
                    } else if ui.small_button("Load comments").clicked() {
                        load_comments_clicked = true;
                    }
                });
                if self.comments_for.as_deref() == Some(current.id.as_str())
                    && !self.comments.is_empty()
                {
                    // No nested scroll area: comments flow in the
                    // page scroll, under the pinned player. A nested
                    // box sized from available space fed its height
                    // back into the outer scroll offset (outer page
                    // unscrollable in wide windows; shaking while
                    // scrolling to the comments in compact mode).
                    for comment in &self.comments {
                        ui.horizontal(|ui| {
                            draw_avatar(ui, &comment.author, 28.0);
                            ui.vertical(|ui| {
                                ui.set_width(ui.available_width());
                                let mut head = comment.author.clone();
                                if let Some(likes) = comment.likes {
                                    head.push_str(&format!(" · {} likes", fmt_compact(likes)));
                                }
                                if let Some(ts) = comment.time {
                                    head.push_str(&format!(" · {}", age_label(ts)));
                                }
                                ui.label(RichText::new(head).size(9.0).strong());
                                ui.label(RichText::new(comment.text.as_str()).size(10.0));
                            });
                        });
                        ui.add_space(8.0);
                    }
                }
            });
        };
        let mut autoplay_changed = false;
        let mut draw_right = |ui: &mut egui::Ui| {
            ui.vertical(|ui| {
                // Up-next rail.
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Up next").size(11.5).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if toggle_switch(ui, &mut self.settings.autoplay)
                            .on_hover_text("Continue playing the next video")
                            .changed()
                        {
                            autoplay_changed = true;
                        }
                        ui.label(RichText::new("Autoplay").size(10.0));
                    });
                });
                ui.add_space(8.0);
                // No nested scroll area (same feedback problem as
                // the comments box): the rail flows in the page scroll.
                for video in &queue {
                    ui.horizontal(|ui| {
                        let clicked = draw_thumbnail(
                            ui,
                            video,
                            self.thumbnails.get(&video.id).map(|(h, s)| (h, *s)),
                            140.0,
                        );
                        if clicked {
                            open_id = Some(video.id.clone());
                        }
                        ui.add_space(8.0);
                        ui.vertical(|ui| {
                            ui.set_width(ui.available_width());
                            let resp = ui.add(
                                egui::Label::new(
                                    RichText::new(video.title.as_str()).size(11.0).strong(),
                                )
                                .sense(egui::Sense::click()),
                            );
                            if resp.clicked() {
                                open_id = Some(video.id.clone());
                            }
                            video_context_menu(&resp, video);
                            let channel = if video.uploader.is_empty() {
                                "Unknown"
                            } else {
                                video.uploader.as_str()
                            };
                            ui.label(RichText::new(channel).size(9.0).color(theme::p().text_dim));
                            let meta = match (video.view_count, video_date_label(video)) {
                                (Some(v), d) if d.is_empty() => {
                                    format!("{} views", fmt_compact(v))
                                }
                                (Some(v), d) => format!("{} · {d}", fmt_compact(v)),
                                (None, d) if !d.is_empty() => d,
                                _ => video.duration_label(),
                            };
                            ui.label(RichText::new(meta).size(9.0).color(theme::p().text_dim));
                        });
                    });
                    ui.add_space(10.0);
                }
                if queue.is_empty() {
                    ui.label(
                        RichText::new("Nothing queued — play a video from Home or Subscriptions.")
                            .size(10.0)
                            .color(theme::p().text_dim),
                    );
                }
            });
        };
        // "+ List" picker drawn inline in the center column in place of
        // the title/comments, directly below the player. Keeping it out
        // of the video rect guarantees it can never be occluded by (or
        // overlap) the X11 mpv child window.
        let mut draw_picker = |ui: &mut egui::Ui| {
            let width = left_w.clamp(280.0, 520.0);
            ui.vertical(|ui| {
                ui.set_width(width);
                egui::Frame::default()
                    .fill(theme::p().card)
                    .stroke(Stroke::new(1.0_f32, theme::p().border))
                    .corner_radius(egui::CornerRadius::same(6))
                    .inner_margin(egui::Margin::same(14))
                    .show(ui, |ui| {
                        ui.set_width((width - 28.0).max(200.0));
                        if let Some(picker) = self.playlist_picker.as_mut() {
                            draw_playlist_picker_body(ui, picker, &mut self.library, picker_list_h);
                        }
                    });
            });
        };
        // Pane heights are allocated explicitly: a ScrollArea inside
        // flow layout here sizes from available space, which starved
        // both panes (rail empty, center viewport a sliver). The
        // player block is disp_h + controls row (~34px incl. spacing).
        let pane = ui.available_rect_before_wrap();
        let player_h = disp_h + 40.0;
        let below_h = (pane.height() - player_h).max(60.0);
        if stacked {
            // Player fixed at top; title/comments and the rail share
            // the scrolling area below it.
            ui.vertical(|ui| {
                draw_player(ui);
                ui.allocate_ui_with_layout(
                    egui::Vec2::new(left_w, below_h),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("watch-center")
                            .auto_shrink([false, false])
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                            )
                            .show(ui, |ui| {
                                if picker_open {
                                    draw_picker(ui);
                                } else {
                                    draw_below(ui);
                                    ui.add_space(16.0);
                                    draw_right(ui);
                                }
                            });
                    },
                );
            });
        } else {
            // Center pane: fixed player + independently scrolling
            // title/comments below. Right pane: Up-next rail with its
            // own scroll, unaffected by center scrolling.
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    draw_player(ui);
                    ui.allocate_ui_with_layout(
                        egui::Vec2::new(left_w, below_h),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            egui::ScrollArea::vertical()
                                .id_salt("watch-center")
                                .auto_shrink([false, false])
                                .scroll_bar_visibility(
                                    egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                                )
                                .show(ui, |ui| {
                                    if picker_open {
                                        draw_picker(ui);
                                    } else {
                                        draw_below(ui);
                                    }
                                });
                        },
                    );
                });
                ui.add_space(16.0);
                let rail_w = (pane.width() - left_w - 16.0).max(120.0);
                ui.allocate_ui_with_layout(
                    egui::Vec2::new(rail_w, pane.height()),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("watch-rail")
                            .auto_shrink([false, false])
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                            )
                            .show(ui, |ui| draw_right(ui));
                    },
                );
            });
        }

        // Persist inline-picker changes and drop the picker when Done
        // was pressed (handled here because the body draws via fields).
        let mut picker_dirty = false;
        let mut picker_close = false;
        if let Some(picker) = self.playlist_picker.as_mut() {
            if picker.dirty {
                picker.dirty = false;
                picker_dirty = true;
            }
            if picker.close {
                picker.close = false;
                picker_close = true;
            }
        }
        if picker_dirty {
            self.save_library_best_effort();
        }
        if picker_close {
            self.playlist_picker = None;
        }

        // Pinned-player compact controls: Foreground area over the
        // scrolling content, in the strip reserved below the shrunken
        // pinned video (the mpv child composites above every egui
        // layer, so the strip must sit outside the video rect to stay
        // visible and clickable).
        if let Some(strip) = pinned_strip {
            if playing_this && self.player.is_some() {
                let pip_active = self.pip;
                let mut pinned_actions = PlayerActions::default();
                egui::Area::new(egui::Id::unique("pinned-player-controls"))
                    .fixed_pos(strip.min)
                    .order(egui::Order::Foreground)
                    .show(ui.ctx(), |ui| {
                        egui::Frame::default()
                            // Opaque (not alpha-blended): translucent
                            // text ghosting through while it scrolls
                            // beneath read as flicker/shaking.
                            .fill(theme::p().card)
                            .inner_margin(egui::Margin::symmetric(8, 4))
                            .show(ui, |ui| {
                                ui.set_width((strip.width() - 16.0).max(0.0));
                                let quality_label =
                                    Self::quality_button_label(&self.settings.quality_override);
                                let quality_open = self.quality_open;
                                if let Some(session) = self.player.as_mut() {
                                    pinned_actions = Self::draw_pinned_controls(
                                        session,
                                        pip_active,
                                        quality_open,
                                        &quality_label,
                                        ui,
                                    );
                                }
                            });
                    });
                player_actions = Some(pinned_actions);
            }
        }

        self.video_rect = captured_rect;
        if let Some(start) = chapter_pick {
            match self.player.as_ref().filter(|s| s.video_id == current.id) {
                Some(session) => session.handle.seek_absolute(start),
                None => {
                    self.pending_seek = start;
                    self.play_video(&current);
                }
            }
        }
        if let Some(actions) = player_actions.take() {
            self.apply_player_actions(ui.ctx(), actions);
        }
        if load_comments_clicked {
            self.load_comments(&current);
        }
        if let Some(lang) = caption_pick {
            self.settings.caption_lang = lang;
            if let Some(session) = &self.player {
                session
                    .handle
                    .set_caption_language(&self.settings.caption_lang);
            }
            match storage::save_settings(&self.settings) {
                Ok(()) => {
                    self.notify(if self.settings.caption_lang.is_empty() {
                        "Caption preference cleared".to_owned()
                    } else {
                        format!("Caption language: {}", self.settings.caption_lang)
                    });
                }
                Err(error) => self.error_message = Some(error.to_string()),
            }
        }
        if play {
            self.play_video(&current);
        }
        if download {
            self.start_download(current.clone());
        }
        if list {
            self.open_playlist_picker(current.clone());
        }
        if watch_later {
            self.toggle_watch_later(&current);
        }
        if share {
            let url = current.display_url();
            ui.ctx().copy_text(url.clone());
            self.notify(format!("Link copied: {url}"));
        }
        if let Some((cid, cname)) = open_channel_requested {
            self.open_channel(cid, cname);
        }
        if toggle_subscribe {
            if let Some(cid) = current.channel_id.clone() {
                if subscribed {
                    if self.library.unsubscribe(&cid) {
                        self.save_library_best_effort();
                        self.notify("Unsubscribed".to_owned());
                    }
                } else {
                    let name = if current.uploader.is_empty() {
                        cid.clone()
                    } else {
                        current.uploader.clone()
                    };
                    self.subscribe(cid, name);
                }
            }
        }
        if autoplay_changed {
            if let Err(error) = crate::storage::save_settings(&self.settings) {
                self.error_message = Some(error.to_string());
            }
        }
        if let Some(id) = open_id {
            if let Some(next) = queue.iter().find(|v| v.id == id).cloned() {
                let q = self.watch_queue.clone();
                self.open_watch(next, q);
            }
        }
        if let Some(latest) = open_latest {
            let current = self.watch.as_ref().map(|w| w.id.clone());
            if current.as_deref() != Some(latest.id.as_str()) {
                let q = self.watch_queue.clone();
                self.open_watch(latest, q);
            }
        }
    }
}

/// An on/off switch, as next to YouTube's "Autoplay".
fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = egui::vec2(30.0, 16.0);
    let (rect, mut response) = ui.allocate_exact_size(size, egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, "Autoplay"));
    let track = if *on {
        Color32::from_rgb(0xE6, 0x19, 0x19)
    } else {
        theme::p().chip
    };
    let radius = rect.height() / 2.0;
    ui.painter().rect_filled(rect, radius, track);
    let x = if *on {
        rect.right() - radius
    } else {
        rect.left() + radius
    };
    ui.painter()
        .circle_filled(egui::pos2(x, rect.center().y), radius - 2.0, Color32::WHITE);
    response
}

/// A scrollable row of chapter buttons under the player; returns the start
/// of the one clicked.
fn chapter_toolbar(
    ui: &mut egui::Ui,
    chapters: &[(f64, String)],
    position: Option<f64>,
) -> Option<f64> {
    let active = position.and_then(|at| chapters.iter().rposition(|(start, _)| *start <= at + 0.5));
    let mut picked = None;
    egui::ScrollArea::horizontal()
        .id_salt("chapter-toolbar")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (index, (start, title)) in chapters.iter().enumerate() {
                    let selected = active == Some(index);
                    let (fill, color) = if selected {
                        (theme::p().text, theme::p().bar)
                    } else {
                        (theme::p().chip, theme::p().text)
                    };
                    let label = format!("{}  {title}", crate::player::format_time(*start));
                    let button = egui::Button::new(RichText::new(label).size(10.0).color(color))
                        .fill(fill)
                        .wrap_mode(egui::TextWrapMode::Extend);
                    if ui.add(button).clicked() {
                        picked = Some(*start);
                    }
                }
            });
            ui.add_space(8.0);
        });
    picked
}
