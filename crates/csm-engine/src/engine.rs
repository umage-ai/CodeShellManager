//! The engine thread: one owner of all state, every action a tool call.
//!
//! - [`Engine::call`] blocks (CLI, MCP, tests). [`Engine::submit`] returns a receiver the UI polls
//!   once a frame, so the UI thread never waits on the engine.
//! - Calls run one at a time on the engine thread, in arrival order. A tool must not block: slow
//!   work (spawning, git, waiting for exit) goes to a worker that reports back with
//!   [`Engine::post`] / an event.
//! - An [`Caller::External`] call whose effects [`Effects::needs_consent`] is parked until the
//!   person answers in the app (`consent_answer`, UI only) or it times out. A grant ("always for
//!   this client") skips the question next time.
//! - A panicking tool becomes [`ToolError::Failed`]; the engine thread keeps running.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use crate::events::{Event, Events};
use crate::plugins::{self, CallFn, PostFn};
use crate::registry::{DynamicTool, Registry, is_add_on_tool_id};
use crate::session::TerminalHandle;
use crate::snapshot::Snapshot;
use crate::state::State;
use crate::tool::{Caller, Effects, ToolError, ToolOutput, ToolSpec, Toolset, empty_schema, parse_params, schema_of};

/// How long an external call waits for the person to answer a consent question.
pub const CONSENT_TIMEOUT: Duration = Duration::from_secs(120);
/// Requests one client may have waiting for the person, and all clients together. A flood is
/// refused with a clear error instead of stacking cards.
pub const MAX_PENDING_PER_CLIENT: usize = 8;
pub const MAX_PENDING_TOTAL: usize = 32;
/// The most characters of a request's parameters a card carries; the rest is cut with a note.
pub const MAX_CARD_PARAMS_CHARS: usize = 2000;

pub type Reply = Result<ToolOutput, ToolError>;

/// What a tool sees while it runs.
pub struct Ctx<'a> {
    pub state: &'a mut State,
    pub caller: &'a Caller,
    pub events: &'a Events,
    pub registry: Arc<Registry>,
    /// Lets a tool hand work to a background thread that later re-enters the engine
    /// (`engine.post(...)`) without holding the state.
    pub engine: &'a Engine,
    /// The reply channel of the running call, for tools that answer later ([`Ctx::park`]).
    reply: Option<Sender<Reply>>,
}

impl Ctx<'_> {
    /// Takes over the reply of the running call: the tool's own return value is then ignored,
    /// and the reply is sent later with [`ParkedReply::send`] (from a job or an event). `None`
    /// outside a tool call (a posted job has nobody to answer).
    pub fn park(&mut self) -> Option<ParkedReply> {
        self.reply.take().map(ParkedReply)
    }
}

/// The reply of a call that completes later (`session_wait`, a restart, a screen read).
pub struct ParkedReply(Sender<Reply>);

impl ParkedReply {
    /// Sent from the engine thread (a tool, or a job posted back by a worker), the reply is held
    /// until the next snapshot is published, so a caller that reads `engine.view()` right after
    /// the reply sees the change it describes. From any other thread it goes out at once: a worker
    /// that hasn't touched the state has nothing to publish.
    pub fn send(self, reply: Reply) {
        if ON_ENGINE_THREAD.with(Cell::get) {
            DEFERRED.with(|d| d.borrow_mut().push((self.0, reply)));
        } else {
            let _ = self.0.send(reply);
        }
    }
}

thread_local! {
    static ON_ENGINE_THREAD: Cell<bool> = const { Cell::new(false) };
    static DEFERRED: RefCell<Vec<(Sender<Reply>, Reply)>> = const { RefCell::new(Vec::new()) };
}

/// Send the replies held by [`ParkedReply::send`]. Called right after a snapshot is published
/// (`lifecycle::after_step`) and when the engine thread ends.
pub(crate) fn flush_deferred_replies() {
    let held = DEFERRED.with(|d| std::mem::take(&mut *d.borrow_mut()));
    for (tx, reply) in held {
        let _ = tx.send(reply);
    }
}

impl std::fmt::Debug for ParkedReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ParkedReply")
    }
}

