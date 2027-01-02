//! The terminal font's field on the settings page: a few letters find the font, in a list of the fixed-width fonts that are
//! installed, each written in itself.
//!
//! Which fonts are fixed-width is measured, not read from their names: "MS Gothic" and "JetBrainsMono NF" do not say it the way
//! "Cascadia Mono" does.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use inal_ui::icons::{IconName, icon};
use inal_ui::{Settings, Theme, t};

use crate::palette::{char_ranges_to_bytes, fuzzy};

actions!(inalterm_fonts, [FontUp, FontDown, FontPageUp, FontPageDown, FontChoose, FontClose]);

const CONTEXT: &str = "FontField";
/// As the palette's: deeper than the field's own bindings, so these win.
const FIELD: &str = "FontField > Input";
const WIDTH: f32 = 260.;
const ROW_H: f32 = 30.;
/// Rows shown at once; the list scrolls.
const SHOWN: usize = 8;

pub fn bind_keys(cx: &mut App) {
    let f = Some(FIELD);
    cx.bind_keys([
        KeyBinding::new("up", FontUp, f),
        KeyBinding::new("down", FontDown, f),
        KeyBinding::new("pageup", FontPageUp, f),
        KeyBinding::new("pagedown", FontPageDown, f),
        KeyBinding::new("enter", FontChoose, f),
        KeyBinding::new("escape", FontClose, f),
    ]);
}

pub struct FontField {
    input: Entity<InputState>,
    /// What gets the keyboard when the field is done: the page.
    back: FocusHandle,
    /// The installed fixed-width families, by name.
    fonts: Vec<SharedString>,
    /// (font, the letters found in its name) for what is typed, best first.
    hits: Vec<(usize, Vec<Range<usize>>)>,
    selected: usize,
    open: bool,
    scroll: UniformListScrollHandle,
    /// Where the field is, for the list under it.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    _measure: Task<()>,
    _subs: Vec<Subscription>,
}

