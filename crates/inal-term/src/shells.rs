//! The shells a terminal can start, found on this machine.

use std::path::PathBuf;
#[cfg(not(windows))]
use std::path::Path;

/// A shell a terminal can start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellProfile {
    /// Stable id, stored in settings ("pwsh", "powershell", "cmd", "git-bash", "nu", "wsl" or
    /// "wsl:<distribution>", "bash", "zsh").
    pub id: String,
    /// What the UI shows ("PowerShell 7").
    pub name: String,
    pub program: PathBuf,
    pub args: Vec<String>,
    /// A hint for the icon: "powershell", "cmd", "git", "linux" or "shell".
    pub icon: Option<String>,
    /// Optional default starting folder for custom shell profiles.
    pub cwd: Option<PathBuf>,
}

impl ShellProfile {
    fn new(id: &str, name: &str, program: PathBuf, args: &[&str], icon: &str) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            program,
            args: args.iter().map(|a| a.to_string()).collect(),
            icon: Some(icon.into()),
            cwd: None,
        }
    }
}

/// A program on PATH.
// (the shell list is found this way on Windows only)
#[cfg_attr(not(windows), allow(dead_code))]
fn on_path(exe: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(exe)).find(|p| p.is_file())
}

#[cfg_attr(not(windows), allow(dead_code))]
fn first_file(candidates: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    candidates.into_iter().find(|p| p.is_file())
}

/// The shells found here, best first: the first one is the default when the settings name none.
#[cfg(windows)]
pub fn detect_shells() -> Vec<ShellProfile> {
    detect(true)
}

/// The shells found here; `wsl` lists the WSL distributions too (that asks wsl.exe, which can take a while the first
/// time, so starting a terminal never does it unless a WSL shell was asked for).
#[cfg(windows)]
fn detect(wsl_distributions: bool) -> Vec<ShellProfile> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let sysroot = env("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let system32 = sysroot.join("System32");
    let program_files: Vec<PathBuf> = ["ProgramFiles", "ProgramW6432", "ProgramFiles(x86)"]
        .iter()
        .filter_map(|k| env(k))
        .chain(env("LOCALAPPDATA").map(|l| l.join("Programs")))
        .collect();
    let mut out = Vec::new();
    let pwsh = on_path("pwsh.exe").or_else(|| {
        // the MSI installs (stable and preview), with the usual folder when the environment has no ProgramFiles,
        // `dotnet tool install --global PowerShell`, and the Microsoft Store's alias (a link that only starts it)
        let home = env("USERPROFILE");
        let store = env("LOCALAPPDATA").map(|l| l.join(r"Microsoft\WindowsApps\pwsh.exe"));
        first_file(
            program_files
                .iter()
                .chain(std::iter::once(&PathBuf::from(r"C:\Program Files")))
                .flat_map(|p| [p.join(r"PowerShell\7\pwsh.exe"), p.join(r"PowerShell\7-preview\pwsh.exe")])
                .chain(home.map(|h| h.join(r".dotnet\tools\pwsh.exe"))),
        )
        .or_else(|| store.filter(|p| std::fs::symlink_metadata(p).is_ok()))
    });
    if let Some(p) = pwsh {
        out.push(ShellProfile::new("pwsh", "PowerShell", p, &["-NoLogo"], "powershell"));
    }
    let winps = system32.join(r"WindowsPowerShell\v1.0\powershell.exe");
    if winps.is_file() {
        out.push(ShellProfile::new("powershell", "Windows PowerShell", winps, &["-NoLogo"], "powershell"));
    }
    let cmd = env("ComSpec").filter(|p| p.is_file()).unwrap_or_else(|| system32.join("cmd.exe"));
    if cmd.is_file() {
        out.push(ShellProfile::new("cmd", "Command Prompt", cmd, &[], "cmd"));
    }
    let git_bash = first_file(program_files.iter().map(|p| p.join(r"Git\bin\bash.exe")));
    if let Some(p) = git_bash {
        out.push(ShellProfile::new("git-bash", "Git Bash", p, &["--login", "-i"], "git"));
    }
    let nu = on_path("nu.exe").or_else(|| first_file(program_files.iter().map(|p| p.join(r"nu\bin\nu.exe"))));
    if let Some(p) = nu {
        out.push(ShellProfile::new("nu", "Nushell", p, &[], "shell"));
    }
    let wsl = system32.join("wsl.exe");
    if wsl.is_file() {
        let distros = if wsl_distributions { wsl_distros() } else { Vec::new() };
        if distros.is_empty() {
            out.push(ShellProfile::new("wsl", "WSL", wsl, &[], "linux"));
        } else {
            for d in distros {
                let mut p = ShellProfile::new(&format!("wsl:{d}"), &d, wsl.clone(), &["-d"], "linux");
                p.args.push(d);
                out.push(p);
            }
        }
    }
    out
}

