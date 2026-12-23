//! The work area: the group bar (`.gb`) with the five layout modes, and the panes laid out by
//! the scope's layout — Focus, Side by side, Overview, Grid, Free (split tree with draggable
//! dividers, floating panes) — plus torn-off panes and groups in their own OS windows
//! (deferred viewports, so they render and present outside the main frame).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use csm_core::models::{WindowSlot, group_window_key, pane_window_key};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Id, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, ViewportBuilder, ViewportClass, ViewportId,
    WidgetInfo, WidgetType, pos2, vec2,
};

use crate::placement::{Monitors, WindowTracker};
use serde_json::json;

use crate::app::{Action, ConfirmState, CsmApp, Menu, PaneHost};
use crate::icons;
use crate::i18n::{tf, tr};
use crate::model::{Kind, Layout, LayoutMode, Scope, SessionId, SessionView, SplitDir, SplitNode, Status, UiModel};
use crate::screens::sidebar::kind_badge;
use crate::terminal::view::{PASTE_MAX_BYTES, PasteRequest, image_paste_key};
use crate::terminal::{SourceState, TerminalSource, TerminalView, ViewOptions, lock};
use crate::theme::{self, Tokens, alpha, icon, radius, semibold, size, space, text};
use crate::widgets::{self, ButtonKind};

fn named(resp: &egui::Response, ty: WidgetType, label: impl Into<String>) {
    let l = label.into();
    resp.widget_info(move || WidgetInfo::labeled(ty, true, l.clone()));
}

/// How a pane is shown.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PaneOpts {
    pub mode: Option<LayoutMode>,
    /// Overview mini-terminal: a preview, click focuses.
    pub mini: bool,
    pub floating: bool,
    /// In its own OS window.
    pub torn: bool,
    pub active: bool,
    pub focus: bool,
    /// Filling the whole canvas (`pane_maximize`); the window bar offers Restore.
    pub maximized: bool,
}

/// The tiling of the Side by side mode (the mock's `tileCss`): columns, rows, and whether the
/// first pane spans two rows.
pub fn side_tiling(n: usize) -> (usize, usize, bool) {
    match n {
        0 | 1 => (1, 1, false),
        2 => (2, 1, false),
        3 => (2, 2, true),
        4 => (2, 2, false),
        5 => (3, 2, true),
        6 => (3, 2, false),
        n => {
            let cols = (n as f32).sqrt().ceil() as usize;
            (cols, n.div_ceil(cols), false)
        }
    }
}

/// Cell rects of a `cols × rows` grid in `area` with `gap`.
pub fn grid_cells(area: Rect, cols: usize, rows: usize, gap: f32) -> Vec<Rect> {
    let (cols, rows) = (cols.max(1), rows.max(1));
    let w = (area.width() - gap * (cols as f32 - 1.0)) / cols as f32;
    let h = (area.height() - gap * (rows as f32 - 1.0)) / rows as f32;
    (0..cols * rows)
        .map(|i| {
            let (c, r) = (i % cols, i / cols);
            Rect::from_min_size(pos2(area.min.x + c as f32 * (w + gap), area.min.y + r as f32 * (h + gap)), vec2(w, h))
        })
        .collect()
}

/// Side by side shows at most this many panes.
pub const SIDE_MAX: usize = 4;

/// How many panes a tiled layout (Side by side, Grid) has room for; `None` for the others.
pub fn tile_cap(layout: &Layout) -> Option<usize> {
    match layout.mode {
        LayoutMode::Side => Some(SIDE_MAX),
        LayoutMode::Grid => Some(layout.grid.cells()),
        _ => None,
    }
}

/// The panes of a tiled layout (Side by side, Grid), kept from one frame to the next (UI-only
/// state, per scope; [`tiles`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tiles {
    /// The sessions in the panes, in pane order.
    pub shown: Vec<SessionId>,
    /// The scope's live sessions, in list order, when `shown` was last worked out.
    pub order: Vec<SessionId>,
    /// The session that was active then (the focused pane).
    pub active: Option<SessionId>,
    /// The pane that was focused last. It outlives the focus: after its session went to sleep, or
    /// while another group is shown, the next session to show still goes there.
    pub slot: Option<usize>,
    /// A session dropped on a pane (a sidebar row), and that pane: it goes there when it becomes
    /// the active one.
    pub aim: Option<(SessionId, usize)>,
}

/// Which sessions a tiled layout shows, in pane order. The rules, and nothing cleverer:
///
/// - The panes show the session list's order: at first (and whenever the list is reordered) the
///   first `cap` live sessions of the list. Swapping two shown sessions in the list (a pane
///   dragged onto another, Move left / right) swaps their panes.
/// - A session that goes (closed, asleep, minimized) leaves its pane to the next one in the list.
/// - An active session that is not shown (a click in the sidebar) takes the pane it was dropped on,
///   else the pane that was focused last; every other pane stays where it is.
pub fn tiles(prev: &Tiles, live: &[SessionId], active: Option<&str>, cap: usize) -> Tiles {
    let cap = cap.max(1);
    let rank = |id: &SessionId| live.iter().position(|l| l == id).unwrap_or(usize::MAX);
    let mut shown: Vec<SessionId> = prev.shown.iter().filter(|s| live.contains(s)).cloned().collect();
    // The list was reordered: the panes follow it.
    let before: Vec<&SessionId> = prev.order.iter().filter(|s| live.contains(s)).collect();
    let now: Vec<&SessionId> = live.iter().filter(|s| prev.order.contains(s)).collect();
    if before != now {
        let moved: Vec<usize> = (0..before.len().min(now.len())).filter(|&i| before.get(i) != now.get(i)).collect();
        let pair = match moved.as_slice() {
            [i, j] => before.get(*i).zip(before.get(*j)).filter(|(a, b)| now.get(*i) == Some(b) && now.get(*j) == Some(a)),
            _ => None,
        };
        let at = |id: &SessionId, v: &[SessionId]| v.iter().position(|x| x == id);
        match pair.and_then(|(a, b)| at(a, &shown).zip(at(b, &shown))) {
            // Two shown sessions traded places in the list: their panes trade places.
            Some((x, y)) => shown.swap(x, y),
            // Anything else: the top of the list again.
            None => shown.clear(),
        }
    }
    shown.truncate(cap);
    // Room left: the next live sessions in list order (in place, while the panes are in it).
    let in_order = shown.windows(2).all(|w| rank(&w[0]) < rank(&w[1]));
    for id in live {
        if shown.len() >= cap {
            break;
        }
        if !shown.contains(id) {
            shown.push(id.clone());
        }
    }
    if in_order {
        shown.sort_by_key(|s| rank(s));
    }
    // The active session is always shown: in the pane it was dropped on, else the one focused last,
    // else (none was yet) the last one.
    if let Some(a) = active.filter(|a| live.iter().any(|l| l == a) && !shown.iter().any(|s| s == a)) {
        let last = shown.len().checked_sub(1);
        let aimed = prev.aim.as_ref().filter(|(id, _)| id == a).map(|(_, i)| *i);
        let focused = prev.active.as_ref().and_then(|p| shown.iter().position(|s| s == p));
        match aimed.or(focused).or(prev.slot).zip(last).map(|(i, last)| i.min(last)).or(last) {
            Some(i) => {
                if let Some(slot) = shown.get_mut(i) {
                    *slot = a.to_owned();
                }
            }
            None => shown.push(a.to_owned()),
        }
    }
    let slot = active.and_then(|a| shown.iter().position(|s| s == a)).or(prev.slot);
    // A drop waits for its session to become active; any other change of focus forgets it.
    let aim = prev.aim.clone().filter(|_| prev.active.as_deref() == active);
    Tiles { shown, order: live.to_vec(), active: active.map(str::to_owned), slot, aim }
}

/// Where [`Tiles`] is kept between frames, per scope.
fn tiles_id(scope: &Scope) -> Id {
    Id::new(("tiles", scope.key()))
}

/// Which sessions a layout shows, and where. `tiled` is what a tiled layout (Side by side, Grid)
/// shows, as kept across frames ([`tiles`]); `None` takes the first live sessions in list order.
pub fn plan(model: &UiModel, scope: &Scope, layout: &Layout, area: Rect, tiled: Option<&[SessionId]>) -> Vec<(SessionId, Rect, PaneOpts)> {
    let gap = space::PANE_GAP;
    // Minimized panes are in the strip under the canvas, not on it.
    let live: Vec<&SessionView> = model
        .scope_sessions(scope)
        .into_iter()
        .filter(|s| s.status.is_live() && !layout.torn.contains(&s.id) && !layout.is_minimized(&s.id))
        .collect();
    let is_live = |id: &str| live.iter().any(|s| s.id == id);
    let active = model.active.clone().filter(|a| is_live(a));
    let mut out = Vec::new();
    // A maximized pane fills the canvas; the layout underneath stays as it was.
    if let Some(m) = layout.maximized.as_deref().filter(|m| is_live(m)) {
        let o = PaneOpts { mode: Some(layout.mode), maximized: true, active: model.active.as_deref() == Some(m), ..PaneOpts::default() };
        out.push((m.to_string(), area, o));
        return out;
    }
    // Side by side and Grid: the tiled sessions (else the top of the list), in pane order.
    let tiled_ids = |cap: usize| -> Vec<SessionId> {
        match tiled {
            Some(t) => t.iter().filter(|id| is_live(id)).take(cap).cloned().collect(),
            None => live.iter().take(cap).map(|s| s.id.clone()).collect(),
        }
    };
    match layout.mode {
        LayoutMode::Focus => {
            if let Some(a) = active.or_else(|| live.first().map(|s| s.id.clone())) {
                out.push((a, area, PaneOpts { mode: Some(LayoutMode::Focus), ..PaneOpts::default() }));
            }
        }
        LayoutMode::Side => {
            let ids = tiled_ids(SIDE_MAX);
            let (cols, rows, span) = side_tiling(ids.len());
            let cells = grid_cells(area, cols, rows, gap);
            let mut slot = 0;
            for (i, id) in ids.into_iter().enumerate() {
                let mut r = cells.get(slot).copied().unwrap_or(area);
                if span && i == 0 {
                    // The first pane spans both rows of the first column.
                    if let Some(below) = cells.get(cols) {
                        r = r.union(*below);
                    }
                }
                slot += 1;
                if span && slot == cols {
                    slot += 1;
                }
                out.push((id, r, PaneOpts { mode: Some(LayoutMode::Side), ..PaneOpts::default() }));
            }
        }
        LayoutMode::Overview => {
            let n = live.len().max(1);
            let cols = ((n as f32 * 1.4).sqrt().ceil() as usize).max(1);
            let rows = n.div_ceil(cols);
            for (s, r) in live.iter().zip(grid_cells(area, cols, rows, gap)) {
                out.push((s.id.clone(), r, PaneOpts { mode: Some(LayoutMode::Overview), mini: true, ..PaneOpts::default() }));
            }
        }
        LayoutMode::Grid => {
            let g = layout.grid;
            let ids = tiled_ids(g.cells());
            for (id, r) in ids.into_iter().zip(grid_cells(area, usize::from(g.cols), usize::from(g.rows), gap)) {
                out.push((id, r, PaneOpts { mode: Some(LayoutMode::Grid), ..PaneOpts::default() }));
            }
        }
        LayoutMode::Free => {
            if let Some(tree) = SplitNode::fitted(layout.tree.as_ref(), &free_docked(layout, &live)) {
                let mut leaves = Vec::new();
                layout_tree(&tree, area, gap, &mut Vec::new(), &mut leaves, &mut Vec::new());
                for (id, r) in leaves {
                    out.push((id, r, PaneOpts { mode: Some(LayoutMode::Free), ..PaneOpts::default() }));
                }
            }
        }
        // The Board draws cards, not panes (`screens::board`).
        LayoutMode::Board => {}
    }
    for (id, _, o) in &mut out {
        o.active = model.active.as_deref() == Some(id.as_str());
    }
    out
}

/// Free mode: the live sessions that sit in the split tree (not floating), in list order.
fn free_docked(layout: &Layout, live: &[&SessionView]) -> Vec<SessionId> {
    live.iter().filter(|s| !layout.floats.iter().any(|f| f.session == s.id)).map(|s| s.id.clone()).collect()
}

/// A divider of the split tree: where it is, which split it belongs to and which pair it moves.
#[derive(Debug, Clone)]
pub struct Divider {
    pub rect: Rect,
    pub path: Vec<usize>,
    pub index: usize,
    pub dir: SplitDir,
    /// The split's own rect (to turn a pointer position into a ratio).
    pub parent: Rect,
    /// Where the pair starts within the parent, as a fraction.
    pub before: f32,
    pub pair: f32,
}

/// Lays out a split tree: leaf rects and divider rects.
pub fn layout_tree(node: &SplitNode, rect: Rect, gap: f32, path: &mut Vec<usize>, leaves: &mut Vec<(SessionId, Rect)>, dividers: &mut Vec<Divider>) {
    match node {
        SplitNode::Leaf { session } => leaves.push((session.clone(), rect)),
        SplitNode::Split { dir, ratios, children } => {
            let n = children.len();
            if n == 0 {
                return;
            }
            let total: f32 = ratios.iter().take(n).sum::<f32>().max(f32::EPSILON);
            let len = match dir {
                SplitDir::Row => rect.width(),
                SplitDir::Col => rect.height(),
            } - gap * (n as f32 - 1.0);
            let mut at = 0.0f32;
            let mut frac_before = 0.0f32;
            for (i, child) in children.iter().enumerate() {
                let frac = ratios.get(i).copied().unwrap_or(1.0 / n as f32) / total;
                let extent = len * frac;
                let r = match dir {
                    SplitDir::Row => Rect::from_min_size(pos2(rect.min.x + at, rect.min.y), vec2(extent, rect.height())),
                    SplitDir::Col => Rect::from_min_size(pos2(rect.min.x, rect.min.y + at), vec2(rect.width(), extent)),
                };
                path.push(i);
                layout_tree(child, r, gap, path, leaves, dividers);
                path.pop();
                at += extent;
                if i + 1 < n {
                    let next = ratios.get(i + 1).copied().unwrap_or(1.0 / n as f32) / total;
                    let d = match dir {
                        SplitDir::Row => Rect::from_min_size(pos2(rect.min.x + at, rect.min.y), vec2(gap, rect.height())),
                        SplitDir::Col => Rect::from_min_size(pos2(rect.min.x, rect.min.y + at), vec2(rect.width(), gap)),
                    };
                    dividers.push(Divider { rect: d, path: path.clone(), index: i, dir: *dir, parent: rect, before: frac_before, pair: frac + next });
                    at += gap;
                }
                frac_before += frac;
            }
        }
    }
}

