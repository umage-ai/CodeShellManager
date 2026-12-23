//! What the screens draw: a plain-data [`UiModel`], one immutable snapshot per frame.
//!
//! The UI never mutates it. Every change is a tool call (`engine.submit(Caller::Ui, id, params)`);
//! the backend answers with a new snapshot. Today the demo backend builds it; with the real
//! engine it is a mapping of `engine.view()` (see `backend.rs` for exactly what to map).
//!
//! Types here also serialise as tool params (`layout_set` sends a [`Layout`]), so their serde
//! shape is the wire shape: snake_case, ids as strings.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::i18n::{tf, tr};
use crate::theme::ThemeKind;

pub type SessionId = String;
pub type GroupId = String;

/// The one status vocabulary: the same glyph and word in the sidebar, the pane header, the
/// palette and the inbox. OSC 7501 drives it when a program speaks it; the heuristic otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Launching, or queued in the restore loop.
    Starting,
    Working,
    /// Needs you: a tool approval.
    Approval,
    /// Needs you: a question.
    Question,
    /// Done, and not seen yet.
    Done,
    #[default]
    Idle,
    Asleep,
    Error,
}

impl Status {
    pub const ALL: [Status; 8] =
        [Status::Working, Status::Approval, Status::Question, Status::Done, Status::Idle, Status::Asleep, Status::Error, Status::Starting];

    pub fn id(self) -> &'static str {
        match self {
            Status::Starting => "starting",
            Status::Working => "working",
            Status::Approval => "approval",
            Status::Question => "question",
            Status::Done => "done",
            Status::Idle => "idle",
            Status::Asleep => "asleep",
            Status::Error => "error",
        }
    }

    /// The status word in English: what widget info and the demo's tool lists match, whatever
    /// language the window draws in.
    pub fn label(self) -> &'static str {
        match self {
            Status::Starting => "Starting",
            Status::Working => "Working",
            Status::Approval => "Needs you: approval",
            Status::Question => "Needs you: question",
            Status::Done => "Done, unseen",
            Status::Idle => "Idle",
            Status::Asleep => "Asleep",
            Status::Error => "Error",
        }
    }

    /// The status word as drawn (translated).
    pub fn title(self) -> &'static str {
        match self {
            Status::Starting => tr("status.starting"),
            Status::Working => tr("status.working"),
            Status::Approval => tr("status.approval"),
            Status::Question => tr("status.question"),
            Status::Done => tr("status.done_unseen"),
            Status::Idle => tr("status.idle"),
            Status::Asleep => tr("status.asleep"),
            Status::Error => tr("status.error"),
        }
    }

    pub fn from_id(s: &str) -> Option<Status> {
        Status::ALL.into_iter().find(|x| x.id() == s)
    }

    /// Approval or question: listed under "Needs you".
    pub fn needs_you(self) -> bool {
        matches!(self, Status::Approval | Status::Question)
    }

    /// Done or error, not yet looked at: listed under "Unseen".
    pub fn unseen(self) -> bool {
        matches!(self, Status::Done | Status::Error)
    }

    /// Has a running process (everything but asleep).
    pub fn is_live(self) -> bool {
        self != Status::Asleep
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    Local,
    Ssh,
    Wsl,
}

/// A session's accent: an index into the 12-colour palette (`csm_core::color`), drawn in the
/// theme's own shade, or an exact colour pushed by OSC 9001.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    Palette(u8),
    Rgb([u8; 3]),
}

