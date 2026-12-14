//! The tree view: header, virtual list of rows, inline rename / new-entry field, context menu, drag out.
//!
//! Motion: one selection pill and one hover pill glide between rows on springs (drawn inside whichever row holds their
//! top edge, so they scroll with the list for free), chevrons turn on a spring, and rows that appear (a folder opened,
//! a file created on disk) fade and slide in with a short stagger. All of it is skipped when animations are off, and
//! nothing asks for a frame once it has settled.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use futures::channel::mpsc;
use gpui_kit::component::input::InputState;
use gpui_kit::*;
use tyrus_ui::{Settings, Theme};
use tyrus_ui::motion::{Clock, Motion, springs};
use notify::Watcher as _;

use crate::{FileTreeEvent, fsops};
use crate::icons::IconProvider;
use crate::model::{Entry, Row, RowKind, TreeModel};

const ROW_H: f32 = 22.;
const INDENT: f32 = 12.;
const PAD_L: f32 = 6.;
const CHEVRON_W: f32 = 16.;
const ICON: f32 = 15.;
/// How often the open folders of a WSL file system are read again.
const POLL: Duration = Duration::from_secs(3);
/// How long one row takes to fade in, and the delay between neighbours (capped), seconds.
const APPEAR: f64 = 0.065;
const STAGGER: f64 = 0.007;
const STAGGER_MAX: usize = 8;
/// A pill that would travel further than this many rows jumps instead.
const PILL_JUMP: f32 = 8.;

actions!(
    file_tree,
    [
        SelectNext,
        SelectPrev,
        SelectFirst,
        SelectLast,
        PageDown,
        PageUp,
        ExpandSelected,
        CollapseSelected,
        Open,
        OpenTerminalHere,
        InsertPath,
        Rename,
        Trash,
        CopyPath,
        CopyRelativePath,
        Refresh,
        Cancel,
    ]
);

const CONTEXT: &str = "FileTree";

mod commands;
mod draw;

struct Inited;
impl Global for Inited {}

