//! A remote window's Board lists a session's Claude subagents and workflow runs, as the office's
//! own Board does: the report travels in the wire snapshot (JSON, as the office sends it) and the
//! remote window reads it into its model ([`csm_remote::map::model`]). Without the report (an
//! older office) the session has none and the card is the plain one. The drawing is covered in
//! `csm-ui/tests/remote_board_ui.rs`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use csm_core::subagents::AgentState;
use csm_peer_proto::Snapshot as WireSnapshot;
use csm_ui::theme::ThemeKind;
use csm_ui::view_overlay::ViewOverlay;
use serde_json::{Value, json};

/// 2026-11-19 09:42 UTC, as the UI tests use.
const NOW_MS: u64 = 1_795_513_320_000;

/// The office's snapshot as it arrives: one Claude session `web`, with a running workflow run and
/// a running subagent when `with` (else the counts only, as an older office sends).
fn office_json(with: bool) -> Value {
    let now = NOW_MS as i64;
    let mut s = json!({
        "id": "web", "name": "Odulodo.Web", "kind": "local", "folder": "C:/GitHub/Odulodo.Web",
        "folder_short": "Odulodo.Web", "command": "claude", "group_id": "odulodo", "accent": "#89b4fa",
        "accent_override": false, "status": "working", "status_label": "Working", "live": true,
        "asleep": false, "git_dirty": false, "git_changes": 0, "git_busy": false, "is_claude": true,
        "reports_status": true, "remote_control": false, "project": "C:/GitHub/Odulodo.Web",
        "project_name": "Odulodo.Web", "runs": [], "open_with": [], "subagents_running": 2, "subagents_total": 2
    });
    if with {
        let agent = |id: &str, label: &str, run: Option<&str>| {
            json!({"id": id, "label": label, "kind": "workflow-subagent", "model": "sonnet", "run": run, "phase": "Build",
                   "state": "running", "started_ms": now - 60_000, "last_ms": now - 2_000, "requests": 3, "tokens": 1200, "cost_usd": 0.1})
        };
        s["subagents"] = json!({
            "agents": [agent("a1", "impl:core", Some("wf_a")), agent("a2", "Inventory the screens", None)],
            "runs": [{"id": "wf_a", "phases": [{"name": "Build", "done": 0, "total": 2, "running": 1}], "done": 0, "total": 2, "running": 1, "last_ms": now - 2_000}],
            "omitted": 0, "running": 2, "stale": 0, "done": 0, "total_tokens": 2400, "total_cost_usd": 0.2
        });
    }
    json!({"version": 7, "sessions": [s], "groups": [], "view": "rail", "layout_key": "__ALL__", "inbox": [], "inbox_open": true, "recently_closed": [], "open_with": []})
}

fn remote_report(with: bool) -> Option<std::sync::Arc<csm_core::subagents::SubagentsReport>> {
    let snap: WireSnapshot = serde_json::from_value(office_json(with)).unwrap();
    let remote = csm_remote::map::model(&snap, &ViewOverlay::default(), ThemeKind::Mocha, NOW_MS as i64);
    remote.session("web").and_then(|s| s.subagents.clone())
}

#[test]
fn the_remote_window_reads_the_subagents_the_office_sends() {
    let r = remote_report(true).expect("the remote model carries the report the office sent");
    let labels: Vec<&str> = r.agents.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(labels, ["impl:core", "Inventory the screens"]);
    assert!(r.agents.iter().all(|a| a.state == AgentState::Running));
    assert_eq!(r.agents[0].run.as_deref(), Some("wf_a"));
    assert_eq!(r.runs.len(), 1);
    assert_eq!(r.runs[0].phases[0].name, "Build");
    assert_eq!((r.running, r.total_tokens), (2, 2400));
}

#[test]
fn an_older_office_without_the_report_gives_a_plain_card() {
    assert!(remote_report(false).is_none());
}