#[cfg(not(windows))]
pub fn detect_shells() -> Vec<ShellProfile> {
    let mut out = Vec::new();
    if let Some(sh) = std::env::var_os("SHELL").map(PathBuf::from).filter(|p| p.is_file()) {
        let name = sh.file_name().and_then(|n| n.to_str()).unwrap_or("shell").to_string();
        out.push(ShellProfile::new(&name, &name, sh.clone(), &["-l"], "shell"));
    }
    for (id, p) in [("zsh", "/bin/zsh"), ("bash", "/bin/bash"), ("fish", "/usr/local/bin/fish")] {
        let p = Path::new(p);
        if p.is_file() && !out.iter().any(|s: &ShellProfile| s.program == p) {
            out.push(ShellProfile::new(id, id, p.to_path_buf(), &["-l"], "shell"));
        }
    }
    out
}

/// The WSL distributions (`wsl -l -q`), asked once per run: wsl.exe can take a while to answer.
#[cfg(windows)]
fn wsl_distros() -> Vec<String> {
    static DISTROS: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    DISTROS
        .get_or_init(|| {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let out = std::process::Command::new("wsl.exe")
                    .args(["-l", "-q"])
                    .creation_flags(CREATE_NO_WINDOW)
                    .stdin(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .output();
                let _ = tx.send(out);
            });
            match rx.recv_timeout(std::time::Duration::from_secs(3)) {
                Ok(Ok(out)) if out.status.success() => parse_wsl_list(&out.stdout),
                _ => Vec::new(),
            }
        })
        .clone()
}

/// `wsl -l -q` prints UTF-16 (little endian), one name a line; Docker's internal distributions are left out.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn parse_wsl_list(bytes: &[u8]) -> Vec<String> {
    let text = if bytes.len() >= 2 && bytes.len().is_multiple_of(2) && bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count() * 2 >= bytes.len() / 2 {
        let units: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    };
    text.lines()
        .map(|l| l.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}' || c == '\0').to_string())
        .filter(|l| !l.is_empty() && !l.starts_with("docker-desktop"))
        .collect()
}

/// The shell for an id from the settings, else the best one found.
///
/// Fast: a "wsl:<distribution>" id is made without asking wsl.exe, and no other id needs the WSL list.
#[cfg(windows)]
pub fn pick_shell(id: &str) -> Option<ShellProfile> {
    if let Some(distro) = id.strip_prefix("wsl:").filter(|d| !d.is_empty()) {
        let sysroot = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        let wsl = sysroot.join(r"System32\wsl.exe");
        if wsl.is_file() {
            let mut p = ShellProfile::new(id, distro, wsl, &["-d"], "linux");
            p.args.push(distro.to_string());
            return Some(p);
        }
    }
    let all = detect(false);
    if let Some(found) = all.iter().find(|s| s.id == id) {
        return Some(found.clone());
    }
    if let Some(own) = shell_from_program(id, &all) {
        return Some(own);
    }
    if !id.trim().is_empty() {
        log::warn!("default_shell `{id}` names no shell found here; starting the first one found");
    }
    all.into_iter().next()
}

/// A `default_shell` written as a program rather than an id: a full path (`C:\Program Files\PowerShell\7\pwsh.exe`)
/// or a name on PATH (`pwsh`, `pwsh.exe`). A program inalterm knows keeps that shell's id, so its folder hook still
/// applies; any other runs as it is.
#[cfg(windows)]
fn shell_from_program(setting: &str, found: &[ShellProfile]) -> Option<ShellProfile> {
    let text = setting.trim().trim_matches(|c| c == '"' || c == '\'');
    if text.is_empty() || text.starts_with("wsl:") {
        return None;
    }
    let given = PathBuf::from(text);
    let program = if given.components().count() > 1 || given.is_absolute() {
        Some(given).filter(|p| p.is_file())
    } else {
        let name = if given.extension().is_some() { text.to_string() } else { format!("{text}.exe") };
        on_path(&name)
    }?;
    let same = |a: &std::path::Path, b: &std::path::Path| a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy());
    if let Some(known) = found.iter().find(|s| same(&s.program, &program)) {
        return Some(known.clone());
    }
    let stem = program.file_stem()?.to_string_lossy().to_ascii_lowercase();
    let lower = program.to_string_lossy().to_ascii_lowercase();
    Some(match stem.as_str() {
        "pwsh" => ShellProfile::new("pwsh", "PowerShell", program, &["-NoLogo"], "powershell"),
        "powershell" => ShellProfile::new("powershell", "Windows PowerShell", program, &["-NoLogo"], "powershell"),
        "cmd" => ShellProfile::new("cmd", "Command Prompt", program, &[], "cmd"),
        "bash" if lower.contains(r"\git\") => ShellProfile::new("git-bash", "Git Bash", program, &["--login", "-i"], "git"),
        "nu" => ShellProfile::new("nu", "Nushell", program, &[], "shell"),
        "wsl" => ShellProfile::new("wsl", "WSL", program, &[], "linux"),
        _ => {
            let name = program.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            ShellProfile::new(text, &name, program, &[], "shell")
        }
    })
}

