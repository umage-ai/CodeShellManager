//! The one-time "Star CodeShellManager on GitHub" card (pure rules). The engine records the days
//! the app is used and shows the card once they reach [`FIRST_ASK_AFTER_DAYS`]; the person answers
//! with Star (opens the repository, never asks again), Later (asks again after
//! [`LATER_AFTER_DAYS`] more days of use) or Don't ask again. The engine's `star_nudge_answer`
//! applies the answer; nothing here touches the network or the clock.
//!
//! A "day of use" is a distinct UTC calendar day on which the app ran, so leaving it open for a
//! week counts as a week and starting it ten times in one day counts once. Only runs that save
//! state count, so `--clean` and test runs never move it.

use serde::{Deserialize, Serialize};

/// Days of use before the card is shown the first time.
pub const FIRST_ASK_AFTER_DAYS: u32 = 7;

/// Further days of use before the card comes back after "Later".
pub const LATER_AFTER_DAYS: u32 = 7;

/// The repository the card opens.
pub const REPO_URL: &str = "https://github.com/umage-ai/CodeShellManager";

/// What `state.json` keeps about the card. Absent in older files: a fresh count.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub struct StarNudge {
    /// Distinct days the app has been used on.
    pub days_used: u32,
    /// The last counted day, as days since the Unix epoch (UTC).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_day: Option<i64>,
    /// The person answered Star or Don't ask again: never shown again.
    pub answered: bool,
    /// Shown once `days_used` reaches this (0: [`FIRST_ASK_AFTER_DAYS`]). "Later" moves it on.
    #[serde(skip_serializing_if = "is_zero")]
    pub ask_at_days: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// How the person answered the card.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Star,
    Later,
    Never,
}

impl Answer {
    pub fn parse(s: &str) -> Option<Answer> {
        match s {
            "star" => Some(Answer::Star),
            "later" => Some(Answer::Later),
            "never" => Some(Answer::Never),
            _ => None,
        }
    }
}

/// The UTC day number of an epoch time in milliseconds.
pub fn day_of(epoch_ms: i64) -> i64 {
    epoch_ms.div_euclid(86_400_000)
}

impl StarNudge {
    /// Counts `day` if it is a new one. Returns whether anything changed (save it then). A clock
    /// that went backwards is not counted, and does not reset the count either.
    pub fn note_day(&mut self, day: i64) -> bool {
        if self.answered {
            return false;
        }
        match self.last_day {
            Some(last) if day <= last => false,
            _ => {
                self.last_day = Some(day);
                self.days_used = self.days_used.saturating_add(1);
                true
            }
        }
    }

    /// Whether the card is shown now.
    pub fn due(&self) -> bool {
        let at = if self.ask_at_days == 0 { FIRST_ASK_AFTER_DAYS } else { self.ask_at_days };
        !self.answered && self.days_used >= at
    }

    /// Applies an answer.
    pub fn answer(&mut self, a: Answer) {
        match a {
            Answer::Star | Answer::Never => self.answered = true,
            Answer::Later => self.ask_at_days = self.days_used.saturating_add(LATER_AFTER_DAYS),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn used_on(days: impl IntoIterator<Item = i64>) -> StarNudge {
        let mut n = StarNudge::default();
        for d in days {
            n.note_day(d);
        }
        n
    }

    #[test]
    fn shown_after_seven_distinct_days_not_seven_starts() {
        let same_day = used_on([100; 20]);
        assert_eq!(same_day.days_used, 1);
        assert!(!same_day.due());
        assert!(!used_on(100..106).due());
        assert!(used_on(100..107).due());
    }

    #[test]
    fn gaps_between_days_do_not_matter() {
        assert!(used_on([1, 10, 50, 51, 90, 200, 365]).due());
    }

    #[test]
    fn a_clock_that_went_back_neither_counts_nor_resets() {
        let mut n = used_on([100, 101]);
        assert!(!n.note_day(50));
        assert_eq!((n.days_used, n.last_day), (2, Some(101)));
    }

    #[test]
    fn later_asks_again_after_seven_more_days() {
        let mut n = used_on(0..7);
        n.answer(Answer::Later);
        assert!(!n.due());
        for d in 7..13 {
            n.note_day(d);
        }
        assert!(!n.due(), "six more days");
        n.note_day(13);
        assert!(n.due(), "seven more days");
    }

    #[test]
    fn star_and_never_are_final() {
        for a in [Answer::Star, Answer::Never] {
            let mut n = used_on(0..7);
            n.answer(a);
            assert!(!n.due());
            assert!(!n.note_day(1000), "an answered card stops counting");
            assert!(!n.due());
        }
    }

    #[test]
    fn answers_parse_only_the_three_words() {
        assert_eq!(Answer::parse("star"), Some(Answer::Star));
        assert_eq!(Answer::parse("later"), Some(Answer::Later));
        assert_eq!(Answer::parse("never"), Some(Answer::Never));
        assert_eq!(Answer::parse("Star"), None);
        assert_eq!(Answer::parse(""), None);
    }

    #[test]
    fn day_of_is_the_utc_day() {
        assert_eq!(day_of(0), 0);
        assert_eq!(day_of(86_399_999), 0);
        assert_eq!(day_of(86_400_000), 1);
        assert_eq!(day_of(-1), -1);
    }

    #[test]
    fn older_files_and_bad_values_read_as_a_fresh_count() {
        let n: StarNudge = serde_json::from_str("{}").unwrap();
        assert_eq!(n, StarNudge::default());
        let json = serde_json::to_string(&used_on(0..3)).unwrap();
        assert_eq!(json, r#"{"DaysUsed":3,"LastDay":2,"Answered":false}"#);
    }
}
