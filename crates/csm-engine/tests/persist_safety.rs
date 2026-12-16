//! Persistence fails loudly and safely (COR-5, COR-6, COR-36): a save that cannot be written
//! shows a standing warning until one works, a `state.json` that is there but cannot be read
//! starts the app read-only instead of being moved aside and replaced, and a first run of the
//! stable app offers a beta's sessions. Temp folders only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::{Duration, Instant};

use common::{H, test_app};
use csm_core::models::ShellSession;
use csm_engine::{Caller, Engine, State, persist};
use serde_json::json;

fn wait(what: &str, mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !f() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn warning_ids(e: &Engine) -> Vec<String> {
    e.view().warnings.iter().map(|w| w.id.clone()).collect()
}

#[test]
fn a_failing_save_shows_a_warning_until_a_save_works() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    // The saver writes `state.json.tmp` first: a folder there makes every save fail, as a full
    // disk does.
    let tmp = dir.path().join("state.json.tmp");
    std::fs::create_dir(&tmp).unwrap();
    let ptys = Default::default();
    let mut o = common::fast_options(&ptys);
    o.save_path = Some(path.clone());
    let (state, _) = State::load(o);
    let e = Engine::start(state, vec![]).unwrap();
    assert!(warning_ids(&e).is_empty());
    e.call(Caller::Ui, "group_new", json!({"name": "G"})).unwrap();
    wait("the save warning", || warning_ids(&e).contains(&"state_save_failed".to_string()));
    let text = e.view().warnings.iter().find(|w| w.id == "state_save_failed").unwrap().text.clone();
    assert!(text.contains("NOT being saved"), "{text}");
    assert!(!path.exists());
    // The disk is fixed: the saver's own retry writes the state and the warning goes.
    std::fs::remove_dir(&tmp).unwrap();
    wait("the warning to go", || warning_ids(&e).is_empty());
    wait("the state file", || path.is_file());
    assert!(std::fs::read_to_string(&path).unwrap().contains("\"G\""));
    e.shutdown();
}

#[test]
fn an_unreadable_state_file_starts_read_only_and_is_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    // A folder where the file should be: present, but reading it is an I/O error, not bad JSON.
    std::fs::create_dir(&path).unwrap();
    std::fs::write(path.join("keep.txt"), "mine").unwrap();
    let ptys = Default::default();
    let mut o = common::fast_options(&ptys);
    o.save_path = Some(path.clone());
    let (state, report) = State::load(o);
    assert!(report.set_aside.is_empty(), "nothing is moved aside: {:?}", report.set_aside);
    assert!(state.options().read_only.is_some());
    let e = Engine::start(state, vec![]).unwrap();
    assert_eq!(warning_ids(&e), vec!["state_read_only".to_string()]);
    e.call(Caller::Ui, "group_new", json!({"name": "G"})).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    e.shutdown();
    assert!(path.is_dir() && path.join("keep.txt").is_file(), "the real file is untouched");
    assert!(!dir.path().join("state.json.bak").exists() && !dir.path().join("state.json.tmp").exists());
}

#[test]
fn a_corrupt_state_file_is_still_a_parse_error_not_a_read_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    std::fs::write(&path, "{\"Sessions\": [").unwrap();
    let out = persist::load_checked(&path);
    assert!(out.unreadable.is_none());
    assert_eq!(out.loaded.source, csm_core::state::LoadSource::Unreadable);
    // Missing is a first run, as before.
    assert!(persist::load_checked(&dir.path().join("none.json")).unreadable.is_none());
}

