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
use crate::grouping::compute_series_fingerprint;
use crate::heartbeat_state::{HeartbeatArrivalKind, MonitorHeartbeatState};
use crate::history::ClickHouseMonitorSeriesReader;
use crate::incoming_jobs::settle;
use crate::infra_scoping::{
    aggregation_bucket_seconds, build_distribution_metric_sql, build_scalar_metric_sql, ch_in_list,
    ch_quote, ch_ts, compile_security_watchlist_clauses, convert_value_for_legend,
    count_baseline_to_json, default_metric_lookback_seconds, extract_group_by_keys,
    extract_lookback_seconds_with_default, fetch_count_anomaly_baseline,
    fetch_kubernetes_finished_pod_uids, fetch_metric_anomaly_baseline, load_absent_series_labels,
    load_native_units_for_metrics, metric_baseline_to_json, metric_config_for_step, non_empty_str,
    resolve_infra_scope, step_anomaly_window_days, string_list,
    DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS, DEFAULT_LLM_LOOKBACK_SECONDS,
    DEFAULT_LOGS_LOOKBACK_SECONDS, DEFAULT_PROFILES_LOOKBACK_SECONDS,
    DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS, DEFAULT_TRACES_LOOKBACK_SECONDS,
    MAX_LLM_LOOKBACK_SECONDS,
};
use crate::ingest_jobs::{IngestError, IngestJob};
use crate::metric_formula::{
    evaluate_metric_formula, evaluate_promql_query, promql_result_to_payload, MetricPoint,
    NamedMetricSeries,
};
use crate::monitor_keys::{MonitorKeyColumn, MonitorKeys, PresentedKey};
use crate::monitor_log::ClickHouseMonitorLogWriter;
use crate::probe_behind::ProbeBehind;
use crate::probe_store::{ACTIVE_SUBSCRIPTION_STATUSES, CONNECTED};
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
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Instant;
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
/// Page size for keyset-paginated telemetry monitor sweeps (`#14431`).
const SWEEP_PAGE_SIZE: i64 = 500;
/// Cooperative sweep deadline in seconds (below the 300s cron timeout).
const SWEEP_DEADLINE_SECS: u64 = 240;
/// Maximum distinct groups returned for grouped Logs / Traces monitors.
const MAX_TELEMETRY_GROUPS: usize = 100;
/// Maximum `groupByAttributes` keys honored on Logs / Traces monitors.
const MAX_GROUP_BY_ATTRS: usize = 10;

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
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfLogs",
            None,
            DEFAULT_LOGS_LOOKBACK_SECONDS,
        );
        let start = now - ChronoDuration::seconds(lookback);

        let mut base_clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("time >= {}", ch_ts(start)),
            format!("time < {}", ch_ts(now)),
        ];
        let mut problem_clauses = Vec::new();
        let mut group_by_attrs: Vec<String> = Vec::new();
        let mut resolved_by_attrs: Option<&Map<String, Value>> = None;

        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                base_clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            let entity_keys = string_list(cfg.get("entityKeys"));
            if !entity_keys.is_empty() {
                base_clauses.push(format!(
                    "hasAny(entityKeys, [{}])",
                    ch_in_list(&entity_keys)
                ));
            }
            let severities = string_list(cfg.get("severityTexts"));
            if !severities.is_empty() {
                problem_clauses.push(format!("severityText IN ({})", ch_in_list(&severities)));
            }
            if let Some(body_contains) = non_empty_str(cfg.get("body")) {
                problem_clauses.push(format!(
                    "positionCaseInsensitiveUTF8(ifNull(body, ''), {}) > 0",
                    ch_quote(body_contains)
                ));
            }
            push_attribute_clauses(&mut problem_clauses, cfg.get("attributes"));

            group_by_attrs = string_list(cfg.get("groupByAttributes"))
                .into_iter()
                .take(MAX_GROUP_BY_ATTRS)
                .collect();
            resolved_by_attrs = cfg
                .get("resolvedByAttributes")
                .and_then(Value::as_object)
                .filter(|m| !m.is_empty());
        }

        let mut full_problem_clauses = base_clauses.clone();
        full_problem_clauses.extend(problem_clauses.iter().cloned());

        let mut payload = if !group_by_attrs.is_empty() {
            let group_exprs: Vec<String> = group_by_attrs
                .iter()
                .enumerate()
                .map(|(i, k)| {
                    format!(
                        "substringUTF8(attributes[{}], 1, 256) AS __group_{i}",
                        ch_quote(k)
                    )
                })
                .collect();
            let group_aliases: Vec<String> = (0..group_by_attrs.len())
                .map(|i| format!("__group_{i}"))
                .collect();

            if let Some(res_attrs) = resolved_by_attrs {
                let mut res_clauses = base_clauses.clone();
                push_attribute_clauses(&mut res_clauses, Some(&Value::Object(res_attrs.clone())));

                let sql = format!(
                    "SELECT countIf(__isProblem = 1) AS groupCount, \
                            if(maxIf(time, __isProblem = 0) > maxIf(time, __isProblem = 1), 1, 0) AS isResolved, \
                            {} \
                     FROM ( \
                       SELECT time, 1 AS __isProblem, {} FROM LogItemV3 WHERE {} \
                       UNION ALL \
                       SELECT time, 0 AS __isProblem, {} FROM LogItemV3 WHERE {} \
                     ) \
                     GROUP BY {} \
                     ORDER BY isResolved ASC, groupCount DESC, {} \
                     LIMIT {MAX_TELEMETRY_GROUPS} BY isResolved",
                    group_aliases.join(", "),
                    group_exprs.join(", "),
                    full_problem_clauses.join(" AND "),
                    group_exprs.join(", "),
                    res_clauses.join(" AND "),
                    group_aliases.join(", "),
                    group_aliases.join(", "),
                );
                let rows = self.query_rows(&sql).await?;
                let mut group_breakdown = Vec::new();
                let mut resolved_groups = Vec::new();
                let mut total_count = 0u64;

                for row in rows {
                    let labels = extract_group_row_labels(&row, &group_by_attrs);
                    let fp = compute_series_fingerprint(&labels);
                    let is_res = json_u64(row.get("isResolved")).unwrap_or(0) == 1;
                    let cnt = json_u64(row.get("groupCount")).unwrap_or(0);
                    if is_res {
                        resolved_groups.push(json!({
                            "fingerprint": fp,
                            "labels": labels,
                        }));
                    } else {
                        total_count = total_count.saturating_add(cnt);
                        group_breakdown.push(json!({
                            "fingerprint": fp,
                            "labels": labels,
                            "count": cnt,
                            "logCount": cnt,
                        }));
                    }
                }
                json!({
                    "logCount": total_count,
                    "groupBreakdown": group_breakdown,
                    "resolvedGroups": resolved_groups,
                    "hasResolvedByAttributes": true,
                    "evaluatedAt": now.to_rfc3339(),
                })
            } else {
                let sql = format!(
                    "SELECT count() AS groupCount, {} \
                     FROM LogItemV3 WHERE {} \
                     GROUP BY {} \
                     ORDER BY groupCount DESC, {} \
                     LIMIT {MAX_TELEMETRY_GROUPS}",
                    group_exprs.join(", "),
                    full_problem_clauses.join(" AND "),
                    group_aliases.join(", "),
                    group_aliases.join(", "),
                );
                let rows = self.query_rows(&sql).await?;
                let mut group_breakdown = Vec::new();
                let mut total_count = 0u64;
                for row in rows {
                    let labels = extract_group_row_labels(&row, &group_by_attrs);
                    let fp = compute_series_fingerprint(&labels);
                    let cnt = json_u64(row.get("groupCount")).unwrap_or(0);
                    total_count = total_count.saturating_add(cnt);
                    group_breakdown.push(json!({
                        "fingerprint": fp,
                        "labels": labels,
                        "count": cnt,
                        "logCount": cnt,
                    }));
                }
                json!({
                    "logCount": total_count,
                    "groupBreakdown": group_breakdown,
                    "evaluatedAt": now.to_rfc3339(),
                })
            }
        } else {
            let sql = format!(
                "SELECT count() AS cnt FROM LogItemV3 WHERE {}",
                full_problem_clauses.join(" AND ")
            );
            let count = self.query_single_u64(&sql, "cnt").await?;
            json!({
                "logCount": count,
                "evaluatedAt": now.to_rfc3339(),
            })
        };

        if let Some(days) = step_anomaly_window_days(step) {
            if let Some(baseline) = fetch_count_anomaly_baseline(
                &self.clickhouse,
                "LogItemV3",
                "time",
                &full_problem_clauses,
                lookback,
                days,
                now,
            )
            .await
            {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert(
                        "countBaseline".to_string(),
                        count_baseline_to_json(&baseline),
                    );
                }
            }
        }

        Ok(payload)
    }

    async fn query_traces(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("traceMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfSpans",
            None,
            DEFAULT_TRACES_LOOKBACK_SECONDS,
        );
        let start = now - ChronoDuration::seconds(lookback);

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime < {}", ch_ts(now)),
        ];
        let mut group_by_attrs: Vec<String> = Vec::new();

        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            let entity_keys = string_list(cfg.get("entityKeys"));
            if !entity_keys.is_empty() {
                clauses.push(format!(
                    "hasAny(entityKeys, [{}])",
                    ch_in_list(&entity_keys)
                ));
            }
            if let Some(span_name) = non_empty_str(cfg.get("spanName")) {
                clauses.push(format!(
                    "positionCaseInsensitiveUTF8(ifNull(name, ''), {}) > 0",
                    ch_quote(span_name)
                ));
            }
            let statuses = parse_span_status_codes(cfg.get("spanStatuses"));
            if !statuses.is_empty() {
                let list: Vec<String> = statuses.iter().map(i32::to_string).collect();
                clauses.push(format!("statusCode IN ({})", list.join(", ")));
            }
            if let Some(min_ms) = cfg
                .get("minimumDurationInMs")
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str()?.trim().parse::<f64>().ok())
                })
                .filter(|&ms| ms.is_finite() && ms > 0.0)
            {
                let min_ns = (min_ms * 1_000_000.0).round() as u64;
                clauses.push(format!("durationUnixNano >= {min_ns}"));
            }
            push_attribute_clauses(&mut clauses, cfg.get("attributes"));

            group_by_attrs = string_list(cfg.get("groupByAttributes"))
                .into_iter()
                .take(MAX_GROUP_BY_ATTRS)
                .collect();
        }

        let mut payload = if !group_by_attrs.is_empty() {
            let group_exprs: Vec<String> = group_by_attrs
                .iter()
                .enumerate()
                .map(|(i, k)| {
                    format!(
                        "substringUTF8(attributes[{}], 1, 256) AS __group_{i}",
                        ch_quote(k)
                    )
                })
                .collect();
            let group_aliases: Vec<String> = (0..group_by_attrs.len())
                .map(|i| format!("__group_{i}"))
                .collect();

            let sql = format!(
                "SELECT count() AS groupCount, \
                        argMax(attributes['resource.device.name'], startTime) AS __ctx_dev_name, \
                        argMax(attributes['resource.device.model.name'], startTime) AS __ctx_dev_model, \
                        {} \
                 FROM SpanItemV3 WHERE {} \
                 GROUP BY {} \
                 ORDER BY groupCount DESC, {} \
                 LIMIT {MAX_TELEMETRY_GROUPS}",
                group_exprs.join(", "),
                clauses.join(" AND "),
                group_aliases.join(", "),
                group_aliases.join(", "),
            );
            let rows = self.query_rows(&sql).await?;
            let mut group_breakdown = Vec::new();
            let mut seen_fps: HashSet<String> = HashSet::new();
            let mut total_count = 0u64;

            for row in rows {
                let labels = extract_group_row_labels(&row, &group_by_attrs);
                let fp = compute_series_fingerprint(&labels);
                let cnt = json_u64(row.get("groupCount")).unwrap_or(0);
                total_count = total_count.saturating_add(cnt);
                seen_fps.insert(fp.clone());

                let mut ctx = Map::new();
                if let Some(dn) = non_empty_str(row.get("__ctx_dev_name")) {
                    ctx.insert("device.name".to_string(), Value::String(dn.to_string()));
                }
                if let Some(dm) = non_empty_str(row.get("__ctx_dev_model")) {
                    ctx.insert(
                        "device.model.name".to_string(),
                        Value::String(dm.to_string()),
                    );
                }
                let mut entry = json!({
                    "fingerprint": fp,
                    "labels": labels,
                    "count": cnt,
                    "spanCount": cnt,
                });
                if !ctx.is_empty() {
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert("context".to_string(), Value::Object(ctx));
                    }
                }
                group_breakdown.push(entry);
            }

            // Quiet-group absence (`TraceGroupAbsence.ts`): when grouped and any criteria
            // can match 0, inject expected groups seen in the prior 7 days with count = 0.
            let mut is_quiet_window = false;
            if step_criteria_can_match_zero(step) {
                let history_start = start - ChronoDuration::days(7);
                let mut hist_clauses = clauses.clone();
                hist_clauses
                    .retain(|c| !c.starts_with("startTime >=") && !c.starts_with("startTime < "));
                hist_clauses.push(format!("startTime >= {}", ch_ts(history_start)));
                hist_clauses.push(format!("startTime < {}", ch_ts(start)));
                let non_empty_having: Vec<String> =
                    group_aliases.iter().map(|a| format!("{a} != ''")).collect();
                let hist_sql = format!(
                    "SELECT {}, \
                            argMax(attributes['resource.device.name'], startTime) AS __ctx_dev_name, \
                            argMax(attributes['resource.device.model.name'], startTime) AS __ctx_dev_model \
                     FROM SpanItemV3 WHERE {} \
                     GROUP BY {} \
                     HAVING ({}) \
                     ORDER BY max(startTime) DESC \
                     LIMIT 1000",
                    group_exprs.join(", "),
                    hist_clauses.join(" AND "),
                    group_aliases.join(", "),
                    non_empty_having.join(" OR "),
                );
                if let Ok(hist_rows) = self.query_rows(&hist_sql).await {
                    for hrow in hist_rows {
                        if group_breakdown.len() >= MAX_TELEMETRY_GROUPS {
                            break;
                        }
                        let labels = extract_group_row_labels(&hrow, &group_by_attrs);
                        let fp = compute_series_fingerprint(&labels);
                        if !seen_fps.insert(fp.clone()) {
                            continue;
                        }
                        let mut ctx = Map::new();
                        if let Some(dn) = non_empty_str(hrow.get("__ctx_dev_name")) {
                            ctx.insert("device.name".to_string(), Value::String(dn.to_string()));
                        }
                        if let Some(dm) = non_empty_str(hrow.get("__ctx_dev_model")) {
                            ctx.insert(
                                "device.model.name".to_string(),
                                Value::String(dm.to_string()),
                            );
                        }
                        let mut entry = json!({
                            "fingerprint": fp,
                            "labels": labels,
                            "count": 0,
                            "spanCount": 0,
                            "isQuiet": true,
                        });
                        if !ctx.is_empty() {
                            if let Some(obj) = entry.as_object_mut() {
                                obj.insert("context".to_string(), Value::Object(ctx));
                            }
                        }
                        group_breakdown.push(entry);
                    }
                    if total_count == 0 && !group_breakdown.is_empty() {
                        is_quiet_window = true;
                    }
                }
            }

            json!({
                "spanCount": total_count,
                "groupBreakdown": group_breakdown,
                "isQuietWindow": is_quiet_window,
                "evaluatedAt": now.to_rfc3339(),
            })
        } else {
            let sql = format!(
                "SELECT count() AS cnt FROM SpanItemV3 WHERE {}",
                clauses.join(" AND ")
            );
            let count = self.query_single_u64(&sql, "cnt").await?;
            json!({
                "spanCount": count,
                "evaluatedAt": now.to_rfc3339(),
            })
        };

        if let Some(days) = step_anomaly_window_days(step) {
            if let Some(baseline) = fetch_count_anomaly_baseline(
                &self.clickhouse,
                "SpanItemV3",
                "startTime",
                &clauses,
                lookback,
                days,
                now,
            )
            .await
            {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert(
                        "countBaseline".to_string(),
                        count_baseline_to_json(&baseline),
                    );
                }
            }
        }

        Ok(payload)
    }

    async fn query_exceptions(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let cfg = step.get("exceptionMonitor").and_then(Value::as_object);
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfExceptions",
            None,
            DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS,
        );
        let start = now - ChronoDuration::seconds(lookback);
        let prev_24h_start = start - ChronoDuration::seconds(86_400);
        let baseline_start = start - ChronoDuration::days(30);

        let service_ids = cfg
            .map(|c| string_list(c.get("telemetryServiceIds")))
            .unwrap_or_default();
        let entity_keys = cfg
            .map(|c| string_list(c.get("entityKeys")))
            .unwrap_or_default();

        // Check `exceptionTypes \ excludedExceptionTypes` short-circuit (`#14431` Finding 3).
        let ex_types = cfg
            .map(|c| string_list(c.get("exceptionTypes")))
            .unwrap_or_default();
        let excluded_types = cfg
            .map(|c| string_list(c.get("excludedExceptionTypes")))
            .unwrap_or_default();
        let excluded_set: HashSet<String> = excluded_types.iter().cloned().collect();
        let kept_types: Vec<String> = ex_types
            .iter()
            .filter(|t| !excluded_set.contains(*t))
            .cloned()
            .collect();
        if !ex_types.is_empty() && kept_types.is_empty() {
            return Ok(json!({
                "exceptionCount": 0,
                "newExceptionCount": 0,
                "regressedExceptionCount": 0,
                "exceptionCountIncreasePercent": 0.0,
                "exceptionCountBaseline": 0.0,
                "sessionCount": 0,
                "sessionsWithExceptionsCount": 0,
                "sessionsWithExceptionsPercent": Value::Null,
                "installCount": 0,
                "installsWithExceptionsCount": 0,
                "installsWithExceptionsPercent": Value::Null,
                "evaluatedAt": now.to_rfc3339(),
            }));
        }

        let mut base_filters = vec![format!("projectId = {}", ch_quote(&project_id.to_string()))];
        let mut fallback_base_filters = base_filters.clone();

        if let Some(cfg) = cfg {
            if !service_ids.is_empty() {
                let c = format!("primaryEntityId IN ({})", ch_in_list(&service_ids));
                base_filters.push(c.clone());
                fallback_base_filters.push(c);
            }
            if !entity_keys.is_empty() {
                base_filters.push(format!(
                    "hasAny(entityKeys, [{}])",
                    ch_in_list(&entity_keys)
                ));
            }
            let environments = string_list(cfg.get("environments"));
            if !environments.is_empty() {
                base_filters.push(format!("environment IN ({})", ch_in_list(&environments)));
            }
            if cfg.get("unhandledOnly").and_then(Value::as_bool) == Some(true)
                || cfg
                    .get("handling")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.eq_ignore_ascii_case("unhandled"))
            {
                base_filters.push("escaped = true".to_string());
            }
            if !kept_types.is_empty() {
                let c = format!("exceptionType IN ({})", ch_in_list(&kept_types));
                base_filters.push(c.clone());
                fallback_base_filters.push(c);
            } else if let Some(ex_type) = non_empty_str(cfg.get("exceptionType")) {
                let c = format!(
                    "positionCaseInsensitiveUTF8(ifNull(exceptionType, ''), {}) > 0",
                    ch_quote(ex_type)
                );
                base_filters.push(c.clone());
                fallback_base_filters.push(c);
            } else if !excluded_types.is_empty() {
                let c = format!(
                    "(isNull(exceptionType) OR exceptionType NOT IN ({}))",
                    ch_in_list(&excluded_types)
                );
                base_filters.push(c.clone());
                fallback_base_filters.push(c);
            }
            if let Some(msg) = non_empty_str(cfg.get("message")) {
                let c = format!(
                    "positionCaseInsensitiveUTF8(ifNull(message, ''), {}) > 0",
                    ch_quote(msg)
                );
                base_filters.push(c.clone());
                fallback_base_filters.push(c);
            }
            push_attribute_clauses(&mut base_filters, cfg.get("attributes"));
            push_attribute_clauses(&mut fallback_base_filters, cfg.get("attributes"));
        }

        // Load excluded resolved/archived fingerprints from PG `"TelemetryException"`
        // (`ExceptionMonitorExclusion.ts`: default excludes both resolved and archived).
        let include_resolved = cfg
            .and_then(|c| c.get("includeResolved"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let include_archived = cfg
            .and_then(|c| c.get("includeArchived"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let excluded_fps = if !include_resolved || !include_archived {
            self.load_excluded_exception_fingerprints(
                project_id,
                !include_resolved,
                !include_archived,
            )
            .await
        } else {
            HashSet::new()
        };

        let base_where = base_filters.join(" AND ");
        let fallback_where = fallback_base_filters.join(" AND ");

        // Current window exception count (with excluded fingerprint subtraction via GROUP BY).
        let (
            exception_count,
            sessions_with_exceptions_raw,
            installs_with_exceptions_raw,
            active_where,
        ) = self
            .query_exception_window_counts(&base_where, &fallback_where, start, now, &excluded_fps)
            .await?;

        // Total sessions & installs over the same window from SpanItemV3.
        let mut span_clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime < {}", ch_ts(now)),
        ];
        if !service_ids.is_empty() {
            span_clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
        }
        if !entity_keys.is_empty() {
            span_clauses.push(format!(
                "hasAny(entityKeys, [{}])",
                ch_in_list(&entity_keys)
            ));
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

        // 24-hour scaled Increase % (`ExceptionMonitorEvaluation.ts`):
        // Compare against [start - 86400s, start) scaled to the monitor's window.
        let prev_24h_count = self
            .query_exception_total_excluding(&active_where, prev_24h_start, start, &excluded_fps)
            .await?;
        let usual = (prev_24h_count as f64) * (lookback as f64) / 86_400.0;
        let baseline_rounded = (usual * 100.0).round() / 100.0;
        let denom = usual.max(1.0);
        let increase_pct: f64 = if (exception_count as f64) <= denom {
            0.0
        } else {
            (((exception_count as f64) - denom) / denom * 100.0).round()
        };

        // Read new & regressed exception group counts from PG `"TelemetryException"` when
        // populated, falling back to filtered CH `ExceptionItemV3` fingerprint diff otherwise.
        let entity_key_fps = if !entity_keys.is_empty() {
            Some(
                self.query_window_exception_fingerprints(&active_where, start, now)
                    .await
                    .unwrap_or_default(),
            )
        } else {
            None
        };
        let (pg_has_groups, pg_new_count, regressed_count) = self
            .query_pg_exception_groups(project_id, cfg, entity_key_fps.as_deref(), start, now)
            .await?;

        let new_count = if pg_has_groups {
            pg_new_count
        } else {
            let new_sql = format!(
                "SELECT DISTINCT fingerprint AS fp FROM ExceptionItemV3 \
                 WHERE {active_where} AND time >= {} AND time < {} \
                   AND fingerprint != '' \
                   AND fingerprint NOT IN ( \
                     SELECT DISTINCT fingerprint FROM ExceptionItemV3 \
                     WHERE {active_where} AND time >= {} AND time < {} \
                   ) \
                 LIMIT 10000",
                ch_ts(start),
                ch_ts(now),
                ch_ts(baseline_start),
                ch_ts(start)
            );
            let rows = self.query_rows(&new_sql).await.unwrap_or_default();
            rows.iter()
                .filter_map(|r| r.get("fp").and_then(Value::as_str))
                .filter(|fp| !excluded_fps.contains(*fp))
                .count() as u64
        };

        let mut payload = json!({
            "exceptionCount": exception_count,
            "newExceptionCount": new_count,
            "regressedExceptionCount": regressed_count,
            "exceptionCountIncreasePercent": increase_pct,
            "exceptionCountBaseline": baseline_rounded,
            "sessionCount": total_sessions,
            "sessionsWithExceptionsCount": sessions_with_exceptions_count,
            "sessionsWithExceptionsPercent": sessions_with_exceptions_percent,
            "installCount": total_installs,
            "installsWithExceptionsCount": installs_with_exceptions_count,
            "installsWithExceptionsPercent": installs_with_exceptions_percent,
            "evaluatedAt": now.to_rfc3339(),
        });

        if let Some(days) = step_anomaly_window_days(step) {
            if let Some(baseline) = fetch_count_anomaly_baseline(
                &self.clickhouse,
                "ExceptionItemV3",
                "time",
                &[active_where],
                lookback,
                days,
                now,
            )
            .await
            {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert(
                        "countBaseline".to_string(),
                        count_baseline_to_json(&baseline),
                    );
                }
            }
        }

        Ok(payload)
    }

    async fn load_excluded_exception_fingerprints(
        &self,
        project_id: Uuid,
        exclude_resolved: bool,
        exclude_archived: bool,
    ) -> HashSet<String> {
        if !exclude_resolved && !exclude_archived {
            return HashSet::new();
        }
        let cond = match (exclude_resolved, exclude_archived) {
            (true, true) => {
                r#"(COALESCE(e."isResolved", false) = true OR COALESCE(e."isArchived", false) = true)"#
            }
            (true, false) => r#"COALESCE(e."isResolved", false) = true"#,
            (false, true) => r#"COALESCE(e."isArchived", false) = true"#,
            (false, false) => return HashSet::new(),
        };
        // Include both primary fingerprints and merged child fingerprints whose parent is resolved/archived.
        let sql = format!(
            r#"SELECT e."fingerprint"
               FROM "TelemetryException" e
               WHERE e."projectId" = $1
                 AND e."deletedAt" IS NULL
                 AND e."fingerprint" IS NOT NULL
                 AND (
                     {cond}
                     OR EXISTS (
                         SELECT 1 FROM "TelemetryException" p
                         WHERE p."_id" = e."mergedIntoTelemetryExceptionId"
                           AND p."deletedAt" IS NULL
                           AND ({parent_cond})
                     )
                 )"#,
            parent_cond = cond.replace("e.", "p."),
        );
        sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default()
            .into_iter()
            .filter(|s| !s.trim().is_empty())
            .collect()
    }

    async fn query_exception_window_counts(
        &self,
        base_where: &str,
        fallback_where: &str,
        start: DateTime<Utc>,
        now: DateTime<Utc>,
        excluded_fps: &HashSet<String>,
    ) -> Result<(u64, u64, u64, String), EvaluationError> {
        let mut active_where = base_where.to_string();
        if excluded_fps.is_empty() {
            let current_sql = format!(
                "SELECT count() AS exceptionCount, \
                        uniqExactIf(sessionId, sessionId != '') AS sessionsWithExceptions, \
                        uniqExactIf({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS installsWithExceptions \
                 FROM ExceptionItemV3 WHERE {active_where} AND time >= {} AND time < {}",
                ch_ts(start),
                ch_ts(now)
            );
            let rows = match self.query_rows(&current_sql).await {
                Ok(r) => r,
                Err(err) if is_unknown_column_error(&err) && base_where != fallback_where => {
                    active_where = fallback_where.to_string();
                    let fb_sql = format!(
                        "SELECT count() AS exceptionCount, \
                                uniqExactIf(sessionId, sessionId != '') AS sessionsWithExceptions, \
                                uniqExactIf({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS installsWithExceptions \
                         FROM ExceptionItemV3 WHERE {active_where} AND time >= {} AND time < {}",
                        ch_ts(start),
                        ch_ts(now)
                    );
                    self.query_rows(&fb_sql).await?
                }
                Err(err) => return Err(err),
            };
            let row = rows.first();
            return Ok((
                row.and_then(|r| json_u64(r.get("exceptionCount")))
                    .unwrap_or(0),
                row.and_then(|r| json_u64(r.get("sessionsWithExceptions")))
                    .unwrap_or(0),
                row.and_then(|r| json_u64(r.get("installsWithExceptions")))
                    .unwrap_or(0),
                active_where,
            ));
        }

        // App-side subtraction via GROUP BY fingerprint (`ExceptionMonitorExclusion.ts`).
        let grouped_sql = format!(
            "SELECT fingerprint AS fp, \
                    count() AS cnt, \
                    groupUniqArrayIf(10000)(sessionId, sessionId != '') AS sess, \
                    groupUniqArrayIf(10000)({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS inst \
             FROM ExceptionItemV3 \
             WHERE {active_where} AND time >= {} AND time < {} \
             GROUP BY fingerprint LIMIT 50000",
            ch_ts(start),
            ch_ts(now)
        );
        let rows = match self.query_rows(&grouped_sql).await {
            Ok(r) => r,
            Err(err) if is_unknown_column_error(&err) && base_where != fallback_where => {
                active_where = fallback_where.to_string();
                let fb_sql = format!(
                    "SELECT fingerprint AS fp, \
                            count() AS cnt, \
                            groupUniqArrayIf(10000)(sessionId, sessionId != '') AS sess, \
                            groupUniqArrayIf(10000)({STORED_APP_INSTALL_SQL}, {STORED_APP_INSTALL_SQL} != '') AS inst \
                     FROM ExceptionItemV3 \
                     WHERE {active_where} AND time >= {} AND time < {} \
                     GROUP BY fingerprint LIMIT 50000",
                    ch_ts(start),
                    ch_ts(now)
                );
                self.query_rows(&fb_sql).await?
            }
            Err(err) => return Err(err),
        };
        let mut total = 0u64;
        let mut sessions: HashSet<String> = HashSet::new();
        let mut installs: HashSet<String> = HashSet::new();
        for row in rows {
            let fp = row.get("fp").and_then(Value::as_str).unwrap_or("");
            if !fp.is_empty() && excluded_fps.contains(fp) {
                continue;
            }
            total = total.saturating_add(json_u64(row.get("cnt")).unwrap_or(0));
            if let Some(arr) = row.get("sess").and_then(Value::as_array) {
                for s in arr.iter().filter_map(Value::as_str) {
                    if !s.is_empty() {
                        sessions.insert(s.to_string());
                    }
                }
            }
            if let Some(arr) = row.get("inst").and_then(Value::as_array) {
                for i in arr.iter().filter_map(Value::as_str) {
                    if !i.is_empty() {
                        installs.insert(i.to_string());
                    }
                }
            }
        }
        Ok((
            total,
            sessions.len() as u64,
            installs.len() as u64,
            active_where,
        ))
    }

    async fn query_exception_total_excluding(
        &self,
        active_where: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
        excluded_fps: &HashSet<String>,
    ) -> Result<u64, EvaluationError> {
        if excluded_fps.is_empty() {
            let sql = format!(
                "SELECT count() AS cnt FROM ExceptionItemV3 WHERE {active_where} AND time >= {} AND time < {}",
                ch_ts(start),
                ch_ts(end)
            );
            return self.query_single_u64(&sql, "cnt").await;
        }
        let sql = format!(
            "SELECT fingerprint AS fp, count() AS cnt FROM ExceptionItemV3 \
             WHERE {active_where} AND time >= {} AND time < {} \
             GROUP BY fingerprint LIMIT 50000",
            ch_ts(start),
            ch_ts(end)
        );
        let rows = self.query_rows(&sql).await?;
        let mut total = 0u64;
        for row in rows {
            let fp = row.get("fp").and_then(Value::as_str).unwrap_or("");
            if !fp.is_empty() && excluded_fps.contains(fp) {
                continue;
            }
            total = total.saturating_add(json_u64(row.get("cnt")).unwrap_or(0));
        }
        Ok(total)
    }

    async fn query_window_exception_fingerprints(
        &self,
        active_where: &str,
        start: DateTime<Utc>,
        end: DateTime<Utc>,
    ) -> Result<Vec<String>, EvaluationError> {
        let sql = format!(
            "SELECT DISTINCT fingerprint AS fp FROM ExceptionItemV3 \
             WHERE {active_where} AND time >= {} AND time < {} AND fingerprint != '' \
             LIMIT 5000",
            ch_ts(start),
            ch_ts(end)
        );
        let rows = self.query_rows(&sql).await?;
        Ok(rows
            .into_iter()
            .filter_map(|r| r.get("fp").and_then(Value::as_str).map(ToString::to_string))
            .collect())
    }

    async fn query_pg_exception_groups(
        &self,
        project_id: Uuid,
        cfg: Option<&Map<String, Value>>,
        allowed_fingerprints: Option<&[String]>,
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
        if let Some(fps) = allowed_fingerprints {
            if fps.is_empty() {
                return Ok((true, 0, 0));
            }
        }

        let new_count = self
            .count_pg_exception_groups(
                project_id,
                cfg,
                allowed_fingerprints,
                "firstSeenAt",
                start,
                now,
                false,
            )
            .await?;
        let regressed_count = self
            .count_pg_exception_groups(
                project_id,
                cfg,
                allowed_fingerprints,
                "regressedAt",
                start,
                now,
                true,
            )
            .await?;
        Ok((true, new_count, regressed_count))
    }

    #[allow(clippy::too_many_arguments)]
    async fn count_pg_exception_groups(
        &self,
        project_id: Uuid,
        cfg: Option<&Map<String, Value>>,
        allowed_fingerprints: Option<&[String]>,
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
        qb.push(r#"" < "#);
        qb.push_bind(now);

        if let Some(fps) = allowed_fingerprints {
            qb.push(r#" AND "fingerprint" = ANY("#);
            qb.push_bind(fps.to_vec());
            qb.push(")");
        }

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
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfProfiles",
            None,
            DEFAULT_PROFILES_LOOKBACK_SECONDS,
        );
        let start = now - ChronoDuration::seconds(lookback);

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime < {}", ch_ts(now)),
        ];
        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            let entity_keys = string_list(cfg.get("entityKeys"));
            if !entity_keys.is_empty() {
                clauses.push(format!(
                    "hasAny(entityKeys, [{}])",
                    ch_in_list(&entity_keys)
                ));
            }
            if let Some(pt_search) = non_empty_str(cfg.get("profileType")) {
                clauses.push(format!(
                    "positionCaseInsensitiveUTF8(ifNull(profileType, ''), {}) > 0",
                    ch_quote(pt_search)
                ));
            } else {
                let profile_types = string_list(cfg.get("profileTypes"));
                if !profile_types.is_empty() {
                    clauses.push(format!("profileType IN ({})", ch_in_list(&profile_types)));
                }
            }
            push_attribute_clauses(&mut clauses, cfg.get("attributes"));
        }

        let profile_where = clauses.join(" AND ");
        let sql = format!("SELECT count() AS cnt FROM ProfileItemV3 WHERE {profile_where}");
        let count = self.query_single_u64(&sql, "cnt").await?;

        let mut payload = json!({
            "profileCount": count,
            "evaluatedAt": now.to_rfc3339(),
        });

        if let Some(func_name) = cfg.and_then(|c| non_empty_str(c.get("functionName"))) {
            // Scope `ProfileSampleItemV3` to matching `ProfileItemV3.profileId`s so
            // `telemetryServiceIds`, `entityKeys`, `profileTypes`/`profileType`, and `attributes`
            // all filter the function share (`ProfileMonitorShare.ts`, `#14431` Finding 3).
            let sample_start = start - ChronoDuration::minutes(5);
            let sample_end = now + ChronoDuration::minutes(5);
            let sample_sql = format!(
                "SELECT toFloat64(sum(value)) AS totalVal, \
                        toFloat64(sumIf(value, arrayExists(f -> positionCaseInsensitiveUTF8(f, {}) > 0, stacktrace))) AS matchedVal, \
                        count() AS sampleCnt \
                 FROM ProfileSampleItemV3 \
                 WHERE projectId = {} AND time >= {} AND time <= {} \
                   AND profileId GLOBAL IN (SELECT profileId FROM ProfileItemV3 WHERE {profile_where})",
                ch_quote(func_name),
                ch_quote(&project_id.to_string()),
                ch_ts(sample_start),
                ch_ts(sample_end),
            );
            if let Ok(rows) = self.query_rows(&sample_sql).await {
                if let Some(r) = rows.first() {
                    let total = json_f64(r.get("totalVal")).unwrap_or(0.0);
                    let matched = json_f64(r.get("matchedVal")).unwrap_or(0.0);
                    let samples = json_u64(r.get("sampleCnt")).unwrap_or(0);
                    let share = if total > 0.0 {
                        ((matched / total) * 10_000.0).round() / 100.0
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
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfEvents",
            None,
            DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS,
        );
        let start = now - ChronoDuration::seconds(lookback);

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("time >= {}", ch_ts(start)),
            format!("time < {}", ch_ts(now)),
        ];
        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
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
            // Dashboard saves `messageContains`; fall back to legacy `message`.
            if let Some(msg) = non_empty_str(cfg.get("messageContains"))
                .or_else(|| non_empty_str(cfg.get("message")))
            {
                clauses.push(format!(
                    "positionCaseInsensitiveUTF8(ifNull(message, ''), {}) > 0",
                    ch_quote(msg)
                ));
            }
            push_attribute_clauses(&mut clauses, cfg.get("attributes"));

            let wl_clauses = compile_security_watchlist_clauses(
                &self.pool,
                project_id,
                cfg.get("watchlistFilters"),
            )
            .await;
            clauses.extend(wl_clauses);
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
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfCalls",
            Some("lastXSecondsOfSpans"),
            DEFAULT_LLM_LOOKBACK_SECONDS,
        )
        .min(MAX_LLM_LOOKBACK_SECONDS);
        let start = now - ChronoDuration::seconds(lookback);

        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("startTime >= {}", ch_ts(start)),
            format!("startTime < {}", ch_ts(now)),
            "(isLlmSpan = 1 OR has(attributeKeys, 'gen_ai.system') OR has(attributeKeys, 'gen_ai.request.model'))".to_string(),
        ];

        let mut bad_predicates: Vec<String> = Vec::new();
        let mut has_explicit_bad_rules = false;

        if let Some(cfg) = cfg {
            let service_ids = string_list(cfg.get("telemetryServiceIds"));
            if !service_ids.is_empty() {
                clauses.push(format!("primaryEntityId IN ({})", ch_in_list(&service_ids)));
            }
            if let Some(model) = non_empty_str(cfg.get("model")) {
                clauses.push(format!(
                    "(ifNull(llmRequestModel, '') = {} OR ifNull(llmResponseModel, '') = {})",
                    ch_quote(model),
                    ch_quote(model)
                ));
            } else {
                let models =
                    string_list(cfg.get("llmModels").or_else(|| cfg.get("llmRequestModel")));
                if !models.is_empty() {
                    clauses.push(format!(
                        "ifNull(llmRequestModel, '') IN ({})",
                        ch_in_list(&models)
                    ));
                }
            }
            let systems = string_list(cfg.get("llmSystems").or_else(|| cfg.get("llmSystem")));
            if !systems.is_empty() {
                clauses.push(format!(
                    "ifNull(llmSystem, '') IN ({})",
                    ch_in_list(&systems)
                ));
            }

            if cfg.get("issues").is_some() || cfg.get("slowAnswerSeconds").is_some() {
                has_explicit_bad_rules = true;
                let issues = string_list(cfg.get("issues"));
                for issue in issues {
                    match issue.to_ascii_lowercase().as_str() {
                        "failed" => {
                            bad_predicates
                                .push("(statusCode = 2 OR has(llmIssues, 'failed'))".to_string());
                        }
                        "refused" => bad_predicates.push("has(llmIssues, 'refused')".to_string()),
                        "cut_off" => bad_predicates.push("has(llmIssues, 'cut_off')".to_string()),
                        "empty" => bad_predicates.push("has(llmIssues, 'empty')".to_string()),
                        "flagged" => bad_predicates.push("has(llmIssues, 'flagged')".to_string()),
                        other if !other.is_empty() => {
                            bad_predicates.push(format!("has(llmIssues, {})", ch_quote(other)));
                        }
                        _ => {}
                    }
                }
                if let Some(slow_secs) = cfg
                    .get("slowAnswerSeconds")
                    .and_then(|v| {
                        v.as_f64()
                            .or_else(|| v.as_str()?.trim().parse::<f64>().ok())
                    })
                    .filter(|&s| s.is_finite() && s > 0.0)
                {
                    let slow_ns = (slow_secs * 1000.0).round() as u64 * 1_000_000;
                    bad_predicates.push(format!("durationUnixNano > {slow_ns}"));
                }
            }
        }

        let bad_expr = if has_explicit_bad_rules {
            if bad_predicates.is_empty() {
                "0 = 1".to_string()
            } else {
                format!("({})", bad_predicates.join(" OR "))
            }
        } else {
            "(length(llmIssues) > 0 OR statusCode = 2 OR hasException = true)".to_string()
        };

        let answer_cond =
            "(llmCallKind IN ('answer', 'chat') OR (llmCallKind = '' AND ifNull(llmRequestModel, '') != ''))";
        let sql = format!(
            "SELECT countIf({answer_cond}) AS totalCnt, \
                    countIf({answer_cond} AND {bad_expr}) AS badCnt \
             FROM SpanItemV3 WHERE {}",
            clauses.join(" AND ")
        );

        let rows = match self.query_rows(&sql).await {
            Ok(r) => r,
            Err(err) if is_unknown_column_error(&err) => {
                // Minimal test SpanItemV3 without `llmCallKind`/`llmResponseModel`.
                let fb_clauses: Vec<String> = clauses
                    .iter()
                    .map(|c| {
                        if c.contains("llmResponseModel") {
                            let model = cfg
                                .and_then(|m| non_empty_str(m.get("model")))
                                .unwrap_or("");
                            format!("ifNull(llmRequestModel, '') = {}", ch_quote(model))
                        } else {
                            c.clone()
                        }
                    })
                    .collect();
                let fb_sql = format!(
                    "SELECT count() AS totalCnt, countIf({bad_expr}) AS badCnt \
                     FROM SpanItemV3 WHERE {}",
                    fb_clauses.join(" AND ")
                );
                self.query_rows(&fb_sql).await?
            }
            Err(err) => return Err(err),
        };

        let row = rows.first();
        let total = row.and_then(|r| json_u64(r.get("totalCnt"))).unwrap_or(0);
        let bad = row
            .and_then(|r| json_u64(r.get("badCnt")))
            .unwrap_or(0)
            .min(total);
        let bad_pct = if total > 0 {
            ((bad as f64 / total as f64) * 10_000.0).round() / 100.0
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
        let lookback = extract_lookback_seconds_with_default(
            cfg,
            "lastXSecondsOfMetrics",
            None,
            default_metric_lookback_seconds(mtype),
        );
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
            let mut payload = promql_result_to_payload(&result, promql, now);
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    "startAndEndDate".to_string(),
                    json!({
                        "startValue": start.to_rfc3339(),
                        "endValue": now.to_rfc3339(),
                    }),
                );
            }
            return Ok(payload);
        }

        let aggregates_whole_window = cfg
            .and_then(|c| c.get("aggregatesWholeWindow"))
            .and_then(Value::as_bool)
            .or_else(|| {
                view_config
                    .and_then(|vc| vc.get("aggregatesWholeWindow"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);
        let judge_latest_reading = cfg
            .and_then(|c| c.get("judgeLatestReading"))
            .and_then(Value::as_bool)
            .or_else(|| {
                view_config
                    .and_then(|vc| vc.get("judgeLatestReading"))
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);
        let bucket_secs = if aggregates_whole_window {
            None
        } else {
            Some(aggregation_bucket_seconds(lookback))
        };

        let query_configs = view_config
            .and_then(|vc| vc.get("queryConfigs"))
            .and_then(Value::as_array);

        // Preload native units from PG `"MetricType"` for all queried metric names.
        let mut all_metric_names: Vec<String> = Vec::new();
        if let Some(configs) = query_configs {
            for qc in configs {
                let name = qc
                    .pointer("/metricQueryData/filterData/metricName")
                    .and_then(Value::as_str)
                    .or_else(|| qc.get("metricName").and_then(Value::as_str));
                if let Some(n) = name.map(str::trim).filter(|s| !s.is_empty()) {
                    if !all_metric_names.iter().any(|x| x == n) {
                        all_metric_names.push(n.to_string());
                    }
                }
            }
        } else if let Some(n) = cfg.and_then(|c| non_empty_str(c.get("metricName"))) {
            all_metric_names.push(n.to_string());
        }
        let native_units =
            load_native_units_for_metrics(&self.pool, project_id, &all_metric_names).await;

        let anomaly_days = step_anomaly_window_days(step);
        let mut metric_results = Vec::new();
        let mut named_series: Vec<NamedMetricSeries> = Vec::new();
        let mut query_group_keys: Vec<String> = Vec::new();
        type SeriesByFingerprint = BTreeMap<String, (Map<String, Value>, Vec<MetricPoint>)>;
        let mut per_query_series: Vec<(String, SeriesByFingerprint)> = Vec::new();
        let mut any_grouped = false;
        let mut baselines_by_alias: Map<String, Value> = Map::new();
        let mut first_scope = resolve_infra_scope(&self.pool, project_id, mtype, cfg, None).await;
        let mut k8s_finished_pods_cache: Option<Vec<String>> = None;

        // Helper closure-style query spec extraction so both `queryConfigs` and flat `metricName`
        // steps go through the exact same scoping, distribution SQL, unit conversion, and grouping!
        struct QuerySpec<'a> {
            alias: String,
            metric_name: Option<String>,
            filter_data: Option<&'a Map<String, Value>>,
            agg_type: Option<String>,
            group_by: Vec<String>,
            legend_unit: Option<String>,
            has_transform: bool,
        }

        let mut specs: Vec<QuerySpec<'_>> = Vec::new();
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
                    .or_else(|| non_empty_str(qc.get("metricName")))
                    .map(ToString::to_string);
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
                    })
                    .map(ToString::to_string)
                    .or_else(|| (mtype == monitor_type::OPENSTACK).then(|| "Max".to_string()));
                let mut group_by = extract_group_by_keys(query_data);
                if group_by.is_empty() {
                    group_by = extract_group_by_keys(filter_data);
                }
                let legend_unit = qc
                    .pointer("/metricAliasData/legendUnit")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let has_transform = qc
                    .pointer("/metricAliasData/transformValue")
                    .is_some_and(|v| !v.is_null());
                specs.push(QuerySpec {
                    alias,
                    metric_name,
                    filter_data,
                    agg_type,
                    group_by,
                    legend_unit,
                    has_transform,
                });
            }
        } else if let Some(metric_name) = cfg.and_then(|c| non_empty_str(c.get("metricName"))) {
            let agg_type = cfg
                .and_then(|c| {
                    non_empty_str(c.get("aggegationType"))
                        .or_else(|| non_empty_str(c.get("aggregationType")))
                })
                .map(ToString::to_string);
            let group_by = extract_group_by_keys(cfg);
            specs.push(QuerySpec {
                alias: "a".to_string(),
                metric_name: Some(metric_name.to_string()),
                filter_data: cfg,
                agg_type,
                group_by,
                legend_unit: None,
                has_transform: false,
            });
        }

        for spec in &specs {
            let scope = resolve_infra_scope(
                &self.pool,
                project_id,
                mtype,
                cfg,
                spec.metric_name.as_deref(),
            )
            .await;
            if first_scope.absence_kind.is_none() && scope.absence_kind.is_some() {
                first_scope = scope.clone();
            }

            // OpenStack neutron network label aliasing (`openstack_neutron_network` uses
            // `id`/`name` while ip_availabilities uses `network_id`/`network_name`).
            let is_neutron_network_alias = scope.is_openstack
                && spec.metric_name.as_deref() == Some("openstack_neutron_network");
            let effective_group_by: Vec<String> = if is_neutron_network_alias {
                spec.group_by
                    .iter()
                    .map(|k| match k.as_str() {
                        "network_id" => "id".to_string(),
                        "network_name" => "name".to_string(),
                        other => other.to_string(),
                    })
                    .collect()
            } else {
                spec.group_by.clone()
            };

            if !spec.group_by.is_empty() {
                any_grouped = true;
                if query_group_keys.is_empty() {
                    query_group_keys = spec.group_by.clone();
                }
            }

            let mut extra_clauses = scope.sql_clauses.clone();
            // Kubernetes finished pods exclusion (`KubernetesFinishedPods.ts`).
            if mtype == monitor_type::KUBERNETES
                && matches!(
                    spec.metric_name.as_deref(),
                    Some("k8s.container.cpu_request" | "k8s.container.memory_request")
                )
            {
                let finished = match &k8s_finished_pods_cache {
                    Some(cached) => cached.clone(),
                    None => {
                        let uids = fetch_kubernetes_finished_pod_uids(
                            &self.clickhouse,
                            project_id,
                            scope.primary_identifier.as_deref(),
                            start,
                            now,
                        )
                        .await;
                        k8s_finished_pods_cache = Some(uids.clone());
                        uids
                    }
                };
                if !finished.is_empty() {
                    extra_clauses.push(format!(
                        "attributes['resource.k8s.pod.uid'] NOT IN ({})",
                        ch_in_list(&finished)
                    ));
                }
            }

            let (mut points, used_where) = match spec.metric_name.as_deref() {
                Some(name) => {
                    self.query_metric_points_aggregated(
                        project_id,
                        name,
                        start,
                        now,
                        bucket_secs,
                        spec.filter_data,
                        &extra_clauses,
                        spec.agg_type.as_deref(),
                        &effective_group_by,
                    )
                    .await?
                }
                None => (Vec::new(), Vec::new()),
            };

            // Remap OpenStack neutron labels back to `network_id`/`network_name` so formulas align.
            if is_neutron_network_alias {
                for pt in &mut points {
                    if let Some(id_val) = pt.attributes.remove("id") {
                        pt.attributes.insert("network_id".to_string(), id_val);
                    }
                    if let Some(name_val) = pt.attributes.remove("name") {
                        pt.attributes.insert("network_name".to_string(), name_val);
                    }
                }
            }

            // Stage 1 unit conversion (native unit -> legendUnit BEFORE formulas!).
            let native_unit = spec
                .metric_name
                .as_deref()
                .and_then(|n| native_units.get(n))
                .map(String::as_str);
            if !spec.has_transform {
                if let Some(legend) = spec.legend_unit.as_deref() {
                    for pt in &mut points {
                        pt.value = convert_value_for_legend(pt.value, native_unit, Some(legend));
                    }
                }
            }

            if judge_latest_reading && !points.is_empty() {
                points = retain_latest_per_series(points);
            }

            // Fetch anomaly baseline when step criteria use anomaly detection.
            if let (Some(days), Some(mname)) = (anomaly_days, spec.metric_name.as_deref()) {
                if let Some(mut stats) = fetch_metric_anomaly_baseline(
                    &self.clickhouse,
                    project_id,
                    mname,
                    &used_where,
                    days,
                    now,
                )
                .await
                {
                    if !spec.has_transform {
                        if let Some(legend) = spec.legend_unit.as_deref() {
                            stats.mean =
                                convert_value_for_legend(stats.mean, native_unit, Some(legend));
                            stats.stddev =
                                convert_value_for_legend(stats.stddev, native_unit, Some(legend));
                            stats.median = stats
                                .median
                                .map(|v| convert_value_for_legend(v, native_unit, Some(legend)));
                            stats.mad = stats
                                .mad
                                .map(|v| convert_value_for_legend(v, native_unit, Some(legend)));
                            stats.min = stats
                                .min
                                .map(|v| convert_value_for_legend(v, native_unit, Some(legend)));
                            stats.max = stats
                                .max
                                .map(|v| convert_value_for_legend(v, native_unit, Some(legend)));
                        }
                    }
                    baselines_by_alias.insert(spec.alias.clone(), metric_baseline_to_json(&stats));
                }
            }

            if !spec.group_by.is_empty() {
                let mut grouped_map: BTreeMap<String, (Map<String, Value>, Vec<MetricPoint>)> =
                    BTreeMap::new();
                for pt in &points {
                    let mut label_map = Map::new();
                    for (k, v) in &pt.attributes {
                        label_map.insert(k.clone(), Value::String(v.clone()));
                    }
                    let fp = compute_series_fingerprint(&label_map);
                    grouped_map
                        .entry(fp)
                        .or_insert_with(|| (label_map, Vec::new()))
                        .1
                        .push(pt.clone());
                }
                per_query_series.push((spec.alias.clone(), grouped_map));
            }

            metric_results.push(series_to_metric_result_json(&spec.alias, &points));
            named_series.push(NamedMetricSeries {
                alias: spec.alias.clone(),
                points,
                is_grouped: !spec.group_by.is_empty(),
            });
        }

        // Evaluate `formulaConfigs` sequentially (ungrouped / overall series).
        let formula_configs = view_config
            .and_then(|vc| vc.get("formulaConfigs"))
            .and_then(Value::as_array);
        let mut parsed_formulas: Vec<(String, String)> = Vec::new();
        if let Some(fcs) = formula_configs {
            for (idx, fc) in fcs.iter().enumerate() {
                let alias = fc
                    .pointer("/metricAliasData/metricVariable")
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| format!("f{idx}"));
                let formula_expr = fc
                    .pointer("/metricFormulaData/metricFormula")
                    .and_then(Value::as_str)
                    .or_else(|| fc.get("metricFormula").and_then(Value::as_str))
                    .unwrap_or_default()
                    .to_string();
                let mut points = evaluate_metric_formula(&formula_expr, &named_series)
                    .map_err(|err| EvaluationError::Locked(err.to_string()))?;
                if judge_latest_reading && !points.is_empty() {
                    points = retain_latest_per_series(points);
                }
                metric_results.push(series_to_metric_result_json(&alias, &points));
                named_series.push(NamedMetricSeries {
                    alias: alias.clone(),
                    points,
                    is_grouped: any_grouped,
                });
                parsed_formulas.push((alias, formula_expr));
            }
        }

        // Build per-series `seriesBreakdown` when any query is grouped (`#14431` Finding 1).
        let mut series_breakdown: Vec<Value> = Vec::new();
        if any_grouped {
            let mut all_series_labels: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
            for (_, gmap) in &per_query_series {
                for (fp, (labels, _)) in gmap {
                    all_series_labels
                        .entry(fp.clone())
                        .or_insert_with(|| labels.clone());
                }
            }

            // Inject absent series for expected PG resources (Host, IoT Device, Fleet).
            let effective_absence = first_scope.absence_kind.clone().or_else(|| {
                if mtype == monitor_type::METRICS
                    && query_group_keys.len() == 1
                    && matches!(
                        query_group_keys[0].as_str(),
                        "resource.host.name" | "host.name" | "oneuptime.host.name"
                    )
                {
                    Some(crate::infra_scoping::AbsenceKind::Host)
                } else {
                    None
                }
            });
            let mut absent_fps: HashSet<String> = HashSet::new();
            if let Some(ref ak) = effective_absence {
                for (fp, labels) in
                    load_absent_series_labels(&self.pool, project_id, ak, &query_group_keys, now)
                        .await
                {
                    if !all_series_labels.contains_key(&fp) {
                        all_series_labels.insert(fp.clone(), labels);
                        absent_fps.insert(fp);
                    }
                }
            }

            for (fp, labels) in all_series_labels {
                let mut s_results: Vec<Value> = Vec::new();
                let mut s_named: Vec<NamedMetricSeries> = Vec::new();
                for spec in &specs {
                    let pts = if spec.group_by.is_empty() {
                        // Ungrouped query broadcasts to every series (e.g. total capacity denominator).
                        named_series
                            .iter()
                            .find(|ns| ns.alias == spec.alias)
                            .map(|ns| ns.points.clone())
                            .unwrap_or_default()
                    } else {
                        per_query_series
                            .iter()
                            .find(|(a, _)| a == &spec.alias)
                            .and_then(|(_, gmap)| gmap.get(&fp))
                            .map(|(_, pts)| pts.clone())
                            .unwrap_or_default()
                    };
                    s_results.push(series_to_metric_result_json(&spec.alias, &pts));
                    s_named.push(NamedMetricSeries {
                        alias: spec.alias.clone(),
                        points: pts,
                        is_grouped: false,
                    });
                }
                for (f_alias, f_expr) in &parsed_formulas {
                    let mut f_pts = evaluate_metric_formula(f_expr, &s_named).unwrap_or_default();
                    if judge_latest_reading && !f_pts.is_empty() {
                        f_pts = retain_latest_per_series(f_pts);
                    }
                    s_results.push(series_to_metric_result_json(f_alias, &f_pts));
                    s_named.push(NamedMetricSeries {
                        alias: f_alias.clone(),
                        points: f_pts,
                        is_grouped: false,
                    });
                }

                let mut entry = json!({
                    "fingerprint": fp,
                    "labels": labels,
                    "aggregatedResults": s_results,
                    "isAbsent": absent_fps.contains(&fp),
                });
                if !baselines_by_alias.is_empty() {
                    if let Some(obj) = entry.as_object_mut() {
                        obj.insert(
                            "metricBaselinesByAlias".to_string(),
                            Value::Object(baselines_by_alias.clone()),
                        );
                    }
                }
                series_breakdown.push(entry);
            }
        }

        let mut payload = json!({
            "metricResult": metric_results,
            "startAndEndDate": {
                "startValue": start.to_rfc3339(),
                "endValue": now.to_rfc3339(),
            },
            "dataPointIntervalMs": bucket_secs.unwrap_or(lookback).saturating_mul(1000),
            "nativeUnitsByMetricName": native_units,
            "evaluatedAt": now.to_rfc3339(),
        });
        if let Some(obj) = payload.as_object_mut() {
            if let Some(vc) = view_config {
                obj.insert("metricViewConfig".to_string(), vc.clone());
            }
            if !series_breakdown.is_empty() {
                obj.insert(
                    "seriesBreakdown".to_string(),
                    Value::Array(series_breakdown),
                );
            }
            if !baselines_by_alias.is_empty() {
                if let Some(first_b) = baselines_by_alias.values().next() {
                    obj.insert("metricBaseline".to_string(), first_b.clone());
                }
                obj.insert(
                    "metricBaselinesByAlias".to_string(),
                    Value::Object(baselines_by_alias),
                );
            }
        }
        Ok(payload)
    }

    /// Queries ClickHouse `MetricItemV3` using distribution-aware SQL aggregation
    /// (weighted mean, stored min/max, weighted histogram quantiles P50/P75/P90/P95/P99)
    /// and time bucketing (or single `Total` bucket), falling back gracefully to scalar
    /// SQL only if a minimal test table omits histogram columns.
    #[allow(clippy::too_many_arguments)]
    async fn query_metric_points_aggregated(
        &self,
        project_id: Uuid,
        metric_name: &str,
        start: DateTime<Utc>,
        now: DateTime<Utc>,
        bucket_secs: Option<i64>,
        filter_data: Option<&Map<String, Value>>,
        extra_scope_clauses: &[String],
        aggregation_type: Option<&str>,
        group_by: &[String],
    ) -> Result<(Vec<MetricPoint>, Vec<String>), EvaluationError> {
        let mut clauses = vec![
            format!("projectId = {}", ch_quote(&project_id.to_string())),
            format!("name = {}", ch_quote(metric_name)),
            format!("time >= {}", ch_ts(start)),
            format!("time < {}", ch_ts(now)),
        ];
        clauses.extend(extra_scope_clauses.iter().cloned());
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

        let dist_sql =
            build_distribution_metric_sql(&clauses, aggregation_type, group_by, bucket_secs, now);
        let rows = match self.query_rows(&dist_sql).await {
            Ok(r) => r,
            Err(err) if is_unknown_column_error(&err) => {
                let scalar_sql =
                    build_scalar_metric_sql(&clauses, aggregation_type, group_by, bucket_secs, now);
                self.query_rows(&scalar_sql).await?
            }
            Err(err) => return Err(err),
        };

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
        Ok((points, clauses))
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
        let now = Utc::now();
        if let Some(reason) = found.pause_reason {
            self.evaluator
                .record_not_evaluated(
                    found.project_id,
                    found.monitor_id,
                    monitor_type::INCOMING_EMAIL,
                    found.keep_response_content,
                    &payload,
                    reason,
                    now,
                )
                .await;
            return Ok(None);
        }
        let received_at = parse_optional_timestamp(
            data.get("ingestionTimestamp")
                .or_else(|| data.get("receivedAt"))
                .or_else(|| payload.get("receivedAt")),
        );
        let eval_res = OnCallPageTiming::run_with_check_received_at(
            received_at,
            now,
            self.evaluator
                .evaluate_incoming_email(&payload, presented, now),
        )
        .await;
        settle(eval_res)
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
        monitor_type::LOGS => extract_lookback_seconds_with_default(
            step.get("logMonitor").and_then(Value::as_object),
            "lastXSecondsOfLogs",
            None,
            DEFAULT_LOGS_LOOKBACK_SECONDS,
        ),
        monitor_type::TRACES => extract_lookback_seconds_with_default(
            step.get("traceMonitor").and_then(Value::as_object),
            "lastXSecondsOfSpans",
            None,
            DEFAULT_TRACES_LOOKBACK_SECONDS,
        ),
        monitor_type::EXCEPTIONS => extract_lookback_seconds_with_default(
            step.get("exceptionMonitor").and_then(Value::as_object),
            "lastXSecondsOfExceptions",
            None,
            DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS,
        ),
        monitor_type::PROFILES => extract_lookback_seconds_with_default(
            step.get("profileMonitor").and_then(Value::as_object),
            "lastXSecondsOfProfiles",
            None,
            DEFAULT_PROFILES_LOOKBACK_SECONDS,
        ),
        monitor_type::SECURITY_EVENTS => extract_lookback_seconds_with_default(
            step.get("securityEventsMonitor")
                .or_else(|| step.get("securityEventMonitor"))
                .and_then(Value::as_object),
            "lastXSecondsOfEvents",
            None,
            DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS,
        ),
        monitor_type::LLM => extract_lookback_seconds_with_default(
            step.get("llmMonitor").and_then(Value::as_object),
            "lastXSecondsOfCalls",
            Some("lastXSecondsOfSpans"),
            DEFAULT_LLM_LOOKBACK_SECONDS,
        )
        .min(MAX_LLM_LOOKBACK_SECONDS),
        mt if is_metric_backed_monitor_type(mt) => extract_lookback_seconds_with_default(
            metric_config_for_step(step, mt),
            "lastXSecondsOfMetrics",
            None,
            default_metric_lookback_seconds(mt),
        ),
        _ => DEFAULT_LOOKBACK_SECONDS,
    }
}

