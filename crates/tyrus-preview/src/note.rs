//! A text file in the panel: Markdown drawn (with check boxes to click) or as text to edit, other files as text.
//!
//! It saves by itself, a moment after the last key and before the panel lets go of it. What another program wrote
//! meanwhile is never written over without asking.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use gpui_kit::component::input::{Editor, EditorState, InputEvent, RopeExt as _};
use gpui_kit::component::text::{FrontmatterPlugin, MarkdownExtensions, TextView, TextViewState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tyrus_ui::icons::{IconName, icon};
use tyrus_ui::widgets::icon_button;
use tyrus_ui::{Theme, t};

use crate::board::{EMPTY, is_board};
use crate::disk::{Disk, Look, Saved, Unreadable};
use crate::kanban::{BoardEvent, BoardView};
use crate::links::Target;
use crate::tasks::{Follow, Tasks, toggled};
use crate::{outline, text};

actions!(preview, [ToggleEdit, SaveNow]);

const CONTEXT: &str = "PreviewNote";
/// How long after the last key the file is written.
const REST: Duration = Duration::from_millis(600);
/// How often the open file is looked at for changes (works for network and WSL folders too).
const POLL: Duration = Duration::from_secs(1);
/// A program that puts a new file in the old one's place leaves none for a moment.
const GONE_LOOKS: u8 = 2;
/// Markdown longer than this (in bytes) is only shown as text: drawn, each MB takes most of a GB of memory.
const MAX_DRAWN: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// The lists of a Kanban board; only for files that are one.
    Board,
    Preview,
    Edit,
}

#[derive(Clone, Debug)]
pub enum NoteEvent {
    Close,
    Open(PathBuf),
}

/// Why the text is not saved, shown with what can be done about it.
#[derive(Clone, Debug, PartialEq)]
enum Problem {
    Changed,
    Gone,
    Failed(String),
}

#[derive(Clone, Copy, PartialEq)]
enum Answer {
    Load,
    Save,
    Discard,
}

pub struct NoteView {
    path: PathBuf,
    markdown: bool,
    mode: Mode,
    /// Why the file can't be shown.
    failed: Option<&'static str>,
    /// There once the file was read; it holds the text in both modes.
    editor: Option<Entity<EditorState>>,
    preview: Entity<TextViewState>,
    /// There while the text is a board.
    board: Option<Entity<BoardView>>,
    _board: Option<Subscription>,
    /// What the board wrote and the editor does not hold yet.
    ahead: Option<String>,
    extensions: MarkdownExtensions,
    follow: Follow,
    disk: Arc<Mutex<Option<Disk>>>,
    /// The text the file holds.
    saved: String,
    /// The newest save.
    turn: u64,
    saving: bool,
    problem: Option<Problem>,
    gone_looks: u8,
    /// Where the preview is to scroll once it has drawn the text.
    reveal: Option<usize>,
    /// Give the keyboard to the editor when the file was read.
    wants_focus: bool,
    focus_handle: FocusHandle,
    _load: Task<()>,
    _rest: Task<()>,
    _poll: Task<()>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<NoteEvent> for NoteView {}

impl Focusable for NoteView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub fn init(cx: &mut App) {
    // ctrl-e as in Obsidian
    cx.bind_keys([KeyBinding::new("ctrl-e", ToggleEdit, Some(CONTEXT)), KeyBinding::new("ctrl-s", SaveNow, Some(CONTEXT))]);
}

impl NoteView {
    pub fn new(path: PathBuf, mode: Mode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let markdown = text::is_markdown(&path);
        let weak = cx.weak_entity();
        let follow = Follow {
            file: Arc::from(path.as_path()),
            pictures: RetainAllImageCache::new(cx),
            on_link: Arc::new({
                let weak = weak.clone();
                move |target, _, cx| {
                    let _ = weak.update(cx, |this, cx| this.follow_link(target, cx));
                }
            }),
            vault: Arc::default(),
        };
        let tasks = Tasks {
            follow: follow.clone(),
            on_toggle: Arc::new(move |at, window, cx| {
                let _ = weak.update(cx, |this, cx| this.toggle_task(at, window, cx));
            }),
        };
        let extensions = MarkdownExtensions::default().frontmatter().plugin(FrontmatterPlugin::new()).plugin(tasks);
        let preview = cx.new(|cx| TextViewState::markdown("", cx));
        let mut this = Self {
            path,
            markdown,
            mode: if markdown { mode } else { Mode::Edit },
            failed: None,
            editor: None,
            board: None,
            _board: None,
            ahead: None,
            extensions,
            follow,
            disk: Arc::default(),
            saved: String::new(),
            turn: 0,
            saving: false,
            problem: None,
            gone_looks: 0,
            reveal: None,
            wants_focus: false,
            focus_handle: cx.focus_handle(),
            _load: Task::ready(()),
            _rest: Task::ready(()),
            _poll: Task::ready(()),
            _subs: vec![cx.observe_global::<Theme>(|_, cx| cx.notify()), cx.observe(&preview, |this, _, cx| this.scroll_preview(cx))],
            preview,
        };
        this.load(false, window, cx);
        this._poll = this.poll(window, cx);
        this
    }

