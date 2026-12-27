//! `DataObservability:CheckPipelineSchedules` (Node's
//! `DataPipelineScheduleCheck`), every five minutes: every pipeline's
//! schedule, and every circuit breaker's answer.
//!
//! A run that never comes sends no event, so no event can say a pipeline is
//! late. Every five minutes, each pipeline whose schedule is known writes how
//! late its next run is (0 while it is on time), and each run still going
//! writes how its time so far compares with the typical run.
//!
//! And each pipeline whose circuit breaker was asked writes the answer it
//! keeps: 1 while a stop is kept, 0 once it is not. Not while Data
//! Observability is switched off on the server: the circuit breaker answers
//! go then and keeps nothing.
//!
//! The pipelines are read 1,000 at a time, oldest first: those started in the
//! last thirty days, then those whose circuit breaker was asked in them. A
//! project whose rows cannot be written is logged and the rest go on.

use crate::data_observability::js::opt_to_ms;
use crate::data_observability::metric_rows::{
    build_metric_row, write_metric_rows, MetricDefinition, MetricRowsWriter, MetricValue,
    RowsByProject, METRIC_ROWS_PER_INSERT,
};
use crate::data_observability::pipeline_schedule::{
    data_pipeline_lateness, duration_ratio, DataPipelineTimeliness, MAX_LATENESS_WATCH_IN_SECONDS,
    MAX_RUNNING_WATCH_IN_SECONDS,
};
use crate::data_observability::CheckError;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_runtime::job_failures::one_failed;
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

/// The job this runs.
pub const CHECK_PIPELINE_SCHEDULES: &str = "DataObservability:CheckPipelineSchedules";

/// The pipelines read at a time (`PIPELINES_PER_PAGE`).
pub const PIPELINES_PER_PAGE: i64 = 1000;

/// 1 for a run that failed or was aborted (`DataPipelineMetricName.RunFailed`).
pub const RUN_FAILED_METRIC: &str = "oneuptime.data.pipeline.run_failed";
/// How long a run took (`DataPipelineMetricName.RunDuration`).
pub const RUN_DURATION_METRIC: &str = "oneuptime.data.pipeline.run_duration";
/// A run's duration over the typical one (`DataPipelineMetricName.RunDurationRatio`).
pub const RUN_DURATION_RATIO_METRIC: &str = "oneuptime.data.pipeline.run_duration_ratio";
/// How long past its schedule the next run is (`DataPipelineMetricName.OverdueSeconds`).
pub const OVERDUE_SECONDS_METRIC: &str = "oneuptime.data.pipeline.overdue_seconds";
/// 1 while the circuit breaker stopped the pipeline
/// (`DataPipelineMetricName.CircuitBreakerStopped`).
pub const CIRCUIT_BREAKER_STOPPED_METRIC: &str = "oneuptime.data.pipeline.circuit_breaker_stopped";

/// The attribute naming the pipeline (`DataPipelineAttribute.PipelineId`).
pub const PIPELINE_ID_ATTRIBUTE: &str = "oneuptime.data.pipeline.id";
/// The attribute with its job's name (`DataPipelineAttribute.PipelineName`).
pub const PIPELINE_NAME_ATTRIBUTE: &str = "oneuptime.data.pipeline.name";
/// The attribute with its job's namespace (`DataPipelineAttribute.PipelineNamespace`).
pub const PIPELINE_NAMESPACE_ATTRIBUTE: &str = "oneuptime.data.pipeline.namespace";

/// The record kind of a pipeline's rows (`ServiceType.DataPipeline`).
pub const DATA_PIPELINE_ENTITY_TYPE: &str = "DataPipeline";

/// The metrics a pipeline writes (`DATA_PIPELINE_METRICS`).
pub const DATA_PIPELINE_METRICS: [MetricDefinition; 5] = [
    MetricDefinition {
        name: RUN_FAILED_METRIC,
        description: "1 for a pipeline run that failed or was aborted, 0 for one that completed.",
        unit: "",
    },
    MetricDefinition {
        name: RUN_DURATION_METRIC,
        description: "How long a pipeline run took, in seconds.",
        unit: "s",
    },
    MetricDefinition {
        name: RUN_DURATION_RATIO_METRIC,
        description: "How long a pipeline run took, or has taken so far, over its typical run: the median of its last 20 completed runs, counted as at least a minute.",
        unit: "",
    },
    MetricDefinition {
        name: OVERDUE_SECONDS_METRIC,
        description: "How long past its schedule a pipeline's next run is, in seconds: 0 while it is on time.",
        unit: "s",
    },
    MetricDefinition {
        name: CIRCUIT_BREAKER_STOPPED_METRIC,
        description: "1 while the pipeline's circuit breaker has stopped it, 0 once it says go or a run starts: written as the circuit breaker answers, and every five minutes while its answer is kept.",
        unit: "",
    },
];

