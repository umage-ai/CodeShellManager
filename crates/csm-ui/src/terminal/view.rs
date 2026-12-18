//! The terminal widget: measures the grid from its rect every frame, turns egui input into PTY
//! bytes, and paints a cached mesh that is rebuilt only when something changed.
//!
//! Moved from the Phase 0 spike (`apps/term-spike/src/view.rs`). One [`TerminalView`] per place a
//! terminal is shown (its widget state: selection drag, wheel remainder, IME preedit, the mesh);
//! one [`TerminalRenderer`] for all of them (fonts and the glyph atlas).

use std::sync::Arc;
use std::time::Instant;

use csm_term::alacritty_terminal::grid::Dimensions;
use csm_term::alacritty_terminal::index::{Column, Line, Point, Side};
use csm_term::alacritty_terminal::selection::{Selection, SelectionType};
use csm_term::alacritty_terminal::term::TermMode;
use csm_term::input::{self, Key, Mods, MouseAction, MouseButton};
use csm_term::links::Link;
use csm_term::{GridSize, Terminal};
use egui::{Color32, Event, Id, ImeEvent, Mesh, Pos2, Rect, Response, Sense, Shape, Ui, Vec2, pos2, vec2};

use super::atlas::GlyphAtlas;
use super::fonts::FontSet;
use super::render::{self, TermStyle};
use super::source::{SourceState, TerminalSource};

#[derive(Default, Debug, Clone, Copy)]
pub struct FrameCounters {
    pub views: u32,
    pub rebuilds: u32,
    pub lock_misses: u32,
    /// Views that took their terminal's lock (the others reused their mesh without it).
    pub locks: u32,
    /// Time spent building meshes (ms).
    pub build_ms: f32,
}

/// Render resources shared by every terminal in every window: fonts and the glyph atlas.
pub struct TerminalRenderer {
    pub fonts: FontSet,
    pub atlas: Option<GlyphAtlas>,
    pub frame: FrameCounters,
}

impl TerminalRenderer {
    pub fn new(fonts: FontSet) -> Self {
        Self { fonts, atlas: None, frame: FrameCounters::default() }
    }
}

/// How a view behaves this frame.
#[derive(Debug, Clone)]
pub struct ViewOptions {
    /// Interactive: measures the grid and reports it to the source (the process gets exactly
    /// that size), takes focus on click and sends input. Not interactive: a preview (Overview
    /// mini-terminals) that draws the terminal at its current grid, scaled down to fit, and
    /// never resizes it.
    pub interactive: bool,
    /// Take keyboard focus this frame (the pane became the active one).
    pub request_focus: bool,
    pub style: TermStyle,
    /// Inner padding between the rect and the cells, in points.
    pub padding: Vec2,
    /// A session's own padding (its look), in points: top, right, bottom, left. Wins over
    /// [`ViewOptions::padding`].
    pub edges: Option<[f32; 4]>,
    /// A session's own font size (its look), in points; `None` is the renderer's size. Drawn from
    /// the shared atlas at that pixel size (glyphs are keyed by size): no second font is loaded.
    pub font_pt: Option<f32>,
    /// The pane runs Claude Code: Ctrl+Shift+C with nothing selected asks for Claude's last reply
    /// ([`ViewResponse::copy_reply`]; the tool answers "not available" for WSL and SSH).
    pub claude: bool,
    /// Copies of a selection are cleaned up (`claude_copy::clean`): a Claude Code pane with
    /// `CleanClaudeCopies` on. Alt while copying gives the raw text.
    pub clean_copy: bool,
    /// `ShiftEnterNewline`: Shift+Enter sends a newline key (`input::encode_key_with`).
    pub shift_enter_newline: bool,
    /// The pane belongs to a remote window: a pasted image is not passed on (the office's clipboard
    /// is not the laptop's; [`ViewResponse::image_paste`] says so instead).
    pub remote: bool,
    /// The key a pasted image (Ctrl+V with no text on the clipboard) is sent as; see
    /// [`image_paste_key`]. Not used by a `remote` pane.
    pub image_key: &'static [u8],
    /// `OptionAsMeta` (macOS only): Option+letter sends ESC+letter, as Alt does elsewhere. Off,
    /// Option types the character the keyboard layout gives it (`@`, `[`, `{` on many layouts).
    pub option_as_meta: bool,
}

impl Default for ViewOptions {
    fn default() -> Self {
        Self {
            interactive: true,
            request_focus: false,
            style: TermStyle::default(),
            padding: vec2(8.0, 6.0),
            edges: None,
            font_pt: None,
            claude: false,
            clean_copy: false,
            shift_enter_newline: true,
            remote: false,
            image_key: CTRL_V,
            option_as_meta: false,
        }
    }
}

/// `^V`, what a terminal passes on for a Ctrl+V it has no text for.
const CTRL_V: &[u8] = &[0x16];

/// The key that makes the program in a pane read an image off the clipboard. `^V`, except for
/// Claude Code running on Windows itself: there its image paste is Alt+V (`ESC v`) and `^V` does
/// nothing. Claude in WSL or over SSH runs on Linux (or a Mac), where it is `^V`.
pub fn image_paste_key(windows: bool, claude: bool, local: bool) -> &'static [u8] {
    if windows && claude && local { b"\x1bv" } else { CTRL_V }
}

/// The cell area inside `rect`: the session's edges when it has them, else the symmetric padding.
/// Never inverted: a padding larger than the rect leaves an empty area at its centre.
fn inset(rect: Rect, opts: &ViewOptions) -> Rect {
    let Some([t, r, b, l]) = opts.edges else { return rect.shrink2(opts.padding) };
    let clean = |v: f32| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let min = pos2(rect.min.x + clean(l), rect.min.y + clean(t));
    let max = pos2((rect.max.x - clean(r)).max(min.x), (rect.max.y - clean(b)).max(min.y));
    if min.x > rect.max.x || min.y > rect.max.y { Rect::from_center_size(rect.center(), Vec2::ZERO) } else { Rect::from_min_max(min, max) }
}

/// The smallest scale a preview is drawn at (Overview mini-terminals).
/// Set each frame by the app: a dialog or overlay is open, so no terminal takes the keyboard.
pub fn modal_id() -> Id {
    Id::new("terminal-modal-open")
}

const PREVIEW_MIN_ZOOM: f32 = 0.66;
/// How soon a view whose terminal was locked by its reader tries again: a frame and a half, so a
/// miss does not by itself hold the window at the display rate (egui counts a delay shorter than a
/// frame as "now"). Output that keeps coming repaints through the waker anyway.
const LOCK_RETRY: std::time::Duration = std::time::Duration::from_millis(25);

/// A preview (Overview card, Board thumbnail) whose output keeps changing is rebuilt at most this
/// often (5 a second): each rebuild walks the whole grid, and many previews stream at once. Its
/// layout changing (moved, zoomed, restyled, atlas evicted) still rebuilds at once.
const PREVIEW_REBUILD: f64 = 0.2;

