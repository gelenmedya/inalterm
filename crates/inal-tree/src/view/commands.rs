//! Keyboard actions, the commands behind them and the context menu, the inline name field.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use inal_ui::icons::{IconName, icon, names};
use inal_ui::look::Palette;
use inal_ui::motion::{Motion, springs};
use inal_ui::t;
use inal_ui::widgets::kbd_hint;

use super::*;
use crate::model::{Entry, RowKind};
use crate::{FileTreeEvent, fsops};

/// A row of the tree's menu: its command, icon, label and key hint (`None` in the list is a separator).
type MenuItem = (Cmd, IconName, &'static str, Option<&'static str>);

fn menu_row(i: usize, hover_bg: Hsla, hover_fg: Hsla, p: &Palette) -> Stateful<Div> {
    div()
        .id(("file-tree-menu-item", i))
        .flex()
        .items_center()
        .gap(px(9.))
        .h(px(28.))
        .mx(px(4.))
        .px(px(8.))
        .rounded(px(6.))
        .text_color(p.text)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
}

impl FileTree {
    pub(super) fn select_next(&mut self, _: &SelectNext, _: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() || self.model.is_empty() {
            return;
        }
        let ix = self.sel_ix.map_or(0, |i| (i + 1).min(self.model.len() - 1));
        self.select_ix(ix, cx);
    }

    pub(super) fn select_prev(&mut self, _: &SelectPrev, _: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() || self.model.is_empty() {
            return;
        }
        let ix = self.sel_ix.map_or(self.model.len() - 1, |i| i.saturating_sub(1));
        self.select_ix(ix, cx);
    }

    pub(super) fn select_first(&mut self, _: &SelectFirst, _: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_none() && !self.model.is_empty() {
            self.select_ix(0, cx);
        }
    }

    pub(super) fn select_last(&mut self, _: &SelectLast, _: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_none() && !self.model.is_empty() {
            self.select_ix(self.model.len() - 1, cx);
        }
    }

    fn page_rows(&self) -> usize {
        let h = f32::from(self.scroll.0.borrow().base_handle.bounds().size.height);
        ((h / ROW_H) as usize).saturating_sub(1).max(1)
    }

    pub(super) fn page_down(&mut self, _: &PageDown, _: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_none() && !self.model.is_empty() {
            let ix = self.sel_ix.map_or(0, |i| (i + self.page_rows()).min(self.model.len() - 1));
            self.select_ix(ix, cx);
        }
    }

    pub(super) fn page_up(&mut self, _: &PageUp, _: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_none() && !self.model.is_empty() {
            let ix = self.sel_ix.map_or(0, |i| i.saturating_sub(self.page_rows()));
            self.select_ix(ix, cx);
        }
    }

