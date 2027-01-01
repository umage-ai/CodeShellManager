//! CodeShellManager desktop app.
//!
//! By default it is the real app: the state is loaded (honouring `--config-dir`, then
//! `CSM_CONFIG_DIR`, and `--clean`), the engine starts with it, `csm` / `csm mcp` reach it over
//! the IPC bridge, and the window draws the engine's snapshot. Closing the window follows
//! `CloseAction` (`csm_ui::background`): ask, hide to the tray, or quit through `app_quit` (the
//! shutdown board), after which the window closes on `QuitReady`; the tray's Quit quits. Without
//! a tray it always quits.
//!
//! On Windows the main window has no OS title bar: CSM's own title bar is the only one, with
//! minimize, maximize and close (`csm_ui::screens::titlebar`). macOS and Linux keep the OS frame.
//!
//! `--demo` runs the mock-up's data instead (screenshots, design review): see `csm_ui::demo`.
//!
//! ```text
//! codeshell [--clean] [--config-dir DIR] [--autostart] [--latte] [--font PATH] [--font-size PT] [--inbox]
//! codeshell --demo [--static] [--restore] [--latte] [--font PATH] [--font-size PT] [--inbox]
//! codeshell --autostart-refresh | --autostart-remove     (the installer's hooks; exit at once)
//! codeshell --open-folder <path>      (Explorer's "Open in CodeShellManager": the New session dialog, in the running app if any)
//! codeshell --remote <host-id> [--config-dir DIR] [--latte]   (a window onto a paired office)
//! ```
//!
//! `--remote` starts no engine: the window runs over `csm_remote::RemoteBackend` to the paired host
//! (its own view state is kept beside the laptop's pairing files). Closing it, or its Quit, only
//! disconnects; the office keeps running.
// A GUI program on Windows, so no console window opens with it. Release builds only: a debug
// build (`cargo run`) keeps its console for the log. The `csm` CLI stays a console program.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![forbid(unsafe_code)]

mod os_notify;
mod tray;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use csm_ui::Action;
use serde_json::json;

use csm_core::window_placement::{MonitorArea, PixelRect};
use csm_engine::{Engine, State, StateOptions, persist};
use csm_ui::app::DialogRequest;
use csm_ui::demo::{DemoBackend, DemoOptions};
use csm_ui::placement::Monitors;
use csm_ui::start_window::{StartUp, StartWindow};
use csm_ui::terminal::TerminalRenderer;
use csm_ui::terminal::fonts::{FontSet, default_paths, embedded_mono, load_face};
use csm_ui::theme::{self, ThemeKind};
use csm_ui::{EngineBackend, EngineOptions};
use winit::application::ApplicationHandler;
use winit::event_loop::{ActiveEventLoop, EventLoop};
use winit::platform::run_on_demand::EventLoopExtRunOnDemand as _;

const USAGE: &str = "codeshell [--clean] [--config-dir DIR] [--autostart] [--latte] [--font PATH] [--font-size PT] [--inbox]
codeshell --demo [--static] [--restore] [...]
codeshell --remote <host-id> [--config-dir DIR] [--latte]

  --clean           start without sessions and never write the state file (safe testing)
  --config-dir DIR  keep state.json in DIR (default: CSM_CONFIG_DIR, else the user data folder)
  --autostart       started by the OS at sign-in (the window opens as Start minimized says)
  --relaunched      started by a copy that crashed (waits 3 s first; set by the app itself)
  --demo            the mock-up's sessions instead of yours (screenshots, review)
  --static          (demo) no live shells: every session is a static transcript
  --restore         (demo) play the restore rail on start
  --latte           start in the light theme (Catppuccin Latte)
  --font PATH       terminal font file for this run (wins over Settings; default: the Settings font, else JetBrains Mono)
  --font-size PT    terminal font size (default 12)
  --inbox           prefer the inbox ConPTY over the bundled one
  --open-folder DIR open the New session dialog in DIR (Explorer's right-click entry; shows the running app, nothing starts)
  --autostart-refresh  (installer) point the sign-in entry, if any, at this exe; then exit
  --autostart-remove   (installer) remove the sign-in entry if it starts this exe; then exit";

#[derive(Default)]
struct Args {
    demo: bool,
    live: bool,
    restore: bool,
    clean: bool,
    config_dir: Option<PathBuf>,
    latte: bool,
    font: Option<PathBuf>,
    font_size: Option<f32>,
    /// Started by the OS's sign-in entry (logged; the window follows `StartMinimized` either way).
    autostart: bool,
    /// Started by a copy that crashed ([`relaunch_after_crash`]): waits a moment before it starts.
    relaunched: bool,
    /// An installer hook: do it and exit.
    installer: Option<InstallerHook>,
    /// A remote window onto this paired host (`--remote <host-id>`): no local engine.
    remote: Option<String>,
    /// Explorer's "Open in CodeShellManager" (`--open-folder <path>`): the raw value, cleaned by
    /// [`folder_to_forward`] when it is used.
    open_folder: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InstallerHook {
    /// After an install or upgrade: an existing sign-in entry starts this exe from now on.
    Refresh,
    /// On uninstall: the sign-in entry goes, if it starts this exe (or nothing that exists).
    Remove,
}

fn parse_args() -> Args {
    parse_args_from(std::env::args_os().skip(1))
}

/// The arguments after the program name. A missing value or an unknown argument exits with code 2.
fn parse_args_from(args: impl IntoIterator<Item = OsString>) -> Args {
    let mut args = args.into_iter();
    let mut a = Args { live: true, ..Args::default() };
    while let Some(x) = args.next() {
        let s = x.to_string_lossy().into_owned();
        let mut value = |name: &str| match args.next() {
            Some(v) => v,
            None => {
                eprintln!("{name} needs a value\n{USAGE}");
                std::process::exit(2);
            }
        };
        match s.as_str() {
            "--demo" => a.demo = true,
            "--static" => a.live = false,
            "--restore" => a.restore = true,
            "--clean" => a.clean = true,
            "--config-dir" => a.config_dir = Some(PathBuf::from(value("--config-dir"))),
            "--latte" => a.latte = true,
            "--font" => a.font = Some(PathBuf::from(value("--font"))),
            "--font-size" => a.font_size = value("--font-size").to_string_lossy().parse().ok(),
            "--inbox" => csm_pty::set_prefer_bundled(false),
            "--autostart" => a.autostart = true,
            "--relaunched" => a.relaunched = true,
            "--autostart-refresh" => a.installer = Some(InstallerHook::Refresh),
            "--autostart-remove" => a.installer = Some(InstallerHook::Remove),
            "--remote" => a.remote = Some(value("--remote").to_string_lossy().into_owned()),
            "--open-folder" => a.open_folder = Some(value("--open-folder").to_string_lossy().into_owned()),
            "-h" | "--help" => {
                println!("{USAGE}");
                std::process::exit(0);
            }
            other => {
                eprintln!("unknown argument {other}\n{USAGE}");
                std::process::exit(2);
            }
        }
    }
    a
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).filter(|d| d.is_absolute()).map(|d| d.join(name)).find(|p| p.is_file())
}

fn home() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from)
}

/// What `--open-folder` passes on: the cleaned folder, or, when it can't be cleaned, the value
/// with its outer quotes off (the `session_new_dialog` tool refuses it with the reason). Pure.
fn folder_to_forward(raw: &str) -> String {
    csm_core::open_folder::clean(raw).unwrap_or_else(|_| raw.trim().trim_matches('"').to_string())
}

/// Whether this run may touch the person's real Explorer menu switch (HKCU): not a `--clean` run,
/// not one on another config folder (tests, a second profile).
fn explorer_menu_allowed(args: &Args, env_config_dir: bool) -> bool {
    !args.clean && !args.demo && args.remote.is_none() && args.config_dir.is_none() && !env_config_dir
}

struct App {
    app: csm_ui::CsmApp,
    /// Native dialogs, shown after the frame with this window as their parent; answers arrive on a
    /// later frame, so the event loop never blocks.
    dialogs: craft_dialogs::Dialogs<DialogRequest>,
    /// The real app's tray icon, OS notifications, and the sessions whose notification was
    /// clicked. `None` in the demo (its sessions aren't real) and where there is no tray.
    tray: Option<tray::TrayHost>,
    notifier: Option<os_notify::OsNotifier>,
    clicked: Option<Receiver<String>>,
    /// The remote window's connection and what it keeps (`None` for the laptop's own window).
    remote: Option<RemoteWindow>,
    /// Remote access resuming on its worker: its notice, once ([`resume_remote_access`]).
    resumed: Option<Receiver<Option<String>>>,
}