pub fn workspace(ui: &mut Ui, app: &mut CsmApp, actions: &mut Vec<Action>) {
    let t = Tokens::get(ui.ctx());
    let rect = ui.max_rect();
    // Nothing here draws outside the work area (over the sidebar or the inspector).
    ui.set_clip_rect(rect.intersect(ui.clip_rect()));
    let bar = Rect::from_min_max(rect.min, pos2(rect.max.x, rect.min.y + size::GROUP_BAR));
    ui.scope_builder(UiBuilder::new().max_rect(bar), |ui| group_bar(ui, app, actions));
    // Add-on screens add a strip of views above the pane area (`Sessions | <screen> ...`); the
    // selected screen replaces the panes below it.
    let infos = app.ui.screen_infos.clone();
    let mut top = bar.max.y;
    let mut screen = None;
    if !infos.is_empty() {
        let strip = Rect::from_min_max(pos2(rect.min.x, bar.max.y), pos2(rect.max.x, bar.max.y + size::VIEW_STRIP));
        let st = lock(&app.ui.screens);
        screen = super::addon_screen::shown(&infos, &st).cloned();
        let active = screen.as_ref().map(|i| i.instance.clone());
        drop(st);
        super::addon_screen::strip(ui, strip, &infos, active.as_deref(), actions);
        app.ui.region_rects.push((crate::focus::FocusRegion::ScreenStrip, strip));
        let shown_tab = match active.as_deref() {
            Some(a) => Id::new(("view-screen", a)),
            None => Id::new("view-sessions"),
        };
        let tabs = std::iter::once(Id::new("view-sessions")).chain(infos.iter().map(|i| Id::new(("view-screen", &i.instance))));
        app.ui.region_items.extend(tabs.map(|id| (crate::focus::FocusRegion::ScreenStrip, id, id == shown_tab)));
        top = strip.max.y;
    }
    let area = Rect::from_min_max(pos2(rect.min.x, top), rect.max);
    ui.painter().rect_filled(area, 0.0, t.crust);
    if let Some(info) = screen {
        let tree = app.backend.screen_tree(&info.instance);
        let mut st = lock(&app.ui.screens);
        super::addon_screen::show(ui, area.shrink(space::PANE_GAP), &info, tree.as_ref(), &mut st, false, actions);
        // No panes under the add-on screen: nothing for Ctrl+Alt+Arrow to move between.
        app.ui.pane_rects.clear();
        return;
    }
    let inner = area.shrink(space::PANE_GAP);
    let model = app.model.clone();
    let scope = model.pane_scope();
    let mut layout = model.layout(&scope);
    if let Some(tree) = &app.ui.drags.tree {
        layout.tree = Some(tree.clone());
    }
    if let Some((id, r)) = &app.ui.drags.float
        && let Some(f) = layout.floats.iter_mut().find(|f| &f.session == id)
    {
        f.rect = *r;
    }
    let torn_group = matches!(&scope, Scope::Group(g) if model.group(g).is_some_and(|g| g.torn_off));
    if torn_group {
        ui.painter().text(
            inner.center(),
            Align2::CENTER_CENTER,
            format!("{} lives in its own window.", model.scope_name(&scope)),
            theme::regular(text::BODY),
            t.muted,
        );
        return;
    }
    if model.sessions.is_empty() {
        first_run(ui, &model, inner, actions);
        return;
    }
    // The Board draws cards instead of panes.
    if layout.mode == LayoutMode::Board {
        let backend = &app.backend;
        let read = std::cell::RefCell::new(Vec::new());
        let ctx = ui.ctx().clone();
        let last = |id: &str| {
            read.borrow_mut().push(id.to_string());
            backend.terminal(id).and_then(|src| super::board::screen_line(&ctx, id, src.as_ref()))
        };
        super::board::show(ui, inner, &model, &scope, &last, actions);
        // The cards' "doing now" lines follow these screens' output.
        app.ui.watched_screens.extend(read.into_inner());
        return;
    }
    // Minimized panes get a strip under the canvas, a chip each.
    let minimized: Vec<&SessionView> = layout
        .minimized
        .iter()
        .filter_map(|id| model.session(id))
        .filter(|s| s.status.is_live() && !layout.torn.contains(&s.id) && model.scope_sessions(&scope).iter().any(|x| x.id == s.id))
        .collect();
    let inner = if minimized.is_empty() {
        inner
    } else {
        let strip = Rect::from_min_max(pos2(inner.min.x, inner.max.y - size::MINIMIZED_STRIP), inner.max);
        minimized_strip(ui, strip, &minimized, &scope, actions);
        Rect::from_min_max(inner.min, pos2(inner.max.x, strip.min.y - space::PANE_GAP))
    };
    let live: Vec<SessionId> = model
        .scope_sessions(&scope)
        .into_iter()
        .filter(|s| s.status.is_live() && !layout.torn.contains(&s.id) && !layout.is_minimized(&s.id))
        .map(|s| s.id.clone())
        .collect();
    // Side by side and Grid keep their panes from one frame to the next (UI-only state, per
    // scope; `tiles`).
    let tiled = tile_cap(&layout).map(|cap| {
        let id = tiles_id(&scope);
        let prev: Tiles = ui.ctx().data(|d| d.get_temp(id)).unwrap_or_default();
        let next = tiles(&prev, &live, model.active.as_deref(), cap);
        ui.ctx().data_mut(|d| d.insert_temp(id, next.clone()));
        next.shown
    });
    // Free: the tree as drawn, every docked pane in it (`SplitNode::fitted`). The dividers, a
    // drop and Move left / right work on this one, and save it.
    if layout.mode == LayoutMode::Free {
        let docked: Vec<SessionId> = live.iter().filter(|id| !layout.floats.iter().any(|f| &f.session == *id)).cloned().collect();
        layout.tree = SplitNode::fitted(layout.tree.as_ref(), &docked);
    }
    app.ui.pane_tree = if layout.mode == LayoutMode::Free { layout.tree.clone() } else { None };
    let planned = plan(&model, &scope, &layout, inner, tiled.as_deref());
    let maxed = planned.iter().any(|(_, _, o)| o.maximized);
    // The panes drawn this frame, for the backend (a remote window subscribes their terminals).
    // Overview's previews count too: without a subscription a remote window has nothing to draw
    // in them ("No terminal."). A preview never sets the grid, so it never resizes the host's PTY.
    app.ui.shown_panes.extend(planned.iter().filter(|(id, _, _)| model.session(id).is_some_and(|s| s.status.is_live())).map(|(id, _, _)| id.clone()));
    if planned.is_empty() {
        let msg = if model.scope_sessions(&scope).is_empty() {
            "No sessions here yet. Ctrl+T starts one."
        } else if !minimized.is_empty() {
            "Every pane here is minimized. Click a chip below to bring one back."
        } else {
            "Every session here is asleep. Click one in the sidebar to wake it."
        };
        ui.painter().text(inner.center(), Align2::CENTER_CENTER, crate::keys::os_label(msg), theme::regular(text::BODY), t.muted);
    }
    // Files dragged over the window go to a live pane: floats (on top) first.
    let mut drop_panes: Vec<(SessionId, Rect)> = Vec::new();
    if layout.mode == LayoutMode::Free {
        for f in layout.floats.iter().rev() {
            if model.session(&f.session).is_some_and(|s| s.status.is_live()) {
                drop_panes.push((f.session.clone(), Rect::from_min_size(inner.min + vec2(f.rect[0], f.rect[1]), vec2(f.rect[2], f.rect[3]))));
            }
        }
    }
    drop_panes.extend(
        planned.iter().filter(|(id, _, o)| !o.mini && model.session(id).is_some_and(|s| s.status.is_live())).map(|(id, r, _)| (id.clone(), *r)),
    );
    // The panes Ctrl+Alt+Arrow moves between (`app.rs`, `move_pane_focus`).
    app.ui.pane_rects.clear();
    app.ui.pane_rects.extend(
        planned.iter().filter(|(id, _, o)| !o.mini && model.session(id).is_some_and(|s| s.status.is_live())).map(|(id, r, _)| (id.clone(), *r)),
    );
    let focus = app.ui.focus_terminal.clone();
    let terminal_may_take_focus = app.ui.terminal_takes_focus();
    let host = app.host.clone();
    {
        let mut host = lock(&host);
        for (id, r, mut o) in planned.iter().cloned() {
            o.focus = terminal_may_take_focus && focus.as_deref() == Some(id.as_str()) && !o.mini;
            if o.focus {
                app.ui.focus_terminal = None;
            }
            let Some(s) = model.session(&id) else { continue };
            let src = app.backend.terminal(&id);
            let head = pane(ui, &mut host, &model, s, src.as_deref(), r, o, &scope, actions);
            // A header dragged onto another pane swaps them (Free: an edge splits that pane).
            if head.drag_started() && !maxed {
                app.ui.drags.pane = Some(id.clone());
            }
        }
        // Grid: empty slots invite a pick.
        if layout.mode == LayoutMode::Grid {
            let cells = grid_cells(inner, usize::from(layout.grid.cols), usize::from(layout.grid.rows), space::PANE_GAP);
            for (i, r) in cells.iter().enumerate().skip(planned.len()) {
                let resp = ui.interact(*r, Id::new(("grid-slot", i)), Sense::click());
                let stroke = if resp.hovered() { t.blue } else { t.surface1 };
                dashed_rect(ui, *r, stroke);
                icons::paint(ui, Rect::from_center_size(r.center() - vec2(0.0, space::MD), Vec2::splat(icon::XXL)), "plus", icon::XXL, t.muted);
                ui.painter().text(
                    r.center() + vec2(0.0, space::SM),
                    Align2::CENTER_CENTER,
                    "Empty slot",
                    theme::regular(text::SMALL),
                    if resp.hovered() { t.fg } else { t.muted },
                );
                ui.painter().text(
                    r.center() + vec2(0.0, space::LG + space::SM),
                    Align2::CENTER_CENTER,
                    "Pick a session for it",
                    theme::regular(text::TINY),
                    t.faint,
                );
                named(&resp, WidgetType::Button, "Empty slot");
                if resp.clicked() {
                    actions.push(Action::OpenPalette);
                }
            }
        }
        // A header being dragged onto another pane: swap (Free: split on an edge).
        pane_drag(ui, app, &layout, &planned, &scope, actions);
        // A sidebar row being dragged onto a pane: that session shows there.
        row_drop(ui, app, &layout, &planned, &scope, actions);
        // Free: the dividers, then the floating panes on top.
        if layout.mode == LayoutMode::Free && !maxed {
            dividers(ui, app, &layout, inner, &scope, actions);
            for f in &layout.floats {
                let Some(s) = model.session(&f.session) else { continue };
                if !s.status.is_live() || layout.is_minimized(&s.id) {
                    continue;
                }
                let r = Rect::from_min_size(inner.min + vec2(f.rect[0], f.rect[1]), vec2(f.rect[2], f.rect[3]));
                app.ui.shown_panes.push(f.session.clone());
                let src = app.backend.terminal(&f.session);
                let o = PaneOpts {
                    mode: Some(LayoutMode::Free),
                    floating: true,
                    active: model.active.as_deref() == Some(s.id.as_str()),
                    ..PaneOpts::default()
                };
                let area_id = Id::new(("float", f.session.clone()));
                let mut drag = None;
                let mut resized = None;
                egui::Area::new(area_id).order(egui::Order::Middle).fixed_pos(r.min).show(ui.ctx(), |ui| {
                    // An Area draws on its own layer, unclipped: a float partly off the canvas
                    // (a window made smaller) is cut at the panes area, never drawn over the sidebar.
                    ui.set_clip_rect(area);
                    let rr = Rect::from_min_size(r.min, r.size());
                    ui.painter().rect_filled(rr.expand(size::HAIRLINE), CornerRadius::same(radius::md()), t.surface2);
                    let shadow = egui::Shadow { offset: [0, 10], blur: 28, spread: 0, color: t.shadow };
                    ui.painter().add(shadow.as_shape(rr, CornerRadius::same(radius::md())));
                    // Header drag moves it.
                    let head = Rect::from_min_size(rr.min, vec2(rr.width(), size::PANE_HEADER));
                    let resp = ui.interact(head.shrink2(vec2(space::XXL * 3.0, 0.0)), Id::new(("float-drag", f.session.clone())), Sense::drag());
                    if resp.dragged() {
                        drag = Some(resp.drag_delta());
                    }
                    if resp.drag_stopped() {
                        drag = Some(Vec2::ZERO);
                    }
                    pane(ui, &mut host, &model, s, src.as_deref(), rr, o, &scope, actions);
                    let _ = resp.on_hover_cursor(CursorIcon::Grab);
                    // Edges and corners resize it (registered last: on top of the terminal).
                    resized = float_resize_handles(ui, rr, f, inner.size());
                });
                if let Some((nr, done)) = resized {
                    if done {
                        app.ui.drags.float = None;
                        let mut free = layout.free();
                        if let Some(x) = free.floats.iter_mut().find(|x| x.session == f.session) {
                            x.rect = nr;
                        }
                        actions.push(Action::Tool("layout_set", json!({"group": scope.key(), "free": free.to_value()})));
                    } else {
                        app.ui.drags.float = Some((f.session.clone(), nr));
                    }
                } else if let Some(d) = drag {
                    let mut nr = f.rect;
                    nr[0] = (nr[0] + d.x).clamp(0.0, (inner.width() - size::MIN_PANE).max(0.0));
                    nr[1] = (nr[1] + d.y).clamp(0.0, (inner.height() - size::PANE_HEADER).max(0.0));
                    let stopped = d == Vec2::ZERO && ui.ctx().input(|i| !i.pointer.any_down());
                    if stopped {
                        app.ui.drags.float = None;
                        let mut free = layout.free();
                        if let Some(x) = free.floats.iter_mut().find(|x| x.session == f.session) {
                            x.rect = nr;
                        }
                        actions.push(Action::Tool("layout_set", json!({"group": scope.key(), "free": free.to_value()})));
                    } else {
                        app.ui.drags.float = Some((f.session.clone(), nr));
                    }
                }
            }
        }
    }
    super::file_drop::show(ui, &model, &drop_panes, actions);
}

/// No sessions at all (a first run, or everything closed): say what to do, and offer the WPF
/// app's sessions when its state file exists.
fn first_run(ui: &mut Ui, model: &UiModel, area: Rect, actions: &mut Vec<Action>) {
    let t = Tokens::get(ui.ctx());
    let card = Rect::from_center_size(area.center(), vec2(size::DIALOG_W.min(area.width()), size::DIALOG_W.min(area.height()) * 0.5));
    ui.scope_builder(UiBuilder::new().max_rect(card), |ui| {
        ui.vertical_centered(|ui| {
            ui.spacing_mut().item_spacing.y = space::SM;
            ui.label(egui::RichText::new("No sessions yet").font(semibold(text::TITLE)).color(t.fg));
            ui.label(
                egui::RichText::new(crate::keys::os_label("Open a folder and Claude (or a shell) starts there. Ctrl+T works from anywhere."))
                    .font(theme::regular(text::BODY))
                    .color(t.fg2),
            );
            ui.add_space(space::SM);
            let new = widgets::button(ui, ButtonKind::Primary, Some("plus"), "New session", Some("Ctrl T"));
            named(&new, WidgetType::Button, "New session");
            if new.clicked() {
                actions.push(Action::OpenQuickOpen { group: None });
            }
            if let Some(path) = &model.wpf_import {
                let import = widgets::button(ui, ButtonKind::Secondary, Some("history"), "Import from CodeShellManager 0.x", None)
                    .on_hover_text(format!("Sessions and groups from {path}. They arrive asleep; nothing starts until you wake one."));
                named(&import, WidgetType::Button, "Import from CodeShellManager 0.x");
                if import.clicked() {
                    actions.push(Action::Tool("state_import_wpf", json!({"path": path})));
                }
            }
        });
    });
}

/// Which edges of a floating pane a resize handle moves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Grip {
    pub left: bool,
    pub right: bool,
    pub top: bool,
    pub bottom: bool,
}

impl Grip {
    const fn new(left: bool, right: bool, top: bool, bottom: bool) -> Grip {
        Grip { left, right, top, bottom }
    }

