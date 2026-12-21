//! Zero-friction MCP integration for coding agents across Windows, WSL, Linux, and macOS.
//!
//! Detects installed CLI coding agents (Antigravity, Claude Code, Codex CLI, Gemini CLI, OpenCode)
//! in both the native OS environment and any installed WSL distributions (on Windows), and safely
//! adds or removes the `tyrus` MCP server entry without disturbing existing user settings.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::paths::write_atomic;

/// Supported coding agents whose MCP configuration Tyrus can manage automatically.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentKind {
    Antigravity,
    ClaudeCode,
    CodexCli,
    GeminiCli,
    OpenCode,
}

impl AgentKind {
    pub const ALL: [AgentKind; 5] = [
        AgentKind::Antigravity,
        AgentKind::ClaudeCode,
        AgentKind::CodexCli,
        AgentKind::GeminiCli,
        AgentKind::OpenCode,
    ];

    /// Stable CLI identifier (e.g. `claude-code`, `antigravity`, `codex`).
    pub fn id(self) -> &'static str {
        match self {
            AgentKind::Antigravity => "antigravity",
            AgentKind::ClaudeCode => "claude-code",
            AgentKind::CodexCli => "codex",
            AgentKind::GeminiCli => "gemini-cli",
            AgentKind::OpenCode => "opencode",
        }
    }

    /// Human-readable display name.
    pub fn display_name(self) -> &'static str {
        match self {
            AgentKind::Antigravity => "Antigravity",
            AgentKind::ClaudeCode => "Claude Code",
            AgentKind::CodexCli => "Codex CLI",
            AgentKind::GeminiCli => "Gemini CLI",
            AgentKind::OpenCode => "OpenCode",
        }
    }

    /// Parses a user-supplied agent id or common alias.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s.trim().to_ascii_lowercase().as_str() {
            "antigravity" | "agy" | "antigravity-cli" => Ok(AgentKind::Antigravity),
            "claude" | "claude-code" | "claudecode" => Ok(AgentKind::ClaudeCode),
            "codex" | "codex-cli" => Ok(AgentKind::CodexCli),
            "gemini" | "gemini-cli" => Ok(AgentKind::GeminiCli),
            "opencode" | "open-code" => Ok(AgentKind::OpenCode),
            other => Err(format!(
                "unknown agent '{other}' (expected antigravity, claude-code, codex, gemini-cli, opencode)"
            )),
        }
    }

    /// Config file path relative to the user's home directory.
    pub fn config_rel_path(self) -> &'static [&'static str] {
        match self {
            AgentKind::Antigravity => &[".gemini", "config", "mcp_config.json"],
            AgentKind::ClaudeCode => &[".claude.json"],
            AgentKind::CodexCli => &[".codex", "config.toml"],
            AgentKind::GeminiCli => &[".gemini", "settings.json"],
            AgentKind::OpenCode => &[".config", "opencode", "opencode.json"],
        }
    }

    /// Friendly `~/...` display path for UI subtitles and CLI output.
    pub fn display_config_path(self) -> &'static str {
        match self {
            AgentKind::Antigravity => "~/.gemini/config/mcp_config.json",
            AgentKind::ClaudeCode => "~/.claude.json",
            AgentKind::CodexCli => "~/.codex/config.toml",
            AgentKind::GeminiCli => "~/.gemini/settings.json",
            AgentKind::OpenCode => "~/.config/opencode/opencode.json",
        }
    }

    /// Whether this agent appears to be installed under `home`.
    pub fn is_installed_in(self, home: &Path) -> bool {
        match self {
            AgentKind::Antigravity => {
                home.join(".gemini").join("antigravity").is_dir()
                    || home.join(".gemini").join("antigravity-cli").is_dir()
                    || home.join(".gemini").join("config").join("mcp_config.json").is_file()
            }
            AgentKind::ClaudeCode => home.join(".claude.json").is_file() || home.join(".claude").is_dir(),
            AgentKind::CodexCli => home.join(".codex").is_dir(),
            AgentKind::GeminiCli => home.join(".gemini").join("settings.json").is_file(),
            AgentKind::OpenCode => home.join(".config").join("opencode").is_dir(),
        }
    }
}

