use crate::model::{
    Channel, CommunityPost, FeedVideo, HistoryEntry, Playlist, Profile, SearchHistoryEntry,
};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs, io::Write, path::PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub download_directory: String,
    /// Schema version of this file. Bump when fields are removed/renamed;
    /// additive fields rely on `#[serde(default)]`.
    pub schema_version: u32,
    /// Preferred maximum video height for the yt-dlp format selector.
    /// `0` = no cap. Default 1080: an untuned `bv*+ba/b` happily selects an
    /// 8K/AV1 stream that Intel iGPUs without AV1 decode (pre-Alder Lake)
    /// fall back to software decoding for — several hundred % CPU.
    pub max_height: u32,
    /// Mark SponsorBlock segments via yt-dlp (`--sponsorblock-mark all`):
    /// downloads get chapter markers, mpv playback shows segment chapters.
    /// Off by default — it contacts sponsor.ajay.app through yt-dlp.
    pub sponsorblock: bool,
    /// Legacy profile ID selected for the subscriptions view (`allChannels`
    /// is the legacy "All Channels" profile).
    pub active_profile: String,
    /// Preferred caption language passed to mpv (`--sub-lang`); empty = mpv default.
    pub caption_lang: String,
    /// Opt-in DeArrow branding lookup (sponsor.ajay.app) for titles/thumbnails.
    pub dearrow: bool,
    /// Use an Invidious instance instead of yt-dlp for search/feed fetching.
    pub invidious_enabled: bool,
    /// Embedded youtubei.js (Deno via rustyscript) for search, URL
    /// resolution, and comments instead of yt-dlp. On by default; any
    /// failure falls back to yt-dlp. Playback/downloads always use
    /// yt-dlp. Adds ~62MB to the binary (V8).
    pub proxy_enabled: bool,
    /// HTTP proxy for all traffic, read at startup.
    pub proxy_url: String,
    pub ytjs_enabled: bool,
    /// Refresh subscriptions with the built-in extractor, not yt-dlp.
    pub builtin_refresh: bool,
    /// Invidious instance host (e.g. `inv.nadeko.net`); used only when enabled.
    pub invidious_instance: String,
    /// Player quality preference: `"auto"` (settings cap), a height cap
    /// (`"1080"`, `"720"`, …), or `"audio"` (audio-only).
    pub quality_override: String,
    /// Player performance preset: `"balanced"`, `"lowcpu"`, or `"quality"`
    /// (see `player::performance_args`).
    pub performance: String,
    /// UI scale (fonts & interface), applied via egui zoom. 1.0 =
    /// default; clamped to 0.7..=1.6 when applied.
    pub ui_scale: f32,
    /// Play the next video of the Up next list when one ends.
    pub autoplay: bool,
    /// Colour theme id (see `theme::THEMES`).
    #[serde(default = "default_theme")]
    pub theme: String,
    /// Colours of the "custom" theme.
    #[serde(default)]
    pub custom_colors: crate::theme::CustomColors,
}

fn default_max_height() -> u32 {
    1080
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            download_directory: default_download_dir(),
            schema_version: 1,
            max_height: default_max_height(),
            sponsorblock: false,
            active_profile: "allChannels".to_owned(),
            caption_lang: String::new(),
            dearrow: false,
            invidious_enabled: false,
            proxy_enabled: false,
            proxy_url: String::new(),
            ytjs_enabled: true,
            builtin_refresh: false,
            invidious_instance: String::new(),
            quality_override: "auto".to_owned(),
            performance: "balanced".to_owned(),
            ui_scale: 1.0,
            autoplay: true,
            theme: default_theme(),
            custom_colors: Default::default(),
        }
    }
}

