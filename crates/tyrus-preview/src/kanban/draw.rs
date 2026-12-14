//! How the board looks.

use gpui_kit::component::ElementExt as _;
use gpui_kit::component::input::{Input, Textarea};
use gpui_kit::component::text::TextView;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use chrono::Local;
use tyrus_ui::icons::{IconName, icon, names};
use tyrus_ui::look::Palette;
use tyrus_ui::widgets::icon_button;
use tyrus_ui::{Theme, t};

use super::menu::Page;
use super::{BoardView, CONTEXT, Cancel, Drag, Dragged, Edit, Find, Redo, Undo, What};
use crate::board::At;
use crate::{face, when};

/// Cards this far outside the list's view are still drawn.
const MARGIN: f32 = 400.;
/// How wide a collapsed list is.
const COLLAPSED: f32 = 38.;

/// The colours of lists and tags, as hues.
const HUES: [f32; 8] = [0.77, 0.58, 0.47, 0.03, 0.14, 0.93, 0.66, 0.38];

/// A list's colour by what it is called: the usual names have their usual colours, others get one from their letters.
fn hue(name: &str, complete: bool) -> Option<f32> {
    let name = name.to_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
    if has(&["cancel", "iptal", "vazge", "archiv", "arşiv"]) {
        return None;
    }
    Some(if complete || has(&["done", "complete", "bitti", "bitenler", "tamam", "yapıldı", "yapildi", "yayında"]) {
        0.34
    } else if has(&["progress", "doing", "devam", "yapılıyor", "yapiliyor", "active"]) {
        0.47
    } else if has(&["test", "review", "preview", "kontrol", "incele", "qa"]) {
        0.03
    } else if has(&["stuck", "block", "hold", "wait", "bekle", "takıl", "takil", "engel", "update"]) {
        0.14
    } else if has(&["plan", "next", "sırada", "sirada", "ready"]) {
        0.58
    } else if has(&["to do", "todo", "to-do", "backlog", "yapılacak", "yapilacak", "fikir", "idea"]) {
        0.77
    } else {
        of_letters(&name)
    })
}

fn of_letters(text: &str) -> f32 {
    let sum = text.bytes().fold(5381u32, |h, b| h.wrapping_mul(33) ^ u32::from(b));
    HUES[sum as usize % HUES.len()]
}

/// A colour that is read on the panel.
fn ink(hue: Option<f32>, dark: bool) -> Hsla {
    let s = if hue.is_some() { 0.6 } else { 0. };
    hsla(hue.unwrap_or_default(), s, if dark { 0.66 } else { 0.36 }, 1.)
}

/// A line of text that runs upwards. GPUI turns no text, but it draws an SVG that does.
fn upright(text: &str, color: Hsla, window: &mut Window, cx: &App) -> AnyElement {
    const SIZE: f32 = 12.;
    let family = Theme::get(cx).fonts.ui_family.clone();
    let font = Font { weight: FontWeight::SEMIBOLD, ..font(family.clone()) };
    let run = TextRun { len: text.len(), font, color, background_color: None, underline: None, strikethrough: None };
    let line = window.text_system().shape_line(text.to_string().into(), px(SIZE), &[run], None);
    let len = f32::from(line.width()).ceil() + 2.;
    let safe = |t: &str| t.replace('&', "&amp;").replace('<', "&lt;").replace('"', "&quot;");
    let c = Rgba::from(color);
    let [r, g, b] = [c.r, c.g, c.b].map(|v| (v * 255.).round() as u8);
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="18" height="{len}"><text transform="translate(13 {y}) rotate(-90)" font-family="{f}, Segoe UI" font-size="{SIZE}" font-weight="600" fill="#{r:02x}{g:02x}{b:02x}">{t}</text></svg>"##,
        y = len - 1.,
        f = safe(&family),
        t = safe(text),
    );
    img(std::sync::Arc::new(Image::from_bytes(ImageFormat::Svg, svg.into_bytes()))).w(px(18.)).h(px(len)).flex_none().into_any_element()
}

