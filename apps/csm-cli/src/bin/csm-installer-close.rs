//! `csm-installer-close.exe`: the MSI's `CloseRunningApp` custom action (docs/release.md,
//! "Upgrading while the app runs"). The same code as `csm installer-close`, built as a Windows
//! GUI-subsystem program so that no console window opens while the installer runs it (csm.exe is
//! a console program, and Windows gives a console program started from the installer a window of
//! its own). It takes the arguments `csm installer-close` takes, and only those; it writes the
//! same log (stdout goes nowhere here, as it did under the installer anyway).
//!
//! It ships only in the MSI's Binary table: it is not installed and not in the portable zip.
#![forbid(unsafe_code)]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    csm_engine::diag::install_panic_hook(csm_engine::diag::logs_dir(None), "csm-installer-close");
    let argv: Vec<String> = std::env::args_os().map(|a| a.to_string_lossy().into_owned()).collect();
    let code = csm_cli::install_close::run_standalone(&argv, &csm_cli::Env::from_process());
    std::process::exit(code);
}
