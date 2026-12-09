//! Quicker access to paired computers, and the two names of a pairing, on the demo backend (no
//! socket): the palette's "Open remote window: <name>" rows, the remote-window shortcut (one office
//! opens, several show a picker most recently used first, none opens the connect dialog), the main
//! menu's Remote area, the dialog's two name fields, and renaming a paired office from its list.
//! Every window goes through `remote_window_open`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use csm_engine::ToolOutput;
use csm_ui::app::{Action, Overlay};
use csm_ui::backend::Call;
use csm_ui::remote_window::{ConnectDialog, HostRow, RemoteLink, RemoteStatus};
use csm_ui::screens::connect_remote::{self, DEVICE_NAME_LABEL, HOST_NAME_LABEL};
use csm_ui::screens::menus::{self, Entry};
use csm_ui::screens::palette::{self, PalRow};
use csm_ui::theme::ThemeKind;
use egui::{Key, Modifiers};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::{Value, json};

type H = Harness<'static, csm_ui::CsmApp>;

fn local() -> H {
    let mut h = harness(app_with(backend(ThemeKind::Mocha)));
    settle(&mut h);
    h
}

fn remote() -> H {
    let mut b = backend(ThemeKind::Mocha);
    b.set_remote(Some(RemoteStatus { host_name: "OFFICE".into(), address: "10.8.0.2:47300".into(), link: RemoteLink::Connected }));
    let mut h = harness(app_with(b));
    settle(&mut h);
    h
}

fn run(h: &mut H, action: Action) {
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, action);
    settle(h);
}

fn row(id: &str, name: &str, last: Option<u64>) -> HostRow {
    HostRow { host_id: id.into(), name: name.into(), address: format!("10.8.0.{}:47300", id.len()), last_connected: last }
}

fn three() -> Vec<HostRow> {
    vec![row("HOMEPC", "Home", Some(5)), row("LOVELACE", "Lovelace", Some(9)), row("NAS", "Attic", None)]
}

/// The engine's answer to `peer_hosts_list`, as the app would get it.
fn hosts_reply(h: &mut H, hosts: &[HostRow]) {
    let data: Vec<Value> = hosts
        .iter()
        .map(|r| json!({"host_id": r.host_id, "name": r.name, "address": format!("tcp://{}", r.address), "paired_at": 1, "last_connected": r.last_connected}))
        .collect();
    let ctx = h.ctx.clone();
    let call = Call { id: "peer_hosts_list".into(), params: json!({}) };
    connect_remote::on_reply(h.state_mut(), &ctx, &call, &Ok(ToolOutput::new("", Value::Array(data))));
    settle(h);
}

fn opened(h: &H) -> Vec<Value> {
    h.state().submitted().iter().filter(|c| c.id == "remote_window_open").map(|c| c.params.clone()).collect()
}

fn paired_rows(rows: &[PalRow]) -> Vec<(String, String)> {
    rows.iter()
        .filter_map(|r| match r {
            PalRow::PairedHost { host_id, title, .. } => Some((host_id.clone(), title.clone())),
            _ => None,
        })
        .collect()
}

// ── The palette ──────────────────────────────────────────────────────────────────────────────

#[test]
fn the_palette_has_one_remote_window_row_per_paired_computer() {
    let mut h = local();
    run(&mut h, Action::OpenPalette);
    assert!(h.state().submitted().iter().any(|c| c.id == "peer_hosts_list"), "opening the palette reads the paired computers");
    h.state_mut().ui.paired = three();
    let all = paired_rows(&palette::rows(h.state(), ">"));
    assert_eq!(
        all,
        vec![
            ("LOVELACE".into(), "Open remote window: Lovelace".into()),
            ("HOMEPC".into(), "Open remote window: Home".into()),
            ("NAS".into(), "Open remote window: Attic".into()),
        ],
        "one per computer, the most recently used first"
    );
    let typed = paired_rows(&palette::rows(h.state(), "lovel"));
    assert_eq!(typed, vec![("LOVELACE".into(), "Open remote window: Lovelace".into())], "typing finds it by name");
    assert!(paired_rows(&palette::rows(h.state(), "")).is_empty(), "the empty palette stays on sessions");

    // Picking it opens the window through the tool.
    h.state_mut().ui.palette.query = "lovel".into();
    h.step();
    h.get_by_label("Palette: Open remote window: Lovelace").click();
    settle(&mut h);
    assert_eq!(opened(&h), vec![json!({"host_id": "LOVELACE"})]);
}

