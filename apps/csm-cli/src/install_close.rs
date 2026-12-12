//! `csm installer-close`: what the MSI runs before it checks for files in use (install, upgrade,
//! repair and uninstall), so replacing the files never needs a reboot. Not a tool: it acts on
//! processes outside the app (it runs while the app is going away), the way `csm setup` and
//! `csm doctor` act on things outside it. See docs/release.md, "Upgrading while the app runs".
//!
//! 1. Every instance of THIS channel's app (the IPC app id compiled into this csm, `APP_ID`) whose
//!    exe is in one of the `--dir` folders is asked to quit (`app_quit`), as the person would.
//! 2. It waits, bounded by `--timeout`, until those processes have exited. At 80% of the timeout
//!    it asks once more with `force: true` (the shutdown board's "Force close now": sessions still
//!    exiting are stopped, the state is still saved). An app still running at the end is left
//!    alone: Windows Installer's FilesInUse dialog then names it (no silent reboot request).
//! 3. Windowless helpers that run from those folders and would hold files open are ended:
//!    `csm.exe` always (the MCP servers Claude Code, Codex, Cursor and Claude Desktop start; they
//!    keep no state and their client starts them again on demand), and, only once no app from the
//!    folders is left, the remote windows (`codeshell.exe --remote`, whose sessions live on the
//!    office), the add-on programs and orphaned `OpenConsole.exe` processes.
//! 4. Once no app from the folders is left, it waits (bounded, [`Timing::settle`]) until NO process
//!    from the folders runs any more, ending the helpers above again as they show up. Restart
//!    Manager, at `InstallValidate`, counts every process that still has a file of the folder
//!    mapped, also one that is only exiting (the app's console hosts close after it); a windowless
//!    one there is what made the installer say "a reboot will be required".
//!
//! Channel safety: a process is only ever touched when its image path is inside a `--dir` folder
//! (never by name alone), so a beta installer never closes the stable app or its `csm mcp`
//! servers, and the reverse. A `--clean` or dev build running from elsewhere is never touched.
//! The app itself is never ended: it is asked to quit, or left to the installer.
//!
//! Every run is written to a new log file in the temp folder of the account it runs as
//! ([`log_path`]; never a shared folder, since it may run elevated): the account and integrity it ran as, the
//! runtime folder, the instances, every quit call and its answer, every process seen in the
//! folders, what was ended and what was left.
//!
//! It always exits 0 (except for a usage error): closing is a courtesy that must never fail an
//! install.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::{Arg, ArgAction, ArgMatches, Command};

use crate::run::{EXIT_OK, EXIT_USAGE, Env};

/// The default `--timeout`: a quit closes Claude sessions 4 at a time, each in 2-5 s (at most 15),
/// so 70 sessions take about a minute and a half; this leaves room for slow ones.
pub const DEFAULT_TIMEOUT_SECS: u64 = 240;

/// One running process, as far as this command cares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcInfo {
    pub pid: u32,
    /// The image path. `None` when it cannot be read (another user's process, a protected one):
    /// such a process is never touched.
    pub exe: Option<PathBuf>,
    /// The command line, read only for app processes (to tell a remote window from the app).
    pub remote_window: bool,
}

impl ProcInfo {
    fn describe(&self) -> String {
        let exe = self.exe.as_deref().map(|e| e.display().to_string()).unwrap_or_else(|| "?".into());
        format!("pid {} {exe}{}", self.pid, if self.remote_window { " --remote" } else { "" })
    }
}

/// The processes of the machine. The real one is [`SysProcs`]; tests use a fake.
pub trait Procs {
    /// The running processes whose image is inside one of `dirs` (already normalized).
    fn scan(&mut self, dirs: &[PathBuf]) -> Vec<ProcInfo>;
    /// Ends `pid` at once. False when it could not be ended (gone already, no access).
    fn kill(&mut self, pid: u32) -> bool;
}

/// This channel's running apps, over IPC. The real one is [`IpcLink`]; tests use a fake.
pub trait AppLink {
    /// The pids of this channel's published app instances (any folder; the caller filters).
    fn instances(&mut self) -> Vec<u32>;
    /// Asks the instance `pid` to quit (`app_quit`, with `force`). Returns at once: the call runs
    /// on a thread of its own, because the app answers only once its quit is under way or done.
    fn quit(&mut self, pid: u32, force: bool);
}

/// What one run did, for the log line and the tests.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Report {
    /// App instances asked to quit.
    pub asked: Vec<u32>,
    /// Apps running from the folders that no instance record of this user names: they cannot be
    /// asked to quit (another account's app, or a runtime folder this run cannot see).
    pub unreached: Vec<u32>,
    /// Whether the forced ask was sent.
    pub forced: bool,
    /// App processes from the folders still running at the end (the FilesInUse dialog's to name).
    pub apps_left: Vec<u32>,
    /// Helper processes ended.
    pub ended: Vec<u32>,
    /// Other processes from the folders still running at the end (not the app's; see `apps_left`).
    pub others_left: Vec<u32>,
    /// Whether nothing from the folders ran any more at the end.
    pub settled: bool,
    /// Helpers ended that were started after the sweep began (a client restarting its server).
    pub came_back: Vec<u32>,
}

/// Timings, so tests can run in milliseconds.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub timeout: Duration,
    pub poll: Duration,
    /// While an app is left running: how long the helper sweep keeps looking for new `csm.exe`.
    pub sweep: Duration,
    /// Once no app is left: how long to wait for every process from the folders to be gone.
    pub settle: Duration,
    /// How long nothing may run from the folders before that counts (a client may start its MCP
    /// server again right after it was ended).
    pub quiet: Duration,
}

