//! Read-only importer for the legacy Electron app's NeDB datafiles.
//!
//! The legacy app stores data under Electron's `userData` directory
//! (`~/.config/FreeTube/` on Linux) as NeDB files: `profiles.db`,
//! `history.db`, `settings.db`, … (see `src/datastores/index.js`).
//!
//! NeDB's on-disk format is append-only JSON Lines: every insert/update
//! appends one JSON document per line and the *last* line for a given `_id`
//! wins; deletes append `{"_id": …, "$$deleted": true}`. That makes a
//! dependency-free replay importer possible: parse lines, keep last doc per
//! `_id`, honour `$$deleted`, merge `$set` updates onto the previous doc.
//!
//! Operator update lines (`$set`/`$unset`/`$inc`/`$push`/`$pull`/
//! `$addToSet`, including dotted paths and `$each`/`$in`) are replayed
//! onto the previous document — the legacy app records subscription
//! changes exactly that way (`$push`/`$pull` on profile `subscriptions`).
//! Unsupported forms (`$position`/`$sort`/`$slice`, updates to missing
//! documents) are counted in the report and skipped rather than guessed
//! at. Record counts in the report let the user verify the import
//! instead of trusting it blindly.
//!
//! This module only ever *reads* the legacy files. It never opens them for
//! writing, never compacts/migrates them in place.

use crate::model::{
    Channel, CommunityPost, FeedVideo, HistoryEntry, Playlist, PlaylistVideo, Profile,
    SearchHistoryEntry,
};
use anyhow::Result;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};

#[derive(Debug, Default, Clone)]
pub struct ImportReport {
    pub subscription_count: usize,
    pub history_count: usize,
    pub profile_count: usize,
    pub playlist_count: usize,
    pub playlist_video_count: usize,
    pub search_history_count: usize,
    pub feed_video_count: usize,
    pub community_post_count: usize,
    /// Legacy files that did not exist (import continues without them).
    pub missing_files: Vec<String>,
    /// Lines that were not valid JSON (e.g. truncated last line from a crash).
    pub malformed_lines: usize,
    /// Operator update lines we could not replay (unsupported forms or
    /// updates to missing documents; see module docs).
    pub skipped_operator_lines: usize,
}

#[derive(Debug, Default, Clone)]
pub struct ImportData {
    pub channels: Vec<Channel>,
    pub history: Vec<HistoryEntry>,
    pub profiles: Vec<Profile>,
    pub playlists: Vec<Playlist>,
    pub search_history: Vec<SearchHistoryEntry>,
    pub feed_cache: std::collections::BTreeMap<String, Vec<FeedVideo>>,
    pub community_posts: Vec<CommunityPost>,
    /// Portable subset of legacy `settings.db` (everything else — window
    /// bounds, Electron-era keys — is deliberately not ported).
    pub settings_hint: SettingsHint,
    pub report: ImportReport,
}

#[derive(Debug, Default, Clone)]
pub struct SettingsHint {
    /// From legacy `defaultQuality` (e.g. `"1080"`), when numeric.
    pub max_height: Option<u32>,
    /// From legacy `defaultProfile`.
    pub active_profile: Option<String>,
}

/// NeDB dates surface in JSONL as numbers, numeric strings (legacy
/// `published` fields), or `{"$$date": <ms>}` objects. Accept all three.
fn as_i64_ms(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        Value::Object(obj) => obj.get("$$date").and_then(as_i64_ms),
        _ => None,
    }
}

fn str_field<'a>(doc: &'a Value, key: &str) -> &'a str {
    doc.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Directory the Electron app used for its NeDB stores.
///
/// `VEYTUNE_LEGACY_USER_DATA` overrides it (portable builds / tests);
/// the pre-rename `RUSTUBE_`/`FREETUBE_` spellings are still honoured.
/// Otherwise: `<config_dir>/FreeTube`, which matches Electron's `userData`
/// on Linux (`~/.config/FreeTube`), macOS
/// (`~/Library/Application Support/FreeTube`) and Windows (`%APPDATA%\FreeTube`).
pub fn legacy_user_data_dir() -> PathBuf {
    if let Some(override_path) = std::env::var_os("VEYTUNE_LEGACY_USER_DATA")
        .or_else(|| std::env::var_os("RUSTUBE_LEGACY_USER_DATA"))
        .or_else(|| std::env::var_os("FREETUBE_LEGACY_USER_DATA"))
    {
        return PathBuf::from(override_path);
    }
    dirs::config_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")))
        .join("FreeTube")
}

/// Resolve a dotted path (`"a.b"`) to a mutable node, if it exists.
fn get_path_mut<'a>(root: &'a mut Value, parts: &[&str]) -> Option<&'a mut Value> {
    let mut cur = root;
    for part in parts {
        cur = cur.as_object_mut()?.get_mut(*part)?;
    }
    Some(cur)
}

/// Set a dotted path, creating intermediate objects as needed.
fn set_path(root: &mut Value, parts: &[&str], value: Value) {
    if parts.is_empty() {
        *root = value;
        return;
    }
    if !root.is_object() {
        *root = Value::Object(serde_json::Map::new());
    }
    let Some(obj) = root.as_object_mut() else {
        return;
    };
    if parts.len() == 1 {
        obj.insert(parts[0].to_owned(), value);
        return;
    }
    let entry = obj
        .entry(parts[0].to_owned())
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    set_path(entry, &parts[1..], value);
}

/// Remove a dotted path (missing parents are a no-op).
fn remove_path(root: &mut Value, parts: &[&str]) {
    if parts.is_empty() {
        return;
    }
    let Some(obj) = root.as_object_mut() else {
        return;
    };
    if parts.len() == 1 {
        obj.remove(parts[0]);
        return;
    }
    if let Some(child) = obj.get_mut(parts[0]) {
        remove_path(child, &parts[1..]);
    }
}

