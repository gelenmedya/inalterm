//! Built-in MCP stdio server (`tyrus-ctl mcp`):
//! speaks JSON-RPC 2.0 over newline-delimited stdin/stdout so any MCP-capable coding agent
//! (Antigravity CLI, Claude Code, Codex CLI, Gemini CLI) can discover, message, read, and wait on
//! sibling Tyrus terminals with sub-millisecond latency and zero extra daemons.

use std::io::{self, BufRead, Write};

use serde_json::{Value, json};
use tyrus_proto::naming::Target;
use tyrus_proto::paths;
use tyrus_proto::protocol::{ClientKind, Request, Response, SplitHint, WaitCondition};

use crate::client::CtlConn;

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

const MCP_INSTRUCTIONS: &str = "\
Tyrus is the terminal workspace hosting the user's open tabs and split panes. \
Whenever the user asks to message, inspect, wait on, or open another terminal, tab, split pane, side panel, \
or another AI agent running alongside you (for example: 'send a message to the other agent in the side panel', \
'ask the reviewer pane', 'check the right terminal', or 'open a split for tests'), use these Tyrus MCP tools \
automatically without asking which tool to run:\n\
1. Call `list_terminals` first to see all open terminals with their numeric `id`, optional human `name`, `title`, \
`cwd`, live `status`, `pane` position (e.g. 'left', 'right', 'top', 'bottom'), `visible` flag, and `is_self`.\n\
2. Prefer addressing a terminal by its `name` if set, otherwise by its numeric `id`. When the user says 'the other \
agent' or 'side panel', pick the visible non-self terminal (`!is_self && visible`), or the only `!is_self` terminal \
if there is just one; only ask for clarification if multiple candidates remain genuinely ambiguous.\n\
3. Use `send_input` (with `enter: true` by default) to deliver prompts or commands to the target terminal.\n\
4. When waiting for a reply or command completion, use `wait_terminal` (event-driven, zero polling) and then \
`read_output` with `since_seq` to read only newly produced lines.";

pub struct McpServer {
    session: String,
    caller_id: Option<u32>,
    conn: Option<CtlConn>,
}

impl McpServer {
    pub fn new(session: String, caller_id: Option<u32>) -> Self {
        Self { session, caller_id, conn: None }
    }

    fn request(&mut self, req: &Request) -> Result<Response, String> {
        if self.conn.is_none() {
            self.conn = Some(CtlConn::connect(&self.session, ClientKind::Mcp).map_err(|e| {
                format!(
                    "Tyrus is not running (could not connect to tyrus-daemon for session '{}': {e}). Open Tyrus with Background sessions enabled.",
                    self.session
                )
            })?);
        }
        if let Some(c) = self.conn.as_mut()
            && let Ok(resp) = c.request(req)
        {
            return Ok(resp);
        }
        // Reconnect once in case daemon restarted
        self.conn = None;
        let mut fresh = CtlConn::connect(&self.session, ClientKind::Mcp).map_err(|e| {
            format!(
                "Tyrus is not running (could not reconnect to tyrus-daemon for session '{}': {e}).",
                self.session
            )
        })?;
        let resp = fresh.request(req).map_err(|e| format!("daemon request failed: {e}"))?;
        self.conn = Some(fresh);
        Ok(resp)
    }