#[test]
fn a_remote_window_lists_no_paired_computers() {
    let mut h = remote();
    h.state_mut().ui.paired = three();
    assert!(paired_rows(&palette::rows(h.state(), ">")).is_empty());
    assert!(menus::remote_entries(h.state()).is_empty(), "nor does its main menu");
    let before = h.state().submitted().len();
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::ALT, Key::R);
    settle(&mut h);
    assert!(
        !h.state().submitted()[before..].iter().any(|c| c.id == "peer_hosts_list" || c.id == "remote_window_open"),
        "the shortcut does nothing there"
    );
}

// ── The shortcut ─────────────────────────────────────────────────────────────────────────────

#[test]
fn the_shortcut_reads_the_list_and_with_none_paired_opens_the_connect_dialog() {
    let mut h = local();
    h.key_press_modifiers(Modifiers::COMMAND | Modifiers::ALT, Key::R);
    // The demo engine has no paired computers: its answer comes back empty.
    wait_for(&mut h, "the connect dialog", |a| a.ui.overlay == Overlay::ConnectRemote);
    assert!(h.state().submitted().iter().any(|c| c.id == "peer_hosts_list"));
    assert!(!h.state().ui.remote_pick, "the press is answered once");
}

#[test]
fn the_shortcut_with_one_paired_computer_opens_its_window() {
    let mut h = local();
    h.state_mut().ui.remote_pick = true;
    hosts_reply(&mut h, &[row("LOVELACE", "Lovelace", None)]);
    assert_eq!(opened(&h), vec![json!({"host_id": "LOVELACE"})], "straight to the window, through the tool");
    assert_eq!(h.state().ui.overlay, Overlay::None);
}

#[test]
fn the_shortcut_with_several_shows_a_picker_most_recent_first() {
    let mut h = local();
    h.state_mut().ui.remote_pick = true;
    hosts_reply(&mut h, &three());
    assert_eq!(h.state().ui.overlay, Overlay::Palette);
    assert!(h.state().ui.palette.remote_only, "the picker lists the computers alone");
    let rows = palette::rows(h.state(), "");
    assert_eq!(rows.len(), 3, "nothing but the paired computers");
    let ids: Vec<String> = paired_rows(&rows).into_iter().map(|(id, _)| id).collect();
    assert_eq!(ids, vec!["LOVELACE", "HOMEPC", "NAS"]);
    // Enter takes the first: the one used last.
    h.key_press(Key::Enter);
    settle(&mut h);
    assert_eq!(opened(&h), vec![json!({"host_id": "LOVELACE"})]);
    // A plain list read (the palette's own) does not open anything.
    let before = opened(&h).len();
    hosts_reply(&mut h, &three());
    assert_eq!(opened(&h).len(), before);
}

#[test]
fn the_shortcut_is_in_the_keymap_and_rebindable() {
    let keys = csm_core::keymap::Keymap::default();
    assert_eq!(keys.label("ui.remote_window").as_deref(), Some("Ctrl+Alt+R"));
    let mut over = std::collections::BTreeMap::new();
    over.insert("ui.remote_window".to_owned(), vec!["Ctrl+Shift+F9".to_owned()]);
    let rebound = csm_core::keymap::Keymap::new(&over);
    assert!(rebound.skipped().is_empty() && rebound.conflicts().is_empty(), "the new chord is taken as it is");
    assert_eq!(rebound.label("ui.remote_window").as_deref(), Some("Ctrl+Shift+F9"));
}

// ── The main menu ────────────────────────────────────────────────────────────────────────────

