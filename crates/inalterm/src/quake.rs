//! The drop-down ("Quake") window: one window over the top half of the screen, without title bar or status bar, that a
//! system-wide shortcut shows and hides from any program (Windows only, off by default).
//!
//! It is made on the first press and only hidden after that, so what runs in it goes on. Hidden, it has no taskbar
//! button: the shortcut is the only way back to it, so it is shown whenever the shortcut stops working (switched off,
//! or taken by another program).

/// The shortcut in `settings.toml` when none was chosen: the Windows key and the key left of 1.
pub const DEFAULT_KEY: &str = "win-`";

/// A system-wide shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Combo {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub key: Key,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    /// The key left of 1, whatever the layout prints on it (` in the US, ² in France).
    LeftOfOne,
    /// A Windows virtual key code.
    Code(u16),
}

/// Reads "win-`", "ctrl-alt-t", "f9". `None` for a key that is not known, or one that would be taken from typing.
pub fn parse(text: &str) -> Option<Combo> {
    let text = text.trim().to_ascii_lowercase();
    if !crate::keys::usable_shortcut(&text) {
        return None;
    }
    let mut parts: Vec<&str> = text.split('-').collect();
    let last = parts.pop()?;
    let mut c = Combo { ctrl: false, alt: false, shift: false, win: false, key: Key::LeftOfOne };
    for m in parts {
        match m {
            "ctrl" => c.ctrl = true,
            "alt" => c.alt = true,
            "shift" => c.shift = true,
            "win" | "super" | "cmd" | "platform" => c.win = true,
            _ => return None,
        }
    }
    c.key = match last {
        "`" => Key::LeftOfOne,
        "space" => Key::Code(0x20),
        "insert" => Key::Code(0x2d),
        "pause" => Key::Code(0x13),
        "scrolllock" => Key::Code(0x91),
        k if k.len() == 1 && k.as_bytes()[0].is_ascii_alphanumeric() => Key::Code(k.as_bytes()[0].to_ascii_uppercase() as u16),
        k => {
            let n = k.strip_prefix('f')?.parse::<u16>().ok().filter(|n| (1..=24).contains(n))?;
            Key::Code(0x6f + n)
        }
    };
    Some(c)
}