struct Ghost(Dragged);

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *Theme::get(cx).palette();
        div()
            .w(self.0.width)
            .max_h(px(120.))
            .overflow_hidden()
            .px(px(12.))
            .py(px(8.))
            .rounded(px(9.))
            .bg(Hsla { a: 1., ..p.card_bg })
            .border_1()
            .border_color(p.accent)
            .shadow_lg()
            .opacity(0.92)
            .text_size(px(13.))
            .text_color(p.text)
            .child(self.0.title.clone())
    }
}

impl BoardView {
    /// The text as it is where that is enough: most cards are plain sentences.
    fn markdown(&mut self, at: At, part: &'static str, text: &str, cx: &mut Context<Self>) -> AnyElement {
        if face::is_plain(text) {
            return div().child(SharedString::from(text.to_string())).into_any_element();
        }
        let extensions = self.extensions(at, cx);
        let id = SharedString::from(format!("card-{}-{}-{part}", at.lane, at.card));
        let view = TextView::markdown(id, text.to_string()).selectable(false);
        self.follow.dress(view).markdown_extensions(extensions).into_any_element()
    }

    fn render_tags(&self, at: At, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let shown = &self.shown[at.lane][at.card];
        let rules = &self.style.rules;
        let tags: &[String] = if rules.move_tags && rules.show_tags { &shown.face.tags } else { &[] };
        let date = shown.face.date.as_ref().filter(|_| rules.move_dates && rules.show_dates);
        let time = shown.face.time.as_ref().filter(|_| rules.move_dates && rules.show_dates);
        if tags.is_empty() && date.is_none() && time.is_none() {
            return None;
        }
        let pill = |color: Hsla| {
            div().px(px(7.)).h(px(19.)).flex().items_center().gap(px(4.)).rounded(px(9.5)).text_size(px(11.5)).bg(Hsla { a: 0.18, ..color }).text_color(color)
        };
        let date = date.map(|d| {
            let day = when::parse_date(&self.style.date, d);
            let mut text = day.map_or_else(|| d.clone(), |day| when::format(&self.style.date_shown, day, Default::default()));
            if let Some(day) = day.filter(|_| self.style.relative) {
                let days = (day - Local::now().date_naive()).num_days();
                let left = match days {
                    0 => t!("today").to_string(),
                    1 => t!("tomorrow").to_string(),
                    -1 => t!("yesterday").to_string(),
                    n => tyrus_ui::i18n::fill(if n > 0 { t!("in {n} days") } else { t!("{n} days ago") }, &[("n", &n.abs().to_string())]),
                };
                text = format!("{text} · {left}");
            }
            (IconName::Calendar, text, false)
        });
        let time = time.map(|t| (IconName::Clock, t.clone(), true));
        Some(
            div()
                .flex()
                .flex_wrap()
                .gap(px(5.))
                .mt(px(8.))
                .children(date.into_iter().chain(time).map(|(glyph, text, time)| {
                    pill(p.text_secondary)
                        .id(("card-when", usize::from(time)))
                        .cursor_pointer()
                        .child(icon(glyph, px(11.), p.text_secondary))
                        .child(text)
                        .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                            cx.stop_propagation();
                            this.pick(time, super::PickFor::Card(at), e.position(), window, cx);
                        }))
                }))
                .children(tags.iter().enumerate().map(|(i, tag)| {
                    let find = tag.to_lowercase();
                    pill(ink(Some(of_letters(&find)), p.dark))
                        .id(("card-tag", i))
                        .cursor_pointer()
                        .child(tag.clone())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.query = find.clone();
                            this.search = None;
                            this.toggle_search(window, cx);
                        }))
                }))
                .into_any_element(),
        )
    }

    fn render_card(&mut self, at: At, width: f32, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        if matches!(&self.edit, Some(Edit { what: What::Card(a, _), .. }) if *a == at) {
            return self.render_edit(p, cx);
        }
        let shown = &self.shown[at.lane][at.card];
        let (done, title, body, len) = (shown.done, shown.face.title.clone(), shown.face.body.clone(), shown.find.len());
        let heights = self.heights.clone();
        let places = self.places.clone();
        // out of sight: only its height
        let view = self.list_scrolls[at.lane].bounds();
        let measured = self.heights.borrow().get(&at).filter(|(l, _)| *l == len).map(|(_, h)| *h);
        if let Some(h) = measured
            && let Some(b) = self.last_places.get(&at)
            && view.size.height > px(0.)
            && (b.bottom() < view.top() - px(MARGIN) || b.top() > view.bottom() + px(MARGIN))
        {
            return div()
                .h(h)
                .flex_none()
                .on_prepaint(move |b, window, _| {
                    places.borrow_mut().cards.insert(at, b);
                    // the list jumped: it is in sight now
                    if b.bottom() > view.top() && b.top() < view.bottom() {
                        window.request_animation_frame();
                    }
                })
                .into_any_element();
        }
        let more = !body.is_empty();
        let name: SharedString = if title.is_empty() { body.clone().into() } else { title.clone().into() };
        let title = (!title.is_empty()).then(|| {
            let text = self.markdown(at, "title", &title, cx);
            div()
                .text_color(if done { p.text_tertiary } else { p.accent })
                .font_weight(FontWeight::MEDIUM)
                .when(more, |d| d.pb(px(4.)).mb(px(6.)).border_b_1().border_dashed().border_color(p.border))
                .child(text)
        });
        let body = more.then(|| self.markdown(at, "body", &body, cx));
        let tags = self.render_tags(at, p, cx);
        let dragged = Dragged { drag: Drag::Card(at, None), title: name, width: px(width - 18.) };
        let group = SharedString::from(format!("card-{}-{}", at.lane, at.card));
        let check = self.style.check_boxes.then(|| {
            div()
                .id("card-check")
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(16.))
                .mt(px(2.))
                .rounded(px(4.))
                .border_1()
                .border_color(if done { p.accent } else { p.text_tertiary })
                .when(done, |d| d.bg(p.accent).child(icon(IconName::Check, px(12.), p.accent_text)))
                .cursor_pointer()
                .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    if e.modifiers().control {
                        return this.archive(cx, |b| b.take(at).into_iter().collect());
                    }
                    this.change(cx, |b| {
                        if let Some(c) = b.card_mut(at) {
                            c.set_done(!c.done());
                        }
                    });
                }))
        });
        div()
            .id(group.clone())
            .group(group.clone())
            .flex_none()
            .relative()
            .flex()
            .items_start()
            .gap(px(8.))
            .px(px(11.))
            .py(px(9.))
            .rounded(px(9.))
            .bg(p.card_bg)
            .border_1()
            .border_color(p.border)
            .hover(|s| s.border_color(p.selection_border))
            .text_size(px(13.))
            .line_height(relative(1.45))
            .text_color(if done { p.text_tertiary } else { p.text })
            .children(check)
            .child(div().flex_1().min_w_0().children(title).children(body).children(tags))
            .child(
                div().absolute().top(px(5.)).right(px(4.)).rounded(px(6.)).bg(p.card_bg).opacity(0.).group_hover(group, |s| s.opacity(1.)).child(
                    icon_button("card-menu", IconName::EllipsisVertical).size(px(22.)).on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        cx.stop_propagation();
                        this.open_menu(Page::Card(at), e.position(), cx);
                    })),
                ),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_menu(Page::Card(at), e.position, cx);
                }),
            )
            .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                if e.click_count() == 2 {
                    this.edit_card(at, window, cx);
                }
            }))
            .on_drag(dragged, |d, _, _, cx| cx.new(|_| Ghost(d.clone())))
            .on_prepaint(move |b, _, _| {
                places.borrow_mut().cards.insert(at, b);
                heights.borrow_mut().insert(at, (len, b.size.height));
            })
            .into_any_element()
    }

    /// The box a card or a list's title is written in.
    fn render_edit(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let Some(edit) = &self.edit else { return div().into_any_element() };
        let places = self.places.clone();
        let lane = matches!(edit.what, What::Lane(..) | What::NewLane(_));
        let new = matches!(edit.what, What::New { .. } | What::NewLane(_));
        let complete = edit.complete;
        div()
            .id("board-edit")
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(6.))
            .rounded(px(9.))
            .bg(p.card_bg)
            .border_1()
            .border_color(p.accent)
            .text_size(px(13.))
            .child(Textarea::new(&edit.input).appearance(false).bordered(false))
            .when(lane, |d| {
                d.child(
                    div()
                        .id("board-complete")
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(6.))
                        .text_size(px(12.))
                        .text_color(p.text_secondary)
                        .cursor_pointer()
                        .child(
                            div()
                                .size(px(15.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(4.))
                                .border_1()
                                .border_color(if complete { p.accent } else { p.text_tertiary })
                                .when(complete, |d| d.bg(p.accent).child(icon(IconName::Check, px(11.), p.accent_text))),
                        )
                        .child(t!("Cards in this list are done"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(e) = &mut this.edit {
                                e.complete = !e.complete;
                            }
                            cx.notify();
                        })),
                )
            })
            .when(new, |d| {
                let button = |id: &'static str, label: &'static str, main: bool| {
                    div()
                        .id(id)
                        .px(px(10.))
                        .h(px(24.))
                        .flex()
                        .items_center()
                        .rounded(px(6.))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .map(|d| if main { d.bg(p.accent).text_color(p.accent_text) } else { d.text_color(p.text_secondary).hover(|s| s.bg(p.hover)) })
                        .child(label)
                };
                d.child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(
                            button("board-add", if lane { t!("Add list") } else { t!("Add card") }, true)
                                .on_click(cx.listener(|this, _, window, cx| this.enter(window, cx))),
                        )
                        .child(button("board-cancel", t!("Cancel"), false).on_click(cx.listener(|this, _, window, cx| this.cancel(window, cx)))),
                )
            })
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                // a click into the calendar belongs to the card
                if this.picker.is_none() {
                    this.finish(cx);
                }
            }))
            .on_prepaint(move |b, _, _| places.borrow_mut().edit = Some(b))
            .into_any_element()
    }

    fn count(&self, lane: usize, p: &Palette) -> Div {
        let (n, max) = (self.board.lanes[lane].cards.len(), self.board.lanes[lane].name().1);
        let over = max.is_some_and(|m| n > m);
        div()
            .flex_none()
            .text_size(px(12.))
            .text_color(if over { p.danger } else { p.text_secondary })
            .when(over, |d| d.font_weight(FontWeight::BOLD))
            .child(max.map_or_else(|| n.to_string(), |m| format!("{n}/{m}")))
    }

    fn render_lane(&mut self, lane: usize, p: &Palette, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let l = &self.board.lanes[lane];
        let name = SharedString::from(l.name().0.to_string());
        let hue = hue(&name, l.complete());
        let color = ink(hue, p.dark);
        let width = self.style.lane_width;
        let collapsed = self.board.collapsed(lane);
        let places = self.places.clone();
        let dragged = Dragged { drag: Drag::Lane(lane, None), title: name.clone(), width: px(width) };
        let over = matches!(self.drag, Some(Drag::Card(_, Some(to))) if to.lane == lane);
        let frame = div()
            .id(("lane", lane))
            .flex()
            .flex_col()
            .flex_none()
            .max_h_full()
            .rounded(px(10.))
            .overflow_hidden()
            .border_1()
            .border_color(if over { p.accent } else { p.border })
            .bg(p.tile_bg)
            .on_prepaint(move |b, _, _| {
                places.borrow_mut().lanes.insert(lane, b);
            });
        let fold = move |this: &mut Self, _: &ClickEvent, _: &mut Window, cx: &mut Context<Self>| {
            cx.stop_propagation();
            let on = !this.board.collapsed(lane);
            this.finish(cx);
            this.change(cx, |b| b.set_collapsed(lane, on));
        };
        let menu = cx.listener(move |this, e: &MouseDownEvent, _, cx| {
            cx.stop_propagation();
            this.open_menu(Page::Lane(lane), e.position, cx);
        });
        if collapsed {
            return frame
                .w(px(COLLAPSED))
                .items_center()
                .gap(px(8.))
                .py(px(10.))
                .cursor_pointer()
                .child(icon(names::CHEVRON_RIGHT, px(14.), p.text_secondary))
                .child(upright(&name.to_uppercase(), color, window, cx))
                .child(self.count(lane, p))
                .on_click(cx.listener(fold))
                .on_mouse_down(MouseButton::Right, menu)
                .on_drag(dragged, |d, _, _, cx| cx.new(|_| Ghost(d.clone())))
                .into_any_element();
        }
        let editing = matches!(&self.edit, Some(Edit { what: What::Lane(n, _), .. }) if *n == lane);
        let header = if editing {
            div().p(px(6.)).child(self.render_edit(p, cx)).into_any_element()
        } else {
            div()
                .id("lane-header")
                .flex()
                .flex_none()
                .items_center()
                .gap(px(6.))
                .h(px(38.))
                .pl(px(8.))
                .pr(px(5.))
                .border_b_1()
                .border_color(p.border)
                .cursor_grab()
                .child(icon_button("lane-fold", names::CHEVRON_DOWN).size(px(20.)).on_click(cx.listener(fold)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(name),
                )
                .child(self.count(lane, p))
                .child(icon_button("lane-menu", IconName::EllipsisVertical).size(px(24.)).on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    this.open_menu(Page::Lane(lane), e.position(), cx);
                })))
                .on_mouse_down(MouseButton::Right, menu)
                .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| {
                    if e.click_count() == 2 {
                        this.edit_lane(lane, window, cx);
                    }
                }))
                .on_drag(dragged, |d, _, _, cx| cx.new(|_| Ghost(d.clone())))
                .into_any_element()
        };
        let add = {
            let writing = matches!(&self.edit, Some(Edit { what: What::New { lane: n, .. }, .. }) if *n == lane);
            let place = div().flex_none().px(px(8.)).py(px(7.));
            if writing {
                place.child(self.render_edit(p, cx))
            } else {
                let top = self.style.prepend;
                place.child(
                    div()
                        .id("lane-add")
                        .flex()
                        .items_center()
                        .justify_center()
                        .gap(px(6.))
                        .h(px(30.))
                        .rounded(px(8.))
                        .text_size(px(12.5))
                        .text_color(p.text_secondary)
                        .cursor_pointer()
                        .hover(|s| s.bg(p.hover).text_color(p.text))
                        .child(icon(IconName::Plus, px(14.), p.text_secondary))
                        .child(t!("Add a card"))
                        .on_click(cx.listener(move |this, _, window, cx| this.start(What::New { lane, top }, window, cx))),
                )
            }
        };
        let mut rows: Vec<AnyElement> = Vec::new();
        let moving = match self.drag {
            Some(Drag::Card(from, to)) => Some((from, to)),
            _ => None,
        };
        let gap = moving.and_then(|(from, to)| Some((to.filter(|t| t.lane == lane)?.card, self.heights.borrow().get(&from).map_or(px(48.), |(_, h)| *h))));
        let hole = |h: Pixels| div().h(h).flex_none().rounded(px(9.)).border_1().border_dashed().border_color(p.accent).bg(p.hover).into_any_element();
        let len = self.shown[lane].len();
        for card in 0..len {
            let at = At { lane, card };
            if let Some((to, h)) = gap
                && to == card
            {
                rows.push(hole(h));
            }
            let editing = matches!(&self.edit, Some(Edit { what: What::Card(a, _), .. }) if *a == at);
            let hidden = !self.query.is_empty() && !self.shown[lane][card].find.contains(&self.query) && !editing;
            if hidden || moving.is_some_and(|(from, to)| from == at && to.is_some()) {
                continue;
            }
            rows.push(self.render_card(at, width, p, cx));
        }
        if let Some((to, h)) = gap
            && to >= len
        {
            rows.push(hole(h));
        }
        let list = div()
            .id("lane-cards")
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(8.))
            .pt(px(8.))
            .pb(px(2.))
            .min_h(px(10.))
            .overflow_y_scroll()
            .track_scroll(&self.list_scrolls[lane])
            .children(rows);
        let top = self.style.prepend;
        frame
            .w(px(width))
            .child(header)
            .map(|d| if top { d.child(add).child(list) } else { d.child(list).child(add) })
            .into_any_element()
    }

    fn render_search(&self, p: &Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (input, _) = self.search.as_ref()?;
        let found = self.shown.iter().flatten().filter(|s| s.find.contains(&self.query)).count();
        Some(
            div()
                .flex()
                .flex_none()
                .items_center()
                .gap(px(8.))
                .mx(px(10.))
                .mt(px(8.))
                .px(px(10.))
                .h(px(30.))
                .rounded(px(8.))
                .bg(p.tile_bg)
                .border_1()
                .border_color(p.border)
                .text_size(px(13.))
                .child(icon(names::SEARCH, px(13.), p.text_tertiary))
                .child(div().flex_1().child(Input::new(input).appearance(false).bordered(false).focus_bordered(false)))
                .when(!self.query.is_empty(), |d| d.child(div().text_color(p.text_tertiary).child(found.to_string())))
                .child(icon_button("board-search-close", names::CLOSE).size(px(20.)).on_click(cx.listener(|this, _, w, cx| this.toggle_search(w, cx))))
                .into_any_element(),
        )
    }
}