/// What a remote window keeps beside its pairing: its own view state for the host (layout, focus,
/// rail, theme). The file is written on a worker thread, once a second at most, when it changed.
struct RemoteWindow {
    handle: csm_remote::RemoteHandle,
    /// `None` when the host id is not a plain name (then nothing is kept).
    view_file: Option<PathBuf>,
    saved: Option<csm_ui::view_overlay::ViewOverlay>,
    checked_at: Option<Instant>,
    /// The link has been stopped for a disconnect (it is stopped once).
    stopped: bool,
    /// Another open of this office asked this window to come forward (`csm_remote::raise`).
    raise: Arc<AtomicBool>,
}

impl RemoteWindow {
    /// Once a frame: brings the window forward when another open of its office asked, saves the view
    /// state when it changed (at most once a second), and closes the window on a disconnect. The
    /// link's worker wakes the window itself when the office sends anything (`set_repaint`), so
    /// nothing here ticks. A disconnect stops the link and sends the close; the close is never
    /// cancelled (see `csm_ui::background`), so the window goes.
    fn step(&mut self, ctx: &egui::Context, disconnect: bool) {
        if self.raise.swap(false, Ordering::AcqRel) && !disconnect {
            csm_ui::notify::show_window(ctx);
        }
        if disconnect {
            if !self.stopped {
                self.stopped = true;
                self.save_view();
                self.handle.stop();
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        let now = Instant::now();
        if let Some(t) = self.checked_at
            && now.duration_since(t) < VIEW_SAVE_EVERY
        {
            // A change made since the last save is saved at the next check: ask for that frame,
            // only while there is something to save.
            if self.view_file.is_some() && self.saved.as_ref() != Some(&self.handle.overlay()) {
                ctx.request_repaint_after(VIEW_SAVE_EVERY.saturating_sub(now.duration_since(t)));
            }
            return;
        }
        self.checked_at = Some(now);
        self.save_view();
    }

    /// Writes the view state on a worker thread, when it differs from what was last written.
    fn save_view(&mut self) {
        let Some(path) = self.view_file.clone() else { return };
        let current = self.handle.overlay();
        if self.saved.as_ref() == Some(&current) {
            return;
        }
        self.saved = Some(current.clone());
        let worker = std::thread::Builder::new().name("csm-remote-view".into()).spawn(move || {
            if let Err(e) = csm_remote::connect::save_view(&path, &current) {
                log::warn!("remote window: the view state was not saved: {e}");
            }
        });
        if let Err(e) = worker {
            log::warn!("remote window: no thread to save the view state: {e}");
        }
    }
}

/// How often a remote window saves its view state, at most.
const VIEW_SAVE_EVERY: Duration = Duration::from_secs(1);

impl App {
    /// Sends what the UI decided to notify, follows the "needs you" count on the tray, and turns
    /// tray picks and notification clicks into tools.
    fn tray_and_notifications(&mut self, ctx: &egui::Context) {
        let out = self.app.take_notifications();
        if let Some(n) = &self.notifier {
            for x in out {
                n.send(x);
            }
        }
        let clicked: Vec<String> = self.clicked.as_ref().map(|rx| rx.try_iter().collect()).unwrap_or_default();
        for id in clicked {
            // The test notification and "still running in the tray" have no session.
            if !id.is_empty() {
                self.app.run(ctx, Action::Tool("session_focus", json!({"session_id": id})));
            }
            self.app.run(ctx, Action::Tool("window_show", json!({})));
        }
        let Some(t) = &mut self.tray else { return };
        t.set_needs_you(self.app.needs_you_count());
        for c in t.commands() {
            match c {
                tray::TrayCommand::Show => self.app.run(ctx, Action::Tool("window_show", json!({}))),
                tray::TrayCommand::NextNeedsYou => {
                    self.app.run(ctx, Action::Tool("inbox_next", json!({})));
                    self.app.run(ctx, Action::Tool("window_show", json!({})));
                }
                // As closing the window: the busy warning, then `app_quit` and the shutdown board.
                tray::TrayCommand::Quit => {
                    self.app.run(ctx, Action::Tool("window_show", json!({})));
                    self.app.run(ctx, Action::AskQuit);
                }
            }
        }
    }

    /// The file dialogs the UI asks for (the quick-open's Browse…, Settings' Export… and
    /// Import…): shown with this window as their parent, the answer handed back on a later frame.
    fn file_dialogs(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        if let Some(req) = self.app.take_dialog_request() {
            const BACKUP: (&str, &[&str]) = ("CodeShellManager backup", &["csm"]);
            let d = match &req {
                DialogRequest::Folder { start } => {
                    let d = craft_dialogs::FileDialog::folder().title("Folder to start the session in");
                    if start.is_empty() { d } else { d.directory(start) }
                }
                DialogRequest::SaveBackup { file_name } => {
                    craft_dialogs::FileDialog::save().title("Export CodeShellManager setup").filter(BACKUP.0, BACKUP.1).file_name(file_name)
                }
                DialogRequest::OpenBackup => craft_dialogs::FileDialog::open().title("Import CodeShellManager setup").filter(BACKUP.0, BACKUP.1),
                DialogRequest::SshKey { start } => {
                    let d = craft_dialogs::FileDialog::open().title("SSH private key for this session");
                    if start.is_empty() { d } else { d.directory(start) }
                }
            };
            self.dialogs.ask(d, req);
        }
        self.dialogs.show_pending(Some(frame));
        for (req, answer) in self.dialogs.take_answers() {
            match answer {
                craft_dialogs::Answer::Paths(p) => self.app.dialog_answered(req, p.first().map(|p| p.display().to_string())),
                craft_dialogs::Answer::Unavailable(why) => {
                    log::warn!("file dialog: {why}");
                    self.app.toast(ctx, format!("The file dialog couldn't open: {why}"));
                    self.app.dialog_answered(req, None);
                }
                _ => self.app.dialog_answered(req, None),
            }
        }
    }
}

impl eframe::App for App {
    /// Before every UI pass, and also while the window is hidden to the tray (where eframe runs
    /// no UI pass): engine replies and events, notifications, the tray, and the close on
    /// `QuitReady`. See `csm_ui::background`.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.app.logic(ctx);
        self.tray_and_notifications(ctx);
        if let Some(r) = self.remote.as_mut() {
            r.step(ctx, self.app.disconnect);
        }
        if let Some(rx) = &self.resumed {
            match rx.try_recv() {
                Ok(notice) => {
                    self.resumed = None;
                    if let Some(n) = &notice {
                        log::info!("{n}");
                    }
                    // Shows the notice, and the title bar's indicator asks again whatever happened.
                    self.app.remote_access_resumed(ctx, notice);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.resumed = None;
                    self.app.remote_access_resumed(ctx, None);
                }
            }
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.app.frame(ui);
        let ctx = ui.ctx().clone();
        self.file_dialogs(&ctx, frame);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        [0.0, 0.0, 0.0, 1.0]
    }
}

/// eframe's options for a window, with the graphics backend chosen for the platform. On Windows
/// that is DX12 (GL as a fallback), not Vulkan, which wgpu would otherwise pick first: AMD's
/// Vulkan driver (seen on a Radeon 840M) stalls about 2 s on every swapchain resize, so each
/// maximize, restore or drag out of maximized froze the window for seconds. `WGPU_BACKEND`
/// still overrides.
fn native_options(viewport: egui::ViewportBuilder) -> eframe::NativeOptions {
    #[allow(unused_mut)]
    let mut options = eframe::NativeOptions { viewport, ..Default::default() };
    #[cfg(windows)]
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        setup.instance_descriptor.backends =
            eframe::wgpu::Backends::from_env().unwrap_or(eframe::wgpu::Backends::DX12 | eframe::wgpu::Backends::GL);
    }
    options
}

/// The monitors as winit reports them, in physical pixels. winit has no work area, so the full
/// bounds stand in for it (a caption under a taskbar counts as reachable).
fn monitors_of(event_loop: &ActiveEventLoop) -> Vec<MonitorArea> {
    let primary = event_loop.primary_monitor();
    event_loop
        .available_monitors()
        .map(|m| {
            let (p, s) = (m.position(), m.size());
            let bounds = PixelRect::new(i64::from(p.x), i64::from(p.y), i64::from(s.width), i64::from(s.height));
            let dpi = (m.scale_factor() * 96.0).round();
            let dpi = if dpi.is_finite() && dpi >= 1.0 { dpi as i64 } else { 96 };
            MonitorArea { bounds, work: bounds, dpi, is_primary: primary.as_ref() == Some(&m) }
        })
        .filter(|m| m.bounds.width > 0 && m.bounds.height > 0)
        .collect()
}

/// The app id of the window on Wayland: the name of the installed `.desktop` file, so GNOME and
/// KDE show its icon and name and pin it.
const WAYLAND_APP_ID: &str = "ai.umage.CodeShellManager";

/// Linux on Wayland: the window gets [`WAYLAND_APP_ID`]. Only there: winit also makes the name the
/// X11 window class, and on X11 the `.desktop` file matches the window by `StartupWMClass=codeshell`
/// (the executable's name, winit's default class).
fn with_wayland_app_id(viewport: egui::ViewportBuilder) -> egui::ViewportBuilder {
    if cfg!(target_os = "linux") && wayland_session(|n| std::env::var(n).ok()) { viewport.with_app_id(WAYLAND_APP_ID) } else { viewport }
}

/// Whether winit will pick Wayland: `WAYLAND_DISPLAY` or `WAYLAND_SOCKET` set and not empty (winit
/// 0.30 tries Wayland first, then X11).
fn wayland_session(get: impl Fn(&str) -> Option<String>) -> bool {
    ["WAYLAND_DISPLAY", "WAYLAND_SOCKET"].iter().any(|n| get(n).is_some_and(|v| !v.is_empty()))
}

/// How often a window move may re-read the monitor list.
const MONITOR_REREAD: Duration = Duration::from_millis(250);

/// eframe's application with the monitor list kept current: read when the app resumes (before
/// eframe creates the window, so the first frame has it) and again, at most every
/// [`MONITOR_REREAD`], when a window moves or changes scale. This is event-loop code, not frame
/// code; the frames only copy the list.
struct WithMonitors<'a> {
    inner: eframe::EframeWinitApplication<'a>,
    monitors: Monitors,
    read_at: Option<Instant>,
    /// The app's shutdown (IPC, engine, last save), run once when the loop ends ([`Self::exiting`]).
    on_exit: Option<Box<dyn FnOnce()>>,
}