/// Where an agent installation lives.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AgentScope {
    /// Native OS home directory (Windows, Linux, or macOS).
    Native,
    /// A WSL distribution's Linux home directory, accessed from Windows via `\\wsl.localhost\<distro>`.
    Wsl { distro: String, linux_home: String },
}

impl AgentScope {
    /// Short badge label for UI/CLI (e.g. `"Windows"`, `"WSL · Ubuntu"`, `"Linux"`, `"macOS"`).
    pub fn label(&self) -> String {
        match self {
            AgentScope::Native => {
                if cfg!(windows) {
                    "Windows".to_string()
                } else if cfg!(target_os = "macos") {
                    "macOS".to_string()
                } else {
                    "Linux".to_string()
                }
            }
            AgentScope::Wsl { distro, .. } => format!("WSL · {distro}"),
        }
    }

    /// Unique key suffix for UI controls.
    pub fn key(&self) -> String {
        match self {
            AgentScope::Native => "native".to_string(),
            AgentScope::Wsl { distro, .. } => format!("wsl:{distro}"),
        }
    }
}

/// One detected (or targeted) agent installation and its current Tyrus MCP connection state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentStatus {
    pub kind: AgentKind,
    pub scope: AgentScope,
    pub installed: bool,
    pub connected: bool,
    pub config_path: PathBuf,
    pub display_path: String,
}

impl AgentStatus {
    /// Stable UI/lookup identifier combining agent kind and scope.
    pub fn unique_key(&self) -> String {
        format!("{}:{}", self.kind.id(), self.scope.key())
    }
}

/// Resolved command + args written into an agent's MCP configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpCommandSpec {
    pub command: String,
    pub args: Vec<String>,
}

/// Scans native home (and installed WSL distros on Windows) for supported coding agents.
pub fn detect_agents() -> Vec<AgentStatus> {
    let mut results = Vec::new();

    if let Some(home) = dirs::home_dir() {
        for kind in AgentKind::ALL {
            let status = inspect_agent(kind, AgentScope::Native, &home);
            if status.installed || status.connected {
                results.push(status);
            }
        }
    }

    #[cfg(windows)]
    {
        for (distro, unc_home, linux_home) in discover_wsl_homes() {
            let scope = AgentScope::Wsl { distro, linux_home };
            for kind in AgentKind::ALL {
                let status = inspect_agent(kind, scope.clone(), &unc_home);
                if status.installed || status.connected {
                    results.push(status);
                }
            }
        }
    }

    results
}

/// Builds an [`AgentStatus`] for a specific agent even if it hasn't been initialized on disk yet.
pub fn target_agent(kind: AgentKind, scope: AgentScope) -> io::Result<AgentStatus> {
    let home = resolve_scope_home(&scope)?;
    Ok(inspect_agent(kind, scope, &home))
}

fn resolve_scope_home(scope: &AgentScope) -> io::Result<PathBuf> {
    match scope {
        AgentScope::Native => {
            dirs::home_dir().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "home directory not found"))
        }
        AgentScope::Wsl { distro, linux_home } => {
            let rel = linux_home.trim_start_matches('/').replace('/', "\\");
            Ok(PathBuf::from(format!(r"\\wsl.localhost\{distro}\{rel}")))
        }
    }
}

/// Inspects a single agent under `home`.
pub fn inspect_agent(kind: AgentKind, scope: AgentScope, home: &Path) -> AgentStatus {
    let config_path = config_path_in(kind, home);
    let installed = kind.is_installed_in(home);
    let connected = is_connected_file(kind, &config_path);
    AgentStatus {
        kind,
        scope,
        installed,
        connected,
        config_path,
        display_path: kind.display_config_path().to_string(),
    }
}

fn config_path_in(kind: AgentKind, home: &Path) -> PathBuf {
    let mut p = home.to_path_buf();
    for part in kind.config_rel_path() {
        p.push(part);
    }
    p
}

