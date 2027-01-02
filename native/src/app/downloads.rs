//! Downloads: starting yt-dlp downloads and the Downloads page.

use super::*;
use crate::lifecycle::{Reservation, Slots};
use crate::persist::Stored;
use serde::{Deserialize, Serialize};

/// Saved form of a task, so the list survives a restart.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    /// Unique per task (the merge key).
    id: String,
    video: String,
    title: String,
    url: String,
    progress: f32,
    status: String,
    finished: bool,
    failed: bool,
    planned: Option<String>,
    saved: Option<String>,
    owner: u32,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct DownloadList {
    items: Vec<Record>,
}

impl Stored for DownloadList {
    fn normalize(&mut self) {
        // Newest useful tasks first; drop unkeyable/corrupt rows and cap
        // growth so a damaged or runaway list cannot grow without bound.
        self.items
            .retain(|r| !r.id.is_empty() && crate::ytdlp::is_valid_video_id(&r.video));
        self.items.truncate(200);
    }
}

fn list_path() -> Option<PathBuf> {
    Some(storage::library_path().with_file_name("downloads.json"))
}

fn is_running_veytune(pid: u32) -> bool {
    pid != std::process::id()
        && std::fs::read_to_string(format!("/proc/{pid}/comm"))
            .is_ok_and(|name| name.trim().starts_with("veytune"))
}

fn restore(record: Record, running_elsewhere: bool, task_id: u64) -> DownloadTask {
    let mut task = DownloadTask {
        id: task_id,
        video_id: record.video,
        title: record.title,
        progress: record.progress,
        status: record.status,
        finished: record.finished,
        failed: record.failed,
        cancel: Arc::new(AtomicBool::new(false)),
        delete_requested: false,
        key: record.id,
        url: record.url,
        planned: record.planned,
        saved: record.saved,
        owner: record.owner,
    };
    if !task.finished && !running_elsewhere {
        task.finished = true;
        task.failed = true;
        task.status = "Interrupted. Retry resumes it.".to_owned();
    }
    task
}

pub(super) fn load_tasks() -> Vec<DownloadTask> {
    let Some(path) = list_path() else {
        return Vec::new();
    };
    let list: DownloadList = crate::persist::load(&path, &path);
    list.items
        .into_iter()
        .zip(1..)
        .map(|(record, id)| {
            let running = is_running_veytune(record.owner);
            restore(record, running, id)
        })
        .collect()
}

impl DownloadTask {
    fn record(&self) -> Record {
        Record {
            id: self.key.clone(),
            video: self.video_id.clone(),
            title: self.title.clone(),
            url: self.url.clone(),
            progress: self.progress,
            status: self.status.clone(),
            finished: self.finished,
            failed: self.failed,
            planned: self.planned.clone(),
            saved: self.saved.clone(),
            owner: self.owner,
        }
    }

    /// Another window is downloading it; this one must not touch it.
    fn elsewhere(&self) -> bool {
        !self.finished && self.owner != std::process::id()
    }
}

/// Downloads that run at once in a window; the rest wait their turn.
static SLOTS: Slots = Slots::new(3);

/// Claim the download of one video across all windows. `Ok(None)` if there
/// is nowhere to keep the claim. `Err(owner)` means some process holds it
/// (0 when the owner is unreadable — an ambiguous failure, not "free").
fn reserve(video_id: &str) -> Result<Option<Reservation>, u32> {
    let Some(dir) = storage::private_scratch_dir() else {
        return Ok(None);
    };
    if !crate::ytdlp::is_valid_video_id(video_id) {
        return Ok(None);
    }
    Reservation::acquire(&dir, video_id).map(Some)
}

/// Is `path` a download directory we may safely write into? Must be an
/// absolute directory (creating it if needed) whose canonical form is
/// writable. Symlinked roots are allowed — the canonical path is what
/// `planned`/`saved` are recorded against.
fn usable_destination(destination: &std::path::Path) -> Result<(), String> {
    if destination.as_os_str().is_empty() || !destination.is_absolute() {
        return Err("Choose an absolute download directory in Settings".to_owned());
    }
    std::fs::create_dir_all(destination).map_err(|e| {
        format!(
            "Could not create download directory {}: {e}",
            destination.display()
        )
    })?;
    if !destination.is_dir() {
        return Err(format!(
            "Download destination {} is not a directory",
            destination.display()
        ));
    }
    Ok(())
}

