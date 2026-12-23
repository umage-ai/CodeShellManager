//! Conversions from the engine's read model and events to the owned wire types of
//! `csm-peer-proto`. Pure mapping: no I/O, no locks, no clock.
//!
//! This is the one place the two shapes meet. `csm-peer-proto` sits below the engine and cannot
//! name these types, so the `From` impls live here (the engine owns the source types). Every
//! field is copied by name; a test below serialises each engine value and checks the wire value
//! produces the same JSON, so a drift in either shape fails the build.

use csm_peer_proto as wire;

use crate::{ClosedView, Event, GroupInfo, GroupView, OpenWithTarget, OpenWithView, RunPhase, RunView, SessionView, Snapshot, Status};

impl From<Status> for wire::Status {
    fn from(s: Status) -> Self {
        match s {
            Status::Starting => wire::Status::Starting,
            Status::Working => wire::Status::Working,
            Status::NeedsYouApproval => wire::Status::NeedsYouApproval,
            Status::NeedsYouQuestion => wire::Status::NeedsYouQuestion,
            Status::DoneUnseen => wire::Status::DoneUnseen,
            Status::Error => wire::Status::Error,
            Status::Idle => wire::Status::Idle,
            Status::Asleep => wire::Status::Asleep,
            Status::Exited => wire::Status::Exited,
            // Not in the wire vocabulary (an older remote window would refuse an unknown status):
            // a remote window shows a reconnecting session as starting again, which it is.
            Status::Reconnecting => wire::Status::Starting,
        }
    }
}

impl From<GroupView> for wire::GroupView {
    fn from(v: GroupView) -> Self {
        match v {
            GroupView::Rail => wire::GroupView::Rail,
            GroupView::Headers => wire::GroupView::Headers,
            GroupView::Flat => wire::GroupView::Flat,
        }
    }
}

impl From<RunPhase> for wire::RunPhase {
    fn from(p: RunPhase) -> Self {
        match p {
            RunPhase::Idle => wire::RunPhase::Idle,
            RunPhase::Starting => wire::RunPhase::Starting,
            RunPhase::Running => wire::RunPhase::Running,
            RunPhase::Ok => wire::RunPhase::Ok,
            RunPhase::Failed => wire::RunPhase::Failed,
            RunPhase::Stopped => wire::RunPhase::Stopped,
        }
    }
}

impl From<&RunView> for wire::RunView {
    fn from(r: &RunView) -> Self {
        wire::RunView {
            id: r.id.clone(),
            label: r.label.clone(),
            command_line: r.command_line.clone(),
            is_default: r.is_default,
            mode: r.mode.to_owned(),
            post_run_url: r.post_run_url.clone(),
            phase: r.phase.into(),
            exit_code: r.exit_code,
            started_ms: r.started_ms,
            ended_ms: r.ended_ms,
        }
    }
}

impl From<&OpenWithTarget> for wire::OpenWithTarget {
    fn from(t: &OpenWithTarget) -> Self {
        wire::OpenWithTarget {
            entry_id: t.entry_id.clone(),
            label: t.label.clone(),
            program: t.program.clone(),
            is_default: t.is_default,
            command: t.command.clone(),
        }
    }
}