impl WithMonitors<'_> {
    fn read(&mut self, event_loop: &ActiveEventLoop, force: bool) {
        if !force && self.read_at.is_some_and(|t| t.elapsed() < MONITOR_REREAD) {
            return;
        }
        self.read_at = Some(Instant::now());
        let list = monitors_of(event_loop);
        *self.monitors.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = list;
    }
}

impl ApplicationHandler<eframe::UserEvent> for WithMonitors<'_> {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        self.read(event_loop, true);
        self.inner.resumed(event_loop);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window_id: winit::window::WindowId, event: winit::event::WindowEvent) {
        if matches!(event, winit::event::WindowEvent::Moved(_) | winit::event::WindowEvent::ScaleFactorChanged { .. }) {
            self.read(event_loop, false);
        }
        self.inner.window_event(event_loop, window_id, event);
    }

    fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: winit::event::StartCause) {
        self.inner.new_events(event_loop, cause);
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: eframe::UserEvent) {
        self.inner.user_event(event_loop, event);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, device_id: winit::event::DeviceId, event: winit::event::DeviceEvent) {
        self.inner.device_event(event_loop, device_id, event);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.about_to_wait(event_loop);
    }

    fn suspended(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.suspended(event_loop);
    }

    /// macOS: Cmd+Q, Quit in the Dock and logging out go through `NSApplication terminate:`,
    /// which ends the process right after this call; `run_app_on_demand` never returns there. So
    /// the shutdown runs here (and only once: after the loop, it has already run).
    fn exiting(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.exiting(event_loop);
        if let Some(f) = self.on_exit.take() {
            f();
        }
    }

    fn memory_warning(&mut self, event_loop: &ActiveEventLoop) {
        self.inner.memory_warning(event_loop);
    }
}

/// What a run needs that differs between the real app and the demo.
enum Mode {
    /// `import`: a first run beside the WPF app, imported once the window listens for events.
    Real { opts: EngineOptions, import: Option<PathBuf> },
    Demo { live: bool, restore: bool, shell: Vec<OsString> },
}