/// The shell for an id from the settings, else the best one found.
#[cfg(not(windows))]
pub fn pick_shell(id: &str) -> Option<ShellProfile> {
    let all = detect_shells();
    all.iter().find(|s| s.id == id).cloned().or_else(|| all.into_iter().next())
}

/// What actually runs for a profile: its program and arguments plus inalterm's environment and, where it can be done
/// cleanly, a hook that makes the shell report its folder after each command (so a new tab or split opens in the same
/// place and the tab shows it):
///
/// - PowerShell (pwsh and Windows PowerShell): `-NoExit -EncodedCommand <script>`. The script runs after the profile,
///   so it wraps whatever prompt the user has (oh-my-posh, starship): the wrapper prints OSC 9;9 with the folder before
///   the original prompt. Not done when the profile's own arguments already run a command.
/// - cmd: `PROMPT` gets `$e]9;9;$P$e\` in front (the user's own `PROMPT` is kept after it).
/// - Git Bash: `PROMPT_COMMAND` prints OSC 7; `CHERE_INVOKING=1` keeps the login shell in the start folder.
/// - WSL: `--cd <folder>` starts it in the folder; the environment does not reach Linux, so no hook.
/// - Nushell reports by itself (its `shell_integration` setting).
pub(crate) fn launch_command(profile: &ShellProfile, cwd: Option<&std::path::Path>) -> (String, Vec<String>, Vec<(String, String)>) {
    let program = profile.program.to_string_lossy().into_owned();
    let mut args = profile.args.clone();
    let mut env: Vec<(String, String)> = vec![
        ("TERM".into(), "xterm-256color".into()),
        ("COLORTERM".into(), "truecolor".into()),
        ("TERM_PROGRAM".into(), "inalterm".into()),
        ("TERM_PROGRAM_VERSION".into(), env!("CARGO_PKG_VERSION").into()),
    ];
    let runs_command = |args: &[String]| {
        args.iter().any(|a| {
            let a = a.to_ascii_lowercase();
            matches!(a.as_str(), "-command" | "-c" | "-file" | "-f" | "-encodedcommand" | "-ec" | "/c" | "/k")
        })
    };
    let id = profile.id.as_str();
    if (id == "pwsh" || id == "powershell") && !runs_command(&args) {
        args.push("-NoExit".into());
        args.push("-EncodedCommand".into());
        args.push(encode_ps(PS_HOOK));
    } else if id == "cmd" && !runs_command(&args) {
        let user = std::env::var("PROMPT").unwrap_or_else(|_| "$P$G".into());
        if !user.contains("]9;9;") {
            env.push(("PROMPT".into(), format!("$e]9;9;$P$e\\{user}")));
        }
    } else if id == "git-bash" {
        env.push(("CHERE_INVOKING".into(), "1".into()));
        let hook = r#"__it_ec=$?; printf '\033]133;D;%d\033\\\033]7;file://localhost%s\033\\\033]133;A\033\\' "$__it_ec" "$PWD""#;
        let joined = match std::env::var("PROMPT_COMMAND") {
            Ok(user) if !user.trim().is_empty() => format!("{hook}; {user}"),
            _ => hook.to_string(),
        };
        env.push(("PROMPT_COMMAND".into(), joined));
    } else if (id == "wsl" || id.starts_with("wsl:")) && !args.iter().any(|a| a == "--cd") {
        let cd_arg = match cwd {
            Some(dir) => wsl_cd_arg(dir),
            None => "~".to_string(),
        };
        args.push("--cd".into());
        args.push(cd_arg);
    }
    // Off Windows: zsh and bash report the folder with OSC 7 as well, so a new tab or split opens where this one is
    // (macOS' own zsh only does that for Terminal.app). fish and nushell report by themselves.
    #[cfg(not(windows))]
    unix_folder_hook(id, &mut env);
    (program, args, env)
}

