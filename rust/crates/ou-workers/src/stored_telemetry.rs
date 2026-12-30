//! Up to when all that OneUptime received is stored, told to every server (#18855).
//!
//! What reads telemetry by the time it arrived, such as a scheduled detection rule, goes on from
//! where it stopped and never comes back. A server keeps what it receives in its write-ahead log
//! until ClickHouse has it, and stores it under the time it came. So each server that has such a
//! log says every few seconds in `ou_stored_telemetry` up to when all that it received is stored
//! ([`crate::waiting_telemetry`]), and those readers go no further than the one that is furthest
//! behind ([`Storing`]). The last word of a server that is killed stands until it is back and has
//! stored what it left.
//!
//! A server that stores nothing more does not keep them for good: they wait for an hour while
//! another one stores on, and for a day while none does, as nothing comes then that they could
//! read. A server that is gone and had stored everything is waited for ten minutes, for what it
//! took in after its last word.

use chrono::{DateTime, TimeDelta, Utc};
use sqlx::PgPool;
use std::time::Duration;

/// How long the word of a server counts that tells nothing more, and that left nothing on a disk.
/// Another one that was handed its rows has told of them by then.
pub(crate) const COUNTS_WITHOUT_A_LOG: Duration = Duration::from_secs(15);

/// The clocks of servers differ a little: what a reader passed by less than this is not said.
const PASSED_BY: TimeDelta = TimeDelta::minutes(1);

/// PostgreSQL's clock, the one all servers have.
const CLOCK_SQL: &str = "SELECT clock_timestamp()";

/// A place moved on when rows waited there at its last word, and those that wait now came later.
const TELL_SQL: &str = r#"
    WITH "gone" AS (
        DELETE FROM "ou_stored_telemetry"
        WHERE "holder" <> $1
          AND LEAST("counts_until", "told_at" + interval '2 days') < now() - interval '1 hour'
    )
    INSERT INTO "ou_stored_telemetry" AS "log" ("holder", "stored_up_to", "told_at", "counts_until")
    VALUES ($1, $2, $3, coalesce(now() + make_interval(secs => $4), 'infinity'))
    ON CONFLICT ("holder") DO UPDATE SET
        "moved_at" = CASE
            WHEN "log"."stored_up_to" < "log"."told_at"
             AND excluded."stored_up_to" > "log"."stored_up_to" + interval '1 second'
            THEN excluded."told_at"
            ELSE "log"."moved_at"
        END,
        "stored_up_to" = excluded."stored_up_to",
        "told_at" = excluded."told_at",
        "counts_until" = excluded."counts_until""#;

const LEAVE_SQL: &str = r#"
    UPDATE "ou_stored_telemetry" SET "counts_until" = now() + make_interval(secs => $2)
    WHERE "holder" = $1"#;

const FORGET_SQL: &str = r#"DELETE FROM "ou_stored_telemetry" WHERE "holder" = ANY($1)"#;

/// PostgreSQL's clock; up to when all is stored that readers wait for; and from when to when the
/// rest arrived, which they wait for no longer. One log is ahead of another when it stored what
/// came later than the oldest rows there.
const STORING_SQL: &str = r#"
    SELECT now(),
           min("stored_up_to") FILTER (WHERE "counts"),
           min("stored_up_to") FILTER (WHERE "is_given_up"),
           max("told_at") FILTER (WHERE "is_given_up")
    FROM (
        SELECT "stored_up_to", "told_at", "counts",
               NOT "counts" AND "has_rows" AND "told_at" > now() - interval '1 day'
                   AS "is_given_up"
        FROM (
            SELECT "stored_up_to", "told_at", "has_rows",
                   now() < CASE
                       WHEN NOT "has_rows" THEN "told_at" + interval '10 minutes'
                       WHEN "is_passed"
                       THEN GREATEST("moved_at", "stored_up_to") + interval '1 hour'
                       ELSE GREATEST("moved_at", "stored_up_to") + interval '1 day'
                   END AS "counts"
            FROM (
                SELECT "stored_up_to", "told_at", "moved_at",
                       "told_at" - "stored_up_to" >= interval '10 seconds' AS "has_rows",
                       EXISTS (
                           SELECT 1 FROM "ou_stored_telemetry" "other"
                           WHERE "other"."stored_up_to" > "log"."stored_up_to" + interval '1 minute'
                             AND "other"."moved_at" > "log"."stored_up_to" + interval '1 minute'
                       ) AS "is_passed"
                FROM "ou_stored_telemetry" "log" WHERE "counts_until" > now()
            ) "logs"
        ) "judged"
    ) "told""#;

