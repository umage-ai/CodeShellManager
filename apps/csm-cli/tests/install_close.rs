//! `csm installer-close` against real processes: dummy programs (copies of Windows' `ping.exe`,
//! renamed to `csm.exe` / `codeshell.exe`) in temp folders standing in for two install folders.
//! Never the real app: the link to "the app" is a fake that only records the quit requests.
#![cfg(windows)]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use csm_cli::install_close::{AppLink, Procs, SysProcs, Timing, close, normalize};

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

/// A copy of ping.exe named `name` in `dir`, or None when this machine has no ping to copy.
fn dummy(dir: &Path, name: &str) -> Option<PathBuf> {
    let root = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
    let ping = root.join("System32").join("ping.exe");
    std::fs::create_dir_all(dir).ok()?;
    let to = dir.join(name);
    std::fs::copy(&ping, &to).ok()?;
    Some(to)
}

/// Runs for about `secs` seconds (ping waits a second between echoes).
fn run_for(exe: &Path, secs: u32) -> Child {
    Command::new(exe).args(["-n", &secs.to_string(), "127.0.0.1"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap()
}

fn alive(child: &mut Child) -> bool {
    child.try_wait().unwrap().is_none()
}

#[test]
fn ends_this_folders_helpers_and_never_the_other_channels() {
    let tmp = tempfile::tempdir().unwrap();
    let (mine, other) = (tmp.path().join("CodeShellManager"), tmp.path().join("CodeShellManager Beta"));
    let (Some(my_csm), Some(other_csm)) = (dummy(&mine, "csm.exe"), dummy(&other, "csm.exe")) else {
        eprintln!("no ping.exe to copy; skipped");
        return;
    };
    let mut a = run_for(&my_csm, 120);
    let mut b = run_for(&other_csm, 120);
    std::thread::sleep(Duration::from_millis(300));

    let mut procs = SysProcs::new().unwrap();
    // The folder as the MSI passes it: "[INSTALLFOLDER]." (a trailing `\` would escape the quote).
    let dirs = vec![normalize(&PathBuf::from(format!("{}\\.", mine.display())))];
    let found = procs.scan(&dirs);
    assert!(found.iter().any(|p| p.pid == a.id()), "the scan finds the process by its image path: {found:?}");
    assert!(!found.iter().any(|p| p.pid == b.id()));

    let mut link = Link { instances: Vec::new(), quits: Vec::new() };
    let timing = Timing { timeout: Duration::from_secs(5), poll: Duration::from_millis(50), sweep: Duration::from_secs(3), settle: Duration::from_secs(5), quiet: Duration::from_millis(200) };
    let report = close(&dirs, timing, &mut procs, &mut link, &mut |_| {});
    assert_eq!(report.ended, vec![a.id()]);
    let t0 = Instant::now();
    while alive(&mut a) && t0.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(!alive(&mut a), "this folder's csm.exe was ended");
    assert!(alive(&mut b), "the other folder's csm.exe was left alone");
    let _ = b.kill();
    let _ = b.wait();
}

#[test]
fn waits_for_the_app_to_exit_and_gives_up_at_the_timeout_without_killing_it() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("CodeShellManager");
    let Some(app) = dummy(&dir, "codeshell.exe") else {
        eprintln!("no ping.exe to copy; skipped");
        return;
    };
    let dirs = vec![normalize(&dir)];
    let mut procs = SysProcs::new().unwrap();

    // An "app" that quits by itself in about 2 s: the wait ends when it has exited.
    let mut quick = run_for(&app, 3);
    std::thread::sleep(Duration::from_millis(300));
    let mut link = Link { instances: vec![quick.id()], quits: Vec::new() };
    let timing = Timing { timeout: Duration::from_secs(30), poll: Duration::from_millis(100), sweep: Duration::from_secs(1), settle: Duration::from_secs(5), quiet: Duration::from_millis(200) };
    let t0 = Instant::now();
    let report = close(&dirs, timing, &mut procs, &mut link, &mut |_| {});
    let took = t0.elapsed();
    assert_eq!(link.quits, vec![(quick.id(), false)]);
    assert!(report.apps_left.is_empty(), "{report:?}");
    assert!(!report.forced);
    assert!(took < Duration::from_secs(15), "returned once the app had exited ({took:?})");
    assert!(!alive(&mut quick));

    // An "app" that does not quit: forced ask at 80%, then given up at the timeout, still running.
    let mut stuck = run_for(&app, 120);
    std::thread::sleep(Duration::from_millis(300));
    let mut link = Link { instances: vec![stuck.id()], quits: Vec::new() };
    let timing = Timing { timeout: Duration::from_secs(3), poll: Duration::from_millis(100), sweep: Duration::from_millis(500), settle: Duration::from_secs(5), quiet: Duration::from_millis(200) };
    let t0 = Instant::now();
    let report = close(&dirs, timing, &mut procs, &mut link, &mut |_| {});
    let took = t0.elapsed();
    assert!(took >= Duration::from_secs(3) && took < Duration::from_secs(15), "{took:?}");
    assert_eq!(link.quits, vec![(stuck.id(), false), (stuck.id(), true)]);
    assert_eq!(report.apps_left, vec![stuck.id()]);
    assert!(report.ended.is_empty());
    assert!(alive(&mut stuck), "the app itself is never killed");
    let _ = stuck.kill();
    let _ = stuck.wait();
}

#[test]
fn once_the_app_has_exited_it_waits_for_everything_else_from_the_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("CodeShellManager");
    let (Some(app), Some(other)) = (dummy(&dir, "codeshell.exe"), dummy(&dir, "something-else.exe")) else {
        eprintln!("no ping.exe to copy; skipped");
        return;
    };
    let dirs = vec![normalize(&dir)];
    let mut procs = SysProcs::new().unwrap();
    // The "app" quits in about 1 s; a program from the folder that is not a known helper (like an
    // exiting console host) goes on its own about 2 s later. It is waited for, never ended.
    let mut quick = run_for(&app, 2);
    let mut late = run_for(&other, 4);
    std::thread::sleep(Duration::from_millis(300));
    let mut link = Link { instances: vec![quick.id()], quits: Vec::new() };
    let timing = Timing {
        timeout: Duration::from_secs(30),
        poll: Duration::from_millis(100),
        sweep: Duration::from_secs(1),
        settle: Duration::from_secs(20),
        quiet: Duration::from_millis(300),
    };
    let t0 = Instant::now();
    let report = close(&dirs, timing, &mut procs, &mut link, &mut |_| {});
    let took = t0.elapsed();
    assert!(report.settled, "{report:?}");
    assert!(report.ended.is_empty(), "{report:?}");
    assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(15), "{took:?}");
    assert!(!alive(&mut quick));
    assert!(!alive(&mut late), "returned only after the other program had exited");
}

