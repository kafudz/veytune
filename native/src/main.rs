mod app;
mod backup;
mod dearrow;
mod engine;
mod feed;
mod importer;
mod invidious;
mod lifecycle;
mod model;
mod persist;
mod player;
mod playstate;
mod posts;
mod profile;
mod proxy;
mod storage;
mod theme;
mod thumbs;
mod ytdlp;

fn main() -> eframe::Result<()> {
    // Optional startup page for spawned windows / manual launches:
    // `--tab <name>` and/or `--video <id>`; `--video-json` is what "Open in
    // new window" passes so the title and channel survive the hop.
    let mut start_tab = None;
    let mut start_video = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--tab" => {
                start_tab = args.next().and_then(|v| app::Tab::from_name(&v));
            }
            "--video" => {
                start_video = args.next().map(|id| model::Video {
                    id,
                    ..Default::default()
                });
            }
            "--video-json" => {
                start_video = args
                    .next()
                    .and_then(|json| serde_json::from_str::<model::Video>(&json).ok());
            }
            _ => {}
        }
    }

    lifecycle::handle_termination_signals();

    // Before anything spawns a thread or opens a connection.
    let settings = storage::load_settings();
    proxy::apply(settings.proxy_enabled, &settings.proxy_url);

    let options = eframe::NativeOptions {
        viewport: egui_viewport(),
        ..Default::default()
    };

    // winit 0.30 X11 has a close-path race: after WM_DELETE destroys
    // the window, a queued motion event queries its coordinates and
    // unwraps an Err (TranslateCoordinates panic) — observed on plain
    // window close in this app, with or without spawned windows.
    // Swallow exactly that teardown panic (the app is exiting anyway);
    // anything else unwinds as a real crash.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        eframe::run_native(
            "VeyTune",
            options,
            Box::new(move |creation_context| {
                let mut app = app::VeytuneApp::new(creation_context);
                app.apply_initial_page(start_tab, start_video);
                Ok(Box::new(app))
            }),
        )
    }));
    match result {
        Ok(result) => result,
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                s.to_string()
            } else if let Some(s) = payload.downcast_ref::<String>() {
                s.clone()
            } else {
                String::new()
            };
            if msg.contains("TranslateCoordinates") {
                eprintln!("veytune: ignoring winit X11 window-close race");
                Ok(())
            } else {
                std::panic::resume_unwind(payload)
            }
        }
    }
}

fn window_icon() -> eframe::egui::IconData {
    // Rendered from `_icons/icon.svg`; a bad asset only loses the icon.
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon.png")).unwrap_or_default()
}

fn egui_viewport() -> eframe::egui::ViewportBuilder {
    eframe::egui::ViewportBuilder::default()
        .with_inner_size([1120.0, 760.0])
        .with_min_inner_size([760.0, 520.0])
        .with_title("VeyTune")
        // X11 window managers show this class as the application's name.
        // Wayland instead matches it to `veytune.desktop` for the icon.
        .with_app_id(if std::env::var_os("WAYLAND_DISPLAY").is_some() {
            "veytune"
        } else {
            "VeyTune"
        })
        .with_icon(window_icon())
}
