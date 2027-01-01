//! The remote window's backend: the UI's [`Backend`] and [`ToolPort`] over one paired host.
//!
//! - Calls: a call the view overlay owns (layout, focus, rail, inspector, grids, theme) is applied
//!   to this client's own [`ViewOverlay`] and answered here. Everything else goes to the host, and
//!   its reply comes back by `poll`. A local focus is also sent to the host (`session_focus`: it
//!   acknowledges the result and wakes a sleeping session); if the host refuses, the overlay is put
//!   back as it was. A rail tab switch (`view_set` with a `rail_tab`, `rail_tab_next`, `rail_tab_prev`)
//!   is applied to the overlay the same way, but the host never sees it: it only gets the
//!   `session_focus` for the session the switch focused, if any, so the office's own rail tab does
//!   not follow a laptop. The steps between sessions (`session_focus_next`, `group_focus_next`,
//!   `session_back` and the like) go the same way, from the laptop's own focus and history.
//! - State: the mirrored snapshot is rebuilt into a [`UiModel`] whenever it or the overlay changes.
//! - Terminals: [`RemoteBackend::show_terminals`] subscribes the panes the UI shows and drops the
//!   others.
//! - Local-only features (open folder, open with, native pickers, backup, app quit) are not routed
//!   here: the UI hides or refuses them for a remote window.
//! - File drops and image paste are uploads: the files go over the link to the office (`upload`),
//!   and the office's paths are pasted with `session_drop_paths` once every file is there.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use csm_engine::{Effects, Event, Reply, ToolOutput};
use csm_peer::client::ClientConfig;
use csm_peer::identity::Identity;
use csm_peer_proto::Snapshot as WireSnapshot;
use csm_peer_proto::addr::PeerAddr;
use csm_peer_proto::ids::KEY_LEN;
use csm_peer_proto::limits::MAX_UPLOAD_IMAGE;
use csm_peer_proto::msg::UploadKind;
use csm_ui::UploadEvent;
use csm_ui::backend::{Backend, Call, Notice, ToolInfo, ToolPort};
use csm_ui::docs_model::DocsDetails;
use csm_ui::git_model::GitDetails;
use csm_ui::model::UiModel;
use csm_ui::remote_window::{RemoteLink, RemoteStatus};
use csm_ui::terminal::{Repaint, TerminalSource};
use csm_ui::theme::ThemeKind;
use csm_ui::usage_model::UsageDetails;
use csm_ui::view_overlay::{self, Applied, Route, ThemeFact, ViewOverlay};
use serde_json::Value;

use crate::link::{self, Cmd, Latest, LinkState, Params, Up, Wake};
use crate::map;
use crate::terminal::RemoteTerminal;
use crate::upload::{Request, Source};

/// How many forwarded calls are remembered for [`ToolPort::submitted`].
const LOG_MAX: usize = 256;

/// What a remote window needs to connect to a paired host.
pub struct ConnectParams {
    pub addr: PeerAddr,
    /// The relay route, when the office has one (tried after the direct address).
    pub relay: Option<csm_peer_proto::pairing::RelayRoute>,
    pub host_public: [u8; KEY_LEN],
    pub identity: Identity,
    pub cfg: ClientConfig,
    /// This client's own theme mode.
    pub theme: ThemeKind,
    /// The themes this client can draw (its own theme list).
    pub themes: Vec<ThemeFact>,
    /// This client's saved view state for this host. `None` seeds it from the host's first snapshot.
    pub overlay: Option<ViewOverlay>,
    /// This laptop's "Let programs copy to the clipboard" setting (OSC 52).
    pub allow_clipboard: bool,
}

