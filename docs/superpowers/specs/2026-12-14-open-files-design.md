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
   the login shell so its `PATH` and `$EDITOR` count. None found: the panel's own editor (part 2).
   The tab is named after the file, closes when the editor ends well, is reused while open and is not saved in the
   layout.
4. **The panel**: fit, zoom (wheel, buttons, double click for 100%), drag to pan, dimensions and size of the file, GIFs
   play, width by dragging (remembered), Esc closes, the picture follows the file on disk.

## Part 2: Markdown

1. **`Preview | Edit`** (ctrl-e) in the same panel. The preview draws tables, code, pictures next to the file and
   frontmatter; a click on a check box changes that one character in the file. Links: `#heading` scrolls, a file opens
   where a click in the tree would open it, `http(s)` and `mailto` go to Windows, any other kind is not followed (a file
   can come from anywhere). Pictures from the web are not fetched.
2. **Saving**: 0.6 s after the last key, and before another file, closing the panel, the window or Tyrus. Line endings and
   the UTF-8 mark stay as they were; the file is written in place, so Linux rights and links survive.
3. **Never over someone else's change**: what is on disk is compared with what was read. Nothing typed: the new text is
   loaded. Both changed, deleted, or not writable: the panel asks, and stays open until it has an answer.
4. **No terminal editor**: text and code open in the panel's editor. Limits: UTF-8, 4 MB; Markdown past 512 KB is shown as
   text only, since drawing it takes too much memory.

## Part 3: Kanban

`Board` next to `Preview | Edit` for files with `kanban-plugin` in their frontmatter, and what such a file opens as. The
same files open in Obsidian. The plugin is GPL-3.0 and Tyrus is MIT: written from its documented behaviour and file
format, none of its code.

1. **Nothing is lost.** Every list and card holds its own lines of the file; only what is changed is written anew, so a
   text, card or setting we do not know goes back as it was. A change is one step for ctrl-z.
2. **Lists**: a title coloured by its name, count and limit, collapse (`list-collapse`), drag, sort, archive, delete, "cards are done"
   (`**Complete**`).
3. **Cards**: the first line as a title, Markdown below, tags and dates at the foot. Double click edits, enter adds the
   next, `@` and `@@` open the calendar and the times. Menu: note from card, link, duplicate, split, move, date, archive.
4. **The vault**: the nearest folder with `.obsidian` (else the board's own). Its names resolve `[[note]]` and
   `![[picture]]`, its settings for the plugin are the defaults, the board's own come before them.
5. **Room**: the board remembers a width of its own, and can lie over the panes; the terminals keep their size.
6. A card being written is saved with the panel or the window. It follows its card when the file changes outside.

Left out: the plugin's table and list views, linked page metadata, Templater.

## Later: remote machines

The same wish for `ssh`: the tree on the remote folder. Needs its own connection (SFTP) and its own design.
