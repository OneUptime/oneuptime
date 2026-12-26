//! The reads of a database's tables that were OneUptime's own. Data Security samples some rows of
//! each table once a day, and the database counts that like anybody else's read: a table that only
//! OneUptime reads is an unused one (#19914).

use crate::data_security::content_scan::claim::{CLAIMED_AT, CLAIM_IN_HOURS};
use crate::data_security::content_scan::findings::CONTENT;
use chrono::{DateTime, Duration, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// A database may count a read this much later, and its clock may be off by as much.
const SLACK_IN_SECONDS: i64 = 60;
/// How many of a store's last scans are looked at: a table that the last one left out was read by
/// one before it.
const LAST_SCANS: i64 = 5;
/// After a longer time without a collection, somebody else may have read a table as well.
const LONGEST_GAP_IN_HOURS: i64 = 1;

/// When OneUptime itself read the tables of a store.
#[derive(Debug, Default)]
pub struct OwnReads {
    /// The store's last collection: a counter that moved was moved since.
    counted_at: Option<DateTime<Utc>>,
    /// From when to when each scan may have read a table.
    scans: Vec<(DateTime<Utc>, DateTime<Utc>)>,
}

impl OwnReads {
    /// Those of the store `data_store_id`, before a collection of it is written down.
    ///
    /// # Errors
    ///
    /// When PostgreSQL cannot be read.
    pub(super) async fn of_store(pool: &PgPool, data_store_id: Uuid) -> Result<Self, sqlx::Error> {
        let rows = sqlx::query(
            r#"SELECT store."tableHealthCollectedAt", store."contentScanState"->>$2 AS "claimedAt",
                      scan."startedAt", scan."finishedAt"
               FROM "DataStore" store
               LEFT JOIN LATERAL (
                 SELECT "startedAt", "finishedAt" FROM "DataSecurityScan"
                 WHERE "dataStoreId" = store."_id" AND "kind" = $3
                   AND "startedAt" IS NOT NULL AND "finishedAt" IS NOT NULL
                 ORDER BY "startedAt" DESC
                 LIMIT $4
               ) scan ON true
               WHERE store."_id" = $1"#,
        )
        .bind(data_store_id)
        .bind(CLAIMED_AT)
        .bind(CONTENT)
        .bind(LAST_SCANS)
        .fetch_all(pool)
        .await?;
        let Some(first) = rows.first() else {
            return Ok(Self::default());
        };
        let claimed_at = first
            .try_get::<Option<String>, _>("claimedAt")?
            .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
            .map(|at| at.to_utc());
        let mut finished = Vec::new();
        for row in &rows {
            let ran: (Option<DateTime<Utc>>, Option<DateTime<Utc>>) =
                (row.try_get("startedAt")?, row.try_get("finishedAt")?);
            if let (Some(started_at), Some(finished_at)) = ran {
                finished.push((started_at, finished_at));
            }
        }
        Ok(Self::new(
            first.try_get("tableHealthCollectedAt")?,
            claimed_at,
            finished,
        ))
    }

    /// `finished` are the scans that ended, from when to when each ran. The one that the store was
    /// claimed for at `claimed_at` may still run, for as long as it holds the store.
    pub(super) fn new(
        counted_at: Option<DateTime<Utc>>,
        claimed_at: Option<DateTime<Utc>>,
        finished: Vec<(DateTime<Utc>, DateTime<Utc>)>,
    ) -> Self {
        let running = claimed_at
            .filter(|claimed_at| finished.iter().all(|(_, ended_at)| ended_at < claimed_at))
            .map(|claimed_at| (claimed_at, claimed_at + Duration::hours(CLAIM_IN_HOURS)));
        let slack = Duration::seconds(SLACK_IN_SECONDS);
        Self {
            counted_at,
            scans: finished
                .into_iter()
                .chain(running)
                .map(|(from, to)| (from - slack, to + slack))
                .collect(),
        }
    }

    /// Whether a read at `at` was one of a scan.
    pub(super) fn include(&self, at: DateTime<Utc>) -> bool {
        self.scans.iter().any(|(from, to)| *from <= at && at <= *to)
    }

    /// Whether it was a scan that moved a counter since the last collection, as a collection at
    /// `at` finds it.
    pub(super) fn moved_a_counter(&self, at: DateTime<Utc>) -> bool {
        self.counted_at.is_some_and(|counted_at| {
            at - counted_at <= Duration::hours(LONGEST_GAP_IN_HOURS)
                && self
                    .scans
                    .iter()
                    .any(|(from, to)| *from <= at && counted_at <= *to)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A moment of a day, by its hour and minute.
    fn at(hour: u32, minute: u32) -> DateTime<Utc> {
        chrono::NaiveDate::from_ymd_opt(2026, 12, 20)
            .and_then(|day| day.and_hms_opt(hour, minute, 0))
            .unwrap_or_default()
            .and_utc()
    }

    #[test]
    fn a_read_is_oneuptimes_own_while_a_scan_runs() {
        let finished = vec![(at(3, 0), at(3, 4)), (at(9, 30), at(9, 31))];
        let own = OwnReads::new(Some(at(9, 25)), Some(at(9, 29)), finished.clone());
        for (time, is_own) in [
            (at(2, 58), false),
            (at(3, 0), true),
            (at(3, 5), true),
            (at(3, 6), false),
            (at(9, 30), true),
            (at(9, 33), false),
        ] {
            assert_eq!(own.include(time), is_own, "{time}");
        }
        // The one that began at 9:50 has not ended. It holds its store for an hour.
        let running = OwnReads::new(Some(at(9, 25)), Some(at(9, 50)), finished);
        for (time, is_own) in [
            (at(9, 45), false),
            (at(9, 50), true),
            (at(10, 45), true),
            (at(10, 52), false),
        ] {
            assert_eq!(running.include(time), is_own, "{time}");
        }
        assert!(!OwnReads::default().include(at(9, 30)));
    }

    #[test]
    fn a_counter_was_moved_by_a_scan_between_two_collections() {
        let finished = vec![(at(9, 30), at(9, 32))];
        let moved = |last: Option<DateTime<Utc>>, now| {
            OwnReads::new(last, Some(at(9, 29)), finished.clone()).moved_a_counter(now)
        };
        assert!(!moved(Some(at(9, 20)), at(9, 25)));
        assert!(moved(Some(at(9, 25)), at(9, 31)));
        assert!(moved(Some(at(9, 31)), at(9, 36)));
        assert!(!moved(Some(at(9, 36)), at(9, 41)));
        // Somebody else may have moved it too in all the time that nobody looked.
        assert!(!moved(Some(at(8, 30)), at(9, 36)));
        assert!(!moved(None, at(9, 36)));
    }
}
