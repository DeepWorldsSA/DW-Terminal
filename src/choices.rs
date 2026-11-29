use crate::annotate::Cell;

/// One option of a Claude selection menu: "❯ 1. [ ] Label", with its description rows.
pub struct Choice {
    pub row: usize,
    /// Last row of the option, description included.
    pub last: usize,
    /// Columns of the number and its dot.
    pub num: (usize, usize),
    /// Column of a checkbox ("[ ]", "[✔]", "☐", "☒") and its width in cells, with its state.
    pub check: Option<(usize, usize, bool)>,
    /// Column where the label text starts.
    pub label: usize,
}

/// A numbered menu with exactly one option under the "❯" marker.
pub struct Menu {
    pub first: usize,
    pub last: usize,
    /// Column of the "❯" marker.
    pub marker: usize,
    pub items: Vec<Choice>,
    pub selected: usize,
}

fn ch(row: &[Cell], i: usize) -> char {
    row.get(i).map_or(' ', |c| if c.c == '\0' { ' ' } else { c.c })
}

fn first_text(row: &[Cell]) -> Option<usize> {
    row.iter().position(|c| !c.c.is_whitespace() && c.c != '\0')
}

/// "N. " at column i: returns (number, column of the dot).
fn number_at(row: &[Cell], i: usize) -> Option<(u32, usize)> {
    let mut j = i;
    while ch(row, j).is_ascii_digit() && j - i < 3 {
        j += 1;
    }
    if j == i || ch(row, j) != '.' || ch(row, j + 1) != ' ' || ch(row, j + 2) == ' ' {
        return None;
    }
    let n: String = (i..j).map(|k| ch(row, k)).collect();
    Some((n.parse().ok()?, j))
}

/// (marker column, number, number span) of an option row.
fn option_row(row: &[Cell]) -> Option<(Option<usize>, u32, (usize, usize))> {
    let a = first_text(row)?;
    if a > 8 {
        return None;
    }
    let (marker, start) = if ch(row, a) == '❯' && ch(row, a + 1) == ' ' { (Some(a), a + 2) } else { (None, a) };
    let (n, dot) = number_at(row, start)?;
    Some((marker, n, (start, dot)))
}

/// A checkbox right after the number: (column, width, checked).
fn checkbox(row: &[Cell], i: usize) -> Option<(usize, usize, bool)> {
    match ch(row, i) {
        '[' if ch(row, i + 2) == ']' && ch(row, i + 3) == ' ' => Some((i, 3, ch(row, i + 1) != ' ')),
        '☐' | '□' if ch(row, i + 1) == ' ' => Some((i, 1, false)),
        '☒' | '☑' | '■' if ch(row, i + 1) == ' ' => Some((i, 1, true)),
        _ => None,
    }
}

pub fn menus(rows: &[Vec<Cell>]) -> Vec<Menu> {
    let mut out = Vec::new();
    let mut r = 0;
    while r < rows.len() {
        let Some((_, 1, (col, _))) = option_row(&rows[r]) else {
            r += 1;
            continue;
        };
        let mut items: Vec<Choice> = Vec::new();
        let mut marked: Vec<(usize, usize)> = Vec::new();
        let mut i = r;
        while i < rows.len() {
            match option_row(&rows[i]) {
                Some((marker, n, num)) if num.0 == col && n as usize == items.len() + 1 => {
                    if let Some(m) = marker {
                        marked.push((items.len(), m));
                    }
                    let after = num.1 + 2;
                    let check = checkbox(&rows[i], after);
                    let label = check.map_or(after, |(c, w, _)| c + w + 1);
                    items.push(Choice { row: i, last: i, num, check, label });
                    i += 1;
                }
                // A description row is indented past the number; one blank row may separate options.
                _ => match first_text(&rows[i]) {
                    Some(a) if a > col && !items.is_empty() => {
                        items.last_mut().unwrap().last = i;
                        i += 1;
                    }
                    None if i + 1 < rows.len() && option_row(&rows[i + 1]).is_some_and(|o| o.2 .0 == col) => i += 1,
                    _ => break,
                },
            }
        }
        match (items.len(), marked.as_slice()) {
            (2.., &[(selected, marker)]) => {
                let (first, last) = (items[0].row, items[items.len() - 1].last);
                out.push(Menu { first, last, marker, items, selected });
                r = last + 1;
            }
            _ => r = i.max(r + 1),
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
        r.resize(80, Cell { c: ' ', fg: Color::Named(NamedColor::Foreground), bg: Color::Named(NamedColor::Background) });
        r
    }

    #[test]
    fn permission_menu() {
        let rows: Vec<_> = [" Do you want to proceed?", " ❯ 1. Yes", "   2. Yes, and don't ask again", "   3. No (esc)", "", " Esc to cancel"]
            .iter()
            .map(|s| row(s))
            .collect();
        let m = menus(&rows);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].first, m[0].last, m[0].marker, m[0].selected), (1, 3, 1, 0));
        assert_eq!(m[0].items[1].num, (3, 4));
        assert_eq!(m[0].items[1].label, 6);
    }

    #[test]
    fn question_with_descriptions_and_checkboxes() {
        let rows: Vec<_> = ["", "  1. [ ] Fast", "       Builds in one minute", "❯ 2. [✔] Safe", "       Runs every check", "  3. Type something."]
            .iter()
            .map(|s| row(s))
            .collect();
        let m = menus(&rows);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].first, m[0].last, m[0].selected), (1, 5, 1));
        assert_eq!(m[0].items[0].last, 2);
        assert_eq!(m[0].items[0].check, Some((5, 3, false)));
        assert_eq!(m[0].items[1].check, Some((5, 3, true)));
        assert_eq!(m[0].items[1].label, 9);
        assert_eq!(m[0].items[2].check, None);
    }

    #[test]
    fn plain_list_is_not_a_menu() {
        let rows: Vec<_> = ["⏺ 1. Read the file", "  2. Fix the bug", "  10. Ship"].iter().map(|s| row(s)).collect();
        assert!(menus(&rows).is_empty());
        assert_eq!(numbered(&rows, &[]), vec![(0, 2, 3), (1, 2, 3), (2, 2, 4)]);
    }
}
