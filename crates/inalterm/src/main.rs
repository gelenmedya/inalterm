#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

//! inalterm: a terminal built with GPUI, an add-on of rustyfiles.

mod app;
mod admin;
mod args;
mod handoff;
mod glass;
mod i18n_tr;
mod items;
mod keys;
mod open_tabs;
mod palette;
#[cfg_attr(not(windows), allow(dead_code))]
mod quake;
mod settings_page;
mod shells;
mod sound;
mod state;
mod taskbar;
mod update;

use std::sync::OnceLock;

use futures::StreamExt as _;
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use inal_ui::look::{self, ThemePref};

/// The `--lang` rustyfiles started us with (the language setting's "Automatic" falls back to it).
pub static LANG_ARG: OnceLock<Option<String>> = OnceLock::new();

const FONTS: [&[u8]; 4] = [
    include_bytes!("../assets/fonts/InalSans-Regular.ttf"),
    include_bytes!("../assets/fonts/InalSans-Medium.ttf"),
    include_bytes!("../assets/fonts/InalSans-SemiBold.ttf"),
    include_bytes!("../assets/fonts/InalSans-Bold.ttf"),
];

/// gpui-kit's icon catalogue plus inalterm's own logo (`inalterm/icon.svg`, `inalterm/wordmark.svg`).
struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<std::borrow::Cow<'static, [u8]>>> {
        match path {
            app::LOGO_ICON => Ok(Some(include_bytes!("../assets/icon.svg").as_slice().into())),
            app::LOGO_WORDMARK => Ok(Some(include_bytes!("../assets/wordmark.svg").as_slice().into())),
            _ => gpui_kit::assets::AllAssets.load(path),
        }
    }

    fn list(&self, path: &str) -> anyhow::Result<Vec<SharedString>> {
        gpui_kit::assets::AllAssets.list(path)
    }
}

fn main() {
    // the session host: no window, no update hooks (it runs from its own copy, outside the install folder)
    #[cfg(windows)]
    if std::env::args().nth(1).as_deref() == Some(inal_term::host::ARG) {
        inal_term::host::run(&std::env::args().nth(2).unwrap_or_else(inal_term::host::build));
        return;
    }
    // Velopack's install hooks, and a downloaded update applied before anything opens (see update.rs)
    let alone = update::startup();
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args = args::parse(std::env::args().skip(1));
    let theme_arg = args.theme.as_deref().map(ThemePref::from_setting);
    // rustyfiles' and inalterm's settings, the theme folder and the accent: small files read once before the window
    // opens, so its first frame is already in the right colours; a thread keeps them live after that.
    let first = look::watch::read_now(theme_arg);
    inal_ui::i18n::init(Some(&first.settings.language), args.lang.as_deref());
    inal_ui::i18n::add_turkish(i18n_tr::TR);
    let _ = LANG_ARG.set(args.lang.clone());
    // "always open sessions in a new tab": an inalterm already running takes this start as a tab, and this process ends
    // (no pipe reader: no inalterm runs, so the session opens in a window here, as always)
    if !alone && first.settings.always_open_tabs && open_tabs::hand_off(args.cwd.as_deref()) {
        return;
    }
    // rustyfiles' "open in inalterm" passes a folder: a fresh window there; else the last layout comes back
    let start = match args.cwd.clone() {
        Some(cwd) => app::Start::Folder(Some(cwd)),
        None => app::Start::Restore,
    };
    // windows a restart handed over (not when rustyfiles opens a folder: they wait for the next plain start)
    let handed_over = if matches!(start, app::Start::Restore) { handoff::take() } else { None };

    gpui_kit::application().with_assets(Assets).run(move |cx| {
        // Inal Sans (Cal Sans UI, renamed), embedded so it need not be installed
        if let Err(e) = cx.text_system().add_fonts(FONTS.iter().map(|f| std::borrow::Cow::Borrowed(*f)).collect()) {
            log::warn!("embedded fonts: {e}");
        }
        gpui_kit::init(cx);
        inal_ui::theme::init(&first, look::is_dark(cx.window_appearance()), cx);
        inal_zed::init(cx);
        shells::init(cx);
        keys::bind_keys(cx);
        #[cfg(target_os = "macos")]
        keys::set_menus(cx);
        palette::bind_keys(cx);
        cx.observe_global::<inal_ui::Settings>(keys::apply_keybindings).detach();
        cx.on_action(|_: &keys::Quit, cx| {
            cx.defer(|cx| {
                handoff::mark_quitting(cx);
                handoff::save_all_windows(true, cx);
                cx.quit();
            });
        });
        cx.on_app_quit(|cx| {
            if !handoff::is_quitting(cx) {
                handoff::mark_quitting(cx);
                handoff::save_all_windows(true, cx);
            }
            async {}
        })
        .detach();

        let mut updates = look::watch::watch(theme_arg, first.clone());
        cx.spawn(async move |cx| {
            while let Some(update) = updates.next().await {
                cx.update(|cx| inal_ui::theme::apply_update(update, cx));
            }
        })
        .detach();

        // several windows may be open; the app ends with the last one
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        #[cfg(windows)]
        quake::init(cx);

        // a second inalterm's session, opened as a tab here ("always open sessions in a new tab")
        open_tabs::serve(cx);

        // a restart (an update) hands its windows over: each comes back where it was, its shells still running
        match handed_over {
            Some(h) => {
                // the drop-down window comes back hidden, unless it is all there is to see
                #[cfg(windows)]
                let alone = h.windows.iter().all(|w| w.quake);
                for w in h.windows {
                    #[cfg(windows)]
                    if w.quake {
                        cx.spawn(async move |cx| quake::open(app::Start::Quake(Some(w.layout)), alone, cx).await).detach();
                        continue;
                    }
                    open_main_window(app::Start::Layout { layout: w.layout, window: w.window }, cx);
                }
            }
            None if matches!(start, app::Start::Restore) => {
                let windows = state::State::load().saved_windows();
                if !windows.is_empty() {
                    for w in windows {
                        open_main_window(app::Start::Layout { layout: w.layout, window: w.window }, cx);
                    }
                } else {
                    open_main_window(app::Start::Restore, cx);
                }
            }
            None => open_main_window(start, cx),
        }
        cx.activate(true);
        update::check_in_background();
    });
}

