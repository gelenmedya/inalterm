//! Dynamic tab titles: formats the active foreground command (with a short context argument), turns the shell's
//! working folder into a compact idle label, and detects the shell's own default titles.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[cfg(any(unix, test))]
const MAX_TITLE_CHARS: usize = 28;

/// Returns the cached home directory for turning `cwd` into `~`.
pub(crate) fn current_home() -> Option<&'static Path> {
    static HOME: OnceLock<Option<PathBuf>> = OnceLock::new();
    HOME.get_or_init(dirs::home_dir).as_deref()
}

/// Maps an executable path or name to a friendly short display name.
pub(crate) fn pretty_process_name(exe: &str) -> String {
    let stem = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
    let stem = stem
        .strip_suffix(".exe")
        .or_else(|| stem.strip_suffix(".EXE"))
        .unwrap_or(stem);
    let stem = stem.strip_prefix('-').unwrap_or(stem);
    match stem.to_ascii_lowercase().as_str() {
        "agy" | "antigravity" | "antigravity-cli" => "Antigravity".into(),
        "claude" | "claude-code" => "Claude".into(),
        "codex" => "Codex".into(),
        "gemini" | "gemini-cli" => "Gemini".into(),
        "opencode" => "OpenCode".into(),
        "aider" => "Aider".into(),
        "nvim" => "Neovim".into(),
        "vim" => "Vim".into(),
        "wsl" => "WSL".into(),
        _ => stem.to_string(),
    }
}

/// Formats a process argv into a concise tab title such as `"cargo build"`, `"ssh prod"`, `"Neovim app.rs"`,
/// or `"Claude"`. Returns `None` if `argv` has no usable command name.
#[cfg(any(unix, test))]
pub(crate) fn format_command_title(argv: &[String]) -> Option<String> {
    if argv.is_empty() || argv[0].trim().is_empty() {
        return None;
    }

    let mut idx = 0usize;
    // Unwrap transparent command prefixes (`sudo`, `env`, `nohup`, etc.).
    for _ in 0..4 {
        let raw = argv.get(idx)?;
        let lower = base_stem_lower(raw);
        match lower.as_str() {
            "sudo" | "doas" => {
                idx = skip_wrapper_flags(argv, idx + 1, &["-u", "-g", "-p", "-C", "-h", "-r", "-t"], false);
            }
            "env" => {
                idx = skip_wrapper_flags(argv, idx + 1, &["-u", "-C", "-S"], true);
            }
            "nice" => {
                idx = skip_wrapper_flags(argv, idx + 1, &["-n"], false);
            }
            "caffeinate" => {
                idx = skip_wrapper_flags(argv, idx + 1, &["-t", "-w"], false);
            }
            "nohup" | "time" | "exec" => {
                idx = skip_wrapper_flags(argv, idx + 1, &[], false);
            }
            _ => break,
        }
    }

    let bin = argv.get(idx)?.trim();
    if bin.is_empty() {
        return None;
    }
    let rest = &argv[idx + 1..];
    let lower = base_stem_lower(bin);

    // Unwrap JS runtimes when running a known CLI or script file.
    let title = if matches!(lower.as_str(), "node" | "bun" | "deno") {
        format_js_runtime(&lower, rest)
    } else if is_python_bin(&lower) {
        format_python(rest)
    } else {
        format_resolved(bin, rest)
    };

    Some(truncate_title(&title))
}

#[cfg(any(unix, test))]
fn format_js_runtime(runtime: &str, args: &[String]) -> String {
    let value_flags: &[&str] = &["-e", "--eval", "-p", "--print", "-r", "--require", "--loader", "--import"];
    if runtime == "bun"
        && let Some(first) = first_non_flag(args, value_flags)
        && !looks_like_script_path(first)
    {
        return format_resolved(runtime, args);
    }

    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            i += 1;
            break;
        }
        if value_flags.contains(&a) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }

    let Some(script) = args.get(i) else {
        return runtime.to_string();
    };
    let script_args = &args[i + 1..];
    if let Some(agent) = detect_ai_cli_from_script(script) {
        return agent.to_string();
    }
    let norm = script.replace('\\', "/");
    let file = norm.rsplit('/').next().unwrap_or(script.as_str());
    let stem = strip_js_ext(file);
    if (norm.contains("/node_modules/.bin/")
        || norm.starts_with("node_modules/.bin/")
        || norm.contains("/bin/")
        || norm.starts_with("bin/"))
        && !matches!(stem.to_ascii_lowercase().as_str(), "node" | "bun" | "deno" | "")
    {
        return format_resolved(stem, script_args);
    }
    format!("{runtime} {file}")
}

