use unicode_width::UnicodeWidthChar;

use crate::font::{GlyphCache, STYLE_BOLD, STYLE_SMALL};
use crate::renderer::{Instance, KIND_OUTLINE};
use crate::theme::{FOREGROUND, Theme, to_linear4};
use crate::ui::{Rect, alpha, glyph_centered, inside, rect, rounded, styled_width, text, text_centered, text_width};

pub const MIN_WIDTH: f32 = 170.0;
pub const MAX_WIDTH: f32 = 480.0;

// Spacing scale in logical px. Every distance in the panel comes from these values.
pub const MARGIN: f32 = 12.0;
pub const INNER: f32 = 10.0;
pub const GAP: f32 = 6.0;
pub const SECTION: f32 = 18.0;
pub const RADIUS: f32 = 8.0;
const HANDLE: f32 = 5.0;
const LEFT_PAD: f32 = 8.0;
/// Room above the panel for the macOS window buttons, in logical px.
const TOP_INSET: f32 = if cfg!(target_os = "macos") { 24.0 } else { 0.0 };
/// Amber of a session that waits for the user. Same hue in every theme.
const BELL: [f32; 4] = [0.96, 0.70, 0.32, 1.0];

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    NewSession,
    Select(usize),
    Close(usize),
    /// Green check on a to-test row: marks it done.
    Approve(usize),
    Settings,
    Resize,
    /// An action tile above the settings button.
    Action(usize),
    /// The "+" tile: a new action.
    AddAction,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Working,
    Finished,
    Bell,
    Idle,
}

/// User triage state. Marked sessions sink below the active ones, grouped by mark.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    None,
    ToTest,
    Done,
    SetAside,
}

impl Mark {
    pub const GROUPS: [Mark; 3] = [Mark::ToTest, Mark::Done, Mark::SetAside];

    pub fn header(self) -> &'static str {
        match self {
            Mark::None => "Sessions",
            Mark::ToTest => "To test",
            Mark::Done => "Done",
            Mark::SetAside => "Set aside",
        }
    }

    /// Amber to test, green done, slate set aside. Same hues in every theme.
    pub fn color(self) -> [f32; 4] {
        match self {
            Mark::None => [0.6, 0.6, 0.6, 1.0],
            Mark::ToTest => [0.91, 0.72, 0.31, 1.0],
            Mark::Done => [0.45, 0.80, 0.42, 1.0],
            Mark::SetAside => [0.50, 0.57, 0.67, 1.0],
        }
    }

    /// Done and set-aside sessions are paused and drawn quieter.
    pub fn parks(self) -> bool {
        matches!(self, Mark::Done | Mark::SetAside)
    }
}

pub struct TabView<'a> {
    pub index: usize,
    pub title: &'a str,
    pub status: Status,
    pub mark: Mark,
    pub paused: bool,
    pub active: bool,
    pub color: [f32; 4],
    /// Highlight after a task finished in this background session, 0..1.
    pub flash: f32,
    /// Rename buffer, and whether the whole name is selected.
    pub editing: Option<(&'a str, bool)>,
    /// Sync state after the title, dimmed ("sync 40 %", "on PC-X").
    pub note: Option<&'a str>,
    pub place: Place,
    /// Second line, small and dimmed: folder, state and age. Empty: a one-line row.
    pub detail: String,
}

/// Where the conversation of a tab runs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Here,
    /// Another PC runs it: this tab shows a read-only copy.
    Elsewhere,
    /// Another PC runs it: this tab shows its screen live.
    Live,
}

pub enum Row<'a> {
    Header(Mark),
    Tab(TabView<'a>),
}

/// Panel geometry in physical px.
pub struct Layout {
    pub width: f32,
    height: f32,
    s: f32,
    margin: f32,
    /// Left edge of the rows: the margin plus the window-side pad.
    left: f32,
    inner: f32,
    /// Right space inside a session row, after its icon slot.
    tab_pad: f32,
    button: Rect,
    settings: Rect,
    /// One tile per action, then the "+" tile last.
    tiles: Vec<Rect>,
    label_y: f32,
    /// One rect per row; `Some(tab index)` for session rows, and whether the row shows the approve check.
    rows: Vec<(Option<usize>, Rect, bool)>,
    icon: f32,
    /// Scrolling session list: visible band and full content height.
    pub list_top: f32,
    pub list_bottom: f32,
    content_h: f32,
    scroll: f32,
}