/// Evaluates Probe Status monitors as Node's `ProbeStatusMonitorEvaluator` does: each
/// step on the probes it names, as its project may see them (its own probes and the
/// global ones), from their Connection Status and whether they are behind
/// ([`crate::probe_behind`]), handed to the pipeline every monitor goes through. A step
/// that names no probe, or none the project can still see, is not judged: the monitor
/// keeps the status it has rather than claim that probes nobody can see are connected.
#[derive(Debug, Clone)]
pub struct ProbeStatusMonitorEvaluator {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
}

/// Probe Status monitors read at a time (`WATCHER_PAGE_SIZE`).
const PROBE_STATUS_MONITOR_PAGE_SIZE: i64 = 100;

/// The Probe Status monitors that may be evaluated, after `$3` by id, of project `$2`
/// when one is given: enabled (`MonitorService.getEnabledMonitorQuery`), in a project
/// that is served (`ProjectService.getActiveProjectStatusQuery`).
const PROBE_STATUS_MONITORS_SQL: &str = r#"SELECT m."_id", m."projectId", m."monitorSteps"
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
     AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
     AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
     AND ($2::uuid IS NULL OR m."projectId" = $2::uuid)
     AND ($3::uuid IS NULL OR m."_id" > $3::uuid)
   ORDER BY m."_id" ASC
   LIMIT $4"#;

