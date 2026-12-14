//! The Extensions page: Zed's theme and icon theme extensions, as a list to read rather than a wall of cards.
//!
//! Search, three tabs (Themes, Icon themes, Installed) with a marker that slides under the chosen one, and one entry per
//! extension: its name, author, downloads and description, and what can be done with it. Nothing is shown that isn't
//! known: an extension gets a preview once it is installed (a small terminal in the theme's colours, or a few files in
//! the icon theme's icons). Resting on a theme chip previews it on the whole window; moving away puts the applied
//! theme back, a click keeps it.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tyrus_ui::icons::{IconName, icon};
use tyrus_ui::look::Palette;
use tyrus_ui::motion::{Clock, Motion, springs};
use tyrus_ui::{Theme, t};

use crate::extension::Installed;
use crate::icon_image::icon_img;
use crate::icon_theme::IconTheme;
use crate::registry::{CatalogEntry, short_count};
use crate::store::{self, BUILTIN_ID, CatalogStatus, Op, Peek, ThemeEntry, ZedStore};
use crate::theme::Swatch;

/// The widest the list gets, and the page width from which it runs in two columns.
const CONTENT_W: f32 = 1040.;
const TWO_COLUMNS: f32 = 820.;
const THUMB: (f32, f32) = (132., 80.);
/// Entries shown at first and added by "Show more".
const PAGE: usize = 48;
/// How long the pointer rests on a theme chip before the window previews it.
const PREVIEW_DELAY: Duration = Duration::from_millis(380);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Tab {
    Themes,
    IconThemes,
    Installed,
}

impl Tab {
    const ALL: [Tab; 3] = [Tab::Themes, Tab::IconThemes, Tab::Installed];

    fn index(self) -> usize {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }

    fn label(self) -> &'static str {
        match self {
            Tab::Themes => t!("Themes"),
            Tab::IconThemes => t!("Icon themes"),
            Tab::Installed => t!("Installed"),
        }
    }
}


/// One extension's fixed facts (what changes while it shows is read from the store at render).
#[derive(Clone, Debug)]
struct Card {
    id: SharedString,
    name: SharedString,
    author: SharedString,
    description: SharedString,
    version: SharedString,
    downloads: Option<u64>,
    themes: bool,
    icons: bool,
    builtin: bool,
}

impl Card {
    fn from_catalog(e: &CatalogEntry) -> Self {
        Card {
            id: e.id.clone().into(),
            name: e.name.clone().into(),
            author: e.author().to_string().into(),
            description: e.description.clone().into(),
            version: e.version.clone().into(),
            downloads: Some(e.download_count),
            themes: e.has_themes(),
            icons: e.has_icon_themes(),
            builtin: false,
        }
    }

    fn from_installed(i: &Installed, catalog: Option<&CatalogEntry>) -> Self {
        let m = &i.manifest;
        Card {
            id: m.id.clone().into(),
            name: m.name.clone().into(),
            author: m.authors.first().map(|a| a.split('<').next().unwrap_or(a).trim().to_string()).unwrap_or_default().into(),
            description: m.description.clone().unwrap_or_default().into(),
            version: m.version.clone().into(),
            downloads: catalog.map(|c| c.download_count),
            themes: !i.themes.is_empty(),
            icons: !i.icon_themes.is_empty(),
            builtin: false,
        }
    }

    fn builtin() -> Self {
        Card {
            id: BUILTIN_ID.into(),
            name: "Tyrus".into(),
            author: "Tyrus".into(),
            description: t!("Tyrus's own night and day themes. Always here, even offline.").into(),
            version: env!("CARGO_PKG_VERSION").into(),
            downloads: None,
            themes: true,
            icons: false,
            builtin: true,
        }
    }

    fn matches(&self, q: &str) -> bool {
        q.is_empty()
            || [&self.name, &self.id, &self.author, &self.description].iter().any(|s| s.to_lowercase().contains(q))
    }
}

fn build_cards(s: &ZedStore, tab: Tab, q: &str) -> Vec<Card> {
    let mut out = Vec::new();
    match tab {
        Tab::Themes => {
            out.push(Card::builtin());
            out.extend(s.catalog.iter().filter(|e| e.has_themes()).map(Card::from_catalog));
        }
        Tab::IconThemes => out.extend(s.catalog.iter().filter(|e| e.has_icon_themes()).map(Card::from_catalog)),
        Tab::Installed => {
            out.push(Card::builtin());
            out.extend(s.installed.iter().map(|i| Card::from_installed(i, s.catalog.iter().find(|c| c.id == i.id()))));
        }
    }
    out.retain(|c| c.matches(q));
    out
}