#[test]
fn the_main_menu_has_a_remote_area_with_the_paired_computers_and_connect() {
    let mut h = local();
    h.state_mut().ui.paired = three();
    let entries = menus::main_entries(h.state());
    let items = entries
        .iter()
        .find_map(|e| match e {
            Entry::Sub { label, items, .. } if label == "Remote" => Some(items.clone()),
            _ => None,
        })
        .expect("a Remote area");
    let labels: Vec<String> = items
        .iter()
        .filter_map(|e| match e {
            Entry::Item { label, .. } => Some(label.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(labels, vec!["Lovelace", "Home", "Attic", "Connect to another…"], "most recently used first, pairing last");
    let first = items.iter().find_map(|e| match e {
        Entry::Item { action, .. } => Some(action.clone()),
        _ => None,
    });
    let Some(Action::ConnectRemoteOpen { host_id, .. }) = first else { panic!("a computer opens its window") };
    assert_eq!(host_id, "LOVELACE");

    // With nothing paired, the area still offers to pair one.
    h.state_mut().ui.paired.clear();
    let labels: Vec<String> = menus::remote_entries(h.state())
        .iter()
        .filter_map(|e| match e {
            Entry::Item { label, .. } => Some(label.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(labels, vec!["Connect to another…"]);
}

// ── The connect dialog: two names, and rename ─────────────────────────────────────────────────

#[test]
fn the_dialog_asks_for_each_name_in_its_own_field() {
    let mut h = local();
    run(&mut h, Action::OpenConnectRemote);
    assert!(h.query_by_label(HOST_NAME_LABEL).is_some(), "what to call the other computer");
    assert!(h.query_by_label(DEVICE_NAME_LABEL).is_some(), "this computer's name, as the other shows it");
    assert!(h.query_by_label("This laptop's name (optional)").is_none(), "the old, ambiguous field is gone");
    {
        let d = &mut h.state_mut().ui.connect;
        d.link = "csm://pair#demo".into();
        d.host_name = "Lovelace".into();
        d.device_name = "Allans Laptop".into();
    }
    h.step();
    h.get_by_label("Pair").click();
    settle(&mut h);
    let sent: Vec<Value> = h.state().submitted().iter().filter(|c| c.id == "peer_client_pair").map(|c| c.params.clone()).collect();
    // The log keeps the link's secret out; the names are sent as typed.
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["name"], "Lovelace");
    assert_eq!(sent[0]["device_name"], "Allans Laptop");
}

#[test]
fn a_paired_computer_is_renamed_from_the_list() {
    let mut h = local();
    run(&mut h, Action::OpenConnectRemote);
    h.state_mut().ui.connect = ConnectDialog { hosts: vec![row("LOVELACE", "Allans Laptop", None)], hosts_loaded: true, ..ConnectDialog::default() };
    h.step();
    h.get_by_label("Rename").click();
    settle(&mut h);
    assert_eq!(h.state().ui.connect.renaming, Some(("LOVELACE".to_owned(), "Allans Laptop".to_owned())), "the name is edited in place");
    if let Some((_, typed)) = h.state_mut().ui.connect.renaming.as_mut() {
        *typed = "Lovelace".into();
    }
    h.step();
    h.get_by_label("Save").click();
    settle(&mut h);
    let sent: Vec<Value> = h.state().submitted().iter().filter(|c| c.id == "peer_host_rename").map(|c| c.params.clone()).collect();
    assert_eq!(sent, vec![json!({"host_id": "LOVELACE", "name": "Lovelace"})]);
    assert_eq!(h.state().ui.connect.renaming, None);

    // Cancel leaves it as it was.
    run(&mut h, Action::ConnectRemoteRename { host_id: "LOVELACE".into(), name: "Lovelace".into() });
    h.get_by_label("Cancel").click();
    settle(&mut h);
    assert_eq!(h.state().ui.connect.renaming, None);
    assert_eq!(h.state().submitted().iter().filter(|c| c.id == "peer_host_rename").count(), 1, "nothing more was sent");
}

#[test]
fn renaming_is_refused_in_a_remote_window() {
    let mut h = remote();
    run(&mut h, Action::ConnectRemoteRename { host_id: "LOVELACE".into(), name: "x".into() });
    run(&mut h, Action::Tool("peer_host_rename", json!({"host_id": "LOVELACE", "name": "x"})));
    assert!(!h.state().submitted().iter().any(|c| c.id == "peer_host_rename"));
}
