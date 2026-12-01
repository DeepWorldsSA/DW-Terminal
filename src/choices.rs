use crate::annotate::Cell;

/// One option of a Claude selection menu: "❯ 1.  [ ] Label  Description", with its wrapped rows.
pub struct Choice {
    pub row: usize,
    /// Last row of the option, description included.
    pub last: usize,
    /// Columns of the badge text: "1." or a glyph such as "▸". None in a menu without numbers.
    pub num: Option<(usize, usize)>,
    /// Column of a checkbox ("[ ]", "[✔]", "☐", "☒") and its width in cells, with its state.
    pub check: Option<(usize, usize, bool)>,
    /// Column where the label text starts.
    pub label: usize,
    /// Column of the description, after a gap of two spaces or more.
    pub desc: Option<usize>,
}

/// A menu with exactly one option under the "❯" marker.
pub struct Menu {
    pub first: usize,
    pub last: usize,
    /// Column of the "❯" marker.
    pub marker: usize,
    pub items: Vec<Choice>,
    pub selected: usize,
    /// First column of a framed preview drawn right of the options: the menu stops before it.
    pub right: Option<usize>,
}

/// A tab of Claude's question header: "☐ Police", "✔ Submit".
pub struct HeaderChip {
    pub row: usize,
    /// Column of the box glyph.
    pub glyph: usize,
    /// Last column of the label.
    pub end: usize,
    pub checked: bool,
    /// The question on view: Claude paints it on a background.
    pub active: bool,
}

fn is_box(c: char) -> bool {
    ('\u{2500}'..='\u{257F}').contains(&c)
}

/// First column of a frame line right of the menu text, past the marker and number columns.
fn panel_col(row: &[Cell]) -> Option<usize> {
    row.iter().enumerate().skip(9).find(|(_, c)| is_box(c.c)).map(|(i, _)| i)
}

/// Rows with the framed preview blanked out: the preview is not part of the options.
fn mask_panels(rows: &[Vec<Cell>]) -> Vec<Vec<Cell>> {
    rows.iter()
        .map(|row| {
            let mut r = row.clone();
            if let Some(p) = panel_col(row) {
                for c in &mut r[p..] {
                    c.c = ' ';
                }
            }
            r
        })
        .collect()
}

fn ch(row: &[Cell], i: usize) -> char {
    row.get(i).map_or(' ', |c| if c.c == '\0' { ' ' } else { c.c })
}

fn first_text(row: &[Cell]) -> Option<usize> {
    row.iter().position(|c| !c.c.is_whitespace() && c.c != '\0')
}

fn skip_spaces(row: &[Cell], mut i: usize) -> usize {
    while i < row.len() && ch(row, i) == ' ' {
        i += 1;
    }
    i
}

/// "N." then one space or more, at column i: returns (number, column of the dot).
fn number_at(row: &[Cell], i: usize) -> Option<(u32, usize)> {
    let mut j = i;
    while ch(row, j).is_ascii_digit() && j - i < 3 {
        j += 1;
    }
    if j == i || ch(row, j) != '.' || ch(row, j + 1) != ' ' || skip_spaces(row, j + 1) >= row.len() {
        return None;
    }
    let n: String = (i..j).map(|k| ch(row, k)).collect();
    Some((n.parse().ok()?, j))
}

/// A checkbox at column i: (column, width, checked).
fn checkbox(row: &[Cell], i: usize) -> Option<(usize, usize, bool)> {
    match ch(row, i) {
        '[' if ch(row, i + 2) == ']' && ch(row, i + 3) == ' ' => Some((i, 3, ch(row, i + 1) != ' ')),
        '☐' | '□' if ch(row, i + 1) == ' ' => Some((i, 1, false)),
        '☒' | '☑' | '■' if ch(row, i + 1) == ' ' => Some((i, 1, true)),
        _ => None,
    }
}

/// Start of the text after the first gap of two spaces or more, from column i.
fn desc_after(row: &[Cell], i: usize) -> Option<usize> {
    let mut k = i;
    while k + 1 < row.len() {
        if ch(row, k) == ' ' && ch(row, k + 1) == ' ' {
            let d = skip_spaces(row, k);
            return (d < row.len()).then_some(d);
        }
        k += 1;
    }
    None
}

