//! When a level's wait for an answer runs out (Node's `OnCallEscalationWait`): one reading of it
//! for the job that moves a run on and for whatever tells when the next level is paged.

use chrono::{DateTime, Duration, Utc};

/// A wait that ends within this is over. The job that moves runs on comes every minute, a few
/// milliseconds early as often as late: the level it paged a minute ago would otherwise hold
/// the next one back for a whole minute more than the policy says.
const ALMOST_OVER: Duration = Duration::seconds(5);

/// How long a run waits on a level: the minutes its rule said when the level started.
#[derive(Debug, Clone, Copy)]
pub(crate) struct LevelWait {
    started_at: DateTime<Utc>,
    minutes: i64,
}

impl LevelWait {
    /// The wait of `minutes` of a level that started at `started_at`.
    pub(crate) fn new(started_at: DateTime<Utc>, minutes: i64) -> Self {
        Self {
            started_at,
            minutes: minutes.max(0),
        }
    }

    /// When it runs out.
    pub(crate) fn ends_at(self) -> DateTime<Utc> {
        self.started_at + Duration::minutes(self.minutes)
    }

    /// Whether the run moves on at `now`, unless somebody answered.
    pub(crate) fn is_over_at(self, now: DateTime<Utc>) -> bool {
        now >= self.ends_at() - ALMOST_OVER
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wait_is_over_at_the_job_that_comes_a_moment_early() {
        let started_at = Utc::now();
        let after = |millis| started_at + Duration::milliseconds(millis);
        let minute = LevelWait::new(started_at, 1);
        assert_eq!(minute.ends_at(), after(60_000));
        assert!(!minute.is_over_at(after(50_000)));
        assert!(!minute.is_over_at(after(54_999)));
        assert!(minute.is_over_at(after(59_600)));
        assert!(minute.is_over_at(after(60_000)));
        let none = LevelWait::new(started_at, 0);
        assert_eq!(none.ends_at(), started_at);
        assert!(none.is_over_at(started_at));
        assert!(LevelWait::new(started_at, -3).is_over_at(started_at));
    }
}