pub struct ExtensionsPage {
    focus_handle: FocusHandle,
    search: Entity<InputState>,
    query: String,
    tab: Tab,
    clock: Clock,
    /// The marker under the chosen tab: its place and width.
    marker_x: Motion,
    marker_w: Motion,
    shown: usize,
    bars: HashMap<SharedString, Motion>,
    /// The theme chip the pointer rests on, and the timer that previews it.
    hover_chip: Option<SharedString>,
    preview_task: Option<Task<()>>,
    cards: Rc<Vec<Card>>,
    cards_key: Option<(u64, Tab, String)>,
    scroll: ScrollHandle,
    /// The page's width last frame (one column or two).
    width: Rc<Cell<f32>>,
    _subs: Vec<Subscription>,
}

/// How wide a tab is: its label, its count and the room around them.
fn tab_width(label: &str, count: usize) -> f32 {
    label.chars().count() as f32 * 7.4 + count.to_string().len() as f32 * 6.6 + 30.
}

impl ExtensionsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search themes and icon themes")));
        let subs = vec![
            cx.observe_global::<Theme>(|_, cx| cx.notify()),
            cx.observe_global::<ZedStore>(|_, cx| cx.notify()),
            cx.subscribe_in(&search, window, |this, input, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let q = input.read(cx).value().trim().to_lowercase();
                    if q != this.query {
                        this.query = q;
                        this.shown = PAGE;
                        cx.notify();
                    }
                }
            }),
            // closing the page mid-preview puts the applied theme back
            cx.on_release(|_, cx| store::preview_theme(None, cx)),
        ];
        store::ensure_catalog(cx);
        Self {
            focus_handle: cx.focus_handle(),
            search,
            query: String::new(),
            tab: Tab::Themes,
            clock: Clock::new(),
            marker_x: Motion::at(springs::LIVELY, 0.0),
            marker_w: Motion::at(springs::LIVELY, 0.0),
            shown: PAGE,
            bars: HashMap::new(),
            hover_chip: None,
            preview_task: None,
            cards: Rc::new(Vec::new()),
            cards_key: None,
            scroll: ScrollHandle::new(),
            width: Rc::new(Cell::new(1000.)),
            _subs: subs,
        }
    }

    fn set_tab(&mut self, tab: Tab, cx: &mut Context<Self>) {
        if tab == self.tab {
            return;
        }
        self.tab = tab;
        self.shown = PAGE;
        self.scroll.set_offset(point(px(0.), px(0.)));
        if tab != Tab::Installed {
            store::ensure_catalog(cx);
        }
        cx.notify();
    }

    fn refresh_cards(&mut self, cx: &App) {
        let s = cx.global::<ZedStore>();
        let key = (s.generation, self.tab, self.query.clone());
        if self.cards_key.as_ref() != Some(&key) {
            self.cards = Rc::new(build_cards(s, self.tab, &self.query));
            self.cards_key = Some(key);
        }
    }

    fn hover_chip(&mut self, name: SharedString, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            self.hover_chip = Some(name.clone());
            self.preview_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PREVIEW_DELAY).await;
                let _ = this.update(cx, |this, cx| {
                    if this.hover_chip.as_ref() == Some(&name) {
                        store::preview_theme(Some(&name), cx);
                    }
                });
            }));
        } else if self.hover_chip.as_ref() == Some(&name) {
            self.hover_chip = None;
            self.preview_task = None;
            store::preview_theme(None, cx);
        }
        cx.notify();
    }
}

impl Focusable for ExtensionsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

/// Everything an entry needs from the store right now.
struct Live {
    installed: Option<Arc<Installed>>,
    op: Option<Op>,
    update: Option<SharedString>,
    themes: Vec<ThemeEntry>,
    icon_themes: Vec<Arc<IconTheme>>,
    applied_icons: SharedString,
    /// The themes come from a preview: the extension isn't installed.
    preview_only: bool,
    /// The preview is being read.
    reading: bool,
}

fn live(s: &ZedStore, id: &str) -> Live {
    let installed = s.installed(id).cloned();
    let peek = if installed.is_none() && id != BUILTIN_ID { s.peek(id).cloned() } else { None };
    let (themes, icon_themes, preview_only) = match (&installed, &peek) {
        (Some(i), _) => (s.themes_of(id), i.icon_themes.clone(), false),
        (None, Some(Peek::Ready(i, entries))) => (entries.as_ref().clone(), i.icon_themes.clone(), true),
        _ if id == BUILTIN_ID => (s.themes_of(id), Vec::new(), false),
        _ => (Vec::new(), Vec::new(), false),
    };
    Live {
        op: s.ops.get(id).cloned(),
        update: s.update_for(id).map(|c| c.version.clone().into()),
        themes,
        icon_themes,
        applied_icons: s.applied_icons().to_string().into(),
        preview_only,
        reading: matches!(peek, Some(Peek::Waiting)),
        installed,
    }
}

/// A short name for a theme inside its family ("Catppuccin Mocha" in "Catppuccin" is "Mocha").
fn short_name<'a>(name: &'a str, family: &str) -> &'a str {
    name.strip_prefix(family).map(str::trim).filter(|s| !s.is_empty()).unwrap_or(name)
}