struct Opt {
    marker: Option<usize>,
    /// Column of the number, the glyph or (no number) the label.
    col: usize,
    number: Option<u32>,
    choice: Choice,
}

fn option_row(rows: &[Vec<Cell>], r: usize) -> Option<Opt> {
    let row = &rows[r];
    let a = first_text(row)?;
    if a > 8 {
        return None;
    }
    let (marker, start) = if ch(row, a) == '❯' && ch(row, a + 1) == ' ' { (Some(a), skip_spaces(row, a + 1)) } else { (None, a) };
    if start > a + 3 || start >= row.len() {
        return None;
    }
    let (number, num, after) = if let Some((n, dot)) = number_at(row, start) {
        (Some(n), Some((start, dot)), skip_spaces(row, dot + 1))
    } else if ch(row, start) == '▸' && ch(row, start + 1) == ' ' {
        (None, Some((start, start)), skip_spaces(row, start + 1))
    } else if marker.is_some() && a > 0 && ch(row, start) != '/' {
        // A menu without numbers ("❯ No, exit"); column 0 is the prompt and a user message.
        (None, None, start)
    } else {
        return None;
    };
    let check = checkbox(row, after);
    let label = check.map_or(after, |(c, w, _)| skip_spaces(row, c + w));
    let desc = desc_after(row, label);
    Some(Opt { marker, col: start, number, choice: Choice { row: r, last: r, num, check, label, desc } })
}

fn finish(items: Vec<Choice>, marked: &[(usize, usize)]) -> Option<Menu> {
    match (items.len(), marked) {
        (2.., &[(selected, marker)]) => Some(Menu { first: items[0].row, last: items[items.len() - 1].last, marker, items, selected, right: None }),
        _ => None,
    }
}

/// Numbered menu from row r ("1."): numbers in order, "▸" entries, description rows, single blank rows.
fn numbered_menu(rows: &[Vec<Cell>], r: usize, col: usize) -> (Option<Menu>, usize) {
    let mut items: Vec<Choice> = Vec::new();
    let mut marked = Vec::new();
    let mut next = 1;
    let mut i = r;
    while i < rows.len() {
        match option_row(rows, i) {
            Some(o) if o.col == col && o.choice.num.is_some() && o.number.is_none_or(|n| n == next) => {
                if let Some(m) = o.marker {
                    marked.push((items.len(), m));
                }
                next += u32::from(o.number.is_some());
                items.push(o.choice);
                i += 1;
            }
            _ => match first_text(&rows[i]) {
                Some(a) if a > col && !items.is_empty() => {
                    items.last_mut().unwrap().last = i;
                    i += 1;
                }
                None if i + 1 < rows.len() && option_row(rows, i + 1).is_some_and(|o| o.col == col && o.choice.num.is_some()) => i += 1,
                _ => break,
            },
        }
    }
    (finish(items, &marked), i)
}

/// Menu without numbers around the marked row r: adjacent rows whose text starts at the label column.
fn plain_menu(rows: &[Vec<Cell>], r: usize, label: usize) -> Option<Menu> {
    let is_item = |i: usize| first_text(&rows[i]) == Some(label);
    let mut first = r;
    while first > 0 && is_item(first - 1) {
        first -= 1;
    }
    let mut last = r;
    while last + 1 < rows.len() && is_item(last + 1) {
        last += 1;
    }
    let items: Vec<Choice> = (first..=last)
        .map(|i| {
            let desc = desc_after(&rows[i], label);
            Choice { row: i, last: i, num: None, check: None, label, desc }
        })
        .collect();
    let marker = first_text(&rows[r])?;
    finish(items, &[(r - first, marker)])
}

pub fn menus(original: &[Vec<Cell>]) -> Vec<Menu> {
    let masked = mask_panels(original);
    let mut out = find_menus(&masked);
    for m in &mut out {
        m.right = (m.first..=m.last).filter_map(|r| panel_col(&original[r])).min();
    }
    out
}

