//! Keeps the user's selection while the app redraws.
//! alacritty_terminal drops a selection when a line under it is erased, and Claude Code erases then
//! writes again its prompt and spinner many times a second. The selection is kept here with its text,
//! and goes back over that text, at the same place or a few rows away.
use std::time::{Duration, Instant};

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Line, Point, Side};
use alacritty_terminal::index::Column;
use alacritty_terminal::selection::{Selection, SelectionRange, SelectionType};
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::Term;

/// A selection whose text stays off the screen this long is dropped.
const LOST_FOR: Duration = Duration::from_secs(3);
/// Above this size the text is not compared on each redraw: such a selection is in the scrollback,
/// which the app does not erase.
const MAX_TEXT: usize = 64 * 1024;

pub struct Kept {
    ty: SelectionType,
    /// The end where the drag started, and the end that follows the mouse.
    anchor: (Point, Side),
    end: (Point, Side),
    pub text: String,
    /// First line of the selection on screen at the last check: tells how far a scroll moved it.
    first: Option<Line>,
    lost_at: Option<Instant>,
}

impl Kept {
    /// Starts a selection at `anchor` and writes it to the terminal.
    pub fn start<T>(term: &mut Term<T>, ty: SelectionType, anchor: (Point, Side)) -> Self {
        let mut kept = Self { ty, anchor, end: anchor, text: String::new(), first: None, lost_at: None };
        kept.extend(term, anchor);
        kept
    }

    /// Moves the free end, as a drag does, and writes the selection to the terminal.
    pub fn extend<T>(&mut self, term: &mut Term<T>, end: (Point, Side)) {
        self.end = end;
        let sel = self.build(0);
        self.first = sel.to_range(term).map(|r| r.start.line);
        term.selection = Some(sel);
        self.text = term.selection_to_string().unwrap_or_default();
        self.lost_at = None;
    }

    fn build(&self, d: i32) -> Selection {
        let mut sel = Selection::new(self.ty, shift(self.anchor.0, d), self.anchor.1);
        sel.update(shift(self.end.0, d), self.end.1);
        sel
    }

    fn move_by(&mut self, d: i32) {
        self.anchor.0 = shift(self.anchor.0, d);
        self.end.0 = shift(self.end.0, d);
    }

    /// Puts the selection back over its text after the app wrote to the terminal.
    /// Returns false when the text has been gone for LOST_FOR: the caller then drops it.
    pub fn restore<T>(&mut self, term: &mut Term<T>, now: Instant) -> bool {
        if self.text.is_empty() || self.text.len() > MAX_TEXT {
            return true;
        }
        // Still there: a scroll may have moved it, so the kept ends follow.
        if let Some(range) = term.selection.as_ref().and_then(|s| s.to_range(term))
            && term.selection_to_string().as_deref() == Some(self.text.as_str())
        {
            if let Some(first) = self.first {
                self.move_by(range.start.line.0 - first.0);
            }
            self.first = Some(range.start.line);
            self.lost_at = None;
            return true;
        }
        // Erased or moved: look for the text at the same place, then one row up, one row down, and so on.
        let (top, bottom) = (term.topmost_line().0, term.bottommost_line().0);
        let (lo, hi) = (self.anchor.0.line.0.min(self.end.0.line.0), self.anchor.0.line.0.max(self.end.0.line.0));
        let reach = term.screen_lines() as i32;
        for k in 0..=2 * reach {
            let d = if k % 2 == 0 { -(k / 2) } else { k / 2 + 1 };
            if lo + d < top || hi + d > bottom {
                continue;
            }
            let sel = self.build(d);
            term.selection = Some(sel);
            if term.selection_to_string().as_deref() == Some(self.text.as_str()) {
                self.move_by(d);
                self.first = term.selection.as_ref().and_then(|s| s.to_range(term)).map(|r| r.start.line);
                self.lost_at = None;
                return true;
            }
        }
        // Not on screen: maybe a frame half written. Show nothing, and wait a little before giving up.
        term.selection = None;
        now.duration_since(*self.lost_at.get_or_insert(now)) < LOST_FOR
    }
}

