//! Drawing: the header, the rows (pills, indent guides, chevrons, icons, names), the drag card, the whole view.

use std::ops::Range;
use std::path::{Path, PathBuf};

use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder as _;
use inal_ui::icons::{IconName, icon, names};
use inal_ui::look::Palette;
use inal_ui::motion::ease;
use inal_ui::widgets::icon_button;
use inal_ui::{Theme, t};

use super::*;
use crate::icons::{default_icon, default_tint};
use crate::model::{Entry, RowKind};
use crate::{DraggedPath, FileTreeEvent, fsops};

/// The small card that follows the pointer while a row is dragged.
struct DragPreview {
    name: SharedString,
    glyph: Glyph,
}

#[derive(Clone)]
enum Glyph {
    Svg(SharedString, Hsla),
    Image(PathBuf),
}

fn draw_glyph(g: &Glyph, size: f32) -> AnyElement {
    match g {
        Glyph::Svg(path, color) => svg().path(path.clone()).size(px(size)).flex_none().text_color(*color).into_any_element(),
        Glyph::Image(path) => img(path.clone()).size(px(size)).flex_none().into_any_element(),
    }
}

impl Render for DragPreview {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *Theme::get(cx).palette();
        div()
            .flex()
            .items_center()
            .gap(px(7.))
            .max_w(px(320.))
            .px(px(10.))
            .py(px(5.))
            .rounded(px(8.))
            .bg(Hsla { a: 0.96, ..p.card_bg })
            .border_1()
            .border_color(Hsla { a: 0.55, ..p.accent })
            .shadow_lg()
            .text_size(px(13.))
            .text_color(p.text)
            .child(draw_glyph(&self.glyph, ICON))
            .child(div().truncate().child(self.name.clone()))
    }
}

fn pill(top: f32, bg: Hsla, border: Option<Hsla>) -> Div {
    div()
        .absolute()
        .left(px(4.))
        .right(px(4.))
        .top(px(top))
        .h(px(ROW_H))
        .rounded(px(5.))
        .bg(bg)
        .when_some(border, |d, b| d.border_1().border_color(b))
}

impl FileTree {
    fn glyph(&self, e: &Entry, expanded: bool, p: &Palette) -> Glyph {
        if let Some(provider) = &self.icons
            && let Some(s) = provider.icon(&e.path, e.is_dir, expanded) {
                if Path::new(s.as_ref()).is_absolute() {
                    return Glyph::Image(PathBuf::from(s.as_ref()));
                }
                let color = if e.is_dir { Hsla { a: 0.9, ..p.accent } } else { p.text_secondary };
                return Glyph::Svg(s, color);
            }
        Glyph::Svg(default_icon(&e.path, e.is_dir, expanded).path(), default_tint(&e.path, e.is_dir, p))
    }

