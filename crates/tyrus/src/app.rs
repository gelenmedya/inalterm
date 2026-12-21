//! The main window's view: title bar, file tree sidebar, the pane group of terminals and pages, status bar, the
//! command palette and the new-tab menu; the window's material (HyperGlass, Mica, opaque) and the app's actions.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt as _;
use gpui_kit::component::TitleBar;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tyrus_panes::{PaneGroup, PaneGroupEvent, PaneItem, SplitDirection};
use tyrus_preview::{PreviewEvent, PreviewPanel};
use tyrus_proto::{SplitHint, WorkspaceEvent};
use tyrus_term::{ShellProfile, SpawnOptions, TerminalEvent, TerminalView};
use tyrus_tree::{FileTree, FileTreeEvent, IconProvider};
use tyrus_ui::icons::{IconName, icon, names};
use tyrus_ui::motion::{Clock, Motion, Spring, springs};
use tyrus_ui::widgets::{divider_v, icon_button};
use tyrus_ui::{Settings, Theme, t};
use tyrus_zed::{ExtensionsPage, IconTheme, ZedStore};

use crate::daemon;
use crate::files::{self, Kind};
use crate::glass::{Glass, Poll};
use crate::items::{PageItem, Saved, TermHost, TerminalItem, parse_key, typed_paths};
use crate::keys;
use crate::palette::{Cmd, Mode, Palette, PaletteEvent, Row};
use crate::settings_page::{SettingsEvent, SettingsPage};
use crate::shells;
use crate::state::{self, State};

const SIDEBAR_MIN: f32 = 160.;
const SIDEBAR_MAX: f32 = 560.;
const PREVIEW_MIN: f32 = 240.;
/// What the panes keep beside the preview.
const PANES_MIN: f32 = 240.;
const STATUS_HEIGHT: f32 = 24.;
const MENU_W: f32 = 268.;
/// Where the new-tab menu opens: just below the title bar.
const MENU_TOP: f32 = 40.;
/// The active terminal's folder in the title bar: off for now (the status bar shows the folder).
const SHOW_BREADCRUMB: bool = false;
const MENU_OPEN: Spring = Spring::new(28.0, 0.78);

/// A terminal of this window: the host the pane shows and the terminal inside it.
struct Term {
    host: WeakEntity<TermHost>,
    term: WeakEntity<TerminalView>,
}

/// The new-tab menu (the shells), open below the arrow next to the title bar's "+".
struct ShellMenu {
    at: Point<Pixels>,
    opened: f64,
    appear: Motion,
    closing: bool,
}

/// How a file was asked for.
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    /// A single click: only shown when that is harmless.
    Show,
    Open,
}

/// A side panel whose edge is being dragged.
#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Sidebar,
    Preview,
}

/// Compact close confirmation shown only when `on_close == "ask"` and terminals/agents are busy.
struct CloseModal {
    remember: bool,
    busy_count: usize,
    total_count: usize,
}

/// Compact modal to name or rename a terminal (`backend`, `reviewer`, `tests`, ...).
struct RenameModal {
    target: WeakEntity<TerminalView>,
    terminal_id: Option<u32>,
    input: Entity<InputState>,
    error: Option<String>,
    _sub: Subscription,
}

pub struct Workspace {
    panes: Entity<PaneGroup>,
    tree: Entity<FileTree>,
    /// The panel right of the panes.
    preview: Entity<PreviewPanel>,
    preview_open: bool,
    preview_w: Motion,
    terms: Vec<Term>,
    /// Active daemon session name when `tyrus-daemon` is connected.
    daemon_session: Option<String>,
    _daemon_watch: Option<Task<()>>,
    allow_close: bool,
    close_modal: Option<CloseModal>,
    rename_modal: Option<RenameModal>,
    /// The terminal last active (what the title bar, status bar and file tree follow while a page is active).
    current: Option<WeakEntity<TerminalView>>,
    settings_page: WeakEntity<SettingsPage>,
    extensions_page: WeakEntity<ExtensionsPage>,
    palette: Option<Entity<Palette>>,
    /// Where the keyboard was before the palette opened.
    palette_return: Option<FocusHandle>,
    menu: Option<ShellMenu>,
    icon_theme: Option<Arc<IconTheme>>,
    state: State,
    clock: Clock,
    sidebar: Motion,
    resizing: Option<Edge>,
    glass: Glass,
    /// The backdrop last put on the window: (HyperGlass wanted, material).
    applied: Option<(bool, WindowBackgroundAppearance)>,
    /// The HyperGlass look last handed to the engine.
    glass_look: Option<([u8; 5], bool)>,
    /// When the taskbar button was last flashed for a terminal (at most every few seconds).
    last_flash: Option<Instant>,
    save_task: Option<Task<()>>,
    focus_handle: FocusHandle,
    _subs: Vec<Subscription>,
}

/// The logo's mark and its wordmark (served by main.rs' asset source), drawn in the text colour.
pub const LOGO_ICON: &str = "tyrus/icon.svg";
pub const LOGO_WORDMARK: &str = "tyrus/wordmark.svg";

/// Zed icon themes in the file tree: the theme's own SVG files, drawn in their colours.
struct ZedIcons(Arc<IconTheme>);

impl IconProvider for ZedIcons {
    fn icon(&self, path: &Path, is_dir: bool, expanded: bool) -> Option<SharedString> {
        self.0.icon_for(path, is_dir, expanded).map(|p| SharedString::from(p.to_string_lossy().into_owned()))
    }
}

/// What a new window starts with.
pub enum Start {
    /// A terminal in this folder (a fresh window opened at a given path).
    Folder(Option<PathBuf>),
    /// The saved layout, else a terminal in the home folder.
    Restore,
}

