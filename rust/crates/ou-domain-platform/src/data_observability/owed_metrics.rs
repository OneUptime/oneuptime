//! The metrics that a check, a reconciliation or a pipeline's run still owes its monitor.
//!
//! What was found is noted in PostgreSQL, and its monitor hears of it by a metric in ClickHouse.
//! Rows that ClickHouse does not have yet are a job on the worker queue
//! ([`WRITE_OWED_METRICS_JOB`]), queued in the transaction that notes what they say: once the one
//! is there, so is the other. The job writes them, and comes again for as long as ClickHouse does
//! not take them.
//!
//! A row can be written twice this way, when the server stops in between or an answer is lost.
//! That changes nothing for the monitors of these metrics, which read the highest or the lowest
//! value of their window.
//!
//! What changed in a table is owed by the table itself, to its next collection
//! ([`table_health_ingest`](super::table_health_ingest)).

use super::check_ingest::{DATA_CHECK_METRICS, RUN_STATUS_FAILED, RUN_STATUS_RAN};
use super::metric_rows::{
    set_row_time, write_metric_rows, ClickHouseMetricRowsWriter, MetricCatalog, MetricDefinition,
    MetricRowsWriter, METRIC_ROWS_PER_INSERT,
};
use super::pipeline_schedule_check::DATA_PIPELINE_METRICS;
use super::reconciliation_compare::DATA_RECONCILIATION_METRICS;
use crate::security_data_hooks::common::worker_job;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::data_check_health::{refresh_checks, run_of_check};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::write_found;
use ou_jobs::PgJobQueue;
use ou_wire::storable_json;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::queues::QueueName;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The job that writes what is owed.
pub const WRITE_OWED_METRICS_JOB: &str = "DataObservability:WriteOwedMetrics";

/// The queue it waits in.
const OWED_METRICS_QUEUE: &str = QueueName::Worker.as_str();

/// How long it waits before it writes them, at first and at most: as long as they were owed for
/// already in between.
const FIRST_WAIT: Duration = Duration::from_secs(60);
const LONGEST_WAIT: Duration = Duration::from_secs(10 * 60);

/// How long they are tried for: what is older says nothing any more.
const TRIED_FOR: Duration = Duration::from_secs(3 * 24 * 60 * 60);

/// A pipeline's run ends once, and its alerts look back one hour: what is owed for longer than
/// this is told as of now, or no alert would see it.
const RUN_TOLD_AS_OF_ITS_END_FOR: Duration = Duration::from_secs(15 * 60);

/// Who owes the metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum OwedBy {
    /// A data check's run.
    Check,
    /// A comparison of a reconciliation.
    Reconciliation,
    /// A pipeline's run that ended.
    PipelineRun,
}

impl OwedBy {
    /// The metrics it writes, for the project's metric catalog.
    fn metrics(self) -> &'static [MetricDefinition] {
        match self {
            Self::Check => &DATA_CHECK_METRICS,
            Self::Reconciliation => &DATA_RECONCILIATION_METRICS,
            Self::PipelineRun => &DATA_PIPELINE_METRICS,
        }
    }
}

/// A check that says its value waits, until its rows are written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingCheck {
    /// The check.
    pub id: Uuid,
    /// The run the rows are of: a later one speaks for itself.
    pub ran_at: DateTime<Utc>,
    /// What that run says once its rows are written.
    pub message: Option<String>,
}

/// Metric rows that ClickHouse does not have yet.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwedMetrics {
    /// The project they are of.
    pub project_id: Uuid,
    /// Who owes them.
    pub owed_by: OwedBy,
    /// Since when.
    pub owed_since: DateTime<Utc>,
    /// The rows.
    pub rows: Vec<Value>,
    /// The check that waits for them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check: Option<WaitingCheck>,
}

/// What became of owed metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OwedOutcome {
    /// ClickHouse has them.
    Written,
    /// ClickHouse did not take them: the job comes again after this long.
    TriedAgainIn(Duration),
    /// They were tried for as long as they say anything.
    GivenUp,
}

/// Takes the jobs with these names off their queue, those that still wait: what they owe is
/// written.
pub(super) async fn take_back(pool: &PgPool, names: &[String]) -> Result<(), sqlx::Error> {
    if names.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"DELETE FROM "ou_jobs"
           WHERE "queue" = $1 AND "idempotency_key" = ANY($2) AND "status" = 'queued'"#,
    )
    .bind(OWED_METRICS_QUEUE)
    .bind(names)
    .execute(pool)
    .await?;
    Ok(())
}

impl OwedMetrics {
    /// The job that writes them in a minute, to be queued with what they say.
    pub fn job(&self) -> JobWithRecord {
        JobWithRecord {
            queue: OWED_METRICS_QUEUE,
            idempotency_key: format!("data-observability-owed-metrics-{}", Uuid::now_v7()),
            payload: storable_json(
                &worker_job(WRITE_OWED_METRICS_JOB, json!(self), FIRST_WAIT, None).payload,
            )
            .into_owned(),
            held_for: FIRST_WAIT,
        }
    }

