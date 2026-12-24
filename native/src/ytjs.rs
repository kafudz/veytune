//! Embedded-JS backend: runs the youtubei.js browser
//! bundle (MIT, LuanRT/YouTube.js 18.3.0; see assets/youtubei-LICENSE.txt)
//! in-process via rustyscript (Deno/V8) for search, single-video basic
//! info, and comments — no yt-dlp subprocess on those paths.
//!
//! A dedicated worker thread owns the runtime (JS runtimes are
//! single-threaded). Every failure there (runtime init, JS exception,
//! unparsable result) falls back to the equivalent yt-dlp call, so
//! enabling this backend can only change behavior where it succeeds.
//! Playback and downloads always stay on yt-dlp; PO-token minting is
//! NOT done here (yt-dlp uses an external Deno/Node runtime for that).

use crate::model::{Comment, CommunityPost, Video};
#[cfg(feature = "embedded-js")]
use crate::storage;
use crate::ytdlp::YtDlp;
#[cfg(feature = "embedded-js")]
use rustyscript::{
    AllowlistWebPermissions, Module, ModuleHandle, PermissionCheckError, Runtime, RuntimeOptions,
    SystemsPermissionKind, WebPermissions,
};
#[cfg(feature = "embedded-js")]
use serde_json::{json, Value as JsonValue};
use std::sync::{
    atomic::AtomicBool,
    mpsc::{Receiver, Sender},
};
#[cfg(feature = "embedded-js")]
use std::time::Duration;

/// youtubei.js 18.3.0 browser bundle (npm `youtubei.js@18.3.0`,
/// `dist/bundle/browser.js`), MIT-licensed (see
/// `assets/youtubei-LICENSE.txt`), written to the private runtime
/// dir on first use and imported by the driver. Vendored verbatim;
/// `BUNDLE_SHA256` (verify with `sha256sum`) guards silent swaps.
#[cfg(feature = "embedded-js")]
const BUNDLE: &str = include_str!("../assets/youtubei.bundle.js");

#[cfg(feature = "embedded-js")]
const BUNDLE_SHA256: &str = "343518935745d56c7ee4082d6e59c568f6a19a5e78c0e3386a38892260d37d38";

/// Driver module: thin async wrappers returning plain JSON-able data.
#[cfg(feature = "embedded-js")]
const DRIVER: &str = r#"
import { Innertube, UniversalCache } from "./youtubei.bundle.js";

let __vtSession = null;
async function __vtInit() {
  if (!__vtSession) {
    __vtSession = await Innertube.create({ cache: new UniversalCache(false) });
  }
  return __vtSession;
}

function __vtCount(v) {
  if (typeof v === "number") return v;
  const t = String((v && (v.text || v.label)) || v || "");
  const m = t.replace(/,/g, "").match(/([\d.]+)\s*([KMB])?/i);
  if (!m) return null;
  const mult = { K: 1e3, M: 1e6, B: 1e9 }[(m[2] || "").toUpperCase()] || 1;
  const n = Math.round(parseFloat(m[1]) * mult);
  return isNaN(n) ? null : n;
}

function __vtDuration(d) {
  if (typeof d === "number") return d;
  if (d && typeof d.seconds === "number") return d.seconds;
  if (d && typeof d.text === "string") {
    const p = d.text.split(":").map(Number);
    if (p.length && p.every((n) => !isNaN(n))) return p.reduce((a, b) => a * 60 + b, 0);
  }
  return null;
}

function __vtAgeText(t) {
  if (typeof t !== "string") return null;
  const m = t.match(/(\d+)\s*(seconds?|minutes?|hours?|days?|weeks?|months?|years?|sec|min|h|d|w|mo|yr)\b/i);
  if (!m) return null;
  const mult = {
    second: 1, sec: 1, minute: 60, min: 60, hour: 3600, h: 3600,
    day: 86400, d: 86400, week: 604800, w: 604800,
    month: 2592000, mo: 2592000, year: 31536000, yr: 31536000,
  }[m[2].toLowerCase().replace(/s$/, "")];
  return mult ? Math.floor(Date.now() / 1000) - Number(m[1]) * mult : null;
}

function __vtPublished(v) {
  return __vtAgeText(v.published && v.published.text);
}

function __vtLockup(v, channelName, channelId) {
  const md = v.metadata || {};
  const rows = (md.metadata && md.metadata.metadata_rows) || [];
  const parts = (rows[0] && rows[0].metadata_parts) || [];
  const partText = (i) => {
    const p = parts[i];
    return p && p.text ? p.text.text || "" : "";
  };
  const thumbs = (v.content_image && v.content_image.image) || [];
  return {
    id: v.content_id,
    title: (md.title && md.title.text) || "",
    uploader: channelName || "",
    channel_id: channelId || null,
    duration: null,
    view_count: __vtCount(partText(0)),
    timestamp: __vtAgeText(partText(1)),
    thumbnail: thumbs.length ? thumbs[thumbs.length - 1].url : null,
  };
}

