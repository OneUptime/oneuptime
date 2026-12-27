//! The scheduled jobs this process registers, each with the record its runs
//! left in PostgreSQL, as OneUptime Health reads them (#14399, Node's
//! `AdminHealthScheduledJobs.ts` and `ScheduledJobRuns.read`).
//!
//! A job [`crate::not_ported::NOT_PORTED_JOBS`] says is not run is not
//! registered, so it is not one that stopped running.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_admin::scheduled_jobs::{
    JobRunRecord, ScheduledJob, ScheduledJobsRead, ScheduledJobsSource, ScheduledJobsUnread,
};
use sqlx::{PgPool, Row};

use crate::cron::{CronExpression, JobDictionary, ScheduledJobRegistration};
use crate::run_history::{RECORDS_SINCE_KEY, RECORDS_SINCE_TTL_SECS, RECORD_TTL_SECS};

/// The longest gap between two of a schedule's next six runs
/// (`CronTab.getIntervalInSeconds`); `None` when it does not read.
fn longest_gap(schedule: &str, now: DateTime<Utc>) -> Option<Duration> {
    let schedule = CronExpression::parse(schedule).ok()?;
    let mut previous = schedule.next_after(now)?;
    let mut longest = Duration::zero();
    for _ in 0..5 {
        let next = schedule.next_after(previous)?;
        longest = longest.max(next - previous);
        previous = next;
    }
    (longest > Duration::zero()).then_some(longest)
}

/// The scheduled jobs `dictionary` registers, with the records of their runs
/// (`ou_scheduled_job_runs`).
#[derive(Debug, Clone)]
pub struct PgRegisteredJobRecords {
    dictionary: Arc<JobDictionary>,
    pool: PgPool,
}

impl PgRegisteredJobRecords {
    /// The jobs `dictionary` registers, whose runs leave their records in `pool`.
    pub fn new(dictionary: Arc<JobDictionary>, pool: PgPool) -> Self {
        Self { dictionary, pool }
    }

    /// Since when runs are recorded - from now on, when none is yet - and each job's record, in
    /// `jobs`' order.
    async fn records(
        &self,
        jobs: &[ScheduledJobRegistration],
        now: DateTime<Utc>,
    ) -> Result<(DateTime<Utc>, Vec<Option<JobRunRecord>>), sqlx::Error> {
        let since_row = sqlx::query(
            r#"INSERT INTO "ou_scheduled_job_runs"
               ("job_name", "attempted_at", "outcome", "updated_at")
               VALUES ($1, $2, 'meta', $2)
               ON CONFLICT ("job_name") DO UPDATE SET
                   "attempted_at" = CASE
                       WHEN "ou_scheduled_job_runs"."updated_at" < $2 - make_interval(secs => $3)
                       THEN EXCLUDED."attempted_at"
                       ELSE "ou_scheduled_job_runs"."attempted_at"
                   END,
                   "updated_at" = EXCLUDED."updated_at"
               RETURNING "attempted_at""#,
        )
        .bind(RECORDS_SINCE_KEY)
        .bind(now)
        .bind(RECORDS_SINCE_TTL_SECS as f64)
        .fetch_one(&self.pool)
        .await?;
        let records_since: DateTime<Utc> = since_row.try_get("attempted_at")?;

        let names: Vec<&str> = jobs.iter().map(|job| job.job_name.as_str()).collect();
        let rows = sqlx::query(
            r#"SELECT "job_name", "attempted_at", "outcome", "started_at", "finished_at",
                      "duration_ms", "succeeded_at", "failed_at", "error",
                      "failures_in_a_row", "skips_in_a_row"
               FROM "ou_scheduled_job_runs"
               WHERE "job_name" = ANY($1::text[])
                 AND "updated_at" >= $2::timestamptz - make_interval(secs => $3)"#,
        )
        .bind(&names)
        .bind(now)
        .bind(RECORD_TTL_SECS as f64)
        .fetch_all(&self.pool)
        .await?;

        let mut by_name: HashMap<String, JobRunRecord> = HashMap::with_capacity(rows.len());
        for row in rows {
            let attempted_at: DateTime<Utc> = row.try_get("attempted_at")?;
            let outcome_raw: String = row.try_get("outcome")?;
            let outcome = matches!(
                outcome_raw.as_str(),
                "success" | "failed" | "timed-out" | "skipped"
            )
            .then_some(outcome_raw);
            let error: Option<String> = row
                .try_get::<Option<String>, _>("error")?
                .filter(|v| !v.is_empty());
            let duration_ms: Option<i64> = row
                .try_get::<Option<i64>, _>("duration_ms")?
                .filter(|took| *took >= 0);
            let failures_in_a_row = row.try_get::<i64, _>("failures_in_a_row")?.max(0);
            let skips_in_a_row = row.try_get::<i64, _>("skips_in_a_row")?.max(0);
            by_name.insert(
                row.try_get("job_name")?,
                JobRunRecord {
                    attempted_at: Some(attempted_at),
                    outcome,
                    started_at: row.try_get("started_at")?,
                    finished_at: row.try_get("finished_at")?,
                    duration_ms,
                    succeeded_at: row.try_get("succeeded_at")?,
                    failed_at: row.try_get("failed_at")?,
                    error,
                    failures_in_a_row,
                    skips_in_a_row,
                },
            );
        }

        let records = names.iter().map(|name| by_name.remove(*name)).collect();
        Ok((records_since, records))
    }
}

#[async_trait]
impl ScheduledJobsSource for PgRegisteredJobRecords {
    async fn read(&self, now: DateTime<Utc>) -> Result<ScheduledJobsRead, ScheduledJobsUnread> {
        let registered = self.dictionary.scheduled_jobs();
        if registered.is_empty() {
            return Err(ScheduledJobsUnread::NoJobsHere);
        }
        let (records_since, records) = self
            .records(&registered, now)
            .await
            .map_err(|err| ScheduledJobsUnread::RecordsUnreadable(err.to_string()))?;
        // A schedule many jobs share is worked out once.
        let mut intervals: BTreeMap<String, Option<Duration>> = BTreeMap::new();
        let jobs = registered
            .into_iter()
            .zip(records)
            .map(|(job, record)| ScheduledJob {
                interval: *intervals
                    .entry(job.schedule.clone())
                    .or_insert_with(|| longest_gap(&job.schedule, now)),
                name: job.job_name,
                schedule: job.schedule,
                queue: job.queue_name.as_str().to_string(),
                is_critical: job.is_critical,
                dispatched_by: job.dispatched_by,
                record,
            })
            .collect();
        Ok(ScheduledJobsRead {
            jobs,
            records_since,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_schedule_s_longest_gap_is_what_three_missed_runs_are_counted_by() {
        // A Wednesday.
        let now = DateTime::from_timestamp(1_797_500_000, 0).unwrap_or_default();
        assert_eq!(longest_gap("* * * * *", now), Some(Duration::minutes(1)));
        assert_eq!(
            longest_gap("*/10 * * * *", now),
            Some(Duration::minutes(10))
        );
        assert_eq!(longest_gap("0 3 * * *", now), Some(Duration::days(1)));
        // Weekdays only: from Friday to Monday.
        assert_eq!(longest_gap("0 9 * * 1-5", now), Some(Duration::days(3)));
        assert_eq!(longest_gap("not a schedule", now), None);
    }
}
