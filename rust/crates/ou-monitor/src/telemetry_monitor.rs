//! Scheduled telemetry & infrastructure monitor evaluator (`TelemetryMonitorEvaluator`),
//! `TelemetryMonitorEvaluation` worker job registration, plus `ServerMonitorIngestJob`,
//! `IncomingEmailIngestJob`, and `ProbeStatusMonitorEvaluator`.
//!
//! Queries ClickHouse (`LogItemV3`, `SpanItemV3`, `ExceptionItemV3`, `ProfileItemV3`,
//! `ProfileSampleItemV3`, `SecurityEventItemV1`, `MetricItemV3`) for all 19 telemetry
//! and infrastructure monitor types and feeds the resulting check payload into
//! [`PgMonitorEvaluator::evaluate_telemetry_response`].

use crate::criteria::stored_id;
use crate::criteria_types::TELEMETRY_MONITOR_TYPES;
use crate::evaluator::{
    find_step_to_judge, refusals, Evaluation, EvaluationError, PgMonitorEvaluator,
};
use crate::history::ClickHouseMonitorSeriesReader;
use crate::infra_scoping::ch_quote;
use crate::metric_formula::MetricPoint;
use crate::monitor_log::ClickHouseMonitorLogWriter;
use crate::records::steps_of_row;
use crate::schedule::resolve_next_ping_at;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

mod extra_monitors;
mod metric_arrivals;
mod metric_queries;
mod queries;

pub use extra_monitors::*;

/// Queue used for scheduled telemetry & infrastructure monitor evaluations.
pub const TELEMETRY_EVALUATION_QUEUE: QueueName = QueueName::TelemetryMonitorEvaluation;
/// Primary job name registered on `QueueName::TelemetryMonitorEvaluation`.
pub const TELEMETRY_MONITOR_EVALUATION_JOB: &str = "telemetry-monitor-evaluation";
/// Alternate job name matching Node's `TelemetryMonitorEvaluation` worker naming.
pub const EVALUATE_TELEMETRY_MONITOR_JOB: &str = "EvaluateTelemetryMonitor";
/// Domain cron sweep name for periodic due-monitor evaluation.
pub const TELEMETRY_MONITOR_SWEEP_JOB: &str = "Monitor:EvaluateTelemetryMonitors";
/// Domain cron sweep name for stale server monitors (`ServerMonitor:CheckOnlineStatus`).
pub const SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB: &str = "ServerMonitor:CheckOnlineStatus";
/// Domain cron sweep name for probe status monitors (`ProbeStatusMonitor:CheckProbeStatus`).
pub const PROBE_STATUS_MONITOR_CHECK_JOB: &str = "ProbeStatusMonitor:CheckProbeStatus";
/// Default staleness cutoff in minutes for silent server monitors (`SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES`).
pub const SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES: i64 = 3;
/// ClickHouse expression resolving mobile/app install identifier (`STORED_APP_INSTALL_SQL`).
pub const STORED_APP_INSTALL_SQL: &str = "if(attributes['resource.app.installation.id'] != '', attributes['resource.app.installation.id'], attributes['resource.device.id'])";

/// Ingest job names for Server and Incoming Email monitors on `MonitorIngest`.
pub mod extra_ingest_jobs {
    pub const SERVER_MONITOR_INGEST: &str = "server-monitor-ingest";
    pub const INCOMING_EMAIL_INGEST: &str = "incoming-email-ingest";
}

/// Default rolling lookback window when a telemetry step specifies none (5 minutes).
pub(super) const DEFAULT_LOOKBACK_SECONDS: i64 = 300;
/// Page size for keyset-paginated telemetry monitor sweeps (`#14431`).
const SWEEP_PAGE_SIZE: i64 = 500;
/// Cooperative sweep deadline in seconds (below the 300s cron timeout).
const SWEEP_DEADLINE_SECS: u64 = 240;
/// Maximum distinct groups returned for grouped Logs / Traces monitors.
pub(super) const MAX_TELEMETRY_GROUPS: usize = 100;
/// How many log groups that recovered one evaluation reads
/// (`MaxResolvedLogGroupsPerEvaluation`). Each closes a record at most and opens none, and a
/// switch that comes back brings every one of its ports up in the same minute.
pub(super) const MAX_RECOVERED_LOG_GROUPS: usize = 5_000;
/// Maximum `groupByAttributes` keys honored on Logs / Traces monitors.
pub(super) const MAX_GROUP_BY_ATTRS: usize = 10;

