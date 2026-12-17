//! Copying a selection without the text the program concealed (SGR 8): a hidden cell is data the
//! person cannot see, so a copy must not carry it to the clipboard. And keeping a selection when the
//! emulator drops it though its text is still there ([`Kept`]).

use csm_term::Terminal;
use csm_term::alacritty_terminal::grid::Dimensions;
use csm_term::alacritty_terminal::index::{Column, Line, Point, Side};
use csm_term::alacritty_terminal::selection::{Selection, SelectionType};
use csm_term::alacritty_terminal::term::cell::Flags;

/// Where the person's selection is, told by the text of its lines. The emulator drops a selection
/// when its width changes, and a remote pane's emulator is replaced by a fresh screen: a click in a
/// remote pane makes the office resize the session to it, often in the middle of the drag that the
/// click began. The text is still there then, so the selection is put back.
#[derive(Debug, Clone)]
pub struct Kept {
    ty: SelectionType,
    start: Mark,
    end: Mark,
}

/// One end of a selection: a cell of a logical line (its wrapped rows joined).
#[derive(Debug, Clone)]
struct Mark {
    text: String,
    /// The cell within the logical line.
    offset: usize,
    /// The grid line it was on: of several lines with the same text, the nearest is meant.
    line: i32,
    side: Side,
}

impl Kept {
    pub fn new(t: &Terminal, ty: SelectionType, p: Point, side: Side) -> Option<Self> {
        let m = Mark::at(t, p, side)?;
        Some(Self { ty, start: m.clone(), end: m })
    }

    /// The selection's moving end is now at `p`.
    pub fn update(&mut self, t: &Terminal, p: Point, side: Side) {
        if let Some(m) = Mark::at(t, p, side) {
            self.end = m;
        }
    }

    /// The selection on the screen as it is now; `None` when its first or last line is gone or
    /// reads differently.
    pub fn find(&self, t: &Terminal) -> Option<Selection> {
        let start = self.start.find(t, self.start.line)?;
        let end = self.end.find(t, start.line.0.saturating_add(self.end.line.saturating_sub(self.start.line)))?;
        let mut s = Selection::new(self.ty, start, self.start.side);
        s.update(end, self.end.side);
        Some(s)
    }
}

impl Mark {
    fn at(t: &Terminal, p: Point, side: Side) -> Option<Self> {
        let term = t.term();
        if p.line < term.topmost_line() || p.line > term.bottommost_line() || p.column.0 >= term.columns() {
            return None;
        }
        let mut first = p.line;
        while first > term.topmost_line() && wraps(t, first - 1) {
            first -= 1;
        }
        let (text, cells, _) = logical_line(t, first);
        let offset = cells.iter().position(|c| *c >= p).unwrap_or(cells.len());
        Some(Self { text, offset, line: p.line.0, side })
    }

    /// The same cell of the line with the same text nearest to `near`.
    fn find(&self, t: &Terminal, near: i32) -> Option<Point> {
        let term = t.term();
        let mut best: Option<Point> = None;
        let mut line = term.topmost_line();
        while line <= term.bottommost_line() {
            let (text, cells, next) = logical_line(t, line);
            if text == self.text
                // Past the end of a narrower line: its last cell.
                && let Some(p) = cells.get(self.offset).or(cells.last())
                && best.is_none_or(|b| p.line.0.abs_diff(near) <= b.line.0.abs_diff(near))
            {
                best = Some(*p);
            }
            line = next;
        }
        best
    }
}

fn wraps(t: &Terminal, line: Line) -> bool {
    let last = Column(t.term().columns().saturating_sub(1));
    t.term().grid()[line][last].flags.contains(Flags::WRAPLINE)
}

