//! One file holding the whole library and the portable settings.

use crate::importer::ImportData;
use crate::persist::{decode, Decoded};
use crate::storage::{LibraryState, Settings};
use crate::ytdlp::{is_valid_channel_id, is_valid_video_id};
use serde_json::{json, Value};

/// Version of the backup file itself.
const FORMAT: u64 = 1;
/// Larger files are refused unread.
pub const MAX_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug)]
pub struct Backup {
    pub library: LibraryState,
    pub settings: Option<Settings>,
    /// Records that were unreadable or invalid.
    pub skipped: usize,
}

pub fn export(library: &LibraryState, settings: &Settings) -> Result<String, String> {
    let mut settings = settings.clone();
    // It may hold a password, and a backup gets copied around.
    settings.proxy_enabled = false;
    settings.proxy_url.clear();
    let mut library = library.clone();
    library.schema_version = 2;
    serde_json::to_string_pretty(&json!({
        "veytune_backup": FORMAT,
        "library": library,
        "settings": settings,
    }))
    .map_err(|error| format!("could not write the backup: {error}"))
}

/// Read a backup, or a `library.json` such as the automatic backups.
pub fn parse(text: &str) -> Result<Backup, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("not a backup file ({error})"))?;
    let (library, settings) = match value.get("veytune_backup") {
        Some(format) if format.as_u64() == Some(FORMAT) => (
            value.get("library").ok_or("the backup has no library")?,
            value.get("settings"),
        ),
        Some(_) => return Err("made by a newer VeyTune".to_owned()),
        None if value.get("subscriptions").is_some() && value.get("history").is_some() => {
            (&value, None)
        }
        None => return Err("not a VeyTune backup".to_owned()),
    };
    let (mut library, unreadable) = match decode::<LibraryState>(library.to_string().as_bytes()) {
        Decoded::Ok(library) => (library, 0),
        Decoded::Salvaged(library, dropped) => (library, dropped),
        Decoded::Newer(..) => return Err("made by a newer VeyTune".to_owned()),
        Decoded::Broken(error) => return Err(error),
    };
    let skipped = unreadable + remove_invalid(&mut library);
    let settings =
        settings.and_then(
            |settings| match decode::<Settings>(settings.to_string().as_bytes()) {
                Decoded::Ok(settings) | Decoded::Salvaged(settings, _) => Some(settings),
                _ => None,
            },
        );
    Ok(Backup {
        library,
        settings,
        skipped,
    })
}

fn keep<T>(list: &mut Vec<T>, valid: impl Fn(&T) -> bool) -> usize {
    let before = list.len();
    list.retain(valid);
    before - list.len()
}

/// Identifiers end up in URLs and file names, so a file from outside may
/// not bring arbitrary ones.
fn remove_invalid(library: &mut LibraryState) -> usize {
    let mut removed = keep(&mut library.subscriptions, |c| is_valid_channel_id(&c.id));
    removed += keep(&mut library.history, |h| is_valid_video_id(&h.video_id));
    removed += keep(&mut library.profiles, |p| !p.id.is_empty());
    removed += keep(&mut library.playlists, |p| !p.id.is_empty());
    for profile in &mut library.profiles {
        removed += keep(&mut profile.channel_ids, |id| is_valid_channel_id(id));
    }
    for playlist in &mut library.playlists {
        removed += keep(&mut playlist.videos, |v| is_valid_video_id(&v.video_id));
    }
    removed += keep(&mut library.search_history, |e| !e.query.trim().is_empty());
    library.feed_cache.retain(|id, _| is_valid_channel_id(id));
    for videos in library.feed_cache.values_mut() {
        removed += keep(videos, |v| is_valid_video_id(&v.video_id));
    }
    removed += keep(&mut library.community_posts, |p| !p.post_id.is_empty());
    for entry in &mut library.history {
        entry.watch_progress = entry.watch_progress.filter(|s| s.is_finite() && *s >= 0.0);
    }
    removed
}