    fn render_rows(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *Theme::get(cx).palette();
        let now = self.now;
        let focused = self.focus_handle.contains_focused(window, cx);
        let sel = Some((self.sel_pill.value(now), self.sel_shown.value(now))).filter(|(_, a)| *a > 0.002);
        let hov = Some((self.hover_pill.value(now), self.hover_shown.value(now))).filter(|(_, a)| *a > 0.002);
        // the guide of the selected row's folder is drawn brighter
        let active_guide: Option<(PathBuf, usize)> = self.selected_row().and_then(|r| {
            let parent = r.entry.path.parent()?;
            (r.depth > 0).then(|| (parent.to_path_buf(), r.depth - 1))
        });
        let (sel_bg, sel_border) =
            if focused { (p.selection, p.selection_border) } else { (Hsla { a: p.hover.a * 1.6, ..p.hover }, Hsla::transparent_black()) };
        let guide = Hsla { a: if p.dark { 0.26 } else { 0.22 }, ..p.text_tertiary };
        let guide_active = Hsla { a: 0.55, ..p.text_secondary };
        let renaming: Option<PathBuf> = match self.editing.as_ref().map(|e| &e.target) {
            Some(EditTarget::Rename(path)) => Some(path.clone()),
            _ => None,
        };

        let mut out = Vec::with_capacity(range.len());
        for ix in range.clone() {
            let Some(row) = self.model.row(ix).cloned() else { continue };
            let e = &row.entry;
            let mut el = div().id(("file-tree-row", ix)).relative().h(px(ROW_H)).w_full().flex().items_center();

            // pills, under everything else; a pill is drawn by the row that holds its top edge (or by the first row
            // shown when that row is scrolled away)
            let host = |y: f32| {
                let top = y.floor();
                top == ix as f32 || (ix == range.start && top < ix as f32 && y + 1. > ix as f32)
            };
            if let Some((y, a)) = hov
                && host(y) {
                    el = el.child(pill((y - ix as f32) * ROW_H, Hsla { a: p.hover.a * a, ..p.hover }, None));
                }
            if let Some((y, a)) = sel
                && host(y) {
                    let border = Hsla { a: sel_border.a * a, ..sel_border };
                    el = el.child(pill((y - ix as f32) * ROW_H, Hsla { a: sel_bg.a * a, ..sel_bg }, Some(border)));
                }

            for d in 0..row.depth {
                let active = active_guide.as_ref().is_some_and(|(dir, level)| *level == d && e.path.starts_with(dir));
                el = el.child(
                    div()
                        .absolute()
                        .top(px(0.))
                        .h(px(ROW_H))
                        .left(px(PAD_L + d as f32 * INDENT + CHEVRON_W / 2. - 0.5))
                        .w(px(1.))
                        .bg(if active { guide_active } else { guide }),
                );
            }

            // the content fades and slides in when the row is new
            let reveal = self
                .appear
                .get(&e.path)
                .map_or(1., |start| ease::ease_out_cubic(((now - start) / APPEAR).clamp(0., 1.) as f32));
            let mut content = div()
                .relative()
                .top(px((1. - reveal) * -5.))
                .opacity(reveal * if e.hidden { 0.5 } else { 1. })
                .flex()
                .items_center()
                .h_full()
                .w_full()
                .min_w_0()
                .pl(px(PAD_L + row.depth as f32 * INDENT))
                .pr(px(8.));

            let chevron = if e.is_dir && row.kind == RowKind::Entry {
                let turn = self.chevrons.get(&e.path).map_or(if row.expanded { 1. } else { 0. }, |m| m.value(now));
                icon(names::CHEVRON_RIGHT, px(12.), p.text_tertiary)
                    .with_transformation(Transformation::rotate(radians(turn * std::f32::consts::FRAC_PI_2)))
                    .into_any_element()
            } else {
                div().into_any_element()
            };
            content = content.child(div().flex().flex_none().items_center().justify_center().w(px(CHEVRON_W)).child(chevron));

            match row.kind {
                RowKind::NewEntry { is_dir } => {
                    let glyph = if is_dir { IconName::FolderPlus } else { IconName::FilePlus };
                    content = content.child(icon(glyph, px(ICON), p.accent)).child(self.render_field(&p));
                }
                RowKind::Entry => {
                    content = content.child(draw_glyph(&self.glyph(e, row.expanded, &p), ICON));
                    if renaming.as_deref() == Some(e.path.as_path()) {
                        content = content.child(self.render_field(&p));
                    } else {
                        content = content
                            .child(div().ml(px(6.)).flex_1().min_w_0().truncate().text_color(p.text).child(e.name.clone()))
                            .when(e.symlink, |d| d.child(icon(IconName::Link, px(11.), p.text_tertiary).ml(px(4.))));
                    }
                }
            }
            el = el.child(content);

            if row.kind == RowKind::Entry {
                el = self.row_handlers(el, ix, e, &p, cx);
            }
            out.push(el.into_any_element());
        }
        out
    }

