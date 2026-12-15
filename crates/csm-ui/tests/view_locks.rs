//! A terminal view whose source has a lock-free generation reuses its mesh without taking the
//! terminal's lock while nothing changed, and backs off (instead of spinning) when the reader
//! holds the lock.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use csm_term::alacritty_terminal::term::TermMode;
use csm_term::{GridSize, ReplySink, TermConfig, Terminal, load_mode};
use csm_ui::terminal::fonts::{FontSet, embedded_mono};
use csm_ui::terminal::{SourceState, TerminalRenderer, TerminalSource, TerminalView, ViewOptions};
use egui::{Id, vec2};
use egui_kittest::Harness;

struct Discard;
impl ReplySink for Discard {
    fn send(&self, _: &[u8]) {}
}

/// A source like the engine's: output bumps a counter readable without the lock.
struct Counted {
    term: Arc<Mutex<Terminal>>,
    mode: Arc<AtomicU32>,
    generation: AtomicU64,
}

impl Counted {
    fn feed(&self, bytes: &[u8]) {
        self.term.lock().unwrap().advance(bytes);
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
}

impl TerminalSource for Counted {
    fn terminal(&self) -> Option<Arc<Mutex<Terminal>>> {
        Some(self.term.clone())
    }
    fn mode(&self) -> TermMode {
        load_mode(&self.mode)
    }
    fn generation(&self) -> Option<u64> {
        Some(self.generation.load(Ordering::SeqCst))
    }
    fn set_grid(&self, grid: GridSize) {
        let mut t = self.term.lock().unwrap();
        if t.size() != grid {
            t.resize(grid);
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
    }
    fn write(&self, _: &[u8]) {}
    fn state(&self) -> SourceState {
        SourceState::Running
    }
}

struct State {
    source: Arc<Counted>,
    view: TerminalView,
    renderer: TerminalRenderer,
}

fn harness(interactive: bool) -> Harness<'static, State> {
    harness_of(interactive, GridSize::new(40, 6))
}

fn harness_of(interactive: bool, grid: GridSize) -> Harness<'static, State> {
    let mut t = Terminal::new(grid, TermConfig::default(), Arc::new(Discard));
    t.advance(b"hello\r\n");
    let mode = t.shared_mode();
    let source = Arc::new(Counted { term: Arc::new(Mutex::new(t)), mode, generation: AtomicU64::new(1) });
    let renderer = TerminalRenderer::new(FontSet::new(embedded_mono().unwrap(), Vec::new(), 13.0, true));
    let state = State { source, view: TerminalView::new(Id::unique("locks")), renderer };
    Harness::builder().with_size(vec2(420.0, 160.0)).with_step_dt(1.0 / 60.0).with_pixels_per_point(1.0).build_ui_state(
        move |ui, s: &mut State| {
            let opts = ViewOptions { interactive, ..ViewOptions::default() };
            let rect = ui.max_rect();
            let src = s.source.clone();
            s.view.show(ui, src.as_ref(), &mut s.renderer, rect, &opts);
        },
        state,
    )
}

#[test]
fn an_unchanged_terminal_is_drawn_without_its_lock() {
    for interactive in [true, false] {
        let mut h = harness(interactive);
        for _ in 0..3 {
            h.step();
        }
        let (locks, rebuilds) = (h.state().renderer.frame.locks, h.state().renderer.frame.rebuilds);
        for _ in 0..20 {
            h.step();
        }
        assert_eq!(h.state().renderer.frame.locks, locks, "20 frames with no output take no lock (interactive: {interactive})");
        assert_eq!(h.state().renderer.frame.rebuilds, rebuilds);
        // Output: one lock and one rebuild, then quiet again.
        h.state().source.feed(b"more output\r\n");
        h.step();
        assert_eq!(h.state().renderer.frame.locks, locks + 1);
        assert_eq!(h.state().renderer.frame.rebuilds, rebuilds + 1, "the new output is drawn");
        h.step();
        h.step();
        assert_eq!(h.state().renderer.frame.locks, locks + 1);
    }
}

#[test]
fn a_view_whose_terminal_is_busy_tries_again_shortly_not_at_once() {
    // A preview: an interactive view would set its grid, which takes the lock (the test holds it).
    let mut h = harness(false);
    // Past the preview's rebuild limit, so the next change is drawn at once.
    for _ in 0..15 {
        h.step();
    }
    let term = h.state().source.term.clone();
    let held = term.lock().unwrap();
    h.state().source.generation.fetch_add(1, Ordering::SeqCst);
    // Two frames while the reader holds it (the first may lay out anew: the size is unknown).
    h.step();
    h.step();
    let delay = h.output().viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay).unwrap();
    drop(held);
    assert!(h.state().renderer.frame.lock_misses >= 1);
    assert!(delay > std::time::Duration::ZERO && delay < std::time::Duration::from_millis(50), "a short retry, not a spin: {delay:?}");
}

