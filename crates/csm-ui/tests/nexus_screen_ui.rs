//! The NEXUS add-on's real view trees (the add-on builds them; `crates/csm-nexus/tests/fixtures/`
//! in umage-ai/csm-nexus holds the same files) drawn by the real UI (egui_kittest + AccessKit) on
//! the demo backend: a connected person with no Claude token sees the Claude login, its masked
//! field and its buttons without scrolling; the Agents tab's warning, toolbar and per-row actions
//! (a click, and a double-click on the row); and Settings > Add-ons opening the add-on's screen.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::{Arc, Mutex};

use common::*;
use csm_core::addons::screen::{EventKind, ScreenScope, ScreenTree};
use csm_engine::{DeclaredScreen, PluginRuntime, RunState, ScreenInfo, ScreenPhase};
use csm_ui::app::SettingsSection;
use csm_ui::demo::DemoScreens;
use csm_ui::terminal::lock;
use csm_ui::theme::ThemeKind;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};

type H = Harness<'static, csm_ui::CsmApp>;
type Handle = Arc<Mutex<DemoScreens>>;

/// Setup, connected, the host reporting no Claude token for the person.
const SETUP: &str = include_str!("fixtures/nexus_setup_token_missing.json");
/// Agents, the same host: one agent open in CSM, one running, one stopped; nothing selected.
const AGENTS: &str = include_str!("fixtures/nexus_agents_token_missing.json");

fn declared() -> DeclaredScreen {
    DeclaredScreen {
        addon: "nexus".into(),
        addon_name: "NEXUS".into(),
        id: "nexus.manage".into(),
        title: "NEXUS".into(),
        icon: "server".into(),
        scope: ScreenScope::Global,
        summary: String::new(),
    }
}

/// An app showing the add-on's tree from `fixture` (a `{"rev", "root"}` render, as the add-on sends it).
fn app_with_nexus(fixture: &str) -> (H, Handle) {
    let render: Value = serde_json::from_str(fixture).unwrap();
    let tree = ScreenTree::from_render(&render, "nexus", None).unwrap_or_else(|e| panic!("CSM refuses the add-on's tree: {e}"));
    let b = backend(ThemeKind::Mocha);
    let handle = b.screens_handle();
    {
        let mut g = handle.lock().unwrap();
        g.declared = vec![declared()];
        g.instances = vec![ScreenInfo {
            instance: "i1".into(),
            addon: "nexus".into(),
            addon_name: "NEXUS".into(),
            screen: "nexus.manage".into(),
            title: "NEXUS".into(),
            icon: "server".into(),
            scope: ScreenScope::Global,
            phase: ScreenPhase::Ready,
            popped_out: false,
            error: None,
            rev: tree.rev,
            context: Default::default(),
        }];
        g.trees.insert("i1".into(), Arc::new(tree));
    }
    let mut h = harness(app_with(b));
    settle(&mut h);
    lock(&h.state().ui.screens).active = Some("i1".into());
    settle(&mut h);
    (h, handle)
}

fn calls(h: &H, id: &str) -> Vec<Value> {
    h.state().submitted().iter().filter(|c| c.id == id).map(|c| c.params.clone()).collect()
}

fn events(handle: &Handle) -> Vec<(String, EventKind)> {
    handle.lock().unwrap().events.iter().map(|(_, e)| (e.key.clone(), e.kind)).collect()
}

fn has(h: &H, label: &str) -> bool {
    h.query_by_label(label).is_some()
}

/// The node is drawn inside the window: reachable without scrolling.
fn in_view(h: &H, label: &str) {
    let r = h.get_by_label(label).rect();
    let screen = h.ctx.content_rect();
    assert!(screen.contains_rect(r), "{label} is at {r:?}, outside the window {screen:?}");
}

/// Every widget of the tree is one this CSM draws (an unknown one draws "unsupported: <type>").
fn nothing_dropped(h: &H) {
    assert!(h.query_by_label_contains("unsupported:").is_none(), "the renderer dropped a widget of the NEXUS tree");
}