impl From<&OpenWithView> for wire::OpenWithEntry {
    fn from(e: &OpenWithView) -> Self {
        wire::OpenWithEntry {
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
}

impl From<&SessionView> for wire::SessionView {
    fn from(s: &SessionView) -> Self {
        wire::SessionView {
            id: s.id.clone(),
            name: s.name.clone(),
            kind: s.kind.to_owned(),
            folder: s.folder.clone(),
            folder_short: s.folder_short.clone(),
            annotation: s.annotation.clone(),
            owner_addon: s.owner_addon.clone(),
            command: s.command.clone(),
            group_id: s.group_id.clone(),
            accent: s.accent.clone(),
            accent_override: s.accent_override,
            status: s.status.into(),
            status_label: s.status_label.to_owned(),
            progress: s.progress,
            status_message: s.status_message.clone(),
            live: s.live,
            asleep: s.asleep,
            exit_code: s.exit_code,
            branch: s.branch.clone(),
            git_dirty: s.git_dirty,
            git_upstream: s.git_upstream.clone(),
            git_ahead: s.git_ahead,
            git_behind: s.git_behind,
            git_changes: s.git_changes,
            git_summary: s.git_summary.clone(),
            worktree_of: s.worktree_of.clone(),
            repo_root: s.repo_root.clone(),
            git_busy: s.git_busy,
            title: s.title.clone(),
            is_claude: s.is_claude,
            claude_session_id: s.claude_session_id.clone(),
            reports_status: s.reports_status,
            remote_control: s.remote_control,
            remote_control_url: s.remote_control_url.clone(),
            last_activity_ms: s.last_activity_ms,
            inbox_since_ms: s.inbox_since_ms,
            status_since_ms: s.status_since_ms,
            project: s.project.clone(),
            project_name: s.project_name.clone(),
            backend: s.backend.map(str::to_owned),
            runs: s.runs.iter().map(wire::RunView::from).collect(),
            open_with: s.open_with.iter().map(wire::OpenWithTarget::from).collect(),
            subagents_running: s.subagents_running,
            subagents_total: s.subagents_total,
            subagents: s.subagents.as_deref().map(subagents_report),
        }
    }
}

/// The Board's subagent report, field by field (the wire mirror has the same JSON).
fn subagents_report(r: &csm_core::subagents::SubagentsReport) -> wire::SubagentsReport {
    use csm_core::subagents::AgentState;
    wire::SubagentsReport {
        agents: r
            .agents
            .iter()
            .map(|a| wire::Subagent {
                id: a.id.clone(),
                label: a.label.clone(),
                kind: a.kind.clone(),
                model: a.model.clone(),
                run: a.run.clone(),
                phase: a.phase.clone(),
                state: match a.state {
                    AgentState::Running => wire::AgentState::Running,
                    AgentState::Stale => wire::AgentState::Stale,
                    AgentState::Done => wire::AgentState::Done,
                },
                started_ms: a.started_ms,
                last_ms: a.last_ms,
                requests: a.requests,
                tokens: a.tokens,
                cost_usd: a.cost_usd,
            })
            .collect(),
        runs: r
            .runs
            .iter()
            .map(|w| wire::WorkflowRun {
                id: w.id.clone(),
                phases: w.phases.iter().map(|p| wire::PhaseProgress { name: p.name.clone(), done: p.done, total: p.total, running: p.running }).collect(),
                done: w.done,
                total: w.total,
                running: w.running,
                last_ms: w.last_ms,
            })
            .collect(),
        omitted: r.omitted,
        running: r.running,
        stale: r.stale,
        done: r.done,
        total_tokens: r.total_tokens,
        total_cost_usd: r.total_cost_usd,
    }
}

impl From<&GroupInfo> for wire::GroupInfo {
    fn from(g: &GroupInfo) -> Self {
        wire::GroupInfo {
            id: g.id.clone(),
            name: g.name.clone(),
            expanded: g.expanded,
            torn_off: g.torn_off,
            session_count: g.session_count,
            needs_you: g.needs_you,
            unseen: g.unseen,
        }
    }
}

impl From<&ClosedView> for wire::ClosedView {
    fn from(c: &ClosedView) -> Self {
        wire::ClosedView { name: c.name.clone(), subtitle: c.subtitle.clone(), command: c.command.clone() }
    }
}

impl From<&Snapshot> for wire::Snapshot {
    fn from(s: &Snapshot) -> Self {
        wire::Snapshot {
            version: s.version,
            sessions: s.sessions.iter().map(wire::SessionView::from).collect(),
            groups: s.groups.iter().map(wire::GroupInfo::from).collect(),
            view: s.view.into(),
            rail_tab: s.rail_tab.clone(),
            layout_key: s.layout_key.clone(),
            inbox: s.inbox.clone(),
            focused: s.focused.clone(),
            inbox_open: s.inbox_open,
            inbox_height: s.inbox_height,
            inspector_width: s.inspector_width,
            recently_closed: s.recently_closed.iter().map(wire::ClosedView::from).collect(),
            open_with: s.open_with.iter().map(wire::OpenWithEntry::from).collect(),
        }
    }
}

impl From<&Event> for wire::Event {
    fn from(e: &Event) -> Self {
        match e {
            Event::SessionChanged { session_id } => wire::Event::SessionChanged { session_id: session_id.clone() },
            Event::SessionRemoved { session_id } => wire::Event::SessionRemoved { session_id: session_id.clone() },
            Event::LayoutChanged => wire::Event::LayoutChanged,
            Event::InboxChanged => wire::Event::InboxChanged,
            Event::FocusRequested { session_id } => wire::Event::FocusRequested { session_id: session_id.clone() },
            Event::Toast { message, msg } => wire::Event::Toast { message: message.clone(), msg: msg.clone() },
            Event::ConsentRequested { request } => wire::Event::ConsentRequested { request: request.clone() },
            Event::ConsentResolved { request_id } => wire::Event::ConsentResolved { request_id: *request_id },
            Event::Error { message, msg } => wire::Event::Error { message: message.clone(), msg: msg.clone() },
            Event::QuitProgress { session_id, phase, elapsed_ms } => {
                wire::Event::QuitProgress { session_id: session_id.clone(), phase: phase.clone(), elapsed_ms: *elapsed_ms }
            }
            Event::QuitReady => wire::Event::QuitReady,
            Event::WindowShowRequested => wire::Event::WindowShowRequested,
            Event::NotificationTestRequested => wire::Event::NotificationTestRequested,
            Event::ClipboardOffered { session_id } => wire::Event::ClipboardOffered { session_id: session_id.clone() },
            Event::ScreenChanged { instance } => wire::Event::ScreenChanged { instance: instance.clone() },
            Event::ScreenFocusRequested { instance } => wire::Event::ScreenFocusRequested { instance: instance.clone() },
            Event::SettingChanged { key, value } => wire::Event::SettingChanged { key: key.clone(), value: value.clone() },
            // The command is not sent: a remote window cannot be asked to open the dialog (`session_new_dialog`
            // refuses paired devices), and an older one would not know the field.
            Event::NewSessionRequested { folder, .. } => wire::Event::NewSessionRequested { folder: folder.clone() },
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    /// Every engine status, with its wire twin: the serde names must agree.
    #[test]
    fn every_status_serialises_like_the_engine() {
        let all = [
            Status::Starting,
            Status::Working,
            Status::NeedsYouApproval,
            Status::NeedsYouQuestion,
            Status::DoneUnseen,
            Status::Error,
            Status::Idle,
            Status::Asleep,
            Status::Exited,
        ];
        for s in all {
            let engine = serde_json::to_value(s).unwrap();
            let wire = serde_json::to_value(wire::Status::from(s)).unwrap();
            assert_eq!(engine, wire, "{s:?}");
            assert_eq!(engine, json!(s.id()), "{s:?} is its own id");
        }
        // The one engine status the wire does not carry goes as the nearest one it does.
        assert_eq!(wire::Status::from(Status::Reconnecting), wire::Status::Starting);
    }

    #[test]
    fn every_run_phase_serialises_like_the_engine() {
        for p in [RunPhase::Idle, RunPhase::Starting, RunPhase::Running, RunPhase::Ok, RunPhase::Failed, RunPhase::Stopped] {
            assert_eq!(serde_json::to_value(p).unwrap(), serde_json::to_value(wire::RunPhase::from(p)).unwrap(), "{p:?}");
        }
    }

    #[test]
    fn every_event_serialises_like_the_engine_and_reads_back() {
        let events = vec![
            Event::SessionChanged { session_id: "s1".into() },
            Event::SessionRemoved { session_id: "s1".into() },
            Event::LayoutChanged,
            Event::InboxChanged,
            Event::FocusRequested { session_id: "s1".into() },
            Event::Toast { message: "Started claude.".into(), msg: None },
            Event::ConsentRequested { request: json!({"tool": "session_send_text", "id": 4}) },
            Event::ConsentResolved { request_id: 4 },
            Event::Error { message: "boom".into(), msg: None },
            Event::Toast {
                message: "Copied to the clipboard by Odulodo".into(),
                msg: Some(csm_peer_proto::WireMessage::new(
                    csm_peer_proto::keys::COPIED_BY,
                    &["Odulodo"],
                    "Copied to the clipboard by Odulodo",
                )),
            },
            Event::QuitProgress { session_id: "s1".into(), phase: "forced".into(), elapsed_ms: 1500 },
            Event::QuitReady,
            Event::WindowShowRequested,
            Event::NotificationTestRequested,
            Event::ClipboardOffered { session_id: "s1".into() },
            Event::ScreenChanged { instance: "screen-1".into() },
            Event::ScreenFocusRequested { instance: "screen-1".into() },
            Event::SettingChanged { key: "ui_zoom".into(), value: json!(1.25) },
            Event::NewSessionRequested { folder: Some("/work".into()), command: None, filled_by: None },
            Event::NewSessionRequested { folder: None, command: None, filled_by: None },
        ];
        for e in &events {
            let engine: Value = serde_json::to_value(e).unwrap();
            let converted = wire::Event::from(e);
            assert_eq!(engine, serde_json::to_value(&converted).unwrap(), "{e:?}");
            let back: wire::Event = serde_json::from_value(engine).unwrap();
            assert_eq!(back, converted, "{e:?} reads back");
        }
    }

    /// The Board's subagent report goes over as the same JSON the engine's own report has, so a
    /// remote window's Board lists what the office's does.
    #[test]
    fn the_subagent_report_serialises_like_the_engine() {
        use csm_core::subagents::{AgentState, PhaseProgress, Subagent, SubagentsReport, WorkflowRun};
        let agent = |id: &str, state| Subagent {
            id: id.into(),
            label: format!("label {id}"),
            kind: "workflow-subagent".into(),
            model: Some("sonnet".into()),
            run: Some("wf".into()),
            phase: Some("Build".into()),
            state,
            started_ms: Some(10),
            last_ms: None,
            requests: 2,
            tokens: 300,
            cost_usd: None,
        };
        let r = SubagentsReport {
            agents: vec![agent("a", AgentState::Running), agent("b", AgentState::Stale), agent("c", AgentState::Done)],
            runs: vec![WorkflowRun {
                id: "wf".into(),
                phases: vec![PhaseProgress { name: "Build".into(), done: 1, total: 3, running: 1 }],
                done: 1,
                total: 3,
                running: 1,
                last_ms: Some(20),
            }],
            omitted: 1,
            running: 1,
            stale: 1,
            done: 1,
            total_tokens: 900,
            total_cost_usd: 0.5,
        };
        assert_eq!(serde_json::to_value(&r).unwrap(), serde_json::to_value(subagents_report(&r)).unwrap());
    }
}
