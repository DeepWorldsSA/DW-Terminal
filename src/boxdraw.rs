//! Box-drawing characters drawn as vector strokes: lines join across cells without gaps,
//! and "╭╮╯╰" get real arcs. Claude's diagrams and tables then read as drawings.
use crate::renderer::{Instance, KIND_RECT};

/// Stroke of one arm: light, heavy or double.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum W {
    None,
    Light,
    Heavy,
    Double,
}

/// Arms from the cell center: up, right, down, left. `round` marks an arc corner.
#[derive(Clone, Copy)]
pub struct Arms {
    pub up: W,
    pub right: W,
    pub down: W,
    pub left: W,
    pub round: bool,
}

pub fn arms(c: char) -> Option<Arms> {
    use W::{Double as D, Heavy as H, Light as L, None as N};
    let a = |up, right, down, left| Some(Arms { up, right, down, left, round: false });
    let r = |up, right, down, left| Some(Arms { up, right, down, left, round: true });
    match c {
        '─' | '┄' | '┈' | '╌' => a(N, L, N, L),
        '━' | '┅' | '┉' | '╍' => a(N, H, N, H),
        '│' | '┆' | '┊' | '╎' => a(L, N, L, N),
        '┃' | '┇' | '┋' | '╏' => a(H, N, H, N),
        '┌' => a(N, L, L, N),
        '┐' => a(N, N, L, L),
        '└' => a(L, L, N, N),
        '┘' => a(L, N, N, L),
        '┏' => a(N, H, H, N),
        '┓' => a(N, N, H, H),
        '┗' => a(H, H, N, N),
        '┛' => a(H, N, N, H),
        '├' => a(L, L, L, N),
        '┤' => a(L, N, L, L),
        '┬' => a(N, L, L, L),
        '┴' => a(L, L, N, L),
        '┼' => a(L, L, L, L),
        '┣' => a(H, H, H, N),
        '┫' => a(H, N, H, H),
        '┳' => a(N, H, H, H),
        '┻' => a(H, H, N, H),
        '╋' => a(H, H, H, H),
        '═' => a(N, D, N, D),
        '║' => a(D, N, D, N),
        '╔' => a(N, D, D, N),
        '╗' => a(N, N, D, D),
        '╚' => a(D, D, N, N),
        '╝' => a(D, N, N, D),
        '╠' => a(D, D, D, N),
        '╣' => a(D, N, D, D),
        '╦' => a(N, D, D, D),
        '╩' => a(D, D, N, D),
        '╬' => a(D, D, D, D),
        '╴' => a(N, N, N, L),
        '╵' => a(L, N, N, N),
        '╶' => a(N, L, N, N),
        '╷' => a(N, N, L, N),
        '╭' => r(N, L, L, N),
        '╮' => r(N, N, L, L),
        '╯' => r(L, N, N, L),
        '╰' => r(L, L, N, N),
        _ => None,
    }
}

fn bar(out: &mut Vec<Instance>, x: f32, y: f32, w: f32, h: f32, color: [f32; 4]) {
    if w > 0.0 && h > 0.0 {
        out.push(Instance { pos: [x, y], size: [w, h], uv: [0.0; 4], color, kind: KIND_RECT, _pad: [0; 3] });
    }
}

/// Claude's result elbow (⎿) as a connector: a stroke down from `top` at `x`, a quarter turn of
/// radius `r`, then right along `y` to `right`. `t` is the stroke width in px.
#[allow(clippy::too_many_arguments)]
pub fn elbow(out: &mut Vec<Instance>, x: f32, top: f32, y: f32, right: f32, r: f32, t: f32, color: [f32; 4]) {
    // One shader shape: the stroked bottom-left corner of a rounded rect, with smooth edges.
    let (x, top, y, t) = (x.round(), top.round(), y.round(), t.round().max(1.0));
    let mut i = crate::ui::rounded([x, top, right.round() - x, y + t - top], (r + t).round(), color);
    i.uv[3] = (4 | ((t as u32) << 3)) as f32;
    out.push(i);
}