/// One remote window: a host's snapshot, its terminals and the calls to it.
pub struct RemoteBackend {
    cmds: Sender<Cmd>,
    up: Receiver<Up>,
    /// The newest mirrored snapshot, taken when the worker wakes the window (`Up::Snapshot`).
    latest: Arc<Latest>,
    /// How the worker (and the clipboard thread) wake the window's UI thread.
    wake: Arc<Wake>,
    link: LinkState,
    theme: ThemeKind,
    themes: Vec<ThemeFact>,
    mirror: Option<WireSnapshot>,
    overlay: ViewOverlay,
    seeded: bool,
    tools: Arc<[ToolInfo]>,
    /// Whether the host's tool list has arrived. Until it has, a call cannot be told apart from a
    /// view call (its effects are unknown), so it waits in `awaiting`.
    tools_known: bool,
    awaiting: Vec<(String, Value)>,
    next_key: u64,
    /// Calls sent to the host, by key.
    pending: HashMap<u64, Call>,
    /// The overlay to put back when a forwarded focus is refused.
    restore: HashMap<u64, ViewOverlay>,
    /// Replies the client answered itself, handed out by the next poll.
    ready: Vec<(Call, Reply)>,
    log: Vec<Call>,
    terms: HashMap<String, Arc<RemoteTerminal>>,
    /// The pane that types (`show_panes`' driver): the only one whose copies reach the clipboard.
    driver: Option<String>,
    /// This laptop's own setting: a copy a program asks for is ignored when it is off.
    allow_clipboard: bool,
    /// A copy from a remote pane's program (OSC 52) waiting for [`Backend::on_event`].
    clipboard: Option<(String, String)>,
    /// Hidden panes' terminals, oldest first (at most [`link::PARKED_STREAMS`]): shown again, a
    /// pane resumes its stream from where it stopped instead of a whole attach.
    parked: std::collections::VecDeque<(String, Arc<RemoteTerminal>)>,
    /// When a pane's ended stream was last asked for again (see `show_terminals`).
    resubscribed: HashMap<String, Instant>,
    next_stream: u32,
    model: Arc<UiModel>,
    dirty: bool,
    git: GitDetails,
    usage: UsageDetails,
    docs: DocsDetails,
    /// The host's name and address as the window shows them (`describe`).
    host_name: String,
    address: String,
    /// The link's channel, kept for the clipboard thread (`upload_clipboard_image`).
    up_tx: SyncSender<Up>,
    /// The id of the next drop this window starts.
    next_drop: u64,
    /// Upload events the link reported and the UI has not taken yet.
    upload_out: Vec<UploadEvent>,
}

/// How often a pane whose process ended asks the office for its terminal again while the snapshot
/// says the session runs but the office still answers "not running" (a restart in progress).
const RESUBSCRIBE_EVERY: Duration = Duration::from_secs(1);

/// The name a window shows until the host's own is known.
const UNNAMED_HOST: &str = "the office";

impl RemoteBackend {
    /// Names the host and its address for the window's strip and title. The name is the one the
    /// laptop stored for the host; the address is what the window dials, as text.
    pub fn describe(&mut self, host_name: &str, address: &str) {
        self.host_name = host_name.to_owned();
        self.address = address.to_owned();
    }

    /// Starts connecting. Returns at once: the worker thread does the network I/O, and the state
    /// is in [`RemoteBackend::link_state`].
    pub fn connect(p: ConnectParams) -> Result<Self, String> {
        let (up_tx, up_rx) = mpsc::sync_channel(link::UP_QUEUE);
        let latest = Arc::new(Latest::default());
        let wake = Arc::new(Wake::default());
        let window_tx = up_tx.clone();
        let cmds = link::spawn(
            Params { addr: p.addr, relay: p.relay, host_public: p.host_public, identity: p.identity, cfg: p.cfg },
            up_tx,
            latest.clone(),
            wake.clone(),
        )
        .map_err(|e| format!("could not start the connection thread: {e}"))?;
        let seeded = p.overlay.is_some();
        let mut b = RemoteBackend {
            cmds,
            up: up_rx,
            latest,
            wake,
            link: LinkState::Connecting,
            theme: p.theme,
            themes: p.themes,
            mirror: None,
            overlay: p.overlay.unwrap_or_default(),
            seeded,
            tools: Arc::from(Vec::new()),
            tools_known: false,
            awaiting: Vec::new(),
            next_key: 0,
            pending: HashMap::new(),
            restore: HashMap::new(),
            ready: Vec::new(),
            log: Vec::new(),
            terms: HashMap::new(),
            driver: None,
            clipboard: None,
            allow_clipboard: p.allow_clipboard,
            parked: std::collections::VecDeque::new(),
            resubscribed: HashMap::new(),
            next_stream: 0,
            model: Arc::new(UiModel::default()),
            dirty: true,
            git: GitDetails::default(),
            usage: UsageDetails { live: true, ..Default::default() },
            docs: DocsDetails { live: true, ..Default::default() },
            host_name: UNNAMED_HOST.to_owned(),
            address: String::new(),
            up_tx: window_tx,
            next_drop: 0,
            upload_out: Vec::new(),
        };
        b.rebuild();
        Ok(b)
    }

