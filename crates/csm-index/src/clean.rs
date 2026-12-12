//! Turning raw PTY bytes into searchable lines, and folder keys.
//!
//! Lines are stored on disk and searchable, so well-known secret shapes are redacted first
//! (SEC-73, [`redact_secrets`]): `claude setup-token` prints a long-lived token into a session.
//! The cleaner works on completed lines (a partial line is carried to the next chunk), so a
//! token split across two PTY reads is still seen whole. The live terminal is not touched.

use std::borrow::Cow;

use csm_core::alert_detector::strip_ansi;

/// What a redacted token is replaced with, after its kept prefix.
const REDACTED: &str = "…[redacted]";
/// A private-key block is dropped for at most this many lines after its header.
const MAX_KEY_LINES: u16 = 200;

/// Longest partial line held back waiting for its newline before it is emitted anyway.
const MAX_CARRY: usize = 16 * 1024;
/// Longest line stored; the rest is cut (a minified bundle or a base64 blob is not searchable text).
const MAX_LINE_CHARS: usize = 4000;

/// Per-session state: bytes of an unfinished line, carried to the next chunk so an escape
/// sequence or a multi-byte character split across two reads is stripped, not indexed.
#[derive(Debug, Default)]
pub struct LineCleaner {
    carry: Vec<u8>,
    redact: Redactor,
}

impl LineCleaner {
    /// Feed raw bytes; returns the finished, cleaned, non-blank lines.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<String> {
        self.carry.extend_from_slice(bytes);
        let Some(last_nl) = self.carry.iter().rposition(|b| *b == b'\n') else {
            if self.carry.len() > MAX_CARRY {
                return self.finish();
            }
            return Vec::new();
        };
        let rest = self.carry.split_off(last_nl + 1);
        let done = std::mem::replace(&mut self.carry, rest);
        self.clean_lines(&done)
    }

    /// Emit the unfinished line now (the session went quiet with a prompt on screen).
    pub fn finish(&mut self) -> Vec<String> {
        let done = std::mem::take(&mut self.carry);
        self.clean_lines(&done)
    }

    pub fn is_empty(&self) -> bool {
        self.carry.is_empty()
    }

    fn clean_lines(&mut self, bytes: &[u8]) -> Vec<String> {
        let text = String::from_utf8_lossy(bytes);
        let stripped = strip_ansi(&text);
        stripped.split('\n').filter_map(clean_line).filter_map(|l| self.redact.line(&l)).map(cut).collect()
    }
}

/// One line: a carriage return redraws the line, so the last non-empty piece after one is what
/// the screen showed; remaining control characters are dropped; blank lines are skipped. Not cut
/// yet: a secret is redacted first ([`cut`] after), so a token across the cut is not half kept.
fn clean_line(line: &str) -> Option<String> {
    let piece = line.rsplit('\r').find(|p| !p.trim().is_empty()).unwrap_or("");
    let mut out = String::with_capacity(piece.len());
    for c in piece.chars() {
        if c == '\t' {
            out.push(' ');
        } else if c == '\u{1b}' || c.is_control() || c == '\u{fffd}' {
            continue;
        } else {
            out.push(c);
        }
    }
    let t = out.trim();
    if t.is_empty() { None } else { Some(t.to_owned()) }
}

/// A stored line is at most [`MAX_LINE_CHARS`] bytes and the character that crosses it.
fn cut(mut line: String) -> String {
    if line.len() > MAX_LINE_CHARS
        && let Some((i, c)) = line.char_indices().find(|(i, c)| i + c.len_utf8() >= MAX_LINE_CHARS)
    {
        line.truncate(i + c.len_utf8());
    }
    line
}

// ── SEC-73: secrets ────────────────────────────────────────────────────────────────────────

/// Redaction state that spans lines: inside a PEM private-key block, or right after a token that
/// ran to the end of its line (a program that wraps a long token itself prints the rest on the
/// next line).
#[derive(Debug, Default)]
struct Redactor {
    /// Lines of a private-key block still to drop (0: not in one).
    key_lines: u16,
    /// The previous line ended inside a token.
    token_open: bool,
}

