//! Claude's box-drawn tables ("┌─┬─┐ │ ├─┼─┤ └─┴─┘"), found so they can be drawn as cards:
//! borders hidden, a tinted header, striped rows and faint column lines.
use crate::annotate::Cell;

pub struct Table {
    /// Rows of the top and bottom borders.
    pub top: usize,
    pub bottom: usize,
    /// Columns of the outer left and right borders.
    pub left: usize,
    pub right: usize,
    /// Columns of the inner column lines.
    pub seps: Vec<usize>,
    /// Content rows of the header, before the first separator: [first, last].
    pub header: (usize, usize),
    /// Content rows of each body row, a wrapped row spans several: [first, last].
    pub rows: Vec<(usize, usize)>,
    /// Raw Markdown ("| a | b |" over "|---|---|"): `top` and `bottom` are the first and last text rows.
    pub markdown: bool,
    /// Cut off at the bottom of the view: `bottom` is its last content row, not a border.
    pub open: bool,
}

fn ch(row: &[Cell], i: usize) -> char {
    row.get(i).map_or(' ', |c| if c.c == '\0' { ' ' } else { c.c })
}

/// (first, last) columns of the non-blank text.
fn span(row: &[Cell]) -> Option<(usize, usize)> {
    let a = row.iter().position(|c| !c.c.is_whitespace() && c.c != '\0')?;
    let b = row.iter().rposition(|c| !c.c.is_whitespace() && c.c != '\0')?;
    Some((a, b))
}

/// A border row from `left` to `right`: corners or tees at both ends, lines and tees between.
fn border(row: &[Cell], left: usize, right: usize, ends: (char, char), tee: char) -> bool {
    span(row) == Some((left, right))
        && ch(row, left) == ends.0
        && ch(row, right) == ends.1
        && (left + 1..right).all(|i| matches!(ch(row, i), '─' | '━') || ch(row, i) == tee)
}

fn tees(row: &[Cell], left: usize, right: usize, tee: char) -> Vec<usize> {
    (left + 1..right).filter(|&i| ch(row, i) == tee).collect()
}

pub fn tables(rows: &[Vec<Cell>]) -> Vec<Table> {
    let mut out = Vec::new();
    let mut r = 0;
    while r < rows.len() {
        let Some((left, right)) = span(&rows[r]).filter(|&(a, b)| b > a + 2) else {
            r += 1;
            continue;
        };
        if !border(&rows[r], left, right, ('┌', '┐'), '┬') {
            r += 1;
            continue;
        }
        let seps = tees(&rows[r], left, right, '┬');
        // A content row has "│" at both edges and on every column line.
        let content = |row: &[Cell]| ch(row, left) == '│' && ch(row, right) == '│' && seps.iter().all(|&s| ch(row, s) == '│');
        let mut groups: Vec<(usize, usize)> = Vec::new();
        let mut header: Option<(usize, usize)> = None;
        let mut start: Option<usize> = None;
        let mut bottom = None;
        let mut i = r + 1;
        while i < rows.len() {
            let row = &rows[i];
            if content(row) {
                start.get_or_insert(i);
            } else if border(row, left, right, ('├', '┤'), '┼') || border(row, left, right, ('└', '┘'), '┴') {
                let Some(s) = start.take() else { break };
                if header.is_none() && groups.is_empty() && ch(row, left) == '├' {
                    header = Some((s, i - 1));
                } else {
                    groups.push((s, i - 1));
                }
                if ch(row, left) == '└' {
                    bottom = Some(i);
                    break;
                }
            } else {
                break;
            }
            i += 1;
        }
        // Claude cuts a long table at the bottom of the view: keep it a card when the header is complete.
        let mut open = false;
        if bottom.is_none() && header.is_some() {
            // A separator drawn short is the last row of the table.
            let cut = i < rows.len()
                && ch(&rows[i], left) == '├'
                && span(&rows[i]).is_some_and(|(a, b)| a == left && (a..=b).all(|c| matches!(ch(&rows[i], c), '─' | '━' | '├' | '┼')));
            let end = if cut { i } else { i - 1 };
            if let Some(s) = start {
                groups.push((s, i - 1));
                bottom = Some(end);
                open = !cut;
            } else if !groups.is_empty() {
                bottom = Some(end);
            }
        }
        match (bottom, header) {
            (Some(bottom), Some(header)) => {
                out.push(Table { top: r, bottom, left, right, seps, header, rows: groups, markdown: false, open });
                r = bottom + 1;
            }
            // A box without a header separator is a drawing, not a table.
            _ => r += 1,
        }
    }
    out.extend(markdown_tables(rows));
    out
}

