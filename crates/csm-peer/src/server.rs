//! The peer server: the listener, the pairing slot, the connections, and the engine's
//! [`PeerHost`] over all of it.
//!
//! **Off until the person turns it on.** [`PeerServer::new`] touches no disk and no network. The
//! listener starts in `enable` (the engine allows that for `Caller::Ui` only) and in [`resume`]
//! (which only replays a choice `enable` saved). It binds the one address the person chose, never
//! `0.0.0.0` or `::` unless they said "all interfaces". `disable` closes the listener and every
//! connection before it returns.
//!
//! **Silence for strangers.** A connection begins with a selector frame. A pairing selector with no
//! open slot, a wrong id, an exhausted slot, a session handshake from a key that is not on the
//! device list, garbage: all end in a closed socket with nothing written, so a scan learns nothing
//! about which of these it hit.
//!
//! **Pairing** (design 4.1): `pair_start` opens a slot (random id and key, ten minutes, one use) and
//! returns the link. The other CSM connects with the `IKpsk2` handshake; the slot is consumed when
//! its first transport message decrypts (the key is only proven then). Both sides compute the
//! four-digit check code from the handshake hash. The device is added only when the person answers
//! Allow with that code (`pair_answer`), never by the handshake alone.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use csm_engine::{
    AuditEvent, Caller, DeviceInfo, EnableRequest, Engine, PairAnswer, PairingStarted, PeerHost, PeerStatus, PendingPair, Revoke, ToolError,
};
use csm_peer_proto::addr::{PeerAddr, check_bind};
use csm_peer_proto::codec::{CodecError, Frame};
use csm_peer_proto::ids::{PAIRING_ID_LEN, PSK_LEN};
use csm_peer_proto::msg::{
    ByeReason, ConsentOutcome, ErrorKind, Level, Msg, Outcome, PROTOCOL_VERSION, UploadKind, UploadRefused, check_term_versions, valid_name,
};
use csm_peer_proto::noise::{Route, check_code, route};
use csm_peer_proto::pairing::{DenyReason, PairMsg, PeerOffer, SLOT_SECS};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::audit::{Audit, clean};
use crate::devices::{Device, DeviceStore, level_name};
use crate::fsperm;
use crate::identity::Identity;
use crate::link::{Established, Io, Link, LinkError, OUTBOX_LEN, Outbox, Reader, respond};
use crate::relay_pump::{AllowList, HostRoute, HostStatus, OnChannel, RelayHost};
use crate::serve::{Drivers, Knobs, Serving, Who};
use crate::transport::Stream;
use crate::uploads::{self, Plan, UploadHub};
use crate::{TERM_VERSION, unix_secs};
use csm_engine::{RelayInfo, RelaySetRequest};
use csm_peer_proto::pairing::RelayRoute;
use csm_remote_proto::ids::{b64_decode_fixed, b64_encode};
use csm_remote_proto::relay::HostToRelay;

/// Knobs a test turns (short lifetimes); the defaults are the design's.
#[derive(Debug, Clone)]
pub struct ServerConfig {
    /// What the client shows as the host's name.
    pub host_name: String,
    pub app_version: String,
    pub term_version: String,
    /// How long a pairing offer lives (design: 10 minutes).
    pub pair_ttl: Duration,
    /// How long a device that asked to pair waits for Allow or Deny.
    pub pending_ttl: Duration,
    /// Time a new connection has to finish its handshake and first message.
    pub handshake_timeout: Duration,
    /// Direct connections that have not finished authenticating at once. When the pool is full the
    /// oldest is closed to make room, so a slow or silent one cannot hold the others out.
    pub max_unauthenticated: usize,
    /// The same for connections that come through the relay (a separate pool: neither can use up
    /// the other's room).
    pub max_unauthenticated_relay: usize,
    /// Unauthenticated direct connections from one address at once; more from it are dropped.
    pub max_unauthenticated_per_ip: usize,
    /// Time a new connection has to send its first frame (the selector), shorter than the
    /// handshake time: a real client sends it at once.
    pub first_frame_timeout: Duration,
    /// Tool calls from devices running at once.
    pub max_in_flight_calls: usize,
    pub ping_every: Duration,
    pub dead_after: Duration,
    /// A terminal stream this many bytes behind sends a fresh screen instead of the backlog.
    pub stream_backlog_bytes: usize,
    /// Scrollback lines an attach carries (the screen always comes whole).
    pub attach_history_lines: usize,
    /// Terminal streams one device may have open.
    pub max_streams: usize,
    /// How often the snapshot publisher looks for a new version.
    pub snapshot_every: Duration,
    /// Tests only: the next delta any device is sent has a base that device does not have, which
    /// makes it ask for the whole snapshot. Nothing else sets it.
    #[cfg(any(test, feature = "test-knobs"))]
    pub corrupt_next_delta: Arc<AtomicBool>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        let host = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).unwrap_or_default();
        let host = host.trim().to_owned();
        Self {
            host_name: if valid_name(&host) { host } else { "CodeShellManager".to_owned() },
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            term_version: TERM_VERSION.to_owned(),
            pair_ttl: Duration::from_secs(u64::from(SLOT_SECS)),
            pending_ttl: Duration::from_secs(120),
            handshake_timeout: Duration::from_secs(10),
            max_unauthenticated: 8,
            max_unauthenticated_relay: 8,
            max_unauthenticated_per_ip: 4,
            first_frame_timeout: Duration::from_secs(3),
            max_in_flight_calls: 16,
            ping_every: Duration::from_secs(15),
            dead_after: Duration::from_secs(45),
            stream_backlog_bytes: 256 * 1024,
            attach_history_lines: 1000,
            max_streams: 16,
            snapshot_every: Duration::from_millis(50),
            #[cfg(any(test, feature = "test-knobs"))]
            corrupt_next_delta: Arc::new(AtomicBool::new(false)),
        }
    }
}

/// The choice `peer_server_enable` saved (`server.json`), replayed by [`PeerServer::resume`].
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Choice {
    v: u8,
    enabled: bool,
    address: String,
    port: u16,
    all_interfaces: bool,
    /// A keyed hash of the fields above, made with a key in the keychain: the app that wrote the
    /// choice can tell it was not edited since. Absent when no keychain was wired (or on a file
    /// from an older build).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mac: Option<String>,
}

const MAC_KEY: &str = "state.mac-key";

fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    use csm_remote_proto::ids::sha256;
    let mut block = [0u8; 64];
    for (d, s) in block.iter_mut().zip(key) {
        *d = *s;
    }
    let mut inner: Vec<u8> = block.iter().map(|b| b ^ 0x36).collect();
    inner.extend_from_slice(msg);
    let mut outer: Vec<u8> = block.iter().map(|b| b ^ 0x5c).collect();
    outer.extend_from_slice(&sha256(&inner));
    sha256(&outer)
}

impl Choice {
    fn canonical(&self) -> String {
        format!("csm-peer server.json|{}|{}|{}|{}|{}", self.v, self.enabled, self.address, self.port, self.all_interfaces)
    }
}

struct Run {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

/// Failed pairing handshakes (the key not proven) one offer takes before it closes. Generous on
/// purpose: the offer's id travels in the clear, and the key is 256 random bits.
const MAX_BAD_PAIRINGS: u8 = 30;

struct Slot {
    id: [u8; PAIRING_ID_LEN],
    psk: [u8; PSK_LEN],
    expires: Instant,
    attempts: u8,
    consumed: bool,
}

impl Slot {
    /// At Hello time the attempt was already counted when the selector was routed.
    fn open(&self) -> bool {
        !self.consumed && Instant::now() < self.expires
    }
    fn usable(&self) -> bool {
        !self.consumed && self.attempts < MAX_BAD_PAIRINGS && Instant::now() < self.expires
    }
}

enum Answer {
    /// Allowed, at the level the person chose.
    Allow(Level),
    Deny,
}

struct Pending {
    name: String,
    check_code: String,
    key: [u8; 32],
    since: Instant,
    wrong: u8,
    answer: Sender<Answer>,
    /// The random relay routing token made for this pairing (base64url), when the device asked for
    /// one. It is saved with the device and sent in the Accept.
    relay_token: Option<String>,
}

struct Conn {
    device_id: String,
    link: Arc<Link>,
    level: Level,
    /// Set once the Welcome has gone out: nothing is broadcast to a connection before it.
    ready: bool,
    /// The queue (and writer thread) broadcasts and replies from the reader thread go through.
    out: Outbox,
}

/// Connections one paired device may hold at once (a laptop that reconnects after a Wi-Fi flap
/// while its old connection is still timing out, a second window). The oldest is replaced beyond it.
const MAX_CONNS_PER_DEVICE: usize = 4;

/// Consent answers being handled at once, all devices together; more are answered "forbidden".
const MAX_CONSENT_ANSWERS: usize = 8;

struct St {
    prepared: bool,
    restricted: bool,
    host: Option<Identity>,
    devices: Option<DeviceStore>,
    /// The address the person chose, while enabled (it may not be bound yet: see `waiting`).
    choice: Option<(SocketAddr, bool)>,
    run: Option<Run>,
    waiting: Option<String>,
    /// The saved "every interface" choice that could not be proven unchanged (`ip:port`): the
    /// listener runs on loopback until the person turns it on for every interface again.
    unconfirmed: Option<String>,
    /// Bumped by every enable and disable; a retry or a connection that started under an older
    /// one does nothing.
    generation: u64,
    slot: Option<Slot>,
    pending: Option<Pending>,
    conns: HashMap<u64, Conn>,
}

struct Inner {
    dir: PathBuf,
    cfg: ServerConfig,
    st: Mutex<St>,
    engine: OnceLock<Engine>,
    audit: Arc<Audit>,
    drivers: Drivers,
    dead: AtomicBool,
    next_conn: AtomicU64,
    /// The connections that have not finished authenticating, in two pools (direct and relay).
    preauth: Mutex<PreAuth>,
    in_flight: Arc<AtomicUsize>,
    /// Consent answers being handled right now (at most `MAX_CONSENT_ANSWERS`).
    consents: Arc<AtomicUsize>,
    /// Uploads open across every link (at most `UPLOAD_ACTIVE_TOTAL`).
    uploads_active: Arc<AtomicUsize>,
    /// The bytes the uploads folder holds, across every link (at most `UPLOAD_FOLDER_QUOTA`).
    upload_quota: Arc<uploads::Quota>,
    /// Dropping it (with the server) ends the hourly upload cleanup.
    housekeeping: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    /// The relay this server is also reachable through, when the person set one up.
    relay: Mutex<Option<RelayState>>,
    /// Held around every start and stop of the relay: by a resume or an enable while it checks the
    /// generation and restores the relay, by `set_relay` and a relay change, and by a disable or a
    /// shutdown while it stops the relay. So two relay hosts never run side by side, and a disable
    /// that lands during a resume cannot be undone by it. Lock order: `relay_ctl`, then the state
    /// lock, then `relay`.
    relay_ctl: Mutex<()>,
    /// The keychain (or a test store): the relay secrets live here, never in a file.
    secrets: OnceLock<Arc<dyn csm_services::secrets::SecretStore>>,
    /// Tests only: run by `resume` after it read the saved choice and before it takes the lock.
    #[cfg(test)]
    resume_hook: Mutex<Option<ResumeHook>>,
    /// Tests only: run by `resume` after it set the choice and restored the relay, before it listens.
    #[cfg(test)]
    resume_late_hook: Mutex<Option<ResumeHook>>,
}

#[cfg(test)]
type ResumeHook = Box<dyn FnOnce(&PeerServer) + Send>;

/// The server. Cloning shares it. Dropping the last handle closes everything (the threads hold
/// the shared state, not a handle).
#[derive(Clone)]
pub struct PeerServer {
    inner: Arc<Inner>,
    token: Arc<()>,
}

impl PeerServer {
    /// A server whose files will live in `dir` (created, private, on first use). Does nothing else:
    /// no file is read, no socket is opened.
    pub fn new(dir: PathBuf) -> Self {
        Self::with_config(dir, ServerConfig::default())
    }