/// Creates an [`EnqueueJob`] on `QueueName::TelemetryMonitorEvaluation` for `monitor_id`.
pub fn telemetry_evaluation_job(monitor_id: Uuid) -> EnqueueJob {
    let mut job = EnqueueJob::new(
        TELEMETRY_EVALUATION_QUEUE.as_str(),
        json!({
            "jobName": TELEMETRY_MONITOR_EVALUATION_JOB,
            "isScheduledRun": false,
            "dueAt": Utc::now().to_rfc3339(),
            "data": {
                "monitorId": monitor_id.to_string(),
            },
        }),
    );
    job.max_attempts = TELEMETRY_EVALUATION_QUEUE.policy().retry.max_attempts;
    job
}

/// Evaluates all 19 telemetry & infrastructure monitor types by querying ClickHouse
/// and delegating criteria judgment, status transitions, incident/alert management,
/// and `MonitorLogV4` logging to [`PgMonitorEvaluator`].
#[derive(Clone)]
pub struct TelemetryMonitorEvaluator {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    evaluator: PgMonitorEvaluator,
}

impl fmt::Debug for TelemetryMonitorEvaluator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelemetryMonitorEvaluator")
            .field("evaluator", &self.evaluator)
            .finish_non_exhaustive()
    }
}

impl TelemetryMonitorEvaluator {
    /// Creates a telemetry monitor evaluator backed by PostgreSQL `pool`,
    /// `clickhouse`, and `evaluator`.
    ///
    /// Automatically attaches [`ClickHouseMonitorLogWriter`] and
    /// [`ClickHouseMonitorSeriesReader`] to `evaluator` if not already set,
    /// ensuring telemetry monitor evaluations persist `MonitorLogV4` rows and
    /// support over-time series criteria out of the box.
    pub fn new(
        pool: PgPool,
        clickhouse: ClickHouseClient,
        mut evaluator: PgMonitorEvaluator,
    ) -> Self {
        if !evaluator.has_monitor_log_writer() {
            evaluator = evaluator.with_monitor_log_writer(Arc::new(
                ClickHouseMonitorLogWriter::new(clickhouse.clone()),
            ));
        }
        if !evaluator.has_series_reader() {
            evaluator = evaluator.with_series_reader(Arc::new(ClickHouseMonitorSeriesReader::new(
                clickhouse.clone(),
            )));
        }
        Self {
            pool,
            clickhouse,
            evaluator,
        }
    }

    /// Returns the PostgreSQL pool backing this evaluator.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Returns the underlying [`PgMonitorEvaluator`].
    pub fn evaluator(&self) -> &PgMonitorEvaluator {
        &self.evaluator
    }