    /// Processes a single JSON-RPC 2.0 request line and returns an optional JSON-RPC response.
    pub fn handle_line(&mut self, line: &str) -> Option<Value> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        let msg: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("parse error: {e}") }
                }));
            }
        };

        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(Value::as_str).unwrap_or("");
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        // Notifications have no `id` and expect no response.
        let id = id?;

        let reply = match method {
            "initialize" => json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": { "name": "tyrus", "version": env!("CARGO_PKG_VERSION") },
                "instructions": MCP_INSTRUCTIONS
            }),
            "ping" => json!({}),
            "tools/list" => json!({ "tools": tool_definitions() }),
            "tools/call" => self.handle_tool_call(&params),
            other => {
                return Some(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32601, "message": format!("method not found: {other}") }
                }));
            }
        };

        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": reply
        }))
    }

    fn handle_tool_call(&mut self, params: &Value) -> Value {
        let name = params.get("name").and_then(Value::as_str).unwrap_or("");
        let args = params.get("arguments").cloned().unwrap_or_else(|| json!({}));

        match self.dispatch_tool(name, &args) {
            Ok(value) => {
                let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                })
            }
            Err(err) => json!({
                "content": [{ "type": "text", "text": err }],
                "isError": true
            }),
        }
    }

    fn dispatch_tool(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        match name {
            "list_terminals" => match self.request(&Request::ListTerminals { caller_id: self.caller_id })? {
                Response::Terminals { terminals } => serde_json::to_value(terminals).map_err(|e| e.to_string()),
                Response::Error { message } => Err(message),
                other => Err(format!("unexpected response: {other:?}")),
            },
            "whoami" => {
                let id = self
                    .caller_id
                    .ok_or_else(|| "TYRUS_ID is not set in this environment".to_string())?;
                match self.request(&Request::WhoAmI { caller_id: id })? {
                    Response::Terminal { terminal } => serde_json::to_value(terminal).map_err(|e| e.to_string()),
                    Response::Error { message } => Err(message),
                    other => Err(format!("unexpected response: {other:?}")),
                }
            }
            "open_terminal" => {
                let split = args
                    .get("split")
                    .and_then(Value::as_str)
                    .map(parse_split)
                    .transpose()?;
                let command = args.get("command").and_then(|v| {
                    if let Some(arr) = v.as_array() {
                        Some(arr.iter().filter_map(Value::as_str).map(String::from).collect())
                    } else {
                        v.as_str().map(|s| vec![s.to_string()])
                    }
                });
                let req = Request::OpenTerminal {
                    name: args.get("name").and_then(Value::as_str).map(String::from),
                    cwd: args.get("cwd").and_then(Value::as_str).map(String::from),
                    shell: args.get("shell").and_then(Value::as_str).map(String::from),
                    command,
                    split,
                    cols: None,
                    rows: None,
                    cell_px: None,
                    scrollback: None,
                    env: Vec::new(),
                    origin_id: self.caller_id,
                    focus: args.get("focus").and_then(Value::as_bool).unwrap_or(false),
                    theme: None,
                    from_gui: false,
                };
                match self.request(&req)? {
                    Response::Terminal { terminal } => serde_json::to_value(terminal).map_err(|e| e.to_string()),
                    Response::Error { message } => Err(message),
                    other => Err(format!("unexpected response: {other:?}")),
                }
            }
            "rename_terminal" => {
                let target = Target::parse(args.get("target").and_then(Value::as_str).unwrap_or("self"))?;
                let new_name = args.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from);
                match self.request(&Request::RenameTerminal { target, name: new_name, caller_id: self.caller_id })? {
                    Response::Terminal { terminal } => serde_json::to_value(terminal).map_err(|e| e.to_string()),
                    Response::Error { message } => Err(message),
                    other => Err(format!("unexpected response: {other:?}")),
                }
            }
            "send_input" => {
                let target_s = args
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing required parameter 'target'".to_string())?;
                let target = Target::parse(target_s)?;
                let text = args.get("text").and_then(Value::as_str).map(String::from);
                let enter = args.get("enter").and_then(Value::as_bool).unwrap_or(true);
                let paste = args.get("paste").and_then(Value::as_bool).unwrap_or(false);
                match self.request(&Request::SendInput {
                    target,
                    caller_id: self.caller_id,
                    text,
                    raw_bytes: None,
                    enter,
                    paste,
                })? {
                    Response::Ok => Ok(json!({ "ok": true })),
                    Response::Error { message } => Err(message),
                    other => Err(format!("unexpected response: {other:?}")),
                }
            }
            "read_output" => {
                let target_s = args
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing required parameter 'target'".to_string())?;
                let target = Target::parse(target_s)?;
                let lines = args.get("lines").and_then(Value::as_u64).map(|n| n as usize);
                let since_seq = args.get("since_seq").and_then(Value::as_u64);
                let include_ansi = args.get("include_ansi").and_then(Value::as_bool).unwrap_or(false);
                let visible_only = args.get("visible_only").and_then(Value::as_bool).unwrap_or(false);
                match self.request(&Request::ReadOutput {
                    target,
                    caller_id: self.caller_id,
                    lines,
                    since_seq,
                    include_ansi,
                    visible_only,
                })? {
                    Response::Read(r) => serde_json::to_value(r).map_err(|e| e.to_string()),
                    Response::Error { message } => Err(message),
                    other => Err(format!("unexpected response: {other:?}")),
                }
            }
            "wait_terminal" => {
                let target_s = args
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing required parameter 'target'".to_string())?;
                let target = Target::parse(target_s)?;
                let mut until = Vec::new();
                if let Some(arr) = args.get("until").and_then(Value::as_array) {
                    for v in arr {
                        if let Some(s) = v.as_str() {
                            until.push(WaitCondition::parse(s)?);
                        }
                    }
                }
                let pattern = args.get("pattern").and_then(Value::as_str).map(String::from);
                if until.is_empty() && pattern.is_none() {
                    until = vec![WaitCondition::Done, WaitCondition::Waiting, WaitCondition::Error, WaitCondition::Exit];
                }
                let timeout_secs = args.get("timeout_secs").and_then(Value::as_f64).unwrap_or(60.0);
                let timeout_ms = (timeout_secs.clamp(0.1, 3600.0) * 1000.0) as u64;
                let since_seq = args.get("since_seq").and_then(Value::as_u64);
                let tail_lines = args.get("tail_lines").and_then(Value::as_u64).unwrap_or(40) as usize;
                match self.request(&Request::WaitTerminal {
                    target,
                    caller_id: self.caller_id,
                    until,
                    pattern,
                    timeout_ms,
                    since_seq,
                    tail_lines,
                })? {
                    Response::Wait(w) => serde_json::to_value(w).map_err(|e| e.to_string()),
                    Response::Error { message } => Err(message),
                    other => Err(format!("unexpected response: {other:?}")),
                }
            }
            "focus_terminal" => {
                let target_s = args
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing required parameter 'target'".to_string())?;
                let target = Target::parse(target_s)?;
                match self.request(&Request::FocusTerminal { target, caller_id: self.caller_id })? {
                    Response::Ok => Ok(json!({ "ok": true })),
                    Response::Error { message } => Err(message),
                    other => Err(format!("unexpected response: {other:?}")),
                }
            }
            "close_terminal" => {
                let target_s = args
                    .get("target")
                    .and_then(Value::as_str)
                    .ok_or_else(|| "missing required parameter 'target'".to_string())?;
                let target = Target::parse(target_s)?;
                match self.request(&Request::CloseTerminal { target, caller_id: self.caller_id })? {
                    Response::Ok => Ok(json!({ "ok": true })),
                    Response::Error { message } => Err(message),
                    other => Err(format!("unexpected response: {other:?}")),
                }
            }
            other => Err(format!("unknown tool: {other}")),
        }
    }
}

