//! The connection worker: one thread per remote window. It owns the `csm-peer` connection, the
//! mirrored snapshot, every terminal stream's follower and emulator feed, and the calls in flight.
//! The UI thread talks to it through [`Cmd`] (never blocks: a channel send) and gets [`Up`] back
//! (polled once a frame).
//!
//! Lifecycle: connect, then serve until the link ends. A dropped link is retried with backoff
//! (1, 2, 5, 10, then 30 s), resuming each terminal from its `(instance, offset)`. A refusal (the
//! device was revoked, or the two versions do not speak the same protocol) ends the worker with
//! [`LinkState::Refused`] and the reason: retrying cannot help.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, SyncSender, TryRecvError, TrySendError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use csm_peer::client::{self, ClientConfig, ClientError, Connection, Incoming, TermFollower, TermUpdate};
use csm_peer::identity::Identity;
use csm_peer_proto::Event as WireEvent;
use csm_peer_proto::Snapshot as WireSnapshot;
use csm_peer_proto::addr::PeerAddr;
use csm_peer_proto::codec::{Frame, Input};
use csm_peer_proto::ids::KEY_LEN;
use csm_peer_proto::msg::{ByeReason, ErrorKind, Level, Msg, Outcome, TermClosedReason};
use csm_term::{GridSize, ReplySink, TermConfig, TermEvent, Terminal};
use csm_ui::UploadEvent;
use csm_ui::backend::ToolInfo;
use csm_ui::terminal::Repaint;
use serde_json::{Value, json};

use crate::map;
use crate::terminal::{ENDED, REFUSED, RUNNING, STALE, lock};
use crate::upload::{self, Pumped, Uploads, Wire};

/// The call key the worker uses for its own `tool_list` at connect. The UI's keys start at 1.
const TOOLS_KEY: u64 = 0;

/// Office notifications (toasts and the like) a window shows per second. The rest are dropped, and
/// one note says so.
const NOTICES_PER_SEC: u32 = 10;

/// Office consent cards one link may have open in the window at once (SEC-85). A card the office
/// sends past this, or again with an id already open, is dropped (the office's card times out as
/// unanswered), and so is one past [`NOTICES_PER_SEC`] new cards in a second.
pub const MAX_OPEN_CONSENTS: usize = 32;

/// Messages the worker may queue for the window (SEC-85). Past this, office events are dropped;
/// replies and state changes wait for the window to take some.
pub const UP_QUEUE: usize = 1024;

/// All mirror emulators of one link together, in cells (SEC-62): one 2000x2000 grid, or many
/// ordinary ones. An office cannot make this laptop allocate 64 maximum-size screens.
const MAX_MIRROR_CELLS: u64 = 4_000_000;

/// What the window shows of the connection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkState {
    /// The first attempt is running.
    Connecting,
    /// Connected: the host's name and this device's level there.
    Live { host_name: String, level: Level },
    /// The link is down; the next attempt is in progress (`attempt` counts from 1).
    Reconnecting { attempt: u32, reason: String },
    /// The host will not take this device (revoked, or a version mismatch). Retrying cannot help.
    Refused { reason: String },
    /// The window closed.
    Stopped,
}

/// A command from the UI thread.
pub enum Cmd {
    /// A tool call; its outcome comes back as [`Up::Reply`] under `key`.
    Call { key: u64, tool: String, params: Value },
    /// Show a session's terminal on `stream`. The worker feeds `term`, and sets `mode` and `state`.
    /// `resume_from`: the stream this same emulator showed before it was hidden; the worker resumes
    /// from where that one stopped when it still remembers it (else a whole attach).
    Subscribe { stream: u32, session: String, term: Arc<Mutex<Terminal>>, mode: Arc<AtomicU32>, state: Arc<AtomicU8>, resume_from: Option<u32> },
    Unsubscribe { stream: u32 },
    /// The pane's size. `driver` says this client is the one typing.
    Resize { stream: u32, cols: u16, rows: u16, driver: bool },
    Input { stream: u32, input: Input },
    /// Upload local files, or the clipboard's image, into a session's folder on the office. The
    /// progress comes back as [`Up::Upload`] under the request's drop id.
    Upload(upload::Request),
    /// Cancel a drop: its files are removed on the office and nothing is pasted.
    UploadCancel { drop: u64 },
    /// Close the window's connection and end the worker.
    Stop,
}

/// What the worker tells the UI thread.
pub enum Up {
    State(LinkState),
    /// The host's `tool_list`, once per connection.
    Tools(Vec<ToolInfo>),
    /// The mirrored snapshot has changed: take it from the [`Latest`] slot the window was given.
    /// One wake is pending at a time, so a fast office cannot queue copies of its state.
    Snapshot,
    Event(WireEvent),
    /// A remote pane's program copied text (OSC 52): take it from [`Latest::take_copy`]. The window
    /// decides whether it may reach the clipboard.
    Clipboard,
    Reply { key: u64, outcome: Outcome },
    /// An upload's progress, or how it ended.
    Upload(UploadEvent),
}

/// The newest mirrored snapshot, waiting for the window. Only the latest is kept: a chatty office
/// costs the laptop one copy, however many deltas it sends while the window is busy. The same goes
/// for a remote program's copy (OSC 52, up to 1 MiB each): only the newest waits, so a program that
/// copies in a loop cannot fill the laptop's memory or hold up the link.
#[derive(Default)]
pub struct Latest {
    slot: Mutex<Option<Box<WireSnapshot>>>,
    /// A wake is in the window's queue and has not been handled yet.
    awake: AtomicBool,
    /// The newest copy, `(session, text)`, and whether its wake is in the window's queue.
    copy: Mutex<Option<(String, String)>>,
    copy_awake: AtomicBool,
}

impl Latest {
    /// Replaces the waiting snapshot. `true` when the window must be woken (none was pending).
    fn put(&self, snap: Box<WireSnapshot>) -> bool {
        *self.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(snap);
        !self.awake.swap(true, Ordering::AcqRel)
    }

    /// Replaces the waiting copy. `true` when the window must be woken (none was pending).
    fn put_copy(&self, session: String, text: String) -> bool {
        *self.copy.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((session, text));
        !self.copy_awake.swap(true, Ordering::AcqRel)
    }

    /// The waiting copy, if any. Called by the window when it handles [`Up::Clipboard`].
    pub fn take_copy(&self) -> Option<(String, String)> {
        self.copy_awake.store(false, Ordering::Release);
        self.copy.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }

    /// The waiting snapshot, if any. Called by the window when it handles [`Up::Snapshot`].
    pub fn take(&self) -> Option<Box<WireSnapshot>> {
        // Cleared first: a snapshot put after this point sends a new wake.
        self.awake.store(false, Ordering::Release);
        self.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take()
    }
}

/// The shortest time between two wakes of the window: about a frame. Output that arrives faster is
/// drawn by the next wake, which the worker owes until it has paid it.
pub(crate) const WAKE_EVERY: Duration = Duration::from_millis(16);

/// Wakes the window's UI thread when something it shows changed: a snapshot, a reply, an event,
/// the link's state, an upload's progress or terminal output. eframe runs no frame for a window
/// nobody touches, so without a wake an unfocused remote window would show what it had at the last
/// mouse move (the local window's waker thread does the same for the engine, `csm_ui::engine_backend`).
///
/// Coalesced: a change only marks a wake as owed ([`Wake::note`]); the worker pays it at most once
/// per [`WAKE_EVERY`] ([`Wake::flush`], each turn of its loop, which runs at least every 10 to 20 ms),
/// so a chatty office costs about one repaint a frame, never one per frame of bytes. Nothing is
/// polled: with nothing owed, nothing is called.
#[derive(Default)]
pub struct Wake {
    repaint: Mutex<Option<Repaint>>,
    owed: AtomicBool,
    last: Mutex<Option<Instant>>,
}

impl Wake {
    /// The window's repaint request. Set once the window exists; a wake owed before it is paid at
    /// the next flush.
    pub fn set(&self, repaint: Repaint) {
        *self.repaint.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(repaint);
        self.note();
    }

    /// Something the window shows changed: a wake is owed.
    pub fn note(&self) {
        self.owed.store(true, Ordering::Release);
    }

    /// Pays an owed wake, unless the last one was less than [`WAKE_EVERY`] before `now` (then the
    /// next flush pays it). `true` when the window was woken.
    pub fn flush(&self, now: Instant) -> bool {
        if !self.owed.load(Ordering::Acquire) {
            return false;
        }
        let repaint = {
            let mut last = self.last.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if last.is_some_and(|l| now.saturating_duration_since(l) < WAKE_EVERY) {
                return false;
            }
            let Some(r) = self.repaint.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone() else { return false };
            self.owed.store(false, Ordering::Release);
            *last = Some(now);
            r
        };
        repaint();
        true
    }

    /// Wakes the window at once, whatever the last wake (the worker is ending, or a thread that has
    /// no loop to pay it later).
    pub fn now(&self) {
        self.note();
        *self.last.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        self.flush(Instant::now());
    }
}

/// Admits office notifications at a fixed rate per second.
struct Limiter {
    start: Instant,
    count: u32,
    noted: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Pass,
    /// The first one dropped in this second: the window says that some were dropped.
    DropNoted,
    Drop,
}

impl Limiter {
    fn new(now: Instant) -> Self {
        Self { start: now, count: 0, noted: false }
    }

    fn admit(&mut self, now: Instant) -> Verdict {
        if now.saturating_duration_since(self.start) >= Duration::from_secs(1) {
            *self = Self::new(now);
        }
        if self.count < NOTICES_PER_SEC {
            self.count += 1;
            return Verdict::Pass;
        }
        if self.noted {
            Verdict::Drop
        } else {
            self.noted = true;
            Verdict::DropNoted
        }
    }
}

/// The office consent cards this link has open in the window.
struct Consents {
    open: HashSet<u64>,
    rate: Limiter,
}

impl Consents {
    fn new(now: Instant) -> Self {
        Self { open: HashSet::new(), rate: Limiter::new(now) }
    }

    /// Whether a new card goes to the window: it has an id, is not open already, and is within
    /// [`MAX_OPEN_CONSENTS`] and the rate.
    fn admit(&mut self, request: &Value, now: Instant) -> bool {
        let Some(id) = request["request_id"].as_u64() else { return false };
        if self.open.contains(&id) {
            return false;
        }
        if self.open.len() >= MAX_OPEN_CONSENTS || self.rate.admit(now) != Verdict::Pass {
            log::warn!("remote window: the office sent more approval cards than this window shows at once; card {id} dropped");
            return false;
        }
        self.open.insert(id);
        true
    }

    /// Whether a card the office resolved was open here (only then is the window told).
    fn resolved(&mut self, id: u64) -> bool {
        self.open.remove(&id)
    }
}

/// What the worker needs to connect.
pub struct Params {
    pub addr: PeerAddr,
    /// The relay route, when the office has one (tried after the direct address).
    pub relay: Option<csm_peer_proto::pairing::RelayRoute>,
    pub host_public: [u8; KEY_LEN],
    pub identity: Identity,
    pub cfg: ClientConfig,
}

/// Starts the worker. The returned sender is the only way to reach it. `wake` is how the worker
/// wakes the window when it has news.
pub fn spawn(params: Params, up: SyncSender<Up>, latest: Arc<Latest>, wake: Arc<Wake>) -> std::io::Result<Sender<Cmd>> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new().name("csm-remote-link".into()).spawn(move || Worker::new(up, latest, wake).run(params, &rx))?;
    Ok(tx)
}

/// The emulator's replies (DA1 and the like) go nowhere: the host's emulator answers them.
struct Discard;

impl ReplySink for Discard {
    fn send(&self, _: &[u8]) {}
}

fn new_terminal(cols: u16, rows: u16) -> Terminal {
    Terminal::new(GridSize::new(cols, rows), TermConfig::default(), Arc::new(Discard))
}

/// Feeds office bytes to a mirror emulator and drops the events it queues (titles, bells, OSC 133
/// marks, OSC 52 copies). Nothing here reads them, and an undrained queue grows for the life of
/// the stream: a hostile office could fill the laptop's memory with 1 MiB clipboard stores.
fn feed(t: &mut Terminal, bytes: &[u8]) {
    t.advance(bytes);
    drop(t.take_events());
}

/// [`feed`] for the host's live output: the last OSC 52 copy in it, if any. A program that copies
/// (Claude Code does, on a selection or Ctrl+C) means this laptop's clipboard: the office's engine
/// keeps the text to itself, and only the bytes reach here. Not for an attach's screen: that is a
/// redraw, not something the program just did.
fn feed_live(t: &mut Terminal, bytes: &[u8]) -> Option<String> {
    t.advance(bytes);
    t.take_events().into_iter().filter_map(|e| if let TermEvent::ClipboardStore(text) = e { Some(text) } else { None }).next_back()
}