impl Timing {
    pub fn with_timeout(timeout: Duration) -> Timing {
        Timing { timeout, poll: Duration::from_millis(250), sweep: Duration::from_secs(5), settle: Duration::from_secs(20), quiet: Duration::from_secs(2) }
    }
}

/// `path` without `.` parts and without a trailing separator, lower-cased on Windows (file names
/// there are case-insensitive), so `C:\Program Files\X\.` and `c:\program files\x` compare equal.
/// The MSI passes `"[INSTALLFOLDER]."`: the folder property ends in `\`, and `\"` would escape the
/// closing quote.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    if cfg!(windows) { PathBuf::from(out.to_string_lossy().to_lowercase()) } else { out }
}

/// Whether `exe` sits directly in one of `dirs` (normalized). Only the folder itself: the
/// `samples\` subfolder holds no programs, and a deeper match could be someone else's.
pub fn in_dirs(exe: &Path, dirs: &[PathBuf]) -> bool {
    let Some(parent) = exe.parent() else { return false };
    let parent = normalize(parent);
    dirs.contains(&parent)
}

fn stem(p: &ProcInfo) -> String {
    p.exe.as_deref().and_then(Path::file_stem).map(|s| s.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// The app itself (not a remote window).
fn is_app(p: &ProcInfo) -> bool {
    stem(p) == "codeshell" && !p.remote_window
}

/// A helper that may be ended. `apps_gone`: no app from the folders is running any more.
fn is_helper(p: &ProcInfo, apps_gone: bool) -> bool {
    match stem(p).as_str() {
        // MCP servers (and any other `csm` call): always.
        "csm" => true,
        // Hosted by a running app: only once it is gone, or its sessions would die with them.
        "codeshell" => apps_gone && p.remote_window,
        "csm-session-summary" | "csm-review" | "openconsole" => apps_gone,
        _ => false,
    }
}

/// The processes from the folders as last seen, so the log names each one once when it shows up
/// and once when it is gone.
#[derive(Default)]
struct Seen {
    procs: BTreeMap<u32, String>,
}

impl Seen {
    fn note(&mut self, found: &[ProcInfo], start: Instant, log: &mut dyn FnMut(String)) {
        let now: BTreeMap<u32, String> = found.iter().map(|p| (p.pid, p.describe())).collect();
        let t = start.elapsed().as_secs_f64();
        for (pid, d) in &now {
            if !self.procs.contains_key(pid) {
                log(format!("[{t:.1} s] running from the folder: {d}"));
            }
        }
        for (pid, d) in &self.procs {
            if !now.contains_key(pid) {
                log(format!("[{t:.1} s] gone: {d}"));
            }
        }
        self.procs = now;
    }
}

/// The whole close. `dirs` must already be normalized ([`normalize`]).
pub fn close(dirs: &[PathBuf], timing: Timing, procs: &mut dyn Procs, link: &mut dyn AppLink, log: &mut dyn FnMut(String)) -> Report {
    let me = std::process::id();
    let mut report = Report::default();
    if dirs.is_empty() {
        return report;
    }
    let start = Instant::now();
    let force_at = timing.timeout.mul_f64(0.8);
    let mut seen = Seen::default();
    let scan = |procs: &mut dyn Procs, seen: &mut Seen, log: &mut dyn FnMut(String)| -> Vec<ProcInfo> {
        let found: Vec<ProcInfo> = procs.scan(dirs).into_iter().filter(|p| p.pid != me).collect();
        seen.note(&found, start, log);
        found
    };

    // 1. This channel's instances whose exe is in the folders.
    let found = scan(procs, &mut seen, log);
    let apps: Vec<u32> = found.iter().filter(|p| is_app(p)).map(|p| p.pid).collect();
    let published = link.instances();
    let mut instances: Vec<u32> = published.iter().copied().filter(|pid| apps.contains(pid)).collect();
    instances.sort_unstable();
    instances.dedup();
    report.unreached = apps.iter().copied().filter(|pid| !instances.contains(pid)).collect();
    for pid in &report.unreached {
        log(format!(
            "CodeShellManager (pid {pid}) runs from the folder, but no instance record this run can read names it \
             (published instances of this channel: {published:?}): it cannot be asked to quit. Either it is another \
             account's app, or this run sees another runtime folder than the app's (see the account above)"
        ));
    }
    for &pid in &instances {
        log(format!("asking CodeShellManager (pid {pid}) to quit"));
        link.quit(pid, false);
    }
    report.asked.clone_from(&instances);

    // 2. Wait for them, bounded.
    let mut left = instances.clone();
    while !left.is_empty() {
        let running: Vec<u32> = scan(procs, &mut seen, log).into_iter().filter(is_app).map(|p| p.pid).collect();
        left.retain(|pid| running.contains(pid));
        if left.is_empty() {
            log(format!("[{:.1} s] every app asked has exited", start.elapsed().as_secs_f64()));
            break;
        }
        let elapsed = start.elapsed();
        // Before the timeout check: a slow scan may step over the forcing point straight past the
        // timeout, and the forced ask must still go out (the app may yet finish with it).
        if !report.forced && elapsed >= force_at {
            report.forced = true;
            for &pid in &left {
                log(format!("CodeShellManager (pid {pid}) is still closing; asking it to stop waiting for sessions"));
                link.quit(pid, true);
            }
        }
        if elapsed >= timing.timeout {
            log(format!("[{:.1} s] gave up waiting for {left:?}", elapsed.as_secs_f64()));
            break;
        }
        std::thread::sleep(timing.poll.min(timing.timeout.saturating_sub(elapsed)));
    }

    // 3 and 4. Helpers, in rounds (a client may start a new `csm mcp` right after one is ended),
    // then, once no app is left, everything from the folders until nothing runs from them.
    let sweep_end = Instant::now() + timing.sweep;
    let settle_end = Instant::now() + timing.settle;
    let mut kill_failed: BTreeSet<u32> = BTreeSet::new();
    let mut empty_since: Option<Instant> = None;
    // The processes there when the sweep began: a helper ended later that was not among them was
    // started meanwhile (an MCP client restarting its server).
    let mut at_start: Option<BTreeSet<u32>> = None;
    loop {
        let found = scan(procs, &mut seen, log);
        let first = at_start.get_or_insert_with(|| found.iter().map(|p| p.pid).collect());
        let apps_left: Vec<u32> = found.iter().filter(|p| is_app(p)).map(|p| p.pid).collect();
        let apps_gone = apps_left.is_empty();
        report.apps_left = apps_left;
        let helpers: Vec<&ProcInfo> = found.iter().filter(|p| is_helper(p, apps_gone)).collect();
        let now = Instant::now();
        if apps_gone {
            if found.is_empty() {
                report.others_left.clear();
                let since = *empty_since.get_or_insert(now);
                if now.duration_since(since) >= timing.quiet || now >= settle_end {
                    report.settled = true;
                    break;
                }
                std::thread::sleep(timing.poll);
                continue;
            }
            empty_since = None;
            report.others_left = found.iter().map(|p| p.pid).collect();
            if now >= settle_end {
                for p in &found {
                    log(format!("still running from the folder after {:.1} s: {}", timing.settle.as_secs_f64(), p.describe()));
                }
                break;
            }
        } else if helpers.is_empty() || now >= sweep_end {
            break;
        }
        for p in helpers {
            if procs.kill(p.pid) {
                if !report.ended.contains(&p.pid) {
                    log(format!("[{:.1} s] ended {}", start.elapsed().as_secs_f64(), p.describe()));
                    report.ended.push(p.pid);
                    if !first.contains(&p.pid) {
                        report.came_back.push(p.pid);
                    }
                }
            } else if kill_failed.insert(p.pid) {
                log(format!("[{:.1} s] could not end {} (no access, or exiting already)", start.elapsed().as_secs_f64(), p.describe()));
            }
        }
        std::thread::sleep(timing.poll);
    }
    for pid in &report.apps_left {
        log(format!("CodeShellManager (pid {pid}) is still running; the installer will ask about it"));
    }
    if !report.came_back.is_empty() {
        log(format!(
            "{} helper(s) were started again while this ran ({:?}): a client (an MCP client restarting `csm mcp`) may start \
             one again after this returns, and the installer would then find it holding a file",
            report.came_back.len(),
            report.came_back
        ));
    }
    log(format!(
        "[{:.1} s] {}",
        start.elapsed().as_secs_f64(),
        if report.settled { "nothing runs from the folders any more" } else { "processes still run from the folders (above)" }
    ));
    report
}

/// The real processes, through `sysinfo` (no `unsafe` here).
pub struct SysProcs {
    sys: sysinfo::System,
}

impl SysProcs {
    pub fn new() -> Option<SysProcs> {
        sysinfo::System::new_with_specifics(sysinfo::RefreshKind::nothing()).ok().map(|sys| SysProcs { sys })
    }

    /// How many processes of the last scan had an image path this run cannot read (another
    /// account's or protected processes when it is not elevated): those are never touched, and
    /// may include the app's.
    pub fn unreadable(&self) -> usize {
        self.sys.processes().values().filter(|p| p.exe().is_none()).count()
    }
}

impl Procs for SysProcs {
    fn scan(&mut self, dirs: &[PathBuf]) -> Vec<ProcInfo> {
        use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, UpdateKind};
        self.sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing().with_exe(UpdateKind::Always));
        let ours: Vec<sysinfo::Pid> =
            self.sys.processes().iter().filter(|(_, p)| p.exe().is_some_and(|e| in_dirs(e, dirs))).map(|(pid, _)| *pid).collect();
        if ours.is_empty() {
            return Vec::new();
        }
        // The command line only for these few (reading it is the slow part).
        self.sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&ours),
            false,
            ProcessRefreshKind::nothing().with_exe(UpdateKind::Always).with_cmd(UpdateKind::Always),
        );
        ours.iter()
            .filter_map(|pid| self.sys.process(*pid))
            .filter(|p| p.exe().is_some_and(|e| in_dirs(e, dirs)))
            .map(|p| ProcInfo {
                pid: p.pid().as_u32(),
                exe: p.exe().map(Path::to_path_buf),
                remote_window: p.cmd().iter().any(|a| a == "--remote" || a.to_string_lossy().starts_with("--remote=")),
            })
            .collect()
    }

    fn kill(&mut self, pid: u32) -> bool {
        self.sys.process(sysinfo::Pid::from_u32(pid)).is_some_and(sysinfo::Process::kill)
    }
}

