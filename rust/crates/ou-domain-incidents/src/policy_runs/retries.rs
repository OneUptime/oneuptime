//! How often a run's step, or a person's page, failed in a row, when it is tried again, and what
//! it says once it ran out of tries (`Types/OnCallDutyPolicy/OnCallPolicyRunRetry.ts`).

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

/// How many tries in a row it gets: the first, and nine more.
const MAX_TRIES: u32 = 10;

/// The longest wait between two tries.
const LONGEST_WAIT_MINUTES: i64 = 5;

/// How much earlier than its wait says a try may come: the job runs once a minute, a few
/// seconds either way.
const SLACK: Duration = Duration::seconds(30);

/// The most characters a status message holds.
const LONGEST_MESSAGE: usize = 500;

/// What a try failed with that the database did not let through: its own words are for the
/// server's log, and no use to whoever reads a run's.
pub(crate) const DATABASE_FAILED: &str = "the database could not be read or written";

/// The tries that failed in a row.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FailedTries {
    failed_tries: u32,
    first_failed_at: i64,
    last_failed_at: i64,
    retry_at: i64,
    last_error: String,
}

impl FailedTries {
    /// The failed tries once one more failed with `error`.
    pub(crate) fn with_one_more(earlier: Option<Self>, at: DateTime<Utc>, error: &str) -> Self {
        let at = at.timestamp_millis();
        let failed_tries = earlier
            .as_ref()
            .map_or(0, |earlier| earlier.failed_tries)
            .saturating_add(1);
        let wait = Duration::minutes(match failed_tries {
            1 => 1,
            2 => 2,
            3 => 4,
            _ => LONGEST_WAIT_MINUTES,
        });
        Self {
            failed_tries,
            first_failed_at: earlier.map_or(at, |earlier| earlier.first_failed_at),
            last_failed_at: at,
            retry_at: at + wait.num_milliseconds(),
            last_error: error.chars().take(LONGEST_MESSAGE).collect(),
        }
    }

    /// Whether it may be tried again at `now`.
    pub(super) fn may_try_again(&self, now: DateTime<Utc>) -> bool {
        now.timestamp_millis() >= self.retry_at - SLACK.num_milliseconds()
    }

    /// Whether the last one was the last try.
    pub(super) fn is_out_of_tries(&self) -> bool {
        self.failed_tries >= MAX_TRIES
    }

    /// What a person's page about a record of `kind` says once it ran out of tries
    /// (`getUserOnCallLogOutOfTriesMessage`).
    pub(crate) fn ending_of_page(&self, kind: Option<&str>) -> String {
        self.ending(
            "send this page's notifications",
            "it stopped",
            kind.map(|kind| format!(" If the {kind} still needs this person, page them again.")),
        )
    }

    /// What a run about a record of `kind` says once it ran out of tries
    /// (`getOnCallPolicyRunOutOfTriesMessage`): one that `was_paging`, and one that had not
    /// paged anybody yet.
    pub(crate) fn ending_of_run(&self, kind: Option<&str>, was_paging: bool) -> String {
        let (to, so) = if was_paging {
            ("move this run on", "it stopped paging")
        } else {
            ("start this run", "nobody was paged")
        };
        let next =
            kind.map(|kind| format!(" If the {kind} still needs somebody, page them again."));
        self.ending(to, so, next)
    }

    /// What happened, what the last try failed with, and what to do next.
    fn ending(&self, to: &str, so: &str, next: Option<String>) -> String {
        let lead = format!(
            "OneUptime tried {} times in {} to {to}, and every try failed, so {so}. The last try failed with: ",
            self.failed_tries,
            self.how_long()
        );
        let next = next.unwrap_or_default();
        let room = LONGEST_MESSAGE.saturating_sub(lead.chars().count() + next.chars().count());
        let error = clipped(as_sentence_end(&self.last_error), room);
        format!("{lead}{error}{next}")
    }

    /// How long the tries went on: "1 minute", "37 minutes".
    fn how_long(&self) -> String {
        let half_a_minute = 30_000;
        match (self.last_failed_at - self.first_failed_at + half_a_minute) / 60_000 {
            ..=0 => "less than a minute".to_string(),
            1 => "1 minute".to_string(),
            minutes => format!("{minutes} minutes"),
        }
    }
}

