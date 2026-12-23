//! What the server shows one connected device: the snapshot and its deltas, and the terminal
//! streams (design sections 3 and 5).
//!
//! **Snapshot.** Right after `Welcome` the device gets the whole read model; a publisher thread
//! then looks at the engine's version every [`Knobs::snapshot_every`] and sends the delta since
//! the last version it sent, so a burst of changes coalesces into one delta and a slow link just
//! skips versions. A delta that is too big for one control message falls back to a full snapshot.
//!
//! **Terminal streams.** `TermSubscribe` starts one thread per stream. It reads the session's
//! output ring (`csm_engine::output_tap`) at its own pace, so nothing queues in this crate:
//!
//! - *Attach*: the grid as VT bytes (`csm_term::replay`) with the output offset it describes, then
//!   the live bytes from that offset. Used when the device has no usable resume point, when its
//!   offset has left the ring or is too far behind, and whenever the stream falls behind.
//! - *Resume*: when the device names the run (`instance`) and the offset it has, and the ring still
//!   holds everything after it (and every resize since), the stream just continues there.
//! - *Backpressure*: a stream that is more than [`Knobs::backlog`] bytes behind, or whose offset
//!   the ring evicted, sends a fresh attach instead of the bytes in between (state sync, as mosh
//!   does). Input, calls and replies are on the same link but are never queued behind terminal
//!   data: each is one message, written under the link's short writer lock.
//! - *Order*: only bytes the server's emulator has consumed are sent, and a resize is announced
//!   (`TermResized`) exactly at the offset it took effect, so the client's emulator is in lockstep.
//!
//! **Size.** One PTY has one size. The device that last typed, focused its pane or said it is the
//! `driver` decides it; a device that is not the driver only records what size it would like and
//! gets it when it becomes the driver. The office window does not fight back by being open, but a
//! click or a key in its pane takes the size back, until the device is used again.
//!
//! Input from a device goes to the session as typed input (`TerminalHandle::send_key`,
//! `send_mouse`, `paste`, `focus_changed`), so "the person answered" and bracketed paste keep
//! working. The writes run on a per-connection input thread (a child that does not read cannot stall
//! pings or Bye). It needs the Operator level; a Viewer only watches. Input is audited as byte counts
//! per session per minute, never content.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use csm_engine::input::AppAuthored;
use csm_engine::output_tap::Read;
use csm_engine::{AttachSnapshot, Engine, TerminalHandle};
use csm_peer_proto::Snapshot;
use csm_peer_proto::codec::{CodecError, Frame, Input};
use csm_peer_proto::delta::diff;
use csm_peer_proto::Event;
use csm_peer_proto::msg::{Level, Msg, TermClosedReason};
use serde_json::json;

use crate::audit::{Audit, clean};
use crate::link::{Link, LinkError, Outbox};

/// Which connection drives each session's size, and since which of the office's claims
/// ([`TerminalHandle::size_claims`]): once the office claims the size, the device has lost it.
pub(crate) type Drivers = Arc<Mutex<HashMap<String, (u64, u64)>>>;

/// Whether connection `conn` decides the size of `session` now.
fn drives(drivers: &Drivers, session: &str, conn: u64, handle: &TerminalHandle) -> bool {
    drivers.lock().unwrap_or_else(PoisonError::into_inner).get(session) == Some(&(conn, handle.size_claims()))
}

/// The numbers a server is tuned with.
#[derive(Debug, Clone)]
pub(crate) struct Knobs {
    /// Tests only (see [`ServerConfig::corrupt_next_delta`]).
    pub corrupt_next_delta: Arc<AtomicBool>,
    /// A stream this many bytes behind resyncs instead of catching up.
    pub backlog: usize,
    /// Scrollback lines an attach carries.
    pub history: usize,
    /// Streams one connection may have open.
    pub max_streams: usize,
    pub snapshot_every: Duration,
}

/// Whether the device is trusted, asked at each keystroke (so a change in the device list takes
/// effect at once, even on an open connection).
pub(crate) type TrustFn = Arc<dyn Fn() -> bool + Send + Sync>;

/// Whose connection this is.
pub(crate) struct Who {
    pub conn_id: u64,
    pub device_id: String,
    pub name: String,
    pub level: Level,
    pub trusted: TrustFn,
}

/// The most typed bytes held back for a session while the person is asked; what comes after is
/// dropped (the device is told it waits).
const HOLD_BYTES: usize = 4096;

/// Whether an untrusted device may type into one session on this connection (SEC-78).
enum Gate {
    /// The office is asked (one card). The first [`HOLD_BYTES`] of typing wait here, in order; the
    /// guard keeps the card up, and dropping it (the connection ended) takes the card down.
    Asking {
        held: Vec<Job>,
        bytes: usize,
        _guard: csm_engine::CallGuard,
    },
    Allowed,
    /// The person said no: input to this session stays blocked for this connection.
    Denied,
}

/// What the gate says about one input.
enum GateSays {
    Go,
    /// Held back or dropped; nothing to write now.
    Stop,
}

struct Stream {
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    session: String,
    handle: TerminalHandle,
    /// The size this device's pane would like (applied once it drives).
    want: Option<(u16, u16)>,
}

/// The one wire lane of a stream id. Every frame of a stream is sent while holding `send`, by the
/// thread that is still the current one, so a replaced thread can never interleave with its
/// successor: a whole attach is always followed by a whole attach.
struct Chan {
    send: Mutex<()>,
    /// A stream thread was started (subscribe or resync) and its attach or resume has not gone
    /// out yet. More resyncs meanwhile are dropped; more subscribes of the same session start no
    /// thread (SEC-83) and set `reattach` instead.
    pending: AtomicBool,
    /// A subscribe came while the start was in flight: the current thread sends one more whole
    /// attach, so the device ends on a screen that follows its last request.
    reattach: AtomicBool,
    /// Remote resizes of this stream, at most one per [`RESIZE_EVERY`] (SEC-84).
    resize: Mutex<ResizeGate>,
}

