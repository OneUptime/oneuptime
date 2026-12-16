//! Scheduled telemetry & infrastructure monitor evaluator (`TelemetryMonitorEvaluator`),
//! `TelemetryMonitorEvaluation` worker job registration, plus `ServerMonitorIngestJob`,
//! `IncomingEmailIngestJob`, and `ProbeStatusMonitorEvaluator`.
//!
//! Queries ClickHouse (`LogItemV3`, `SpanItemV3`, `ExceptionItemV3`, `ProfileItemV3`,
//! `ProfileSampleItemV3`, `SecurityEventItemV1`, `MetricItemV3`) for all 19 telemetry
//! and infrastructure monitor types and feeds the resulting check payload into
//! [`PgMonitorEvaluator::evaluate_telemetry_response`].

use crate::criteria::{check_on, stored_id};
use crate::criteria_types::{is_metric_backed_monitor_type, monitor_type, TELEMETRY_MONITOR_TYPES};
use crate::evaluation_summary::OnCallPageTiming;
use crate::evaluator::{
    find_step_to_judge, refusals, Evaluation, EvaluationError, PgMonitorEvaluator,
};
use crate::evidence_redaction::strip_agent_credentials;
use crate::heartbeat_state::{HeartbeatArrivalKind, MonitorHeartbeatState};
use crate::history::ClickHouseMonitorSeriesReader;
use crate::incoming_jobs::settle;
use crate::ingest_jobs::{IngestError, IngestJob};
use crate::metric_formula::{
    evaluate_metric_formula, evaluate_promql_query, promql_result_to_payload, MetricPoint,
    NamedMetricSeries,
};
use crate::monitor_keys::{MonitorKeyColumn, MonitorKeys, PresentedKey};
use crate::monitor_log::ClickHouseMonitorLogWriter;
use crate::records::criteria_of_steps;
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
use sqlx::{PgPool, Postgres, QueryBuilder, Row};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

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
const DEFAULT_LOOKBACK_SECONDS: i64 = 300;
/// Maximum aggregated buckets fetched per metric query config.
const MAX_METRIC_BUCKETS: usize = 50_000;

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

    /// Selects up to `limit` due active telemetry/infrastructure monitors, advances
    /// `telemetryMonitorNextMonitorAt` for each, and enqueues per-monitor evaluation
    /// jobs onto [`QueueName::TelemetryMonitorEvaluation`] via `ou_jobs::PgJobQueue`
    /// (matching Node's `enqueueDueTelemetryMonitorEvaluationJobs`).
    pub async fn enqueue_due_monitors(
        &self,
        now: DateTime<Utc>,
        limit: i64,
    ) -> Result<usize, EvaluationError> {
        let types: Vec<String> = TELEMETRY_MONITOR_TYPES
            .iter()
            .map(ToString::to_string)
            .collect();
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
               ORDER BY m."telemetryMonitorNextMonitorAt" ASC NULLS FIRST, m."_id" ASC
               LIMIT $3"#,
        )
        .bind(&types)
        .bind(now)
        .bind(limit.max(1))
        .fetch_all(&self.pool)
        .await?;

        let queue = PgJobQueue::new(self.pool.clone());
        let mut enqueued = 0usize;
        for row in rows {
            let monitor_id: Uuid = row.try_get("_id")?;
            let monitoring_interval: Option<String> = row.try_get("monitoringInterval")?;
            let fallback_next = now + ChronoDuration::minutes(1);
            let next_at = resolve_next_ping_at(monitoring_interval.as_deref(), now, fallback_next)
                .next_ping_at;

            let mut job = telemetry_evaluation_job(monitor_id);
            job.idempotency_key = Some(format!(
                "telemetry-eval:{monitor_id}:{}",
                now.timestamp() / 10
            ));

            queue.enqueue(&job).await.map_err(|err| {
                EvaluationError::Locked(format!("failed to enqueue telemetry monitor job: {err}"))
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
        Ok(enqueued)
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
        let steps: Value = row
            .try_get::<Option<Value>, _>("monitorSteps")?
            .unwrap_or(Value::Null);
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

    async fn query_clickhouse_for_step(
        &self,
        project_id: Uuid,
        mtype: &str,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        match mtype {
            monitor_type::LOGS => self.query_logs(project_id, step, now).await,
            monitor_type::TRACES => self.query_traces(project_id, step, now).await,
            monitor_type::EXCEPTIONS => self.query_exceptions(project_id, step, now).await,
            monitor_type::PROFILES => self.query_profiles(project_id, step, now).await,
            monitor_type::SECURITY_EVENTS => {
                self.query_security_events(project_id, step, now).await
            }
            monitor_type::LLM => self.query_llm(project_id, step, now).await,
            mt if is_metric_backed_monitor_type(mt) => {
                self.query_metrics(project_id, mt, step, now).await
            }
            _ => Ok(json!({ "evaluatedAt": now.to_rfc3339() })),
        }
    }

    async fn query_logs(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("logMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds(cfg, "lastXSecondsOfLogs");
        let start = now - ChronoDuration::seconds(lookback);

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("time >= {}", ch_ts(start)),
            format!("time <= {}", ch_ts(now)),
        ];
        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            let severities = string_list(cfg.get("severityTexts"));
            if !severities.is_empty() {
                clauses.push(format!("severityText IN ({})", ch_in_list(&severities)));
            }
            if let Some(body_contains) = non_empty_str(cfg.get("body")) {
                clauses.push(format!(
                    "positionCaseInsensitive(ifNull(body, ''), {}) > 0",
                    ch_quote(body_contains)
                ));
            }
            push_attribute_clauses(&mut clauses, cfg.get("attributes"));
        }

        let sql = format!(
            "SELECT count() AS cnt FROM LogItemV3 WHERE {}",
            clauses.join(" AND ")
        );
        let count = self.query_single_u64(&sql, "cnt").await?;
        Ok(json!({
            "logCount": count,
            "evaluatedAt": now.to_rfc3339(),
        }))
    }

    async fn query_traces(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("traceMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds(cfg, "lastXSecondsOfSpans");
        let start = now - ChronoDuration::seconds(lookback);

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime <= {}", ch_ts(now)),
        ];
        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            if let Some(span_name) = non_empty_str(cfg.get("spanName")) {
                clauses.push(format!(
                    "positionCaseInsensitive(ifNull(name, ''), {}) > 0",
                    ch_quote(span_name)
                ));
            }
            let statuses = parse_span_status_codes(cfg.get("spanStatuses"));
            if !statuses.is_empty() {
                let list: Vec<String> = statuses.iter().map(i32::to_string).collect();
                clauses.push(format!("statusCode IN ({})", list.join(", ")));
            }
            push_attribute_clauses(&mut clauses, cfg.get("attributes"));
        }

        let sql = format!(
            "SELECT count() AS cnt FROM SpanItemV3 WHERE {}",
            clauses.join(" AND ")
        );
        let count = self.query_single_u64(&sql, "cnt").await?;
        Ok(json!({
            "spanCount": count,
            "evaluatedAt": now.to_rfc3339(),
        }))
    }

    async fn query_exceptions(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("exceptionMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds(cfg, "lastXSecondsOfExceptions");
        let start = now - ChronoDuration::seconds(lookback);
        let prev_start = start - ChronoDuration::seconds(lookback);
        let baseline_start = start - ChronoDuration::days(7);

        let service_ids = cfg
            .map(|c| string_list(c.get("telemetryServiceIds")))
            .unwrap_or_default();

        let mut base_filters = vec![format!("projectId = {}", ch_quote(&project_id.to_string()))];
        if let Some(cfg) = cfg {
            if !service_ids.is_empty() {
                base_filters.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            let ex_types = string_list(cfg.get("exceptionTypes"));
            if !ex_types.is_empty() {
                base_filters.push(format!("exceptionType IN ({})", ch_in_list(&ex_types)));
            } else if let Some(ex_type) = non_empty_str(cfg.get("exceptionType")) {
                base_filters.push(format!(
                    "positionCaseInsensitive(ifNull(exceptionType, ''), {}) > 0",
                    ch_quote(ex_type)
                ));
            }
            let excluded_types = string_list(cfg.get("excludedExceptionTypes"));
            if !excluded_types.is_empty() {
                base_filters.push(format!(
                    "ifNull(exceptionType, '') NOT IN ({})",
                    ch_in_list(&excluded_types)
                ));
            }
            if let Some(msg) = non_empty_str(cfg.get("message")) {
                base_filters.push(format!(
                    "positionCaseInsensitive(ifNull(message, ''), {}) > 0",
                    ch_quote(msg)
                ));
            }
            push_attribute_clauses(&mut base_filters, cfg.get("attributes"));
        }
        let base_where = base_filters.join(" AND ");

        let current_sql = format!(
            "SELECT count() AS exceptionCount, \
                    uniqExactIf(sessionId, sessionId != '') AS sessionsWithExceptions, \
                    uniqExactIf({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS installsWithExceptions \
             FROM ExceptionItemV3 WHERE {base_where} AND time >= {} AND time <= {}",
            ch_ts(start),
            ch_ts(now)
        );
        let current_rows = self.query_rows(&current_sql).await?;
        let current_row = current_rows.first();
        let exception_count = current_row
            .and_then(|r| json_u64(r.get("exceptionCount")))
            .unwrap_or(0);
        let sessions_with_exceptions_raw = current_row
            .and_then(|r| json_u64(r.get("sessionsWithExceptions")))
            .unwrap_or(0);
        let installs_with_exceptions_raw = current_row
            .and_then(|r| json_u64(r.get("installsWithExceptions")))
            .unwrap_or(0);

        // Total sessions & installs over the same window from SpanItemV3 (matching
        // ExceptionMonitorMeasures.readSessions / readInstalls).
        let mut span_clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime <= {}", ch_ts(now)),
        ];
        if !service_ids.is_empty() {
            span_clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
        }
        let span_sql = format!(
            "SELECT uniqExactIf(sessionId, sessionId != '') AS totalSessions, \
                    uniqExactIf({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS totalInstalls \
             FROM SpanItemV3 WHERE {}",
            span_clauses.join(" AND ")
        );
        let span_rows = self.query_rows(&span_sql).await.unwrap_or_default();
        let span_row = span_rows.first();
        let total_sessions = span_row
            .and_then(|r| json_u64(r.get("totalSessions")))
            .unwrap_or(0);
        let total_installs = span_row
            .and_then(|r| json_u64(r.get("totalInstalls")))
            .unwrap_or(0);

        let sessions_with_exceptions_count = sessions_with_exceptions_raw.min(total_sessions);
        let sessions_with_exceptions_percent =
            share_with_exceptions_percent(sessions_with_exceptions_raw, total_sessions);
        let installs_with_exceptions_count = installs_with_exceptions_raw.min(total_installs);
        let installs_with_exceptions_percent =
            share_with_exceptions_percent(installs_with_exceptions_raw, total_installs);

        let prev_sql = format!(
            "SELECT count() AS cnt FROM ExceptionItemV3 WHERE {base_where} AND time >= {} AND time < {}",
            ch_ts(prev_start),
            ch_ts(start)
        );
        let prev_count = self.query_single_u64(&prev_sql, "cnt").await?;

        // Read new and regressed exception group counts from PostgreSQL `"TelemetryException"`
        // (matching ExceptionMonitorMeasures.ts). Fall back to ClickHouse distinct fingerprint
        // diff for newExceptionCount if the project has no Postgres TelemetryException groups.
        let (pg_has_groups, pg_new_count, regressed_count) = self
            .query_pg_exception_groups(project_id, cfg, start, now)
            .await?;

        let new_count = if pg_has_groups {
            pg_new_count
        } else {
            let new_sql = format!(
                "SELECT uniqExact(fingerprint) AS cnt FROM ExceptionItemV3 \
                 WHERE {base_where} AND time >= {} AND time <= {} \
                   AND fingerprint != '' \
                   AND fingerprint NOT IN ( \
                     SELECT DISTINCT fingerprint FROM ExceptionItemV3 \
                     WHERE {base_where} AND time >= {} AND time < {} \
                   )",
                ch_ts(start),
                ch_ts(now),
                ch_ts(baseline_start),
                ch_ts(start)
            );
            self.query_single_u64(&new_sql, "cnt").await?
        };

        let increase_pct: Option<f64> = if prev_count > 0 {
            Some(((exception_count as f64 - prev_count as f64) / prev_count as f64) * 100.0)
        } else if exception_count > 0 {
            Some(100.0)
        } else {
            Some(0.0)
        };

        Ok(json!({
            "exceptionCount": exception_count,
            "newExceptionCount": new_count,
            "regressedExceptionCount": regressed_count,
            "exceptionCountIncreasePercent": increase_pct,
            "sessionCount": total_sessions,
            "sessionsWithExceptionsCount": sessions_with_exceptions_count,
            "sessionsWithExceptionsPercent": sessions_with_exceptions_percent,
            "installCount": total_installs,
            "installsWithExceptionsCount": installs_with_exceptions_count,
            "installsWithExceptionsPercent": installs_with_exceptions_percent,
            "evaluatedAt": now.to_rfc3339(),
        }))
    }

    async fn query_pg_exception_groups(
        &self,
        project_id: Uuid,
        cfg: Option<&Map<String, Value>>,
        start: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<(bool, u64, u64), EvaluationError> {
        let any_row: Option<i32> = sqlx::query_scalar(
            r#"SELECT 1 FROM "TelemetryException" WHERE "projectId" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        if any_row.is_none() {
            return Ok((false, 0, 0));
        }

        let new_count = self
            .count_pg_exception_groups(project_id, cfg, "firstSeenAt", start, now, false)
            .await?;
        let regressed_count = self
            .count_pg_exception_groups(project_id, cfg, "regressedAt", start, now, true)
            .await?;
        Ok((true, new_count, regressed_count))
    }

    async fn count_pg_exception_groups(
        &self,
        project_id: Uuid,
        cfg: Option<&Map<String, Value>>,
        time_column: &'static str,
        start: DateTime<Utc>,
        now: DateTime<Utc>,
        force_unresolved: bool,
    ) -> Result<u64, EvaluationError> {
        let mut qb: QueryBuilder<Postgres> = QueryBuilder::new(
            r#"SELECT COUNT(*)::bigint AS cnt FROM "TelemetryException" WHERE "projectId" = "#,
        );
        qb.push_bind(project_id);
        qb.push(r#" AND "deletedAt" IS NULL AND ""#);
        qb.push(time_column);
        qb.push(r#"" >= "#);
        qb.push_bind(start);
        qb.push(r#" AND ""#);
        qb.push(time_column);
        qb.push(r#"" <= "#);
        qb.push_bind(now);

        let include_resolved = cfg
            .and_then(|c| c.get("includeResolved"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_archived = cfg
            .and_then(|c| c.get("includeArchived"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        if force_unresolved || !include_resolved {
            qb.push(r#" AND COALESCE("isResolved", false) = false"#);
        }
        if !include_archived {
            qb.push(r#" AND COALESCE("isArchived", false) = false"#);
        }

        if let Some(cfg) = cfg {
            let service_ids: Vec<Uuid> = string_list(cfg.get("telemetryServiceIds"))
                .into_iter()
                .filter_map(|s| Uuid::parse_str(&s).ok())
                .collect();
            if !service_ids.is_empty() {
                qb.push(r#" AND "primaryEntityId" = ANY("#);
                qb.push_bind(service_ids);
                qb.push(")");
            }
            let ex_types = string_list(cfg.get("exceptionTypes"));
            if !ex_types.is_empty() {
                qb.push(r#" AND "exceptionType" = ANY("#);
                qb.push_bind(ex_types);
                qb.push(")");
            } else if let Some(ex_type) = non_empty_str(cfg.get("exceptionType")) {
                qb.push(r#" AND COALESCE("exceptionType", '') ILIKE "#);
                qb.push_bind(format!("%{ex_type}%"));
            }
            let excluded_types = string_list(cfg.get("excludedExceptionTypes"));
            if !excluded_types.is_empty() {
                qb.push(r#" AND ("exceptionType" IS NULL OR NOT ("exceptionType" = ANY("#);
                qb.push_bind(excluded_types);
                qb.push(")))");
            }
            let environments = string_list(cfg.get("environments"));
            if !environments.is_empty() {
                qb.push(r#" AND "environment" = ANY("#);
                qb.push_bind(environments);
                qb.push(")");
            }
            if cfg.get("unhandledOnly").and_then(Value::as_bool) == Some(true)
                || cfg
                    .get("handling")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case("unhandled"))
            {
                qb.push(r#" AND "unhandled" = true"#);
            }
            if let Some(msg) = non_empty_str(cfg.get("message")) {
                qb.push(r#" AND COALESCE("message", '') ILIKE "#);
                qb.push_bind(format!("%{msg}%"));
            }
        }

        let cnt: i64 = qb.build_query_scalar().fetch_one(&self.pool).await?;
        Ok(u64::try_from(cnt.max(0)).unwrap_or(0))
    }

    async fn query_profiles(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("profileMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds(cfg, "lastXSecondsOfProfiles");
        let start = now - ChronoDuration::seconds(lookback);

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime <= {}", ch_ts(now)),
        ];
        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            let profile_types = string_list(cfg.get("profileTypes"));
            if !profile_types.is_empty() {
                clauses.push(format!("profileType IN ({})", ch_in_list(&profile_types)));
            }
            push_attribute_clauses(&mut clauses, cfg.get("attributes"));
        }

        let sql = format!(
            "SELECT count() AS cnt FROM ProfileItemV3 WHERE {}",
            clauses.join(" AND ")
        );
        let count = self.query_single_u64(&sql, "cnt").await?;

        let mut payload = json!({
            "profileCount": count,
            "evaluatedAt": now.to_rfc3339(),
        });

        if let Some(func_name) = cfg.and_then(|c| non_empty_str(c.get("functionName"))) {
            let sample_sql = format!(
                "SELECT sum(value) AS totalVal, \
                        sumIf(value, arrayExists(f -> positionCaseInsensitive(f, {}) > 0, stacktrace)) AS matchedVal, \
                        count() AS sampleCnt \
                 FROM ProfileSampleItemV3 \
                 WHERE projectId = {} AND time >= {} AND time <= {}",
                ch_quote(func_name),
                ch_quote(&project_id.to_string()),
                ch_ts(start),
                ch_ts(now),
            );
            if let Ok(rows) = self.query_rows(&sample_sql).await {
                if let Some(r) = rows.first() {
                    let total = json_f64(r.get("totalVal")).unwrap_or(0.0);
                    let matched = json_f64(r.get("matchedVal")).unwrap_or(0.0);
                    let samples = json_u64(r.get("sampleCnt")).unwrap_or(0);
                    let share = if total > 0.0 {
                        (matched / total) * 100.0
                    } else {
                        0.0
                    };
                    if let Some(obj) = payload.as_object_mut() {
                        obj.insert(
                            "functionShare".to_string(),
                            json!({
                                "windowSampleCount": samples,
                                "sharePercent": share,
                            }),
                        );
                    }
                }
            }
        }

        Ok(payload)
    }

    async fn query_security_events(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step
            .get("securityEventsMonitor")
            .or_else(|| step.get("securityEventMonitor"))
            .and_then(Value::as_object);
        let lookback = extract_lookback_seconds(cfg, "lastXSecondsOfEvents");
        let start = now - ChronoDuration::seconds(lookback);

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("time >= {}", ch_ts(start)),
            format!("time <= {}", ch_ts(now)),
        ];
        if let Some(cfg) = cfg {
            let severities = string_list(cfg.get("severityNames"));
            if !severities.is_empty() {
                clauses.push(format!("severityName IN ({})", ch_in_list(&severities)));
            }
            let categories = string_list(cfg.get("categoryNames"));
            if !categories.is_empty() {
                clauses.push(format!("categoryName IN ({})", ch_in_list(&categories)));
            }
            let classes = string_list(cfg.get("classNames"));
            if !classes.is_empty() {
                clauses.push(format!("className IN ({})", ch_in_list(&classes)));
            }
            let vendors = string_list(cfg.get("vendorNames"));
            if !vendors.is_empty() {
                clauses.push(format!("vendorName IN ({})", ch_in_list(&vendors)));
            }
            if let Some(rule_id) = non_empty_str(cfg.get("ruleId")) {
                clauses.push(format!("ruleId = {}", ch_quote(rule_id)));
            }
            if let Some(msg) = non_empty_str(cfg.get("message")) {
                clauses.push(format!(
                    "positionCaseInsensitive(message, {}) > 0",
                    ch_quote(msg)
                ));
            }
            push_attribute_clauses(&mut clauses, cfg.get("attributes"));
        }

        let sql = format!(
            "SELECT count() AS cnt FROM SecurityEventItemV1 WHERE {}",
            clauses.join(" AND ")
        );
        let count = self.query_single_u64(&sql, "cnt").await?;
        Ok(json!({
            "securityEventCount": count,
            "evaluatedAt": now.to_rfc3339(),
        }))
    }

    async fn query_llm(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("llmMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds(cfg, "lastXSecondsOfSpans");
        let start = now - ChronoDuration::seconds(lookback);

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime <= {}", ch_ts(now)),
            "(isLlmSpan = true OR has(attributeKeys, 'gen_ai.system') OR has(attributeKeys, 'gen_ai.request.model'))".to_string(),
        ];
        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            let systems = string_list(cfg.get("llmSystems").or_else(|| cfg.get("llmSystem")));
            if !systems.is_empty() {
                clauses.push(format!(
                    "ifNull(llmSystem, '') IN ({})",
                    ch_in_list(&systems)
                ));
            }
            let models = string_list(cfg.get("llmModels").or_else(|| cfg.get("llmRequestModel")));
            if !models.is_empty() {
                clauses.push(format!(
                    "ifNull(llmRequestModel, '') IN ({})",
                    ch_in_list(&models)
                ));
            }
        }

        let sql = format!(
            "SELECT count() AS totalCnt, \
                    countIf(length(llmIssues) > 0 OR statusCode = 2 OR hasException = true) AS badCnt \
             FROM SpanItemV3 WHERE {}",
            clauses.join(" AND ")
        );
        let rows = self.query_rows(&sql).await?;
        let row = rows.first();
        let total = row.and_then(|r| json_u64(r.get("totalCnt"))).unwrap_or(0);
        let bad = row.and_then(|r| json_u64(r.get("badCnt"))).unwrap_or(0);
        let bad_pct = if total > 0 {
            (bad as f64 / total as f64) * 100.0
        } else {
            0.0
        };

        Ok(json!({
            "llmAnswerCount": total,
            "llmBadAnswerCount": bad,
            "llmBadAnswerPercent": bad_pct,
            "evaluatedAt": now.to_rfc3339(),
        }))
    }

    async fn query_metrics(
        &self,
        project_id: Uuid,
        mtype: &str,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = metric_config_for_step(step, mtype);
        let lookback = extract_lookback_seconds(cfg, "lastXSecondsOfMetrics");
        let start = now - ChronoDuration::seconds(lookback);

        let view_config = cfg
            .and_then(|c| c.get("metricViewConfig"))
            .or_else(|| step.get("metricViewConfig"));

        // PromQL metric monitor path (`PromQLMetricMonitor.ts`).
        let promql_query = view_config
            .and_then(|vc| {
                non_empty_str(vc.get("promQLQuery"))
                    .or_else(|| non_empty_str(vc.get("promqlQuery")))
            })
            .or_else(|| {
                cfg.and_then(|c| {
                    non_empty_str(c.get("promQLQuery"))
                        .or_else(|| non_empty_str(c.get("promqlQuery")))
                })
            });
        if let Some(promql) = promql_query {
            let service_ids = cfg
                .map(|c| string_list(c.get("telemetryServiceIds")))
                .unwrap_or_default();
            let result = evaluate_promql_query(
                &self.clickhouse,
                project_id,
                promql,
                start,
                now,
                &service_ids,
            )
            .await
            .map_err(|err| EvaluationError::Locked(err.to_string()))?;
            return Ok(promql_result_to_payload(&result, promql, now));
        }

        let query_configs = view_config
            .and_then(|vc| vc.get("queryConfigs"))
            .and_then(Value::as_array);

        let mut metric_results = Vec::new();
        let mut named_series: Vec<NamedMetricSeries> = Vec::new();

        if let Some(configs) = query_configs {
            for (idx, qc) in configs.iter().enumerate() {
                let alias = qc
                    .pointer("/metricAliasData/metricVariable")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("a{idx}"));
                let query_data = qc.get("metricQueryData").and_then(Value::as_object);
                let filter_data = query_data
                    .and_then(|qd| qd.get("filterData"))
                    .and_then(Value::as_object);
                let metric_name = filter_data
                    .and_then(|f| non_empty_str(f.get("metricName")))
                    .or_else(|| qc.get("metricName").and_then(Value::as_str));
                let agg_type = filter_data
                    .and_then(|f| {
                        non_empty_str(f.get("aggegationType"))
                            .or_else(|| non_empty_str(f.get("aggregationType")))
                    })
                    .or_else(|| {
                        query_data.and_then(|qd| {
                            non_empty_str(qd.get("aggegationType"))
                                .or_else(|| non_empty_str(qd.get("aggregationType")))
                        })
                    });
                let group_by = extract_group_by_keys(query_data);
                let points = match metric_name {
                    Some(name) => {
                        self.query_metric_points_aggregated(
                            project_id,
                            name,
                            start,
                            now,
                            lookback,
                            filter_data,
                            agg_type,
                            &group_by,
                        )
                        .await?
                    }
                    None => Vec::new(),
                };
                metric_results.push(series_to_metric_result_json(&alias, &points));
                named_series.push(NamedMetricSeries {
                    alias,
                    points,
                    is_grouped: !group_by.is_empty(),
                });
            }
        } else if let Some(metric_name) = cfg.and_then(|c| non_empty_str(c.get("metricName"))) {
            let agg_type = cfg.and_then(|c| {
                non_empty_str(c.get("aggegationType"))
                    .or_else(|| non_empty_str(c.get("aggregationType")))
            });
            let group_by = extract_group_by_keys(cfg);
            let points = self
                .query_metric_points_aggregated(
                    project_id,
                    metric_name,
                    start,
                    now,
                    lookback,
                    cfg,
                    agg_type,
                    &group_by,
                )
                .await?;
            metric_results.push(series_to_metric_result_json("a", &points));
            named_series.push(NamedMetricSeries {
                alias: "a".to_string(),
                points,
                is_grouped: !group_by.is_empty(),
            });
        }

        // Evaluate `formulaConfigs` sequentially so later formulas may reference queries or earlier formulas.
        if let Some(formula_configs) = view_config
            .and_then(|vc| vc.get("formulaConfigs"))
            .and_then(Value::as_array)
        {
            for (idx, fc) in formula_configs.iter().enumerate() {
                let alias = fc
                    .pointer("/metricAliasData/metricVariable")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("f{idx}"));
                let formula_expr = fc
                    .pointer("/metricFormulaData/metricFormula")
                    .and_then(Value::as_str)
                    .or_else(|| fc.get("metricFormula").and_then(Value::as_str))
                    .unwrap_or_default();
                let points = evaluate_metric_formula(formula_expr, &named_series)
                    .map_err(|err| EvaluationError::Locked(err.to_string()))?;
                metric_results.push(series_to_metric_result_json(&alias, &points));
                named_series.push(NamedMetricSeries {
                    alias,
                    points,
                    is_grouped: false,
                });
            }
        }

        let mut payload = json!({
            "metricResult": metric_results,
            "evaluatedAt": now.to_rfc3339(),
        });
        if let (Some(vc), Some(obj)) = (view_config, payload.as_object_mut()) {
            obj.insert("metricViewConfig".to_string(), vc.clone());
        }
        Ok(payload)
    }

    /// Queries ClickHouse `MetricItemV3` using server-side SQL aggregation and time
    /// bucketing (plus optional `groupBy` attributes) instead of fetching raw unaggregated rows.
    #[allow(clippy::too_many_arguments)]
    async fn query_metric_points_aggregated(
        &self,
        project_id: Uuid,
        metric_name: &str,
        start: DateTime<Utc>,
        now: DateTime<Utc>,
        lookback_secs: i64,
        filter_data: Option<&Map<String, Value>>,
        aggregation_type: Option<&str>,
        group_by: &[String],
    ) -> Result<Vec<MetricPoint>, EvaluationError> {
        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("name = {}", ch_quote(metric_name)),
            format!("time >= {}", ch_ts(start)),
            format!("time <= {}", ch_ts(now)),
            "value IS NOT NULL".to_string(),
        ];
        if let Some(fd) = filter_data {
            let entities = string_list(
                fd.get("primaryEntityIds")
                    .or_else(|| fd.get("primaryEntityId"))
                    .or_else(|| fd.get("telemetryServiceIds")),
            );
            if !entities.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&entities)));
            }
            push_attribute_clauses(&mut clauses, fd.get("attributes"));
        }

        let agg_expr = ch_metric_agg_expr(aggregation_type);
        let bucket_secs = metric_bucket_seconds(lookback_secs);

        let mut select_cols = vec![
            format!(
                "toUnixTimestamp64Milli(toDateTime64(toStartOfInterval(time, INTERVAL {bucket_secs} second), 3, 'UTC')) AS bucketMs"
            ),
            format!("{agg_expr} AS aggVal"),
        ];
        let mut group_cols = vec!["bucketMs".to_string()];

        for (idx, attr_key) in group_by.iter().enumerate() {
            let alias = format!("g_{idx}");
            select_cols.push(format!("attributes[{}] AS {alias}", ch_quote(attr_key)));
            group_cols.push(alias);
        }

        let sql = format!(
            "SELECT {} FROM MetricItemV3 WHERE {} GROUP BY {} ORDER BY bucketMs ASC LIMIT {MAX_METRIC_BUCKETS}",
            select_cols.join(", "),
            clauses.join(" AND "),
            group_cols.join(", "),
        );
        let rows = self.query_rows(&sql).await?;
        let mut points = Vec::with_capacity(rows.len());
        for row in rows {
            let Some(val) = json_f64(row.get("aggVal")).filter(|v| v.is_finite()) else {
                continue;
            };
            let ts = row
                .get("bucketMs")
                .and_then(|v| v.as_i64().or_else(|| v.as_str()?.parse::<i64>().ok()))
                .and_then(DateTime::from_timestamp_millis)
                .unwrap_or(now)
                .to_rfc3339();
            let mut attrs = BTreeMap::new();
            for (idx, attr_key) in group_by.iter().enumerate() {
                let alias = format!("g_{idx}");
                if let Some(s) = row.get(&alias).and_then(Value::as_str) {
                    attrs.insert(attr_key.clone(), s.to_string());
                }
            }
            points.push(MetricPoint {
                timestamp: ts,
                value: val,
                attributes: attrs,
            });
        }
        Ok(points)
    }

    async fn query_rows(&self, sql: &str) -> Result<Vec<Value>, EvaluationError> {
        self.clickhouse
            .query_json_rows::<Value>(sql)
            .await
            .map_err(|err| EvaluationError::Locked(format!("ClickHouse query failed: {err}")))
    }

    async fn query_single_u64(&self, sql: &str, field: &str) -> Result<u64, EvaluationError> {
        let rows = self.query_rows(sql).await?;
        Ok(rows
            .first()
            .and_then(|r| json_u64(r.get(field)))
            .unwrap_or(0))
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
            .enqueue_due_monitors(now, 100)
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
// Server Monitor & Incoming Email Ingest Jobs + CheckOnlineStatus + Probe Status
// ============================================================================

/// Processes queued Server monitor agent reports on `MonitorIngest`.
///
/// Unwraps both single-wrapped (`{ secretKey, serverMonitorResponse: { ... } }`)
/// and double-wrapped (`{ secretKey, serverMonitorResponse: { serverMonitorResponse: { ... } } }`)
/// envelopes, strips agent credentials (`strip_agent_credentials`), stamps
/// `requestReceivedAt`/`timeNow`, and runs evaluation inside
/// [`OnCallPageTiming::run_with_check_received_at`].
#[derive(Debug, Clone)]
pub struct ServerMonitorIngestJob {
    evaluator: PgMonitorEvaluator,
    keys: MonitorKeys,
}

impl ServerMonitorIngestJob {
    /// Creates a Server monitor ingest job processor.
    pub fn new(evaluator: PgMonitorEvaluator, keys: MonitorKeys) -> Self {
        Self { evaluator, keys }
    }
}

#[async_trait]
impl IngestJob for ServerMonitorIngestJob {
    fn job_name(&self) -> &'static str {
        extra_ingest_jobs::SERVER_MONITOR_INGEST
    }

    async fn apply(&self, data: &Value) -> Result<Option<Evaluation>, IngestError> {
        let secret_key = data
            .get("secretKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
        let found = self
            .keys
            .find_monitor(
                MonitorKeyColumn::ServerMonitor,
                secret_key,
                monitor_type::SERVER,
            )
            .await
            .map_err(|e| IngestError::Retry(e.to_string()))?
            .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
        let now = Utc::now();
        let unwrapped = unwrap_server_monitor_payload(data);
        let mut payload = strip_agent_credentials(&unwrapped);
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "monitorId".to_string(),
                Value::String(found.monitor_id.to_string()),
            );
            obj.insert(
                "projectId".to_string(),
                Value::String(found.project_id.to_string()),
            );
            obj.entry("requestReceivedAt".to_string())
                .or_insert_with(|| Value::String(now.to_rfc3339()));
            obj.entry("timeNow".to_string())
                .or_insert_with(|| Value::String(now.to_rfc3339()));
        }
        if let Some(reason) = found.pause_reason {
            self.evaluator
                .record_not_evaluated(
                    found.project_id,
                    found.monitor_id,
                    monitor_type::SERVER,
                    found.keep_response_content,
                    &payload,
                    reason,
                    now,
                )
                .await;
            return Ok(None);
        }

        let ingestion_ts = parse_optional_timestamp(
            data.get("ingestionTimestamp")
                .or_else(|| data.get("receivedAt"))
                .or_else(|| payload.get("requestReceivedAt")),
        );

        let presented = PresentedKey {
            column: MonitorKeyColumn::ServerMonitor,
            key: secret_key,
            secrets: self.keys.secrets(),
        };
        let eval_res = OnCallPageTiming::run_with_check_received_at(
            ingestion_ts,
            now,
            self.evaluator
                .evaluate_server_monitor(&payload, Some(presented), now),
        )
        .await;
        settle(eval_res)
    }
}

/// Cron-triggered silent-server sweep executor (`ServerMonitor:CheckOnlineStatus`).
///
/// Queries active `Server` monitors whose `serverMonitorRequestReceivedAt` is null or
/// older than `stale_cutoff_minutes` (default 3 minutes), checks
/// [`MonitorHeartbeatState::get_latest_arrivals`] to avoid false offline transitions
/// while PG heartbeat writes are fenced, filters to monitors whose criteria check
/// `"Is Online"`, and evaluates each through [`PgMonitorEvaluator::evaluate_server_monitor`]
/// with `onlyCheckRequestReceivedAt = true`.
#[derive(Debug, Clone)]
pub struct CheckServerOnlineStatusExecutor {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
    heartbeat_state: Option<MonitorHeartbeatState>,
    stale_cutoff_minutes: i64,
}

impl CheckServerOnlineStatusExecutor {
    /// Creates a `ServerMonitor:CheckOnlineStatus` sweep executor using the default
    /// 3-minute staleness cutoff (`SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES`).
    pub fn new(pool: PgPool, evaluator: PgMonitorEvaluator) -> Self {
        let heartbeat_state = evaluator.heartbeat_state().cloned();
        Self {
            pool,
            evaluator,
            heartbeat_state,
            stale_cutoff_minutes: SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES,
        }
    }

    /// Overrides the heartbeat state consulted for live arrivals.
    pub fn with_heartbeat_state(mut self, state: MonitorHeartbeatState) -> Self {
        self.heartbeat_state = Some(state);
        self
    }

    /// Overrides the staleness cutoff in minutes (minimum 1 minute).
    pub fn with_stale_cutoff_minutes(mut self, minutes: i64) -> Self {
        self.stale_cutoff_minutes = minutes.max(1);
        self
    }

    /// Evaluates up to `limit` silent active `Server` monitors at `now`.
    pub async fn check_due_monitors(
        &self,
        now: DateTime<Utc>,
        limit: i64,
    ) -> Result<usize, EvaluationError> {
        let stale_cutoff = match self.evaluator.receiving_coverage() {
            Some(coverage) => {
                coverage
                    .get_silence_cutoff(self.stale_cutoff_minutes, now)
                    .await
            }
            None => now - ChronoDuration::minutes(self.stale_cutoff_minutes),
        };
        let rows = sqlx::query(
            r#"SELECT m."_id",
                      m."projectId",
                      m."monitorSteps",
                      m."serverMonitorRequestReceivedAt",
                      m."createdAt",
                      m."serverMonitorResponse"
               FROM "Monitor" m
               JOIN "Project" p ON p."_id" = m."projectId"
               WHERE m."monitorType" = $1
                 AND m."deletedAt" IS NULL
                 AND m."isArchived" = false
                 AND m."disableActiveMonitoring" = false
                 AND m."disableActiveMonitoringBecauseOfManualIncident" = false
                 AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (
                     m."serverMonitorRequestReceivedAt" IS NULL
                     OR m."serverMonitorRequestReceivedAt" <= $2
                 )
               ORDER BY m."serverMonitorRequestReceivedAt" ASC NULLS FIRST, m."_id" ASC
               LIMIT $3"#,
        )
        .bind(monitor_type::SERVER)
        .bind(stale_cutoff)
        .bind(limit.max(1))
        .fetch_all(&self.pool)
        .await?;

        struct Candidate {
            monitor_id: Uuid,
            project_id: Uuid,
            row_received_at: Option<DateTime<Utc>>,
            created_at: DateTime<Utc>,
            stored_response: Option<Value>,
        }

        let mut candidates = Vec::new();
        for row in rows {
            let steps: Value = row
                .try_get::<Option<Value>, _>("monitorSteps")?
                .unwrap_or(Value::Null);
            if !should_process_server_monitor(&steps) {
                continue;
            }
            candidates.push(Candidate {
                monitor_id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                row_received_at: row.try_get("serverMonitorRequestReceivedAt")?,
                created_at: row.try_get("createdAt")?,
                stored_response: row.try_get("serverMonitorResponse")?,
            });
        }

        if candidates.is_empty() {
            return Ok(0);
        }

        let candidate_ids: Vec<Uuid> = candidates.iter().map(|c| c.monitor_id).collect();
        let latest_arrivals = match &self.heartbeat_state {
            Some(hb) => {
                hb.get_latest_arrivals(HeartbeatArrivalKind::ServerReport, &candidate_ids)
                    .await
            }
            None => std::collections::HashMap::new(),
        };

        let mut evaluated = 0usize;
        for c in candidates {
            let live_arrival = latest_arrivals.get(&c.monitor_id).copied();
            if live_arrival.is_some_and(|ts| ts > stale_cutoff) {
                // Server reported a fresher heartbeat in cache while PG write was fenced.
                continue;
            }
            let stored_received_at = c
                .stored_response
                .as_ref()
                .and_then(|v| parse_optional_timestamp(v.get("requestReceivedAt")));
            let effective_received_at = live_arrival
                .or(c.row_received_at)
                .or(stored_received_at)
                .unwrap_or(c.created_at);
            let hostname = c
                .stored_response
                .as_ref()
                .and_then(|v| v.get("hostname"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();

            let payload = json!({
                "monitorId": c.monitor_id.to_string(),
                "projectId": c.project_id.to_string(),
                "onlyCheckRequestReceivedAt": true,
                "requestReceivedAt": effective_received_at.to_rfc3339(),
                "hostname": hostname,
                "timeNow": now.to_rfc3339(),
            });

            match self
                .evaluator
                .evaluate_server_monitor(&payload, None, now)
                .await
            {
                Ok(_) => evaluated += 1,
                Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
                Err(err) => {
                    tracing::warn!(
                        monitor_id = %c.monitor_id,
                        error = %err,
                        "ServerMonitor:CheckOnlineStatus evaluation failed"
                    );
                }
            }
        }

        Ok(evaluated)
    }
}

#[async_trait]
impl DomainJobExecutor for CheckServerOnlineStatusExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = self
            .check_due_monitors(Utc::now(), 500)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: count as u64,
            summary: format!(
                "{SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB}: evaluated {count} stale server monitors"
            ),
        })
    }
}

/// Registers [`CheckServerOnlineStatusExecutor`] on `registry` under
/// `"ServerMonitor:CheckOnlineStatus"`.
pub fn register_server_monitor_executor(
    registry: &mut DomainExecutorRegistry,
    executor: Arc<CheckServerOnlineStatusExecutor>,
) {
    registry.register_job(SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB, executor);
}

/// Returns `true` when any criteria on `steps` includes an `"Is Online"` filter
/// (`CheckOnlineStatus.shouldProcessRequest`).
pub fn should_process_server_monitor(steps: &Value) -> bool {
    criteria_of_steps(steps).into_iter().any(|criteria| {
        criteria
            .get("filters")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|f| f.get("checkOn").and_then(Value::as_str) == Some(check_on::IS_ONLINE))
    })
}

/// Processes queued Incoming Email monitor reports on `MonitorIngest`.
#[derive(Debug, Clone)]
pub struct IncomingEmailIngestJob {
    evaluator: PgMonitorEvaluator,
    keys: MonitorKeys,
}

impl IncomingEmailIngestJob {
    /// Creates an Incoming Email ingest job processor.
    pub fn new(evaluator: PgMonitorEvaluator, keys: MonitorKeys) -> Self {
        Self { evaluator, keys }
    }
}

#[async_trait]
impl IngestJob for IncomingEmailIngestJob {
    fn job_name(&self) -> &'static str {
        extra_ingest_jobs::INCOMING_EMAIL_INGEST
    }

    async fn apply(&self, data: &Value) -> Result<Option<Evaluation>, IngestError> {
        // 1. Workflow incoming-email trigger (`workflow-<uuid>@...`, `#14425` Finding 8).
        if let Some(workflow_secret_key) = data
            .get("workflowSecretKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            self.deliver_workflow_email(workflow_secret_key, data)
                .await?;
            return Ok(None);
        }

        // 2. Custom local-part incoming-email monitor (`<custom>@...`, `#14425` Finding 8).
        let custom_local_part = data
            .get("customLocalPart")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let secret_key = data
            .get("secretKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());

        let (found, presented) = if let Some(custom_part) = custom_local_part {
            let found = self
                .keys
                .find_incoming_email_monitor_by_custom_local_part(custom_part)
                .await
                .map_err(|e| IngestError::Retry(e.to_string()))?
                .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
            (found, None)
        } else if let Some(key) = secret_key {
            let found = self
                .keys
                .find_monitor(
                    MonitorKeyColumn::IncomingEmail,
                    key,
                    monitor_type::INCOMING_EMAIL,
                )
                .await
                .map_err(|e| IngestError::Retry(e.to_string()))?
                .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
            // Giving a monitor a custom address retires its generated address
            // (`ProcessProbeIngest.ts:991`).
            if self
                .keys
                .has_custom_incoming_email_local_part(found.monitor_id)
                .await
                .map_err(|e| IngestError::Retry(e.to_string()))?
            {
                tracing::debug!(
                    monitor_id = %found.monitor_id,
                    "ignoring email to generated address because monitor uses a custom address"
                );
                return Ok(None);
            }
            (
                found,
                Some(PresentedKey {
                    column: MonitorKeyColumn::IncomingEmail,
                    key,
                    secrets: self.keys.secrets(),
                }),
            )
        } else {
            return Err(IngestError::Dropped(
                refusals::MONITOR_NOT_FOUND.to_string(),
            ));
        };

        let mut payload = data
            .get("incomingEmailMonitorRequest")
            .cloned()
            .unwrap_or_else(|| data.clone());
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "monitorId".to_string(),
                Value::String(found.monitor_id.to_string()),
            );
            obj.insert(
                "projectId".to_string(),
                Value::String(found.project_id.to_string()),
            );
        }
        if let Some(reason) = found.pause_reason {
            self.evaluator
                .record_not_evaluated(
                    found.project_id,
                    found.monitor_id,
                    monitor_type::INCOMING_EMAIL,
                    found.keep_response_content,
                    &payload,
                    reason,
                    Utc::now(),
                )
                .await;
            return Ok(None);
        }
        settle(
            self.evaluator
                .evaluate_incoming_email(&payload, presented, Utc::now())
                .await,
        )
    }
}

impl IncomingEmailIngestJob {
    /// Delivers an email addressed to `workflow-<secretKey>@...` by creating a scheduled
    /// `WorkflowLog` row and enqueuing a `Workflow:Run` job onto `QueueName::Workflow`,
    /// masking the bearer `workflow_secret_key` everywhere in the payload
    /// (`IncomingEmailWorkflowDelivery.ts` + `ou-workflow/src/api.rs:deliver_email`).
    async fn deliver_workflow_email(
        &self,
        workflow_secret_key: &str,
        data: &Value,
    ) -> Result<(), IngestError> {
        let Some(wf) = self
            .keys
            .find_workflow_by_incoming_email_key(workflow_secret_key)
            .await
            .map_err(|e| IngestError::Retry(e.to_string()))?
        else {
            tracing::debug!("incoming email addressed to unknown workflow key; ignoring");
            return Ok(());
        };
        if wf.trigger_id.as_deref() != Some("incoming-email")
            || wf.is_archived
            || !wf.is_enabled
            || wf.is_project_blocked
        {
            tracing::debug!(
                workflow_id = %wf.workflow_id,
                "workflow cannot accept incoming email (wrong trigger, archived, disabled, or blocked)"
            );
            return Ok(());
        }

        let now = Utc::now();
        let email = build_workflow_trigger_email(data, workflow_secret_key, now);
        let log_id = Uuid::new_v4();
        let trigger_values_text = email.to_string();
        let can_run_again = trigger_values_text.encode_utf16().count() <= 1024 * 1024;
        let log_line = format!(
            "{}: Workflow {} Scheduled.",
            now.format("%b %-d, %Y, %H:%M:%S UTC"),
            wf.workflow_id
        );

        sqlx::query(
            r#"INSERT INTO "WorkflowLog"
                   ("_id", "projectId", "workflowId", "workflowStatus", "isTestRun",
                    "canRunAgain", "triggerValues", "logs", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, 'Scheduled', false, $4, $5, $6, $7, $7)"#,
        )
        .bind(log_id)
        .bind(wf.project_id)
        .bind(wf.workflow_id)
        .bind(can_run_again)
        .bind(can_run_again.then_some(trigger_values_text))
        .bind(&log_line)
        .bind(now)
        .execute(self.evaluator.pool())
        .await
        .map_err(|e| IngestError::Retry(format!("failed to create WorkflowLog: {e}")))?;

        let queue = PgJobQueue::new(self.evaluator.pool().clone());
        let wf_queue = QueueName::Workflow;
        let mut job = EnqueueJob::new(
            wf_queue.as_str(),
            json!({
                "jobName": "Workflow:Run",
                "isScheduledRun": false,
                "dueAt": now.to_rfc3339(),
                "data": {
                    "data": email,
                    "workflowLogId": log_id.to_string(),
                    "workflowId": wf.workflow_id.to_string(),
                    "callChain": [],
                    "runOnlyComponentId": Value::Null,
                },
            }),
        );
        job.max_attempts = wf_queue.policy().retry.max_attempts;
        job.idempotency_key = Some(log_id.to_string());
        queue
            .enqueue(&job)
            .await
            .map_err(|e| IngestError::Retry(format!("failed to enqueue workflow run: {e}")))?;
        Ok(())
    }
}

/// Builds the email object handed to a workflow's Incoming Email trigger, masking the
/// workflow's bearer secret key everywhere (`IncomingEmailWorkflowDelivery.getEmail`).
pub fn build_workflow_trigger_email(
    data: &Value,
    workflow_secret_key: &str,
    now: DateTime<Utc>,
) -> Value {
    let from = data
        .get("emailFrom")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let to: Vec<String> = data
        .get("emailToAddresses")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| {
            data.get("emailTo")
                .and_then(Value::as_str)
                .map(|s| {
                    s.split(',')
                        .map(str::trim)
                        .filter(|p| !p.is_empty())
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default()
        });
    let cc: Vec<String> = data
        .get("emailCcAddresses")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    let subject = data
        .get("emailSubject")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let body = data
        .get("emailBody")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let received_at = data
        .get("emailReceivedAt")
        .or_else(|| data.get("receivedAt"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| now.to_rfc3339());

    let mut obj = Map::new();
    obj.insert("from".to_string(), Value::String(from));
    obj.insert("to".to_string(), json!(to));
    obj.insert("cc".to_string(), json!(cc));
    obj.insert("subject".to_string(), Value::String(subject));
    obj.insert("body".to_string(), Value::String(body));
    if let Some(html) = data.get("emailBodyHtml").and_then(Value::as_str) {
        obj.insert("htmlBody".to_string(), Value::String(html.to_string()));
    }
    if let Some(headers) = data.get("emailHeaders") {
        obj.insert("headers".to_string(), headers.clone());
    }
    if let Some(attachments) = data.get("attachments") {
        obj.insert("attachments".to_string(), attachments.clone());
    }
    obj.insert("receivedAt".to_string(), Value::String(received_at));

    mask_secret_in_value(&Value::Object(obj), workflow_secret_key)
}

fn mask_secret_in_value(value: &Value, secret: &str) -> Value {
    if secret.is_empty() {
        return value.clone();
    }
    match value {
        Value::String(s) => Value::String(replace_ascii_case_insensitive(s, secret, "[REDACTED]")),
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|v| mask_secret_in_value(v, secret))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(k, v)| (k.clone(), mask_secret_in_value(v, secret)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn replace_ascii_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let hay_lower = haystack.to_ascii_lowercase();
    let needle_lower = needle.to_ascii_lowercase();
    let mut out = String::with_capacity(haystack.len());
    let mut last = 0;
    for (idx, _) in hay_lower.match_indices(&needle_lower) {
        out.push_str(&haystack[last..idx]);
        out.push_str(replacement);
        last = idx + needle.len();
    }
    out.push_str(&haystack[last..]);
    out
}

/// Extracts the configured rolling lookback window (in seconds) for any telemetry or
/// infrastructure monitor step (`TelemetryMonitorEvaluator::evaluate_monitor`).
pub fn step_lookback_seconds(mtype: &str, step: &Map<String, Value>) -> i64 {
    match mtype {
        monitor_type::LOGS => extract_lookback_seconds(
            step.get("logMonitor").and_then(Value::as_object),
            "lastXSecondsOfLogs",
        ),
        monitor_type::TRACES => extract_lookback_seconds(
            step.get("traceMonitor").and_then(Value::as_object),
            "lastXSecondsOfSpans",
        ),
        monitor_type::EXCEPTIONS => extract_lookback_seconds(
            step.get("exceptionMonitor").and_then(Value::as_object),
            "lastXSecondsOfExceptions",
        ),
        monitor_type::PROFILES => extract_lookback_seconds(
            step.get("profileMonitor").and_then(Value::as_object),
            "lastXSecondsOfProfiles",
        ),
        monitor_type::SECURITY_EVENTS => extract_lookback_seconds(
            step.get("securityEventsMonitor")
                .or_else(|| step.get("securityEventMonitor"))
                .and_then(Value::as_object),
            "lastXSecondsOfEvents",
        ),
        monitor_type::LLM => extract_lookback_seconds(
            step.get("llmMonitor").and_then(Value::as_object),
            "lastXSecondsOfSpans",
        ),
        mt if is_metric_backed_monitor_type(mt) => {
            extract_lookback_seconds(metric_config_for_step(step, mt), "lastXSecondsOfMetrics")
        }
        _ => DEFAULT_LOOKBACK_SECONDS,
    }
}

/// Evaluates `Probe Status` monitors by counting connected, disconnected, and
/// behind probes in PostgreSQL `"Probe"` and passing the snapshot to [`PgMonitorEvaluator`].
#[derive(Debug, Clone)]
pub struct ProbeStatusMonitorEvaluator {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
}

impl ProbeStatusMonitorEvaluator {
    /// Creates a `Probe Status` monitor evaluator.
    pub fn new(pool: PgPool, evaluator: PgMonitorEvaluator) -> Self {
        Self { pool, evaluator }
    }

    /// Reads probe health counts for `monitor_id`'s project (scoped to `probeIds`
    /// configured on the step if present) and evaluates the `Probe Status` monitor.
    pub async fn evaluate_monitor(
        &self,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let row = sqlx::query(
            r#"SELECT "projectId", "monitorSteps" FROM "Monitor"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let project_id: Uuid = row.try_get("projectId")?;
        let steps: Value = row
            .try_get::<Option<Value>, _>("monitorSteps")?
            .unwrap_or(Value::Null);

        let scoped_probe_ids: Vec<Uuid> = find_step_to_judge(&steps, None)
            .and_then(|step| step.get("probeStatusMonitor"))
            .and_then(|psm| psm.get("probeIds"))
            .map(|v| string_list(Some(v)))
            .unwrap_or_default()
            .into_iter()
            .filter_map(|s| Uuid::parse_str(&s).ok())
            .collect();

        let probe_rows = if scoped_probe_ids.is_empty() {
            sqlx::query(
                r#"SELECT "connectionStatus", "checksLateSince", "devicePollsLateSince"
                   FROM "Probe"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .fetch_all(&self.pool)
            .await?
        } else {
            sqlx::query(
                r#"SELECT "connectionStatus", "checksLateSince", "devicePollsLateSince"
                   FROM "Probe"
                   WHERE "_id" = ANY($1::uuid[])
                     AND ("projectId" = $2 OR "isGlobalProbe" = true)
                     AND "deletedAt" IS NULL"#,
            )
            .bind(&scoped_probe_ids)
            .bind(project_id)
            .fetch_all(&self.pool)
            .await?
        };

        let mut connected: u64 = 0;
        let mut disconnected: u64 = 0;
        let mut behind: u64 = 0;
        for prow in probe_rows {
            let status: Option<String> = prow.try_get("connectionStatus")?;
            let checks_late: Option<DateTime<Utc>> = prow.try_get("checksLateSince")?;
            let polls_late: Option<DateTime<Utc>> = prow.try_get("devicePollsLateSince")?;
            if status
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("disconnected"))
            {
                disconnected += 1;
            } else {
                connected += 1;
            }
            if checks_late.is_some() || polls_late.is_some() {
                behind += 1;
            }
        }

        let response = json!({
            "connectedProbesCount": connected,
            "disconnectedProbesCount": disconnected,
            "probesBehindCount": behind,
            "evaluatedAt": now.to_rfc3339(),
        });
        self.evaluator
            .evaluate_probe_status(monitor_id, &response, now)
            .await
    }

    /// Evaluates up to `limit` active `Probe Status` monitors across active projects
    /// (`ProbeStatusMonitor:CheckProbeStatus`).
    pub async fn evaluate_due_monitors(
        &self,
        now: DateTime<Utc>,
        limit: i64,
    ) -> Result<usize, EvaluationError> {
        let monitor_ids: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT m."_id"
               FROM "Monitor" m
               JOIN "Project" p ON p."_id" = m."projectId"
               WHERE m."monitorType" = $1
                 AND m."deletedAt" IS NULL
                 AND m."isArchived" = false
                 AND m."disableActiveMonitoring" = false
                 AND m."disableActiveMonitoringBecauseOfManualIncident" = false
                 AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
               ORDER BY m."_id" ASC
               LIMIT $2"#,
        )
        .bind(monitor_type::PROBE_STATUS)
        .bind(limit.max(1))
        .fetch_all(&self.pool)
        .await?;

        let mut evaluated = 0usize;
        for monitor_id in monitor_ids {
            match self.evaluate_monitor(monitor_id, now).await {
                Ok(_) => evaluated += 1,
                Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
                Err(err) => {
                    tracing::warn!(
                        monitor_id = %monitor_id,
                        error = %err,
                        "ProbeStatusMonitor:CheckProbeStatus evaluation failed"
                    );
                }
            }
        }
        Ok(evaluated)
    }
}

/// Cron-triggered sweep executor for `Probe Status` monitors
/// (`ProbeStatusMonitor:CheckProbeStatus`).
#[derive(Debug, Clone)]
pub struct ProbeStatusMonitorSweepExecutor {
    evaluator: Arc<ProbeStatusMonitorEvaluator>,
}

impl ProbeStatusMonitorSweepExecutor {
    /// Creates a `ProbeStatusMonitor:CheckProbeStatus` sweep executor.
    pub fn new(evaluator: Arc<ProbeStatusMonitorEvaluator>) -> Self {
        Self { evaluator }
    }
}

#[async_trait]
impl DomainJobExecutor for ProbeStatusMonitorSweepExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = self
            .evaluator
            .evaluate_due_monitors(Utc::now(), 500)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: count as u64,
            summary: format!(
                "{PROBE_STATUS_MONITOR_CHECK_JOB}: evaluated {count} probe status monitors"
            ),
        })
    }
}

/// Registers [`ProbeStatusMonitorSweepExecutor`] on `registry` under
/// `"ProbeStatusMonitor:CheckProbeStatus"`.
pub fn register_probe_status_monitor_executor(
    registry: &mut DomainExecutorRegistry,
    evaluator: Arc<ProbeStatusMonitorEvaluator>,
) {
    registry.register_job(
        PROBE_STATUS_MONITOR_CHECK_JOB,
        Arc::new(ProbeStatusMonitorSweepExecutor::new(evaluator)),
    );
}

// ============================================================================
// ClickHouse SQL & Step Config Helpers
// ============================================================================

fn ch_quote(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('\'');
    for ch in raw.chars() {
        match ch {
            '\0' => {}
            '\\' => out.push_str("\\\\"),
            '\'' => out.push_str("\\'"),
            other => out.push(other),
        }
    }
    out.push('\'');
    out
}

fn ch_in_list(values: &[String]) -> String {
    values
        .iter()
        .map(|v| ch_quote(v))
        .collect::<Vec<_>>()
        .join(", ")
}

fn ch_ts(dt: DateTime<Utc>) -> String {
    format!(
        "toDateTime64('{}', 6, 'UTC')",
        dt.format("%Y-%m-%d %H:%M:%S%.6f")
    )
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn string_list(value: Option<&Value>) -> Vec<String> {
    match value {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|item| {
                stored_id(Some(item)).or_else(|| {
                    item.as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                })
            })
            .collect(),
        Some(other) => stored_id(Some(other)).into_iter().collect(),
        None => Vec::new(),
    }
}

fn push_attribute_clauses(clauses: &mut Vec<String>, attrs: Option<&Value>) {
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

fn parse_span_status_codes(value: Option<&Value>) -> Vec<i32> {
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

fn extract_lookback_seconds(cfg: Option<&Map<String, Value>>, primary_field: &str) -> i64 {
    let Some(cfg) = cfg else {
        return DEFAULT_LOOKBACK_SECONDS;
    };
    if let Some(secs) = cfg
        .get(primary_field)
        .or_else(|| cfg.get("lastXSeconds"))
        .and_then(Value::as_i64)
        .filter(|&s| s > 0)
    {
        return secs;
    }
    if let Some(rolling) = cfg.get("rollingTime").and_then(Value::as_str) {
        return match rolling.trim().to_ascii_lowercase().as_str() {
            "past 1 minute" => 60,
            "past 5 minutes" => 5 * 60,
            "past 15 minutes" => 15 * 60,
            "past 30 minutes" => 30 * 60,
            "past 1 hour" => 60 * 60,
            "past 3 hours" => 3 * 60 * 60,
            "past 6 hours" => 6 * 60 * 60,
            "past 12 hours" => 12 * 60 * 60,
            "past 1 day" => 24 * 60 * 60,
            _ => DEFAULT_LOOKBACK_SECONDS,
        };
    }
    DEFAULT_LOOKBACK_SECONDS
}

fn metric_config_for_step<'a>(
    step: &'a Map<String, Value>,
    mtype: &str,
) -> Option<&'a Map<String, Value>> {
    let key = match mtype {
        monitor_type::KUBERNETES => "kubernetesMonitor",
        monitor_type::DOCKER => "dockerMonitor",
        monitor_type::HOST => "hostMonitor",
        monitor_type::PODMAN => "podmanMonitor",
        monitor_type::DOCKER_SWARM => "dockerSwarmMonitor",
        monitor_type::PROXMOX => "proxmoxMonitor",
        monitor_type::OPENSTACK => "openstackMonitor",
        monitor_type::VMWARE => "vmwareMonitor",
        monitor_type::XCP_NG => "xcpngMonitor",
        monitor_type::CEPH => "cephMonitor",
        monitor_type::STORAGE_ARRAY => "storageArrayMonitor",
        monitor_type::IOT_DEVICE => "iotDeviceMonitor",
        _ => "metricMonitor",
    };
    step.get(key)
        .or_else(|| step.get("metricMonitor"))
        .and_then(Value::as_object)
}

fn json_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

fn json_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Computes the 2-decimal percentage of affected sessions/installs, capped at 100%,
/// returning `None` when `total == 0` (`ExceptionMonitorEvaluation.getShareWithExceptionsPercent`).
fn share_with_exceptions_percent(affected: u64, total: u64) -> Option<f64> {
    if total == 0 {
        return None;
    }
    let capped = affected.min(total);
    let pct = ((capped as f64 / total as f64) * 10_000.0).round() / 100.0;
    Some(pct)
}

/// Extracts `groupBy` attribute keys from a metric query config or step config.
fn extract_group_by_keys(obj: Option<&Map<String, Value>>) -> Vec<String> {
    let Some(obj) = obj else {
        return Vec::new();
    };
    let mut keys = Vec::new();
    if let Some(gb) = obj.get("groupBy") {
        match gb {
            Value::Object(map) => {
                for (k, v) in map {
                    if v == &Value::Bool(true) && !k.trim().is_empty() {
                        if let Some(attr) = k.strip_prefix("attributes.") {
                            keys.push(attr.to_string());
                        } else if k != "time" && k != "name" {
                            keys.push(k.clone());
                        }
                    }
                }
            }
            Value::Array(arr) => {
                for item in arr {
                    if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        keys.push(s.strip_prefix("attributes.").unwrap_or(s).to_string());
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(attr) = non_empty_str(obj.get("groupByAttribute")) {
        let clean = attr.strip_prefix("attributes.").unwrap_or(attr).to_string();
        if !keys.contains(&clean) {
            keys.push(clean);
        }
    }
    keys
}

/// Maps a metric query aggregation type name to its ClickHouse SQL aggregate expression.
fn ch_metric_agg_expr(agg_type: Option<&str>) -> &'static str {
    match agg_type.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("sum") => "sum(value)",
        Some("min" | "minimum" | "minimum value") => "min(value)",
        Some("max" | "maximum" | "maximum value") => "max(value)",
        Some("count") => "toFloat64(count())",
        Some("p50") => "quantile(0.5)(value)",
        Some("p90") => "quantile(0.9)(value)",
        Some("p95") => "quantile(0.95)(value)",
        Some("p99") => "quantile(0.99)(value)",
        _ => "avg(value)",
    }
}

/// Chooses a ClickHouse time bucket width in seconds for `lookback_secs` so
/// aggregated series stay compact while preserving per-minute resolution on short windows.
fn metric_bucket_seconds(lookback_secs: i64) -> i64 {
    if lookback_secs <= 300 {
        10
    } else if lookback_secs <= 3600 {
        60
    } else if lookback_secs <= 6 * 3600 {
        300
    } else {
        600
    }
}

/// Serializes one [`MetricPoint`] series into a `metricResult` JSON element.
fn series_to_metric_result_json(alias: &str, points: &[MetricPoint]) -> Value {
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

fn parse_optional_timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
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
}