    /// Writes them, or queues the job again when ClickHouse does not take them. An error is one of
    /// PostgreSQL, after which the job is run once more.
    pub async fn write(
        mut self,
        pool: &PgPool,
        writer: &dyn MetricRowsWriter,
        now: DateTime<Utc>,
    ) -> Result<OwedOutcome, String> {
        let owed_for = (now - self.owed_since).to_std().unwrap_or_default();
        if self.owed_by == OwedBy::PipelineRun && owed_for > RUN_TOLD_AS_OF_ITS_END_FOR {
            for row in &mut self.rows {
                set_row_time(row, now);
            }
        }
        let written = write_metric_rows(
            writer,
            self.project_id,
            &self.rows,
            self.owed_by.metrics(),
            METRIC_ROWS_PER_INSERT,
        )
        .await;
        if let Err(error) = written {
            if owed_for > TRIED_FOR {
                tracing::error!(
                    "Data Observability: gave up writing {} metric rows of project {}: {error}",
                    self.rows.len(),
                    self.project_id
                );
                return Ok(OwedOutcome::GivenUp);
            }
            let wait = owed_for.clamp(FIRST_WAIT, LONGEST_WAIT);
            tracing::warn!(
                "Data Observability: {} metric rows of project {} were not taken and are tried again in {} seconds: {error}",
                self.rows.len(),
                self.project_id,
                wait.as_secs()
            );
            PgJobQueue::new(pool.clone())
                .enqueue(&worker_job(WRITE_OWED_METRICS_JOB, json!(self), wait, None))
                .await
                .map_err(|error| error.to_string())?;
            return Ok(OwedOutcome::TriedAgainIn(wait));
        }
        if let Some(check) = &self.check {
            check
                .has_its_value(pool, self.project_id)
                .await
                .map_err(|error| error.to_string())?;
            refresh_checks(pool, &[check.id], Some(self.project_id)).await;
        }
        Ok(OwedOutcome::Written)
    }
}

impl WaitingCheck {
    /// Says of the check's run that it ran, unless it ran again since.
    async fn has_its_value(&self, pool: &PgPool, project_id: Uuid) -> Result<(), sqlx::Error> {
        let statement = sqlx::query(
            r#"UPDATE "DataCheck"
               SET "lastRunStatus" = $3, "lastRunMessage" = $4, "updatedAt" = NOW()
               WHERE "_id" = $1 AND "lastRunAt" = $2 AND "lastRunStatus" = $5"#,
        )
        .bind(self.id)
        .bind(self.ran_at)
        .bind(RUN_STATUS_RAN)
        .bind(&self.message)
        .bind(RUN_STATUS_FAILED);
        write_found(pool, run_of_check(project_id, self.id), statement).await?;
        Ok(())
    }
}

/// Runs [`WRITE_OWED_METRICS_JOB`].
#[derive(Debug)]
pub struct WriteOwedMetricsExecutor {
    deps: ExecutorDeps,
}

impl WriteOwedMetricsExecutor {
    /// Runs it with `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for WriteOwedMetricsExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let owed: OwedMetrics = serde_json::from_value(data.clone()).map_err(|error| {
            HandlerError::failed_because(
                format!("The job does not say what is owed: {error}"),
                &error,
            )
        })?;
        let Some(clickhouse) = self.deps.clickhouse.clone() else {
            return Err(HandlerError::Failed(
                "Data Observability cannot write what it owes: the telemetry database is not reachable from this process.".to_string(),
            ));
        };
        let writer = ClickHouseMetricRowsWriter::new(
            clickhouse,
            Some(MetricCatalog {
                pool: self.deps.pool.clone(),
                service: Arc::clone(&self.deps.service),
                valkey: self.deps.valkey.clone(),
            }),
        );
        let rows = owed.rows.len();
        let outcome = owed
            .write(&self.deps.pool, &writer, Utc::now())
            .await
            .map_err(HandlerError::Failed)?;
        Ok(match outcome {
            OwedOutcome::Written => JobExecutionResult {
                records_processed: u64::try_from(rows).unwrap_or(u64::MAX),
                summary: format!("Wrote {rows} metric rows that were owed"),
            },
            OwedOutcome::TriedAgainIn(wait) => JobExecutionResult {
                records_processed: 0,
                summary: format!(
                    "{rows} metric rows were not taken: tried again in {} seconds",
                    wait.as_secs()
                ),
            },
            OwedOutcome::GivenUp => JobExecutionResult {
                records_processed: 0,
                summary: format!("Gave up writing {rows} metric rows"),
            },
        })
    }
}