/// Add back whatever the library lacks. Nothing already there is changed or
/// removed, so restoring the wrong file does no harm.
pub fn restore_library(library: &mut LibraryState, backup: LibraryState) {
    library.merge_import(ImportData {
        channels: backup.subscriptions,
        history: backup.history,
        profiles: backup.profiles,
        playlists: backup.playlists,
        search_history: backup.search_history,
        feed_cache: backup.feed_cache,
        community_posts: backup.community_posts,
        ..Default::default()
    });
}

/// Preferences that make sense on any machine. Where to download and where
/// to send traffic are not taken from a file.
pub fn restore_settings(settings: &mut Settings, backup: Settings) {
    settings.max_height = backup.max_height;
    settings.sponsorblock = backup.sponsorblock;
    settings.active_profile = backup.active_profile;
    settings.caption_lang = backup.caption_lang;
    settings.dearrow = backup.dearrow;
    settings.quality_override = backup.quality_override;
    settings.ui_scale = backup.ui_scale;
    settings.autoplay = backup.autoplay;
    settings.theme = backup.theme;
    settings.custom_colors = backup.custom_colors;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Channel, HistoryEntry};

    fn channel(id: &str) -> Channel {
        Channel {
            id: id.to_owned(),
            name: id.to_owned(),
            thumbnail: None,
            description: String::new(),
        }
    }

    fn watched(video_id: &str) -> HistoryEntry {
        HistoryEntry {
            video_id: video_id.to_owned(),
            title: "t".to_owned(),
            ..Default::default()
        }
    }

    #[test]
    fn a_backup_round_trips_without_the_proxy_password() {
        let mut library = LibraryState::default();
        library.subscribe(channel("UCone"));
        library.history.push(watched("dQw4w9WgXcQ"));
        library.create_playlist("pl-1", "Mine");
        let settings = Settings {
            theme: "monokai".to_owned(),
            proxy_url: "http://me:secret@host:1".to_owned(),
            proxy_enabled: true,
            ..Default::default()
        };

        let text = export(&library, &settings).unwrap();
        assert!(!text.contains("secret"));
        let backup = parse(&text).unwrap();
        assert_eq!(backup.skipped, 0);

        let mut restored = LibraryState::default();
        restore_library(&mut restored, backup.library);
        assert_eq!(restored.subscriptions.len(), 1);
        assert_eq!(restored.history.len(), 1);
        assert_eq!(restored.playlists.len(), 1);
        let mut current = Settings {
            proxy_url: "http://kept".to_owned(),
            ..Default::default()
        };
        restore_settings(&mut current, backup.settings.unwrap());
        assert_eq!(current.theme, "monokai");
        assert_eq!(current.proxy_url, "http://kept");
    }

    #[test]
    fn restoring_adds_without_removing_or_overwriting() {
        let mut library = LibraryState::default();
        library.subscribe(channel("UCnew"));
        let mut seen = watched("dQw4w9WgXcQ");
        seen.watch_progress = Some(90.0);
        library.history.push(seen);

        let mut old = LibraryState::default();
        old.subscribe(channel("UCold"));
        old.history.push(watched("dQw4w9WgXcQ"));
        restore_library(&mut library, old);

        assert_eq!(library.subscriptions.len(), 2);
        assert_eq!(library.history[0].watch_progress, Some(90.0));
    }

    #[test]
    fn bad_records_are_skipped_and_counted() {
        let text = r#"{"veytune_backup":1,"library":{"subscriptions":[
            {"id":"UCok","name":"a"},{"id":"../x","name":"b"},{"name":"no id"}],
            "history":[]}}"#;
        let backup = parse(text).unwrap();
        assert_eq!(backup.library.subscriptions.len(), 1);
        assert_eq!(backup.skipped, 2);
    }

    #[test]
    fn foreign_and_newer_files_are_refused() {
        for text in [
            "[]",
            "{}",
            "not json",
            r#"{"veytune_backup":2,"library":{}}"#,
            r#"{"schema_version":9,"subscriptions":[],"history":[]}"#,
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }
}