pub fn run_mcp_stdio(session: &str) -> io::Result<()> {
    let caller_id = paths::current_terminal_id();
    let mut server = McpServer::new(session.to_string(), caller_id);
    let stdin = io::stdin();
    let mut stdout = io::stdout().lock();

    for line in stdin.lock().lines() {
        let line = line?;
        if let Some(resp) = server.handle_line(&line) {
            let s = serde_json::to_string(&resp).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            writeln!(stdout, "{s}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

pub fn parse_split(s: &str) -> Result<SplitHint, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "tab" => Ok(SplitHint::Tab),
        "right" => Ok(SplitHint::Right),
        "down" => Ok(SplitHint::Down),
        "left" => Ok(SplitHint::Left),
        "up" => Ok(SplitHint::Up),
        other => Err(format!("unknown split direction '{other}' (expected tab, right, down, left, up)")),
    }
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "list_terminals",
            "description": "List all open terminals, tabs, and split panes in the user's Tyrus workspace. Call this first whenever the user refers to another terminal, side panel, split pane, or another AI agent running alongside you. Returns each terminal's numeric id, optional human name (e.g. 'backend', 'reviewer'), title, cwd, live status, spatial pane position ('left', 'right', 'top', 'bottom'), whether it is currently visible/focused, and is_self.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "whoami",
            "description": "Return the calling terminal's own numeric id, custom name, pane position, cwd, and status.",
            "inputSchema": { "type": "object", "properties": {}, "additionalProperties": false }
        },
        {
            "name": "open_terminal",
            "description": "Open a new Tyrus terminal tab or split pane (e.g. 'right' or 'down'), optionally giving it a human name (e.g. 'reviewer', 'tests') and launching an agent or command inside it.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": { "type": "string", "description": "Optional unique name (letters, digits, '.', '_', '-')" },
                    "split": { "type": "string", "enum": ["tab", "right", "down", "left", "up"], "description": "Where to place the terminal in the window" },
                    "cwd": { "type": "string", "description": "Working directory" },
                    "shell": { "type": "string", "description": "Shell profile id (e.g. 'pwsh', 'wsl:Ubuntu', 'bash', 'zsh')" },
                    "command": { "type": "array", "items": { "type": "string" }, "description": "Optional command argv to run instead of the default shell" },
                    "focus": { "type": "boolean", "description": "Focus the new terminal in the GUI" }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "rename_terminal",
            "description": "Assign or clear a terminal's custom human name (e.g. name terminal 2 as 'reviewer' or 'backend') so you and the user can refer to it by name.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Terminal name, numeric id (e.g. '2'), or 'self'" },
                    "name": { "type": ["string", "null"], "description": "New name, or null/empty to clear" }
                },
                "required": ["target"],
                "additionalProperties": false
            }
        },
        {
            "name": "send_input",
            "description": "Send a message, prompt, or command to another Tyrus terminal or AI agent open in another tab or split pane. Address target by its human name (e.g. 'reviewer') or numeric id (e.g. '2') from list_terminals.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Target terminal name or numeric id" },
                    "text": { "type": "string", "description": "Message, prompt, or command to type into the target terminal" },
                    "enter": { "type": "boolean", "default": true, "description": "Press Enter after text" },
                    "paste": { "type": "boolean", "default": false, "description": "Use bracketed paste when supported by the target program" }
                },
                "required": ["target", "text"],
                "additionalProperties": false
            }
        },
        {
            "name": "read_output",
            "description": "Read clean recent output or replies from another Tyrus terminal or agent pane. Pass since_seq from a previous read/wait to fetch only newly produced lines and save tokens.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Target terminal name, numeric id, or 'self'" },
                    "lines": { "type": "integer", "default": 200, "description": "Max lines from the bottom" },
                    "since_seq": { "type": "integer", "description": "Only return output produced after this output_seq" },
                    "visible_only": { "type": "boolean", "default": false },
                    "include_ansi": { "type": "boolean", "default": false }
                },
                "required": ["target"],
                "additionalProperties": false
            }
        },
        {
            "name": "wait_terminal",
            "description": "Event-driven wait until another terminal or AI agent finishes responding, reaches an OSC 7501 status (done, waiting, error, idle), returns to a shell prompt, exits, or prints a matching text pattern. Always prefer this over sleep/polling loops.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": { "type": "string", "description": "Target terminal name or numeric id" },
                    "until": { "type": "array", "items": { "type": "string", "enum": ["done", "waiting", "error", "idle", "prompt", "exit"] } },
                    "pattern": { "type": "string", "description": "Substring to wait for in new output" },
                    "timeout_secs": { "type": "number", "default": 60 },
                    "since_seq": { "type": "integer", "description": "Only match output produced after this output_seq" },
                    "tail_lines": { "type": "integer", "default": 40 }
                },
                "required": ["target"],
                "additionalProperties": false
            }
        },
        {
            "name": "focus_terminal",
            "description": "Bring UI focus to the specified Tyrus terminal or pane.",
            "inputSchema": {
                "type": "object",
                "properties": { "target": { "type": "string" } },
                "required": ["target"],
                "additionalProperties": false
            }
        },
        {
            "name": "close_terminal",
            "description": "Close a Tyrus terminal by name or numeric id.",
            "inputSchema": {
                "type": "object",
                "properties": { "target": { "type": "string" } },
                "required": ["target"],
                "additionalProperties": false
            }
        }
    ])
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tyrus_daemon::{DaemonConfig, start_daemon};

    static SEQ: AtomicUsize = AtomicUsize::new(0);

    #[test]
    fn mcp_end_to_end_named_agent_conversation() {
        let session = format!("mcp-test-{}-{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed));
        let handle = start_daemon(DaemonConfig {
            session: session.clone(),
            enable_tcp: false,
            auto_exit_when_empty: false,
        })
        .unwrap();

        let mut mcp = McpServer::new(session, Some(1));

        // 1. initialize
        let init = mcp.handle_line(r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#).unwrap();
        assert_eq!(init["result"]["serverInfo"]["name"], "tyrus");
        assert!(init["result"]["instructions"].as_str().unwrap().contains("list_terminals"));

        // 2. tools/list
        let list_tools = mcp.handle_line(r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#).unwrap();
        let tools = list_tools["result"]["tools"].as_array().unwrap();
        assert!(tools.iter().any(|t| t["name"] == "send_input"));
        assert!(tools.iter().any(|t| t["name"] == "wait_terminal"));

        // 3. open_terminal named "reviewer"
        let open = mcp
            .handle_line(
                r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"open_terminal","arguments":{"name":"reviewer","command":["/bin/sh"]}}}"#,
            )
            .unwrap();
        assert_eq!(open["result"]["isError"], false);
        let opened: Value = serde_json::from_str(open["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(opened["id"], 1);
        assert_eq!(opened["name"], "reviewer");

        // 4. send_input to "reviewer" and wait_terminal for output pattern
        let send = mcp
            .handle_line(
                r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"send_input","arguments":{"target":"reviewer","text":"echo MCP_WORKS_OK","enter":true}}}"#,
            )
            .unwrap();
        assert_eq!(send["result"]["isError"], false);

        let wait = mcp
            .handle_line(
                r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"wait_terminal","arguments":{"target":"reviewer","pattern":"MCP_WORKS_OK","timeout_secs":5}}}"#,
            )
            .unwrap();
        assert_eq!(wait["result"]["isError"], false);
        let waited: Value = serde_json::from_str(wait["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(waited["timed_out"], false);
        assert!(waited["tail"].as_str().unwrap().contains("MCP_WORKS_OK"));

        // 5. close_terminal by name
        let close = mcp
            .handle_line(
                r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"close_terminal","arguments":{"target":"reviewer"}}}"#,
            )
            .unwrap();
        assert_eq!(close["result"]["isError"], false);

        handle.shutdown();
    }
}
