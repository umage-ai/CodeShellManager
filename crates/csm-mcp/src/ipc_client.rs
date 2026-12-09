//! The `csm` side of the bridge: a [`Backend`] that forwards to the running app.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use craft_ipc::client::{Client, HelloClient};
use craft_ipc::{Discovery, InstanceRecord, LinkError, RuntimeDir};
use csm_engine::{Caller, ToolError, ToolOutput};
use serde_json::{Value, json};

use crate::catalog::{Backend, BridgeError, ToolInfo};
use crate::wire::{self, APP_ID, MAX_WAIT_MS, WaitStatus};

/// The longest one call may take end to end: a consent card left open (2 minutes), then the
/// longest `session_wait` (10 minutes), with margin. Past it the call is reported as timed out
/// here; the engine keeps its own limits either way.
pub const MAX_CALL: Duration = Duration::from_secs(15 * 60);

/// Environment variable naming the app binary to start with `--start`.
pub const APP_ENV: &str = "CSM_APP";

/// How to reach the app, and whether to start it when it is not running.
#[derive(Debug, Clone, Default)]
pub struct RemoteOptions {
    /// Where instance records live. `None` is the per-user default; tests pass a temp dir.
    pub runtime: Option<RuntimeDir>,
    /// Start the app when no instance is running.
    pub start: bool,
    /// The app binary for `start`. `None` reads [`APP_ENV`], then craft-ipc's usual lookup.
    pub app_path: Option<PathBuf>,
    /// Which transport to use when the app offers both. `None` is the platform default.
    pub tcp: Option<bool>,
    /// Arguments passed to the app when it is started.
    pub app_args: Vec<OsString>,
    /// Which instance to talk to: a pid, or the path of the state file it keeps (`--instance`,
    /// `CSM_INSTANCE`; the app sets `CSM_INSTANCE` to its own pid in every session it starts, so a
    /// `csm` or `csm mcp` run inside a session talks to that session's app). `None` is the default
    /// instance: the one keeping [`Self::default_state`], never a `--clean` one and never another
    /// data folder's (a test copy started with `--config-dir` is reached only when named).
    pub instance: Option<String>,
    /// The state file of the default instance. `None` is this `csm`'s own
    /// [`csm_engine::persist::default_state_path`]: `CSM_STATE_PATH`, `CSM_CONFIG_DIR`, a portable
    /// install beside it, else this channel's data folder (the installed app's). Tests set it.
    pub default_state: Option<PathBuf>,
}

/// Whether `record` is the instance `selector` names (a pid, or a state file path).
fn matches_instance(record: &InstanceRecord, selector: &str) -> bool {
    let selector = selector.trim();
    match selector.parse::<u32>() {
        Ok(pid) => record.pid == pid,
        // A `--clean` instance keeps no state file, so a path never names it. A record that names
        // no state file at all comes from a build before the `state.` cap (an app still running
        // across an upgrade): it may be the one on this file, so it matches, or a second launch
        // would start another app on the same `state.json`.
        Err(_) => {
            let caps = record.caps();
            !is_clean(record) && (caps.contains(&wire::state_cap(std::path::Path::new(selector))) || !caps.iter().any(|c| c.starts_with("state.")))
        }
    }
}

fn is_clean(record: &InstanceRecord) -> bool {
    record.caps().iter().any(|c| c == wire::CAP_CLEAN)
}

/// The instance `selector` names among `found` (the newest, should two match).
fn pick_instance(mut found: Vec<InstanceRecord>, selector: &str) -> Option<InstanceRecord> {
    found.sort_by_key(|r| r.pid);
    found.into_iter().rev().find(|r| matches_instance(r, selector))
}

/// The default instance among `found`: the one that says it keeps `default_state`. Strictly that
/// cap, no guessing from pids: a test copy (`--config-dir`, `--clean`, or an older build that names
/// no state file) never receives a command meant for the person's own app.
fn pick_default(mut found: Vec<InstanceRecord>, default_state: Option<&std::path::Path>) -> Option<InstanceRecord> {
    let cap = wire::state_cap(default_state?);
    found.sort_by_key(|r| r.pid);
    found.into_iter().rev().find(|r| !is_clean(r) && r.caps().contains(&cap))
}

