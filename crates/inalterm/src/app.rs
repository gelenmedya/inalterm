//! The main window's view: title bar, file tree sidebar, the pane group of terminals and pages, status bar, the
//! command palette and the new-tab menu; the window's material (HyperGlass, Mica, opaque) and the app's actions.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::TitleBar;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use inal_panes::{DropPlacement, ItemId, PaneGroup, PaneGroupEvent, PaneId, PaneItem, SplitDirection};
use inal_term::{ShellProfile, SpawnOptions, TerminalEvent, TerminalView};
use inal_tree::{FileTree, FileTreeEvent, IconProvider};
use inal_ui::icons::{IconName, icon, names};
use inal_ui::motion::{Clock, Motion, Spring, springs};
use inal_ui::widgets::{divider_v, icon_button};
use inal_ui::{Settings, SettingsError, Theme, t};
use inal_zed::{ExtensionsPage, IconTheme, ZedStore};

use crate::glass::{Glass, Poll};
use crate::items::{PageItem, Saved, TermHost, TerminalItem, parse_key, typed_paths};
use crate::{keys, notices};
use crate::palette::{Cmd, Mode, Palette, PaletteEvent, Row};
use crate::settings_page::{SettingsEvent, SettingsPage};
use crate::{shells, sound};
use crate::state::{self, State};
use crate::taskbar;

const SIDEBAR_MIN: f32 = 160.;
const SIDEBAR_MAX: f32 = 560.;
const STATUS_HEIGHT: f32 = 24.;
const MENU_W: f32 = 268.;
const CTX_MENU_W: f32 = 256.;
const GHOST_W: f32 = 340.;
const GHOST_H: f32 = 210.;
const MENU_OPEN: Spring = Spring::new(28.0, 0.78);

/// Floating mini-terminal preview that follows the cursor while dragging a tab outside its window.
struct DragGhostView {
    title: SharedString,
    icon: Option<SharedString>,
    lines: Vec<String>,
    over_window: bool,
}

impl Render for DragGhostView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let border = if self.over_window { p.accent } else { p.border };
        let badge_color = if self.over_window { p.accent } else { p.text_tertiary };
        let header_icon = match &self.icon {
            Some(path) => svg().path(path.clone()).size(px(13.)).flex_none().text_color(p.text_secondary).into_any_element(),
            None => icon(IconName::Terminal, px(13.), p.text_secondary).into_any_element(),
        };
        let body = if self.lines.is_empty() {
            div()
                .flex_1()
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .text_color(p.text_tertiary)
                .child(self.title.clone())
                .into_any_element()
        } else {
            let mut col = div()
                .flex_1()
                .min_h_0()
                .p(px(8.))
                .bg(theme.terminal.background)
                .font_family(theme.fonts.mono_family.clone())
                .text_size(px(10.))
                .line_height(px(14.))
                .text_color(theme.terminal.foreground)
                .flex()
                .flex_col()
                .overflow_hidden();
            for line in &self.lines {
                col = col.child(div().h(px(14.)).whitespace_nowrap().overflow_hidden().child(if line.is_empty() {
                    SharedString::from(" ")
                } else {
                    SharedString::from(line.clone())
                }));
            }
            col.into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .rounded(px(10.))
            .bg(Hsla { a: 0.94, ..p.window_bg })
            .border_1()
            .border_color(border)
            .overflow_hidden()
            .child(
                div()
                    .h(px(28.))
                    .px(px(10.))
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .border_b_1()
                    .border_color(p.divider)
                    .child(header_icon)
                    .child(div().flex_1().min_w_0().truncate().text_xs().text_color(p.text).child(self.title.clone()))
                    .child(icon(IconName::AppWindow, px(12.), badge_color)),
            )
            .child(body)
    }
}

struct DragGhost {
    handle: Option<AnyWindowHandle>,
    view: Option<Entity<DragGhostView>>,
    item: ItemId,
}

#[derive(Clone)]
struct WindowSummary {
    index: usize,
    title: SharedString,
    subtitle: SharedString,
    tabs: usize,
    color: Option<Hsla>,
}

/// Snapshot of a terminal tab saved when it closes so `ReopenTab` can bring it back.
#[derive(Clone, Debug)]
struct ClosedTab {
    shell: Option<ShellProfile>,
    cwd: Option<PathBuf>,
    name: Option<String>,
    tab_color: Option<Hsla>,
}

/// Preset tab colour tags shown in the tab context menu.
const TAB_COLORS: [u32; 6] = [0x4CC2FF, 0x5CCB5F, 0xF2C14E, 0xFF8C42, 0xFF5D73, 0xA78BFA];

/// What a context menu entry does when clicked.
type MenuAction = dyn Fn(&mut Workspace, &mut Window, &mut Context<Workspace>);

/// What a right-click context menu was opened on.
enum ContextTarget {
    Terminal(WeakEntity<TerminalView>),
    Tab { pane: PaneId, item: ItemId },
}

/// A right-click context menu for a terminal or a tab.
struct ContextMenu {
    at: Point<Pixels>,
    target: ContextTarget,
    appear: Motion,
    closing: bool,
    submenu_open: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
enum ToastKind {
    Info,
    Success,
    Error,
}

/// An in-app notification toast shown at the bottom-right corner.
struct Toast {
    id: u64,
    title: SharedString,
    body: SharedString,
    kind: ToastKind,
    target_term: Option<WeakEntity<TerminalView>>,
    open_path: Option<PathBuf>,
}

/// A busy tab waiting for the user to confirm closing it.
struct PendingClose {
    pane: PaneId,
    item: ItemId,
    label: SharedString,
}

/// A terminal of this window: the host the pane shows and the terminal inside it.
struct Term {
    host: WeakEntity<TermHost>,
    term: WeakEntity<TerminalView>,
    /// Last agent status cue that triggered a sound (prevents repeating for the same state).
    last_cue: Option<sound::Cue>,
    /// Live metadata snapshot kept up to date so closing the tab can push it to `closed_tabs`.
    snapshot: ClosedTab,
    /// Subscription to the terminal's events, dropped when the tab leaves this window.
    _sub: Subscription,
}

/// The new-tab menu (the shells), open below the title bar's "+" or where a tab bar's arrow was clicked.
struct ShellMenu {
    at: Point<Pixels>,
    opened: f64,
    appear: Motion,
    closing: bool,
}

pub struct Workspace {
    panes: Entity<PaneGroup>,
    tree: Entity<FileTree>,
    terms: Vec<Term>,
    /// Recently closed terminal tabs (most recent last) for `ReopenTab`.
    closed_tabs: Vec<ClosedTab>,
    /// The terminal last active (what the title bar, status bar and file tree follow while a page is active).
    current: Option<WeakEntity<TerminalView>>,
    settings_page: WeakEntity<SettingsPage>,
    extensions_page: WeakEntity<ExtensionsPage>,
    palette: Option<Entity<Palette>>,
    /// Where the keyboard was before the palette opened.
    palette_return: Option<FocusHandle>,
    menu: Option<ShellMenu>,
    ctx_menu: Option<ContextMenu>,
    toasts: Vec<Toast>,
    next_toast_id: u64,
    /// The toast about a mistake in settings.toml: it stays until the mistake is mended or the user closes it.
    settings_toast: Option<u64>,
    /// Asked one after another, the first one first ("Close other tabs" can meet several busy ones).
    pending_close: Vec<PendingClose>,
    /// The title bar's chevron, for placing the menu under it.
    chevron_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    chevron_turn: Motion,
    logo_turn: Motion,
    icon_theme: Option<Arc<IconTheme>>,
    state: State,
    /// The drop-down window (quake.rs): only tabs and terminals, and nothing of it goes into state.toml.
    quake: bool,
    clock: Clock,
    sidebar: Motion,
    resizing_sidebar: bool,
    glass: Glass,
    /// The backdrop last put on the window: (HyperGlass wanted, material).
    applied: Option<(bool, WindowBackgroundAppearance)>,
    /// The window title last set, and whether its Claude Code star is being animated.
    title_shown: String,
    title_animating: bool,
    /// The HyperGlass look last handed to the engine (rustyfiles' hg_* settings).
    glass_look: Option<([u8; 5], bool)>,
    /// When the taskbar button was last flashed for a terminal (at most every few seconds).
    last_flash: Option<Instant>,
    /// When a notification sound was last played (rate-limited).
    last_sound: Option<Instant>,
    save_task: Option<Task<()>>,
    drag_ghost: Option<DragGhost>,
    focus_handle: FocusHandle,
    _subs: Vec<Subscription>,
}

/// The logo's mark and its wordmark (served by main.rs' asset source), drawn in the text colour.
pub const LOGO_ICON: &str = "inalterm/icon.svg";
pub const LOGO_WORDMARK: &str = "inalterm/wordmark.svg";

/// Zed icon themes in the file tree: the theme's own SVG files, drawn in their colours.
struct ZedIcons(Arc<IconTheme>);

impl IconProvider for ZedIcons {
    fn icon(&self, path: &Path, is_dir: bool, expanded: bool) -> Option<SharedString> {
        self.0.icon_for(path, is_dir, expanded).map(|p| SharedString::from(p.to_string_lossy().into_owned()))
    }
}

/// What a new window starts with.
pub enum Start {
    /// A terminal in this folder (rustyfiles' "open in inalterm", a second window).
    Folder(Option<PathBuf>),
    /// A tab detached from another inalterm window.
    Item { item: Box<dyn PaneItem>, at: Option<Point<Pixels>> },
    /// The saved layout, else a terminal in the home folder.
    Restore,
    /// A window a restart handed over: its place and its layout (terminals take their sessions over).
    Layout { layout: inal_panes::SerializedLayout, window: Option<state::SavedWindow> },
    /// The drop-down window: a terminal in the home folder, or what a restart handed over.
    #[cfg_attr(not(windows), allow(dead_code))]
    Quake(Option<inal_panes::SerializedLayout>),
}

impl Workspace {
    pub fn new(start: Start, state: State, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let home = home();
        let quake = matches!(start, Start::Quake(_));
        let layout_window = match &start {
            Start::Layout { window, .. } => *window,
            _ => None,
        };
        let (cwd, layout, detached_item) = match start {
            Start::Folder(cwd) => (cwd.filter(|p| p.is_dir()), None, None),
            Start::Item { item, .. } => (None, None, Some(item)),
            Start::Restore => (None, state.layout.clone(), None),
            Start::Layout { layout, .. } => (None, Some(layout), None),
            Start::Quake(layout) => (None, layout, None),
        };
        let detached_view = detached_item.as_ref().map(|i| i.view());

        // the panes: a detached tab, else the saved layout when there is one, else one terminal
        let made: Rc<std::cell::RefCell<Vec<Made>>> = Rc::default();
        let panes = {
            let made = made.clone();
            let first_cwd = cwd.clone().unwrap_or_else(|| home.clone());
            cx.new(|cx| {
                if let Some(item) = detached_item {
                    return PaneGroup::new(item, window, cx);
                }
                let restored = layout.as_ref().and_then(|l| {
                    PaneGroup::from_layout(l, |key, window, cx| make_saved(key, &made, window, cx), window, cx)
                });
                restored.unwrap_or_else(|| {
                    let (item, m) = make_terminal(SpawnOptions { cwd: Some(first_cwd), ..Default::default() }, window, cx);
                    made.borrow_mut().push(m);
                    PaneGroup::new(item, window, cx)
                })
            })
        };
        let root = cwd.unwrap_or_else(|| {
            // the tree starts where the active terminal is
            if let Some(v) = detached_view.clone()
                && let Ok(host) = v.downcast::<TermHost>()
                && let Some(dir) = host.read(cx).term.read(cx).cwd()
            {
                return dir;
            }
            panes.read(cx).active_item().and_then(|i| {
                made.borrow().iter().find_map(|m| match m {
                    Made::Term(h, t) if h.entity_id() == i.view().entity_id() => t.read(cx).cwd(),
                    _ => None,
                })
            })
            .unwrap_or(home)
        });
        let tree = cx.new(|cx| FileTree::new(root, window, cx));

        let mut subs = Vec::new();
        subs.push(cx.subscribe_in(&panes, window, Self::on_panes));
        subs.push(cx.subscribe_in(&tree, window, Self::on_tree));
        // coming back to the window is looking at its active terminal
        subs.push(cx.observe_window_activation(window, |this, window, cx| {
            if window.is_window_active()
                && let Some(t) = this.active_terminal(cx)
            {
                t.update(cx, |t, cx| t.mark_seen(cx));
                notices::seen(t.entity_id(), cx);
            }
        }));
        subs.push(cx.observe_global::<notices::Notices>(|_, cx| cx.notify()));
        subs.push(cx.observe_global_in::<Theme>(window, |this, window, cx| {
            this.sync_backdrop(window, cx);
            cx.notify();
        }));
        subs.push(cx.observe_global_in::<ZedStore>(window, |this, _, cx| {
            this.sync_icon_theme(cx);
            cx.notify();
        }));
        subs.push(cx.observe_global::<shells::Shells>(|_, cx| cx.notify()));
        subs.push(cx.observe_global::<SettingsError>(Self::sync_settings_error));
        subs.push(cx.observe_window_appearance(window, |_, window, cx| {
            Theme::set_system_dark(inal_ui::look::is_dark(window.appearance()), cx);
        }));

        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            if let Some(ws) = weak.upgrade() {
                let handle = window.window_handle();
                let is_last = crate::handoff::other_live_windows(handle, cx) == 0;
                let quitting = crate::handoff::is_quitting(cx);
                let is_quake = ws.read(cx).is_quake();
                ws.update(cx, |ws, cx| {
                    ws.close_drag_ghost(cx);
                    if !quitting && !is_quake && is_last {
                        ws.save_state_sync(window, cx);
                    }
                    // while the window still has its handle (detaching later works on a destroyed window)
                    ws.glass.stop();
                });
                if !quitting && !is_quake && !is_last {
                    crate::handoff::unregister(handle, cx);
                    cx.defer(|cx| crate::handoff::save_all_windows(false, cx));
                }
            }
            true
        });

