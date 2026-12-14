//! Opening a file in a terminal editor, in a terminal of its own: vim, nvim, nano, micro or whatever the user set.
//!
//! A file inside WSL, and any file while the terminal in use is a WSL one, opens in Linux; the rest in Windows. In Linux
//! the editor is looked for inside the user's login shell, so the `PATH` and `$EDITOR` set in its files count.

use std::path::{Path, PathBuf};

use tyrus_ui::wsl;

use crate::shells::{ShellProfile, pick_shell};

/// A program run in place of a shell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command {
    pub program: String,
    pub args: Vec<String>,
}

/// Looked for in this order when neither the settings nor `$VISUAL` / `$EDITOR` name one.
const EDITORS: [&str; 4] = ["nvim", "vim", "micro", "nano"];

/// Starts the user's shell the way a terminal does, so its files set PATH and EDITOR, and runs `PICK` in it. The
/// values travel as variables: nothing of the file's name is read as shell text.
/// Arguments: the script, the file, the editor from the settings, the message for "none found".
const LOGIN: &str = r#"export TYRUS_PICK="$1" TYRUS_FILE="$2" TYRUS_EDITOR="$3" TYRUS_NONE="$4" TYRUS_ZDOTDIR="$ZDOTDIR"; exec "${SHELL:-/bin/sh}" -l -i -c 'exec /bin/sh -c "$TYRUS_PICK"'"#;

/// The first editor that is there opens the file; with none, the message and a shell to install one from. (That shell
/// is not exec'd: with the process id of the one before it, what both start by that id gets in each other's way, as
/// powerlevel10k's gitstatus does.)
const PICK: &str = r#"file=$TYRUS_FILE none=$TYRUS_NONE zdotdir=$TYRUS_ZDOTDIR first=$TYRUS_EDITOR
unset TYRUS_PICK TYRUS_FILE TYRUS_EDITOR TYRUS_NONE TYRUS_ZDOTDIR
for e in "$first" "$VISUAL" "$EDITOR" nvim vim micro nano vi; do
  [ -n "$e" ] || continue
  command -v "${e%% *}" >/dev/null 2>&1 || continue
  exec /bin/sh -c "$e \"\$1\"" sh "$file"
done
printf '%s\n\n' "$none"
[ -z "$zdotdir" ] || export ZDOTDIR="$zdotdir"
"${SHELL:-/bin/sh}" -l"#;

/// What opens `file`, and the shell the terminal counts as (for a split, for paths typed into it). `shell`: the one in
/// use. `setting`: the editor from the settings, "" for automatic. `none`: what to say when there is no editor (WSL).
/// `None` when Windows has no terminal editor.
pub fn editor_command(file: &Path, cwd: &Path, shell: Option<&ShellProfile>, setting: &str, none: &str) -> Option<(ShellProfile, Command)> {
    let in_wsl = match wsl::split(file) {
        Some((distro, _)) => pick_shell(&format!("wsl:{distro}")).filter(|s| s.id.starts_with("wsl")),
        None => shell.filter(|s| s.id == "wsl" || s.id.starts_with("wsl:")).cloned(),
    };
    if let Some(profile) = in_wsl {
        let cmd = linux_command(&profile, file, cwd, setting, none);
        return Some((profile, cmd));
    }
    let (program, mut args) = find_editor(setting)?;
    args.push(file.to_string_lossy().into_owned());
    let profile = shell.cloned().or_else(|| pick_shell(""))?;
    Some((profile, Command { program: program.to_string_lossy().into_owned(), args }))
}

fn linux_command(profile: &ShellProfile, file: &Path, cwd: &Path, setting: &str, none: &str) -> Command {
    let mut args = profile.args.clone();
    args.extend(["--cd".into(), wsl::linux_path(cwd), "--exec".into(), "/bin/sh".into(), "-c".into(), LOGIN.into(), "sh".into()]);
    args.extend([PICK.into(), wsl::linux_path(file), setting.trim().into(), none.into()]);
    Command { program: profile.program.to_string_lossy().into_owned(), args }
}

