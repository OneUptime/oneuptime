//! The clock scheduled runs are queued and fall due by: the queue's own, which is PostgreSQL's.
//!
//! A server's clock can be wrong. Were a due time worked out by it and compared with
//! PostgreSQL's, a server that is behind would find every time gone by and queue nothing, and
//! with one that is ahead each job would run as much later (#17522). So a server reads the
//! queue's clock before it queues runs, and counts on from there by a clock that nobody sets.
//! It asks its own only to say in the log how far off it is.

use crate::queue_backends::{answered_within, QUICK_ANSWER_LIMIT};
use crate::{WorkerError, WorkerQueueBackend};
use chrono::{DateTime, TimeDelta, Utc};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long a look at the queue's clock is good for: its runs are often queued one after another.
const GOOD_FOR: Duration = Duration::from_secs(1);

/// How far apart two clocks are before the log says so: as far as OneUptime Health finds worth
/// a look (`clock-skew`).
const WORTH_SAYING: TimeDelta = TimeDelta::seconds(2);

/// How close together they are before it says that they agree again.
const AGREED: TimeDelta = TimeDelta::seconds(1);

/// How much less than it should the queue's clock says once it was set back. One that is only
/// kept right is slowed down by far less from one look to the next.
const SET_BACK: TimeDelta = TimeDelta::seconds(1);

/// Tells a server's time.
type ServerClock = Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>;

/// What a server knows of the queue's clock.
pub(crate) struct QueueClock {
    /// This server's own clock.
    server: ServerClock,
    known: Mutex<Known>,
}

#[derive(Default)]
struct Known {
    /// What the queue's clock said last, and when that was heard.
    said: Option<(DateTime<Utc>, Instant)>,
    /// How often it was found to have been set back.
    times_set_back: u64,
    /// Whether the log says that this server's clock is off.
    is_off: bool,
}

impl Default for QueueClock {
    fn default() -> Self {
        Self::beside(Arc::new(Utc::now))
    }
}

impl QueueClock {
    /// The queue's clock, not read yet, of a server whose own is `server`.
    pub(crate) fn beside(server: ServerClock) -> Self {
        Self {
            server,
            known: Mutex::default(),
        }
    }

    /// Asks `queue` for its time, and tells it. While it cannot be asked its time is counted on
    /// from what its clock said last; `None` when it never could.
    pub(crate) async fn ask(&self, queue: &dyn WorkerQueueBackend) -> Option<DateTime<Utc>> {
        if let Err(error) = self.read(queue).await {
            tracing::warn!(
                %error,
                "Could not read PostgreSQL's clock, by which scheduled jobs fall due"
            );
        }
        self.now()
    }

    /// The queue's time by now, counted on from what its clock said last. `None` until it was
    /// asked.
    pub(crate) fn now(&self) -> Option<DateTime<Utc>> {
        let last = self.known.lock().said?;
        Some(counted_on(last, Instant::now()))
    }

    /// How often the queue's clock was set back so far. It is then further from every time that
    /// was still to come.
    pub(crate) fn times_set_back(&self) -> u64 {
        self.known.lock().times_set_back
    }

    async fn read(&self, queue: &dyn WorkerQueueBackend) -> Result<(), WorkerError> {
        let last = self.known.lock().said;
        if last.is_some_and(|(_, heard)| heard.elapsed() < GOOD_FOR) {
            return Ok(());
        }
        let (asked, before) = (Instant::now(), (self.server)());
        let said = answered_within(QUICK_ANSWER_LIMIT, queue.now()).await?;
        let (heard, after) = (Instant::now(), (self.server)());
        // However long the answer took, it is from after the question.
        let is_set_back = last.is_some_and(|last| said + SET_BACK < counted_on(last, asked));
        let mut known = self.known.lock();
        known.said = Some((said, heard));
        known.times_set_back += u64::from(is_set_back);
        known.say_difference(said, before, after);
        Ok(())
    }
}

