//! `app` tools: info, settings, recently closed, importing the WPF app's state, quitting, and
//! the toolset switches (filtered by the MCP layer; no-ops here).

use std::path::PathBuf;

use csm_core::models::{AppSettings, SessionStatus, UI_ZOOM_RANGE};
use csm_core::terminal_font::BUILTIN_FAMILY;
use csm_services::system_fonts;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::engine::{Ctx, Reply};
use crate::lifecycle;
use crate::tool::{Caller, Effects, ToolError, ToolOutput, ToolSpec, Toolset, empty_schema, parse_params, schema_of};
use super::keymap;

pub(super) fn specs() -> Vec<ToolSpec> {
    let t = |id, title, summary, toolset, effects, input_schema, run| ToolSpec { id, title, summary, toolset, effects, input_schema, run };
    vec![
        t(
            "app_info",
            "About",
            "Version, the ConPTY in use, where the state is kept, session counts.",
            Toolset::App,
            Effects::READ_ONLY,
            empty_schema,
            app_info,
        ),
        t(
            "settings_get",
            "Settings",
            "All settings (or one, by key). Keys as in state.json (PascalCase) or snake_case. Secrets are not returned.",
            Toolset::App,
            Effects::READ_ONLY,
            schema_of::<GetParams>,
            settings_get,
        ),
        t(
            "settings_set",
            "Change a setting…",
            "Set one setting by key. MCP clients may change only cosmetic settings (theme, fonts, zoom, sidebar layout); everything else is changed in the app. TerminalFontFamily takes an installed family's name (font_list) or \"\" for the built-in font; TerminalSlashedZero takes true, false or null (follow the font). ResumeRemoteControl (default true): a local Claude session that had Remote Control on when it last ran, and where it was not turned off while it ran, starts again with --remote-control.",
            Toolset::App,
            Effects::MUTATES_STATE,
            schema_of::<SetParams>,
            settings_set,
        ),
        t(
            "font_list",
            "Terminal fonts",
            "The font families installed on this computer, monospace ones first, for TerminalFontFamily (\"\" is the built-in JetBrains Mono). monospace_only: true leaves the others out; refresh: true reads the font folders again.",
            Toolset::App,
            Effects::READ_ONLY,
            schema_of::<FontListParams>,
            font_list,
        ),
        t(
            "recently_closed_list",
            "Recently closed",
            "Closed sessions that can be reopened, newest first (index 0).",
            Toolset::App,
            Effects::READ_ONLY,
            empty_schema,
            recently_closed_list,
        ),
        t(
            "session_recent",
            "Recent sessions",
            "The sessions used most recently (up to 10, live or asleep, newest first), without the focused one: the first is the session used before it. Each has its status and how long ago it was used (5m, 3h, 2d). `session_focus` goes to one (waking it).",
            Toolset::Core,
            Effects::READ_ONLY,
            empty_schema,
            session_recent,
        ),
        t(
            "state_import_wpf",
            "Import from CodeShellManager 0.x…",
            "Import sessions, groups and settings from CodeShellManager 0.x's state.json (default: its usual location; the file is only read). Imported sessions arrive asleep; existing ones are kept. Its Open with list is not applied: it waits for the person's answer (open_with_pending). From a file other than 0.x's own, its default command and launch commands are taken only with adopt_launch_settings: true; sessions naming a relative or network SSH file are refused. App and CLI only.",
            Toolset::App,
            Effects::MUTATES_STATE,
            schema_of::<ImportParams>,
            state_import_wpf,
        ),
        t(
            "state_import_beta",
            "Import from the beta…",
            "Bring the sessions and groups of a CodeShellManager beta (its state.json beside this app's data folder; only read) into this app. Offered on the first run of a stable build that has no state of its own. Imported sessions arrive asleep; existing ones are kept. dismiss: true hides the offer. App and CLI only.",
            Toolset::App,
            Effects::MUTATES_STATE,
            schema_of::<ImportBetaParams>,
            state_import_beta,
        ),
        t(
            "app_quit",
            "Quit",
            "Close every session (Claude ones get time to exit cleanly, QuitClaudeConcurrency at a time; see docs/quit.md), save, then signal the app to exit. Sessions restore next time. If the last save fails the app stays open and the call fails saying why; force: true skips the exit waits (also while a quit is already running) and, after a failed save, closes without saving.",
            Toolset::App,
            Effects::MAY_DISCARD_DATA,
            schema_of::<QuitParams>,
            app_quit,
        ),
        t(
            "window_show",
            "Show the window",
            "Bring the app's window to the front, restoring it if it is minimized (the tray icon's Show window).",
            Toolset::App,
            Effects::UI.union(Effects::IDEMPOTENT),
            empty_schema,
            window_show,
        ),
        t(
            "notification_test",
            "Send a test notification",
            "Show a sample OS notification now, to check that notifications reach you (sent even with notifications off; the sound follows ShowNotificationSound).",
            Toolset::App,
            Effects::UI,
            empty_schema,
            notification_test,
        ),
        t(
            "grant_list",
            "MCP grants",
            "Clients allowed to call a tool without asking (\"Always\" on a consent card), each in one project: `scope` is the folder of the session the client ran in, or `none`.",
            Toolset::App,
            Effects::READ_ONLY,
            empty_schema,
            grant_list,
        ),
        t(
            "grant_revoke",
            "Revoke an MCP grant",
            "Make a client ask again before calling a tool (or, without `tool`, before calling any tool), in one `scope` or, without it, everywhere.",
            Toolset::App,
            Effects::MUTATES_STATE.union(Effects::IDEMPOTENT),
            schema_of::<RevokeParams>,
            grant_revoke,
        ),
        t(
            "toolset_enable",
            "Enable toolset",
            "Offer a toolset's tools to this MCP client (core is always on).",
            Toolset::Core,
            Effects::IDEMPOTENT,
            schema_of::<ToolsetParams>,
            toolset_switch,
        ),
        t(
            "toolset_disable",
            "Disable toolset",
            "Stop offering a toolset's tools to this MCP client.",
            Toolset::Core,
            Effects::IDEMPOTENT,
            schema_of::<ToolsetParams>,
            toolset_switch,
        ),
    ]
}

