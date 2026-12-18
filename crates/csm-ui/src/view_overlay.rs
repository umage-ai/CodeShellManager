//! The per-client view overlay (`docs/design/remote-csm.md`, section 2.3).
//!
//! The engine keeps the view state per app: the focused session, the rail tab, the layouts, the
//! inbox panel, the inspector, the group view, the window placements, and each group's collapse,
//! tear-off and dock. A remote client keeps its own copy of these. A call that is only a UI
//! change, and that the engine does nothing else with, runs against that copy. Every other call
//! is forwarded to the server.
//!
//! Nothing is wired into the live app yet. The engine stays the owner, and server-side callers
//! keep using the engine's own view state.
//!
//! - [`route`] classifies a call from its tool and params (see [`Route`]).
//! - [`apply`] runs a [`Route::Local`] or [`Route::Focus`] call against a [`ViewOverlay`], given
//!   the groups and sessions it needs to check the call ([`ViewFacts`]).
//!
//! Open items before wiring (`docs/design/remote-csm.md`, section 2.3):
//! - An overlay focus does not do the server's extras from `lifecycle::focus`: the result
//!   acknowledgement (`rt.acknowledge`) and the last-activity stamp. Any overlay focus must be
//!   forwarded, or replayed to the server, for those.
//! - `inbox_next` is forwarded, because the engine runs a focus for it. It declares
//!   `UI | LAUNCHES_PROCESS` (it can wake a session; Allan, 2026-11-23), so the declaration alone
//!   keeps it off the overlay and MCP callers are asked.
//! - A rail tab switch (`view_set` with a `rail_tab`, `rail_tab_next`, `rail_tab_prev`) is the
//!   client's own: [`Route::RailTab`] switches the overlay's tab, as the engine does, and focuses
//!   a session in the group when it should ([`Applied::Focused`], never a wake). The caller then
//!   sends `session_focus` for that session, never the rail call itself: the host's own rail tab
//!   must not follow a laptop.
//! - Themes are per client (Allan, 2026-11-23): `theme_set` runs against the overlay, which holds
//!   the client's own mode and dark and light theme ids. A client checks an id against its own
//!   `theme_list` (the engine's registry is the server's), passed in as [`ViewFacts::themes`]: an unknown id,
//!   or a light theme in `dark`, is refused as the engine refuses it.
//!
//! Ordering for a focus ([`Applied::Focused`] with `wake` set). [`apply`] commits the local focus
//! at once, before the caller sends `session_wake`. If the wake fails, the engine has focused
//! nothing, so the caller must put back the overlay it cloned before calling [`apply`]. The
//! overlay never keeps a focus that the server did not make. (Design section 2.3 says the same.)

use std::collections::{BTreeMap, BTreeSet};

use csm_core::models::{ALL_LAYOUT_KEY, GroupLayout, InspectorTab, LayoutMode, MAX_GRID_SIDE, WindowPlacementState, WindowSlot, parse_grid_preset};
use csm_engine::{Effects, GroupView, Snapshot, ToolError, parse_params};
use serde::Deserialize;
use serde_json::Value;

use crate::backend::ToolInfo;

/// The one tool that is UI-only in part: a local focus, and a `session_wake` when asleep.
pub const SESSION_FOCUS: &str = "session_focus";

/// The UI-only tools the overlay models: [`apply`] has an arm for each. `view_set` is listed;
/// its `rail_tab` form is [`Route::RailTab`] (see [`route`]).
pub const MODELLED_UI: &[&str] = &[
    "view_set",
    "layout_set",
    "inspector_show",
    "inspector_panel_set",
    "inbox_panel_set",
    "window_placement_set",
    "group_collapse",
    "group_tear_off",
    "group_dock",
    "theme_set",
];

/// The rail tab steps: [`Route::RailTab`], like `view_set` with a `rail_tab`.
const RAIL_STEPS: &[&str] = &["rail_tab_next", "rail_tab_prev"];

/// The session, group and back/forward steps: [`Route::Step`].
const NAV_STEPS: &[&str] = &["session_focus_next", "session_focus_prev", "group_focus_next", "group_focus_prev", "session_back", "session_forward"];

/// Most sessions the back list remembers (the engine's own).
const FOCUS_HISTORY_MAX: usize = 100;

/// UI tools the engine answers for itself: the pane steps pick the next awake session, so the
/// client forwards them.
const FORWARDED_UI: &[&str] = &["pane_focus_next", "pane_focus_prev"];

/// The window-placement size limit, in physical pixels (the engine's own).
const MAX_WINDOW_PX: i32 = 1 << 16;

/// How a client routes a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    /// UI-only and modelled by the overlay: applied to it, never sent.
    Local,
    /// `session_focus`: a local focus, plus `session_wake` when the session is asleep.
    Focus,
    /// A rail tab switch: `view_set` with a `rail_tab`, `rail_tab_next` or `rail_tab_prev`. Applied
    /// to the overlay, which may focus a session in the group ([`Applied::Focused`]); the caller
    /// then sends `session_focus` for it, never the rail call (the host keeps its own rail tab).
    RailTab,
    /// A step to another awake session (`session_focus_next`, `group_focus_next`, `session_back` and
    /// the like). The overlay picks it from the client's own focus and history; the caller sends
    /// `session_focus` for it, never the step (the host keeps its own focus).
    Step,
    /// Sent to the server: every call that is not UI-only.
    Forward,
    /// UI-only, but its state is not in the overlay (the window's own OS actions, add-on screens,
    /// a session's status). The caller runs it in its own UI or forwards it. It is never dropped.
    UiNotModelled,
}

/// Whether the effects are UI-only: `CHANGES_UI_STATE`, with `IDEMPOTENT` allowed beside it.
/// `IDEMPOTENT` says the result is stable; it does not change any state, so it does not count.
/// Every other effect bit (launch, input, mutation, network, content...) makes the call forwarded.
pub fn is_ui_only(effects: Effects) -> bool {
    effects.difference(Effects::IDEMPOTENT) == Effects::CHANGES_UI_STATE
}

/// The route of a call, from its tool and params. The declared effects decide what is UI-only
/// (`inbox_next` declares a launch, so it is forwarded); the `rail_tab` form of `view_set` is
/// [`Route::RailTab`] rather than [`Route::Local`], because it can focus a session.
pub fn route(tool: &ToolInfo, params: &Value) -> Route {
    if tool.id == SESSION_FOCUS {
        let focus_effects = Effects::UI.union(Effects::LAUNCHES_PROCESS);
        return if tool.effects.difference(Effects::IDEMPOTENT) == focus_effects { Route::Focus } else { Route::Forward };
    }
    if !is_ui_only(tool.effects) {
        return Route::Forward;
    }
    if (tool.id == "view_set" && params.get("rail_tab").is_some_and(|tab| !tab.is_null())) || RAIL_STEPS.contains(&tool.id.as_str()) {
        return Route::RailTab;
    }
    if NAV_STEPS.contains(&tool.id.as_str()) {
        return Route::Step;
    }
    if FORWARDED_UI.contains(&tool.id.as_str()) {
        return Route::Forward;
    }
    if MODELLED_UI.contains(&tool.id.as_str()) { Route::Local } else { Route::UiNotModelled }
}

/// One session, as the overlay checks calls against it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionFact {
    pub id: String,
    /// The group id; empty when the session is ungrouped.
    pub group: String,
    pub asleep: bool,
}

/// The groups and sessions a UI-only call is checked against, as the server has them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ViewFacts {
    /// Group ids, in sidebar order (the rail tab steps follow it).
    pub groups: Vec<String>,
    /// Sessions, in sidebar order.
    pub sessions: Vec<SessionFact>,
    /// The themes the client itself can draw (its own `theme_list`), not the server's. `theme_set`
    /// checks an id against it, the way the engine's `theme_set` checks its registry. Empty until
    /// the client supplies it, in which case every theme id is refused.
    pub themes: Vec<ThemeFact>,
}

/// One theme the client can draw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemeFact {
    pub id: String,
    /// `true` for a dark theme (a `dark` slot takes it), `false` for a light one.
    pub dark: bool,
}

impl ViewFacts {
    /// The facts of a snapshot. The client adds its themes with [`ViewFacts::with_themes`].
    pub fn from_snapshot(snap: &Snapshot) -> Self {
        Self {
            groups: snap.groups.iter().map(|g| g.id.clone()).collect(),
            sessions: snap.sessions.iter().map(|s| SessionFact { id: s.id.clone(), group: s.group_id.clone(), asleep: s.asleep }).collect(),
            themes: Vec::new(),
        }
    }

    /// The same facts with the client's own theme list.
    #[must_use]
    pub fn with_themes(mut self, themes: Vec<ThemeFact>) -> Self {
        self.themes = themes;
        self
    }

    /// Why `id` cannot be a `dark` (or `light`) theme, or `None`. The same rule as the engine's.
    fn theme_unavailable(&self, id: &str, dark: bool) -> Option<String> {
        let want = if dark { "dark" } else { "light" };
        match self.themes.iter().find(|t| t.id == id) {
            Some(t) if t.dark == dark => None,
            Some(_) => Some(format!("`{id}` is not a {want} theme")),
            None if id.contains('.') => Some(format!("`{id}` is not available: its add-on is not enabled, or has no such theme")),
            None => Some(format!("`{id}` is not a theme")),
        }
    }

    fn session(&self, id: &str) -> Option<&SessionFact> {
        self.sessions.iter().find(|s| s.id == id)
    }

    fn has_session(&self, id: &str) -> bool {
        self.session(id).is_some()
    }

    fn has_group(&self, id: &str) -> bool {
        self.groups.iter().any(|g| g == id)
    }

    fn require_group(&self, id: &str) -> Result<(), ToolError> {
        if self.has_group(id) { Ok(()) } else { Err(ToolError::NotFound(format!("no group `{id}`"))) }
    }