/// The scrollback op a key asks for, or `None` when the key goes to the program: Shift+PgUp /
/// PgDn scroll a page (less one line, so a line of context stays), Ctrl+Shift+Home / End jump to
/// the top / bottom. On the alternate screen (vim, less, htop) there is no scrollback and the
/// program gets the key.
fn scrollback_key(key: egui::Key, m: egui::Modifiers, mode: TermMode, rows: u16) -> Option<Op> {
    if mode.contains(TermMode::ALT_SCREEN) || !m.shift || m.alt {
        return None;
    }
    let page = i32::from(rows.saturating_sub(1).max(1));
    match (key, m.ctrl || m.command) {
        (egui::Key::PageUp, false) => Some(Op::Scroll(page)),
        (egui::Key::PageDown, false) => Some(Op::Scroll(-page)),
        (egui::Key::Home, true) => Some(Op::ScrollTop),
        (egui::Key::End, true) => Some(Op::ScrollBottom),
        _ => None,
    }
}

/// UI → terminal changes, applied when the view next gets the emulator's lock.
#[derive(Debug, Clone)]
enum Op {
    Scroll(i32),
    ScrollTop,
    ScrollBottom,
    SelStart {
        col: usize,
        row: usize,
        right_half: bool,
        clicks: u8,
    },
    SelUpdate {
        col: usize,
        row: usize,
        right_half: bool,
    },
    SelClear,
    /// Copy the selection; `raw`: as it is, never cleaned (Alt held).
    Copy {
        raw: bool,
    },
}

struct RenderCache {
    mesh: Arc<Mesh>,
    key: CacheKey,
    cursor_rect: Rect,
    /// When it was built (egui's clock, seconds): previews rebuild at most every [`PREVIEW_REBUILD`].
    built_at: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct CacheKey {
    generation: u64,
    origin: Pos2,
    ppp: f32,
    focused: bool,
    epoch: u64,
    px: f32,
    grid: (u16, u16),
    style: u64,
}

/// What the view did this frame.
#[derive(Debug, Clone)]
pub struct ViewResponse {
    pub response: Response,
    /// The grid it measured (interactive) or drew (preview).
    pub grid: Option<GridSize>,
    pub focused: bool,
    /// The pointer went down on it (activate the pane).
    pub clicked: bool,
    /// A link was Ctrl+clicked (Cmd+click on macOS): the caller opens it (`open_url`).
    pub open_link: Option<String>,
    /// Ctrl+Shift+C with nothing selected in a Claude pane ([`ViewOptions::claude`]): the caller
    /// copies Claude's last reply (`claude_reply_get`).
    pub copy_reply: bool,
    /// Ctrl+V found an image and no text in a remote window's pane: nothing was sent (the office
    /// cannot read this laptop's clipboard). The caller uploads the image instead.
    pub image_paste: bool,
    /// A paste the view did not send itself: it needs the person's yes first (several lines into a
    /// program that did not ask for bracketed paste), was cut to [`PASTE_MAX_BYTES`], or is large
    /// enough that cleaning it belongs off the UI thread. The caller asks or hands it to
    /// [`TerminalSource::paste`] on a worker.
    pub paste: Option<PasteRequest>,
}

/// The most text one paste carries (8 MiB). More is cut, and the person is told.
pub const PASTE_MAX_BYTES: usize = 8 * 1024 * 1024;
/// Pastes up to this size are cleaned and sent from the frame; bigger ones go to a worker.
const PASTE_INLINE_BYTES: usize = 64 * 1024;

/// A paste the view hands up instead of sending ([`ViewResponse::paste`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasteRequest {
    /// Already cut to [`PASTE_MAX_BYTES`].
    pub text: String,
    /// More than one line, and the program did not ask for bracketed paste: in a shell each line
    /// would run at once. Ask first.
    pub confirm: bool,
    /// The clipboard held more than [`PASTE_MAX_BYTES`].
    pub truncated: bool,
}

/// Decides what a clipboard paste becomes: `Ok(text)` is safe to send from the frame now,
/// `Err(request)` goes up to the app.
///
/// Without bracketed paste a line break is Enter. One line followed only by line breaks loses
/// them (SEC-72, Windows Terminal's trimPaste), so it waits at the prompt; more than one line
/// asks first.
pub fn plan_paste(mut text: String, mode: TermMode) -> Result<String, PasteRequest> {
    let truncated = text.len() > PASTE_MAX_BYTES;
    if truncated {
        let mut at = PASTE_MAX_BYTES;
        while !text.is_char_boundary(at) {
            at -= 1;
        }
        text.truncate(at);
    }
    let bracketed = mode.contains(TermMode::BRACKETED_PASTE);
    let body_len = text.trim_end_matches(['\r', '\n']).len();
    let confirm = !bracketed && text.get(..body_len).is_some_and(|b| b.contains(['\r', '\n']));
    if !bracketed && !confirm {
        text.truncate(body_len);
    }
    if confirm || truncated || text.len() > PASTE_INLINE_BYTES { Err(PasteRequest { text, confirm, truncated }) } else { Ok(text) }
}

/// The link under a clicked cell, read from the terminal now (not the hover cache of an earlier
/// frame). `None` when there is none, or the emulator is busy (a click is not worth waiting for).
fn link_at_click(source: &dyn TerminalSource, col: usize, row: usize) -> Option<String> {
    let term = source.terminal()?;
    let t = match term.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return None,
    };
    let link = t.link_at(col, row)?;
    link.spans.iter().any(|&(r, a, b)| r == row && (a..=b).contains(&col)).then_some(link.uri)
}

/// The link under the pointer, looked up again only when the cell or the screen changes.
struct Hover {
    /// (terminal generation, column, row).
    key: (u64, usize, usize),
    link: Option<Link>,
}

impl Hover {
    fn link_at(&self, col: usize, row: usize) -> Option<&Link> {
        self.link.as_ref().filter(|l| l.spans.iter().any(|&(r, a, b)| r == row && (a..=b).contains(&col)))
    }
}

/// The cell under `pos`: (column, row, in its right half), clamped to the grid.
#[allow(clippy::too_many_arguments)]
fn cell_of(pos: Pos2, origin: Pos2, ppp: f32, cell_w: f32, cell_h: f32, cols: u16, rows: u16) -> (usize, usize, bool) {
    let x = ((pos.x - origin.x) * ppp / cell_w).max(0.0);
    let y = ((pos.y - origin.y) * ppp / cell_h).max(0.0);
    let col = (x.floor() as usize).min(usize::from(cols).saturating_sub(1));
    let row = (y.floor() as usize).min(usize::from(rows).saturating_sub(1));
    (col, row, x.fract() >= 0.5)
}