#[test]
fn the_first_run_of_a_stable_build_offers_a_betas_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let beta = dir.path().join("state.json");
    let mut b = test_app();
    b.sessions.push(ShellSession { id: "from-beta".into(), name: "Beta work".into(), is_dormant: true, ..Default::default() });
    std::fs::write(&beta, b.to_json().unwrap()).unwrap();
    let h = H::new();
    h.engine.offer_beta_import(beta.clone());
    let v = h.wait_until("the offer", |v| v.warnings.iter().any(|w| w.id == "beta_import"));
    let w = v.warnings.iter().find(|w| w.id == "beta_import").unwrap();
    assert_eq!(w.action.as_ref().unwrap().tool, "state_import_beta");
    // An MCP client may not import.
    let ext = Caller::External { client: "an-agent".into(), session_id: None };
    assert!(h.engine.call(ext, "state_import_beta", json!({})).is_err());
    let out = h.ok("state_import_beta", json!({}));
    assert_eq!(out.data["sessions"], 1);
    let v = h.wait_until("the offer to go", |v| v.warnings.is_empty());
    assert!(v.sessions.iter().any(|s| s.id == "from-beta"));
    // The beta's file is only read.
    assert_eq!(std::fs::read_to_string(&beta).unwrap(), b.to_json().unwrap());
}

#[test]
fn the_beta_offer_can_be_dismissed() {
    let dir = tempfile::tempdir().unwrap();
    let beta = dir.path().join("state.json");
    std::fs::write(&beta, test_app().to_json().unwrap()).unwrap();
    let h = H::new();
    h.engine.offer_beta_import(beta);
    h.wait_until("the offer", |v| !v.warnings.is_empty());
    h.ok("state_import_beta", json!({"dismiss": true}));
    h.wait_until("the offer to go", |v| v.warnings.is_empty());
}

#[test]
fn an_old_api_key_is_removed_from_the_file_its_backup_and_the_snapshots_and_never_written_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let mut app = test_app();
    app.settings.anthropic_api_key = "sk-ant-plaintext".into();
    app.sessions.push(ShellSession { id: "keep".into(), is_dormant: true, ..Default::default() });
    let text = app.to_json().unwrap();
    assert!(text.contains("sk-ant-plaintext"));
    std::fs::write(&path, &text).unwrap();
    std::fs::write(persist::backup_path(&path), &text).unwrap();
    let snaps = persist::snapshots_dir(&path);
    std::fs::create_dir_all(&snaps).unwrap();
    std::fs::write(snaps.join(csm_core::state::snapshot_file_name(1_800_000_000_000)), &text).unwrap();
    let ptys = Default::default();
    let mut o = common::fast_options(&ptys);
    o.save_path = Some(path.clone());
    let (state, _) = State::load(o);
    assert!(state.app.settings.anthropic_api_key.is_empty());
    let e = Engine::start(state, vec![]).unwrap();
    e.call(Caller::Ui, "group_new", json!({"name": "G"})).unwrap();
    e.shutdown();
    let mut files = vec![path.clone(), persist::backup_path(&path)];
    files.extend(persist::list_snapshots(&path).into_iter().map(|(_, p)| p));
    assert!(files.len() >= 3);
    for f in files {
        let t = std::fs::read_to_string(&f).unwrap();
        assert!(!t.contains("sk-ant-plaintext"), "{} still holds the key", f.display());
    }
    assert!(std::fs::read_to_string(&path).unwrap().contains("\"keep\""), "the sessions survive");
}

#[test]
fn a_state_file_from_a_newer_app_is_refused_read_only_and_never_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let mut app = test_app();
    app.sessions.push(ShellSession { id: "future".into(), name: "From the future".into(), is_dormant: true, ..Default::default() });
    app.csm_rs_version = Some(persist::STATE_FILE_VERSION + 1);
    let text = app.to_json().unwrap();
    std::fs::write(&path, &text).unwrap();
    let ptys = Default::default();
    let mut o = common::fast_options(&ptys);
    o.save_path = Some(path.clone());
    let (state, report) = State::load(o);
    assert!(report.set_aside.is_empty(), "{:?}", report.set_aside);
    assert!(state.options().read_only.is_some());
    let e = Engine::start(state, vec![]).unwrap();
    assert_eq!(warning_ids(&e), vec!["state_newer".to_string()]);
    assert!(e.view().warnings[0].text.contains("newer CodeShellManager"));
    e.call(Caller::Ui, "group_new", json!({"name": "G"})).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    e.shutdown();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "the newer file is untouched");
    // The current version and an unversioned (WPF) file load as before.
    assert!(persist::newer_state_reason(Some(persist::STATE_FILE_VERSION)).is_none());
    assert!(persist::newer_state_reason(None).is_none());
}