impl Layout {
    /// `actions`: number of action tiles; the "+" tile comes after them.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        visible: bool,
        logical_width: f32,
        height: f32,
        s: f32,
        cell_w: f32,
        cell_h: f32,
        rows: &[Row],
        actions: usize,
        scroll: f32,
    ) -> Self {
        let width = if visible {
            (logical_width.clamp(MIN_WIDTH, MAX_WIDTH) * s).round()
        } else {
            0.0
        };
        let margin = (MARGIN * s).round();
        // More room on the window side: a maximized window loses a few px past the screen edge.
        let left = margin + (LEFT_PAD * s).round();
        let inner = (INNER * s).round();
        let gap = (GAP * s).round();
        let section = (SECTION * s).round();
        let button_h = cell_h + 2.0 * inner;
        let full_w = width - left - margin;
        let top = margin + (TOP_INSET * s).round();
        let button = [left, top, full_w, button_h];
        let settings = [left, height - margin - button_h, full_w, button_h];
        let label_y = top + button_h + section;
        let item_h = cell_h + 2.0 * inner;
        // Two-line row: title and detail, with a tighter pad.
        let item2_h = 2.0 * cell_h + 2.0 * (7.0 * s).round();
        let list_top = label_y + cell_h + gap;
        // Action tiles: a grid of two lines each (name, then program and folder), in a block that
        // ends one gap above the settings button. One column when the panel is too narrow for two.
        let (tile_h, add_h) = tile_heights(s, cell_h);
        let cols = if (full_w - gap) * 0.5 >= 13.0 * cell_w { 2 } else { 1 };
        let col_w = ((full_w - gap * (cols - 1) as f32) / cols as f32).floor();
        let mut tile_rects: Vec<Rect> = Vec::with_capacity(actions + 1);
        for k in 0..=actions {
            let (row, col) = (k / cols, k % cols);
            let y = row as f32 * (tile_h + gap);
            if k == actions && col == 0 {
                // The "+" tile alone on its row: full width, one line high.
                tile_rects.push([left, y, full_w, add_h]);
            } else {
                tile_rects.push([left + col as f32 * (col_w + gap), y, col_w, tile_h]);
            }
        }
        let block_h = tile_rects.last().map_or(0.0, |r| r[1] + r[3]);
        let tiles_top = settings[1] - gap - block_h;
        for r in &mut tile_rects {
            r[1] += tiles_top;
        }
        let list_bottom = tiles_top - section;
        let mut y = list_top - scroll;
        let mut in_group = false;
        let mut rects = Vec::with_capacity(rows.len());
        for row in rows {
            match row {
                Row::Header(_) => {
                    // A group card starts one section below the previous rows.
                    y += section - gap;
                    let h = cell_h + 2.0 * (7.0 * s).round();
                    rects.push((None, [left, y, full_w, h], false));
                    y += h;
                    in_group = true;
                }
                Row::Tab(t) => {
                    let h = if t.detail.is_empty() { item_h } else { item2_h };
                    rects.push((Some(t.index), [left, y, full_w, h], t.mark == Mark::ToTest));
                    y += h + if in_group { (2.0 * s).round() } else { gap };
                }
            }
        }
        Self {
            width,
            height,
            s,
            margin,
            left,
            inner,
            tab_pad: inner,
            button,
            settings,
            tiles: tile_rects,
            label_y,
            rows: rects,
            icon: cell_h,
            list_top,
            list_bottom,
            content_h: y + scroll - list_top,
            scroll,
        }
    }

    /// Sets the right space inside the session rows, in logical px.
    pub fn with_tab_pad(mut self, logical: f32) -> Self {
        self.tab_pad = (logical * self.s).round();
        self
    }

    pub fn max_scroll(&self) -> f32 {
        (self.content_h - (self.list_bottom - self.list_top)).max(0.0)
    }

    pub fn list_clip(&self) -> Rect {
        [0.0, self.list_top, self.width, self.list_bottom - self.list_top]
    }

    pub fn row_of(&self, tab: usize) -> Option<Rect> {
        self.rows.iter().find(|(t, _, _)| *t == Some(tab)).map(|(_, r, _)| *r)
    }

    /// Rows that overlap the list band; the GPU scissor clips the partial ones.
    fn row_visible(&self, r: Rect) -> bool {
        r[1] + r[3] > self.list_top && r[1] < self.list_bottom
    }

    /// Right slot of a row: close button on hover, status icon otherwise.
    fn icon_rect(&self, r: Rect) -> Rect {
        [
            r[0] + r[2] - self.inner * 0.6 - self.tab_pad - self.icon,
            r[1] + (r[3] - self.icon) * 0.5,
            self.icon,
            self.icon,
        ]
    }

    /// Second slot, just left of the icon slot (close and spinner on to-test rows).
    fn side_rect(&self, r: Rect) -> Rect {
        let icon = self.icon_rect(r);
        [icon[0] - icon[2] - (4.0 * self.s).round(), icon[1], icon[2], icon[3]]
    }

    pub fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        if self.width <= 0.0 {
            return None;
        }
        if (x - self.width).abs() <= HANDLE * self.s {
            return Some(Hit::Resize);
        }
        if x >= self.width {
            return None;
        }
        if inside(self.button, x, y) {
            return Some(Hit::NewSession);
        }
        if inside(self.settings, x, y) {
            return Some(Hit::Settings);
        }
        if let Some(i) = self.tiles.iter().position(|r| inside(*r, x, y)) {
            return Some(if i + 1 == self.tiles.len() { Hit::AddAction } else { Hit::Action(i) });
        }
        if y < self.list_top || y >= self.list_bottom {
            return None;
        }
        self.rows
            .iter()
            .filter(|(_, r, _)| self.row_visible(*r))
            .find_map(|(tab, r, approvable)| {
                let tab = (*tab)?;
                inside(*r, x, y).then(|| {
                    // To-test rows keep the approve check in the right slot; close moves one slot left.
                    let close = if *approvable { self.side_rect(*r) } else { self.icon_rect(*r) };
                    if *approvable && inside(self.icon_rect(*r), x, y) {
                        Hit::Approve(tab)
                    } else if inside(close, x, y) {
                        Hit::Close(tab)
                    } else {
                        Hit::Select(tab)
                    }
                })
            })
    }
}