/// First start after the MSI replaced the WPF app (or any first start beside it): bring over the
/// WPF app's sessions and groups (`state_import_wpf`: they arrive asleep), the settings that map
/// onto ours (theme, commands, font size…; its Open with list waits on a consent card,
/// `open_with_pending`), and its project notes (`notes_import_wpf`), through the same tools the
/// empty screen's button and the palette use. Never with `--clean`. Off the UI thread; the WPF
/// files are only read. Failures are logged, never shown as errors: the empty screen still offers
/// the import by hand.
fn import_wpf_on_first_run(engine: &Engine, state_json: PathBuf) {
    let engine = engine.clone();
    let worker = move || {
        log::info!("first run: importing the WPF app's state from {}", state_json.display());
        match engine.call(csm_engine::Caller::Ui, "state_import_wpf", json!({"path": state_json.display().to_string()})) {
            Ok(out) => log::info!("first run: {}", out.message),
            Err(e) => log::warn!("first run: the WPF state was not imported: {e}"),
        }
        if let Some(db) = csm_engine::wpf_output_db().filter(|p| p.is_file()) {
            match engine.call(csm_engine::Caller::Ui, "notes_import_wpf", json!({"path": db.display().to_string()})) {
                Ok(out) => log::info!("first run: {}", out.message),
                Err(e) => log::warn!("first run: the WPF notes were not imported: {e}"),
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name("csm-wpf-import".into()).spawn(worker) {
        log::warn!("first run: could not start the WPF import: {e}");
    }
}

/// The agent-app registrations `csm setup` wrote name `csm.exe` by full path. When the install
/// folder moved (2.0 installs under `C:\Program Files\umage.ai\`), entries that still name the old
/// folder are pointed at the `csm.exe` beside this exe: only entries setup added, comments kept,
/// a backup made (`csm_setup::repair_moved`). On a worker thread, Windows only, once per start.
fn repair_moved_registrations() {
    if !cfg!(windows) {
        return;
    }
    let worker = || {
        // Only the installed app (`...\umage.ai\<name>\codeshell.exe`): a development build must
        // not take over the installed app's registrations.
        let Some(csm) = std::env::current_exe()
            .ok()
            .and_then(|e| e.parent().map(std::path::Path::to_path_buf))
            .filter(|d| d.parent().and_then(|p| p.file_name()).is_some_and(|n| n.eq_ignore_ascii_case("umage.ai")))
            .map(|d| d.join("csm.exe"))
            .filter(|p| p.is_file())
        else {
            return;
        };
        let command = vec![csm.to_string_lossy().into_owned(), "mcp".to_owned()];
        // Not while a Claude process may be rewriting ~/.claude.json (a rewrite between our read
        // and our rename would be lost): wait for a quiet moment, a few minutes at most; the next
        // start repairs what is left.
        let results = csm_setup::repair_moved_when_idle(&csm_setup::Host::current(), &command, &claude_process_running, 10, std::time::Duration::from_secs(60));
        for r in results {
            log::info!("agent registration: {} {:?} (backup {:?})", r.config.display(), r.outcome, r.backup);
        }
    };
    if let Err(e) = std::thread::Builder::new().name("csm-repair-mcp".into()).spawn(worker) {
        log::warn!("agent registration: could not start the repair: {e}");
    }
}

/// Whether a Claude Code process runs on this machine: `claude.exe`, or `node.exe` with `claude`
/// in its command line. A process scan, so only from a worker thread. When the scan cannot be
/// done the answer is "yes", which only postpones the repair.
fn claude_process_running() -> bool {
    let script = "(Get-CimInstance Win32_Process | Where-Object { $_.Name -ieq 'claude.exe' -or ($_.Name -ieq 'node.exe' -and $_.CommandLine -match 'claude') } | Measure-Object).Count";
    let args = ["-NoProfile", "-NonInteractive", "-Command", script];
    match csm_engine::proc::capture_ok("powershell.exe", args, std::time::Duration::from_secs(20)) {
        Some(out) => out.trim().parse::<u32>().map_or(true, |n| n > 0),
        None => true,
    }
}

/// Starts a remote window as a process of its own (`remote_window_open`, and the reopen at start):
/// this exe, by argv, `--remote <host-id>`, with the same state folder. The child starts on a thread
/// of its own, never on the caller's; `spawn` returns once that thread is started. The thread
/// reports when the child ends and how (`window_end`), so the open windows can be remembered and a
/// crashed one started again (`csm_engine::remote_windows`).
struct ProcessSpawner {
    config_dir: Option<PathBuf>,
}

impl csm_engine::WindowSpawner for ProcessSpawner {
    fn spawn(&self, host_id: &str, ended: Box<dyn FnOnce(csm_engine::WindowEnd) + Send>) -> Result<(), String> {
        let exe = std::env::current_exe().map_err(|e| format!("this program's path is not known: {e}"))?;
        let mut argv = vec!["--remote".to_owned(), host_id.to_owned()];
        if let Some(dir) = &self.config_dir {
            argv.push("--config-dir".to_owned());
            argv.push(dir.display().to_string());
        }
        // The window's end is reported once, whether the child never started or ran and ended.
        let cell = Arc::new(std::sync::Mutex::new(Some(ended)));
        let on_end = {
            let cell = cell.clone();
            move |end: csm_engine::WindowEnd| {
                let f = cell.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
                if let Some(f) = f {
                    f(end);
                }
            }
        };
        // `proc::spawn_detached_notify` owns the process rules (no console, reaped on its own thread);
        // this thread only keeps the start off the caller's thread.
        let thread_end = on_end.clone();
        std::thread::Builder::new()
            .name("csm-remote-spawn".into())
            .spawn(move || {
                let notify = thread_end.clone();
                let reaped = Box::new(move |status: Option<std::process::ExitStatus>| {
                    notify(status.map_or(csm_engine::WindowEnd::Closed, |s| window_end(s.code(), exit_signal(&s))));
                });
                if let Err(e) = csm_engine::proc::spawn_detached_notify(&exe, &argv, None, reaped) {
                    log::warn!("remote window: could not start it: {e}");
                    thread_end(csm_engine::WindowEnd::Closed);
                }
            })
            .map(|_| ())
            .map_err(|e| format!("no thread to start the window on: {e}"))
    }
}

/// How a remote window's process ended, from its exit code or (Unix) the signal that ended it. A
/// panic exits with 101 (Rust's code for it, and the window's own on a caught one), an abort or a
/// fault with a Windows NTSTATUS error (negative as an `i32`) or SIGILL, SIGABRT or SIGSEGV: crashed.
/// [`csm_engine::remote_windows::EXIT_ALREADY_OPEN`]: it found a window onto its office open.
/// Anything else is the window ending on its own terms: 0 for a close or a disconnect, 1 when it
/// gave up (no key, an office not paired) or was ended from Task Manager, SIGTERM or SIGKILL. Pure.
fn window_end(code: Option<i32>, signal: Option<i32>) -> csm_engine::WindowEnd {
    match (code, signal) {
        (Some(c), _) if c == 101 || c < 0 => csm_engine::WindowEnd::Crashed,
        (Some(csm_engine::remote_windows::EXIT_ALREADY_OPEN), _) => csm_engine::WindowEnd::AlreadyOpen,
        (None, Some(4 | 6 | 11)) => csm_engine::WindowEnd::Crashed,
        _ => csm_engine::WindowEnd::Closed,
    }
}

/// The signal that ended a process (Unix); none elsewhere.
#[cfg(unix)]
fn exit_signal(s: &std::process::ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt;
    s.signal()
}

#[cfg(not(unix))]
fn exit_signal(_: &std::process::ExitStatus) -> Option<i32> {
    None
}

/// Whether this run reopens the remote windows the last one left open: only the real app. Not
/// `--clean` (it keeps and reads nothing), not `--demo`, and not a remote window itself.
fn reopen_allowed(args: &Args) -> bool {
    !args.clean && !args.demo && args.remote.is_none()
}

/// What the laptop's window does after it is up: reopens the remote windows the last run left open,
/// if the setting is on, for the offices still paired. On a thread of its own: reading the host list
/// and starting processes are never the UI thread's.
fn reopen_remote_windows(windows: Arc<csm_engine::RemoteWindows>, client: Arc<dyn csm_engine::PeerClientHost>, enabled: bool) {
    let started = std::thread::Builder::new().name("csm-remote-reopen".into()).spawn(move || {
        let paired = client.hosts().map(|h| h.into_iter().map(|h| h.host_id).collect()).map_err(|e| e.to_string());
        let n = windows.reopen(enabled, paired).len();
        if n > 0 {
            log::info!("remote windows: reopened {n}");
        }
    });
    if let Err(e) = started {
        log::warn!("remote windows: no thread to reopen them on: {e}");
    }
}

/// `--remote <host-id>`: a window onto a paired office. It starts no engine: the window's calls and
/// its state are the office's, over `csm-remote`, and its own view state is kept beside the
/// pairing files. A window that cannot connect (no key, a host that is not paired) says so on stderr
/// and ends; the laptop's own window shows the pairing.
fn run_remote_window(args: &Args, host_id: String, fonts: FontSet) {
    let theme_kind = if args.latte { ThemeKind::Latte } else { ThemeKind::Mocha };
    // The laptop's client folder: `peer-client/` beside the state file, where the pairing was made.
    let client_dir = persist::state_path(args.config_dir.as_deref()).as_deref().and_then(std::path::Path::parent).map(|d| d.join("peer-client"));
    let Some(client_dir) = client_dir else {
        eprintln!("A remote window needs the laptop's state folder: pass --config-dir.");
        std::process::exit(1);
    };
    // One window per office: a reopen at start finds one that outlived a crash of the main app. The
    // lock lives as long as this process (`_window_lock`) and the OS drops it when the process ends.
    let _window_lock = match csm_remote::connect::claim_window(&client_dir, &host_id) {
        csm_remote::connect::WindowClaim::Held(f) => Some(f),
        csm_remote::connect::WindowClaim::AlreadyOpen => {
            // The person asked for this office again: bring its window forward instead.
            let raised = csm_remote::raise::ask(&client_dir, &host_id);
            log::info!("remote window: a window onto {host_id} is already open; not opening a second (asked it to come forward: {raised})");
            // A code of its own: the laptop's app does not take this end for the person closing it.
            std::process::exit(csm_engine::remote_windows::EXIT_ALREADY_OPEN);
        }
        csm_remote::connect::WindowClaim::Unavailable => None,
    };
    // A later open of this office raises this window (`csm_remote::raise`). The request arrives on a
    // thread of its own: it sets a flag and wakes the window, whose frame brings it forward.
    let raise = Arc::new(AtomicBool::new(false));
    let raise_ctx: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());
    if _window_lock.is_some() {
        let (flag, ctx) = (raise.clone(), raise_ctx.clone());
        let served = csm_remote::raise::serve(
            &client_dir,
            &host_id,
            Box::new(move || {
                flag.store(true, Ordering::Release);
                if let Some(c) = ctx.get() {
                    c.request_repaint();
                }
            }),
        );
        if let Err(e) = served {
            log::warn!("remote window: a second open will not bring this window forward: {e}");
        }
    }
    let (params, host) = match csm_remote::window_params(&client_dir, &host_id, theme_kind, Vec::new()) {
        Ok(p) => p,
        Err(e) => {
            log::error!("remote window: {e}");
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let view_file = csm_remote::connect::view_path(&client_dir, &host_id);
    let saved = view_file.as_deref().and_then(csm_remote::connect::load_view);
    let mut backend = match csm_remote::RemoteBackend::connect(params) {
        Ok(b) => b,
        Err(e) => {
            log::error!("remote window: {e}");
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    backend.describe(&host.name, &host.address);

    let start = StartWindow::Normal;
    let viewport = egui::ViewportBuilder::default()
        .with_title(format!("{} · CodeShellManager", host.name))
        .with_inner_size(theme::size::WINDOW)
        .with_min_inner_size(theme::size::WINDOW_MIN)
        .with_icon(std::sync::Arc::new(csm_ui::app::app_icon(64)));
    #[cfg(windows)]
    let viewport = viewport.with_decorations(false);
    let viewport = with_wayland_app_id(viewport);
    let options = native_options(start.viewport(viewport, start.offscreen()));
    let monitors = Monitors::default();
    let created = Arc::new(AtomicBool::new(false));
    let (app_monitors, app_created) = (monitors.clone(), created.clone());
    let event_loop = match EventLoop::<eframe::UserEvent>::with_user_event().build() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("event loop: {e}");
            std::process::exit(1);
        }
    };
    let app = eframe::create_native(
        "codeshell",
        options,
        Box::new(move |cc| {
            app_created.store(true, Ordering::Relaxed);
            csm_ui::app::setup(&cc.egui_ctx, theme_kind);
            // The link's worker wakes this window when the office sends anything (snapshots,
            // replies, terminal output, the link's state): eframe draws no frame on its own.
            let repaint_ctx = cc.egui_ctx.clone();
            backend.set_repaint(Arc::new(move || repaint_ctx.request_repaint()));
            let _ = raise_ctx.set(cc.egui_ctx.clone());
            // The window's two faces share one backend, made on the UI thread.
            let (port, view, handle) = csm_remote::shared(backend);
            let mut app = csm_ui::CsmApp::new(Box::new(port), Box::new(view), TerminalRenderer::new(fonts));
            app.monitors = app_monitors;
            app.window_controls = cfg!(windows);
            let wake_ctx = cc.egui_ctx.clone();
            let dialogs = craft_dialogs::Dialogs::new(Arc::new(move || wake_ctx.request_repaint()));
            let remote = RemoteWindow { handle, view_file, saved, checked_at: None, stopped: false, raise };
            Ok(Box::new(App { app, dialogs, tray: None, notifier: None, clicked: None, remote: Some(remote), resumed: None }))
        }),
        &event_loop,
    );
    let mut handler = WithMonitors { inner: app, monitors, read_at: None, on_exit: None };
    let mut event_loop = event_loop;
    // A panic in the window (the panic hook has written its crash report; the usual one is a reset
    // graphics device, #248) ends the process at once with a panic's code, and the laptop's app
    // starts the window again (`csm_engine::remote_windows`). The window and its graphics state are
    // not dropped: their device is gone, and a drop that hangs would keep the office's window lock.
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| event_loop.run_app_on_demand(&mut handler)));
    let Ok(run) = run else {
        std::mem::forget(handler);
        std::mem::forget(event_loop);
        std::process::exit(101);
    };
    if let Err(e) = run {
        eprintln!("event loop: {e}");
        std::process::exit(1);
    }
    if !created.load(Ordering::Relaxed) {
        eprintln!("eframe: the window could not be created");
        std::process::exit(1);
    }
}

/// Replays the saved remote-access choice ([`csm_peer::PeerServer::resume`]) on a worker: it may
/// start `whoami` and `icacls` and read the keychain, which must not hold up the window. The
/// notice arrives on the channel and wakes the window.
fn resume_remote_access(peer: csm_peer::PeerServer, ctx: egui::Context) -> Receiver<Option<String>> {
    let (tx, rx) = mpsc::channel();
    let spawned = std::thread::Builder::new().name("csm-peer-resume".into()).spawn(move || {
        let _ = tx.send(peer.resume());
        ctx.request_repaint();
    });
    if let Err(e) = spawned {
        log::warn!("remote access: could not start the resume thread: {e}; remote access stays off");
    }
    rx
}

fn start_failed(e: impl std::fmt::Display) -> ! {
    eprintln!("could not start the engine: {e}");
    std::process::exit(1);
}

/// The remote windows of this run, for the crash path (`main`): it marks them as quitting first.
static CRASH_QUIT: OnceLock<Arc<csm_engine::RemoteWindows>> = OnceLock::new();

/// The most the shutdown after a crash may take (the engine's own budget is 15 s) before the
/// process ends without it.
const CRASH_SHUTDOWN_DEADLINE: Duration = Duration::from_secs(30);

/// A crash this soon after the start does not start the app again: whatever broke is likely still
/// broken (the graphics device still gone), and a loop of crashes helps nobody.
const RELAUNCH_MIN_UPTIME: Duration = Duration::from_secs(60);

/// This run's arguments for the copy started after a crash: the same ones, without
/// `--open-folder` (its dialog was for the crashed copy) and with `--relaunched`. Pure.
fn relaunch_args(args: impl IntoIterator<Item = OsString>) -> Vec<String> {
    let mut out = Vec::new();
    let mut args = args.into_iter();
    while let Some(a) = args.next() {
        let a = a.to_string_lossy().into_owned();
        match a.as_str() {
            "--open-folder" => {
                args.next();
            }
            "--relaunched" => {}
            _ => out.push(a),
        }
    }
    out.push("--relaunched".to_owned());
    out
}

/// Starts this exe again with this run's arguments (argv, no shell, through `csm_engine::proc`).
/// Never fails: a failure is logged, and the run marker still says "running" for the next start.
fn relaunch_after_crash() {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            log::error!("cannot start again after the crash: {e}");
            return;
        }
    };
    match csm_engine::proc::spawn_detached(&exe, &relaunch_args(std::env::args_os().skip(1)), None) {
        Ok(()) => log::warn!("started CodeShellManager again after the crash"),
        Err(e) => log::error!("cannot start again after the crash: {e}"),
    }
}

