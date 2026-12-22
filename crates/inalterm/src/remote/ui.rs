//! The remote interface the title bar and Settings share: the device badge, the device panel (paired devices, "Add device"
//! with its QR code and the code to compare, "Connect to a computer…", "Remote settings"), and the small helpers both
//! use (the QR code drawn as squares, "last seen" texts, a device's status line).
//!
//! The panel is a view of its own, opened by the window under the badge. It reads `RemoteState` and calls the service's
//! actions; closing it while a pairing is open ends the pairing (a pending request counts as rejected).

use std::{cell::Cell, rc::Rc, time::Duration};

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use inal_remote::{proto::DeviceKind, server::unix_now};
use inal_ui::{
    Settings, Theme,
    icons::{IconName, icon},
    look::Palette,
    motion::{Clock, Motion, springs},
    t,
};

use super::service::{self, DeviceView, PairingView, RemoteState};

const PANEL_W: f32 = 328.;
const QR_SIZE: f32 = 176.;
/// How long the copy button shows its check.
const COPIED_FOR: Duration = Duration::from_millis(1600);

// ---- helpers -------------------------------------------------------------------------------------------------------

/// How long ago `then` was, in words ("just now", "5 min ago", "3 h ago", "2 d ago").
pub fn ago(then: u64, now: u64) -> String {
    let secs = now.saturating_sub(then);
    let n = |v: u64| v.to_string();
    match secs {
        0..=59 => t!("just now").to_string(),
        60..=3599 => inal_ui::i18n::fill(t!("{n} min ago"), &[("n", &n(secs / 60))]),
        3600..=86399 => inal_ui::i18n::fill(t!("{n} h ago"), &[("n", &n(secs / 3600))]),
        _ => inal_ui::i18n::fill(t!("{n} d ago"), &[("n", &n(secs / 86400))]),
    }
}

/// "Connected now" (and the terminal it views), or when it was last seen.
pub fn device_status(d: &DeviceView, viewing_title: Option<&str>, now: u64) -> String {
    if d.connected {
        match viewing_title {
            Some(title) => format!("{} · {title}", t!("Connected now")),
            None => t!("Connected now").to_string(),
        }
    } else if d.last_seen == 0 {
        t!("Not seen yet").to_string()
    } else {
        inal_ui::i18n::fill(t!("Last seen {time}"), &[("time", &ago(d.last_seen, now))])
    }
}

pub fn device_icon(kind: DeviceKind) -> IconName {
    match kind {
        DeviceKind::Phone => IconName::Smartphone,
        DeviceKind::Computer => IconName::Monitor,
    }
}

/// Devices connected now.
pub fn connected_count(state: &RemoteState) -> usize {
    state.devices.iter().filter(|d| d.connected).count()
}

/// Whether the title bar shows the badge: while a device is connected or a pairing is open.
pub fn badge_wanted(state: &RemoteState) -> bool {
    connected_count(state) > 0 || state.pairing.is_some()
}

/// Why "Add device" cannot be used right now, if it cannot.
pub fn add_blocked(state: &RemoteState, cx: &App) -> Option<&'static str> {
    if !state.has_pin {
        Some(t!("Set a PIN first"))
    } else if !Settings::get(cx).remote_enabled {
        Some(t!("Turn on remote access in Settings first"))
    } else if state.standby {
        Some(t!("Another inalterm is sharing this computer's terminals"))
    } else if !state.serving {
        Some(t!("Starting…"))
    } else {
        None
    }
}

/// The side length and the dark squares (column, row) of a QR code in `qr_svg`'s form: a `viewBox` of `0 0 N N` and a path
/// of `M{x} {y}h1v1h-1z` squares.
pub fn qr_squares(svg: &str) -> Option<(usize, Vec<(usize, usize)>)> {
    let view = svg.split("viewBox=\"0 0 ").nth(1)?;
    let side: usize = view.split(' ').next()?.parse().ok()?;
    let path = svg.split(" d=\"").nth(1)?.split('"').next()?;
    let mut squares = Vec::new();
    for part in path.split('M').skip(1) {
        let mut at = part.split(['h', ' ']);
        let x: usize = at.next()?.parse().ok()?;
        let y: usize = at.next()?.parse().ok()?;
        squares.push((x, y));
    }
    Some((side, squares))
}

