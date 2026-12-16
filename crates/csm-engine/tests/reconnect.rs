#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! Automatic reconnect of SSH sessions (`ssh.reconnect`, docs/ssh-ports.md "Reconnect"), end to
//! end through the engine with a fake ssh (a fake PTY the test makes exit with 255 or 0): the
//! reconnecting state and the backoff, a connection that comes back, exit 0 staying exited,
//! sessions without the flag unchanged, sleep / close / restart / Stop retrying ending the
//! retries, the owner add-on's hold, Reconnect now, and a jump of the wall clock (the machine
//! slept) reconnecting at once. The backoff unit is shrunk and the wall clock injected.

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};
use std::time::{Duration, Instant};

use common::{FakePty, H, test_app};
use csm_core::models::{SessionKind, ShellSession};
use csm_engine::{Caller, ReconnectOptions, Status};
use serde_json::json;

/// An engine whose backoff unit is `unit` (the waits are 1, 2, 4 ... units) and whose wall clock
/// is the real one plus what the test adds to the returned offset.
fn start(unit: Duration, app: csm_core::models::AppState) -> (H, Arc<AtomicI64>) {
    let offset = Arc::new(AtomicI64::new(0));
    let clock = offset.clone();
    let h = H::start(app, move |o| {
        o.reconnect = ReconnectOptions {
            unit,
            wake_check: Duration::from_millis(10),
            wall_clock: Arc::new(move || {
                let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as i64;
                now + clock.load(Ordering::SeqCst)
            }),
        };
    });
    (h, offset)
}

/// A live SSH session (`reconnect` as given), and its fake ssh.
fn ssh_session(h: &H, reconnect: bool) -> (String, Arc<FakePty>) {
    let before = h.pty_count();
    let out = h.ok("session_new", json!({"ssh": {"host": "agent-1", "remote_argv": ["tmux", "new-session", "-A", "-s", "main"], "reconnect": reconnect}}));
    // It names what runs there (the remote command), not the session's unused `command`.
    assert!(out.message.starts_with("Starting `tmux new-session -A -s main` on "), "{}", out.message);
    let id = out.data["id"].as_str().unwrap().to_owned();
    let pty = h.pty(before);
    assert_eq!(pty.argv.first().map(String::as_str), Some("ssh"), "{:?}", pty.argv);
    pty.emit(b"$ ");
    h.wait_status(&id, Status::Idle);
    (id, pty)
}

fn wait_ptys(h: &H, n: usize, what: &str) -> Arc<FakePty> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while h.pty_count() < n {
        assert!(Instant::now() < deadline, "timed out waiting for {what} (have {} ptys)", h.pty_count());
        std::thread::sleep(Duration::from_millis(2));
    }
    h.pty(n - 1)
}

fn reconnect_of(h: &H, id: &str) -> Option<csm_engine::ReconnectView> {
    h.engine.view().session(id).and_then(|s| s.reconnect.clone())
}

/// No new process starts for `d`.
fn no_new_pty_for(h: &H, d: Duration, what: &str) {
    let n = h.pty_count();
    std::thread::sleep(d);
    assert_eq!(h.pty_count(), n, "{what}");
}

#[test]
fn exit_255_reconnects_with_backoff_and_the_terminal_stays() {
    let unit = Duration::from_millis(40);
    let (h, _) = start(unit, test_app());
    let (id, first) = ssh_session(&h, true);
    first.emit(b"\r\nthe line before the drop\r\n");
    // The connection drops: reconnecting, not exited.
    let dropped = Instant::now();
    first.exit(Some(255));
    let v = h.wait_status(&id, Status::Reconnecting);
    let s = v.session(&id).unwrap();
    let r = s.reconnect.clone().unwrap();
    assert_eq!((r.attempt, r.held), (1, false));
    assert!(s.live, "the session keeps its place and its pane");
    // Attempt 1 comes after one unit, with the same argv.
    let second = wait_ptys(&h, 2, "attempt 1");
    assert!(dropped.elapsed() >= unit, "waited the first step ({:?})", dropped.elapsed());
    assert_eq!(second.argv, first.argv, "the same command line");
    // The old screen was carried into the new terminal before the new ssh printed anything.
    let term = h.engine.terminal(&id).unwrap();
    let text = term.terminal().lock().unwrap().last_text_line(200).unwrap_or_default();
    assert!(text.contains("the line before the drop"), "{text}");
    // Still "reconnecting" (connecting) until the new ssh prints.
    let r = reconnect_of(&h, &id).unwrap();
    assert_eq!(r.attempt, 1);
    // It fails again at once: attempt 2 waits two units.
    let failed = Instant::now();
    second.exit(Some(255));
    h.wait_until("attempt 2 scheduled", |v| v.session(&id).and_then(|s| s.reconnect.as_ref()).is_some_and(|r| r.attempt == 2 && r.next_at_ms.is_some()));
    let third = wait_ptys(&h, 3, "attempt 2");
    assert!(failed.elapsed() >= unit * 2, "waited two units ({:?})", failed.elapsed());
    // This one gets through: tmux redraws, and the session is itself again.
    third.emit(b"\x1b[H\x1b[2Jtmux redrew\r\n");
    h.wait_until("connected", |v| v.session(&id).is_some_and(|s| s.reconnect.is_none() && s.status == Status::Idle));
    no_new_pty_for(&h, unit * 4, "a connected session is left alone");
}