    pub(super) fn expand_selected(&mut self, _: &ExpandSelected, _: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            return;
        }
        let (Some(ix), Some(row)) = (self.sel_ix, self.selected_row().cloned()) else { return };
        if !row.entry.is_dir {
            return;
        }
        if !row.expanded {
            self.expand_dir(&row.entry.path, cx);
        } else if self.model.row(ix + 1).is_some_and(|next| next.depth > row.depth) {
            self.select_ix(ix + 1, cx);
        }
    }

    pub(super) fn collapse_selected(&mut self, _: &CollapseSelected, _: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            return;
        }
        let Some(ix) = self.sel_ix else { return };
        let Some(row) = self.model.row(ix).cloned() else { return };
        if row.entry.is_dir && row.expanded {
            self.collapse_dir(&row.entry.path, cx);
        } else if let Some(parent) = self.model.parent_index(ix) {
            self.select_ix(parent, cx);
        }
    }

    fn selected_entry(&self) -> Option<Arc<Entry>> {
        self.selected_row().filter(|r| r.kind == RowKind::Entry).map(|r| r.entry.clone())
    }

    /// Runs `cmd` on the selected row from a key: nothing while a name is being typed, nothing without a row.
    fn run_on_selected(&mut self, cmd: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_none()
            && let Some(e) = self.selected_entry() {
                self.run(cmd, Some(e), window, cx);
            }
    }

    pub(super) fn on_open(&mut self, _: &Open, w: &mut Window, cx: &mut Context<Self>) {
        self.run_on_selected(Cmd::Open, w, cx);
    }

    pub(super) fn on_open_terminal(&mut self, _: &OpenTerminalHere, w: &mut Window, cx: &mut Context<Self>) {
        if self.editing.is_none() {
            // with nothing selected: the root
            self.run(Cmd::OpenTerminalHere, self.selected_entry(), w, cx);
        }
    }

    pub(super) fn on_insert_path(&mut self, _: &InsertPath, w: &mut Window, cx: &mut Context<Self>) {
        self.run_on_selected(Cmd::InsertPath, w, cx);
    }

    pub(super) fn on_rename(&mut self, _: &Rename, w: &mut Window, cx: &mut Context<Self>) {
        self.run_on_selected(Cmd::Rename, w, cx);
    }

    pub(super) fn on_trash(&mut self, _: &Trash, w: &mut Window, cx: &mut Context<Self>) {
        self.run_on_selected(Cmd::Delete, w, cx);
    }

    pub(super) fn on_copy_path(&mut self, _: &CopyPath, w: &mut Window, cx: &mut Context<Self>) {
        self.run_on_selected(Cmd::CopyPath, w, cx);
    }

    pub(super) fn on_copy_relative(&mut self, _: &CopyRelativePath, w: &mut Window, cx: &mut Context<Self>) {
        self.run_on_selected(Cmd::CopyRelativePath, w, cx);
    }

    pub(super) fn on_refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        self.refresh(cx);
    }

    pub(super) fn on_cancel(&mut self, _: &Cancel, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.take().is_some() {
            cx.notify();
        } else if self.editing.is_some() {
            self.cancel_edit(window, cx);
        } else {
            cx.propagate();
        }
    }

    /// Runs a command on `target` (None: the root folder).
    pub(super) fn run(&mut self, cmd: Cmd, target: Option<Arc<Entry>>, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let root = self.model.root().to_path_buf();
        let (path, is_dir) = match &target {
            Some(e) => (e.path.clone(), e.is_dir),
            None => (root.clone(), true),
        };
        // the folder a "here" command means: the folder itself, or the file's folder
        let folder = if is_dir { path.clone() } else { path.parent().map(Path::to_path_buf).unwrap_or(root.clone()) };
        match cmd {
            Cmd::Open => {
                if !is_dir {
                    cx.emit(FileTreeEvent::OpenFile(path));
                } else if target.is_some() {
                    self.toggle(&path, cx);
                }
            }
            Cmd::OpenTerminalHere => cx.emit(FileTreeEvent::OpenTerminalHere(folder)),
            Cmd::InsertPath => cx.emit(FileTreeEvent::InsertPath(path)),
            Cmd::CopyPath => cx.emit(FileTreeEvent::Copy(path.to_string_lossy().into_owned())),
            Cmd::CopyRelativePath => cx.emit(FileTreeEvent::Copy(fsops::relative(&path, &root))),
            Cmd::Reveal => {
                let task = cx.background_spawn(async move { fsops::reveal(&path) });
                cx.spawn(async move |this, cx| {
                    if let Err(e) = task.await {
                        log::warn!("file tree: reveal failed: {e}");
                        let _ = this.update(cx, |this, cx| this.show_error(t!("Couldn't open it").into(), cx));
                    }
                })
                .detach();
            }
            Cmd::Rename => {
                if target.is_some() {
                    self.start_rename(path, window, cx);
                }
            }
            Cmd::Delete => {
                if target.is_some() {
                    self.trash(path, cx);
                }
            }
            Cmd::NewFile | Cmd::NewFolder => self.start_new(folder, cmd == Cmd::NewFolder, window, cx),
            Cmd::Refresh => self.refresh(cx),
        }
        cx.notify();
    }

    pub(super) fn show_error(&mut self, text: SharedString, cx: &mut Context<Self>) {
        self.error = Some(text);
        self.error_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let _ = this.update(cx, |this, cx| {
                this.error = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn trash(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let keep_ix = self.sel_ix;
        let p = path.clone();
        let task = cx.background_spawn(async move { fsops::trash(&p) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => this.removed(&path, keep_ix, cx),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    log::warn!("file tree: trash failed: {e}");
                    this.show_error(t!("Couldn't move it to the Recycle Bin").into(), cx);
                }
            });
        })
        .detach();
    }

    /// `path` is gone: drop its row now (the watcher would, a moment later) and give the selection to the row that
    /// took its place, as Explorer does.
    fn removed(&mut self, path: &Path, keep_ix: Option<usize>, cx: &mut Context<Self>) {
        let was_selected = self.selected.as_deref() == Some(path);
        if let Some(parent) = path.parent()
            && let Some(children) = self.model.children(parent) {
                let left: Vec<Entry> = children.iter().filter(|e| e.path != path).map(|e| (**e).clone()).collect();
                self.model.set_children(parent, left);
            }
        self.after_change(cx);
        if was_selected
            && let Some(ix) = keep_ix.filter(|_| !self.model.is_empty()) {
                self.select_ix(ix.min(self.model.len() - 1), cx);
            }
    }

    // ---- inline name field ----

    fn make_input(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) -> (Entity<InputState>, Subscription) {
        let value = value.to_string();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value));
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => this.commit_edit(window, cx),
            _ => {}
        });
        (input, sub)
    }

    fn start_rename(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        // the name without its extension is selected, as in Explorer
        let stem_len = if path.is_dir() { name.len() } else { name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len()) };
        let (input, sub) = self.make_input(&name, window, cx);
        input.update(cx, |s, cx| {
            s.focus(window, cx);
            s.set_selected_range(0..stem_len, cx);
        });
        self.editing = Some(Editing { target: EditTarget::Rename(path), input, _sub: sub });
        cx.notify();
    }

    fn start_new(&mut self, dir: PathBuf, is_dir: bool, window: &mut Window, cx: &mut Context<Self>) {
        if dir != self.model.root() && !self.model.is_expanded(&dir) {
            self.turn_chevron(&dir, true, cx);
        }
        self.model.set_pending_new(Some((dir.clone(), is_dir)));
        let (input, sub) = self.make_input("", window, cx);
        input.update(cx, |s, cx| s.focus(window, cx));
        self.editing = Some(Editing { target: EditTarget::New { dir, is_dir }, input, _sub: sub });
        if let Some(ix) = self.model.rows().iter().position(|r| matches!(r.kind, RowKind::NewEntry { .. })) {
            self.scroll.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        self.after_change(cx);
    }

    fn cancel_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(e) = self.editing.take() {
            if matches!(e.target, EditTarget::New { .. }) {
                self.model.set_pending_new(None);
            }
            self.focus_handle.focus(window, cx);
            self.after_change(cx);
        }
    }

    fn commit_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(edit) = self.editing.take() else { return };
        let name = edit.input.read(cx).value().trim().to_string();
        if matches!(edit.target, EditTarget::New { .. }) {
            self.model.set_pending_new(None);
        }
        if edit.input.read(cx).focus_handle(cx).is_focused(window) {
            self.focus_handle.focus(window, cx);
        }
        let (from, dest, new_dir) = match &edit.target {
            EditTarget::Rename(p) => {
                let old = p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
                if name.is_empty() || name == old {
                    self.after_change(cx);
                    return;
                }
                (Some(p.clone()), p.with_file_name(&name), false)
            }
            EditTarget::New { dir, is_dir } => {
                if name.is_empty() {
                    self.after_change(cx);
                    return;
                }
                (None, dir.join(&name), *is_dir)
            }
        };
        if fsops::check_name(&name).is_err() {
            self.show_error(t!("Windows doesn't allow this name").into(), cx);
            self.after_change(cx);
            return;
        }
        let renaming = from.is_some();
        let d = dest.clone();
        let task = cx.background_spawn(async move {
            match &from {
                Some(from) => fsops::rename(from, &d),
                None => fsops::create(&d, new_dir),
            }
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| match result {
                Ok(()) => {
                    this.pending_reveal = Some(dest.clone());
                    if let Some(parent) = dest.parent() {
                        this.load(parent.to_path_buf(), cx);
                    }
                    this.after_change(cx);
                }
                Err(e) => {
                    log::warn!("file tree: {e}");
                    let text = if e.kind() == std::io::ErrorKind::AlreadyExists {
                        t!("Something with this name is already here")
                    } else if renaming {
                        t!("Couldn't rename")
                    } else {
                        t!("Couldn't create it")
                    };
                    this.show_error(text.into(), cx);
                }
            });
        })
        .detach();
        self.after_change(cx);
    }

    // ---- context menu ----

    pub(super) fn open_menu(&mut self, pos: Point<Pixels>, target: Option<Arc<Entry>>, cx: &mut Context<Self>) {
        if self.editing.is_some() {
            return;
        }
        let now = self.tick();
        let mut shown = Motion::at(springs::LIVELY, 0.);
        shown.set_target(1., now, inal_ui::motion::animate(cx));
        self.menu = Some(TreeMenu { pos, target, drives: Vec::new(), shown });
        cx.notify();
    }

    pub(super) fn open_drives(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        self.open_menu(pos, None, cx);
        if let Some(menu) = &mut self.menu {
            menu.drives = fsops::drives();
        }
    }

    fn menu_items(target: Option<&Entry>) -> Vec<Option<MenuItem>> {
        let reveal = if fsops::rustyfiles_exe().is_some() { t!("Reveal in rustyfiles") } else { t!("Reveal in File Explorer") };
        let mut v = Vec::new();
        match target {
            Some(e) => {
                if !e.is_dir {
                    v.push(Some((Cmd::Open, IconName::ExternalLink, t!("Open"), Some("enter"))));
                }
                v.push(Some((Cmd::OpenTerminalHere, names::TERMINAL, t!("Open terminal here"), Some("ctrl-enter"))));
                v.push(Some((Cmd::InsertPath, IconName::FileInput, t!("Insert path in terminal"), Some("alt-enter"))));
                v.push(None);
                v.push(Some((Cmd::CopyPath, names::COPY, t!("Copy path"), Some("ctrl-c"))));
                v.push(Some((Cmd::CopyRelativePath, IconName::Link, t!("Copy relative path"), Some("ctrl-alt-c"))));
                v.push(Some((Cmd::Reveal, IconName::FolderSearch, reveal, None)));
                v.push(None);
                v.push(Some((Cmd::NewFile, IconName::FilePlus, t!("New file"), None)));
                v.push(Some((Cmd::NewFolder, IconName::FolderPlus, t!("New folder"), None)));
                v.push(None);
                v.push(Some((Cmd::Rename, IconName::PencilLine, t!("Rename"), Some("f2"))));
                v.push(Some((Cmd::Delete, IconName::Trash, t!("Delete"), Some("delete"))));
            }
            None => {
                v.push(Some((Cmd::NewFile, IconName::FilePlus, t!("New file"), None)));
                v.push(Some((Cmd::NewFolder, IconName::FolderPlus, t!("New folder"), None)));
                v.push(None);
                v.push(Some((Cmd::OpenTerminalHere, names::TERMINAL, t!("Open terminal here"), None)));
                v.push(Some((Cmd::CopyPath, names::COPY, t!("Copy path"), None)));
                v.push(Some((Cmd::Reveal, IconName::FolderSearch, reveal, None)));
                v.push(None);
                v.push(Some((Cmd::Refresh, IconName::RefreshCw, t!("Refresh"), Some("f5"))));
            }
        }
        v
    }

    pub(super) fn render_menu(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let a = menu.shown.value(self.now).clamp(0., 1.2);
        let mut list = div()
            .id("file-tree-menu")
            .occlude()
            .relative()
            .top(px((1. - a) * -6.))
            .opacity(a.min(1.))
            .min_w(px(220.))
            .py(px(4.))
            .rounded(px(9.))
            .bg(Hsla { a: 1.0, ..p.card_bg })
            .border_1()
            .border_color(p.border)
            .shadow_lg()
            .text_size(px(13.))
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.menu = None;
                cx.notify();
            }));
        for (i, drive) in menu.drives.iter().enumerate() {
            let root = drive.clone();
            list = list.child(
                menu_row(i, p.hover, p.text, p)
                    .child(icon(IconName::HardDrive, px(14.), p.text_secondary))
                    .child(drive.display().to_string())
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.menu = None;
                        this.set_root(root.clone(), cx);
                        cx.notify();
                    })),
            );
        }
        let items = if menu.drives.is_empty() { Self::menu_items(menu.target.as_deref()) } else { Vec::new() };
        for (i, item) in items.into_iter().enumerate() {
            let Some((cmd, glyph, label, keys)) = item else {
                list = list.child(div().my(px(4.)).mx(px(10.)).h(px(1.)).bg(p.divider));
                continue;
            };
            let danger = cmd == Cmd::Delete;
            let target = menu.target.clone();
            let (hover_bg, hover_fg) = if danger { (Hsla { a: 0.14, ..p.danger }, p.danger) } else { (p.hover, p.text) };
            list = list.child(
                menu_row(i, hover_bg, hover_fg, p)
                    .child(icon(glyph, px(14.), if danger { p.danger } else { p.text_secondary }))
                    .child(div().flex_1().truncate().child(label))
                    .when_some(keys, |d, k| d.child(div().text_color(p.text_tertiary).child(kbd_hint(k))))
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        this.run(cmd, target.clone(), window, cx);
                    })),
            );
        }
        Some(
            deferred(anchored().position(menu.pos).snap_to_window_with_margin(px(8.)).child(list))
                .with_priority(1)
                .into_any_element(),
        )
    }
}
