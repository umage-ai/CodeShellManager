//! Settings → General → Start-up: start when the person signs in, and start minimized.
//!
//! "Start CodeShellManager when I sign in" shows what the OS says (`app_autostart_get`, asked
//! each time Settings opens and followed through `SettingChanged { key: "StartAtSignIn" }` when
//! the CLI or an MCP client changes it), never a copy kept here; the switch is
//! `app_autostart_set`. "Start minimized" and its tray choice are ordinary settings
//! (`StartMinimized`, `StartMinimizedToTray`), read by the host at the next start
//! (`crate::start_window`). The tray choice is offered only where there is a tray icon.

use egui::{Id, Ui};
use serde_json::{Value, json};

use super::settings::{caption, section};
use crate::app::{Action, CsmApp};
use crate::backend::Call;
use crate::i18n::{tf, tr};
use crate::widgets;

/// The pseudo-setting key the engine announces a change under (`app_autostart_set`).
pub const STATUS_KEY: &str = "StartAtSignIn";
/// The pseudo-setting key of the Explorer menu switch (`app_explorer_menu_set`).
pub const EXPLORER_KEY: &str = "ExplorerMenu";

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

/// The explanation under the switch, from what the OS said.
pub fn hint(status: &Value) -> String {
    if status.is_null() {
        return tr("settings.startup.checking").into();
    }
    if flag(status, "disabled_by_os") {
        return if cfg!(windows) {
            tr("settings.startup.disabled_task_manager").into()
        } else {
            tr("settings.startup.disabled_desktop").into()
        };
    }
    if flag(status, "enabled") && !flag(status, "current") {
        let program = status.get("program").and_then(Value::as_str).unwrap_or(tr("settings.startup.another_copy"));
        return tf("settings.startup.other_copy", &[program]);
    }
    tr("settings.startup.on").into()
}

pub fn show(ui: &mut Ui, app: &CsmApp, actions: &mut Vec<Action>) {
    section(ui, tr("settings.startup.section"));
    let status = &app.ui.settings.autostart;
    if !status.is_null() && !flag(status, "supported") {
        caption(ui, tr("settings.startup.unsupported"));
    } else {
        let on = flag(status, "enabled");
        if widgets::toggle(ui, on, tr("settings.startup.toggle"), Some(&hint(status))).clicked() && !status.is_null() {
            actions.push(Action::Tool("app_autostart_set", json!({"enabled": !on})));
        }
    }
    explorer_menu(ui, app, actions);
    let minimized = app.ui.settings.bool("StartMinimized").unwrap_or(false);
    let hint = tr("settings.startup.minimized_hint");
    if widgets::toggle(ui, minimized, tr("settings.startup.minimized"), Some(hint)).clicked() {
        actions.push(Action::Tool("settings_set", json!({"key": "StartMinimized", "value": !minimized})));
    }
    // Only where a tray icon exists to show it again (not on Linux, not if the OS refused one).
    if minimized && app.background.tray_available {
        let to_tray = app.ui.settings.bool("StartMinimizedToTray").unwrap_or(false);
        ui.indent(Id::new("start-minimized-to-tray"), |ui| {
            let hint = tr("settings.startup.tray_hint");
            if widgets::toggle(ui, to_tray, tr("settings.startup.tray"), Some(hint)).clicked() {
                actions.push(Action::Tool("settings_set", json!({"key": "StartMinimizedToTray", "value": !to_tray})));
            }
        });
    }
}

/// Settings → General → Start-up: the Explorer right-click entry's own switch, where there is an
/// Explorer (Windows). It shows what the registry says (`app_explorer_menu_get`).
fn explorer_menu(ui: &mut Ui, app: &CsmApp, actions: &mut Vec<Action>) {
    let status = &app.ui.settings.explorer_menu;
    if status.is_null() || !flag(status, "supported") {
        return;
    }
    let shown = flag(status, "shown");
    if widgets::toggle(ui, shown, tr("settings.startup.explorer"), Some(&explorer_hint(status))).clicked() {
        actions.push(Action::Tool("app_explorer_menu_set", json!({"shown": !shown})));
    }
}

/// The explanation under the Explorer switch.
pub fn explorer_hint(status: &Value) -> String {
    if !flag(status, "installed") {
        return tr("settings.startup.explorer_not_installed").into();
    }
    tr("settings.startup.explorer_hint").into()
}

/// Replies this module follows (called for every finished call).
pub(crate) fn on_reply(app: &mut CsmApp, call: &Call, reply: &csm_engine::Reply) {
    if let ("app_autostart_get" | "app_autostart_set", Ok(o)) = (call.id.as_str(), reply) {
        app.ui.settings.autostart = o.data.clone();
    }
    if let ("app_explorer_menu_get" | "app_explorer_menu_set", Ok(o)) = (call.id.as_str(), reply) {
        app.ui.settings.explorer_menu = o.data.clone();
    }
}

/// Events this module follows: a change by the CLI or an MCP client.
pub(crate) fn on_event(app: &mut CsmApp, e: &csm_engine::Event) {
    if let csm_engine::Event::SettingChanged { key, value } = e
        && key == STATUS_KEY
    {
        app.ui.settings.autostart = value.clone();
    } else if let csm_engine::Event::SettingChanged { key, value } = e
        && key == EXPLORER_KEY
    {
        app.ui.settings.explorer_menu = value.clone();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hint_says_what_the_os_said() {
        assert!(hint(&Value::Null).contains("Checking"));
        assert!(hint(&json!({"supported": true, "enabled": false, "disabled_by_os": true})).contains("Turned off"));
        assert!(hint(&json!({"supported": true, "enabled": true, "current": false, "program": "/old/codeshell"})).contains("/old/codeshell"));
        assert!(hint(&json!({"supported": true, "enabled": true, "current": true})).contains("when you sign in"));
    }
}
