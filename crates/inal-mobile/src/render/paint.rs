//! What the renderer draws, worked out on the CPU: cell metrics, glyph rasterising into an atlas (as a list of
//! uploads for the GPU part to copy), and the quads of one frame from a terminal's grid. No GPU here, so the tests run
//! on any Mac.

use std::collections::HashMap;

use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Term, TermMode};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use cosmic_text::{Attrs, Buffer, CacheKey, CacheKeyFlags, Family, Fallback, FontSystem, Metrics, Shaping, SwashCache, SwashContent};
use unicode_script::Script;

const FONT: &[u8] = include_bytes!("../../fonts/JetBrainsMono-Regular.ttf");
const FONT_BOLD: &[u8] = include_bytes!("../../fonts/JetBrainsMono-Bold.ttf");
const FAMILY: &str = "JetBrains Mono";

/// The atlas texture's side, in pixels.
pub const ATLAS: u32 = 2048;
pub const BG: [f32; 4] = [0.118, 0.118, 0.125, 1.0];
const FG: [f32; 4] = [0.85, 0.85, 0.85, 1.0];
const CURSOR: [f32; 4] = [0.85, 0.85, 0.85, 1.0];
/// Space left and right of the grid, in points.
const PAD_PT: f32 = 4.0;

/// Draws `text` (an emoji) with the platform's colour emoji font into a `width` × `height` premultiplied RGBA image.
/// iOS ships Apple Color Emoji as `emjc` bitmaps, which swash cannot decode. An empty image means "no platform
/// drawer": the painter then draws the glyph with swash (Android's Noto Color Emoji, CBDT or COLR).
pub type EmojiDraw<'a> = &'a dyn Fn(&str, f32, u32, u32, f32) -> Vec<u8>;

/// iOS is `unix` but not `macos`, so cosmic-text would fall back to Noto/DejaVu names iOS doesn't have; these are the
/// macOS names, which iOS shares.
#[cfg(target_vendor = "apple")]
struct AppleFallback;

#[cfg(target_vendor = "apple")]
impl Fallback for AppleFallback {
    fn common_fallback(&self) -> &[&'static str] {
        &["Apple Color Emoji", "PingFang SC", "Hiragino Sans", ".SF UI Text", "Menlo", "Arial Unicode MS"]
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        &[".LastResort"]
    }

    fn script_fallback(&self, script: Script, _locale: &str) -> &[&'static str] {
        match script {
            Script::Han => &["PingFang SC", "Hiragino Sans"],
            Script::Hiragana | Script::Katakana => &["Hiragino Sans", "PingFang SC"],
            Script::Hangul => &["Apple SD Gothic Neo"],
            _ => &[],
        }
    }
}

/// One quad: a cell background (kind 0), a mask glyph tinted with `color` (1) or a colour glyph (2).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct Inst {
    pub pos: [f32; 2],
    pub size: [f32; 2],
    pub uv: [f32; 2],
    pub color: [f32; 4],
    pub kind: u32,
}

/// Pixels waiting to be copied into the atlas texture.
pub struct Upload {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy)]
struct Piece {
    dx: f32,
    dy: f32,
    w: f32,
    h: f32,
    u: f32,
    v: f32,
    color: bool,
}

pub struct Painter {
    fonts: FontSystem,
    swash: SwashCache,
    glyphs: HashMap<(String, bool, bool), Vec<Piece>>,
    /// Atlas packing: the next free spot and the current row's height.
    ax: u32,
    ay: u32,
    row_h: u32,
    /// The atlas ran out: start over on the next frame.
    full: bool,
    pub uploads: Vec<Upload>,
    pub scale: f32,
    pub font_pt: f32,
    pub cell_w: f32,
    pub cell_h: f32,
    baseline: f32,
    bold_weight: u16,
    /// Draw colour emoji with swash first (Android: CBDT and COLR v0 fonts) and ask the platform drawer only when
    /// swash gives nothing (COLR v1, which swash cannot read). iOS asks CoreText at once.
    swash_emoji: bool,
}

/// Android's system faces: Noto Color Emoji, Noto Sans CJK and Symbols, Roboto, as /system/fonts names them.
#[cfg(target_os = "android")]
struct AndroidFallback;