impl Workspace {
    pub fn new(start: Start, state: State, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home = home();
        let is_restore = matches!(start, Start::Restore);
        let (cwd, layout) = match start {
            Start::Folder(cwd) => (cwd.filter(|p| p.is_dir() || tyrus_ui::wsl::is_wsl(p)), None),
            Start::Restore => (None, state.layout.clone()),
        };

        // Connect to or auto-start `tyrus-daemon` when enabled in settings
        let daemon_session = if Settings::get(cx).daemon {
            let s = daemon::session_name();
            daemon::ensure_daemon(&s).then_some(s)
        } else {
            None
        };
        let existing_daemon_terms = daemon_session
            .as_deref()
            .filter(|_| is_restore)
            .map(daemon::list_terminals)
            .unwrap_or_default();

        // the panes: warm re-attach to surviving daemon session, else saved layout, else one terminal
        let made: Rc<std::cell::RefCell<Vec<Made>>> = Rc::default();
        let panes = {
            let made = made.clone();
            let first_cwd = cwd.clone();
            let ds = daemon_session.clone();
            cx.new(|cx| {
                if !existing_daemon_terms.is_empty()
                    && let Some(session) = ds.as_deref()
                {
                    let live_ids: std::collections::HashSet<u32> = existing_daemon_terms.iter().map(|t| t.id).collect();
                    let attached_ids: Rc<std::cell::RefCell<std::collections::HashSet<u32>>> = Rc::default();
                    let daemon_layout = daemon::get_layout(session)
                        .and_then(|t| toml::from_str::<tyrus_panes::SerializedLayout>(&t).ok());
                    let mut group = daemon_layout.as_ref().and_then(|l| {
                        PaneGroup::from_layout(
                            l,
                            |key, window, cx| {
                                if let Some(Saved::DaemonTerminal { id }) = parse_key(key)
                                    && live_ids.contains(&id)
                                {
                                    attached_ids.borrow_mut().insert(id);
                                    return make_saved(key, &made, ds.as_deref(), window, cx);
                                }
                                if matches!(parse_key(key), Some(Saved::Settings | Saved::Extensions)) {
                                    return make_saved(key, &made, ds.as_deref(), window, cx);
                                }
                                None
                            },
                            window,
                            cx,
                        )
                    });
                    // Attach any live daemon terminals not yet in the saved layout
                    for info in &existing_daemon_terms {
                        if attached_ids.borrow().contains(&info.id) {
                            continue;
                        }
                        let (item, m) = make_terminal(
                            SpawnOptions {
                                daemon_session: ds.clone(),
                                attach_id: Some(info.id),
                                name: info.name.clone(),
                                ..Default::default()
                            },
                            None,
                            window,
                            cx,
                        );
                        made.borrow_mut().push(m);
                        match &mut group {
                            Some(g) => g.add_tab(item, window, cx),
                            None => group = Some(PaneGroup::new(item, window, cx)),
                        }
                    }
                    if let Some(g) = group {
                        return g;
                    }
                }
                let restored = layout.as_ref().and_then(|l| {
                    PaneGroup::from_layout(l, |key, window, cx| make_saved(key, &made, ds.as_deref(), window, cx), window, cx)
                });
                restored.unwrap_or_else(|| {
                    let (item, m) = make_terminal(
                        SpawnOptions { cwd: first_cwd, daemon_session: ds.clone(), ..Default::default() },
                        None,
                        window,
                        cx,
                    );
                    made.borrow_mut().push(m);
                    PaneGroup::new(item, window, cx)
                })
            })
        };
        let root = cwd.unwrap_or_else(|| {
            // the tree starts where the active terminal is (when Windows can read that path; WSL shorthands like "~" update on prompt)
            panes.read(cx).active_item().and_then(|i| {
                made.borrow().iter().find_map(|m| match m {
                    Made::Term(h, t) if h.entity_id() == i.view().entity_id() => t.read(cx).cwd(),
                    _ => None,
                })
            })
            .filter(|p| p.is_dir() || tyrus_ui::wsl::is_wsl(p))
            .unwrap_or(home)
        });
        let tree = cx.new(|cx| FileTree::new(root, window, cx));
        let preview = cx.new(PreviewPanel::new);

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&panes, window, Self::on_panes));
        subs.push(cx.subscribe_in(&tree, window, Self::on_tree));
        subs.push(cx.subscribe_in(&preview, window, |this, _, e: &PreviewEvent, window, cx| match e {
            PreviewEvent::Close => this.close_preview(window, cx),
            PreviewEvent::Expand => {
                this.state.board_expanded = !this.state.board_expanded;
                this.state.save();
                cx.notify();
            }
            PreviewEvent::Open(path) => this.open_file(path.clone(), Ask::Show, window, cx),
        }));
        // coming back to the window is looking at its active terminal
        subs.push(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active()
                && let Some(t) = this.active_terminal(cx)
            {
                t.update(cx, |t, cx| t.mark_seen(cx));
            }
        }));
        subs.push(cx.observe_global_in::<Theme>(window, |this, window, cx| {
            this.sync_backdrop(window, cx);
            cx.notify();
        }));
        subs.push(cx.observe_global_in::<ZedStore>(window, |this, _, cx| {
            this.sync_icon_theme(cx);
            cx.notify();
        }));
        subs.push(cx.observe_global::<shells::Shells>(|_, cx| cx.notify()));
        subs.push(cx.observe_window_appearance(window, |_, window, cx| {
            Theme::set_system_dark(tyrus_ui::look::is_dark(window.appearance()), cx);
        }));

        subs.push(cx.on_app_quit(|this, cx| {
            this.leave_preview(cx);
            async {}
        }));

        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            if let Some(ws) = weak.upgrade() {
                return ws.update(cx, |ws, cx| ws.handle_window_close(window, cx));
            }
            true
        });

        // the tree starts closed unless Settings says otherwise; its width is remembered
        let mut state = state;
        state.sidebar_open = Settings::get(cx).show_file_tree;
        let open = if state.sidebar_open { state.sidebar_width } else { 0. };
        let shown = state.sidebar_open;
        tree.update(cx, |tree, cx| tree.set_shown(shown, cx));
        let mut this = Self {
            panes,
            tree,
            preview,
            preview_open: false,
            preview_w: Motion::at(springs::LIVELY, 0.),
            terms: Vec::new(),
            daemon_session,
            _daemon_watch: None,
            allow_close: false,
            close_modal: None,
            rename_modal: None,
            current: None,
            settings_page: WeakEntity::new_invalid(),
            extensions_page: WeakEntity::new_invalid(),
            palette: None,
            palette_return: None,
            menu: None,
            icon_theme: None,
            state,
            clock: Clock::new(),
            sidebar: Motion::at(springs::LIVELY, open),
            resizing: None,
            glass: Glass::default(),
            applied: None,
            glass_look: None,
            last_flash: None,
            save_task: None,
            focus_handle: cx.focus_handle(),
            _subs: subs,
        };
        for m in made.borrow_mut().drain(..) {
            this.adopt(m, window, cx);
        }
        this.start_daemon_watch(window, cx);
        this.save_daemon_layout(cx);
        this.sync_active(window, cx);
        this.sync_icon_theme(cx);
        this.sync_backdrop(window, cx);
        this.dev_open(window, cx);
        this
    }

    /// `TYRUS_OPEN=palette|themes|shells|menu|settings|extensions` opens that at start: a development aid for
    /// looking at a surface without clicking to it.
    ///
    /// `TYRUS_OPEN=file:<path>` opens a file as the tree does.
    ///
    /// `TYRUS_TYPE=<text>` types the text (`\r` for Enter) into the first terminal: for measuring a flood of output.
    fn dev_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(text) = std::env::var("TYRUS_TYPE")
            && let Some(t) = self.active_terminal(cx)
        {
            let text = text.replace("\\r", "\r");
            let t = t.downgrade();
            // after the shell is up: a line editor starting (PSReadLine) drops what was typed before it
            cx.spawn(async move |_, cx| {
                cx.background_executor().timer(Duration::from_millis(2500)).await;
                let _ = t.update(cx, |t, cx| t.send_text(&text, cx));
            })
            .detach();
        }
        let Ok(what) = std::env::var("TYRUS_OPEN") else { return };
        let weak = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |this, cx| match what.as_str() {
                "palette" => this.toggle_palette(Mode::Commands, window, cx),
                "themes" => this.toggle_palette(Mode::Themes, window, cx),
                "shells" => this.toggle_palette(Mode::Shells, window, cx),
                "menu" => this.open_menu(point(px(700.), px(40.)), cx),
                "settings" => this.open_settings(window, cx),
                "extensions" => this.open_extensions(window, cx),
                other => {
                    if let Some(path) = other.strip_prefix("file:") {
                        this.open_file(PathBuf::from(path), Ask::Open, window, cx);
                    }
                }
            });
        });
    }

    // ---- making items ----------------------------------------------------------------------------------------------

    /// Subscribes to an item made for this window.
    fn adopt(&mut self, made: Made, window: &mut Window, cx: &mut Context<Self>) {
        match made {
            Made::Term(host, term) => {
                cx.subscribe_in(&term, window, Self::on_terminal).detach();
                self.terms.push(Term { host: host.downgrade(), term: term.downgrade() });
            }
            Made::Settings(page) => {
                cx.subscribe_in(&page, window, |this, _, e: &SettingsEvent, window, cx| match e {
                    SettingsEvent::OpenExtensions => this.open_extensions(window, cx),
                })
                .detach();
                self.settings_page = page.downgrade();
            }
            Made::Extensions(page) => self.extensions_page = page.downgrade(),
        }
    }

    fn new_terminal(&mut self, shell: Option<ShellProfile>, cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Box<dyn PaneItem> {
        let has_default_dir = !Settings::get(cx).default_dir.trim().is_empty();
        let cwd = cwd.or_else(|| (!has_default_dir).then(|| self.active_terminal(cx).and_then(|t| t.read(cx).cwd())).flatten());
        let daemon_session = self.daemon_session.clone();
        let (item, made) = make_terminal(SpawnOptions { shell, cwd, daemon_session, ..Default::default() }, None, window, cx);
        self.adopt(made, window, cx);
        item
    }

    fn open_terminal(&mut self, shell: Option<ShellProfile>, cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let item = self.new_terminal(shell, cwd, window, cx);
        self.panes.update(cx, |p, cx| p.add_tab(item, window, cx));
    }

    fn open_shell(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let shell = shells::list(cx).iter().find(|s| s.id == id).cloned().or_else(|| tyrus_term::pick_shell(id));
        self.open_terminal(shell, None, window, cx);
    }

    fn split(&mut self, dir: SplitDirection, window: &mut Window, cx: &mut Context<Self>) {
        // a split runs the same shell as the terminal it splits, in its folder
        let active = self.active_terminal(cx);
        let shell = active.as_ref().and_then(|t| t.read(cx).shell().cloned());
        let cwd = active.as_ref().and_then(|t| t.read(cx).cwd());
        let item = self.new_terminal(shell, cwd, window, cx);
        self.panes.update(cx, |p, cx| p.split(dir, item, window, cx));
    }

    /// Activates the tab showing `view`, if it is in this window.
    fn activate_view(&mut self, view: EntityId, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let found = {
            let panes = self.panes.read(cx);
            panes.panes().into_iter().find_map(|pane| {
                panes.pane_items(pane).iter().position(|(_, item)| item.view().entity_id() == view).map(|ix| (pane, ix))
            })
        };
        let Some((pane, ix)) = found else { return false };
        self.panes.update(cx, |p, cx| {
            p.activate_pane(pane, window, cx);
            p.activate_tab(ix, window, cx);
        });
        true
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.settings_page.upgrade()
            && self.activate_view(page.entity_id(), window, cx)
        {
            return;
        }
        let (item, made) = make_settings(window, cx);
        self.adopt(made, window, cx);
        self.panes.update(cx, |p, cx| p.add_tab(item, window, cx));
    }

    fn open_extensions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.extensions_page.upgrade()
            && self.activate_view(page.entity_id(), window, cx)
        {
            return;
        }
        let (item, made) = make_extensions(window, cx);
        self.adopt(made, window, cx);
        self.panes.update(cx, |p, cx| p.add_tab(item, window, cx));
    }

    // ---- what is active --------------------------------------------------------------------------------------------

    fn live_terms(&self) -> impl Iterator<Item = (Entity<TermHost>, Entity<TerminalView>)> + '_ {
        self.terms.iter().filter_map(|t| Some((t.host.upgrade()?, t.term.upgrade()?)))
    }

    /// The terminal in the active tab, else the one active last.
    fn active_terminal(&self, cx: &App) -> Option<Entity<TerminalView>> {
        let active = self.panes.read(cx).active_item().map(|i| i.view().entity_id());
        active
            .and_then(|id| self.live_terms().find(|(h, _)| h.entity_id() == id).map(|(_, t)| t))
            .or_else(|| self.current.as_ref().and_then(|w| w.upgrade()))
            .or_else(|| self.live_terms().last().map(|(_, t)| t))
    }

    /// Follows a change of the active tab: the file tree, the window's title.
    fn sync_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.terms.retain(|t| t.term.upgrade().is_some());
        let Some(term) = self.active_terminal(cx) else { return };
        let changed = self.current.as_ref().and_then(|w| w.upgrade()).is_none_or(|c| c != term);
        self.current = Some(term.downgrade());
        // an editor has no folder of its own to go to: the tree stays on the file that was opened from it
        if changed && !self.is_editor(&term, cx) && let Some(cwd) = term.read(cx).cwd() {
            self.tree.update(cx, |tree, cx| tree.follow_cwd(cwd, cx));
        }
        let title = term.read(cx).title();
        window.set_window_title(&format!("{title} — Tyrus"));
    }

    fn on_panes(&mut self, _: &Entity<PaneGroup>, e: &PaneGroupEvent, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            PaneGroupEvent::Empty => {
                // text that could not be saved keeps the window
                if !self.leave_preview(cx) {
                    self.open_terminal(None, None, window, cx);
                    return;
                }
                self.save_state(window, cx);
                self.glass.stop();
                window.remove_window();
            }
            PaneGroupEvent::ActiveItemChanged => {
                self.sync_active(window, cx);
                self.save_daemon_layout(cx);
                cx.notify();
            }
            PaneGroupEvent::NewTabRequested { .. } => self.open_terminal(None, None, window, cx),
            PaneGroupEvent::NewTabMenu { position, .. } => self.open_menu(point(position.x, px(MENU_TOP)), cx),
            PaneGroupEvent::CloseRequested { pane, item } => {
                let (pane, item) = (*pane, *item);
                self.close_daemon_item(pane, item, cx);
                self.panes.update(cx, |p, cx| p.close_item(pane, item, true, window, cx));
            }
            PaneGroupEvent::TabDoubleClicked { .. } => self.open_rename_modal(window, cx),
            PaneGroupEvent::LayoutChanged => self.save_soon(cx),
        }
    }

    fn on_tree(&mut self, _: &Entity<FileTree>, e: &FileTreeEvent, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            FileTreeEvent::ShowFile(p) => self.open_file(p.clone(), Ask::Show, window, cx),
            FileTreeEvent::OpenFile(p) => self.open_file(p.clone(), Ask::Open, window, cx),
            FileTreeEvent::EditFile(p) => self.edit_file(p.clone(), window, cx),
            FileTreeEvent::OpenWithSystem(p) => cx.open_with_system(p),
            FileTreeEvent::OpenTerminalHere(p) => self.open_terminal(None, Some(p.clone()), window, cx),
            FileTreeEvent::InsertPath(p) => {
                if let Some(t) = self.active_terminal(cx) {
                    let text = typed_paths(&t, std::slice::from_ref(p), cx);
                    t.update(cx, |t, cx| t.send_text(&text, cx));
                    let handle = t.read(cx).focus_handle(cx);
                    handle.focus(window, cx);
                }
            }
        }
    }

    fn on_terminal(&mut self, term: &Entity<TerminalView>, e: &TerminalEvent, window: &mut Window, cx: &mut Context<Self>) {
        let is_active = self.active_terminal(cx).is_some_and(|t| &t == term);
        match e {
            TerminalEvent::TitleChanged => {
                if is_active {
                    let title = term.read(cx).title();
                    window.set_window_title(&format!("{title} — Tyrus"));
                }
                cx.notify();
            }
            TerminalEvent::CwdChanged(cwd) => {
                // the layout keeps each terminal's folder
                self.save_soon(cx);
                if is_active {
                    let cwd = cwd.clone();
                    self.tree.update(cx, |tree, cx| tree.follow_cwd(cwd, cx));
                }
                cx.notify();
            }
            TerminalEvent::Exited(Some(tyrus_term::NO_EDITOR)) if self.is_editor(term, cx) => {
                let file = self.live_terms().find(|(_, t)| t == term).and_then(|(h, _)| h.read(cx).file.clone());
                self.close_editor(term.clone(), window, cx);
                if let Some(file) = file {
                    self.edit_in_panel(file, window, cx);
                }
            }
            TerminalEvent::Exited(code) => {
                // an editor that ended well takes its tab with it
                if *code == Some(0) && self.is_editor(term, cx) {
                    self.close_editor(term.clone(), window, cx);
                }
                cx.notify();
            }
            TerminalEvent::Bell | TerminalEvent::Notify { .. } => {
                let window_active = window.is_window_active();
                if !(is_active && window_active) {
                    term.update(cx, |t, cx| t.set_attention(cx));
                }
                if !window_active {
                    self.flash(window);
                }
                cx.notify();
            }
            TerminalEvent::StatusChanged => {
                // a program that waits for the user or finished while the window is elsewhere
                use tyrus_term::Activity;
                let wants_look = matches!(term.read(cx).activity(), Some(Activity::Waiting | Activity::Done { fade: 1.0 } | Activity::Error { fade: 1.0 }));
                if wants_look && !window.is_window_active() {
                    self.flash(window);
                }
                cx.notify();
            }
            TerminalEvent::OpenPath(p) => self.open_file(p.clone(), Ask::Open, window, cx),
        }
    }

    /// A file from the tree or a ctrl-click goes where it belongs: pictures to the preview, text to an editor, the rest
    /// to the program Windows has for it. A folder becomes the tree's root.
    fn open_file(&mut self, path: PathBuf, ask: Ask, window: &mut Window, cx: &mut Context<Self>) {
        let p = path.clone();
        let kind = cx.background_spawn(async move { files::kind(&p) });
        cx.spawn_in(window, async move |this, cx| {
            let kind = kind.await;
            let _ = this.update_in(cx, |this, window, cx| match kind {
                Kind::Folder => this.tree.update(cx, |tree, cx| tree.set_root(path, cx)),
                Kind::Preview => this.show_preview(path, window, cx),
                Kind::Text => this.edit_file(path, window, cx),
                Kind::Other if ask == Ask::Open => cx.open_with_system(&path),
                Kind::Other => {}
            });
        })
        .detach();
    }

    fn is_editor(&self, term: &Entity<TerminalView>, cx: &App) -> bool {
        self.live_terms().any(|(h, t)| &t == term && h.read(cx).file.is_some())
    }

    /// The file in a terminal editor, in a tab of its own (the one it already has, if it is open); in the panel where
    /// there is none.
    fn edit_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        let open = self.live_terms().find(|(h, t)| h.read(cx).file.as_ref() == Some(&path) && t.read(cx).exited().is_none());
        if let Some((host, _)) = open
            && self.activate_view(host.entity_id(), window, cx)
        {
            return;
        }
        let active = self.active_terminal(cx);
        let shell = active.as_ref().and_then(|t| t.read(cx).shell().cloned());
        // the editor starts in the project the terminal is in, else next to the file
        let cwd = active
            .and_then(|t| t.read(cx).cwd())
            .filter(|c| path.starts_with(c))
            .or_else(|| path.parent().map(Path::to_path_buf))
            .unwrap_or_else(home);
        let setting = Settings::get(cx).editor.clone();
        let Some((shell, command)) = tyrus_term::editor_command(&path, &cwd, shell.as_ref(), &setting) else {
            self.edit_in_panel(path, window, cx);
            return;
        };
        let title = path.file_name().map(|n| n.to_string_lossy().into_owned());
        let opts = SpawnOptions { shell: Some(shell), cwd: Some(cwd), command: Some(command), title, ..Default::default() };
        let (item, made) = make_terminal(opts, Some(path), window, cx);
        self.adopt(made, window, cx);
        self.panes.update(cx, |p, cx| p.add_tab(item, window, cx));
    }

    /// Closes an editor's tab. The window's last tab gives way to a terminal: leaving an editor is not leaving Tyrus.
    fn close_editor(&mut self, term: Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some((host, _)) = self.live_terms().find(|(_, t)| t == &term) else { return };
        let (found, tabs) = {
            let panes = self.panes.read(cx);
            let all: Vec<_> = panes.panes().into_iter().flat_map(|pane| panes.pane_items(pane).into_iter().map(move |(id, i)| (pane, id, i.view().entity_id()))).collect();
            (all.iter().find(|(_, _, v)| *v == host.entity_id()).map(|(p, i, _)| (*p, *i)), all.len())
        };
        let Some((pane, item)) = found else { return };
        if tabs == 1 {
            let shell = term.read(cx).shell().cloned();
            self.open_terminal(shell, None, window, cx);
        }
        self.panes.update(cx, |p, cx| p.close_item(pane, item, true, window, cx));
    }

    /// A picture or Markdown in the panel on the right.
    fn show_preview(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_open = true;
        self.preview.update(cx, |p, cx| p.open(path, window, cx));
        cx.notify();
    }

    /// Any text file in the panel's own editor.
    fn edit_in_panel(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_open = true;
        self.preview.update(cx, |p, cx| p.edit(path, window, cx));
        cx.notify();
    }

    /// Saves what was typed in the panel. False when that needs an answer, which the panel then asks for.
    fn leave_preview(&mut self, cx: &mut Context<Self>) -> bool {
        self.preview.update(cx, |p, cx| p.save(cx))
    }

    /// A board remembers a width of its own.
    fn preview_width(&mut self, cx: &App) -> &mut f32 {
        if self.preview.read(cx).is_board(cx) { &mut self.state.board_width } else { &mut self.state.preview_width }
    }

    fn close_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.leave_preview(cx) {
            return;
        }
        self.preview_open = false;
        let had_keys = self.preview.read(cx).focus_handle(cx).contains_focused(window, cx);
        if had_keys {
            self.focus_terminal(window, cx);
        }
        cx.notify();
    }

    fn sync_icon_theme(&mut self, cx: &mut Context<Self>) {
        let now = tyrus_zed::active_icon_theme(cx);
        let same = match (&now, &self.icon_theme) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        self.icon_theme = now.clone();
        self.tree.update(cx, |tree, cx| match now {
            Some(theme) => tree.set_icon_provider(Arc::new(ZedIcons(theme)), cx),
            None => tree.clear_icon_provider(cx),
        });
    }

    // ---- sidebar, zoom, state --------------------------------------------------------------------------------------

    fn toggle_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.set_sidebar(!self.state.sidebar_open, cx);
        if !self.state.sidebar_open && self.tree.read(cx).focus_handle(cx).contains_focused(window, cx) {
            self.focus_terminal(window, cx);
        }
    }

    fn set_sidebar(&mut self, open: bool, cx: &mut Context<Self>) {
        self.state.sidebar_open = open;
        self.state.save();
        self.tree.update(cx, |tree, cx| tree.set_shown(open, cx));
        cx.notify();
    }

    fn focus_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.sidebar_open {
            self.set_sidebar(true, cx);
        }
        let handle = self.tree.read(cx).focus_handle(cx);
        handle.focus(window, cx);
        cx.notify();
    }

    fn focus_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(t) = self.active_terminal(cx) {
            let handle = t.read(cx).focus_handle(cx);
            handle.focus(window, cx);
        }
    }

    fn zoom(&mut self, delta: Option<f32>, cx: &mut Context<Self>) {
        let Some(t) = self.active_terminal(cx) else { return };
        t.update(cx, |t, cx| {
            let size = delta.map(|d| t.font_size(cx) + d);
            t.set_font_size(size, cx);
        });
    }

    /// Saves the layout a moment after the last change (a divider being dragged changes it many times).
    fn save_soon(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(900)).await;
            let _ = this.update(cx, |this, cx| {
                this.state.layout = Some(this.panes.read(cx).serialize(cx));
                this.state.save();
                this.save_daemon_layout(cx);
            });
        }));
    }

    fn save_daemon_layout(&self, cx: &App) {
        let Some(session) = &self.daemon_session else { return };
        let terms: Vec<(EntityId, Option<u32>)> =
            self.live_terms().map(|(h, t)| (h.entity_id(), t.read(cx).terminal_id())).collect();
        let layout = self.panes.read(cx).serialize_with(
            |item, cx| {
                let vid = item.view().entity_id();
                if let Some((_, Some(tid))) = terms.iter().find(|(h, _)| *h == vid) {
                    return Some(format!("daemon|{tid}"));
                }
                item.persist_id(cx)
            },
            cx,
        );
        let placements = compute_placements(&layout);
        if let Ok(toml_str) = toml::to_string(&layout) {
            daemon::set_layout(session, toml_str, placements);
        }
    }

    fn close_daemon_item(&self, pane: tyrus_panes::PaneId, item_id: tyrus_panes::ItemId, cx: &App) {
        let Some(session) = &self.daemon_session else { return };
        let view_id = self
            .panes
            .read(cx)
            .pane_items(pane)
            .into_iter()
            .find(|(id, _)| *id == item_id)
            .map(|(_, item)| item.view().entity_id());
        if let Some(vid) = view_id
            && let Some((_, term)) = self.live_terms().find(|(h, _)| h.entity_id() == vid)
            && let Some(tid) = term.read(cx).terminal_id()
        {
            daemon::close_terminal(session, tid);
        }
    }

    fn close_active_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = &self.daemon_session
            && let Some(active_view) = self.panes.read(cx).active_item().map(|i| i.view().entity_id())
            && let Some((_, term)) = self.live_terms().find(|(h, _)| h.entity_id() == active_view)
            && let Some(tid) = term.read(cx).terminal_id()
        {
            daemon::close_terminal(session, tid);
        }
        self.panes.update(cx, |p, cx| p.close_active(window, cx));
    }

    fn close_active_split(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(session) = &self.daemon_session {
            let active_pane = self.panes.read(cx).active_pane();
            let views: Vec<EntityId> = self.panes.read(cx).pane_items(active_pane).into_iter().map(|(_, i)| i.view().entity_id()).collect();
            for (_, term) in self.live_terms().filter(|(h, _)| views.contains(&h.entity_id())) {
                if let Some(tid) = term.read(cx).terminal_id() {
                    daemon::close_terminal(session, tid);
                }
            }
        }
        self.panes.update(cx, |p, cx| p.close_active_pane(window, cx));
    }

    // ---- daemon watch, close UX, rename UX -------------------------------------------------------------------------

    fn start_daemon_watch(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.daemon_session.clone() else { return };
        let Ok(mut rx) = daemon::watch_workspace(&session) else { return };
        self._daemon_watch = Some(cx.spawn_in(window, async move |this, cx| {
            while let Some(ev) = rx.next().await {
                let alive = this.update_in(cx, |this, window, cx| this.on_daemon_event(ev, window, cx));
                if alive.is_err() {
                    break;
                }
            }
        }));
    }

    fn on_daemon_event(&mut self, ev: WorkspaceEvent, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            WorkspaceEvent::Opened { terminal, split, origin_id, focus, from_gui } => {
                if from_gui {
                    self.save_daemon_layout(cx);
                    return;
                }
                // Ignore if already attached in this window
                if self.live_terms().any(|(_, t)| t.read(cx).terminal_id() == Some(terminal.id)) {
                    return;
                }
                let Some(session) = self.daemon_session.clone() else { return };
                let (item, made) = make_terminal(
                    SpawnOptions {
                        daemon_session: Some(session),
                        attach_id: Some(terminal.id),
                        name: terminal.name.clone(),
                        ..Default::default()
                    },
                    None,
                    window,
                    cx,
                );
                let host_id = match &made {
                    Made::Term(h, _) => Some(h.entity_id()),
                    _ => None,
                };
                self.adopt(made, window, cx);
                // If an origin terminal was specified, activate its pane before splitting
                let origin_host = origin_id.and_then(|oid| {
                    self.live_terms()
                        .find(|(_, t)| t.read(cx).terminal_id() == Some(oid))
                        .map(|(h, _)| h.entity_id())
                });
                if let Some(ohid) = origin_host {
                    self.activate_view(ohid, window, cx);
                }
                match split {
                    Some(SplitHint::Right) => self.panes.update(cx, |p, cx| p.split(SplitDirection::Right, item, window, cx)),
                    Some(SplitHint::Down) => self.panes.update(cx, |p, cx| p.split(SplitDirection::Down, item, window, cx)),
                    Some(SplitHint::Left) => self.panes.update(cx, |p, cx| p.split(SplitDirection::Left, item, window, cx)),
                    Some(SplitHint::Up) => self.panes.update(cx, |p, cx| p.split(SplitDirection::Up, item, window, cx)),
                    Some(SplitHint::Tab) | None => self.panes.update(cx, |p, cx| p.add_tab(item, window, cx)),
                }
                if focus
                    && let Some(hid) = host_id
                {
                    self.activate_view(hid, window, cx);
                }
                self.save_daemon_layout(cx);
                cx.notify();
            }
            WorkspaceEvent::Closed { id, .. } => {
                let target_host = self.live_terms().find(|(_, t)| t.read(cx).terminal_id() == Some(id)).map(|(h, _)| h.entity_id());
                if let Some(hid) = target_host {
                    let found = {
                        let panes = self.panes.read(cx);
                        panes.panes().into_iter().find_map(|pane| {
                            panes
                                .pane_items(pane)
                                .into_iter()
                                .find(|(_, item)| item.view().entity_id() == hid)
                                .map(|(item_id, _)| (pane, item_id))
                        })
                    };
                    if let Some((pane, item_id)) = found {
                        self.panes.update(cx, |p, cx| p.close_item(pane, item_id, true, window, cx));
                    }
                }
            }
            WorkspaceEvent::Renamed { id, name } => {
                if let Some((_, term)) = self.live_terms().find(|(_, t)| t.read(cx).terminal_id() == Some(id)) {
                    term.update(cx, |t, cx| t.set_custom_name(name, cx));
                    cx.notify();
                }
            }
            WorkspaceEvent::Focused { id } => {
                let target_host = self
                    .live_terms()
                    .find(|(_, t)| t.read(cx).terminal_id() == Some(id))
                    .map(|(h, _)| h.entity_id());
                if let Some(hid) = target_host {
                    self.activate_view(hid, window, cx);
                    cx.notify();
                }
            }
            WorkspaceEvent::DetachRequested => self.detach_window(window, cx),
            WorkspaceEvent::ShutdownRequested => {
                self.allow_close = true;
                self.glass.stop();
                window.remove_window();
            }
            _ => {}
        }
    }

    fn handle_window_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.allow_close {
            return true;
        }
        if !self.leave_preview(cx) {
            return false;
        }
        // Other windows open, or daemon disabled -> normal close
        if cx.windows().len() > 1 || self.daemon_session.is_none() {
            self.save_state(window, cx);
            self.glass.stop();
            return true;
        }
        let remote_count = self.live_terms().filter(|(_, t)| t.read(cx).is_remote()).count();
        let busy_count = self.live_terms().filter(|(_, t)| {
            let tr = t.read(cx);
            tr.is_remote() && tr.is_busy()
        }).count();

        if remote_count == 0 {
            self.save_state(window, cx);
            self.glass.stop();
            return true;
        }
        // Golden UX rule: if all shells are idle, close silently and shut down daemon (0 MB left behind)
        if busy_count == 0 {
            self.save_state(window, cx);
            if let Some(session) = &self.daemon_session {
                daemon::shutdown_daemon(session);
            }
            self.glass.stop();
            return true;
        }

        match Settings::get(cx).on_close.as_str() {
            "detach" => {
                self.save_daemon_layout(cx);
                self.save_state(window, cx);
                self.glass.stop();
                true
            }
            "quit" => {
                self.save_state(window, cx);
                if let Some(session) = &self.daemon_session {
                    daemon::shutdown_daemon(session);
                }
                self.glass.stop();
                true
            }
            _ => {
                self.close_modal = Some(CloseModal { remember: false, busy_count, total_count: remote_count });
                cx.notify();
                false
            }
        }
    }

    fn detach_window(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.leave_preview(cx) {
            return;
        }
        self.save_daemon_layout(cx);
        self.save_state(window, cx);
        self.close_modal = None;
        self.allow_close = true;
        self.glass.stop();
        window.remove_window();
    }

    fn quit_session(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.leave_preview(cx) {
            return;
        }
        self.save_state(window, cx);
        if let Some(session) = &self.daemon_session {
            daemon::shutdown_daemon(session);
        }
        self.close_modal = None;
        self.allow_close = true;
        self.glass.stop();
        window.remove_window();
    }

    fn open_rename_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(term) = self.active_terminal(cx) else { return };
        let current = term.read(cx).custom_name().unwrap_or("").to_string();
        let tid = term.read(cx).terminal_id();
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("backend, reviewer, tests…"));
        input.update(cx, |i, cx| {
            i.set_value(current, window, cx);
            i.focus(window, cx);
        });
        let sub = cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
            InputEvent::PressEnter { .. } => this.submit_rename(window, cx),
            InputEvent::Change => {
                if let Some(m) = &mut this.rename_modal {
                    m.error = None;
                }
            }
            _ => {}
        });
        self.rename_modal = Some(RenameModal {
            target: term.downgrade(),
            terminal_id: tid,
            input,
            error: None,
            _sub: sub,
        });
        cx.notify();
    }

    fn submit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(modal) = &self.rename_modal else { return };
        let raw = modal.input.read(cx).value().trim().to_string();
        let new_name = if raw.is_empty() {
            None
        } else {
            match tyrus_proto::valid_name(&raw) {
                Ok(valid) => Some(valid),
                Err(msg) => {
                    if let Some(m) = &mut self.rename_modal {
                        m.error = Some(msg);
                    }
                    cx.notify();
                    return;
                }
            }
        };

        if let Some(tid) = modal.terminal_id
            && let Some(session) = &self.daemon_session
            && let Err(err) = daemon::rename_terminal(session, tid, new_name.clone())
        {
            if let Some(m) = &mut self.rename_modal {
                m.error = Some(err);
            }
            cx.notify();
            return;
        }
        if let Some(term) = modal.target.upgrade() {
            term.update(cx, |t, cx| t.set_custom_name(new_name, cx));
        }
        self.rename_modal = None;
        self.focus_terminal(window, cx);
        cx.notify();
    }

    fn render_close_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let modal = self.close_modal.as_ref()?;
        let p = *Theme::get(cx).palette();
        let remember = modal.remember;
        let summary = format!("{} / {} active", modal.busy_count, modal.total_count);
        let shadow = BoxShadow {
            color: Hsla { a: 0.4, ..gpui_kit::black() },
            offset: point(px(0.), px(16.)),
            blur_radius: px(40.),
            spread_radius: px(-8.),
            inset: false,
        };
        let card = div()
            .id("close-modal-card")
            .w(px(420.))
            .p(px(20.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .rounded(px(12.))
            .bg(p.card_bg)
            .border_1()
            .border_color(p.border)
            .shadow(vec![shadow])
            .text_color(p.text)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_base().font_weight(FontWeight::SEMIBOLD).child(t!("Terminals are still running")))
                    .child(
                        div()
                            .px(px(8.))
                            .py(px(2.))
                            .rounded_full()
                            .bg(Hsla { a: 0.16, ..p.accent })
                            .text_xs()
                            .text_color(p.accent)
                            .child(summary),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(p.text_secondary)
                    .child(t!("Keep them running in the background so you can reattach next time, or close everything now?")),
            )
            .child(
                div()
                    .id("close-remember")
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .cursor_pointer()
                    .text_xs()
                    .text_color(p.text_secondary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(m) = &mut this.close_modal {
                            m.remember = !m.remember;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .size(px(15.))
                            .rounded(px(4.))
                            .border_1()
                            .border_color(if remember { p.accent } else { p.border })
                            .when(remember, |d| d.bg(p.accent))
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(remember, |d| d.child(icon(IconName::Check, px(11.), p.window_bg))),
                    )
                    .child(t!("Remember my choice (change anytime in Settings › Terminal)")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .pt(px(4.))
                    .child(
                        div()
                            .id("close-cancel")
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(7.))
                            .cursor_pointer()
                            .text_xs()
                            .text_color(p.text_secondary)
                            .hover(|s| s.bg(p.hover).text_color(p.text))
                            .child(t!("Cancel"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_modal = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("close-quit")
                            .px(px(12.))
                            .py(px(7.))
                            .rounded(px(7.))
                            .border_1()
                            .border_color(p.border)
                            .cursor_pointer()
                            .text_xs()
                            .text_color(p.danger)
                            .hover(|s| s.bg(Hsla { a: 0.14, ..p.danger }))
                            .child(t!("Close all"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if remember {
                                    Settings::update(cx, |s| s.on_close = "quit".into());
                                }
                                this.quit_session(window, cx);
                            })),
                    )
                    .child(
                        div()
                            .id("close-detach")
                            .px(px(14.))
                            .py(px(7.))
                            .rounded(px(7.))
                            .bg(p.accent)
                            .cursor_pointer()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(p.window_bg)
                            .hover(|s| s.opacity(0.9))
                            .child(t!("Keep running"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                if remember {
                                    Settings::update(cx, |s| s.on_close = "detach".into());
                                }
                                this.detach_window(window, cx);
                            })),
                    ),
            );
        Some(
            div()
                .id("close-modal-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .bg(Hsla { a: 0.45, ..gpui_kit::black() })
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.close_modal = None;
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }

    fn render_rename_modal(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let modal = self.rename_modal.as_ref()?;
        let p = *Theme::get(cx).palette();
        let shadow = BoxShadow {
            color: Hsla { a: 0.4, ..gpui_kit::black() },
            offset: point(px(0.), px(16.)),
            blur_radius: px(40.),
            spread_radius: px(-8.),
            inset: false,
        };
        let badge = modal.terminal_id.map(|id| format!("#{id}"));
        let err = modal.error.clone();
        let card = div()
            .id("rename-modal-card")
            .w(px(380.))
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(12.))
            .bg(p.card_bg)
            .border_1()
            .border_color(p.border)
            .shadow(vec![shadow])
            .text_color(p.text)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if e.keystroke.key == "escape" {
                    this.rename_modal = None;
                    this.focus_terminal(window, cx);
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(t!("Rename terminal")))
                    .when_some(badge, |d, b| {
                        d.child(
                            div()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded(px(5.))
                                .bg(Hsla { a: 0.16, ..p.accent })
                                .text_xs()
                                .text_color(p.accent)
                                .child(b),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(p.text_secondary)
                    .child(t!("Name this terminal (e.g. backend, reviewer, tests)")),
            )
            .child(Input::new(&modal.input))
            .when_some(err, |d, msg| d.child(div().text_xs().text_color(p.danger).child(msg)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt(px(2.))
                    .child(div().text_xs().text_color(p.text_tertiary).child(t!("Leave empty to show its number")))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                div()
                                    .id("rename-cancel")
                                    .px(px(10.))
                                    .py(px(5.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .text_xs()
                                    .text_color(p.text_secondary)
                                    .hover(|s| s.bg(p.hover).text_color(p.text))
                                    .child(t!("Cancel"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.rename_modal = None;
                                        this.focus_terminal(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .id("rename-save")
                                    .px(px(12.))
                                    .py(px(5.))
                                    .rounded(px(6.))
                                    .bg(p.accent)
                                    .cursor_pointer()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(p.window_bg)
                                    .hover(|s| s.opacity(0.9))
                                    .child(t!("Save"))
                                    .on_click(cx.listener(|this, _, window, cx| this.submit_rename(window, cx))),
                            ),
                    ),
            );
        Some(
            div()
                .id("rename-modal-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .bg(Hsla { a: 0.4, ..gpui_kit::black() })
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        this.rename_modal = None;
                        this.focus_terminal(window, cx);
                        cx.notify();
                    }),
                )
                .child(card)
                .into_any_element(),
        )
    }

    fn save_state(&mut self, window: &Window, cx: &App) {
        let (rect, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
        };
        self.state.window = Some(state::SavedWindow {
            rect: state::Rect {
                x: f32::from(rect.origin.x),
                y: f32::from(rect.origin.y),
                w: f32::from(rect.size.width),
                h: f32::from(rect.size.height),
            },
            maximized,
        });
        let layout = self.panes.read(cx).serialize(cx);
        self.state.layout = Some(layout);
        self.save_task = None;
        self.state.save();
    }

    // ---- palette and menu ------------------------------------------------------------------------------------------

    fn toggle_palette(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = self.palette.clone() {
            let same = p.read(cx).mode() == mode;
            p.update(cx, |p, cx| p.close(cx));
            if same {
                return;
            }
        }
        self.close_menu(cx);
        let returning = window.focused(cx).filter(|f| !self.palette.as_ref().is_some_and(|p| p.read(cx).owns(f, cx)));
        if returning.is_some() {
            self.palette_return = returning;
        }
        let source: crate::palette::Source = Box::new(palette_rows);
        let palette = cx.new(|cx| Palette::new(mode, source, window, cx));
        cx.subscribe_in(&palette, window, |this, palette, e: &PaletteEvent, window, cx| match e {
            PaletteEvent::Run(cmd) => {
                this.return_focus(window, cx);
                this.run(cmd.clone(), window, cx);
            }
            PaletteEvent::Closing => this.return_focus(window, cx),
            PaletteEvent::Gone => {
                if this.palette.as_ref() == Some(palette) {
                    this.palette = None;
                    cx.notify();
                }
            }
        })
        .detach();
        self.palette = Some(palette);
        cx.notify();
    }

    fn return_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.palette_return.clone() {
            Some(f) => f.focus(window, cx),
            None => self.focus_terminal(window, cx),
        }
    }

    fn run(&mut self, cmd: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        match cmd {
            Cmd::Action(a) => window.dispatch_action(a, cx),
            Cmd::Shell(id) => self.open_shell(&id, window, cx),
            Cmd::Theme(name) => tyrus_zed::apply_theme(&name, cx),
            Cmd::IconTheme(name) => tyrus_zed::apply_icon_theme(&name, cx),
            Cmd::Open(mode) => self.toggle_palette(mode, window, cx),
        }
    }

}

fn palette_rows(mode: Mode, cx: &App) -> Vec<Row> {
        match mode {
            Mode::Commands => command_rows(cx),
            Mode::Shells => shell_rows(cx),
            Mode::Themes => {
                let applied = tyrus_zed::applied_theme(cx);
                let mut rows = vec![{
                    let mut r = Row::new(t!("Default look"), IconName::SunMoon, Cmd::Theme(String::new())).keywords("default none");
                    r.preview = Some(String::new());
                    r.note = applied.is_empty().then(|| t!("current").into());
                    r
                }];
                for e in tyrus_zed::installed_themes(cx) {
                    let mut r = Row::new(e.name.clone(), IconName::Palette, Cmd::Theme(e.name.to_string()))
                        .keywords(&format!("{} {}", e.family, if e.dark { "dark" } else { "light" }));
                    r.swatch = Some((e.swatch.background, e.swatch.accent));
                    r.preview = Some(e.name.to_string());
                    r.note = e.applied.then(|| t!("current").into());
                    rows.push(r);
                }
                rows.push(Row::new(t!("Browse more themes…"), IconName::Puzzle, Cmd::Action(Box::new(keys::OpenExtensions))).keywords("extensions install"));
                rows
            }
            Mode::IconThemes => {
                let current = Settings::get(cx).zed_icon_theme.clone();
                let mut rows = vec![{
                    let mut r = Row::new(t!("Built-in icons"), IconName::FolderTree, Cmd::IconTheme(String::new()));
                    r.note = current.is_empty().then(|| t!("current").into());
                    r
                }];
                for e in tyrus_zed::installed_icon_themes(cx) {
                    let mut r = Row::new(e.name.clone(), IconName::FolderTree, Cmd::IconTheme(e.name.to_string())).keywords(&e.family);
                    r.note = e.applied.then(|| t!("current").into());
                    rows.push(r);
                }
                rows.push(Row::new(t!("Browse more icon themes…"), IconName::Puzzle, Cmd::Action(Box::new(keys::OpenExtensions))).keywords("extensions install"));
                rows
            }
        }
    }

impl Workspace {
    fn open_menu(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        if self.menu.as_ref().is_some_and(|m| !m.closing) {
            self.close_menu(cx);
            return;
        }
        self.clock.tick(Instant::now());
        let now = self.clock.now();
        let mut appear = Motion::at(MENU_OPEN, 0.);
        appear.set_target(1., now, Theme::get(cx).animate());
        self.menu = Some(ShellMenu { at, opened: now, appear, closing: false });
        cx.notify();
    }

    fn close_menu(&mut self, cx: &mut Context<Self>) {
        let animate = Theme::get(cx).animate();
        let now = self.clock.now();
        if let Some(m) = &mut self.menu
            && !m.closing
        {
            m.closing = true;
            let v = m.appear.value(now).clamp(0., 1.);
            m.appear = Motion::at(springs::SNAPPY, v);
            m.appear.set_target(0., now, animate);
            cx.notify();
        }
    }

    fn pick_from_menu(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.close_menu(cx);
        self.open_shell(&id, window, cx);
    }

    // ---- backdrop --------------------------------------------------------------------------------------------------

    /// Puts the theme's backdrop on the window: HyperGlass (Mica until it runs, and for good if it fails), a system
    /// material or opaque.
    fn sync_backdrop(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let theme = Theme::get(cx);
        let (look, dark) = (theme.look, theme.look.palette.dark);
        let want_glass = look.glass && Glass::AVAILABLE;
        let (hg, freeze) = (theme.sources.rf.hg, theme.sources.rf.hg_freeze_behind);
        if want_glass && self.glass_look != Some((hg, freeze)) {
            // keep HyperGlass look parameters up to date
            self.glass_look = Some((hg, freeze));
            Glass::set_look(hg, freeze);
        }
        let key = (want_glass, look.material);
        if self.applied != Some(key) {
            if self.applied.is_some_and(|(g, _)| g != want_glass) {
                // the user chose again: an earlier failure is old news
                self.glass.clear_failure();
            }
            self.applied = Some(key);
            if self.glass.is_on() {
                self.glass.stop();
                Theme::set_glass_shown(false, cx);
                // "Transparent" turns on an accent policy the Mica calls don't turn off: clear it first
                window.set_background_appearance(WindowBackgroundAppearance::Opaque);
            }
            window.set_background_appearance(look.material);
            if want_glass && self.glass.failure().is_none() {
                self.start_glass(dark, window, cx);
            }
        }
        self.glass.set_dark(dark);
    }

    fn start_glass(&mut self, dark: bool, window: &mut Window, cx: &mut Context<Self>) {
        let hwnd = hwnd_of(window);
        if !self.glass.start(hwnd, dark) {
            log::warn!("HyperGlass did not start: {}", self.glass.failure().unwrap_or_default());
            return;
        }
        // The engine reports from its own thread: ask every 50 ms until it has drawn, then every 500 ms so a glass
        // lost later (a removed graphics device) is noticed quickly.
        let generation = self.glass.generation();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(shown) = this.update(cx, |ws, _| ws.glass.shown()) else { break };
                let ms = if shown { 500 } else { 50 };
                cx.background_executor().timer(Duration::from_millis(ms)).await;
                let Ok(go_on) = this.update_in(cx, |ws, window, cx| match ws.glass.poll(generation) {
                    Poll::Stop => false,
                    Poll::Starting => true,
                    Poll::Running { first } => {
                        if first {
                            window.set_background_appearance(WindowBackgroundAppearance::Transparent);
                            Theme::set_glass_shown(true, cx);
                        }
                        true
                    }
                    Poll::Failed => {
                        Theme::set_glass_shown(false, cx);
                        window.set_background_appearance(WindowBackgroundAppearance::Opaque);
                        window.set_background_appearance(Theme::get(cx).look.material);
                        cx.notify();
                        false
                    }
                }) else {
                    break;
                };
                if !go_on {
                    break;
                }
            }
        })
        .detach();
    }

    // ---- drawing ---------------------------------------------------------------------------------------------------

    fn render_title_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let sidebar_open = self.state.sidebar_open;

        // gpui-kit's title bar never shrinks what it is given, so a narrow window would push the caption buttons out of
        // sight: the bar gets exactly the room left of them, and drops what matters least as the window narrows.
        let bar_w = (f32::from(window.viewport_size().width) - TITLE_LEFT_PAD - CAPTION_BUTTONS_W).max(0.);
        let room = title_room(bar_w);
        // the active pane's tabs sit next to the logo; what they leave free up to the buttons moves the window
        let new_tab_keys = keys::hint("new_tab", cx);
        let tabs = self.panes.update(cx, |panes, cx| panes.tab_strip(room.tabs, new_tab_keys, window, cx));
        let (zoomed, can_zoom) = {
            let panes = self.panes.read(cx);
            (panes.is_zoomed(), panes.can_zoom())
        };
        let middle = if SHOW_BREADCRUMB {
            let term = self.active_terminal(cx);
            let cwd = term.as_ref().and_then(|t| t.read(cx).cwd());
            let shell = term.as_ref().and_then(|t| t.read(cx).shell().cloned());
            self.breadcrumb(cwd.as_deref(), shell.as_ref(), cx)
        } else {
            div().flex_1().into_any_element()
        };

        TitleBar::new().pl(px(TITLE_LEFT_PAD)).bg(p.titlebar_bg).border_b_0().child(
            div()
                .flex()
                .flex_none()
                .w(px(bar_w))
                .min_w_0()
                .overflow_hidden()
                .h_full()
                .pt(px(1.))
                .items_center()
                .gap(px(TITLE_GAP))
                .pr(px(TITLE_RIGHT_PAD))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(3.))
                        .child(
                            // the logo's mark is the file tree's button; the wordmark stays part of the drag area
                            div()
                                .id("logo")
                                .occlude()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(TITLE_BTN))
                                .rounded(px(7.))
                                .cursor_pointer()
                                .when(sidebar_open, |d| d.bg(Hsla { a: 0.14, ..p.accent }))
                                .hover(move |s| s.bg(p.hover))
                                .active(move |s| s.bg(p.pressed))
                                .tooltip(|window, cx| {
                                    tyrus_ui::widgets::tooltip(
                                        t!("Show or hide the file tree").into(),
                                        keys::hint("file_tree", cx),
                                        window,
                                        cx,
                                    )
                                })
                                .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)))
                                .child(
                                    svg()
                                        .path(LOGO_ICON)
                                        .w(px(22.))
                                        .h(px(14.))
                                        .flex_none()
                                        .text_color(if sidebar_open { p.accent } else { p.text }),
                                ),
                        )
                        // the wordmark's viewBox is 2578 x 1200 font units, optically centred on lowercase x-height
                        .when(room.wordmark, |d| d.child(svg().path(LOGO_WORDMARK).w(px(WORDMARK_W)).h(px(WORDMARK_H)).flex_none().text_color(p.text))),
                )
                .child(tabs)
                .child(middle)
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(TITLE_BTN_GAP))
                        .when(room.splits, |d| d.child(
                            icon_button("split-right", names::SPLIT_RIGHT)
                                .tooltip(t!("Split right"))
                                .when_some(keys::hint("split_right", cx), |b, keys| b.keys(keys))
                                .on_click(cx.listener(|this, _, window, cx| this.split(SplitDirection::Right, window, cx))),
                        ))
                        .when(room.splits, |d| d.child(
                            icon_button("split-down", names::SPLIT_DOWN)
                                .tooltip(t!("Split down"))
                                .when_some(keys::hint("split_down", cx), |b, keys| b.keys(keys))
                                .on_click(cx.listener(|this, _, window, cx| this.split(SplitDirection::Down, window, cx))),
                        ))
                        .when(room.palette, |d| d.child(
                            icon_button("palette", names::PALETTE)
                                .tooltip(t!("Command palette"))
                                .when_some(keys::hint("command_palette", cx), |b, keys| b.keys(keys))
                                .on_click(cx.listener(|this, _, window, cx| this.toggle_palette(Mode::Commands, window, cx))),
                        ))
                        .child(
                            icon_button("settings", names::SETTINGS)
                                .tooltip(t!("Settings"))
                                .when_some(keys::hint("settings", cx), |b, keys| b.keys(keys))
                                .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
                        )
                        // always there, so the buttons stay put when a split comes or goes
                        .child(
                            icon_button("maximize-pane", if zoomed { IconName::Minimize2 } else { IconName::Maximize2 })
                                .active(zoomed)
                                .disabled(!can_zoom)
                                .tooltip(if zoomed { t!("Restore pane") } else { t!("Maximize pane") })
                                .when_some(keys::hint("maximize_pane", cx), |b, keys| b.keys(keys))
                                .on_click(cx.listener(|this, _, _, cx| this.panes.update(cx, |p, cx| p.toggle_zoom(cx)))),
                        ),
                ),
        )
        .into_any_element()
    }

    /// The active terminal's folder as clickable segments (the last ones, so it stays short); a click shows that folder
    /// in the file tree.
    fn breadcrumb(&self, cwd: Option<&Path>, shell: Option<&ShellProfile>, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let mut row = div().flex().flex_1().min_w_0().items_center().justify_center().gap(px(2.)).text_xs().overflow_hidden();
        let Some(cwd) = cwd else { return row.into_any_element() };
        if let Some(s) = shell {
            row = row.child(div().mr(px(4.)).child(icon(shells::icon_of(s), px(12.), p.accent)));
        }
        let mut parts: Vec<PathBuf> = cwd.ancestors().map(Path::to_path_buf).collect();
        parts.reverse();
        let total = parts.len();
        let shown = parts.iter().enumerate().skip(total.saturating_sub(4));
        if total > 4 {
            row = row.child(div().text_color(p.text_tertiary).child("…")).child(icon(IconName::ChevronRight, px(10.), p.text_tertiary));
        }
        for (i, part) in shown {
            let last = i + 1 == total;
            let name = part.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| part.display().to_string());
            let target = part.clone();
            row = row.child(
                div()
                    .id(("crumb", i))
                    // (a hitbox of its own: otherwise the title bar's drag area takes the click)
                    .occlude()
                    .px(px(5.))
                    .py(px(2.))
                    .rounded(px(5.))
                    .truncate()
                    .cursor_pointer()
                    .text_color(if last { p.text } else { p.text_secondary })
                    .when(last, |d| d.font_weight(FontWeight::MEDIUM))
                    .hover(|s| s.bg(p.hover).text_color(p.text))
                    .child(name)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let t = target.clone();
                        if !this.state.sidebar_open {
                            this.set_sidebar(true, cx);
                        }
                        this.tree.update(cx, |tree, cx| tree.set_root(t, cx));
                        cx.notify();
                    })),
            );
            if !last {
                row = row.child(icon(IconName::ChevronRight, px(10.), p.text_tertiary));
            }
        }
        row.into_any_element()
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        // the title bar has the active pane's tabs: the other panes say here how they are doing
        let chips = self.panes.update(cx, |panes, cx| panes.pane_chips(cx));
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let term = self.active_terminal(cx);
        let t = term.as_ref().map(|t| t.read(cx));
        let shell = t.and_then(|t| t.shell());
        let shell_icon = shell.map(shells::icon_of).unwrap_or(names::TERMINAL);
        let shell_name: SharedString = shell.map(|s| s.name.clone()).unwrap_or_else(|| t!("Terminal").to_string()).into();
        let cwd: SharedString = t
            .and_then(|t| t.cwd())
            // a folder inside WSL as Linux writes it
            .map(|p| tyrus_ui::wsl::split(&p).map(|(_, linux)| linux).unwrap_or_else(|| p.display().to_string()))
            .unwrap_or_default()
            .into();
        let grid: Option<SharedString> = t.and_then(|t| t.grid_size()).map(|(c, r)| format!("{c}×{r}").into());
        let exited = t.is_some_and(|t| t.exited().is_some());
        let theme_name: SharedString = {
            let n = tyrus_zed::applied_theme(cx);
            if n.is_empty() { t!("Default").into() } else { n }
        };
        let backdrop: SharedString = if self.glass.shown() {
            t!("HyperGlass").into()
        } else if let Some(why) = self.glass.failure() {
            format!("{} · {why}", t!("Mica")).into()
        } else {
            match theme.look.material {
                WindowBackgroundAppearance::MicaBackdrop | WindowBackgroundAppearance::MicaAltBackdrop => t!("Mica").into(),
                WindowBackgroundAppearance::Blurred => t!("Acrylic").into(),
                _ => t!("Solid").into(),
            }
        };
        let dot = || div().size(px(3.)).rounded_full().bg(p.text_tertiary).opacity(0.6);
        div()
            .flex()
            .flex_none()
            .items_center()
            .h(px(STATUS_HEIGHT))
            .px(px(12.))
            .gap(px(12.))
            .text_size(px(11.))
            .text_color(p.text_tertiary)
            .child(
                // in a narrow window the folder gives way before the chips
                div()
                    .flex()
                    .flex_auto()
                    .flex_shrink(4.)
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap(px(5.))
                            .text_color(p.text_secondary)
                            .child(icon(shell_icon, px(11.), if exited { p.danger } else { p.accent }))
                            .child(shell_name),
                    )
                    .child(dot())
                    .child(div().truncate().child(cwd)),
            )
            .when(!chips.is_empty(), |d| {
                d.child(div().flex().items_center().gap(px(4.)).min_w_0().overflow_hidden().children(chips))
                    .child(div().flex_none().w(px(1.)).h(px(12.)).bg(p.divider))
            })
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .when_some(grid, |d, g| d.child(g).child(dot()))
                    .child(div().flex().items_center().gap(px(4.)).child(icon(IconName::Palette, px(11.), p.text_tertiary)).child(theme_name))
                    .child(dot())
                    .child(backdrop)
                    .child(dot())
                    .child(concat!("v", env!("CARGO_PKG_VERSION"))),
            )
            .into_any_element()
    }

    fn render_menu(&mut self, now: f64, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let v = menu.appear.value(now);
        if menu.closing && (v <= 0.02 || !menu.appear.running(now)) {
            self.menu = None;
            return None;
        }
        if menu.appear.running(now) {
            window.request_animation_frame();
        }
        let (at, opened, closing) = (menu.at, menu.opened, menu.closing);
        let theme = Theme::get(cx);
        let (p, animate) = (*theme.palette(), theme.animate());
        let fade = v.clamp(0., 1.);
        let default_id = shells::default_id(cx);
        let list: Vec<ShellProfile> = shells::list(cx).to_vec();
        let ready = cx.try_global::<shells::Shells>().is_some_and(|s| s.ready);

        let mut items = div().flex().flex_col().p(px(5.));
        let mut settled = true;
        for (i, s) in list.iter().enumerate() {
            // rows follow the panel in, one after another
            let (r, vel) = if animate && !closing { MENU_OPEN.eval(0., 0., 1., (now - opened - i as f64 * 0.022).max(0.)) } else { (1., 0.) };
            if animate && !closing && ((1. - r).abs() > 0.002 || vel.abs() > 0.01) {
                settled = false;
            }
            let r = r as f32;
            let id = s.id.clone();
            items = items.child(
                div()
                    .id(("shell", i))
                    .relative()
                    .left(px((1. - r) * -8.))
                    .opacity(r.clamp(0., 1.))
                    .h(px(32.))
                    .px(px(9.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .rounded(px(7.))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .active(|s| s.bg(p.pressed))
                    .child(
                        div()
                            .size(px(22.))
                            .flex_none()
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(Hsla { a: 0.14, ..p.accent })
                            .child(icon(shells::icon_of(s), px(13.), p.accent)),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(s.name.clone()))
                    .when(s.id == default_id, |d| {
                        d.child(div().flex_none().text_xs().text_color(p.text_tertiary).child(t!("default")))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| this.pick_from_menu(id.clone(), window, cx))),
            );
        }
        if !ready {
            items = items.child(div().h(px(30.)).px(px(10.)).flex().items_center().text_xs().text_color(p.text_tertiary).child(t!("Looking for shells…")));
        }
        if !settled {
            window.request_animation_frame();
        }
        let footer = div()
            .id("menu-settings")
            .mx(px(5.))
            .mb(px(5.))
            .h(px(30.))
            .px(px(9.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(7.))
            .text_xs()
            .text_color(p.text_secondary)
            .cursor_pointer()
            .hover(|s| s.bg(p.hover).text_color(p.text))
            .child(icon(IconName::Settings, px(13.), p.text_tertiary))
            .child(t!("Default shell…"))
            .on_click(cx.listener(|this, _, window, cx| {
                this.close_menu(cx);
                this.open_settings(window, cx);
            }));

        let viewport = window.viewport_size();
        let x = f32::from(at.x).clamp(8., (f32::from(viewport.width) - MENU_W - 8.).max(8.));
        let y = f32::from(at.y) - (1. - v) * 8.;
        let shadow = BoxShadow { color: Hsla { a: 0.3 * fade, ..gpui_kit::black() }, offset: point(px(0.), px(12.)), blur_radius: px(32.), spread_radius: px(-6.), inset: false };
        let panel = div()
            .absolute()
            .left(px(x + (1. - v) * MENU_W * 0.03))
            .top(px(y))
            .w(px(MENU_W * (0.94 + 0.06 * v.min(1.05))))
            .opacity(fade)
            .flex()
            .flex_col()
            .rounded(px(11.))
            .bg(p.card_bg)
            .border_1()
            .border_color(p.border)
            .shadow(vec![shadow])
            .text_color(p.text)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(div().px(px(14.)).pt(px(9.)).pb(px(2.)).text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text_tertiary).child(t!("NEW TAB")))
            .child(items)
            .child(div().h(px(1.)).mx(px(10.)).bg(p.divider))
            .child(div().pt(px(5.)).child(footer));
        Some(
            div()
                .id("menu-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_menu(cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.close_menu(cx)))
                .child(panel)
                .into_any_element(),
        )
    }
}

/// An item made while the pane group was being built, for the workspace to subscribe to.
enum Made {
    Term(Entity<TermHost>, Entity<TerminalView>),
    Settings(Entity<SettingsPage>),
    Extensions(Entity<ExtensionsPage>),
}

/// `file`: what is being edited, when `opts` runs an editor.
fn make_terminal(opts: SpawnOptions, file: Option<PathBuf>, window: &mut Window, cx: &mut App) -> (Box<dyn PaneItem>, Made) {
    let term = cx.new(|cx| TerminalView::new(opts, window, cx));
    let host = cx.new(|_| TermHost { term: term.clone(), file });
    (Box::new(TerminalItem { host: host.clone() }), Made::Term(host, term))
}

fn make_settings(window: &mut Window, cx: &mut App) -> (Box<dyn PaneItem>, Made) {
    let view = cx.new(|cx| SettingsPage::new(window, cx));
    let item = PageItem { view: view.clone(), title: t!("Settings").into(), icon: names::SETTINGS.path(), key: "settings" };
    (Box::new(item), Made::Settings(view))
}

fn make_extensions(window: &mut Window, cx: &mut App) -> (Box<dyn PaneItem>, Made) {
    let view = cx.new(|cx| ExtensionsPage::new(window, cx));
    let item = PageItem { view: view.clone(), title: t!("Extensions").into(), icon: names::EXTENSIONS.path(), key: "extensions" };
    (Box::new(item), Made::Extensions(view))
}

/// An item from a saved layout. A terminal whose folder is gone starts in the home folder.
fn make_saved(
    key: &str,
    made: &Rc<std::cell::RefCell<Vec<Made>>>,
    daemon_session: Option<&str>,
    window: &mut Window,
    cx: &mut App,
) -> Option<Box<dyn PaneItem>> {
    let (item, m) = match parse_key(key)? {
        Saved::Terminal { shell, cwd } => {
            let shell = (!shell.is_empty()).then(|| tyrus_term::pick_shell(&shell)).flatten();
            // (the terminal checks the folder itself)
            make_terminal(
                SpawnOptions { shell, cwd, daemon_session: daemon_session.map(String::from), ..Default::default() },
                None,
                window,
                cx,
            )
        }
        Saved::DaemonTerminal { id } => make_terminal(
            SpawnOptions { daemon_session: daemon_session.map(String::from), attach_id: Some(id), ..Default::default() },
            None,
            window,
            cx,
        ),
        Saved::Settings => make_settings(window, cx),
        Saved::Extensions => make_extensions(window, cx),
    };
    made.borrow_mut().push(m);
    Some(item)
}

fn home() -> PathBuf {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn command_rows(cx: &App) -> Vec<Row> {
    use tyrus_term::actions as term;
    let a = |a: Box<dyn Action>| Cmd::Action(a);
    let key = |id: &str| keys::hint(id, cx);
    let mut rows = vec![
        Row::new(t!("New tab"), names::NEW_TERMINAL, a(Box::new(keys::NewTab))).keys(key("new_tab")).keywords("new terminal tab"),
        Row::new(t!("New tab with…"), IconName::SquareTerminal, Cmd::Open(Mode::Shells)).keywords("shell profile powershell cmd bash wsl"),
    ];
    for s in shells::list(cx) {
        rows.push(
            Row::new(tyrus_ui::i18n::fill(t!("New tab: {shell}"), &[("shell", &s.name)]), shells::icon_of(s), Cmd::Shell(s.id.clone()))
                .keywords(&format!("new tab shell {} {}", s.name, s.id)),
        );
    }
    rows.extend([
        Row::new(t!("New window"), IconName::AppWindow, a(Box::new(keys::NewWindow))).keys(key("new_window")),
        Row::new(t!("Split right"), names::SPLIT_RIGHT, a(Box::new(keys::SplitRight))).keys(key("split_right")).keywords("split pane vertical"),
        Row::new(t!("Split down"), names::SPLIT_DOWN, a(Box::new(keys::SplitDown))).keys(key("split_down")).keywords("split pane horizontal"),
        Row::new(t!("Split left"), names::SPLIT_RIGHT, a(Box::new(keys::SplitLeft))).keys(key("split_left")).keywords("split pane"),
        Row::new(t!("Split up"), names::SPLIT_DOWN, a(Box::new(keys::SplitUp))).keys(key("split_up")).keywords("split pane"),
        Row::new(t!("Close tab"), names::CLOSE, a(Box::new(keys::ClosePane))).keys(key("close_tab")).keywords("close tab"),
        Row::new(t!("Close pane"), names::CLOSE, a(Box::new(keys::CloseSplit))).keys(key("close_pane")).keywords("close pane split"),
        Row::new(t!("Focus pane on the left"), IconName::ArrowLeft, a(Box::new(keys::FocusLeft))).keys(key("focus_left")),
        Row::new(t!("Focus pane on the right"), IconName::ArrowRight, a(Box::new(keys::FocusRight))).keys(key("focus_right")),
        Row::new(t!("Focus pane above"), IconName::ArrowUp, a(Box::new(keys::FocusUp))).keys(key("focus_up")),
        Row::new(t!("Focus pane below"), IconName::ArrowDown, a(Box::new(keys::FocusDown))).keys(key("focus_down")),
        Row::new(t!("Next tab"), IconName::ChevronRight, a(Box::new(keys::NextTab))).keys(key("next_tab")),
        Row::new(t!("Previous tab"), IconName::ChevronLeft, a(Box::new(keys::PrevTab))).keys(key("previous_tab")),
        Row::new(t!("Move tab left"), IconName::ChevronsLeft, a(Box::new(keys::MoveTabLeft))).keys(key("move_tab_left")),
        Row::new(t!("Move tab right"), IconName::ChevronsRight, a(Box::new(keys::MoveTabRight))).keys(key("move_tab_right")),
        Row::new(t!("Maximize pane"), IconName::Maximize2, a(Box::new(keys::ToggleZoom))).keys(key("maximize_pane")).keywords("zoom maximize restore"),
        Row::new(t!("Even out panes"), IconName::Columns2, a(Box::new(keys::Equalize))).keys(key("even_out_panes")).keywords("equalize balance sizes"),
        Row::new(t!("Toggle file tree"), names::SIDEBAR, a(Box::new(keys::ToggleSidebar))).keys(key("file_tree")).keywords("sidebar explorer"),
        Row::new(t!("Focus file tree"), IconName::FolderTree, a(Box::new(keys::FocusFileTree))).keys(key("focus_file_tree")).keywords("explorer sidebar"),
        Row::new(t!("Select theme…"), names::THEME, Cmd::Open(Mode::Themes)).keywords("color theme colour scheme zed"),
        Row::new(t!("Select icon theme…"), IconName::FolderTree, Cmd::Open(Mode::IconThemes)).keywords("file icons zed"),
        Row::new(t!("Extensions"), names::EXTENSIONS, a(Box::new(keys::OpenExtensions))).keys(key("extensions")).keywords("zed themes install"),
        Row::new(t!("Settings"), names::SETTINGS, a(Box::new(keys::OpenSettings))).keys(key("settings")).keywords("preferences options"),
        Row::new(t!("Bigger font"), IconName::Plus, a(Box::new(keys::ZoomIn))).keys(key("font_bigger")).keywords("font size zoom in increase"),
        Row::new(t!("Smaller font"), IconName::Minus, a(Box::new(keys::ZoomOut))).keys(key("font_smaller")).keywords("font size zoom out decrease"),
        Row::new(t!("Reset font size"), IconName::RotateCcw, a(Box::new(keys::ZoomReset))).keys(key("font_reset")).keywords("font size zoom"),
        Row::new(t!("Find in terminal"), names::SEARCH, a(Box::new(term::Find))).keys(key("find")).keywords("search"),
        Row::new(t!("Copy"), names::COPY, a(Box::new(term::Copy))).keys(key("copy")),
        Row::new(t!("Paste"), names::PASTE, a(Box::new(term::Paste))).keys(key("paste")),
        Row::new(t!("Select all"), IconName::TextCursorInput, a(Box::new(term::SelectAll))),
        Row::new(t!("Clear terminal"), IconName::Eraser, a(Box::new(term::Clear))).keys(key("clear")).keywords("cls clear scrollback"),
        Row::new(t!("Scroll to top"), IconName::ArrowUpToLine, a(Box::new(term::ScrollToTop))),
        Row::new(t!("Scroll to bottom"), IconName::ArrowDownToLine, a(Box::new(term::ScrollToBottom))),
        Row::new(t!("Restart shell"), IconName::RotateCcw, a(Box::new(term::Restart))).keywords("restart respawn"),
        Row::new(t!("Rename terminal"), IconName::SquarePen, a(Box::new(keys::RenameTerminal))).keys(key("rename_terminal")).keywords("rename name agent label"),
        Row::new(t!("Detach window (keep running)"), IconName::AppWindow, a(Box::new(keys::DetachWindow))).keys(key("detach_window")).keywords("detach background daemon persist"),
        Row::new(t!("Quit session (close all)"), IconName::Power, a(Box::new(keys::QuitSession))).keys(key("quit_session")).keywords("quit shutdown kill daemon session"),
        Row::new(t!("Quit"), IconName::Power, a(Box::new(keys::Quit))).keywords("exit close app"),
    ]);
    rows
}

fn shell_rows(cx: &App) -> Vec<Row> {
    let default_id = shells::default_id(cx);
    shells::list(cx)
        .iter()
        .map(|s| {
            let mut r = Row::new(s.name.clone(), shells::icon_of(s), Cmd::Shell(s.id.clone())).keywords(&s.id);
            r.note = (s.id == default_id).then(|| t!("default").into());
            r
        })
        .collect()
}

/// gpui-kit's title bar: our left padding on Windows, and the minimize, maximize and close buttons (34 px each).
const TITLE_LEFT_PAD: f32 = 6.;
const CAPTION_BUTTONS_W: f32 = 3. * 34.;
const TITLE_RIGHT_PAD: f32 = 8.;
const TITLE_GAP: f32 = 6.;
/// The title bar's icon buttons (and the logo's), and the gap between those on the right.
const TITLE_BTN: f32 = 28.;
const TITLE_BTN_GAP: f32 = 2.;
const WORDMARK_W: f32 = 43.0;
const WORDMARK_H: f32 = 20.;
/// Left free of tabs at least, to take hold of the window by.
const TITLE_GRAB: f32 = 48.;

/// What the title bar shows at a width, and how wide the tab strip may get.
struct TitleRoom {
    wordmark: bool,
    splits: bool,
    palette: bool,
    tabs: f32,
}

/// The title bar's parts in `bar_w` pixels (without the caption buttons): what matters least goes first.
fn title_room(bar_w: f32) -> TitleRoom {
    let (wordmark, splits, palette) = (bar_w >= 720., bar_w >= 440., bar_w >= 360.);
    let left = TITLE_BTN + if wordmark { TITLE_GAP + WORDMARK_W } else { 0. };
    // settings and maximize always stay
    let buttons = 2. + if splits { 2. } else { 0. } + if palette { 1. } else { 0. };
    let right = buttons * TITLE_BTN + (buttons - 1.) * TITLE_BTN_GAP + TITLE_RIGHT_PAD;
    // logo, tabs, free part and buttons: three gaps between them
    let tabs = (bar_w - left - right - 3. * TITLE_GAP - TITLE_GRAB).max(0.);
    TitleRoom { wordmark, splits, palette, tabs }
}

impl Focusable for Workspace {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.clock.tick(Instant::now());
        let now = self.clock.now();
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let animate = theme.animate();
        let ui_font = theme.fonts.ui_family.clone();
        // (over HyperGlass the palette's washes are already the thin veil: tyrus_ui::theme::glass_washes)
        let window_bg = p.window_bg;

        // the sidebar opens and closes on a spring; frames are asked for only while it moves
        let target = if self.state.sidebar_open { self.state.sidebar_width } else { 0. };
        self.sidebar.set_target(target, now, animate && self.resizing != Some(Edge::Sidebar));
        let sidebar_w = self.sidebar.value(now).max(0.);
        if self.sidebar.running(now) {
            window.request_animation_frame();
        }
        // the preview does the same on the right; a narrow window takes from it before it takes from the panes
        let room = (f32::from(window.viewport_size().width) - sidebar_w - PANES_MIN).max(PREVIEW_MIN);
        let is_board = self.preview.read(cx).is_board(cx);
        let preview_full = if is_board { self.state.board_width } else { self.state.preview_width }.clamp(PREVIEW_MIN, room);
        // a board can lie over the panes, which keep their size: the terminals notice nothing
        let expanded = is_board && self.preview_open && self.state.board_expanded;
        self.preview.update(cx, |p, cx| p.set_expanded(expanded, cx));
        let target = if self.preview_open { preview_full } else { 0. };
        self.preview_w.set_target(target, now, animate && self.resizing != Some(Edge::Preview));
        let preview_w = self.preview_w.value(now).max(0.);
        if self.preview_w.running(now) {
            window.request_animation_frame();
        } else if !self.preview_open && self.preview.read(cx).path().is_some() {
            self.preview.update(cx, |p, cx| p.clear(cx));
        }
        let sidebar_fade = (sidebar_w / self.state.sidebar_width.max(1.)).clamp(0., 1.);

        let title_bar = self.render_title_bar(window, cx);
        let status_bar = self.render_status_bar(cx);
        let menu = self.render_menu(now, window, cx);
        div()
            .id("workspace")
            .key_context(keys::CONTEXT)
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(window_bg)
            .font_family(ui_font)
            .text_color(p.text)
            .on_action(cx.listener(|this, _: &crate::keys::Quit, _, cx| {
                if this.leave_preview(cx) {
                    cx.quit();
                }
            }))
            .on_action(cx.listener(|this, _: &keys::RenameTerminal, window, cx| this.open_rename_modal(window, cx)))
            .on_action(cx.listener(|this, _: &keys::DetachWindow, window, cx| this.detach_window(window, cx)))
            .on_action(cx.listener(|this, _: &keys::QuitSession, window, cx| this.quit_session(window, cx)))
            .on_action(cx.listener(|this, _: &keys::NewTab, window, cx| this.open_terminal(None, None, window, cx)))
            .on_action(cx.listener(|this, _: &keys::ClosePane, window, cx| this.close_active_tab(window, cx)))
            .on_action(cx.listener(|this, _: &keys::CloseSplit, window, cx| this.close_active_split(window, cx)))
            .on_action(cx.listener(|this, _: &keys::SplitRight, window, cx| this.split(SplitDirection::Right, window, cx)))
            .on_action(cx.listener(|this, _: &keys::SplitDown, window, cx| this.split(SplitDirection::Down, window, cx)))
            .on_action(cx.listener(|this, _: &keys::SplitLeft, window, cx| this.split(SplitDirection::Left, window, cx)))
            .on_action(cx.listener(|this, _: &keys::SplitUp, window, cx| this.split(SplitDirection::Up, window, cx)))
            .on_action(cx.listener(|this, _: &keys::FocusLeft, window, cx| this.panes.update(cx, |p, cx| p.focus_direction(SplitDirection::Left, window, cx))))
            .on_action(cx.listener(|this, _: &keys::FocusRight, window, cx| this.panes.update(cx, |p, cx| p.focus_direction(SplitDirection::Right, window, cx))))
            .on_action(cx.listener(|this, _: &keys::FocusUp, window, cx| this.panes.update(cx, |p, cx| p.focus_direction(SplitDirection::Up, window, cx))))
            .on_action(cx.listener(|this, _: &keys::FocusDown, window, cx| this.panes.update(cx, |p, cx| p.focus_direction(SplitDirection::Down, window, cx))))
            .on_action(cx.listener(|this, _: &keys::NextTab, window, cx| this.panes.update(cx, |p, cx| p.activate_next_tab(window, cx))))
            .on_action(cx.listener(|this, _: &keys::PrevTab, window, cx| this.panes.update(cx, |p, cx| p.activate_prev_tab(window, cx))))
            .on_action(cx.listener(|this, _: &keys::MoveTabLeft, _, cx| this.panes.update(cx, |p, cx| p.move_active_tab(-1, cx))))
            .on_action(cx.listener(|this, _: &keys::MoveTabRight, _, cx| this.panes.update(cx, |p, cx| p.move_active_tab(1, cx))))
            .on_action(cx.listener(|this, _: &keys::ToggleZoom, _, cx| this.panes.update(cx, |p, cx| p.toggle_zoom(cx))))
            .on_action(cx.listener(|this, _: &keys::Equalize, _, cx| this.panes.update(cx, |p, cx| p.equalize(cx))))
            .on_action(cx.listener(|this, _: &keys::ToggleSidebar, window, cx| this.toggle_sidebar(window, cx)))
            .on_action(cx.listener(|this, _: &keys::FocusFileTree, window, cx| this.focus_tree(window, cx)))
            .on_action(cx.listener(|this, _: &keys::OpenSettings, window, cx| this.open_settings(window, cx)))
            .on_action(cx.listener(|this, _: &keys::OpenExtensions, window, cx| this.open_extensions(window, cx)))
            .on_action(cx.listener(|this, _: &keys::CommandPalette, window, cx| this.toggle_palette(Mode::Commands, window, cx)))
            .on_action(cx.listener(|this, _: &keys::SelectTheme, window, cx| this.toggle_palette(Mode::Themes, window, cx)))
            .on_action(cx.listener(|this, _: &keys::ZoomIn, _, cx| this.zoom(Some(1.), cx)))
            .on_action(cx.listener(|this, _: &keys::ZoomOut, _, cx| this.zoom(Some(-1.), cx)))
            .on_action(cx.listener(|this, _: &keys::ZoomReset, _, cx| this.zoom(None, cx)))
            .on_action(cx.listener(|this, _: &keys::NewWindow, _, cx| {
                let has_default_dir = !Settings::get(cx).default_dir.trim().is_empty();
                let cwd = (!has_default_dir).then(|| this.active_terminal(cx).and_then(|t| t.read(cx).cwd())).flatten();
                crate::open_main_window(Start::Folder(cwd), cx);
            }))
            // terminal actions from the palette while a page has the keyboard: the active terminal does them
            .on_action(cx.listener(|this, _: &tyrus_term::actions::Find, window, cx| this.with_terminal(window, cx, |t, cx| t.toggle_find(cx))))
            .on_action(cx.listener(|this, _: &tyrus_term::actions::Clear, window, cx| this.with_terminal(window, cx, |t, cx| t.clear(cx))))
            .on_action(cx.listener(|this, _: &tyrus_term::actions::Restart, window, cx| this.with_terminal(window, cx, |t, cx| t.restart(cx))))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                let Some(edge) = this.resizing else { return };
                if e.pressed_button != Some(MouseButton::Left) {
                    this.resizing = None;
                    this.state.save();
                } else if edge == Edge::Sidebar {
                    this.state.sidebar_width = f32::from(e.position.x).clamp(SIDEBAR_MIN, SIDEBAR_MAX);
                } else {
                    let w = f32::from(window.viewport_size().width);
                    let width = (w - f32::from(e.position.x)).clamp(PREVIEW_MIN, (w - PANES_MIN).max(PREVIEW_MIN));
                    *this.preview_width(cx) = width;
                }
                cx.notify();
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resizing.take().is_some() {
                        this.state.save();
                        cx.notify();
                    }
                }),
            )
            .child(title_bar)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .when(sidebar_w > 0.5, |d| {
                        d.child(
                            div()
                                .w(px(sidebar_w))
                                .h_full()
                                .flex_none()
                                .overflow_hidden()
                                .bg(p.sidebar_bg)
                                .child(
                                    // the tree keeps its width and slides in from the left as the sidebar opens
                                    div()
                                        .relative()
                                        .left(px(sidebar_w - self.state.sidebar_width))
                                        .w(px(self.state.sidebar_width))
                                        .h_full()
                                        .opacity(sidebar_fade)
                                        .child(self.tree.clone()),
                                ),
                        )
                        .child(
                            div()
                                .id("sidebar-resize")
                                .w(px(5.))
                                .h_full()
                                .flex_none()
                                .flex()
                                .justify_center()
                                .cursor_col_resize()
                                .group("sidebar-resize")
                                .child(divider_v(cx).group_hover("sidebar-resize", |s| s.bg(p.accent)))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.resizing = Some(Edge::Sidebar);
                                        cx.notify();
                                    }),
                                )
                                .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                                    // a double-click puts the width back
                                    if e.click_count() == 2 {
                                        this.state.sidebar_width = state::DEFAULT_SIDEBAR;
                                        this.state.save();
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(div().flex_1().min_w_0().h_full().when(expanded, |d| d.invisible()).child(self.panes.clone()))
                    .when(preview_w > 0.5, |d| {
                        d.child(
                            div()
                                .id("preview-resize")
                                .w(px(5.))
                                .h_full()
                                .flex_none()
                                .flex()
                                .justify_center()
                                .cursor_col_resize()
                                .group("preview-resize")
                                .when(!expanded, |d| d.child(divider_v(cx).group_hover("preview-resize", |s| s.bg(p.accent))))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| {
                                        this.resizing = Some(Edge::Preview);
                                        cx.notify();
                                    }),
                                )
                                .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                                    if e.click_count() == 2 {
                                        let usual = if this.preview.read(cx).is_board(cx) { state::DEFAULT_BOARD } else { state::DEFAULT_PREVIEW };
                                        *this.preview_width(cx) = usual;
                                        this.state.save();
                                        cx.notify();
                                    }
                                })),
                        )
                        .child({
                            // it keeps its width and slides in from the right
                            let width = if expanded { f32::from(window.viewport_size().width) - sidebar_w } else { preview_full };
                            let shown = (preview_w / preview_full).clamp(0., 1.);
                            div().w(px(preview_w)).h_full().flex_none().relative().when(!expanded, |d| d.overflow_hidden()).child(
                                div()
                                    .absolute()
                                    .top_0()
                                    .h_full()
                                    .w(px(width))
                                    .map(|d| if expanded { d.right_0().occlude() } else { d.left_0() })
                                    .bg(p.sidebar_bg)
                                    .opacity(shown)
                                    .child(self.preview.clone()),
                            )
                        })
                    }),
            )
            .child(status_bar)
            .when_some(menu, |d, m| d.child(m))
            .when_some(self.palette.clone(), |d, palette| d.child(palette))
            .when_some(self.render_rename_modal(cx), |d, m| d.child(m))
            .when_some(self.render_close_modal(cx), |d, m| d.child(m))
    }
}

