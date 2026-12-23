//! JSON round trips of the wire types, and the wire shape a peer reads.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use csm_peer_proto::{
    AgentState, ClosedView, Event, GroupInfo, GroupView, OpenWithEntry, OpenWithTarget, PhaseProgress, RunPhase, RunView, SessionView, Snapshot, Status,
    Subagent, SubagentsReport, WIRE_VERSION, WireMessage, WorkflowRun,
};
use serde_json::{Value, json};

fn session(id: &str, name: &str, status: Status, label: &str) -> SessionView {
    SessionView {
        id: id.into(),
        name: name.into(),
        kind: "local".into(),
        folder: format!("C:\\Github\\{name}"),
        folder_short: name.into(),
        annotation: None,
        owner_addon: None,
        command: "claude".into(),
        group_id: "g1".into(),
        accent: "#3b82f6".into(),
        accent_override: false,
        status,
        status_label: label.into(),
        progress: Some(40),
        status_message: Some("Editing parser.rs".into()),
        live: true,
        asleep: false,
        exit_code: None,
        branch: Some("main".into()),
        git_dirty: true,
        git_upstream: Some("origin/main".into()),
        git_ahead: Some(2),
        git_behind: Some(0),
        git_changes: 3,
        git_summary: Some("main → origin/main · ↑2 · 3 changed".into()),
        worktree_of: None,
        repo_root: Some("C:\\Github\\repo".into()),
        git_busy: false,
        title: Some("claude: parser".into()),
        is_claude: true,
        claude_session_id: Some("0f7c2a9e-1111-2222-3333-444455556666".into()),
        reports_status: true,
        remote_control: true,
        remote_control_url: Some("https://claude.ai/code/session_example".into()),
        last_activity_ms: Some(1_790_000_000_000),
        inbox_since_ms: Some(1_790_000_100_000),
        status_since_ms: Some(1_790_000_050_000),
        project: "repo:C:\\Github\\repo".into(),
        project_name: "repo".into(),
        backend: Some("bundled ConPTY".into()),
        runs: vec![
            RunView {
                id: "r1".into(),
                label: "Test".into(),
                command_line: "cargo test --workspace".into(),
                is_default: true,
                mode: "process".into(),
                post_run_url: Some("http://localhost:3000".into()),
                phase: RunPhase::Failed,
                exit_code: Some(101),
                started_ms: Some(1_790_000_000_000),
                ended_ms: Some(1_790_000_030_000),
            },
            RunView {
                id: "r2".into(),
                label: "Build".into(),
                command_line: "cargo build".into(),
                is_default: false,
                mode: "powershell".into(),
                post_run_url: None,
                phase: RunPhase::Idle,
                exit_code: None,
                started_ms: None,
                ended_ms: None,
            },
        ],
        open_with: vec![OpenWithTarget {
            entry_id: "vscode".into(),
            label: "VS Code".into(),
            program: "code.cmd".into(),
            is_default: true,
            command: "code.cmd \"C:\\Github\\repo\"".into(),
        }],
        subagents_running: 1,
        subagents_total: 4,
        subagents: None,
    }
}

/// A snapshot with every kind of row a client draws: a live Claude session, an idle shell, an
/// asleep session, one group, an inbox entry, a closed session and an Open with entry.
fn realistic() -> Snapshot {
    let mut asleep = session("s3", "docs", Status::Asleep, "Asleep");
    asleep.live = false;
    asleep.asleep = true;
    asleep.progress = None;
    asleep.status_message = None;
    asleep.runs.clear();
    Snapshot {
        version: 42,
        sessions: vec![session("s1", "repo", Status::NeedsYouApproval, "Needs you: approval"), session("s2", "shell", Status::Idle, "Idle"), asleep],
        groups: vec![GroupInfo { id: "g1".into(), name: "Work".into(), expanded: true, torn_off: false, session_count: 3, needs_you: 1, unseen: 0 }],
        view: GroupView::Rail,
        rail_tab: Some("g1".into()),
        layout_key: "g1".into(),
        inbox: vec!["s1".into()],
        focused: Some("s1".into()),
        inbox_open: true,
        inbox_height: Some(180.5),
        inspector_width: Some(420.0),
        recently_closed: vec![ClosedView { name: "old".into(), subtitle: "Ubuntu: src".into(), command: "wsl.exe -d Ubuntu".into() }],
        open_with: vec![OpenWithEntry {
            id: "vscode".into(),
            label: "VS Code".into(),
            executable: "code.cmd".into(),
            program: "code.cmd".into(),
            local_args: Some("--reuse-window".into()),
            wsl_args: None,
            ssh_args: None,
            is_default: true,
        }],
    }
}