/// Why there is no default instance, listing what does run so the person can name one.
fn no_default(found: &[InstanceRecord], default_state: Option<&std::path::Path>) -> BridgeError {
    let place = match default_state {
        Some(p) => format!(" on its usual data folder ({})", p.parent().unwrap_or(p).display()),
        None => " on a data folder csm can name (CSM_CONFIG_DIR is set but empty)".to_string(),
    };
    if found.is_empty() {
        return not_running(&place);
    }
    let mut sorted: Vec<&InstanceRecord> = found.iter().collect();
    sorted.sort_by_key(|r| r.pid);
    let list: Vec<String> = sorted
        .iter()
        .map(|r| {
            let what = if is_clean(r) {
                "--clean"
            } else if r.caps().iter().any(|c| c.starts_with("state.")) {
                "another data folder: --config-dir or CSM_CONFIG_DIR"
            } else {
                "an older build that does not say where its data is"
            };
            format!("pid {} ({what})", r.pid)
        })
        .collect();
    BridgeError::Unreachable(format!(
        "CodeShellManager is not running{place}. Running: {}. Name the one to use with --instance <pid> (or CSM_INSTANCE), or run csm with --start to start the usual app.",
        list.join(", ")
    ))
}

/// A connection to the running app, made on first use and re-made if it drops between calls.
pub struct RemoteBackend {
    options: RemoteOptions,
    /// The connection and the instance id of the app it is connected to.
    client: Option<(Client, String)>,
}

fn not_running(extra: &str) -> BridgeError {
    BridgeError::Unreachable(format!(
        "CodeShellManager is not running{extra}. Start the app, or run csm with --start (or set {APP_ENV} to the app's path) to start it."
    ))
}

/// The app installed with this `csm` ([`app_candidates`]: the first that exists). Preferred over
/// the PATH lookup: with a stable and a beta install both on PATH, the first one found could be
/// the other channel's app, which never publishes the record this `csm` waits for.
fn sibling_app() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let resolved = std::fs::canonicalize(&exe).ok();
    let env = |n: &str| std::env::var_os(n).filter(|v| !v.is_empty()).map(PathBuf::from);
    let mac = cfg!(target_os = "macos");
    app_candidates(&exe, resolved.as_deref(), env("APPIMAGE"), env("APPDIR"), env("HOME").filter(|_| mac).as_deref(), mac)
        .into_iter()
        .find(|p| p.is_file())
}