#[cfg(target_os = "android")]
impl Fallback for AndroidFallback {
    fn common_fallback(&self) -> &[&'static str] {
        &["Noto Color Emoji", "Noto Sans CJK JP", "Noto Sans CJK SC", "Noto Sans Symbols", "Noto Sans Symbols 2", "Roboto", "Droid Sans Mono"]
    }

    fn forbidden_fallback(&self) -> &[&'static str] {
        &[]
    }

    fn script_fallback(&self, script: Script, _locale: &str) -> &[&'static str] {
        match script {
            Script::Han => &["Noto Sans CJK SC", "Noto Sans CJK JP"],
            Script::Hiragana | Script::Katakana => &["Noto Sans CJK JP"],
            Script::Hangul => &["Noto Sans CJK KR"],
            Script::Arabic => &["Noto Naskh Arabic", "Noto Sans Arabic"],
            Script::Hebrew => &["Noto Sans Hebrew"],
            Script::Devanagari => &["Noto Sans Devanagari"],
            Script::Thai => &["Noto Sans Thai"],
            _ => &[],
        }
    }
}

#[cfg(target_os = "android")]
fn load_fonts() -> FontSystem {
    let mut db = cosmic_text::fontdb::Database::new();
    db.load_font_data(FONT.to_vec());
    db.load_font_data(FONT_BOLD.to_vec());
    // fallback faces (emoji, CJK, symbols, other scripts) are the system's own
    for dir in ["/system/fonts", "/system_ext/fonts", "/product/fonts"] {
        if std::path::Path::new(dir).is_dir() {
            db.load_fonts_dir(dir);
        }
    }
    FontSystem::new_with_locale_and_db_and_fallback("en-US".into(), db, AndroidFallback)
}

#[cfg(target_vendor = "apple")]
fn load_fonts() -> FontSystem {
    let mut db = cosmic_text::fontdb::Database::new();
    db.load_font_data(FONT.to_vec());
    db.load_font_data(FONT_BOLD.to_vec());
    // fallback faces (CJK, symbols); in the simulator the iOS runtime's files sit under SIMULATOR_ROOT
    let root = std::env::var("SIMULATOR_ROOT").unwrap_or_default();
    let dir = format!("{root}/System/Library/Fonts");
    if std::path::Path::new(&dir).is_dir() {
        db.load_fonts_dir(&dir);
    }
    FontSystem::new_with_locale_and_db_and_fallback("en-US".into(), db, AppleFallback)
}

fn xterm(i: usize) -> [f32; 4] {
    const ANSI: [u32; 16] = [
        0x1e1e1e, 0xe06c75, 0x98c379, 0xe5c07b, 0x61afef, 0xc678dd, 0x56b6c2, 0xd4d4d4, 0x5c6370, 0xff7b86, 0xb5e890, 0xffd68a,
        0x7cc4ff, 0xde95f0, 0x7fd7e2, 0xffffff,
    ];
    let rgb = if i < 16 {
        ANSI[i]
    } else if i < 232 {
        let i = i - 16;
        let c = |v: usize| if v == 0 { 0 } else { 55 + v as u32 * 40 };
        (c(i / 36) << 16) | (c(i / 6 % 6) << 8) | c(i % 6)
    } else {
        let v = 8 + (i as u32 - 232) * 10;
        (v << 16) | (v << 8) | v
    };
    [((rgb >> 16) & 255) as f32 / 255.0, ((rgb >> 8) & 255) as f32 / 255.0, (rgb & 255) as f32 / 255.0, 1.0]
}

fn rgb(c: Rgb) -> [f32; 4] {
    [c.r as f32 / 255.0, c.g as f32 / 255.0, c.b as f32 / 255.0, 1.0]
}

/// A cell colour, taking the program's palette changes (OSC 4/10/11) into account.
fn resolve(c: Color, fg: bool, colors: &alacritty_terminal::term::color::Colors) -> [f32; 4] {
    match c {
        Color::Spec(c) => rgb(c),
        Color::Indexed(i) => colors[i as usize].map(rgb).unwrap_or_else(|| xterm(i as usize)),
        Color::Named(n) => {
            if let Some(c) = colors[n] {
                return rgb(c);
            }
            match n {
                NamedColor::Foreground | NamedColor::BrightForeground => FG,
                NamedColor::Background => BG,
                NamedColor::DimForeground => [0.6, 0.6, 0.6, 1.0],
                NamedColor::Cursor => CURSOR,
                n if (n as usize) < 16 => xterm(n as usize),
                _ if fg => FG,
                _ => BG,
            }
        }
    }
}