/// The real link: the instance records in the person's runtime folder, and `app_quit` over IPC.
/// It writes what it finds, and every answer, to the log.
pub struct IpcLink {
    runtime: Option<csm_mcp::RuntimeDir>,
    log: Logger,
}

impl IpcLink {
    /// `override_dir` is `CSM_RUNTIME_DIR` (tests). Otherwise the runtime folder comes from the
    /// known-folder API for this process's user, not from `%LOCALAPPDATA%`: an installer's custom
    /// action may run with the installer service's environment, where that names the system profile.
    pub fn new(override_dir: Option<&Path>, log: Logger) -> IpcLink {
        let dir = match override_dir {
            Some(d) => Some(d.to_path_buf()),
            None if cfg!(windows) => dirs::data_local_dir().map(|d| d.join("Craft").join("run")),
            None => None,
        };
        let runtime = match &dir {
            Some(d) => csm_mcp::RuntimeDir::at(d.clone()).map_err(|e| format!("{}: {e}", d.display())),
            None => csm_mcp::RuntimeDir::resolve().map_err(|e| format!("(default): {e}")),
        };
        let runtime = match runtime {
            Ok(rt) => {
                log.line(&format!("runtime folder: {}", rt.path().display()));
                Some(rt)
            }
            Err(e) => {
                log.line(&format!("runtime folder unusable, no app can be asked to quit: {e}"));
                None
            }
        };
        IpcLink { runtime, log }
    }
}