pub struct DrawState {
    pub hover: Option<Hit>,
    pub resizing: bool,
    pub settings_open: bool,
    pub accent: [f32; 4],
    pub time: f32,
    /// The action just launched: its tile shows a spinner for a moment.
    pub launched: Option<usize>,
}

/// One action tile: name on the first line, `meta` (program and folder) dimmed below.
pub struct ActionTile<'a> {
    pub name: &'a str,
    pub meta: String,
    pub color: [f32; 4],
}

/// Action tile height and "+" tile height: one line each.
fn tile_heights(s: f32, cell_h: f32) -> (f32, f32) {
    let pad = (7.0 * s).round();
    (cell_h + 2.0 * pad, cell_h + 2.0 * (5.0 * s).round())
}

/// A full-width button: label on the left, shortcut hint on the right.
#[allow(clippy::too_many_arguments)]
fn button(out: &mut Vec<Instance>, glyphs: &mut GlyphCache, l: &Layout, r: Rect, label: &str, hint: &str, fill: [f32; 4], fg: [f32; 4]) {
    let (cw, ch) = (glyphs.cell_w, glyphs.cell_h);
    out.push(rounded(r, (RADIUS * l.s).round(), fill));
    let ty = r[1] + ((r[3] - ch) * 0.5).round();
    let hint_w = text_width(glyphs, hint);
    let label_room = r[2] - 2.0 * l.inner - hint_w - cw;
    text(out, glyphs, r[0] + l.inner, ty, label, fg, label_room, STYLE_BOLD);
    if label_room > 6.0 * cw {
        text(out, glyphs, r[0] + r[2] - l.inner - hint_w, ty, hint, alpha(fg, 0.40), hint_w, 0);
    }
}