/// Connects Tyrus MCP to the given agent installation (idempotent, preserves all other user settings).
pub fn connect_agent(agent: &AgentStatus) -> io::Result<()> {
    let spec = mcp_command_for_scope(&agent.scope);
    connect_file(agent.kind, &agent.config_path, &spec)
}

/// Disconnects Tyrus MCP from the given agent installation (preserves all other user settings).
pub fn disconnect_agent(agent: &AgentStatus) -> io::Result<()> {
    disconnect_file(agent.kind, &agent.config_path)
}

/// Computes the safest cross-environment MCP launch command for `scope`.
///
/// - **WSL**: uses `/bin/sh -c 'if [ -n "${TYRUS_CTL:-}" ] && [ -e "$TYRUS_CTL" ]; then exec "$TYRUS_CTL" mcp; else exec "$0" mcp; fi' <fallback>`
///   so inside Tyrus WSL panes it always uses the live `$TYRUS_CTL` (with `TYRUS_ID` + `TYRUS_SESSION`
///   inherited), and outside Tyrus it falls back cleanly to the Windows `tyrus-ctl.exe` path without
///   needing any extra shim files or `+x` bits across 9P.
/// - **Native OS**: uses the resolved `tyrus-ctl` binary next to the current executable (or `"tyrus-ctl"`
///   if not found), so agents work both inside and outside Tyrus terminals.
pub fn mcp_command_for_scope(scope: &AgentScope) -> McpCommandSpec {
    match scope {
        AgentScope::Native => {
            // If running natively inside WSL (Linux build inside WSL with TYRUS_CTL forwarded),
            // prefer the same live-env-first POSIX wrapper.
            #[cfg(target_os = "linux")]
            if std::env::var_os("WSL_DISTRO_NAME").is_some()
                && let Ok(win_ctl) = std::env::var("TYRUS_CTL")
                && !win_ctl.is_empty()
            {
                return wsl_sh_spec(&win_ctl);
            }
            let cmd = resolve_native_ctl_command();
            McpCommandSpec { command: cmd, args: vec!["mcp".into()] }
        }
        AgentScope::Wsl { distro, .. } => {
            let fallback = resolve_native_ctl_path()
                .and_then(|p| windows_to_wsl_path(&p, distro))
                .unwrap_or_else(|| "tyrus-ctl".into());
            wsl_sh_spec(&fallback)
        }
    }
}

fn wsl_sh_spec(fallback_linux_path: &str) -> McpCommandSpec {
    McpCommandSpec {
        command: "/bin/sh".into(),
        args: vec![
            "-c".into(),
            r#"if [ -n "${TYRUS_CTL:-}" ] && [ -e "$TYRUS_CTL" ]; then exec "$TYRUS_CTL" mcp; else exec "$0" mcp; fi"#
                .into(),
            fallback_linux_path.to_string(),
        ],
    }
}

fn resolve_native_ctl_path() -> Option<PathBuf> {
    let exe_name = if cfg!(windows) { "tyrus-ctl.exe" } else { "tyrus-ctl" };
    if let Ok(cur) = std::env::current_exe() {
        if cur
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(exe_name))
        {
            return Some(cur);
        }
        if let Some(dir) = cur.parent() {
            let sibling = dir.join(exe_name);
            if sibling.is_file() {
                return Some(sibling);
            }
        }
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            let p = dir.join(exe_name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn resolve_native_ctl_command() -> String {
    resolve_native_ctl_path()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| if cfg!(windows) { "tyrus-ctl.exe" } else { "tyrus-ctl" }.into())
}

/// Converts a Windows path (`C:\...` or `\\wsl.localhost\<distro>\...`) to a WSL Linux path.
pub fn windows_to_wsl_path(win_path: &Path, distro: &str) -> Option<String> {
    let raw = win_path.to_string_lossy();
    let s = raw.strip_prefix(r"\\?\").unwrap_or(&raw);

    // Handle `\\wsl.localhost\<distro>\...` or `\\wsl$\<distro>\...`
    for prefix in [r"\\wsl.localhost\", r"\\wsl$\", "//wsl.localhost/", "//wsl$/"] {
        if let Some(rest) = strip_ascii_ci_prefix(s, prefix) {
            let norm = rest.replace('\\', "/");
            if let Some((d, tail)) = norm.split_once('/')
                && d.eq_ignore_ascii_case(distro)
            {
                return Some(format!("/{tail}"));
            }
        }
    }

    // Handle drive paths like `C:\Users\...\tyrus-ctl.exe` -> `/mnt/c/Users/.../tyrus-ctl.exe`
    let bytes = s.as_bytes();
    if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        let drive = (bytes[0] as char).to_ascii_lowercase();
        let rest = s[3..].replace('\\', "/");
        return Some(format!("/mnt/{drive}/{rest}"));
    }

    None
}

fn strip_ascii_ci_prefix<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix) {
        Some(&s[prefix.len()..])
    } else {
        None
    }
}