        // the tree starts closed unless Settings says otherwise; its width is remembered
        let mut state = state;
        if let Some(w) = layout_window {
            state.window = Some(w);
        }
        state.sidebar_open = Settings::get(cx).show_file_tree && !quake;
        tree.update(cx, |t, cx| t.set_shown(state.sidebar_open, cx));
        let open = if state.sidebar_open { state.sidebar_width } else { 0. };
        let mut this = Self {
            panes,
            tree,
            terms: Vec::new(),
            closed_tabs: Vec::new(),
            current: None,
            settings_page: WeakEntity::new_invalid(),
            extensions_page: WeakEntity::new_invalid(),
            palette: None,
            palette_return: None,
            menu: None,
            ctx_menu: None,
            toasts: Vec::new(),
            next_toast_id: 1,
            settings_toast: None,
            pending_close: Vec::new(),
            chevron_bounds: Rc::default(),
            chevron_turn: Motion::at(springs::LIVELY, 0.),
            logo_turn: Motion::at(springs::BOUNCY, if state.sidebar_open { 1. } else { 0. }),
            icon_theme: None,
            state,
            quake,
            clock: Clock::new(),
            sidebar: Motion::at(springs::LIVELY, open),
            resizing_sidebar: false,
            glass: Glass::default(),
            applied: None,
            title_shown: String::new(),
            title_animating: false,
            glass_look: None,
            last_flash: None,
            last_sound: None,
            save_task: None,
            drag_ghost: None,
            focus_handle: cx.focus_handle(),
            _subs: subs,
        };
        for m in made.borrow_mut().drain(..) {
            this.adopt(m, window, cx);
        }
        if let Some(view) = detached_view {
            this.adopt_view(view, window, cx);
            this.focus_terminal(window, cx);
        }
        crate::handoff::register(window.window_handle(), cx.weak_entity(), cx);
        this.sync_active(window, cx);
        this.sync_icon_theme(cx);
        this.sync_backdrop(window, cx);
        this.sync_settings_error(cx);
        this.dev_open(window, cx);
        this
    }

    /// Adopts an existing view transferred from another inalterm window.
    fn adopt_view(&mut self, view: AnyView, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(host) = view.clone().downcast::<TermHost>() {
            let id = host.entity_id();
            let term = host.read(cx).term.clone();
            term.update(cx, |t, cx| t.rebind_window(window, cx));
            host.update(cx, |_, cx| cx.notify());
            if !self.terms.iter().any(|t| t.host.entity_id() == id) {
                self.adopt(Made::Term(host, term), window, cx);
            }
        } else if let Ok(page) = view.clone().downcast::<SettingsPage>() {
            self.adopt(Made::Settings(page), window, cx);
        } else if let Ok(page) = view.downcast::<ExtensionsPage>() {
            self.adopt(Made::Extensions(page), window, cx);
        }
    }

    /// Releases a view that is moving to another window so this window stops tracking or observing it.
    fn release_view(&mut self, view: &AnyView, cx: &mut Context<Self>) {
        let id = view.entity_id();
        if let Some(pos) = self.terms.iter().position(|t| t.host.entity_id() == id) {
            let removed = self.terms.remove(pos);
            if let Some(term) = removed.term.upgrade()
                && self.current.as_ref().and_then(|w| w.upgrade()).is_some_and(|c| c == term)
            {
                self.current = None;
            }
        } else if self.settings_page.upgrade().is_some_and(|p| p.entity_id() == id) {
            self.settings_page = WeakEntity::new_invalid();
        } else if self.extensions_page.upgrade().is_some_and(|p| p.entity_id() == id) {
            self.extensions_page = WeakEntity::new_invalid();
        }
        cx.notify();
    }

    pub fn panes_entity_id(&self) -> EntityId {
        self.panes.entity_id()
    }

    fn window_summary(&self, index: usize, cx: &App) -> WindowSummary {
        let panes = self.panes.read(cx);
        let active = panes.active_item();
        let title = active
            .map(|i| i.title(cx))
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| "inalterm".into());
        let color = active.and_then(|i| i.color(cx));
        let tabs = panes.total_tabs();
        let home_dir = home();
        let cwd = self.active_terminal(cx).and_then(|t| t.read(cx).cwd()).map(|p| {
            if let Ok(rel) = p.strip_prefix(&home_dir) {
                if rel.as_os_str().is_empty() {
                    "~".to_string()
                } else {
                    format!("~/{}", rel.to_string_lossy())
                }
            } else {
                p.to_string_lossy().into_owned()
            }
        });
        let mut details: Vec<String> = Vec::new();
        if let Some(dir) = cwd {
            details.push(dir);
        }
        if tabs > 1 {
            let mut skipped_active = false;
            let mut others: Vec<String> = Vec::new();
            for it in panes.items() {
                let t = it.title(cx).to_string();
                if !skipped_active && t == title.as_ref() {
                    skipped_active = true;
                    continue;
                }
                if !t.is_empty() && others.len() < 2 {
                    others.push(t);
                }
            }
            if others.is_empty() {
                details.push(format!("{tabs} tabs"));
            } else {
                details.push(others.join(", "));
            }
        } else if let Some(last_line) = self
            .active_terminal(cx)
            .and_then(|t| t.read(cx).preview_lines(1).into_iter().next())
            .filter(|l| !l.trim().is_empty())
        {
            details.push(last_line);
        }
        WindowSummary { index, title, subtitle: details.join(" · ").into(), tabs, color }
    }

    fn other_windows(&self, window: &Window, cx: &App) -> Vec<(AnyWindowHandle, WeakEntity<Workspace>, WindowSummary)> {
        let my_handle = window.window_handle();
        let entries: Vec<(AnyWindowHandle, WeakEntity<Workspace>)> = cx
            .try_global::<crate::handoff::Workspaces>()
            .map(|reg| reg.0.clone())
            .unwrap_or_default();
        let mut out = Vec::new();
        let mut win_idx = 0usize;
        for (h, ws) in entries {
            let Some(entity) = ws.upgrade() else { continue };
            win_idx += 1;
            if h == my_handle {
                continue;
            }
            let summary = entity.read(cx).window_summary(win_idx, cx);
            out.push((h, ws, summary));
        }
        out
    }

    /// Detaches a tab and removes its tracking/subscription from this window for transfer to another window.
    pub fn detach_for_transfer(&mut self, pane: PaneId, item: ItemId, window: &mut Window, cx: &mut Context<Self>) -> Option<Box<dyn PaneItem>> {
        let boxed = self.panes.update(cx, |p, cx| p.detach_tab(pane, item, window, cx))?;
        let view = boxed.view();
        self.release_view(&view, cx);
        self.sync_active(window, cx);
        Some(boxed)
    }

    /// Receives a tab transferred from another window and activates it at `placement`.
    pub fn receive_tab_at(
        &mut self,
        item: Box<dyn PaneItem>,
        target_pane: PaneId,
        placement: DropPlacement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = item.view();
        self.panes.update(cx, |p, cx| p.insert_item(target_pane, item, placement, window, cx));
        self.adopt_view(view, window, cx);
        self.sync_active(window, cx);
        self.focus_terminal(window, cx);
        cx.notify();
    }

    /// Receives a tab transferred from another window and activates it here.
    pub fn receive_tab(&mut self, item: Box<dyn PaneItem>, window: &mut Window, cx: &mut Context<Self>) {
        let target_pane = self.panes.read(cx).active_pane();
        self.receive_tab_at(item, target_pane, DropPlacement::Center, window, cx);
    }

    /// Detaches a tab into a brand-new window (no-op when it is the only tab in this window).
    fn move_tab_to_new_window(&mut self, pane: PaneId, item: ItemId, window: &mut Window, cx: &mut Context<Self>) {
        if self.panes.read(cx).total_tabs() <= 1 {
            return;
        }
        if let Some(boxed) = self.detach_for_transfer(pane, item, window, cx) {
            crate::open_main_window(Start::Item { item: boxed, at: None }, cx);
        }
    }

    /// Moves a tab to a specific target window.
    fn move_tab_to_window(
        &mut self,
        pane: PaneId,
        item: ItemId,
        target_handle: AnyWindowHandle,
        target_ws: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(boxed) = self.detach_for_transfer(pane, item, window, cx) {
            // Defer on App so the transfer completes even if this window closes when its last tab leaves.
            App::defer(cx, move |cx| {
                let _ = target_handle.update(cx, |_, win, cx| {
                    if let Some(ws) = target_ws.upgrade() {
                        ws.update(cx, |ws, cx| ws.receive_tab(boxed, win, cx));
                    }
                    win.activate_window();
                });
            });
        }
    }

    /// Moves a tab to another open inalterm window (falls back to a new window if none is open).
    fn move_tab_to_other_window(&mut self, pane: PaneId, item: ItemId, window: &mut Window, cx: &mut Context<Self>) {
        if let Some((target_handle, target_ws, _)) = self.other_windows(window, cx).into_iter().next() {
            self.move_tab_to_window(pane, item, target_handle, target_ws, window, cx);
        } else {
            self.move_tab_to_new_window(pane, item, window, cx);
        }
    }

    /// `INALTERM_OPEN=palette|themes|shells|menu|settings|extensions` opens that at start: a development aid for
    /// looking at a surface without clicking to it.
    ///
    /// `INALTERM_TYPE=<text>` types the text (`\r` for Enter) into the first terminal: for measuring a flood of output.
    fn dev_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(text) = std::env::var("INALTERM_TYPE")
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
        let Ok(what) = std::env::var("INALTERM_OPEN") else { return };
        let weak = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            let _ = weak.update(cx, |this, cx| match what.as_str() {
                "palette" => this.toggle_palette(Mode::Commands, window, cx),
                "themes" => this.toggle_palette(Mode::Themes, window, cx),
                "shells" => this.toggle_palette(Mode::Shells, window, cx),
                "menu" => this.open_menu(point(px(700.), px(40.)), cx),
                "settings" => this.open_settings(window, cx),
                "extensions" => this.open_extensions(window, cx),
                _ => {}
            });
        });
    }

    // ---- making items ----------------------------------------------------------------------------------------------

    /// Subscribes to an item made for this window.
    fn adopt(&mut self, made: Made, window: &mut Window, cx: &mut Context<Self>) {
        match made {
            Made::Term(host, term) => {
                let sub = cx.subscribe_in(&term, window, Self::on_terminal);
                let snapshot = {
                    let t = term.read(cx);
                    ClosedTab {
                        shell: t.shell().cloned(),
                        cwd: t.cwd(),
                        name: t.name().map(|n| n.to_string()),
                        tab_color: t.tab_color(),
                    }
                };
                self.terms.push(Term {
                    host: host.downgrade(),
                    term: term.downgrade(),
                    last_cue: None,
                    snapshot,
                    _sub: sub,
                });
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

    fn new_terminal(&mut self, shell: Option<ShellProfile>, cwd: Option<PathBuf>, inherit_cwd: bool, window: &mut Window, cx: &mut Context<Self>) -> Box<dyn PaneItem> {
        let default_id = Settings::get(cx).default_shell.clone();
        let shell = shell.or_else(|| shells::find(&default_id, cx));
        let resolved_shell = shell.clone().or_else(|| inal_term::pick_shell(&default_id));
        let target_is_wsl = resolved_shell.as_ref().is_some_and(|s| s.id == "wsl" || s.id.starts_with("wsl:"));
        let target_wsl_distro = resolved_shell
            .as_ref()
            .and_then(|s| s.id.strip_prefix("wsl:"))
            .map(|d| d.to_ascii_lowercase());
        let profile_cwd = resolved_shell.as_ref().and_then(|s| s.cwd.clone()).filter(|p| p.is_dir());
        let cwd = cwd.or(profile_cwd).or_else(|| {
            if !inherit_cwd {
                return None;
            }
            let active = self.active_terminal(cx)?;
            let inherited = active.read(cx).cwd()?;
            let lower = inherited.to_string_lossy().to_ascii_lowercase();
            let inherited_wsl_distro = lower
                .strip_prefix(r"\\wsl.localhost\")
                .or_else(|| lower.strip_prefix(r"\\wsl$\"))
                .and_then(|rest| rest.split('\\').next());
            if target_is_wsl {
                // Starting WSL from a Windows shell opens in Linux home (~) instead of /mnt/c/...
                // Only inherit the directory when splitting/duplicating the same WSL distribution.
                if inherited_wsl_distro.is_some() && inherited_wsl_distro == target_wsl_distro.as_deref() {
                    Some(inherited)
                } else {
                    None
                }
            } else if inherited_wsl_distro.is_some() {
                // Do not pass a \\wsl.localhost\<distro>\... UNC path to PowerShell/cmd/Git Bash.
                None
            } else {
                Some(inherited)
            }
        });
        let (item, made) = make_terminal(SpawnOptions { shell, cwd, ..Default::default() }, window, cx);
        self.adopt(made, window, cx);
        item
    }

    fn open_terminal(&mut self, shell: Option<ShellProfile>, cwd: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        let inherit = Settings::get(cx).new_tab_dir != "home";
        let item = self.new_terminal(shell, cwd, inherit, window, cx);
        self.panes.update(cx, |p, cx| p.add_tab(item, window, cx));
    }

    fn open_shell(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let shell = shells::find(id, cx).or_else(|| inal_term::pick_shell(id));
        self.open_terminal(shell, None, window, cx);
    }

    fn split(&mut self, dir: SplitDirection, window: &mut Window, cx: &mut Context<Self>) {
        // a split runs the same shell as the terminal it splits, in its folder
        let shell = self.active_terminal(cx).and_then(|t| t.read(cx).shell().cloned());
        let item = self.new_terminal(shell, None, true, window, cx);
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
    fn prune_closed_terms(&mut self) {
        let mut i = 0;
        while i < self.terms.len() {
            if self.terms[i].term.upgrade().is_none() {
                let removed = self.terms.remove(i);
                self.closed_tabs.push(removed.snapshot);
                if self.closed_tabs.len() > 20 {
                    self.closed_tabs.remove(0);
                }
            } else {
                i += 1;
            }
        }
    }

    fn reopen_closed_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prune_closed_terms();
        let Some(tab) = self.closed_tabs.pop() else { return };
        let item = self.new_terminal(tab.shell, tab.cwd, true, window, cx);
        if let Some(last) = self.terms.last().and_then(|e| e.term.upgrade()) {
            if let Some(name) = tab.name {
                last.update(cx, |t, cx| t.set_name(Some(name.clone()), cx));
                if let Some(entry) = self.terms.last_mut() {
                    entry.snapshot.name = Some(name);
                }
            }
            if tab.tab_color.is_some() {
                last.update(cx, |t, cx| t.set_tab_color(tab.tab_color, cx));
                if let Some(entry) = self.terms.last_mut() {
                    entry.snapshot.tab_color = tab.tab_color;
                }
            }
        }
        self.panes.update(cx, |p, cx| p.add_tab(item, window, cx));
        self.sync_active(window, cx);
    }

    fn sync_active(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.prune_closed_terms();
        let Some(term) = self.active_terminal(cx) else { return };
        let changed = self.current.as_ref().and_then(|w| w.upgrade()).is_none_or(|c| c != term);
        self.current = Some(term.downgrade());
        if window.is_window_active() {
            notices::seen(term.entity_id(), cx);
        }
        if changed && let Some(cwd) = term.read(cx).cwd() {
            self.tree.update(cx, |tree, cx| tree.follow_cwd(cwd, cx));
        }
        self.refresh_title(window, cx);
        self.sync_taskbar_progress(window, cx);
    }

    fn sync_taskbar_progress(&self, window: &Window, cx: &App) {
        use inal_term::{Activity, ProgressState};
        let state = self.active_terminal(cx).map_or(ProgressState::None, |term| {
            let t = term.read(cx);
            let p = t.progress();
            if p != ProgressState::None {
                return p;
            }
            match t.activity() {
                Some(Activity::Working(Some(pct))) => ProgressState::Normal(pct),
                Some(Activity::Working(None)) => ProgressState::Indeterminate,
                Some(Activity::Waiting) => ProgressState::Paused(100),
                Some(Activity::Error { .. }) => ProgressState::Error(100),
                _ => ProgressState::None,
            }
        });
        taskbar::set_progress(hwnd_of(window), state);
    }

    /// The window's title: the active terminal's, with Claude Code's star in front while it works (turning, as it does
    /// in a title on macOS) or waits for the user. Set only when it changes.
    fn refresh_title(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use inal_term::Activity;
        let Some(term) = self.active_terminal(cx) else { return };
        let t = term.read(cx);
        let is_claude = t.is_claude();
        let activity = if t.is_agent() { t.activity() } else { None };
        let working = matches!(activity, Some(Activity::Working(_)));
        let mark = match activity {
            Some(Activity::Working(_)) if is_claude => Some(inal_term::sparkle_now()),
            Some(Activity::Working(_)) => {
                const BRAILLE: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
                let ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
                Some(BRAILLE[((ms / inal_term::SPARKLE_STEP.as_millis()) as usize) % BRAILLE.len()])
            }
            Some(Activity::Waiting) if is_claude => Some("✳"),
            Some(Activity::Waiting) => Some("●"),
            _ => None,
        };
        let admin = if crate::admin::elevated() { t!("Administrator: ") } else { "" };
        let title = match mark {
            Some(m) => format!("{m} {admin}{} — inalterm", t.title()),
            None => format!("{admin}{} — inalterm", t.title()),
        };
        if title != self.title_shown {
            window.set_window_title(&title);
            self.title_shown = title;
        }
        if working && !self.title_animating {
            self.title_animating = true;
            cx.spawn_in(window, async move |this, cx| {
                loop {
                    cx.background_executor().timer(inal_term::SPARKLE_STEP).await;
                    let go = this.update_in(cx, |ws, window, cx| {
                        // (title_animating stays set here, so refresh_title starts no second loop)
                        ws.refresh_title(window, cx);
                        let on = ws.active_terminal(cx).is_some_and(|t| {
                            let t = t.read(cx);
                            t.is_agent() && matches!(t.activity(), Some(inal_term::Activity::Working(_)))
                        });
                        ws.title_animating = on;
                        on
                    });
                    if !matches!(go, Ok(true)) {
                        break;
                    }
                }
            })
            .detach();
        }
    }

    fn close_drag_ghost(&mut self, cx: &mut App) {
        if let Some(ghost) = self.drag_ghost.take()
            && let Some(handle) = ghost.handle
        {
            App::defer(cx, move |cx| {
                let _ = handle.update(cx, |_, win, _| win.remove_window());
            });
        }
    }

    fn on_panes(&mut self, _: &Entity<PaneGroup>, e: &PaneGroupEvent, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            PaneGroupEvent::Empty => {
                self.close_drag_ghost(cx);
                if !crate::handoff::is_quitting(cx) && !self.quake {
                    let handle = window.window_handle();
                    if crate::handoff::other_live_windows(handle, cx) == 0 {
                        self.save_state_sync(window, cx);
                    } else {
                        crate::handoff::unregister(handle, cx);
                        cx.defer(|cx| crate::handoff::save_all_windows(false, cx));
                    }
                }
                self.glass.stop();
                window.remove_window();
            }
            PaneGroupEvent::ActiveItemChanged => {
                self.sync_active(window, cx);
                self.save_soon(cx);
                cx.notify();
            }
            PaneGroupEvent::NewTabRequested { .. } => self.open_terminal(None, None, window, cx),
            PaneGroupEvent::NewTabMenu { position, .. } => self.open_menu(*position, cx),
            PaneGroupEvent::TabContextMenu { pane, item, position } => {
                self.open_ctx_menu(*position, ContextTarget::Tab { pane: *pane, item: *item }, cx);
            }
            PaneGroupEvent::CloseRequested { pane, item } => {
                let (pane, item) = (*pane, *item);
                if self.pending_close.iter().any(|p| p.item == item) {
                    return;
                }
                let label = self
                    .terminal_for_item(pane, item, cx)
                    .map(|t| t.read(cx).busy_label())
                    .unwrap_or_else(|| t!("Terminal").into());
                self.pending_close.push(PendingClose { pane, item, label });
                self.focus_close_question(window, cx);
                cx.notify();
            }
            PaneGroupEvent::LayoutChanged => {
                self.prune_closed_terms();
                self.save_soon(cx);
            }
            PaneGroupEvent::RenameRequested => self.rename_tab(window, cx),
            PaneGroupEvent::ExternalTabDropped { source_group, source_pane, item, target_pane, placement } => {
                let (source_group, source_pane, item, target_pane, placement) =
                    (*source_group, *source_pane, *item, *target_pane, *placement);
                let my_handle = window.window_handle();
                let dst_ws = cx.entity();
                let candidates: Vec<(AnyWindowHandle, WeakEntity<Workspace>)> = cx
                    .try_global::<crate::handoff::Workspaces>()
                    .map(|reg| reg.0.iter().filter(|(h, _)| *h != my_handle).cloned().collect())
                    .unwrap_or_default();
                let source = candidates.into_iter().find_map(|(h, ws)| {
                    let entity = ws.upgrade()?;
                    (entity.read(cx).panes_entity_id() == source_group).then_some((h, entity))
                });
                if let Some((src_handle, src_ws)) = source {
                    App::defer(cx, move |cx| {
                        let detached = src_handle
                            .update(cx, |_, src_win, cx| {
                                src_ws.update(cx, |ws, cx| ws.detach_for_transfer(source_pane, item, src_win, cx))
                            })
                            .ok()
                            .flatten();
                        if let Some(boxed) = detached {
                            let _ = my_handle.update(cx, |_, dst_win, cx| {
                                dst_ws.update(cx, |ws, cx| ws.receive_tab_at(boxed, target_pane, placement, dst_win, cx));
                                dst_win.activate_window();
                            });
                        }
                    });
                }
            }
            PaneGroupEvent::TabDragEnded => {
                self.close_drag_ghost(cx);
            }
            PaneGroupEvent::TabDragMoved { pane, item, window_position, outside } => {
                if !*outside {
                    self.close_drag_ghost(cx);
                    return;
                }
                let (pane, item) = (*pane, *item);
                let screen_pos = global_window_bounds(window, cx).origin + *window_position;
                let ghost_origin = point(screen_pos.x - px(GHOST_W * 0.5), screen_pos.y - px(14.));
                let (bounds, display_id) = local_bounds_for_global(ghost_origin, size(px(GHOST_W), px(GHOST_H)), cx);
                let others = self.other_windows(window, cx);
                if let Some(ghost) = &self.drag_ghost {
                    if let (Some(popup_handle), Some(popup_view)) = (ghost.handle, ghost.view.clone()) {
                        App::defer(cx, move |cx| {
                            let over_window = others.iter().any(|(h, _, _)| {
                                h.update(cx, |_, win, cx| global_window_bounds(win, cx).contains(&screen_pos))
                                    .unwrap_or(false)
                            });
                            let _ = popup_handle.update(cx, |_, win, cx| {
                                popup_view.update(cx, |v, cx| {
                                    if v.over_window != over_window {
                                        v.over_window = over_window;
                                        cx.notify();
                                    }
                                });
                                win.set_bounds(bounds, display_id);
                            });
                        });
                    }
                    return;
                }
                let (title, icon) = self
                    .panes
                    .read(cx)
                    .pane_items(pane)
                    .into_iter()
                    .find(|(id, _)| *id == item)
                    .map(|(_, it)| (it.title(cx), it.icon(cx)))
                    .unwrap_or_else(|| (t!("Terminal").into(), None));
                let lines = self
                    .terminal_for_item(pane, item, cx)
                    .map(|t| t.read(cx).preview_lines(11))
                    .unwrap_or_default();
                self.drag_ghost = Some(DragGhost { handle: None, view: None, item });
                let ws_weak = cx.entity().downgrade();
                let root_slot: Rc<std::cell::RefCell<Option<Entity<DragGhostView>>>> = Rc::default();
                let root_slot_build = root_slot.clone();
                let opening = cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        titlebar: None,
                        focus: false,
                        show: true,
                        kind: WindowKind::PopUp,
                        is_movable: false,
                        is_resizable: false,
                        display_id,
                        window_background: WindowBackgroundAppearance::Transparent,
                        window_decorations: Some(WindowDecorations::Client),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let view = cx.new(|_| DragGhostView { title, icon, lines, over_window: false });
                        *root_slot_build.borrow_mut() = Some(view.clone());
                        view
                    },
                );
                cx.spawn(async move |_, cx| {
                    let Ok(popup_handle) = opening.await else {
                        cx.update(|cx| {
                            if let Some(ws) = ws_weak.upgrade() {
                                ws.update(cx, |ws, _| {
                                    if ws.drag_ghost.as_ref().is_some_and(|g| g.item == item && g.handle.is_none()) {
                                        ws.drag_ghost = None;
                                    }
                                });
                            }
                        });
                        return;
                    };
                    let any_handle: AnyWindowHandle = popup_handle.into();
                    let popup_view = root_slot.borrow_mut().take();
                    cx.update(|cx| {
                        let keep = ws_weak.upgrade().is_some_and(|ws| {
                            ws.update(cx, |ws, _| {
                                if let Some(g) = &mut ws.drag_ghost
                                    && g.item == item
                                {
                                    g.handle = Some(any_handle);
                                    g.view = popup_view;
                                    true
                                } else {
                                    false
                                }
                            })
                        });
                        if !keep {
                            let _ = any_handle.update(cx, |_, win, _| win.remove_window());
                        }
                    });
                })
                .detach();
            }
            PaneGroupEvent::TabDroppedOutside { pane, item, window_position } => {
                self.close_drag_ghost(cx);
                let (pane, item) = (*pane, *item);
                let screen_pos = global_window_bounds(window, cx).origin + *window_position;
                let tear_at = point(screen_pos.x - px(180.), screen_pos.y - px(16.));
                let src_handle = window.window_handle();
                let src_ws = cx.entity();
                let others = self.other_windows(window, cx);
                App::defer(cx, move |cx| {
                    let target = others.into_iter().find(|(target_handle, _, _)| {
                        target_handle
                            .update(cx, |_, win, cx| global_window_bounds(win, cx).contains(&screen_pos))
                            .unwrap_or(false)
                    });
                    if let Some((target_handle, target_ws, _)) = target {
                        let detached = src_handle
                            .update(cx, |_, src_win, cx| {
                                src_ws.update(cx, |ws, cx| ws.detach_for_transfer(pane, item, src_win, cx))
                            })
                            .ok()
                            .flatten();
                        if let Some(boxed) = detached {
                            let _ = target_handle.update(cx, |_, target_win, cx| {
                                if let Some(ws) = target_ws.upgrade() {
                                    ws.update(cx, |ws, cx| ws.receive_tab(boxed, target_win, cx));
                                }
                                target_win.activate_window();
                            });
                        }
                    } else {
                        let detached = src_handle
                            .update(cx, |_, src_win, cx| {
                                if src_ws.read(cx).panes.read(cx).total_tabs() > 1 {
                                    src_ws.update(cx, |ws, cx| ws.detach_for_transfer(pane, item, src_win, cx))
                                } else {
                                    None
                                }
                            })
                            .ok()
                            .flatten();
                        if let Some(boxed) = detached {
                            crate::open_main_window(Start::Item { item: boxed, at: Some(tear_at) }, cx);
                        }
                    }
                });
            }
        }
    }

    fn on_tree(&mut self, _: &Entity<FileTree>, e: &FileTreeEvent, window: &mut Window, cx: &mut Context<Self>) {
        match e {
            FileTreeEvent::OpenFile(p) => self.open_file(p, false, cx),
            FileTreeEvent::OpenTerminalHere(p) => self.open_terminal(None, Some(p.clone()), window, cx),
            FileTreeEvent::Copy(text) => inal_term::copy(text.clone(), cx),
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
                let term_id = term.entity_id();
                let (name, tab_color) = {
                    let t = term.read(cx);
                    (t.name().map(|n| n.to_string()), t.tab_color())
                };
                let mut changed = false;
                if let Some(entry) = self.terms.iter_mut().find(|t| t.term.entity_id() == term_id)
                    && (entry.snapshot.name != name || entry.snapshot.tab_color != tab_color)
                {
                    entry.snapshot.name = name;
                    entry.snapshot.tab_color = tab_color;
                    changed = true;
                }
                if changed {
                    self.save_soon(cx);
                }
                if is_active {
                    self.refresh_title(window, cx);
                }
                self.panes.update(cx, |_, cx| cx.notify());
                cx.notify();
            }
            TerminalEvent::CwdChanged(cwd) => {
                let term_id = term.entity_id();
                if let Some(entry) = self.terms.iter_mut().find(|t| t.term.entity_id() == term_id) {
                    entry.snapshot.cwd = Some(cwd.clone());
                }
                // the layout keeps each terminal's folder
                self.save_soon(cx);
                if is_active {
                    let cwd = cwd.clone();
                    self.tree.update(cx, |tree, cx| tree.follow_cwd(cwd, cx));
                }
                cx.notify();
            }
            TerminalEvent::Exited(_) => cx.notify(),
            TerminalEvent::Bell => {
                let window_active = window.is_window_active();
                if !(is_active && window_active) {
                    term.update(cx, |t, cx| t.set_attention(cx));
                }
                if !window_active {
                    self.flash(window);
                }
                self.play_cue(sound::Cue::Notify, is_active, window, cx);
                cx.notify();
            }
            TerminalEvent::ProgressChanged => {
                if is_active {
                    self.sync_taskbar_progress(window, cx);
                }
                self.panes.update(cx, |_, cx| cx.notify());
                cx.notify();
            }
            TerminalEvent::Notify { title, body } => {
                let window_active = window.is_window_active();
                if !(is_active && window_active) {
                    term.update(cx, |t, cx| t.set_attention(cx));
                }
                if !window_active {
                    self.flash(window);
                }
                // a toast for a terminal the user is not looking at (the one in front shows it itself)
                if !(is_active && window_active) {
                    let text = [title.as_str(), body.as_str()].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(": ");
                    note(term, &text, IconName::Bell, cx);
                    let toast_title: SharedString = if title.is_empty() { term.read(cx).title() } else { title.clone().into() };
                    self.push_toast(toast_title, body.clone(), ToastKind::Info, Some(term.downgrade()), None, cx);
                }
                self.play_cue(sound::Cue::Notify, is_active, window, cx);
                cx.notify();
            }
            TerminalEvent::StatusChanged => {
                // a program that waits for the user or finished while the window is elsewhere
                use inal_term::Activity;
                let activity = term.read(cx).activity();
                let wants_look = matches!(activity, Some(Activity::Waiting | Activity::Done { fade: 1.0 } | Activity::Error { fade: 1.0 }));
                if wants_look && !window.is_window_active() {
                    self.flash(window);
                }
                let cue = match activity {
                    Some(Activity::Waiting) => Some(sound::Cue::Waiting),
                    Some(Activity::Done { fade }) if fade >= 0.99 => Some(sound::Cue::Done),
                    Some(Activity::Error { fade }) if fade >= 0.99 => Some(sound::Cue::Error),
                    _ => None,
                };
                let term_id = term.entity_id();
                let mut should_play = false;
                if let Some(entry) = self.terms.iter_mut().find(|t| t.term.entity_id() == term_id)
                    && entry.last_cue != cue
                {
                    entry.last_cue = cue;
                    should_play = cue.is_some();
                }
                if should_play && cue == Some(sound::Cue::Waiting) && !(is_active && window.is_window_active()) {
                    note(term, t!("Agent waiting"), IconName::Bell, cx);
                }
                if should_play && let Some(cue) = cue {
                    self.play_cue(cue, is_active, window, cx);
                }
                if is_active {
                    self.sync_taskbar_progress(window, cx);
                    self.refresh_title(window, cx);
                }
                cx.notify();
            }
            TerminalEvent::OpenPath(p) => self.open_file(p, true, cx),
            TerminalEvent::CommandFinished(code) => {
                let (is_agent, dur, title) = {
                    let t = term.read(cx);
                    (t.is_agent(), t.last_command_duration(), t.title())
                };
                let window_active = window.is_window_active();
                if !is_agent && !(is_active && window_active) && let Some(d) = dur && d >= Duration::from_millis(4500) {
                    let ok = code.is_none_or(|c| c == 0);
                    let dur_str = inal_term::format_duration(d);
                    let msg = inal_ui::i18n::fill(
                        if ok { t!("Command finished ({dur})") } else { t!("Command failed ({dur})") },
                        &[("dur", &dur_str)],
                    );
                    note(term, &msg, if ok { IconName::Check } else { IconName::X }, cx);
                    self.push_toast(title, msg, if ok { ToastKind::Success } else { ToastKind::Error }, Some(term.downgrade()), None, cx);
                    self.play_cue(if ok { sound::Cue::Done } else { sound::Cue::Error }, is_active, window, cx);
                    if !window_active {
                        self.flash(window);
                    }
                }
                cx.notify();
            }
            TerminalEvent::Exported(path) => {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string());
                self.push_toast(t!("Output saved"), name, ToastKind::Success, None, Some(path.clone()), cx);
            }
            TerminalEvent::Prompt => {
                // Windows' ReadDirectoryChangesW does not reliably notify on \\wsl.localhost (Plan 9),
                // so refresh the file tree automatically whenever a WSL command returns to the prompt.
                if is_active && self.state.sidebar_open && term.read(cx).is_wsl() {
                    self.tree.update(cx, |tree, cx| tree.refresh(cx));
                }
            }
            TerminalEvent::ContextMenu(pos) => {
                self.open_ctx_menu(*pos, ContextTarget::Terminal(term.downgrade()), cx);
            }
        }
    }

    fn play_cue(&mut self, cue: sound::Cue, is_active: bool, window: &Window, cx: &App) {
        let s = Settings::get(cx);
        if s.notification_sound == "off" {
            return;
        }
        if s.sound_only_background && is_active && window.is_window_active() {
            return;
        }
        let enabled = match cue {
            sound::Cue::Done | sound::Cue::Error => s.sound_on_done,
            sound::Cue::Waiting => s.sound_on_waiting,
            sound::Cue::Notify => s.sound_on_notify,
        };
        if !enabled {
            return;
        }
        if self.last_sound.is_some_and(|t| t.elapsed() < Duration::from_millis(1200)) {
            return;
        }
        self.last_sound = Some(Instant::now());
        sound::play(&s.notification_sound, cue);
    }

    /// A file from the tree or (`from_output`) a ctrl-click: in `$EDITOR` (typed into the active terminal) when that
    /// is set, else with the program Windows has for it; a program or script clicked in the output is only shown in
    /// the file manager. A folder becomes the tree's root.
    fn open_file(&mut self, path: &Path, from_output: bool, cx: &mut Context<Self>) {
        if path.is_dir() {
            // on the Mac an app, an installer or a script bundle is a folder that `open` runs: it is shown, not run
            if cfg!(target_os = "macos") && from_output && inal_term::runs_when_opened(path) {
                cx.reveal_path(path);
                return;
            }
            // with the file tree in view it shows the folder; with it closed a click on a folder did nothing that
            // could be seen, so the folder opens in the file manager
            if self.state.sidebar_open {
                let p = path.to_path_buf();
                self.tree.update(cx, |tree, cx| tree.set_root(p, cx));
            } else {
                cx.open_with_system(path);
            }
            return;
        }
        let editor = std::env::var("VISUAL").ok().or_else(|| std::env::var("EDITOR").ok()).filter(|e| !e.trim().is_empty());
        if let (Some(editor), Some(t)) = (editor, self.active_terminal(cx)) {
            let quoted = typed_paths(&t, &[path.to_path_buf()], cx);
            let line = format!("{} {}\r", editor.trim(), quoted.trim_end());
            t.update(cx, |t, cx| t.send_text(&line, cx));
        } else if from_output && inal_term::runs_when_opened(path) {
            // a program or a script named in the output (or behind a link in it) is shown, not run
            cx.reveal_path(path);
        } else {
            cx.open_with_system(path);
        }
    }

    fn sync_icon_theme(&mut self, cx: &mut Context<Self>) {
        let now = inal_zed::active_icon_theme(cx);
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
        self.state.sidebar_open = !self.state.sidebar_open;
        if !self.state.sidebar_open && self.tree.read(cx).focus_handle(cx).contains_focused(window, cx) {
            self.focus_terminal(window, cx);
        }
        let shown = self.state.sidebar_open;
        self.tree.update(cx, |t, cx| t.set_shown(shown, cx));
        self.store();
        cx.notify();
    }

    fn focus_tree(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.state.sidebar_open {
            self.state.sidebar_open = true;
            self.tree.update(cx, |t, cx| t.set_shown(true, cx));
            self.store();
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

    /// Saves all open non-quake windows' layouts a moment after the last change (a divider being dragged changes it many times).
    fn save_soon(&mut self, cx: &mut Context<Self>) {
        if self.quake {
            return;
        }
        self.save_task = Some(cx.spawn(async move |_this, cx| {
            cx.background_executor().timer(Duration::from_millis(900)).await;
            cx.update(|cx| crate::handoff::save_all_windows(false, cx));
        }));
    }

    pub fn is_quake(&self) -> bool {
        self.quake
    }

    pub fn sidebar_prefs(&self) -> (bool, f32) {
        (self.state.sidebar_open, self.state.sidebar_width)
    }

    pub fn capture_window_state(&self, window: &Window, cx: &App) -> state::SavedWorkspace {
        let (rect, maximized) = match window.window_bounds() {
            WindowBounds::Windowed(b) => (b, false),
            WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
        };
        let saved_window = state::SavedWindow {
            rect: state::Rect {
                x: f32::from(rect.origin.x),
                y: f32::from(rect.origin.y),
                w: f32::from(rect.size.width),
                h: f32::from(rect.size.height),
            },
            maximized,
        };
        state::SavedWorkspace { window: Some(saved_window), layout: self.panes.read(cx).serialize(cx) }
    }

    pub fn capture_cached_window_state(&self, cx: &App) -> state::SavedWorkspace {
        state::SavedWorkspace { window: self.state.window, layout: self.panes.read(cx).serialize(cx) }
    }

    /// Lets every terminal of this window go to the session host (kept for the next start) and says where the window
    /// is and what it shows, for a restart.
    pub fn hand_off(&mut self, window: &mut Window, cx: &mut Context<Self>) -> crate::handoff::HandoffWindow {
        for t in self.live_terms().map(|(_, t)| t).collect::<Vec<_>>() {
            t.read(cx).detach(crate::handoff::KEEP_SECS);
        }
        self.save_state(window, cx);
        crate::handoff::HandoffWindow {
            window: self.state.window,
            layout: self.panes.read(cx).serialize(cx),
            quake: self.quake,
        }
    }

    /// Writes state.toml. The drop-down window has nothing in it: the next start brings back the last ordinary window.
    fn store(&self) {
        if !self.quake {
            self.state.save();
        }
    }

    fn save_state(&mut self, window: &Window, cx: &App) {
        if self.quake {
            return;
        }
        let captured = self.capture_window_state(window, cx);
        self.state.window = captured.window;
        self.state.layout = Some(captured.layout.clone());
        self.state.windows = vec![captured];
        self.save_task = None;
        self.store();
    }

    fn save_state_sync(&mut self, window: &Window, cx: &App) {
        if self.quake {
            return;
        }
        let captured = self.capture_window_state(window, cx);
        self.state.window = captured.window;
        self.state.layout = Some(captured.layout.clone());
        self.state.windows = vec![captured];
        self.save_task = None;
        self.state.save_sync();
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
            Cmd::Theme(name) => inal_zed::apply_theme(&name, cx),
            Cmd::IconTheme(name) => inal_zed::apply_icon_theme(&name, cx),
            Cmd::Open(mode) => self.toggle_palette(mode, window, cx),
            Cmd::RenameTab(name) => {
                if let Some(t) = self.active_terminal(cx) {
                    t.update(cx, |t, cx| t.set_name(Some(name), cx));
                    self.save_soon(cx);
                }
            }
            Cmd::GoTo(term) => self.go_to(&term, window, cx),
            Cmd::ClearNotifications => notices::clear(cx),
        }
    }

    /// Shows a terminal's tab, in this window or another one.
    fn go_to(&mut self, term: &WeakEntity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(term) = term.upgrade() else { return };
        // the palette that is closing gives the keyboard to the tab in front, not back to the one it came from
        self.palette_return = None;
        if self.live_terms().any(|(_, t)| t == term) {
            self.activate_terminal(&term, window, cx);
            return;
        }
        let me = window.window_handle();
        let windows = cx.global::<crate::handoff::Workspaces>().0.clone();
        for (handle, ws) in windows.into_iter().filter(|(h, _)| *h != me) {
            let Some(ws) = ws.upgrade().filter(|ws| ws.read(cx).live_terms().any(|(_, t)| t == term)) else { continue };
            #[cfg(windows)]
            if ws.read(cx).quake {
                crate::quake::bring(cx);
            }
            let _ = handle.update(cx, |_, window, cx| {
                ws.update(cx, |ws, cx| ws.activate_terminal(&term, window, cx));
                window.activate_window();
            });
            return;
        }
    }

    /// Asks for a name for the active terminal's tab (the palette, with the current name filled in).
    fn rename_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // only the tab in front: with Settings there, `active_terminal` is another tab's
        let front = self.panes.read(cx).active_item().map(|i| i.view().entity_id());
        let Some(t) = self.live_terms().find(|(h, _)| Some(h.entity_id()) == front).map(|(_, t)| t) else { return };
        let current = t.read(cx).name().map(|n| n.to_string()).unwrap_or_default();
        if self.palette.as_ref().is_some_and(|p| p.read(cx).mode() == Mode::Rename) {
            return;
        }
        self.toggle_palette(Mode::Rename, window, cx);
        if let Some(p) = &self.palette {
            p.update(cx, |p, cx| p.set_query(&current, window, cx));
        }
    }

}

