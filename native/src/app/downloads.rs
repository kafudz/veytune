//! Downloads: starting yt-dlp downloads and the Downloads page.

use super::*;

impl VeytuneApp {
    pub(super) fn start_download(&mut self, video: Video) {
        // Two yt-dlp processes writing the same output file concurrently
        // (--continue/--no-overwrites only checks existence at startup)
        // corrupt the download. Refuse a duplicate while one is running.
        if self
            .downloads
            .iter()
            .any(|t| !t.finished && t.video_id == video.id)
        {
            self.error_message = Some("This video is already downloading".to_owned());
            self.current_tab = Tab::Downloads;
            return;
        }
        let destination = PathBuf::from(self.settings.download_directory.trim());
        if destination.as_os_str().is_empty() || !destination.is_absolute() {
            self.error_message =
                Some("Choose an absolute download directory in Settings".to_owned());
            return;
        }

        let task_id = self.next_task_id;
        self.next_task_id = self.next_task_id.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        self.downloads.push(DownloadTask {
            id: task_id,
            video_id: video.id.clone(),
            title: video.title.clone(),
            progress: 0.0,
            status: "Starting yt-dlp…".to_owned(),
            finished: false,
            failed: false,
            cancel: cancel.clone(),
            delete_requested: false,
        });
        self.current_tab = Tab::Downloads;
        self.status_message = format!("Downloading {}", video.title);
        let ytdlp = self.ytdlp.clone();
        let events = self.download_sender.clone();
        let max_height = self.settings.max_height;
        let sponsorblock = self.settings.sponsorblock;
        let url = video.display_url();
        self.workers.spawn(move || {
            if let Err(error) = ytdlp.download(
                &url,
                &destination,
                &crate::ytdlp::DownloadOptions {
                    max_height,
                    sponsorblock,
                },
                task_id,
                &events,
                &cancel,
            ) {
                let _ = events.send(DownloadEvent {
                    task_id,
                    progress: None,
                    message: error.to_string(),
                    finished: true,
                    failed: true,
                });
            }
        });
    }

    /// Delete one download: cancel it if running, remove its files
    /// (matching `[video_id]` in the download directory, yt-dlp's
    /// `%(title)s [%(id)s].%(ext)s` template), and drop the entry.
    pub(super) fn delete_download(&mut self, task_id: u64) {
        let Some((video_id, finished, cancel)) = self
            .downloads
            .iter()
            .find(|t| t.id == task_id)
            .map(|t| (t.video_id.clone(), t.finished, t.cancel.clone()))
        else {
            return;
        };
        if !finished {
            // yt-dlp may still be writing: stop it first, delete when the
            // worker confirms (see `receive_background_events`).
            cancel.store(true, Ordering::Relaxed);
            if let Some(task) = self.downloads.iter_mut().find(|t| t.id == task_id) {
                task.delete_requested = true;
                task.status = "Deleting…".to_owned();
            }
            return;
        }
        let dir = PathBuf::from(self.settings.download_directory.trim());
        let mut removed = 0;
        if let Ok(read) = std::fs::read_dir(&dir) {
            for entry in read.flatten() {
                if entry
                    .file_name()
                    .to_string_lossy()
                    .contains(&format!("[{video_id}]"))
                    && std::fs::remove_file(entry.path()).is_ok()
                {
                    removed += 1;
                }
            }
        }
        self.downloads.retain(|t| t.id != task_id);
        self.notify(format!("Deleted download ({removed} files removed)"));
    }

    fn delete_finished_downloads(&mut self) {
        let finished_ids: Vec<u64> = self
            .downloads
            .iter()
            .filter(|t| t.finished)
            .map(|t| t.id)
            .collect();
        for id in finished_ids {
            self.delete_download(id);
        }
    }

    pub(super) fn draw_downloads(&mut self, ui: &mut egui::Ui) {
        ui.label(RichText::new("Downloads").size(15.0).strong());
        ui.label(
            RichText::new(self.settings.download_directory.clone())
                .size(9.0)
                .color(theme::p().text_dim),
        );
        ui.add_space(14.0);
        let mut cancel_id: Option<u64> = None;
        let mut delete_id: Option<u64> = None;
        let mut clear_finished = false;
        if self.downloads.iter().any(|t| t.finished) {
            let confirming = self.delete_confirm.as_deref() == Some("download:all");
            if ui
                .add(
                    egui::Button::new(
                        RichText::new(if confirming {
                            "Confirm delete finished downloads?"
                        } else {
                            "Delete finished downloads…"
                        })
                        .color(if confirming {
                            theme::p().error
                        } else {
                            theme::p().text
                        }),
                    )
                    .small(),
                )
                .clicked()
            {
                if confirming {
                    clear_finished = true;
                } else {
                    self.delete_confirm = Some("download:all".to_owned());
                }
            }
            ui.add_space(10.0);
        }
        egui::ScrollArea::vertical().show(ui, |ui| {
            for task in &self.downloads {
                egui::Frame::group(ui.style())
                    .fill(theme::p().card)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(task.title.clone()).strong());
                            if !task.finished && ui.button("Cancel").clicked() {
                                cancel_id = Some(task.id);
                            }
                            let confirm_key = format!("download:{}", task.id);
                            let confirming =
                                self.delete_confirm.as_deref() == Some(confirm_key.as_str());
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new(if confirming {
                                            "Confirm delete?"
                                        } else {
                                            "Delete"
                                        })
                                        .color(
                                            if confirming {
                                                theme::p().error
                                            } else {
                                                theme::p().text
                                            },
                                        ),
                                    )
                                    .small(),
                                )
                                .clicked()
                            {
                                if confirming {
                                    delete_id = Some(task.id);
                                } else {
                                    self.delete_confirm = Some(confirm_key);
                                }
                            }
                        });
                        ui.add(egui::ProgressBar::new(task.progress / 100.0).show_percentage());
                        let color = if task.failed {
                            theme::p().error
                        } else if task.finished {
                            theme::p().success
                        } else {
                            theme::p().text_dim
                        };
                        ui.label(RichText::new(task.status.clone()).size(9.0).color(color));
                    });
                ui.add_space(6.0);
            }
            if self.downloads.is_empty() {
                ui.label(
                    RichText::new("No downloads yet. Start one from Search.")
                        .color(theme::p().text_muted),
                );
            }
        });
        if let Some(id) = cancel_id {
            if let Some(task) = self.downloads.iter_mut().find(|t| t.id == id) {
                task.cancel.store(true, Ordering::Relaxed);
                task.status = "Cancelling…".to_owned();
            }
        }
        if let Some(id) = delete_id {
            self.delete_confirm = None;
            self.delete_download(id);
        }
        if clear_finished {
            self.delete_confirm = None;
            self.delete_finished_downloads();
        }
    }
}
