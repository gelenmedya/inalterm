//! The board: lists side by side with their cards, for a Markdown file that Obsidian's Kanban plugin shows as one too.
//! It changes the text of the file and nothing else; the note view keeps that text and saves it.

mod draw;
mod menu;

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{Local, NaiveTime};
use gpui_kit::component::calendar::{CalendarEvent, CalendarState, Date};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use gpui_kit::component::text::MarkdownExtensions;
use gpui_kit::*;
use serde_json::{Map, Value};
use tyrus_ui::{Theme, t};

use crate::board::{At, Board, Card};
use crate::face::{self, Face, Rules};
use crate::links::Target;
use crate::tasks::{Follow, Tasks, toggled};
use crate::vault::Vault;
use crate::when;
use menu::Menu;

actions!(board, [Cancel, Undo, Redo, Find]);

pub const CONTEXT: &str = "PreviewBoard";
const LANE_WIDTH: f32 = 272.;
const MAX_UNDO: usize = 200;

#[derive(Clone, Debug)]
pub enum BoardEvent {
    /// The file's text is another one now.
    Changed(String),
    Follow(Target),
}

/// What the board's settings say about writing and showing cards.
#[derive(Clone, Debug, PartialEq)]
struct Style {
    rules: Rules,
    lane_width: f32,
    check_boxes: bool,
    /// New cards go on top, and so does the button for them.
    prepend: bool,
    /// Enter starts a line and shift-enter ends the card.
    enter_is_line: bool,
    date: String,
    date_shown: String,
    time: String,
    relative: bool,
    daily_note: bool,
    archive_date: Option<String>,
    archive_separator: String,
    archive_date_last: bool,
    max_archive: Option<usize>,
    note_folder: Option<String>,
    note_template: Option<String>,
}

impl Style {
    fn new(board: &Map<String, Value>, vault: &Map<String, Value>) -> Self {
        let get = |key: &str| board.get(key).or_else(|| vault.get(key));
        let on = |key: &str, default: bool| get(key).and_then(Value::as_bool).unwrap_or(default);
        let text = |key: &str, default: &str| get(key).and_then(Value::as_str).filter(|s| !s.trim().is_empty()).unwrap_or(default).to_string();
        let some = |key: &str| Some(text(key, "")).filter(|s| !s.is_empty());
        let number = |key: &str| get(key).and_then(|v| v.as_f64().or_else(|| v.as_str()?.trim().parse().ok()));
        let (date, time) = (text("date-format", "YYYY-MM-DD"), text("time-format", "HH:mm"));
        Self {
            rules: Rules {
                date_trigger: text("date-trigger", "@"),
                time_trigger: text("time-trigger", "@@"),
                // the older names say the same
                move_tags: on("move-tags", on("hide-tags-in-title", true)),
                move_dates: on("move-dates", on("hide-date-in-title", true)),
                show_tags: !on("hide-tags-display", false),
                show_dates: !on("hide-date-display", false),
            },
            lane_width: number("lane-width").map_or(LANE_WIDTH, |w| (w as f32).clamp(160., 900.)),
            check_boxes: on("show-checkboxes", false),
            prepend: text("new-card-insertion-method", "append").starts_with("prepend"),
            enter_is_line: text("new-line-trigger", "shift-enter") == "enter",
            date_shown: text("date-display-format", &date),
            relative: on("show-relative-date", false),
            daily_note: on("link-date-to-daily-note", false),
            archive_date: on("archive-with-date", false).then(|| text("archive-date-format", &format!("{date} {time}"))),
            archive_separator: text("archive-date-separator", ""),
            archive_date_last: on("append-archive-date", false),
            max_archive: number("max-archive-size").filter(|n| *n >= 0.).map(|n| n as usize),
            note_folder: some("new-note-folder"),
            note_template: some("new-note-template"),
            date,
            time,
        }
    }
}

/// A card ready to be drawn.
struct Shown {
    face: Face,
    done: bool,
    /// Its text in lower case, for the search.
    find: String,
}

#[derive(Clone, Debug, PartialEq)]
enum What {
    /// The card, and its text when the edit began.
    Card(At, String),
    New { lane: usize, top: bool },
    /// A list: the one that is there, or where a new one goes.
    Lane(usize, String),
    NewLane(usize),
}