    pub fn with_config(dir: PathBuf, cfg: ServerConfig) -> Self {
        let audit = Arc::new(Audit::new(dir.join("remote-access.log")));
        let st = St {
            prepared: false,
            restricted: false,
            host: None,
            devices: None,
            choice: None,
            run: None,
            waiting: None,
            unconfirmed: None,
            generation: 0,
            slot: None,
            pending: None,
            conns: HashMap::new(),
        };
        let upload_quota = Arc::new(uploads::Quota::with_root(uploads::root_in(&dir)));
        Self {
            token: Arc::new(()),
            inner: Arc::new(Inner {
                dir,
                cfg,
                st: Mutex::new(st),
                engine: OnceLock::new(),
                audit,
                drivers: Drivers::default(),
                dead: AtomicBool::new(false),
                next_conn: AtomicU64::new(1),
                preauth: Mutex::new(PreAuth::default()),
                in_flight: Arc::new(AtomicUsize::new(0)),
                consents: Arc::new(AtomicUsize::new(0)),
                uploads_active: Arc::new(AtomicUsize::new(0)),
                upload_quota,
                housekeeping: Mutex::new(None),
                relay: Mutex::new(None),
                relay_ctl: Mutex::new(()),
                secrets: OnceLock::new(),
                #[cfg(test)]
                resume_hook: Mutex::new(None),
                #[cfg(test)]
                resume_late_hook: Mutex::new(None),
            }),
        }
    }

    /// Gives the server the engine its devices' tool calls run on (as `Caller::Peer`), and starts
    /// forwarding consent cards to connected Full devices. Call once, after `Engine::start`.
    pub fn attach(&self, engine: Engine) {
        if self.inner.engine.set(engine.clone()).is_err() {
            return;
        }
        // Old uploads go on a background thread, never before the window shows.
        let root = uploads::root_in(&self.inner.dir);
        match uploads::spawn_housekeeping(root, self.inner.upload_quota.clone(), uploads::HOUSEKEEPING_EVERY) {
            Ok(stop) => *self.inner.housekeeping.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(stop),
            Err(e) => log::warn!("remote access: could not start the upload cleanup: {e}"),
        }
        let inner = self.inner.clone();
        let rx = engine.subscribe();
        let spawned = std::thread::Builder::new().name("csm-peer-events".into()).spawn(move || forward_events(&inner, &rx));
        if let Err(e) = spawned {
            log::warn!("remote access: could not start the event forwarder: {e}");
        }
    }

    /// Replays the saved choice, if the person enabled remote access and has not disabled it. A
    /// fresh install, an upgrade, a migrated WPF state and an imported backup have no such choice
    /// (it is a file of this server's own, written only by `enable`), so nothing starts.
    /// If the chosen address is missing (a tunnel that is down) it keeps retrying in the
    /// background; it never listens anywhere else.
    ///
    /// Returns the notice to show the person ("Remote access resumed: ..."), so a host that comes
    /// back by itself never does so silently. A saved "every interface" choice is honoured only when
    /// its keyed hash proves this app wrote it; otherwise the host listens on this PC only
    /// (loopback, the narrowest mode) until the person turns it on for every interface again.
    pub fn resume(&self) -> Option<String> {
        // Every enable, disable and shutdown moves the generation. One that lands while this reads
        // the saved choice or restricts the folder wins: this then starts nothing.
        let start = self.inner.lock().generation;
        let path = self.inner.dir.join("server.json");
        let text = std::fs::read_to_string(&path).ok()?;
        let Ok(choice) = serde_json::from_str::<Choice>(&text) else {
            log::warn!("remote access: {} is not readable; remote access stays off", path.display());
            return None;
        };
        if choice.v != 1 || !choice.enabled {
            return None;
        }
        let ip = choice.address.parse::<IpAddr>().ok()?;
        let mut addr = SocketAddr::new(ip, choice.port);
        if check_bind(&addr, choice.all_interfaces).is_err() {
            log::warn!("remote access: the saved address {addr} is not allowed; remote access stays off");
            return None;
        }
        let mut all = choice.all_interfaces;
        let mut unconfirmed = None;
        if all && !self.inner.choice_verified(&choice) {
            unconfirmed = Some(addr.to_string());
            addr = SocketAddr::new(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), choice.port);
            all = false;
        }
        if self.inner.dead.load(Ordering::Acquire) {
            return None;
        }
        // The private folder, restricted before anything secret is written in it. Outside the lock
        // (it is idempotent): it can start whoami and icacls, and the status tools wait on that lock.
        let restricted = if self.inner.lock().prepared {
            None
        } else {
            match fsperm::ensure_private_dir(&self.inner.dir) {
                Ok(r) => Some(r),
                Err(e) => {
                    log::warn!("remote access: could not create the remote access folder: {e}; remote access stays off");
                    return None;
                }
            }
        };
        #[cfg(test)]
        self.run_resume_hook();
        let (gen_, devices) = {
            let mut st = self.inner.lock();
            if self.inner.dead.load(Ordering::Acquire) || st.generation != start || st.run.is_some() || st.choice.is_some() {
                return None;
            }
            if let Some(r) = restricted
                && !st.prepared
            {
                st.restricted = r;
                st.prepared = true;
            }
            // The key and the device list, so connections can be told apart once it listens.
            if let Err(e) = self.inner.prepare(&mut st) {
                log::warn!("remote access: {e}; remote access stays off");
                return None;
            }
            st.generation += 1;
            st.choice = Some((addr, all));
            st.unconfirmed = unconfirmed.clone();
            (st.generation, st.devices.as_ref().map_or(0, |d| d.list().len()))
        };
        {
            // A disable since the choice was set stopped the relay (or will, once this is released):
            // it is not started again behind its back.
            let ctl = self.inner.relay_ctl.lock().unwrap_or_else(PoisonError::into_inner);
            if !self.inner.dead.load(Ordering::Acquire) && self.inner.lock().generation == gen_ {
                self.restore_relay(&ctl);
            }
        }
        #[cfg(test)]
        self.run_resume_late_hook();
        let failed = self.inner.try_listen(gen_).err();
        {
            // An enable, disable or shutdown since the choice was set replaced what this resumed:
            // the person is not told it resumed, and the log does not say so.
            let mut st = self.inner.lock();
            if self.inner.dead.load(Ordering::Acquire) || st.generation != gen_ {
                return None;
            }
            if let Some(e) = &failed {
                st.waiting = Some(e.clone());
            }
        }
        if failed.is_some() {
            let inner = self.inner.clone();
            let spawned = std::thread::Builder::new().name("csm-peer-retry".into()).spawn(move || inner.retry_listen(gen_));
            if let Err(e) = spawned {
                log::warn!("remote access: could not start the retry thread: {e}");
            }
        }
        self.inner.audit.record(
            "resumed",
            json!({"address": addr.to_string(), "all_interfaces": all, "all_interfaces_unconfirmed": unconfirmed.is_some(), "devices": devices}),
        );
        Some(resume_notice(devices, addr, all, unconfirmed.is_some()))
    }

    /// The remote-access log, newest last (what Settings shows).
    pub fn audit_tail(&self, n: usize) -> Vec<Value> {
        self.inner.audit.tail(n)
    }

    #[cfg(test)]
    fn run_resume_hook(&self) {
        let hook = self.inner.resume_hook.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(h) = hook {
            h(self);
        }
    }

    #[cfg(test)]
    fn run_resume_late_hook(&self) {
        let hook = self.inner.resume_late_hook.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(h) = hook {
            h(self);
        }
    }

    /// The address the listener is bound to right now (tests and the indicator).
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.inner.lock().run.as_ref().map(|r| r.addr)
    }
}