    fn require_session(&self, id: &str) -> Result<&SessionFact, ToolError> {
        self.session(id).ok_or_else(|| ToolError::NotFound(format!("no session `{id}`")))
    }
}

/// A client's copy of the view state. The fields match the engine's; see the module docs. Saved per
/// host by a remote window (`csm-remote`'s `connect`), so it serializes; a missing field is its
/// default.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ViewOverlay {
    /// The focused session.
    pub focused: Option<String>,
    /// The rail's group; `None` is "All".
    pub rail_tab: Option<String>,
    /// Layout per group id, plus [`ALL_LAYOUT_KEY`].
    pub layouts: BTreeMap<String, GroupLayout>,
    pub inbox_open: bool,
    pub inbox_height: Option<f32>,
    pub inspector: Option<InspectorTab>,
    /// The inspector's dragged width. Per client: a remote window keeps its own, never the host's.
    pub inspector_width: Option<f32>,
    pub view: GroupView,
    /// Window slots by key: `main`, `group:<id>` and `pane:<session id>`.
    pub windows: BTreeMap<String, WindowSlot>,
    /// Groups whose section is collapsed (the headers view).
    pub collapsed: BTreeSet<String>,
    /// Groups living in their own window.
    pub torn_off: BTreeSet<String>,
    /// The session last focused in each group: the group's rail tab brings it back (issue #137).
    /// The snapshot does not carry it, so a client seeds it from the server's state.
    pub group_focus: BTreeMap<String, String>,
    /// The sessions focused before this one, newest last (`session_back`). Not saved, as in the engine.
    #[serde(skip)]
    pub focus_back: Vec<String>,
    /// The sessions `session_back` left, newest last (`session_forward`); a new focus clears it.
    #[serde(skip)]
    pub focus_forward: Vec<String>,
    /// The client's theme mode (`dark`, `light` or `system`); `None` until the client chooses
    /// (it then draws its own default). Themes are per client, not the server's setting.
    pub theme: Option<String>,
    /// The theme id drawn in dark mode; `None` is the client's default.
    pub theme_dark: Option<String>,
    /// The theme id drawn in light mode; `None` is the client's default.
    pub theme_light: Option<String>,
}

impl Default for ViewOverlay {
    fn default() -> Self {
        Self {
            focused: None,
            rail_tab: None,
            layouts: BTreeMap::new(),
            inbox_open: true,
            inbox_height: None,
            inspector: None,
            inspector_width: None,
            view: GroupView::default(),
            windows: BTreeMap::new(),
            collapsed: BTreeSet::new(),
            torn_off: BTreeSet::new(),
            group_focus: BTreeMap::new(),
            focus_back: Vec::new(),
            focus_forward: Vec::new(),
            theme: None,
            theme_dark: None,
            theme_light: None,
        }
    }
}

impl ViewOverlay {
    /// The view state of a snapshot. `group_focus` is not in a snapshot and starts empty. The
    /// theme is not in a snapshot either (it is a setting, and per client): it starts unset.
    pub fn from_snapshot(snap: &Snapshot) -> Self {
        Self {
            focused: snap.focused.clone(),
            rail_tab: snap.rail_tab.clone(),
            layouts: snap.layouts.clone(),
            inbox_open: snap.inbox_open,
            inbox_height: snap.inbox_height,
            inspector: snap.inspector,
            inspector_width: snap.inspector_width,
            view: snap.view,
            windows: snap.windows.clone(),
            collapsed: snap.groups.iter().filter(|g| !g.expanded).map(|g| g.id.clone()).collect(),
            torn_off: snap.groups.iter().filter(|g| g.torn_off).map(|g| g.id.clone()).collect(),
            group_focus: BTreeMap::new(),
            focus_back: Vec::new(),
            focus_forward: Vec::new(),
            theme: None,
            theme_dark: None,
            theme_light: None,
        }
    }

    /// The layout key the panes use now: the rail tab's group in the rail view, else `__ALL__`.
    pub fn layout_key(&self) -> String {
        match (self.view, &self.rail_tab) {
            (GroupView::Rail, Some(g)) => g.clone(),
            _ => ALL_LAYOUT_KEY.to_owned(),
        }
    }

    /// The layout key a call's `group` param names: `None` is the layout shown now.
    fn key_of(&self, facts: &ViewFacts, group: Option<&str>) -> Result<String, ToolError> {
        match group {
            None => Ok(self.layout_key()),
            Some("all") | Some(ALL_LAYOUT_KEY) => Ok(ALL_LAYOUT_KEY.to_owned()),
            Some(g) => {
                facts.require_group(g)?;
                Ok(g.to_owned())
            }
        }
    }

    /// The local part of a focus, as the engine's `lifecycle::focus` does it: the focused
    /// session, the group's memory, the layouts' reveal and the rail tab. Waking is the caller's.
    /// The caller must restore its clone if the wake fails (see the module docs: ordering).
    fn focus(&mut self, fact: &SessionFact) {
        if let Some(left) = self.focused.clone().filter(|l| *l != fact.id) {
            self.focus_back.retain(|x| *x != left);
            self.focus_back.push(left);
            if self.focus_back.len() > FOCUS_HISTORY_MAX {
                self.focus_back.remove(0);
            }
            self.focus_forward.clear();
        }
        self.show(fact);
    }

    /// [`Self::focus`] without the history: a step back or forward moves the lists itself.
    fn show(&mut self, fact: &SessionFact) {
        self.focused = Some(fact.id.clone());
        let group = fact.group.as_str();
        if !group.is_empty() {
            self.group_focus.insert(group.to_owned(), fact.id.clone());
        }
        for (key, layout) in self.layouts.iter_mut() {
            layout.reveal(&fact.id, key.as_str() == ALL_LAYOUT_KEY || key.as_str() == group);
        }
        if self.view == GroupView::Rail && self.rail_tab.as_deref().is_some_and(|tab| tab != group) {
            self.rail_tab = (!group.is_empty()).then(|| group.to_owned());
        }
    }

    /// One of [`NAV_STEPS`], as the engine does it, from the overlay's own focus, group memory and
    /// history. Returns the session focused, or `None` at an end. Never a sleeping session.
    fn nav_step(&mut self, facts: &ViewFacts, id: &str, params: Value) -> Result<Option<String>, ToolError> {
        if matches!(id, "session_back" | "session_forward") {
            return Ok(self.history_step(facts, id == "session_back"));
        }
        let p: OrderParams = parse_params(params)?;
        let order = nav_order(facts, p.order);
        let forward = matches!(id, "session_focus_next" | "group_focus_next");
        let fact = if matches!(id, "session_focus_next" | "session_focus_prev") {
            let at = self.focused.as_deref().and_then(|f| order.iter().position(|s| s.id == f));
            steps(at, order.len(), forward).into_iter().filter_map(|i| order.get(i).copied()).find(|s| !s.asleep)
        } else {
            let groups: Vec<&str> = facts.groups.iter().map(String::as_str).chain(std::iter::once("")).collect();
            let here = self.focused.as_deref().and_then(|f| facts.session(f)).map(|s| nav_group(facts, s));
            let at = here.and_then(|h| groups.iter().position(|g| *g == h));
            steps(at, groups.len(), forward).into_iter().filter_map(|i| groups.get(i).copied()).find_map(|g| {
                let inside = |s: &&SessionFact| !s.asleep && nav_group(facts, s) == g;
                let last = self.group_focus.get(g).and_then(|id| order.iter().copied().filter(inside).find(|s| s.id == *id));
                last.or_else(|| order.iter().copied().find(inside))
            })
        };
        Ok(fact.cloned().map(|f| {
            self.focus(&f);
            f.id
        }))
    }

    /// One step through the focus history, as the engine's `session_back` and `session_forward`:
    /// sessions that are gone or asleep are dropped on the way.
    fn history_step(&mut self, facts: &ViewFacts, back: bool) -> Option<String> {
        loop {
            let id = if back { self.focus_back.pop() } else { self.focus_forward.pop() }?;
            if self.focused.as_deref() == Some(id.as_str()) {
                continue;
            }
            let Some(fact) = facts.session(&id).filter(|s| !s.asleep).cloned() else { continue };
            if let Some(left) = self.focused.clone() {
                if back { self.focus_forward.push(left) } else { self.focus_back.push(left) }
            }
            self.show(&fact);
            return Some(id);
        }
    }

    /// A rail tab switch, as the engine's `view_set`, `rail_tab_next` and `rail_tab_prev` do it:
    /// the tab (`all` is no tab), then a session in the group when the focused one is not already
    /// in it. That is the group's remembered session when it is awake, else the group's first awake
    /// session, else none (a tab never wakes). Returns the session focused, if any. A refused call
    /// changes nothing.
    fn rail_tab_call(&mut self, facts: &ViewFacts, id: &str, params: Value) -> Result<Option<String>, ToolError> {
        let (view, tab) = if RAIL_STEPS.contains(&id) {
            // The engine ignores the params of a step, so the overlay does too.
            (None, self.rail_step(facts, id == "rail_tab_next"))
        } else {
            let p: ViewSetParams = parse_params(params)?;
            let Some(tab) = p.rail_tab else { return Err(ToolError::InvalidParams("give a `rail_tab`".into())) };
            if tab != "all" {
                facts.require_group(&tab)?;
            }
            (p.view, tab)
        };
        if let Some(v) = view {
            self.view = v;
        }
        self.rail_tab = (tab != "all").then(|| tab.clone());
        let Some(fact) = (tab != "all").then(|| self.group_tab_focus(facts, &tab)).flatten().cloned() else { return Ok(None) };
        self.focus(&fact);
        Ok(Some(fact.id))
    }

