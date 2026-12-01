use crate::font::{GlyphCache, STYLE_BOLD, STYLE_SMALL};
use crate::renderer::Instance;
use crate::sidebar::{GAP, INNER, MARGIN, RADIUS, SECTION};
use crate::theme::{BACKGROUND, FOREGROUND, Theme, to_linear4};
use crate::ui::{Rect, alpha, inside, rect, rounded, text, text_centered};

const CARD_WIDTH: f32 = 520.0;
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
    Viewer,
    SoundFile,
    SoundReset,
    Folder,
    Sync,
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
    theme_label_y: f32,
    themes: Vec<Rect>,
    font_label_y: f32,
    minus: Rect,
    value: Rect,
    plus: Rect,
    folder_label_y: f32,
    folder: Rect,
    sync_label_y: f32,
    sync: Rect,
    bg_label_y: f32,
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
    viewer: Rect,
    auto_update: Rect,
    footer_y: f32,
    /// Scroll offset in px and its maximum: the card is never taller than the window.
    pub scroll: f32,
    pub max_scroll: f32,
}

impl Layout {
    pub fn new(w: f32, h: f32, s: f32, cell_h: f32, theme_count: usize, scroll: f32) -> Self {
        let margin = (MARGIN * s).round();
        let pad = (PAD * s).round();
        let inner = (INNER * s).round();
        let gap = (GAP * s).round();
        let section = (SECTION * s).round();
        let card_w = (CARD_WIDTH * s).min(w - 2.0 * margin).round();
        let content_w = card_w - 2.0 * pad;
        let row_h = 2.0 * cell_h + 2.0 * (8.0 * s).round();
        let control_h = cell_h + 2.0 * (8.0 * s).round();

        // Lay out top-down from y = 0, then shift the whole card to the center.
        let mut y = pad;
        let title_y = y;
        y += cell_h + section;
        let theme_label_y = y;
        y += cell_h + gap;
        let mut themes = Vec::with_capacity(theme_count);
        for _ in 0..theme_count {
            themes.push([pad, y, content_w, row_h]);
            y += row_h + gap;
        }
        y += section - gap;
        let font_label_y = y;
        y += cell_h + gap;
        let button_w = (control_h * 1.4).round();
        let minus = [pad, y, button_w, control_h];
        let value = [pad + button_w + gap, y, (cell_h * 4.0).round(), control_h];
        let plus = [value[0] + value[2] + gap, y, button_w, control_h];
        y += control_h + section;
        let folder_label_y = y;
        y += cell_h + gap;
        let folder = [pad, y, content_w, control_h];
        y += control_h + section;
        let sync_label_y = y;
        y += cell_h + gap;
        let sync = [pad, y, content_w, control_h];
        y += control_h + section;
        let bg_label_y = y;
        y += cell_h + gap;
        let animate = [pad, y, content_w, control_h];
        y += control_h + gap;
        let smooth = [pad, y, content_w, control_h];
        y += control_h + gap;
        let color_fade = [pad, y, content_w, control_h];
        y += control_h + gap;
        let cleartype = [pad, y, content_w, control_h];
        y += control_h + gap;
        let sound = [pad, y, content_w, control_h];
        y += control_h + gap;
        let sound_all = [pad, y, content_w, control_h];
        y += control_h + gap;
        let sound_focus = [pad, y, content_w, control_h];
        y += control_h + gap;
        let sound_file = [pad, y, content_w, control_h];
        let sound_reset = [pad + content_w - control_h, y, control_h, control_h];
        y += control_h + gap;
        let usage = [pad, y, content_w, control_h];
        y += control_h + gap;
        let type_glow = [pad, y, content_w, control_h];
        y += control_h + gap;
        let erase_fade = [pad, y, content_w, control_h];
        y += control_h + gap;
        let type_white = [pad, y, content_w, control_h];
        y += control_h + gap;
        let type_color = [pad, y, content_w, control_h];
        y += control_h + gap;
        let viewer = [pad, y, content_w, control_h];
        y += control_h + gap;
        let auto_update = [pad, y, content_w, control_h];
        y += control_h + section;
        let footer_y = y;
        y += cell_h + pad;

        let full_h = y;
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
            theme_label_y: theme_label_y + oy,
            themes: themes.into_iter().map(shift).collect(),
            font_label_y: font_label_y + oy,
            minus: shift(minus),
            value: shift(value),
            plus: shift(plus),
            folder_label_y: folder_label_y + oy,
            folder: shift(folder),
            sync_label_y: sync_label_y + oy,
            sync: shift(sync),
            bg_label_y: bg_label_y + oy,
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
            viewer: shift(viewer),
            auto_update: shift(auto_update),
            footer_y: footer_y + oy,
            scroll,
            max_scroll,
        }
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
        if inside(self.viewer, x, y) {
            return Hit::Viewer;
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
        Hit::Card
    }

    /// Slider track of the typed letter color: the right half of its row.
    fn color_track(&self) -> Rect {
        let a = self.type_color;
        let h = (4.0 * self.s).round().max(3.0);
        [a[0] + (a[2] * 0.5).round(), a[1] + ((a[3] - h) * 0.5).round(), (a[2] * 0.5).round() - 2.0 * self.inner, h]
    }