    /// The four edges and four corners, with their AccessKit names.
    pub const ALL: [(Grip, &'static str); 8] = [
        (Grip::new(true, false, false, false), "Resize left edge"),
        (Grip::new(false, true, false, false), "Resize right edge"),
        (Grip::new(false, false, true, false), "Resize top edge"),
        (Grip::new(false, false, false, true), "Resize bottom edge"),
        (Grip::new(true, false, true, false), "Resize top-left corner"),
        (Grip::new(false, true, true, false), "Resize top-right corner"),
        (Grip::new(true, false, false, true), "Resize bottom-left corner"),
        (Grip::new(false, true, false, true), "Drag to resize"),
    ];

    fn cursor(self) -> CursorIcon {
        match (self.left, self.right, self.top, self.bottom) {
            (true, _, true, _) => CursorIcon::ResizeNorthWest,
            (_, true, true, _) => CursorIcon::ResizeNorthEast,
            (true, _, _, true) => CursorIcon::ResizeSouthWest,
            (_, true, _, true) => CursorIcon::ResizeSouthEast,
            (true, ..) | (_, true, ..) => CursorIcon::ResizeHorizontal,
            _ => CursorIcon::ResizeVertical,
        }
    }

    /// The handle's hit band around pane rect `r`: a strip straddling each edge, a square on each
    /// corner, and the larger grip inside the bottom-right one.
    fn band(self, r: Rect) -> Rect {
        let e = size::RESIZE_EDGE;
        let h = e / 2.0;
        let x = match (self.left, self.right) {
            (true, _) => (r.min.x - h, r.min.x + h),
            (_, true) => (r.max.x - h, r.max.x + h),
            _ => (r.min.x + e, r.max.x - e),
        };
        let y = match (self.top, self.bottom) {
            (true, _) => (r.min.y - h, r.min.y + h),
            (_, true) => (r.max.y - h, r.max.y + h),
            _ => (r.min.y + e, r.max.y - e),
        };
        let band = Rect::from_min_max(pos2(x.0, y.0), pos2(x.1, y.1));
        if self.right && self.bottom { band.union(Rect::from_min_max(r.max - Vec2::splat(size::RESIZE_GRIP), r.max)) } else { band }
    }
}

/// A floating pane's rect (`[x, y, w, h]` in the canvas) after dragging `grip` by `delta` from
/// `start`: the moved edges follow the pointer, never past the canvas and never below `min`.
pub fn resize_float(start: [f32; 4], grip: Grip, delta: Vec2, canvas: Vec2, min: Vec2) -> [f32; 4] {
    let [x, y, w, h] = start;
    let (mut l, mut t, mut r, mut b) = (x, y, x + w, y + h);
    let min_w = min.x.min(canvas.x).max(0.0);
    let min_h = min.y.min(canvas.y).max(0.0);
    if grip.left {
        l = (l + delta.x).min(r - min_w).max(0.0);
    }
    if grip.right {
        r = (r + delta.x).min(canvas.x).max(l + min_w);
    }
    if grip.top {
        t = (t + delta.y).min(b - min_h).max(0.0);
    }
    if grip.bottom {
        b = (b + delta.y).min(canvas.y).max(t + min_h);
    }
    [l, t, (r - l).max(0.0), (b - t).max(0.0)]
}

/// The resize handles of a floating pane (`rr` on screen, `f` its stored rect): returns the rect
/// being shown while a handle is dragged, and whether the drag just ended (then it is saved).
fn float_resize_handles(ui: &mut Ui, rr: Rect, f: &crate::model::FloatPane, canvas: Vec2) -> Option<([f32; 4], bool)> {
    let t = Tokens::get(ui.ctx());
    let mut out = None;
    let mut grip_lit = false;
    for (g, label) in Grip::ALL {
        let id = Id::new(("float-resize", f.session.clone(), label));
        let resp = ui.interact(g.band(rr), id, Sense::drag());
        named(&resp, WidgetType::Other, label);
        let resp = resp.on_hover_cursor(g.cursor());
        if g.right && g.bottom {
            grip_lit = resp.hovered() || resp.dragged();
            if !resp.dragged() {
                let _ = resp.clone().on_hover_text(label);
            }
        }
        if resp.drag_started() {
            let origin = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
            ui.data_mut(|d| d.insert_temp(id, (f.rect, origin)));
        }
        if resp.drag_stopped() {
            ui.data_mut(|d| d.remove::<([f32; 4], Option<egui::Pos2>)>(id));
            // `f.rect` is the rect shown during the drag (the workspace applies it).
            out = Some((f.rect, true));
        } else if resp.dragged() {
            let (start, origin) = ui.data(|d| d.get_temp::<([f32; 4], Option<egui::Pos2>)>(id)).unwrap_or((f.rect, None));
            let now = ui.ctx().pointer_latest_pos();
            let delta = match (origin, now) {
                (Some(a), Some(b)) => b - a,
                _ => Vec2::ZERO,
            };
            ui.ctx().set_cursor_icon(g.cursor());
            out = Some((resize_float(start, g, delta, canvas, vec2(size::FLOAT_MIN[0], size::FLOAT_MIN[1])), false));
        }
    }
    // The grip: three short diagonals in the bottom-right corner.
    let c = rr.max - Vec2::splat(space::XS);
    let ink = if grip_lit { t.fg2 } else { t.faint };
    let step = size::RESIZE_GRIP / 4.0;
    for k in 1..=3 {
        let d = step * k as f32;
        ui.painter().line_segment([pos2(c.x - d, c.y), pos2(c.x, c.y - d)], Stroke::new(size::HAIRLINE, ink));
    }
    out
}

/// The strip under the canvas with a chip per minimized pane; a click restores it.
fn minimized_strip(ui: &mut Ui, strip: Rect, sessions: &[&SessionView], scope: &Scope, actions: &mut Vec<Action>) {
    let t = Tokens::get(ui.ctx());
    ui.painter().rect(strip, CornerRadius::same(radius::md()), t.mantle, Stroke::new(size::HAIRLINE, t.surface0), StrokeKind::Inside);
    let cy = strip.center().y;
    let font = theme::medium(text::CAPTION);
    let head = ui.painter().text(pos2(strip.min.x + space::MD, cy), Align2::LEFT_CENTER, "Minimized", font.clone(), t.muted);
    let mut x = head.max.x + space::MD;
    for (i, s) in sessions.iter().enumerate() {
        let name_w = widgets::text_width(ui, &s.name, font.clone()).min(size::MINIMIZED_CHIP_MAX_W);
        let w = space::SM + size::STRIPE + space::SM + icon::SM + space::XS + name_w + space::SM;
        if x + w > strip.max.x - space::SM {
            let rest: Vec<&str> = sessions.iter().skip(i).map(|s| s.name.as_str()).collect();
            let more = ui.painter().text(pos2(x, cy), Align2::LEFT_CENTER, format!("+{} more", rest.len()), font.clone(), t.muted);
            let resp = ui.interact(more, Id::new("minimized-more"), Sense::hover());
            let _ = resp.on_hover_text(tf("pane.also_minimized", &[&rest.join(", ")]));
            break;
        }
        let chip = Rect::from_min_size(pos2(x, cy - size::CONTROL_SM / 2.0), vec2(w, size::CONTROL_SM));
        x = chip.max.x + space::XS;
        let resp = ui.interact(chip, Id::new(("minimized-chip", s.id.clone())), Sense::click());
        let bg = if resp.hovered() { t.row_sel } else { t.field };
        ui.painter().rect(chip, CornerRadius::same(radius::sm()), bg, Stroke::new(size::HAIRLINE, t.surface1), StrokeKind::Inside);
        let stripe = Rect::from_min_size(pos2(chip.min.x + space::SM, cy - icon::SM / 2.0), vec2(size::STRIPE, icon::SM));
        ui.painter().rect_filled(stripe, CornerRadius::same(radius::sm() / 2), t.accent(s.accent));
        let glyph = Rect::from_min_size(pos2(stripe.max.x + space::SM, cy - icon::SM / 2.0), Vec2::splat(icon::SM));
        icons::paint_status(ui, glyph, s.status, icon::SM);
        if s.status == Status::Working {
            icons::request_spinner_repaint(ui);
        }
        widgets::paint_text(ui, pos2(glyph.max.x + space::XS, cy), Align2::LEFT_CENTER, &s.name, font.clone(), t.fg, name_w);
        named(&resp, WidgetType::Button, format!("Minimized: {}", s.name));
        let resp = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tf("pane.restore_tooltip", &[&s.name, &s.status_text()]));
        if resp.clicked() {
            actions.push(Action::Tool("pane_restore", json!({"session_id": s.id, "group": scope.key()})));
        }
    }
}

fn dashed_rect(ui: &Ui, r: Rect, color: egui::Color32) {
    let st = Stroke::new(size::HAIRLINE, color);
    let dash = space::XS;
    let gapl = space::XS - size::HAIRLINE;
    let corners = [r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
    for w in corners.windows(2) {
        if let [a, b] = w {
            ui.painter().extend(egui::Shape::dashed_line(&[*a, *b], st, dash, gapl));
        }
    }
}

fn dividers(ui: &mut Ui, app: &mut CsmApp, layout: &Layout, area: Rect, scope: &Scope, actions: &mut Vec<Action>) {
    let t = Tokens::get(ui.ctx());
    let Some(tree) = layout.tree.clone() else { return };
    let mut divs = Vec::new();
    layout_tree(&tree, area, space::PANE_GAP, &mut Vec::new(), &mut Vec::new(), &mut divs);
    for d in divs {
        let id = Id::new(("divider", d.path.clone(), d.index));
        // The grab band is wider than the gap, so a divider is easy to catch.
        let band = match d.dir {
            SplitDir::Row => d.rect.expand2(vec2(space::XS, 0.0)),
            SplitDir::Col => d.rect.expand2(vec2(0.0, space::XS)),
        };
        let resp = ui.interact(band, id, Sense::drag());
        named(&resp, WidgetType::Other, "Pane divider");
        let lit = resp.hovered() || resp.dragged();
        // Always visible: a grip in the gap's middle; lit (and full length) under the pointer.
        let len = if lit { 1.0 } else { 0.25 };
        let line = match d.dir {
            SplitDir::Row => Rect::from_center_size(d.rect.center(), vec2(size::RING, d.rect.height() * len)),
            SplitDir::Col => Rect::from_center_size(d.rect.center(), vec2(d.rect.width() * len, size::RING)),
        };
        ui.painter().rect_filled(line, CornerRadius::same(radius::sm() / 2), if lit { t.blue } else { t.surface2 });
        let resp = resp.on_hover_cursor(if d.dir == SplitDir::Row { CursorIcon::ResizeColumn } else { CursorIcon::ResizeRow });
        if resp.dragged()
            && let Some(p) = ui.ctx().pointer_latest_pos()
        {
            let pos = match d.dir {
                SplitDir::Row => (p.x - d.parent.min.x) / d.parent.width().max(1.0),
                SplitDir::Col => (p.y - d.parent.min.y) / d.parent.height().max(1.0),
            };
            let first = (pos - d.before).clamp(0.12 * d.pair, 0.88 * d.pair) / d.pair.max(f32::EPSILON);
            let mut next = app.ui.drags.tree.clone().unwrap_or_else(|| tree.clone());
            // Ratios are stored normalised within the split: scale the pair by its share.
            set_pair(&mut next, &d.path, d.index, first);
            app.ui.drags.tree = Some(next);
            let pct = (first * 100.0).round();
            let label = format!("{} : {}", pct, 100.0 - pct);
            let lw = widgets::text_width(ui, &label, theme::mono(text::MONO_SM)) + space::MD;
            let lr = Rect::from_center_size(d.rect.center(), vec2(lw, space::LG + space::XS));
            ui.painter().rect_filled(lr, CornerRadius::same(radius::sm()), t.blue);
            ui.painter().text(lr.center(), Align2::CENTER_CENTER, label, theme::mono(text::MONO_SM), t.on_accent);
        }
        if resp.drag_stopped()
            && let Some(tree) = app.ui.drags.tree.take()
        {
            let mut free = layout.free();
            free.tree = Some(tree);
            actions.push(Action::Tool("layout_set", json!({"group": scope.key(), "free": free.to_value()})));
        }
    }
}

/// Sets the pair (i, i+1) of the split at `path` so the first takes `first` (0–1) of the pair.
fn set_pair(node: &mut SplitNode, path: &[usize], i: usize, first: f32) {
    match node {
        SplitNode::Leaf { .. } => {}
        SplitNode::Split { ratios, children, .. } => {
            if let Some((&head, rest)) = path.split_first() {
                if let Some(c) = children.get_mut(head) {
                    set_pair(c, rest, i, first);
                }
            } else if let (Some(&a), Some(&b)) = (ratios.get(i), ratios.get(i + 1)) {
                let pair = a + b;
                if let Some(x) = ratios.get_mut(i) {
                    *x = pair * first;
                }
                if let Some(x) = ratios.get_mut(i + 1) {
                    *x = pair * (1.0 - first);
                }
            }
        }
    }
}

fn group_bar(ui: &mut Ui, app: &mut CsmApp, actions: &mut Vec<Action>) {
    let t = Tokens::get(ui.ctx());
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, t.bg);
    ui.painter().hline(rect.x_range(), rect.max.y - size::HAIRLINE / 2.0, Stroke::new(size::HAIRLINE, t.surface0));
    let model = app.model.clone();
    let scope = model.pane_scope();
    let layout = model.layout(&scope);
    let live = model.scope_sessions(&scope).iter().filter(|s| s.status.is_live()).count();
    let meta = match layout.mode {
        LayoutMode::Side => tf("toolbar.meta_side", &[&live.min(SIDE_MAX).to_string(), &live.to_string()]),
        LayoutMode::Overview => tr("toolbar.meta_overview").into(),
        LayoutMode::Grid => tf("toolbar.meta_grid", &[&layout.grid.label()]),
        LayoutMode::Free => {
            let n = layout.floats.len();
            if n == 0 { tr("toolbar.meta_free").into() } else { tf("toolbar.meta_free_floats", &[&n.to_string()]) }
        }
        LayoutMode::Focus => tr("toolbar.meta_one").into(),
        LayoutMode::Board => {
            let open = super::board::plan(&model, &scope).columns.iter().flatten().filter(|c| matches!(c, super::board::Card::Task(t) if t.state.is_open())).count();
            tf("toolbar.meta_board", &[&live.to_string(), &open.to_string()])
        }
    };
    let cy = rect.center().y;
    let scope_label = match &scope {
        Scope::All => tr("toolbar.all_sessions").to_string(),
        Scope::Group(_) => model.scope_name(&scope),
    };
    let nr = ui.painter().text(pos2(rect.min.x + space::MD, cy), Align2::LEFT_CENTER, scope_label, semibold(text::EMPH), t.fg);
    // The segmented layout control. On a narrow window (a laptop, a large UI zoom) it must never
    // run under the buttons at the right end: first the labels go (icons with tooltips stay),
    // then the meta text beside the group name.
    let font = theme::medium(text::SMALL);
    let seg_widths = |labels: bool| -> Vec<f32> {
        LayoutMode::ALL
            .iter()
            .map(|&m| {
                let extra = if m == LayoutMode::Grid { icon::XS + space::XS } else { 0.0 };
                let label = if labels { space::XS + space::XXS + widgets::text_width(ui, m.display(), font.clone()) } else { 0.0 };
                space::ROW_X + icon::MD + label + extra + space::ROW_X - space::XXS
            })
            .collect()
    };
    // Focus and Side by side (session views) are set apart from the canvas layouts by a divider.
    let split_gap = space::SM + size::HAIRLINE;
    let total = |ws: &[f32]| ws.iter().sum::<f32>() + space::XXS * (ws.len() as f32 + 1.0) + split_gap;
    let right_reserve = if model.inspector.is_none() {
        widgets::text_width(ui, tr("toolbar.inspector"), theme::medium(text::BODY)) + icon::LG + space::ROW_X * 2.0 + space::XS + space::XXS + space::SM
    } else {
        0.0
    };
    let right_limit = rect.max.x - space::SM - right_reserve - space::MD;
    let meta_w = widgets::text_width(ui, &meta, theme::regular(text::CAPTION));
    let with_meta = nr.max.x + space::MD + meta_w + space::MD;
    let labelled = seg_widths(true);
    let (show_meta, labels, widths) = if with_meta + total(&labelled) <= right_limit {
        (true, true, labelled)
    } else {
        let icons_only = seg_widths(false);
        (with_meta + total(&icons_only) <= right_limit, false, icons_only)
    };
    let mr = if show_meta {
        ui.painter().text(pos2(nr.max.x + space::MD, cy), Align2::LEFT_CENTER, &meta, theme::regular(text::CAPTION), t.muted)
    } else {
        nr
    };
    let seg_w = total(&widths);
    let seg = Rect::from_min_size(
        pos2(mr.max.x + space::MD, cy - size::SEG_BUTTON / 2.0 - space::XXS - size::HAIRLINE),
        vec2(seg_w, size::SEG_BUTTON + space::XS + size::RING),
    );
    ui.painter().rect(seg, CornerRadius::same(radius::md() + 1), t.crust, Stroke::new(size::HAIRLINE, t.surface0), StrokeKind::Inside);
    let mut x = seg.min.x + space::XXS + size::HAIRLINE / 2.0;
    for (m, w) in LayoutMode::ALL.into_iter().zip(widths) {
        let b = Rect::from_min_size(pos2(x, cy - size::SEG_BUTTON / 2.0), vec2(w, size::SEG_BUTTON));
        x += w + space::XXS;
        if m == LayoutMode::Side {
            let dx = x + split_gap / 2.0 - space::XXS / 2.0;
            ui.painter().vline(dx, (cy - icon::MD / 2.0)..=(cy + icon::MD / 2.0), Stroke::new(size::HAIRLINE, t.surface1));
            x += split_gap;
        }
        let resp = ui.interact(b, Id::new(("layout-mode", m.id())), Sense::click());
        let on = layout.mode == m;
        if on {
            ui.painter().rect_filled(b, CornerRadius::same(radius::sm() + 1), t.field);
        }
        let fg = if on || resp.hovered() { t.fg } else { t.muted };
        let ir = Rect::from_min_size(pos2(b.min.x + space::ROW_X - space::XXS, cy - icon::MD / 2.0), Vec2::splat(icon::MD));
        icons::paint(ui, ir, m.icon(), icon::MD, fg);
        let lr = if labels {
            ui.painter().text(pos2(ir.max.x + space::XS + space::XXS, cy), Align2::LEFT_CENTER, m.display(), font.clone(), fg)
        } else {
            ir
        };
        if m == LayoutMode::Grid {
            icons::paint(ui, Rect::from_min_size(pos2(lr.max.x + space::XS, cy - icon::XS / 2.0), Vec2::splat(icon::XS)), "chevD", icon::XS, fg);
        }
        named(&resp, WidgetType::Button, format!("Layout: {}", m.label()));
        if resp.on_hover_text(m.display()).clicked() {
            if m == LayoutMode::Grid {
                if !on {
                    actions.push(Action::Tool("layout_set", json!({"group": scope.key(), "mode": "grid"})));
                }
                actions.push(Action::OpenMenu(Menu::Grid { at: pos2(b.min.x, seg.max.y + space::XS) }));
            } else if !on {
                actions.push(Action::Tool("layout_set", json!({"group": scope.key(), "mode": m.id()})));
            }
        }
    }
    let mut end = rect.max.x - space::SM;
    if model.inspector.is_none() {
        let w = widgets::text_width(ui, tr("toolbar.inspector"), theme::medium(text::BODY)) + icon::LG + space::ROW_X * 2.0 + space::XS + space::XXS;
        let r = Rect::from_min_size(pos2(end - w, cy - size::CONTROL / 2.0), vec2(w, size::CONTROL));
        end = r.min.x - space::SM;
        let resp = ui
            .scope_builder(UiBuilder::new().max_rect(r), |ui| widgets::button(ui, ButtonKind::Ghost, Some("panelR"), tr("toolbar.inspector"), None))
            .inner;
        if resp.clicked() {
            actions.push(Action::Tool("inspector_show", json!({"tab": "notes"})));
        }
    }
    // A group's Board can live in its own window (the group tear-off).
    if layout.mode == LayoutMode::Board
        && let Scope::Group(g) = &scope
    {
        let label = tr("toolbar.own_window");
        let w = widgets::text_width(ui, label, theme::medium(text::BODY)) + icon::LG + space::ROW_X * 2.0 + space::XS + space::XXS;
        let r = Rect::from_min_size(pos2(end - w, cy - size::CONTROL / 2.0), vec2(w, size::CONTROL));
        if r.min.x > seg.max.x + space::MD {
            let resp = ui.scope_builder(UiBuilder::new().max_rect(r), |ui| widgets::button(ui, ButtonKind::Ghost, Some("tear"), label, None)).inner;
            if resp.on_hover_text(tr("toolbar.own_window_tip")).clicked() {
                actions.push(Action::Tool("group_tear_off", json!({"group_id": g})));
            }
        }
    }
    if layout.mode == LayoutMode::Free {
        widgets::paint_text(
            ui,
            pos2(seg.max.x + space::MD, cy),
            Align2::LEFT_CENTER,
            "Drag a divider to resize. Drop a pane header on another pane's edge to split.",
            theme::regular(text::CAPTION),
            t.muted,
            end - seg.max.x - space::MD * 2.0,
        );
    }
}