#[cfg(any(unix, test))]
fn format_python(args: &[String]) -> String {
    let value_flags: &[&str] = &["-W", "-X", "--check-hash-based-pycs"];
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            i += 1;
            break;
        }
        if a == "-c" {
            return "python".into();
        }
        if a == "-m" {
            let Some(module) = args.get(i + 1) else {
                return "python".into();
            };
            let mod_args = &args[i + 2..];
            let mod_lower = module.to_ascii_lowercase();
            return match mod_lower.as_str() {
                "pip" | "poetry" => format_subcommand(&mod_lower, mod_args, &[], false),
                "pytest" | "uvicorn" => mod_lower,
                "aider" => "Aider".into(),
                "http.server" => "python http.server".into(),
                _ => format!("python {module}"),
            };
        }
        if value_flags.contains(&a) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        break;
    }

    let Some(script) = args.get(i) else {
        return "python".into();
    };
    let script_args = &args[i + 1..];
    let file = script.rsplit(['\\', '/']).next().unwrap_or(script.as_str());
    let stem = file.strip_suffix(".py").unwrap_or(file);
    let stem_lower = stem.to_ascii_lowercase();
    if matches!(stem_lower.as_str(), "pytest" | "aider" | "uvicorn" | "poetry" | "pip") {
        return format_resolved(stem, script_args);
    }
    format!("python {file}")
}

#[cfg(any(unix, test))]
fn format_resolved(bin: &str, rest: &[String]) -> String {
    let pretty = pretty_process_name(bin);
    let lower = base_stem_lower(bin);

    // Name-only tools (no noisy arguments).
    if matches!(
        pretty.as_str(),
        "Antigravity" | "Claude" | "Codex" | "Gemini" | "OpenCode" | "Aider" | "WSL"
    ) || matches!(lower.as_str(), "htop" | "btop" | "top" | "lazygit" | "lazydocker" | "k9s" | "tmux" | "screen")
    {
        return pretty;
    }

    // Subcommand CLIs.
    if matches!(
        lower.as_str(),
        "cargo"
            | "git"
            | "docker"
            | "podman"
            | "kubectl"
            | "npm"
            | "pnpm"
            | "yarn"
            | "bun"
            | "brew"
            | "gh"
            | "rustup"
            | "go"
            | "dotnet"
            | "flutter"
            | "dart"
            | "pip"
            | "pip3"
            | "uv"
            | "poetry"
            | "make"
            | "just"
            | "nix"
            | "terraform"
            | "pulumi"
            | "aws"
            | "gcloud"
            | "az"
            | "systemctl"
    ) {
        let value_flags: &[&str] = match lower.as_str() {
            "git" => &["-C", "-c", "--git-dir", "--work-tree", "--namespace", "--exec-path"],
            "docker" | "podman" => &["-f", "--file", "--context", "-H", "--host"],
            "kubectl" => &["-n", "--namespace", "--context", "-f"],
            _ => &[],
        };
        let include_target = matches!(lower.as_str(), "npm" | "pnpm" | "yarn" | "bun" | "cargo");
        return format_subcommand(&pretty, rest, value_flags, include_target);
    }

    // Remote / network tools: show the destination host.
    if matches!(lower.as_str(), "ssh" | "mosh" | "sftp" | "scp" | "ping" | "telnet") {
        let value_flags: &[&str] = match lower.as_str() {
            "ssh" => &[
                "-b", "-c", "-D", "-E", "-e", "-F", "-I", "-i", "-J", "-L", "-l", "-m", "-O", "-o", "-p", "-Q", "-R",
                "-S", "-W", "-w",
            ],
            "ping" => &["-c", "-i", "-t", "-W", "-s"],
            _ => &[],
        };
        if let Some(host) = first_non_flag(rest, value_flags) {
            return format!("{pretty} {host}");
        }
        return pretty;
    }

    // Editors, viewers and man pages: show the target filename.
    if matches!(
        pretty.as_str(),
        "Neovim" | "Vim"
    ) || matches!(lower.as_str(), "vi" | "nano" | "hx" | "helix" | "emacs" | "less" | "bat" | "tail" | "man")
    {
        let value_flags: &[&str] = if lower == "tail" { &["-n", "-c"] } else { &[] };
        if let Some(arg) = first_editor_target(rest, value_flags) {
            let file = arg.rsplit(['\\', '/']).next().unwrap_or(arg);
            if !matches!(file, "" | "." | "..") {
                return format!("{pretty} {file}");
            }
        }
        return pretty;
    }

    pretty
}