function __vtVideo(v) {
  return {
    id: v.id,
    title: String(v.title || ""),
    uploader: (v.author && v.author.name) || "",
    channel_id: (v.author && v.author.id) || null,
    duration: __vtDuration(v.duration),
    view_count: __vtCount(v.view_count) ?? __vtCount(v.short_view_count),
    timestamp: __vtPublished(v) ?? (v.publish_date ? Math.floor(Date.parse(v.publish_date) / 1000) : null),
    thumbnail: (v.thumbnails && v.thumbnails.length
      ? v.thumbnails[v.thumbnails.length - 1].url
      : null),
  };
}

function __vtExtractId(input) {
  const s = String(input || "");
  const m = s.match(/(?:v=|youtu\.be\/|shorts\/|embed\/)([\w-]{11})/);
  if (m) return m[1];
  return s.trim();
}

export async function __veytune_search(query) {
  const it = await __vtInit();
  const res = await it.search(query, { type: "video" });
  return (res.results || [])
    .filter((r) => r.type === "Video")
    .slice(0, 20)
    .map(__vtVideo);
}

export async function __veytune_basic_info(urlOrId) {
  const it = await __vtInit();
  const info = await it.getBasicInfo(__vtExtractId(urlOrId));
  const bi = info.basic_info;
  return __vtVideo({
    id: bi.id,
    title: bi.title,
    author: bi.channel,
    duration: bi.duration,
    view_count: bi.view_count,
    publish_date: bi.publish_date || null,
    thumbnails: bi.thumbnails,
  });
}

export async function __veytune_channel_videos(channelId) {
  const it = await __vtInit();
  const channel = await it.getChannel(channelId);
  const chName = (channel.header && channel.header.page_title) || "";
  const vids = await channel.getVideos();
  const list = Array.isArray(vids) ? vids : (vids && vids.videos) || [];
  return list
    .slice(0, 30)
    .map((v) => (v.type === "LockupView" ? __vtLockup(v, chName, channelId) : __vtVideo(v)));
}

export function __veytune_map_post(p, channelId) {
  const post = p.original_post ? p.original_post : p;
  const text = [p.content && p.content.text, p.original_post && post.content && post.content.text]
    .filter(Boolean)
    .join("\n\n");
  const att = post.attachment || {};
  const images = att.images ? att.images : att.image ? [att] : [];
  const urls = images
    .map((i) => (i.image && i.image[0] && i.image[0].url) || "")
    .filter(Boolean)
    .map((u) => (u.startsWith("//") ? "https:" + u : u));
  const seconds = __vtAgeText(p.published && p.published.text);
  return {
    post_id: p.id,
    channel_id: channelId,
    author: (p.author && p.author.name) || "",
    text,
    published_ms: seconds === null ? null : seconds * 1000,
    vote_count: __vtCount(p.vote_count),
    image_urls: urls,
    poll_options: (att.choices || []).map((c) => (c.text && c.text.text) || ""),
    video_id: att.type === "Video" ? att.id || att.video_id || null : null,
  };
}

function __vtRuns(t) {
  if (!t) return "";
  if (t.simpleText) return t.simpleText;
  return (t.runs || []).map((r) => r.text || "").join("");
}

function __vtImage(r) {
  const list = (r && r.image && r.image.thumbnails) || [];
  const url = list.length ? list[list.length - 1].url : "";
  return url.startsWith("//") ? "https:" + url : url;
}

function __vtRawPost(p, shared, channelId) {
  const src = shared || p;
  const att = p.backstageAttachment || {};
  const many = (att.postMultiImageRenderer && att.postMultiImageRenderer.images) || [];
  const images = att.backstageImageRenderer ? [att] : many;
  const own = shared ? [__vtRuns(shared.content), __vtRuns(p.contentText)] : [__vtRuns(p.contentText)];
  const seconds = __vtAgeText(__vtRuns(src.publishedTimeText));
  const avatar = __vtImage({ image: src.authorThumbnail });
  return {
    post_id: src.postId || "",
    channel_id: channelId,
    author: __vtRuns(src.authorText || src.displayName),
    author_thumbnail: avatar || null,
    text: own.filter(Boolean).join("\n\n"),
    published_ms: seconds === null ? null : seconds * 1000,
    vote_count: __vtCount(__vtRuns(src.voteCount)),
    image_urls: images.map((i) => __vtImage(i.backstageImageRenderer)).filter(Boolean),
    poll_options: ((att.pollRenderer && att.pollRenderer.choices) || []).map((c) => __vtRuns(c.text)),
    video_id: (att.videoRenderer && att.videoRenderer.videoId) || null,
  };
}

// Walks a raw /browse response, so it does not depend on which page
// layout or renderer classes the library knows about.
export function __veytune_parse_posts(data, channelId) {
  const out = [];
  const walk = (node) => {
    if (!node || typeof node !== "object" || out.length >= 10) return;
    const shared = node.sharedPostRenderer;
    const post = node.backstagePostRenderer || node.postRenderer;
    if (shared) {
      const orig = shared.originalPost || {};
      const inner = orig.backstagePostRenderer || orig.postRenderer || {};
      out.push(__vtRawPost(inner, shared, channelId));
    } else if (post) {
      out.push(__vtRawPost(post, null, channelId));
    } else {
      Object.values(node).forEach(walk);
    }
  };
  walk(data);
  return out.filter((p) => p.post_id);
}