#[test]
fn windows_openssh_exit_minus_one_is_a_lost_connection_but_remote_codes_are_not() {
    // Windows OpenSSH 9.5p2 exits 0xFFFFFFFF (-1) on "Connection closed by remote host".
    let (h, _) = start(Duration::from_millis(10), test_app());
    let (id, first) = ssh_session(&h, true);
    let n = h.pty_count();
    first.exit(Some(u32::MAX as i32));
    let second = wait_ptys(&h, n + 1, "the attempt after -1");
    assert_eq!(second.argv, first.argv);
    second.emit(b"$ ");
    h.wait_until("connected", |v| v.session(&id).is_some_and(|s| s.reconnect.is_none() && s.status == Status::Idle));
    // The remote shell's own codes (a failed command, Ctrl+C, a kill) are a real end.
    for code in [1, 130, 254] {
        let (id, pty) = ssh_session(&h, true);
        pty.exit(Some(code));
        h.wait_status(&id, Status::Exited);
        no_new_pty_for(&h, Duration::from_millis(80), "a remote exit code is not a drop");
        assert!(reconnect_of(&h, &id).is_none(), "exit {code}");
    }
}

#[test]
fn reconnect_now_during_an_attempt_that_prints_needs_no_force() {
    // A long unit: the retry state stays for the whole test (an attempt counts as connected only
    // after a minute of units).
    let (h, _) = start(Duration::from_secs(30), test_app());
    let (id, first) = ssh_session(&h, true);
    first.exit(Some(255));
    h.wait_status(&id, Status::Reconnecting);
    let n = h.pty_count();
    h.ok("session_reconnect", json!({"session_id": id}));
    let attempt = wait_ptys(&h, n + 1, "Reconnect now");
    // The attempt prints (a banner, tmux redrawing): the session looks busy, "producing output".
    attempt.emit(b"\x1b[H\x1b[2JWelcome to agent-1\r\n");
    h.wait_until("attempt live", |v| v.session(&id).is_some_and(|s| s.live && s.status != Status::Starting));
    attempt.emit(b"still drawing\r\n");
    // Reconnect now again, without force: it is the attempt's own output, not work.
    h.ok("session_reconnect", json!({"session_id": id}));
    wait_ptys(&h, n + 2, "Reconnect now during the attempt");

    // A connected session that is not reconnecting still needs force while it prints.
    let (busy, pty) = ssh_session(&h, true);
    pty.emit(b"compiling...\r\n");
    let r = h.ui("session_reconnect", json!({"session_id": busy}));
    assert!(matches!(&r, Err(csm_engine::ToolError::Refused(m)) if m.contains("producing output")), "{r:?}");
}

#[test]
fn exit_0_and_sessions_without_the_flag_stay_exited() {
    let (h, _) = start(Duration::from_millis(10), test_app());
    let (id, pty) = ssh_session(&h, true);
    pty.exit(Some(0));
    h.wait_status(&id, Status::Exited);
    no_new_pty_for(&h, Duration::from_millis(150), "tmux detached or exit: a real end");
    assert!(reconnect_of(&h, &id).is_none());

    let (plain, pty) = ssh_session(&h, false);
    pty.exit(Some(255));
    h.wait_status(&plain, Status::Exited);
    no_new_pty_for(&h, Duration::from_millis(150), "no flag, no automatic reconnect");
    // A local session that exits with 255 is not an ssh connection.
    let local = h.session("pwsh");
    h.pty_of(&local).exit(Some(255));
    h.wait_status(&local, Status::Exited);
    no_new_pty_for(&h, Duration::from_millis(100), "local sessions never reconnect");
}

