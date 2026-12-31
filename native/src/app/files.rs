//! The pop-up picker for export, import, backup, the download folder and
//! the legacy FreeTube data folder.

use super::*;

pub(super) enum FileChooserMode {
    Export(importer::SubscriptionExport),
    Import,
    Backup,
    Restore,
    /// Choose where downloads go.
    Folder,
    /// Choose the folder legacy FreeTube data is read from.
    LegacyData,
}

impl FileChooserMode {
    /// Whether an existing file is picked, not a name to save under.
    fn reads(&self) -> bool {
        matches!(self, Self::Import | Self::Restore)
    }

    /// Whether the open folder itself is what gets picked.
    fn picks_folder(&self) -> bool {
        matches!(self, Self::Folder | Self::LegacyData)
    }
}

struct Entry {
    name: String,
    path: PathBuf,
    is_dir: bool,
    size: u64,
    modified: Option<i64>,
}

pub(super) struct FileChooser {
    mode: FileChooserMode,
    dir: PathBuf,
    entries: Vec<Entry>,
    name_edit: String,
    selected: Option<PathBuf>,
    filter: String,
    show_hidden: bool,
    /// Why the last "New folder" did not work.
    error: Option<String>,
}

impl FileChooser {
    fn new(mode: FileChooserMode, dir: PathBuf, name_edit: String) -> Self {
        let mut chooser = Self {
            mode,
            dir: PathBuf::new(),
            entries: Vec::new(),
            name_edit,
            selected: None,
            filter: String::new(),
            show_hidden: false,
            error: None,
        };
        chooser.go(dir);
        chooser
    }

    /// Open a folder. It is read once here, not on every frame.
    fn go(&mut self, dir: PathBuf) {
        let importing = self.mode.reads();
        let folders_only = self.mode.picks_folder();
        self.entries = std::fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                // Follows links, so a linked folder can still be opened.
                let meta = std::fs::metadata(&path).ok()?;
                if !meta.is_dir() && (folders_only || importing && !importable(&path)) {
                    return None;
                }
                Some(Entry {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    is_dir: meta.is_dir(),
                    size: meta.len(),
                    modified: meta
                        .modified()
                        .ok()
                        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|since| since.as_secs() as i64),
                    path,
                })
            })
            .collect();
        self.entries.sort_by_cached_key(|entry| {
            (!entry.is_dir, entry.name.to_lowercase(), entry.name.clone())
        });
        self.dir = dir;
        self.selected = None;
        self.filter.clear();
        self.error = None;
    }

    /// The file the confirm button would act on.
    fn target(&self) -> Option<PathBuf> {
        match self.mode {
            FileChooserMode::Export(_) | FileChooserMode::Backup => {
                let name = self.name_edit.trim();
                (!name.is_empty()).then(|| self.dir.join(name))
            }
            FileChooserMode::Import | FileChooserMode::Restore => self.selected.clone(),
            // The folder being looked at.
            FileChooserMode::Folder => Some(self.dir.clone()),
            // Only a folder that holds FreeTube's files.
            FileChooserMode::LegacyData => has_legacy_data(&self.dir).then(|| self.dir.clone()),
        }
    }
}

fn has_legacy_data(dir: &std::path::Path) -> bool {
    [
        "profiles.db",
        "history.db",
        "playlists.db",
        "settings.db",
        "search-history.db",
    ]
    .iter()
    .any(|name| dir.join(name).is_file())
}

/// Make one new folder directly inside `parent`.
fn create_folder(parent: &std::path::Path, name: &str) -> Result<PathBuf, String> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\0']) {
        return Err("A folder name cannot contain “/”".to_owned());
    }
    let path = parent.join(name);
    std::fs::create_dir(&path).map_err(|error| format!("Could not create it: {error}"))?;
    Ok(path)
}

fn importable(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ["opml", "xml", "json", "csv", "db"].contains(&ext.to_ascii_lowercase().as_str())
        })
}

