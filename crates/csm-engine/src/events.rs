//! Events the engine broadcasts. The UI repaints from them; the IPC bridge forwards them to
//! connected clients (an MCP client can watch for "needs you" without polling).

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;
use serde_json::Value;

use csm_peer_proto::WireMessage;

/// Additive: new variants may be added; consumers must ignore ones they don't know.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Event {
    /// A session was created, changed (status, name, branch, group…) or removed.
    SessionChanged {
        session_id: String,
    },
    SessionRemoved {
        session_id: String,
    },
    /// Groups, order, view or layout changed.
    LayoutChanged,
    /// The "Needs you" inbox changed.
    InboxChanged,
    /// The UI should focus this session (raised by `session_focus`, `inbox_next`, …).
    FocusRequested {
        session_id: String,
    },
    /// A short message for a toast ("Started claude in Odulodo.").
    Toast {
        /// The English sentence: what a window shows when it has no row for `msg`'s key.
        message: String,
        /// The same sentence as a table key and its values, so a window can say it in the
        /// language the person chose (`csm_peer_proto::keys`). `None` when the text is data.
        #[serde(skip_serializing_if = "Option::is_none")]
        msg: Option<WireMessage>,
    },
    /// An MCP client wants to run a tool that needs consent; show a card.
    ConsentRequested {
        request: Value,
    },
    ConsentResolved {
        request_id: u64,
    },
    Error {
        /// The error as it was raised (English: it is also what MCP and the CLI return).
        message: String,
        /// A keyed form when the error is the app's own sentence rather than a tool's answer.
        #[serde(skip_serializing_if = "Option::is_none")]
        msg: Option<WireMessage>,
    },
    /// A row of the shutdown board changed: `phase` is `closing`, `clean` (exited by itself in
    /// time) or `forced` (killed: the budget ran out, or it is not a Claude session).
    QuitProgress {
        session_id: String,
        phase: String,
        elapsed_ms: u64,
    },
    /// `app_quit` finished: every process is gone and the state is saved. Call
    /// [`crate::Engine::shutdown`] and exit.
    QuitReady,
    /// The window should come to the front, restored if minimized (`window_show`).
    WindowShowRequested,
    /// Send a sample OS notification now, whatever the notification settings say
    /// (`notification_test`).
    NotificationTestRequested,
    /// A session set the clipboard (OSC 52) and the setting allows it: the UI takes the text
    /// with [`crate::Engine::take_clipboard`]. The text is not in the event (events reach IPC
    /// clients).
    ClipboardOffered {
        session_id: String,
    },
    /// An add-on screen has a new tree, phase or window state (`instance` is its id). The tree is
    /// not in the event (events reach IPC clients): read it with [`crate::Engine::screens`].
    ScreenChanged {
        instance: String,
    },
    /// The UI should show this add-on screen (`screen_open`).
    ScreenFocusRequested {
        instance: String,
    },
    /// `settings_set` saved a setting (from any caller), so a window can follow settings it
    /// applies live (the UI zoom, close to tray) when the CLI or an MCP client changes them.
    SettingChanged {
        key: String,
        value: Value,
    },
    /// The UI should open the New session dialog, with this folder filled in when there is one
    /// (`session_new_dialog`: Explorer's "Open in CodeShellManager"). The dialog only shows; the
    /// person starts the session.
    /// `command`, when given, is filled into the dialog's command row (a screen button's
    /// `session_new_dialog` with `command`); it is not run until the person starts the session.
    NewSessionRequested {
        folder: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        command: Option<String>,
        /// Who filled `command` in when it was not the app (`a csm command`); the dialog says so
        /// and does not start it on a bare Enter at once. `None` from the app itself.
        #[serde(skip_serializing_if = "Option::is_none")]
        filled_by: Option<String>,
    },
}

/// Fan-out to any number of subscribers; a dropped receiver is pruned on the next emit.
#[derive(Clone, Default)]
pub struct Events {
    subs: Arc<Mutex<Vec<Sender<Event>>>>,
}

impl Events {
    pub fn subscribe(&self) -> Receiver<Event> {
        let (tx, rx) = mpsc::channel();
        self.subs.lock().unwrap_or_else(PoisonError::into_inner).push(tx);
        rx
    }

    pub fn emit(&self, event: Event) {
        let mut subs = self.subs.lock().unwrap_or_else(PoisonError::into_inner);
        subs.retain(|s| s.send(event.clone()).is_ok());
    }

    /// A toast whose English text is already made: the reader shows `message` as it is.
    pub fn toast(&self, message: impl Into<String>) {
        self.emit(Event::Toast { message: message.into(), msg: None });
    }

    /// A toast with a key and its slot values (`csm_peer_proto::keys`), beside the English
    /// sentence they make. A window with a table says it in its own language; one without, or an
    /// older window, shows `text`.
    pub fn toast_msg(&self, key: &str, args: &[&str], text: impl Into<String>) {
        let text = text.into();
        let msg = WireMessage::new(key, args, text.clone());
        self.emit(Event::Toast { message: text, msg: Some(msg) });
    }
}