/// The first terminal editor on this machine: the settings', `$VISUAL`, `$EDITOR`, the known ones, then the one Windows
/// comes with.
fn find_editor(setting: &str) -> Option<(PathBuf, Vec<String>)> {
    // the PATH as it is now: an editor installed while Tyrus runs is found
    let vars = crate::env::child_env(user_environment(), std::env::vars_os(), &[]);
    let var = |name: &str| vars.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone());
    let mut dirs: Vec<PathBuf> = var("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    for base in ["ProgramFiles", "LOCALAPPDATA"] {
        // Git for Windows brings vim and nano without putting them on PATH
        if let Some(b) = var(base) {
            let b = PathBuf::from(b);
            dirs.push(if base == "LOCALAPPDATA" { b.join(r"Programs\Git\usr\bin") } else { b.join(r"Git\usr\bin") });
        }
    }
    let own = [Some(setting.to_string()), var("VISUAL").map(|v| v.to_string_lossy().into_owned()), var("EDITOR").map(|v| v.to_string_lossy().into_owned())];
    own.iter()
        .flatten()
        .map(|s| split_command(s))
        .chain(EDITORS.iter().chain(&["edit"]).map(|e| vec![e.to_string()]))
        .find_map(|words| {
            let (name, args) = words.split_first()?;
            find_program(name, &dirs).map(|p| (p, args.to_vec()))
        })
}

#[cfg(windows)]
fn user_environment() -> Option<Vec<(std::ffi::OsString, std::ffi::OsString)>> {
    crate::env::user_environment()
}

#[cfg(not(windows))]
fn user_environment() -> Option<Vec<(std::ffi::OsString, std::ffi::OsString)>> {
    None
}

/// `name` as a full path, or looked up in `dirs`. Only real programs: a `.cmd` would go through cmd.exe, which reads
/// file names as commands.
fn find_program(name: &str, dirs: &[PathBuf]) -> Option<PathBuf> {
    let lower = name.to_ascii_lowercase();
    let file = if cfg!(windows) && !lower.ends_with(".exe") && !lower.ends_with(".com") { format!("{name}.exe") } else { name.to_string() };
    if Path::new(&file).is_absolute() {
        return Path::new(&file).is_file().then(|| PathBuf::from(file));
    }
    dirs.iter().filter(|d| d.is_absolute()).map(|d| d.join(&file)).find(|p| p.is_file())
}

/// `"C:\Program Files\x.exe" --wait` into words: double quotes hold spaces together.
fn split_command(s: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut quoted, mut any) = (false, false);
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    words.push(std::mem::take(&mut word));
                    any = false;
                }
            }
            c => {
                word.push(c);
                any = true;
            }
        }
    }
    if any {
        words.push(word);
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    fn arch() -> ShellProfile {
        ShellProfile {
            id: "wsl:Arch".into(),
            name: "Arch".into(),
            program: PathBuf::from("wsl.exe"),
            args: vec!["-d".into(), "Arch".into()],
            icon: None,
        }
    }

    #[test]
    fn words_of_a_command() {
        assert_eq!(split_command("nvim"), ["nvim"]);
        assert_eq!(split_command(r#" "C:\Program Files\e.exe"  --wait "a b" "#), [r"C:\Program Files\e.exe", "--wait", "a b"]);
        assert!(split_command("  ").is_empty());
    }

    #[test]
    fn a_wsl_terminal_edits_in_linux() {
        let (shell, cmd) = editor_command(Path::new(r"C:\a b\$(x).js"), Path::new(r"C:\a b"), Some(&arch()), " micro ", "none").unwrap();
        assert_eq!(shell.id, "wsl:Arch");
        assert_eq!(cmd.args[..6], ["-d", "Arch", "--cd", "/mnt/c/a b", "--exec", "/bin/sh"]);
        // the name is an argument of its own, never part of a script
        assert_eq!(cmd.args[cmd.args.len() - 3..], ["/mnt/c/a b/$(x).js", "micro", "none"]);
        assert!(!cmd.args.iter().any(|a| a.contains("$(x)") && a.contains("exec")));
    }

    #[cfg(windows)]
    #[test]
    fn a_program_is_found_by_name_or_path() {
        let sys = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let cmd = sys.join("cmd.exe");
        assert_eq!(find_program("cmd", &[PathBuf::from("relative"), sys.clone()]), Some(cmd.clone()));
        assert_eq!(find_program(&cmd.to_string_lossy(), &[]), Some(cmd));
        assert_eq!(find_program("no-such-editor", &[sys]), None);
    }
}