/// Finished row: full fill that breathes slowly (shader kind 4).
fn breathing_fill(out: &mut Vec<Instance>, r: Rect, radius: f32, color: [f32; 4], phase: f32) {
    out.push(Instance {
        pos: [r[0], r[1]],
        size: [r[2], r[3]],
        uv: [r[2] * 0.5, r[3] * 0.5, radius, phase],
        color,
        kind: KIND_OUTLINE,
        _pad: [0; 3],
    });
}

/// Eight dots on a circle; the bright dot runs around it.
fn spinner(out: &mut Vec<Instance>, c: Rect, dot: f32, color: [f32; 4], time: f32) {
    let (cx, cy, radius) = (c[0] + c[2] * 0.5, c[1] + c[3] * 0.5, c[2] * 0.32);
    let head = (time * 10.0) % 8.0;
    for i in 0..8 {
        let a = i as f32 / 8.0 * std::f32::consts::TAU;
        let lag = (head - i as f32).rem_euclid(8.0);
        let k = 1.0 - lag / 8.0;
        let (x, y) = (cx + radius * a.cos(), cy + radius * a.sin());
        out.push(rounded(
            [x - dot, y - dot, 2.0 * dot, 2.0 * dot],
            dot,
            alpha(color, color[3] * (0.15 + 0.85 * k * k)),
        ));
    }
}

/// Two rounded bars: the session process is frozen.
fn pause_icon(out: &mut Vec<Instance>, c: Rect, s: f32, color: [f32; 4]) {
    let bar_w = (2.5 * s).round().max(2.0);
    let bar_h = (c[3] * 0.5).round();
    let gap = (3.0 * s).round();
    let x0 = c[0] + ((c[2] - 2.0 * bar_w - gap) * 0.5).round();
    let y0 = c[1] + ((c[3] - bar_h) * 0.5).round();
    for x in [x0, x0 + bar_w + gap] {
        out.push(rounded([x, y0, bar_w, bar_h], bar_w * 0.5, color));
    }
}

/// Where another PC runs the conversation: a screen for a read-only copy, a red dot for the live view.
fn place_icon(out: &mut Vec<Instance>, c: Rect, place: Place, s: f32, color: [f32; 4]) {
    let (cx, cy) = (c[0] + c[2] * 0.5, c[1] + c[3] * 0.5);
    match place {
        Place::Here => {}
        Place::Elsewhere => {
            let t = s.max(1.0).round();
            let w = (c[2] * 0.7).round();
            let h = (w * 0.62).round();
            let (x, y) = ((cx - w * 0.5).round(), (cy - h * 0.5 - 1.5 * s).round());
            for r in [[x, y, w, t], [x, y + h - t, w, t], [x, y, t, h], [x + w - t, y, t, h]] {
                out.push(rect(r, color));
            }
            let stand = (2.0 * s).round();
            let foot = (w * 0.45).round();
            out.push(rect([(cx - t * 0.5).round(), y + h, t, stand], color));
            out.push(rect([(cx - foot * 0.5).round(), y + h + stand, foot, t], color));
        }
        Place::Live => {
            let live = [0.93, 0.33, 0.33, 1.0];
            let d = (3.0 * s).round();
            let ring = d + (3.0 * s).round();
            out.push(rounded([cx - ring, cy - ring, 2.0 * ring, 2.0 * ring], ring, alpha(live, 0.25)));
            out.push(rounded([cx - d, cy - d, 2.0 * d, 2.0 * d], d, live));
        }
    }
}