/// The logical line whose first row is `line`: its text without trailing blanks, the point of each
/// of its cells, and the row after it. The blank a wide character leaves at a row's end when it
/// wraps is in neither: it comes and goes with the width.
fn logical_line(t: &Terminal, mut line: Line) -> (String, Vec<Point>, Line) {
    let term = t.term();
    let (mut text, mut cells) = (String::new(), Vec::new());
    loop {
        for c in 0..term.columns() {
            let p = Point::new(line, Column(c));
            let cell = &term.grid()[p];
            if !cell.flags.contains(Flags::LEADING_WIDE_CHAR_SPACER) {
                text.push(cell.c);
                cells.push(p);
            }
        }
        let more = wraps(t, line) && line < term.bottommost_line();
        line += 1;
        if !more {
            break;
        }
    }
    text.truncate(text.trim_end().len());
    (text, cells, line)
}

/// The selected text, with every concealed cell read as a blank. `None` when nothing is selected.
///
/// The emulator's own `selection_to_string` has no notion of concealment, so the concealed cells
/// are blanked for the duration of the call (the terminal lock is held by the caller) and put
/// back exactly as they were.
pub fn visible_text(t: &mut Terminal) -> Option<String> {
    let range = t.term().selection.as_ref().and_then(|s| s.to_range(t.term()))?;
    let cols = t.term().columns();
    let (top, bottom) = (t.term().topmost_line(), t.term().bottommost_line());
    let first = range.start.line.max(top);
    let last = range.end.line.min(bottom);
    let mut saved: Vec<(Point, char, Flags)> = Vec::new();
    let mut line = first;
    while line <= last {
        for c in 0..cols {
            let p = Point::new(line, Column(c));
            let cell = &mut t.term_mut().grid_mut()[p];
            if cell.flags.contains(Flags::HIDDEN) {
                saved.push((p, cell.c, cell.flags));
                cell.c = ' ';
                cell.flags.remove(Flags::HIDDEN);
            }
        }
        line += 1;
    }
    let text = t.term().selection_to_string();
    for (p, c, flags) in saved {
        let cell = &mut t.term_mut().grid_mut()[p];
        cell.c = c;
        cell.flags = flags;
    }
    text
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use csm_term::alacritty_terminal::index::{Line, Side};
    use csm_term::alacritty_terminal::selection::{Selection, SelectionType};
    use csm_term::{GridSize, ReplySink, TermConfig};
    use std::sync::Arc;

    struct Discard;
    impl ReplySink for Discard {
        fn send(&self, _: &[u8]) {}
    }

    fn select_all(t: &mut Terminal, cols: usize) {
        let mut sel = Selection::new(SelectionType::Simple, Point::new(Line(0), Column(0)), Side::Left);
        sel.update(Point::new(Line(0), Column(cols - 1)), Side::Right);
        t.term_mut().selection = Some(sel);
    }

    #[test]
    fn concealed_text_is_not_copied_and_the_screen_is_unchanged() {
        let mut t = Terminal::new(GridSize { cols: 30, rows: 3, cell_width: 8, cell_height: 16 }, TermConfig::default(), Arc::new(Discard));
        t.advance(b"visible \x1b[8mHUNTER2\x1b[0m end");
        select_all(&mut t, 30);
        let text = visible_text(&mut t).unwrap();
        assert!(!text.contains("HUNTER2"), "copied: {text:?}");
        assert!(text.contains("visible") && text.contains("end"), "copied: {text:?}");
        // Concealment is restored: a second look at the raw grid still sees it hidden.
        let hidden = (0..30).filter(|&c| t.term().grid()[Point::new(Line(0), Column(c))].flags.contains(Flags::HIDDEN)).count();
        assert_eq!(hidden, 7);
        assert!(t.term().selection_to_string().unwrap().contains("HUNTER2"), "the cells themselves still hold their text");
    }

    #[test]
    fn text_without_concealment_copies_as_before() {
        let mut t = Terminal::new(GridSize { cols: 30, rows: 3, cell_width: 8, cell_height: 16 }, TermConfig::default(), Arc::new(Discard));
        t.advance(b"plain text");
        select_all(&mut t, 30);
        assert_eq!(visible_text(&mut t), t.term().selection_to_string());
    }
}