/// A text button. `primary` fills it with the accent; the others are a quiet outline.
fn button(id: impl Into<ElementId>, label: &str, primary: bool, p: &Palette) -> Stateful<Div> {
    let pressed = p.pressed;
    let hover = if primary { Hsla { l: (p.accent.l + if p.dark { 0.06 } else { -0.06 }).clamp(0., 1.), ..p.accent } } else { p.hover };
    div()
        .id(id.into())
        .flex()
        .flex_none()
        .items_center()
        .h(px(28.))
        .px(px(12.))
        .rounded(px(7.))
        .when(primary, |d| d.bg(p.accent).text_color(p.accent_text).font_weight(FontWeight::MEDIUM))
        .when(!primary, |d| d.border_1().border_color(p.border).text_color(p.text))
        .text_size(px(12.5))
        .cursor_pointer()
        .hover(move |s| s.bg(hover))
        .active(move |s| s.bg(pressed))
        .child(label.to_string())
}

/// A theme as a very small terminal: its window strip, a prompt, a line of output and its colours. Every filled part
/// rounds its own outer corners (GPUI clips to rectangles), so it can sit in any rounded frame.
pub fn theme_thumb(sw: &Swatch, mono: SharedString, radius: f32) -> AnyElement {
    let [red, green, yellow, blue, magenta, cyan] = sw.ansi;
    let span = |text: &'static str, c: Hsla| div().flex_none().text_color(c).child(text);
    let dot = |c: Hsla| div().size(px(6.)).rounded_full().bg(c);
    div()
        .size_full()
        .flex()
        .flex_col()
        .rounded(px(radius))
        .bg(sw.terminal_bg)
        .child(
            div()
                .h(px(16.))
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(8.))
                .rounded_t(px(radius))
                .bg(sw.background)
                .border_b_1()
                .border_color(sw.border)
                .child(dot(red))
                .child(dot(yellow))
                .child(dot(green))
                .child(div().ml(px(6.)).w(px(34.)).h(px(7.)).rounded(px(3.)).bg(sw.surface).border_1().border_color(Hsla { a: 0.6, ..sw.accent })),
        )
        .child(
            div()
                .flex_1()
                .flex()
                .flex_col()
                .gap(px(2.))
                .px(px(9.))
                .pt(px(6.))
                .font_family(mono)
                .text_size(px(10.))
                .line_height(px(13.))
                .whitespace_nowrap()
                .overflow_hidden()
                .child(div().flex().child(span("❯ ", sw.accent)).child(span("cargo ", sw.terminal_fg)).child(span("run", blue)))
                .child(div().flex().child(span("ok ", green)).child(span("2 warn ", yellow)).child(span("main", magenta)))
                .child(
                    div()
                        .pt(px(4.))
                        .flex()
                        .items_center()
                        .gap(px(3.))
                        .children(sw.ansi.iter().map(|c| div().w(px(14.)).h(px(6.)).rounded(px(2.)).bg(*c)))
                        .child(div().ml(px(2.)).w(px(5.)).h(px(10.)).bg(cyan)),
                ),
        )
        .into_any_element()
}

/// A few files in an icon theme's icons.
fn icon_thumb(it: &IconTheme, p: &Palette) -> AnyElement {
    use std::path::Path;
    let names = ["src", "main.rs", "Cargo.toml", "index.ts", "package.json", "style.css", "README.md", "logo.png"];
    div()
        .size_full()
        .rounded(px(5.))
        .bg(Hsla { a: if p.dark { 0.05 } else { 0.04 }, ..p.text })
        .p(px(8.))
        .flex()
        .flex_wrap()
        .content_center()
        .justify_center()
        .gap(px(8.))
        .children(names.iter().enumerate().filter_map(|(i, n)| it.icon_for(Path::new(n), i == 0, false)).map(|f| icon_img(f, px(20.))))
        .into_any_element()
}