/// Keeps a notification for the status bar's bell.
fn note(term: &Entity<TerminalView>, text: &str, icon: IconName, cx: &mut App) {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ").into();
    notices::add(notices::Notice { term: term.downgrade(), text, icon, at: inal_zed::now_secs() }, cx);
}

fn palette_rows(mode: Mode, cx: &App) -> Vec<Row> {
        match mode {
            Mode::Commands => command_rows(cx),
            Mode::Shells => shell_rows(cx),
            // the palette makes its own row from what is typed
            Mode::Rename => Vec::new(),
            Mode::Notifications => {
                let mut rows: Vec<Row> = notices::list(cx)
                    .filter_map(|n| {
                        let tab = n.term.upgrade()?.read(cx).title();
                        let mut r = Row::new(format!("{tab} · {}", n.text), n.icon, Cmd::GoTo(n.term.clone()));
                        r.note = Some(inal_zed::ago(n.at).into());
                        Some(r)
                    })
                    .collect();
                if !rows.is_empty() {
                    rows.push(Row::new(t!("Clear all"), IconName::Eraser, Cmd::ClearNotifications));
                }
                rows
            }
            Mode::Themes => {
                let applied = inal_zed::applied_theme(cx);
                let mut rows = vec![{
                    let mut r = Row::new(t!("rustyfiles' look"), IconName::SunMoon, Cmd::Theme(String::new())).keywords("rustyfiles default none");
                    r.preview = Some(String::new());
                    r.note = applied.is_empty().then(|| t!("current").into());
                    r
                }];
                for e in inal_zed::installed_themes(cx) {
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
                for e in inal_zed::installed_icon_themes(cx) {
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
        self.close_ctx_menu(cx);
        self.open_shell(&id, window, cx);
    }

    fn open_ctx_menu(&mut self, at: Point<Pixels>, target: ContextTarget, cx: &mut Context<Self>) {
        self.close_menu(cx);
        self.close_ctx_menu(cx);
        self.clock.tick(Instant::now());
        let now = self.clock.now();
        let mut appear = Motion::at(MENU_OPEN, 0.);
        appear.set_target(1., now, Theme::get(cx).animate());
        self.ctx_menu = Some(ContextMenu { at, target, appear, closing: false, submenu_open: false });
        cx.notify();
    }

    fn close_ctx_menu(&mut self, cx: &mut Context<Self>) {
        let animate = Theme::get(cx).animate();
        let now = self.clock.now();
        if let Some(m) = &mut self.ctx_menu
            && !m.closing
        {
            m.closing = true;
            let v = m.appear.value(now).clamp(0., 1.);
            m.appear = Motion::at(springs::SNAPPY, v);
            m.appear.set_target(0., now, animate);
            cx.notify();
        }
    }

    fn push_toast(
        &mut self,
        title: impl Into<SharedString>,
        body: impl Into<SharedString>,
        kind: ToastKind,
        target_term: Option<WeakEntity<TerminalView>>,
        open_path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let id = self.add_toast(title, body, kind, target_term, open_path, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(5)).await;
            let _ = this.update(cx, |ws, cx| ws.dismiss_toast(id, cx));
        })
        .detach();
    }

    /// Shows a toast that stays until `dismiss_toast`.
    fn add_toast(
        &mut self,
        title: impl Into<SharedString>,
        body: impl Into<SharedString>,
        kind: ToastKind,
        target_term: Option<WeakEntity<TerminalView>>,
        open_path: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) -> u64 {
        let id = self.next_toast_id;
        self.next_toast_id += 1;
        self.toasts.push(Toast {
            id,
            title: title.into(),
            body: body.into(),
            kind,
            target_term,
            open_path,
        });
        if self.toasts.len() > 3
            && let Some(oldest) = self.toasts.iter().position(|t| Some(t.id) != self.settings_toast)
        {
            self.toasts.remove(oldest);
        }
        cx.notify();
        id
    }

    /// Tells a mistake in settings.toml for as long as it is there: nothing the file says is used, and after a start
    /// that means every setting is at its default.
    fn sync_settings_error(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.settings_toast.take() {
            self.dismiss_toast(id, cx);
        }
        if let Some(mistake) = cx.global::<SettingsError>().0.clone() {
            let file = inal_ui::paths::settings_file();
            let id = self.add_toast(t!("settings.toml can't be read"), mistake, ToastKind::Error, None, Some(file), cx);
            self.settings_toast = Some(id);
        }
    }

    fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        let before = self.toasts.len();
        self.toasts.retain(|t| t.id != id);
        if self.toasts.len() != before {
            cx.notify();
        }
    }

    fn activate_terminal(&mut self, term: &Entity<TerminalView>, window: &mut Window, cx: &mut Context<Self>) {
        let host_id = self
            .live_terms()
            .find(|(_, t)| t == term)
            .map(|(h, _)| h.entity_id());
        if let Some(id) = host_id {
            self.activate_view(id, window, cx);
        }
    }

    /// Finds the `TerminalView` for a pane tab item, if that tab hosts a terminal.
    fn terminal_for_item(&self, pane: PaneId, item: ItemId, cx: &App) -> Option<Entity<TerminalView>> {
        let view_id = self
            .panes
            .read(cx)
            .pane_items(pane)
            .into_iter()
            .find(|(id, _)| *id == item)
            .map(|(_, p)| p.view().entity_id())?;
        self.live_terms().find(|(h, _)| h.entity_id() == view_id).map(|(_, t)| t)
    }

    fn render_ctx_menu(&mut self, now: f64, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.ctx_menu.as_ref()?;
        let v = menu.appear.value(now);
        if menu.closing && (v <= 0.02 || !menu.appear.running(now)) {
            self.ctx_menu = None;
            return None;
        }
        if menu.appear.running(now) {
            window.request_animation_frame();
        }
        let at = menu.at;
        let submenu_open = menu.submenu_open;
        let p = *Theme::get(cx).palette();
        let fade = v.clamp(0., 1.);

        type SubmenuItem = (WindowSummary, Rc<MenuAction>);

        enum Entry {
            Sep,
            ColorRow(WeakEntity<TerminalView>),
            Item {
                id: ElementId,
                label: SharedString,
                icon: IconName,
                keys: Option<String>,
                enabled: bool,
                danger: bool,
                run: Rc<MenuAction>,
            },
            Submenu {
                id: ElementId,
                label: SharedString,
                icon: IconName,
                items: Vec<SubmenuItem>,
            },
        }

        fn item(
            id: impl Into<ElementId>,
            label: impl Into<SharedString>,
            ic: IconName,
            keys: Option<String>,
            enabled: bool,
            danger: bool,
            f: impl Fn(&mut Workspace, &mut Window, &mut Context<Workspace>) + 'static,
        ) -> Entry {
            Entry::Item { id: id.into(), label: label.into(), icon: ic, keys, enabled, danger, run: Rc::new(f) }
        }

        let entries: Vec<Entry> = match &menu.target {
            ContextTarget::Terminal(weak) => {
                let weak = weak.clone();
                let has_sel = weak.upgrade().is_some_and(|t| t.read(cx).has_selection());
                let w_copy = weak.clone();
                let w_paste = weak.clone();
                let w_sel = weak.clone();
                let w_find = weak.clone();
                let w_clear = weak.clone();
                let w_restart = weak.clone();
                vec![
                    item("ctx-copy", t!("Copy"), names::COPY, keys::hint_for("copy", cx), has_sel, false, move |_, _, cx| {
                        if let Some(t) = w_copy.upgrade() {
                            t.update(cx, |t, cx| {
                                t.copy(cx);
                            });
                        }
                    }),
                    item("ctx-paste", t!("Paste"), names::PASTE, keys::hint_for("paste", cx), true, false, move |_, _, cx| {
                        if let Some(t) = w_paste.upgrade() {
                            t.update(cx, |t, cx| t.paste_clipboard(cx));
                        }
                    }),
                    item("ctx-select-all", t!("Select all"), IconName::TextCursorInput, None, true, false, move |_, _, cx| {
                        if let Some(t) = w_sel.upgrade() {
                            t.update(cx, |t, cx| t.select_all(cx));
                        }
                    }),
                    Entry::Sep,
                    item("ctx-find", t!("Find in terminal"), names::SEARCH, keys::hint_for("find", cx), true, false, move |_, _, cx| {
                        if let Some(t) = w_find.upgrade() {
                            t.update(cx, |t, cx| t.toggle_find(cx));
                        }
                    }),
                    item("ctx-clear", t!("Clear terminal"), IconName::Eraser, None, true, false, move |_, _, cx| {
                        if let Some(t) = w_clear.upgrade() {
                            t.update(cx, |t, cx| t.clear(cx));
                        }
                    }),
                    Entry::Sep,
                    item("ctx-split-right", t!("Split right"), names::SPLIT_RIGHT, keys::hint_for("split_right", cx), true, false, |ws, window, cx| {
                        ws.split(SplitDirection::Right, window, cx);
                    }),
                    item("ctx-split-down", t!("Split down"), names::SPLIT_DOWN, keys::hint_for("split_down", cx), true, false, |ws, window, cx| {
                        ws.split(SplitDirection::Down, window, cx);
                    }),
                    item("ctx-restart", t!("Restart shell"), IconName::RotateCcw, None, true, false, move |_, _, cx| {
                        if let Some(t) = w_restart.upgrade() {
                            t.update(cx, |t, cx| t.restart(cx));
                        }
                    }),
                ]
            }
            ContextTarget::Tab { pane, item: tab_item } => {
                let (pane, tab_item) = (*pane, *tab_item);
                let term = self.terminal_for_item(pane, tab_item, cx);
                let is_term = term.is_some();
                let pane_items = self.panes.read(cx).pane_items(pane);
                let tab_count = pane_items.len();
                let pos = pane_items.iter().position(|(id, _)| *id == tab_item);
                let has_right = pos.is_some_and(|i| i + 1 < tab_count);
                let has_others = tab_count > 1;
                let dup_shell = term.as_ref().and_then(|t| t.read(cx).shell().cloned());
                let dup_cwd = term.as_ref().and_then(|t| t.read(cx).cwd());
                let weak_term = term.as_ref().map(|t| t.downgrade());
                let mut list = vec![
                    item("ctx-tab-new", t!("New tab"), names::NEW_TERMINAL, keys::hint_for("new_tab", cx), true, false, move |ws, window, cx| {
                        ws.panes.update(cx, |p, cx| p.activate_pane(pane, window, cx));
                        ws.open_terminal(None, None, window, cx);
                    }),
                ];
                if is_term {
                    list.push(item("ctx-tab-dup", t!("Duplicate tab"), IconName::Copy, None, true, false, move |ws, window, cx| {
                        ws.panes.update(cx, |p, cx| p.activate_pane(pane, window, cx));
                        ws.open_terminal(dup_shell.clone(), dup_cwd.clone(), window, cx);
                    }));
                    if let Some(wt_col) = weak_term.clone() {
                        list.push(item("ctx-tab-rename", t!("Rename tab…"), IconName::TextCursorInput, None, true, false, move |ws, window, cx| {
                            ws.panes.update(cx, |p, cx| p.select_tab(pane, tab_item, window, cx));
                            // after select_tab's own deferred focus, which would take the keys from the name field
                            cx.defer_in(window, |ws, window, cx| ws.rename_tab(window, cx));
                        }));
                        list.push(Entry::ColorRow(wt_col));
                    }
                }
                list.push(Entry::Sep);
                list.push(item("ctx-tab-split-r", t!("Split right"), names::SPLIT_RIGHT, keys::hint_for("split_right", cx), true, false, move |ws, window, cx| {
                    ws.panes.update(cx, |p, cx| p.activate_pane(pane, window, cx));
                    ws.split(SplitDirection::Right, window, cx);
                }));
                list.push(item("ctx-tab-split-d", t!("Split down"), names::SPLIT_DOWN, keys::hint_for("split_down", cx), true, false, move |ws, window, cx| {
                    ws.panes.update(cx, |p, cx| p.activate_pane(pane, window, cx));
                    ws.split(SplitDirection::Down, window, cx);
                }));
                if let Some(wt) = weak_term {
                    list.push(item("ctx-tab-restart", t!("Restart shell"), IconName::RotateCcw, None, true, false, move |_, _, cx| {
                        if let Some(t) = wt.upgrade() {
                            t.update(cx, |t, cx| t.restart(cx));
                        }
                    }));
                }
                let total_tabs = self.panes.read(cx).total_tabs();
                let others = self.other_windows(window, cx);
                list.push(Entry::Sep);
                list.push(item("ctx-tab-move-new", t!("Move tab to new window"), IconName::AppWindow, keys::hint_for("move_tab_new_window", cx), total_tabs > 1, false, move |ws, window, cx| {
                    ws.move_tab_to_new_window(pane, tab_item, window, cx);
                }));
                if others.len() == 1 {
                    let (target_handle, target_ws, _) = others.into_iter().next().unwrap();
                    list.push(item("ctx-tab-move-other", t!("Move tab to other window"), IconName::AppWindow, keys::hint_for("move_tab_other_window", cx), true, false, move |ws, window, cx| {
                        ws.move_tab_to_window(pane, tab_item, target_handle, target_ws.clone(), window, cx);
                    }));
                } else if others.len() > 1 {
                    let sub_items = others
                        .into_iter()
                        .map(|(target_handle, target_ws, summary)| {
                            let run: Rc<MenuAction> = Rc::new(move |ws, window, cx| {
                                ws.move_tab_to_window(pane, tab_item, target_handle, target_ws.clone(), window, cx);
                            });
                            (summary, run)
                        })
                        .collect();
                    list.push(Entry::Submenu {
                        id: "ctx-tab-move-sub".into(),
                        label: t!("Move tab to other window").into(),
                        icon: IconName::AppWindow,
                        items: sub_items,
                    });
                }
                list.push(Entry::Sep);
                list.push(item("ctx-tab-close", t!("Close tab"), names::CLOSE, keys::hint_for("close_tab", cx), true, true, move |ws, window, cx| {
                    ws.panes.update(cx, |p, cx| p.close_item(pane, tab_item, false, window, cx));
                }));
                list.push(item("ctx-tab-close-others", t!("Close other tabs"), IconName::X, None, has_others, false, move |ws, window, cx| {
                    ws.panes.update(cx, |p, cx| p.close_other_items(pane, tab_item, window, cx));
                }));
                list.push(item("ctx-tab-close-right", t!("Close tabs to the right"), IconName::ArrowRight, None, has_right, false, move |ws, window, cx| {
                    ws.panes.update(cx, |p, cx| p.close_items_right_of(pane, tab_item, window, cx));
                }));
                list
            }
        };

        let est_h: f32 = 10.
            + entries
                .iter()
                .map(|e| match e {
                    Entry::Sep => 9.,
                    Entry::ColorRow(_) => 32.,
                    Entry::Item { .. } | Entry::Submenu { .. } => 30.,
                })
                .sum::<f32>();

        let mut rows = div().flex().flex_col().p(px(5.));
        let mut cur_y: f32 = 5.;
        let mut submenu_state: Option<(f32, Vec<SubmenuItem>)> = None;
        for entry in entries {
            match entry {
                Entry::Sep => {
                    rows = rows.child(div().h(px(1.)).my(px(4.)).mx(px(6.)).bg(p.divider));
                    cur_y += 9.;
                }
                Entry::ColorRow(wt) => {
                    let cur = wt.upgrade().and_then(|t| t.read(cx).tab_color());
                    let mut swatches = div().h(px(32.)).px(px(9.)).flex().items_center().gap(px(7.));
                    for (ci, hex) in TAB_COLORS.into_iter().enumerate() {
                        let col: Hsla = rgb(hex).into();
                        let active = cur.is_some_and(|c| (c.h - col.h).abs() < 0.02);
                        let wt = wt.clone();
                        swatches = swatches.child(
                            div()
                                .id(("ctx-tab-col", ci))
                                .size(px(16.))
                                .rounded_full()
                                .bg(col)
                                .border_2()
                                .border_color(if active { p.text } else { Hsla::transparent_black() })
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.85))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.close_ctx_menu(cx);
                                    if let Some(t) = wt.upgrade() {
                                        t.update(cx, |t, cx| t.set_tab_color(Some(col), cx));
                                        this.save_soon(cx);
                                    }
                                })),
                        );
                    }
                    let wt_clear = wt.clone();
                    swatches = swatches.child(
                        div()
                            .id("ctx-tab-col-clear")
                            .ml_auto()
                            .size(px(18.))
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .tooltip(|window, cx| inal_ui::widgets::tooltip(t!("Clear colour").into(), None, window, cx))
                            .child(icon(IconName::X, px(11.), p.text_tertiary))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_ctx_menu(cx);
                                if let Some(t) = wt_clear.upgrade() {
                                    t.update(cx, |t, cx| t.set_tab_color(None, cx));
                                    this.save_soon(cx);
                                }
                            })),
                    );
                    rows = rows.child(swatches);
                    cur_y += 32.;
                }
                Entry::Item { id, label, icon: ic, keys: k, enabled, danger, run } => {
                    let fg = if !enabled {
                        p.text_tertiary
                    } else if danger {
                        p.danger
                    } else {
                        p.text
                    };
                    let ic_col = if !enabled {
                        p.text_tertiary
                    } else if danger {
                        p.danger
                    } else {
                        p.text_secondary
                    };
                    rows = rows.child(
                        div()
                            .id(id)
                            .h(px(30.))
                            .px(px(9.))
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .rounded(px(7.))
                            .text_xs()
                            .text_color(fg)
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                if *hovered
                                    && let Some(m) = &mut this.ctx_menu
                                    && m.submenu_open
                                {
                                    m.submenu_open = false;
                                    cx.notify();
                                }
                            }))
                            .when(!enabled, |d| d.opacity(0.5))
                            .when(enabled, |d| {
                                d.cursor_pointer()
                                    .hover(move |s| s.bg(p.hover))
                                    .active(move |s| s.bg(p.pressed))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.close_ctx_menu(cx);
                                        run(this, window, cx);
                                    }))
                            })
                            .child(icon(ic, px(13.), ic_col))
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .when_some(k, |d, k| {
                                d.child(div().flex_none().text_color(p.text_tertiary).child(inal_ui::widgets::kbd_hint(&k)))
                            }),
                    );
                    cur_y += 30.;
                }
                Entry::Submenu { id, label, icon: ic, items } => {
                    if submenu_open {
                        submenu_state = Some((cur_y, items));
                    }
                    rows = rows.child(
                        div()
                            .id(id)
                            .h(px(30.))
                            .px(px(9.))
                            .flex()
                            .items_center()
                            .gap(px(9.))
                            .rounded(px(7.))
                            .text_xs()
                            .text_color(p.text)
                            .cursor_pointer()
                            .when(submenu_open, |d| d.bg(p.hover))
                            .hover(move |s| s.bg(p.hover))
                            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                                if *hovered
                                    && let Some(m) = &mut this.ctx_menu
                                    && !m.submenu_open
                                {
                                    m.submenu_open = true;
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(m) = &mut this.ctx_menu {
                                    // hovering the row has opened it already: a click must not close it again
                                    m.submenu_open = true;
                                    cx.notify();
                                }
                            }))
                            .child(icon(ic, px(13.), p.text_secondary))
                            .child(div().flex_1().min_w_0().truncate().child(label))
                            .child(icon(IconName::ChevronRight, px(12.), p.text_tertiary)),
                    );
                    cur_y += 30.;
                }
            }
        }

        let viewport = window.viewport_size();
        let vw = f32::from(viewport.width);
        let vh = f32::from(viewport.height);
        let x = f32::from(at.x).min((vw - CTX_MENU_W - 8.).max(8.)).max(8.);
        let y = f32::from(at.y).min((vh - est_h - 8.).max(8.)).max(8.) - (1. - v) * 6.;
        let shadow = BoxShadow {
            color: Hsla { a: 0.3 * fade, ..gpui_kit::black() },
            offset: point(px(0.), px(12.)),
            blur_radius: px(32.),
            spread_radius: px(-6.),
            inset: false,
        };
        let sub_shadow = BoxShadow {
            color: Hsla { a: 0.3 * fade, ..gpui_kit::black() },
            offset: point(px(0.), px(12.)),
            blur_radius: px(32.),
            spread_radius: px(-6.),
            inset: false,
        };
        let panel = div()
            .absolute()
            .left(px(x))
            .top(px(y))
            .w(px(CTX_MENU_W))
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
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
            // a window lower than the menu: it scrolls
            .id("ctx-menu-panel")
            .max_h(px((vh - 16.).max(0.)))
            .overflow_y_scroll()
            .child(rows);
        let sub_panel = submenu_state.map(|(sub_y, items)| {
            const SUB_W: f32 = 264.;
            const SUB_ROW_H: f32 = 42.;
            let sub_h = 10. + items.len() as f32 * SUB_ROW_H;
            let sub_x = if x + CTX_MENU_W + 4. + SUB_W <= vw - 8. {
                x + CTX_MENU_W + 4.
            } else {
                (x - SUB_W - 4.).max(8.)
            };
            let sub_y_abs = (y + sub_y - 5.).min((vh - sub_h - 8.).max(8.)).max(8.);
            let mut sub_rows = div().flex().flex_col().p(px(5.));
            for (idx, (summary, run)) in items.into_iter().enumerate() {
                sub_rows = sub_rows.child(
                    div()
                        .id(("ctx-tab-move-win", idx))
                        .h(px(SUB_ROW_H))
                        .px(px(9.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .rounded(px(7.))
                        .text_color(p.text)
                        .cursor_pointer()
                        .hover(move |s| s.bg(p.hover))
                        .active(move |s| s.bg(p.pressed))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.close_ctx_menu(cx);
                            run(this, window, cx);
                        }))
                        .child(
                            div()
                                .flex_none()
                                .px(px(5.))
                                .py(px(2.))
                                .rounded(px(4.))
                                .bg(p.hover)
                                .text_size(px(10.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(p.text_secondary)
                                .child(format!("#{}", summary.index)),
                        )
                        .when_some(summary.color, |d, c| {
                            d.child(div().flex_none().size(px(7.)).rounded_full().bg(c))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(div().flex_1().min_w_0().truncate().text_xs().text_color(p.text).child(summary.title))
                                        .when(summary.tabs > 1, |d| {
                                            d.child(
                                                div()
                                                    .flex_none()
                                                    .text_size(px(10.))
                                                    .text_color(p.text_tertiary)
                                                    .child(format!("{}", summary.tabs)),
                                            )
                                        }),
                                )
                                .when(!summary.subtitle.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .truncate()
                                            .text_size(px(10.5))
                                            .text_color(p.text_tertiary)
                                            .child(summary.subtitle),
                                    )
                                }),
                        ),
                );
            }
            div()
                .absolute()
                .left(px(sub_x))
                .top(px(sub_y_abs))
                .w(px(SUB_W))
                .opacity(fade)
                .flex()
                .flex_col()
                .rounded(px(11.))
                .bg(p.card_bg)
                .border_1()
                .border_color(p.border)
                .shadow(vec![sub_shadow])
                .text_color(p.text)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
                .child(sub_rows)
        });
        Some(
            div()
                .id("ctx-menu-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close_ctx_menu(cx)))
                .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.close_ctx_menu(cx)))
                .child(panel)
                .when_some(sub_panel, |d, sp| d.child(sp))
                .into_any_element(),
        )
    }

    fn render_toasts(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if self.toasts.is_empty() {
            return None;
        }
        let p = *Theme::get(cx).palette();
        let shadow = BoxShadow {
            color: Hsla { a: 0.28, ..gpui_kit::black() },
            offset: point(px(0.), px(10.)),
            blur_radius: px(28.),
            spread_radius: px(-6.),
            inset: false,
        };
        let mut stack = div()
            .absolute()
            .right(px(14.))
            .bottom(px(STATUS_HEIGHT + 12.))
            .flex()
            .flex_col()
            .gap(px(8.))
            .w(px(320.));
        for toast in &self.toasts {
            let id = toast.id;
            let dot_color = match toast.kind {
                ToastKind::Info => p.accent,
                ToastKind::Success => Hsla { h: 145.0 / 360.0, s: 0.55, l: 0.52, a: 1.0 },
                ToastKind::Error => p.danger,
            };
            let target_term = toast.target_term.clone();
            let open_path = toast.open_path.clone();
            let clickable = target_term.is_some() || open_path.is_some();
            stack = stack.child(
                div()
                    .id(("toast", id as usize))
                    .occlude()
                    .px(px(12.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .bg(p.card_bg)
                    .border_1()
                    .border_color(p.border)
                    .shadow(vec![shadow.clone()])
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .when(clickable, |d| {
                        d.cursor_pointer().hover(|s| s.border_color(p.accent)).on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(ref p) = open_path {
                                cx.open_with_system(p);
                            } else if let Some(t) = target_term.as_ref().and_then(|w| w.upgrade()) {
                                this.activate_terminal(&t, window, cx);
                            }
                            if this.settings_toast != Some(id) {
                                this.dismiss_toast(id, cx);
                            }
                        }))
                    })
                    .child(div().mt(px(5.)).size(px(7.)).flex_none().rounded_full().bg(dot_color))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text).truncate().child(toast.title.clone()))
                            .when(!toast.body.is_empty(), |d| {
                                d.child(div().text_xs().text_color(p.text_secondary).truncate().child(toast.body.clone()))
                            }),
                    )
                    .child(
                        div()
                            .id(("toast-close", id as usize))
                            .size(px(20.))
                            .flex_none()
                            .rounded(px(5.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .child(icon(IconName::X, px(11.), p.text_tertiary))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| this.dismiss_toast(id, cx))),
                    ),
            );
        }
        Some(stack.into_any_element())
    }

    /// Gives the keyboard to the question about a busy tab, once the focus a closing tab hands on has settled.
    fn focus_close_question(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.defer_in(window, |this, window, cx| {
            if !this.pending_close.is_empty() {
                this.focus_handle.focus(window, cx);
            }
        });
    }

    /// Closes the tab asked about; the next question, if any, takes its place.
    fn confirm_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pending_close.is_empty() {
            return;
        }
        let PendingClose { pane, item, .. } = self.pending_close.remove(0);
        self.panes.update(cx, |p, cx| p.close_item(pane, item, true, window, cx));
        self.focus_close_question(window, cx);
        cx.notify();
    }

    /// Keeps the tab asked about, and the ones still to be asked about.
    fn cancel_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_close.clear();
        self.focus_terminal(window, cx);
        cx.notify();
    }

    fn render_close_confirm(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let label = self.pending_close.first()?.label.clone();
        let p = *Theme::get(cx).palette();
        let shadow = BoxShadow {
            color: Hsla { a: 0.35, ..gpui_kit::black() },
            offset: point(px(0.), px(16.)),
            blur_radius: px(42.),
            spread_radius: px(-8.),
            inset: false,
        };
        let msg = inal_ui::i18n::fill(t!("\"{name}\" is still running. Close this tab anyway?"), &[("name", &label)]);
        Some(
            div()
                .id("close-confirm-scrim")
                .absolute()
                .inset_0()
                .occlude()
                .bg(Hsla { a: 0.28, ..gpui_kit::black() })
                .flex()
                .items_center()
                .justify_center()
                .on_mouse_down(MouseButton::Left, cx.listener(|this, _, window, cx| this.cancel_close(window, cx)))
                .child(
                    div()
                        .w(px(360.))
                        .p(px(18.))
                        .rounded(px(12.))
                        .bg(p.card_bg)
                        .border_1()
                        .border_color(p.border)
                        .shadow(vec![shadow])
                        .flex()
                        .flex_col()
                        .gap(px(14.))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t!("Close running tab?")))
                        .child(div().text_xs().text_color(p.text_secondary).child(msg))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .id("close-confirm-cancel")
                                        .px(px(12.))
                                        .py(px(6.))
                                        .rounded(px(7.))
                                        .bg(p.content_bg)
                                        .border_1()
                                        .border_color(p.border)
                                        .text_xs()
                                        .text_color(p.text)
                                        .cursor_pointer()
                                        .hover(|s| s.bg(p.hover))
                                        .child(t!("Cancel"))
                                        .on_click(cx.listener(|this, _, window, cx| this.cancel_close(window, cx))),
                                )
                                .child({
                                    let danger_bg: Hsla = if p.dark { rgb(0xC42B1C).into() } else { p.danger };
                                    let danger_hover: Hsla = if p.dark { rgb(0xD13438).into() } else { Hsla { a: 0.9, ..p.danger } };
                                    div()
                                        .id("close-confirm-ok")
                                        .px(px(12.))
                                        .py(px(6.))
                                        .rounded(px(7.))
                                        .bg(danger_bg)
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(gpui_kit::white())
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(danger_hover))
                                        .child(t!("Close tab"))
                                        .on_click(cx.listener(|this, _, window, cx| this.confirm_close(window, cx)))
                                }),
                        ),
                )
                .into_any_element(),
        )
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
            // the glass looks as it does in rustyfiles (its Settings › HyperGlass)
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

    fn render_title_bar(&mut self, now: f64, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx);
        let (p, animate) = (*theme.palette(), theme.animate());
        let term = self.active_terminal(cx);
        let cwd = term.as_ref().and_then(|t| t.read(cx).cwd());
        let shell = term.as_ref().and_then(|t| t.read(cx).shell().cloned());
        let sidebar_open = self.state.sidebar_open;
        // the logo's mark turns a whole turn on a bouncy spring as the tree opens, and back as it closes
        self.logo_turn.set_target(if sidebar_open { 1. } else { 0. }, now, animate);
        let logo_turn = self.logo_turn.value(now);
        if self.logo_turn.running(now) {
            window.request_animation_frame();
        }

        // the chevron turns half a turn while the menu is open
        let open = self.menu.as_ref().is_some_and(|m| !m.closing);
        self.chevron_turn.set_target(if open { 1. } else { 0. }, now, animate);
        let turn = self.chevron_turn.value(now);
        if self.chevron_turn.running(now) {
            window.request_animation_frame();
        }

        let default_name: SharedString = {
            let id = shells::default_id(cx);
            shells::list(cx).iter().find(|s| s.id == id).map(|s| s.name.clone()).unwrap_or_else(|| t!("Terminal").to_string()).into()
        };
        // gpui-kit's title bar never shrinks what it is given, so a narrow window would push the caption buttons out of
        // sight: the bar gets exactly the room left of them, and drops what matters least as the window narrows.
        let bar_w = (f32::from(window.viewport_size().width) - TITLE_LEFT_PAD - CAPTION_BUTTONS_W).max(0.);
        let bounds_slot = self.chevron_bounds.clone();
        let split_button = div()
            .flex()
            .items_center()
            .h(px(26.))
            .rounded(px(7.))
            .border_1()
            .border_color(p.divider)
            .bg(p.tile_bg)
            .child(
                div()
                    .id("new-tab")
                    // (a hitbox of its own: otherwise the title bar's drag area takes the click)
                    .occlude()
                    .h_full()
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .rounded_l(px(7.))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .active(|s| s.bg(p.pressed))
                    .child(icon(names::NEW_TERMINAL, px(14.), p.text))
                    .when(bar_w >= 760., |d| d.child(div().text_xs().text_color(p.text_secondary).child(default_name.clone())))
                    .tooltip(move |window, cx| {
                        inal_ui::widgets::tooltip(
                            format!("{} · {}", t!("New tab"), default_name).into(),
                            keys::hint_for("new_tab", cx).map(SharedString::from),
                            window,
                            cx,
                        )
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.open_terminal(None, None, window, cx))),
            )
            .child(div().w(px(1.)).h(px(14.)).bg(p.divider))
            .child(
                div()
                    .id("new-tab-menu")
                    // (a hitbox of its own: otherwise the title bar's drag area takes the click)
                    .occlude()
                    .h_full()
                    .w(px(22.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_r(px(7.))
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover))
                    .active(|s| s.bg(p.pressed))
                    .child(canvas(move |b, _, _| bounds_slot.set(Some(b)), |_, _, _, _| {}).absolute().size_full())
                    .child(
                        svg()
                            .path(IconName::ChevronDown.path())
                            .size(px(12.))
                            .text_color(if open { p.accent } else { p.text_secondary })
                            .with_transformation(Transformation::rotate(radians(std::f32::consts::PI * turn))),
                    )
                    .tooltip(|window, cx| inal_ui::widgets::tooltip(t!("Open a shell").into(), None, window, cx))
                    .on_click(cx.listener(|this, _, _, cx| {
                        let at = this.chevron_bounds.get().map(|b| b.bottom_right() - point(px(MENU_W), px(-6.))).unwrap_or(point(px(200.), px(40.)));
                        this.open_menu(at, cx);
                    })),
            );

        TitleBar::new().bg(p.titlebar_bg).border_color(Hsla { a: 0.0, ..p.divider }).child(
            div()
                .flex()
                .flex_none()
                .w(px(bar_w))
                .min_w_0()
                .overflow_hidden()
                .h_full()
                .items_center()
                .justify_between()
                .gap(px(if bar_w < 520. { 6. } else { 12. }))
                .pr(px(8.))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            // the logo's mark is the file tree's button (Ctrl+Shift+B); the wordmark stays part of the drag area
                            div()
                                .id("logo")
                                .occlude()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_center()
                                .size(px(28.))
                                .rounded(px(7.))
                                .cursor_pointer()
                                .when(sidebar_open, |d| d.bg(Hsla { a: 0.14, ..p.accent }))
                                .hover(move |s| s.bg(p.hover))
                                .active(move |s| s.bg(p.pressed))
                                .tooltip(|window, cx| {
                                    inal_ui::widgets::tooltip(
                                        t!("Show or hide the file tree").into(),
                                        keys::hint_for("toggle_sidebar", cx).map(SharedString::from),
                                        window,
                                        cx,
                                    )
                                })
                                .on_click(cx.listener(|this, _, window, cx| this.toggle_sidebar(window, cx)))
                                .child(
                                    svg()
                                        .path(LOGO_ICON)
                                        .w(px(15.))
                                        .h(px(16.5))
                                        .flex_none()
                                        .text_color(if sidebar_open { p.accent } else { p.text })
                                        .with_transformation(Transformation::rotate(radians(
                                            logo_turn * std::f32::consts::TAU,
                                        ))),
                                ),
                        )
                        // the wordmark's viewBox is 4010 x 780 font units: 12 px high
                        .when(bar_w >= 560., |d| d.child(svg().path(LOGO_WORDMARK).w(px(61.7)).h(px(12.)).flex_none().text_color(p.text))),
                )
                .child(self.breadcrumb(cwd.as_deref(), shell.as_ref(), cx))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap(px(2.))
                        .child(split_button)
                        .child(div().w(px(6.)))
                        .when(bar_w >= 440., |d| d.child(
                            icon_button("split-right", names::SPLIT_RIGHT)
                                .tooltip(t!("Split right"))
                                .maybe_keys(keys::hint_for("split_right", cx))
                                .on_click(cx.listener(|this, _, window, cx| this.split(SplitDirection::Right, window, cx))),
                        ))
                        .when(bar_w >= 440., |d| d.child(
                            icon_button("split-down", names::SPLIT_DOWN)
                                .tooltip(t!("Split down"))
                                .maybe_keys(keys::hint_for("split_down", cx))
                                .on_click(cx.listener(|this, _, window, cx| this.split(SplitDirection::Down, window, cx))),
                        ))
                        .when(bar_w >= 360., |d| d.child(
                            icon_button("palette", names::PALETTE)
                                .tooltip(t!("Command palette"))
                                .maybe_keys(keys::hint_for("command_palette", cx))
                                .on_click(cx.listener(|this, _, window, cx| this.toggle_palette(Mode::Commands, window, cx))),
                        ))
                        .child(
                            icon_button("settings", names::SETTINGS)
                                .tooltip(t!("Settings"))
                                .maybe_keys(keys::hint_for("open_settings", cx))
                                .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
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
                            this.state.sidebar_open = true;
                            this.tree.update(cx, |t, cx| t.set_shown(true, cx));
                            this.store();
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
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let term = self.active_terminal(cx);
        let t = term.as_ref().map(|t| t.read(cx));
        let shell = t.and_then(|t| t.shell());
        let shell_icon = shell.map(shells::icon_of).unwrap_or(names::TERMINAL);
        let shell_name: SharedString = shell.map(|s| s.name.clone()).unwrap_or_else(|| t!("Terminal").to_string()).into();
        let cwd: SharedString = t.and_then(|t| t.cwd()).map(|p| p.display().to_string()).unwrap_or_default().into();
        let grid: Option<SharedString> = t.and_then(|t| t.grid_size()).map(|(c, r)| format!("{c}×{r}").into());
        let exit_code: Option<i32> = t.and_then(|t| t.last_exit_code());
        let exited = t.is_some_and(|t| t.exited().is_some());
        let theme_name: SharedString = {
            let n = inal_zed::applied_theme(cx);
            if n.is_empty() { "rustyfiles".into() } else { n }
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
        let unseen = notices::list(cx).count();
        let dot = || div().size(px(3.)).rounded_full().bg(p.text_tertiary).opacity(0.6);
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_between()
            .h(px(STATUS_HEIGHT))
            .px(px(12.))
            .gap(px(12.))
            .text_size(px(11.))
            .text_color(p.text_tertiary)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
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
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap(px(8.))
                    .when(unseen > 0, |d| {
                        d.child(
                            div()
                                .id("notifications")
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .h(px(18.))
                                .px(px(5.))
                                .rounded(px(4.))
                                .text_color(p.text)
                                .cursor_pointer()
                                .hover(|s| s.bg(p.hover))
                                .child(icon(IconName::Bell, px(11.), p.accent))
                                .child(unseen.to_string())
                                .tooltip(|window, cx| inal_ui::widgets::tooltip(t!("Notifications").into(), None, window, cx))
                                .on_click(cx.listener(|this, _, window, cx| this.toggle_palette(Mode::Notifications, window, cx))),
                        )
                    })
                    .when_some(exit_code, |d, code| {
                        let ok = code == 0;
                        let col = if ok { Hsla { h: 145.0 / 360.0, s: 0.55, l: 0.52, a: 1.0 } } else { p.danger };
                        let txt = if ok { "✓ 0".to_string() } else { format!("✗ {code}") };
                        let tip = match code {
                            0 => t!("Last command succeeded (exit code 0)").to_string(),
                            127 => t!("Last command exit code: 127 (command not found)").to_string(),
                            126 => t!("Last command exit code: 126 (permission denied / not executable)").to_string(),
                            130 => t!("Last command exit code: 130 (interrupted with Ctrl+C)").to_string(),
                            _ => inal_ui::i18n::fill(t!("Last command exit code: {code}"), &[("code", &code.to_string())]),
                        };
                        d.child(
                            div()
                                .id("status-exit-code")
                                .px(px(5.))
                                .rounded(px(4.))
                                .bg(Hsla { a: 0.14, ..col })
                                .text_color(col)
                                .tooltip(move |window, cx| inal_ui::widgets::tooltip(tip.clone().into(), None, window, cx))
                                .child(txt),
                        )
                    })
                    .when_some(crate::update::pending_version(), |d, v| {
                        d.child(
                            div()
                                .id("update-ready")
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .h(px(18.))
                                .px(px(7.))
                                .rounded(px(5.))
                                .bg(Hsla { a: 0.16, ..p.accent })
                                .text_color(p.text)
                                .cursor_pointer()
                                .hover(|s| s.bg(Hsla { a: 0.26, ..p.accent }))
                                .child(icon(IconName::CircleArrowUp, px(11.), p.accent))
                                .child(inal_ui::i18n::fill(t!("Restart to update to {version}"), &[("version", &v)]))
                                .tooltip(|window, cx| inal_ui::widgets::tooltip(t!("Running programs keep running").into(), None, window, cx))
                                .on_click(|_, window, cx| window.dispatch_action(Box::new(keys::RestartToUpdate), cx)),
                        )
                        .child(dot())
                    })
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
        // kept inside the window, and scrolled where it is lower than the menu: title 30, rows 32 each, footer 43
        let vh = f32::from(viewport.height);
        let est_h = 30. + 10. + list.len().max(1) as f32 * 32. + 43.;
        let y = f32::from(at.y).min((vh - est_h - 8.).max(8.)) - (1. - v) * 8.;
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
            .id("shell-menu-panel")
            .max_h(px((vh - 16.).max(0.)))
            .overflow_y_scroll()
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

fn make_terminal(opts: SpawnOptions, window: &mut Window, cx: &mut App) -> (Box<dyn PaneItem>, Made) {
    let term = cx.new(|cx| TerminalView::new(opts, window, cx));
    let host = cx.new(|_| TermHost { term: term.clone() });
    (Box::new(TerminalItem { host: host.clone() }), Made::Term(host, term))
}

fn make_settings(window: &mut Window, cx: &mut App) -> (Box<dyn PaneItem>, Made) {
    let view = cx.new(|cx| SettingsPage::new(window, cx));
    let item = PageItem { view: view.clone(), title: "Settings", icon: names::SETTINGS.path(), key: "settings" };
    (Box::new(item), Made::Settings(view))
}

fn make_extensions(window: &mut Window, cx: &mut App) -> (Box<dyn PaneItem>, Made) {
    let view = cx.new(|cx| ExtensionsPage::new(window, cx));
    let item = PageItem { view: view.clone(), title: "Extensions", icon: names::EXTENSIONS.path(), key: "extensions" };
    (Box::new(item), Made::Extensions(view))
}

/// A folder on a network share other than WSL's. Looking at it waits for the server: a saved tab in one that cannot
/// be reached held the window for seconds at every start, so such a tab starts in the home folder.
fn on_another_computer(path: &Path) -> bool {
    let s = path.as_os_str().to_string_lossy().replace('/', "\\");
    let Some(mut rest) = s.strip_prefix("\\\\") else { return false };
    // `\\?\C:\x` is a local path written long; `\\?\UNC\server\share` a network one
    if let Some(long) = rest.strip_prefix("?\\").or_else(|| rest.strip_prefix(".\\")) {
        let Some(unc) = long.get(..4).filter(|p| p.eq_ignore_ascii_case("UNC\\")).map(|_| &long[4..]) else { return false };
        rest = unc;
    }
    let host = rest.split('\\').next().unwrap_or("").to_ascii_lowercase();
    host != "wsl.localhost" && host != "wsl$"
}

/// An item from a saved layout. A terminal whose folder is gone starts in the home folder.
fn make_saved(key: &str, made: &Rc<std::cell::RefCell<Vec<Made>>>, window: &mut Window, cx: &mut App) -> Option<Box<dyn PaneItem>> {
    let (item, m) = match parse_key(key)? {
        Saved::Terminal { shell, cwd, session, name, color } => {
            let shell = (!shell.is_empty()).then(|| shells::find(&shell, cx).or_else(|| inal_term::pick_shell(&shell))).flatten();
            make_terminal(
                SpawnOptions {
                    shell,
                    cwd: cwd.filter(|c| !on_another_computer(c) && c.is_dir()),
                    attach: session,
                    name,
                    tab_color: color.map(|hex| rgb(hex).into()),
                    ..Default::default()
                },
                window,
                cx,
            )
        }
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
    use inal_term::actions as term;
    let a = |a: Box<dyn Action>| Cmd::Action(a);
    let hk = |id: &str| keys::hint_for(id, cx);
    let mut rows = vec![
        Row::new(t!("New tab"), names::NEW_TERMINAL, a(Box::new(keys::NewTab))).maybe_keys(hk("new_tab")).keywords("new terminal tab"),
        Row::new(t!("New tab with…"), IconName::SquareTerminal, Cmd::Open(Mode::Shells)).keywords("shell profile powershell cmd bash wsl"),
    ];
    for s in shells::list(cx) {
        rows.push(
            Row::new(inal_ui::i18n::fill(t!("New tab: {shell}"), &[("shell", &s.name)]), shells::icon_of(s), Cmd::Shell(s.id.clone()))
                .keywords(&format!("new tab shell {} {}", s.name, s.id)),
        );
    }
    rows.extend([
        Row::new(t!("New window"), IconName::AppWindow, a(Box::new(keys::NewWindow))).maybe_keys(hk("new_window")),
        Row::new(t!("Reopen closed tab"), IconName::RotateCcw, a(Box::new(keys::ReopenTab))).maybe_keys(hk("reopen_tab")).keywords("reopen undo closed tab"),
    ]);
    // elevated windows exist on Windows only; elsewhere the row would be a command that always fails
    #[cfg(windows)]
    rows.push(Row::new(t!("New window as administrator"), IconName::AppWindow, a(Box::new(keys::NewAdminWindow))).maybe_keys(hk("new_admin_window")).keywords("admin administrator elevated runas sudo yönetici"));
    rows.extend([
        Row::new(t!("Split right"), names::SPLIT_RIGHT, a(Box::new(keys::SplitRight))).maybe_keys(hk("split_right")).keywords("split pane vertical"),
        Row::new(t!("Split down"), names::SPLIT_DOWN, a(Box::new(keys::SplitDown))).maybe_keys(hk("split_down")).keywords("split pane horizontal"),
        Row::new(t!("Split left"), names::SPLIT_RIGHT, a(Box::new(keys::SplitLeft))).maybe_keys(hk("split_left")).keywords("split pane"),
        Row::new(t!("Split up"), names::SPLIT_DOWN, a(Box::new(keys::SplitUp))).maybe_keys(hk("split_up")).keywords("split pane"),
        Row::new(t!("Close tab"), names::CLOSE, a(Box::new(keys::ClosePane))).maybe_keys(hk("close_tab")).keywords("close tab"),
        Row::new(t!("Rename tab…"), IconName::PencilLine, a(Box::new(keys::RenameTab))).maybe_keys(hk("rename_tab")).keywords("rename tab name title label"),
        Row::new(t!("Close pane"), names::CLOSE, a(Box::new(keys::CloseSplit))).maybe_keys(hk("close_pane")).keywords("close pane split"),
        Row::new(t!("Focus pane on the left"), IconName::ArrowLeft, a(Box::new(keys::FocusLeft))).maybe_keys(hk("focus_left")),
        Row::new(t!("Focus pane on the right"), IconName::ArrowRight, a(Box::new(keys::FocusRight))).maybe_keys(hk("focus_right")),
        Row::new(t!("Focus pane above"), IconName::ArrowUp, a(Box::new(keys::FocusUp))).maybe_keys(hk("focus_up")),
        Row::new(t!("Focus pane below"), IconName::ArrowDown, a(Box::new(keys::FocusDown))).maybe_keys(hk("focus_down")),
        Row::new(t!("Next tab"), IconName::ChevronRight, a(Box::new(keys::NextTab))).maybe_keys(hk("next_tab")),
        Row::new(t!("Previous tab"), IconName::ChevronLeft, a(Box::new(keys::PrevTab))).maybe_keys(hk("prev_tab")),
        Row::new(t!("Move tab left"), IconName::ChevronsLeft, a(Box::new(keys::MoveTabLeft))).maybe_keys(hk("move_tab_left")),
        Row::new(t!("Move tab right"), IconName::ChevronsRight, a(Box::new(keys::MoveTabRight))).maybe_keys(hk("move_tab_right")),
        Row::new(t!("Move tab to new window"), IconName::AppWindow, a(Box::new(keys::MoveTabToNewWindow))).maybe_keys(hk("move_tab_new_window")).keywords("move tab detach pop out window"),
        Row::new(t!("Move tab to other window"), IconName::AppWindow, a(Box::new(keys::MoveTabToOtherWindow))).maybe_keys(hk("move_tab_other_window")).keywords("move tab transfer send other window"),
        Row::new(t!("Notifications"), IconName::Bell, Cmd::Open(Mode::Notifications)).keywords("notifications unseen list bell"),
        Row::new(t!("Go to the latest notification"), IconName::Bell, a(Box::new(keys::LatestNotification))).maybe_keys(hk("latest_notification")).keywords("notification jump unseen"),
        Row::new(t!("Maximize pane"), IconName::Maximize2, a(Box::new(keys::ToggleZoom))).maybe_keys(hk("toggle_zoom")).keywords("zoom maximize restore"),
        Row::new(t!("Even out panes"), IconName::Columns2, a(Box::new(keys::Equalize))).maybe_keys(hk("equalize")).keywords("equalize balance sizes"),
        Row::new(t!("Toggle file tree"), names::SIDEBAR, a(Box::new(keys::ToggleSidebar))).maybe_keys(hk("toggle_sidebar")).keywords("sidebar explorer"),
        Row::new(t!("Focus file tree"), IconName::FolderTree, a(Box::new(keys::FocusFileTree))).maybe_keys(hk("focus_file_tree")).keywords("explorer sidebar"),
        Row::new(t!("Select theme…"), names::THEME, Cmd::Open(Mode::Themes)).maybe_keys(hk("select_theme")).keywords("color theme colour scheme zed"),
        Row::new(t!("Select icon theme…"), IconName::FolderTree, Cmd::Open(Mode::IconThemes)).keywords("file icons zed"),
        Row::new(t!("Extensions"), names::EXTENSIONS, a(Box::new(keys::OpenExtensions))).maybe_keys(hk("open_extensions")).keywords("zed themes install"),
        Row::new(t!("Settings"), names::SETTINGS, a(Box::new(keys::OpenSettings))).maybe_keys(hk("open_settings")).keywords("preferences options"),
        Row::new(t!("Bigger font"), IconName::Plus, a(Box::new(keys::ZoomIn))).maybe_keys(hk("zoom_in")).keywords("font size zoom in increase"),
        Row::new(t!("Smaller font"), IconName::Minus, a(Box::new(keys::ZoomOut))).maybe_keys(hk("zoom_out")).keywords("font size zoom out decrease"),
        Row::new(t!("Reset font size"), IconName::RotateCcw, a(Box::new(keys::ZoomReset))).maybe_keys(hk("zoom_reset")).keywords("font size zoom"),
        Row::new(t!("Find in terminal"), names::SEARCH, a(Box::new(term::Find))).maybe_keys(hk("find")).keywords("search"),
        Row::new(t!("Copy"), names::COPY, a(Box::new(term::Copy))).maybe_keys(hk("copy")),
        Row::new(t!("Paste"), names::PASTE, a(Box::new(term::Paste))).maybe_keys(hk("paste")),
        Row::new(t!("Select all"), IconName::TextCursorInput, a(Box::new(term::SelectAll))).maybe_keys(hk("select_all")),
        Row::new(t!("Clear terminal"), IconName::Eraser, a(Box::new(term::Clear))).maybe_keys(hk("clear")).keywords("cls clear scrollback"),
        Row::new(t!("Scroll to top"), IconName::ArrowUpToLine, a(Box::new(term::ScrollToTop))),
        Row::new(t!("Scroll to bottom"), IconName::ArrowDownToLine, a(Box::new(term::ScrollToBottom))),
        Row::new(t!("Previous command"), IconName::ArrowUp, a(Box::new(term::PrevPrompt))).maybe_keys(hk("prev_prompt")).keywords("prompt osc 133 jump"),
        Row::new(t!("Next command"), IconName::ArrowDown, a(Box::new(term::NextPrompt))).maybe_keys(hk("next_prompt")).keywords("prompt osc 133 jump"),
        Row::new(t!("Copy last command output"), names::COPY, a(Box::new(term::CopyLastOutput))).maybe_keys(hk("copy_last_output")).keywords("osc 133 output"),
        Row::new(t!("Export terminal output"), IconName::File, a(Box::new(term::ExportOutput))).maybe_keys(hk("export_output")).keywords("save log scrollback"),
        Row::new(t!("Restart shell"), IconName::RotateCcw, a(Box::new(term::Restart))).maybe_keys(hk("restart")).keywords("restart respawn"),
        Row::new(t!("Install WSL shell integration"), IconName::SquareTerminal, a(Box::new(keys::InstallWslIntegration))).keywords("wsl kali ubuntu zsh bash osc 7 133"),
        Row::new(t!("Restart inalterm"), IconName::RefreshCw, a(Box::new(keys::Restart))).keywords("restart inalterm relaunch reload keep running programs sessions"),
        Row::new(t!("Quit"), IconName::Power, a(Box::new(keys::Quit))).keywords("exit close app"),
    ]);
    if let Some(v) = crate::update::pending_version() {
        rows.insert(
            0,
            Row::new(inal_ui::i18n::fill(t!("Restart to update to {version}"), &[("version", &v)]), IconName::CircleArrowUp, a(Box::new(keys::RestartToUpdate)))
                .keywords("update upgrade new version"),
        );
    }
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

/// gpui-kit's title bar: its left padding on Windows, and the minimize, maximize and close buttons (34 px each).
const TITLE_LEFT_PAD: f32 = 12.;
const CAPTION_BUTTONS_W: f32 = 3. * 34.;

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
        // (over HyperGlass the palette's washes are already the thin veil: inal_ui::theme::glass_washes)
        let window_bg = p.window_bg;

        // the sidebar opens and closes on a spring; frames are asked for only while it moves
        let target = if self.state.sidebar_open { self.state.sidebar_width } else { 0. };
        self.sidebar.set_target(target, now, animate && !self.resizing_sidebar);
        let sidebar_w = self.sidebar.value(now).max(0.);
        if self.sidebar.running(now) {
            window.request_animation_frame();
        }
        let sidebar_fade = (sidebar_w / self.state.sidebar_width.max(1.)).clamp(0., 1.);

        let title_bar = (!self.quake).then(|| self.render_title_bar(now, window, cx));
        let status_bar = (!self.quake).then(|| self.render_status_bar(cx));
        let menu = self.render_menu(now, window, cx);
        let ctx_menu = self.render_ctx_menu(now, window, cx);
        let toasts = self.render_toasts(cx);
        let close_confirm = self.render_close_confirm(cx);
        div()
            .id("workspace")
            // no shortcuts behind the question about a busy tab
            .key_context(if !self.pending_close.is_empty() { "CloseQuestion" } else { keys::CONTEXT })
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(window_bg)
            .font_family(ui_font)
            .text_color(p.text)
            // before the terminal, which has the keyboard while a menu is open and would send Esc to its program
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                let open = this.menu.as_ref().is_some_and(|m| !m.closing) || this.ctx_menu.as_ref().is_some_and(|m| !m.closing);
                if open && e.keystroke.key == "escape" {
                    this.close_menu(cx);
                    this.close_ctx_menu(cx);
                    cx.stop_propagation();
                }
            }))
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                if !this.pending_close.is_empty() {
                    match e.keystroke.key.as_str() {
                        "escape" => {
                            this.cancel_close(window, cx);
                            cx.stop_propagation();
                        }
                        "enter" => {
                            this.confirm_close(window, cx);
                            cx.stop_propagation();
                        }
                        _ => {}
                    }
                }
            }))
            .on_action(cx.listener(|this, _: &keys::NewTab, window, cx| this.open_terminal(None, None, window, cx)))
            .on_action(cx.listener(|this, _: &keys::ReopenTab, window, cx| this.reopen_closed_tab(window, cx)))
            .on_action(cx.listener(|this, _: &keys::ClosePane, window, cx| this.panes.update(cx, |p, cx| p.close_active(window, cx))))
            .on_action(cx.listener(|this, _: &keys::CloseSplit, window, cx| this.panes.update(cx, |p, cx| p.close_active_pane(window, cx))))
            .on_action(cx.listener(|this, _: &keys::SplitRight, window, cx| this.split(SplitDirection::Right, window, cx)))
            .on_action(cx.listener(|this, _: &keys::SplitDown, window, cx| this.split(SplitDirection::Down, window, cx)))
            .on_action(cx.listener(|this, _: &keys::SplitLeft, window, cx| this.split(SplitDirection::Left, window, cx)))
            .on_action(cx.listener(|this, _: &keys::SplitUp, window, cx| this.split(SplitDirection::Up, window, cx)))
            .on_action(cx.listener(|this, _: &keys::FocusLeft, window, cx| this.focus_or_pass(SplitDirection::Left, window, cx)))
            .on_action(cx.listener(|this, _: &keys::FocusRight, window, cx| this.focus_or_pass(SplitDirection::Right, window, cx)))
            .on_action(cx.listener(|this, _: &keys::FocusUp, window, cx| this.focus_or_pass(SplitDirection::Up, window, cx)))
            .on_action(cx.listener(|this, _: &keys::FocusDown, window, cx| this.focus_or_pass(SplitDirection::Down, window, cx)))
            .on_action(cx.listener(|this, _: &keys::NextTab, window, cx| this.panes.update(cx, |p, cx| p.activate_next_tab(window, cx))))
            .on_action(cx.listener(|this, _: &keys::PrevTab, window, cx| this.panes.update(cx, |p, cx| p.activate_prev_tab(window, cx))))
            .on_action(cx.listener(|this, _: &keys::Tab1, window, cx| this.panes.update(cx, |p, cx| p.activate_tab(0, window, cx))))
            .on_action(cx.listener(|this, _: &keys::Tab2, window, cx| this.panes.update(cx, |p, cx| p.activate_tab(1, window, cx))))
            .on_action(cx.listener(|this, _: &keys::Tab3, window, cx| this.panes.update(cx, |p, cx| p.activate_tab(2, window, cx))))
            .on_action(cx.listener(|this, _: &keys::Tab4, window, cx| this.panes.update(cx, |p, cx| p.activate_tab(3, window, cx))))
            .on_action(cx.listener(|this, _: &keys::Tab5, window, cx| this.panes.update(cx, |p, cx| p.activate_tab(4, window, cx))))
            .on_action(cx.listener(|this, _: &keys::Tab6, window, cx| this.panes.update(cx, |p, cx| p.activate_tab(5, window, cx))))
            .on_action(cx.listener(|this, _: &keys::Tab7, window, cx| this.panes.update(cx, |p, cx| p.activate_tab(6, window, cx))))
            .on_action(cx.listener(|this, _: &keys::Tab8, window, cx| this.panes.update(cx, |p, cx| p.activate_tab(7, window, cx))))
            .on_action(cx.listener(|this, _: &keys::Tab9, window, cx| this.panes.update(cx, |p, cx| p.activate_tab(8, window, cx))))
            .on_action(cx.listener(|this, _: &keys::MoveTabLeft, _, cx| this.panes.update(cx, |p, cx| p.move_active_tab(-1, cx))))
            .on_action(cx.listener(|this, _: &keys::MoveTabRight, _, cx| this.panes.update(cx, |p, cx| p.move_active_tab(1, cx))))
            .on_action(cx.listener(|this, _: &keys::MoveTabToNewWindow, window, cx| {
                let pane = this.panes.read(cx).active_pane();
                if let Some(item) = this.panes.read(cx).active_item_id() {
                    this.move_tab_to_new_window(pane, item, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &keys::MoveTabToOtherWindow, window, cx| {
                let pane = this.panes.read(cx).active_pane();
                if let Some(item) = this.panes.read(cx).active_item_id() {
                    this.move_tab_to_other_window(pane, item, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &keys::ToggleZoom, _, cx| this.panes.update(cx, |p, cx| p.toggle_zoom(cx))))
            .on_action(cx.listener(|this, _: &keys::Equalize, _, cx| this.panes.update(cx, |p, cx| p.equalize(cx))))
            .on_action(cx.listener(|this, _: &keys::ToggleSidebar, window, cx| this.toggle_sidebar(window, cx)))
            .on_action(cx.listener(|this, _: &keys::FocusFileTree, window, cx| this.focus_tree(window, cx)))
            .on_action(cx.listener(|this, _: &keys::OpenSettings, window, cx| this.open_settings(window, cx)))
            .on_action(cx.listener(|this, _: &keys::RenameTab, window, cx| this.rename_tab(window, cx)))
            .on_action(cx.listener(|this, _: &keys::LatestNotification, window, cx| {
                let latest = notices::list(cx).next().map(|n| n.term.clone());
                if let Some(term) = latest {
                    this.go_to(&term, window, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &keys::NewAdminWindow, _, cx| {
                let cwd = this.active_terminal(cx).and_then(|t| t.read(cx).cwd());
                if let Err(e) = crate::admin::open_elevated(cwd.as_deref()) {
                    log::info!("no administrator window: {e}");
                }
            }))
            // (after this window's update ends: the restart goes into every window, this one included)
            .on_action(|_: &keys::Restart, _, cx| cx.defer(|cx| crate::handoff::restart(false, cx)))
            .on_action(|_: &keys::RestartToUpdate, _, cx| cx.defer(|cx| crate::handoff::restart(true, cx)))
            .on_action(cx.listener(|this, _: &keys::OpenExtensions, window, cx| this.open_extensions(window, cx)))
            .on_action(cx.listener(|this, _: &keys::CommandPalette, window, cx| this.toggle_palette(Mode::Commands, window, cx)))
            .on_action(cx.listener(|this, _: &keys::SelectTheme, window, cx| this.toggle_palette(Mode::Themes, window, cx)))
            .on_action(cx.listener(|this, _: &keys::ZoomIn, _, cx| this.zoom(Some(1.), cx)))
            .on_action(cx.listener(|this, _: &keys::ZoomOut, _, cx| this.zoom(Some(-1.), cx)))
            .on_action(cx.listener(|this, _: &keys::ZoomReset, _, cx| this.zoom(None, cx)))
            .on_action(cx.listener(|this, _: &keys::NewWindow, _, cx| {
                let cwd = this.active_terminal(cx).and_then(|t| t.read(cx).cwd());
                crate::open_main_window(Start::Folder(cwd), cx);
            }))
            // terminal actions from the palette while a page has the keyboard: the active terminal does them
            .on_action(cx.listener(|this, _: &inal_term::actions::Find, window, cx| this.with_terminal(window, cx, |t, cx| t.toggle_find(cx))))
            .on_action(cx.listener(|this, _: &inal_term::actions::Clear, window, cx| this.with_terminal(window, cx, |t, cx| t.clear(cx))))
            .on_action(cx.listener(|this, _: &inal_term::actions::Restart, window, cx| this.with_terminal(window, cx, |t, cx| t.restart(cx))))
            .on_action(cx.listener(|this, _: &keys::InstallWslIntegration, _, cx| {
                let distro: Option<String> = this
                    .active_terminal(cx)
                    .and_then(|t| t.read(cx).wsl_distro().map(|s| s.to_string()))
                    .or_else(|| shells::list(cx).iter().find_map(|s| s.id.strip_prefix("wsl:").map(|d| d.to_string())));
                cx.background_executor()
                    .spawn(async move {
                        match inal_term::install_wsl_integration(distro.as_deref()) {
                            Ok(msg) => log::info!("WSL shell integration installed: {msg}"),
                            Err(err) => log::warn!("WSL shell integration failed: {err}"),
                        }
                    })
                    .detach();
            }))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if this.resizing_sidebar {
                    if e.pressed_button != Some(MouseButton::Left) {
                        this.resizing_sidebar = false;
                        this.store();
                    } else {
                        this.state.sidebar_width = f32::from(e.position.x).clamp(SIDEBAR_MIN, SIDEBAR_MAX);
                    }
                    cx.notify();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resizing_sidebar {
                        this.resizing_sidebar = false;
                        this.store();
                        cx.notify();
                    }
                }),
            )
            .when_some(title_bar, |d, b| d.child(b))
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
                                        this.resizing_sidebar = true;
                                        cx.notify();
                                    }),
                                )
                                .on_click(cx.listener(|this, e: &ClickEvent, _, cx| {
                                    // a double-click puts the width back
                                    if e.click_count() == 2 {
                                        this.state.sidebar_width = state::DEFAULT_SIDEBAR;
                                        this.store();
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(div().flex_1().min_w_0().h_full().child(self.panes.clone())),
            )
            .when_some(status_bar, |d, b| d.child(b))
            .when_some(toasts, |d, t| d.child(t))
            .when_some(menu, |d, m| d.child(m))
            .when_some(ctx_menu, |d, m| d.child(m))
            .when_some(close_confirm, |d, c| d.child(c))
            .when_some(self.palette.clone(), |d, palette| d.child(palette))
    }
}

impl Workspace {
    /// Alt+arrow: the pane that way, else the key goes on to the terminal (as in Windows Terminal), where Claude Code
    /// and shells have their own uses for it.
    fn focus_or_pass(&mut self, dir: SplitDirection, window: &mut Window, cx: &mut Context<Self>) {
        if !self.panes.update(cx, |p, cx| p.focus_direction(dir, window, cx)) {
            cx.propagate();
        }
    }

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

/// Converts a global desktop origin and size into display-relative bounds and `DisplayId` (for macOS).
pub fn local_bounds_for_global(global_origin: Point<Pixels>, sz: Size<Pixels>, cx: &App) -> (Bounds<Pixels>, Option<DisplayId>) {
    let displays = cx.displays();
    let display = displays
        .iter()
        .find(|d| d.bounds().contains(&global_origin))
        .or_else(|| displays.first());
    #[cfg(target_os = "macos")]
    {
        match display {
            Some(d) => (Bounds::new(global_origin - d.bounds().origin, sz), Some(d.id())),
            None => (Bounds::new(global_origin, sz), None),
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        (Bounds::new(global_origin, sz), display.map(|d| d.id()))
    }
}

/// The window's outer bounds in global desktop coordinates (for cross-window tab drop hit-testing).
fn global_window_bounds(window: &Window, cx: &App) -> Bounds<Pixels> {
    #[cfg(target_os = "macos")]
    {
        let mut b = window.bounds();
        if let Some(display) = window.display(cx) {
            b.origin += display.bounds().origin;
        }
        b
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = cx;
        window.bounds()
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
