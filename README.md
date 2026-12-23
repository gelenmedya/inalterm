<img alt="inalterm: a terminal for Windows that keeps up with your agents. Written in Rust. Drawn over an inalterm window with HyperGlass behind it" src="docs/readme/cover.png" width="100%">

<p align="center">
  <b>A terminal that stays smooth when the output does not stop.</b><br>
  Splits, tabs, a file tree and live glass, on Windows Terminal's own ConPTY.<br>
  Written from scratch in Rust with GPUI, as an add-on of <a href="https://github.com/gelenmedya/rustyfiles">rustyfiles</a>.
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
  <a href="https://github.com/gelenmedya/inalterm/releases/latest"><img alt="Latest version" src="https://img.shields.io/github/v/release/gelenmedya/inalterm?label=download&labelColor=232326&color=25c2c8"></a>
  <img alt="Windows 11, x64 and ARM64" src="https://img.shields.io/badge/Windows_11-x64_%7C_ARM64-3d3d44?labelColor=232326">
  <a href="https://github.com/gelenmedya/rustyfiles"><img alt="A rustyfiles add-on, experimental" src="https://img.shields.io/badge/rustyfiles_add--on-experimental-3d3d44?labelColor=232326"></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-3d3d44?labelColor=232326"></a>
</p>

<p align="center">
  <a href="https://github.com/gelenmedya/inalterm/releases/latest/download/inalterm-win-Setup.exe"><img alt="Download for Windows" src="https://img.shields.io/badge/Download_for_Windows-25C2C8?style=for-the-badge&logo=windows11&logoColor=white"></a>
  <a href="#install"><img alt="Install from rustyfiles" src="https://img.shields.io/badge/Install_from_rustyfiles-232326?style=for-the-badge&logo=github&logoColor=white"></a>
</p>