#[test]
fn sleep_close_restart_and_stop_retrying_end_the_retries() {
    // A long unit: the session waits for its first attempt the whole test.
    let (h, _) = start(Duration::from_millis(400), test_app());
    let (a, pa) = ssh_session(&h, true);
    let (b, pb) = ssh_session(&h, true);
    let (c, pc) = ssh_session(&h, true);
    let (d, pd) = ssh_session(&h, true);
    for p in [&pa, &pb, &pc, &pd] {
        p.exit(Some(255));
    }
    for id in [&a, &b, &c, &d] {
        h.wait_status(id, Status::Reconnecting);
    }
    let n = h.pty_count();
    h.ok("session_sleep", json!({"session_id": a}));
    h.ok("session_close", json!({"session_id": b}));
    let stop = h.ok("session_reconnect_stop", json!({"session_id": d}));
    assert_eq!(stop.data["stopped"], true);
    h.wait_status(&a, Status::Asleep);
    h.wait_status(&d, Status::Exited);
    // Restart relaunches once, by itself.
    h.ok("session_restart", json!({"session_id": c}));
    let restarted = wait_ptys(&h, n + 1, "the restart");
    restarted.emit(b"$ ");
    h.wait_status(&c, Status::Idle);
    // Past the first step (one unit): nothing else dials.
    no_new_pty_for(&h, Duration::from_millis(700), "slept, closed, restarted and stopped sessions do not retry");
    assert_eq!(h.pty_count(), n + 1);
    assert!(reconnect_of(&h, &a).is_none() && reconnect_of(&h, &d).is_none());
    // Stop retrying on a session that is not reconnecting is harmless.
    assert_eq!(h.ok("session_reconnect_stop", json!({"session_id": c})).data["stopped"], false);
}

#[test]
fn the_owner_add_on_holds_the_retries_until_it_lets_go() {
    let mut app = test_app();
    app.sessions.push(ShellSession {
        id: "agent".into(),
        name: "proj-3".into(),
        kind: SessionKind::Ssh,
        ssh_host: "agent-1".into(),
        ssh_remote_argv: vec!["tmux".into(), "new-session".into(), "-A".into(), "-s".into(), "main".into()],
        ssh_reconnect: true,
        resume_rerun: true,
        owner_addon: "nexus".into(),
        ..ShellSession::default()
    });
    let (h, _) = start(Duration::from_millis(10), app);
    let first = h.pty(0);
    first.emit(b"$ ");
    h.wait_status("agent", Status::Idle);
    let addon = Caller::External { client: "add-on nexus".into(), session_id: None };
    let other = Caller::External { client: "add-on other".into(), session_id: None };
    // Only the add-on that opened it may hold it.
    assert!(h.engine.call(other, "session_annotate", json!({"session_id": "agent", "reconnect": "hold"})).is_err());
    assert!(h.ui("session_annotate", json!({"session_id": "agent", "reconnect": "hold"})).is_err());
    assert!(h.engine.call(addon.clone(), "session_annotate", json!({"session_id": "agent", "reconnect": "sometimes"})).is_err());
    // The agent was stopped: the add-on holds the retries before the connection drops.
    h.engine.call(addon.clone(), "session_annotate", json!({"session_id": "agent", "reconnect": "hold"})).unwrap();
    first.exit(Some(255));
    h.wait_status("agent", Status::Reconnecting);
    let r = reconnect_of(&h, "agent").unwrap();
    assert!(r.held && r.next_at_ms.is_none(), "{r:?}");
    no_new_pty_for(&h, Duration::from_millis(200), "a held session is not dialled");
    // Reconnect all leaves it alone too.
    let all = h.ok("session_reconnect_all", json!({}));
    assert_eq!(all.data["held"], json!(["agent"]));
    no_new_pty_for(&h, Duration::from_millis(50), "reconnect all skips held sessions");
    // The agent is back: the add-on lets go, and it connects.
    h.engine.call(addon.clone(), "session_annotate", json!({"session_id": "agent", "reconnect": "go"})).unwrap();
    let second = wait_ptys(&h, 2, "the attempt after the hold");
    second.emit(b"$ ");
    h.wait_until("connected", |v| v.session("agent").is_some_and(|s| s.reconnect.is_none()));
    // Held again and dropped again: the person's Reconnect now still runs.
    h.engine.call(addon, "session_annotate", json!({"session_id": "agent", "reconnect": "hold"})).unwrap();
    second.exit(Some(255));
    h.wait_status("agent", Status::Reconnecting);
    no_new_pty_for(&h, Duration::from_millis(100), "held");
    h.ok("session_reconnect", json!({"session_id": "agent"}));
    wait_ptys(&h, 3, "Reconnect now");
}

