//! The file tree alone in a window, for trying it out: `cargo run -p tyrus-tree --example tree [folder]`.

use std::path::PathBuf;

use gpui_kit::*;
use tyrus_tree::{FileTree, FileTreeEvent};
use tyrus_ui::look;

struct Host {
    tree: Entity<FileTree>,
    _sub: Subscription,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *tyrus_ui::Theme::get(cx).palette();
        div().size_full().bg(p.sidebar_bg).text_color(p.text).child(self.tree.clone())
    }
}

fn main() {
    let root = std::env::args().nth(1).map(PathBuf::from).unwrap_or_else(|| std::env::current_dir().unwrap());
    let first = look::watch::read_now(None);
    tyrus_ui::i18n::init(Some(&first.settings.language), None);
    gpui_kit::application().with_assets(gpui_kit::assets::AllAssets).run(move |cx| {
        gpui_kit::init(cx);
        tyrus_ui::theme::init(&first, look::is_dark(cx.window_appearance()), cx);
        let bounds = Bounds::centered(None, size(px(320.), px(720.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_background: tyrus_ui::Theme::get(cx).look.material,
            ..Default::default()
        };
        gpui_kit::open_window(options, cx, |window, cx| {
            let tree = cx.new(|cx| FileTree::new(root, window, cx));
            cx.new(|cx| {
                let sub = cx.subscribe(&tree, |_, _, e: &FileTreeEvent, _| println!("{e:?}"));
                Host { tree, _sub: sub }
            })
        })
        .unwrap();
        cx.on_window_closed(|cx, _| cx.quit()).detach();
    });
}
