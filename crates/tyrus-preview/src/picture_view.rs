//! A picture in the panel: zoom, pan, and the file's changes.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tyrus_ui::icons::IconName;
use tyrus_ui::widgets::{divider_h, icon_button};
use tyrus_ui::{Theme, t};

use crate::picture::{self, Picture, Stamp};
use crate::zoom::{self, Fit, Place};

actions!(preview, [ZoomIn, ZoomOut, ZoomFit, ZoomFull]);

const CONTEXT: &str = "PreviewPicture";
/// How often the open file is looked at for changes (works for network and WSL folders too).
const POLL: Duration = Duration::from_secs(1);
const STEP: f32 = 1.25;
/// Space around a picture that fits.
const MARGIN: f32 = 16.;

enum Content {
    Loading,
    Picture(Picture),
    Failed(&'static str),
}

pub struct PictureView {
    path: PathBuf,
    content: Content,
    stamp: Option<Stamp>,
    place: Place,
    /// Where the picture's area was drawn last.
    area: Rc<Cell<Bounds<Pixels>>>,
    /// While the picture is dragged: where the pointer was last.
    drag: Option<Point<Pixels>>,
    focus_handle: FocusHandle,
    _load: Task<()>,
    _poll: Task<()>,
    _subs: Vec<Subscription>,
}

impl Focusable for PictureView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub fn init(cx: &mut App) {
    let c = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("+", ZoomIn, c),
        KeyBinding::new("=", ZoomIn, c),
        KeyBinding::new("-", ZoomOut, c),
        KeyBinding::new("0", ZoomFit, c),
        KeyBinding::new("1", ZoomFull, c),
    ]);
}

