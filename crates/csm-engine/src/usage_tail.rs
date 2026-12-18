//! Follows the Claude transcripts of live Claude sessions on a background thread (`csm-usage`).
//!
//! What it does depends on the built-in Claude usage add-on ([`Mode`], from the settings):
//!
//! - **Off** (the default): a light tail of each live local Claude session's main transcript,
//!   kept in memory only: its context fill (the last main-thread request), its Remote Control
//!   line and its subagents (without their cost). Nothing is stored in the index, no subagent
//!   transcript is read, and the history is not touched.
//! - **On**: as well, every request of the followed sessions (main thread and subagents) is
//!   stored in the index (`claude_*` tables) and priced.
//! - **On, with "Read past Claude history"**: as well, every transcript under the roots is
//!   imported, a little per pass. Never under `--clean` or an isolated run ([`history_allowed`]).
//!
//! Turning the add-on off drops what the reader holds in memory; what the index holds stays
//! (`usage_forget_history` forgets the imported history). Turning it on carries on from the
//! stored read positions.
//!
//! - The engine tells the thread which sessions to follow ([`Link`]: CSM session, its Claude
//!   conversation id, its folder) from its tick; nothing here touches the engine's state.
//! - Each pass stats every followed transcript (main thread and subagents) and reads only the
//!   bytes added since the stored offset; a shorter file or a different head is read again from
//!   the start. The parsed numbers go to the index thread as one job per file; the file I/O never
//!   happens on the engine, index or UI thread.
//! - Prices: the embedded table plus `usage-prices.json` beside `state.json`. When the table
//!   changes, every stored request is priced again.
//! - A session without a known conversation id (one started before CSM recorded them) follows
//!   the newest transcript whose `cwd` is its folder: a guess when two conversations share a folder.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use csm_core::claude_usage::{Compaction, UsageRequest, project_name};
use csm_core::subagents::{AgentInput, RunInput, SubagentsReport};
use csm_index::{ClaudeFile, ClaudeIngest, Index};
use csm_services::claude_usage::{self as cu, Batch, OverrideStatus, PriceTable, discover, subagents as sub, tail};

use crate::state::State;

/// Where the tailer looks for Claude's transcripts.
#[derive(Debug, Clone, Default)]
pub enum ClaudeRoots {
    /// Nowhere: usage is not followed (tests, the demo).
    #[default]
    None,
    /// `$CLAUDE_CONFIG_DIR`, `~/.claude` and the other `~/.claude-*` profiles (production).
    Auto,
    /// These roots (tests).
    Dirs(Vec<PathBuf>),
}

/// One session to follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Link {
    pub csm_session: String,
    pub claude_sid: Option<String>,
    pub folder: String,
    /// No other CSM Claude session works in this folder, so a newer transcript of the folder
    /// written while this one runs is its own (a `/clear` starts a new conversation id that CSM
    /// is not told about). The same rule a resume uses (`launch::choose_claude_id`).
    pub sole: bool,
    /// When its process started (ms since the epoch): an adopted transcript is newer.
    pub started_ms: i64,
}

/// The local Claude sessions per folder ([`discover::folder_key`]; blank folders left out): what
/// [`sole_claude_in_folder`] answers for every session at once, each folder normalised once.
fn claude_folders(sessions: &[csm_core::models::ShellSession]) -> HashMap<String, usize> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for s in sessions {
        if counts_as_claude_in(s) {
            *counts.entry(discover::folder_key(&s.working_folder)).or_default() += 1;
        }
    }
    counts
}

fn counts_as_claude_in(s: &csm_core::models::ShellSession) -> bool {
    s.kind == csm_core::models::SessionKind::Local && crate::launch::is_claude_command(&s.command) && !s.working_folder.trim().is_empty()
}

/// [`sole_claude_in_folder`] from [`claude_folders`].
fn sole_in(counts: &HashMap<String, usize>, session: &csm_core::models::ShellSession) -> bool {
    let here = counts.get(&discover::folder_key(&session.working_folder)).copied().unwrap_or(0);
    here.saturating_sub(usize::from(counts_as_claude_in(session))) == 0
}

/// Whether `session` is the only CSM Claude session working in its folder.
pub(crate) fn sole_claude_in_folder(sessions: &[csm_core::models::ShellSession], session: &csm_core::models::ShellSession) -> bool {
    !sessions.iter().any(|o| {
        o.id != session.id
            && o.kind == csm_core::models::SessionKind::Local
            && crate::launch::is_claude_command(&o.command)
            && discover::same_folder(&o.working_folder, &session.working_folder)
    })
}

enum Msg {
    Links(Vec<Link>),
    Mode(Mode),
    /// The imported history was deleted from the index: forget the read positions held.
    Forget,
    Shutdown,
}

/// What the reader does ([module docs](self)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Mode {
    /// The Claude usage add-on is on: requests are stored and priced.
    pub usage: bool,
    /// And every past transcript is imported.
    pub history: bool,
}

/// The reader's mode for these settings in this run.
pub(crate) fn mode_of(settings: &csm_core::models::AppSettings, options: &crate::state::StateOptions) -> Mode {
    let usage = crate::addons::claude_usage_on(settings);
    Mode { usage, history: usage && settings.claude_usage_history && history_allowed(options) }
}

/// Whether this run may read past Claude history at all: never under `--clean` or an isolated
/// run (an index of its own with no state file), which start fresh and count only the sessions
/// they start. The add-on's stored on/off state is left as it is.
pub(crate) fn history_allowed(options: &crate::state::StateOptions) -> bool {
    !options.clean && !(matches!(options.index, crate::index::IndexSetting::Auto) && options.save_path.is_none())
}

/// A followed session's context, from the light tail (the add-on off).
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct LiveContext {
    /// Its newest main-thread request (unpriced).
    pub last_main: Option<UsageRequest>,
    /// The largest main-thread prompt seen (a 1M window tell).
    pub largest_main_prompt: u64,
}

/// What the price table is, for the tools to report.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PriceSource {
    /// The override file looked for (`None` when the run keeps no files).
    pub override_path: Option<String>,
    /// `embedded`, `override (N models)`, or why the file was ignored.
    pub status: String,
}

/// What the thread publishes for the engine: each followed session's subagents and Remote
/// Control lines.
#[derive(Debug, Default)]
pub(crate) struct Shared {
    /// Bumped when `map` changes.
    pub generation: u64,
    pub map: HashMap<String, SubagentsReport>,
    /// The last Remote Control line of each followed session's main transcript.
    pub remote: HashMap<String, csm_core::remote_control::RemoteControlMark>,
    /// What Claude's own `sessions/<pid>.json` file says about each followed session's
    /// conversation (the newest one; the engine judges its freshness against the process).
    pub records: HashMap<String, csm_core::remote_control::SessionRecord>,
    /// Where reading the history (every transcript, not only followed sessions) is.
    pub history: HistoryStatus,
    /// Each followed session's context while the add-on is off (empty while it is on: the index
    /// answers then).
    pub context: HashMap<String, LiveContext>,
    /// Each followed session's main transcript, as last found (`claude_reply_get` reads it).
    pub transcripts: HashMap<String, PathBuf>,
    /// When each of those was last written (epoch ms).
    pub written: HashMap<String, i64>,
}

/// The history reader's progress, for `usage_report`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct HistoryStatus {
    /// The transcripts were listed at least once.
    pub scanned: bool,
    /// Main transcripts found by the last listing.
    pub files: usize,
    /// Of those, still to look at in this round.
    pub pending: usize,
}

/// The engine's handle to the thread.
pub(crate) struct UsageTail {
    pub subagents: Arc<Mutex<Shared>>,
    seen_gen: u64,
    tx: Sender<Msg>,
    last: Vec<Link>,
    last_check: Option<Instant>,
    pub prices: Arc<OnceLock<PriceSource>>,
    /// The price table the reader uses (set once it has loaded it).
    pub table: Arc<OnceLock<Arc<PriceTable>>>,
    handle: Option<thread::JoinHandle<()>>,
    /// The mode last sent to the thread.
    pub mode: Mode,
}