impl Drop for PeerServer {
    fn drop(&mut self) {
        if Arc::strong_count(&self.token) == 1 {
            self.inner.stop_all(ByeReason::ServerQuit);
        }
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, St> {
        self.st.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn io_failed(what: &str, e: &std::io::Error) -> ToolError {
        ToolError::Failed(format!("{what}: {e}"))
    }

    /// Creates the private folder, the host key and the device list, once.
    fn prepare(&self, st: &mut St) -> Result<(), ToolError> {
        if !st.prepared {
            st.restricted = fsperm::ensure_private_dir(&self.dir).map_err(|e| Self::io_failed("could not create the remote access folder", &e))?;
            st.prepared = true;
        }
        if st.host.is_none() {
            st.host = Some(Identity::load_or_create(&self.dir.join("host.key")).map_err(|e| Self::io_failed("the host key", &e))?);
        }
        self.load_devices(st)
    }

    fn load_devices(&self, st: &mut St) -> Result<(), ToolError> {
        if st.devices.is_none() {
            st.devices = Some(DeviceStore::load(&self.dir.join("devices.json")).map_err(|e| Self::io_failed("the device list", &e))?);
        }
        Ok(())
    }

    /// Whether the device is trusted right now. Looked up each time, not from a connection's copy,
    /// so un-trusting takes effect at once. A device that is not on the list (revoked) is not.
    fn trusted_now(&self, id: &str) -> bool {
        let mut st = self.lock();
        let _ = self.load_devices(&mut st);
        st.devices.as_ref().and_then(|d| d.find(id)).is_some_and(|d| d.trusted)
    }

    /// The keyed hash of `c`; with `create`, the key is made in the keychain when it is not there yet.
    fn choice_mac(&self, c: &Choice, create: bool) -> Option<String> {
        let store = self.secrets.get()?;
        let key = match store.get(RELAY_SERVICE, MAC_KEY).ok().flatten().and_then(|s| b64_decode_fixed::<32>(&s)) {
            Some(k) => k,
            None if create => {
                let k = crate::random::<32>().ok()?;
                store.set(RELAY_SERVICE, MAC_KEY, &b64_encode(&k)).ok()?;
                k
            }
            None => return None,
        };
        Some(b64_encode(&hmac_sha256(&key, c.canonical().as_bytes())))
    }

    /// Whether the saved choice is the one this app wrote: its keyed hash matches.
    fn choice_verified(&self, c: &Choice) -> bool {
        c.mac.is_some() && self.choice_mac(c, false) == c.mac
    }

    fn save_choice(&self, enabled: bool, addr: Option<SocketAddr>, all: bool) {
        let (address, port) = addr.map_or((String::new(), 0), |a| (a.ip().to_string(), a.port()));
        let mut c = Choice { v: 1, enabled, address, port, all_interfaces: all, mac: None };
        c.mac = self.choice_mac(&c, true);
        let text = serde_json::to_string_pretty(&c).unwrap_or_default();
        if let Err(e) = fsperm::write_private(&self.dir.join("server.json"), text.as_bytes()) {
            log::warn!("remote access: could not save the choice: {e}");
        }
    }

    /// Binds the chosen address and starts accepting. Under the lock: the bind is quick.
    fn try_listen(self: &Arc<Self>, gen_: u64) -> Result<(), String> {
        let mut st = self.lock();
        // A shutdown sets `dead` before it bumps the generation: nothing binds in between.
        if self.dead.load(Ordering::Acquire) || st.generation != gen_ || st.run.is_some() {
            return Ok(());
        }
        let Some((addr, all)) = st.choice else { return Ok(()) };
        check_bind(&SocketAddr::new(addr.ip(), if addr.port() == 0 { 1 } else { addr.port() }), all).map_err(|e| e.to_string())?;
        let listener = TcpListener::bind(addr).map_err(|e| format!("could not listen on {addr}: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let bound = listener.local_addr().map_err(|e| e.to_string())?;
        let stop = Arc::new(AtomicBool::new(false));
        let (inner, flag) = (self.clone(), stop.clone());
        let thread = std::thread::Builder::new()
            .name("csm-peer-accept".into())
            .spawn(move || inner.accept_loop(&listener, &flag, gen_))
            .map_err(|e| e.to_string())?;
        st.run = Some(Run { addr: bound, stop, thread: Some(thread) });
        st.choice = Some((bound, all));
        st.waiting = None;
        drop(st);
        log::info!("remote access: listening on {bound}");
        Ok(())
    }

    fn retry_listen(self: Arc<Self>, gen_: u64) {
        let steps = [1u64, 2, 5, 10, 30];
        let mut i = 0usize;
        loop {
            let wait = Duration::from_secs(steps.get(i).copied().unwrap_or(30));
            let until = Instant::now() + wait;
            while Instant::now() < until {
                std::thread::sleep(Duration::from_millis(100));
                if self.dead.load(Ordering::Acquire) || self.lock().generation != gen_ {
                    return;
                }
            }
            match self.try_listen(gen_) {
                Ok(()) => {
                    if self.lock().generation == gen_ {
                        self.audit.record("listening", json!({"after_retry": true}));
                    }
                    return;
                }
                Err(e) => {
                    self.lock().waiting = Some(e);
                    i += 1;
                }
            }
        }
    }

    fn accept_loop(self: Arc<Self>, listener: &TcpListener, stop: &AtomicBool, gen_: u64) {
        while !stop.load(Ordering::Acquire) {
            match listener.accept() {
                Ok((stream, peer)) => {
                    let stream = Stream::Tcp(stream);
                    let Some(ticket) = self.admit(Pool::Direct, Some(peer.ip()), stream.try_clone().ok()) else {
                        continue; // dropped unanswered
                    };
                    let inner = self.clone();
                    let spawned =
                        std::thread::Builder::new().name("csm-peer-conn".into()).spawn(move || inner.serve(stream, From::Addr(peer), gen_, ticket));
                    if spawned.is_err() {
                        self.leave(ticket);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => {
                    log::debug!("remote access: accept: {e}");
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }

    /// Closes the listener and every connection. `join` waits for the accept thread, so the port
    /// is free when this returns. The saved choice is the caller's business.
    fn stop_all(&self, reason: ByeReason) {
        let (run, conns, pending) = {
            let mut st = self.lock();
            st.generation += 1;
            st.slot = None;
            self.relay_slot_close();
            st.waiting = None;
            st.unconfirmed = None;
            (st.run.take(), std::mem::take(&mut st.conns), st.pending.take())
        };
        if let Some(mut run) = run {
            run.stop.store(true, Ordering::Release);
            if let Some(t) = run.thread.take() {
                let _ = t.join();
            }
        }
        if let Some(p) = pending {
            let _ = p.answer.send(Answer::Deny);
        }
        for c in conns.values() {
            c.link.mark_closing();
        }
        // One wait for every goodbye (this runs on the engine thread when a tool turns it off).
        let deadline = Instant::now() + crate::link::BYE_WAIT;
        for (_, c) in conns {
            c.link.try_bye_by(reason, deadline);
            c.link.close();
        }
    }

    fn status(&self) -> PeerStatus {
        let mut st = self.lock();
        if st.devices.is_none() {
            // Reading a small file once; not an error when it is not there.
            let _ = self.load_devices(&mut st);
        }
        PeerStatus {
            available: true,
            enabled: st.choice.is_some(),
            listening: st.run.as_ref().map(|r| r.addr.to_string()),
            waiting: st.waiting.clone(),
            pairing_open_secs: st.slot.as_ref().filter(|s| s.usable()).map(|s| s.expires.saturating_duration_since(Instant::now()).as_secs()),
            pending_pair: st.pending.as_ref().map(|p| PendingPair {
                device_name: p.name.clone(),
                check_code: p.check_code.clone(),
                expires_in_secs: self.cfg.pending_ttl.saturating_sub(p.since.elapsed()).as_secs(),
            }),
            devices: st.devices.as_ref().map_or(0, |d| d.list().len()),
            connected: st.conns.len(),
            private_files_restricted: st.restricted,
            unconfirmed_all_interfaces: st.unconfirmed.clone(),
        }
    }

    // ---- one connection ---------------------------------------------------------------------

    fn serve(self: Arc<Self>, stream: Stream, peer: From, gen_: u64, ticket: u64) {
        let _ = stream.set_nonblocking(false);
        let mut guard = Unauth { inner: &self, ticket: Some(ticket) };
        let result = self.serve_inner(stream, peer, gen_, &mut guard);
        drop(guard);
        match result {
            Ok(()) | Err(LinkError::Closed) => {}
            Err(LinkError::Refused) => {}
            Err(e) => log::debug!("remote access: {peer}: {e}"),
        }
    }

    fn serve_inner(self: &Arc<Self>, stream: Stream, peer: From, gen_: u64, guard: &mut Unauth<'_>) -> Result<(), LinkError> {
        let mut io = Io::new(stream).map_err(|e| LinkError::Io(e.to_string()))?;
        let deadline = Instant::now() + self.cfg.handshake_timeout;
        // The first frame is due sooner than the rest of the handshake: a real client sends it at once.
        let pre = io.read_frame_by(Instant::now() + self.cfg.first_frame_timeout.min(self.cfg.handshake_timeout))?;
        if pre.len() > 1 + PAIRING_ID_LEN {
            return Err(LinkError::Refused);
        }
        let (decision, psk, host) = {
            let st = self.lock();
            if st.generation != gen_ || st.run.is_none() {
                return Err(LinkError::Refused);
            }
            let open = st.slot.as_ref().filter(|s| s.usable()).map(|s| s.id);
            let decision = route(&pre, open.as_ref());
            let mut psk = None;
            // Nothing is counted here: the id is in the clear, so anyone who saw it could use the
            // slot up. A failed handshake is counted when it fails (`pairing_failed`).
            if decision == Route::Pairing
                && let Some(slot) = st.slot.as_ref()
            {
                psk = Some(slot.psk);
            }
            (decision, psk, st.host.clone())
        };
        let Some(host) = host else { return Err(LinkError::Refused) };
        let arrival = Arrival { peer, gen_, deadline };
        match decision {
            Route::Refuse => Err(LinkError::Refused),
            Route::Session => self.serve_session(io, &host, &arrival, guard),
            Route::Pairing => match psk {
                Some(psk) => self.serve_pairing(io, &host, &psk, &arrival, guard),
                None => Err(LinkError::Refused),
            },
        }
    }

    fn serve_pairing(&self, io: Io, host: &Identity, psk: &[u8; PSK_LEN], arrival: &Arrival, guard: &mut Unauth<'_>) -> Result<(), LinkError> {
        let Arrival { peer, gen_, deadline } = *arrival;
        let Established { link, mut reader, remote_static, hash } =
            respond(io, host, Some(psk), &|_| true, deadline).map_err(|e| self.pairing_failed(psk, e))?;
        // The key is proven only when the first transport message decrypts: a failure before that
        // is a bad attempt on this slot, and only that kind counts against it.
        let hello = loop {
            if Instant::now() >= deadline {
                return Err(self.pairing_failed(psk, LinkError::Timeout));
            }
            match reader.recv_plain(Duration::from_millis(250)) {
                Ok(Some(plain)) => break PairMsg::decode(&plain).map_err(|_| LinkError::Protocol("not a pairing hello"))?,
                Ok(None) => {}
                Err(e) => return Err(self.pairing_failed(psk, e)),
            }
        };
        let PairMsg::Hello { name, rt, .. } = hello else { return Err(LinkError::Protocol("not a pairing hello")) };
        let (tx, rx) = mpsc::channel::<Answer>();
        let code = check_code(&hash);
        let relay_token = if rt { Some(b64_encode(&crate::random::<32>().map_err(|e| LinkError::Io(e.to_string()))?)) } else { None };
        {
            let mut st = self.lock();
            let slot_ok = st.generation == gen_ && st.pending.is_none() && st.slot.as_ref().is_some_and(|s| s.open() && s.psk == *psk);
            if !slot_ok {
                return Err(LinkError::Refused);
            }
            // The key proved itself: the slot is spent, whatever the person answers.
            if let Some(s) = st.slot.as_mut() {
                s.consumed = true;
            }
            st.slot = None;
            st.pending = Some(Pending {
                name: clean(&name),
                check_code: code,
                key: remote_static,
                since: Instant::now(),
                wrong: 0,
                answer: tx,
                relay_token: relay_token.clone(),
            });
        }
        guard.release();
        self.audit.record("pair_requested", json!({"device": clean(&name), "from": peer.to_string()}));
        // Wait for the person, and notice if the other side leaves.
        let give_up = Instant::now() + self.cfg.pending_ttl;
        let (mut answer, mut reason) = loop {
            match rx.try_recv() {
                Ok(a) => break (a, DenyReason::Denied),
                Err(TryRecvError::Disconnected) => break (Answer::Deny, DenyReason::Denied),
                Err(TryRecvError::Empty) => {}
            }
            if self.dead.load(Ordering::Acquire) || Instant::now() >= give_up {
                break (Answer::Deny, DenyReason::Expired);
            }
            match reader.recv_plain(Duration::from_millis(100)) {
                Ok(None) => {}
                Ok(Some(_)) | Err(_) => {
                    // It hung up, or spoke out of turn: the request is withdrawn.
                    self.clear_pending(&remote_static);
                    self.audit.record("pair_withdrawn", json!({"device": clean(&name)}));
                    return Err(LinkError::Closed);
                }
            }
        };
        self.clear_pending(&remote_static);
        // An Allow can land between the last poll and the give-up check. pair_answer decides under
        // the lock that clear_pending just took, so a device that was added is honoured here.
        if matches!(answer, Answer::Deny)
            && matches!(reason, DenyReason::Expired)
            && let Ok(a) = rx.try_recv()
        {
            answer = a;
            reason = DenyReason::Denied;
        }
        let reply = match answer {
            Answer::Allow(level) => {
                let id = csm_peer_proto::ids::device_id(&remote_static);
                PairMsg::Accept { device_id: id, level, relay_token }
            }
            Answer::Deny => PairMsg::Deny { reason },
        };
        if let Ok(bytes) = reply.encode() {
            let _ = link.send_plains(&[bytes]);
        }
        // The relay's slot closes after the answer, so the answer is queued before the close.
        self.relay_slot_close();
        // Give the answer a moment to leave before the socket closes.
        std::thread::sleep(Duration::from_millis(50));
        link.close();
        Ok(())
    }

    /// A pairing handshake that did not prove the key. It counts against the slot, but only a lot
    /// of them close it (`MAX_BAD_PAIRINGS`): the id is not a secret, so a few must not be enough
    /// for anyone who saw it to use the slot up.
    fn pairing_failed(&self, psk: &[u8; PSK_LEN], e: LinkError) -> LinkError {
        if let Some(slot) = self.lock().slot.as_mut().filter(|s| s.psk == *psk) {
            slot.attempts = slot.attempts.saturating_add(1);
        }
        e
    }

    fn clear_pending(&self, key: &[u8; 32]) {
        let mut st = self.lock();
        if st.pending.as_ref().is_some_and(|p| &p.key == key) {
            st.pending = None;
        }
    }

    fn serve_session(self: &Arc<Self>, io: Io, host: &Identity, arrival: &Arrival, guard: &mut Unauth<'_>) -> Result<(), LinkError> {
        let Arrival { peer, gen_, deadline } = *arrival;
        let known = |k: &[u8; 32]| self.lock().devices.as_ref().is_some_and(|d| d.find_by_key(k).is_some());
        let Established { link, mut reader, remote_static, .. } = match respond(io, host, None, &known, deadline) {
            Ok(e) => e,
            Err(LinkError::Refused) => {
                let from = peer.to_string();
                let host_only = from.rsplit_once(':').map_or(from.as_str(), |(h, _)| h).to_owned();
                self.audit.record_coalesced("refused", &format!("unknown key|{host_only}"), json!({"why": "unknown key", "from": host_only}));
                return Err(LinkError::Refused);
            }
            Err(e) => return Err(e),
        };
        let first = loop {
            if Instant::now() >= deadline {
                return Err(LinkError::Timeout);
            }
            match reader.recv(Duration::from_millis(250)) {
                Ok(Some(f)) => break f,
                Ok(None) => {}
                Err(LinkError::Codec(CodecError::Version(_))) => {
                    link.try_bye(ByeReason::ProtocolMismatch);
                    link.close();
                    return Err(LinkError::Protocol("protocol version"));
                }
                Err(e) => return Err(e),
            }
        };
        let Frame::Control(Msg::Hello { term_version, client, .. }) = first else { return Err(LinkError::Protocol("expected hello")) };
        if let Err(reason) = check_term_versions(&self.cfg.term_version, &term_version) {
            link.try_bye(reason);
            link.close();
            return Err(LinkError::Protocol("terminal version"));
        }
        // Register: the device must still be paired, and this must still be the same listener.
        let conn_id = self.next_conn.fetch_add(1, Ordering::AcqRel);
        let out = Outbox::new(link.clone(), OUTBOX_LEN).map_err(|e| LinkError::Io(e.to_string()))?;
        let (device, replaced) = {
            let mut st = self.lock();
            if st.generation != gen_ || st.run.is_none() {
                return Err(LinkError::Refused);
            }
            let Some(device) = st.devices.as_ref().and_then(|d| d.find_by_key(&remote_static)).cloned() else {
                return Err(LinkError::Refused);
            };
            // Up to MAX_CONNS_PER_DEVICE at once: only the oldest beyond that are replaced.
            let mut old: Vec<u64> = st.conns.iter().filter(|(_, c)| c.device_id == device.id).map(|(k, _)| *k).collect();
            old.sort_unstable();
            let excess = (old.len() + 1).saturating_sub(MAX_CONNS_PER_DEVICE);
            let replaced: Vec<Conn> = old.iter().take(excess).filter_map(|k| st.conns.remove(k)).collect();
            st.conns.insert(conn_id, Conn { device_id: device.id.clone(), link: link.clone(), level: device.level, ready: false, out: out.clone() });
            if let Some(d) = st.devices.as_mut() {
                d.touch(&device.id, unix_secs());
            }
            (device, replaced)
        };
        for c in replaced {
            c.link.try_bye(ByeReason::Replaced);
            c.link.close();
        }
        guard.release();
        let welcome = Msg::Welcome {
            protocol: PROTOCOL_VERSION,
            host_name: self.cfg.host_name.clone(),
            server_version: self.cfg.app_version.clone(),
            term_version: self.cfg.term_version.clone(),
            level: device.level,
            device_id: device.id.clone(),
        };
        if link.send_msg(welcome).is_err() {
            self.drop_conn(conn_id);
            return Err(LinkError::Closed);
        }
        self.set_ready(conn_id);
        self.audit
            .record("connected", json!({"device_id": device.id, "device": clean(&device.name), "client": clean(&client), "from": peer.to_string()}));
        self.send_waiting_cards(&device, &link);
        let serving = self.engine.get().map(|engine| {
            let knobs = Knobs {
                backlog: self.cfg.stream_backlog_bytes,
                history: self.cfg.attach_history_lines,
                max_streams: self.cfg.max_streams,
                snapshot_every: self.cfg.snapshot_every,
                corrupt_next_delta: self.corrupt_knob(),
            };
            // Trust is looked up at each keystroke, so a change in the device list counts at once.
            let trusted: crate::serve::TrustFn = {
                let (inner, id) = (Arc::downgrade(self), device.id.clone());
                Arc::new(move || inner.upgrade().is_some_and(|i| i.trusted_now(&id)))
            };
            let who = Who { conn_id, device_id: device.id.clone(), name: device.name.clone(), level: device.level, trusted };
            Serving::new(engine.clone(), link.clone(), out.clone(), who, knobs, self.drivers.clone(), self.audit.clone())
        });
        if let Some(s) = &serving
            && s.start().is_err()
        {
            s.stop();
            self.drop_conn(conn_id);
            return Err(LinkError::Closed);
        }
        let reason = self.session_loop(&mut reader, &link, &out, &device, serving.as_ref());
        if let Some(s) = &serving {
            s.stop();
        }
        link.close();
        self.drop_conn(conn_id);
        self.audit.record("disconnected", json!({"device_id": device.id, "device": clean(&device.name), "reason": reason}));
        Ok(())
    }

    fn drop_conn(&self, conn_id: u64) {
        self.lock().conns.remove(&conn_id);
    }

    /// The Welcome is out: broadcasts may reach this connection now.
    fn set_ready(&self, conn_id: u64) {
        if let Some(c) = self.lock().conns.get_mut(&conn_id) {
            c.ready = true;
        }
    }

    /// Reads frames until the connection ends. The reason is for the log.
    fn session_loop(&self, reader: &mut Reader, link: &Arc<Link>, out: &Outbox, device: &Device, serving: Option<&Arc<Serving>>) -> &'static str {
        let mut last_rx = Instant::now();
        let mut last_ping = Instant::now();
        let mut ping_n: u64 = 0;
        let tick = tick_of(self.cfg.ping_every, self.cfg.dead_after);
        // The uploads of this link. Dropped when the loop ends: their partial files go with them.
        let mut uploads = UploadHub::new(self.uploads_active.clone(), self.audit.clone(), self.upload_quota.clone());
        loop {
            if link.is_closed() {
                return "closed";
            }
            uploads.expire_stalled(Instant::now());
            match reader.recv(tick) {
                Ok(Some(frame)) => {
                    last_rx = Instant::now();
                    if let Some(why) = self.handle_frame(frame, link, out, device, serving, &mut uploads) {
                        return why;
                    }
                }
                Ok(None) => {}
                Err(LinkError::Closed) => return "closed",
                Err(LinkError::Codec(_) | LinkError::Frame(_)) => {
                    link.try_bye(ByeReason::BadMessage);
                    return "bad message";
                }
                Err(_) => return "error",
            }
            if last_rx.elapsed() > self.cfg.dead_after {
                link.try_bye(ByeReason::Timeout);
                return "timeout";
            }
            if last_ping.elapsed() >= self.cfg.ping_every {
                ping_n += 1;
                if !out.send(Msg::Ping { n: ping_n }) {
                    return "closed";
                }
                last_ping = Instant::now();
            }
        }
    }

    /// `Some(reason)` ends the connection.
    fn handle_frame(
        &self,
        frame: Frame,
        link: &Arc<Link>,
        out: &Outbox,
        device: &Device,
        serving: Option<&Arc<Serving>>,
        uploads: &mut UploadHub,
    ) -> Option<&'static str> {
        if let Some(s) = serving
            && s.on_frame(&frame)
        {
            return None;
        }
        match frame {
            Frame::Control(Msg::Ping { n }) => {
                out.send(Msg::Pong { n });
            }
            Frame::Control(Msg::Bye { .. }) => return Some("client left"),
            Frame::Control(Msg::Call { id, tool, params }) => self.spawn_call(link, out, device, id, tool, params),
            Frame::Control(Msg::ConsentAnswer { request_id, allow }) => self.spawn_consent(out, device, request_id, allow),
            Frame::Control(Msg::UploadBegin { id, session, name, size, kind }) => {
                self.upload_begin(uploads, link, out, device, id, &session, &name, size, kind)
            }
            Frame::Control(Msg::UploadEnd { id, sha256 }) => {
                if let Err(reason) = uploads.end(id, sha256) {
                    refuse_upload(out, id, reason);
                }
            }
            Frame::Control(Msg::UploadCancel { id }) => uploads.cancel(id),
            Frame::UploadChunk { id, offset, bytes } => {
                if let Err(reason) = uploads.chunk(id, offset, bytes) {
                    refuse_upload(out, id, reason);
                }
            }
            // Terminal messages reach here only when no engine is attached: say no, not nothing.
            Frame::Control(Msg::TermSubscribe { stream, .. }) => {
                out.send(Msg::TermClosed { stream, reason: csm_peer_proto::msg::TermClosedReason::Forbidden });
            }
            _ => {}
        }
        None
    }

    /// Checks an upload's begin and starts it. Every refusal is logged by reason, never with the
    /// contents, and the link stays up.
    #[allow(clippy::too_many_arguments)]
    fn upload_begin(
        &self,
        uploads: &mut UploadHub,
        link: &Arc<Link>,
        out: &Outbox,
        device: &Device,
        id: u64,
        session: &str,
        name: &str,
        size: u64,
        kind: UploadKind,
    ) {
        let refuse = |reason: UploadRefused| {
            refuse_upload(out, id, reason);
            self.audit.record("upload_refused", json!({"session": clean(session), "device": device.id, "reason": uploads::reason_name(reason)}));
        };
        if !device.level.allows(Level::Full) {
            return refuse(UploadRefused::Forbidden);
        }
        let shell = if uploads::is_folder_id(session) { self.session_kind(session) } else { None };
        let Some(shell) = shell else {
            return refuse(UploadRefused::NoSession);
        };
        // An SSH session's shell runs on another machine: a path on the office means nothing there.
        if shell == "ssh" {
            return refuse(UploadRefused::NotSupported);
        }
        if size > kind.limit() {
            return refuse(UploadRefused::TooLarge);
        }
        let stamp_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let plan = Plan {
            id,
            kind,
            size,
            session: session.to_owned(),
            device: device.id.clone(),
            name: uploads::sanitise_name(name, kind),
            dir: uploads::root_in(&self.dir).join(session),
            stamp_ms,
        };
        let (shown, bytes) = (plan.name.clone(), plan.size);
        match uploads.begin(plan, link) {
            Ok(()) => self.audit.record(
                "upload_begin",
                json!({"session": clean(session), "device": device.id, "name": clean(&shown), "size": bytes, "kind": if kind == UploadKind::Image { "image" } else { "file" }}),
            ),
            Err(reason) => refuse(reason),
        }
    }

    /// The shell kind of the session with that id right now (`local`, `wsl`, `ssh`), or `None` when
    /// there is no such session.
    fn session_kind(&self, session: &str) -> Option<&'static str> {
        self.engine.get()?.view().sessions.iter().find(|s| s.id == session).map(|s| s.kind)
    }

    fn caller(device: &Device) -> Caller {
        Caller::Peer { device_id: device.id.clone(), name: device.name.clone(), level: device.level }
    }

    /// A tool call runs on its own thread (it may wait for the engine), so pings keep flowing.
    fn spawn_call(&self, link: &Arc<Link>, out: &Outbox, device: &Device, id: u64, tool: String, params: Value) {
        let Some(engine) = self.engine.get().cloned() else {
            out.send(Msg::Reply { id, outcome: err_outcome(ErrorKind::Refused, "this host's engine is not attached yet") });
            return;
        };
        if self.in_flight.fetch_add(1, Ordering::AcqRel) >= self.cfg.max_in_flight_calls {
            self.in_flight.fetch_sub(1, Ordering::AcqRel);
            self.audit.record_coalesced(
                "refused",
                &format!("too many calls|{}", device.id),
                json!({"why": "too many calls at once", "device_id": device.id, "tool": clean(&tool)}),
            );
            out.send(Msg::Reply { id, outcome: err_outcome(ErrorKind::Refused, "too many calls at once; wait for one to finish") });
            return;
        }
        let (link, caller) = (link.clone(), Self::caller(device));
        let counter = InFlight(self.in_flight.clone());
        let spawned = std::thread::Builder::new().name("csm-peer-call".into()).spawn(move || {
            let _counter = counter;
            // A revoke or turn-off closed the link while this call waited to start: it does not run.
            if link.is_closed() {
                return;
            }
            let outcome = match engine.call(caller, &tool, params) {
                Ok(o) => Outcome::Ok { message: o.message, data: o.data },
                Err(e) => outcome_of(&e),
            };
            send_reply(&link, id, outcome);
        });
        if let Err(e) = spawned {
            log::warn!("remote access: could not start a call: {e}");
        }
    }

    fn spawn_consent(&self, out: &Outbox, device: &Device, request_id: u64, allow: bool) {
        let Some(engine) = self.engine.get().cloned() else { return };
        // One thread per answer, but not without limit: a device that floods answers gets "forbidden".
        if self.consents.fetch_add(1, Ordering::AcqRel) >= MAX_CONSENT_ANSWERS {
            self.consents.fetch_sub(1, Ordering::AcqRel);
            out.send(Msg::ConsentAck { request_id, outcome: ConsentOutcome::Forbidden });
            return;
        }
        let (out, caller, counter) = (out.clone(), Self::caller(device), InFlight(self.consents.clone()));
        let spawned = std::thread::Builder::new().name("csm-peer-consent".into()).spawn(move || {
            let _counter = counter;
            let answer = if allow { "allow_once" } else { "deny" };
            let outcome = match engine.call(caller, "consent_answer", json!({"request_id": request_id, "answer": answer})) {
                Ok(_) => ConsentOutcome::Applied,
                // The first answer won: the card is gone.
                Err(ToolError::NotFound(_)) => ConsentOutcome::AlreadyResolved,
                Err(_) => ConsentOutcome::Forbidden,
            };
            out.send(Msg::ConsentAck { request_id, outcome });
        });
        if let Err(e) = spawned {
            log::warn!("remote access: could not start a consent answer: {e}");
        }
    }

    /// Cards that were already waiting when a Full device connected.
    fn send_waiting_cards(&self, device: &Device, link: &Arc<Link>) {
        if !device.level.allows(Level::Full) || !device.trusted {
            return;
        }
        let Some(engine) = self.engine.get().cloned() else { return };
        let link = link.clone();
        let _ = std::thread::Builder::new().name("csm-peer-cards".into()).spawn(move || {
            if let Ok(list) = engine.call(Caller::Ui, "consent_list", Value::Null)
                && let Value::Array(cards) = list.data
            {
                for request in cards {
                    let _ = link.send_msg(Msg::ConsentCard { request });
                }
            }
        });
    }

    /// Sends a consent card to the Full devices that are trusted. An untrusted device may not
    /// answer cards (the engine refuses it), so it is not shown other people's requests either.
    fn broadcast_card(&self, msg: &Msg) {
        let outs: Vec<Outbox> = {
            let st = self.lock();
            st.conns
                .values()
                .filter(|c| {
                    c.ready && c.level.allows(Level::Full) && st.devices.as_ref().and_then(|d| d.find(&c.device_id)).is_some_and(|d| d.trusted)
                })
                .map(|c| c.out.clone())
                .collect()
        };
        for o in outs {
            o.send(msg.clone());
        }
    }

    /// Sends `msg` to every connected device at `level` or above.
    fn broadcast(&self, level: Level, msg: &Msg) {
        let outs: Vec<Outbox> = self.lock().conns.values().filter(|c| c.ready && c.level.allows(level)).map(|c| c.out.clone()).collect();
        for o in outs {
            o.send(msg.clone());
        }
    }
}

/// Where a connection came from, which listener run it belongs to, and when its handshake is due.
#[derive(Clone, Copy)]
struct Arrival {
    peer: From,
    gen_: u64,
    deadline: Instant,
}

/// Counts one unauthenticated connection until it is released (or dropped).
struct Unauth<'a> {
    inner: &'a Inner,
    ticket: Option<u64>,
}

impl Unauth<'_> {
    fn release(&mut self) {
        if let Some(t) = self.ticket.take() {
            self.inner.leave(t);
        }
    }
}

/// Which pre-authentication pool a connection counts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pool {
    Direct,
    Relay,
}

struct Waiting {
    pool: Pool,
    ip: Option<IpAddr>,
    since: Instant,
    /// A handle that closes the socket, so the oldest can be sent away when its pool is full.
    handle: Option<Stream>,
}

#[derive(Default)]
struct PreAuth {
    next: u64,
    waiting: HashMap<u64, Waiting>,
}

impl Inner {
    /// Admits a new connection to its pre-authentication pool: `None` when it must be dropped (too
    /// many from one address). A full pool makes room by closing its oldest connection.
    fn admit(&self, pool: Pool, ip: Option<IpAddr>, handle: Option<Stream>) -> Option<u64> {
        let limit = match pool {
            Pool::Direct => self.cfg.max_unauthenticated,
            Pool::Relay => self.cfg.max_unauthenticated_relay,
        }
        .max(1);
        let mut p = self.preauth.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ip) = ip
            && p.waiting.values().filter(|w| w.ip == Some(ip)).count() >= self.cfg.max_unauthenticated_per_ip
        {
            return None;
        }
        let in_pool: Vec<(u64, Instant)> = p.waiting.iter().filter(|(_, w)| w.pool == pool).map(|(k, w)| (*k, w.since)).collect();
        if in_pool.len() >= limit {
            let oldest = in_pool.iter().min_by_key(|(_, since)| *since).map(|(k, _)| *k);
            if let Some(old) = oldest.and_then(|k| p.waiting.remove(&k))
                && let Some(h) = old.handle
            {
                let _ = h.shutdown(std::net::Shutdown::Both);
            }
        }
        p.next += 1;
        let id = p.next;
        p.waiting.insert(id, Waiting { pool, ip, since: Instant::now(), handle });
        Some(id)
    }

    fn leave(&self, ticket: u64) {
        self.preauth.lock().unwrap_or_else(PoisonError::into_inner).waiting.remove(&ticket);
    }
}

impl Drop for Unauth<'_> {
    fn drop(&mut self) {
        self.release();
    }
}

/// Counts one running tool call; the thread that owns it ends it by dropping it.
struct InFlight(Arc<AtomicUsize>);

impl Drop for InFlight {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

/// How long a read waits before the loop checks its clocks: well inside both the ping interval and
/// the dead time, at most a second.
pub(crate) fn tick_of(ping_every: Duration, dead_after: Duration) -> Duration {
    ping_every.min(dead_after / 4).clamp(Duration::from_millis(10), Duration::from_secs(1))
}

fn err_outcome(kind: ErrorKind, message: &str) -> Outcome {
    Outcome::Err { kind, message: message.to_owned() }
}

/// The message of an error as the wire allows it: no control characters but newline and tab.
fn wire_text(s: &str) -> String {
    s.chars().map(|c| if c.is_control() && c != '\n' && c != '\t' { ' ' } else { c }).collect()
}

/// Tells the laptop an upload was refused. The link stays up, so a refusal that cannot be sent
/// is not worth a close.
fn refuse_upload(out: &Outbox, id: u64, reason: UploadRefused) {
    out.send(Msg::UploadRefused { id, reason });
}

fn outcome_of(e: &ToolError) -> Outcome {
    let kind = match e {
        ToolError::UnknownTool(_) => ErrorKind::UnknownTool,
        ToolError::InvalidParams(_) => ErrorKind::InvalidParams,
        ToolError::NotFound(_) => ErrorKind::NotFound,
        ToolError::Refused(_) => ErrorKind::Refused,
        ToolError::Declined(_) => ErrorKind::Declined,
        ToolError::Failed(_) => ErrorKind::Failed,
        ToolError::TimedOut(_) => ErrorKind::TimedOut,
    };
    Outcome::Err { kind, message: wire_text(&e.to_string()) }
}

/// Sends a reply; a result too big for the wire becomes an error the caller can read.
fn send_reply(link: &Link, id: u64, outcome: Outcome) {
    if let Err(LinkError::Codec(_)) = link.send_msg(Msg::Reply { id, outcome }) {
        let _ = link.send_msg(Msg::Reply { id, outcome: err_outcome(ErrorKind::Failed, "the result is too large to send") });
    }
}

/// Engine events that belong on other screens: consent cards and their resolution.
fn forward_events(inner: &Arc<Inner>, rx: &Receiver<csm_engine::Event>) {
    use csm_engine::Event;
    loop {
        match rx.recv_timeout(Duration::from_millis(500)) {
            Ok(Event::ConsentRequested { request }) => inner.broadcast_card(&Msg::ConsentCard { request }),
            Ok(ev @ Event::ConsentResolved { .. }) => {
                inner.broadcast(Level::Full, &Msg::Event { event: Some(csm_peer_proto::Event::from(&ev)) });
            }
            // What a screen shows without asking: toasts, errors and add-on screens. The snapshot
            // carries sessions, groups and the inbox; the rest of the events are the office's own.
            Ok(ev @ (Event::Toast { .. } | Event::Error { .. } | Event::ScreenChanged { .. })) => {
                inner.broadcast(Level::Viewer, &Msg::Event { event: Some(csm_peer_proto::Event::from(&ev)) });
            }
            Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {
                if inner.dead.load(Ordering::Acquire) {
                    return;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    }
}

impl PeerHost for PeerServer {
    fn relay_set(&self, req: RelaySetRequest, by: &str) -> Result<Option<RelayInfo>, ToolError> {
        self.set_relay_from_request(req, by)
    }

    fn relay_status(&self) -> Option<RelayInfo> {
        self.relay_info()
    }

    fn status(&self) -> PeerStatus {
        self.inner.status()
    }

    fn enable(&self, req: EnableRequest, by: &str) -> Result<PeerStatus, ToolError> {
        let i = &self.inner;
        if i.dead.load(Ordering::Acquire) {
            return Err(ToolError::Failed("the app is closing".into()));
        }
        let probe = SocketAddr::new(req.addr.ip(), if req.addr.port() == 0 { 1 } else { req.addr.port() });
        check_bind(&probe, req.allow_all_interfaces).map_err(|e| ToolError::Refused(e.to_string()))?;
        // Turning it on again with another address replaces the listener.
        i.stop_all(ByeReason::ServerOff);
        let gen_ = {
            let mut st = i.lock();
            i.prepare(&mut st)?;
            st.generation += 1;
            st.choice = Some((req.addr, req.allow_all_interfaces));
            st.generation
        };
        if let Err(e) = i.try_listen(gen_) {
            i.lock().choice = None;
            // The old listener is gone, so the saved choice must say so: what the person sees is what starts up.
            i.save_choice(false, None, false);
            i.audit.record("enable_failed", json!({"by": clean(by), "address": req.addr.to_string(), "old_choice_cleared": true}));
            return Err(ToolError::Failed(format!(
                "{e}. Check that the address belongs to this machine (for a WireGuard address, that the tunnel is up)."
            )));
        }
        let bound = i.lock().run.as_ref().map(|r| r.addr);
        i.save_choice(true, bound, req.allow_all_interfaces);
        i.audit.record("enabled", json!({"by": clean(by), "address": bound.map(|a| a.to_string()), "all_interfaces": req.allow_all_interfaces}));
        {
            // Like a resume's: never alongside another start of the relay, and not after a disable
            // or a shutdown that came since (they stop it holding this lock).
            let ctl = i.relay_ctl.lock().unwrap_or_else(PoisonError::into_inner);
            if !i.dead.load(Ordering::Acquire) && i.lock().generation == gen_ {
                self.restore_relay(&ctl);
            }
        }
        Ok(i.status())
    }

    fn disable(&self, by: &str) -> PeerStatus {
        let i = &self.inner;
        i.stop_all(ByeReason::ServerOff);
        {
            // After the generation moved: a resume that is restoring the relay finishes first.
            let _ctl = i.relay_ctl.lock().unwrap_or_else(PoisonError::into_inner);
            i.relay_stop();
        }
        let was = i.lock().choice.take().is_some();
        if was || i.dir.join("server.json").exists() {
            i.save_choice(false, None, false);
        }
        if was {
            i.audit.record("disabled", json!({"by": clean(by)}));
        }
        i.status()
    }

    fn pair_start(&self, by: &str) -> Result<PairingStarted, ToolError> {
        let i = &self.inner;
        let id = crate::random::<PAIRING_ID_LEN>().map_err(|e| Inner::io_failed("random numbers", &e))?;
        let psk = crate::random::<PSK_LEN>().map_err(|e| Inner::io_failed("random numbers", &e))?;
        let (offer, secs) = {
            let mut st = i.lock();
            let Some(addr) = st.run.as_ref().map(|r| r.addr) else {
                return Err(ToolError::Refused("remote access is not listening; turn it on first".into()));
            };
            let Some(host) = st.host.as_ref().map(|h| *h.public()) else {
                return Err(ToolError::Failed("the host key is not loaded".into()));
            };
            let peer_addr = PeerAddr::from_socket(addr).map_err(|_| {
                ToolError::Refused(
                    "the server listens on every interface, so a pairing link has no one address to name; turn it on for one address instead".into(),
                )
            })?;
            st.slot = Some(Slot { id, psk, expires: Instant::now() + i.cfg.pair_ttl, attempts: 0, consumed: false });
            i.relay_open_slot(&id, i.cfg.pair_ttl.as_secs());
            let mut offer = PeerOffer::new(&peer_addr, &host, &id, &psk);
            if let Some(route) = i.relay_route() {
                offer = offer.with_relay(route);
            }
            (offer, i.cfg.pair_ttl.as_secs())
        };
        i.audit.record("pair_started", json!({"by": clean(by)}));
        Ok(PairingStarted { link: offer.link(), address: offer.a.clone(), expires_in_secs: secs })
    }

    fn pair_answer(&self, answer: PairAnswer, by: &str) -> Result<PeerStatus, ToolError> {
        let i = &self.inner;
        let level = parse_level(&answer.level)?;
        {
            let mut st = i.lock();
            let Some(p) = st.pending.as_mut() else {
                return Err(ToolError::NotFound("no device is waiting to pair".into()));
            };
            if p.since.elapsed() >= i.cfg.pending_ttl {
                st.pending = None;
                return Err(ToolError::NotFound("the pairing request expired".into()));
            }
            if answer.allow {
                // The person read the code on both screens: a wrong one is not an answer.
                if answer.check_code.as_deref().map(str::trim) != Some(p.check_code.as_str()) {
                    p.wrong += 1;
                    if p.wrong >= 3 {
                        let name = p.name.clone();
                        if let Some(done) = st.pending.take() {
                            let _ = done.answer.send(Answer::Deny);
                        }
                        drop(st);
                        i.audit.record("pair_denied", json!({"device": name, "by": clean(by), "why": "wrong check code three times"}));
                        return Err(ToolError::Refused("that is not the code on the other screen, three times: the device was denied".into()));
                    }
                    return Err(ToolError::Refused("that is not the code on the other screen; compare the four digits again".into()));
                }
                let (name, key, token) = (p.name.clone(), p.key, p.relay_token.clone());
                i.load_devices(&mut st)?;
                let added = st.devices.as_mut().map(|d| d.add(&name, &key, level, answer.trusted, token, unix_secs()));
                i.relay_resync();
                match added {
                    Some(Ok(dev)) => {
                        if let Some(done) = st.pending.take() {
                            let _ = done.answer.send(Answer::Allow(level));
                        }
                        drop(st);
                        i.audit.record(
                            "paired",
                            json!({"device_id": dev.id, "device": clean(&dev.name), "level": level_name(dev.level), "by": clean(by)}),
                        );
                    }
                    Some(Err(e)) => {
                        if let Some(done) = st.pending.take() {
                            let _ = done.answer.send(Answer::Deny);
                        }
                        return Err(Inner::io_failed("could not save the device", &e));
                    }
                    None => return Err(ToolError::Failed("the device list is not loaded".into())),
                }
            } else if let Some(done) = st.pending.take() {
                let name = done.name.clone();
                let _ = done.answer.send(Answer::Deny);
                drop(st);
                i.audit.record("pair_denied", json!({"device": name, "by": clean(by)}));
            }
        }
        Ok(i.status())
    }

    fn devices(&self) -> Vec<DeviceInfo> {
        let mut st = self.inner.lock();
        let _ = self.inner.load_devices(&mut st);
        let connected: Vec<String> = st.conns.values().map(|c| c.device_id.clone()).collect();
        st.devices
            .as_ref()
            .map(|d| {
                d.list()
                    .iter()
                    .map(|x| DeviceInfo {
                        id: x.id.clone(),
                        name: x.name.clone(),
                        level: level_name(x.level).to_owned(),
                        paired_at: x.paired_at,
                        last_seen: x.last_seen,
                        connected: connected.contains(&x.id),
                        trusted: x.trusted,
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn device_trusted(&self, id: &str) -> bool {
        self.inner.trusted_now(id)
    }

    fn set_device_trusted(&self, id: &str, trusted: bool, by: &str) -> Result<(), ToolError> {
        let i = &self.inner;
        {
            let mut st = i.lock();
            i.load_devices(&mut st)?;
            let Some(d) = st.devices.as_mut() else { return Err(ToolError::Failed("the device list is not loaded".into())) };
            if !d.set_trusted(id, trusted).map_err(|e| Inner::io_failed("could not save the device list", &e))? {
                return Err(ToolError::NotFound(format!("no paired device `{id}`; `peer_device_list` shows the ids")));
            }
        }
        i.audit.record("device_trust", json!({"device_id": clean(id), "trusted": trusted, "by": clean(by)}));
        Ok(())
    }

    fn revoke(&self, target: Revoke, by: &str) -> Result<usize, ToolError> {
        let i = &self.inner;
        let (n, closing) = {
            let mut st = i.lock();
            i.load_devices(&mut st)?;
            let ids: Vec<String> = match &target {
                Revoke::One(id) => {
                    if st.devices.as_ref().and_then(|d| d.find(id)).is_none() {
                        return Err(ToolError::NotFound(format!("no paired device `{id}`; `peer_device_list` shows the ids")));
                    }
                    vec![id.clone()]
                }
                Revoke::All => st.devices.as_ref().map(|d| d.list().iter().map(|x| x.id.clone()).collect()).unwrap_or_default(),
            };
            let n = match (&target, st.devices.as_mut()) {
                (Revoke::One(id), Some(d)) => usize::from(d.remove(id).map_err(|e| Inner::io_failed("could not save the device list", &e))?),
                (Revoke::All, Some(d)) => d.clear().map_err(|e| Inner::io_failed("could not save the device list", &e))?,
                _ => 0,
            };
            i.relay_resync();
            let keys: Vec<u64> = st.conns.iter().filter(|(_, c)| ids.contains(&c.device_id)).map(|(k, _)| *k).collect();
            let closing: Vec<Conn> = keys.iter().filter_map(|k| st.conns.remove(k)).collect();
            // Every revoked link stops sending now, before any goodbye waits for a busy writer.
            for c in &closing {
                c.link.mark_closing();
            }
            // A device waiting to pair under a revoke-all is withdrawn as well.
            if matches!(target, Revoke::All)
                && let Some(p) = st.pending.take()
            {
                let _ = p.answer.send(Answer::Deny);
            }
            (n, closing)
        };
        // One wait for every goodbye: a revoke runs on the engine thread.
        let deadline = Instant::now() + crate::link::BYE_WAIT;
        for c in closing {
            c.link.try_bye_by(ByeReason::Revoked, deadline);
            c.link.close();
        }
        let what = match &target {
            Revoke::One(id) => json!({"device_id": id}),
            Revoke::All => json!({"all": true}),
        };
        i.audit.record("revoked", json!({"target": what, "count": n, "by": clean(by)}));
        Ok(n)
    }

    fn audit(&self, event: AuditEvent) {
        let a = &self.inner.audit;
        match event {
            AuditEvent::Refused { tool, caller } => a.record_coalesced("refused", &format!("tool|{}|{}", clean(&tool), clean(&caller)), json!({"tool": clean(&tool), "caller": clean(&caller)})),
            AuditEvent::PeerCall { device_id, device_name, tool, session, effects } if effects.read_only_hint() => a.record_coalesced(
                "read",
                &format!("read|{device_id}|{tool}|{}", session.as_deref().unwrap_or_default()),
                json!({"device_id": device_id, "device": clean(&device_name), "tool": clean(&tool), "session": session.as_deref().map(clean)}),
            ),
            AuditEvent::PeerCall { device_id, device_name, tool, session, effects } => a.record(
                "call",
                json!({"device_id": device_id, "device": clean(&device_name), "tool": clean(&tool), "session": session.as_deref().map(clean), "effects": format!("{effects:?}")}),
            ),
            AuditEvent::ConsentAnswered { by, request_id, allow, answer } => a.record("consent_answered", json!({"by": clean(&by), "request_id": request_id, "allow": allow, "answer": answer})),
        }
    }

    fn interfaces(&self) -> Vec<csm_engine::NetInterface> {
        crate::netif::list()
    }

    fn shutdown(&self) {
        self.inner.dead.store(true, Ordering::Release);
        self.inner.stop_all(ByeReason::ServerQuit);
        // After the generation moved: a resume or an enable restoring the relay finishes first
        // (they only start a thread under this lock, never wait on the network), and none starts
        // one after this. The host's thread is detached on drop, so this never waits for it.
        let _ctl = self.inner.relay_ctl.lock().unwrap_or_else(PoisonError::into_inner);
        self.inner.relay_stop();
    }
}

/// The level a pairing answer names: `viewer`, `operator` or `full`.
fn parse_level(s: &str) -> Result<Level, ToolError> {
    match s {
        "viewer" => Ok(Level::Viewer),
        "operator" => Ok(Level::Operator),
        "full" => Ok(Level::Full),
        _ => Err(ToolError::InvalidParams("the level is `viewer`, `operator` or `full`".into())),
    }
}

/// Where a connection came from, for the audit log: its address, or the relay that carried it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum From {
    Addr(SocketAddr),
    Relay,
}

impl std::fmt::Display for From {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Addr(a) => write!(f, "{a}"),
            Self::Relay => f.write_str("relay"),
        }
    }
}

/// The relay this server is reachable through: the running host, and the route the offer names.
struct RelayState {
    host: RelayHost,
    route: RelayRoute,
    /// Whether an enrolment token was given (the token itself is not kept here).
    access_set: bool,
}

/// What the person set up for the relay: its address, the host secret (kept in the secret store,
/// never in the state file) and the operator's enrolment token, when the relay needs one.
#[derive(Clone)]
pub struct RelayConfig {
    pub url: String,
    pub host_secret: [u8; 32],
    pub access: Option<String>,
}

impl std::fmt::Debug for RelayConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Neither secret reaches a log line.
        f.debug_struct("RelayConfig")
            .field("url", &self.url)
            .field("host_secret", &"<hidden>")
            .field("access", &self.access.as_ref().map(|_| "<hidden>"))
            .finish()
    }
}

impl PeerServer {
    /// Makes this server reachable through a relay as well (or, with `None`, stops that). The
    /// direct listener is unchanged. A bad address is refused before anything starts.
    pub fn set_relay(&self, cfg: Option<RelayConfig>) -> Result<(), String> {
        let ctl = self.inner.relay_ctl.lock().unwrap_or_else(PoisonError::into_inner);
        self.set_relay_locked(cfg, &ctl)
    }

    /// [`PeerServer::set_relay`], holding `relay_ctl` (so two starts never run side by side).
    fn set_relay_locked(&self, cfg: Option<RelayConfig>, _ctl: &MutexGuard<'_, ()>) -> Result<(), String> {
        let i = &self.inner;
        i.relay_stop();
        let Some(cfg) = cfg else { return Ok(()) };
        let route = RelayRoute { url: cfg.url.clone(), host_id: csm_remote_proto::ids::host_id(&cfg.host_secret), token: None };
        if !route.validate() {
            return Err("the relay address must be wss://, or ws:// to this PC".to_owned());
        }
        let for_allow = i.clone();
        let allow: AllowList = Arc::new(move || for_allow.relay_allow());
        let for_channels = i.clone();
        let on_channel: OnChannel = Box::new(move |stream, _info| for_channels.relay_channel(stream));
        let access_set = cfg.access.is_some();
        let host = RelayHost::start(HostRoute { url: cfg.url, host_secret: cfg.host_secret, access: cfg.access }, allow, on_channel)
            .map_err(|e| e.to_string())?;
        *lock_relay(i) = Some(RelayState { host, route, access_set });
        // A pairing offer that is open now was made before this relay was set up (or before it was
        // changed): tell the new relay about it, with the time the offer has left.
        let open = i
            .lock()
            .slot
            .as_ref()
            .filter(|s| s.usable())
            .map(|s| (s.id, s.expires.saturating_duration_since(Instant::now()).as_secs()))
            .filter(|(_, secs)| *secs > 0);
        if let Some((id, secs)) = open {
            i.relay_open_slot(&id, secs);
        }
        log::info!("remote access: also reachable through a relay");
        Ok(())
    }

    /// The relay route the offers name, when one is set.
    pub fn relay_route(&self) -> Option<RelayRoute> {
        self.inner.relay_route()
    }

    /// What the relay last said, when one is set.
    pub fn relay_status(&self) -> Option<HostStatus> {
        lock_relay(&self.inner).as_ref().map(|r| r.host.status())
    }
}

fn lock_relay(i: &Inner) -> MutexGuard<'_, Option<RelayState>> {
    i.relay.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Inner {
    /// Stops the running relay host, if any. Lock order: the server's state lock may be held while
    /// the relay lock is taken (briefly, never while waiting on anything), never the reverse. So the
    /// relay is taken out of its mutex first and dropped after the lock is released: the host thread
    /// calls back into the state lock (the allow list, incoming channels), and a drop that waited
    /// for it under the relay lock could deadlock.
    fn relay_stop(&self) {
        let old = lock_relay(self).take();
        drop(old);
    }

    fn relay_route(&self) -> Option<RelayRoute> {
        lock_relay(self).as_ref().map(|r| r.route.clone())
    }

    fn relay_open_slot(&self, id: &[u8; PAIRING_ID_LEN], secs: u64) {
        if let Some(r) = lock_relay(self).as_ref() {
            let expires_in = u32::try_from(secs).unwrap_or(SLOT_SECS).min(SLOT_SECS);
            r.host.control(HostToRelay::PairingOpen { pairing_id: b64_encode(id), expires_in });
        }
    }

    fn relay_slot_close(&self) {
        if let Some(r) = lock_relay(self).as_ref() {
            r.host.control(HostToRelay::PairingClose);
        }
    }

    fn relay_resync(&self) {
        if let Some(r) = lock_relay(self).as_ref() {
            r.host.resync();
        }
    }

    /// The corrupt-next-delta knob a session gets. Only the test builds have one to set.
    #[cfg(any(test, feature = "test-knobs"))]
    fn corrupt_knob(&self) -> Arc<AtomicBool> {
        self.cfg.corrupt_next_delta.clone()
    }

    #[cfg(not(any(test, feature = "test-knobs")))]
    fn corrupt_knob(&self) -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    /// Every paired device's relay hash, as the relay's allow list wants them.
    fn relay_allow(&self) -> Vec<[u8; 32]> {
        let mut st = self.lock();
        let _ = self.load_devices(&mut st);
        st.devices.as_ref().map(|d| d.list().iter().filter_map(Device::relay_hash).collect()).unwrap_or_default()
    }

    /// A relay channel from a paired device (or a pairing): served like a direct connection.
    fn relay_channel(self: &Arc<Self>, stream: Stream) {
        let Some(ticket) = self.admit(Pool::Relay, None, stream.try_clone().ok()) else {
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return;
        };
        let gen_ = self.lock().generation;
        let inner = self.clone();
        let spawned = std::thread::Builder::new().name("csm-peer-relay-conn".into()).spawn(move || inner.serve(stream, From::Relay, gen_, ticket));
        if spawned.is_err() {
            self.leave(ticket);
        }
    }
}

/// The keychain entries the relay uses (service `codeshell-peer`).
const RELAY_SERVICE: &str = "codeshell-peer";
const RELAY_SECRET_KEY: &str = "relay.host-secret";
const RELAY_TOKEN_KEY: &str = "relay.enrol-token";
/// The relay address the saved enrolment token belongs to: the token is only ever sent there.
const RELAY_TOKEN_URL_KEY: &str = "relay.enrol-token-url";
/// The relay's address (not secret) in the peer folder; the secrets stay in the keychain.
const RELAY_FILE: &str = "relay.json";

#[derive(Serialize, Deserialize)]
struct RelayFile {
    v: u8,
    url: String,
}

fn read_secret(store: &dyn csm_services::secrets::SecretStore, key: &str) -> Option<String> {
    store.get(RELAY_SERVICE, key).ok().flatten()
}

/// The enrolment token saved for exactly `url`. A token saved for another address is dropped (and
/// deleted), so a changed `relay.json` cannot make the app send it somewhere else. A token from
/// before the address was kept with it is taken to belong to `url` once, and the address is recorded.
fn token_for(store: &dyn csm_services::secrets::SecretStore, url: &str) -> Option<String> {
    let token = read_secret(store, RELAY_TOKEN_KEY)?;
    match read_secret(store, RELAY_TOKEN_URL_KEY) {
        Some(saved) if saved == url => Some(token),
        Some(_) => {
            let _ = store.delete(RELAY_SERVICE, RELAY_TOKEN_KEY);
            let _ = store.delete(RELAY_SERVICE, RELAY_TOKEN_URL_KEY);
            log::warn!("remote access: the relay address changed since the enrolment token was saved; the token was dropped");
            None
        }
        None => {
            let _ = store.set(RELAY_SERVICE, RELAY_TOKEN_URL_KEY, url);
            Some(token)
        }
    }
}

/// The address saved in the peer folder, when that file is there and readable.
fn saved_relay_url(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<RelayFile>(&text).ok().map(|f| f.url)
}

impl PeerServer {
    /// Gives the server the keychain its relay secrets are kept in. Call once, before `resume`.
    pub fn use_secrets(&self, store: Arc<dyn csm_services::secrets::SecretStore>) {
        let _ = self.inner.secrets.set(store);
    }

    fn set_relay_from_request(&self, req: RelaySetRequest, by: &str) -> Result<Option<RelayInfo>, ToolError> {
        let i = &self.inner;
        let Some(store) = i.secrets.get().cloned() else {
            return Err(ToolError::Failed("no keychain is wired for the relay secrets".into()));
        };
        let url = req.url.trim().to_owned();
        let path = i.dir.join(RELAY_FILE);
        if url.is_empty() {
            // Taken out first and dropped after the lock is released: see `Inner::relay_stop`.
            {
                let _ctl = i.relay_ctl.lock().unwrap_or_else(PoisonError::into_inner);
                i.relay_stop();
            }
            let _ = std::fs::remove_file(&path);
            let _ = store.delete(RELAY_SERVICE, RELAY_TOKEN_KEY);
            let _ = store.delete(RELAY_SERVICE, RELAY_TOKEN_URL_KEY);
            i.audit.record("relay_off", json!({"by": clean(by)}));
            return Ok(None);
        }
        if !csm_peer_proto::pairing::relay_url_allowed(&url) || url.len() > 512 {
            return Err(ToolError::InvalidParams("the relay address must be wss://, or ws:// to this PC".into()));
        }
        if req.access.as_ref().is_some_and(|t| t.len() > 256) {
            return Err(ToolError::InvalidParams("an enrolment token is at most 256 characters".into()));
        }
        // The host secret is made once and kept: the same relay id survives a change of address.
        let secret = match read_secret(store.as_ref(), RELAY_SECRET_KEY).and_then(|s| b64_decode_fixed::<32>(&s)) {
            Some(s) => s,
            None => {
                let s = crate::random::<32>().map_err(|e| Inner::io_failed("random numbers", &e))?;
                store
                    .set(RELAY_SERVICE, RELAY_SECRET_KEY, &b64_encode(&s))
                    .map_err(|e| ToolError::Failed(format!("could not keep the relay secret: {e}")))?;
                s
            }
        };
        // The token: a given one is saved, an empty one is removed, and one left out is kept only
        // when the address is the same as the saved one (never sent on to another relay).
        let token = match req.access.as_deref() {
            Some(t) if !t.trim().is_empty() => Some(t.trim().to_owned()),
            Some(_) => None,
            None if saved_relay_url(&path).as_deref() == Some(url.as_str()) => token_for(store.as_ref(), &url),
            None => None,
        };
        match &token {
            Some(t) => {
                store.set(RELAY_SERVICE, RELAY_TOKEN_KEY, t).map_err(|e| ToolError::Failed(format!("could not keep the enrolment token: {e}")))?;
                store
                    .set(RELAY_SERVICE, RELAY_TOKEN_URL_KEY, &url)
                    .map_err(|e| ToolError::Failed(format!("could not keep the enrolment token: {e}")))?;
            }
            None => {
                let _ = store.delete(RELAY_SERVICE, RELAY_TOKEN_KEY);
                let _ = store.delete(RELAY_SERVICE, RELAY_TOKEN_URL_KEY);
            }
        }
        // The relay runs only while remote access is on: saved now, it starts when it comes on.
        // Under `relay_ctl`: a disable or shutdown takes the listener away before it takes this
        // lock, so one that lands meanwhile stops what this starts.
        {
            let ctl = i.relay_ctl.lock().unwrap_or_else(PoisonError::into_inner);
            if !i.dead.load(Ordering::Acquire) && i.lock().run.is_some() {
                self.set_relay_locked(Some(RelayConfig { url: url.clone(), host_secret: secret, access: token }), &ctl)
                    .map_err(ToolError::Refused)?;
            } else {
                i.relay_stop();
            }
        }
        let text = serde_json::to_string(&RelayFile { v: 1, url: url.clone() }).unwrap_or_default();
        crate::fsperm::ensure_private_dir(&i.dir).map_err(|e| Inner::io_failed("could not save the relay address", &e))?;
        crate::fsperm::write_private(&path, text.as_bytes()).map_err(|e| Inner::io_failed("could not save the relay address", &e))?;
        i.audit.record("relay_set", json!({"by": clean(by)}));
        Ok(self.relay_info())
    }

    /// Starts the relay the person saved, when the keychain still has its secret. Called when remote
    /// access comes on, so a relay never runs while remote access is off. Holding `relay_ctl`.
    fn restore_relay(&self, ctl: &MutexGuard<'_, ()>) {
        if lock_relay(&self.inner).is_some() {
            return;
        }
        let path = self.inner.dir.join(RELAY_FILE);
        let Ok(text) = std::fs::read_to_string(&path) else { return };
        let Ok(file) = serde_json::from_str::<RelayFile>(&text) else {
            log::warn!("remote access: {} is not readable; the relay stays off", path.display());
            return;
        };
        let Some(store) = self.inner.secrets.get().cloned() else { return };
        let Some(secret) = read_secret(store.as_ref(), RELAY_SECRET_KEY).and_then(|s| b64_decode_fixed::<32>(&s)) else {
            log::warn!("remote access: the relay secret is missing from the keychain; the relay stays off");
            return;
        };
        let access = token_for(store.as_ref(), &file.url);
        if let Err(e) = self.set_relay_locked(Some(RelayConfig { url: file.url, host_secret: secret, access }), ctl) {
            log::warn!("remote access: the saved relay is not used: {e}");
        }
    }

    /// The relay in use: running, with what it last said. While remote access is off the saved
    /// relay is still listed (not connected), so the settings page can show what is set.
    fn relay_info(&self) -> Option<RelayInfo> {
        {
            let guard = lock_relay(&self.inner);
            if let Some(r) = guard.as_ref() {
                let st = r.host.status();
                return Some(RelayInfo {
                    url: r.route.url.clone(),
                    host_id: r.route.host_id.clone(),
                    connected: st.connected,
                    last_error: st.last_error,
                    access_set: r.access_set,
                });
            }
        }
        self.saved_relay_info()
    }

    /// The relay the person saved, while it is not running.
    fn saved_relay_info(&self) -> Option<RelayInfo> {
        let i = &self.inner;
        let url = saved_relay_url(&i.dir.join(RELAY_FILE))?;
        let store = i.secrets.get()?.clone();
        let secret = read_secret(store.as_ref(), RELAY_SECRET_KEY).and_then(|s| b64_decode_fixed::<32>(&s))?;
        let access_set = token_for(store.as_ref(), &url).is_some();
        Some(RelayInfo {
            url,
            host_id: csm_remote_proto::ids::host_id(&secret),
            connected: false,
            last_error: Some("remote access is off, so the relay is not running".to_owned()),
            access_set,
        })
    }
}

/// What the person is told when remote access comes back by itself at start.
fn resume_notice(devices: usize, addr: SocketAddr, all: bool, unconfirmed: bool) -> String {
    let n = if devices == 1 { "1 device".to_owned() } else { format!("{devices} devices") };
    if unconfirmed {
        format!(
            "Remote access resumed: {n}, listening on this PC only. The saved every-interface setting could not be checked, so confirm it in Remote access to open it again."
        )
    } else if all {
        format!("Remote access resumed: {n}, listening on all interfaces.")
    } else {
        format!("Remote access resumed: {n}, listening on {addr}.")
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn server(cfg: ServerConfig) -> PeerServer {
        PeerServer::with_config(std::env::temp_dir().join("csm-peer-unit-not-used"), cfg)
    }

    fn ip(n: u8) -> Option<IpAddr> {
        Some(IpAddr::from([10, 0, 0, n]))
    }

    #[test]
    fn one_address_is_held_to_its_share_of_the_direct_pool() {
        let s = server(ServerConfig { max_unauthenticated: 8, max_unauthenticated_per_ip: 2, ..ServerConfig::default() });
        let i = &s.inner;
        assert!(i.admit(Pool::Direct, ip(1), None).is_some());
        assert!(i.admit(Pool::Direct, ip(1), None).is_some());
        assert!(i.admit(Pool::Direct, ip(1), None).is_none(), "a third from one address is dropped");
        assert!(i.admit(Pool::Direct, ip(2), None).is_some(), "another address is not affected");
    }

    #[test]
    fn the_relay_pool_and_the_direct_pool_do_not_use_each_others_room() {
        let s =
            server(ServerConfig { max_unauthenticated: 2, max_unauthenticated_relay: 2, max_unauthenticated_per_ip: 100, ..ServerConfig::default() });
        let i = &s.inner;
        let direct: Vec<u64> = (0..2).map(|n| i.admit(Pool::Direct, ip(n), None).unwrap()).collect();
        // The relay pool is empty, whatever the direct one holds.
        let relay = i.admit(Pool::Relay, None, None).unwrap();
        let held = i.preauth.lock().unwrap();
        assert!(direct.iter().all(|t| held.waiting.contains_key(t)), "the relay arrival evicted no direct connection");
        assert!(held.waiting.contains_key(&relay));
    }

    #[test]
    fn a_full_pool_drops_its_oldest_entry_to_admit_a_new_one() {
        let s = server(ServerConfig { max_unauthenticated: 2, max_unauthenticated_per_ip: 100, ..ServerConfig::default() });
        let i = &s.inner;
        let first = i.admit(Pool::Direct, ip(1), None).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let second = i.admit(Pool::Direct, ip(2), None).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let third = i.admit(Pool::Direct, ip(3), None).unwrap();
        let held = i.preauth.lock().unwrap();
        assert!(!held.waiting.contains_key(&first), "the oldest was evicted");
        assert!(held.waiting.contains_key(&second) && held.waiting.contains_key(&third));
    }

    #[test]
    fn a_connection_is_not_broadcast_to_before_its_welcome_is_out() {
        // The flag the broadcast filters on starts false and is only set by `set_ready`.
        let s = server(ServerConfig::default());
        assert!(s.inner.lock().conns.is_empty());
        s.inner.set_ready(12345); // an unknown connection: nothing to set, nothing breaks
    }

    /// A folder holding an enabled choice on 127.0.0.1 and a saved relay (an address nothing
    /// answers on), as a previous run left it; and the keychain it used.
    fn saved_run() -> (tempfile::TempDir, Arc<csm_services::secrets::MemoryStore>) {
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(csm_services::secrets::MemoryStore::default());
        let before = PeerServer::with_config(tmp.path().join("peer"), ServerConfig::default());
        before.use_secrets(store.clone());
        before.enable(EnableRequest { addr: "127.0.0.1:0".parse().unwrap(), allow_all_interfaces: false }, "test").unwrap();
        before.relay_set(RelaySetRequest { url: "ws://127.0.0.1:9".into(), access: None }, "test").unwrap();
        assert!(lock_relay(&before.inner).is_some());
        before.inner.relay_stop();
        before.shutdown();
        drop(before);
        (tmp, store)
    }

    fn next_run(tmp: &tempfile::TempDir, store: Arc<csm_services::secrets::MemoryStore>, hook: ResumeHook) -> PeerServer {
        let s = PeerServer::with_config(tmp.path().join("peer"), ServerConfig::default());
        s.use_secrets(store);
        *s.inner.resume_hook.lock().unwrap() = Some(hook);
        s
    }

    #[test]
    fn a_disable_while_the_resume_reads_the_choice_wins() {
        let (tmp, store) = saved_run();
        let s = next_run(&tmp, store, Box::new(|s: &PeerServer| drop(PeerHost::disable(s, "test"))));
        assert!(s.resume().is_none(), "the person turned it off: nothing resumes");
        assert!(s.local_addr().is_none(), "nothing listens");
        assert!(!s.inner.status().enabled);
        assert!(lock_relay(&s.inner).is_none(), "the relay the disable stopped is not started again");
        let saved: Choice = serde_json::from_str(&std::fs::read_to_string(tmp.path().join("peer").join("server.json")).unwrap()).unwrap();
        assert!(!saved.enabled, "and the next start finds it off");
        s.shutdown();
    }

    #[test]
    fn an_enable_while_the_resume_starts_listening_wins_and_nothing_says_it_resumed() {
        let (tmp, store) = saved_run();
        let s = next_run(&tmp, store, Box::new(|_: &PeerServer| {}));
        *s.inner.resume_late_hook.lock().unwrap() = Some(Box::new(|s: &PeerServer| {
            PeerHost::enable(s, EnableRequest { addr: "127.0.0.1:0".parse().unwrap(), allow_all_interfaces: false }, "test").unwrap();
        }));
        assert!(s.resume().is_none(), "the enable replaced what the resume set up: no resumed notice");
        assert!(!s.audit_tail(50).iter().any(|e| e["event"] == "resumed"), "{:?}", s.audit_tail(50));
        assert!(s.local_addr().is_some(), "the enable's listener runs");
        assert!(s.inner.lock().waiting.is_none(), "the resume left no 'waiting' behind");
        assert!(lock_relay(&s.inner).is_some(), "one relay runs");
        s.shutdown();
    }

    #[test]
    fn a_shutdown_stops_the_relay() {
        let (tmp, store) = saved_run();
        let s = next_run(&tmp, store, Box::new(|_: &PeerServer| {}));
        assert!(s.resume().is_some());
        assert!(lock_relay(&s.inner).is_some(), "the saved relay came back with remote access");
        PeerHost::shutdown(&s);
        assert!(lock_relay(&s.inner).is_none(), "a closing app leaves no relay host running");
    }

    #[test]
    fn a_shutdown_while_the_resume_reads_the_choice_binds_nothing() {
        let (tmp, store) = saved_run();
        let s = next_run(&tmp, store, Box::new(|s: &PeerServer| PeerHost::shutdown(s)));
        assert!(s.resume().is_none());
        assert!(s.local_addr().is_none(), "a closing app does not listen");
        assert!(s.inner.lock().choice.is_none());
        assert!(lock_relay(&s.inner).is_none());
    }

    #[test]
    fn a_resume_restricts_the_folder_without_holding_the_lock() {
        let (tmp, store) = saved_run();
        // The hook runs after the folder is restricted: the lock is free then (a status read
        // from another thread does not wait), and the folder is already there.
        let dir = tmp.path().join("peer");
        let s = next_run(
            &tmp,
            store,
            Box::new(move |s: &PeerServer| {
                assert!(s.inner.st.try_lock().is_ok(), "the folder is restricted outside the lock");
                assert!(dir.is_dir());
            }),
        );
        assert!(s.resume().is_some());
        assert!(s.local_addr().is_some());
        assert!(s.inner.lock().prepared);
        s.inner.relay_stop();
        s.shutdown();
    }

    #[test]
    fn the_choice_hash_changes_with_every_field() {
        let a = hmac_sha256(&[1; 32], b"csm-peer server.json|1|true|10.8.0.2|47300|false");
        assert_eq!(a, hmac_sha256(&[1; 32], b"csm-peer server.json|1|true|10.8.0.2|47300|false"));
        assert_ne!(a, hmac_sha256(&[2; 32], b"csm-peer server.json|1|true|10.8.0.2|47300|false"), "another key");
        assert_ne!(a, hmac_sha256(&[1; 32], b"csm-peer server.json|1|true|10.8.0.2|47301|false"), "another port");
        // A known HMAC-SHA256 vector (RFC 4231, test case 2): key "Jefe".
        let want = "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843";
        let got: String = hmac_sha256(b"Jefe", b"what do ya want for nothing?").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(got, want);
    }
}
