//! The menus of cards and lists, and the board's settings.

use gpui_kit::*;
use serde_json::{Value, json};
use tyrus_ui::icons::{IconName, icon};
use tyrus_ui::look::Palette;
use tyrus_ui::t;

use super::{BoardView, LANE_WIDTH, PickFor, What};
use crate::board::{At, Board, Card};
use crate::{face, when};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Page {
    Card(At),
    MoveTo(At),
    Lane(usize),
    DeleteLane(usize),
    Settings,
}

pub struct Menu {
    pub pos: Point<Pixels>,
    pub page: Page,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Sort {
    Text,
    Date,
    Tags,
}

#[derive(Clone, Debug, PartialEq)]
enum Cmd {
    Go(Page),
    Close,
    Edit(At),
    Note(At),
    CopyLink(At),
    Duplicate(At),
    Split(At),
    /// A new card in this place.
    InsertAt(At),
    Move(At, At),
    /// The date, or the time.
    When(At, bool),
    NoWhen(At, bool),
    Archive(At),
    Delete(At),
    EditLane(usize),
    LaneAt(usize),
    Sort(usize, Sort),
    ArchiveCards(usize),
    ArchiveLane(usize),
    DeleteLane(usize),
    Set(&'static str, Value),
}

struct Item {
    cmd: Cmd,
    icon: IconName,
    label: SharedString,
    danger: bool,
    /// For a setting: whether it is on.
    on: Option<bool>,
}

fn item(cmd: Cmd, icon: IconName, label: impl Into<SharedString>) -> Option<Item> {
    Some(Item { cmd, icon, label: label.into(), danger: false, on: None })
}

fn danger(cmd: Cmd, icon: IconName, label: impl Into<SharedString>) -> Option<Item> {
    Some(Item { cmd, icon, label: label.into(), danger: true, on: None })
}

impl BoardView {
    pub(super) fn open_menu(&mut self, page: Page, pos: Point<Pixels>, cx: &mut Context<Self>) {
        self.finish(cx);
        self.menu = Some(Menu { pos, page });
        cx.notify();
    }

    pub fn open_settings(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        self.open_menu(Page::Settings, pos, cx);
    }

    fn items(&self, page: Page) -> Vec<Option<Item>> {
        match page {
            Page::Card(at) => self.card_items(at),
            Page::MoveTo(at) => {
                let lanes = self.board.lanes.iter().enumerate().filter(|(l, _)| *l != at.lane);
                let to = |l: usize, n: usize| At { lane: l, card: if self.style.prepend { 0 } else { n } };
                lanes.map(|(l, lane)| item(Cmd::Move(at, to(l, lane.cards.len())), IconName::ArrowRight, lane.name().0.to_string())).collect()
            }
            Page::Lane(l) => vec![
                item(Cmd::EditLane(l), IconName::PencilLine, t!("Edit list")),
                None,
                item(Cmd::LaneAt(l), IconName::ArrowLeftToLine, t!("Insert list before")),
                item(Cmd::LaneAt(l + 1), IconName::ArrowRightToLine, t!("Insert list after")),
                None,
                item(Cmd::Sort(l, Sort::Text), IconName::ArrowDownAZ, t!("Sort by card text")),
                item(Cmd::Sort(l, Sort::Date), IconName::CalendarArrowDown, t!("Sort by date")),
                item(Cmd::Sort(l, Sort::Tags), IconName::Tags, t!("Sort by tags")),
                None,
                item(Cmd::ArchiveCards(l), IconName::Archive, t!("Archive cards")),
                item(Cmd::ArchiveLane(l), IconName::ArchiveX, t!("Archive list")),
                danger(Cmd::Go(Page::DeleteLane(l)), IconName::Trash, t!("Delete list")),
            ],
            Page::DeleteLane(l) => {
                let n = self.board.lanes.get(l).map_or(0, |l| l.cards.len());
                vec![
                    danger(Cmd::DeleteLane(l), IconName::Trash, tyrus_ui::i18n::fill(t!("Delete the list and its {n} cards"), &[("n", &n.to_string())])),
                    item(Cmd::Close, IconName::X, t!("Cancel")),
                ]
            }
            Page::Settings => self.setting_items(),
        }
    }

