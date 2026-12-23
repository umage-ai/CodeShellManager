//! The pure part: the host's wire read model, its events and replies, as the UI and the engine's
//! types. No I/O, no threads; everything here is tested without a connection.
//!
//! Nothing here indexes or unwraps: wire values are the host's, and a remote host is not trusted to
//! send well-formed data.

use std::collections::BTreeMap;

use csm_core::models::InspectorTab as CoreTab;
use csm_engine::{Effects, Event, GroupView as EngineView, Reply, ToolError, ToolOutput, Toolset};
use csm_peer_proto::Event as WireEvent;
use csm_peer_proto::msg::{ErrorKind, Outcome};
use csm_peer_proto::{
    AgentState as WireAgentState, GroupView as WireView, RunPhase, RunView as WireRun, SessionView as WireSession, Snapshot as WireSnapshot, Status as WireStatus,
    SubagentsReport as WireReport,
};
use csm_ui::backend::ToolInfo;
use csm_ui::engine_backend::{accent_from_hex, layout_from_core, scope_key_from_engine};
use csm_ui::model::{
    ClosedSessionView, FolderSuggestion, GroupMode, GroupView, InboxPanel, InspectorTab, Kind, Layout, OpenWithEntryView, OpenWithItem, RunState, RunView,
    Scope, SessionView, Status, UiModel,
};
use csm_ui::theme::ThemeKind;
use csm_ui::view_overlay::{SessionFact, ThemeFact, ViewFacts, ViewOverlay};
use serde_json::Value;

/// The UI's status for a host status. An exited process shows as idle, as the office does.
pub fn status(s: WireStatus) -> Status {
    match s {
        WireStatus::Starting => Status::Starting,
        WireStatus::Working => Status::Working,
        WireStatus::NeedsYouApproval => Status::Approval,
        WireStatus::NeedsYouQuestion => Status::Question,
        WireStatus::DoneUnseen => Status::Done,
        WireStatus::Error => Status::Error,
        WireStatus::Idle | WireStatus::Exited => Status::Idle,
        WireStatus::Asleep => Status::Asleep,
    }
}

fn kind(k: &str) -> Kind {
    match k {
        "ssh" => Kind::Ssh,
        "wsl" => Kind::Wsl,
        _ => Kind::Local,
    }
}

fn millis(t: Option<i64>) -> Option<u64> {
    t.and_then(|t| u64::try_from(t).ok())
}

/// How long, in words ("12 s", "4 min", "2 h").
fn took(ms: i64) -> String {
    let s = ms.max(0).saturating_add(500) / 1000;
    match s {
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min", s / 60),
        _ => format!("{} h", s / 3600),
    }
}

fn run(r: &WireRun, now_ms: i64) -> RunView {
    let dur = match (r.started_ms, r.ended_ms) {
        // Host-supplied times: saturate, never overflow (a hostile host
        // can send i64::MIN / i64::MAX).
        (Some(a), Some(b)) => Some(took(b.saturating_sub(a))),
        (Some(a), None) => Some(took(now_ms.saturating_sub(a))),
        _ => None,
    };
    let with = |s: &str| dur.as_ref().map_or_else(|| s.to_string(), |d| format!("{s} · {d}"));
    let (state, detail) = match r.phase {
        RunPhase::Idle => (RunState::NotRun, "not run yet".to_string()),
        RunPhase::Starting => (RunState::Running, "starting".to_string()),
        RunPhase::Running => (RunState::Running, with("running")),
        RunPhase::Ok => (RunState::Passed, with("passed · exit 0")),
        RunPhase::Failed => match r.exit_code {
            Some(-1) => (RunState::Failed, "could not start".to_string()),
            Some(c) => (RunState::Failed, with(&format!("failed · exit {c}"))),
            None => (RunState::Failed, with("failed")),
        },
        RunPhase::Stopped => (RunState::NotRun, with("stopped")),
    };
    RunView {
        id: r.id.clone(),
        label: r.label.clone(),
        command_line: r.command_line.clone(),
        is_default: r.is_default,
        state,
        detail,
        output: String::new(),
        mode: r.mode.clone(),
        post_run_url: r.post_run_url.clone(),
        exit_code: r.exit_code,
        elapsed_secs: match (r.phase, r.started_ms) {
            (RunPhase::Running | RunPhase::Starting, Some(a)) => Some(u64::try_from(now_ms.saturating_sub(a).max(0) / 1000).unwrap_or(0)),
            _ => None,
        },
    }
}

