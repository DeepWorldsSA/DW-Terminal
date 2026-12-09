use crate::font::{GlyphCache, STYLE_BOLD, STYLE_SMALL};
use crate::renderer::Instance;
use crate::sidebar::{GAP, INNER, MARGIN, RADIUS, SECTION};
use crate::theme::{BACKGROUND, FOREGROUND, Theme, to_linear4};
use crate::ui::{Rect, alpha, inside, rect, rounded, text, text_centered};

/// Width of one column of the card, in logical px.
const COLUMN_WIDTH: f32 = 400.0;
const PAD: f32 = 20.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Theme(usize),
    FontMinus,
    FontPlus,
    Animate,
    SmoothScroll,
    ColorFade,
    ClearType,
    Sound,
    SoundWaitAll,
    SoundFocused,
    AutoUpdate,
    Usage,
    TypeGlow,
    EraseFade,
    TypeWhite,
    TypeColor,
    ConversationGap,
    TabPad,
    Viewer,
    RemoteControl,
    SoundFile,
    SoundReset,
    Folder,
    Sync,
    /// Edit the action at this index.
    Action(usize),
    NewAction,
    Close,
    Card,
    Outside,
}

/// Card geometry in physical px, centered in the window.
pub struct Layout {
    s: f32,
    inner: f32,
    pub card: Rect,
    title_y: f32,
    close: Rect,
    /// Section labels: x, y, text.
    labels: Vec<(f32, f32, &'static str)>,
    /// Width of one column, for the labels.
    col_w: f32,
    themes: Vec<Rect>,
    minus: Rect,
    value: Rect,
    plus: Rect,
    folder: Rect,
    sync: Rect,
    /// One row per action, then the "New action" row.
    actions: Vec<Rect>,
    new_action: Rect,
    animate: Rect,
    smooth: Rect,
    color_fade: Rect,
    cleartype: Rect,
    sound: Rect,
    sound_all: Rect,
    sound_focus: Rect,
    sound_file: Rect,
    sound_reset: Rect,
    usage: Rect,
    type_glow: Rect,
    erase_fade: Rect,
    type_white: Rect,
    type_color: Rect,
    conversation_gap: Rect,
    tab_pad: Rect,
    viewer: Rect,
    remote_control: Rect,
    auto_update: Rect,
    footer_y: f32,
    /// Scroll offset in px and its maximum: the card is never taller than the window.
    pub scroll: f32,
    pub max_scroll: f32,
}

/// Sections in reading order; the columns take them in this order.
const SECTIONS: [&str; 9] = ["Theme", "Font size", "Claude folder", "Sync conversations", "Actions", "Appearance", "Sound", "Typing", "General"];

impl Layout {
    #[allow(clippy::too_many_arguments)]
    pub fn new(w: f32, h: f32, s: f32, cell_w: f32, cell_h: f32, theme_count: usize, action_count: usize, scroll: f32) -> Self {
        let margin = (MARGIN * s).round();
        let pad = (PAD * s).round();
        let inner = (INNER * s).round();
        let gap = (GAP * s).round();
        let section = (SECTION * s).round();
        let col_gap = (28.0 * s).round();
        let row_h = 2.0 * cell_h + 2.0 * (8.0 * s).round();
        let control_h = cell_h + 2.0 * (8.0 * s).round();
        // As many columns of COLUMN_WIDTH as the window holds, up to three; one narrower column below that.
        // Wide enough for the longest toggle label (40 cells) and its switch at any font size.
        let col_target = (COLUMN_WIDTH * s).max(48.0 * cell_w + 2.0 * inner).round();
        let room = w - 2.0 * margin - 2.0 * pad;
        let ncol = (((room + col_gap) / (col_target + col_gap)).floor() as usize).clamp(1, 3);
        let col_w = if ncol == 1 { col_target.min(room).max(cell_h * 8.0) } else { col_target };
        let card_w = (ncol as f32 * col_w + (ncol - 1) as f32 * col_gap + 2.0 * pad).round();

        let rows = |k: usize| k as f32 * control_h + k.saturating_sub(1) as f32 * gap;
        let heights = [
            theme_count as f32 * (row_h + gap) - gap,
            control_h,
            control_h,
            control_h,
            rows(action_count + 1),
            rows(6),
            rows(4),
            rows(4),
            rows(3),
        ];
        let block = |i: usize| cell_h + gap + heights[i];
        // Columns of about equal height, sections kept in order.
        let total: f32 = (0..SECTIONS.len()).map(|i| block(i) + section).sum::<f32>() - section;
        let target = total / ncol as f32;
        let mut col_of = [0usize; SECTIONS.len()];
        let (mut col, mut acc) = (0usize, 0.0f32);
        for (i, c) in col_of.iter_mut().enumerate() {
            if acc > 0.0 && acc + block(i) * 0.5 > target && col + 1 < ncol {
                col += 1;
                acc = 0.0;
            }
            *c = col;
            acc += block(i) + section;
        }

        let title_y = pad;
        let top = pad + cell_h + section;
        let mut ys = vec![top; ncol];
        let mut labels = Vec::with_capacity(SECTIONS.len());
        let zero = [0.0; 4];
        let mut themes = Vec::with_capacity(theme_count);
        let (mut minus, mut value, mut plus, mut folder, mut sync) = (zero, zero, zero, zero, zero);
        let mut actions = Vec::with_capacity(action_count);
        let mut new_action = zero;
        let mut toggles = [zero; 18];
        for (i, &c) in col_of.iter().enumerate() {
            let x = pad + c as f32 * (col_w + col_gap);
            let mut y = ys[c];
            labels.push((x, y, SECTIONS[i]));
            y += cell_h + gap;
            let line = |y: &mut f32| {
                let r = [x, *y, col_w, control_h];
                *y += control_h + gap;
                r
            };
            match i {
                0 => {
                    for _ in 0..theme_count {
                        themes.push([x, y, col_w, row_h]);
                        y += row_h + gap;
                    }
                }
                1 => {
                    let button_w = (control_h * 1.4).round();
                    minus = [x, y, button_w, control_h];
                    value = [x + button_w + gap, y, (cell_h * 4.0).round(), control_h];
                    plus = [value[0] + value[2] + gap, y, button_w, control_h];
                    y += control_h + gap;
                }
                2 => folder = line(&mut y),
                3 => sync = line(&mut y),
                4 => {
                    for _ in 0..action_count {
                        actions.push(line(&mut y));
                    }
                    new_action = line(&mut y);
                }
                _ => {
                    let first = match i {
                        5 => 0,
                        6 => 6,
                        7 => 10,
                        _ => 14,
                    };
                    let count = match i {
                        5 => 6,
                        _ => 4,
                    };
                    for t in &mut toggles[first..first + count] {
                        *t = line(&mut y);
                    }
                }
            }
            ys[c] = y - gap + section;
        }
        let [animate, smooth, color_fade, cleartype, conversation_gap, tab_pad, sound, sound_all, sound_focus, sound_file, type_glow, erase_fade, type_white, type_color, usage, viewer, remote_control, auto_update] = toggles;
        let sound_reset = [sound_file[0] + sound_file[2] - control_h, sound_file[1], control_h, control_h];
        let footer_y = ys.iter().copied().fold(top, f32::max);
        let full_h = footer_y + cell_h + pad;

        let card_h = full_h.min(h - 2.0 * margin).max(cell_h * 4.0);
        let max_scroll = (full_h - card_h).max(0.0);
        let scroll = scroll.clamp(0.0, max_scroll).round();
        let ox = ((w - card_w) * 0.5).round();
        let card_y = ((h - card_h) * 0.5).round().max(margin);
        // Content moves up by the scroll offset; the card stays in place.
        let oy = card_y - scroll;
        let shift = |r: Rect| [r[0] + ox, r[1] + oy, r[2], r[3]];
        Self {
            s,
            inner,
            card: [ox, card_y, card_w, card_h],
            title_y: title_y + oy,
            close: [ox + card_w - pad - cell_h, oy + title_y, cell_h, cell_h],
            labels: labels.into_iter().map(|(x, y, t)| (x + ox, y + oy, t)).collect(),
            col_w,
            themes: themes.into_iter().map(shift).collect(),
            minus: shift(minus),
            value: shift(value),
            plus: shift(plus),
            folder: shift(folder),
            sync: shift(sync),
            actions: actions.into_iter().map(shift).collect(),
            new_action: shift(new_action),
            animate: shift(animate),
            smooth: shift(smooth),
            color_fade: shift(color_fade),
            cleartype: shift(cleartype),
            sound: shift(sound),
            sound_all: shift(sound_all),
            sound_focus: shift(sound_focus),
            sound_file: shift(sound_file),
            sound_reset: shift(sound_reset),
            usage: shift(usage),
            type_glow: shift(type_glow),
            erase_fade: shift(erase_fade),
            type_white: shift(type_white),
            type_color: shift(type_color),
            conversation_gap: shift(conversation_gap),
            tab_pad: shift(tab_pad),
            viewer: shift(viewer),
            remote_control: shift(remote_control),
            auto_update: shift(auto_update),
            footer_y: footer_y + oy,
            scroll,
            max_scroll,
        }
    }