#[test]
fn a_realistic_snapshot_round_trips_through_json() {
    let snap = realistic();
    let text = serde_json::to_string_pretty(&snap).unwrap();
    let back: Snapshot = serde_json::from_str(&text).unwrap();
    assert_eq!(back, snap);
    assert_eq!(back.session("s1").map(|s| s.status), Some(Status::NeedsYouApproval));
    assert!(back.session("nope").is_none());
}

#[test]
fn the_snapshot_json_has_the_engine_field_names_and_values() {
    let v: Value = serde_json::to_value(realistic()).unwrap();
    assert_eq!(v["version"], json!(42));
    assert_eq!(v["view"], json!("rail"));
    assert_eq!(v["inbox_height"], json!(180.5));
    let s1 = &v["sessions"][0];
    assert_eq!(s1["status"], json!("needs_you_approval"));
    assert_eq!(s1["status_label"], json!("Needs you: approval"));
    assert_eq!(s1["runs"][0]["phase"], json!("failed"));
    assert_eq!(s1["runs"][1]["phase"], json!("idle"));
    assert_eq!(s1["backend"], json!("bundled ConPTY"));
    assert_eq!(s1["open_with"][0]["command"], json!("code.cmd \"C:\\Github\\repo\""));
    assert_eq!(v["sessions"][2]["status"], json!("asleep"));
}

#[test]
fn every_status_and_group_view_has_its_engine_name() {
    let cases = [
        (Status::Starting, "starting"),
        (Status::Working, "working"),
        (Status::NeedsYouApproval, "needs_you_approval"),
        (Status::NeedsYouQuestion, "needs_you_question"),
        (Status::DoneUnseen, "done_unseen"),
        (Status::Error, "error"),
        (Status::Idle, "idle"),
        (Status::Asleep, "asleep"),
        (Status::Exited, "exited"),
    ];
    for (status, name) in cases {
        assert_eq!(serde_json::to_value(status).unwrap(), json!(name));
        assert_eq!(serde_json::from_value::<Status>(json!(name)).unwrap(), status);
    }
    for (view, name) in [(GroupView::Rail, "rail"), (GroupView::Headers, "headers"), (GroupView::Flat, "flat")] {
        assert_eq!(serde_json::from_value::<GroupView>(json!(name)).unwrap(), view);
    }
}

#[test]
fn every_event_reads_the_engine_tag_and_fields() {
    let cases = vec![
        (json!({"event": "session_changed", "session_id": "s1"}), Event::SessionChanged { session_id: "s1".into() }),
        (json!({"event": "layout_changed"}), Event::LayoutChanged),
        (json!({"event": "inbox_changed"}), Event::InboxChanged),
        (json!({"event": "toast", "message": "Started claude."}), Event::Toast { message: "Started claude.".into(), msg: None }),
        (json!({"event": "consent_resolved", "request_id": 9}), Event::ConsentResolved { request_id: 9 }),
        (
            json!({"event": "quit_progress", "session_id": "s1", "phase": "clean", "elapsed_ms": 800}),
            Event::QuitProgress { session_id: "s1".into(), phase: "clean".into(), elapsed_ms: 800 },
        ),
        (json!({"event": "quit_ready"}), Event::QuitReady),
        (json!({"event": "setting_changed", "key": "ui_zoom", "value": 1.1}), Event::SettingChanged { key: "ui_zoom".into(), value: json!(1.1) }),
        (json!({"event": "new_session_requested", "folder": "/work"}), Event::NewSessionRequested { folder: Some("/work".into()) }),
        (json!({"event": "screen_focus_requested", "instance": "i-1"}), Event::ScreenFocusRequested { instance: "i-1".into() }),
    ];
    for (text, expected) in cases {
        let got: Event = serde_json::from_value(text.clone()).unwrap();
        assert_eq!(got, expected, "{text}");
        assert_eq!(serde_json::to_value(&got).unwrap(), text, "{text} writes back");
    }
}

/// A keyed toast writes its key and values beside the English `message`; a producer with nothing
/// but text writes exactly the JSON it wrote before the field existed.
#[test]
fn a_keyed_toast_carries_its_key_and_still_reads_as_text() {
    let keyed = Event::Toast {
        message: "Copied to the clipboard by Odulodo".into(),
        msg: Some(WireMessage::new("toast.copied_by", &["Odulodo"], "Copied to the clipboard by Odulodo")),
    };
    let v = serde_json::to_value(&keyed).unwrap();
    // The whole shape, so a change to either side shows up here rather than in a remote window.
    assert_eq!(
        v,
        json!({
            "event": "toast",
            "message": "Copied to the clipboard by Odulodo",
            "msg": {
                "key": "toast.copied_by",
                "args": ["Odulodo"],
                "text": "Copied to the clipboard by Odulodo",
            },
        })
    );
    assert_eq!(v["msg"]["key"], "toast.copied_by");
    assert_eq!(v["msg"]["args"], json!(["Odulodo"]));
    assert_eq!(v["message"], "Copied to the clipboard by Odulodo");
    assert_eq!(serde_json::from_value::<Event>(v).unwrap(), keyed);
    // An empty field is left out, so a data-only message is as small as it was.
    let text_only = WireMessage::text("boom");
    assert_eq!(serde_json::to_value(&text_only).unwrap(), json!({"text": "boom"}));
    assert_eq!(serde_json::to_value(WireMessage::default()).unwrap(), json!({}));
}