fn started(s: &WireSession) -> String {
    match (s.asleep, s.backend.as_deref(), s.status == WireStatus::Exited) {
        (true, _, _) => "Asleep: the process is stopped; it starts again when woken".to_string(),
        (_, _, true) => "The process ended; restart or close the session".to_string(),
        (_, Some(b), _) if s.is_claude => format!("Running on the {b} · resumes its conversation on restart"),
        (_, Some(b), _) => format!("Running on the {b}"),
        (_, None, _) => "Starting".to_string(),
    }
}

/// The office's subagent report as the Board reads it. The office is not trusted to keep its own
/// caps, so they hold here too: at most `MAX_AGENTS` agents, `MAX_RUNS` runs of `MAX_PHASES`
/// phases, every text cleaned and capped.
fn subagents(r: &WireReport) -> csm_core::subagents::SubagentsReport {
    use csm_core::subagents::{self as sa, AgentState, PhaseProgress, Subagent, WorkflowRun};
    let text = |s: &str| sa::clean_text(s);
    let opt = |s: &Option<String>| s.as_deref().map(sa::clean_text);
    sa::SubagentsReport {
        agents: r
            .agents
            .iter()
            .take(sa::MAX_AGENTS)
            .map(|a| Subagent {
                id: text(&a.id),
                label: text(&a.label),
                kind: text(&a.kind),
                model: opt(&a.model),
                run: opt(&a.run),
                phase: opt(&a.phase),
                state: match a.state {
                    WireAgentState::Running => AgentState::Running,
                    WireAgentState::Stale => AgentState::Stale,
                    WireAgentState::Done => AgentState::Done,
                },
                started_ms: a.started_ms,
                last_ms: a.last_ms,
                requests: a.requests,
                tokens: a.tokens,
                cost_usd: a.cost_usd.filter(|c| c.is_finite()),
            })
            .collect(),
        runs: r
            .runs
            .iter()
            .take(sa::MAX_RUNS)
            .map(|w| WorkflowRun {
                id: text(&w.id),
                phases: w
                    .phases
                    .iter()
                    .take(sa::MAX_PHASES)
                    .map(|p| PhaseProgress { name: text(&p.name), done: p.done, total: p.total, running: p.running })
                    .collect(),
                done: w.done,
                total: w.total,
                running: w.running,
                last_ms: w.last_ms,
            })
            .collect(),
        omitted: r.omitted.saturating_add(r.agents.len().saturating_sub(sa::MAX_AGENTS)),
        running: r.running,
        stale: r.stale,
        done: r.done,
        total_tokens: r.total_tokens,
        total_cost_usd: if r.total_cost_usd.is_finite() { r.total_cost_usd } else { 0.0 },
    }
}

fn session(s: &WireSession, now_ms: i64) -> SessionView {
    let kind = kind(&s.kind);
    let folder = match kind {
        Kind::Local if !s.folder.is_empty() => s.folder.clone(),
        _ => s.folder_short.clone(),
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
        status: status(s.status),
        progress: s.progress,
        detail: s.status_message.clone().unwrap_or_default(),
        status_since_ms: millis(s.status_since_ms),
        inbox_since_ms: millis(s.inbox_since_ms),
        project: s.project.clone(),
        project_name: s.project_name.clone(),
        accent: accent_from_hex(&s.accent),
        accent_overridden: s.accent_override,
        parent: None,
        runs: s.runs.iter().map(|r| run(r, now_ms)).collect(),
        open_with: s
            .open_with
            .iter()
            // No executable: the program is on the office, so the header keeps its `{ }`.
            .map(|o| OpenWithItem {
                entry_id: o.entry_id.clone(),
                label: o.label.clone(),
                program: o.program.clone(),
                executable: String::new(),
                command: o.command.clone(),
                is_default: o.is_default,
            })
            .collect(),
        started: started(s),
        exited: s.status == WireStatus::Exited,
        exit_code: s.exit_code,
        look: None,
        last_used_ms: s.last_activity_ms,
        remote_control: s.remote_control,
        remote_control_url: s.remote_control_url.clone(),
        subagents: s.subagents.as_ref().map(|r| std::sync::Arc::new(subagents(r))),
        ..SessionView::default()
    }
}