/// The QR code as squares on white, `size` wide (a whole number of pixels per square, so every edge is sharp).
pub fn qr(svg: &str, size: f32) -> AnyElement {
    let Some((side, squares)) = qr_squares(svg) else { return div().size(px(size)).into_any_element() };
    let squares = Rc::new(squares);
    let cell = (size / side as f32).floor().max(1.);
    let used = cell * side as f32;
    div()
        .size(px(size))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(8.))
        .overflow_hidden()
        .bg(white())
        .child(
            canvas(
                |_, _, _| {},
                move |b, _, window, _| {
                    let origin = point(b.origin.x + (b.size.width - px(used)) / 2., b.origin.y + (b.size.height - px(used)) / 2.);
                    for &(x, y) in squares.iter() {
                        let at = origin + point(px(x as f32 * cell), px(y as f32 * cell));
                        window.paint_quad(fill(Bounds::new(at, gpui_kit::size(px(cell), px(cell))), black()));
                    }
                },
            )
            .size(px(size)),
        )
        .into_any_element()
}

/// The badge in the title bar: a phone and how many devices are connected (just the phone while only pairing). The
/// window adds the click.
pub fn badge(count: usize, open: bool, appear: f32, p: &Palette) -> Stateful<Div> {
    let appear = appear.clamp(0., 1.);
    div()
        .id("remote-badge")
        // (a hitbox of its own: otherwise the title bar's drag area takes the click)
        .occlude()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(4.))
        .h(px(26.))
        .px(px(7.))
        .rounded(px(7.))
        .cursor_pointer()
        .opacity(appear)
        .text_xs()
        .when(open, |d| d.bg(Hsla { a: 0.14, ..p.accent }))
        .hover(move |s| s.bg(p.hover))
        .active(move |s| s.bg(p.pressed))
        .child(icon(IconName::Smartphone, px(14. * (0.7 + 0.3 * appear)), p.accent))
        .when(count > 0, |d| d.child(div().font_weight(FontWeight::MEDIUM).text_color(p.text).child(count.to_string())))
}

// ---- the panel -----------------------------------------------------------------------------------------------------

/// What the panel asks of its window.
pub enum PanelEvent {
    /// It has closed (drop it).
    Closed,
    /// "Remote settings".
    OpenSettings,
    /// "Connect to a computer…".
    ConnectToComputer,
}

/// Looks up the title of the terminal a session is (for "viewing …").
pub type Resolve = Rc<dyn Fn(&str, &App) -> Option<String>>;

pub struct RemotePanel {
    /// The badge's place, which the panel opens under.
    badge: Rc<Cell<Option<Bounds<Pixels>>>>,
    clock: Clock,
    appear: Motion,
    closing: bool,
    copied: Option<std::time::Instant>,
    resolve: Resolve,
    focus_handle: FocusHandle,
    _sub: Subscription,
}

impl EventEmitter<PanelEvent> for RemotePanel {}

impl Focusable for RemotePanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl RemotePanel {
    /// A panel under the badge (wherever it is at each frame).
    pub fn new(badge: Rc<Cell<Option<Bounds<Pixels>>>>, resolve: Resolve, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut clock = Clock::new();
        clock.tick(std::time::Instant::now());
        let mut appear = Motion::at(springs::LIVELY, 0.);
        appear.set_target(1., clock.now(), Theme::get(cx).animate());
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        Self { badge, clock, appear, closing: false, copied: None, resolve, focus_handle, _sub: cx.observe_global::<RemoteState>(|_, cx| cx.notify()) }
    }