/// Box drawing and block elements as geometry, so lines meet across cells whatever the font's line height.
pub fn box_mask(ch: char, w: usize, h: usize, t: f32) -> Option<Vec<u8>> {
    if let Some(m) = block_mask(ch, w, h) {
        return Some(m);
    }
    // (left, right, up, down, rounded)
    let (l, r, u, d, round) = match ch {
        '─' | '━' => (true, true, false, false, false),
        '│' | '┃' => (false, false, true, true, false),
        '┌' | '┏' => (false, true, false, true, false),
        '┐' | '┓' => (true, false, false, true, false),
        '└' | '┗' => (false, true, true, false, false),
        '┘' | '┛' => (true, false, true, false, false),
        '├' | '┣' => (false, true, true, true, false),
        '┤' | '┫' => (true, false, true, true, false),
        '┬' | '┳' => (true, true, false, true, false),
        '┴' | '┻' => (true, true, true, false, false),
        '┼' | '╋' => (true, true, true, true, false),
        '╴' => (true, false, false, false, false),
        '╶' => (false, true, false, false, false),
        '╵' => (false, false, true, false, false),
        '╷' => (false, false, false, true, false),
        '╭' => (false, true, false, true, true),
        '╮' => (true, false, false, true, true),
        '╰' => (false, true, true, false, true),
        '╯' => (true, false, true, false, true),
        _ => return None,
    };
    let heavy = matches!(ch, '━' | '┃' | '┏' | '┓' | '┗' | '┛' | '┣' | '┫' | '┳' | '┻' | '╋');
    let t = if heavy { (t * 2.0).round() } else { t };
    let mut m = vec![0u8; w * h];
    let cx = (w as f32 / 2.0).floor() + 0.5;
    let cy = (h as f32 / 2.0).floor() + 0.5;
    let half = t / 2.0;
    let rad = (w as f32 / 2.0).min(h as f32 / 2.0);
    for y in 0..h {
        for x in 0..w {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let mut cov: f32 = 0.0;
            let hcov = (half + 0.5 - (py - cy).abs()).clamp(0.0, 1.0);
            let vcov = (half + 0.5 - (px - cx).abs()).clamp(0.0, 1.0);
            if round {
                // the arc's centre sits one radius into the two arms' quadrant
                let ax = if r { cx + rad } else { cx - rad };
                let ay = if d { cy + rad } else { cy - rad };
                let in_q = (if r { px <= ax } else { px >= ax }) && (if d { py <= ay } else { py >= ay });
                if in_q {
                    let dist = ((px - ax).powi(2) + (py - ay).powi(2)).sqrt();
                    cov = cov.max((half + 0.5 - (dist - rad).abs()).clamp(0.0, 1.0));
                }
                if r && px >= ax {
                    cov = cov.max(hcov);
                }
                if l && px <= ax {
                    cov = cov.max(hcov);
                }
                if d && py >= ay {
                    cov = cov.max(vcov);
                }
                if u && py <= ay {
                    cov = cov.max(vcov);
                }
            } else {
                if (l && px <= cx + half) || (r && px >= cx - half) {
                    cov = cov.max(hcov);
                }
                if (u && py <= cy + half) || (d && py >= cy - half) {
                    cov = cov.max(vcov);
                }
            }
            m[y * w + x] = (cov * 255.0) as u8;
        }
    }
    Some(m)
}