impl Chan {
    fn new() -> Chan {
        Chan { send: Mutex::new(()), pending: AtomicBool::new(false), reattach: AtomicBool::new(false), resize: Mutex::new(ResizeGate::default()) }
    }

    fn gate(&self) -> std::sync::MutexGuard<'_, ResizeGate> {
        self.resize.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The largest size a device may give a session (SEC-84): bigger than any real screen, far below
/// the wire's 2000x2000, so a device cannot make the office reflow a huge grid.
pub(crate) const REMOTE_MAX_COLS: u16 = 500;
pub(crate) const REMOTE_MAX_ROWS: u16 = 300;
/// A stream applies at most one remote resize this often; the latest one asked meanwhile waits
/// and is applied by the stream's own thread.
pub(crate) const RESIZE_EVERY: Duration = Duration::from_millis(100);

/// The size a device asked for, clamped to [`REMOTE_MAX_COLS`] x [`REMOTE_MAX_ROWS`].
pub(crate) fn clamp_remote_size(cols: u16, rows: u16) -> (u16, u16) {
    (cols.min(REMOTE_MAX_COLS), rows.min(REMOTE_MAX_ROWS))
}

/// Coalesces the remote resizes of one stream: one now, the latest of the rest after
/// [`RESIZE_EVERY`].
#[derive(Debug, Default)]
pub(crate) struct ResizeGate {
    last: Option<Instant>,
    waiting: Option<(u16, u16)>,
}

impl ResizeGate {
    /// The size to apply now, or `None` when one was applied less than [`RESIZE_EVERY`] ago (then
    /// this one waits, replacing any that waited).
    pub(crate) fn offer(&mut self, size: (u16, u16), now: Instant) -> Option<(u16, u16)> {
        if self.last.is_some_and(|t| now.saturating_duration_since(t) < RESIZE_EVERY) {
            self.waiting = Some(size);
            return None;
        }
        self.last = Some(now);
        self.waiting = None;
        Some(size)
    }

    /// The waiting size, once it is due.
    pub(crate) fn due(&mut self, now: Instant) -> Option<(u16, u16)> {
        if self.last.is_some_and(|t| now.saturating_duration_since(t) < RESIZE_EVERY) {
            return None;
        }
        let size = self.waiting.take()?;
        self.last = Some(now);
        Some(size)
    }
}

/// Subscribes one connection may send at once, and then per second (SEC-83). A real app
/// subscribes a pane at a time; a device that loops on subscribe is dropped past this.
const SUBSCRIBE_BURST: f64 = 16.0;
const SUBSCRIBES_PER_SEC: f64 = 4.0;

/// A token bucket.
#[derive(Debug)]
pub(crate) struct Bucket {
    tokens: f64,
    burst: f64,
    per_sec: f64,
    at: Instant,
}

impl Bucket {
    pub(crate) fn new(burst: f64, per_sec: f64, now: Instant) -> Bucket {
        Bucket { tokens: burst, burst, per_sec, at: now }
    }

