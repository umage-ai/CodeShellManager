//! Bringing a running remote window to the front instead of opening a second one onto the same
//! office.
//!
//! One window per office is enforced by a lock ([`crate::connect::claim_window`]). A second
//! `--remote <host-id>` process (the person pressed the shortcut, or picked the office again in the
//! palette) finds the lock taken and would just end, leaving the person looking for the window.
//! Instead it asks the running window to come forward:
//!
//! - The running window listens on `127.0.0.1` on a port the system picks ([`serve`]), and writes
//!   the port and a random token to `remote-window-<host id>.raise` in the client folder (private
//!   to the user, like the other client files).
//! - The second process reads that file, connects and sends the token ([`ask`]), then ends.
//! - The running window checks the token and calls its raise callback; nothing else is read or
//!   answered. The callback only sets a flag and wakes the UI thread, which brings the window up.
//!
//! The listener reads at most a token's worth from a connection, with a short read timeout, so a
//! stray local connection can neither hold it nor make it read much. The worst a local program
//! that knows the token can do is raise the window.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use csm_peer::fsperm::write_private;

/// The longest host id a file name may use (host ids are 26 characters).
const MAX_HOST_ID: usize = 64;
/// The token's length in bytes (written as hex).
const TOKEN_BYTES: usize = 16;
/// The most a raise file may hold: a port, a space and the token, with room to spare.
const MAX_FILE: u64 = 128;
/// How long the second process waits for the running window to take its connection.
const ASK_TIMEOUT: Duration = Duration::from_millis(500);
/// How long the running window waits for a connection's token.
const READ_TIMEOUT: Duration = Duration::from_secs(1);

/// The raise file of one office's window. `None` for a host id that is not a plain name.
pub fn raise_path(dir: &Path, host_id: &str) -> Option<PathBuf> {
    let plain = !host_id.is_empty() && host_id.len() <= MAX_HOST_ID && host_id.chars().all(|c| c.is_ascii_alphanumeric());
    plain.then(|| dir.join(format!("remote-window-{host_id}.raise")))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Listens for raise requests for this office's window, on a thread of its own, for as long as the
/// process runs. `on_raise` is called on that thread for each request that carries the token.
pub fn serve(dir: &Path, host_id: &str, on_raise: Box<dyn Fn() + Send>) -> std::io::Result<()> {
    let path = raise_path(dir, host_id).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "the host id is not a plain name"))?;
    let listener = TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, 0)))?;
    let port = listener.local_addr()?.port();
    let mut raw = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut raw).map_err(|e| std::io::Error::other(format!("no random token: {e}")))?;
    let token = hex(&raw);
    write_private(&path, format!("{port} {token}").as_bytes())?;
    std::thread::Builder::new().name("csm-remote-raise".into()).spawn(move || {
        for conn in listener.incoming() {
            let Ok(mut conn) = conn else { continue };
            if read_token(&mut conn).is_some_and(|t| t == token) {
                on_raise();
            }
        }
    })?;
    Ok(())
}

/// Reads one token from a connection: at most the token's length, within [`READ_TIMEOUT`].
fn read_token(conn: &mut TcpStream) -> Option<String> {
    conn.set_read_timeout(Some(READ_TIMEOUT)).ok()?;
    let mut buf = Vec::with_capacity(TOKEN_BYTES * 2);
    conn.take((TOKEN_BYTES * 2) as u64).read_to_end(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

/// Asks the running window onto this office to come to the front. `true` when a window took the
/// request; `false` when there is no raise file, it is damaged, or nothing answers on its port.
pub fn ask(dir: &Path, host_id: &str) -> bool {
    let Some(path) = raise_path(dir, host_id) else { return false };
    let Ok(file) = std::fs::File::open(&path) else { return false };
    let mut text = String::new();
    if file.take(MAX_FILE).read_to_string(&mut text).is_err() {
        return false;
    }
    let mut parts = text.split_whitespace();
    let (Some(port), Some(token), None) = (parts.next().and_then(|p| p.parse::<u16>().ok()), parts.next(), parts.next()) else { return false };
    if token.len() != TOKEN_BYTES * 2 || !token.chars().all(|c| c.is_ascii_hexdigit()) {
        return false;
    }
    let Ok(mut conn) = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), ASK_TIMEOUT) else { return false };
    conn.write_all(token.as_bytes()).is_ok()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Instant;

    use super::*;

    fn wait_for(n: &AtomicUsize, want: usize) -> bool {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if n.load(Ordering::SeqCst) >= want {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    #[test]
    fn a_second_open_raises_the_running_window() {
        let tmp = tempfile::tempdir().unwrap();
        let n = Arc::new(AtomicUsize::new(0));
        let c = n.clone();
        serve(
            tmp.path(),
            "ABC234",
            Box::new(move || {
                c.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .unwrap();
        assert!(ask(tmp.path(), "ABC234"), "the running window takes the request");
        assert!(wait_for(&n, 1), "and is raised");
        assert!(!ask(tmp.path(), "XYZ789"), "another office has no window to raise");
    }

    #[test]
    fn a_wrong_token_raises_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let n = Arc::new(AtomicUsize::new(0));
        let c = n.clone();
        serve(
            tmp.path(),
            "ABC234",
            Box::new(move || {
                c.fetch_add(1, Ordering::SeqCst);
            }),
        )
        .unwrap();
        let path = raise_path(tmp.path(), "ABC234").unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let port: u16 = text.split_whitespace().next().unwrap().parse().unwrap();
        let mut conn = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        conn.write_all(&[b'0'; TOKEN_BYTES * 2]).unwrap();
        drop(conn);
        // A good request after it is served, so the bad one has been read by then.
        assert!(ask(tmp.path(), "ABC234"));
        assert!(wait_for(&n, 1));
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(n.load(Ordering::SeqCst), 1, "only the request with the token raised the window");
    }

    #[test]
    fn a_missing_or_damaged_file_asks_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(!ask(tmp.path(), "ABC234"), "no window");
        let path = raise_path(tmp.path(), "ABC234").unwrap();
        for junk in ["", "not a port", "70000 abc", "1 zz", "1 00112233445566778899aabbccddeeff extra"] {
            std::fs::write(&path, junk).unwrap();
            assert!(!ask(tmp.path(), "ABC234"), "{junk:?}");
        }
        assert_eq!(raise_path(tmp.path(), "../evil"), None);
    }
}
