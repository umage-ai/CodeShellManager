//! The engine's tools (docs/tools.md): sessions and the inbox, groups, layout and view, app.
//! Git is in [`git`]; notes and search are in `search`; run commands are a separate module not built yet.

mod addons;
mod app;
mod autostart;
mod backup;
mod bulk;
mod claude_replies;
mod docs;
mod explorer_menu;
pub(crate) mod folder;
pub(crate) mod git;
mod groups;
mod keymap;
mod layout;
pub(crate) mod look;
pub mod open;
pub mod peer;
pub(crate) mod peer_client;
mod platform;
mod ports;
mod runs;
mod screens;
mod search;
mod reconnect;
mod remotes;
pub(crate) mod new_session;
mod new_session_dialog;
mod sessions;
mod slash;
pub(crate) mod star;
mod snapshots;
pub(crate) mod tasks;
mod themes;
pub(crate) mod storage;
pub(crate) mod update;
mod usage;

use serde_json::Value;

use crate::engine::Ctx;
use crate::state::State;
use crate::tool::{Caller, ToolError, ToolSpec};

/// Every engine tool, in palette order.
pub(crate) fn specs() -> Vec<ToolSpec> {
    let mut v = sessions::specs();
    v.extend(claude_replies::specs());
    v.extend(groups::specs());
    v.extend(bulk::specs());
    v.extend(layout::specs());
    v.extend(app::specs());
    v.extend(keymap::specs());
    v.extend(storage::specs());
    v.extend(update::specs());
    v.extend(star::specs());
    v.extend(autostart::specs());
    v.extend(explorer_menu::specs());
    v.extend(git::specs());
    v.extend(runs::specs());
    v.extend(new_session::specs());
    v.extend(new_session_dialog::specs());
    v.extend(folder::specs());
    v.extend(open::specs());
    v.extend(ports::specs());
    v.extend(platform::specs());
    v.extend(look::specs());
    v.extend(themes::specs());
    v.extend(search::specs());
    v.extend(docs::specs());
    v.extend(slash::specs());
    v.extend(backup::specs());
    v.extend(usage::specs());
    v.extend(snapshots::specs());
    v.extend(tasks::specs());
    v.extend(addons::specs());
    v.extend(remotes::specs());
    v.extend(reconnect::specs());
    v.extend(peer::specs());
    v.extend(peer_client::specs());
    v.extend(screens::specs());
    v
}

/// Rules that hold whatever the person would answer, checked before a consent card is shown
/// (and again after it is answered).
pub(crate) fn precheck(id: &str, caller: &Caller, params: &Value, state: &State) -> Option<ToolError> {
    if matches!(id, "session_send_text" | "session_send_command" | "session_drop_paths")
        && let Caller::External { session_id: Some(own), .. } = caller
        && params.get("session_id").and_then(Value::as_str) == Some(own.as_str())
    {
        return Some(ToolError::Refused("a session cannot send input to itself; that would be an agent typing into its own prompt".into()));
    }
    if let Some(e) = network_path_precheck(id, caller, params) {
        return Some(e);
    }
    // A command staged in the New session dialog starts with one Enter. An MCP client that wants
    // a command started has `session_new`, which asks the person (SEC-75).
    if id == "session_new_dialog" && matches!(caller, Caller::External { .. }) && params.get("command").is_some_and(|c| !c.is_null()) {
        return Some(ToolError::Refused(
            "an MCP client cannot fill in the New session dialog's command; call `session_new`, which asks the person".into(),
        ));
    }
    if let Some(e) = peer::precheck(id, caller, state.options.peer_host.as_ref()).or_else(|| peer_client::precheck(id, caller)) {
        return Some(e);
    }
    if let Some(e) = backup::precheck(id, caller).or_else(|| app::precheck(id, caller)).or_else(|| open::precheck(id, caller)).or_else(|| star::precheck(id, caller)) {
        return Some(e);
    }
    if id.starts_with("task_")
        && let Some(e) = tasks::precheck(id, caller, params, state)
    {
        return Some(e);
    }
    None
}

/// The tools that look at a path or folder a caller names, and the parameter that names it.
/// Looking (even at metadata) at a network path makes Windows resolve the host and may send the
/// person's credentials to it, so an MCP client or a paired device may not name one (SEC-74). The
/// app and the CLI may: Explorer's "Open in CodeShellManager" on a share is the person's.
const PATH_PARAMS: [(&str, &str); 8] = [
    ("folder_probe", "path"),
    ("session_new_dialog", "folder"),
    ("notes_import_wpf", "path"),
    ("state_export", "path"),
    ("git_diff", "folder"),
    ("git_show_file", "folder"),
    ("git_ls_files", "folder"),
    ("worktree_list", "folder"),
];

fn network_path_precheck(id: &str, caller: &Caller, params: &Value) -> Option<ToolError> {
    if !caller.is_external() {
        return None;
    }
    let (_, key) = PATH_PARAMS.iter().find(|(tool, _)| *tool == id)?;
    let path = params.get(*key).and_then(Value::as_str)?;
    csm_services::project_docs::is_network_path(path)
        .then(|| ToolError::Refused(format!("`{key}` is a network path; MCP clients and paired devices may name only folders on this machine")))
}

/// The current snapshot, rebuilt first if this step changed anything.
pub(crate) fn current(ctx: &mut Ctx<'_>) -> std::sync::Arc<crate::snapshot::Snapshot> {
    crate::lifecycle::after_step(ctx.state, ctx.engine);
    ctx.state.rt.prev.clone()
}

/// Index of a session, or a clear error.
pub(crate) fn find(state: &State, id: &str) -> Result<usize, ToolError> {
    crate::lifecycle::session_index(state, id).ok_or_else(|| ToolError::NotFound(format!("no session `{id}`; `session_list` shows the ids")))
}

pub(crate) fn find_group(state: &State, id: &str) -> Result<usize, ToolError> {
    state.app.groups.iter().position(|g| g.id == id).ok_or_else(|| ToolError::NotFound(format!("no group `{id}`; `group_list` shows the ids")))
}

/// User-visible names: control and format characters (bidi overrides and isolates, zero-width
/// ones) removed, trimmed, capped. Names are shown on consent cards, where an override could make
/// one session read as another (SEC-79).
pub(crate) fn clean_name(s: &str, cap: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control() && !csm_core::program_status_payload::is_format_char(*c))
        .collect::<String>()
        .trim()
        .chars()
        .take(cap)
        .collect()
}