/// Block elements (U+2580–U+259F): full, halves, eighths and shades.
fn block_mask(ch: char, w: usize, h: usize) -> Option<Vec<u8>> {
    let (wf, hf) = (w as f32, h as f32);
    // a rectangle in cell fractions, and its coverage
    let (x0, y0, x1, y1, a): (f32, f32, f32, f32, u8) = match ch {
        '█' => (0.0, 0.0, 1.0, 1.0, 255),
        '▀' => (0.0, 0.0, 1.0, 0.5, 255),
        '▄' => (0.0, 0.5, 1.0, 1.0, 255),
        '▌' => (0.0, 0.0, 0.5, 1.0, 255),
        '▐' => (0.5, 0.0, 1.0, 1.0, 255),
        '░' => (0.0, 0.0, 1.0, 1.0, 64),
        '▒' => (0.0, 0.0, 1.0, 1.0, 128),
        '▓' => (0.0, 0.0, 1.0, 1.0, 192),
        '▔' => (0.0, 0.0, 1.0, 0.125, 255),
        '▕' => (0.875, 0.0, 1.0, 1.0, 255),
        '▁'..='▇' => {
            let n = (ch as u32 - '▁' as u32 + 1) as f32;
            (0.0, 1.0 - n / 8.0, 1.0, 1.0, 255)
        }
        '▉'..='▏' => {
            let n = (8 - (ch as u32 - '▉' as u32 + 1)) as f32;
            (0.0, 0.0, n / 8.0, 1.0, 255)
        }
        _ => return None,
    };
    let (x0, x1) = ((x0 * wf).round() as usize, (x1 * wf).round() as usize);
    let (y0, y1) = ((y0 * hf).round() as usize, (y1 * hf).round() as usize);
    let mut m = vec![0u8; w * h];
    for y in y0..y1.min(h) {
        for x in x0..x1.min(w) {
            m[y * w + x] = a;
        }
    }
    Some(m)
}

fn mask_rgba(mask: &[u8]) -> Vec<u8> {
    mask.iter().flat_map(|&a| [255, 255, 255, a]).collect()
}

/// One cell of a frame, copied out of the terminal under its lock.
struct CellOut {
    row: usize,
    col: usize,
    text: String,
    fg: [f32; 4],
    bg: [f32; 4],
    flags: Flags,
}

impl Painter {
    pub fn new(scale: f32, font_pt: f32) -> Painter {
        let fonts = load_fonts();
        let bold_weight = fonts.db().faces().find(|f| f.post_script_name == "JetBrainsMono-Bold").map_or(700, |f| f.weight.0);
        let mut p = Painter {
            fonts,
            swash: SwashCache::new(),
            glyphs: HashMap::new(),
            ax: 0,
            ay: 0,
            row_h: 0,
            full: false,
            uploads: Vec::new(),
            scale,
            font_pt,
            cell_w: 1.0,
            cell_h: 1.0,
            baseline: 0.0,
            bold_weight,
            swash_emoji: cfg!(target_os = "android"),
        };
        p.metrics();
        p
    }

    pub fn px(&self) -> f32 {
        (self.font_pt * self.scale).round()
    }

    fn metrics(&mut self) {
        let size = self.px();
        let line = (size * 1.25).round();
        let mut buf = Buffer::new(&mut self.fonts, Metrics::new(size, line));
        buf.set_text("M", &Attrs::new().family(Family::Name(FAMILY)), Shaping::Advanced, None);
        buf.shape_until_scroll(&mut self.fonts, false);
        let run = buf.layout_runs().next().expect("a layout run for M");
        self.cell_w = run.glyphs[0].w.round().max(1.0);
        self.cell_h = line.max(1.0);
        self.baseline = (run.line_y - run.line_top).round();
    }

    /// A new font size (points): metrics are measured again and every glyph is drawn again.
    pub fn set_font(&mut self, pt: f32) {
        self.font_pt = pt;
        self.metrics();
        self.reset_atlas();
    }

    pub fn reset_atlas(&mut self) {
        self.glyphs.clear();
        self.uploads.clear();
        (self.ax, self.ay, self.row_h, self.full) = (0, 0, 0, false);
    }

    /// Left and right margin, in pixels.
    pub fn pad(&self) -> f32 {
        (PAD_PT * self.scale).round()
    }

    /// How many cells fit in `width` × `height` pixels.
    pub fn grid_for(&self, width: u32, height: u32) -> (u16, u16) {
        let cols = ((width as f32 - 2.0 * self.pad()) / self.cell_w).floor().clamp(2.0, 1000.0) as u16;
        let rows = (height as f32 / self.cell_h).floor().clamp(1.0, 1000.0) as u16;
        (cols, rows)
    }

    fn upload(&mut self, w: u32, h: u32, rgba: Vec<u8>) -> Option<(u32, u32)> {
        if w == 0 || h == 0 {
            return Some((0, 0));
        }
        if self.ax + w + 1 > ATLAS {
            self.ax = 0;
            self.ay += self.row_h + 1;
            self.row_h = 0;
        }
        if self.ay + h > ATLAS {
            self.full = true;
            return None;
        }
        let (x, y) = (self.ax, self.ay);
        self.uploads.push(Upload { x, y, w, h, rgba });
        self.ax += w + 1;
        self.row_h = self.row_h.max(h);
        Some((x, y))
    }