/// Where the app that belongs to the `csm` at `exe` may be, best first:
/// - the AppImage this `csm` runs from (`$APPIMAGE`, when `exe` is inside its mount `$APPDIR`):
///   its AppRun starts the app, and the mount `csm` runs from goes away when `csm` exits;
/// - beside `exe` (the MSI, the zip, the .deb and the macOS app put them in one folder);
/// - beside the file `exe` links to (`resolved`: a `csm` linked into `/usr/local/bin`);
/// - macOS: the app in `/Applications` and `~/Applications` (`home`).
fn app_candidates(
    exe: &Path,
    resolved: Option<&Path>,
    appimage: Option<PathBuf>,
    appdir: Option<PathBuf>,
    home: Option<&Path>,
    mac: bool,
) -> Vec<PathBuf> {
    let bin = format!("{}{}", wire::APP_BIN, std::env::consts::EXE_SUFFIX);
    let mut out = Vec::new();
    if let (Some(image), Some(dir)) = (appimage, appdir)
        && image.has_root()
        && exe.starts_with(&dir)
    {
        out.push(image);
    }
    for e in std::iter::once(exe).chain(resolved) {
        if let Some(d) = e.parent() {
            let p = d.join(&bin);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    if mac {
        let bundle = format!("{}.app", csm_engine::channel::CURRENT.product_name());
        let roots = std::iter::once(PathBuf::from("/Applications")).chain(home.map(|h| h.join("Applications")));
        out.extend(roots.map(|r| r.join(&bundle).join("Contents").join("MacOS").join(&bin)));
    }
    out
}

fn unreachable(context: &str, e: &LinkError) -> BridgeError {
    match e {
        LinkError::Auth => BridgeError::Unreachable(
            "CodeShellManager refused the connection (the access token did not match; is it running as another user?).".to_string(),
        ),
        other => BridgeError::Unreachable(format!("{context}: {other}")),
    }
}

impl RemoteBackend {
    pub fn new(options: RemoteOptions) -> RemoteBackend {
        RemoteBackend { options, client: None }
    }

    /// The published instances: in the given runtime directory, or in every one this user's app
    /// may use ([`scan_runtime`]).
    fn scan(&self) -> Result<Vec<InstanceRecord>, BridgeError> {
        scan_runtime(self.options.runtime.as_ref())
    }

    /// The newest live instance, started first when allowed.
    fn find_record(&self) -> Result<InstanceRecord, BridgeError> {
        let found: Vec<InstanceRecord> = self.scan()?.into_iter().filter(|r| r.app == APP_ID).collect();
        let default_state = match &self.options.default_state {
            Some(p) => Some(p.clone()),
            None => csm_engine::persist::default_state_path(),
        };
        let picked = match &self.options.instance {
            Some(s) => pick_instance(found.clone(), s),
            None => pick_default(found.clone(), default_state.as_deref()),
        };
        if let Some(r) = picked {
            return Ok(r);
        }
        if !self.options.start {
            return Err(match &self.options.instance {
                Some(s) => not_running(&format!(" as instance `{s}`")),
                None => no_default(&found, default_state.as_deref()),
            });
        }
        let bin = match &self.options.app_path {
            Some(p) => p.clone(),
            None => match std::env::var_os(APP_ENV) {
                Some(p) if !p.is_empty() => PathBuf::from(p),
                _ => sibling_app().map_or_else(|| craft_ipc::launch::resolve(wire::APP_BIN), Ok).map_err(|e| {
                    BridgeError::Unreachable(format!(
                        "cannot find the CodeShellManager app to start ({e}). Set {APP_ENV} or pass --app with its full path."
                    ))
                })?,
            },
        };
        craft_ipc::launch::launch_at(APP_ID, &bin, &self.options.app_args, &[], self.options.runtime.as_ref(), &mut |_| {})
            .map_err(|e| BridgeError::Unreachable(format!("could not start {}: {e}", bin.display())))
    }

    fn connect(&self) -> Result<(Client, String), BridgeError> {
        let record = self.find_record()?;
        let use_tcp = self.options.tcp.unwrap_or(crate::ipc_server::USE_TCP_BY_DEFAULT) && record.tcp_port().is_some();
        let connected = if use_tcp { Client::connect_tcp(&record) } else { Client::connect(&record) };
        let mut client = connected.map_err(|e| unreachable("could not connect to CodeShellManager", &e))?;
        let identity = HelloClient {
            app: "csm".to_string(),
            app_version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            instance: craft_ipc::random_uuid().map_err(|e| unreachable("could not create an id", &e))?,
            protocol_min: craft_ipc::wire::PROTOCOL_MIN,
            protocol_max: craft_ipc::wire::PROTOCOL_MAX,
        };
        client.hello(&identity).map_err(|e| unreachable("CodeShellManager did not accept this client", &e))?;
        Ok((client, record.instance))
    }

    /// Whether the instance we are connected to is still published. Asking the dead pipe instead
    /// would block for craft-ipc's whole reply deadline (60 s) on Windows.
    fn still_published(&self, instance: &str) -> bool {
        self.scan().is_ok_and(|all| all.iter().any(|r| r.app == APP_ID && r.instance == instance))
    }

    /// The connection, re-made when the app it belonged to is gone (it restarted or quit).
    fn live(&mut self) -> Result<&mut Client, BridgeError> {
        let alive = match &self.client {
            Some((_, instance)) => self.still_published(instance),
            None => false,
        };
        if !alive {
            self.client = None;
            self.client = Some(self.connect()?);
        }
        self.client.as_mut().map(|(c, _)| c).ok_or_else(|| not_running(""))
    }

    /// Call `f` on a live connection. A broken connection is dropped so the next call reconnects.
    fn with<T>(&mut self, f: impl FnOnce(&mut Client) -> Result<T, LinkError>) -> Result<T, BridgeError> {
        let client = self.live()?;
        match f(client) {
            Ok(v) => Ok(v),
            Err(e) => {
                if matches!(e, LinkError::Closed | LinkError::Io(_) | LinkError::Timeout) {
                    self.client = None;
                }
                Err(unreachable("CodeShellManager stopped answering", &e))
            }
        }
    }

    /// Watch engine events (`session_changed`, `consent_requested`, …) on a connection of its own,
    /// until `on_event` returns false or the app goes away. Each event is the engine's JSON, with
    /// an `event` field naming it.
    pub fn watch(&mut self, mut on_event: impl FnMut(Value) -> bool) -> Result<(), BridgeError> {
        let (mut client, _) = self.connect()?;
        client.subscribe(&[wire::EVENT_NAME]).map_err(|e| unreachable("could not subscribe to events", &e))?;
        loop {
            match client.next_event(Some(Duration::from_secs(30))) {
                Ok(Some(ev)) => {
                    if !on_event(ev.data) {
                        return Ok(());
                    }
                }
                Ok(None) => {}
                Err(LinkError::Closed) => return Err(BridgeError::Unreachable("CodeShellManager closed the connection.".to_string())),
                Err(e) => return Err(unreachable("lost the connection to CodeShellManager", &e)),
            }
        }
    }
}

/// The app ids (`codeshell`, `codeshell-beta`) with a live instance in the runtime directory, with
/// their pids, sorted. For `csm doctor`: it shows which channel's app is up when this build
/// looks for another one.
pub fn published_apps(runtime: Option<&RuntimeDir>) -> Result<Vec<(String, u32)>, BridgeError> {
    let mut all: Vec<(String, u32)> = scan_runtime(runtime)?.into_iter().map(|r| (r.app, r.pid)).collect();
    all.sort();
    Ok(all)
}

/// The instances published in `runtime`, or with none given in every runtime directory this
/// user's apps may use (`RuntimeDir::resolve_all`: on Linux and macOS it depends on a variable a
/// `csm` started by sudo, cron or ssh may not have). An instance seen twice counts once.
fn scan_runtime(runtime: Option<&RuntimeDir>) -> Result<Vec<InstanceRecord>, BridgeError> {
    let dirs = match runtime {
        Some(d) => vec![d.clone()],
        None => RuntimeDir::resolve_all().map_err(|e| unreachable("could not open the runtime directory", &e))?,
    };
    let mut out: Vec<InstanceRecord> = Vec::new();
    for (i, dir) in dirs.iter().enumerate() {
        match Discovery::scan(dir) {
            Ok(found) => {
                for r in found {
                    if !out.iter().any(|o| o.app == r.app && o.pid == r.pid && o.instance == r.instance) {
                        out.push(r);
                    }
                }
            }
            // The usual directory must be readable; another one that is not is only skipped.
            Err(e) if i == 0 => return Err(unreachable("could not look for CodeShellManager", &e)),
            Err(_) => {}
        }
    }
    Ok(out)
}

/// A second launch of the app: when this user's app already runs on the same state file (and is not
/// a `--clean` one), ask it to show its window (`app.activate`, which restores it from the taskbar
/// or the tray) and answer true, so the new process can exit instead of opening a second window
/// over the same `state.json`. False when none is running or the running one keeps its state
/// elsewhere: start normally.
pub fn activate_running(options: RemoteOptions, state_path: &std::path::Path) -> Result<bool, BridgeError> {
    let Some(mut b) = running_on(options, state_path)? else { return Ok(false) };
    b.with(|c| c.call("app.activate", json!({"from_pid": std::process::id()})))?;
    Ok(true)
}

/// A backend for the real app that keeps `state_path`, when one runs: not a `--clean` one, not one
/// on another file (a second launch would share `state.json` with the app it finds, no other).
fn running_on(options: RemoteOptions, state_path: &std::path::Path) -> Result<Option<RemoteBackend>, BridgeError> {
    let b = RemoteBackend::new(RemoteOptions { start: false, instance: Some(state_path.display().to_string()), ..options });
    let found: Vec<InstanceRecord> = b.scan()?.into_iter().filter(|r| r.app == APP_ID && !is_clean(r)).collect();
    Ok(pick_instance(found, &state_path.display().to_string()).map(|_| b))
}

/// What became of a folder handed to the running app (`codeshell --open-folder`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderHandoff {
    /// No app runs on this state file: start one normally and open the dialog there.
    NotRunning,
    /// The running app took it: its window is in front with the New session dialog open (nothing
    /// is started; the person confirms in the dialog). The text is the app's own words.
    Opened(String),
    /// The running app refused the folder (not a folder, a virtual or device path, gone); it said
    /// so on its window. The text is why.
    Refused(String),
    /// The running app is an older build without the `session_new_dialog` tool: it was asked to
    /// show its window instead (`app.activate`).
    OnlyShown,
}

/// The Explorer entry's second launch: when this user's app already runs on `state_path`, hand it
/// `folder` through the `session_new_dialog` tool (the same tool path the palette and the CLI use,
/// called as `csm` would: `Caller::Cli`), so it opens the New session dialog with the folder
/// filled in. The tool only shows the dialog; it can start nothing. `folder` is the cleaned text
/// (`csm_core::open_folder::clean`): the tool checks it again.
pub fn open_folder_in_running(options: RemoteOptions, state_path: &std::path::Path, folder: &str) -> Result<FolderHandoff, BridgeError> {
    let Some(mut b) = running_on(options, state_path)? else { return Ok(FolderHandoff::NotRunning) };
    match b.call(&Caller::Cli, "session_new_dialog", json!({"folder": folder})) {
        Ok(out) => Ok(FolderHandoff::Opened(out.message)),
        Err(BridgeError::Tool(ToolError::UnknownTool(_))) => {
            b.with(|c| c.call("app.activate", json!({"from_pid": std::process::id()})))?;
            Ok(FolderHandoff::OnlyShown)
        }
        Err(BridgeError::Tool(e)) => Ok(FolderHandoff::Refused(e.to_string())),
        Err(e) => Err(e),
    }
}

impl Backend for RemoteBackend {
    /// A fresh backend with the same options and no connection yet: each concurrent call makes
    /// (and drops) a connection of its own, so one parked on consent blocks nothing else.
    fn fork(&self) -> Option<Box<dyn Backend>> {
        Some(Box::new(RemoteBackend::new(self.options.clone())))
    }

    fn tools(&mut self) -> Result<Vec<ToolInfo>, BridgeError> {
        let v = self.with(|c| c.call(wire::METHOD_TOOLS, json!({})))?;
        let list = v.get("tools").cloned().unwrap_or(Value::Null);
        serde_json::from_value(list).map_err(|e| {
            BridgeError::Unreachable(format!("the app sent a tool list this version of csm cannot read ({e}); update csm and the app together"))
        })
    }

    fn call(&mut self, caller: &Caller, tool: &str, params: Value) -> Result<ToolOutput, BridgeError> {
        let started = Instant::now();
        let submitted = self.with(|c| {
            c.call(wire::METHOD_SUBMIT, json!({"caller": serde_json::to_value(caller).unwrap_or(Value::Null), "tool": tool, "params": params}))
        })?;
        let Some(ticket) = submitted.get("ticket").and_then(Value::as_u64) else {
            return Err(BridgeError::Unreachable("the app did not accept the call".to_string()));
        };
        loop {
            if started.elapsed() >= MAX_CALL {
                return Err(BridgeError::Tool(ToolError::TimedOut(format!("`{tool}` did not finish within {} minutes", MAX_CALL.as_secs() / 60))));
            }
            // Not `live()`: a dead connection here means the ticket is gone with it.
            let Some((client, _)) = self.client.as_mut() else {
                return Err(BridgeError::Unreachable("lost the connection to CodeShellManager while waiting for the result.".to_string()));
            };
            let reply = match client.call(wire::METHOD_WAIT, json!({"ticket": ticket, "timeout_ms": MAX_WAIT_MS})) {
                Ok(v) => v,
                Err(e) => {
                    self.client = None;
                    return Err(unreachable("lost the connection to CodeShellManager while waiting for the result", &e));
                }
            };
            match wire::decode_wait(&reply) {
                Ok(WaitStatus::Pending) => {}
                Ok(WaitStatus::Finished(r)) => return r.map_err(BridgeError::Tool),
                Err(m) => return Err(BridgeError::Unreachable(m)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_ipc::Endpoint;

    #[test]
    fn csm_finds_its_app_in_the_appimage_beside_itself_and_in_applications() {
        let bin = |d: &str| Path::new(d).join(format!("codeshell{}", std::env::consts::EXE_SUFFIX));
        // An AppImage: the image first (its mount goes when csm exits), then the mount.
        let exe = Path::new("/tmp/.mount_CodeSh1/usr/lib/codeshellmanager/csm");
        let image = PathBuf::from("/home/a/CodeShellManager.AppImage");
        let c = app_candidates(exe, None, Some(image.clone()), Some(PathBuf::from("/tmp/.mount_CodeSh1")), None, false);
        assert_eq!(c, vec![image.clone(), bin("/tmp/.mount_CodeSh1/usr/lib/codeshellmanager")]);
        // A csm outside the mount ignores AppImage variables it inherited from a session.
        let c = app_candidates(Path::new("/usr/bin/csm"), None, Some(image), Some(PathBuf::from("/tmp/.mount_CodeSh1")), None, false);
        assert_eq!(c, vec![bin("/usr/bin")]);
        // A csm linked into /usr/local/bin: beside the link, then beside the real file, then the
        // app in Applications (macOS).
        let c = app_candidates(
            Path::new("/usr/local/bin/csm"),
            Some(Path::new("/Applications/CodeShellManager.app/Contents/MacOS/csm")),
            None,
            None,
            Some(Path::new("/Users/a")),
            true,
        );
        let bundle = format!("{}.app", csm_engine::channel::CURRENT.product_name());
        let under =
            |root: &str| Path::new(root).join(&bundle).join("Contents").join("MacOS").join(format!("codeshell{}", std::env::consts::EXE_SUFFIX));
        assert_eq!(c.first(), Some(&bin("/usr/local/bin")));
        assert_eq!(c.get(1), Some(&bin("/Applications/CodeShellManager.app/Contents/MacOS")));
        assert!(c.contains(&under("/Applications")) && c.contains(&under("/Users/a/Applications")), "{c:?}");
    }

    fn record(pid: u32, caps: &[String]) -> InstanceRecord {
        let mut r = InstanceRecord::new(APP_ID, "0", pid, Endpoint::Tcp { port: 1 }).unwrap();
        for c in caps {
            r.add_cap(c).unwrap();
        }
        r
    }

    #[test]
    fn a_bare_csm_only_reaches_the_app_on_the_default_data_folder() {
        let real = Path::new("C:/Users/x/AppData/Roaming/CodeShellManager2/state.json");
        let test_copy = Path::new("C:/temp/csm-test/state.json");
        let found = vec![
            record(100, &[wire::state_cap(real)]),
            // Newer pids: a test copy, a --clean one and an old build that names no state file.
            record(200, &[wire::state_cap(test_copy)]),
            record(300, &[wire::CAP_CLEAN.to_string()]),
            record(400, &[]),
        ];
        assert_eq!(pick_default(found.clone(), Some(real)).map(|r| r.pid), Some(100));
        // The real app is not running: nothing is guessed, and the error lists what is.
        let others: Vec<InstanceRecord> = found.iter().filter(|r| r.pid != 100).cloned().collect();
        assert!(pick_default(others.clone(), Some(real)).is_none());
        let BridgeError::Unreachable(m) = no_default(&others, Some(real)) else { panic!() };
        for want in ["pid 200 (another data folder", "pid 300 (--clean)", "pid 400 (an older build", "--instance <pid>", "CodeShellManager2"] {
            assert!(m.contains(want), "{want} missing: {m}");
        }
        // An isolated csm (CSM_CONFIG_DIR set but empty) has no default.
        assert!(pick_default(found.clone(), None).is_none());
        // Named, each is reachable: by pid, and the test copy by its state file.
        assert_eq!(pick_instance(found.clone(), "300").map(|r| r.pid), Some(300));
        assert_eq!(pick_instance(found.clone(), &test_copy.display().to_string()).map(|r| r.pid), Some(400), "the old build may be it, and is newer");
        assert_eq!(pick_instance(others[..1].to_vec(), &test_copy.display().to_string()).map(|r| r.pid), Some(200));
        // A path never names a --clean instance.
        assert!(pick_instance(vec![record(300, &[wire::CAP_CLEAN.to_string()])], &real.display().to_string()).is_none());
    }
}