/// Does `elem` match a `$pull` condition? Conditions are scalars
/// (equality), field maps (`{id: "UC…"}` — every field must match,
/// with `$in` supported per-field), or `{$in: [...]}`.
fn pull_matches(elem: &Value, cond: &Value) -> bool {
    match cond {
        Value::Object(map) => {
            if let Some(list) = map.get("$in").and_then(Value::as_array) {
                return list.iter().any(|v| v == elem);
            }
            map.iter().all(|(field, want)| {
                let Some(got) = elem.get(field) else {
                    return false;
                };
                match want
                    .as_object()
                    .and_then(|m| m.get("$in"))
                    .and_then(Value::as_array)
                {
                    Some(options) => options.iter().any(|v| v == got),
                    None => got == want,
                }
            })
        }
        Value::Array(list) => list.iter().any(|v| v == elem),
        _ => elem == cond,
    }
}

/// Apply one NeDB operator update document to `doc`. Returns false if
/// any part had an unsupported shape (the caller counts the line as
/// skipped; whatever applied stays applied).
fn apply_operators(doc: &mut Value, update: &serde_json::Map<String, Value>) -> bool {
    let mut ok = true;
    let fields_of = |name: &str| -> Option<&serde_json::Map<String, Value>> {
        match update.get(name) {
            Some(Value::Object(map)) => Some(map),
            Some(_) => None,
            None => Some(&EMPTY_MAP),
        }
    };
    if let Some(set) = fields_of("$set") {
        for (key, value) in set {
            set_path(doc, &key.split('.').collect::<Vec<_>>(), value.clone());
        }
    } else {
        ok = false;
    }
    if let Some(unset) = fields_of("$unset") {
        for key in unset.keys() {
            remove_path(doc, &key.split('.').collect::<Vec<_>>());
        }
    } else {
        ok = false;
    }
    if let Some(inc) = fields_of("$inc") {
        for (key, increment) in inc {
            let parts: Vec<&str> = key.split('.').collect();
            let current = get_path_mut(doc, &parts)
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            let Some(delta) = increment.as_f64() else {
                ok = false;
                continue;
            };
            set_path(doc, &parts, serde_json::json!(current + delta));
        }
    } else {
        ok = false;
    }
    for (op, dedup) in [("$push", false), ("$addToSet", true)] {
        let Some(map) = fields_of(op) else {
            ok = false;
            continue;
        };
        for (key, value) in map {
            let parts: Vec<&str> = key.split('.').collect();
            if get_path_mut(doc, &parts).is_none() {
                set_path(doc, &parts, Value::Array(Vec::new()));
            }
            let Some(array) = get_path_mut(doc, &parts).and_then(Value::as_array_mut) else {
                ok = false;
                continue;
            };
            let items: Vec<Value> = match value.as_object().and_then(|o| o.get("$each")) {
                Some(Value::Array(each)) => {
                    if value.as_object().is_some_and(|o| {
                        o.contains_key("$position")
                            || o.contains_key("$sort")
                            || o.contains_key("$slice")
                    }) {
                        ok = false;
                    }
                    each.clone()
                }
                _ => vec![value.clone()],
            };
            for item in items {
                if !dedup || !array.contains(&item) {
                    array.push(item);
                }
            }
        }
    }
    if let Some(pull) = fields_of("$pull") {
        for (key, cond) in pull {
            let parts: Vec<&str> = key.split('.').collect();
            if let Some(array) = get_path_mut(doc, &parts).and_then(Value::as_array_mut) {
                array.retain(|elem| !pull_matches(elem, cond));
            }
        }
    } else {
        ok = false;
    }
    ok
}

static EMPTY_MAP: std::sync::LazyLock<serde_json::Map<String, Value>> =
    std::sync::LazyLock::new(serde_json::Map::new);

#[derive(Default)]
struct NedbReplay {
    /// `_id` -> latest document, insertion-ordered by first appearance.
    docs: HashMap<String, Value>,
    order: Vec<String>,
    malformed_lines: usize,
    skipped_operator_lines: usize,
}

impl NedbReplay {
    fn replay(&mut self, contents: &str) {
        for line in contents.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let doc: Value = match serde_json::from_str(line) {
                Ok(doc) => doc,
                Err(_) => {
                    self.malformed_lines += 1;
                    continue;
                }
            };
            let Some(obj) = doc.as_object() else {
                self.malformed_lines += 1;
                continue;
            };
            // Index-creation markers carry no user data.
            if obj.contains_key("$$indexCreated") || obj.contains_key("$$type") {
                continue;
            }
            let Some(id) = obj.get("_id").and_then(Value::as_str) else {
                self.malformed_lines += 1;
                continue;
            };

            if obj.get("$$deleted").and_then(Value::as_bool) == Some(true) {
                self.docs.remove(id);
                self.order.retain(|existing| existing != id);
                continue;
            }

            const OPERATORS: [&str; 6] = ["$set", "$unset", "$inc", "$push", "$pull", "$addToSet"];
            if obj.keys().any(|k| OPERATORS.contains(&k.as_str())) {
                // Field-level update: apply the operators onto the
                // previous doc. Updates to missing documents are
                // skipped (NeDB itself no-ops without upsert) and
                // counted, as are unsupported operator forms.
                let Some(entry) = self.docs.get_mut(id) else {
                    self.skipped_operator_lines += 1;
                    continue;
                };
                if !apply_operators(entry, obj) {
                    self.skipped_operator_lines += 1;
                }
                continue;
            }

            // Full replacement document: last write wins.
            if !self.docs.contains_key(id) {
                self.order.push(id.to_owned());
            }
            self.docs.insert(id.to_owned(), doc);
        }
    }

    fn into_docs(self) -> Vec<Value> {
        self.order
            .iter()
            .filter_map(|id| self.docs.get(id).cloned())
            .collect()
    }
}

