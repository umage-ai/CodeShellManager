//! Automatic reconnect for SSH sessions that opt in (`ssh.reconnect`, docs/ssh-ports.md,
//! "Reconnect"): the backoff schedule, the retry state of one session, wake-from-sleep detection
//! by a jump in wall-clock time, and the status line the sidebar and the pane show.
//!
//! Pure: every function takes "now" as an argument (milliseconds on a monotonic clock for the
//! schedule, milliseconds since the epoch for the wall clock), so the engine can inject a clock and
//! tests can move it.

/// The waits between attempts, in units (one second in the app): 1, 2, 4, 8, 16, 30, 60, then 60
/// for every attempt after that.
pub const BACKOFF_UNITS: [u64; 7] = [1, 2, 4, 8, 16, 30, 60];

/// The exit code that means "ssh lost the connection or could not make it" (ssh's own 255).
pub const SSH_CONNECTION_LOST: i32 = 255;

/// Whether ssh ending with `code` means the connection was lost (or never made), rather than the
/// remote command ending by itself.
///
/// A remote command's status reaches us through ssh as 0..=255 (POSIX exit statuses are 8 bits),
/// so 0..=254 is the remote side's own end: 0 after `exit` or a tmux detach, 1, 127, 130 after
/// Ctrl+C, and so on. 255 is ssh's own "connection failed or was lost". A code outside 0..=255
/// cannot come from the remote side at all: it is the ssh client itself failing. Windows OpenSSH
/// (9.5p2) exits -1 (0xFFFFFFFF) on "Connection closed by remote host" mid-session, and a crashed
/// ssh.exe ends with an NTSTATUS (negative as i32); those count as lost too. No code (`None`: the
/// status could not be read) is not evidence of a lost connection.
///
/// A remote program that itself exits 255 looks exactly like a drop; that ambiguity is ssh's, and
/// reconnecting a session that opted in is the harmless side to err on.
pub fn ssh_connection_lost(code: Option<i32>) -> bool {
    code.is_some_and(|c| !(0..SSH_CONNECTION_LOST).contains(&c))
}

/// A wall-clock gap between two observations longer than this means the machine slept (or the
/// clock jumped; a reconnect is harmless either way).
pub const WAKE_GAP_MS: i64 = 30_000;

/// An attempt that stayed up this long counts as a working connection: the next drop starts the
/// backoff again from its first step.
pub const STABLE_MS: u64 = 60_000;

/// The wait before attempt `attempt` (1-based), in units: 1, 2, 4, 8, 16, 30, 60, 60, ...
/// Attempt 0 (none yet) waits the first step too.
pub fn backoff_units(attempt: u32) -> u64 {
    let i = usize::try_from(attempt.saturating_sub(1)).unwrap_or(usize::MAX);
    BACKOFF_UNITS.get(i).copied().unwrap_or(60)
}

/// The retry state of one reconnecting session. Times are monotonic milliseconds (any origin).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Retry {
    /// The attempt that comes next (1-based): 1 after the first drop.
    pub attempt: u32,
    /// When that attempt is due; `None` while an attempt is running (connecting).
    pub due_ms: Option<u64>,
    /// When the running attempt was started; `None` while waiting.
    pub launched_ms: Option<u64>,
    /// The running attempt has printed something: the connection is up (the session no longer
    /// shows "reconnecting"). Reset by the next drop.
    pub connected: bool,
}

impl Retry {
    /// The connection dropped ([`ssh_connection_lost`]) at `now`. The next attempt is due after its
    /// backoff step (`unit_ms` is one unit: 1000 in the app). An attempt that had stayed up for
    /// [`STABLE_MS`] (scaled by `unit_ms / 1000`) was a working connection, so the backoff starts
    /// again.
    pub fn dropped(&mut self, now_ms: u64, unit_ms: u64) {
        let stable = STABLE_MS.saturating_mul(unit_ms) / 1000;
        if let Some(l) = self.launched_ms
            && now_ms.saturating_sub(l) >= stable
        {
            self.attempt = 0;
        }
        self.attempt = self.attempt.saturating_add(1);
        self.launched_ms = None;
        self.connected = false;
        self.due_ms = Some(now_ms.saturating_add(backoff_units(self.attempt).saturating_mul(unit_ms)));
    }

