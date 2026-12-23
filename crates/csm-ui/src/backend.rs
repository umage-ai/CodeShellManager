//! The seam between the screens and whatever owns the state.
//!
//! - Screens read a [`UiModel`] snapshot and draw [`TerminalSource`]s. They never mutate the
//!   model: every action goes through [`ToolPort::submit`] (for the engine, [`EnginePort`]:
//!   `engine.submit(Caller::Ui, "<tool_id>", params)`), and the replies are polled once a frame.
//!   The port also lists the tools the palette, menus and settings show.
//! - Widget-level input (keys into the focused pane, scroll, selection, resize) goes straight to
//!   the session's [`TerminalSource`]; it is not a tool.
//!
//! # The two backends
//!
//! - [`crate::EngineBackend`] (the real app): `model()` maps `engine.view()`, `terminal()` adapts
//!   the engine's `TerminalHandle`, `on_reply` only reports (the engine applied the effect),
//!   `on_event` turns `FocusRequested`, `Toast`, `QuitProgress` and `QuitReady` into notices.
//! - [`crate::demo::DemoBackend`] (`codeshell --demo`, screenshots, UI tests): the mock-up's data,
//!   applying each call's effect to its own model.
//!
//! Ephemeral UI state that is deliberately not a tool: the palette/quick-open query text, open
//! menus, an in-progress divider drag (the drag's end *is* a tool call: `layout_set` /
//! `inbox_panel_set`).

use std::cell::RefCell;
use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use csm_engine::{Caller, Effects, Engine, Event, Registry, Reply, ToolSpec, Toolset};
use serde_json::Value;

use crate::model::{SessionId, UiModel};
use crate::msg::Msg;
use crate::terminal::TerminalSource;

/// One tool call the UI made.
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub id: String,
    pub params: Value,
}

/// One tool as the UI sees it: everything in a [`ToolSpec`] except the function. Owned, so a port
/// can hand it out without borrowing from the engine (or from a connection).
#[derive(Debug, Clone, PartialEq)]
pub struct ToolInfo {
    pub id: String,
    pub title: String,
    pub summary: String,
    pub toolset: Toolset,
    pub effects: Effects,
    pub input_schema: Value,
}

impl ToolInfo {
    /// The owned view of a spec, with the input schema the registry gives it (a dynamic tool's
    /// own schema, else the spec's).
    pub fn from_spec(spec: &ToolSpec, input_schema: Value) -> ToolInfo {
        ToolInfo {
            id: spec.id.to_string(),
            title: spec.title.to_string(),
            summary: spec.summary.to_string(),
            toolset: spec.toolset,
            effects: spec.effects,
            input_schema,
        }
    }
}

/// Where the UI's tool calls go, and where its tool list comes from. The engine is one port
/// ([`EnginePort`]); a remote client can be another. Nothing here blocks.
pub trait ToolPort {
    /// Submits `id` with `params`; the reply is picked up by [`ToolPort::poll`].
    fn submit(&mut self, id: &str, params: Value);
    /// Finished calls and new events since the last poll.
    fn poll(&mut self) -> (Vec<(Call, Reply)>, Vec<Event>);
    /// Whether replies are still outstanding (the frame loop keeps polling while they are).
    fn busy(&self) -> bool;
    /// Wakes `ctx` when a reply arrives, so the frame loop need not repaint at the display rate
    /// while calls are out. Called once a frame; `false`: this port cannot, keep polling while busy.
    fn wake_on_reply(&mut self, _ctx: &egui::Context) -> bool {
        false
    }
    /// Calls submitted so far (most recent last), for tests and diagnostics.
    fn submitted(&self) -> &[Call];
    /// Every tool the port offers now, in registration order (built-in tools first). Shared, so
    /// holding it costs an `Arc` clone.
    fn tools(&self) -> Arc<[ToolInfo]>;
    /// One tool by id (a copy).
    fn tool(&self, id: &str) -> Option<ToolInfo> {
        self.tools().iter().find(|t| t.id == id).cloned()
    }
    /// Whether the port offers a tool with this id.
    fn has_tool(&self, id: &str) -> bool {
        self.tools().iter().any(|t| t.id == id)
    }
    /// The effects a tool declares (`None` when the port does not offer it).
    fn effects(&self, id: &str) -> Option<Effects> {
        self.tools().iter().find(|t| t.id == id).map(|t| t.effects)
    }
    /// The engine behind the port, for tests and diagnostics. A remote port has none.
    fn engine(&self) -> Option<Engine> {
        None
    }
}