/// What a session waiting its turn to start says. An SSH session connects (its `command` may not
/// be what runs there at all: a remote command such as `tmux new-session -A` replaces it). One
/// waiting for its launch slot counts down: Claude sessions start one at a time, the launch
/// stagger apart.
fn starting_line(s: &SessionView) -> String {
    starting_line_at(s, crate::model::now_epoch_ms())
}

fn starting_line_at(s: &SessionView, now_ms: i64) -> String {
    if s.kind == Kind::Ssh {
        let to = if s.folder.trim().is_empty() { s.name.as_str() } else { s.folder.as_str() };
        format!("Connecting to {to}…")
    } else if let Some(n) = s.starts_in_s(now_ms) {
        format!("{} in {} starts in {n} s (Claude sessions start one at a time)", s.command, s.name)
    } else {
        format!("Starting {} in {}…", s.command, s.name)
    }
}

/// A card along the bottom of a pane's body, as tall as its content, so the terminal output above
/// it stays readable. `rows` adds the card's rows **bottom first** (the buttons, then the text
/// above them): the card's own layout is bottom-up. (A top-down child inside it made the frame
/// reach from the content at the top all the way down, covering the whole pane.)
fn bottom_card(ui: &mut Ui, body: Rect, stroke: egui::Color32, rows: impl FnOnce(&mut Ui)) {
    let t = Tokens::get(ui.ctx());
    let area = body.shrink(space::MD);
    let mut child = ui.new_child(UiBuilder::new().max_rect(area).layout(egui::Layout::bottom_up(egui::Align::Min)));
    child.set_clip_rect(body.intersect(ui.clip_rect()));
    egui::Frame::NONE
        .fill(t.mantle)
        .stroke(Stroke::new(size::HAIRLINE, stroke))
        .corner_radius(CornerRadius::same(radius::md()))
        .inner_margin(egui::Margin::same(space::MD as i8))
        .show(&mut child, |ui| {
            ui.set_max_width(area.width() - space::MD * 2.0);
            ui.spacing_mut().item_spacing.y = space::SM;
            rows(ui);
        });
}

/// The card over the bottom of an exited session's terminal: the exit code, why when the engine
/// could tell (`exit_note`, for a process that failed within seconds), and the next steps:
/// Reconnect / Restart (`session_restart`) and Edit session… (the edit dialog, `session_edit`).
fn exit_card(ui: &mut Ui, s: &SessionView, body: Rect, actions: &mut Vec<Action>) {
    let t = Tokens::get(ui.ctx());
    let area = body.shrink(space::MD);
    if area.width() <= space::XXL || area.height() <= size::CONTROL {
        return;
    }
    let summary = match (&s.exit_note, s.exit_code) {
        (Some(n), _) => n.summary.clone(),
        (None, Some(c)) => format!("The process exited with code {c}."),
        (None, None) => "The process exited.".to_string(),
    };
    let hint = s.exit_note.as_ref().and_then(|n| n.hint.clone());
    let failed = s.exit_note.is_some();
    bottom_card(ui, body, if failed { t.yellow } else { t.surface1 }, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = space::SM;
            let (label, tip) = if s.kind == Kind::Ssh {
                ("Reconnect", "Connect again with the session's settings")
            } else {
                ("Restart", "Start the session's command again")
            };
            let r = widgets::button(ui, ButtonKind::Secondary, Some("restart"), label, None).on_hover_text(tip);
            named(&r, WidgetType::Button, format!("{label} {}", s.name));
            if r.clicked() {
                actions.push(Action::Tool("session_restart", json!({"session_id": s.id})));
            }
            let e = widgets::button(ui, ButtonKind::Ghost, Some("pencil"), "Edit session…", None)
                .on_hover_text(tr("pane.change_settings"));
            named(&e, WidgetType::Button, format!("Edit session {}", s.name));
            if e.clicked() {
                actions.push(Action::EditSession(s.id.clone()));
            }
        });
        if let Some(h) = &hint {
            ui.add(egui::Label::new(egui::RichText::new(h).font(theme::regular(text::SMALL)).color(t.fg2)).wrap());
        }
        ui.add(egui::Label::new(egui::RichText::new(&summary).font(semibold(text::BODY)).color(t.fg)).wrap());
    });
}

/// The card over the bottom of a reconnecting SSH session's terminal (`ssh.reconnect`):
/// "Reconnecting… (attempt 3, next in 8 s)", and Reconnect now (`session_reconnect`) and Stop
/// retrying (`session_reconnect_stop`). The countdown moves once a second.
fn reconnect_card(ui: &mut Ui, s: &SessionView, r: &crate::model::ReconnectNote, body: Rect, actions: &mut Vec<Action>) {
    let t = Tokens::get(ui.ctx());
    let area = body.shrink(space::MD);
    if area.width() <= space::XXL || area.height() <= size::CONTROL {
        return;
    }
    let line = r.text(crate::model::now_epoch_ms());
    let hint = if r.held {
        "The add-on that opened this session is holding it (its agent may be stopped). Reconnect now tries anyway."
    } else {
        "The connection was lost. It connects again by itself; the screen comes back when it does."
    };
    if r.next_at_ms.is_some() {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    }
    bottom_card(ui, body, t.surface1, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = space::SM;
            let now = widgets::button(ui, ButtonKind::Secondary, Some("restart"), "Reconnect now", None)
                .on_hover_text(tr("pane.reconnect_now_tip"));
            named(&now, WidgetType::Button, format!("Reconnect now {}", s.name));
            if now.clicked() {
                actions.push(Action::Tool("session_reconnect", json!({"session_id": s.id})));
            }
            let stop = widgets::button(ui, ButtonKind::Ghost, None, "Stop retrying", None)
                .on_hover_text(tr("pane.disconnect_tip"));
            named(&stop, WidgetType::Button, format!("Stop retrying {}", s.name));
            if stop.clicked() {
                actions.push(Action::Tool("session_reconnect_stop", json!({"session_id": s.id})));
            }
        });
        ui.add(egui::Label::new(egui::RichText::new(hint).font(theme::regular(text::SMALL)).color(t.fg2)).wrap());
        let l = ui.add(egui::Label::new(egui::RichText::new(&line).font(semibold(text::BODY)).color(t.fg)).wrap());
        named(&l, WidgetType::Label, line.clone());
    });
}

/// Takes `w` from the header's spare `room` when it fits; once something doesn't, nothing after
/// it (lower priority) does either.
fn take_room(room: &mut f32, w: f32) -> bool {
    if *room >= w {
        *room -= w;
        true
    } else {
        *room = f32::NEG_INFINITY;
        false
    }
}

/// What closing `s` from the UI does ([`Action::CloseSession`]): `session_close`, asking first when
/// it is busy (working, or waiting on an approval or a question) unless that warning is off
/// (`quiet`), in which case it closes at once.
pub fn close_action(s: &SessionView, quiet: bool) -> Action {
    let busy = matches!(s.status, Status::Working | Status::Approval | Status::Question);
    if busy && !quiet {
        Action::Confirm(crate::app::ConfirmState {
            safe_default: false,
        also: None,
            title: format!("Close {}?", s.name),
            body: format!(
                "{} is busy ({}). Closing it ends the process and cuts that off; the session moves to recently closed.",
                s.name,
                s.status_text().to_lowercase()
            ),
            yes_label: "Close anyway".into(),
            no_label: "Keep it".into(),
            yes: Box::new(Action::Tool("session_close", json!({"session_id": s.id, "force": true}))),
        })
    } else {
        // Warning off: close outright. Not busy: the engine's own guard still refuses if it
        // became busy meanwhile (its busy rules also look at recent output).
        Action::Tool("session_close", json!({"session_id": s.id, "force": quiet}))
    }
}

/// What ending a session now may cut off that its status does not show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutOff {
    Nothing,
    /// It is printing: a build in a plain shell.
    Printing,
    /// A remote window's plain shell: only the office knows.
    Unseen,
}

/// What the ✕ and Ctrl+W do to a live `s` when `CloseButtonSleeps` is on: `session_sleep`, asking
/// first when it is busy (sleeping ends the process as closing does) unless that warning is off.
/// `cut_off`: work its status does not show (see `CsmApp::busy_session_ids`). `session_sleep` has no guard of its own, as `session_close` has.
pub fn sleep_action(s: &SessionView, cut_off: CutOff, quiet: bool) -> Action {
    let by_status = matches!(s.status, Status::Working | Status::Approval | Status::Question);
    let busy = by_status || cut_off != CutOff::Nothing;
    let state = match cut_off {
        _ if by_status => tf("menu.sleep_busy_status", &[&s.status_text().to_lowercase()]),
        CutOff::Unseen => tr("menu.sleep_busy_remote").to_owned(),
        CutOff::Printing | CutOff::Nothing => tr("menu.sleep_busy_output").to_owned(),
    };
    let sleep = Action::Tool("session_sleep", json!({"session_id": s.id}));
    if busy && !quiet {
        Action::Confirm(crate::app::ConfirmState {
            safe_default: false,
            also: None,
            title: tf("menu.sleep_title", &[&s.name]),
            body: tf("menu.sleep_body", &[&s.name, &state]),
            yes_label: tr("menu.sleep_anyway").into(),
            no_label: tr("menu.sleep_keep_running").into(),
            yes: Box::new(sleep),
        })
    } else {
        sleep
    }
}

/// Where a pane may draw: its own rect, within the clip it is drawn in (the panes area).
pub fn pane_clip(rect: Rect, outer: Rect) -> Rect {
    rect.intersect(outer)
}

/// Whether a header of width `head_w` is too narrow for the whole window bar (`bar_n` buttons
/// of `icon_w`) beside the status dot: then Maximize and Minimize leave it for the ⋯ menu, so
/// the dot and the name keep a place inside the pane.
pub fn narrow_header(head_w: f32, bar_n: usize, icon_w: f32) -> bool {
    let left = size::STRIPE + space::SM;
    let need = space::XS + icon_w * bar_n as f32 + space::XS + space::XS + size::CHIP + space::SM + space::XXL;
    head_w - left < need
}