/// Draws the cell [x, y, w, h]; `t` is the light stroke width in px.
pub fn draw(out: &mut Vec<Instance>, a: Arms, cell: [f32; 4], t: f32, color: [f32; 4]) {
    let [x, y, w, h] = cell;
    let mx = (x + w * 0.5 - t * 0.5).round();
    let my = (y + h * 0.5 - t * 0.5).round();
    if a.round {
        // Quarter arc of radius r around a center offset from the cell center, toward the open side.
        // The arc ends one stroke inside the cell on both sides, so it meets the neighbor's line.
        let r = (mx - x).min(x + w - t - mx).max(1.0);
        let sx = if a.right != W::None { 1.0 } else { -1.0 };
        let sy = if a.down != W::None { 1.0 } else { -1.0 };
        let (cx, cy) = (mx + sx * r, my + sy * r);
        let steps = (r * 1.6).ceil().max(6.0) as usize;
        for k in 0..=steps {
            let th = k as f32 / steps as f32 * std::f32::consts::FRAC_PI_2;
            bar(out, (cx - sx * r * th.cos()).round(), (cy - sy * r * th.sin()).round(), t, t, color);
        }
        // The vertical arm leaves the arc; the horizontal arm ends on the cell edge.
        let (vy0, vy1) = if sy > 0.0 { (my + r, y + h) } else { (y, my - r + t) };
        bar(out, mx, vy0, t, vy1 - vy0, color);
        let (hx0, hx1) = if sx > 0.0 { (mx + r, x + w) } else { (x, mx - r + t) };
        bar(out, hx0, my, hx1 - hx0, t, color);
        return;
    }
    // One arm: a stroke from the cell edge to the center. Heavy doubles the width; double draws two strokes.
    let arm = |out: &mut Vec<Instance>, weight: W, horizontal: bool, toward_end: bool| {
        let strokes: &[f32] = match weight {
            W::None => return,
            W::Light => &[0.0],
            W::Heavy => &[0.0],
            W::Double => &[-1.0, 1.0],
        };
        let tw = if weight == W::Heavy { (2.0 * t).round() } else { t };
        for &o in strokes {
            let off = (o * t * 1.5).round() - (tw - t) * 0.5;
            if horizontal {
                let (x0, x1) = if toward_end { (mx, x + w) } else { (x, mx + tw) };
                bar(out, x0, my + off, x1 - x0, tw, color);
            } else {
                let (y0, y1) = if toward_end { (my, y + h) } else { (y, my + tw) };
                bar(out, mx + off, y0, tw, y1 - y0, color);
            }
        }
    };
    arm(out, a.up, false, false);
    arm(out, a.down, false, true);
    arm(out, a.left, true, false);
    arm(out, a.right, true, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strokes_meet_the_cell_edges() {
        let mut out = Vec::new();
        draw(&mut out, arms('┼').unwrap(), [10.0, 20.0, 9.0, 18.0], 1.0, [1.0; 4]);
        assert_eq!(out.len(), 4);
        let top = out.iter().map(|i| i.pos[1]).fold(f32::MAX, f32::min);
        let bottom = out.iter().map(|i| i.pos[1] + i.size[1]).fold(0.0, f32::max);
        let left = out.iter().map(|i| i.pos[0]).fold(f32::MAX, f32::min);
        let right = out.iter().map(|i| i.pos[0] + i.size[0]).fold(0.0, f32::max);
        assert_eq!((top, bottom, left, right), (20.0, 38.0, 10.0, 19.0));
    }

    #[test]
    fn arc_corner_reaches_both_neighbors() {
        let mut out = Vec::new();
        // "╭": joins the cell on its right (at mid height) and the cell below (at mid width).
        draw(&mut out, arms('╭').unwrap(), [0.0, 0.0, 10.0, 20.0], 1.0, [1.0; 4]);
        let right = out.iter().map(|i| i.pos[0] + i.size[0]).fold(0.0, f32::max);
        let bottom = out.iter().map(|i| i.pos[1] + i.size[1]).fold(0.0, f32::max);
        assert_eq!((right, bottom), (10.0, 20.0));
        assert!(arms('a').is_none());
    }
}