    /// How to wake the window's UI thread (`egui::Context::request_repaint`). Until it is set, the
    /// window sees news only when it draws for another reason; once set, every snapshot, delta,
    /// reply, event, link change and terminal output wakes it, about once a frame at most (see
    /// [`Wake`]). Call it once the window's context exists.
    pub fn set_repaint(&self, repaint: Repaint) {
        self.wake.set(repaint);
    }

    /// The connection, as the window's indicator shows it.
    pub fn link_state(&self) -> &LinkState {
        &self.link
    }

    /// The overlay as it is now (the client saves it per host).
    pub fn overlay(&self) -> &ViewOverlay {
        &self.overlay
    }

    /// Makes the panes the UI shows live: a new session subscribes its terminal, a session no pane
    /// shows any more is unsubscribed. Call it once a frame with the visible session ids.
    ///
    /// A pane whose stream the office ended because the process ended is subscribed again once
    /// the snapshot shows the session running (a restart, a wake), at most every
    /// [`RESUBSCRIBE_EVERY`] while the office still says it is not running.
    pub fn show_terminals(&mut self, visible: &[String]) {
        let now = Instant::now();
        for id in visible {
            let again = self.terms.get(id).is_some_and(|t| t.ended())
                && self.session_running(id)
                && self.resubscribed.get(id).is_none_or(|at| now.duration_since(*at) >= RESUBSCRIBE_EVERY);
            if again && let Some(old) = self.terms.remove(id) {
                let _ = self.cmds.send(Cmd::Unsubscribe { stream: old.stream() });
                self.resubscribed.insert(id.clone(), now);
            }
            if !self.terms.contains_key(id) {
                self.next_stream = self.next_stream.wrapping_add(1).max(1);
                let parked = self.parked.iter().position(|(p, _)| p == id).and_then(|i| self.parked.remove(i)).map(|(_, t)| t);
                let (t, from) = match parked.filter(|p| p.has_screen()) {
                    Some(old) => (Arc::new(old.reopened(self.next_stream)), Some(old.stream())),
                    None => (Arc::new(RemoteTerminal::new(id, self.next_stream, self.cmds.clone())), None),
                };
                let _ = self.cmds.send(t.subscribe_cmd(from));
                self.terms.insert(id.clone(), t);
            }
        }
        let hidden: Vec<String> = self.terms.keys().filter(|k| !visible.contains(k)).cloned().collect();
        for id in hidden {
            if let Some(t) = self.terms.remove(&id) {
                let _ = self.cmds.send(Cmd::Unsubscribe { stream: t.stream() });
                self.parked.push_back((id.clone(), t));
                while self.parked.len() > link::PARKED_STREAMS {
                    self.parked.pop_front();
                }
            }
            self.resubscribed.remove(&id);
        }
    }

    /// Whether the office's last snapshot shows this session's process running (not asleep, not exited).
    fn session_running(&self, id: &str) -> bool {
        self.mirror
            .as_ref()
            .and_then(|m| m.sessions.iter().find(|s| s.id == id))
            .is_some_and(|s| !s.asleep && s.status != csm_peer_proto::Status::Exited)
    }

    /// Tells the host which pane is typing (it sizes the PTY to that pane).
    pub fn set_pane_driver(&self, session: &str, driver: bool) {
        if let Some(t) = self.terms.get(session) {
            t.set_driver(driver);
        }
    }