fn main() {
    let args = parse_args();
    // First: a panic on any thread leaves `logs/crash-<UTC>.log` (release builds have no console).
    let logs = csm_engine::diag::logs_dir(args.config_dir.as_deref());
    csm_engine::diag::install_panic_hook(logs.clone(), "codeshell");
    if let Some(hook) = args.installer {
        // Run by the MSI as the installing user (`installer/CodeShellManager2.wxs`): no window.
        let a = csm_engine::Autostart::system();
        let what = match hook {
            InstallerHook::Refresh => a.refresh(false),
            InstallerHook::Remove => a.remove_if_ours(),
        };
        if let Some(w) = what {
            log::info!("installer: {w}");
        }
        return;
    }
    if args.autostart {
        log::info!("started at sign-in (--autostart)");
    }
    if args.relaunched {
        // The crashed copy is still exiting, and a reset graphics driver needs a moment.
        std::thread::sleep(Duration::from_secs(3));
    }
    // Before any window: the taskbar puts a window on the MSI shortcut's pin only when the
    // process carries the shortcut's AppUserModelID. A portable or dev build has no id file and
    // keeps Windows' default (derived from the exe path).
    #[cfg(windows)]
    if let Some(id) = os_notify::installed_app_id()
        && let Err(e) = csm_pty::set_process_app_id(&id)
    {
        log::warn!("taskbar: the AppUserModelID {id} could not be set: {e}");
    }
    // Explorer's "Open in CodeShellManager": the folder to show in the New session dialog. Cleaned
    // when it can be; a value that can't be is passed on as it is, so the tool that opens the
    // dialog refuses it on the window with a toast (never a panic, never a started session).
    let mut open_folder = args.open_folder.as_deref().map(folder_to_forward);
    if open_folder.is_some() && (args.demo || args.remote.is_some()) {
        log::warn!("--open-folder is for the real app: ignored with --demo and --remote");
        open_folder = None;
    }
    // One app per state file: launched again (the Start menu, a second sign-in entry), ask the
    // running one to show its window and leave. Not for `--clean`, which never shares a state.
    // A remote window is a window of its own: it never shows the laptop's running app instead.
    if !args.demo
        && !args.clean
        && args.remote.is_none()
        && let Some(path) = persist::state_path(args.config_dir.as_deref())
    {
        let options = csm_mcp::RemoteOptions::default();
        let handed = match &open_folder {
            // The folder goes through the `session_new_dialog` tool of the running app, which opens
            // the dialog on its own window: nothing starts there until the person confirms.
            Some(folder) => csm_mcp::open_folder_in_running(options, &path, folder).map(|h| match h {
                csm_mcp::FolderHandoff::NotRunning => false,
                csm_mcp::FolderHandoff::Opened(m) => {
                    log::info!("CodeShellManager already runs on {}: {m}", path.display());
                    true
                }
                csm_mcp::FolderHandoff::Refused(why) => {
                    // The running window shows the reason as a toast; the log and stderr keep it too.
                    log::warn!("--open-folder refused by the running app: {why}");
                    eprintln!("{why}");
                    true
                }
                csm_mcp::FolderHandoff::OnlyShown => {
                    log::info!("the running CodeShellManager is older and has no New session dialog tool: showed its window");
                    true
                }
            }),
            None => csm_mcp::activate_running(options, &path),
        };
        match handed {
            Ok(true) => {
                log::info!("CodeShellManager already runs on {}: showed its window", path.display());
                return;
            }
            Ok(false) => {}
            Err(e) => log::warn!("could not reach a running CodeShellManager ({e}); starting another"),
        }
    }

    // The file log and the run marker: the real app only. `--clean`, `--demo` and `--remote` run
    // beside the real app on the same folders, so they leave its log and marker alone.
    let diag_dir = logs.filter(|_| !args.demo && !args.clean && args.remote.is_none());
    let mut crash_notice = None;
    // Remote access comes back on its own at start on a worker once the window is up (it may start
    // whoami and icacls, and read the keychain); its notice is said once on screen (SEC-33).
    let mut resume_peer: Option<csm_peer::PeerServer> = None;
    if let Some(dir) = &diag_dir {
        csm_engine::diag::init_file_logger(dir);
        log::info!("CodeShellManager {} ({} channel) starting", env!("CARGO_PKG_VERSION"), csm_core::channel::CURRENT.id());
        if args.relaunched {
            log::warn!("started again after a crash (--relaunched)");
        }
        crash_notice = csm_engine::diag::begin_run(dir).notice();
        if let Some(n) = &crash_notice {
            log::warn!("{n}");
        }
    }

    // Everything that touches the disk happens here, before the UI exists.
    let size = args.font_size.unwrap_or(theme::text::TERMINAL);
    let cli_face = args.font.as_ref().and_then(|p| load_face(p, 0).map_err(|e| eprintln!("font: {e}")).ok());
    let pinned = cli_face.is_some();
    let Some(primary) = cli_face.or_else(embedded_mono) else {
        eprintln!("no usable terminal font");
        std::process::exit(1);
    };
    // The emoji, symbol and CJK fallbacks (tens of MB) are read on a worker once the window is up.
    let (_, fallback_paths) = default_paths();
    let mut fonts = FontSet::new(primary, Vec::new(), size, true);
    fonts.load_fallbacks_later(fallback_paths);
    // `--font` wins over the TerminalFontFamily setting (and a theme's font) for this run. The
    // slashed zero follows the face drawn (TerminalSlashedZero; the app applies it each frame).
    fonts.pinned = pinned;
    fonts.slashed_zero = !pinned;

    // A window onto a paired office: no engine here, only the connection to the office.
    if let Some(host_id) = args.remote.clone() {
        return run_remote_window(&args, host_id, fonts);
    }

    // Set by the real app only: what the reopen of the last run's remote windows needs, once the window is up.
    let mut reopen: Option<(Arc<csm_engine::RemoteWindows>, Arc<dyn csm_engine::PeerClientHost>, bool)> = None;
    let (engine, mode, theme_kind, start) = if args.demo {
        let shell: Vec<OsString> = match find_on_path("pwsh.exe").or_else(|| find_on_path("pwsh")) {
            Some(_) => vec!["pwsh".into(), "-NoLogo".into()],
            None if cfg!(windows) => vec!["cmd".into()],
            None => vec![std::env::var_os("SHELL").unwrap_or_else(|| "sh".into())],
        };
        let engine = csm_ui::demo_engine().unwrap_or_else(|e| start_failed(e));
        let theme_kind = if args.latte { ThemeKind::Latte } else { ThemeKind::Mocha };
        (engine, Mode::Demo { live: args.live, restore: args.restore, shell }, theme_kind, StartWindow::Normal)
    } else {
        // The data folders, once, before anything reads them: a stable build moves the pre-v2
        // folder (CodeShellManager-rs -> CodeShellManager2), a beta build copies the stable app's
        // folders on its first start. Nothing for --clean. Start-up, before the UI exists, so the
        // disk is fine here.
        for line in persist::prepare_data_dirs(args.config_dir.as_deref(), args.clean) {
            log::info!("data folder: {line}");
        }
        // Unix: the data folders are this account's alone (0700), also when an older build made them
        // readable by others.
        for line in persist::secure_data_dirs(args.config_dir.as_deref(), args.clean) {
            log::warn!("data folder: {line}");
        }
        // Remote access (another CSM connecting to this one): a server whose files live beside the
        // state, off until the person turns it on in the app. Not for `--clean`, which writes nothing,
        // and not for an isolated run with no state folder: they get no host, so nothing can listen.
        let save_path = persist::state_path(args.config_dir.as_deref());
        let peer_server = save_path.as_deref().and_then(std::path::Path::parent).filter(|_| !args.clean).map(|d| csm_peer::PeerServer::new(d.join("peer")));
        if let Some(p) = &peer_server {
            // The relay secrets live in the same keychain as the add-ons' secrets.
            p.use_secrets(std::sync::Arc::new(csm_services::secrets::KeyringStore));
        }
        let peer_host: Arc<dyn csm_engine::PeerHost> = match &peer_server {
            Some(p) => Arc::new(p.clone()),
            None => Arc::new(csm_engine::NoPeerHost),
        };
        // The other side of the same link: pairing with another CSM and its host list. Its files live in
        // `peer-client` beside the state; it dials out only for a pairing the person starts in the app.
        let peer_client: Arc<dyn csm_engine::PeerClientHost> = match save_path.as_deref().and_then(std::path::Path::parent).filter(|_| !args.clean) {
            Some(d) => Arc::new(csm_peer::ClientPeer::new(d.join("peer-client"))),
            None => Arc::new(csm_engine::NoPeerClient),
        };
        // The open remote windows are remembered beside the host list, so the next start can open them
        // again. Not for `--clean`, which keeps and reads nothing there.
        let windows_file = save_path.as_deref().and_then(std::path::Path::parent).filter(|_| !args.clean).map(|d| d.join("peer-client").join(csm_engine::remote_windows::FILE));
        let remote_windows = csm_engine::RemoteWindows::new(windows_file, Arc::new(ProcessSpawner { config_dir: args.config_dir.clone() }));
        let _ = CRASH_QUIT.set(remote_windows.clone());
        let remote_window_launcher: csm_engine::RemoteWindowLauncher = {
            let windows = remote_windows.clone();
            Arc::new(move |host_id: &str| windows.open(host_id))
        };
        let reopen_client = peer_client.clone();
        let options = StateOptions { save_path, clean: args.clean, peer_host, peer_client, remote_window_launcher, remote_windows: remote_windows.clone(), ..StateOptions::production() };
        // The Explorer menu switch is the person's own registry: a test run (`--clean`, another config
        // folder) never reads or writes it.
        let options = if explorer_menu_allowed(&args, std::env::var_os("CSM_CONFIG_DIR").is_some()) { options } else { StateOptions { explorer_menu: csm_engine::ExplorerMenu::none(), ..options } };
        let options_autostart = options.autostart.clone();
        let budget = options.shutdown_budget.as_secs_f32();
        let (state, report) = State::load(options);
        // Read before the state moves into the engine; what start does with it is below.
        let reopen_setting = state.app.settings.reopen_remote_windows;
        // The sign-in entry (one per channel) is repaired only when the program it names is gone;
        // the installer's hook moves it on an upgrade. A working entry is never taken over, so copies
        // and development builds cannot fight over it. Not for a test run (`--clean`, another config
        // folder: the entry starts neither).
        if !args.clean
            && args.config_dir.is_none()
            && std::env::var_os("CSM_CONFIG_DIR").is_none()
            && let Some(line) = options_autostart.refresh(true)
        {
            log::info!("autostart: {line}");
        }
        if !args.clean && args.config_dir.is_none() && std::env::var_os("CSM_CONFIG_DIR").is_none() {
            repair_moved_registrations();
        }
        match (&report.path, args.clean) {
            (_, true) => log::info!("state: --clean, starting empty and saving nothing"),
            (Some(p), _) => log::info!("state: {} ({:?})", p.display(), report.source),
            (None, _) => log::info!("state: isolated (CSM_CONFIG_DIR is empty); nothing is saved"),
        }
        let settings = &state.app.settings;
        let theme_kind = if args.latte { ThemeKind::Latte } else { csm_ui::engine_backend::theme_from_setting(&settings.theme) };
        let wpf_import = persist::wpf_state_path().filter(|p| p.is_file()).map(|p| p.display().to_string());
        let folders = [home(), std::env::current_dir().ok()].into_iter().flatten().map(|p| p.display().to_string()).collect();
        let opts =
            EngineOptions { theme: theme_kind, launch_commands: settings.launch_commands.clone(), folders, wpf_import, shutdown_budget_s: budget };
        // Minimized or in the tray on every start (`--autostart` alone changes nothing): see
        // `csm_ui::start_window`. A tray only where the tray module makes one.
        let start = StartWindow::choose(settings.start_minimized, settings.start_minimized_to_tray, tray::POSSIBLE);
        let first_run_import = persist::first_run_wpf_import(args.config_dir.as_deref(), args.clean, report.source);
        let beta_offer = persist::beta_import_offer(args.config_dir.as_deref(), args.clean, report.source);
        let engine = Engine::start(state, csm_ui::app_tools()).unwrap_or_else(|e| start_failed(e));
        if reopen_allowed(&args) {
            reopen = Some((remote_windows, reopen_client, reopen_setting));
        }
        if let Some(p) = &peer_server {
            // Gives it the engine its devices' calls run on, and replays the one thing the person
            // may have chosen before: remote access on, at the address they picked. A fresh install,
            // an upgrade or an import has no such choice, so this starts nothing.
            p.attach(engine.clone());
            resume_peer = Some(p.clone());
        }
        if let Some(path) = beta_offer {
            // A tester's beta data beside a stable build with none of its own: offered, never imported silently.
            engine.offer_beta_import(path);
        }
        (engine, Mode::Real { opts, import: first_run_import }, theme_kind, start)
    };

    // The IPC bridge (`csm`, `csm mcp`): the real app only; the demo's sessions aren't real.
    let window: Arc<OnceLock<egui::Context>> = Arc::new(OnceLock::new());
    let ipc = match &mode {
        Mode::Real { .. } => {
            let raise = window.clone();
            let on_activate: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
                if let Some(ctx) = raise.get() {
                    // Shown too: the window may be hidden to the tray.
                    csm_ui::notify::show_window(ctx);
                }
            });
            match csm_mcp::serve_ipc_with(engine.clone(), csm_mcp::IpcOptions {
                    on_activate: Some(on_activate),
                    clean: args.clean,
                    state_path: persist::state_path(args.config_dir.as_deref()).filter(|_| !args.clean),
                    ..csm_mcp::IpcOptions::default()
                }) {
                Ok(h) => Some(h),
                Err(e) => {
                    log::warn!("ipc: `csm` and `csm mcp` cannot reach this window: {e}");
                    None
                }
            }
        }
        Mode::Demo { .. } => None,
    };

    // The title stays set without the OS title bar: the taskbar and Alt+Tab show it.
    let viewport = egui::ViewportBuilder::default()
        .with_title("CodeShellManager")
        .with_inner_size(theme::size::WINDOW)
        .with_min_inner_size(theme::size::WINDOW_MIN)
        .with_icon(std::sync::Arc::new(csm_ui::app::app_icon(64)));
    // Windows: one title bar, CSM's own (winit keeps the snap styles and the drop shadow; the
    // title bar draws the caption buttons and the edges resize). Elsewhere the OS frame stays.
    #[cfg(windows)]
    let viewport = viewport.with_decorations(false);
    let viewport = with_wayland_app_id(viewport);
    let options = native_options(start.viewport(viewport, start.offscreen()));
    let shutdown = engine.clone();
    // The window opens where it was: the app's first frame restores the saved bounds against
    // these monitors (`csm_ui::placement`), which the event loop below keeps current.
    let monitors = Monitors::default();
    let created = Arc::new(AtomicBool::new(false));
    let (app_monitors, app_created) = (monitors.clone(), created.clone());
    let event_loop = match EventLoop::<eframe::UserEvent>::with_user_event().build() {
        Ok(l) => l,
        Err(e) => {
            eprintln!("event loop: {e}");
            std::process::exit(1);
        }
    };
    let app = eframe::create_native(
        "codeshell",
        options,
        Box::new(move |cc| {
            app_created.store(true, Ordering::Relaxed);
            csm_ui::app::setup(&cc.egui_ctx, theme_kind);
            let ctx = cc.egui_ctx.clone();
            let _ = window.set(ctx.clone());
            let real = matches!(mode, Mode::Real { .. });
            let mut first_run_import = None;
            let backend: Box<dyn csm_ui::Backend> = match mode {
                Mode::Real { opts, import } => {
                    first_run_import = import;
                    Box::new(EngineBackend::new(engine.clone(), opts))
                }
                Mode::Demo { live, restore, shell } => {
                    let repaint: csm_ui::terminal::Repaint = Arc::new(move || ctx.request_repaint());
                    let opts = DemoOptions { live, shell, cwd: home(), now_ms: None, repaint: Some(repaint), theme: theme_kind };
                    let mut b = DemoBackend::new(opts);
                    if restore {
                        b.start_restore();
                    }
                    Box::new(b)
                }
            };
            let import_engine = engine.clone();
            let mut app = csm_ui::CsmApp::new(Box::new(csm_ui::EnginePort::new(engine)), backend, TerminalRenderer::new(fonts));
            // The 0.x import starts only now that the window listens for events: started earlier,
            // its setting changes (the theme) were sent before anyone listened, and the first
            // start drew dark over a light 0.x setup until the next restart.
            if let Some(path) = first_run_import {
                import_wpf_on_first_run(&import_engine, path);
            }
            app.monitors = app_monitors;
            app.window_controls = cfg!(windows);
            if let Some(n) = crash_notice.take() {
                app.toast(&cc.egui_ctx, n);
            }
            let resumed = resume_peer.take().map(|p| resume_remote_access(p, cc.egui_ctx.clone()));
            // Explorer's "Open in CodeShellManager" on a first start: the same tool the running app is
            // handed the folder through. It shows the New session dialog; the person starts the session.
            if let Some(folder) = open_folder.take().filter(|_| real) {
                app.run(&cc.egui_ctx, Action::Tool("session_new_dialog", json!({"folder": folder})));
            }
            let wake_ctx = cc.egui_ctx.clone();
            let dialogs = craft_dialogs::Dialogs::new(Arc::new(move || wake_ctx.request_repaint()));
            // The main window is up: the remote windows the last run left open come back (off the UI thread).
            if let Some((windows, client, enabled)) = reopen.take() {
                reopen_remote_windows(windows, client, enabled);
            }
            // On the main thread, with the event loop running: where the tray must be made.
            let (tray, notifier, clicked) = if real {
                let (click_tx, click_rx) = mpsc::channel();
                let wake_ctx = cc.egui_ctx.clone();
                let notifier = os_notify::OsNotifier::start(click_tx, Arc::new(move || wake_ctx.request_repaint()));
                (tray::TrayHost::start(&cc.egui_ctx), Some(notifier), Some(click_rx))
            } else {
                (None, None, None)
            };
            // Close to tray needs a tray icon to come back from.
            app.background.tray_available = tray.is_some();
            // A start in the tray needs one too: without it, minimized instead.
            let mode = if tray.is_some() { start } else { start.without_tray() };
            app.start = StartUp::new(mode, start.offscreen());
            Ok(Box::new(App { app, dialogs, tray, notifier, clicked, remote: None, resumed }))
        }),
        &event_loop,
    );
    // Set when the event loop ended in a panic: the shutdown then leaves the run marker at
    // "running", so the next start (the relaunch below, or the person's) says it crashed.
    let crashed = Arc::new(AtomicBool::new(false));
    let crashed_exit = crashed.clone();
    let on_exit = move || {
        if let Some(h) = ipc
            && let Err(e) = h.shutdown()
        {
            log::warn!("ipc: {e}");
        }
        shutdown.shutdown();
        if crashed_exit.load(Ordering::Relaxed) {
            log::error!("CodeShellManager stopped after a crash in the window");
            return;
        }
        if let Some(dir) = &diag_dir {
            // A last save that failed keeps the marker from saying "clean": the next start says so.
            match shutdown.unsaved_at_exit() {
                Some(why) => {
                    log::error!("CodeShellManager quit without saving: {why}");
                    csm_engine::diag::end_run_unsaved(dir, &why);
                }
                None => {
                    log::info!("CodeShellManager quit");
                    csm_engine::diag::end_run(dir);
                }
            }
        }
    };
    let mut handler = WithMonitors { inner: app, monitors, read_at: None, on_exit: Some(Box::new(on_exit)) };
    let mut event_loop = event_loop;
    let relaunchable = !args.demo && !args.clean;
    let started = Instant::now();
    // A panic in the window (the panic hook has written its crash report by now) is caught here,
    // so the sessions still shut down and save as on a quit, and the app can start again. The
    // usual one: the graphics driver reset (a driver update, a TDR, standby or an RDP switch), and
    // egui-wgpu and wgpu panic on the lost device instead of reporting it (issue #248).
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| event_loop.run_app_on_demand(&mut handler)));
    let result = match run {
        Ok(r) => r,
        Err(_) => {
            crashed.store(true, Ordering::Relaxed);
            // First: a remote window hit by the same crash is not started again by this dying copy
            // (the relaunch reopens it); the engine's own quit says so too, but later.
            if let Some(w) = CRASH_QUIT.get() {
                w.begin_quit();
            }
            let relaunch = relaunchable && started.elapsed() >= RELAUNCH_MIN_UPTIME;
            if relaunchable && !relaunch {
                log::warn!("not starting again: the crash came {}s after the start", started.elapsed().as_secs());
            }
            // Ends the process, once: the relaunch (if due), the log, exit code 101 (what an
            // uncaught panic exits with).
            let ended = Arc::new(AtomicBool::new(false));
            let finish = move || {
                if ended.swap(true, Ordering::SeqCst) {
                    return;
                }
                if relaunch {
                    relaunch_after_crash();
                }
                csm_engine::diag::flush_log(Duration::from_secs(1));
                std::process::exit(101);
            };
            // The shutdown below runs without the window's own quit before it, maybe with locks
            // the panic left held: if it hangs, this ends the process anyway, so a copy with no
            // window never stays behind (the watchdog and the person would see it as running).
            let deadline = finish.clone();
            let _ = std::thread::Builder::new().name("csm-crash-deadline".into()).spawn(move || {
                std::thread::sleep(CRASH_SHUTDOWN_DEADLINE);
                log::error!("the shutdown after the crash took over {}s; ending without it", CRASH_SHUTDOWN_DEADLINE.as_secs());
                deadline();
            });
            // The panic skipped `exiting`: shut down now (IPC first, so the relaunch is not sent
            // to this dying copy), and catch a second panic so the relaunch still happens.
            if let Some(f) = handler.on_exit.take() {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
            }
            // The window and its graphics state are not dropped: their device is gone, and the
            // process ends here anyway.
            std::mem::forget(handler);
            std::mem::forget(event_loop);
            finish();
            // Only reached when the deadline thread is already ending the process.
            loop {
                std::thread::park();
            }
        }
    };
    // Already run if the loop ended through `exiting`; here for any end that skipped it.
    if let Some(f) = handler.on_exit.take() {
        f();
    }
    if let Err(e) = result {
        eprintln!("event loop: {e}");
        std::process::exit(1);
    }
    if !created.load(Ordering::Relaxed) {
        // eframe logged why (no graphics adapter, no window).
        eprintln!("eframe: the window could not be created");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod icon_file {
    /// The exe's icon (embedded by build.rs) and the installer's shortcut icon are
    /// `assets/codeshell.ico`, generated from the window icon's drawing. Run with
    /// `CSM_WRITE_ICON=1` to regenerate it after changing `csm_ui::app::app_icon`.
    #[test]
    fn the_committed_ico_matches_the_window_icon() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets").join("codeshell.ico");
        let fresh = csm_ui::app::app_icon_ico();
        if std::env::var_os("CSM_WRITE_ICON").is_some() {
            std::fs::write(&path, &fresh).unwrap();
        }
        let committed = std::fs::read(&path).unwrap_or_default();
        assert!(committed == fresh, "{} is stale: run `CSM_WRITE_ICON=1 cargo test -p codeshell icon_file`", path.display());
    }
}

