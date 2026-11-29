use crate::annotate::Cell;

/// A message typed while Claude works: its rows, then "⎿ Queued · ctrl+x ctrl+s to send now".
pub struct Queued {
    /// First row of the message; equal to `row` when the message is not on screen.
    pub first: usize,
    /// The status row.
    pub row: usize,
    /// Column where the message text starts.
    pub text_col: usize,
    /// "Queued".
    pub label: String,
    /// Key hints, compacted: "ctrl+x ctrl+s send now".
    pub hint: String,
}

fn first_text(row: &[Cell]) -> Option<usize> {
    row.iter().position(|c| !c.c.is_whitespace() && c.c != '\0')
}

fn text(row: &[Cell], from: usize) -> String {
    row.iter().skip(from).map(|c| if c.c == '\0' { ' ' } else { c.c }).collect::<String>().trim().to_string()
}

pub fn queued(rows: &[Vec<Cell>], skip: &[bool]) -> Vec<Queued> {
    // A message longer than this is cut: the walk up never eats a whole answer.
    const MAX_ROWS: usize = 12;
    let mut out = Vec::new();
    for (r, row) in rows.iter().enumerate() {
        if skip.get(r).copied().unwrap_or(false) {
            continue;
        }
        let Some(a) = first_text(row).filter(|&a| a <= 6 && matches!(row[a].c, '⎿' | '└')) else { continue };
        let rest = text(row, a + 1);
        if !rest.starts_with("Queued") {
            continue;
        }
        let mut parts = rest.split(" · ");
        let label = parts.next().unwrap_or("Queued").trim().to_string();
        let hint = parts.map(|p| p.trim().replace(" to ", " ")).collect::<Vec<_>>().join("  ·  ");
        let mut first = r;
        while first > 0 && r - first < MAX_ROWS {
            let prev = &rows[first - 1];
            let Some(b) = first_text(prev) else { break };
            if b > 8 || prev[b].c == '─' || prev[b].c == '⎿' || skip.get(first - 1).copied().unwrap_or(false) {
                break;
            }
            first -= 1;
            if prev[b].c == '❯' {
                break;
            }
        }
        let text_col = (first..r)
            .filter_map(|i| first_text(&rows[i]).map(|b| if rows[i][b].c == '❯' { b + 2 } else { b }))
            .min()
            .unwrap_or(a + 2);
        out.push(Queued { first, row: r, text_col, label, hint });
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
    fn queued_message() {
        let rows: Vec<_> = ["⏺ Done.", "", "❯ build the installer", "  et mettre a jour le release binary", "  ⎿ Queued · ctrl+x ctrl+s to send now", ""]
            .iter()
            .map(|s| row(s))
            .collect();
        let q = queued(&rows, &[]);
        assert_eq!(q.len(), 1);
        assert_eq!((q[0].first, q[0].row, q[0].text_col), (2, 4, 2));
        assert_eq!((q[0].label.as_str(), q[0].hint.as_str()), ("Queued", "ctrl+x ctrl+s send now"));
    }
}