/// A linked worktree's session nests under the main checkout's session with the same repo root.
fn worktree_parents(sessions: &mut [SessionView]) {
    let mains: Vec<(String, String)> = sessions
        .iter()
        .filter(|s| s.worktree_of.is_none())
        .filter_map(|s| s.repo_root.as_deref().map(|r| (r.to_lowercase(), s.id.clone())))
        .collect();
    let roots: Vec<Option<String>> = sessions.iter().map(|s| s.repo_root.as_deref().map(str::to_lowercase)).collect();
    for (s, root) in sessions.iter_mut().zip(roots) {
        if s.worktree_of.is_some()
            && let Some(r) = root
        {
            s.parent = mains.iter().find(|(mr, id)| *mr == r && *id != s.id).map(|(_, id)| id.clone());
        }
    }
}

/// The quick-open's folders, from the host's session folders.
fn folders(sessions: &[SessionView]) -> Vec<FolderSuggestion> {
    let mut out: Vec<FolderSuggestion> = Vec::new();
    for s in sessions.iter().filter(|s| s.kind == Kind::Local && !s.folder.is_empty()) {
        let live = u32::from(s.status.is_live());
        match out.iter_mut().find(|f| f.path.eq_ignore_ascii_case(&s.folder)) {
            Some(f) => f.open += live,
            None => {
                let name = s.folder.trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().unwrap_or_default().to_string();
                out.push(FolderSuggestion { name, path: s.folder.clone(), branch: s.branch.clone(), tag: "In the sidebar".into(), open: live, recent: true })
            }
        }
    }
    out
}

fn wire_view(v: WireView) -> EngineView {
    match v {
        WireView::Rail => EngineView::Rail,
        WireView::Headers => EngineView::Headers,
        WireView::Flat => EngineView::Flat,
    }
}

fn inspector(t: CoreTab) -> InspectorTab {
    match t {
        CoreTab::Notes => InspectorTab::Notes,
        CoreTab::Runs => InspectorTab::Runs,
        CoreTab::Git => InspectorTab::Git,
        CoreTab::Session => InspectorTab::Session,
        CoreTab::Usage => InspectorTab::Usage,
        CoreTab::Docs => InspectorTab::Docs,
    }
}

/// The whole model for one host snapshot and this client's own view state. The group rows, the
/// layouts, the rail, the focus and the inspector come from `overlay`; the sessions, their status,
/// git and runs come from the host.
pub fn model(snap: &WireSnapshot, overlay: &ViewOverlay, theme: ThemeKind, now_ms: i64) -> UiModel {
    let mut sessions: Vec<SessionView> = snap.sessions.iter().map(|s| session(s, now_ms)).collect();
    worktree_parents(&mut sessions);
    let groups = snap
        .groups
        .iter()
        .map(|g| GroupView { id: g.id.clone(), name: g.name.clone(), torn_off: overlay.torn_off.contains(&g.id), collapsed: overlay.collapsed.contains(&g.id) })
        .collect();
    let layouts: BTreeMap<String, Layout> = overlay.layouts.iter().map(|(k, l)| (scope_key_from_engine(k), layout_from_core(l))).collect();
    UiModel {
        group_mode: match overlay.view {
            EngineView::Rail => GroupMode::Rail,
            EngineView::Headers => GroupMode::Headers,
            EngineView::Flat => GroupMode::Flat,
        },
        rail: overlay.rail_tab.clone().map_or(Scope::All, Scope::Group),
        layouts,
        active: overlay.focused.clone(),
        inspector: overlay.inspector.map(inspector),
        inbox_panel: InboxPanel {
            open: overlay.inbox_open,
            height: overlay.inbox_height.filter(|h| h.is_finite()).unwrap_or(csm_ui::theme::size::INBOX_DEFAULT_H),
        },
        inspector_width: overlay.inspector_width.filter(|w| w.is_finite()),
        folders: folders(&sessions),
        windows: overlay.windows.clone(),
        open_with: snap
            .open_with
            .iter()
            .map(|e| OpenWithEntryView {
                id: e.id.clone(),
                label: e.label.clone(),
                executable: e.executable.clone(),
                program: e.program.clone(),
                local_args: e.local_args.clone(),
                wsl_args: e.wsl_args.clone(),
                ssh_args: e.ssh_args.clone(),
                is_default: e.is_default,
            })
            .collect(),
        recently_closed: snap.recently_closed.iter().map(|c| ClosedSessionView { name: c.name.clone(), subtitle: c.subtitle.clone(), command: c.command.clone() }).collect(),
        theme,
        now_ms: u64::try_from(now_ms).unwrap_or(0),
        sessions,
        groups,
        ..UiModel::default()
    }
}