#[cfg(test)]
mod wayland_id {
    use super::*;

    #[test]
    fn the_app_id_is_set_only_where_winit_picks_wayland() {
        fn on(pairs: &[(&str, &str)]) -> bool {
            wayland_session(|n| pairs.iter().find(|(k, _)| *k == n).map(|(_, v)| (*v).to_owned()))
        }
        assert!(on(&[("WAYLAND_DISPLAY", "wayland-0"), ("DISPLAY", ":0")]));
        assert!(on(&[("WAYLAND_SOCKET", "3")]));
        assert!(!on(&[("WAYLAND_DISPLAY", ""), ("DISPLAY", ":0")]));
        assert!(!on(&[("DISPLAY", ":0")]));
    }
}

#[cfg(test)]
mod reopen_rules {
    use super::*;

    #[test]
    fn only_the_real_app_reopens_remote_windows() {
        assert!(reopen_allowed(&Args::default()));
        assert!(!reopen_allowed(&Args { clean: true, ..Args::default() }));
        assert!(!reopen_allowed(&Args { demo: true, ..Args::default() }));
        assert!(!reopen_allowed(&Args { remote: Some("abc".into()), ..Args::default() }));
    }
}

#[cfg(test)]
mod open_folder_args {
    use super::*;

    fn parse(args: &[&str]) -> Args {
        parse_args_from(args.iter().map(OsString::from))
    }