/// An error's words as the end of a sentence: on one line, with a full stop.
fn as_sentence_end(error: &str) -> String {
    let mut words = error.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.is_empty() {
        return "an error with no message.".to_string();
    }
    if !words.ends_with(['.', '!', '?']) {
        words.push('.');
    }
    words
}

/// `text`, cut to `room` characters.
fn clipped(text: String, room: usize) -> String {
    if text.chars().count() <= room {
        return text;
    }
    let kept: String = text.chars().take(room.saturating_sub(3)).collect();
    format!("{}...", kept.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The tries that failed with `error` at each of `minutes` after the first.
    fn tries(minutes: &[i64], error: &str) -> Option<FailedTries> {
        minutes.iter().fold(None, |earlier, minute| {
            let at = DateTime::from_timestamp(1_800_000_000, 0)? + Duration::minutes(*minute);
            Some(FailedTries::with_one_more(earlier, at, error))
        })
    }

    #[test]
    fn it_is_tried_ten_times_in_about_half_an_hour() -> Result<(), &'static str> {
        let begin = DateTime::from_timestamp(1_800_000_000, 0).ok_or("no such moment")?;
        let mut failed = None;
        let mut tried_at = Vec::new();
        for minute in 0..120 {
            // The job comes a few seconds early now and then.
            let now = begin + Duration::minutes(minute) - Duration::seconds(minute % 5);
            if failed
                .as_ref()
                .is_some_and(|f: &FailedTries| f.is_out_of_tries())
            {
                break;
            }
            if failed.as_ref().is_none_or(|f| f.may_try_again(now)) {
                tried_at.push(minute);
                failed = Some(FailedTries::with_one_more(failed, now, "no connection"));
            }
        }
        assert_eq!(tried_at, [0, 1, 3, 7, 12, 17, 22, 27, 32, 37]);
        Ok(())
    }

    #[test]
    fn a_page_out_of_tries_says_what_happened_and_what_to_do() -> Result<(), &'static str> {
        let ended = tries(
            &[0, 1, 3, 7, 12, 17, 22, 27, 32, 37],
            "pool timed out\n  while waiting",
        )
        .ok_or("no tries")?;
        assert_eq!(
            ended.ending_of_page(Some("alert episode")),
            "OneUptime tried 10 times in 37 minutes to send this page's notifications, and every try failed, so it stopped. The last try failed with: pool timed out while waiting. If the alert episode still needs this person, page them again."
        );
        assert_eq!(
            tries(&[0], " ").ok_or("no tries")?.ending_of_page(None),
            "OneUptime tried 1 times in less than a minute to send this page's notifications, and every try failed, so it stopped. The last try failed with: an error with no message."
        );
        let long = tries(&[0, 1], &"é".repeat(900)).ok_or("no tries")?;
        let said = long.ending_of_page(Some("incident"));
        assert_eq!(said.chars().count(), 500);
        assert!(said.contains(" in 1 minute to "), "{said}");
        assert!(
            said.ends_with("éé... If the incident still needs this person, page them again."),
            "{said}"
        );
        Ok(())
    }

    #[test]
    fn a_run_out_of_tries_says_whether_it_paged_anybody() -> Result<(), &'static str> {
        let ended =
            tries(&[0, 1, 3, 7, 12, 17, 22, 27, 32, 37], "no connection").ok_or("no tries")?;
        assert_eq!(
            ended.ending_of_run(Some("incident"), true),
            "OneUptime tried 10 times in 37 minutes to move this run on, and every try failed, so it stopped paging. The last try failed with: no connection. If the incident still needs somebody, page them again."
        );
        assert_eq!(
            ended.ending_of_run(Some("alert"), false),
            "OneUptime tried 10 times in 37 minutes to start this run, and every try failed, so nobody was paged. The last try failed with: no connection. If the alert still needs somebody, page them again."
        );
        Ok(())
    }

    #[test]
    fn a_try_may_come_half_a_minute_early() -> Result<(), &'static str> {
        let begin = DateTime::from_timestamp(1_800_000_000, 0).ok_or("no such moment")?;
        let failed = FailedTries::with_one_more(None, begin, "no connection");
        let due = begin + Duration::minutes(1);
        for (early, may) in [(0, true), (20, true), (30_000, true), (30_001, false)] {
            let now = due - Duration::milliseconds(early);
            assert_eq!(failed.may_try_again(now), may, "{early} ms early");
        }
        Ok(())
    }
}
