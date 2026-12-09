//! Live view frames. The PC that runs a conversation turns its screen into ANSI text; a viewer feeds
//! that text to a terminal that has no process. Frame plain text: "DWM1" | cols u16 LE | rows u16 LE |
//! ANSI bytes. The first frame and each key frame repaint everything, scrollback included; the others
//! push the lines that scrolled out, then repaint the rows that changed.
use std::io::Write as _;

use alacritty_terminal::Term;
use alacritty_terminal::grid::{Dimensions, Row};
use alacritty_terminal::index::{Column, Line};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::{Cell, Flags};
use alacritty_terminal::vte::ansi::{Color, NamedColor};

pub const MAGIC: &[u8; 4] = b"DWM1";
/// Largest screen a frame may set: a bigger one would take the memory of the viewer.
const MAX_COLS: usize = 1000;
const MAX_ROWS: usize = 500;
/// Scrollback lines a key frame carries, and the most a frame pushes before it becomes a key frame.
const KEY_HISTORY: usize = 2000;

const STYLE: Flags = Flags::BOLD
    .union(Flags::DIM)
    .union(Flags::ITALIC)
    .union(Flags::ALL_UNDERLINES)
    .union(Flags::INVERSE)
    .union(Flags::HIDDEN)
    .union(Flags::STRIKEOUT);

#[derive(Default)]
pub struct Encoder {
    started: bool,
    cols: usize,
    rows: usize,
    shift: usize,
    /// Scrollback of the frame, the host rows above it included, at the last frame.
    history: usize,
    lines: Vec<Vec<u8>>,
    cursor: Option<(usize, usize)>,
    modes: (bool, bool),
    title: String,
}

impl Encoder {
    /// The next frame and whether it is a key frame, or None when the screen did not change. `rows`:
    /// height the viewer shows, the bottom of the host screen; 0 or more than the host has: all of it.
    pub fn frame<T>(&mut self, term: &Term<T>, title: &str, rows: usize, key: bool) -> Option<(Vec<u8>, bool)> {
        let grid = term.grid();
        let (host_rows, cols) = (grid.screen_lines(), grid.columns());
        let rows = if rows == 0 || rows > host_rows { host_rows } else { rows };
        let shift = host_rows - rows;
        let history = grid.history_size() + shift;
        let line = |v: i32| &grid[Line(v + shift as i32)];
        let mut key = key || !self.started || cols != self.cols || rows != self.rows || shift != self.shift || history < self.history;
        if !key && history - self.history > KEY_HISTORY {
            key = true;
        }
        let mut out = Vec::new();
        if key {
            self.started = true;
            (self.cols, self.rows, self.shift) = (cols, rows, shift);
            out.extend_from_slice(b"\x1b[0m\x1b[r\x1b[H\x1b[2J\x1b[3J");
            let back = history.min(KEY_HISTORY) as i32;
            self.lines = Vec::with_capacity(rows);
            for v in -back..rows as i32 {
                if v > -back {
                    out.extend_from_slice(b"\r\n");
                }
                let (text, full) = render(line(v), cols);
                out.extend_from_slice(&text);
                if !full {
                    out.extend_from_slice(b"\x1b[K");
                }
                if v >= 0 {
                    self.lines.push(text);
                }
            }
            self.cursor = Some((usize::MAX, usize::MAX));
            self.modes = (!self.modes.0, !self.modes.1);
            self.title.clear();
        } else {
            // Each line that left the screen goes through the top row, then a line feed at the bottom
            // pushes it into the viewer's scrollback.
            let pushed = history - self.history;
            if pushed > 0 {
                out.extend_from_slice(b"\x1b[0m");
            }
            for v in -(pushed as i32)..0 {
                let (text, full) = render(line(v), cols);
                out.extend_from_slice(b"\x1b[H");
                out.extend_from_slice(&text);
                if !full {
                    out.extend_from_slice(b"\x1b[K");
                }
                let _ = write!(out, "\x1b[{rows};1H");
                out.push(b'\n');
            }
            let gone = pushed.min(rows);
            self.lines.drain(..gone);
            self.lines.resize(rows, Vec::new());
            for (r, cached) in self.lines.iter_mut().enumerate() {
                let (text, full) = render(line(r as i32), cols);
                if text != *cached {
                    let _ = write!(out, "\x1b[{};1H", r + 1);
                    out.extend_from_slice(&text);
                    if !full {
                        out.extend_from_slice(b"\x1b[K");
                    }
                    *cached = text;
                }
            }
        }
        self.history = history;

        let mode = term.mode();
        let modes = (mode.contains(TermMode::APP_CURSOR), mode.contains(TermMode::BRACKETED_PASTE));
        if modes.0 != self.modes.0 {
            out.extend_from_slice(if modes.0 { b"\x1b[?1h" } else { b"\x1b[?1l" });
        }
        if modes.1 != self.modes.1 {
            out.extend_from_slice(if modes.1 { b"\x1b[?2004h" } else { b"\x1b[?2004l" });
        }
        self.modes = modes;

        let title: String = title.chars().filter(|c| !c.is_control()).take(256).collect();
        if title != self.title {
            let _ = write!(out, "\x1b]2;{title}\x07");
            self.title = title;
        }

        let point = grid.cursor.point;
        let cursor = (mode.contains(TermMode::SHOW_CURSOR) && point.line.0 >= shift as i32).then(|| ((point.line.0 - shift as i32) as usize, point.column.0));
        if cursor != self.cursor || !out.is_empty() {
            match cursor {
                Some((l, c)) => {
                    let _ = write!(out, "\x1b[{};{}H", l + 1, c + 1);
                }
                None => out.extend_from_slice(b"\x1b[?25l"),
            }
            if cursor.is_some() && self.cursor.is_none_or(|c| c == (usize::MAX, usize::MAX)) {
                out.extend_from_slice(b"\x1b[?25h");
            }
            self.cursor = cursor;
        }
        if out.is_empty() {
            return None;
        }
        let mut frame = Vec::with_capacity(out.len() + 8);
        frame.extend_from_slice(MAGIC);
        frame.extend_from_slice(&(cols.min(u16::MAX as usize) as u16).to_le_bytes());
        frame.extend_from_slice(&(rows.min(u16::MAX as usize) as u16).to_le_bytes());
        frame.extend_from_slice(&out);
        Some((frame, key))
    }
}

