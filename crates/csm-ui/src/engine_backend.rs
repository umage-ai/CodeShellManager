//! The real backend: the screens draw `engine.view()` mapped to a [`UiModel`], panes draw the
//! engine's [`TerminalHandle`]s, and every action is a tool call the engine applies itself.
//!
//! - [`EngineBackend::model`] maps the engine's [`Snapshot`] (rebuilt only when its `version`
//!   changes) plus the few things the snapshot doesn't carry: the theme and launch commands (read
//!   from the state at start-up, then followed from `settings_set` replies), the WPF import offer,
//!   and the shutdown board, which is built from `QuitProgress` events.
//! - [`EngineTerminal`] adapts a [`TerminalHandle`] to [`TerminalSource`]: the first measured grid
//!   starts the PTY at exactly that size (the engine's rule), later ones resize it only when they
//!   change, keystrokes go through `send_key` (which acknowledges unseen results), mouse reports
//!   through `send_mouse`, clipboard text through `paste`.
//! - A waker thread turns engine events, snapshot republishes and terminal output into repaints,
//!   so nothing polls on the UI thread and an idle window doesn't redraw. A frame drawn while it
//!   is slow (input into a pane) brings it back to its fast pace at once.
//!
//! Status: the engine's nine states map to the UI's vocabulary one to one, except `exited`, which
//! is shown as Idle with "Exited · code N" as its word (`SessionView::exited`), everywhere the
//! status word appears (sidebar, pane header, palette, inspector, busy dialog).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use csm_core::models::{ALL_LAYOUT_KEY, GroupLayout, InspectorTab as CoreTab, LayoutMode as CoreMode};
use csm_engine::{Effects, Engine, Event, GroupView as EngineGroupView, Reply, Snapshot, Status as EngineStatus, TerminalHandle};
use csm_term::alacritty_terminal::term::TermMode;
use csm_term::input::AppAuthored;
use csm_term::{GridSize, Terminal};

use crate::backend::{Backend, Call, Notice, ToolPort};
use crate::model::*;
use crate::terminal::{SourceState, TerminalSource, lock};
use crate::theme::ThemeKind;

/// What the app knows before the engine starts (read from the state and the disk at start-up,
/// never in a frame).
#[derive(Debug, Clone, Default)]
pub struct EngineOptions {
    pub theme: ThemeKind,
    /// The quick-open's commands (`AppSettings::launch_commands`).
    pub launch_commands: Vec<String>,
    /// Extra folders the quick-open offers (home, the current folder).
    pub folders: Vec<String>,
    /// The WPF app's `state.json`, when it exists: offered on the empty screen.
    pub wpf_import: Option<String>,
    /// The board's budget before the engine reports one (`Snapshot::quit_budget_ms`).
    pub shutdown_budget_s: f32,
}

/// The settings value of a theme (`AppSettings::theme`: `dark` / `light`).
pub fn theme_setting(kind: ThemeKind) -> &'static str {
    match kind {
        ThemeKind::Mocha => "dark",
        ThemeKind::Latte => "light",
    }
}

/// `dark`/`mocha` → Mocha, `light`/`latte` → Latte; anything else is the default (dark).
pub fn theme_from_setting(v: &str) -> ThemeKind {
    match v.trim().to_ascii_lowercase().as_str() {
        "light" | "latte" => ThemeKind::Latte,
        _ => ThemeKind::Mocha,
    }
}

/// The shutdown board while `app_quit` runs.
struct Quit {
    started: Instant,
    rows: Vec<ShutdownRow>,
}

pub struct EngineBackend {
    engine: Engine,
    opts: EngineOptions,
    theme: ThemeKind,
    version: Option<u64>,
    snap: Arc<UiModel>,
    terms: HashMap<SessionId, Arc<EngineTerminal>>,
    /// Sessions that had a process in the previous snapshot (the board's rows when a quit starts).
    last_live: Vec<SessionId>,
    quit: Option<Quit>,
    quit_ready: bool,
    waker: Option<Arc<AtomicBool>>,
    /// What the waker watches for output (`Backend::watch_output`).
    watch: Arc<Mutex<Watch>>,
    /// The Git tab's details, from git tool replies.
    git: crate::git_model::GitDetails,
    /// The usage numbers, from the usage tools' replies.
    usage: crate::usage_model::UsageDetails,
    /// The Docs tab's project docs, from the docs tools' replies.
    docs: crate::docs_model::DocsDetails,
}

impl EngineBackend {
    pub fn new(engine: Engine, opts: EngineOptions) -> Self {
        let theme = opts.theme;
        let mut b = EngineBackend {
            engine,
            opts,
            theme,
            version: None,
            snap: Arc::new(UiModel::default()),
            terms: HashMap::new(),
            last_live: Vec::new(),
            quit: None,
            quit_ready: false,
            waker: None,
            watch: Arc::default(),
            git: crate::git_model::GitDetails::default(),
            usage: crate::usage_model::UsageDetails { live: true, ..Default::default() },
            docs: crate::docs_model::DocsDetails { live: true, ..Default::default() },
        };
        b.refresh(true);
        b
    }

    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// Rebuilds the model when the snapshot changed (or `force`).
    fn refresh(&mut self, force: bool) {
        let view = self.engine.view();
        if !force && self.version == Some(view.version) {
            return;
        }
        self.version = Some(view.version);
        // Terminals: keep an adapter while its handle is the same run; a restart is a new one.
        let mut terms = HashMap::new();
        for s in &view.sessions {
            if let Some(h) = view.terminal(&s.id) {
                let keep = self.terms.get(&s.id).filter(|t| &t.handle == h).cloned();
                terms.insert(s.id.clone(), keep.unwrap_or_else(|| Arc::new(EngineTerminal::new(h.clone()))));
            }
        }
        self.terms = terms;
        if view.quit.is_some() && self.quit.is_none() {
            self.quit = Some(Quit { started: Instant::now(), rows: self.pending_rows() });
        }
        if view.quit.is_none() {
            self.last_live = view.sessions.iter().filter(|s| s.live).map(|s| s.id.clone()).collect();
        }
        self.publish(&view);
    }

    /// A pending row for every session that was live when the quit began.
    fn pending_rows(&self) -> Vec<ShutdownRow> {
        self.last_live.iter().map(|id| ShutdownRow { session: id.clone(), state: ShutdownRowState::Pending, elapsed_s: 0.0 }).collect()
    }

    fn publish(&mut self, view: &Snapshot) {
        let mut m = map_snapshot(view, &self.opts, self.theme);
        m.git = self.git.map.clone();
        m.folder_worktrees = self.git.folders.clone();
        m.folder_probes = self.git.probes.clone();
        m.usage = self.usage.clone();
        m.docs = self.docs.clone();
        // A quit whose last save failed shows the board even when no session had to close.
        if self.quit.is_none() && view.quit_save_failed.is_some() {
            self.quit = Some(Quit { started: Instant::now(), rows: self.pending_rows() });
        }
        if let Some(q) = &self.quit {
            // The engine's budget for this quit (per-session wait times the Claude sessions).
            let budget = view.quit_budget_ms.map_or(self.opts.shutdown_budget_s, |ms| ms as f32 / 1000.0).max(1.0);
            let used = q.started.elapsed().as_secs_f32().min(budget);
            m.shutdown = Some(ShutdownBoard {
                rows: q.rows.clone(),
                budget_used_s: used,
                budget_s: budget,
                claude_slots: view.quit_slots.unwrap_or(0),
                save_failed: view.quit_save_failed.clone(),
            });
        }
        self.snap = Arc::new(m);
    }

