use crate::font::{GlyphCache, STYLE_BOLD, STYLE_SMALL};
use crate::renderer::Instance;
use crate::sidebar::{GAP, INNER, RADIUS};
use crate::theme::{FOREGROUND, Theme, to_linear4};
use crate::ui::{Rect, alpha, glyph_centered, inside, rect, rounded, styled_width, tail_fit, text};

const WIDTH: f32 = 400.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    New,
    Continue,
    Resume,
    Shell,
}

impl Preset {
    fn label(self) -> &'static str {
        match self {
            Preset::New => "New session",
            Preset::Continue => "Continue last conversation",
            Preset::Resume => "Resume a conversation…",
            Preset::Shell => crate::actions::SHELL_NAME,
        }
    }

    fn hint(self) -> &'static str {
        match self {
            Preset::New => "claude",
            Preset::Continue => "--continue",
            Preset::Resume => "--resume",
            Preset::Shell => crate::actions::SHELL_SHORT,
        }
    }
}

pub enum Entry {
    Section(&'static str),
    Preset(Preset),
    Folder { path: String, favorite: bool },
    Choose,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Preset(Preset),
    /// Index into the entry list.
    Folder(usize),
    Star(usize),
    Choose,
}

pub enum LauncherHit {
    Action(Action),
    Inside,
    Outside,
}

/// Right-click menu of the New session button: launch presets, favorite and recent folders.
pub struct Launcher {
    pub anchor: (f32, f32),
    pub hover: Option<Action>,
    pub entries: Vec<Entry>,
}

impl Launcher {
    pub fn new(anchor: (f32, f32), favorites: &[String], recents: &[String]) -> Self {
        let mut entries = vec![
            Entry::Preset(Preset::New),
            Entry::Preset(Preset::Continue),
            Entry::Preset(Preset::Resume),
            Entry::Preset(Preset::Shell),
        ];
        if !favorites.is_empty() {
            entries.push(Entry::Section("Favorites"));
            entries.extend(favorites.iter().map(|p| Entry::Folder {
                path: p.clone(),
                favorite: true,
            }));
        }
        if !recents.is_empty() {
            entries.push(Entry::Section("Recent"));
            entries.extend(recents.iter().map(|p| Entry::Folder {
                path: p.clone(),
                favorite: false,
            }));
        }
        entries.push(Entry::Section(""));
        entries.push(Entry::Choose);
        Self {
            anchor,
            hover: None,
            entries,
        }
    }

    pub fn folder(&self, i: usize) -> Option<(&str, bool)> {
        match self.entries.get(i) {
            Some(Entry::Folder { path, favorite }) => Some((path, *favorite)),
            _ => None,
        }
    }
}

/// Last path component, for the row label.
pub fn folder_name(path: &str) -> &str {
    path.trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .filter(|n| !n.is_empty())
        .unwrap_or(path)
}

pub struct Layout {
    s: f32,
    inner: f32,
    card: Rect,
    /// Entry index and rect, sections included.
    rows: Vec<(usize, Rect)>,
}

impl Layout {
    pub fn new(m: &Launcher, screen: (f32, f32), s: f32, glyphs: &GlyphCache) -> Self {
        let ch = glyphs.cell_h;
        let inner = (INNER * s).round();
        let gap = (GAP * s).round();
        let item_h = ch + 2.0 * (6.0 * s).round();
        let section_h = ch + (6.0 * s).round();
        let w = (WIDTH * s).min(screen.0 - 2.0 * gap).round();
        let mut rows = Vec::with_capacity(m.entries.len());
        let mut y = gap;
        for (i, e) in m.entries.iter().enumerate() {
            let h = if matches!(e, Entry::Section(_)) { section_h } else { item_h };
            rows.push((i, [gap, y, w - 2.0 * gap, h]));
            y += h;
        }
        let h = y + gap;
        // Open below-right of the click, flipped to stay inside the window.
        let x = if m.anchor.0 + w > screen.0 - gap {
            m.anchor.0 - w
        } else {
            m.anchor.0
        };
        let top = if m.anchor.1 + h > screen.1 - gap {
            (screen.1 - gap - h).max(gap)
        } else {
            m.anchor.1
        };
        let (ox, oy) = (x.max(gap), top);
        let rows = rows.into_iter().map(|(i, r)| (i, [r[0] + ox, r[1] + oy, r[2], r[3]])).collect();
        Self {
            s,
            inner,
            card: [ox, oy, w, h],
            rows,
        }
    }

    fn star_rect(&self, r: Rect, cell_h: f32) -> Rect {
        [
            r[0] + r[2] - self.inner * 0.6 - cell_h,
            r[1] + (r[3] - cell_h) * 0.5,
            cell_h,
            cell_h,
        ]
    }