fn shift(p: Point, d: i32) -> Point {
    Point::new(Line(p.line.0 + d), p.column)
}

/// Text of a selection for the clipboard. Rows lose their trailing blanks.
/// A row joins the next one only when the terminal wrapped it: its last cell holds text. A row that ends
/// in blanks was padded by the app, and a line break follows it.
/// `prompt` holds the first and last text lines of Claude's prompt: there, rows also lose the 2 cells of
/// "❯ ", and a row that Claude wrapped itself (the next word would not fit) joins the next one with a space.
pub fn copy_text<T>(term: &Term<T>, range: SelectionRange, prompt: Option<(Line, Line)>) -> String {
    let grid = term.grid();
    let cols = grid.columns();
    let in_prompt = |l: Line| prompt.is_some_and(|(a, b)| l >= a && l <= b);
    let text = |l: Line, from: usize, to: usize| -> String {
        let row = &grid[l];
        let mut s = String::new();
        for c in from..=to.min(cols - 1) {
            let cell = &row[Column(c)];
            if cell.flags.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            s.push(if cell.c == '\0' { ' ' } else { cell.c });
            s.extend(cell.zerowidth().into_iter().flatten());
        }
        s.trim_end().to_string()
    };
    let mut out = String::new();
    for line in range.start.line.0..=range.end.line.0 {
        let l = Line(line);
        let lead = if in_prompt(l) { 2 } else { 0 };
        let from = if l == range.start.line { range.start.column.0 } else { 0 }.max(lead);
        let to = if l == range.end.line { range.end.column.0 } else { cols - 1 };
        if l > range.start.line {
            let prev = Line(l.0 - 1);
            let last = &grid[Line(prev.0)][Column(cols - 1)];
            let wrapped = last.flags.contains(Flags::WRAPLINE) && !last.c.is_whitespace() && last.c != '\0';
            let word = |s: &str| s.split_whitespace().next().map_or(0, |w| w.chars().count());
            let claude_wrapped = in_prompt(prev) && in_prompt(l) && {
                let (before, after) = (text(prev, 2, cols - 1).chars().count(), word(&text(l, 2, cols - 1)));
                before > 0 && after > 0 && before + 1 + after > cols.saturating_sub(5)
            };
            out.push_str(if wrapped {
                ""
            } else if claude_wrapped {
                " "
            } else {
                "\n"
            });
        }
        if from <= to {
            out.push_str(&text(l, from, to));
        }
    }
    // Blank rows at the end of a drag are not text.
    out.truncate(out.trim_end().len());
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::index::Column;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(text: &str) -> (Term<VoidListener>, Processor) {
        let mut term = Term::new(Config::default(), &TermSize::new(20, 6), VoidListener);
        let mut parser = Processor::new();
        parser.advance(&mut term, text.as_bytes());
        (term, parser)
    }

    fn select_def<T>(term: &mut Term<T>, line: i32) -> Kept {
        let mut kept = Kept::start(term, SelectionType::Simple, (Point::new(Line(line), Column(4)), Side::Left));
        kept.extend(term, (Point::new(Line(line), Column(6)), Side::Right));
        kept
    }

    #[test]
    fn survives_a_redraw_in_place() {
        let (mut term, mut parser) = term("top\r\nabc def\r\nend");
        let mut kept = select_def(&mut term, 1);
        assert_eq!(kept.text, "def");
        // Erase the line and write it again, as Claude Code does.
        parser.advance(&mut term, b"\x1b[2;1H\x1b[2Kabc def");
        assert!(term.selection.is_none(), "alacritty drops the selection on erase");
        assert!(kept.restore(&mut term, Instant::now()));
        assert_eq!(term.selection_to_string().as_deref(), Some("def"));
    }

    #[test]
    fn follows_text_that_moved_down() {
        let (mut term, mut parser) = term("top\r\nabc def\r\nend");
        let mut kept = select_def(&mut term, 1);
        // A new row pushes the text one row down.
        parser.advance(&mut term, b"\x1b[2;1H\x1b[2Knew\r\n\x1b[2Kabc def\r\n\x1b[2Kend");
        assert!(kept.restore(&mut term, Instant::now()));
        assert_eq!(term.selection_to_string().as_deref(), Some("def"));
        // The kept ends moved with it: the next erase finds it at once.
        parser.advance(&mut term, b"\x1b[3;1H\x1b[2Kabc def");
        assert!(kept.restore(&mut term, Instant::now()));
        assert_eq!(term.selection_to_string().as_deref(), Some("def"));
    }

    #[test]
    fn drops_text_that_is_gone() {
        let (mut term, mut parser) = term("top\r\nabc def\r\nend");
        let mut kept = select_def(&mut term, 1);
        parser.advance(&mut term, b"\x1b[2;1H\x1b[2Kother");
        let now = Instant::now();
        assert!(kept.restore(&mut term, now), "kept for a while: the frame may be half written");
        assert!(term.selection.is_none());
        assert!(!kept.restore(&mut term, now + LOST_FOR + Duration::from_millis(1)));
    }

    fn copy(term: &Term<VoidListener>, a: (i32, usize), b: (i32, usize), prompt: Option<(i32, i32)>) -> String {
        let r = SelectionRange::new(Point::new(Line(a.0), Column(a.1)), Point::new(Line(b.0), Column(b.1)), false);
        copy_text(term, r, prompt.map(|(x, y)| (Line(x), Line(y))))
    }

    #[test]
    fn padded_rows_copy_as_lines() {
        // Claude pads its rows to the full width: the terminal wraps, yet each row is a line.
        let pad = |s: &str| format!("{s:<20}");
        let (padded, _) = term(&format!("{}{}end", pad("one"), pad("two")));
        assert_eq!(copy(&padded, (0, 0), (2, 19), None), "one\ntwo\nend");
        assert_eq!(copy(&padded, (0, 0), (5, 19), None), "one\ntwo\nend", "blank rows at the end are dropped");
        // A row the terminal wrapped mid-text joins the next one.
        let (wrapped, _) = term("abcdefghijklmnopqrstuvwxyz");
        assert_eq!(copy(&wrapped, (0, 0), (1, 19), None), "abcdefghijklmnopqrstuvwxyz");
    }

    #[test]
    fn prompt_rows_lose_their_lead() {
        let (t, _) = term("\u{276f} first\r\n  second\r\n    indented");
        assert_eq!(copy(&t, (0, 0), (2, 19), Some((0, 2))), "first\nsecond\n  indented");
        // Started inside the text: the first row starts there.
        assert_eq!(copy(&t, (0, 4), (1, 19), Some((0, 2))), "rst\nsecond");
    }

    #[test]
    fn prompt_rows_claude_wrapped_join_with_a_space() {
        // 20 columns: Claude wraps "aaaa bbbb cccc dddd" before "eeee", which would not fit.
        let (t, _) = term("\u{276f} aaaa bbbb cccc\r\n  eeee\r\n  short\r\n  next");
        assert_eq!(copy(&t, (0, 0), (3, 19), Some((0, 3))), "aaaa bbbb cccc eeee\nshort\nnext");
    }

    #[test]
    fn overwritten_text_is_not_shown_selected() {
        let (mut term, mut parser) = term("top\r\nabc def\r\nend");
        let mut kept = select_def(&mut term, 1);
        // Written over without an erase: alacritty keeps a selection over the wrong text.
        parser.advance(&mut term, b"\x1b[2;1Habc xyz");
        assert!(term.selection.is_some());
        assert!(kept.restore(&mut term, Instant::now()));
        assert!(term.selection.is_none());
    }
}
