//! `session_new_dialog`: open the New session dialog, optionally with a folder filled in.
//!
//! This is what Explorer's "Open in CodeShellManager" entry ends in (`codeshell.exe --open-folder
//! "%V"`, `csm_core::open_folder`): the second process hands the folder to the running app through
//! this tool, or, when none runs, the app calls it once it is up. The tool only *shows* the dialog.
//! It never starts a session and never creates a folder: the person picks the command and confirms
//! with the dialog's own button, which is `session_new` (and `folder_probe` / `create_folder` when
//! the folder has gone in the meantime, exactly as for a path typed into the dialog).
//!
//! The folder is untrusted text from a command line: it is cleaned and refused by the pure rules
//! of `csm_core::open_folder`, and its existence is checked on a worker thread (a sleeping network
//! share can take a while), never on the engine thread.

use serde::Deserialize;
use serde_json::{Value, json};

use crate::engine::{Ctx, Reply};
use crate::events::Event;
use crate::tool::{Caller, Effects, ToolError, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};

pub(super) fn specs() -> Vec<ToolSpec> {
    vec![ToolSpec {
        id: "session_new_dialog",
        title: "New session dialog…",
        summary: "Bring the window to the front and open the New session dialog, with `folder` filled in when given (an absolute path to a folder that exists; relative, shell, device and URL paths are refused) and `command` put in its command row when given. It only shows the dialog: nothing starts and nothing is created until the person confirms in it. This is what Explorer's \"Open in CodeShellManager\" entry calls, and what an add-on screen's button may run (for example to offer `claude setup-token`). MCP clients may not give `command` (call `session_new`, which asks) and, like paired devices, may not name a network folder.",
        toolset: Toolset::Core,
        effects: Effects::CHANGES_UI_STATE,
        input_schema: schema_of::<DialogParams>,
        run: session_new_dialog,
    }]
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct DialogParams {
    /// An absolute local folder (or a UNC share folder) that exists. Omit for an empty dialog.
    #[serde(default)]
    folder: Option<String>,
    /// A command line for the dialog's command row (for example `claude setup-token`), for the
    /// person to start or change. One line, at most 1024 characters, no control characters.
    #[serde(default)]
    command: Option<String>,
}

/// The longest `command` the dialog takes, in characters.
const MAX_COMMAND: usize = 1024;

/// The most spaces in a row a command may have: a long run can push the real payload out of the
/// field the person reads.
const MAX_SPACE_RUN: usize = 3;

/// The command for the dialog: trimmed; a blank one is none. Refused: control characters, format
/// characters (bidi overrides and isolates, zero-width ones: they make the text read differently
/// from what runs), any whitespace but a plain space, more than [`MAX_SPACE_RUN`] spaces in a row,
/// and an over-long line. It is filled into a field the person reads before starting it.
pub(crate) fn clean_command(raw: Option<String>) -> Result<Option<String>, String> {
    let Some(c) = raw else { return Ok(None) };
    let c = c.trim();
    if c.is_empty() {
        return Ok(None);
    }
    if c.chars().any(char::is_control) {
        return Err("the command contains control characters".into());
    }
    if c.chars().any(csm_core::program_status_payload::is_format_char) {
        return Err("the command contains invisible formatting characters".into());
    }
    if c.chars().any(|ch| ch.is_whitespace() && ch != ' ') {
        return Err("the command contains whitespace other than plain spaces".into());
    }
    if c.contains(&" ".repeat(MAX_SPACE_RUN + 1)) {
        return Err(format!("the command has more than {MAX_SPACE_RUN} spaces in a row"));
    }
    if c.chars().count() > MAX_COMMAND {
        return Err(format!("the command is longer than {MAX_COMMAND} characters"));
    }
    Ok(Some(c.to_owned()))
}

/// Who filled the command in, for the dialog to say so ("Filled in by ..."). `None` from the app:
/// the person's own click, or an add-on screen's button, which the app names itself.
fn filled_by(caller: &Caller, command: &Option<String>) -> Option<String> {
    command.as_ref()?;
    match caller {
        Caller::Cli => Some("a csm command".into()),
        Caller::External { client, .. } => Some(client.clone()),
        Caller::Peer { name, .. } => Some(format!("paired device {name}")),
        Caller::Ui => None,
    }
}

fn session_new_dialog(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    if matches!(ctx.caller, Caller::Peer { .. }) {
        return Err(ToolError::Refused("a paired device cannot open a dialog on this app's window".into()));
    }
    let p: DialogParams = parse_params(params)?;
    let command = match clean_command(p.command) {
        Ok(c) => c,
        Err(why) => return Err(ToolError::InvalidParams(format!("Could not open the New session dialog: {why}."))),
    };
    let filled_by = filled_by(ctx.caller, &command);
    let Some(raw) = p.folder else {
        ctx.events.emit(Event::NewSessionRequested { folder: None, command, filled_by });
        return Ok(ToolOutput::message("Opened the New session dialog."));
    };
    let folder = match csm_core::open_folder::clean(&raw) {
        Ok(f) => f,
        Err(why) => return Err(refuse(ctx, &why)),
    };
    let Some(reply) = ctx.park() else { return Err(ToolError::Failed("no answer channel".into())) };
    let engine = ctx.engine.clone();
    let quiet = *ctx.caller == Caller::Ui;
    let spawned = std::thread::Builder::new().name("csm-new-dialog".into()).spawn(move || {
        let is_dir = std::fs::metadata(&folder).map(|m| m.is_dir());
        engine.post(Box::new(move |ctx: &mut Ctx<'_>| {
            let answer = match is_dir {
                Ok(true) => {
                    ctx.events.emit(Event::NewSessionRequested { folder: Some(folder.clone()), command, filled_by });
                    Ok(ToolOutput::new(format!("Opened the New session dialog in {folder}."), json!({"folder": folder})))
                }
                Ok(false) => Err(not_shown(ctx, quiet, &format!("{folder} is a file, not a folder"))),
                Err(_) => Err(not_shown(ctx, quiet, &format!("the folder {folder} does not exist or cannot be read"))),
            };
            reply.send(answer);
        }));
    });
    match spawned {
        Ok(_) => Ok(ToolOutput::message("Checking the folder.")),
        Err(e) => Err(ToolError::Failed(format!("could not start the folder check: {e}"))),
    }
}

/// A refusal before any thread: the window comes forward with a toast so the person sees why
/// (the caller may be another process with no window of its own).
fn refuse(ctx: &mut Ctx<'_>, why: &str) -> ToolError {
    let quiet = *ctx.caller == Caller::Ui;
    not_shown(ctx, quiet, why)
}

fn not_shown(ctx: &mut Ctx<'_>, quiet: bool, why: &str) -> ToolError {
    let message = format!("Could not open that folder in a new session: {why}.");
    if !quiet {
        ctx.events.emit(Event::WindowShowRequested);
        // The refusal is also the tool's answer (`ToolError`), which stays English wherever it is
        // read (MCP, the CLI), so the toast carries the same text and no key.
        ctx.events.emit(Event::Toast { message: message.clone(), msg: None });
    }
    ToolError::InvalidParams(message)
}
