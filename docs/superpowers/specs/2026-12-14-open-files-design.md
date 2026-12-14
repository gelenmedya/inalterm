# Opening files from the tree: editor, pictures, Markdown, Kanban

**Why:** moving through a project without leaving the terminal. A click in the tree shows the file where it belongs.

## Approaches

- **Picked: one panel right of the panes for pictures and Markdown, editor tabs for everything else that is text.** The
  terminal stays in view while a note or a picture is open; editors are terminal programs, so a tab suits them.
- Everything as tabs: nothing new to lay out, but a picture or a board would cover the terminal it belongs to.
- Own code editor in the panel: what was asked for is vim, nvim, nano or micro.

## Part 1: tree, editor, pictures (this branch)

1. **The tree follows WSL.** Tyrus gives every Windows shell a prompt hook through `WSLENV`: `ZDOTDIR` (a `.zshenv` of
   ours that steps aside and sources the user's) and `PROMPT_COMMAND` for bash. It works in a WSL tab and after typing
   `wsl` in PowerShell. Linux folders are reported and shown as `\\wsl.localhost\<distribution>\...`. Windows does not
   report changes there, so the tree reads its open folders again every few seconds while it is shown.
2. **One click opens a file.** Text: an editor tab. Picture (png, jpg, jpeg, gif, webp, svg, bmp, ico): the panel.
   Anything else is only selected; a double click or "Open" starts Windows' program for it, so one click never runs
   an `.exe`. The tree's menu gets "Open in editor" and "Open with default program".
3. **The editor**: `editor` in the settings, else `$VISUAL`, `$EDITOR`, then nvim, vim, micro, nano (then `vi` in Linux,
   Microsoft `edit` in Windows). A file in WSL, or any file while the active terminal is WSL, opens inside WSL, through
   the login shell so its `PATH` and `$EDITOR` count. None found in WSL: the tab says so and goes on as a shell.
   The tab is named after the file, closes when the editor ends well, is reused while open and is not saved in the
   layout.
4. **The panel**: fit, zoom (wheel, buttons, double click for 100%), drag to pan, dimensions and size of the file, GIFs
   play, width by dragging (remembered), Esc closes, the picture follows the file on disk.

## Part 2: Markdown (next branch)

Same panel, `Preview | Edit`, saves by itself, asks before overwriting a file that changed on disk.

Where there is no terminal editor, a text file opens in the panel's editor instead of a message in a tab.

## Part 3: Kanban (after that)

`Board` next to `Preview | Edit` for files with `kanban-plugin` in their frontmatter. The same files open in Obsidian:
same file format, a card or setting we do not know is written back untouched, vault settings (`.obsidian`) are read for
defaults, daily notes and new notes. The plugin is GPL-3.0 and Tyrus is MIT: written from its documented behaviour and
file format, none of its code.

## Later: remote machines

The same wish for `ssh`: the tree on the remote folder. Needs its own connection (SFTP) and its own design.