    fn card_items(&self, at: At) -> Vec<Option<Item>> {
        let Some(shown) = self.shown.get(at.lane).and_then(|l| l.get(at.card)) else { return Vec::new() };
        let len = self.board.lanes.get(at.lane).map_or(0, |l| l.cards.len());
        let (date, time) = (shown.face.date.is_some(), shown.face.time.is_some());
        let mut v = vec![
            item(Cmd::Edit(at), IconName::PencilLine, t!("Edit card")),
            item(Cmd::Note(at), IconName::FilePlus, t!("New note from card")),
            item(Cmd::CopyLink(at), IconName::Link, t!("Copy link to card")),
            None,
            item(Cmd::Duplicate(at), IconName::CopyPlus, t!("Duplicate card")),
        ];
        if self.board.card(at).is_some_and(|c| c.text().contains('\n')) {
            v.push(item(Cmd::Split(at), IconName::Split, t!("Split card")));
        }
        v.push(item(Cmd::InsertAt(at), IconName::ArrowUpToLine, t!("Insert card before")));
        v.push(item(Cmd::InsertAt(At { card: at.card + 1, ..at }), IconName::ArrowDownToLine, t!("Insert card after")));
        v.push(None);
        if at.card > 0 {
            v.push(item(Cmd::Move(at, At { card: 0, ..at }), IconName::ArrowUp, t!("Move to top")));
        }
        if at.card + 1 < len {
            v.push(item(Cmd::Move(at, At { card: len, ..at }), IconName::ArrowDown, t!("Move to bottom")));
        }
        if self.board.lanes.len() > 1 {
            v.push(item(Cmd::Go(Page::MoveTo(at)), IconName::ArrowRightLeft, t!("Move to list…")));
        }
        v.push(None);
        v.push(item(Cmd::When(at, false), IconName::Calendar, if date { t!("Edit date") } else { t!("Add date") }));
        if date {
            v.push(item(Cmd::NoWhen(at, false), IconName::CalendarX, t!("Remove date")));
        }
        if date || time {
            v.push(item(Cmd::When(at, true), IconName::Clock, if time { t!("Edit time") } else { t!("Add time") }));
        }
        if time {
            v.push(item(Cmd::NoWhen(at, true), IconName::ClockAlert, t!("Remove time")));
        }
        v.push(None);
        v.push(item(Cmd::Archive(at), IconName::Archive, t!("Archive card")));
        v.push(danger(Cmd::Delete(at), IconName::Trash, t!("Delete card")));
        v
    }

    fn setting_items(&self) -> Vec<Option<Item>> {
        let s = &self.style;
        let toggle = |on: bool, key: &'static str, yes: Value, no: Value, label: &'static str| {
            Some(Item { cmd: Cmd::Set(key, if on { no } else { yes }), icon: IconName::Check, label: label.into(), danger: false, on: Some(on) })
        };
        let wide = |by: f32| Cmd::Set("lane-width", json!((s.lane_width + by).clamp(160., 900.) as i64));
        vec![
            toggle(s.check_boxes, "show-checkboxes", json!(true), json!(false), t!("Check boxes on cards")),
            toggle(s.prepend, "new-card-insertion-method", json!("prepend"), json!("append"), t!("New cards on top")),
            toggle(s.enter_is_line, "new-line-trigger", json!("enter"), json!("shift-enter"), t!("Enter starts a new line")),
            None,
            toggle(s.rules.move_tags, "move-tags", json!(true), json!(false), t!("Tags below the card")),
            toggle(s.rules.move_dates, "move-dates", json!(true), json!(false), t!("Dates below the card")),
            toggle(s.relative, "show-relative-date", json!(true), json!(false), t!("Days left")),
            toggle(s.archive_date.is_some(), "archive-with-date", json!(true), json!(false), t!("Date on archived cards")),
            None,
            item(wide(24.), IconName::UnfoldHorizontal, t!("Wider lists")),
            item(wide(-24.), IconName::FoldHorizontal, t!("Narrower lists")),
            item(Cmd::Set("lane-width", json!(LANE_WIDTH as i64)), IconName::RotateCcw, t!("Usual width")),
        ]
    }