/// One pane: slim header and the terminal (or a preview of it).
#[allow(clippy::too_many_arguments)]
pub fn pane(
    ui: &mut Ui,
    host: &mut PaneHost,
    model: &UiModel,
    s: &SessionView,
    source: Option<&dyn TerminalSource>,
    rect: Rect,
    o: PaneOpts,
    scope: &Scope,
    actions: &mut Vec<Action>,
) -> egui::Response {
    // Everything the pane draws (and every click it takes) stays inside it, and inside the
    // caller's clip (the panes area): a header too narrow for its controls cuts them off rather
    // than painting over its neighbour or the sidebar.
    let mut clipped = ui.new_child(UiBuilder::new().max_rect(rect));
    clipped.set_clip_rect(pane_clip(rect, ui.clip_rect()));
    let ui = &mut clipped;
    let t = Tokens::get(ui.ctx());
    let accent = t.accent(s.accent);
    let r = CornerRadius::same(radius::md());
    let p = ui.painter().clone();
    p.rect_filled(rect, r, t.term_bg);
    let head_h = if o.mini { size::PANE_HEADER_MINI } else { size::PANE_HEADER };
    let head = Rect::from_min_size(rect.min, vec2(rect.width(), head_h));
    let body = Rect::from_min_max(pos2(rect.min.x, head.max.y), rect.max).shrink(size::HAIRLINE);
    // Waiting for its launch slot (the Claude stagger): the engine says when it starts.
    let queued = s.is_waiting_to_start();
    if queued {
        // The countdown moves once a second.
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    }

    // Terminal (drawn first so the header sits on top of the pane's clip).
    let view_key = format!(
        "{}:{}",
        if o.torn {
            "torn"
        } else if o.mini {
            "mini"
        } else {
            "main"
        },
        s.id
    );
    let mut clicked = false;
    if let Some(src) = source {
        // The session's own look (a Windows Terminal profile's) over the theme's.
        let look = s.look.as_ref();
        let style = match look.and_then(|l| l.colors.as_ref()) {
            Some(c) => t.terminal_style().with_colors(&c.resolve()),
            None => t.terminal_style(),
        };
        let body_bg = style.background();
        let edges = look.and_then(csm_core::look::Look::padding_edges).map(|e| e.map(f32::from));
        let font_pt = look.and_then(|l| l.font_size).map(|n| n as f32);
        let claude = s.is_claude();
        let opts = ViewOptions { interactive: !o.mini, request_focus: o.focus, style, edges, font_pt, claude, ..ViewOptions::default() };
        let mut child = ui.new_child(UiBuilder::new().max_rect(body));
        child.set_clip_rect(body.intersect(ui.clip_rect()));
        let PaneHost { renderer, views, padding, clean_claude_copies, shift_enter_newline, option_as_meta, .. } = host;
        let opts = ViewOptions {
            padding: vec2(*padding, (*padding * 0.75).round()),
            clean_copy: claude && *clean_claude_copies,
            shift_enter_newline: *shift_enter_newline,
            option_as_meta: *option_as_meta,
            remote: model.remote,
            image_key: image_paste_key(cfg!(windows), claude, s.kind == Kind::Local),
            ..opts
        };
        let view = views.entry(view_key.clone()).or_insert_with(|| TerminalView::new(Id::new(("csm-pane", view_key.clone()))));
        let vr = view.show(&mut child, src, renderer, body, &opts);
        clicked = vr.clicked;
        if let Some(url) = vr.open_link {
            actions.push(Action::Tool("open_url", json!({"url": url, "session_id": s.id})));
        }
        if let Some(req) = vr.paste {
            actions.extend(paste_actions(&s.id, req));
        }
        if vr.image_paste {
            // Claude reads the office's clipboard, not this laptop's: the image is uploaded, and its
            // office path is pasted (`upload_card`).
            actions.push(Action::PasteImage(s.id.clone()));
        }
        if vr.copy_reply {
            actions.push(Action::CopyClaude("claude_reply_get", json!({"session_id": s.id})));
        }
        if src.state() == SourceState::Stale {
            // The link is down: the screen is the last one the laptop had, veiled until it is back.
            p.rect_filled(body, 0.0, theme::Tokens::tint(t.bg, theme::alpha::STALE));
        }
        let exited = !queued && matches!(src.state(), SourceState::Exited(_));
        let placeholder = if queued { Some(starting_line(s)) } else { TerminalView::placeholder(src) };
        if let Some(r) = &s.reconnect {
            // Lost its connection and connecting again by itself: the old screen stays readable,
            // dimmed, under a card with the attempt and the next steps.
            p.rect_filled(body, 0.0, theme::Tokens::tint(t.bg, theme::alpha::STALE));
            if !o.mini {
                reconnect_card(ui, s, r, body, actions);
            }
        } else if exited && !o.mini {
            // The output stays readable (it says why, often): a card at the bottom has the exit
            // code, the likely cause, and the next steps.
            exit_card(ui, s, body, actions);
        } else if let Some(text_) = placeholder {
            p.rect_filled(body, 0.0, body_bg);
            let starting = queued || src.state() == SourceState::Starting;
            if starting {
                icons::paint_status(
                    ui,
                    Rect::from_center_size(body.center() - vec2(0.0, space::MD), Vec2::splat(icon::HERO)),
                    Status::Working,
                    icon::HERO,
                );
                icons::request_spinner_repaint(ui);
            }
            let tr = p.text(
                body.center() + vec2(0.0, if starting { space::LG + space::XS } else { 0.0 }),
                Align2::CENTER_CENTER,
                &text_,
                theme::regular(text::SMALL),
                t.muted,
            );
            // Screen readers (and tests) read what it says: "claude in repo starts in 12 s …".
            let said = ui.interact(tr, Id::new(("pane-placeholder", view_key.clone())), Sense::hover());
            said.widget_info(move || egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text_.clone()));
        }
    } else {
        let msg = if s.status == Status::Asleep { "Asleep. Wake it from the sidebar." } else { "No terminal." };
        p.text(body.center(), Align2::CENTER_CENTER, msg, theme::regular(text::SMALL), t.muted);
    }

    // Header.
    p.rect_filled(head, CornerRadius { nw: radius::md(), ne: radius::md(), sw: 0, se: 0 }, t.mantle);
    p.hline(head.x_range(), head.max.y - size::HAIRLINE / 2.0, Stroke::new(size::HAIRLINE, t.surface0));
    p.rect_filled(Rect::from_min_size(head.min, vec2(size::STRIPE, head.height())), CornerRadius { nw: radius::md(), ..Default::default() }, accent);
    let cy = head.center().y;
    // The header itself takes clicks (activate, right-click menu); registered before its
    // controls so they sit on top of it in hit testing.
    // A docked pane's header drags onto another pane to swap them (in Free, onto an edge to split it).
    let reorders = matches!(o.mode, Some(LayoutMode::Side | LayoutMode::Grid | LayoutMode::Overview | LayoutMode::Free));
    let draggable = reorders && !o.floating && !o.torn && !o.maximized;
    let head_sense = if draggable { Sense::click_and_drag() } else { Sense::click() };
    let head_resp = ui.interact(head.shrink2(vec2(space::SM, 0.0)), Id::new(("pane-head", s.id.clone(), o.torn, o.mini)), head_sense);
    named(&head_resp, WidgetType::Other, format!("Pane: {}", s.name));
    let head_resp = if draggable { head_resp.on_hover_cursor(CursorIcon::Grab) } else { head_resp };
    // Right-hand controls, right to left: the window bar (close, maximize/restore, minimize),
    // "Actions ▾" (⋯ when narrow),
    // ⋯, then tear-off, dock / float, `{ }` and Run. The window bar and ⋯ always show; the
    // rest by priority (dock/float, tear-off, Run, `{ }`) while the name keeps its room, and
    // the ⋯ menu has them all.
    let mut x = head.max.x - space::XS;
    let ctl = |ui: &mut Ui, name: &str, on: bool, tip: &str, x: &mut f32| -> bool {
        *x -= size::CONTROL_SM;
        let b = Rect::from_min_size(pos2(*x, cy - size::CONTROL_SM / 2.0), Vec2::splat(size::CONTROL_SM));
        *x -= space::XXS;
        widgets::icon_button_at(ui, b, Id::new(("pane-ctl", s.id.clone(), name.to_string(), o.torn)), name, on, tip).clicked()
    };
    let icon_w = size::CONTROL_SM + space::XXS;
    // Maximize means nothing in Focus (one pane already fills the canvas) or in its own window.
    let can_max = !o.torn && (o.maximized || o.mode != Some(LayoutMode::Focus));
    // A narrow header keeps Close and ⋯ (Maximize and Minimize are in that menu too).
    let narrow = narrow_header(head.width(), 1 + usize::from(can_max) + usize::from(!o.torn) + usize::from(!o.mini), icon_w);
    let can_min = !o.torn && !narrow;
    let max_btn = can_max && !narrow;
    let run = if o.mini { None } else { s.default_run() };
    let run_running = run.is_some_and(|r| r.state == crate::model::RunState::Running);
    let run_label = run.map(|r| r.label.clone()).unwrap_or_default();
    let run_main_w = icon::XS + space::XS + widgets::text_width(ui, &run_label, theme::medium(text::CAPTION)) + space::SM + space::XS + space::XXS;
    let run_caret_w = icon::XS + space::SM;
    // No editor for an SSH (or NEXUS) session: its folder is on another machine.
    let editor = if o.mini || s.kind == Kind::Ssh { None } else { s.open_with.iter().find(|e| e.is_default).or(s.open_with.first()) };
    let free_ctls = !o.mini && !o.maximized && (o.mode == Some(LayoutMode::Free) || o.torn);
    let bar_n = 1 + usize::from(max_btn) + usize::from(can_min) + usize::from(!o.mini);
    // The name keeps its minimum, and the branch chip its room, before optional controls.
    let chip_reserve = if s.branch.is_some() && !o.mini { size::BRANCH_MAX_W + space::SM } else { 0.0 };
    let name_reserve = widgets::text_width(ui, &s.name, semibold(text::BODY)).min(size::PANE_NAME_MIN_W + space::XXL) + space::SM;
    let mut room =
        x - icon_w * bar_n as f32 - space::XS - (head.min.x + size::STRIPE + space::SM) - name_reserve - chip_reserve - size::CHIP - space::SM * 2.0;
    let dock_on = free_ctls && take_room(&mut room, icon_w);
    let tear_on = free_ctls && !o.torn && take_room(&mut room, icon_w);
    let run_on = run.is_some() && take_room(&mut room, run_main_w + run_caret_w + space::XS * 2.0);
    // ⋯ grows into a labelled "Actions ▾" button when there is room (the menu holds a lot).
    let actions_font = theme::medium(text::CAPTION);
    let actions_w = space::SM + widgets::text_width(ui, tr("toolbar.actions"), actions_font.clone()) + space::XS + icon::XS + space::SM;
    let actions_labelled = !o.mini && take_room(&mut room, actions_w - size::CONTROL_SM);
    let editor_on = editor.is_some() && take_room(&mut room, icon_w);
    // Sleep (moon), beside Minimize: the last optional control to keep its room. A header too
    // narrow for it leaves Sleep to the Actions menu.
    let sleep_on = !o.mini && s.status.is_live() && take_room(&mut room, icon_w);

    // The window bar.
    let close_tip = if host.close_button_sleeps && s.status.is_live() { tr("pane.sleep_tip") } else { tr("pane.close_tip") };
    if ctl(ui, "x", false, close_tip, &mut x) {
        actions.push(Action::CloseButton(s.id.clone()));
    }
    let toggle_max = || {
        let id = if o.maximized { "pane_restore" } else { "pane_maximize" };
        Action::Tool(id, json!({"session_id": s.id, "group": scope.key()}))
    };
    if max_btn && ctl(ui, if o.maximized { "unmax" } else { "max" }, false, if o.maximized { tr("window.restore") } else { tr("window.maximize") }, &mut x) {
        actions.push(toggle_max());
    }
    if can_min && ctl(ui, "min", false, tr("window.minimize"), &mut x) {
        actions.push(Action::Tool("pane_minimize", json!({"session_id": s.id, "group": scope.key()})));
    }
    if sleep_on && ctl(ui, "moon", false, tr("pane.sleep_tip_long"), &mut x) {
        actions.push(Action::Tool("session_sleep", json!({"session_id": s.id})));
    }
    x -= space::XS;
    if head_resp.double_clicked() && can_max && !o.mini {
        actions.push(toggle_max());
    }
    if !o.mini {
        let tip = &*crate::keys::os_label("Session actions  (Ctrl+.)");
        let (more, more_at) = if actions_labelled {
            x -= actions_w;
            let b = Rect::from_min_size(pos2(x, cy - size::CONTROL_SM / 2.0), vec2(actions_w, size::CONTROL_SM));
            x -= space::XXS;
            let resp = ui.interact(b, Id::new(("pane-ctl", s.id.clone(), "more".to_string(), o.torn)), Sense::click());
            let (bg, fg) = if resp.hovered() { (t.row_sel, t.fg) } else { (Color32::TRANSPARENT, t.muted) };
            ui.painter().rect_filled(b, CornerRadius::same(radius::sm()), bg);
            let lr = ui.painter().text(pos2(b.min.x + space::SM, cy), Align2::LEFT_CENTER, tr("toolbar.actions"), actions_font.clone(), fg);
            icons::paint(ui, Rect::from_min_size(pos2(lr.max.x + space::XS, cy - icon::XS / 2.0), Vec2::splat(icon::XS)), "chevD", icon::XS, fg);
            named(&resp, WidgetType::Button, tip.to_string());
            let clicked = resp.on_hover_cursor(CursorIcon::PointingHand).on_hover_text(tip).clicked();
            (clicked, pos2(b.min.x, head.max.y + space::XS))
        } else {
            let clicked = ctl(ui, "more", false, tip, &mut x);
            (clicked, pos2(x + size::CONTROL_SM, head.max.y + space::XS))
        };
        if more {
            actions.push(Action::OpenMenu(Menu::Pane { session: s.id.clone(), at: more_at }));
        }
        if !o.torn {
            // Ctrl+. opens this menu from the keyboard, at the same place.
            ui.ctx().data_mut(|d| d.insert_temp(Id::new(("pane-more-at", s.id.clone())), more_at));
        }
        if tear_on && ctl(ui, "tear", false, tr("pane.tear_off"), &mut x) {
            actions.push(Action::Tool("pane_tear_off", json!({"session_id": s.id, "group": scope.key()})));
        }
        if dock_on {
            if o.floating || o.torn {
                if ctl(ui, "dock", false, if o.torn { tr("menu.dock_back") } else { tr("pane.dock_tree") }, &mut x) {
                    actions.push(Action::Tool("pane_dock", json!({"session_id": s.id, "group": scope.key()})));
                }
            } else if ctl(ui, "float", false, tr("pane.float_inside"), &mut x) {
                actions.push(Action::Tool("pane_float", json!({"session_id": s.id, "group": scope.key()})));
            }
        }
        // Open the folder in the default editor, shown by the editor's own icon (read from the
        // program on a worker; `{ }` until then, or when it has none). The full list is in ⋯.
        if let Some(e) = editor.filter(|_| editor_on) {
            let tip = format!("Open in {} ({})\n{}", e.label, e.program, e.command);
            let pic = crate::exe_icons::texture(ui.ctx(), &e.executable, widgets::picture_side(true));
            x -= size::CONTROL_SM;
            let b = Rect::from_min_size(pos2(x, cy - size::CONTROL_SM / 2.0), Vec2::splat(size::CONTROL_SM));
            x -= space::XXS;
            let id = Id::new(("pane-ctl", s.id.clone(), "braces".to_string(), o.torn));
            if widgets::image_button_at(ui, b, id, pic.as_ref(), "braces", &tip).clicked() {
                actions.push(Action::Tool("open_with", json!({"session_id": s.id, "entry": e.entry_id})));
            }
        }
        if run_on {
            // The Run split button: ▶ label | ▾.
            let label = run_label;
            let (main_w, caret_w) = (run_main_w, run_caret_w);
            x -= space::XS;
            let whole = Rect::from_min_max(pos2(x - main_w - caret_w, cy - size::CONTROL_SM / 2.0), pos2(x, cy + size::CONTROL_SM / 2.0));
            x = whole.min.x - space::XS;
            p.rect_stroke(whole, CornerRadius::same(radius::sm()), Stroke::new(size::HAIRLINE, t.surface0), StrokeKind::Inside);
            let main = Rect::from_min_size(whole.min, vec2(main_w, whole.height()));
            let caret = Rect::from_min_max(pos2(main.max.x, whole.min.y), whole.max);
            p.vline(caret.min.x, whole.y_range(), Stroke::new(size::HAIRLINE, t.surface0));
            let rm = ui.interact(main, Id::new(("run-main", s.id.clone(), o.torn)), Sense::click());
            let rc = ui.interact(caret, Id::new(("run-caret", s.id.clone(), o.torn)), Sense::click());
            if rm.hovered() {
                p.rect_filled(main.shrink(size::HAIRLINE), CornerRadius::same(radius::sm().saturating_sub(1)), t.row_sel);
            }
            if rc.hovered() {
                p.rect_filled(caret.shrink(size::HAIRLINE), CornerRadius::same(radius::sm().saturating_sub(1)), t.row_sel);
            }
            let ir = Rect::from_min_size(pos2(main.min.x + space::SM - size::HAIRLINE, cy - icon::XS / 2.0), Vec2::splat(icon::XS));
            if run_running {
                // A still dot, not a spinner: a running run must not keep an idle window repainting.
                p.circle_filled(ir.center(), icon::XS / 4.0, t.blue);
            } else {
                icons::paint(ui, ir, "play", icon::XS, t.green);
            }
            p.text(pos2(ir.max.x + space::XS + size::HAIRLINE, cy), Align2::LEFT_CENTER, &label, theme::medium(text::CAPTION), t.fg2);
            icons::paint(ui, caret, "chevD", icon::XS, t.fg2);
            named(&rm, WidgetType::Button, if run_running { format!("Running {label}, show it · {}", s.name) } else { format!("Run {label} · {}", s.name) });
            named(&rc, WidgetType::Button, "All run commands");
            let run_tip = if run_running { "Running: show its output  F5 (Ctrl+Shift+F5 restarts)" } else { "Run the default command  F5" };
            if rm.on_hover_text(crate::keys::os_label(run_tip).into_owned()).clicked() {
                actions.push(Action::Tool("run_start", json!({"session_id": s.id})));
            }
            if rc.on_hover_text(tr("pane.all_runs")).clicked() {
                actions.push(Action::OpenMenu(Menu::Runs { session: s.id.clone(), at: pos2(caret.max.x, head.max.y + space::XS) }));
            }
        }
    }
    // Status pill (right-aligned before the controls).
    let status = if queued { Status::Starting } else { s.status };
    let label = s.status_text();
    let pill_w = {
        let quiet = matches!(status, Status::Idle | Status::Asleep);
        icon::SM
            + space::XS
            + widgets::text_width(ui, &label, theme::medium(text::CAPTION))
            + space::SM
            + if quiet { space::XXS } else { space::XS + space::XXS }
    };
    // In a narrow pane the pill keeps only its glyph (the word is in its tooltip), so the name
    // keeps room to read.
    let compact =
        x - space::XS - pill_w - (head.min.x + size::STRIPE + space::SM) < (size::PANE_NAME_MIN_W + space::XXL).max(name_reserve + chip_reserve);
    let pill_w = if compact { size::CHIP } else { pill_w };
    let pill = Rect::from_min_size(pos2(x - space::XS - pill_w, cy - size::CHIP / 2.0), vec2(pill_w, size::CHIP));
    // Narrower still (a pane squeezed below its controls' width): no dot rather than one over
    // the stripe or outside the pane.
    let pill_fits = pill.min.x >= head.min.x + size::STRIPE;
    if !pill_fits {
        // Nothing: the window bar has the room.
    } else if compact {
        let r = ui.scope_builder(UiBuilder::new().max_rect(pill), |ui| icons::status(ui, status, icon::SM)).inner;
        let _ = r.on_hover_text(label.clone());
    } else {
        ui.scope_builder(UiBuilder::new().max_rect(pill), |ui| widgets::status_pill(ui, status, &label));
    }
    let mut right_limit = if pill_fits { pill.min.x - space::SM } else { x - space::SM };
    // Claude Code Remote Control is on: a quiet phone mark before the pill (opens its link).
    if s.remote_control && !o.mini && right_limit - size::CHIP >= head.min.x + size::STRIPE + space::SM {
        let side = icon::SM;
        let mr = Rect::from_min_size(pos2(right_limit - size::CHIP, cy - size::CHIP / 2.0), Vec2::splat(size::CHIP));
        let mark = widgets::remote_control_mark(ui, mr, Id::new(("pane-rc", s.id.clone(), o.torn)), side, s.remote_control_url.as_deref());
        if mark.clicked()
            && let Some(u) = &s.remote_control_url
        {
            actions.push(Action::Tool("open_url", json!({"url": u})));
        }
        right_limit = mr.min.x - space::XS;
    }

    // Left: stripe, [badge] name, Preview, branch chip / group name.
    let mut lx = head.min.x + size::STRIPE + space::SM;
    let badge = match s.kind {
        Kind::Ssh => Some("SSH".to_string()),
        Kind::Wsl => Some("WSL".to_string()),
        Kind::Local if !s.is_claude() => s.command.split_whitespace().next().map(str::to_string),
        Kind::Local => None,
    };
    // The badge only where it ends before the pill: a narrow header drops it rather than draw it
    // over the status dot (as `kind_badge` measures it).
    let badge_w = |b: &str| widgets::text_width(ui, b, semibold(text::CAPS)) + space::SM;
    if let Some(b) = badge.as_deref().filter(|b| lx + badge_w(b) <= right_limit) {
        let br = kind_badge(ui, pos2(lx, cy), b);
        lx = br.max.x + space::XS + space::XXS;
    }
    let chip_room = if s.branch.is_some() && !o.mini { size::BRANCH_MAX_W + space::XXL } else { 0.0 };
    // The name never runs under the pill or the controls: it keeps its minimum before the
    // branch chip, and is cut at the controls when even that does not fit.
    let name_max = (right_limit - lx - chip_room).max(size::PANE_NAME_MIN_W).min(right_limit - lx);
    if name_max > space::SM {
        let nr = widgets::paint_text(ui, pos2(lx, cy), Align2::LEFT_CENTER, &s.name, semibold(text::BODY), t.fg, name_max);
        lx = nr.max.x + space::SM;
    }
    if o.mini {
        if let Some(g) = s.group.as_deref().and_then(|g| model.group(g)) {
            widgets::paint_text(ui, pos2(lx, cy), Align2::LEFT_CENTER, &g.name, theme::medium(text::TINY), t.faint, (right_limit - lx).max(0.0));
        }
    } else if s.branch.is_some() {
        let room = (right_limit - lx).max(0.0);
        if room > space::XXL + space::XL {
            let chip_rect = Rect::from_min_size(pos2(lx, cy - size::CHIP / 2.0), vec2(room, size::CHIP));
            let resp = ui
                .scope_builder(UiBuilder::new().max_rect(chip_rect).layout(egui::Layout::left_to_right(egui::Align::Center)), |ui| {
                    super::git::branch_chip(ui, s, room, !o.torn)
                })
                .inner;
            if resp.clicked() {
                actions.push(Action::Tool("session_focus", json!({"session_id": s.id})));
                actions.push(Action::Tool("inspector_show", json!({"tab": "git"})));
            }
        }
    }

    // Border: the active pane gets its accent ring. A 3D theme sinks every pane into the window.
    if t.style.bevel {
        widgets::paint_bevel(&p, rect, widgets::Edge::Sunken, &t);
    }
    if o.active && !o.mini {
        p.rect_stroke(rect, r, Stroke::new(size::RING, accent), StrokeKind::Inside);
    } else if !t.style.bevel {
        p.rect_stroke(rect, r, Stroke::new(size::HAIRLINE, if o.floating { t.surface2 } else { t.surface0 }), StrokeKind::Inside);
    }

    // Clicks: a mini pane focuses (and switches to Focus); a pane click activates.
    if o.mini && (clicked || head_resp.clicked()) {
        actions.push(Action::Tool("session_focus", json!({"session_id": s.id})));
        actions.push(Action::Tool("layout_set", json!({"group": scope.key(), "mode": "focus"})));
        actions.push(Action::Toast(format!("Focused {}. Overview is one click away in the group bar.", s.name).into()));
    } else if (clicked || head_resp.clicked()) && !o.active && !o.torn {
        actions.push(Action::Tool("session_focus", json!({"session_id": s.id})));
    }
    if head_resp.secondary_clicked() && !o.mini {
        let at = ui.ctx().pointer_latest_pos().unwrap_or(head.right_bottom());
        actions.push(Action::OpenMenu(Menu::Pane { session: s.id.clone(), at }));
    }
    head_resp
}

