//! Command-line interface for `tyrus-ctl` (zero external arg-parser dependencies for tiny binary size).

use tyrus_proto::agents::{self, AgentKind, AgentScope, AgentStatus};
use tyrus_proto::naming::Target;
use tyrus_proto::paths;
use tyrus_proto::protocol::{ClientKind, Request, Response, StatusKind, TerminalInfo, WaitCondition};

use crate::bridge;
use crate::client::{CtlConn, run_stdio_proxy};
use crate::mcp::{parse_split, run_mcp_stdio};

const HELP: &str = "\
tyrus-ctl — control named Tyrus terminals & run the built-in MCP server

USAGE:
  tyrus-ctl [--session <name>] <command> [args...]

COMMANDS:
  list [--json]                              List terminals (id, name, status, cwd)
  whoami [--json]                            Show this terminal's live id and name
  rename [target] <new-name> | --clear       Assign or clear a terminal's name
  open [--name <n>] [--split tab|right|down|left|up] [--cwd <dir>] [--shell <id>] [--focus] [--cmd <...>]
  send <target> <text> [--enter|-e] [--paste] Send text to a terminal (by name or number)
  read <target> [--lines N] [--since SEQ] [--ansi] [--visible] [--json]
  wait <target> [--until done,waiting,error,idle,prompt,exit] [--match TEXT] [--timeout SECS] [--since SEQ] [--tail N] [--json]
  watch                                      Stream live workspace events as NDJSON
  focus <target>                             Focus a terminal in the Tyrus window
  close <target>                             Close a terminal
  detach                                     Detach GUI windows while keeping daemon alive
  quit                                       Shut down all terminals and stop daemon
  mcp                                        Run built-in MCP stdio server (JSON-RPC 2.0)
  setup [--status|--remove] [--agent <id>] [--json]
                                             Connect/disconnect detected AI coding agents to Tyrus MCP
  bridge [--idle-secs 300]                   Start fast local WSL Unix socket bridge

TARGET:
  A terminal name (e.g. 'reviewer'), numeric id (e.g. '2'), or 'self'.
";