/// Widget state for one place a terminal is shown.
pub struct TerminalView {
    id: Id,
    cache: Option<RenderCache>,
    ops: Vec<Op>,
    was_focused: bool,
    has_selection: bool,
    /// When output, not the person, took the selection away.
    selection_lost: Option<Instant>,
    mouse_down: Option<MouseButton>,
    /// Whether the press that began the current drag was reported to the program (as opposed to
    /// selecting locally). Latched at press: the release and the drag follow it even if Shift
    /// changed since.
    mouse_reported: bool,
    drag_origin: Option<(usize, usize)>,
    last_click: Option<(Instant, usize, usize, u8)>,
    wheel_accum: f32,
    preedit: String,
    grid: Option<GridSize>,
    /// Ctrl+V bookkeeping: egui-winit drops the press when the clipboard holds no text (a
    /// screenshot), but the release still arrives. See [`PasteWatch`].
    paste: PasteWatch,
    /// The link under the pointer (interactive views only).
    hover: Option<Hover>,
    /// This frame's [`ViewOptions::claude`] and [`ViewOptions::clean_copy`].
    claude: bool,
    clean_copy: bool,
    shift_enter_newline: bool,
    /// This frame's [`alt_is_meta`] (from [`ViewOptions::option_as_meta`]).
    alt_meta: bool,
    /// This frame's [`ViewOptions::remote`], and whether an image paste was refused this frame.
    remote: bool,
    image_key: &'static [u8],
    image_paste: bool,
    /// A paste to pass up this frame ([`ViewResponse::paste`]).
    paste_req: Option<PasteRequest>,
    /// Ctrl+Shift+C asked for Claude's last reply this frame.
    copy_reply: bool,
    /// The source's lock-free generation ([`TerminalSource::generation`]) when the view last held
    /// the lock: while it stands still the mesh is reused without locking.
    src_gen: Option<u64>,
    /// The emulator the view last showed, held weakly: while it is held its address cannot be
    /// taken by a new terminal (a restart or reconnect), so a pointer match is the same emulator.
    term_seen: Option<std::sync::Weak<std::sync::Mutex<Terminal>>>,
    /// The terminal's size then.
    term_size: Option<GridSize>,
    /// A synchronized update was open then: it must be flushed by its deadline, under the lock.
    sync_open: bool,
}

fn mods(m: egui::Modifiers) -> Mods {
    Mods { shift: m.shift, alt: m.alt, ctrl: m.ctrl }
}

/// Whether Alt (Option on a Mac) is a Meta key in a terminal: Alt+letter sends ESC+letter and the
/// text the key would type is dropped. Everywhere but macOS; there only with `OptionAsMeta`, since
/// Option types `@ [ ] { } | \ ~` on German, Nordic and French layouts.
fn alt_is_meta(mac: bool, option_as_meta: bool) -> bool {
    !mac || option_as_meta
}

/// What a copy shortcut does with nothing selected.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopyOnNothing {
    /// Ctrl+Shift+C (Cmd+Shift+C) in a Claude pane: Claude's last reply.
    Reply,
    /// Ctrl+C: ^C, as in any terminal.
    Interrupt,
    /// Cmd+C on a Mac: a copy of nothing. Only Ctrl+C interrupts there (it arrives as a key).
    Nothing,
}

/// The copy shortcut (Ctrl+C, or Cmd+C on a Mac, as egui reports it) with no selection.
fn copy_on_nothing(mac: bool, claude: bool, shift: bool) -> CopyOnNothing {
    if claude && shift {
        CopyOnNothing::Reply
    } else if mac {
        CopyOnNothing::Nothing
    } else {
        CopyOnNothing::Interrupt
    }
}

/// egui key → terminal key and the modifiers to encode it with. Plain text keys return `None`:
/// their text arrives as `Event::Text`. `meta`: [`alt_is_meta`]; when Alt is not a Meta key it
/// does not turn a letter into ESC+letter (the letter's text is typed instead).
fn map_key(key: egui::Key, m: egui::Modifiers, meta: bool) -> Option<(Key, Mods)> {
    use egui::Key as K;
    let named = Some(match key {
        K::Enter => Key::Enter,
        K::Tab => Key::Tab,
        K::Backspace => Key::Backspace,
        K::Escape => Key::Escape,
        K::ArrowUp => Key::Up,
        K::ArrowDown => Key::Down,
        K::ArrowLeft => Key::Left,
        K::ArrowRight => Key::Right,
        K::Home => Key::Home,
        K::End => Key::End,
        K::PageUp => Key::PageUp,
        K::PageDown => Key::PageDown,
        K::Insert => Key::Insert,
        K::Delete => Key::Delete,
        K::F1 => Key::F(1),
        K::F2 => Key::F(2),
        K::F3 => Key::F(3),
        K::F4 => Key::F(4),
        K::F5 => Key::F(5),
        K::F6 => Key::F(6),
        K::F7 => Key::F(7),
        K::F8 => Key::F(8),
        K::F9 => Key::F(9),
        K::F10 => Key::F(10),
        K::F11 => Key::F(11),
        K::F12 => Key::F(12),
        _ => {
            // Ctrl+x / Alt+x only. Ctrl+Alt is AltGr on Windows: that one types text. Cmd+x on a
            // Mac is the app's shortcut, never the terminal's.
            let alt = m.alt && meta;
            if m.ctrl == alt || m.mac_cmd {
                return None;
            }
            let name = key.name();
            let c = match key {
                K::Space => ' ',
                K::OpenBracket => '[',
                K::CloseBracket => ']',
                K::Backslash => '\\',
                K::Minus => '-',
                K::Slash => '/',
                K::Period => '.',
                K::Comma => ',',
                K::Semicolon => ';',
                K::Equals => '=',
                _ if name.len() == 1 => {
                    let c = name.chars().next()?.to_ascii_lowercase();
                    if m.shift && alt { c.to_ascii_uppercase() } else { c }
                }
                _ => return None,
            };
            return Some((Key::Char(c), Mods { shift: m.shift, alt, ctrl: m.ctrl }));
        }
    });
    named.map(|k| (k, mods(m)))
}

fn style_key(style: &TermStyle) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let p = &style.palette;
    for c in p.ansi.iter().chain([&p.foreground, &p.background, &p.cursor]) {
        (c.r, c.g, c.b).hash(&mut h);
    }
    style.selection.to_array().hash(&mut h);
    h.finish()
}

impl TerminalView {
    /// `id` must be unique among the views shown in one frame.
    pub fn new(id: Id) -> Self {
        Self {
            id,
            cache: None,
            ops: Vec::new(),
            was_focused: false,
            has_selection: false,
            selection_lost: None,
            mouse_down: None,
            mouse_reported: false,
            drag_origin: None,
            last_click: None,
            wheel_accum: 0.0,
            preedit: String::new(),
            grid: None,
            paste: PasteWatch::default(),
            hover: None,
            claude: false,
            clean_copy: false,
            shift_enter_newline: true,
            alt_meta: true,
            remote: false,
            image_key: CTRL_V,
            image_paste: false,
            paste_req: None,
            copy_reply: false,
            src_gen: None,
            term_seen: None,
            term_size: None,
            sync_open: false,
        }
    }

    /// The egui id the view takes focus under (for tests and focus requests).
    pub fn id(&self) -> Id {
        self.id
    }

    /// The address of the link under the pointer, if any.
    pub fn hovered_link(&self) -> Option<&str> {
        self.hover.as_ref().and_then(|h| h.link.as_ref()).map(|l| l.uri.as_str())
    }

    /// The last grid this view measured or drew.
    pub fn grid(&self) -> Option<GridSize> {
        self.grid
    }

