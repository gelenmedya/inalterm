<p align="center">
  <picture>
    <source media="(prefers-color-scheme: light)" srcset="crates/tyrus/assets/icon-light.svg">
    <img alt="Tyrus logo" src="crates/tyrus/assets/icon.svg" width="144">
  </picture>
</p>

<h1 align="center">Tyrus</h1>

<p align="center">
  <b>A terminal workspace for Windows that keeps up with your agents.</b><br>
  Splits, title-bar tabs, a WSL-aware file tree, built-in Markdown &amp; Kanban boards, image preview, and live glass — on Windows Terminal's own ConPTY.<br>
  Written in Rust with GPUI.
</p>

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>0.12 s</h3>to print 20,000 lines<br><sub>the window keeps drawing throughout</sub></td>
    <td align="center" width="25%"><h3>44 ms</h3>to paste a 4K screenshot<br><sub>as the path of a PNG, off the UI thread</sub></td>
    <td align="center" width="25%"><h3>½ the CPU</h3>under a flood of output<br><sub>bundled ConPTY 1.25 against Windows' own</sub></td>
    <td align="center" width="25%"><h3>1/10th RAM</h3>for syntax highlighting<br><sub>Oniguruma instead of fancy-regex</sub></td>
  </tr>
</table>

<p align="center">
  <a href="https://github.com/tutkuofnight/tyrus/releases/latest"><img alt="Latest version" src="https://img.shields.io/github/v/release/tutkuofnight/tyrus?label=download&labelColor=232326&color=25c2c8"></a>
  <img alt="Windows 11, x64 and ARM64" src="https://img.shields.io/badge/Windows_11-x64_%7C_ARM64-3d3d44?labelColor=232326">
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-3d3d44?labelColor=232326"></a>
</p>

<p align="center">
  <a href="https://github.com/tutkuofnight/tyrus/releases/latest/download/tyrus-win-Setup.exe"><img alt="Download for Windows" src="https://img.shields.io/badge/Download_for_Windows-25C2C8?style=for-the-badge&logo=windows11&logoColor=white"></a>
</p>