/// Opens a main window: where the last one was (if that place is still on a screen), else centred.
pub fn open_main_window(start: app::Start, cx: &mut App) {
    let saved = state::State::load();
    let screens: Vec<state::Rect> = cx
        .displays()
        .iter()
        .map(|d| {
            let b = d.bounds();
            state::Rect {
                x: f32::from(b.origin.x),
                y: f32::from(b.origin.y),
                w: f32::from(b.size.width),
                h: f32::from(b.size.height),
            }
        })
        .collect();
    // a second window opens a little lower and to the right of the saved place; a handed over one where it was;
    // a torn-off tab opens right where it was dropped
    let tear_at = match &start {
        app::Start::Item { at, .. } => *at,
        _ => None,
    };
    let (offset, placed) = match &start {
        app::Start::Layout { window, .. } => (0., *window),
        _ => (if cx.windows().is_empty() { 0. } else { 28. * cx.windows().len() as f32 }, saved.window),
    };
    let place = placed.and_then(|w| state::fit(&w, &screens).map(|r| (r, w.maximized)));
    let (window_bounds, display_id) = if let Some(at) = tear_at {
        let sz = placed
            .and_then(|w| state::fit(&w, &screens))
            .map(|r| size(px(r.w), px(r.h)))
            .unwrap_or_else(|| size(px(state::DEFAULT_WIDTH), px(state::DEFAULT_HEIGHT)));
        let (b, did) = app::local_bounds_for_global(at, sz, cx);
        (WindowBounds::Windowed(b), did)
    } else {
        let wb = match place {
            Some((r, maximized)) => {
                let b = Bounds::new(point(px(r.x + offset), px(r.y + offset)), size(px(r.w), px(r.h)));
                if maximized && offset == 0. { WindowBounds::Maximized(b) } else { WindowBounds::Windowed(b) }
            }
            None => WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(state::DEFAULT_WIDTH), px(state::DEFAULT_HEIGHT)),
                cx,
            )),
        };
        (wb, None)
    };
    // gpui-kit's title bar draws the caption itself (in the palette's colours) and moves the window
    let base = TitleBar::window_options();
    let options = WindowOptions {
        window_bounds: Some(window_bounds),
        display_id,
        window_min_size: Some(size(px(state::MIN_WIDTH), px(state::MIN_HEIGHT))),
        titlebar: base.titlebar.map(|t| TitlebarOptions { title: Some("inalterm".into()), ..t }),
        window_background: inal_ui::Theme::get(cx).look.material,
        ..base
    };
    // (gpui-kit 1.0 opens a window through a task that ends a tick later: nothing here needs the window itself, only its failure)
    let opening = gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| app::Workspace::new(start, saved, window, cx)));
    cx.spawn(async move |_| {
        if let Err(e) = opening.await {
            log::error!("could not open a window: {e}");
        }
    })
    .detach();
}

/// Makes the drop-down window, hidden: quake.rs places and shows it.
#[cfg(windows)]
pub fn open_quake_window(start: app::Start, cx: &mut App) -> Task<anyhow::Result<AnyWindowHandle>> {
    let options = WindowOptions {
        titlebar: Some(TitlebarOptions { title: Some("inalterm".into()), appears_transparent: true, ..Default::default() }),
        kind: WindowKind::PopUp,
        show: false,
        is_movable: false,
        is_resizable: false,
        window_background: inal_ui::Theme::get(cx).look.material,
        ..Default::default()
    };
    let opening = gpui_kit::open_window(options, cx, |window, cx| cx.new(|cx| app::Workspace::new(start, state::State::load(), window, cx)));
    cx.spawn(async move |_| opening.await.map(|(handle, _)| handle))
}
