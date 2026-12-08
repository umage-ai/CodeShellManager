//! Seeds `ShellSession::remote_control_was_on` from a conversation's transcript, once per session
//! (`ShellSession::remote_control_seeded`): sessions from before the app remembered Remote Control
//! would otherwise all start with it off. What counts as on and off is
//! [`csm_core::remote_control::seed_record`].
//!
//! Runs on the spawn worker, before the launch's argv is built (`lifecycle::SpawnJob::run`), and
//! is bounded: only the last [`MAX_SEED_BYTES`] of the transcript are read, newest first and a
//! chunk at a time, stopping at the first Remote Control record, and it gives up (the session
//! starts without the flag and is not marked decided) once [`SEED_BUDGET`] has passed.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use csm_core::remote_control::{MAX_SEED_LINE, seed_record};
use csm_services::claude_usage::discover;

/// The most bytes read from the end of a transcript. Claude writes its `bridge-session` record
/// over and over while Remote Control is on, so the newest one is near the end.
pub(crate) const MAX_SEED_BYTES: u64 = 4 * 1024 * 1024;
/// How long finding and reading a transcript may take before the launch goes ahead without it.
pub(crate) const SEED_BUDGET: Duration = Duration::from_millis(800);
/// Bytes read per step, from the end backwards.
const CHUNK: u64 = 256 * 1024;

/// Whether Remote Control was on when conversation `cid` (in `folder`) last ran, from its
/// transcript under `roots`. `Some(false)` when there is no transcript or no Remote Control record
/// in its last `max_bytes`; `None` when that could not be decided (an unsafe id, a read error, or
/// `deadline` passed). Blocking: worker threads only.
pub(crate) fn seed(roots: &[PathBuf], cid: &str, folder: &str, max_bytes: u64, deadline: Instant) -> Option<bool> {
    if !discover::is_safe_session_id(cid) {
        return None;
    }
    let Some(path) = discover::find_transcript_near(roots, cid, folder.trim()) else {
        return (Instant::now() < deadline).then_some(false);
    };
    read_seed(&path, max_bytes, deadline)
}

/// [`seed`] for one transcript file.
pub(crate) fn read_seed(path: &Path, max_bytes: u64, deadline: Instant) -> Option<bool> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let floor = len.saturating_sub(max_bytes);
    let mut pos = len;
    // The start of the line that the bytes after `pos` began with (incomplete until a newline
    // before it is read). Dropped once it is longer than any record of interest.
    let mut carry: Vec<u8> = Vec::new();
    while pos > floor {
        if Instant::now() >= deadline {
            return None;
        }
        let start = pos.saturating_sub(CHUNK).max(floor);
        let n = usize::try_from(pos - start).ok()?;
        let mut buf = vec![0u8; n];
        f.seek(SeekFrom::Start(start)).ok()?;
        f.read_exact(&mut buf).ok()?;
        buf.extend_from_slice(&carry);
        pos = start;
        match buf.iter().position(|b| *b == b'\n') {
            Some(first) => {
                let complete = buf.get(first + 1..).unwrap_or_default();
                if let Some(v) = complete.split(|b| *b == b'\n').rev().find_map(line_seed) {
                    return Some(v);
                }
                buf.truncate(first);
                carry = buf;
            }
            None => carry = buf,
        }
        if carry.len() > MAX_SEED_LINE {
            carry.clear();
        }
    }
    // The window's first line is whole only when the window starts the file.
    if floor == 0
        && let Some(v) = line_seed(&carry)
    {
        return Some(v);
    }
    Some(false)
}