impl Known {
    /// Says once that this server's clock is off, and once that it is right again. The queue's
    /// said `said` between this server's times `before` and `after`: how long the answer took
    /// is not held against either.
    fn say_difference(&mut self, said: DateTime<Utc>, before: DateTime<Utc>, after: DateTime<Utc>) {
        let (behind_at_least, behind_at_most) = (said - after, said - before);
        let off = if behind_at_least > WORTH_SAYING {
            Some((behind_at_least, "behind"))
        } else if behind_at_most < -WORTH_SAYING {
            Some((-behind_at_most, "ahead of"))
        } else {
            None
        };
        if let Some((by, side)) = off {
            if !std::mem::replace(&mut self.is_off, true) {
                tracing::warn!(
                    "This server's clock is {} seconds {side} PostgreSQL's. Scheduled jobs still run on time, by PostgreSQL's clock, but every time this server writes itself is off by as much. Turn on time sync, with chrony or systemd-timesyncd, on this server's host and on PostgreSQL's.",
                    (by + TimeDelta::milliseconds(500)).num_seconds()
                );
            }
        } else if self.is_off && behind_at_least > -AGREED && behind_at_most < AGREED {
            self.is_off = false;
            tracing::info!("This server's clock agrees with PostgreSQL's again.");
        }
    }
}

/// The time of a clock at `at` that said `said` when it was `heard`.
fn counted_on((said, heard): (DateTime<Utc>, Instant), at: Instant) -> DateTime<Utc> {
    TimeDelta::from_std(at.saturating_duration_since(heard))
        .ok()
        .and_then(|since| said.checked_add_signed(since))
        .unwrap_or(said)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InMemoryQueueBackend;
    use ou_testkit::CapturedLog;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// What the log says as the queue's clock says each time of `heard`, in seconds, between
    /// two of the server's.
    fn log_of(heard: &[(i64, i64, i64)]) -> Vec<String> {
        let log = CapturedLog::default();
        let _listening = log.listen();
        let at = |seconds| DateTime::UNIX_EPOCH + TimeDelta::seconds(seconds);
        let mut known = Known::default();
        for (said, before, after) in heard {
            known.say_difference(at(*said), at(*before), at(*after));
        }
        log.lines()
    }

    /// The log says once by how much the clocks differ, not at every look, and says it again
    /// only when they agreed in between.
    #[test]
    fn the_log_says_once_by_how_much_the_clocks_differ() {
        assert_eq!(log_of(&[(0, 0, 0), (1, 0, 0), (2, 0, 0)]), [""; 0]);
        let off = [(62, 0, 0), (63, 0, 0), (2, 0, 0), (64, 0, 0)];
        let said = log_of(&off);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(
            said[0].contains("This server's clock is 62 seconds behind PostgreSQL's."),
            "{said:?}"
        );
        let said = log_of(&[&off[..], &[(0, 0, 0), (0, 0, 0), (-300, 0, 0)]].concat());
        assert_eq!(said.len(), 3, "{said:?}");
        assert!(
            said[1].contains("agrees with PostgreSQL's again"),
            "{said:?}"
        );
        assert!(
            said[2].contains("This server's clock is 300 seconds ahead of PostgreSQL's."),
            "{said:?}"
        );
    }

    /// A slow answer proves less, never more: neither that two clocks differ nor that they agree.
    #[test]
    fn a_slow_answer_is_not_held_against_a_clock() {
        assert_eq!(log_of(&[(0, 0, 10), (5, 0, 10), (10, 0, 10)]), [""; 0]);
        let said = log_of(&[(62, 0, 10), (5, 0, 10)]);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains(" 52 seconds behind "), "{said:?}");
        let said = log_of(&[(-60, 0, 10)]);
        assert!(said[0].contains(" 60 seconds ahead of "), "{said:?}");
    }

    /// The queue's time does not depend on the server's, however far off that is, and is not
    /// known before the queue was asked.
    #[tokio::test]
    async fn the_queues_time_is_not_the_servers() -> TestResult {
        let queue = InMemoryQueueBackend::new();
        for off in [-600, -5, 5, 600] {
            let clock = QueueClock::beside(Arc::new(move || Utc::now() + TimeDelta::seconds(off)));
            assert_eq!(clock.now(), None);
            let before = Utc::now();
            let now = clock.ask(&queue).await.ok_or("it was asked")?;
            assert!(now >= before && now <= Utc::now(), "{off}: {now} {before}");
        }
        Ok(())
    }
}
