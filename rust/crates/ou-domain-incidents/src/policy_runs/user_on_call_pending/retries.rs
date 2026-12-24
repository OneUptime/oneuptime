//! How often a page the job works on failed in a row, when it is tried again, and what it says
//! once it ran out of tries (`Types/OnCallDutyPolicy/OnCallPolicyRunRetry.ts`).

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

/// How many tries in a row a page gets: the first, and nine more.
const MAX_TRIES: u32 = 10;

/// The longest wait between two tries.
const LONGEST_WAIT_MINUTES: i64 = 5;

/// How much earlier than its wait says a try may come: the job runs once a minute, a few
/// seconds either way.
const SLACK: Duration = Duration::seconds(30);

/// The most characters a page's status message holds.
const LONGEST_MESSAGE: usize = 500;

/// The tries of a page that failed in a row.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FailedTries {
    failed_tries: u32,
    first_failed_at: i64,
    last_failed_at: i64,
    retry_at: i64,
    last_error: String,
}

impl FailedTries {
    /// The page's failed tries once one more failed with `error`.
    pub(super) fn with_one_more(earlier: Option<Self>, at: DateTime<Utc>, error: &str) -> Self {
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

    /// Whether the page may be tried again at `now`.
    pub(super) fn may_try_again(&self, now: DateTime<Utc>) -> bool {
        now.timestamp_millis() >= self.retry_at - SLACK.num_milliseconds()
    }

    /// Whether the last one was the page's last try.
    pub(super) fn is_out_of_tries(&self) -> bool {
        self.failed_tries >= MAX_TRIES
    }

    /// What a page about a record of `kind` says once it ran out of tries
    /// (`getUserOnCallLogOutOfTriesMessage`): what happened, what the last try failed with, and
    /// what to do.
    pub(super) fn ending(&self, kind: Option<&str>) -> String {
        let lead = format!(
            "OneUptime tried {} times in {} to send this page's notifications, and every try failed, so it stopped. The last try failed with: ",
            self.failed_tries,
            self.how_long()
        );
        let next = kind
            .map(|kind| format!(" If the {kind} still needs this person, page them again."))
            .unwrap_or_default();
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

    /// The tries of a page that failed with `error` at each of `minutes` after the first.
    fn tries(minutes: &[i64], error: &str) -> Option<FailedTries> {
        minutes.iter().fold(None, |earlier, minute| {
            let at = DateTime::from_timestamp(1_800_000_000, 0)? + Duration::minutes(*minute);
            Some(FailedTries::with_one_more(earlier, at, error))
        })
    }

    #[test]
    fn a_page_is_tried_ten_times_in_about_half_an_hour() -> Result<(), &'static str> {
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
            ended.ending(Some("alert episode")),
            "OneUptime tried 10 times in 37 minutes to send this page's notifications, and every try failed, so it stopped. The last try failed with: pool timed out while waiting. If the alert episode still needs this person, page them again."
        );
        assert_eq!(
            tries(&[0], " ").ok_or("no tries")?.ending(None),
            "OneUptime tried 1 times in less than a minute to send this page's notifications, and every try failed, so it stopped. The last try failed with: an error with no message."
        );
        let long = tries(&[0, 1], &"é".repeat(900)).ok_or("no tries")?;
        let said = long.ending(Some("incident"));
        assert_eq!(said.chars().count(), 500);
        assert!(said.contains(" in 1 minute to "), "{said}");
        assert!(
            said.ends_with("éé... If the incident still needs this person, page them again."),
            "{said}"
        );
        Ok(())
    }
}