    /// The tab after (or before) the current one: All first, then the groups in order, wrapping.
    fn rail_step(&self, facts: &ViewFacts, forward: bool) -> String {
        let tabs: Vec<&str> = std::iter::once("all").chain(facts.groups.iter().map(String::as_str)).collect();
        let now = self.rail_tab.as_deref().unwrap_or("all");
        let n = tabs.len();
        let at = tabs.iter().position(|t| *t == now).unwrap_or(0);
        let to = if forward { (at + 1) % n } else { (at + n - 1) % n };
        tabs.get(to).copied().unwrap_or("all").to_owned()
    }

    /// The session to focus when the rail switches to `group` (the engine's `group_tab_focus`).
    fn group_tab_focus<'a>(&self, facts: &'a ViewFacts, group: &str) -> Option<&'a SessionFact> {
        let in_group = |id: &str| facts.session(id).filter(|s| s.group == group);
        if self.focused.as_deref().is_some_and(|f| in_group(f).is_some()) {
            return None;
        }
        let remembered = self.group_focus.get(group).and_then(|id| in_group(id)).filter(|s| !s.asleep);
        remembered.or_else(|| facts.sessions.iter().find(|s| s.group == group && !s.asleep))
    }

    fn theme_set(&mut self, facts: &ViewFacts, p: ThemeSetParams) -> Result<(), ToolError> {
        if p.mode.is_none() && p.dark.is_none() && p.light.is_none() {
            return Err(ToolError::InvalidParams("give `mode`, `dark` or `light`".into()));
        }
        let mode = match p.mode {
            Some(m) => {
                let m = m.trim().to_ascii_lowercase();
                if !matches!(m.as_str(), "dark" | "light" | "system") {
                    return Err(ToolError::InvalidParams(format!("mode `{m}` is not dark, light or system")));
                }
                Some(m)
            }
            None => None,
        };
        for (id, dark) in [(&p.dark, true), (&p.light, false)] {
            let Some(id) = id else { continue };
            if id.is_empty() || id.len() > MAX_THEME_ID || id.chars().any(char::is_control) {
                return Err(ToolError::InvalidParams("a theme id is 1-128 characters with no control characters".into()));
            }
            if let Some(why) = facts.theme_unavailable(id, dark) {
                return Err(ToolError::InvalidParams(why));
            }
        }
        if let Some(m) = mode {
            self.theme = Some(m);
        }
        if let Some(d) = p.dark {
            self.theme_dark = Some(d);
        }
        if let Some(l) = p.light {
            self.theme_light = Some(l);
        }
        Ok(())
    }

    fn view_set(&mut self, p: ViewSetParams) {
        if let Some(v) = p.view {
            self.view = v;
        }
    }

    fn layout_set(&mut self, facts: &ViewFacts, p: LayoutSetParams) -> Result<(), ToolError> {
        let key = self.key_of(facts, p.group.as_deref())?;
        let mut layout = self.layouts.get(&key).cloned().unwrap_or_default();
        if let Some(m) = p.mode {
            layout.mode = m.into();
        }
        if let Some(preset) = &p.preset {
            let (cols, rows) = parse_grid_preset(preset)
                .ok_or_else(|| ToolError::InvalidParams(format!("no grid preset `{preset}` (1, 2, 4x1, 6x1, 2x2, 3x2, 6x2, 3x3)")))?;
            layout.grid_cols = cols;
            layout.grid_rows = rows;
            layout.mode = LayoutMode::Grid;
        }
        for (name, v) in [("cols", p.cols), ("rows", p.rows)] {
            if let Some(n) = v {
                if !(1..=MAX_GRID_SIDE).contains(&n) {
                    return Err(ToolError::InvalidParams(format!("`{name}` must be 1-{MAX_GRID_SIDE}")));
                }
                if name == "cols" {
                    layout.grid_cols = n;
                } else {
                    layout.grid_rows = n;
                }
                layout.mode = LayoutMode::Grid;
            }
        }
        if let Some(free) = p.free {
            if !free.is_object() {
                return Err(ToolError::InvalidParams("`free` must be a JSON object".into()));
            }
            if serde_json::to_string(&free).map_or(usize::MAX, |t| t.len()) > MAX_FREE_BYTES {
                return Err(ToolError::InvalidParams("`free` is larger than 64 KiB".into()));
            }
            layout.free_tree = Some(free);
        }
        self.layouts.insert(key, layout);
        Ok(())
    }

    /// The engine's rules: a width is 200-2000 logical pixels, `reset` clears it, and not both.
    fn inspector_panel_set(&mut self, p: InspectorPanelParams) -> Result<(), ToolError> {
        match (p.width, p.reset) {
            (Some(_), true) => Err(ToolError::InvalidParams("give width or reset, not both".into())),
            (None, false) => Err(ToolError::InvalidParams("give width or reset".into())),
            (Some(w), false) => {
                if !w.is_finite() || !(200.0..=2000.0).contains(&w) {
                    return Err(ToolError::InvalidParams("width must be 200-2000".into()));
                }
                self.inspector_width = Some(w);
                Ok(())
            }
            (None, true) => {
                self.inspector_width = None;
                Ok(())
            }
        }
    }

    fn inbox_panel_set(&mut self, p: InboxPanelParams) -> Result<(), ToolError> {
        if let Some(h) = p.height {
            if !h.is_finite() || !(40.0..=2000.0).contains(&h) {
                return Err(ToolError::InvalidParams("height must be 40-2000".into()));
            }
            self.inbox_height = Some(h);
        }
        if let Some(open) = p.open {
            self.inbox_open = open;
        }
        Ok(())
    }

    fn window_placement_set(&mut self, facts: &ViewFacts, p: WindowPlacementParams) -> Result<(), ToolError> {
        if !(1..=MAX_WINDOW_PX).contains(&p.width) || !(1..=MAX_WINDOW_PX).contains(&p.height) {
            return Err(ToolError::InvalidParams(format!("width and height must be 1-{MAX_WINDOW_PX}")));
        }
        if !(24..=2400).contains(&p.dpi) {
            return Err(ToolError::InvalidParams("dpi must be 24-2400".into()));
        }
        if p.window != "main" && !window_key_is_known(facts, &p.window) {
            return match p.window.split_once(':') {
                Some(("group", _)) | Some(("pane", _)) => Err(ToolError::NotFound(format!("no window `{}`", p.window))),
                _ => Err(ToolError::InvalidParams("`window` is `main`, `group:<id>` or `pane:<session id>`".into())),
            };
        }
        let placement = WindowPlacementState { left: p.left, top: p.top, width: p.width, height: p.height, dpi: p.dpi };
        self.windows.insert(p.window, WindowSlot { placement, maximized: p.maximized });
        // Windows of groups and sessions that are gone are forgotten, as the engine does.
        self.windows.retain(|key, _| key.as_str() == "main" || window_key_is_known(facts, key));
        Ok(())
    }
}

/// Whether a window key names a group or session the facts have. `main` is not checked here.
fn window_key_is_known(facts: &ViewFacts, key: &str) -> bool {
    match key.split_once(':') {
        Some(("group", id)) => facts.has_group(id),
        Some(("pane", id)) => facts.has_session(id),
        _ => false,
    }
}

/// The result of [`apply`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// The overlay now holds the call's result. Nothing is sent.
    Local,
    /// A session was focused on the overlay (by `session_focus`, or by a rail tab switch, which
    /// never wakes). The caller sends `session_focus` to the server for it; when `wake` is set the
    /// session is asleep there, and the server's focus wakes it.
    Focused { session_id: String, wake: bool },
    /// Not applied here: the call is forwarded, or it is UI-only but not modelled (see
    /// [`Route::UiNotModelled`]). The caller runs or forwards it.
    NotInOverlay,
}

/// The group a session sits in for the steps: "" when it has none, or one that no longer exists.
fn nav_group<'a>(facts: &ViewFacts, s: &'a SessionFact) -> &'a str {
    if facts.has_group(&s.group) { s.group.as_str() } else { "" }
}

/// The sessions in the steps' order: `order` (known ids, the first time each), else each group in
/// order, then the ungrouped. The sleeping ones too: a step may start from one.
fn nav_order(facts: &ViewFacts, order: Option<Vec<String>>) -> Vec<&SessionFact> {
    let mut seen = BTreeSet::new();
    match order {
        Some(ids) => ids.iter().filter_map(|id| facts.session(id)).filter(|s| seen.insert(s.id.as_str())).collect(),
        None => {
            let groups = facts.groups.iter().map(String::as_str).chain(std::iter::once(""));
            groups.flat_map(|g| facts.sessions.iter().filter(move |s| nav_group(facts, s) == g)).collect()
        }
    }
}

/// The places to try after (or before) `at` among `n`, nearest first, with no wrap; from nowhere, all
/// of them from the first (or the last).
fn steps(at: Option<usize>, n: usize, forward: bool) -> Vec<usize> {
    if forward { (at.map_or(0, |a| a + 1)..n).collect() } else { (0..at.unwrap_or(n)).rev().collect() }
}

/// One of the steps between sessions as the client runs it when the host does not list it (an office
/// on 2.0.0): the overlay needs nothing of the host but `session_focus`.
pub fn own_step(id: &str) -> Option<ToolInfo> {
    NAV_STEPS.contains(&id).then(|| ToolInfo {
        id: id.to_owned(),
        title: String::new(),
        summary: String::new(),
        toolset: csm_engine::Toolset::Core,
        effects: Effects::CHANGES_UI_STATE,
        input_schema: Value::Null,
    })
}