    /// A non-emoji face that has `ch`, for narrow cells: ⏺ is one column wide in a terminal and programs colour it,
    /// so the emoji picture is wrong there.
    fn text_face(&mut self, ch: char) -> Option<(cosmic_text::fontdb::ID, u16)> {
        let mut ids: Vec<(u8, cosmic_text::fontdb::ID)> = self
            .fonts
            .db()
            .faces()
            .filter(|f| !f.families.iter().any(|(n, _)| n.contains("Emoji")))
            .map(|f| {
                let n = &f.families[0].0;
                let rank = if n == FAMILY {
                    0
                } else if n == "Menlo" {
                    1
                } else if n.contains("Symbols") {
                    2
                } else if n.starts_with("Hiragino") {
                    3
                } else {
                    9
                };
                (rank, f.id)
            })
            .collect();
        ids.sort_by_key(|x| x.0);
        for (_, id) in ids {
            if let Some(font) = self.fonts.get_font(id, cosmic_text::fontdb::Weight::NORMAL) {
                let g = font.as_swash().charmap().map(ch as u32);
                if g != 0 {
                    return Some((id, g));
                }
            }
        }
        None
    }

    fn glyph(&mut self, text: &str, bold: bool, wide: bool, emoji: EmojiDraw) -> Vec<Piece> {
        let key = (text.to_string(), bold, wide);
        if let Some(p) = self.glyphs.get(&key) {
            return p.clone();
        }
        let pieces = self.draw_glyph(text, bold, wide, emoji);
        self.glyphs.insert(key, pieces.clone());
        pieces
    }

    fn draw_glyph(&mut self, text: &str, bold: bool, wide: bool, emoji: EmojiDraw) -> Vec<Piece> {
        let ch = text.chars().next().unwrap_or(' ');
        let (cw, ch_px) = (self.cell_w as usize, self.cell_h as usize);
        let t = (self.scale * if bold { 1.6 } else { 1.0 }).round().max(1.0);
        if text.chars().count() == 1
            && let Some(m) = box_mask(ch, cw, ch_px, t)
        {
            return self
                .upload(cw as u32, ch_px as u32, mask_rgba(&m))
                .map(|(u, v)| vec![Piece { dx: 0.0, dy: 0.0, w: cw as f32, h: ch_px as f32, u: u as f32, v: v as f32, color: false }])
                .unwrap_or_default();
        }
        let size = self.px();
        let mut buf = Buffer::new(&mut self.fonts, Metrics::new(size, self.cell_h));
        let mut attrs = Attrs::new().family(Family::Name(FAMILY));
        if bold {
            // the bundled Bold declares weight 558; asking for 700 lets Hiragino W7 win the match
            attrs = attrs.weight(cosmic_text::Weight(self.bold_weight));
        }
        buf.set_text(text, &attrs, Shaping::Advanced, None);
        buf.shape_until_scroll(&mut self.fonts, false);
        let mut found = Vec::new();
        for run in buf.layout_runs() {
            for g in run.glyphs.iter() {
                found.push((g.physical((0.0, 0.0), 1.0), run.line_y - run.line_top));
            }
        }
        let is_emoji = found.iter().any(|(pg, _)| {
            self.fonts.db().face(pg.cache_key.font_id).is_some_and(|f| f.families.iter().any(|(n, _)| n.contains("Emoji")))
        });
        if is_emoji
            && !wide
            && let Some((id, gid)) = self.text_face(ch)
        {
            let key = CacheKey::new(id, gid, size, (0.0, 0.0), cosmic_text::fontdb::Weight::NORMAL, CacheKeyFlags::empty()).0;
            {
                if let Some(img) = self.swash.get_image_uncached(&mut self.fonts, key) {
                    let (w, h) = (img.placement.width, img.placement.height);
                    let color = matches!(img.content, SwashContent::Color);
                    let rgba = if color { img.data.clone() } else { mask_rgba(&img.data) };
                    let (dx, dy) = (((self.cell_w - w as f32) / 2.0).round(), self.baseline - img.placement.top as f32);
                    return self
                        .upload(w, h, rgba)
                        .map(|(u, v)| vec![Piece { dx, dy, w: w as f32, h: h as f32, u: u as f32, v: v as f32, color }])
                        .unwrap_or_default();
                }
            }
        }
        if is_emoji && self.swash_emoji {
            let pieces = self.swash_pieces(&found, true);
            if !pieces.is_empty() {
                return pieces;
            }
        }
        if is_emoji {
            let (w, h) = ((self.cell_w * 2.0) as u32, self.cell_h as u32);
            let mut rgba = emoji(text, size, w, h, self.baseline);
            if rgba.len() == (w * h * 4) as usize {
                // CoreText gives premultiplied colour; the shader blends straight alpha
                for p in rgba.chunks_mut(4) {
                    if p[3] > 0 && p[3] < 255 {
                        for i in 0..3 {
                            p[i] = (p[i] as u32 * 255 / p[3] as u32).min(255) as u8;
                        }
                    }
                }
                return self
                    .upload(w, h, rgba)
                    .map(|(u, v)| vec![Piece { dx: 0.0, dy: 0.0, w: w as f32, h: h as f32, u: u as f32, v: v as f32, color: true }])
                    .unwrap_or_default();
            }
        }
        self.swash_pieces(&found, false)
    }