/// Something the backend wants the UI to show after a reply or an event.
#[derive(Debug, Clone, PartialEq)]
pub enum Notice {
    Toast(Msg),
    /// A tool the person ran failed: why, drawn as an error toast that stays longer.
    Error(Msg),
    /// Bring this session into view (switch rail tab, focus its pane).
    Focus(SessionId),
    /// Show this add-on screen in the view strip (`screen_open`).
    FocusScreen(String),
    /// `app_quit` finished (every process is gone, the state is saved): close the window.
    QuitReady,
    /// A session set the clipboard (OSC 52; the setting allows it): put the text on it.
    Clipboard(String),
}

/// What owns the state the screens draw. See the module docs for the real-engine mapping.
pub trait Backend {
    /// The snapshot to draw this frame. Cheap: an `Arc` clone.
    fn model(&self) -> Arc<UiModel>;
    /// The terminal a pane shows.
    fn terminal(&self, id: &str) -> Option<Arc<dyn TerminalSource>>;
    /// A call finished. The demo applies its effect here; the real engine already has. `port` is
    /// the port the call went through, for the tool facts a reply depends on (its effects).
    fn on_reply(&mut self, call: &Call, reply: &Reply, port: &dyn ToolPort) -> Vec<Notice>;
    /// An engine event.
    fn on_event(&mut self, event: &Event) -> Vec<Notice>;
    /// Once a frame, before drawing (timers, repaint scheduling).
    fn tick(&mut self, _ctx: &egui::Context) -> Vec<Notice> {
        Vec::new()
    }
    /// Ids of the sessions a quit would cut off (running and really busy), when the backend can
    /// tell. `None` makes the quit prompt fall back to the displayed statuses.
    fn busy_sessions(&self) -> Option<Vec<String>> {
        None
    }
    /// The add-on screens open now (the view strip's tabs). Empty without a screens-capable
    /// backend.
    fn screens(&self) -> Vec<csm_engine::ScreenInfo> {
        Vec::new()
    }
    /// The screens running add-ons offer (the palette's "Open ..." rows).
    fn screen_declared(&self) -> Vec<csm_engine::DeclaredScreen> {
        Vec::new()
    }
    /// The validated view tree of an open screen: an `Arc` clone, never waits for the add-on.
    fn screen_tree(&self, _instance: &str) -> Option<Arc<csm_core::addons::screen::ScreenTree>> {
        None
    }
    /// A widget in an add-on screen raised an event for its plugin. Widget-level input like a
    /// keystroke into a pane, so not a tool. Never blocks; `Err` is a message to show.
    fn screen_event(&mut self, _instance: &str, _event: csm_core::addons::screen::ScreenEvent) -> Result<(), String> {
        Ok(())
    }
    /// The live output of a run command's last run (the Runs tab reads its tail when the
    /// generation changes). `None`: the model's `RunView::output` is all there is (the demo).
    fn run_output(&self, _session: &str, _run: &str) -> Option<csm_engine::RunOutputHandle> {
        None
    }
    /// The host and link of a remote window; `None` for a window with its own engine. Cheap.
    fn remote(&self) -> Option<crate::remote_window::RemoteStatus> {
        None
    }
    /// The panes this frame drew (every session with a visible pane, floating or torn off), and
    /// the session that has focus (`driver`: the pane that types, for a remote host's PTY size).
    /// Called once a frame, after the panes are drawn. A remote window subscribes the terminals
    /// shown here and drops the others; the engine has nothing to do.
    fn show_panes(&mut self, _visible: &[String], _driver: Option<&str>) {}
    /// What the window drew that follows live output: the sessions whose screens were read
    /// (panes, previews, torn-off windows, the Board's "doing now" lines) and the run outputs the
    /// Runs tab showed. Called once a frame after drawing, and with nothing while the window is
    /// hidden. A backend that wakes the UI on output (the engine's waker) wakes it only for these;
    /// status changes still wake it through the snapshot.
    fn watch_output(&mut self, _terminals: &[String], _runs: &[(String, String)]) {}
    /// Starts uploading local files into the folder of `session` on the host. Only a remote window
    /// has a host; the rest refuse. Returns the drop's id at once: the work (reading the files,
    /// sending them) runs on the link's thread, and its progress comes back through
    /// [`Backend::upload_events`]. Nothing is pasted here: the UI pastes when the drop is done.
    fn upload_files(&mut self, _session: &str, _paths: Vec<String>) -> Result<u64, String> {
        Err("Uploads go to a remote window's office; this window has none.".into())
    }
    /// Starts uploading the image on the laptop's clipboard, as a file, into the folder of
    /// `session` (remote windows only). The clipboard is read off the UI thread. A clipboard with
    /// no image reports as a failed drop.
    fn upload_clipboard_image(&mut self, _session: &str) -> Result<u64, String> {
        Err("Pasting an image needs a remote window.".into())
    }
    /// Cancels a drop: its partial files are deleted on the host and nothing is pasted.
    fn upload_cancel(&mut self, _drop: u64) {}
    /// What happened to the uploads since the last call, in order. Called once a frame.
    fn upload_events(&mut self) -> Vec<UploadEvent> {
        Vec::new()
    }
}

