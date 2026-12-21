//! The settings page, shown as a tab. Every control writes `tyrus_ui::Settings` at once (saved to
//! `%APPDATA%\tyrus\settings.toml` and applied live); nothing here keeps a copy of its own.
//!
//! The page opens on a specimen: a small terminal drawn with the chosen font, colours, cursor and opacity, over the
//! window's real backdrop, so every change shows where it matters. Themes are little terminals too; pointing at one
//! shows it on the whole window, a click keeps it. "New theme" opens an editor under the specimen: a dozen colours
//! and the 16 ANSI ones, saved as an ordinary Zed theme file in `%APPDATA%\tyrus\themes`.
//!
//! Shortcuts are recorded: a click on one and the next keys pressed take its place. While one is being recorded the
//! page takes every key before any binding does.
//!
//! Motion answers what the user does: the nav marker and the scroll glide to a section, segmented pills and switch
//! knobs slide, all on springs (instant with animations off).

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tyrus_ui::icons::{IconName, icon};
use tyrus_ui::look::Palette;
use tyrus_ui::motion::{Clock, Motion, springs};
use tyrus_ui::{Settings, TerminalColors, Theme, t};
use tyrus_zed::{Draft, Role, Swatch, ThemeEntry};

use crate::keys::{self, SHORTCUTS, Shortcut};
use crate::shells;

pub enum SettingsEvent {
    OpenExtensions,
}

impl EventEmitter<SettingsEvent> for SettingsPage {}

type Setter = fn(&mut Settings, &str);

/// What a slider drags.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Drag {
    Opacity,
    Tint,
    Hue,
    Saturation,
    Lightness,
}

/// The theme being made or changed.
struct Editor {
    draft: Draft,
    /// The user theme it was opened from: saving replaces it.
    from: Option<String>,
    role: Role,
    /// Hue, saturation and lightness of the colour being edited, kept here so a grey or black does not forget its hue.
    hsl: (f32, f32, f32),
    error: Option<SharedString>,
    /// "Delete" was clicked once.
    confirm_delete: bool,
}

/// A shortcut being recorded.
struct Recording {
    shortcut: &'static Shortcut,
    /// The key it takes the place of; none adds one.
    at: Option<usize>,
    /// The modifiers held now.
    held: Modifiers,
    /// Keys another shortcut has, and whether they were let go since: pressing them again takes them.
    taken: Option<(keys::Chord, bool)>,
    note: Option<SharedString>,
    /// It is recorded; what is still held must not set off the new shortcut, so keys are taken until one goes up.
    done: bool,
    _keys: Subscription,
}

pub struct SettingsPage {
    focus_handle: FocusHandle,
    scroll: ScrollHandle,
    clock: Clock,
    opened: f64,
    motions: HashMap<&'static str, Motion>,
    /// The page scrolling to a section a nav item named.
    gliding: Option<Motion>,
    fonts: Vec<SharedString>,
    tracks: HashMap<Drag, Rc<Cell<Option<Bounds<Pixels>>>>>,
    dragging: Option<Drag>,
    /// The page's width last frame (the nav rail hides and rows stack when it is narrow).
    width: Rc<Cell<f32>>,
    /// The theme under the pointer, shown on the window (after a short rest) until the pointer leaves it.
    hovered: Option<SharedString>,
    preview_task: Option<Task<()>>,
    editor: Option<Editor>,
    recording: Option<Recording>,
    /// "Reset all shortcuts" was clicked once.
    confirm_reset: bool,
    name_input: Entity<InputState>,
    hex_input: Entity<InputState>,
    accent_input: Entity<InputState>,
    default_dir_input: Entity<InputState>,
    file_editor_input: Entity<InputState>,
    /// Texts to put in the fields at the next frame (setting one needs the window).
    pending: Vec<(Entity<InputState>, String)>,
    /// Detected coding agents (native + WSL) and their Tyrus MCP connection state (`None` while scanning).
    agents: Option<Vec<tyrus_proto::agents::AgentStatus>>,
    /// Feedback shown under the agent list after connecting/disconnecting (restart hint or error).
    agent_note: Option<(SharedString, bool)>,
    agent_task: Option<Task<()>>,
    _subs: Vec<Subscription>,
}

const CONTENT_W: f32 = 720.;
const NAV_W: f32 = 196.;
/// Below this the nav rail goes.
const NAV_MIN_PAGE: f32 = 860.;
/// Below this a row's control goes under its label.
const STACK_BELOW: f32 = 620.;
const TILE_W: f32 = 156.;
/// How long the pointer rests on a theme before the window shows it.
const PREVIEW_DELAY: std::time::Duration = std::time::Duration::from_millis(380);

/// Accents offered next to the theme's own.
const ACCENTS: [u32; 9] = [0x4CC2FF, 0x2EC4B6, 0x5CCB5F, 0xF2C14E, 0xFF8C42, 0xFF5D73, 0xF06BD0, 0xA78BFA, 0xE8E8E8];