/// Raw Markdown tables: a "| a | b |" header, a "|---|:--|" separator with its pipes in the same
/// columns, then at least one body row. The pipes of the header give the column lines.
fn markdown_tables(rows: &[Vec<Cell>]) -> Vec<Table> {
    let mut out = Vec::new();
    let mut r = 0;
    while r + 2 < rows.len() {
        let Some((left, right)) = span(&rows[r]).filter(|&(a, b)| b > a + 2) else {
            r += 1;
            continue;
        };
        let seps = tees(&rows[r], left, right, '|');
        let pipes = |row: &[Cell]| {
            span(row) == Some((left, right)) && ch(row, left) == '|' && ch(row, right) == '|' && seps.iter().all(|&s| ch(row, s) == '|')
        };
        let rule = |row: &[Cell]| {
            pipes(row)
                && (left..=right).all(|i| matches!(ch(row, i), '|' | '-' | ':' | ' '))
                && (left..=right).filter(|&i| ch(row, i) == '|').count() == seps.len() + 2
                && (left..=right).any(|i| ch(row, i) == '-')
        };
        if !pipes(&rows[r]) || !rule(&rows[r + 1]) {
            r += 1;
            continue;
        }
        let body: Vec<usize> = (r + 2..rows.len()).take_while(|&i| pipes(&rows[i]) && !rule(&rows[i])).collect();
        let Some(&last) = body.last() else {
            r += 1;
            continue;
        };
        out.push(Table { top: r, bottom: last, left, right, seps, header: (r, r), rows: body.iter().map(|&i| (i, i)).collect(), markdown: true, open: false });
        r = last + 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::vte::ansi::{Color, NamedColor};

    fn grid(lines: &[&str]) -> Vec<Vec<Cell>> {
        lines
            .iter()
            .map(|s| {
                let mut r: Vec<Cell> = s
                    .chars()
                    .map(|c| Cell { c, fg: Color::Named(NamedColor::Foreground), bg: Color::Named(NamedColor::Background) })
                    .collect();
                r.resize(60, Cell { c: ' ', fg: Color::Named(NamedColor::Foreground), bg: Color::Named(NamedColor::Background) });
                r
            })
            .collect()
    }

    #[test]
    fn claude_table() {
        let g = grid(&[
            "  ┌────────┬───────┐",
            "  │ Mesure │ Écart │",
            "  ├────────┼───────┤",
            "  │ Downs  │ 0 %   │",
            "  ├────────┼───────┤",
            "  │ Kills  │ -1 %  │",
            "  │ d'IA   │       │",
            "  └────────┴───────┘",
        ]);
        let t = tables(&g);
        assert_eq!(t.len(), 1);
        let t = &t[0];
        assert_eq!((t.top, t.bottom, t.left, t.right, t.seps.clone()), (0, 7, 2, 19, vec![11]));
        assert_eq!(t.header, (1, 1));
        assert_eq!(t.rows, vec![(3, 3), (5, 6)]);
    }

    #[test]
    fn markdown_table() {
        let g = grid(&[
            "  | Variant     | Durée  |",
            "  |-------------|:------:|",
            "  | Vault       | 0,55 s |",
            "  | Mantle High | 1,0 s  |",
            "  next paragraph",
        ]);
        let t = tables(&g);
        assert_eq!(t.len(), 1);
        let t = &t[0];
        assert!(t.markdown);
        assert_eq!((t.top, t.bottom, t.left, t.right, t.seps.clone()), (0, 3, 2, 25, vec![16]));
        assert_eq!(t.header, (0, 0));
        assert_eq!(t.rows, vec![(2, 2), (3, 3)]);
        // A pipe line without a separator row is not a table.
        assert!(tables(&grid(&["| a | b |", "| c | d |"])).is_empty());
    }

    #[test]
    fn cut_table() {
        let g = grid(&[
            "  ┌────────┬───────┐",
            "  │ Mesure │ Écart │",
            "  ├────────┼───────┤",
            "  │ Downs  │ 0 %   │",
            "  ├────────┼───────┤",
            "  │ Kills  │ -1 %  │",
        ]);
        let t = tables(&g);
        assert_eq!(t.len(), 1);
        assert!(t[0].open);
        assert_eq!((t[0].bottom, t[0].rows.clone()), (5, vec![(3, 3), (5, 5)]));
        // Cut on a separator drawn short: it ends the table.
        let g = grid(&[
            "  ┌────────┬───────┐",
            "  │ Mesure │ Écart │",
            "  ├────────┼───────┤",
            "  │ Downs  │ 0 %   │",
            "  ├────────┼──",
            "esc interrupt",
        ]);
        let t = tables(&g);
        assert_eq!(t.len(), 1);
        assert!(!t[0].open);
        assert_eq!((t[0].bottom, t[0].rows.clone()), (4, vec![(3, 3)]));
    }

    #[test]
    fn drawing_box_is_not_a_table() {
        let g = grid(&["┌──────┐", "│ text │", "└──────┘"]);
        assert!(tables(&g).is_empty());
    }
}