/// Bytes read from one file per pass; the rest is read on the next one (straight away).
const BUDGET: u64 = 16 * 1024 * 1024;
/// How often the engine re-checks which sessions to follow.
const LINK_CHECK: Duration = Duration::from_millis(1000);
/// How long a folder-based guess is reused before looking again.
const GUESS_TTL: Duration = Duration::from_secs(20);
/// How often a session followed by id checks its folder for a newer conversation (a `/clear`).
const NEWER_CHECK: Duration = Duration::from_secs(3);
/// How soon a transcript that was not found is looked for again (in its own folder's).
const MISSING_RETRY: Duration = Duration::from_secs(2);
/// Every project folder is searched for a known conversation not in its own folder's at most
/// once per this many polls (10 s in production), and less often while it is not found there
/// either: twice the wait after each miss, up to [`FULL_SCAN_MAX_DOUBLINGS`] doublings (80 s).
const FULL_SCAN_POLLS: u32 = 5;
const FULL_SCAN_MAX_DOUBLINGS: u32 = 3;
/// Every transcript under the roots is listed again once per this many polls (60 s in
/// production), to read the history and conversations CSM didn't start.
const HISTORY_POLLS: u32 = 30;
/// The most transcripts the history listing takes (newest first).
const HISTORY_MAX_FILES: usize = 20_000;
/// History files with new bytes read per pass, between the followed sessions' passes.
const HISTORY_READS_PER_PASS: usize = 8;
/// History files merely checked (stat, unchanged) per pass.
const HISTORY_CHECKS_PER_PASS: usize = 400;
/// A history transcript whose listed time is the one already read is skipped (with its
/// subagents) once it was last written this long ago: a subagent can still be writing while its
/// main transcript waits, but not for this long.
const HISTORY_QUIET: Duration = Duration::from_secs(60 * 60);
/// How long a followed session's subagent usage is taken from the last index answer when no new
/// subagent bytes were read (a reprice or a retention trim changes it without a read).
const AGENT_USAGE_EVERY: Duration = Duration::from_secs(60);
/// The most transcripts whose `cwd` is remembered (the folder guess and the `/clear` check).
const CWD_CACHE_MAX: usize = 4096;
/// How often Claude's `sessions/` folders are read (at most; never faster than the poll).
const SESSIONS_EVERY: Duration = Duration::from_secs(2);
/// Directory entries looked at per sessions folder, and files read from it, per pass.
const SESSIONS_MAX_ENTRIES: usize = 2000;
const SESSIONS_MAX_FILES: usize = 512;

impl UsageTail {
    /// Starts the thread when the run has an index and transcript roots.
    pub(crate) fn start(index: Option<&Index>, roots: &ClaudeRoots, save_path: Option<&Path>, poll: Duration, mode: Mode) -> Option<UsageTail> {
        let index = index?.clone();
        if matches!(roots, ClaudeRoots::None) {
            return None;
        }
        let roots = roots.clone();
        let override_path = save_path.and_then(Path::parent).map(|d| d.join(cu::OVERRIDE_FILE));
        let prices = Arc::new(OnceLock::new());
        let table = Arc::new(OnceLock::new());
        let cells = Cells { source: prices.clone(), table: table.clone() };
        let shared = Arc::new(Mutex::new(Shared::default()));
        let shared2 = shared.clone();
        let (tx, rx) = mpsc::channel();
        let handle = thread::Builder::new()
            .name("csm-usage".into())
            .spawn(move || run(rx, index, roots, override_path, poll, cells, shared2, mode))
            .map_err(|e| log::warn!("usage: could not start the transcript reader: {e}"))
            .ok()?;
        Some(UsageTail { subagents: shared, seen_gen: 0, tx, last: Vec::new(), last_check: None, prices, table, handle: Some(handle), mode })
    }

    /// The imported history was deleted from the index: the thread drops its read positions.
    pub(crate) fn forget(&self) {
        let _ = self.tx.send(Msg::Forget);
    }