    /// Whether an attempt should start at `now`: one is due and none is running, and the owner
    /// add-on does not hold the retries.
    pub fn is_due(&self, now_ms: u64, held: bool) -> bool {
        !held && self.launched_ms.is_none() && self.due_ms.is_some_and(|d| now_ms >= d)
    }

    /// An attempt starts now.
    pub fn launched(&mut self, now_ms: u64) {
        self.launched_ms = Some(now_ms);
        self.due_ms = None;
        self.connected = false;
    }

    /// Try at once (Reconnect now, or the machine woke up): the next attempt is due `now`.
    pub fn now(&mut self, now_ms: u64) {
        if self.launched_ms.is_none() {
            self.due_ms = Some(now_ms);
        }
    }

    /// Milliseconds until the next attempt, when one is waiting.
    pub fn wait_ms(&self, now_ms: u64) -> Option<u64> {
        self.due_ms.map(|d| d.saturating_sub(now_ms))
    }
}

/// Notices that the machine slept: called every few seconds with the wall-clock time, it says
/// `true` when that time moved more than `gap_ms` (either way) since the last call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WakeDetector {
    last_ms: Option<i64>,
    gap_ms: i64,
}

impl Default for WakeDetector {
    fn default() -> Self {
        WakeDetector::new(WAKE_GAP_MS)
    }
}

impl WakeDetector {
    pub const fn new(gap_ms: i64) -> Self {
        WakeDetector { last_ms: None, gap_ms }
    }

    /// The wall clock reads `now_ms`. True when it jumped since the last reading (the first
    /// reading only starts the watch).
    pub fn observe(&mut self, now_ms: i64) -> bool {
        let jumped = self.last_ms.is_some_and(|l| now_ms.saturating_sub(l).saturating_abs() > self.gap_ms);
        self.last_ms = Some(now_ms);
        jumped
    }
}