/// Work posted back to the engine thread by a background worker.
pub type Job = Box<dyn FnOnce(&mut Ctx<'_>) + Send>;

enum Msg {
    Call { caller: Caller, id: String, params: Value, reply: Sender<Reply>, watch: Option<Weak<()>> },
    Post(Job),
    Shutdown,
}

/// A call parked until the person answers.
struct Pending {
    caller: Caller,
    spec: ToolSpec,
    params: Value,
    reply: Sender<Reply>,
    asked_at: Instant,
    /// For a New session form run by a non-person caller: the add-on tool it runs and that tool's
    /// effects (`tools::new_session::consent_target`). Shown on the card; never saved as a grant.
    target: Option<Value>,
    /// The exact text the call would type into a session (`task_assign`), shown on the card.
    preview: Option<String>,
    /// The caller's [`CallGuard`], for a call submitted with [`Engine::submit_watched`]: once the
    /// caller drops it (its client went away), the request is withdrawn and its card goes.
    watch: Option<Weak<()>>,
    /// Where an "always" answer would hold (SEC-80), taken when the card was raised; `None` when
    /// the card offers no "always" (a paired device, a form's add-on tool, a tool that turns on
    /// an extension, a caller naming a session that is not ours).
    always: Option<GrantScope>,
    /// The calling session and the sessions the call acts on, as they were when the card was
    /// raised (SEC-79): kind, host, folder and a short id, so a renamed session cannot pass for
    /// another.
    sessions: Value,
}

/// The scope of a grant, and the words the card's button uses for it.
#[derive(Debug, Clone)]
struct GrantScope {
    key: String,
    label: String,
}

/// Held by a remote caller (the IPC bridge, for one `csm` / `csm mcp` call) for as long as it
/// still wants the answer to a call it submitted with [`Engine::submit_watched`]. Dropping it
/// says the caller went away: a consent request the call waits on is withdrawn within one engine
/// tick (the card disappears, [`Event::ConsentResolved`]) and the call never runs.
#[derive(Debug)]
pub struct CallGuard {
    _alive: Arc<()>,
}

/// Whether the caller behind `watch` dropped its [`CallGuard`].
fn caller_gone(watch: &Option<Weak<()>>) -> bool {
    watch.as_ref().is_some_and(|w| w.strong_count() == 0)
}

/// A remembered "always allow": this client may call this tool without asking. Kept in the
/// state (`AppState::mcp_grants`), so it survives a restart; `grant_list` / `grant_revoke`.
pub use csm_core::models::McpGrant as Grant;

/// The tools of each process add-on, with the generation of the process that registered them.
type PluginTools = BTreeMap<String, (u64, Vec<DynamicTool>)>;

/// Cheap to clone; all clones talk to the same engine thread.
#[derive(Clone)]
pub struct Engine {
    tx: Sender<Msg>,
    events: Events,
    /// The current registry: built-in tools plus the running process add-ons' tools. Replaced
    /// as a whole when an add-on's tools change (`set_plugin_tools`).
    registry: Arc<RwLock<Arc<Registry>>>,
    /// The tools each process add-on registered, with the generation of the process that did.
    plugin_tools: Arc<Mutex<PluginTools>>,
    /// The process add-ons (`plugins.rs`).
    pub(crate) host: Arc<plugins::Host>,
    joined: Arc<Mutex<Option<thread::JoinHandle<()>>>>,
    view: Arc<Mutex<Arc<Snapshot>>>,
    /// Text a session asked to put on the clipboard (OSC 52), waiting for the UI (issue #156).
    /// Kept here, not in an event: events reach IPC clients, the clipboard must not.
    clipboard: Arc<Mutex<Option<String>>>,
    /// Why the state could not be saved when the engine thread ended (`None`: saved, or nothing
    /// to save in this mode). Read after [`Engine::shutdown`] to keep the run marker unclean.
    unsaved_at_exit: Arc<Mutex<Option<String>>>,
}

impl Engine {
    /// Start the engine thread with `state` and any extra tools (each a `specs()` list). Every
    /// engine tool (sessions, groups, layout, app) is always registered; `tools` adds more.
    /// The restore loop starts right away when `state` has sessions to restore.
    pub fn start(state: State, tools: Vec<ToolSpec>) -> Result<Engine, ToolError> {
        let registry = Registry::new(builtin_specs().into_iter().chain(crate::tools::specs()).chain(tools).collect())?;
        // An "always" for a tool that turns on an extension is never honoured (SEC-76); one kept
        // by an older version is dropped here.
        let mut state = state;
        let before = state.app.mcp_grants.len();
        state.app.mcp_grants.retain(|g| registry.get(&g.tool).is_none_or(may_always));
        if state.app.mcp_grants.len() != before {
            log::info!("dropped {} grant(s) for tools that turn on an extension", before - state.app.mcp_grants.len());
            state.persist();
        }
        let (tx, rx) = mpsc::channel::<Msg>();
        let events = Events::default();
        // The process add-ons' host reaches the engine only through these: a job to post, and a
        // call that waits for the answer. Neither holds the engine, so there is no reference cycle.
        let post: PostFn = {
            let tx = tx.clone();
            Arc::new(move |job: Job| {
                let _ = tx.send(Msg::Post(job));
            })
        };
        let call: CallFn = {
            let tx = tx.clone();
            Arc::new(move |caller: Caller, id: &str, params: Value| {
                let (reply, rx) = mpsc::channel();
                if tx.send(Msg::Call { caller, id: id.to_string(), params, reply, watch: None }).is_err() {
                    return Err(ToolError::Failed("the engine stopped".into()));
                }
                rx.recv_timeout(CONSENT_TIMEOUT + Duration::from_secs(30))
                    .unwrap_or_else(|_| Err(ToolError::TimedOut(format!("`{id}` did not answer"))))
            })
        };
        let host = Arc::new(plugins::Host::start(post, call, events.subscribe(), crate::plugin_screens::ScreenStore::new(events.clone())));
        let engine = Engine {
            tx,
            events: events.clone(),
            registry: Arc::new(RwLock::new(Arc::new(registry))),
            plugin_tools: Arc::new(Mutex::new(BTreeMap::new())),
            host,
            joined: Arc::new(Mutex::new(None)),
            view: Arc::new(Mutex::new(Arc::new(Snapshot::default()))),
            clipboard: Arc::new(Mutex::new(None)),
            unsaved_at_exit: Arc::new(Mutex::new(None)),
        };
        let worker = engine.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<()>();
        let handle = thread::Builder::new()
            .name("csm-engine".into())
            .spawn(move || run_loop(worker, state, rx, ready_tx))
            .map_err(|e| ToolError::Failed(format!("could not start the engine thread: {e}")))?;
        *engine.joined.lock().unwrap_or_else(PoisonError::into_inner) = Some(handle);
        // Return only once the first snapshot is published, so `view()` right after `start` is
        // the loaded state, never the empty placeholder (a slow machine used to show an empty app
        // for its first frames). Bounded: start-up does no blocking work on this thread.
        if ready_rx.recv_timeout(Duration::from_secs(10)).is_err() {
            log::warn!("the engine's first snapshot took more than 10 s");
        }
        Ok(engine)
    }

    /// The current registry: the built-in tools and the running process add-ons' tools. A
    /// snapshot; it does not change under the caller.
    pub fn registry(&self) -> Arc<Registry> {
        self.registry.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The generation of the process whose tools are registered for `addon`, if any.
    pub(crate) fn plugin_tool_gen(&self, addon: &str) -> Option<u64> {
        self.plugin_tools.lock().unwrap_or_else(PoisonError::into_inner).get(addon).map(|(g, _)| *g)
    }

    /// The add-ons that have tools registered.
    pub(crate) fn plugin_tool_owners(&self) -> Vec<String> {
        self.plugin_tools.lock().unwrap_or_else(PoisonError::into_inner).keys().cloned().collect()
    }

    /// Sets the tools of one add-on process (`generation`). A process older than the one whose tools are
    /// registered is ignored, so a stopped process cannot overwrite its replacement. Engine thread.
    pub(crate) fn set_plugin_tools(&self, addon: &str, generation: u64, tools: Vec<DynamicTool>) {
        {
            let mut map = self.plugin_tools.lock().unwrap_or_else(PoisonError::into_inner);
            if map.get(addon).is_some_and(|(old, _)| *old > generation) {
                return;
            }
            if tools.is_empty() {
                map.remove(addon);
            } else {
                map.insert(addon.to_owned(), (generation, tools));
            }
        }
        self.rebuild_registry();
    }

    /// Removes an add-on's tools whatever process they came from. Engine thread.
    pub(crate) fn clear_plugin_tools(&self, addon: &str) {
        self.plugin_tools.lock().unwrap_or_else(PoisonError::into_inner).remove(addon);
        self.rebuild_registry();
    }

    /// Rebuilds the registry from the built-in tools and every add-on's tools. An add-on whose
    /// tools clash with a built-in tool or another add-on's is left out (and logged); the rest
    /// still register.
    fn rebuild_registry(&self) {
        let map = self.plugin_tools.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let mut slot = self.registry.write().unwrap_or_else(PoisonError::into_inner);
        let mut accepted: Vec<DynamicTool> = Vec::new();
        for (addon, (_, tools)) in &map {
            let mut trial = accepted.clone();
            trial.extend(tools.iter().cloned());
            match slot.with_dynamic(&trial) {
                Ok(_) => accepted = trial,
                Err(e) => log::error!("the tools of add-on `{addon}` were not registered: {e}"),
            }
        }
        match slot.with_dynamic(&accepted) {
            Ok(next) => *slot = Arc::new(next),
            Err(e) => log::error!("add-on tools were not registered: {e}"),
        }
    }

    /// The add-on screens: what running add-ons declared, the open instances and their trees.
    /// One short lock per call; safe to read every frame.
    pub fn screens(&self) -> &crate::ScreenStore {
        self.host.screens()
    }

    /// A widget in an add-on screen raised an event (a click, a selection, a submitted text):
    /// sent to the plugin that owns the screen. Widget-level input like a keystroke into a pane,
    /// so it is not a tool; what a button does is (`action` buttons run a tool). Never blocks:
    /// a full queue holds a `change` event and refuses the others.
    pub fn screen_event(&self, instance: &str, event: csm_core::addons::screen::ScreenEvent) -> Result<(), ToolError> {
        let addon = self.screens().instance(instance).map(|i| i.addon);
        let link = addon.and_then(|a| self.host.link(&a));
        crate::plugin_screens::send_event(self.screens(), link, instance, event)
    }

    /// Subscribe to engine events (UI, IPC clients, the MCP bridge).
    pub fn subscribe(&self) -> Receiver<Event> {
        self.events.subscribe()
    }

    /// The current read model, republished after every state change. One short lock to clone
    /// an `Arc`: safe to call every frame from the UI thread.
    pub fn view(&self) -> Arc<Snapshot> {
        self.view.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// The terminal of a live session, for rendering and widget-level input.
    pub fn terminal(&self, session_id: &str) -> Option<TerminalHandle> {
        self.view().terminal(session_id).cloned()
    }

    /// The text a session last asked to put on the clipboard (OSC 52), once: the UI calls this
    /// when it sees [`Event::ClipboardOffered`] and sets the clipboard itself. One short lock,
    /// like [`Engine::view`].
    pub fn take_clipboard(&self) -> Option<String> {
        self.clipboard.lock().unwrap_or_else(PoisonError::into_inner).take()
    }

    pub(crate) fn offer_clipboard(&self, text: String) {
        *self.clipboard.lock().unwrap_or_else(PoisonError::into_inner) = Some(text);
    }

    pub(crate) fn publish(&self, snapshot: Arc<Snapshot>) {
        *self.view.lock().unwrap_or_else(PoisonError::into_inner) = snapshot;
    }

    pub(crate) fn events(&self) -> &Events {
        &self.events
    }

    /// Run a tool and wait for its result. Never call this from the UI thread or from inside a tool.
    pub fn call(&self, caller: Caller, id: &str, params: Value) -> Reply {
        let rx = self.submit(caller, id, params);
        rx.recv().unwrap_or_else(|_| Err(ToolError::Failed("the engine stopped".into())))
    }

    /// Queue a tool call; poll the receiver (`try_recv`) for the result.
    pub fn submit(&self, caller: Caller, id: &str, params: Value) -> Receiver<Reply> {
        self.submit_inner(caller, id, params, None)
    }

    /// [`Engine::submit`] for a caller that can go away while the call waits for the person (an
    /// IPC client): keep the [`CallGuard`] while the answer is still wanted, drop it when the
    /// client is gone, and a consent card the call raised is withdrawn instead of staying up
    /// until it times out.
    pub fn submit_watched(&self, caller: Caller, id: &str, params: Value) -> (Receiver<Reply>, CallGuard) {
        let alive = Arc::new(());
        let rx = self.submit_inner(caller, id, params, Some(Arc::downgrade(&alive)));
        (rx, CallGuard { _alive: alive })
    }

    fn submit_inner(&self, caller: Caller, id: &str, params: Value, watch: Option<Weak<()>>) -> Receiver<Reply> {
        let (reply, rx) = mpsc::channel();
        let msg = Msg::Call { caller, id: id.to_string(), params, reply: reply.clone(), watch };
        if self.tx.send(msg).is_err() {
            let _ = reply.send(Err(ToolError::Failed("the engine stopped".into())));
        }
        rx
    }

    /// Run `job` on the engine thread (from a background worker).
    pub fn post(&self, job: Job) {
        let _ = self.tx.send(Msg::Post(job));
    }

    /// A first run of the stable app that found a beta's `state.json` (`persist::beta_import_offer`):
    /// shows the offer to import it (a standing warning with the `state_import_beta` button).
    pub fn offer_beta_import(&self, path: std::path::PathBuf) {
        self.post(Box::new(move |ctx| {
            ctx.state.rt.beta_offer = Some(path);
            ctx.state.touch();
        }));
    }

    /// Stop the engine thread and wait for it.
    pub fn shutdown(&self) {
        let _ = self.tx.send(Msg::Shutdown);
        let handle = self.joined.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(h) = handle {
            let _ = h.join();
        }
        // After the engine thread: no tool can start a plugin any more; the plugins stop within the budget.
        self.host.shutdown();
    }

    /// After [`Self::shutdown`]: why the last state could not be written, when it could not (the
    /// app keeps its run marker unclean then, so the next start says so). `None`: saved, or
    /// nothing is saved in this mode.
    pub fn unsaved_at_exit(&self) -> Option<String> {
        self.unsaved_at_exit.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// How often the engine wakes with nothing to do (fallback starts, waits, heuristics, saves).
const TICK: Duration = Duration::from_millis(100);
/// The most queued messages handled before the snapshot is published.
const MAX_BATCH: usize = 64;

fn run_loop(engine: Engine, mut state: State, rx: Receiver<Msg>, ready: Sender<()>) {
    ON_ENGINE_THREAD.with(|f| f.set(true));
    let mut pending: HashMap<u64, Pending> = HashMap::new();
    let mut next_id: u64 = 1;
    {
        let mut c = ctx(&mut state, &Caller::Ui, &engine, None);
        if catch_unwind(AssertUnwindSafe(|| crate::lifecycle::on_start(&mut c))).is_err() {
            engine.events.emit(Event::Error { message: "Restoring the sessions failed unexpectedly.".into(), msg: None });
        }
    }
    state.rt.dirty = true;
    crate::lifecycle::after_step(&mut state, &engine);
    let _ = ready.send(());
    let mut last_tick: Option<Instant> = None;
    'run: loop {
        // Sleep until the next tick is due, or a message comes.
        let wait = last_tick.map_or(Duration::ZERO, |t| TICK.saturating_sub(t.elapsed()));
        let mut msg = match rx.recv_timeout(wait) {
            Ok(m) => Some(m),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };
        expire(&mut pending, &engine.events);
        // The scheduled work runs once per TICK, however many messages arrive.
        if last_tick.is_none_or(|t| t.elapsed() >= TICK) {
            last_tick = Some(Instant::now());
            let mut c = ctx(&mut state, &Caller::Ui, &engine, None);
            if catch_unwind(AssertUnwindSafe(|| crate::lifecycle::tick(&mut c))).is_err() {
                engine.events.emit(Event::Error { message: "A scheduled task failed unexpectedly.".into(), msg: None });
            }
        }
        // Messages already queued are handled together and published once (a burst of output
        // events from many sessions is one snapshot, not one each). A tool call still publishes
        // before it answers (`run_tool`).
        let mut handled = 0;
        while let Some(m) = msg.take() {
            if !handle(m, &engine, &mut state, &mut pending, &mut next_id) {
                break 'run;
            }
            handled += 1;
            if handled < MAX_BATCH {
                msg = rx.try_recv().ok();
            }
        }
        crate::lifecycle::after_step(&mut state, &engine);
    }
    for (_, p) in pending.drain() {
        let _ = p.reply.send(Err(ToolError::Failed("the app is closing".into())));
    }
    let unsaved = crate::lifecycle::on_exit(&mut state);
    *engine.unsaved_at_exit.lock().unwrap_or_else(PoisonError::into_inner) = unsaved;
    flush_deferred_replies();
}

/// One message. Returns false to stop the loop.
fn handle(msg: Msg, engine: &Engine, state: &mut State, pending: &mut HashMap<u64, Pending>, next_id: &mut u64) -> bool {
    {
        match msg {
            Msg::Shutdown => return false,
            Msg::Post(job) => {
                let mut ctx = ctx(state, &Caller::Ui, engine, None);
                if catch_unwind(AssertUnwindSafe(|| job(&mut ctx))).is_err() {
                    engine.events.emit(Event::Error { message: "A background task failed unexpectedly.".into(), msg: None });
                }
            }
            Msg::Call { caller, id, params, reply, watch } => {
                // Consent bookkeeping is handled here, not in a tool, so no tool can skip it.
                match id.as_str() {
                    "consent_answer" => {
                        let r = answer(&caller, params, pending, state, engine);
                        let _ = reply.send(r);
                        return true;
                    }
                    "consent_list" => {
                        // The app, and a paired device at Full, see every request. A client sees its
                        // own; anyone else (the CLI included: an MCP bridge can arrive as it) sees none.
                        let sees_all = caller == Caller::Ui || trusted_full_peer(state, &caller);
                        let mut rows: Vec<(&u64, &Pending)> = pending
                            .iter()
                            .filter(|(_, p)| match (&caller, &p.caller) {
                                _ if sees_all => true,
                                (Caller::External { client: me, .. }, Caller::External { client, .. }) => me == client,
                                _ => false,
                            })
                            .collect();
                        rows.sort_by_key(|(k, _)| **k);
                        let list: Vec<Value> = rows.into_iter().map(|(k, p)| pending_json(*k, p)).collect();
                        let _ = reply.send(Ok(ToolOutput::new(format!("{} waiting", list.len()), json!(list))));
                        return true;
                    }
                    _ => {}
                }
                let Some(spec) = engine.registry().get(&id).copied() else {
                    let _ = reply.send(Err(ToolError::UnknownTool(id)));
                    return true;
                };
                // Rules that hold whatever the person would answer are checked before asking.
                if let Some(err) = crate::tools::precheck(spec.id, &caller, &params, state) {
                    let _ = reply.send(Err(err));
                    return true;
                }
                if let Some(err) = crate::tools::peer::level_gate(&caller, &spec) {
                    state.options.peer_host.audit(crate::peer_host::AuditEvent::Refused { tool: spec.id.to_owned(), caller: caller.describe() });
                    let _ = reply.send(Err(err));
                    return true;
                }
                // Every non-read call of a paired device is logged, whatever its outcome.
                crate::tools::peer::audit_peer_call(state.options.peer_host.as_ref(), &caller, &spec, &params);
                // Who is asked about, if anyone. An MCP client asks for every tool that needs
                // consent. A paired device asks only when the person has not trusted it, and only
                // for what types into a session or starts a process (`peer_consent_needed`); the
                // keystrokes of its terminal window are not tool calls and never come here.
                let asker: Option<String> = match &caller {
                    Caller::External { client, .. } => Some(client.clone()),
                    Caller::Peer { device_id, .. } => Some(device_id.clone()),
                    _ => None,
                };
                if let Some(asker) = asker {
                    // A New session form runs an add-on tool whose effects the form's own do not
                    // show, so each such call asks, with that tool on the card, and a grant never
                    // covers it: "always allow" on a form means "allow once".
                    let registry = engine.registry();
                    let target =
                        crate::tools::new_session::consent_target(&state.rt.addons, spec.id, &params, |t| registry.get(t).map(|s| s.effects));
                    // A grant holds for one client, one tool and one project (SEC-80), never for a
                    // tool that turns on an extension (SEC-76) or a form's add-on tool.
                    let always = match &caller {
                        Caller::External { .. } if target.is_none() && may_always(&spec) => grant_scope(state, &caller),
                        _ => None,
                    };
                    let needs = match &caller {
                        Caller::External { client, .. } => {
                            let granted = always.as_ref().is_some_and(|scope| {
                                state.app.mcp_grants.iter().any(|g| &g.client == client && g.tool == spec.id && g.scope == scope.key)
                            }) || (target.is_none() && may_always(&spec) && plugins::standing_call(&state.rt.addons, &caller, spec.id));
                            spec.effects.needs_consent() && !granted
                        }
                        _ => peer_consent_needed(state, &caller, &spec, target.is_some()),
                    };
                    if needs {
                        // Its client left while the call was queued: nobody would see the answer.
                        if caller_gone(&watch) {
                            let _ = reply.send(Err(ToolError::Failed(format!("the caller of `{}` went away before it was asked", spec.id))));
                            return true;
                        }
                        let mine = pending.values().filter(|p| asker_of(&p.caller) == Some(asker.as_str())).count();
                        if mine >= MAX_PENDING_PER_CLIENT || pending.len() >= MAX_PENDING_TOTAL {
                            let who = match &caller {
                                Caller::Peer { name, .. } => name.clone(),
                                _ => asker.clone(),
                            };
                            let why = if mine >= MAX_PENDING_PER_CLIENT {
                                format!("{who} already has {MAX_PENDING_PER_CLIENT} requests waiting")
                            } else {
                                format!("{MAX_PENDING_TOTAL} requests are already waiting")
                            };
                            let _ = reply.send(Err(ToolError::Refused(format!(
                                "too many approvals are waiting: {why}. Ask the person to answer them in the app, then try again."
                            ))));
                            return true;
                        }
                        let key = *next_id;
                        *next_id = next_id.saturating_add(1);
                        let preview = if spec.id == "task_assign" { crate::tools::tasks::consent_preview(state, &params) } else { None };
                        let sessions = card_sessions(state, &caller, &params);
                        let p = Pending {
                            caller: caller.clone(),
                            spec,
                            params,
                            reply,
                            asked_at: Instant::now(),
                            target,
                            preview,
                            watch,
                            always,
                            sessions,
                        };
                        engine.events.emit(Event::ConsentRequested { request: pending_json(key, &p) });
                        pending.insert(key, p);
                        return true;
                    }
                }
                run_or_dispatch(&spec, state, &caller, params, engine, reply);
            }
        }
    }
    true
}

fn ctx<'a>(state: &'a mut State, caller: &'a Caller, engine: &'a Engine, reply: Option<Sender<Reply>>) -> Ctx<'a> {
    Ctx { state, caller, events: &engine.events, registry: engine.registry(), engine, reply }
}

/// A process add-on's tool runs on its add-on's call thread; every other tool runs here.
fn run_or_dispatch(spec: &ToolSpec, state: &mut State, caller: &Caller, params: Value, engine: &Engine, reply: Sender<Reply>) {
    if is_add_on_tool_id(spec.id) {
        let who = plugins::caller_json(state, caller);
        engine.host.dispatch(plugins::owner_of(spec.id).unwrap_or_default().to_owned(), spec.id.to_owned(), params, who, reply);
        return;
    }
    run_tool(spec, state, caller, params, engine, reply);
}

/// Runs a tool and answers `reply`, unless the tool parked it.
fn run_tool(spec: &ToolSpec, state: &mut State, caller: &Caller, params: Value, engine: &Engine, reply: Sender<Reply>) {
    let mut c = ctx(state, caller, engine, Some(reply));
    let run = spec.run;
    let r = match catch_unwind(AssertUnwindSafe(|| run(&mut c, params))) {
        Ok(r) => r,
        Err(_) => Err(ToolError::Failed(format!("`{}` failed unexpectedly; nothing else was affected", spec.id))),
    };
    let reply = c.reply.take();
    drop(c);
    if let Some(reply) = reply {
        // Publish first, so a caller that reads `view()` after the reply sees the change.
        crate::lifecycle::after_step(state, engine);
        let _ = reply.send(r);
    }
}

/// Who a waiting request is counted against: an MCP client's name or a device's id.
fn asker_of(c: &Caller) -> Option<&str> {
    match c {
        Caller::External { client, .. } => Some(client),
        Caller::Peer { device_id, .. } => Some(device_id),
        _ => None,
    }
}

/// What an untrusted paired device is asked about: everything an MCP client is asked about
/// ([`Effects::needs_consent`]) but reading session content. A device of any level already sees
/// its sessions' screens through the terminal stream, and the remote window reads notes, search
/// results and run output through tools as it is used; a card for each would make an untrusted
/// window unusable without guarding anything the stream does not already show (SEC-77).
const PEER_ASKS: Effects = Effects::from_bits_truncate(
    Effects::SENDS_INPUT.bits()
        | Effects::MAY_DISCARD_DATA.bits()
        | Effects::LAUNCHES_PROCESS.bits()
        | Effects::WRITES_FILESYSTEM.bits()
        | Effects::ENABLES_EXTENSION.bits(),
);

/// Whether the call of a paired device waits for the person at the office. A trusted device
/// never does. An untrusted one does for what types, starts, writes, discards or turns on an
/// extension ([`PEER_ASKS`]), and for an add-on tool a form chose.
fn peer_consent_needed(state: &State, caller: &Caller, spec: &ToolSpec, form_target: bool) -> bool {
    let Caller::Peer { device_id, .. } = caller else { return false };
    (spec.effects.intersects(PEER_ASKS) || form_target) && !state.options.peer_host.device_trusted(device_id)
}

/// Whether "always" may be answered for this tool: never for one that turns on an extension
/// (`addon_enable`): one "always" would let an agent write an add-on and switch it on unasked.
fn may_always(spec: &ToolSpec) -> bool {
    !spec.effects.contains(Effects::ENABLES_EXTENSION)
}

/// Where an "always" of this MCP caller holds: the folder of the session it runs in
/// (`folder_key`; `ssh://host/folder` for an SSH session), or "none" when it runs in none of
/// ours. `None` (no "always" at all) when it names a session we do not have.
fn grant_scope(state: &State, caller: &Caller) -> Option<GrantScope> {
    let Caller::External { session_id, .. } = caller else { return None };
    let Some(id) = session_id else {
        return Some(GrantScope { key: Grant::NO_SESSION.to_owned(), label: "no session".to_owned() });
    };
    let s = state.app.sessions.iter().find(|s| &s.id == id)?;
    Some(session_scope(s))
}

fn session_scope(s: &csm_core::models::ShellSession) -> GrantScope {
    use csm_core::models::SessionKind;
    let label_of = |folder: &str| {
        folder.trim().trim_end_matches(['\\', '/']).rsplit(['\\', '/']).next().filter(|n| !n.is_empty()).unwrap_or(folder.trim()).to_owned()
    };
    if s.kind == SessionKind::Ssh {
        let folder = s.ssh_remote_folder.trim();
        let key = format!("ssh://{}/{}", s.ssh_host.trim().to_lowercase(), folder.trim_start_matches('/'));
        let label = if folder.is_empty() { s.ssh_host.trim().to_owned() } else { format!("{}:{}", s.ssh_host.trim(), label_of(folder)) };
        return GrantScope { key, label };
    }
    if s.working_folder.trim().is_empty() {
        return GrantScope { key: format!("session:{}", s.id), label: "this session".to_owned() };
    }
    GrantScope { key: csm_core::folder_key::folder_key(&s.working_folder), label: label_of(&s.working_folder) }
}

/// A session as a consent card shows it, captured when the card is raised (SEC-79).
fn session_card(s: &csm_core::models::ShellSession) -> Value {
    use csm_core::models::SessionKind;
    let (kind, host, folder) = match s.kind {
        SessionKind::Ssh => {
            let user = s.ssh_user.trim();
            let host = if user.is_empty() { s.ssh_host.trim().to_owned() } else { format!("{user}@{}", s.ssh_host.trim()) };
            ("ssh", Some(host), s.ssh_remote_folder.clone())
        }
        SessionKind::Wsl => ("wsl", Some(s.wsl_distro.trim().to_owned()), s.working_folder.clone()),
        SessionKind::Local => ("local", None, s.working_folder.clone()),
    };
    json!({
        "id": s.id,
        "short_id": s.id.chars().take(8).collect::<String>(),
        "name": crate::tools::clean_name(&s.name, 80),
        "kind": kind,
        "host": host,
        "folder": folder,
    })
}

/// The calling session and the sessions a call names (`session_id`, `session_ids`), as the card
/// shows them. A session that is not ours is listed by its id alone.
fn card_sessions(state: &State, caller: &Caller, params: &Value) -> Value {
    let card = |id: &str| state.app.sessions.iter().find(|s| s.id == id).map_or_else(|| json!({"id": id, "unknown": true}), session_card);
    let from = match caller {
        Caller::External { session_id: Some(id), .. } => card(id),
        _ => Value::Null,
    };
    let mut ids: Vec<&str> = params.get("session_id").and_then(Value::as_str).into_iter().collect();
    if let Some(list) = params.get("session_ids").and_then(Value::as_array) {
        ids.extend(list.iter().filter_map(Value::as_str));
    }
    let mut seen = std::collections::HashSet::new();
    let targets: Vec<Value> = ids.into_iter().filter(|id| seen.insert(*id)).take(16).map(card).collect();
    json!({"from": from, "targets": targets})
}

/// A paired device at the Full level that the person trusts: the person at another screen. An
/// untrusted device is neither shown the waiting requests nor allowed to answer them, or it
/// would approve its own.
fn trusted_full_peer(state: &State, caller: &Caller) -> bool {
    matches!(caller, Caller::Peer { level, device_id, .. } if level.allows(csm_peer_proto::msg::Level::Full) && state.options.peer_host.device_trusted(device_id))
}

fn pending_json(key: u64, p: &Pending) -> Value {
    let mut device = Value::Null;
    let (client, session_id) = match &p.caller {
        Caller::External { client, session_id } => (client.clone(), session_id.clone()),
        // The card names the device: "Paired device Laptop wants to …".
        Caller::Peer { device_id, name, .. } => {
            device = json!({"id": device_id, "name": name});
            (format!("Paired device {name}"), None)
        }
        _ => (String::new(), None),
    };
    let mut card = json!({
        "request_id": key,
        "client": client,
        "from_session_id": session_id,
        "device": device,
        "tool": p.spec.id,
        "title": p.spec.title,
        "summary": p.spec.summary,
        "effects": p.spec.effects,
        "params": p.params,
        "sessions": p.sessions,
        // The "always" button, when there is one: what it holds for, in the card's words.
        "always": p.always.as_ref().map(|s| json!({"scope": s.key, "label": s.label})),
    });
    // A card carries a bounded copy: a flood of parameters must not freeze the window or push the
    // question off screen. The text is cut by characters, with the full length said.
    if let Ok(pretty) = serde_json::to_string_pretty(&p.params)
        && pretty.chars().count() > MAX_CARD_PARAMS_CHARS
    {
        let total = pretty.chars().count();
        let mut clipped: String = pretty.chars().take(MAX_CARD_PARAMS_CHARS).collect();
        clipped.push_str(&format!("\n… {} more characters not shown", total - MAX_CARD_PARAMS_CHARS));
        card["params"] = Value::String(clipped);
        card["params_truncated"] = Value::Bool(true);
    }
    if let Some(text) = &p.preview {
        let total = text.chars().count();
        let mut shown: String = text.chars().take(MAX_CARD_PARAMS_CHARS / 2).collect();
        if total > MAX_CARD_PARAMS_CHARS / 2 {
            shown.push_str(&format!("\n… {total} characters in all; the rest is not shown"));
        }
        card["will_type"] = Value::String(shown);
    }
    if let Some(target) = &p.target {
        card["target"] = target.clone();
    }
    card
}

/// Withdraws the requests nobody answered in time, and those whose caller went away (its
/// [`CallGuard`] dropped): each card is taken down ([`Event::ConsentResolved`]) and the call is
/// answered with an error, never run. Runs on every engine wake-up (at least every [`TICK`]).
fn expire(pending: &mut HashMap<u64, Pending>, events: &Events) {
    let now = Instant::now();
    let stale: Vec<(u64, bool)> = pending
        .iter()
        .filter_map(|(k, p)| {
            let gone = caller_gone(&p.watch);
            (gone || now.duration_since(p.asked_at) >= CONSENT_TIMEOUT).then_some((*k, gone))
        })
        .collect();
    for (k, gone) in stale {
        if let Some(p) = pending.remove(&k) {
            let err = if gone {
                log::info!("consent request {k} for `{}` withdrawn: its caller went away", p.spec.id);
                ToolError::Failed(format!("the caller of `{}` went away before the person answered", p.spec.id))
            } else {
                ToolError::TimedOut(format!("nobody answered whether `{}` may run", p.spec.id))
            };
            let _ = p.reply.send(Err(err));
            events.emit(Event::ConsentResolved { request_id: k });
        }
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ConsentAnswerParams {
    request_id: u64,
    /// `allow_once`, `allow_always` (this client, this tool) or `deny`.
    answer: ConsentChoice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
enum ConsentChoice {
    AllowOnce,
    AllowAlways,
    Deny,
}

impl ConsentChoice {
    fn name(self) -> &'static str {
        match self {
            Self::AllowOnce => "allow_once",
            Self::AllowAlways => "allow_always",
            Self::Deny => "deny",
        }
    }
}

fn answer(caller: &Caller, params: Value, pending: &mut HashMap<u64, Pending>, state: &mut State, engine: &Engine) -> Reply {
    // Only the person can answer: in the app, or from a paired device at the Full level (the
    // card is forwarded there; the first answer wins, because the request leaves `pending` once).
    // An MCP client must never approve its own request.
    let level_ok = trusted_full_peer(state, caller);
    if *caller != Caller::Ui && !level_ok {
        return Err(ToolError::Refused("consent is answered in the app, not over MCP or the CLI".into()));
    }
    let p: ConsentAnswerParams = parse_params(params)?;
    let Some(req) = pending.remove(&p.request_id) else {
        return Err(ToolError::NotFound(format!("no waiting request {}", p.request_id)));
    };
    state.options.peer_host.audit(crate::peer_host::AuditEvent::ConsentAnswered {
        by: caller.describe(),
        request_id: p.request_id,
        allow: p.answer != ConsentChoice::Deny,
        answer: p.answer.name(),
    });
    engine.events.emit(Event::ConsentResolved { request_id: p.request_id });
    match p.answer {
        ConsentChoice::Deny => {
            let _ = req.reply.send(Err(ToolError::Declined(format!("`{}` was not allowed", req.spec.id))));
        }
        choice => {
            // Kept only where the card offered it (not for a form's add-on tool, a paired device or
            // a tool that turns on an extension: there "always" is "once"), for the project the
            // card named (see the consent check in `handle`).
            if choice == ConsentChoice::AllowAlways
                && let Some(scope) = &req.always
                && let Caller::External { client, .. } = &req.caller
            {
                let g = Grant { client: client.clone(), tool: req.spec.id.to_string(), scope: scope.key.clone() };
                if !state.app.mcp_grants.contains(&g) {
                    state.app.mcp_grants.push(g);
                    state.persist();
                }
            }
            // The state may have changed while the person decided: check the rules again.
            match crate::tools::precheck(req.spec.id, &req.caller, &req.params, state) {
                Some(err) => {
                    let _ = req.reply.send(Err(err));
                }
                None => run_or_dispatch(&req.spec, state, &req.caller, req.params, engine, req.reply),
            }
        }
    }
    Ok(ToolOutput::message("Answered."))
}

/// Tools every build has. `consent_answer` and `consent_list` are intercepted by the loop above
/// (their `run` is never reached) but are registered so they are listed and have schemas.
fn builtin_specs() -> Vec<ToolSpec> {
    vec![
        ToolSpec {
            id: "tool_list",
            title: "List tools",
            summary: "Every tool: id, title, summary, toolset and effects. Filter by toolset.",
            toolset: Toolset::Core,
            effects: Effects::READ_ONLY,
            input_schema: schema_of::<ToolListParams>,
            run: tool_list,
        },
        ToolSpec {
            id: "consent_list",
            title: "Waiting approvals",
            summary: "Requests from MCP clients waiting for the person to allow or deny them.",
            toolset: Toolset::App,
            effects: Effects::READ_ONLY,
            input_schema: empty_schema,
            run: |_, _| Err(ToolError::Failed("handled by the engine loop".into())),
        },
        ToolSpec {
            id: "consent_answer",
            title: "Answer an approval",
            summary: "Allow once, allow always for this client, or deny a waiting request. App only.",
            toolset: Toolset::App,
            effects: Effects::MUTATES_STATE,
            input_schema: schema_of::<ConsentAnswerParams>,
            run: |_, _| Err(ToolError::Failed("handled by the engine loop".into())),
        },
    ]
}

#[derive(Deserialize, schemars::JsonSchema, Default)]
#[serde(default, deny_unknown_fields)]
struct ToolListParams {
    /// Only this toolset (`core`, `groups`, `layout`, `runs`, `git`, `notes`, `search`, `app`, `tasks`).
    toolset: Option<String>,
}

fn tool_list(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: ToolListParams = parse_params(params)?;
    let filter = match p.toolset.as_deref() {
        None => None,
        Some(s) => Some(Toolset::from_id(s).ok_or_else(|| ToolError::InvalidParams(format!("no toolset `{s}`")))?),
    };
    let list: Vec<Value> = ctx
        .registry
        .all()
        .iter()
        .filter(|s| filter.is_none_or(|t| s.toolset == t))
        .map(|s| json!({"id": s.id, "title": s.title, "summary": s.summary, "toolset": s.toolset, "effects": s.effects}))
        .collect();
    Ok(ToolOutput::new(format!("{} tools", list.len()), json!(list)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ext() -> Caller {
        Caller::External { client: "test-client".into(), session_id: None }
    }

    fn sensitive() -> ToolSpec {
        ToolSpec {
            id: "test_send",
            title: "Send",
            summary: "test",
            toolset: Toolset::Core,
            effects: Effects::SENDS_INPUT,
            input_schema: empty_schema,
            run: |_, _| Ok(ToolOutput::message("sent")),
        }
    }

    fn panicky() -> ToolSpec {
        #[allow(clippy::panic)]
        fn boom(_: &mut Ctx<'_>, _: Value) -> Reply {
            panic!("boom")
        }
        ToolSpec {
            id: "test_boom",
            title: "Boom",
            summary: "test",
            toolset: Toolset::Core,
            effects: Effects::READ_ONLY,
            input_schema: empty_schema,
            run: boom,
        }
    }

    /// Queued messages are published together: a burst of 1,000 changes is a few snapshots, not
    /// 1,000 (the snapshot version counts builds).
    #[test]
    fn a_burst_of_messages_builds_few_snapshots() {
        let e = Engine::start(State::default(), vec![sensitive()]).unwrap();
        let (release, gate) = mpsc::channel::<()>();
        e.post(Box::new(move |_| {
            let _ = gate.recv_timeout(Duration::from_secs(10));
        }));
        let before = e.view().version;
        for _ in 0..1000 {
            e.post(Box::new(|ctx| ctx.state.touch()));
        }
        let (done, finished) = mpsc::channel::<()>();
        e.post(Box::new(move |_| {
            let _ = done.send(());
        }));
        release.send(()).unwrap();
        finished.recv_timeout(Duration::from_secs(10)).unwrap();
        e.call(Caller::Ui, "test_send", Value::Null).unwrap();
        let builds = e.view().version - before;
        eprintln!("1000 queued changes: {builds} snapshot builds");
        assert!(builds <= 1000 / MAX_BATCH as u64 + 5, "{builds}");
        e.shutdown();
    }

    #[test]
    fn ui_calls_run_without_consent() {
        let e = Engine::start(State::default(), vec![sensitive()]).unwrap();
        assert_eq!(e.call(Caller::Ui, "test_send", Value::Null).unwrap().message, "sent");
        e.shutdown();
    }

    #[test]
    fn external_sensitive_call_waits_for_the_person() {
        let e = Engine::start(State::default(), vec![sensitive()]).unwrap();
        let events = e.subscribe();
        let rx = e.submit(ext(), "test_send", Value::Null);
        let Ok(Event::ConsentRequested { request }) = events.recv_timeout(Duration::from_secs(5)) else { panic!("expected a consent request") };
        assert!(rx.try_recv().is_err(), "must not run before the answer");
        // An MCP client cannot answer its own request.
        let id = request["request_id"].clone();
        let refused = e.call(ext(), "consent_answer", json!({"request_id": id, "answer": "allow_once"}));
        assert!(matches!(refused, Err(ToolError::Refused(_))));
        e.call(Caller::Ui, "consent_answer", json!({"request_id": id, "answer": "allow_always"})).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap().message, "sent");
        // Granted: the next call runs straight away.
        assert!(e.call(ext(), "test_send", Value::Null).is_ok());
        e.shutdown();
    }

    #[test]
    fn denied_call_returns_declined() {
        let e = Engine::start(State::default(), vec![sensitive()]).unwrap();
        let events = e.subscribe();
        let rx = e.submit(ext(), "test_send", Value::Null);
        let Ok(Event::ConsentRequested { request }) = events.recv_timeout(Duration::from_secs(5)) else { panic!("expected a consent request") };
        e.call(Caller::Ui, "consent_answer", json!({"request_id": request["request_id"], "answer": "deny"})).unwrap();
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Err(ToolError::Declined(_))));
        e.shutdown();
    }

    #[test]
    fn a_request_whose_caller_went_away_is_withdrawn() {
        let e = Engine::start(State::default(), vec![sensitive()]).unwrap();
        let events = e.subscribe();
        let (rx, guard) = e.submit_watched(ext(), "test_send", Value::Null);
        let Ok(Event::ConsentRequested { request }) = events.recv_timeout(Duration::from_secs(5)) else { panic!("expected a consent request") };
        assert_eq!(e.call(Caller::Ui, "consent_list", Value::Null).unwrap().data.as_array().unwrap().len(), 1);
        // The client is gone: the card is taken down within a tick, and the call never runs.
        drop(guard);
        let resolved = loop {
            match events.recv_timeout(Duration::from_secs(5)) {
                Ok(Event::ConsentResolved { request_id }) => break request_id,
                Ok(_) => continue,
                Err(e) => panic!("no ConsentResolved: {e}"),
            }
        };
        assert_eq!(json!(resolved), request["request_id"]);
        let r = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(&r, Err(ToolError::Failed(m)) if m.contains("went away")), "{r:?}");
        assert!(e.call(Caller::Ui, "consent_list", Value::Null).unwrap().data.as_array().unwrap().is_empty());
        // Answering it now finds nothing.
        let late = e.call(Caller::Ui, "consent_answer", json!({"request_id": request["request_id"], "answer": "allow_once"}));
        assert!(matches!(late, Err(ToolError::NotFound(_))), "{late:?}");
        e.shutdown();
    }

    #[test]
    fn a_kept_guard_keeps_the_request_and_a_gone_caller_is_never_asked() {
        let e = Engine::start(State::default(), vec![sensitive()]).unwrap();
        let events = e.subscribe();
        let (rx, guard) = e.submit_watched(ext(), "test_send", Value::Null);
        let Ok(Event::ConsentRequested { request }) = events.recv_timeout(Duration::from_secs(5)) else { panic!("expected a consent request") };
        std::thread::sleep(Duration::from_millis(300));
        e.call(Caller::Ui, "consent_answer", json!({"request_id": request["request_id"], "answer": "allow_once"})).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().unwrap().message, "sent");
        drop(guard);
        // Submitted by a caller already gone: no card at all.
        let (rx, guard) = e.submit_watched(ext(), "test_send", Value::Null);
        drop(guard);
        let r = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(matches!(&r, Err(ToolError::Failed(m)) if m.contains("went away")), "{r:?}");
        assert!(!std::iter::from_fn(|| events.try_recv().ok()).any(|ev| matches!(ev, Event::ConsentRequested { .. })));
        // A call that needs no consent is not affected by the guard.
        let (rx, guard) = e.submit_watched(ext(), "tool_list", Value::Null);
        drop(guard);
        assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap().is_ok());
        e.shutdown();
    }

    #[test]
    fn a_panicking_tool_does_not_stop_the_engine() {
        let e = Engine::start(State::default(), vec![panicky()]).unwrap();
        assert!(matches!(e.call(Caller::Ui, "test_boom", Value::Null), Err(ToolError::Failed(_))));
        assert!(e.call(Caller::Ui, "tool_list", Value::Null).is_ok());
        e.shutdown();
    }

    #[test]
    fn unknown_tool_is_an_error() {
        let e = Engine::start(State::default(), vec![]).unwrap();
        assert!(matches!(e.call(Caller::Cli, "nope", Value::Null), Err(ToolError::UnknownTool(_))));
        e.shutdown();
    }
}