    /// What the UI drew this frame (`Backend::show_panes`): subscribes the shown panes' terminals,
    /// drops the others, and marks `driver` (the focused pane) as the one that types. Every other
    /// pane is marked not driving; a mark that does not change sends nothing.
    pub fn show_panes(&mut self, visible: &[String], driver: Option<&str>) {
        self.show_terminals(visible);
        if self.driver.as_deref() != driver {
            self.driver = driver.map(str::to_owned);
        }
        for (id, t) in &self.terms {
            t.set_driver(driver == Some(id.as_str()));
        }
    }

    /// A remote pane's program copied text (OSC 52): onto this laptop's clipboard, by the same
    /// rules as the office's own window. Only the pane that types may (a session the person is not
    /// working in does not get to swap what they paste), only with the setting on, and the person
    /// is told which session did it.
    fn take_copy(&mut self, session: &str) -> Vec<Notice> {
        // The office's own offer for the same copy (it arrives too) finds the slot empty or
        // another session's copy, which it leaves for that session's offer.
        if self.clipboard.as_ref().is_none_or(|(from, _)| from != session) {
            return Vec::new();
        }
        let Some((_, text)) = self.clipboard.take() else { return Vec::new() };
        if !self.allow_clipboard {
            log::debug!("remote session {session}: OSC 52 copy ignored (turned off in settings)");
            return Vec::new();
        }
        if self.driver.as_deref() != Some(session) {
            log::debug!("remote session {session}: OSC 52 copy ignored (not the pane in use)");
            return Vec::new();
        }
        let name: String = self.model.session(session).map(|s| s.name.chars().filter(|c| !c.is_control()).take(40).collect()).unwrap_or_default();
        vec![Notice::Clipboard(text), Notice::Toast(csm_engine::copy_toast(&name))]
    }

    /// A fresh drop id for this window.
    fn take_drop_id(&mut self) -> u64 {
        self.next_drop = self.next_drop.wrapping_add(1);
        self.next_drop
    }

    /// Hands a drop to the link's worker. The worker checks it and reports how it goes.
    fn send_upload(&self, req: Request) -> Result<(), String> {
        self.cmds.send(Cmd::Upload(req)).map_err(|_| "the remote window is not connected".to_owned())
    }

    /// Ends the connection (a remote window's Quit): the worker closes the link and stops.
    pub fn stop(&self) {
        let _ = self.cmds.send(Cmd::Stop);
    }

    /// Recomputes the model from the mirror and the overlay.
    fn rebuild(&mut self) {
        let mut m = match &self.mirror {
            Some(s) => map::model(s, &self.overlay, self.theme, now_ms()),
            None => UiModel { theme: self.theme, ..UiModel::default() },
        };
        m.remote = true;
        // The last snapshot is kept on screen while the host is out of reach, marked stale.
        m.stale = self.mirror.is_some() && matches!(self.link, LinkState::Reconnecting { .. } | LinkState::Stopped);
        m.git = self.git.map.clone();
        m.folder_worktrees = self.git.folders.clone();
        m.folder_probes = self.git.probes.clone();
        m.usage = self.usage.clone();
        m.docs = self.docs.clone();
        self.model = Arc::new(m);
        self.dirty = false;
    }

    fn facts(&self) -> view_overlay::ViewFacts {
        map::facts(self.mirror.as_ref(), &self.themes)
    }

    fn next_call_key(&mut self) -> u64 {
        self.next_key = self.next_key.wrapping_add(1).max(1);
        self.next_key
    }

    /// Sends a call to the host. `restore` is the overlay to put back if the host refuses.
    fn forward(&mut self, call: Call, restore: Option<ViewOverlay>) {
        let sent = call.clone();
        self.forward_as(call, sent, restore);
    }

    /// Sends `sent` to the host and answers `call` with its reply (a rail tab call is answered by
    /// the `session_focus` it turned into).
    fn forward_as(&mut self, call: Call, sent: Call, restore: Option<ViewOverlay>) {
        self.log_call(&sent);
        let key = self.next_call_key();
        let cmd = Cmd::Call { key, tool: sent.id, params: sent.params };
        match self.cmds.send(cmd) {
            Ok(()) => {
                if let Some(s) = restore {
                    self.restore.insert(key, s);
                }
                self.pending.insert(key, call);
            }
            Err(_) => self.ready.push((call, map::lost("the remote window is not connected"))),
        }
    }