// ---- Config file readers & lossless patchers -----------------------------------------------------------------------

/// Checks whether `config_path` currently defines a `tyrus` MCP server entry.
pub fn is_connected_file(kind: AgentKind, config_path: &Path) -> bool {
    let Ok(text) = std::fs::read_to_string(config_path) else {
        return false;
    };
    if text.trim().is_empty() {
        return false;
    }
    match kind {
        AgentKind::CodexCli => toml_has_tyrus_mcp(&text),
        AgentKind::OpenCode => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("mcp").and_then(|m| m.get("tyrus")).cloned())
            .is_some(),
        AgentKind::Antigravity | AgentKind::ClaudeCode | AgentKind::GeminiCli => serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v.get("mcpServers").and_then(|m| m.get("tyrus")).cloned())
            .is_some(),
    }
}

/// Inserts or updates the `tyrus` MCP server entry in `config_path`.
pub fn connect_file(kind: AgentKind, config_path: &Path, spec: &McpCommandSpec) -> io::Result<()> {
    match kind {
        AgentKind::CodexCli => {
            let existing = match std::fs::read_to_string(config_path) {
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
                Err(e) => return Err(e),
            };
            let updated = toml_upsert_tyrus_mcp(&existing, spec);
            write_config_atomic(config_path, updated.as_bytes())
        }
        AgentKind::OpenCode => patch_json_file(config_path, |root| {
            let mcp = ensure_json_object(root, "mcp")?;
            let mut full_cmd = Vec::with_capacity(1 + spec.args.len());
            full_cmd.push(spec.command.clone());
            full_cmd.extend(spec.args.iter().cloned());
            mcp.insert(
                "tyrus".into(),
                json!({
                    "type": "local",
                    "command": full_cmd,
                    "enabled": true,
                }),
            );
            Ok(())
        }),
        AgentKind::Antigravity | AgentKind::ClaudeCode | AgentKind::GeminiCli => patch_json_file(config_path, |root| {
            let servers = ensure_json_object(root, "mcpServers")?;
            servers.insert(
                "tyrus".into(),
                json!({
                    "command": spec.command,
                    "args": spec.args,
                }),
            );
            Ok(())
        }),
    }
}

/// Removes the `tyrus` MCP server entry from `config_path` (no-op if absent).
pub fn disconnect_file(kind: AgentKind, config_path: &Path) -> io::Result<()> {
    if !config_path.exists() {
        return Ok(());
    }
    match kind {
        AgentKind::CodexCli => {
            let existing = std::fs::read_to_string(config_path)?;
            let updated = toml_remove_tyrus_mcp(&existing);
            if updated != existing {
                write_config_atomic(config_path, updated.as_bytes())?;
            }
            Ok(())
        }
        AgentKind::OpenCode => patch_json_file(config_path, |root| {
            if let Some(mcp) = root.get_mut("mcp").and_then(Value::as_object_mut) {
                mcp.remove("tyrus");
            }
            Ok(())
        }),
        AgentKind::Antigravity | AgentKind::ClaudeCode | AgentKind::GeminiCli => patch_json_file(config_path, |root| {
            if let Some(servers) = root.get_mut("mcpServers").and_then(Value::as_object_mut) {
                servers.remove("tyrus");
            }
            Ok(())
        }),
    }
}