struct Edit {
    what: What,
    input: Entity<TextareaState>,
    /// For a list: its cards are done.
    complete: bool,
    _sub: Subscription,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum PickFor {
    Card(At),
    /// The text being written; the trigger before the cursor gives way to the date.
    Field,
}

struct Picker {
    time: bool,
    target: PickFor,
    pos: Point<Pixels>,
    calendar: Option<(Entity<CalendarState>, Subscription)>,
}

/// What is dragged, and where it would go: the place before the move.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Drag {
    Card(At, Option<At>),
    Lane(usize, Option<usize>),
}

#[derive(Clone)]
struct Dragged {
    drag: Drag,
    title: SharedString,
    width: Pixels,
}

/// Where things were drawn, for what is dragged over them.
#[derive(Default)]
struct Places {
    cards: HashMap<At, Bounds<Pixels>>,
    lanes: HashMap<usize, Bounds<Pixels>>,
    edit: Option<Bounds<Pixels>>,
}

pub struct BoardView {
    path: PathBuf,
    board: Board,
    style: Style,
    shown: Vec<Vec<Shown>>,
    vault: Arc<Mutex<Vault>>,
    follow: Follow,
    /// One per place: made anew they would make the text view read its text again.
    extensions: HashMap<At, MarkdownExtensions>,
    edit: Option<Edit>,
    menu: Option<Menu>,
    picker: Option<Picker>,
    search: Option<(Entity<InputState>, Subscription)>,
    query: String,
    drag: Option<Drag>,
    pointer: Point<Pixels>,
    places: Rc<RefCell<Places>>,
    /// How tall a card was, by its text: those out of sight are not drawn.
    heights: Rc<RefCell<HashMap<At, (usize, Pixels)>>>,
    /// Where the cards were in the frame before.
    last_places: HashMap<At, Bounds<Pixels>>,
    scroll: ScrollHandle,
    list_scrolls: Vec<ScrollHandle>,
    /// The text before and after each change.
    undo: Vec<(String, String)>,
    redo: Vec<(String, String)>,
    /// Something that could not be done.
    trouble: Option<SharedString>,
    focus_handle: FocusHandle,
    _theme: Subscription,
    _vault: Task<()>,
}

impl EventEmitter<BoardEvent> for BoardView {}

impl Focusable for BoardView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub fn init(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("escape", Cancel, c),
        KeyBinding::new("ctrl-z", Undo, c),
        KeyBinding::new("ctrl-y", Redo, c),
        KeyBinding::new("ctrl-shift-z", Redo, c),
        KeyBinding::new("ctrl-f", Find, c),
    ]);
}

/// The card with this text: the one at `at`, else the first one anywhere.
fn find_card(board: &Board, at: At, text: &str) -> Option<At> {
    let same = |at: &At| board.card(*at).is_some_and(|c| c.text() == text);
    let all = board.lanes.iter().enumerate().flat_map(|(lane, l)| (0..l.cards.len()).map(move |card| At { lane, card }));
    Some(at).filter(same).or_else(|| all.into_iter().find(same))
}

impl BoardView {
    pub fn new(path: PathBuf, text: &str, follow: &Follow, cx: &mut Context<Self>) -> Self {
        let weak = cx.weak_entity();
        let vault: Arc<Mutex<Vault>> = Arc::default();
        let follow = Follow {
            vault: vault.clone(),
            on_link: Arc::new(move |target, _, cx| {
                let _ = weak.update(cx, |this, cx| this.link(target, cx));
            }),
            ..follow.clone()
        };
        let read = cx.background_spawn({
            let path = path.clone();
            async move { Vault::read(&path) }
        });
        let mut this = Self {
            path,
            board: Board::parse(text),
            style: Style::new(&Map::new(), &Map::new()),
            shown: Vec::new(),
            vault,
            follow,
            extensions: HashMap::new(),
            edit: None,
            menu: None,
            picker: None,
            search: None,
            query: String::new(),
            drag: None,
            pointer: Point::default(),
            places: Rc::default(),
            heights: Rc::default(),
            last_places: HashMap::new(),
            scroll: ScrollHandle::new(),
            list_scrolls: Vec::new(),
            undo: Vec::new(),
            redo: Vec::new(),
            trouble: None,
            focus_handle: cx.focus_handle(),
            _theme: cx.observe_global::<Theme>(|_, cx| cx.notify()),
            _vault: cx.spawn(async move |this, cx| {
                let vault = read.await;
                let _ = this.update(cx, |this, cx| {
                    *this.vault() = vault;
                    this.refresh(cx);
                });
            }),
        };
        this.refresh(cx);
        this
    }

