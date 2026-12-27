//! Community posts. yt-dlp cannot list them, so this asks YouTube's browse
//! endpoint directly (with `curl`) and reads the JSON answer.

use crate::model::CommunityPost;
use crate::ytdlp::{is_valid_channel_id, set_pdeathsig};
use serde_json::{json, Value};
use std::process::{Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering::Relaxed},
    OnceLock,
};
use std::time::{SystemTime, UNIX_EPOCH};

pub type PostsReply = (String, Result<Vec<CommunityPost>, String>);

const ENDPOINT: &str = "https://www.youtube.com/youtubei/v1/browse?prettyPrint=false";
/// Selects the Posts tab of a channel.
const POSTS_TAB: &str = "EgVwb3N0c_IGBAoCSgA%3D";
/// Known-good web client version, tried first.
const CLIENT_VERSION: &str = "2.20261201.00.00";
/// Set once the built-in version has returned posts: it still works, so a
/// channel without posts needs no second request.
static BUILT_IN_WORKS: AtomicBool = AtomicBool::new(false);
/// Set once only the current version returned posts.
static PREFER_CURRENT: AtomicBool = AtomicBool::new(false);
/// The version youtube.com serves now, looked up at most once.
static CURRENT_VERSION: OnceLock<Option<String>> = OnceLock::new();

/// The newest posts of one channel.
pub fn fetch(channel_id: &str) -> Result<Vec<CommunityPost>, String> {
    if !is_valid_channel_id(channel_id) {
        return Err("Invalid channel ID".to_owned());
    }
    let current = || CURRENT_VERSION.get_or_init(current_version).clone();
    if PREFER_CURRENT.load(Relaxed) {
        if let Some(version) = current() {
            return request(channel_id, &version);
        }
    }
    let first = request(channel_id, CLIENT_VERSION);
    if matches!(&first, Ok(posts) if !posts.is_empty()) {
        BUILT_IN_WORKS.store(true, Relaxed);
    }
    if BUILT_IN_WORKS.load(Relaxed) {
        return first;
    }
    match current().filter(|version| version != CLIENT_VERSION) {
        Some(version) => match request(channel_id, &version) {
            Ok(posts) if !posts.is_empty() => {
                PREFER_CURRENT.store(true, Relaxed);
                Ok(posts)
            }
            _ => first,
        },
        None => first,
    }
}

/// Read the client version out of YouTube's home page.
fn current_version() -> Option<String> {
    let page = curl(&["https://www.youtube.com/"]).ok()?;
    version_in(&String::from_utf8_lossy(&page))
}

fn version_in(page: &str) -> Option<String> {
    let (_, rest) = page.split_once("\"INNERTUBE_CLIENT_VERSION\":\"")?;
    let (version, _) = rest.split_once('"')?;
    let plausible = version.starts_with("2.")
        && version.len() <= 32
        && version.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    plausible.then(|| version.to_owned())
}

