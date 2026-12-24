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
            }
        });

        let mut activate_id: Option<String> = None;
        let profile_count = self.library.profiles.len();
        settings_section(ui, &format!("Profiles ({profile_count})"), |ui| {
            if self.library.profiles.is_empty() {
                empty_note(ui, "None imported yet.");
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("library-profiles")
                    .max_height(130.0)
                    .show(ui, |ui| {
                        for profile in &self.library.profiles {
                            let active = profile.id == self.settings.active_profile;
                            let marker = if active { "▶" } else { "●" };
                            action_row(
                                ui,
                                &format!("{marker}  {}", profile.name),
                                &format!("{} channels", profile.channel_ids.len()),
                                |ui| {
                                    if !active && ui.small_button("Use").clicked() {
                                        activate_id = Some(profile.id.clone());
                                    }
                                },
                            );
                        }
                    });
            }
        });
        if let Some(id) = activate_id {
            self.settings.active_profile = id;
            match storage::save_settings(&self.settings) {
                Err(error) => self.error_message = Some(error.to_string()),
                Ok(()) => self.notify("Active profile changed".to_owned()),
            }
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
            ui.text_edit_singleline(&mut self.download_directory_edit);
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
                            self.status_message = "Settings saved".to_owned();
                            self.error_message = None;
                        }
                        Err(error) => self.error_message = Some(error.to_string()),
                    }
                }
            }
        });

        settings_section(ui, "Appearance", |ui| {
            let mut picked = None;
            ui.horizontal_wrapped(|ui| {
                ui.label("Theme:");
                for t in &theme::THEMES {
                    if ui.selectable_label(theme::p().id == t.id, t.name).clicked() {
                        picked = Some(t.id);
                    }
                }
            });
            if let Some(id) = picked {
                theme::apply(ui.ctx(), id);
                self.settings.theme = id.to_owned();
                match storage::save_settings(&self.settings) {
                    Ok(()) => self.notify("Theme changed".to_owned()),
                    Err(error) => self.error_message = Some(error.to_string()),
                }
            }
        });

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

        settings_section(ui, "Integrations & privacy", |ui| {
            ui.checkbox(
                &mut self.settings.sponsorblock,
                "SponsorBlock segment marking (via yt-dlp; contacts sponsor.ajay.app)",
            );
            ui.label(
                RichText::new("Marks sponsor/intro/outro segments as chapters in downloads and mpv playback. Press Save settings to persist.")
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
            ui.checkbox(
                &mut self.settings.ytjs_enabled,
                "Use embedded youtubei.js (Deno) for search/comments/URLs instead of yt-dlp (falls back on failure)",
            );
            ui.add_enabled(
                self.settings.ytjs_enabled && !self.settings.invidious_enabled,
                egui::Checkbox::new(
                    &mut self.settings.builtin_refresh,
                    "Refresh subscriptions with youtubei.js too (less CPU; yt-dlp takes over on failure)",
                ),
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
                RichText::new("HTTP proxies only; SOCKS is not supported. Press Save proxy, then restart Veytune. A password is stored unencrypted in the settings file.")
                    .size(9.0)
                    .color(theme::p().text_muted),
            );
            if ui.button("Save proxy").clicked() {
                match storage::save_settings(&self.settings) {
                    Ok(()) => {
                        self.status_message = "Saved. Restart Veytune to apply".to_owned();
                        self.error_message = None;
                    }
                    Err(error) => self.error_message = Some(error.to_string()),
                }
            }
        });

        settings_section(ui, "Legacy FreeTube data", |ui| {
            ui.label(
                RichText::new(format!(
                    "Subscriptions: {}, profiles: {}, playlists: {}, history entries: {}. Import reads {} read-only — the legacy NeDB files are never modified.",
                    self.library.subscriptions.len(),
                    self.library.profiles.len(),
                    self.library.playlists.len(),
                    self.library.history.len(),
                    importer::legacy_user_data_dir().display()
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
                        "Import legacy subscriptions & history"
                    }),
                )
                .clicked()
            {
                self.start_import();
            }
        });

        settings_section(ui, "Subscriptions", |ui| {
            ui.label(
                RichText::new("Export writes to a file you choose (active profile). Import accepts .opml/.xml, YouTube/NewPipe .json, .csv, and Veytune .db files.")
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
                if ui.small_button("Export Veytune DB…").clicked() {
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

        settings_section(ui, "External tools", |ui| {
            ui.label(format!(
                "yt-dlp: {}",
                self.yt_dlp_version.as_deref().unwrap_or("not detected")
            ));
            ui.label("Playback: mpv (install separately)");
            ui.label("Media merging: ffmpeg (recommended)");
        });

        self.draw_file_chooser(ui.ctx());
    }

    fn open_export_chooser(&mut self, kind: importer::SubscriptionExport) {
        let date = today_civil_string();
        let name_edit = match kind {
            importer::SubscriptionExport::Opml => {
                format!("veytune-subscriptions-{date}.opml")
            }
            importer::SubscriptionExport::YoutubeJson => {
                format!("veytune-subscriptions-{date}.json")
            }
            importer::SubscriptionExport::Csv => {
                format!("veytune-subscriptions-{date}.csv")
            }
            importer::SubscriptionExport::NewPipeJson => {
                format!("newpipe-subscriptions-{date}.json")
            }
            importer::SubscriptionExport::VeytuneDb => {
                format!("veytune-subscriptions-{date}.db")
            }
        };
        self.file_chooser = Some(FileChooser {
            mode: FileChooserMode::Export(kind),
            dir: self.export_dir(),
            name_edit,
            selected: None,
        });
    }

    fn open_import_chooser(&mut self) {
        self.file_chooser = Some(FileChooser {
            mode: FileChooserMode::Import,
            dir: self.export_dir(),
            name_edit: String::new(),
            selected: None,
        });
    }

    /// Pop-up directory/file chooser for subscription export/import.
    fn draw_file_chooser(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.file_chooser.take() else {
            return;
        };
        let mut confirm_path: Option<PathBuf> = None;
        let mut cancel = false;
        let title = match &state.mode {
            FileChooserMode::Export(_) => "Export subscriptions",
            FileChooserMode::Import => "Import subscriptions",
        };
        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .fixed_size([560.0, 400.0])
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.label(
                    RichText::new(state.dir.display().to_string())
                        .size(9.0)
                        .color(theme::p().text_dim),
                );
                ui.separator();
                let mut nav_dir: Option<PathBuf> = None;
                let mut double_pick: Option<PathBuf> = None;
                egui::ScrollArea::vertical()
                    .id_salt("file-chooser-list")
                    .auto_shrink([false, false])
                    .max_height(230.0)
                    .show(ui, |ui| {
                        if let Some(parent) = state.dir.parent() {
                            if ui.selectable_label(false, "..").clicked() {
                                nav_dir = Some(parent.to_path_buf());
                            }
                        }
                        let mut entries: Vec<(String, PathBuf, bool)> = Vec::new();
                        if let Ok(read) = std::fs::read_dir(&state.dir) {
                            for entry in read.flatten() {
                                let is_dir = entry.file_type().is_ok_and(|t| t.is_dir());
                                let visible = is_dir
                                    || matches!(state.mode, FileChooserMode::Import)
                                        && entry
                                            .path()
                                            .extension()
                                            .and_then(|e| e.to_str())
                                            .is_some_and(|ext| {
                                                ["opml", "xml", "json", "csv", "db"]
                                                    .contains(&ext.to_ascii_lowercase().as_str())
                                            });
                                if visible {
                                    entries.push((
                                        entry.file_name().to_string_lossy().into_owned(),
                                        entry.path(),
                                        is_dir,
                                    ));
                                }
                            }
                        }
                        entries.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
                        for (name, path, is_dir) in &entries {
                            let selected = state.selected.as_ref() == Some(path);
                            let label = if *is_dir {
                                format!("{name}/")
                            } else {
                                name.clone()
                            };
                            let resp = ui.selectable_label(selected, label);
                            if resp.clicked() {
                                if *is_dir {
                                    nav_dir = Some(path.clone());
                                } else {
                                    state.selected = Some(path.clone());
                                }
                            }
                            if resp.double_clicked() {
                                if *is_dir {
                                    nav_dir = Some(path.clone());
                                } else {
                                    double_pick = Some(path.clone());
                                }
                            }
                        }
                    });
                if let Some(dir) = nav_dir {
                    state.dir = dir;
                    state.selected = None;
                }
                ui.separator();
                match &state.mode {
                    FileChooserMode::Export(_) => {
                        ui.horizontal(|ui| {
                            ui.label("File name:");
                            ui.text_edit_singleline(&mut state.name_edit);
                        });
                    }
                    FileChooserMode::Import => {
                        ui.label(format!(
                            "Selected: {}",
                            state
                                .selected
                                .as_ref()
                                .map(|p| p.display().to_string())
                                .unwrap_or_else(|| "—".to_owned())
                        ));
                    }
                }
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        cancel = true;
                    }
                    let (label, can_confirm) = match &state.mode {
                        FileChooserMode::Export(_) => {
                            ("Export", !state.name_edit.trim().is_empty())
                        }
                        FileChooserMode::Import => ("Import", state.selected.is_some()),
                    };
                    if ui
                        .add_enabled(can_confirm, egui::Button::new(label))
                        .clicked()
                    {
                        confirm_path = Some(match &state.mode {
                            FileChooserMode::Export(_) => state.dir.join(state.name_edit.trim()),
                            FileChooserMode::Import => {
                                state.selected.clone().expect("can_confirm checked")
                            }
                        });
                    }
                });
                if let Some(path) = double_pick {
                    if matches!(state.mode, FileChooserMode::Import) {
                        confirm_path = Some(path);
                    }
                }
            });
        if cancel {
            return;
        }
        if let Some(path) = confirm_path {
            match state.mode {
                FileChooserMode::Export(kind) => {
                    self.export_subscriptions_to(kind, path);
                }
                FileChooserMode::Import => {
                    self.subscriptions_import_path_edit = path.display().to_string();
                    self.import_subscriptions_file();
                }
            }
            return;
        }
        self.file_chooser = Some(state);
    }
}