impl Workspace {
    /// Does a terminal action on the active terminal (the keyboard was on a page) and gives it the keyboard.
    fn with_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>, f: impl FnOnce(&mut TerminalView, &mut Context<TerminalView>)) {
        let Some(t) = self.active_terminal(cx) else { return };
        let handle = t.read(cx).focus_handle(cx);
        handle.focus(window, cx);
        t.update(cx, f);
    }
}

impl Workspace {
    /// Flashes the taskbar button until the window comes to the front (rate-limited: a chatty program does not keep
    /// it blinking anew).
    fn flash(&mut self, window: &Window) {
        if self.last_flash.is_some_and(|t| t.elapsed() < Duration::from_secs(3)) {
            return;
        }
        self.last_flash = Some(Instant::now());
        #[cfg(windows)]
        {
            use windows::Win32::Foundation::HWND;
            use windows::Win32::UI::WindowsAndMessaging::{FLASHW_TIMERNOFG, FLASHW_TRAY, FLASHWINFO, FlashWindowEx};
            let hwnd = hwnd_of(window);
            if hwnd != 0 {
                let info = FLASHWINFO {
                    cbSize: std::mem::size_of::<FLASHWINFO>() as u32,
                    hwnd: HWND(hwnd as *mut _),
                    dwFlags: FLASHW_TRAY | FLASHW_TIMERNOFG,
                    uCount: 0,
                    dwTimeout: 0,
                };
                unsafe {
                    let _ = FlashWindowEx(&info);
                }
            }
        }
        #[cfg(not(windows))]
        let _ = window;
    }
}