/// PostgreSQL's clock, which a server reads before it looks at its log: what comes in between is
/// not told as stored.
pub(crate) async fn clock(pool: &PgPool) -> Result<DateTime<Utc>, sqlx::Error> {
    sqlx::query_scalar(CLOCK_SQL).fetch_one(pool).await
}

/// Tells that the oldest rows of the log `holder` had waited for `waits` at `looked_at`. It counts
/// until the next word, or for `counts_for`.
pub(crate) async fn tell(
    pool: &PgPool,
    holder: &str,
    looked_at: DateTime<Utc>,
    waits: Option<Duration>,
    counts_for: Option<Duration>,
) -> Result<(), sqlx::Error> {
    let waits = waits.and_then(|waits| TimeDelta::from_std(waits).ok());
    sqlx::query(TELL_SQL)
        .bind(holder)
        .bind(looked_at - waits.unwrap_or_default())
        .bind(looked_at)
        .bind(counts_for.map(|counts_for| counts_for.as_secs_f64()))
        .execute(pool)
        .await?;
    Ok(())
}

/// The server of the log `holder` stops and leaves nothing in it.
pub(crate) async fn leaves_nothing(pool: &PgPool, holder: &str) -> Result<(), sqlx::Error> {
    sqlx::query(LEAVE_SQL)
        .bind(holder)
        .bind(COUNTS_WITHOUT_A_LOG.as_secs_f64())
        .execute(pool)
        .await?;
    Ok(())
}

/// Forgets what was told of `holders`: another log has their rows.
pub(crate) async fn forget(pool: &PgPool, holders: &[String]) -> Result<(), sqlx::Error> {
    sqlx::query(FORGET_SQL).bind(holders).execute(pool).await?;
    Ok(())
}

/// From when to when something arrived.
pub type Arrived = (DateTime<Utc>, DateTime<Utc>);

/// What [`STORING_SQL`] answers.
type Told = (
    DateTime<Utc>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
);

/// How far the storing of what OneUptime received is.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Storing {
    /// Up to when all of it is stored, but for what readers wait for no longer.
    up_to: Option<DateTime<Utc>>,
    /// When that arrived.
    given_up: Option<Arrived>,
}

impl Storing {
    /// What the servers said last.
    ///
    /// # Errors
    ///
    /// When PostgreSQL does not say.
    pub async fn read(pool: &PgPool) -> Result<Self, sqlx::Error> {
        let now = Utc::now();
        let (told_by, up_to, from, until): Told =
            sqlx::query_as(STORING_SQL).fetch_one(pool).await?;
        // By this server's clock, as its readers go by that.
        let here = |at: DateTime<Utc>| now - (told_by - at);
        Ok(Self {
            up_to: up_to.map(here),
            given_up: from.map(here).zip(until.map(here)),
        })
    }

    /// The moment to take for `now` by a reader that stays `settle` behind the clock: an earlier
    /// one while something waits that came before that. A third of `settle` is kept: a row is in
    /// the log a moment after it got its time, and got it by the clock of another server.
    #[must_use]
    pub fn clock(&self, now: DateTime<Utc>, settle: TimeDelta) -> DateTime<Utc> {
        self.up_to
            .map_or(now, |up_to| now.min(up_to + settle * 2 / 3))
    }