    /// After a git, usage or docs reply: puts what it changed into the published model, without
    /// mapping the snapshot again. A reply that changed nothing (most polls) publishes nothing.
    /// Returns whether anything changed.
    fn publish_details(&mut self) -> bool {
        let cur = &self.snap;
        let git = cur.git != self.git.map;
        let worktrees = cur.folder_worktrees != self.git.folders;
        let probes = cur.folder_probes != self.git.probes;
        let usage = cur.usage != self.usage;
        let docs = cur.docs != self.docs;
        if !(git || worktrees || probes || usage || docs) {
            return false;
        }
        let m = Arc::make_mut(&mut self.snap);
        if git {
            m.git = self.git.map.clone();
        }
        if worktrees {
            m.folder_worktrees = self.git.folders.clone();
        }
        if probes {
            m.folder_probes = self.git.probes.clone();
        }
        if usage {
            m.usage = self.usage.clone();
        }
        if docs {
            m.docs = self.docs.clone();
        }
        true
    }

    fn start_waker(&mut self, ctx: &egui::Context) {
        if self.waker.is_some() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        self.waker = Some(stop.clone());
        let engine = self.engine.clone();
        let ctx = ctx.clone();
        let watch = self.watch.clone();
        // One channel the waker blocks on: engine events (forwarded by a thread that blocks on
        // the engine's channel) and nudges from frames the UI draws (input into a pane), so
        // either ends its wait at once.
        let (tx, rx) = std::sync::mpsc::channel::<Wake>();
        lock(&watch).nudge = Some(tx.clone());
        let events = engine.subscribe();
        let forwarded = std::thread::Builder::new().name("csm-ui-waker-events".into()).spawn(move || forward_events(&events, &tx));
        if let Err(e) = forwarded {
            log::error!("ui: no waker event thread ({e}); engine events repaint at the waker's pace");
        }
        let spawned = std::thread::Builder::new()
            .name("csm-ui-waker".into())
            .spawn(move || waker(rx, || engine.view().version, || ctx.request_repaint(), stop, watch, WAKER_PACE));
        if let Err(e) = spawned {
            log::error!("ui: no waker thread ({e}); the window repaints only on input");
        }
    }
}

impl Drop for EngineBackend {
    fn drop(&mut self) {
        if let Some(s) = &self.waker {
            s.store(true, Ordering::Release);
        }
        // Wakes nothing any more: the waker ends at its next check.
        lock(&self.watch).nudge = None;
    }
}

/// Passes engine events on to the waker. Ends when the waker is gone (its receiver dropped), or
/// when the engine's channel closes (it shut down): then it tells the waker to end too, which
/// would otherwise keep reading a dead engine's snapshot (the nudge keeps its channel open).
fn forward_events(events: &std::sync::mpsc::Receiver<Event>, tx: &std::sync::mpsc::Sender<Wake>) {
    while events.recv().is_ok() {
        if tx.send(Wake::Event).is_err() {
            return;
        }
    }
    let _ = tx.send(Wake::Closed);
}

/// What the waker watches for output: the terminals and run outputs the last frame read
/// ([`Backend::watch_output`]), and when that frame ran.
#[derive(Default)]
struct Watch {
    terms: Vec<TerminalHandle>,
    runs: Vec<csm_engine::RunOutputHandle>,
    frame_at: Option<Instant>,
    /// Ends the waker's wait (see [`Watch::frame_drawn`]).
    nudge: Option<std::sync::mpsc::Sender<Wake>>,
    /// The waker is in its slow wait ([`WAKER_IDLE`]).
    idle: bool,
}

/// Why the waker's wait ended early.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wake {
    /// An engine event: repaint.
    Event,
    /// A frame drew watched output while the waker was slow (input into a pane): go back to the
    /// fast pace. The frame is already drawn, so this alone repaints nothing.
    Frame,
    /// The engine shut down (its event channel closed): the waker ends.
    Closed,
}

impl Watch {
    /// Changes when the snapshot or anything watched changes (lock-free generation counters).
    fn sum(&self, version: u64) -> u64 {
        let sum = self.terms.iter().fold(version, |a, t| a.wrapping_add(t.generation()));
        self.runs.iter().fold(sum, |a, r| a.wrapping_add(r.generation()))
    }

    /// A frame drew watched output (input into a pane draws one at once). A waker in its slow
    /// wait is woken now and goes back to the fast pace, so the echo of a key pressed after a
    /// quiet second shows within one fast check, not up to [`WAKER_IDLE`] late. One nudge per
    /// slow wait: frames drawn while it is fast send nothing.
    fn frame_drawn(&mut self, at: Instant) {
        self.frame_at = Some(at);
        if std::mem::take(&mut self.idle)
            && let Some(n) = &self.nudge
        {
            let _ = n.send(Wake::Frame);
        }
    }
}

/// How often the waker checks while things move (a change or a frame in the last [`WAKER_HOT`]).
const WAKER_FAST: Duration = Duration::from_millis(16);
/// How often it checks after that. Engine events and frames drawn (input) still wake it at once.
const WAKER_IDLE: Duration = Duration::from_millis(100);
const WAKER_HOT: Duration = Duration::from_secs(1);

/// The waker's paces ([`WAKER_PACE`]; tests stretch them).
#[derive(Debug, Clone, Copy)]
struct Pace {
    fast: Duration,
    idle: Duration,
    hot: Duration,
}

const WAKER_PACE: Pace = Pace { fast: WAKER_FAST, idle: WAKER_IDLE, hot: WAKER_HOT };

/// The waker's pace: fast for a while after a change it saw or a frame the UI drew (typing,
/// scrolling, output), slow once everything has been still.
fn waker_pace(p: Pace, changed_at: Instant, frame_at: Option<Instant>, now: Instant) -> Duration {
    let recent = |t: Instant| now.saturating_duration_since(t) < p.hot;
    if recent(changed_at) || frame_at.is_some_and(recent) { p.fast } else { p.idle }
}