fn patch_json_file(path: &Path, mutate: impl FnOnce(&mut Map<String, Value>) -> io::Result<()>) -> io::Result<()> {
    let mut root = match std::fs::read_to_string(path) {
        Ok(s) if s.trim().is_empty() => Map::new(),
        Ok(s) => match serde_json::from_str::<Value>(&s) {
            Ok(Value::Object(map)) => map,
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("{} does not contain a JSON object", path.display()),
                ));
            }
            Err(e) => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("refusing to overwrite invalid JSON in {}: {e}", path.display()),
                ));
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Map::new(),
        Err(e) => return Err(e),
    };

    mutate(&mut root)?;

    let mut bytes = serde_json::to_vec_pretty(&Value::Object(root))
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    bytes.push(b'\n');
    write_config_atomic(path, &bytes)
}

fn ensure_json_object<'a>(root: &'a mut Map<String, Value>, key: &str) -> io::Result<&'a mut Map<String, Value>> {
    if !root.contains_key(key) {
        root.insert(key.to_string(), Value::Object(Map::new()));
    }
    root.get_mut(key)
        .and_then(Value::as_object_mut)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, format!("'{key}' is not a JSON object")))
}

/// Atomic write with safe fallback for cross-filesystem/9P shares (`\\wsl.localhost`) where rename-over-existing can fail.
fn write_config_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if write_atomic(path, bytes).is_ok() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, bytes)
}

// ---- Lossless TOML section helpers for Codex CLI (`~/.codex/config.toml`) ------------------------------------------

fn is_tyrus_mcp_table_header(line: &str) -> bool {
    let trimmed = line.trim();
    if !trimmed.starts_with('[') || trimmed.starts_with("[[") {
        return false;
    }
    let Some(end) = trimmed.find(']') else {
        return false;
    };
    let inner = trimmed[1..end].trim();
    matches!(inner, "mcp_servers.tyrus" | "mcp_servers.\"tyrus\"" | "mcp_servers.'tyrus'")
}

fn is_any_table_header(line: &str) -> bool {
    let trimmed = line.trim();
    trimmed.starts_with('[') && trimmed.contains(']')
}

fn toml_has_tyrus_mcp(content: &str) -> bool {
    content.lines().any(is_tyrus_mcp_table_header)
}

fn toml_remove_tyrus_mcp(content: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    let mut skipping = false;
    for line in content.lines() {
        if is_tyrus_mcp_table_header(line) {
            // Also drop one preceding blank line if we added spacing before the section.
            if out.last().is_some_and(|l| l.trim().is_empty()) {
                out.pop();
            }
            skipping = true;
            continue;
        }
        if skipping && is_any_table_header(line) {
            skipping = false;
        }
        if !skipping {
            out.push(line);
        }
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    if out.is_empty() {
        String::new()
    } else {
        format!("{}\n", out.join("\n"))
    }
}

fn toml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn toml_upsert_tyrus_mcp(content: &str, spec: &McpCommandSpec) -> String {
    let base = toml_remove_tyrus_mcp(content);
    let args_toml: Vec<String> = spec.args.iter().map(|a| toml_escape(a)).collect();
    let section = format!(
        "[mcp_servers.tyrus]\ncommand = {}\nargs = [{}]\n",
        toml_escape(&spec.command),
        args_toml.join(", "),
    );
    if base.trim().is_empty() {
        section
    } else {
        format!("{}\n{section}", base.trim_end_matches('\n'))
    }
}

// ---- Windows WSL home discovery ------------------------------------------------------------------------------------

/// Returns `(distro_name, unc_home_path, linux_home_path)` for installed WSL distros on Windows.
#[cfg(windows)]
fn discover_wsl_homes() -> Vec<(String, PathBuf, String)> {
    let mut out = Vec::new();
    for distro in list_wsl_distros() {
        if let Some((unc, linux_home)) = find_wsl_distro_home(&distro) {
            out.push((distro, unc, linux_home));
        }
    }
    out
}

#[cfg(windows)]
fn list_wsl_distros() -> Vec<String> {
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
        Ok(Ok(out)) if out.status.success() => parse_wsl_list_bytes(&out.stdout),
        _ => Vec::new(),
    }
}