/// The facts the overlay checks a view call against: the host's groups and sessions, and this
/// client's own theme list.
pub fn facts(snap: Option<&WireSnapshot>, themes: &[ThemeFact]) -> ViewFacts {
    let Some(snap) = snap else { return ViewFacts::default().with_themes(themes.to_vec()) };
    ViewFacts {
        groups: snap.groups.iter().map(|g| g.id.clone()).collect(),
        sessions: snap.sessions.iter().map(|s| SessionFact { id: s.id.clone(), group: s.group_id.clone(), asleep: s.asleep }).collect(),
        themes: themes.to_vec(),
    }
}

/// Seeds a client that has no saved view state with the host's rail, view, focus and collapse
/// state. After that the client keeps its own.
pub fn seed_overlay(snap: &WireSnapshot, overlay: &mut ViewOverlay) {
    overlay.view = wire_view(snap.view);
    overlay.rail_tab = snap.rail_tab.clone();
    overlay.focused = snap.focused.clone();
    overlay.inbox_open = snap.inbox_open;
    overlay.inbox_height = snap.inbox_height;
    overlay.inspector_width = snap.inspector_width;
    overlay.collapsed = snap.groups.iter().filter(|g| !g.expanded).map(|g| g.id.clone()).collect();
    overlay.torn_off = snap.groups.iter().filter(|g| g.torn_off).map(|g| g.id.clone()).collect();
}

/// A host event as the engine's event type (the UI's `on_event` takes that). `None` for an event
/// this client does not show, or one that belongs to the host alone: a window show, the host's
/// test notification, its quit (`QuitReady`: a remote window disconnects, it does not quit), its
/// clipboard (OSC 52 is not routed to a laptop yet) and its settings (each client keeps its own
/// preferences, so a host's `SettingChanged` would rewrite this laptop's window).
pub fn event(e: &WireEvent) -> Option<Event> {
    Some(match e {
        WireEvent::SessionChanged { session_id } => Event::SessionChanged { session_id: session_id.clone() },
        WireEvent::SessionRemoved { session_id } => Event::SessionRemoved { session_id: session_id.clone() },
        WireEvent::LayoutChanged => Event::LayoutChanged,
        WireEvent::InboxChanged => Event::InboxChanged,
        WireEvent::FocusRequested { session_id } => Event::FocusRequested { session_id: session_id.clone() },
        WireEvent::Toast { message, msg } => Event::Toast { message: message.clone(), msg: msg.clone() },
        WireEvent::ConsentRequested { request } => Event::ConsentRequested { request: request.clone() },
        WireEvent::ConsentResolved { request_id } => Event::ConsentResolved { request_id: *request_id },
        WireEvent::Error { message, msg } => Event::Error { message: message.clone(), msg: msg.clone() },
        WireEvent::QuitProgress { session_id, phase, elapsed_ms } => Event::QuitProgress { session_id: session_id.clone(), phase: phase.clone(), elapsed_ms: *elapsed_ms },
        WireEvent::ScreenChanged { instance } => Event::ScreenChanged { instance: instance.clone() },
        WireEvent::ScreenFocusRequested { instance } => Event::ScreenFocusRequested { instance: instance.clone() },
        _ => return None,
    })
}

/// A host's answer as the engine's reply type.
pub fn reply(o: Outcome) -> Reply {
    match o {
        Outcome::Ok { message, data } => Ok(ToolOutput::new(message, data)),
        Outcome::Err { kind, message } => Err(match kind {
            ErrorKind::UnknownTool => ToolError::UnknownTool(message),
            ErrorKind::InvalidParams => ToolError::InvalidParams(message),
            ErrorKind::NotFound => ToolError::NotFound(message),
            ErrorKind::Refused | ErrorKind::Forbidden => ToolError::Refused(message),
            ErrorKind::Declined => ToolError::Declined(message),
            ErrorKind::Failed => ToolError::Failed(message),
            ErrorKind::TimedOut => ToolError::TimedOut(message),
        }),
    }
}

/// The reply for a call whose answer will never come (the connection ended, or it is not up).
pub fn lost(why: &str) -> Reply {
    Err(ToolError::Failed(why.to_string()))
}

