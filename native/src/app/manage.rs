//! Manage pages: playlist editor, Library, and Settings.

use super::*;

/// One titled card: dark fill, subtle stroke, rounded corners. Cards
/// stretch to the full column width so every section lines up, and the
/// column itself follows the window (no fixed width).
fn settings_section(ui: &mut egui::Ui, title: &str, body: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::default()
        .fill(theme::p().card)
        .stroke(Stroke::new(1.0_f32, theme::p().border))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).size(13.0).strong());
            ui.add_space(8.0);
            body(ui);
        });
    ui.add_space(10.0);
}

/// Small muted "secondary" label used inside cards.
fn hint(ui: &mut egui::Ui, text: impl Into<String>) {
    ui.label(
        RichText::new(text.into())
            .size(9.0)
            .color(theme::p().text_muted),
    );
}

/// A full-width row with a left label and right-aligned action buttons.
/// Returns the title label's response (for its right-click menu).
fn action_row(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    actions: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    ui.horizontal(|ui| {
        ui.set_min_width(ui.available_width());
        let title_resp =
            ui.add(egui::Label::new(RichText::new(title).size(10.5)).sense(egui::Sense::click()));
        if !subtitle.is_empty() {
            ui.label(
                RichText::new(subtitle)
                    .size(9.0)
                    .color(theme::p().text_muted),
            );
        }
        ui.with_layout(Layout::right_to_left(Align::Center), actions);
        title_resp
    })
    .inner
}

/// Muted placeholder text for an empty card list.
fn empty_note(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(9.5).color(theme::p().text_muted));
}

impl VeytuneApp {
    pub(super) fn draw_playlists(&mut self, ui: &mut egui::Ui) {
        ui.label(
            RichText::new("Playlists")
                .size(15.0)
                .strong()
                .color(theme::p().text),
        );
        hint(
            ui,
            "Curate your own lists. Favorites and Watch Later stay pinned in the sidebar.",
        );
        ui.add_space(12.0);
        self.draw_playlist_editor(ui);
    }