impl Redactor {
    /// The line as stored, or `None` to store nothing (the body of a private key).
    fn line(&mut self, line: &str) -> Option<String> {
        if self.key_lines > 0 {
            let t = line.trim();
            if t.contains("-----END ") {
                self.key_lines = 0;
                return None;
            }
            let base64 = t.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='));
            if base64 || t.starts_with("Proc-Type:") || t.starts_with("DEK-Info:") {
                self.key_lines -= 1;
                return None;
            }
            self.key_lines = 0;
        }
        if let Some(start) = private_key_header(line) {
            let end = line.get(start..).and_then(|rest| rest.find("-----END ")).map(|e| start + e);
            let mut out = line.get(..start).unwrap_or("").to_owned();
            out.push_str("-----BEGIN PRIVATE KEY----- [redacted private key]"); // csm-secret-ok
            if end.is_none() {
                self.key_lines = MAX_KEY_LINES;
            }
            self.token_open = false;
            return Some(out);
        }
        if std::mem::take(&mut self.token_open) && line.len() >= 8 && line.bytes().all(is_token_byte) && line.bytes().any(|b| b.is_ascii_digit()) {
            // The rest of a wrapped token: all token characters, no spaces.
            self.token_open = true;
            return Some(REDACTED.to_owned());
        }
        let (out, open) = redact_secrets_open(line);
        self.token_open = open;
        Some(out.into_owned())
    }
}

/// Where a `-----BEGIN <WORDS> PRIVATE KEY-----` header starts in `line`, if it has one.
fn private_key_header(line: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(i) = line.get(from..).and_then(|r| r.find("-----BEGIN ")).map(|i| from + i) {
        let words = line.get(i + "-----BEGIN ".len()..).unwrap_or("");
        let upper = words.bytes().take_while(|b| b.is_ascii_uppercase() || *b == b' ').count();
        if words.get(..upper).is_some_and(|w| w.ends_with("PRIVATE KEY")) && words.get(upper..).is_some_and(|r| r.starts_with("-----")) {
            return Some(i);
        }
        from = i + 1;
    }
    None
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// Length of the run at `from` whose bytes satisfy `ok`.
fn run_len(b: &[u8], from: usize, ok: impl Fn(u8) -> bool) -> usize {
    b.get(from..).map_or(0, |r| r.iter().take_while(|&&c| ok(c)).count())
}

/// A token starting at `i`: (end, end of the prefix kept), or `None`.
fn token_at(b: &[u8], i: usize) -> Option<(usize, usize)> {
    let rest = b.get(i..)?;
    let alnum = |c: u8| c.is_ascii_alphanumeric();
    if rest.starts_with(b"sk-ant-") {
        // sk-ant-<kind>-<secret>: keep the kind (`oat01-`, `api03-`), it says what leaked.
        let from = i + 7;
        let n = run_len(b, from, is_token_byte);
        let run = b.get(from..from + n)?;
        let dash = run.iter().enumerate().skip(2).find(|(_, c)| **c == b'-').map(|(j, _)| j)?;
        if n - dash - 1 < 20 {
            return None;
        }
        let keep = if dash <= 10 { from + dash + 1 } else { from };
        return Some((from + n, keep));
    }
    if rest.starts_with(b"sk-") {
        let from = i + 3;
        let n = run_len(b, from, is_token_byte);
        let run = b.get(from..from + n)?;
        // A real key has digits; a kebab-case word after `sk-` does not.
        if n < 20 || !run.iter().any(u8::is_ascii_digit) {
            return None;
        }
        let keep = if run.starts_with(b"proj-") { from + 5 } else { from };
        return Some((from + n, keep));
    }
    if rest.len() > 4 && rest.starts_with(b"gh") && matches!(rest.get(2), Some(b'p' | b'o' | b'u' | b's' | b'r')) && rest.get(3) == Some(&b'_') {
        let n = run_len(b, i + 4, alnum);
        return (n >= 30).then_some((i + 4 + n, i + 4));
    }
    if rest.starts_with(b"github_pat_") {
        let n = run_len(b, i + 11, |c| alnum(c) || c == b'_');
        return (n >= 30).then_some((i + 11 + n, i + 11));
    }
    if rest.starts_with(b"AKIA") {
        let n = run_len(b, i + 4, |c| c.is_ascii_digit() || c.is_ascii_uppercase());
        return (n >= 16).then_some((i + 4 + n, i + 4));
    }
    if rest.starts_with(b"xox") && matches!(rest.get(3), Some(b'a' | b'b' | b'p' | b'r' | b's')) && rest.get(4) == Some(&b'-') {
        let n = run_len(b, i + 5, |c| alnum(c) || c == b'-');
        return (n >= 10).then_some((i + 5 + n, i + 5));
    }
    None
}

/// `line` with well-known secret tokens replaced by their prefix and `…[redacted]` (SEC-73):
/// Anthropic (`sk-ant-…`), OpenAI (`sk-…`, `sk-proj-…`), GitHub (`ghp_` and the other `gh?_`,
/// `github_pat_`), AWS access key ids (`AKIA…`) and Slack (`xox?-`). A token must start a word.
/// Linear in the line's length, and never panics.
#[must_use]
pub fn redact_secrets(line: &str) -> Cow<'_, str> {
    redact_secrets_open(line).0
}