    /// Every control rect, for the layout tests.
    #[cfg(test)]
    fn controls(&self) -> Vec<Rect> {
        let mut v = self.themes.clone();
        v.extend(self.actions.iter().copied());
        v.extend([
            self.minus, self.value, self.plus, self.folder, self.sync, self.new_action, self.animate, self.smooth, self.color_fade,
            self.cleartype, self.sound, self.sound_all, self.sound_focus, self.sound_file, self.usage, self.type_glow, self.erase_fade,
            self.type_white, self.type_color, self.conversation_gap, self.tab_pad, self.viewer, self.remote_control,
            self.auto_update,
        ]);
        v
    }

    pub fn hit(&self, x: f32, y: f32) -> Hit {
        if !inside(self.card, x, y) {
            return Hit::Outside;
        }
        if y < self.card[1] + (PAD * self.s * 0.5) || y > self.card[1] + self.card[3] - (PAD * self.s * 0.5) {
            return Hit::Card;
        }
        if inside(self.close, x, y) {
            return Hit::Close;
        }
        if let Some(i) = self.themes.iter().position(|r| inside(*r, x, y)) {
            return Hit::Theme(i);
        }
        if inside(self.minus, x, y) {
            return Hit::FontMinus;
        }
        if inside(self.plus, x, y) {
            return Hit::FontPlus;
        }
        if inside(self.animate, x, y) {
            return Hit::Animate;
        }
        if inside(self.color_fade, x, y) {
            return Hit::ColorFade;
        }
        if inside(self.smooth, x, y) {
            return Hit::SmoothScroll;
        }
        if inside(self.sound, x, y) {
            return Hit::Sound;
        }
        if inside(self.sound_all, x, y) {
            return Hit::SoundWaitAll;
        }
        if inside(self.sound_focus, x, y) {
            return Hit::SoundFocused;
        }
        if inside(self.sound_reset, x, y) {
            return Hit::SoundReset;
        }
        if inside(self.sound_file, x, y) {
            return Hit::SoundFile;
        }
        if inside(self.usage, x, y) {
            return Hit::Usage;
        }
        if inside(self.type_glow, x, y) {
            return Hit::TypeGlow;
        }
        if inside(self.erase_fade, x, y) {
            return Hit::EraseFade;
        }
        if inside(self.type_white, x, y) {
            return Hit::TypeWhite;
        }
        if inside(self.type_color, x, y) {
            return Hit::TypeColor;
        }
        if inside(self.conversation_gap, x, y) {
            return Hit::ConversationGap;
        }
        if inside(self.tab_pad, x, y) {
            return Hit::TabPad;
        }
        if inside(self.viewer, x, y) {
            return Hit::Viewer;
        }
        if inside(self.remote_control, x, y) {
            return Hit::RemoteControl;
        }
        if inside(self.auto_update, x, y) {
            return Hit::AutoUpdate;
        }
        if inside(self.cleartype, x, y) {
            return Hit::ClearType;
        }
        if inside(self.folder, x, y) {
            return Hit::Folder;
        }
        if inside(self.sync, x, y) {
            return Hit::Sync;
        }
        if let Some(i) = self.actions.iter().position(|r| inside(*r, x, y)) {
            return Hit::Action(i);
        }
        if inside(self.new_action, x, y) {
            return Hit::NewAction;
        }
        Hit::Card
    }