/// Mark badge centered on (cx, cy): check for done, ring for to test, dash for set aside.
pub(crate) fn mark_icon(
    out: &mut Vec<Instance>,
    glyphs: &mut GlyphCache,
    mark: Mark,
    cx: f32,
    cy: f32,
    size: f32,
    s: f32,
    panel: [f32; 4],
    fade: f32,
) {
    let c = mark.color();
    let r = (size * 0.5).round();
    let disc = [cx - r, cy - r, 2.0 * r, 2.0 * r];
    match mark {
        Mark::Done => {
            out.push(rounded(disc, r, alpha(c, 0.22 * fade)));
            glyph_centered(out, glyphs, disc, '✓', alpha(c, fade), STYLE_BOLD);
        }
        Mark::ToTest => {
            let ring = (1.5 * s).round().max(1.0);
            out.push(rounded(disc, r, alpha(c, 0.9 * fade)));
            out.push(rounded(
                [disc[0] + ring, disc[1] + ring, disc[2] - 2.0 * ring, disc[3] - 2.0 * ring],
                r - ring,
                panel,
            ));
            let dot = (r * 0.35).round().max(1.0);
            out.push(rounded([cx - dot, cy - dot, 2.0 * dot, 2.0 * dot], dot, alpha(c, 0.9 * fade)));
        }
        Mark::SetAside => {
            out.push(rounded(disc, r, alpha(c, 0.22 * fade)));
            let bar_h = (2.0 * s).round().max(1.0);
            out.push(rounded([cx - r * 0.5, cy - bar_h * 0.5, r, bar_h], bar_h * 0.5, alpha(c, fade)));
        }
        Mark::None => {}
    }
}

/// Keeps the end of `s` visible when it is wider than `max_w` (text field scrolling).
fn tail(glyphs: &GlyphCache, s: &str, max_w: f32) -> String {
    let mut w = 0.0;
    let mut chars: Vec<char> = Vec::new();
    for c in s.chars().rev() {
        w += c.width().unwrap_or(0) as f32 * glyphs.cell_w;
        if w > max_w {
            break;
        }
        chars.push(c);
    }
    chars.into_iter().rev().collect()
}