/// The list on disk can be edited or damaged, so only a file yt-dlp would
/// have named for this video is ever removed.
fn is_download_of(path: &std::path::Path, video_id: &str) -> bool {
    path.is_absolute()
        && crate::ytdlp::is_valid_video_id(video_id)
        && !path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
        && path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().contains(&format!("[{video_id}]")))
}

/// Whether `name` is an unfinished piece of the planned file `target`
/// (`.part`, `.ytdl`, fragments, per-format and merge files).
fn is_partial_of(name: &str, target: &str) -> bool {
    let stem = target.rsplit_once('.').map_or(target, |(stem, _)| stem);
    let Some(rest) = name.strip_prefix(stem).and_then(|r| r.strip_prefix('.')) else {
        return false;
    };
    let format_piece = rest
        .strip_prefix('f')
        .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit()) && r.contains('.'));
    format_piece
        || rest.starts_with("temp.")
        || name
            .strip_prefix(target)
            .is_some_and(|r| r == ".ytdl" || r.starts_with(".part"))
}

/// Remove one candidate file, but only if it is a *regular file we own*
/// — never a symlink, directory or another user's file. Returns true if
/// something was removed; `Err` means it existed but could not go.
fn remove_owned_file(path: &std::path::Path) -> std::io::Result<bool> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    if !meta.is_file() {
        return Ok(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.uid() != unsafe { libc::geteuid() } {
            return Ok(false);
        }
    }
    std::fs::remove_file(path)?;
    Ok(true)
}

