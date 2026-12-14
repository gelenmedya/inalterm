//! Motion as pure functions of a clock (copied from HyperTask). Nothing here draws or starts a timer: a caller asks
//! "where is it at time t" and gets the same answer at 60, 144 or 240 frames a second, and a frame is needed only while
//! something still moves (`Motion::running`, `Fade::moving`): an idle window requests no frames.
//!
//! Every function that starts a motion takes `animate: bool` and, when it is false, goes to the end state at once.
//! Pass `Theme::get(cx).animate()` (rustyfiles' or Tyrus's Animations setting, "system" asks Windows).
//!
//! The usual shape in a view: keep a `Clock` and the `Motion`s, and in `render`
//! ```ignore
//! self.clock.tick(Instant::now());
//! let now = self.clock.now();
//! let x = self.slide.value(now);
//! if self.slide.running(now) { window.request_animation_frame(); }
//! ```

pub mod clock;
pub mod ease;
pub mod fade;
pub mod spring;

pub use clock::Clock;
pub use fade::Fade;
pub use spring::{Motion, Spring};

/// The house springs. Springs, not tweens: a motion moved half way carries its speed into the new target.
pub mod springs {
    use super::Spring;

    /// Quick and without bounce: focus rings, hover fills, the selection pill, resizing.
    pub const SNAPPY: Spring = Spring::critical(28.0);
    /// Calm and without bounce: panels sliding, the sidebar opening, pages.
    pub const SMOOTH: Spring = Spring::critical(18.0);
    /// A touch of overshoot: things arriving (a new pane, a tab, the palette dropping in).
    pub const LIVELY: Spring = Spring::new(24.0, 0.78);
    /// A visible bounce, for small playful moments only (a badge, a toggle knob).
    pub const BOUNCY: Spring = Spring::new(26.0, 0.55);
}

/// Shorthand for `Theme::get(cx).animate()`.
pub fn animate(cx: &gpui_kit::App) -> bool {
    crate::theme::Theme::get(cx).animate()
}