/// The only settings an MCP client (External or Peer) may change, with no consent card: purely
/// cosmetic. Everything else (launch commands, clipboard and close behaviour, MCP offers, secrets,
/// anything added later) is refused for them; the person changes it in the app's Settings.
const MCP_SETTABLE_KEYS: [&str; 27] = [
    "Theme",
    "ThemeDark",
    "ThemeLight",
    "Language",
    "GroupDisplayMode",
    "FilterGridByActiveGroup",
    "PerGroupLayout",
    "ShowGroupsTab",
    "ShowWorktreeClusters",
    "UngroupedSectionExpanded",
    "SearchCollapseAfterNavigate",
    "MaxSearchResults",
    "ShowTerminalStatusDot",
    "SidebarActionIconsMode",
    "TerminalFontFamily",
    "TerminalFontSize",
    "TerminalFontLigatures",
    "TerminalFontWeight",
    "TerminalLetterSpacing",
    "TerminalLineHeight",
    "TerminalPadding",
    "TerminalFontPoints",
    "TerminalSlashedZero",
    "UiZoomPercent",
    "ShowGitBranch",
    "ShowToastNotifications",
    "ShowNotificationSound",
];
const SECRET_KEYS: [&str; 1] = ["AnthropicApiKey"];

/// `snake_case` → `PascalCase` (keys are PascalCase in state.json).
fn pascal(key: &str) -> String {
    if !key.contains('_') && key.chars().next().is_some_and(char::is_uppercase) {
        return key.to_owned();
    }
    key.split('_')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().chain(c).collect::<String>(),
                None => String::new(),
            }
        })
        .collect()
}

/// Every setting, including the Rust app's own ones that `state.json` leaves out while they are
/// at their defaults (so a file the WPF app reads back stays as it wrote it).
fn full_settings(s: &AppSettings) -> Result<Value, serde_json::Error> {
    let mut v = serde_json::to_value(s)?;
    if let Value::Object(m) = &mut v {
        m.entry("OfferMcpToClaude").or_insert(json!(s.offer_mcp_to_claude));
        m.entry("TerminalPadding").or_insert(json!(s.terminal_padding));
        m.entry("TerminalFontPoints").or_insert(json!(s.terminal_font_points));
        m.entry("TerminalSlashedZero").or_insert(json!(s.terminal_slashed_zero));
        m.entry("ClaudeCommands").or_insert(json!(s.claude_commands));
        m.entry("AllowOsc52Clipboard").or_insert(json!(s.allow_osc52_clipboard));
        m.entry("UiZoomPercent").or_insert(json!(s.ui_zoom_percent));
        m.entry("CloseAction").or_insert(json!(s.close_action));
        m.entry("TrayNoticeShown").or_insert(json!(s.tray_notice_shown));
        m.entry("PassSessionNameToClaude").or_insert(json!(s.pass_session_name_to_claude));
        m.entry("ResumeRemoteControl").or_insert(json!(s.resume_remote_control));
        m.entry("ClaudeUsageHistory").or_insert(json!(s.claude_usage_history));
        m.entry("CleanClaudeCopies").or_insert(json!(s.clean_claude_copies));
        m.entry("ShiftEnterNewline").or_insert(json!(s.shift_enter_newline));
        m.entry("OptionAsMeta").or_insert(json!(s.option_as_meta));
        m.entry("CloseButtonSleeps").or_insert(json!(s.close_button_sleeps));
        m.entry("Keymap").or_insert(json!(s.keymap));
        m.entry("StartMinimized").or_insert(json!(s.start_minimized));
        m.entry("StartMinimizedToTray").or_insert(json!(s.start_minimized_to_tray));
        m.entry("ThemeDark").or_insert(json!(s.theme_dark));
        m.entry("ThemeLight").or_insert(json!(s.theme_light));
        m.entry("ReopenRemoteWindows").or_insert(json!(s.reopen_remote_windows));
        m.entry("CheckForUpdates").or_insert(json!(s.check_for_updates));
        m.entry("IndexMaxMb").or_insert(json!(s.index_max_mb));
        m.entry("ClaudeUsageRetentionDays").or_insert(json!(s.claude_usage_retention_days));
        m.entry("QuitClaudeConcurrency").or_insert(json!(s.quit_claude_concurrency));
        m.entry("TerminalScrollbackLines").or_insert(json!(s.terminal_scrollback_lines));
        m.entry("Language").or_insert(json!(s.language));
    }
    Ok(v)
}