    #[test]
    fn open_folder_takes_its_value_and_leaves_the_rest_alone() {
        let a = parse(&["--clean", "--open-folder", r"C:\Users\me\code"]);
        assert_eq!(a.open_folder.as_deref(), Some(r"C:\Users\me\code"));
        assert!(a.clean);
        assert!(parse(&["--autostart"]).open_folder.is_none());
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_root_through_argv_parsing_is_cleaned_to_the_root() {
        // `"%V"` for C:\ is `"C:\"`, which argv parsing reads as `C:"`.
        let a = parse(&["--open-folder", "C:\""]);
        assert_eq!(folder_to_forward(a.open_folder.as_deref().unwrap_or("")), r"C:\");
        assert_eq!(folder_to_forward("C:"), r"C:\");
        assert_eq!(folder_to_forward(r"D:\My Projects\x\"), r"D:\My Projects\x");
    }

    #[test]
    fn a_hostile_value_is_passed_on_uncleaned_for_the_tool_to_refuse() {
        for raw in ["shell:Downloads", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", r"\?\C:\Windows", "relative", ""] {
            let forwarded = folder_to_forward(raw);
            assert!(csm_core::open_folder::clean(&forwarded).is_err(), "{raw:?} must still be refused downstream");
        }
        assert_eq!(folder_to_forward("\"shell:Downloads\""), "shell:Downloads");
    }

    #[test]
    fn only_the_real_app_touches_the_explorer_menu_switch() {
        assert!(explorer_menu_allowed(&Args::default(), false));
        assert!(!explorer_menu_allowed(&Args { clean: true, ..Args::default() }, false));
        assert!(!explorer_menu_allowed(&Args { demo: true, ..Args::default() }, false));
        assert!(!explorer_menu_allowed(&Args { remote: Some("h".into()), ..Args::default() }, false));
        assert!(!explorer_menu_allowed(&Args { config_dir: Some("x".into()), ..Args::default() }, false));
        assert!(!explorer_menu_allowed(&Args::default(), true));
    }
}

#[cfg(test)]
mod window_end {
    use super::window_end;
    use csm_engine::WindowEnd;

    #[test]
    fn a_panic_or_an_abort_is_a_crash_and_the_rest_is_a_close() {
        assert_eq!(window_end(Some(101), None), WindowEnd::Crashed, "a panic");
        assert_eq!(window_end(Some(0xC000_0409_u32 as i32), None), WindowEnd::Crashed, "an abort on Windows");
        assert_eq!(window_end(Some(0xC000_0005_u32 as i32), None), WindowEnd::Crashed, "an access violation");
        assert_eq!(window_end(None, Some(6)), WindowEnd::Crashed, "SIGABRT");
        assert_eq!(window_end(Some(3), None), WindowEnd::AlreadyOpen);
        assert_eq!(window_end(Some(0), None), WindowEnd::Closed);
        assert_eq!(window_end(Some(1), None), WindowEnd::Closed, "gave up, or Task Manager");
        assert_eq!(window_end(None, Some(15)), WindowEnd::Closed, "SIGTERM");
        assert_eq!(window_end(None, None), WindowEnd::Closed);
    }
}

#[cfg(test)]
mod relaunch {
    use super::*;

    fn args(v: &[&str]) -> Vec<OsString> {
        v.iter().map(OsString::from).collect()
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn the_relaunch_keeps_the_arguments_but_the_folder_and_says_so() {
        let out = relaunch_args(args(&["--autostart", "--config-dir", r"D:\csm", "--open-folder", r"C:\code", "--latte"]));
        assert_eq!(out, strings(&["--autostart", "--config-dir", r"D:\csm", "--latte", "--relaunched"]));
        // A copy that was itself relaunched passes the flag on once, not twice.
        assert_eq!(relaunch_args(args(&["--relaunched"])), strings(&["--relaunched"]));
        assert!(parse_args_from(args(&["--relaunched"])).relaunched);
    }
}