    pub fn hit(&self, m: &Launcher, x: f32, y: f32, cell_h: f32) -> LauncherHit {
        if !inside(self.card, x, y) {
            return LauncherHit::Outside;
        }
        for (i, r) in &self.rows {
            if !inside(*r, x, y) {
                continue;
            }
            return match &m.entries[*i] {
                Entry::Preset(p) => LauncherHit::Action(Action::Preset(*p)),
                Entry::Folder { .. } if inside(self.star_rect(*r, cell_h), x, y) => LauncherHit::Action(Action::Star(*i)),
                Entry::Folder { .. } => LauncherHit::Action(Action::Folder(*i)),
                Entry::Choose => LauncherHit::Action(Action::Choose),
                Entry::Section(_) => LauncherHit::Inside,
            };
        }
        LauncherHit::Inside
    }
}

pub fn draw(out: &mut Vec<Instance>, glyphs: &mut GlyphCache, theme: &Theme, l: &Layout, m: &Launcher, accent: [f32; 4]) {
    let s = l.s;
    let fg = to_linear4(theme.colors[FOREGROUND], 1.0);
    let ch = glyphs.cell_h;
    let radius = (RADIUS * s).round();
    let ring = s.max(1.0).round();
    let c = l.card;
    out.push(rounded(
        [c[0] - 6.0 * s, c[1] - 2.0 * s, c[2] + 12.0 * s, c[3] + 12.0 * s],
        radius + 6.0 * s,
        [0.0, 0.0, 0.0, 0.25],
    ));
    out.push(rounded(
        [c[0] - ring, c[1] - ring, c[2] + 2.0 * ring, c[3] + 2.0 * ring],
        radius + ring,
        alpha(fg, 0.14),
    ));
    out.push(rounded(c, radius, to_linear4(theme.panel, 0.98)));

    for (i, r) in &l.rows {
        let r = *r;
        let ty = r[1] + ((r[3] - ch) * 0.5).round();
        let hovered_row = match m.hover {
            Some(Action::Preset(p)) => matches!(&m.entries[*i], Entry::Preset(q) if *q == p),
            Some(Action::Folder(j) | Action::Star(j)) => j == *i,
            Some(Action::Choose) => matches!(&m.entries[*i], Entry::Choose),
            None => false,
        };
        if hovered_row {
            out.push(rounded(r, (5.0 * s).round(), alpha(accent, 0.18)));
        }
        match &m.entries[*i] {
            Entry::Section(label) => {
                if label.is_empty() {
                    out.push(rect(
                        [r[0] + l.inner, r[1] + (r[3] * 0.5).round(), r[2] - 2.0 * l.inner, ring],
                        alpha(fg, 0.10),
                    ));
                } else {
                    text(
                        out,
                        glyphs,
                        r[0] + l.inner,
                        r[1] + (r[3] - ch).max(0.0),
                        label,
                        alpha(fg, 0.45),
                        r[2],
                        STYLE_SMALL,
                    );
                }
            }
            Entry::Preset(p) => {
                let hint_w = styled_width(glyphs, p.hint(), STYLE_SMALL);
                let label_room = r[2] - 3.0 * l.inner - hint_w;
                text(
                    out,
                    glyphs,
                    r[0] + l.inner,
                    ty,
                    p.label(),
                    fg,
                    label_room,
                    if *p == Preset::New { STYLE_BOLD } else { 0 },
                );
                text(
                    out,
                    glyphs,
                    r[0] + r[2] - l.inner - hint_w,
                    ty,
                    p.hint(),
                    alpha(fg, 0.40),
                    hint_w,
                    STYLE_SMALL,
                );
            }
            Entry::Folder { path, favorite } => {
                let star = l.star_rect(r, ch);
                let name = folder_name(path);
                let name_w = styled_width(glyphs, name, 0).min(r[2] * 0.45);
                let name_end = text(out, glyphs, r[0] + l.inner, ty, name, fg, name_w, 0);
                let path_x = name_end + (10.0 * s).round();
                let path_room = star[0] - (6.0 * s).round() - path_x;
                let shown = tail_fit(glyphs, path, path_room / glyphs.advance(STYLE_SMALL) * glyphs.cell_w);
                text(out, glyphs, path_x, ty, &shown, alpha(fg, 0.38), path_room, STYLE_SMALL);
                // Favorites always show a filled star; recents show an empty one on hover.
                let star_hot = m.hover == Some(Action::Star(*i));
                if *favorite {
                    glyph_centered(out, glyphs, star, '★', alpha(accent, if star_hot { 1.0 } else { 0.85 }), 0);
                } else if hovered_row {
                    glyph_centered(out, glyphs, star, '☆', alpha(fg, if star_hot { 0.95 } else { 0.5 }), 0);
                }
            }
            Entry::Choose => {
                text(out, glyphs, r[0] + l.inner, ty, "Choose folder…", fg, r[2] - 2.0 * l.inner, 0);
            }
        }
    }
}
