//! A selection stays through a change of width and onto the fresh screen of a remote pane, and
//! never moves to other text.
#![allow(clippy::unwrap_used)]

use std::sync::Arc;

use csm_term::alacritty_terminal::grid::Dimensions;
use csm_term::alacritty_terminal::index::{Column, Line, Point, Side};
use csm_term::alacritty_terminal::selection::{Selection, SelectionType};
use csm_term::{GridSize, ReplySink, TermConfig, Terminal};

struct Discard;
impl ReplySink for Discard {
    fn send(&self, _: &[u8]) {}
}

fn term(cols: u16, rows: u16, text: &str) -> Terminal {
    let mut t = Terminal::new(GridSize::new(cols, rows), TermConfig::default(), Arc::new(Discard));
    t.advance(text.as_bytes());
    t
}

type End = (i32, usize, Side);

fn select(t: &mut Terminal, ty: SelectionType, from: End, to: End) {
    let mut s = Selection::new(ty, Point::new(Line(from.0), Column(from.1)), from.2);
    s.update(Point::new(Line(to.0), Column(to.1)), to.2);
    t.term_mut().selection = Some(s);
}

fn copied(t: &Terminal) -> Option<String> {
    t.term().selection_to_string()
}

const L: Side = Side::Left;
const R: Side = Side::Right;

#[test]
fn of_lines_that_read_the_same_the_selected_ones_stay_selected() {
    let mut t = term(40, 20, "$ run\r\nalpha\r\n$ run\r\ngamma\r\n$ run\r\n");
    select(&mut t, SelectionType::Simple, (2, 0, L), (4, 4, R));
    t.advance(b"delta\r\n$ run\r\nepsilon\r\n$ run\r\n");
    for cols in [30, 4, 60] {
        t.resize(GridSize::new(cols, 20));
        assert_eq!(copied(&t).unwrap(), "$ run\ngamma\n$ run", "{cols}");
    }
}

#[test]
fn the_rows_that_wrapping_adds_do_not_move_the_end() {
    let c = "x".repeat(39);
    let mut t = term(40, 20, &format!("fn a {{\r\n{c}\r\n{c}\r\n{c}\r\n}}\r\nfn b {{\r\n}}\r\n"));
    select(&mut t, SelectionType::Simple, (0, 0, L), (6, 0, R));
    let before = copied(&t);
    t.resize(GridSize::new(20, 20));
    assert_eq!(copied(&t), before);
}

#[test]
fn a_drag_goes_on_from_where_it_began() {
    // Pressed, nothing selected yet; forwards; and backwards.
    for (from, to, then, want) in [
        ((1, 2, L), (1, 2, L), (1, 4, R), "cde"),
        ((1, 2, L), (1, 3, R), (1, 5, R), "cdef"),
        ((1, 4, R), (1, 3, L), (1, 1, L), "bcde"),
    ] {
        let mut t = term(40, 10, "first\r\nabcdefgh\r\n");
        select(&mut t, SelectionType::Simple, from, to);
        t.resize(GridSize::new(20, 10));
        let (line, col, side) = then;
        t.term_mut().selection.as_mut().unwrap().update(Point::new(Line(line), Column(col)), side);
        assert_eq!(copied(&t).unwrap(), want);
    }
}

/// A remote pane before the office fits it: the pointer reaches beyond the narrower emulator.
#[test]
fn a_drag_past_the_emulators_edge_keeps_what_it_covered() {
    for (from, to) in [((0, 0, L), (1, 30, L)), ((1, 30, R), (0, 0, L)), ((0, 0, L), (25, 30, R))] {
        let mut t = term(20, 6, "hello world\r\nsecond\r\n");
        select(&mut t, SelectionType::Simple, from, to);
        let before = copied(&t).unwrap();
        assert!(before.starts_with("hello world\nsecond"), "{before:?}");
        t.resize(GridSize::new(40, 12));
        assert_eq!(copied(&t).unwrap().trim_end(), before.trim_end());
    }
}

#[test]
fn double_and_triple_clicks_stay() {
    for (ty, at, want) in [
        (SelectionType::Semantic, 7, "world"),
        (SelectionType::Lines, 7, "hello world (a b) c\n"),
        (SelectionType::Semantic, 12, "(a b)"),
    ] {
        let mut t = term(40, 6, "hello world (a b) c\r\n");
        select(&mut t, ty, (0, at, L), (0, at, L));
        assert_eq!(copied(&t).unwrap(), want);
        t.resize(GridSize::new(8, 6));
        assert_eq!(copied(&t).unwrap(), want);
    }
}

#[test]
fn the_fresh_screen_of_the_same_session_keeps_it_and_other_text_does_not() {
    let text = "\r\nmine\r\n\r\n";
    let mut old = term(40, 6, text);
    select(&mut old, SelectionType::Simple, (0, 0, L), (2, 0, R));
    let mut same = term(30, 6, text);
    same.take_selection_from(&old);
    assert_eq!(copied(&same), copied(&old));
    for other in ["\r\nUNRELATED\r\n\r\n", "", "\x1b[?1049h\r\nmine\r\n\r\n"] {
        let mut t = term(40, 6, other);
        t.take_selection_from(&old);
        assert_eq!(copied(&t), None, "{other:?}");
    }
}