/// Formats `dir` for `wsl.exe --cd`: UNC `\\wsl.localhost\<distro>\...` paths become their Linux path (`/home/...`)
/// so `wsl.exe --cd` starts right inside the Linux directory.
fn wsl_cd_arg(dir: &std::path::Path) -> String {
    let s = dir.to_string_lossy().replace('\\', "/");
    for prefix in ["//wsl.localhost/", "//wsl$/"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            return match rest.find('/') {
                Some(idx) => rest[idx..].to_string(),
                None => "/".to_string(),
            };
        }
    }
    dir.to_string_lossy().into_owned()
}

/// Installs OSC 7 (working directory), OSC 0 (active command title) and OSC 133 (prompt/command/exit-code) shell
/// integration into a WSL distribution's `~/.inalterm-shell-integration.sh` and hooks it from `~/.zshrc` and
/// `~/.bashrc` (idempotent). Feeds the installer via stdin (`sh -s`) so Windows/wsl.exe argument quoting never
/// touches any `$` or quote.
#[cfg(windows)]
pub fn install_wsl_integration(distro: Option<&str>) -> Result<String, String> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let b64 = base64(WSL_INTEGRATION_BODY.as_bytes());
    let script = format!(
        "set -e\n\
         printf '%s' '{b64}' | base64 -d > \"$HOME/.inalterm-shell-integration.sh\"\n\
         LINE='[ -f \"$HOME/.inalterm-shell-integration.sh\" ] && source \"$HOME/.inalterm-shell-integration.sh\" # inalterm'\n\
         for rc in \"$HOME/.zshrc\" \"$HOME/.bashrc\"; do\n\
           if [ -f \"$rc\" ]; then\n\
             if ! grep -q 'inalterm-shell-integration.sh' \"$rc\" 2>/dev/null; then\n\
               printf '\\n%s\\n' \"$LINE\" >> \"$rc\"\n\
             fi\n\
           fi\n\
         done\n"
    );
    let mut cmd = std::process::Command::new("wsl.exe");
    if let Some(d) = distro.filter(|d| !d.is_empty()) {
        cmd.args(["-d", d]);
    }
    let mut child = cmd
        .args(["--", "sh", "-s"])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("wsl.exe failed: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(script.as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| format!("wsl.exe failed: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() { format!("wsl.exe exited with {}", out.status) } else { err });
    }
    let label = distro.unwrap_or("WSL");
    Ok(format!("{label}: ~/.inalterm-shell-integration.sh"))
}

#[cfg(not(windows))]
pub fn install_wsl_integration(_distro: Option<&str>) -> Result<String, String> {
    Err("WSL is only available on Windows".into())
}

/// Contents written verbatim to `~/.inalterm-shell-integration.sh` inside WSL.
#[cfg(windows)]
const WSL_INTEGRATION_BODY: &str = r#"# inalterm shell integration: OSC 0 (active command title) + OSC 7 (CWD) + OSC 133 (prompt, command, exit code)
if [ -n "${ZSH_VERSION:-}" ]; then
    __inalterm_precmd() {
        local ec=$?
        if [ -n "${__inalterm_cmd_started:-}" ]; then
            printf '\033]133;D;%d\033\\' "$ec"
            __inalterm_cmd_started=""
        fi
        printf '\033]0;%s\007' "${WSL_DISTRO_NAME:-WSL}"
        printf '\033]7;file://%s%s\033\\' "${HOST:-localhost}" "$PWD"
        printf '\033]133;A\033\\'
    }
    __inalterm_preexec() {
        __inalterm_cmd_started=1
        local cmd="${1%% *}"
        if [ "$cmd" = "sudo" ]; then
            local rest="${1#sudo }"
            cmd="${rest%% *}"
        fi
        cmd="${cmd##*/}"
        [ -n "$cmd" ] && printf '\033]0;%s\007' "$cmd"
        printf '\033]133;C\033\\'
    }
    autoload -Uz add-zsh-hook 2>/dev/null || true
    if typeset -f add-zsh-hook >/dev/null 2>&1; then
        add-zsh-hook precmd __inalterm_precmd
        add-zsh-hook preexec __inalterm_preexec
    fi