/// One terminal stream: the session, its follower and the emulator the pane draws.
/// Hidden panes' streams the worker remembers, to resume them when they are shown again.
pub(crate) const PARKED_STREAMS: usize = 16;

struct Stream {
    session: String,
    follower: TermFollower,
    term: Arc<Mutex<Terminal>>,
    mode: Arc<AtomicU32>,
    state: Arc<AtomicU8>,
    /// When this laptop last sent the pane input (a key, a paste, a mouse event). A program's copy
    /// counts only shortly after ([`COPY_AFTER_INPUT`]).
    input_at: Option<Instant>,
}

/// Whether `input` is the person asking the program for something that may copy (see
/// [`COPY_AFTER_INPUT`]). A focus report is not: it is sent when a pane is shown or focused, just as
/// its missed output is replayed.
fn asks_for_copy(input: &Input) -> bool {
    match input {
        Input::Key(_) | Input::Paste(_) => true,
        Input::Mouse(bytes) => mouse_is_button(bytes),
        Input::Focus(_) => false,
    }
}

/// Whether a mouse report is a button going down or up, not motion or the wheel. Reads SGR
/// (`ESC [ < b ; x ; y M|m`) and X10 (`ESC [ M b x y`) reports, the ones the terminal sends; a
/// report in another form counts, so a copy is never lost to a form this does not read.
fn mouse_is_button(bytes: &[u8]) -> bool {
    let code = if let Some(rest) = bytes.strip_prefix(b"\x1b[<") {
        let end = rest.iter().position(|b| !b.is_ascii_digit()).unwrap_or(rest.len());
        rest.get(..end).and_then(|d| std::str::from_utf8(d).ok()).and_then(|d| d.parse::<u32>().ok())
    } else if let Some(rest) = bytes.strip_prefix(b"\x1b[M") {
        rest.first().map(|b| u32::from(*b).saturating_sub(32))
    } else {
        None
    };
    // Bit 32: motion; bit 64: the wheel.
    code.is_none_or(|c| c & (32 | 64) == 0)
}

/// How long after the person's last input to a pane a copy by its program (OSC 52) still counts.
/// A copy is what a key or a mouse click just asked for (Claude Code copies on Ctrl+C and when a
/// mouse selection ends). Input is a key, a paste, or a mouse button going down or up: not a focus
/// report, not motion (a program that tracks every move would see one while the pointer rests on
/// the pane) and not the wheel. Output replayed when a hidden pane is shown again has no input
/// before it (the pane's stream starts afresh), so a copy made meanwhile does not overwrite what
/// the person copied since; nor does a program that writes the clipboard on its own. After a
/// reconnect the streams keep their last input, so a copy asked for just before the link dropped
/// still arrives if the link is back within this time.
pub(crate) const COPY_AFTER_INPUT: Duration = Duration::from_secs(5);

/// How a live connection ended.
enum End {
    /// The window asked to close.
    Stop,
    /// The link is gone: the host's reason if it sent one, and what this client saw.
    Lost { bye: Option<ByeReason>, why: String },
}

struct Worker {
    up: SyncSender<Up>,
    latest: Arc<Latest>,
    wake: Arc<Wake>,
    mirror: Option<WireSnapshot>,
    /// A delta did not apply: the office was asked for a fresh snapshot, and deltas wait for it.
    resyncing: bool,
    notices: Limiter,
    consents: Consents,
    /// An office event was dropped because the window is not taking them (logged once).
    told_full: std::cell::Cell<bool>,
    streams: HashMap<u32, Stream>,
    /// Streams of hidden panes, oldest first (at most [`PARKED_STREAMS`]): what their emulator
    /// holds, so a pane shown again resumes instead of taking a whole attach.
    parked: std::collections::VecDeque<(u32, Stream)>,
    pending: HashMap<u64, mpsc::Receiver<Outcome>>,
    uploads: Uploads,
}

/// The live connection as the uploads' wire.
struct Live<'a>(&'a Connection);

impl Wire for Live<'_> {
    fn send(&mut self, msg: Msg) -> Result<(), ()> {
        self.0.send(msg).map_err(|_| ())
    }

    fn send_frame(&mut self, frame: &Frame) -> Result<(), ()> {
        self.0.send_frame(frame).map_err(|_| ())
    }
}

impl Worker {
    fn new(up: SyncSender<Up>, latest: Arc<Latest>, wake: Arc<Wake>) -> Self {
        Self {
            up,
            latest,
            wake,
            mirror: None,
            resyncing: false,
            notices: Limiter::new(Instant::now()),
            consents: Consents::new(Instant::now()),
            told_full: std::cell::Cell::new(false),
            streams: HashMap::new(),
            parked: std::collections::VecDeque::new(),
            pending: HashMap::new(),
            uploads: Uploads::new(),
        }
    }

    /// The mirror as the window sees it: the newest copy is kept for the window, and it is woken
    /// only when none is waiting.
    fn publish(&self) {
        if let Some(m) = &self.mirror
            && self.latest.put(Box::new(m.clone()))
        {
            self.send(Up::Snapshot);
        }
    }

    /// Shows an office notification, rate-limited. Consent cards are passed on whatever the rate.
    fn notice(&mut self, e: WireEvent) {
        match self.notices.admit(Instant::now()) {
            Verdict::Pass => self.send(Up::Event(e)),
            Verdict::DropNoted => self.send(Up::Event(WireEvent::Toast { message: "More notifications were dropped.".into() })),
            Verdict::Drop => {}
        }
    }