    fn row_handlers(&self, el: Stateful<Div>, ix: usize, e: &Arc<Entry>, p: &Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let path = e.path.clone();
        let is_dir = e.is_dir;
        let entry = e.clone();
        let middle_path = path.clone();
        let name = e.name.clone();
        let drag_glyph = self.glyph(e, false, p);
        el.on_hover(cx.listener(move |this, hovered: &bool, _, cx| this.set_hovered(ix, *hovered, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _: &MouseDownEvent, window, cx| {
                    if this.editing.is_none() {
                        this.focus_handle.focus(window, cx);
                    }
                }),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, ev: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    if this.editing.is_some() {
                        return;
                    }
                    this.focus_handle.focus(window, cx);
                    if let Some(ix) = this.model.index_of(&entry.path) {
                        this.select_ix(ix, cx);
                    }
                    this.open_menu(ev.position, Some(entry.clone()), cx);
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_, _: &MouseDownEvent, _, cx| cx.emit(FileTreeEvent::InsertPath(middle_path.clone()))),
            )
            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                if this.editing.is_some() {
                    return;
                }
                if let Some(ix) = this.model.index_of(&path) {
                    this.select_ix(ix, cx);
                }
                if is_dir {
                    // a double click is two toggles' worth of clicks: the second one is ignored
                    if ev.click_count() == 1 {
                        this.toggle(&path, cx);
                    }
                } else if ev.click_count() >= 2 {
                    cx.emit(FileTreeEvent::OpenFile(path.clone()));
                }
            }))
            .on_drag(DraggedPath(e.path.clone()), move |_, _, _, cx| {
                let (name, glyph) = (name.clone(), drag_glyph.clone());
                cx.new(|_| DragPreview { name, glyph })
            })
    }

    fn render_field(&self, p: &Palette) -> AnyElement {
        let Some(edit) = &self.editing else { return div().into_any_element() };
        div()
            .ml(px(5.))
            .flex_1()
            .min_w_0()
            .h(px(ROW_H - 2.))
            .flex()
            .items_center()
            .px(px(4.))
            .rounded(px(4.))
            .bg(Hsla { a: 1.0, ..p.content_bg })
            .border_1()
            .border_color(p.accent)
            .text_size(px(13.))
            .child(Input::new(&edit.input).appearance(false).bordered(false).focus_bordered(false).h_full())
            .into_any_element()
    }

    fn render_header(&self, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let root = self.model.root();
        let name: SharedString = root
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| root.display().to_string())
            .into();
        let full: SharedString = root.display().to_string().into();
        let a = self.header_shown.value(self.now).clamp(0., 1.);
        let hidden = self.model.show_hidden();
        let open_label = if fsops::rustyfiles_exe().is_some() { t!("Open in rustyfiles") } else { t!("Open in File Explorer") };
        let s = px(22.);
        div()
            .id("file-tree-header")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(1.))
            .h(px(32.))
            .pl(px(12.))
            .pr(px(6.))
            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                this.header_hovered = *h;
                cx.notify();
            }))
            .child(
                div()
                    .id("file-tree-root-name")
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(p.text_secondary)
                    .child(name.to_uppercase())
                    .tooltip(move |w, cx| inal_ui::widgets::tooltip(full.clone(), None, w, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .opacity(a)
                    .when(cfg!(windows), |d| {
                        d.child(
                            icon_button("tree-drives", IconName::HardDrive)
                                .size(s)
                                .see_through()
                                .when(self.menu.is_none(), |b| b.tooltip(t!("Switch drive")))
                                .on_click(cx.listener(|this, ev: &ClickEvent, _, cx| this.open_drives(ev.position(), cx))),
                        )
                    })
                    .child(
                        icon_button("tree-follow", IconName::LocateFixed)
                            .size(s)
                            .see_through()
                            .active(self.follow)
                            .tooltip(t!("Follow the terminal's folder"))
                            .on_click(cx.listener(|this, _, _, cx| this.set_follow(!this.follow, cx))),
                    )
                    .child(
                        icon_button("tree-hidden", if hidden { IconName::Eye } else { IconName::EyeOff })
                            .size(s)
                            .see_through()
                            .tooltip(if hidden { t!("Hide hidden files") } else { t!("Show hidden files") })
                            .on_click(cx.listener(move |this, _, _, cx| this.set_show_hidden(!hidden, cx))),
                    )
                    .child(
                        icon_button("tree-refresh", IconName::RefreshCw)
                            .size(s)
                            .see_through()
                            .tooltip(t!("Refresh"))
                            .keys("f5")
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        icon_button("tree-collapse", IconName::ChevronsDownUp)
                            .size(s)
                            .see_through()
                            .tooltip(t!("Collapse all"))
                            .on_click(cx.listener(|this, _, _, cx| this.collapse_all(cx))),
                    )
                    .child(
                        icon_button("tree-reveal", IconName::FolderSearch)
                            .size(s)
                            .see_through()
                            .tooltip(open_label)
                            .on_click(cx.listener(|this, _, w, cx| this.run(Cmd::Reveal, None, w, cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for FileTree {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *Theme::get(cx).palette();
        let now = self.tick();
        let animate = inal_ui::motion::animate(cx);
        let focused = self.focus_handle.contains_focused(window, cx);
        self.header_shown.set_target(if self.header_hovered || focused { 1. } else { 0. }, now, animate);

        // let go of what has settled
        self.chevrons.retain(|_, m| m.running(now));
        self.appear.retain(|_, start| now < *start + APPEAR);
        let moving = self.sel_pill.running(now)
            || self.sel_shown.running(now)
            || self.hover_pill.running(now)
            || self.hover_shown.running(now)
            || self.header_shown.running(now)
            || self.menu.as_ref().is_some_and(|m| m.shown.running(now))
            || !self.chevrons.is_empty()
            || !self.appear.is_empty();
        if moving {
            window.request_animation_frame();
        }

        let count = self.model.len();
        let empty_text = if self.root_error {
            Some(t!("Can't read this folder"))
        } else if count == 0 && self.model.is_loaded(self.model.root()) {
            Some(t!("This folder is empty"))
        } else {
            None
        };

        let list = uniform_list(
            "file-tree-rows",
            count,
            cx.processor(|this, range: Range<usize>, window, cx| this.render_rows(range, window, cx)),
        )
        .track_scroll(&self.scroll)
        .size_full()
        .pb(px(8.));

        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::select_next))
            .on_action(cx.listener(Self::select_prev))
            .on_action(cx.listener(Self::select_first))
            .on_action(cx.listener(Self::select_last))
            .on_action(cx.listener(Self::page_down))
            .on_action(cx.listener(Self::page_up))
            .on_action(cx.listener(Self::expand_selected))
            .on_action(cx.listener(Self::collapse_selected))
            .on_action(cx.listener(Self::on_open))
            .on_action(cx.listener(Self::on_open_terminal))
            .on_action(cx.listener(Self::on_insert_path))
            .on_action(cx.listener(Self::on_rename))
            .on_action(cx.listener(Self::on_trash))
            .on_action(cx.listener(Self::on_copy_path))
            .on_action(cx.listener(Self::on_copy_relative))
            .on_action(cx.listener(Self::on_refresh))
            .on_action(cx.listener(Self::on_cancel))
            .size_full()
            .flex()
            .flex_col()
            .text_size(px(13.))
            .child(self.render_header(&p, cx))
            .child(
                div()
                    .id("file-tree-body")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _: &MouseDownEvent, window, cx| {
                            if this.editing.is_none() {
                                this.focus_handle.focus(window, cx);
                            }
                        }),
                    )
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                            this.focus_handle.focus(window, cx);
                            this.open_menu(ev.position, None, cx);
                        }),
                    )
                    .child(list)
                    .when_some(empty_text, |d, text| {
                        d.child(
                            div()
                                .absolute()
                                .top(px(10.))
                                .left_0()
                                .right_0()
                                .flex()
                                .justify_center()
                                .text_size(px(12.))
                                .text_color(p.text_tertiary)
                                .child(text),
                        )
                    })
                    .when_some(self.error.clone(), |d, text| {
                        d.child(
                            div()
                                .absolute()
                                .bottom(px(8.))
                                .left(px(8.))
                                .right(px(8.))
                                .flex()
                                .items_center()
                                .gap(px(7.))
                                .px(px(9.))
                                .py(px(6.))
                                .rounded(px(7.))
                                .bg(Hsla { a: 1.0, ..p.card_bg })
                                .border_1()
                                .border_color(Hsla { a: 0.5, ..p.danger })
                                .shadow_md()
                                .text_size(px(12.))
                                .text_color(p.text)
                                .child(icon(IconName::TriangleAlert, px(13.), p.danger))
                                .child(div().flex_1().min_w_0().child(text)),
                        )
                    }),
            )
            .when_some(self.render_menu(&p, cx), |d, m| d.child(m))
    }
}