export async function __veytune_posts(channelId) {
  const it = await __vtInit();
  let direct = null;
  try {
    const res = await it.actions.execute("/browse", {
      browseId: channelId,
      params: "EgVwb3N0c_IGBAoCSgA%3D",
      parse: false,
    });
    const found = __veytune_parse_posts(res.data, channelId);
    if (found.length) return found;
  } catch (error) {
    direct = error;
  }
  const channel = await it.getChannel(channelId);
  if (!channel.has_community) {
    if (direct) throw direct;
    return [];
  }
  const tab = await channel.getCommunity();
  return Array.from(tab.posts || [])
    .slice(0, 10)
    .map((p) => __veytune_map_post(p, channelId))
    .filter((p) => p.post_id);
}

// The entries of one channel tab. YouTube answers with the Home tab when a
// channel lacks the one asked for, so only the matching selected tab is read.
export function __veytune_parse_tab(data, name, channelId, channelName) {
  const page = data && data.contents && data.contents.twoColumnBrowseResultsRenderer;
  if (!page) throw new Error("unexpected channel response");
  const tab = (page.tabs || [])
    .map((t) => t.tabRenderer)
    .find((t) => {
      const meta = t && t.selected && t.endpoint && t.endpoint.commandMetadata;
      const url = (meta && meta.webCommandMetadata && meta.webCommandMetadata.url) || "";
      return url.split("?")[0].endsWith("/" + name);
    });
  if (!tab) return [];
  const out = [];
  const add = (id, title, age, length, views) => {
    if (!id || !title) return;
    out.push({
      id,
      title,
      uploader: channelName,
      channel_id: channelId,
      duration: __vtDuration({ text: length || "" }) || null,
      view_count: views ? __vtCount(views) : null,
      timestamp: __vtAgeText(age),
      thumbnail: null,
      is_short: name === "shorts",
      is_stream: name === "streams",
    });
  };
  const walk = (node) => {
    if (!node || typeof node !== "object" || out.length >= (name === "videos" ? 15 : 5)) return;
    const short = node.shortsLockupViewModel;
    const lockup = node.lockupViewModel;
    const video = node.videoRenderer || node.gridVideoRenderer;
    if (short) {
      const cmd = short.onTap && short.onTap.innertubeCommand;
      const text = short.overlayMetadata || {};
      add(
        cmd && cmd.reelWatchEndpoint && cmd.reelWatchEndpoint.videoId,
        text.primaryText && text.primaryText.content,
        null,
        null,
        text.secondaryText && text.secondaryText.content,
      );
    } else if (lockup) {
      if (lockup.contentType && lockup.contentType !== "LOCKUP_CONTENT_TYPE_VIDEO") return;
      const md = (lockup.metadata && lockup.metadata.lockupMetadataViewModel) || {};
      const rows =
        (md.metadata && md.metadata.contentMetadataViewModel && md.metadata.contentMetadataViewModel.metadataRows) || [];
      const parts = rows
        .flatMap((r) => r.metadataParts || [])
        .map((p) => (p.text && p.text.content) || "");
      const length = JSON.stringify(lockup.contentImage || {}).match(/"text":"(\d+(?::\d\d)+)"/);
      add(
        lockup.contentId,
        md.title && md.title.content,
        parts.find((p) => /\bago\b/i.test(p)),
        length && length[1],
        parts.find((p) => /view|watching/i.test(p)),
      );
    } else if (video) {
      add(
        video.videoId,
        __vtRuns(video.title),
        __vtRuns(video.publishedTimeText),
        __vtRuns(video.lengthText),
        __vtRuns(video.viewCountText),
      );
    } else {
      Object.values(node).forEach(walk);
    }
  };
  walk(tab.content);
  // A tab with contents but nothing readable means the layout changed.
  const text = JSON.stringify(tab.content || {});
  if (!out.length && /"videoId"|"contentId"/.test(text)) throw new Error("unreadable " + name + " tab");
  return out;
}

export async function __veytune_uploads(channelId) {
  const it = await __vtInit();
  const tabs = [
    ["videos", "EgZ2aWRlb3PyBgQKAjoA"],
    ["streams", "EgdzdHJlYW1z8gYECgJ6AA%3D%3D"],
    ["shorts", "EgZzaG9ydHPyBgUKA5oBAA%3D%3D"],
  ];
  const videos = [];
  let avatar = null;
  for (const [name, params] of tabs) {
    const res = await it.actions.execute("/browse", { browseId: channelId, params, parse: false });
    const meta = (res.data.metadata && res.data.metadata.channelMetadataRenderer) || {};
    avatar = avatar || __vtImage({ image: meta.avatar }) || null;
    for (const v of __veytune_parse_tab(res.data, name, channelId, meta.title || "")) {
      if (!videos.some((seen) => seen.id === v.id)) videos.push(v);
    }
  }
  return { videos, avatar };
}