impl Default for Accent {
    fn default() -> Self {
        Accent::Palette(7)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunState {
    #[default]
    NotRun,
    Running,
    Passed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RunView {
    pub id: String,
    pub label: String,
    pub command_line: String,
    pub is_default: bool,
    pub state: RunState,
    /// "running · 4 min", "failed · exit 1".
    pub detail: String,
    /// The last lines of output (ANSI-stripped). The real backend reads output through
    /// [`crate::Backend::run_output`] instead; this is the demo's.
    pub output: String,
    /// `process` (cmd /c, the login shell elsewhere) or `powershell`.
    pub mode: String,
    /// Opened in the browser once a local server listens there, or after the run exits 0
    /// (absolute http/https only).
    pub post_run_url: Option<String>,
    pub exit_code: Option<i32>,
    /// Whole seconds a running run has been going (None when not running or unknown).
    #[serde(default)]
    pub elapsed_secs: Option<u64>,
}

/// A button on a warning strip: runs a tool.
#[derive(Debug, Clone, PartialEq)]
pub struct WarningButton {
    pub label: String,
    pub tool: &'static str,
    pub params: serde_json::Value,
}

/// A standing warning under the title bar (a failing save, a read-only start, an import offer).
#[derive(Debug, Clone, PartialEq)]
pub struct WarningRow {
    pub id: String,
    pub text: String,
    pub action: Option<WarningButton>,
    pub dismiss: Option<WarningButton>,
}

/// One "Open with" entry as a session's menus show it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct OpenWithItem {
    pub entry_id: String,
    pub label: String,
    /// The program's file name, shown beside the label.
    pub program: String,
    /// The program's full path on this machine, whose icon the pane header shows. Empty when
    /// the session lives on another machine (a remote window): no icon, the `{ }` glyph.
    #[serde(default)]
    pub executable: String,
    /// The exact command it would run for this session (the tooltip), or why it can't.
    pub command: String,
    pub is_default: bool,
}

/// The title bar's update notice.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateBadge {
    /// The newer release (`2.1.0`).
    pub version: String,
    /// Its release page (`https://github.com/…/releases/tag/v2.1.0`).
    pub url: String,
}

/// One entry of the Open with list, as the editor shows it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct OpenWithEntryView {
    pub id: String,
    pub label: String,
    pub executable: String,
    pub program: String,
    pub local_args: Option<String>,
    pub wsl_args: Option<String>,
    pub ssh_args: Option<String>,
    pub is_default: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SessionView {
    pub id: SessionId,
    pub name: String,
    pub group: Option<GroupId>,
    pub kind: Kind,
    /// The command it runs (`claude`, `pwsh`, …).
    pub command: String,
    /// Shown folder: a path, `user@host:/path` or `Ubuntu · ~/src/x`.
    pub folder: String,
    pub branch: Option<String>,
    pub dirty: bool,
    pub ahead: u32,
    pub behind: u32,
    /// What the branch tracks (`origin/main`).
    pub upstream: Option<String>,
    /// Changed paths.
    pub changes: u32,
    /// The git header line (`main → origin/main · ↑2 · 3 changed · worktree of X`): the chip's
    /// tooltip and the Git tab's first line.
    pub git_summary: Option<String>,
    /// In a linked worktree: the main repo's name.
    pub worktree_of: Option<String>,
    /// The main checkout of the repository the folder is in (shared by its worktrees): the
    /// sidebar's repo header groups worktree sessions by it.
    pub repo_root: Option<String>,
    /// A git operation is running on this session's repository.
    pub git_busy: bool,
    pub status: Status,
    /// Working progress, 0–100, when the program reports one.
    pub progress: Option<u8>,
    /// Why it needs you / what happened ("Bash: dotnet test …").
    pub detail: String,
    /// When the status was entered (ms since the epoch).
    pub status_since_ms: Option<u64>,
    /// When it entered the inbox (needs you, or an unseen result): the inbox order.
    #[serde(default)]
    pub inbox_since_ms: Option<u64>,
    /// Its project (`csm_core::tasks::project_key`): the repository, else the group.
    #[serde(default)]
    pub project: String,
    /// The project's name.
    #[serde(default)]
    pub project_name: String,
    pub accent: Accent,
    /// The accent was pushed by the program (OSC 9001): "Reset accent colour" is offered.
    pub accent_overridden: bool,
    /// The repo session this worktree session belongs under.
    pub parent: Option<SessionId>,
    pub runs: Vec<RunView>,
    /// The Open with entries that apply to this session.
    pub open_with: Vec<OpenWithItem>,
    /// "2 h 14 min ago · resumes on restart".
    pub started: String,
    /// The process ended by itself. Shown as Idle with "Exited" as its word (and the code), so
    /// the status vocabulary keeps its seven states; the pane stays until closed or restarted.
    pub exited: bool,
    pub exit_code: Option<i32>,
    /// The process failed within seconds of starting: what happened and what to do (the pane's
    /// exit card). `None` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_note: Option<ExitNote>,
    /// The session's own terminal look (`session_look_set`); `None` follows the app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub look: Option<csm_core::look::Look>,
    /// When it was last the focused session (ms since the epoch): the Recent menu's order.
    pub last_used_ms: Option<i64>,
    /// The subagents Claude started in this session (read from its transcript folder); the Board
    /// lists them under the card.
    #[serde(skip)]
    pub subagents: Option<std::sync::Arc<csm_core::subagents::SubagentsReport>>,
    /// Claude Code Remote Control is on: the session can be continued from claude.ai or the
    /// Claude app. The sidebar row and the pane header show a quiet mark.
    #[serde(default)]
    pub remote_control: bool,
    /// Its claude.ai link while on, when known: clicking the mark opens it (`open_url`).
    #[serde(default)]
    pub remote_control_url: Option<String>,
    /// An SSH session that lost its connection and connects again by itself (`ssh.reconnect`):
    /// the row and the pane say "Reconnecting… (attempt n, next in 8 s)" and offer Reconnect now
    /// and Stop retrying. `None` otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconnect: Option<ReconnectNote>,
    /// Waiting for its turn to start (Claude launches are spaced by the launch stagger): when its
    /// process starts (ms since the epoch). The row and the pane count down "Starting in N s".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub starts_at_ms: Option<i64>,
}

/// A reconnecting session's attempt (`csm_engine::ReconnectView`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReconnectNote {
    /// The attempt that is coming, or running (1-based).
    pub attempt: u32,
    /// When it starts (ms since the epoch); `None` while it runs or while held.
    pub next_at_ms: Option<i64>,
    /// The add-on that opened the session holds the retries.
    pub held: bool,
}

impl ReconnectNote {
    /// "Reconnecting… (attempt 3, next in 8 s)" at `now_ms` (ms since the epoch).
    pub fn text(&self, now_ms: i64) -> String {
        let wait = self.next_at_ms.map(|t| u64::try_from(t.saturating_sub(now_ms)).unwrap_or(0));
        csm_core::reconnect::status_line(self.attempt, wait, self.held)
    }
}

/// The wall clock in ms since the epoch, for countdowns (a read of the clock, no I/O).
pub fn now_epoch_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX)).unwrap_or(0)
}

/// Why a session's process failed at once (`csm_core::exit_explain`, from the engine).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ExitNote {
    /// "ssh exited with code 255 right after it started."
    pub summary: String,
    /// What to do, when the cause is known.
    pub hint: Option<String>,
}

impl SessionView {
    pub fn default_run(&self) -> Option<&RunView> {
        self.runs.iter().find(|r| r.is_default).or(self.runs.first())
    }

    /// Waiting for its launch slot: seconds until it starts at `now_ms` (at least 1 while
    /// waiting), or `None` when it is not waiting.
    pub fn starts_in_s(&self, now_ms: i64) -> Option<u64> {
        let at = self.starts_at_ms?;
        let left = at.saturating_sub(now_ms);
        (left > 0).then(|| u64::try_from(left).unwrap_or(0).div_ceil(1000).max(1))
    }

    /// Waiting for its turn to start (its launch slot is known).
    pub fn is_waiting_to_start(&self) -> bool {
        self.starts_at_ms.is_some()
    }

    /// "Working · 40%" or the status label.
    pub fn status_text(&self) -> String {
        if let Some(r) = &self.reconnect {
            return r.text(now_epoch_ms());
        }
        if self.is_waiting_to_start() {
            return match self.starts_in_s(now_epoch_ms()) {
                Some(n) => tf("status.starting_in", &[&n.to_string()]),
                None => tr("status.starting").to_string(),
            };
        }
        match (self.status, self.progress) {
            (Status::Working, Some(p)) => tf("status.working_progress", &[&p.to_string()]),
            (Status::Idle, _) if self.exited => match self.exit_code {
                Some(c) => tf("status.exited_code", &[&c.to_string()]),
                None => tr("status.exited").to_string(),
            },
            (s, _) => s.title().to_string(),
        }
    }

    pub fn is_claude(&self) -> bool {
        self.command.split_whitespace().next().is_some_and(|c| c.eq_ignore_ascii_case("claude"))
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct GroupView {
    pub id: GroupId,
    pub name: String,
    /// Lives in its own OS window (`group_tear_off`).
    pub torn_off: bool,
    /// Folded in the headers view (`group_collapse`).
    pub collapsed: bool,
}

/// How groups appear in the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupMode {
    /// A strip of group tabs; one group at a time, the panes follow it. The default.
    #[default]
    Rail,
    /// Every group in one list, collapsible.
    Headers,
    /// No group UI.
    Flat,
}

/// What a layout belongs to: one group, or "all sessions" (the rail's All tab, flat view).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "kind", content = "id")]
pub enum Scope {
    #[default]
    All,
    Group(GroupId),
}

impl Scope {
    /// The key layouts are stored under (and the `group` param of `layout_set`).
    pub fn key(&self) -> String {
        match self {
            Scope::All => "all".into(),
            Scope::Group(g) => g.clone(),
        }
    }

