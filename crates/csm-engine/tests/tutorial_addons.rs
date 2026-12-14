#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
//! The add-ons docs/build-an-addon.md builds (docs/addons/examples/tutorial-*), run through the
//! engine as the guide says to use them: copied into the add-ons folder, enabled with the version
//! and digest `addon_list` shows, then used. The process add-on is the real `plugin.js`; its test
//! needs Node.js on PATH and says so (and passes) when there is none.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{H, test_app};
use csm_core::addons::screen::{ActionPolicy, EventKind, Kind, Node, ScreenEvent};
use csm_engine::{Caller, Event};
use serde_json::{Value, json};

fn example(id: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/addons/examples").join(id)
}

/// Copies the example folders into `<dir>/addons/` and returns the state file beside them.
fn install(dir: &Path, ids: &[&str]) -> PathBuf {
    for id in ids {
        let to = dir.join("addons").join(id);
        fs::create_dir_all(&to).unwrap();
        for f in fs::read_dir(example(id)).unwrap() {
            let f = f.unwrap();
            fs::copy(f.path(), to.join(f.file_name())).unwrap();
        }
    }
    dir.join("state.json")
}

fn start(state: &Path) -> H {
    let state = state.to_path_buf();
    H::start(test_app(), move |o| {
        o.save_path = Some(state);
        o.restore_on_start = false;
    })
}

fn listed(h: &H, id: &str) -> Value {
    let list = h.ok("addon_list", json!({})).data["addons"].clone();
    list.as_array().unwrap().iter().find(|a| a["id"] == id).cloned().unwrap_or_else(|| panic!("no {id} in {list}"))
}

/// What the Enable… dialog does: `addon_enable` with the version and digest it showed.
fn enable(h: &H, id: &str) {
    let a = listed(h, id);
    h.ok("addon_enable", json!({"id": id, "version": a["version"], "digest": a["digest"]}));
}

