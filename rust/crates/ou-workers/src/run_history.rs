//! [`PgRunRecorder`]: how each scheduled job's runs end, for OneUptime Health.
//!
//! `ou_scheduled_job_runs` has a row for each job: when its last run began and ended and how, when
//! it last succeeded, with what it said it did, when it last failed, with the first line of the
//! error, and how many runs in a row failed or were skipped. A job's row counts for five weeks
//! after its last run. One more row says since when runs are recorded, and is kept 90 days from
//! the last.
//!
//! The jobs and their queue are in PostgreSQL, so where a job runs, its record can be written: no
//! job is taken for one that stopped because another service was away (#17334).

use crate::execution::{ScheduledJobOutcome, ScheduledJobRunRecord, ScheduledJobRunRecorder};
use chrono::{DateTime, Utc};
use ou_log_redaction::{describe_run_error as shared_describe_run_error, redact_error_summary};
use sqlx::PgPool;

/// The key of the row that says since when runs are recorded.
pub(crate) const RECORDS_SINCE_KEY: &str = "scheduled-job-runs-since";

/// How long a job's record counts after its last run: five weeks.
pub(crate) const RECORD_TTL_SECS: u64 = 35 * 24 * 60 * 60;

/// How long [`RECORDS_SINCE_KEY`] is kept after the last run: 90 days.
pub(crate) const RECORDS_SINCE_TTL_SECS: u64 = 90 * 24 * 60 * 60;

/// Whether a run of the scheduled job `job_name` has begun since `since`, and ended.
pub(crate) async fn has_run_since(
    pool: &PgPool,
    job_name: &str,
    since: DateTime<Utc>,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "ou_scheduled_job_runs"
               WHERE "job_name" = $1 AND "attempted_at" >= $2)"#,
    )
    .bind(job_name)
    .bind(since)
    .fetch_one(pool)
    .await
}

/// [`ScheduledJobRunRecorder`] writing to PostgreSQL (`ou_scheduled_job_runs`).
#[derive(Debug, Clone)]
pub struct PgRunRecorder {
    pool: PgPool,
}