    /// Enqueues due active telemetry/infrastructure monitors onto
    /// [`QueueName::TelemetryMonitorEvaluation`] using keyset pagination
    /// (`_id > cursor ORDER BY _id ASC LIMIT 500`) until either `limit` monitors
    /// are enqueued (or ALL due monitors when `limit <= 0`) or the cooperative
    /// deadline passes (`#14431`, matching Node's `enqueueDueTelemetryMonitorEvaluationJobs`).
    pub async fn enqueue_due_monitors(
        &self,
        now: DateTime<Utc>,
        limit: i64,
    ) -> Result<usize, EvaluationError> {
        let types: Vec<String> = TELEMETRY_MONITOR_TYPES
            .iter()
            .map(ToString::to_string)
            .collect();
        let queue = PgJobQueue::new(self.pool.clone());
        let unlimited = limit <= 0;
        let max_to_enqueue = if unlimited {
            usize::MAX
        } else {
            limit as usize
        };
        let started = Instant::now();
        let mut after_id: Option<Uuid> = None;
        let mut enqueued = 0usize;

        while enqueued < max_to_enqueue && started.elapsed().as_secs() < SWEEP_DEADLINE_SECS {
            let remaining = max_to_enqueue.saturating_sub(enqueued);
            let page_limit = if unlimited {
                SWEEP_PAGE_SIZE
            } else {
                (remaining as i64).clamp(1, SWEEP_PAGE_SIZE)
            };

            let rows = sqlx::query(
                r#"SELECT m."_id", m."monitoringInterval"
                   FROM "Monitor" m
                   JOIN "Project" p ON p."_id" = m."projectId"
                   WHERE m."monitorType" = ANY($1::text[])
                     AND m."deletedAt" IS NULL
                     AND m."isArchived" = false
                     AND m."disableActiveMonitoring" = false
                     AND m."disableActiveMonitoringBecauseOfManualIncident" = false
                     AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
                     AND p."deletedAt" IS NULL
                     AND p."isBlocked" = false
                     AND (m."telemetryMonitorNextMonitorAt" IS NULL OR m."telemetryMonitorNextMonitorAt" <= $2)
                     AND ($3::uuid IS NULL OR m."_id" > $3)
                   ORDER BY m."_id" ASC
                   LIMIT $4"#,
            )
            .bind(&types)
            .bind(now)
            .bind(after_id)
            .bind(page_limit)
            .fetch_all(&self.pool)
            .await?;

            if rows.is_empty() {
                break;
            }
            let fetched_len = rows.len() as i64;
            for row in rows {
                let monitor_id: Uuid = row.try_get("_id")?;
                after_id = Some(monitor_id);
                let monitoring_interval: Option<String> = row.try_get("monitoringInterval")?;
                let fallback_next = now + ChronoDuration::minutes(1);
                let next_at =
                    resolve_next_ping_at(monitoring_interval.as_deref(), now, fallback_next)
                        .next_ping_at;

                let mut job = telemetry_evaluation_job(monitor_id);
                job.idempotency_key = Some(format!(
                    "telemetry-eval:{monitor_id}:{}",
                    now.timestamp() / 10
                ));

                queue.enqueue(&job).await.map_err(|err| {
                    EvaluationError::Locked(format!(
                        "failed to enqueue telemetry monitor job: {err}"
                    ))
                })?;

                sqlx::query(
                    r#"UPDATE "Monitor"
                       SET "telemetryMonitorNextMonitorAt" = $2,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $1"#,
                )
                .bind(monitor_id)
                .bind(next_at)
                .execute(&self.pool)
                .await?;

                enqueued += 1;
            }

            if fetched_len < page_limit {
                break;
            }
        }
        Ok(enqueued)
    }

    /// Enqueues ALL due active telemetry/infrastructure monitors via keyset pagination.
    pub async fn enqueue_all_due_monitors(
        &self,
        now: DateTime<Utc>,
    ) -> Result<usize, EvaluationError> {
        self.enqueue_due_monitors(now, 0).await
    }

