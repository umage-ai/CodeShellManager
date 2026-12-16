//! The terminal font settings through the tools (issue #193): `TerminalFontFamily` takes an
//! installed family or the built-in font and says so when a family is not installed (never a
//! silent no-op), `TerminalSlashedZero` takes true, false or null, and `font_list` lists families.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::H;
use csm_engine::{Caller, ToolError};
use serde_json::{Value, json};

fn mcp() -> Caller {
    Caller::External { client: "an-agent".into(), session_id: None }
}

fn family(h: &H) -> Value {
    h.ok("settings_get", json!({"key": "TerminalFontFamily"})).data["value"].clone()
}

#[test]
fn the_builtin_font_is_saved_as_empty_by_any_of_its_names() {
    let h = H::new();
    assert_eq!(family(&h), json!(""), "the default is the built-in font");
    for v in ["", "JetBrains Mono", "jetbrains mono", "JetBrains Mono (built-in)"] {
        let out = h.ok("settings_set", json!({"key": "TerminalFontFamily", "value": v}));
        assert_eq!(out.data["value"], json!(""), "{v}");
        assert!(out.message.contains("built-in JetBrains Mono"), "{}", out.message);
        assert_eq!(family(&h), json!(""));
    }
}

#[test]
fn a_css_list_or_a_non_string_is_refused_with_a_reason() {
    let h = H::new();
    for v in [json!("'Cascadia Code', Consolas, monospace"), json!(42), json!(null)] {
        match h.ui("settings_set", json!({"key": "TerminalFontFamily", "value": v})) {
            Err(ToolError::InvalidParams(m)) => assert!(m.contains("TerminalFontFamily"), "{m}"),
            other => panic!("{v}: {other:?}"),
        }
    }
}

#[test]
fn a_family_that_is_not_installed_is_an_error_not_silence() {
    let h = H::new();
    for caller in [Caller::Ui, Caller::Cli, mcp()] {
        let r = h.engine.call(caller.clone(), "settings_set", json!({"key": "TerminalFontFamily", "value": "No Such Font Family 7f3a"}));
        match r {
            Err(ToolError::NotFound(m)) => assert!(m.contains("No Such Font Family 7f3a") && m.contains("font_list"), "{m}"),
            other => panic!("{caller:?}: {other:?}"),
        }
    }
    assert_eq!(family(&h), json!(""), "nothing was saved");
}

#[cfg(windows)]
#[test]
fn an_installed_family_is_saved_as_the_font_names_it_and_announced() {
    let h = H::new();
    let events = h.engine.subscribe();
    // MCP clients may change it (cosmetic); the name is matched case-insensitively.
    let out = h.engine.call(mcp(), "settings_set", json!({"key": "terminal_font_family", "value": "consolas"})).unwrap();
    assert_eq!(out.data["value"], json!("Consolas"));
    assert_eq!(family(&h), json!("Consolas"));
    let changed = events
        .try_iter()
        .any(|e| matches!(e, csm_engine::Event::SettingChanged { key, value } if key == "TerminalFontFamily" && value == json!("Consolas")));
    assert!(changed, "the UI follows the change");
}

#[test]
fn slashed_zero_is_true_false_or_null_and_mcp_may_set_it() {
    let h = H::new();
    let get = |h: &H| h.ok("settings_get", json!({"key": "TerminalSlashedZero"})).data["value"].clone();
    assert_eq!(get(&h), Value::Null, "the default follows the font");
    h.engine.call(mcp(), "settings_set", json!({"key": "TerminalSlashedZero", "value": false})).unwrap();
    assert_eq!(get(&h), json!(false));
    h.ok("settings_set", json!({"key": "TerminalSlashedZero", "value": null}));
    assert_eq!(get(&h), Value::Null);
    assert!(matches!(h.ui("settings_set", json!({"key": "TerminalSlashedZero", "value": "yes"})), Err(ToolError::InvalidParams(_))));
}

#[test]
fn font_list_names_the_builtin_and_lists_monospace_families_first() {
    let h = H::new();
    let out = h.ok("font_list", json!({}));
    assert_eq!(out.data["builtin"], json!("JetBrains Mono"));
    let fams = out.data["families"].as_array().unwrap();
    let first_proportional = fams.iter().position(|f| f["monospace"] == json!(false)).unwrap_or(fams.len());
    assert!(fams.iter().skip(first_proportional).all(|f| f["monospace"] == json!(false)), "monospace first");
    assert!(fams.iter().all(|f| f["name"] != json!("JetBrains Mono")), "the built-in is not listed twice");
    let mono = h.engine.call(mcp(), "font_list", json!({"monospace_only": true})).unwrap();
    assert!(mono.data["families"].as_array().unwrap().iter().all(|f| f["monospace"] == json!(true)));
    #[cfg(windows)]
    assert!(fams.iter().any(|f| f["name"] == json!("Consolas") && f["monospace"] == json!(true)));
}