impl FontField {
    pub fn new(back: FocusHandle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx));
        let current = Settings::get(cx).font_family.clone();
        input.update(cx, |i, cx| i.set_value(current, window, cx));
        let subs = vec![
            cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Focus => this.show(window, cx),
                InputEvent::Change if this.open => this.search(cx),
                InputEvent::Blur => this.leave(window, cx),
                _ => {}
            }),
            // a chip or settings.toml chose another font
            cx.observe_global_in::<Settings>(window, |this, window, cx| {
                if !this.open {
                    this.show_current(window, cx);
                }
            }),
        ];
        let text = cx.text_system().clone();
        let measure = cx.spawn(async move |this, cx| {
            let fonts = cx.background_spawn(async move { fixed_width(&text) }).await;
            let _ = this.update(cx, |this, cx| {
                this.fonts = fonts;
                if this.open {
                    this.search(cx);
                }
            });
        });
        Self {
            input,
            back,
            fonts: Vec::new(),
            hits: Vec::new(),
            selected: 0,
            open: false,
            scroll: UniformListScrollHandle::new(),
            bounds: Rc::default(),
            _measure: measure,
            _subs: subs,
        }
    }

    fn typed(&self, cx: &App) -> String {
        self.input.read(cx).value().trim().to_string()
    }

    fn show_current(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let current = Settings::get(cx).font_family.clone();
        if self.typed(cx) != current {
            self.input.update(cx, |i, cx| i.set_value(current, window, cx));
        }
    }

    /// Opens the list. The field is emptied for the search, with the font in use behind it in grey.
    fn show(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.open {
            return;
        }
        self.open = true;
        let current = Settings::get(cx).font_family.clone();
        self.input.update(cx, |i, cx| {
            i.set_placeholder(current, window, cx);
            i.set_value("", window, cx);
        });
        self.search(cx);
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        let typed = self.typed(cx);
        self.hits = find(&self.fonts, &typed);
        // nothing typed yet: every font, from the one in use
        let all = typed.is_empty();
        let current = &Settings::get(cx).font_family;
        self.selected = if all { self.hits.iter().position(|(i, _)| self.fonts[*i] == *current).unwrap_or(0) } else { 0 };
        self.scroll.scroll_to_item(self.selected, if all { ScrollStrategy::Center } else { ScrollStrategy::Top });
        cx.notify();
    }

    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.hits.len() as isize;
        if n == 0 {
            return;
        }
        let at = self.selected as isize + by;
        self.selected = if by.abs() == 1 { at.rem_euclid(n) } else { at.clamp(0, n - 1) } as usize;
        self.scroll.scroll_to_item(self.selected, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn choose(&mut self, at: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(name) = self.hits.get(at).map(|(i, _)| self.fonts[*i].to_string()) else { return };
        self.open = false;
        if name != Settings::get(cx).font_family {
            Settings::update(cx, |s| s.font_family = name);
        }
        self.show_current(window, cx);
        self.back.focus(window, cx);
        cx.notify();
    }

    /// Left without choosing: a whole name that was typed counts, anything else goes back to the font in use.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let typed = self.typed(cx);
        let whole = self.hits.iter().position(|(i, _)| self.fonts[*i].eq_ignore_ascii_case(&typed));
        match whole.filter(|_| self.open) {
            Some(at) => self.choose(at, window, cx),
            None => self.close(window, cx),
        }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = false;
        self.show_current(window, cx);
        cx.notify();
    }

    fn rows(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *Theme::get(cx).palette();
        let current = Settings::get(cx).font_family.clone();
        range
            .filter_map(|at| {
                let (ix, found) = self.hits.get(at)?;
                let name = self.fonts[*ix].clone();
                let selected = at == self.selected;
                let text = StyledText::new(name.clone())
                    .with_highlights(found.iter().map(|r| (r.clone(), HighlightStyle { color: Some(p.accent), ..Default::default() })));
                let row = div()
                    .id(("font-row", at))
                    .w_full()
                    .h(px(ROW_H))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(selected, |d| d.bg(p.selection))
                    .child(div().flex_1().min_w_0().truncate().font_family(name.clone()).text_color(if selected { p.text } else { p.text_secondary }).child(text))
                    .when(name == current, |d| d.child(icon(IconName::Check, px(14.), p.accent)))
                    .on_mouse_move(cx.listener(move |this, _: &MouseMoveEvent, _, cx| {
                        if this.selected != at {
                            this.selected = at;
                            cx.notify();
                        }
                    }))
                    // (on the press: a click would come after the field has lost the keyboard, which closes the list)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, window, cx| {
                            window.prevent_default();
                            cx.stop_propagation();
                            this.choose(at, window, cx);
                        }),
                    );
                Some(row.into_any_element())
            })
            .collect()
    }

    fn list(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let shown = self.hits.len().min(SHOWN);
        let typed = self.typed(cx);
        let b = self.bounds.get();
        let list = div()
            .id("font-list")
            .occlude()
            .w(px(WIDTH))
            .p(px(4.))
            .rounded(px(9.))
            .bg(Hsla { a: 1.0, ..p.card_bg })
            .border_1()
            .border_color(p.border)
            .shadow_lg()
            .text_size(px(13.))
            .text_color(p.text)
            .when(shown > 0, |d| {
                d.child(uniform_list("font-rows", self.hits.len(), cx.processor(Self::rows)).track_scroll(&self.scroll).w_full().h(px(ROW_H * shown as f32)))
            })
            .when(shown == 0 && !self.fonts.is_empty(), |d| {
                d.child(div().px(px(10.)).py(px(7.)).text_color(p.text_tertiary).child(inal_ui::i18n::fill(t!("Nothing matches \"{q}\""), &[("q", &typed)])))
            });
        let at = point(b.origin.x, b.origin.y + b.size.height + px(4.));
        deferred(anchored().position(at).snap_to_window_with_margin(px(8.)).child(list)).with_priority(1).into_any_element()
    }
}

impl Render for FontField {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *Theme::get(cx).palette();
        let family = Settings::get(cx).font_family.clone();
        let bounds = self.bounds.clone();
        let list = self.open.then(|| self.list(cx));
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|this, _: &FontUp, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &FontDown, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &FontPageUp, _, cx| this.step(-(SHOWN as isize), cx)))
            .on_action(cx.listener(|this, _: &FontPageDown, _, cx| this.step(SHOWN as isize, cx)))
            .on_action(cx.listener(|this, _: &FontChoose, window, cx| {
                let at = this.selected;
                this.choose(at, window, cx)
            }))
            .on_action(cx.listener(|this, _: &FontClose, window, cx| {
                this.close(window, cx);
                this.back.focus(window, cx);
            }))
            .relative()
            .w(px(WIDTH))
            .h(px(30.))
            .flex()
            .flex_none()
            .items_center()
            .px(px(6.))
            .rounded(px(7.))
            .bg(p.tile_bg)
            .border_1()
            .border_color(if self.open { Hsla { a: 0.7, ..p.accent } } else { p.divider })
            .text_sm()
            .child(canvas(move |b, _, _| bounds.set(b), |_, _, _, _| {}).absolute().inset_0())
            // (in the font itself while it names it, in the page's while it is a search)
            .child(div().flex_1().when(!self.open, |d| d.font_family(family)).child(Input::new(&self.input).appearance(false).bordered(false).focus_bordered(false)))
            .child(icon(IconName::ChevronDown, px(14.), p.text_tertiary).flex_none())
            .children(list)
    }
}