    pub fn from_key(key: &str) -> Scope {
        if key == "all" { Scope::All } else { Scope::Group(key.to_string()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayoutMode {
    /// One pane; the sidebar is the switcher.
    Focus,
    /// Up to four sessions side by side, auto-tiled, in list order. The default.
    #[default]
    Side,
    /// Every live session as a grid of mini-terminals.
    Overview,
    /// Fixed presets.
    Grid,
    /// A split tree with draggable dividers, floating and torn-off panes.
    Free,
    /// The Board: live sessions as cards in status columns, beside the tasks.
    Board,
}

impl LayoutMode {
    pub const ALL: [LayoutMode; 6] = [LayoutMode::Focus, LayoutMode::Side, LayoutMode::Overview, LayoutMode::Board, LayoutMode::Grid, LayoutMode::Free];

    pub fn id(self) -> &'static str {
        match self {
            LayoutMode::Focus => "focus",
            LayoutMode::Side => "side",
            LayoutMode::Overview => "overview",
            LayoutMode::Grid => "grid",
            LayoutMode::Free => "free",
            LayoutMode::Board => "board",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LayoutMode::Focus => "Focus",
            LayoutMode::Side => "Side by side",
            LayoutMode::Overview => "Overview",
            LayoutMode::Grid => "Grid",
            LayoutMode::Free => "Free",
            LayoutMode::Board => "Board",
        }
    }

    /// The name as drawn (translated); [`Self::label`] stays the English identity.
    pub fn display(self) -> &'static str {
        match self {
            LayoutMode::Focus => tr("layout.focus"),
            LayoutMode::Side => tr("layout.side"),
            LayoutMode::Overview => tr("layout.overview"),
            LayoutMode::Grid => tr("layout.grid"),
            LayoutMode::Free => tr("layout.free"),
            LayoutMode::Board => tr("layout.board"),
        }
    }

    /// The icon name in the mock-up's set.
    pub fn icon(self) -> &'static str {
        self.id()
    }
}

/// Grid presets (1, 2, 4×1, 6×1, 2×2, 3×2, 6×2, 3×3) and a custom N×M.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct GridPreset {
    pub cols: u8,
    pub rows: u8,
}

impl GridPreset {
    /// The engine's presets ([`csm_core::models::GRID_PRESETS`]), in menu order.
    pub const PRESETS: [GridPreset; csm_core::models::GRID_PRESETS.len()] = {
        let src = csm_core::models::GRID_PRESETS;
        let mut out = [GridPreset { cols: 1, rows: 1 }; csm_core::models::GRID_PRESETS.len()];
        let mut i = 0;
        while i < src.len() {
            out[i] = GridPreset { cols: src[i].0, rows: src[i].1 };
            i += 1;
        }
        out
    };

    pub fn new(cols: u8, rows: u8) -> GridPreset {
        GridPreset { cols: cols.clamp(1, 6), rows: rows.clamp(1, 6) }
    }

    pub fn cells(self) -> usize {
        usize::from(self.cols.max(1)) * usize::from(self.rows.max(1))
    }

    /// "1", "2", "4×1", "2×2", …: a bare number only for one or two side by side ("4" would
    /// read as four cells).
    pub fn label(self) -> String {
        match (self.cols, self.rows) {
            (c @ 1..=2, 1) => c.to_string(),
            (c, r) => format!("{c}×{r}"),
        }
    }

    pub fn is_preset(self) -> bool {
        GridPreset::PRESETS.contains(&self)
    }
}

impl Default for GridPreset {
    fn default() -> Self {
        GridPreset { cols: 2, rows: 2 }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitDir {
    /// Children side by side (vertical dividers).
    Row,
    /// Children stacked (horizontal dividers).
    Col,
}

/// Free mode's split tree. Ratios are fractions of the parent that sum to 1.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SplitNode {
    Leaf { session: SessionId },
    Split { dir: SplitDir, ratios: Vec<f32>, children: Vec<SplitNode> },
}

impl SplitNode {
    pub fn leaf(id: &str) -> SplitNode {
        SplitNode::Leaf { session: id.to_string() }
    }

    /// Every session in the tree, in order.
    pub fn sessions(&self) -> Vec<SessionId> {
        match self {
            SplitNode::Leaf { session } => vec![session.clone()],
            SplitNode::Split { children, .. } => children.iter().flat_map(SplitNode::sessions).collect(),
        }
    }

    pub fn contains(&self, id: &str) -> bool {
        match self {
            SplitNode::Leaf { session } => session == id,
            SplitNode::Split { children, .. } => children.iter().any(|c| c.contains(id)),
        }
    }

    /// The tree without `id`; a split left with one child collapses into it.
    pub fn without(&self, id: &str) -> Option<SplitNode> {
        match self {
            SplitNode::Leaf { session } => (session != id).then(|| self.clone()),
            SplitNode::Split { dir, ratios, children } => {
                let mut kept = Vec::new();
                let mut kept_ratios = Vec::new();
                for (i, c) in children.iter().enumerate() {
                    if let Some(c) = c.without(id) {
                        kept.push(c);
                        kept_ratios.push(ratios.get(i).copied().unwrap_or(0.0).max(0.0));
                    }
                }
                match kept.len() {
                    0 => None,
                    1 => kept.pop(),
                    _ => {
                        let sum: f32 = kept_ratios.iter().sum();
                        let n = kept_ratios.len() as f32;
                        let ratios = kept_ratios.iter().map(|r| if sum > 0.0 { r / sum } else { 1.0 / n }).collect();
                        Some(SplitNode::Split { dir: *dir, ratios, children: kept })
                    }
                }
            }
        }
    }

    /// Puts `id` beside the whole tree (a docked float lands on the right).
    pub fn with_added(self, id: &str, dir: SplitDir) -> SplitNode {
        SplitNode::Split { dir, ratios: vec![0.64, 0.36], children: vec![self, SplitNode::leaf(id)] }
    }

    /// Splits the leaf `target`, putting `id` before or after it.
    pub fn split_leaf(&self, target: &str, id: &str, dir: SplitDir, after: bool) -> SplitNode {
        match self {
            SplitNode::Leaf { session } if session == target => {
                let mut children = vec![self.clone(), SplitNode::leaf(id)];
                if !after {
                    children.reverse();
                }
                SplitNode::Split { dir, ratios: vec![0.5, 0.5], children }
            }
            SplitNode::Leaf { .. } => self.clone(),
            SplitNode::Split { dir: d, ratios, children } => SplitNode::Split {
                dir: *d,
                ratios: ratios.clone(),
                children: children.iter().map(|c| c.split_leaf(target, id, dir, after)).collect(),
            },
        }
    }