export async function __veytune_comments(videoId) {
  const it = await __vtInit();
  const section = await it.getComments(videoId);
  return (section.contents || [])
    .filter((n) => n.type === "CommentThread" && n.comment)
    .slice(0, 20)
    .map((n) => {
      const cm = n.comment;
      return {
        author: (cm.author && cm.author.name) || "",
        text: String((cm.content && cm.content.text) || ""),
        likes: __vtCount(cm.like_count),
      };
    });
}
"#;

pub type PostsReply = (String, Result<Vec<CommunityPost>, String>);

/// Work queued to the embedded-JS worker thread. Replies reuse the
/// exact channel shapes the app already polls for yt-dlp jobs.
/// (refresh generation, channel ID, its uploads and picture)
pub type FeedReply = (u64, String, Result<(Vec<Video>, Option<String>), String>);

/// A refresh in progress, worked through one channel at a time.
pub struct FeedJob {
    pub generation: u64,
    pub channels: std::collections::VecDeque<String>,
    pub cancel: std::sync::Arc<AtomicBool>,
    pub ytdlp: YtDlp,
    pub reply: Sender<FeedReply>,
    /// How many channels had to be fetched by yt-dlp after all.
    #[cfg_attr(not(feature = "embedded-js"), allow(dead_code))]
    pub fallbacks: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

/// The yt-dlp (or Invidious) refresh, two channels at a time: each yt-dlp
/// is a Python process, and more of them made the whole machine busy.
pub fn refresh_with_ytdlp(
    channel_ids: &[String],
    generation: u64,
    cancel: &AtomicBool,
    ytdlp: &YtDlp,
    invidious: Option<&str>,
    sender: &Sender<FeedReply>,
) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..2 {
            let next = &next;
            scope.spawn(move || loop {
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(channel_id) = channel_ids.get(index) else {
                    break;
                };
                let result = match invidious {
                    Some(instance) => crate::invidious::channel_videos(instance, channel_id, 15)
                        .map(|videos| (videos, None)),
                    None => ytdlp.channel_uploads(channel_id),
                }
                .map_err(|e| e.to_string());
                let _ = sender.send((generation, channel_id.clone(), result));
            });
        }
    });
}

#[cfg(feature = "embedded-js")]
fn uploads_with_session(
    session: &mut Session,
    channel_id: &str,
) -> Result<(Vec<Video>, Option<String>), String> {
    let value = call(session, "__veytune_uploads", json!([channel_id]))?;
    let items = value["videos"]
        .as_array()
        .ok_or_else(|| "youtubei.js uploads returned no list".to_owned())?;
    let videos = items
        .iter()
        .filter_map(|item| {
            let mut video = video_from_json(item)?;
            video.is_short = item["is_short"].as_bool().unwrap_or(false);
            video.is_stream = item["is_stream"].as_bool().unwrap_or(false);
            Some(video)
        })
        .collect();
    Ok((videos, value["avatar"].as_str().map(str::to_owned)))
}

#[cfg(feature = "embedded-js")]
/// Fetch the next channel. False once the job is over. Channels that fail
/// are handed to yt-dlp on their own thread when the rest are done; after
/// three failures in a row the remainder go there straight away.
fn feed_step(
    job: &mut FeedJob,
    session: &mut Option<Session>,
    failed: &mut Vec<String>,
    streak: &mut usize,
) -> bool {
    if job.cancel.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    if let Some(channel_id) = job.channels.pop_front() {
        match ensure_session(session).and_then(|s| uploads_with_session(s, &channel_id)) {
            Ok(uploads) => {
                *streak = 0;
                let _ = job.reply.send((job.generation, channel_id, Ok(uploads)));
            }
            Err(error) => {
                eprintln!("veytune: built-in refresh of {channel_id} failed: {error}");
                failed.push(channel_id);
                *streak += 1;
                if *streak >= 3 {
                    failed.extend(job.channels.drain(..));
                }
            }
        }
    }
    if !job.channels.is_empty() {
        return true;
    }
    if !failed.is_empty() {
        let ids = std::mem::take(failed);
        job.fallbacks
            .store(ids.len(), std::sync::atomic::Ordering::Relaxed);
        let (generation, cancel) = (job.generation, job.cancel.clone());
        let (ytdlp, reply) = (job.ytdlp.clone(), job.reply.clone());
        std::thread::spawn(move || {
            refresh_with_ytdlp(&ids, generation, &cancel, &ytdlp, None, &reply);
        });
    }
    false
}