fn wait<T>(what: &str, f: impl Fn() -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(v) = f() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_tutorial_packs_load_clean_and_do_what_the_guide_says() {
    let dir = tempfile::tempdir().unwrap();
    let h = start(&install(dir.path(), &["tutorial-aider", "tutorial-theme"]));
    h.wait_until("both add-ons", |s| s.addons.len() == 2);
    for id in ["tutorial-aider", "tutorial-theme"] {
        let a = listed(&h, id);
        assert_eq!(a["state"], "disabled", "{a}");
        assert_eq!(a["message"], "not enabled yet");
        assert!(a["problems"].as_array().unwrap().is_empty(), "{a}");
        enable(&h, id);
        assert_eq!(listed(&h, id)["state"], "loaded");
    }
    // Step 2: what the consent dialog lists, and the ids the guide uses.
    let aider = listed(&h, "tutorial-aider");
    assert_eq!(aider["profiles"][0]["id"], "tutorial-aider.aider");
    assert_eq!(aider["profiles"][0]["command_line"], "aider --no-auto-commits");
    assert_eq!(aider["run_templates"][0]["id"], "tutorial-aider.pytest");
    // Step 4: the palette commands survive the registry check.
    assert_eq!(aider["commands"][0]["id"], "tutorial-aider.new");
    assert_eq!(listed(&h, "tutorial-theme")["commands"][0]["id"], "tutorial-theme.use");

    // The profile starts its argv, and the status rules follow the screen.
    let folder = dir.path().join("work");
    fs::create_dir_all(&folder).unwrap();
    let id = h.ok("session_new", json!({"folder": folder.display().to_string(), "profile": "tutorial-aider.aider", "focus": false})).data["id"]
        .as_str()
        .unwrap()
        .to_owned();
    h.wait_status(&id, csm_engine::Status::Idle);
    let pty = h.pty_of(&id);
    assert!(pty.argv.join(" ").ends_with("aider --no-auto-commits"), "{:?}", pty.argv);
    pty.emit(b"Run shell command? (Y)es/(N)o [Yes]: ");
    h.wait_status(&id, csm_engine::Status::NeedsYouApproval);
    pty.emit(b"y\r\n\xe2\x96\x91\xe2\x96\x88 Waiting for anthropic/claude-sonnet-4");
    h.wait_status(&id, csm_engine::Status::Working);
    pty.emit(b"\r\nTokens: 4.2k sent, 312 received.\r\n> ");
    h.wait_status(&id, csm_engine::Status::Idle);

    // The run template and the slash presets.
    h.ok("addon_run_apply", json!({"session_id": id, "template": "tutorial-aider.pytest"}));
    assert!(h.ok("run_list", json!({"session_id": id})).data.to_string().contains("pytest -q"));
    let v = h.engine.view();
    let undo = v.slash_presets.iter().find(|c| c.command == "/undo").expect("the /undo preset");
    assert_eq!(undo.description, "Undo the last commit Aider made (Aider (tutorial))");

    // Step 3 and 4: the theme is offered, and the palette command's params switch to it.
    let themes = h.ok("theme_list", json!({})).data["themes"].to_string();
    assert!(themes.contains("tutorial-theme.harbour"), "{themes}");
    let out = h.ok("theme_set", json!({"mode": "dark", "dark": "tutorial-theme.harbour"}));
    assert_eq!(out.data["dark"], "tutorial-theme.harbour");
    h.engine.shutdown();
}

fn have_node() -> bool {
    std::process::Command::new("node").arg("--version").output().is_ok_and(|o| o.status.success())
}

fn notes_tree_texts(node: &Node, out: &mut Vec<String>) {
    match &node.kind {
        Kind::Text { text, .. } => out.push(text.clone()),
        Kind::Column(s) | Kind::Row(s) => s.children.iter().for_each(|c| notes_tree_texts(c, out)),
        Kind::Scroll { child } => notes_tree_texts(child, out),
        _ => {}
    }
}

fn screen_texts(h: &H, instance: &str) -> (u64, Vec<String>) {
    let t = h.engine.screens().tree(instance).unwrap();
    let mut out = Vec::new();
    notes_tree_texts(&t.root, &mut out);
    (t.rev, out)
}

#[test]
fn the_tutorial_process_add_on_runs_its_tools_consent_and_screen() {
    if !have_node() {
        eprintln!("skipped: the tutorial's process add-on needs `node` on PATH");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let h = start(&install(dir.path(), &["tutorial-notes"]));
    h.wait_until("the add-on", |s| s.addons.len() == 1);
    let a = listed(&h, "tutorial-notes");
    assert!(a["problems"].as_array().unwrap().is_empty(), "{a}");
    assert_eq!(a["process_command_line"], "node plugin.js");
    assert_eq!(a["process_calls"][0]["tool"], "session_read_screen");
    assert_eq!(a["process_calls"][0]["asks"], true, "without the standing call, each read would ask");
    enable(&h, "tutorial-notes");
    let row = wait("the add-on to run", || {
        let p = h.ok("plugin_status", json!({})).data["processes"][0].clone();
        (p["state"] == "running").then_some(p)
    });
    assert_eq!(row["name"], "Notes (tutorial)");
    assert!(row["problems"].as_array().unwrap().is_empty(), "{row}");
    let tools: Vec<&str> = row["tools"].as_array().unwrap().iter().map(|t| t.as_str().unwrap()).collect();
    assert_eq!(tools, vec!["tutorial-notes.add", "tutorial-notes.list", "tutorial-notes.remove", "tutorial-notes.grab"]);

    // A tool call from the app: the caller is filled in by CSM.
    let out = h.ok("tutorial-notes.add", json!({"text": "first"}));
    assert_eq!(out.message, "Added note 1.");
    assert_eq!(out.data["note"]["by"], "ui");
    // The add-on checks its own arguments; its error message comes back.
    let err = h.ui("tutorial-notes.add", json!({})).unwrap_err().to_string();
    assert!(err.contains("`text` must be a non-empty string"), "{err}");
    // stores_data asks no one: an MCP client adds a note without a card.
    let ext = Caller::External { client: "test-agent".into(), session_id: None };
    assert_eq!(h.engine.call(ext.clone(), "tutorial-notes.add", json!({"text": "from an agent"})).unwrap().data["note"]["by"], "external");
    // Saved in the data folder CSM gave it.
    let saved = fs::read_to_string(dir.path().join("addon-data").join("tutorial-notes").join("notes.json")).unwrap();
    assert!(saved.contains("from an agent"), "{saved}");

    // grab: the person's click runs with no card (session_read_screen is a standing call)...
    let s = h.session("claude");
    h.pty_of(&s).emit(b"build ok\r\n  12 tests passed\r\n");
    std::thread::sleep(Duration::from_millis(300));
    let grabbed = h.ok("tutorial-notes.grab", json!({"session_id": s}));
    assert_eq!(grabbed.data["note"]["text"], "12 tests passed");
    // A csm/call that fails comes back as a JSON-RPC error, and the add-on passes its message on.
    let err = h.ui("tutorial-notes.grab", json!({"session_id": "ghost"})).unwrap_err().to_string();
    assert!(err.starts_with("`tutorial-notes.grab`: "), "{err}");
    // ...and an MCP client is asked first, because the tool declares reads_session_content.
    let events = h.engine.subscribe();
    let rx = h.engine.submit(ext, "tutorial-notes.grab", json!({"session_id": s}));
    let request = loop {
        match events.recv_timeout(Duration::from_secs(5)) {
            Ok(Event::ConsentRequested { request }) if request["tool"] == "tutorial-notes.grab" => break request,
            Ok(_) => continue,
            Err(e) => panic!("no consent request: {e}"),
        }
    };
    h.ui("consent_answer", json!({"request_id": request["request_id"], "answer": "deny"})).unwrap();
    assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap().is_err(), "a denied call does not run");

    // The screen: open, first render, a submit, and a Remove button bound to the add-on's tool.
    let out = h.ok("screen_open", json!({"screen": "tutorial-notes.board"}));
    let i = out.data["instance"].as_str().unwrap().to_owned();
    let (rev, texts) = wait("the first render", || h.engine.screens().tree(&i).map(|_| screen_texts(&h, &i)));
    assert_eq!(rev, 1);
    assert!(texts.iter().any(|t| t == "first") && texts.iter().any(|t| t == "from an agent"), "{texts:?}");
    let tree = h.engine.screens().tree(&i).unwrap();
    match &tree.find("new").unwrap().kind {
        Kind::TextInput { submit_label, .. } => assert_eq!(submit_label.as_deref(), Some("Add")),
        other => panic!("{other:?}"),
    }
    let mut actions = Vec::new();
    fn buttons(n: &Node, out: &mut Vec<(String, Value, ActionPolicy)>) {
        match &n.kind {
            Kind::Button(b) => {
                if let csm_core::addons::screen::Bind::Action(a) = &b.bind {
                    out.push((a.tool.clone(), a.params.clone(), a.policy.clone()));
                }
            }
            Kind::Column(s) | Kind::Row(s) => s.children.iter().for_each(|c| buttons(c, out)),
            Kind::Scroll { child } => buttons(child, out),
            _ => {}
        }
    }
    buttons(&tree.root, &mut actions);
    assert_eq!(actions[0], ("tutorial-notes.remove".to_owned(), json!({"id": 1}), ActionPolicy::Direct));

    h.engine.screen_event(&i, ScreenEvent::new("new", EventKind::Submit, json!({"value": "typed in the screen"}))).unwrap();
    wait("the submitted note", || screen_texts(&h, &i).1.iter().any(|t| t == "typed in the screen").then_some(()));
    // The Remove button: the UI runs its tool as the person, and the add-on redraws.
    h.ok("tutorial-notes.remove", json!({"id": 1}));
    wait("the removed note", || (!screen_texts(&h, &i).1.iter().any(|t| t == "first")).then_some(()));
    h.ok("screen_close", json!({"instance": i}));
    h.engine.shutdown();
}