impl ExtensionsPage {
    fn render_header(&mut self, now: f64, animate: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let s = cx.global::<ZedStore>();
        let status = s.status.clone();
        let fetched_at = s.fetched_at;
        let counts = [
            1 + s.catalog.iter().filter(|e| e.has_themes()).count(),
            s.catalog.iter().filter(|e| e.has_icon_themes()).count(),
            1 + s.installed.len(),
        ];

        let status_line: AnyElement = match &status {
            CatalogStatus::Loading => div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(p.text_secondary)
                .child(icon(IconName::LoaderCircle, px(13.), p.accent).with_transformation(Transformation::rotate(radians((now * 5.0) as f32))))
                .child(t!("Updating the library…"))
                .into_any_element(),
            CatalogStatus::Failed(_) => div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_color(p.text_secondary)
                .child(icon(IconName::CloudOff, px(13.), p.danger))
                .child(t!("Offline"))
                .into_any_element(),
            _ => div()
                .text_color(p.text_tertiary)
                .when_some(fetched_at, |d, at| d.child(tyrus_ui::i18n::fill(t!("Updated {when}"), &[("when", &ago(at))])))
                .into_any_element(),
        };

        // the marker slides under the chosen tab and takes its width
        let widths: Vec<f32> = Tab::ALL.iter().zip(counts).map(|(t, n)| tab_width(t.label(), n)).collect();
        let ix = self.tab.index();
        let gap = 4.;
        let left: f32 = widths[..ix].iter().map(|w| w + gap).sum();
        self.marker_x.set_target(left, now, animate);
        self.marker_w.set_target(widths[ix], now, animate);
        let (mx, mw) = (self.marker_x.value(now), self.marker_w.value(now));
        let tabs = div()
            .relative()
            .flex()
            .gap(px(gap))
            .children(Tab::ALL.iter().enumerate().map(|(i, tab)| {
                let tab = *tab;
                let active = tab == self.tab;
                div()
                    .id(("ext-tab", i))
                    .w(px(widths[i]))
                    .h(px(38.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(px(7.))
                    .cursor_pointer()
                    .text_size(px(13.))
                    .when(active, |d| d.font_weight(FontWeight::MEDIUM))
                    .text_color(if active { p.text } else { p.text_secondary })
                    .when(!active, |d| d.hover(move |s| s.text_color(p.text)))
                    .child(tab.label())
                    .child(div().text_size(px(11.)).text_color(p.text_tertiary).child(counts[i].to_string()))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| this.set_tab(tab, cx)))
            }))
            .child(div().absolute().bottom(px(-1.)).left(px(mx)).w(px(mw)).h(px(2.)).rounded_full().bg(p.accent));

        let refresh = tyrus_ui::widgets::icon_button("ext-refresh", IconName::RefreshCw)
            .tooltip(t!("Refresh the library"))
            .disabled(status == CatalogStatus::Loading)
            .on_click(|_, _, cx| store::refresh_catalog(cx));
        let search = div()
            .w(px(280.))
            .h(px(30.))
            .flex()
            .items_center()
            .gap(px(6.))
            .pl(px(9.))
            .pr(px(4.))
            .rounded(px(7.))
            .bg(p.tile_bg)
            .border_1()
            .border_color(p.divider)
            .text_sm()
            .child(icon(IconName::Search, px(14.), p.text_tertiary))
            .child(div().flex_1().child(Input::new(&self.search).appearance(false).bordered(false).focus_bordered(false).cleanable(true)));

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_size(px(24.)).line_height(px(30.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(t!("Extensions")))
                            .child(div().text_sm().text_color(p.text_secondary).child(t!("Themes and icon themes from Zed's extension library"))),
                    )
                    .child(div().flex_1())
                    .child(div().flex().items_center().gap(px(6.)).child(search).child(refresh)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(p.divider)
                    .child(tabs)
                    .child(div().flex_1())
                    .child(div().text_xs().child(status_line)),
            )
            .into_any_element()
    }

