//! Automatic reconnect of SSH sessions that opt in (`ssh.reconnect`; docs/ssh-ports.md,
//! "Reconnect"). The pure rules (the backoff, the retry state, wake detection) are in
//! `csm_core::reconnect`; this is the engine side, all of it on the engine thread:
//!
//! - ssh ending with 255, or with a code no remote command can give (Windows OpenSSH exits -1 on
//!   "Connection closed by remote host"; `csm_core::reconnect::ssh_connection_lost`), on such a
//!   session, when nobody closed, slept or restarted it, puts it in the **reconnecting** state
//!   instead of `exited`: its terminal and scrollback stay, and it relaunches after 1, 2, 4, 8,
//!   16, 30 and 60 seconds, then every 60 seconds. Any other exit code (0 after `exit`, a remote
//!   program's own code) ends it as before.
//! - The engine tick reads the wall clock every few seconds; a jump of more than 30 seconds means
//!   the machine slept, and every reconnect session (waiting, connecting or connected) gets a
//!   fresh connection at once, instead of waiting for ssh's keepalive to notice. No OS hooks, no
//!   `unsafe`, no thread of its own: the engine already wakes every 100 ms.
//! - The add-on that opened a session may hold its retries (`session_annotate` `reconnect`), so a
//!   stopped agent is not dialled every minute.
//!
//! A relaunch is an ordinary `launch` (the same argv: these sessions run a remote command that
//! reattaches, such as `tmux new-session -A`). The new terminal starts with the old one's screen
//! and scrollback replayed into it, so nothing the person could read is lost; tmux then redraws.

use std::sync::OnceLock;
use std::time::Instant;

use csm_core::models::SessionKind;
use csm_core::reconnect::{Retry, STABLE_MS, ssh_connection_lost};
use serde::Serialize;

use crate::engine::Ctx;
use crate::lifecycle;
use crate::session::{Phase, now_ms};
use crate::state::State;

/// How much scrollback a relaunch carries into the new terminal.
const SEED_HISTORY: usize = 5000;

/// What the sidebar row and the pane show about a reconnecting session (`SessionView::reconnect`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReconnectView {
    /// The attempt that is coming, or running (1-based).
    pub attempt: u32,
    /// When it starts (epoch ms); `None` while it runs or while held.
    pub next_at_ms: Option<i64>,
    /// The add-on that opened the session holds the retries.
    pub held: bool,
    /// An attempt is running and has not printed anything yet.
    pub connecting: bool,
}

