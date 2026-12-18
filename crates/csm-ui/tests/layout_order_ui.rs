//! Pane layouts follow one order, the session list's, and nothing rearranges by itself: a pane
//! dragged onto another swaps them, Move left / right (menu and Ctrl+Alt+Shift+Arrow) swaps with
//! the neighbour, a hidden session clicked in the sidebar takes the focused pane only, Grid shows
//! the list order, and Free starts with every session and has dividers that drag. Through the real
//! UI (egui_kittest + AccessKit) on the demo backend, so every gesture is a tool call.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use csm_ui::Action;
use csm_ui::model::LayoutMode;
use csm_ui::theme::ThemeKind;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;

type H = Harness<'static, csm_ui::CsmApp>;

fn h() -> H {
    let mut h = harness(app_with(backend(ThemeKind::Mocha)));
    settle(&mut h);
    h
}

fn run(h: &mut H, action: Action) {
    let ctx = h.ctx.clone();
    h.state_mut().run(&ctx, action);
    settle(h);
}

fn all_tab(h: &mut H) {
    h.get_by_label("Group tab: All sessions").click();
    settle(h);
}

fn calls_since(h: &H, before: usize, id: &str) -> Vec<serde_json::Value> {
    h.state().submitted()[before..].iter().filter(|c| c.id == id).map(|c| c.params.clone()).collect()
}

/// A pane's header rect, by the session's name.
fn header(h: &H, name: &str) -> Rect {
    h.get_by_label(&format!("Pane: {name}")).rect()
}

/// The panes on the canvas, in reading order (top to bottom, then left to right), by name.
fn reading_order(h: &H) -> Vec<String> {
    let mut v: Vec<(Rect, String)> = h
        .query_all_by_label_contains("Pane: ")
        .filter_map(|n| n.accesskit_node().label().and_then(|l| l.strip_prefix("Pane: ").map(|s| (n.rect(), s.to_string()))))
        .collect();
    v.sort_by(|a, b| a.0.min.y.round().total_cmp(&b.0.min.y.round()).then(a.0.min.x.total_cmp(&b.0.min.x)));
    v.into_iter().map(|(_, n)| n).collect()
}

/// The live sessions of the pane scope, by name, in list order.
fn list_order(h: &H) -> Vec<String> {
    let m = &h.state().model;
    m.scope_sessions(&m.pane_scope()).into_iter().filter(|s| s.status.is_live()).map(|s| s.name.clone()).collect()
}

fn name_of(h: &H, id: &str) -> String {
    h.state().model.session(id).map(|s| s.name.clone()).unwrap()
}