> [!NOTE]
> inalterm is new and marked **experimental** in rustyfiles. It is used every day, but expect rough edges, and please
> [open an issue](https://github.com/gelenmedya/inalterm/issues) when something looks or feels wrong.

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/readme/hero-light.png">
  <img alt="inalterm with three panes: cargo test on the left, git log at the top right, and a colour and Unicode test at the bottom right with two more tabs, one waiting for input and one working; the file tree is open on the left and the desktop shows through the window's glass" src="docs/readme/hero-dark.png" width="100%">
</picture>

## Made for agents in the terminal

Coding agents such as Claude Code, Codex CLI, Gemini CLI and Antigravity CLI live in a terminal for hours and print a
lot. inalterm is built around what they need:

- **Keys arrive as the program expects them.** The kitty keyboard protocol for programs that ask for it, so
  <kbd>Shift</kbd>+<kbd>Enter</kbd> makes a new line and <kbd>Ctrl</kbd>+<kbd>Shift</kbd> chords arrive intact.
  ConPTY's win32-input-mode for everything else, so PowerShell's own key handlers keep working. In a terminal,
  <kbd>Tab</kbd>, <kbd>Shift</kbd>+<kbd>Tab</kbd>, <kbd>Ctrl</kbd>+<kbd>B</kbd> and <kbd>Ctrl</kbd>+<kbd>C</kbd> are
  always the program's, and <kbd>Alt</kbd>+arrows reach it when there is no pane that way.
- **The wheel speaks the program's language.** A program that takes the mouse gets one report per wheel notch, as in
  Windows Terminal, and decides itself how far that goes.
- **Images paste.** <kbd>Ctrl</kbd>+<kbd>V</kbd> with an image on the clipboard pastes the path of a PNG made from it,
  in about 44 ms for a 4K screenshot. Copied files paste as their paths. <kbd>Alt</kbd>+<kbd>V</kbd> goes to the program
  untouched.
- **Tabs tell you who needs you.** A program's OSC 7501 status shows on its tab: a spinner while it works, a dot while
  it waits for you, a check that fades once you have seen it. A bell or an OSC 9 / OSC 777 / OSC 99 notification from
  a tab you are not looking at marks it, and the taskbar button flashes while inalterm is in the background. Claude
  Code sends its notifications by name to a few terminals only; set `"preferredNotifChannel": "iterm2"` in its settings
  and they reach inalterm too.
- **Colour from the first line.** Every shell starts with a fresh user environment, the way Windows Terminal does, so a
  `NO_COLOR` or another terminal's variables left in the parent process never reach your shell.
- **Commands are blocks.** With the shell integration inalterm sets up (PowerShell, Git Bash, and WSL's bash and zsh
  in one click from the palette), <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>↑</kbd>/<kbd>↓</kbd> jump between commands,
  a command's output copies with one click, and a failed one shows its exit code. In a full-screen program such as
  Claude Code those keys stay the program's.
- **Progress shows.** A program's OSC 9;4 progress fills its tab and the taskbar button.
- **Long sessions stay fluid.** Output is read in large batches, text is shaped after the terminal lock is released,
  and the window asks for one frame per batch. A synchronized update (mode 2026) is drawn once it is complete.

<p align="center">
  <img alt="A pane with three tabs: colours, agent (a dot: it waits for input) and build (a spinner: it is working). Below, a true colour gradient, the 16 colour palette, box drawing, blocks, CJK text and emoji" src="docs/readme/pane.png" width="80%">
</p>

## Fast on Windows

Windows terminals talk to programs through ConPTY. The version built into Windows is old, so inalterm ships Windows
Terminal's own: **ConPTY 1.25** (`conpty.dll` and `OpenConsole.exe`) sits next to the exe and is loaded from there. It
measures each character's width the way Unix terminals do, and under a flood of output it takes about half the CPU of
the built-in one (21 to 25 % against 52 % on the same 20,000-line test).

The rest of the work happens off the UI thread: the PTY is read and answered on its own thread, pasted images are
encoded in the background, a resize reaches the program once the size settles. The screen is drawn as shaped runs of
text, never one element per cell, so a full screen of output costs about 0.07 ms under the terminal lock per frame.

## Splits, tabs and a file tree

- **Splits** open and close on a spring, dividers drag (double-click evens them), and a pane can be maximized.
- **Tabs** drag between panes and onto a pane's edge to make a new split. Double-click one to give it a name of its
  own, which stays whatever title the program sets (empty goes back to the program's). A tab shows the program
  running in it, can take a colour, and closing one that is still busy asks first; <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>R</kbd>
  brings back the last one closed.
- **As administrator**: "New window as administrator" in the palette opens an elevated window in the same folder,
  its shells in an elevated session host no other window can reach.
- **The file tree** follows the active terminal's folder, watches the disk, and renames, creates, deletes to the
  Recycle Bin and copies paths. Drag a file onto a terminal, or in from File Explorer, to type its quoted path.
- **Shells**: PowerShell 7, Windows PowerShell, cmd, Git Bash, Nushell and every WSL distribution, found on their own.
  New tabs and splits open in the folder the shell reports (OSC 7, OSC 9;9).
- **What you had comes back**: the window's place, the sidebar, and the split layout with each terminal's shell and
  folder.

## Palette, settings and themes

<table>
  <tr>
    <td width="56%"><img alt="The command palette, opened with Ctrl+Shift+P and filtered by 'split', with the matching letters highlighted and each command's keys on the right" src="docs/readme/palette.png"></td>
    <td width="44%"><img alt="The Appearance section of Settings: theme, colour mode, backdrop (HyperGlass selected), terminal opacity, icon theme and animations" src="docs/readme/settings.png"></td>
  </tr>
  <tr>
    <td>Every action is a few letters away in the <b>command palette</b> (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd>). Its theme picker shows each theme on the whole window as you arrow through it.</td>
    <td><b>Settings</b> (<kbd>Ctrl</kbd>+<kbd>,</kbd>) apply as you change them, on a live terminal sample at the top: fonts and their weight, cursor, accent, default shell, backdrop and how much tint lies over it, opacity, animations, sounds, shortcuts, language (22 of them).</td>
  </tr>
</table>

**Zed themes and icon themes** install from Zed's extension registry (Extensions, <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>X</kbd>)
and apply to the whole window, terminal colours included. Each one shows a preview before you install it; rest on one
of its themes to see it on the whole window, click it to install and use it.

**Your own themes**: Settings › Look › New theme starts from what is on screen. Pick the window, text, accent and
terminal colours and the 16 ANSI ones; the window follows as you go, and a contrast check flags hard-to-read text.
A saved theme is an ordinary Zed theme file in `%APPDATA%\inalterm\themes`, so it can be shared or opened in Zed.
Black works with every backdrop, HyperGlass included.

## One look with rustyfiles

inalterm takes its colours from rustyfiles: theme, accent, backdrop and theme folder, read-only, following changes
within about two seconds. When rustyfiles' backdrop is **HyperGlass**, inalterm puts the same live glass behind its
window, and "Terminal opacity" sets how much of it shows through. Every motion is a spring, and all of them settle
instantly when animations are off in rustyfiles, in Windows or in inalterm.

inalterm also runs on its own, without rustyfiles: it then uses its own settings, with Mica as the backdrop.

## Install

**On its own.** Download and run
[`inalterm-win-Setup.exe`](https://github.com/gelenmedya/inalterm/releases/latest/download/inalterm-win-Setup.exe)
([`inalterm-win-arm64-Setup.exe`](https://github.com/gelenmedya/inalterm/releases/latest/download/inalterm-win-arm64-Setup.exe)
on ARM). It installs inalterm for your user only, without asking for administrator rights, and adds it to the Start
menu. New versions download in the background; **Restart to update** in the status bar applies one without ending
anything that runs in inalterm (see below), or it is applied the next time you start inalterm. Remove it from
**Settings › Apps** in Windows.

**From rustyfiles.** Open **Settings › Add-ons**, find **inalterm** (marked experimental) and click Install. rustyfiles
downloads the release for your processor and checks its SHA-256 against its own list. Right-click a folder, or the
empty space in one, and choose **Open in inalterm**.

**Without installing.** Download `inalterm-<version>-x64.zip` (or `-arm64`) from the
[latest release](https://github.com/gelenmedya/inalterm/releases/latest), unzip it anywhere and run `inalterm.exe`.
This copy does not update itself. Keep `conpty.dll` and `OpenConsole.exe` next to it: without them inalterm falls back to Windows' slower built-in
ConPTY.

Settings are kept in `%APPDATA%\inalterm`.

### Updates that end nothing

Shells run in a small background process, the session host, not in the window. **Restart to update** (or **Restart
inalterm** in the command palette) lets every terminal go to the host, applies the update, and opens the same windows
again in about a second; each terminal takes its shell back with its recent output, and a program in the middle of
something, Claude Code included, carries on. Full-screen programs (vim, Claude Code's full-screen mode) are drawn
again for the new window.

The host runs from its own copy in `%LOCALAPPDATA%\inalterm-host`, outside the install folder, and listens on a pipe
only your user can open. Each build has its own host: new tabs go to the newest, a terminal taken over stays with
the host that started it, and an older host ends with its last shell. Closing a window still ends its shells, as
before. `INALTERM_NO_HOST=1` keeps every shell in the window's own process.

## Remote

Phones and other computers can use this computer's terminals, as they look here: the same tabs, the same output, and
what you type there arrives in the same shell. The iOS and Android apps are coming; another computer running inalterm
works today. It is **off by default**.

- **Pairing.** Turn Remote on, choose **Add device** and show the QR code, or send the link. Both sides then show a
  6-digit code: compare them, and confirm on this computer.
- **A PIN at every connection.** A paired device still asks for your PIN each time it connects; **Remember** skips it
  on that device.
- **Connect to a computer…** in the palette opens another inalterm's terminal as a tab in this window.
- **Same network or away.** Devices connect directly when they can, and through a relay when they cannot. The
  connection is end-to-end encrypted and nothing is stored on any server. A terminal never leaves the session host's
  local pipe except through a paired device's encrypted connection.
- **One size.** The device you used last sets a terminal's size, so it is never drawn for the wrong screen.

## Keys

| Keys | Does |
|---|---|
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> | new tab with the default shell; the arrow next to "+" picks another |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>R</kbd> | reopen the last closed tab |
| <kbd>Ctrl</kbd>+<kbd>1</kbd> … <kbd>9</kbd> | go to that tab |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>N</kbd> | new window |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>W</kbd> | close the tab |
| <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>=</kbd> / <kbd>Alt</kbd>+<kbd>Shift</kbd>+<kbd>-</kbd> | split right / down (<kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>D</kbd> splits right too) |
| <kbd>Alt</kbd>+arrows | move to the pane in that direction |
| <kbd>Ctrl</kbd>+<kbd>Tab</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Tab</kbd> | next / previous tab |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>PgDn</kbd> / <kbd>PgUp</kbd> | move the tab right / left |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>Enter</kbd> | maximize or restore the pane |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>B</kbd> | file tree on or off (or click the logo); <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>E</kbd> focuses it |
| <kbd>Ctrl</kbd>+<kbd>=</kbd> / <kbd>Ctrl</kbd>+<kbd>-</kbd> / <kbd>Ctrl</kbd>+<kbd>0</kbd> | terminal font bigger / smaller / reset |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>F</kbd> | find in the terminal |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>↑</kbd> / <kbd>↓</kbd> | previous / next command |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>C</kbd> / <kbd>Ctrl</kbd>+<kbd>V</kbd> | copy / paste (<kbd>Ctrl</kbd>+<kbd>C</kbd> copies when there is a selection) |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> | command palette (<kbd>F1</kbd> too, outside a terminal) |
| <kbd>Ctrl</kbd>+<kbd>,</kbd> | settings |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>X</kbd> | extensions |

Every other key goes to the shell. In a terminal <kbd>Tab</kbd>, <kbd>Ctrl</kbd>+<kbd>C</kbd>, <kbd>Ctrl</kbd>+<kbd>B</kbd>,
<kbd>Ctrl</kbd>+<kbd>W</kbd> and <kbd>F1</kbd> are always the program's. Any shortcut can be changed in
**Settings › Shortcuts** (or `[keybindings]` in `settings.toml`); a shortcut needs <kbd>Ctrl</kbd> or <kbd>Alt</kbd>,
so it never takes a key you type.

**Settings › Terminal › Drop-down window** (off by default, Windows) shows and hides a terminal over the top half of the
screen from any program with <kbd>Win</kbd>+<kbd>`</kbd>, the key left of <kbd>1</kbd>, while inalterm runs. What runs in it
goes on while it is hidden.

## Build from source

You need Rust (stable) and the MSVC build tools.

```
git clone https://github.com/gelenmedya/inalterm
cd inalterm
cargo build --release -p inalterm
```

The exe is `target\release\inalterm.exe`; the build copies `conpty.dll` and `OpenConsole.exe` next to it from
`crates/inalterm/vendor/conpty` (see `VENDORED.md` there). `cargo test --workspace` runs the tests, including VT
conformance and a real ConPTY session. Set `INALTERM_CONFIG_DIR` to a folder of your own to try changes without
touching your settings.

**On a Mac** inalterm builds and runs too (no release is published for it yet): `scripts/macos-bundle.sh` builds an
`inalterm.app`. Command takes the place of Ctrl+Shift, and Command+click opens a link.

| Crate | What it is |
|---|---|
| `inal-term` | the terminal: alacritty_terminal's grid and parser on ConPTY, the GPUI view, keys, mouse, links, find |
| `inal-panes` | the split tree and tab bars, with drag and drop and a saved layout |
| `inal-tree` | the file tree |
| `inal-zed` | Zed themes and icon themes, and the extension registry client |
| `inal-ui` | look, motion, translations and shared widgets |
| `inalterm` | the app: window, title bar, palette, settings |

## Thanks

inalterm stands on [GPUI](https://github.com/zed-industries/zed) and gpui-component,
[alacritty_terminal](https://github.com/alacritty/alacritty), Windows Terminal's
[ConPTY](https://github.com/microsoft/terminal) and [Cal Sans UI](https://github.com/calcom/sans-ui) by Mark Davis,
whose UI cut is the interface font (renamed Inal Sans). Their licences are in
[THIRD-PARTY-NOTICES.md](THIRD-PARTY-NOTICES.md).

## License

[MIT](LICENSE)