    fn vault(&self) -> std::sync::MutexGuard<'_, Vault> {
        self.vault.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The file's text as it is now; nothing happens when the board wrote it itself.
    pub fn set_text(&mut self, text: &str, cx: &mut Context<Self>) {
        if self.board.to_string() != text {
            let titles: Vec<String> = self.board.lanes.iter().map(|l| l.title().to_string()).collect();
            self.board = Board::parse(text);
            // these point at places that may hold something else now
            self.menu = None;
            self.drag = None;
            if matches!(&self.picker, Some(p) if p.target != PickFor::Field) {
                self.picker = None;
            }
            self.follow_edit(&titles);
            self.refresh(cx);
        }
    }

    /// What is being written moves along with its card or list. `titles`: of the lists before.
    fn follow_edit(&mut self, titles: &[String]) {
        let Some(edit) = &mut self.edit else { return };
        let board = &self.board;
        let lane = |l: usize| {
            let title = titles.get(l)?;
            let same = |l: &usize| board.lanes.get(*l).is_some_and(|b| b.title() == title);
            Some(l).filter(same).or_else(|| (0..board.lanes.len()).find(same))
        };
        match &mut edit.what {
            What::Card(at, was) => {
                if let Some(now) = find_card(board, *at, was) {
                    *at = now;
                }
            }
            What::New { lane: l, .. } | What::Lane(l, _) => *l = lane(*l).unwrap_or(*l),
            What::NewLane(at) => *at = (*at).min(board.lanes.len()),
        }
    }

