//! A profile's status rules read the screen about once a second, but not a screen that did not
//! change. Its own test binary: the read counter is process-wide.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use common::{H, test_app};
use serde_json::json;

const DEMO: &str = r#"
[addon]
id = "demo"
name = "Demo pack"
version = "0.1.0"
description = "A demo pack"
api = 1
kind = "pack"

[[profile]]
name = "agent"
argv = ["demo-agent"]
status = [{ match = "Allow\\?", status = "needs_you_approval" }]
"#;

#[test]
fn an_unchanged_screen_is_not_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("addons").join("demo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("addon.toml"), DEMO).unwrap();
    let state = dir.path().join("state.json");
    let folder = dir.path().join("work");
    std::fs::create_dir_all(&folder).unwrap();
    let h = H::start(test_app(), move |o| {
        o.save_path = Some(state);
        o.restore_on_start = false;
    });
    h.wait_until("the add-on", |s| s.addons.len() == 1);
    let demo = h.ok("addon_list", json!({})).data["addons"][0].clone();
    h.ok("addon_enable", json!({"id": "demo", "version": demo["version"], "digest": demo["digest"]}));
    let id = h.ok("session_new", json!({"folder": folder.display().to_string(), "profile": "demo.agent", "focus": false})).data["id"]
        .as_str()
        .unwrap()
        .to_owned();
    h.wait_status(&id, csm_engine::Status::Idle);
    let pty = h.pty_of(&id);
    pty.emit(b"Allow? (y/n)\r\n");
    h.wait_status(&id, csm_engine::Status::NeedsYouApproval);
    // Let the read that saw it settle, then nothing changes on screen for three seconds.
    std::thread::sleep(Duration::from_millis(1200));
    let before = csm_engine::addons::screen_reads();
    std::thread::sleep(Duration::from_millis(3200));
    let idle_reads = csm_engine::addons::screen_reads() - before;
    eprintln!("screen reads in 3.2 s of an unchanged screen: {idle_reads}");
    assert_eq!(idle_reads, 0);
    // New output is read again and the rule follows it.
    pty.emit(b"\x1b[2J\x1b[Hworking\r\n");
    h.wait_status(&id, csm_engine::Status::Idle);
    assert!(csm_engine::addons::screen_reads() > before);
}