pub fn run(raw_args: &[String]) -> Result<i32, String> {
    let mut session = paths::current_session();
    let mut i = 0;
    while i < raw_args.len() {
        match raw_args[i].as_str() {
            "--session" | "-s" => {
                let val = raw_args.get(i + 1).ok_or("--session requires a value")?;
                session = paths::sanitize_session(val);
                i += 2;
            }
            s if s.starts_with("--session=") => {
                session = paths::sanitize_session(s.strip_prefix("--session=").unwrap_or(""));
                i += 1;
            }
            "--stdio-proxy" => {
                // Consume optional --session after --stdio-proxy too
                let mut j = i + 1;
                while j < raw_args.len() {
                    if raw_args[j] == "--session"
                        && let Some(v) = raw_args.get(j + 1)
                    {
                        session = paths::sanitize_session(v);
                        j += 2;
                        continue;
                    }
                    j += 1;
                }
                run_stdio_proxy(&session).map_err(|e| e.to_string())?;
                return Ok(0);
            }
            "-h" | "--help" | "help" => {
                print!("{HELP}");
                return Ok(0);
            }
            _ => break,
        }
    }

    let Some(cmd) = raw_args.get(i).map(String::as_str) else {
        print!("{HELP}");
        return Ok(0);
    };
    let rest = &raw_args[i + 1..];
    let caller_id = paths::current_terminal_id();

    match cmd {
        "mcp" => {
            run_mcp_stdio(&session).map_err(|e| e.to_string())?;
            Ok(0)
        }
        "setup" => run_setup(rest),
        "bridge" => {
            let mut idle_secs = 300u64;
            let mut j = 0;
            while j < rest.len() {
                if rest[j] == "--idle-secs"
                    && let Some(v) = rest.get(j + 1)
                {
                    idle_secs = v.parse::<u64>().map_err(|_| "invalid --idle-secs")?;
                    j += 2;
                    continue;
                }
                j += 1;
            }
            bridge::run_bridge(&session, idle_secs).map_err(|e| e.to_string())?;
            Ok(0)
        }
        "list" | "ls" => {
            let as_json = rest.iter().any(|a| a == "--json");
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            match conn.request(&Request::ListTerminals { caller_id }).map_err(|e| e.to_string())? {
                Response::Terminals { terminals } => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&terminals).unwrap());
                    } else {
                        print_terminals(&terminals);
                    }
                    Ok(0)
                }
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        "whoami" => {
            let as_json = rest.iter().any(|a| a == "--json");
            let id = caller_id.ok_or("TYRUS_ID is not set (are you running inside a Tyrus terminal?)")?;
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            match conn.request(&Request::WhoAmI { caller_id: id }).map_err(|e| e.to_string())? {
                Response::Terminal { terminal } => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&terminal).unwrap());
                    } else if let Some(name) = &terminal.name {
                        println!("#{} {name}", terminal.id);
                    } else {
                        println!("#{}", terminal.id);
                    }
                    Ok(0)
                }
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        "rename" | "name" => {
            let mut clear = false;
            let mut pos = Vec::new();
            for a in rest {
                if a == "--clear" {
                    clear = true;
                } else {
                    pos.push(a.as_str());
                }
            }
            let (target, new_name) = if clear {
                let t = pos.first().copied().unwrap_or("self");
                (Target::parse(t)?, None)
            } else {
                match pos.as_slice() {
                    [name] => (Target::SelfRef, Some((*name).to_string())),
                    [target, name] => (Target::parse(target)?, Some((*name).to_string())),
                    _ => return Err("usage: tyrus-ctl rename [target] <new-name> | --clear".into()),
                }
            };
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            match conn
                .request(&Request::RenameTerminal { target, name: new_name, caller_id })
                .map_err(|e| e.to_string())?
            {
                Response::Terminal { terminal } => {
                    if let Some(n) = terminal.name {
                        println!("#{} -> {n}", terminal.id);
                    } else {
                        println!("#{} (name cleared)", terminal.id);
                    }
                    Ok(0)
                }
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        "open" | "new" => {
            let mut name = None;
            let mut split = None;
            let mut cwd = None;
            let mut shell = None;
            let mut focus = false;
            let mut as_json = false;
            let mut command: Option<Vec<String>> = None;
            let mut j = 0;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--name" | "-n" => {
                        name = Some(rest.get(j + 1).ok_or("--name requires a value")?.clone());
                        j += 2;
                    }
                    "--split" => {
                        split = Some(parse_split(rest.get(j + 1).ok_or("--split requires a value")?)?);
                        j += 2;
                    }
                    "--right" => {
                        split = Some(tyrus_proto::SplitHint::Right);
                        j += 1;
                    }
                    "--down" => {
                        split = Some(tyrus_proto::SplitHint::Down);
                        j += 1;
                    }
                    "--cwd" => {
                        cwd = Some(rest.get(j + 1).ok_or("--cwd requires a value")?.clone());
                        j += 2;
                    }
                    "--shell" => {
                        shell = Some(rest.get(j + 1).ok_or("--shell requires a value")?.clone());
                        j += 2;
                    }
                    "--focus" => {
                        focus = true;
                        j += 1;
                    }
                    "--json" => {
                        as_json = true;
                        j += 1;
                    }
                    "--cmd" | "--" => {
                        let tail: Vec<String> = rest[j + 1..].to_vec();
                        if !tail.is_empty() {
                            command = Some(tail);
                        }
                        break;
                    }
                    other => return Err(format!("unknown option for open: {other}")),
                }
            }
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            let req = Request::OpenTerminal {
                name,
                cwd,
                shell,
                command,
                split,
                cols: None,
                rows: None,
                cell_px: None,
                scrollback: None,
                env: Vec::new(),
                origin_id: caller_id,
                focus,
                theme: None,
                from_gui: false,
            };
            match conn.request(&req).map_err(|e| e.to_string())? {
                Response::Terminal { terminal } => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&terminal).unwrap());
                    } else if let Some(n) = terminal.name {
                        println!("{} ({n})", terminal.id);
                    } else {
                        println!("{}", terminal.id);
                    }
                    Ok(0)
                }
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        "send" => {
            let mut enter = false;
            let mut paste = false;
            let mut pos = Vec::new();
            for a in rest {
                match a.as_str() {
                    "--enter" | "-e" => enter = true,
                    "--paste" => paste = true,
                    other => pos.push(other),
                }
            }
            if pos.len() < 2 {
                return Err("usage: tyrus-ctl send <target> <text> [--enter] [--paste]".into());
            }
            let target = Target::parse(pos[0])?;
            let text = pos[1..].join(" ");
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            match conn
                .request(&Request::SendInput {
                    target,
                    caller_id,
                    text: Some(text),
                    raw_bytes: None,
                    enter,
                    paste,
                })
                .map_err(|e| e.to_string())?
            {
                Response::Ok => Ok(0),
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        "read" => {
            let mut target_s = None;
            let mut lines = None;
            let mut since_seq = None;
            let mut include_ansi = false;
            let mut visible_only = false;
            let mut as_json = false;
            let mut j = 0;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--lines" | "-n" => {
                        lines = Some(rest.get(j + 1).ok_or("--lines requires a number")?.parse::<usize>().map_err(|_| "invalid --lines")?);
                        j += 2;
                    }
                    "--since" => {
                        since_seq = Some(rest.get(j + 1).ok_or("--since requires a number")?.parse::<u64>().map_err(|_| "invalid --since")?);
                        j += 2;
                    }
                    "--ansi" => {
                        include_ansi = true;
                        j += 1;
                    }
                    "--visible" => {
                        visible_only = true;
                        j += 1;
                    }
                    "--json" => {
                        as_json = true;
                        j += 1;
                    }
                    other if !other.starts_with('-') && target_s.is_none() => {
                        target_s = Some(other);
                        j += 1;
                    }
                    other => return Err(format!("unknown option for read: {other}")),
                }
            }
            let target = Target::parse(target_s.unwrap_or("self"))?;
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            match conn
                .request(&Request::ReadOutput { target, caller_id, lines, since_seq, include_ansi, visible_only })
                .map_err(|e| e.to_string())?
            {
                Response::Read(r) => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&r).unwrap());
                    } else if !r.text.is_empty() {
                        println!("{}", r.text);
                    }
                    Ok(0)
                }
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        "wait" => {
            let mut target_s = None;
            let mut until = Vec::new();
            let mut pattern = None;
            let mut timeout_secs = 60.0f64;
            let mut since_seq = None;
            let mut tail_lines = 40usize;
            let mut as_json = false;
            let mut j = 0;
            while j < rest.len() {
                match rest[j].as_str() {
                    "--until" => {
                        let val = rest.get(j + 1).ok_or("--until requires comma-separated states")?;
                        for part in val.split(',') {
                            if !part.trim().is_empty() {
                                until.push(WaitCondition::parse(part)?);
                            }
                        }
                        j += 2;
                    }
                    "--match" => {
                        pattern = Some(rest.get(j + 1).ok_or("--match requires a pattern")?.clone());
                        j += 2;
                    }
                    "--timeout" => {
                        timeout_secs = rest.get(j + 1).ok_or("--timeout requires seconds")?.parse::<f64>().map_err(|_| "invalid --timeout")?;
                        j += 2;
                    }
                    "--since" => {
                        since_seq = Some(rest.get(j + 1).ok_or("--since requires a number")?.parse::<u64>().map_err(|_| "invalid --since")?);
                        j += 2;
                    }
                    "--tail" => {
                        tail_lines = rest.get(j + 1).ok_or("--tail requires a number")?.parse::<usize>().map_err(|_| "invalid --tail")?;
                        j += 2;
                    }
                    "--json" => {
                        as_json = true;
                        j += 1;
                    }
                    other if !other.starts_with('-') && target_s.is_none() => {
                        target_s = Some(other);
                        j += 1;
                    }
                    other => return Err(format!("unknown option for wait: {other}")),
                }
            }
            let target = Target::parse(target_s.ok_or("usage: tyrus-ctl wait <target> [--until ...] [--match ...]")?)?;
            if until.is_empty() && pattern.is_none() {
                until = vec![WaitCondition::Done, WaitCondition::Waiting, WaitCondition::Error, WaitCondition::Exit];
            }
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            match conn
                .request(&Request::WaitTerminal {
                    target,
                    caller_id,
                    until,
                    pattern,
                    timeout_ms: (timeout_secs.clamp(0.1, 3600.0) * 1000.0) as u64,
                    since_seq,
                    tail_lines,
                })
                .map_err(|e| e.to_string())?
            {
                Response::Wait(w) => {
                    if as_json {
                        println!("{}", serde_json::to_string_pretty(&w).unwrap());
                    } else if !w.tail.is_empty() {
                        println!("{}", w.tail);
                    }
                    Ok(if w.timed_out { 124 } else { 0 })
                }
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        "watch" => {
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            match conn.request(&Request::WatchEvents { caller_id }).map_err(|e| e.to_string())? {
                Response::Ok => {}
                Response::Error { message } => return Err(message),
                other => return Err(format!("unexpected response: {other:?}")),
            }
            while let Ok(Response::Event(ev)) = conn.recv() {
                println!("{}", serde_json::to_string(&ev).unwrap());
            }
            Ok(0)
        }
        "focus" => {
            let target = Target::parse(rest.first().map(String::as_str).ok_or("usage: tyrus-ctl focus <target>")?)?;
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            match conn.request(&Request::FocusTerminal { target, caller_id }).map_err(|e| e.to_string())? {
                Response::Ok => Ok(0),
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        "close" => {
            let target = Target::parse(rest.first().map(String::as_str).ok_or("usage: tyrus-ctl close <target>")?)?;
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            match conn.request(&Request::CloseTerminal { target, caller_id }).map_err(|e| e.to_string())? {
                Response::Ok => Ok(0),
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        "detach" => {
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            match conn.request(&Request::DetachAll).map_err(|e| e.to_string())? {
                Response::Ok => Ok(0),
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        "quit" | "shutdown" => {
            let mut conn = CtlConn::connect(&session, ClientKind::Cli).map_err(|e| e.to_string())?;
            match conn.request(&Request::Shutdown).map_err(|e| e.to_string())? {
                Response::Ok => Ok(0),
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            }
        }
        other => Err(format!("unknown command '{other}' (run 'tyrus-ctl --help')")),
    }
}

fn run_setup(rest: &[String]) -> Result<i32, String> {
    let mut status_only = false;
    let mut remove = false;
    let mut as_json = false;
    let mut agent_filter: Option<AgentKind> = None;

    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--status" | "-s" => {
                status_only = true;
                i += 1;
            }
            "--remove" | "--uninstall" | "--disconnect" => {
                remove = true;
                i += 1;
            }
            "--json" => {
                as_json = true;
                i += 1;
            }
            "--all" => {
                i += 1;
            }
            "--agent" | "-a" => {
                let val = rest.get(i + 1).ok_or("--agent requires a value")?;
                agent_filter = Some(AgentKind::parse(val)?);
                i += 2;
            }
            a if a.starts_with("--agent=") => {
                let val = a.strip_prefix("--agent=").unwrap_or("");
                agent_filter = Some(AgentKind::parse(val)?);
                i += 1;
            }
            "-h" | "--help" => {
                println!(
                    "usage: tyrus-ctl setup [--status|--remove] [--agent antigravity|claude-code|codex|gemini-cli|opencode] [--json]"
                );
                return Ok(0);
            }
            other => return Err(format!("unknown setup option '{other}'")),
        }
    }

    let mut targets = agents::detect_agents();
    if let Some(kind) = agent_filter {
        targets.retain(|a| a.kind == kind);
        if targets.is_empty() && !status_only && !remove {
            let explicit = agents::target_agent(kind, AgentScope::Native).map_err(|e| e.to_string())?;
            targets.push(explicit);
        }
    }

    if status_only {
        if as_json {
            println!("{}", serde_json::to_string_pretty(&targets).unwrap());
        } else {
            print_agent_statuses(&targets);
        }
        return Ok(0);
    }

    if targets.is_empty() {
        if as_json {
            println!("[]");
        } else {
            println!("No supported coding agents detected.");
            println!(
                "You can still configure one explicitly: tyrus-ctl setup --agent antigravity|claude-code|codex|gemini-cli|opencode"
            );
        }
        return Ok(0);
    }

    let mut updated = Vec::with_capacity(targets.len());
    for mut agent in targets {
        if remove {
            agents::disconnect_agent(&agent)
                .map_err(|e| format!("failed to disconnect {} ({}): {e}", agent.kind.display_name(), agent.scope.label()))?;
            agent.connected = false;
        } else {
            agents::connect_agent(&agent)
                .map_err(|e| format!("failed to connect {} ({}): {e}", agent.kind.display_name(), agent.scope.label()))?;
            agent.connected = true;
        }
        updated.push(agent);
    }

    if as_json {
        println!("{}", serde_json::to_string_pretty(&updated).unwrap());
    } else {
        let verb = if remove { "Disconnected" } else { "Connected" };
        for a in &updated {
            println!("{verb:<12} {:<14} {:<16} {}", a.kind.display_name(), a.scope.label(), a.display_path);
        }
        if !remove {
            println!("\nRestart open agent sessions so they load the new 'tyrus' MCP tools.");
        }
    }
    Ok(0)
}

fn print_agent_statuses(list: &[AgentStatus]) {
    if list.is_empty() {
        println!("(no supported coding agents detected)");
        return;
    }
    println!("{:<14} {:<16} {:<12} CONFIG", "AGENT", "ENVIRONMENT", "STATUS");
    for a in list {
        let state = if a.connected { "connected" } else { "not connected" };
        println!("{:<14} {:<16} {:<12} {}", a.kind.display_name(), a.scope.label(), state, a.display_path);
    }
}

fn print_terminals(list: &[TerminalInfo]) {
    if list.is_empty() {
        println!("(no open terminals)");
        return;
    }
    let has_panes = list.iter().any(|t| t.pane.is_some());
    if has_panes {
        println!("{:<4} {:<16} {:<10} {:<12} {:<14} CWD", "ID", "NAME", "STATUS", "PANE", "SHELL");
    } else {
        println!("{:<4} {:<16} {:<10} {:<14} CWD", "ID", "NAME", "STATUS", "SHELL");
    }
    for t in list {
        let id = if t.is_self { format!("*{}", t.id) } else { t.id.to_string() };
        let name = t.name.as_deref().unwrap_or("-");
        let status = match t.status.state {
            StatusKind::Idle => "idle",
            StatusKind::Working => "working",
            StatusKind::Waiting => "waiting",
            StatusKind::Done => "done",
            StatusKind::Error => "error",
        };
        let cwd = t.cwd.as_deref().unwrap_or("");
        if has_panes {
            let pane = match (&t.pane, t.visible) {
                (Some(p), true) => p.as_str(),
                (Some(p), false) => {
                    println!("{id:<4} {name:<16} {status:<10} {:<12} {:<14} {cwd}", format!("{p} (bg)"), t.shell_name);
                    continue;
                }
                (None, _) => "-",
            };
            println!("{id:<4} {name:<16} {status:<10} {pane:<12} {:<14} {cwd}", t.shell_name);
        } else {
            println!("{id:<4} {name:<16} {status:<10} {:<14} {cwd}", t.shell_name);
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tyrus_daemon::{DaemonConfig, start_daemon};

    static CLI_SEQ: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn cli_end_to_end_open_rename_send_wait_read_close() {
        let session = format!("cli-test-{}-{}", std::process::id(), CLI_SEQ.fetch_add(1, Ordering::Relaxed));
        let handle = start_daemon(DaemonConfig {
            session: session.clone(),
            enable_tcp: false,
            auto_exit_when_empty: false,
        })
        .unwrap();

        let s = |args: &[&str]| -> Result<i32, String> {
            let mut full = vec!["--session".to_string(), session.clone()];
            full.extend(args.iter().map(|a| a.to_string()));
            run(&full)
        };

        assert_eq!(s(&["open", "--name", "worker", "--cmd", "/bin/sh"]).unwrap(), 0);
        assert_eq!(s(&["list", "--json"]).unwrap(), 0);
        assert_eq!(s(&["rename", "worker", "builder"]).unwrap(), 0);
        assert_eq!(s(&["send", "builder", "echo CLI_ROUNDTRIP_42", "--enter"]).unwrap(), 0);
        assert_eq!(s(&["wait", "builder", "--match", "CLI_ROUNDTRIP_42", "--timeout", "5"]).unwrap(), 0);
        assert_eq!(s(&["read", "builder", "--lines", "20"]).unwrap(), 0);
        assert_eq!(s(&["close", "builder"]).unwrap(), 0);

        handle.shutdown();
    }
}
