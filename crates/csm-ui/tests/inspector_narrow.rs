//! The inspector at its narrowest, with long branch, upstream, path and command names: every
//! tab keeps every widget inside the panel (names cut, prose and button rows wrapped).
//! `CSM_SCREENS_OUT=<dir>` also renders each case there, to look at.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use csm_ui::demo::DemoBackend;
use csm_ui::git_model::{BranchRow, GitChange, GitFailure};
use csm_ui::model::{InspectorTab, Kind, PortForwardRow};
use csm_ui::theme::{ThemeKind, size};
use egui_kittest::kittest::{NodeT, Queryable};

const BRANCH: &str = "ap-pension-cms13-tilbud-2026-with-a-very-long-feature-branch-name";
const UPSTREAM: &str = "origin/ap-pension-cms13-tilbud-2026-with-a-very-long-feature-branch-name";
const FOLDER: &str = r"C:\GitHub\customers\ap-pension\presentations\ap-pension-cms13-tilbud-2026\website";
const FILE: &str = "2026/ap-pension-cms13-tilbud/ap-pension-cms13-tilbud-2026-slides-final-final.pptx";

/// The demo, its active session (`web`) given long names everywhere a tab shows one.
fn long_names(b: &mut DemoBackend, tab: InspectorTab, ssh: bool) {
    let m = b.model_mut();
    m.inspector = Some(tab);
    // Dragged far too narrow: the inspector keeps its minimum.
    m.inspector_width = Some(1.0);
    let s = m.sessions.iter_mut().find(|s| s.id == "web").unwrap();
    s.name = "presentations-for-the-ap-pension-cms13-tilbud".into();
    s.branch = Some(BRANCH.into());
    s.upstream = Some(UPSTREAM.into());
    s.git_summary = Some(format!("{BRANCH} → {UPSTREAM} · ↑2 · 3 changed"));
    s.folder = FOLDER.into();
    s.command = "claude --dangerously-skip-permissions --model claude-opus-with-a-long-name --continue".into();
    if ssh {
        s.kind = Kind::Ssh;
        m.port_forwards.push(PortForwardRow {
            session_id: "web".into(),
            destination: "deploy-user@build-server-with-a-long-host-name.example.internal".into(),
            remote_port: 5173,
            local_port: 49_152,
            url: "http://127.0.0.1:49152/".into(),
        });
    }
    for r in &mut s.runs {
        r.label = format!("{} with a label far too long for the row", r.label);
        r.command_line = format!("npm run {} -- --filter @ap-pension/cms13-tilbud-2026-website --verbose --watch", r.label);
        r.detail = format!("{} · exit 0 after a long while", r.detail);
    }
    let g = m.git.entry("web".into()).or_default();
    g.changes.insert(0, GitChange { code: "??".into(), path: FILE.into() });
    g.branches = Some(vec![
        BranchRow { name: BRANCH.into(), current: true, elsewhere: None },
        BranchRow { name: format!("{BRANCH}-second"), current: false, elsewhere: None },
    ]);
    g.failure =
        Some(GitFailure { seq: 1, tool: "git_pull".into(), text: format!("fatal: Not possible to fast-forward, aborting. ({FOLDER}\\{FILE})") });
    if let Some(wts) = &mut g.worktrees {
        for w in wts.iter_mut() {
            w.label = format!("{}  ⎇ {BRANCH} ● ↑1 ↓2", w.name);
            w.path = format!(r"{FOLDER}\{}", w.name);
        }
    }
    // The Docs tab's paths: every listed doc moved deep under the repository.
    let deep = "docs/customers/ap-pension/cms13-tilbud-2026/";
    if let Some(list) = m.docs.lists.get_mut("web") {
        for e in &mut list.entries {
            let old = e.rel.clone();
            e.rel = format!("{deep}{old}");
            e.path = format!("{FOLDER}\\{}", e.rel);
            if let Some(v) = m.docs.texts.remove(&("web".to_string(), old)) {
                m.docs.texts.insert(("web".to_string(), e.rel.clone()), v);
            }
        }
        list.default = list.default.take().map(|d| format!("{deep}{d}"));
    }
}

fn shots_dir() -> Option<std::path::PathBuf> {
    let d = std::path::PathBuf::from(std::env::var_os("CSM_SCREENS_OUT")?);
    std::fs::create_dir_all(&d).unwrap();
    Some(d)
}