fn settings_map(s: &AppSettings) -> Result<Map<String, Value>, ToolError> {
    match full_settings(s) {
        Ok(Value::Object(mut m)) => {
            for k in SECRET_KEYS {
                if let Some(v) = m.get_mut(k) {
                    let set = v.as_str().is_some_and(|x| !x.is_empty());
                    *v = Value::String(if set { "(set)".into() } else { String::new() });
                }
            }
            Ok(m)
        }
        _ => Err(ToolError::Failed("could not read the settings".into())),
    }
}

fn app_info(ctx: &mut Ctx<'_>, _p: Value) -> Reply {
    let live = ctx.state.rt.sessions.len();
    let total = ctx.state.app.sessions.len();
    let path = ctx.state.options.save_path.as_ref().map(|p| p.display().to_string());
    let data = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "platform": std::env::consts::OS,
        "conpty": ctx.state.rt.conpty.get().cloned(),
        "state_path": path,
        "saving": ctx.state.options.saves(),
        "clean": ctx.state.options.clean,
        "sessions": total,
        "live": live,
        "groups": ctx.state.app.groups.len(),
    });
    Ok(ToolOutput::new(format!("CodeShellManager {} — {live} of {total} sessions running.", env!("CARGO_PKG_VERSION")), data))
}

#[derive(Deserialize, schemars::JsonSchema, Default)]
#[serde(default, deny_unknown_fields)]
struct GetParams {
    key: Option<String>,
}