    /// When something arrived that a reader has passed which read up to `place`, and that is not
    /// stored: it was not waited for any longer, or is of a server that was away.
    #[must_use]
    pub fn passed(&self, place: DateTime<Utc>) -> Option<Arrived> {
        let waits = self.up_to.map(|up_to| (up_to, place));
        let given_up = self.given_up.map(|(from, until)| (from, until.min(place)));
        [waits, given_up]
            .into_iter()
            .flatten()
            .filter(|(from, until)| *until - *from > PASSED_BY)
            .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::testing::fresh_pool;
    use std::error::Error;

    type TestResult<T = ()> = Result<T, Box<dyn Error>>;

    const MINUTE: Duration = Duration::from_secs(60);
    const SETTLE: TimeDelta = TimeDelta::minutes(2);

    /// A server's word of its log, whose oldest rows wait for `waits` minutes.
    async fn says(pool: &PgPool, holder: &str, waits: Option<u32>) -> TestResult {
        let waits = waits.map(|minutes| MINUTE * minutes);
        tell(pool, holder, clock(pool).await?, waits, None).await?;
        Ok(())
    }

    /// `minutes` pass, in which no server says anything.
    async fn pass(pool: &PgPool, minutes: i32) -> TestResult {
        let earlier = r#"UPDATE "ou_stored_telemetry" SET
            "stored_up_to" = "stored_up_to" - make_interval(mins => $1),
            "told_at" = "told_at" - make_interval(mins => $1),
            "moved_at" = "moved_at" - make_interval(mins => $1),
            "counts_until" = "counts_until" - make_interval(mins => $1)"#;
        sqlx::query(earlier).bind(minutes).execute(pool).await?;
        Ok(())
    }

    /// How many minutes behind today's distance from the clock a reader stays, and from how many
    /// minutes ago to how many it passed what is not stored.
    async fn behind(pool: &PgPool) -> TestResult<(i64, Option<(i64, i64)>)> {
        let (now, storing) = (Utc::now(), Storing::read(pool).await?);
        let ago = |at: DateTime<Utc>| (now - at + TimeDelta::seconds(30)).num_minutes();
        let clock = storing.clock(now, SETTLE);
        let passed = storing.passed(clock - SETTLE);
        let passed = passed.map(|(from, until)| (ago(from), ago(until)));
        // A reader stays 40 of the 120 seconds behind the oldest rows.
        let kept = if clock == now { 0 } else { 80 };
        let clock = clock - TimeDelta::seconds(kept);
        Ok((ago(clock), passed))
    }

    async fn rows(pool: &PgPool) -> TestResult<i64> {
        let count = r#"SELECT count(*) FROM "ou_stored_telemetry""#;
        Ok(sqlx::query_scalar(count).fetch_one(pool).await?)
    }

    #[test]
    fn a_reader_stays_as_far_behind_the_clock_as_ever_while_nothing_waits() {
        let now = Utc::now();
        let of = |seconds: i64| Storing {
            up_to: Some(now - TimeDelta::seconds(seconds)),
            given_up: None,
        };
        for settle in [15, 30, 60, 120].map(TimeDelta::seconds) {
            assert_eq!(Storing::default().clock(now, settle), now);
            // A server says it every five seconds, and rows wait for one or two.
            assert_eq!(of(8).clock(now, settle), now);
            let place = of(600).clock(now, settle) - settle;
            assert_eq!(now - place, TimeDelta::minutes(10) + settle / 3);
            assert_eq!(of(8).passed(now - settle), None);
            assert_eq!(of(600).passed(place), None);
        }
    }

    /// #18855: a reader stops before the oldest rows of any server, and goes on once they are
    /// stored.
    #[tokio::test]
    async fn readers_go_no_further_than_the_server_that_is_furthest_behind() -> TestResult {
        let Some((_database, pool)) = fresh_pool().await? else {
            return Ok(());
        };
        assert_eq!(behind(&pool).await?, (0, None));
        for holder in ["a", "b", "c"] {
            says(&pool, holder, None).await?;
        }
        assert_eq!(behind(&pool).await?, (0, None));
        says(&pool, "b", Some(20)).await?;
        says(&pool, "c", Some(9)).await?;
        assert_eq!(behind(&pool).await?, (20, None));
        says(&pool, "b", None).await?;
        assert_eq!(behind(&pool).await?, (9, None));
        says(&pool, "c", None).await?;
        assert_eq!(behind(&pool).await?, (0, None));
        Ok(())
    }

    /// The last word of a server that is killed stands: what it took in since may be on its disk.
    #[tokio::test]
    async fn readers_wait_for_a_server_that_was_killed() -> TestResult {
        let Some((_database, pool)) = fresh_pool().await? else {
            return Ok(());
        };
        says(&pool, "killed", None).await?;
        pass(&pool, 9).await?;
        // Another one stores on.
        says(&pool, "another", Some(1)).await?;
        says(&pool, "another", None).await?;
        assert_eq!(behind(&pool).await?, (9, None));
        // It is back, with rows it took in before it was killed.
        says(&pool, "killed", Some(9)).await?;
        assert_eq!(behind(&pool).await?, (9, None));
        says(&pool, "killed", None).await?;
        assert_eq!(behind(&pool).await?, (0, None));

        // One that had stored everything is not waited for longer than ten minutes. When it comes
        // back after that with rows, the readers have passed them.
        pass(&pool, 11).await?;
        says(&pool, "another", Some(1)).await?;
        says(&pool, "another", None).await?;
        assert_eq!(behind(&pool).await?, (0, None));
        says(&pool, "killed", Some(11)).await?;
        let storing = Storing::read(&pool).await?;
        let now = Utc::now();
        assert!(storing.clock(now, SETTLE) < now - TimeDelta::minutes(9));
        let passed = storing.passed(now - SETTLE).ok_or("nothing was passed")?;
        assert_eq!((now - passed.0).num_minutes(), 11);
        assert_eq!(passed.1, now - SETTLE);
        Ok(())
    }

    /// A server that stops with everything stored is not waited for, once another that was handed
    /// its rows has had time to tell of them. What it leaves on its disk is.
    #[tokio::test]
    async fn readers_wait_for_what_a_stopped_server_left() -> TestResult {
        let Some((_database, pool)) = fresh_pool().await? else {
            return Ok(());
        };
        says(&pool, "handed over", Some(5)).await?;
        leaves_nothing(&pool, "handed over").await?;
        assert_eq!(behind(&pool).await?, (5, None));
        says(&pool, "left", Some(3)).await?;
        assert_eq!(behind(&pool).await?, (5, None));
        pass(&pool, 1).await?;
        assert_eq!(behind(&pool).await?, (4, None));
        // The next server has taken its log over.
        says(&pool, "next", Some(4)).await?;
        forget(&pool, &["left".to_string()]).await?;
        assert_eq!(behind(&pool).await?, (4, None));
        says(&pool, "next", None).await?;
        assert_eq!(behind(&pool).await?, (0, None));
        // What is told of no more is forgotten after a while.
        assert_eq!(rows(&pool).await?, 2);
        pass(&pool, 70).await?;
        says(&pool, "next", None).await?;
        assert_eq!(rows(&pool).await?, 1);
        Ok(())
    }

    /// Rows that ClickHouse never takes keep readers for an hour while another server stores, and
    /// for a day while none does. Then it is said what was passed.
    #[tokio::test]
    async fn rows_that_are_never_stored_do_not_keep_readers_for_good() -> TestResult {
        let Some((_database, pool)) = fresh_pool().await? else {
            return Ok(());
        };
        // A minute more each time: rows that wait for less than before were stored.
        says(&pool, "stands", Some(1)).await?;
        // The other server has nothing to store.
        says(&pool, "other", None).await?;
        pass(&pool, 239).await?;
        says(&pool, "stands", Some(241)).await?;
        says(&pool, "other", None).await?;
        assert_eq!(behind(&pool).await?, (241, None));

        // It gets something and stores it: the readers go on, and have passed what waits.
        says(&pool, "other", Some(1)).await?;
        says(&pool, "other", None).await?;
        assert_eq!(behind(&pool).await?, (0, Some((241, 2))));
        // Once those rows are stored again the readers wait for the rest of them.
        says(&pool, "stands", Some(180)).await?;
        assert_eq!(behind(&pool).await?, (180, None));
        let place = Utc::now() - SETTLE;
        let passed = Storing::read(&pool).await?.passed(place);
        let minutes = passed.map(|(from, _)| (place - from).num_minutes());
        assert_eq!(minutes, Some(178));
        // It stands still again, and has another hour.
        pass(&pool, 50).await?;
        says(&pool, "stands", Some(231)).await?;
        says(&pool, "other", None).await?;
        assert_eq!(behind(&pool).await?, (231, None));
        pass(&pool, 11).await?;
        says(&pool, "stands", Some(243)).await?;
        says(&pool, "other", None).await?;
        assert_eq!(behind(&pool).await?, (0, Some((243, 2))));

        // The only server is waited for a day.
        const DAY: u32 = 24 * 60;
        forget(&pool, &["other".to_string()]).await?;
        assert_eq!(behind(&pool).await?, (243, None));
        says(&pool, "stands", Some(DAY)).await?;
        assert_eq!(behind(&pool).await?, (i64::from(DAY), None));
        pass(&pool, 24 * 60).await?;
        says(&pool, "stands", Some(2 * DAY + 1)).await?;
        let (minutes, passed) = behind(&pool).await?;
        assert_eq!((minutes, passed.map(|(from, _)| from)), (0, Some(2_881)));
        Ok(())
    }
}