/// The window's HWND (0 elsewhere or without one).
pub fn hwnd_of(window: &Window) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match HasWindowHandle::window_handle(window).map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// Derives human-readable spatial placement (`pane`, `visible`, `focused`) for every daemon terminal
/// in a serialized split layout so agents calling `list_terminals` know which terminal is open beside them.
fn compute_placements(layout: &tyrus_panes::SerializedLayout) -> Vec<tyrus_proto::TerminalPlacement> {
    fn walk(
        node: &tyrus_panes::SerializedNode,
        path: &mut Vec<String>,
        pane_ix: &mut usize,
        active_pane: usize,
        out: &mut Vec<tyrus_proto::TerminalPlacement>,
    ) {
        match node {
            tyrus_panes::SerializedNode::Pane { active, items } => {
                let is_active_pane = *pane_ix == active_pane;
                *pane_ix += 1;
                let pane_label = if path.is_empty() { "main".to_string() } else { path.join("-") };
                for (tab_ix, item) in items.iter().enumerate() {
                    if let Some(rest) = item.strip_prefix("daemon|")
                        && let Ok(id) = rest.parse::<u32>()
                    {
                        let visible = tab_ix == *active;
                        out.push(tyrus_proto::TerminalPlacement {
                            id,
                            pane: pane_label.clone(),
                            visible,
                            focused: is_active_pane && visible,
                        });
                    }
                }
            }
            tyrus_panes::SerializedNode::Split { axis, children, .. } => {
                let len = children.len();
                for (i, child) in children.iter().enumerate() {
                    let seg = match (axis, len, i) {
                        (tyrus_panes::Axis::Horizontal, 2, 0) => "left".to_string(),
                        (tyrus_panes::Axis::Horizontal, 2, 1) => "right".to_string(),
                        (tyrus_panes::Axis::Horizontal, 3, 0) => "left".to_string(),
                        (tyrus_panes::Axis::Horizontal, 3, 1) => "center".to_string(),
                        (tyrus_panes::Axis::Horizontal, 3, 2) => "right".to_string(),
                        (tyrus_panes::Axis::Horizontal, _, idx) => format!("col-{}", idx + 1),
                        (tyrus_panes::Axis::Vertical, 2, 0) => "top".to_string(),
                        (tyrus_panes::Axis::Vertical, 2, 1) => "bottom".to_string(),
                        (tyrus_panes::Axis::Vertical, 3, 0) => "top".to_string(),
                        (tyrus_panes::Axis::Vertical, 3, 1) => "middle".to_string(),
                        (tyrus_panes::Axis::Vertical, 3, 2) => "bottom".to_string(),
                        (tyrus_panes::Axis::Vertical, _, idx) => format!("row-{}", idx + 1),
                    };
                    path.push(seg);
                    walk(child, path, pane_ix, active_pane, out);
                    path.pop();
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut path = Vec::new();
    let mut pane_ix = 0;
    walk(&layout.root, &mut path, &mut pane_ix, layout.active, &mut out);
    out
}

#[cfg(test)]
mod tests {
    use super::{CAPTION_BUTTONS_W, TITLE_LEFT_PAD, compute_placements, state, title_room};

    #[test]
    fn title_drops_the_wordmark_first() {
        let wide = title_room(1200.);
        assert!(wide.wordmark && wide.splits && wide.palette);
        let mid = title_room(600.);
        assert!(!mid.wordmark && mid.splits && mid.palette);
    }

    #[test]
    fn tabs_keep_room_in_the_narrowest_window() {
        // two of the narrowest tabs with "+" and its arrow
        let room = title_room(state::MIN_WIDTH - TITLE_LEFT_PAD - CAPTION_BUTTONS_W);
        assert!(room.tabs >= 176., "{}", room.tabs);
    }

    #[test]
    fn placements_label_splits_visibility_and_focus() {
        let layout = tyrus_panes::SerializedLayout {
            active: 0,
            root: tyrus_panes::SerializedNode::Split {
                axis: tyrus_panes::Axis::Horizontal,
                weights: vec![0.5, 0.5],
                children: vec![
                    tyrus_panes::SerializedNode::Pane {
                        active: 0,
                        items: vec!["daemon|1".into(), "daemon|3".into()],
                    },
                    tyrus_panes::SerializedNode::Pane {
                        active: 0,
                        items: vec!["daemon|2".into()],
                    },
                ],
            },
        };
        let p = compute_placements(&layout);
        assert_eq!(p.len(), 3);
        assert_eq!((p[0].id, p[0].pane.as_str(), p[0].visible, p[0].focused), (1, "left", true, true));
        assert_eq!((p[1].id, p[1].pane.as_str(), p[1].visible, p[1].focused), (3, "left", false, false));
        assert_eq!((p[2].id, p[2].pane.as_str(), p[2].visible, p[2].focused), (2, "right", true, false));
    }
}