/// Shows `tab` at the minimum width (`then` may open more of it) and checks every widget of the
/// inspector ends inside the panel.
fn check(name: &str, tab: InspectorTab, ssh: bool, then: impl FnOnce(&mut egui_kittest::Harness<'static, csm_ui::CsmApp>)) {
    let mut b = backend(ThemeKind::Mocha);
    long_names(&mut b, tab, ssh);
    b.publish();
    let shots = shots_dir();
    let mut h = if shots.is_some() { harness_wgpu(app_with(b), 1.0) } else { harness(app_with(b)) };
    settle(&mut h);
    then(&mut h);
    settle(&mut h);

    let edge = h.get_by_label("Inspector edge").rect().center().x;
    let right = edge + size::INSPECTOR_MIN;
    let window = h.ctx.content_rect().max.x;
    assert!((right - window).abs() <= 1.0, "{name}: the inspector is {} wide, not its minimum {}", window - edge, size::INSPECTOR_MIN);

    let mut seen = 0;
    let mut over = Vec::new();
    for n in h.root().children_recursive() {
        // Bounds in physical pixels; both harnesses draw at one pixel per point.
        let Some(b) = n.accesskit_node().bounding_box() else { continue };
        // A text field's runs scroll inside it (the field itself is checked).
        if n.accesskit_node().role() == egui::accesskit::Role::TextRun {
            continue;
        }
        let r = egui::Rect::from_min_max(egui::pos2(b.x0 as f32, b.y0 as f32), egui::pos2(b.x1 as f32, b.y1 as f32));
        // The inspector's own widgets (the panes end at its edge).
        if r.min.x < edge - 1.0 || !r.is_positive() {
            continue;
        }
        seen += 1;
        if r.max.x > right + 0.5 {
            over.push(format!("{:?} {:?} ends at {:.1}", n.accesskit_node().role(), n.accesskit_node().label().unwrap_or_default(), r.max.x));
        }
    }
    assert!(seen > 5, "{name}: only {seen} inspector widgets found");
    assert!(over.is_empty(), "{name}: past the panel's right edge ({right}):\n{}", over.join("\n"));

    if let Some(d) = shots {
        let path = d.join(format!("{name}.png"));
        h.render().expect("render").save(&path).unwrap();
        eprintln!("wrote {}", path.display());
    }
}

#[test]
fn every_inspector_tab_fits_at_the_minimum_width() {
    check("narrow-notes", InspectorTab::Notes, false, |_| {});
    check("narrow-docs", InspectorTab::Docs, false, |_| {});
    check("narrow-runs", InspectorTab::Runs, false, |_| {});
    check("narrow-git", InspectorTab::Git, false, |h| {
        // The branch list and the New worktree input too.
        h.get_by_label("Switch branch ▸").click();
        settle(h);
        h.get_by_label("New worktree…").click();
    });
    check("narrow-session", InspectorTab::Session, false, |_| {});
    check("narrow-session-ssh", InspectorTab::Session, true, |_| {});
    check("narrow-usage", InspectorTab::Usage, false, |_| {});
}

#[test]
fn the_runs_editor_fits_at_the_minimum_width() {
    check("narrow-runs-editor", InspectorTab::Runs, false, |h| {
        h.get_by_label("Edit").click();
    });
}

/// The sidebar's Sessions header with the inbox folded into its badge and 30 sleeping sessions,
/// and group headers with long names (one collapsed): the count never runs under
/// the sort button or the view switch, and every header's widgets stay inside the sidebar.
#[test]
fn the_sidebar_headers_fit_their_row() {
    use csm_ui::model::{GroupMode, Status};
    let mut b = backend(ThemeKind::Mocha);
    {
        let m = b.model_mut();
        m.group_mode = GroupMode::Headers;
        m.inbox_panel.open = false;
        let base = m.sessions.iter().find(|s| s.status.is_live()).cloned().unwrap();
        for i in 0..30 {
            let mut s = base.clone();
            s.id = format!("asleep-{i}");
            s.name = format!("asleep-{i}");
            s.status = Status::Asleep;
            m.sessions.push(s);
        }
        for (i, g) in m.groups.iter_mut().enumerate() {
            g.name = format!("{} with a group name far too long for the sidebar", g.name);
            g.collapsed = i == 1;
        }
    }
    b.publish();
    let shots = shots_dir();
    let mut h = if shots.is_some() { harness_wgpu(app_with(b), 1.0) } else { harness(app_with(b)) };
    settle(&mut h);

    let sort = h.get_by_label("Sort sessions").rect();
    let switch: Vec<egui::Rect> = h.query_all_by_label_contains("Group view: ").map(|n| n.rect()).collect();
    assert_eq!(switch.len(), 3);
    let live = h.state().model.sessions.iter().filter(|s| s.status.is_live()).count();
    let total = h.state().model.sessions.len();
    if let Some(count) = h.query_by_label(&format!("{live} live · {} asleep", total - live)) {
        let c = count.rect();
        assert!(c.min.x >= sort.max.x, "the count {c:?} runs under the sort button {sort:?}");
        assert!(switch.iter().all(|s| c.max.x <= s.min.x), "the count {c:?} runs under the view switch");
    }
    let right = switch.iter().map(|s| s.max.x).fold(0.0, f32::max) + csm_ui::theme::space::XS;
    for n in h.query_all_by_label_contains("Group: ") {
        assert!(n.rect().max.x <= right + 1.0, "{:?} ends past the sidebar", n.accesskit_node().label());
    }
    if let Some(d) = shots {
        let path = d.join("narrow-sidebar.png");
        h.render().expect("render").save(&path).unwrap();
        eprintln!("wrote {}", path.display());
    }
}

#[test]
fn a_cut_name_is_still_whole_for_screen_readers() {
    let mut b = backend(ThemeKind::Mocha);
    long_names(&mut b, InspectorTab::Git, false);
    b.publish();
    let mut h = harness(app_with(b));
    settle(&mut h);
    // Cut on screen, whole in the tree (and in the tooltip).
    assert!(h.query_by_label(BRANCH).is_some());
    assert!(h.query_by_label(UPSTREAM).is_some());
    assert!(h.query_by_label(FILE).is_some());
    assert!(h.query_by_label("No commit, push or merge here: Claude is editing this tree.").is_some());
}
