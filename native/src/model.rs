use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Video {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub uploader: String,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub thumbnail: Option<String>,
    /// Channel ID (`UC…`) when yt-dlp provides one (full metadata, not flat search).
    #[serde(default)]
    pub channel_id: Option<String>,
    #[serde(default)]
    pub view_count: Option<u64>,
    /// Unix timestamp (`timestamp` field of yt-dlp dump).
    #[serde(default)]
    pub timestamp: Option<i64>,
    /// Listed on the channel's Shorts tab, which carries no upload dates.
    #[serde(default)]
    pub is_short: bool,
    /// Listed on the channel's Live (streams) tab.
    #[serde(default)]
    pub is_stream: bool,
    /// yt-dlp `live_status`: "", "is_live", "is_upcoming" or "was_live".
    #[serde(default)]
    pub live_status: String,
    /// Chapters from a full yt-dlp dump (empty for flat search results).
    #[serde(default)]
    pub chapters: Vec<Chapter>,
    /// Caption/subtitle track language codes from a full dump.
    #[serde(default)]
    pub caption_languages: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Chapter {
    pub title: String,
    pub start: f64,
    pub end: f64,
}

/// A YouTube comment as returned by yt-dlp's comment extraction.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Comment {
    pub author: String,
    pub text: String,
    #[serde(default)]
    pub likes: Option<u64>,
    /// Unix seconds, when provided.
    #[serde(default)]
    pub time: Option<i64>,
}

/// One community post from the legacy subscription cache
/// (`communityPosts` in `subscription-cache.db`).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct CommunityPost {
    pub post_id: String,
    pub channel_id: String,
    pub author: String,
    #[serde(default)]
    pub author_thumbnail: Option<String>,
    pub text: String,
    /// Unix milliseconds, when provided.
    #[serde(default)]
    pub published_ms: Option<i64>,
    #[serde(default)]
    pub vote_count: Option<u64>,
    #[serde(default)]
    pub comment_count: Option<u64>,
    /// Image URLs (image/multiImage posts), in display order.
    #[serde(default)]
    pub image_urls: Vec<String>,
    /// Poll option texts (poll posts).
    #[serde(default)]
    pub poll_options: Vec<String>,
    #[serde(default)]
    pub poll_total_votes: Option<u64>,
    /// Linked video ID (video posts).
    #[serde(default)]
    pub video_id: Option<String>,
}

/// Legacy profile (`profiles.db`): a named set of subscribed channel IDs.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub bg_color: String,
    #[serde(default)]
    pub text_color: String,
    #[serde(default)]
    pub channel_ids: Vec<String>,
}

/// Legacy playlist (`playlists.db`).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Playlist {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub protected: bool,
    #[serde(default)]
    pub videos: Vec<PlaylistVideo>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct PlaylistVideo {
    pub video_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub author_id: String,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub time_added: i64,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct SearchHistoryEntry {
    pub query: String,
    #[serde(default)]
    pub last_updated_at: i64,
}

/// One video in a channel's cached feed (`subscription-cache.db` `videos`,
/// or a yt-dlp channel fetch). `published` is epoch milliseconds (the
/// legacy cache stores it as a numeric string; yt-dlp gives seconds).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct FeedVideo {
    pub video_id: String,
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub author_id: String,
    #[serde(default)]
    pub view_count: Option<u64>,
    #[serde(default)]
    pub published: Option<i64>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub is_short: bool,
    #[serde(default)]
    pub is_stream: bool,
    #[serde(default)]
    pub live_status: String,
}

/// Canonical YouTube thumbnail URL for a validated video ID.
/// Flat yt-dlp search/feed entries carry no thumbnail field, and the
/// legacy feed cache stored none either — this pattern is the fallback.
pub fn canonical_thumbnail_url(video_id: &str) -> String {
    format!("https://i.ytimg.com/vi/{video_id}/hqdefault.jpg")
}