/// Size and ANSI text of a frame.
pub fn parse(frame: &[u8]) -> Option<(usize, usize, &[u8])> {
    let rest = frame.strip_prefix(MAGIC.as_slice())?;
    if rest.len() < 4 {
        return None;
    }
    let cols = u16::from_le_bytes([rest[0], rest[1]]) as usize;
    let rows = u16::from_le_bytes([rest[2], rest[3]]) as usize;
    ((1..=MAX_COLS).contains(&cols) && (1..=MAX_ROWS).contains(&rows)).then_some((cols, rows, &rest[4..]))
}

fn blank(c: &Cell) -> bool {
    (c.c == ' ' || c.c == '\0')
        && c.bg == Color::Named(NamedColor::Background)
        && !c.flags.intersects(Flags::INVERSE | Flags::ALL_UNDERLINES | Flags::STRIKEOUT | Flags::WIDE_CHAR_SPACER)
        && c.zerowidth().is_none()
}

/// ANSI text of a row from column 0, without the trailing blanks. `full`: it reaches the last column,
/// so no erase may follow (the cursor waits on that column, an erase would clear it).
fn render(row: &Row<Cell>, cols: usize) -> (Vec<u8>, bool) {
    let end = (0..cols).rposition(|i| !blank(&row[Column(i)])).map_or(0, |i| i + 1);
    let mut out = Vec::new();
    let plain = (Color::Named(NamedColor::Foreground), Color::Named(NamedColor::Background), Flags::empty());
    let mut style = plain;
    let mut buf = [0u8; 4];
    for i in 0..end {
        let cell = &row[Column(i)];
        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            continue;
        }
        let s = (cell.fg, cell.bg, cell.flags & STYLE);
        if s != style {
            sgr(&mut out, s);
            style = s;
        }
        let c = if cell.c == '\0' || cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) { ' ' } else { cell.c };
        out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
        for z in cell.zerowidth().unwrap_or_default() {
            out.extend_from_slice(z.encode_utf8(&mut buf).as_bytes());
        }
    }
    if style != plain {
        out.extend_from_slice(b"\x1b[0m");
    }
    (out, end == cols)
}

fn sgr(out: &mut Vec<u8>, (fg, bg, flags): (Color, Color, Flags)) {
    out.extend_from_slice(b"\x1b[0");
    for (f, code) in [
        (Flags::BOLD, "1"),
        (Flags::DIM, "2"),
        (Flags::ITALIC, "3"),
        (Flags::ALL_UNDERLINES, "4"),
        (Flags::INVERSE, "7"),
        (Flags::HIDDEN, "8"),
        (Flags::STRIKEOUT, "9"),
    ] {
        if flags.intersects(f) {
            let _ = write!(out, ";{code}");
        }
    }
    color(out, fg, 30);
    color(out, bg, 40);
    out.push(b'm');
}