    fn render_banner(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let p = *Theme::get(cx).palette();
        let s = cx.global::<ZedStore>();
        let CatalogStatus::Failed(err) = &s.status else { return None };
        if s.catalog.is_empty() || self.tab == Tab::Installed {
            return None;
        }
        let when = s.fetched_at.map(ago).unwrap_or_default();
        Some(
            div()
                .mt(px(16.))
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(8.))
                .bg(Hsla { a: 0.08, ..p.danger })
                .border_1()
                .border_color(Hsla { a: 0.30, ..p.danger })
                .text_size(px(12.5))
                .text_color(p.text)
                .child(icon(IconName::CloudOff, px(15.), p.danger))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(tyrus_ui::i18n::fill(t!("Can't reach Zed's library; showing the list saved {when}."), &[("when", &when)]))
                        .child(div().text_size(px(11.)).text_color(p.text_tertiary).truncate().child(err.clone())),
                )
                .child(button("ext-retry", t!("Retry"), false, &p).on_click(|_, _, cx| store::refresh_catalog(cx)))
                .into_any_element(),
        )
    }

    fn render_body(&mut self, now: f64, animate: bool, width: f32, cx: &mut Context<Self>) -> (AnyElement, bool) {
        let p = *Theme::get(cx).palette();
        let (status, catalog_empty) = {
            let s = cx.global::<ZedStore>();
            (s.status.clone(), s.catalog.is_empty())
        };
        let cards = self.cards.clone();
        let waiting = self.tab != Tab::Installed && catalog_empty;
        let two = width >= TWO_COLUMNS;
        let col_w = if two { ((width - 40.) / 2.).floor() } else { width };
        let grid = || div().flex().flex_wrap().gap_x(px(40.));

        // the library isn't here yet: quiet placeholder rows while it loads, a way out when it can't come
        if waiting && matches!(status, CatalogStatus::Loading | CatalogStatus::Idle) {
            let pulse = if animate { 0.55 + 0.45 * (now * std::f64::consts::TAU / 1.4).sin().abs() as f32 } else { 0.8 };
            let builtin = cards.iter().find(|c| c.builtin).cloned().map(|c| self.render_entry(&c, now, animate, col_w, cx));
            let el = grid().children(builtin).children((0..7).map(|i| skeleton(i, pulse, col_w, &p)));
            return (el.into_any_element(), animate);
        }
        if waiting && let CatalogStatus::Failed(err) = &status {
            let builtin = cards.iter().find(|c| c.builtin).cloned().map(|c| self.render_entry(&c, now, animate, col_w, cx));
            let el = div().flex().flex_col().children(builtin).child(empty_state(
                t!("Zed's library is out of reach"),
                &format!("{} {}", t!("Check the connection and try again. Installed themes keep working."), err),
                Some(button("ext-retry-big", t!("Try again"), true, &p).on_click(|_, _, cx| store::refresh_catalog(cx)).into_any_element()),
                &p,
            ));
            return (el.into_any_element(), false);
        }
        if cards.is_empty() {
            let msg = if self.query.is_empty() {
                t!("Nothing here yet").to_string()
            } else {
                tyrus_ui::i18n::fill(t!("No matches for “{query}”"), &[("query", &self.query)])
            };
            let hint = if self.tab == Tab::Installed {
                t!("Install a theme from the Themes tab and it shows up here.")
            } else {
                t!("Try another word, or look in the other tab.")
            };
            return (empty_state(&msg, hint, None, &p), false);
        }

        let total = cards.len();
        let shown = self.shown.min(total);
        // the entries on show get read for their previews (once; a few at a time)
        let wants: Vec<(SharedString, SharedString)> = {
            let s = cx.global::<ZedStore>();
            cards.iter().take(shown).filter(|c| !c.builtin && s.installed(&c.id).is_none() && s.peek(&c.id).is_none()).map(|c| (c.id.clone(), c.version.clone())).collect()
        };
        if !wants.is_empty() {
            cx.defer(move |cx| {
                for (id, version) in wants {
                    store::want_peek(&id, &version, cx);
                }
            });
        }
        let mut moving = false;
        let mut list = grid();
        for card in cards.iter().take(shown) {
            list = list.child(self.render_entry(card, now, animate, col_w, cx));
            moving |= self.bars.get(&card.id).is_some_and(|b| b.running(now));
        }
        let more = (shown < total).then(|| {
            div().flex().pt(px(20.)).child(
                button("ext-more", &tyrus_ui::i18n::fill(t!("Show more ({n})"), &[("n", &(total - shown).to_string())]), false, &p)
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.shown += PAGE;
                        cx.notify();
                    })),
            )
        });
        (div().flex().flex_col().child(list).children(more).into_any_element(), moving)
    }

    fn render_entry(&mut self, card: &Card, now: f64, animate: bool, w: f32, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let mono = Theme::get(cx).fonts.mono_family.clone();
        let lv = live(cx.global::<ZedStore>(), &card.id);

        // which of its themes the preview paints: the chip under the pointer, the applied one, one of the window's
        // brightness, the first
        let preview_theme: Option<&ThemeEntry> = lv
            .themes
            .iter()
            .find(|t| self.hover_chip.as_ref() == Some(&t.name))
            .or_else(|| lv.themes.iter().find(|t| t.applied))
            .or_else(|| lv.themes.iter().find(|t| t.dark == p.dark))
            .or(lv.themes.first());
        let preview_icons: Option<&Arc<IconTheme>> = lv
            .icon_themes
            .iter()
            .find(|t| t.name == lv.applied_icons.as_ref())
            .or_else(|| lv.icon_themes.iter().find(|t| t.dark == p.dark))
            .or(lv.icon_themes.first());
        let any_applied = !lv.preview_only
            && (lv.themes.iter().any(|t| t.applied) || lv.icon_themes.iter().any(|t| t.name == lv.applied_icons.as_ref()));
        let preview: Option<AnyElement> = if let Some(t) = preview_theme {
            Some(theme_thumb(&t.swatch, mono, 5.))
        } else if let Some(it) = preview_icons {
            Some(icon_thumb(it, &p))
        } else if lv.reading {
            // the preview is on its way: a quiet, still frame keeps the place (no pulse: it would redraw the page
            // every frame while previews come in)
            Some(div().size_full().rounded(px(5.)).bg(Hsla { a: if p.dark { 0.06 } else { 0.05 }, ..p.text }).into_any_element())
        } else {
            None
        };
        let thumb = preview.map(|el| {
            div()
                .flex_none()
                .w(px(THUMB.0))
                .h(px(THUMB.1))
                .p(px(2.))
                .rounded(px(8.))
                .border_2()
                .border_color(if any_applied { p.accent } else { Hsla { a: 0., ..p.accent } })
                .child(div().size_full().rounded(px(6.)).border_1().border_color(p.border).child(el))
        });

        // name, state, author, version and downloads
        let state: Option<&'static str> = if card.builtin {
            Some(t!("Built-in"))
        } else if lv.installed.is_some() {
            Some(if any_applied { t!("In use") } else { t!("Installed") })
        } else {
            None
        };
        let title = div()
            .flex()
            .items_baseline()
            .gap(px(8.))
            .child(div().min_w_0().truncate().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(card.name.clone()))
            .when_some(state, |d, s| d.child(div().flex_none().text_xs().text_color(if any_applied { p.accent } else { p.text_tertiary }).child(s)));
        let mut facts: Vec<String> = Vec::new();
        if !card.author.is_empty() {
            facts.push(tyrus_ui::i18n::fill(t!("by {author}"), &[("author", &card.author)]));
        }
        if !card.version.is_empty() {
            facts.push(format!("v{}", card.version));
        }
        if let Some(n) = card.downloads {
            facts.push(tyrus_ui::i18n::fill(t!("{n} downloads"), &[("n", &short_count(n))]));
        }
        if card.themes && card.icons {
            facts.push(t!("themes and icons").to_string());
        }
        let meta = div().text_xs().text_color(p.text_tertiary).truncate().child(facts.join(", "));
        let description = div()
            .text_size(px(12.5))
            .line_height(px(18.))
            .text_color(p.text_secondary)
            .line_clamp(2)
            .child(if card.description.is_empty() { SharedString::from(t!("No description.")) } else { card.description.clone() });

        // the themes inside: rest on a chip to see it on the whole window, click to use it (installing it first when
        // it is only a preview)
        let mut chips = div().flex().flex_wrap().gap(px(6.));
        let mut has_chips = false;
        if !lv.themes.is_empty() {
            has_chips = true;
            let family = lv.themes[0].family.clone();
            const MAX_CHIPS: usize = 6;
            for th in lv.themes.iter().take(MAX_CHIPS) {
                let install_first = lv.preview_only.then(|| card.id.clone());
                chips = chips.child(self.theme_chip(th, &family, install_first, &p, cx));
            }
            if lv.themes.len() > MAX_CHIPS {
                chips = chips.child(div().h(px(24.)).px(px(6.)).flex().items_center().text_size(px(11.)).text_color(p.text_tertiary).child(format!("+{}", lv.themes.len() - MAX_CHIPS)));
            }
        }
        if !lv.icon_themes.is_empty() {
            has_chips = true;
            for it in lv.icon_themes.iter().take(6) {
                let applied = !lv.preview_only && it.name == lv.applied_icons.as_ref();
                let name: SharedString = it.name.clone().into();
                let n2 = name.clone();
                let install_first = lv.preview_only.then(|| card.id.clone());
                chips = chips.child(
                    chip_base(SharedString::from(format!("ic-{name}")), applied, &p)
                        .when_some(it.icon_for(std::path::Path::new("x"), true, false), |d, f| d.child(icon_img(f, px(13.))))
                        .child(short_name(&it.name, &it.family).to_string())
                        .on_click(move |_, _, cx| match &install_first {
                            Some(id) => store::install_and_apply_icons(id, &n2, cx),
                            None => store::apply_icon_theme(if applied { "" } else { &n2 }, cx),
                        }),
                );
            }
        }

        // what can be done
        let mut progress: Option<f32> = None;
        let action: AnyElement = match &lv.op {
            Some(Op::Installing(prog)) => {
                let bar = self.bars.entry(card.id.clone()).or_insert_with(|| Motion::at(springs::SMOOTH, 0.0));
                bar.set_target(*prog, now, animate);
                let v = bar.value(now).clamp(0.0, 1.0);
                progress = Some(v);
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(28.))
                    .text_xs()
                    .text_color(p.text_secondary)
                    .child(icon(IconName::LoaderCircle, px(13.), p.accent).with_transformation(Transformation::rotate(radians((now * 5.0) as f32))))
                    .child(tyrus_ui::i18n::fill(t!("Installing… {pct}%"), &[("pct", &((v * 100.0).round() as u32).to_string())]))
                    .into_any_element()
            }
            Some(Op::Removing) => div().h(px(28.)).flex().items_center().text_xs().text_color(p.text_secondary).child(t!("Removing…")).into_any_element(),
            other => {
                let mut row = div().flex().items_center().gap(px(6.));
                if let Some(Op::Failed(err)) = other {
                    let err = err.clone();
                    row = row.child(
                        div()
                            .id(SharedString::from(format!("ext-err-{}", card.id)))
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .text_xs()
                            .text_color(p.danger)
                            .child(icon(IconName::CircleAlert, px(13.), p.danger))
                            .child(t!("Failed"))
                            .tooltip(move |w, cx| tyrus_ui::widgets::tooltip(err.clone(), None, w, cx)),
                    );
                }
                if card.builtin {
                    if any_applied {
                        row = row.child(button("ext-reset", t!("Use rustyfiles' look"), false, &p).on_click(|_, _, cx| store::apply_theme("", cx)));
                    } else {
                        let pick = pick_for(&lv.themes, p.dark);
                        row = row.child(button(SharedString::from(format!("ext-apply-{}", card.id)), t!("Apply"), true, &p).on_click(move |_, _, cx| store::apply_theme(&pick, cx)));
                    }
                } else if lv.installed.is_some() {
                    let id = card.id.clone();
                    row = row.child(button(SharedString::from(format!("ext-rm-{}", card.id)), t!("Remove"), false, &p).on_click(move |_, _, cx| store::remove(&id, cx)));
                    if let Some(v) = &lv.update {
                        let id = card.id.clone();
                        row = row.child(
                            button(SharedString::from(format!("ext-up-{}", card.id)), &tyrus_ui::i18n::fill(t!("Update to {version}"), &[("version", v)]), true, &p)
                                .on_click(move |_, _, cx| store::install(&id, cx)),
                        );
                    } else if !lv.themes.is_empty() && !any_applied {
                        let pick = pick_for(&lv.themes, p.dark);
                        row = row.child(button(SharedString::from(format!("ext-apply-{}", card.id)), t!("Apply"), true, &p).on_click(move |_, _, cx| store::apply_theme(&pick, cx)));
                    } else if !lv.icon_themes.is_empty() && !any_applied {
                        let pick = lv.icon_themes.iter().find(|t| t.dark == p.dark).or(lv.icon_themes.first()).map(|t| t.name.clone()).unwrap_or_default();
                        row = row.child(
                            button(SharedString::from(format!("ext-apply-{}", card.id)), t!("Apply"), true, &p).on_click(move |_, _, cx| store::apply_icon_theme(&pick, cx)),
                        );
                    }
                } else {
                    let id = card.id.clone();
                    let failed = matches!(other, Some(Op::Failed(_)));
                    row = row.child(
                        button(SharedString::from(format!("ext-inst-{}", card.id)), if failed { t!("Retry") } else { t!("Install") }, true, &p)
                            .on_click(move |_, _, cx| store::install(&id, cx)),
                    );
                }
                row.into_any_element()
            }
        };
        if progress.is_none() {
            self.bars.remove(&card.id);
        }

        div()
            .id(SharedString::from(format!("ext-{}", card.id)))
            .relative()
            .w(px(w))
            .py(px(16.))
            .flex()
            .gap(px(16.))
            .border_b_1()
            .border_color(p.divider)
            .children(thumb)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(div().flex().items_start().gap(px(12.)).child(div().flex_1().min_w_0().flex().flex_col().gap(px(3.)).child(title).child(meta)).child(action))
                    .child(description)
                    .when(has_chips, |d| d.child(div().pt(px(4.)).child(chips))),
            )
            .when_some(progress, |d, v| d.child(div().absolute().left_0().bottom(px(-1.)).h(px(2.)).w(px(w * v)).rounded_full().bg(p.accent)))
            .into_any_element()
    }

    /// A chip for one theme of an extension. `install_first` is the extension to install before applying it (the
    /// theme is only a preview).
    fn theme_chip(&self, th: &ThemeEntry, family: &str, install_first: Option<SharedString>, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let name = th.name.clone();
        let sw = th.swatch;
        let applied = th.applied && install_first.is_none();
        let hovered = self.hover_chip.as_ref() == Some(&name);
        let (n_hover, n_click) = (name.clone(), name.clone());
        chip_base(SharedString::from(format!("chip-{name}")), applied || hovered, p)
            .child(
                // a dot split between the theme's background and its accent (each half rounds its own side)
                div()
                    .size(px(12.))
                    .flex()
                    .child(div().w(px(6.)).h_full().rounded_l_full().bg(sw.background))
                    .child(div().w(px(6.)).h_full().rounded_r_full().bg(sw.accent)),
            )
            .child(short_name(&name, family).to_string())
            .on_hover(cx.listener(move |this, h: &bool, _, cx| this.hover_chip(n_hover.clone(), *h, cx)))
            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.hover_chip = None;
                this.preview_task = None;
                match &install_first {
                    Some(id) => {
                        store::preview_theme(None, cx);
                        store::install_and_apply_theme(id, &n_click, cx);
                    }
                    None => store::apply_theme(&n_click, cx),
                }
                cx.notify();
            }))
            .into_any_element()
    }
}

