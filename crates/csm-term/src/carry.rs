//! Keeping the selection when the emulator drops it though its text stays: alacritty clears it on
//! every change of width, and a remote pane's emulator is replaced by a fresh screen.
//!
//! A resize wraps lines anew but keeps every hard line break and the cursor's place in the text. So
//! each end of the selection is remembered as "this many hard breaks from the cursor's line, this
//! many cells into that line", which names one cell exactly whatever the width, also among lines
//! that read the same. The text is then compared; a selection whose text changed is dropped.

use alacritty_terminal::grid::Dimensions;
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::term::TermMode;
use alacritty_terminal::term::cell::Flags;

use crate::Terminal;

/// A selection, told apart from any width.
pub(crate) struct Carried {
    ty: SelectionType,
    alt: bool,
    /// The first selected cell; with nothing selected yet (a press), the cell pressed.
    lo: Pos,
    /// The last selected cell; `None` with nothing selected yet.
    hi: Option<Pos>,
    /// The drag began at `lo` (else at `hi`): its other end is the one that moves on.
    from_lo: bool,
    text: String,
}

#[derive(Clone, Copy)]
struct Pos {
    /// Hard line breaks from the cursor's line; negative above it.
    breaks: i64,
    /// Cells into the logical line.
    offset: usize,
}

impl Carried {
    pub(crate) fn of(t: &Terminal) -> Option<Self> {
        let term = t.term();
        let sel = term.selection.as_ref()?;
        if sel.ty == SelectionType::Block {
            return None;
        }
        let g = Lines::of(t);
        // Where the drag began: the first cell of a selection from there to the end of the screen.
        let mut raw = sel.clone();
        raw.ty = SelectionType::Simple;
        let raw_range = raw.to_range(term);
        raw.update(Point::new(Line(i32::MAX), Column(0)), Side::Right);
        let began = raw.to_range(term).map(|r| r.start).filter(|p| g.has(*p));
        let (lo, hi) = match sel.to_range(term) {
            Some(r) => (r.start, Some(r.end)),
            None => (began?, None),
        };
        if !g.has(lo) || hi.is_some_and(|hi| !g.has(hi) || hi < lo) {
            return None;
        }
        let from_lo = raw_range.is_none_or(|r| began.is_some_and(|b| b <= r.start));
        Some(Self { ty: sel.ty, alt: g.alt, lo: g.pos(lo), hi: hi.map(|p| g.end(p)), from_lo, text: g.text(lo, hi) })
    }

    /// The selection in `t`, if it holds the same text there.
    pub(crate) fn find(&self, t: &Terminal) -> Option<Selection> {
        let g = Lines::of(t);
        if g.alt != self.alt {
            return None;
        }
        let (lo, past) = g.point(self.lo)?;
        let Some(hi) = self.hi else {
            let side = if past { Side::Right } else { Side::Left };
            return (g.text(lo, None) == self.text).then(|| Selection::new(self.ty, lo, side));
        };
        let (hi, _) = g.point(hi)?;
        if hi < lo {
            return None;
        }
        let lo_side = if past { Side::Right } else { Side::Left };
        // A double click on a bracket selects to its match, which the ends alone do not say: such a
        // selection goes on as a plain one.
        [self.ty, SelectionType::Simple].into_iter().find_map(|ty| {
            let (a, b) = if self.from_lo { ((lo, lo_side), (hi, Side::Right)) } else { ((hi, Side::Right), (lo, lo_side)) };
            let mut s = Selection::new(ty, a.0, a.1);
            s.update(b.0, b.1);
            let r = s.to_range(t.term())?;
            (g.has(r.start) && g.has(r.end) && g.text(r.start, Some(r.end)) == self.text).then_some(s)
        })
    }
}

/// The grid read as logical lines. The alternate screen never wraps anew: each row is a line.
struct Lines<'a> {
    t: &'a Terminal,
    alt: bool,
    cols: usize,
    top: Line,
    bottom: Line,
    cursor: Line,
}

