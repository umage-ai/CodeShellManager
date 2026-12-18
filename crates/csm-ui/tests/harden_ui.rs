//! Regressions for the UI hardening review: paste (SEC-28), mouse release latching (COR-12), the
//! glyph atlas overflow (COR-13), link clicks (COR-16), and malformed theme fonts (SEC-31).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use csm_term::alacritty_terminal::term::TermMode;
use csm_term::{GridSize, ReplySink, TermConfig, Terminal, load_mode};
use csm_ui::terminal::fonts::{FontSet, Style, embedded_mono, face_from_bytes, validate_face};
use csm_ui::terminal::view::{PASTE_MAX_BYTES, PasteRequest, image_paste_key, plan_paste};
use csm_ui::terminal::{SourceState, TerminalRenderer, TerminalSource, TerminalView, ViewOptions};
use egui::{Event, Id, Modifiers, PointerButton, pos2, vec2};
use egui_kittest::Harness;

struct Discard;
impl ReplySink for Discard {
    fn send(&self, _: &[u8]) {}
}

/// A terminal source that records what the view sends it.
struct Rec {
    term: Arc<Mutex<Terminal>>,
    mode: Arc<AtomicU32>,
    mouse: Mutex<Vec<Vec<u8>>>,
    pasted: Mutex<Vec<String>>,
    keys: Mutex<Vec<Vec<u8>>>,
    /// As in a remote window: the pane asks, the office decides the size.
    remote: AtomicBool,
    claims: AtomicU32,
}

impl Rec {
    fn new(grid: GridSize, feed: &[u8]) -> Self {
        let mut t = Terminal::new(grid, TermConfig::default(), Arc::new(Discard));
        t.advance(feed);
        let mode = t.shared_mode();
        Self { term: Arc::new(Mutex::new(t)), mode, mouse: Mutex::new(Vec::new()), pasted: Mutex::new(Vec::new()), keys: Mutex::new(Vec::new()), claims: AtomicU32::new(0), remote: AtomicBool::new(false) }
    }
}

impl TerminalSource for Rec {
    fn terminal(&self) -> Option<Arc<Mutex<Terminal>>> {
        Some(self.term.clone())
    }
    fn mode(&self) -> TermMode {
        load_mode(&self.mode)
    }
    fn set_grid(&self, grid: GridSize) {
        let mut t = self.term.lock().unwrap();
        if t.size() != grid && !self.remote.load(Ordering::SeqCst) {
            t.resize(grid);
        }
    }
    fn write(&self, _: &[u8]) {}
    fn claim_size(&self) {
        self.claims.fetch_add(1, Ordering::SeqCst);
    }
    fn send_key(&self, bytes: &[u8]) {
        self.keys.lock().unwrap().push(bytes.to_vec());
    }
    fn send_mouse(&self, bytes: &[u8]) {
        self.mouse.lock().unwrap().push(bytes.to_vec());
    }
    fn paste(&self, text: &str) {
        self.pasted.lock().unwrap().push(text.to_owned());
    }
    fn state(&self) -> SourceState {
        SourceState::Running
    }
}

struct Ui {
    source: Rec,
    view: TerminalView,
    renderer: TerminalRenderer,
    rect: egui::Rect,
    open_links: Vec<String>,
    pastes: Vec<PasteRequest>,
    image_key: &'static [u8],
}

fn ui_for(source: Rec, pt: f32, cols: f32, rows: f32) -> (Harness<'static, Ui>, f32, f32) {
    let mut renderer = TerminalRenderer::new(FontSet::new(embedded_mono().unwrap(), Vec::new(), pt, true));
    let m = renderer.fonts.metrics(1.0);
    let pad = ViewOptions::default().padding;
    let size = vec2((cols + 0.5) * m.cell_w + 2.0 * pad.x, (rows + 0.5) * m.cell_h + 2.0 * pad.y);
    let state = Ui {
        source,
        view: TerminalView::new(Id::new("harden")),
        renderer,
        rect: egui::Rect::from_min_size(egui::Pos2::ZERO, size),
        open_links: Vec::new(),
        pastes: Vec::new(),
        image_key: ViewOptions::default().image_key,
    };
    let mut h = Harness::builder().with_size(size + vec2(10.0, 10.0)).with_pixels_per_point(1.0).build_ui_state(
        |ui, s: &mut Ui| {
            let opts = ViewOptions { request_focus: true, image_key: s.image_key, ..ViewOptions::default() };
            let rect = s.rect;
            let r = s.view.show(ui, &s.source, &mut s.renderer, rect, &opts);
            s.open_links.extend(r.open_link);
            s.pastes.extend(r.paste);
        },
        state,
    );
    h.step();
    h.step();
    (h, m.cell_w, m.cell_h)
}