fn settings_get(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: GetParams = parse_params(params)?;
    let m = settings_map(&ctx.state.app.settings)?;
    match p.key {
        None => Ok(ToolOutput::new(format!("{} settings", m.len()), Value::Object(m))),
        Some(k) => {
            let key = pascal(&k);
            let v = m.get(&key).cloned().ok_or_else(|| ToolError::NotFound(format!("no setting `{k}`")))?;
            Ok(ToolOutput::new(format!("{key} = {v}"), json!({"key": key, "value": v})))
        }
    }
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct SetParams {
    key: String,
    value: Value,
}

fn settings_set(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: SetParams = parse_params(params)?;
    let key = pascal(&p.key);
    if key == "AddonApprovals" {
        return Err(ToolError::Refused("add-ons are enabled and disabled with addon_enable and addon_disable (the person sees what they contribute first)".into()));
    }
    if key == keymap::SETTING_KEY {
        return Err(ToolError::Refused("keyboard shortcuts are changed with keymap_set and keymap_reset (each chord is checked for conflicts)".into()));
    }
    let Ok(Value::Object(m)) = full_settings(&ctx.state.app.settings) else {
        return Err(ToolError::Failed("could not read the settings".into()));
    };
    if !m.contains_key(&key) {
        return Err(ToolError::NotFound(format!("no setting `{}`; settings_get lists them", p.key)));
    }
    if ctx.caller.is_external() && !MCP_SETTABLE_KEYS.contains(&key.as_str()) {
        return Err(ToolError::Refused(format!("`{key}` can only be changed by the person: use Settings in the app")));
    }
    if key == FONT_FAMILY_KEY {
        return set_font_family(ctx, &p.value);
    }
    apply_setting(ctx, key, p.value)
}

/// Saves one setting the caller may change (checked by [`settings_set`]), after the checks of its value.
fn apply_setting(ctx: &mut Ctx<'_>, key: String, value: Value) -> Reply {
    let Ok(Value::Object(mut m)) = full_settings(&ctx.state.app.settings) else {
        return Err(ToolError::Failed("could not read the settings".into()));
    };
    m.insert(key.clone(), value.clone());
    let updated: AppSettings =
        serde_json::from_value(Value::Object(m)).map_err(|e| ToolError::InvalidParams(format!("`{key}` cannot be {value}: {e}")))?;
    if key == "CloseAction" && !close_action_ok(&value) {
        return Err(ToolError::InvalidParams("CloseAction is Ask, Tray or Quit (or 0, 1, 2)".into()));
    }
    if key == "UiZoomPercent" && !UI_ZOOM_RANGE.contains(&updated.ui_zoom_percent) {
        return Err(ToolError::InvalidParams(format!("UiZoomPercent is a percentage from {} to {}", UI_ZOOM_RANGE.start(), UI_ZOOM_RANGE.end())));
    }
    if key == "IndexMaxMb" && !csm_core::models::INDEX_MAX_MB_RANGE.contains(&updated.index_max_mb) {
        return Err(ToolError::InvalidParams("IndexMaxMb is from 100 to 102400 (MB)".into()));
    }
    if key == "ClaudeUsageRetentionDays" && !csm_core::models::USAGE_RETENTION_DAYS_RANGE.contains(&updated.claude_usage_retention_days) {
        return Err(ToolError::InvalidParams("ClaudeUsageRetentionDays is from 0 (keep all) to 3650".into()));
    }
    if key == "QuitClaudeConcurrency" && !csm_core::models::QUIT_CLAUDE_CONCURRENCY_RANGE.contains(&updated.quit_claude_concurrency) {
        return Err(ToolError::InvalidParams("QuitClaudeConcurrency is from 1 (one after another) to 8".into()));
    }
    if key == "TerminalScrollbackLines" && !csm_core::models::SCROLLBACK_LINES_RANGE.contains(&updated.terminal_scrollback_lines) {
        return Err(ToolError::InvalidParams("TerminalScrollbackLines is from 500 to 100000 (lines)".into()));
    }
    if key == "TerminalSlashedZero" && !(value.is_boolean() || value.is_null()) {
        return Err(ToolError::InvalidParams("TerminalSlashedZero is true, false, or null (follow the font: on for the built-in one)".into()));
    }
    ctx.state.app.settings = updated;
    ctx.state.persist();
    // Events reach every IPC client: a secret's value never goes out.
    // Masked as `settings_get` masks it: "(set)", or "" once cleared.
    let shown = if SECRET_KEYS.contains(&key.as_str()) {
        json!(if value.as_str().is_some_and(|x| !x.is_empty()) { "(set)" } else { "" })
    } else {
        value.clone()
    };
    ctx.events.emit(crate::Event::SettingChanged { key: key.clone(), value: shown });
    let restart = matches!(key.as_str(), "UseBundledConPty");
    let msg = if restart {
        format!("{key} saved; it takes effect when the app restarts.")
    } else if key == "TerminalScrollbackLines" {
        format!("{key} saved; a session keeps that much from its next start (running ones keep theirs).")
    } else if key == FONT_FAMILY_KEY {
        match value.as_str() {
            Some("") | None => format!("{key} saved: the built-in {BUILTIN_FAMILY}."),
            Some(f) => format!("{key} saved: {f}."),
        }
    } else {
        format!("{key} saved.")
    };
    Ok(ToolOutput::new(msg, json!({"key": key, "value": value})))
}

const FONT_FAMILY_KEY: &str = "TerminalFontFamily";

/// `TerminalFontFamily`: one installed family's name (saved as the font names it), or `""` (or
/// the built-in's name) for the built-in font. A family that is not installed is an error that
/// names close ones. The font folders are read on a worker the first time.
fn set_font_family(ctx: &mut Ctx<'_>, value: &Value) -> Reply {
    use csm_core::terminal_font::{FamilyChoice, family_choice, is_legacy_list};
    let Some(raw) = value.as_str() else {
        return Err(ToolError::InvalidParams(format!("{FONT_FAMILY_KEY} is a font family's name, or \"\" for the built-in {BUILTIN_FAMILY}")));
    };
    if is_legacy_list(raw) {
        return Err(ToolError::InvalidParams(format!("{FONT_FAMILY_KEY} is one family's name (as font_list lists them), not a CSS list")));
    }
    let name = match family_choice(raw) {
        FamilyChoice::BuiltIn => return apply_setting(ctx, FONT_FAMILY_KEY.to_owned(), json!("")),
        FamilyChoice::Installed(n) => n,
    };
    // Known already: no disk access.
    if let Some(c) = system_fonts::cached()
        && let Some(f) = c.find(&name)
    {
        return apply_setting(ctx, FONT_FAMILY_KEY.to_owned(), json!(f.name));
    }
    // Not scanned yet, or installed since the last scan: read the font folders on a worker.
    let refresh = system_fonts::cached().is_some();
    let reply = ctx.park();
    let engine = ctx.engine.clone();
    let started = std::thread::Builder::new().name("csm-font-scan".into()).spawn(move || {
        let catalog = system_fonts::catalog(refresh);
        engine.post(Box::new(move |ctx| {
            let r = match catalog.find(&name) {
                Some(f) => apply_setting(ctx, FONT_FAMILY_KEY.to_owned(), json!(f.name)),
                None => Err(unknown_family(&catalog, &name)),
            };
            if let Some(reply) = reply {
                reply.send(r);
            }
        }));
    });
    match started {
        Ok(_) => Ok(ToolOutput::message("Looking for the font.")),
        Err(e) => Err(ToolError::Failed(format!("could not start the font scan: {e}"))),
    }
}

fn unknown_family(catalog: &system_fonts::Catalog, name: &str) -> ToolError {
    let like = catalog.suggestions(name, 5);
    let hint = if like.is_empty() { String::new() } else { format!(" (installed: {})", like.join(", ")) };
    ToolError::NotFound(format!(
        "no font family `{name}` is installed on this computer{hint}; font_list lists them, and \"\" is the built-in {BUILTIN_FAMILY}"
    ))
}

#[derive(Deserialize, schemars::JsonSchema, Default)]
#[serde(default, deny_unknown_fields)]
struct FontListParams {
    /// Only monospace families (the ones a terminal draws well).
    monospace_only: bool,
    /// Read the font folders again (a font installed since the last look).
    refresh: bool,
}

/// The installed font families for `TerminalFontFamily`, monospace ones first. The font folders
/// are read on a worker (once per run, again with `refresh`).
fn font_list(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: FontListParams = if params.is_null() { FontListParams::default() } else { parse_params(params)? };
    let Some(reply) = ctx.park() else { return Ok(ToolOutput::message("No answer channel.")) };
    let started = std::thread::Builder::new().name("csm-font-list".into()).spawn(move || {
        let catalog = system_fonts::catalog(p.refresh);
        reply.send(Ok(font_list_output(&catalog, p.monospace_only)));
    });
    match started {
        Ok(_) => Ok(ToolOutput::message("Looking.")),
        Err(e) => Err(ToolError::Failed(format!("could not start the font scan: {e}"))),
    }
}

fn font_list_output(catalog: &system_fonts::Catalog, monospace_only: bool) -> ToolOutput {
    let families: Vec<Value> =
        catalog.families.iter().filter(|f| !monospace_only || f.monospace).map(|f| json!({"name": f.name, "monospace": f.monospace})).collect();
    let mono = catalog.families.iter().filter(|f| f.monospace).count();
    let msg = if monospace_only {
        format!("{} monospace font families, and the built-in {BUILTIN_FAMILY}.", families.len())
    } else {
        format!("{} font families ({mono} monospace), and the built-in {BUILTIN_FAMILY}.", families.len())
    };
    ToolOutput::new(msg, json!({"builtin": BUILTIN_FAMILY, "families": families}))
}

/// A value `CloseAction` takes: its name or its number (the enum reads anything else as Ask).
fn close_action_ok(v: &Value) -> bool {
    match v {
        Value::String(t) => ["Ask", "Tray", "Quit"].contains(&t.as_str()),
        Value::Number(n) => n.as_i64().and_then(csm_core::models::CloseAction::from_number).is_some(),
        _ => false,
    }
}

/// The Recent menu's list (Ctrl+Shift+E), ordered by `csm_core::recent_sessions`.
fn session_recent(ctx: &mut Ctx<'_>, _p: Value) -> Reply {
    let snap = super::current(ctx);
    let now = crate::session::now_ms();
    let picked = csm_core::recent_sessions::pick_default(&ctx.state.app.sessions, snap.focused.as_deref());
    let list: Vec<Value> = picked
        .iter()
        .filter_map(|s| snap.session(&s.id).map(|v| (s, v)))
        .map(|(s, v)| {
            json!({
                "session_id": v.id,
                "name": v.name,
                "folder": v.folder_short,
                "status": v.status,
                "asleep": v.asleep,
                "last_used_ms": if s.last_activity_at.is_never() { None } else { s.last_activity_at.epoch_ms() },
                "ago": csm_core::recent_sessions::ago_for(&s.last_activity_at, now),
            })
        })
        .collect();
    Ok(ToolOutput::new(format!("{} recent", list.len()), json!(list)))
}

fn recently_closed_list(ctx: &mut Ctx<'_>, _p: Value) -> Reply {
    let list: Vec<Value> = ctx
        .state
        .app
        .recently_closed
        .iter()
        .enumerate()
        .map(|(i, e)| {
            json!({
                "index": i,
                "name": e.name,
                "subtitle": e.subtitle(),
                "command": e.command,
                "folder": e.working_folder,
                "closed_at": e.closed_at.as_str(),
            })
        })
        .collect();
    Ok(ToolOutput::new(format!("{} recently closed", list.len()), json!(list)))
}

#[derive(Deserialize, schemars::JsonSchema, Default)]
#[serde(default, deny_unknown_fields)]
struct ImportParams {
    /// Path to the WPF app's state.json. Default: %AppData%\CodeShellManager\state.json.
    path: Option<String>,
    /// Take the file's DefaultCommand and LaunchCommands even though `path` is not 0.x's own
    /// state file (they decide what runs). Always taken from the default location.
    adopt_launch_settings: bool,
}

/// A state file bigger than this is not a CodeShellManager state file.
const MAX_WPF_STATE_BYTES: u64 = 32 * 1024 * 1024;

/// What the worker read from the WPF app's state file.
struct WpfRead {
    state: csm_core::models::AppState,
    /// The file's `Settings` object, mapped on the engine thread (`csm_core::wpf_settings`).
    settings: Value,
    /// Its Open with list after `sanitize_imported` (disk checks: done here, on the worker).
    open_with: Vec<csm_core::models::OpenWithEntry>,
}

/// Reads the WPF `state.json` (never writes it). The `Settings` object is taken out before the
/// rest is parsed, so a bad setting never costs the sessions; it is read value by value later.
fn read_wpf(path: &std::path::Path) -> Result<WpfRead, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    if !meta.is_file() || meta.len() > MAX_WPF_STATE_BYTES {
        return Err(format!("{} is not a CodeShellManager state file", path.display()));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    let text = String::from_utf8_lossy(&bytes);
    let not_state = |e: &dyn std::fmt::Display| format!("{} is not a CodeShellManager state file: {e}", path.display());
    let mut root: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| not_state(&e))?;
    let Some(obj) = root.as_object_mut() else { return Err(not_state(&"not a JSON object")) };
    let settings = obj.remove("Settings").unwrap_or(Value::Null);
    let state = serde_json::from_value(root).map(csm_core::state::normalize).map_err(|e| not_state(&e))?;
    let offered = csm_core::wpf_settings::map(&settings, &AppSettings::default());
    let open_with = if offered.open_with_seeded { super::open::sanitize_imported(&offered.open_with) } else { Vec::new() };
    Ok(WpfRead { state, settings, open_with })
}

