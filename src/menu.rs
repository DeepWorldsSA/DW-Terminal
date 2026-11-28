use crate::font::{GlyphCache, STYLE_BOLD};
use crate::renderer::Instance;
use crate::sidebar::{GAP, INNER, Mark, RADIUS};
use crate::theme::{FOREGROUND, Theme, to_linear4};
use crate::ui::{Rect, alpha, inside, rect, rounded, text, text_width};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Rename,
    Mark(Mark),
    Close,
}

enum Entry {
    Item(&'static str, Action),
    Separator,
}

const ENTRIES: [Entry; 8] = [
    Entry::Item("Rename", Action::Rename),
    Entry::Separator,
    Entry::Item("To test", Action::Mark(Mark::ToTest)),
    Entry::Item("Done", Action::Mark(Mark::Done)),
    Entry::Item("Set aside", Action::Mark(Mark::SetAside)),
    Entry::Item("No mark", Action::Mark(Mark::None)),
    Entry::Separator,
    Entry::Item("Close session", Action::Close),
];

/// Context menu of one session, opened by a right click in the sidebar.
pub struct Menu {
    pub tab: usize,
    pub anchor: (f32, f32),
    pub hover: Option<Action>,
}

pub enum MenuHit {
    Item(Action),
    Inside,
    Outside,
}

pub struct Layout {
    s: f32,
    inner: f32,
    card: Rect,
    items: Vec<(Action, &'static str, Rect)>,
    separators: Vec<f32>,
}

impl Layout {
    pub fn new(anchor: (f32, f32), screen: (f32, f32), s: f32, glyphs: &GlyphCache) -> Self {
        let (cw, ch) = (glyphs.cell_w, glyphs.cell_h);
        let inner = (INNER * s).round();
        let gap = (GAP * s).round();
        let item_h = ch + 2.0 * (6.0 * s).round();
        let entries = &ENTRIES;
        let label_w = entries
            .iter()
            .filter_map(|e| {
                if let Entry::Item(l, _) = e {
                    Some(text_width(glyphs, l))
                } else {
                    None
                }
            })
            .fold(0.0, f32::max);
        let w = (inner + 2.0 * cw + label_w + 2.0 * inner).round();
        let sep_h = 2.0 * gap + 1.0;
        let h = (gap * 2.0
            + entries
                .iter()
                .map(|e| if matches!(e, Entry::Item(..)) { item_h } else { sep_h })
                .sum::<f32>())
        .round();
        // Open below-right of the cursor, flipped to stay inside the window.
        let x = if anchor.0 + w > screen.0 - gap { anchor.0 - w } else { anchor.0 };
        let y = if anchor.1 + h > screen.1 - gap { anchor.1 - h } else { anchor.1 };
        let card = [x.max(gap), y.max(gap), w, h];
        let mut items = Vec::new();
        let mut separators = Vec::new();
        let mut cy = card[1] + gap;
        for e in entries {
            match e {
                Entry::Item(label, action) => {
                    items.push((*action, *label, [card[0] + gap, cy, w - 2.0 * gap, item_h]));
                    cy += item_h;
                }
                Entry::Separator => {
                    separators.push((cy + gap).round());
                    cy += sep_h;
                }
            }
        }
        Self {
            s,
            inner,
            card,
            items,
            separators,
        }
    }

    pub fn hit(&self, x: f32, y: f32) -> MenuHit {
        if !inside(self.card, x, y) {
            return MenuHit::Outside;
        }
        self.items
            .iter()
            .find(|(_, _, r)| inside(*r, x, y))
            .map_or(MenuHit::Inside, |(a, _, _)| MenuHit::Item(*a))
    }
}

pub fn draw(
    out: &mut Vec<Instance>,
    glyphs: &mut GlyphCache,
    theme: &Theme,
    l: &Layout,
    hover: Option<Action>,
    current: Mark,
    accent: [f32; 4],
) {
    let s = l.s;
    let fg = to_linear4(theme.colors[FOREGROUND], 1.0);
    let (cw, ch) = (glyphs.cell_w, glyphs.cell_h);
    let radius = (RADIUS * s).round();
    let ring = s.max(1.0).round();
    let c = l.card;
    // Soft shadow, ring, then the card.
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
    for y in &l.separators {
        out.push(rect([c[0] + l.inner, *y, c[2] - 2.0 * l.inner, ring], alpha(fg, 0.10)));
    }
    for (action, label, r) in &l.items {
        if hover == Some(*action) {
            out.push(rounded(*r, (5.0 * s).round(), alpha(accent, 0.22)));
        }
        let ty = r[1] + ((r[3] - ch) * 0.5).round();
        let checked = *action == Action::Mark(current);
        let mark_color = match action {
            Action::Mark(m) if *m != Mark::None => Some(m.color()),
            _ => None,
        };
        if checked {
            text(
                out,
                glyphs,
                r[0] + l.inner * 0.6,
                ty,
                "✓",
                mark_color.unwrap_or(accent),
                cw,
                STYLE_BOLD,
            );
        } else if let Some(c) = mark_color {
            let dot = (3.5 * s).round();
            let cx = r[0] + l.inner * 0.6 + cw * 0.5;
            out.push(rounded([cx - dot, r[1] + r[3] * 0.5 - dot, 2.0 * dot, 2.0 * dot], dot, c));
        }
        let color = if *action == Action::Close { [0.90, 0.42, 0.42, 1.0] } else { fg };
        text(
            out,
            glyphs,
            r[0] + l.inner * 0.6 + 2.0 * cw,
            ty,
            label,
            color,
            r[2] - 2.0 * cw - l.inner,
            if checked { STYLE_BOLD } else { 0 },
        );
    }
}