    /// Takes one token if there is one.
    pub(crate) fn take(&mut self, now: Instant) -> bool {
        let dt = now.saturating_duration_since(self.at).as_secs_f64();
        self.at = self.at.max(now);
        self.tokens = (self.tokens + dt * self.per_sec).min(self.burst);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

/// Stream threads started in this process (diagnostics and tests: [`stream_threads_started`]).
static STREAM_THREADS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many terminal stream threads this process has started.
#[doc(hidden)]
pub fn stream_threads_started() -> usize {
    STREAM_THREADS.load(Ordering::Relaxed)
}

/// Whole attaches (screen and history) sent in this process (diagnostics and tests).
static ATTACHES_SENT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many whole terminal attaches this process has sent.
#[doc(hidden)]
pub fn attaches_sent() -> usize {
    ATTACHES_SENT.load(Ordering::Relaxed)
}

type Job = Box<dyn FnOnce() + Send>;
/// How many typed-input writes may wait for the writer thread before more are dropped.
const INPUT_QUEUE: usize = 512;

struct Meter {
    bytes: HashMap<String, u64>,
    since: Instant,
}

/// What a device sees of the host, for the life of one connection.
pub(crate) struct Serving {
    engine: Engine,
    link: Arc<Link>,
    out: Outbox,
    conn_id: u64,
    device_id: String,
    name: String,
    level: Level,
    trusted: TrustFn,
    /// Per session: whether this connection of an untrusted device may type into it.
    typing: Arc<Mutex<HashMap<String, Gate>>>,
    knobs: Knobs,
    drivers: Drivers,
    audit: Arc<Audit>,
    streams: Mutex<HashMap<u32, Stream>>,
    chans: Mutex<HashMap<u32, Arc<Chan>>>,
    /// Typed input is written by one thread, so a child that does not read cannot stall the
    /// connection's reader (pings, Bye).
    writer: Mutex<Option<std::sync::mpsc::SyncSender<Job>>>,
    stop: Arc<AtomicBool>,
    meter: Mutex<Meter>,
    /// Set by the device when a delta did not apply: the publisher sends the whole snapshot next.
    want_snapshot: Arc<AtomicBool>,
    /// Subscribes this connection may still send (SEC-83).
    subscribes: Mutex<Bucket>,
    /// The subscribe limit was logged for this connection.
    told_limit: AtomicBool,
}

/// How a stream begins.
enum Start {
    Attach,
    /// Continue at this offset, after the resize marks up to `seq`.
    Resume { offset: u64, seq: u64 },
}

impl Serving {
    pub(crate) fn new(engine: Engine, link: Arc<Link>, out: Outbox, who: Who, knobs: Knobs, drivers: Drivers, audit: Arc<Audit>) -> Arc<Self> {
        let (tx, rx) = std::sync::mpsc::sync_channel::<Job>(INPUT_QUEUE);
        // Room for a subscribe of every stream at once (a reconnect), then the steady rate.
        let burst = SUBSCRIBE_BURST.max(f64::from(u32::try_from(knobs.max_streams).unwrap_or(u32::MAX)));
        let spawned = std::thread::Builder::new().name("csm-peer-input".into()).spawn(move || {
            while let Ok(job) = rx.recv() {
                job();
            }
        });
        if let Err(e) = spawned {
            log::warn!("remote access: could not start the input writer: {e}");
        }
        Arc::new(Self {
            engine,
            link,
            out,
            conn_id: who.conn_id,
            device_id: who.device_id,
            name: who.name,
            level: who.level,
            trusted: who.trusted,
            typing: Arc::new(Mutex::new(HashMap::new())),
            knobs,
            drivers,
            audit,
            streams: Mutex::new(HashMap::new()),
            chans: Mutex::new(HashMap::new()),
            writer: Mutex::new(Some(tx)),
            stop: Arc::new(AtomicBool::new(false)),
            meter: Mutex::new(Meter { bytes: HashMap::new(), since: Instant::now() }),
            want_snapshot: Arc::new(AtomicBool::new(false)),
            subscribes: Mutex::new(Bucket::new(burst, SUBSCRIBES_PER_SEC, Instant::now())),
            told_limit: AtomicBool::new(false),
        })
    }

    /// Sends the whole snapshot and starts the publisher.
    pub(crate) fn start(&self) -> Result<(), LinkError> {
        let view = self.engine.view();
        let first = wire_of(&view);
        self.link.send_msg(Msg::Snapshot { snapshot: Box::new((*first).clone()) })?;
        let (engine, link, stop, every) = (self.engine.clone(), self.link.clone(), self.stop.clone(), self.knobs.snapshot_every);
        let audit = (self.audit.clone(), self.device_id.clone());
        let pokes = Pokes { want: self.want_snapshot.clone(), corrupt: self.knobs.corrupt_next_delta.clone() };
        std::thread::Builder::new()
            .name("csm-peer-snapshot".into())
            .spawn(move || publish_loop(&engine, &link, &stop, every, first, &audit, &pokes))
            .map(|_| ())
            .map_err(|e| LinkError::Io(e.to_string()))
    }

    /// The connection ended: stop every thread of it, give up the size, write the input counts.
    pub(crate) fn stop(&self) {
        self.stop.store(true, Ordering::Release);
        let streams: Vec<Stream> = self.lock_streams().drain().map(|(_, s)| s).collect();
        for s in &streams {
            s.stop.store(true, Ordering::Release);
        }
        self.drivers.lock().unwrap_or_else(PoisonError::into_inner).retain(|_, (c, _)| *c != self.conn_id);
        self.writer.lock().unwrap_or_else(PoisonError::into_inner).take();
        // Approvals last as long as the connection; a card still up for it is taken down.
        self.typing.lock().unwrap_or_else(PoisonError::into_inner).clear();
        self.flush_meter();
    }

    /// The wire lane of `stream` (shared by every thread that ever served that id).
    fn chan(&self, stream: u32) -> Arc<Chan> {
        let mut chans = self.chans.lock().unwrap_or_else(PoisonError::into_inner);
        if chans.len() >= self.knobs.max_streams.saturating_mul(2).max(16) {
            // Lanes nobody holds are not serving anything.
            chans.retain(|_, c| Arc::strong_count(c) > 1);
        }
        chans.entry(stream).or_insert_with(|| Arc::new(Chan::new())).clone()
    }

    /// Queues a write for the input thread; a full queue drops it (a child that reads nothing).
    fn write_later(&self, job: Job) {
        let tx = self.writer.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(tx) = tx
            && tx.try_send(job).is_err()
        {
            log::warn!("remote access: typed input dropped, the session is not reading");
        }
    }

    fn lock_streams(&self) -> std::sync::MutexGuard<'_, HashMap<u32, Stream>> {
        self.streams.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Handles the terminal messages of a device. Returns false for any other frame.
    pub(crate) fn on_frame(&self, frame: &Frame) -> bool {
        match frame {
            Frame::Control(Msg::TermSubscribe { stream, session, instance, from_offset }) => self.subscribe(*stream, session, instance.zip(*from_offset)),
            Frame::Control(Msg::TermUnsubscribe { stream }) => self.unsubscribe(*stream),
            Frame::Control(Msg::TermResync { stream }) => self.resync(*stream),
            Frame::Control(Msg::TermResize { stream, cols, rows, driver }) => self.resize(*stream, *cols, *rows, *driver),
            Frame::TermInput { stream, input } => self.input(*stream, input),
            Frame::Control(Msg::SnapshotRequest) => self.want_snapshot.store(true, Ordering::Release),
            _ => return false,
        }
        true
    }

    fn closed(&self, stream: u32, reason: TermClosedReason) {
        // Behind whatever the stream's current thread is sending, never in the middle of it.
        // The reader thread calls this, so it never waits for a lane a stalled socket holds, and
        // never writes to the socket itself: the message goes through the connection's outbox.
        let chan = self.chan(stream);
        let _lane = chan.send.try_lock().ok();
        self.out.send(Msg::TermClosed { stream, reason });
    }

    fn subscribe(&self, stream: u32, session: &str, resume: Option<(u64, u64)>) {
        // A device that loops on subscribe is dropped past the rate (SEC-83). Silently: a real
        // app never gets here, and an answer would be one more message to a device not reading.
        if !self.subscribes.lock().unwrap_or_else(PoisonError::into_inner).take(Instant::now()) {
            if !self.told_limit.swap(true, Ordering::AcqRel) {
                log::warn!("remote access: device {} subscribes too often; extra subscribes are dropped", clean(&self.device_id));
            }
            return;
        }
        // The same session's thread has not sent its start yet: no second thread (each would
        // serialise the screen under the terminal lock). It sends one more attach instead.
        let in_flight = {
            let streams = self.lock_streams();
            streams.get(&stream).is_some_and(|s| s.session == session && !s.done.load(Ordering::Acquire))
        };
        if in_flight {
            let chan = self.chan(stream);
            if chan.pending.load(Ordering::Acquire) {
                chan.reattach.store(true, Ordering::Release);
                return;
            }
        }
        let Some(handle) = self.engine.terminal(session) else {
            let known = self.engine.view().session(session).is_some();
            self.closed(stream, if known { TermClosedReason::NotRunning } else { TermClosedReason::UnknownSession });
            return;
        };
        {
            let mut streams = self.lock_streams();
            streams.retain(|_, s| !s.done.load(Ordering::Acquire));
            if !streams.contains_key(&stream) && streams.len() >= self.knobs.max_streams {
                drop(streams);
                self.closed(stream, TermClosedReason::Forbidden);
                return;
            }
        }
        let start = match resume {
            Some((instance, offset)) if handle.can_resume(instance, offset) && handle.processed_offset().saturating_sub(offset) <= self.knobs.backlog as u64 => {
                Start::Resume { offset, seq: handle.resizes_for_resume(offset) }
            }
            _ => Start::Attach,
        };
        // Watching a terminal is reading its content: logged (repeats counted, so a screen that
        // resumes after every Wi-Fi flap is a line and a count).
        self.audit.record_coalesced(
            "term_subscribe",
            &format!("term_subscribe|{}|{session}", self.device_id),
            json!({"device_id": self.device_id, "session": clean(session), "resume": resume.is_some()}),
        );
        self.begin(stream, session, handle, start);
    }

    /// Starts (or replaces) the thread of `stream`.
    fn begin(&self, stream: u32, session: &str, handle: TerminalHandle, start: Start) {
        let (stop, done) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let old = {
            let mut streams = self.lock_streams();
            let want = streams.get(&stream).filter(|s| s.session == session).and_then(|s| s.want);
            streams.insert(stream, Stream { stop: stop.clone(), done: done.clone(), session: session.to_owned(), handle: handle.clone(), want })
        };
        if let Some(old) = old {
            old.stop.store(true, Ordering::Release);
        }
        let chan = self.chan(stream);
        // In flight until the new thread's attach or resume has gone out (it clears this).
        chan.pending.store(true, Ordering::Release);
        chan.reattach.store(false, Ordering::Release);
        let run = Run {
            engine: self.engine.clone(),
            link: self.link.clone(),
            stream,
            session: session.to_owned(),
            handle,
            knobs: self.knobs.clone(),
            stop,
            conn_stop: self.stop.clone(),
            chan,
            drivers: self.drivers.clone(),
            conn_id: self.conn_id,
        };
        STREAM_THREADS.fetch_add(1, Ordering::Relaxed);
        let spawned = std::thread::Builder::new().name("csm-peer-stream".into()).spawn(move || {
            run.go(start);
            done.store(true, Ordering::Release);
        });
        if let Err(e) = spawned {
            log::warn!("remote access: could not start a terminal stream: {e}");
            self.lock_streams().remove(&stream);
            self.chan(stream).pending.store(false, Ordering::Release);
            self.closed(stream, TermClosedReason::Forbidden);
        }
    }

    fn unsubscribe(&self, stream: u32) {
        let gone = self.lock_streams().remove(&stream);
        if let Some(s) = gone {
            s.stop.store(true, Ordering::Release);
            // Not driving a session nobody of this device shows any more.
            let still_shown = self.lock_streams().values().any(|o| o.session == s.session);
            if !still_shown {
                let mut d = self.drivers.lock().unwrap_or_else(PoisonError::into_inner);
                if d.get(&s.session).is_some_and(|(c, _)| *c == self.conn_id) {
                    d.remove(&s.session);
                }
            }
        }
        self.closed(stream, TermClosedReason::Unsubscribed);
    }

    fn resync(&self, stream: u32) {
        let found = self.lock_streams().get(&stream).map(|s| (s.session.clone(), s.handle.clone()));
        if let Some((session, handle)) = found {
            // One attach in flight per stream: more asks meanwhile change nothing.
            if self.chan(stream).pending.swap(true, Ordering::AcqRel) {
                return;
            }
            self.begin(stream, &session, handle, Start::Attach);
        }
    }

    fn operator(&self) -> bool {
        self.level.allows(Level::Operator)
    }

    /// Makes this device the one whose size the PTY follows, and applies the size its pane wants.
    fn drive(&self, stream: u32) {
        let found = self.lock_streams().get(&stream).map(|s| (s.session.clone(), s.handle.clone(), s.want));
        let Some((session, handle, want)) = found else { return };
        self.drivers.lock().unwrap_or_else(PoisonError::into_inner).insert(session, (self.conn_id, handle.size_claims()));
        // The office may have resized it since this device last drove.
        if let Some(size) = want
            && size != handle.cells()
        {
            self.apply_resize(stream, &handle, size);
        }
    }

    /// Applies a size this device asked for, clamped, at most once per [`RESIZE_EVERY`] per
    /// stream (SEC-84). One asked sooner waits, the latest winning, and the stream's thread
    /// applies it: the link's reader never waits or reflows a grid twice in a row for a device.
    fn apply_resize(&self, stream: u32, handle: &TerminalHandle, size: (u16, u16)) {
        let ready = self.chan(stream).gate().offer(size, Instant::now());
        if let Some((cols, rows)) = ready {
            handle.resize_cells(cols, rows);
        }
    }

    fn resize(&self, stream: u32, cols: u16, rows: u16, driver: bool) {
        if !self.operator() {
            return;
        }
        let (cols, rows) = clamp_remote_size(cols, rows);
        let found = {
            let mut streams = self.lock_streams();
            streams.get_mut(&stream).map(|s| {
                s.want = Some((cols, rows));
                (s.session.clone(), s.handle.clone())
            })
        };
        let Some((session, handle)) = found else { return };
        if driver {
            self.drivers.lock().unwrap_or_else(PoisonError::into_inner).insert(session.clone(), (self.conn_id, handle.size_claims()));
        }
        if drives(&self.drivers, &session, self.conn_id, &handle) {
            self.apply_resize(stream, &handle, (cols, rows));
        }
    }

    fn input(&self, stream: u32, input: &Input) {
        if !self.operator() {
            return;
        }
        let found = self.lock_streams().get(&stream).map(|s| (s.session.clone(), s.handle.clone()));
        let Some((session, handle)) = found else { return };
        // A focus report is not typing; everything else from an untrusted device waits for the
        // person at the office, once per session per connection (SEC-78).
        if !matches!(input, Input::Focus(_)) && !(self.trusted)() && matches!(self.gate(&session, &handle, input), GateSays::Stop) {
            return;
        }
        let n = match input {
            Input::Key(b) => {
                self.drive(stream);
                let b = b.clone();
                let n = b.len();
                self.write_later(Box::new(move || handle.send_key(AppAuthored(b))));
                n
            }
            Input::Mouse(b) => {
                let b = b.clone();
                let n = b.len();
                self.write_later(Box::new(move || handle.send_mouse(AppAuthored(b))));
                n
            }
            Input::Focus(f) => {
                if *f {
                    self.drive(stream);
                }
                let f = *f;
                self.write_later(Box::new(move || handle.focus_changed(f)));
                0
            }
            Input::Paste(t) => {
                self.drive(stream);
                // Untrusted text: the terminal handle brackets it when the program asked for that.
                let t = t.clone();
                let n = t.len();
                self.write_later(Box::new(move || handle.paste(&t)));
                n
            }
        };
        if n > 0 {
            self.note_input(&session, n);
        }
    }

    /// The gate of an untrusted device's input into `session`. The first key or paste raises one
    /// card on the office (`peer_input_request`, through the engine's consent rules); while it is
    /// up the first [`HOLD_BYTES`] wait and the rest is dropped; a mouse report never asks and is
    /// dropped until typing is allowed. "No" blocks the session for this connection.
    fn gate(&self, session: &str, handle: &TerminalHandle, input: &Input) -> GateSays {
        let mut typing = self.typing.lock().unwrap_or_else(PoisonError::into_inner);
        match typing.get_mut(session) {
            Some(Gate::Allowed) => GateSays::Go,
            Some(Gate::Denied) => GateSays::Stop,
            Some(Gate::Asking { held, bytes, .. }) => {
                if let Some((job, n)) = held_job(handle, input)
                    && bytes.saturating_add(n) <= HOLD_BYTES
                {
                    held.push(job);
                    *bytes += n;
                }
                GateSays::Stop
            }
            None => {
                let Some((job, n)) = held_job(handle, input) else { return GateSays::Stop };
                let caller = csm_engine::Caller::Peer { device_id: self.device_id.clone(), name: self.name.clone(), level: self.level };
                let (rx, guard) = self.engine.submit_watched(caller, csm_engine::PEER_INPUT_REQUEST, json!({"session_id": session}));
                let held = if n <= HOLD_BYTES { vec![job] } else { Vec::new() };
                typing.insert(session.to_owned(), Gate::Asking { held, bytes: n.min(HOLD_BYTES), _guard: guard });
                drop(typing);
                let shown = self.engine.view().session(session).map_or_else(|| session.to_owned(), |s| clean(&s.name));
                self.toast(format!("Waiting for the office to allow typing into {shown}."));
                self.audit.record("input_asked", json!({"device_id": self.device_id, "session": clean(session)}));
                let (typing, out, writer, sid) =
                    (self.typing.clone(), self.out.clone(), self.writer.lock().unwrap_or_else(PoisonError::into_inner).clone(), session.to_owned());
                let spawned = std::thread::Builder::new().name("csm-peer-ask-input".into()).spawn(move || {
                    let reply = rx.recv().unwrap_or_else(|_| Err(csm_engine::ToolError::Failed("the engine stopped".into())));
                    answered(&typing, &out, writer.as_ref(), &sid, &shown, reply);
                });
                if let Err(e) = spawned {
                    log::warn!("remote access: could not ask about typing: {e}");
                    self.typing.lock().unwrap_or_else(PoisonError::into_inner).remove(session);
                }
                GateSays::Stop
            }
        }
    }

    /// A toast for the device. Its text stays English (there is no table on that side), so it
    /// carries no key.
    fn toast(&self, message: String) {
        self.out.send(Msg::Event { event: Some(Event::Toast { message, msg: None }) });
    }

    fn note_input(&self, session: &str, n: usize) {
        let due = {
            let mut m = self.meter.lock().unwrap_or_else(PoisonError::into_inner);
            let slot = m.bytes.entry(session.to_owned()).or_insert(0);
            *slot = slot.saturating_add(n as u64);
            m.since.elapsed() >= Duration::from_secs(60)
        };
        if due {
            self.flush_meter();
        }
    }

    fn flush_meter(&self) {
        let taken = {
            let mut m = self.meter.lock().unwrap_or_else(PoisonError::into_inner);
            m.since = Instant::now();
            std::mem::take(&mut m.bytes)
        };
        for (session, bytes) in taken {
            self.audit.record("input", json!({"device_id": self.device_id, "session": clean(&session), "bytes": bytes}));
        }
    }
}

// ---- typing from an untrusted device (SEC-78) ---------------------------------------------------

/// A key or a paste as a write to hold until typing is allowed, and its size. `None` for what is
/// not held: a mouse report (dropped until allowed) and a focus report (never gated).
fn held_job(handle: &TerminalHandle, input: &Input) -> Option<(Job, usize)> {
    match input {
        Input::Key(b) => {
            let (h, b) = (handle.clone(), b.clone());
            let n = b.len();
            Some((Box::new(move || h.send_key(AppAuthored(b))), n))
        }
        Input::Paste(t) => {
            let (h, t) = (handle.clone(), t.clone());
            let n = t.len();
            Some((Box::new(move || h.paste(&t)), n))
        }
        Input::Mouse(_) | Input::Focus(_) => None,
    }
}

/// The person answered the card (or it timed out, or the connection ended): allow and write the
/// held typing in order, block the session for this connection, or forget the question so the
/// next keystroke asks again. The device is told which, as a toast.
fn answered(
    typing: &Mutex<HashMap<String, Gate>>,
    out: &Outbox,
    writer: Option<&std::sync::mpsc::SyncSender<Job>>,
    session: &str,
    shown: &str,
    reply: csm_engine::Reply,
) {
    let mut map = typing.lock().unwrap_or_else(PoisonError::into_inner);
    // The connection ended (the map was cleared): nothing is written and nobody is told.
    if !matches!(map.get(session), Some(Gate::Asking { .. })) {
        return;
    }
    let message = match reply {
        Ok(_) => {
            // Queued while the map is locked, so typing that arrives now comes after it.
            if let Some(Gate::Asking { held, .. }) = map.insert(session.to_owned(), Gate::Allowed)
                && let Some(tx) = writer
            {
                for job in held {
                    if tx.try_send(job).is_err() {
                        log::warn!("remote access: held typing dropped, the session is not reading");
                    }
                }
            }
            format!("The office allowed typing into {shown}.")
        }
        Err(csm_engine::ToolError::Declined(_)) => {
            map.insert(session.to_owned(), Gate::Denied);
            format!("The office did not allow typing into {shown}. Connect again to ask again.")
        }
        Err(e) => {
            map.remove(session);
            format!("Typing into {shown} is not allowed yet ({e}). Type again to ask again.")
        }
    };
    drop(map);
    out.send(Msg::Event { event: Some(Event::Toast { message, msg: None }) });
}

// ---- the snapshot publisher ------------------------------------------------------------------

/// What the device can ask of the publisher, beside the usual deltas.
pub(crate) struct Pokes {
    /// The device could not follow a delta: send the whole snapshot now.
    pub want: Arc<AtomicBool>,
    /// Tests only: the next delta goes out with a base the device does not have.
    pub corrupt: Arc<AtomicBool>,
}

/// The wire form of the engine's view, and the newest delta between two of them, shared by every
/// device's publisher: one conversion per engine version and one diff per step, however many
/// devices follow it. Keyed by identity (the same `Arc`), so another engine in the process (tests)
/// only replaces what is cached.
struct WireCache {
    view: Option<Arc<csm_engine::Snapshot>>,
    wire: Option<Arc<Snapshot>>,
    delta: Option<(Arc<Snapshot>, Arc<Snapshot>, csm_peer_proto::delta::Delta)>,
}

static WIRE: Mutex<WireCache> = Mutex::new(WireCache { view: None, wire: None, delta: None });

/// Engine views converted to the wire form in this process (tests).
static WIRE_BUILDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many engine views this process has converted to the wire form.
#[doc(hidden)]
pub fn wire_builds() -> usize {
    WIRE_BUILDS.load(Ordering::Relaxed)
}

/// The wire snapshot of `view`, converted once whoever asks.
fn wire_of(view: &Arc<csm_engine::Snapshot>) -> Arc<Snapshot> {
    let mut c = WIRE.lock().unwrap_or_else(PoisonError::into_inner);
    if let (Some(v), Some(w)) = (&c.view, &c.wire)
        && Arc::ptr_eq(v, view)
    {
        return w.clone();
    }
    let w = Arc::new(Snapshot::from(&**view));
    WIRE_BUILDS.fetch_add(1, Ordering::Relaxed);
    c.view = Some(view.clone());
    c.wire = Some(w.clone());
    w
}

/// The delta from `last` to `next`, computed once for every device at the same step.
fn delta_of(last: &Arc<Snapshot>, next: &Arc<Snapshot>) -> csm_peer_proto::delta::Delta {
    let mut c = WIRE.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((a, b, d)) = &c.delta
        && Arc::ptr_eq(a, last)
        && Arc::ptr_eq(b, next)
    {
        return d.clone();
    }
    let d = diff(last, next);
    c.delta = Some((last.clone(), next.clone(), d.clone()));
    d
}

/// The view has not changed for this long: the publisher waits for engine events.
const PUBLISH_IDLE_AFTER: Duration = Duration::from_secs(2);
/// The longest an idle publisher waits without an event before it looks at the view again.
const PUBLISH_IDLE_EVERY: Duration = Duration::from_millis(250);
/// Publisher passes in this process (tests).
static PUBLISH_PASSES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many times this process's snapshot publishers have looked at the view.
#[doc(hidden)]
pub fn publish_passes() -> usize {
    PUBLISH_PASSES.load(Ordering::Relaxed)
}

fn publish_loop(
    engine: &Engine,
    link: &Link,
    stop: &AtomicBool,
    every: Duration,
    mut last: Arc<Snapshot>,
    who: &(Arc<Audit>, String),
    pokes: &Pokes,
) {
    let mut told = false;
    // While the view keeps changing the publisher looks every `every`; once it has been still for
    // PUBLISH_IDLE_AFTER it waits for an engine event (a session, layout or inbox change), or
    // PUBLISH_IDLE_EVERY at most, and is back at full pace from the first event.
    let events = engine.subscribe();
    let (mut seen, mut changed_at) = (last.version, Instant::now());
    loop {
        if changed_at.elapsed() < PUBLISH_IDLE_AFTER {
            std::thread::sleep(every);
        } else {
            match events.recv_timeout(PUBLISH_IDLE_EVERY) {
                Ok(_) => changed_at = Instant::now(),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => std::thread::sleep(every),
            }
        }
        while events.try_recv().is_ok() {}
        PUBLISH_PASSES.fetch_add(1, Ordering::Relaxed);
        if stop.load(Ordering::Acquire) || link.is_closed() {
            return;
        }
        let asked = pokes.want.swap(false, Ordering::AcqRel);
        let view = engine.view();
        if view.version != seen {
            seen = view.version;
            changed_at = Instant::now();
        }
        if !asked && view.version == last.version {
            continue;
        }
        let next = wire_of(&view);
        let sent = if asked {
            link.send_msg(Msg::Snapshot { snapshot: Box::new((*next).clone()) })
        } else {
            let mut delta = delta_of(&last, &next);
            if delta.ops.is_empty() {
                // Nothing the wire carries changed: the device stays at the old version, and the next
                // delta starts there.
                continue;
            }
            if pokes.corrupt.swap(false, Ordering::AcqRel) {
                delta.from = delta.from.wrapping_add(7);
            }
            match link.send_msg(Msg::Delta { delta }) {
                Err(LinkError::Codec(CodecError::TooLarge)) => link.send_msg(Msg::Snapshot { snapshot: Box::new((*next).clone()) }),
                other => other,
            }
        };
        match sent {
            Ok(()) => {
                last = next;
                told = false;
            }
            Err(LinkError::Codec(_)) => {
                // Too large even whole: this version is skipped, and the device is told once that
                // its view is stale instead of silently staying behind.
                if !told {
                    told = true;
                    log::warn!("remote access: the host state is too large to send to a device");
                    who.0.record("snapshot_too_large", json!({"device_id": who.1, "version": next.version}));
                    let message = "The host's state is too large to send; this view is out of date.".to_owned();
                    let _ = link.send_msg(Msg::Event { event: Some(Event::Toast { message, msg: None }) });
                }
            }
            Err(_) => return,
        }
    }
}

// ---- one terminal stream ---------------------------------------------------------------------

struct Run {
    engine: Engine,
    link: Arc<Link>,
    stream: u32,
    session: String,
    handle: TerminalHandle,
    knobs: Knobs,
    stop: Arc<AtomicBool>,
    conn_stop: Arc<AtomicBool>,
    chan: Arc<Chan>,
    /// To apply a waiting resize only while this connection still drives the session.
    drivers: Drivers,
    conn_id: u64,
}

/// How long an idle stream waits for a nudge before it looks at its clocks.
const IDLE_WAIT: Duration = Duration::from_millis(25);
/// How often a stream checks that its session still runs.
const ALIVE_EVERY: Duration = Duration::from_millis(100);

impl Run {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Acquire) || self.conn_stop.load(Ordering::Acquire) || self.link.is_closed()
    }