fn size_label(bytes: u64) -> String {
    match bytes {
        0..=1023 => format!("{bytes} B"),
        1024..=1_048_575 => format!("{:.0} KB", bytes as f64 / 1024.0),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// One full-width row of the file list.
fn file_row(ui: &mut egui::Ui, entry: &Entry, selected: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), egui::Sense::click());
    let colors = theme::p();
    let fill = if selected {
        Some(colors.accent)
    } else {
        response.hovered().then_some(colors.chip_hover)
    };
    let painter = ui.painter().with_clip_rect(rect);
    if let Some(fill) = fill {
        painter.rect_filled(rect, egui::CornerRadius::same(5), fill);
    }
    let detail = if entry.is_dir {
        String::new()
    } else {
        let age = entry.modified.map(age_label).unwrap_or_default();
        format!("{}   {age}", size_label(entry.size))
    };
    let text = |x: f32, align, value: &str, size, color| {
        painter.text(
            egui::pos2(x, rect.center().y),
            align,
            value,
            egui::FontId::proportional(size),
            color,
        )
    };
    let dim = if selected {
        colors.text
    } else {
        colors.text_muted
    };
    let detail_rect = text(
        rect.right() - 8.0,
        egui::Align2::RIGHT_CENTER,
        &detail,
        9.5,
        dim,
    );
    let icon = if entry.is_dir { "\u{f07b}" } else { "\u{f15b}" };
    text(
        rect.left() + 8.0,
        egui::Align2::LEFT_CENTER,
        icon,
        13.0,
        colors.text,
    );
    // Long names are cut where the size column begins.
    painter
        .with_clip_rect(egui::Rect::from_min_max(
            rect.min,
            egui::pos2(detail_rect.left() - 10.0, rect.bottom()),
        ))
        .text(
            egui::pos2(rect.left() + 30.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            &entry.name,
            egui::FontId::proportional(11.0),
            colors.text,
        );
    response.on_hover_text(&entry.name)
}

/// Shortcuts shown beside the list.
fn places(export_dir: PathBuf) -> Vec<(&'static str, PathBuf)> {
    [
        ("\u{f015} Home", dirs::home_dir()),
        ("\u{f019} Downloads", dirs::download_dir()),
        ("\u{f15b} Documents", dirs::document_dir()),
        ("\u{f07b} App folder", Some(export_dir)),
    ]
    .into_iter()
    .filter_map(|(label, path)| path.filter(|p| p.is_dir()).map(|p| (label, p)))
    .collect()
}

impl VeytuneApp {
    pub(super) fn open_export_chooser(&mut self, kind: importer::SubscriptionExport) {
        let date = today_civil_string();
        let name = match kind {
            importer::SubscriptionExport::Opml => format!("veytune-subscriptions-{date}.opml"),
            importer::SubscriptionExport::YoutubeJson => {
                format!("veytune-subscriptions-{date}.json")
            }
            importer::SubscriptionExport::Csv => format!("veytune-subscriptions-{date}.csv"),
            importer::SubscriptionExport::NewPipeJson => {
                format!("newpipe-subscriptions-{date}.json")
            }
            importer::SubscriptionExport::VeytuneDb => format!("veytune-subscriptions-{date}.db"),
        };
        self.file_chooser = Some(FileChooser::new(
            FileChooserMode::Export(kind),
            self.export_dir(),
            name,
        ));
    }

    pub(super) fn open_import_chooser(&mut self) {
        self.file_chooser = Some(FileChooser::new(
            FileChooserMode::Import,
            self.export_dir(),
            String::new(),
        ));
    }

    pub(super) fn open_backup_chooser(&mut self) {
        self.file_chooser = Some(FileChooser::new(
            FileChooserMode::Backup,
            self.export_dir(),
            format!("veytune-backup-{}.json", today_civil_string()),
        ));
    }

    pub(super) fn open_restore_chooser(&mut self) {
        self.file_chooser = Some(FileChooser::new(
            FileChooserMode::Restore,
            self.export_dir(),
            String::new(),
        ));
    }

    pub(super) fn open_folder_chooser(&mut self) {
        let current = PathBuf::from(self.settings.download_directory.trim());
        // Start at the nearest folder that exists.
        let start = current
            .ancestors()
            .find(|dir| dir.is_absolute() && dir.is_dir())
            .map(std::path::Path::to_path_buf)
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("/"));
        self.file_chooser = Some(FileChooser::new(
            FileChooserMode::Folder,
            start,
            String::new(),
        ));
    }

    pub(super) fn open_legacy_chooser(&mut self) {
        // The usual place if it is there, else home.
        let usual = importer::legacy_user_data_dir();
        let start = Some(usual)
            .filter(|dir| dir.is_dir())
            .or_else(dirs::home_dir)
            .unwrap_or_else(|| PathBuf::from("/"));
        let mut chooser = FileChooser::new(FileChooserMode::LegacyData, start, String::new());
        // FreeTube keeps its data under hidden folders such as ~/.config.
        chooser.show_hidden = true;
        self.file_chooser = Some(chooser);
    }

    fn set_download_directory(&mut self, directory: PathBuf) {
        self.settings.download_directory = directory.to_string_lossy().into_owned();
        self.download_directory_edit
            .clone_from(&self.settings.download_directory);
        match storage::save_settings(&self.settings) {
            Ok(()) => {
                self.notify(format!("Downloads go to {}", directory.display()));
                self.error_message = None;
            }
            Err(error) => self.error_message = Some(error.to_string()),
        }
        self.refresh_library_files();
    }

    pub(super) fn draw_file_chooser(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.file_chooser.take() else {
            return;
        };
        let colors = theme::p();
        let screen = ctx.content_rect();
        let width = (screen.width() - 64.0).clamp(320.0, 620.0);
        // The folder picker has a "New folder" row under the list.
        let other_rows = match state.mode {
            FileChooserMode::Folder => 350.0,
            _ => 270.0,
        };
        let list_height = (screen.height() - other_rows).clamp(90.0, 300.0);
        let (title, hint) = match state.mode {
            FileChooserMode::Export(_) => {
                ("Export subscriptions", "Choose a folder and a file name.")
            }
            FileChooserMode::Import => (
                "Import subscriptions",
                "OPML, XML, JSON, CSV and Veytune DB files are listed.",
            ),
            FileChooserMode::Backup => ("Back up everything", "Choose a folder and a file name."),
            FileChooserMode::Folder => (
                "Download folder",
                "Open the folder that downloads should be saved in.",
            ),
            FileChooserMode::LegacyData => (
                "Import FreeTube data",
                "Open the folder that holds profiles.db and history.db.",
            ),
            FileChooserMode::Restore => (
                "Restore a backup",
                "Adds what is missing; nothing you have is removed.",
            ),
        };
        let export_dir = self.export_dir();
        let mut create = false;
        let mut confirmed = None;
        let mut cancel = false;
        let mut go = None;

        let modal = egui::Modal::new(egui::Id::unique("file-chooser"))
            .frame(
                egui::Frame::default()
                    .fill(colors.window)
                    .stroke(Stroke::new(1.0_f32, colors.border))
                    .corner_radius(egui::CornerRadius::same(12))
                    .inner_margin(egui::Margin::same(18)),
            )
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.horizontal(|ui| {
                    ui.label(RichText::new(title).size(15.0).strong());
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        cancel |= ui.button("✖").on_hover_text("Close (Esc)").clicked();
                    });
                });
                ui.label(RichText::new(hint).size(9.5).color(colors.text_muted));
                ui.separator();

                // Path: every part is a button back to that folder.
                ui.horizontal_wrapped(|ui| {
                    let mut parts: Vec<&std::path::Path> = state.dir.ancestors().collect();
                    parts.reverse();
                    for part in parts {
                        let label = part
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "/".to_owned());
                        if ui.small_button(label).clicked() {
                            go = Some(part.to_path_buf());
                        }
                    }
                });
                ui.add_space(6.0);

                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(112.0);
                        for (label, path) in places(export_dir) {
                            if ui.selectable_label(state.dir == path, label).clicked() {
                                go = Some(path);
                            }
                        }
                        ui.add_space(8.0);
                        if ui
                            .checkbox(&mut state.show_hidden, "Hidden files")
                            .changed()
                        {
                            state.selected = None;
                        }
                    });
                    ui.vertical(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut state.filter)
                                .hint_text("Search this folder")
                                .desired_width(f32::INFINITY),
                        );
                        ui.add_space(4.0);
                        egui::Frame::default()
                            .fill(colors.card)
                            .stroke(Stroke::new(1.0_f32, colors.border))
                            .corner_radius(egui::CornerRadius::same(8))
                            .inner_margin(egui::Margin::same(6))
                            .show(ui, |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt(("file-list", state.dir.clone()))
                                    .auto_shrink([false, false])
                                    .max_height(list_height)
                                    .show(ui, |ui| {
                                        let needle = state.filter.to_lowercase();
                                        let mut shown = 0;
                                        for entry in &state.entries {
                                            if (!state.show_hidden && entry.name.starts_with('.'))
                                                || !entry.name.to_lowercase().contains(&needle)
                                            {
                                                continue;
                                            }
                                            shown += 1;
                                            let selected =
                                                state.selected.as_ref() == Some(&entry.path);
                                            let row = file_row(ui, entry, selected);
                                            if entry.is_dir {
                                                if row.clicked() {
                                                    go = Some(entry.path.clone());
                                                }
                                                continue;
                                            }
                                            if row.clicked() {
                                                state.selected = Some(entry.path.clone());
                                                state.name_edit.clone_from(&entry.name);
                                            }
                                            if row.double_clicked() && state.mode.reads() {
                                                confirmed = Some(entry.path.clone());
                                            }
                                        }
                                        if shown == 0 {
                                            ui.label(
                                                RichText::new(if state.mode.picks_folder() {
                                                    "No folders inside this one."
                                                } else {
                                                    "Nothing to show here."
                                                })
                                                .color(colors.text_muted),
                                            );
                                        }
                                    });
                            });
                    });
                });
                ui.add_space(8.0);

                let target = state.target();
                let folder = state.mode.picks_folder();
                let replaces =
                    !state.mode.reads() && !folder && target.as_ref().is_some_and(|p| p.is_file());
                match state.mode {
                    FileChooserMode::Export(_) | FileChooserMode::Backup => {
                        ui.horizontal(|ui| {
                            ui.label("Save as");
                            ui.add(
                                egui::TextEdit::singleline(&mut state.name_edit)
                                    .desired_width(f32::INFINITY),
                            );
                        });
                        if replaces {
                            ui.colored_label(colors.error, "A file with this name exists.");
                        }
                    }
                    FileChooserMode::Folder => {
                        ui.horizontal(|ui| {
                            ui.label("New folder");
                            let field = ui.add(
                                egui::TextEdit::singleline(&mut state.name_edit)
                                    .hint_text("Name")
                                    .desired_width(220.0),
                            );
                            let named = !state.name_edit.trim().is_empty();
                            let enter =
                                field.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            create |= ui.add_enabled(named, egui::Button::new("Create")).clicked()
                                || named && enter;
                        });
                        if let Some(error) = &state.error {
                            ui.colored_label(colors.error, error);
                        }
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!("📂 {}", state.dir.display()))
                                .color(colors.text_dim),
                        );
                    }
                    FileChooserMode::LegacyData => {
                        let note = if target.is_some() {
                            format!("📂 {}", state.dir.display())
                        } else {
                            "No FreeTube data in this folder.".to_owned()
                        };
                        ui.label(RichText::new(note).color(colors.text_dim));
                    }
                    FileChooserMode::Import | FileChooserMode::Restore => {
                        let name = state
                            .selected
                            .as_ref()
                            .and_then(|p| p.file_name())
                            .map(|n| n.to_string_lossy().into_owned());
                        ui.label(
                            RichText::new(name.unwrap_or_else(|| "No file selected".to_owned()))
                                .color(colors.text_dim),
                        );
                    }
                }
                ui.add_space(6.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let label = match state.mode {
                        _ if replaces => "Replace",
                        FileChooserMode::Export(_) => "Export",
                        FileChooserMode::Import => "Import",
                        FileChooserMode::Backup => "Back up",
                        FileChooserMode::Restore => "Restore",
                        FileChooserMode::Folder => "Use this folder",
                        FileChooserMode::LegacyData => "Import",
                    };
                    let primary = egui::Button::new(RichText::new(label).strong())
                        .fill(colors.accent)
                        .min_size(Vec2::new(96.0, 28.0));
                    if ui.add_enabled(target.is_some(), primary).clicked() {
                        confirmed = target;
                    }
                    let other = egui::Button::new("Cancel").min_size(Vec2::new(80.0, 28.0));
                    cancel |= ui.add(other).clicked();
                });
            });

        if cancel || modal.should_close() {
            return;
        }
        if let Some(path) = confirmed {
            match state.mode {
                FileChooserMode::Export(kind) => self.export_subscriptions_to(kind, path),
                FileChooserMode::Import => {
                    self.subscriptions_import_path_edit = path.display().to_string();
                    self.import_subscriptions_file();
                }
                FileChooserMode::Backup => self.export_backup_to(path),
                FileChooserMode::Restore => self.restore_backup_from(path, ctx),
                FileChooserMode::Folder => self.set_download_directory(path),
                FileChooserMode::LegacyData => self.start_import(path),
            }
            return;
        }
        if create {
            match create_folder(&state.dir, state.name_edit.trim()) {
                Ok(path) => {
                    state.name_edit.clear();
                    go = Some(path);
                }
                Err(error) => state.error = Some(error),
            }
        }
        if let Some(dir) = go {
            state.go(dir);
        }
        self.file_chooser = Some(state);
    }
}

#[cfg(test)]
mod tests {
    use super::create_folder;

    #[test]
    fn a_new_folder_stays_inside_the_open_one() {
        let dir = std::env::temp_dir().join(format!("veytune-folder-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(
            create_folder(&dir, "video 🎬").unwrap(),
            dir.join("video 🎬")
        );
        for name in ["", "..", "a/b", "/etc"] {
            assert!(create_folder(&dir, name).is_err(), "{name}");
        }
        assert!(create_folder(&dir, "video 🎬").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