    /// Slider value under the mouse x, 0 to 1.
    pub fn type_color_at(&self, x: f32) -> f32 {
        let t = self.color_track();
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
    /// Strength of the typing effects, 0 to 1.
    pub type_color: f32,
    /// Chosen completion sound; None = the default chime.
    pub sound_file: Option<String>,
    pub folder: String,
    /// Signed-in sync account ("user@host"), empty when signed out.
    pub sync: String,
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
    let label_w = l.card[2] - 2.0 * (l.pad_x() - l.card[0]);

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
    if hot(Hit::Close) {
        out.push(rounded(l.close, (5.0 * s).round(), alpha(fg, 0.10)));
    }
    text_centered(out, glyphs, l.close, l.close[1], "×", if hot(Hit::Close) { fg } else { dim }, 0);

    text(
        out,
        glyphs,
        l.pad_x(),
        l.theme_label_y,
        "Theme",
        alpha(fg, 0.45),
        label_w,
        STYLE_SMALL,
    );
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

    text(
        out,
        glyphs,
        l.pad_x(),
        l.font_label_y,
        "Font size",
        alpha(fg, 0.45),
        label_w,
        STYLE_SMALL,
    );
    for (r, label, h) in [(l.minus, "−", Hit::FontMinus), (l.plus, "+", Hit::FontPlus)] {
        out.push(rounded(r, radius, alpha(fg, if hot(h) { 0.16 } else { 0.08 })));
        text_centered(out, glyphs, r, r[1] + ((r[3] - ch) * 0.5).round(), label, fg, STYLE_BOLD);
    }
    let value = format!("{} pt", v.font_pt.round());
    text_centered(out, glyphs, l.value, l.value[1] + ((l.value[3] - ch) * 0.5).round(), &value, fg, 0);

    text(
        out,
        glyphs,
        l.pad_x(),
        l.bg_label_y,
        "Options",
        alpha(fg, 0.45),
        label_w,
        STYLE_SMALL,
    );
    text(
        out,
        glyphs,
        l.pad_x(),
        l.folder_label_y,
        "Claude folder",
        alpha(fg, 0.45),
        label_w,
        STYLE_SMALL,
    );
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

    text(out, glyphs, l.pad_x(), l.sync_label_y, "Sync conversations", alpha(fg, 0.45), label_w, STYLE_SMALL);
    let r = l.sync;
    out.push(rounded(r, radius, alpha(fg, if hot(Hit::Sync) { 0.12 } else { 0.06 })));
    let ry = r[1] + ((r[3] - ch) * 0.5).round();
    let (account, action) = if v.sync.is_empty() { ("Not signed in", "Sign in…") } else { (v.sync.as_str(), "Sign out") };
    let action_w = crate::ui::text_width(glyphs, action);
    let room = r[2] - 3.0 * l.inner - action_w;
    let account_color = if v.sync.is_empty() { dim } else { fg };
    text(out, glyphs, r[0] + l.inner, ry, account, account_color, room, 0);
    text(out, glyphs, r[0] + r[2] - l.inner - action_w, ry, action, v.accent, action_w, STYLE_BOLD);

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
    // Slider: label and percent on the left, track on the right, a filled part and a knob.
    let a = l.type_color;
    if hot(Hit::TypeColor) {
        out.push(rounded(a, radius, alpha(fg, 0.06)));
    }
    let t = l.color_track();
    let ty = a[1] + ((a[3] - ch) * 0.5).round();
    let label = format!("Typing effect intensity  {}%", (v.type_color * 100.0).round());
    text(out, glyphs, a[0] + l.inner, ty, &label, fg, t[0] - a[0] - 2.0 * l.inner, 0);
    out.push(rounded(t, t[3] * 0.5, alpha(fg, 0.18)));
    let fill = (t[2] * v.type_color).round();
    out.push(rounded([t[0], t[1], fill, t[3]], t[3] * 0.5, v.accent));
    let knob = (ch * 0.42).round();
    out.push(rounded([t[0] + fill - knob, t[1] + t[3] * 0.5 - knob, 2.0 * knob, 2.0 * knob], knob, [1.0, 1.0, 1.0, 0.95]));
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
        let l = Layout::new(1280.0, 600.0, 1.0, 20.0, 5, 0.0);
        assert!(l.card[1] >= 0.0 && l.card[1] + l.card[3] <= 600.0);
        assert!(l.max_scroll > 0.0);
        // Scrolled to the end, the last toggle sits inside the card.
        let end = Layout::new(1280.0, 600.0, 1.0, 20.0, 5, 1e9);
        assert_eq!(end.scroll, end.max_scroll);
        assert!(end.auto_update[1] + end.auto_update[3] <= end.card[1] + end.card[3]);
        // A tall window shows everything without scrolling.
        assert_eq!(Layout::new(1280.0, 2000.0, 1.0, 20.0, 5, 50.0).max_scroll, 0.0);
    }
}