impl From<&Video> for FeedVideo {
    fn from(video: &Video) -> Self {
        Self {
            video_id: video.id.clone(),
            title: video.title.clone(),
            author: video.uploader.clone(),
            author_id: video.channel_id.clone().unwrap_or_default(),
            view_count: video.view_count,
            published: video.timestamp.map(|secs| secs.saturating_mul(1000)),
            duration: video.duration,
            is_short: video.is_short,
            is_stream: video.is_stream,
            live_status: video.live_status.clone(),
        }
    }
}

impl From<&FeedVideo> for Video {
    fn from(feed: &FeedVideo) -> Self {
        Video {
            id: feed.video_id.clone(),
            title: feed.title.clone(),
            url: format!("https://www.youtube.com/watch?v={}", feed.video_id),
            uploader: feed.author.clone(),
            duration: feed.duration,
            thumbnail: Some(canonical_thumbnail_url(&feed.video_id)),
            channel_id: Some(feed.author_id.clone()),
            view_count: feed.view_count,
            timestamp: feed.published.map(|ms| ms / 1000),
            is_short: feed.is_short,
            is_stream: feed.is_stream,
            live_status: feed.live_status.clone(),
            ..Video::default()
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Channel {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub thumbnail: Option<String>,
    /// The channel's own description ("About" text), when fetched.
    #[serde(default)]
    pub description: String,
}

/// One played/downloaded video, mirroring the legacy NeDB `history` record
/// fields we can populate without an integrated player (no watch progress —
/// mpv is external and does not report position back to us).
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct HistoryEntry {
    pub video_id: String,
    pub title: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub author_id: String,
    /// Unix time the video was opened/downloaded in this app.
    #[serde(default)]
    pub time_watched: i64,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub view_count: Option<u64>,
    /// Playback position in seconds, reported by the integrated mpv IPC
    /// player. `None` for imported entries and external launches.
    #[serde(default)]
    pub watch_progress: Option<f64>,
}

impl Video {
    /// Currently broadcasting (yt-dlp `live_status`).
    pub fn is_live_now(&self) -> bool {
        self.live_status == "is_live"
    }

    /// Scheduled but not started yet.
    pub fn is_upcoming(&self) -> bool {
        self.live_status == "is_upcoming"
    }

    pub fn display_url(&self) -> String {
        if !self.url.is_empty() && self.url.starts_with("https://") {
            return self.url.clone();
        }
        format!("https://www.youtube.com/watch?v={}", self.id)
    }

    pub fn duration_label(&self) -> String {
        let Some(seconds) = self
            .duration
            .filter(|value| value.is_finite() && *value >= 0.0)
        else {
            return "Duration unavailable".to_owned();
        };

        let total = seconds.round() as u64;
        let hours = total / 3600;
        let minutes = (total % 3600) / 60;
        let seconds = total % 60;
        if hours > 0 {
            format!("{hours}:{minutes:02}:{seconds:02}")
        } else {
            format!("{minutes}:{seconds:02}")
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct DownloadEvent {
    pub task_id: u64,
    pub progress: Option<f32>,
    pub message: String,
    pub finished: bool,
    pub failed: bool,
    /// Where yt-dlp intends to put the file, once known.
    pub planned: Option<String>,
    /// The finished file, once it is in place.
    pub saved: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::Video;

    #[test]
    fn formats_video_duration() {
        let mut video = Video {
            duration: Some(65.0),
            ..Video::default()
        };
        assert_eq!(video.duration_label(), "1:05");
        video.duration = Some(3661.0);
        assert_eq!(video.duration_label(), "1:01:01");
        video.duration = None;
        assert_eq!(video.duration_label(), "Duration unavailable");
    }

    #[test]
    fn non_https_result_uses_safe_canonical_watch_url() {
        let video = Video {
            id: "dQw4w9WgXcQ".to_owned(),
            url: "http://example.com/track".to_owned(),
            ..Video::default()
        };
        assert_eq!(
            video.display_url(),
            "https://www.youtube.com/watch?v=dQw4w9WgXcQ"
        );
    }
}
