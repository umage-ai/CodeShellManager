//! An office nobody changes: a connected laptop's snapshot publisher stops looking every 50 ms
//! and waits for engine events, and a change still reaches the laptop at once. Alone in its
//! binary: it counts the process's publisher passes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::{Duration, Instant};

use common::*;
use csm_ui::backend::Backend as UiBackend;
use serde_json::json;

#[test]
fn an_idle_publisher_waits_for_events_and_a_change_still_arrives_at_once() {
    let office = Office::new();
    let (id, _pty, _handle) = office.session();
    let (mut b, _) = connect(&office, None, "Laptop");
    settle(&mut b, "the connection", |x| live(x) && x.model().sessions.iter().any(|s| s.id == id));
    // Still for longer than the publisher's idle threshold.
    std::thread::sleep(Duration::from_millis(2500));
    let before = csm_peer::publish_passes();
    std::thread::sleep(Duration::from_secs(1));
    let idle = csm_peer::publish_passes() - before;
    eprintln!("idle publisher: {idle} passes in one second");
    assert!(idle <= 6, "{idle} passes a second while nothing changes");

    let t = Instant::now();
    office.ui("session_rename", json!({"session_id": id, "name": "Changed"})).unwrap();
    settle(&mut b, "the new name", |x| x.model().sessions.iter().any(|s| s.id == id && s.name == "Changed"));
    let took = t.elapsed();
    eprintln!("a change after the quiet reached the laptop in {took:?}");
    assert!(took < Duration::from_millis(200), "{took:?}");
}