> [!NOTE]
> Tyrus is **experimental**. It is used every day, but expect rough edges, and please
> [open an issue](https://github.com/tutkuofnight/tyrus/issues) when something looks or feels wrong.

<p align="center">
  <img alt="Tyrus workspace showing the compact title bar with active pane tabs and an agent waiting indicator, file tree on the left, terminal running cargo test and git log in the middle, and rendered Markdown preview on the right" src="docs/readme/markdown.png" width="100%">
</p>

## Built-in Markdown preview & editor

Click any `.md` file in the file tree to open it right beside your terminal — no window switching needed:

- **Live `Preview | Edit`** (<kbd>Ctrl</kbd>+<kbd>E</kbd>): renders frontmatter, headings, tables, local images, links, and syntax-highlighted code blocks.
- **Interactive checkboxes**: click a check box in preview mode to toggle `- [ ]` / `- [x]` directly in the file on disk.
- **Oniguruma syntax highlighting**: compiles patterns with Oniguruma instead of `fancy-regex`, cutting highlighting memory to roughly a tenth (e.g. 41 MB vs 158 MB across ten languages).
- **Safe autosave**: saves automatically, keeps existing LF/CRLF line endings untouched, and asks before overwriting changes made by another program or agent.
- **Built-in fallback editor**: when no terminal editor is installed, text and code files open directly in the panel's own editor.

## Obsidian-compatible Kanban boards

Any Markdown file with `kanban-plugin` in its frontmatter opens as an interactive Kanban board beside your terminal — or expanded over the panes while keeping your terminals running at their size.

<p align="center">
  <img alt="Tyrus showing an Obsidian-compatible Kanban board beside the terminal and file tree, with Backlog, In Progress with WIP limit 2/3, Done, tags, due dates, time badges, sub-checklists, and wiki-links" src="docs/readme/kanban.png" width="100%">
</p>

- **Full board workflow**: drag cards and lists, colour-coded lane headers, WIP limits (e.g. `In Progress (3)`), `**Complete**` done lists, search, filter, and archive.
- **Rich cards**: `#tags`, `@` date and `@@` time pickers (`@{YYYY-MM-DD}` / `@@{HH:mm}`), sub-checklists, and `[[note]]` wiki-links resolved inside the workspace/vault.
- **Lossless round-trip**: every untouched line, card, and setting is written back exactly as it was — the same files open cleanly in Obsidian's Kanban plugin. Turn an empty `.md` file into a board with a click.

## Click-to-open files, image preview & WSL file tree

Move through a project without leaving the terminal:

<p align="center">
  <img alt="Tyrus showing the expanded file tree on the left, terminal in the middle, and built-in image preview panel on the right with zoom controls and file dimensions" src="docs/readme/image-preview.png" width="100%">
</p>

- **Built-in image viewer**: click PNG, JPEG, GIF (animated), WebP, SVG, BMP or ICO files to inspect them beside your terminal with zoom, pan, fit-to-window, dimensions, file size, and live reload on disk changes.
- **Terminal editor tabs**: clicking a code or text file opens it in a dedicated tab using your `$VISUAL` / `$EDITOR` (or `nvim`, `vim`, `micro`, `nano`, or a custom command in **Settings › File tree**). Double-clicking binary/other files opens them with Windows' default app.
- **File tree follows WSL**: works seamlessly in WSL tabs (`bash` and `zsh`) and even when you type `wsl` inside PowerShell, tracking Linux directories via `\\wsl.localhost\...` and refreshing open folders automatically.
- **Drag & file ops**: rename, create, delete to Recycle Bin, copy paths, or drag a file onto a terminal (or from File Explorer) to insert its quoted path.

## Compact title bar & multi-pane status

- **Title-bar tabs**: the active pane's tabs sit right next to the Tyrus logo in the title bar, keeping vertical space for your terminal output. The maximize-pane button stays anchored at the right edge of the title bar so buttons never jump when splits open or close.
- **Live status across panes**: a program's OSC 7501 status (spinner while working, dot while waiting for input, fading check when done) and OSC 9 / OSC 777 notifications appear on tabs and in the status bar for background panes — click any indicator to jump straight to the tab that needs you.

## Made for agents in the terminal

Coding agents such as Claude Code, Codex CLI, Gemini CLI and Antigravity CLI live in a terminal for hours and print a
lot. Tyrus is built around what they need:

- **Keys arrive as the program expects them.** The kitty keyboard protocol for programs that ask for it, so
  <kbd>Shift</kbd>+<kbd>Enter</kbd> makes a new line and <kbd>Ctrl</kbd>+<kbd>Shift</kbd> chords arrive intact.
  ConPTY's win32-input-mode for everything else, so PowerShell's own key handlers keep working.
- **Images paste.** <kbd>Ctrl</kbd>+<kbd>V</kbd> with an image on the clipboard pastes the path of a PNG made from it,
  in about 44 ms for a 4K screenshot. Copied files paste as their paths. <kbd>Alt</kbd>+<kbd>V</kbd> goes to the program
  untouched.
- **Colour from the first line.** Every shell starts with a fresh user environment, the way Windows Terminal does, so a
  `NO_COLOR` or another terminal's variables left in the parent process never reach your shell.
- **Long sessions stay fluid.** Output is read in large batches, text is shaped after the terminal lock is released,
  and the window asks for one frame per batch. A synchronized update (mode 2026) is drawn once it is complete.

## Fast on Windows

Windows terminals talk to programs through ConPTY. The version built into Windows is old, so Tyrus ships Windows
Terminal's own: **ConPTY 1.25** (`conpty.dll` and `OpenConsole.exe`) sits next to the exe and is loaded from there. It
measures each character's width the way Unix terminals do, and under a flood of output it takes about half the CPU of
the built-in one (21 to 25 % against 52 % on the same 20,000-line test).

The rest of the work happens off the UI thread: the PTY is read and answered on its own thread, pasted images are
encoded in the background, a resize reaches the program once the size settles. The screen is drawn as shaped runs of
text, never one element per cell, so a full screen of output costs about 0.07 ms under the terminal lock per frame.

## Splits, tabs and shells

- **Splits** open and close on a spring, dividers drag (double-click evens them), and a pane can be maximized.
- **Tabs** drag between panes and onto a pane's edge to make a new split.
- **Shells**: PowerShell 7, Windows PowerShell, cmd, Git Bash, Nushell and every WSL distribution, found on their own.
  New tabs and splits open in the folder the shell reports (OSC 7, OSC 9;9).
- **What you had comes back**: the window's place, the sidebar, preview/board widths, and the split layout with each
  terminal's shell and folder.

## Customizable shortcuts, themes & settings

<table>
  <tr>
    <td width="50%"><img alt="Settings Shortcuts page showing the configurable Super key selector and customizable keybindings" src="docs/readme/shortcuts.png"></td>
    <td width="50%"><img alt="Settings Look page showing the live terminal specimen, built-in Tyrus Night and Tyrus Day themes, colour mode, and backdrop selector" src="docs/readme/settings.png"></td>
  </tr>
  <tr>
    <td><b>Interactive Shortcuts &amp; Super key</b> (<kbd>Super</kbd>+<kbd>,</kbd> › Shortcuts): pick your own <b>Super</b> modifier (<kbd>Alt</kbd>, <kbd>Ctrl</kbd>, <kbd>Win</kbd>, or chords) and click any action to record new keys, add secondary bindings, or reset.</td>
    <td><b>Live Settings &amp; Themes</b> (<kbd>Super</kbd>+<kbd>,</kbd> › Look): preview changes live on a terminal specimen — Tyrus Night &amp; Day, custom themes, Zed themes &amp; icon packs, backdrops (<b>HyperGlass</b>, Mica, Acrylic, Solid), tint, and opacity.</td>
  </tr>
</table>

- **Command palette** (<kbd>Super</kbd>+<kbd>P</kbd>): every action is a few letters away, with live window-wide theme preview as you arrow through themes.
- **Zed themes and icon themes**: install from Zed's extension registry (Extensions, <kbd>Super</kbd>+<kbd>X</kbd>) and apply to the whole window, terminal colours included.
- **Your own themes**: **Settings › Look › New theme** starts from what is on screen. Pick window, text, accent, terminal, and all 16 ANSI colours with a live contrast check. Saved themes are standard Zed theme files in `%APPDATA%\tyrus\themes`.

## Install

**With the installer.** Download and run
[`tyrus-win-Setup.exe`](https://github.com/tutkuofnight/tyrus/releases/latest/download/tyrus-win-Setup.exe)
([`tyrus-win-arm64-Setup.exe`](https://github.com/tutkuofnight/tyrus/releases/latest/download/tyrus-win-arm64-Setup.exe)
on ARM). It installs Tyrus for your user only, without asking for administrator rights, and adds it to the Start
menu. New versions download in the background and are applied the next time you start Tyrus. Remove it from
**Settings › Apps** in Windows.

**Without installing.** Download `tyrus-<version>-x64.zip` (or `-arm64`) from the
[latest release](https://github.com/tutkuofnight/tyrus/releases/latest), unzip it anywhere and run `tyrus.exe`.
This copy does not update itself. Keep `conpty.dll` and `OpenConsole.exe` next to it: without them Tyrus falls back to
Windows' slower built-in ConPTY.

Settings are kept in `%APPDATA%\tyrus`. A new install starts with Tyrus's own defaults: the Tyrus Night
theme with a blue accent over Acrylic, Consolas, copy on select, animations off, and the interface in English. Settings
changes any of them.

## Keys

<kbd>Super</kbd> is <kbd>Alt</kbd> unless you choose another key in the settings.

| Keys | Does |
|---|---|
| <kbd>Super</kbd>+<kbd>T</kbd> | new tab with the default shell; the arrow next to "+" picks another |
| <kbd>Super</kbd>+<kbd>N</kbd> | new window |
| <kbd>Super</kbd>+<kbd>W</kbd> / <kbd>Super</kbd>+<kbd>Q</kbd> | close the tab / the pane |
| <kbd>Super</kbd>+<kbd>D</kbd> / <kbd>Super</kbd>+<kbd>S</kbd> | split right / down |
| <kbd>Super</kbd>+arrows | move to the pane in that direction |
| <kbd>Super</kbd>+<kbd>M</kbd> / <kbd>Super</kbd>+<kbd>E</kbd> | maximize or restore the pane / even out the panes |
| <kbd>Super</kbd>+<kbd>PgDn</kbd> / <kbd>Super</kbd>+<kbd>PgUp</kbd> | next / previous tab (<kbd>Ctrl</kbd>+<kbd>Tab</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Tab</kbd> too) |
| <kbd>Super</kbd>+<kbd>End</kbd> / <kbd>Super</kbd>+<kbd>Home</kbd> | move the tab right / left |
| <kbd>Super</kbd>+<kbd>B</kbd> | file tree on or off (or click the logo); <kbd>Super</kbd>+<kbd>O</kbd> focuses it |
| <kbd>Super</kbd>+<kbd>=</kbd> / <kbd>Super</kbd>+<kbd>-</kbd> / <kbd>Super</kbd>+<kbd>R</kbd> | terminal font bigger / smaller / reset |
| <kbd>Super</kbd>+<kbd>F</kbd> / <kbd>Super</kbd>+<kbd>K</kbd> | find in the terminal / clear it |
| <kbd>Super</kbd>+<kbd>C</kbd> / <kbd>Super</kbd>+<kbd>V</kbd> | copy / paste (<kbd>Ctrl</kbd>+<kbd>V</kbd> pastes too, <kbd>Ctrl</kbd>+<kbd>C</kbd> copies when there is a selection) |
| <kbd>Super</kbd>+<kbd>P</kbd> | command palette |
| <kbd>Super</kbd>+<kbd>,</kbd> | settings |
| <kbd>Super</kbd>+<kbd>X</kbd> | extensions |

Every other key goes to the shell.

These are the defaults. **Settings › Shortcuts** changes them: click a shortcut and press the new keys, "+" adds a second
one, × removes one. Changes work at once and are saved in `settings.toml`. Pick your **Super key** there too (Alt unless
you choose another): a shortcut recorded with it held is kept as `super-…` and follows the Super key when you change it.

```toml
super_key = "alt"          # alt, ctrl, win, or several: "ctrl-alt"

[shortcuts]                # only what you changed
new_tab = "ctrl-shift-t"
find = ["super-f", "f3"]
extensions = []            # no shortcut
```

## Build from source

You need Rust (stable) and the MSVC build tools.

```
git clone https://github.com/tutkuofnight/tyrus
cd tyrus
cargo build --release -p tyrus
```

The exe is `target\release\tyrus.exe`; the build copies `conpty.dll` and `OpenConsole.exe` next to it from
`crates/tyrus/vendor/conpty` (see `VENDORED.md` there). `cargo test --workspace` runs the tests, including VT
conformance and a real ConPTY session. Set `TYRUS_CONFIG_DIR` to a folder of your own to try changes without
touching your settings.

| Crate | What it is |
|---|---|
| `tyrus-term` | the terminal: alacritty_terminal's grid and parser on ConPTY, the GPUI view, keys, mouse, links, find |
| `tyrus-panes` | the split tree and the tab strip, with drag and drop and a saved layout |
| `tyrus-tree` | the file tree |
| `tyrus-zed` | Zed themes and icon themes, and the extension registry client |
| `tyrus-preview` | the right-hand preview panel: pictures, Markdown, Kanban boards and text |
| `tyrus-ui` | look, motion, translations and shared widgets |
| `tyrus` | the app: window, title bar, palette, settings |

## Thanks

Tyrus stands on [inalterm](https://github.com/gelenmedya/inalterm), [GPUI](https://github.com/zed-industries/zed) and
gpui-component, [alacritty_terminal](https://github.com/alacritty/alacritty), Windows Terminal's
[ConPTY](https://github.com/microsoft/terminal), [Oniguruma](https://github.com/kkos/oniguruma), and
[Cal Sans UI](https://github.com/calcom/sans-ui) by Mark Davis, whose UI cut is the interface font (renamed Tyrus Sans).
Their licences are in [THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

## License

[MIT](LICENSE).