pub enum YtJsJob {
    /// Subscription refresh without a yt-dlp process per channel.
    Feed(FeedJob),
    /// Community posts of one channel. There is no yt-dlp fallback.
    Posts {
        channel_id: String,
        reply: Sender<PostsReply>,
    },
    Search {
        generation: u64,
        query: String,
        /// Resolved URL when the pill input was an address, else None.
        url: Option<String>,
        cancel: std::sync::Arc<AtomicBool>,
        ytdlp: YtDlp,
        reply: Sender<(u64, Result<Vec<Video>, String>)>,
    },
    Comments {
        video_id: String,
        /// Watch-page URL, for the yt-dlp fallback.
        url: String,
        ytdlp: YtDlp,
        reply: Sender<(String, Result<Vec<Comment>, String>)>,
    },
    ChannelVideos {
        channel_id: String,
        ytdlp: YtDlp,
        reply: Sender<(String, Result<Vec<Video>, String>)>,
    },
}

/// Fetch/network allowlist for the embedded runtime: Innertube API
/// hosts plus googlevideo subdomains (stream redirects). Everything
/// else (fs, env, exec, vsock…) stays denied by the inner allowlist;
/// the yt-dlp fallback path is unaffected. Delegates everything but
/// `check_host`/`check_url` to the inner allowlist.
#[cfg(feature = "embedded-js")]
#[derive(Debug)]
struct YtJsPermissions(AllowlistWebPermissions);

#[cfg(feature = "embedded-js")]
impl YtJsPermissions {
    fn host_allowed(host: &str) -> bool {
        host == "youtube.com"
            || host == "www.youtube.com"
            || host == "m.youtube.com"
            || host == "googlevideo.com"
            || host.ends_with(".googlevideo.com")
    }
}

#[cfg(feature = "embedded-js")]
impl WebPermissions for YtJsPermissions {
    fn allow_hrtime(&self) -> bool {
        self.0.allow_hrtime()
    }
    fn check_url(
        &self,
        url: &rustyscript::deno_core::url::Url,
        api_name: &str,
    ) -> Result<(), PermissionCheckError> {
        match url.host_str() {
            Some(host) if Self::host_allowed(host) => Ok(()),
            _ => self.0.check_url(url, api_name),
        }
    }
    fn check_open<'a>(
        &self,
        resolved: bool,
        read: bool,
        write: bool,
        path: std::borrow::Cow<'a, std::path::Path>,
        api_name: &str,
    ) -> Option<std::borrow::Cow<'a, std::path::Path>> {
        self.0.check_open(resolved, read, write, path, api_name)
    }
    fn check_read<'a>(
        &self,
        p: std::borrow::Cow<'a, std::path::Path>,
        api_name: Option<&str>,
    ) -> Result<std::borrow::Cow<'a, std::path::Path>, PermissionCheckError> {
        self.0.check_read(p, api_name)
    }
    fn check_read_all(&self, api_name: Option<&str>) -> Result<(), PermissionCheckError> {
        self.0.check_read_all(api_name)
    }
    fn check_read_blind(
        &self,
        p: &std::path::Path,
        display: &str,
        api_name: &str,
    ) -> Result<(), PermissionCheckError> {
        self.0.check_read_blind(p, display, api_name)
    }
    fn check_write<'a>(
        &self,
        p: std::borrow::Cow<'a, std::path::Path>,
        api_name: Option<&str>,
    ) -> Result<std::borrow::Cow<'a, std::path::Path>, PermissionCheckError> {
        self.0.check_write(p, api_name)
    }
    fn check_write_all(&self, api_name: &str) -> Result<(), PermissionCheckError> {
        self.0.check_write_all(api_name)
    }
    fn check_write_blind(
        &self,
        p: &std::path::Path,
        display: &str,
        api_name: &str,
    ) -> Result<(), PermissionCheckError> {
        self.0.check_write_blind(p, display, api_name)
    }
    fn check_write_partial<'a>(
        &self,
        p: std::borrow::Cow<'a, std::path::Path>,
        api_name: &str,
    ) -> Result<std::borrow::Cow<'a, std::path::Path>, PermissionCheckError> {
        self.0.check_write_partial(p, api_name)
    }
    fn check_host(
        &self,
        host: &str,
        port: Option<u16>,
        api_name: &str,
    ) -> Result<(), PermissionCheckError> {
        if Self::host_allowed(host) {
            Ok(())
        } else {
            self.0.check_host(host, port, api_name)
        }
    }
    fn check_vsock(&self, cid: u32, port: u32, api_name: &str) -> Result<(), PermissionCheckError> {
        self.0.check_vsock(cid, port, api_name)
    }
    fn check_sys(
        &self,
        kind: SystemsPermissionKind,
        api_name: &str,
    ) -> Result<(), PermissionCheckError> {
        self.0.check_sys(kind, api_name)
    }
    fn check_env(&self, var: &str) -> Result<(), PermissionCheckError> {
        self.0.check_env(var)
    }
    fn check_exec(&self) -> Result<(), PermissionCheckError> {
        self.0.check_exec()
    }
}

#[cfg(feature = "embedded-js")]
struct Session {
    runtime: Runtime,
    module: ModuleHandle,
}

