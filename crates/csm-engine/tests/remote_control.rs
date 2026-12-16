//! Claude Code Remote Control end to end: the transcript reader sees Claude's `bridge_status` line
//! and the session reports `remote_control` (with its link) through `session_list` /
//! `session_get`; a disconnect line, or the process ending, turns it off; a line from before the
//! process started and garbage do not turn it on.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{H, test_app};
use csm_engine::csm_index::{Index, IndexOptions};
use csm_engine::{ClaudeRoots, IndexSetting};
use serde_json::json;

const URL: &str = "https://claude.ai/code/session_01W2nwy51AsMgseViHRgKABa";

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64
}

fn iso(ms: i64) -> String {
    csm_core::time::Timestamp::from_epoch_ms(ms).as_str().to_owned()
}

fn harness(root: &Path) -> H {
    let roots = vec![root.to_path_buf()];
    H::start(test_app(), move |o| {
        o.index = IndexSetting::Handle(Index::start(IndexOptions::memory()).unwrap());
        o.claude_roots = ClaudeRoots::Dirs(roots);
        o.usage_poll = Duration::from_millis(40);
    })
}

fn transcript_for(root: &Path, cid: &str) -> PathBuf {
    let dir = root.join("projects").join("C--work-shop");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(format!("{cid}.jsonl"))
}

fn on_line(ts: i64, url: &str) -> String {
    json!({"type": "system", "subtype": "bridge_status", "content": format!("/remote-control is active \u{b7} Continue here, on your phone, or at {url}"),
        "url": url, "isMeta": false, "timestamp": iso(ts), "cwd": "C:\\work\\shop"})
    .to_string()
        + "\n"
}

fn off_line(ts: i64) -> String {
    json!({"type": "system", "subtype": "local_command", "content": "<local-command-stdout>Remote Control disconnected.</local-command-stdout>",
        "level": "info", "timestamp": iso(ts)})
    .to_string()
        + "\n"
}

fn append(path: &Path, text: &str) {
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
    f.write_all(text.as_bytes()).unwrap();
}

/// A marker line the reader has certainly seen once the usage tools count it.
fn marker(ts: i64, id: &str) -> String {
    json!({"type": "assistant", "timestamp": iso(ts), "message": {"id": id, "model": "claude-opus-5-5", "usage": {"input_tokens": 1}}}).to_string() + "\n"
}