/// `base`: 30 for the foreground, 40 for the background.
fn color(out: &mut Vec<u8>, c: Color, base: u16) {
    let _ = match c {
        Color::Named(n) if (n as u16) < 8 => write!(out, ";{}", base + n as u16),
        Color::Named(n) if (n as u16) < 16 => write!(out, ";{}", base + 60 + n as u16 - 8),
        Color::Named(_) => Ok(()),
        Color::Indexed(i) => write!(out, ";{};5;{i}", base + 8),
        Color::Spec(rgb) => write!(out, ";{};2;{};{};{}", base + 8, rgb.r, rgb.g, rgb.b),
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::event::VoidListener;
    use alacritty_terminal::term::Config;
    use alacritty_terminal::term::test::TermSize;
    use alacritty_terminal::vte::ansi::Processor;

    fn term(cols: usize, rows: usize) -> (Term<VoidListener>, Processor) {
        (Term::new(Config::default(), &TermSize::new(cols, rows), VoidListener), Processor::new())
    }

    /// Text of the screen rows and of the last `back` scrollback lines.
    fn text(t: &Term<VoidListener>, back: usize) -> Vec<String> {
        let g = t.grid();
        let back = back.min(g.history_size()) as i32;
        (-back..g.screen_lines() as i32)
            .map(|l| {
                let row = &g[Line(l)];
                (0..g.columns()).map(|c| row[Column(c)].c).collect::<String>().trim_end().to_string()
            })
            .collect()
    }

    fn feed(viewer: &mut (Term<VoidListener>, Processor), frame: &(Vec<u8>, bool)) {
        let (cols, rows, ansi) = parse(&frame.0).unwrap();
        let t = &mut viewer.0;
        if (t.columns(), t.screen_lines()) != (cols, rows) {
            t.resize(TermSize::new(cols, rows));
        }
        viewer.1.advance(t, ansi);
    }

    #[test]
    fn frames_rebuild_the_screen_and_its_scrollback() {
        let mut host = term(40, 10);
        let mut viewer = term(40, 10);
        let mut enc = Encoder::default();
        for i in 0..30 {
            host.1.advance(&mut host.0, format!("line {i} \x1b[31mred\x1b[0m \x1b[1;48;5;22mbold\x1b[0m\r\n").as_bytes());
        }
        host.1.advance(&mut host.0, "wide 漢字 é\r\n❯ prompt".as_bytes());
        feed(&mut viewer, &enc.frame(&host.0, "✳ Claude", 0, false).unwrap());
        assert_eq!(text(&viewer.0, 100), text(&host.0, 100));
        assert!(enc.frame(&host.0, "✳ Claude", 0, false).is_none());

        // Output that scrolls, a row rewritten in place, then more than a screen at once.
        host.1.advance(&mut host.0, b"\r\nnext 1\r\nnext 2\x1b[3;1Hrewritten\x1b[10;1H");
        feed(&mut viewer, &enc.frame(&host.0, "✳ Claude", 0, false).unwrap());
        assert_eq!(text(&viewer.0, 100), text(&host.0, 100));
        for i in 0..25 {
            host.1.advance(&mut host.0, format!("\r\nburst {i}").as_bytes());
        }
        feed(&mut viewer, &enc.frame(&host.0, "⠋ Working", 0, false).unwrap());
        assert_eq!(text(&viewer.0, 100), text(&host.0, 100));
        assert_eq!(viewer.0.grid().cursor.point, host.0.grid().cursor.point);

        let (h, v) = (&host.0.grid()[Line(-30)], &viewer.0.grid()[Line(-30)]);
        for c in 0..40 {
            assert_eq!((h[Column(c)].fg, h[Column(c)].bg, h[Column(c)].flags & STYLE), (v[Column(c)].fg, v[Column(c)].bg, v[Column(c)].flags & STYLE));
        }
    }

    #[test]
    fn a_shorter_viewer_shows_the_bottom_rows() {
        let mut host = term(30, 12);
        let mut viewer = term(30, 12);
        let mut enc = Encoder::default();
        for i in 0..12 {
            host.1.advance(&mut host.0, format!("row {i}\r\n").as_bytes());
        }
        host.1.advance(&mut host.0, b"> input");
        feed(&mut viewer, &enc.frame(&host.0, "", 5, false).unwrap());
        assert_eq!(viewer.0.screen_lines(), 5);
        let all = text(&host.0, 100);
        assert_eq!(text(&viewer.0, 100), all);
        assert_eq!(viewer.0.grid().cursor.point.line.0, 4);

        host.1.advance(&mut host.0, b"\r\nrow 13\r\n> again");
        feed(&mut viewer, &enc.frame(&host.0, "", 5, false).unwrap());
        assert_eq!(text(&viewer.0, 100), text(&host.0, 100));

        // The viewer grows: a key frame of the new height.
        feed(&mut viewer, &enc.frame(&host.0, "", 0, false).unwrap());
        assert_eq!(viewer.0.screen_lines(), 12);
        assert_eq!(text(&viewer.0, 100), text(&host.0, 100));
    }

    #[test]
    fn a_full_row_keeps_its_last_column() {
        let mut host = term(10, 3);
        let mut viewer = term(10, 3);
        let mut enc = Encoder::default();
        host.1.advance(&mut host.0, "0123456789abcdefgh漢".as_bytes());
        feed(&mut viewer, &enc.frame(&host.0, "", 0, false).unwrap());
        assert_eq!(text(&viewer.0, 0), text(&host.0, 0));
        assert_eq!(text(&viewer.0, 0)[0], "0123456789");
    }
}