impl SettingsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let name_input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Theme name")));
        let hex_input = cx.new(|cx| InputState::new(window, cx).placeholder("#RRGGBB"));
        let accent_input = cx.new(|cx| InputState::new(window, cx).placeholder("#RRGGBB"));
        let current_accent = Settings::get(cx).accent.clone();
        accent_input.update(cx, |i, cx| i.set_value(current_accent, window, cx));
        let default_dir_input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Automatic")));
        let current_dir = Settings::get(cx).default_dir.clone();
        default_dir_input.update(cx, |i, cx| i.set_value(current_dir, window, cx));
        let file_editor_input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Automatic")));
        let current_editor = Settings::get(cx).editor.clone();
        file_editor_input.update(cx, |i, cx| i.set_value(current_editor, window, cx));
        let focus_handle = cx.focus_handle();
        let subs = vec![
            cx.on_focus_out(&focus_handle, window, |this, _, _, cx| this.stop_recording(cx)),
            cx.observe_global::<Settings>(|_, cx| cx.notify()),
            cx.observe_global::<Theme>(|_, cx| cx.notify()),
            cx.observe_global::<tyrus_zed::ZedStore>(|_, cx| cx.notify()),
            cx.observe_global::<shells::Shells>(|_, cx| cx.notify()),
            cx.subscribe(&name_input, |this, input, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change)
                    && let Some(ed) = this.editor.as_mut()
                {
                    ed.draft.name = input.read(cx).value().to_string();
                    ed.error = None;
                    cx.notify();
                }
            }),
            cx.subscribe(&hex_input, |this, input, ev: &InputEvent, cx| {
                if !matches!(ev, InputEvent::Change) {
                    return;
                }
                let text = input.read(cx).value().to_string();
                let full = matches!(text.trim().trim_start_matches('#').len(), 6 | 8);
                if let Some(c) = tyrus_zed::color::parse_color(&text).filter(|_| full)
                    && let Some(ed) = this.editor.as_mut()
                {
                    ed.draft.set(ed.role, c);
                    ed.hsl = (c.h, c.s, c.l);
                    tyrus_zed::preview_draft(Some(&ed.draft), cx);
                    cx.notify();
                }
            }),
            cx.subscribe(&accent_input, |_, input, ev: &InputEvent, cx| {
                if !matches!(ev, InputEvent::Change) {
                    return;
                }
                let text = input.read(cx).value().trim().to_string();
                let hex = text.trim_start_matches('#');
                if text.is_empty() || (hex.len() == 6 && u32::from_str_radix(hex, 16).is_ok()) {
                    let value = if text.is_empty() { String::new() } else { format!("#{}", hex.to_uppercase()) };
                    Settings::update(cx, |s| s.accent = value);
                }
            }),
            cx.subscribe(&default_dir_input, |_, input, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    let text = input.read(cx).value().trim().to_string();
                    Settings::update(cx, |s| s.default_dir = text);
                }
            }),
            cx.subscribe(&file_editor_input, |_, input, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    let text = input.read(cx).value().trim().to_string();
                    Settings::update(cx, |s| s.editor = text);
                }
            }),
        ];
        // a theme shown for the pointer, or a draft being edited, goes when the page does
        cx.on_release(|this, cx| {
            if this.editor.is_some() {
                tyrus_zed::preview_draft(None, cx);
            } else if this.hovered.is_some() {
                tyrus_zed::preview_theme(None, cx);
            }
        })
        .detach();
        let mut clock = Clock::new();
        clock.tick(Instant::now());
        let opened = clock.now();
        let mut page = Self {
            focus_handle,
            scroll: ScrollHandle::new(),
            clock,
            opened,
            motions: HashMap::new(),
            gliding: None,
            fonts: mono_fonts(cx),
            tracks: HashMap::new(),
            dragging: None,
            width: Rc::new(Cell::new(1000.)),
            hovered: None,
            preview_task: None,
            editor: None,
            recording: None,
            confirm_reset: false,
            name_input,
            hex_input,
            accent_input,
            default_dir_input,
            file_editor_input,
            pending: Vec::new(),
            agents: None,
            agent_note: None,
            agent_task: None,
            _subs: subs,
        };
        page.scan_agents(cx);
        page
    }

    fn scan_agents(&mut self, cx: &mut Context<Self>) {
        self.agents = None;
        let bg = cx.background_executor().spawn(async { tyrus_proto::agents::detect_agents() });
        self.agent_task = Some(cx.spawn(async move |this, cx| {
            let detected = bg.await;
            let _ = this.update(cx, |this, cx| {
                this.agents = Some(detected);
                cx.notify();
            });
        }));
    }

    fn toggle_agent(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(agent) = self.agents.as_ref().and_then(|list| list.get(ix)).cloned() else { return };
        let connect = !agent.connected;
        let key = agent.unique_key();
        let bg = cx.background_executor().spawn(async move {
            if connect {
                tyrus_proto::agents::connect_agent(&agent)
            } else {
                tyrus_proto::agents::disconnect_agent(&agent)
            }
        });
        self.agent_task = Some(cx.spawn(async move |this, cx| {
            let res = bg.await;
            let _ = this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        if let Some(list) = this.agents.as_mut()
                            && let Some(item) = list.iter_mut().find(|a| a.unique_key() == key)
                        {
                            item.connected = connect;
                        }
                        this.agent_note = if connect {
                            Some((t!("Restart open agent sessions to load the new Tyrus MCP tools").into(), false))
                        } else {
                            None
                        };
                    }
                    Err(e) => {
                        this.agent_note = Some((format!("{}: {e}", t!("Could not update config")).into(), true));
                    }
                }
                cx.notify();
            });
        }));
    }

    fn agent_integrations_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let mono = theme.fonts.mono_family.clone();

        let refresh_link = div()
            .id("agents-refresh")
            .text_xs()
            .text_color(p.text_tertiary)
            .cursor_pointer()
            .hover(|s| s.text_color(p.accent).underline())
            .child(t!("Refresh"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.agent_note = None;
                this.scan_agents(cx);
                cx.notify();
            }));

        let Some(agents) = &self.agents else {
            return div()
                .flex()
                .items_center()
                .gap(px(10.))
                .text_xs()
                .text_color(p.text_tertiary)
                .child(t!("Looking for agents…"))
                .into_any_element();
        };

        if agents.is_empty() {
            return div()
                .w_full()
                .max_w(px(440.))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .text_xs()
                        .text_color(p.text_tertiary)
                        .child(t!("No supported agents found (Antigravity, Claude Code, Codex CLI, Gemini CLI, OpenCode).")),
                )
                .child(div().flex().justify_end().child(refresh_link))
                .into_any_element();
        }

        let mut col = div().w_full().max_w(px(440.)).flex().flex_col().gap(px(6.));
        for (ix, a) in agents.iter().enumerate() {
            let on = a.connected;
            let scope_label = a.scope.label();
            col = col.child(
                div()
                    .id(("agent-row", ix))
                    .w_full()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(p.tile_bg)
                    .border_1()
                    .border_color(if on { Hsla { a: 0.45, ..p.accent } } else { p.divider })
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .child(div().text_sm().font_weight(FontWeight::MEDIUM).text_color(p.text).child(a.kind.display_name()))
                                    .child(
                                        div()
                                            .px(px(6.))
                                            .py(px(1.))
                                            .rounded(px(4.))
                                            .bg(p.hover)
                                            .text_size(px(10.5))
                                            .text_color(p.text_secondary)
                                            .child(scope_label),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .font_family(mono.clone())
                                    .text_color(p.text_tertiary)
                                    .truncate()
                                    .child(a.display_path.clone()),
                            ),
                    )
                    .child(
                        div()
                            .id(("agent-toggle", ix))
                            .relative()
                            .flex_none()
                            .w(px(38.))
                            .h(px(22.))
                            .rounded_full()
                            .bg(if on { p.accent } else { p.tile_hover })
                            .border_1()
                            .border_color(if on { p.accent } else { p.border })
                            .cursor_pointer()
                            .child(
                                div()
                                    .absolute()
                                    .top(px(2.))
                                    .left(px(if on { 18. } else { 2. }))
                                    .size(px(16.))
                                    .rounded_full()
                                    .bg(if on { p.accent_text } else { p.text_secondary })
                                    .shadow(vec![BoxShadow {
                                        color: Hsla { a: 0.25, ..black() },
                                        offset: point(px(0.), px(1.)),
                                        blur_radius: px(2.),
                                        spread_radius: px(0.),
                                        inset: false,
                                    }]),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| this.toggle_agent(ix, cx))),
                    ),
            );
        }

        let footer = div()
            .pt(px(2.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_xs()
                    .when_some(self.agent_note.clone(), |d, (msg, is_err)| {
                        d.text_color(if is_err { p.danger } else { p.text_secondary }).child(msg)
                    }),
            )
            .child(refresh_link);

        col.child(footer).into_any_element()
    }

    /// A spring kept per control (a pill's place, a knob's place), moved to `target`.
    fn motion(&mut self, key: &'static str, target: f32, animate: bool) -> f32 {
        let now = self.clock.now();
        let m = self.motions.entry(key).or_insert_with(|| Motion::at(springs::LIVELY, target));
        m.set_target(target, now, animate);
        m.value(now)
    }

    fn any_running(&self) -> bool {
        let now = self.clock.now();
        self.motions.values().any(|m| m.running(now)) || self.gliding.as_ref().is_some_and(|m| m.running(now))
    }

    fn set_input(&mut self, input: &Entity<InputState>, text: String, cx: &mut Context<Self>) {
        self.pending.push((input.clone(), text));
        cx.notify();
    }

    // ---- navigation ------------------------------------------------------------------------------------------------

    /// Scrolls to section `ix`, gliding there when things may move.
    fn go_to(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(item) = self.scroll.bounds_for_item(ix) else { return };
        let container = self.scroll.bounds();
        let off = f32::from(self.scroll.offset().y);
        let max = f32::from(self.scroll.max_offset().y);
        // (an item's bounds are those before scrolling)
        let target = f32::from(container.top() - item.top()).clamp(-max, 0.);
        if Theme::get(cx).animate() {
            let now = self.clock.now();
            let mut m = Motion::at(springs::SMOOTH, off);
            m.set_target(target, now, true);
            self.gliding = Some(m);
        } else {
            self.scroll.set_offset(point(px(0.), px(target)));
        }
        cx.notify();
    }

    /// The section at the top of the view (the last one once the page is scrolled to its end).
    fn current_section(&self, count: usize) -> usize {
        if count == 0 {
            return 0;
        }
        let max = f32::from(self.scroll.max_offset().y);
        if max > 1. && f32::from(self.scroll.offset().y) <= -max + 2. {
            return count - 1;
        }
        let top = self.scroll.bounds().top() - self.scroll.offset().y + px(80.);
        (0..count).rev().find(|&i| self.scroll.bounds_for_item(i).is_some_and(|b| b.top() <= top)).unwrap_or(0)
    }

    // ---- sliders ---------------------------------------------------------------------------------------------------

    fn drag_to(&mut self, d: Drag, x: Pixels, cx: &mut Context<Self>) {
        let Some(b) = self.tracks.get(&d).and_then(|s| s.get()) else { return };
        let v = ((x - b.origin.x) / b.size.width).clamp(0., 1.);
        match d {
            Drag::Opacity => Settings::update(cx, |s| s.terminal_opacity = (v * 100.).round() / 100.),
            Drag::Tint => Settings::update(cx, |s| s.tint = (v * 100.).round() as i32),
            Drag::Hue | Drag::Saturation | Drag::Lightness => {
                let Some(ed) = self.editor.as_mut() else { return };
                match d {
                    Drag::Hue => ed.hsl.0 = v.min(0.999),
                    Drag::Saturation => ed.hsl.1 = v,
                    _ => ed.hsl.2 = v,
                }
                let (h, s, l) = ed.hsl;
                ed.draft.set(ed.role, hsla(h, s, l, 1.));
                let hex = tyrus_zed::custom::to_hex6(ed.draft.get(ed.role));
                tyrus_zed::preview_draft(Some(&ed.draft), cx);
                let input = self.hex_input.clone();
                self.set_input(&input, hex, cx);
            }
        }
    }

    /// A track the pointer drags. `stops` paint it as a gradient; without them the accent fills it up to the value.
    #[allow(clippy::too_many_arguments)]
    fn slider(&mut self, d: Drag, value: f32, width: Option<f32>, stops: Option<Vec<Hsla>>, knob: Hsla, dim: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let slot = self.tracks.entry(d).or_default().clone();
        let v = value.clamp(0., 1.);
        let w = width.unwrap_or_else(|| slot.get().map(|b| f32::from(b.size.width)).unwrap_or(200.));
        let track = div().absolute().left_0().right_0().top(px(8.)).h(px(6.)).rounded_full().overflow_hidden();
        let track = match stops {
            None => track.bg(p.tile_hover).child(div().h_full().w(px(w * v)).rounded_full().bg(p.accent)),
            Some(stops) => {
                // a gradient through every stop, one two-stop piece after another
                let mut t = track.flex();
                let n = stops.len().saturating_sub(1);
                for (i, pair) in stops.windows(2).enumerate() {
                    let piece = div().flex_1().h_full().bg(linear_gradient(90., linear_color_stop(pair[0], 0.), linear_color_stop(pair[1], 1.)));
                    t = t.child(piece.when(i == 0, |d| d.rounded_l_full()).when(i + 1 == n, |d| d.rounded_r_full()));
                }
                t
            }
        };
        div()
            .id(SharedString::from(format!("track-{d:?}")))
            .relative()
            .when_some(width, |e, w| e.w(px(w)).flex_none())
            .when(width.is_none(), |e| e.flex_1().min_w(px(120.)))
            .h(px(22.))
            .cursor_pointer()
            .when(dim, |e| e.opacity(0.45))
            .child(canvas(move |b, _, _| slot.set(Some(b)), |_, _, _, _| {}).absolute().inset_0())
            .child(track)
            .child(
                div()
                    .absolute()
                    .top(px(3.))
                    .left(px(w * v - 8.))
                    .size(px(16.))
                    .rounded_full()
                    .bg(knob)
                    .border_2()
                    .border_color(if p.dark { white() } else { p.card_bg })
                    .shadow(vec![BoxShadow { color: Hsla { a: 0.35, ..black() }, offset: point(px(0.), px(1.)), blur_radius: px(3.), spread_radius: px(0.), inset: false }]),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, e: &MouseDownEvent, _, cx| {
                    this.dragging = Some(d);
                    this.drag_to(d, e.position.x, cx);
                }),
            )
            .into_any_element()
    }

    // ---- small controls --------------------------------------------------------------------------------------------

    fn segmented(&mut self, key: &'static str, options: &[(&'static str, &'static str)], current: &str, set: Setter, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx);
        let (p, animate) = (*theme.palette(), theme.animate());
        // each segment is as wide as its label; the pill glides to the chosen one and takes its width
        let widths: Vec<f32> = options.iter().map(|(_, l)| (l.chars().count() as f32 * 6.6 + 22.).max(44.)).collect();
        let idx = options.iter().position(|(v, _)| v.eq_ignore_ascii_case(current)).unwrap_or(0);
        let left: f32 = widths[..idx].iter().sum();
        let x = self.motion(key, left, animate);
        let w = self.motion(width_key(key), widths[idx], animate);
        let mut row = div()
            .relative()
            .flex()
            .flex_none()
            .h(px(30.))
            .p(px(2.))
            .rounded(px(8.))
            .bg(p.tile_bg)
            .border_1()
            .border_color(p.divider)
            .child(div().absolute().top(px(2.)).left(px(2. + x)).w(px(w)).h(px(24.)).rounded(px(6.)).bg(p.card_bg).border_1().border_color(Hsla { a: 0.6, ..p.accent }));
        for (i, (value, label)) in options.iter().enumerate() {
            let value = *value;
            row = row.child(
                div()
                    .id(SharedString::from(format!("{key}-{i}")))
                    .relative()
                    .w(px(widths[i]))
                    .h(px(24.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_xs()
                    .cursor_pointer()
                    .text_color(if i == idx { p.text } else { p.text_secondary })
                    .when(i != idx, |d| d.hover(|s| s.text_color(p.text)))
                    .when(i == idx, |d| d.font_weight(FontWeight::MEDIUM))
                    .child(*label)
                    .on_click(cx.listener(move |_, _, _, cx| Settings::update(cx, |s| set(s, value)))),
            );
        }
        row.into_any_element()
    }

    fn switch(&mut self, key: &'static str, on: bool, toggle: fn(&mut Settings), cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx);
        let (p, animate) = (*theme.palette(), theme.animate());
        let k = self.motion(key, if on { 1. } else { 0. }, animate);
        let t = k.clamp(0., 1.);
        div()
            .id(key)
            .relative()
            .flex_none()
            .w(px(38.))
            .h(px(22.))
            .rounded_full()
            .bg(mix(p.tile_hover, p.accent, t))
            .border_1()
            .border_color(mix(p.border, p.accent, t))
            .cursor_pointer()
            .child(
                div()
                    .absolute()
                    .top(px(2.))
                    .left(px(2. + 16. * k))
                    .size(px(16.))
                    .rounded_full()
                    .bg(mix(p.text_secondary, p.accent_text, t))
                    .shadow(vec![BoxShadow { color: Hsla { a: 0.25, ..black() }, offset: point(px(0.), px(1.)), blur_radius: px(2.), spread_radius: px(0.), inset: false }]),
            )
            .on_click(cx.listener(move |_, _, _, cx| Settings::update(cx, toggle)))
            .into_any_element()
    }

    fn stepper(&self, id: &'static str, value: String, minus: fn(&mut Settings), plus: fn(&mut Settings), cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let button = |id: SharedString, glyph: IconName, f: fn(&mut Settings), cx: &mut Context<Self>| {
            div()
                .id(id)
                .size(px(26.))
                .rounded(px(6.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .active(|s| s.bg(p.pressed))
                .child(icon(glyph, px(13.), p.text_secondary))
                .on_click(cx.listener(move |_, _, _, cx| Settings::update(cx, f)))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .p(px(2.))
            .rounded(px(8.))
            .bg(p.tile_bg)
            .border_1()
            .border_color(p.divider)
            .child(button(format!("{id}-minus").into(), IconName::Minus, minus, cx))
            .child(div().w(px(54.)).text_center().text_sm().font_weight(FontWeight::MEDIUM).child(value))
            .child(button(format!("{id}-plus").into(), IconName::Plus, plus, cx))
            .into_any_element()
    }

    fn chips(&self, group: &'static str, items: Vec<Chip>, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let mut wrap = div().flex().flex_wrap().gap(px(6.)).max_w(px(440.));
        for (i, chip) in items.into_iter().enumerate() {
            let Chip { label, selected, font, run } = chip;
            wrap = wrap.child(
                div()
                    .id((group, i))
                    .h(px(28.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .rounded(px(7.))
                    .border_1()
                    .text_xs()
                    .cursor_pointer()
                    .when(selected, |d| d.bg(Hsla { a: 0.14, ..p.accent }).border_color(Hsla { a: 0.7, ..p.accent }).text_color(p.text))
                    .when(!selected, |d| d.bg(p.tile_bg).border_color(p.divider).text_color(p.text_secondary).hover(|s| s.bg(p.tile_hover).text_color(p.text)))
                    .when_some(font, |d, f| d.font_family(f).text_sm())
                    .child(label)
                    .on_click(move |_, _, cx| run(cx)),
            );
        }
        wrap.into_any_element()
    }

    /// A text field in the page's look.
    fn field(&self, input: &Entity<InputState>, width: f32, mono: Option<SharedString>, p: &Palette) -> AnyElement {
        div()
            .w(px(width))
            .h(px(30.))
            .flex()
            .flex_none()
            .items_center()
            .px(px(6.))
            .rounded(px(7.))
            .bg(p.tile_bg)
            .border_1()
            .border_color(p.divider)
            .text_sm()
            .when_some(mono, |d, f| d.font_family(f))
            .child(div().flex_1().child(Input::new(input).appearance(false).bordered(false).focus_bordered(false)))
            .into_any_element()
    }

    // ---- the specimen ----------------------------------------------------------------------------------------------

    /// A small terminal in the terminal's real font, colours, cursor and opacity.
    fn specimen(&self, now: f64, animate: bool, cx: &App) -> AnyElement {
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let s = Settings::get(cx);
        let t = theme.terminal;
        let mono = theme.fonts.mono_family.clone();
        let size = s.font_size.clamp(9., 20.);
        let line = (size * s.line_height).round();
        let a = t.ansi;
        let span = |text: &'static str, c: Hsla| div().flex_none().text_color(c).child(text);
        let line_div = || div().flex().h(px(line)).items_center().whitespace_nowrap();
        let cursor = {
            let base = div().flex_none().relative().w(px((size * 0.6).round())).h(px(line));
            match s.cursor_style.as_str() {
                "block" => base.bg(t.cursor),
                "underline" => base.child(div().absolute().left_0().right_0().bottom(px(1.)).h(px(2.)).bg(t.cursor)),
                _ => base.child(div().absolute().left_0().top(px(2.)).bottom(px(2.)).w(px(2.)).bg(t.cursor)),
            }
        };
        let prompt = |cmd: &'static str| {
            line_div()
                .child(span("~\\code\\", t.dim_foreground))
                .child(span("tyrus", a[6]))
                .child(span(" on ", t.dim_foreground))
                .child(span("main", a[5]))
                .child(span(" ❯ ", p.accent))
                .child(span(cmd, t.foreground))
        };
        // the one entrance on the page: the specimen settles in when the page opens
        let since = (now - self.opened).max(0.);
        let v = if animate { springs::SMOOTH.eval(0., 0., 1., since).0 as f32 } else { 1. };
        let ansi_row = |from: usize| div().flex().gap(px(3.)).children((from..from + 8).map(|i| div().w(px(14.)).h(px(8.)).rounded(px(2.)).bg(a[i])));
        div()
            .relative()
            .top(px((1. - v) * 10.))
            .opacity(v.clamp(0., 1.))
            .w_full()
            .rounded(px(10.))
            .overflow_hidden()
            .border_1()
            .border_color(p.border)
            .bg(theme.terminal_background())
            .child(
                div()
                    .px(px(16.))
                    .py(px(12.))
                    .flex()
                    .flex_col()
                    .font_family(mono)
                    .text_size(px(size))
                    .line_height(px(line))
                    .text_color(t.foreground)
                    .child(prompt("cargo test"))
                    .child(line_div().child(span("   Compiling ", a[2])).child(span("tyrus-term v0.4.2", t.foreground)))
                    .child(line_div().child(span("warning", a[3])).child(span(": unused variable ", t.foreground)).child(span("`cols`", a[11])))
                    .child(
                        line_div()
                            .child(span("test result: ", t.foreground))
                            .child(span("ok", a[2]))
                            .child(span(". 70 passed; ", t.foreground))
                            .child(span("1 failed", a[1])),
                    )
                    .child(
                        line_div()
                            .child(span("selected ", t.dim_foreground))
                            .child(div().flex_none().bg(t.selection).text_color(t.foreground).child("text looks like this"))
                            .child(span(", links ", t.dim_foreground))
                            .child(div().flex_none().text_color(a[4]).underline().child("https://zed.dev")),
                    )
                    .child(prompt("").child(cursor)),
            )
            .child(div().absolute().right(px(12.)).bottom(px(10.)).flex().flex_col().gap(px(3.)).child(ansi_row(0)).child(ansi_row(8)))
            .into_any_element()
    }

    // ---- themes ----------------------------------------------------------------------------------------------------

    fn hover_theme(&mut self, name: SharedString, on: bool, cx: &mut Context<Self>) {
        if self.editor.is_some() {
            return;
        }
        if on {
            // a pointer passing over the tiles doesn't flash every theme: it has to rest on one
            self.hovered = Some(name.clone());
            self.preview_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PREVIEW_DELAY).await;
                let _ = this.update(cx, |this, cx| {
                    if this.hovered.as_ref() == Some(&name) {
                        tyrus_zed::preview_theme(Some(&name), cx);
                    }
                });
            }));
        } else if self.hovered.as_ref() == Some(&name) {
            self.hovered = None;
            self.preview_task = None;
            tyrus_zed::preview_theme(None, cx);
        }
    }

    fn tile(&self, name: SharedString, label: SharedString, sw: &Swatch, selected: bool, user: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let mono = theme.fonts.mono_family.clone();
        let group: SharedString = format!("tile-{name}").into();
        let (hover_name, click_name, edit_name) = (name.clone(), name.clone(), name.clone());
        div()
            .id(SharedString::from(format!("theme-{name}")))
            .group(group.clone())
            .w(px(TILE_W))
            .flex()
            .flex_col()
            .gap(px(6.))
            .cursor_pointer()
            .child(
                div()
                    .relative()
                    .h(px(88.))
                    .p(px(2.))
                    .rounded(px(9.))
                    .border_2()
                    .border_color(if selected { p.accent } else { Hsla { a: 0., ..p.accent } })
                    .child(div().size_full().rounded(px(6.)).border_1().border_color(p.border).child(tyrus_zed::theme_thumb(sw, mono, 5.)))
                    .when(user, |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("edit-{name}")))
                                .absolute()
                                .top(px(8.))
                                .right(px(8.))
                                .size(px(24.))
                                .rounded(px(6.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .bg(p.card_bg)
                                .border_1()
                                .border_color(p.border)
                                .opacity(0.)
                                .group_hover(group.clone(), |s| s.opacity(1.))
                                .hover(|s| s.bg(p.tile_hover))
                                .child(icon(IconName::PencilLine, px(12.), p.text))
                                .tooltip(|window, cx| tyrus_ui::widgets::tooltip(t!("Edit theme").into(), None, window, cx))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_editor(Some(edit_name.to_string()), window, cx);
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .px(px(4.))
                    .text_xs()
                    .text_color(if selected { p.text } else { p.text_secondary })
                    .when(selected, |d| d.font_weight(FontWeight::MEDIUM))
                    .group_hover(group, |s| s.text_color(p.text))
                    .truncate()
                    .child(label),
            )
            .on_hover(cx.listener(move |this, on: &bool, _, cx| this.hover_theme(hover_name.clone(), *on, cx)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.hovered = None;
                this.preview_task = None;
                tyrus_zed::apply_theme(&click_name, cx);
            }))
            .into_any_element()
    }

    fn new_tile(&self, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        div()
            .id("new-theme")
            .w(px(TILE_W))
            .h(px(88.))
            .rounded(px(9.))
            .border_1()
            .border_color(p.border)
            .bg(p.tile_bg)
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(6.))
            .cursor_pointer()
            .text_xs()
            .text_color(p.text_secondary)
            .hover(|s| s.bg(p.tile_hover).text_color(p.text).border_color(Hsla { a: 0.6, ..p.accent }))
            .child(icon(IconName::Plus, px(16.), p.accent))
            .child(t!("New theme"))
            .on_click(cx.listener(|this, _, window, cx| this.open_editor(None, window, cx)))
            .into_any_element()
    }

    fn gallery(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let applied = tyrus_zed::applied_theme(cx);
        let themes = tyrus_zed::installed_themes(cx);
        let group = |title: &'static str, tiles: Vec<AnyElement>| {
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(div().text_xs().text_color(p.text_tertiary).child(title))
                .child(div().flex().flex_wrap().gap(px(14.)).children(tiles))
        };
        let tile_of = |this: &Self, e: &ThemeEntry, cx: &mut Context<Self>| this.tile(e.name.clone(), e.name.clone(), &e.swatch, e.applied, e.is_user(), cx);

        let base = base_swatch(cx);
        let mut yours = vec![self.tile("".into(), t!("Default look").into(), &base, applied.is_empty(), false, cx)];
        for e in themes.iter().filter(|e| e.is_user()) {
            yours.push(tile_of(self, e, cx));
        }
        yours.push(self.new_tile(cx));
        let builtin: Vec<AnyElement> = themes.iter().filter(|e| e.builtin).map(|e| tile_of(self, e, cx)).collect();
        let extensions: Vec<AnyElement> = themes.iter().filter(|e| !e.builtin && !e.is_user()).map(|e| tile_of(self, e, cx)).collect();
        let has_extensions = !extensions.is_empty();
        div()
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(group(t!("Yours"), yours))
            .child(group(t!("Built in"), builtin))
            .when(has_extensions, |d| d.child(group(t!("From extensions"), extensions)))
            .child(
                div()
                    .id("more-themes")
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .text_sm()
                    .text_color(p.accent)
                    .cursor_pointer()
                    .hover(|s| s.underline())
                    .child(icon(IconName::Puzzle, px(14.), p.accent))
                    .child(t!("Get more themes from Zed's library"))
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::OpenExtensions))),
            )
            .into_any_element()
    }

    // ---- the theme editor ------------------------------------------------------------------------------------------

    fn open_editor(&mut self, from: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.hovered.take().is_some() {
            tyrus_zed::preview_theme(None, cx);
        }
        let draft = match from.as_deref().and_then(|n| tyrus_zed::draft_of(n, cx)) {
            Some(d) => d,
            None => {
                let mut d = Draft::from_look(Theme::get(cx));
                d.name = tyrus_zed::free_name(t!("My theme"), None, cx);
                d
            }
        };
        let role = Role::Window;
        let c = draft.get(role);
        let name = draft.name.clone();
        let hex = tyrus_zed::custom::to_hex6(c);
        tyrus_zed::preview_draft(Some(&draft), cx);
        self.editor = Some(Editor { draft, from, role, hsl: (c.h, c.s, c.l), error: None, confirm_delete: false });
        self.name_input.update(cx, |i, cx| i.set_value(name, window, cx));
        self.hex_input.update(cx, |i, cx| i.set_value(hex, window, cx));
        self.go_to(0, cx);
        cx.notify();
    }

    fn close_editor(&mut self, cx: &mut Context<Self>) {
        if self.editor.take().is_some() {
            tyrus_zed::preview_draft(None, cx);
        }
        cx.notify();
    }

    fn pick_role(&mut self, role: Role, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut() else { return };
        ed.role = role;
        let c = ed.draft.get(role);
        ed.hsl = (c.h, c.s, c.l);
        let hex = tyrus_zed::custom::to_hex6(c);
        let input = self.hex_input.clone();
        self.set_input(&input, hex, cx);
    }

    fn save_editor(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_ref() else { return };
        let (draft, from) = (ed.draft.clone(), ed.from.clone());
        match tyrus_zed::save_user_theme(&draft, from.as_deref(), cx) {
            Ok(_) => self.editor = None,
            Err(e) => {
                if let Some(ed) = self.editor.as_mut() {
                    ed.error = Some(format!("{} {e}", t!("The theme could not be saved:")).into());
                }
            }
        }
        cx.notify();
    }

    fn delete_editing(&mut self, cx: &mut Context<Self>) {
        let Some(ed) = self.editor.as_mut() else { return };
        let Some(name) = ed.from.clone() else { return };
        if !ed.confirm_delete {
            ed.confirm_delete = true;
            cx.notify();
            return;
        }
        self.editor = None;
        tyrus_zed::preview_draft(None, cx);
        tyrus_zed::delete_user_theme(&name, cx);
        cx.notify();
    }

    fn editor_view(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let mono = theme.fonts.mono_family.clone();
        let Some(ed) = self.editor.as_ref() else { return div().into_any_element() };
        let (draft, role, (h, s, l)) = (ed.draft.clone(), ed.role, ed.hsl);
        let (from, error, confirm) = (ed.from.clone(), ed.error.clone(), ed.confirm_delete);
        let current = draft.get(role);

        let role_row = |r: Role, label: &'static str, cx: &mut Context<Self>| {
            let c = draft.get(r);
            let on = r == role;
            div()
                .id(SharedString::from(format!("role-{r:?}")))
                .h(px(30.))
                .px(px(8.))
                .flex()
                .items_center()
                .gap(px(10.))
                .rounded(px(6.))
                .cursor_pointer()
                .when(on, |d| d.bg(p.selection))
                .when(!on, |d| d.hover(|s| s.bg(p.hover)))
                .child(div().size(px(16.)).rounded(px(4.)).bg(c).border_1().border_color(if on { p.accent } else { p.border }))
                .child(div().flex_1().text_sm().text_color(if on { p.text } else { p.text_secondary }).child(label))
                .child(div().text_xs().font_family(mono.clone()).text_color(p.text_tertiary).child(tyrus_zed::custom::to_hex6(c)))
                .on_click(cx.listener(move |this, _, _, cx| this.pick_role(r, cx)))
        };
        let names: [&'static str; 6] = [t!("Background"), t!("Panels"), t!("Text"), t!("Muted text"), t!("Accent"), t!("Lines")];
        let term_names: [&'static str; 4] = [t!("Background"), t!("Text"), t!("Cursor"), t!("Selection")];
        let mut window_roles = div().flex().flex_col().gap(px(1.));
        for (r, n) in Role::WINDOW.into_iter().zip(names) {
            window_roles = window_roles.child(role_row(r, n, cx));
        }
        let mut term_roles = div().flex().flex_col().gap(px(1.));
        for (r, n) in Role::TERMINAL.into_iter().zip(term_names) {
            term_roles = term_roles.child(role_row(r, n, cx));
        }
        let ansi_names = ["black", "red", "green", "yellow", "blue", "magenta", "cyan", "white"];
        let ansi = |from: u8, cx: &mut Context<Self>| {
            div().flex().gap(px(4.)).children((from..from + 8).map(|i| {
                let r = Role::Ansi(i);
                let on = r == role;
                let name: SharedString = format!("{}{}", if i >= 8 { "bright " } else { "" }, ansi_names[usize::from(i % 8)]).into();
                div()
                    .id(SharedString::from(format!("ansi-{i}")))
                    .size(px(24.))
                    .rounded(px(5.))
                    .bg(draft.get(r))
                    .border_2()
                    .border_color(if on { p.accent } else { p.border })
                    .cursor_pointer()
                    .tooltip(move |window, cx| tyrus_ui::widgets::tooltip(name.clone(), None, window, cx))
                    .on_click(cx.listener(move |this, _, _, cx| this.pick_role(r, cx)))
            }))
        };
        let ansi_normal = ansi(0, cx);
        let ansi_bright = ansi(8, cx);

        let hue_stops: Vec<Hsla> = (0..=6).map(|i| hsla((i as f32 / 6.).min(0.999), 1., 0.5, 1.)).collect();
        let sat_stops = vec![hsla(h, 0., l, 1.), hsla(h, 1., l, 1.)];
        let light_stops = vec![hsla(h, s, 0., 1.), hsla(h, s, 0.5, 1.), hsla(h, s, 1., 1.)];
        let hue = self.slider(Drag::Hue, h, None, Some(hue_stops), hsla(h, 1., 0.5, 1.), false, cx);
        let sat = self.slider(Drag::Saturation, s, None, Some(sat_stops), current, false, cx);
        let light = self.slider(Drag::Lightness, l, None, Some(light_stops), current, false, cx);
        let slider_row =
            |label: &'static str, el: AnyElement| div().flex().items_center().gap(px(12.)).child(div().w(px(76.)).flex_none().text_xs().text_color(p.text_secondary).child(label)).child(el);
        let contrast = contrast_of(&draft, role).map(|(ratio, against)| {
            let low = ratio < 3.0;
            let note = if low { format!(" ({})", t!("hard to read")) } else { String::new() };
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_xs()
                .text_color(if low { p.danger } else { p.text_tertiary })
                .child(div().size(px(10.)).rounded(px(3.)).bg(against).border_1().border_color(p.border))
                .child(format!("{} {ratio:.1} : 1{note}", t!("Contrast")))
        });
        let hex_field = self.field(&self.hex_input, 110., Some(mono.clone()), &p);
        let name_field = self.field(&self.name_input, 240., None, &p);
        let button = |id: &'static str, label: &'static str, primary: bool| {
            div()
                .id(id)
                .h(px(30.))
                .px(px(14.))
                .flex()
                .items_center()
                .rounded(px(7.))
                .text_sm()
                .cursor_pointer()
                .when(primary, |d| d.bg(p.accent).text_color(p.accent_text).font_weight(FontWeight::MEDIUM).hover(|s| s.opacity(0.9)))
                .when(!primary, |d| d.border_1().border_color(p.border).text_color(p.text).hover(|s| s.bg(p.hover)))
                .child(label)
        };
        let small_title = |text: &'static str| div().px(px(8.)).pt(px(6.)).text_xs().text_color(p.text_tertiary).child(text);

        div()
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(p.border)
            .bg(p.card_bg)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(10.))
                    .px(px(14.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(p.divider)
                    .child(name_field)
                    .child(div().flex_1())
                    .when(from.is_some(), |d| {
                        d.child(
                            div()
                                .id("delete-theme")
                                .h(px(30.))
                                .px(px(10.))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .rounded(px(7.))
                                .text_sm()
                                .cursor_pointer()
                                .text_color(p.danger)
                                .hover(|s| s.bg(p.hover))
                                .child(icon(IconName::Trash, px(13.), p.danger))
                                .child(if confirm { t!("Click again to delete") } else { t!("Delete") })
                                .on_click(cx.listener(|this, _, _, cx| this.delete_editing(cx))),
                        )
                    })
                    .child(button("discard-theme", t!("Cancel"), false).on_click(cx.listener(|this, _, _, cx| this.close_editor(cx))))
                    .child(button("save-theme", t!("Save theme"), true).on_click(cx.listener(|this, _, _, cx| this.save_editor(cx)))),
            )
            .when_some(error, |d, e| d.child(div().px(px(14.)).pt(px(10.)).text_xs().text_color(p.danger).child(e)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(24.))
                    .p(px(12.))
                    .child(
                        div()
                            .w(px(256.))
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(small_title(t!("Window")))
                            .child(window_roles)
                            .child(small_title(t!("Terminal")))
                            .child(term_roles)
                            .child(small_title(t!("ANSI colours, normal and bright")))
                            .child(div().px(px(8.)).pt(px(2.)).flex().flex_col().gap(px(4.)).child(ansi_normal).child(ansi_bright)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(260.))
                            .pt(px(6.))
                            .flex()
                            .flex_col()
                            .gap(px(14.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(12.))
                                    .child(div().size(px(44.)).rounded(px(9.)).bg(current).border_1().border_color(p.border))
                                    .child(hex_field),
                            )
                            .child(slider_row(t!("Hue"), hue))
                            .child(slider_row(t!("Saturation"), sat))
                            .child(slider_row(t!("Lightness"), light))
                            .when_some(contrast, |d, c| d.child(c))
                            .child(
                                div()
                                    .pt(px(4.))
                                    .text_xs()
                                    .text_color(p.text_tertiary)
                                    .child(t!("Saved as a Zed theme file in the themes folder: share it, or open it in Zed.")),
                            ),
                    ),
            )
            .into_any_element()
    }

    // ---- shortcuts -------------------------------------------------------------------------------------------------

    fn record(&mut self, shortcut: &'static Shortcut, at: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
        self.confirm_reset = false;
        let (page, here) = (cx.weak_entity(), window.window_handle());
        let keys = cx.intercept_keystrokes(move |e, window, cx| {
            if window.window_handle() == here && page.update(cx, |this, cx| this.recorded(&e.keystroke, window, cx)).unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        self.recording = Some(Recording { shortcut, at, held: Modifiers::default(), taken: None, note: None, done: false, _keys: keys });
        cx.notify();
    }

    fn stop_recording(&mut self, cx: &mut Context<Self>) {
        if self.recording.take().is_some() {
            cx.notify();
        }
    }

    /// A key came while recording; true when it goes no further.
    fn recorded(&mut self, ks: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(rec) = self.recording.as_mut() else { return false };
        let m = ks.modifiers;
        if !self.focus_handle.is_focused(window) || (ks.key == "f4" && m == Modifiers::alt()) {
            self.stop_recording(cx);
            return false;
        }
        if rec.done || ks.is_modifier_key() {
            return true;
        }
        cx.notify();
        if ks.key == "escape" && m == Modifiers::default() {
            self.recording = None;
            return true;
        }
        let chord = keys::pressed(ks, window.modifiers().shift, cx);
        if !chord.resolve(keys::super_key(Settings::get(cx))).usable() {
            rec.taken = None;
            rec.note = Some(t!("Hold Super, Ctrl, Alt or Win with it: on its own the key belongs to the terminal").into());
            return true;
        }
        let used = keys::used(cx);
        let other = used.by_other(rec.shortcut.id, &chord, cx);
        if let Some((owner, _)) = other {
            match &rec.taken {
                Some((c, true)) if *c == chord => {}
                // held down, not pressed again
                Some((c, false)) if *c == chord => return true,
                _ => {
                    let note = tyrus_ui::i18n::fill(t!("\"{name}\" has these keys. Press them again to take them"), &[("name", tyrus_ui::i18n::tr(owner.label))]);
                    rec.note = Some(note.into());
                    rec.taken = Some((chord, false));
                    return true;
                }
            }
        }
        let (shortcut, at) = (rec.shortcut, rec.at);
        let had = used.by_itself(shortcut.id, &chord, cx);
        rec.done = true;
        Settings::update(cx, |s| {
            if let Some((owner, i)) = other {
                let mut theirs = owner.keys(s);
                theirs.remove(i);
                owner.set_keys(theirs, s);
            }
            let keys = keys::with_key(shortcut.keys(s), at, &chord.to_string(), had);
            shortcut.set_keys(keys, s);
        });
        true
    }

    /// The modifiers SUPER may be; one written by hand into settings.toml is shown too.
    fn super_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let now = keys::super_key(Settings::get(cx));
        let mut options: Vec<Modifiers> = keys::SUPER_KEYS.into_iter().filter_map(keys::super_modifiers).collect();
        if !options.contains(&now) {
            options.push(now);
        }
        let chips = options.into_iter().map(|m| {
            let value = keys::modifier_text(m);
            let label = value.split('-').map(tyrus_ui::widgets::key_label).collect::<Vec<_>>().join("+");
            chip(label, m == now, move |cx| {
                let value = value.clone();
                Settings::update(cx, |s| s.super_key = value)
            })
        });
        self.chips("super-chip", chips.collect(), cx)
    }

    fn shortcut_row(&self, s: &'static Shortcut, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let p = *Theme::get(cx).palette();
        let settings = &Settings::get(cx).clone();
        let keys = s.keys(settings);
        let changed = settings.shortcuts.contains_key(s.id);
        let recording = self.recording.as_ref().filter(|r| !r.done && std::ptr::eq(r.shortcut, s));
        let cap = || div().h(px(28.)).px(px(8.)).flex().flex_none().items_center().gap(px(6.)).rounded(px(7.)).border_1();
        let id = |part: &str, i: usize| SharedString::from(format!("{part}-{}-{i}", s.id));
        let button = |part: &str, name: IconName, tip: SharedString| {
            div()
                .id(id(part, 0))
                .size(px(28.))
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .rounded(px(7.))
                .cursor_pointer()
                .hover(|s| s.bg(p.hover))
                .child(icon(name, px(13.), p.text_tertiary))
                .tooltip(move |window, cx| tyrus_ui::widgets::tooltip(tip.clone(), None, window, cx))
        };
        let prompt = |r: &Recording, cx: &mut Context<Self>| {
            let held = keys::modifier_text(r.held);
            cap()
                .id(id("recording", 0))
                .border_color(p.accent)
                .bg(Hsla { a: 0.14, ..p.accent })
                .text_xs()
                .text_color(p.text)
                .cursor_pointer()
                .child(if held.is_empty() { div().child(t!("Press the keys")) } else { tyrus_ui::widgets::kbd_hint(&held).child("…") })
                .child(div().text_color(p.text_tertiary).child(t!("Esc cancels")))
                .on_click(cx.listener(|this, _, _, cx| this.stop_recording(cx)))
        };

        let mut row = div().flex().flex_wrap().items_center().gap(px(6.)).when(!stack, |d| d.justify_end());
        for (i, key) in keys.iter().enumerate() {
            if let Some(r) = recording.filter(|r| r.at == Some(i)) {
                row = row.child(prompt(r, cx));
                continue;
            }
            let chord = keys::Chord::parse(key).filter(|c| c.resolve(keys::super_key(settings)).usable());
            let clash = chord.as_ref().and_then(|c| keys::clash(s.id, c, settings));
            let wrong: Option<SharedString> = match (&chord, clash) {
                (None, _) => Some(t!("These keys can't be a shortcut").into()),
                (_, Some(other)) => Some(tyrus_ui::i18n::fill(t!("\"{name}\" has these keys too"), &[("name", tyrus_ui::i18n::tr(other.label))]).into()),
                _ => None,
            };
            let group = id("key-group", i);
            row = row.child(
                cap()
                    .id(id("key", i))
                    .group(group.clone())
                    .border_color(if wrong.is_some() { p.danger } else { p.divider })
                    .bg(p.tile_bg)
                    .cursor_pointer()
                    .hover(|s| s.bg(p.tile_hover))
                    .when_some(wrong, |d, w| d.tooltip(move |window, cx| tyrus_ui::widgets::tooltip(w.clone(), None, window, cx)))
                    .child(tyrus_ui::widgets::kbd_hint(key).opacity(1.))
                    .child(
                        div()
                            .id(id("key-off", i))
                            .opacity(0.35)
                            .group_hover(group, |s| s.opacity(1.))
                            .child(icon(IconName::X, px(11.), p.text_tertiary))
                            .tooltip(|window, cx| tyrus_ui::widgets::tooltip(t!("Remove").into(), None, window, cx))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.recording = None;
                                Settings::update(cx, |settings| {
                                    let mut keys = s.keys(settings);
                                    if i < keys.len() {
                                        keys.remove(i);
                                    }
                                    s.set_keys(keys, settings);
                                });
                            })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| this.record(s, Some(i), window, cx))),
            );
        }
        let adding = recording.filter(|r| r.at.is_none());
        row = match adding {
            Some(r) => row.child(prompt(r, cx)),
            None => row
                .when(keys.is_empty() && recording.is_none(), |d| d.child(div().text_xs().text_color(p.text_tertiary).child(t!("None"))))
                .child(button("add", IconName::Plus, t!("Add keys").into()).on_click(cx.listener(move |this, _, window, cx| this.record(s, None, window, cx)))),
        };
        // its place is kept, so the keys stay lined up
        row = row.child(if changed {
            button("reset", IconName::RotateCcw, t!("Back to the default").into())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.recording = None;
                    Settings::update(cx, |settings| drop(settings.shortcuts.remove(s.id)));
                }))
                .into_any_element()
        } else {
            div().size(px(28.)).flex_none().into_any_element()
        });
        let note = recording.and_then(|r| r.note.clone());
        let control = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .when(!stack, |d| d.items_end())
            .child(row)
            .when_some(note, |d, n| d.child(div().text_xs().text_color(p.text_secondary).child(n)))
            .into_any_element();
        self.row(tyrus_ui::i18n::tr(s.label), None, control, stack, &p)
    }

    fn shortcut_rows(&self, stack: bool, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let p = *Theme::get(cx).palette();
        let mut rows = vec![self.row(
            t!("Super key"),
            Some(t!("What \"Super\" stands for in the shortcuts below. Windows keeps many Win combinations for itself")),
            self.super_row(cx),
            stack,
            &p,
        )];
        let mut group = "";
        for s in SHORTCUTS {
            if s.group != group {
                group = s.group;
                rows.push(
                    div()
                        .pt(px(26.))
                        .pb(px(10.))
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(p.text_tertiary)
                        .child(tyrus_ui::i18n::tr(group))
                        .into_any_element(),
                );
            }
            rows.push(self.shortcut_row(s, stack, cx));
        }
        if !Settings::get(cx).shortcuts.is_empty() {
            rows.push(
                div()
                    .py(px(13.))
                    .border_t_1()
                    .border_color(p.divider)
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .id("reset-shortcuts")
                            .text_sm()
                            .text_color(if self.confirm_reset { p.danger } else { p.text_secondary })
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .child(if self.confirm_reset { t!("Click again to reset all shortcuts") } else { t!("Reset all shortcuts") })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.recording = None;
                                if std::mem::replace(&mut this.confirm_reset, true) {
                                    this.confirm_reset = false;
                                    Settings::update(cx, |s| s.shortcuts.clear());
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            );
        }
        rows
    }

    // ---- rows ------------------------------------------------------------------------------------------------------

    fn accent_row(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let mono = theme.fonts.mono_family.clone();
        let own = Settings::get(cx).accent_color();
        let mut row = div().flex().flex_wrap().items_center().gap(px(6.)).max_w(px(440.));
        row = row.child(
            div()
                .id("accent-theme")
                .h(px(26.))
                .px(px(10.))
                .flex()
                .items_center()
                .rounded(px(13.))
                .border_1()
                .border_color(if own.is_none() { Hsla { a: 0.7, ..p.accent } } else { p.divider })
                .bg(if own.is_none() { Hsla { a: 0.14, ..p.accent } } else { p.tile_bg })
                .text_xs()
                .text_color(if own.is_none() { p.text } else { p.text_secondary })
                .cursor_pointer()
                .hover(|s| s.text_color(p.text))
                .child(t!("The theme's"))
                .on_click(cx.listener(|this, _, _, cx| {
                    let input = this.accent_input.clone();
                    this.set_input(&input, String::new(), cx);
                    Settings::update(cx, |s| s.accent.clear());
                })),
        );
        for c in ACCENTS {
            let on = own == Some(c);
            row = row.child(
                div()
                    .id(("accent", c))
                    .size(px(26.))
                    .rounded_full()
                    .border_2()
                    .border_color(if on { p.text } else { Hsla { a: 0., ..p.text } })
                    .p(px(2.))
                    .cursor_pointer()
                    .child(div().size_full().rounded_full().bg(rgb(c)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let hex = format!("#{c:06X}");
                        let input = this.accent_input.clone();
                        this.set_input(&input, hex.clone(), cx);
                        Settings::update(cx, |s| s.accent = hex);
                    })),
            );
        }
        row.child(self.field(&self.accent_input, 96., Some(mono), &p)).into_any_element()
    }

    fn row(&self, label: &'static str, hint: Option<&'static str>, control: AnyElement, stack: bool, p: &Palette) -> AnyElement {
        div()
            .flex()
            .when(stack, |d| d.flex_col().items_start().gap(px(10.)))
            .when(!stack, |d| d.items_center().justify_between().gap(px(24.)))
            .py(px(13.))
            .border_t_1()
            .border_color(p.divider)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .when(!stack, |d| d.w(px(220.)).flex_none())
                    .child(div().text_sm().text_color(p.text).child(label))
                    .when_some(hint, |d, h| d.child(div().text_xs().text_color(p.text_tertiary).child(h))),
            )
            .child(div().when(!stack, |d| d.flex_1().min_w_0().flex().justify_end()).child(control))
            .into_any_element()
    }
}