#[cfg(feature = "embedded-js")]
fn write_bundle(dir: &std::path::Path) -> Result<(), String> {
    // Integrity self-check: refuse to run a bundle whose bytes differ
    // from the recorded SHA-256 (corrupt asset or silent swap).
    {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(BUNDLE.as_bytes());
        if format!("{digest:x}") != BUNDLE_SHA256 {
            return Err("vendored youtubei.js bundle checksum mismatch".to_owned());
        }
    }
    let bundle_path = dir.join("youtubei.bundle.js");
    // Compare bytes, not just length: what gets executed is the file.
    let stale = std::fs::read(&bundle_path)
        .map(|bytes| bytes != BUNDLE.as_bytes())
        .unwrap_or(true);
    if stale {
        std::fs::write(&bundle_path, BUNDLE)
            .map_err(|e| format!("could not write youtubei bundle: {e}"))?;
    }
    Ok(())
}

#[cfg(feature = "embedded-js")]
fn ensure_session(slot: &mut Option<Session>) -> Result<&mut Session, String> {
    if slot.is_none() {
        let dir = storage::private_scratch_dir()
            .ok_or_else(|| "no private runtime dir for youtubei bundle".to_owned())?;
        write_bundle(&dir)?;
        std::fs::write(dir.join("ytjs-driver.js"), DRIVER)
            .map_err(|e| format!("could not write ytjs driver: {e}"))?;
        let module = Module::new(
            dir.join("ytjs-driver.js").to_string_lossy().into_owned(),
            DRIVER,
        );
        let allowlist = AllowlistWebPermissions::new();
        allowlist.set_hrtime(true);
        for host in ["www.youtube.com", "youtube.com", "m.youtube.com"] {
            allowlist.allow_host(host);
        }
        let options = RuntimeOptions {
            timeout: Duration::from_secs(120),
            extension_options: rustyscript::ExtensionOptions {
                web: rustyscript::WebOptions {
                    permissions: std::sync::Arc::new(YtJsPermissions(allowlist)),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        };
        let mut runtime =
            Runtime::new(options).map_err(|e| format!("JS runtime init failed: {e}"))?;
        let handle = runtime
            .load_module(&module)
            .map_err(|e| format!("youtubei.js load failed: {e}"))?;
        *slot = Some(Session {
            runtime,
            module: handle,
        });
    }
    slot.as_mut().ok_or_else(|| "JS session missing".to_owned())
}

#[cfg(feature = "embedded-js")]
fn call(session: &mut Session, name: &str, args: JsonValue) -> Result<JsonValue, String> {
    let mut value: JsonValue = session
        .runtime
        .call_function(Some(&session.module), name, &args)
        .map_err(|e| e.to_string())?;
    whole_numbers(&mut value);
    Ok(value)
}

#[cfg(feature = "embedded-js")]
/// V8 hands integers above 32 bits (millisecond dates) over as floats,
/// which serde rejects for integer fields.
fn whole_numbers(value: &mut JsonValue) {
    match value {
        JsonValue::Number(number) if number.is_f64() => {
            if let Some(float) = number.as_f64() {
                // Up to 2^53 every whole float is an exact integer.
                if float.fract() == 0.0 && float.abs() <= 9_007_199_254_740_992.0 {
                    *value = JsonValue::from(float as i64);
                }
            }
        }
        JsonValue::Array(items) => items.iter_mut().for_each(whole_numbers),
        JsonValue::Object(map) => map.values_mut().for_each(whole_numbers),
        _ => {}
    }
}

#[cfg(feature = "embedded-js")]
fn video_from_json(v: &JsonValue) -> Option<Video> {
    let id = v.get("id")?.as_str()?;
    if id.is_empty() {
        return None;
    }
    let text = |key: &str| {
        v.get(key)
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_owned()
    };
    Some(Video {
        is_short: false,
        is_stream: false,
        id: id.to_owned(),
        title: text("title"),
        url: String::new(),
        uploader: text("uploader"),
        duration: v.get("duration").and_then(|d| d.as_f64()),
        thumbnail: v
            .get("thumbnail")
            .and_then(|t| t.as_str())
            .map(str::to_owned),
        channel_id: v
            .get("channel_id")
            .and_then(|c| c.as_str())
            .map(str::to_owned),
        view_count: v
            .get("view_count")
            .and_then(|c| c.as_f64())
            .map(|f| f as u64),
        timestamp: v.get("timestamp").and_then(|t| t.as_i64()),
        chapters: Vec::new(),
        caption_languages: Vec::new(),
    })
}

#[cfg(feature = "embedded-js")]
fn comment_from_json(v: &JsonValue) -> Option<Comment> {
    let text = v.get("text")?.as_str()?;
    Some(Comment {
        author: v
            .get("author")
            .and_then(|a| a.as_str())
            .unwrap_or_default()
            .to_owned(),
        text: text.to_owned(),
        likes: v.get("likes").and_then(|l| l.as_f64()).map(|f| f as u64),
        // youtubei.js reports relative times ("4 days ago"); the model
        // holds unix seconds (yt-dlp path). Leave unset rather than guess.
        time: None,
    })
}

fn fallback_search(
    ytdlp: &YtDlp,
    query: &str,
    url: Option<&str>,
    cancel: &AtomicBool,
) -> Result<Vec<Video>, String> {
    if let Some(url) = url {
        ytdlp
            .video_info_with_cancel(url, cancel)
            .map(|video| vec![video])
    } else {
        ytdlp.search_with_cancel(query, 20, cancel)
    }
    .map_err(|error| error.to_string())
}

#[cfg(feature = "embedded-js")]
fn search_with_session(
    session: &mut Session,
    query: &str,
    url: Option<&str>,
) -> Result<Vec<Video>, String> {
    let value = if let Some(url) = url {
        let one = call(session, "__veytune_basic_info", json!([url]))?;
        return match video_from_json(&one) {
            Some(video) => Ok(vec![video]),
            None => Err("youtubei.js basic info returned no video".to_owned()),
        };
    } else {
        call(session, "__veytune_search", json!([query]))?
    };
    let items = value
        .as_array()
        .ok_or_else(|| "youtubei.js search returned non-array".to_owned())?;
    Ok(items.iter().filter_map(video_from_json).collect())
}

#[cfg(feature = "embedded-js")]
/// Worker thread entry: owns the JS runtime for its whole lifetime.
pub fn run_worker(rx: Receiver<YtJsJob>) {
    let mut session: Option<Session> = None;
    let mut feed: Option<FeedJob> = None;
    let mut failed = Vec::new();
    let mut streak = 0;
    loop {
        // Other jobs go first; the refresh moves on whenever none waits.
        let job = if let Some(active) = &mut feed {
            match rx.try_recv() {
                Ok(job) => job,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    if !feed_step(active, &mut session, &mut failed, &mut streak) {
                        feed = None;
                    }
                    continue;
                }
            }
        } else {
            match rx.recv() {
                Ok(job) => job,
                Err(_) => break,
            }
        };
        match job {
            YtJsJob::Feed(job) => {
                failed.clear();
                streak = 0;
                feed = Some(job);
            }
            YtJsJob::Posts { channel_id, reply } => {
                let result = (|| -> Result<Vec<CommunityPost>, String> {
                    let session = ensure_session(&mut session)?;
                    let value = call(session, "__veytune_posts", json!([channel_id]))?;
                    serde_json::from_value(value).map_err(|e| e.to_string())
                })();
                let _ = reply.send((channel_id, result));
            }
            YtJsJob::Search {
                generation,
                query,
                url,
                cancel,
                ytdlp,
                reply,
            } => {
                // Superseded while queued: the UI discards it by generation.
                if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = reply.send((generation, Err("cancelled".to_owned())));
                    continue;
                }
                let result = (|| -> Result<Vec<Video>, String> {
                    let session = ensure_session(&mut session)?;
                    search_with_session(session, &query, url.as_deref())
                })();
                let result = match result {
                    Ok(videos) => Ok(videos),
                    Err(error) => {
                        eprintln!(
                            "veytune: embedded youtubei.js failed ({error}); falling back to yt-dlp"
                        );
                        fallback_search(&ytdlp, &query, url.as_deref(), &cancel)
                    }
                };
                let _ = reply.send((generation, result));
            }
            YtJsJob::Comments {
                video_id,
                url,
                ytdlp,
                reply,
            } => {
                let result = (|| -> Result<Vec<Comment>, String> {
                    let session = ensure_session(&mut session)?;
                    let value = call(session, "__veytune_comments", json!([video_id]))?;
                    let items = value
                        .as_array()
                        .ok_or_else(|| "youtubei.js comments returned non-array".to_owned())?;
                    Ok(items.iter().filter_map(comment_from_json).collect())
                })();
                let result = match result {
                    Ok(comments) => Ok(comments),
                    Err(error) => {
                        eprintln!(
                            "veytune: embedded youtubei.js comments failed ({error}); falling back to yt-dlp"
                        );
                        ytdlp.comments(&url, 20).map_err(|e| e.to_string())
                    }
                };
                let _ = reply.send((video_id, result));
            }
            YtJsJob::ChannelVideos {
                channel_id,
                ytdlp,
                reply,
            } => {
                let result = (|| -> Result<Vec<Video>, String> {
                    let session = ensure_session(&mut session)?;
                    let value = call(session, "__veytune_channel_videos", json!([channel_id]))?;
                    let items = value.as_array().ok_or_else(|| {
                        "youtubei.js channel videos returned non-array".to_owned()
                    })?;
                    Ok(items.iter().filter_map(video_from_json).collect())
                })();
                let result = match result {
                    Ok(videos) => Ok(videos),
                    Err(error) => {
                        eprintln!(
                            "veytune: embedded youtubei.js channel videos failed ({error}); falling back to yt-dlp"
                        );
                        ytdlp
                            .channel_videos(&channel_id, 30)
                            .map_err(|e| e.to_string())
                    }
                };
                let _ = reply.send((channel_id, result));
            }
        }
    }
}

