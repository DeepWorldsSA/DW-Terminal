use unicode_width::UnicodeWidthChar;

use crate::font::{Glyph, GlyphCache};
use crate::renderer::{Instance, KIND_COLOR, KIND_CURSOR, KIND_MASK, KIND_RECT};

pub type Rect = [f32; 4];

pub fn inside(r: Rect, x: f32, y: f32) -> bool {
    x >= r[0] && x < r[0] + r[2] && y >= r[1] && y < r[1] + r[3]
}

pub fn alpha(c: [f32; 4], a: f32) -> [f32; 4] {
    [c[0], c[1], c[2], a]
}

pub fn rounded(r: Rect, radius: f32, color: [f32; 4]) -> Instance {
    Instance {
        pos: [r[0], r[1]],
        size: [r[2], r[3]],
        uv: [r[2] * 0.5, r[3] * 0.5, radius, 0.0],
        color,
        kind: KIND_CURSOR,
        _pad: [0; 3],
    }
}

/// Rounded rect with square top and/or bottom corners, for a block that the screen edge cuts.
pub fn rounded_cut(r: Rect, radius: f32, color: [f32; 4], top: bool, bottom: bool) -> Instance {
    let mut i = rounded(r, radius, color);
    i.uv[3] = (u8::from(top) | (u8::from(bottom) << 1)) as f32;
    i
}

pub fn rect(r: Rect, color: [f32; 4]) -> Instance {
    Instance {
        pos: [r[0], r[1]],
        size: [r[2], r[3]],
        uv: [0.0; 4],
        color,
        kind: KIND_RECT,
        _pad: [0; 3],
    }
}

fn glyph(g: Glyph, x: f32, y: f32, color: [f32; 4]) -> Instance {
    Instance {
        pos: [x + g.left, y + g.top],
        size: [g.atlas[2], g.atlas[3]],
        uv: g.atlas,
        color,
        kind: if g.color { KIND_COLOR } else { KIND_MASK },
        _pad: [0; 3],
    }
}

pub fn text_width(glyphs: &GlyphCache, s: &str) -> f32 {
    styled_width(glyphs, s, 0)
}

pub fn styled_width(glyphs: &GlyphCache, s: &str, style: u8) -> f32 {
    s.chars().map(|c| c.width().unwrap_or(0) as f32).sum::<f32>() * glyphs.advance(style)
}

/// Draws text on the terminal font grid, truncated with an ellipsis. Returns the pen x.
#[allow(clippy::too_many_arguments)]
pub fn text(out: &mut Vec<Instance>, glyphs: &mut GlyphCache, x: f32, y: f32, s: &str, color: [f32; 4], max_w: f32, style: u8) -> f32 {
    let mut pen = x;
    let limit = x + max_w.max(0.0);
    let fits = styled_width(glyphs, s, style) <= max_w;
    let cell = glyphs.advance(style);
    for c in s.chars() {
        let w = c.width().unwrap_or(0) as f32 * cell;
        if w == 0.0 {
            continue;
        }
        if !fits && pen + w > limit - cell {
            if let Some(g) = glyphs.get('…', 0) {
                out.push(glyph(g, pen, y, color));
            }
            return pen + cell;
        }
        if c != ' ' {
            if let Some(g) = glyphs.get(c, style) {
                out.push(glyph(g, pen, y, color));
            }
        }
        pen += w;
    }
    pen
}

/// Fits `s` in `max_w` by cutting its start: "…\folder\name".
pub fn tail_fit(glyphs: &GlyphCache, s: &str, max_w: f32) -> String {
    if text_width(glyphs, s) <= max_w {
        return s.to_string();
    }
    let room = ((max_w / glyphs.cell_w).floor() as usize).saturating_sub(1);
    let chars: Vec<char> = s.chars().collect();
    let start = chars.len().saturating_sub(room);
    std::iter::once('…').chain(chars[start..].iter().copied()).collect()
}

/// Centers one glyph on its ink box, not its advance: icons like ✓ and × sit exactly in `r`.
pub fn glyph_centered(out: &mut Vec<Instance>, glyphs: &mut GlyphCache, r: Rect, c: char, color: [f32; 4], style: u8) {
    if let Some(g) = glyphs.get(c, style) {
        let x = (r[0] + (r[2] - g.atlas[2]) * 0.5).round();
        let y = (r[1] + (r[3] - g.atlas[3]) * 0.5).round();
        out.push(Instance {
            pos: [x, y],
            size: [g.atlas[2], g.atlas[3]],
            uv: g.atlas,
            color,
            kind: if g.color { KIND_COLOR } else { KIND_MASK },
            _pad: [0; 3],
        });
    }
}

/// Centers `s` horizontally in `r`, on the text line that starts at `y`.
pub fn text_centered(out: &mut Vec<Instance>, glyphs: &mut GlyphCache, r: Rect, y: f32, s: &str, color: [f32; 4], style: u8) {
    let w = styled_width(glyphs, s, style);
    let x = (r[0] + (r[2] - w) * 0.5).round();
    text(out, glyphs, x, y, s, color, r[2], style);
}