    /// The glyphs of a shaped run as swash draws them. `require_ink`: skip images with nothing in them (a font swash
    /// cannot really read gives empty ones).
    fn swash_pieces(&mut self, found: &[(cosmic_text::PhysicalGlyph, f32)], require_ink: bool) -> Vec<Piece> {
        let mut pieces = Vec::new();
        for (pg, line_y) in found {
            let Some(img) = self.swash.get_image_uncached(&mut self.fonts, pg.cache_key) else { continue };
            let (w, h) = (img.placement.width, img.placement.height);
            let (rgba, color) = match img.content {
                SwashContent::Mask => (mask_rgba(&img.data), false),
                SwashContent::Color => (img.data.clone(), true),
                SwashContent::SubpixelMask => (img.data.chunks(4).flat_map(|p| [255, 255, 255, p[1]]).collect(), false),
            };
            if require_ink && !rgba.chunks(4).any(|p| p[3] != 0) {
                continue;
            }
            let (dx, dy) = ((pg.x + img.placement.left) as f32, (line_y.round() as i32 + pg.y - img.placement.top) as f32);
            if let Some((u, v)) = self.upload(w, h, rgba) {
                pieces.push(Piece { dx, dy, w: w as f32, h: h as f32, u: u as f32, v: v as f32, color });
            }
        }
        pieces
    }