/// HTTPS only and no redirects: requests stay on the host named.
fn curl(args: &[&str]) -> Result<Vec<u8>, String> {
    let mut command = Command::new("curl");
    set_pdeathsig(&mut command);
    let output = command
        .args([
            "-fsS",
            "--proto",
            "=https",
            "--compressed",
            "--max-time",
            "20",
            "--max-filesize",
            "8388608",
        ])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| format!("could not start curl: {error}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(output.stdout)
}

fn request(channel_id: &str, version: &str) -> Result<Vec<CommunityPost>, String> {
    let body = json!({
        "context": { "client": {
            "clientName": "WEB",
            "clientVersion": version,
            "hl": "en",
            "gl": "US",
        }},
        "browseId": channel_id,
        "params": POSTS_TAB,
    })
    .to_string();
    let answer = curl(&[
        "-H",
        "Content-Type: application/json",
        "-H",
        "Origin: https://www.youtube.com",
        "--data-raw",
        &body,
        ENDPOINT,
    ])?;
    let data: Value = serde_json::from_slice(&answer)
        .map_err(|error| format!("unreadable answer from YouTube: {error}"))?;
    if data.get("contents").is_none() && data.get("metadata").is_none() {
        return Err("unexpected answer from YouTube".to_owned());
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64);
    Ok(parse(&data, channel_id, now))
}

/// Walks the whole answer, so it does not depend on the page layout.
fn parse(data: &Value, channel_id: &str, now: i64) -> Vec<CommunityPost> {
    let mut posts = Vec::new();
    walk(data, channel_id, now, &mut posts);
    posts.retain(|post| !post.post_id.is_empty());
    posts
}

fn walk(node: &Value, channel_id: &str, now: i64, out: &mut Vec<CommunityPost>) {
    if out.len() >= 10 {
        return;
    }
    if let Value::Array(items) = node {
        for item in items {
            walk(item, channel_id, now, out);
        }
        return;
    }
    let Value::Object(map) = node else {
        return;
    };
    let renderer = |v: &Value| {
        v.get("backstagePostRenderer")
            .or_else(|| v.get("postRenderer"))
            .cloned()
    };
    if let Some(shared) = map.get("sharedPostRenderer") {
        let original = renderer(&shared["originalPost"]).unwrap_or(Value::Null);
        out.push(post(&original, Some(shared), channel_id, now));
    } else if let Some(found) = renderer(node) {
        out.push(post(&found, None, channel_id, now));
    } else {
        for value in map.values() {
            walk(value, channel_id, now, out);
        }
    }
}

/// `shared` is the reposting wrapper around `original`, if there is one.
fn post(original: &Value, shared: Option<&Value>, channel_id: &str, now: i64) -> CommunityPost {
    let source = shared.unwrap_or(original);
    let attachment = &original["backstageAttachment"];
    let images: Vec<&Value> = if attachment.get("backstageImageRenderer").is_some() {
        vec![attachment]
    } else {
        attachment["postMultiImageRenderer"]["images"]
            .as_array()
            .map(|list| list.iter().collect())
            .unwrap_or_default()
    };
    let mut texts = Vec::new();
    if let Some(shared) = shared {
        texts.push(runs(&shared["content"]));
    }
    texts.push(runs(&original["contentText"]));
    texts.retain(|text| !text.is_empty());
    let author = runs(&source["authorText"]);
    CommunityPost {
        post_id: source["postId"].as_str().unwrap_or_default().to_owned(),
        channel_id: channel_id.to_owned(),
        author: if author.is_empty() {
            runs(&source["displayName"])
        } else {
            author
        },
        author_thumbnail: image(&source["authorThumbnail"]),
        text: texts.join("\n\n"),
        published_ms: age_seconds(&runs(&source["publishedTimeText"]))
            .map(|age| (now - age) * 1000),
        vote_count: count(&runs(&original["voteCount"])),
        comment_count: None,
        image_urls: images
            .into_iter()
            .filter_map(|i| image(&i["backstageImageRenderer"]["image"]))
            .collect(),
        poll_options: attachment["pollRenderer"]["choices"]
            .as_array()
            .map(|list| list.iter().map(|c| runs(&c["text"])).collect())
            .unwrap_or_default(),
        poll_total_votes: None,
        video_id: attachment["videoRenderer"]["videoId"]
            .as_str()
            .map(str::to_owned),
    }
}

/// YouTube text: either `simpleText` or a list of runs.
fn runs(text: &Value) -> String {
    if let Some(simple) = text["simpleText"].as_str() {
        return simple.to_owned();
    }
    text["runs"]
        .as_array()
        .map(|list| list.iter().filter_map(|r| r["text"].as_str()).collect())
        .unwrap_or_default()
}

/// The largest of an image's sizes.
fn image(node: &Value) -> Option<String> {
    let url = node["thumbnails"].as_array()?.last()?["url"].as_str()?;
    Some(if url.starts_with("//") {
        format!("https:{url}")
    } else {
        url.to_owned()
    })
}

/// Seconds in "3 days ago" and the like.
fn age_seconds(text: &str) -> Option<i64> {
    let mut words = text.split_whitespace();
    let amount: i64 = words.next()?.parse().ok()?;
    let unit = words.next()?.trim_end_matches('s');
    let seconds = match unit {
        "second" => 1,
        "minute" => 60,
        "hour" => 3_600,
        "day" => 86_400,
        "week" => 604_800,
        "month" => 2_592_000,
        "year" => 31_536_000,
        _ => return None,
    };
    amount.checked_mul(seconds)
}

/// "1.2K" and the like.
fn count(text: &str) -> Option<u64> {
    let text = text.trim().replace(',', "");
    let (number, scale) = match text.chars().last()? {
        'K' => (&text[..text.len() - 1], 1e3),
        'M' => (&text[..text.len() - 1], 1e6),
        'B' => (&text[..text.len() - 1], 1e9),
        _ => (text.as_str(), 1.0),
    };
    number
        .parse::<f64>()
        .ok()
        .map(|n| (n * scale).round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_version_is_read_from_the_page() {
        let page = r#"ytcfg.set({"INNERTUBE_CLIENT_VERSION":"2.20270102.01.00","x":1})"#;
        assert_eq!(version_in(page).as_deref(), Some("2.20270102.01.00"));
        assert_eq!(version_in(r#""INNERTUBE_CLIENT_VERSION":"<script>""#), None);
        assert_eq!(version_in("consent page"), None);
    }

    #[test]
    fn reads_posts_and_reposts() {
        let image = |url: &str| json!({"backstageImageRenderer": {"image": {"thumbnails": [{"url": url}]}}});
        let data = json!({"contents": [
            {"backstagePostThreadRenderer": {"post": {"backstagePostRenderer": {
                "postId": "a",
                "authorText": {"runs": [{"text": "हिन्दी चैनल"}]},
                "contentText": {"runs": [{"text": "Hello "}, {"text": "world"}]},
                "publishedTimeText": {"simpleText": "2 days ago (edited)"},
                "voteCount": {"simpleText": "1.2K"},
                "backstageAttachment": image("//yt3.ggpht.com/x")
            }}}},
            {"sharedPostRenderer": {
                "postId": "b",
                "content": {"runs": [{"text": "Look"}]},
                "originalPost": {"backstagePostRenderer": {
                    "contentText": {"runs": [{"text": "Original"}]},
                    "backstageAttachment": {"videoRenderer": {"videoId": "dQw4w9WgXcQ"}}
                }}
            }}
        ]});
        let posts = parse(&data, "UCx", 1_000_000);
        assert_eq!(posts.len(), 2);
        assert_eq!(posts[0].author, "हिन्दी चैनल");
        assert_eq!(posts[0].text, "Hello world");
        assert_eq!(posts[0].published_ms, Some((1_000_000 - 172_800) * 1000));
        assert_eq!(posts[0].vote_count, Some(1200));
        assert_eq!(posts[0].image_urls, ["https://yt3.ggpht.com/x"]);
        assert_eq!(posts[1].text, "Look\n\nOriginal");
        assert_eq!(posts[1].video_id.as_deref(), Some("dQw4w9WgXcQ"));
    }
}
