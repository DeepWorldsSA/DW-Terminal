use crate::font::{GlyphCache, STYLE_SMALL};
use crate::renderer::Instance;
use crate::sidebar::{Mark, mark_icon};
use crate::theme::{FOREGROUND, Theme, to_linear4};
use crate::ui::{Rect, alpha, glyph_centered, rounded, styled_width, text};

const LABEL: u8 = STYLE_SMALL;

/// Next triage step for the active session: none -> to test -> done; parked -> reopen.
pub fn next(mark: Mark) -> (Mark, &'static str) {
    match mark {
        Mark::None => (Mark::ToTest, "To test"),
        Mark::ToTest => (Mark::Done, "Done"),
        Mark::Done | Mark::SetAside => (Mark::None, "Reopen"),
    }
}

/// Ghost button on the title strip, right-aligned to `right`.
pub fn rect(right: f32, strip_h: f32, s: f32, glyphs: &GlyphCache, mark: Mark) -> Rect {
    let pad = (9.0 * s).round();
    let icon = (glyphs.cell_h * 0.8).round();
    let label_w = styled_width(glyphs, next(mark).1, LABEL);
    let w = (pad + icon + (6.0 * s).round() + label_w + pad * 1.3).round();
    let h = glyphs.cell_h + (6.0 * s).round();
    [right - w, ((strip_h - h) * 0.5).round(), w, h]
}

pub fn draw(out: &mut Vec<Instance>, glyphs: &mut GlyphCache, theme: &Theme, r: Rect, mark: Mark, hovered: bool, s: f32) {
    let (target, label) = next(mark);
    let fg = to_linear4(theme.colors[FOREGROUND], 1.0);
    let panel = to_linear4(theme.panel, 1.0);
    let c = if hovered && target != Mark::None { target.color() } else { fg };
    if hovered {
        out.push(rounded(r, (6.0 * s).round(), alpha(fg, 0.07)));
    }
    let strength = if hovered { 0.95 } else { 0.32 };

    let ch = glyphs.cell_h;
    let ty = r[1] + ((r[3] - ch) * 0.5).round();
    let pad = (9.0 * s).round();
    let icon = (ch * 0.8).round();
    let icon_rect = [r[0] + pad, r[1] + (r[3] - icon) * 0.5, icon, icon];
    if target == Mark::None || !hovered {
        // At rest the icon is a plain glyph: the colored badge only shows on hover.
        let glyph = match target {
            Mark::None => '↺',
            Mark::Done => '✓',
            _ => '◎',
        };
        glyph_centered(out, glyphs, icon_rect, glyph, alpha(c, strength), 0);
    } else {
        mark_icon(
            out,
            glyphs,
            target,
            icon_rect[0] + icon * 0.5,
            r[1] + r[3] * 0.5,
            icon,
            s,
            panel,
            1.0,
        );
    }
    let lx = icon_rect[0] + icon + (6.0 * s).round();
    text(out, glyphs, lx, ty, label, alpha(c, strength), r[0] + r[2] - lx, STYLE_SMALL);
}

/// Update chip on the title strip, left of the quick action.
pub fn update_label(found: &crate::update::Found) -> String {
    if found.installed {
        format!("Restart to update to {}", found.version)
    } else {
        format!("{} available", found.version)
    }
}

pub fn update_rect(right: f32, strip_h: f32, s: f32, glyphs: &GlyphCache, label: &str) -> Rect {
    let pad = (9.0 * s).round();
    let icon = (glyphs.cell_h * 0.8).round();
    let w = (pad + icon + (6.0 * s).round() + styled_width(glyphs, label, LABEL) + pad * 1.3).round();
    let h = glyphs.cell_h + (6.0 * s).round();
    [right - w, ((strip_h - h) * 0.5).round(), w, h]
}

/// A soft chip in the accent color: visible, but quiet.
pub fn draw_update(out: &mut Vec<Instance>, glyphs: &mut GlyphCache, r: Rect, label: &str, accent: [f32; 4], hovered: bool, s: f32) {
    draw_chip(out, glyphs, r, '↑', label, accent, hovered, s);
}

/// Same chip with another icon, sized by `update_rect`.
#[allow(clippy::too_many_arguments)]
pub fn draw_chip(out: &mut Vec<Instance>, glyphs: &mut GlyphCache, r: Rect, icon_char: char, label: &str, accent: [f32; 4], hovered: bool, s: f32) {
    out.push(rounded(r, (r[3] * 0.5).round(), alpha(accent, if hovered { 0.26 } else { 0.14 })));
    let ch = glyphs.cell_h;
    let pad = (9.0 * s).round();
    let icon = (ch * 0.8).round();
    let icon_rect = [r[0] + pad, r[1] + (r[3] - icon) * 0.5, icon, icon];
    glyph_centered(out, glyphs, icon_rect, icon_char, alpha(accent, 1.0), 0);
    let lx = icon_rect[0] + icon + (6.0 * s).round();
    let ty = r[1] + ((r[3] - ch) * 0.5).round();
    text(out, glyphs, lx, ty, label, alpha(accent, if hovered { 1.0 } else { 0.85 }), r[0] + r[2] - lx, STYLE_SMALL);
}
