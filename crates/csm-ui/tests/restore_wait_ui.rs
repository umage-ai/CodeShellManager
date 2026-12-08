//! A restore in the window: a Claude session waiting for its launch slot (the stagger) says when
//! it starts, in its pane and on its sidebar row, and the title bar's pill counts the sessions that
//! started and says what is still waiting (never "done" while it shows).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use csm_ui::model::{RestoreProgress, Status, now_epoch_ms};
use csm_ui::theme::ThemeKind;
use egui_kittest::kittest::Queryable;

#[test]
fn a_session_waiting_for_its_slot_counts_down_in_its_pane_and_row() {
    let mut b = backend(ThemeKind::Mocha);
    let active = b.model_mut().active.clone().expect("the demo has an active session");
    let s = b.model_mut().sessions.iter_mut().find(|s| s.id == active).unwrap();
    s.status = Status::Starting;
    s.command = "claude".into();
    s.starts_at_ms = Some(now_epoch_ms() + 12_500);
    let name = s.name.clone();
    b.model_mut().restore = Some(RestoreProgress { done: 3, total: 9, current: None });
    b.publish();
    let mut h = harness(app_with(b));
    settle(&mut h);
    let s = h.state().model.sessions.iter().find(|s| s.id == active).unwrap().clone();
    // The row's second line and the pane's status pill are the session's status text.
    assert!(s.status_text().starts_with("Starting in 1"), "{}", s.status_text());
    assert!(h.query_by_label_contains(&format!("claude in {name} starts in 1")).is_some(), "the pane says when it starts");
    assert!(h.query_by_label_contains("Restoring 3 of 9").is_some(), "the pill counts started sessions");
    assert!(h.query_by_label_contains("1 waiting, starts in 1").is_some(), "the pill says what is waiting");
    assert!(h.query_by_label_contains("done").is_none(), "never \"done\" while restoring");
}

#[test]
fn the_remote_control_setting_is_a_tool_call_in_the_claude_sessions_section() {
    let mut h = harness(app_with(backend(ThemeKind::Mocha)));
    settle(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, csm_ui::Action::OpenSettings);
    h.state_mut().ui.settings.section = csm_ui::app::SettingsSection::Mcp;
    settle(&mut h);
    let set = |h: &egui_kittest::Harness<'static, csm_ui::CsmApp>| {
        h.state().submitted().iter().filter(|c| c.id == "settings_set").map(|c| c.params.clone()).collect::<Vec<_>>()
    };
    let before = set(&h).len();
    h.get_by_label_contains("Turn Remote Control back on when a session resumes").click();
    settle(&mut h);
    let after = set(&h);
    assert_eq!(after.len(), before + 1);
    assert_eq!(after[before]["key"], "ResumeRemoteControl");
    assert!(after[before]["value"].is_boolean());
}