impl AppLink for IpcLink {
    fn instances(&mut self) -> Vec<u32> {
        let Some(rt) = &self.runtime else { return Vec::new() };
        match csm_mcp::published_apps(Some(rt)) {
            Ok(all) => {
                self.log.line(&format!("instance records: {all:?} (this channel's app id: {})", csm_mcp::APP_ID));
                all.into_iter().filter(|(app, _)| app == csm_mcp::APP_ID).map(|(_, pid)| pid).collect()
            }
            Err(e) => {
                self.log.line(&format!("cannot read the instance records: {e}"));
                Vec::new()
            }
        }
    }

    fn quit(&mut self, pid: u32, force: bool) {
        let options = csm_mcp::RemoteOptions { runtime: self.runtime.clone(), instance: Some(pid.to_string()), ..Default::default() };
        let log = self.log.clone();
        let spawned = std::thread::Builder::new().name("csm-installer-quit".into()).spawn(move || {
            use csm_mcp::Backend;
            let t = Instant::now();
            let mut backend = csm_mcp::RemoteBackend::new(options);
            let answer = match backend.call(&csm_engine::Caller::Cli, "app_quit", serde_json::json!({"force": force})) {
                Ok(_) => "ok".to_string(),
                Err(e) => format!("error: {e}"),
            };
            log.line(&format!("app_quit (pid {pid}, force {force}) answered after {:.1} s: {answer}", t.elapsed().as_secs_f64()));
        });
        if let Err(e) = spawned {
            self.log.line(&format!("app_quit (pid {pid}) not sent, no thread: {e}"));
        }
    }
}

/// Where a run's log goes (SEC-82): a NEW file in the temp folder of the account the helper runs
/// as (`%TEMP%`; `C:\Windows\Temp` for the installer service or SYSTEM), named
/// `csm-installer-close-<UTC time>-<pid>-<random>.log`. Never a folder a standard user can make or
/// own, such as one under `%ProgramData%`: the MSI runs this helper elevated (winget, Chocolatey,
/// Intune), and a folder another user owns can be swapped for a junction between any check and
/// the open, which turns the log into an elevated write to any file. The name is unguessable and
/// the file is made with `create_new` (an existing name, link or hard link, is never opened), so
/// nothing can be planted in its place; nothing is renamed or rotated. `None` for a relative temp
/// path (a broken environment).
pub fn log_path(temp: &Path, since_epoch: Duration, pid: u32, nonce: u64) -> Option<PathBuf> {
    if !temp.is_absolute() {
        return None;
    }
    let stamp: String = utc_stamp(since_epoch).chars().take(19).filter(char::is_ascii_digit).collect();
    Some(temp.join(format!("csm-installer-close-{stamp}-{pid}-{nonce:016x}.log")))
}

/// 64 unpredictable bits without a random-number crate: std's `RandomState` keys come from the
/// operating system's random source.
fn nonce() -> u64 {
    use std::hash::{BuildHasher as _, Hasher as _};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos());
    h.finish()
}

/// This run's log file in `temp` ([`log_path`]).
pub fn default_log(temp: &Path) -> Option<PathBuf> {
    log_path(temp, SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default(), std::process::id(), nonce())
}

/// Opens the log. `fresh`: the file must not exist yet (the default log). Otherwise (`--log FILE`,
/// a file the person named) it is appended to, made if missing. Never makes a folder, and on
/// Windows never follows a link in place of the file.
fn open_log(path: &Path, fresh: bool) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    if fresh {
        options.write(true).create_new(true);
    } else {
        options.append(true).create(true);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_FLAG_OPEN_REPARSE_POINT: a link in place of the file is not followed.
        options.custom_flags(0x0020_0000);
    }
    options.open(path)
}

