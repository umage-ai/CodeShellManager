//! The shipped example add-on parses with no problems (docs/addons/examples).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use csm_core::addons::{AddonKind, ProfileStatus, ResumeRule, parse};

#[test]
fn the_generic_agent_example_parses_clean() {
    let text = include_str!("../../../docs/addons/examples/generic-agent/addon.toml");
    let p = parse(text, "generic-agent").unwrap();
    assert!(p.problems.is_empty(), "{:?}", p.problems);
    assert_eq!(p.meta.kind, AddonKind::Pack);
    assert_eq!(p.meta.version.to_string(), "0.1.0");
    let profile = &p.profiles[0];
    assert_eq!(profile.name, "agent");
    assert_eq!(profile.argv, vec!["my-agent"]);
    assert_eq!(profile.args, vec!["--plain"]);
    assert_eq!(profile.resume, ResumeRule::ReRun);
    assert_eq!(profile.status.len(), 4);
    assert_eq!(profile.status[0].status, ProfileStatus::NeedsYouApproval);
    // The rules look at the last line, wherever it is in the screen's last 12 lines.
    let st = |screen: &str| csm_core::addons::match_status(&profile.status, screen);
    assert_eq!(st("Delete foo.txt? (y/n) "), Some(ProfileStatus::NeedsYouApproval));
    assert_eq!(st("working on it\n? Which file should I change"), Some(ProfileStatus::NeedsYouQuestion));
    assert_eq!(st("> fix the build\nthinking..."), Some(ProfileStatus::Working));
    assert_eq!(st("thinking...\ndone: 3 files changed\n> "), Some(ProfileStatus::Idle));
    // The engine trims trailing spaces from each screen line, so the prompt arrives as `>`.
    assert_eq!(st("thinking...\ndone: 3 files changed\n>"), Some(ProfileStatus::Idle));
    assert_eq!(p.run_templates[0].argv, vec!["npm", "test"]);
    assert_eq!(p.run_templates[0].cwd.as_deref(), Some("{folder}"));
    assert_eq!(p.slash[0].command, "/review");
    assert_eq!(p.commands[0].tool, "session_list");
    assert_eq!(p.commands[0].params["include_asleep"], serde_json::Value::Bool(false));
}

// The add-ons that docs/build-an-addon.md builds step by step (docs/addons/examples/tutorial-*).

#[test]
fn the_tutorial_aider_pack_parses_clean_and_its_rules_follow_the_last_line() {
    use csm_core::addons::match_status;
    let text = include_str!("../../../docs/addons/examples/tutorial-aider/addon.toml");
    let p = parse(text, "tutorial-aider").unwrap();
    assert!(p.problems.is_empty(), "{:?}", p.problems);
    assert_eq!(p.meta.kind, AddonKind::Pack);
    let profile = &p.profiles[0];
    assert_eq!((profile.argv.clone(), profile.args.clone()), (vec!["aider".to_owned()], vec!["--no-auto-commits".to_owned()]));
    assert_eq!(profile.resume, ResumeRule::ReRun);
    let st = |screen: &str| match_status(&profile.status, screen);
    assert_eq!(st("Add README.md to the chat? (Y)es/(N)o/(D)on't ask again [Yes]: "), Some(ProfileStatus::NeedsYouApproval));
    assert_eq!(st("Run shell command? (Y)es/(N)o [Yes]:"), Some(ProfileStatus::NeedsYouApproval));
    assert_eq!(st("> make the tests pass\n░█        Waiting for anthropic/claude-sonnet-4"), Some(ProfileStatus::Working));
    assert_eq!(st("Tokens: 4.2k sent, 312 received.\n────────\n> "), Some(ProfileStatus::Idle));
    assert_eq!(st("Tokens: 4.2k sent\narchitect> "), Some(ProfileStatus::Idle));
    // An answered question further up does not count: `$` is the end of the last line.
    assert_eq!(st("Add README.md to the chat? (Y)es/(N)o [Yes]: y\nAdded README.md to the chat\n> "), Some(ProfileStatus::Idle));
    assert_eq!(st("some plain output"), None);
    assert_eq!(p.run_templates[0].argv, vec!["pytest", "-q"]);
    assert_eq!(p.slash.iter().map(|s| s.command.as_str()).collect::<Vec<_>>(), vec!["/undo", "/tokens"]);
    assert_eq!(p.commands[0].tool, "session_new");
    assert_eq!(p.commands[0].params["profile"], "tutorial-aider.aider");
}

#[test]
fn the_tutorial_theme_pack_parses_clean_with_no_contrast_warnings() {
    let text = include_str!("../../../docs/addons/examples/tutorial-theme/addon.toml");
    let p = parse(text, "tutorial-theme").unwrap();
    assert!(p.problems.is_empty(), "{:?}", p.problems);
    let t = &p.themes[0];
    assert_eq!((t.id.as_str(), t.base), ("harbour", csm_core::addons::ThemeBase::Dark));
    assert_eq!(t.colors.len(), 26);
    assert_eq!(t.terminal["cursor"], "#6cb6ff");
    assert_eq!(t.style.corners, csm_core::addons::Corners::Soft);
    assert_eq!(p.commands[0].tool, "theme_set");
}

#[test]
fn the_tutorial_notes_manifest_is_a_process_add_on_with_a_standing_call() {
    let text = include_str!("../../../docs/addons/examples/tutorial-notes/addon.toml");
    let p = parse(text, "tutorial-notes").unwrap();
    assert!(p.problems.is_empty(), "{:?}", p.problems);
    assert_eq!(p.meta.kind, AddonKind::Process);
    let proc = p.process.as_ref().unwrap();
    assert_eq!(proc.argv, vec!["node", "plugin.js"]);
    assert_eq!(proc.effects, vec!["stores_data", "reads_session_content"]);
    assert_eq!(proc.calls, vec!["session_read_screen"]);
}