/// A Probe Status monitor as the evaluator reads it.
#[derive(Debug, Clone)]
struct ProbeStatusMonitor {
    id: Uuid,
    project_id: Uuid,
    steps: Value,
}

/// A probe a step watches, as its project may see it.
#[derive(Debug, Clone)]
struct WatchableProbe {
    id: Uuid,
    name: Option<String>,
    is_global_probe: bool,
    connection_status: Option<String>,
    last_alive: Option<DateTime<Utc>>,
    behind: ProbeBehind,
}

/// Each probe once, in the order first given, compared without regard to case; anything
/// that is not a non-empty string is left out (`MonitorStepProbeStatusMonitorUtil.normalizeProbeIds`).
pub fn normalize_probe_ids(value: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty() && seen.insert(id.to_ascii_lowercase()))
        .map(ToString::to_string)
        .collect()
}

/// The steps of a monitor, in order, as stored
/// (`monitorSteps.data.monitorStepsInstanceArray`, each step's value).
fn monitor_step_list(steps: &Value) -> Vec<&Map<String, Value>> {
    steps
        .pointer("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|step| step.get("value").and_then(Value::as_object))
        .collect()
}

/// The probes a step watches (`ProbeStatusMonitorEvaluator.getWatchedProbeIds`).
fn watched_probe_ids(step: &Map<String, Value>) -> Vec<String> {
    normalize_probe_ids(
        step.get("probeStatusMonitor")
            .and_then(|monitor| monitor.get("probeIds")),
    )
}

/// What a step's criteria judge (`ProbeStatusMonitorUtil.buildResponse`): the step's
/// probes in its order, each once, connected exactly when its Connection Status is
/// Connected, and behind only while connected; a probe named but not seen is a missing
/// probe, counted neither way.
fn probe_status_response(
    monitor: &ProbeStatusMonitor,
    step_id: &str,
    probe_ids: &[String],
    probes: &[WatchableProbe],
    checked_at: DateTime<Utc>,
) -> Value {
    let by_id: std::collections::HashMap<String, &WatchableProbe> = probes
        .iter()
        .map(|probe| (probe.id.to_string(), probe))
        .collect();
    let mut watched = Vec::new();
    let mut missing = Vec::new();
    let (mut connected, mut behind) = (0_u64, 0_u64);
    for probe_id in probe_ids {
        let Some(probe) = by_id.get(&probe_id.to_ascii_lowercase()) else {
            missing.push(Value::String(probe_id.clone()));
            continue;
        };
        let is_connected = probe.connection_status.as_deref() == Some(CONNECTED);
        let mut entry = json!({
            "probeId": probe.id.to_string(),
            "probeName": probe
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("Probe"),
            "isGlobalProbe": probe.is_global_probe,
            "isConnected": is_connected,
        });
        if let Some(last_alive) = probe.last_alive {
            entry["lastAliveAt"] = json!(iso_ms(last_alive));
        }
        if let Some(since) = probe.behind.behind_since().filter(|_| is_connected) {
            entry["isBehind"] = json!(true);
            entry["behindSince"] = json!(iso_ms(since));
            entry["behindOn"] = json!(probe.behind.behind_on());
            behind += 1;
        }
        if is_connected {
            connected += 1;
        }
        watched.push(entry);
    }
    let total = watched.len() as u64;
    json!({
        "projectId": monitor.project_id.to_string(),
        "monitorId": monitor.id.to_string(),
        "monitorStepId": step_id,
        "probes": watched,
        "connectedProbeCount": connected,
        "disconnectedProbeCount": total - connected,
        "behindProbeCount": behind,
        "missingProbeIds": missing,
        "checkedAt": iso_ms(checked_at),
    })
}

fn iso_ms(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl ProbeStatusMonitorEvaluator {
    /// Creates a `Probe Status` monitor evaluator.
    pub fn new(pool: PgPool, evaluator: PgMonitorEvaluator) -> Self {
        Self { pool, evaluator }
    }

    /// The probes, of those named, that `project_id` may watch: the global probes and
    /// its own, not deleted (`findWatchableProbes`). A probe of another project is never
    /// read, so naming one tells this project nothing about it.
    async fn find_watchable_probes(
        &self,
        project_id: Uuid,
        probe_ids: &[String],
    ) -> Result<Vec<WatchableProbe>, sqlx::Error> {
        let ids: Vec<Uuid> = probe_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "isGlobalProbe", "connectionStatus", "lastAlive",
                      "checksLateSince", "checksLastLateAt", "checksLastLateDueAt",
                      "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt"
               FROM "Probe"
               WHERE "_id" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL
                 AND ("isGlobalProbe" = true OR "projectId" = $2)"#,
        )
        .bind(&ids)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(WatchableProbe {
                    id: row.try_get("_id")?,
                    name: row.try_get("name")?,
                    is_global_probe: row.try_get("isGlobalProbe")?,
                    connection_status: row.try_get("connectionStatus")?,
                    last_alive: row.try_get("lastAlive")?,
                    behind: ProbeBehind::from_row(row)?,
                })
            })
            .collect()
    }

    /// What each of the monitor's steps is judged on now (`buildResponses`): its step id
    /// and the response its criteria read, for the steps that watch a probe the project
    /// can see.
    async fn build_responses(
        &self,
        monitor: &ProbeStatusMonitor,
        checked_at: DateTime<Utc>,
    ) -> Result<Vec<(String, Value)>, sqlx::Error> {
        let mut responses = Vec::new();
        for step in monitor_step_list(&monitor.steps) {
            let probe_ids = watched_probe_ids(step);
            let Some(step_id) = stored_id(step.get("id")) else {
                continue;
            };
            if probe_ids.is_empty() {
                continue;
            }
            let probes = self
                .find_watchable_probes(monitor.project_id, &probe_ids)
                .await?;
            if probes.is_empty() {
                tracing::debug!(
                    monitor_id = %monitor.id,
                    step_id = %step_id,
                    "Probe Status monitor watches no probe it can still see in this step. Leaving its status as it is."
                );
                continue;
            }
            let response =
                probe_status_response(monitor, &step_id, &probe_ids, &probes, checked_at);
            responses.push((step_id, response));
        }
        Ok(responses)
    }

    /// Evaluates one monitor, step by step (`evaluateMonitor`): one evaluation for each
    /// step judged.
    async fn evaluate(
        &self,
        monitor: &ProbeStatusMonitor,
        now: DateTime<Utc>,
    ) -> Result<Vec<Evaluation>, EvaluationError> {
        let mut evaluations = Vec::new();
        for (step_id, response) in self.build_responses(monitor, now).await? {
            evaluations.push(
                self.evaluator
                    .evaluate_probe_status_step(monitor.id, &step_id, &response, now)
                    .await?,
            );
        }
        Ok(evaluations)
    }

    /// Evaluates the Probe Status monitor `monitor_id` as it is stored now, one
    /// evaluation for each step judged (`evaluateMonitorById`). A monitor of another type
    /// is refused.
    pub async fn evaluate_monitor(
        &self,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<Evaluation>, EvaluationError> {
        let row = sqlx::query(
            r#"SELECT "projectId", "monitorType", "monitorSteps" FROM "Monitor"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let monitor_type: Option<String> = row.try_get("monitorType")?;
        if monitor_type.as_deref() != Some(monitor_type::PROBE_STATUS) {
            return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
        }
        let monitor = ProbeStatusMonitor {
            id: monitor_id,
            project_id: row.try_get("projectId")?,
            steps: row
                .try_get::<Option<Value>, _>("monitorSteps")?
                .unwrap_or(Value::Null),
        };
        self.evaluate(&monitor, now).await
    }

    /// A page of the Probe Status monitors that may be evaluated.
    async fn monitor_page(
        &self,
        project_id: Option<Uuid>,
        after: Option<Uuid>,
    ) -> Result<Vec<ProbeStatusMonitor>, sqlx::Error> {
        let rows = sqlx::query(PROBE_STATUS_MONITORS_SQL)
            .bind(monitor_type::PROBE_STATUS)
            .bind(project_id)
            .bind(after)
            .bind(PROBE_STATUS_MONITOR_PAGE_SIZE)
            .bind(
                ACTIVE_SUBSCRIPTION_STATUSES
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
            )
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| {
                Ok(ProbeStatusMonitor {
                    id: row.try_get("_id")?,
                    project_id: row.try_get("projectId")?,
                    steps: row
                        .try_get::<Option<Value>, _>("monitorSteps")?
                        .unwrap_or(Value::Null),
                })
            })
            .collect()
    }

    /// Evaluates every Probe Status monitor that may be evaluated, a page at a time,
    /// until none is left or `deadline` passes (`ProbeStatusMonitor:CheckProbeStatus`).
    /// A monitor whose evaluation fails is logged, and the sweep comes back to it a
    /// minute later; the monitors evaluated and those that failed are returned.
    pub async fn evaluate_due_monitors(
        &self,
        now: DateTime<Utc>,
        deadline: &ou_workers::execution::JobDeadline,
    ) -> Result<(u64, u64), EvaluationError> {
        let (mut evaluated, mut failed) = (0_u64, 0_u64);
        let mut after = None;
        loop {
            if deadline.has_passed() {
                break;
            }
            let page = self.monitor_page(None, after).await?;
            for monitor in &page {
                if deadline.has_passed() {
                    break;
                }
                match self.evaluate(monitor, now).await {
                    Ok(_) => evaluated += 1,
                    Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
                    Err(error) => {
                        failed += 1;
                        tracing::warn!(
                            monitor_id = %monitor.id,
                            error = %error,
                            "ProbeStatusMonitor:CheckProbeStatus evaluation failed"
                        );
                    }
                }
            }
            if page.len() < PROBE_STATUS_MONITOR_PAGE_SIZE as usize {
                break;
            }
            after = page.last().map(|monitor| monitor.id);
        }
        Ok((evaluated, failed))
    }

    /// The Probe Status monitors that watch `probe_id`: a project's own probe only from
    /// its project, a global probe from any (`findMonitorsWatchingProbe`).
    async fn monitors_watching_probe(
        &self,
        probe_id: Uuid,
    ) -> Result<Vec<ProbeStatusMonitor>, sqlx::Error> {
        let probe: Option<(Option<Uuid>, bool)> = sqlx::query_as(
            r#"SELECT "projectId", "isGlobalProbe" FROM "Probe"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(probe_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((project_id, is_global_probe)) = probe else {
            return Ok(Vec::new());
        };
        if !is_global_probe && project_id.is_none() {
            return Ok(Vec::new());
        }
        let scope = if is_global_probe { None } else { project_id };
        let key = probe_id.to_string();
        let mut watchers = Vec::new();
        let mut after = None;
        loop {
            let page = self.monitor_page(scope, after).await?;
            let is_last = page.len() < PROBE_STATUS_MONITOR_PAGE_SIZE as usize;
            after = page.last().map(|monitor| monitor.id);
            watchers.extend(page.into_iter().filter(|monitor| {
                monitor_step_list(&monitor.steps).iter().any(|step| {
                    watched_probe_ids(step)
                        .iter()
                        .any(|id| id.eq_ignore_ascii_case(&key))
                })
            }));
            if is_last || after.is_none() {
                return Ok(watchers);
            }
        }
    }

    /// A probe's connection status flipped, or it fell behind or caught up: every monitor
    /// watching it is evaluated now (`evaluateMonitorsWatchingProbe`). Never fails: the
    /// minute sweep catches anything missed here.
    pub async fn evaluate_monitors_watching_probe(&self, probe_id: Uuid, now: DateTime<Utc>) {
        let monitors = match self.monitors_watching_probe(probe_id).await {
            Ok(monitors) => monitors,
            Err(error) => {
                tracing::error!(
                    probe_id = %probe_id,
                    error = %error,
                    "The Probe Status monitors watching a probe could not be read. The minute sweep evaluates them."
                );
                return;
            }
        };
        for monitor in monitors {
            match self.evaluate(&monitor, now).await {
                Ok(_) | Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
                Err(error) => tracing::error!(
                    probe_id = %probe_id,
                    monitor_id = %monitor.id,
                    error = %error,
                    "A Probe Status monitor watching a probe could not be evaluated. The minute sweep evaluates it."
                ),
            }
        }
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
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (evaluated, failed) = self
            .evaluator
            .evaluate_due_monitors(Utc::now(), &ctx.deadline)
            .await
            .map_err(|err| HandlerError::Failed(err.to_string()))?;
        // A monitor whose evaluation failed fails the run, once the rest were evaluated (#13052).
        ctx.report.partial("monitors", failed, evaluated, None);
        Ok(JobExecutionResult {
            records_processed: evaluated,
            summary: format!(
                "{PROBE_STATUS_MONITOR_CHECK_JOB}: evaluated {evaluated} probe status monitors"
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

fn is_unknown_column_error(err: &EvaluationError) -> bool {
    let msg = err.to_string();
    msg.contains("UNKNOWN_IDENTIFIER")
        || msg.contains("Unknown expression")
        || msg.contains("Missing columns")
}

fn extract_group_row_labels(row: &Value, group_by_attrs: &[String]) -> Map<String, Value> {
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

fn step_criteria_can_match_zero(step: &Map<String, Value>) -> bool {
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

fn retain_latest_per_series(points: Vec<MetricPoint>) -> Vec<MetricPoint> {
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