    /// Evaluates one telemetry or infrastructure monitor at `now`, querying ClickHouse
    /// for its configured signal and updating `telemetryMonitorLastMonitorAt` /
    /// `telemetryMonitorNextMonitorAt`.
    pub async fn evaluate_monitor(
        &self,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let row = sqlx::query(
            r#"SELECT "projectId", "monitorType", "monitorSteps", "monitoringInterval"
               FROM "Monitor"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;

        let project_id: Uuid = row.try_get("projectId")?;
        let mtype: String = row
            .try_get::<Option<String>, _>("monitorType")?
            .unwrap_or_default();
        let steps = steps_of_row(&row)?;
        let monitoring_interval: Option<String> = row.try_get("monitoringInterval")?;

        let Some(step) = find_step_to_judge(&steps, None) else {
            return Ok(Evaluation {
                monitor_id: monitor_id.to_string(),
                project_id: project_id.to_string(),
                ..Evaluation::default()
            });
        };
        let step_id = stored_id(step.get("id"));

        // Consult ReceivingCoverage before evaluating telemetry windows (`#14425` Finding 3):
        // after an outage/restart of OneUptime itself, defer judging empty/incomplete windows
        // and clip evaluation to `evaluate_until` when ingest is behind.
        let evaluate_at = if let Some(coverage) = self.evaluator.receiving_coverage() {
            let lookback_ms = step_lookback_seconds(&mtype, step).saturating_mul(1000);
            let plan = coverage
                .plan_telemetry_evaluation(lookback_ms, now, None)
                .await;
            if !plan.evaluate {
                tracing::debug!(
                    monitor_id = %monitor_id,
                    deferred_because = ?plan.deferred_because,
                    "deferring telemetry monitor evaluation until receiving coverage window refills"
                );
                let fallback_next = now + ChronoDuration::minutes(1);
                let next_at =
                    resolve_next_ping_at(monitoring_interval.as_deref(), now, fallback_next)
                        .next_ping_at;
                sqlx::query(
                    r#"UPDATE "Monitor"
                       SET "telemetryMonitorNextMonitorAt" = $2,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $1"#,
                )
                .bind(monitor_id)
                .bind(next_at)
                .execute(&self.pool)
                .await?;
                return Ok(Evaluation {
                    monitor_id: monitor_id.to_string(),
                    project_id: project_id.to_string(),
                    ..Evaluation::default()
                });
            }
            plan.evaluate_until
        } else {
            now
        };

        let response = self
            .query_clickhouse_for_step(project_id, &mtype, step, evaluate_at)
            .await?;

        let evaluation = self
            .evaluator
            .evaluate_telemetry_response(monitor_id, step_id.as_deref(), &response, evaluate_at)
            .await?;

        let fallback_next = now + ChronoDuration::minutes(1);
        let next_at =
            resolve_next_ping_at(monitoring_interval.as_deref(), now, fallback_next).next_ping_at;
        sqlx::query(
            r#"UPDATE "Monitor"
               SET "telemetryMonitorLastMonitorAt" = $2,
                   "telemetryMonitorNextMonitorAt" = $3,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1"#,
        )
        .bind(monitor_id)
        .bind(now)
        .bind(next_at)
        .execute(&self.pool)
        .await?;

        Ok(evaluation)
    }

    /// Selects up to `limit` due active telemetry/infrastructure monitors and evaluates each.
    pub async fn evaluate_due_monitors(
        &self,
        now: DateTime<Utc>,
        limit: i64,
    ) -> Result<usize, EvaluationError> {
        let types: Vec<String> = TELEMETRY_MONITOR_TYPES
            .iter()
            .map(ToString::to_string)
            .collect();
        let monitor_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT m."_id"
               FROM "Monitor" m
               JOIN "Project" p ON p."_id" = m."projectId"
               WHERE m."monitorType" = ANY($1::text[])
                 AND m."deletedAt" IS NULL
                 AND m."isArchived" = false
                 AND m."disableActiveMonitoring" = false
                 AND m."disableActiveMonitoringBecauseOfManualIncident" = false
                 AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (m."telemetryMonitorNextMonitorAt" IS NULL OR m."telemetryMonitorNextMonitorAt" <= $2)
               ORDER BY m."telemetryMonitorNextMonitorAt" ASC NULLS FIRST, m."_id" ASC
               LIMIT $3"#,
        )
        .bind(&types)
        .bind(now)
        .bind(limit.max(1))
        .fetch_all(&self.pool)
        .await?;

        let mut evaluated = 0;
        for monitor_id in monitor_ids {
            match self.evaluate_monitor(monitor_id, now).await {
                Ok(_) => evaluated += 1,
                Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
                Err(err) => {
                    tracing::warn!(
                        monitor_id = %monitor_id,
                        error = %err,
                        "telemetry monitor evaluation failed"
                    );
                }
            }
        }
        Ok(evaluated)
    }
}

/// Worker job handler executing queued `TelemetryMonitorEvaluation` jobs on
/// [`QueueName::TelemetryMonitorEvaluation`].
#[derive(Debug, Clone)]
pub struct TelemetryMonitorEvaluationJob {
    evaluator: Arc<TelemetryMonitorEvaluator>,
}

impl TelemetryMonitorEvaluationJob {
    /// Creates a new `TelemetryMonitorEvaluation` worker handler.
    pub fn new(evaluator: Arc<TelemetryMonitorEvaluator>) -> Self {
        Self { evaluator }
    }
}

#[async_trait]
impl WorkerJobHandler for TelemetryMonitorEvaluationJob {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let monitor_id = stored_id(data.get("monitorId"))
            .or_else(|| stored_id(ctx.payload.get("monitorId")))
            .and_then(|s| Uuid::parse_str(&s).ok());

        match monitor_id {
            Some(mid) => match self.evaluator.evaluate_monitor(mid, Utc::now()).await {
                Ok(_) => Ok(()),
                Err(EvaluationError::Refused(reason)) => {
                    tracing::debug!(monitor_id = %mid, "{reason} Skipping telemetry evaluation.");
                    Ok(())
                }
                Err(EvaluationError::NotJudged(reason)) => {
                    tracing::debug!(monitor_id = %mid, "{reason} Skipping telemetry evaluation.");
                    Ok(())
                }
                Err(err) => Err(HandlerError::Failed(err.to_string())),
            },
            None => {
                self.evaluator
                    .evaluate_due_monitors(Utc::now(), 100)
                    .await
                    .map_err(|err| HandlerError::Failed(err.to_string()))?;
                Ok(())
            }
        }
    }
}

