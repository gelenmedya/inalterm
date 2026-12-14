<img alt="Tyrus: a terminal for Windows that keeps up with your agents. Written in Rust. Drawn over a dimmed Tyrus window" src="docs/readme/cover.png" width="100%">

<p align="center">
  <b>A terminal that stays smooth when the output does not stop.</b><br>
  Splits, tabs, a file tree and live glass, on Windows Terminal's own ConPTY.<br>
  Written in Rust with GPUI. A fork of <a href="https://github.com/gelenmedya/inalterm">inalterm</a> by Özer Güzel (gelenmedya).
</p>

<table align="center">
  <tr>
    <td align="center" width="25%"><h3>0.12 s</h3>to print 20,000 lines<br><sub>the window keeps drawing throughout</sub></td>
    <td align="center" width="25%"><h3>44 ms</h3>to paste a 4K screenshot<br><sub>as the path of a PNG, off the UI thread</sub></td>
    <td align="center" width="25%"><h3>½ the CPU</h3>under a flood of output<br><sub>bundled ConPTY 1.25 against Windows' own</sub></td>
    <td align="center" width="25%"><h3>0 % CPU</h3>while the window is idle<br><sub>about 4 % with HyperGlass live behind it</sub></td>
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

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/readme/hero-light.png">
  <img alt="Tyrus with three panes: cargo test on the left, git log at the top right, and a colour and Unicode test at the bottom right; the status bar says that a tab there, agent, waits for input and another works; the file tree is open on the left" src="docs/readme/hero-dark.png" width="100%">
</picture>

## Made for agents in the terminal

Coding agents such as Claude Code, Codex CLI, Gemini CLI and Antigravity CLI live in a terminal for hours and print a
lot. Tyrus is built around what they need:

- **Keys arrive as the program expects them.** The kitty keyboard protocol for programs that ask for it, so
  <kbd>Shift</kbd>+<kbd>Enter</kbd> makes a new line and <kbd>Ctrl</kbd>+<kbd>Shift</kbd> chords arrive intact.
  ConPTY's win32-input-mode for everything else, so PowerShell's own key handlers keep working.
- **Images paste.** <kbd>Ctrl</kbd>+<kbd>V</kbd> with an image on the clipboard pastes the path of a PNG made from it,
  in about 44 ms for a 4K screenshot. Copied files paste as their paths. <kbd>Alt</kbd>+<kbd>V</kbd> goes to the program
  untouched.
- **Tabs tell you who needs you.** A program's OSC 7501 status shows on its tab: a spinner while it works, a dot while
  it waits for you, a check that fades once you have seen it. A bell or an OSC 9 / OSC 777 notification from a tab you
  are not looking at marks it, and the taskbar button flashes while Tyrus is in the background. The other panes of
  a split say the same in the status bar; a click goes to the tab that wants you.
- **Colour from the first line.** Every shell starts with a fresh user environment, the way Windows Terminal does, so a
  `NO_COLOR` or another terminal's variables left in the parent process never reach your shell.
- **Long sessions stay fluid.** Output is read in large batches, text is shaped after the terminal lock is released,
  and the window asks for one frame per batch. A synchronized update (mode 2026) is drawn once it is complete.

<p align="center">
  <img alt="A maximized pane whose three tabs are in the title bar: a shell, agent (a dot: it waits for input) and build (a spinner: it is working). Below, a true colour gradient, the 16 colour palette, box drawing, blocks, CJK text and emoji" src="docs/readme/pane.png" width="80%">
</p>

## Fast on Windows

Windows terminals talk to programs through ConPTY. The version built into Windows is old, so Tyrus ships Windows
Terminal's own: **ConPTY 1.25** (`conpty.dll` and `OpenConsole.exe`) sits next to the exe and is loaded from there. It
measures each character's width the way Unix terminals do, and under a flood of output it takes about half the CPU of
the built-in one (21 to 25 % against 52 % on the same 20,000-line test).

The rest of the work happens off the UI thread: the PTY is read and answered on its own thread, pasted images are
encoded in the background, a resize reaches the program once the size settles. The screen is drawn as shaped runs of
text, never one element per cell, so a full screen of output costs about 0.07 ms under the terminal lock per frame.

## Splits, tabs and a file tree

- **Splits** open and close on a spring, dividers drag (double-click evens them), and a pane can be maximized.
- **Tabs** drag between panes and onto a pane's edge to make a new split.
- **The file tree** follows the active terminal's folder, watches the disk, and renames, creates, deletes to the
  Recycle Bin and copies paths. Drag a file onto a terminal, or in from File Explorer, to type its quoted path.
