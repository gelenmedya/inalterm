//! The app's views wrapped as pane items, and how a terminal is saved in a layout.

use std::path::{Path, PathBuf};

use gpui_kit::*;
use tyrus_panes::{PaneItem, TabBadge};
use tyrus_term::{Activity, TerminalView};
use tyrus_tree::{DraggedPath, ShellKind, quote_path};
use tyrus_ui::Theme;
use tyrus_ui::wsl::linux_path;

use crate::shells;

/// A terminal in a pane: the terminal view inside a host that takes paths dropped on it (from the file tree or from
/// File Explorer) and types them, quoted for the terminal's shell.
pub struct TermHost {
    pub term: Entity<TerminalView>,
    /// The file an editor was started with (`None`: a shell).
    pub file: Option<PathBuf>,
}

impl TermHost {
    fn insert(&self, paths: &[PathBuf], window: &mut Window, cx: &mut App) {
        let text = typed_paths(&self.term, paths, cx);
        self.term.update(cx, |t, cx| t.send_text(&text, cx));
        let handle = self.term.read(cx).focus_handle(cx);
        handle.focus(window, cx);
    }
}

/// Paths as a shell takes them: each quoted for the terminal's shell, a space after each.
pub fn typed_paths(term: &Entity<TerminalView>, paths: &[PathBuf], cx: &App) -> String {
    let shell = term.read(cx).shell();
    let wsl = shell.is_some_and(|s| s.id.starts_with("wsl"));
    let kind = shell.map(|s| ShellKind::from_program(&s.program.to_string_lossy())).unwrap_or(ShellKind::Pwsh);
    let mut out = String::new();
    for p in paths {
        let q = if wsl { quote_path(Path::new(&linux_path(p)), ShellKind::Posix) } else { quote_path(p, kind) };
        out.push_str(&q);
        out.push(' ');
    }
    out
}

impl Render for TermHost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let accent = Theme::get(cx).palette().accent;
        let ring = move |s: StyleRefinement| s.border_2().border_color(Hsla { a: 0.55, ..accent }).bg(Hsla { a: 0.06, ..accent });
        div()
            .id("term-host")
            .size_full()
            .relative()
            .child(self.term.clone())
            // a ring over the terminal while a path is held above it
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .drag_over::<DraggedPath>(move |s, _, _, _| ring(s))
                    .drag_over::<ExternalPaths>(move |s, _, _, _| ring(s))
                    .on_drop(cx.listener(|this, d: &DraggedPath, window, cx| this.insert(std::slice::from_ref(&d.0), window, cx)))
                    .on_drop(cx.listener(|this, d: &ExternalPaths, window, cx| this.insert(d.paths(), window, cx))),
            )
    }
}

pub struct TerminalItem {
    pub host: Entity<TermHost>,
}

impl TerminalItem {
    pub fn term<'a>(&self, cx: &'a App) -> &'a Entity<TerminalView> {
        &self.host.read(cx).term
    }
}

impl PaneItem for TerminalItem {
    fn view(&self) -> AnyView {
        self.host.clone().into()
    }

    fn badge(&self, cx: &App) -> Option<TabBadge> {
        Some(match self.term(cx).read(cx).activity()? {
            Activity::Working(p) => TabBadge::Working(p),
            Activity::Waiting => TabBadge::Waiting,
            Activity::Done { fade } => TabBadge::Done(fade),
            Activity::Error { fade } => TabBadge::Error(fade),
            Activity::Attention { since } => TabBadge::Attention(since),
        })
    }

    fn title(&self, cx: &App) -> SharedString {
        self.term(cx).read(cx).title()
    }

    fn icon(&self, cx: &App) -> Option<SharedString> {
        if self.host.read(cx).file.is_some() {
            return Some(tyrus_ui::icons::IconName::SquarePen.path());
        }
        let icon = self.term(cx).read(cx).shell().map(shells::icon_of).unwrap_or(tyrus_ui::icons::names::TERMINAL);
        Some(icon.path())
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.term(cx).read(cx).focus_handle(cx)
    }

    fn can_close(&self, cx: &App) -> bool {
        // Remote daemon terminals route explicit tab closes through `CloseRequested` so the app tells the daemon to
        // terminate that shell (while window detach leaves it alive).
        !self.term(cx).read(cx).is_remote()
    }

    fn persist_id(&self, cx: &App) -> Option<String> {
        // an editor is not started again with the window
        if self.host.read(cx).file.is_some() {
            return None;
        }
        let t = self.term(cx).read(cx);
        Some(terminal_key(t.shell().map(|s| s.id.as_str()).unwrap_or(""), t.cwd().as_deref()))
    }
}

/// A terminal as saved in a layout: "terminal|<shell id>|<folder>" (a Windows path never holds '|').
pub fn terminal_key(shell: &str, cwd: Option<&Path>) -> String {
    format!("terminal|{shell}|{}", cwd.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default())
}

/// What a saved layout key is.
#[derive(Debug, PartialEq)]
pub enum Saved {
    Terminal { shell: String, cwd: Option<PathBuf> },
    DaemonTerminal { id: u32 },
    Settings,
    Extensions,
}

pub fn parse_key(key: &str) -> Option<Saved> {
    match key {
        "settings" => return Some(Saved::Settings),
        "extensions" => return Some(Saved::Extensions),
        _ => {}
    }
    if let Some(rest) = key.strip_prefix("daemon|") {
        let id = rest.parse::<u32>().ok()?;
        return Some(Saved::DaemonTerminal { id });
    }
    let mut parts = key.splitn(3, '|');
    (parts.next()? == "terminal").then_some(())?;
    let shell = parts.next().unwrap_or("").to_string();
    let cwd = parts.next().filter(|c| !c.is_empty()).map(PathBuf::from);
    Some(Saved::Terminal { shell, cwd })
}

/// A page (settings, extensions) shown in a tab.
pub struct PageItem<V: Render + Focusable> {
    pub view: Entity<V>,
    pub title: SharedString,
    pub icon: SharedString,
    pub key: &'static str,
}

impl<V: Render + Focusable> PaneItem for PageItem<V> {
    fn view(&self) -> AnyView {
        self.view.clone().into()
    }

    fn title(&self, _: &App) -> SharedString {
        self.title.clone()
    }

    fn icon(&self, _: &App) -> Option<SharedString> {
        Some(self.icon.clone())
    }

    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.read(cx).focus_handle(cx)
    }

    fn persist_id(&self, _: &App) -> Option<String> {
        Some(self.key.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::{Saved, parse_key, terminal_key};
    use std::path::{Path, PathBuf};

    #[test]
    fn keys_round_trip() {
        let k = terminal_key("wsl:Ubuntu", Some(Path::new(r"C:\a b\c")));
        assert_eq!(parse_key(&k), Some(Saved::Terminal { shell: "wsl:Ubuntu".into(), cwd: Some(PathBuf::from(r"C:\a b\c")) }));
        assert_eq!(parse_key(&terminal_key("", None)), Some(Saved::Terminal { shell: String::new(), cwd: None }));
        assert_eq!(parse_key("settings"), Some(Saved::Settings));
        assert_eq!(parse_key("daemon|42"), Some(Saved::DaemonTerminal { id: 42 }));
        assert_eq!(parse_key("daemon|notanumber"), None);
        assert_eq!(parse_key("nonsense"), None);
    }
}