/// Registers [`TelemetryMonitorEvaluationJob`] on `runtime` for
/// `QueueName::TelemetryMonitorEvaluation` and instructs `runtime` to consume that queue.
pub fn register_telemetry_monitor_evaluation(
    runtime: &WorkerRuntime,
    evaluator: Arc<TelemetryMonitorEvaluator>,
) {
    let handler: Arc<dyn WorkerJobHandler> =
        Arc::new(TelemetryMonitorEvaluationJob::new(evaluator));
    runtime.dictionary().register_handler(
        TELEMETRY_MONITOR_EVALUATION_JOB,
        None,
        Arc::clone(&handler),
    );
    runtime
        .dictionary()
        .register_handler(EVALUATE_TELEMETRY_MONITOR_JOB, None, handler);
    runtime.also_work(TELEMETRY_EVALUATION_QUEUE);
}

/// Cron-triggered sweep executor registered on [`DomainExecutorRegistry`].
///
/// Enqueues per-monitor jobs onto [`QueueName::TelemetryMonitorEvaluation`]
/// (matching Node's `ScheduleTelemetryMonitorEvaluations` / `enqueueDueTelemetryMonitorEvaluationJobs`)
/// so evaluations fan out across workers instead of blocking the cron loop inline.
#[derive(Debug, Clone)]
pub struct TelemetryMonitorSweepExecutor {
    evaluator: Arc<TelemetryMonitorEvaluator>,
    inline: bool,
}

impl TelemetryMonitorSweepExecutor {
    /// Creates a scheduled sweep executor that enqueues due telemetry monitors onto
    /// [`QueueName::TelemetryMonitorEvaluation`].
    pub fn new(evaluator: Arc<TelemetryMonitorEvaluator>) -> Self {
        Self {
            evaluator,
            inline: false,
        }
    }

    /// Switches between queued fan-out (default: `false`) and inline evaluation (`true`).
    pub fn with_inline_execution(mut self, inline: bool) -> Self {
        self.inline = inline;
        self
    }
}

#[async_trait]
impl DomainJobExecutor for TelemetryMonitorSweepExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        if self.inline {
            let count = self
                .evaluator
                .evaluate_due_monitors(now, 100)
                .await
                .map_err(|err| HandlerError::Failed(err.to_string()))?;
            return Ok(JobExecutionResult {
                records_processed: count as u64,
                summary: format!(
                    "{TELEMETRY_MONITOR_SWEEP_JOB}: evaluated {count} telemetry monitors"
                ),
            });
        }
        let count = self
            .evaluator
            .enqueue_all_due_monitors(now)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: count as u64,
            summary: format!("{TELEMETRY_MONITOR_SWEEP_JOB}: enqueued {count} telemetry monitors"),
        })
    }
}

/// Registers [`TelemetryMonitorSweepExecutor`] on `registry`.
pub fn register_telemetry_monitor_executor(
    registry: &mut DomainExecutorRegistry,
    evaluator: Arc<TelemetryMonitorEvaluator>,
) {
    registry.register_job(
        TELEMETRY_MONITOR_SWEEP_JOB,
        Arc::new(TelemetryMonitorSweepExecutor::new(evaluator)),
    );
}

// ============================================================================
// ClickHouse SQL & Step Config Helpers
// ============================================================================

pub(super) fn is_unknown_column_error(err: &EvaluationError) -> bool {
    let msg = err.to_string();
    msg.contains("UNKNOWN_IDENTIFIER")
        || msg.contains("Unknown expression")
        || msg.contains("Missing columns")
}

pub(super) fn extract_group_row_labels(
    row: &Value,
    group_by_attrs: &[String],
) -> Map<String, Value> {
    let mut labels = Map::new();
    for (i, attr) in group_by_attrs.iter().enumerate() {
        let alias = format!("__group_{i}");
        let val = row
            .get(&alias)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        labels.insert(attr.clone(), Value::String(val));
    }
    labels
}