/// A pipeline as the check reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPipelineRow {
    /// The pipeline.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// Its job's name.
    pub job_name: String,
    /// Its job's namespace.
    pub job_namespace: String,
    /// Its last run's OpenLineage state.
    pub last_run_state: Option<String>,
    /// When its last run started.
    pub last_run_started_at: Option<DateTime<Utc>>,
    /// Its typical run, in seconds.
    pub typical_run_duration_in_seconds: Option<i64>,
    /// How long it goes without a run on its schedule, in seconds.
    pub expected_run_interval_in_seconds: Option<i64>,
    /// When its circuit breaker was last asked.
    pub circuit_breaker_checked_at: Option<DateTime<Utc>>,
    /// When its circuit breaker last stopped it.
    pub circuit_breaker_stopped_at: Option<DateTime<Utc>>,
}

/// One value a pipeline writes now (`PipelineScheduleValue`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PipelineScheduleValue {
    /// The metric.
    pub metric_name: &'static str,
    /// Its value.
    pub value: f64,
}

/// Whether an OpenLineage run state is a run still going (`isRunningState`):
/// `START` or `RUNNING`.
pub fn is_running_state(state: Option<&str>) -> bool {
    matches!(state, Some("START" | "RUNNING"))
}

/// What one pipeline writes now: its lateness, and its running run's ratio
/// (`getPipelineScheduleValues`).
pub fn pipeline_schedule_values(
    pipeline: &DataPipelineRow,
    now: DateTime<Utc>,
) -> Vec<PipelineScheduleValue> {
    let mut values = Vec::new();
    let lateness = data_pipeline_lateness(
        pipeline.last_run_started_at,
        pipeline.expected_run_interval_in_seconds,
        now,
    );
    if lateness.timeliness != DataPipelineTimeliness::Unknown {
        values.push(PipelineScheduleValue {
            metric_name: OVERDUE_SECONDS_METRIC,
            value: lateness.overdue_by_seconds as f64,
        });
    }
    if let (true, Some(started_at)) = (
        is_running_state(pipeline.last_run_state.as_deref()),
        pipeline.last_run_started_at,
    ) {
        let elapsed_in_seconds =
            (now.timestamp_millis() - started_at.timestamp_millis()).div_euclid(1000);
        let ratio = if (0..=MAX_RUNNING_WATCH_IN_SECONDS).contains(&elapsed_in_seconds) {
            duration_ratio(elapsed_in_seconds, pipeline.typical_run_duration_in_seconds)
        } else {
            None
        };
        if let Some(ratio) = ratio {
            values.push(PipelineScheduleValue {
                metric_name: RUN_DURATION_RATIO_METRIC,
                value: ratio,
            });
        }
    }
    values
}

/// What a pipeline's circuit breaker keeps, as its metric: 1 while a stop is
/// kept, 0 once the circuit breaker said go or a run started, for a pipeline
/// whose circuit breaker was asked in the last thirty days; none otherwise
/// (`getCircuitBreakerValue`).
pub fn circuit_breaker_value(
    pipeline: &DataPipelineRow,
    now: DateTime<Utc>,
) -> Option<PipelineScheduleValue> {
    let watched_since = now.timestamp_millis() - MAX_LATENESS_WATCH_IN_SECONDS * 1000;
    let checked_at = pipeline.circuit_breaker_checked_at?;
    if checked_at.timestamp_millis() < watched_since {
        return None;
    }
    let is_stopped = pipeline
        .circuit_breaker_stopped_at
        .is_some_and(|stopped_at| stopped_at.timestamp_millis() >= watched_since);
    Some(PipelineScheduleValue {
        metric_name: CIRCUIT_BREAKER_STOPPED_METRIC,
        value: if is_stopped { 1.0 } else { 0.0 },
    })
}

/// A pipeline's metric row (`buildPipelineMetricRow`).
pub fn pipeline_metric_row(
    pipeline: &DataPipelineRow,
    value: &PipelineScheduleValue,
    at: DateTime<Utc>,
    retention_days: i64,
) -> Value {
    build_metric_row(&MetricValue {
        project_id: pipeline.project_id,
        entity_id: pipeline.id,
        entity_type: DATA_PIPELINE_ENTITY_TYPE,
        metric_name: value.metric_name,
        attributes: BTreeMap::from([
            (PIPELINE_ID_ATTRIBUTE.to_string(), pipeline.id.to_string()),
            (
                PIPELINE_NAME_ATTRIBUTE.to_string(),
                pipeline.job_name.clone(),
            ),
            (
                PIPELINE_NAMESPACE_ATTRIBUTE.to_string(),
                pipeline.job_namespace.clone(),
            ),
        ]),
        value: value.value,
        at,
        retention_days,
    })
}

/// Which pipelines a pass reads (`SchedulePass`): those started since a
/// moment, or those whose circuit breaker was asked since it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SchedulePass {
    /// `lastRunStartedAt >= since`: their schedules.
    Schedules,
    /// `circuitBreakerCheckedAt >= since`: their circuit breakers' answers.
    CircuitBreakers,
}