fn drag(h: &mut H, from: Pos2, to: Pos2) {
    h.event(Event::PointerMoved(from));
    h.step();
    h.event(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    for i in 1..=8 {
        h.event(Event::PointerMoved(from + (to - from) * (i as f32 / 8.0)));
        h.step();
    }
    h.event(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.step();
    settle(h);
}

/// A point on a pane's header clear of its controls (the name end).
fn grab(h: &H, name: &str) -> Pos2 {
    let r = header(h, name);
    Pos2::new(r.min.x + 14.0, r.center().y)
}

#[test]
fn dragging_a_pane_header_onto_another_pane_swaps_them_everywhere() {
    let mut h = h();
    // Odulodo, Side by side: its four live sessions in list order.
    assert_eq!(h.state().model.layout(&h.state().model.pane_scope()).mode, LayoutMode::Side);
    assert_eq!(reading_order(&h), list_order(&h));
    let (a, b) = ("Odulodo", "Odulodo.Web");
    assert!(header(&h, a).min.x < header(&h, b).min.x, "{a} starts on the left");
    let before = h.state().submitted().len();
    let target = header(&h, b).center() + vec2(0.0, 120.0);
    let from = grab(&h, a);
    drag(&mut h, from, target);
    assert_eq!(calls_since(&h, before, "session_swap"), vec![json!({"session_id": "odulodo", "with": "web"})]);
    assert!(h.state().ui.drags.pane.is_none(), "the drag ended");
    // The panes swapped, and the list with them: one order.
    assert!(header(&h, a).min.x > header(&h, b).min.x, "{a} is on the right now");
    assert_eq!(reading_order(&h), list_order(&h));
    assert_eq!(list_order(&h)[..2], [b.to_string(), a.to_string()]);
    // The sidebar shows the same order.
    assert!(h.get_by_label(&format!("Session: {b}")).rect().min.y < h.get_by_label(&format!("Session: {a}")).rect().min.y);
}

#[test]
fn a_header_dropped_on_itself_or_nowhere_changes_nothing() {
    let mut h = h();
    let order = reading_order(&h);
    let before = h.state().submitted().len();
    let from = grab(&h, "Odulodo");
    drag(&mut h, from, from + vec2(20.0, 0.0));
    assert!(calls_since(&h, before, "session_swap").is_empty());
    assert_eq!(reading_order(&h), order);
}

#[test]
fn move_left_and_right_swap_with_the_neighbour_from_the_menu_and_the_keys() {
    let mut h = h();
    let web = name_of(&h, "web");
    run(&mut h, Action::Tool("session_focus", json!({"session_id": "web"})));
    // Ctrl+Alt+Shift+Left: Odulodo.Web (top right) trades places with Odulodo (top left).
    let before = h.state().submitted().len();
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::ALT | Modifiers::SHIFT, Key::ArrowLeft);
    settle(&mut h);
    assert_eq!(calls_since(&h, before, "session_swap"), vec![json!({"session_id": "web", "with": "odulodo"})]);
    assert_eq!(reading_order(&h)[0], web);
    // Ctrl+Alt+Left (no Shift) still only moves the focus.
    let before = h.state().submitted().len();
    h.key_press_modifiers(Modifiers::CTRL | Modifiers::ALT, Key::ArrowRight);
    settle(&mut h);
    assert!(calls_since(&h, before, "session_swap").is_empty());
    assert_eq!(h.state().model.active.as_deref(), Some("odulodo"));
    // The pane menu offers the ways a pane lies: Odulodo.Web is top left now, so right and down.
    run(&mut h, Action::OpenMenu(csm_ui::app::Menu::Pane { session: "web".into(), at: egui::pos2(900.0, 120.0) }));
    assert!(h.query_by_label("Move right").is_some() && h.query_by_label("Move down").is_some());
    assert!(h.query_by_label("Move left").is_none() && h.query_by_label("Move up").is_none(), "nothing lies that way");
    let before = h.state().submitted().len();
    h.get_by_label("Move right").click();
    settle(&mut h);
    assert_eq!(calls_since(&h, before, "session_swap"), vec![json!({"session_id": "web", "with": "odulodo"})]);
    assert_eq!(reading_order(&h), list_order(&h));
    assert_eq!(reading_order(&h)[1], web, "back on the right");
}

#[test]
fn clicking_a_hidden_session_replaces_only_the_focused_pane() {
    let mut h = h();
    all_tab(&mut h);
    let shown = reading_order(&h);
    assert_eq!(shown.len(), 4, "Side by side shows four");
    assert_eq!(shown, list_order(&h)[..4].to_vec(), "the top of the list, in list order");
    // Focus the second pane, then click a session the panes don't show.
    h.get_by_label(&format!("Pane: {}", shown[1])).click();
    settle(&mut h);
    let rects: Vec<Rect> = shown.iter().map(|n| header(&h, n)).collect();
    let hidden = list_order(&h)[5].clone();
    assert!(!shown.contains(&hidden));
    h.get_by_label(&format!("Session: {hidden}")).click();
    settle(&mut h);
    // It took the focused pane's place; every other pane is exactly where it was.
    assert_eq!(header(&h, &hidden), rects[1]);
    assert!(h.query_by_label(&format!("Pane: {}", shown[1])).is_none());
    for i in [0, 2, 3] {
        assert_eq!(header(&h, &shown[i]), rects[i], "{} stayed put", shown[i]);
    }
    // The list itself is untouched by a click.
    assert_eq!(list_order(&h)[..4].to_vec(), shown);
    // Another hidden one replaces the pane focused now (the one just shown), not another.
    let next = list_order(&h)[6].clone();
    h.get_by_label(&format!("Session: {next}")).click();
    settle(&mut h);
    assert_eq!(header(&h, &next), rects[1]);
    assert_eq!(header(&h, &shown[0]), rects[0]);
}

#[test]
fn grid_shows_the_list_order_and_follows_a_reorder() {
    let mut h = h();
    all_tab(&mut h);
    run(&mut h, Action::Tool("layout_set", json!({"group": "all", "preset": "3x2"})));
    let list = list_order(&h);
    assert_eq!(reading_order(&h), list[..6].to_vec());
    // A reorder anywhere (here the tool a sidebar drag or a pane swap sends) shows in the grid.
    run(&mut h, Action::Tool("session_swap", json!({"session_id": "odulodo", "with": "wt"})));
    let list = list_order(&h);
    assert_eq!(list[0], name_of(&h, "wt"));
    assert_eq!(reading_order(&h), list[..6].to_vec());
    // A header dragged onto another grid pane swaps them too.
    let (a, b) = (list[0].clone(), list[4].clone());
    let before = h.state().submitted().len();
    let target = header(&h, &b).center() + vec2(0.0, 80.0);
    let from = grab(&h, &a);
    drag(&mut h, from, target);
    assert_eq!(calls_since(&h, before, "session_swap").len(), 1);
    let list = list_order(&h);
    assert_eq!((list[0].clone(), list[4].clone()), (b, a));
    assert_eq!(reading_order(&h), list[..6].to_vec());
}

#[test]
fn free_starts_with_every_session_and_its_dividers_resize() {
    let mut h = h();
    all_tab(&mut h);
    h.get_by_label("Layout: Free").click();
    settle(&mut h);
    // Every live session is placed, tiled in list order; dividers both ways.
    let live = list_order(&h);
    assert_eq!(reading_order(&h), live, "all {} sessions, in list order", live.len());
    let dividers: Vec<Rect> = h.get_all_by_label("Pane divider").map(|n| n.rect()).collect();
    assert!(dividers.len() >= 3, "dividers between the panes: {dividers:?}");
    assert!(dividers.iter().any(|r| r.height() > r.width()) && dividers.iter().any(|r| r.width() > r.height()));
    // Dragging the first column divider resizes the panes beside it, and the tree is saved.
    let first = header(&h, &live[0]).width();
    let div = h.get_all_by_label("Pane divider").map(|n| n.rect()).find(|r| r.height() > r.width()).unwrap();
    let before = h.state().submitted().len();
    drag(&mut h, div.center(), div.center() + vec2(90.0, 0.0));
    let saved = calls_since(&h, before, "layout_set");
    assert_eq!(saved.len(), 1);
    assert!(saved[0]["free"]["tree"].is_object());
    assert!(header(&h, &live[0]).width() > first + 40.0, "the pane grew");
    assert_eq!(reading_order(&h).len(), live.len());
}

#[test]
fn a_free_tree_that_lost_its_panes_gets_them_back() {
    let mut h = h();
    all_tab(&mut h);
    // A tree with one pane (what the old rules could leave): the others join it.
    let one = json!({"tree": {"leaf": {"session": "odulodo"}}, "floats": [], "torn": []});
    run(&mut h, Action::Tool("layout_set", json!({"group": "all", "mode": "free", "free": one})));
    let live = list_order(&h);
    let shown = reading_order(&h);
    assert_eq!(shown.len(), live.len(), "every live session is on the canvas: {shown:?}");
    assert!(h.get_all_by_label("Pane divider").count() >= 1);
    // A header dropped in another pane's middle swaps the two in the tree (not the list).
    let (a, b) = (live[0].clone(), live[1].clone());
    let list_before = list_order(&h);
    let before = h.state().submitted().len();
    // The middle of a tall pane (its edges split instead).
    let target = h.get_by_label(&format!("Pane: {b}")).rect().center() + vec2(0.0, 320.0);
    let from = grab(&h, &a);
    drag(&mut h, from, target);
    assert_eq!(calls_since(&h, before, "layout_set").len(), 1);
    assert!(calls_since(&h, before, "session_swap").is_empty());
    assert!(header(&h, &a).min.x > header(&h, &b).min.x, "{:?} {:?}", calls_since(&h, before, "layout_set"), reading_order(&h));
    assert_eq!(list_order(&h), list_before);
}

#[test]
fn dragging_a_sidebar_row_onto_a_pane_shows_it_there() {
    let mut h = h();
    all_tab(&mut h);
    run(&mut h, Action::Tool("layout_set", json!({"group": "all", "preset": "2x2"})));
    let shown = reading_order(&h);
    let list = list_order(&h);
    assert_eq!(shown, list[..4].to_vec());
    // A hidden session onto each pane in turn: it lands there, and nothing else moves.
    let mut want = shown.clone();
    for (slot, hidden) in [(0, list[4].clone()), (2, list[5].clone())] {
        let before = h.state().submitted().len();
        let from = h.get_by_label(&format!("Session: {hidden}")).rect().center();
        let to = header(&h, &want[slot]).center() + vec2(0.0, 80.0);
        drag(&mut h, from, to);
        want[slot] = hidden;
        assert_eq!(reading_order(&h), want);
        assert_eq!(calls_since(&h, before, "session_focus").len(), 1);
        assert!(calls_since(&h, before, "session_swap").is_empty());
        assert!(calls_since(&h, before, "session_move_to_group").is_empty());
    }
    assert_eq!(list_order(&h), list, "the list is untouched");
    // One that is shown already trades places with the pane it is dropped on.
    let before = h.state().submitted().len();
    let from = h.get_by_label(&format!("Session: {}", want[1])).rect().center();
    let to = header(&h, &want[3]).center() + vec2(0.0, 80.0);
    drag(&mut h, from, to);
    want.swap(1, 3);
    assert_eq!(calls_since(&h, before, "session_swap").len(), 1);
    assert_eq!(reading_order(&h), want);
}

#[test]
fn after_the_focused_pane_sleeps_the_next_pick_goes_to_the_same_place() {
    let mut h = h();
    all_tab(&mut h);
    run(&mut h, Action::Tool("layout_set", json!({"group": "all", "preset": "2x2"})));
    let first = reading_order(&h)[0].clone();
    h.get_by_label(&format!("Pane: {first}")).click();
    settle(&mut h);
    let id = h.state().model.sessions.iter().find(|s| s.name == first).unwrap().id.clone();
    run(&mut h, Action::Tool("session_sleep", json!({"session_id": id})));
    let shown = reading_order(&h);
    let hidden = list_order(&h).into_iter().find(|n| !shown.contains(n)).unwrap();
    h.get_by_label(&format!("Session: {hidden}")).click();
    settle(&mut h);
    let now = reading_order(&h);
    assert_eq!(now[0], hidden, "the upper left pane, where the focus was: {now:?}");
    assert_eq!(now[1..], shown[1..]);
}