#[test]
fn the_claude_login_is_the_first_thing_on_setup_and_its_field_and_buttons_are_in_view() {
    let (mut h, handle) = app_with_nexus(SETUP);
    nothing_dropped(&h);
    assert!(has(&h, "Add-on screen: NEXUS (NEXUS)"));
    assert!(has(&h, "No Claude login for your agents."), "the token state, first");
    for label in ["Paste the setup token", "Set token", "Run claude setup-token here"] {
        assert!(has(&h, label), "{label} is drawn");
        in_view(&h, label);
    }
    // The connection is folded to its title; its invite and key forms are inside.
    assert!(has(&h, "Section: Connection"));
    assert!(!has(&h, "Invite code from your admin"), "folded while connected");
    h.get_by_label("Section: Connection").click();
    settle(&mut h);
    assert!(has(&h, "Invite code from your admin") && has(&h, "user@host or an ssh alias"), "unfolds on a click");

    // The masked field sends its value only in the submit, to the add-on.
    h.get_by_label("Paste the setup token").click();
    h.step();
    h.get_by_label("Paste the setup token").type_text("sk-ant-oat01-TEST");
    settle(&mut h);
    h.get_by_label("Set token").click();
    settle(&mut h);
    assert_eq!(events(&handle), vec![("token".to_owned(), EventKind::Submit)]);
    // "Run it here" only opens the New session dialog with the command filled in.
    h.get_by_label("Run claude setup-token here").click();
    settle(&mut h);
    assert_eq!(calls(&h, "session_new_dialog"), vec![json!({"command": "claude setup-token"})]);
}

#[test]
fn the_agents_tab_warns_about_the_token_and_each_row_opens_or_starts_its_agent() {
    let (mut h, handle) = app_with_nexus(AGENTS);
    nothing_dropped(&h);
    assert!(h.query_by_label_contains("No Claude login for your agents:").is_some(), "the warning");
    for label in ["Set Claude token", "New agent", "New project", "Refresh", "Item: uog-1", "Item: uog-2", "Item: api-1", "Focus", "Open", "Start"] {
        assert!(has(&h, label), "{label} is drawn");
        in_view(&h, label);
    }
    h.get_by_label("Set Claude token").click();
    settle(&mut h);
    assert_eq!(events(&handle).last(), Some(&("goto_token".to_owned(), EventKind::Click)));

    // A row's button, without selecting the row first.
    h.get_by_label("Open").click();
    settle(&mut h);
    let open = json!({"addon": "nexus", "remote_id": "agent-uog-2", "focus": true});
    assert_eq!(calls(&h, "remote_open"), vec![open.clone()], "Open runs the add-on's own remote_open as the click");
    assert!(!events(&handle).iter().any(|(k, _)| k == "agents"), "a click on the button is not a click on the row");
    h.get_by_label("Start").click();
    settle(&mut h);
    assert_eq!(events(&handle).last(), Some(&("start:agent-api-1".to_owned(), EventKind::Click)));
    h.get_by_label("Focus").click();
    settle(&mut h);
    assert_eq!(calls(&h, "session_focus"), vec![json!({"session_id": "s1"})]);

    // A double-click on a row presses its first action, after the select of the first click. A
    // second apart from the clicks above, or egui counts a triple click.
    for _ in 0..60 {
        h.step();
    }
    h.get_by_label("Item: uog-2").click();
    h.step();
    h.get_by_label("Item: uog-2").click();
    settle(&mut h);
    assert_eq!(calls(&h, "remote_open"), vec![open.clone(), open], "the double-click opened it");
    assert!(events(&handle).contains(&("agents".to_owned(), EventKind::Select)), "the first click selected the row");
    // A single click only selects.
    let before = events(&handle).len();
    h.get_by_label("Item: api-1").click();
    settle(&mut h);
    assert_eq!(events(&handle)[before..], [("agents".to_owned(), EventKind::Select)]);
}

#[test]
fn settings_add_ons_offers_open_for_a_running_add_ons_screen() {
    let mut b = backend(ThemeKind::Mocha);
    let mut a = csm_ui::demo::demo_claude_usage(true);
    a.id = "nexus".into();
    a.name = "NEXUS".into();
    let mut rt = PluginRuntime::starting();
    rt.state = RunState::Running;
    a.process = Some(rt);
    b.set_addons(vec![a]);
    b.publish();
    b.screens_handle().lock().unwrap().declared = vec![declared()];
    let mut h = harness(app_with(b));
    settle(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, csm_ui::Action::OpenAddonSettings);
    settle(&mut h);
    assert!(matches!(h.state().ui.settings.section, SettingsSection::Addons));
    h.get_by_label("Open NEXUS").click();
    settle(&mut h);
    let active = h.state().model.active.clone().expect("the demo has an active session");
    assert_eq!(calls(&h, "screen_open"), vec![json!({"screen": "nexus.manage", "context": {"session_id": active}})]);
    assert!(!h.state().ui.settings.open, "Settings closes, so the screen shows");
}