/// The key of a segmented control's pill width (a second spring next to its place).
fn width_key(key: &'static str) -> &'static str {
    match key {
        "theme" => "theme-w",
        "backdrop" => "backdrop-w",
        "animations" => "animations-w",
        "cursor" => "cursor-w",
        "scrollback" => "scrollback-w",
        "on-close" => "on-close-w",
        "language" => "language-w",
        _ => "other-w",
    }
}

struct Chip {
    label: SharedString,
    selected: bool,
    font: Option<SharedString>,
    run: Rc<dyn Fn(&mut App)>,
}

fn chip(label: impl Into<SharedString>, selected: bool, run: impl Fn(&mut App) + 'static) -> Chip {
    Chip { label: label.into(), selected, font: None, run: Rc::new(run) }
}

fn mix(a: Hsla, b: Hsla, t: f32) -> Hsla {
    let (a, b) = (a.to_rgb(), b.to_rgb());
    let l = |x: f32, y: f32| x + (y - x) * t;
    Rgba { r: l(a.r, b.r), g: l(a.g, b.g), b: l(a.b, b.b), a: l(a.a, b.a) }.into()
}

/// How a role's colour reads against what it sits on (or what sits on it): the WCAG ratio and the other colour.
fn contrast_of(d: &Draft, role: Role) -> Option<(f32, Hsla)> {
    let other = match role {
        Role::Window | Role::Panel => d.text,
        Role::Text | Role::Muted | Role::Accent => d.window,
        Role::TerminalBackground => d.terminal_fg,
        Role::TerminalText | Role::Cursor | Role::Ansi(_) => d.terminal_bg,
        Role::Line | Role::Selection => return None,
    };
    let (a, b) = (tyrus_ui::theme::luminance(d.get(role)), tyrus_ui::theme::luminance(other));
    let (hi, lo) = if a > b { (a, b) } else { (b, a) };
    Some(((hi + 0.05) / (lo + 0.05), other))
}

/// The preview colours of the default look (what shows with no theme applied).
fn base_swatch(cx: &App) -> Swatch {
    let theme = Theme::get(cx);
    let look = tyrus_ui::look::resolve(&theme.sources, &Settings::get(cx).overrides(), theme.system_dark);
    let p = look.palette;
    let t = TerminalColors::for_palette(&p);
    let solid = |c: Hsla| Hsla { a: 1., ..c };
    let background = if p.window_bg.a < 0.5 { t.background } else { solid(p.window_bg) };
    Swatch {
        background,
        surface: solid(p.card_bg),
        text: p.text,
        muted: p.text_secondary,
        accent: p.accent,
        border: p.border,
        terminal_bg: t.background,
        terminal_fg: t.foreground,
        ansi: [t.ansi[1], t.ansi[2], t.ansi[3], t.ansi[4], t.ansi[5], t.ansi[6]],
        dark: p.dark,
    }
}

/// The monospace families installed here, best known first (each chip is drawn in its own font).
fn mono_fonts(cx: &App) -> Vec<SharedString> {
    const KNOWN: &[&str] = &[
        "Cascadia Mono", "Cascadia Code", "Consolas", "JetBrains Mono", "Fira Code", "Fira Mono", "Iosevka", "Hack",
        "Source Code Pro", "IBM Plex Mono", "Ubuntu Mono", "Roboto Mono", "Inconsolata", "Victor Mono", "Monaspace Neon",
        "Geist Mono", "Lucida Console", "Courier New",
    ];
    let all = cx.text_system().all_font_names();
    let mut out: Vec<SharedString> = KNOWN.iter().filter(|k| all.iter().any(|a| a == *k)).map(|k| SharedString::from(*k)).collect();
    for name in &all {
        let l = name.to_lowercase();
        let mono = l.contains(" mono") || l.ends_with(" code") || l.contains("nerd font mono") || l.contains("nf mono");
        if mono && !out.iter().any(|o| o.as_ref() == name) && out.len() < 24 {
            out.push(name.clone().into());
        }
    }
    let current = Settings::get(cx).font_family.clone();
    if !out.iter().any(|o| o.as_ref() == current) {
        out.insert(0, current.into());
    }
    out
}

impl Focusable for SettingsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SettingsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.clock.tick(Instant::now());
        let now = self.clock.now();
        for (input, text) in std::mem::take(&mut self.pending) {
            input.update(cx, |i, cx| i.set_value(text, window, cx));
        }
        let theme = Theme::get(cx);
        let p = *theme.palette();
        let animate = theme.animate();
        let see_through = theme.see_through();
        let rf_tint = theme.sources.rf.hg[4];
        let s = Settings::get(cx).clone();
        let page_w = self.width.get();
        let stack = page_w < STACK_BELOW;
        let show_nav = page_w >= NAV_MIN_PAGE;

        if let Some(m) = &self.gliding {
            self.scroll.set_offset(point(px(0.), px(m.value(now))));
            if !m.running(now) {
                self.gliding = None;
            }
        }

        // ---- look ----
        let specimen = self.specimen(now, animate, cx);
        let themes = if self.editor.is_some() { self.editor_view(cx) } else { self.gallery(cx) };
        let theme_sel = if s.theme == "inherit" { "system" } else { s.theme.as_str() };
        let mode = self.segmented(
            "theme",
            &[("system", t!("System")), ("light", t!("Light")), ("dark", t!("Dark")), ("black", t!("Black"))],
            theme_sel,
            |s, v| s.theme = v.into(),
            cx,
        );
        let backdrop_sel = if s.backdrop == "inherit" { "mica" } else { s.backdrop.as_str() };
        let backdrop = self.segmented(
            "backdrop",
            &[("glass", t!("HyperGlass")), ("mica", t!("Mica")), ("acrylic", t!("Acrylic")), ("solid", t!("Solid"))],
            backdrop_sel,
            |s, v| s.backdrop = v.into(),
            cx,
        );
        let own_tint = s.own_tint();
        let tint_value = own_tint.unwrap_or(rf_tint);
        let tint_slider = self.slider(Drag::Tint, f32::from(tint_value) / 100., Some(200.), None, p.accent, !see_through, cx);
        let tint = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(tint_slider)
            .child(div().w(px(28.)).text_sm().text_color(p.text_secondary).child(format!("{tint_value}")))
            .child(
                div()
                    .id("tint-follow")
                    .w(px(112.))
                    .text_xs()
                    .text_color(if own_tint.is_some() { p.accent } else { p.text_tertiary })
                    .when(own_tint.is_some(), |d| d.cursor_pointer().hover(|s| s.underline()))
                    .child(if own_tint.is_some() { t!("Reset") } else { t!("Default") })
                    .on_click(cx.listener(|_, _, _, cx| Settings::update(cx, |s| s.tint = -1))),
            )
            .into_any_element();
        let opacity_slider = self.slider(Drag::Opacity, s.terminal_opacity, Some(200.), None, p.accent, !see_through, cx);
        let opacity = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .child(opacity_slider)
            .child(div().w(px(152.)).text_sm().text_color(p.text_secondary).child(format!("{:.0}%", s.terminal_opacity * 100.)))
            .into_any_element();
        let accent = self.accent_row(cx);
        let mut icon_chips = vec![chip(t!("Built-in"), s.zed_icon_theme.is_empty(), |cx| tyrus_zed::apply_icon_theme("", cx))];
        for e in tyrus_zed::installed_icon_themes(cx) {
            let name = e.name.to_string();
            icon_chips.push(chip(e.name.clone(), e.applied, move |cx| tyrus_zed::apply_icon_theme(&name, cx)));
        }
        let icon_chips = self.chips("icon-chip", icon_chips, cx);
        let anim_sel = if s.animations == "inherit" { "system" } else { s.animations.as_str() };
        let animations = self.segmented(
            "animations",
            &[("on", t!("On")), ("system", t!("Follow Windows")), ("off", t!("Off"))],
            anim_sel,
            |s, v| s.animations = v.into(),
            cx,
        );

        // ---- terminal ----
        let mut font_chips = Vec::new();
        for f in self.fonts.clone() {
            let name = f.to_string();
            let mut c = chip(f.clone(), s.font_family.eq_ignore_ascii_case(&f), move |cx| {
                let name = name.clone();
                Settings::update(cx, |s| s.font_family = name)
            });
            c.font = Some(f);
            font_chips.push(c);
        }
        let font_chips = self.chips("font-chip", font_chips, cx);
        let font_size = self.stepper("font-size", format!("{}", s.font_size), |s| s.font_size = (s.font_size - 1.).round(), |s| s.font_size = (s.font_size + 1.).round(), cx);
        let line_height = self.stepper(
            "line-height",
            format!("{:.2}", s.line_height),
            |s| s.line_height = ((s.line_height - 0.05) * 100.).round() / 100.,
            |s| s.line_height = ((s.line_height + 0.05) * 100.).round() / 100.,
            cx,
        );
        let cursor = self.segmented(
            "cursor",
            &[("bar", t!("Bar")), ("block", t!("Block")), ("underline", t!("Underline"))],
            &s.cursor_style,
            |s, v| s.cursor_style = v.into(),
            cx,
        );
        let blink = self.switch("blink", s.cursor_blink, |s| s.cursor_blink = !s.cursor_blink, cx);
        let copy_on_select = self.switch("copy-on-select", s.copy_on_select, |s| s.copy_on_select = !s.copy_on_select, cx);
        let mut shell_chips = vec![chip(t!("Automatic"), s.default_shell.is_empty(), |cx| Settings::update(cx, |s| s.default_shell.clear()))];
        for sh in shells::list(cx).to_vec() {
            let id = sh.id.clone();
            shell_chips.push(chip(sh.name.clone(), s.default_shell == sh.id, move |cx| {
                let id = id.clone();
                Settings::update(cx, |s| s.default_shell = id)
            }));
        }
        let shell_chips = self.chips("shell-chip", shell_chips, cx);
        let default_dir = self.field(&self.default_dir_input, 280., Some(Theme::get(cx).fonts.mono_family.clone()), &p);
        let scrollback = self.segmented(
            "scrollback",
            &[("1000", "1 000"), ("5000", "5 000"), ("10000", "10 000"), ("50000", "50 000"), ("100000", "100 000")],
            &s.scrollback.to_string(),
            |s, v| s.scrollback = v.parse().unwrap_or(10_000),
            cx,
        );
        let daemon = self.switch("daemon", s.daemon, |s| s.daemon = !s.daemon, cx);
        let on_close = self.segmented(
            "on-close",
            &[("ask", t!("Ask")), ("detach", t!("Keep running")), ("quit", t!("Close all"))],
            &s.on_close,
            |s, v| s.on_close = v.into(),
            cx,
        );
        let agent_integrations = self.agent_integrations_control(cx);

        // ---- file tree, language ----
        let follow = self.switch("follow", s.follow_cwd, |s| s.follow_cwd = !s.follow_cwd, cx);
        let tree_at_start = self.switch("tree-at-start", s.show_file_tree, |s| s.show_file_tree = !s.show_file_tree, cx);
        let hidden = self.switch("hidden", s.show_hidden, |s| s.show_hidden = !s.show_hidden, cx);
        let file_editor = self.field(&self.file_editor_input, 200., Some(Theme::get(cx).fonts.mono_family.clone()), &p);
        let language = self.segmented(
            "language",
            &[("inherit", t!("Automatic")), ("en", "English"), ("tr", "Türkçe")],
            &s.language,
            |s, v| {
                s.language = v.into();
                // "inherit" falls back to `--lang`, then Windows' language
                tyrus_ui::i18n::init(Some(v), crate::LANG_ARG.get().and_then(|a| a.as_deref()));
            },
            cx,
        );

        let r = |this: &Self, label: &'static str, hint: Option<&'static str>, control: AnyElement| this.row(label, hint, control, stack, &p);
        let look_rows = vec![
            r(self, t!("Colour mode"), Some(t!("Light or dark for the default look; Black works over every backdrop")), mode),
            r(self, t!("Backdrop"), Some(t!("What shows through the window. HyperGlass is a live glass backdrop")), backdrop),
            r(self, t!("Tint"), Some(t!("How much colour lies over the backdrop")), tint),
            r(self, t!("Terminal opacity"), Some(t!("How much the terminal covers the backdrop")), opacity),
            r(self, t!("Accent"), Some(t!("Cursor, selection and highlights, over any theme")), accent),
            r(self, t!("Icon theme"), Some(t!("File tree icons")), icon_chips),
            r(self, t!("Animations"), None, animations),
        ];
        let terminal_rows = vec![
            r(self, t!("Font"), None, font_chips),
            r(self, t!("Font size"), Some(t!("The shortcuts for it change one terminal")), font_size),
            r(self, t!("Line height"), None, line_height),
            r(self, t!("Cursor"), None, cursor),
            r(self, t!("Blinking cursor"), None, blink),
            r(self, t!("Copy on select"), None, copy_on_select),
            r(self, t!("Default shell"), Some(t!("What a new tab starts")), shell_chips),
            r(self, t!("Starting directory"), Some(t!("Folder new terminals start in (e.g. $HOME, ~, /path or C:\\path)")), default_dir),
            r(self, t!("Scrollback"), Some(t!("Lines each terminal keeps")), scrollback),
            r(self, t!("Background sessions"), Some(t!("Keep terminals alive in tyrus-daemon and enable agent IPC (tyrus-ctl / MCP)")), daemon),
            r(self, t!("When closing window"), Some(t!("Only asks when a terminal or agent is still running")), on_close),
            r(self, t!("Agent integrations (MCP)"), Some(t!("Let AI coding agents automatically find and message other Tyrus panes")), agent_integrations),
        ];
        let tree_rows = vec![
            r(self, t!("Open at start"), Some(t!("Otherwise the logo or its shortcut opens it")), tree_at_start),
            r(self, t!("Follow the terminal's folder"), None, follow),
            r(self, t!("Show hidden files"), Some(t!("Dimmed when shown")), hidden),
            r(self, t!("Editor"), Some(t!("Opens text files in a tab: nvim, vim, micro, nano or any command")), file_editor),
        ];
        let shortcut_rows = self.shortcut_rows(stack, cx);
        let language_rows = vec![r(self, t!("Language"), None, language)];

        let titles = [t!("Look"), t!("Terminal"), t!("File tree"), t!("Shortcuts"), t!("Language")];
        let section = |ix: usize, top: Vec<AnyElement>, rows: Vec<AnyElement>| {
            div()
                .id(("section", ix))
                .w_full()
                .flex()
                .justify_center()
                .px(px(if stack { 20. } else { 40. }))
                .pt(px(if ix == 0 { 34. } else { 56. }))
                .child(
                    div()
                        .w_full()
                        .max_w(px(CONTENT_W))
                        .flex()
                        .flex_col()
                        .child(div().pb(px(18.)).text_size(px(24.)).line_height(px(30.)).font_weight(FontWeight::SEMIBOLD).child(titles[ix]))
                        .children(top.into_iter().map(|e| div().pb(px(28.)).child(e)))
                        .child(div().flex().flex_col().border_b_1().border_color(p.divider).children(rows)),
                )
        };
        let sections = vec![
            section(0, vec![specimen, themes], look_rows),
            section(1, vec![], terminal_rows),
            section(2, vec![], tree_rows),
            section(3, vec![], shortcut_rows),
            section(4, vec![], language_rows),
        ];

        // ---- the nav rail ----
        let active = self.current_section(sections.len());
        let marker = self.motion("nav", active as f32 * 32., animate);
        let nav = show_nav.then(|| {
            let mut items = div().relative().flex().flex_col().child(div().absolute().left_0().top(px(marker + 8.)).w(px(2.)).h(px(16.)).rounded_full().bg(p.accent));
            for (i, title) in titles.iter().enumerate() {
                let on = i == active;
                items = items.child(
                    div()
                        .id(("nav", i))
                        .h(px(32.))
                        .pl(px(14.))
                        .flex()
                        .items_center()
                        .text_sm()
                        .cursor_pointer()
                        .text_color(if on { p.text } else { p.text_secondary })
                        .when(on, |d| d.font_weight(FontWeight::MEDIUM))
                        .hover(|s| s.text_color(p.text))
                        .child(*title)
                        .on_click(cx.listener(move |this, _, _, cx| this.go_to(i, cx))),
                );
            }
            let link = |id: &'static str, label: &'static str, path: std::path::PathBuf, folder: bool| {
                div().id(id).text_xs().text_color(p.text_tertiary).cursor_pointer().hover(|s| s.text_color(p.accent)).child(label).on_click(move |_, _, cx| {
                    if folder {
                        let _ = std::fs::create_dir_all(&path);
                    }
                    cx.open_with_system(&path)
                })
            };
            div()
                .w(px(NAV_W))
                .flex_none()
                .h_full()
                .flex()
                .flex_col()
                .pt(px(34.))
                .pb(px(18.))
                .px(px(20.))
                .border_r_1()
                .border_color(p.divider)
                .child(div().pl(px(14.)).pb(px(18.)).text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(t!("Settings")))
                .child(items)
                .child(div().flex_1())
                .child(
                    div()
                        .pl(px(14.))
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(link("open-settings-file", t!("Open settings.toml"), tyrus_ui::paths::settings_file(), false))
                        .child(link("open-themes-folder", t!("Open the themes folder"), tyrus_ui::paths::themes_dir(), true)),
                )
        });

        if self.any_running() || (animate && now - self.opened < 1.0) {
            window.request_animation_frame();
        }

        let width_slot = self.width.clone();
        div()
            .id("settings-page")
            .track_focus(&self.focus_handle)
            .on_modifiers_changed(cx.listener(|this, e: &ModifiersChangedEvent, _, cx| {
                if let Some(rec) = this.recording.as_mut() {
                    rec.held = e.modifiers;
                    cx.notify();
                }
            }))
            .on_key_up(cx.listener(|this, _: &KeyUpEvent, _, cx| {
                let Some(rec) = this.recording.as_mut() else { return };
                if rec.done {
                    this.stop_recording(cx);
                } else if let Some((_, let_go)) = rec.taken.as_mut() {
                    *let_go = true;
                }
            }))
            .relative()
            .size_full()
            .flex()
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
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| {
                if let Some(d) = this.dragging {
                    if e.pressed_button == Some(MouseButton::Left) {
                        this.drag_to(d, e.position.x, cx);
                    } else {
                        this.dragging = None;
                    }
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = None))
            .when_some(nav, |d, nav| d.child(nav))
            .child(
                div()
                    .id("settings-scroll")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .on_scroll(cx.listener(|this, _, _, cx| {
                        this.gliding = None;
                        cx.notify();
                    }))
                    .children(sections)
                    .child(div().h(px(64.))),
            )
    }
}
