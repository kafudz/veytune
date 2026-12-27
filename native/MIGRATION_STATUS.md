# Electron/Vue to Rust migration status

This is a staged rewrite of the FreeTube application, not a line-by-line translation. The Electron/Vue code has been removed from this repository; paths such as `src/renderer/` below refer to [upstream FreeTube](https://github.com/FreeTubeApp/FreeTube).

## Architecture mapping

| Existing application | Native Rust direction | Current state |
|---|---|---|
| Electron main process (`src/main/`) | Rust process entry point and application lifecycle (`native/src/main.rs`, `native/src/app.rs`) | Basic native window and lifecycle implemented |
| Electron preload and renderer IPC (`src/preload/`, main IPC handlers) | In-process Rust state and worker channels | Search, download, import, and feed-refresh workers use Rust channels; legacy IPC contracts are not ported |
| Vue renderer (`src/renderer/`) | `egui` desktop interface modelled on YouTube web (sidebar, pill search, card grid, watch page, Up-next) | Home, Search results, Watch, Subscriptions (feed), Downloads, Library, and Settings screens implemented; thumbnails fetched/decoded in-app |
| `youtubei.js` local extractor and optional Invidious API | `yt-dlp` subprocess interface (`native/src/ytdlp.rs`) | Search, URL metadata (incl. chapters/captions for single videos), channel feeds, and downloads implemented |
| Shaka video player | One persistent `mpv` process controlled over its JSON IPC socket; video embedded in-window on X11 (`--wid` + OpenGL VO), mpv's own window elsewhere | Integrated control bar (play/pause/seek/volume), watch-progress recording (see "Player decision") |
| NeDB settings and application stores | Rust persistence layer (`native/src/storage.rs`) + read-only NeDB replay importer (`native/src/importer.rs`) | Settings JSON + `library.json` v2 (subscriptions, profiles, playlists, history, search history, feed cache); importer covers all six legacy stores, validated against real legacy data files |

## Important legacy data stores

The Electron application has these NeDB stores in its user-data directory:

- `settings.db`
- `profiles.db`
- `playlists.db`
- `history.db`
- `search-history.db`
- `subscription-cache.db`

The importer opens them read-only and replays NeDB's append-only JSONL format (last `_id` write wins, `$$deleted` honoured, `$set` merged; standalone `$push`/`$pull` lines are counted and skipped — see `src/importer.rs`). From them it builds: profiles (with per-profile channel membership; the flat subscription list is the union), watch history, playlists (videos normalised to videoId/title/author/duration/timeAdded), search history, the subscription feed cache (`videos` only — shorts/live/community-post caches are not ported), and a portable settings subset (`defaultQuality` → max height, `defaultProfile` → active profile). It never opens any legacy file for writing, so a legacy install keeps working unchanged.

Validation against copies of one real legacy installation: 58 subscriptions, 1 profile, 2 playlists, 204 history records, 1,724 cached feed videos across 58 channels, `defaultQuality=1080` — matching an independent Python replay, 0 malformed lines.

## Feature gaps to close before replacement

Localization, most keyboard shortcuts, playlist drag-reordering, export/restore of the whole library and embedded video or PiP outside X11 are not implemented. Community posts, themes, channel pages and subscription export/import are implemented.

Trending: YouTube removed `/feed/trending`, so the page tries yt-dlp and falls back to an enabled Invidious instance. SponsorBlock is opt-in (`--sponsorblock-mark`, downloads and mpv). DeArrow, comments (on demand, top 20) and Invidious search/feed are opt-in. PiP exists on X11; Wayland and Windows keep mpv's own window.

## Storage

`settings.json`, `library.json` and `downloads.json` are written through `src/persist.rs`: an exclusive file lock, a three-way merge with changes other windows made, owner-only atomic writes and three rotating backups. A damaged file is restored from backup; an unreadable one is never overwritten. Open windows pick up each other's changes within about two seconds.

## Player decision

**One persistent mpv process, combined into the app via its JSON IPC socket** (`src/player.rs`): the first Play launches mpv with `--input-ipc-server`, later Plays `loadfile` into the same process, and an in-app player bar drives play/pause, seek, and volume while `time-pos`/`duration` events record watch progress into history.

**Player controls**: two-row bar — transport/seek/volume plus ±10s skip, speed presets (0.5–2×), loop, fullscreen, screenshot (to `~/Pictures`), live stream dimensions, PiP (X11), and a **quality menu** (Auto/settings-cap, 2160p…240p, audio-only) persisted in settings; switching quality respawns mpv at the chosen yt-dlp format and seeks back to the previous position. Performance settings are chosen automatically from the machine. A CC menu switches caption tracks live and can load auto-generated captions.

**Video surface: embedded on X11, own-window elsewhere.** When the app runs on X11 (detected from the native window handle), it creates an X11 child window inside its Watch-page player area and hands it to mpv via `--wid`, syncing geometry each frame (physical pixels) and mapping/unmapping it with the Watch tab. Two findings from bringing this up: mpv's default Vulkan VO (`gpu-next`/libplacebo) cannot create a swapchain on a child window carrying the parent's GL visual (`VK_ERROR_INITIALIZATION_FAILED`, black surface), and `--vo=gpu` alone still routes to libplacebo — embedded mode therefore forces `--vo=gpu --gpu-api=opengl`. On Wayland (no `--wid` equivalent) and Windows (no std IPC client), playback falls back to mpv's own window with the same IPC control where available. Cost accepted: no PiP; a pure-Rust player stack would not match mpv's codec coverage, so libmpv embedding remains the only future step if Wayland needs it.

## Recommended porting sequence

1. Stabilize the Rust application and add CI builds/tests on Linux, Windows, and macOS. *(GitLab CI added (`.gitlab-ci.yml`): fmt/test/clippy/release-build jobs, all green on the hosted Linux pipeline; tag pipelines publish the binary to the generic package registry + a GitLab Release (not yet exercised). Windows/macOS jobs pending.)*
2. Design versioned native data models and a read-only NeDB importer; verify record counts and preserve backups. *(Done for all six stores; `library.json` schema v2 with back-compatible loading.)*
3. Port the remaining settings, profiles, playlists and subscription feeds with import/export tests. *(Feeds: legacy cache imported; “Refresh feeds” fetches each subscribed channel with bounded parallelism (4 workers pulling from a shared index — ~30s for 58 channels) and persists into the cache, hence cache-first display. An Invidious feed path exists behind its toggle.)*
4. Add channel pages, comments, DeArrow, and other user-facing features; decide on playlist editing UI.
5. Revisit the player decision (above) once parity work no longer blocks on it.
6. Validate feature parity and data migration before calling Veytune a replacement for FreeTube.

## Validation boundary

Worker shutdown is centralised: every spawned thread (version probe, search, downloads, feed refresh, import, thumbnails, mpv reapers) is registered in a `Workers` registry that is reaped during operation and joined with a bounded deadline from `eframe::App::on_exit`, after cancellation flags are set on downloads/feed and the mpv IPC threads are joined (`PlayerHandle::join_threads`). As a second layer, yt-dlp/mpv children get Linux `PR_SET_PDEATHSIG` (verified live: yt-dlp dies with the parent even under `SIGKILL`; mpv dies promptly on window-close and in the plain parent-SIGTERM case, but can wedge in X teardown against its destroyed embed window when the parent is SIGKILLed/SIGTERMed while embedded playback is active — the normal window-close path escalates to `child.kill()` after a bounded join and is clean).

Validation performed: `cargo fmt --check`, `cargo test`, `cargo clippy --all-targets -- -D warnings` clean, release builds, and GUI launch smoke tests. The importer was run against copies of one real legacy installation (counts above). yt-dlp's stdout-vs-stderr progress behaviour was verified against the installed yt-dlp 2026.x with a real (audio-only) download. Not yet validated: search/play/download/feed-refresh flows driven through the GUI end-to-end (the feed worker's per-channel yt-dlp call is unit-covered only at the parsing layer), Windows/macOS builds, and a tag pipeline's package-publish/release jobs.