/// [`redact_secrets`], and whether a token ran to the end of the line.
fn redact_secrets_open(line: &str) -> (Cow<'_, str>, bool) {
    let b = line.as_bytes();
    let mut out: Option<String> = None;
    let mut last = 0;
    let mut open = false;
    let mut i = 0;
    while i < b.len() {
        let starts_word = i == 0 || b.get(i - 1).is_some_and(|p| !(p.is_ascii_alphanumeric() || *p == b'_'));
        let candidate = matches!(b.get(i), Some(b's' | b'g' | b'A' | b'x'));
        if starts_word
            && candidate
            && let Some((end, keep)) = token_at(b, i)
        {
            // All bytes matched are ASCII, so these offsets are character boundaries.
            let o = out.get_or_insert_with(|| String::with_capacity(line.len()));
            o.push_str(line.get(last..keep).unwrap_or(""));
            o.push_str(REDACTED);
            last = end;
            i = end;
            open = end >= b.len();
            continue;
        }
        i += 1;
    }
    match out {
        None => (Cow::Borrowed(line), false),
        Some(mut o) => {
            o.push_str(line.get(last..).unwrap_or(""));
            (Cow::Owned(o), open)
        }
    }
}

/// The key notes are stored under: trimmed, one separator style, no trailing separator, and
/// case-folded when the path is a Windows drive path (those compare case-insensitively).
/// Returns `None` for a blank folder.
pub fn normalize_folder(folder: &str) -> Option<String> {
    let t: String = folder.chars().filter(|c| !c.is_control()).collect();
    let t = t.trim();
    if t.is_empty() {
        return None;
    }
    let windows_like = t.contains('\\') || t.as_bytes().get(1) == Some(&b':');
    let mut s = if windows_like { t.replace('/', "\\") } else { t.to_owned() };
    let root_len = if s.as_bytes().get(1) == Some(&b':') { 3 } else { 1 };
    while s.len() > root_len && (s.ends_with('\\') || s.ends_with('/')) {
        s.pop();
    }
    let drive = s.as_bytes().get(1) == Some(&b':') && s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic);
    if drive {
        s = s.to_lowercase();
    }
    Some(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_and_the_bundled_conpty_opening_bytes() {
        let mut c = LineCleaner::default();
        let v = c.push(b"\x1b[1t\x1b[c\x1b[?1004h\x1b[?9001h\x1b[32mhello\x1b[0m world\r\n");
        assert_eq!(v, vec!["hello world"]);
    }

    #[test]
    fn escape_split_across_chunks_is_not_indexed() {
        let mut c = LineCleaner::default();
        assert!(c.push(b"abc \x1b[3").is_empty());
        assert_eq!(c.push(b"2mgreen\n"), vec!["abc green"]);
    }

    #[test]
    fn multibyte_split_across_chunks_survives() {
        let mut c = LineCleaner::default();
        let bytes = "héllo\n".as_bytes();
        assert!(c.push(&bytes[..2]).is_empty());
        assert_eq!(c.push(&bytes[2..]), vec!["héllo"]);
    }

    #[test]
    fn carriage_return_keeps_the_last_redraw_and_blank_lines_go() {
        let mut c = LineCleaner::default();
        assert_eq!(c.push(b"10%\r50%\r100% done\r\n\r\n   \n"), vec!["100% done"]);
    }

    #[test]
    fn unfinished_line_is_held_then_finished() {
        let mut c = LineCleaner::default();
        assert!(c.push(b"Proceed? (y/n)").is_empty());
        assert!(!c.is_empty());
        assert_eq!(c.finish(), vec!["Proceed? (y/n)"]);
        assert!(c.is_empty());
    }

    #[test]
    fn hostile_bytes_do_not_panic() {
        let mut c = LineCleaner::default();
        let junk: Vec<u8> = (0..=255u8).cycle().take(5000).collect();
        let _ = c.push(&junk);
        let _ = c.finish();
        let big = vec![b'x'; 100_000];
        let v = c.push(&big);
        assert!(v.iter().all(|l| l.len() <= MAX_LINE_CHARS + 4));
    }

    // ── SEC-73 ──────────────────────────────────────────────────────────────────────────

    const ANT: &str = "sk-ant-oat01-AbCdEfGhIjKlMnOpQrStUvWxYz0123456789_-AbCdEf"; // csm-secret-ok

    #[test]
    fn well_known_tokens_are_redacted_keeping_a_short_prefix() {
        let cases = [
            (format!("Your token: {ANT}"), "Your token: sk-ant-oat01-…[redacted]"),
            ("key=sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUVWXYZ0123 rest".to_owned(), "key=sk-ant-api03-…[redacted] rest"), // csm-secret-ok
            ("OPENAI=sk-proj-Ab1cDeFgHiJkLmNoPqRsTuVw".to_owned(), "OPENAI=sk-proj-…[redacted]"),
            ("sk-Ab1cDeFgHiJkLmNoPqRsTuVwXyZ012345678901234567".to_owned(), "sk-…[redacted]"), // csm-secret-ok
            ("token ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789 ok".to_owned(), "token ghp_…[redacted] ok"), // csm-secret-ok
            ("gho_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789".to_owned(), "gho_…[redacted]"),        // csm-secret-ok
            ("github_pat_11ABCDEFG0123456789_abcdefghijklmnopqrstuvwxyz".to_owned(), "github_pat_…[redacted]"), // csm-secret-ok
            ("aws_access_key_id = AKIAIOSFODNN7EXAMPLE".to_owned(), "aws_access_key_id = AKIA…[redacted]"), // csm-secret-ok
            ("SLACK=xoxb-123456789012-abcdefABCDEF".to_owned(), "SLACK=xoxb-…[redacted]"),     // csm-secret-ok
            ("two: ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789,AKIAIOSFODNN7EXAMPLE".to_owned(), "two: ghp_…[redacted],AKIA…[redacted]"), // csm-secret-ok
        ];
        for (line, want) in cases {
            assert_eq!(redact_secrets(&line), want, "{line}");
        }
    }

    #[test]
    fn ordinary_text_is_left_alone() {
        for line in [
            "task-implement-the-new-feature-flag-for-users",
            "sk-learn-is-not-a-token-at-all-in-this-line", // csm-secret-ok
            "the risk-ant-whatever-0123456789012345678901 inside a word",
            "ghp_short",
            "AKIA lowercase akiaiosfodnn7example",
            "xoxb-short",
            "mask-ant-oat01-AbCdEfGhIjKlMnOpQrStUvWxYz0123",
            "plain text with é and 日本語",
            "",
        ] {
            assert_eq!(redact_secrets(line), line, "{line}");
        }
    }

    #[test]
    fn the_stored_line_has_no_token_even_when_it_arrives_in_pieces() {
        // `claude setup-token`: the token in its own line, split across PTY reads, coloured.
        let mut c = LineCleaner::default();
        let text = format!("\x1b[32m{ANT}\x1b[0m\r\n");
        let (a, b) = text.as_bytes().split_at(20);
        assert!(c.push(a).is_empty());
        let lines = c.push(b);
        assert_eq!(lines, vec!["sk-ant-oat01-…[redacted]"]);
        assert!(!lines.concat().contains("AbCdEfGhIjKl"));
    }

    #[test]
    fn a_token_the_program_wrapped_itself_loses_its_tail_too() {
        let mut c = LineCleaner::default();
        let lines = c.push(b"sk-ant-oat01-AbCdEfGhIjKlMnOpQrStUv\r\nWxYz0123456789_-AbCdEf\r\nStore this token safely.\n"); // csm-secret-ok
        assert_eq!(lines, vec!["sk-ant-oat01-…[redacted]", "…[redacted]", "Store this token safely."]);
    }

    #[test]
    fn a_private_key_block_is_dropped_but_the_header_stays_searchable() {
        let mut c = LineCleaner::default();
        let pem = "before\n-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQ==\nQyNTUxOQAAACD+abc/def\n-----END OPENSSH PRIVATE KEY-----\nafter\n"; // csm-secret-ok
        let lines = c.push(pem.as_bytes());
        assert_eq!(lines, vec!["before", "-----BEGIN PRIVATE KEY----- [redacted private key]", "after"]); // csm-secret-ok
        // One line (a JSON dump): everything after the header goes.
        let json = r#"{"key": "-----BEGIN RSA PRIVATE KEY-----\nMIIEow\n-----END RSA PRIVATE KEY-----\n"}"#; // csm-secret-ok
        let lines = c.push(format!("{json}\nnext\n").as_bytes());
        assert_eq!(lines, vec![r#"{"key": "-----BEGIN PRIVATE KEY----- [redacted private key]"#, "next"]); // csm-secret-ok
        // A public key is not a secret.
        assert_eq!(c.push(b"-----BEGIN PUBLIC KEY-----\nMIIB\n"), vec!["-----BEGIN PUBLIC KEY-----", "MIIB"]);
    }

    #[test]
    fn a_key_block_that_never_ends_stops_at_the_first_ordinary_line() {
        let mut c = LineCleaner::default();
        let lines = c.push(b"-----BEGIN EC PRIVATE KEY-----\nMHcCAQEE\nls -la done\nMORE\n"); // csm-secret-ok
        assert_eq!(lines, vec!["-----BEGIN PRIVATE KEY----- [redacted private key]", "ls -la done", "MORE"]); // csm-secret-ok
    }

    #[test]
    fn redaction_never_panics_on_random_input() {
        let alphabet: Vec<char> = "sk-antoghpu_ithb_AKIxobrs0123456789ABCZ -\r\n\t=é日\u{1b}[".chars().collect(); // csm-secret-ok
        let mut seed = 0x2545_f491_u64;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut c = LineCleaner::default();
        for _ in 0..3000 {
            let len = (next() % 200) as usize;
            let s: String = (0..len).map(|_| alphabet[(next() % alphabet.len() as u64) as usize]).collect();
            let _ = redact_secrets(&s);
            let _ = c.push(s.as_bytes());
            let bytes: Vec<u8> = (0..len).map(|_| next() as u8).collect();
            let _ = c.push(&bytes);
        }
        let _ = c.finish();
    }

    #[test]
    fn folders_normalise() {
        assert_eq!(normalize_folder("C:/Repos/App/"), Some("c:\\repos\\app".into()));
        assert_eq!(normalize_folder("c:\\repos\\app"), Some("c:\\repos\\app".into()));
        assert_eq!(normalize_folder("  /home/u/Proj/ "), Some("/home/u/Proj".into()));
        assert_eq!(normalize_folder("/"), Some("/".into()));
        assert_eq!(normalize_folder("C:\\"), Some("c:\\".into()));
        assert_eq!(normalize_folder("   "), None);
        assert_eq!(normalize_folder("\u{1}\u{2}"), None);
    }
}