    /// Ends what is open (a pairing; a request counts as rejected) and closes.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.closing = true;
        if let Some(state) = cx.try_global::<RemoteState>()
            && let Some(pairing) = &state.pairing
        {
            if pairing.request.is_some() {
                service::confirm(cx, false);
            } else {
                service::cancel_pairing(cx);
            }
        }
        let animate = Theme::get(cx).animate();
        let now = self.clock.now();
        let v = self.appear.value(now).clamp(0., 1.);
        self.appear = Motion::at(springs::SNAPPY, v);
        self.appear.set_target(0., now, animate);
        if animate {
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(Duration::from_millis(170)).await;
                let _ = this.update(cx, |_, cx| cx.emit(PanelEvent::Closed));
            })
            .detach();
        } else {
            cx.emit(PanelEvent::Closed);
        }
        cx.notify();
    }

    fn chip(id: impl Into<ElementId>, label: &'static str, p: &Palette) -> Stateful<Div> {
        div()
            .id(id)
            .h(px(24.))
            .px(px(8.))
            .flex()
            .flex_none()
            .items_center()
            .rounded(px(6.))
            .bg(p.tile_bg)
            .border_1()
            .border_color(p.divider)
            .text_xs()
            .text_color(p.text_secondary)
            .cursor_pointer()
            .hover(|s| s.bg(p.hover).text_color(p.text))
            .child(label)
    }

    fn item(id: &'static str, glyph: IconName, label: &'static str, enabled: bool, p: &Palette) -> Stateful<Div> {
        div()
            .id(id)
            .mx(px(5.))
            .h(px(32.))
            .px(px(9.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(7.))
            .text_sm()
            .text_color(if enabled { p.text } else { p.text_tertiary })
            .when(enabled, |d| d.cursor_pointer().hover(|s| s.bg(p.hover)).active(|s| s.bg(p.pressed)))
            .when(!enabled, |d| d.opacity(0.6))
            .child(icon(glyph, px(14.), if enabled { p.text_secondary } else { p.text_tertiary }))
            .child(div().flex_1().min_w_0().truncate().child(label))
    }

    fn device_row(&self, i: usize, d: &DeviceView, now: u64, p: &Palette, cx: &mut Context<Self>) -> AnyElement {
        let title = d.viewing.as_deref().and_then(|s| (self.resolve)(s, cx));
        let status = device_status(d, title.as_deref(), now);
        let (id, id2) = (d.id.clone(), d.id.clone());
        div()
            .id(("remote-device", i))
            .mx(px(5.))
            .px(px(9.))
            .py(px(7.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(7.))
            .hover(|s| s.bg(p.hover))
            .child(
                div()
                    .size(px(22.))
                    .flex_none()
                    .rounded(px(6.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(Hsla { a: if d.connected { 0.14 } else { 0.06 }, ..p.accent })
                    .child(icon(device_icon(d.kind), px(13.), if d.connected { p.accent } else { p.text_tertiary })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(div().truncate().text_sm().child(d.name.clone()))
                    .child(div().truncate().text_xs().text_color(if d.connected { p.accent } else { p.text_tertiary }).child(status)),
            )
            .when(d.connected, |row| {
                row.child(Self::chip(("remote-disconnect", i), t!("Disconnect"), p).on_click(cx.listener(move |_, _, _, cx| service::disconnect(cx, &id))))
            })
            .child(Self::chip(("remote-remove", i), t!("Remove"), p).on_click(cx.listener(move |_, _, _, cx| service::remove(cx, &id2))))
            .into_any_element()
    }

    /// The QR code and the link (or, once a device asked, its name and the code to compare).
    fn pairing(&self, pairing: &PairingView, p: &Palette, mono: SharedString, cx: &mut Context<Self>) -> AnyElement {
        let col = div().mx(px(5.)).px(px(9.)).py(px(8.)).flex().flex_col().items_center().gap(px(10.));
        if let Some((name, code)) = &pairing.request {
            // "123 456": the two halves read easier
            let spaced = if code.len() == 6 { format!("{} {}", &code[..3], &code[3..]) } else { code.clone() };
            return col
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(name.clone()))
                .child(div().text_xs().text_color(p.text_secondary).text_center().child(t!("Does this code match the one on the device?")))
                .child(
                    div()
                        .w_full()
                        .py(px(10.))
                        .rounded(px(8.))
                        .bg(p.tile_bg)
                        .border_1()
                        .border_color(p.divider)
                        .flex()
                        .justify_center()
                        .font_family(mono)
                        .text_size(px(28.))
                        .line_height(px(34.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(p.text)
                        .child(spaced),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .gap(px(8.))
                        .child(
                            div()
                                .id("remote-reject")
                                .flex_1()
                                .h(px(30.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(7.))
                                .bg(p.tile_bg)
                                .border_1()
                                .border_color(p.divider)
                                .text_sm()
                                .text_color(p.text_secondary)
                                .cursor_pointer()
                                .hover(|s| s.bg(p.hover).text_color(p.text))
                                .child(t!("Reject"))
                                .on_click(cx.listener(|_, _, _, cx| service::confirm(cx, false))),
                        )
                        .child(
                            div()
                                .id("remote-confirm")
                                .flex_1()
                                .h(px(30.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .rounded(px(7.))
                                .bg(p.accent)
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(p.accent_text)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .active(|s| s.opacity(0.8))
                                .child(t!("Confirm"))
                                .on_click(cx.listener(|_, _, _, cx| service::confirm(cx, true))),
                        ),
                )
                .into_any_element();
        }
        let link = pairing.link.clone();
        let copied = self.copied.is_some_and(|at| at.elapsed() < COPIED_FOR);
        col.child(qr(&pairing.qr_svg, QR_SIZE))
            .child(div().text_xs().text_color(p.text_secondary).text_center().child(t!("Scan this with the inalterm app, or copy the link")))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h(px(26.))
                            .px(px(8.))
                            .flex()
                            .items_center()
                            .rounded(px(6.))
                            .bg(p.tile_bg)
                            .border_1()
                            .border_color(p.divider)
                            .font_family(mono)
                            .text_size(px(11.))
                            .text_color(p.text_secondary)
                            .child(div().min_w_0().truncate().child(pairing.link.clone())),
                    )
                    .child(
                        div()
                            .id("remote-copy")
                            .size(px(26.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(6.))
                            .bg(p.tile_bg)
                            .border_1()
                            .border_color(p.divider)
                            .cursor_pointer()
                            .hover(|s| s.bg(p.hover))
                            .active(|s| s.bg(p.pressed))
                            .child(icon(if copied { IconName::Check } else { IconName::Copy }, px(13.), if copied { p.accent } else { p.text_secondary }))
                            .tooltip(|window, cx| inal_ui::widgets::tooltip(t!("Copy the link").into(), None, window, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(link.clone()));
                                this.copied = Some(std::time::Instant::now());
                                cx.notify();
                                cx.spawn(async move |this, cx| {
                                    cx.background_executor().timer(COPIED_FOR + Duration::from_millis(60)).await;
                                    let _ = this.update(cx, |_, cx| cx.notify());
                                })
                                .detach();
                            })),
                    ),
            )
            .child(Self::chip("remote-cancel", t!("Cancel"), p).on_click(cx.listener(|_, _, _, cx| service::cancel_pairing(cx))))
            .into_any_element()
    }
}

impl Render for RemotePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.clock.tick(std::time::Instant::now());
        let now = self.clock.now();
        let theme = Theme::get(cx);
        let (p, mono) = (*theme.palette(), theme.fonts.mono_family.clone());
        let v = self.appear.value(now);
        if self.appear.running(now) {
            window.request_animation_frame();
        }
        let fade = v.clamp(0., 1.);
        let state = cx.try_global::<RemoteState>().cloned().unwrap_or_default();
        let unix = unix_now();

        let mut devices = div().flex().flex_col().py(px(2.));
        if state.devices.is_empty() {
            devices = devices.child(div().mx(px(5.)).px(px(9.)).py(px(8.)).text_xs().text_color(p.text_tertiary).child(t!("No paired devices yet")));
        }
        for (i, d) in state.devices.iter().enumerate() {
            devices = devices.child(self.device_row(i, d, unix, &p, cx));
        }

        let blocked = add_blocked(&state, cx);
        let add: AnyElement = match &state.pairing {
            Some(pairing) => self.pairing(pairing, &p, mono, cx),
            None => div()
                .flex()
                .flex_col()
                .child(
                    Self::item("remote-add", IconName::Plus, t!("Add device"), blocked.is_none(), &p)
                        .when(blocked.is_none(), |d| d.on_click(cx.listener(|_, _, _, cx| service::begin_pairing(cx)))),
                )
                .when_some(blocked, |d, why| d.child(div().mx(px(5.)).px(px(9.)).pb(px(4.)).text_xs().text_color(p.text_tertiary).child(why)))
                .into_any_element(),
        };

        let viewport = window.viewport_size();
        let at = panel_origin(&self.badge);
        let x = f32::from(at.x).clamp(8., (f32::from(viewport.width) - PANEL_W - 8.).max(8.));
        let y = f32::from(at.y) - (1. - v) * 8.;
        let shadow = BoxShadow { color: Hsla { a: 0.3 * fade, ..black() }, offset: point(px(0.), px(12.)), blur_radius: px(32.), spread_radius: px(-6.), inset: false };
        let panel = div()
            .absolute()
            .left(px(x + (1. - v) * PANEL_W * 0.03))
            .top(px(y))
            .w(px(PANEL_W * (0.94 + 0.06 * v.min(1.05))))
            .max_h(px((f32::from(viewport.height) - y - 12.).max(160.)))
            .overflow_hidden()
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
            .child(div().px(px(14.)).pt(px(9.)).pb(px(2.)).text_xs().font_weight(FontWeight::SEMIBOLD).text_color(p.text_tertiary).child(t!("Remote")))
            .child(devices)
            .child(div().h(px(1.)).mx(px(10.)).bg(p.divider))
            .child(div().pt(px(5.)).child(add))
            .child(Self::item("remote-connect", IconName::Monitor, t!("Connect to a computer…"), true, &p).on_click(cx.listener(|this, _, _, cx| {
                cx.emit(PanelEvent::ConnectToComputer);
                this.close(cx);
            })))
            .child(div().h(px(1.)).mx(px(10.)).my(px(5.)).bg(p.divider))
            .child(
                div().pb(px(5.)).child(
                    Self::item("remote-settings", IconName::Settings, t!("Remote settings"), true, &p).on_click(cx.listener(|this, _, _, cx| {
                        cx.emit(PanelEvent::OpenSettings);
                        this.close(cx);
                    })),
                ),
            );
        div()
            .id("remote-scrim")
            .track_focus(&self.focus_handle)
            .absolute()
            .inset_0()
            .occlude()
            .on_key_down(cx.listener(|this, e: &KeyDownEvent, _, cx| {
                if e.keystroke.key == "escape" {
                    this.close(cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, _, _, cx| this.close(cx)))
            .on_mouse_down(MouseButton::Right, cx.listener(|this, _, _, cx| this.close(cx)))
            .child(panel)
    }
}

/// Where a window puts the panel: under the badge's left edge.
pub fn panel_origin(badge: &Cell<Option<Bounds<Pixels>>>) -> Point<Pixels> {
    badge.get().map(|b| b.bottom_left() + point(px(0.), px(6.))).unwrap_or(point(px(40.), px(40.)))
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro
    use super::{DeviceKind, DeviceView, PairingView, RemoteState, ago, badge_wanted, connected_count, device_status, qr_squares};

    #[test]
    fn qr_squares_read_back_what_qr_svg_drew() {
        let svg = inal_remote::link::qr_svg("inalterm://pair/ABC");
        let (side, squares) = qr_squares(&svg).expect("a QR code");
        // version 1 is 21 modules, plus the 2-module margin on both sides
        assert!(side >= 25, "{side}");
        assert!(squares.len() > 50);
        assert!(squares.iter().all(|&(x, y)| x >= 2 && y >= 2 && x < side - 2 && y < side - 2));
        // the finder pattern's corner square is dark in every QR code
        assert!(squares.contains(&(2, 2)));
        assert_eq!(qr_squares("not a qr code"), None);
    }

    #[test]
    fn ago_reads_in_words() {
        assert_eq!(ago(100, 110), "just now");
        assert_eq!(ago(0, 300), "5 min ago");
        assert_eq!(ago(0, 3 * 3600 + 5), "3 h ago");
        assert_eq!(ago(0, 2 * 86400), "2 d ago");
        assert_eq!(ago(500, 100), "just now", "a clock that went back");
    }

    fn device(connected: bool, last_seen: u64) -> DeviceView {
        DeviceView { id: "a".into(), name: "Pixel".into(), kind: DeviceKind::Phone, connected, last_seen, viewing: None }
    }

    #[test]
    fn a_device_says_where_it_is() {
        assert_eq!(device_status(&device(true, 5), Some("pwsh"), 100), "Connected now · pwsh");
        assert_eq!(device_status(&device(true, 5), None, 100), "Connected now");
        assert_eq!(device_status(&device(false, 0), None, 100), "Not seen yet");
        assert_eq!(device_status(&device(false, 10), None, 400), "Last seen 6 min ago");
    }

    #[test]
    fn the_badge_shows_while_connected_or_pairing() {
        let mut s = RemoteState::default();
        assert!(!badge_wanted(&s));
        s.devices.push(device(false, 1));
        assert!(!badge_wanted(&s), "a paired device that is away shows nothing");
        s.devices.push(device(true, 1));
        assert!(badge_wanted(&s));
        assert_eq!(connected_count(&s), 1);
        s.devices.clear();
        s.pairing = Some(PairingView { link: String::new(), qr_svg: String::new(), request: None });
        assert!(badge_wanted(&s));
    }
}