#[cfg(not(feature = "embedded-js"))]
pub fn run_worker(rx: Receiver<YtJsJob>) {
    // Slim build (no embedded JS): every job takes the yt-dlp path.
    while let Ok(job) = rx.recv() {
        match job {
            YtJsJob::Feed(job) => {
                let ids: Vec<String> = job.channels.into_iter().collect();
                refresh_with_ytdlp(
                    &ids,
                    job.generation,
                    &job.cancel,
                    &job.ytdlp,
                    None,
                    &job.reply,
                );
            }
            YtJsJob::Posts { channel_id, reply } => {
                let error = "Posts need a build with the embedded-js feature".to_owned();
                let _ = reply.send((channel_id, Err(error)));
            }
            YtJsJob::Search {
                generation,
                query,
                url,
                cancel,
                ytdlp,
                reply,
            } => {
                let _ = reply.send((
                    generation,
                    fallback_search(&ytdlp, &query, url.as_deref(), &cancel),
                ));
            }
            YtJsJob::Comments {
                video_id,
                url,
                ytdlp,
                reply,
            } => {
                let result = ytdlp.comments(&url, 20).map_err(|e| e.to_string());
                let _ = reply.send((video_id, result));
            }
            YtJsJob::ChannelVideos {
                channel_id,
                ytdlp,
                reply,
            } => {
                let result = ytdlp
                    .channel_videos(&channel_id, 30)
                    .map_err(|e| e.to_string());
                let _ = reply.send((channel_id, result));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    /// Runs the real JS engine (no network): post dates must survive the
    /// trip into Rust.
    #[cfg(feature = "embedded-js")]
    #[test]
    fn a_dated_post_crosses_from_js() {
        let mut slot = None;
        let session = ensure_session(&mut slot).unwrap();
        let data = json!({ "backstagePostRenderer": {
            "postId": "p1",
            "publishedTimeText": { "runs": [{ "text": "2 days ago" }] },
            "voteCount": { "simpleText": "3B" },
        }});
        let value = call(session, "__veytune_parse_posts", json!([data, "UCx"])).unwrap();
        let posts: Vec<CommunityPost> = serde_json::from_value(value).unwrap();
        assert!(posts[0].published_ms.unwrap() > 1_000_000_000_000);
    }

    #[cfg(feature = "embedded-js")]
    use super::*;

    #[cfg(feature = "embedded-js")]
    #[test]
    fn sandbox_denies_hosts_outside_the_allowlist() {
        let permissions = YtJsPermissions(AllowlistWebPermissions::new());
        let url = rustyscript::deno_core::url::Url::parse("https://evil.example/x").unwrap();
        assert!(permissions.check_url(&url, "fetch").is_err());
    }

    #[cfg(feature = "embedded-js")]
    #[test]
    fn fetch_allowlist_hosts() {
        assert!(YtJsPermissions::host_allowed("www.youtube.com"));
        assert!(YtJsPermissions::host_allowed("youtube.com"));
        assert!(YtJsPermissions::host_allowed("rr2---sn-x.googlevideo.com"));
        assert!(YtJsPermissions::host_allowed("googlevideo.com"));
        assert!(!YtJsPermissions::host_allowed("evil.example.com"));
        assert!(!YtJsPermissions::host_allowed("youtube.evil.com"));
        assert!(!YtJsPermissions::host_allowed("notyoutube.com"));
    }

    #[cfg(feature = "embedded-js")]
    #[test]
    fn vendored_bundle_checksum_matches_record() {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(BUNDLE.as_bytes());
        assert_eq!(format!("{digest:x}"), BUNDLE_SHA256);
    }

    #[cfg(feature = "embedded-js")]
    #[test]
    fn video_mapping_tolerates_missing_fields() {
        let v = json!({
            "id": "dQw4w9W9roE",
            "title": "Never Gonna Give You Up",
            "uploader": "Rick Astley",
            "channel_id": "UCuAXFkgswL7iDtAIVKIGi0g",
            "duration": 213,
            "view_count": 1500000000,
            "thumbnail": "https://i.ytimg.com/vi/dQw4w9W9roE/hqdefault.jpg"
        });
        let video = video_from_json(&v).expect("mapped");
        assert_eq!(video.id, "dQw4w9W9roE");
        assert_eq!(video.uploader, "Rick Astley");
        assert_eq!(video.duration, Some(213.0));
        assert_eq!(video.view_count, Some(1_500_000_000));
        assert_eq!(
            video.channel_id.as_deref(),
            Some("UCuAXFkgswL7iDtAIVKIGi0g")
        );

        let sparse = json!({ "id": "abc" });
        let video = video_from_json(&sparse).expect("sparse maps");
        assert_eq!(video.title, "");
        assert_eq!(video.duration, None);
        assert!(video_from_json(&json!({ "title": "no id" })).is_none());
    }

    #[cfg(feature = "embedded-js")]
    #[test]
    fn comment_mapping() {
        let c = json!({ "author": "@someone", "text": "great video", "likes": 42 });
        let comment = comment_from_json(&c).expect("mapped");
        assert_eq!(comment.author, "@someone");
        assert_eq!(comment.text, "great video");
        assert_eq!(comment.likes, Some(42));
        assert_eq!(comment.time, None);
    }
}