impl PictureView {
    pub fn new(path: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            path,
            content: Content::Loading,
            stamp: None,
            place: Place::FIT,
            area: Rc::default(),
            drag: None,
            focus_handle: cx.focus_handle(),
            _load: Task::ready(()),
            _poll: Task::ready(()),
            _subs: vec![cx.observe_global::<Theme>(|_, cx| cx.notify()), cx.on_release(|this, cx| this.drop_picture(cx))],
        };
        this.load(cx);
        this._poll = this.poll(cx);
        this
    }

    fn poll(&self, cx: &mut Context<Self>) -> Task<()> {
        let path = self.path.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(POLL).await;
                let p = path.clone();
                let now = cx.background_spawn(async move { picture::stamp(&p) }).await;
                let alive = this.update(cx, |this, cx| {
                    if this.stamp.is_some() && this.stamp != now {
                        this.stamp = now;
                        // a file being written is there again a moment later
                        this.load(cx);
                    } else if this.stamp.is_none() && now.is_some() && matches!(this.content, Content::Failed(_)) {
                        this.load(cx);
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        })
    }

    fn load(&mut self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let svg = cx.svg_renderer();
        let read = cx.background_spawn(async move {
            let stamp = picture::stamp(&path);
            (stamp, picture::load(&path, svg).inspect_err(|e| log::info!("preview: {}: {e:#}", path.display())).ok())
        });
        self._load = cx.spawn(async move |this, cx| {
            let (stamp, picture) = read.await;
            let _ = this.update(cx, |this, cx| {
                this.stamp = stamp;
                let content = match picture {
                    Some(p) => Content::Picture(p),
                    None if stamp.is_none() => Content::Failed(t!("The file is gone")),
                    None => Content::Failed(t!("This picture can't be shown")),
                };
                this.set_content(content, cx);
            });
        });
    }

    fn set_content(&mut self, content: Content, cx: &mut Context<Self>) {
        self.drop_picture(cx);
        self.content = content;
        cx.notify();
    }

    /// The window's copy on the graphics card goes with it.
    fn drop_picture(&mut self, cx: &mut App) {
        if let Content::Picture(old) = std::mem::replace(&mut self.content, Content::Loading) {
            cx.drop_image(old.image, None);
        }
    }

    /// The picture's size at 100% (one picture pixel on one screen pixel), and the room it has.
    fn fit(&self, window: &Window) -> Option<Fit> {
        let Content::Picture(p) = &self.content else { return None };
        let k = if p.vector { 1. } else { window.scale_factor() };
        let area = self.area.get().size;
        let room = |v: Pixels| (f32::from(v) - 2. * MARGIN).max(1.);
        Some(Fit { size: (p.width / k, p.height / k), room: (room(area.width), room(area.height)), grow: p.vector })
    }

    /// Zooms around `at` (window coordinates; `None`: the middle).
    fn zoom_by(&mut self, factor: f32, at: Option<Point<Pixels>>, window: &Window, cx: &mut Context<Self>) {
        let Some(fit) = self.fit(window) else { return };
        let mid = self.area.get().center();
        let at = at.map(|p| (f32::from(p.x - mid.x), f32::from(p.y - mid.y))).unwrap_or((0., 0.));
        self.place = zoom::zoom(self.place, factor, at, fit);
        cx.notify();
    }

    fn set_place(&mut self, place: Place, cx: &mut Context<Self>) {
        self.place = place;
        cx.notify();
    }

    /// The zoom buttons, for the panel's header.
    pub fn tools(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let percent = self.fit(window).map(|fit| self.place.scale.unwrap_or_else(|| fit.scale()) * 100.);
        let mut bar = div().flex().flex_none().items_center().gap(px(6.));
        if let Some(percent) = percent {
            let fits = self.place.scale.is_none();
            bar = bar
                .child(
                    icon_button("preview-out", IconName::Minus)
                        .size(px(24.))
                        .tooltip(t!("Zoom out"))
                        .keys("-")
                        .on_click(cx.listener(|this, _, w, cx| this.zoom_by(1. / STEP, None, w, cx))),
                )
                .child(
                    div()
                        .id("preview-percent")
                        .w(px(44.))
                        .text_center()
                        .text_size(px(11.))
                        .text_color(p.text_secondary)
                        .cursor_pointer()
                        .child(SharedString::from(format!("{percent:.0}%")))
                        .tooltip(|w, cx| tyrus_ui::widgets::tooltip(t!("Actual size").into(), Some("1".into()), w, cx))
                        .on_click(cx.listener(|this, _, _, cx| this.set_place(Place::at(1.), cx))),
                )
                .child(
                    icon_button("preview-in", IconName::Plus)
                        .size(px(24.))
                        .tooltip(t!("Zoom in"))
                        .keys("+")
                        .on_click(cx.listener(|this, _, w, cx| this.zoom_by(STEP, None, w, cx))),
                )
                .child(
                    icon_button("preview-fit", IconName::Maximize)
                        .size(px(24.))
                        .active(fits)
                        .tooltip(t!("Fit"))
                        .keys("0")
                        .on_click(cx.listener(|this, _, _, cx| this.set_place(Place::FIT, cx))),
                );
        }
        bar.into_any_element()
    }

    fn render_picture(&self, pic: &Picture, window: &Window, cx: &App) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let Some(fit) = self.fit(window) else { return div().into_any_element() };
        let place = zoom::keep_in_view(self.place, fit);
        let scale = place.scale.unwrap_or_else(|| fit.scale());
        let (w, h) = (fit.size.0 * scale, fit.size.1 * scale);
        let area = self.area.get().size;
        let left = f32::from(area.width) / 2. + place.x - w / 2.;
        let top = f32::from(area.height) / 2. + place.y - h / 2.;
        div()
            .absolute()
            .left(px(left))
            .top(px(top))
            .w(px(w))
            .h(px(h))
            // see-through parts of the picture show a faint chequered ground
            .bg(checkerboard(Hsla { a: 0.07, ..p.text }, 8.))
            .child(img(ImageSource::Render(pic.image.clone())).id("preview-img").size_full().object_fit(ObjectFit::Fill))
            .into_any_element()
    }
}