/// Milliseconds on a monotonic clock (any origin): the retry schedule's time.
pub(crate) fn mono_ms() -> u64 {
    static ORIGIN: OnceLock<Instant> = OnceLock::new();
    let origin = *ORIGIN.get_or_init(Instant::now);
    u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn unit_ms(state: &State) -> u64 {
    u64::try_from(state.options.reconnect.unit.as_millis()).unwrap_or(1000).max(1)
}

/// The session exists, runs over ssh, opted in, and is not asleep.
fn wants(state: &State, id: &str) -> bool {
    state.app.sessions.iter().any(|s| s.id == id && s.kind == SessionKind::Ssh && s.ssh_reconnect && !s.is_dormant)
}

/// The add-on that opened the session holds its retries.
pub(crate) fn held(state: &State, id: &str) -> bool {
    state.rt.plugin_marks.get(id).is_some_and(|m| m.reconnect_hold)
}

/// What the snapshot shows for `id`: `None` unless it is reconnecting (waiting for an attempt,
/// or running one that has not printed anything yet).
pub(crate) fn view(state: &State, id: &str) -> Option<ReconnectView> {
    let r = state.rt.reconnect.get(id)?;
    if r.launched_ms.is_some() && r.connected {
        return None;
    }
    let held = held(state, id);
    let next_at_ms = if held { None } else { r.wait_ms(mono_ms()).map(|w| now_ms().saturating_add(i64::try_from(w).unwrap_or(i64::MAX))) };
    Some(ReconnectView { attempt: r.attempt.max(1), next_at_ms, held, connecting: r.launched_ms.is_some() })
}

/// From `on_exited`: the process of a live session ended by itself with `code`. True when the
/// session now waits to reconnect; false when it stays exited (and any retry state goes).
pub(crate) fn on_exit(state: &mut State, id: &str, code: Option<i32>) -> bool {
    let lost = ssh_connection_lost(code);
    if !lost || !wants(state, id) || state.rt.shutting_down || state.rt.restarting.contains(id) || state.rt.reconnect_stopped.contains(id) {
        state.rt.reconnect.remove(id);
        return false;
    }
    let unit = unit_ms(state);
    let r = state.rt.reconnect.entry(id.to_owned()).or_default();
    r.dropped(mono_ms(), unit);
    log::info!("session {id}: ssh lost the connection (exit {code:?}); reconnect attempt {} in {} ms", r.attempt, r.wait_ms(mono_ms()).unwrap_or(0));
    true
}

/// Forgets a session's retries (it was closed, slept, restarted, or the app is quitting).
pub(crate) fn forget(state: &mut State, id: &str) {
    if state.rt.reconnect.remove(id).is_some() {
        state.touch();
    }
}

/// Every engine tick: notice a wake, drop retries nobody wants any more, mark attempts that got
/// through, and start the attempts that are due.
pub(crate) fn tick(ctx: &mut Ctx<'_>) {
    if ctx.state.rt.shutting_down {
        return;
    }
    let now = Instant::now();
    let every = ctx.state.options.reconnect.wake_check;
    if ctx.state.rt.wake_checked.is_none_or(|t| now.saturating_duration_since(t) >= every) {
        ctx.state.rt.wake_checked = Some(now);
        let wall = (ctx.state.options.reconnect.wall_clock)();
        if ctx.state.rt.wake.observe(wall) {
            woke(ctx);
        }
    }
    if ctx.state.rt.reconnect.is_empty() {
        return;
    }
    let mono = mono_ms();
    let stable = STABLE_MS.saturating_mul(unit_ms(ctx.state)) / 1000;
    let ids: Vec<String> = ctx.state.rt.reconnect.keys().cloned().collect();
    let mut due = Vec::new();
    for id in ids {
        if !wants(ctx.state, &id) || ctx.state.rt.restarting.contains(&id) {
            forget(ctx.state, &id);
            continue;
        }
        let live = ctx.state.rt.sessions.get(&id).filter(|rt| rt.phase == Phase::Live);
        let output = live.is_some_and(|rt| rt.io.last_output().is_some());
        let is_live = live.is_some();
        let held = held(ctx.state, &id);
        let Some(r) = ctx.state.rt.reconnect.get_mut(&id) else { continue };
        if let Some(l) = r.launched_ms {
            if output && !r.connected {
                // The attempt got through (ssh printed, tmux redrew): the row shows its status again.
                r.connected = true;
                log::info!("session {id}: reconnected (attempt {})", r.attempt);
                ctx.state.touch();
            }
            if is_live && mono.saturating_sub(l) >= stable {
                // Up for a while: a working connection. The next drop starts the backoff again.
                ctx.state.rt.reconnect.remove(&id);
            }
            continue;
        }
        if r.is_due(mono, held) {
            due.push(id);
        }
    }
    for id in due {
        let _ = attempt(ctx, &id);
    }
}

/// The machine slept (the wall clock jumped): every reconnect session that is not held gets a
/// fresh connection now. A waiting one is due at once; a live one (its connection most likely
/// died while asleep) is relaunched. A relaunch is harmless if the connection had survived: the
/// remote command reattaches.
fn woke(ctx: &mut Ctx<'_>) {
    let mono = mono_ms();
    let ids: Vec<String> = ctx
        .state
        .app
        .sessions
        .iter()
        .filter(|s| s.kind == SessionKind::Ssh && s.ssh_reconnect && !s.is_dormant)
        .map(|s| s.id.clone())
        .filter(|id| !held(ctx.state, id) && !ctx.state.rt.restarting.contains(id) && !ctx.state.rt.reconnect_stopped.contains(id))
        .collect();
    log::info!("the wall clock jumped (the machine slept?): reconnecting {} SSH session(s) now", ids.len());
    for id in ids {
        let live = ctx.state.rt.sessions.get(&id).is_some_and(|rt| rt.phase == Phase::Live);
        match ctx.state.rt.reconnect.get_mut(&id) {
            Some(r) if r.launched_ms.is_none() => r.now(mono),
            Some(_) if live => {
                let _ = attempt(ctx, &id);
            }
            Some(_) => {}
            None if live => {
                ctx.state.rt.reconnect.insert(id.clone(), Retry { attempt: 1, ..Retry::default() });
                let _ = attempt(ctx, &id);
            }
            None => {}
        }
    }
    ctx.state.touch();
}

/// Starts one attempt now: relaunches the session with the same settings, its old screen and
/// scrollback replayed into the new terminal. A launch that is refused (the session's settings
/// are no longer valid) ends the retries, and the session stays exited.
pub(crate) fn attempt(ctx: &mut Ctx<'_>, id: &str) -> Result<(), String> {
    let old = ctx.state.rt.sessions.get(id).map(|rt| rt.io.clone());
    let mono = mono_ms();
    if let Err(msg) = lifecycle::launch(ctx, id, true) {
        log::warn!("session {id}: could not reconnect: {msg}");
        forget(ctx.state, id);
        let name = lifecycle::display_name(ctx.state, id);
        ctx.events.toast_msg(csm_peer_proto::keys::COULD_NOT_RECONNECT, &[name.as_str(), msg.as_str()], format!("Could not reconnect {name}: {msg}"));
        return Err(msg);
    }
    if let Some(rt) = ctx.state.rt.sessions.get_mut(id) {
        rt.background = true;
    }
    let attempt_n = ctx.state.rt.reconnect.entry(id.to_owned()).or_insert(Retry { attempt: 1, ..Retry::default() });
    attempt_n.attempt = attempt_n.attempt.max(1);
    attempt_n.launched(mono);
    log::info!("session {id}: reconnect attempt {}", attempt_n.attempt);
    let Some(new) = ctx.state.rt.sessions.get(id).map(|rt| rt.io.clone()) else { return Ok(()) };
    if let Some(old) = old {
        // The old process is gone (or was just killed), so its terminal lock is free in a moment.
        let (vt, size) = {
            let mut t = old.lock_terminal();
            let size = t.size();
            (csm_term::replay::serialize(&mut t, SEED_HISTORY), size)
        };
        {
            let mut t = new.lock_terminal();
            t.resize(size);
            new.note_size(size);
            t.advance(&vt);
            // A replayed title or status report is not news from the new process.
            let _ = t.take_events();
        }
        // A pane may already have drawn the new, empty terminal: the seeded screen is a change.
        new.bump();
        *new.first_size.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(size);
        // The pane already has its size: no need to wait for it to be measured again. A
        // background start (a wake from sleep reconnects many at once), unless focused: a pane
        // that shows it reports its size to the new run's handle, which promotes it
        // (`SessionIo::request_spawn`), so a visible split pane never waits its turn.
        lifecycle::start_spawn(ctx, id, new.instance, false);
    }
    ctx.state.touch();
    Ok(())
}