fn small(feed: &[u8]) -> (Harness<'static, Ui>, f32, f32) {
    ui_for(Rec::new(GridSize::new(40, 6), feed), 13.0, 40.0, 6.0)
}

fn cell_pos(cw: f32, ch: f32, col: f32, row: f32) -> egui::Pos2 {
    let pad = ViewOptions::default().padding;
    pos2(pad.x + (col + 0.5) * cw, pad.y + (row + 0.5) * ch)
}

// ── SEC-28 ──────────────────────────────────────────────────────────────────────────────────

#[test]
fn plan_paste_asks_for_several_lines_without_bracketed_paste() {
    let off = TermMode::default();
    let on = TermMode::BRACKETED_PASTE;
    // One line, or bracketed: sent at once.
    assert_eq!(plan_paste("ls -la".into(), off), Ok("ls -la".into()));
    assert_eq!(plan_paste("a\nb\nc".into(), on), Ok("a\nb\nc".into()));
    // SEC-72: one line and then line breaks would run without a yes (the break is Enter), so the
    // breaks are dropped. Bracketed paste keeps them: the program sees them as pasted text.
    for text in ["ls -la\n", "ls -la\r\n", "ls -la\r", "ls -la\n\n\r\n"] {
        assert_eq!(plan_paste(text.into(), off), Ok("ls -la".into()), "{text:?}");
    }
    assert_eq!(plan_paste("ls -la\n".into(), on), Ok("ls -la\n".into()));
    assert_eq!(plan_paste("\n".into(), off), Ok(String::new()));
    // A big single line that goes to a worker is trimmed too.
    let big = format!("{}\n", "x".repeat(100 * 1024));
    let r = plan_paste(big, off).unwrap_err();
    assert!(!r.confirm && !r.text.ends_with('\n'));
    // Several lines into a program that did not ask for bracketed paste: ask.
    for text in ["a\nb", "a\r\nb", "a\rb\r"] {
        let r = plan_paste(text.into(), off).unwrap_err();
        assert!(r.confirm && !r.truncated, "{text:?}");
        assert_eq!(r.text, text);
    }
}

#[test]
fn plan_paste_caps_the_size_on_a_char_boundary_and_says_so() {
    let big = "é".repeat(PASTE_MAX_BYTES); // 2 bytes each: twice the cap
    let r = plan_paste(big, TermMode::BRACKETED_PASTE).unwrap_err();
    assert!(r.truncated && !r.confirm);
    assert!(r.text.len() <= PASTE_MAX_BYTES && r.text.len() >= PASTE_MAX_BYTES - 1);
    assert!(r.text.chars().all(|c| c == 'é'));
    // A big paste that fits is still not cleaned in the frame.
    let r = plan_paste("x".repeat(1 << 20), TermMode::BRACKETED_PASTE).unwrap_err();
    assert!(!r.truncated && !r.confirm);
}

#[test]
fn the_view_holds_a_multi_line_paste_back_for_a_yes() {
    let (mut h, _, _) = small(b"$ ");
    h.event(Event::Paste("rm -rf a\nrm -rf b\n".into()));
    h.step();
    h.step();
    assert!(h.state().source.pasted.lock().unwrap().is_empty(), "nothing reached the program");
    let req = h.state().pastes.last().cloned().expect("the view asked");
    assert!(req.confirm);

    // With bracketed paste on, the same text goes straight through.
    let (mut h, _, _) = small(b"\x1b[?2004h$ ");
    h.event(Event::Paste("rm -rf a\nrm -rf b\n".into()));
    h.step();
    h.step();
    assert_eq!(h.state().source.pasted.lock().unwrap().len(), 1);
    assert!(h.state().pastes.is_empty());
}

