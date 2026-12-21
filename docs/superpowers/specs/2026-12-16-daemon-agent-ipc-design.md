# Persistent Daemon, Named Terminals & Agent IPC (CLI + MCP)

**Why:** Coding agents (Antigravity CLI, Claude Code, Codex CLI, Gemini CLI) live in terminals for hours and work best when sibling agents can discover each other, exchange prompts/outputs, and wait on each other's completion — while surviving accidental window closes without paying tmux's double-emulation cost.

## Design principles

1. **Zero double emulation:** The VT parser (`alacritty_terminal::Term`), scrollback, PTY/ConPTY, `OscScanner`, and `OSC 7501` status live **once**, inside `tyrus-daemon`. The GPUI window is a lightweight renderer receiving compact viewport snapshots and `damage()` row deltas.
2. **Lowest resource footprint:** `tyrus-proto`, `tyrus-engine`, `tyrus-daemon`, and `tyrus-ctl` have **zero GPUI, zero GPU, zero syntect, and zero tokio** dependencies. Everything is event-driven (`std::io` + OS threads / overlapped I/O / `polling`) with zero idle polling timers. The daemon auto-exits when no terminals remain (or when closing with `on_close = "quit"`).
3. **Human & agent-first identity (not tmux jargon):** Every terminal gets a stable numeric ID (`1`, `2`, `3`, … — never renumbered on close so concurrent agents never misaddress a terminal) and an optional unique human name (`backend`, `reviewer`, `tests`). Both `reviewer` and `2` address the same terminal.
4. **Cross-platform + ultra-fast WSL:**
   - **Linux & macOS:** Unix domain socket (`$XDG_RUNTIME_DIR/tyrus/daemon.sock` or cache/runtime dir, mode `0600`).
   - **Windows:** User-scoped Named Pipe (`\\.\pipe\tyrus-<user>-<session>`) + optional loopback TCP (`127.0.0.1:<ephemeral>` with 256-bit secret token in runtime metadata) for mirrored-mode WSL2.
   - **WSL2 (both NAT & mirrored):**
     - `tyrus-ctl.exe mcp` runs once per agent over WSL2 interop stdio pipe → **sub-millisecond** tool calls with zero firewall prompts and zero open ports.
     - `tyrus-ctl` CLI inside WSL checks: (a) local Unix socket bridge (`~/.cache/tyrus/wsl-bridge.sock`), (b) mirrored loopback TCP + token, or (c) direct `tyrus-ctl.exe` interop / lazy on-demand bridge (`tyrus-ctl bridge`, auto-exits after idle timeout).
   - `WSLENV` (`wsl_hook`) automatically propagates `TYRUS_ID/u`, `TYRUS_SESSION/u`, `TYRUS_CTL/pu`, and runtime metadata paths into every WSL tab and `wsl` subshell.

## Crate Architecture

| Crate | Purpose | Dependencies |
|---|---|---|
| `tyrus-proto` | Wire protocol (Control JSON-RPC + compact Viewport Snapshot/Delta), target resolution (`id` or `name`), cross-platform IPC transport (Unix socket / Windows Named Pipe / authenticated loopback), runtime discovery file. | `serde`, `serde_json`, `windows` (Win32 pipes) |
| `tyrus-engine` | Headless terminal engine extracted from `tyrus-term`: `Engine`, `ConPTY`, `OscScanner`, `status` (OSC 7501), `env` (with `TYRUS_ID`/`TYRUS_SESSION`/`TYRUS_CTL` allowlist), `shells`, `wsl_hook`, RGB palette abstraction. | `alacritty_terminal`, `futures`, `polling`, `log`, `dirs`, `windows` |
| `tyrus-daemon` | Headless session daemon (`tyrus-daemon` binary + library). Owns sessions, live `Engine`s, `Term` grids, `output_seq` monotonic sequence numbers, `wait`/`watch` subscribers, layout storage, and viewport delta streaming. | `tyrus-proto`, `tyrus-engine`, `alacritty_terminal`, `serde`, `serde_json`, `log`, `env_logger` |
| `tyrus-ctl` | Lightweight CLI + built-in MCP stdio server (`tyrus-ctl mcp`) + WSL fast local bridge (`tyrus-ctl bridge`). | `tyrus-proto`, `serde`, `serde_json` |
| `tyrus-term` | Re-exports `tyrus-engine` types; `TerminalView` supports both local `Engine` and daemon-attached `RemoteTerminal` (rendering from cached viewport cells + sending raw input/resize/scroll/find to daemon). | Existing + `tyrus-proto`, `tyrus-engine` |
| `tyrus` / `tyrus-ui` | Auto-starts/attaches to `tyrus-daemon`, syncs remote `open`/`close`/`focus`/`rename` commands into live `PaneGroup`, adds tab rename UX, `Settings::on_close` (`ask`/`detach`/`quit`), and smart close modal. | Existing + `tyrus-proto` |

## Identity & Addressing