fn load_nedb(dir: &Path, file_name: &str, report: &mut ImportReport) -> Vec<Value> {
    let path = dir.join(file_name);
    let contents = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            report.missing_files.push(file_name.to_owned());
            return Vec::new();
        }
        Err(error) => {
            // Unreadable (permissions etc.): record as missing-ish and carry
            // on with the other files instead of failing the whole import.
            report
                .missing_files
                .push(format!("{file_name} (unreadable: {error})"));
            return Vec::new();
        }
    };
    let mut replay = NedbReplay::default();
    replay.replay(&contents);
    report.malformed_lines += replay.malformed_lines;
    report.skipped_operator_lines += replay.skipped_operator_lines;
    replay.into_docs()
}

/// Import all six legacy stores from `dir` (missing files are reported,
/// not fatal): profiles (+ subscription union), history, playlists,
/// search history, subscription cache, and the portable settings subset.
/// Unescape the HTML entities legacy post text arrives with
/// (`&apos;`, `&quot;`, `&lt;`, `&gt;`, decimal numeric refs; `&amp;`
/// last so `&amp;lt;` stays literal text).
fn unescape_html(text: &str) -> String {
    let mut out = text
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&#39;", "'");
    // Numeric character references (&#NN; / &#xHH;). Invalid ones are
    // left as text and do not stop later ones from decoding.
    let mut from = 0;
    while let Some(start) = out[from..].find("&#").map(|i| from + i) {
        let body = &out[start + 2..];
        let decoded = body.find(';').and_then(|end| {
            let digits = &body[..end];
            let code = match digits.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16).ok(),
                None => digits.parse().ok(),
            };
            Some((char::from_u32(code?)?, end))
        });
        match decoded {
            Some((ch, end)) => {
                out.replace_range(start..start + 2 + end + 1, &ch.to_string());
                from = start + ch.len_utf8();
            }
            None => from = start + 2,
        }
    }
    out.replace("&amp;", "&")
}