/// Binds the tree's keys and adds its Turkish texts. Called by `FileTree::new` too; only the first call does
/// anything.
pub fn init(cx: &mut App) {
    if cx.has_global::<Inited>() {
        return;
    }
    cx.set_global(Inited);
    tyrus_ui::i18n::add_turkish(crate::i18n::TR);
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("down", SelectNext, c),
        KeyBinding::new("up", SelectPrev, c),
        KeyBinding::new("home", SelectFirst, c),
        KeyBinding::new("end", SelectLast, c),
        KeyBinding::new("pagedown", PageDown, c),
        KeyBinding::new("pageup", PageUp, c),
        KeyBinding::new("right", ExpandSelected, c),
        KeyBinding::new("left", CollapseSelected, c),
        KeyBinding::new("enter", Open, c),
        KeyBinding::new("ctrl-enter", OpenTerminalHere, c),
        KeyBinding::new("alt-enter", InsertPath, c),
        KeyBinding::new("f2", Rename, c),
        KeyBinding::new("delete", Trash, c),
        KeyBinding::new("ctrl-c", CopyPath, c),
        KeyBinding::new("ctrl-alt-c", CopyRelativePath, c),
        KeyBinding::new("f5", Refresh, c),
        KeyBinding::new("escape", Cancel, c),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cmd {
    Open,
    Edit,
    OpenWithSystem,
    OpenTerminalHere,
    InsertPath,
    CopyPath,
    CopyRelativePath,
    Reveal,
    Rename,
    Delete,
    NewFile,
    NewFolder,
    Refresh,
}

enum EditTarget {
    Rename(PathBuf),
    New { dir: PathBuf, is_dir: bool },
}

struct Editing {
    target: EditTarget,
    input: Entity<InputState>,
    _sub: Subscription,
}

struct TreeMenu {
    pos: Point<Pixels>,
    /// None: the root folder (a click on empty space).
    target: Option<Arc<Entry>>,
    shown: Motion,
}

pub struct FileTree {
    model: TreeModel,
    /// Bumped when the root changes; reads started for an older root are dropped.
    generation: u64,
    root_error: bool,
    focus_handle: FocusHandle,
    scroll: UniformListScrollHandle,
    selected: Option<PathBuf>,
    sel_ix: Option<usize>,
    hovered: Option<usize>,
    icons: Option<Arc<dyn IconProvider>>,
    follow: bool,

    clock: Clock,
    /// The clock at this frame (rows read it while the list lays out).
    now: f64,
    sel_pill: Motion,
    sel_shown: Motion,
    hover_pill: Motion,
    hover_shown: Motion,
    header_hovered: bool,
    header_shown: Motion,
    chevrons: HashMap<PathBuf, Motion>,
    /// Rows fading in: path -> start time.
    appear: HashMap<PathBuf, f64>,

    editing: Option<Editing>,
    menu: Option<TreeMenu>,
    error: Option<SharedString>,
    error_task: Option<Task<()>>,
    pending_reveal: Option<PathBuf>,

    watcher: Option<notify::RecommendedWatcher>,
    watched: HashSet<PathBuf>,
    /// The sidebar is open (see `set_shown`).
    shown: bool,
    _watch_task: Task<()>,
    _poll_task: Task<()>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<FileTreeEvent> for FileTree {}

impl Focusable for FileTree {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

fn watch_relevant(kind: &notify::EventKind) -> bool {
    use notify::EventKind as K;
    use notify::event::ModifyKind as M;
    // content writes (Windows reports them as Modify(Any)) do not change the tree
    matches!(kind, K::Create(_) | K::Remove(_) | K::Modify(M::Name(_)) | K::Any | K::Other)
}

impl FileTree {
    pub fn new(root: PathBuf, _window: &mut Window, cx: &mut Context<Self>) -> Self {
        init(cx);
        // follow and show-hidden live in the settings, so the header toggles and the settings page agree
        let subs = vec![
            cx.observe_global::<Theme>(|_, cx| cx.notify()),
            cx.observe_global::<Settings>(|this: &mut Self, cx| {
                let s = Settings::get(cx);
                let (follow, hidden) = (s.follow_cwd, s.show_hidden);
                this.follow = follow;
                if this.model.show_hidden() != hidden {
                    this.model.set_show_hidden(hidden);
                    this.after_change(cx);
                }
                cx.notify();
            }),
        ];
        let (follow, show_hidden) = { let s = Settings::get(cx); (s.follow_cwd, s.show_hidden) };

        let (tx, mut rx) = mpsc::unbounded::<PathBuf>();
        let watcher = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            if let Ok(ev) = res
                && watch_relevant(&ev.kind) {
                    for p in ev.paths {
                        let _ = tx.unbounded_send(p);
                    }
                }
        })
        .map_err(|e| log::warn!("file tree: no watcher: {e}"))
        .ok();
        let watch_task = cx.spawn(async move |this, cx| {
            while let Some(first) = rx.next().await {
                // let a burst (a build, a checkout) settle into one reload per folder
                cx.background_executor().timer(Duration::from_millis(120)).await;
                let mut paths = vec![first];
                while let Ok(p) = rx.try_recv() {
                    paths.push(p);
                }
                if this.update(cx, |this, cx| this.on_disk_changes(paths, cx)).is_err() {
                    break;
                }
            }
        });

        // Windows reports no changes for WSL's file systems: their open folders are read again now and then
        let poll_task = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let Ok(dirs) = this.update(cx, |this, _| this.dirs_to_poll()) else { break };
                for dir in dirs {
                    let d = dir.clone();
                    let Ok(entries) = cx.background_spawn(async move { fsops::read_dir_entries(&d) }).await else { continue };
                    if this.update(cx, |this, cx| this.polled(dir, entries, cx)).is_err() {
                        return;
                    }
                }
            }
        });

        let mut this = Self {
            model: TreeModel::new(root),
            generation: 0,
            root_error: false,
            focus_handle: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            selected: None,
            sel_ix: None,
            hovered: None,
            icons: None,
            follow,
            clock: Clock::new(),
            now: 0.,
            sel_pill: Motion::at(springs::SNAPPY, 0.),
            sel_shown: Motion::at(springs::SNAPPY, 0.),
            hover_pill: Motion::at(springs::SNAPPY, 0.),
            hover_shown: Motion::at(springs::SNAPPY, 0.),
            header_hovered: false,
            header_shown: Motion::at(springs::SNAPPY, 0.),
            chevrons: HashMap::new(),
            appear: HashMap::new(),
            editing: None,
            menu: None,
            error: None,
            error_task: None,
            pending_reveal: None,
            watcher,
            watched: HashSet::new(),
            shown: true,
            _watch_task: watch_task,
            _poll_task: poll_task,
            _subs: subs,
        };
        if this.model.show_hidden() != show_hidden {
            this.model.set_show_hidden(show_hidden);
        }
        this.after_change(cx);
        this
    }

    // ---- public API ----

    pub fn root(&self) -> &Path {
        self.model.root()
    }

    /// Shows another folder.
    pub fn set_root(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if root == self.model.root() {
            return;
        }
        self.generation += 1;
        self.root_error = false;
        self.editing = None;
        self.menu = None;
        self.selected = None;
        self.sel_ix = None;
        self.hovered = None;
        self.pending_reveal = None;
        let now = self.tick();
        self.sel_shown.set_target(0., now, false);
        self.hover_shown.set_target(0., now, false);
        self.appear.clear();
        self.chevrons.clear();
        self.model.set_root(root);
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        self.after_change(cx);
    }

    /// Selects `path` and scrolls it into view, opening its parents (they are read first if needed). Does nothing
    /// for a path outside the root.
    pub fn reveal(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if path == self.model.root() || !self.model.expand_to(&path) {
            return;
        }
        self.pending_reveal = Some(path);
        self.after_change(cx);
    }

    /// What the app calls when the active terminal changes folder: with "follow" on, a folder under the root is
    /// opened and revealed, any other folder becomes the root.
    pub fn follow_cwd(&mut self, cwd: PathBuf, cx: &mut Context<Self>) {
        if !self.follow || cwd == self.model.root() {
            return;
        }
        if cwd.starts_with(self.model.root()) {
            self.model.expand(&cwd);
            self.reveal(cwd, cx);
        } else {
            self.set_root(cwd, cx);
        }
    }

    /// Whether the tree follows the active terminal's folder (a toggle in the header; on by default).
    pub fn follow(&self) -> bool {
        self.follow
    }

    /// Saved in the settings (`follow_cwd`).
    pub fn set_follow(&mut self, follow: bool, cx: &mut Context<Self>) {
        self.follow = follow;
        Settings::update(cx, |s| s.follow_cwd = follow);
        cx.notify();
    }

    pub fn show_hidden(&self) -> bool {
        self.model.show_hidden()
    }

    /// Hidden and system files are shown dimmed, or not at all.
    /// Saved in the settings (`show_hidden`).
    pub fn set_show_hidden(&mut self, show: bool, cx: &mut Context<Self>) {
        self.model.set_show_hidden(show);
        Settings::update(cx, |s| s.show_hidden = show);
        self.after_change(cx);
    }

    /// The icons to draw (a Zed icon theme). The built-in icons fill in where it returns None.
    pub fn set_icon_provider(&mut self, provider: Arc<dyn IconProvider>, cx: &mut Context<Self>) {
        self.icons = Some(provider);
        cx.notify();
    }

    /// Back to the built-in icons.
    pub fn clear_icon_provider(&mut self, cx: &mut Context<Self>) {
        self.icons = None;
        cx.notify();
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    /// Reads every shown folder again.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        for d in self.model.visible_dirs().to_vec() {
            self.load(d, cx);
        }
    }

    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        let now = self.tick();
        let animate = tyrus_ui::motion::animate(cx);
        for r in self.model.rows() {
            if r.expanded {
                let mut m = Motion::at(springs::SNAPPY, 1.);
                m.set_target(0., now, animate);
                self.chevrons.insert(r.entry.path.clone(), m);
            }
        }
        self.model.collapse_all();
        self.after_change(cx);
    }

    /// Whether the tree can be seen: a hidden one does not look for changes inside WSL.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        if shown && !self.shown && tyrus_ui::wsl::is_wsl(self.model.root()) {
            self.refresh(cx);
        }
        self.shown = shown;
    }

    // ---- loading and watching ----

    fn dirs_to_poll(&self) -> Vec<PathBuf> {
        if !self.shown || self.editing.is_some() || !tyrus_ui::wsl::is_wsl(self.model.root()) {
            return Vec::new();
        }
        self.model.visible_dirs().iter().filter(|d| self.model.is_loaded(d)).cloned().collect()
    }

    /// What a folder holds now; nothing is redrawn when it is what is shown.
    fn polled(&mut self, dir: PathBuf, entries: Vec<Entry>, cx: &mut Context<Self>) {
        let Some(old) = self.model.children(&dir) else { return };
        let same = old.len() == entries.len() && {
            let known: HashMap<&Path, bool> = old.iter().map(|e| (e.path.as_path(), e.is_dir)).collect();
            entries.iter().all(|e| known.get(e.path.as_path()) == Some(&e.is_dir))
        };
        if !same {
            self.loaded(self.generation, dir, Ok(entries), cx);
        }
    }

    fn tick(&mut self) -> f64 {
        self.clock.tick(Instant::now());
        self.now = self.clock.now();
        self.now
    }

    /// After any change to the model: read what is missing, watch what is shown, keep the selection on its row.
    fn after_change(&mut self, cx: &mut Context<Self>) {
        for dir in self.model.take_needs_load() {
            self.load(dir, cx);
        }
        self.sync_watches();
        let animate = tyrus_ui::motion::animate(cx);
        self.sync_selection(animate);
        self.try_reveal(animate);
        cx.notify();
    }

    fn load(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        let generation = self.generation;
        let d = dir.clone();
        let read = cx.background_spawn(async move { fsops::read_dir_entries(&d) });
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |this, cx| this.loaded(generation, dir, result, cx));
        })
        .detach();
    }

    fn loaded(&mut self, generation: u64, dir: PathBuf, result: std::io::Result<Vec<Entry>>, cx: &mut Context<Self>) {
        if generation != self.generation {
            return;
        }
        match result {
            Ok(entries) => {
                if dir == self.model.root() {
                    self.root_error = false;
                }
                let first = !self.model.is_loaded(&dir);
                let added = self.model.set_children(&dir, entries);
                if first {
                    self.stagger_in(&dir, cx);
                } else if !added.is_empty() && tyrus_ui::motion::animate(cx) {
                    let now = self.tick();
                    for (i, p) in added.into_iter().enumerate() {
                        self.appear.insert(p, now + STAGGER * i.min(STAGGER_MAX) as f64);
                    }
                }
            }
            Err(e) => {
                log::debug!("file tree: can't read {}: {e}", dir.display());
                if dir == self.model.root() {
                    self.root_error = true;
                }
                self.model.set_failed(&dir);
            }
        }
        if let Some(p) = &self.pending_reveal
            && p.parent() == Some(dir.as_path()) && self.model.index_of(p).is_none() {
                self.pending_reveal = None;
            }
        self.after_change(cx);
    }

    /// The children of `dir` fade in one after another.
    fn stagger_in(&mut self, dir: &Path, cx: &App) {
        if !tyrus_ui::motion::animate(cx) {
            return;
        }
        let now = self.tick();
        let show_hidden = self.model.show_hidden();
        if let Some(children) = self.model.children(dir) {
            for (i, e) in children.iter().filter(|e| show_hidden || !e.hidden).enumerate() {
                self.appear.insert(e.path.clone(), now + STAGGER * i.min(STAGGER_MAX) as f64);
            }
        }
    }

    fn sync_watches(&mut self) {
        let Some(w) = self.watcher.as_mut() else { return };
        let want: HashSet<PathBuf> =
            self.model.visible_dirs().iter().filter(|d| self.model.is_loaded(d) && !tyrus_ui::wsl::is_wsl(d)).cloned().collect();
        let add: Vec<PathBuf> = want.difference(&self.watched).cloned().collect();
        let drop: Vec<PathBuf> = self.watched.difference(&want).cloned().collect();
        for d in drop {
            let _ = w.unwatch(&d);
            self.watched.remove(&d);
        }
        for d in add {
            match w.watch(&d, notify::RecursiveMode::NonRecursive) {
                Ok(()) => {
                    self.watched.insert(d);
                }
                Err(e) => log::debug!("file tree: can't watch {}: {e}", d.display()),
            }
        }
    }

    fn on_disk_changes(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        let mut dirs: HashSet<PathBuf> = HashSet::new();
        for p in paths {
            if let Some(parent) = p.parent()
                && self.watched.contains(parent) {
                    dirs.insert(parent.to_path_buf());
                }
        }
        for d in dirs {
            self.load(d, cx);
        }
    }

    // ---- selection ----

    /// Keeps the selection on its row after rows came or went above it: the pill moves with the row, it does not
    /// glide there.
    fn sync_selection(&mut self, animate: bool) {
        let mut new_ix = self.selected.as_ref().and_then(|p| self.model.index_of(p));
        let same_path = new_ix.is_some();
        if new_ix.is_none() {
            // the selected row went away: its folder was closed (the folder takes the selection) or it was deleted
            let shown = self.selected.as_ref().and_then(|p| p.ancestors().skip(1).find_map(|a| self.model.index_of(a)));
            self.selected = shown.map(|ix| self.model.rows()[ix].entry.path.clone());
            new_ix = shown;
        }
        if new_ix == self.sel_ix {
            return;
        }
        let now = self.tick();
        match (self.sel_ix, new_ix) {
            (Some(old), Some(new)) => {
                // the row moved because rows came or went above it: the pill moves with it, it does not glide
                if same_path {
                    self.sel_pill.displace(new as f32 - old as f32, now);
                }
                self.sel_pill.set_target(new as f32, now, animate);
            }
            (None, Some(new)) => {
                self.sel_pill.set_target(new as f32, now, false);
                self.sel_shown.set_target(1., now, animate);
            }
            (_, None) => self.sel_shown.set_target(0., now, animate),
        }
        self.sel_ix = new_ix;
    }

    fn try_reveal(&mut self, animate: bool) {
        let Some(p) = self.pending_reveal.clone() else { return };
        if let Some(ix) = self.model.index_of(&p) {
            self.pending_reveal = None;
            self.select_ix_with(ix, ScrollStrategy::Center, animate);
        }
    }

    fn select_ix(&mut self, ix: usize, cx: &mut Context<Self>) {
        let animate = tyrus_ui::motion::animate(cx);
        self.select_ix_with(ix, ScrollStrategy::Nearest, animate);
        cx.notify();
    }

    fn select_ix_with(&mut self, ix: usize, strategy: ScrollStrategy, animate: bool) {
        let Some(row) = self.model.row(ix) else { return };
        if row.kind != RowKind::Entry {
            return;
        }
        self.selected = Some(row.entry.path.clone());
        let now = self.tick();
        let far = self.sel_ix.is_none_or(|old| (old as f32 - ix as f32).abs() > PILL_JUMP);
        self.sel_pill.set_target(ix as f32, now, animate && !far);
        self.sel_shown.set_target(1., now, animate);
        self.sel_ix = Some(ix);
        self.scroll.scroll_to_item(ix, strategy);
    }

    fn selected_row(&self) -> Option<&Row> {
        self.sel_ix.and_then(|ix| self.model.row(ix))
    }

    fn set_hovered(&mut self, ix: usize, hovered: bool, cx: &mut Context<Self>) {
        let now = self.tick();
        let animate = tyrus_ui::motion::animate(cx);
        if hovered {
            let jump = self.hovered.is_none_or(|old| (old as f32 - ix as f32).abs() > PILL_JUMP)
                || self.hover_shown.target() == 0.;
            self.hover_pill.set_target(ix as f32, now, animate && !jump);
            self.hover_shown.set_target(1., now, animate);
            self.hovered = Some(ix);
        } else if self.hovered == Some(ix) {
            self.hovered = None;
            self.hover_shown.set_target(0., now, animate);
        }
        cx.notify();
    }

    // ---- folders ----

    fn toggle(&mut self, dir: &Path, cx: &mut Context<Self>) {
        let expanded = self.model.is_expanded(dir);
        if expanded {
            self.collapse_dir(dir, cx);
        } else {
            self.expand_dir(dir, cx);
        }
    }

    fn turn_chevron(&mut self, dir: &Path, open: bool, cx: &App) {
        let now = self.tick();
        let animate = tyrus_ui::motion::animate(cx);
        let from = self.chevrons.get(dir).map(|m| m.value(now)).unwrap_or(if open { 0. } else { 1. });
        let mut m = Motion::at(springs::SNAPPY, from);
        m.set_target(if open { 1. } else { 0. }, now, animate);
        self.chevrons.insert(dir.to_path_buf(), m);
    }

    fn expand_dir(&mut self, dir: &Path, cx: &mut Context<Self>) {
        if !self.model.expand(dir) {
            return;
        }
        self.turn_chevron(dir, true, cx);
        if self.model.is_loaded(dir) {
            // shown from what was read before, then read again in case it changed
            self.stagger_in(dir, cx);
            self.load(dir.to_path_buf(), cx);
        }
        self.after_change(cx);
    }

    fn collapse_dir(&mut self, dir: &Path, cx: &mut Context<Self>) {
        if !self.model.collapse(dir) {
            return;
        }
        self.turn_chevron(dir, false, cx);
        // a field inside the closed folder goes away with it
        let inside = match self.editing.as_ref().map(|e| &e.target) {
            Some(EditTarget::Rename(p)) => p.starts_with(dir) && p != dir,
            Some(EditTarget::New { dir: d, .. }) => d.starts_with(dir),
            None => false,
        };
        if inside {
            self.editing = None;
        }
        self.after_change(cx);
    }
}