/// What an upload is doing, as the UI shows it. A drop is one or more files sent to one session's
/// folder on the host; the paste into the session is the UI's job once [`UploadEvent::Done`] comes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadEvent {
    /// Bytes written on the host so far, across the drop. `file` is the file now being sent.
    Progress { drop: u64, sent: u64, total: u64, files_done: usize, files_total: usize, file: String },
    /// Every file is in place on the host, in drop order. The UI pastes `paths` into `session`.
    Done { drop: u64, session: SessionId, paths: Vec<String> },
    /// Nothing was kept: `message` says why, in words for the person.
    Failed { drop: u64, message: String },
    /// Cancelled by the person; the host deleted the partial files.
    Cancelled { drop: u64 },
}

/// The engine as a [`ToolPort`]: submits to the engine as `Caller::Ui`, and polls the replies and
/// the engine's events. Never blocks.
pub struct EnginePort {
    engine: Engine,
    events: Receiver<Event>,
    /// The calls out, shared with the thread that wakes the UI when a reply comes.
    calls: Arc<Calls>,
    /// Submission order, so replies are handed out in the order the calls were made.
    seq: u64,
    log: Vec<Call>,
    /// The last tool list and the registry it was built from. Rebuilt only when the engine swaps
    /// its registry (add-on tools came or went). Only the UI thread reads it.
    tools: RefCell<ToolCache>,
}

/// The calls waiting for a reply and the replies not yet polled. The UI thread submits and polls;
/// the reply watcher (started by [`ToolPort::wake_on_reply`]) moves finished calls to `done` and
/// requests a repaint, so the frame loop does not spin at the display's rate while calls are out.
#[derive(Default)]
struct Calls {
    state: Mutex<CallState>,
    /// Signalled when a call is submitted or the port is dropped.
    changed: Condvar,
}

#[derive(Default)]
struct CallState {
    pending: Vec<(u64, Call, Receiver<Reply>)>,
    done: Vec<(u64, Call, Reply)>,
    /// The watcher could not be started (no retry, no log line every frame).
    failed: bool,
    /// The context to wake; the watcher runs once this is set.
    ctx: Option<egui::Context>,
    stop: bool,
    /// When a call was last submitted or answered: the watcher looks often just after.
    active_at: Option<std::time::Instant>,
    /// Looks the watcher took.
    #[cfg(test)]
    checks: u64,
    /// Tests stretch the slow pace, so a wait a new call fails to end is told apart from one it
    /// ends by far more than scheduling noise.
    #[cfg(test)]
    slow_check: Option<Duration>,
}

/// How often the reply watcher looks while calls are out (never while none are), for
/// [`REPLY_FAST_FOR`] after a call was submitted or answered: most replies come in that time.
const REPLY_CHECK: Duration = Duration::from_millis(4);
const REPLY_FAST_FOR: Duration = Duration::from_millis(100);
/// How often it looks after that (a call that runs for long: `app_quit`, a slow git or update
/// check). A new call ends the wait and brings back the fast pace.
const REPLY_CHECK_SLOW: Duration = Duration::from_millis(25);

/// The watcher's pace, `quiet` after the last submit or reply.
fn reply_pace(quiet: Duration) -> Duration {
    if quiet < REPLY_FAST_FOR { REPLY_CHECK } else { REPLY_CHECK_SLOW }
}

