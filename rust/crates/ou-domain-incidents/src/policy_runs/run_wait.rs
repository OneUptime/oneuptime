//! A run that waits to page: until when, why, and how it says so (Node's
//! `OnCallDutyPolicyRunWait`).
//!
//! A run's message is what its record's feed, its message in Slack or Microsoft Teams and the
//! Execution Logs page show. Its readers tell why it waits from how the message starts, and the
//! page words it in the reader's own language when the whole of it has this form.

use chrono::{DateTime, Datelike, Utc};
use ou_tz::Tz;

/// Why a run waits to page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WaitsFor {
    /// OneUptime AI works on its record first, and may resolve it.
    OneUptimeAi,
    /// The working hours of the on-call rule that started it.
    WorkingHours,
    /// The on-call hours of a schedule its policy pages: nobody is meant to be on call now.
    OnCallHours,
    /// The moment whoever started it named.
    NamedMoment,
}

impl WaitsFor {
    /// How the message of a run that waits for this starts, and how it ends.
    const fn words(self) -> (&'static str, &'static str) {
        match self {
            Self::OneUptimeAi => ("Waiting for OneUptime AI. ", " unless it resolves this."),
            Self::WorkingHours => ("Waiting for working hours. ", "."),
            Self::OnCallHours => ("Waiting for on-call hours. ", "."),
            Self::NamedMoment => ("Waiting. ", "."),
        }
    }

    /// What the run whose message is `message` waits for; `None` when it says something else.
    pub(crate) fn read(message: &str) -> Option<Self> {
        [
            Self::OneUptimeAi,
            Self::WorkingHours,
            Self::OnCallHours,
            Self::NamedMoment,
        ]
        .into_iter()
        .find(|waits_for| message.starts_with(waits_for.words().0))
    }
}

/// A page held back: until when, and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PagingHold {
    /// When paging starts.
    pub(crate) until: DateTime<Utc>,
    pub(crate) waits_for: WaitsFor,
    /// The time zone the moment is told in; UTC without one.
    pub(crate) timezone: Option<String>,
}

impl PagingHold {
    /// What a run held this way from `now` on says: why it waits, and when it pages.
    pub(crate) fn message(&self, now: DateTime<Utc>) -> String {
        let (start, end) = self.waits_for.words();
        let moment = describe_moment(self.until, self.timezone.as_deref(), now);
        format!("{start}Paging starts {moment}{end}")
    }

    /// Of two holds, the one that is over first.
    pub(crate) fn earlier(self, other: Self) -> Self {
        if other.until < self.until {
            other
        } else {
            self
        }
    }
}

/// `at` on the clock of `timezone`, UTC for one that is unknown (`WorkingHours.describeMoment`):
/// the day of the week for the next seven days, "Wed 09:00 (Europe/London)", and the date as
/// well for any other day.
fn describe_moment(at: DateTime<Utc>, timezone: Option<&str>, now: DateTime<Utc>) -> String {
    let (zone, name) = timezone
        .map(str::trim)
        .and_then(|name| Some((name.parse::<Tz>().ok()?, name)))
        .unwrap_or((Tz::UTC, "UTC"));
    let local = at.with_timezone(&zone);
    let (day, today) = (local.date_naive(), now.with_timezone(&zone).date_naive());
    let written = if (0..7).contains(&(day - today).num_days()) {
        "%a %H:%M"
    } else if day.year() == today.year() {
        "%a, %b %-d %H:%M"
    } else {
        "%a, %b %-d, %Y %H:%M"
    };
    format!("{} ({name})", local.format(written))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    fn hold(waits_for: WaitsFor, until: &str, timezone: Option<&str>) -> PagingHold {
        PagingHold {
            until: at(until),
            waits_for,
            timezone: timezone.map(str::to_string),
        }
    }

    /// Node's own test pins the same words, and that the Execution Logs page reads them
    /// (`OnCallDutyPolicyRunWaitReason.test.ts`).
    #[test]
    fn a_waiting_run_says_why_and_until_when_in_the_words_the_dashboard_reads() {
        use WaitsFor::{NamedMoment, OnCallHours, OneUptimeAi, WorkingHours};
        const WEDNESDAY: &str = "2026-11-18T09:00:00Z";
        for (waits_for, until, timezone, message) in [
            (
                WorkingHours,
                WEDNESDAY,
                Some("Europe/London"),
                "Waiting for working hours. Paging starts Wed 09:00 (Europe/London).",
            ),
            (
                OnCallHours,
                WEDNESDAY,
                Some("Europe/London"),
                "Waiting for on-call hours. Paging starts Wed 09:00 (Europe/London).",
            ),
            (
                OneUptimeAi,
                WEDNESDAY,
                None,
                "Waiting for OneUptime AI. Paging starts Wed 09:00 (UTC) unless it resolves this.",
            ),
            (
                NamedMoment,
                "2027-02-03T09:30:00Z",
                None,
                "Waiting. Paging starts Wed, Feb 3, 2027 09:30 (UTC).",
            ),
        ] {
            let said = hold(waits_for, until, timezone).message(at("2026-11-16T10:00:00Z"));
            assert_eq!(said, message);
            assert_eq!(WaitsFor::read(&said), Some(waits_for));
        }
        for other in [
            "",
            "Scheduled.",
            "Waiting for the database.",
            "Execution completed without paging because the incident was resolved.",
        ] {
            assert_eq!(WaitsFor::read(other), None, "{other:?}");
        }
    }

    #[test]
    fn a_moment_is_told_on_the_clock_of_its_zone() {
        for (until, now, timezone, moment) in [
            // The day is the zone's: past midnight in Tokyo, still Sunday in UTC.
            (
                "2026-12-13T16:30:00Z",
                "2026-12-13T10:00:00Z",
                Some(" Asia/Tokyo "),
                "Mon 01:30 (Asia/Tokyo)",
            ),
            (
                "2026-12-13T16:30:00Z",
                "2026-12-13T10:00:00Z",
                Some("Nope/Zone"),
                "Sun 16:30 (UTC)",
            ),
            // The seventh day has this day's name: it is told with its date.
            (
                "2026-12-19T09:05:00Z",
                "2026-12-13T16:00:00Z",
                None,
                "Sat 09:05 (UTC)",
            ),
            (
                "2026-12-20T09:05:00Z",
                "2026-12-13T16:00:00Z",
                None,
                "Sun, Dec 20 09:05 (UTC)",
            ),
            (
                "2027-01-04T09:05:00Z",
                "2026-12-13T16:00:00Z",
                None,
                "Mon, Jan 4, 2027 09:05 (UTC)",
            ),
        ] {
            assert_eq!(describe_moment(at(until), timezone, at(now)), moment);
        }
    }

    #[test]
    fn of_two_holds_the_one_that_is_over_first_counts() {
        let first = hold(WaitsFor::WorkingHours, "2026-12-14T08:00:00Z", None);
        let later = hold(WaitsFor::OneUptimeAi, "2026-12-14T08:00:01Z", None);
        assert_eq!(first.clone().earlier(later.clone()), first);
        assert_eq!(later.clone().earlier(first.clone()), first);
        let same = hold(WaitsFor::OneUptimeAi, "2026-12-14T08:00:00Z", None);
        assert_eq!(first.clone().earlier(same), first);
    }
}
