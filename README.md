# Veytune

A native Rust YouTube client with privacy in mind — no Electron, no Chromium, no Node.js, no Vue. Watch YouTube without advertisements and reduce Google tracking by avoiding a logged-in browser session.

Veytune is the native rewrite of [FreeTube](https://github.com/FreeTubeApp/FreeTube): an `egui`/`eframe` desktop interface in Rust, YouTube search/metadata/downloads through [`yt-dlp`](https://github.com/yt-dlp/yt-dlp), and playback in a persistent `mpv` process combined into the app over its IPC socket (in-app play/pause/seek/volume, watch-progress recording; video embedded in the app window on X11). The original Electron/Vue code is not part of this repository; see upstream FreeTube for it.

> Neither Veytune nor upstream FreeTube makes network requests anonymous: YouTube can still observe requests and the connecting IP address. A VPN or Tor is recommended.

## Interface

Modelled on YouTube in the browser, with nine themes (Dark, Light, Black, Nord, Dracula, Gruvbox, Monokai, Catppuccin, VS Code) plus your own custom colours under **Settings → Appearance**:

- Collapsible sidebar (Home, Trending with Music, Gaming and Movies tabs, Playlists, History, Downloads, Library, Favorites, Watch Later, Settings), a centered pill search, and multiple windows via the header ⧉ button (each window is a full app instance with its own player)
- Playlists, Library, and Settings use full-width titled cards that follow the window width; Playlists supports create, inline rename, and two-step delete, and Favorites / Watch Later stay pinned to the sidebar as protected built-in playlists
- Home and Subscriptions as thumbnail card grids with duration badges, channel avatars, and compact view/time meta
- Search results as wide rows, stacking vertically on narrow windows
- A Watch page: player area fixed at the top of the center pane and fitted to the window at 16:9 (title/comments scroll beneath it, Up-next rail scrolls independently on the right), channel row with Subscribe pill and a clickable channel name that opens the channel page, Download / +List / Share actions (+List opens a playlist picker with toggles and new-playlist creation — inline below the player on the Watch page and as a popup elsewhere so it never overlaps the video; Share copies the link with a confirmation toast; Watch Later saves to the Watch Later playlist), description card with chapters and captions; when playback ends the player closes automatically and returns to the previous tab. Settings includes an interface/font scale slider and OPML/JSON export/import for subscriptions
- An integrated mpv control bar (play/pause, seek, volume, position) while the video surface is mpv's window

Thumbnails are fetched from allowlisted image hosts (i.ytimg.com, *.googleusercontent.com, *.ggpht.com) and decoded in-app. Flat yt-dlp search entries carry no thumbnail field, so canonical `i.ytimg.com/vi/<id>/hqdefault.jpg` URLs are synthesised from validated video IDs.

### Right-click menu

- On a video thumbnail or title (grids, search results, history, playlists, Up next): **Open in new window** or **Copy link**
- On a sidebar entry: **Open in new window** starts another window on that page

Each window is a separate process with its own player. Windows share the settings and library files; saves are locked and merged, and open windows pick up each other's changes within about two seconds.

### Home, channels and chapters

- Thumbnails cached on disk for three days, fetched in batches
- Optional external HTTP proxy for all traffic (Settings, applied at restart)
- Home has Videos, Shorts, Live and Posts tabs for your subscriptions
- A channel page has Videos, Shorts, Live and Posts tabs
- Hindi (Devanagari) text is shaped correctly, with a bundled font
- Autoplay switch beside Up next plays the next video in the list
- The sidebar lists subscribed channels with their pictures; a channel page has Subscribe/Unsubscribe under the picture
- Chapter buttons under the player jump to a chapter

## Features

- Watch videos without ads, via mpv's yt-dlp hook (H.264-preferred format selection with hardware decode where available, e.g. VA-API/QSV on Intel iGPUs)
- Search YouTube or paste a video URL; metadata includes chapters and caption tracks when available
- YouTube's JavaScript is run by [QuickJS](https://quickjs-ng.github.io/quickjs/) through yt-dlp; Deno is not used
- Background downloads with progress, cancellation and retry, a list that survives restarts, plus per-download delete and delete-finished (only the files that download wrote); optional SponsorBlock segment marking (`--sponsorblock-mark`)
- Subscriptions without an account: subscribe/unsubscribe in-app, a feed view backed by a persistent cache with on-demand refresh (one yt-dlp call per channel), and subscription export/import (OPML, YouTube JSON, CSV, NewPipe JSON, Veytune DB)
- Profiles (imported, switchable — they filter the feed), playlists (imported plus create/rename/delete, add videos with “+ List”), watch history (recorded locally, including playback position), search history, and community posts from your subscriptions (fetched live, newest first)
- Native desktop UI built with `eframe`/`egui`: embedded video surface on X11 with mini-player (PiP), captions/chapters, comments on the Watch page, channel pages, interface/font scale, and multi-window via separate processes
- Read-only import of all six legacy FreeTube NeDB stores — see [Data and migration](#data-and-migration)
- No browser cookies are read; yt-dlp is invoked with `--ignore-config` (except SponsorBlock lookup when that opt-in toggle is on)

## Parity with upstream FreeTube

Veytune is a staged rewrite and is **not yet at feature parity** with upstream FreeTube. Current status against the upstream feature list:

| Upstream FreeTube feature | Veytune |
|---|---|
| Watch videos without ads | ✅ via mpv |
| No Google tracking (no cookies/JS session) | ✅ |
| Built-in extractor (youtubei.js) | ❌ yt-dlp with QuickJS instead |
| Invidious API backend | ✅ opt-in per-instance (search + feed) |
| Subscribe without an account | ✅ + feed refresh |
| External proxy (e.g. Tor) | ✅ optional HTTP proxy in Settings (applied at restart) |
| Local subscriptions/playlists/history search | ✅ imported, created and recorded locally |
| Profiles | ✅ imported, switchable |
| Export/import subscriptions | ✅ OPML / YouTube JSON / CSV / NewPipe JSON / Veytune DB (plus legacy NeDB import) |
| Trending / most-popular pages | ◐ most-viewed uploads this week (YouTube removed its Trending page) |
| Video chapters | ✅ parsed/displayed for URL-resolved videos |
| SponsorBlock | ✅ opt-in marking (downloads) |
| DeArrow | ✅ opt-in titles/thumbnails |
| Browser-extension deep links | ❌ |
| External player | ✅ mpv integrated via IPC (also the player) |
| Full theme support | ✅ Nine built-in themes and custom colors |
| Video screenshot | ✅ mpv capture to `~/Pictures` (optional downscale) |
| Multiple windows | ✅ separate processes via header ⧉ button or right-click |
| Mini player (PiP) | ✅ on X11 (floating embed window) |
| Keyboard shortcuts | ◐ K pause/play, C captions, F fullscreen, Q close PiP, Esc cancels |
| Family-friendly filter | ❌ |
| Distraction-free settings | ❌ |
| Comments | ✅ top comments on Watch page (yt-dlp) |
| Channel posts | ✅ Fetched from subscribed channels, newest first |
| Captions | ✅ selectable preference (`--sub-lang`); rendering is mpv's |
| Integrated player with watch progress | ✅ controls + progress; video embedded in-window on X11 |

See [`native/MIGRATION_STATUS.md`](native/MIGRATION_STATUS.md) for the component map, the mpv player decision, and the remaining porting sequence.

## Install

Runtime dependencies: `mpv`, `ffmpeg` (recommended for merging streams), `python` (for the bundled yt-dlp), plus `curl` (thumbnail fetching) and a system DejaVu font for sidebar icon glyphs. The `packaging/` builds bundle upstream `yt-dlp` and a pinned static QuickJS-ng `qjs` (no Deno, no system quickjs-ng needed); source builds use `yt-dlp`/`qjs` from `PATH` (quickjs-ng 0.12.0 or newer; older builds are very slow).

### Arch Linux

Release package (from the `v0.5.14` tag):

```sh
# copy native/PKGBUILD into a clean directory, then:
makepkg -si
```

VCS package (tracks `main` on GitHub):

```sh
cd packaging/git && makepkg -si
```

Local package (builds this source tree, including uncommitted changes):

```sh
cd packaging/local && makepkg -si
```

These install the `veytune` binary, desktop entry, and icon. They do **not** replace upstream FreeTube packages.

### From source

```sh
# Building needs Rust 1.95 or newer.
sudo pacman -S --needed rust cargo yt-dlp quickjs-ng mpv ffmpeg curl   # Arch example
cd native
cargo build --release
./target/release/veytune
```

Optional start page or video: `veytune --tab subscriptions`, `veytune --video <video-id>`.

Veytune uses `~/.local/bin/yt-dlp` if present, then the copy its package installs (`/usr/lib/veytune/yt-dlp` with `/usr/lib/veytune/qjs` next to it), then `yt-dlp` on `PATH`. You can also set `VEYTUNE_YT_DLP_PATH` (the pre-rename `RUSTUBE_YT_DLP_PATH`/`FREETUBE_YT_DLP_PATH` are still honoured) to choose one. Playback needs `mpv`.

## Data and migration

Veytune stores its settings and library at `<config>/veytune/settings.json` and `library.json` (schema v2, written atomically with fsync, readable only by you, with three backups). For seamless upgrades, if those files don't exist there yet, the pre-rename `<config>/rustube/` copies (≤0.2.x under its old name) and `<config>/freetube-native/` copies (≤0.1.0) are read as fallbacks; writes always go to the new location.

**Settings → Backup** saves the library and preferences (without the proxy address) to one file; restoring adds what is missing and removes nothing. If a stored file is damaged, Veytune keeps a `.corrupt` copy, recovers what it can and notes it in `recovery.log`. A file written by a newer Veytune is never overwritten.

On first use, go to **Settings → Import legacy subscriptions & history**. The importer reads — and only reads — the six legacy FreeTube NeDB stores (`profiles.db`, `history.db`, `playlists.db`, `search-history.db`, `subscription-cache.db`, `settings.db`) from Electron's user-data directory, e.g. `~/.config/FreeTube/` on Linux. `VEYTUNE_LEGACY_USER_DATA` (or the old `RUSTUBE_LEGACY_USER_DATA`/`FREETUBE_LEGACY_USER_DATA`) overrides the location for portable builds. The legacy files are never modified, compacted, or deleted, so a legacy install keeps working unchanged. From `settings.db` only the portable subset is imported (`defaultQuality` → maximum height, `defaultProfile` → active profile).

## Development

```sh
./test.sh   # cargo fmt --check, cargo test, cargo clippy -D warnings, release build
```

GitHub is the default remote. The GitLab mirror retains `.gitlab-ci.yml` (fmt/test/clippy/release-build on every pipeline; tag pipelines additionally publish the binary to the generic package registry and create a GitLab Release); there is no GitHub Actions workflow yet.

## Relationship to upstream FreeTube

Veytune is developed from the FreeTube codebase and is distributed under the same license. Official FreeTube source, downloads and documentation are at [github.com/FreeTubeApp/FreeTube](https://github.com/FreeTubeApp/FreeTube) and [freetubeapp.io](https://freetubeapp.io/). Veytune does not replace the upstream packages.

## License

[![GNU AGPLv3 Image](https://www.gnu.org/graphics/agplv3-155x51.png)](https://www.gnu.org/licenses/agpl-3.0-or-later)

FreeTube and Veytune are Free Software under the GNU Affero General Public License v3 or later (AGPL-3.0-or-later). See [`LICENSE`](LICENSE).
