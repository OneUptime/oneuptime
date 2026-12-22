//! The scheduled jobs this process registers, each with the record its runs
//! left in Valkey, as OneUptime Health reads them (#14399, Node's
//! `AdminHealthScheduledJobs.ts` and `ScheduledJobRuns.read`).
//!
//! A job [`crate::not_ported::NOT_PORTED_JOBS`] says is not run is not
//! registered, so it is not one that stopped running.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use fred::interfaces::{ClientLike, KeysInterface, LuaInterface};
use fred::types::{ClusterHash, CustomCommand, Value};
use ou_admin::scheduled_jobs::{
    JobRunRecord, ScheduledJob, ScheduledJobsRead, ScheduledJobsSource, ScheduledJobsUnread,
};
use ou_cache::ValkeyCacheBackend;
use sqlx::{PgPool, Row};

use crate::cron::{CronExpression, JobDictionary, ScheduledJobRegistration};
use crate::run_history::{
    PgRunRecorder, ValkeyRunRecorder, RECORDS_SINCE_TTL_SECS, RECORD_SINCE, RECORD_TTL_SECS,
};

/// The jobs of `dictionary`, with their records in `valkey`.
#[derive(Debug, Clone)]
pub struct RegisteredJobRecords {
    dictionary: Arc<JobDictionary>,
    valkey: Arc<ValkeyCacheBackend>,
    keys: ValkeyRunRecorder,
}

impl RegisteredJobRecords {
    /// The jobs `dictionary` registers, whose runs leave their records in `valkey`.
    pub fn new(dictionary: Arc<JobDictionary>, valkey: Arc<ValkeyCacheBackend>) -> Self {
        let keys = ValkeyRunRecorder::new(valkey.client().clone());
        Self {
            dictionary,
            valkey,
            keys,
        }
    }

    /// Reads records under `prefix`, for tests that share a Valkey.
    pub fn with_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.keys = self.keys.with_key_prefix(prefix);
        self
    }

    /// Since when runs are recorded - from now on, when none is yet - and
    /// each job's record, in `jobs`' order.
    async fn records(
        &self,
        jobs: &[ScheduledJobRegistration],
        now: DateTime<Utc>,
    ) -> Result<(DateTime<Utc>, Vec<Option<JobRunRecord>>), fred::error::Error> {
        let client = self.valkey.client();
        let since_key = self.keys.records_since_key();
        let since: Vec<String> = vec![
            crate::run_history::iso(now),
            RECORDS_SINCE_TTL_SECS.to_string(),
        ];
        client
            .eval::<(), _, _, _>(RECORD_SINCE, vec![since_key.clone()], since)
            .await?;
        let records_since = client
            .get::<Option<String>, _>(since_key)
            .await?
            .as_deref()
            .and_then(time_of)
            .unwrap_or(now);
        let pipeline = client.pipeline();
        for job in jobs {
            pipeline
                .custom::<(), _>(
                    CustomCommand::new_static("HGETALL", ClusterHash::FirstKey, false),
                    vec![self.keys.record_key(&job.job_name)],
                )
                .await?;
        }
        let mut records = Vec::with_capacity(jobs.len());
        for answer in pipeline.try_all::<Value>().await {
            let fields: HashMap<String, String> = answer?.convert()?;
            records.push(record_of(&fields));
        }
        Ok((records_since, records))
    }
}