pub(super) fn step_criteria_can_match_zero(step: &Map<String, Value>) -> bool {
    let Some(instances) = step
        .get("monitorCriteria")
        .and_then(|mc| mc.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
    else {
        return false;
    };
    for inst in instances {
        let Some(c) = inst.get("value").and_then(Value::as_object) else {
            continue;
        };
        if c.get("isEnabled") == Some(&Value::Bool(false)) {
            continue;
        }
        if let Some(filters) = c.get("filters").and_then(Value::as_array) {
            for f in filters {
                let ft = f.get("filterType").and_then(Value::as_str).unwrap_or("");
                let thresh = f.get("value").and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str()?.trim().parse::<f64>().ok())
                });
                let matches_zero = match (ft, thresh) {
                    ("Less Than", Some(t)) => 0.0 < t,
                    ("Less Than Or Equal To", Some(t)) => 0.0 <= t,
                    ("Equal To", Some(t)) => t == 0.0,
                    ("Not Equal To", Some(t)) => t != 0.0,
                    ("Is Empty", _) => true,
                    _ => false,
                };
                if matches_zero {
                    return true;
                }
            }
        }
    }
    false
}

pub(super) fn retain_latest_per_series(points: Vec<MetricPoint>) -> Vec<MetricPoint> {
    let mut latest: BTreeMap<BTreeMap<String, String>, MetricPoint> = BTreeMap::new();
    for pt in points {
        match latest.get(&pt.attributes) {
            Some(existing) if existing.timestamp > pt.timestamp => {}
            _ => {
                latest.insert(pt.attributes.clone(), pt);
            }
        }
    }
    latest.into_values().collect()
}

pub(super) fn push_attribute_clauses(clauses: &mut Vec<String>, attrs: Option<&Value>) {
    let Some(map) = attrs.and_then(Value::as_object) else {
        return;
    };
    for (k, v) in map {
        if k.trim().is_empty() {
            continue;
        }
        let val_str = match v {
            Value::String(s) => s.clone(),
            Value::Number(n) => n.to_string(),
            Value::Bool(b) => b.to_string(),
            Value::Null => continue,
            other => other.to_string(),
        };
        clauses.push(format!(
            "attributes[{}] = {}",
            ch_quote(k),
            ch_quote(&val_str)
        ));
    }
}

pub(super) fn parse_span_status_codes(value: Option<&Value>) -> Vec<i32> {
    let Some(Value::Array(arr)) = value else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| match item {
            Value::Number(n) => n.as_i64().and_then(|i| i32::try_from(i).ok()),
            Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "unset" | "0" => Some(0),
                "ok" | "1" => Some(1),
                "error" | "2" => Some(2),
                _ => s.trim().parse::<i32>().ok(),
            },
            _ => None,
        })
        .collect()
}

pub(super) fn json_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

pub(super) fn json_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Computes the 2-decimal percentage of affected sessions/installs, capped at 100%,
/// returning `None` when `total == 0` (`ExceptionMonitorEvaluation.getShareWithExceptionsPercent`).
pub(super) fn share_with_exceptions_percent(affected: u64, total: u64) -> Option<f64> {
    if total == 0 {
        return None;
    }
    let capped = affected.min(total);
    let pct = ((capped as f64 / total as f64) * 10_000.0).round() / 100.0;
    Some(pct)
}

/// Serializes one [`MetricPoint`] series into a `metricResult` JSON element.
pub(super) fn series_to_metric_result_json(alias: &str, points: &[MetricPoint]) -> Value {
    let data: Vec<Value> = points
        .iter()
        .map(|p| {
            let mut obj = Map::new();
            obj.insert("timestamp".to_string(), Value::String(p.timestamp.clone()));
            obj.insert("value".to_string(), json!(p.value));
            if !p.attributes.is_empty() {
                obj.insert("attributes".to_string(), json!(p.attributes));
            }
            Value::Object(obj)
        })
        .collect();
    json!({
        "alias": alias,
        "data": data,
    })
}

/// Unwraps single-wrapped (`{ secretKey, serverMonitorResponse: { ... } }`) and
/// double-wrapped (`{ secretKey, serverMonitorResponse: { serverMonitorResponse: { ... } } }`)
/// server monitor ingest envelopes cleanly (`ProcessServerMonitorIngest.ts`).
pub fn unwrap_server_monitor_payload(data: &Value) -> Value {
    let first = data
        .get("serverMonitorResponse")
        .filter(|v| v.is_object())
        .unwrap_or(data);
    let inner = first
        .get("serverMonitorResponse")
        .filter(|v| v.is_object())
        .unwrap_or(first);
    inner.clone()
}