#[cfg(windows)]
fn parse_wsl_list_bytes(bytes: &[u8]) -> Vec<String> {
    let text = if bytes.len() >= 2
        && bytes.len().is_multiple_of(2)
        && bytes.iter().skip(1).step_by(2).filter(|b| **b == 0).count() * 2 >= bytes.len() / 2
    {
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

#[cfg(windows)]
fn find_wsl_distro_home(distro: &str) -> Option<(PathBuf, String)> {
    // Fast path: check `\\wsl.localhost\<distro>\home` for a single user folder (avoids spawning wsl.exe again).
    let home_root = PathBuf::from(format!(r"\\wsl.localhost\{distro}\home"));
    if let Ok(entries) = std::fs::read_dir(&home_root) {
        let mut users: Vec<String> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|name| !name.starts_with('.'))
            .collect();
        if users.len() == 1 {
            let user = users.pop().unwrap();
            let linux_home = format!("/home/{user}");
            return Some((home_root.join(&user), linux_home));
        }
    }

    // Fallback when multiple users or root-only distro: ask the distro for its default `$HOME`.
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let d = distro.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let out = std::process::Command::new("wsl.exe")
            .args(["-d", &d, "--", "sh", "-c", r#"printf '%s' "$HOME""#])
            .creation_flags(CREATE_NO_WINDOW)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output();
        let _ = tx.send(out);
    });
    let Ok(Ok(out)) = rx.recv_timeout(std::time::Duration::from_secs(3)) else {
        return None;
    };
    if !out.status.success() {
        return None;
    }
    let linux_home = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !linux_home.starts_with('/') {
        return None;
    }
    let rel = linux_home.trim_start_matches('/').replace('/', "\\");
    Some((PathBuf::from(format!(r"\\wsl.localhost\{distro}\{rel}")), linux_home))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("tyrus-agents-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn json_connect_preserves_existing_keys_and_handles_empty_files() {
        let dir = temp_dir("json");
        let antigravity_cfg = dir.join(".gemini").join("config").join("mcp_config.json");
        std::fs::create_dir_all(antigravity_cfg.parent().unwrap()).unwrap();
        // 0-byte file (common default in fresh Antigravity installs)
        std::fs::write(&antigravity_cfg, b"").unwrap();

        let spec = McpCommandSpec { command: "tyrus-ctl".into(), args: vec!["mcp".into()] };
        assert!(!is_connected_file(AgentKind::Antigravity, &antigravity_cfg));
        connect_file(AgentKind::Antigravity, &antigravity_cfg, &spec).unwrap();
        assert!(is_connected_file(AgentKind::Antigravity, &antigravity_cfg));

        // Now test Claude Code config with unrelated settings and another MCP server
        let claude_cfg = dir.join(".claude.json");
        std::fs::write(
            &claude_cfg,
            r#"{"numStartups": 42, "mcpServers": {"github": {"command": "gh-mcp", "args": []}}}"#,
        )
        .unwrap();
        connect_file(AgentKind::ClaudeCode, &claude_cfg, &spec).unwrap();
        assert!(is_connected_file(AgentKind::ClaudeCode, &claude_cfg));
        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&claude_cfg).unwrap()).unwrap();
        assert_eq!(parsed["numStartups"], 42);
        assert_eq!(parsed["mcpServers"]["github"]["command"], "gh-mcp");
        assert_eq!(parsed["mcpServers"]["tyrus"]["command"], "tyrus-ctl");
        assert_eq!(parsed["mcpServers"]["tyrus"]["args"], json!(["mcp"]));

        // Disconnect removes only tyrus, preserving github & numStartups
        disconnect_file(AgentKind::ClaudeCode, &claude_cfg).unwrap();
        assert!(!is_connected_file(AgentKind::ClaudeCode, &claude_cfg));
        let after: Value = serde_json::from_str(&std::fs::read_to_string(&claude_cfg).unwrap()).unwrap();
        assert_eq!(after["numStartups"], 42);
        assert_eq!(after["mcpServers"]["github"]["command"], "gh-mcp");
        assert!(after["mcpServers"].get("tyrus").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn json_refuses_to_clobber_corrupt_file() {
        let dir = temp_dir("corrupt");
        let cfg = dir.join(".claude.json");
        std::fs::write(&cfg, "{not valid json").unwrap();
        let spec = McpCommandSpec { command: "tyrus-ctl".into(), args: vec!["mcp".into()] };
        assert!(connect_file(AgentKind::ClaudeCode, &cfg, &spec).is_err());
        assert_eq!(std::fs::read_to_string(&cfg).unwrap(), "{not valid json");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toml_codex_upsert_and_remove_preserves_comments_and_other_tables() {
        let dir = temp_dir("codex");
        let cfg = dir.join("config.toml");
        let initial = "# User Codex config\nmodel = \"o3\"\n\n[mcp_servers.other]\ncommand = \"other-mcp\"\nargs = [\"--fast\"]\n";
        std::fs::write(&cfg, initial).unwrap();

        let spec = wsl_sh_spec("/mnt/c/Program Files/Tyrus/tyrus-ctl.exe");
        connect_file(AgentKind::CodexCli, &cfg, &spec).unwrap();
        assert!(is_connected_file(AgentKind::CodexCli, &cfg));
        let mid = std::fs::read_to_string(&cfg).unwrap();
        assert!(mid.contains("# User Codex config"));
        assert!(mid.contains("[mcp_servers.other]"));
        assert!(mid.contains("[mcp_servers.tyrus]"));
        assert!(mid.contains("/mnt/c/Program Files/Tyrus/tyrus-ctl.exe"));

        // Idempotent second upsert does not duplicate section
        connect_file(AgentKind::CodexCli, &cfg, &spec).unwrap();
        let twice = std::fs::read_to_string(&cfg).unwrap();
        assert_eq!(twice.matches("[mcp_servers.tyrus]").count(), 1);

        // Disconnect restores original content cleanly
        disconnect_file(AgentKind::CodexCli, &cfg).unwrap();
        assert!(!is_connected_file(AgentKind::CodexCli, &cfg));
        let final_txt = std::fs::read_to_string(&cfg).unwrap();
        assert_eq!(final_txt, initial);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn opencode_connect_and_disconnect() {
        let dir = temp_dir("opencode");
        let cfg = dir.join("opencode.json");
        let spec = McpCommandSpec { command: "/usr/bin/tyrus-ctl".into(), args: vec!["mcp".into()] };
        connect_file(AgentKind::OpenCode, &cfg, &spec).unwrap();
        assert!(is_connected_file(AgentKind::OpenCode, &cfg));
        let parsed: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(parsed["mcp"]["tyrus"]["type"], "local");
        assert_eq!(parsed["mcp"]["tyrus"]["command"], json!(["/usr/bin/tyrus-ctl", "mcp"]));
        assert_eq!(parsed["mcp"]["tyrus"]["enabled"], true);

        disconnect_file(AgentKind::OpenCode, &cfg).unwrap();
        assert!(!is_connected_file(AgentKind::OpenCode, &cfg));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windows_to_wsl_path_conversion() {
        assert_eq!(
            windows_to_wsl_path(Path::new(r"C:\Users\alice\AppData\Local\tyrus\tyrus-ctl.exe"), "Ubuntu"),
            Some("/mnt/c/Users/alice/AppData/Local/tyrus/tyrus-ctl.exe".into())
        );
        assert_eq!(
            windows_to_wsl_path(
                Path::new(r"\\wsl.localhost\Ubuntu\home\alice\tyrus\tyrus-ctl.exe"),
                "Ubuntu"
            ),
            Some("/home/alice/tyrus/tyrus-ctl.exe".into())
        );
        assert_eq!(
            windows_to_wsl_path(Path::new(r"\\?\D:\Tools\tyrus-ctl.exe"), "Ubuntu"),
            Some("/mnt/d/Tools/tyrus-ctl.exe".into())
        );
    }
}