/// Repaints when anything the window shows may have changed: an engine event, a new snapshot,
/// or output in a terminal or run output the window drew last (lock-free generation counters).
/// Output in a session nobody sees (a hidden pane, the window hidden to the tray) wakes nothing:
/// its status still arrives through the snapshot. Checks every 16 ms while things move, every
/// 100 ms once they have been still for a second. `wake` ends a wait at once: engine events
/// (which repaint) and a frame drawn while it is slow ([`Watch::frame_drawn`], which only
/// restores the fast pace). `version` reads the snapshot's version; `repaint` asks for a frame.
fn waker(
    wake: std::sync::mpsc::Receiver<Wake>,
    version: impl Fn() -> u64,
    repaint: impl Fn(),
    stop: Arc<AtomicBool>,
    watch: Arc<Mutex<Watch>>,
    p: Pace,
) {
    let mut last = 0u64;
    let mut changed_at = Instant::now();
    while !stop.load(Ordering::Acquire) {
        let pace = {
            let mut w = lock(&watch);
            let pace = waker_pace(p, changed_at, w.frame_at, Instant::now());
            w.idle = pace == p.idle;
            pace
        };
        let first = match wake.recv_timeout(pace) {
            Ok(w) => Some(w),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        let (mut event, mut closed) = (false, false);
        for w in first.into_iter().chain(wake.try_iter()) {
            event |= w == Wake::Event;
            closed |= w == Wake::Closed;
        }
        if closed {
            break;
        }
        let sum = lock(&watch).sum(version());
        let moved = sum != last;
        last = sum;
        if event || moved {
            changed_at = Instant::now();
            repaint();
        }
    }
    // Frames drawn from now on nudge nothing.
    lock(&watch).nudge = None;
}

impl Backend for EngineBackend {
    fn model(&self) -> Arc<UiModel> {
        self.snap.clone()
    }

    fn terminal(&self, id: &str) -> Option<Arc<dyn TerminalSource>> {
        self.terms.get(id).map(|t| t.clone() as Arc<dyn TerminalSource>)
    }

    /// The engine already applied the effect. Errors are shown; so are the result sentences of
    /// calls that start, stop or import something (UI-state calls stay quiet).
    fn on_reply(&mut self, call: &Call, reply: &Reply, port: &dyn ToolPort) -> Vec<Notice> {
        if let Some(notices) = self.git.on_reply(call, reply) {
            self.publish_details();
            return notices;
        }
        // Usage replies (often a periodic poll) never toast: the screens show their errors.
        if self.usage.on_reply(call, reply).is_some() {
            self.publish_details();
            return Vec::new();
        }
        // The Docs tab polls: its errors are shown in the tab, never toasted.
        if self.docs.on_reply(call, reply).is_some() {
            self.publish_details();
            return Vec::new();
        }
        match reply {
            Err(e) => vec![Notice::Error(e.to_string())],
            Ok(out) => {
                if call.id == "settings_set"
                    && out.data["key"] == "Theme"
                    && let Some(v) = out.data["value"].as_str()
                {
                    self.theme = theme_from_setting(v);
                    self.refresh(true);
                }
                // The quick-open's commands follow Settings › General.
                if call.id == "settings_set"
                    && out.data["key"] == "LaunchCommands"
                    && let Some(list) = out.data["value"].as_array()
                {
                    self.opts.launch_commands = list.iter().filter_map(|v| v.as_str().map(String::from)).collect();
                    self.refresh(true);
                }
                // …and an imported setup's.
                if call.id == "state_import"
                    && let Some(list) = out.data["imported"]["launch_commands"].as_array()
                {
                    self.opts.launch_commands = list.iter().filter_map(|v| v.as_str().map(String::from)).collect();
                    self.refresh(true);
                }
                let loud = Effects::LAUNCHES_PROCESS.union(Effects::MAY_DISCARD_DATA);
                let effects = port.effects(&call.id);
                // A broadcast says how many sessions got the text and how many were skipped.
                let said = ["state_import_wpf", "session_send_text_many", "update_check", "storage_info", "storage_clean"].contains(&call.id.as_str());
                let say = said || (call.id != "app_quit" && effects.is_some_and(|e| e.intersects(loud)));
                if say && !out.message.is_empty() { vec![Notice::Toast(out.message.clone())] } else { vec![] }
            }
        }
    }

    fn on_event(&mut self, event: &Event) -> Vec<Notice> {
        match event {
            Event::Toast { message } => vec![Notice::Toast(message.clone())],
            // The mode changed by `theme_set` or by another client: draw it here too.
            Event::SettingChanged { key, value } if key == "Theme" => {
                if let Some(v) = value.as_str() {
                    self.theme = theme_from_setting(v);
                    self.refresh(true);
                }
                Vec::new()
            }
            Event::FocusRequested { session_id } => vec![Notice::Focus(session_id.clone())],
            Event::ScreenFocusRequested { instance } => vec![Notice::FocusScreen(instance.clone())],
            Event::ClipboardOffered { .. } => self.engine.take_clipboard().map(Notice::Clipboard).into_iter().collect(),
            Event::QuitProgress { session_id, phase, elapsed_ms } => {
                // The first event can come before the snapshot that starts the quit: the board still
                // starts with a row for every session that was live, so its total is right at once.
                if self.quit.is_none() {
                    self.quit = Some(Quit { started: Instant::now(), rows: self.pending_rows() });
                }
                if let Some(q) = &mut self.quit {
                    let state = match phase.as_str() {
                        "closing" => ShutdownRowState::Closing,
                        "clean" => ShutdownRowState::Clean,
                        _ => ShutdownRowState::Forced,
                    };
                    let elapsed_s = *elapsed_ms as f32 / 1000.0;
                    match q.rows.iter_mut().find(|r| &r.session == session_id) {
                        Some(r) => {
                            r.state = state;
                            r.elapsed_s = elapsed_s;
                        }
                        None => q.rows.push(ShutdownRow { session: session_id.clone(), state, elapsed_s }),
                    }
                }
                self.refresh(true);
                vec![]
            }
            Event::QuitReady => {
                self.quit_ready = true;
                vec![Notice::QuitReady]
            }
            // A setting changed elsewhere: the CLI, an MCP client, or the 0.x import (which runs
            // outside the UI's dispatch on the first start). The theme and the quick-open follow.
            Event::SettingChanged { key, value } => {
                if key == "Theme"
                    && let Some(v) = value.as_str()
                {
                    self.theme = theme_from_setting(v);
                    self.refresh(true);
                }
                if key == "LaunchCommands"
                    && let Some(list) = value.as_array()
                {
                    self.opts.launch_commands = list.iter().filter_map(|v| v.as_str().map(String::from)).collect();
                    self.refresh(true);
                }
                vec![]
            }
            _ => vec![],
        }
    }

    fn screens(&self) -> Vec<csm_engine::ScreenInfo> {
        self.engine.screens().instances()
    }

    fn busy_sessions(&self) -> Option<Vec<String>> {
        Some(self.engine.view().busy_sessions())
    }

    fn screen_declared(&self) -> Vec<csm_engine::DeclaredScreen> {
        self.engine.screens().declared()
    }

    fn screen_tree(&self, instance: &str) -> Option<Arc<csm_core::addons::screen::ScreenTree>> {
        self.engine.screens().tree(instance)
    }

    fn screen_event(&mut self, instance: &str, event: csm_core::addons::screen::ScreenEvent) -> Result<(), String> {
        self.engine.screen_event(instance, event).map_err(|e| e.to_string())
    }

    fn run_output(&self, session: &str, run: &str) -> Option<csm_engine::RunOutputHandle> {
        self.engine.view().run_output(session, run).cloned()
    }

    /// The waker follows the output of these only (see [`waker`]).
    fn watch_output(&mut self, terminals: &[String], runs: &[(String, String)]) {
        let terms: Vec<TerminalHandle> = terminals.iter().filter_map(|id| self.terms.get(id)).map(|t| t.handle.clone()).collect();
        let runs: Vec<csm_engine::RunOutputHandle> = if runs.is_empty() {
            Vec::new()
        } else {
            let view = self.engine.view();
            runs.iter().filter_map(|(s, r)| view.run_output(s, r).cloned()).collect()
        };
        let drawn = !terms.is_empty() || !runs.is_empty();
        let mut w = lock(&self.watch);
        w.terms = terms;
        w.runs = runs;
        // A hidden window (nothing watched) never speeds the waker up.
        if drawn {
            w.frame_drawn(Instant::now());
        }
    }

    fn tick(&mut self, ctx: &egui::Context) -> Vec<Notice> {
        self.start_waker(ctx);
        let quitting = self.quit.is_some() && !self.quit_ready;
        self.refresh(quitting);
        if quitting {
            // The budget bar moves with time, not with events.
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        vec![]
    }
}

// ── Mapping ─────────────────────────────────────────────────────────────────────────────────

pub fn status_from_engine(s: EngineStatus) -> Status {
    match s {
        EngineStatus::Starting => Status::Starting,
        EngineStatus::Working => Status::Working,
        EngineStatus::NeedsYouApproval => Status::Approval,
        EngineStatus::NeedsYouQuestion => Status::Question,
        EngineStatus::DoneUnseen => Status::Done,
        EngineStatus::Error => Status::Error,
        EngineStatus::Idle | EngineStatus::Exited => Status::Idle,
        EngineStatus::Asleep => Status::Asleep,
        // Drawn as starting (a spinner); the row and pane say "Reconnecting…" from `reconnect`.
        EngineStatus::Reconnecting => Status::Starting,
    }
}

/// A `#rrggbb` accent: its index in the 12-colour palette (drawn in the theme's own shade), or
/// the exact colour (an OSC 9001 override). Anything unparseable is the default.
pub fn accent_from_hex(hex: &str) -> Accent {
    let palette = csm_core::color::palette();
    if let Some(i) = palette.iter().position(|c| c.eq_ignore_ascii_case(hex)) {
        return Accent::Palette(u8::try_from(i).unwrap_or(7));
    }
    let h = hex.trim().trim_start_matches('#');
    let byte = |i: usize| h.get(i..i + 2).and_then(|x| u8::from_str_radix(x, 16).ok());
    match (h.len(), byte(0), byte(2), byte(4)) {
        (6 | 8, Some(r), Some(g), Some(b)) => Accent::Rgb([r, g, b]),
        _ => Accent::default(),
    }
}

pub fn layout_mode_from_core(m: CoreMode) -> LayoutMode {
    match m {
        CoreMode::Focus => LayoutMode::Focus,
        CoreMode::Side => LayoutMode::Side,
        CoreMode::Overview => LayoutMode::Overview,
        CoreMode::Grid => LayoutMode::Grid,
        CoreMode::Free => LayoutMode::Free,
        CoreMode::Board => LayoutMode::Board,
    }
}

pub fn layout_mode_to_core(m: LayoutMode) -> CoreMode {
    match m {
        LayoutMode::Focus => CoreMode::Focus,
        LayoutMode::Side => CoreMode::Side,
        LayoutMode::Overview => CoreMode::Overview,
        LayoutMode::Grid => CoreMode::Grid,
        LayoutMode::Free => CoreMode::Free,
        LayoutMode::Board => CoreMode::Board,
    }
}

/// The engine's stored layout as the screens draw it.
pub fn layout_from_core(l: &GroupLayout) -> Layout {
    let mut out = Layout {
        mode: layout_mode_from_core(l.mode),
        grid: GridPreset::new(l.grid_cols, l.grid_rows),
        minimized: l.minimized.clone(),
        maximized: l.maximized.clone(),
        ..Layout::default()
    };
    out.set_free(FreeLayout::from_value(l.free_tree.as_ref()));
    out
}

/// Writes a UI layout back into the engine's (mode, grid, minimized and maximized, and the Free blob).
pub fn layout_into_core(l: &Layout, core: &mut GroupLayout) {
    core.mode = layout_mode_to_core(l.mode);
    core.grid_cols = l.grid.cols;
    core.grid_rows = l.grid.rows;
    core.minimized = l.minimized.clone();
    core.maximized = l.maximized.clone();
    let free = l.free();
    core.free_tree = (free != FreeLayout::default()).then(|| free.to_value());
}

/// The engine's layout key → the UI's scope key (`__ALL__` → `all`).
pub fn scope_key_from_engine(key: &str) -> String {
    if key == ALL_LAYOUT_KEY { Scope::All.key() } else { key.to_string() }
}

fn session_from_engine(s: &csm_engine::SessionView) -> SessionView {
    let kind = match s.kind {
        "ssh" => Kind::Ssh,
        "wsl" => Kind::Wsl,
        _ => Kind::Local,
    };
    let folder = match kind {
        Kind::Local if !s.folder.is_empty() => s.folder.clone(),
        _ => s.folder_short.clone(),
    };
    let exited = s.status == EngineStatus::Exited;
    let started = match (s.asleep, s.backend, exited) {
        (true, _, _) => "Asleep: the process is stopped; it starts again when woken".to_string(),
        (_, _, true) => "The process ended; restart or close the session".to_string(),
        (_, Some(b), _) if s.is_claude => format!("Running on the {b} · resumes its conversation on restart"),
        (_, Some(b), _) => format!("Running on the {b}"),
        (_, None, _) => "Starting".to_string(),
    };
    SessionView {
        id: s.id.clone(),
        name: s.name.clone(),
        group: (!s.group_id.is_empty()).then(|| s.group_id.clone()),
        kind,
        command: s.command.clone(),
        folder,
        branch: s.branch.clone(),
        dirty: s.git_dirty,
        ahead: s.git_ahead.and_then(|a| u32::try_from(a).ok()).unwrap_or(0),
        behind: s.git_behind.and_then(|b| u32::try_from(b).ok()).unwrap_or(0),
        upstream: s.git_upstream.clone(),
        changes: u32::try_from(s.git_changes).unwrap_or(u32::MAX),
        git_summary: s.git_summary.clone(),
        worktree_of: s.worktree_of.clone(),
        repo_root: s.repo_root.clone(),
        git_busy: s.git_busy,
        status: status_from_engine(s.status),
        progress: s.progress,
        detail: s.status_message.clone().unwrap_or_default(),
        status_since_ms: s.status_since_ms.and_then(|t| u64::try_from(t).ok()),
        inbox_since_ms: s.inbox_since_ms.and_then(|t| u64::try_from(t).ok()),
        project: s.project.clone(),
        project_name: s.project_name.clone(),
        accent: accent_from_hex(&s.accent),
        accent_overridden: s.accent_override,
        parent: None,
        runs: s.runs.iter().map(run_from_engine).collect(),
        open_with: s
            .open_with
            .iter()
            .map(|o| OpenWithItem {
                entry_id: o.entry_id.clone(),
                label: o.label.clone(),
                program: o.program.clone(),
                executable: o.executable.clone(),
                command: o.command.clone(),
                is_default: o.is_default,
            })
            .collect(),
        started,
        exited,
        exit_code: s.exit_code,
        exit_note: s.exit_explanation.as_ref().map(|e| crate::model::ExitNote { summary: e.summary.clone(), hint: e.hint.clone() }),
        look: s.look.clone(),
        last_used_ms: s.last_activity_ms,
        subagents: s.subagents.clone(),
        remote_control: s.remote_control,
        remote_control_url: s.remote_control_url.clone(),
        reconnect: s.reconnect.as_ref().map(|r| crate::model::ReconnectNote { attempt: r.attempt, next_at_ms: r.next_at_ms, held: r.held }),
        starts_at_ms: s.starts_at_ms,
    }
}

/// A linked worktree's session nests under a session in its repo's main checkout (same repo
/// root, not itself a worktree), as the sidebar shows worktree clusters.
fn worktree_parents(sessions: &mut [SessionView]) {
    // The first session of each repository's main checkout, by lower-cased root: one pass, not a
    // scan per worktree session.
    let mut mains: HashMap<String, SessionId> = HashMap::new();
    for s in sessions.iter().filter(|s| s.worktree_of.is_none()) {
        if let Some(r) = s.repo_root.as_deref() {
            mains.entry(r.to_lowercase()).or_insert_with(|| s.id.clone());
        }
    }
    for s in sessions.iter_mut().filter(|s| s.worktree_of.is_some()) {
        if let Some(r) = s.repo_root.as_deref() {
            s.parent = mains.get(&r.to_lowercase()).filter(|id| **id != s.id).cloned();
        }
    }
}

/// How long, in words ("12 s", "4 min", "2 h").
fn took(ms: i64) -> String {
    let s = (ms.max(0) + 500) / 1000;
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min", s / 60),
        _ => format!("{} h", s / 3600),
    }
}

/// A run command as the Run button, the menu and the Runs tab show it.
pub fn run_from_engine(r: &csm_engine::RunView) -> RunView {
    use csm_engine::RunPhase as P;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let dur = match (r.started_ms, r.ended_ms) {
        (Some(a), Some(b)) => Some(took(b - a)),
        (Some(a), None) => Some(took(now - a)),
        _ => None,
    };
    let with = |s: &str| dur.as_ref().map_or_else(|| s.to_string(), |d| format!("{s} · {d}"));
    let (state, detail) = match r.phase {
        P::Idle => (RunState::NotRun, "not run yet".to_string()),
        P::Starting => (RunState::Running, "starting".to_string()),
        P::Running => (RunState::Running, with("running")),
        P::Ok => (RunState::Passed, with("passed · exit 0")),
        P::Failed => match r.exit_code {
            Some(-1) => (RunState::Failed, "could not start".to_string()),
            Some(c) => (RunState::Failed, with(&format!("failed · exit {c}"))),
            None => (RunState::Failed, with("failed")),
        },
        P::Stopped => (RunState::NotRun, with("stopped")),
    };
    RunView {
        id: r.id.clone(),
        label: r.label.clone(),
        command_line: r.command_line.clone(),
        is_default: r.is_default,
        state,
        detail,
        output: String::new(),
        mode: r.mode.to_string(),
        post_run_url: r.post_run_url.clone(),
        exit_code: r.exit_code,
        elapsed_secs: match (r.phase, r.started_ms) {
            (P::Running | P::Starting, Some(a)) => Some(u64::try_from((now - a).max(0) / 1000).unwrap_or(0)),
            _ => None,
        },
    }
}

fn leaf(path: &str) -> String {
    path.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().filter(|l| !l.is_empty()).unwrap_or(path).to_string()
}

/// The quick-open's folders: every local session's folder (with how many are open there), then
/// the extra folders from start-up.
fn folders(sessions: &[SessionView], extra: &[String]) -> Vec<FolderSuggestion> {
    let mut out: Vec<FolderSuggestion> = Vec::new();
    for s in sessions.iter().filter(|s| s.kind == Kind::Local && !s.folder.is_empty()) {
        let live = u32::from(s.status.is_live());
        match out.iter_mut().find(|f| f.path.eq_ignore_ascii_case(&s.folder)) {
            Some(f) => f.open += live,
            None => out.push(FolderSuggestion {
                name: leaf(&s.folder),
                path: s.folder.clone(),
                branch: s.branch.clone(),
                tag: "In the sidebar".into(),
                open: live,
                recent: true,
            }),
        }
    }
    for p in extra {
        if !p.is_empty() && !out.iter().any(|f| f.path.eq_ignore_ascii_case(p)) {
            out.push(FolderSuggestion { name: leaf(p), path: p.clone(), tag: "Folder".into(), ..FolderSuggestion::default() });
        }
    }
    out
}

/// The whole mapping, pure (tested without an engine thread).
pub fn map_snapshot(view: &Snapshot, opts: &EngineOptions, theme: ThemeKind) -> UiModel {
    let mut sessions: Vec<SessionView> = view.sessions.iter().map(session_from_engine).collect();
    worktree_parents(&mut sessions);
    let groups =
        view.groups.iter().map(|g| GroupView { id: g.id.clone(), name: g.name.clone(), torn_off: g.torn_off, collapsed: !g.expanded }).collect();
    let layouts = view.layouts.iter().map(|(k, l)| (scope_key_from_engine(k), layout_from_core(l))).collect();
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let folders = folders(&sessions, &opts.folders);
    UiModel {
        remote: false,
        stale: false,
        // The built-in add-ons first, then the folders: Settings › Add-ons lists them together.
        addons: view.builtin_addons.iter().chain(view.addons.iter()).cloned().collect(),
        remotes: view.remotes.clone(),
        new_sessions: view.new_sessions.clone(),
        slash_presets: view.slash_presets.clone(),
        group_mode: match view.view {
            EngineGroupView::Rail => GroupMode::Rail,
            EngineGroupView::Headers => GroupMode::Headers,
            EngineGroupView::Flat => GroupMode::Flat,
        },
        rail: view.rail_tab.clone().map_or(Scope::All, Scope::Group),
        layouts,
        custom_grids: view.custom_grids.iter().map(|&(cols, rows)| GridPreset { cols, rows }).collect(),
        active: view.focused.clone(),
        inspector: view.inspector.map(|t| match t {
            CoreTab::Notes => InspectorTab::Notes,
            CoreTab::Runs => InspectorTab::Runs,
            CoreTab::Git => InspectorTab::Git,
            CoreTab::Session => InspectorTab::Session,
            CoreTab::Usage => InspectorTab::Usage,
            CoreTab::Docs => InspectorTab::Docs,
        }),
        inbox_panel: InboxPanel {
            open: view.inbox_open,
            height: view.inbox_height.filter(|h| h.is_finite()).unwrap_or(crate::theme::size::INBOX_DEFAULT_H),
        },
        inspector_width: view.inspector_width.filter(|w| w.is_finite()),
        restore: view.restore.map(|p| RestoreProgress {
            done: u32::try_from(p.done).unwrap_or(u32::MAX),
            total: u32::try_from(p.total).unwrap_or(u32::MAX),
            current: None,
        }),
        shutdown: None,
        folders,
        launch_commands: opts.launch_commands.clone(),
        notes: Default::default(),
        theme,
        now_ms,
        wpf_import: if sessions.is_empty() { opts.wpf_import.clone() } else { None },
        windows: view.windows.clone(),
        git: Default::default(),
        folder_worktrees: Default::default(),
        folder_probes: Default::default(),
        usage: Default::default(),
        docs: Default::default(),
        port_forwards: view
            .port_forwards
            .iter()
            .map(|f| crate::model::PortForwardRow {
                session_id: f.session_id.clone(),
                destination: f.destination.clone(),
                remote_port: f.remote_port,
                local_port: f.local_port,
                url: f.url.clone(),
            })
            .collect(),
        port_forward_failures: view
            .port_forward_failures
            .iter()
            .map(|f| crate::model::PortForwardFailureRow { session_id: f.session_id.clone(), remote_port: f.remote_port, message: f.message.clone() })
            .collect(),
        open_with: view.open_with.iter().map(open_with_view).collect(),
        pending_open_with: view.pending_open_with.iter().map(open_with_view).collect(),
        update: view.update.as_ref().map(|u| crate::model::UpdateBadge { version: u.version.clone(), url: u.url.clone() }),
        star_nudge: view.star_nudge,
        warnings: view.warnings.iter().map(warning_row).collect(),
        recently_closed: view
            .recently_closed
            .iter()
            .map(|c| ClosedSessionView { name: c.name.clone(), subtitle: c.subtitle.clone(), command: c.command.clone() })
            .collect(),
        tasks: view.tasks.clone(),
        sessions,
        groups,
    }
}

fn open_with_view(e: &csm_engine::OpenWithView) -> OpenWithEntryView {
    OpenWithEntryView {
        id: e.id.clone(),
        label: e.label.clone(),
        executable: e.executable.clone(),
        program: e.program.clone(),
        local_args: e.local_args.clone(),
        wsl_args: e.wsl_args.clone(),
        ssh_args: e.ssh_args.clone(),
        is_default: e.is_default,
    }
}

// ── Terminals ───────────────────────────────────────────────────────────────────────────────

/// A pane's view of an engine session: [`TerminalHandle`] as a [`TerminalSource`].
pub struct EngineTerminal {
    handle: TerminalHandle,
    /// The last grid passed on, so an unchanged size never takes the terminal lock.
    grid: Mutex<Option<GridSize>>,
    /// Applies resizes off the UI thread once the PTY runs (the terminal lock and the ConPTY call
    /// can both block); made with the first one.
    resizer: std::sync::OnceLock<crate::terminal::resize::Coalescer<GridSize>>,
}

impl EngineTerminal {
    pub fn new(handle: TerminalHandle) -> Self {
        Self { handle, grid: Mutex::new(None), resizer: std::sync::OnceLock::new() }
    }

    pub fn handle(&self) -> &TerminalHandle {
        &self.handle
    }

    /// The grid this pane reported last (the size the PTY was started or resized to).
    pub fn reported_grid(&self) -> Option<GridSize> {
        *lock(&self.grid)
    }

    /// Resizes the terminal and the PTY, off the UI thread.
    fn submit(&self, grid: GridSize) {
        self.resizer
            .get_or_init(|| {
                let handle = self.handle.clone();
                crate::terminal::resize::Coalescer::spawn("csm-session-resize", move |g: GridSize| handle.resize(g))
            })
            .submit(grid);
    }
}

impl TerminalSource for EngineTerminal {
    fn terminal(&self) -> Option<Arc<Mutex<Terminal>>> {
        Some(self.handle.terminal().clone())
    }

    fn mode(&self) -> TermMode {
        self.handle.mode()
    }

    fn generation(&self) -> Option<u64> {
        Some(self.handle.generation())
    }

    fn set_grid(&self, grid: GridSize) {
        let mut last = lock(&self.grid);
        if *last == Some(grid) {
            return;
        }
        *last = Some(grid);
        drop(last);
        if !self.handle.is_started() {
            // Before the PTY exists this only records the first size: no call can block.
            self.handle.resize(grid);
            return;
        }
        self.submit(grid);
    }

    fn claim_size(&self) {
        if !self.handle.is_started() {
            return;
        }
        self.handle.claim_size();
        if let Some(grid) = self.reported_grid()
            && self.handle.cells() != (grid.cols, grid.rows)
        {
            self.submit(grid);
        }
    }

    fn write(&self, bytes: &[u8]) {
        // Raw bytes with no notion of who typed them: not an acknowledgement.
        self.handle.send_mouse(AppAuthored(bytes.to_vec()));
    }

    fn state(&self) -> SourceState {
        if self.handle.has_exited() {
            SourceState::Exited(None)
        } else if self.handle.is_started() {
            SourceState::Running
        } else {
            SourceState::Starting
        }
    }

    fn send_key(&self, bytes: &[u8]) {
        self.handle.send_key(AppAuthored(bytes.to_vec()));
    }

    fn send_mouse(&self, bytes: &[u8]) {
        self.handle.send_mouse(AppAuthored(bytes.to_vec()));
    }

    fn paste(&self, text: &str) {
        self.handle.paste(text);
    }

    fn focus_changed(&self, focused: bool) {
        self.handle.focus_changed(focused);
    }
}

/// A standing warning from the engine, as the strip shows it.
fn warning_row(w: &csm_engine::warnings::Warning) -> crate::model::WarningRow {
    let button = |a: &csm_engine::warnings::WarningAction| crate::model::WarningButton { label: a.label.clone(), tool: a.tool, params: a.params.clone() };
    crate::model::WarningRow { id: w.id.clone(), text: w.text.clone(), action: w.action.as_ref().map(button), dismiss: w.dismiss.as_ref().map(button) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accents_map_to_the_palette_or_an_exact_colour() {
        let first = csm_core::color::palette()[0];
        assert_eq!(accent_from_hex(first), Accent::Palette(0));
        assert_eq!(accent_from_hex("#102030"), Accent::Rgb([0x10, 0x20, 0x30]));
        assert_eq!(accent_from_hex("nonsense"), Accent::default());
        assert_eq!(accent_from_hex("#zz"), Accent::default());
    }

    #[test]
    fn statuses_map_one_to_one_and_exited_is_idle() {
        assert_eq!(status_from_engine(EngineStatus::NeedsYouApproval), Status::Approval);
        assert_eq!(status_from_engine(EngineStatus::DoneUnseen), Status::Done);
        assert_eq!(status_from_engine(EngineStatus::Exited), Status::Idle);
        let s = SessionView { status: Status::Idle, exited: true, exit_code: Some(3), ..SessionView::default() };
        assert_eq!(s.status_text(), "Exited · code 3");
    }

    #[test]
    fn layouts_round_trip_through_the_engine_shape() {
        let mut l = Layout { mode: LayoutMode::Free, grid: GridPreset::new(3, 2), ..Layout::default() };
        l.tree = SplitNode::row(&["a".into(), "b".into()]);
        l.floats = vec![FloatPane { session: "c".into(), rect: [1.0, 2.0, 3.0, 4.0] }];
        let mut core = GroupLayout::default();
        layout_into_core(&l, &mut core);
        assert_eq!(layout_from_core(&core), l);
        // An unreadable blob (an old or hand-edited file) is an empty Free layout, not an error.
        core.free_tree = Some(serde_json::json!({"tree": 5}));
        assert_eq!(layout_from_core(&core).tree, None);
    }

    #[test]
    fn the_waker_checks_fast_while_things_move_and_slowly_once_still() {
        let now = Instant::now();
        let long_ago = now.checked_sub(Duration::from_secs(5)).unwrap_or(now);
        assert_eq!(waker_pace(WAKER_PACE, now, None, now), WAKER_FAST, "a change it just saw");
        assert_eq!(waker_pace(WAKER_PACE, long_ago, Some(now), now), WAKER_FAST, "a frame just drawn (typing, scrolling)");
        if long_ago < now {
            assert_eq!(waker_pace(WAKER_PACE, long_ago, None, now), WAKER_IDLE);
            assert_eq!(waker_pace(WAKER_PACE, long_ago, Some(long_ago), now), WAKER_IDLE);
        }
    }

    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn input_after_a_quiet_second_wakes_the_waker_at_once() {
        use std::sync::atomic::AtomicU64;
        let watch: Arc<Mutex<Watch>> = Arc::default();
        let (tx, rx) = std::sync::mpsc::channel::<Wake>();
        lock(&watch).nudge = Some(tx.clone());
        let version = Arc::new(AtomicU64::new(1));
        let (paint_tx, paint_rx) = std::sync::mpsc::channel::<Instant>();
        let stop = Arc::new(AtomicBool::new(false));
        // The slow wait is stretched far past the bound below, so only a nudge can meet it.
        let pace = Pace { fast: WAKER_FAST, idle: Duration::from_secs(10), hot: Duration::from_millis(300) };
        let thread = {
            let (watch, version, stop) = (watch.clone(), version.clone(), stop.clone());
            let paint_tx = Mutex::new(paint_tx);
            std::thread::spawn(move || {
                let paint = move || {
                    let _ = lock(&paint_tx).send(Instant::now());
                };
                waker(rx, move || version.load(Ordering::Acquire), paint, stop, watch, pace)
            })
        };
        // The first check sees the version: one repaint. Then a while with nothing moving.
        paint_rx.recv_timeout(Duration::from_secs(2)).expect("the first check repaints");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !lock(&watch).idle {
            assert!(Instant::now() < deadline, "the waker slows down once still");
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(paint_rx.try_recv().is_err(), "nothing moved, nothing repainted");
        // A key pressed into a pane: the UI draws a frame at once; the program's echo lands 5 ms
        // later. The waker is in its slow wait (stretched to 10 s here), and the echo shows within
        // a fast check of the nudge; the bound is far from both (a lost nudge waits out the 10 s).
        lock(&watch).frame_drawn(Instant::now());
        std::thread::sleep(Duration::from_millis(5));
        let echoed = Instant::now();
        version.fetch_add(1, Ordering::AcqRel);
        let painted = paint_rx.recv_timeout(Duration::from_secs(20)).expect("the echo repaints");
        let late = painted.saturating_duration_since(echoed);
        assert!(late < Duration::from_secs(3), "the echo repainted {late:?} after it landed: the slow wait was not ended");
        // An engine event still repaints by itself.
        tx.send(Wake::Event).unwrap();
        paint_rx.recv_timeout(Duration::from_secs(5)).expect("an engine event repaints");
        stop.store(true, Ordering::Release);
        drop(tx);
        lock(&watch).nudge = None;
        thread.join().unwrap();
    }

    /// After the engine shut down its event channel closes: the forwarder tells the waker, which
    /// ends although the nudge still holds its channel open (the backend is not dropped yet).
    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn the_waker_ends_when_the_engine_shuts_down() {
        let watch: Arc<Mutex<Watch>> = Arc::default();
        let (tx, rx) = std::sync::mpsc::channel::<Wake>();
        lock(&watch).nudge = Some(tx.clone());
        let (events_tx, events) = std::sync::mpsc::channel::<Event>();
        let forwarder = std::thread::spawn(move || forward_events(&events, &tx));
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        {
            let watch = watch.clone();
            std::thread::spawn(move || {
                waker(rx, || 1, || {}, Arc::new(AtomicBool::new(false)), watch, WAKER_PACE);
                let _ = done_tx.send(());
            });
        }
        drop(events_tx);
        forwarder.join().unwrap();
        done_rx.recv_timeout(Duration::from_secs(10)).expect("the waker ended with the engine");
        assert!(lock(&watch).nudge.is_none(), "frames drawn after it nudge nothing");
    }

    /// A PTY whose output the test writes (through the sink the engine installs).
    #[derive(Default)]
    struct FeedPty {
        sink: Mutex<Option<csm_pty::OutputSink>>,
    }

    impl FeedPty {
        fn feed(&self, bytes: &[u8]) {
            if let Some(s) = lock(&self.sink).as_mut() {
                s(bytes);
            }
        }
    }

    impl csm_pty::Pty for FeedPty {
        fn subscribe(&self, sink: csm_pty::OutputSink) {
            *lock(&self.sink) = Some(sink);
        }
        fn on_exit(&self, _: csm_pty::ExitCallback) {}
        fn write(&self, _: &[u8]) -> std::io::Result<()> {
            Ok(())
        }
        fn resize(&self, _: csm_pty::PtySize) -> std::io::Result<()> {
            Ok(())
        }
        fn has_exited(&self) -> bool {
            false
        }
        fn exit_code(&self) -> Option<i32> {
            None
        }
        fn kill(&self) {}
        fn backend(&self) -> csm_pty::Backend {
            csm_pty::Backend::BundledConPty
        }
        fn pid(&self) -> Option<u32> {
            Some(1)
        }
    }

    /// A session used from a laptop keeps the laptop's width. Back at the office the pane's own size
    /// has not changed, so only using it can bring the width back.
    #[test]
    #[allow(clippy::unwrap_used)]
    fn a_used_pane_takes_its_size_back_from_a_remote_viewer() {
        use csm_engine::{Caller, State, StateOptions};
        let options = StateOptions {
            pty: Arc::new(|_| Ok(Arc::new(FeedPty::default()) as Arc<dyn csm_pty::Pty>)),
            first_size_timeout: Duration::from_millis(10),
            restore_on_start: false,
            ..StateOptions::default()
        };
        let engine = Engine::start(State::new(csm_core::models::AppState::default(), options), crate::app_tools()).unwrap();
        let folder = std::env::temp_dir().display().to_string();
        let out = engine.call(Caller::Ui, "session_new", serde_json::json!({"folder": folder, "command": "pwsh"})).unwrap();
        let handle = engine.terminal(out.data["id"].as_str().unwrap()).unwrap();
        let reach = |what: &str, want: (u16, u16)| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while handle.cells() != want {
                assert!(Instant::now() < deadline, "{what}: {:?}, not {want:?}", handle.cells());
                std::thread::sleep(Duration::from_millis(2));
            }
            assert_eq!((handle.grid_size().cols, handle.grid_size().rows), want);
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !handle.is_started() {
            assert!(Instant::now() < deadline, "the session starts");
            std::thread::sleep(Duration::from_millis(5));
        }
        let pane = EngineTerminal::new(handle.clone());
        let office = GridSize { cols: 80, rows: 30, cell_width: 8, cell_height: 16 };
        pane.set_grid(office);
        reach("the pane's size", (80, 30));
        handle.resize_cells(160, 40);
        pane.set_grid(office);
        assert_eq!(handle.cells(), (160, 40), "being drawn takes nothing from the laptop");
        pane.claim_size();
        reach("the pane's size again", (80, 30));
    }

    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn the_waker_follows_the_output_of_drawn_terminals_only() {
        use csm_engine::{Caller, State, StateOptions};
        let ptys: Arc<Mutex<Vec<Arc<FeedPty>>>> = Arc::default();
        let list = ptys.clone();
        let options = StateOptions {
            pty: Arc::new(move |_| {
                let p = Arc::new(FeedPty::default());
                lock(&list).push(p.clone());
                Ok(p as Arc<dyn csm_pty::Pty>)
            }),
            first_size_timeout: Duration::from_millis(10),
            restore_on_start: false,
            ..StateOptions::default()
        };
        let engine = Engine::start(State::new(csm_core::models::AppState::default(), options), crate::app_tools()).unwrap();
        let dir = std::env::temp_dir();
        let folder = dir.display().to_string();
        let new = |name: &str| {
            let out = engine.call(Caller::Ui, "session_new", serde_json::json!({"folder": folder, "command": "pwsh", "name": name})).unwrap();
            out.data["id"].as_str().unwrap().to_owned()
        };
        let (shown, hidden) = (new("Shown"), new("Hidden"));
        let deadline = Instant::now() + Duration::from_secs(10);
        while lock(&ptys).len() < 2 {
            assert!(Instant::now() < deadline, "both sessions start");
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut b = EngineBackend::new(engine.clone(), EngineOptions::default());
        b.refresh(true);
        // The frame drew `shown` only.
        b.watch_output(std::slice::from_ref(&shown), &[]);
        assert_eq!(lock(&b.watch).terms.len(), 1);
        let (sh, hh) = (engine.terminal(&shown).unwrap(), engine.terminal(&hidden).unwrap());
        // Which PTY is whose: feed the first and see whose screen moves.
        let p0 = lock(&ptys)[0].clone();
        let p1 = lock(&ptys)[1].clone();
        let (s0, h0) = (sh.generation(), hh.generation());
        p0.feed(b"a");
        let deadline = Instant::now() + Duration::from_secs(5);
        while sh.generation() == s0 && hh.generation() == h0 {
            assert!(Instant::now() < deadline, "the output reaches a terminal");
            std::thread::sleep(Duration::from_millis(2));
        }
        let (shown_pty, hidden_pty) = if sh.generation() != s0 { (p0, p1) } else { (p1, p0) };
        let moved = |h: &TerminalHandle, before: u64| {
            let deadline = Instant::now() + Duration::from_secs(5);
            while h.generation() == before {
                assert!(Instant::now() < deadline, "the output reaches the terminal");
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        // Output in the session nobody sees: its screen changes, what the waker watches does not.
        let watched = lock(&b.watch).sum(0);
        let before = hh.generation();
        hidden_pty.feed(b"busy in the background\r\n");
        moved(&hh, before);
        assert_eq!(lock(&b.watch).sum(0), watched, "a hidden pane's output wakes nothing");
        // Output in the drawn pane does.
        let before = sh.generation();
        shown_pty.feed(b"on screen\r\n");
        moved(&sh, before);
        assert_ne!(lock(&b.watch).sum(0), watched, "the drawn pane's output wakes the window");
        // Hidden to the tray: nothing is watched.
        b.watch_output(&[], &[]);
        assert!(lock(&b.watch).terms.is_empty());
        engine.shutdown();
    }

    #[test]
    #[allow(clippy::unwrap_used, clippy::expect_used)]
    fn a_details_reply_that_changes_nothing_publishes_nothing() {
        let engine = crate::demo_engine().expect("the demo engine starts");
        let port = crate::EnginePort::new(engine.clone());
        let mut b = EngineBackend::new(engine.clone(), EngineOptions::default());
        let probe = Call { id: "folder_probe".into(), params: serde_json::json!({"path": "C:/nowhere"}) };
        let failed: Reply = Err(csm_engine::ToolError::Failed("no".into()));
        let before = b.model();
        b.on_reply(&probe, &failed, &port);
        let after = b.model();
        assert!(!Arc::ptr_eq(&before, &after), "the first answer is news");
        assert_eq!(after.folder_probes.len(), before.folder_probes.len() + 1);
        assert_eq!(after.sessions, before.sessions, "only the details changed");
        // The same answer again (a poll): the model the screens hold stays the very same.
        b.on_reply(&probe, &failed, &port);
        assert!(Arc::ptr_eq(&after, &b.model()), "an unchanged reply publishes nothing");
        engine.shutdown();
    }

    #[test]
    fn worktree_sessions_nest_under_the_first_session_of_their_main_checkout() {
        let s = |id: &str, root: &str, wt: bool| SessionView {
            id: id.into(),
            repo_root: Some(root.into()),
            worktree_of: wt.then(|| "repo".into()),
            ..SessionView::default()
        };
        let mut list = vec![s("a", "C:/Repo", false), s("b", "c:/repo", false), s("w", "C:/REPO", true), s("x", "C:/other", true)];
        worktree_parents(&mut list);
        let parent = |id: &str| list.iter().find(|s| s.id == id).and_then(|s| s.parent.clone());
        assert_eq!(parent("w").as_deref(), Some("a"));
        assert_eq!(parent("x"), None, "no main checkout of that repository");
        assert_eq!(parent("a"), None);
    }

    #[test]
    fn themes_follow_the_setting() {
        assert_eq!(theme_from_setting("light"), ThemeKind::Latte);
        assert_eq!(theme_from_setting("Dark"), ThemeKind::Mocha);
        assert_eq!(theme_from_setting("latte"), ThemeKind::Latte);
        assert_eq!(theme_setting(ThemeKind::Latte), "light");
    }
}
