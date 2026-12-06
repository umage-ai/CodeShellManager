//! Reconnecting SSH sessions by hand (docs/ssh-ports.md, "Reconnect"): Reconnect now for one
//! session or every reconnecting one, and Stop retrying. The automatic part is `crate::reconnect`.

use csm_core::models::SessionKind;
use csm_core::reconnect::Retry;
use serde::Deserialize;
use serde_json::{Value, json};

use super::find;
use crate::engine::{Ctx, Reply};
use crate::lifecycle;
use crate::reconnect::{self, mono_ms};
use crate::session::Phase;
use crate::tool::{Effects, ToolError, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};

pub(super) fn specs() -> Vec<ToolSpec> {
    let dial = Effects::MUTATES_STATE.union(Effects::LAUNCHES_PROCESS).union(Effects::ACCESSES_NETWORK);
    vec![
        ToolSpec {
            id: "session_reconnect",
            title: "Reconnect now",
            summary: "Connect an SSH session again at once, with its own settings: a reconnecting session (`ssh.reconnect`) stops waiting for its next attempt, and an exited one starts again. A connected session's ssh is ended first and a fresh connection made (after a network change, when the old one hangs); a busy one needs force: true, unless it is reconnecting (the output is the attempt's own). Its terminal and scrollback stay. Asleep sessions are woken with session_wake instead.",
            toolset: Toolset::Core,
            effects: dial.union(Effects::MAY_DISCARD_DATA),
            input_schema: schema_of::<ReconnectParams>,
            run: session_reconnect,
        },
        ToolSpec {
            id: "session_reconnect_all",
            title: "Reconnect all now",
            summary: "Every SSH session that is waiting to reconnect (`reconnecting`) tries at once instead of at its next attempt. Sessions their add-on holds (an agent that is stopped) are left alone. Connected sessions are not touched.",
            toolset: Toolset::Core,
            effects: dial,
            input_schema: crate::tool::empty_schema,
            run: session_reconnect_all,
        },
        ToolSpec {
            id: "session_reconnect_stop",
            title: "Stop retrying",
            summary: "Stop a reconnecting SSH session's automatic attempts: it stays exited, with its terminal, until Reconnect now, Restart or Wake. An attempt that is already connecting runs on, and is not retried if it fails.",
            toolset: Toolset::Core,
            effects: Effects::MUTATES_STATE,
            input_schema: schema_of::<IdParams>,
            run: session_reconnect_stop,
        },
    ]
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ReconnectParams {
    session_id: String,
    /// Reconnect a connected session even while it is busy (its ssh is ended first).
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct IdParams {
    session_id: String,
}

fn session_reconnect(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: ReconnectParams = parse_params(params)?;
    let i = find(ctx.state, &p.session_id)?;
    let Some(s) = ctx.state.app.sessions.get(i) else { return Err(ToolError::NotFound(format!("no session `{}`", p.session_id))) };
    let name = lifecycle::display_name(ctx.state, &p.session_id);
    if s.kind != SessionKind::Ssh {
        return Err(ToolError::Refused(format!("{name} is not an SSH session; restart it instead (session_restart)")));
    }
    if s.is_dormant {
        return Err(ToolError::Refused(format!("{name} is asleep; wake it instead (session_wake)")));
    }
    if ctx.state.rt.shutting_down {
        return Err(ToolError::Refused("the app is closing".into()));
    }
    if ctx.state.rt.restarting.contains(&p.session_id) {
        return Err(ToolError::Refused(format!("{name} is restarting; it connects again by itself")));
    }
    let phase = ctx.state.rt.sessions.get(&p.session_id).map(|rt| rt.phase);
    if phase == Some(Phase::Starting) {
        return Ok(ToolOutput::new(format!("{name} is already connecting."), json!({"session_id": p.session_id})));
    }
    // A session that is reconnecting (its retry state is still there: waiting, or an attempt that
    // has not stayed up long enough to count as connected) is not refused as busy: the output that
    // makes it look busy is the attempt's own (ssh's banner, tmux redrawing), not work of its own.
    let reconnecting = ctx.state.rt.reconnect.contains_key(&p.session_id);
    if phase == Some(Phase::Live)
        && !p.force
        && !reconnecting
        && let Some(why) = lifecycle::busy_reason(ctx.state, &p.session_id)
    {
        return Err(ToolError::Refused(format!("{name} is busy ({why}). Reconnecting ends its ssh first; pass force: true to do it anyway.")));
    }
    let r = ctx.state.rt.reconnect.entry(p.session_id.clone()).or_insert(Retry { attempt: 1, ..Retry::default() });
    r.attempt = r.attempt.max(1);
    reconnect::attempt(ctx, &p.session_id).map_err(|e| ToolError::Failed(format!("{name} could not reconnect: {e}")))?;
    Ok(ToolOutput::new(format!("Reconnecting {name}."), json!({"session_id": p.session_id})))
}

fn session_reconnect_all(ctx: &mut Ctx<'_>, _params: Value) -> Reply {
    if ctx.state.rt.shutting_down {
        return Err(ToolError::Refused("the app is closing".into()));
    }
    let mut ids: Vec<String> = ctx.state.rt.reconnect.iter().filter(|(_, r)| r.launched_ms.is_none()).map(|(id, _)| id.clone()).collect();
    ids.sort();
    let (held, waiting): (Vec<String>, Vec<String>) = ids.into_iter().partition(|id| reconnect::held(ctx.state, id));
    let mono = mono_ms();
    let mut started = Vec::new();
    for id in waiting {
        if let Some(r) = ctx.state.rt.reconnect.get_mut(&id) {
            r.now(mono);
        }
        if reconnect::attempt(ctx, &id).is_ok() {
            started.push(id);
        }
    }
    let msg = match (started.len(), held.len()) {
        (0, 0) => "No session is waiting to reconnect.".to_owned(),
        (n, 0) => format!("Reconnecting {n} session(s)."),
        (n, h) => format!("Reconnecting {n} session(s); {h} held by their add-on."),
    };
    Ok(ToolOutput::new(msg, json!({"reconnecting": started, "held": held})))
}

fn session_reconnect_stop(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: IdParams = parse_params(params)?;
    find(ctx.state, &p.session_id)?;
    let name = lifecycle::display_name(ctx.state, &p.session_id);
    let Some(r) = ctx.state.rt.reconnect.remove(&p.session_id) else {
        return Ok(ToolOutput::new(format!("{name} is not reconnecting."), json!({"session_id": p.session_id, "stopped": false})));
    };
    if r.launched_ms.is_some() {
        // The attempt that runs now is left alone; if it fails, it is not retried.
        ctx.state.rt.reconnect_stopped.insert(p.session_id.clone());
    }
    ctx.state.touch();
    Ok(ToolOutput::new(format!("{name} stopped retrying."), json!({"session_id": p.session_id, "stopped": true})))
}
