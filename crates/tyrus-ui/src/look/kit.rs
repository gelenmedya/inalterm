//! gpui-kit's own components (inputs, buttons, menus, dialogs, the table) painted from the same palette, so stock
//! components don't look foreign next to rustyfiles' colours.

pub use gpui_kit::component::theme::ThemeColor;

use super::resolve::Look;

pub fn apply_to_kit(look: &Look, colors: &mut ThemeColor) {
    let p = &look.palette;
    colors.background = p.window_bg;
    colors.foreground = p.text;
    colors.muted = p.tile_bg;
    colors.muted_foreground = p.text_secondary;
    colors.border = p.border;
    colors.input = p.border;
    colors.ring = p.accent;
    colors.primary = p.accent;
    colors.primary_foreground = p.accent_text;
    colors.link = p.accent;
    colors.danger = p.danger;
    colors.secondary = p.tile_bg;
    colors.secondary_hover = p.tile_hover;
    colors.accent = p.hover;
    colors.accent_foreground = p.text;
    colors.list_hover = p.hover;
    colors.table_hover = p.hover;
    colors.list_active = p.selection;
    colors.table_active = p.selection;
    colors.selection = p.selection;
    colors.table_head = p.content_bg;
    colors.table_even = p.stripe();
    colors.title_bar = p.titlebar_bg;
    colors.title_bar_border = p.divider;
    colors.sidebar = p.sidebar_bg;
    // menus and dialogs float over other content: see-through, their text would sit on whatever is behind them
    colors.popover = gpui_kit::Hsla {
        a: 1.0,
        ..p.card_bg
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::look::palette::hex;
    use crate::look::resolve::{Overrides, Sources, resolve};

    #[test]
    fn popovers_stay_opaque() {
        let mut look = resolve(&Sources::default(), &Overrides::default(), true);
        look.palette.card_bg.a = 0.5;
        let mut colors = ThemeColor::default();
        apply_to_kit(&look, &mut colors);
        assert_eq!(colors.popover.a, 1.0);
    }

    #[test]
    fn main_colours_come_from_the_palette() {
        let look = resolve(&Sources::default(), &Overrides::default(), false);
        let mut colors = ThemeColor::default();
        apply_to_kit(&look, &mut colors);
        assert_eq!(colors.background, look.palette.window_bg);
        assert_eq!(colors.foreground, look.palette.text);
        assert_eq!(colors.primary, look.palette.accent);
        assert_eq!(colors.table_active, look.palette.selection);
        assert_eq!(colors.danger, hex(0xC42B1C));
    }
}