    fn run(&mut self, cmd: Cmd, window: &mut Window, cx: &mut Context<Self>) {
        let pos = self.menu.as_ref().map(|m| m.pos).unwrap_or_default();
        match &cmd {
            Cmd::Go(page) => {
                self.menu = Some(Menu { pos, page: *page });
                return cx.notify();
            }
            // several settings in a row
            Cmd::Set(key, value) => return self.change(cx, |b| b.set_setting(key, Some(value.clone()))),
            _ => self.menu = None,
        }
        self.focus_handle.focus(window, cx);
        cx.notify();
        match cmd {
            Cmd::Go(_) | Cmd::Close | Cmd::Set(..) => {}
            Cmd::Edit(at) => self.edit_card(at, window, cx),
            Cmd::Note(at) => self.note_from(at, cx),
            Cmd::CopyLink(at) => self.copy_link(at, cx),
            Cmd::Duplicate(at) => self.change(cx, |b| {
                let Some((text, done)) = b.card(at).map(|c| (face::split_id(&c.text()).0, c.done())) else { return };
                let mut card = b.new_card(at.lane, &text);
                card.set_done(done);
                b.insert(At { card: at.card + 1, ..at }, card);
            }),
            Cmd::Split(at) => self.change(cx, |b| {
                let Some((text, done)) = b.card(at).map(|c| (c.text(), c.done())) else { return };
                let mut lines = text.lines().map(str::trim).filter(|l| !l.is_empty());
                b.set_text(at, lines.next().unwrap_or_default());
                for (n, line) in lines.enumerate() {
                    let line = ["- [ ] ", "- [x] ", "- ", "* "].iter().find_map(|m| line.strip_prefix(m)).unwrap_or(line);
                    let mut card = b.new_card(at.lane, line);
                    card.set_done(done);
                    b.insert(At { card: at.card + 1 + n, ..at }, card);
                }
            }),
            Cmd::InsertAt(at) => {
                self.change(cx, |b| {
                    let card = b.new_card(at.lane, "");
                    b.insert(at, card);
                });
                self.edit_card(at, window, cx);
            }
            Cmd::Move(from, to) => self.change(cx, |b| b.move_card(from, to)),
            Cmd::When(at, time) => self.pick(time, PickFor::Card(at), pos, window, cx),
            Cmd::NoWhen(at, time) => self.set_when(at, time, None, cx),
            Cmd::Archive(at) => self.archive(cx, |b| b.take(at).into_iter().collect()),
            Cmd::Delete(at) => self.change(cx, |b| {
                b.take(at);
            }),
            Cmd::EditLane(l) => self.edit_lane(l, window, cx),
            Cmd::LaneAt(l) => self.start(What::NewLane(l), window, cx),
            Cmd::Sort(l, by) => {
                let (rules, format) = (self.style.rules.clone(), self.style.date.clone());
                let key = move |c: &Card| {
                    let f = face::face(&face::split_id(&c.text()).0, &rules);
                    let text = c.text().to_lowercase();
                    match by {
                        Sort::Text => (false, text),
                        // those without one come last
                        Sort::Date => {
                            let day = f.date.map(|d| when::parse_date(&format, &d).map_or(d, |d| d.to_string()));
                            (day.is_none(), format!("{} {}", day.unwrap_or_default(), f.time.unwrap_or_default()))
                        }
                        Sort::Tags => (f.tags.is_empty(), f.tags.join(" ").to_lowercase()),
                    }
                };
                self.change(cx, |b| b.sort(l, key));
            }
            Cmd::ArchiveCards(l) => self.archive(cx, |b| b.take_all(l)),
            Cmd::ArchiveLane(l) => self.archive(cx, |b: &mut Board| {
                let cards = b.take_all(l);
                b.remove_lane(l);
                cards
            }),
            Cmd::DeleteLane(l) => self.change(cx, |b| b.remove_lane(l)),
        }
    }