elif [ -n "${BASH_VERSION:-}" ]; then
    __inalterm_precmd() {
        local ec=$?
        if [ -n "${__inalterm_cmd_started:-}" ]; then
            printf '\033]133;D;%d\033\\' "$ec"
            __inalterm_cmd_started=""
        fi
        printf '\033]0;%s\007' "${WSL_DISTRO_NAME:-WSL}"
        printf '\033]7;file://%s%s\033\\' "${HOSTNAME:-localhost}" "$PWD"
        printf '\033]133;A\033\\'
    }
    __inalterm_preexec() {
        [ -n "${__inalterm_in_prompt:-}" ] && return
        if [ -z "${__inalterm_cmd_started:-}" ]; then
            __inalterm_cmd_started=1
            local cmd="${BASH_COMMAND%% *}"
            if [ "$cmd" = "sudo" ]; then
                local rest="${BASH_COMMAND#sudo }"
                cmd="${rest%% *}"
            fi
            cmd="${cmd##*/}"
            [ -n "$cmd" ] && printf '\033]0;%s\007' "$cmd"
            printf '\033]133;C\033\\'
        fi
    }
    # the user's own PROMPT_COMMAND runs while the flag is up, so the DEBUG trap does not take it for a command
    PROMPT_COMMAND='__inalterm_in_prompt=1; __inalterm_precmd; '"${PROMPT_COMMAND:+$PROMPT_COMMAND; }"'__inalterm_in_prompt=""
    trap '__inalterm_preexec' DEBUG
fi
"#;

/// zsh: ZDOTDIR points at a folder with a `.zshenv` of ours, which hands ZDOTDIR back to the user's and adds a `precmd`
/// that prints OSC 7; the user's own startup files all still run, from where they always did. bash: `PROMPT_COMMAND`
/// prints it first (the user's own comes after, as for Git Bash). The `INAL_USER_ZDOTDIR` name is not `INALTERM_...`
/// because the engine drops those from the environment it starts a shell with.
#[cfg(not(windows))]
fn unix_folder_hook(id: &str, env: &mut Vec<(String, String)>) {
    match id {
        "zsh" => {
            let dir = inal_ui::paths::data_dir().join("shell").join("zsh");
            let file = dir.join(".zshenv");
            // rewritten when it differs (an update changes the script), never when it is already right
            let current = std::fs::read_to_string(&file).ok();
            if current.as_deref() != Some(ZSH_ENV)
                && (std::fs::create_dir_all(&dir).is_err() || std::fs::write(&file, ZSH_ENV).is_err())
            {
                log::warn!("zsh folder hook: could not write {}", file.display());
                return;
            }
            if let Some(user) = std::env::var_os("ZDOTDIR") {
                env.push(("INAL_USER_ZDOTDIR".into(), user.to_string_lossy().into_owned()));
            }
            env.push(("ZDOTDIR".into(), dir.to_string_lossy().into_owned()));
        }
        "bash" => {
            let hook = r#"__it_ec=$?; printf '\033]133;D;%d\033\\\033]7;file://%s%s\033\\\033]133;A\033\\' "$__it_ec" "$HOSTNAME" "${PWD//\%/%25}""#;
            let joined = match std::env::var("PROMPT_COMMAND") {
                Ok(user) if !user.trim().is_empty() => format!("{hook}; {user}"),
                _ => hook.to_string(),
            };
            env.push(("PROMPT_COMMAND".into(), joined));
        }
        _ => {}
    }
}

#[cfg(not(windows))]
const ZSH_ENV: &str = r#"# inalterm: reports the folder (OSC 7) and prompt/command marks (OSC 133) so tabs and new panes stay in sync.
# zsh reads this file first because inalterm set ZDOTDIR to this folder; it gives ZDOTDIR back to the user's.
if [[ -n "${INAL_USER_ZDOTDIR+x}" ]]; then ZDOTDIR="$INAL_USER_ZDOTDIR"; else unset ZDOTDIR; fi
unset INAL_USER_ZDOTDIR
[[ -r "${ZDOTDIR:-$HOME}/.zshenv" ]] && source "${ZDOTDIR:-$HOME}/.zshenv"
if [[ -o interactive ]]; then
  __inalterm_precmd() {
    local ec=$?
    if [[ -n "${__inalterm_cmd:-}" ]]; then
      printf '\e]133;D;%d\e\\' "$ec"
      __inalterm_cmd=""
    fi
    printf '\e]7;file://%s%s\e\\' "$HOST" "${PWD//\%/%25}"
    printf '\e]133;A\e\\'
  }
  __inalterm_preexec() {
    __inalterm_cmd=1
    printf '\e]133;C\e\\'
  }
  precmd_functions+=(__inalterm_precmd)
  preexec_functions+=(__inalterm_preexec)