/// MCP clients may not run it: it sets the default and launch commands and offers editors.
fn refused_for_mcp() -> ToolError {
    ToolError::Refused("importing CodeShellManager 0.x decides what runs (commands, editors); do it in the app or with `csm state-import-wpf`".into())
}

/// Refused before any consent card (`tools::precheck`).
pub(super) fn precheck(id: &str, caller: &Caller) -> Option<ToolError> {
    (id == "state_import_wpf" && caller.is_external()).then(refused_for_mcp).or_else(|| {
        (id == "state_import_beta" && caller.is_external()).then(|| ToolError::Refused("importing from a beta decides what runs; do it in the app or with `csm state-import-beta`".into()))
    })
}

#[derive(Deserialize, schemars::JsonSchema, Default)]
#[serde(default, deny_unknown_fields)]
struct ImportBetaParams {
    /// Hide the offer instead of importing.
    dismiss: bool,
}

/// The first-run offer to import a beta's sessions (`persist::beta_import_offer`): reads the beta's
/// `state.json` on a worker (never writes it) and adds its groups and sessions, asleep. Settings,
/// notes and add-ons are not touched.
fn state_import_beta(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    if ctx.caller.is_external() {
        return Err(ToolError::Refused("importing from a beta is for the app and the CLI".into()));
    }
    let p: ImportBetaParams = if params.is_null() { ImportBetaParams::default() } else { parse_params(params)? };
    if p.dismiss {
        ctx.state.rt.beta_offer = None;
        ctx.state.touch();
        return Ok(ToolOutput::message("The offer is hidden."));
    }
    let path = ctx.state.rt.beta_offer.clone().or_else(crate::persist::beta_state_path).ok_or_else(|| ToolError::NotFound("no beta data folder on this platform".into()))?;
    let reply = ctx.park();
    let engine = ctx.engine.clone();
    let worker = move || {
        let result = read_beta(&path);
        engine.post(Box::new(move |ctx| {
            let r = match result {
                Err(msg) => Err(ToolError::Failed(msg)),
                Ok(imported) if let Some(why) = super::backup::refuse_unsafe_sessions(&imported.sessions) => Err(ToolError::Refused(why)),
                Ok(mut imported) => {
                    let (sessions, groups) = merge_sessions(ctx, &mut imported);
                    ctx.state.rt.beta_offer = None;
                    ctx.state.persist();
                    Ok(ToolOutput::new(format!("Imported {sessions} sessions (asleep) and {groups} groups from the beta."), json!({"sessions": sessions, "groups": groups})))
                }
            };
            crate::lifecycle::after_step(ctx.state, ctx.engine);
            if let Some(reply) = reply {
                reply.send(r);
            }
        }));
    };
    std::thread::Builder::new().name("csm-import".into()).spawn(worker).map_err(|e| ToolError::Failed(format!("could not start the import: {e}")))?;
    Ok(ToolOutput::message("Importing."))
}