/// `secs` since the Unix epoch as `YYYY-MM-DD HH:MM:SS.mmmZ` (UTC), without a date crate.
pub fn utc_stamp(since_epoch: Duration) -> String {
    let secs = since_epoch.as_secs();
    let ms = since_epoch.subsec_millis();
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let rem = secs % 86_400;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{ms:03}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// The run's log ([`log_path`], or `--log FILE`), shared with the quit threads. Lines also go to
/// stdout. A log that cannot be written is never an error.
#[derive(Clone)]
pub struct Logger {
    inner: Arc<Mutex<(Option<std::fs::File>, Option<PathBuf>)>>,
}

impl Logger {
    /// `fresh`: see [`open_log`]. The second value says why no file is written, if none is.
    pub fn open(path: Option<&Path>, fresh: bool) -> (Logger, Option<String>) {
        let none = |why: String| (Logger { inner: Arc::new(Mutex::new((None, None))) }, Some(why));
        let Some(path) = path else { return none("no usable temp folder; logging to stdout only".into()) };
        match open_log(path, fresh) {
            Ok(f) => (Logger { inner: Arc::new(Mutex::new((Some(f), Some(path.to_path_buf())))) }, None),
            Err(e) => none(format!("cannot write {}: {e}", path.display())),
        }
    }

    pub fn path(&self) -> Option<PathBuf> {
        self.inner.lock().ok().and_then(|g| g.1.clone())
    }

    pub fn line(&self, text: &str) {
        let stamp = utc_stamp(SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default());
        let line = format!("{stamp} [{}] {text}", std::process::id());
        println!("{line}");
        if let Ok(mut g) = self.inner.lock()
            && let Some(f) = g.0.as_mut()
        {
            let _ = writeln!(f, "{line}");
        }
    }
}

/// Who this runs as: account, integrity level, whether the Administrators group is active, and
/// the environment the installer gave it. Read with `whoami.exe` (System32, full path, fixed
/// arguments) rather than token calls, which would need `unsafe` here.
#[cfg(windows)]
fn identity() -> Vec<String> {
    let mut out = Vec::new();
    let root = std::env::var_os("SystemRoot").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let whoami = root.join("System32").join("whoami.exe");
    // No console window (this has none of its own when the installer starts it), and bounded.
    let run = |args: &[&str]| -> String {
        csm_engine::proc::capture(&whoami, args, Duration::from_secs(10)).map_or_else(|| "(whoami did not run)".to_string(), |c| c.text())
    };
    out.push(format!("account: {}", run(&["/user", "/fo", "csv", "/nh"]).trim()));
    let groups = run(&["/groups", "/fo", "csv", "/nh"]);
    let label = groups.lines().find(|l| l.contains("S-1-16-")).map(|l| l.split(',').next().unwrap_or("").trim_matches('"').to_string());
    out.push(format!("integrity: {}", label.unwrap_or_else(|| "unknown".into())));
    let admins = groups.lines().find(|l| l.contains("S-1-5-32-544"));
    out.push(format!(
        "administrators group: {}",
        match admins {
            Some(l) if l.contains("Deny only") || l.contains("deny only") => "member, not active (not elevated)",
            Some(_) => "active (elevated)",
            None => "not a member",
        }
    ));
    let env = ["USERNAME", "USERDOMAIN", "USERPROFILE", "LOCALAPPDATA", "TEMP", "SESSIONNAME"]
        .iter()
        .map(|k| format!("{k}={}", std::env::var_os(k).map(|v| v.to_string_lossy().into_owned()).unwrap_or_default()))
        .collect::<Vec<_>>()
        .join(" ");
    out.push(format!("environment: {env}"));
    out
}

#[cfg(not(windows))]
fn identity() -> Vec<String> {
    vec![format!("environment: USER={}", std::env::var("USER").unwrap_or_default())]
}

/// The subcommand. Hidden from `csm --help`: it is the installer's, not the person's.
pub fn command() -> Command {
    Command::new("installer-close")
        .hide(true)
        .about("Used by the installer: ask this channel's app running from DIR to quit, wait for it (bounded), and end csm.exe MCP servers and other helpers running from DIR")
        .arg(Arg::new("dir").long("dir").value_name("DIR").action(ArgAction::Append).required(true).help("An install folder (repeatable). Only processes whose exe is in one of these are touched"))
        .arg(
            Arg::new("timeout")
                .long("timeout")
                .value_name("SECS")
                .value_parser(clap::value_parser!(u64).range(1..=3600))
                .help("The longest wait for the app to quit (default 240). Never an error: whatever still runs is left to the installer"),
        )
        .arg(
            Arg::new("log")
                .long("log")
                .value_name("FILE")
                .help("Append the log to this file instead of a new %TEMP%\\csm-installer-close-*.log"),
        )
}

/// The windowless helper the MSI runs (`csm-installer-close.exe`, a GUI-subsystem program, so no
/// console window opens): `argv` is the program name followed by exactly what
/// `csm installer-close` takes. It has no console, so a usage error goes to the log as well.
pub fn run_standalone(argv: &[String], env: &Env) -> i32 {
    match command().try_get_matches_from(argv) {
        Ok(m) => run(&m, env),
        Err(e) => {
            let (log, _) = Logger::open(default_log(&std::env::temp_dir()).as_deref(), true);
            log.line(&format!("csm-installer-close: bad arguments {:?}: {}", argv.get(1..).unwrap_or_default(), e.render()));
            if e.use_stderr() { EXIT_USAGE } else { EXIT_OK }
        }
    }
}

pub(crate) fn run(m: &ArgMatches, env: &Env) -> i32 {
    let dirs: Vec<PathBuf> =
        m.get_many::<String>("dir").map(|v| v.filter(|s| !s.trim().is_empty()).map(|s| normalize(Path::new(s.trim()))).collect()).unwrap_or_default();
    if dirs.is_empty() {
        eprintln!("error: installer-close needs --dir");
        return EXIT_USAGE;
    }
    let (log, problem) = match m.get_one::<String>("log") {
        Some(f) => Logger::open(Some(Path::new(f)), false),
        None => Logger::open(default_log(&std::env::temp_dir()).as_deref(), true),
    };
    let started = Instant::now();
    log.line(&format!(
        "installer-close {} (app id {}) from {} starts; folders {dirs:?}",
        env!("CARGO_PKG_VERSION"),
        csm_mcp::APP_ID,
        std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_default()
    ));
    if let Some(p) = problem {
        log.line(&p);
    }
    for l in identity() {
        log.line(&l);
    }
    log.line(&format!("known-folder local app data: {:?}", dirs::data_local_dir()));
    let secs = m.get_one::<u64>("timeout").copied().unwrap_or(DEFAULT_TIMEOUT_SECS);
    let Some(mut procs) = SysProcs::new() else {
        log.line("cannot list processes; nothing closed");
        return EXIT_OK;
    };
    let mut link = IpcLink::new(env.runtime_dir.as_deref(), log.clone());
    let report = close(&dirs, Timing::with_timeout(Duration::from_secs(secs)), &mut procs, &mut link, &mut |line| log.line(&line));
    let unreadable = procs.unreadable();
    if unreadable > 0 {
        log.line(&format!("{unreadable} process(es) on this machine have an image path this run cannot read; any of them is left alone"));
    }
    log.line(&format!(
        "installer-close: asked {} app(s) to quit{}, {} app(s) not reachable, ended {} helper(s) ({} started again meanwhile), {} app(s) and {} other process(es) still running from the folders; {:.1} s",
        report.asked.len(),
        if report.forced { " (forced)" } else { "" },
        report.unreached.len(),
        report.ended.len(),
        report.came_back.len(),
        report.apps_left.len(),
        report.others_left.len(),
        started.elapsed().as_secs_f64()
    ));
    EXIT_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn p(pid: u32, exe: &str) -> ProcInfo {
        ProcInfo { pid, exe: Some(PathBuf::from(exe)), remote_window: false }
    }

    /// Processes that exit after a number of scans (None: never), and are killable. A killed
    /// process can stay listed for some scans (`linger`), as an exiting process does on Windows.
    #[derive(Default)]
    struct Fake {
        procs: BTreeMap<u32, (ProcInfo, Option<u32>)>,
        killed: Vec<u32>,
        unkillable: Vec<u32>,
        linger: u32,
        /// A process that appears after this many scans (a client restarting its MCP server).
        later: Vec<(u32, ProcInfo, Option<u32>)>,
        scans: u32,
    }

    impl Fake {
        fn add(&mut self, info: ProcInfo, exits_after_scans: Option<u32>) {
            self.procs.insert(info.pid, (info, exits_after_scans));
        }
    }

    impl Procs for Fake {
        fn scan(&mut self, dirs: &[PathBuf]) -> Vec<ProcInfo> {
            self.scans += 1;
            let scans = self.scans;
            let (due, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.later).into_iter().partition(|(at, _, _)| *at <= scans);
            self.later = rest;
            for (_, info, exits) in due {
                self.add(info, exits);
            }
            let mut out = Vec::new();
            self.procs.retain(|_, (_, left)| !matches!(left, Some(0)));
            for (info, left) in self.procs.values_mut() {
                if let Some(n) = left {
                    *n -= 1;
                }
                if info.exe.as_deref().is_some_and(|e| in_dirs(e, dirs)) {
                    out.push(info.clone());
                }
            }
            out
        }
        fn kill(&mut self, pid: u32) -> bool {
            self.killed.push(pid);
            if self.unkillable.contains(&pid) {
                return false;
            }
            if self.linger > 0 {
                return match self.procs.get_mut(&pid) {
                    Some((_, left)) => {
                        if left.is_none() {
                            *left = Some(self.linger);
                        }
                        true
                    }
                    None => false,
                };
            }
            self.procs.remove(&pid).is_some()
        }
    }

    #[derive(Default)]
    struct Link {
        instances: Vec<u32>,
        quits: Vec<(u32, bool)>,
    }

    impl AppLink for Link {
        fn instances(&mut self) -> Vec<u32> {
            self.instances.clone()
        }
        fn quit(&mut self, pid: u32, force: bool) {
            self.quits.push((pid, force));
        }
    }

    const STABLE: &str = r"C:\Program Files\umage.ai\CodeShellManager";
    const BETA: &str = r"C:\Program Files\umage.ai\CodeShellManager Beta";

    fn exe(dir: &str, name: &str) -> String {
        format!(r"{dir}\{name}")
    }

    fn fast(timeout_ms: u64) -> Timing {
        Timing { timeout: Duration::from_millis(timeout_ms), poll: Duration::from_millis(5), sweep: Duration::from_millis(200), settle: Duration::from_millis(400), quiet: Duration::from_millis(50) }
    }

    fn dirs(d: &[&str]) -> Vec<PathBuf> {
        d.iter().map(|s| normalize(Path::new(s))).collect()
    }

    #[cfg(windows)]
    #[test]
    fn the_msi_folder_form_matches_the_exe_folder() {
        // "[INSTALLFOLDER]." as the MSI passes it, against an exe path in another case.
        let d = dirs(&[r"C:\Program Files\umage.ai\CodeShellManager\."]);
        assert!(in_dirs(Path::new(r"c:\program files\UMAGE.AI\CodeShellManager\csm.exe"), &d));
        assert!(!in_dirs(Path::new(r"C:\Program Files\umage.ai\CodeShellManager Beta\csm.exe"), &d));
        assert!(!in_dirs(Path::new(r"C:\Program Files\umage.ai\CodeShellManager\samples\csm.exe"), &d));
        assert!(!in_dirs(Path::new(r"C:\Program Files\umage.ai\csm.exe"), &d));
    }

    #[test]
    fn quits_the_app_waits_for_it_then_ends_the_helpers() {
        let mut f = Fake::default();
        f.add(p(10, &exe(STABLE, "codeshell.exe")), Some(5));
        f.add(p(11, &exe(STABLE, "csm.exe")), None);
        f.add(p(12, &exe(STABLE, "OpenConsole.exe")), None);
        f.add(ProcInfo { pid: 13, exe: Some(PathBuf::from(exe(STABLE, "codeshell.exe"))), remote_window: true }, None);
        let mut link = Link { instances: vec![10], ..Default::default() };
        let r = close(&dirs(&[STABLE]), fast(5_000), &mut f, &mut link, &mut |_| {});
        assert_eq!(link.quits, vec![(10, false)]);
        assert_eq!(r.asked, vec![10]);
        assert!(!r.forced);
        assert!(r.apps_left.is_empty());
        assert!(r.settled);
        let mut ended = r.ended.clone();
        ended.sort_unstable();
        assert_eq!(ended, vec![11, 12, 13]);
    }

    #[test]
    fn never_touches_another_channels_processes() {
        let mut f = Fake::default();
        // The beta's app, MCP server and console host, all with the same file names.
        f.add(p(20, &exe(BETA, "codeshell.exe")), None);
        f.add(p(21, &exe(BETA, "csm.exe")), None);
        f.add(p(22, &exe(BETA, "OpenConsole.exe")), None);
        // A dev build anywhere else.
        f.add(p(23, r"C:\src\csm\target\debug\csm.exe"), None);
        f.add(p(30, &exe(STABLE, "csm.exe")), None);
        // Even if the beta app's pid were among this channel's instances, it is not in the folder.
        let mut link = Link { instances: vec![20], ..Default::default() };
        let r = close(&dirs(&[STABLE]), fast(200), &mut f, &mut link, &mut |_| {});
        assert!(link.quits.is_empty());
        assert_eq!(r.ended, vec![30]);
        assert_eq!(f.killed, vec![30]);
        assert!(r.settled);
        for pid in [20, 21, 22, 23] {
            assert!(f.procs.contains_key(&pid), "pid {pid} was touched");
        }
    }

    #[test]
    fn a_slow_app_is_forced_then_left_to_the_installer_and_its_sessions_kept() {
        let mut f = Fake::default();
        f.add(p(10, &exe(STABLE, "codeshell.exe")), None);
        f.add(p(11, &exe(STABLE, "csm.exe")), None);
        f.add(p(12, &exe(STABLE, "OpenConsole.exe")), None);
        f.add(p(14, &exe(STABLE, "csm-review.exe")), None);
        let mut link = Link { instances: vec![10], ..Default::default() };
        let t0 = Instant::now();
        let r = close(&dirs(&[STABLE]), fast(300), &mut f, &mut link, &mut |_| {});
        assert!(t0.elapsed() >= Duration::from_millis(300));
        assert!(t0.elapsed() < Duration::from_secs(5));
        assert_eq!(link.quits, vec![(10, false), (10, true)]);
        assert!(r.forced);
        assert_eq!(r.apps_left, vec![10]);
        assert!(!r.settled);
        // The app is never killed; its console hosts and add-ons stay with it. The MCP server goes.
        assert_eq!(f.killed, vec![11]);
    }

    #[test]
    fn an_app_that_ipc_cannot_reach_is_named_not_waited_for_and_never_ended() {
        let mut f = Fake::default();
        // Running from the folder, but no record (another user's app, or an unreachable one).
        f.add(p(10, &exe(STABLE, "codeshell.exe")), None);
        f.add(p(12, &exe(STABLE, "OpenConsole.exe")), None);
        let mut link = Link::default();
        let mut lines = Vec::new();
        let t0 = Instant::now();
        let r = close(&dirs(&[STABLE]), fast(10_000), &mut f, &mut link, &mut |l| lines.push(l));
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert!(r.asked.is_empty());
        assert_eq!(r.unreached, vec![10]);
        assert_eq!(r.apps_left, vec![10]);
        assert!(f.killed.is_empty());
        assert!(lines.iter().any(|l| l.contains("pid 10") && l.contains("cannot be asked to quit")), "{lines:#?}");
    }

    #[test]
    fn once_the_app_is_gone_it_waits_until_nothing_runs_from_the_folder() {
        let mut f = Fake::default();
        // The app exits after a few scans; a console host and an unknown program from the folder
        // take a while longer to go on their own.
        f.add(p(10, &exe(STABLE, "codeshell.exe")), Some(3));
        f.add(p(15, &exe(STABLE, "something-new.exe")), Some(12));
        f.add(p(12, &exe(STABLE, "OpenConsole.exe")), None);
        // Ended processes stay listed for a few scans, as exiting ones do.
        f.linger = 4;
        let mut link = Link { instances: vec![10], ..Default::default() };
        let r = close(&dirs(&[STABLE]), fast(5_000), &mut f, &mut link, &mut |_| {});
        assert!(r.settled, "{r:?}");
        assert!(r.others_left.is_empty());
        assert!(f.procs.is_empty() || f.scan(&dirs(&[STABLE])).is_empty());
        // Unknown programs are waited for, never ended.
        assert!(!f.killed.contains(&15));
        assert!(f.killed.contains(&12));
    }

    #[test]
    fn a_helper_that_comes_back_after_the_app_is_gone_is_ended_again() {
        let mut f = Fake::default();
        f.add(p(10, &exe(STABLE, "codeshell.exe")), Some(2));
        f.add(p(11, &exe(STABLE, "csm.exe")), None);
        // A client starts its MCP server again, twice.
        f.later = vec![(6, p(21, &exe(STABLE, "csm.exe")), None), (9, p(31, &exe(STABLE, "csm.exe")), None)];
        let mut link = Link { instances: vec![10], ..Default::default() };
        let r = close(&dirs(&[STABLE]), Timing { quiet: Duration::from_millis(600), settle: Duration::from_secs(3), ..fast(5_000) }, &mut f, &mut link, &mut |_| {});
        assert!(r.settled);
        for pid in [11, 21, 31] {
            assert!(r.ended.contains(&pid), "{pid} not ended: {r:?}");
        }
        // The two restarted ones are named as such; the one there from the start is not.
        assert_eq!(r.came_back, vec![21, 31]);
    }

    #[test]
    fn something_that_never_goes_is_reported_after_the_settle_time() {
        let mut f = Fake::default();
        f.add(p(10, &exe(STABLE, "codeshell.exe")), Some(1));
        f.add(p(15, &exe(STABLE, "something-new.exe")), None);
        f.add(p(12, &exe(STABLE, "OpenConsole.exe")), None);
        f.unkillable = vec![12];
        let mut link = Link { instances: vec![10], ..Default::default() };
        let mut lines = Vec::new();
        let t0 = Instant::now();
        let r = close(&dirs(&[STABLE]), fast(5_000), &mut f, &mut link, &mut |l| lines.push(l));
        let took = t0.elapsed();
        assert!(took >= Duration::from_millis(400) && took < Duration::from_secs(3), "{took:?}");
        assert!(!r.settled);
        let mut left = r.others_left.clone();
        left.sort_unstable();
        assert_eq!(left, vec![12, 15]);
        assert!(!f.killed.contains(&15));
        assert_eq!(lines.iter().filter(|l| l.contains("could not end")).count(), 1, "{lines:#?}");
        assert!(lines.iter().any(|l| l.contains("still running from the folder") && l.contains("something-new.exe")));
    }

    #[test]
    fn every_folder_given_is_covered_and_this_process_is_spared() {
        let old = r"C:\Program Files\umage\CodeShellManager";
        let mut f = Fake::default();
        f.add(p(40, &exe(old, "csm.exe")), None);
        f.add(p(std::process::id(), &exe(STABLE, "csm.exe")), None);
        let mut link = Link::default();
        let r = close(&dirs(&[STABLE, old]), fast(100), &mut f, &mut link, &mut |_| {});
        assert_eq!(r.ended, vec![40]);
        assert!(r.settled);
        assert!(!f.killed.contains(&std::process::id()));
    }

    #[test]
    fn no_folder_does_nothing() {
        let mut f = Fake::default();
        f.add(p(11, &exe(STABLE, "csm.exe")), None);
        let r = close(&[], fast(100), &mut f, &mut Link::default(), &mut |_| {});
        assert_eq!(r, Report::default());
        assert!(f.killed.is_empty());
    }

    #[test]
    fn the_log_is_a_new_unguessable_file_in_temp() {
        let at = Duration::from_millis(1_796_661_675_250);
        if cfg!(windows) {
            assert_eq!(
                log_path(Path::new(r"C:\Windows\Temp"), at, 42, 0xabc),
                Some(PathBuf::from(r"C:\Windows\Temp\csm-installer-close-20261207164115-42-0000000000000abc.log"))
            );
        }
        // Directly in the temp folder: never a folder this makes, never ProgramData.
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(log_path(tmp.path(), at, 42, 1).unwrap().parent(), Some(tmp.path()));
        // A relative value (a broken environment) is skipped.
        assert_eq!(log_path(Path::new("tmp"), at, 42, 1), None);
        // Two runs get different names.
        assert_ne!(default_log(tmp.path()), default_log(tmp.path()));
    }

    #[test]
    fn the_default_log_never_opens_an_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        // A file planted under the name (or a hard link to another file) is not written through.
        let planted = tmp.path().join("csm-installer-close-x.log");
        std::fs::write(&planted, b"planted").unwrap();
        let (log, problem) = Logger::open(Some(&planted), true);
        assert!(problem.is_some());
        assert_eq!(log.path(), None);
        log.line("one");
        assert_eq!(std::fs::read(&planted).unwrap(), b"planted");
        // No folder is made for it.
        let (log, problem) = Logger::open(Some(&tmp.path().join("made").join("x.log")), true);
        assert!(problem.is_some() && log.path().is_none());
        assert!(!tmp.path().join("made").exists());
        // A fresh name is made and written.
        let fresh = default_log(tmp.path()).unwrap();
        let (log, problem) = Logger::open(Some(&fresh), true);
        assert!(problem.is_none());
        log.line("two");
        drop(log);
        assert!(std::fs::read_to_string(&fresh).unwrap().contains("] two"));
    }

    #[test]
    fn a_named_log_is_appended_to() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("close.log");
        for word in ["one", "two"] {
            let (log, problem) = Logger::open(Some(&path), false);
            assert!(problem.is_none());
            log.line(word);
        }
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("] one") && text.contains("] two"), "{text}");
    }

    #[test]
    fn utc_stamps() {
        assert_eq!(utc_stamp(Duration::from_millis(0)), "1970-01-01 00:00:00.000Z");
        // 2026-12-07 16:41:15.250 UTC
        assert_eq!(utc_stamp(Duration::from_millis(1_796_661_675_250)), "2026-12-07 16:41:15.250Z");
        assert_eq!(utc_stamp(Duration::from_secs(951_782_400)), "2000-02-29 00:00:00.000Z");
    }
}