    pub(super) fn edit_card(&mut self, at: At, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(card) = self.board.card(at) {
            let text = card.text();
            self.start(What::Card(at, text), window, cx);
        }
    }

    pub(super) fn edit_lane(&mut self, lane: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(l) = self.board.lanes.get(lane) {
            let title = l.title().to_string();
            self.start(What::Lane(lane, title), window, cx);
        }
    }

    pub(super) fn render_menu(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.menu.as_ref()?;
        let rows = self.items(menu.page).into_iter().enumerate().map(|(i, item)| {
            let Some(Item { cmd, icon: glyph, label, danger, on }) = item else {
                return div().my(px(4.)).mx(px(10.)).h(px(1.)).bg(p.divider).into_any_element();
            };
            let (hover_bg, hover_fg) = if danger { (Hsla { a: 0.14, ..p.danger }, p.danger) } else { (p.hover, p.text) };
            let color = if danger { p.danger } else { p.text_secondary };
            div()
                .id(("board-menu-item", i))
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
                .child(match on {
                    Some(false) => div().size(px(14.)).flex_none().into_any_element(),
                    Some(true) => icon(glyph, px(14.), p.accent).into_any_element(),
                    None => icon(glyph, px(14.), color).into_any_element(),
                })
                .child(div().flex_1().truncate().child(label))
                .on_click(cx.listener(move |this, _, window, cx| this.run(cmd.clone(), window, cx)))
                .into_any_element()
        });
        let list = popup(p).id("board-menu").min_w(px(210.)).max_w(px(320.)).max_h(px(560.)).overflow_y_scroll().py(px(4.)).children(rows);
        let list = list.on_mouse_down_out(cx.listener(|this, _, _, cx| {
            this.menu = None;
            cx.notify();
        }));
        Some(floating(menu.pos, list))
    }

    pub(super) fn render_picker(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let picker = self.picker.as_ref()?;
        let body = match &picker.calendar {
            Some((state, _)) => {
                use gpui_kit::component::calendar::Calendar;
                let calendar = Calendar::new(state).first_day_of_week(chrono::Weekday::Mon);
                popup(p).id("board-picker").p(px(6.)).child(calendar)
            }
            None => {
                let day = chrono::NaiveDate::default();
                let times = (0..48u32).filter_map(|n| chrono::NaiveTime::from_hms_opt(n / 2, n % 2 * 30, 0));
                let rows = times.enumerate().map(|(i, time)| {
                    let text = when::format(&self.style.time, day, time);
                    div()
                        .id(("board-time", i))
                        .px(px(12.))
                        .h(px(26.))
                        .flex()
                        .items_center()
                        .mx(px(4.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .hover(|s| s.bg(p.hover))
                        .child(text.clone())
                        .on_click(cx.listener(move |this, _, window, cx| this.picked(&text, window, cx)))
                });
                popup(p).id("board-picker").py(px(4.)).min_w(px(110.)).max_h(px(260.)).overflow_y_scroll().children(rows)
            }
        };
        let body = body.on_mouse_down_out(cx.listener(|this, _, _, cx| {
            this.picker = None;
            cx.notify();
        }));
        Some(floating(picker.pos, body))
    }
}

fn popup(p: &Palette) -> Div {
    div()
        .occlude()
        .rounded(px(9.))
        .bg(Hsla { a: 1.0, ..p.card_bg })
        .border_1()
        .border_color(p.border)
        .shadow_lg()
        .text_size(px(13.))
        .text_color(p.text)
}

fn floating(pos: Point<Pixels>, child: impl IntoElement) -> AnyElement {
    deferred(anchored().position(pos).snap_to_window_with_margin(px(8.)).child(child)).with_priority(1).into_any_element()
}
