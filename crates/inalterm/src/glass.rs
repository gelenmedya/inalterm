//! HyperGlass on the main window, as rustyfiles does it (rf-app `workspace.rs`, `start_glass` / `check_glass`): the
//! window keeps Mica while the engine starts; once the engine reports `Running` the window turns transparent and the
//! glass shows through; on `Failed` the glass is detached and the window stays on Mica until the setting changes.
//!
//! Without the "hyperglass" feature, or off Windows, `AVAILABLE` is false and every call does nothing.

/// What one look at the engine found.
// (only the Windows engine reports anything but `Stop`)
#[cfg_attr(not(all(windows, feature = "hyperglass")), allow(dead_code))]
#[derive(Debug, PartialEq, Eq)]
pub enum Poll {
    /// Not attached, or attached under another generation: stop looking.
    Stop,
    /// Still starting: look again soon.
    Starting,
    /// Running; `first` the first time it was seen running (turn the window transparent now).
    Running { first: bool },
    /// The engine gave up; the glass has been detached. The reason is in `failure()`.
    Failed,
}

#[derive(Default)]
pub struct Glass {
    hwnd: isize,
    generation: u32,
    shown: bool,
    dark: Option<bool>,
    failure: Option<String>,
}

#[cfg(all(windows, feature = "hyperglass"))]
mod engine {
    pub use rf_glass::{GlassState, LookParams, attach, detach, set_dark, set_freeze_when_behind, set_freezable, set_look, state};
}

impl Glass {
    pub const AVAILABLE: bool = cfg!(all(windows, feature = "hyperglass"));

    /// Attached (starting or running).
    pub fn is_on(&self) -> bool {
        self.hwnd != 0
    }

    /// Running and drawn: the window is transparent.
    pub fn shown(&self) -> bool {
        self.shown
    }

    /// Why the glass was given up, until the user picks a backdrop again.
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    pub fn clear_failure(&mut self) {
        self.failure = None;
    }

    pub fn generation(&self) -> u32 {
        self.generation
    }

    /// rustyfiles' HyperGlass look (frost, tint, refraction, saturation) and its "freeze when behind" switch, for every
    /// glass of this process. Cheap; call it whenever rustyfiles' settings may have changed.
    pub fn set_look(hg: [u8; 5], freeze_behind: bool) {
        #[cfg(all(windows, feature = "hyperglass"))]
        {
            let params = engine::LookParams {
                frost: f32::from(hg[0]),
                tint: f32::from(hg[1]),
                refraction: f32::from(hg[2]),
                saturation: f32::from(hg[3]),
            };
            engine::set_look(params);
            engine::set_freeze_when_behind(freeze_behind);
        }
        #[cfg(not(all(windows, feature = "hyperglass")))]
        let _ = (hg, freeze_behind);
    }

    /// Gives the window glass. False when it can't even start (the reason is in `failure()`).
    pub fn start(&mut self, hwnd: isize, dark: bool) -> bool {
        self.stop();
        self.generation = self.generation.wrapping_add(1);
        #[cfg(all(windows, feature = "hyperglass"))]
        {
            if hwnd == 0 {
                self.failure = Some("the window has no handle".into());
                return false;
            }
            if !engine::attach(hwnd, dark) {
                self.failure = Some(match engine::state(hwnd) {
                    engine::GlassState::Failed(why) => why,
                    _ => "the glass engine did not start".into(),
                });
                engine::detach(hwnd);
                return false;
            }
            // a window the user works in: its glass may rest while it is behind others, if rustyfiles' setting says so
            engine::set_freezable(hwnd, true);
            self.hwnd = hwnd;
            self.dark = Some(dark);
            true
        }
        #[cfg(not(all(windows, feature = "hyperglass")))]
        {
            let _ = (hwnd, dark);
            self.failure = Some("HyperGlass is not built into this copy".into());
            false
        }
    }

    /// One look at the engine (the caller asks every 50 ms while starting, then every 500 ms).
    pub fn poll(&mut self, generation: u32) -> Poll {
        if generation != self.generation || self.hwnd == 0 {
            return Poll::Stop;
        }
        #[cfg(all(windows, feature = "hyperglass"))]
        {
            match engine::state(self.hwnd) {
                engine::GlassState::Failed(why) => {
                    log::warn!("HyperGlass: giving up on this window, Mica is used: {why}");
                    self.stop();
                    self.failure = Some(why);
                    Poll::Failed
                }
                engine::GlassState::Off => Poll::Stop,
                engine::GlassState::Starting => Poll::Starting,
                engine::GlassState::Running => {
                    let first = !self.shown;
                    self.shown = true;
                    Poll::Running { first }
                }
            }
        }
        #[cfg(not(all(windows, feature = "hyperglass")))]
        Poll::Stop
    }

    /// The theme switched between light and dark: the glass changes its tint.
    pub fn set_dark(&mut self, dark: bool) {
        if self.hwnd == 0 || self.dark == Some(dark) {
            return;
        }
        self.dark = Some(dark);
        #[cfg(all(windows, feature = "hyperglass"))]
        engine::set_dark(self.hwnd, dark);
    }

    /// Takes the glass off. Safe to call without glass.
    pub fn stop(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        #[cfg(all(windows, feature = "hyperglass"))]
        if self.hwnd != 0 {
            engine::detach(self.hwnd);
        }
        self.hwnd = 0;
        self.dark = None;
        self.shown = false;
    }
}

impl Drop for Glass {
    fn drop(&mut self) {
        self.stop();
    }
}