fn line_seed(line: &[u8]) -> Option<bool> {
    std::str::from_utf8(line).ok().and_then(seed_record)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use std::io::Write;

    const ON: &str = r#"{"type":"bridge-session","sessionId":"c1","bridgeSessionId":"session_01abc","lastSequenceNum":0}"#;
    const OFF: &str = r#"{"type":"bridge-session","sessionId":"c1","bridgeSessionId":"","lastSequenceNum":0}"#;
    const STATUS: &str =
        r#"{"type":"system","subtype":"bridge_status","content":"/remote-control is active","url":"https://claude.ai/code/session_01abc"}"#;

    fn user(i: usize) -> String {
        format!(r#"{{"type":"user","message":{{"role":"user","content":"line {i}"}},"uuid":"u{i}"}}"#)
    }

    fn transcript(dir: &Path, lines: &[String]) -> PathBuf {
        let p = dir.join("c1.jsonl");
        let mut f = File::create(&p).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        p
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(30)
    }

    #[test]
    fn on_is_on() {
        let d = tempfile::tempdir().unwrap();
        let p = transcript(d.path(), &[user(1), ON.into(), user(2), STATUS.into(), user(3)]);
        assert_eq!(read_seed(&p, MAX_SEED_BYTES, later()), Some(true));
    }

    #[test]
    fn on_then_off_is_off() {
        let d = tempfile::tempdir().unwrap();
        let p = transcript(d.path(), &[user(1), ON.into(), ON.into(), OFF.into(), user(2)]);
        assert_eq!(read_seed(&p, MAX_SEED_BYTES, later()), Some(false));
        // And on again after that: on.
        let p = transcript(d.path(), &[user(1), ON.into(), OFF.into(), ON.into(), user(2)]);
        assert_eq!(read_seed(&p, MAX_SEED_BYTES, later()), Some(true));
    }

    #[test]
    fn none_is_off_and_a_missing_transcript_is_off() {
        let d = tempfile::tempdir().unwrap();
        let p = transcript(d.path(), &[user(1), user(2)]);
        assert_eq!(read_seed(&p, MAX_SEED_BYTES, later()), Some(false));
        let empty = transcript(d.path(), &[]);
        assert_eq!(read_seed(&empty, MAX_SEED_BYTES, later()), Some(false));
        let roots = vec![d.path().to_path_buf()];
        assert_eq!(seed(&roots, "no-such-conversation", "C:\\work", MAX_SEED_BYTES, later()), Some(false));
        assert_eq!(seed(&roots, "../escape", "C:\\work", MAX_SEED_BYTES, later()), None, "an unsafe id is never looked up");
    }

    #[test]
    fn malformed_lines_never_decide_and_never_fail() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("c1.jsonl");
        let mut bytes = Vec::new();
        bytes.extend_from_slice(ON.as_bytes());
        bytes.extend_from_slice(
            b"\n{\"type\":\"bridge-session\",\n\xff\xfe bridge \x00\x1b]8;;\x07\n{\"type\":\"bridge-session\",\"bridgeSessionId\":\n",
        );
        bytes.extend_from_slice(br#"{"type":"system","subtype":"informational","content":"Remote Control disconnected - Claude.ai login expired"}"#);
        bytes.extend_from_slice(b"\n\n\r\n");
        std::fs::write(&p, &bytes).unwrap();
        assert_eq!(read_seed(&p, MAX_SEED_BYTES, later()), Some(true), "the last well-formed record decides");
        std::fs::write(&p, b"\xff\xfe{broken\nbridge").unwrap();
        assert_eq!(read_seed(&p, MAX_SEED_BYTES, later()), Some(false));
    }

    #[test]
    fn a_huge_transcript_is_read_only_at_its_end() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("c1.jsonl");
        let mut f = File::create(&p).unwrap();
        // An "on" at the very start, then more than the cap of other lines (and one line longer
        // than any record), then an "off" near the end: the end decides.
        writeln!(f, "{ON}").unwrap();
        writeln!(f, r#"{{"type":"user","content":"{}"}}"#, "y".repeat(3 * MAX_SEED_LINE)).unwrap();
        let filler = user(0);
        let n = (MAX_SEED_BYTES as usize / filler.len()) + 100;
        for _ in 0..n {
            writeln!(f, "{filler}").unwrap();
        }
        writeln!(f, "{OFF}").unwrap();
        for i in 0..50 {
            writeln!(f, "{}", user(i)).unwrap();
        }
        drop(f);
        assert_eq!(read_seed(&p, MAX_SEED_BYTES, later()), Some(false));
        // The "on" far back, beyond the cap with nothing after it: not seen, so off.
        let mut f = File::create(&p).unwrap();
        writeln!(f, "{ON}").unwrap();
        for _ in 0..n {
            writeln!(f, "{filler}").unwrap();
        }
        drop(f);
        assert_eq!(read_seed(&p, MAX_SEED_BYTES, later()), Some(false));
        // Within the cap it is found (a record across a chunk boundary included).
        assert_eq!(read_seed(&p, u64::MAX, later()), Some(true));
        // Out of time: undecided.
        assert_eq!(read_seed(&p, u64::MAX, Instant::now()), None);
    }

    #[test]
    fn the_transcript_is_found_by_conversation_id() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().join("projects").join("C--work-shop");
        std::fs::create_dir_all(&dir).unwrap();
        transcript(&dir, &[user(1), ON.into()]);
        let roots = vec![d.path().to_path_buf()];
        assert_eq!(seed(&roots, "c1", "C:\\work\\shop", MAX_SEED_BYTES, later()), Some(true));
    }
}