    /// Draws `source` into `rect`.
    pub fn show(
        &mut self,
        ui: &mut Ui,
        source: &dyn TerminalSource,
        renderer: &mut TerminalRenderer,
        rect: Rect,
        opts: &ViewOptions,
    ) -> ViewResponse {
        let ctx = ui.ctx().clone();
        let ppp = ctx.pixels_per_point();
        let inner = inset(rect, opts);
        // The session's font size as a scale on the renderer's: metrics and glyphs at that size.
        let scale = opts.font_pt.filter(|p| p.is_finite() && *p > 0.0).map_or(1.0, |p| (p / renderer.fonts.size_pt.max(1.0)).clamp(0.25, 4.0));
        // The UI zoom (`UiZoomPercent`) scales points; the terminal keeps its own font size, so
        // its cells are measured at the native scale.
        let ui_zoom = ctx.zoom_factor();
        let scale = if ui_zoom.is_finite() && ui_zoom > 0.0 { scale / ui_zoom } else { scale };
        let sense = if opts.interactive { Sense::click_and_drag() } else { Sense::click() };
        let resp = ui.interact(rect, self.id, sense);
        let clicked = resp.is_pointer_button_down_on() || resp.clicked();

        let term = source.terminal();
        // Another emulator than the one last shown (a restarted or reconnected session): its
        // counts start over, so nothing read from the old one stands, not even a mesh whose
        // generation the new one happens to reach. The old one is held weakly, so the new one
        // can never sit at its address.
        if let Some(t) = &term
            && self.term_seen.as_ref().is_none_or(|w| w.as_ptr() != Arc::as_ptr(t))
        {
            self.term_seen = Some(Arc::downgrade(t));
            self.src_gen = None;
            self.term_size = None;
            self.cache = None;
            self.hover = None;
        }
        // The source's lock-free generation: when it has not moved since the view last held the
        // lock (and no synchronized update waits for its deadline), what was read then still holds.
        let src_gen = source.generation().filter(|_| term.is_some());
        let still = src_gen.is_some() && src_gen == self.src_gen && !self.sync_open;
        // Interactive: the grid follows the rect. Preview: the grid stays; the font shrinks.
        let (grid, zoom) = if opts.interactive {
            let m = renderer.fonts.metrics(ppp * scale);
            let cols = ((inner.width() * ppp) / m.cell_w).floor().clamp(2.0, 1000.0) as u16;
            let rows = ((inner.height() * ppp) / m.cell_h).floor().clamp(1.0, 500.0) as u16;
            let grid = GridSize { cols, rows, cell_width: m.cell_w as u16, cell_height: m.cell_h as u16 };
            // Before layout settles a rect can be degenerate; never report that as a size.
            if inner.width() > 8.0 && inner.height() > 8.0 {
                source.set_grid(grid);
            }
            (Some(grid), 1.0)
        } else {
            // A preview built less than its rebuild limit ago waits for its turn (`wait` below),
            // the old mesh standing: meanwhile its size is the one it was built at, no lock taken.
            let in_turn = self.ops.is_empty() && self.cache.as_ref().is_some_and(|c| ctx.input(|i| i.time) - c.built_at < PREVIEW_REBUILD);
            let size = if (still || in_turn) && self.term_size.is_some() {
                self.term_size
            } else {
                term.as_ref().and_then(|t| t.try_lock().ok().map(|t| t.size()))
            };
            let m = renderer.fonts.metrics(ppp * scale);
            // Previews are small but readable (the mock's 8.5 px), showing the bottom of the
            // screen where the prompt is; what does not fit is clipped at the top.
            let zoom = size.map_or(1.0, |g| (inner.width() / (f32::from(g.cols) * m.cell_w / ppp)).min(1.0));
            (size, zoom.clamp(PREVIEW_MIN_ZOOM, 1.0))
        };
        self.grid = grid.or(self.grid);
        // Metrics at the zoomed scale: cells in physical pixels of a smaller font.
        let m = renderer.fonts.metrics(ppp * zoom * scale);
        let mut origin = pos2((inner.min.x * ppp).round() / ppp, (inner.min.y * ppp).round() / ppp);
        if !opts.interactive
            && let Some(g) = grid
        {
            let h = f32::from(g.rows) * m.cell_h / ppp;
            if h > inner.height() {
                origin.y = ((inner.max.y - h) * ppp).round() / ppp;
            }
        }

        let modal = ui.ctx().data(|d| d.get_temp::<bool>(modal_id())).unwrap_or(false);
        if opts.interactive && !modal && (opts.request_focus || resp.is_pointer_button_down_on()) && !resp.has_focus() {
            resp.request_focus();
        }
        let focused = opts.interactive && !modal && resp.has_focus();
        if focused {
            ui.memory_mut(|mem| {
                mem.set_focus_lock_filter(self.id, egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true });
            });
        }
        let mode = source.mode();
        if opts.interactive && focused != self.was_focused {
            self.was_focused = focused;
            source.focus_changed(focused);
        }
        let mut open_link = None;
        self.claude = opts.claude;
        self.clean_copy = opts.clean_copy;
        self.shift_enter_newline = opts.shift_enter_newline;
        self.alt_meta = alt_is_meta(cfg!(target_os = "macos"), opts.option_as_meta);
        self.copy_reply = false;
        self.remote = opts.remote;
        self.image_key = opts.image_key;
        self.image_paste = false;
        self.paste_req = None;
        if opts.interactive
            && let Some(g) = grid
        {
            open_link = self.handle_input(ui, source, &resp, focused, mode, origin, ppp, m.cell_w, m.cell_h, g.cols, g.rows);
        }
        // The cell under the pointer, for links (interactive views, pointer on the cells).
        let pointer_cell = match grid {
            Some(g) if opts.interactive && resp.contains_pointer() => ui
                .input(|i| i.pointer.hover_pos())
                .filter(|p| inner.contains(*p))
                .map(|p| cell_of(p, origin, ppp, m.cell_w, m.cell_h, g.cols, g.rows)),
            _ => None,
        };
        if pointer_cell.is_none() {
            self.hover = None;
        }