/// The host's `tool_list` rows (`id`, `title`, `summary`, `toolset`, `effects`) as tool infos. The
/// schema is not in `tool_list`, so every tool has `Value::Null` here. Rows that do not parse are
/// skipped.
pub fn tools(data: &Value) -> Vec<ToolInfo> {
    let Some(rows) = data.as_array() else { return Vec::new() };
    rows.iter()
        .filter_map(|r| {
            let toolset: Toolset = serde_json::from_value(r.get("toolset")?.clone()).ok()?;
            let effects = effects(r.get("effects")?)?;
            Some(ToolInfo {
                id: r.get("id")?.as_str()?.to_owned(),
                title: r.get("title")?.as_str()?.to_owned(),
                summary: r.get("summary")?.as_str()?.to_owned(),
                toolset,
                effects,
                input_schema: Value::Null,
            })
        })
        .collect()
}

/// The effects a host row declares. The host writes them as flag names joined with `|`; an
/// unknown name, or a bit this client does not know, means "every effect": the tool is then
/// forwarded to the host rather than taken as UI-only.
fn effects(v: &Value) -> Option<Effects> {
    match v {
        Value::Number(n) => Some(Effects::from_bits_retain(u16::try_from(n.as_u64()?).ok()?)),
        Value::String(s) => {
            let mut out = Effects::empty();
            for part in s.split('|').map(str::trim).filter(|p| !p.is_empty()) {
                match Effects::from_name(part) {
                    Some(flag) => out |= flag,
                    None => return Some(Effects::all()),
                }
            }
            Some(out)
        }
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_host_status_has_a_ui_status_and_an_exited_process_is_idle() {
        assert_eq!(status(WireStatus::NeedsYouApproval), Status::Approval);
        assert_eq!(status(WireStatus::NeedsYouQuestion), Status::Question);
        assert_eq!(status(WireStatus::DoneUnseen), Status::Done);
        assert_eq!(status(WireStatus::Asleep), Status::Asleep);
        assert_eq!(status(WireStatus::Exited), Status::Idle);
    }

    #[test]
    fn a_host_error_keeps_its_kind() {
        let kinds = [
            (ErrorKind::UnknownTool, "unknown"),
            (ErrorKind::InvalidParams, "bad"),
            (ErrorKind::NotFound, "missing"),
            (ErrorKind::Refused, "refused"),
            (ErrorKind::Declined, "declined"),
            (ErrorKind::Failed, "failed"),
            (ErrorKind::TimedOut, "slow"),
            (ErrorKind::Forbidden, "forbidden"),
        ];
        for (kind, message) in kinds {
            let err = reply(Outcome::Err { kind, message: message.into() }).unwrap_err();
            assert!(err.to_string().contains(message), "{kind:?} keeps its message");
        }
        assert!(matches!(reply(Outcome::Err { kind: ErrorKind::Forbidden, message: String::new() }), Err(ToolError::Refused(_))));
        let ok = reply(Outcome::Ok { message: "done".into(), data: json!({"a": 1}) }).unwrap();
        assert_eq!(ok.message, "done");
        assert_eq!(ok.data, json!({"a": 1}));
        assert!(lost("gone").is_err());
    }

    fn wire_run(phase: RunPhase, started_ms: Option<i64>, ended_ms: Option<i64>) -> WireRun {
        WireRun {
            id: "r".into(),
            label: "test".into(),
            command_line: "cargo test".into(),
            is_default: false,
            mode: "process".into(),
            post_run_url: None,
            phase,
            exit_code: None,
            started_ms,
            ended_ms,
        }
    }

    #[test]
    fn extreme_host_times_never_overflow_the_duration() {
        // A hostile office can send any i64 for started_ms / ended_ms. None of
        // these may panic (debug) or wrap into garbage (release).
        let extremes = [i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX];
        for a in extremes {
            for b in extremes {
                let view = run(&wire_run(RunPhase::Ok, Some(a), Some(b)), 0);
                assert!(view.detail.starts_with("passed"), "{a} .. {b}: {}", view.detail);
                let view = run(&wire_run(RunPhase::Running, Some(a), None), b);
                assert!(view.detail.starts_with("running"), "{a} .. now {b}: {}", view.detail);
            }
        }
        // A run that ended before it started shows no negative time.
        let backwards = wire_run(RunPhase::Ok, Some(100_000), Some(0));
        assert_eq!(run(&backwards, 0).detail, "passed · exit 0 · 0 s");
        // The largest possible span is shown in hours, not wrapped.
        let huge = run(&wire_run(RunPhase::Ok, Some(i64::MIN), Some(i64::MAX)), 0);
        assert!(huge.detail.ends_with(" h"), "{}", huge.detail);
        assert_eq!(took(i64::MAX), format!("{} h", (i64::MAX / 1000) / 3600));
        assert_eq!(took(i64::MIN), "0 s");
    }

    #[test]
    fn effects_are_read_from_flag_names_and_an_unknown_flag_means_every_effect() {
        assert_eq!(effects(&json!("IDEMPOTENT")), Some(Effects::IDEMPOTENT));
        assert_eq!(effects(&json!("CHANGES_UI_STATE | IDEMPOTENT")), Some(Effects::CHANGES_UI_STATE | Effects::IDEMPOTENT));
        assert_eq!(effects(&json!("")), Some(Effects::empty()));
        assert_eq!(effects(&json!("SOMETHING_NEW")), Some(Effects::all()), "forwarded, not taken as UI-only");
        assert_eq!(effects(&json!(2)), Some(Effects::CHANGES_UI_STATE));
        assert_eq!(effects(&json!(null)), None);
    }

    #[test]
    fn the_tool_list_rows_become_tool_infos_and_bad_rows_are_skipped() {
        let data = json!([
            {"id": "view_set", "title": "View", "summary": "s", "toolset": "core", "effects": "CHANGES_UI_STATE | IDEMPOTENT"},
            {"id": "broken", "title": "x", "summary": "s", "toolset": "no_such_set", "effects": "IDEMPOTENT"},
            {"title": "no id"},
        ]);
        let list = tools(&data);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, "view_set");
        assert_eq!(list[0].toolset, Toolset::Core);
        assert_eq!(list[0].effects, Effects::CHANGES_UI_STATE | Effects::IDEMPOTENT);
        assert!(tools(&json!({"not": "a list"})).is_empty());
    }

    #[test]
    fn host_events_map_to_the_ui_events_and_unknown_ones_are_dropped() {
        let e = event(&WireEvent::Toast { message: "hi".into(), msg: None });
        assert_eq!(e, Some(Event::Toast { message: "hi".into(), msg: None }));
        // A keyed message keeps its key across the link, so the laptop's window can translate it.
        let msg = csm_peer_proto::WireMessage::new("toast.copied_by", &["Odulodo"], "Copied to the clipboard by Odulodo");
        let keyed = WireEvent::Toast { message: "Copied to the clipboard by Odulodo".into(), msg: Some(msg.clone()) };
        assert_eq!(event(&keyed), Some(Event::Toast { message: "Copied to the clipboard by Odulodo".into(), msg: Some(msg) }));
        assert_eq!(event(&WireEvent::FocusRequested { session_id: "s".into() }), Some(Event::FocusRequested { session_id: "s".into() }));
        assert_eq!(event(&WireEvent::ConsentResolved { request_id: 7 }), Some(Event::ConsentResolved { request_id: 7 }));
    }

    /// The office's own window, quit and settings events never reach the laptop's window: a window
    /// show, the test notification, the quit (a remote window disconnects), the clipboard and a
    /// setting would rewrite this laptop's own state.
    #[test]
    fn the_office_cannot_show_test_or_change_this_laptops_window() {
        for e in [
            WireEvent::WindowShowRequested,
            WireEvent::NotificationTestRequested,
            WireEvent::QuitReady,
            WireEvent::ClipboardOffered { session_id: "s".into() },
            WireEvent::SettingChanged { key: "ZoomPercent".into(), value: serde_json::json!(150) },
            WireEvent::NewSessionRequested { folder: Some("/work".into()) },
        ] {
            assert_eq!(event(&e), None, "{e:?} is not applied to a remote window");
        }
    }

    #[test]
    fn the_inspector_width_is_the_clients_own_not_the_offices() {
        // The office's snapshot says 300; this client dragged its own inspector to 420.
        let snap = WireSnapshot { inspector_width: Some(300.0), ..WireSnapshot::default() };
        let mut overlay = ViewOverlay::default();
        assert_eq!(model(&snap, &overlay, ThemeKind::Mocha, 0).inspector_width, None, "a new client starts without a width");
        seed_overlay(&snap, &mut overlay);
        assert_eq!(overlay.inspector_width, Some(300.0), "the first snapshot seeds the width once");
        overlay.inspector_width = Some(420.0);
        assert_eq!(model(&snap, &overlay, ThemeKind::Mocha, 0).inspector_width, Some(420.0), "the client's own width wins");
    }
}