    pub(super) fn draw_playlist_editor(&mut self, ui: &mut egui::Ui) {
        // Create-playlist card.
        let mut create = false;
        settings_section(ui, "New playlist", |ui| {
            ui.horizontal(|ui| {
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.new_playlist_name)
                        .hint_text("Playlist name…")
                        .desired_width(280.0),
                );
                let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.button("Create").clicked() || enter {
                    create = true;
                }
            });
        });
        if create {
            let name = self.new_playlist_name.trim().to_owned();
            if name.is_empty() {
                self.error_message = Some("Playlist name must not be empty".to_owned());
            } else {
                let now_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let id = format!("pl-{now_ms}");
                if self.library.create_playlist(&id, &name) {
                    self.new_playlist_name.clear();
                    self.save_library_best_effort();
                    self.error_message = None;
                    self.notify(format!("Created playlist “{name}”"));
                } else {
                    self.error_message =
                        Some("Could not create playlist (duplicate id)".to_owned());
                }
            }
        }

        let mut remove_target: Option<(String, String)> = None;
        let mut start_rename: Option<(String, String)> = None;
        let mut save_rename: Option<String> = None;
        let mut cancel_rename = false;
        let mut arm_delete: Option<String> = None;
        let mut confirm_delete: Option<String> = None;

        if self.library.playlists.is_empty() {
            settings_section(ui, "No playlists yet", |ui| {
                empty_note(
                    ui,
                    "Create one above, import legacy playlists, or use “+ List” on any video.",
                );
            });
        }
        for playlist in self.library.playlists.clone() {
            let pid = playlist.id.clone();
            egui::Frame::default()
                .fill(theme::p().card)
                .stroke(Stroke::new(1.0_f32, theme::p().border))
                .corner_radius(egui::CornerRadius::same(6))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.set_min_width(ui.available_width());
                        ui.label(
                            RichText::new(&playlist.name)
                                .size(13.0)
                                .strong()
                                .color(theme::p().text),
                        );
                        ui.label(
                            RichText::new(format!("{} videos", playlist.videos.len()))
                                .size(9.0)
                                .color(theme::p().text_muted),
                        );
                        if playlist.protected {
                            ui.label(RichText::new("Built-in").size(9.0).color(theme::p().link));
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if !playlist.protected {
                                let confirming =
                                    self.delete_confirm.as_deref() == Some(pid.as_str());
                                if confirming {
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new("Confirm delete")
                                                    .color(theme::p().error),
                                            )
                                            .small(),
                                        )
                                        .clicked()
                                    {
                                        confirm_delete = Some(pid.clone());
                                    }
                                } else if ui.small_button("Delete").clicked() {
                                    arm_delete = Some(pid.clone());
                                }
                            }
                            if self.renaming_playlist.as_deref() != Some(pid.as_str())
                                && ui.small_button("Rename").clicked()
                            {
                                start_rename = Some((pid.clone(), playlist.name.clone()));
                            }
                        });
                    });
                    if self.renaming_playlist.as_deref() == Some(pid.as_str()) {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            let response = ui.add(
                                egui::TextEdit::singleline(&mut self.rename_text)
                                    .desired_width(260.0),
                            );
                            let enter = response.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if ui.small_button("Save").clicked() || enter {
                                save_rename = Some(pid.clone());
                            }
                            if ui.small_button("Cancel").clicked() {
                                cancel_rename = true;
                            }
                        });
                    }
                    ui.add_space(2.0);
                    if playlist.videos.is_empty() {
                        empty_note(
                            ui,
                            "No videos yet — use “+ List” on a video to add it here.",
                        );
                    } else {
                        for video in playlist.videos.iter().take(30) {
                            let author = if video.author.is_empty() {
                                "Unknown channel"
                            } else {
                                &video.author
                            };
                            let row = action_row(ui, &video.title, author, |ui| {
                                if ui
                                    .small_button("✕")
                                    .on_hover_text("Remove from playlist")
                                    .clicked()
                                {
                                    remove_target = Some((pid.clone(), video.video_id.clone()));
                                }
                            });
                            video_context_menu(
                                &row,
                                &Video {
                                    id: video.video_id.clone(),
                                    title: video.title.clone(),
                                    uploader: video.author.clone(),
                                    ..Default::default()
                                },
                            );
                        }
                        if playlist.videos.len() > 30 {
                            empty_note(ui, &format!("… and {} more", playlist.videos.len() - 30));
                        }
                    }
                });
            ui.add_space(10.0);
        }

        if let Some((pid, name)) = start_rename {
            self.rename_text = name;
            self.renaming_playlist = Some(pid);
        }
        if cancel_rename {
            self.renaming_playlist = None;
        }
        if let Some(pid) = save_rename {
            let name = self.rename_text.trim().to_owned();
            if !name.is_empty() && self.library.rename_playlist(&pid, &name) {
                self.save_library_best_effort();
                self.notify(format!("Renamed playlist to “{name}”"));
            }
            self.renaming_playlist = None;
        }
        if let Some(pid) = arm_delete {
            self.delete_confirm = Some(pid);
        }
        if let Some(pid) = confirm_delete {
            self.delete_confirm = None;
            if self.library.delete_playlist(&pid) {
                if self.renaming_playlist.as_deref() == Some(pid.as_str()) {
                    self.renaming_playlist = None;
                }
                self.save_library_best_effort();
                self.notify("Playlist deleted".to_owned());
            } else {
                self.error_message = Some("Cannot delete a protected playlist".to_owned());
            }
        }
        if let Some((pid, video_id)) = remove_target {
            if self.library.remove_from_playlist(&pid, &video_id) {
                self.save_library_best_effort();
                self.notify("Removed from playlist".to_owned());
            }
        }
    }

    pub(super) fn draw_library(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Local library").size(15.0).strong());
        hint(
            ui,
            "Downloaded files, imported subscriptions, profiles and locally recorded history.",
        );
        ui.add_space(12.0);

        // `library_files` is a cache refreshed on tab entry / download
        // completion — never scan the filesystem during repaint.
        let mut refresh_files = false;
        let file_count = self.library_files.len();
        settings_section(ui, &format!("Downloaded files ({file_count})"), |ui| {
            hint(ui, self.settings.download_directory.clone());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.small_button("Refresh file list").clicked() {
                    refresh_files = true;
                }
            });
            ui.add_space(6.0);
            let directory = PathBuf::from(self.settings.download_directory.trim());
            if !directory.is_dir() {
                empty_note(ui, "The download directory does not exist yet.");
            } else if self.library_files.is_empty() {
                empty_note(ui, "No media files found in the download directory.");
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("library-files")
                    .max_height(170.0)
                    .show(ui, |ui| {
                        for path in &self.library_files {
                            let name = path
                                .file_name()
                                .unwrap_or_else(|| std::ffi::OsStr::new(""))
                                .to_string_lossy()
                                .into_owned();
                            action_row(ui, &format!("♪  {name}"), "", |_| {});
                        }
                    });
            }
        });
        if refresh_files {
            self.refresh_library_files();
        }

        let mut unsubscribe_id: Option<String> = None;
        let sub_count = self.library.subscriptions.len();
        settings_section(ui, &format!("Subscriptions ({sub_count})"), |ui| {
            if self.library.subscriptions.is_empty() {
                empty_note(
                    ui,
                    "None yet. Import legacy FreeTube data from Settings, or subscribe on a channel page.",
                );
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("library-subs")
                    .max_height(170.0)
                    .show(ui, |ui| {
                        for channel in &self.library.subscriptions {
                            action_row(ui, &channel.name, "", |ui| {
                                if ui.small_button("Unsubscribe").clicked() {
                                    unsubscribe_id = Some(channel.id.clone());
                                }
                            });
                        }
                    });
            }
        });
        if let Some(channel_id) = unsubscribe_id {
            if self.library.unsubscribe(&channel_id) {
                self.save_library_best_effort();
                self.notify("Unsubscribed".to_owned());
            }
        }

        let mut confirm_clear_history = false;
        let mut cancel_clear_history = false;
        let history_count = self.library.history.len();
        settings_section(ui, &format!("History ({history_count})"), |ui| {
            if self.library.history.is_empty() {
                empty_note(
                    ui,
                    "Nothing played or imported yet. Videos you open here are recorded automatically.",
                );
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("library-history")
                    .max_height(200.0)
                    .show(ui, |ui| {
                        for entry in &self.library.history {
                            let row = action_row(ui, &entry.title, &entry.author, |_| {});
                            video_context_menu(
                                &row,
                                &Video {
                                    id: entry.video_id.clone(),
                                    title: entry.title.clone(),
                                    uploader: entry.author.clone(),
                                    ..Default::default()
                                },
                            );
                        }
                    });
                ui.add_space(6.0);
                if self.history_confirm_clear {
                    ui.horizontal(|ui| {
                        if ui
                            .add(
                                egui::Button::new(
                                    RichText::new("Confirm clear history").color(theme::p().error),
                                )
                                .small(),
                            )
                            .clicked()
                        {
                            confirm_clear_history = true;
                        }
                        if ui.small_button("Cancel").clicked() {
                            cancel_clear_history = true;
                        }
                    });
                } else if ui.small_button("Clear history").clicked() {
                    self.history_confirm_clear = true;
                }
            }
        });
        if cancel_clear_history {
            self.history_confirm_clear = false;
        }
        if confirm_clear_history {
            self.library.clear_history();
            self.save_library_best_effort();
            self.history_confirm_clear = false;
            self.notify("History cleared".to_owned());
        }

        let mut activate_id: Option<String> = None;
        let mut remove_profile_id: Option<String> = None;
        let mut add_profile_clicked = false;
        let profile_count = self.library.profiles.len();
        settings_section(ui, &format!("Profiles ({profile_count})"), |ui| {
            ui.horizontal(|ui| {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.new_profile_name)
                        .desired_width(220.0)
                        .hint_text("New profile name"),
                );
                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                    add_profile_clicked = true;
                }
                if ui.small_button("Add profile").clicked() {
                    add_profile_clicked = true;
                }
            });
            ui.add_space(6.0);
            if self.library.profiles.is_empty() {
                empty_note(ui, "No profiles yet — add one above, or import legacy FreeTube data from Settings.");
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("library-profiles")
                    .max_height(130.0)
                    .show(ui, |ui| {
                        for profile in &self.library.profiles {
                            let active = profile.id == self.settings.active_profile;
                            let marker = if active { "▶" } else { "●" };
                            let profile_id = profile.id.clone();
                            action_row(
                                ui,
                                &format!("{marker}  {}", profile.name),
                                &format!("{} channels", profile.channel_ids.len()),
                                |ui| {
                                    if !active && ui.small_button("Use").clicked() {
                                        activate_id = Some(profile_id.clone());
                                    }
                                    if profile_id != "allChannels"
                                        && ui.small_button("Remove").clicked()
                                    {
                                        remove_profile_id = Some(profile_id.clone());
                                    }
                                },
                            );
                        }
                    });
            }
        });
        if let Some(id) = activate_id {
            self.activate_profile(id);
        }
        if add_profile_clicked {
            self.add_profile_from_input();
        }
        if let Some(id) = remove_profile_id {
            self.remove_profile_by_id(&id);
        }

        let mut open_playlists = false;
        let playlist_count = self.library.playlists.len();
        settings_section(ui, &format!("Playlists ({playlist_count})"), |ui| {
            ui.horizontal(|ui| {
                ui.set_min_width(ui.available_width());
                hint(ui, "Favorites and Watch Later are pinned in the sidebar.");
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.small_button("Open Playlists page").clicked() {
                        open_playlists = true;
                    }
                });
            });
        });
        if open_playlists {
            self.current_tab = Tab::Playlists;
        }

        let mut clear_search_history = false;
        let search_count = self.library.search_history.len();
        settings_section(ui, &format!("Search history ({search_count})"), |ui| {
            if self.library.search_history.is_empty() {
                empty_note(ui, "No searches recorded or imported yet.");
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("library-search-history")
                    .max_height(140.0)
                    .show(ui, |ui| {
                        for entry in &self.library.search_history {
                            action_row(ui, &entry.query, "", |_| {});
                        }
                    });
                ui.add_space(6.0);
                if ui.small_button("Clear search history").clicked() {
                    clear_search_history = true;
                }
            }
        });
        if clear_search_history {
            self.library.search_history.clear();
            self.save_library_best_effort();
            self.notify("Search history cleared".to_owned());
        }
    }

    pub(super) fn draw_settings(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Settings").size(15.0).strong());
        ui.add_space(12.0);

        settings_section(ui, "Download directory", |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("\u{f07b}").size(20.0));
                ui.add(
                    egui::TextEdit::singleline(&mut self.download_directory_edit)
                        .desired_width((ui.available_width() - 130.0).max(160.0)),
                );
                let choose = egui::Button::new(RichText::new("Choose folder…").strong())
                    .fill(theme::p().accent);
                if ui.add(choose).clicked() {
                    self.open_folder_chooser();
                }
            });
            ui.label(
                RichText::new(
                    "Use an absolute path. yt-dlp writes files directly to this directory.",
                )
                .size(9.0)
                .color(theme::p().text_muted),
            );
            ui.add_space(8.0);
            if ui.button("Save settings").clicked() {
                let path = PathBuf::from(self.download_directory_edit.trim());
                if !path.is_absolute() {
                    self.error_message =
                        Some("The download directory must be an absolute path".to_owned());
                } else {
                    self.settings.download_directory = path.to_string_lossy().into_owned();
                    self.settings.invidious_instance = self
                        .invidious_instance_edit
                        .trim()
                        .trim_end_matches('/')
                        .to_owned();
                    match storage::save_settings(&self.settings) {
                        Ok(()) => {
                            self.notify("Settings saved".to_owned());
                            self.error_message = None;
                        }
                        Err(error) => self.error_message = Some(error.to_string()),
                    }
                }
            }
        });

        settings_section(ui, "Appearance", |ui| self.draw_appearance(ui));

        settings_section(ui, "Playback", |ui| {
            ui.horizontal(|ui| {
                ui.label("Maximum height (0 = unlimited):");
                ui.add(
                    egui::DragValue::new(&mut self.settings.max_height)
                        .range(0..=8640)
                        .speed(10),
                );
            });
            ui.label(
                RichText::new("H.264 is preferred at or below the cap so Intel iGPUs without AV1/VP9 hardware decode do not fall back to software decoding. Applies to the next Play/Download; press Save settings to persist.")
                    .size(9.0)
                    .color(theme::p().text_muted),
            );
            ui.horizontal(|ui| {
                ui.label("UI scale:");
                ui.add(
                    egui::Slider::new(&mut self.settings.ui_scale, 0.7..=1.6)
                        .suffix("×")
                        .step_by(0.05),
                );
                ui.label(
                    RichText::new("(fonts & interface; applies live, Save persists)")
                        .size(9.0)
                        .color(theme::p().text_muted),
                );
            });
        });

        settings_section(ui, "Downloads / export", |ui| {
            ui.horizontal(|ui| {
                ui.label("Regular videos:");
                for (height, label) in [(1080u32, "1080p (1920×1080)"), (2160, "4K (3840×2160)")]
                {
                    if ui
                        .selectable_label(self.settings.download_regular_height == height, label)
                        .clicked()
                    {
                        self.settings.download_regular_height = height;
                        if let Err(error) = storage::save_settings(&self.settings) {
                            eprintln!("veytune: could not save export settings: {error}");
                        }
                    }
                }
            });
            ui.horizontal(|ui| {
                ui.label("YouTube Shorts:");
                for (height, label) in [(1920u32, "1080×1920"), (1280, "720×1280")] {
                    if ui
                        .selectable_label(self.settings.download_shorts_height == height, label)
                        .clicked()
                    {
                        self.settings.download_shorts_height = height;
                        if let Err(error) = storage::save_settings(&self.settings) {
                            eprintln!("veytune: could not save export settings: {error}");
                        }
                    }
                }
            });
            ui.label(
                RichText::new(
                    "Exports are MP4 (regular videos with fast-start moov), H.264 (High profile) + AAC-LC preferred, landscape 16:9 for regular and vertical 9:16 for Shorts. Frame rate and BT.709 colour match the source.",
                )
                .size(9.0)
                .color(theme::p().text_muted),
            );
        });

        settings_section(ui, "Integrations & privacy", |ui| {
            ui.checkbox(
                &mut self.settings.sponsorblock,
                "SponsorBlock segment marking (via yt-dlp; contacts sponsor.ajay.app)",
            );
            ui.label(
                RichText::new("Marks sponsor/intro/outro segments as chapters in downloads (not during playback). Press Save settings to persist.")
                    .size(9.0)
                    .color(theme::p().text_muted),
            );
            ui.add_space(8.0);
            ui.checkbox(
                &mut self.settings.dearrow,
                "DeArrow titles/thumbnails (contacts sponsor.ajay.app + dearrow-thumb.ajay.app)",
            );
            ui.checkbox(
                &mut self.settings.invidious_enabled,
                "Use Invidious instance for search/feed instead of yt-dlp",
            );
            ui.horizontal(|ui| {
                ui.label("Instance:");
                ui.text_edit_singleline(&mut self.invidious_instance_edit);
            });
            ui.label(
                RichText::new("Host only, e.g. inv.nadeko.net (https assumed). Press Save settings to persist all of the above.")
                    .size(9.0)
                    .color(theme::p().text_muted),
            );
        });

        settings_section(ui, "External proxy", |ui| {
            ui.checkbox(
                &mut self.settings.proxy_enabled,
                "Send all traffic through an HTTP proxy",
            );
            ui.horizontal(|ui| {
                ui.label("Proxy:");
                ui.add(
                    egui::TextEdit::singleline(&mut self.settings.proxy_url)
                        .hint_text("http://127.0.0.1:8118"),
                );
            });
            if self.settings.proxy_enabled {
                if let Err(error) = crate::proxy::normalize(&self.settings.proxy_url) {
                    ui.colored_label(ui.visuals().error_fg_color, error);
                }
            }
            ui.label(
                RichText::new("HTTP proxies only; SOCKS is not supported. Press Save proxy, then restart VeyTune. A password is stored unencrypted in the settings file.")
                    .size(9.0)
                    .color(theme::p().text_muted),
            );
            if ui.button("Save proxy").clicked() {
                match storage::save_settings(&self.settings) {
                    Ok(()) => {
                        self.notify("Saved. Restart VeyTune to apply".to_owned());
                        self.error_message = None;
                    }
                    Err(error) => self.error_message = Some(error.to_string()),
                }
            }
        });

        settings_section(ui, "Legacy FreeTube data", |ui| {
            ui.label(
                RichText::new(format!(
                    "Subscriptions: {}, profiles: {}, playlists: {}, history entries: {}. Choose your FreeTube data folder to import; its files are only read.",
                    self.library.subscriptions.len(),
                    self.library.profiles.len(),
                    self.library.playlists.len(),
                    self.library.history.len()
                ))
                .size(9.0)
                .color(theme::p().text_muted),
            );
            let importing = self.import_receiver.is_some();
            if ui
                .add_enabled(
                    !importing,
                    egui::Button::new(if importing {
                        "Importing…"
                    } else {
                        "Choose FreeTube folder…"
                    }),
                )
                .clicked()
            {
                self.open_legacy_chooser();
            }
        });

        settings_section(ui, "Subscriptions", |ui| {
            ui.label(
                RichText::new("Export writes to a file you choose (active profile). Import accepts .opml/.xml, YouTube/NewPipe .json, .csv, and VeyTune .db files.")
                    .size(9.0)
                    .color(theme::p().text_muted),
            );
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui.small_button("Export OPML…").clicked() {
                    self.open_export_chooser(importer::SubscriptionExport::Opml);
                }
                if ui.small_button("Export YouTube JSON…").clicked() {
                    self.open_export_chooser(importer::SubscriptionExport::YoutubeJson);
                }
                if ui.small_button("Export CSV…").clicked() {
                    self.open_export_chooser(importer::SubscriptionExport::Csv);
                }
                if ui.small_button("Export NewPipe JSON…").clicked() {
                    self.open_export_chooser(importer::SubscriptionExport::NewPipeJson);
                }
                if ui.small_button("Export VeyTune DB…").clicked() {
                    self.open_export_chooser(importer::SubscriptionExport::VeytuneDb);
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("Import file:");
                let chosen = self.subscriptions_import_path_edit.trim();
                ui.label(
                    RichText::new(if chosen.is_empty() {
                        "(none chosen)"
                    } else {
                        chosen
                    })
                    .size(9.0)
                    .color(theme::p().text_dim),
                );
                if ui.small_button("Choose file…").clicked() {
                    self.open_import_chooser();
                }
            });
        });

        settings_section(ui, "Backup", |ui| {
            hint(
                ui,
                "One file with subscriptions, history, playlists and preferences. The proxy address is left out.",
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.small_button("Back up everything…").clicked() {
                    self.open_backup_chooser();
                }
                if ui.small_button("Restore backup…").clicked() {
                    self.open_restore_chooser();
                }
            });
        });

        settings_section(ui, "External tools", |ui| {
            ui.label(format!(
                "yt-dlp: {}",
                self.yt_dlp_version.as_deref().unwrap_or("not detected")
            ));
            ui.label("Playback: mpv (install separately)");
            ui.label("Media merging: ffmpeg (recommended)");
            if let Some(problem) = crate::ytdlp::quickjs_problem() {
                ui.colored_label(theme::p().error, problem);
            }
        });

        settings_section(ui, "Performance", |ui| {
            ui.label(
                RichText::new(self.ytdlp.diagnostics())
                    .monospace()
                    .size(11.0),
            );
            ui.label(
                RichText::new("CPU, JavaScript time and memory are sampled, so approximate.")
                    .color(theme::p().text_muted),
            );
            ui.horizontal(|ui| {
                if ui.button("Copy report").clicked() {
                    ui.ctx().copy_text(self.ytdlp.diagnostics());
                    self.notify("Report copied".to_owned());
                }
                if ui.button("Clear data").clicked() {
                    self.ytdlp.clear_stats();
                    self.notify("Performance data cleared".to_owned());
                }
            });
            let (iq, dq, bq, active, panics, submitted, rejected) = self.workers.stats();
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "Workers: {active} running; queues interactive {iq}, downloads {dq}, background {bq}; submitted {submitted}, rejected {rejected}, panicked {panics}"
                ))
                .size(9.0)
                .color(theme::p().text_muted),
            );
            let (mut threads, mut changed) = (self.settings.worker_threads, false);
            ui.horizontal(|ui| {
                ui.label("Background worker threads:");
                changed |= ui
                    .add(egui::DragValue::new(&mut threads).range(1..=16))
                    .changed();
            });
            if changed {
                self.settings.worker_threads = threads.clamp(1, 16);
                if let Err(error) = storage::save_settings(&self.settings) {
                    self.error_message = Some(error.to_string());
                } else {
                    self.notify("Worker thread count saved; restart VeyTune to apply".to_owned());
                }
            }
        });

        settings_section(ui, "Keyboard shortcuts", |ui| {
            ui.label("K: pause or play");
            ui.label("C: captions on or off");
            ui.label("F: fullscreen (Esc leaves it)");
            ui.label("Q: close picture-in-picture");
        });

        settings_section(ui, "About", |ui| {
            ui.label(format!("VeyTune {}", env!("CARGO_PKG_VERSION")));
            ui.label("Created by Dadang Mahfud (kafudz)");
            ui.label("https://github.com/kafudz/veytune");
        });
    }

    fn draw_appearance(&mut self, ui: &mut egui::Ui) {
        let mut picked = None;
        let active = theme::p().id;
        ui.horizontal_wrapped(|ui| {
            ui.label("Theme:");
            for t in &theme::THEMES {
                if ui.selectable_label(active == t.id, t.name).clicked() {
                    picked = Some(t.id);
                }
            }
            if ui
                .selectable_label(active == theme::CUSTOM_ID, "Custom")
                .clicked()
            {
                picked = Some(theme::CUSTOM_ID);
            }
        });
        let mut changed = false;
        if let Some(id) = picked {
            self.settings.theme = id.to_owned();
            changed = true;
        }
        if self.settings.theme == theme::CUSTOM_ID {
            ui.add_space(6.0);
            let colors = &mut self.settings.custom_colors;
            ui.horizontal_wrapped(|ui| {
                for (label, value) in [
                    ("Background", &mut colors.background),
                    ("Cards", &mut colors.surface),
                    ("Text", &mut colors.text),
                    ("Accent", &mut colors.accent),
                    ("Links", &mut colors.link),
                ] {
                    changed |= ui.color_edit_button_srgb(value).changed();
                    ui.label(label);
                    ui.add_space(8.0);
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label("Start from:");
                for t in &theme::THEMES {
                    if ui.small_button(t.name).clicked() {
                        *colors = theme::CustomColors::from_palette(t);
                        changed = true;
                    }
                }
            });
            if colors.hard_to_read() {
                ui.colored_label(
                    theme::p().error,
                    "Some text will be hard to read with these colours.",
                );
            }
        }
        if changed {
            theme::apply(ui.ctx(), &self.settings.theme, &self.settings.custom_colors);
            self.theme_unsaved = true;
        }
        // Dragging in the colour picker changes it every frame; save once.
        if self.theme_unsaved && !ui.input(|i| i.pointer.any_down()) {
            self.theme_unsaved = false;
            if let Err(error) = storage::save_settings(&self.settings) {
                self.error_message = Some(error.to_string());
            }
        }
    }
}
