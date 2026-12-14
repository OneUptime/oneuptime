//! Scheduled telemetry & infrastructure monitor evaluator (`TelemetryMonitorEvaluator`),
//! `TelemetryMonitorEvaluation` worker job registration, plus `ServerMonitorIngestJob`,
//! `IncomingEmailIngestJob`, and `ProbeStatusMonitorEvaluator`.
//!
//! Queries ClickHouse (`LogItemV3`, `SpanItemV3`, `ExceptionItemV3`, `ProfileItemV3`,
//! `ProfileSampleItemV3`, `SecurityEventItemV1`, `MetricItemV3`) for all 19 telemetry
//! and infrastructure monitor types and feeds the resulting check payload into
//! [`PgMonitorEvaluator::evaluate_telemetry_response`].

use crate::criteria::stored_id;
use crate::criteria_types::{is_metric_backed_monitor_type, monitor_type, TELEMETRY_MONITOR_TYPES};
use crate::evaluator::{
    find_step_to_judge, refusals, Evaluation, EvaluationError, PgMonitorEvaluator,
};
use crate::incoming_jobs::settle;
use crate::ingest_jobs::{IngestError, IngestJob};
use crate::monitor_keys::{MonitorKeyColumn, MonitorKeys, PresentedKey};
use crate::schedule::resolve_next_ping_at;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::ClickHouseClient;
use ou_jobs::EnqueueJob;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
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

/// Ingest job names for Server and Incoming Email monitors on `MonitorIngest`.
pub mod extra_ingest_jobs {
    pub const SERVER_MONITOR_INGEST: &str = "server-monitor-ingest";
    pub const INCOMING_EMAIL_INGEST: &str = "incoming-email-ingest";
}

