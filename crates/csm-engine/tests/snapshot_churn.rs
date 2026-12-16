//! Output that changes nothing visible does not rebuild the snapshot: the snapshot version counts
//! builds.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::H;
use serde_json::json;

fn title(t: &str) -> Vec<u8> {
    format!("\x1b]0;{t}\x07").into_bytes()
}

#[test]
fn a_repeated_title_does_not_rebuild_the_snapshot() {
    let h = H::new();
    let id = h.session("cmd");
    let pty = h.pty_of(&id);
    pty.emit(&title("same"));
    h.wait_until("the title", |v| v.session(&id).and_then(|s| s.title.as_deref()) == Some("same"));
    // Every event queued before this call has been applied when it answers.
    h.ok("session_get", json!({"session_id": id}));
    let before = h.engine.view().version;
    for _ in 0..1000 {
        pty.emit(&title("same"));
    }
    h.ok("session_get", json!({"session_id": id}));
    let builds = h.engine.view().version - before;
    eprintln!("1000 identical titles: {builds} snapshot builds");
    assert!(builds <= 3, "{builds}");
    // A real change still shows.
    pty.emit(&title("other"));
    h.wait_until("the new title", |v| v.session(&id).and_then(|s| s.title.as_deref()) == Some("other"));
}

#[test]
fn a_repeated_cwd_and_git_push_do_not_rebuild_the_snapshot() {
    let h = H::new();
    let id = h.session("cmd");
    let pty = h.pty_of(&id);
    let burst = b"\x1b]7;file://host/C:/work\x07\x1b]9001;git-branch=main;git-dirty=1\x1b\\";
    pty.emit(burst);
    h.wait_until("the branch", |v| v.session(&id).and_then(|s| s.branch.as_deref()) == Some("main"));
    h.ok("session_get", json!({"session_id": id}));
    let before = h.engine.view().version;
    for _ in 0..300 {
        pty.emit(burst);
    }
    h.ok("session_get", json!({"session_id": id}));
    let builds = h.engine.view().version - before;
    eprintln!("300 identical cwd/git pushes: {builds} snapshot builds");
    assert!(builds <= 3, "{builds}");
}