        // Build or reuse the mesh.
        let now = Instant::now();
        // Nothing moved since the view last held the lock (no output, resize, scroll, selection,
        // pointer cell or style change): the mesh stands, and the reader thread is not contended.
        let reuse = still
            && self.ops.is_empty()
            && self.cache.as_ref().is_some_and(|c| {
                let hover_ok = pointer_cell.is_none_or(|(col, row, _)| self.hover.as_ref().is_some_and(|h| h.key == (c.key.generation, col, row)));
                let now_key = CacheKey {
                    origin,
                    ppp,
                    focused,
                    epoch: renderer.atlas.as_ref().map_or(u64::MAX, |a| a.epoch),
                    px: m.px,
                    style: style_key(&opts.style),
                    ..c.key
                };
                hover_ok && now_key == c.key
            });
        // A preview drawn moments ago, laid out the same: only its content moved. It waits for its
        // turn (the old mesh stands meanwhile) and asks for a frame then.
        let wait = self
            .cache
            .as_ref()
            .filter(|_| !opts.interactive && !reuse && self.ops.is_empty())
            .filter(|c| {
                c.key.origin == origin
                    && c.key.ppp == ppp
                    && c.key.focused == focused
                    && c.key.px == m.px
                    && c.key.style == style_key(&opts.style)
                    && Some(c.key.epoch) == renderer.atlas.as_ref().map(|a| a.epoch)
            })
            .map(|c| PREVIEW_REBUILD - (ctx.input(|i| i.time) - c.built_at))
            .filter(|w| *w > 0.0);
        if let Some(w) = wait {
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(w));
        }
        if let Some(term) = term.filter(|_| !reuse && wait.is_none()) {
            let guard = match term.try_lock() {
                Ok(g) => Some(g),
                Err(std::sync::TryLockError::Poisoned(p)) => Some(p.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => None,
            };
            match guard {
                Some(mut t) => {
                    renderer.frame.locks += 1;
                    self.apply_ops(&mut t, &ctx);
                    t.flush_sync_if_due(now);
                    // One logical line, and only when the cell or the screen changed.
                    if let Some((col, row, _)) = pointer_cell {
                        let key = (t.generation(), col, row);
                        if self.hover.as_ref().map(|h| h.key) != Some(key) {
                            self.hover = Some(Hover { key, link: t.link_at(col, row) });
                        }
                    }
                    if let Some(deadline) = t.sync_deadline() {
                        ctx.request_repaint_after(deadline.saturating_duration_since(now));
                    }
                    let size = t.size();
                    self.src_gen = src_gen;
                    self.term_size = Some(size);
                    self.sync_open = t.sync_deadline().is_some();
                    let atlas = renderer.atlas.get_or_insert_with(|| GlyphAtlas::new(&ctx));
                    let key = CacheKey {
                        generation: t.generation(),
                        origin,
                        ppp,
                        focused,
                        epoch: atlas.epoch,
                        px: m.px,
                        grid: (size.cols, size.rows),
                        style: style_key(&opts.style),
                    };
                    if self.cache.as_ref().map(|c| c.key) != Some(key) {
                        let tb = Instant::now();
                        let mut key = key;
                        let mut built = render::build(&t, &mut renderer.fonts, atlas, origin, ppp, m, focused, &opts.style);
                        renderer.frame.rebuilds += 1;
                        if atlas.full {
                            // The atlas ran out of room mid-build: evict everything and build
                            // again on the empty atlas, in this same frame. If it overflows even
                            // then (more glyphs on this pane than one atlas holds) keep what fits
                            // and do not clear again: clearing on every frame would re-rasterise
                            // the lot at full frame rate. Other panes' cached meshes point into
                            // the evicted glyphs; the epoch change rebuilds them, and the repaint
                            // below shows that (throttled when overflows repeat).
                            atlas.clear();
                            built = render::build(&t, &mut renderer.fonts, atlas, origin, ppp, m, focused, &opts.style);
                            renderer.frame.rebuilds += 1;
                            atlas.full = false;
                            key.epoch = atlas.epoch;
                            ctx.request_repaint_after(atlas.overflow_repaint_delay(now));
                        }
                        renderer.frame.build_ms += tb.elapsed().as_secs_f32() * 1000.0;
                        self.cache =
                            Some(RenderCache { mesh: Arc::new(built.mesh), key, cursor_rect: built.cursor_rect, built_at: ctx.input(|i| i.time) });
                    }
                }
                None => {
                    renderer.frame.lock_misses += 1;
                    // The reader holds it (output streaming in): try again shortly, not at once (an
                    // immediate repaint spins the frame loop for as long as the output lasts).
                    ctx.request_repaint_after(LOCK_RETRY);
                }
            }
        }
        renderer.frame.views += 1;

        // Paint.
        let painter = ui.painter_at(rect);
        let bg = opts.style.palette.background;
        painter.rect_filled(rect, 0.0, Color32::from_rgb(bg.r, bg.g, bg.b));
        if let Some(cache) = &self.cache {
            painter.add(Shape::Mesh(cache.mesh.clone()));
        }
        // The link under the pointer: underlined, its address in a tooltip, a hand with Ctrl.
        if let Some((col, row, _)) = pointer_cell
            && let Some(link) = self.hover.as_ref().and_then(|h| h.link_at(col, row))
        {
            let fg = opts.style.palette.foreground;
            let stroke = egui::Stroke::new(crate::theme::size::HAIRLINE, Color32::from_rgb(fg.r, fg.g, fg.b));
            let (cw, ch) = (m.cell_w / ppp, m.cell_h / ppp);
            for &(r, a, b) in &link.spans {
                let y = origin.y + (r as f32 + 1.0) * ch - crate::theme::size::HAIRLINE;
                painter.hline((origin.x + a as f32 * cw)..=(origin.x + (b as f32 + 1.0) * cw), y, stroke);
            }
            let tip = if link_opens(&link.uri) {
                format!("{}\n{} to open", link.uri, if cfg!(target_os = "macos") { "Cmd+click" } else { "Ctrl+click" })
            } else {
                format!("{}\nOnly http and https links open from here", link.uri)
            };
            let _ = resp.clone().on_hover_text_at_pointer(tip);
            if ctx.input(|i| i.modifiers.command) {
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }
        }
        if focused && let Some(cache) = &self.cache {
            let cursor_rect = cache.cursor_rect;
            ctx.output_mut(|o| {
                o.ime = Some(egui::output::IMEOutput { purpose: egui::IMEPurpose::Terminal, rect, cursor_rect, should_interrupt_composition: false });
            });
            if !self.preedit.is_empty() {
                let fg = opts.style.palette.foreground;
                let fg = Color32::from_rgb(fg.r, fg.g, fg.b);
                let font = egui::FontId::monospace(renderer.fonts.size_pt * scale);
                let galley = painter.layout_no_wrap(self.preedit.clone(), font, fg);
                let r = Rect::from_min_size(cursor_rect.min, galley.size());
                painter.rect_filled(r.expand(1.0), 0.0, Color32::from_rgb(bg.r, bg.g, bg.b));
                painter.galley(r.min, galley, fg);
                painter.hline(r.x_range(), r.max.y, egui::Stroke::new(1.0, fg));
            }
        }
        if opts.interactive && !modal && (opts.request_focus || resp.is_pointer_button_down_on()) && !resp.has_focus() {
            resp.request_focus();
        }
        if false {
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, "terminal"));
        }
        ViewResponse {
            response: resp,
            grid,
            focused,
            clicked,
            open_link,
            copy_reply: std::mem::take(&mut self.copy_reply),
            image_paste: std::mem::take(&mut self.image_paste),
            paste: self.paste_req.take(),
        }
    }

    /// The state text to draw over an empty view (`None` while running).
    pub fn placeholder(source: &dyn TerminalSource) -> Option<String> {
        match source.state() {
            SourceState::Starting => Some("Starting…".into()),
            SourceState::Running | SourceState::Stale => None,
            SourceState::Failed(e) => Some(format!("Could not start: {e}")),
            SourceState::Exited(code) => Some(match code {
                Some(c) => format!("The process exited with code {c}."),
                None => "The process exited.".into(),
            }),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn handle_input(
        &mut self,
        ui: &Ui,
        source: &dyn TerminalSource,
        resp: &Response,
        focused: bool,
        mode: TermMode,
        origin: Pos2,
        ppp: f32,
        cell_w: f32,
        cell_h: f32,
        cols: u16,
        rows: u16,
    ) -> Option<String> {
        let events = ui.input(|i| i.events.clone());
        let body = resp.rect;
        let hovered = resp.hovered() || resp.contains_pointer();
        let to_cell = |pos: Pos2| cell_of(pos, origin, ppp, cell_w, cell_h, cols, rows);
        let mut open_link = None;
        let mut typed = false;
        let mut pressed_here = false;
        if !focused {
            // What happens to a V meanwhile is not seen: nothing of it may stand when the keys return.
            self.paste = PasteWatch::default();
        } else if self.paste.step(&events, ui.input(|i| i.modifiers), ui.input(|i| i.time)) {
            // A paste of something that isn't text (an image): send the program's own image-paste
            // key (`image_paste_key`), so it (Claude Code) reads the clipboard itself. A remote
            // pane cannot: the office would read its own clipboard, so nothing is sent.
            if self.remote {
                self.image_paste = true;
            } else {
                source.send_key(self.image_key);
                typed = true;
            }
        }
        for ev in events {
            match ev {
                Event::Text(text) if focused => {
                    // Alt+x as Meta sends ESC+x from its key event; its text is not typed too.
                    let alt_only = ui.input(|i| i.modifiers.alt && !i.modifiers.ctrl);
                    if !(alt_only && self.alt_meta) {
                        source.send_key(&input::typed(&text, false).0);
                        typed = true;
                    }
                }
                Event::Key { key, pressed: true, modifiers, .. } if focused => {
                    // Shift+PgUp / PgDn page through the scrollback, Ctrl+Shift+Home / End jump to
                    // its top / bottom. A full-screen program (vim, less) gets them as keys.
                    if let Some(op) = scrollback_key(key, modifiers, mode, rows) {
                        self.ops.push(op);
                    } else if let Some((k, km)) = map_key(key, modifiers, self.alt_meta)
                        && let Some(bytes) = input::encode_key_with(k, km, mode, self.shift_enter_newline)
                    {
                        source.send_key(&bytes.0);
                        typed = true;
                    }
                }
                Event::Copy if focused => {
                    // egui sends no modifiers with a copy: read them now. Ctrl+C and
                    // Ctrl+Shift+C both arrive here.
                    let m = ui.input(|i| i.modifiers);
                    if self.has_selection {
                        self.ops.push(Op::Copy { raw: m.alt });
                    } else {
                        let just_lost = self.selection_lost.take().is_some_and(|t| t.elapsed() < LOST_SELECTION_GRACE);
                        match copy_on_nothing(cfg!(target_os = "macos"), self.claude, m.shift) {
                            CopyOnNothing::Reply => self.copy_reply = true,
                            // Meant for the text that was highlighted until a moment ago.
                            CopyOnNothing::Interrupt if just_lost => {}
                            CopyOnNothing::Interrupt => {
                                source.send_key(&[0x03]);
                                typed = true;
                            }
                            CopyOnNothing::Nothing => {}
                        }
                    }
                }
                // Cmd+X on a Mac is the app's Cut, not ^X (Ctrl+X arrives as a key).
                Event::Cut if focused && !cfg!(target_os = "macos") => {
                    source.send_key(&[0x18]);
                    typed = true;
                }
                Event::Paste(text) if focused => {
                    // Clipboard text is untrusted: bracketed paste, never typed; several lines into
                    // a program without bracketed paste ask first; the size is capped.
                    match plan_paste(text, mode) {
                        Ok(text) => source.paste(&text),
                        Err(req) => self.paste_req = Some(req),
                    }
                    typed = true;
                }
                Event::Ime(ImeEvent::Preedit { text, .. }) if focused => self.preedit = text,
                Event::Ime(ImeEvent::Commit(text)) if focused => {
                    self.preedit.clear();
                    source.send_key(&input::typed(&text, false).0);
                    typed = true;
                }
                Event::PointerButton { pos, button, pressed, modifiers } => {
                    let b = match button {
                        egui::PointerButton::Primary => MouseButton::Left,
                        egui::PointerButton::Secondary => MouseButton::Right,
                        egui::PointerButton::Middle => MouseButton::Middle,
                        _ => continue,
                    };
                    let report = input::mouse_reporting(mode) && !modifiers.shift;
                    let (col, row, right_half) = to_cell(pos);
                    pressed_here |= pressed && hovered && body.contains(pos);
                    // Ctrl+click (Cmd+click) on a link opens it, even where the program reads
                    // the mouse; it starts no selection and reaches no program.
                    if pressed
                        && b == MouseButton::Left
                        && modifiers.command
                        && body.contains(pos)
                        && hovered
                        && let Some(uri) = link_at_click(source, col, row)
                    {
                        // Looked up now, under the terminal lock, from the clicked cell: the
                        // hover cache is the previous frame's and the screen may have moved.
                        open_link = Some(uri);
                        continue;
                    }
                    if pressed && body.contains(pos) && hovered {
                        if report {
                            if let Some(bytes) = input::encode_mouse(MouseAction::Press(b), col as u32, row as u32, mods(modifiers), mode) {
                                source.send_mouse(&bytes.0);
                            }
                            self.mouse_down = Some(b);
                            self.mouse_reported = true;
                        } else if b == MouseButton::Left {
                            let now = Instant::now();
                            let clicks = match self.last_click {
                                Some((t, c, r, n)) if now.duration_since(t).as_millis() < 400 && c == col && r == row => (n % 3) + 1,
                                _ => 1,
                            };
                            self.last_click = Some((now, col, row, clicks));
                            self.ops.push(Op::SelStart { col, row, right_half, clicks });
                            self.has_selection = clicks > 1;
                            self.mouse_down = Some(b);
                            self.mouse_reported = false;
                            self.drag_origin = Some((col, row));
                        }
                    } else if !pressed && self.mouse_down == Some(b) {
                        // The release goes where the press went, whatever Shift says now.
                        let report = self.mouse_reported && input::mouse_reporting(mode);
                        if report && let Some(bytes) = input::encode_mouse(MouseAction::Release(b), col as u32, row as u32, mods(modifiers), mode) {
                            source.send_mouse(&bytes.0);
                        }
                        if !self.mouse_reported && !self.has_selection {
                            self.ops.push(Op::SelClear);
                        }
                        self.mouse_down = None;
                        self.drag_origin = None;
                    }
                }
                Event::PointerMoved(pos) => {
                    let (col, row, right_half) = to_cell(pos);
                    let shift = ui.input(|i| i.modifiers.shift);
                    let report = input::mouse_reporting(mode) && !shift;
                    match self.mouse_down {
                        Some(b) if self.mouse_reported => {
                            if let Some(bytes) =
                                input::encode_mouse(MouseAction::Motion { held: Some(b) }, col as u32, row as u32, Mods::default(), mode)
                            {
                                source.send_mouse(&bytes.0);
                            }
                        }
                        Some(MouseButton::Left) => {
                            if self.drag_origin != Some((col, row)) {
                                self.has_selection = true;
                            }
                            self.ops.push(Op::SelUpdate { col, row, right_half });
                        }
                        Some(_) => {}
                        None if report && hovered && body.contains(pos) => {
                            if let Some(bytes) =
                                input::encode_mouse(MouseAction::Motion { held: None }, col as u32, row as u32, Mods::default(), mode)
                            {
                                source.send_mouse(&bytes.0);
                            }
                        }
                        None => {}
                    }
                }
                Event::MouseWheel { unit, delta, modifiers, .. } if hovered => {
                    let lines = match unit {
                        egui::MouseWheelUnit::Line => delta.y,
                        egui::MouseWheelUnit::Point => delta.y * ppp / cell_h,
                        egui::MouseWheelUnit::Page => delta.y * f32::from(rows),
                    };
                    self.wheel_accum += lines;
                    let n = self.wheel_accum.trunc() as i32;
                    self.wheel_accum -= n as f32;
                    if n == 0 {
                        continue;
                    }
                    let pos = ui.input(|i| i.pointer.hover_pos()).unwrap_or(body.center());
                    let (col, row, _) = to_cell(pos);
                    if input::mouse_reporting(mode) && !modifiers.shift {
                        let action = if n > 0 { MouseAction::WheelUp } else { MouseAction::WheelDown };
                        for _ in 0..n.unsigned_abs().min(10) {
                            if let Some(bytes) = input::encode_mouse(action, col as u32, row as u32, mods(modifiers), mode) {
                                source.send_mouse(&bytes.0);
                            }
                        }
                    } else if mode.contains(TermMode::ALT_SCREEN) && mode.contains(TermMode::ALTERNATE_SCROLL) {
                        let key = if n > 0 { Key::Up } else { Key::Down };
                        for _ in 0..n.unsigned_abs().min(10) {
                            if let Some(bytes) = input::encode_key(key, Mods::default(), mode) {
                                source.send_mouse(&bytes.0);
                            }
                        }
                    } else {
                        self.ops.push(Op::Scroll(n * 3));
                    }
                }
                _ => {}
            }
        }
        if typed || pressed_here {
            source.claim_size();
        }
        if typed {
            self.ops.push(Op::ScrollBottom);
            if self.has_selection {
                self.ops.push(Op::SelClear);
                self.has_selection = false;
            }
        }
        open_link
    }

    fn apply_ops(&mut self, t: &mut Terminal, ctx: &egui::Context) {
        for op in std::mem::take(&mut self.ops) {
            let offset = t.term().grid().display_offset() as i32;
            let point = |col: usize, row: usize| Point::new(Line(row as i32 - offset), Column(col));
            match op {
                Op::Scroll(n) => t.scroll(n),
                Op::ScrollTop => t.scroll_to_top(),
                Op::ScrollBottom => t.scroll_to_bottom(),
                Op::SelStart { col, row, right_half, clicks } => {
                    let ty = match clicks {
                        1 => SelectionType::Simple,
                        2 => SelectionType::Semantic,
                        _ => SelectionType::Lines,
                    };
                    let side = if right_half { Side::Right } else { Side::Left };
                    t.term_mut().selection = Some(Selection::new(ty, point(col, row), side));
                    t.touch();
                }
                Op::SelUpdate { col, row, right_half } => {
                    let side = if right_half { Side::Right } else { Side::Left };
                    if let Some(sel) = t.term_mut().selection.as_mut() {
                        sel.update(point(col, row), side);
                    }
                    t.touch();
                }
                Op::SelClear => {
                    if t.term().selection.is_some() {
                        t.term_mut().selection = None;
                        t.touch();
                    }
                    self.has_selection = false;
                }
                Op::Copy { raw } => {
                    if let Some(text) = super::selection::visible_text(t)
                        && !text.is_empty()
                    {
                        let text = if self.clean_copy && !raw {
                            // The column the selection starts at: its first row may be partial.
                            let first_col = t.term().selection.as_ref().and_then(|s| s.to_range(t.term())).map_or(0, |r| r.start.column.0);
                            let clean = super::claude_copy::clean(&text, t.term().columns(), first_col);
                            if clean.is_empty() { text } else { clean }
                        } else {
                            text
                        };
                        ctx.copy_text(text);
                    }
                }
            }
        }
        // What is highlighted decides what Ctrl+C does. The emulator knows: output clears a selection,
        // a drag may cover nothing, and another pane on the same session may have made one.
        if self.has_selection && t.term().selection.is_none() {
            self.selection_lost = Some(Instant::now());
        }
        self.has_selection = t.term().selection.as_ref().is_some_and(|s| s.to_range(t.term()).is_some());
        if self.has_selection {
            self.selection_lost = None;
        }
    }
}

/// How long after output took the selection away one Ctrl+C is ignored instead of interrupting the
/// program: it was meant to copy.
const LOST_SELECTION_GRACE: std::time::Duration = std::time::Duration::from_secs(1);

/// Whether `open_url` would open it (the tooltip says so up front; the engine decides).
fn link_opens(uri: &str) -> bool {
    let lower = uri.trim().to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://")
}

/// Ctrl+V (Cmd+V) with no text on the clipboard: egui-winit turns the shortcut into a text paste
/// and drops the key press when there is no text, so a copied image never shows up as an event.
/// The release still does: a V released with Ctrl held (or let go a moment before, as fingers do),
/// with no press egui saw and no text pasted, is a paste of something else. (After
/// craft-anything's `ui-egui/src/paste.rs`.)
#[derive(Debug, Clone, Copy, Default, PartialEq)]
struct PasteWatch {
    /// egui saw the V go down: it is a key, not a paste.
    down: bool,
    text_pasted: bool,
    /// Ctrl (Cmd) was held last frame, and when it was last seen held. Frames are drawn on input
    /// only, so the frame that sees it go up counts as held too.
    held: bool,
    command_at: Option<f64>,
}

/// How long after Ctrl goes up the V may follow, in seconds.
const PASTE_RELEASE_GAP: f64 = 0.5;

impl PasteWatch {
    /// The events of a frame drawn at `now` (seconds), with the modifiers held at its end. Returns
    /// whether they hold an image paste.
    fn step(&mut self, events: &[Event], held: egui::Modifiers, now: f64) -> bool {
        if held.command || self.held {
            self.command_at = Some(now);
        }
        self.held = held.command;
        let mut wanted = false;
        for e in events {
            match e {
                Event::Key { key: egui::Key::V, pressed: true, .. } => self.down = true,
                Event::Paste(_) => self.text_pasted = true,
                Event::Key { key: egui::Key::V, pressed: false, modifiers, .. } => {
                    let command = modifiers.command || self.command_at.is_some_and(|t| now - t <= PASTE_RELEASE_GAP);
                    wanted |= command && !self.down && !self.text_pasted;
                    self.down = false;
                    self.text_pasted = false;
                }
                Event::Key { modifiers, .. } | Event::ModifiersChanged(modifiers) if modifiers.command => self.command_at = Some(now),
                _ => {}
            }
        }
        wanted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_page_keys_scroll_the_scrollback_but_a_full_screen_program_keeps_them() {
        use egui::{Key as K, Modifiers as M};
        let ctrl_shift = M { ctrl: true, shift: true, ..M::NONE };
        let main = TermMode::empty();
        assert!(matches!(scrollback_key(K::PageUp, M::SHIFT, main, 30), Some(Op::Scroll(29))));
        assert!(matches!(scrollback_key(K::PageDown, M::SHIFT, main, 30), Some(Op::Scroll(-29))));
        assert!(matches!(scrollback_key(K::Home, ctrl_shift, main, 30), Some(Op::ScrollTop)));
        assert!(matches!(scrollback_key(K::End, ctrl_shift, main, 30), Some(Op::ScrollBottom)));
        assert!(matches!(scrollback_key(K::PageUp, M::SHIFT, main, 1), Some(Op::Scroll(1))), "a page is at least a line");
        // Shift+Home selects to the line start in a shell; plain PgUp and Alt chords are the program's.
        assert!(scrollback_key(K::Home, M::SHIFT, main, 30).is_none());
        assert!(scrollback_key(K::PageUp, M::NONE, main, 30).is_none());
        assert!(scrollback_key(K::PageUp, M { alt: true, shift: true, ..M::NONE }, main, 30).is_none());
        assert!(scrollback_key(K::PageUp, M::SHIFT, TermMode::ALT_SCREEN, 30).is_none(), "vim and less get the key");
    }

    fn key(pressed: bool, command: bool) -> Event {
        let modifiers = if command { egui::Modifiers::COMMAND } else { egui::Modifiers::NONE };
        Event::Key { key: egui::Key::V, physical_key: None, pressed, repeat: false, modifiers }
    }

    fn mods_of(ctrl: bool, alt: bool, shift: bool) -> egui::Modifiers {
        egui::Modifiers { alt, ctrl, shift, mac_cmd: false, command: ctrl }
    }

    #[test]
    fn alt_is_meta_except_option_on_a_mac() {
        assert!(alt_is_meta(false, false));
        assert!(alt_is_meta(false, true));
        assert!(!alt_is_meta(true, false));
        assert!(alt_is_meta(true, true));
    }

    #[test]
    fn option_letter_types_text_unless_option_is_meta() {
        let alt = mods_of(false, true, false);
        let m = |shift, alt, ctrl| Mods { shift, alt, ctrl };
        // Alt as Meta: Alt+b is ESC b.
        assert_eq!(map_key(egui::Key::B, alt, true), Some((Key::Char('b'), m(false, true, false))));
        assert_eq!(map_key(egui::Key::B, mods_of(false, true, true), true), Some((Key::Char('B'), m(true, true, false))));
        // Option as a text modifier: no key bytes; the layout's character arrives as text.
        assert_eq!(map_key(egui::Key::L, alt, false), None);
        // Ctrl+Option+c is still Ctrl+c, without the ESC.
        assert_eq!(map_key(egui::Key::C, mods_of(true, true, false), false), Some((Key::Char('c'), m(false, false, true))));
        // Ctrl+Alt is AltGr where Alt is Meta: text.
        assert_eq!(map_key(egui::Key::Q, mods_of(true, true, false), true), None);
        // Named keys keep Alt either way (Option+Left is Alt+Left).
        assert_eq!(map_key(egui::Key::ArrowLeft, alt, false), Some((Key::Left, m(false, true, false))));
        // Cmd+letter on a Mac never reaches the terminal, Option or not.
        let cmd = egui::Modifiers { alt: true, mac_cmd: true, command: true, ..Default::default() };
        assert_eq!(map_key(egui::Key::K, cmd, true), None);
    }

    #[test]
    fn cmd_c_on_nothing_never_interrupts_on_a_mac() {
        // Windows and Linux: Ctrl+C is the copy shortcut and interrupts when nothing is selected.
        assert_eq!(copy_on_nothing(false, false, false), CopyOnNothing::Interrupt);
        assert_eq!(copy_on_nothing(false, true, false), CopyOnNothing::Interrupt);
        assert_eq!(copy_on_nothing(false, true, true), CopyOnNothing::Reply);
        // macOS: Cmd+C is the copy; it never sends ^C (Ctrl+C arrives as a key and does).
        assert_eq!(copy_on_nothing(true, false, false), CopyOnNothing::Nothing);
        assert_eq!(copy_on_nothing(true, true, false), CopyOnNothing::Nothing);
        assert_eq!(copy_on_nothing(true, true, true), CopyOnNothing::Reply);
        // Ctrl+C on a Mac: a key event, encoded as ^C.
        let ctrl = egui::Modifiers { ctrl: true, ..Default::default() };
        let (k, m) = map_key(egui::Key::C, ctrl, false).unwrap();
        assert_eq!(input::encode_key_with(k, m, TermMode::empty(), true).unwrap().0, vec![0x03]);
    }

    #[test]
    fn an_image_paste_is_alt_v_only_for_claude_on_windows_itself() {
        assert_eq!(image_paste_key(true, true, true), b"\x1bv");
        // Claude in WSL or over SSH, other programs, and Claude on Linux or a Mac: ^V.
        assert_eq!(image_paste_key(true, true, false), [0x16]);
        assert_eq!(image_paste_key(true, false, true), [0x16]);
        assert_eq!(image_paste_key(false, true, true), [0x16]);
    }

    #[test]
    fn image_paste_is_a_release_without_press_or_text() {
        let mut w = PasteWatch::default();
        // Text on the clipboard: egui saw the paste; no raw ^V.
        assert!(!w.step(&[Event::Paste("x".into()), key(false, true)], egui::Modifiers::COMMAND, 0.0));
        // Image on the clipboard: only the release arrives.
        assert!(w.step(&[key(false, true)], egui::Modifiers::COMMAND, 0.0));
        // Typing a plain v is no paste.
        assert!(!w.step(&[key(true, false), key(false, false)], egui::Modifiers::NONE, 10.0));
        // Nor is one typed right after a shortcut.
        assert!(!w.step(&[], egui::Modifiers::COMMAND, 11.0));
        assert!(!w.step(&[key(true, false)], egui::Modifiers::NONE, 11.1));
        assert!(!w.step(&[key(false, false)], egui::Modifiers::NONE, 11.2));
    }

    #[test]
    fn an_image_paste_counts_when_ctrl_goes_up_before_the_v() {
        let mut w = PasteWatch::default();
        assert!(!w.step(&[], egui::Modifiers::COMMAND, 0.0));
        // Ctrl was held for a while with nothing drawn; it is up, the V is still down.
        assert!(!w.step(&[], egui::Modifiers::NONE, 3.0));
        assert!(w.step(&[key(false, false)], egui::Modifiers::NONE, 3.1));
        // A V that comes up long after belongs to something else.
        assert!(!w.step(&[key(false, false)], egui::Modifiers::NONE, 9.0));
    }

    #[test]
    fn an_image_paste_counts_after_a_copy_or_a_cut() {
        for e in [Event::Copy, Event::Cut] {
            let mut w = PasteWatch::default();
            assert!(!w.step(&[e], egui::Modifiers::COMMAND, 0.0));
            assert!(!w.step(&[], egui::Modifiers::NONE, 0.0));
            assert!(w.step(&[key(false, true)], egui::Modifiers::COMMAND, 0.0));
        }
    }
}
