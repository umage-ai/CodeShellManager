//! Panes draw inside themselves and inside the panes area: in a narrow Grid a header's controls
//! and status dot never spill into the neighbouring pane or over the sidebar, and in Free a pane
//! partly off the canvas (or squeezed by a divider) is cut at the panes area. Draws the workspace
//! alone into a known rect, under a clip as wide as the window (as `CsmApp::frame` does), and
//! checks every shape it paints.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use csm_ui::model::SessionId;
use csm_ui::screens::panes;
use csm_ui::theme::{ThemeKind, size, space};
use csm_ui::{Action, CsmApp};
use egui::{Rect, UiBuilder, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;

struct Rig {
    app: CsmApp,
    /// Draw only the workspace, into this rect.
    only: Option<Rect>,
}

type H = Harness<'static, Rig>;

/// The work rect: right of a sidebar-sized strip, below nothing.
const WORK: Rect = Rect { min: egui::Pos2 { x: size::SIDEBAR, y: 0.0 }, max: egui::Pos2 { x: 980.0, y: 640.0 } };

fn rig() -> H {
    let app = app_with(backend(ThemeKind::Mocha));
    let mut h = Harness::builder().with_size(vec2(980.0, 640.0)).with_step_dt(1.0 / 60.0).build_ui_state(
        |ui, rig: &mut Rig| match rig.only {
            None => rig.app.frame(ui),
            Some(r) => {
                let mut actions = Vec::new();
                ui.scope_builder(UiBuilder::new().max_rect(r), |ui| panes::workspace(ui, &mut rig.app, &mut actions));
            }
        },
        Rig { app, only: None },
    );
    settle_rig(&mut h);
    h
}

fn settle_rig(h: &mut H) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while std::time::Instant::now() < deadline {
        h.step();
        if !h.state().app.dispatch.busy() {
            h.step();
            h.step();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("the engine did not answer within 15 s");
}

fn run(h: &mut H, action: Action) {
    let ctx = h.ctx.clone();
    h.state_mut().app.run(&ctx, action);
    settle_rig(h);
}

fn live(h: &H) -> Vec<SessionId> {
    let m = &h.state().app.model;
    m.scope_sessions(&m.pane_scope()).into_iter().filter(|s| s.status.is_live()).map(|s| s.id.clone()).collect()
}

/// Draws one frame of the workspace alone in [`WORK`]: what each shape actually covers (its
/// bounds within its clip), and the panes' rects from their headers (a header's hit rect is the
/// header less `space::SM` each side).
fn draw_workspace(h: &mut H) -> (Vec<Rect>, Vec<(String, Rect)>) {
    h.state_mut().only = Some(WORK);
    h.step();
    h.step();
    // The harness wraps the app in a frame whose fill (the first shape) covers what it drew.
    let all = &h.output().shapes;
    assert!(matches!(all.first().map(|c| &c.shape), Some(egui::Shape::Rect(_))), "the harness frame first");
    let shapes: Vec<Rect> = all.iter().skip(1).map(|c| c.shape.visual_bounding_rect().intersect(c.clip_rect)).filter(|r| r.is_positive()).collect();
    assert!(shapes.len() > 20, "the workspace drew: {shapes:?}");
    let heads: Vec<(String, Rect)> = h
        .query_all_by_label_contains("Pane: ")
        .filter_map(|n| n.accesskit_node().label().map(|l| (l.to_string(), n.rect().expand2(vec2(space::SM, 0.0)))))
        .collect();
    h.state_mut().only = None;
    (shapes, heads)
}

fn inside(r: Rect, outer: Rect) -> bool {
    outer.expand(1.0).contains_rect(r)
}

#[test]
fn a_narrow_grid_keeps_every_header_inside_its_own_pane() {
    let mut h = rig();
    h.get_by_label("Group tab: All sessions").click();
    settle_rig(&mut h);
    run(&mut h, Action::Tool("layout_set", json!({"group": "all", "mode": "grid", "preset": "6x1"})));
    let (shapes, heads) = draw_workspace(&mut h);
    assert!(heads.len() >= 4, "a grid of panes: {heads:?}");
    let narrowest = heads.iter().map(|(_, r)| r.width()).fold(f32::MAX, f32::min);
    assert!(narrowest < 130.0, "the panes are narrower than their controls: {narrowest}");
    let top = heads.iter().map(|(_, r)| r.min.y).fold(f32::MAX, f32::min);
    for s in &shapes {
        assert!(inside(*s, WORK), "a shape outside the work area (over the sidebar?): {s:?}");
        if s.min.y >= top {
            // Below the group bar: every shape is within one pane's columns (a header's controls
            // and status dot don't reach into the next pane).
            assert!(heads.iter().any(|(_, r)| s.min.x >= r.min.x - 1.0 && s.max.x <= r.max.x + 1.0), "a shape across panes: {s:?} (panes {heads:?})");
        }
    }
}

#[test]
fn free_panes_off_the_canvas_or_squeezed_are_cut_at_the_panes_area() {
    let mut h = rig();
    h.get_by_label("Group tab: All sessions").click();
    settle_rig(&mut h);
    let ids = live(&h);
    assert!(ids.len() >= 3, "{ids:?}");
    // The first floats partly left of the canvas (over where the sidebar is) and past its
    // bottom right; the rest are docked, the first of them squeezed by its divider.
    let docked = &ids[1..];
    let n = docked.len() as f32;
    let mut ratios = vec![0.04];
    ratios.extend(std::iter::repeat_n(0.96 / (n - 1.0), docked.len() - 1));
    let children: Vec<_> = docked.iter().map(|id| json!({"leaf": {"session": id}})).collect();
    let free = json!({
        "tree": {"split": {"dir": "row", "ratios": ratios, "children": children}},
        "floats": [{"session": ids[0], "rect": [-180.0, 200.0, 900.0, 600.0]}],
        "torn": [],
    });
    run(&mut h, Action::Tool("layout_set", json!({"group": "all", "mode": "free", "free": free})));
    let layout = h.state().app.model.layout(&h.state().app.model.pane_scope());
    assert_eq!(layout.floats.len(), 1, "{layout:?}");
    let (shapes, heads) = draw_workspace(&mut h);
    assert!(heads.len() >= 3, "{heads:?}");
    for s in &shapes {
        assert!(inside(*s, WORK), "a shape outside the work area (over the sidebar?): {s:?}");
    }
    // The squeezed docked pane's header draws within its own column, not into its neighbour.
    let squeezed = h.state().app.model.session(&docked[0]).unwrap().name.clone();
    let (_, sq) = heads.iter().find(|(l, _)| l == &format!("Pane: {squeezed}")).unwrap();
    let float_name = h.state().app.model.session(&ids[0]).unwrap().name.clone();
    let (_, fl) = heads.iter().find(|(l, _)| l == &format!("Pane: {float_name}")).unwrap();
    for s in &shapes {
        // Shapes in the squeezed pane's header band, away from the float above it.
        let band = Rect::from_min_max(pos2(sq.min.x - 1.0, sq.min.y), pos2(sq.max.x + 1.0, sq.max.y));
        if band.intersects(*s) && !s.intersects(fl.expand(2.0)) && s.min.y >= sq.min.y && s.max.y <= sq.max.y + 1.0 {
            assert!(s.min.x >= sq.min.x - 1.0, "a header shape left of its pane: {s:?} in {sq:?}");
        }
    }
}

#[test]
fn a_narrow_header_leaves_maximize_and_minimize_to_the_menu() {
    let icon_w = size::CONTROL_SM + space::XXS;
    assert!(panes::narrow_header(110.0, 4, icon_w));
    assert!(!panes::narrow_header(420.0, 4, icon_w));
    let r = Rect::from_min_size(pos2(100.0, 0.0), vec2(300.0, 200.0));
    let area = Rect::from_min_size(pos2(size::SIDEBAR, 0.0), vec2(600.0, 400.0));
    assert!(area.contains_rect(panes::pane_clip(r, area)));
}

/// Pictures of the cases above in the whole window, for a person to look at: written to
/// `$PANE_CLIP_OUT` when set (GPU), else skipped.
#[test]
fn pictures_of_narrow_and_off_canvas_panes() {
    let Ok(out) = std::env::var("PANE_CLIP_OUT") else { return };
    let mut h = harness_wgpu_sized(app_with(backend(ThemeKind::Mocha)), 1.0, vec2(1100.0, 640.0));
    settle(&mut h);
    h.get_by_label("Group tab: All sessions").click();
    settle(&mut h);
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, Action::Tool("layout_set", json!({"group": "all", "mode": "grid", "preset": "6x1"})));
    settle(&mut h);
    let dir = std::path::PathBuf::from(out);
    std::fs::create_dir_all(&dir).unwrap();
    h.render().unwrap().save(dir.join("narrow-grid.png")).unwrap();
    let m = &h.state().model;
    let ids: Vec<SessionId> = m.scope_sessions(&m.pane_scope()).into_iter().filter(|s| s.status.is_live()).map(|s| s.id.clone()).collect();
    let docked = &ids[1..];
    let mut ratios = vec![0.06];
    ratios.extend(std::iter::repeat_n(0.94 / (docked.len() as f32 - 1.0), docked.len() - 1));
    let children: Vec<_> = docked.iter().map(|id| json!({"leaf": {"session": id}})).collect();
    let free = json!({
        "tree": {"split": {"dir": "row", "ratios": ratios, "children": children}},
        "floats": [{"session": ids[0], "rect": [-180.0, 200.0, 900.0, 600.0]}],
        "torn": [],
    });
    h.state_mut().run(&ctx, Action::Tool("layout_set", json!({"group": "all", "mode": "free", "free": free})));
    settle(&mut h);
    h.render().unwrap().save(dir.join("free-off-canvas.png")).unwrap();
}

/// The Git tab, drawn with icons where it had ▸ and ⎇: written to `$PANE_CLIP_OUT` when set.
#[test]
fn a_picture_of_the_git_tab() {
    let Ok(out) = std::env::var("PANE_CLIP_OUT") else { return };
    let mut h = harness_wgpu(app_with(backend(ThemeKind::Mocha)), 1.0);
    settle(&mut h);
    h.get_all_by_label("Git: feat/brand-facet").next().unwrap().click();
    settle(&mut h);
    let dir = std::path::PathBuf::from(out);
    std::fs::create_dir_all(&dir).unwrap();
    h.render().unwrap().save(dir.join("git-tab.png")).unwrap();
    h.get_by_label("Switch branch").click();
    settle(&mut h);
    h.render().unwrap().save(dir.join("git-tab-switch-open.png")).unwrap();
}