    /// The quads of one frame of `term`, backgrounds first. `cursor_on`: the cursor's blink phase.
    pub fn frame<L: alacritty_terminal::event::EventListener>(&mut self, term: &alacritty_terminal::sync::FairMutex<Term<L>>, cursor_on: bool, emoji: EmojiDraw) -> Vec<Inst> {
        if self.full {
            self.reset_atlas();
        }
        // copy what is needed under the lock; glyph work happens after it
        let (cells, cursor) = {
            let term = term.lock();
            let content = term.renderable_content();
            let offset = content.display_offset as i32;
            let colors = content.colors;
            let cells: Vec<CellOut> = content
                .display_iter
                .filter(|c| !c.cell.flags.contains(Flags::WIDE_CHAR_SPACER))
                .map(|c| {
                    let mut text = String::new();
                    text.push(c.cell.c);
                    if let Some(z) = c.cell.zerowidth() {
                        text.extend(z.iter());
                    }
                    CellOut {
                        row: (c.point.line.0 + offset) as usize,
                        col: c.point.column.0,
                        text,
                        fg: resolve(c.cell.fg, true, colors),
                        bg: resolve(c.cell.bg, false, colors),
                        flags: c.cell.flags,
                    }
                })
                .collect();
            let cursor = content.cursor;
            let show = content.mode.contains(TermMode::SHOW_CURSOR) && cursor.shape != CursorShape::Hidden;
            let cur = show.then(|| (cursor.point.line.0 + offset, cursor.point.column.0, cursor.shape, colors[NamedColor::Cursor].map(rgb)));
            (cells, cur)
        };
        let ox = self.pad();
        let mut bgs = Vec::new();
        let mut fgs = Vec::new();
        let cursor_cell = cursor.and_then(|(r, c, shape, color)| (r >= 0).then_some((r as usize, c, shape, color.unwrap_or(CURSOR))));
        for cell in cells {
            let CellOut { row, col, text, mut fg, mut bg, flags } = cell;
            if flags.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if flags.contains(Flags::DIM) {
                fg = [fg[0] * 0.62, fg[1] * 0.62, fg[2] * 0.62, fg[3]];
            }
            let x = ox + col as f32 * self.cell_w;
            let y = row as f32 * self.cell_h;
            let span = if flags.contains(Flags::WIDE_CHAR) { 2.0 } else { 1.0 };
            let (w, h) = (self.cell_w * span, self.cell_h);
            // a block cursor turns the cell around
            if let Some((cr, cc, CursorShape::Block, color)) = cursor_cell
                && cursor_on
                && (cr, cc) == (row, col)
            {
                bg = color;
                fg = BG;
            }
            if bg != BG {
                bgs.push(Inst { pos: [x, y], size: [w, h], uv: [0.0; 2], color: bg, kind: 0 });
            }
            let line = self.scale.round().max(1.0);
            if flags.intersects(Flags::ALL_UNDERLINES) {
                fgs.push(Inst { pos: [x, y + self.baseline + line * 2.0], size: [w, line], uv: [0.0; 2], color: fg, kind: 0 });
            }
            if flags.contains(Flags::STRIKEOUT) {
                fgs.push(Inst { pos: [x, y + (self.cell_h / 2.0).round()], size: [w, line], uv: [0.0; 2], color: fg, kind: 0 });
            }
            if text == " " || text == "\t" || flags.contains(Flags::HIDDEN) {
                continue;
            }
            for p in self.glyph(&text, flags.contains(Flags::BOLD), flags.contains(Flags::WIDE_CHAR), emoji) {
                fgs.push(Inst { pos: [x + p.dx, y + p.dy], size: [p.w, p.h], uv: [p.u, p.v], color: fg, kind: if p.color { 2 } else { 1 } });
            }
        }
        if let Some((r, c, shape, color)) = cursor_cell
            && cursor_on
        {
            let (x, y) = (ox + c as f32 * self.cell_w, r as f32 * self.cell_h);
            let t = (self.scale * 1.5).round().max(1.0);
            let mut rect = |px: f32, py: f32, w: f32, h: f32| fgs.push(Inst { pos: [px, py], size: [w, h], uv: [0.0; 2], color, kind: 0 });
            match shape {
                CursorShape::Beam => rect(x, y, t, self.cell_h),
                CursorShape::Underline => rect(x, y + self.cell_h - t, self.cell_w, t),
                CursorShape::HollowBlock => {
                    rect(x, y, self.cell_w, t);
                    rect(x, y + self.cell_h - t, self.cell_w, t);
                    rect(x, y, t, self.cell_h);
                    rect(x + self.cell_w - t, y, t, self.cell_h);
                }
                _ => {}
            }
        }
        bgs.extend(fgs);
        bgs
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::sync::FairMutex;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(cols: usize, rows: usize, bytes: &[u8]) -> FairMutex<Term<VoidListener>> {
        let mut t = Term::new(Config::default(), &TermSize::new(cols, rows), VoidListener);
        Processor::<alacritty_terminal::vte::ansi::StdSyncHandler>::new().advance(&mut t, bytes);
        FairMutex::new(t)
    }

    fn no_emoji(_: &str, _: f32, w: u32, h: u32, _: f32) -> Vec<u8> {
        vec![255; (w * h * 4) as usize]
    }

    #[test]
    fn cells_fit_the_view() {
        let p = Painter::new(3.0, 13.0);
        assert_eq!(p.px(), 39.0);
        assert!(p.cell_w > 20.0 && p.cell_w < 26.0, "JetBrains Mono at 39 px is about 23 px wide: {}", p.cell_w);
        assert_eq!(p.cell_h, 49.0);
        // an iPhone 17 Pro Max portrait: 1320 px wide
        let (cols, rows) = p.grid_for(1320, 2000);
        assert_eq!(cols as f32, ((1320.0 - 2.0 * p.pad()) / p.cell_w).floor());
        assert_eq!(rows, 40);
        let mut q = Painter::new(3.0, 13.0);
        q.set_font(9.0);
        assert!(q.grid_for(1320, 2000).0 > cols, "a smaller font fits more columns");
    }

    #[test]
    fn a_frame_has_text_colours_and_the_cursor() {
        let mut p = Painter::new(2.0, 13.0);
        let t = term(20, 4, b"\x1b[41mR\x1b[0m ok\r\n\x1b[1mB\x1b[0m\x1b[4mu\x1b[0m");
        let frame = p.frame(&t, true, &no_emoji);
        // one red background (the R), a block cursor's background after "Bu"
        let red = xterm(1);
        assert!(frame.iter().any(|i| i.kind == 0 && i.color == red && i.pos == [p.pad(), 0.0]));
        let cur_x = p.pad() + 2.0 * p.cell_w;
        assert!(frame.iter().any(|i| i.kind == 0 && i.color == CURSOR && i.pos == [cur_x, p.cell_h]), "block cursor at row 1, col 2");
        // glyphs for R, o, k, B, u (spaces draw nothing) and an underline under u
        assert_eq!(frame.iter().filter(|i| i.kind == 1).count(), 5);
        assert!(frame.iter().any(|i| i.kind == 0 && i.size[1] == p.scale.round() && i.pos[0] == p.pad() + p.cell_w));
        // cell backgrounds come before glyphs
        let first_glyph = frame.iter().position(|i| i.kind == 1).unwrap();
        assert!(frame[first_glyph..].iter().all(|i| i.size != [p.cell_w, p.cell_h] || i.kind != 0));
        // the cursor's blink-off phase draws no cursor
        let off = p.frame(&t, false, &no_emoji);
        assert!(!off.iter().any(|i| i.kind == 0 && i.color == CURSOR && i.size == [p.cell_w, p.cell_h]));
        // glyphs are cached: the second frame uploaded nothing new
        let n = p.uploads.len();
        p.frame(&t, true, &no_emoji);
        assert_eq!(p.uploads.len(), n);
    }

    #[test]
    fn hidden_cursor_and_box_drawing() {
        let mut p = Painter::new(2.0, 13.0);
        let t = term(10, 2, "\x1b[?25l╭──╮█".as_bytes());
        let frame = p.frame(&t, true, &no_emoji);
        assert!(!frame.iter().any(|i| i.kind == 0 && i.color == CURSOR && i.size == [p.cell_w, p.cell_h]));
        // box and block characters are geometry: exactly one cell large
        let glyphs: Vec<_> = frame.iter().filter(|i| i.kind == 1).collect();
        assert_eq!(glyphs.len(), 5);
        assert!(glyphs.iter().all(|i| i.size == [p.cell_w, p.cell_h]));
        let m = box_mask('█', 10, 20, 1.0).unwrap();
        assert!(m.iter().all(|&a| a == 255));
        let half = box_mask('▄', 10, 20, 1.0).unwrap();
        assert_eq!(half[..100].iter().filter(|&&a| a == 0).count(), 100);
        assert_eq!(half[100..].iter().filter(|&&a| a == 255).count(), 100);
    }

    #[test]
    fn scrolled_back_rows_are_drawn_from_the_top() {
        let mut p = Painter::new(2.0, 13.0);
        let mut text = Vec::new();
        for i in 0..10 {
            text.extend_from_slice(format!("L{i}\r\n").as_bytes());
        }
        let t = term(10, 3, &text);
        t.lock().scroll_display(alacritty_terminal::grid::Scroll::Delta(2));
        let frame = p.frame(&t, true, &no_emoji);
        let max_y = frame.iter().map(|i| i.pos[1]).fold(0.0, f32::max);
        assert!(max_y < 3.0 * p.cell_h, "every quad stays on the 3 rows in view: {max_y}");
        assert!(frame.iter().all(|i| i.pos[1] >= 0.0 - p.cell_h));
    }

    #[test]
    fn wide_emoji_come_from_the_platform() {
        let mut p = Painter::new(2.0, 13.0);
        let t = term(10, 2, "😀".as_bytes());
        let asked = std::cell::Cell::new(0);
        let draw = |_: &str, _: f32, w: u32, h: u32, _: f32| {
            asked.set(asked.get() + 1);
            vec![200; (w * h * 4) as usize]
        };
        let frame = p.frame(&t, false, &draw);
        if p.fonts.db().faces().any(|f| f.families.iter().any(|(n, _)| n.contains("Emoji"))) {
            assert_eq!(asked.get(), 1);
            assert!(frame.iter().any(|i| i.kind == 2 && i.size[0] == p.cell_w * 2.0));
        }
    }
}