    fn log_call(&mut self, call: &Call) {
        if self.log.len() >= LOG_MAX {
            self.log.remove(0);
        }
        self.log.push(call.clone());
    }

    /// Answers the calls still waiting for a tool list, when there will not be one.
    fn fail_awaiting(&mut self, replies: &mut Vec<(Call, Reply)>) {
        for (id, params) in std::mem::take(&mut self.awaiting) {
            replies.push((Call { id, params }, map::lost("the office is not reachable")));
        }
    }

    fn apply_up(&mut self, u: Up, replies: &mut Vec<(Call, Reply)>, events: &mut Vec<Event>) {
        match u {
            Up::State(s) => {
                if matches!(s, LinkState::Refused { .. } | LinkState::Stopped) {
                    self.fail_awaiting(replies);
                }
                // Connected: the strip and the title say the name the office gives itself. The
                // stored label can be wrong: pairings made before the laptop's name and the
                // office's were separated stored the laptop's own name ("Connected to <laptop>").
                // It is kept for the rest of the window's life (offline, reconnecting).
                if let LinkState::Live { host_name, .. } = &s
                    && !host_name.trim().is_empty()
                {
                    self.host_name.clone_from(host_name);
                }
                self.link = s;
                // The model's stale mark follows the link.
                self.dirty = true;
            }
            Up::Tools(list) => {
                self.tools = Arc::from(list);
                self.tools_known = true;
            }
            Up::Snapshot => {
                let Some(snap) = self.latest.take() else { return };
                if !self.seeded {
                    map::seed_overlay(&snap, &mut self.overlay);
                    self.seeded = true;
                }
                self.mirror = Some(*snap);
                self.dirty = true;
            }
            Up::Event(e) => events.extend(map::event(&e)),
            Up::Clipboard => {
                let Some((session, text)) = self.latest.take_copy() else { return };
                events.push(Event::ClipboardOffered { session_id: session.clone() });
                self.clipboard = Some((session, text));
            }
            Up::Upload(ev) => self.upload_out.push(ev),
            Up::Reply { key, outcome } => {
                let Some(call) = self.pending.remove(&key) else { return };
                let reply = map::reply(outcome);
                match self.restore.remove(&key) {
                    Some(saved) if reply.is_err() => {
                        self.overlay = saved;
                        self.dirty = true;
                    }
                    _ => {}
                }
                replies.push((call, reply));
            }
        }
    }
}

impl Drop for RemoteBackend {
    fn drop(&mut self) {
        let _ = self.cmds.send(Cmd::Stop);
    }
}

impl ToolPort for RemoteBackend {
    fn submit(&mut self, id: &str, params: Value) {
        log::debug!("remote → {id}");
        if !self.tools_known {
            // Its effects are not known yet, so it is not known whether it is a view call.
            if matches!(self.link, LinkState::Refused { .. } | LinkState::Stopped) {
                self.ready.push((Call { id: id.to_owned(), params }, map::lost("the office is not reachable")));
            } else {
                self.awaiting.push((id.to_owned(), params));
            }
            return;
        }
        let call = Call { id: id.to_owned(), params: params.clone() };
        let tool = self.tools.iter().find(|t| t.id == id).cloned().or_else(|| view_overlay::own_step(id));
        let Some(tool) = tool else {
            // Not in the host's list (yet): the host answers with its own error.
            self.forward(call, None);
            return;
        };
        let route = view_overlay::route(&tool, &params);
        match route {
            Route::Local => {
                let facts = self.facts();
                let result = view_overlay::apply(&mut self.overlay, &facts, &tool, params);
                self.dirty = true;
                self.log_call(&call);
                self.ready.push((call, result.map(|_| ToolOutput::message(""))));
            }
            Route::Focus | Route::RailTab | Route::Step => {
                let facts = self.facts();
                let before = self.overlay.clone();
                match view_overlay::apply(&mut self.overlay, &facts, &tool, params.clone()) {
                    Ok(Applied::Focused { session_id, .. }) => {
                        self.dirty = true;
                        // A rail tab call or a step is the overlay's alone: the host only hears of the
                        // session it focused (to acknowledge it), so its own rail tab and focus stay put.
                        if matches!(route, Route::RailTab | Route::Step) {
                            let sent = Call { id: view_overlay::SESSION_FOCUS.to_owned(), params: serde_json::json!({ "session_id": session_id }) };
                            self.forward_as(call, sent, Some(before));
                        } else {
                            self.forward(call, Some(before));
                        }
                    }
                    Ok(_) => {
                        self.dirty = true;
                        self.log_call(&call);
                        self.ready.push((call, Ok(ToolOutput::message(""))));
                    }
                    Err(e) => self.ready.push((call, Err(e))),
                }
            }
            Route::Forward | Route::UiNotModelled => self.forward(call, None),
        }
    }