- Each terminal has:
  - `id: u32` — monotonically increasing per daemon session (`1, 2, 3, ...`), never reused while session lives.
  - `name: Option<String>` — optional unique label (`[a-zA-Z0-9._-]`, max 48 chars, case-insensitive uniqueness).
  - `title: String` — dynamic OSC title (fallback when unnamed).
  - `cwd: Option<String>`, `shell_id: String`, `shell_name: String`.
  - `status: TerminalStatus` — from `OSC 7501` (`idle | working | waiting | done | error`, optional `progress`, `kind`, `msg`, `app`).
  - `output_seq: u64` — incremented on every output chunk, enabling delta reads (`read --since <seq>`).
  - `busy: bool` — heuristic (`working`/`waiting` status, or active non-shell child / recent output / alt-screen) used by the smart close guard.
- Target parsing:
  - `"self"` (or omitted for `whoami`/`rename`) → resolves via `TYRUS_ID`.
  - Pure digits (e.g. `"2"`) → resolves by `id`.
  - Otherwise → case-insensitive match against `name`.

## CLI & MCP Surface

Shared verbs across `tyrus-ctl` and `tyrus-ctl mcp`:

- `list` / `list_terminals`: Returns all terminals (`id`, `name`, `title`, `cwd`, `shell`, `status`, `status_msg`, `progress`, `output_seq`, `self`, `exited`).
- `whoami` / `whoami`: Live `id`, `name`, `cwd`, `status` of the calling terminal.
- `rename <target> <name>` / `rename_terminal`: Sets or clears (`--clear`) a terminal's name.
- `open` / `open_terminal`: Opens a new terminal (`--name`, `--split right|down|tab`, `--cwd`, `--shell`, `--cmd`), returns created terminal metadata and notifies attached GUIs to add the tab/split live.
- `send <target> <text>` / `send_input`: Sends bytes/text to target PTY (`--enter`, `--paste` using target's bracketed-paste mode, `--raw`).
- `read <target>` / `read_output`: Reads clean resolved grid/scrollback text (`--lines`, `--since <seq>`, `--ansi`, `--visible`). Returns `{ text, output_seq, total_lines, truncated }`.
- `wait <target>` / `wait_terminal`: Event-driven wait until `--until done,waiting,error,prompt,exit,idle` and/or `--match <pattern>` with `--timeout <secs>`. Returns trigger reason + recent output lines.
- `watch`: Streams NDJSON events (`opened`, `closed`, `renamed`, `status`, `notify`, `cwd`, `exited`, `focused`).
- `focus <target>` / `focus_terminal`: Asks attached GUI to focus that terminal.
- `close <target>` / `close_terminal`: Closes the terminal and removes it from attached GUIs.
- `detach` / `quit`: Detaches GUI windows or cleanly terminates the daemon session.
- `mcp`: Runs an MCP stdio (JSON-RPC 2.0) server exposing the tools above.

## Window Close & Persistence UX

`Settings` gains:
- `on_close: String` — `"ask"` (default), `"detach"`, or `"quit"`.
- `daemon: bool` — `true` (default); allows disabling background daemon completely if desired.

Close flow when the user clicks `X` on the last window:
1. If `daemon == false` → normal immediate close.
2. If no terminal is busy (all shells idle/exited and no active `working`/`waiting` status) → close silently and shut down daemon (`0 MB` left behind).
3. If active processes/agents exist:
   - `on_close == "detach"` → close window immediately, keep daemon alive.
   - `on_close == "quit"` → shut down daemon and close window immediately.
   - `on_close == "ask"` → show a compact overlay dialog:
     - Summary of running terminals / active agents.
     - **[Keep in background (Detach)]**, **[Close all (Quit)]**, **[Cancel]**.
     - Checkbox: **Remember my choice** (persists `on_close` to `settings.toml`, changeable anytime in **Settings › Terminal**).
4. Command Palette (`Super+P`) always exposes **Detach window**, **Quit session**, and **Rename terminal** regardless of the saved default.

## Verification Plan

1. Unit & integration tests in `tyrus-proto`, `tyrus-engine`, `tyrus-daemon`, and `tyrus-ctl`:
   - Framing & target resolution (`id`, case-insensitive `name`, uniqueness, `"self"`).
   - Real multi-terminal daemon integration: spawn two real shells, name them `backend` and `reviewer`, exchange commands via `send`, read clean output + `since_seq` delta, verify event-driven `wait` on `OSC 7501` (`working` → `done`) and pattern match.
   - Detach & re-attach persistence test: attach client A, run command, disconnect client A, attach client B, verify live grid + scrollback + name preserved.
   - End-to-end MCP stdio JSON-RPC test (`initialize`, `tools/list`, `tools/call` for `list_terminals`, `open_terminal`, `send_input`, `read_output`, `wait_terminal`, `rename_terminal`, `close_terminal`).
2. Full Linux `cargo test --workspace`.
3. Windows MSVC cross-compilation verification: `cargo xwin build --profile fast --target x86_64-pc-windows-msvc -p tyrus -p tyrus-daemon -p tyrus-ctl`.
