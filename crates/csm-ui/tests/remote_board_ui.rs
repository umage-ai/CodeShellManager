//! A remote window's Board lists a session's Claude subagents and workflow runs, as the office's
//! own Board does. The report arrives as the wire type ([`csm_peer_proto::SubagentsReport`], the
//! same JSON as the core one); the card grows by its rows. Without it (an older office) the card
//! is the plain one. That the remote window's model carries the report is covered in
//! `csm-remote/tests/remote_board.rs`; this test covers the drawing, kept here because only
//! csm-ui uses egui.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use common::*;
use csm_ui::theme::ThemeKind;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;

/// The report as the office puts it in the wire snapshot: a workflow run with a running agent,
/// and a running agent outside the run.
fn wire_report() -> csm_peer_proto::SubagentsReport {
    let now = NOW_MS as i64;
    let agent = |id: &str, label: &str, run: Option<&str>| {
        json!({"id": id, "label": label, "kind": "workflow-subagent", "model": "sonnet", "run": run, "phase": "Build",
               "state": "running", "started_ms": now - 60_000, "last_ms": now - 2_000, "requests": 3, "tokens": 1200, "cost_usd": 0.1})
    };
    serde_json::from_value(json!({
        "agents": [agent("a1", "impl:core", Some("wf_a")), agent("a2", "Inventory the screens", None)],
        "runs": [{"id": "wf_a", "phases": [{"name": "Build", "done": 0, "total": 2, "running": 1}], "done": 0, "total": 2, "running": 1, "last_ms": now - 2_000}],
        "omitted": 0, "running": 2, "stale": 0, "done": 0, "total_tokens": 2400, "total_cost_usd": 0.2
    }))
    .unwrap()
}

/// The Board with `web` carrying the report the remote window read (or none).
fn board(report: Option<csm_peer_proto::SubagentsReport>) -> Harness<'static, csm_ui::CsmApp> {
    let report = report.map(|r| {
        Arc::new(serde_json::from_value::<csm_core::subagents::SubagentsReport>(serde_json::to_value(r).unwrap()).unwrap())
    });
    let mut b = backend(ThemeKind::Mocha);
    for s in &mut b.model_mut().sessions {
        if s.id == "web" {
            s.subagents = report.clone();
        }
    }
    b.publish();
    let mut app = app_with(b);
    app.ui.no_dialog_delay = true;
    let mut h = Harness::builder()
        .with_size(egui::vec2(1600.0, 900.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, app: &mut csm_ui::CsmApp| app.frame(ui), app);
    settle(&mut h);
    h.get_by_label("Layout: Board").click();
    settle(&mut h);
    h
}

#[test]
fn the_remote_board_lists_the_subagents_the_office_sends() {
    let plain = board(None).get_by_label("Agent: Odulodo.Web").rect().height();
    let h = board(Some(wire_report()));
    let with = h.get_by_label("Agent: Odulodo.Web").rect().height();
    // The run row and its running agent, plus the agent outside the run: three rows.
    let rows = (with - plain - csm_ui::theme::space::XS) / csm_ui::theme::size::BOARD_LINE;
    assert!((rows - 3.0).abs() < 0.01, "the card grew by {rows} rows ({plain} -> {with})");
    // The other cards are the plain ones.
    assert!((h.get_by_label("Agent: Odulodo").rect().height() - plain).abs() < 0.01);
}