/// Which edge of a pane a split drop would take, for a pointer at `p` inside `r`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    /// The nearest edge, when the pointer is within `size::DROP_EDGE` of it (the middle of a
    /// pane is not a drop zone).
    pub fn at(r: Rect, p: egui::Pos2) -> Option<Edge> {
        if !r.contains(p) || r.width() <= 0.0 || r.height() <= 0.0 {
            return None;
        }
        let dx = (p.x - r.min.x) / r.width();
        let dy = (p.y - r.min.y) / r.height();
        let candidates = [(dx, Edge::Left), (1.0 - dx, Edge::Right), (dy, Edge::Top), (1.0 - dy, Edge::Bottom)];
        let (d, e) = candidates.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
        (d <= size::DROP_EDGE).then_some(e)
    }

    /// The part of `r` the new pane would take.
    pub fn zone(self, r: Rect) -> Rect {
        let (w, h) = (r.width() / 2.0, r.height() / 2.0);
        match self {
            Edge::Left => Rect::from_min_size(r.min, vec2(w, r.height())),
            Edge::Right => Rect::from_min_size(pos2(r.min.x + w, r.min.y), vec2(w, r.height())),
            Edge::Top => Rect::from_min_size(r.min, vec2(r.width(), h)),
            Edge::Bottom => Rect::from_min_size(pos2(r.min.x, r.min.y + h), vec2(r.width(), h)),
        }
    }

    /// The split this drop makes: direction, and whether the dropped pane goes after the target.
    pub fn split(self) -> (SplitDir, bool) {
        match self {
            Edge::Left => (SplitDir::Row, false),
            Edge::Right => (SplitDir::Row, true),
            Edge::Top => (SplitDir::Col, false),
            Edge::Bottom => (SplitDir::Col, true),
        }
    }
}

/// The tree after dropping `src` on `target`'s `edge`: `src` leaves its place and splits the
/// target. `None` when nothing would change.
pub fn split_drop(tree: &SplitNode, src: &str, target: &str, edge: Edge) -> Option<SplitNode> {
    if src == target || !tree.contains(target) {
        return None;
    }
    let rest = tree.without(src)?;
    let (dir, after) = edge.split();
    Some(rest.split_leaf(target, src, dir, after))
}

/// What dropping a dragged pane header does.
#[derive(Debug, Clone, PartialEq)]
pub enum PaneDrop {
    /// Trade places with this pane.
    Swap(SessionId),
    /// Free mode: split this pane, the dragged one taking this edge.
    Split(SessionId, Edge),
}

/// Where a header dragged to `p` lands: on another pane, a swap; in Free, a split when near one of
/// its edges (the middle still swaps). With the pane's rect, for the highlight.
pub fn pane_drop(mode: LayoutMode, planned: &[(SessionId, Rect, PaneOpts)], src: &str, p: egui::Pos2) -> Option<(PaneDrop, Rect)> {
    let (tid, r, _) = planned.iter().find(|(id, r, o)| id != src && !o.maximized && r.contains(p))?;
    let edge = if mode == LayoutMode::Free { Edge::at(*r, p) } else { None };
    Some(match edge {
        Some(e) => (PaneDrop::Split(tid.clone(), e), *r),
        None => (PaneDrop::Swap(tid.clone()), *r),
    })
}

/// The tool a pane swap is: in Free, the two leaves trade places in the drawn tree (`tree`);
/// elsewhere the two sessions trade places in the session list, which is the pane order.
pub fn swap_action(mode: LayoutMode, layout: &Layout, tree: Option<&SplitNode>, scope: &Scope, a: &str, b: &str) -> Action {
    match tree.filter(|_| mode == LayoutMode::Free) {
        Some(t) => {
            let mut free = layout.free();
            free.tree = Some(t.swapped(a, b));
            Action::Tool("layout_set", json!({"group": scope.key(), "free": free.to_value()}))
        }
        None => Action::Tool("session_swap", json!({"session_id": a, "with": b})),
    }
}

/// The swap with the pane next to `id` in `dir`, by where the panes were drawn last frame
/// (`pane_rects`, as Ctrl+Alt+Arrow moves the focus). `None` when no pane lies that way.
pub fn move_action(app: &CsmApp, id: &str, dir: crate::focus::Dir) -> Option<Action> {
    let from = app.ui.pane_rects.iter().find(|(p, _)| p == id).map(|(_, r)| *r)?;
    let others: Vec<&(SessionId, Rect)> = app.ui.pane_rects.iter().filter(|(p, _)| p != id).collect();
    let rects: Vec<Rect> = others.iter().map(|(_, r)| *r).collect();
    let (other, _) = crate::focus::neighbour(from, &rects, dir).and_then(|i| others.get(i).copied())?;
    let scope = app.model.pane_scope();
    let layout = app.model.layout(&scope);
    Some(swap_action(layout.mode, &layout, app.ui.pane_tree.as_ref(), &scope, id, other))
}

/// While a sidebar row is dragged over a tiled layout (Side by side, Grid): the pane under the
/// pointer lights up, and on release the session shows there. One the panes already show trades
/// places with it, as a dragged header does; a hidden one takes the pane and the focus.
fn row_drop(ui: &Ui, app: &CsmApp, layout: &Layout, planned: &[(SessionId, Rect, PaneOpts)], scope: &Scope, actions: &mut Vec<Action>) {
    let Some(src) = app.ui.drags.row.as_deref().filter(|_| tile_cap(layout).is_some()) else { return };
    let Some(p) = ui.ctx().pointer_latest_pos() else { return };
    // The sidebar of a narrow window lies over the panes: a drop on it is the sidebar's.
    if ui.ctx().layer_id_at(p).is_some_and(|l| l.order == egui::Order::Foreground) {
        return;
    }
    let model = &app.model;
    let here = model.scope_sessions(scope).iter().any(|s| s.id == src && s.status.is_live()) && !layout.torn.iter().any(|t| t == src);
    // A dragged selection goes to a group, not to one pane.
    let order: Vec<&str> = model.sessions.iter().map(|s| s.id.as_str()).collect();
    if !here || app.ui.selection.targets(src, &order).len() > 1 {
        return;
    }
    let Some((PaneDrop::Swap(target), r)) = pane_drop(layout.mode, planned, src, p) else { return };
    let shown = planned.iter().any(|(id, _, _)| id == src);
    let name = model.session(&target).map_or("", |s| s.name.as_str());
    drop_highlight(ui, r, &if shown { tf("menu.swap_with", &[name]) } else { tf("menu.show_here_instead", &[name]) });
    if !ui.input(|i| i.pointer.any_released()) {
        return;
    }
    if shown {
        actions.push(swap_action(layout.mode, layout, None, scope, src, &target));
    } else if let Some(slot) = planned.iter().position(|(id, _, _)| *id == target) {
        ui.ctx().data_mut(|d| d.get_temp_mut_or_default::<Tiles>(tiles_id(scope)).aim = Some((src.to_owned(), slot)));
        actions.push(Action::Tool("session_focus", json!({"session_id": src})));
    }
}

