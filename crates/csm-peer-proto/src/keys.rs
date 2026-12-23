//! The message keys the engine sends with a toast, and the slot values they take.
//!
//! The tables that turn a key into words live in `csm-ui`, one layer up: an engine cannot name
//! them, and `csm-ui` cannot be depended on from here. So the keys themselves live here, next to
//! the wire type that carries them, and both sides use these constants: the engine sends one, and
//! `csm-ui` checks its tables against [`ALL`]. A typo on either side then fails a test instead of
//! showing an English sentence in a Chinese window.
//!
//! Each key takes its `{}` slots in the order listed on the constant. A window that has no row
//! for a key shows the English `text` the producer sent beside it, so adding a key here is safe
//! before the translation exists.

/// `{0}`: the session's name.
pub const COPIED_BY: &str = "toast.copied_by";
/// `{0}`: the session's name.
pub const NEEDS_APPROVAL: &str = "toast.needs_approval";
/// `{0}`: the session's name.
pub const NEEDS_YOU: &str = "toast.needs_you";
/// `{0}`: the session's name.
pub const ERROR_REPORTED: &str = "toast.error_reported";
/// `{0}`: the session's name.
pub const FINISHED: &str = "toast.finished";
/// `{0}`: the session's name, `{1}`: why it could not start.
pub const COULD_NOT_START: &str = "toast.could_not_start";
/// `{0}`: the session's name, `{1}`: why it could not reconnect.
pub const COULD_NOT_RECONNECT: &str = "toast.could_not_reconnect";
/// No slots.
pub const SAVING_WORKS_AGAIN: &str = "toast.saving_works_again";
/// `{0}`: the session's name.
pub const RESTARTED_ONE: &str = "toast.restarted_one";
/// `{0}`: the session's name, `{1}`: how many were not restarted.
pub const RESTARTED_ONE_SKIPPED: &str = "toast.restarted_one_skipped";
/// `{0}`: how many restarted, `{1}`: how many there were.
pub const RESTARTED_MANY: &str = "toast.restarted_many";
/// `{0}`: how many restarted, `{1}`: how many there were, `{2}`: how many were not restarted.
pub const RESTARTED_MANY_SKIPPED: &str = "toast.restarted_many_skipped";
/// No slots.
pub const NOTIFICATIONS_DROPPED: &str = "toast.notifications_dropped";

/// Every key above, so a table can be checked against all of them.
pub const ALL: &[&str] = &[
    COPIED_BY,
    NEEDS_APPROVAL,
    NEEDS_YOU,
    ERROR_REPORTED,
    FINISHED,
    COULD_NOT_START,
    COULD_NOT_RECONNECT,
    SAVING_WORKS_AGAIN,
    RESTARTED_ONE,
    RESTARTED_ONE_SKIPPED,
    RESTARTED_MANY,
    RESTARTED_MANY_SKIPPED,
    NOTIFICATIONS_DROPPED,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_is_listed_once_and_looks_like_a_key() {
        let mut seen = std::collections::BTreeSet::new();
        for k in ALL {
            assert!(seen.insert(*k), "{k} is listed twice");
            assert!(k.starts_with("toast."), "{k} is not in the toast group");
            assert!(k.chars().all(|c| c.is_ascii_lowercase() || c == '.' || c == '_'), "{k} has characters a key does not use");
            assert!(!k.ends_with('.'), "{k} ends with a dot");
        }
    }
}