impl<'a> Lines<'a> {
    fn of(t: &'a Terminal) -> Self {
        let term = t.term();
        let (top, bottom) = (term.topmost_line(), term.bottommost_line());
        Self { t, alt: term.mode().contains(TermMode::ALT_SCREEN), cols: term.columns(), top, bottom, cursor: term.grid().cursor.point.line.clamp(top, bottom) }
    }

    fn has(&self, p: Point) -> bool {
        p.line >= self.top && p.line <= self.bottom && p.column.0 < self.cols
    }

    fn last_flags(&self, line: Line) -> Flags {
        self.t.term().grid()[line][Column(self.cols - 1)].flags
    }

    /// Whether `line` goes on in the next row.
    fn wraps(&self, line: Line) -> bool {
        !self.alt && line >= self.top && line < self.bottom && self.last_flags(line).contains(Flags::WRAPLINE)
    }

    /// The row's own cells: not the blank that stands where a wide character did not fit.
    fn width(&self, line: Line) -> usize {
        self.cols - usize::from(!self.alt && self.last_flags(line).contains(Flags::LEADING_WIDE_CHAR_SPACER))
    }

    fn first_row(&self, mut line: Line) -> Line {
        while self.wraps(line - 1) {
            line -= 1;
        }
        line
    }

    fn pos(&self, p: Point) -> Pos {
        let (from, to) = (p.line.min(self.cursor), p.line.max(self.cursor));
        let n = (from.0..to.0).filter(|l| !self.wraps(Line(*l))).count() as i64;
        let first = self.first_row(p.line);
        let before: usize = (first.0..p.line.0).map(|l| self.width(Line(l))).sum();
        Pos { breaks: if p.line < self.cursor { -n } else { n }, offset: before + p.column.0 }
    }

    /// [`Self::pos`] for a selection's last cell: one on the blank of a wide character that did not
    /// fit ends before it. (A first cell there is right as it is: it names the wide character.)
    fn end(&self, p: Point) -> Pos {
        self.pos(Point::new(p.line, p.column.min(Column(self.width(p.line).saturating_sub(1)))))
    }

    /// The cell at `pos`, and whether the line, or the screen, ends before it (then: the last cell).
    fn point(&self, pos: Pos) -> Option<(Point, bool)> {
        let mut line = self.first_row(self.cursor);
        let mut breaks = pos.breaks;
        while breaks < 0 {
            if line <= self.top {
                return None;
            }
            line = self.first_row(line - 1);
            breaks += 1;
        }
        while breaks > 0 {
            while self.wraps(line) {
                line += 1;
            }
            line += 1;
            // The blank rows below the text go when the pane gets shorter.
            if line > self.bottom {
                return Some((Point::new(self.bottom, Column(self.cols - 1)), true));
            }
            breaks -= 1;
        }
        let mut offset = pos.offset;
        loop {
            let width = self.width(line);
            if offset < width {
                return Some((Point::new(line, Column(offset)), false));
            }
            if !self.wraps(line) {
                return Some((Point::new(line, Column(self.cols - 1)), true));
            }
            offset -= width;
            line += 1;
        }
    }

    /// The characters from `lo` to `hi` (no `hi`: of the whole line `lo` is on), without blanks:
    /// those at a row's end come and go with the width.
    fn text(&self, lo: Point, hi: Option<Point>) -> String {
        let (lo, hi) = match hi {
            Some(hi) => (lo, hi),
            None => {
                let mut last = lo.line;
                while self.wraps(last) {
                    last += 1;
                }
                (Point::new(self.first_row(lo.line), Column(0)), Point::new(last, Column(self.cols - 1)))
            }
        };
        let mut out = String::new();
        let mut line = lo.line;
        while line <= hi.line {
            let from = if line == lo.line { lo.column.0 } else { 0 };
            let to = if line == hi.line { hi.column.0 } else { self.cols - 1 };
            for c in from..=to {
                let cell = &self.t.term().grid()[line][Column(c)];
                if !cell.c.is_whitespace() {
                    out.push(cell.c);
                }
            }
            line += 1;
        }
        out
    }
}
