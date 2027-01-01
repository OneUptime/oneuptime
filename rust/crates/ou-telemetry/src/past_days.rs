//! How many days long past a project opens at a time.
//!
//! ClickHouse keeps the rows of each day of a table in parts of their own, and each write makes a
//! part of each day it has rows of. What is sent as it happens is of a day or two. A history, sent
//! late or from another tool, is of hundreds of days: sent without a pause, it makes more parts
//! than ClickHouse merges, until it takes no more rows from any project.
//!
//! So a project opens only so many days in a minute. The log writes the rows of a segment together,
//! so a day counts once in it, however many requests have rows of it. A project whose history comes
//! in the order of its time hardly notices. One whose every request has rows of a year opens all
//! its days again with each segment. It then waits, but not before the rest of what it sends has
//! come into the segment that is open to it, where its days cost nothing more.
//!
//! Rows that ClickHouse is given at once, not through the log, count by themselves
//! ([`open_past_days`]).
//!
//! A history is sent with a key that is kept secret. What comes with one that anyone can read has
//! an allowance of its own, a smaller one, and holds up nothing that the project sends with its
//! other keys.

use chrono::{DateTime, Utc};
use ou_db_ch::insert_partitions::{day_column, first_recent_day, MERGEABLE_MAX_PARTITIONS};
use ou_wire::text_of_row;
use parking_lot::Mutex;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;
use std::time::Duration;
use thiserror::Error;
use tokio::time::Instant;

/// The most days, those of each table for themselves, that the rows of one request are of, where
/// each of its parts counts. One that is stored at once comes to as many only where the server
/// takes a history of ten years.
pub(crate) const MAX_PAST_DAYS_OF_REQUEST: usize = 4_000;
/// The most with a key that anyone can read. A phone keeps telemetry for no such time.
pub(crate) const MAX_PAST_DAYS_OF_PUBLIC_REQUEST: usize = 180;
/// How long a project has for each day it opens: 600 of them a minute. That is as many as leave
/// ClickHouse the time to merge them, and so few that several projects can send a history at once.
const TIME_FOR_A_DAY: Duration = Duration::from_millis(100);
/// How long it has with a key that anyone can read: 60 a minute. Nobody sends a history with one,
/// and many are known to whoever wants to send with them.
const TIME_FOR_A_PUBLIC_DAY: Duration = Duration::from_secs(1);
/// How far ahead of that it may be when it sends a request.
const AT_ONCE: Duration = Duration::from_secs(180);
/// How long the log waits for more rows once it has some of past days: what comes with them is
/// written with them, such as the other requests that a project sends again after it had to wait.
const WRITTEN_TOGETHER: Duration = Duration::from_secs(1);
/// What goes to ClickHouse at once, of more past days than this, may be written by itself: beside
/// them it can have rows of today, of the days before and of tomorrow.
const WRITTEN_ALONE: usize = MERGEABLE_MAX_PARTITIONS - 9;

/// A day, as a time begins with it: `YYYY-MM-DD`.
type Day = [u8; 10];

/// The days long past that the rows of a request are of.
#[derive(Debug)]
pub(crate) struct PastDays {
    /// The first day that is none of them.
    recent: Day,
    of_tables: HashMap<&'static str, HashSet<Day>>,
}

impl PastDays {
    /// None yet, of a request that arrived at `now`.
    pub(crate) fn before(now: DateTime<Utc>) -> Self {
        Self {
            recent: day_of(&first_recent_day(now)).unwrap_or_default(),
            of_tables: HashMap::new(),
        }
    }

    /// Adds the day of `line`, a row of `table`.
    pub(crate) fn add_line(&mut self, table: &'static str, line: &[u8]) {
        if let Some(time) = day_column(table).and_then(|column| text_of_row(line, column)) {
            self.add(table, &time);
        }
    }