    /// Runs `f` on the wire only while this is still the stream's current thread, and alone on
    /// the stream's lane. `None` means this thread was replaced or unsubscribed: send nothing.
    fn on_lane<R>(&self, f: impl FnOnce() -> R) -> Option<R> {
        let _lane = self.chan.send.lock().unwrap_or_else(PoisonError::into_inner);
        if self.stop.load(Ordering::Acquire) {
            return None;
        }
        Some(f())
    }

    fn closed(&self, reason: TermClosedReason) {
        let _ = self.on_lane(|| self.link.send_msg(Msg::TermClosed { stream: self.stream, reason }));
    }

    fn go(&self, start: Start) {
        let instance = self.handle.instance();
        let (mut sub, mut seen_seq) = match start {
            Start::Resume { offset, seq } => {
                let sub = self.handle.subscribe_output(Some(offset));
                self.started();
                (sub, seq)
            }
            Start::Attach => match self.attach(instance) {
                Some(s) => s,
                None => return,
            },
        };
        let mut checked = Instant::now();
        loop {
            if self.stopped() {
                return;
            }
            self.apply_due_resize();
            // A subscribe came while the start was in flight (SEC-83): one more whole attach.
            if self.chan.reattach.swap(false, Ordering::AcqRel) {
                self.chan.pending.store(true, Ordering::Release);
                match self.attach(instance) {
                    Some(s) => {
                        (sub, seen_seq) = s;
                        continue;
                    }
                    None => return,
                }
            }
            if checked.elapsed() >= ALIVE_EVERY {
                checked = Instant::now();
                if let Some(reason) = self.gone(instance) {
                    self.closed(reason);
                    return;
                }
            }
            // Only what the emulator has consumed: read it first, then the marks, so a resize that
            // lands in between has an offset at or after the end of what is sent.
            let processed = self.handle.processed_offset();
            let pos = sub.offset();
            // Too far behind: state sync beats a backlog. (Measured against what can be sent: bytes
            // the emulator has not consumed yet are not a backlog, and right after an attach `pos`
            // is the consumed offset, so a fresh attach never triggers another.)
            if processed.saturating_sub(pos) > self.knobs.backlog as u64 {
                match self.attach(instance) {
                    Some(s) => {
                        (sub, seen_seq) = s;
                        continue;
                    }
                    None => return,
                }
            }
            let mut limit = processed.saturating_sub(pos);
            for m in self.handle.resizes_after(seen_seq) {
                if m.offset <= pos {
                    let msg = Msg::TermResized { stream: self.stream, offset: pos, cols: m.cols, rows: m.rows };
                    if !matches!(self.on_lane(|| self.link.send_msg(msg)), Some(Ok(()))) {
                        return;
                    }
                    seen_seq = m.seq;
                } else {
                    limit = limit.min(m.offset - pos);
                    break;
                }
            }
            let max = usize::try_from(limit).unwrap_or(usize::MAX);
            if max == 0 {
                // Nothing consumed by the emulator yet: the session nudges the subscription each
                // time the emulator's offset moves, so wait for that rather than spin.
                sub.wait(IDLE_WAIT);
                continue;
            }
            match sub.read(max) {
                Read::Bytes { from, data } => {
                    if data.is_empty() {
                        sub.wait(IDLE_WAIT);
                        continue;
                    }
                    let sent = self.on_lane(|| Frame::term_data(self.stream, instance, from, &data).iter().try_for_each(|f| self.link.send_frame(f)));
                    if !matches!(sent, Some(Ok(()))) {
                        return;
                    }
                }
                Read::Resync { .. } => match self.attach(instance) {
                    Some(s) => (sub, seen_seq) = s,
                    None => return,
                },
            }
        }
    }