/// Per-user private runtime directory: `$XDG_RUNTIME_DIR/veytune`,
/// created (if needed) with mode 0700 on the subdirectory only —
/// the shared runtime dir itself is never chmodded. Returns None
/// when no runtime dir exists (rare on desktop Linux); callers
/// refuse predictable shared-/tmp paths instead of falling back
/// to them (mpv IPC), or degrade to the public temp dir for
/// inherently ephemeral files (screenshots).
pub(crate) fn private_runtime_dir() -> Option<PathBuf> {
    private_subdir(dirs::runtime_dir()?)
}

/// Private directory for short-lived files: the runtime dir, or the
/// per-user cache dir where there is none. Never shared /tmp.
pub(crate) fn private_scratch_dir() -> Option<PathBuf> {
    private_runtime_dir().or_else(|| {
        let cache = dirs::cache_dir()?;
        fs::create_dir_all(&cache).ok()?;
        private_subdir(cache)
    })
}

pub(crate) fn private_subdir(base: PathBuf) -> Option<PathBuf> {
    let dir = base.join("veytune");
    #[cfg(unix)]
    {
        use std::io::ErrorKind;
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        // Create with the final mode (no umask window), then enforce
        // it in case the directory pre-existed with looser modes.
        match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
            Ok(()) => {}
            Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
            Err(_) => return None,
        }
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    {
        if std::fs::create_dir_all(&dir).is_err() {
            return None;
        }
    }
    Some(dir)
}

fn default_download_dir() -> String {
    dirs::download_dir()
        .unwrap_or_else(|| {
            dirs::home_dir()
                .unwrap_or_else(|| PathBuf::from("."))
                .join("Downloads")
        })
        .to_string_lossy()
        .into_owned()
}

fn config_subdir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")))
        .join("veytune")
}

/// Pre-rename config dirs (`rustube`, ≤0.2.x, and `freetube-native`,
/// ≤0.1.0). Read as fallbacks so existing users keep their
/// settings/library after the renames; writes always go to the new
/// location.
fn legacy_config_subdirs() -> Vec<PathBuf> {
    let base = dirs::config_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")));
    ["rustube", "freetube-native"]
        .iter()
        .map(|name| base.join(name))
        .collect()
}

fn settings_path() -> PathBuf {
    config_subdir().join("settings.json")
}

/// First existing path among the current config dir and the legacy
/// fallbacks (newest first); the current path when none exist.
fn existing_config_file(file_name: &str) -> PathBuf {
    let current = config_subdir().join(file_name);
    if current.exists() {
        return current;
    }
    for legacy in legacy_config_subdirs() {
        let candidate = legacy.join(file_name);
        if candidate.exists() {
            return candidate;
        }
    }
    current
}

fn existing_settings_path() -> PathBuf {
    existing_config_file("settings.json")
}

pub fn library_path() -> PathBuf {
    config_subdir().join("library.json")
}

fn existing_library_path() -> PathBuf {
    existing_config_file("library.json")
}