    /// Even tiling of `ids` in a row.
    pub fn row(ids: &[SessionId]) -> Option<SplitNode> {
        match ids.len() {
            0 => None,
            1 => ids.first().map(|i| SplitNode::leaf(i)),
            n => Some(SplitNode::Split {
                dir: SplitDir::Row,
                ratios: vec![1.0 / n as f32; n],
                children: ids.iter().map(|i| SplitNode::leaf(i)).collect(),
            }),
        }
    }

    /// Even tiling of `ids` in list order: one row for up to three, else rows of ⌈√n⌉ (so a
    /// fresh Free layout has dividers both ways).
    pub fn tiled(ids: &[SessionId]) -> Option<SplitNode> {
        if ids.len() <= 3 {
            return SplitNode::row(ids);
        }
        let cols = (ids.len() as f32).sqrt().ceil().max(1.0) as usize;
        let rows: Vec<SplitNode> = ids.chunks(cols).filter_map(SplitNode::row).collect();
        let n = rows.len();
        Some(SplitNode::Split { dir: SplitDir::Col, ratios: vec![1.0 / n as f32; n], children: rows })
    }

    /// Free mode's tree as it is drawn: leaves of sessions not in `shown` (asleep, minimized,
    /// floating, in their own window, gone) are left out, and each session of `shown` the tree
    /// lacks joins it at the end, in list order. No tree yet: `shown` tiled in list order. So
    /// every pane is on the canvas, and the arrangement around it is kept.
    pub fn fitted(tree: Option<&SplitNode>, shown: &[SessionId]) -> Option<SplitNode> {
        let Some(mut t) = tree.cloned() else { return SplitNode::tiled(shown) };
        for id in t.sessions() {
            if !shown.contains(&id) {
                match t.without(&id) {
                    Some(rest) => t = rest,
                    None => return SplitNode::tiled(shown),
                }
            }
        }
        for id in shown {
            if t.contains(id) {
                continue;
            }
            t = match t {
                SplitNode::Split { dir, ratios, mut children } => {
                    let n = children.len() as f32;
                    let total: f32 = ratios.iter().sum::<f32>().max(f32::EPSILON);
                    let mut ratios: Vec<f32> = ratios.iter().map(|r| r / total * n / (n + 1.0)).collect();
                    ratios.push(1.0 / (n + 1.0));
                    children.push(SplitNode::leaf(id));
                    SplitNode::Split { dir, ratios, children }
                }
                leaf => SplitNode::Split { dir: SplitDir::Row, ratios: vec![0.5, 0.5], children: vec![leaf, SplitNode::leaf(id)] },
            };
        }
        Some(t)
    }

    /// The tree with the leaves of `a` and `b` trading places (sizes stay where they are).
    pub fn swapped(&self, a: &str, b: &str) -> SplitNode {
        match self {
            SplitNode::Leaf { session } if session == a => SplitNode::leaf(b),
            SplitNode::Leaf { session } if session == b => SplitNode::leaf(a),
            SplitNode::Leaf { .. } => self.clone(),
            SplitNode::Split { dir, ratios, children } => {
                SplitNode::Split { dir: *dir, ratios: ratios.clone(), children: children.iter().map(|c| c.swapped(a, b)).collect() }
            }
        }
    }

    /// Sets the ratio at `path` (child indices from the root) between child `i` and `i + 1`.
    pub fn set_ratio(&mut self, path: &[usize], i: usize, first: f32) {
        match self {
            SplitNode::Leaf { .. } => {}
            SplitNode::Split { ratios, children, .. } => {
                if let Some((&head, rest)) = path.split_first() {
                    if let Some(c) = children.get_mut(head) {
                        c.set_ratio(rest, i, first);
                    }
                } else if i + 1 < ratios.len() {
                    let pair = ratios[i] + ratios[i + 1];
                    let a = first.clamp(0.12 * pair, 0.88 * pair);
                    ratios[i] = a;
                    ratios[i + 1] = pair - a;
                }
            }
        }
    }
}

/// A pane floating inside the main window (Free mode), in points relative to the pane area.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FloatPane {
    pub session: SessionId,
    pub rect: [f32; 4],
}

/// The part of a [`Layout`] only Free mode uses. The engine stores it as an opaque object
/// (`layout_set { free }`, `GroupLayout::free_tree`): its shape is the UI's.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FreeLayout {
    pub tree: Option<SplitNode>,
    pub floats: Vec<FloatPane>,
    pub torn: Vec<SessionId>,
}

impl FreeLayout {
    /// Reads a stored blob; anything unreadable is an empty layout (the file is untrusted).
    pub fn from_value(v: Option<&serde_json::Value>) -> FreeLayout {
        v.and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
    }

    pub fn to_value(&self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or(serde_json::Value::Null)
    }
}

/// What [`Layout::restore_pane`] undid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Restored {
    FromMaximized,
    FromMinimized,
    Nothing,
}

/// One group's (or All's) layout. Each group remembers its own.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Layout {
    pub mode: LayoutMode,
    pub grid: GridPreset,
    pub tree: Option<SplitNode>,
    pub floats: Vec<FloatPane>,
    /// Panes in their own OS window.
    pub torn: Vec<SessionId>,
    /// Panes minimized to the strip under the canvas (their sessions keep running).
    #[serde(default)]
    pub minimized: Vec<SessionId>,
    /// The pane filling the whole canvas for now (the layout underneath is untouched).
    #[serde(default)]
    pub maximized: Option<SessionId>,
}

impl Layout {
    pub fn is_minimized(&self, id: &str) -> bool {
        self.minimized.iter().any(|m| m == id)
    }

    /// `pane_minimize`: the pane leaves the canvas (a chip in the strip brings it back). A
    /// maximized pane that is minimized stops filling the canvas.
    pub fn minimize_pane(&mut self, id: &str) {
        if !self.is_minimized(id) {
            self.minimized.push(id.to_string());
        }
        if self.maximized.as_deref() == Some(id) {
            self.maximized = None;
        }
    }

    /// `pane_maximize`: the pane fills the canvas until restored.
    pub fn maximize_pane(&mut self, id: &str) {
        self.minimized.retain(|m| m != id);
        self.maximized = Some(id.to_string());
    }

