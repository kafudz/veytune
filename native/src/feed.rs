//! Subscription refresh: each channel's uploads, from yt-dlp or Invidious.

use crate::model::Video;
use crate::ytdlp::YtDlp;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;

/// (refresh generation, channel ID, its uploads and picture)
pub type FeedReply = (u64, String, Result<(Vec<Video>, Option<String>), String>);

/// The yt-dlp (or Invidious) refresh, two channels at a time: each yt-dlp
/// is a Python process, and more of them made the whole machine busy.
pub fn refresh(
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
                    None => ytdlp.channel_uploads(channel_id, cancel),
                }
                .map_err(|e| e.to_string());
                let _ = sender.send((generation, channel_id.clone(), result));
            });
        }
    });
}
