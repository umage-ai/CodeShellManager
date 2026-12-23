//! Events as they travel: the engine's `Event`, with owned fields. The tag and the field names
//! are the engine's, so the JSON is the same on both sides.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A message for a person, in two shapes at once: a table key with its slot values, and the
/// finished English sentence.
///
/// The key lets the window that draws it use its own language (the tables live in `csm-ui`, one
/// layer up); the text is what an older window, a log or an unknown key falls back to. Producers
/// fill both, so nothing is ever blank. A message that is only data (a tool error, a Git
/// paragraph, a path) has an empty `key` and lives in `text` alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireMessage {
    /// The table key, like `toast.copied_by` (see [`crate::keys`]); empty for data-only text.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key: String,
    /// The slot values, in the order the key's `{}` slots take them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    /// The English sentence: the fallback when the key is unknown or there is no table.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

impl WireMessage {
    /// A keyed message: the key from [`crate::keys`], its slot values left to right, and the
    /// English sentence they make.
    pub fn new(key: impl Into<String>, args: &[&str], text: impl Into<String>) -> Self {
        Self { key: key.into(), args: args.iter().map(|a| (*a).to_owned()).collect(), text: text.into() }
    }

    /// Text with no key: data the window shows as it came (a tool error, a path).
    pub fn text(text: impl Into<String>) -> Self {
        Self { key: String::new(), args: Vec::new(), text: text.into() }
    }
}

/// Additive: new variants may be added; consumers must ignore ones they don't know.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// The UI should focus this session.
    FocusRequested {
        session_id: String,
    },
    /// A short message for a toast.
    Toast {
        /// The English sentence; an older window reads this and shows it as it is.
        message: String,
        /// The same sentence as a key and its values, so a window with a table can say it in its
        /// own language. Absent from producers that only have data to show.
        #[serde(default, skip_serializing_if = "Option::is_none")]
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
        #[serde(default, skip_serializing_if = "Option::is_none")]
        msg: Option<WireMessage>,
    },
    /// A row of the shutdown board changed: `phase` is `closing`, `clean` or `forced`.
    QuitProgress {
        session_id: String,
        phase: String,
        elapsed_ms: u64,
    },
    /// `app_quit` finished: every process is gone and the state is saved.
    QuitReady,
    /// The window should come to the front, restored if minimized.
    WindowShowRequested,
    /// Send a sample OS notification now.
    NotificationTestRequested,
    /// A session set the clipboard (OSC 52). The text is not in the event.
    ClipboardOffered {
        session_id: String,
    },
    /// An add-on screen has a new tree, phase or window state.
    ScreenChanged {
        instance: String,
    },
    /// The UI should show this add-on screen.
    ScreenFocusRequested {
        instance: String,
    },
    /// A setting was saved, from any caller.
    SettingChanged {
        key: String,
        value: Value,
    },
    /// The host's window should open the New session dialog (`session_new_dialog`).
    NewSessionRequested {
        folder: Option<String>,
    },
}