fn find_menus(rows: &[Vec<Cell>]) -> Vec<Menu> {
    let mut out = Vec::new();
    let mut r = 0;
    while r < rows.len() {
        let Some(o) = option_row(rows, r) else {
            r += 1;
            continue;
        };
        if o.number == Some(1) {
            let (menu, end) = numbered_menu(rows, r, o.col);
            match menu {
                Some(m) => {
                    r = m.last + 1;
                    out.push(m);
                }
                None => r = end.max(r + 1),
            }
        } else if o.choice.num.is_none() && o.marker.is_some() {
            match plain_menu(rows, r, o.col) {
                Some(m) => {
                    // The rows above the marked one were skipped: they belong to this menu.
                    r = m.last + 1;
                    out.push(m);
                }
                None => r += 1,
            }
        } else {
            r += 1;
        }
    }
    out
}

/// Rows of the question right above a menu ("Do you want to proceed?"): up to 3 text rows
/// under a blank row, the last one ends with "?".
pub fn question(rows: &[Vec<Cell>], m: &Menu) -> Option<(usize, usize)> {
    let last = m.first.checked_sub(1)?;
    let end = rows[last].iter().rposition(|c| !c.c.is_whitespace() && c.c != '\0')?;
    if ch(&rows[last], end) != '?' {
        return None;
    }
    let mut first = last;
    while first > 0 && first_text(&rows[first - 1]).is_some() {
        if last - first >= 2 {
            return None;
        }
        first -= 1;
    }
    let head = ch(&rows[first], first_text(&rows[first])?);
    (!is_header_glyph(head) && head != '←').then_some((first, last))
}

fn is_header_glyph(c: char) -> bool {
    matches!(c, '☐' | '☒' | '☑' | '✔' | '✓')
}

/// The question tabs a few rows above a menu: a row that opens with "←" or a box glyph.
pub fn header_chips(rows: &[Vec<Cell>], menus: &[Menu]) -> Vec<HeaderChip> {
    let mut out = Vec::new();
    for m in menus {
        let from = m.first.saturating_sub(8);
        for (r, row) in rows.iter().enumerate().take(m.first).skip(from) {
            let Some(a) = first_text(row) else { continue };
            if !(ch(row, a) == '←' || is_header_glyph(ch(row, a))) {
                continue;
            }
            let mut i = a;
            while i < row.len() {
                if !(is_header_glyph(ch(row, i)) && ch(row, i + 1) == ' ' && ch(row, i + 2).is_alphanumeric()) {
                    i += 1;
                    continue;
                }
                // The label ends at a gap of two spaces, the next glyph or an arrow.
                let mut end = i + 2;
                while end + 1 < row.len() && !(ch(row, end + 1) == ' ' && ch(row, end + 2) == ' ') && !is_header_glyph(ch(row, end + 1)) && ch(row, end + 1) != '→' {
                    end += 1;
                }
                while ch(row, end) == ' ' {
                    end -= 1;
                }
                let active = matches!(row[i].bg, alacritty_terminal::vte::ansi::Color::Spec(_));
                out.push(HeaderChip { row: r, glyph: i, end, checked: ch(row, i) != '☐', active });
                i = end + 1;
            }
        }
    }
    out
}