    fn poll(&mut self) -> (Vec<(Call, Reply)>, Vec<Event>) {
        let mut replies = std::mem::take(&mut self.ready);
        let mut events = Vec::new();
        loop {
            match self.up.try_recv() {
                Ok(u) => self.apply_up(u, &mut replies, &mut events),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    // The worker has ended: nothing else will come for the calls still waiting.
                    for (_, call) in std::mem::take(&mut self.pending) {
                        replies.push((call, map::lost("the remote window stopped")));
                    }
                    self.fail_awaiting(&mut replies);
                    break;
                }
            }
        }
        // Calls that waited for the tool list go out now, in the order they were made.
        if self.tools_known {
            for (id, params) in std::mem::take(&mut self.awaiting) {
                self.submit(&id, params);
            }
        }
        replies.append(&mut self.ready);
        if self.dirty {
            self.rebuild();
        }
        (replies, events)
    }

    fn busy(&self) -> bool {
        !self.pending.is_empty() || !self.ready.is_empty() || !self.awaiting.is_empty()
    }

    fn submitted(&self) -> &[Call] {
        &self.log
    }

    fn tools(&self) -> Arc<[ToolInfo]> {
        self.tools.clone()
    }
}

impl Backend for RemoteBackend {
    fn model(&self) -> Arc<UiModel> {
        self.model.clone()
    }

    fn remote(&self) -> Option<RemoteStatus> {
        let (name, link) = match &self.link {
            LinkState::Connecting => (self.host_name.clone(), RemoteLink::Connecting),
            LinkState::Live { .. } => (self.host_name.clone(), RemoteLink::Connected),
            LinkState::Reconnecting { .. } | LinkState::Stopped => (self.host_name.clone(), RemoteLink::Offline),
            LinkState::Refused { reason } => (self.host_name.clone(), RemoteLink::Refused(reason.clone())),
        };
        Some(RemoteStatus { host_name: name, address: self.address.clone(), link })
    }

    fn terminal(&self, id: &str) -> Option<Arc<dyn TerminalSource>> {
        self.terms.get(id).map(|t| t.clone() as Arc<dyn TerminalSource>)
    }

    fn show_panes(&mut self, visible: &[String], driver: Option<&str>) {
        RemoteBackend::show_panes(self, visible, driver);
    }

    /// The files go to the link's worker, which reads and sends them. Nothing is read here.
    fn upload_files(&mut self, session: &str, paths: Vec<String>) -> Result<u64, String> {
        let drop = self.take_drop_id();
        let files = paths.into_iter().map(|p| Source::File(PathBuf::from(p))).collect();
        self.send_upload(Request { drop, session: session.to_owned(), kind: UploadKind::File, files })?;
        Ok(drop)
    }

    /// The clipboard is read and encoded on its own thread; the link's worker sends the bytes. A
    /// clipboard with no usable image is reported as a failed drop, so the card says why.
    fn upload_clipboard_image(&mut self, session: &str) -> Result<u64, String> {
        let drop = self.take_drop_id();
        let cmds = self.cmds.clone();
        let up = self.up_tx.clone();
        let wake = self.wake.clone();
        let session = session.to_owned();
        std::thread::Builder::new()
            .name("csm-remote-clipboard".into())
            .spawn(move || match clipboard_png() {
                Ok(data) => {
                    let files = vec![Source::Memory { name: "clipboard.png".into(), data }];
                    let _ = cmds.send(Cmd::Upload(Request { drop, session, kind: UploadKind::Image, files }));
                }
                Err(message) => {
                    let _ = up.send(Up::Upload(UploadEvent::Failed { drop, message }));
                    // No loop on this thread pays a wake later: the card must show now.
                    wake.now();
                }
            })
            .map_err(|e| format!("could not read the clipboard: {e}"))?;
        Ok(drop)
    }

