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
//!
//! Channel safety: a process is only ever touched when its image path is inside a `--dir` folder
//! (never by name alone), so a beta installer never closes the stable app or its `csm mcp`
//! servers, and the reverse. A `--clean` or dev build running from elsewhere is never touched.
//!
//! It always exits 0 (except for a usage error): closing is a courtesy that must never fail an
//! install.

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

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
    /// Whether the forced ask was sent.
    pub forced: bool,
    /// App processes from the folders still running at the end (the FilesInUse dialog's to name).
    pub apps_left: Vec<u32>,
    /// Helper processes ended.
    pub ended: Vec<u32>,
}

/// Timings, so tests can run in milliseconds.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub timeout: Duration,
    pub poll: Duration,
    /// How long the helper sweep keeps looking for new or surviving helpers.
    pub sweep: Duration,
}

impl Timing {
    pub fn with_timeout(timeout: Duration) -> Timing {
        Timing { timeout, poll: Duration::from_millis(250), sweep: Duration::from_secs(5) }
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

/// The whole close. `dirs` must already be normalized ([`normalize`]).
pub fn close(dirs: &[PathBuf], timing: Timing, procs: &mut dyn Procs, link: &mut dyn AppLink, log: &mut dyn FnMut(String)) -> Report {
    let me = std::process::id();
    let mut report = Report::default();
    if dirs.is_empty() {
        return report;
    }
    let start = Instant::now();
    let force_at = timing.timeout.mul_f64(0.8);

    // 1. This channel's instances whose exe is in the folders.
    let apps: Vec<u32> = procs.scan(dirs).into_iter().filter(|p| p.pid != me && is_app(p)).map(|p| p.pid).collect();
    let mut instances: Vec<u32> = link.instances().into_iter().filter(|pid| apps.contains(pid)).collect();
    instances.sort_unstable();
    instances.dedup();
    for &pid in &instances {
        log(format!("asking CodeShellManager (pid {pid}) to quit"));
        link.quit(pid, false);
    }
    report.asked.clone_from(&instances);

    // 2. Wait for them, bounded.
    let mut left = instances.clone();
    while !left.is_empty() {
        let running: Vec<u32> = procs.scan(dirs).into_iter().filter(is_app).map(|p| p.pid).collect();
        left.retain(|pid| running.contains(pid));
        if left.is_empty() {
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
            break;
        }
        std::thread::sleep(timing.poll.min(timing.timeout.saturating_sub(elapsed)));
    }

    // 3. Helpers, in rounds: a client may start a new `csm mcp` right after one is ended.
    let sweep_end = Instant::now() + timing.sweep;
    loop {
        let found = procs.scan(dirs);
        let apps_left: Vec<u32> = found.iter().filter(|p| p.pid != me && is_app(p)).map(|p| p.pid).collect();
        let apps_gone = apps_left.is_empty();
        report.apps_left = apps_left;
        let helpers: Vec<&ProcInfo> = found.iter().filter(|p| p.pid != me && is_helper(p, apps_gone)).collect();
        if helpers.is_empty() || Instant::now() >= sweep_end {
            break;
        }
        for p in helpers {
            if procs.kill(p.pid) && !report.ended.contains(&p.pid) {
                log(format!("ended {} (pid {})", p.exe.as_deref().map(Path::display).map(|d| d.to_string()).unwrap_or_default(), p.pid));
                report.ended.push(p.pid);
            }
        }
        std::thread::sleep(timing.poll);
    }
    for pid in &report.apps_left {
        log(format!("CodeShellManager (pid {pid}) is still running; the installer will ask about it"));
    }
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
pub struct IpcLink {
    runtime: Option<csm_mcp::RuntimeDir>,
}

impl IpcLink {
    /// `override_dir` is `CSM_RUNTIME_DIR` (tests). Otherwise the runtime folder comes from the
    /// known-folder API for this process's user, not from `%LOCALAPPDATA%`: an installer's custom
    /// action may run with the installer service's environment, where that names the system profile.
    pub fn new(override_dir: Option<&Path>) -> IpcLink {
        let dir = match override_dir {
            Some(d) => Some(d.to_path_buf()),
            None if cfg!(windows) => dirs::data_local_dir().map(|d| d.join("Craft").join("run")),
            None => None,
        };
        let runtime = match dir {
            Some(d) => csm_mcp::RuntimeDir::at(d).ok(),
            None => csm_mcp::RuntimeDir::resolve().ok(),
        };
        IpcLink { runtime }
    }
}

impl AppLink for IpcLink {
    fn instances(&mut self) -> Vec<u32> {
        let Some(rt) = &self.runtime else { return Vec::new() };
        csm_mcp::published_apps(Some(rt)).unwrap_or_default().into_iter().filter(|(app, _)| app == csm_mcp::APP_ID).map(|(_, pid)| pid).collect()
    }

    fn quit(&mut self, pid: u32, force: bool) {
        let options = csm_mcp::RemoteOptions { runtime: self.runtime.clone(), instance: Some(pid.to_string()), ..Default::default() };
        let _ = std::thread::Builder::new().name("csm-installer-quit".into()).spawn(move || {
            use csm_mcp::Backend;
            let mut backend = csm_mcp::RemoteBackend::new(options);
            let _ = backend.call(&csm_engine::Caller::Cli, "app_quit", serde_json::json!({"force": force}));
        });
    }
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
}

pub(crate) fn run(m: &ArgMatches, env: &Env) -> i32 {
    let dirs: Vec<PathBuf> =
        m.get_many::<String>("dir").map(|v| v.filter(|s| !s.trim().is_empty()).map(|s| normalize(Path::new(s.trim()))).collect()).unwrap_or_default();
    if dirs.is_empty() {
        eprintln!("error: installer-close needs --dir");
        return EXIT_USAGE;
    }
    let secs = m.get_one::<u64>("timeout").copied().unwrap_or(DEFAULT_TIMEOUT_SECS);
    let Some(mut procs) = SysProcs::new() else {
        eprintln!("installer-close: cannot list processes; nothing closed");
        return EXIT_OK;
    };
    let mut link = IpcLink::new(env.runtime_dir.as_deref());
    let report = close(&dirs, Timing::with_timeout(Duration::from_secs(secs)), &mut procs, &mut link, &mut |line| println!("{line}"));
    println!(
        "installer-close: asked {} app(s) to quit{}, ended {} helper(s), {} app(s) still running",
        report.asked.len(),
        if report.forced { " (forced)" } else { "" },
        report.ended.len(),
        report.apps_left.len()
    );
    EXIT_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn p(pid: u32, exe: &str) -> ProcInfo {
        ProcInfo { pid, exe: Some(PathBuf::from(exe)), remote_window: false }
    }

    /// Processes that exit after a number of scans (None: never), and are killable.
    #[derive(Default)]
    struct Fake {
        procs: BTreeMap<u32, (ProcInfo, Option<u32>)>,
        killed: Vec<u32>,
    }

    impl Fake {
        fn add(&mut self, info: ProcInfo, exits_after_scans: Option<u32>) {
            self.procs.insert(info.pid, (info, exits_after_scans));
        }
    }

    impl Procs for Fake {
        fn scan(&mut self, dirs: &[PathBuf]) -> Vec<ProcInfo> {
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
        Timing { timeout: Duration::from_millis(timeout_ms), poll: Duration::from_millis(5), sweep: Duration::from_millis(200) }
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
        // The app is never killed; its console hosts and add-ons stay with it. The MCP server goes.
        assert_eq!(f.killed, vec![11]);
    }

    #[test]
    fn an_app_that_ipc_cannot_reach_is_not_waited_for() {
        let mut f = Fake::default();
        // Running from the folder, but no record (another user's app, or an unreachable one).
        f.add(p(10, &exe(STABLE, "codeshell.exe")), None);
        let mut link = Link::default();
        let t0 = Instant::now();
        let r = close(&dirs(&[STABLE]), fast(10_000), &mut f, &mut link, &mut |_| {});
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert!(r.asked.is_empty());
        assert_eq!(r.apps_left, vec![10]);
        assert!(f.killed.is_empty());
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
}