    /// Sends a fresh attach and returns the subscription that continues it, with the resize
    /// sequence the attach already includes. `None` ends the stream.
    fn attach(&self, instance: u64) -> Option<(csm_engine::output_tap::Subscription, u64)> {
        if let Some(reason) = self.gone(instance) {
            self.closed(reason);
            return None;
        }
        // The whole attach goes out under the lane, snapshot taken inside it: a thread that was
        // replaced meanwhile finishes nothing half-way, and its successor's attach follows whole.
        let sent = self.on_lane(|| {
            let a: AttachSnapshot = self.handle.attach_snapshot(self.knobs.history);
            ATTACHES_SENT.fetch_add(1, Ordering::Relaxed);
            let sub = self.handle.subscribe_output(Some(a.offset));
            for f in Frame::attach(self.stream, a.instance, a.cols, a.rows, a.offset, &a.vt) {
                if self.link.send_frame(&f).is_err() {
                    if !self.link.is_closed() {
                        let _ = self.link.send_msg(Msg::TermClosed { stream: self.stream, reason: TermClosedReason::Forbidden });
                    }
                    return None;
                }
            }
            Some((sub, a.resize_seq))
        });
        self.started();
        sent.flatten()
    }

    /// This thread's attach or resume has gone out: the lane takes new starts again. A thread
    /// that was replaced leaves the flag to its successor.
    fn started(&self) {
        if !self.stop.load(Ordering::Acquire) {
            self.chan.pending.store(false, Ordering::Release);
        }
    }