fi
"#;

/// Wraps the prompt so it reports the folder (OSC 9;9) and OSC 133 prompt/exit marks. `[char]27` rather than "`e"
/// so Windows PowerShell 5.1 runs it too.
const PS_HOOK: &str = r#"$global:__inalterm_prompt = $function:prompt
$global:__inalterm_first = $true
function global:prompt {
    $ok = $?
    $ec = if ($ok) { 0 } elseif ($null -ne $global:LASTEXITCODE -and $global:LASTEXITCODE -ne 0) { $global:LASTEXITCODE } else { 1 }
    $e = [char]27
    $o = ''
    if (-not $global:__inalterm_first) { $o += "$e]133;D;$ec$e\" }
    $global:__inalterm_first = $false
    $l = $executionContext.SessionState.Path.CurrentLocation
    if ($l.Provider.Name -eq 'FileSystem') { $o += "$e]9;9;`"$($l.ProviderPath)`"$e\" }
    $o += "$e]133;A$e\"
    $o + (& $global:__inalterm_prompt) + "$e]133;B$e\"
}"#;

/// PowerShell's `-EncodedCommand`: base64 of the UTF-16LE text. No quoting to get wrong.
fn encode_ps(script: &str) -> String {
    let bytes: Vec<u8> = script.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
    base64(&bytes)
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn powershell_gets_the_prompt_hook_and_cmd_its_prompt() {
        let ps = ShellProfile::new("pwsh", "PowerShell", PathBuf::from("pwsh.exe"), &["-NoLogo"], "powershell");
        let (_, args, env) = launch_command(&ps, None);
        assert_eq!(&args[..3], &["-NoLogo", "-NoExit", "-EncodedCommand"]);
        assert!(env.iter().any(|(k, v)| k == "TERM_PROGRAM" && v == "inalterm"));
        let own = ShellProfile::new("pwsh", "PowerShell", PathBuf::from("pwsh.exe"), &["-Command", "x"], "powershell");
        assert_eq!(launch_command(&own, None).1, vec!["-Command", "x"]);
        let cmd = ShellProfile::new("cmd", "cmd", PathBuf::from("cmd.exe"), &[], "cmd");
        let (_, _, env) = launch_command(&cmd, None);
        assert!(env.iter().any(|(k, v)| k == "PROMPT" && v.starts_with("$e]9;9;$P$e\\")));
    }

    #[cfg(not(windows))]
    #[test]
    fn zsh_and_bash_get_a_folder_hook() {
        let (mut zsh, mut bash) = (Vec::new(), Vec::new());
        unix_folder_hook("zsh", &mut zsh);
        unix_folder_hook("bash", &mut bash);
        assert!(zsh.iter().any(|(k, v)| k == "ZDOTDIR" && std::path::Path::new(v).join(".zshenv").is_file()));
        assert!(bash.iter().any(|(k, v)| k == "PROMPT_COMMAND" && v.contains("]7;file://")));
        let mut fish = Vec::new();
        unix_folder_hook("fish", &mut fish);
        assert!(fish.is_empty());
    }

    #[test]
    fn wsl_names_are_read_from_utf16() {
        let text = "Ubuntu\r\ndocker-desktop\r\nDebian\r\n";
        let bytes: Vec<u8> = text.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        assert_eq!(parse_wsl_list(&bytes), vec!["Ubuntu".to_string(), "Debian".to_string()]);
    }

    #[test]
    fn finds_at_least_one_shell() {
        let all = detect_shells();
        assert!(!all.is_empty());
        assert!(all.iter().all(|s| std::fs::symlink_metadata(&s.program).is_ok()));
    }

    #[cfg(windows)]
    #[test]
    fn default_shell_may_name_a_program() {
        let cmd = std::env::var("ComSpec").unwrap_or_else(|_| r"C:\Windows\System32\cmd.exe".into());
        for setting in [cmd.as_str(), "cmd", "cmd.exe", "'cmd.exe'"] {
            assert_eq!(pick_shell(setting).map(|s| s.id).as_deref(), Some("cmd"), "{setting}");
        }
        let all = detect(false);
        assert_eq!(pick_shell("no-such-shell").map(|s| s.id), all.first().map(|s| s.id.clone()));
    }
}