/// A label in the middle of a drop target.
fn drop_chip(ui: &Ui, at: egui::Pos2, label: &str) {
    let t = Tokens::get(ui.ctx());
    let lw = widgets::text_width(ui, label, theme::medium(text::CAPTION)) + space::LG;
    let lr = Rect::from_center_size(at, vec2(lw, size::CHIP));
    ui.painter().rect_filled(lr, CornerRadius::same(radius::pill()), t.blue);
    ui.painter().text(lr.center(), Align2::CENTER_CENTER, label, theme::medium(text::CAPTION), t.on_accent);
}

/// A whole pane lit up as the drop target, with what the drop does.
fn drop_highlight(ui: &Ui, pane: Rect, label: &str) {
    let t = Tokens::get(ui.ctx());
    let z = pane.shrink(space::XS);
    ui.painter().rect_filled(z, CornerRadius::same(radius::md()), Tokens::tint(t.blue, alpha::DROP * 2.0));
    ui.painter().rect_stroke(z, CornerRadius::same(radius::md()), Stroke::new(size::RING, t.blue), StrokeKind::Inside);
    drop_chip(ui, pane.center(), label);
}

/// While a pane header is dragged: the pane under the pointer lights up as the drop (a swap, or
/// in Free a split on its edge), and the release makes it.
fn pane_drag(ui: &mut Ui, app: &mut CsmApp, layout: &Layout, planned: &[(SessionId, Rect, PaneOpts)], scope: &Scope, actions: &mut Vec<Action>) {
    let Some(src) = app.ui.drags.pane.clone() else { return };
    let Some(p) = ui.ctx().pointer_latest_pos() else { return };
    let t = Tokens::get(ui.ctx());
    ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    let painter = ui.painter().clone();
    let drop = pane_drop(layout.mode, planned, &src, p);
    match &drop {
        Some((PaneDrop::Split(_, lit), r)) => {
            // Every edge of the pane under the pointer is a zone; the one it would take is lit.
            for e in [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom] {
                let z = e.zone(*r).shrink(space::XS);
                if e == *lit {
                    painter.rect_filled(z, CornerRadius::same(radius::md()), Tokens::tint(t.blue, alpha::DROP * 2.0));
                    painter.rect_stroke(z, CornerRadius::same(radius::md()), Stroke::new(size::RING, t.blue), StrokeKind::Inside);
                } else {
                    painter.rect_stroke(
                        z,
                        CornerRadius::same(radius::md()),
                        Stroke::new(size::HAIRLINE, Tokens::tint(t.blue, alpha::ASLEEP)),
                        StrokeKind::Inside,
                    );
                }
            }
            drop_chip(ui, lit.zone(*r).center(), "Split here");
        }
        Some((PaneDrop::Swap(tid), r)) => {
            // The whole pane lights up: the two trade places on release.
            let name = app.model.session(tid).map_or_else(String::new, |s| s.name.clone());
            drop_highlight(ui, *r, &format!("Swap with {name}"));
        }
        None => {}
    }
    // The dragged pane's name follows the pointer.
    if let Some(s) = app.model.session(&src) {
        let w = widgets::text_width(ui, &s.name, theme::medium(text::BODY)) + space::LG + size::STRIPE;
        let gr = Rect::from_min_size(p + vec2(space::MD, space::XS), vec2(w, size::CONTROL_SM));
        painter.rect(gr, CornerRadius::same(radius::md()), t.pop, Stroke::new(size::HAIRLINE, t.surface1), StrokeKind::Inside);
        painter.rect_filled(
            Rect::from_min_size(gr.min + vec2(space::SM, space::SM - space::XXS), vec2(size::STRIPE, gr.height() - space::LG + space::XS)),
            CornerRadius::same(radius::sm() / 2),
            t.accent(s.accent),
        );
        painter.text(
            pos2(gr.min.x + space::SM + size::STRIPE + space::SM, gr.center().y),
            Align2::LEFT_CENTER,
            &s.name,
            theme::medium(text::BODY),
            t.fg,
        );
    }
    if ui.input(|i| i.pointer.any_released()) {
        app.ui.drags.pane = None;
        match drop {
            Some((PaneDrop::Swap(tid), _)) => actions.push(swap_action(layout.mode, layout, layout.tree.as_ref(), scope, &src, &tid)),
            Some((PaneDrop::Split(tid, e), _)) => {
                if let Some(next) = layout.tree.as_ref().and_then(|tree| split_drop(tree, &src, &tid, e)) {
                    let mut free = layout.free();
                    free.tree = Some(next);
                    actions.push(Action::Tool("layout_set", json!({"group": scope.key(), "free": free.to_value()})));
                }
            }
            None => {}
        }
    }
}

/// Everything a torn-off window needs, refreshed by the main frame. Shared with the deferred
/// viewport callbacks (which must be `Send + Sync + 'static`).
#[derive(Default)]
pub struct TornState {
    pub model: Arc<UiModel>,
    pub sources: HashMap<SessionId, Arc<dyn TerminalSource>>,
    /// Where each torn-off window is (restore once, save as it moves), by window key.
    pub trackers: HashMap<String, WindowTracker>,
    pub monitors: Monitors,
}

/// Restores a torn-off window's bounds on its first frame and saves them as it moves; a window
/// about to close or dock saves at once. Only for a real OS window: embedded in the main window
/// (the test harness) it has no bounds of its own.
fn track_torn(ui: &Ui, class: ViewportClass, state: &Mutex<TornState>, wkey: &str, saved: Option<WindowSlot>, out: &mut Vec<Action>) {
    if class != ViewportClass::Deferred {
        return;
    }
    let leaving = ui.ctx().input(|i| i.viewport().close_requested()) || out.iter().any(|a| matches!(a, Action::Tool("pane_dock" | "group_dock", _)));
    let mut st = lock(state);
    let monitors = st.monitors.clone();
    let tr = st.trackers.entry(wkey.to_string()).or_insert_with(|| WindowTracker::new(wkey));
    let mut p = tr.step(ui.ctx(), saved, &monitors, Vec2::ZERO);
    if leaving {
        p = p.or_else(|| tr.flush());
    }
    drop(st);
    if let Some(p) = p {
        // Before the dock, so the bounds are kept for the next tear-off.
        out.insert(0, Action::Tool("window_placement_set", p));
    }
}

/// Bounds of torn-off windows still settling, to save now (the app is quitting).
pub fn flush_torn_placements(ctx: &egui::Context) -> Vec<serde_json::Value> {
    let state = torn_state(ctx);
    let mut st = lock(&state);
    st.trackers.values_mut().filter_map(WindowTracker::flush).collect()
}

/// The window a torn-off pane lives in.
pub fn torn_pane_viewport(id: &str) -> ViewportId {
    ViewportId::from_hash_of(("torn-pane", id))
}

/// Torn-off panes and groups as deferred viewports: each renders and presents in its own pass,
/// not inside the main frame (the spike's immediate viewports did, costing a vsync wait each).
pub fn torn_windows(ctx: &egui::Context, app: &mut CsmApp) {
    let model = app.model.clone();
    // Panes torn off from any scope's layout; groups torn off as a whole.
    let mut panes: Vec<(SessionId, String)> = Vec::new();
    for (key, l) in &model.layouts {
        for id in &l.torn {
            if model.session(id).is_some_and(|s| s.status.is_live()) {
                panes.push((id.clone(), key.clone()));
            }
        }
    }
    app.ui.shown_panes.extend(panes.iter().map(|(id, _)| id.clone()));
    let groups: Vec<String> = model.groups.iter().filter(|g| g.torn_off).map(|g| g.id.clone()).collect();
    // A torn-off group's window draws its live sessions (panes or Board cards) in its own pass.
    for g in &groups {
        let scope = Scope::Group(g.clone());
        app.ui.watched_screens.extend(model.scope_sessions(&scope).into_iter().filter(|s| s.status.is_live()).map(|s| s.id.clone()));
    }
    let state = torn_state(ctx);
    {
        // A window that closed forgets its tracker, so tearing it off again restores its bounds.
        let shown: Vec<String> = panes.iter().map(|(id, _)| pane_window_key(id)).chain(groups.iter().map(|g| group_window_key(g))).collect();
        let mut st = lock(&state);
        st.trackers.retain(|k, _| shown.contains(k));
        if panes.is_empty() && groups.is_empty() {
            return;
        }
        st.model = model.clone();
        st.sources = model.sessions.iter().filter_map(|s| app.backend.terminal(&s.id).map(|t| (s.id.clone(), t))).collect();
        st.monitors = app.monitors.clone();
    }
    for (id, key) in panes {
        let name = model.session(&id).map_or_else(String::new, |s| s.name.clone());
        let vid = torn_pane_viewport(&id);
        let builder = ViewportBuilder::default().with_title(format!("{name} · CodeShellManager")).with_inner_size(size::TEAR_OFF);
        let (host, actions, state) = (app.host.clone(), app.remote_actions.clone(), state.clone());
        ctx.show_viewport_deferred(vid, builder, move |ui, class| {
            let st = lock(&state);
            let model = st.model.clone();
            let src = st.sources.get(&id).cloned();
            drop(st);
            let mut out = Vec::new();
            let t = Tokens::get(ui.ctx());
            let rect = ui.max_rect();
            ui.painter().rect_filled(rect, 0.0, t.crust);
            if let Some(s) = model.session(&id) {
                let o = PaneOpts { torn: true, active: true, ..PaneOpts::default() };
                pane(ui, &mut lock(&host), &model, s, src.as_deref(), rect.shrink(space::PANE_GAP), o, &Scope::from_key(&key), &mut out);
            }
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                out.push(Action::Tool("pane_dock", json!({"session_id": id, "group": key})));
            }
            let wkey = pane_window_key(&id);
            track_torn(ui, class, &state, &wkey, model.windows.get(&wkey).copied(), &mut out);
            if !out.is_empty() {
                lock(&actions).extend(out);
                ui.ctx().request_repaint_of(ViewportId::ROOT);
            }
        });
    }
    for gid in groups {
        let name = model.group(&gid).map_or_else(String::new, |g| g.name.clone());
        let vid = ViewportId::from_hash_of(("torn-group", gid.clone()));
        let builder = ViewportBuilder::default().with_title(format!("{name} · CodeShellManager")).with_inner_size(size::TEAR_OFF);
        let (host, actions, state) = (app.host.clone(), app.remote_actions.clone(), state.clone());
        ctx.show_viewport_deferred(vid, builder, move |ui, class| {
            let st = lock(&state);
            let model = st.model.clone();
            let sources = st.sources.clone();
            drop(st);
            let mut out = Vec::new();
            group_window(ui, &mut lock(&host), &model, &sources, &gid, &mut out);
            if ui.ctx().input(|i| i.viewport().close_requested()) {
                out.push(Action::Tool("group_dock", json!({"group_id": gid})));
            }
            let wkey = group_window_key(&gid);
            track_torn(ui, class, &state, &wkey, model.windows.get(&wkey).copied(), &mut out);
            if !out.is_empty() {
                lock(&actions).extend(out);
                ui.ctx().request_repaint_of(ViewportId::ROOT);
            }
        });
    }
}

fn torn_state(ctx: &egui::Context) -> Arc<Mutex<TornState>> {
    ctx.data_mut(|d| d.get_temp_mut_or_insert_with(Id::new("csm-torn-state"), || Arc::new(Mutex::new(TornState::default()))).clone())
}