#[cfg(any(unix, test))]
fn format_subcommand(pretty: &str, args: &[String], value_flags: &[&str], include_target: bool) -> String {
    let Some(sub_idx) = first_non_flag_idx(args, value_flags) else {
        return pretty.to_string();
    };
    let sub = args[sub_idx].as_str();
    if include_target
        && matches!(sub, "run" | "exec")
        && let Some(target) = first_non_flag(&args[sub_idx + 1..], value_flags)
    {
        return format!("{pretty} {sub} {target}");
    }
    format!("{pretty} {sub}")
}

#[cfg(any(unix, test))]
fn skip_wrapper_flags(argv: &[String], mut i: usize, value_flags: &[&str], skip_env_assigns: bool) -> usize {
    while i < argv.len() {
        let a = argv[i].as_str();
        if a == "--" {
            return i + 1;
        }
        if value_flags.contains(&a) {
            i += 2;
            continue;
        }
        if a.starts_with('-') && a != "-" {
            i += 1;
            continue;
        }
        if skip_env_assigns && is_env_assignment(a) {
            i += 1;
            continue;
        }
        break;
    }
    i
}

#[cfg(any(unix, test))]
fn is_env_assignment(s: &str) -> bool {
    let Some((k, _)) = s.split_once('=') else { return false };
    !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(any(unix, test))]
fn first_non_flag_idx(args: &[String], value_flags: &[&str]) -> Option<usize> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            return args.get(i + 1).map(|_| i + 1);
        }
        if value_flags.contains(&a) {
            i += 2;
            continue;
        }
        if a.starts_with('-') {
            i += 1;
            continue;
        }
        return Some(i);
    }
    None
}

#[cfg(any(unix, test))]
fn first_non_flag<'a>(args: &'a [String], value_flags: &[&str]) -> Option<&'a str> {
    first_non_flag_idx(args, value_flags).map(|i| args[i].as_str())
}

#[cfg(any(unix, test))]
fn first_editor_target<'a>(args: &'a [String], value_flags: &[&str]) -> Option<&'a str> {
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a == "--" {
            return args.get(i + 1).map(String::as_str);
        }
        if value_flags.contains(&a) {
            i += 2;
            continue;
        }
        if a.starts_with('-') || a.starts_with('+') {
            i += 1;
            continue;
        }
        return Some(a);
    }
    None
}

#[cfg(any(unix, test))]
fn base_stem_lower(exe: &str) -> String {
    let stem = exe.rsplit(['\\', '/']).next().unwrap_or(exe);
    let stem = stem
        .strip_suffix(".exe")
        .or_else(|| stem.strip_suffix(".EXE"))
        .unwrap_or(stem);
    stem.strip_prefix('-').unwrap_or(stem).to_ascii_lowercase()
}

#[cfg(any(unix, test))]
fn is_python_bin(lower: &str) -> bool {
    lower == "python"
        || lower == "python3"
        || lower
            .strip_prefix("python3.")
            .is_some_and(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit()))
}