impl Calls {
    fn lock(&self) -> std::sync::MutexGuard<'_, CallState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Moves every finished call to `done`; whether any did.
    fn collect(st: &mut CallState) -> bool {
        let before = st.done.len();
        let mut i = 0;
        while i < st.pending.len() {
            let reply = match st.pending.get(i).map(|(_, _, rx)| rx.try_recv()) {
                Some(Ok(reply)) => reply,
                Some(Err(TryRecvError::Disconnected)) => Err(csm_engine::ToolError::Failed("the engine stopped".into())),
                Some(Err(TryRecvError::Empty)) | None => {
                    i += 1;
                    continue;
                }
            };
            let (seq, call, _) = st.pending.remove(i);
            st.done.push((seq, call, reply));
        }
        st.done.len() > before
    }

    /// The watcher: parked while no call is out, else checks at [`reply_pace`] and wakes the UI
    /// when a reply came. A submitted call ends its wait at once.
    fn watch(self: Arc<Self>) {
        let mut st = self.lock();
        loop {
            while !st.stop && st.pending.is_empty() {
                st = self.changed.wait(st).unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if st.stop {
                return;
            }
            #[cfg(test)]
            {
                st.checks += 1;
            }
            let now = std::time::Instant::now();
            let wake = if Self::collect(&mut st) {
                st.active_at = Some(now);
                st.ctx.clone()
            } else {
                None
            };
            if let Some(ctx) = wake {
                drop(st);
                ctx.request_repaint();
                st = self.lock();
            }
            let quiet = st.active_at.map_or(Duration::MAX, |t| now.saturating_duration_since(t));
            let pace = reply_pace(quiet);
            #[cfg(test)]
            let pace = if pace == REPLY_CHECK_SLOW { st.slow_check.unwrap_or(pace) } else { pace };
            st = self.changed.wait_timeout(st, pace).map_or_else(|e| e.into_inner().0, |(g, _)| g);
        }
    }
}

impl Drop for EnginePort {
    fn drop(&mut self) {
        self.calls.lock().stop = true;
        self.calls.changed.notify_all();
    }
}

/// The registry a tool list was built from, and the list.
type ToolCache = Option<(Arc<Registry>, Arc<[ToolInfo]>)>;

/// How many submitted calls are remembered for [`ToolPort::submitted`].
const LOG_MAX: usize = 256;

impl EnginePort {
    pub fn new(engine: Engine) -> Self {
        let events = engine.subscribe();
        Self { engine, events, calls: Arc::default(), seq: 0, log: Vec::new(), tools: RefCell::new(None) }
    }
}

/// The params as they may be logged or kept in the call history: a secret or free-text parameter
/// is replaced with `"<redacted>"`. The engine itself always gets the real params. Redaction goes
/// by the name of the field, so a new tool with a `token` or `link` field is covered without a
/// list of tools: secrets (`link`, `token`, `secret`, `password`, `passphrase`, `authorization`,
/// private and API keys), what is typed into a session by a send, paste or broadcast tool (`text`,
/// `body`, `message`, `prompt`), and the value of a setting whose name looks secret.
pub fn redacted_params(id: &str, params: &Value) -> Value {
    let mut shown = params.clone();
    if id == "peer_relay_set"
        && let Some(obj) = shown.as_object_mut()
        && obj.contains_key("access")
    {
        obj.insert("access".to_owned(), Value::String("<redacted>".to_owned()));
    }
    let typed = ["send", "paste", "broadcast", "input"].iter().any(|w| id.contains(w));
    redact_value(&mut shown, typed);
    if id == "settings_set"
        && let Some(obj) = shown.as_object_mut()
        && obj.get("key").and_then(Value::as_str).is_some_and(secret_name)
        && obj.contains_key("value")
    {
        obj.insert("value".to_owned(), Value::String(REDACTED.to_owned()));
    }
    shown
}

const REDACTED: &str = "<redacted>";

/// Whether a field of this name holds a secret.
fn secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "link" || ["token", "secret", "password", "passphrase", "authorization", "api_key", "private_key", "access_key", "credential"].iter().any(|w| n.contains(w))
}