/// Ordered list items ("1. text") outside code and menus: (row, first column, dot column).
pub fn numbered(rows: &[Vec<Cell>], skip: &[bool]) -> Vec<(usize, usize, usize)> {
    let mut out = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        if skip.get(r).copied().unwrap_or(false) {
            continue;
        }
        let Some(mut a) = first_text(row) else { continue };
        // A response can open on a list, right after Claude's bullet.
        if matches!(ch(row, a), '●' | '⏺') {
            let Some(b) = row.iter().skip(a + 1).position(|c| !c.c.is_whitespace() && c.c != '\0') else { continue };
            a += 1 + b;
        }
        if let Some((_, dot)) = number_at(row, a) {
            out.push((r, a, dot));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::vte::ansi::{Color, NamedColor};

    fn row(s: &str) -> Vec<Cell> {
        let mut r: Vec<Cell> = s
            .chars()
            .map(|c| Cell { c, fg: Color::Named(NamedColor::Foreground), bg: Color::Named(NamedColor::Background) })
            .collect();
        r.resize(110, Cell { c: ' ', fg: Color::Named(NamedColor::Foreground), bg: Color::Named(NamedColor::Background) });
        r
    }

    fn rows(lines: &[&str]) -> Vec<Vec<Cell>> {
        lines.iter().map(|s| row(s)).collect()
    }

    #[test]
    fn model_picker() {
        // Captured from Claude Code 2.1: two spaces after the number, a "▸" entry, descriptions in a column.
        let g = rows(&[
            "  Select model",
            "",
            "    1.  Default (recommended)  Opus 5.5 · Best for everyday, complex tasks",
            "  ❯ 2.  Opus 5.5 ✔             For complex work and everyday tasks",
            "    3.  Fable 5.2              For your toughest challenges",
            "    ▸   More models",
            "",
            "  ● High effort ←/→ to adjust",
        ]);
        let m = menus(&g);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].first, m[0].last, m[0].marker, m[0].selected, m[0].items.len()), (2, 5, 2, 1, 4));
        let it = &m[0].items[1];
        assert_eq!((it.num, it.label, it.desc), (Some((4, 5)), 8, Some(31)));
        assert_eq!(m[0].items[3].num, Some((4, 4)));
    }

    #[test]
    fn permission_menu() {
        let g = rows(&[" Do you want to proceed?", " ❯ 1. Yes", "   2. Yes, and don't ask again", "   3. No (esc)", "", " Esc to cancel"]);
        let m = menus(&g);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].first, m[0].last, m[0].marker, m[0].selected), (1, 3, 1, 0));
        assert_eq!((m[0].items[1].num, m[0].items[1].label), (Some((3, 4)), 6));
    }

    #[test]
    fn trust_menu_without_numbers() {
        let g = rows(&[" Security guide", "", " ❯ No, exit", "   Yes, I trust this folder", "", " Enter to confirm · Esc to cancel"]);
        let m = menus(&g);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].first, m[0].last, m[0].marker, m[0].selected), (2, 3, 1, 0));
        assert_eq!((m[0].items[1].num, m[0].items[1].label), (None, 3));
    }

    #[test]
    fn question_with_descriptions_and_checkboxes() {
        let g = rows(&["", "  1. [ ] Fast", "       Builds in one minute", "❯ 2. [✔] Safe", "       Runs every check", "  3. Type something."]);
        let m = menus(&g);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].first, m[0].last, m[0].selected), (1, 5, 1));
        assert_eq!(m[0].items[0].last, 2);
        assert_eq!(m[0].items[0].check, Some((5, 3, false)));
        assert_eq!(m[0].items[1].check, Some((5, 3, true)));
        assert_eq!(m[0].items[1].label, 9);
        assert_eq!(m[0].items[2].check, None);
    }

    #[test]
    fn question_with_a_preview_and_a_header() {
        let mut g = rows(&[
            " ☐ Police",
            "",
            " │ Quelle police ?",
            "",
            " ❯ 1. Inter + Mono (Recommandé)  ┌──────────────┐",
            "   2. JetBrains Mono partout     │ Good evening │",
            "                                 │ DW-42        │",
            "                                 └──────────────┘",
            "     Notes: mono partout",
        ]);
        for c in &mut g[0][1..9] {
            c.bg = Color::Spec(alacritty_terminal::vte::ansi::Rgb { r: 177, g: 185, b: 249 });
        }
        let m = menus(&g);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].first, m[0].last, m[0].right), (4, 5, Some(33)));
        assert_eq!(m[0].items[0].desc, None);
        let h = header_chips(&g, &m);
        assert_eq!(h.len(), 1);
        assert_eq!((h[0].row, h[0].glyph, h[0].end, h[0].checked, h[0].active), (0, 1, 8, false, true));
    }

    #[test]
    fn plain_list_and_prompt_are_not_menus() {
        let g = rows(&["⏺ 1. Read the file", "  2. Fix the bug", "  10. Ship", "", "❯ fix the tabs", "  and the menu"]);
        assert!(menus(&g).is_empty());
        assert_eq!(numbered(&g, &[]), vec![(0, 2, 3), (1, 2, 3), (2, 2, 4)]);
    }
}