    pub(crate) fn shutdown(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

/// The sessions to follow: live local Claude sessions. Pure.
pub(crate) fn links(state: &State) -> Vec<Link> {
    let folders = claude_folders(&state.app.sessions);
    state
        .app
        .sessions
        .iter()
        .filter(|s| s.kind == csm_core::models::SessionKind::Local && crate::launch::is_claude_command(&s.command))
        .filter_map(|s| state.rt.sessions.get(&s.id).map(|rt| (s, rt.started_ms)))
        .map(|(s, started_ms)| Link {
            csm_session: s.id.clone(),
            claude_sid: s.claude_session_id.clone().filter(|c| discover::is_safe_session_id(c)),
            folder: s.working_folder.trim().to_owned(),
            sole: sole_in(&folders, s),
            started_ms,
        })
        .collect()
}

/// From the engine's tick: tells the thread when the followed sessions changed. Cheap.
pub(crate) fn tick(state: &mut State) {
    take_subagents(state);
    configure(state);
    let due = match state.rt.usage.as_ref() {
        Some(u) => u.last_check.is_none_or(|t| t.elapsed() >= LINK_CHECK),
        None => false,
    };
    if !due {
        return;
    }
    let now = links(state);
    if let Some(u) = state.rt.usage.as_mut() {
        u.last_check = Some(Instant::now());
        if now != u.last {
            u.last = now.clone();
            let _ = u.tx.send(Msg::Links(now));
        }
    }
}

/// Tells the thread when the add-on or its history setting changed (from the tick, and at once
/// from `addon_enable` / `addon_disable`). Cheap: a map lookup and two booleans.
pub(crate) fn configure(state: &mut State) {
    let mode = mode_of(&state.app.settings, &state.options);
    if let Some(u) = state.rt.usage.as_mut()
        && u.mode != mode
    {
        u.mode = mode;
        let _ = u.tx.send(Msg::Mode(mode));
        state.rt.dirty = true;
    }
}

/// `(price key, cost)` of a request with `table`; `(None, None)` when unpriced.
pub(crate) fn price_of(table: &PriceTable, r: &UsageRequest) -> (Option<String>, Option<f64>) {
    match table.price(&r.model, &r.tokens, r.fast) {
        Some(p) => (Some(p.key), Some(p.cost_usd)),
        None => (None, None),
    }
}

fn load_prices(override_path: Option<&Path>) -> (PriceTable, PriceSource) {
    let text = override_path.and_then(|p| std::fs::read_to_string(p).ok());
    let (table, status) = PriceTable::embedded().with_override(text.as_deref());
    let status = match status {
        OverrideStatus::None => "embedded".to_owned(),
        OverrideStatus::Applied(n) => format!("embedded + override ({n} models)"),
        OverrideStatus::Ignored(why) => {
            log::warn!("usage: {} ignored: {why}", override_path.map(|p| p.display().to_string()).unwrap_or_default());
            format!("embedded (override ignored: {why})")
        }
    };
    (table, PriceSource { override_path: override_path.map(|p| p.display().to_string()), status })
}

pub(crate) fn resolve_roots(roots: &ClaudeRoots) -> Vec<PathBuf> {
    match roots {
        ClaudeRoots::None => Vec::new(),
        ClaudeRoots::Auto => discover::claude_roots(),
        ClaudeRoots::Dirs(d) => d.clone(),
    }
}

struct Tailer {
    index: Index,
    table: Arc<PriceTable>,
    roots: Vec<PathBuf>,
    /// Read positions, by path (loaded from the index the first time a file is seen).
    files: HashMap<String, ClaudeFile>,
    /// The main transcript of each followed session, as last looked up.
    mains: HashMap<String, MainLook>,
    /// How often every project folder may be searched for a transcript ([`FULL_SCAN_POLLS`]).
    full_every: Duration,
    /// Parsed subagent meta files and workflow journals.
    cache: sub::Cache,
    shared: Arc<Mutex<Shared>>,
    /// The history still to look at in this round (newest first, with the modification time the
    /// listing saw, epoch ms), and when it was listed.
    history: std::collections::VecDeque<(PathBuf, i64)>,
    history_at: Option<Instant>,
    history_every: Duration,
    history_files: usize,
    /// See [`HISTORY_QUIET`] (tests set it to zero).
    history_quiet: Duration,
    /// What the history saw of each main transcript's subagents when it last listed them (this
    /// process only): an unchanged main is skipped only while all of that is unchanged too.
    history_subagents: HashMap<PathBuf, SubagentsSeen>,
    /// Each followed session's subagent usage as the index last said, and when: asked again only
    /// after a pass read new subagent bytes, or after [`AGENT_USAGE_EVERY`] (a reprice, a trim).
    agent_usage: HashMap<String, (Instant, HashMap<String, csm_core::subagents::AgentUsage>)>,
    /// Read positions were dropped from `files` since every stored one was loaded: a file not in
    /// `files` may have one in the index.
    pruned: bool,
    /// The newest sessions-file record of each conversation (by Claude id), and when the folders
    /// were last read ([`SESSIONS_EVERY`]).
    records: HashMap<String, csm_core::remote_control::SessionRecord>,
    records_at: Option<Instant>,
    /// The light tail's positions (the add-on off), by path.
    light: HashMap<String, LightFile>,
    /// Claude's `sessions/*.json` files as last read: their size and time, and what they said.
    session_files: HashMap<PathBuf, (SessionStamp, Option<csm_core::remote_control::SessionRecord>)>,
    /// Transcripts' `cwd` (it never changes once written); `None` with the size it was looked
    /// for at, so a transcript that grew is looked at again.
    cwds: HashMap<PathBuf, Result<String, u64>>,
    /// What the passes cost on disk (tests and diagnostics).
    io: IoCounts,
}

type SessionStamp = (u64, Option<std::time::SystemTime>);

/// A main transcript's subagents as the history last listed them: every folder of
/// `<id>/subagents/**` with its own time (a file added or removed changes only its own folder's),
/// and every subagent transcript with its size and time (one appended to changes no folder).
#[derive(Debug, Default)]
struct SubagentsSeen {
    dirs: Vec<(PathBuf, Option<std::time::SystemTime>)>,
    files: Vec<(PathBuf, Option<(u64, i64)>)>,
}

impl SubagentsSeen {
    /// Whether the disk still shows what was seen: a stat per folder and per file, no listing.
    fn unchanged(&self) -> bool {
        self.dirs.iter().all(|(d, t)| discover::dir_mtime(d) == *t) && self.files.iter().all(|(p, m)| tail::stat_meta(p).ok() == *m)
    }
}

/// Disk work done by the reader, counted (what its caches are there to keep low).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct IoCounts {
    /// Transcript heads read (a file opened to compare its first bytes).
    heads: u64,
    /// Subagent folders listed (`<id>/subagents/**`).
    walks: u64,
    /// Claude `sessions/*.json` files read.
    session_reads: u64,
    /// Transcripts opened for their `cwd` (the folder guess and the `/clear` check).
    cwd_reads: u64,
    /// Every project folder searched for a transcript not in its own folder's.
    full_scans: u64,
    /// History transcripts looked at (metadata) by the history pass.
    history_checks: u64,
    /// Subagent usage asked of the index (`claude_agents_for`).
    agent_queries: u64,
}

/// The reader's two cells the engine reads: what the price table is, and the table itself.
struct Cells {
    source: Arc<OnceLock<PriceSource>>,
    table: Arc<OnceLock<Arc<PriceTable>>>,
}

/// Where a followed session's main transcript was found (or not), and when.
struct MainLook {
    path: Option<PathBuf>,
    at: Instant,
    /// The conversation id it was looked up for.
    sid: Option<String>,
    /// When every project folder was last searched for it.
    full_at: Option<Instant>,
    /// When the folder was last checked for a newer conversation (a `/clear`).
    newer_at: Option<Instant>,
    /// Full searches in a row that did not find it ([`FULL_SCAN_MAX_DOUBLINGS`]).
    full_misses: u32,
}

#[allow(clippy::too_many_arguments)]
fn run(
    rx: Receiver<Msg>,
    index: Index,
    roots: ClaudeRoots,
    override_path: Option<PathBuf>,
    poll: Duration,
    cells: Cells,
    shared: Arc<Mutex<Shared>>,
    mode: Mode,
) {
    let (table, source) = load_prices(override_path.as_deref());
    let _ = cells.source.set(source);
    let table = Arc::new(table);
    let _ = cells.table.set(table.clone());
    // A new price table (an app update or an edited override): price everything again.
    let (sig, t2) = (table.signature(), table.clone());
    index.call(
        move |db| {
            if db.claude_meta("price_sig")?.as_deref() != Some(sig.as_str()) {
                let n = db.claude_reprice(&|r| price_of(&t2, r))?;
                db.claude_set_meta("price_sig", &sig)?;
                if n > 0 {
                    log::info!("usage: priced {n} stored requests again with the current price table");
                }
            }
            Ok(())
        },
        |r: Result<(), csm_index::IndexError>| {
            if let Err(e) = r {
                log::warn!("usage: {e}");
            }
        },
    );
    let mut t = Tailer::new(index, table, resolve_roots(&roots), poll, shared);
    let mut roots_at = Instant::now();
    let mut links: Vec<Link> = Vec::new();
    let mut more = false;
    let mut mode = mode;
    loop {
        let wait = if more { Duration::ZERO } else { poll };
        let mut msgs = Vec::new();
        match rx.recv_timeout(wait) {
            Ok(Msg::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
            Ok(m) => msgs.push(m),
            Err(RecvTimeoutError::Timeout) => {}
        }
        loop {
            match rx.try_recv() {
                Ok(Msg::Shutdown) | Err(mpsc::TryRecvError::Disconnected) => return,
                Ok(m) => msgs.push(m),
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        for m in msgs {
            match m {
                Msg::Links(l) => links = l,
                Msg::Mode(m) => {
                    t.switch(mode, m);
                    mode = m;
                }
                Msg::Forget => t.forget(),
                Msg::Shutdown => return,
            }
        }
        if roots_at.elapsed() >= Duration::from_secs(60) {
            t.roots = resolve_roots(&roots);
            roots_at = Instant::now();
        }
        more = t.step(&links, mode, poll);
    }
}

/// Where the light tail (the add-on off) is in one main transcript. Memory only.
#[derive(Debug, Clone, Default)]
struct LightFile {
    seen: bool,
    session: String,
    size: u64,
    mtime_ms: i64,
    offset: u64,
    head: Vec<u8>,
    lines: u64,
    context: LiveContext,
}

impl Tailer {
    fn new(index: Index, table: Arc<PriceTable>, roots: Vec<PathBuf>, poll: Duration, shared: Arc<Mutex<Shared>>) -> Tailer {
        Tailer {
            index,
            table,
            roots,
            files: HashMap::new(),
            mains: HashMap::new(),
            full_every: poll.saturating_mul(FULL_SCAN_POLLS),
            cache: sub::Cache::default(),
            shared,
            history: std::collections::VecDeque::new(),
            history_at: None,
            history_every: poll.saturating_mul(HISTORY_POLLS),
            history_files: 0,
            history_quiet: HISTORY_QUIET,
            history_subagents: HashMap::new(),
            agent_usage: HashMap::new(),
            pruned: false,
            records: HashMap::new(),
            records_at: None,
            light: HashMap::new(),
            session_files: HashMap::new(),
            cwds: HashMap::new(),
            io: IoCounts::default(),
        }
    }

    /// One pass over the followed sessions (and a little history). True when a file has more
    /// to read straight away.
    fn step(&mut self, links: &[Link], mode: Mode, poll: Duration) -> bool {
        self.mains.retain(|k, _| links.iter().any(|l| &l.csm_session == k));
        self.light.retain(|_, f| links.iter().any(|l| l.csm_session == f.session));
        let mut more = false;
        for link in links {
            more |= if mode.usage { self.pass(link) } else { self.light_pass(link) };
        }
        // Once per pass, against every link's subagents: a link must not forget another's.
        self.cache.sweep();
        self.prune_reports(links);
        self.sessions_pass(links, poll);
        if mode.history {
            more |= self.history_pass();
        }
        more
    }

    /// The add-on or its history setting changed: drop what the old mode held.
    fn switch(&mut self, from: Mode, to: Mode) {
        if from.usage != to.usage {
            // Off: the stored positions and the history go (the index keeps its rows); on: the
            // light tail goes and the index answers again, carrying on from its positions.
            self.files.clear();
            self.files.shrink_to_fit();
            self.light.clear();
            self.light.shrink_to_fit();
            let mut sh = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            sh.context.clear();
            sh.generation += 1;
        }
        if from.history && !to.history || from.usage != to.usage {
            self.history.clear();
            self.history.shrink_to_fit();
            self.history_at = None;
            self.history_files = 0;
            self.pruned = false;
            let mut sh = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            sh.history = HistoryStatus::default();
        }
    }

    /// Reads Claude's `<root>/sessions/<pid>.json` files (capped) and publishes, per followed
    /// session, what the newest one for its conversation says about Remote Control. Works with
    /// the add-on on or off. Runs at most every [`SESSIONS_EVERY`] (or the poll, when that is
    /// shorter), and only while a session is followed.
    fn sessions_pass(&mut self, links: &[Link], poll: Duration) {
        if links.is_empty() {
            self.records.clear();
            return;
        }
        if self.records_at.is_some_and(|t| t.elapsed() < SESSIONS_EVERY.min(poll)) {
            return;
        }
        self.records_at = Some(Instant::now());
        self.records = read_session_records(&self.roots, &mut self.session_files, &mut self.io.session_reads);
        let mut sh = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        let mut changed = false;
        for link in links {
            let sid = link.claude_sid.clone().or_else(|| {
                let stem = sh.transcripts.get(&link.csm_session)?.file_stem()?.to_str()?;
                Some(stem.to_owned())
            });
            let rec = sid.and_then(|s| self.records.get(&s));
            match rec {
                Some(r) if sh.records.get(&link.csm_session) != Some(r) => {
                    sh.records.insert(link.csm_session.clone(), r.clone());
                    changed = true;
                }
                None if sh.records.remove(&link.csm_session).is_some() => changed = true,
                _ => {}
            }
        }
        if changed {
            sh.generation += 1;
        }
    }

    /// The imported history was deleted from the index: every position held may be stale.
    fn forget(&mut self) {
        self.files.clear();
        self.history.clear();
        self.history_at = None;
        self.history_files = 0;
        self.pruned = false;
    }

    /// The light tail of a link (the add-on off): its main transcript only, in memory.
    fn light_pass(&mut self, link: &Link) -> bool {
        let Some((_, main)) = self.main_of(link) else {
            self.publish_transcript(link, None);
            return false;
        };
        self.publish_transcript(link, Some(&main));
        let more = self.light_file(link, &main);
        let found = self.cache.find(&main);
        self.report(link, &found, false);
        more
    }

    /// Reads what is new in a followed session's main transcript for its context fill and its
    /// Remote Control line; stores nothing.
    fn light_file(&mut self, link: &Link, path: &Path) -> bool {
        let key = path.to_string_lossy().into_owned();
        let Ok((size, mtime)) = tail::stat_meta(path) else { return false };
        let cur = self.light.get(&key).cloned().unwrap_or_default();
        let known = cur.seen && cur.session == link.csm_session;
        if known && cur.size == size && cur.mtime_ms == mtime {
            return false;
        }
        // Changed: only now is the file opened (its head says whether it was rewritten).
        let Ok(head) = tail::head(path) else { return false };
        self.io.heads += 1;
        let reset = !known || (cur.offset > 0 && tail::was_rewritten(size, &head, cur.offset, &cur.head));
        let (offset, lines, mut context) = if reset { (0, 0, LiveContext::default()) } else { (cur.offset, cur.lines, cur.context) };
        let mut batch = Batch::after(lines);
        let pass = match tail::read_lines(path, offset, BUDGET, |l| batch.push(l)) {
            Ok(p) => p,
            Err(e) => {
                log::debug!("usage: could not read {key}: {e}");
                return false;
            }
        };
        for r in batch.requests.iter().filter(|r| r.agent_id.is_none()) {
            context.largest_main_prompt = context.largest_main_prompt.max(r.tokens.prompt());
            context.last_main = Some(UsageRequest {
                id: r.id.clone(),
                claude_sid: String::new(),
                agent_id: None,
                ts_ms: r.ts_ms,
                model: r.model.clone(),
                price_key: None,
                fast: r.fast,
                tokens: r.tokens,
                cost_usd: None,
            });
        }
        if let Some(mark) = batch.remote_control.take() {
            self.publish_remote(link, mark);
        }
        {
            let mut sh = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            if sh.context.get(&link.csm_session) != Some(&context) {
                sh.context.insert(link.csm_session.clone(), context.clone());
                sh.generation += 1;
            }
        }
        let size_seen = if pass.more { 0 } else { size };
        self.light.insert(
            key,
            LightFile {
                seen: true,
                session: link.csm_session.clone(),
                size: size_seen,
                mtime_ms: mtime,
                offset: pass.end,
                head,
                lines: batch.lines + pass.oversized,
                context,
            },
        );
        pass.more
    }

    /// Where a followed session's main transcript is (or that none was found), for the engine.
    fn publish_transcript(&self, link: &Link, path: Option<&PathBuf>) {
        let written = path.and_then(|p| tail::stat_meta(p).ok()).map(|(_, mtime)| mtime);
        let mut sh = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if sh.transcripts.get(&link.csm_session) == path && sh.written.get(&link.csm_session) == written.as_ref() {
            return;
        }
        match path {
            Some(p) => sh.transcripts.insert(link.csm_session.clone(), p.clone()),
            None => sh.transcripts.remove(&link.csm_session),
        };
        match written {
            Some(at) => sh.written.insert(link.csm_session.clone(), at),
            None => sh.written.remove(&link.csm_session),
        };
        sh.generation += 1;
    }

    /// A followed session's last Remote Control line, for the engine.
    fn publish_remote(&self, link: &Link, mark: csm_core::remote_control::RemoteControlMark) {
        let mut sh = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if sh.remote.get(&link.csm_session) != Some(&mark) {
            sh.remote.insert(link.csm_session.clone(), mark);
            sh.generation += 1;
        }
    }

    /// The main transcript of a link: by its id, else by the folder guess (cached a while).
    fn main_of(&mut self, link: &Link) -> Option<(String, PathBuf)> {
        let prev = self.mains.get(&link.csm_session).filter(|m| m.sid == link.claude_sid);
        if let Some(m) = prev
            && m.path.as_ref().is_some_and(|p| p.is_file())
            && (link.claude_sid.is_some() || m.at.elapsed() < GUESS_TTL)
        {
            let mut p = m.path.clone()?;
            // Followed by id: a `/clear` moved the session to a new conversation that nobody told
            // CSM about. Adopt the folder's newer transcript (the engine then stores its id).
            if link.claude_sid.is_some() && link.sole && m.newer_at.is_none_or(|t| t.elapsed() >= NEWER_CHECK) {
                if let Some(newer) = self.newer_in_folder(link, &p) {
                    p = newer;
                }
                if let Some(look) = self.mains.get_mut(&link.csm_session) {
                    look.newer_at = Some(Instant::now());
                    look.path = Some(p.clone());
                }
            }
            let id = p.file_stem()?.to_string_lossy().into_owned();
            return Some((id, p));
        }
        if prev.is_some_and(|m| m.at.elapsed() < MISSING_RETRY) {
            return None; // looked a moment ago and found nothing
        }
        let mut full_at = prev.and_then(|m| m.full_at);
        let mut full_misses = prev.map_or(0, |m| m.full_misses);
        let found = match &link.claude_sid {
            // Its own folder's project directories every couple of seconds (a conversation nothing
            // was said in yet has no transcript); every project folder only now and then, less
            // often the longer it is not found.
            Some(sid) => discover::find_in_folder(&self.roots, sid, &link.folder)
                .or_else(|| {
                    if full_at.is_some_and(|t| t.elapsed() < full_scan_wait(self.full_every, full_misses)) {
                        return None;
                    }
                    full_at = Some(Instant::now());
                    self.io.full_scans += 1;
                    let found = discover::find_transcript(&self.roots, sid);
                    if found.is_none() {
                        full_misses = full_misses.saturating_add(1);
                    }
                    found
                })
                .map(|p| (sid.clone(), p)),
            None => self.newest_for_folder(&link.folder),
        };
        if found.is_some() {
            full_misses = 0;
        }
        let look = MainLook {
            path: found.as_ref().map(|(_, p)| p.clone()),
            at: Instant::now(),
            sid: link.claude_sid.clone(),
            full_at,
            newer_at: None,
            full_misses,
        };
        self.mains.insert(link.csm_session.clone(), look);
        found
    }

    /// The folder's newest transcript when it is not `current`, was written after `current` and
    /// after the session's process started: the conversation a `/clear` started.
    fn newer_in_folder(&mut self, link: &Link, current: &Path) -> Option<PathBuf> {
        let (_, newest) = self.newest_for_folder(&link.folder)?;
        if newest == current {
            return None;
        }
        let mtime = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
        let (new_m, cur_m) = (mtime(&newest)?, mtime(current)?);
        let new_ms = i64::try_from(new_m.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis()).ok()?;
        (new_m > cur_m && new_ms >= link.started_ms).then_some(newest)
    }

    /// The folder's newest conversation ([`discover::newest_transcript_for_folder`]).
    /// A transcript's `cwd` is read once (again only when a transcript without one grew).
    fn newest_for_folder(&mut self, folder: &str) -> Option<(String, PathBuf)> {
        let (reads, cwds) = (&mut self.io.cwd_reads, &mut self.cwds);
        if cwds.len() > CWD_CACHE_MAX {
            cwds.clear();
        }
        discover::newest_transcript_for_folder_with(&self.roots, folder, &mut |p| {
            let size = || std::fs::metadata(p).map_or(0, |m| m.len());
            match cwds.get(p) {
                Some(Ok(c)) => return Some(c.clone()),
                Some(Err(at)) if *at == size() => return None,
                _ => {}
            }
            let at = size();
            *reads += 1;
            let cwd = discover::transcript_cwd(p);
            cwds.insert(p.to_path_buf(), cwd.clone().ok_or(at));
            cwd
        })
    }

    /// One pass over a link's transcripts. True when a file has more to read straight away.
    fn pass(&mut self, link: &Link) -> bool {
        let Some((sid, main)) = self.main_of(link) else {
            self.publish_transcript(link, None);
            return false;
        };
        self.publish_transcript(link, Some(&main));
        let mut more = self.file(Some(link), &sid, None, &main, None).more;
        let project = self.files.get(&main.to_string_lossy().into_owned()).and_then(|f| f.project.clone());
        let found = self.cache.find(&main);
        let mut fresh = false;
        for f in &found {
            let r = self.file(Some(link), &sid, Some(f.id.clone()), &f.transcript, project.clone());
            more |= r.more;
            fresh |= r.read;
        }
        if fresh {
            self.agent_usage.remove(&link.csm_session);
        }
        self.report(link, &found, true);
        more
    }

    /// Reads a little of the history: every transcript under the roots, not only the followed
    /// sessions' (the usage report's past days and conversations CSM didn't start). A few files
    /// with new bytes per pass, so the followed sessions never wait long; listed again now and
    /// then. True while there is more to read.
    fn history_pass(&mut self) -> bool {
        if self.history.is_empty() && self.history_at.is_none_or(|t| t.elapsed() >= self.history_every) {
            if self.history_at.is_none() {
                // The first listing: every stored read position at once, not one query per file.
                let known = self.index.call_blocking(|db| db.claude_files_all()).unwrap_or_default();
                for f in known {
                    self.files.entry(f.path.clone()).or_insert(f);
                }
            }
            let list = discover::all_transcripts(&self.roots, HISTORY_MAX_FILES);
            self.history_files = list.len();
            self.prune_files(&list);
            self.history = list.into();
            self.history_at = Some(Instant::now());
        }
        let followed: Vec<PathBuf> = self.mains.values().filter_map(|m| m.path.clone()).collect();
        let quiet_before = crate::session::now_ms().saturating_sub(i64::try_from(self.history_quiet.as_millis()).unwrap_or(i64::MAX));
        let (mut reads, mut checks) = (0, 0);
        while reads < HISTORY_READS_PER_PASS && checks < HISTORY_CHECKS_PER_PASS {
            let Some((main, listed_ms)) = self.history.pop_front() else { break };
            // Read up to the time the listing saw, and quiet since, its subagents folder
            // unchanged too: nothing to look at (one folder stat, no subagent listing). A stale
            // listing only delays a read to the next round.
            if listed_ms < quiet_before
                && self.files.get(main.to_string_lossy().as_ref()).is_some_and(|f| f.mtime_ms == listed_ms && f.size != 0 && !f.path.is_empty())
                && self.subagents_unchanged(&main, listed_ms)
            {
                continue;
            }
            checks += 1;
            // A followed session's files are read by its own pass.
            if followed.iter().any(|f| f == &main) {
                continue;
            }
            let Some(sid) = main.file_stem().map(|s| s.to_string_lossy().into_owned()) else { continue };
            let read = self.file(None, &sid, None, &main, None);
            let mut more = read.more;
            reads += usize::from(read.read);
            let project = self.files.get(&main.to_string_lossy().into_owned()).and_then(|f| f.project.clone());
            self.io.walks += 1;
            let (agents, dirs) = discover::subagent_files_and_dirs(&main);
            let mut seen = SubagentsSeen { dirs, files: Vec::with_capacity(agents.len()) };
            for (agent, path) in agents {
                // Taken before the read: bytes written during it make the next look differ.
                seen.files.push((path.clone(), tail::stat_meta(&path).ok()));
                let r = self.file(None, &sid, Some(agent), &path, project.clone());
                if r.more
                    && let Some(last) = seen.files.last_mut()
                {
                    // Read part of the way: never "unchanged", so the rest is read.
                    last.1 = None;
                }
                more |= r.more;
                reads += usize::from(r.read);
            }
            self.history_subagents.insert(main.clone(), seen);
            if more {
                // Mid-way through a big file: on with it next pass.
                self.history.push_front((main, listed_ms));
            }
        }
        let status = HistoryStatus { scanned: true, files: self.history_files, pending: self.history.len() };
        let mut sh = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        sh.history = status;
        !self.history.is_empty()
    }

    /// The link's subagents: what the disk and the index say, published for the engine when it
    /// changed. Reads only small files, each again only when it changed.
    fn report(&mut self, link: &Link, found: &[sub::Found], usage: bool) {
        let report = if found.is_empty() {
            None
        } else {
            let sid = link.csm_session.clone();
            // Their tokens and cost only while the add-on is on (the index has them then).
            let mut usage: HashMap<String, csm_core::subagents::AgentUsage> = if usage {
                match self.agent_usage.get(&sid).filter(|(at, _)| at.elapsed() < AGENT_USAGE_EVERY) {
                    Some((_, known)) => known.clone(),
                    None => {
                        self.io.agent_queries += 1;
                        let key = sid.clone();
                        let got: HashMap<_, _> =
                            self.index.call_blocking(move |db| db.claude_agents_for(&key)).unwrap_or_default().into_iter().collect();
                        self.agent_usage.insert(sid, (Instant::now(), got.clone()));
                        got
                    }
                }
            } else {
                HashMap::new()
            };
            let mut runs: Vec<RunInput> = Vec::new();
            let mut agents: Vec<AgentInput> = Vec::new();
            for f in found {
                if let Some((rid, dir)) = &f.run
                    && !runs.iter().any(|r| &r.id == rid)
                {
                    runs.push(RunInput { id: rid.clone(), journal: self.cache.journal(dir) });
                }
                agents.push(AgentInput {
                    id: f.id.clone(),
                    run: f.run.as_ref().map(|(r, _)| r.clone()),
                    meta: self.cache.meta(&f.transcript),
                    mtime_ms: f.mtime_ms,
                    usage: usage.remove(&f.id).unwrap_or_default(),
                });
            }
            Some(csm_core::subagents::derive(agents, runs, crate::session::now_ms()))
        };
        let mut sh = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        match report {
            Some(r) => {
                if sh.map.get(&link.csm_session) != Some(&r) {
                    sh.map.insert(link.csm_session.clone(), r);
                    sh.generation += 1;
                }
            }
            None => {
                if sh.map.remove(&link.csm_session).is_some() {
                    sh.generation += 1;
                }
            }
        }
    }

    /// Drops the reports of sessions no longer followed.
    fn prune_reports(&mut self, links: &[Link]) {
        let mut sh = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        let before = sh.map.len() + sh.remote.len() + sh.records.len() + sh.context.len() + sh.transcripts.len();
        sh.map.retain(|k, _| links.iter().any(|l| &l.csm_session == k));
        sh.remote.retain(|k, _| links.iter().any(|l| &l.csm_session == k));
        sh.records.retain(|k, _| links.iter().any(|l| &l.csm_session == k));
        sh.context.retain(|k, _| links.iter().any(|l| &l.csm_session == k));
        sh.transcripts.retain(|k, _| links.iter().any(|l| &l.csm_session == k));
        sh.written.retain(|k, _| links.iter().any(|l| &l.csm_session == k));
        self.agent_usage.retain(|k, _| links.iter().any(|l| &l.csm_session == k));
        if sh.map.len() + sh.remote.len() + sh.records.len() + sh.context.len() + sh.transcripts.len() != before {
            sh.generation += 1;
        }
    }

    /// Whether a quiet main transcript's `<id>/subagents` folder holds nothing the history has not
    /// read: missing, unchanged since this process last listed it, or (not listed yet in this
    /// process) no newer than the main transcript. A subagent written after its main went quiet,
    /// or one a killed app never read, is looked at again.
    fn subagents_unchanged(&self, main: &Path, main_ms: i64) -> bool {
        let (Some(stem), Some(parent)) = (main.file_stem(), main.parent()) else { return true };
        if let Some(seen) = self.history_subagents.get(main) {
            return seen.unchanged();
        }
        // Not listed in this process: a folder newer than the main may hold something unread.
        match discover::dir_mtime(&parent.join(stem).join("subagents")) {
            None => true,
            Some(t) => {
                let ms = t.duration_since(std::time::UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
                ms <= main_ms
            }
        }
    }

    /// Drops the read positions of files that are neither in the history's new listing nor
    /// followed (a main transcript's subagents go with it), so `files` does not grow forever.
    fn prune_files(&mut self, listed: &[(PathBuf, i64)]) {
        let mut keep: std::collections::HashSet<&Path> = listed.iter().map(|(p, _)| p.as_path()).collect();
        keep.extend(self.mains.values().filter_map(|m| m.path.as_deref()));
        self.history_subagents.retain(|k, _| keep.contains(k.as_path()));
        let before = self.files.len();
        self.files.retain(|k, _| keep.contains(owner_main(Path::new(k)).as_path()));
        if self.files.len() != before {
            self.pruned = true;
        }
    }

    /// Reads what is new in one transcript and stores it. `link`: the followed session it
    /// belongs to; `None` for the history, which keeps whatever session the file was stored
    /// with. `project`: a subagent's (its main transcript's).
    fn file(&mut self, link: Option<&Link>, sid: &str, agent: Option<String>, path: &Path, project: Option<String>) -> FileRead {
        let key = path.to_string_lossy().into_owned();
        if link.is_none() {
            self.io.history_checks += 1;
        }
        let Ok((size, mtime)) = tail::stat_meta(path) else { return FileRead::default() };
        let cur = match (self.files.get(&key), link) {
            (Some(c), _) => c.clone(),
            // The history's first listing loaded every stored position (until some were dropped).
            (None, None) if !self.pruned => ClaudeFile::default(),
            (None, _) => {
                let k = key.clone();
                self.index.call_blocking(move |db| db.claude_file(&k)).ok().flatten().unwrap_or_default()
            }
        };
        let session = match link {
            Some(l) => Some(l.csm_session.clone()),
            None => cur.csm_session.clone(),
        };
        if cur.size == size && cur.mtime_ms == mtime && cur.csm_session == session && !cur.path.is_empty() {
            self.files.insert(key, cur);
            return FileRead::default();
        }
        // Changed: only now is the file opened (its head says whether it was rewritten).
        let Ok(head) = tail::head(path) else { return FileRead::default() };
        self.io.heads += 1;
        // Read from history before a CSM session followed it: its rows take the session now.
        let claim = link.is_some() && !cur.path.is_empty() && cur.csm_session.is_none();
        let reset = cur.offset > 0 && tail::was_rewritten(size, &head, cur.offset, &cur.head);
        let (offset, lines, bad, unknown) = if reset { (0, 0, 0, 0) } else { (cur.offset, cur.lines, cur.bad_lines, cur.unknown_lines) };
        let mut batch = Batch::after(lines);
        let pass = match tail::read_lines(path, offset, BUDGET, |l| batch.push(l)) {
            Ok(p) => p,
            Err(e) => {
                log::debug!("usage: could not read {key}: {e}");
                return FileRead::default();
            }
        };
        let folder = link.map_or("", |l| l.folder.as_str());
        // A transcript without a `cwd`: the project directory's name stands in.
        let dir_name = || path.parent().and_then(Path::file_name).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let project = project
            .or_else(|| if reset { None } else { cur.project.clone() })
            .or_else(|| batch.cwd.as_deref().map(|c| project_name(c, folder)))
            .or_else(|| (!folder.is_empty()).then(|| project_name(folder, "")))
            .or_else(|| link.is_none().then(dir_name).filter(|d| !d.is_empty()));
        let requests: Vec<UsageRequest> = batch
            .requests
            .iter()
            .map(|r| UsageRequest {
                id: r.id.clone(),
                claude_sid: sid.to_owned(),
                agent_id: agent.clone().or_else(|| r.agent_id.clone()),
                ts_ms: r.ts_ms,
                model: r.model.clone(),
                price_key: None,
                fast: r.fast,
                tokens: r.tokens,
                cost_usd: None,
            })
            .collect();
        let compactions: Vec<(u64, Compaction)> = batch
            .compactions
            .iter()
            .map(|(n, c)| {
                (
                    *n,
                    Compaction {
                        ts_ms: c.ts_ms,
                        agent_id: agent.clone().or_else(|| c.agent_id.clone()),
                        trigger: c.trigger.clone(),
                        pre_tokens: c.pre_tokens,
                        post_tokens: c.post_tokens,
                    },
                )
            })
            .collect();
        // Remote Control is the conversation's: only its main transcript says.
        if agent.is_none()
            && let Some(link) = link
            && let Some(mark) = batch.remote_control.take()
        {
            self.publish_remote(link, mark);
        }
        let file = ClaudeFile {
            path: key.clone(),
            claude_sid: sid.to_owned(),
            agent_id: agent,
            csm_session: session,
            project,
            // Mid-way through a big file the size seen is not done yet: the next pass reads on.
            size: if pass.more { 0 } else { size },
            mtime_ms: mtime,
            offset: pass.end,
            head,
            lines: batch.lines + pass.oversized,
            bad_lines: bad + batch.bad_lines + pass.oversized,
            unknown_lines: unknown + batch.unknown_lines,
        };
        self.files.insert(key, file.clone());
        let ingest = ClaudeIngest { file, reset, claim, requests, compactions };
        let table = self.table.clone();
        self.index.call(
            move |db| db.claude_ingest(&ingest, &|r| price_of(&table, r)),
            |r| {
                if let Err(e) = r {
                    log::warn!("usage: could not store usage: {e}");
                }
            },
        );
        FileRead { more: pass.more, read: true }
    }
}

/// What [`Tailer::file`] did.
#[derive(Debug, Clone, Copy, Default)]
struct FileRead {
    /// The file has more to read straight away (the byte budget ran out).
    more: bool,
    /// It was read (it changed, or changed hands).
    read: bool,
}

impl Drop for UsageTail {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
    }
}

/// Copies the reader's subagent reports and Remote Control lines into the state when they
/// changed (marks it dirty so a snapshot follows). Never waits: a busy lock is tried again on
/// the next tick.
fn take_subagents(state: &mut State) {
    let Some(u) = state.rt.usage.as_mut() else { return };
    let Ok(sh) = u.subagents.try_lock() else { return };
    if sh.generation == u.seen_gen {
        return;
    }
    u.seen_gen = sh.generation;
    let map: HashMap<String, Arc<SubagentsReport>> = sh.map.iter().map(|(k, v)| (k.clone(), Arc::new(v.clone()))).collect();
    let remote = sh.remote.clone();
    let records = sh.records.clone();
    let context = sh.context.clone();
    let transcripts = sh.transcripts.clone();
    let written = sh.written.clone();
    drop(sh);
    state.rt.subagents = map;
    state.rt.live_context = context;
    adopt_conversations(state, &transcripts);
    state.rt.claude_transcripts = transcripts;
    state.rt.claude_written = written;
    apply_remote_control(state, &remote, &records);
    state.rt.dirty = true;
}

/// A followed session whose transcript is now another conversation (the tail adopted the one a
/// `/clear` started) stores that id, so its fill, cost, replies and a later resume follow it.
pub(crate) fn adopt_conversations(state: &mut State, transcripts: &HashMap<String, PathBuf>) {
    let mut changed = false;
    for (id, path) in transcripts {
        let Some(cid) = path.file_stem().and_then(|s| s.to_str()).filter(|c| discover::is_safe_session_id(c)) else { continue };
        let Some(s) = state.app.sessions.iter_mut().find(|s| &s.id == id) else { continue };
        if s.claude_session_id.is_some() && s.claude_session_id.as_deref() != Some(cid) {
            log::info!("usage: session {id} moved to Claude conversation {cid} (a /clear)");
            s.claude_session_id = Some(cid.to_owned());
            changed = true;
        }
    }
    if changed {
        state.persist();
    }
}

/// The newest sessions-file record of each conversation under `roots`' `sessions/` folders.
/// Reads only `*.json` files of at most [`csm_core::remote_control::MAX_SESSION_FILE`] bytes,
/// and at most [`SESSIONS_MAX_ENTRIES`] entries / [`SESSIONS_MAX_FILES`] files per folder; anything
/// unreadable or malformed is skipped. A file whose size and time are those `known` holds is not
/// read again (what it said is taken from there); `known` keeps only the files seen now.
fn read_session_records(
    roots: &[PathBuf],
    known: &mut HashMap<PathBuf, (SessionStamp, Option<csm_core::remote_control::SessionRecord>)>,
    reads: &mut u64,
) -> HashMap<String, csm_core::remote_control::SessionRecord> {
    use std::io::Read;
    let mut out: HashMap<String, csm_core::remote_control::SessionRecord> = HashMap::new();
    let mut seen: HashMap<PathBuf, (SessionStamp, Option<csm_core::remote_control::SessionRecord>)> = HashMap::new();
    let cap = csm_core::remote_control::MAX_SESSION_FILE as u64;
    for root in roots {
        let Ok(rd) = std::fs::read_dir(root.join("sessions")) else { continue };
        let mut read = 0;
        for entry in rd.take(SESSIONS_MAX_ENTRIES).filter_map(Result::ok) {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if read >= SESSIONS_MAX_FILES {
                break;
            }
            read += 1;
            let Ok(meta) = std::fs::metadata(&path) else { continue };
            let stamp = (meta.len(), meta.modified().ok());
            let rec = match known.remove(&path) {
                Some((s, rec)) if s == stamp && stamp.1.is_some() => rec,
                _ => {
                    *reads += 1;
                    let mut text = String::new();
                    let Ok(f) = std::fs::File::open(&path) else { continue };
                    // One byte past the cap tells the parser the file is too big.
                    if f.take(cap + 1).read_to_string(&mut text).is_err() {
                        continue;
                    }
                    csm_core::remote_control::parse_session_file(&text)
                }
            };
            seen.insert(path, (stamp, rec.clone()));
            let Some(rec) = rec else { continue };
            if out.get(&rec.session_id).is_none_or(|old| old.started_ms < rec.started_ms) {
                out.insert(rec.session_id.clone(), rec);
            }
        }
    }
    *known = seen;
    out
}

/// The main transcript a transcript belongs to: itself, or for a subagent's
/// (`<dir>/<id>/subagents/**/agent-x.jsonl`) `<dir>/<id>.jsonl`.
fn owner_main(path: &Path) -> PathBuf {
    let sub = path.ancestors().skip(1).find(|a| a.file_name().is_some_and(|n| n == "subagents"));
    match sub.and_then(Path::parent) {
        Some(conv) => {
            let mut main = conv.as_os_str().to_owned();
            main.push(".jsonl");
            PathBuf::from(main)
        }
        None => path.to_path_buf(),
    }
}

/// How long after a full search that missed the next one waits: [`Tailer::full_every`], doubled
/// per miss in a row, at most [`FULL_SCAN_MAX_DOUBLINGS`] times.
fn full_scan_wait(base: Duration, misses: u32) -> Duration {
    base.saturating_mul(1 << misses.min(FULL_SCAN_MAX_DOUBLINGS))
}

/// Folds each session's Remote Control evidence into its runtime, for running processes only:
/// the transcript's last line, written since that process started
/// (`csm_core::remote_control::apply`), then Claude's own sessions file when a fresh one exists
/// (`csm_core::remote_control::resolve`: it decides on or off; a resumed conversation writes no
/// transcript line when it reconnects).
pub(crate) fn apply_remote_control(
    state: &mut State,
    marks: &HashMap<String, csm_core::remote_control::RemoteControlMark>,
    records: &HashMap<String, csm_core::remote_control::SessionRecord>,
) {
    let ids: Vec<String> = state.rt.sessions.keys().filter(|id| marks.contains_key(*id) || records.contains_key(*id)).cloned().collect();
    let now = crate::session::now_ms();
    let mut seen_on = Vec::new();
    for id in ids {
        let Some(rt) = state.rt.sessions.get_mut(&id) else { continue };
        if rt.phase != crate::session::Phase::Live {
            continue;
        }
        let from_transcript = match marks.get(&id) {
            Some(mark) => csm_core::remote_control::apply(rt.remote_control.clone(), mark, rt.started_ms),
            None => rt.remote_control.clone(),
        };
        let next = csm_core::remote_control::resolve(from_transcript, records.get(&id), rt.started_ms);
        if next != rt.remote_control {
            // Remembered for the next start (`ShellSession::remote_control_was_on`); an "off" is
            // judged later (`remember_remote_control`), once it is clear the process stayed up.
            if rt.rc_off.observe(rt.remote_control.is_some(), next.is_some(), now) == csm_core::remote_control::Remember::Set {
                seen_on.push(id.clone());
            }
            rt.remote_control = next;
            state.rt.dirty = true;
        }
    }
    let mut changed = false;
    for id in seen_on {
        // Seen on: decided, so the transcript is never read for it (`crate::rc_seed`).
        if let Some(s) = state.app.sessions.iter_mut().find(|s| s.id == id && !(s.remote_control_was_on && s.remote_control_seeded)) {
            s.remote_control_was_on = true;
            s.remote_control_seeded = true;
            changed = true;
        }
    }
    if changed {
        state.persist();
    }
}

/// The tick's half of [`apply_remote_control`]: a session whose Remote Control went off while its
/// process kept running, and stayed off ([`csm_core::remote_control::FORGET_AFTER_MS`]), was
/// turned off by the person, so it is not turned back on at its next start. A process that ended
/// in the meantime keeps the flag (Remote Control ends with the process, not by choice).
pub(crate) fn remember_remote_control(state: &mut State, now_ms: i64) {
    let after = i64::try_from(state.options.remote_control_forget_after.as_millis()).unwrap_or(i64::MAX);
    let mut forget = Vec::new();
    for (id, rt) in &mut state.rt.sessions {
        let alive = rt.phase == crate::session::Phase::Live;
        if rt.rc_off.pending() && rt.rc_off.poll(alive, now_ms, after) == csm_core::remote_control::Remember::Forget {
            forget.push(id.clone());
        }
    }
    let mut changed = false;
    for id in forget {
        if let Some(s) = state.app.sessions.iter_mut().find(|s| s.id == id && (s.remote_control_was_on || !s.remote_control_seeded)) {
            s.remote_control_seeded = true;
            log::info!("remote control: turned off in session {id} while it ran; it is not turned back on at its next start");
            s.remote_control_was_on = false;
            changed = true;
        }
    }
    if changed {
        state.persist();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use csm_index::IndexOptions;

    fn line(cwd: &str) -> String {
        serde_json::json!({"type": "user", "cwd": cwd, "message": {"role": "user", "content": "x"}}).to_string() + "\n"
    }

    fn tailer(root: &Path) -> Tailer {
        let index = Index::start(IndexOptions::memory()).unwrap();
        Tailer::new(index, Arc::new(PriceTable::embedded()), vec![root.to_path_buf()], Duration::ZERO, Arc::new(Mutex::new(Shared::default())))
    }

    /// `<root>/projects/C--work-<f>/<sid>.jsonl` with two subagents (one in a workflow run).
    fn conversation(root: &Path, f: &str, sid: &str) -> PathBuf {
        let dir = root.join("projects").join(format!("C--work-{f}"));
        let subs = dir.join(sid).join("subagents");
        let run = subs.join("workflows").join("wf_1");
        std::fs::create_dir_all(&run).unwrap();
        let main = dir.join(format!("{sid}.jsonl"));
        std::fs::write(&main, line(&format!(r"C:\work\{f}"))).unwrap();
        std::fs::write(subs.join("agent-a1.jsonl"), line(&format!(r"C:\work\{f}"))).unwrap();
        std::fs::write(subs.join("agent-a1.meta.json"), r#"{"description":"Explore"}"#).unwrap();
        std::fs::write(run.join("agent-w1.jsonl"), line(&format!(r"C:\work\{f}"))).unwrap();
        std::fs::write(run.join("agent-w1.meta.json"), r#"{"description":"Step"}"#).unwrap();
        std::fs::write(run.join("journal.jsonl"), "{\"type\":\"started\",\"agentId\":\"w1\",\"label\":\"L\"}\n").unwrap();
        main
    }

    fn link(session: &str, f: &str, sid: Option<&str>, sole: bool) -> Link {
        Link { csm_session: session.into(), claude_sid: sid.map(str::to_owned), folder: format!(r"C:\work\{f}"), sole, started_ms: 0 }
    }

    fn sessions_files(root: &Path, n: usize) {
        let dir = root.join("sessions");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..n {
            std::fs::write(dir.join(format!("{i}.json")), "{}").unwrap();
        }
    }

    /// A pass over unchanged files reads nothing again, with two followed sessions (each link's
    /// report used to forget the other's subagent files) and with the add-on off or on.
    #[test]
    fn a_second_pass_over_unchanged_files_reads_nothing() {
        for usage in [false, true] {
            let root = tempfile::tempdir().unwrap();
            conversation(root.path(), "a", "aaaa-1");
            conversation(root.path(), "b", "bbbb-2");
            sessions_files(root.path(), 20);
            let mut t = tailer(root.path());
            t.cache.settle = Duration::ZERO;
            let links = [link("s1", "a", Some("aaaa-1"), false), link("s2", "b", Some("bbbb-2"), false)];
            let mode = Mode { usage, history: false };
            t.step(&links, mode, Duration::ZERO);
            let (io1, reads1, walks1) = (t.io, t.cache.reads(), t.cache.walks());
            assert!(reads1 >= 4 && io1.session_reads == 20, "the first pass reads everything: {io1:?} {reads1}");
            t.step(&links, mode, Duration::ZERO);
            let (io2, reads2, walks2) = (t.io, t.cache.reads(), t.cache.walks());
            eprintln!(
                "usage={usage}: first pass {io1:?} meta/journal reads {reads1} walks {walks1}; second pass {io2:?} meta/journal reads {reads2} walks {walks2}"
            );
            assert_eq!(reads2, reads1, "meta files and journals are not read again (usage={usage})");
            assert_eq!(io2.heads, io1.heads, "no transcript head is read again (usage={usage})");
            assert_eq!(walks2, walks1, "the subagent folders are not listed again (usage={usage})");
            assert_eq!(io2.session_reads, io1.session_reads, "unchanged sessions files are not read again (usage={usage})");
            // The reports are still there, and a change is still seen.
            assert_eq!(t.shared.lock().unwrap().map.len(), 2);
            let subs = root.path().join("projects").join("C--work-a").join("aaaa-1").join("subagents");
            // A new mtime needs time to pass: the same tick would look unchanged.
            std::thread::sleep(Duration::from_millis(20));
            std::fs::write(subs.join("agent-a1.meta.json"), r#"{"description":"Explore","finished":true}"#).unwrap();
            std::fs::write(subs.join("agent-a2.jsonl"), line(r"C:\work\a")).unwrap();
            t.step(&links, mode, Duration::ZERO);
            assert_eq!(t.cache.reads(), reads2 + 1, "the changed meta file is read again");
            let sh = t.shared.lock().unwrap();
            assert_eq!(sh.map.get("s1").map(|r| r.total()), Some(3), "the new subagent is found");
            drop(sh);
            if usage {
                assert_eq!(io2.agent_queries, io1.agent_queries, "no new subagent bytes: the index is not asked again");
                assert_eq!(t.io.agent_queries, io2.agent_queries + 1, "a new subagent: asked again");
            }
        }
    }

    /// The `/clear` check lists the folder but opens a transcript for its `cwd` once.
    #[test]
    fn the_clear_check_reads_each_transcripts_cwd_once() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("projects").join("C--work-a");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..5 {
            std::fs::write(dir.join(format!("old{i}-0.jsonl")), line(r"C:\work\a")).unwrap();
            std::thread::sleep(Duration::from_millis(15));
        }
        conversation(root.path(), "a", "aaaa-1");
        let mut t = tailer(root.path());
        let links = [link("s1", "a", Some("aaaa-1"), true)];
        let mode = Mode::default();
        let mut per_check = Vec::new();
        for _ in 0..4 {
            let before = t.io.cwd_reads;
            if let Some(m) = t.mains.get_mut("s1") {
                m.newer_at = None; // the check is due (every NEWER_CHECK)
            }
            t.step(&links, mode, Duration::ZERO);
            per_check.push(t.io.cwd_reads - before);
        }
        eprintln!("cwd reads per /clear check: {per_check:?}");
        // The first pass finds the transcript, the first check reads the folder's once; later ones none.
        assert!(per_check.iter().skip(2).all(|n| *n == 0), "{per_check:?}");
        // A new conversation in the folder (a `/clear`) is still adopted.
        std::thread::sleep(Duration::from_millis(15));
        std::fs::write(dir.join("cccc-3.jsonl"), line(r"C:\work\a")).unwrap();
        if let Some(m) = t.mains.get_mut("s1") {
            m.newer_at = None;
        }
        t.step(&links, mode, Duration::ZERO);
        assert_eq!(t.shared.lock().unwrap().transcripts.get("s1"), Some(&dir.join("cccc-3.jsonl")));
    }

    /// A conversation whose transcript is nowhere searches every project folder less and less often.
    #[test]
    fn a_missing_transcript_backs_off_the_full_search() {
        let root = tempfile::tempdir().unwrap();
        conversation(root.path(), "a", "aaaa-1");
        let mut t = tailer(root.path());
        t.full_every = Duration::from_secs(10);
        let links = [link("s1", "a", Some("zzzz-9"), false)];
        for _ in 0..8 {
            t.step(&links, Mode::default(), Duration::ZERO);
            // Time passes: one base interval (and the short retry) per round.
            if let Some(m) = t.mains.get_mut("s1") {
                m.at = Instant::now().checked_sub(MISSING_RETRY).unwrap_or(m.at);
                m.full_at = m.full_at.and_then(|f| f.checked_sub(Duration::from_secs(10)));
            }
        }
        eprintln!("full searches in 8 rounds of one base interval: {}", t.io.full_scans);
        assert!(t.io.full_scans <= 4, "{}", t.io.full_scans);
        assert!(t.io.full_scans >= 2, "it still looks: {}", t.io.full_scans);
    }

    fn sessions_in(folders: &[&str], n: usize) -> Vec<csm_core::models::ShellSession> {
        (0..n)
            .map(|i| {
                let mut s = csm_core::models::ShellSession {
                    id: format!("s{i}"),
                    working_folder: folders[i % folders.len()].to_owned(),
                    ..Default::default()
                };
                s.command = match i % 4 {
                    0 | 1 => "claude".into(),
                    2 => "claude --resume abc".into(),
                    _ => "pwsh".into(),
                };
                if i % 7 == 0 {
                    s.kind = csm_core::models::SessionKind::Ssh;
                }
                s
            })
            .collect()
    }

    /// Counting the folders once answers as asking each pair did.
    #[test]
    fn sole_in_folder_from_counts_matches_the_pairwise_answer() {
        let folders = [r"C:\work\a", "c:/work/a/", r"C:\work\b", "", "  ", "/", r"\", "/home/x", "/home/x/", "/Home/X"];
        for n in [1, 2, 3, 5, 9, 40] {
            let sessions = sessions_in(&folders, n);
            let counts = claude_folders(&sessions);
            for s in &sessions {
                assert_eq!(sole_in(&counts, s), sole_claude_in_folder(&sessions, s), "{n} sessions, {:?} in {:?}", s.command, s.working_folder);
            }
        }
    }

    /// `cargo test -p csm-engine --release --lib sole_in_folder_bench -- --ignored --nocapture`
    #[test]
    #[ignore = "timing, release mode"]
    fn sole_in_folder_bench() {
        let folders: Vec<String> = (0..50).map(|i| format!(r"C:\work\project{i}")).collect();
        let refs: Vec<&str> = folders.iter().map(String::as_str).collect();
        let sessions = sessions_in(&refs, 2000);
        let t = Instant::now();
        let pairwise = sessions.iter().filter(|s| sole_claude_in_folder(&sessions, s)).count();
        let before = t.elapsed();
        let t = Instant::now();
        let counts = claude_folders(&sessions);
        let counted = sessions.iter().filter(|s| sole_in(&counts, s)).count();
        let after = t.elapsed();
        assert_eq!(pairwise, counted);
        eprintln!("2000 sessions: pairwise {before:?}, counted {after:?}");
    }

    /// The history pass skips transcripts whose listed time is the one already read, and forgets
    /// the positions of files no longer listed.
    #[test]
    fn the_history_pass_skips_unchanged_transcripts() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..10 {
            conversation(root.path(), &format!("h{i}"), &format!("hhhh-{i}"));
        }
        let mut t = tailer(root.path());
        t.history_quiet = Duration::ZERO;
        let mode = Mode { usage: true, history: true };
        while t.step(&[], mode, Duration::ZERO) {}
        let first = t.io.history_checks;
        assert!(first >= 10, "{first}");
        t.files.insert("gone".into(), ClaudeFile { path: "gone".into(), ..ClaudeFile::default() });
        // Listed again (as every HISTORY_POLLS polls).
        std::thread::sleep(Duration::from_millis(5));
        t.history_at = t.history_at.and_then(|h| h.checked_sub(t.history_every));
        while t.step(&[], mode, Duration::ZERO) {}
        eprintln!("history checks: first round {first}, second round {}", t.io.history_checks - first);
        assert_eq!(t.io.history_checks, first, "nothing changed: no transcript is looked at again");
        assert!(!t.files.contains_key("gone"), "positions of unlisted files are dropped");
        // A change is still read.
        let main = root.path().join("projects").join("C--work-h3").join("hhhh-3.jsonl");
        std::thread::sleep(Duration::from_millis(20));
        std::fs::OpenOptions::new()
            .append(true)
            .open(&main)
            .and_then(|mut f| std::io::Write::write_all(&mut f, line(r"C:\work\h3").as_bytes()))
            .unwrap();
        std::thread::sleep(Duration::from_millis(5));
        t.history_at = t.history_at.and_then(|h| h.checked_sub(t.history_every));
        while t.step(&[], mode, Duration::ZERO) {}
        assert!(t.io.history_checks > first);
        let size = std::fs::metadata(&main).unwrap().len();
        assert_eq!(t.files.get(&main.to_string_lossy().into_owned()).map(|f| f.offset), Some(size));
    }

    /// A quiet, unchanged main transcript is still skipped, but not while its subagents folder
    /// has something new: a subagent written after the main went quiet, or one an app killed
    /// mid-way never read (no listing of that folder in this process, folder newer than main).
    #[test]
    fn the_history_pass_reads_new_subagents_of_a_quiet_main() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..3 {
            conversation(root.path(), &format!("q{i}"), &format!("qqqq-{i}"));
        }
        let mut t = tailer(root.path());
        t.history_quiet = Duration::ZERO;
        let mode = Mode { usage: true, history: true };
        let round = |t: &mut Tailer| {
            std::thread::sleep(Duration::from_millis(5));
            t.history_at = t.history_at.and_then(|h| h.checked_sub(t.history_every));
            while t.step(&[], mode, Duration::ZERO) {}
        };
        while t.step(&[], mode, Duration::ZERO) {}
        round(&mut t);
        let (checks, walks) = (t.io.history_checks, t.io.walks);
        round(&mut t);
        assert_eq!((t.io.history_checks, t.io.walks), (checks, walks), "nothing new: skipped");
        let subs = root.path().join("projects").join("C--work-q1").join("qqqq-1").join("subagents");
        let read = |t: &Tailer, p: &Path| t.files.get(&p.to_string_lossy().into_owned()).map(|f| f.offset);
        // Written after the main went quiet.
        std::thread::sleep(Duration::from_millis(20));
        let late = subs.join("agent-late.jsonl");
        std::fs::write(&late, line(r"C:\work\q1")).unwrap();
        round(&mut t);
        assert_eq!(read(&t, &late), Some(std::fs::metadata(&late).unwrap().len()), "the late subagent is read");
        assert_eq!(t.io.walks, walks + 1, "only that main's folder is listed again");
        // A restart (nothing listed in this process) after a kill before a subagent was read.
        std::thread::sleep(Duration::from_millis(20));
        let missed = subs.join("agent-missed.jsonl");
        std::fs::write(&missed, line(r"C:\work\q1")).unwrap();
        t.history_subagents.clear();
        round(&mut t);
        assert_eq!(read(&t, &missed), Some(std::fs::metadata(&missed).unwrap().len()), "the missed subagent is read");
    }

    /// A quiet main's subagents can change below the top folder (a workflow run's folder, which
    /// alone gets the new file's time) or by a subagent transcript growing (which changes no
    /// folder): both are read, and a round with nothing new still skips the main.
    #[test]
    fn the_history_pass_sees_nested_and_appended_subagents_of_a_quiet_main() {
        let root = tempfile::tempdir().unwrap();
        conversation(root.path(), "n", "nnnn-0");
        let mut t = tailer(root.path());
        t.history_quiet = Duration::ZERO;
        let mode = Mode { usage: true, history: true };
        let round = |t: &mut Tailer| {
            std::thread::sleep(Duration::from_millis(5));
            t.history_at = t.history_at.and_then(|h| h.checked_sub(t.history_every));
            while t.step(&[], mode, Duration::ZERO) {}
        };
        while t.step(&[], mode, Duration::ZERO) {}
        round(&mut t);
        let walks = t.io.walks;
        round(&mut t);
        assert_eq!(t.io.walks, walks, "nothing new: skipped");
        let subs = root.path().join("projects").join("C--work-n").join("nnnn-0").join("subagents");
        let read = |t: &Tailer, p: &Path| t.files.get(&p.to_string_lossy().into_owned()).map(|f| f.offset);
        let size = |p: &Path| std::fs::metadata(p).unwrap().len();
        // A new subagent in the workflow run's folder.
        std::thread::sleep(Duration::from_millis(20));
        let nested = subs.join("workflows").join("wf_1").join("agent-w2.jsonl");
        std::fs::write(&nested, line(r"C:\work\n")).unwrap();
        round(&mut t);
        assert_eq!(read(&t, &nested), Some(size(&nested)), "the nested subagent is read");
        assert_eq!(t.io.walks, walks + 1);
        // A known subagent that grew.
        std::thread::sleep(Duration::from_millis(20));
        let grown = subs.join("agent-a1.jsonl");
        std::fs::OpenOptions::new()
            .append(true)
            .open(&grown)
            .and_then(|mut f| std::io::Write::write_all(&mut f, line(r"C:\work\n").as_bytes()))
            .unwrap();
        round(&mut t);
        assert_eq!(read(&t, &grown), Some(size(&grown)), "the appended lines are read");
        assert_eq!(t.io.walks, walks + 2);
        round(&mut t);
        assert_eq!(t.io.walks, walks + 2, "and then skipped again");
    }
}