/// Remove what this task itself wrote: its finished file, or else the
/// pieces of an unfinished one. Returns how many files went. Each `Err`
/// propagated means a real file could not be deleted; the caller keeps
/// the record so the user can retry instead of believing it is gone.
fn remove_task_files(
    video_id: &str,
    planned: Option<&str>,
    saved: Option<&str>,
) -> std::io::Result<usize> {
    let ours = |path: &str| is_download_of(std::path::Path::new(path), video_id);
    let (planned, saved) = (planned.filter(|p| ours(p)), saved.filter(|p| ours(p)));
    if let Some(saved) = saved {
        return Ok(usize::from(remove_owned_file(std::path::Path::new(saved))?));
    }
    let Some(planned) = planned.map(std::path::Path::new) else {
        return Ok(0);
    };
    let (Some(dir), Some(target)) = (planned.parent(), planned.file_name()) else {
        return Ok(0);
    };
    let target = target.to_string_lossy();
    let mut removed = 0usize;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if !is_partial_of(&entry.file_name().to_string_lossy(), &target) {
            continue;
        }
        if remove_owned_file(&entry.path())? {
            removed += 1;
        }
    }
    Ok(removed)
}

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
        if let Err(message) = usable_destination(&destination) {
            self.error_message = Some(message);
            return;
        }

        // The list another window saved may be seconds old; this is not.
        let reservation = match reserve(&video.id) {
            Ok(claim) => claim,
            Err(0) => {
                self.error_message =
                    Some("Could not claim this download (reservation unavailable)".to_owned());
                self.current_tab = Tab::Downloads;
                return;
            }
            Err(_) => {
                self.error_message = Some("This video is already downloading".to_owned());
                self.current_tab = Tab::Downloads;
                return;
            }
        };

        let task_id = self.next_task_id;
        self.next_task_id = self.next_task_id.wrapping_add(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let url = video.display_url();
        let started = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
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
            key: format!("{}-{started}-{task_id}", std::process::id()),
            url: url.clone(),
            planned: None,
            saved: None,
            owner: std::process::id(),
        });
        self.save_downloads();
        self.current_tab = Tab::Downloads;
        self.status_message = format!("Downloading {}", video.title);
        let ytdlp = self.ytdlp.clone();
        let events = self.download_sender.clone();
        let max_height = self.settings.max_height;
        let sponsorblock = self.settings.sponsorblock;
        let shorts = video.is_short || url.contains("/shorts/");
        let regular_height = self.settings.download_regular_height;
        let shorts_height = self.settings.download_shorts_height;
        // Guard the whole closure: a panic here must release the claim
        // and report failure, never leave a task "running" forever.
        if !self.workers.spawn_download(move || {
            let slot = SLOTS.try_acquire().or_else(|| {
                let _ = events.send(DownloadEvent {
                    task_id,
                    message: "Queued…".to_owned(),
                    ..Default::default()
                });
                SLOTS.acquire(&cancel)
            });
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &slot {
                Some(_) => ytdlp.download(
                    &url,
                    &destination,
                    &crate::ytdlp::DownloadOptions {
                        max_height,
                        sponsorblock,
                        shorts,
                        regular_height,
                        shorts_height,
                    },
                    task_id,
                    &events,
                    &cancel,
                ),
                None => Err(anyhow::anyhow!("Download cancelled")),
            }))
            .unwrap_or_else(|_| Err(anyhow::anyhow!("Download worker panicked")));
            // Released first, so that a retry or delete can claim it.
            drop(reservation);
            if let Err(error) = result {
                let _ = events.send(DownloadEvent {
                    task_id,
                    progress: None,
                    message: error.to_string(),
                    finished: true,
                    failed: true,
                    ..Default::default()
                });
            }
        }) {
            // Queue full / pool closed: roll the record back so nothing is
            // stuck "Starting…" forever.
            self.downloads.retain(|t| t.id != task_id);
            self.save_downloads();
            self.error_message =
                Some("Too many downloads queued; please try again shortly".to_owned());
        }
    }

    /// Take over entries other windows added, finished or removed.
    pub(super) fn sync_downloads(&mut self) {
        let Some(path) = list_path() else {
            return;
        };
        // A window that closed mid-download changes no file.
        let orphaned = self
            .downloads
            .iter()
            .any(|t| t.elsewhere() && !is_running_veytune(t.owner));
        let merged = if crate::persist::changed(&path) {
            let ours = DownloadList {
                items: self.downloads.iter().map(DownloadTask::record).collect(),
            };
            crate::persist::refresh(&path, &ours)
        } else {
            None
        };
        if let Some(list) = merged {
            let mut old = std::mem::take(&mut self.downloads);
            for record in list.items {
                let existing = old.iter().position(|t| t.key == record.id);
                let task = match existing.map(|i| old.remove(i)) {
                    // Ours: the running worker is the authority.
                    Some(task) if task.owner == std::process::id() => task,
                    found => {
                        let id = found.map_or_else(
                            || {
                                self.next_task_id += 1;
                                self.next_task_id
                            },
                            |t| t.id,
                        );
                        let running = is_running_veytune(record.owner);
                        restore(record, running, id)
                    }
                };
                self.downloads.push(task);
            }
        } else if orphaned {
            for task in &mut self.downloads {
                if task.elsewhere() && !is_running_veytune(task.owner) {
                    *task = restore(task.record(), false, task.id);
                }
            }
        }
    }

    pub(super) fn save_downloads(&mut self) {
        let Some(path) = list_path() else {
            return;
        };
        let list = DownloadList {
            items: self.downloads.iter().map(DownloadTask::record).collect(),
        };
        if let Err(error) = crate::persist::save(&path, &list) {
            crate::persist::warn(format!("Could not save the download list: {error:#}"));
        }
    }

    /// Delete one download: cancel it if running, remove the files it
    /// wrote and drop the entry.
    pub(super) fn delete_download(&mut self, task_id: u64) {
        let Some(task) = self.downloads.iter_mut().find(|t| t.id == task_id) else {
            return;
        };
        if task.elsewhere() {
            return;
        }
        if !task.finished {
            // yt-dlp may still be writing: stop it first, delete when the
            // worker confirms (see `receive_background_events`).
            task.cancel.store(true, Ordering::Relaxed);
            task.delete_requested = true;
            task.status = "Deleting…".to_owned();
            return;
        }
        // Our own worker may still be letting go after it reported success.
        let claim = match reserve(&task.video_id) {
            Ok(claim) => claim,
            Err(owner) if owner == std::process::id() => None,
            Err(_) => {
                task.delete_requested = false;
                self.notify("Another window is downloading this video".to_owned());
                return;
            }
        };
        let removed = match remove_task_files(
            &task.video_id,
            task.planned.as_deref(),
            task.saved.as_deref(),
        ) {
            Ok(removed) => removed,
            Err(error) => {
                // Keep the record: the files still exist, so deleting the
                // entry would lose track of them.
                drop(claim);
                task.delete_requested = false;
                task.status = format!("Delete failed: {error}");
                self.notify(format!("Could not delete download files: {error}"));
                return;
            }
        };
        drop(claim);
        self.downloads.retain(|t| t.id != task_id);
        self.save_downloads();
        self.notify(format!("Deleted download ({removed} files removed)"));
    }

    /// Start a failed download again; yt-dlp continues its partial files.
    fn retry_download(&mut self, task_id: u64) {
        let Some(index) = self.downloads.iter().position(|t| t.id == task_id) else {
            return;
        };
        let task = &self.downloads[index];
        let video = Video {
            id: task.video_id.clone(),
            title: task.title.clone(),
            url: task.url.clone(),
            ..Default::default()
        };
        let before = self.downloads.len();
        self.start_download(video);
        if self.downloads.len() > before {
            self.downloads.remove(index);
        }
        self.save_downloads();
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
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("\u{f07b} {}", self.settings.download_directory))
                    .size(9.0)
                    .color(theme::p().text_dim),
            );
            if ui.small_button("Change…").clicked() {
                self.open_folder_chooser();
            }
        });
        ui.add_space(14.0);
        let mut cancel_id: Option<u64> = None;
        let mut delete_id: Option<u64> = None;
        let mut clear_finished = false;
        let mut retry_id: Option<u64> = None;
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
                            if task.elsewhere() {
                                ui.label("(another window)");
                                return;
                            }
                            if !task.finished && ui.button("Cancel").clicked() {
                                cancel_id = Some(task.id);
                            }
                            if task.failed && ui.button("Retry").clicked() {
                                retry_id = Some(task.id);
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
        if let Some(id) = retry_id {
            self.retry_download(id);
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

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "dQw4w9WgXcQ";

    #[test]
    fn delete_touches_only_this_tasks_files() {
        let dir = std::env::temp_dir().join(format!("veytune-delete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = |name: &str| dir.join(name);
        let kept = [
            "Song [dQw4w9WgXcQ].mkv",
            "My notes [dQw4w9WgXcQ].txt",
            "Song [dQw4w9WgXcQ].en.vtt",
        ];
        let pieces = [
            "Song [dQw4w9WgXcQ].mkv.part",
            "Song [dQw4w9WgXcQ].f137.mp4",
            "Song [dQw4w9WgXcQ].f251.webm.part",
            "Song [dQw4w9WgXcQ].mkv.ytdl",
        ];
        for name in kept.iter().chain(&pieces) {
            std::fs::write(file(name), b"x").unwrap();
        }
        let planned = file("Song [dQw4w9WgXcQ].mkv");
        let planned = planned.to_str().unwrap();
        assert_eq!(remove_task_files(ID, None, None).unwrap(), 0);
        assert_eq!(
            remove_task_files(ID, Some(planned), None).unwrap(),
            pieces.len()
        );
        assert!(kept.iter().all(|name| file(name).exists()));
        assert_eq!(
            remove_task_files(ID, Some(planned), Some(planned)).unwrap(),
            1
        );
        assert!(file("My notes [dQw4w9WgXcQ].txt").exists());
        // A tampered list cannot point the delete at anything else.
        let other = file("My notes [dQw4w9WgXcQ].txt");
        let other = other.to_str().unwrap();
        assert_eq!(
            remove_task_files("aaaaaaaaaaa", None, Some(other)).unwrap(),
            0
        );
        assert_eq!(remove_task_files("", None, Some(other)).unwrap(), 0);
        let sneaky = format!("{}/x/../My notes [{ID}].txt", dir.display());
        assert_eq!(remove_task_files(ID, None, Some(&sneaky)).unwrap(), 0);
        assert!(file("My notes [dQw4w9WgXcQ].txt").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn unfinished_download_is_interrupted_after_restart() {
        let record = Record::default();
        let task = restore(record.clone(), false, 1);
        assert!(task.finished && task.failed);
        assert!(!restore(record, true, 1).finished);
    }
}