/// A laptop may have given the session its own width: the pane takes its own back when the person
/// uses it, not by being drawn or focused.
#[test]
fn typing_and_clicking_in_a_pane_claim_its_size() {
    let (mut h, _, _) = small(b"$ ");
    h.step();
    let claims = |h: &Harness<'static, Ui>| h.state().source.claims.load(Ordering::SeqCst);
    assert_eq!(claims(&h), 0, "drawn and focused only");
    h.event(Event::Text("a".into()));
    h.step();
    assert_eq!(claims(&h), 1);
    let at = pos2(20.0, 10.0);
    h.event(Event::PointerMoved(at));
    h.step();
    assert_eq!(claims(&h), 1, "the pointer passing over is no use");
    h.event(Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    assert_eq!(claims(&h), 2);
}

/// Ctrl+V with an image on the clipboard: egui delivers only the V's release.
#[test]
fn an_image_paste_sends_the_panes_image_key() {
    for key in [image_paste_key(true, true, true), image_paste_key(true, false, true)] {
        let (mut h, _, _) = small(b"$ ");
        h.state_mut().image_key = key;
        h.step();
        h.event(Event::Key { key: egui::Key::V, physical_key: None, pressed: false, repeat: false, modifiers: egui::Modifiers::COMMAND });
        h.step();
        assert_eq!(*h.state().source.keys.lock().unwrap(), vec![key.to_vec()]);
    }
}

// ── COR-12 ──────────────────────────────────────────────────────────────────────────────────

#[test]
fn a_release_follows_its_press_even_if_shift_changed_mid_drag() {
    // Mouse reporting on (X10 click + SGR coordinates).
    let (mut h, cw, ch) = small(b"\x1b[?1000h\x1b[?1006h hello");
    let p = cell_pos(cw, ch, 3.0, 1.0);
    h.hover_at(p);
    h.event(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    let q = cell_pos(cw, ch, 8.0, 1.0);
    h.hover_at(q);
    // Shift is down at the release: it still belongs to the program that got the press.
    h.event(Event::PointerButton { pos: q, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::SHIFT });
    h.step();
    let sent = h.state().source.mouse.lock().unwrap().clone();
    let texts: Vec<String> = sent.iter().map(|b| String::from_utf8_lossy(b).into_owned()).collect();
    assert!(texts.iter().any(|t| t.ends_with('M')), "press reported: {texts:?}");
    assert!(texts.iter().any(|t| t.ends_with('m')), "release reported: {texts:?}");
}

#[test]
fn a_shift_press_selects_locally_and_its_release_is_not_reported() {
    let (mut h, cw, ch) = small(b"\x1b[?1000h\x1b[?1006h hello");
    let p = cell_pos(cw, ch, 3.0, 1.0);
    h.hover_at(p);
    h.event(Event::PointerButton { pos: p, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::SHIFT });
    h.step();
    let q = cell_pos(cw, ch, 8.0, 1.0);
    h.hover_at(q);
    // Shift let go before the release: still a local selection, nothing for the program.
    h.event(Event::PointerButton { pos: q, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.step();
    let sent = h.state().source.mouse.lock().unwrap().clone();
    assert!(sent.iter().all(|b| !b.ends_with(b"m") && !b.ends_with(b"M")), "no click reports: {sent:?}");
}

// ── COR-16 ──────────────────────────────────────────────────────────────────────────────────

#[test]
fn ctrl_click_opens_the_link_under_the_click_not_the_one_hovered_last_frame() {
    let (mut h, cw, ch) = small(b"see https://example.com/a here");
    let on_link = cell_pos(cw, ch, 10.0, 0.0);
    h.hover_at(on_link);
    h.step();
    h.step();
    // The screen changes without a frame in between: the hover cache still holds the link.
    h.state_mut().source.term.lock().unwrap().advance(b"\x1b[2J\x1b[Hnothing to click here");
    h.event(Event::PointerButton { pos: on_link, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::COMMAND });
    h.step();
    assert!(h.state().open_links.is_empty(), "opened a stale link: {:?}", h.state().open_links);

    // And a link that is there is opened.
    h.event(Event::PointerButton { pos: on_link, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::COMMAND });
    h.step();
    h.state_mut().source.term.lock().unwrap().advance(b"\x1b[2J\x1b[Hsee https://example.com/b here");
    h.event(Event::PointerButton { pos: on_link, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::COMMAND });
    h.step();
    assert_eq!(h.state().open_links, vec!["https://example.com/b".to_owned()]);
}

// ── COR-13 ──────────────────────────────────────────────────────────────────────────────────

#[test]
fn an_overflowing_atlas_is_cleared_once_and_does_not_keep_rebuilding() {
    // More distinct glyphs, at a size where each is big, than one atlas holds.
    let mut fonts = FontSet::new(embedded_mono().unwrap(), Vec::new(), 110.0, false);
    let chars: Vec<char> = ('\u{20}'..='\u{2fff}').filter(|c| !c.is_control() && fonts.lookup(*c).is_some()).take(1800).collect();
    assert!(chars.len() >= 1200, "the embedded font has {} usable chars", chars.len());
    let (cols, rows) = (50usize, chars.len().div_ceil(50));
    let mut feed = String::new();
    for row in chars.chunks(cols) {
        feed.extend(row);
        feed.push_str("\r\n");
    }
    let source = Rec::new(GridSize::new(cols as u16, rows as u16), feed.as_bytes());
    let (mut h, _, _) = ui_for(source, 110.0, cols as f32, rows as f32);
    for _ in 0..4 {
        h.step();
    }
    let epoch = |h: &Harness<'static, Ui>| h.state().renderer.atlas.as_ref().map(|a| (a.epoch, a.uploads));
    let first = epoch(&h).unwrap();
    assert!(first.0 >= 1, "the test text should overflow the atlas: {first:?}");
    for _ in 0..4 {
        h.step();
    }
    assert_eq!(epoch(&h).unwrap(), first, "no further clears or uploads once settled");
    assert!(!h.state().renderer.atlas.as_ref().unwrap().full);
}

#[test]
fn repeated_overflows_are_throttled() {
    let ctx = egui::Context::default();
    let mut atlas = csm_ui::terminal::atlas::GlyphAtlas::new(&ctx);
    let t0 = std::time::Instant::now();
    assert_eq!(atlas.overflow_repaint_delay(t0), std::time::Duration::ZERO);
    assert!(atlas.overflow_repaint_delay(t0 + std::time::Duration::from_millis(10)) >= std::time::Duration::from_millis(100));
    assert_eq!(atlas.overflow_repaint_delay(t0 + std::time::Duration::from_secs(30)), std::time::Duration::ZERO);
}

// ── SEC-31 ──────────────────────────────────────────────────────────────────────────────────

#[test]
fn the_embedded_font_passes_validation_and_garbage_does_not() {
    let face = embedded_mono().unwrap();
    assert!(validate_face(face).is_ok());
    assert!(face_from_bytes(vec![0u8; 64], 0, "zeros".into()).is_none());
}

/// Corrupts bytes of a real font and runs the whole check: it must come back (Ok or Err) and
/// never take the process down, which is what a panic in the rasteriser did.
#[test]
fn corrupted_fonts_never_panic_the_validator_or_the_runtime_rasteriser() {
    let original = csm_ui::terminal::fonts::JETBRAINS_MONO;
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let (mut rejected, mut accepted) = (0, 0);
    for round in 0..6 {
        let mut bytes = original.to_vec();
        // Hit the table directory and the body; more bytes each round.
        for _ in 0..(40 << round) {
            let at = (next() as usize) % bytes.len();
            bytes[at] = next() as u8;
        }
        let Some(face) = face_from_bytes(bytes.clone(), 0, "fuzz".into()) else { continue };
        match validate_face(face) {
            Ok(_) => accepted += 1,
            Err(_) => rejected += 1,
        }
        // The runtime path survives the same bytes, whether or not the validator liked them.
        if let Some(face) = face_from_bytes(bytes, 0, "fuzz".into()) {
            let mut fonts = FontSet::new(face, Vec::new(), 13.0, true);
            for gid in (0..2000u16).step_by(7) {
                let _ = fonts.rasterize(0, gid, Style::default(), 20.0);
            }
            let _ = fonts.shape_run("fn main() { => }", Style::default(), 20.0);
        }
    }
    eprintln!("fuzzed fonts: {accepted} accepted, {rejected} rejected");
}

// ── Copying in a remote pane ────────────────────────────────────────────────────────────────

/// What Ctrl+C copied in the frame just drawn.
fn copied(h: &Harness<'static, Ui>) -> Vec<String> {
    let cmds = &h.output().platform_output.commands;
    cmds.iter().filter_map(|c| if let egui::OutputCommand::CopyText(t) = c { Some(t.clone()) } else { None }).collect()
}

fn left(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

/// Selects "hello" by dragging, with `during` run between the press and the drag and `after`
/// between the release and Ctrl+C.
fn drag_and_copy(during: impl Fn(&Rec), after: impl Fn(&Rec)) -> (Vec<String>, Vec<Vec<u8>>) {
    let (mut h, cw, ch) = small(b"hello world\r\n");
    let (from, to) = (cell_pos(cw, ch, 0.0, 0.0) - vec2(cw * 0.3, 0.0), cell_pos(cw, ch, 4.0, 0.0) + vec2(cw * 0.3, 0.0));
    h.event(Event::PointerMoved(from));
    h.step();
    h.event(left(from, true));
    h.step();
    during(&h.state().source);
    h.event(Event::PointerMoved(to));
    h.step();
    h.event(left(to, false));
    h.step();
    after(&h.state().source);
    h.step();
    h.event(Event::Copy);
    h.step();
    let keys = h.state().source.keys.lock().unwrap().clone();
    let got = copied(&h);
    // Once more, where the first did nothing at all.
    if got.is_empty() && keys.is_empty() {
        h.event(Event::Copy);
        h.step();
        assert!(copied(&h).is_empty());
        return (vec!["nothing".into()], h.state().source.keys.lock().unwrap().clone());
    }
    (got, keys)
}

/// The size the office gives the terminal when a click makes this pane the one that types.
fn office_resizes(s: &Rec) {
    s.remote.store(true, Ordering::SeqCst);
    let mut t = s.term.lock().unwrap();
    let size = t.size();
    t.resize(GridSize { cols: size.cols - 6, ..size });
}

#[test]
fn a_drag_copies() {
    assert_eq!(drag_and_copy(|_| {}, |_| {}).0, ["hello"]);
}

#[test]
fn a_resize_while_dragging_does_not_lose_the_selection() {
    assert_eq!(drag_and_copy(office_resizes, |_| {}).0, ["hello"]);
}

#[test]
fn a_resize_after_the_drag_does_not_lose_the_selection() {
    let (copied, keys) = drag_and_copy(|_| {}, office_resizes);
    assert_eq!(copied, ["hello"]);
    assert!(keys.is_empty(), "Ctrl+C copied, it did not interrupt: {keys:?}");
}

/// Output that clears the highlight gives Ctrl+C back to the program, but not the press that was
/// meant for the text highlighted a moment ago.
#[test]
fn ctrl_c_interrupts_again_after_output_cleared_the_selection_but_not_at_once() {
    let repaint = |s: &Rec| {
        office_resizes(s);
        s.term.lock().unwrap().advance(b"\x1b[2J\x1b[3J\x1b[Hhello world\r\n");
    };
    for after in [(|s: &Rec| s.term.lock().unwrap().advance(b"\x1b[H\x1b[2Kother")) as fn(&Rec), repaint] {
        let (copied, keys) = drag_and_copy(|_| {}, after);
        assert_eq!(copied, ["nothing"], "the first press");
        assert_eq!(keys, [vec![0x03]], "the second");
    }
}

/// A click whose pointer slips over a cell's edge selects nothing: Ctrl+C is the program's.
#[test]
fn ctrl_c_interrupts_after_a_drag_that_covers_nothing() {
    let (mut h, cw, ch) = small(b"hello world\r\n");
    let at = |x: f32| cell_pos(cw, ch, 3.0, 0.0) + vec2(cw * x, 0.0);
    for e in [Event::PointerMoved(at(0.3)), left(at(0.3), true), Event::PointerMoved(at(0.7)), left(at(0.7), false), Event::Copy] {
        h.event(e);
        h.step();
    }
    assert_eq!(h.state().source.keys.lock().unwrap().clone(), [vec![0x03]]);
}

/// Text highlighted through another pane on the same session copies here too.
#[test]
fn a_selection_made_in_another_pane_copies() {
    let (mut h, ..) = small(b"hello world\r\n");
    {
        use csm_term::alacritty_terminal::index::{Column, Line, Point, Side};
        use csm_term::alacritty_terminal::selection::{Selection, SelectionType};
        let mut t = h.state().source.term.lock().unwrap();
        let mut s = Selection::new(SelectionType::Simple, Point::new(Line(0), Column(0)), Side::Left);
        s.update(Point::new(Line(0), Column(4)), Side::Right);
        t.term_mut().selection = Some(s);
        t.touch();
    }
    h.step();
    h.event(Event::Copy);
    h.step();
    assert_eq!(copied(&h), ["hello"]);
}