    // ---- the file --------------------------------------------------------------------------------------------------

    /// Reads the file. `over`: also when that drops changes that are not saved.
    fn load(&mut self, over: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (path, turn) = (self.path.clone(), self.turn);
        let read = cx.background_spawn(async move { Disk::open(&path, turn) });
        self._load = cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |this, window, cx| this.loaded(read, over, window, cx));
        });
    }

    fn loaded(&mut self, read: Result<(Disk, String), Unreadable>, over: bool, window: &mut Window, cx: &mut Context<Self>) {
        cx.notify();
        match read {
            // typed while it was read
            Ok(_) if !over && self.unsaved(cx) => self.problem = Some(Problem::Changed),
            Ok((disk, text)) => {
                *self.disk.lock().unwrap_or_else(PoisonError::into_inner) = Some(disk);
                self.saved = text.clone();
                self.problem = None;
                self.failed = None;
                if text.len() > MAX_DRAWN && self.editor.is_none() {
                    self.markdown = false;
                    self.mode = Mode::Edit;
                }
                let first = self.editor.is_none();
                match self.editor.clone() {
                    Some(editor) => editor.update(cx, |e, cx| {
                        // a change from outside can be undone, and leaves the cursor and the view where they were
                        let (at, scroll) = (e.cursor_position(), e.scroll_offset());
                        e.replace_all(text, window, cx);
                        let last = e.text().offset_to_position(e.text().len()).line;
                        let at = if at.line <= last { e.text().position_to_offset(&at) } else { e.text().len() };
                        e.set_selected_range(at..at, cx);
                        e.set_scroll_offset(scroll, cx);
                    }),
                    None => self.make_editor(text, window, cx),
                }
                self.find_board(window, cx);
                if first && self.mode == Mode::Preview && self.board.is_some() {
                    self.set_mode(Mode::Board, window, cx);
                }
                self.draw_preview(cx);
            }
            Err(Unreadable::Gone) if self.editor.is_some() => self.problem = Some(Problem::Gone),
            Err(Unreadable::Failed(why)) if self.editor.is_some() => self.problem = Some(Problem::Failed(why)),
            Err(why) => {
                // what it became can't be shown as text
                self.editor = None;
                self.problem = None;
                self.failed = Some(match why {
                    Unreadable::Gone => t!("The file is gone"),
                    Unreadable::TooBig => t!("This file is too big to open here"),
                    Unreadable::NotText => t!("This file is not UTF-8 text"),
                    Unreadable::Failed(e) => {
                        log::info!("preview: {}: {e}", self.path.display());
                        t!("This file can't be read")
                    }
                });
            }
        }
    }

    fn make_editor(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let language = text::language(&self.path);
        let code = !self.markdown;
        let editor = cx.new(|cx| EditorState::new(window, cx).language(language).line_number(code).soft_wrap(!code).auto_close(code).default_value(text));
        self._subs.push(cx.subscribe_in(&editor, window, |this, _, e: &InputEvent, window, cx| {
            if matches!(e, InputEvent::Change) {
                this.changed(window, cx);
            }
        }));
        if std::mem::take(&mut self.wants_focus) && self.mode == Mode::Edit {
            editor.read(cx).focus_handle(cx).focus(window, cx);
        }
        self.editor = Some(editor);
    }

    /// Whether the editor holds something the file does not.
    pub fn unsaved(&self, cx: &App) -> bool {
        match &self.ahead {
            Some(text) => *text != self.saved,
            None => self.editor.as_ref().is_some_and(|e| *e.read(cx).text() != self.saved.as_str()),
        }
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.find_board(window, cx);
        self.draw_preview(cx);
        self.save_soon(window, cx);
        cx.notify();
    }

    fn save_soon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self._rest = cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(REST).await;
            let _ = this.update_in(cx, |this, window, cx| {
                // a conflict waits for its answer
                if !matches!(this.problem, Some(Problem::Changed | Problem::Gone)) {
                    this.save(false, window, cx);
                }
            });
        });
    }

    /// Writes the text on a background thread. `over`: also when the file changed or is gone.
    fn save(&mut self, over: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.is_none() {
            return;
        }
        // the one under way looks again when it is done
        if (self.saving && !over) || (!over && !self.unsaved(cx)) {
            return;
        }
        let text = self.text(cx);
        self.turn += 1;
        self.saving = true;
        let (turn, disk, t) = (self.turn, self.disk.clone(), text.clone());
        let write = cx.background_spawn(async move {
            disk.lock().unwrap_or_else(PoisonError::into_inner).as_mut().map(|d| d.save(turn, &t, over))
        });
        cx.spawn_in(window, async move |this, cx| {
            let done = write.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.turn != turn {
                    return;
                }
                this.saving = false;
                if let Some(done) = done {
                    this.settle(done, text);
                }
                if this.problem.is_none() && this.unsaved(cx) {
                    this.save_soon(window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn settle(&mut self, done: Saved, text: String) {
        self.problem = match done {
            Saved::Written => {
                self.saved = text;
                None
            }
            Saved::Late => return,
            Saved::Changed => Some(Problem::Changed),
            Saved::Gone => Some(Problem::Gone),
            Saved::Failed(why) => {
                log::warn!("preview: {}: {why}", self.path.display());
                Some(Problem::Failed(why))
            }
        };
    }

    /// Writes what is not saved, now. False when it could not: the view says why and asks.
    pub fn flush(&mut self, cx: &mut Context<Self>) -> bool {
        // a card that is still being written
        if let Some(board) = self.board.clone()
            && let Some(text) = board.update(cx, |b, cx| b.settle(cx))
        {
            self.ahead = Some(text);
        }
        if !self.unsaved(cx) {
            return true;
        }
        cx.notify();
        if matches!(self.problem, Some(Problem::Changed | Problem::Gone)) {
            return false;
        }
        let text = self.text(cx);
        self.turn += 1;
        // the one under way comes too late from now on
        self.saving = false;
        let done = self.disk.lock().unwrap_or_else(PoisonError::into_inner).as_mut().map(|d| d.save(self.turn, &text, false));
        if let Some(done) = done {
            self.settle(done, text);
        }
        self.problem.is_none()
    }

    /// Follows the file on disk.
    fn poll(&self, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        let disk = self.disk.clone();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let d = disk.clone();
                let look = cx.background_spawn(async move { d.lock().unwrap_or_else(PoisonError::into_inner).as_mut().map(Disk::look) }).await;
                if this.update_in(cx, |this, window, cx| this.looked(look, window, cx)).is_err() {
                    break;
                }
            }
        })
    }

    fn looked(&mut self, look: Option<Look>, window: &mut Window, cx: &mut Context<Self>) {
        // a save under way finds out by itself
        if self.saving {
            return;
        }
        match look {
            // it could not be read before
            None if self.failed.is_some() => self.load(false, window, cx),
            None => {}
            Some(Look::Same) => {
                self.gone_looks = 0;
                // changed and changed back, or deleted and there again
                if matches!(self.problem, Some(Problem::Changed | Problem::Gone)) {
                    self.problem = None;
                    self.save_soon(window, cx);
                    cx.notify();
                }
            }
            Some(Look::Changed) => {
                self.gone_looks = 0;
                if !self.unsaved(cx) {
                    self.load(false, window, cx);
                } else if self.problem != Some(Problem::Changed) {
                    self.problem = Some(Problem::Changed);
                    cx.notify();
                }
            }
            Some(Look::Gone) => {
                self.gone_looks = self.gone_looks.saturating_add(1);
                if self.gone_looks == GONE_LOOKS {
                    self.problem = Some(Problem::Gone);
                    cx.notify();
                }
            }
        }
    }

    fn answer(&mut self, answer: Answer, window: &mut Window, cx: &mut Context<Self>) {
        match answer {
            Answer::Load => self.load(true, window, cx),
            Answer::Save => {
                let over = !matches!(self.problem, Some(Problem::Failed(_)));
                self.save(over, window, cx);
            }
            Answer::Discard => {
                self.saved = self.text(cx);
                self.problem = None;
                cx.emit(NoteEvent::Close);
            }
        }
        cx.notify();
    }

    // ---- preview and editor ----------------------------------------------------------------------------------------

    fn text(&self, cx: &App) -> String {
        self.ahead.clone().unwrap_or_else(|| self.editor.as_ref().map(|e| e.read(cx).text().to_string()).unwrap_or_default())
    }

    fn draw_preview(&mut self, cx: &mut Context<Self>) {
        if self.markdown && self.mode == Mode::Preview {
            let text = self.text(cx);
            self.preview.update(cx, |p, cx| p.set_text(&text, cx));
        }
    }

    /// Scrolls the preview to `reveal` once it has drawn the text that place is in.
    fn scroll_preview(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.reveal else { return };
        let drawn = self.preview.read(cx).rendered_text();
        let text = self.text(cx);
        if drawn.source() != text {
            return;
        }
        self.reveal = None;
        let end = text[at..].find('\n').map_or(text.len(), |n| at + n);
        if let Some(range) = drawn.range_for_source(at..end) {
            let _ = self.preview.update(cx, |p, cx| p.reveal_range(range, cx));
        }
    }

    fn follow_link(&mut self, target: Target, cx: &mut Context<Self>) {
        match target {
            Target::Web(url) => cx.open_url(&url),
            Target::File(path) => cx.emit(NoteEvent::Open(path)),
            // only the board knows these, and it has looked them up
            Target::Note(_) | Target::Tag(_) => {}
            Target::Heading(slug) => {
                self.reveal = outline::heading_start(&self.text(cx), &slug);
                self.scroll_preview(cx);
            }
        }
    }

    /// The board follows the text: it is there while the frontmatter says so.
    fn find_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.text(cx);
        if !self.markdown || !is_board(&text) {
            self.board = None;
            if self.mode == Mode::Board {
                self.mode = Mode::Preview;
            }
            return;
        }
        match &self.board {
            Some(board) => board.update(cx, |b, cx| b.set_text(&text, cx)),
            None => {
                let board = cx.new(|cx| BoardView::new(self.path.clone(), &text, &self.follow, cx));
                self._board = Some(cx.subscribe_in(&board, window, |this, _, e: &BoardEvent, window, cx| match e {
                    BoardEvent::Changed(text) => this.board_changed(text, window, cx),
                    BoardEvent::Follow(target) => this.follow_link(target.clone(), cx),
                }));
                self.board = Some(board);
            }
        }
    }

    /// The board wrote this: only what differs goes into the editor, so its undo and its cursor stay useful.
    fn board_changed(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.ahead = None;
        let Some(editor) = self.editor.clone() else { return };
        let (range, with) = difference(&self.text(cx), text);
        editor.update(cx, |e, cx| {
            e.set_selected_range(range, cx);
            e.replace(with.to_string(), window, cx);
        });
        self.changed(window, cx);
    }

    /// An empty note becomes a board.
    fn make_board(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.board_changed(EMPTY, window, cx);
        self.set_mode(Mode::Board, window, cx);
    }

    /// A click on a check box of the preview: one character of the text.
    fn toggle_task(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.editor.clone() else { return };
        let Some(with) = toggled(&self.text(cx), at) else { return };
        editor.update(cx, |e, cx| {
            e.set_selected_range(at..at + 1, cx);
            e.replace(with, window, cx);
        });
        self.changed(window, cx);
    }

    pub fn set_mode(&mut self, mode: Mode, window: &mut Window, cx: &mut Context<Self>) {
        if !self.markdown || self.mode == mode || (mode == Mode::Board && self.board.is_none()) {
            return;
        }
        if let Some(board) = &self.board {
            board.update(cx, |b, cx| b.settle(cx));
        }
        let from = self.mode;
        self.mode = mode;
        let Some(editor) = self.editor.clone() else { return cx.notify() };
        match mode {
            Mode::Board => self.focus(window, cx),
            // a board has no place to start at
            Mode::Edit if from == Mode::Board => {}
            Mode::Edit => {
                // the cursor goes to what was at the top of the preview
                let top = self.preview.read(cx).list_state().logical_scroll_top().item_ix;
                let at = outline::block_start(&self.text(cx), top).unwrap_or(0);
                editor.update(cx, |e, cx| {
                    let at = e.text().offset_to_position(at);
                    e.set_cursor_position(at, window, cx);
                });
            }
            Mode::Preview => {
                let line = editor.read(cx).cursor_position().line as usize;
                self.reveal = Some(editor.read(cx).text().line_start_offset(line));
                self.draw_preview(cx);
                self.scroll_preview(cx);
                self.focus_handle.focus(window, cx);
            }
        }
        cx.notify();
    }

    pub fn focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match &self.editor {
            Some(e) if self.mode == Mode::Edit => e.read(cx).focus_handle(cx).focus(window, cx),
            _ if self.mode == Mode::Board && self.board.is_some() => {
                if let Some(b) = &self.board {
                    b.read(cx).focus_handle(cx).focus(window, cx);
                }
            }
            _ => {
                self.wants_focus = self.editor.is_none();
                self.focus_handle.focus(window, cx);
            }
        }
    }

    /// "Preview | Edit" for the panel's header.
    pub fn tools(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.markdown || self.editor.is_none() {
            return None;
        }
        let p = *Theme::get(cx).palette();
        let part = |mode: Mode, label: &'static str| {
            let on = self.mode == mode;
            div()
                .id(label)
                .px(px(9.))
                .h(px(20.))
                .flex()
                .items_center()
                .rounded(px(5.))
                .text_size(px(11.))
                .cursor_pointer()
                .text_color(if on { p.text } else { p.text_secondary })
                .when(on, |d| d.bg(p.selection).font_weight(FontWeight::MEDIUM))
                .when(!on, |d| d.hover(|s| s.text_color(p.text)))
                .tooltip(move |w, cx| tyrus_ui::widgets::tooltip(label.into(), Some("ctrl-e".into()), w, cx))
                .child(label)
        };
        let board = self.board.clone().filter(|_| self.mode == Mode::Board).map(|b| {
            let act = |id: &'static str, glyph: IconName, tip: &'static str, f: fn(&mut BoardView, &ClickEvent, &mut Window, &mut Context<BoardView>)| {
                let b = b.clone();
                icon_button(id, glyph).size(px(24.)).tooltip(tip).on_click(move |e, w, cx| b.update(cx, |b, cx| f(b, e, w, cx)))
            };
            div()
                .flex()
                .flex_none()
                .child(act("board-new-list", IconName::ListPlus, t!("Add a list"), |b, _, w, cx| b.new_lane(w, cx)))
                .child(act("board-archive", IconName::Archive, t!("Archive completed cards"), |b, _, _, cx| b.archive_done(cx)))
                .child(act("board-search", IconName::Search, t!("Search cards"), |b, _, w, cx| b.toggle_search(w, cx)).keys("ctrl-f"))
                .child(act("board-settings", IconName::Settings2, t!("Board settings"), |b, e, _, cx| b.open_settings(e.position(), cx)))
        });
        let modes =
            div()
                .flex()
                .flex_none()
                .p(px(2.))
                .rounded(px(7.))
                .bg(p.tile_bg)
                .when(self.board.is_some(), |d| {
                    d.child(part(Mode::Board, t!("Board")).on_click(cx.listener(|this, _, w, cx| this.set_mode(Mode::Board, w, cx))))
                })
                .child(part(Mode::Preview, t!("Preview")).on_click(cx.listener(|this, _, w, cx| this.set_mode(Mode::Preview, w, cx))))
                .child(part(Mode::Edit, t!("Edit")).on_click(cx.listener(|this, _, w, cx| this.set_mode(Mode::Edit, w, cx))));
        Some(div().flex().flex_none().items_center().gap(px(6.)).children(board).child(modes).into_any_element())
    }

    /// Whether lists stand side by side: they want more room than a text.
    pub fn is_board(&self) -> bool {
        self.mode == Mode::Board
    }

    fn render_problem(&self, problem: &Problem, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let (what, answers): (SharedString, [(&'static str, Answer); 2]) = match problem {
            Problem::Changed => (
                t!("Something else changed this file. Your changes are not saved.").into(),
                [(t!("Load the new one"), Answer::Load), (t!("Keep mine"), Answer::Save)],
            ),
            Problem::Gone => (t!("This file was deleted.").into(), [(t!("Save it again"), Answer::Save), (t!("Close without saving"), Answer::Discard)]),
            Problem::Failed(why) => (
                format!("{} {why}", t!("This file can't be saved:")).into(),
                [(t!("Try again"), Answer::Save), (t!("Close without saving"), Answer::Discard)],
            ),
        };
        div()
            .flex_none()
            .m(px(8.))
            .p(px(10.))
            .rounded(px(8.))
            .border_1()
            .border_color(Hsla { a: 0.5, ..p.danger })
            .bg(Hsla { a: 0.10, ..p.danger })
            .text_size(px(12.))
            .text_color(p.text)
            .child(what)
            .child(div().flex().flex_wrap().gap(px(6.)).mt(px(8.)).children(answers.map(|(label, answer)| {
                div()
                    .id(label)
                    .px(px(10.))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .rounded(px(6.))
                    .bg(p.tile_bg)
                    .border_1()
                    .border_color(p.border)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.tile_hover))
                    .child(label)
                    .on_click(cx.listener(move |this, _, w, cx| this.answer(answer, w, cx)))
            })))
            .into_any_element()
    }
}