impl SchedulePass {
    /// What the pass's rows are called in the log.
    pub fn what(self) -> &'static str {
        match self {
            Self::Schedules => "pipeline schedule metrics",
            Self::CircuitBreakers => "pipeline circuit breaker metrics",
        }
    }

    /// The values one pipeline writes in the pass.
    pub fn values_of(
        self,
        pipeline: &DataPipelineRow,
        now: DateTime<Utc>,
    ) -> Vec<PipelineScheduleValue> {
        match self {
            Self::Schedules => pipeline_schedule_values(pipeline, now),
            Self::CircuitBreakers => circuit_breaker_value(pipeline, now).into_iter().collect(),
        }
    }
}

/// The next [`PIPELINES_PER_PAGE`] pipelines of `pass` after the one with the id `after`.
pub async fn find_pipelines_page(
    pool: &PgPool,
    pass: SchedulePass,
    since: DateTime<Utc>,
    after: Option<Uuid>,
) -> Result<Vec<DataPipelineRow>, sqlx::Error> {
    let filter = match pass {
        SchedulePass::Schedules => r#""lastRunStartedAt" >= $1"#,
        SchedulePass::CircuitBreakers => r#""circuitBreakerCheckedAt" >= $1"#,
    };
    let sql = format!(
        r#"SELECT "_id", "projectId", "jobName", "jobNamespace", "lastRunState", "lastRunStartedAt",
                  "typicalRunDurationInSeconds", "expectedRunIntervalInSeconds",
                  "circuitBreakerCheckedAt", "circuitBreakerStoppedAt"
           FROM "DataPipeline"
           WHERE {filter} AND "deletedAt" IS NULL AND ($3::uuid IS NULL OR "_id" > $3)
           ORDER BY "_id"
           LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(since)
        .bind(PIPELINES_PER_PAGE)
        .bind(after)
        .fetch_all(pool)
        .await?;
    rows.iter()
        .map(|row| {
            Ok(DataPipelineRow {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                job_name: row.try_get("jobName")?,
                job_namespace: row.try_get("jobNamespace")?,
                last_run_state: row.try_get("lastRunState")?,
                last_run_started_at: opt_to_ms(row.try_get("lastRunStartedAt")?),
                typical_run_duration_in_seconds: row
                    .try_get::<Option<i32>, _>("typicalRunDurationInSeconds")?
                    .map(i64::from),
                expected_run_interval_in_seconds: row
                    .try_get::<Option<i32>, _>("expectedRunIntervalInSeconds")?
                    .map(i64::from),
                circuit_breaker_checked_at: opt_to_ms(row.try_get("circuitBreakerCheckedAt")?),
                circuit_breaker_stopped_at: opt_to_ms(row.try_get("circuitBreakerStoppedAt")?),
            })
        })
        .collect()
}

/// One pass over the pipelines it reads, a page at a time (`writePass`):
/// each page's rows written a project at a time, a project whose rows cannot
/// be written logged. Returns the rows written.
pub async fn write_pass(
    pool: &PgPool,
    writer: &dyn MetricRowsWriter,
    pass: SchedulePass,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Result<u64, CheckError> {
    let since = now - Duration::seconds(MAX_LATENESS_WATCH_IN_SECONDS);
    let mut written = 0;
    let mut after = None;
    loop {
        let pipelines = find_pipelines_page(pool, pass, since, after).await?;
        let mut by_project = RowsByProject::default();
        for pipeline in &pipelines {
            for value in pass.values_of(pipeline, now) {
                by_project.add(
                    pipeline.project_id,
                    vec![pipeline_metric_row(pipeline, &value, now, retention_days)],
                );
            }
        }
        for (project_id, rows) in by_project.into_projects() {
            match write_metric_rows(
                writer,
                project_id,
                &rows,
                &DATA_PIPELINE_METRICS,
                METRIC_ROWS_PER_INSERT,
            )
            .await
            {
                Ok(()) => written += rows.len() as u64,
                Err(error) => {
                    tracing::error!(
                        "Data Observability: could not write the {} of project {project_id}",
                        pass.what()
                    );
                    tracing::error!("{error}");
                    one_failed("projects", &error);
                }
            }
        }
        if (pipelines.len() as i64) < PIPELINES_PER_PAGE {
            break;
        }
        after = pipelines.last().map(|pipeline| pipeline.id);
    }
    Ok(written)
}

/// Every pipeline's schedule, then every circuit breaker's answer unless Data
/// Observability is off on the server (`DataPipelineScheduleCheck.checkAll`).
/// Returns how many metric rows were written.
pub async fn check_all_pipelines(
    pool: &PgPool,
    writer: &dyn MetricRowsWriter,
    retention: &MonitorMetricRetention,
    data_observability_is_off: bool,
    now: DateTime<Utc>,
) -> Result<u64, CheckError> {
    let retention_days = retention.retention_days(pool, Utc::now()).await;
    let mut passes = vec![SchedulePass::Schedules];
    if !data_observability_is_off {
        passes.push(SchedulePass::CircuitBreakers);
    }
    let mut written = 0;
    for pass in passes {
        written += write_pass(pool, writer, pass, now, retention_days).await?;
    }
    Ok(written)
}