/// Adding to an event is additive (`WIRE_VERSION` stays 1): a reader that never saw `msg` reads the
/// event whole, and a reader that sees a field it does not know ignores it instead of failing.
#[test]
fn a_toast_reads_with_a_missing_or_an_unknown_field() {
    // An older producer: no `msg` at all, exactly the JSON written before the field existed.
    let before = json!({"event": "toast", "message": "Started claude."});
    assert_eq!(
        serde_json::from_value::<Event>(before.clone()).unwrap(),
        Event::Toast { message: "Started claude.".into(), msg: None }
    );
    // A newer one: the keyed message plus a field this reader has not learned yet.
    let later = json!({
        "event": "toast",
        "message": "Copied to the clipboard by Odulodo",
        "msg": {
            "key": "toast.copied_by",
            "args": ["Odulodo"],
            "text": "Copied to the clipboard by Odulodo",
            "a_future_field": 7,
        },
        "another_future_field": [1, 2],
    });
    assert_eq!(
        serde_json::from_value::<Event>(later).unwrap(),
        Event::Toast {
            message: "Copied to the clipboard by Odulodo".into(),
            msg: Some(WireMessage::new("toast.copied_by", &["Odulodo"], "Copied to the clipboard by Odulodo")),
        }
    );
}

#[test]
fn a_newer_peer_may_add_fields_that_this_one_ignores() {
    let mut v = serde_json::to_value(realistic()).unwrap();
    v["a_future_field"] = json!([1, 2, 3]);
    v["sessions"][0]["a_future_session_field"] = json!({"x": true});
    let back: Snapshot = serde_json::from_value(v).unwrap();
    assert_eq!(back, realistic());
}

#[test]
fn the_wire_version_is_one() {
    assert_eq!(WIRE_VERSION, 1);
}

fn report() -> SubagentsReport {
    SubagentsReport {
        agents: vec![Subagent {
            id: "a1".into(),
            label: "review:core:1".into(),
            kind: "workflow-subagent".into(),
            model: Some("sonnet".into()),
            run: Some("wf_a".into()),
            phase: Some("Review".into()),
            state: AgentState::Running,
            started_ms: Some(1),
            last_ms: Some(2),
            requests: 3,
            tokens: 4000,
            cost_usd: Some(0.25),
        }],
        runs: vec![WorkflowRun {
            id: "wf_a".into(),
            phases: vec![PhaseProgress { name: "Review".into(), done: 0, total: 2, running: 1 }],
            done: 0,
            total: 2,
            running: 1,
            last_ms: Some(2),
        }],
        running: 1,
        total_tokens: 4000,
        total_cost_usd: 0.25,
        ..SubagentsReport::default()
    }
}

#[test]
fn the_subagent_report_travels_and_old_and_new_peers_still_read_each_other() {
    // A new office sends the report; a new laptop reads it back whole.
    let mut snap = realistic();
    snap.sessions[0].subagents = Some(report());
    let v = serde_json::to_value(&snap).unwrap();
    assert_eq!(v["sessions"][0]["subagents"]["agents"][0]["state"], json!("running"));
    assert_eq!(v["sessions"][0]["subagents"]["runs"][0]["phases"][0]["name"], json!("Review"));
    let back: Snapshot = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(back, snap);
    // No report: the field is left out, so an old laptop's JSON is unchanged.
    let plain = serde_json::to_value(realistic()).unwrap();
    assert!(plain["sessions"][0].get("subagents").is_none());
    // An old office (no field) reads as no report.
    let old: Snapshot = serde_json::from_value(plain).unwrap();
    assert_eq!(old.sessions[0].subagents, None);
    // A newer office's state reads as idle, and a report of another shape is dropped, not fatal.
    let mut newer = v.clone();
    newer["sessions"][0]["subagents"]["agents"][0]["state"] = json!("paused");
    let back: Snapshot = serde_json::from_value(newer).unwrap();
    assert_eq!(back.sessions[0].subagents.as_ref().map(|r| r.agents[0].state), Some(AgentState::Stale));
    let mut odd = v;
    odd["sessions"][0]["subagents"] = json!({"agents": "not a list"});
    let back: Snapshot = serde_json::from_value(odd).unwrap();
    assert_eq!(back.sessions[0].subagents, None);
    assert_eq!(back.sessions[0].subagents_total, 4);
}