/// Runs a call against the overlay when its [`route`] is [`Route::Local`], [`Route::Focus`],
/// [`Route::RailTab`] or [`Route::Step`].
/// A forwarded call, and a UI-only call the overlay does not model, return
/// [`Applied::NotInOverlay`] and change nothing.
///
/// An error is what the engine would return for the same params on the same state (the same
/// [`ToolError`] kinds), and changes nothing.
pub fn apply(overlay: &mut ViewOverlay, facts: &ViewFacts, tool: &ToolInfo, params: Value) -> Result<Applied, ToolError> {
    match route(tool, &params) {
        Route::Forward | Route::UiNotModelled => return Ok(Applied::NotInOverlay),
        Route::Focus => {
            let p: IdParams = parse_params(params)?;
            return focus_call(overlay, facts, &p.session_id);
        }
        Route::RailTab => {
            return Ok(match overlay.rail_tab_call(facts, &tool.id, params)? {
                Some(session_id) => Applied::Focused { session_id, wake: false },
                None => Applied::Local,
            });
        }
        Route::Step => {
            return Ok(match overlay.nav_step(facts, &tool.id, params)? {
                Some(session_id) => Applied::Focused { session_id, wake: false },
                None => Applied::Local,
            });
        }
        Route::Local => {}
    }
    match tool.id.as_str() {
        "view_set" => {
            overlay.view_set(parse_params(params)?);
            Ok(Applied::Local)
        }
        "theme_set" => {
            overlay.theme_set(facts, parse_params(params)?)?;
            Ok(Applied::Local)
        }
        "layout_set" => {
            overlay.layout_set(facts, parse_params(params)?)?;
            Ok(Applied::Local)
        }
        "inspector_show" => {
            let p: InspectorParams = parse_params(params)?;
            overlay.inspector = p.tab.into();
            Ok(Applied::Local)
        }
        "inspector_panel_set" => {
            overlay.inspector_panel_set(parse_params(params)?)?;
            Ok(Applied::Local)
        }
        "inbox_panel_set" => {
            overlay.inbox_panel_set(parse_params(params)?)?;
            Ok(Applied::Local)
        }
        "window_placement_set" => {
            overlay.window_placement_set(facts, parse_params(params)?)?;
            Ok(Applied::Local)
        }
        "group_collapse" => {
            let p: CollapseParams = parse_params(params)?;
            facts.require_group(&p.group_id)?;
            if p.collapsed {
                overlay.collapsed.insert(p.group_id);
            } else {
                overlay.collapsed.remove(&p.group_id);
            }
            Ok(Applied::Local)
        }
        "group_tear_off" => {
            let p: GroupParams = parse_params(params)?;
            facts.require_group(&p.group_id)?;
            overlay.torn_off.insert(p.group_id);
            Ok(Applied::Local)
        }
        "group_dock" => {
            let p: GroupParams = parse_params(params)?;
            facts.require_group(&p.group_id)?;
            overlay.torn_off.remove(&p.group_id);
            Ok(Applied::Local)
        }
        _ => Ok(Applied::NotInOverlay),
    }
}

/// A focus on the overlay: the local part, and whether the session is asleep (to be woken).
fn focus_call(overlay: &mut ViewOverlay, facts: &ViewFacts, id: &str) -> Result<Applied, ToolError> {
    let fact = facts.require_session(id)?.clone();
    overlay.focus(&fact);
    Ok(Applied::Focused { session_id: fact.id, wake: fact.asleep })
}

/// The longest theme id accepted.
const MAX_THEME_ID: usize = 128;

/// The largest `free` layout accepted, serialized (the engine's limit).
const MAX_FREE_BYTES: usize = 64 * 1024;