#[test]
fn a_streaming_preview_is_rebuilt_a_few_times_a_second_not_every_frame() {
    for interactive in [false, true] {
        let mut h = harness(interactive);
        for _ in 0..15 {
            h.step();
        }
        let rebuilds = h.state().renderer.frame.rebuilds;
        // One second of output on every frame (60 frames at 60 fps).
        for i in 0..60 {
            h.state().source.feed(format!("line {i}\r\n").as_bytes());
            h.step();
        }
        let built = h.state().renderer.frame.rebuilds - rebuilds;
        if interactive {
            assert_eq!(built, 60, "the pane being worked in follows every change");
        } else {
            assert!((4..=7).contains(&built), "about 5 a second: {built}");
            // The last output is drawn once its turn comes, without more output to prompt it.
            let delay = h.output().viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay).unwrap();
            assert!(delay <= std::time::Duration::from_millis(200), "{delay:?}");
            for _ in 0..15 {
                h.step();
            }
            let line = h.state().source.term.lock().unwrap().last_text_line(80);
            assert_eq!(line.as_deref(), Some("line 59"));
            assert!(h.state().renderer.frame.rebuilds - rebuilds > built, "the last change was drawn");
        }
    }
}

/// A source whose emulator is replaced (a restart or reconnect) by one whose lock-free count
/// starts over at the same number.
struct Swapped {
    term: Mutex<Arc<Mutex<Terminal>>>,
    mode: Arc<AtomicU32>,
}

impl TerminalSource for Swapped {
    fn terminal(&self) -> Option<Arc<Mutex<Terminal>>> {
        Some(self.term.lock().unwrap().clone())
    }
    fn mode(&self) -> TermMode {
        load_mode(&self.mode)
    }
    fn generation(&self) -> Option<u64> {
        Some(1)
    }
    fn set_grid(&self, _: GridSize) {}
    fn write(&self, _: &[u8]) {}
    fn state(&self) -> SourceState {
        SourceState::Running
    }
}

fn emulator(text: &[u8]) -> Arc<Mutex<Terminal>> {
    let mut t = Terminal::new(GridSize::new(40, 6), TermConfig::default(), Arc::new(Discard));
    t.advance(text);
    Arc::new(Mutex::new(t))
}

#[test]
fn a_restarted_terminal_at_the_old_address_is_drawn_anew() {
    for interactive in [true, false] {
        let first = emulator(b"old screen\r\n");
        let mode = first.lock().unwrap().shared_mode();
        let source = Arc::new(Swapped { term: Mutex::new(first), mode });
        let renderer = TerminalRenderer::new(FontSet::new(embedded_mono().unwrap(), Vec::new(), 13.0, true));
        struct S {
            source: Arc<Swapped>,
            view: TerminalView,
            renderer: TerminalRenderer,
        }
        let state = S { source, view: TerminalView::new(Id::unique("swap")), renderer };
        let mut h = Harness::builder().with_size(vec2(420.0, 160.0)).with_step_dt(1.0 / 60.0).with_pixels_per_point(1.0).build_ui_state(
            move |ui, s: &mut S| {
                let opts = ViewOptions { interactive, ..ViewOptions::default() };
                let rect = ui.max_rect();
                let src = s.source.clone();
                s.view.show(ui, src.as_ref(), &mut s.renderer, rect, &opts);
            },
            state,
        );
        // Past a preview's rebuild limit, so a change is drawn at once.
        for _ in 0..15 {
            h.step();
        }
        let (locks, rebuilds) = (h.state().renderer.frame.locks, h.state().renderer.frame.rebuilds);
        // The restart: the old emulator is dropped, and the new one often lands at its address
        // (the allocator reuses it). Try for that; keep the misses so each try is a new address.
        let at = Arc::as_ptr(&h.state().source.term.lock().unwrap()) as usize;
        *h.state().source.term.lock().unwrap() = emulator(b"placeholder\r\n");
        let mut misses = Vec::new();
        let new = loop {
            let t = emulator(b"new screen\r\n");
            if Arc::as_ptr(&t) as usize == at || misses.len() >= 64 {
                break t;
            }
            misses.push(t);
        };
        // The placeholder stood in only so the old one could be freed first.
        *h.state().source.term.lock().unwrap() = new;
        h.step();
        h.step();
        assert!(h.state().renderer.frame.locks > locks, "the new terminal is read (interactive: {interactive})");
        assert!(h.state().renderer.frame.rebuilds > rebuilds, "and drawn (interactive: {interactive})");
    }
}

#[test]
fn a_preview_waiting_for_its_turn_does_not_reach_for_the_lock() {
    // Larger than the pane: the preview is zoomed out and shows the bottom, both from its size.
    let mut h = harness_of(false, GridSize::new(120, 40));
    for _ in 0..15 {
        h.step();
    }
    // Output: drawn at once (its turn had come).
    h.state().source.feed(b"first\r\n");
    h.step();
    let (misses, rebuilds) = (h.state().renderer.frame.lock_misses, h.state().renderer.frame.rebuilds);
    // More output within the 200 ms that follow, while the reader holds the lock: the preview
    // waits for its turn with the old mesh, and does not try the lock (not even for its size).
    h.state().source.feed(b"second\r\n");
    let term = h.state().source.term.clone();
    let held = term.lock().unwrap();
    for _ in 0..4 {
        h.step();
    }
    let (misses_now, rebuilds_now) = (h.state().renderer.frame.lock_misses, h.state().renderer.frame.rebuilds);
    drop(held);
    assert_eq!(misses_now, misses, "a waiting preview leaves the lock alone");
    assert_eq!(rebuilds_now, rebuilds);
    // Its turn comes: the new output is drawn.
    for _ in 0..15 {
        h.step();
    }
    assert!(h.state().renderer.frame.rebuilds > rebuilds, "drawn once its turn came");
}