/// The window's place on a screen whose free area (without the taskbar) is this: left, top, right, bottom to x, y,
/// width, height.
pub fn top_half((l, t, r, b): (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    (l, t, r - l, (b - t) / 2)
}

#[cfg(windows)]
pub use windows_only::*;

#[cfg(windows)]
mod windows_only {
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{Arc, OnceLock, mpsc};

    use futures::StreamExt as _;
    use futures::channel::mpsc::{UnboundedSender, unbounded};
    use gpui_kit::{AnyWindowHandle, App, AsyncApp, Global};
    use inal_ui::Settings;
    use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyNameTextW, HOT_KEY_MODIFIERS, MAPVK_VSC_TO_VK, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN, MapVirtualKeyW, RegisterHotKey,
        UnregisterHotKey,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetForegroundWindow, GetMessageW, HWND_NOTOPMOST, IsWindowVisible, MSG, PM_NOREMOVE, PeekMessageW, PostThreadMessageW, SW_HIDE,
        SW_SHOW, SWP_NOACTIVATE, SetForegroundWindow, SetWindowPos, ShowWindow, WM_APP, WM_HOTKEY,
    };

    use super::{Combo, Key, parse, top_half};
    use crate::app::{Start, hwnd_of};

    /// The scan code of the key left of 1.
    const LEFT_OF_ONE: u32 = 0x29;
    const ID: i32 = 1;

    enum Event {
        Pressed,
        /// Whether the shortcut last asked for is ours now.
        Registered(bool),
    }

    /// The thread that owns the shortcut (Windows sends a hotkey to the thread that registered it).
    struct Keys {
        thread: Arc<AtomicU32>,
        ask: mpsc::Sender<Option<Combo>>,
    }

    impl Keys {
        fn start(events: UnboundedSender<Event>) -> std::io::Result<Keys> {
            let (ask, asked) = mpsc::channel();
            let thread = Arc::new(AtomicU32::new(0));
            let id = thread.clone();
            std::thread::Builder::new().name("inalterm-quake-key".into()).spawn(move || run(&id, &asked, &events))?;
            Ok(Keys { thread, ask })
        }

        /// Takes this shortcut in place of the one before (`None` lets go of it).
        fn set(&self, combo: Option<Combo>) {
            let _ = self.ask.send(combo);
            // 0: the thread has not started its loop yet, and looks at what was asked when it does
            let thread = self.thread.load(Ordering::SeqCst);
            if thread != 0 {
                unsafe {
                    let _ = PostThreadMessageW(thread, WM_APP, WPARAM(0), LPARAM(0));
                }
            }
        }
    }

    fn run(id: &AtomicU32, asked: &mpsc::Receiver<Option<Combo>>, events: &UnboundedSender<Event>) {
        let mut msg = MSG::default();
        let mut held = false;
        let mut follow = || {
            for combo in asked.try_iter() {
                if held {
                    unsafe {
                        let _ = UnregisterHotKey(None, ID);
                    }
                }
                held = combo.is_some_and(register);
                if combo.is_some() {
                    let _ = events.unbounded_send(Event::Registered(held));
                }
            }
        };
        unsafe {
            // makes this thread's message queue, so that a post from now on arrives
            let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
            id.store(GetCurrentThreadId(), Ordering::SeqCst);
            follow();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                match msg.message {
                    WM_APP => follow(),
                    WM_HOTKEY if events.unbounded_send(Event::Pressed).is_err() => return,
                    _ => {}
                }
            }
        }
    }

    fn register(c: Combo) -> bool {
        let mut mods = MOD_NOREPEAT;
        let mut add = |on: bool, m: HOT_KEY_MODIFIERS| {
            if on {
                mods |= m;
            }
        };
        add(c.ctrl, MOD_CONTROL);
        add(c.alt, MOD_ALT);
        add(c.shift, MOD_SHIFT);
        add(c.win, MOD_WIN);
        unsafe {
            let vk = match c.key {
                Key::LeftOfOne => MapVirtualKeyW(LEFT_OF_ONE, MAPVK_VSC_TO_VK),
                Key::Code(vk) => vk as u32,
            };
            vk != 0 && RegisterHotKey(None, ID, mods, vk).inspect_err(|e| log::info!("the drop-down window's shortcut: {e}")).is_ok()
        }
    }

    #[derive(Default)]
    struct Quake {
        keys: Option<Keys>,
        events: Option<UnboundedSender<Event>>,
        /// The shortcut last asked for.
        wanted: Option<Combo>,
        taken: bool,
        window: Option<AnyWindowHandle>,
        /// Being made: a second press must not make another.
        opening: bool,
        /// Shown once: GPUI shows a new window itself, with its first frame.
        shown: bool,
    }

    impl Global for Quake {}

    /// Whether another program has the chosen shortcut.
    pub fn shortcut_taken(cx: &App) -> bool {
        cx.try_global::<Quake>().is_some_and(|q| q.taken)
    }

    /// What this keyboard prints on the key left of 1.
    pub fn left_of_one() -> &'static str {
        static NAME: OnceLock<String> = OnceLock::new();
        NAME.get_or_init(|| {
            let mut text = [0u16; 32];
            let n = unsafe { GetKeyNameTextW((LEFT_OF_ONE << 16) as i32, &mut text) };
            let name = String::from_utf16_lossy(&text[..n.max(0) as usize]);
            if name.trim().is_empty() { "`".into() } else { name }
        })
    }

    pub fn init(cx: &mut App) {
        let (events, mut heard) = unbounded();
        cx.set_global(Quake { events: Some(events), ..Default::default() });
        cx.spawn(async move |cx| {
            while let Some(e) = heard.next().await {
                match e {
                    Event::Pressed => toggle(cx).await,
                    Event::Registered(ours) => {
                        cx.update(|cx| {
                            cx.global_mut::<Quake>().taken = !ours;
                            cx.refresh_windows();
                        });
                        if !ours {
                            reveal(cx);
                        }
                    }
                }
            }
        })
        .detach();
        cx.observe_global::<Settings>(sync).detach();
        sync(cx);
    }

    /// Takes or lets go of the shortcut as the settings say.
    fn sync(cx: &mut App) {
        let s = Settings::get(cx);
        let wanted = s.quake.then(|| parse(&s.quake_key).or_else(|| parse(super::DEFAULT_KEY))).flatten();
        if cx.global::<Quake>().wanted == wanted {
            return;
        }
        let q = cx.global_mut::<Quake>();
        q.wanted = wanted;
        q.taken = false;
        if q.keys.is_none()
            && let Some(events) = q.events.clone()
        {
            q.keys = Keys::start(events).inspect_err(|e| log::warn!("no thread for the drop-down window's shortcut: {e}")).ok();
        }
        if let Some(keys) = &q.keys {
            keys.set(wanted);
        }
        if wanted.is_none() {
            cx.spawn(async move |cx| reveal(cx)).detach();
        }
    }

    /// The window and its HWND, while it is open.
    fn current(cx: &mut AsyncApp) -> Option<(AnyWindowHandle, HWND)> {
        cx.update(|cx| {
            let handle = cx.global::<Quake>().window?;
            let hwnd = handle.update(cx, |_, window, _| hwnd_of(window)).ok().filter(|h| *h != 0);
            if hwnd.is_none() {
                cx.global_mut::<Quake>().window = None;
            }
            Some((handle, HWND(hwnd? as *mut _)))
        })
    }

    // Moving, showing and hiding send messages that GPUI answers at once, so they happen outside every `cx.update`.

    async fn toggle(cx: &mut AsyncApp) {
        if let Some((handle, hwnd)) = current(cx) {
            let screen = screen_of_mouse();
            let here = unsafe { IsWindowVisible(hwnd).as_bool() && GetForegroundWindow() == hwnd && MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) == screen };
            if here {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
            } else {
                show(handle, hwnd, screen, cx);
            }
            return;
        }
        if cx.update(|cx| std::mem::replace(&mut cx.global_mut::<Quake>().opening, true)) {
            return;
        }
        open(Start::Quake(None), true, cx).await;
    }

    /// Makes the window, hidden unless `visible`.
    pub async fn open(start: Start, visible: bool, cx: &mut AsyncApp) {
        let opening = cx.update(|cx| {
            let q = cx.global_mut::<Quake>();
            q.opening = true;
            q.shown = false;
            crate::open_quake_window(start, cx)
        });
        let opened = opening.await;
        cx.update(|cx| {
            let q = cx.global_mut::<Quake>();
            q.opening = false;
            match opened {
                Ok(handle) => q.window = Some(handle),
                Err(e) => log::error!("could not open the drop-down window: {e}"),
            }
        });
        // the shortcut may have been refused, or switched off, while the window was being made
        if visible || cx.update(|cx| cx.global::<Quake>().taken || cx.global::<Quake>().wanted.is_none()) {
            reveal(cx);
        }
    }

    /// Shows the window for a notification of one of its tabs.
    pub fn bring(cx: &mut App) {
        cx.spawn(async move |cx| reveal(cx)).detach();
    }

    /// Shows the window if there is one and it is hidden.
    fn reveal(cx: &mut AsyncApp) {
        if let Some((handle, hwnd)) = current(cx)
            && unsafe { !IsWindowVisible(hwnd).as_bool() }
        {
            show(handle, hwnd, screen_of_mouse(), cx);
        }
    }

    fn screen_of_mouse() -> HMONITOR {
        let mut at = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut at);
            MonitorFromPoint(at, MONITOR_DEFAULTTONEAREST)
        }
    }

    fn show(handle: AnyWindowHandle, hwnd: HWND, screen: HMONITOR, cx: &mut AsyncApp) {
        let mut info = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
        unsafe {
            if GetMonitorInfoW(screen, &mut info).as_bool() {
                let r = info.rcWork;
                let (x, y, w, h) = top_half((r.left, r.top, r.right, r.bottom));
                // twice: on a screen with another scale the first move also resizes the window to that scale
                for _ in 0..2 {
                    let _ = SetWindowPos(hwnd, Some(HWND_NOTOPMOST), x, y, w, h, SWP_NOACTIVATE);
                }
            }
        }
        let first = cx.update(|cx| !std::mem::replace(&mut cx.global_mut::<Quake>().shown, true));
        if first {
            let _ = cx.update(|cx| handle.update(cx, |_, window, _| window.activate_window()));
        } else {
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Combo = Combo { ctrl: false, alt: false, shift: false, win: false, key: Key::LeftOfOne };

    #[test]
    fn shortcuts_are_read() {
        assert_eq!(parse(DEFAULT_KEY), Some(Combo { win: true, ..NONE }));
        assert_eq!(parse(" Ctrl-Alt-T "), Some(Combo { ctrl: true, alt: true, key: Key::Code(0x54), ..NONE }));
        assert_eq!(parse("f9"), Some(Combo { key: Key::Code(0x78), ..NONE }));
        assert_eq!(parse("shift-win-space"), Some(Combo { shift: true, win: true, key: Key::Code(0x20), ..NONE }));
    }

    #[test]
    fn a_key_needed_for_typing_is_refused() {
        for bad in ["", "`", "t", "shift-t", "ctrl", "ctrl-", "hyper-t", "ctrl-f25", "ctrl-é"] {
            assert_eq!(parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_window_covers_the_top_half_beside_the_taskbar() {
        assert_eq!(top_half((0, 0, 1920, 1032)), (0, 0, 1920, 516));
        // a screen to the left of the main one
        assert_eq!(top_half((-2560, 40, 0, 1440)), (-2560, 40, 2560, 700));
    }
}