/// Waits until the reader has read the marker: its context fill (`usage_context` answers it with
/// the Claude usage add-on off, as here: Remote Control does not need the add-on).
fn read_through(h: &H, id: &str, fill: u64) {
    let deadline = std::time::Instant::now() + Duration::from_secs(15);
    let filled = || {
        let out = h.ok("usage_context", json!({}));
        out.data["sessions"].as_array().unwrap().iter().any(|s| s["session_id"] == json!(id) && s["context"]["fill_tokens"] == fill)
    };
    while !filled() {
        assert!(std::time::Instant::now() < deadline, "the reader did not get to a fill of {fill}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn remote_control_follows_the_transcript_and_the_process() {
    let root = tempfile::tempdir().unwrap();
    let h = harness(root.path());
    let id = h.session("claude");
    let v = h.wait_until("an id", |v| v.session(&id).is_some_and(|s| s.claude_session_id.is_some() && s.live));
    let cid = v.session(&id).unwrap().claude_session_id.clone().unwrap();
    let path = transcript_for(root.path(), &cid);
    let now = now_ms();

    // From an earlier run of the conversation (before this process started), plus garbage: off.
    append(&path, &on_line(now - 3_600_000, URL));
    append(&path, "{\"type\":\"system\",\"subtype\":\"bridge_status\",\"url\":42}\n{broken\n\u{1b}]8;;\u{7}\n");
    append(&path, &json!({"type": "system", "subtype": "bridge_status", "url": URL}).to_string());
    append(&path, "\n");
    append(&path, &marker(now, "m1"));
    read_through(&h, &id, 1);
    std::thread::sleep(Duration::from_millis(150));
    let s = h.ok("session_get", json!({"session_id": id}));
    assert_eq!(s.data["session"]["remote_control"], false, "{}", s.data["session"]);

    // Turned on in this run: on, with the link.
    append(&path, &on_line(now_ms() + 10, URL));
    let v = h.wait_until("remote control on", |v| v.session(&id).is_some_and(|s| s.remote_control));
    assert_eq!(v.session(&id).unwrap().remote_control_url.as_deref(), Some(URL));
    let list = h.ok("session_list", json!({}));
    let row = list.data.as_array().unwrap().iter().find(|r| r["id"] == json!(id)).unwrap().clone();
    assert_eq!(row["remote_control"], true);
    assert_eq!(row["remote_control_url"], URL);

    // Disconnected: off.
    append(&path, &off_line(now_ms() + 20));
    h.wait_until("remote control off", |v| v.session(&id).is_some_and(|s| !s.remote_control && s.remote_control_url.is_none()));

    // On again, with a link that is not http(s): on, without a link.
    append(&path, &on_line(now_ms() + 30, "javascript:alert(1)"));
    let v = h.wait_until("on without a link", |v| v.session(&id).is_some_and(|s| s.remote_control));
    assert_eq!(v.session(&id).unwrap().remote_control_url, None);

    // The process ends: off.
    h.pty_of(&id).exit(Some(0));
    h.wait_until("off with the process", |v| v.session(&id).is_some_and(|s| !s.remote_control));
}

#[test]
fn a_shell_session_never_reports_remote_control() {
    let root = tempfile::tempdir().unwrap();
    let h = harness(root.path());
    let id = h.session("pwsh");
    h.wait_until("live", |v| v.session(&id).is_some_and(|s| s.live));
    let s = h.ok("session_get", json!({"session_id": id}));
    assert_eq!(s.data["session"]["remote_control"], false);
    assert_eq!(s.data["session"]["remote_control_url"], serde_json::Value::Null);
}

/// Claude's live per-process file, `<config dir>/sessions/<pid>.json`.
fn sessions_file(root: &Path, pid: u32, cid: &str, started_ms: i64, bridge: Option<&str>) {
    let dir = root.join("sessions");
    std::fs::create_dir_all(&dir).unwrap();
    let mut v = json!({"pid": pid, "sessionId": cid, "cwd": "C:/work/shop", "startedAt": started_ms, "version": "2.1.332", "kind": "interactive", "status": "idle"});
    if let Some(b) = bridge {
        v["bridgeSessionId"] = json!(b);
    }
    std::fs::write(dir.join(format!("{pid}.json")), v.to_string()).unwrap();
    // Claude keeps other files in the folder; they are not read.
    std::fs::write(dir.join(format!("{pid}.abc123.key")), "not json").unwrap();
}

#[test]
fn a_resumed_session_is_marked_from_claudes_sessions_file() {
    let root = tempfile::tempdir().unwrap();
    let h = harness(root.path());
    let id = h.session("claude");
    let v = h.wait_until("an id", |v| v.session(&id).is_some_and(|s| s.claude_session_id.is_some() && s.live));
    let cid = v.session(&id).unwrap().claude_session_id.clone().unwrap();
    let path = transcript_for(root.path(), &cid);
    let now = now_ms();

    // The transcript only has the line of an earlier run: not on by the transcript rule.
    append(&path, &on_line(now - 3_600_000, "https://claude.ai/code/session_old"));
    append(&path, &marker(now, "m1"));
    read_through(&h, &id, 1);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(h.ok("session_get", json!({"session_id": id})).data["session"]["remote_control"], false);

    // The resumed process reconnected silently: its sessions file says so.
    sessions_file(root.path(), 4242, &cid, now_ms(), Some("session_01RESUMEDabc"));
    let v = h.wait_until("on from the sessions file", |v| v.session(&id).is_some_and(|s| s.remote_control));
    assert_eq!(v.session(&id).unwrap().remote_control_url.as_deref(), Some("https://claude.ai/code/session_01RESUMEDabc"));

    // Remote Control turned off: the file loses its bridge id.
    sessions_file(root.path(), 4242, &cid, now_ms(), None);
    h.wait_until("off from the sessions file", |v| v.session(&id).is_some_and(|s| !s.remote_control && s.remote_control_url.is_none()));

    // The process ends: off, whatever the file says.
    sessions_file(root.path(), 4242, &cid, now_ms(), Some("session_01RESUMEDabc"));
    h.wait_until("on again", |v| v.session(&id).is_some_and(|s| s.remote_control));
    h.pty_of(&id).exit(Some(0));
    h.wait_until("off with the process", |v| v.session(&id).is_some_and(|s| !s.remote_control));
}

#[test]
fn a_stale_sessions_file_is_ignored_and_the_transcript_rule_applies() {
    let root = tempfile::tempdir().unwrap();
    let h = harness(root.path());
    let id = h.session("claude");
    let v = h.wait_until("an id", |v| v.session(&id).is_some_and(|s| s.claude_session_id.is_some() && s.live));
    let cid = v.session(&id).unwrap().claude_session_id.clone().unwrap();
    let path = transcript_for(root.path(), &cid);
    let now = now_ms();

    // A file from a process that started an hour ago (a crashed earlier run): not this one.
    sessions_file(root.path(), 111, &cid, now - 3_600_000, Some("session_01STALEabc"));
    append(&path, &marker(now, "m1"));
    read_through(&h, &id, 1);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.ok("session_get", json!({"session_id": id})).data["session"]["remote_control"], false);

    // The transcript rule still works beside it.
    append(&path, &on_line(now_ms() + 10, URL));
    let v = h.wait_until("on from the transcript", |v| v.session(&id).is_some_and(|s| s.remote_control));
    assert_eq!(v.session(&id).unwrap().remote_control_url.as_deref(), Some(URL));
}

// ── Remembered across runs: Settings "Turn Remote Control back on when a session resumes" ──

fn harness_forgetting_after(root: &Path, forget: Duration) -> H {
    let roots = vec![root.to_path_buf()];
    H::start(test_app(), move |o| {
        o.index = IndexSetting::Handle(Index::start(IndexOptions::memory()).unwrap());
        o.claude_roots = ClaudeRoots::Dirs(roots);
        o.usage_poll = Duration::from_millis(40);
        o.remote_control_forget_after = forget;
    })
}

fn was_on(h: &H, id: &str) -> bool {
    h.ok("session_get", json!({"session_id": id})).data["config"]["remote_control_was_on"].as_bool().unwrap()
}

fn wait_was_on(h: &H, id: &str, want: bool) {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while was_on(h, id) != want {
        assert!(std::time::Instant::now() < deadline, "remote_control_was_on never became {want}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The command line the session's newest process got (on Windows the last argv element is the
/// whole `pwsh -Command` payload; elsewhere the `sh -c` one).
fn launched_line(h: &H, id: &str) -> String {
    h.pty_of(id).argv.last().cloned().unwrap_or_default()
}

/// Restarts a session and waits for its new process.
fn restart(h: &H, id: &str) {
    let before = h.pty_count();
    h.ok("session_restart", json!({"session_id": id}));
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while h.pty_count() == before {
        assert!(std::time::Instant::now() < deadline, "the session did not start again");
        std::thread::sleep(Duration::from_millis(10));
    }
    h.wait_until("live again", |v| v.session(id).is_some_and(|s| s.live && s.status != csm_engine::Status::Starting));
}

#[test]
fn remote_control_that_was_on_comes_back_with_the_next_start_and_the_setting_turns_that_off() {
    let root = tempfile::tempdir().unwrap();
    let h = harness_forgetting_after(root.path(), Duration::from_millis(200));
    let id = h.session("claude");
    let v = h.wait_until("an id", |v| v.session(&id).is_some_and(|s| s.claude_session_id.is_some() && s.live));
    let cid = v.session(&id).unwrap().claude_session_id.clone().unwrap();
    assert!(!was_on(&h, &id));
    assert!(!launched_line(&h, &id).contains("--remote-control"), "{}", launched_line(&h, &id));
    assert_eq!(h.ok("settings_get", json!({"key": "ResumeRemoteControl"})).data["value"], true, "on by default");

    // Seen on: remembered at once.
    sessions_file(root.path(), 4343, &cid, now_ms(), Some("session_01REMEMBERabc"));
    h.wait_until("on", |v| v.session(&id).is_some_and(|s| s.remote_control));
    wait_was_on(&h, &id, true);

    // The process ends by itself: Remote Control goes with it, the memory stays.
    h.pty_of(&id).exit(Some(0));
    h.wait_until("off with the process", |v| v.session(&id).is_some_and(|s| !s.remote_control));
    std::thread::sleep(Duration::from_millis(400));
    assert!(was_on(&h, &id), "an exit is not the person turning it off");

    // Its next start asks Claude for Remote Control, last on the line.
    restart(&h, &id);
    let line = launched_line(&h, &id);
    assert!(line.ends_with(" --remote-control"), "{line}");
    assert!(was_on(&h, &id), "a restart keeps it");

    // With the setting off, a start does not ask (and the memory is kept for when it is on again).
    h.ok("settings_set", json!({"key": "ResumeRemoteControl", "value": false}));
    restart(&h, &id);
    assert!(!launched_line(&h, &id).contains("--remote-control"), "{}", launched_line(&h, &id));
    assert!(was_on(&h, &id));
    h.ok("settings_set", json!({"key": "ResumeRemoteControl", "value": true}));
    restart(&h, &id);
    assert!(launched_line(&h, &id).ends_with(" --remote-control"), "{}", launched_line(&h, &id));
}

#[test]
fn remote_control_turned_off_while_claude_runs_is_not_turned_back_on() {
    let root = tempfile::tempdir().unwrap();
    let h = harness_forgetting_after(root.path(), Duration::from_millis(200));
    let id = h.session("claude");
    let v = h.wait_until("an id", |v| v.session(&id).is_some_and(|s| s.claude_session_id.is_some() && s.live));
    let cid = v.session(&id).unwrap().claude_session_id.clone().unwrap();
    sessions_file(root.path(), 4444, &cid, now_ms(), Some("session_01TURNEDOFFabc"));
    h.wait_until("on", |v| v.session(&id).is_some_and(|s| s.remote_control));
    wait_was_on(&h, &id, true);

    // The person disconnects (`/remote-control`): the process runs on without it.
    sessions_file(root.path(), 4444, &cid, now_ms(), None);
    h.wait_until("off", |v| v.session(&id).is_some_and(|s| !s.remote_control));
    wait_was_on(&h, &id, false);
    restart(&h, &id);
    assert!(!launched_line(&h, &id).contains("--remote-control"), "{}", launched_line(&h, &id));
}

#[test]
fn remote_control_dropping_just_before_the_process_exits_is_kept() {
    let root = tempfile::tempdir().unwrap();
    // Long enough that the exit always lands inside the wait.
    let h = harness_forgetting_after(root.path(), Duration::from_secs(3));
    let id = h.session("claude");
    let v = h.wait_until("an id", |v| v.session(&id).is_some_and(|s| s.claude_session_id.is_some() && s.live));
    let cid = v.session(&id).unwrap().claude_session_id.clone().unwrap();
    sessions_file(root.path(), 4545, &cid, now_ms(), Some("session_01EXITINGabc"));
    h.wait_until("on", |v| v.session(&id).is_some_and(|s| s.remote_control));
    wait_was_on(&h, &id, true);

    // `/exit`: Claude drops the connection, then the process ends.
    sessions_file(root.path(), 4545, &cid, now_ms(), None);
    h.wait_until("off", |v| v.session(&id).is_some_and(|s| !s.remote_control));
    h.pty_of(&id).exit(Some(0));
    h.wait_until("exited", |v| v.session(&id).is_some_and(|s| s.status == csm_engine::Status::Exited));
    std::thread::sleep(Duration::from_millis(3_300));
    assert!(was_on(&h, &id), "the exit, not the person, turned it off");
}

#[test]
fn a_shell_session_never_gets_the_remote_control_flag() {
    let root = tempfile::tempdir().unwrap();
    let h = harness(root.path());
    let id = h.session("pwsh");
    restart(&h, &id);
    assert!(!was_on(&h, &id));
    assert!(!launched_line(&h, &id).contains("--remote-control"));
}

fn bridge_session(cid: &str, bridge_id: &str) -> String {
    json!({"type": "bridge-session", "sessionId": cid, "bridgeSessionId": bridge_id, "lastSequenceNum": 0}).to_string() + "\n"
}

/// The newest process started for session `id` (by the `CSM_SESSION_ID` it was given).
fn pty_for(h: &H, id: &str) -> Option<std::sync::Arc<common::FakePty>> {
    (0..h.pty_count()).rev().map(|n| h.pty(n)).find(|p| p.env.iter().any(|(k, v)| k == "CSM_SESSION_ID" && v.as_deref() == Some(id)))
}

fn started(h: &H, id: &str) -> bool {
    pty_for(h, id).is_some()
}

fn line_of(h: &H, id: &str) -> String {
    pty_for(h, id).and_then(|p| p.argv.last().cloned()).unwrap_or_default()
}

fn seeded(h: &H, id: &str) -> bool {
    h.ok("session_get", json!({"session_id": id})).data["config"]["remote_control_seeded"].as_bool().unwrap()
}

#[test]
fn a_restore_seeds_remote_control_from_each_transcript_once() {
    // Sessions from before the app remembered Remote Control: their transcripts say whether it was
    // on, and the restore launches the ones where it was with `--remote-control`.
    let root = tempfile::tempdir().unwrap();
    let mut app = test_app();
    let claude = |id: &str, cid: &str| csm_core::models::ShellSession {
        id: id.into(),
        command: "claude".into(),
        working_folder: r"C:\work\shop".into(),
        claude_session_id: Some(cid.into()),
        ..Default::default()
    };
    app.sessions.push(claude("on", "c0ffee-0001"));
    app.sessions.push(claude("on-then-off", "c0ffee-0002"));
    app.sessions.push(claude("none", "c0ffee-0003"));
    app.sessions.push(claude("no-transcript", "c0ffee-0004"));
    // Decided already (the person turned it off while it ran): its transcript is not read again.
    app.sessions.push(csm_core::models::ShellSession { remote_control_seeded: true, ..claude("decided-off", "c0ffee-0005") });
    let user = marker(now_ms(), "m1");
    append(&transcript_for(root.path(), "c0ffee-0001"), &(user.clone() + &bridge_session("c0ffee-0001", "session_01ONabc") + &user));
    append(
        &transcript_for(root.path(), "c0ffee-0002"),
        &(bridge_session("c0ffee-0002", "session_01ONabc") + &user + &bridge_session("c0ffee-0002", "") + &user),
    );
    append(&transcript_for(root.path(), "c0ffee-0003"), &(user.clone() + "{broken\n" + &user));
    append(&transcript_for(root.path(), "c0ffee-0005"), &bridge_session("c0ffee-0005", "session_01ONabc"));

    let roots = vec![root.path().to_path_buf()];
    let h = H::start(app, move |o| {
        o.index = IndexSetting::Handle(Index::start(IndexOptions::memory()).unwrap());
        o.claude_roots = ClaudeRoots::Dirs(roots);
        o.usage_poll = Duration::from_millis(40);
    });
    let ids = ["on", "on-then-off", "none", "no-transcript", "decided-off"];
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !ids.iter().all(|id| started(&h, id)) {
        assert!(std::time::Instant::now() < deadline, "not all restored");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(line_of(&h, "on").ends_with(" --remote-control"), "{}", line_of(&h, "on"));
    for id in ["on-then-off", "none", "no-transcript", "decided-off"] {
        assert!(!line_of(&h, id).contains("--remote-control"), "{id}: {}", line_of(&h, id));
    }
    // Decided and saved, so a later start does not read the transcript again.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !ids.iter().all(|id| seeded(&h, id)) {
        assert!(std::time::Instant::now() < deadline, "not all decided");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(was_on(&h, "on"));
    for id in ["on-then-off", "none", "no-transcript", "decided-off"] {
        assert!(!was_on(&h, id), "{id}");
    }
    // The next start uses the decision (the transcript of "on-then-off" now says on: not re-read).
    append(&transcript_for(root.path(), "c0ffee-0002"), &bridge_session("c0ffee-0002", "session_01AGAINabc"));
    restart(&h, "on-then-off");
    assert!(!line_of(&h, "on-then-off").contains("--remote-control"));
    restart(&h, "on");
    assert!(line_of(&h, "on").ends_with(" --remote-control"));
}