/// Native replacement for the legacy NeDB stores. Schema v1 held only
/// subscriptions + history; v2 adds profiles, playlists, search history
/// and the subscription feed cache. Missing fields in an older file load
/// as empty via `#[serde(default)]`.
/// Give first-seen feed entries that came without a date one to sort by.
///
/// Upcoming streams count as new. Shorts never carry a date and are listed
/// newest first, so only those ahead of an already cached Short count as new;
/// the rest (including a channel's first fetch) are filed with the oldest
/// dated upload, so they do not bury recent videos.
pub fn date_undated(
    cached: &[FeedVideo],
    fetched: &mut [FeedVideo],
    short_ids: &[&str],
    now_ms: i64,
) {
    let is_cached = |id: &str| cached.iter().any(|v| v.video_id == id);
    let newer_shorts = short_ids.iter().position(|id| is_cached(id)).unwrap_or(0);
    let oldest = fetched
        .iter()
        .filter_map(|v| v.published)
        .min()
        .unwrap_or(now_ms);
    for video in fetched {
        if video.published.is_some() || is_cached(&video.video_id) {
            continue;
        }
        let short = short_ids.iter().position(|id| *id == video.video_id);
        video.published = Some(match short {
            Some(position) if position >= newer_shorts => oldest,
            _ => now_ms,
        });
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LibraryState {
    pub schema_version: u32,
    pub subscriptions: Vec<Channel>,
    pub history: Vec<HistoryEntry>,
    pub profiles: Vec<Profile>,
    pub playlists: Vec<Playlist>,
    pub search_history: Vec<SearchHistoryEntry>,
    /// Channel ID -> cached feed videos (legacy `subscription-cache.db`
    /// `videos`, plus videos fetched from yt-dlp channel pages).
    pub feed_cache: std::collections::BTreeMap<String, Vec<FeedVideo>>,
    /// Community posts from the legacy subscription cache, newest first.
    #[serde(default)]
    pub community_posts: Vec<CommunityPost>,
}

/// Counts of records actually added by a merge (for user feedback).
#[derive(Debug, Default)]
pub struct MergeStats {
    pub channels: usize,
    pub history: usize,
    pub profiles: usize,
    pub playlists: usize,
    pub search_history: usize,
    pub feed_videos: usize,
    pub community_posts: usize,
}

impl LibraryState {
    /// Add freshly fetched posts and refresh known ones, newest first. A
    /// known post keeps its date: the fetched one is only as exact as
    /// "3 days ago".
    pub fn merge_posts(&mut self, posts: Vec<CommunityPost>) {
        for mut post in posts {
            match self
                .community_posts
                .iter_mut()
                .find(|p| p.post_id == post.post_id)
            {
                Some(known) => {
                    post.published_ms = known.published_ms.or(post.published_ms);
                    post.author_thumbnail = known.author_thumbnail.take();
                    *known = post;
                }
                None => self.community_posts.push(post),
            }
        }
        self.community_posts
            .sort_by_key(|p| std::cmp::Reverse(p.published_ms.unwrap_or(0)));
        self.community_posts.truncate(500);
    }

    pub fn active_profile(&self, active_id: &str) -> Option<&Profile> {
        self.profiles
            .iter()
            .find(|p| p.id == active_id)
            .or_else(|| self.profiles.iter().find(|p| p.id == "allChannels"))
            .or_else(|| self.profiles.first())
    }

    /// Remove one history entry by video ID.
    pub fn remove_history(&mut self, video_id: &str) -> bool {
        let before = self.history.len();
        self.history.retain(|h| h.video_id != video_id);
        if self.history.len() != before {
            self.schema_version = 2;
            true
        } else {
            false
        }
    }

    pub fn clear_history(&mut self) {
        self.history.clear();
        self.schema_version = 2;
    }

    /// Update the watch progress of an existing history entry.
    /// Returns true if the entry exists.
    pub fn update_watch_progress(&mut self, video_id: &str, seconds: f64) -> bool {
        if !seconds.is_finite() || seconds < 0.0 {
            return false;
        }
        match self.history.iter_mut().find(|h| h.video_id == video_id) {
            Some(entry) => {
                entry.watch_progress = Some(seconds);
                true
            }
            None => false,
        }
    }

    /// Record a search query (newest first, de-duplicated, capped).
    pub fn record_search(&mut self, query: &str, now_ms: i64) {
        let query = query.trim();
        if query.is_empty() {
            return;
        }
        self.search_history.retain(|e| e.query != query);
        self.search_history.insert(
            0,
            SearchHistoryEntry {
                query: query.to_owned(),
                last_updated_at: now_ms,
            },
        );
        self.search_history.truncate(100);
        self.schema_version = 2;
    }

    /// Subscribe to a channel; returns true if newly added.
    pub fn subscribe(&mut self, channel: Channel) -> bool {
        if self.subscriptions.iter().any(|c| c.id == channel.id) {
            return false;
        }
        self.subscriptions.push(channel);
        self.schema_version = 2;
        true
    }

    /// Record a channel in the active profile and in "All Channels",
    /// which is itself a profile with its own ID list after an import.
    pub fn add_to_profiles(&mut self, channel_id: &str, active_id: &str) {
        for profile in &mut self.profiles {
            let wanted = profile.id == active_id || profile.id == "allChannels";
            if wanted && !profile.channel_ids.iter().any(|id| id == channel_id) {
                profile.channel_ids.push(channel_id.to_owned());
            }
        }
    }

    pub fn unsubscribe(&mut self, channel_id: &str) -> bool {
        let before = self.subscriptions.len();
        self.subscriptions.retain(|c| c.id != channel_id);
        for profile in &mut self.profiles {
            profile.channel_ids.retain(|id| id != channel_id);
        }
        self.feed_cache.remove(channel_id);
        self.schema_version = 2;
        self.subscriptions.len() != before
    }

    pub fn create_playlist(&mut self, id: &str, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() || self.playlists.iter().any(|p| p.id == id) {
            return false;
        }
        self.playlists.push(Playlist {
            id: id.to_owned(),
            name: name.to_owned(),
            ..Default::default()
        });
        self.schema_version = 2;
        true
    }

    /// Ensure a protected built-in playlist (`favorites` / `watch-later`)
    /// exists. Returns true when it was created.
    pub fn ensure_builtin_playlist(&mut self, id: &str, name: &str) -> bool {
        if self.playlists.iter().any(|p| p.id == id) {
            return false;
        }
        self.playlists.push(Playlist {
            id: id.to_owned(),
            name: name.to_owned(),
            protected: true,
            ..Default::default()
        });
        self.schema_version = 2;
        true
    }

    pub fn rename_playlist(&mut self, id: &str, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        match self.playlists.iter_mut().find(|p| p.id == id) {
            Some(playlist) => {
                playlist.name = name.to_owned();
                self.schema_version = 2;
                true
            }
            None => false,
        }
    }

    /// Delete a playlist. Protected (legacy system) playlists refuse.
    pub fn delete_playlist(&mut self, id: &str) -> bool {
        let Some(pos) = self.playlists.iter().position(|p| p.id == id) else {
            return false;
        };
        if self.playlists[pos].protected {
            return false;
        }
        self.playlists.remove(pos);
        self.schema_version = 2;
        true
    }

    pub fn remove_from_playlist(&mut self, id: &str, video_id: &str) -> bool {
        let Some(playlist) = self.playlists.iter_mut().find(|p| p.id == id) else {
            return false;
        };
        let before = playlist.videos.len();
        playlist.videos.retain(|v| v.video_id != video_id);
        if playlist.videos.len() != before {
            self.schema_version = 2;
            true
        } else {
            false
        }
    }

    /// Add a video to a playlist (by ID); returns false if already present
    /// or the playlist does not exist.
    pub fn add_to_playlist(
        &mut self,
        playlist_id: &str,
        video: crate::model::PlaylistVideo,
    ) -> bool {
        let Some(playlist) = self.playlists.iter_mut().find(|p| p.id == playlist_id) else {
            return false;
        };
        if playlist.videos.iter().any(|v| v.video_id == video.video_id) {
            return false;
        }
        playlist.videos.push(video);
        self.schema_version = 2;
        true
    }

    /// Merge a channel's fetched feed videos into the cache.
    /// Returns the number of newly added videos.
    pub fn merge_feed(&mut self, channel_id: &str, videos: Vec<FeedVideo>) -> usize {
        let entry = self.feed_cache.entry(channel_id.to_owned()).or_default();
        let mut added = 0;
        for video in videos {
            if let Some(existing) = entry.iter_mut().find(|v| v.video_id == video.video_id) {
                // Take the fresher date: older versions stored the fetch
                // time here, which left the feed in the wrong order.
                existing.is_short |= video.is_short;
                existing.is_stream |= video.is_stream;
                if video.published.is_some() {
                    existing.published = video.published;
                }
                continue;
            }
            entry.push(video);
            added += 1;
        }
        // Newest first; undated entries keep their relative order at the end.
        entry.sort_by_key(|v| std::cmp::Reverse(v.published.unwrap_or(0)));
        entry.truncate(50);
        self.schema_version = 2;
        added
    }

    /// Merge a legacy import (all six stores). Channels/history/search
    /// entries de-duplicate by ID; profiles and playlists upsert by ID
    /// (the legacy files are the migration source of truth); feed videos
    /// merge into the per-channel cache.
    pub fn merge_import(&mut self, data: crate::importer::ImportData) -> MergeStats {
        let mut stats = MergeStats::default();

        for channel in data.channels {
            if self.subscribe(channel) {
                stats.channels += 1;
            }
        }
        for entry in data.history {
            if !self.history.iter().any(|h| h.video_id == entry.video_id) {
                self.history.push(entry);
                stats.history += 1;
            }
        }
        for profile in data.profiles {
            if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == profile.id) {
                *existing = profile;
            } else {
                self.profiles.push(profile);
                stats.profiles += 1;
            }
        }
        for playlist in data.playlists {
            if let Some(existing) = self.playlists.iter_mut().find(|p| p.id == playlist.id) {
                *existing = playlist;
            } else {
                self.playlists.push(playlist);
                stats.playlists += 1;
            }
        }
        for entry in data.search_history {
            match self
                .search_history
                .iter_mut()
                .find(|e| e.query == entry.query)
            {
                Some(existing) => {
                    if entry.last_updated_at > existing.last_updated_at {
                        existing.last_updated_at = entry.last_updated_at;
                    }
                }
                None => {
                    self.search_history.push(entry);
                    stats.search_history += 1;
                }
            }
        }
        for (channel_id, videos) in data.feed_cache {
            stats.feed_videos += self.merge_feed(&channel_id, videos);
        }
        for post in data.community_posts {
            if !self
                .community_posts
                .iter()
                .any(|p| p.post_id == post.post_id)
            {
                self.community_posts.push(post);
                stats.community_posts += 1;
            }
        }
        self.community_posts
            .sort_by_key(|p| std::cmp::Reverse(p.published_ms.unwrap_or(0)));

        self.history
            .sort_by_key(|h| std::cmp::Reverse(h.time_watched));
        self.search_history
            .sort_by_key(|e| std::cmp::Reverse(e.last_updated_at));
        self.schema_version = 2;
        stats
    }
}

#[cfg(test)]
mod library_tests {
    use super::*;
    use crate::model::PlaylistVideo;

    #[test]
    fn v1_library_json_loads_with_empty_v2_fields() {
        let v1 = r#"{"schema_version":1,"subscriptions":[{"id":"UC1","name":"A"}],"history":[]}"#;
        let lib: LibraryState = serde_json::from_slice(v1.as_bytes()).unwrap();
        assert_eq!(lib.subscriptions.len(), 1);
        assert!(lib.profiles.is_empty() && lib.playlists.is_empty() && lib.feed_cache.is_empty());
    }

    #[test]
    fn merge_feed_dedupes_and_sorts_newest_first() {
        let mut lib = LibraryState::default();
        let v = |id: &str, published: i64| FeedVideo {
            video_id: id.into(),
            title: id.into(),
            published: Some(published),
            ..Default::default()
        };
        assert_eq!(lib.merge_feed("UC1", vec![v("a", 100), v("b", 300)]), 2);
        assert_eq!(lib.merge_feed("UC1", vec![v("a", 100), v("c", 200)]), 1);
        let ids: Vec<_> = lib.feed_cache["UC1"]
            .iter()
            .map(|x| x.video_id.as_str())
            .collect();
        assert_eq!(ids, ["b", "c", "a"]);
        assert_eq!(lib.schema_version, 2);
        // Undated entries get their timestamp backfilled on re-fetch.
        let mut undated = v("d", 0);
        undated.published = None;
        assert_eq!(lib.merge_feed("UC1", vec![undated]), 1);
        assert_eq!(lib.merge_feed("UC1", vec![v("d", 400)]), 0);
        assert_eq!(lib.feed_cache["UC1"][0].video_id, "d");
    }

    #[test]
    fn undated_shorts_do_not_bury_recent_videos() {
        let v = |id: &str, published: Option<i64>| FeedVideo {
            video_id: id.into(),
            published,
            ..Default::default()
        };
        let dates = |list: &[FeedVideo]| list.iter().map(|v| v.published).collect::<Vec<_>>();
        // First fetch: Shorts are filed with the oldest dated upload.
        let mut first = [v("a", Some(500)), v("b", Some(200)), v("s1", None)];
        date_undated(&[], &mut first, &["s1"], 900);
        assert_eq!(dates(&first), [Some(500), Some(200), Some(200)]);
        // Later: a Short listed ahead of a cached one is new.
        let mut next = [v("a", Some(500)), v("s2", None), v("s1", None)];
        date_undated(&first, &mut next, &["s2", "s1"], 900);
        assert_eq!(dates(&next), [Some(500), Some(900), None]);
    }

    #[test]
    fn merged_posts_are_newest_first_and_keep_their_date() {
        let post = |id: &str, at: i64, text: &str| CommunityPost {
            post_id: id.into(),
            published_ms: Some(at),
            text: text.into(),
            ..Default::default()
        };
        let mut library = LibraryState::default();
        library.merge_posts(vec![post("old", 100, "a")]);
        library.merge_posts(vec![post("old", 150, "edited"), post("new", 200, "b")]);
        let got: Vec<_> = library
            .community_posts
            .iter()
            .map(|p| (p.post_id.as_str(), p.published_ms, p.text.as_str()))
            .collect();
        assert_eq!(got, [("new", Some(200), "b"), ("old", Some(100), "edited")]);
    }

    #[test]
    fn playlist_add_dedupes_by_video_id() {
        let mut lib = LibraryState::default();
        lib.playlists.push(Playlist {
            id: "favorites".into(),
            ..Default::default()
        });
        let video = PlaylistVideo {
            video_id: "dQw4w9WgXcQ".into(),
            ..Default::default()
        };
        assert!(lib.add_to_playlist("favorites", video.clone()));
        assert!(!lib.add_to_playlist("favorites", video));
        assert!(!lib.add_to_playlist("missing", PlaylistVideo::default()));
    }

    #[test]
    fn watch_progress_updates_existing_entry_only() {
        let mut lib = LibraryState::default();
        lib.history.push(HistoryEntry {
            video_id: "v1".into(),
            ..Default::default()
        });
        assert!(lib.update_watch_progress("v1", 42.5));
        assert_eq!(lib.history[0].watch_progress, Some(42.5));
        assert!(!lib.update_watch_progress("missing", 1.0));
        assert!(!lib.update_watch_progress("v1", f64::NAN));
    }

    #[test]
    fn playlist_crud_respects_protected() {
        let mut lib = LibraryState::default();
        assert!(lib.create_playlist("pl1", "Mine"));
        assert!(!lib.create_playlist("pl1", "Dup id"));
        assert!(!lib.create_playlist("pl2", "  "));
        assert!(lib.rename_playlist("pl1", "Renamed"));
        assert_eq!(lib.playlists[0].name, "Renamed");

        lib.playlists.push(Playlist {
            id: "favorites".into(),
            name: "Favorites".into(),
            protected: true,
            ..Default::default()
        });
        assert!(!lib.delete_playlist("favorites"));
        assert!(lib.delete_playlist("pl1"));
        assert_eq!(lib.playlists.len(), 1);

        lib.playlists[0].videos.push(crate::model::PlaylistVideo {
            video_id: "dQw4w9WgXcQ".into(),
            ..Default::default()
        });
        assert!(lib.remove_from_playlist("favorites", "dQw4w9WgXcQ"));
        assert!(!lib.remove_from_playlist("favorites", "dQw4w9WgXcQ"));

        assert!(lib.ensure_builtin_playlist("watch-later", "Watch Later"));
        assert!(!lib.ensure_builtin_playlist("watch-later", "Watch Later"));
        let wl = lib
            .playlists
            .iter()
            .find(|p| p.id == "watch-later")
            .unwrap();
        assert!(wl.protected);
        assert!(!lib.delete_playlist("watch-later"));
    }

    #[test]
    fn history_remove_and_clear() {
        let mut lib = LibraryState::default();
        lib.history.push(HistoryEntry {
            video_id: "v1".into(),
            ..Default::default()
        });
        lib.history.push(HistoryEntry {
            video_id: "v2".into(),
            ..Default::default()
        });
        assert!(lib.remove_history("v1"));
        assert!(!lib.remove_history("v1"));
        lib.clear_history();
        assert!(lib.history.is_empty());
    }

    #[test]
    fn search_history_is_newest_first_and_deduped() {
        let mut lib = LibraryState::default();
        lib.record_search("rust", 100);
        lib.record_search("mpv", 200);
        lib.record_search("rust", 300);
        assert_eq!(lib.search_history[0].query, "rust");
        assert_eq!(lib.search_history.len(), 2);
    }
}

pub fn load_library() -> LibraryState {
    load_json_or_default(&existing_library_path())
}

pub fn save_library(library: &LibraryState) -> Result<()> {
    save_json_atomic(&library_path(), library)
}

pub fn load_settings() -> Settings {
    let path = existing_settings_path();
    let Ok(contents) = fs::read(&path) else {
        return Settings::default();
    };
    match serde_json::from_slice(&contents) {
        Ok(settings) => settings,
        Err(error) => {
            // Never silently discard a corrupt settings file: keep it for
            // manual recovery and tell the user on stderr (egui has no log
            // pane yet).
            let backup = path.with_extension("json.corrupt.bak");
            if let Err(e) = fs::copy(&path, &backup) {
                eprintln!("veytune: corrupt settings ({error}); backup copy failed: {e}");
            } else {
                eprintln!(
                    "veytune: corrupt settings ({error}); backed up to {} and using defaults",
                    backup.display()
                );
            }
            Settings::default()
        }
    }
}

fn default_theme() -> String {
    "dark".to_owned()
}

pub fn save_settings(settings: &Settings) -> Result<()> {
    save_json_atomic(&settings_path(), settings)
}

fn load_json_or_default<T>(path: &std::path::Path) -> T
where
    T: serde::de::DeserializeOwned + Default,
{
    let Ok(contents) = fs::read(path) else {
        return T::default();
    };
    serde_json::from_slice(&contents).unwrap_or_else(|error| {
        // Keep a copy: the next save would otherwise replace the only
        // copy of the user's data with the empty state.
        let mut kept = path.with_extension("json.corrupt");
        let mut n = 1;
        while kept.exists() {
            n += 1;
            kept = path.with_extension(format!("json.corrupt-{n}"));
        }
        match fs::copy(path, &kept) {
            Ok(_) => eprintln!(
                "veytune: corrupt {} ({error}); using empty state, original saved as {}",
                path.display(),
                kept.display()
            ),
            Err(copy) => eprintln!(
                "veytune: corrupt {} ({error}); using empty state (backup failed: {copy})",
                path.display()
            ),
        }
        T::default()
    })
}

/// Atomic JSON write: serialize to a temp file in the same directory, fsync,
/// then rename over the destination (atomic on POSIX; backup-and-restore
/// fallback on Windows where rename cannot replace).
fn save_json_atomic<T: Serialize>(path: &std::path::Path, value: &T) -> Result<()> {
    let parent = path.parent().context("path has no parent directory")?;
    fs::create_dir_all(parent).context("could not create the config directory")?;

    let serialized = serde_json::to_vec_pretty(value).context("could not serialize")?;
    let temporary = path.with_extension("json.tmp");
    {
        let mut file = fs::File::create(&temporary).context("could not write temporary file")?;
        file.write_all(&serialized)
            .context("could not write temporary file")?;
        // Flush to stable storage before rename so a crash/power loss cannot
        // leave a zero-length file at the destination.
        file.sync_all().context("could not sync temporary file")?;
    }

    match fs::rename(&temporary, path) {
        Ok(()) => Ok(()),
        Err(first_error) if path.exists() => {
            let backup = path.with_extension("json.bak");
            if backup.exists() {
                fs::remove_file(&backup).context("could not remove an old backup")?;
            }
            fs::rename(path, &backup).context("could not back up existing file")?;
            match fs::rename(&temporary, path) {
                Ok(()) => {
                    let _ = fs::remove_file(backup);
                    Ok(())
                }
                Err(replace_error) => {
                    let _ = fs::rename(&backup, path);
                    Err(replace_error).context(format!(
                        "could not replace file after initial error: {first_error}"
                    ))
                }
            }
        }
        Err(error) => Err(error).context("could not atomically replace file"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_settings_json_without_new_fields_uses_defaults() {
        let old = r#"{"download_directory":"/tmp/dl"}"#;
        let settings: Settings = serde_json::from_slice(old.as_bytes()).unwrap();
        assert_eq!(settings.download_directory, "/tmp/dl");
        assert_eq!(settings.max_height, default_max_height());
        assert_eq!(settings.theme, "dark");
        assert!(!settings.sponsorblock);
        assert_eq!(settings.active_profile, "allChannels");
        assert_eq!(settings.caption_lang, "");
        assert_eq!(settings.ui_scale, 1.0);
        // schema_version comes from `#[serde(default)]` on the struct, i.e. 0
        // for a pre-versioning file — acceptable sentinel for "legacy".
    }

    #[test]
    fn merge_import_dedupes_and_upserts() {
        let mut library = LibraryState::default();
        let mut data = crate::importer::ImportData::default();
        data.channels.push(Channel {
            id: "UC1".into(),
            name: "A".into(),
            thumbnail: None,
        });
        data.profiles.push(Profile {
            id: "allChannels".into(),
            channel_ids: vec!["UC1".into()],
            ..Default::default()
        });
        data.playlists.push(Playlist {
            id: "favorites".into(),
            ..Default::default()
        });

        let stats = library.merge_import(data.clone());
        assert_eq!((stats.channels, stats.profiles, stats.playlists), (1, 1, 1));
        // Second import of the same data adds nothing new (upserts win).
        let stats = library.merge_import(data);
        assert_eq!((stats.channels, stats.profiles, stats.playlists), (0, 0, 0));
        assert_eq!(library.schema_version, 2);
    }

    #[test]
    fn corrupt_state_is_preserved_before_defaults_are_used() {
        let dir = std::env::temp_dir().join(format!("veytune-corrupt-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("library.json");
        fs::write(&path, b"{not json").unwrap();
        let loaded: LibraryState = load_json_or_default(&path);
        assert!(loaded.subscriptions.is_empty());
        save_json_atomic(&path, &loaded).unwrap();
        let kept = fs::read(dir.join("library.json.corrupt")).unwrap();
        assert_eq!(kept, b"{not json");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn new_subscriptions_join_all_channels_and_the_active_profile() {
        let mut lib = LibraryState::default();
        for id in ["allChannels", "music", "other"] {
            lib.profiles.push(crate::model::Profile {
                id: id.into(),
                ..Default::default()
            });
        }
        lib.add_to_profiles("UC1", "music");
        lib.add_to_profiles("UC1", "music");
        let ids: Vec<_> = lib.profiles.iter().map(|p| p.channel_ids.len()).collect();
        assert_eq!(ids, [1, 1, 0]);
    }
}