/// Returns the instance range of the scrolling list, to draw under the list scissor.
pub fn draw(
    out: &mut Vec<Instance>,
    glyphs: &mut GlyphCache,
    theme: &Theme,
    l: &Layout,
    rows: &[Row],
    actions: &[ActionTile],
    d: &DrawState,
) -> (usize, usize) {
    if l.width <= 0.0 {
        return (0, 0);
    }
    let s = l.s;
    let fg = to_linear4(theme.colors[FOREGROUND], 1.0);
    let panel = to_linear4(theme.panel, 1.0);
    let (cw, ch) = (glyphs.cell_w, glyphs.cell_h);
    let radius = (RADIUS * s).round();

    // Glass panel over the animated backdrop, plus the resize edge.
    out.push(rect([0.0, 0.0, l.width, l.height], to_linear4(theme.panel, 0.62)));
    let edge_hot = d.resizing || d.hover == Some(Hit::Resize);
    let edge_w = if edge_hot { (2.0 * s).round() } else { s.max(1.0).round() };
    out.push(rect(
        [l.width - edge_w, 0.0, edge_w, l.height],
        alpha(d.accent, if edge_hot { 0.75 } else { 0.18 }),
    ));

    let hot = d.hover == Some(Hit::NewSession);
    button(
        out,
        glyphs,
        l,
        l.button,
        "+ New session",
        "^T",
        alpha(d.accent, if hot { 0.32 } else { 0.18 }),
        fg,
    );
    text(
        out,
        glyphs,
        l.left + l.inner,
        l.label_y,
        Mark::None.header(),
        alpha(fg, 0.40),
        l.width - l.left - l.margin - 2.0 * l.inner,
        STYLE_SMALL,
    );

    let list_start = out.len();
    for (row, (_, r, _)) in rows.iter().zip(&l.rows) {
        let r = *r;
        if !l.row_visible(r) {
            continue;
        }
        let tab = match row {
            Row::Header(mark) => {
                // Group title: small, plain, left-aligned like "Sessions".
                let ty = r[1] + ((r[3] - ch) * 0.5).round();
                let lx = l.left + l.inner;
                text(
                    out,
                    glyphs,
                    lx,
                    ty,
                    mark.header(),
                    alpha(mark.color(), 0.85),
                    r[0] + r[2] - l.inner - lx,
                    STYLE_SMALL,
                );
                continue;
            }
            Row::Tab(tab) => tab,
        };
        let i = tab.index;
        let hovered = matches!(d.hover, Some(Hit::Select(j) | Hit::Close(j) | Hit::Approve(j)) if j == i);
        let quiet: f32 = if tab.mark.parks() && !tab.active { 0.55 } else { 1.0 };
        let finished = matches!(tab.status, Status::Finished | Status::Bell);
        let bell = tab.status == Status::Bell;

        if tab.active {
            out.push(rounded(r, radius, alpha(tab.color, 0.16)));
        } else if hovered {
            out.push(rounded(r, radius, alpha(fg, 0.06)));
        }
        if finished && !tab.active {
            breathing_fill(out, r, radius, if bell { BELL } else { tab.color }, i as f32 * 1.7);
        }
        if tab.flash > 0.005 {
            out.push(rounded(r, radius, alpha(tab.color, 0.5 * tab.flash)));
        }

        let two_lines = !tab.detail.is_empty();
        let line = if two_lines { r[1] + (7.0 * s).round() } else { r[1] + ((r[3] - ch) * 0.5).round() };
        let lead_x;
        if tab.mark == Mark::None {
            // Session color stripe and status dot.
            let stripe_w = (3.0 * s).round();
            let stripe_inset = (r[3] * 0.22).round();
            let stripe_a = if tab.active { 1.0 } else { 0.45 };
            out.push(rounded(
                [r[0], r[1] + stripe_inset, stripe_w, r[3] - 2.0 * stripe_inset],
                stripe_w * 0.5,
                alpha(tab.color, stripe_a),
            ));
            // State icon on the title line: spinner, amber "!", star, pause bars or a quiet dot.
            let size = (ch * 0.8).round();
            let c = [r[0] + l.inner + stripe_w, line + ((ch - size) * 0.5).round(), size, size];
            match tab.status {
                Status::Working => spinner(out, c, (1.4 * s).max(1.0), tab.color, d.time),
                Status::Bell => {
                    out.push(rounded(c, size * 0.5, BELL));
                    glyph_centered(out, glyphs, c, '!', panel, STYLE_BOLD);
                }
                _ if tab.paused => pause_icon(out, c, s, alpha(tab.color, 0.7)),
                Status::Finished => glyph_centered(out, glyphs, c, '✦', alpha(tab.color, 0.9), 0),
                Status::Idle => {
                    let dot = (3.0 * s).round();
                    let (cx, cy) = (c[0] + size * 0.5, c[1] + size * 0.5);
                    out.push(rounded([cx - dot, cy - dot, 2.0 * dot, 2.0 * dot], dot, alpha(fg, 0.30)));
                }
            }
            lead_x = c[0] + size;
        } else {
            let size = (ch * 0.8).round();
            let cx = r[0] + l.inner + size * 0.5;
            mark_icon(out, glyphs, tab.mark, cx, line + ch * 0.5, size, s, panel, quiet.max(0.75));
            lead_x = cx + size * 0.5;
        }

        let text_x = lead_x + (8.0 * s).round();
        let icon = l.icon_rect(r);
        // The title and the rename field never run under the right icon slot.
        let to_test = tab.mark == Mark::ToTest;
        // To-test rows: approve check in the right slot, close and spinner one slot left.
        let side = if to_test { l.side_rect(r) } else { icon };
        let right = side[0] - (6.0 * s).round();

        if let Some((buffer, selected)) = tab.editing {
            let pad = (4.0 * s).round();
            let field = [text_x - pad, line - (3.0 * s).round(), right - text_x + pad, ch + (6.0 * s).round()];
            let ring = s.max(1.0).round();
            out.push(rounded(
                [field[0] - ring, field[1] - ring, field[2] + 2.0 * ring, field[3] + 2.0 * ring],
                (5.0 * s).round() + ring,
                alpha(tab.color, 0.8),
            ));
            out.push(rounded(field, (5.0 * s).round(), panel));
            let shown = tail(glyphs, buffer, field[2] - 2.0 * pad - cw);
            if selected && !shown.is_empty() {
                let w = text_width(glyphs, &shown);
                out.push(rounded(
                    [text_x - (2.0 * s).round(), line, w + (4.0 * s).round(), ch],
                    (3.0 * s).round(),
                    alpha(tab.color, 0.40),
                ));
            }
            let end = text(out, glyphs, text_x, line, &shown, fg, field[2], 0);
            if !selected && (d.time * 2.0).fract() < 0.6 {
                out.push(rect(
                    [end, line + (2.0 * s).round(), (2.0 * s).round(), ch - (4.0 * s).round()],
                    tab.color,
                ));
            }
            continue;
        }

        let title_color = if tab.active { fg } else { alpha(fg, 0.78 * quiet) };
        let note_w = tab.note.map_or(0.0, |n| text_width(glyphs, n) + (6.0 * s).round());
        let title_room = (right - text_x - note_w).max((right - text_x) * 0.4);
        let end = text(out, glyphs, text_x, line, tab.title, title_color, title_room, 0);
        if let Some(note) = tab.note {
            let x = end + (6.0 * s).round();
            if x < right {
                text(out, glyphs, x, line, note, alpha(fg, 0.4 * quiet), right - x, 0);
            }
        }
        if two_lines {
            let color = if bell { alpha(BELL, 0.95) } else { alpha(fg, 0.5 * quiet) };
            text(out, glyphs, text_x, line + ch, &tab.detail, color, right - text_x, STYLE_SMALL);
        }

        if to_test {
            let hot = d.hover == Some(Hit::Approve(i));
            let done = Mark::Done.color();
            out.push(rounded(icon, (5.0 * s).round(), alpha(done, if hot { 0.30 } else { 0.14 })));
            glyph_centered(out, glyphs, icon, '✓', alpha(done, if hot { 1.0 } else { 0.85 }), STYLE_BOLD);
        }

        if hovered {
            let close_hot = d.hover == Some(Hit::Close(i));
            if close_hot {
                out.push(rounded(side, (5.0 * s).round(), alpha(fg, 0.10)));
            }
            glyph_centered(out, glyphs, side, '×', if close_hot { fg } else { alpha(fg, 0.5) }, 0);
        } else if tab.place != Place::Here {
            place_icon(out, side, tab.place, s, alpha(fg, 0.6 * quiet));
        } else if tab.mark == Mark::None {
            // Unmarked rows show their state on the left.
        } else if tab.status == Status::Working {
            spinner(out, side, (1.4 * s).max(1.0), tab.color, d.time);
        } else if tab.paused {
            pause_icon(out, side, s, alpha(tab.color, 0.7));
        } else if finished && !tab.active {
            glyph_centered(out, glyphs, side, '✦', alpha(tab.color, 0.9), 0);
        }
    }

    let list_end = out.len();

    // Discreet scrollbar, only when the list overflows.
    let max = l.max_scroll();
    if max > 0.5 {
        let track = l.list_bottom - l.list_top;
        let thumb_h = (track * track / (track + max)).max(24.0 * s);
        let thumb_y = l.list_top + (track - thumb_h) * (l.scroll / max).clamp(0.0, 1.0);
        let w = (3.0 * s).round().max(2.0);
        out.push(rounded(
            [l.width - w - (3.0 * s).round(), thumb_y, w, thumb_h],
            w * 0.5,
            alpha(fg, 0.18),
        ));
    }

    // Action tiles, one line: color stripe, name, program and folder when they fit, then the
    // Ctrl+Shift+N shortcut on the right, or a spinner just after a launch.
    for (i, r) in l.tiles.iter().enumerate() {
        let r = *r;
        let Some(a) = actions.get(i) else {
            let hot = d.hover == Some(Hit::AddAction);
            out.push(rounded(r, radius, alpha(fg, if hot { 0.10 } else { 0.04 })));
            let label = "+ Action";
            let w = text_width(glyphs, label);
            let ty = r[1] + ((r[3] - ch) * 0.5).round();
            text(out, glyphs, r[0] + ((r[2] - w) * 0.5).round(), ty, label, alpha(fg, if hot { 0.9 } else { 0.5 }), r[2], 0);
            continue;
        };
        let hot = d.hover == Some(Hit::Action(i));
        out.push(rounded(r, radius, if hot { alpha(a.color, 0.16) } else { alpha(fg, 0.045) }));
        let stripe_w = (3.0 * s).round();
        let inset = (8.0 * s).round();
        out.push(rounded([r[0], r[1] + inset, stripe_w, r[3] - 2.0 * inset], stripe_w * 0.5, a.color));

        let pad = (7.0 * s).round();
        let x = r[0] + stripe_w + (9.0 * s).round();
        let ty = r[1] + ((r[3] - ch) * 0.5).round();
        let key = if i < 9 { format!("^⇧{}", i + 1) } else { String::new() };
        let key_w = if key.is_empty() { ch } else { styled_width(glyphs, &key, STYLE_SMALL) + 2.0 * (4.0 * s).round() };
        let badge = [r[0] + r[2] - pad - key_w, ty, key_w, ch];
        let name_room = badge[0] - (6.0 * s).round() - x;
        let end = text(out, glyphs, x, ty, a.name, fg, name_room, 0);
        let meta_x = end + (8.0 * s).round();
        let meta_w = styled_width(glyphs, &a.meta, STYLE_SMALL);
        if meta_x + meta_w <= badge[0] - (6.0 * s).round() {
            text(out, glyphs, meta_x, ty, &a.meta, alpha(fg, if hot { 0.6 } else { 0.4 }), meta_w + cw, STYLE_SMALL);
        }
        if d.launched == Some(i) {
            spinner(out, [badge[0] + badge[2] - ch, ty, ch, ch], (1.4 * s).max(1.0), a.color, d.time);
        } else if !key.is_empty() {
            out.push(rounded(badge, (4.0 * s).round(), alpha(fg, if hot { 0.12 } else { 0.07 })));
            text_centered(out, glyphs, badge, ty, &key, alpha(fg, if hot { 0.75 } else { 0.5 }), STYLE_SMALL);
        }
    }

    let hot = d.hover == Some(Hit::Settings) || d.settings_open;
    button(
        out,
        glyphs,
        l,
        l.settings,
        "⚙ Settings",
        "",
        alpha(fg, if hot { 0.12 } else { 0.06 }),
        fg,
    );
    (list_start, list_end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn overlap(a: Rect, b: Rect) -> bool {
        a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3]
    }

    #[test]
    fn action_tiles_form_a_grid_above_settings() {
        let (s, cw, ch) = (1.0, 8.0, 16.0);
        // Wide panel, three actions: two columns, the "+" tile takes the free slot.
        let l = Layout::new(true, 320.0, 800.0, s, cw, ch, &[], 3, 0.0);
        assert_eq!(l.tiles.len(), 4);
        assert_eq!(l.tiles[0][1], l.tiles[1][1]);
        assert!(l.tiles[1][0] > l.tiles[0][0]);
        assert_eq!(l.tiles[3][1], l.tiles[2][1]);
        assert_eq!(l.tiles[3][2], l.tiles[2][2]);
        // Two actions: the "+" tile is alone on its row, full width and lower.
        let l2 = Layout::new(true, 320.0, 800.0, s, cw, ch, &[], 2, 0.0);
        let add = l2.tiles[2];
        assert_eq!(add[2], l2.settings[2]);
        assert!(add[3] < l2.tiles[0][3]);
        // Narrow panel: one column.
        let l3 = Layout::new(true, MIN_WIDTH, 800.0, s, cw, ch, &[], 3, 0.0);
        assert!(l3.tiles.windows(2).all(|w| w[1][1] > w[0][1]));
        for l in [&l, &l2, &l3] {
            for (i, a) in l.tiles.iter().enumerate() {
                assert!(a[1] + a[3] < l.settings[1], "tile over the settings button");
                assert!(a[1] > l.list_bottom, "tile over the session list");
                assert!(l.tiles[i + 1..].iter().all(|b| !overlap(*a, *b)));
            }
            assert_eq!(l.hit(l.tiles[0][0] + 2.0, l.tiles[0][1] + 2.0).map(|h| h == Hit::Action(0)), Some(true));
            let last = *l.tiles.last().unwrap();
            assert_eq!(l.hit(last[0] + 2.0, last[1] + 2.0).map(|h| h == Hit::AddAction), Some(true));
        }
        // No action: only the "+" tile.
        assert_eq!(Layout::new(true, 320.0, 800.0, s, cw, ch, &[], 0, 0.0).tiles.len(), 1);
    }
}