    /// `pane_restore`: back from minimized or maximized, to the layout as it was. Returns what
    /// it undid.
    pub fn restore_pane(&mut self, id: &str) -> Restored {
        let was_min = self.is_minimized(id);
        self.minimized.retain(|m| m != id);
        if self.maximized.as_deref() == Some(id) {
            self.maximized = None;
            Restored::FromMaximized
        } else if was_min {
            Restored::FromMinimized
        } else {
            Restored::Nothing
        }
    }

    /// Focus moved to `id` (sidebar, palette, inbox): the same rule as the engine's
    /// `GroupLayout::reveal`, for the demo backend.
    pub fn reveal(&mut self, id: &str, in_scope: bool) {
        self.minimized.retain(|m| m != id);
        if in_scope && self.maximized.as_deref().is_some_and(|m| m != id) {
            self.maximized = None;
        }
    }

    /// The Free-mode part, as `layout_set { free }` takes it.
    pub fn free(&self) -> FreeLayout {
        FreeLayout { tree: self.tree.clone(), floats: self.floats.clone(), torn: self.torn.clone() }
    }

    pub fn set_free(&mut self, f: FreeLayout) {
        self.tree = f.tree;
        self.floats = f.floats;
        self.torn = f.torn;
    }

    /// `pane_float`: switch to Free and float `id` over the split tree (`live` are the scope's
    /// live sessions, to seed a tree when there is none).
    pub fn float_pane(&mut self, id: &str, live: &[SessionId]) {
        self.mode = LayoutMode::Free;
        if self.tree.is_none() {
            self.tree = SplitNode::row(live);
        }
        // A pane already floating docks first, so one floats at a time per click.
        self.tree = self.tree.as_ref().and_then(|t| t.without(id));
        if self.tree.is_none()
            && let Some(other) = live.iter().find(|x| x.as_str() != id)
        {
            self.tree = Some(SplitNode::leaf(other));
        }
        self.floats.retain(|f| f.session != id);
        let [w, h] = crate::theme::size::FLOAT_DEFAULT;
        self.floats.push(FloatPane { session: id.to_string(), rect: [440.0, 220.0, w, h] });
    }

    /// `pane_dock`: bring a floating or torn-off pane back; in Free mode it joins the tree on the
    /// right. Returns whether it was torn off.
    pub fn dock_pane(&mut self, id: &str) -> bool {
        let was_torn = self.torn.iter().any(|t| t == id);
        self.floats.retain(|f| f.session != id);
        self.torn.retain(|t| t != id);
        if self.mode == LayoutMode::Free && !self.tree.as_ref().is_some_and(|t| t.contains(id)) {
            self.tree = Some(match self.tree.take() {
                Some(t) => t.with_added(id, SplitDir::Row),
                None => SplitNode::leaf(id),
            });
        }
        was_torn
    }

    /// `pane_tear_off`: show the pane in its own OS window.
    pub fn tear_off_pane(&mut self, id: &str) {
        self.floats.retain(|f| f.session != id);
        if !self.torn.iter().any(|t| t == id) {
            self.torn.push(id.to_string());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InspectorTab {
    Notes,
    Runs,
    Git,
    Session,
    Usage,
    Docs,
}

impl InspectorTab {
    pub const ALL: [InspectorTab; 6] =
        [InspectorTab::Notes, InspectorTab::Docs, InspectorTab::Runs, InspectorTab::Git, InspectorTab::Session, InspectorTab::Usage];

    pub fn id(self) -> &'static str {
        match self {
            InspectorTab::Notes => "notes",
            InspectorTab::Runs => "runs",
            InspectorTab::Git => "git",
            InspectorTab::Session => "session",
            InspectorTab::Usage => "usage",
            InspectorTab::Docs => "docs",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            InspectorTab::Notes => "Notes",
            InspectorTab::Runs => "Runs",
            InspectorTab::Git => "Git",
            InspectorTab::Session => "Session",
            InspectorTab::Usage => "Usage",
            InspectorTab::Docs => "Docs",
        }
    }

    /// The tab's name as drawn (translated); [`Self::label`] stays the English identity.
    pub fn display(self) -> &'static str {
        match self {
            InspectorTab::Notes => tr("inspector.tab.notes"),
            InspectorTab::Runs => tr("inspector.tab.runs"),
            InspectorTab::Git => tr("inspector.tab.git"),
            InspectorTab::Session => tr("inspector.tab.session"),
            InspectorTab::Usage => tr("inspector.tab.usage"),
            InspectorTab::Docs => tr("inspector.tab.docs"),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            InspectorTab::Notes => "note",
            InspectorTab::Runs => "play",
            InspectorTab::Git => "branch",
            InspectorTab::Session => "sliders",
            InspectorTab::Usage => "gauge",
            InspectorTab::Docs => "book",
        }
    }
}

/// The "Needs you" panel: open or closed, and its height. Both persist (`inbox_panel_set`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct InboxPanel {
    pub open: bool,
    pub height: f32,
}

impl Default for InboxPanel {
    fn default() -> Self {
        InboxPanel { open: true, height: crate::theme::size::INBOX_DEFAULT_H }
    }
}

/// A folder the quick-open offers.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct FolderSuggestion {
    pub name: String,
    pub path: String,
    pub branch: Option<String>,
    /// "Recent · 2 h", "Repo under C:\GitHub".
    pub tag: String,
    /// Sessions open in it.
    pub open: u32,
    pub recent: bool,
}

/// The restore loop's progress (the rail under the title bar and the pill in it).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct RestoreProgress {
    pub done: u32,
    pub total: u32,
    pub current: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShutdownRowState {
    Pending,
    Closing,
    Clean,
    Forced,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShutdownRow {
    pub session: SessionId,
    pub state: ShutdownRowState,
    pub elapsed_s: f32,
}

/// The shutdown board: every session with how its exit went, and the wait budget.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ShutdownBoard {
    pub rows: Vec<ShutdownRow>,
    pub budget_used_s: f32,
    pub budget_s: f32,
    /// How many Claude sessions close at once (`QuitClaudeConcurrency`); 0 until known, read as 1.
    pub claude_slots: u32,
    /// The last save failed (why, naming the file): every session is closed but the app stays open
    /// until a retry works or the person closes without saving.
    #[serde(default)]
    pub save_failed: Option<String>,
}

impl ShutdownBoard {
    /// Claude sessions closing at once, at least 1.
    pub fn slots(&self) -> usize {
        self.claude_slots.max(1) as usize
    }