/// The installed families whose letters are all as wide, each once. Loads every font: for the background.
fn fixed_width(text: &TextSystem) -> Vec<SharedString> {
    let all = text.all_font_names();
    // (Windows lists some under names that start with @, the same fonts turned for vertical writing)
    all.iter().filter(|n| !n.starts_with('@') && !has_longer_name(n, &all) && one_width(n, text) && has_letters(n, text)).map(SharedString::from).collect()
}

/// Whether the narrowest and the widest letter of the family take the same room.
pub fn one_width(name: &str, text: &TextSystem) -> bool {
    let id = text.resolve_font(&font(SharedString::from(name.to_string())));
    let width = |c: char| text.advance(id, px(100.), c).map(|s| f32::from(s.width));
    matches!((width('i'), width('W')), (Ok(i), Ok(w)) if i > 0. && (i - w).abs() < 0.5)
}

/// Whether the family draws letters where letters belong. Symbol fonts such as Marlett have pictures or empty boxes there, often all as
/// wide. In a font of letters the capitals are as tall as each other, and a full stop is much lower than they are.
fn has_letters(name: &str, text: &TextSystem) -> bool {
    let id = text.resolve_font(&font(SharedString::from(name.to_string())));
    let height = |c: char| text.typographic_bounds(id, px(100.), c).map(|b| f32::from(b.size.height)).ok().filter(|h| *h > 0.);
    let (Some(h), Some(dot)) = (height('H'), height('.')) else { return false };
    dot < h * 0.5 && ['E', 'I', 'T', 'L'].into_iter().all(|c| height(c).is_some_and(|x| (x - h).abs() < h * 0.06))
}

/// Windows lists many Nerd Fonts twice, as "JetBrainsMono NF" and as "JetBrainsMono Nerd Font". Whether `name` is the short one of a
/// pair that is there.
pub fn has_longer_name(name: &str, all: &[String]) -> bool {
    [(" NFM", " Nerd Font Mono"), (" NF", " Nerd Font")]
        .iter()
        .filter_map(|(short, long)| name.strip_suffix(short).map(|stem| format!("{stem}{long}")))
        .any(|long| all.contains(&long))
}

/// The fonts `typed` finds, best first, with the letters it found.
fn find(fonts: &[SharedString], typed: &str) -> Vec<(usize, Vec<Range<usize>>)> {
    let q: Vec<char> = typed.to_lowercase().chars().collect();
    let mut hits: Vec<(i32, usize, Vec<Range<usize>>)> = fonts
        .iter()
        .enumerate()
        .filter_map(|(i, f)| fuzzy(&q, &f.to_lowercase()).map(|(score, runs)| (score, i, char_ranges_to_bytes(f, &runs))))
        .collect();
    // (stable: equal ones keep the list's order)
    hits.sort_by_key(|h| std::cmp::Reverse(h.0));
    hits.into_iter().map(|(_, i, runs)| (i, runs)).collect()
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro
    use super::{find, has_longer_name};

    #[test]
    fn a_font_with_two_names_is_offered_once() {
        let all: Vec<String> = ["Hack NF", "Hack NFM", "Hack Nerd Font", "Hack Nerd Font Mono", "JetBrainsMono NF"].map(String::from).into();
        let offered: Vec<&String> = all.iter().filter(|n| !has_longer_name(n, &all)).collect();
        assert_eq!(offered, ["Hack Nerd Font", "Hack Nerd Font Mono", "JetBrainsMono NF"]);
    }

    #[test]
    fn a_few_letters_find_the_font() {
        let fonts = ["Cascadia Code", "Cascadia Mono", "Consolas", "Courier New", "JetBrainsMono NF"].map(gpui_kit::SharedString::from);
        let names = |typed: &str| find(&fonts, typed).into_iter().map(|(i, _)| fonts[i].to_string()).collect::<Vec<_>>();
        assert_eq!(names("jet"), ["JetBrainsMono NF"]);
        assert_eq!(names("CON")[0], "Consolas");
        // a word start goes before the same letters inside a word
        assert_eq!(names("mono"), ["Cascadia Mono", "JetBrainsMono NF"]);
        assert_eq!(names("").len(), fonts.len());
        assert!(names("marre").is_empty());
    }
}