/// The PE optional header's Subsystem field: 2 = Windows GUI, 3 = console.
fn pe_subsystem(exe: &Path) -> u16 {
    let b = std::fs::read(exe).unwrap();
    let pe = u32::from_le_bytes(b[0x3C..0x40].try_into().unwrap()) as usize;
    u16::from_le_bytes(b[pe + 24 + 68..pe + 24 + 70].try_into().unwrap())
}

/// The MSI's helper is a GUI program (no console window opens under the installer); `csm` stays a
/// console program.
#[test]
fn the_msi_helper_is_windowless_and_the_cli_is_not() {
    assert_eq!(pe_subsystem(Path::new(env!("CARGO_BIN_EXE_csm-installer-close"))), 2);
    assert_eq!(pe_subsystem(Path::new(env!("CARGO_BIN_EXE_csm"))), 3);
}

/// The helper takes `csm installer-close`'s arguments (no subcommand) and writes the same log;
/// a usage error, which no console would show, is logged too.
#[test]
fn the_msi_helper_runs_installer_close_and_logs_it() {
    let tmp = tempfile::tempdir().unwrap();
    let (install, run, pd) = (tmp.path().join("install"), tmp.path().join("run"), tmp.path().join("pd"));
    std::fs::create_dir_all(&install).unwrap();
    std::fs::create_dir_all(&run).unwrap();
    let helper = env!("CARGO_BIN_EXE_csm-installer-close");
    let log = tmp.path().join("close.log");
    let status = Command::new(helper)
        .args(["--timeout", "1", "--dir"])
        .arg(format!(r"{}\.", install.display()))
        .arg("--log")
        .arg(&log)
        .env("CSM_RUNTIME_DIR", &run)
        .env("ProgramData", &pd)
        .env("TEMP", tmp.path())
        .env("TMP", tmp.path())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(0));
    let text = std::fs::read_to_string(&log).unwrap();
    assert!(text.contains("installer-close: asked 0 app(s) to quit"), "{text}");

    // A usage error goes to a new csm-installer-close-*.log in TEMP, nothing under ProgramData.
    let temp = tmp.path().join("temp");
    std::fs::create_dir_all(&temp).unwrap();
    let status = Command::new(helper).arg("--timeout").arg("5").env("ProgramData", &pd).env("TEMP", &temp).env("TMP", &temp).status().unwrap();
    assert_eq!(status.code(), Some(2), "a missing --dir is a usage error");
    assert!(!pd.exists(), "nothing is made under ProgramData");
    let logs: Vec<_> = std::fs::read_dir(&temp)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with("csm-installer-close-"))
        .collect();
    assert_eq!(logs.len(), 1, "{logs:?}");
    let text = std::fs::read_to_string(&logs[0]).unwrap();
    assert!(text.contains("csm-installer-close: bad arguments"), "{text}");
}