/// A renderer caches on the generation: the new screen must not look like the old one.
#[test]
fn a_fresh_screen_counts_on_from_the_old_one() {
    let old = term(40, 6, "a\r\nb\r\nc");
    let mut fresh = term(40, 6, "d");
    fresh.take_selection_from(&old);
    assert!(fresh.generation() > old.generation());
    let mut next = term(40, 6, "e");
    next.take_selection_from(&fresh);
    assert!(next.generation() > fresh.generation());
}

/// Nine columns hold four wide characters and a blank; the whole row selected ends on the blank.
#[test]
fn a_row_of_wide_characters_selected_to_its_edge_stays() {
    let mut t = term(9, 6, "漢字漢字漢字漢字\r\n");
    select(&mut t, SelectionType::Simple, (0, 0, L), (0, 8, R));
    t.resize(GridSize::new(20, 6));
    assert_eq!(copied(&t).unwrap(), "漢字漢字");
}

#[test]
fn a_full_screen_programs_rows_do_not_wrap() {
    let mut t = term(40, 6, "\x1b[?1049h\x1b[2;1Hshort\x1b[3;1Hanother one here");
    select(&mut t, SelectionType::Simple, (1, 0, L), (1, 4, R));
    t.resize(GridSize::new(20, 6));
    assert_eq!(copied(&t).unwrap(), "short");
    select(&mut t, SelectionType::Simple, (2, 0, L), (2, 15, R));
    t.resize(GridSize::new(10, 6));
    assert_eq!(copied(&t), None, "its text was cut off");
}

/// Random text (every word its own, wide and combining characters, wrapped and blank lines),
/// selections and sizes: the same characters stay selected, through several resizes.
#[test]
fn random_selections_survive_random_sizes() {
    let mut seed = 0x9e37_79b9_7f4a_7c15_u64;
    let mut rnd = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    let solid = |s: &str| s.chars().filter(|c| !c.is_whitespace()).collect::<String>();
    // Everything the emulator holds.
    let whole = |t: &Terminal| {
        let g = t.term();
        let range = Point::new(g.topmost_line(), Column(0))..=Point::new(g.bottommost_line(), g.last_column());
        solid(&g.bounds_to_string(*range.start(), *range.end()))
    };
    let (mut kept, mut cut) = (0, 0);
    let mut lost = Vec::new();
    for case in 0..3000 {
        let mut text = String::new();
        for l in 0..rnd(25) {
            for w in 0..rnd(14) {
                text.push_str(&format!("{l}.{w}{} ", ["", "漢字", "e\u{301}", "-----------"][rnd(4) as usize]));
            }
            text.push_str("\r\n");
        }
        if rnd(2) == 0 {
            text.push_str("prompt> ");
        }
        let mut t = term(4 + rnd(60) as u16, 3 + rnd(20) as u16, &text);
        let (top, bottom, cols) = (t.term().topmost_line().0, t.term().bottommost_line().0, t.term().columns());
        let mut end = || (top + rnd((bottom - top + 1) as u64) as i32, rnd(cols as u64) as usize, if rnd(2) == 0 { L } else { R });
        let (a, b) = (end(), end());
        select(&mut t, SelectionType::Simple, a, b);
        // Ending on the blank of a wide character that did not fit, the emulator's own copy adds a
        // character from elsewhere: nothing to compare with.
        let on_blank = |p: Point| t.term().grid()[p].flags.contains(csm_term::alacritty_terminal::term::cell::Flags::LEADING_WIDE_CHAR_SPACER);
        if t.term().selection.as_ref().and_then(|s| s.to_range(t.term())).is_some_and(|r| on_blank(r.end)) {
            continue;
        }
        let Some(want) = copied(&t).map(|s| solid(&s)).filter(|s| !s.is_empty()) else { continue };
        for _ in 0..4 {
            let (c, r) = (4 + rnd(60) as u16, 3 + rnd(20) as u16);
            let all = whole(&t);
            t.resize(GridSize::new(c, r));
            // The emulator itself drops rows in some resizes; only text that is all there counts.
            if whole(&t) != all {
                cut += 1;
                break;
            }
            kept += 1;
            match copied(&t) {
                Some(got) => assert_eq!(solid(&got), want, "case {case} at {c}x{r}"),
                None => {
                    lost.push((case, c, r));
                    break;
                }
            }
        }
    }
    // Wrapping at a wide character can move a blank cell; such a selection is dropped, never wrong.
    assert!(kept > 9000 && cut == 0 && lost.len() * 1000 <= kept, "{kept} kept, {cut} cut, {} lost: {:?}", lost.len(), &lost[..lost.len().min(10)]);
}
