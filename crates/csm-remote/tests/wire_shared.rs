//! Three laptops follow one office: each engine version is converted to the wire form once, not
//! once per laptop. Alone in its binary: it counts the process's conversions.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use csm_ui::backend::{Backend as UiBackend, ToolPort};
use serde_json::json;

#[test]
fn every_laptop_shares_one_conversion_per_version() {
    let office = Office::new();
    let (id, _pty, _handle) = office.session();
    let mut laptops: Vec<_> = ["A", "B", "C"].iter().map(|n| connect(&office, None, n).0).collect();
    for b in &mut laptops {
        settle(b, "the connection", |x| live(x) && x.model().sessions.iter().any(|s| s.id == id));
    }
    let (builds, version) = (csm_peer::wire_builds(), office.engine.view().version);
    for i in 0..5 {
        let name = format!("Name {i}");
        office.ui("session_rename", json!({"session_id": id, "name": name})).unwrap();
        for b in &mut laptops {
            settle(b, "the new name", |x| x.model().sessions.iter().any(|s| s.id == id && s.name == name));
        }
    }
    let (builds, versions) = (csm_peer::wire_builds() - builds, office.engine.view().version - version);
    eprintln!("3 laptops, {versions} engine versions: {builds} wire conversions");
    assert!(builds <= usize::try_from(versions).unwrap() + 1, "{builds} conversions for {versions} versions");
}