fn redact_value(v: &mut Value, typed: bool) {
    match v {
        Value::Object(m) => {
            for (k, child) in m.iter_mut() {
                let free_text = typed && matches!(k.to_ascii_lowercase().as_str(), "text" | "body" | "message" | "prompt");
                if (secret_name(k) || free_text) && !child.is_null() {
                    *child = Value::String(REDACTED.to_owned());
                } else {
                    redact_value(child, typed);
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|c| redact_value(c, typed)),
        _ => {}
    }
}

impl ToolPort for EnginePort {
    /// `engine.submit(Caller::Ui, id, params)`; the reply is picked up by [`ToolPort::poll`].
    fn submit(&mut self, id: &str, params: Value) {
        // The log, the call history and the debug line get the redacted params; the engine gets the real ones.
        let shown = redacted_params(id, &params);
        log::debug!("ui → {id} {shown}");
        let call = Call { id: id.to_string(), params: shown };
        let rx = self.engine.submit(Caller::Ui, &call.id, params);
        if self.log.len() >= LOG_MAX {
            self.log.remove(0);
        }
        self.log.push(call.clone());
        self.seq += 1;
        let mut st = self.calls.lock();
        st.pending.push((self.seq, call, rx));
        st.active_at = Some(std::time::Instant::now());
        drop(st);
        self.calls.changed.notify_all();
    }

    fn poll(&mut self) -> (Vec<(Call, Reply)>, Vec<Event>) {
        let mut done = {
            let mut st = self.calls.lock();
            Calls::collect(&mut st);
            std::mem::take(&mut st.done)
        };
        done.sort_by_key(|(seq, _, _)| *seq);
        let done = done.into_iter().map(|(_, call, reply)| (call, reply)).collect();
        let mut events = Vec::new();
        while let Ok(e) = self.events.try_recv() {
            events.push(e);
        }
        (done, events)
    }

    fn busy(&self) -> bool {
        let st = self.calls.lock();
        !st.pending.is_empty() || !st.done.is_empty()
    }

    /// Starts the reply watcher once (see [`Calls`]).
    fn wake_on_reply(&mut self, ctx: &egui::Context) -> bool {
        let mut st = self.calls.lock();
        if st.ctx.is_some() || st.failed {
            return !st.failed;
        }
        let calls = self.calls.clone();
        match std::thread::Builder::new().name("csm-ui-replies".into()).spawn(move || calls.watch()) {
            Ok(_) => {
                st.ctx = Some(ctx.clone());
                true
            }
            Err(e) => {
                log::error!("ui: no reply watcher ({e}); the frame loop polls while calls are out");
                st.failed = true;
                false
            }
        }
    }

    fn submitted(&self) -> &[Call] {
        &self.log
    }

    fn engine(&self) -> Option<Engine> {
        Some(self.engine.clone())
    }

    fn tools(&self) -> Arc<[ToolInfo]> {
        let reg = self.engine.registry();
        let mut cache = self.tools.borrow_mut();
        if let Some((cached, list)) = cache.as_ref()
            && Arc::ptr_eq(cached, &reg)
        {
            return list.clone();
        }
        let list: Arc<[ToolInfo]> = reg.all().iter().map(|s| ToolInfo::from_spec(s, reg.schema(s))).collect();
        *cache = Some((reg, list.clone()));
        list
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use serde_json::json;


    #[test]
    fn secrets_and_typed_text_are_redacted_by_field_name_in_the_call_log() {
        let pair = redacted_params("peer_client_pair", &json!({"link": "csm://pair/abc?t=secret", "name": "Office"}));
        assert_eq!(pair, json!({"link": "<redacted>", "name": "Office"}));
        let send = redacted_params("session_send_text", &json!({"session_id": "s1", "text": "my password is hunter2", "submit": true}));
        assert_eq!(send, json!({"session_id": "s1", "text": "<redacted>", "submit": true}));
        // A tool that does not type anything keeps its text (a note is not a secret).
        assert_eq!(redacted_params("note_set", &json!({"session_id": "s1", "text": "todo"}))["text"], "todo");
        // Nested secrets and settings whose name looks secret.
        assert_eq!(redacted_params("x", &json!({"a": [{"api_token": "t"}]})), json!({"a": [{"api_token": "<redacted>"}]}));
        assert_eq!(redacted_params("settings_set", &json!({"key": "RelayToken", "value": "t"})), json!({"key": "RelayToken", "value": "<redacted>"}));
        assert_eq!(redacted_params("settings_set", &json!({"key": "Theme", "value": "mocha"}))["value"], "mocha");
    }
    #[test]
    fn the_engine_port_lists_the_registry_and_round_trips_a_call() {
        let engine = crate::demo_engine().expect("the demo engine starts");
        let mut port = EnginePort::new(engine.clone());
        let listed = port.tools();
        let reg = engine.registry();
        assert_eq!(listed.len(), reg.all().len());
        assert!(listed.iter().zip(reg.all()).all(|(t, s)| t.id == s.id && t.title == s.title));
        assert!(port.has_tool("session_list") && !port.has_tool("no_such_tool"));
        assert_eq!(port.effects("session_list"), reg.get("session_list").map(|s| s.effects));
        assert!(Arc::ptr_eq(&listed, &port.tools()), "an unchanged registry gives the same list");

        port.submit("session_list", serde_json::json!({}));
        assert!(port.busy());
        assert_eq!(port.submitted().last().map(|c| c.id.as_str()), Some("session_list"));
        let mut replies = Vec::new();
        for _ in 0..500 {
            replies.extend(port.poll().0);
            if !replies.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(replies.len(), 1, "the engine answers the call");
        assert!(!port.busy());
    }

    #[test]
    fn a_reply_wakes_the_window_without_a_poll_and_replies_keep_their_order() {
        let engine = crate::demo_engine().expect("the demo engine starts");
        let mut port = EnginePort::new(engine.clone());
        let ctx = egui::Context::default();
        let woken = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = woken.clone();
        ctx.set_request_repaint_callback(move |_| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        });
        assert!(port.wake_on_reply(&ctx));
        assert!(port.wake_on_reply(&ctx), "one watcher, started once");
        port.submit("session_list", serde_json::json!({}));
        port.submit("group_list", serde_json::json!({}));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while woken.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            assert!(std::time::Instant::now() < deadline, "the reply wakes the window by itself");
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let mut ids = Vec::new();
        while port.busy() {
            assert!(std::time::Instant::now() < deadline);
            ids.extend(port.poll().0.into_iter().map(|(c, _)| c.id));
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(ids, ["session_list", "group_list"], "in the order they were made");
        engine.shutdown();
    }

    #[test]
    fn a_long_call_is_watched_slowly_and_a_new_call_quickly() {
        use std::time::{Duration, Instant};
        let calls: Arc<Calls> = Arc::default();
        let call = |id: &str| Call { id: id.into(), params: Value::Null };
        // A call that runs for long (`app_quit`): its reply never comes in this test.
        let (_long_tx, long_rx) = std::sync::mpsc::channel::<Reply>();
        {
            let mut st = calls.lock();
            st.ctx = Some(egui::Context::default());
            st.pending.push((1, call("app_quit"), long_rx));
            st.active_at = Some(Instant::now());
        }
        let watcher = {
            let calls = calls.clone();
            std::thread::spawn(move || calls.watch())
        };
        std::thread::sleep(Duration::from_millis(150));
        let before = calls.lock().checks;
        std::thread::sleep(Duration::from_millis(250));
        let looked = calls.lock().checks - before;
        assert!(looked <= 12, "about every 25 ms once the call has run for a while, not every 4 ms: {looked} looks in 250 ms");
        // The slow wait stretched to 10 s: once the watcher took one more look, it is in that wait
        // (it holds the lock from the look until it waits).
        let seen = {
            let mut st = calls.lock();
            st.slow_check = Some(Duration::from_secs(10));
            st.checks
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        while calls.lock().checks == seen {
            assert!(Instant::now() < deadline, "the watcher keeps looking");
            std::thread::sleep(Duration::from_millis(1));
        }
        // A new call, answered at once: the watcher wakes for it and has it at once, far inside
        // the 10 s it would otherwise wait.
        let (tx, rx) = std::sync::mpsc::channel::<Reply>();
        tx.send(Ok(csm_engine::ToolOutput::new("ok", Value::Null))).unwrap();
        let sent = Instant::now();
        {
            let mut st = calls.lock();
            st.pending.push((2, call("session_list"), rx));
            st.active_at = Some(sent);
        }
        calls.changed.notify_all();
        while calls.lock().done.is_empty() {
            assert!(sent.elapsed() < Duration::from_secs(3), "a new call is looked at at once, not after the slow wait");
            std::thread::sleep(Duration::from_millis(1));
        }
        calls.lock().stop = true;
        calls.changed.notify_all();
        watcher.join().unwrap();
    }

    #[test]
    fn the_reply_watcher_slows_down_only_after_a_quiet_while() {
        assert_eq!(reply_pace(Duration::ZERO), REPLY_CHECK);
        assert_eq!(reply_pace(REPLY_FAST_FOR / 2), REPLY_CHECK);
        assert_eq!(reply_pace(REPLY_FAST_FOR), REPLY_CHECK_SLOW);
        assert_eq!(reply_pace(Duration::MAX), REPLY_CHECK_SLOW);
    }
}
