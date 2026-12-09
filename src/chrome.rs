use winit::window::ResizeDirection;

use crate::font::{GlyphCache, STYLE_SMALL};
use crate::renderer::Instance;
use crate::theme::{FOREGROUND, Theme, to_linear4};
use crate::ui::{Rect, alpha, glyph_centered, inside, rect, text};

/// Height of the custom title strip, in logical px.
pub const TITLE_H: f32 = 34.0;
const BUTTON_W: f32 = 46.0;
const EDGE: f32 = 6.0;
/// macOS draws the window buttons and handles the resize edges itself.
const NATIVE_FRAME: bool = cfg!(target_os = "macos");

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Minimize,
    Maximize,
    Close,
    Drag,
    Resize(ResizeDirection),
}

/// Window chrome: the title strip over the terminal area and the three window buttons.
pub struct Chrome {
    s: f32,
    w: f32,
    h: f32,
    strip: Rect,
    buttons: [Rect; 3],
}

impl Chrome {
    pub fn new(w: f32, h: f32, s: f32, sidebar_w: f32) -> Self {
        let th = (TITLE_H * s).round();
        let bw = if NATIVE_FRAME { 0.0 } else { (BUTTON_W * s).round() };
        let buttons = [[w - 3.0 * bw, 0.0, bw, th], [w - 2.0 * bw, 0.0, bw, th], [w - bw, 0.0, bw, th]];
        Self {
            s,
            w,
            h,
            strip: [sidebar_w, 0.0, w - sidebar_w, th],
            buttons,
        }
    }

    pub fn height(&self) -> f32 {
        self.strip[3]
    }

    /// Left edge of the window buttons: other strip content stays left of it.
    pub fn buttons_x(&self) -> f32 {
        self.buttons[0][0]
    }

    pub fn hit(&self, x: f32, y: f32, maximized: bool) -> Option<Hit> {
        if !maximized && !NATIVE_FRAME {
            let e = (EDGE * self.s).round();
            let (l, r, t, b) = (x < e, x >= self.w - e, y < e, y >= self.h - e);
            let dir = match (l, r, t, b) {
                (true, _, true, _) => Some(ResizeDirection::NorthWest),
                (_, true, true, _) => Some(ResizeDirection::NorthEast),
                (true, _, _, true) => Some(ResizeDirection::SouthWest),
                (_, true, _, true) => Some(ResizeDirection::SouthEast),
                (true, ..) => Some(ResizeDirection::West),
                (_, true, ..) => Some(ResizeDirection::East),
                (_, _, true, _) => Some(ResizeDirection::North),
                (.., true) => Some(ResizeDirection::South),
                _ => None,
            };
            if let Some(d) = dir {
                return Some(Hit::Resize(d));
            }
        }
        for (i, b) in self.buttons.iter().enumerate() {
            if inside(*b, x, y) {
                return Some([Hit::Minimize, Hit::Maximize, Hit::Close][i]);
            }
        }
        inside(self.strip, x, y).then_some(Hit::Drag)
    }
}

pub fn draw(
    out: &mut Vec<Instance>,
    glyphs: &mut GlyphCache,
    theme: &Theme,
    c: &Chrome,
    hover: Option<Hit>,
    maximized: bool,
    title: &str,
    title_x: f32,
) {
    let s = c.s;
    let fg = to_linear4(theme.colors[FOREGROUND], 1.0);
    let ch = glyphs.cell_h;

    // Session title, small and quiet, on the strip.
    let ty = c.strip[1] + ((c.strip[3] - ch) * 0.5).round();
    text(
        out,
        glyphs,
        title_x,
        ty,
        title,
        alpha(fg, 0.40),
        c.buttons_x() - title_x - (140.0 * s),
        STYLE_SMALL,
    );

    let line = s.max(1.0).round();
    let buttons: &[Rect] = if NATIVE_FRAME { &[] } else { &c.buttons };
    for (i, b) in buttons.iter().enumerate() {
        let hit = [Hit::Minimize, Hit::Maximize, Hit::Close][i];
        let hot = hover == Some(hit);
        if hot {
            let fill = if hit == Hit::Close {
                [0.91, 0.07, 0.14, 0.9]
            } else {
                alpha(fg, 0.08)
            };
            out.push(rect(*b, fill));
        }
        let color = if hot && hit == Hit::Close {
            [1.0, 1.0, 1.0, 1.0]
        } else {
            alpha(fg, if hot { 0.95 } else { 0.55 })
        };
        let size = (10.0 * s).round();
        let (cx, cy) = ((b[0] + b[2] * 0.5).round(), (b[1] + b[3] * 0.5).round());
        match hit {
            Hit::Minimize => out.push(rect([cx - size * 0.5, cy, size, line], color)),
            Hit::Maximize => {
                // One square, or two offset squares when maximized (restore).
                let square = |out: &mut Vec<Instance>, x: f32, y: f32, d: f32| {
                    out.push(rect([x, y, d, line], color));
                    out.push(rect([x, y + d - line, d, line], color));
                    out.push(rect([x, y, line, d], color));
                    out.push(rect([x + d - line, y, line, d], color));
                };
                if maximized {
                    let d = (size * 0.8).round();
                    let off = (2.0 * s).round();
                    out.push(rect([cx - d * 0.5 + off, cy - d * 0.5 - off, d, line], color));
                    out.push(rect([cx + d * 0.5 + off - line, cy - d * 0.5 - off, line, d], color));
                    square(out, cx - d * 0.5 - off * 0.5, cy - d * 0.5 + off * 0.5, d);
                } else {
                    square(out, cx - size * 0.5, cy - size * 0.5, size);
                }
            }
            Hit::Close => glyph_centered(out, glyphs, *b, '✕', color, 0),
            _ => {}
        }
    }
}