/// The theme to apply when Apply is pressed: one of the window's brightness, else the first.
fn pick_for(themes: &[ThemeEntry], dark: bool) -> String {
    themes.iter().find(|t| t.dark == dark).or(themes.first()).map(|t| t.name.to_string()).unwrap_or_default()
}

fn chip_base(id: SharedString, on: bool, p: &Palette) -> Stateful<Div> {
    let hover = p.hover;
    div()
        .id(id)
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(24.))
        .px(px(8.))
        .rounded(px(6.))
        .text_size(px(11.5))
        .cursor_pointer()
        .border_1()
        .border_color(if on { Hsla { a: 0.7, ..p.accent } } else { p.divider })
        .bg(if on { Hsla { a: 0.12, ..p.accent } } else { p.tile_bg })
        .text_color(if on { p.text } else { p.text_secondary })
        .hover(move |s| s.bg(hover))
}

fn skeleton(i: usize, pulse: f32, w: f32, p: &Palette) -> AnyElement {
    let bar = |w: f32, h: f32| div().w(px(w)).h(px(h)).rounded(px(4.)).bg(Hsla { a: (if p.dark { 0.08 } else { 0.07 }) * pulse, ..p.text });
    div()
        .id(("ext-skeleton", i))
        .w(px(w))
        .py(px(18.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .border_b_1()
        .border_color(p.divider)
        .child(bar(160., 13.))
        .child(bar(120., 9.))
        .child(bar((w - 60.).clamp(80., 320.), 9.))
        .into_any_element()
}

fn empty_state(title: &str, text: &str, action: Option<AnyElement>, p: &Palette) -> AnyElement {
    div()
        .w_full()
        .max_w(px(520.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .py(px(40.))
        .child(div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).text_color(p.text).child(title.to_string()))
        .child(div().text_size(px(12.5)).line_height(px(18.)).text_color(p.text_secondary).child(text.to_string()))
        .children(action.map(|a| div().pt(px(8.)).flex().child(a)))
        .into_any_element()
}

/// "just now", "5 min ago", "3 h ago", "2 days ago".
fn ago(at: u64) -> String {
    let s = crate::registry::now_secs().saturating_sub(at);
    let n = |v: u64| v.to_string();
    match s {
        0..60 => t!("just now").to_string(),
        60..3600 => tyrus_ui::i18n::fill(t!("{n} min ago"), &[("n", &n(s / 60))]),
        3600..86400 => tyrus_ui::i18n::fill(t!("{n} h ago"), &[("n", &n(s / 3600))]),
        _ => tyrus_ui::i18n::fill(t!("{n} days ago"), &[("n", &n(s / 86400))]),
    }
}

impl Render for ExtensionsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.clock.tick(Instant::now());
        let now = self.clock.now();
        let animate = tyrus_ui::motion::animate(cx);
        self.refresh_cards(cx);
        let page_w = self.width.get();
        let pad = if page_w < 640. { 20. } else { 40. };
        let content_w = (page_w - 2. * pad).clamp(280., CONTENT_W);

        let header = self.render_header(now, animate, cx);
        let banner = self.render_banner(cx);
        let (body, body_moving) = self.render_body(now, animate, content_w, cx);

        let (loading, installing) = {
            let s = cx.global::<ZedStore>();
            (s.status == CatalogStatus::Loading, s.ops.values().any(|o| matches!(o, Op::Installing(_))))
        };
        let marker_moving = self.marker_x.running(now) || self.marker_w.running(now);
        if animate && (body_moving || marker_moving || loading || installing) {
            window.request_animation_frame();
        }

        let p = *Theme::get(cx).palette();
        let width_slot = self.width.clone();
        let column = |el: AnyElement| div().w_full().flex().justify_center().px(px(pad)).child(div().w(px(content_w)).child(el));
        div()
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .bg(p.content_bg)
            .text_color(p.text)
            .child(
                canvas(
                    move |b, window, _| {
                        // a new width redraws at once, so the layout that depends on it follows the resize
                        let w = f32::from(b.size.width);
                        if (width_slot.get() - w).abs() > 0.5 {
                            width_slot.set(w);
                            window.refresh();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            )
            .child(div().pt(px(34.)).child(column(header)))
            .children(banner.map(column))
            .child(
                div()
                    .id("ext-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .pt(px(4.))
                    .pb(px(40.))
                    .child(column(body)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Card, short_name, tab_width};

    #[test]
    fn short_names() {
        assert_eq!(short_name("Catppuccin Mocha", "Catppuccin"), "Mocha");
        assert_eq!(short_name("Catppuccin", "Catppuccin"), "Catppuccin");
        assert_eq!(short_name("One Dark", "Atom"), "One Dark");
    }

    #[test]
    fn tabs_grow_with_their_labels() {
        assert!(tab_width("Installed", 1) < tab_width("Icon themes", 33));
    }

    #[test]
    fn search_matches_any_field_lowercase() {
        let mut c = Card::builtin();
        c.author = "Someone".into();
        assert!(c.matches(""));
        assert!(c.matches("tyrus"));
        assert!(c.matches("someone"));
        assert!(!c.matches("zzz"));
    }
}