/// Reads a beta's `state.json` (v2 format; never written).
fn read_beta(path: &std::path::Path) -> Result<csm_core::models::AppState, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    if !meta.is_file() || meta.len() > MAX_WPF_STATE_BYTES {
        return Err(format!("{} is not a CodeShellManager state file", path.display()));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))?;
    csm_core::state::parse(&String::from_utf8_lossy(&bytes)).map_err(|e| format!("{} is not a CodeShellManager state file: {e}", path.display()))
}

fn state_import_wpf(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    if ctx.caller.is_external() {
        return Err(refused_for_mcp());
    }
    let p: ImportParams = parse_params(params)?;
    let default = crate::persist::wpf_state_path();
    let path = match p.path.filter(|s| !s.trim().is_empty()) {
        Some(s) => PathBuf::from(s.trim()),
        None => default.clone().ok_or_else(|| ToolError::NotFound("no default location on this platform; pass `path`".into()))?,
    };
    // Another file than 0.x's own (any file someone was handed) gives its launch settings only
    // when asked, as a `.csm` backup does (SEC-87).
    let take_launch = p.adopt_launch_settings || default.as_deref() == Some(path.as_path());
    let reply = ctx.park();
    let engine = ctx.engine.clone();
    let worker = move || {
        let result = read_wpf(&path);
        engine.post(Box::new(move |ctx| {
            let r = match result {
                Err(msg) => Err(ToolError::Failed(msg)),
                // The same check a `.csm` backup gets: SSH files must be absolute local paths.
                Ok(read) if let Some(why) = super::backup::refuse_unsafe_sessions(&read.state.sessions) => Err(ToolError::Refused(why)),
                Ok(read) => Ok(merge(ctx, read, take_launch)),
            };
            crate::lifecycle::after_step(ctx.state, ctx.engine);
            if let Some(reply) = reply {
                reply.send(r);
            }
        }));
    };
    std::thread::Builder::new().name("csm-import".into()).spawn(worker).map_err(|e| ToolError::Failed(format!("could not start the import: {e}")))?;
    Ok(ToolOutput::message("Importing."))
}