pub(super) fn parse_optional_timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let val = value?;
    match val {
        Value::String(s) => DateTime::parse_from_rfc3339(s.trim())
            .ok()
            .map(|dt| dt.with_timezone(&Utc)),
        Value::Number(n) => n.as_i64().and_then(DateTime::from_timestamp_millis),
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| dt.with_timezone(&Utc)),
        _ => None,
    }
}

#[cfg(test)]
mod incoming_email_and_lookback_tests {
    use super::*;
    use crate::criteria_types::monitor_type;
    use serde_json::json;

    #[test]
    fn step_lookback_seconds_reads_per_type_configured_windows() {
        let log_step = json!({ "logMonitor": { "lastXSecondsOfLogs": 600 } });
        assert_eq!(
            step_lookback_seconds(
                monitor_type::LOGS,
                log_step.as_object().unwrap_or(&Map::new())
            ),
            600
        );
        let trace_step = json!({ "traceMonitor": { "lastXSecondsOfSpans": 900 } });
        assert_eq!(
            step_lookback_seconds(
                monitor_type::TRACES,
                trace_step.as_object().unwrap_or(&Map::new())
            ),
            900
        );
        let host_step = json!({ "hostMonitor": { "lastXSecondsOfMetrics": 180 } });
        assert_eq!(
            step_lookback_seconds("Host", host_step.as_object().unwrap_or(&Map::new())),
            180
        );
    }

    #[test]
    fn build_workflow_trigger_email_redacts_workflow_secret_key_case_insensitively() {
        let secret = "AbCdEf12-3456-7890-aBcD-Ef1234567890";
        let payload = json!({
            "emailFrom": "alerts@vendor.example",
            "emailTo": format!("workflow-{}@inbound.example", secret.to_ascii_lowercase()),
            "emailSubject": format!("Trigger {}", secret.to_ascii_uppercase()),
            "emailBody": format!("Sent to workflow-{secret}@inbound.example"),
            "emailHeaders": { "Delivered-To": format!("workflow-{secret}@inbound.example") }
        });
        let out = build_workflow_trigger_email(&payload, secret, Utc::now());
        let serialized = out.to_string();
        assert!(!serialized
            .to_ascii_lowercase()
            .contains(&secret.to_ascii_lowercase()));
        assert!(serialized.contains("[REDACTED]"));
        assert_eq!(out["from"], "alerts@vendor.example");
    }

    #[test]
    fn build_workflow_trigger_email_normalizes_fields_and_redacts_cross_resource_keys() {
        let own_wf_key = "11111111-2222-3333-4444-555555555555";
        let other_wf_key = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let monitor_key = "99999999-8888-7777-6666-555555555555";
        let now = DateTime::parse_from_rfc3339("2026-06-15T12:00:00Z")
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());

        let big_body = "x".repeat(1024 * 1024 + 50);
        let big_html = "h".repeat(1024 * 1024 + 25);
        let payload = json!({
            "emailFrom": "\"Alerts, Ops\" <ALERTS@Vendor.Example>",
            "emailToAddresses": [
                format!("workflow-{own_wf_key}@inbound.example"),
                format!("monitor-{monitor_key}@inbound.example"),
                "ops@example.com"
            ],
            "emailCcAddresses": [
                format!("Workflow <workflow-{other_wf_key}@inbound.example>"),
                "team@example.com"
            ],
            "emailSubject": format!("Incident for monitor-{monitor_key} and workflow-{other_wf_key}"),
            "emailBody": big_body,
            "emailBodyHtml": big_html,
            "emailHeaders": format!(
                "Message-ID: <msg-1@example.com>\r\n\
                 X-Custom-Multi: part1\r\n\
                 \tpart2\r\n\
                 Delivered-To: workflow-{own_wf_key}@inbound.example\r\n\
                 X-Other: monitor-{monitor_key}@inbound.example"
            ),
            "attachments": [
                { "filename": format!("report-workflow-{other_wf_key}.txt"), "contentType": "text/plain", "size": 128 }
            ],
            "emailReceivedAt": "2026-06-15T11:59:00Z"
        });

        let out = build_workflow_trigger_email(&payload, own_wf_key, now);

        // Canonical kebab-case keys present; legacy camelCase keys absent.
        assert!(out.get("htmlBody").is_none());
        assert!(out.get("receivedAt").is_none());
        assert!(out.get("html-body").is_some());
        assert_eq!(out["received-at"], "2026-06-15T11:59:00+00:00");