    /// Slider track of a row: its right part.
    fn track(&self, a: Rect) -> Rect {
        let h = (4.0 * self.s).round().max(3.0);
        let w = (a[2] * 0.4).round();
        [a[0] + a[2] - self.inner - w, a[1] + ((a[3] - h) * 0.5).round(), w, h]
    }

    /// Value under the mouse x of the slider `hit`, 0 to 1.
    pub fn slider_at(&self, hit: Hit, x: f32) -> f32 {
        let a = match hit {
            Hit::ConversationGap => self.conversation_gap,
            Hit::TabPad => self.tab_pad,
            _ => self.type_color,
        };
        let t = self.track(a);
        ((x - t[0]) / t[2]).clamp(0.0, 1.0)
    }

    fn pad_x(&self) -> f32 {
        self.themes.first().map_or(self.card[0], |r| r[0])
    }
}

pub struct View {
    pub theme: usize,
    pub font_pt: f32,
    pub animate: bool,
    pub smooth_scroll: bool,
    pub color_fade: bool,
    pub cleartype: bool,
    pub sound: bool,
    pub sound_wait_all: bool,
    pub sound_focused: bool,
    pub auto_update: bool,
    pub usage: bool,
    pub type_glow: bool,
    pub erase_fade: bool,
    pub type_white: bool,
    pub viewer: bool,
    pub remote_control: bool,
    /// Strength of the typing effects, 0 to 1.
    pub type_color: f32,
    /// Conversation gap and tab pad, in logical px.
    pub conversation_gap: f32,
    pub tab_pad: f32,
    /// Chosen completion sound; None = the default chime.
    pub sound_file: Option<String>,
    pub folder: String,
    /// Signed-in sync account ("user@host"), empty when signed out.
    pub sync: String,
    /// Name, color and a short summary of each action.
    pub actions: Vec<(String, [f32; 4], String)>,
    pub hover: Option<Hit>,
    pub accent: [f32; 4],
}

/// Returns the instance range of the scrolling content, to clip to the card.
pub fn draw(out: &mut Vec<Instance>, glyphs: &mut GlyphCache, themes: &[Theme], l: &Layout, screen: [f32; 2], v: &View) -> (usize, usize) {
    let s = l.s;
    let current = &themes[v.theme];
    let fg = to_linear4(current.colors[FOREGROUND], 1.0);
    let dim = alpha(fg, 0.45);
    let (cw, ch) = (glyphs.cell_w, glyphs.cell_h);
    let radius = (RADIUS * s).round();
    let hot = |h: Hit| v.hover == Some(h);
    let label_w = l.col_w;

    // Dim the whole window, then a card with a thin ring.
    out.push(rect([0.0, 0.0, screen[0], screen[1]], [0.0, 0.0, 0.0, 0.45]));
    let c = l.card;
    let ring = s.max(1.0).round();
    out.push(rounded(
        [c[0] - ring, c[1] - ring, c[2] + 2.0 * ring, c[3] + 2.0 * ring],
        radius * 1.5 + ring,
        alpha(fg, 0.14),
    ));
    out.push(rounded(c, radius * 1.5, to_linear4(current.panel, 0.97)));
    let content_start = out.len();

    text(out, glyphs, l.pad_x(), l.title_y, "Settings", fg, label_w, STYLE_BOLD);
    for &(x, y, label) in &l.labels {
        text(out, glyphs, x, y, label, alpha(fg, 0.45), label_w, STYLE_SMALL);
    }
    if hot(Hit::Close) {
        out.push(rounded(l.close, (5.0 * s).round(), alpha(fg, 0.10)));
    }
    text_centered(out, glyphs, l.close, l.close[1], "×", if hot(Hit::Close) { fg } else { dim }, 0);

    for (i, r) in l.themes.iter().enumerate() {
        let t = &themes[i];
        let selected = i == v.theme;
        if selected {
            out.push(rounded(*r, radius, alpha(v.accent, 0.16)));
        } else if hot(Hit::Theme(i)) {
            out.push(rounded(*r, radius, alpha(fg, 0.06)));
        }
        // Preview swatch: the theme background, "Aa" in its foreground, four ANSI hues.
        let sw_h = r[3] - 2.0 * (8.0 * s).round();
        let dot = (3.5 * s).round();
        let dots_w = 4.0 * (2.0 * dot) + 3.0 * (4.0 * s).round();
        let sw = [
            r[0] + l.inner,
            r[1] + (8.0 * s).round(),
            l.inner + 2.0 * cw + l.inner + dots_w + l.inner,
            sw_h,
        ];
        out.push(rounded(
            [sw[0] - ring, sw[1] - ring, sw[2] + 2.0 * ring, sw[3] + 2.0 * ring],
            radius * 0.75 + ring,
            alpha(fg, 0.16),
        ));
        out.push(rounded(sw, radius * 0.75, to_linear4(t.colors[BACKGROUND], 1.0)));
        let sy = sw[1] + ((sw[3] - ch) * 0.5).round();
        text(
            out,
            glyphs,
            sw[0] + l.inner,
            sy,
            "Aa",
            to_linear4(t.colors[FOREGROUND], 1.0),
            2.0 * cw,
            STYLE_BOLD,
        );
        let mut dx = sw[0] + l.inner + 2.0 * cw + l.inner;
        for ansi in [1, 2, 4, 5] {
            out.push(rounded(
                [dx, sw[1] + sw[3] * 0.5 - dot, 2.0 * dot, 2.0 * dot],
                dot,
                to_linear4(t.colors[ansi], 1.0),
            ));
            dx += 2.0 * dot + (4.0 * s).round();
        }

        let tx = sw[0] + sw[2] + l.inner + (4.0 * s).round();
        let line1 = r[1] + ((r[3] - 2.0 * ch) * 0.5).round();
        let check_w = if selected { 2.0 * cw + l.inner } else { 0.0 };
        let max_w = r[0] + r[2] - l.inner - check_w - tx;
        text(out, glyphs, tx, line1, t.name, fg, max_w, STYLE_BOLD);
        text(out, glyphs, tx, line1 + ch, t.description, dim, max_w, 0);
        if selected {
            text(
                out,
                glyphs,
                r[0] + r[2] - l.inner - cw,
                r[1] + ((r[3] - ch) * 0.5).round(),
                "✓",
                v.accent,
                cw,
                STYLE_BOLD,
            );
        }
    }

    for (r, label, h) in [(l.minus, "−", Hit::FontMinus), (l.plus, "+", Hit::FontPlus)] {
        out.push(rounded(r, radius, alpha(fg, if hot(h) { 0.16 } else { 0.08 })));
        text_centered(out, glyphs, r, r[1] + ((r[3] - ch) * 0.5).round(), label, fg, STYLE_BOLD);
    }
    let value = format!("{} pt", v.font_pt.round());
    text_centered(out, glyphs, l.value, l.value[1] + ((l.value[3] - ch) * 0.5).round(), &value, fg, 0);

    let f = l.folder;
    out.push(rounded(f, radius, alpha(fg, if hot(Hit::Folder) { 0.12 } else { 0.06 })));
    let fy = f[1] + ((f[3] - ch) * 0.5).round();
    let action = "Change…";
    let action_w = crate::ui::text_width(glyphs, action);
    let path_room = f[2] - 3.0 * l.inner - action_w;
    // Long paths keep their end visible: the folder name matters more than the drive.
    let shown = crate::ui::tail_fit(glyphs, &v.folder, path_room);
    text(out, glyphs, f[0] + l.inner, fy, &shown, fg, path_room, 0);
    text(
        out,
        glyphs,
        f[0] + f[2] - l.inner - action_w,
        fy,
        action,
        v.accent,
        action_w,
        STYLE_BOLD,
    );

    let r = l.sync;
    out.push(rounded(r, radius, alpha(fg, if hot(Hit::Sync) { 0.12 } else { 0.06 })));
    let ry = r[1] + ((r[3] - ch) * 0.5).round();
    let (account, action) = if v.sync.is_empty() { ("Not signed in", "Sign in…") } else { (v.sync.as_str(), "Sign out") };
    let action_w = crate::ui::text_width(glyphs, action);
    let room = r[2] - 3.0 * l.inner - action_w;
    let account_color = if v.sync.is_empty() { dim } else { fg };
    text(out, glyphs, r[0] + l.inner, ry, account, account_color, room, 0);
    text(out, glyphs, r[0] + r[2] - l.inner - action_w, ry, action, v.accent, action_w, STYLE_BOLD);

    // Actions: a color dot, the name, a dim summary; then the "New action" row.
    for (r, (name, color, summary)) in l.actions.iter().zip(&v.actions) {
        let i = l.actions.iter().position(|x| x == r).unwrap_or(0);
        if hot(Hit::Action(i)) {
            out.push(rounded(*r, radius, alpha(fg, 0.06)));
        }
        let ty = r[1] + ((r[3] - ch) * 0.5).round();
        let dot = (ch * 0.22).round();
        out.push(rounded([r[0] + l.inner, r[1] + r[3] * 0.5 - dot, 2.0 * dot, 2.0 * dot], dot, *color));
        let nx = r[0] + l.inner + 2.0 * dot + l.inner;
        let edit = "Edit";
        let edit_w = crate::ui::text_width(glyphs, edit);
        let name_end = text(out, glyphs, nx, ty, name, fg, r[0] + r[2] - nx - edit_w - 2.0 * l.inner, 0);
        let sx = name_end + 2.0 * cw;
        let room = r[0] + r[2] - edit_w - 2.0 * l.inner - sx;
        if room > 4.0 * cw {
            text(out, glyphs, sx, ty, &crate::ui::tail_fit(glyphs, summary, room), dim, room, 0);
        }
        text(out, glyphs, r[0] + r[2] - l.inner - edit_w, ty, edit, if hot(Hit::Action(i)) { v.accent } else { dim }, edit_w, STYLE_BOLD);
    }
    let r = l.new_action;
    out.push(rounded(r, radius, alpha(fg, if hot(Hit::NewAction) { 0.12 } else { 0.06 })));
    let ty = r[1] + ((r[3] - ch) * 0.5).round();
    text(out, glyphs, r[0] + l.inner, ty, "+ New action", v.accent, r[2] - 2.0 * l.inner, STYLE_BOLD);

    toggle_row(
        out,
        glyphs,
        l,
        l.animate,
        "Animated backdrop",
        v.animate,
        hot(Hit::Animate),
        v.accent,
        fg,
    );
    toggle_row(
        out,
        glyphs,
        l,
        l.smooth,
        "Smooth scroll",
        v.smooth_scroll,
        hot(Hit::SmoothScroll),
        v.accent,
        fg,
    );
    toggle_row(
        out,
        glyphs,
        l,
        l.color_fade,
        "Color transition between sessions",
        v.color_fade,
        hot(Hit::ColorFade),
        v.accent,
        fg,
    );
    toggle_row(
        out,
        glyphs,
        l,
        l.cleartype,
        "ClearType text (LCD screens only)",
        v.cleartype,
        hot(Hit::ClearType),
        v.accent,
        fg,
    );
    let gap = v.conversation_gap / crate::config::MAX_GAP;
    let label = format!("Conversation gap  {} px", v.conversation_gap.round());
    slider_row(out, glyphs, l, l.conversation_gap, &label, gap, hot(Hit::ConversationGap), v.accent, fg);
    let pad = v.tab_pad / crate::config::MAX_GAP;
    let label = format!("Session row right inset  {} px", v.tab_pad.round());
    slider_row(out, glyphs, l, l.tab_pad, &label, pad, hot(Hit::TabPad), v.accent, fg);

    toggle_row(
        out,
        glyphs,
        l,
        l.sound,
        "Sound when a task finishes",
        v.sound,
        hot(Hit::Sound),
        v.accent,
        fg,
    );
    toggle_row(
        out,
        glyphs,
        l,
        l.sound_all,
        "Sound only when all tasks are done",
        v.sound_wait_all,
        hot(Hit::SoundWaitAll),
        v.accent,
        fg,
    );
    toggle_row(
        out,
        glyphs,
        l,
        l.sound_focus,
        "Sound even when the window has the focus",
        v.sound_focused,
        hot(Hit::SoundFocused),
        v.accent,
        fg,
    );
    // Completion sound: the chosen file, "Change…", and a reset cross while a file is set.
    let f = l.sound_file;
    if hot(Hit::SoundFile) || hot(Hit::SoundReset) {
        out.push(rounded(f, radius, alpha(fg, 0.06)));
    }
    let fy = f[1] + ((f[3] - ch) * 0.5).round();
    let action = "Change…";
    let action_w = crate::ui::text_width(glyphs, action);
    let action_x = if v.sound_file.is_some() { l.sound_reset[0] - action_w } else { f[0] + f[2] - l.inner - action_w };
    text(out, glyphs, action_x, fy, action, v.accent, action_w, STYLE_BOLD);
    if v.sound_file.is_some() {
        let r = l.sound_reset;
        if hot(Hit::SoundReset) {
            out.push(rounded(r, (5.0 * s).round(), alpha(fg, 0.10)));
        }
        text_centered(out, glyphs, r, fy, "×", if hot(Hit::SoundReset) { fg } else { dim }, 0);
    }
    let label = "Completion sound";
    let label_end = f[0] + l.inner + crate::ui::text_width(glyphs, label);
    text(out, glyphs, f[0] + l.inner, fy, label, fg, label_end - f[0], 0);
    let name_x = label_end + 2.0 * cw;
    let name = v.sound_file.as_deref().map_or("Default chime".to_string(), |p| p.rsplit(['\\', '/']).next().unwrap_or(p).to_string());
    let room = action_x - l.inner - name_x;
    text(out, glyphs, name_x, fy, &crate::ui::tail_fit(glyphs, &name, room), dim, room, 0);

    toggle_row(
        out,
        glyphs,
        l,
        l.usage,
        "Plan usage in the mode bar",
        v.usage,
        hot(Hit::Usage),
        v.accent,
        fg,
    );
    toggle_row(
        out,
        glyphs,
        l,
        l.type_glow,
        "Letter fade on typing",
        v.type_glow,
        hot(Hit::TypeGlow),
        v.accent,
        fg,
    );
    toggle_row(
        out,
        glyphs,
        l,
        l.erase_fade,
        "Letter fade on erase",
        v.erase_fade,
        hot(Hit::EraseFade),
        v.accent,
        fg,
    );
    toggle_row(
        out,
        glyphs,
        l,
        l.type_white,
        "White glow instead of the session color",
        v.type_white,
        hot(Hit::TypeWhite),
        v.accent,
        fg,
    );
    let label = format!("Typing effect  {}%", (v.type_color * 100.0).round());
    slider_row(out, glyphs, l, l.type_color, &label, v.type_color, hot(Hit::TypeColor), v.accent, fg);
    toggle_row(
        out,
        glyphs,
        l,
        l.viewer,
        "Open artifacts in the built-in viewer",
        v.viewer,
        hot(Hit::Viewer),
        v.accent,
        fg,
    );
    toggle_row(
        out,
        glyphs,
        l,
        l.remote_control,
        "Other PCs may type here, with a mailed code",
        v.remote_control,
        hot(Hit::RemoteControl),
        v.accent,
        fg,
    );
    toggle_row(
        out,
        glyphs,
        l,
        l.auto_update,
        "Automatic updates",
        v.auto_update,
        hot(Hit::AutoUpdate),
        v.accent,
        fg,
    );

    text(out, glyphs, l.pad_x(), l.footer_y, "Esc to close", alpha(fg, 0.30), label_w, 0);
    let content_end = out.len();

    // Scroll bar: a thin thumb on the right edge when the content is taller than the card.
    if l.max_scroll > 0.0 {
        let inset = (6.0 * s).round();
        let bar_w = (4.0 * s).round().max(3.0);
        let track_h = c[3] - 2.0 * inset;
        let thumb_h = (track_h * c[3] / (c[3] + l.max_scroll)).max(24.0 * s);
        let thumb_y = c[1] + inset + (track_h - thumb_h) * (l.scroll / l.max_scroll);
        out.push(rounded([c[0] + c[2] - inset - bar_w, thumb_y, bar_w, thumb_h], bar_w * 0.5, alpha(fg, 0.28)));
    }
    (content_start, content_end)
}

/// Label and value on the left; track, filled part and knob on the right. `value` is 0 to 1.
#[allow(clippy::too_many_arguments)]
fn slider_row(
    out: &mut Vec<Instance>,
    glyphs: &mut GlyphCache,
    l: &Layout,
    a: Rect,
    label: &str,
    value: f32,
    hot: bool,
    accent: [f32; 4],
    fg: [f32; 4],
) {
    let ch = glyphs.cell_h;
    if hot {
        out.push(rounded(a, (RADIUS * l.s).round(), alpha(fg, 0.06)));
    }
    let t = l.track(a);
    let ty = a[1] + ((a[3] - ch) * 0.5).round();
    text(out, glyphs, a[0] + l.inner, ty, label, fg, t[0] - a[0] - 2.0 * l.inner, 0);
    out.push(rounded(t, t[3] * 0.5, alpha(fg, 0.18)));
    let fill = (t[2] * value.clamp(0.0, 1.0)).round();
    out.push(rounded([t[0], t[1], fill, t[3]], t[3] * 0.5, accent));
    let knob = (ch * 0.42).round();
    out.push(rounded([t[0] + fill - knob, t[1] + t[3] * 0.5 - knob, 2.0 * knob, 2.0 * knob], knob, [1.0, 1.0, 1.0, 0.95]));
}

/// Label on the left, on/off switch on the right.
#[allow(clippy::too_many_arguments)]
fn toggle_row(
    out: &mut Vec<Instance>,
    glyphs: &mut GlyphCache,
    l: &Layout,
    a: Rect,
    label: &str,
    on: bool,
    hot: bool,
    accent: [f32; 4],
    fg: [f32; 4],
) {
    let s = l.s;
    let ch = glyphs.cell_h;
    if hot {
        out.push(rounded(a, (RADIUS * s).round(), alpha(fg, 0.06)));
    }
    let ty = a[1] + ((a[3] - ch) * 0.5).round();
    let knob = (ch * 0.42).round();
    let track = [
        a[0] + a[2] - l.inner - 4.0 * knob,
        a[1] + (a[3] - 2.0 * knob) * 0.5,
        4.0 * knob,
        2.0 * knob,
    ];
    text(out, glyphs, a[0] + l.inner, ty, label, fg, track[0] - a[0] - 2.0 * l.inner, 0);
    out.push(rounded(track, knob, if on { accent } else { alpha(fg, 0.22) }));
    let kx = if on { track[0] + track[2] - 2.0 * knob } else { track[0] };
    let inset = (2.0 * s).round();
    out.push(rounded(
        [kx + inset, track[1] + inset, 2.0 * knob - 2.0 * inset, 2.0 * knob - 2.0 * inset],
        knob - inset,
        [1.0, 1.0, 1.0, 0.95],
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_fits_a_short_window_and_scrolls() {
        let l = Layout::new(600.0, 600.0, 1.0, 8.0, 20.0, 5, 2, 0.0);
        assert!(l.card[1] >= 0.0 && l.card[1] + l.card[3] <= 600.0);
        assert!(l.max_scroll > 0.0);
        // Scrolled to the end, the last control sits inside the card.
        let end = Layout::new(600.0, 600.0, 1.0, 8.0, 20.0, 5, 2, 1e9);
        assert_eq!(end.scroll, end.max_scroll);
        let bottom = end.controls().iter().map(|r| r[1] + r[3]).fold(0.0, f32::max);
        assert!(bottom <= end.card[1] + end.card[3]);
        // A tall window shows everything without scrolling.
        assert_eq!(Layout::new(600.0, 3000.0, 1.0, 8.0, 20.0, 5, 2, 50.0).max_scroll, 0.0);
    }

    #[test]
    fn columns_hold_every_control_without_overlap() {
        for (w, cols) in [(500.0, 1), (1000.0, 2), (1600.0, 3), (3000.0, 3)] {
            for actions in [0, 3] {
                let l = Layout::new(w, 4000.0, 1.0, 8.0, 20.0, 5, actions, 0.0);
                let c = l.card;
                let xs: std::collections::BTreeSet<i32> = l.labels.iter().map(|(x, _, _)| *x as i32).collect();
                assert_eq!(xs.len(), cols, "columns at width {w}");
                assert!(c[0] >= 0.0 && c[0] + c[2] <= w);
                let rects = l.controls();
                for r in &rects {
                    assert!(r[0] >= c[0] && r[0] + r[2] <= c[0] + c[2] && r[1] >= c[1] && r[1] + r[3] <= c[1] + c[3], "{r:?} outside {c:?}");
                }
                for (i, a) in rects.iter().enumerate() {
                    for b in &rects[i + 1..] {
                        let overlap = a[0] < b[0] + b[2] && b[0] < a[0] + a[2] && a[1] < b[1] + b[3] && b[1] < a[1] + a[3];
                        assert!(!overlap, "{a:?} overlaps {b:?} at width {w}");
                    }
                }
            }
        }
    }
}