fn engine_on(path: &std::path::Path) -> Engine {
    let ptys = Default::default();
    let mut o = common::fast_options(&ptys);
    o.save_path = Some(path.to_path_buf());
    let (state, _) = State::load(o);
    Engine::start(state, vec![]).unwrap()
}

fn set_read_only(p: &std::path::Path, on: bool) {
    let mut perms = std::fs::metadata(p).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    perms.set_readonly(on);
    std::fs::set_permissions(p, perms).unwrap();
}

#[test]
fn a_read_only_state_file_keeps_being_saved_and_the_quit_tells_the_truth() {
    // QA on dev.23: state.json made read-only, then a change. The first save moved the mark onto
    // the .bak; every later one failed, and the quit still said "the state is saved".
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let mut app = test_app();
    app.sessions.push(ShellSession { id: "s1".into(), name: "Before".into(), is_dormant: true, ..Default::default() });
    std::fs::write(&path, app.to_json().unwrap()).unwrap();
    set_read_only(&path, true);
    let e = engine_on(&path);
    for name in ["First", "Second", "Third"] {
        e.call(Caller::Ui, "group_new", json!({"name": name})).unwrap();
        wait(name, || std::fs::read_to_string(&path).is_ok_and(|t| t.contains(name)));
    }
    assert!(warning_ids(&e).is_empty(), "{:?}", e.view().warnings);
    let out = e.call(Caller::Ui, "app_quit", json!({})).unwrap();
    assert!(out.message.contains("the state is saved"), "{}", out.message);
    e.shutdown();
    assert_eq!(e.unsaved_at_exit(), None);
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("Third") && text.contains("\"s1\""), "{text}");
}

#[test]
fn a_quit_whose_last_save_fails_stays_open_says_why_and_closes_once_a_save_works() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    let tmp = dir.path().join("state.json.tmp");
    std::fs::create_dir(&tmp).unwrap();
    let e = engine_on(&path);
    let events = e.subscribe();
    let err = e.call(Caller::Ui, "app_quit", json!({})).unwrap_err().to_string();
    assert!(err.contains("could NOT be saved") && err.contains("state.json.tmp") && err.contains("force"), "{err}");
    assert!(!err.contains("state is saved"), "{err}");
    wait("the board to say why", || e.view().quit_save_failed.is_some());
    let v = e.view();
    assert!(v.quit_save_failed.as_deref().is_some_and(|w| w.contains("state.json.tmp")), "{:?}", v.quit_save_failed);
    let strip = v.warnings.iter().find(|w| w.id == "state_save_failed").map(|w| w.text.clone()).unwrap_or_default();
    assert!(strip.contains("state.json.tmp") && !strip.contains("Free some disk space"), "{strip}");
    assert!(!events.try_iter().any(|ev| ev == csm_engine::Event::QuitReady), "the app must not close");
    // The cause goes away: the saver's own retry writes the state and the quit ends.
    std::fs::remove_dir(&tmp).unwrap();
    let deadline = Instant::now() + Duration::from_secs(40);
    loop {
        assert!(Instant::now() < deadline, "no QuitReady after the save worked");
        if events.recv_timeout(Duration::from_millis(200)).is_ok_and(|ev| ev == csm_engine::Event::QuitReady) {
            break;
        }
    }
    assert!(path.is_file());
    wait("the board to clear", || e.view().quit_save_failed.is_none());
    e.shutdown();
    assert_eq!(e.unsaved_at_exit(), None);
}