        // `from`, `to`, `cc` are normalized comma-space strings (not JSON arrays).
        assert_eq!(out["from"], "alerts@vendor.example");
        assert_eq!(
            out["to"],
            "workflow-[REDACTED]@inbound.example, monitor-[REDACTED]@inbound.example, ops@example.com"
        );
        assert_eq!(
            out["cc"],
            "workflow-[REDACTED]@inbound.example, team@example.com"
        );

        // Raw RFC 5322 multi-line headers parsed into lowercase JSON object with unfolding.
        let headers = out["headers"].as_object();
        assert!(headers.is_some());
        assert_eq!(out["headers"]["message-id"], "<msg-1@example.com>");
        assert_eq!(out["headers"]["x-custom-multi"], "part1 part2");
        assert_eq!(
            out["headers"]["delivered-to"],
            "workflow-[REDACTED]@inbound.example"
        );
        assert_eq!(
            out["headers"]["x-other"],
            "monitor-[REDACTED]@inbound.example"
        );

        // 1 MiB truncation caps on both `body` and `html-body`.
        let out_body = out["body"].as_str().unwrap_or_default();
        assert!(out_body.ends_with("… [truncated]"));
        assert_eq!(out_body.len(), 1024 * 1024 + "… [truncated]".len());
        let out_html = out["html-body"].as_str().unwrap_or_default();
        assert!(out_html.ends_with("… [truncated]"));
        assert_eq!(out_html.len(), 1024 * 1024 + "… [truncated]".len());

        // Attachments normalized and cross-resource key redacted everywhere.
        assert_eq!(
            out["attachments"],
            json!([{
                "filename": "report-workflow-[REDACTED].txt",
                "contentType": "text/plain",
                "size": 128
            }])
        );
        let serialized = out.to_string().to_ascii_lowercase();
        assert!(!serialized.contains(own_wf_key));
        assert!(!serialized.contains(other_wf_key));
        assert!(!serialized.contains(monitor_key));

        // Missing optional fields still normalize to empty defaults (`""`, `{}`, `[]`, `now`).
        let minimal = build_workflow_trigger_email(&json!({}), own_wf_key, now);
        assert_eq!(minimal["from"], "");
        assert_eq!(minimal["to"], "");
        assert_eq!(minimal["cc"], "");
        assert_eq!(minimal["html-body"], "");
        assert_eq!(minimal["headers"], json!({}));
        assert_eq!(minimal["attachments"], json!([]));
        assert_eq!(minimal["received-at"], now.to_rfc3339());
    }

    #[test]
    fn telemetry_helper_branches_cover_zero_counts_attributes_and_timestamps() {
        for (ft, val, expected) in [
            ("Less Than", json!(5), true),
            ("Less Than Or Equal To", json!(0), true),
            ("Equal To", json!(0), true),
            ("Not Equal To", json!(1), true),
            ("Is Empty", json!(null), true),
            ("Greater Than", json!(1), false),
        ] {
            let step_val = json!({
                "monitorCriteria": {
                    "value": {
                        "monitorCriteriaInstanceArray": [{
                            "value": {
                                "filters": [{ "filterType": ft, "value": val }]
                            }
                        }]
                    }
                }
            });
            let step = step_val.as_object().cloned().unwrap_or_default();
            assert_eq!(step_criteria_can_match_zero(&step), expected, "{ft}");
        }

        let mut clauses = Vec::new();
        push_attribute_clauses(
            &mut clauses,
            Some(&json!({
                "s": "str",
                "n": 42,
                "b": true,
                "null": null,
                "arr": [1, 2],
                "   ": "ignored"
            })),
        );
        assert_eq!(clauses.len(), 4);

        assert!(parse_optional_timestamp(Some(&json!("2026-06-15T12:00:00Z"))).is_some());
        assert!(parse_optional_timestamp(Some(&json!(1_700_000_000_000_i64))).is_some());
        assert!(
            parse_optional_timestamp(Some(&json!({ "value": "2026-06-15T12:00:00Z" }))).is_some()
        );
        assert!(parse_optional_timestamp(Some(&json!(true))).is_none());
        assert!(is_unknown_column_error(&EvaluationError::Locked(
            "UNKNOWN_IDENTIFIER: foo".to_string()
        )));
    }
}