impl PgRunRecorder {
    /// Records into `pool`'s `ou_scheduled_job_runs` table (ensured by `PgJobQueue::ensure_schema`).
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// Writes how `run` ended. A failure keeps what the last success said it did, and a skipped
    /// run the times of the last one that ran.
    pub async fn write(&self, run: &ScheduledJobRunRecord) -> Result<(), sqlx::Error> {
        let outcome = outcome_word(run.outcome);
        let took = (run.finished_at - run.started_at).num_milliseconds().max(0);
        match run.outcome {
            ScheduledJobOutcome::Skipped => {
                sqlx::query(
                    r#"INSERT INTO "ou_scheduled_job_runs"
                       ("job_name", "attempted_at", "outcome", "skips_in_a_row", "failures_in_a_row", "updated_at")
                       VALUES ($1, $2, 'skipped', 1, 0, $3)
                       ON CONFLICT ("job_name") DO UPDATE SET
                           "attempted_at" = EXCLUDED."attempted_at",
                           "outcome" = 'skipped',
                           "skips_in_a_row" = "ou_scheduled_job_runs"."skips_in_a_row" + 1,
                           "updated_at" = EXCLUDED."updated_at""#,
                )
                .bind(&run.job_name)
                .bind(run.started_at)
                .bind(run.finished_at)
                .execute(&self.pool)
                .await?;
            }
            ScheduledJobOutcome::Success => {
                let (records_processed, summary) = match &run.done {
                    Some(done) => (
                        Some(i64::try_from(done.records_processed).unwrap_or(i64::MAX)),
                        Some(describe_run_summary(&done.summary)),
                    ),
                    None => (None, None),
                };
                sqlx::query(
                    r#"INSERT INTO "ou_scheduled_job_runs"
                       ("job_name", "attempted_at", "outcome", "started_at", "finished_at",
                        "duration_ms", "succeeded_at", "failures_in_a_row", "skips_in_a_row",
                        "records_processed", "summary", "updated_at")
                       VALUES ($1, $2, 'success', $2, $3, $4, $3, 0, 0, $5, $6, $3)
                       ON CONFLICT ("job_name") DO UPDATE SET
                           "attempted_at" = EXCLUDED."attempted_at",
                           "outcome" = 'success',
                           "started_at" = EXCLUDED."started_at",
                           "finished_at" = EXCLUDED."finished_at",
                           "duration_ms" = EXCLUDED."duration_ms",
                           "succeeded_at" = EXCLUDED."succeeded_at",
                           "failures_in_a_row" = 0,
                           "skips_in_a_row" = 0,
                           "records_processed" = EXCLUDED."records_processed",
                           "summary" = EXCLUDED."summary",
                           "updated_at" = EXCLUDED."updated_at""#,
                )
                .bind(&run.job_name)
                .bind(run.started_at)
                .bind(run.finished_at)
                .bind(took)
                .bind(records_processed)
                .bind(summary.as_deref())
                .execute(&self.pool)
                .await?;
            }
            ScheduledJobOutcome::Failed | ScheduledJobOutcome::TimedOut => {
                let error = describe_run_error(run.error.as_deref());
                sqlx::query(
                    r#"INSERT INTO "ou_scheduled_job_runs"
                       ("job_name", "attempted_at", "outcome", "started_at", "finished_at",
                        "duration_ms", "failed_at", "error", "failures_in_a_row", "skips_in_a_row",
                        "updated_at")
                       VALUES ($1, $2, $3, $2, $4, $5, $4, $6, 1, 0, $4)
                       ON CONFLICT ("job_name") DO UPDATE SET
                           "attempted_at" = EXCLUDED."attempted_at",
                           "outcome" = EXCLUDED."outcome",
                           "started_at" = EXCLUDED."started_at",
                           "finished_at" = EXCLUDED."finished_at",
                           "duration_ms" = EXCLUDED."duration_ms",
                           "failed_at" = EXCLUDED."failed_at",
                           "error" = EXCLUDED."error",
                           "failures_in_a_row" = "ou_scheduled_job_runs"."failures_in_a_row" + 1,
                           "skips_in_a_row" = 0,
                           "updated_at" = EXCLUDED."updated_at""#,
                )
                .bind(&run.job_name)
                .bind(run.started_at)
                .bind(outcome)
                .bind(run.finished_at)
                .bind(took)
                .bind(&error)
                .execute(&self.pool)
                .await?;
            }
        }
        sqlx::query(
            r#"INSERT INTO "ou_scheduled_job_runs"
               ("job_name", "attempted_at", "outcome", "updated_at")
               VALUES ($1, $2, 'meta', $2)
               ON CONFLICT ("job_name") DO UPDATE SET
                   "attempted_at" = CASE
                       WHEN "ou_scheduled_job_runs"."updated_at" < $2 - make_interval(secs => $3)
                       THEN EXCLUDED."attempted_at"
                       ELSE "ou_scheduled_job_runs"."attempted_at"
                   END,
                   "updated_at" = EXCLUDED."updated_at""#,
        )
        .bind(RECORDS_SINCE_KEY)
        .bind(run.finished_at)
        .bind(RECORDS_SINCE_TTL_SECS as f64)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn write_or_say(self, run: ScheduledJobRunRecord) {
        if let Err(err) = self.write(&run).await {
            tracing::debug!(
                "Could not record how a run of the scheduled job {} ended: {err}",
                run.job_name
            );
        }
    }
}

impl ScheduledJobRunRecorder for PgRunRecorder {
    /// Writes the record in the background: a run never waits for its history, and one that
    /// cannot be written is let go.
    fn record(&self, record: ScheduledJobRunRecord) {
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => drop(runtime.spawn(self.clone().write_or_say(record))),
            Err(_) => tracing::debug!(
                "Could not record how a run of the scheduled job {} ended: no runtime to write it on",
                record.job_name
            ),
        }
    }
}

/// The word Node's history keeps for `outcome` (`ScheduledJobOutcome`).
pub fn outcome_word(outcome: ScheduledJobOutcome) -> &'static str {
    match outcome {
        ScheduledJobOutcome::Success => "success",
        ScheduledJobOutcome::Failed => "failed",
        ScheduledJobOutcome::TimedOut => "timed-out",
        ScheduledJobOutcome::Skipped => "skipped",
    }
}

/// What a record keeps of a run's error (`describeRunError`): delegates to
/// `ou_log_redaction::describe_run_error` so every Node log-redaction rule
/// (including multi-line PEM private key blocks, escaped JSON, `"code"`
/// members, and quoted internal keys) runs *before* taking the first
/// non-blank line and truncating to 300 characters (`#14096`).
pub fn describe_run_error(error: Option<&str>) -> String {
    shared_describe_run_error(error)
}

/// What a record keeps of a success's summary: its first line, without the
/// secrets the log redaction takes out, cut at 300 characters.
pub fn describe_run_summary(summary: &str) -> String {
    redact_error_summary(Some(summary), RUN_SUMMARY_MAX_LEN, "")
}

/// The longest summary a record keeps.
const RUN_SUMMARY_MAX_LEN: usize = 300;

/// Redacts and summarizes an error string using `ou_log_redaction::redact_error_summary`
/// with a custom character cap and empty-input fallback (`#14096`).
#[cfg(any(test, feature = "testkit"))]
pub fn describe_run_error_with_limit(
    error: Option<&str>,
    max_length: usize,
    fallback: &str,
) -> String {
    redact_error_summary(error, max_length, fallback)
}