#[cfg(any(unix, test))]
fn looks_like_script_path(arg: &str) -> bool {
    if arg.contains('/') || arg.contains('\\') {
        return true;
    }
    let lower = arg.to_ascii_lowercase();
    [".js", ".mjs", ".cjs", ".ts", ".mts", ".cts", ".jsx", ".tsx"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

#[cfg(any(unix, test))]
fn strip_js_ext(file: &str) -> &str {
    for ext in [".js", ".mjs", ".cjs", ".ts", ".mts", ".cts", ".jsx", ".tsx"] {
        if let Some(stem) = file.strip_suffix(ext) {
            return stem;
        }
    }
    file
}

#[cfg(any(unix, test))]
fn detect_ai_cli_from_script(script: &str) -> Option<&'static str> {
    let norm = script.replace('\\', "/");
    let mut parts = norm.rsplit('/');
    let file = parts.next()?;
    let stem = strip_js_ext(file).to_ascii_lowercase();
    if let Some(name) = map_ai_cli(&stem) {
        return Some(name);
    }
    // Many npm CLIs run through `.../<pkg>/cli.js` or `.../<pkg>/dist/index.js`.
    if matches!(stem.as_str(), "cli" | "index" | "main" | "bin") {
        for dir in parts.take(2) {
            if let Some(name) = map_ai_cli(&dir.to_ascii_lowercase()) {
                return Some(name);
            }
        }
    }
    None
}

#[cfg(any(unix, test))]
fn map_ai_cli(name_lower: &str) -> Option<&'static str> {
    match name_lower {
        "agy" | "antigravity" | "antigravity-cli" => Some("Antigravity"),
        "claude" | "claude-code" => Some("Claude"),
        "codex" => Some("Codex"),
        "gemini" | "gemini-cli" => Some("Gemini"),
        "opencode" => Some("OpenCode"),
        "aider" => Some("Aider"),
        _ => None,
    }
}

#[cfg(any(unix, test))]
fn truncate_title(s: &str) -> String {
    let count = s.chars().count();
    if count <= MAX_TITLE_CHARS {
        return s.to_string();
    }
    let mut out: String = s.chars().take(MAX_TITLE_CHARS - 1).collect();
    let trimmed = out.trim_end();
    out.truncate(trimmed.len());
    out.push('…');
    out
}

/// Turns a working folder into a compact idle tab label: `"~"` when at home, `<distro>` at a WSL root,
/// otherwise the last folder component (or the root string itself).
pub(crate) fn folder_tab_title(cwd: &Path, home: Option<&Path>) -> Option<String> {
    let raw = cwd.to_string_lossy();
    let trimmed = trim_trailing_sep(&raw);
    if trimmed.is_empty() {
        return None;
    }

    if let Some(h) = home {
        let h_raw = h.to_string_lossy();
        let h_trimmed = trim_trailing_sep(&h_raw);
        let same = if cfg!(windows) {
            trimmed.eq_ignore_ascii_case(h_trimmed)
        } else {
            trimmed == h_trimmed
        };
        if same {
            return Some("~".into());
        }
    }

    // WSL UNC root: `\\wsl.localhost\<distro>` or `\\wsl$\<distro>` with no further segment.
    let fwd = trimmed.replace('\\', "/");
    for prefix in ["//wsl.localhost/", "//wsl$/"] {
        if let Some(rest) = fwd.strip_prefix(prefix)
            && !rest.is_empty()
            && !rest.contains('/')
        {
            return Some(rest.to_string());
        }
    }

    if let Some(name) = trimmed.rsplit(['/', '\\']).next().filter(|s| !s.is_empty()) {
        return Some(name.to_string());
    }
    Some(trimmed.to_string())
}

fn trim_trailing_sep(s: &str) -> &str {
    let s = s.trim();
    if s.is_empty() {
        return "";
    }
    let stripped = s.trim_end_matches(['/', '\\']);
    if stripped.is_empty() {
        // Keep root `/` or `\`.
        return &s[..1];
    }
    // Keep Windows drive roots like `C:\`.
    let bytes = stripped.as_bytes();
    if bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return s;
    }
    stripped
}