- **A click opens a file**: text in a terminal editor, in a tab of its own (your `$EDITOR`, else nvim, vim, micro or
  nano; Settings › File tree names another), pictures (PNG, JPEG, GIF, WebP, SVG) in a panel on the right with zoom and
  pan. Other files open with Windows' program on a double click.
- **Markdown** opens drawn in the same panel: click the check boxes, follow links, press Ctrl+E to edit. It saves by
  itself and asks before it writes over what another program changed. With no terminal editor installed, the panel edits
  code and text too.
- **Kanban boards** in Markdown files, the same files Obsidian's Kanban plugin uses: drag cards and lists, check boxes,
  tags, dates (type `@`), notes (`[[note]]`), limits (`Doing (5)`), search, archive. Beside the terminal or over the
  whole window. An empty `.md` file becomes one with a click.
- **Shells**: PowerShell 7, Windows PowerShell, cmd, Git Bash, Nushell and every WSL distribution, found on their own.
  New tabs and splits open in the folder the shell reports (OSC 7, OSC 9;9), and so does the file tree: inside WSL too
  (bash and zsh), also when you type `wsl` in PowerShell.
- **What you had comes back**: the window's place, the sidebar, and the split layout with each terminal's shell and
  folder.

## Palette, settings and themes

<table>
  <tr>
    <td width="56%"><img alt="The command palette, opened with Super+P and filtered by 'split', with the matching letters highlighted and each command's keys on the right" src="docs/readme/palette.png"></td>
    <td width="44%"><img alt="The Look section of Settings: a live terminal sample, your own themes, and the built-in Tyrus Night and Tyrus Day" src="docs/readme/settings.png"></td>
  </tr>
  <tr>
    <td>Every action is a few letters away in the <b>command palette</b> (<kbd>Super</kbd>+<kbd>P</kbd>). Its theme picker shows each theme on the whole window as you arrow through it.</td>
    <td><b>Settings</b> (<kbd>Super</kbd>+<kbd>,</kbd>) apply as you change them, on a live terminal sample at the top: fonts, cursor, accent, default shell, backdrop and how much tint lies over it, opacity, animations, language.</td>
  </tr>
</table>

**Zed themes and icon themes** install from Zed's extension registry (Extensions, <kbd>Super</kbd>+<kbd>X</kbd>)
and apply to the whole window, terminal colours included. Each one shows a preview before you install it; rest on one
of its themes to see it on the whole window, click it to install and use it.

**Your own themes**: Settings › Look › New theme starts from what is on screen. Pick the window, text, accent and
terminal colours and the 16 ANSI ones; the window follows as you go, and a contrast check flags hard-to-read text.
A saved theme is an ordinary Zed theme file in `%APPDATA%\tyrus\themes`, so it can be shared or opened in Zed.
Black works with every backdrop, HyperGlass included.

## One look with rustyfiles

Tyrus has a look of its own, and can take [rustyfiles](https://github.com/gelenmedya/rustyfiles)' instead: choose
"rustyfiles' look" as the theme, "Follow rustyfiles" for the colour mode, backdrop and animations, and no accent of your
own. It then reads them from there (never writing), and follows changes within about two seconds. With **HyperGlass** as
the backdrop, rustyfiles' live glass lies behind the window, and "Terminal opacity" sets how much of it shows through.
Every motion is a spring, and all of them settle instantly when animations are off.

## Install

There is no Tyrus release yet: until the first one, [build it from source](#build-from-source). The links below work
from then on.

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
changes any of them. Tyrus and inalterm keep separate settings and run side by side.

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
| `tyrus-ui` | look, motion, translations and shared widgets |
| `tyrus` | the app: window, title bar, palette, settings |

## Thanks

Tyrus is a fork of [inalterm](https://github.com/gelenmedya/inalterm) by Özer Güzel (gelenmedya), who wrote the terminal
it is built on. It is not affiliated with inalterm or rustyfiles; please report problems with Tyrus here, not there.

Both stand on [GPUI](https://github.com/zed-industries/zed) and gpui-component,
[alacritty_terminal](https://github.com/alacritty/alacritty), Windows Terminal's
[ConPTY](https://github.com/microsoft/terminal) and [Cal Sans UI](https://github.com/calcom/sans-ui) by Mark Davis,
whose UI cut is the interface font (renamed Tyrus Sans). Their licences are in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

## License

[MIT](LICENSE). The licence carries both copyright notices: inalterm's, by Özer Güzel (gelenmedya), and the one for the
changes made in Tyrus.