/// Adds the groups and sessions of `imported` that are not here yet (by id; sessions arrive asleep).
fn merge_sessions(ctx: &mut Ctx<'_>, imported: &mut csm_core::models::AppState) -> (usize, usize) {
    let mut groups = 0;
    for g in imported.groups.drain(..) {
        if !g.id.trim().is_empty() && !ctx.state.app.groups.iter().any(|x| x.id == g.id) {
            ctx.state.app.groups.push(g);
            groups += 1;
        }
    }
    let mut sessions = 0;
    for mut s in imported.sessions.drain(..) {
        if s.id.trim().is_empty() || ctx.state.app.sessions.iter().any(|x| x.id == s.id) {
            continue;
        }
        s.is_dormant = true;
        s.status = SessionStatus::Idle;
        if !s.group_id.is_empty() && !ctx.state.app.groups.iter().any(|g| g.id == s.group_id) {
            s.group_id.clear();
        }
        ctx.state.app.sessions.push(s);
        sessions += 1;
    }
    for (i, g) in ctx.state.app.groups.iter_mut().enumerate() {
        g.sort_order = i32::try_from(i).unwrap_or(i32::MAX);
    }
    (sessions, groups)
}

/// Puts our default command and launch commands back over the mapped ones (they were not asked
/// for). True when the file had different ones.
fn keep_launch_settings(mapped: &mut csm_core::wpf_settings::WpfSettingsImport, ours: &csm_core::models::AppSettings) -> bool {
    let differs = mapped.settings.default_command != ours.default_command || mapped.settings.launch_commands != ours.launch_commands;
    mapped.settings.default_command.clone_from(&ours.default_command);
    mapped.settings.launch_commands.clone_from(&ours.launch_commands);
    mapped.changed.retain(|k| !matches!(*k, "DefaultCommand" | "LaunchCommands"));
    differs
}

/// Adds the imported groups and sessions that are not here yet (by id; sessions arrive asleep),
/// takes the 0.x settings that map onto ours, and offers its Open with list for consent.
fn merge(ctx: &mut Ctx<'_>, read: WpfRead, take_launch: bool) -> ToolOutput {
    let WpfRead { state: mut imported, settings, open_with } = read;
    let (sessions, groups) = merge_sessions(ctx, &mut imported);
    // Settings: value by value; anything unusable is skipped and logged, never fatal.
    let mut mapped = csm_core::wpf_settings::map(&settings, &ctx.state.app.settings);
    let launch_kept = !take_launch && keep_launch_settings(&mut mapped, &ctx.state.app.settings);
    for line in &mapped.skipped {
        log::warn!("import 0.x settings: {line}");
    }
    ctx.state.app.settings = mapped.settings;
    if let Ok(m) = settings_map(&ctx.state.app.settings) {
        for key in &mapped.changed {
            if let Some(v) = m.get(*key) {
                ctx.events.emit(crate::Event::SettingChanged { key: (*key).to_owned(), value: v.clone() });
            }
        }
    }
    // The Open with list runs programs: it waits for the person's answer.
    let offered = super::open::offer_pending(ctx, open_with);
    ctx.state.persist();
    let mut msg = format!("Imported {sessions} sessions (asleep) and {groups} groups");
    if !mapped.changed.is_empty() {
        msg.push_str(&format!(", and {} settings", mapped.changed.len()));
    }
    msg.push('.');
    if launch_kept {
        msg.push_str(" Its default command and launch commands were not taken (adopt_launch_settings: true takes them).");
    }
    if offered > 0 {
        msg.push_str(&format!(" {offered} editors from CodeShellManager 0.x are waiting for your OK."));
    }
    ToolOutput::new(
        msg,
        json!({
            "sessions": sessions,
            "groups": groups,
            "settings": {"changed": mapped.changed, "skipped": mapped.skipped},
            "open_with_pending": offered,
            "launch_settings_adopted": !launch_kept,
            "launch_commands": ctx.state.app.settings.launch_commands,
        }),
    )
}