    /// Adds the day of `time`, that of a row of `table`.
    pub(crate) fn add(&mut self, table: &'static str, time: &str) {
        if let Some(day) = day_of(time).filter(|day| *day < self.recent) {
            self.of_tables.entry(table).or_default().insert(day);
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.of_tables.values().map(HashSet::len).sum()
    }

    pub(crate) fn clear(&mut self) {
        self.of_tables.clear();
    }
}

fn day_of(time: &str) -> Option<Day> {
    time.as_bytes().first_chunk().copied()
}

/// A project that opened so many days that it has to wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("Telemetry of many different days long past was sent for this project, more than is stored at once. Send this request again in {seconds} seconds. A history is stored fastest in the order of its time, with few days in each request. An OpenTelemetry Collector that sends one in another order needs max_elapsed_time: 0 under retry_on_failure, or it drops what is refused for some minutes.")]
pub struct TooManyPastDays {
    /// In how many seconds its next request is let in.
    pub seconds: u64,
}

/// Which rows ClickHouse writes together, so that a day makes one part for all of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Together {
    /// Those of a segment of the log, whoever sent them.
    Segment(u64),
    /// Those it is given within a second.
    Second(i64),
    /// Those of one request alone.
    Request,
}

/// What a project opened lately.
#[derive(Debug)]
struct Opened {
    /// When it has had the time for all of them.
    until: Instant,
    /// Those that are counted for the rows that are written `together`.
    days: HashSet<(&'static str, Day)>,
    together: Together,
    /// Whether a request was let in for these rows. Then others may come too: as they are written
    /// with them, each day costs once.
    is_open: bool,
}

/// The days long past that each project opened lately.
#[derive(Debug, Default)]
pub(crate) struct OpenedPastDays {
    state: Mutex<OpenedState>,
}

#[derive(Debug, Default)]
struct OpenedState {
    /// By project, and by whether they were sent with a key that anyone can read.
    projects: HashMap<(String, bool), Opened>,
    /// When the first rows of past days came that the log does not write yet.
    since: Option<Instant>,
}

impl OpenedState {
    /// What a project opened lately, for rows that are written `together`.
    fn of_project(
        &mut self,
        project_id: &str,
        is_public: bool,
        together: Together,
        now: Instant,
    ) -> &mut Opened {
        self.projects.retain(|_, opened| opened.until > now);
        let of_key = (project_id.to_string(), is_public);
        let opened = self.projects.entry(of_key).or_insert_with(|| Opened {
            until: now,
            days: HashSet::new(),
            together,
            is_open: false,
        });
        if opened.together != together || together == Together::Request {
            opened.days.clear();
            opened.together = together;
            opened.is_open = false;
        }
        opened
    }
}

impl Opened {
    /// Gives the project the time it has for those of `days` that are not counted yet.
    fn count(&mut self, days: &PastDays, is_public: bool) {
        let of_tables = days.of_tables.iter();
        let days = of_tables.flat_map(|(table, days)| days.iter().map(move |day| (*table, *day)));
        let count = days.filter(|day| self.days.insert(*day)).count();
        let time_for_a_day = if is_public {
            TIME_FOR_A_PUBLIC_DAY
        } else {
            TIME_FOR_A_DAY
        };
        self.until += time_for_a_day.saturating_mul(u32::try_from(count).unwrap_or(u32::MAX));
    }
}

impl OpenedPastDays {
    /// Counts the `days` that rows of `project_id` are to open, sent with a key that anyone can
    /// read or not, and written `together` with others. They may be none yet, of a request whose
    /// other parts may open some.
    ///
    /// # Errors
    ///
    /// The project has to wait first. Nothing is counted then.
    pub(crate) fn open(
        &self,
        project_id: &str,
        is_public: bool,
        days: &PastDays,
        together: Together,
    ) -> Result<(), TooManyPastDays> {
        let now = Instant::now();
        let mut state = self.state.lock();
        let opened = state.of_project(project_id, is_public, together, now);
        let wait = opened.until.saturating_duration_since(now + AT_ONCE);
        if wait.is_zero() {
            opened.is_open = matches!(together, Together::Segment(_)) && !is_public;
        } else if !opened.is_open {
            return Err(TooManyPastDays {
                seconds: wait.as_secs() + 1,
            });
        }
        opened.count(days, is_public);
        if days.len() > 0 {
            state.since.get_or_insert(now);
        }
        Ok(())
    }