    /// What is drawn follows the board.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let style = Style::new(self.board.settings(), &self.vault().kanban);
        self.style = style;
        let shown = |card: &Card| {
            let text = card.text();
            Shown { face: face::face(&face::split_id(&text).0, &self.style.rules), done: card.done(), find: text.to_lowercase() }
        };
        self.shown = self.board.lanes.iter().map(|l| l.cards.iter().map(shown).collect()).collect();
        self.list_scrolls.resize_with(self.board.lanes.len(), ScrollHandle::new);
        cx.notify();
    }

    /// Changes the board: one step to undo.
    fn change(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Board)) {
        let before = self.board.to_string();
        f(&mut self.board);
        let text = self.board.to_string();
        if text == before {
            return;
        }
        self.undo.push((before, text.clone()));
        if self.undo.len() > MAX_UNDO {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.refresh(cx);
        cx.emit(BoardEvent::Changed(text));
    }

    fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        let now = self.board.to_string();
        let from = if back { &mut self.undo } else { &mut self.redo };
        // the text can have become another one elsewhere; then the steps lead nowhere
        let Some((before, after)) = from.pop_if(|(before, after)| now == if back { after.as_str() } else { before.as_str() }) else {
            self.undo.clear();
            self.redo.clear();
            return;
        };
        let text = if back { before.clone() } else { after.clone() };
        if back { &mut self.redo } else { &mut self.undo }.push((before, after));
        self.board = Board::parse(&text);
        self.refresh(cx);
        cx.emit(BoardEvent::Changed(text));
    }

    fn link(&mut self, target: Target, cx: &mut Context<Self>) {
        let target = match target {
            Target::Note(name) => {
                let found = self.vault().find(&name, &self.path);
                let Some(path) = found else {
                    self.trouble = Some(format!("{} {name}", t!("There is no such note:")).into());
                    return cx.notify();
                };
                Target::File(path)
            }
            // the cards with the same tag
            Target::Tag(tag) => {
                self.query = tag;
                return cx.notify();
            }
            t => t,
        };
        cx.emit(BoardEvent::Follow(target));
    }

    // ---- writing ---------------------------------------------------------------------------------------------------

    fn start(&mut self, what: What, window: &mut Window, cx: &mut Context<Self>) {
        self.finish(cx);
        self.menu = None;
        self.trouble = None;
        let (text, hint) = match &what {
            What::Card(at, _) => (self.board.card(*at).map(|c| face::split_id(&c.text()).0).unwrap_or_default(), ""),
            What::New { .. } => (String::new(), t!("Card title…")),
            What::Lane(_, title) => (title.clone(), ""),
            What::NewLane(_) => (String::new(), t!("List title…")),
        };
        let is_lane = matches!(what, What::Lane(..) | What::NewLane(_));
        let complete = matches!(what, What::Lane(l, _) if self.board.lanes.get(l).is_some_and(|l| l.complete()));
        let submit = is_lane || !self.style.enter_is_line;
        let end = text.len();
        let input = cx.new(|cx| TextareaState::new(window, cx).auto_grow(1, 24).submit_on_enter(submit).placeholder(hint).default_value(text));
        input.update(cx, |i, cx| i.set_selected_range(end..end, cx));
        input.read(cx).focus_handle(cx).focus(window, cx);
        let _sub = cx.subscribe_in(&input, window, move |this, input, e: &InputEvent, window, cx| match e {
            InputEvent::PressEnter { shift, .. } if *shift != submit => {
                if !submit {
                    // the line that shift-enter started
                    input.update(cx, |i, cx| {
                        let (text, at) = (i.text().to_string(), i.cursor());
                        let from = text[..at].trim_end_matches([' ', '\t']).strip_suffix('\n').map_or(at, str::len);
                        i.set_selected_range(from..at, cx);
                        i.replace("", window, cx);
                    });
                }
                this.enter(window, cx);
            }
            InputEvent::Change => this.typed(window, cx),
            _ => {}
        });
        match &what {
            What::New { lane, top: false } => self.list_scrolls[*lane].scroll_to_bottom(),
            What::NewLane(at) if *at == self.board.lanes.len() => self.scroll.set_offset(point(-self.scroll.max_offset().x - px(400.), px(0.))),
            _ => {}
        }
        self.edit = Some(Edit { what, input, complete, _sub });
        cx.notify();
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let again = match &self.edit {
            // the next card follows right away
            Some(Edit { what: what @ What::New { .. }, input, .. }) if !input.read(cx).text().to_string().trim().is_empty() => Some(what.clone()),
            _ => None,
        };
        self.finish(cx);
        match again {
            Some(what) => self.start(what, window, cx),
            None => self.focus_handle.focus(window, cx),
        }
    }

    /// Puts what is being written on the board; the file's text when that changed it.
    pub fn settle(&mut self, cx: &mut Context<Self>) -> Option<String> {
        self.edit.as_ref()?;
        let before = self.board.to_string();
        self.finish(cx);
        Some(self.board.to_string()).filter(|text| *text != before)
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        self.picker = None;
        let Some(edit) = self.edit.take() else { return };
        let text = edit.input.read(cx).text().to_string();
        let empty = text.trim().is_empty();
        cx.notify();
        match edit.what {
            What::Card(at, was) => {
                // the file can have changed while this was written: the card is looked for, and never lost
                let at = find_card(&self.board, at, &was);
                let (old, id) = face::split_id(&was);
                if text.trim() == old.trim() || empty {
                    return;
                }
                let text = face::join_id(text.trim(), id.as_ref());
                self.change(cx, |b| match at {
                    Some(at) => b.set_text(at, &text),
                    None => {
                        let card = b.new_card(0, &text);
                        b.insert(At { lane: 0, card: usize::MAX }, card);
                    }
                });
            }
            What::New { lane, top } if !empty => self.change(cx, |b| {
                let lane = lane.min(b.lanes.len().saturating_sub(1));
                let card = b.new_card(lane, &text);
                b.insert(At { lane, card: if top { 0 } else { usize::MAX } }, card);
            }),
            What::Lane(lane, was) if !empty => self.change(cx, |b| {
                if let Some(l) = b.lanes.get_mut(lane).filter(|l| l.title() == was) {
                    if text.trim() != was {
                        l.set_title(&text);
                    }
                    l.set_complete(edit.complete);
                }
            }),
            What::NewLane(at) if !empty => self.change(cx, |b| b.insert_lane(at, &text, edit.complete)),
            _ => {}
        }
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if cx.has_active_drag() {
            cx.stop_active_drag(window);
            self.drag = None;
        } else if self.picker.take().is_some() {
            // back to the text
        } else if self.menu.take().is_some() || self.trouble.take().is_some() {
        } else if self.edit.take().is_some() {
            self.focus_handle.focus(window, cx);
        } else if self.search.take().is_some() || !self.query.is_empty() {
            self.query.clear();
            self.focus_handle.focus(window, cx);
        } else {
            // the panel closes
            return cx.propagate();
        }
        cx.notify();
    }

    pub fn toggle_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.take().is_some() {
            self.query.clear();
            self.focus_handle.focus(window, cx);
        } else {
            let query = self.query.clone();
            let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search cards")).default_value(query));
            input.read(cx).focus_handle(cx).focus(window, cx);
            let sub = cx.subscribe(&input, |this, input, e: &InputEvent, cx| {
                if matches!(e, InputEvent::Change) {
                    this.query = input.read(cx).value().trim().to_lowercase();
                    cx.notify();
                }
            });
            self.search = Some((input, sub));
        }
        cx.notify();
    }

    pub fn new_lane(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.start(What::NewLane(self.board.lanes.len()), window, cx);
    }

    // ---- dates -----------------------------------------------------------------------------------------------------

    /// "@" opens the calendar, a second one the times.
    fn typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Edit { what: What::Card(..) | What::New { .. }, input, .. }) = &self.edit else { return };
        let (text, at) = (input.read(cx).text().to_string(), input.read(cx).cursor());
        let before = text.get(..at).unwrap_or_default();
        let after = |trigger: &str| before.strip_suffix(trigger).is_some_and(|b| b.is_empty() || b.ends_with(char::is_whitespace));
        let time = after(&self.style.rules.time_trigger);
        if !time && !after(&self.style.rules.date_trigger) {
            if self.picker.take().is_some() {
                cx.notify();
            }
            return;
        }
        let pos = self.places.borrow().edit.map(|b| b.bottom_left()).unwrap_or_default();
        self.pick(time, PickFor::Field, pos, window, cx);
    }

    fn pick(&mut self, time: bool, target: PickFor, pos: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        let calendar = (!time).then(|| {
            let day = match target {
                PickFor::Card(at) => self.shown.get(at.lane).and_then(|l| l.get(at.card)).and_then(|s| s.face.date.as_deref()),
                PickFor::Field => None,
            };
            let day = day.and_then(|d| when::parse_date(&self.style.date, d)).unwrap_or_else(|| Local::now().date_naive());
            let state = cx.new(|cx| {
                let mut c = CalendarState::new(window, cx);
                c.set_date(day, window, cx);
                c
            });
            let sub = cx.subscribe_in(&state, window, |this, _, e: &CalendarEvent, window, cx| {
                let CalendarEvent::Selected(Date::Single(Some(day))) = e else { return };
                let text = when::format(&this.style.date, *day, NaiveTime::default());
                this.picked(&text, window, cx);
            });
            (state, sub)
        });
        self.picker = Some(Picker { time, target, pos, calendar });
        cx.notify();
    }

    fn picked(&mut self, value: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(picker) = self.picker.take() else { return };
        match picker.target {
            PickFor::Card(at) => self.set_when(at, picker.time, Some(value), cx),
            PickFor::Field => {
                let Some(edit) = &self.edit else { return };
                let trigger = if picker.time { &self.style.rules.time_trigger } else { &self.style.rules.date_trigger };
                let text = if self.style.daily_note && !picker.time { format!("{trigger}[[{value}]] ") } else { format!("{trigger}{{{value}}} ") };
                edit.input.clone().update(cx, |i, cx| {
                    let at = i.cursor();
                    i.set_selected_range(at.saturating_sub(trigger.len())..at, cx);
                    i.replace(text, window, cx);
                });
                edit.input.read(cx).focus_handle(cx).focus(window, cx);
            }
        }
        cx.notify();
    }

    fn set_when(&mut self, at: At, time: bool, value: Option<&str>, cx: &mut Context<Self>) {
        let Some(card) = self.board.card(at) else { return };
        let (text, id) = face::split_id(&card.text());
        let text = face::join_id(&face::set_when(&text, &self.style.rules, time, value, self.style.daily_note), id.as_ref());
        self.change(cx, |b| b.set_text(at, &text));
    }

    // ---- cards -----------------------------------------------------------------------------------------------------

    /// A click on a check box in a card's text: `at` is its place in `face.body`.
    fn toggle(&mut self, at: At, place: usize, cx: &mut Context<Self>) {
        let (Some(card), Some(shown)) = (self.board.card(at), self.shown.get(at.lane).and_then(|l| l.get(at.card))) else { return };
        let mut text = card.text();
        let Some(place) = face::same_box(&shown.face.body, place, &text) else { return };
        let Some(with) = toggled(&text, place) else { return };
        text.replace_range(place..place + 1, with);
        self.change(cx, |b| b.set_text(at, &text));
    }

    fn extensions(&mut self, at: At, cx: &mut Context<Self>) -> MarkdownExtensions {
        let weak = cx.weak_entity();
        let follow = &self.follow;
        self.extensions
            .entry(at)
            .or_insert_with(|| {
                MarkdownExtensions::default().plugin(Tasks {
                    follow: follow.clone(),
                    on_toggle: Arc::new(move |place, _, cx| {
                        let _ = weak.update(cx, |this, cx| this.toggle(at, place, cx));
                    }),
                })
            })
            .clone()
    }

    /// With the day and time in front (or behind) where the settings want that.
    fn stamp(&self, cards: &[Card]) -> Vec<String> {
        let Some(format) = &self.style.archive_date else { return cards.iter().map(Card::text).collect() };
        let now = Local::now().naive_local();
        let (stamp, sep) = (when::format(format, now.date(), now.time()), &self.style.archive_separator);
        let gap = if sep.is_empty() { " ".to_string() } else { format!(" {sep} ") };
        cards
            .iter()
            .map(|c| {
                let text = c.text();
                let (first, rest) = text.split_at(text.find('\n').unwrap_or(text.len()));
                if self.style.archive_date_last { format!("{first}{gap}{stamp}{rest}") } else { format!("{stamp}{gap}{text}") }
            })
            .collect()
    }

    fn archive(&mut self, cx: &mut Context<Self>, take: impl FnOnce(&mut Board) -> Vec<Card>) {
        let before = self.board.clone();
        let mut board = before.clone();
        let mut cards = take(&mut board);
        let texts = self.stamp(&cards);
        for (card, text) in cards.iter_mut().zip(texts) {
            if card.text() != text {
                let done = card.done();
                *card = board.new_card(usize::MAX, &text);
                card.set_done(done);
            }
        }
        board.archive(cards, self.style.max_archive);
        self.change(cx, |b| *b = board);
    }

    pub fn archive_done(&mut self, cx: &mut Context<Self>) {
        self.finish(cx);
        self.archive(cx, Board::take_done);
    }

    fn note_from(&mut self, at: At, cx: &mut Context<Self>) {
        let (Some(card), Some(shown)) = (self.board.card(at), self.shown.get(at.lane).and_then(|l| l.get(at.card))) else { return };
        let text = card.text();
        let first = text.lines().next().unwrap_or_default().to_string();
        let title = if shown.face.title.is_empty() { first.clone() } else { shown.face.title.clone() };
        let name = crate::vault::note_name(&title);
        let now = Local::now().naive_local();
        let body = self.style.note_template.as_deref().and_then(|t| self.vault().template(t)).unwrap_or_default();
        let body = body
            .replace("{{title}}", &name)
            .replace("{{date}}", &when::format(&self.style.date, now.date(), now.time()))
            .replace("{{time}}", &when::format(&self.style.time, now.date(), now.time()));
        let made = self.vault().new_note(&title, self.style.note_folder.as_deref(), &body, &self.path);
        match made {
            Ok(name) => {
                // tags, dates and the id stay on the card
                let (shown_first, id) = face::split_id(&first);
                let line = if shown_first.contains(&title) { shown_first.replacen(&title, &format!("[[{name}]]"), 1) } else { format!("[[{name}]]") };
                let line = face::join_id(&line, id.as_ref());
                let rest = &text[first.len()..];
                self.change(cx, |b| b.set_text(at, &format!("{line}{rest}")));
            }
            Err(e) => {
                self.trouble = Some(format!("{} {e}", t!("The note can't be made:")).into());
                cx.notify();
            }
        }
    }

    /// The link other notes reach this card by; the card gets an id when it has none.
    fn copy_link(&mut self, at: At, cx: &mut Context<Self>) {
        let Some(card) = self.board.card(at) else { return };
        let (text, id) = face::split_id(&card.text());
        let id = id.map_or_else(
            || {
                let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
                let id = format!("{:06x}", (seed ^ (seed >> 24)) & 0xff_ffff);
                let with = face::join_id(&text, Some(&(false, id.clone())));
                self.change(cx, |b| b.set_text(at, &with));
                id
            },
            |(_, id)| id,
        );
        let file = self.path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        cx.write_to_clipboard(ClipboardItem::new_string(format!("[[{file}#^{id}]]")));
    }

    // ---- dragging --------------------------------------------------------------------------------------------------

    fn dragged_over(&mut self, what: Drag, pointer: Point<Pixels>, cx: &mut Context<Self>) {
        self.pointer = pointer;
        let places = self.places.borrow();
        let next = match what {
            Drag::Card(from, _) => {
                let lane = places
                    .lanes
                    .iter()
                    .min_by_key(|(_, b)| {
                        let off = (b.left() - pointer.x).max(pointer.x - b.right()).max(px(0.));
                        (f32::from(off) * 10.) as i64
                    })
                    .map(|(l, _)| *l);
                let to = lane.map(|lane| {
                    let mut cards: Vec<(usize, Pixels)> =
                        places.cards.iter().filter(|(at, _)| at.lane == lane && **at != from).map(|(at, b)| (at.card, b.center().y)).collect();
                    cards.sort_by_key(|(c, _)| *c);
                    let len = self.board.lanes.get(lane).map_or(0, |l| l.cards.len());
                    let card = if self.board.collapsed(lane) { len } else { cards.iter().find(|(_, y)| *y >= pointer.y).map_or(len, |(c, _)| *c) };
                    At { lane, card }
                });
                Drag::Card(from, to)
            }
            Drag::Lane(from, _) => {
                let mut lanes: Vec<(usize, Pixels)> = places.lanes.iter().filter(|(l, _)| **l != from).map(|(l, b)| (*l, b.center().x)).collect();
                lanes.sort_by_key(|(l, _)| *l);
                let to = lanes.iter().find(|(_, x)| *x >= pointer.x).map_or(self.board.lanes.len(), |(l, _)| *l);
                Drag::Lane(from, Some(to))
            }
        };
        drop(places);
        if self.drag != Some(next) {
            self.drag = Some(next);
        }
        cx.notify();
    }

    fn dropped(&mut self, cx: &mut Context<Self>) {
        match self.drag.take() {
            Some(Drag::Card(from, Some(to))) => self.change(cx, |b| b.move_card(from, to)),
            Some(Drag::Lane(from, Some(to))) => self.change(cx, |b| b.move_lane(from, to)),
            _ => {}
        }
        cx.notify();
    }

    /// The board and the list under the pointer move along while something is held at their edge.
    fn scroll_along(&self, window: &mut Window) {
        const EDGE: f32 = 36.;
        let push = |at: Pixels, from: Pixels, to: Pixels| {
            let near = (f32::from(from - at) + EDGE).clamp(0., EDGE) - (f32::from(at - to) + EDGE).clamp(0., EDGE);
            px(near / EDGE * 12.)
        };
        let move_by = |s: &ScrollHandle, by: Point<Pixels>| {
            let (old, max) = (s.offset(), s.max_offset());
            let new = point((old.x + by.x).clamp(-max.x, px(0.)), (old.y + by.y).clamp(-max.y, px(0.)));
            if new != old {
                s.set_offset(new);
            }
            new != old
        };
        let b = self.scroll.bounds();
        let mut moved = move_by(&self.scroll, point(push(self.pointer.x, b.left(), b.right()), px(0.)));
        if let Some(Drag::Card(_, Some(to))) = self.drag
            && let Some(s) = self.list_scrolls.get(to.lane)
        {
            let b = s.bounds();
            moved |= move_by(s, point(px(0.), push(self.pointer.y, b.top(), b.bottom())));
        }
        if moved {
            window.request_animation_frame();
        }
    }
}