    /// Applies the resize that waited for [`RESIZE_EVERY`], if this connection still drives.
    fn apply_due_resize(&self) {
        let due = self.chan.gate().due(Instant::now());
        if let Some((cols, rows)) = due
            && drives(&self.drivers, &self.session, self.conn_id, &self.handle)
        {
            self.handle.resize_cells(cols, rows);
        }
    }

    /// Why this stream must end, if it must: the session was removed, or restarted (a new run
    /// has another instance and the device attaches again).
    fn gone(&self, instance: u64) -> Option<TermClosedReason> {
        if self.handle.is_closed() {
            return Some(TermClosedReason::SessionGone);
        }
        match self.engine.terminal(&self.session) {
            Some(h) if h.instance() == instance => None,
            Some(_) => Some(TermClosedReason::NotRunning),
            None if self.engine.view().session(&self.session).is_some() => Some(TermClosedReason::NotRunning),
            None => Some(TermClosedReason::SessionGone),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_remote_size_is_clamped() {
        assert_eq!(clamp_remote_size(2000, 2000), (REMOTE_MAX_COLS, REMOTE_MAX_ROWS));
        assert_eq!(clamp_remote_size(120, 40), (120, 40));
    }

    #[test]
    fn resizes_coalesce_to_one_per_interval_and_the_latest_wins() {
        let t0 = Instant::now();
        let mut g = ResizeGate::default();
        assert_eq!(g.offer((80, 24), t0), Some((80, 24)));
        // Sooner than the interval: they wait, the latest replacing the others.
        assert_eq!(g.offer((100, 30), t0 + Duration::from_millis(10)), None);
        assert_eq!(g.offer((90, 20), t0 + Duration::from_millis(20)), None);
        assert_eq!(g.due(t0 + Duration::from_millis(50)), None, "not due yet");
        assert_eq!(g.due(t0 + RESIZE_EVERY), Some((90, 20)));
        assert_eq!(g.due(t0 + RESIZE_EVERY * 3), None, "applied once");
        // After a quiet interval one goes through at once again.
        assert_eq!(g.offer((70, 20), t0 + RESIZE_EVERY * 3), Some((70, 20)));
    }

    #[test]
    fn the_subscribe_bucket_allows_a_burst_then_the_rate() {
        let t0 = Instant::now();
        let mut b = Bucket::new(16.0, 4.0, t0);
        assert_eq!((0..100).filter(|_| b.take(t0)).count(), 16);
        assert!(!b.take(t0 + Duration::from_millis(100)), "less than a token back");
        assert!(b.take(t0 + Duration::from_millis(260)));
        // A long pause refills only up to the burst.
        let later = t0 + Duration::from_secs(60);
        assert_eq!((0..100).filter(|_| b.take(later)).count(), 16);
    }
}