    fn upload_cancel(&mut self, drop: u64) {
        let _ = self.cmds.send(Cmd::UploadCancel { drop });
    }

    fn upload_events(&mut self) -> Vec<UploadEvent> {
        std::mem::take(&mut self.upload_out)
    }

    /// The host applied the effect. Errors are shown; so are the results of calls that start or
    /// discard something (the same rule as the office's own window).
    fn on_reply(&mut self, call: &Call, reply: &Reply, _port: &dyn ToolPort) -> Vec<Notice> {
        if let Some(notices) = self.git.on_reply(call, reply) {
            self.rebuild();
            return notices;
        }
        if self.usage.on_reply(call, reply).is_some() || self.docs.on_reply(call, reply).is_some() {
            self.rebuild();
            return Vec::new();
        }
        match reply {
            Err(e) => vec![Notice::Error(e.to_string())],
            Ok(out) => {
                let loud = Effects::LAUNCHES_PROCESS.union(Effects::MAY_DISCARD_DATA);
                // The host's own declaration (its tool list), read here rather than through the port:
                // a window shares this backend between its two faces, so the port may be borrowed.
                let say = call.id != "app_quit" && self.tools.iter().find(|t| t.id == call.id).is_some_and(|t| t.effects.intersects(loud));
                if say && !out.message.is_empty() { vec![Notice::Toast(out.message.clone())] } else { Vec::new() }
            }
        }
    }

    /// Toasts and focus requests. The theme is this client's own, so a host's theme change is not
    /// followed; the host's quit ends only the host, never this window (see the module docs).
    fn on_event(&mut self, event: &Event) -> Vec<Notice> {
        match event {
            // The office's toast for a program's copy speaks of the office's clipboard: this window
            // says its own when the copy reaches this laptop (`take_copy`), and nothing when not.
            Event::Toast { message } if csm_engine::is_copy_toast(message) => Vec::new(),
            Event::Toast { message } => vec![Notice::Toast(message.clone())],
            Event::FocusRequested { session_id } => vec![Notice::Focus(session_id.clone())],
            Event::ClipboardOffered { session_id } => self.take_copy(session_id),
            _ => Vec::new(),
        }
    }
}

/// The clipboard's image as PNG bytes, within the image limit. Runs on its own thread: the clipboard
/// is an OS call, and an image is large to encode.
fn clipboard_png() -> Result<Vec<u8>, String> {
    let mut board = arboard::Clipboard::new().map_err(|e| format!("the clipboard is not available: {e}"))?;
    let img = board.get_image().map_err(|_| "there is no image on the clipboard to paste".to_owned())?;
    // Bound the work before encoding: raw pixels far beyond the limit are not worth reading.
    if img.bytes.len() as u64 > 4 * MAX_UPLOAD_IMAGE {
        return Err("the image on the clipboard is too large to send (over 32 MB)".into());
    }
    let (width, height) = (u32::try_from(img.width).unwrap_or(u32::MAX), u32::try_from(img.height).unwrap_or(u32::MAX));
    let rgba = image::RgbaImage::from_raw(width, height, img.bytes.into_owned()).ok_or_else(|| "the image on the clipboard is damaged".to_owned())?;
    let mut out = std::io::Cursor::new(Vec::new());
    rgba.write_to(&mut out, image::ImageFormat::Png).map_err(|e| format!("could not encode the clipboard image: {e}"))?;
    let png = out.into_inner();
    if png.len() as u64 > MAX_UPLOAD_IMAGE {
        return Err("the image is larger than 32 MB as a PNG; copy a smaller part of it".into());
    }
    Ok(png)
}

fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}