/// A group in its own window: a bar with Dock back, and its live sessions side by side.
fn group_window(
    ui: &mut Ui,
    host: &mut PaneHost,
    model: &UiModel,
    sources: &HashMap<SessionId, Arc<dyn TerminalSource>>,
    gid: &str,
    out: &mut Vec<Action>,
) {
    let t = Tokens::get(ui.ctx());
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, t.bg);
    let bar = Rect::from_min_size(rect.min, vec2(rect.width(), size::GROUP_BAR));
    ui.painter().hline(bar.x_range(), bar.max.y, Stroke::new(size::HAIRLINE, t.surface0));
    let scope = Scope::Group(gid.to_string());
    let live: Vec<&SessionView> = model.scope_sessions(&scope).into_iter().filter(|s| s.status.is_live()).collect();
    let nr =
        ui.painter().text(pos2(bar.min.x + space::MD, bar.center().y), Align2::LEFT_CENTER, model.scope_name(&scope), semibold(text::EMPH), t.fg);
    ui.painter().text(
        pos2(nr.max.x + space::MD, bar.center().y),
        Align2::LEFT_CENTER,
        format!("{} live · own window, own layout", live.len()),
        theme::regular(text::CAPTION),
        t.muted,
    );
    let bw =
        widgets::text_width(ui, tr("menu.dock_back"), theme::medium(text::BODY)) + icon::LG + space::ROW_X * 2.0 + space::XS + space::XXS;
    let br = Rect::from_min_size(pos2(bar.max.x - space::SM - bw, bar.center().y - size::CONTROL / 2.0), vec2(bw, size::CONTROL));
    if ui
        .scope_builder(UiBuilder::new().max_rect(br), |ui| {
            widgets::button(ui, ButtonKind::Ghost, Some("dock"), tr("menu.dock_back"), None)
        })
        .inner
        .clicked()
    {
        out.push(Action::Tool("group_dock", json!({"group_id": gid})));
    }
    let area = Rect::from_min_max(pos2(rect.min.x, bar.max.y), rect.max);
    ui.painter().rect_filled(area, 0.0, t.crust);
    let inner = area.shrink(space::PANE_GAP);
    // A group whose layout is the Board takes its Board along.
    if model.layout(&scope).mode == LayoutMode::Board {
        let ctx = ui.ctx().clone();
        let last = |id: &str| sources.get(id).and_then(|src| super::board::screen_line(&ctx, id, src.as_ref()));
        super::board::show(ui, inner, model, &scope, &last, out);
        return;
    }
    let (cols, rows, _) = side_tiling(live.len());
    for (s, r) in live.iter().zip(grid_cells(inner, cols, rows, space::PANE_GAP)) {
        let o = PaneOpts { torn: true, active: model.active.as_deref() == Some(s.id.as_str()), ..PaneOpts::default() };
        pane(ui, host, model, s, sources.get(&s.id).map(|a| a.as_ref()), r, o, &scope, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_ssh_session_waiting_to_start_says_it_connects_not_which_command() {
        let local = SessionView { name: "repo".into(), command: "claude".into(), kind: Kind::Local, ..SessionView::default() };
        assert_eq!(starting_line(&local), "Starting claude in repo…");
        let ssh = SessionView { kind: Kind::Ssh, folder: "me@agent-1:/srv".into(), ..local.clone() };
        assert_eq!(starting_line(&ssh), "Connecting to me@agent-1:/srv…");
        let bare = SessionView { folder: String::new(), ..ssh };
        assert_eq!(starting_line(&bare), "Connecting to repo…");
    }

    #[test]
    fn a_session_waiting_for_its_launch_slot_counts_down() {
        let s = SessionView { name: "repo".into(), command: "claude".into(), starts_at_ms: Some(20_000), ..SessionView::default() };
        assert_eq!(starting_line_at(&s, 8_000), "claude in repo starts in 12 s (Claude sessions start one at a time)");
        // Part of a second left reads as 1 s, never 0 s.
        assert_eq!(starting_line_at(&s, 19_999), "claude in repo starts in 1 s (Claude sessions start one at a time)");
        // Its slot came: it is starting now.
        assert_eq!(starting_line_at(&s, 20_000), "Starting claude in repo…");
        assert_eq!(s.starts_in_s(8_001), Some(12));
        assert_eq!(s.starts_in_s(20_001), None);
        assert!(s.is_waiting_to_start());
        assert!(s.status_text().starts_with("Starting"));
    }

    #[test]
    fn side_tiling_follows_the_mock() {
        assert_eq!(side_tiling(1), (1, 1, false));
        assert_eq!(side_tiling(3), (2, 2, true));
        assert_eq!(side_tiling(5), (3, 2, true));
        assert_eq!(side_tiling(9), (3, 3, false));
    }

    #[test]
    fn side_by_side_shows_the_top_of_the_list_in_list_order() {
        let mut model = crate::demo::demo_model(10_000_000_000, crate::theme::ThemeKind::default());
        let scope = Scope::All;
        let area = Rect::from_min_size(pos2(0.0, 0.0), vec2(1600.0, 900.0));
        let live: Vec<SessionId> = model.scope_sessions(&scope).iter().filter(|s| s.status.is_live()).map(|s| s.id.clone()).collect();
        assert!(live.len() > SIDE_MAX, "the demo has more live sessions than the cap");
        let ids = |m: &UiModel, l: &Layout| plan(m, &scope, l, area, None).into_iter().map(|(id, _, _)| id).collect::<Vec<_>>();
        let side = Layout { mode: LayoutMode::Side, ..Layout::default() };
        model.active = Some(live[1].clone());
        assert_eq!(ids(&model, &side), live[..SIDE_MAX].to_vec());
        // Grid: as many as it has cells, in list order too.
        let grid = Layout { mode: LayoutMode::Grid, grid: crate::model::GridPreset::new(3, 1), ..Layout::default() };
        assert_eq!(ids(&model, &grid), live[..3].to_vec());
    }

    fn ids(v: &[&str]) -> Vec<SessionId> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// One frame of `tiles`, from the state the last one left.
    fn step(prev: &Tiles, live: &[&str], active: &str, cap: usize) -> Tiles {
        tiles(prev, &ids(live), Some(active), cap)
    }

    #[test]
    fn a_hidden_session_takes_the_focused_pane_and_nothing_else_moves() {
        let list = ["a", "b", "c", "d", "e", "f"];
        let first = step(&Tiles::default(), &list, "a", 4);
        assert_eq!(first.shown, ids(&["a", "b", "c", "d"]), "the top of the list, in list order");
        // Clicking a shown one moves nothing.
        let on_c = step(&first, &list, "c", 4);
        assert_eq!(on_c.shown, first.shown);
        // c is focused; clicking e (hidden) puts e in c's pane, and only there.
        let on_e = step(&on_c, &list, "e", 4);
        assert_eq!(on_e.shown, ids(&["a", "b", "e", "d"]));
        // Then f replaces e, the pane focused now.
        assert_eq!(step(&on_e, &list, "f", 4).shown, ids(&["a", "b", "f", "d"]));
        // Nothing is shuffled by itself: the same frame again is the same panes.
        assert_eq!(step(&on_e, &list, "e", 4).shown, on_e.shown);
    }

    #[test]
    fn the_pane_focused_last_is_remembered_when_nothing_shown_has_the_focus() {
        let list = ["a", "b", "c", "d", "e", "f"];
        let on_b = step(&step(&Tiles::default(), &list, "a", 4), &list, "b", 4);
        // Another group's session has the focus, then f of this one is clicked: b's pane.
        let away = step(&on_b, &list, "elsewhere", 4);
        assert_eq!(away.shown, on_b.shown);
        assert_eq!(step(&away, &list, "f", 4).shown, ids(&["a", "f", "c", "d"]));
        // b goes to sleep, which clears the focus: the next pick still goes to the second pane.
        let slept = tiles(&on_b, &ids(&["a", "c", "d", "e", "f"]), None, 4);
        assert_eq!(slept.shown, ids(&["a", "c", "d", "e"]));
        assert_eq!(step(&slept, &["a", "c", "d", "e", "f"], "f", 4).shown, ids(&["a", "f", "d", "e"]));
        // The remembered pane is gone (a smaller grid): the last one there is.
        let on_d = step(&on_b, &list, "d", 4);
        let small = tiles(&on_d, &ids(&list), None, 2);
        assert_eq!(step(&small, &list, "f", 2).shown, ids(&["a", "f"]));
        // Nothing was focused yet: the last pane.
        assert_eq!(step(&Tiles::default(), &list, "f", 4).shown, ids(&["a", "b", "c", "f"]));
    }

    #[test]
    fn a_dropped_session_takes_the_pane_it_was_dropped_on() {
        let list = ["a", "b", "c", "d", "e", "f"];
        let mut t = step(&Tiles::default(), &list, "d", 4);
        t.aim = Some(("e".into(), 0));
        // It waits for the focus to arrive, then lands there and is done.
        let waiting = step(&t, &list, "d", 4);
        assert_eq!(waiting.shown, t.shown);
        let landed = step(&waiting, &list, "e", 4);
        assert_eq!(landed.shown, ids(&["e", "b", "c", "d"]));
        assert_eq!(landed.aim, None);
        // Another session took the focus instead: the drop is forgotten.
        let other = step(&waiting, &list, "f", 4);
        assert_eq!(other.shown, ids(&["a", "b", "c", "f"]));
        assert_eq!(other.aim, None);
    }

    #[test]
    fn the_panes_follow_the_list_when_it_is_reordered() {
        let first = step(&Tiles::default(), &["a", "b", "c", "d", "e"], "a", 4);
        // Two shown sessions swap in the list: their panes swap.
        let swapped = step(&first, &["c", "b", "a", "d", "e"], "a", 4);
        assert_eq!(swapped.shown, ids(&["c", "b", "a", "d"]));
        // A swap while a hidden session borrows a pane swaps exactly those two panes.
        let borrowed = step(&swapped, &["c", "b", "a", "d", "e"], "e", 4);
        assert_eq!(borrowed.shown, ids(&["c", "b", "e", "d"]));
        let moved = step(&borrowed, &["c", "e", "a", "d", "b"], "e", 4);
        assert_eq!(moved.shown, ids(&["c", "e", "b", "d"]));
        // Any other reorder (a row dragged elsewhere, a sort): the top of the list again.
        let sorted = step(&moved, &["a", "b", "c", "d", "e"], "a", 4);
        assert_eq!(sorted.shown, ids(&["a", "b", "c", "d"]));
    }

    #[test]
    fn a_session_that_goes_leaves_its_pane_to_the_next_in_the_list() {
        let first = step(&Tiles::default(), &["a", "b", "c", "d", "e"], "a", 4);
        // b went asleep: e (next in the list) joins, still in list order.
        assert_eq!(step(&first, &["a", "c", "d", "e"], "a", 4).shown, ids(&["a", "c", "d", "e"]));
        // Fewer live sessions than the cap: all of them, no duplicates; nothing live, nothing shown.
        assert_eq!(step(&first, &["a", "c"], "c", 4).shown, ids(&["a", "c"]));
        assert!(tiles(&first, &[], None, 4).shown.is_empty());
        // A smaller grid keeps the first panes; a session that drops out and is then active
        // takes the focused pane.
        assert_eq!(step(&first, &["a", "b", "c", "d", "e"], "d", 2).shown, ids(&["d", "b"]));
    }

    #[test]
    fn tree_layout_gives_dividers_between_children() {
        let tree = SplitNode::row(&["a".into(), "b".into(), "c".into()]).unwrap();
        let mut leaves = Vec::new();
        let mut divs = Vec::new();
        layout_tree(&tree, Rect::from_min_size(pos2(0.0, 0.0), vec2(306.0, 100.0)), 6.0, &mut Vec::new(), &mut leaves, &mut divs);
        assert_eq!(leaves.len(), 3);
        assert_eq!(divs.len(), 2);
        assert!((leaves[0].1.width() - 98.0).abs() < 0.01);
        assert!((divs[0].rect.min.x - 98.0).abs() < 0.01);
    }

    #[test]
    fn a_header_dropped_on_an_edge_splits_that_pane() {
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(200.0, 100.0));
        assert_eq!(Edge::at(r, pos2(10.0, 50.0)), Some(Edge::Left));
        assert_eq!(Edge::at(r, pos2(190.0, 50.0)), Some(Edge::Right));
        assert_eq!(Edge::at(r, pos2(100.0, 95.0)), Some(Edge::Bottom));
        assert_eq!(Edge::at(r, pos2(100.0, 50.0)), None, "the middle is not a zone");
        assert_eq!(Edge::at(r, pos2(300.0, 50.0)), None);
        let tree = SplitNode::row(&["a".into(), "b".into(), "c".into()]).unwrap();
        // c onto b's bottom: b and c stacked, a beside them.
        let next = split_drop(&tree, "c", "b", Edge::Bottom).unwrap();
        let SplitNode::Split { dir, children, .. } = &next else { panic!() };
        assert_eq!(*dir, SplitDir::Row);
        assert_eq!(children.len(), 2);
        assert_eq!(
            children[1],
            SplitNode::Split { dir: SplitDir::Col, ratios: vec![0.5, 0.5], children: vec![SplitNode::leaf("b"), SplitNode::leaf("c")] }
        );
        assert_eq!(next.sessions(), vec!["a", "b", "c"]);
        assert!(split_drop(&tree, "a", "a", Edge::Left).is_none(), "onto itself changes nothing");
        assert_eq!(split_drop(&tree, "a", "c", Edge::Right).unwrap().sessions(), vec!["b", "c", "a"]);
    }

    #[test]
    fn resize_float_follows_the_pointer_within_the_canvas_and_the_minimum() {
        let canvas = vec2(1000.0, 600.0);
        let min = vec2(240.0, 120.0);
        let start = [100.0, 100.0, 400.0, 300.0];
        let g = |l, r, t, b| Grip { left: l, right: r, top: t, bottom: b };
        // Right edge out, bottom edge in.
        assert_eq!(resize_float(start, g(false, true, false, false), vec2(50.0, 9.0), canvas, min), [100.0, 100.0, 450.0, 300.0]);
        assert_eq!(resize_float(start, g(false, false, false, true), vec2(9.0, -40.0), canvas, min), [100.0, 100.0, 400.0, 260.0]);
        // Left edge: the right edge stays; the minimum holds; the canvas edge holds.
        assert_eq!(resize_float(start, g(true, false, false, false), vec2(-30.0, 0.0), canvas, min), [70.0, 100.0, 430.0, 300.0]);
        assert_eq!(resize_float(start, g(true, false, false, false), vec2(500.0, 0.0), canvas, min), [260.0, 100.0, 240.0, 300.0]);
        assert_eq!(resize_float(start, g(true, false, false, false), vec2(-500.0, 0.0), canvas, min), [0.0, 100.0, 500.0, 300.0]);
        // A corner past both canvas edges.
        assert_eq!(resize_float(start, g(false, true, false, true), vec2(900.0, 900.0), canvas, min), [100.0, 100.0, 900.0, 500.0]);
        assert_eq!(resize_float(start, g(true, false, true, false), vec2(900.0, 900.0), canvas, min), [260.0, 280.0, 240.0, 120.0]);
        // A canvas smaller than the minimum: the pane fits the canvas, never negative.
        let r = resize_float([0.0, 0.0, 100.0, 50.0], g(false, true, false, true), vec2(-500.0, -500.0), vec2(100.0, 50.0), min);
        assert_eq!(r, [0.0, 0.0, 100.0, 50.0]);
    }

    #[test]
    fn resize_bands_straddle_edges_and_the_grip_sits_inside_the_corner() {
        let r = Rect::from_min_size(pos2(100.0, 100.0), vec2(400.0, 300.0));
        let band = |label: &str| Grip::ALL.iter().find(|(_, l)| *l == label).map(|(g, _)| g.band(r)).unwrap();
        assert!(band("Resize left edge").contains(pos2(100.0, 250.0)) && band("Resize left edge").contains(pos2(98.0, 250.0)));
        assert!(!band("Resize top edge").contains(pos2(300.0, 100.0 + size::PANE_HEADER / 2.0)), "the header's controls stay clickable");
        let grip = band("Drag to resize");
        assert!(grip.contains(r.max - Vec2::splat(size::RESIZE_GRIP / 2.0)));
        assert_eq!(Grip::ALL.iter().filter(|(g, _)| g.band(r).contains(r.center())).count(), 0, "the middle is the terminal's");
    }

    #[test]
    fn set_pair_keeps_the_pair_total() {
        let mut tree = SplitNode::row(&["a".into(), "b".into()]).unwrap();
        set_pair(&mut tree, &[], 0, 0.7);
        let SplitNode::Split { ratios, .. } = tree else { panic!() };
        assert!((ratios[0] - 0.7).abs() < 1e-5 && (ratios[1] - 0.3).abs() < 1e-5);
    }
}

/// What a paste the terminal view handed up becomes: a notice when it was cut, and either the
/// paste itself or a question first (several lines into a program that did not ask for bracketed
/// paste would run line after line, as typed commands).
fn paste_actions(session: &SessionId, req: PasteRequest) -> Vec<Action> {
    let mut out = Vec::new();
    if req.truncated {
        out.push(Action::Toast(format!("The clipboard held more than {} MiB; only the first {} MiB is pasted.", PASTE_MAX_BYTES >> 20, PASTE_MAX_BYTES >> 20).into()));
    }
    let paste = Action::PasteText { session: session.clone(), text: req.text.clone() };
    if !req.confirm {
        out.push(paste);
        return out;
    }
    let trimmed = req.text.trim_end_matches(['\r', '\n']);
    let lines = trimmed.split(['\r', '\n']).count();
    let first: String = trimmed.split(['\r', '\n']).next().unwrap_or_default().chars().take(80).collect();
    out.push(Action::Confirm(ConfirmState {
        safe_default: false,
        title: format!("Paste {lines} lines?"),
        body: format!(
            "This program did not ask for bracketed paste, so every line is entered as soon as it is pasted. A shell runs each one.\n\nStarts with: {first}"
        ),
        yes_label: "Paste".into(),
        no_label: "Cancel".into(),
        yes: Box::new(paste),
        also: None,
    }));
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod paste_tests {
    use super::*;

    #[test]
    fn several_lines_without_bracketed_paste_ask_first() {
        let acts = paste_actions(&"s1".to_owned(), PasteRequest { text: "echo a\necho b\n".into(), confirm: true, truncated: false });
        assert_eq!(acts.len(), 1);
        let Action::Confirm(c) = &acts[0] else { panic!("not a confirm: {acts:?}") };
        assert!(c.title.contains('2'), "{}", c.title);
        assert_eq!(*c.yes, Action::PasteText { session: "s1".into(), text: "echo a\necho b\n".into() });
    }

    #[test]
    fn a_cut_paste_says_so_and_a_plain_one_just_pastes() {
        let acts = paste_actions(&"s1".to_owned(), PasteRequest { text: "x".into(), confirm: false, truncated: true });
        assert!(matches!(acts[0], Action::Toast(_)));
        assert!(matches!(acts[1], Action::PasteText { .. }));
    }
}