/// What the sidebar row and the pane say about a reconnecting session:
/// "Reconnecting… (attempt 3, next in 8 s)", "Reconnecting… (attempt 3, connecting)" or, while
/// the owner add-on holds it, "Reconnect on hold (attempt 3)".
pub fn status_line(attempt: u32, wait_ms: Option<u64>, held: bool) -> String {
    let n = attempt.max(1);
    if held {
        return format!("Reconnect on hold (attempt {n})");
    }
    match wait_ms {
        Some(ms) => format!("Reconnecting\u{2026} (attempt {n}, next in {} s)", ms.div_ceil(1000).max(1)),
        None => format!("Reconnecting\u{2026} (attempt {n}, connecting)"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::cast_possible_wrap)]
    fn a_lost_connection_is_255_or_a_code_no_remote_command_can_give() {
        // Windows OpenSSH's "Connection closed by remote host" is exit code 0xFFFFFFFF.
        for c in [255, -1, u32::MAX as i32, i32::MIN, 256, 0xC000_0005_u32 as i32] {
            assert!(ssh_connection_lost(Some(c)), "{c}");
        }
        for c in [0, 1, 2, 126, 127, 130, 137, 143, 254] {
            assert!(!ssh_connection_lost(Some(c)), "{c}: the remote side ended by itself");
        }
        assert!(!ssh_connection_lost(None), "an unknown status is not a drop");
    }

    #[test]
    fn the_backoff_doubles_to_thirty_then_sixty_and_stays() {
        let steps: Vec<u64> = (1..=10).map(backoff_units).collect();
        assert_eq!(steps, vec![1, 2, 4, 8, 16, 30, 60, 60, 60, 60]);
        assert_eq!(backoff_units(0), 1);
        assert_eq!(backoff_units(u32::MAX), 60);
    }

    #[test]
    fn a_drop_schedules_the_next_attempt_on_the_injected_clock() {
        let unit = 1000;
        let mut r = Retry::default();
        r.dropped(10_000, unit);
        assert_eq!((r.attempt, r.due_ms), (1, Some(11_000)));
        assert!(!r.is_due(10_999, false));
        assert!(r.is_due(11_000, false));
        assert!(!r.is_due(11_000, true), "held");
        r.launched(11_000);
        assert!(!r.is_due(99_999, false), "an attempt is running");
        assert_eq!(r.wait_ms(11_000), None);
        // It failed again quickly: the next waits two units, then four.
        r.dropped(12_000, unit);
        assert_eq!((r.attempt, r.due_ms), (2, Some(14_000)));
        assert_eq!(r.wait_ms(13_000), Some(1000));
        r.launched(14_000);
        r.dropped(14_500, unit);
        assert_eq!((r.attempt, r.due_ms), (3, Some(18_500)));
    }

    #[test]
    fn the_schedule_follows_the_steps_and_caps_at_sixty() {
        let mut r = Retry::default();
        let mut now = 0;
        let mut waits = Vec::new();
        for _ in 0..9 {
            r.dropped(now, 1000);
            let due = r.due_ms.unwrap();
            waits.push((due - now) / 1000);
            now = due;
            r.launched(now);
        }
        assert_eq!(waits, vec![1, 2, 4, 8, 16, 30, 60, 60, 60]);
    }

    #[test]
    fn an_attempt_that_stayed_up_resets_the_backoff() {
        let mut r = Retry { attempt: 5, due_ms: None, launched_ms: Some(0), connected: true };
        r.dropped(STABLE_MS, 1000);
        assert_eq!((r.attempt, r.due_ms), (1, Some(STABLE_MS + 1000)));
        // Scaled with the unit (tests run on 10 ms units).
        let mut r = Retry { attempt: 5, due_ms: None, launched_ms: Some(0), connected: true };
        r.dropped(600, 10);
        assert_eq!(r.attempt, 1);
        let mut r = Retry { attempt: 5, due_ms: None, launched_ms: Some(0), connected: true };
        r.dropped(599, 10);
        assert_eq!(r.attempt, 6);
    }

    #[test]
    fn now_makes_a_waiting_attempt_due_but_not_a_running_one() {
        let mut r = Retry::default();
        r.dropped(0, 1000);
        r.now(5);
        assert!(r.is_due(5, false));
        r.launched(5);
        r.now(6);
        assert_eq!(r.due_ms, None, "already connecting");
    }

    #[test]
    fn wake_is_a_jump_of_the_wall_clock_either_way() {
        let mut w = WakeDetector::default();
        assert!(!w.observe(1_000_000), "the first reading only starts the watch");
        assert!(!w.observe(1_005_000), "five seconds later: awake all along");
        assert!(!w.observe(1_035_000), "thirty seconds: still within the gap");
        assert!(w.observe(1_035_000 + 10 * 60_000), "ten minutes: it slept");
        assert!(!w.observe(1_035_000 + 10 * 60_000 + 5_000));
        assert!(w.observe(0), "the clock went back a long way");
        let mut w = WakeDetector::new(100);
        assert!(!w.observe(i64::MIN));
        assert!(w.observe(i64::MAX), "no overflow");
    }

    #[test]
    fn the_status_line_says_the_attempt_and_the_wait() {
        assert_eq!(status_line(3, Some(8000), false), "Reconnecting\u{2026} (attempt 3, next in 8 s)");
        assert_eq!(status_line(3, Some(7001), false), "Reconnecting\u{2026} (attempt 3, next in 8 s)", "rounded up");
        assert_eq!(status_line(1, Some(0), false), "Reconnecting\u{2026} (attempt 1, next in 1 s)");
        assert_eq!(status_line(2, None, false), "Reconnecting\u{2026} (attempt 2, connecting)");
        assert_eq!(status_line(0, None, true), "Reconnect on hold (attempt 1)");
    }
}
