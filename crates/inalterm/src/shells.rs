//! The shells found on this machine plus user-defined `[[shells]]` from `settings.toml`, for the new-tab menu, the
//! palette and the settings page. Machine shells are found once on a background thread at start (asking wsl.exe for
//! its distributions can take a moment), so nothing waits on it.

use std::path::PathBuf;

use gpui_kit::*;
use inal_term::ShellProfile;
use inal_ui::icons::IconName;
use inal_ui::settings::CustomShell;

#[derive(Default)]
pub struct Shells {
    detected: Vec<ShellProfile>,
    pub list: Vec<ShellProfile>,
    pub ready: bool,
}

impl Global for Shells {}

fn slug(text: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_end_matches('-').to_string()
}

fn build_custom(custom: &[CustomShell]) -> Vec<ShellProfile> {
    let mut out = Vec::new();
    for (i, c) in custom.iter().enumerate() {
        let program = c.program.trim();
        if program.is_empty() {
            continue;
        }
        let path = PathBuf::from(program);
        let name = if c.name.trim().is_empty() {
            path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| program.to_string())
        } else {
            c.name.trim().to_string()
        };
        let base = slug(&name);
        let base_id = if base.is_empty() { format!("custom:{i}") } else { format!("custom:{base}") };
        let id = if out.iter().any(|p: &ShellProfile| p.id == base_id) { format!("{base_id}-{i}") } else { base_id };
        let cwd = (!c.cwd.trim().is_empty()).then(|| PathBuf::from(c.cwd.trim()));
        let icon = (!c.icon.trim().is_empty()).then(|| c.icon.trim().to_ascii_lowercase()).or_else(|| Some("shell".into()));
        out.push(ShellProfile { id, name, program: path, args: c.args.clone(), icon, cwd });
    }
    out
}

fn rebuild(cx: &mut App) {
    let custom = build_custom(&inal_ui::Settings::get(cx).shells);
    let detected = cx.try_global::<Shells>().map(|s| s.detected.clone()).unwrap_or_default();
    let ready = cx.try_global::<Shells>().is_some_and(|s| s.ready);
    let mut list = detected.clone();
    list.extend(custom);
    cx.set_global(Shells { detected, list, ready });
}

pub fn init(cx: &mut App) {
    cx.set_global(Shells::default());
    rebuild(cx);
    cx.observe_global::<inal_ui::Settings>(|cx| {
        rebuild(cx);
        cx.refresh_windows();
    })
    .detach();
    let task = cx.background_executor().spawn(async { inal_term::detect_shells() });
    cx.spawn(async move |cx| {
        let detected = task.await;
        cx.update(|cx| {
            log::info!("shells: {}", detected.iter().map(|s| s.id.as_str()).collect::<Vec<_>>().join(", "));
            let custom = build_custom(&inal_ui::Settings::get(cx).shells);
            let mut list = detected.clone();
            list.extend(custom);
            cx.set_global(Shells { detected, list, ready: true });
            cx.refresh_windows();
        });
    })
    .detach();
}

pub fn list(cx: &App) -> &[ShellProfile] {
    cx.try_global::<Shells>().map(|s| s.list.as_slice()).unwrap_or_default()
}

/// Finds a shell by id in detected + custom profiles.
pub fn find(id: &str, cx: &App) -> Option<ShellProfile> {
    if id.is_empty() {
        return None;
    }
    list(cx).iter().find(|s| s.id == id).cloned()
}

/// The shell that a new tab starts: the one the settings name, else the first one found.
pub fn default_id(cx: &App) -> String {
    let id = inal_ui::Settings::get(cx).default_shell.clone();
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

#[cfg(test)]
mod tests {
    use super::{CustomShell, PathBuf, build_custom};

    #[test]
    fn custom_profiles_get_unique_ids() {
        let profiles = build_custom(&[
            CustomShell { name: "Dev Shell".into(), program: "nu".into(), args: vec!["-l".into()], cwd: r"C:\work".into(), icon: "git".into() },
            CustomShell { name: "Dev Shell".into(), program: "bash".into(), ..Default::default() },
        ]);
        assert_eq!(profiles.len(), 2);
        assert_eq!(profiles[0].id, "custom:dev-shell");
        assert_eq!(profiles[0].cwd, Some(PathBuf::from(r"C:\work")));
        assert_eq!(profiles[1].id, "custom:dev-shell-1");
    }
}