/// True when `title` is empty, equals the shell's own display name, is a `.exe` path (such as ConPTY's initial
/// `C:\WINDOWS\system32\cmd.exe`), or is a bare default shell title.
pub(crate) fn is_default_shell_title(title: &str, shell_name: &str) -> bool {
    let t = title.trim();
    if t.is_empty() {
        return true;
    }
    if !shell_name.is_empty() && t.eq_ignore_ascii_case(shell_name.trim()) {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    if lower.ends_with(".exe") && (t.contains('\\') || t.contains('/')) {
        return true;
    }
    matches!(
        lower.as_str(),
        "zsh"
            | "-zsh"
            | "bash"
            | "-bash"
            | "sh"
            | "fish"
            | "nu"
            | "nushell"
            | "pwsh"
            | "powershell"
            | "windows powershell"
            | "cmd"
            | "command prompt"
    ) || lower.starts_with("administrator: powershell")
        || lower.starts_with("administrator: command prompt")
        || lower.starts_with("powershell 7")
}

/// Queries the display title for a Unix foreground process group (ignoring `shell_pid` itself).
#[cfg(unix)]
pub(crate) fn foreground_title_for_pgrp(pgrp: u32, shell_pid: u32) -> Option<String> {
    if pgrp == 0 {
        return None;
    }
    platform::foreground_title_for_pgrp(pgrp, shell_pid)
}

/// Queries the display title of the active child process running under `shell_pid` (used when the shell runs inside
/// the Unix session host, where the GUI does not hold the PTY master fd for `tcgetpgrp`).
#[cfg(unix)]
pub(crate) fn foreground_title_for_shell_pid(shell_pid: u32) -> Option<String> {
    if shell_pid == 0 {
        return None;
    }
    platform::foreground_title_for_shell_pid(shell_pid)
}

#[cfg(unix)]
fn is_shell_wrapper(exe: &str) -> bool {
    matches!(base_stem_lower(exe).as_str(), "sh" | "bash" | "zsh" | "fish" | "dash" | "login")
}

#[cfg(target_os = "macos")]
mod platform {
    use std::collections::HashSet;
    use std::ffi::{c_int, c_void};

    use super::{format_command_title, is_shell_wrapper, pretty_process_name};

    const CTL_KERN: c_int = 1;
    const KERN_PROCARGS2: c_int = 49;
    const PROC_PGRP_ONLY: u32 = 2;
    const MAX_ARGV_ITEMS: usize = 16;

    unsafe extern "C" {
        fn sysctl(
            name: *mut c_int,
            namelen: u32,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> c_int;
        fn proc_pidpath(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
        fn proc_name(pid: c_int, buffer: *mut c_void, buffersize: u32) -> c_int;
        fn proc_listpids(p_type: u32, typeinfo: u32, buffer: *mut c_void, buffersize: c_int) -> c_int;
        fn proc_listchildpids(ppid: c_int, buffer: *mut c_void, buffersize: c_int) -> c_int;
    }

    pub(super) fn foreground_title_for_shell_pid(shell_pid: u32) -> Option<String> {
        let mut current = shell_pid as c_int;
        let mut visited = HashSet::from([current]);
        let mut chosen: Option<String> = None;
        let mut pids = vec![0i32; 64];
        let buf_bytes = (pids.len() * std::mem::size_of::<i32>()) as c_int;

        for _ in 0..4 {
            let written = unsafe {
                proc_listchildpids(current, pids.as_mut_ptr().cast::<c_void>(), buf_bytes)
            };
            if written <= 0 {
                break;
            }
            let count = (written as usize).min(pids.len());
            let mut next: Option<(c_int, String, bool)> = None;
            for &pid in &pids[..count] {
                if pid <= 0 || !visited.insert(pid) {
                    continue;
                }
                let argv = argv_for_pid(pid);
                let title = argv
                    .as_deref()
                    .and_then(format_command_title)
                    .or_else(|| name_for_pid(pid).map(|n| pretty_process_name(&n)));
                let exe = argv
                    .as_deref()
                    .and_then(|a| a.first().map(String::as_str))
                    .map(String::from)
                    .or_else(|| name_for_pid(pid));
                if let Some(title) = title {
                    let wrapper = exe.as_deref().is_some_and(is_shell_wrapper);
                    next = Some((pid, title, wrapper));
                    break;
                }
            }
            let Some((pid, title, wrapper)) = next else { break };
            chosen = Some(title);
            if !wrapper {
                break;
            }
            current = pid;
        }
        chosen
    }

    pub(super) fn foreground_title_for_pgrp(pgrp: u32, shell_pid: u32) -> Option<String> {
        let pgrp_i32 = pgrp as c_int;
        let shell_i32 = shell_pid as c_int;
        if pgrp_i32 != shell_i32
            && let Some(title) = title_for_pid(pgrp_i32)
        {
            return Some(title);
        }
        // Pipeline leader may have exited (e.g. `cat file | less`): check other members of the group.
        let mut pids = vec![0i32; 64];
        let buf_bytes = (pids.len() * std::mem::size_of::<i32>()) as c_int;
        let written = unsafe {
            proc_listpids(PROC_PGRP_ONLY, pgrp, pids.as_mut_ptr().cast::<c_void>(), buf_bytes)
        };
        if written <= 0 {
            return None;
        }
        let count = (written as usize) / std::mem::size_of::<i32>();
        for &pid in &pids[..count.min(pids.len())] {
            if pid > 0
                && pid != shell_i32
                && pid != pgrp_i32
                && let Some(title) = title_for_pid(pid)
            {
                return Some(title);
            }
        }
        None
    }

    fn title_for_pid(pid: c_int) -> Option<String> {
        if let Some(argv) = argv_for_pid(pid)
            && let Some(title) = format_command_title(&argv)
        {
            return Some(title);
        }
        name_for_pid(pid).map(|name| pretty_process_name(&name))
    }

    pub(super) fn argv_for_pid(pid: c_int) -> Option<Vec<String>> {
        let mut mib = [CTL_KERN, KERN_PROCARGS2, pid];
        let mut size: usize = 0;
        if unsafe { sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) } != 0
            || size < 4
        {
            return None;
        }
        let alloc = size.clamp(4096, 256 * 1024);
        let mut buf = vec![0u8; alloc];
        let mut out_len = buf.len();
        if unsafe {
            sysctl(
                mib.as_mut_ptr(),
                3,
                buf.as_mut_ptr().cast::<c_void>(),
                &mut out_len,
                std::ptr::null_mut(),
                0,
            )
        } != 0
            || out_len < 4
        {
            return None;
        }
        let data = &buf[..out_len.min(buf.len())];
        let argc = i32::from_ne_bytes(data[..4].try_into().ok()?).max(0) as usize;
        if argc == 0 {
            return None;
        }
        // Skip the executable path and any NUL padding before argv[0].
        let mut pos = 4usize;
        while pos < data.len() && data[pos] != 0 {
            pos += 1;
        }
        while pos < data.len() && data[pos] == 0 {
            pos += 1;
        }
        let limit = argc.min(MAX_ARGV_ITEMS);
        let mut argv = Vec::with_capacity(limit);
        while argv.len() < limit && pos < data.len() {
            let start = pos;
            while pos < data.len() && data[pos] != 0 {
                pos += 1;
            }
            argv.push(String::from_utf8_lossy(&data[start..pos]).into_owned());
            pos += 1;
        }
        (!argv.is_empty()).then_some(argv)
    }

    fn name_for_pid(pid: c_int) -> Option<String> {
        let mut path_buf = vec![0u8; 4096];
        let n = unsafe {
            proc_pidpath(pid, path_buf.as_mut_ptr().cast::<c_void>(), path_buf.len() as u32)
        };
        if n > 0 {
            let s = String::from_utf8_lossy(&path_buf[..n as usize]).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        let mut name_buf = vec![0u8; 256];
        let n = unsafe {
            proc_name(pid, name_buf.as_mut_ptr().cast::<c_void>(), name_buf.len() as u32)
        };
        if n > 0 {
            let s = String::from_utf8_lossy(&name_buf[..n as usize]).trim().to_string();
            if !s.is_empty() {
                return Some(s);
            }
        }
        None
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashSet;

    use super::{format_command_title, is_shell_wrapper, pretty_process_name};

    pub(super) fn foreground_title_for_shell_pid(shell_pid: u32) -> Option<String> {
        let mut current = shell_pid;
        let mut visited = HashSet::from([current]);
        let mut chosen: Option<String> = None;

        for _ in 0..4 {
            let entries = std::fs::read_dir("/proc").ok()?;
            let mut next: Option<(u32, String, bool)> = None;
            for entry in entries.flatten() {
                let Ok(name) = entry.file_name().into_string() else { continue };
                let Ok(pid) = name.parse::<u32>() else { continue };
                if pid == 0 || !visited.insert(pid) {
                    continue;
                }
                if pid_ppid(pid) != Some(current) {
                    continue;
                }
                let argv = argv_for_pid(pid);
                let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok();
                let title = argv
                    .as_deref()
                    .and_then(format_command_title)
                    .or_else(|| comm.as_deref().map(str::trim).filter(|s| !s.is_empty()).map(pretty_process_name));
                let exe = argv
                    .as_deref()
                    .and_then(|a| a.first().map(String::as_str))
                    .or_else(|| comm.as_deref().map(str::trim));
                if let Some(title) = title {
                    let wrapper = exe.is_some_and(is_shell_wrapper);
                    next = Some((pid, title, wrapper));
                    break;
                }
            }
            let Some((pid, title, wrapper)) = next else { break };
            chosen = Some(title);
            if !wrapper {
                break;
            }
            current = pid;
        }
        chosen
    }

    fn pid_ppid(pid: u32) -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let after_comm = stat.rsplit_once(')')?.1;
        // Fields after `(comm)`: state (0), ppid (1), pgrp (2).
        after_comm.split_whitespace().nth(1)?.parse::<u32>().ok()
    }

    pub(super) fn foreground_title_for_pgrp(pgrp: u32, shell_pid: u32) -> Option<String> {
        if pgrp != shell_pid
            && let Some(title) = title_for_pid(pgrp)
        {
            return Some(title);
        }
        let entries = std::fs::read_dir("/proc").ok()?;
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else { continue };
            let Ok(pid) = name.parse::<u32>() else { continue };
            if pid == 0 || pid == shell_pid || pid == pgrp {
                continue;
            }
            if pid_pgrp(pid) == Some(pgrp)
                && let Some(title) = title_for_pid(pid)
            {
                return Some(title);
            }
        }
        None
    }

    fn pid_pgrp(pid: u32) -> Option<u32> {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let after_comm = stat.rsplit_once(')')?.1;
        // Fields after `(comm)`: state (0), ppid (1), pgrp (2).
        after_comm.split_whitespace().nth(2)?.parse::<u32>().ok()
    }

    fn title_for_pid(pid: u32) -> Option<String> {
        if let Some(argv) = argv_for_pid(pid)
            && let Some(title) = format_command_title(&argv)
        {
            return Some(title);
        }
        let comm = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
        let comm = comm.trim();
        (!comm.is_empty()).then(|| pretty_process_name(comm))
    }

    pub(super) fn argv_for_pid(pid: u32) -> Option<Vec<String>> {
        let bytes = std::fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        if bytes.is_empty() {
            return None;
        }
        let argv: Vec<String> = bytes
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .take(16)
            .map(|s| String::from_utf8_lossy(s).into_owned())
            .collect();
        (!argv.is_empty()).then_some(argv)
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
mod platform {
    pub(super) fn foreground_title_for_pgrp(_pgrp: u32, _shell_pid: u32) -> Option<String> {
        None
    }

    pub(super) fn foreground_title_for_shell_pid(_shell_pid: u32) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn pretty_names_map_common_cli_tools() {
        assert_eq!(pretty_process_name("agy.exe"), "Antigravity");
        assert_eq!(pretty_process_name("/usr/local/bin/claude"), "Claude");
        assert_eq!(pretty_process_name("nvim.EXE"), "Neovim");
        assert_eq!(pretty_process_name("opencode"), "OpenCode");
        assert_eq!(pretty_process_name("aider"), "Aider");
        assert_eq!(pretty_process_name("gemini-cli"), "Gemini");
        assert_eq!(pretty_process_name("-zsh"), "zsh");
        assert_eq!(pretty_process_name("python.exe"), "python");
    }

    #[test]
    fn formats_subcommands_remote_editors_and_wrappers() {
        assert_eq!(format_command_title(&argv(&["cargo", "build", "--release"])).as_deref(), Some("cargo build"));
        assert_eq!(format_command_title(&argv(&["git", "-C", "/tmp/repo", "status"])).as_deref(), Some("git status"));
        assert_eq!(format_command_title(&argv(&["npm", "run", "dev"])).as_deref(), Some("npm run dev"));
        assert_eq!(format_command_title(&argv(&["bun", "test"])).as_deref(), Some("bun test"));
        assert_eq!(
            format_command_title(&argv(&["ssh", "-i", "~/.ssh/id", "-p", "2222", "prod"])).as_deref(),
            Some("ssh prod")
        );
        assert_eq!(format_command_title(&argv(&["nvim", "src/app.rs"])).as_deref(), Some("Neovim app.rs"));
        assert_eq!(format_command_title(&argv(&["nvim", "."])).as_deref(), Some("Neovim"));
        assert_eq!(format_command_title(&argv(&["tail", "-n", "100", "/var/log/app.log"])).as_deref(), Some("tail app.log"));
        assert_eq!(format_command_title(&argv(&["sudo", "-u", "root", "cargo", "check"])).as_deref(), Some("cargo check"));
        assert_eq!(format_command_title(&argv(&["env", "RUST_LOG=debug", "cargo", "run", "app"])).as_deref(), Some("cargo run app"));
        assert_eq!(format_command_title(&argv(&["claude", "--continue"])).as_deref(), Some("Claude"));
    }

    #[test]
    fn unwraps_node_and_python_scripts() {
        assert_eq!(
            format_command_title(&argv(&["node", "/opt/homebrew/lib/node_modules/@anthropic-ai/claude-code/cli.js"])).as_deref(),
            Some("Claude")
        );
        assert_eq!(
            format_command_title(&argv(&["node", "scripts/server.js"])).as_deref(),
            Some("node server.js")
        );
        assert_eq!(
            format_command_title(&argv(&["node", "node_modules/.bin/vite", "dev"])).as_deref(),
            Some("vite")
        );
        assert_eq!(
            format_command_title(&argv(&["python3", "-m", "pytest", "tests/"])).as_deref(),
            Some("pytest")
        );
        assert_eq!(
            format_command_title(&argv(&["python3", "-m", "pip", "install", "flask"])).as_deref(),
            Some("pip install")
        );
        assert_eq!(
            format_command_title(&argv(&["python3", "src/train.py"])).as_deref(),
            Some("python train.py")
        );
    }

    #[test]
    fn truncates_long_titles() {
        let title = format_command_title(&argv(&["nvim", "extremely_long_filename_that_exceeds_limit.rs"])).unwrap();
        assert!(title.chars().count() <= MAX_TITLE_CHARS);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn folder_labels_handle_home_subdirs_roots_and_wsl() {
        let home = Path::new("/Users/me");
        assert_eq!(folder_tab_title(Path::new("/Users/me"), Some(home)).as_deref(), Some("~"));
        assert_eq!(folder_tab_title(Path::new("/Users/me/"), Some(home)).as_deref(), Some("~"));
        assert_eq!(folder_tab_title(Path::new("/Users/me/Projects/inalterm"), Some(home)).as_deref(), Some("inalterm"));
        assert_eq!(folder_tab_title(Path::new("/"), Some(home)).as_deref(), Some("/"));
        assert_eq!(folder_tab_title(Path::new(r"\\wsl.localhost\Ubuntu"), Some(home)).as_deref(), Some("Ubuntu"));
        assert_eq!(folder_tab_title(Path::new(r"C:\Users\me\code"), Some(Path::new(r"C:\Users\me"))).as_deref(), Some("code"));
    }

    #[test]
    fn detects_default_shell_titles() {
        assert!(is_default_shell_title("", "zsh"));
        assert!(is_default_shell_title("zsh", "zsh"));
        assert!(is_default_shell_title("-zsh", "Zsh"));
        assert!(is_default_shell_title("Windows PowerShell", "PowerShell"));
        assert!(is_default_shell_title(r"C:\WINDOWS\system32\cmd.exe", "cmd"));
        assert!(is_default_shell_title("Administrator: PowerShell", "PowerShell"));
        assert!(!is_default_shell_title("Claude Code", "zsh"));
        assert!(!is_default_shell_title("vim — notes.md", "zsh"));
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn reads_current_process_argv() {
        #[cfg(target_os = "macos")]
        let got = platform::argv_for_pid(std::process::id() as std::ffi::c_int);
        #[cfg(target_os = "linux")]
        let got = platform::argv_for_pid(std::process::id());
        let argv = got.expect("should read argv for current test process");
        assert!(!argv.is_empty());
        assert!(!argv[0].is_empty());
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn finds_direct_child_process_title() {
        let mut child = std::process::Command::new("/bin/sleep").arg("5").spawn().expect("spawn sleep");
        let title = foreground_title_for_shell_pid(std::process::id());
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(title.as_deref(), Some("sleep"));
    }
}
