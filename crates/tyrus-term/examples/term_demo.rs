//! One terminal in a window, for trying the engine and the view without the app:
//! `cargo run -p tyrus-term --example term_demo`.

use gpui_kit::*;
use tyrus_term::{SpawnOptions, TerminalView};
use tyrus_ui::Theme;
use tyrus_ui::look;

struct Demo {
    term: Entity<TerminalView>,
}

impl Render for Demo {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.term.clone())
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let first = look::watch::read_now(None);
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        tyrus_ui::theme::init(&first, look::is_dark(cx.window_appearance()), cx);
        let c = Some(tyrus_term::KEY_CONTEXT);
        cx.bind_keys([
            KeyBinding::new("ctrl-shift-c", tyrus_term::actions::Copy, c),
            KeyBinding::new("ctrl-v", tyrus_term::actions::Paste, c),
            KeyBinding::new("ctrl-shift-f", tyrus_term::actions::Find, c),
        ]);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(980.), px(620.)), cx))),
            window_background: Theme::get(cx).material(),
            ..Default::default()
        };
        let opened = gpui_kit::open_window(options, cx, |window, cx| {
            let term = cx.new(|cx| TerminalView::new(SpawnOptions::default(), window, cx));
            term.focus_handle(cx).focus(window, cx);
            cx.new(|_| Demo { term })
        });
        if let Err(e) = opened {
            eprintln!("no window: {e}");
        }
        cx.activate(true);
    });
}