/// Default rolling lookback window when a telemetry step specifies none (5 minutes).
const DEFAULT_LOOKBACK_SECONDS: i64 = 300;
/// Maximum metric samples fetched per query config during a single evaluation.
const MAX_METRIC_SAMPLES: usize = 10_000;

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
    pub fn new(pool: PgPool, clickhouse: ClickHouseClient, evaluator: PgMonitorEvaluator) -> Self {
        Self {
            pool,
            clickhouse,
            evaluator,
        }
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

        let response = self
            .query_clickhouse_for_step(project_id, &mtype, step, now)
            .await?;

        let evaluation = self
            .evaluator
            .evaluate_telemetry_response(monitor_id, step_id.as_deref(), &response, now)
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

        let mut base_filters = vec![format!("projectId = {}", ch_quote(&project_id.to_string()))];
        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                base_filters.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            if let Some(ex_type) = non_empty_str(cfg.get("exceptionType")) {
                base_filters.push(format!(
                    "positionCaseInsensitive(ifNull(exceptionType, ''), {}) > 0",
                    ch_quote(ex_type)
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
            "SELECT count() AS exceptionCount, uniqExactIf(sessionId, sessionId != '') AS sessionCount \
             FROM ExceptionItemV3 WHERE {base_where} AND time >= {} AND time <= {}",
            ch_ts(start),
            ch_ts(now)
        );
        let current_rows = self.query_rows(&current_sql).await?;
        let current_row = current_rows.first();
        let exception_count = current_row
            .and_then(|r| json_u64(r.get("exceptionCount")))
            .unwrap_or(0);
        let session_count = current_row
            .and_then(|r| json_u64(r.get("sessionCount")))
            .unwrap_or(0);

        let prev_sql = format!(
            "SELECT count() AS cnt FROM ExceptionItemV3 WHERE {base_where} AND time >= {} AND time < {}",
            ch_ts(prev_start),
            ch_ts(start)
        );
        let prev_count = self.query_single_u64(&prev_sql, "cnt").await?;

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
        let new_count = self.query_single_u64(&new_sql, "cnt").await?;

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
            "regressedExceptionCount": 0,
            "exceptionCountIncreasePercent": increase_pct,
            "sessionCount": session_count,
            "evaluatedAt": now.to_rfc3339(),
        }))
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
        let query_configs = view_config
            .and_then(|vc| vc.get("queryConfigs"))
            .and_then(Value::as_array);

        let mut metric_results = Vec::new();
        if let Some(configs) = query_configs {
            for (idx, qc) in configs.iter().enumerate() {
                let alias = qc
                    .pointer("/metricAliasData/metricVariable")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("a{idx}"));
                let filter_data = qc
                    .pointer("/metricQueryData/filterData")
                    .and_then(Value::as_object);
                let metric_name = filter_data
                    .and_then(|f| non_empty_str(f.get("metricName")))
                    .or_else(|| qc.get("metricName").and_then(Value::as_str));
                let points = match metric_name {
                    Some(name) => {
                        self.query_metric_points(project_id, name, start, now, filter_data)
                            .await?
                    }
                    None => Vec::new(),
                };
                metric_results.push(json!({
                    "alias": alias,
                    "data": points.into_iter().map(|v| json!({ "value": v })).collect::<Vec<_>>(),
                }));
            }
        } else if let Some(metric_name) = cfg.and_then(|c| non_empty_str(c.get("metricName"))) {
            let points = self
                .query_metric_points(project_id, metric_name, start, now, cfg)
                .await?;
            metric_results.push(json!({
                "alias": "a",
                "data": points.into_iter().map(|v| json!({ "value": v })).collect::<Vec<_>>(),
            }));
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

    async fn query_metric_points(
        &self,
        project_id: Uuid,
        metric_name: &str,
        start: DateTime<Utc>,
        now: DateTime<Utc>,
        filter_data: Option<&Map<String, Value>>,
    ) -> Result<Vec<f64>, EvaluationError> {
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

        let sql = format!(
            "SELECT value FROM MetricItemV3 WHERE {} ORDER BY time ASC LIMIT {MAX_METRIC_SAMPLES}",
            clauses.join(" AND ")
        );
        let rows = self.query_rows(&sql).await?;
        let mut values = Vec::with_capacity(rows.len());
        for row in rows {
            if let Some(v) = json_f64(row.get("value")).filter(|v| v.is_finite()) {
                values.push(v);
            }
        }
        Ok(values)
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
#[derive(Debug, Clone)]
pub struct TelemetryMonitorSweepExecutor {
    evaluator: Arc<TelemetryMonitorEvaluator>,
}

impl TelemetryMonitorSweepExecutor {
    /// Creates a scheduled sweep executor for due telemetry monitors.
    pub fn new(evaluator: Arc<TelemetryMonitorEvaluator>) -> Self {
        Self { evaluator }
    }
}

#[async_trait]
impl DomainJobExecutor for TelemetryMonitorSweepExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = self
            .evaluator
            .evaluate_due_monitors(Utc::now(), 100)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        Ok(JobExecutionResult {
            records_processed: count as u64,
            summary: format!("{TELEMETRY_MONITOR_SWEEP_JOB}: evaluated {count} telemetry monitors"),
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
// Server Monitor & Incoming Email Ingest Jobs + Probe Status Evaluator
// ============================================================================

/// Processes queued Server monitor agent reports on `MonitorIngest`.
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
        if found.pause_reason.is_some() {
            return Ok(None);
        }
        let mut payload = data
            .get("serverMonitorResponse")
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
        let presented = PresentedKey {
            column: MonitorKeyColumn::ServerMonitor,
            key: secret_key,
            secrets: self.keys.secrets(),
        };
        settle(
            self.evaluator
                .evaluate_server_monitor(&payload, Some(presented), Utc::now())
                .await,
        )
    }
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
        let secret_key = data
            .get("secretKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
        let found = self
            .keys
            .find_monitor(
                MonitorKeyColumn::IncomingEmail,
                secret_key,
                monitor_type::INCOMING_EMAIL,
            )
            .await
            .map_err(|e| IngestError::Retry(e.to_string()))?
            .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
        if found.pause_reason.is_some() {
            return Ok(None);
        }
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
        let presented = PresentedKey {
            column: MonitorKeyColumn::IncomingEmail,
            key: secret_key,
            secrets: self.keys.secrets(),
        };
        settle(
            self.evaluator
                .evaluate_incoming_email(&payload, Some(presented), Utc::now())
                .await,
        )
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
