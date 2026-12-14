//! The one-time "Star on GitHub" card (`star_nudge_answer`, the snapshot's `star_nudge`): shown
//! after a week of use in a run that saves state, answered only by the person, never in `--clean`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use common::{H, test_app};
use csm_core::star_nudge::{REPO_URL, StarNudge, day_of};
use csm_engine::{Caller, ToolError};
use serde_json::json;

fn today() -> i64 {
    day_of(SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as i64)
}

/// A saving engine whose state has `days_used` days of use, the last one yesterday; the URLs it
/// opened.
fn engine(days_used: u32, tweak: impl FnOnce(&mut csm_engine::StateOptions)) -> (H, Arc<Mutex<Vec<String>>>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let mut app = test_app();
    app.star_nudge = StarNudge { days_used, last_day: Some(today() - 1), ..StarNudge::default() };
    let opened = Arc::new(Mutex::new(Vec::new()));
    let log = opened.clone();
    let state = dir.path().join("state.json");
    let h = H::start(app, move |o| {
        o.save_path = Some(state);
        o.url_opener = Arc::new(move |u| log.lock().unwrap().push(u));
        tweak(o);
    });
    (h, opened, dir)
}

#[test]
fn the_seventh_day_of_use_shows_the_card() {
    let (h, _, _d) = engine(6, |_| {});
    h.wait_until("today counted, the card shown", |s| s.star_nudge);
}

#[test]
fn six_days_of_use_show_nothing() {
    let (h, _, _d) = engine(5, |_| {});
    h.ok("app_info", json!({}));
    assert!(!h.engine.view().star_nudge);
}

#[test]
fn star_opens_the_repository_once_and_never_asks_again() {
    let (h, opened, _d) = engine(6, |_| {});
    h.wait_until("the card", |s| s.star_nudge);
    let out = h.ok("star_nudge_answer", json!({"answer": "star"}));
    assert_eq!(out.data["url"], REPO_URL);
    assert_eq!(*opened.lock().unwrap(), vec![REPO_URL.to_owned()]);
    h.wait_until("the card gone", |s| !s.star_nudge);
}

#[test]
fn later_and_never_hide_the_card_and_open_nothing() {
    for answer in ["later", "never"] {
        let (h, opened, _d) = engine(6, |_| {});
        h.wait_until("the card", |s| s.star_nudge);
        h.ok("star_nudge_answer", json!({"answer": answer}));
        h.wait_until("the card gone", |s| !s.star_nudge);
        assert!(opened.lock().unwrap().is_empty(), "{answer} opens nothing");
    }
}

#[test]
fn an_mcp_client_cannot_answer_for_the_person() {
    let (h, opened, _d) = engine(6, |_| {});
    h.wait_until("the card", |s| s.star_nudge);
    let r = h.engine.call(Caller::External { client: "test-mcp".into(), session_id: None }, "star_nudge_answer", json!({"answer": "star"}));
    assert!(matches!(r, Err(ToolError::Refused(_))), "{r:?}");
    assert!(opened.lock().unwrap().is_empty());
    assert!(h.engine.view().star_nudge, "still the person's to answer");
}

#[test]
fn a_bad_answer_is_refused_and_changes_nothing() {
    let (h, _, _d) = engine(6, |_| {});
    h.wait_until("the card", |s| s.star_nudge);
    assert!(matches!(h.ui("star_nudge_answer", json!({"answer": "yes"})), Err(ToolError::InvalidParams(_))));
    assert!(h.engine.view().star_nudge);
}

#[test]
fn a_clean_run_never_counts_or_shows_it() {
    let (h, _, _d) = engine(6, |o| o.clean = true);
    h.ok("app_info", json!({}));
    assert!(!h.engine.view().star_nudge);
}

#[test]
fn the_answer_is_saved() {
    let (h, _, dir) = engine(6, |_| {});
    h.wait_until("the card", |s| s.star_nudge);
    h.ok("star_nudge_answer", json!({"answer": "never"}));
    let path = dir.path().join("state.json");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if let Ok(text) = std::fs::read_to_string(&path)
            && text.contains("\"Answered\": true")
        {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "state.json never recorded the answer");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