/// Where two texts differ, and what the second has there.
fn difference<'a>(old: &str, new: &'a str) -> (std::ops::Range<usize>, &'a str) {
    let mut from = old.bytes().zip(new.bytes()).take_while(|(a, b)| a == b).count();
    while !old.is_char_boundary(from) || !new.is_char_boundary(from) {
        from -= 1;
    }
    let mut same = old[from..].bytes().rev().zip(new[from..].bytes().rev()).take_while(|(a, b)| a == b).count();
    while !old.is_char_boundary(old.len() - same) || !new.is_char_boundary(new.len() - same) {
        same -= 1;
    }
    (from..old.len() - same, &new[from..new.len() - same])
}

impl Render for NoteView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::get(cx);
        let (p, fonts) = (*theme.palette(), theme.fonts.clone());
        let body = match (&self.editor, self.mode) {
            (None, _) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(p.text_tertiary)
                .children(self.failed)
                .into_any_element(),
            (Some(editor), Mode::Edit) => div()
                .size_full()
                .font_family(fonts.mono_family.clone())
                .text_size(px(fonts.mono_size))
                .child(Editor::new(editor).appearance(false).bordered(false).h(relative(1.)))
                .into_any_element(),
            (Some(_), Mode::Board) => div().size_full().children(self.board.clone()).into_any_element(),
            (Some(e), Mode::Preview) if e.read(cx).text().to_string().trim().is_empty() => div()
                .size_full()
                .flex()
                .flex_col()
                .gap(px(10.))
                .items_center()
                .justify_center()
                .text_size(px(12.))
                .text_color(p.text_tertiary)
                .child(t!("This note is empty"))
                .child(
                    div()
                        .id("note-make-board")
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .h(px(28.))
                        .px(px(12.))
                        .rounded(px(7.))
                        .bg(p.tile_bg)
                        .border_1()
                        .border_color(p.border)
                        .text_color(p.text)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.tile_hover))
                        .child(icon(IconName::SquareKanban, px(14.), p.accent))
                        .child(t!("Make it a Kanban board"))
                        .on_click(cx.listener(|this, _, w, cx| this.make_board(w, cx))),
                )
                .into_any_element(),
            (Some(_), Mode::Preview) => div()
                .size_full()
                .pt(px(10.))
                .pl(px(16.))
                .pr(px(4.))
                .text_size(px(14.))
                .text_color(p.text)
                .child(
                    self.follow
                        .dress(TextView::new(&self.preview))
                        .markdown_extensions(self.extensions.clone())
                        .scrollable(true)
                        .size_full()
                        .pr(px(12.)),
                )
                .into_any_element(),
        };
        div()
            .id("preview-note")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &ToggleEdit, w, cx| {
                let to = match this.mode {
                    Mode::Edit if this.board.is_some() => Mode::Board,
                    Mode::Edit => Mode::Preview,
                    _ => Mode::Edit,
                };
                this.set_mode(to, w, cx);
            }))
            .on_action(cx.listener(|this, _: &SaveNow, _, cx| {
                this.flush(cx);
            }))
            .children(self.problem.clone().map(|problem| self.render_problem(&problem, cx)))
            .child(div().flex_1().min_h_0().child(body))
    }
}

#[cfg(test)]
mod tests {
    use super::difference;

    #[test]
    fn only_what_differs_is_replaced() {
        for (old, new) in [("", "a"), ("a", ""), ("abc", "abc"), ("aşb", "açb"), ("aa", "aaa"), ("- a\n- b\n", "- b\n- a\n"), ("ş", "Ş"), ("a👍b", "a👎b")] {
            let (range, with) = difference(old, new);
            let mut text = old.to_string();
            text.replace_range(range, with);
            assert_eq!(text, new);
        }
        assert_eq!(difference("abcd", "abXd"), (2..3, "X"));
    }
}
