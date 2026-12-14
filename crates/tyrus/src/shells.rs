//! The shells found on this machine, for the new-tab menu, the palette and the settings page. Found once on a
//! background thread at start (asking wsl.exe for its distributions can take a moment), so nothing waits on it.

use gpui_kit::*;
use tyrus_term::ShellProfile;
use tyrus_ui::icons::IconName;

#[derive(Default)]
pub struct Shells {
    pub list: Vec<ShellProfile>,
    pub ready: bool,
}

impl Global for Shells {}

pub fn init(cx: &mut App) {
    cx.set_global(Shells::default());
    let task = cx.background_executor().spawn(async { tyrus_term::detect_shells() });
    cx.spawn(async move |cx| {
        let list = task.await;
        cx.update(|cx| {
            log::info!("shells: {}", list.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(", "));
            cx.set_global(Shells { list, ready: true });
            cx.refresh_windows();
        });
    })
    .detach();
}

pub fn list(cx: &App) -> &[ShellProfile] {
    cx.try_global::<Shells>().map(|s| s.list.as_slice()).unwrap_or_default()
}

/// The shell that a new tab starts: the one the settings name, else the first one found.
pub fn default_id(cx: &App) -> String {
    let id = tyrus_ui::Settings::get(cx).default_shell.clone();
    if !id.is_empty() {
        return id;
    }
    list(cx).first().map(|s| s.id.clone()).unwrap_or_default()
}

/// An icon for a shell, from its `icon` hint.
pub fn icon_of(shell: &ShellProfile) -> IconName {
    match shell.icon.as_deref() {
        Some("powershell") => IconName::ChevronsRight,
        Some("cmd") => IconName::SquareTerminal,
        Some("git") => IconName::GitBranch,
        Some("linux") => IconName::Server,
        _ => IconName::Terminal,
    }
}