/// Strip HTML tags (keeping inner text), then unescape entities.
fn strip_html(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            for c2 in chars.by_ref() {
                if c2 == '>' {
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    unescape_html(&out)
}

fn community_post_from_json(channel_id: &str, entry: &Value) -> Option<CommunityPost> {
    let post_id = str_field(entry, "postId").trim();
    if post_id.is_empty() {
        return None;
    }
    let mut image_urls = Vec::new();
    let mut poll_options = Vec::new();
    let mut poll_total_votes = None;
    let mut video_id = None;
    if let Some(pc) = entry.get("postContent") {
        match pc.get("type").and_then(Value::as_str) {
            Some("image") | Some("multiImage") => {
                if let Some(content) = pc.get("content").and_then(Value::as_array) {
                    for img in content {
                        if let Some(url) = img.get("url").and_then(Value::as_str) {
                            image_urls.push(url.to_owned());
                        }
                    }
                }
            }
            Some("poll") => {
                poll_total_votes = pc.get("totalVotes").and_then(Value::as_u64);
                if let Some(content) = pc.get("content").and_then(Value::as_array) {
                    for opt in content {
                        if let Some(t) = opt.get("text").and_then(Value::as_str) {
                            poll_options.push(t.to_owned());
                        }
                    }
                }
            }
            Some("video") => {
                video_id = pc
                    .get("content")
                    .and_then(|c| c.get("videoId"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
            }
            _ => {}
        }
    }
    let author_thumbnail = entry
        .get("authorThumbnails")
        .and_then(Value::as_array)
        .and_then(|thumbs| thumbs.last())
        .and_then(|t| t.get("url"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(CommunityPost {
        post_id: post_id.to_owned(),
        channel_id: channel_id.to_owned(),
        author: str_field(entry, "author").to_owned(),
        author_thumbnail,
        text: strip_html(str_field(entry, "postText")),
        published_ms: entry.get("publishedTime").and_then(as_i64_ms),
        vote_count: entry.get("voteCount").and_then(Value::as_u64),
        comment_count: entry.get("commentCount").and_then(Value::as_u64),
        image_urls,
        poll_options,
        poll_total_votes,
        video_id,
    })
}

pub fn import_from(dir: &Path) -> Result<ImportData> {
    let mut data = ImportData::default();

    // --- profiles.db -> profiles + subscriptions ---------------------------
    // Shape: {_id, name, bgColor, textColor, subscriptions: [{id, name, thumbnail}]}
    let profiles = load_nedb(dir, "profiles.db", &mut data.report);
    let mut seen_channels = std::collections::HashSet::new();
    for profile in &profiles {
        let profile_id = str_field(profile, "_id").trim().to_owned();
        let mut channel_ids = Vec::new();
        let subs = profile
            .get("subscriptions")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        for sub in &subs {
            let Some(id) = sub.get("id").and_then(Value::as_str) else {
                continue;
            };
            let id = id.trim();
            if id.is_empty()
                || id.len() > 64
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            {
                continue;
            }
            if !channel_ids.iter().any(|existing| existing == id) {
                channel_ids.push(id.to_owned());
            }
            if !seen_channels.insert(id.to_owned()) {
                continue;
            }
            let name = sub
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or(id)
                .to_owned();
            data.channels.push(Channel {
                id: id.to_owned(),
                name,
                thumbnail: sub
                    .get("thumbnail")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned),
                description: String::new(),
            });
        }
        if !profile_id.is_empty() {
            data.profiles.push(Profile {
                id: profile_id,
                name: str_field(profile, "name").trim().to_owned(),
                bg_color: str_field(profile, "bgColor").to_owned(),
                text_color: str_field(profile, "textColor").to_owned(),
                channel_ids,
            });
        }
    }
    data.report.subscription_count = data.channels.len();
    data.report.profile_count = data.profiles.len();

    // --- history.db -> history --------------------------------------------
    // Shape (src/datastores/handlers/base.js `History`, records built in the
    // renderer): {videoId, title, author, authorId, timeWatched,
    // lengthSeconds, viewCount, watchProgress?, …}
    let history = load_nedb(dir, "history.db", &mut data.report);
    let mut seen_videos = std::collections::HashSet::new();
    for record in &history {
        let Some(video_id) = record.get("videoId").and_then(Value::as_str) else {
            continue;
        };
        let video_id = video_id.trim();
        if !crate::ytdlp::is_valid_video_id(video_id) || !seen_videos.insert(video_id.to_owned()) {
            continue;
        }
        data.history.push(HistoryEntry {
            video_id: video_id.to_owned(),
            title: record
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("Untitled video")
                .to_owned(),
            author: record
                .get("author")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            author_id: record
                .get("authorId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            // Legacy timeWatched is epoch milliseconds; normalise to
            // seconds (the native recorder's unit) for age display/sorting.
            time_watched: {
                let raw = record
                    .get("timeWatched")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0) as i64;
                if raw > 100_000_000_000 {
                    raw / 1000
                } else {
                    raw
                }
            },
            duration: record.get("lengthSeconds").and_then(Value::as_f64),
            view_count: record.get("viewCount").and_then(Value::as_u64),
            watch_progress: None,
        });
    }
    // Newest first, matching the legacy `History.find()` sort.
    data.history
        .sort_by_key(|entry| std::cmp::Reverse(entry.time_watched));
    data.report.history_count = data.history.len();

    // --- playlists.db -> playlists -----------------------------------------
    // Shape: {_id, playlistName, description, protected, createdAt,
    // lastUpdatedAt, videos: [{videoId, title, author, authorId,
    // lengthSeconds, timeAdded, playlistItemId, …}]}
    let playlists = load_nedb(dir, "playlists.db", &mut data.report);
    for doc in &playlists {
        let id = str_field(doc, "_id").trim().to_owned();
        if id.is_empty() {
            continue;
        }
        let mut videos = Vec::new();
        if let Some(entries) = doc.get("videos").and_then(Value::as_array) {
            for entry in entries {
                let video_id = str_field(entry, "videoId").trim();
                if !crate::ytdlp::is_valid_video_id(video_id) {
                    continue;
                }
                videos.push(PlaylistVideo {
                    video_id: video_id.to_owned(),
                    title: str_field(entry, "title").to_owned(),
                    author: str_field(entry, "author").to_owned(),
                    author_id: str_field(entry, "authorId").to_owned(),
                    duration: entry.get("lengthSeconds").and_then(Value::as_f64),
                    time_added: entry.get("timeAdded").and_then(as_i64_ms).unwrap_or(0),
                });
            }
        }
        data.report.playlist_video_count += videos.len();
        data.playlists.push(Playlist {
            id,
            name: str_field(doc, "playlistName").trim().to_owned(),
            description: str_field(doc, "description").trim().to_owned(),
            protected: doc
                .get("protected")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            videos,
        });
    }
    data.report.playlist_count = data.playlists.len();

    // --- search-history.db -> search history -------------------------------
    // Shape: {_id: <query string>, lastUpdatedAt}
    let search_history = load_nedb(dir, "search-history.db", &mut data.report);
    for doc in &search_history {
        let query = str_field(doc, "_id").trim().to_owned();
        if query.is_empty() || query.chars().count() > 500 {
            continue;
        }
        data.search_history.push(SearchHistoryEntry {
            query,
            last_updated_at: doc.get("lastUpdatedAt").and_then(as_i64_ms).unwrap_or(0),
        });
    }
    data.search_history
        .sort_by_key(|e| std::cmp::Reverse(e.last_updated_at));
    data.report.search_history_count = data.search_history.len();

    // --- subscription-cache.db -> feed cache + community posts -------------
    // Shape: {_id: <channelId>, videos: [{videoId, title, author, authorId,
    // viewCount, published (ms as string), lengthSeconds}],
    // communityPosts: [{postId, postText, author, publishedTime (ms),
    // voteCount, commentCount, postContent}], …}
    // Shorts/liveStreams remain unported.
    let cache = load_nedb(dir, "subscription-cache.db", &mut data.report);
    for doc in &cache {
        let channel_id = str_field(doc, "_id").trim().to_owned();
        if !crate::ytdlp::is_valid_channel_id(&channel_id) {
            continue;
        }
        if let Some(entries) = doc.get("videos").and_then(Value::as_array) {
            let mut videos = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for entry in entries {
                let video_id = str_field(entry, "videoId").trim();
                if !crate::ytdlp::is_valid_video_id(video_id) || !seen.insert(video_id.to_owned()) {
                    continue;
                }
                videos.push(FeedVideo {
                    is_short: false,
                    is_stream: false,
                    live_status: String::new(),
                    video_id: video_id.to_owned(),
                    title: str_field(entry, "title").to_owned(),
                    author: str_field(entry, "author").to_owned(),
                    author_id: str_field(entry, "authorId").to_owned(),
                    view_count: entry.get("viewCount").and_then(Value::as_u64),
                    published: entry.get("published").and_then(as_i64_ms),
                    duration: entry.get("lengthSeconds").and_then(Value::as_f64),
                });
            }
            data.report.feed_video_count += videos.len();
            if !videos.is_empty() {
                data.feed_cache.insert(channel_id.clone(), videos);
            }
        }
        if let Some(posts) = doc.get("communityPosts").and_then(Value::as_array) {
            for entry in posts {
                if let Some(post) = community_post_from_json(&channel_id, entry) {
                    data.community_posts.push(post);
                }
            }
        }
    }
    data.community_posts
        .sort_by_key(|p| std::cmp::Reverse(p.published_ms.unwrap_or(0)));
    data.report.community_post_count = data.community_posts.len();

    // --- settings.db -> portable subset ------------------------------------
    // Docs are {_id: <settingName>, value}. Only keys with a native
    // equivalent port; `bounds` and Electron-era keys are skipped.
    let settings_docs = load_nedb(dir, "settings.db", &mut data.report);
    let mut by_key: std::collections::HashMap<String, &Value> = std::collections::HashMap::new();
    for doc in &settings_docs {
        by_key.insert(str_field(doc, "_id").to_owned(), doc);
    }
    if let Some(doc) = by_key.get("defaultQuality") {
        if let Some(quality) = doc.get("value").and_then(Value::as_str) {
            // "auto"/"" mean no usable cap; anything else numeric ports.
            data.settings_hint.max_height = quality.trim().parse::<u32>().ok().filter(|h| *h > 0);
        }
    }
    if let Some(doc) = by_key.get("defaultProfile") {
        if let Some(profile) = doc.get("value").and_then(Value::as_str) {
            let profile = profile.trim();
            if !profile.is_empty() {
                data.settings_hint.active_profile = Some(profile.to_owned());
            }
        }
    }

    Ok(data)
}

/// Subscription export formats (mirroring the legacy app's choices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscriptionExport {
    Opml,
    YoutubeJson,
    Csv,
    NewPipeJson,
    VeytuneDb,
}

fn xml_escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn xml_unescape(text: &str) -> String {
    text.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// YouTube OPML export (same shape the legacy app wrote).
pub fn export_opml(channels: &[Channel]) -> String {
    let mut out =
        String::from("<opml version=\"1.1\"><body><outline text=\"YouTube Subscriptions\" title=\"YouTube Subscriptions\">");
    for channel in channels {
        let name = xml_escape(&channel.name);
        out.push_str(&format!(
            "<outline text=\"{name}\" title=\"{name}\" type=\"rss\" xmlUrl=\"https://www.youtube.com/feeds/videos.xml?channel_id={}\"/>",
            xml_escape(&channel.id)
        ));
    }
    out.push_str("</outline></body></opml>");
    out
}

/// YouTube CSV export (`Channel ID,Channel URL,Channel title`).
pub fn export_csv(channels: &[Channel]) -> String {
    let mut out = String::from("Channel ID,Channel URL,Channel title\n");
    for channel in channels {
        let name = channel.name.replace('"', "\"\"");
        out.push_str(&format!(
            "{id},https://www.youtube.com/channel/{id},\"{name}\"\n",
            id = channel.id
        ));
    }
    out.push('\n');
    out
}

/// YouTube subscriptions JSON export (Innertube subscription shape).
pub fn export_youtube_json(channels: &[Channel]) -> String {
    let items: Vec<Value> = channels
        .iter()
        .map(|channel| {
            let thumb = channel.thumbnail.clone().unwrap_or_default();
            json!({
                "contentDetails": {"activityType": "all", "newItemCount": 0, "totalItemCount": 0},
                "etag": "",
                "id": "",
                "kind": "youtube#subscription",
                "snippet": {
                    "channelId": channel.id,
                    "description": "",
                    "publishedAt": "1970-01-01T00:00:00Z",
                    "resourceId": {"channelId": channel.id, "kind": "youtube#channel"},
                    "thumbnails": {
                        "default": {"url": thumb},
                        "high": {"url": thumb},
                        "medium": {"url": thumb}
                    },
                    "title": channel.name
                }
            })
        })
        .collect();
    serde_json::to_string(&items).unwrap_or_default()
}

/// NewPipe subscriptions JSON export.
pub fn export_newpipe_json(channels: &[Channel]) -> String {
    let items: Vec<Value> = channels
        .iter()
        .map(|channel| {
            json!({
                "service_id": 0,
                "url": format!("https://www.youtube.com/channel/{}", channel.id),
                "name": channel.name
            })
        })
        .collect();
    serde_json::to_string(&json!({
        "app_version": "0.19.8",
        "app_version_int": 953,
        "subscriptions": items
    }))
    .unwrap_or_default()
}

/// Legacy-compatible profiles `.db` export: one JSON profile document
/// per line, subscriptions resolved through `channels` for names and
/// thumbnails. Our own importer (and the legacy app) can read this back.
pub fn export_profiles_db(profiles: &[Profile], channels: &[Channel]) -> String {
    let by_id: HashMap<&str, &Channel> = channels.iter().map(|c| (c.id.as_str(), c)).collect();
    let mut out = String::new();
    for profile in profiles {
        let subs: Vec<Value> = profile
            .channel_ids
            .iter()
            .filter_map(|id| by_id.get(id.as_str()))
            .map(|channel| {
                json!({
                    "id": channel.id,
                    "name": channel.name,
                    "thumbnail": channel.thumbnail.clone().unwrap_or_default()
                })
            })
            .collect();
        let doc = json!({
            "_id": profile.id,
            "name": profile.name,
            "bgColor": profile.bg_color,
            "textColor": profile.text_color,
            "subscriptions": subs
        });
        out.push_str(&serde_json::to_string(&doc).unwrap_or_default());
        out.push('\n');
    }
    out
}

fn dedup_channels(channels: Vec<Channel>) -> Vec<Channel> {
    let mut seen = std::collections::HashSet::new();
    channels
        .into_iter()
        .filter(|c| !c.id.is_empty() && seen.insert(c.id.clone()))
        .collect()
}

fn attr_value<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let rest = &tag[start..];
    let end = rest.find('"')?;
    Some(&rest[..end])
}

/// Parse an OPML subscription file (outline elements with a
/// `channel_id=` in their `xmlUrl`).
fn parse_opml(content: &str) -> Result<Vec<Channel>, String> {
    let mut channels = Vec::new();
    let mut rest = content;
    while let Some(start) = rest.find("<outline") {
        let tag_end = rest[start..]
            .find('>')
            .map(|i| start + i)
            .unwrap_or(rest.len());
        let tag = &rest[start..tag_end];
        if let Some(xml_url) = attr_value(tag, "xmlUrl") {
            if let Some(id) = xml_url
                .split("channel_id=")
                .nth(1)
                .map(|s| s.split(['&', '"', '\'']).next().unwrap_or(""))
                .filter(|s| !s.is_empty())
            {
                let name = attr_value(tag, "title")
                    .or_else(|| attr_value(tag, "text"))
                    .map(xml_unescape)
                    .unwrap_or_default();
                channels.push(Channel {
                    id: id.to_owned(),
                    name,
                    thumbnail: None,
                    description: String::new(),
                });
            }
        }
        rest = &rest[tag_end..];
        if rest.is_empty() {
            break;
        }
    }
    if channels.is_empty() {
        return Err("No subscriptions found in OPML file".to_owned());
    }
    Ok(dedup_channels(channels))
}

/// Parse the YouTube CSV subscription format.
fn parse_csv(content: &str) -> Result<Vec<Channel>, String> {
    let mut channels = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("Channel ID") {
            continue;
        }
        let Some(first) = line.find(',') else {
            continue;
        };
        let id = line[..first].trim();
        if id.is_empty() {
            continue;
        }
        let name = match line[first + 1..].split_once(',') {
            Some((_, title)) => {
                let title = title.trim();
                title
                    .strip_prefix('"')
                    .and_then(|t| t.strip_suffix('"'))
                    .unwrap_or(title)
                    .replace("\"\"", "\"")
            }
            None => String::new(),
        };
        channels.push(Channel {
            id: id.to_owned(),
            name,
            thumbnail: None,
            description: String::new(),
        });
    }
    if channels.is_empty() {
        return Err("No subscriptions found in CSV file".to_owned());
    }
    Ok(dedup_channels(channels))
}

fn channel_from_newpipe(item: &Value) -> Option<Channel> {
    let url = item.get("url")?.as_str()?;
    let id = url
        .split("/channel/")
        .nth(1)?
        .split(['/', '?', '&'])
        .next()
        .filter(|s| !s.is_empty())?;
    Some(Channel {
        id: id.to_owned(),
        name: item
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned(),
        thumbnail: None,
        description: String::new(),
    })
}

fn channels_from_json_value(value: &Value) -> Vec<Channel> {
    match value {
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                let snippet = item.get("snippet");
                let id = snippet
                    .and_then(|s| s.get("channelId"))
                    .and_then(Value::as_str)
                    .or_else(|| item.get("id").and_then(Value::as_str))
                    .or_else(|| item.get("channelId").and_then(Value::as_str))?;
                let name = snippet
                    .and_then(|s| s.get("title"))
                    .and_then(Value::as_str)
                    .or_else(|| item.get("name").and_then(Value::as_str))
                    .unwrap_or_default();
                let thumbnail = snippet
                    .and_then(|s| s.get("thumbnails"))
                    .and_then(|t| t.get("default"))
                    .and_then(|t| t.get("url"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                Some(Channel {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    thumbnail,
                    description: String::new(),
                })
            })
            .collect(),
        Value::Object(map) => match map.get("subscriptions").and_then(Value::as_array) {
            Some(items) => items.iter().filter_map(channel_from_newpipe).collect(),
            None => Vec::new(),
        },
        _ => Vec::new(),
    }
}

/// Parse a subscription file by content/extension: OPML/XML, YouTube
/// JSON, NewPipe JSON, CSV, or legacy Veytune profiles `.db` (JSONL).
pub fn parse_subscription_file(content: &str, filename: &str) -> Result<Vec<Channel>, String> {
    let mut channels = parse_any_format(content, filename)?;
    // Only real channel IDs may reach URLs, file formats and the library.
    channels.retain(|c| c.id.starts_with("UC") && crate::ytdlp::is_valid_channel_id(&c.id));
    if channels.is_empty() {
        return Err("No subscriptions found in file".to_owned());
    }
    Ok(channels)
}

fn parse_any_format(content: &str, filename: &str) -> Result<Vec<Channel>, String> {
    let lower = filename.to_lowercase();
    let trimmed = content.trim_start();
    if trimmed.starts_with('<') || lower.ends_with(".opml") || lower.ends_with(".xml") {
        return parse_opml(content);
    }
    if lower.ends_with(".csv") {
        return parse_csv(content);
    }
    if let Ok(value) = serde_json::from_str::<Value>(content) {
        let channels = channels_from_json_value(&value);
        if !channels.is_empty() {
            return Ok(dedup_channels(channels));
        }
    }
    // JSONL profiles (.db): union of every profile's subscriptions.
    let mut channels = Vec::new();
    for line in content.lines() {
        let Ok(doc) = serde_json::from_str::<Value>(line.trim()) else {
            continue;
        };
        if let Some(subs) = doc.get("subscriptions").and_then(Value::as_array) {
            for sub in subs {
                if let Some(id) = sub.get("id").and_then(Value::as_str) {
                    channels.push(Channel {
                        id: id.to_owned(),
                        name: sub
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned(),
                        thumbnail: sub
                            .get("thumbnail")
                            .and_then(Value::as_str)
                            .filter(|t| !t.is_empty())
                            .map(str::to_owned),
                        description: String::new(),
                    });
                }
            }
        }
    }
    let channels = dedup_channels(channels);
    if channels.is_empty() {
        return Err("No subscriptions found in file".to_owned());
    }
    Ok(channels)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn fixture_dir(lines_by_file: &[(&str, &str)]) -> PathBuf {
        // Unique per call: tests run in parallel by default, and a shared
        // temp dir lets one test's fixture files leak into another's.
        static COUNTER: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("veytune-importer-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, lines) in lines_by_file {
            let mut file = std::fs::File::create(dir.join(name)).unwrap();
            file.write_all(lines.as_bytes()).unwrap();
        }
        dir
    }

    #[test]
    fn subscription_import_rejects_bad_channel_ids() {
        let csv = "Channel ID,Channel URL,Channel title\n\
                   UCaaaaaaaaaaaaaaaaaaaa,u,Good\n\
                   ../../etc,u,Bad\n\
                   UC\"><x,u,Worse\n";
        let parsed = parse_subscription_file(csv, "subs.csv").unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].name, "Good");
    }

    #[test]
    fn replays_last_write_wins_and_deletes() {
        let mut replay = NedbReplay::default();
        replay.replay(
            "{\"_id\":\"UC1\",\"name\":\"Old\"}\n\
             {\"_id\":\"UC2\",\"name\":\"Gone\"}\n\
             {\"_id\":\"UC1\",\"name\":\"New\"}\n\
             {\"_id\":\"UC2\",\"$$deleted\":true}\n\
             {\"$$indexCreated\":{\"fieldName\":\"videoId\"}}\n\
             not-json-truncated",
        );
        let malformed = replay.malformed_lines;
        let docs = replay.into_docs();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0]["name"], "New");
        assert_eq!(malformed, 1);
    }

    #[test]
    fn extracts_subscriptions_and_history() {
        let dir = fixture_dir(&[
            (
                "profiles.db",
                "{\"_id\":\"mainProfile\",\"name\":\"All Channels\",\"subscriptions\":[\
                 {\"id\":\"UCaaaaaaaaaaaaaaaaaaaa\",\"name\":\"Chan A\"},\
                 {\"id\":\"UCaaaaaaaaaaaaaaaaaaaa\",\"name\":\"Dup\"},\
                 {\"id\":\"bad/id\",\"name\":\"Evil\"}]}",
            ),
            (
                "history.db",
                "{\"_id\":\"x1\",\"videoId\":\"dQw4w9WgXcQ\",\"title\":\"Song\",\"author\":\"Chan\",\"authorId\":\"UCaaaaaaaaaaaaaaaaaaaa\",\"timeWatched\":1700000000000,\"lengthSeconds\":212}",
            ),
        ]);
        let data = import_from(&dir).unwrap();
        assert_eq!(data.channels.len(), 1);
        assert_eq!(data.channels[0].name, "Chan A");
        assert_eq!(data.history.len(), 1);
        assert_eq!(data.history[0].duration, Some(212.0));
        // The profile itself is preserved with its (valid) memberships.
        assert_eq!(data.profiles.len(), 1);
        assert_eq!(data.profiles[0].channel_ids, ["UCaaaaaaaaaaaaaaaaaaaa"]);
        // Fixture only provides 2 of the 6 stores; the rest report missing.
        assert_eq!(data.report.missing_files.len(), 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_playlists_search_history_feed_and_settings() {
        let dir = fixture_dir(&[
            (
                "playlists.db",
                "{\"_id\":\"favorites\",\"playlistName\":\"Favorites\",\"description\":\"\",\"protected\":true,\"videos\":[\
                 {\"videoId\":\"dQw4w9WgXcQ\",\"title\":\"Song\",\"author\":\"Chan\",\"timeAdded\":1700000000000}]}",
            ),
            (
                "search-history.db",
                "{\"_id\":\"rust egui\",\"lastUpdatedAt\":{\"$$date\":1700000001000}}",
            ),
            (
                "subscription-cache.db",
                "{\"_id\":\"UCaaaaaaaaaaaaaaaaaaaa\",\"videos\":[\
                 {\"videoId\":\"abc123XYZ9-\",\"title\":\"New Vid\",\"author\":\"Chan A\",\"viewCount\":42,\"published\":\"1700000002000\",\"lengthSeconds\":60},\
                 {\"videoId\":\"bad/id\",\"title\":\"Evil\"}]}",
            ),
            (
                "settings.db",
                "{\"_id\":\"defaultQuality\",\"value\":\"720\"}\n{\"_id\":\"defaultProfile\",\"value\":\"allChannels\"}\n{\"_id\":\"bounds\",\"value\":{\"x\":1}}",
            ),
        ]);
        let data = import_from(&dir).unwrap();
        assert_eq!(data.playlists.len(), 1);
        assert_eq!(data.playlists[0].videos.len(), 1);
        assert_eq!(data.playlists[0].videos[0].time_added, 1_700_000_000_000);
        assert_eq!(data.search_history.len(), 1);
        assert_eq!(data.search_history[0].last_updated_at, 1_700_000_001_000);
        let feed = &data.feed_cache["UCaaaaaaaaaaaaaaaaaaaa"];
        assert_eq!(feed.len(), 1);
        assert_eq!(feed[0].published, Some(1_700_000_002_000));
        assert_eq!(data.report.feed_video_count, 1);
        assert_eq!(data.settings_hint.max_height, Some(720));
        assert_eq!(
            data.settings_hint.active_profile.as_deref(),
            Some("allChannels")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replays_push_pull_subscription_updates() {
        // Legacy subscribe/unsubscribe appends $push/$pull operator lines
        // (see src/datastores/handlers/base.js); they must replay, not skip.
        let mut replay = NedbReplay::default();
        replay.replay(
            "{\"_id\":\"mainProfile\",\"name\":\"All Channels\",\"subscriptions\":[{\"id\":\"UC1111111111111111111\",\"name\":\"One\"}]}\n\
             {\"_id\":\"mainProfile\",\"$push\":{\"subscriptions\":{\"id\":\"UC2222222222222222222\",\"name\":\"Two\"}}}\n\
             {\"_id\":\"mainProfile\",\"$push\":{\"subscriptions\":{\"$each\":[{\"id\":\"UC3333333333333333333\",\"name\":\"Three\"}]}}}\n\
             {\"_id\":\"mainProfile\",\"$pull\":{\"subscriptions\":{\"id\":\"UC1111111111111111111\"}}}\n\
             {\"_id\":\"mainProfile\",\"$addToSet\":{\"subscriptions\":{\"id\":\"UC2222222222222222222\",\"name\":\"Two\"}}}\n",
        );
        assert_eq!(replay.skipped_operator_lines, 0);
        let docs = replay.into_docs();
        assert_eq!(docs.len(), 1);
        let ids: Vec<&str> = docs[0]["subscriptions"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["id"].as_str())
            .collect();
        assert_eq!(ids, ["UC2222222222222222222", "UC3333333333333333333"]);
    }

    #[test]
    fn operator_updates_apply_to_playlists_and_missing_docs_skip() {
        let mut replay = NedbReplay::default();
        replay.replay(
            "{\"_id\":\"pl1\",\"title\":\"Favs\",\"videos\":[{\"videoId\":\"v1\"},{\"videoId\":\"v2\"}]}\n\
             {\"_id\":\"pl1\",\"$pull\":{\"videos\":{\"videoId\":\"v1\"}}}\n\
             {\"_id\":\"pl1\",\"$push\":{\"videos\":{\"videoId\":\"v3\"}}}\n\
             {\"_id\":\"ghost\",\"$push\":{\"videos\":{\"videoId\":\"vx\"}}}\n\
             {\"_id\":\"pl1\",\"$set\":{\"title\":\"Favorites\"}}\n",
        );
        // The ghost update targets a missing doc: counted, not created.
        assert_eq!(replay.skipped_operator_lines, 1);
        let docs = replay.into_docs();
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0]["title"], "Favorites");
        let ids: Vec<&str> = docs[0]["videos"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["videoId"].as_str())
            .collect();
        assert_eq!(ids, ["v2", "v3"]);
    }

    #[test]
    fn subscription_export_import_roundtrips() {
        let channels = vec![
            Channel {
                id: "UCaaaaaaaaaaaaaaaaaaaa".to_owned(),
                name: "A & B <Test>".to_owned(),
                thumbnail: Some("https://example.com/a.jpg".to_owned()),
                description: String::new(),
            },
            Channel {
                id: "UCbbbbbbbbbbbbbbbbbbbb".to_owned(),
                name: "Second".to_owned(),
                thumbnail: None,
                description: String::new(),
            },
        ];
        // OPML: escaping + parse back.
        let opml = export_opml(&channels);
        assert!(opml.contains("&amp;"));
        let parsed = parse_subscription_file(&opml, "subs.opml").unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "A & B <Test>");
        assert_eq!(parsed[1].id, "UCbbbbbbbbbbbbbbbbbbbb");
        // YouTube JSON.
        let parsed = parse_subscription_file(&export_youtube_json(&channels), "subs.json").unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(
            parsed[0].thumbnail.as_deref(),
            Some("https://example.com/a.jpg")
        );
        // CSV.
        let parsed = parse_subscription_file(&export_csv(&channels), "subs.csv").unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].name, "A & B <Test>");
        // NewPipe JSON.
        let parsed =
            parse_subscription_file(&export_newpipe_json(&channels), "newpipe.json").unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1].name, "Second");
        // Veytune .db (profiles JSONL) through the real importer.
        let profiles = vec![Profile {
            id: "allChannels".to_owned(),
            name: "All Channels".to_owned(),
            channel_ids: channels.iter().map(|c| c.id.clone()).collect(),
            ..Profile::default()
        }];
        let db = export_profiles_db(&profiles, &channels);
        let dir = fixture_dir(&[("profiles.db", &db)]);
        let data = import_from(&dir).unwrap();
        assert_eq!(data.report.subscription_count, 2);
        assert_eq!(data.report.skipped_operator_lines, 0);
        assert_eq!(data.channels[0].name, "A & B <Test>");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn imports_community_posts_from_cache() {
        let cache_line = concat!(
            "{\"_id\":\"UCaaaaaaaaaaaaaaaaaaaa\",\"videos\":[],",
            "\"communityPosts\":[",
            "{\"postId\":\"Ugkx111\",\"postText\":\"Hello &apos;world&apos; <a href=\\\"https://example.com\\\">link</a>\",",
            "\"author\":\"Chan\",\"authorThumbnails\":[{\"url\":\"https://example.com/av.jpg\"}],",
            "\"publishedTime\":1700000000000,\"voteCount\":42,\"commentCount\":7,",
            "\"postContent\":{\"type\":\"image\",\"content\":[{\"url\":\"https://example.com/img.jpg\",\"width\":640,\"height\":360}]}},",
            "{\"postId\":\"Ugkx222\",\"postText\":\"Which one?\",\"author\":\"Chan\",",
            "\"publishedTime\":1700000100000,\"postContent\":{\"type\":\"poll\",\"totalVotes\":99,",
            "\"content\":[{\"text\":\"Yes -- Arch\",\"image\":null},{\"text\":\"No -- never\",\"image\":null}]}},",
            "{\"postId\":\"Ugkx333\",\"postText\":\"New video!\",\"author\":\"Chan\",",
            "\"publishedTime\":1699999900000,\"postContent\":{\"type\":\"video\",",
            "\"content\":{\"videoId\":\"dQw4w9W9roE\",\"title\":\"Vid\"}}}]}\n"
        );
        let dir = fixture_dir(&[("subscription-cache.db", cache_line)]);
        let data = import_from(&dir).unwrap();
        assert_eq!(data.report.community_post_count, 3);
        // Sorted newest first.
        assert_eq!(data.community_posts[0].post_id, "Ugkx222");
        let poll = &data.community_posts[0];
        assert_eq!(poll.poll_options, ["Yes -- Arch", "No -- never"]);
        assert_eq!(poll.poll_total_votes, Some(99));
        let image_post = &data.community_posts[1];
        assert_eq!(image_post.text, "Hello 'world' link");
        assert_eq!(image_post.image_urls, ["https://example.com/img.jpg"]);
        assert_eq!(image_post.vote_count, Some(42));
        assert_eq!(image_post.comment_count, Some(7));
        assert_eq!(image_post.published_ms, Some(1_700_000_000_000));
        let video_post = &data.community_posts[2];
        assert_eq!(video_post.video_id.as_deref(), Some("dQw4w9W9roE"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_files_are_reported_not_fatal() {
        let dir = fixture_dir(&[]);
        let data = import_from(&dir).unwrap();
        // profiles.db, history.db, playlists.db, search-history.db,
        // subscription-cache.db, settings.db
        assert_eq!(data.report.missing_files.len(), 6);
        assert_eq!(data.report.subscription_count, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn numeric_entities_decode_past_bad_references() {
        assert_eq!(
            unescape_html("&#zz; &#x27;a&#39; &#66; &amp;lt;"),
            "&#zz; 'a' B &lt;"
        );
    }
}