    fn send(&self, u: Up) {
        // An office event is dropped when the window's queue is full (it is not taking them);
        // anything else waits for room. The window is gone when the receiver is: nothing to tell.
        let sent = match u {
            Up::Event(_) => match self.up.try_send(u) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    if !self.told_full.replace(true) {
                        log::warn!("remote window: the window is not taking office events; dropping them");
                    }
                    false
                }
                Err(TrySendError::Disconnected(_)) => false,
            },
            u => self.up.send(u).is_ok(),
        };
        if sent {
            self.wake.note();
        }
    }

    fn run(mut self, p: Params, cmds: &Receiver<Cmd>) {
        let mut attempt = 0u32;
        let mut silent_closes = 0u32;
        let mut reason = String::new();
        loop {
            let state = if attempt == 0 { LinkState::Connecting } else { LinkState::Reconnecting { attempt, reason: reason.clone() } };
            if attempt > 0 {
                // Until the link is back, what the terminals show is not the office's current screen.
                self.mark_streams(RUNNING, STALE);
            }
            self.send(Up::State(state));
            match client::connect_saved(Some(&p.addr), p.relay.as_ref(), &p.host_public, &p.identity, &p.cfg) {
                Ok(conn) => {
                    attempt = 0;
                    silent_closes = 0;
                    self.send(Up::State(LinkState::Live { host_name: conn.welcome.host_name.clone(), level: conn.welcome.level }));
                    match self.live(&conn, cmds) {
                        End::Stop => return self.finish(LinkState::Stopped),
                        End::Lost { bye: Some(b), .. } if refusal_of_bye(b).is_some() => {
                            return self.refuse(refusal_of_bye(b).unwrap_or_default());
                        }
                        End::Lost { bye, why } => {
                            reason = match bye {
                                Some(b) => format!("the office ended the connection ({b:?})"),
                                None => why,
                            };
                        }
                    }
                }
                Err(e) => match refusal_of_error(&e) {
                    // A silent close during the handshake is also what a Wi-Fi flap or a
                    // restarting listener looks like: only a streak of them is a refusal.
                    Some(why) if !matches!(e, ClientError::Refused) || note_silent_close(&mut silent_closes) => return self.refuse(why),
                    Some(_) => reason = "the office closed the connection during the handshake".into(),
                    None => {
                        silent_closes = 0;
                        reason = e.to_string();
                    }
                },
            }
            attempt += 1;
            if self.wait(backoff(attempt), cmds) {
                return self.finish(LinkState::Stopped);
            }
        }
    }

    /// Moves every stream in state `from` to `to` (the terminals' stale mark follows the link).
    fn mark_streams(&self, from: u8, to: u8) {
        for s in self.streams.values() {
            if s.state.compare_exchange(from, to, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                self.wake.note();
            }
        }
    }

    /// Fails every call still waiting, then says where the worker ended.
    fn finish(&mut self, state: LinkState) {
        for (key, _) in std::mem::take(&mut self.pending) {
            self.send(Up::Reply { key, outcome: lost_outcome() });
        }
        self.send(Up::State(state));
        // The worker ends here: nobody is left to pay a wake later.
        self.wake.now();
    }

    fn refuse(&mut self, reason: String) {
        self.finish(LinkState::Refused { reason });
    }

    /// Sleeps for `dur` while taking commands. `true` when the window asked to stop.
    fn wait(&mut self, dur: Duration, cmds: &Receiver<Cmd>) -> bool {
        let until = Instant::now() + dur;
        loop {
            loop {
                match cmds.try_recv() {
                    Ok(cmd) => {
                        if self.offline(cmd) {
                            return true;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return true,
                }
            }
            let now = Instant::now();
            self.wake.flush(now);
            if now >= until {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20).min(until - now));
        }
    }

    /// A hidden pane's stream: kept (the newest [`PARKED_STREAMS`]) so the pane can resume.
    fn park(&mut self, stream: u32) {
        if let Some(s) = self.streams.remove(&stream) {
            self.parked.push_back((stream, s));
            while self.parked.len() > PARKED_STREAMS {
                self.parked.pop_front();
            }
        }
    }

    /// The follower for a new `stream`: one that continues the parked `resume_from` when that showed
    /// this same session in this same emulator and knows where it stopped (true), else a fresh one
    /// that takes a whole attach.
    fn unpark(&mut self, stream: u32, resume_from: Option<u32>, session: &str, term: &Arc<Mutex<Terminal>>) -> (TermFollower, bool) {
        let same = |(s, p): &(u32, Stream)| Some(*s) == resume_from && p.session == session && Arc::ptr_eq(&p.term, term);
        let found = self.parked.iter().position(same);
        let point = found.and_then(|i| self.parked.remove(i)).and_then(|(_, p)| p.follower.resume_point());
        match point {
            Some((instance, offset)) => (TermFollower::resuming(stream, instance, offset), true),
            None => (TermFollower::new(stream), false),
        }
    }

    /// A command while there is no link: calls are refused now (never queued, so nothing runs
    /// twice later), and terminals are only recorded (they are subscribed again on connect).
    fn offline(&mut self, cmd: Cmd) -> bool {
        match cmd {
            Cmd::Call { key, .. } => self.send(Up::Reply { key, outcome: Outcome::Err { kind: ErrorKind::Failed, message: "not connected to the office right now".into() } }),
            Cmd::Subscribe { stream, session, term, mode, state, resume_from } => {
                let (follower, resumed) = self.unpark(stream, resume_from, &session, &term);
                if resumed {
                    // The last screen this laptop had, veiled until the link is back.
                    let _ = state.compare_exchange(RUNNING, STALE, Ordering::AcqRel, Ordering::Acquire);
                }
                self.streams.insert(stream, Stream { session, follower, term, mode, state, input_at: None });
            }
            Cmd::Unsubscribe { stream } => self.park(stream),
            Cmd::Resize { .. } | Cmd::Input { .. } => {}
            Cmd::Upload(req) => {
                let drop = req.drop;
                self.send(Up::Upload(UploadEvent::Failed { drop, message: "not connected to the office right now; the files were not sent. Drop them again when it is back.".into() }));
            }
            // Nothing is in flight without a link: every upload ended when the link did.
            Cmd::UploadCancel { .. } => {}
            Cmd::Stop => return true,
        }
        false
    }

    /// Sends the next upload frame, if one may go. `Err` when the link is gone. Returns whether a
    /// frame went out, so the caller does not wait for the office before the next one.
    fn pump_uploads(&mut self, conn: &Connection) -> Result<bool, End> {
        let mut events = Vec::new();
        let pumped = self.uploads.pump(&mut Live(conn), Instant::now(), &mut events);
        for ev in events {
            self.send(Up::Upload(ev));
        }
        match pumped {
            Pumped::Sent => Ok(true),
            Pumped::Idle => Ok(false),
            Pumped::Lost => Err(End::Lost { bye: None, why: "the connection closed during an upload".into() }),
        }
    }

    /// Serves one connection until it ends.
    fn live(&mut self, conn: &Connection, cmds: &Receiver<Cmd>) -> End {
        self.mark_streams(STALE, RUNNING);
        for (stream, s) in &mut self.streams {
            s.follower.new_link();
            if conn.subscribe(*stream, &s.session, s.follower.resume_point()).is_err() {
                return End::Lost { bye: None, why: "the connection closed while resuming the terminals".into() };
            }
        }
        match conn.call("tool_list", json!({})) {
            Ok(rx) => {
                self.pending.insert(TOOLS_KEY, rx);
            }
            Err(_) => return End::Lost { bye: None, why: "the connection closed before it was ready".into() },
        }
        let end = 'serve: loop {
            loop {
                match cmds.try_recv() {
                    Ok(cmd) => {
                        if let Some(end) = self.online(conn, cmd) {
                            break 'serve end;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => break 'serve End::Stop,
                }
            }
            // One upload frame per turn: a keystroke queued meanwhile goes out before the next chunk.
            let sent = match self.pump_uploads(conn) {
                Ok(sent) => sent,
                Err(end) => break 'serve end,
            };
            let wait = if sent { Duration::ZERO } else { Duration::from_millis(10) };
            match conn.recv_timeout(wait) {
                Some(Incoming::Frame(frame)) => {
                    if let Some(end) = self.frame(conn, &frame) {
                        break 'serve end;
                    }
                }
                Some(Incoming::Closed(bye)) => break 'serve End::Lost { bye, why: "the connection closed".into() },
                None => {}
            }
            self.poll_pending();
            self.wake.flush(Instant::now());
            if conn.is_closed() {
                break 'serve End::Lost { bye: None, why: "the connection closed".into() };
            }
        };
        self.fail_pending();
        for ev in self.uploads.lost() {
            self.send(Up::Upload(ev));
        }
        end
    }

    /// A command while the link is up. `Some` ends the connection.
    fn online(&mut self, conn: &Connection, cmd: Cmd) -> Option<End> {
        match cmd {
            Cmd::Call { key, tool, params } => match conn.call(&tool, params) {
                Ok(rx) => {
                    self.pending.insert(key, rx);
                }
                Err(_) => self.send(Up::Reply { key, outcome: lost_outcome() }),
            },
            Cmd::Subscribe { stream, session, term, mode, state, resume_from } => {
                let (follower, _) = self.unpark(stream, resume_from, &session, &term);
                if conn.subscribe(stream, &session, follower.resume_point()).is_err() {
                    return Some(End::Lost { bye: None, why: "the connection closed".into() });
                }
                self.streams.insert(stream, Stream { session, follower, term, mode, state, input_at: None });
            }
            Cmd::Unsubscribe { stream } => {
                self.park(stream);
                let _ = conn.unsubscribe(stream);
            }
            Cmd::Resize { stream, cols, rows, driver } => {
                if self.streams.contains_key(&stream) {
                    let _ = conn.resize(stream, cols, rows, driver);
                }
            }
            Cmd::Input { stream, input } => {
                if let Some(s) = self.streams.get_mut(&stream) {
                    if asks_for_copy(&input) {
                        s.input_at = Some(Instant::now());
                    }
                    let _ = conn.input(stream, input);
                }
            }
            Cmd::Upload(req) => {
                for ev in self.uploads.enqueue(req) {
                    self.send(Up::Upload(ev));
                }
            }
            Cmd::UploadCancel { drop } => {
                for ev in self.uploads.cancel(drop, &mut Live(conn)) {
                    self.send(Up::Upload(ev));
                }
            }
            Cmd::Stop => return Some(End::Stop),
        }
        None
    }

    /// An office consent card: to the window when [`Consents::admit`] lets it.
    fn consent(&mut self, request: &Value) {
        if self.consents.admit(request, Instant::now()) {
            self.send(Up::Event(WireEvent::ConsentRequested { request: request.clone() }));
        }
    }

    /// One frame from the host. `Some` ends the connection (the mirror can no longer be followed).
    fn frame(&mut self, conn: &Connection, frame: &Frame) -> Option<End> {
        match frame {
            Frame::Control(Msg::Snapshot { snapshot }) => {
                self.mirror = Some((**snapshot).clone());
                self.resyncing = false;
                self.publish();
            }
            Frame::Control(Msg::Delta { delta }) => {
                if self.resyncing {
                    // A snapshot is on its way; the deltas after it follow from that version.
                    return None;
                }
                let applied = match self.mirror.as_mut() {
                    Some(m) => delta.apply(m).map_err(|e| format!("{e:?}")),
                    None => Err("a change arrived before the snapshot".to_owned()),
                };
                match applied {
                    Ok(()) => self.publish(),
                    Err(why) => {
                        // The mirror is out of step with the office. Ask for the whole snapshot on this
                        // link, instead of dropping the link and reconnecting for the same result.
                        log::warn!("remote window: a change did not apply ({why}); asking the office for a fresh snapshot");
                        self.resyncing = true;
                        if conn.send(Msg::SnapshotRequest).is_err() {
                            return Some(End::Lost { bye: None, why: "the connection closed while asking for a snapshot".into() });
                        }
                    }
                }
            }
            Frame::Control(Msg::Event { event: Some(e) }) => match e {
                WireEvent::ConsentRequested { request } => self.consent(request),
                WireEvent::ConsentResolved { request_id } => {
                    if self.consents.resolved(*request_id) {
                        self.send(Up::Event(e.clone()));
                    }
                }
                _ => self.notice(e.clone()),
            },
            Frame::Control(Msg::ConsentCard { request }) => self.consent(request),
            Frame::TermAttach { .. } | Frame::TermData { .. } | Frame::Control(Msg::TermResized { .. } | Msg::TermClosed { .. }) => {
                self.term_frame(conn, frame);
            }
            Frame::Control(m @ (Msg::UploadAccepted { .. } | Msg::UploadAck { .. } | Msg::UploadDone { .. } | Msg::UploadRefused { .. })) => {
                let events = self.uploads.office(m, Instant::now(), &mut Live(conn));
                for ev in events {
                    self.send(Up::Upload(ev));
                }
            }
            _ => {}
        }
        None
    }

    /// The cells of every mirror emulator this link holds but `stream`'s (which an attach is about
    /// to replace): live and parked, each emulator once.
    fn mirror_cells(&self, stream: u32) -> u64 {
        let replaced = self.streams.get(&stream).map(|s| Arc::as_ptr(&s.term));
        let mut seen: Vec<*const Mutex<Terminal>> = Vec::new();
        let mut cells = 0u64;
        let terms = self.streams.iter().filter(|(k, _)| **k != stream).map(|(_, s)| &s.term).chain(self.parked.iter().map(|(_, p)| &p.term));
        for t in terms {
            let p = Arc::as_ptr(t);
            if Some(p) == replaced || seen.contains(&p) {
                continue;
            }
            seen.push(p);
            let z = lock(t).size();
            cells += u64::from(z.cols) * u64::from(z.rows);
        }
        cells
    }

    /// Whether `stream` may attach at `cols` x `rows` within [`MAX_MIRROR_CELLS`]. Parked emulators
    /// count (a resumed stream takes no attach, so they are counted while parked); past the cap the
    /// oldest parked ones go first, and only a live screen too large for what is left is refused.
    fn admit_attach(&mut self, stream: u32, cols: u16, rows: u16) -> bool {
        let want = u64::from(cols) * u64::from(rows);
        while self.mirror_cells(stream) + want > MAX_MIRROR_CELLS {
            if !self.evict_parked() {
                return false;
            }
        }
        true
    }

    /// Drops the oldest parked stream and frees its emulator now: the window's copy of that
    /// terminal is marked ended, so the pane takes a whole attach when it is shown again.
    fn evict_parked(&mut self) -> bool {
        let Some((_, p)) = self.parked.pop_front() else { return false };
        let live = self.streams.values().any(|s| Arc::ptr_eq(&s.term, &p.term));
        if !live {
            *lock(&p.term) = new_terminal(1, 1);
            p.state.store(ENDED, Ordering::Release);
        }
        true
    }

    /// A terminal frame: the follower checks the order, the emulator takes the bytes.
    fn term_frame(&mut self, conn: &Connection, frame: &Frame) {
        let stream = match frame {
            Frame::TermAttach { stream, .. } | Frame::TermData { stream, .. } => *stream,
            Frame::Control(Msg::TermResized { stream, .. } | Msg::TermClosed { stream, .. }) => *stream,
            _ => return,
        };
        if let Frame::TermAttach { cols, rows, .. } = frame
            && !self.admit_attach(stream, *cols, *rows)
        {
            log::warn!("remote terminal {stream}: {cols}x{rows} would exceed the mirror size limit; stream ended");
            if let Some(s) = self.streams.get(&stream) {
                s.state.store(REFUSED, Ordering::Release);
                self.wake.note();
            }
            return;
        }
        let Some(s) = self.streams.get_mut(&stream) else { return };
        // The pane may show something new (bytes, a size, an end): the window owes a repaint.
        self.wake.note();
        match s.follower.on_frame(frame) {
            Ok(TermUpdate::Attached(a)) => {
                let mut t = lock(&s.term);
                let mut fresh = new_terminal(a.cols, a.rows);
                feed(&mut fresh, &a.vt);
                fresh.take_selection_from(&t);
                *t = fresh;
                s.mode.store(t.mode().bits(), Ordering::Release);
                s.state.store(RUNNING, Ordering::Release);
            }
            Ok(TermUpdate::Data(bytes)) => {
                let mut t = lock(&s.term);
                let copied = feed_live(&mut t, &bytes);
                s.mode.store(t.mode().bits(), Ordering::Release);
                drop(t);
                if let Some(text) = copied {
                    if s.input_at.is_some_and(|t| t.elapsed() <= COPY_AFTER_INPUT) {
                        let session = s.session.clone();
                        if self.latest.put_copy(session, text) {
                            self.send(Up::Clipboard);
                        }
                    } else {
                        log::debug!("remote terminal {stream}: OSC 52 copy ignored (no input to the pane just before)");
                    }
                }
            }
            Ok(TermUpdate::Resized { cols, rows }) => {
                let mut t = lock(&s.term);
                let cur = t.size();
                t.resize(GridSize { cols, rows, cell_width: cur.cell_width, cell_height: cur.cell_height });
            }
            // A process that ended may start again (restart, wake): the window asks anew then.
            // A refusal is final for this window.
            Ok(TermUpdate::Closed(reason)) => {
                let to = match reason {
                    TermClosedReason::NotRunning | TermClosedReason::SessionGone | TermClosedReason::Unsubscribed => ENDED,
                    TermClosedReason::Forbidden | TermClosedReason::UnknownSession => REFUSED,
                };
                s.state.store(to, Ordering::Release);
            }
            Ok(TermUpdate::Gap) => {
                let _ = conn.resync(stream);
            }
            Ok(TermUpdate::Ignored) => {}
            Err(e) => {
                log::warn!("remote terminal {stream}: bad frame ({e:?}); asking for a fresh screen");
                let _ = conn.resync(stream);
            }
        }
    }

    /// Hands over the outcomes that have arrived.
    fn poll_pending(&mut self) {
        let keys: Vec<u64> = self.pending.keys().copied().collect();
        for key in keys {
            let done = match self.pending.get(&key).map(mpsc::Receiver::try_recv) {
                Some(Ok(o)) => Some(o),
                Some(Err(TryRecvError::Disconnected)) => Some(lost_outcome()),
                _ => None,
            };
            if let Some(outcome) = done {
                self.pending.remove(&key);
                self.deliver(key, outcome);
            }
        }
    }

    /// The link ended: an outcome that arrived is delivered, the rest are lost.
    fn fail_pending(&mut self) {
        self.poll_pending();
        for (key, _) in std::mem::take(&mut self.pending) {
            self.deliver(key, lost_outcome());
        }
    }

    fn deliver(&self, key: u64, outcome: Outcome) {
        if key == TOOLS_KEY {
            let list = match &outcome {
                Outcome::Ok { data, .. } => map::tools(data),
                Outcome::Err { .. } => Vec::new(),
            };
            self.send(Up::Tools(list));
        } else {
            self.send(Up::Reply { key, outcome });
        }
    }
}

fn lost_outcome() -> Outcome {
    Outcome::Err { kind: ErrorKind::Failed, message: "the connection to the office ended before the answer came back; the call may have run, so check its result".into() }
}

/// Silent closes in a row before the office is taken at its word that it does not accept this
/// device. Each is retried after the usual backoff (1, 2, 5, 10 s), so a Wi-Fi flap or a
/// listener restart is outlasted before the window gives up for good.
const SILENT_CLOSES_BEFORE_REFUSAL: u32 = 5;

/// Counts one more silent close during the handshake; `true` when the streak is long enough to
/// be a refusal.
fn note_silent_close(streak: &mut u32) -> bool {
    *streak = streak.saturating_add(1);
    *streak >= SILENT_CLOSES_BEFORE_REFUSAL
}

fn backoff(attempt: u32) -> Duration {
    Duration::from_secs(match attempt {
        0 | 1 => 1,
        2 => 2,
        3 => 5,
        4 => 10,
        _ => 30,
    })
}

/// A bye the retry cannot get past, with what to tell the person.
pub(crate) fn refusal_of_bye(b: ByeReason) -> Option<String> {
    Some(match b {
        ByeReason::Revoked => "This device was removed from the office's list. Pair it again to connect.".into(),
        ByeReason::ProtocolMismatch => "The two CodeShellManager versions do not speak the same protocol. Update both.".into(),
        ByeReason::TermMismatch => "The two CodeShellManager versions have different terminal emulators. Update both to the same version.".into(),
        ByeReason::Replaced => "Another window connected with this device, and took the connection over.".into(),
        _ => return None,
    })
}

pub(crate) fn refusal_of_error(e: &ClientError) -> Option<String> {
    match e {
        ClientError::Refused => Some("The office does not accept this device. It may have been removed, or the office forgot the pairing.".into()),
        ClientError::Bye(b) => refusal_of_bye(*b),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn office_output_leaves_no_queued_events() {
        let mut t = new_terminal(80, 24);
        let mut junk = Vec::new();
        for i in 0..500 {
            junk.extend_from_slice(format!("]0;title {i}]133;A").as_bytes());
        }
        junk.extend_from_slice(b"]52;c;aGVsbG8=");
        feed(&mut t, &junk);
        assert!(t.take_events().is_empty(), "the mirror must not keep events nobody reads");
    }

    #[test]
    fn a_silent_close_is_a_refusal_only_after_a_streak() {
        let mut streak = 0;
        for _ in 1..SILENT_CLOSES_BEFORE_REFUSAL {
            assert!(!note_silent_close(&mut streak), "one flap must not end the retries");
        }
        assert!(note_silent_close(&mut streak));
    }

    #[test]
    fn backoff_follows_the_schedule_and_caps() {
        let secs: Vec<u64> = (1..=7).map(|a| backoff(a).as_secs()).collect();
        assert_eq!(secs, vec![1, 2, 5, 10, 30, 30, 30]);
    }

    #[test]
    fn only_refusals_end_the_retries() {
        assert!(refusal_of_bye(ByeReason::Revoked).is_some());
        assert!(refusal_of_bye(ByeReason::ProtocolMismatch).is_some());
        assert!(refusal_of_bye(ByeReason::TermMismatch).is_some());
        assert!(refusal_of_bye(ByeReason::Replaced).is_some());
        for transient in [ByeReason::ServerOff, ByeReason::ServerQuit, ByeReason::Timeout, ByeReason::BadMessage, ByeReason::ClientQuit] {
            assert!(refusal_of_bye(transient).is_none(), "{transient:?} is worth a retry");
        }
        assert!(refusal_of_error(&ClientError::Refused).is_some());
        assert!(refusal_of_error(&ClientError::Connect("refused".into())).is_none());
        assert!(refusal_of_error(&ClientError::Timeout).is_none());
    }

    #[test]
    fn the_window_gets_only_the_newest_snapshot_and_one_wake_at_a_time() {
        let latest = Latest::default();
        let mut wakes = 0;
        for version in 1..=1000u64 {
            let snap = WireSnapshot { version, ..WireSnapshot::default() };
            if latest.put(Box::new(snap)) {
                wakes += 1;
            }
        }
        assert_eq!(wakes, 1, "one wake is pending, however many snapshots came in");
        assert_eq!(latest.take().map(|s| s.version), Some(1000), "the window gets the newest");
        assert!(latest.take().is_none(), "nothing is left for a second take");
        assert!(latest.put(Box::new(WireSnapshot::default())), "after a take, the next snapshot wakes the window again");
    }

    #[test]
    fn a_snapshot_put_while_the_window_takes_is_not_lost() {
        let latest = Latest::default();
        assert!(latest.put(Box::new(WireSnapshot { version: 1, ..WireSnapshot::default() })));
        assert_eq!(latest.take().map(|s| s.version), Some(1));
        // The worker puts a newer one after the take: it must wake the window again.
        assert!(latest.put(Box::new(WireSnapshot { version: 2, ..WireSnapshot::default() })));
        assert_eq!(latest.take().map(|s| s.version), Some(2));
    }

    #[test]
    fn notices_are_admitted_at_a_fixed_rate_with_one_note_per_second() {
        let t0 = Instant::now();
        let mut lim = Limiter::new(t0);
        let verdicts: Vec<Verdict> = (0..25).map(|_| lim.admit(t0)).collect();
        assert_eq!(verdicts.iter().filter(|v| **v == Verdict::Pass).count(), NOTICES_PER_SEC as usize);
        assert_eq!(verdicts.iter().filter(|v| **v == Verdict::DropNoted).count(), 1, "one drop is noted");
        assert_eq!(verdicts.iter().filter(|v| **v == Verdict::Drop).count(), 25 - NOTICES_PER_SEC as usize - 1);
        // A new second admits again, and its first drop is noted again.
        let t1 = t0 + Duration::from_millis(1000);
        assert_eq!(lim.admit(t1), Verdict::Pass);
        for _ in 1..NOTICES_PER_SEC {
            lim.admit(t1);
        }
        assert_eq!(lim.admit(t1), Verdict::DropNoted);
    }

    #[test]
    fn office_consent_cards_are_deduplicated_capped_and_rate_limited() {
        let t0 = Instant::now();
        let mut c = Consents::new(t0);
        let card = |id: u64| json!({"request_id": id});
        assert!(c.admit(&card(1), t0));
        assert!(!c.admit(&card(1), t0), "the same id again is not a second card");
        assert!(!c.admit(&json!({"no_id": true}), t0), "a card without an id could never be resolved");
        // The rate: NOTICES_PER_SEC new cards a second.
        let admitted = (2..40).filter(|id| c.admit(&card(*id), t0)).count();
        assert_eq!(admitted, NOTICES_PER_SEC as usize - 1);
        // The cap on open cards, whatever the rate.
        let mut t = t0;
        let mut id = 100;
        while c.open.len() < MAX_OPEN_CONSENTS {
            t += Duration::from_secs(1);
            for _ in 0..NOTICES_PER_SEC {
                c.admit(&card(id), t);
                id += 1;
            }
        }
        assert_eq!(c.open.len(), MAX_OPEN_CONSENTS);
        assert!(!c.admit(&card(9999), t + Duration::from_secs(5)), "no room");
        // A resolved card makes room; an unknown resolve tells the window nothing.
        assert!(c.resolved(1));
        assert!(!c.resolved(1));
        assert!(!c.resolved(424_242));
        assert!(c.admit(&card(9999), t + Duration::from_secs(6)));
    }

    fn counting_wake() -> (Arc<Wake>, Arc<std::sync::atomic::AtomicUsize>) {
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let wake = Arc::new(Wake::default());
        let c = n.clone();
        wake.set(Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        }));
        (wake, n)
    }

    #[test]
    fn wakes_are_owed_by_changes_and_paid_at_most_once_a_frame() {
        let (wake, n) = counting_wake();
        let t0 = Instant::now();
        assert!(wake.flush(t0), "the wake owed since the window was set is paid");
        assert!(!wake.flush(t0 + WAKE_EVERY * 2), "nothing changed: nothing is called");
        let t1 = t0 + WAKE_EVERY * 3;
        for _ in 0..1000 {
            wake.note();
        }
        assert!(wake.flush(t1), "a burst is one wake");
        wake.note();
        assert!(!wake.flush(t1 + WAKE_EVERY / 2), "too soon after the last wake");
        assert!(wake.flush(t1 + WAKE_EVERY), "the owed wake is paid on the next turn");
        assert_eq!(n.load(Ordering::SeqCst), 3);
    }

    #[test]
    fn a_wake_before_the_window_exists_is_paid_once_it_does() {
        let wake = Wake::default();
        wake.note();
        assert!(!wake.flush(Instant::now()), "no window yet");
        let n = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let c = n.clone();
        wake.set(Arc::new(move || {
            c.fetch_add(1, Ordering::SeqCst);
        }));
        assert!(wake.flush(Instant::now()));
        assert_eq!(n.load(Ordering::SeqCst), 1);
        wake.now();
        assert_eq!(n.load(Ordering::SeqCst), 2, "an immediate wake skips the frame limit");
    }

    #[test]
    fn a_lost_call_says_it_may_have_run() {
        let Outcome::Err { kind, message } = lost_outcome() else { panic!("an error") };
        assert_eq!(kind, ErrorKind::Failed);
        assert!(message.contains("may have run"));
    }

    fn mirror_stream(session: &str, cols: u16, rows: u16) -> Stream {
        Stream {
            session: session.to_owned(),
            follower: TermFollower::new(1),
            term: Arc::new(Mutex::new(new_terminal(cols, rows))),
            mode: Arc::new(AtomicU32::new(0)),
            state: Arc::new(AtomicU8::new(RUNNING)),
            input_at: None,
        }
    }

    /// A key, a paste and a click ask for a copy; a focus report, motion and the wheel do not.
    #[test]
    fn only_a_key_a_paste_or_a_click_opens_the_copy_window() {
        assert!(asks_for_copy(&Input::Key(b"y".to_vec())));
        assert!(asks_for_copy(&Input::Paste("x".into())));
        assert!(!asks_for_copy(&Input::Focus(true)));
        assert!(asks_for_copy(&Input::Mouse(b"\x1b[<0;10;5M".to_vec())), "SGR press");
        assert!(asks_for_copy(&Input::Mouse(b"\x1b[<0;12;5m".to_vec())), "SGR release");
        assert!(!asks_for_copy(&Input::Mouse(b"\x1b[<35;10;5M".to_vec())), "SGR motion");
        assert!(!asks_for_copy(&Input::Mouse(b"\x1b[<64;10;5M".to_vec())), "SGR wheel");
        assert!(asks_for_copy(&Input::Mouse(b"\x1b[M ++".to_vec())), "X10 press");
        assert!(!asks_for_copy(&Input::Mouse(b"\x1b[MC++".to_vec())), "X10 motion");
        assert!(asks_for_copy(&Input::Mouse(b"odd".to_vec())), "an unread form counts");
    }

    /// A program that copies in a loop leaves one copy waiting, the newest, and one wake.
    #[test]
    fn only_the_newest_copy_waits_and_it_wakes_the_window_once() {
        let l = Latest::default();
        assert!(l.put_copy("a".into(), "1".into()));
        assert!(!l.put_copy("a".into(), "2".into()), "a wake is already in the queue");
        assert_eq!(l.take_copy(), Some(("a".into(), "2".into())));
        assert_eq!(l.take_copy(), None);
        assert!(l.put_copy("b".into(), "3".into()), "taken: the next copy wakes the window again");
    }

    /// Parked emulators count toward the cap (a resumed stream takes no attach to be checked at):
    /// an attach past it frees the oldest parked ones first, and is refused only when the live
    /// screens alone leave no room.
    #[test]
    fn parked_mirrors_count_and_the_oldest_go_first() {
        let (up, _rx) = mpsc::sync_channel(UP_QUEUE);
        let mut w = Worker::new(up, Arc::new(Latest::default()), Arc::new(Wake::default()));
        // Two hidden panes of 2000x1000 each: the whole cap.
        w.parked.push_back((1, mirror_stream("a", 2000, 1000)));
        w.parked.push_back((2, mirror_stream("b", 2000, 1000)));
        let (oldest_term, oldest_state) = (w.parked[0].1.term.clone(), w.parked[0].1.state.clone());
        w.streams.insert(3, mirror_stream("c", 80, 24));
        assert!(w.admit_attach(3, 2000, 1000), "room is made");
        assert_eq!(w.parked.len(), 1, "by dropping the oldest parked mirror");
        assert_eq!(w.parked[0].0, 2);
        let z = lock(&oldest_term).size();
        assert!(u32::from(z.cols) * u32::from(z.rows) <= 4, "its emulator is freed now: {}x{}", z.cols, z.rows);
        assert_eq!(oldest_state.load(Ordering::Acquire), ENDED, "and its pane attaches anew when shown");
        // The live one now holds 2000x1000: another of that size fits only without any parked.
        *lock(&w.streams[&3].term) = new_terminal(2000, 1000);
        w.streams.insert(4, mirror_stream("d", 80, 24));
        assert!(w.admit_attach(4, 2000, 1000));
        assert!(w.parked.is_empty());
        *lock(&w.streams[&4].term) = new_terminal(2000, 1000);
        w.streams.insert(5, mirror_stream("e", 80, 24));
        assert!(!w.admit_attach(5, 10, 10), "live screens are never dropped for a new one");
    }
}