    /// The queued Claude sessions that start next, in the engine's order: as many as there are
    /// free slots (at least the first one). `is_claude` says which rows are Claude sessions.
    pub fn next_up(&self, is_claude: impl Fn(&SessionId) -> bool) -> Vec<&SessionId> {
        let closing = self.rows.iter().filter(|r| r.state == ShutdownRowState::Closing).count();
        let free = self.slots().saturating_sub(closing).max(1);
        self.ordered(&is_claude)
            .into_iter()
            .filter(|r| r.state == ShutdownRowState::Pending && is_claude(&r.session))
            .take(free)
            .map(|r| &r.session)
            .collect()
    }

    /// Rows that have finished (exited cleanly or were forced).
    pub fn done(&self) -> usize {
        self.rows.iter().filter(|r| matches!(r.state, ShutdownRowState::Clean | ShutdownRowState::Forced)).count()
    }

    /// The rows in the order the board lists them: the one closing now, then any that were
    /// forced, then the queue in the order the engine closes it (everything that is not Claude
    /// first, then the Claude sessions one at a time in sidebar order), then the ones that
    /// exited. `is_claude` says which rows are Claude sessions.
    pub fn ordered(&self, is_claude: impl Fn(&SessionId) -> bool) -> Vec<&ShutdownRow> {
        let rank = |r: &ShutdownRow| match r.state {
            ShutdownRowState::Closing => 0,
            ShutdownRowState::Forced => 1,
            ShutdownRowState::Pending if !is_claude(&r.session) => 2,
            ShutdownRowState::Pending => 3,
            ShutdownRowState::Clean => 4,
        };
        let mut rows: Vec<&ShutdownRow> = self.rows.iter().collect();
        rows.sort_by_key(|r| rank(r));
        rows
    }
}

/// What `folder_probe` said about a typed folder: it is there, or what `session_new` with
/// `create_folder` would make.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FolderProbe {
    pub exists: bool,
    pub can_create: bool,
    /// The nearest existing folder above it.
    pub ancestor: String,
    /// The levels that would be made below `ancestor`, outermost first.
    pub missing: Vec<String>,
}

/// Everything the screens draw.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct UiModel {
    /// This window shows a paired host (a remote window): what runs on this laptop is not offered,
    /// and a pasted image or a dropped file is refused (`remote_window`).
    pub remote: bool,
    /// The host is out of reach (a remote window reconnecting): what is shown is the last snapshot,
    /// marked stale (the canvas is veiled until the link is back).
    pub stale: bool,
    /// Add-ons and their state (Settings > Add-ons, the palette, the slash menu).
    pub addons: Vec<csm_engine::addons::AddonSummary>,
    /// What enabled process add-ons offer under "Remote…" (quick-open and the palette).
    pub remotes: Vec<csm_engine::RemoteView>,
    /// The New session forms enabled process add-ons offer (`new_session_*` tools), for the New
    /// session dialog.
    pub new_sessions: Vec<csm_engine::NewSessionView>,
    /// The slash menu's list: the person's presets, then enabled add-ons' presets.
    pub slash_presets: Vec<csm_core::models::SlashCommand>,
    pub sessions: Vec<SessionView>,
    pub groups: Vec<GroupView>,
    pub group_mode: GroupMode,
    /// The rail's selected tab.
    pub rail: Scope,
    /// Layouts by [`Scope::key`].
    pub layouts: BTreeMap<String, Layout>,
    /// Remembered custom grid sizes, newest first (the Grid menu; `grid_preset_forget`).
    pub custom_grids: Vec<GridPreset>,
    pub active: Option<SessionId>,
    pub inspector: Option<InspectorTab>,
    pub inbox_panel: InboxPanel,
    /// The inspector's width as dragged; `None` is the default.
    pub inspector_width: Option<f32>,
    pub restore: Option<RestoreProgress>,
    pub shutdown: Option<ShutdownBoard>,
    pub folders: Vec<FolderSuggestion>,
    /// Commands the quick-open cycles with Tab.
    pub launch_commands: Vec<String>,
    /// Notes by folder.
    pub notes: BTreeMap<String, String>,
    pub theme: ThemeKind,
    /// The snapshot's clock (ms since the epoch), for ages.
    pub now_ms: u64,
    /// The WPF app's state file, when one was found at start-up: the empty screen offers to
    /// import it (`state_import_wpf`).
    pub wpf_import: Option<String>,
    /// The Git tab's details per session, from git tool replies (`crate::git_model`).
    pub git: BTreeMap<SessionId, crate::git_model::GitDetail>,
    /// Claude token and cost numbers, from the usage tools' replies (`crate::usage_model`).
    pub usage: crate::usage_model::UsageDetails,
    /// The Docs tab's project docs, from the docs tools' replies (`crate::docs_model`).
    pub docs: crate::docs_model::DocsDetails,
    /// Worktrees of a folder no session is asked for (`worktree_list {folder}`, the quick-open's
    /// sibling checkboxes), keyed by [`crate::git_model::folder_key`]. Empty: not a repository.
    pub folder_worktrees: BTreeMap<String, Vec<crate::git_model::WorktreeRow>>,
    /// `folder_probe` replies for the quick-open (a typed path that is not there), keyed by
    /// [`crate::git_model::folder_key`].
    pub folder_probes: BTreeMap<String, FolderProbe>,
    /// The Open with list (the editor).
    pub open_with: Vec<OpenWithEntryView>,
    /// Open with entries from CodeShellManager 0.x waiting for the person's answer: the consent
    /// card (`open_with_pending_answer`). Empty: no card.
    pub pending_open_with: Vec<OpenWithEntryView>,
    /// A newer release than this build (`update_check`): the title bar's "Update available"
    /// badge, which opens `url` (`open_url`) and can be dismissed (`update_dismiss`).
    pub update: Option<UpdateBadge>,
    /// Show the one-time "Star CodeShellManager on GitHub" card (`star_nudge_answer`).
    pub star_nudge: bool,
    /// Standing warnings, drawn as strips under the title bar until their cause is gone.
    pub warnings: Vec<WarningRow>,
    /// The running SSH port forwards (`session_port_forwards`): the Session tab's Ports list.
    pub port_forwards: Vec<PortForwardRow>,
    /// Forwards that did not start or stopped by themselves, and why: under the Ports list.
    pub port_forward_failures: Vec<PortForwardFailureRow>,
    /// Closed sessions that can be reopened, newest first (`session_reopen_closed` by index).
    /// Saved window bounds by `main`, `group:<id>`, `pane:<session id>` (`crate::placement`).
    pub windows: BTreeMap<String, csm_core::models::WindowSlot>,
    pub recently_closed: Vec<ClosedSessionView>,
    /// The Board's tasks, every project.
    pub tasks: std::sync::Arc<Vec<csm_core::tasks::Task>>,
}