/// "12.4 KB", as File Explorer counts (1024).
fn weight(bytes: u64) -> String {
    let kb = bytes as f64 / 1024.;
    match kb {
        _ if bytes < 1024 => format!("{bytes} B"),
        k if k < 1024. => format!("{k:.1} KB"),
        k => format!("{:.1} MB", k / 1024.),
    }
}

impl Render for PictureView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = *Theme::get(cx).palette();
        let note = |text: SharedString| {
            div().size_full().flex().items_center().justify_center().text_size(px(12.)).text_color(p.text_tertiary).child(text).into_any_element()
        };
        let (body, info) = match &self.content {
            Content::Loading => (div().into_any_element(), None),
            Content::Failed(why) => (note((*why).into()), None),
            Content::Picture(pic) => {
                let info = format!("{:.0} × {:.0}  ·  {}  ·  {}", pic.width, pic.height, weight(pic.bytes), pic.format);
                (self.render_picture(pic, window, cx), Some(SharedString::from(info)))
            }
        };
        let (slot, id) = (self.area.clone(), cx.entity_id());
        let measure = canvas(
            move |b, _, cx| {
                // the picture is placed with the area of the last frame: a new area needs one more
                if slot.replace(b) != b {
                    cx.notify(id);
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        div()
            .id("preview-picture")
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .flex()
            .flex_col()
            .on_action(cx.listener(|this, _: &ZoomIn, w, cx| this.zoom_by(STEP, None, w, cx)))
            .on_action(cx.listener(|this, _: &ZoomOut, w, cx| this.zoom_by(1. / STEP, None, w, cx)))
            .on_action(cx.listener(|this, _: &ZoomFit, _, cx| this.set_place(Place::FIT, cx)))
            .on_action(cx.listener(|this, _: &ZoomFull, _, cx| this.set_place(Place::at(1.), cx)))
            .child(
                div()
                    .id("preview-area")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(measure)
                    .child(body)
                    .on_scroll(cx.listener(|this, e: &ScrollEvent, w, cx| {
                        let lines = f32::from(e.delta.pixel_delta(px(20.)).y) / 20.;
                        if lines != 0. {
                            this.zoom_by(1.1f32.powf(lines.clamp(-6., 6.)), Some(e.position), w, cx);
                        }
                        cx.stop_propagation();
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, e: &MouseDownEvent, w, cx| {
                            this.focus_handle.focus(w, cx);
                            if e.click_count == 2 {
                                // between the whole picture and its actual size
                                let to = if this.place.scale.is_none() { Place::at(1.) } else { Place::FIT };
                                this.set_place(to, cx);
                            } else {
                                this.drag = Some(e.position);
                            }
                        }),
                    )
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, w, cx| {
                        let Some(from) = this.drag else { return };
                        if e.pressed_button != Some(MouseButton::Left) {
                            this.drag = None;
                            return;
                        }
                        this.drag = Some(e.position);
                        if let Some(fit) = this.fit(w) {
                            let d = e.position - from;
                            let moved = Place { x: this.place.x + f32::from(d.x), y: this.place.y + f32::from(d.y), ..this.place };
                            this.set_place(zoom::keep_in_view(moved, fit), cx);
                        }
                    }))
                    .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = None)),
            )
            .when_some(info, |d, info| {
                d.child(divider_h(cx)).child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .h(px(26.))
                        .px(px(12.))
                        .text_size(px(11.))
                        .text_color(p.text_tertiary)
                        .child(div().truncate().child(info)),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use super::weight;

    #[test]
    fn weights() {
        assert_eq!(weight(900), "900 B");
        assert_eq!(weight(12_700), "12.4 KB");
        assert_eq!(weight(3 * 1024 * 1024), "3.0 MB");
    }
}