/// The `session_focus_next` family's params.
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct OrderParams {
    order: Option<Vec<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IdParams {
    session_id: String,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct ThemeSetParams {
    mode: Option<String>,
    dark: Option<String>,
    light: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GroupParams {
    group_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CollapseParams {
    group_id: String,
    collapsed: bool,
}

/// The `view_set` fields. A non-null `rail_tab` is [`Route::RailTab`]; on the local route it is
/// null, which is accepted and ignored, as the engine ignores it (no rail tab in the call is no change).
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct ViewSetParams {
    view: Option<GroupView>,
    rail_tab: Option<String>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum ModeParam {
    Focus,
    Side,
    Overview,
    Grid,
    Free,
    Board,
}

impl From<ModeParam> for LayoutMode {
    fn from(m: ModeParam) -> Self {
        match m {
            ModeParam::Focus => LayoutMode::Focus,
            ModeParam::Side => LayoutMode::Side,
            ModeParam::Overview => LayoutMode::Overview,
            ModeParam::Grid => LayoutMode::Grid,
            ModeParam::Free => LayoutMode::Free,
            ModeParam::Board => LayoutMode::Board,
        }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct LayoutSetParams {
    group: Option<String>,
    mode: Option<ModeParam>,
    preset: Option<String>,
    cols: Option<u8>,
    rows: Option<u8>,
    free: Option<Value>,
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum InspectorParam {
    Notes,
    Runs,
    Git,
    Session,
    Usage,
    Docs,
    Hidden,
}

impl From<InspectorParam> for Option<InspectorTab> {
    fn from(t: InspectorParam) -> Self {
        match t {
            InspectorParam::Notes => Some(InspectorTab::Notes),
            InspectorParam::Runs => Some(InspectorTab::Runs),
            InspectorParam::Git => Some(InspectorTab::Git),
            InspectorParam::Session => Some(InspectorTab::Session),
            InspectorParam::Usage => Some(InspectorTab::Usage),
            InspectorParam::Docs => Some(InspectorTab::Docs),
            InspectorParam::Hidden => None,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectorParams {
    tab: InspectorParam,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InspectorPanelParams {
    /// Logical pixels (200-2000).
    width: Option<f32>,
    /// Back to the default width.
    #[serde(default)]
    reset: bool,
}

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
struct InboxPanelParams {
    open: Option<bool>,
    height: Option<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WindowPlacementParams {
    window: String,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
    dpi: i32,
    #[serde(default)]
    maximized: bool,
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::collections::BTreeSet;
    use std::mem::discriminant;
    use std::sync::{Arc, OnceLock};

    use csm_core::models::{AppState, SessionGroup, ShellSession};
    use csm_engine::{Caller, Engine};
    use serde_json::json;

    use super::*;
    use crate::backend::{EnginePort, ToolPort};

    /// The tools of the real registry (the demo engine's, which is the app's plus the demo's
    /// stand-ins). Read once: a demo engine is started only for this list.
    fn registry_tools() -> Arc<[ToolInfo]> {
        static TOOLS: OnceLock<Arc<[ToolInfo]>> = OnceLock::new();
        TOOLS
            .get_or_init(|| {
                let engine = crate::demo_engine().expect("the demo engine starts");
                EnginePort::new(engine).tools()
            })
            .clone()
    }

    fn tool(id: &str) -> ToolInfo {
        registry_tools().iter().find(|t| t.id == id).cloned().unwrap_or_else(|| panic!("`{id}` is in the registry"))
    }

    fn info(id: &str, effects: Effects) -> ToolInfo {
        ToolInfo { id: id.into(), title: String::new(), summary: String::new(), toolset: csm_engine::Toolset::Core, effects, input_schema: json!({}) }
    }

    /// The ids of the generated catalogue rows in `docs/tools.md` whose effects include `ui`.
    fn catalogue_ui_ids() -> Vec<String> {
        let doc = include_str!("../../../docs/tools.md");
        let begin = doc.find("<!-- xtask:tools:begin").expect("the catalogue begins in docs/tools.md");
        let end = doc.find("<!-- xtask:tools:end").expect("the catalogue ends in docs/tools.md");
        let mut ids = Vec::new();
        for line in doc[begin..end].lines() {
            let cells: Vec<&str> = line.split('|').map(str::trim).collect();
            if cells.len() < 5 || !cells[1].starts_with('`') {
                continue;
            }
            let Some(id) = cells[1].split('`').nth(1) else { continue };
            if cells[3].split(',').map(str::trim).any(|e| e == "ui") {
                ids.push(id.to_owned());
            }
        }
        ids
    }

    /// The fixed routes of the registry's UI-only tools. Written out here, not taken from the
    /// module's own lists, so a new UI tool fails the tests until someone decides its route.
    const FIXED_LOCAL: &[&str] = &[
        "view_set",
        "layout_set",
        "inspector_show",
        "inspector_panel_set",
        "inbox_panel_set",
        "window_placement_set",
        "group_collapse",
        "group_tear_off",
        "group_dock",
        "theme_set",
    ];
    /// UI-effect tools that the client forwards: those that also launch or mutate. `remote_window_open` launches a process, so it is not UI-only; the app
    /// starts it before any port sees the call. The pane steps are UI-only and forwarded (`FORWARDED_UI`).
    const FIXED_FORWARD: &[&str] = &["inbox_next", "remote_window_open", "pane_focus_next", "pane_focus_prev"];
    /// The rail tab steps: applied to the overlay, which focuses a session; the host's rail is kept.
    const FIXED_RAIL: &[&str] = &["rail_tab_next", "rail_tab_prev"];
    /// The session, group and back/forward steps: the same, from the client's own focus and history.
    const FIXED_STEPS: &[&str] =
        &["session_focus_next", "session_focus_prev", "group_focus_next", "group_focus_prev", "session_back", "session_forward"];
    const FIXED_NOT_MODELLED: &[&str] = &[
        // The connect dialog belongs to the laptop's own window: a remote window never offers it,
        // and the app opens it before any port sees the call.
        "peer_connect_open",
        // The remembered custom grids are a stored preference (the engine's `UiState::custom_grids`),
        // not per-client view state. An overlay `layout_set` does not remember a custom size either.
        "grid_preset_forget",
        "session_status_clear",
        "window_show",
        "notification_test",
        // Opens the New session dialog in the app's own window.
        "session_new_dialog",
        // Hides the engine's update badge (runtime state, the same for every client).
        "update_dismiss",
        "session_annotate",
        "screen_open",
        "screen_close",
        "screen_pop_out",
        "screen_dock",
        "pane_float",
        "pane_dock",
        "pane_tear_off",
        "pane_minimize",
        "pane_maximize",
        "pane_restore",
    ];

    /// The fixed route of a UI-only tool; `None` when the table does not list it.
    fn fixed_route(id: &str) -> Option<Route> {
        if id == SESSION_FOCUS {
            Some(Route::Focus)
        } else if FIXED_LOCAL.contains(&id) {
            Some(Route::Local)
        } else if FIXED_RAIL.contains(&id) {
            Some(Route::RailTab)
        } else if FIXED_STEPS.contains(&id) {
            Some(Route::Step)
        } else if FIXED_FORWARD.contains(&id) {
            Some(Route::Forward)
        } else if FIXED_NOT_MODELLED.contains(&id) {
            Some(Route::UiNotModelled)
        } else {
            None
        }
    }

    #[test]
    fn the_catalogue_lists_ui_tools() {
        let rows = catalogue_ui_ids();
        assert!(rows.len() >= 15, "the docs list the ui tools: {rows:?}");
        for id in [SESSION_FOCUS, "group_tear_off", "inbox_next", "view_set"] {
            assert!(rows.iter().any(|r| r == id), "`{id}` is a catalogue row");
        }
    }

    #[test]
    fn ui_only_is_the_ui_effect_with_idempotent_at_most() {
        assert!(is_ui_only(Effects::CHANGES_UI_STATE));
        assert!(is_ui_only(Effects::CHANGES_UI_STATE | Effects::IDEMPOTENT), "a stable UI call is still UI-only");
        assert!(!is_ui_only(Effects::IDEMPOTENT), "a read is not a UI call");
        assert!(!is_ui_only(Effects::empty()));
        assert!(!is_ui_only(Effects::CHANGES_UI_STATE | Effects::LAUNCHES_PROCESS));
        assert!(!is_ui_only(Effects::CHANGES_UI_STATE | Effects::MUTATES_STATE));
        assert!(!is_ui_only(Effects::CHANGES_UI_STATE | Effects::SENDS_INPUT));
    }

    #[test]
    fn routes_follow_the_effects_and_the_forwarded_forms() {
        let none = json!({});
        assert_eq!(route(&info("layout_set", Effects::UI), &none), Route::Local);
        assert_eq!(route(&info("view_set", Effects::UI), &none), Route::Local);
        assert_eq!(route(&info("view_set", Effects::UI), &json!({"view": "headers"})), Route::Local);
        assert_eq!(route(&info("view_set", Effects::UI), &json!({"rail_tab": null})), Route::Local, "a null rail tab is no rail tab");
        assert_eq!(
            route(&info("view_set", Effects::UI), &json!({"rail_tab": "work"})),
            Route::RailTab,
            "a rail tab can focus a session: the overlay switches it, the host only gets the focus"
        );
        assert_eq!(route(&info("rail_tab_next", Effects::UI), &none), Route::RailTab);
        assert_eq!(route(&info("rail_tab_prev", Effects::UI), &none), Route::RailTab);
        assert_eq!(route(&info("window_show", Effects::UI | Effects::IDEMPOTENT), &none), Route::UiNotModelled);
        assert_eq!(route(&info("session_new", Effects::MUTATES_STATE | Effects::LAUNCHES_PROCESS), &none), Route::Forward);
        assert_eq!(route(&info("layout_set", Effects::UI | Effects::MUTATES_STATE), &none), Route::Forward, "a mutation is never local");
        assert_eq!(route(&info(SESSION_FOCUS, Effects::UI | Effects::LAUNCHES_PROCESS), &none), Route::Focus);
        // Focus without the launch is not the focus route: it goes to the server.
        assert_eq!(route(&info(SESSION_FOCUS, Effects::UI), &none), Route::Forward);
        assert_eq!(route(&info("inbox_next", Effects::UI.union(Effects::LAUNCHES_PROCESS)), &none), Route::Forward);
        assert_eq!(route(&info("theme_set", Effects::UI | Effects::IDEMPOTENT), &none), Route::Local, "themes are per client");
    }

    /// A laptop's steps move its own focus and leave the office's alone.
    #[test]
    fn the_steps_follow_the_clients_own_focus_and_history() {
        let facts = world();
        let mut o = ViewOverlay::default();
        let mut go = |id: &str, params: Value| match apply(&mut o, &facts, &tool(id), params).unwrap() {
            Applied::Focused { session_id, wake: false } => Some(session_id),
            Applied::Local => None,
            other => panic!("{id}: {other:?}"),
        };
        let none = || json!({});
        // Work (a; b sleeps), home (d), then the ungrouped (c); no wrap at either end.
        assert_eq!(go("session_focus_next", none()).as_deref(), Some("a"), "from nowhere: the first");
        assert_eq!(go("session_focus_prev", none()), None);
        assert_eq!(go("session_focus_next", none()).as_deref(), Some("d"), "b is asleep: skipped");
        assert_eq!(go("group_focus_next", none()).as_deref(), Some("c"));
        assert_eq!(go("group_focus_next", none()), None);
        // The order given wins: unknown, repeated and sleeping ids are skipped.
        assert_eq!(go("session_focus_next", json!({"order": ["c", "nope", "b", "c", "a"]})).as_deref(), Some("a"));
        assert_eq!(go("session_back", none()).as_deref(), Some("c"));
        assert_eq!(go("session_back", none()).as_deref(), Some("d"));
        assert_eq!(go("session_forward", none()).as_deref(), Some("c"));
        assert_eq!(go("group_focus_prev", none()).as_deref(), Some("d"));
        assert_eq!(go("session_forward", none()), None, "a new focus clears Forward");
        assert!(apply(&mut o, &facts, &tool("session_focus_next"), json!({"order": "a"})).is_err());
        assert_eq!(o.focused.as_deref(), Some("d"), "a refused step changes nothing");
    }

    /// Sleep the session you are in and press Down: the one below it, not the top of the list.
    #[test]
    fn the_steps_start_from_a_sleeping_session_and_from_a_group_with_none_awake() {
        let mut facts = world();
        facts.sessions.push(SessionFact { id: "e".into(), group: "work".into(), asleep: false });
        let from = |facts: &ViewFacts, at: &str, id: &str| {
            let mut o = ViewOverlay { focused: Some(at.into()), ..ViewOverlay::default() };
            match apply(&mut o, facts, &own_step(id).unwrap(), json!({})).unwrap() {
                Applied::Focused { session_id, .. } => Some(session_id),
                _ => None,
            }
        };
        assert_eq!(from(&facts, "b", "session_focus_next").as_deref(), Some("e"));
        assert_eq!(from(&facts, "b", "session_focus_prev").as_deref(), Some("a"));
        facts.sessions.iter_mut().filter(|s| s.group == "home").for_each(|s| s.asleep = true);
        assert_eq!(from(&facts, "d", "group_focus_next").as_deref(), Some("c"));
        assert_eq!(from(&facts, "d", "group_focus_prev").as_deref(), Some("a"));
        assert!(own_step("session_close").is_none());
    }

    #[test]
    fn inbox_next_declares_a_launch_and_is_forwarded() {
        let t = tool("inbox_next");
        assert!(t.effects.contains(Effects::LAUNCHES_PROCESS), "it can wake a session: {:?}", t.effects);
        assert!(t.effects.needs_consent(), "so an MCP caller is asked");
        assert!(!is_ui_only(t.effects));
        assert_eq!(route(&t, &json!({})), Route::Forward);
        assert_eq!(route(&tool("view_set"), &json!({"rail_tab": "work"})), Route::RailTab);
        assert_eq!(route(&tool("theme_set"), &json!({"mode": "dark"})), Route::Local);
    }

    #[test]
    fn every_ui_effect_tool_in_the_docs_is_routed_on_purpose() {
        for id in catalogue_ui_ids() {
            let t =
                registry_tools().iter().find(|t| t.id == id).cloned().unwrap_or_else(|| panic!("`{id}` is in docs/tools.md but not in the registry"));
            assert!(t.effects.contains(Effects::CHANGES_UI_STATE), "`{id}` changes the UI");
            let want = fixed_route(&id).unwrap_or_else(|| panic!("`{id}` is in docs/tools.md with no fixed route"));
            assert_eq!(route(&t, &json!({})), want, "`{id}` ({:?})", t.effects);
        }
    }

    #[test]
    fn every_registry_tool_routes_by_its_fixed_table() {
        let tools = registry_tools();
        let doc = include_str!("../../../docs/tools.md");
        let catalogue = catalogue_ui_ids();
        let mut seen = BTreeSet::new();
        for t in tools.iter().filter(|t| !t.id.starts_with("demo_")) {
            let r = route(t, &json!({}));
            if t.id != SESSION_FOCUS && !is_ui_only(t.effects) {
                assert_eq!(r, Route::Forward, "`{}` ({:?})", t.id, t.effects);
                assert!(
                    matches!(fixed_route(&t.id), None | Some(Route::Forward)),
                    "`{}` is not UI-only, so its only fixed route is Forward",
                    t.id
                );
                if FIXED_FORWARD.contains(&t.id.as_str()) {
                    seen.insert(t.id.clone());
                }
                continue;
            }
            let want = fixed_route(&t.id)
                .unwrap_or_else(|| panic!("`{}` is UI-only ({:?}) and has no fixed route: decide it in view_overlay's tests", t.id, t.effects));
            assert_eq!(r, want, "`{}` ({:?})", t.id, t.effects);
            seen.insert(t.id.clone());
            // A UI-only tool is documented: a catalogue row, or an app-registered `pane_*` tool
            // that the catalogue's prose names.
            if t.id.starts_with("pane_") {
                assert!(doc.contains(&format!("`{}`", t.id)), "`{}` is UI-only but not in docs/tools.md", t.id);
            } else {
                assert!(catalogue.contains(&t.id), "`{}` is UI-only but not a catalogue row in docs/tools.md", t.id);
            }
        }
        // No stale rows: every id in the fixed table is a UI-only tool of the registry.
        for id in FIXED_LOCAL.iter().chain(FIXED_FORWARD).chain(FIXED_RAIL).chain(FIXED_STEPS).chain(FIXED_NOT_MODELLED).chain([&SESSION_FOCUS]) {
            assert!(seen.contains(*id), "`{id}` is in the fixed table but is not a UI-only registry tool");
        }
        // The module's lists are the fixed ones.
        assert_eq!(MODELLED_UI, FIXED_LOCAL, "MODELLED_UI is the fixed table");
        assert_eq!(FIXED_LOCAL.len(), 10, "ten modelled UI tools");
    }

    /// Facts for a small fixed world: groups `work` and `home`; sessions `a` (work, awake), `b`
    /// (work, asleep), `c` (ungrouped, awake) and `d` (home, awake).
    fn world() -> ViewFacts {
        let sess = |id: &str, group: &str, asleep: bool| SessionFact { id: id.into(), group: group.into(), asleep };
        ViewFacts {
            groups: ["work", "home"].iter().map(|s| s.to_string()).collect(),
            sessions: vec![sess("a", "work", false), sess("b", "work", true), sess("c", "", false), sess("d", "home", false)],
            themes: [("dark", true), ("light", false), ("tones.night", true), ("latte", false)]
                .iter()
                .map(|(id, dark)| ThemeFact { id: (*id).into(), dark: *dark })
                .collect(),
        }
    }

    fn run(overlay: &mut ViewOverlay, facts: &ViewFacts, id: &str, params: Value) -> Result<Applied, ToolError> {
        apply(overlay, facts, &tool(id), params)
    }

    #[test]
    fn session_focus_is_local_and_wakes_only_an_asleep_session() {
        let facts = world();
        let mut o = ViewOverlay::default();
        let got = run(&mut o, &facts, SESSION_FOCUS, json!({"session_id": "b"})).expect("focus b");
        assert_eq!(got, Applied::Focused { session_id: "b".into(), wake: true });
        assert_eq!(o.focused.as_deref(), Some("b"));
        assert_eq!(o.group_focus.get("work").map(String::as_str), Some("b"), "the group remembers it");

        let got = run(&mut o, &facts, SESSION_FOCUS, json!({"session_id": "a"})).expect("focus a");
        assert_eq!(got, Applied::Focused { session_id: "a".into(), wake: false });
        assert_eq!(o.focused.as_deref(), Some("a"));
    }

    #[test]
    fn session_focus_switches_the_rail_tab_in_the_rail_view_only() {
        let facts = world();
        let mut o = ViewOverlay { rail_tab: Some("home".into()), ..ViewOverlay::default() };
        run(&mut o, &facts, SESSION_FOCUS, json!({"session_id": "a"})).expect("focus a");
        assert_eq!(o.rail_tab.as_deref(), Some("work"));

        let mut flat = ViewOverlay { view: GroupView::Flat, rail_tab: Some("home".into()), ..ViewOverlay::default() };
        run(&mut flat, &facts, SESSION_FOCUS, json!({"session_id": "a"})).expect("focus a");
        assert_eq!(flat.rail_tab.as_deref(), Some("home"), "the tab only follows in the rail view");

        let mut ungrouped = ViewOverlay { rail_tab: Some("work".into()), ..ViewOverlay::default() };
        run(&mut ungrouped, &facts, SESSION_FOCUS, json!({"session_id": "c"})).expect("focus c");
        assert_eq!(ungrouped.rail_tab, None, "an ungrouped session goes to All");
    }

    #[test]
    fn session_focus_refuses_an_unknown_session_and_extra_params() {
        let facts = world();
        let mut o = ViewOverlay::default();
        assert!(matches!(run(&mut o, &facts, SESSION_FOCUS, json!({"session_id": "zz"})), Err(ToolError::NotFound(_))));
        assert!(matches!(run(&mut o, &facts, SESSION_FOCUS, json!({"session_id": "a", "x": 1})), Err(ToolError::InvalidParams(_))));
        assert_eq!(o, ViewOverlay::default(), "a refused call changes nothing");
    }

    #[test]
    fn inbox_next_is_forwarded_and_the_overlay_does_not_change() {
        let facts = world();
        let mut o = ViewOverlay::default();
        assert_eq!(run(&mut o, &facts, "inbox_next", json!({})).expect("forwarded"), Applied::NotInOverlay);
        assert_eq!(o, ViewOverlay::default(), "the server wakes and acknowledges it, not the overlay");
    }

    #[test]
    fn theme_set_is_per_client_and_never_sent() {
        let facts = world();
        let mut o = ViewOverlay::default();
        assert_eq!(run(&mut o, &facts, "theme_set", json!({"mode": " Dark "})).expect("mode"), Applied::Local);
        assert_eq!(o.theme.as_deref(), Some("dark"));
        run(&mut o, &facts, "theme_set", json!({"dark": "tones.night", "light": "latte"})).expect("ids");
        assert_eq!((o.theme_dark.as_deref(), o.theme_light.as_deref()), (Some("tones.night"), Some("latte")));
        assert_eq!(o.theme.as_deref(), Some("dark"), "a call that gives no mode keeps it");
        let before = o.clone();
        assert!(run(&mut o, &facts, "theme_set", json!({})).is_err());
        assert!(run(&mut o, &facts, "theme_set", json!({"mode": "sepia"})).is_err());
        assert!(run(&mut o, &facts, "theme_set", json!({"dark": ""})).is_err());
        assert!(run(&mut o, &facts, "theme_set", json!({"light": "a\nb"})).is_err());
        assert!(run(&mut o, &facts, "theme_set", json!({"dark": "x".repeat(129)})).is_err());
        assert!(run(&mut o, &facts, "theme_set", json!({"colour": "red"})).is_err());
        // Availability and base are checked like the engine does.
        assert!(run(&mut o, &facts, "theme_set", json!({"dark": "latte"})).is_err(), "a light theme in dark");
        assert!(run(&mut o, &facts, "theme_set", json!({"light": "tones.night"})).is_err(), "a dark theme in light");
        assert!(run(&mut o, &facts, "theme_set", json!({"dark": "nope"})).is_err(), "unknown");
        assert!(run(&mut o, &facts, "theme_set", json!({"dark": "tones.gone"})).is_err(), "an add-on theme that is not there");
        assert!(run(&mut o, &facts, "theme_set", json!({"mode": "light", "dark": "nope"})).is_err());
        assert!(run(&mut o, &ViewFacts::default(), "theme_set", json!({"dark": "dark"})).is_err(), "no theme list, no id");
        assert_eq!(o, before, "an error changes nothing, not even the mode");
        assert_eq!(ViewOverlay::from_snapshot(&Snapshot::default()).theme, None, "a snapshot carries no theme");
    }

    #[test]
    fn view_set_with_a_rail_tab_is_the_overlays_and_the_plain_view_is_local() {
        let facts = world();
        let mut o = ViewOverlay::default();
        assert_eq!(
            run(&mut o, &facts, "view_set", json!({"rail_tab": "work"})).expect("rail tab"),
            Applied::Focused { session_id: "a".into(), wake: false }
        );
        assert_eq!(o.rail_tab.as_deref(), Some("work"), "the overlay holds the tab");

        assert_eq!(run(&mut o, &facts, "view_set", json!({"view": "headers"})).expect("view"), Applied::Local);
        assert_eq!(o.view, GroupView::Headers);
        assert_eq!(o.layout_key(), ALL_LAYOUT_KEY);

        assert!(matches!(run(&mut o, &facts, "view_set", json!({"view": "rail", "x": 1})), Err(ToolError::InvalidParams(_))));
        assert_eq!(o.view, GroupView::Headers, "a refused call changes nothing");
    }

    /// Runs a rail tab call and returns the session it focused.
    fn rail(o: &mut ViewOverlay, facts: &ViewFacts, id: &str, params: Value) -> Option<String> {
        match run(o, facts, id, params).expect("a rail tab call") {
            Applied::Focused { session_id, wake } => {
                assert!(!wake, "a rail tab never wakes");
                Some(session_id)
            }
            Applied::Local => None,
            other => panic!("not a rail tab result: {other:?}"),
        }
    }

    #[test]
    fn a_rail_tab_focuses_the_remembered_awake_session_else_the_first_awake_one() {
        let facts = world();
        // Nothing remembered: the first awake session of the group, in sidebar order.
        let mut o = ViewOverlay::default();
        assert_eq!(rail(&mut o, &facts, "view_set", json!({"rail_tab": "work"})).as_deref(), Some("a"));
        assert_eq!((o.rail_tab.as_deref(), o.focused.as_deref()), (Some("work"), Some("a")));

        // A remembered awake session wins over the first one.
        let two = ViewFacts { sessions: vec![SessionFact { id: "e".into(), group: "work".into(), asleep: false }, facts.sessions[0].clone()], ..world() };
        let mut o = ViewOverlay { rail_tab: Some("home".into()), ..ViewOverlay::default() };
        o.group_focus.insert("work".into(), "a".into());
        assert_eq!(rail(&mut o, &two, "view_set", json!({"rail_tab": "work"})).as_deref(), Some("a"), "the remembered one, not the first (e)");

        // A remembered session that is asleep (or gone) is passed over.
        let mut o = ViewOverlay::default();
        o.group_focus.insert("work".into(), "b".into());
        assert_eq!(rail(&mut o, &facts, "view_set", json!({"rail_tab": "work"})).as_deref(), Some("a"), "b is asleep");
        o.group_focus.insert("home".into(), "gone".into());
        assert_eq!(rail(&mut o, &facts, "view_set", json!({"rail_tab": "home"})).as_deref(), Some("d"), "a gone session is passed over");
    }

    #[test]
    fn a_rail_tab_with_only_sleeping_sessions_focuses_nothing_and_wakes_nothing() {
        let mut facts = world();
        facts.sessions.retain(|s| s.id != "a");
        let mut o = ViewOverlay { focused: Some("c".into()), ..ViewOverlay::default() };
        assert_eq!(rail(&mut o, &facts, "view_set", json!({"rail_tab": "work"})), None, "only b is in work, and it is asleep");
        assert_eq!(o.rail_tab.as_deref(), Some("work"), "the tab still switches");
        assert_eq!(o.focused.as_deref(), Some("c"), "the focus is kept");
    }

    #[test]
    fn a_rail_tab_keeps_a_focus_that_is_already_in_the_group() {
        let facts = world();
        let mut o = ViewOverlay { focused: Some("b".into()), ..ViewOverlay::default() };
        o.group_focus.insert("work".into(), "a".into());
        assert_eq!(rail(&mut o, &facts, "view_set", json!({"rail_tab": "work"})), None, "b (asleep) is focused and in work");
        assert_eq!((o.rail_tab.as_deref(), o.focused.as_deref()), (Some("work"), Some("b")));
    }

    #[test]
    fn the_all_tab_clears_the_tab_and_focuses_nothing() {
        let facts = world();
        let mut o = ViewOverlay { rail_tab: Some("work".into()), focused: Some("a".into()), ..ViewOverlay::default() };
        assert_eq!(rail(&mut o, &facts, "view_set", json!({"rail_tab": "all"})), None);
        assert_eq!((o.rail_tab.as_deref(), o.focused.as_deref()), (None, Some("a")));
    }

    #[test]
    fn a_rail_tab_may_come_with_a_view() {
        let facts = world();
        let mut o = ViewOverlay { view: GroupView::Headers, ..ViewOverlay::default() };
        assert_eq!(rail(&mut o, &facts, "view_set", json!({"view": "rail", "rail_tab": "home"})).as_deref(), Some("d"));
        assert_eq!((o.view, o.rail_tab.as_deref()), (GroupView::Rail, Some("home")));
    }

    #[test]
    fn rail_tab_next_and_prev_cycle_all_then_the_groups_and_wrap() {
        let facts = world();
        let mut o = ViewOverlay::default();
        let mut tabs = Vec::new();
        for _ in 0..4 {
            rail(&mut o, &facts, "rail_tab_next", json!({}));
            tabs.push(o.rail_tab.clone());
        }
        let work = Some("work".to_owned());
        let home = Some("home".to_owned());
        assert_eq!(tabs, vec![work.clone(), home.clone(), None, work.clone()], "all, work, home, then round again");
        rail(&mut o, &facts, "rail_tab_prev", json!({}));
        assert_eq!(o.rail_tab, None, "prev goes back to all");
        rail(&mut o, &facts, "rail_tab_prev", json!({}));
        assert_eq!(o.rail_tab, home, "prev from all wraps to the last group");
        assert_eq!(o.focused.as_deref(), Some("d"), "and focuses a session in it");
    }

    #[test]
    fn an_unknown_rail_tab_is_refused_and_changes_nothing() {
        let facts = world();
        let mut o = ViewOverlay { rail_tab: Some("work".into()), ..ViewOverlay::default() };
        let before = o.clone();
        assert!(matches!(run(&mut o, &facts, "view_set", json!({"rail_tab": "nope"})), Err(ToolError::NotFound(_))));
        assert!(matches!(run(&mut o, &facts, "view_set", json!({"view": "flat", "rail_tab": "nope"})), Err(ToolError::NotFound(_))));
        assert!(matches!(run(&mut o, &facts, "view_set", json!({"rail_tab": 3})), Err(ToolError::InvalidParams(_))));
        assert_eq!(o, before, "a refused call changes nothing");
    }

    #[test]
    fn view_set_accepts_a_null_rail_tab_as_no_change() {
        let facts = world();
        let mut o = ViewOverlay { rail_tab: Some("work".into()), ..ViewOverlay::default() };
        assert_eq!(run(&mut o, &facts, "view_set", json!({"rail_tab": null})).expect("null tab"), Applied::Local);
        assert_eq!(o.rail_tab.as_deref(), Some("work"), "a null tab changes nothing, as in the engine");
        assert_eq!(run(&mut o, &facts, "view_set", json!({"view": "headers", "rail_tab": null})).expect("view and null tab"), Applied::Local);
        assert_eq!(o.view, GroupView::Headers);
        assert_eq!(o.rail_tab.as_deref(), Some("work"));
        assert!(matches!(run(&mut o, &facts, "view_set", json!({"rail_tab": null, "x": 1})), Err(ToolError::InvalidParams(_))));
        assert_eq!(o.view, GroupView::Headers, "a refused call changes nothing");
    }

    #[test]
    fn the_layout_key_follows_the_view_and_the_rail_tab() {
        let o = ViewOverlay { rail_tab: Some("work".into()), ..ViewOverlay::default() };
        assert_eq!(o.layout_key(), "work");
        assert_eq!(ViewOverlay { view: GroupView::Headers, ..o.clone() }.layout_key(), ALL_LAYOUT_KEY);
        assert_eq!(ViewOverlay { rail_tab: None, ..o }.layout_key(), ALL_LAYOUT_KEY);
    }

    #[test]
    fn layout_set_applies_modes_presets_and_free_trees() {
        let facts = world();
        let mut o = ViewOverlay::default();
        run(&mut o, &facts, "layout_set", json!({"group": "work", "preset": "2x2"})).expect("preset");
        let l = &o.layouts["work"];
        assert_eq!((l.mode, l.grid_cols, l.grid_rows), (LayoutMode::Grid, 2, 2));

        run(&mut o, &facts, "layout_set", json!({"group": "work", "cols": 4})).expect("cols");
        assert_eq!(o.layouts["work"].grid_cols, 4);

        run(&mut o, &facts, "layout_set", json!({"group": "all", "mode": "overview"})).expect("all");
        assert_eq!(o.layouts[ALL_LAYOUT_KEY].mode, LayoutMode::Overview);

        run(&mut o, &facts, "layout_set", json!({"group": "work", "mode": "free", "free": {"split": 1}})).expect("free");
        assert_eq!(o.layouts["work"].mode, LayoutMode::Free);
        assert_eq!(o.layouts["work"].free_tree, Some(json!({"split": 1})));
    }

    #[test]
    fn layout_set_refuses_bad_params_and_leaves_the_layout_alone() {
        let facts = world();
        let mut o = ViewOverlay::default();
        run(&mut o, &facts, "layout_set", json!({"group": "work", "preset": "2x2"})).expect("preset");
        let before = o.clone();
        for params in [
            json!({"group": "work", "preset": "5"}),
            json!({"group": "work", "cols": 9}),
            json!({"group": "work", "rows": 0}),
            json!({"group": "work", "free": 3}),
            json!({"group": "work", "mode": "sideways"}),
        ] {
            assert!(matches!(run(&mut o, &facts, "layout_set", params.clone()), Err(ToolError::InvalidParams(_))), "{params}");
            assert_eq!(o, before, "{params} changes nothing");
        }
        assert!(matches!(run(&mut o, &facts, "layout_set", json!({"group": "nope"})), Err(ToolError::NotFound(_))));
        let big = json!({"x": "a".repeat(MAX_FREE_BYTES)});
        assert!(matches!(run(&mut o, &facts, "layout_set", json!({"group": "work", "free": big})), Err(ToolError::InvalidParams(_))));
    }

    #[test]
    fn focus_reveals_a_minimized_session_and_gives_up_the_canvas() {
        let facts = world();
        let mut o = ViewOverlay::default();
        let minimized_and_maximized =
            || GroupLayout { minimized: vec!["b".into(), "a".into()], maximized: Some("a".into()), ..GroupLayout::default() };
        o.layouts.insert("work".into(), minimized_and_maximized());
        // A layout that does not lay out a `work` session (another group's) keeps its canvas.
        o.layouts.insert("home".into(), minimized_and_maximized());
        run(&mut o, &facts, SESSION_FOCUS, json!({"session_id": "b"})).expect("focus b");
        let l = &o.layouts["work"];
        assert_eq!(l.minimized, vec!["a".to_string()], "the focused session comes back from the strip");
        assert_eq!(l.maximized, None, "a different pane that filled the canvas gives way");
        assert_eq!(o.layouts["home"].maximized.as_deref(), Some("a"), "out of scope: the canvas is kept");
        assert_eq!(o.layouts["home"].minimized, vec!["a".to_string()], "the strip drops the focused session in every layout");

        // The All layout lays out every session, so its canvas gives way too.
        let mut all = ViewOverlay::default();
        all.layouts.insert(ALL_LAYOUT_KEY.into(), minimized_and_maximized());
        run(&mut all, &facts, SESSION_FOCUS, json!({"session_id": "c"})).expect("focus c");
        assert_eq!(all.layouts[ALL_LAYOUT_KEY].maximized, None);
    }

    #[test]
    fn group_collapse_tear_off_and_dock_track_each_group() {
        let facts = world();
        let mut o = ViewOverlay::default();
        run(&mut o, &facts, "group_collapse", json!({"group_id": "work", "collapsed": true})).expect("collapse");
        assert_eq!(o.collapsed, BTreeSet::from(["work".to_string()]));
        run(&mut o, &facts, "group_collapse", json!({"group_id": "work", "collapsed": false})).expect("expand");
        assert!(o.collapsed.is_empty());

        run(&mut o, &facts, "group_tear_off", json!({"group_id": "home"})).expect("tear off");
        assert!(o.torn_off.contains("home"));
        run(&mut o, &facts, "group_dock", json!({"group_id": "home"})).expect("dock");
        assert!(o.torn_off.is_empty());

        assert!(matches!(run(&mut o, &facts, "group_tear_off", json!({"group_id": "nope"})), Err(ToolError::NotFound(_))));
        assert!(matches!(run(&mut o, &facts, "group_collapse", json!({"group_id": "work"})), Err(ToolError::InvalidParams(_))));
    }

    #[test]
    fn inspector_and_inbox_panel_follow_the_params() {
        let facts = world();
        let mut o = ViewOverlay::default();
        run(&mut o, &facts, "inspector_show", json!({"tab": "git"})).expect("git");
        assert_eq!(o.inspector, Some(InspectorTab::Git));
        run(&mut o, &facts, "inspector_show", json!({"tab": "hidden"})).expect("hide");
        assert_eq!(o.inspector, None);
        assert!(matches!(run(&mut o, &facts, "inspector_show", json!({"tab": "nope"})), Err(ToolError::InvalidParams(_))));

        assert!(matches!(run(&mut o, &facts, "inbox_panel_set", json!({"height": 10.0})), Err(ToolError::InvalidParams(_))));
        assert_eq!(o.inbox_height, None, "a bad height changes nothing");
        run(&mut o, &facts, "inbox_panel_set", json!({"height": 300.0, "open": false})).expect("panel");
        assert_eq!((o.inbox_height, o.inbox_open), (Some(300.0), false));
    }

    #[test]
    fn window_placements_are_checked_and_stale_ones_dropped() {
        let facts = world();
        let mut o = ViewOverlay::default();
        o.windows.insert("group:gone".into(), WindowSlot::default());
        let place = |window: &str| json!({"window": window, "left": 10, "top": 20, "width": 800, "height": 600, "dpi": 96, "maximized": true});

        run(&mut o, &facts, "window_placement_set", place("main")).expect("main");
        run(&mut o, &facts, "window_placement_set", place("group:work")).expect("group");
        run(&mut o, &facts, "window_placement_set", place("pane:a")).expect("pane");
        assert!(o.windows.contains_key("main") && o.windows.contains_key("group:work") && o.windows.contains_key("pane:a"));
        assert!(!o.windows.contains_key("group:gone"), "a window of a group that is gone is forgotten");
        assert!(o.windows["main"].maximized);

        assert!(matches!(run(&mut o, &facts, "window_placement_set", place("group:nope")), Err(ToolError::NotFound(_))));
        assert!(matches!(run(&mut o, &facts, "window_placement_set", place("bogus")), Err(ToolError::InvalidParams(_))));
        let mut bad_dpi = place("main");
        bad_dpi["dpi"] = json!(0);
        assert!(matches!(run(&mut o, &facts, "window_placement_set", bad_dpi), Err(ToolError::InvalidParams(_))));
    }

    #[test]
    fn calls_outside_the_overlay_are_not_applied_here() {
        let facts = world();
        let mut o = ViewOverlay::default();
        // A forwarded call.
        assert_eq!(run(&mut o, &facts, "session_new", json!({"folder": "x"})).expect("forward"), Applied::NotInOverlay);
        // A UI-only call whose state is not in the overlay: routed as not modelled, never dropped.
        let window = tool("window_show");
        assert_eq!(route(&window, &json!({})), Route::UiNotModelled);
        assert_eq!(run(&mut o, &facts, "window_show", json!({})).expect("window"), Applied::NotInOverlay);
        assert_eq!(run(&mut o, &facts, "session_status_clear", json!({"session_id": "a"})).expect("status"), Applied::NotInOverlay);
        assert_eq!(o, ViewOverlay::default(), "none of them touches the overlay");
    }

    #[test]
    fn every_modelled_tool_has_an_arm_in_apply() {
        let facts = world();
        for id in FIXED_LOCAL {
            let mut o = ViewOverlay::default();
            let got = run(&mut o, &facts, id, json!({}));
            assert!(!matches!(got, Ok(Applied::NotInOverlay)), "`{id}` is modelled but apply does not run it: {got:?}");
        }
    }

    /// An engine over a fixed world: groups `work` and `home`; sessions `a` (work, awake), `b`
    /// (work, asleep), `c` (ungrouped, awake) and `d` (home, awake). Nothing starts a process: the
    /// demo's PTY factory refuses, so a wake of `b` fails in the engine (the overlay only reports it).
    fn engine_with_world() -> Engine {
        let session = |id: &str, group: &str, asleep: bool| ShellSession {
            id: id.into(),
            name: id.into(),
            working_folder: format!(r"C:\src\{id}"),
            group_id: group.into(),
            is_dormant: asleep,
            ..ShellSession::default()
        };
        let group = |id: &str, order: i32| SessionGroup { id: id.into(), name: id.into(), sort_order: order, ..SessionGroup::default() };
        let app = AppState {
            sessions: vec![session("a", "work", false), session("b", "work", true), session("c", "", false), session("d", "home", false)],
            groups: vec![group("work", 0), group("home", 1)],
            ..AppState::default()
        };
        crate::demo_engine_with(app).expect("the demo engine starts")
    }

    #[test]
    fn the_overlay_matches_the_engine_for_the_modelled_tools() {
        let engine = engine_with_world();
        let tools = EnginePort::new(engine.clone()).tools();
        let mut o = ViewOverlay::from_snapshot(&engine.view());
        let w =
            |window: &str, left: i32| json!({"window": window, "left": left, "top": 2, "width": 800, "height": 600, "dpi": 96, "maximized": true});

        let steps: Vec<(&str, Value)> = vec![
            (SESSION_FOCUS, json!({"session_id": "a"})),
            (SESSION_FOCUS, json!({"session_id": "d"})),
            (SESSION_FOCUS, json!({"session_id": "c"})),
            (SESSION_FOCUS, json!({"session_id": "zz"})),
            (SESSION_FOCUS, json!({"session_id": "a", "x": 1})),
            ("view_set", json!({"view": "headers"})),
            ("view_set", json!({"view": "headers", "rail_tab": null})),
            ("view_set", json!({"rail_tab": null})),
            ("view_set", json!({"rail_tab": "home"})),
            ("view_set", json!({"rail_tab": "nope"})),
            ("view_set", json!({"view": "rail", "rail_tab": "work"})),
            ("rail_tab_next", json!({})),
            ("rail_tab_next", json!({})),
            ("rail_tab_next", json!({})),
            ("rail_tab_prev", json!({})),
            ("view_set", json!({"rail_tab": "all"})),
            ("rail_tab_prev", json!({})),
            (SESSION_FOCUS, json!({"session_id": "d"})),
            ("view_set", json!({"view": "rail"})),
            (SESSION_FOCUS, json!({"session_id": "a"})),
            ("layout_set", json!({"group": "work", "preset": "2x2"})),
            ("layout_set", json!({"group": "work", "preset": "5"})),
            ("layout_set", json!({"group": "all", "mode": "focus"})),
            ("layout_set", json!({"group": "work", "mode": "free", "free": {"split": 1}})),
            ("layout_set", json!({"group": "work", "free": 3})),
            ("inspector_show", json!({"tab": "git"})),
            ("inspector_show", json!({"tab": "hidden"})),
            ("inspector_panel_set", json!({"width": 420.0})),
            ("inspector_panel_set", json!({"width": 5.0})),
            ("inspector_panel_set", json!({"width": 300.0, "reset": true})),
            ("inspector_panel_set", json!({"reset": true})),
            ("inbox_panel_set", json!({"height": 10.0})),
            ("inbox_panel_set", json!({"height": 300.0, "open": false})),
            ("window_placement_set", w("main", 1)),
            ("window_placement_set", w("group:work", 3)),
            ("window_placement_set", w("group:nope", 0)),
            ("group_tear_off", json!({"group_id": "work"})),
            ("group_collapse", json!({"group_id": "home", "collapsed": true})),
            ("group_dock", json!({"group_id": "work"})),
            ("group_collapse", json!({"group_id": "nope", "collapsed": true})),
            (SESSION_FOCUS, json!({"session_id": "c"})),
        ];
        for (id, params) in steps {
            let t = tools.iter().find(|t| t.id == id).cloned().unwrap_or_else(|| panic!("`{id}` is registered"));
            let facts = ViewFacts::from_snapshot(&engine.view());
            let got = apply(&mut o, &facts, &t, params.clone());
            assert!(!matches!(got, Ok(Applied::NotInOverlay)), "{id} {params}: a modelled step is applied: {got:?}");
            let want = engine.call(Caller::Ui, id, params.clone()).map(|_| ());
            let got = got.map(|_| ());
            match (&got, &want) {
                (Ok(()), Ok(())) => {}
                (Err(a), Err(b)) => assert_eq!(discriminant(a), discriminant(b), "{id} {params}: overlay {a:?}, engine {b:?}"),
                _ => panic!("{id} {params}: overlay {got:?}, engine {want:?}"),
            }
            let snap = engine.view();
            assert_eq!(o.focused, snap.focused, "{id} {params}: focused");
            assert_eq!(o.view, snap.view, "{id} {params}: view");
            assert_eq!(o.rail_tab, snap.rail_tab, "{id} {params}: rail tab");
            assert_eq!(o.layout_key(), snap.layout_key, "{id} {params}: layout key");
            assert_eq!(o.layouts, snap.layouts, "{id} {params}: layouts");
            assert_eq!((o.inbox_open, o.inbox_height), (snap.inbox_open, snap.inbox_height), "{id} {params}: inbox");
            assert_eq!(o.inspector, snap.inspector, "{id} {params}: inspector");
            assert_eq!(o.inspector_width, snap.inspector_width, "{id} {params}: inspector width");
            assert_eq!(o.windows, snap.windows, "{id} {params}: windows");
            let collapsed: BTreeSet<String> = snap.groups.iter().filter(|g| !g.expanded).map(|g| g.id.clone()).collect();
            let torn: BTreeSet<String> = snap.groups.iter().filter(|g| g.torn_off).map(|g| g.id.clone()).collect();
            assert_eq!((&o.collapsed, &o.torn_off), (&collapsed, &torn), "{id} {params}: groups");
        }
    }
}