/// A running SSH port forward, as the Session tab lists it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortForwardRow {
    pub session_id: String,
    /// The ssh destination (`user@host` or an alias).
    pub destination: String,
    pub remote_port: u16,
    pub local_port: u16,
    /// The local address (`http://127.0.0.1:<local port>/`): a click opens it.
    pub url: String,
}

/// A forward that did not start or stopped by itself, as the Session tab shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PortForwardFailureRow {
    pub session_id: String,
    pub remote_port: u16,
    pub message: String,
}

/// A recently closed session, as the Recent menu lists it.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct ClosedSessionView {
    pub name: String,
    /// The folder, `user@host` or `distro: folder`.
    pub subtitle: String,
    pub command: String,
}

impl UiModel {
    /// Whether the built-in Claude usage add-on is on (Settings › Add-ons). While it is off the
    /// Usage tab, the dashboard, its palette entry and the Claude part of Settings › Usage are
    /// hidden; the sidebar's context fill stays.
    pub fn claude_usage_on(&self) -> bool {
        self.addons.iter().any(|a| a.id == csm_engine::addons::CLAUDE_USAGE_ID && a.state == csm_engine::addons::AddonState::Loaded)
    }

    pub fn session(&self, id: &str) -> Option<&SessionView> {
        self.sessions.iter().find(|s| s.id == id)
    }

    pub fn group(&self, id: &str) -> Option<&GroupView> {
        self.groups.iter().find(|g| g.id == id)
    }

    pub fn active_session(&self) -> Option<&SessionView> {
        self.active.as_deref().and_then(|id| self.session(id))
    }

    /// The scope the panes show: the rail tab, All in flat view, the active session's group in
    /// headers view.
    pub fn pane_scope(&self) -> Scope {
        match self.group_mode {
            GroupMode::Rail => self.rail.clone(),
            GroupMode::Flat => Scope::All,
            GroupMode::Headers => self.active_session().and_then(|s| s.group.clone()).map(Scope::Group).unwrap_or(Scope::All),
        }
    }

    pub fn scope_name(&self, scope: &Scope) -> String {
        match scope {
            Scope::All => "All sessions".into(),
            Scope::Group(g) => self.group(g).map_or_else(|| "Ungrouped".into(), |g| g.name.clone()),
        }
    }

    /// Sessions in a scope, in sidebar order.
    pub fn scope_sessions(&self, scope: &Scope) -> Vec<&SessionView> {
        self.sessions
            .iter()
            .filter(|s| match scope {
                Scope::All => true,
                Scope::Group(g) => s.group.as_deref() == Some(g.as_str()),
            })
            .collect()
    }

    pub fn layout(&self, scope: &Scope) -> Layout {
        self.layouts.get(&scope.key()).cloned().unwrap_or_default()
    }

    /// How long it has waited in the inbox (the inbox order), else in its status.
    fn inbox_age_ms(&self, s: &SessionView) -> u64 {
        s.inbox_since_ms.or(s.status_since_ms).map_or(0, |t| self.now_ms.saturating_sub(t))
    }

    /// Sessions that need you, oldest first.
    pub fn needs_you(&self) -> Vec<&SessionView> {
        let mut v: Vec<&SessionView> = self.sessions.iter().filter(|s| s.status.needs_you()).collect();
        v.sort_by_key(|s| std::cmp::Reverse(self.inbox_age_ms(s)));
        v
    }

    /// Done or failed and not seen, oldest first.
    pub fn unseen(&self) -> Vec<&SessionView> {
        let mut v: Vec<&SessionView> = self.sessions.iter().filter(|s| s.status.unseen()).collect();
        v.sort_by_key(|s| std::cmp::Reverse(self.inbox_age_ms(s)));
        v
    }

    /// "4m", "2h".
    pub fn age_text(&self, s: &SessionView) -> String {
        let min = self.inbox_age_ms(s) / 60_000;
        if min < 60 { format!("{min}m") } else { format!("{}h", min / 60) }
    }

    pub fn accent_index(&self, s: &SessionView) -> Accent {
        s.accent
    }

    pub fn note(&self, folder: &str) -> &str {
        self.notes.get(folder).map_or("", String::as_str)
    }
}

/// Initials for a rail tab: two letters for a one-word name ("Od", "Op"), first and last
/// initials otherwise ("CS" for "Code Shell").
pub fn initials(name: &str) -> String {
    let parts: Vec<&str> = name.split(|c: char| c.is_whitespace() || "-_.".contains(c)).filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        [] => "?".into(),
        [one] => {
            let mut chars = one.chars();
            let first: String = chars.next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
            let second: String = chars.next().map(|c| c.to_lowercase().collect()).unwrap_or_default();
            format!("{first}{second}")
        }
        [first, .., last] => {
            let a: String = first.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
            let b: String = last.chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_default();
            format!("{a}{b}")
        }
    }
}