    /// Counts the `days` of rows that are stored, as [`Self::open`] does, whether the project has
    /// to wait or not.
    pub(crate) fn count(
        &self,
        project_id: &str,
        is_public: bool,
        days: &PastDays,
        together: Together,
    ) {
        if days.len() == 0 {
            return;
        }
        let now = Instant::now();
        let mut state = self.state.lock();
        let opened = state.of_project(project_id, is_public, together, now);
        opened.count(days, is_public);
        state.since.get_or_insert(now);
    }

    /// When the log writes the rows that it has, if not at once: some of past days wait for what
    /// comes with them, so that each of their days makes a part in few writes.
    pub(crate) fn next_write(&self) -> Option<Instant> {
        let since = self.state.lock().since;
        since.map(|since| since + WRITTEN_TOGETHER)
    }

    /// Says that the log writes the rows that it has. Those that come from now on wait for others
    /// of their own.
    pub(crate) fn begin_write(&self) {
        self.state.lock().since = None;
    }
}

/// The days that each project opened lately with rows that did not go through the log.
static OPENED_WITHOUT_LOG: LazyLock<OpenedPastDays> = LazyLock::new(OpenedPastDays::default);

/// Counts the days long past that `rows` are of, each given as its table and the time it is stored
/// under. They came from `project_id`, sent with a key that it keeps secret, and ClickHouse is
/// given them at once, not through the log. So each request makes parts of its own, but for small
/// ones, which ClickHouse merges when they come within a second.
///
/// # Errors
///
/// The project has to wait first: none of the rows is to be stored.
pub fn open_past_days<T: AsRef<str>>(
    project_id: &str,
    rows: impl IntoIterator<Item = (&'static str, T)>,
) -> Result<(), TooManyPastDays> {
    let now = Utc::now();
    let mut days = PastDays::before(now);
    for (table, time) in rows {
        days.add(table, time.as_ref());
    }
    if days.len() == 0 {
        return Ok(());
    }
    let together = if days.len() > WRITTEN_ALONE {
        Together::Request
    } else {
        Together::Second(now.timestamp())
    };
    OPENED_WITHOUT_LOG.open(project_id, false, &days, together)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{TABLE_EXCEPTION_V3, TABLE_LOG_V3};
    use chrono::TimeDelta;

    /// `days` days of logs and of exceptions, the last of them `from` days ago.
    fn days(from: i64, days: i64) -> PastDays {
        let now = Utc::now();
        let mut past = PastDays::before(now);
        for day in from..from + days {
            let time = (now - TimeDelta::days(day)).format("%Y-%m-%d %H:%M:%S%.6f");
            let line = format!(r#"{{"_id":"1","time":"{time}","body":"a"}}"#);
            past.add_line(TABLE_LOG_V3, line.as_bytes());
            past.add(TABLE_EXCEPTION_V3, &time.to_string());
        }
        past
    }

    /// Opens `days` for rows of `project_id` that go into segment `segment` of the log.
    fn open(
        opened: &OpenedPastDays,
        (project_id, is_public): (&str, bool),
        days: &PastDays,
        segment: u64,
    ) -> Result<(), TooManyPastDays> {
        opened.open(project_id, is_public, days, Together::Segment(segment))
    }

    const SHOP: (&str, bool) = ("shop", false);

    #[test]
    fn what_is_sent_as_it_happens_is_of_no_past_day() {
        assert_eq!(days(-1, 9).len(), 0);
        assert_eq!(days(-1, 10).len(), 2);
        assert_eq!(days(30, 3).len(), 6);
    }

    /// Twenty requests a second, which come to a new day each second, for a year.
    #[tokio::test(start_paused = true)]
    async fn a_history_in_the_order_of_its_time_is_not_held_up() {
        let opened = OpenedPastDays::default();
        for request in 0..7_300 {
            let second = request / 20;
            let answer = open(&opened, SHOP, &days(370 - second, 2), second.unsigned_abs());
            assert_eq!(answer, Ok(()), "request {request}");
            tokio::time::advance(Duration::from_millis(50)).await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_project_that_opens_many_days_waits_for_as_long_as_it_is_told() {
        let opened = OpenedPastDays::default();
        // 4,000 days take 400 seconds, and it may be 180 ahead.
        assert_eq!(open(&opened, SHOP, &days(10, 2_000), 1), Ok(()));
        let few = days(10, 1);
        let refused = Err(TooManyPastDays { seconds: 221 });
        assert_eq!(open(&opened, SHOP, &few, 2), refused);
        // Nobody else does, and neither does the rest of a request that is stored in part.
        assert_eq!(open(&opened, ("bank", false), &few, 2), Ok(()));
        assert_eq!(open(&opened, ("shop", true), &few, 2), Ok(()));
        tokio::time::advance(Duration::from_secs(219)).await;
        assert!(open(&opened, SHOP, &few, 2).is_err());
        tokio::time::advance(Duration::from_secs(2)).await;
        assert_eq!(open(&opened, SHOP, &few, 2), Ok(()));
        opened.count("shop", false, &days(10, 2_000), Together::Segment(3));
        assert!(open(&opened, SHOP, &few, 4).is_err());
    }

    /// An import whose every request has rows of a year, as those of a metric exported by itself.
    #[tokio::test(start_paused = true)]
    async fn a_day_counts_once_in_each_segment_of_the_log() {
        let opened = OpenedPastDays::default();
        let year = days(10, 365);
        for segment in 0..3 {
            for request in 0..100 {
                let answer = open(&opened, SHOP, &year, segment);
                assert_eq!(answer, Ok(()), "request {request} of segment {segment}");
            }
        }
        // Three times 73 seconds, of which it may be 180 ahead.
        let refused = Err(TooManyPastDays { seconds: 40 });
        assert_eq!(open(&opened, SHOP, &year, 3), refused);

        // What is sent with a key that anyone can read is let in by itself alone.
        let public = ("shop", true);
        assert_eq!(open(&opened, public, &days(10, 91), 3), Ok(()));
        let refused = Err(TooManyPastDays { seconds: 3 });
        assert_eq!(open(&opened, public, &days(10, 1), 3), refused);
    }

    /// Small ones of the same second make a part of a day together, and each large one its own.
    #[tokio::test(start_paused = true)]
    async fn rows_that_do_not_go_through_the_log_count_for_each_large_request() {
        for (of_each, taken) in [(91, 100), (92, 20)] {
            let project_id = format!("sends {of_each} days");
            let now = Utc::now();
            let row = |day| (TABLE_LOG_V3, (now - TimeDelta::days(day)).to_rfc3339());
            let answers =
                (0..100).map(|_| open_past_days(&project_id, (10..10 + of_each).map(row)));
            let answered = answers.filter(Result::is_ok).count();
            assert_eq!(answered, taken, "{of_each} days in each");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn the_log_waits_a_second_from_the_first_rows_of_past_days_on() {
        let opened = OpenedPastDays::default();
        assert_eq!(open(&opened, SHOP, &days(1, 1), 1), Ok(()));
        assert_eq!(opened.next_write(), None);
        for _ in 0..2 {
            let written = Some(Instant::now() + WRITTEN_TOGETHER);
            for _ in 0..3 {
                assert_eq!(open(&opened, SHOP, &days(10, 1), 1), Ok(()));
                assert_eq!(opened.next_write(), written);
                tokio::time::advance(WRITTEN_TOGETHER / 2).await;
            }
            opened.begin_write();
            assert_eq!(opened.next_write(), None);
        }
    }
}