impl Render for BoardView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *Theme::get(cx).palette();
        if !cx.has_active_drag() {
            self.drag = None;
        } else if self.drag.is_some() {
            self.scroll_along(window);
        }
        self.last_places = std::mem::take(&mut *self.places.borrow_mut()).cards;
        let width = self.style.lane_width;
        let hole = || {
            let d = div().w(px(width)).h(px(160.)).flex_none().rounded(px(10.));
            d.border_1().border_dashed().border_color(p.accent).bg(p.hover).into_any_element()
        };
        let moving = match self.drag {
            Some(Drag::Lane(from, Some(to))) => Some((from, to)),
            _ => None,
        };
        let new_at = match &self.edit {
            Some(Edit { what: What::NewLane(at), .. }) => Some(*at),
            _ => None,
        };
        let mut lanes: Vec<AnyElement> = Vec::new();
        let len = self.board.lanes.len();
        for lane in 0..=len {
            if moving.is_some_and(|(_, to)| to == lane) {
                lanes.push(hole());
            }
            if new_at == Some(lane) {
                lanes.push(div().w(px(self.style.lane_width)).flex_none().child(self.render_edit(&p, cx)).into_any_element());
            }
            if lane < len && moving.is_none_or(|(from, _)| from != lane) {
                lanes.push(self.render_lane(lane, &p, window, cx));
            }
        }
        if new_at.is_none() {
            lanes.push(
                div()
                    .id("board-add-lane")
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(38.))
                    .px(px(14.))
                    .rounded(px(10.))
                    .border_1()
                    .border_dashed()
                    .border_color(p.border)
                    .text_size(px(12.5))
                    .text_color(p.text_secondary)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.hover).text_color(p.text))
                    .child(icon(IconName::Plus, px(14.), p.text_secondary))
                    .child(t!("Add a list"))
                    .on_click(cx.listener(|this, _, window, cx| this.new_lane(window, cx)))
                    .into_any_element(),
            );
        }
        let trouble = self.trouble.clone().map(|text| {
            div()
                .id("board-trouble")
                .flex_none()
                .mx(px(10.))
                .mt(px(8.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(8.))
                .bg(Hsla { a: 0.12, ..p.danger })
                .text_size(px(12.))
                .text_color(p.text)
                .cursor_pointer()
                .child(text)
                .on_click(cx.listener(|this, _, _, cx| {
                    this.trouble = None;
                    cx.notify();
                }))
        });
        let search = self.render_search(&p, cx);
        let menu = self.render_menu(&p, cx);
        let picker = self.render_picker(&p, cx);
        div()
            .id("board")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &Cancel, window, cx| this.cancel(window, cx)))
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.step(true, cx)))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.step(false, cx)))
            .on_action(cx.listener(|this, _: &Find, window, cx| this.toggle_search(window, cx)))
            .on_drag_move(cx.listener(|this, e: &DragMoveEvent<Dragged>, _, cx| {
                let what = e.drag(cx).drag;
                this.dragged_over(what, e.event.position, cx);
            }))
            .on_drop(cx.listener(|this, _: &Dragged, _, cx| this.dropped(cx)))
            .children(search)
            .children(trouble)
            .child(
                div()
                    .id("board-lanes")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_start()
                    .gap(px(10.))
                    .p(px(10.))
                    .overflow_x_scroll()
                    .track_scroll(&self.scroll)
                    .children(lanes),
            )
            .children(menu)
            .children(picker)
    }
}
