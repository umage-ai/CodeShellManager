//! A reconnecting SSH session in the window (`ssh.reconnect`, docs/ssh-ports.md "Reconnect"): the
//! pane's card says "Reconnecting… (attempt n, next in 8 s)" and offers Reconnect now and Stop
//! retrying (both tool calls); the sidebar row's status line says the same; a held session says so.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use csm_ui::model::{Kind, ReconnectNote, Status, now_epoch_ms};
use csm_ui::theme::ThemeKind;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;

type H = Harness<'static, csm_ui::CsmApp>;

fn calls(h: &H, id: &str) -> Vec<serde_json::Value> {
    h.state().submitted().iter().filter(|c| c.id == id).map(|c| c.params.clone()).collect()
}

/// The demo with its active session made a reconnecting SSH session; returns its id and name.
fn app(note: ReconnectNote) -> (H, String, String) {
    let mut b = backend(ThemeKind::Mocha);
    let active = b.model_mut().active.clone().expect("the demo has an active session");
    let s = b.model_mut().sessions.iter_mut().find(|s| s.id == active).unwrap();
    s.kind = Kind::Ssh;
    s.status = Status::Starting;
    s.reconnect = Some(note);
    let name = s.name.clone();
    b.publish();
    let mut h = harness(app_with(b));
    settle(&mut h);
    (h, active, name)
}

#[test]
fn a_reconnecting_session_counts_down_and_offers_reconnect_now_and_stop() {
    let (mut h, id, name) = app(ReconnectNote { attempt: 3, next_at_ms: Some(now_epoch_ms() + 8_000), held: false });
    assert!(h.query_by_label_contains("Reconnecting\u{2026} (attempt 3, next in ").is_some(), "the pane's card says it");
    // The sidebar row paints its second line from the session's status text (and its tooltip).
    let s = h.state().model.sessions.iter().find(|s| s.id == id).unwrap();
    assert!(s.status_text().starts_with("Reconnecting\u{2026} (attempt 3, next in "), "{}", s.status_text());
    assert!(h.query_by_label_contains("It connects again by itself").is_some());
    h.get_by_label(&format!("Reconnect now {name}")).click();
    settle(&mut h);
    assert_eq!(calls(&h, "session_reconnect"), vec![json!({"session_id": id})]);
    h.get_by_label(&format!("Stop retrying {name}")).click();
    settle(&mut h);
    assert_eq!(calls(&h, "session_reconnect_stop"), vec![json!({"session_id": id})]);
}

#[test]
fn a_held_session_says_so_and_a_running_attempt_says_connecting() {
    let (h, _, _) = app(ReconnectNote { attempt: 2, next_at_ms: None, held: true });
    assert!(h.query_by_label_contains("Reconnect on hold (attempt 2)").is_some());
    assert!(h.query_by_label_contains("is holding it").is_some(), "the hint names the add-on's hold");
    let (h, _, _) = app(ReconnectNote { attempt: 4, next_at_ms: None, held: false });
    assert!(h.query_by_label_contains("Reconnecting\u{2026} (attempt 4, connecting)").is_some());
}

#[test]
fn the_status_line_is_the_one_the_core_writes() {
    let n = ReconnectNote { attempt: 3, next_at_ms: Some(10_000), held: false };
    assert_eq!(n.text(2_000), "Reconnecting\u{2026} (attempt 3, next in 8 s)");
    assert_eq!(n.text(20_000), csm_core::reconnect::status_line(3, Some(0), false), "an overdue attempt never shows a negative wait");
}
