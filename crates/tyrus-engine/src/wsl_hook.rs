//! Makes shells inside WSL report their folder, so the file tree and new tabs follow them.
//!
//! wsl.exe passes the variables named in `WSLENV` on to Linux, so the hook is set on every shell Tyrus starts: it works
//! in a WSL tab and also when `wsl` is typed in PowerShell.
//!
//! - bash runs `PROMPT_COMMAND` before each prompt.
//! - zsh reads `$ZDOTDIR/.zshenv` first. Ours puts `ZDOTDIR` back, reads the user's own file and adds the hook; the rest
//!   of the user's files are then read from where they always are.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Prints the folder (OSC 9;9) the way Windows can open it: `/mnt/c/x` as it is (see `osc::normalize`), a Linux folder
/// as `//wsl.localhost/<distribution>/...`. Outside WSL (Git Bash) the folder is printed as the shell has it.
pub const REPORT: &str = r#"case "$PWD" in /mnt/[a-z]|/mnt/[a-z]/*) printf '\033]9;9;%s\033\\' "$PWD";; *) printf '\033]9;9;%s\033\\' "${WSL_DISTRO_NAME:+//wsl.localhost/$WSL_DISTRO_NAME}$PWD";; esac"#;

/// Once-guarded POSIX snippet that exposes `tyrus-ctl` on `$PATH` inside WSL (delegating to `$TYRUS_CTL`) so both
/// interactive commands and child AI agents/MCP processes can run `tyrus-ctl` directly without knowing its Windows path.
/// Skipped if a native `tyrus-ctl` is already on `$PATH`.
pub const CTL_SHIM: &str = r#"if [ -n "${TYRUS_CTL:-}" ] && ! command -v tyrus-ctl >/dev/null 2>&1; then __tb="${XDG_RUNTIME_DIR:-/tmp}/tyrus-bin-$(id -u)"; mkdir -p "$__tb" 2>/dev/null && printf '#!/bin/sh\nexec "${TYRUS_CTL:?}" "$@"\n' > "$__tb/tyrus-ctl" && chmod +x "$__tb/tyrus-ctl" 2>/dev/null && export PATH="$__tb:$PATH"; fi"#;

fn zshenv() -> String {
    format!(
        "# Written by Tyrus: reports the folder to the terminal and exposes tyrus-ctl on PATH, then leaves zsh to your own files.\n\
         unset ZDOTDIR\n\
         [[ -f ~/.zshenv ]] && source ~/.zshenv\n\
         {CTL_SHIM}\n\
         if [[ -o interactive ]]; then\n\
         \x20 __tyrus_report_cwd() {{ {REPORT} }}\n\
         \x20 typeset -ga precmd_functions\n\
         \x20 precmd_functions+=(__tyrus_report_cwd)\n\
         fi\n"
    )
}

/// The folder with our `.zshenv`, written once per run when it is not there as it should be.
fn zdotdir() -> Option<&'static Path> {
    static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = tyrus_proto::paths::data_dir().join("shell").join("zsh");
        let file = dir.join(".zshenv");
        let text = zshenv();
        if std::fs::read_to_string(&file).is_ok_and(|t| t == text) {
            return Some(dir);
        }
        match tyrus_proto::paths::write_atomic(&file, text.as_bytes()) {
            Ok(()) => Some(dir),
            Err(e) => {
                log::warn!("the zsh hook could not be written: {e}");
                None
            }
        }
    })
    .as_deref()
}

/// The variables that carry the hook. `prompt_command`: what the launch already set for bash (Git Bash), kept.
pub fn env(prompt_command: bool) -> Vec<(String, String)> {
    build(zdotdir(), std::env::var("WSLENV").ok().as_deref(), prompt_command)
}

fn build(zdotdir: Option<&Path>, wslenv: Option<&str>, prompt_command: bool) -> Vec<(String, String)> {
    let mut out = Vec::new();
    // /u: only on the way into WSL; /p: a path, translated
    let mut pass: Vec<String> = wslenv.unwrap_or_default().split(':').filter(|v| !v.is_empty()).map(String::from).collect();
    if !prompt_command {
        out.push(("PROMPT_COMMAND".to_string(), format!("{CTL_SHIM}; {REPORT}")));
    }
    pass.push("PROMPT_COMMAND/u".into());
    if let Some(dir) = zdotdir {
        out.push(("ZDOTDIR".into(), dir.to_string_lossy().into_owned()));
        pass.push("ZDOTDIR/pu".into());
    }
    // Forward Tyrus terminal identity & IPC metadata into WSL shells
    for entry in ["TYRUS_ID/u", "TYRUS_SESSION/u", "TYRUS_CTL/pu", "TYRUS_META/pu"] {
        if !pass.iter().any(|p| p == entry) {
            pass.push(entry.into());
        }
    }
    out.push(("WSLENV".into(), pass.join(":")));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_users_wslenv_is_kept() {
        let env = build(Some(Path::new(r"C:\d\zsh")), Some("GOPATH/l::X"), false);
        assert!(env.contains(&("ZDOTDIR".into(), r"C:\d\zsh".into())));
        assert!(env.contains(&("WSLENV".into(), "GOPATH/l:X:PROMPT_COMMAND/u:ZDOTDIR/pu:TYRUS_ID/u:TYRUS_SESSION/u:TYRUS_CTL/pu:TYRUS_META/pu".into())));
        assert!(env.iter().any(|(k, _)| k == "PROMPT_COMMAND"));
        let env = build(None, None, true);
        assert_eq!(env, vec![("WSLENV".to_string(), "PROMPT_COMMAND/u:TYRUS_ID/u:TYRUS_SESSION/u:TYRUS_CTL/pu:TYRUS_META/pu".to_string())]);
    }

    #[cfg(windows)]
    #[test]
    fn what_the_hook_prints_is_a_folder() {
        use crate::osc::parse_cwd_osc;
        assert_eq!(
            parse_cwd_osc("9;9;//wsl.localhost/Arch/home/me/a b"),
            Some(PathBuf::from(r"\\wsl.localhost\Arch\home\me\a b"))
        );
        assert_eq!(parse_cwd_osc("9;9;/mnt/c/Users"), Some(PathBuf::from(r"C:\Users")));
    }
}