#[derive(Deserialize, schemars::JsonSchema, Default)]
#[serde(default, deny_unknown_fields)]
struct QuitParams {
    /// Stop waiting for sessions to exit on their own: everything still running is stopped now.
    /// Also works while a quit is already running (the shutdown board's "Force close now"). When
    /// the quit's last save failed (the app stays open, saying why), it closes without saving.
    force: bool,
}

fn app_quit(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: QuitParams = if params.is_null() { QuitParams::default() } else { parse_params(params)? };
    if ctx.caller.is_external() {
        // Allowed (it needs consent), but say what happens.
        log::info!("quit requested by an MCP client");
    }
    let reply = ctx.park();
    lifecycle::quit(ctx, p.force, reply);
    Ok(ToolOutput::message("Quitting."))
}

fn window_show(ctx: &mut Ctx<'_>, _p: Value) -> Reply {
    ctx.events.emit(crate::Event::WindowShowRequested);
    Ok(ToolOutput::message("Showing the window."))
}

fn notification_test(ctx: &mut Ctx<'_>, _p: Value) -> Reply {
    ctx.events.emit(crate::Event::NotificationTestRequested);
    Ok(ToolOutput::message("Sent a test notification. If none appeared, check the system's notification settings for this app."))
}

fn grant_list(ctx: &mut Ctx<'_>, _p: Value) -> Reply {
    let list: Vec<Value> = ctx.state.app.mcp_grants.iter().map(|g| json!({"client": g.client, "tool": g.tool, "scope": g.scope})).collect();
    Ok(ToolOutput::new(format!("{} grants", list.len()), json!(list)))
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct RevokeParams {
    /// The client name, as `grant_list` shows it.
    client: String,
    /// One tool id; omit to revoke every grant this client has.
    #[serde(default)]
    tool: Option<String>,
    /// One scope (a project folder key, or `none`), as `grant_list` shows it; omit for every scope.
    #[serde(default)]
    scope: Option<String>,
}

fn grant_revoke(ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: RevokeParams = parse_params(params)?;
    let before = ctx.state.app.mcp_grants.len();
    ctx.state
        .app
        .mcp_grants
        .retain(|g| !(g.client == p.client && p.tool.as_ref().is_none_or(|t| &g.tool == t) && p.scope.as_ref().is_none_or(|s| &g.scope == s)));
    let removed = before - ctx.state.app.mcp_grants.len();
    if removed > 0 {
        ctx.state.persist();
    }
    let what = p.tool.as_deref().map_or_else(|| "any tool".to_string(), |t| format!("`{t}`"));
    let msg = if removed == 0 { format!("{} had no grant for {what}.", p.client) } else { format!("{} asks again before calling {what}.", p.client) };
    Ok(ToolOutput::new(msg, json!({"client": p.client, "tool": p.tool, "removed": removed})))
}

#[derive(Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
struct ToolsetParams {
    /// `groups`, `layout`, `runs`, `git`, `notes`, `search` or `app`.
    toolset: String,
}

fn toolset_switch(_ctx: &mut Ctx<'_>, params: Value) -> Reply {
    let p: ToolsetParams = parse_params(params)?;
    let t = Toolset::from_id(&p.toolset).ok_or_else(|| ToolError::InvalidParams(format!("no toolset `{}`", p.toolset)))?;
    // The MCP layer keeps the per-client set; the app and CLI always see every tool.
    Ok(ToolOutput::new(format!("{} toolset noted.", t.title()), json!({"toolset": t.id()})))
}

#[cfg(test)]
mod tests {
    use super::pascal;

    #[test]
    fn keys() {
        assert_eq!(pascal("use_bundled_con_pty"), "UseBundledConPty");
        assert_eq!(pascal("ShowGitBranch"), "ShowGitBranch");
        assert_eq!(pascal("theme"), "Theme");
    }
}