/// Fuzzy match of `query` in `text` (the mock-up's scorer): every query character in order;
/// runs and word starts score higher. Returns the score and the matched char indices.
pub fn fuzzy(query: &str, text: &str) -> Option<(f32, Vec<usize>)> {
    if query.is_empty() {
        return Some((0.0, Vec::new()));
    }
    let q: Vec<char> = query.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let mut qi = 0;
    let mut score = 0.0f32;
    let mut last: Option<usize> = None;
    let mut idx = Vec::new();
    for (j, &c) in t.iter().enumerate() {
        if qi >= q.len() {
            break;
        }
        if q.get(qi) == Some(&c) {
            idx.push(j);
            let run = last.is_some_and(|l| l + 1 == j);
            let word_start = j == 0 || t.get(j.wrapping_sub(1)).is_some_and(|p| " .-/\\_".contains(*p));
            score += if run { 3.0 } else { 1.0 } + if word_start { 2.0 } else { 0.0 };
            last = Some(j);
            qi += 1;
        }
    }
    (qi == q.len()).then_some((score - t.len() as f32 * 0.01, idx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shutdown_board_lists_closing_then_queue_then_done() {
        let row = |id: &str, state| ShutdownRow { session: id.into(), state, elapsed_s: 0.0 };
        let board = ShutdownBoard {
            rows: vec![
                row("c1", ShutdownRowState::Clean),
                row("q1", ShutdownRowState::Pending),
                row("shell", ShutdownRowState::Pending),
                row("now", ShutdownRowState::Closing),
                row("q2", ShutdownRowState::Pending),
                row("f", ShutdownRowState::Forced),
                row("c2", ShutdownRowState::Clean),
            ],
            budget_used_s: 0.0,
            budget_s: 1.0,
            claude_slots: 0,
            save_failed: None,
        };
        let ids: Vec<&str> = board.ordered(|id| id != "shell").iter().map(|r| r.session.as_str()).collect();
        assert_eq!(ids, ["now", "f", "shell", "q1", "q2", "c1", "c2"]);
        assert_eq!(board.done(), 3);
    }

    #[test]
    fn the_board_names_as_many_next_as_there_are_free_slots() {
        let row = |id: &str, state| ShutdownRow { session: id.into(), state, elapsed_s: 0.0 };
        let mut board = ShutdownBoard {
            rows: vec![
                row("a", ShutdownRowState::Closing),
                row("b", ShutdownRowState::Closing),
                row("c", ShutdownRowState::Pending),
                row("d", ShutdownRowState::Pending),
                row("e", ShutdownRowState::Pending),
                row("x", ShutdownRowState::Clean),
            ],
            budget_used_s: 0.0,
            budget_s: 1.0,
            claude_slots: 4,
            save_failed: None,
        };
        let all = |_: &SessionId| true;
        assert_eq!(board.next_up(all), ["c", "d"]);
        board.claude_slots = 3;
        assert_eq!(board.next_up(all), ["c"]);
        // Never fewer than one, and a missing count reads as one at a time.
        board.claude_slots = 0;
        assert_eq!((board.slots(), board.next_up(all)), (1, vec![&"c".to_owned()]));
    }

    #[test]
    fn initials_follow_the_mock() {
        assert_eq!(initials("Odulodo"), "Od");
        assert_eq!(initials("Ops"), "Op");
        assert_eq!(initials("Umage"), "Um");
        assert_eq!(initials("client X"), "CX");
        assert_eq!(initials(""), "?");
    }

    #[test]
    fn fuzzy_prefers_runs_and_word_starts() {
        let (a, _) = fuzzy("odu", "Odulodo").unwrap();
        let (b, _) = fuzzy("odu", "OptimizelyNewsletter dummy").unwrap_or((0.0, vec![]));
        assert!(a > b);
        assert!(fuzzy("xyz", "Odulodo").is_none());
        assert_eq!(fuzzy("od", "Odulodo").unwrap().1, vec![0, 1]);
    }

    #[test]
    fn split_tree_removes_and_collapses() {
        let t = SplitNode::row(&["a".into(), "b".into(), "c".into()]).unwrap();
        let t2 = t.without("b").unwrap();
        assert_eq!(t2.sessions(), vec!["a", "c"]);
        let SplitNode::Split { ratios, .. } = &t2 else { panic!() };
        assert!((ratios.iter().sum::<f32>() - 1.0).abs() < 1e-4);
        assert_eq!(t2.without("a").unwrap(), SplitNode::leaf("c"));
        let mut t3 = t.clone();
        t3.set_ratio(&[], 0, 0.5);
        let SplitNode::Split { ratios, .. } = &t3 else { panic!() };
        assert!((ratios[0] - 0.5).abs() < 1e-4 && (ratios[0] + ratios[1] - 2.0 / 3.0).abs() < 1e-4);
    }

    #[test]
    fn free_starts_tiled_in_list_order_and_every_pane_stays_on_the_canvas() {
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<SessionId>>();
        // No tree: every docked session, tiled in list order (rows once there are more than three).
        assert_eq!(SplitNode::fitted(None, &ids(&["a", "b"])), SplitNode::row(&ids(&["a", "b"])));
        let four = SplitNode::fitted(None, &ids(&["a", "b", "c", "d"])).unwrap();
        assert_eq!(four.sessions(), ids(&["a", "b", "c", "d"]));
        assert!(matches!(&four, SplitNode::Split { dir: SplitDir::Col, children, .. } if children.len() == 2));
        assert_eq!(SplitNode::fitted(None, &[]), None);
        // A saved tree keeps its shape: a gone session leaves, a new one joins at the end.
        let saved = SplitNode::Split { dir: SplitDir::Row, ratios: vec![0.7, 0.3], children: vec![SplitNode::leaf("a"), SplitNode::leaf("b")] };
        let fitted = SplitNode::fitted(Some(&saved), &ids(&["a", "b", "c"])).unwrap();
        assert_eq!(fitted.sessions(), ids(&["a", "b", "c"]));
        let SplitNode::Split { ratios, .. } = &fitted else { panic!() };
        assert!((ratios.iter().sum::<f32>() - 1.0).abs() < 1e-4 && ratios[0] > ratios[1], "{ratios:?}");
        assert_eq!(SplitNode::fitted(Some(&saved), &ids(&["b"])), Some(SplitNode::leaf("b")));
        // A tree of one (the old bug: one pane, no dividers) gets the others back.
        let one = SplitNode::fitted(Some(&SplitNode::leaf("a")), &ids(&["a", "b", "c"])).unwrap();
        assert_eq!(one.sessions(), ids(&["a", "b", "c"]));
        // Swapping two leaves keeps the sizes where they are.
        let sw = saved.swapped("a", "b");
        assert_eq!(sw.sessions(), ids(&["b", "a"]));
        assert!(matches!(&sw, SplitNode::Split { ratios, .. } if ratios == &vec![0.7, 0.3]));
    }

    #[test]
    fn layout_round_trips_as_json() {
        let l = Layout {
            mode: LayoutMode::Free,
            grid: GridPreset::new(3, 2),
            tree: SplitNode::row(&["a".into(), "b".into()]),
            floats: vec![FloatPane { session: "c".into(), rect: [1.0, 2.0, 3.0, 4.0] }],
            torn: vec![],
            minimized: vec!["b".into()],
            maximized: Some("a".into()),
        };
        let v = serde_json::to_value(&l).unwrap();
        assert_eq!(v["mode"], "free");
        assert_eq!(serde_json::from_value::<Layout>(v).unwrap(), l);
    }

    #[test]
    fn minimize_maximize_restore() {
        let mut l = Layout::default();
        l.maximize_pane("a");
        assert_eq!(l.maximized.as_deref(), Some("a"));
        // Minimizing the maximized pane un-maximizes it.
        l.minimize_pane("a");
        l.minimize_pane("a");
        assert_eq!((l.minimized.clone(), l.maximized.clone()), (vec!["a".to_string()], None));
        // Maximizing a minimized pane brings it back first.
        l.maximize_pane("a");
        assert!(l.minimized.is_empty());
        assert_eq!(l.restore_pane("a"), Restored::FromMaximized);
        l.minimize_pane("b");
        assert_eq!(l.restore_pane("b"), Restored::FromMinimized);
        assert_eq!(l.restore_pane("b"), Restored::Nothing);
        assert_eq!(l, Layout::default(), "the round trip leaves the layout as it was");
    }
}