#[test]
fn reconnect_now_and_reconnect_all() {
    let (h, _) = start(Duration::from_secs(30), test_app());
    let (a, pa) = ssh_session(&h, true);
    let (b, pb) = ssh_session(&h, true);
    pa.exit(Some(255));
    pb.exit(Some(255));
    h.wait_status(&a, Status::Reconnecting);
    h.wait_status(&b, Status::Reconnecting);
    let n = h.pty_count();
    // The first attempt is 30 s away; Reconnect now does not wait.
    h.ok("session_reconnect", json!({"session_id": a}));
    wait_ptys(&h, n + 1, "Reconnect now");
    let all = h.ok("session_reconnect_all", json!({}));
    assert_eq!(all.data["reconnecting"], json!([b]));
    wait_ptys(&h, n + 2, "Reconnect all");
    // Refusals: not SSH, asleep, unknown.
    let local = h.session("pwsh");
    assert!(h.ui("session_reconnect", json!({"session_id": local})).is_err());
    h.ok("session_sleep", json!({"session_id": local}));
    assert!(h.ui("session_reconnect", json!({"session_id": "nope"})).is_err());
    // An exited SSH session without the flag can be reconnected by hand.
    let (plain, pp) = ssh_session(&h, false);
    pp.exit(Some(255));
    h.wait_status(&plain, Status::Exited);
    let before = h.pty_count();
    h.ok("session_reconnect", json!({"session_id": plain}));
    let again = wait_ptys(&h, before + 1, "a hand reconnect");
    again.emit(b"$ ");
    h.wait_until("connected", |v| v.session(&plain).is_some_and(|s| s.status == Status::Idle));
}

#[test]
fn a_jump_of_the_wall_clock_reconnects_every_reconnect_session_at_once() {
    // A long unit: without the wake, the waiting session would not try for a minute.
    let (h, clock) = start(Duration::from_secs(60), test_app());
    let (waiting, pw) = ssh_session(&h, true);
    let (connected, _pc) = ssh_session(&h, true);
    let (plain, _pp) = ssh_session(&h, false);
    pw.exit(Some(255));
    h.wait_status(&waiting, Status::Reconnecting);
    let n = h.pty_count();
    no_new_pty_for(&h, Duration::from_millis(100), "the first attempt is a minute away");
    // The lid was closed for ten minutes.
    clock.fetch_add(10 * 60_000, Ordering::SeqCst);
    wait_ptys(&h, n + 2, "both reconnect sessions to relaunch");
    let argv: Vec<Vec<String>> = (n..n + 2).map(|i| h.pty(i).argv.clone()).collect();
    assert!(argv.iter().all(|a| a.first().map(String::as_str) == Some("ssh")));
    no_new_pty_for(&h, Duration::from_millis(150), "the session without the flag is left alone, and nothing repeats");
    assert_eq!(h.pty_count(), n + 2);
    for id in [&waiting, &connected] {
        assert_eq!(reconnect_of(&h, id).map(|r| r.attempt), Some(1), "{id}");
    }
    assert!(reconnect_of(&h, &plain).is_none());
}

#[test]
fn the_flag_is_stored_and_the_tools_declare_honest_effects() {
    let (h, _) = start(Duration::from_millis(10), test_app());
    let (id, _) = ssh_session(&h, true);
    let got = h.ok("session_get", json!({"session_id": id}));
    assert_eq!(got.data["config"]["ssh"]["reconnect"], true);
    // session_edit keeps it when it is left out, and turns it off when asked.
    h.ok("session_edit", json!({"session_id": id, "ssh": {"host": "agent-2"}}));
    assert_eq!(h.ok("session_get", json!({"session_id": id})).data["config"]["ssh"]["reconnect"], true);
    h.ok("session_edit", json!({"session_id": id, "ssh": {"host": "agent-2", "reconnect": false}}));
    assert_eq!(h.ok("session_get", json!({"session_id": id})).data["config"]["ssh"]["reconnect"], false);
    // Persisted with a serde default: old files read as off, and off is not written.
    let s: ShellSession = serde_json::from_value(json!({"Id": "x", "Kind": 1, "SshHost": "h"})).unwrap();
    assert!(!s.ssh_reconnect);
    let on = ShellSession { id: "y".into(), ssh_reconnect: true, ..ShellSession::default() };
    assert_eq!(serde_json::to_value(&on).unwrap()["SshReconnect"], true);
    assert!(serde_json::to_value(ShellSession::default()).unwrap().get("SshReconnect").is_none());

    use csm_engine::Effects as E;
    let spec = |id: &str| h.engine.registry().get(id).unwrap().effects;
    let dial = E::MUTATES_STATE | E::LAUNCHES_PROCESS | E::ACCESSES_NETWORK;
    assert_eq!(spec("session_reconnect"), dial | E::MAY_DISCARD_DATA, "ends a connected ssh first");
    assert_eq!(spec("session_reconnect_all"), dial);
    assert_eq!(spec("session_reconnect_stop"), E::MUTATES_STATE);
}