/// An ISO time, when it reads.
fn time_of(text: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// A job's record of its runs (`toScheduledJobRunRecord`); `None` for a job
/// with none.
fn record_of(fields: &HashMap<String, String>) -> Option<JobRunRecord> {
    let text = |name: &str| fields.get(name).filter(|value| !value.is_empty());
    let time = |name: &str| text(name).and_then(|value| time_of(value));
    let count = |name: &str| text(name).and_then(|value| value.parse::<i64>().ok());
    let record = JobRunRecord {
        attempted_at: time("attemptedAt"),
        outcome: text("outcome")
            .filter(|outcome| {
                matches!(
                    outcome.as_str(),
                    "success" | "failed" | "timed-out" | "skipped"
                )
            })
            .cloned(),
        started_at: time("startedAt"),
        finished_at: time("finishedAt"),
        duration_ms: count("durationMs").filter(|took| *took >= 0),
        succeeded_at: time("succeededAt"),
        failed_at: time("failedAt"),
        error: text("error").cloned(),
        failures_in_a_row: count("failuresInARow").unwrap_or(0).max(0),
        skips_in_a_row: count("skipsInARow").unwrap_or(0).max(0),
    };
    record.attempted_at.is_some().then_some(record)
}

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

#[async_trait]
impl ScheduledJobsSource for RegisteredJobRecords {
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

/// The scheduled jobs `dictionary` registers, with their run records stored in
/// PostgreSQL (`ou_scheduled_job_runs`), for single-node zero-Valkey servers.
#[derive(Debug, Clone)]
pub struct PgRegisteredJobRecords {
    dictionary: Arc<JobDictionary>,
    pool: PgPool,
    keys: PgRunRecorder,
}

impl PgRegisteredJobRecords {
    /// The jobs `dictionary` registers, whose runs leave their records in `pool`.
    pub fn new(dictionary: Arc<JobDictionary>, pool: PgPool) -> Self {
        let keys = PgRunRecorder::new(pool.clone());
        Self {
            dictionary,
            pool,
            keys,
        }
    }

    /// Reads records under `prefix`, for tests sharing a PostgreSQL database.
    pub fn with_key_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.keys = self.keys.with_key_prefix(prefix);
        self
    }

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
        .bind(self.keys.records_since_row_key())
        .bind(now)
        .bind(RECORDS_SINCE_TTL_SECS as f64)
        .fetch_one(&self.pool)
        .await?;
        let records_since: DateTime<Utc> = since_row.try_get("attempted_at")?;

        let keys: Vec<String> = jobs
            .iter()
            .map(|job| self.keys.row_key(&job.job_name))
            .collect();
        let rows = sqlx::query(
            r#"SELECT "job_name", "attempted_at", "outcome", "started_at", "finished_at",
                      "duration_ms", "succeeded_at", "failed_at", "error",
                      "failures_in_a_row", "skips_in_a_row"
               FROM "ou_scheduled_job_runs"
               WHERE "job_name" = ANY($1::text[])
                 AND "updated_at" >= $2 - make_interval(secs => $3)"#,
        )
        .bind(&keys)
        .bind(now)
        .bind(RECORD_TTL_SECS as f64)
        .fetch_all(&self.pool)
        .await?;

        let mut by_key: HashMap<String, JobRunRecord> = HashMap::with_capacity(rows.len());
        for row in rows {
            let job_key: String = row.try_get("job_name")?;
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
            by_key.insert(
                job_key,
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

        let records = keys.into_iter().map(|key| by_key.remove(&key)).collect();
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

    #[test]
    fn a_record_reads_as_the_run_history_writes_it() {
        let fields = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
                .collect()
        };
        assert_eq!(record_of(&HashMap::new()), None);
        assert_eq!(record_of(&fields(&[("attemptedAt", "soon")])), None);
        let record = record_of(&fields(&[
            ("attemptedAt", "2026-12-17T09:00:00.000Z"),
            ("outcome", "failed"),
            ("durationMs", "1200"),
            ("error", "refused"),
            ("failuresInARow", "4"),
            ("skipsInARow", "-2"),
            ("succeededAt", ""),
        ]))
        .unwrap_or_default();
        assert_eq!(record.outcome.as_deref(), Some("failed"));
        assert_eq!(record.duration_ms, Some(1200));
        assert_eq!((record.failures_in_a_row, record.skips_in_a_row), (4, 0));
        assert_eq!(record.succeeded_at, None);
        assert_eq!(
            record_of(&fields(&[
                ("attemptedAt", "2026-12-17T09:00:00.000Z"),
                ("outcome", "odd"),
            ]))
            .and_then(|record| record.outcome),
            None
        );
    }
}