#[test]
fn closing_without_saving_after_a_failed_quit_keeps_the_run_unsaved() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    std::fs::create_dir(dir.path().join("state.json.tmp")).unwrap();
    let e = engine_on(&path);
    let events = e.subscribe();
    assert!(e.call(Caller::Ui, "app_quit", json!({})).is_err());
    let out = e.call(Caller::Ui, "app_quit", json!({"force": true})).unwrap();
    assert!(out.message.contains("without saving"), "{}", out.message);
    wait("QuitReady", || events.try_iter().any(|ev| ev == csm_engine::Event::QuitReady));
    e.shutdown();
    let why = e.unsaved_at_exit().expect("the last save failed too");
    assert!(why.contains("state.json.tmp"), "{why}");
}

#[test]
fn a_read_only_run_restored_from_the_backup_says_so_and_its_quit_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    // The primary cannot be read (a folder in its place); the backup can.
    std::fs::create_dir(&path).unwrap();
    let mut app = test_app();
    app.sessions.push(ShellSession { id: "from-bak".into(), is_dormant: true, ..Default::default() });
    std::fs::write(persist::backup_path(&path), app.to_json().unwrap()).unwrap();
    let e = engine_on(&path);
    let v = e.view();
    assert!(v.sessions.iter().any(|s| s.id == "from-bak"));
    let w = v.warnings.iter().find(|w| w.id == "state_read_only").unwrap();
    assert!(w.text.contains("backup") && !w.text.contains("started empty"), "{}", w.text);
    let out = e.call(Caller::Ui, "app_quit", json!({})).unwrap();
    assert!(out.message.contains("Nothing was saved") && !out.message.contains("state is saved"), "{}", out.message);
    e.shutdown();
    assert_eq!(e.unsaved_at_exit(), None, "a read-only run is read-only by design");
    // Started empty (no backup either): the strip says that.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.json");
    std::fs::create_dir(&path).unwrap();
    let e = engine_on(&path);
    let w = e.view().warnings.iter().find(|w| w.id == "state_read_only").unwrap().text.clone();
    assert!(w.contains("started empty"), "{w}");
    e.shutdown();
}

/// `--clean` reads the person's settings but none of their groups: the group tab they had selected
/// must not stay selected, or every view change and new session fails on a group that isn't there.
/// The same goes for a state file that names a group it doesn't have.
#[test]
fn a_start_without_the_selected_group_shows_all_sessions() {
    let dir = tempfile::tempdir().unwrap();
    let state = dir.path().join("state.json");
    let h = H::start(test_app(), |o| o.save_path = Some(state.clone()));
    let g = h.ok("group_new", json!({"name": "Client X"})).data["group_id"].as_str().unwrap().to_owned();
    h.ok("view_set", json!({"view": "rail", "rail_tab": g}));
    h.engine.shutdown();

    let opts = csm_engine::StateOptions { save_path: Some(state.clone()), restore_on_start: false, ..csm_engine::StateOptions::default() };
    let (st, _) = State::load(opts.clone());
    assert_eq!(st.app.ui.rail_tab.as_deref(), Some(g.as_str()), "a normal start keeps the tab");

    let (st, _) = State::load(csm_engine::StateOptions { clean: true, ..opts.clone() });
    let e = csm_engine::Engine::start(st, vec![]).unwrap();
    let v = e.view();
    assert!(v.groups.is_empty());
    assert_eq!(v.rail_tab, None, "a clean start has no group to select");
    // What the window sends for a view change: the tab it shows is the layout's group.
    let shown = v.rail_tab.clone().unwrap_or_else(|| "all".to_owned());
    e.call(csm_engine::Caller::Ui, "layout_set", json!({"group": shown, "mode": "grid"})).unwrap();
    e.shutdown();

    let mut file: serde_json::Value = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    file["Groups"] = json!([]);
    std::fs::write(&state, serde_json::to_vec(&file).unwrap()).unwrap();
    let (st, _) = State::load(opts);
    assert_eq!(st.app.ui.rail_tab, None, "a tab whose group is missing from the file is dropped");
}
