//! A pane hidden and shown again resumes its stream from where it stopped: no whole attach
//! (screen and history) for the round trip. Alone in its binary: it counts the process's attaches.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use csm_ui::backend::{Backend as UiBackend, ToolPort};

use common::*;

#[test]
fn a_pane_shown_again_resumes_instead_of_attaching() {
    let office = Office::new();
    let (id, pty, handle) = office.session();
    let (mut b, _) = connect(&office, None, "Laptop");
    settle(&mut b, "the connection", |x| live(x) && x.model().sessions.iter().any(|s| s.id == id));

    b.show_terminals(std::slice::from_ref(&id));
    pty.emit(b"first screen\r\n");
    assert_lockstep(&mut b, &office, &handle, &id, "the pane");
    let attached = csm_peer::attaches_sent();
    assert!(attached >= 1);

    // Hidden: output goes on at the office meanwhile.
    b.show_terminals(&[]);
    let _ = b.poll();
    pty.emit(b"while hidden\r\n");
    let threads = csm_peer::stream_threads_started();
    b.show_terminals(std::slice::from_ref(&id));
    assert_lockstep(&mut b, &office, &handle, &id, "the pane shown again");
    assert!(text_of(&screen_of_pane(b.terminal(&id).unwrap().as_ref())).contains("while hidden"));
    wait_for("the new stream", || (csm_peer::stream_threads_started() > threads).then_some(()));
    eprintln!("attaches: {attached} before hiding, {} after showing again", csm_peer::attaches_sent());
    assert_eq!(csm_peer::attaches_sent(), attached, "resumed, not attached again");

    // Hidden and shown once more, with output between: still in step.
    b.show_terminals(&[]);
    let _ = b.poll();
    pty.emit(b"later\r\n");
    b.show_terminals(std::slice::from_ref(&id));
    assert_lockstep(&mut b, &office, &handle, &id, "the pane shown a third time");
}
