//! Production executors for `Telemetry` (14), `Rum` (9), and `LlmObservability` (3)
//! worker jobs (3 domains, 26 core jobs).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{
    ChannelDispatcher, ExceptionAssignmentNotice, NotificationAbout, UserNotificationService,
};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, NaiveDate, Utc};
use ou_notifications::email_templates::EmailEnvelope;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const USAGE_RETENTION_DAYS: i64 = 90;
const DEFAULT_METRIC_RETENTION_DAYS: i64 = 15;
const FORMER_FINGERPRINT_MIN_AGE_HOURS: i64 = 24;
const RELATIONSHIP_TTL_DAYS: i64 = 30;
const RUM_APPLICATION_NO_RECENT_TRAFFIC_AFTER_MINUTES: i64 = 15;
const MERGE_BACK_SPLITS_MIGRATION_NAME: &str = "MergeBackExceptionsSplitByFailedLookups";
const RECORDING_RULE_MAX_CATCHUP_MINUTES: i64 = 60;
const RECORDING_RULE_INSERT_BATCH: usize = 5000;
const RECORDING_RULE_MAX_SERIES_PER_MINUTE: usize = 1000;
const RECORDING_RULE_EXPR_MAX_DEPTH: usize = 32;
const BUDGET_NOTICE_DEDUPE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";
const PA_DEFAULT_RETENTION_MONTHS: i32 = 13;
const PA_MAX_TTL_MONTHS: i32 = 25;
const PA_VALID_RETENTION_MONTHS: [i32; 4] = [3, 6, 13, 25];
const SESSION_REPLAY_ENDED_GRACE_SECS: i64 = 60;
const SESSION_REPLAY_MAX_CHUNKS_PER_TAB: i64 = 480;
const SESSION_REPLAY_PIN_FAR_FUTURE_DAYS: i64 = 3650;
const SESSION_REPLAY_DEFAULT_RETENTION_DAYS: i64 = 7;

/// Per-entity-type discovered TTLs matching `PruneStaleEntities.ts`.
const ENTITY_TTL_HOURS: [(&str, i64); 25] = [
    ("KubernetesPod", 24),
    ("KubernetesDeployment", 24),
    ("ServiceInstance", 24),
    ("Container", 24),
    ("Process", 24),
    ("ProxmoxGuest", 24),
    ("OpenStackInstance", 24),
    ("VMwareVirtualMachine", 24),
    ("KubernetesNode", 7 * 24),
    ("KubernetesNamespace", 7 * 24),
    ("ProxmoxNode", 7 * 24),
    ("OpenStackHypervisor", 7 * 24),
    ("VMwareHost", 7 * 24),
    ("VMwareCluster", 7 * 24),
    ("VMwareDatastore", 7 * 24),
    ("Database", 7 * 24),
    ("RemoteService", 7 * 24),
    ("TelemetrySdk", 30 * 24),
    ("Service", 30 * 24),
    ("Host", 30 * 24),
    ("KubernetesCluster", 30 * 24),
    ("ProxmoxCluster", 30 * 24),
    ("OpenStackCloud", 30 * 24),
    ("CephCluster", 30 * 24),
    ("DockerSwarmCluster", 30 * 24),
];

/// Registers executors for [`JobDomain::Telemetry`], [`JobDomain::Rum`], and
/// [`JobDomain::LlmObservability`].
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor: Arc<dyn DomainJobExecutor> = Arc::new(TelemetryExecutor { deps: deps.clone() });
    registry.register_domain(JobDomain::Telemetry, Arc::clone(&executor));
    registry.register_domain(JobDomain::Rum, Arc::clone(&executor));
    registry.register_domain(JobDomain::LlmObservability, executor);
}

/// Executes telemetry, RUM / session replay, and LLM observability jobs.
#[derive(Debug, Clone)]
pub struct TelemetryExecutor {
    deps: ExecutorDeps,
}

impl TelemetryExecutor {
    /// Constructs a [`TelemetryExecutor`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl DomainJobExecutor for TelemetryExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = match spec.name {
            "TelemetryUsage:DeleteOldTelemetryUsage" => {
                delete_old_telemetry_usage(&self.deps, &ctx.deadline).await?
            }
            "TelemetryUsage:PublishTelemetryUsageMetrics" => {
                publish_telemetry_usage_metrics(&self.deps, &ctx.deadline).await?
            }
            "TelemetryIngestionBudget:PublishTelemetryIngestionBudgetMetrics" => {
                publish_ingestion_budget_metrics(&self.deps, &ctx.deadline).await?
            }
            "TelemetryEntity:PruneStaleEntities" => {
                prune_stale_entities(&self.deps, &ctx.deadline).await?
            }
            "TelemetryEntity:SyncInventoryEntities" => {
                sync_inventory_entities(&self.deps, &ctx.deadline).await?
            }
            "TelemetryEntity:ComputeServiceDependencies" => {
                compute_service_dependencies(&self.deps, &ctx.deadline).await?
            }
            "TelemetryException:RetireFormerFingerprints" => {
                retire_former_fingerprints(&self.deps, &ctx.deadline).await?
            }
            "TelemetryException:MergeBackExceptionsSplitByFailedLookups" => {
                merge_back_split_exceptions(&self.deps, &ctx.deadline).await?
            }
            "TelemetryException:SendAssignedNotification" => {
                send_assigned_exception_notifications(&self.deps, &ctx.deadline).await?
            }
            "Logs:ComputeRecordingRules" => {
                compute_recording_rules(&self.deps, RecordingRuleSource::Logs, &ctx.deadline)
                    .await?
            }
            "Metrics:ComputeRecordingRules" => {
                compute_recording_rules(&self.deps, RecordingRuleSource::Metrics, &ctx.deadline)
                    .await?
            }
            "Traces:ComputeRecordingRules" => {
                compute_recording_rules(&self.deps, RecordingRuleSource::Traces, &ctx.deadline)
                    .await?
            }
            "Measurement:Backfill" => backfill_measurements(&self.deps, &ctx.deadline).await?,
            "Rum:CleanupStaleResources" => {
                cleanup_stale_rum_resources(&self.deps, &ctx.deadline).await?
            }
            "Rum:EnforceProductAnalyticsRetention" => {
                enforce_product_analytics_retention(&self.deps, &ctx.deadline).await?
            }
            "Rum:FinalizeEndedSessions" => {
                finalize_rum_sessions(&self.deps, FinalizeMode::Ended, &ctx.deadline).await?
            }
            "Rum:FinalizeSessions" => {
                finalize_rum_sessions(&self.deps, FinalizeMode::IdleTimeout, &ctx.deadline).await?
            }
            "Rum:SweepNeverFinalizedSessions" => {
                finalize_rum_sessions(&self.deps, FinalizeMode::OrphanSweep, &ctx.deadline).await?
            }
            "Rum:MaterializePinnedSessions" => {
                materialize_pinned_sessions(&self.deps, &ctx.deadline).await?
            }
            "Rum:ReconcilePinnedCopies" => {
                reconcile_pinned_copies(&self.deps, &ctx.deadline).await?
            }
            "Rum:ProcessSessionErasureRequests" => {
                process_session_erasure_requests(&self.deps, &ctx.deadline).await?
            }
            "Rum:PublishSessionReplayBudgetMetrics" => {
                publish_session_replay_budget_metrics(&self.deps, &ctx.deadline).await?
            }
            "Llm:EvaluateLlmCostBudgets" => {
                evaluate_llm_cost_budgets(&self.deps, &ctx.deadline).await?
            }
            "LlmObservability:PullDueConnections" => {
                pull_due_llm_connections(&self.deps, &ctx.deadline).await?
            }
            "LlmObservability:PullConnection" => {
                pull_single_llm_connection(&self.deps, ctx).await?
            }
            _ => {
                return Err(HandlerError::Failed(format!(
                    "TelemetryExecutor received unexpected job {}",
                    spec.name
                )));
            }
        };

        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{}: processed {count} records", spec.name),
        })
    }
}

/// Deletes `TelemetryUsageBilling` rows older than retention (overridden in `ou-app` by `ou-telemetry-jobs`).
async fn delete_old_telemetry_usage(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::days(USAGE_RETENTION_DAYS);
    let res = sqlx::query(
        r#"DELETE FROM "TelemetryUsageBilling"
           WHERE "_id" IN (
               SELECT "_id"
               FROM "TelemetryUsageBilling"
               WHERE "createdAt" < $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(cutoff)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

fn escape_ch_lit(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

/// Resolves ` ON CLUSTER '<name>'` when ClickHouse has the configured cluster,
/// or an empty string on standalone single-node ClickHouse instances.
async fn clickhouse_on_cluster_clause(
    deps: &ExecutorDeps,
    ch: &ou_db_ch::ClickHouseClient,
) -> String {
    let cluster_name = deps
        .env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string());
    let escaped = escape_ch_lit(&cluster_name);
    #[derive(Debug, Deserialize)]
    struct ClusterCnt {
        cnt: u64,
    }
    let has_cluster = ch
        .query_readonly_json_rows::<ClusterCnt>(
            &format!("SELECT count() AS cnt FROM system.clusters WHERE cluster = '{escaped}'"),
            5,
        )
        .await
        .ok()
        .and_then(|v| v.first().map(|r| r.cnt > 0))
        .unwrap_or(false);
    if has_cluster {
        format!(" ON CLUSTER '{escaped}'")
    } else {
        String::new()
    }
}

/// Ensures derived/internal metric names exist in PostgreSQL `"MetricType"` so they
/// appear immediately in Metrics discovery, pickers, and dashboards (#14437).
async fn ensure_metric_type_catalog_entries(
    pool: &sqlx::PgPool,
    project_id: Uuid,
    entries: &[(&str, Option<&str>, Option<&str>)],
) {
    for &(raw_name, description, unit) in entries {
        let name: String = raw_name.trim().chars().take(100).collect();
        if name.is_empty() {
            continue;
        }
        let unit_clean: Option<String> = unit
            .map(|u| u.trim().chars().take(100).collect::<String>())
            .filter(|s| !s.is_empty());
        let desc_clean: Option<String> = description
            .map(|d| d.trim().to_string())
            .filter(|s| !s.is_empty());

        let existing = sqlx::query(
            r#"SELECT "_id", "description", "unit"
               FROM "MetricType"
               WHERE "projectId" = $1 AND "name" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&name)
        .fetch_optional(pool)
        .await;

        match existing {
            Ok(Some(row)) => {
                let id: Result<Uuid, _> = row.try_get("_id");
                let cur_desc: Option<String> = row.try_get("description").ok().flatten();
                let cur_unit: Option<String> = row.try_get("unit").ok().flatten();
                let need_desc =
                    cur_desc.as_deref().unwrap_or("").is_empty() && desc_clean.is_some();
                let need_unit =
                    cur_unit.as_deref().unwrap_or("").is_empty() && unit_clean.is_some();
                if let (Ok(row_id), true) = (id, need_desc || need_unit) {
                    if let Err(err) = sqlx::query(
                        r#"UPDATE "MetricType"
                           SET "description" = COALESCE(NULLIF("description", ''), $2),
                               "unit" = COALESCE(NULLIF("unit", ''), $3),
                               "updatedAt" = NOW()
                           WHERE "_id" = $1"#,
                    )
                    .bind(row_id)
                    .bind(desc_clean.as_deref())
                    .bind(unit_clean.as_deref())
                    .execute(pool)
                    .await
                    {
                        tracing::warn!(
                            %project_id,
                            metric_name = %name,
                            error = %err,
                            "Failed to backfill MetricType description/unit"
                        );
                    }
                }
            }
            Ok(None) => {
                if let Err(err) = sqlx::query(
                    r#"INSERT INTO "MetricType" (
                           "_id", "createdAt", "updatedAt", "version", "projectId",
                           "name", "description", "unit", "createdByActorType"
                       ) VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'System')"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(&name)
                .bind(desc_clean.as_deref())
                .bind(unit_clean.as_deref())
                .execute(pool)
                .await
                {
                    tracing::warn!(
                        project_id = %project_id,
                        metric_name = %name,
                        error = %err,
                        "Failed to register derived metric in MetricType catalog"
                    );
                }
            }
            Err(err) => {
                tracing::warn!(
                    project_id = %project_id,
                    metric_name = %name,
                    error = %err,
                    "Failed to query MetricType catalog"
                );
            }
        }
    }
}

async fn fetch_project_metric_retention_days(pool: &sqlx::PgPool, project_id: Uuid) -> i64 {
    let raw: Option<i32> = sqlx::query_scalar(
        r#"SELECT "maxTelemetryRetentionInDays"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .flatten();
    raw.map(i64::from)
        .filter(|&d| d > 0)
        .map(|d| d.min(DEFAULT_METRIC_RETENTION_DAYS))
        .unwrap_or(DEFAULT_METRIC_RETENTION_DAYS)
}

async fn insert_derived_metric_rows(
    ch: &ou_db_ch::ClickHouseClient,
    rows: &[Value],
) -> Result<u64, String> {
    if rows.is_empty() {
        return Ok(0);
    }
    let mut inserted = 0u64;
    for chunk in rows.chunks(RECORDING_RULE_INSERT_BATCH) {
        let mut buf = Vec::with_capacity(chunk.len() * 256);
        for item in chunk {
            let line = serde_json::to_vec(item).map_err(|e| e.to_string())?;
            buf.extend_from_slice(&line);
            buf.push(b'\n');
        }
        ch.insert_json_each_row_bytes("MetricItemV3", &buf)
            .await
            .map_err(|e| e.to_string())?;
        inserted = inserted.saturating_add(chunk.len() as u64);
    }
    Ok(inserted)
}

/// Builds a ClickHouse `MetricItemV3` Gauge row with a valid `retentionDate`
/// (NEVER defaulting to 1970-01-01!), proper `primaryEntityId`/`primaryEntityType`,
/// and string-typed `attributes` map (`#14437`).
#[allow(clippy::too_many_arguments)]
pub fn build_gauge_metric_row_full(
    project_id: Uuid,
    name: &str,
    value: f64,
    ts: DateTime<Utc>,
    attrs: Map<String, Value>,
    unit: Option<&str>,
    retention_days: i64,
    primary_entity_id: Uuid,
    primary_entity_type: &str,
) -> Value {
    let nanos = ts.timestamp_nanos_opt().unwrap_or(0);
    let safe_days = retention_days.max(1);
    let retention_dt = ts + ChronoDuration::days(safe_days);
    let mut string_attrs = Map::with_capacity(attrs.len());
    for (k, v) in attrs {
        let s = match v {
            Value::String(s) => s,
            other => other.to_string(),
        };
        string_attrs.insert(k, Value::String(s));
    }
    let mut keys: Vec<String> = string_attrs.keys().cloned().collect();
    keys.sort();
    json!({
        "_id": Uuid::new_v4().to_string(),
        "createdAt": ts.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        "projectId": project_id.to_string(),
        "primaryEntityId": primary_entity_id.to_string(),
        "primaryEntityType": primary_entity_type,
        "name": name,
        "unit": unit.unwrap_or(""),
        "metricPointType": "Gauge",
        "isMonotonic": false,
        "aggregationTemporality": "",
        "time": ts.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        "startTime": ts.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        "timeUnixNano": nanos,
        "startTimeUnixNano": nanos,
        "value": value,
        "count": 0,
        "sum": 0.0,
        "min": 0.0,
        "max": 0.0,
        "attributes": Value::Object(string_attrs),
        "attributeKeys": keys,
        "entityKeys": [],
        "retentionDate": retention_dt.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

/// Publishes 5-minute telemetry usage byte gauges into ClickHouse `MetricItemV3`
/// for projects with `publishTelemetryUsageMetrics = TRUE`, using 3 batched
/// ClickHouse `GROUP BY projectId` queries instead of 3N per-project queries (`#14409`).
async fn publish_telemetry_usage_metrics(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "Project"
           WHERE "deletedAt" IS NULL
             AND "publishTelemetryUsageMetrics" = TRUE
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if project_ids.is_empty() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    let now = Utc::now();
    let window_start = (now - ChronoDuration::minutes(5))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    #[derive(Debug, Deserialize)]
    struct ProjectSignalBytesRow {
        #[serde(rename = "projectId")]
        project_id: String,
        bytes: f64,
    }

    let pid_list = project_ids
        .iter()
        .map(|id| format!("'{id}'"))
        .collect::<Vec<_>>()
        .join(", ");

    let mut bytes_by_signal: HashMap<(&'static str, Uuid), f64> = HashMap::new();
    for (signal, sql) in [
        (
            "logs",
            format!(
                "SELECT toString(projectId) AS projectId, toFloat64(sum(length(body))) AS bytes \
                 FROM LogItemV3 \
                 WHERE projectId IN ({pid_list}) AND time >= '{window_start}' \
                 GROUP BY projectId"
            ),
        ),
        (
            "traces",
            format!(
                "SELECT toString(projectId) AS projectId, toFloat64(count() * 1024) AS bytes \
                 FROM SpanItemV3 \
                 WHERE projectId IN ({pid_list}) AND startTime >= '{window_start}' \
                 GROUP BY projectId"
            ),
        ),
        (
            "metrics",
            format!(
                "SELECT toString(projectId) AS projectId, toFloat64(count() * 256) AS bytes \
                 FROM MetricItemV3 \
                 WHERE projectId IN ({pid_list}) AND time >= '{window_start}' \
                 GROUP BY projectId"
            ),
        ),
    ] {
        if deadline.has_passed() {
            break;
        }
        match ch
            .query_readonly_json_rows::<ProjectSignalBytesRow>(&sql, 30)
            .await
        {
            Ok(rows) => {
                for r in rows {
                    if let Ok(pid) = Uuid::parse_str(r.project_id.trim()) {
                        let b = if r.bytes.is_finite() {
                            r.bytes.max(0.0)
                        } else {
                            0.0
                        };
                        bytes_by_signal.insert((signal, pid), b);
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    signal,
                    error = %err,
                    "PublishTelemetryUsageMetrics ClickHouse aggregation failed"
                );
            }
        }
    }

    let mut rows_to_write = Vec::with_capacity(project_ids.len() * 3);
    for pid in project_ids {
        if deadline.has_passed() {
            break;
        }
        for signal in ["logs", "traces", "metrics"] {
            let bytes = bytes_by_signal.get(&(signal, pid)).copied().unwrap_or(0.0);
            let mut attrs = Map::new();
            attrs.insert("signal".to_string(), json!(signal));
            rows_to_write.push(build_gauge_metric_row_full(
                pid,
                "oneuptime.telemetry.usage.bytes",
                bytes.max(0.0),
                now,
                attrs,
                Some("By"),
                DEFAULT_METRIC_RETENTION_DAYS,
                pid,
                "Unknown",
            ));
        }
        ensure_metric_type_catalog_entries(
            &deps.pool,
            pid,
            &[(
                "oneuptime.telemetry.usage.bytes",
                Some("Telemetry bytes ingested per 5-minute interval"),
                Some("By"),
            )],
        )
        .await;
    }

    let written = insert_derived_metric_rows(ch, &rows_to_write)
        .await
        .map_err(HandlerError::Failed)?;
    Ok(written)
}

/// Evaluates daily telemetry ingestion budgets, publishes `oneuptime.telemetry.budget.*`
/// gauges to ClickHouse, and emails project owners on warning/exhausted thresholds.
/// Uses 3 batched ClickHouse `GROUP BY projectId` queries instead of 3N per-project queries (`#14409`).
async fn publish_ingestion_budget_metrics(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "name",
                  "totalDailyIngestionBudgetInGB"::float8 AS total_gb,
                  "logsDailyIngestionBudgetInGB"::float8 AS logs_gb,
                  "tracesDailyIngestionBudgetInGB"::float8 AS traces_gb,
                  "metricsDailyIngestionBudgetInGB"::float8 AS metrics_gb
           FROM "Project"
           WHERE "deletedAt" IS NULL
             AND (
                 "totalDailyIngestionBudgetInGB" IS NOT NULL
                 OR "logsDailyIngestionBudgetInGB" IS NOT NULL
                 OR "tracesDailyIngestionBudgetInGB" IS NOT NULL
                 OR "metricsDailyIngestionBudgetInGB" IS NOT NULL
             )
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if rows.is_empty() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };

    let now = Utc::now();
    let day_start = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|dt| DateTime::<Utc>::from_naive_utc_and_offset(dt, Utc))
        .unwrap_or(now);
    let day_str = day_start.format("%Y-%m-%d %H:%M:%S").to_string();
    let day_key = day_start.format("%Y-%m-%d").to_string();
    let dispatcher = ChannelDispatcher::from_executor_deps(deps);

    #[derive(Debug, Deserialize)]
    struct ProjectBytesRow {
        #[serde(rename = "projectId")]
        project_id: String,
        bytes: f64,
    }

    let pids: Vec<Uuid> = rows
        .iter()
        .filter_map(|r| r.try_get::<Uuid, _>("_id").ok())
        .collect();
    let pid_list = pids
        .iter()
        .map(|id| format!("'{id}'"))
        .collect::<Vec<_>>()
        .join(", ");

    let mut total_bytes_by_proj: HashMap<Uuid, f64> = HashMap::new();
    for (signal, sql) in [
        (
            "logs",
            format!(
                "SELECT toString(projectId) AS projectId, toFloat64(sum(length(body))) AS bytes \
                 FROM LogItemV3 \
                 WHERE projectId IN ({pid_list}) AND time >= '{day_str}' \
                 GROUP BY projectId"
            ),
        ),
        (
            "traces",
            format!(
                "SELECT toString(projectId) AS projectId, toFloat64(count() * 1024) AS bytes \
                 FROM SpanItemV3 \
                 WHERE projectId IN ({pid_list}) AND startTime >= '{day_str}' \
                 GROUP BY projectId"
            ),
        ),
        (
            "metrics",
            format!(
                "SELECT toString(projectId) AS projectId, toFloat64(count() * 256) AS bytes \
                 FROM MetricItemV3 \
                 WHERE projectId IN ({pid_list}) AND time >= '{day_str}' \
                 GROUP BY projectId"
            ),
        ),
    ] {
        if deadline.has_passed() {
            break;
        }
        match ch
            .query_readonly_json_rows::<ProjectBytesRow>(&sql, 30)
            .await
        {
            Ok(ch_rows) => {
                for r in ch_rows {
                    if let Ok(pid) = Uuid::parse_str(r.project_id.trim()) {
                        if r.bytes.is_finite() && r.bytes > 0.0 {
                            *total_bytes_by_proj.entry(pid).or_insert(0.0) += r.bytes;
                        }
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    signal,
                    error = %err,
                    "PublishIngestionBudgetMetrics ClickHouse aggregation failed"
                );
            }
        }
    }

    let mut metric_rows = Vec::new();
    let mut processed = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let pid: Uuid = row.try_get("_id").map_err(failed)?;
        let project_name: String = row
            .try_get("name")
            .unwrap_or_else(|_| "Project".to_string());
        let total_budget: Option<f64> = row.try_get("total_gb").ok().flatten();

        let total_gb =
            total_bytes_by_proj.get(&pid).copied().unwrap_or(0.0) / (1024.0 * 1024.0 * 1024.0);
        if let Some(budget_gb) = total_budget.filter(|b| *b > 0.0) {
            let pct = (total_gb / budget_gb) * 100.0;
            let mut attrs = Map::new();
            attrs.insert("scope".to_string(), json!("total"));
            metric_rows.push(build_gauge_metric_row_full(
                pid,
                "oneuptime.telemetry.budget.used_gb",
                total_gb,
                now,
                attrs.clone(),
                Some("GiBy"),
                DEFAULT_METRIC_RETENTION_DAYS,
                pid,
                "Unknown",
            ));
            metric_rows.push(build_gauge_metric_row_full(
                pid,
                "oneuptime.telemetry.budget.limit_gb",
                budget_gb,
                now,
                attrs,
                Some("GiBy"),
                DEFAULT_METRIC_RETENTION_DAYS,
                pid,
                "Unknown",
            ));
            ensure_metric_type_catalog_entries(
                &deps.pool,
                pid,
                &[
                    (
                        "oneuptime.telemetry.budget.used_gb",
                        Some("Daily telemetry ingestion budget used in GB"),
                        Some("GiBy"),
                    ),
                    (
                        "oneuptime.telemetry.budget.limit_gb",
                        Some("Daily telemetry ingestion budget limit in GB"),
                        Some("GiBy"),
                    ),
                ],
            )
            .await;

            let level = if pct >= 100.0 {
                Some("exhausted")
            } else if pct >= 80.0 {
                Some("warning")
            } else {
                None
            };
            if let Some(lvl) = level {
                let cache_key = format!("telemetry-budget-notice:{pid}:{day_key}:{lvl}");
                if deps.cache.get(&cache_key).await.ok().flatten().is_none() {
                    if let Err(err) = deps
                        .cache
                        .set(&cache_key, "1".to_string(), BUDGET_NOTICE_DEDUPE_TTL)
                        .await
                    {
                        tracing::debug!(cache_key, error = %err, "Failed to stamp telemetry budget notice cache key");
                    }
                    let owners: Vec<(Uuid, String)> = match sqlx::query_as(
                        r#"SELECT DISTINCT u."_id", u."email"
                           FROM "TeamMember" tm
                           JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
                           WHERE tm."projectId" = $1
                             AND tm."hasAcceptedInvitation" = TRUE
                             AND tm."deletedAt" IS NULL
                             AND u."email" IS NOT NULL
                           LIMIT 50"#,
                    )
                    .bind(pid)
                    .fetch_all(&deps.pool)
                    .await
                    {
                        Ok(o) => o,
                        Err(err) => {
                            tracing::warn!(
                                project_id = %pid,
                                error = %err,
                                "Failed to load project members for telemetry budget notice"
                            );
                            Vec::new()
                        }
                    };

                    for (uid, email) in owners {
                        let subj = format!(
                            "[{project_name}] Daily telemetry ingestion budget {lvl} ({:.0}% used)",
                            pct
                        );
                        let mut vars = Map::new();
                        vars.insert("subject".to_string(), json!(subj));
                        vars.insert(
                            "message".to_string(),
                            json!(format!(
                                "Project {project_name} has ingested {:.2} GB of its {:.2} GB daily telemetry budget ({:.0}%).",
                                total_gb, budget_gb, pct
                            )),
                        );
                        let env = EmailEnvelope {
                            subject: subj,
                            is_subject_literal: true,
                            template_type: Some("SimpleMessage.hbs".to_string()),
                            vars,
                            body: None,
                            language: None,
                        };
                        let about = NotificationAbout {
                            project_id: Some(pid),
                            user_id: Some(uid),
                            ..NotificationAbout::default()
                        };
                        let _ = dispatcher.send_email(&email, env, &about, None).await;
                    }
                }
            }
        }
        processed += 1;
    }

    if let Err(err) = insert_derived_metric_rows(ch, &metric_rows).await {
        tracing::error!(
            rows = metric_rows.len(),
            error = %err,
            "PublishIngestionBudgetMetrics failed to insert derived budget gauges into ClickHouse"
        );
        return Err(HandlerError::Failed(err));
    }
    Ok(processed)
}

/// Hard-deletes stale `discovered` `InventoryItem` and `InventoryItemRelationship` rows.
async fn prune_stale_entities(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let now = Utc::now();
    let mut deleted = 0u64;

    for &(entity_type, ttl_hours) in &ENTITY_TTL_HOURS {
        if deadline.has_passed() {
            break;
        }
        let cutoff = now - ChronoDuration::hours(ttl_hours);
        let res = sqlx::query(
            r#"DELETE FROM "InventoryItem"
               WHERE "_id" IN (
                   SELECT "_id"
                   FROM "InventoryItem"
                   WHERE "source" = 'discovered'
                     AND "entityType" = $1
                     AND "lastSeenAt" < $2
                   ORDER BY "_id" ASC
                   LIMIT $3
               )"#,
        )
        .bind(entity_type)
        .bind(cutoff)
        .bind(BATCH_LIMIT)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        deleted = deleted.saturating_add(res.rows_affected());
    }

    if !deadline.has_passed() {
        let edge_cutoff = now - ChronoDuration::days(RELATIONSHIP_TTL_DAYS);
        let res = sqlx::query(
            r#"DELETE FROM "InventoryItemRelationship"
               WHERE "_id" IN (
                   SELECT "_id"
                   FROM "InventoryItemRelationship"
                   WHERE "source" = 'discovered'
                     AND "lastSeenAt" < $1
                   ORDER BY "_id" ASC
                   LIMIT $2
               )"#,
        )
        .bind(edge_cutoff)
        .bind(BATCH_LIMIT)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        deleted = deleted.saturating_add(res.rows_affected());
    }

    Ok(deleted)
}

/// Projects active services and poller-collected entities into `"InventoryItem"`
/// using batched set-based `UNNEST` updates and inserts per source table (`#14409`).
async fn sync_inventory_entities(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut synced = 0u64;

    let sources: [(&str, &str, &str); 7] = [
        ("Service", "Service", "service"),
        ("Host", "Host", "host"),
        ("KubernetesCluster", "KubernetesCluster", "k8s-cluster"),
        ("DockerHost", "DockerHost", "docker-host"),
        ("PodmanHost", "PodmanHost", "podman-host"),
        ("RumApplication", "RumApplication", "rum-app"),
        ("NetworkDevice", "NetworkDevice", "network-device"),
    ];

    for (table, entity_type, key_prefix) in sources {
        if deadline.has_passed() {
            break;
        }
        let sql = format!(
            r#"SELECT "_id", "projectId", "name"
               FROM "{table}"
               WHERE "deletedAt" IS NULL
               ORDER BY "_id" ASC
               LIMIT $1"#
        );
        let rows = match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(BATCH_LIMIT)
            .fetch_all(&deps.pool)
            .await
        {
            Ok(r) => r,
            Err(err) => {
                tracing::warn!(
                    table,
                    error = %err,
                    "Inventory:SyncInventoryEntities failed to read source table"
                );
                continue;
            }
        };
        if rows.is_empty() {
            continue;
        }

        let mut items: Vec<(Uuid, Uuid, String, String)> = Vec::with_capacity(rows.len());
        for row in rows {
            let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
                continue;
            };
            let name: String = row
                .try_get::<Option<String>, _>("name")
                .ok()
                .flatten()
                .unwrap_or_else(|| id.to_string());
            let entity_key = format!("{key_prefix}:{id}");
            items.push((id, project_id, entity_key, name));
        }
        if items.is_empty() {
            continue;
        }

        let proj_ids: Vec<Uuid> = items.iter().map(|(_, p, _, _)| *p).collect();
        let keys: Vec<String> = items.iter().map(|(_, _, k, _)| k.clone()).collect();
        let names: Vec<String> = items.iter().map(|(_, _, _, n)| n.clone()).collect();

        let updated_rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"UPDATE "InventoryItem" AS inv
               SET "displayName" = u.display_name,
                   "lastSeenAt" = $5,
                   "updatedAt" = $5
               FROM UNNEST($1::uuid[], $2::text[], $3::text[]) AS u(project_id, entity_key, display_name)
               WHERE inv."projectId" = u.project_id
                 AND inv."entityType" = $4
                 AND inv."entityKey" = u.entity_key
                 AND inv."deletedAt" IS NULL
               RETURNING inv."projectId", inv."entityKey""#,
        )
        .bind(&proj_ids)
        .bind(&keys)
        .bind(&names)
        .bind(entity_type)
        .bind(now)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
        let updated_set: HashSet<(Uuid, String)> = updated_rows.into_iter().collect();
        synced = synced.saturating_add(u64::try_from(updated_set.len()).unwrap_or(0));

        let missing: Vec<&(Uuid, Uuid, String, String)> = items
            .iter()
            .filter(|(_, p, k, _)| !updated_set.contains(&(*p, k.clone())))
            .collect();
        if !missing.is_empty() {
            let ins_ids: Vec<Uuid> = (0..missing.len()).map(|_| Uuid::new_v4()).collect();
            let ins_proj_ids: Vec<Uuid> = missing.iter().map(|(_, p, _, _)| *p).collect();
            let ins_keys: Vec<String> = missing.iter().map(|(_, _, k, _)| k.clone()).collect();
            let ins_names: Vec<String> = missing.iter().map(|(_, _, _, n)| n.clone()).collect();
            let ins_res_ids: Vec<Uuid> = missing.iter().map(|(id, _, _, _)| *id).collect();
            let inserted = sqlx::query(
                r#"INSERT INTO "InventoryItem"
                   ("_id", "createdAt", "updatedAt", "version", "projectId",
                    "entityType", "entityKey", "displayName", "source",
                    "resourceId", "resourceType", "firstSeenAt", "lastSeenAt")
                   SELECT u.id, $7, $7, 1, u.project_id,
                          $6, u.entity_key, u.display_name, 'inventory',
                          u.res_id, $6, $7, $7
                   FROM UNNEST($1::uuid[], $2::uuid[], $3::text[], $4::text[], $5::uuid[])
                     AS u(id, project_id, entity_key, display_name, res_id)"#,
            )
            .bind(&ins_ids)
            .bind(&ins_proj_ids)
            .bind(&ins_keys)
            .bind(&ins_names)
            .bind(&ins_res_ids)
            .bind(entity_type)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            synced = synced.saturating_add(inserted.rows_affected());
        }
    }
    Ok(synced)
}

/// Computes service-to-service dependency edges from ClickHouse `SpanItemV3`
/// into `"InventoryItemRelationship"` in two batched set-based statements (`#14409`).
async fn compute_service_dependencies(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    let now = Utc::now();
    let since = (now - ChronoDuration::minutes(15))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    #[derive(Debug, Deserialize)]
    struct EdgeRow {
        #[serde(rename = "projectId")]
        project_id: String,
        from_key: String,
        to_key: String,
        calls: u64,
        errors: u64,
        avg_ms: f64,
    }

    let sql = format!(
        "SELECT toString(p.projectId) AS projectId, \
                p.serviceEntityKey AS from_key, \
                c.serviceEntityKey AS to_key, \
                count() AS calls, \
                countIf(c.statusCode = 2) AS errors, \
                avg(toFloat64(c.durationUnixNano) / 1000000.0) AS avg_ms \
         FROM SpanItemV3 AS c \
         INNER JOIN SpanItemV3 AS p \
           ON c.projectId = p.projectId AND c.traceId = p.traceId AND c.parentSpanId = p.spanId \
         WHERE c.startTime >= '{since}' \
           AND p.serviceEntityKey != '' \
           AND c.serviceEntityKey != '' \
           AND p.serviceEntityKey != c.serviceEntityKey \
         GROUP BY p.projectId, from_key, to_key \
         LIMIT 500"
    );

    let edges = match ch.query_readonly_json_rows::<EdgeRow>(&sql, 30).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(
                error = %err,
                "Inventory:ComputeServiceDependencies ClickHouse span query failed"
            );
            return Err(HandlerError::Failed(format!(
                "SpanItemV3 dependency query failed: {err}"
            )));
        }
    };

    let parsed: Vec<(Uuid, String, String, i64, i64, f64)> = edges
        .into_iter()
        .filter_map(|edge| {
            let project_id = Uuid::parse_str(edge.project_id.trim()).ok()?;
            let calls = i64::try_from(edge.calls).unwrap_or(i64::MAX);
            let errors = i64::try_from(edge.errors).unwrap_or(i64::MAX);
            let avg_ms = if edge.avg_ms.is_finite() {
                edge.avg_ms
            } else {
                0.0
            };
            Some((
                project_id,
                edge.from_key,
                edge.to_key,
                calls,
                errors,
                avg_ms,
            ))
        })
        .collect();
    if parsed.is_empty() {
        return Ok(0);
    }

    let proj_ids: Vec<Uuid> = parsed.iter().map(|r| r.0).collect();
    let from_keys: Vec<String> = parsed.iter().map(|r| r.1.clone()).collect();
    let to_keys: Vec<String> = parsed.iter().map(|r| r.2.clone()).collect();
    let calls_vec: Vec<i64> = parsed.iter().map(|r| r.3).collect();
    let errors_vec: Vec<i64> = parsed.iter().map(|r| r.4).collect();
    let avg_ms_vec: Vec<f64> = parsed.iter().map(|r| r.5).collect();

    let updated_rows: Vec<(Uuid, String, String)> = sqlx::query_as(
        r#"UPDATE "InventoryItemRelationship" AS rel
           SET "callCount" = COALESCE(rel."callCount", 0) + u.calls,
               "errorCount" = COALESCE(rel."errorCount", 0) + u.errors,
               "avgDurationMs" = u.avg_ms,
               "lastSeenAt" = $7,
               "updatedAt" = $7
           FROM UNNEST($1::uuid[], $2::text[], $3::text[], $4::int8[], $5::int8[], $6::float8[])
             AS u(project_id, from_key, to_key, calls, errors, avg_ms)
           WHERE rel."projectId" = u.project_id
             AND rel."fromEntityKey" = u.from_key
             AND rel."toEntityKey" = u.to_key
             AND rel."relationshipType" = 'depends-on'
             AND rel."deletedAt" IS NULL
           RETURNING rel."projectId", rel."fromEntityKey", rel."toEntityKey""#,
    )
    .bind(&proj_ids)
    .bind(&from_keys)
    .bind(&to_keys)
    .bind(&calls_vec)
    .bind(&errors_vec)
    .bind(&avg_ms_vec)
    .bind(now)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    let updated_set: HashSet<(Uuid, String, String)> = updated_rows.into_iter().collect();
    let mut upserted = u64::try_from(updated_set.len()).unwrap_or(0);

    let missing: Vec<&(Uuid, String, String, i64, i64, f64)> = parsed
        .iter()
        .filter(|r| !updated_set.contains(&(r.0, r.1.clone(), r.2.clone())))
        .collect();
    if !missing.is_empty() {
        let ins_ids: Vec<Uuid> = (0..missing.len()).map(|_| Uuid::new_v4()).collect();
        let ins_projs: Vec<Uuid> = missing.iter().map(|r| r.0).collect();
        let ins_froms: Vec<String> = missing.iter().map(|r| r.1.clone()).collect();
        let ins_tos: Vec<String> = missing.iter().map(|r| r.2.clone()).collect();
        let ins_calls: Vec<i64> = missing.iter().map(|r| r.3).collect();
        let ins_errs: Vec<i64> = missing.iter().map(|r| r.4).collect();
        let ins_avgs: Vec<f64> = missing.iter().map(|r| r.5).collect();
        let inserted = sqlx::query(
            r#"INSERT INTO "InventoryItemRelationship"
               ("_id", "createdAt", "updatedAt", "version", "projectId",
                "fromEntityKey", "toEntityKey", "relationshipType", "source",
                "callCount", "errorCount", "avgDurationMs", "firstSeenAt", "lastSeenAt")
               SELECT u.id, $8, $8, 1, u.project_id,
                      u.from_key, u.to_key, 'depends-on', 'discovered',
                      u.calls, u.errors, u.avg_ms, $8, $8
               FROM UNNEST(
                   $1::uuid[], $2::uuid[], $3::text[], $4::text[],
                   $5::int8[], $6::int8[], $7::float8[]
               ) AS u(id, project_id, from_key, to_key, calls, errors, avg_ms)"#,
        )
        .bind(&ins_ids)
        .bind(&ins_projs)
        .bind(&ins_froms)
        .bind(&ins_tos)
        .bind(&ins_calls)
        .bind(&ins_errs)
        .bind(&ins_avgs)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        upserted = upserted.saturating_add(inserted.rows_affected());
    }
    Ok(upserted)
}

/// `TelemetryException:RetireFormerFingerprints` (`FormerExceptionFingerprints.ts`
/// parity, `#14397`): **deletes** merged former-fingerprint `TelemetryException`
/// rows at least 24 hours after their move once ClickHouse no longer carries any
/// live occurrence with that fingerprint. Never clears the column and keeps the
/// row when ClickHouse is unavailable or fails for a project.
async fn retire_former_fingerprints(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        // Without ClickHouse we cannot verify whether occurrences still carry the
        // former fingerprint; fail safe and keep the rows.
        return Ok(0);
    };

    #[derive(Debug, Deserialize)]
    struct CarriedFingerprintRow {
        fingerprint: String,
    }

    let moved_before = Utc::now() - ChronoDuration::hours(FORMER_FINGERPRINT_MIN_AGE_HOURS);
    let mut after_id = Uuid::nil();
    let mut total_retired = 0u64;

    while !deadline.has_passed() {
        let rows: Vec<(Uuid, Uuid, String)> = sqlx::query_as(
            r#"SELECT "_id", "projectId", "fingerprint"
               FROM "TelemetryException"
               WHERE "formerFingerprintOfTelemetryExceptionId" IS NOT NULL
                 AND "mergedAt" IS NOT NULL
                 AND "mergedAt" < $1
                 AND "_id" > $2
               ORDER BY "_id" ASC
               LIMIT $3"#,
        )
        .bind(moved_before)
        .bind(after_id)
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();
        if let Some((last_id, _, _)) = rows.last() {
            after_id = *last_id;
        }

        let mut by_project: HashMap<Uuid, Vec<(Uuid, String)>> = HashMap::new();
        for (id, project_id, fingerprint) in rows {
            by_project
                .entry(project_id)
                .or_default()
                .push((id, fingerprint));
        }

        let mut to_retire: Vec<Uuid> = Vec::new();
        for (project_id, project_rows) in by_project {
            if deadline.has_passed() {
                break;
            }
            let fp_list: String = project_rows
                .iter()
                .map(|(_, fp)| format!("'{}'", fp.replace('\\', "\\\\").replace('\'', "''")))
                .collect::<Vec<_>>()
                .join(", ");
            if fp_list.is_empty() {
                continue;
            }
            let ch_sql = format!(
                "SELECT fingerprint FROM ExceptionItemV3 \
                 WHERE projectId = '{project_id}' \
                   AND fingerprint IN ({fp_list}) \
                   AND retentionDate >= now() \
                 GROUP BY fingerprint"
            );
            let carried_rows = match ch
                .query_readonly_json_rows::<CarriedFingerprintRow>(&ch_sql, 15)
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    tracing::warn!(
                        project_id = %project_id,
                        error = %err,
                        "TelemetryException:RetireFormerFingerprints could not query ClickHouse; keeping project rows for now"
                    );
                    continue;
                }
            };
            let carried: HashSet<String> =
                carried_rows.into_iter().map(|r| r.fingerprint).collect();
            for (id, fp) in project_rows {
                if !carried.contains(&fp) {
                    to_retire.push(id);
                }
            }
        }

        if !to_retire.is_empty() {
            let res = sqlx::query(
                r#"DELETE FROM "TelemetryException"
                   WHERE "_id" = ANY($1::uuid[])
                     AND "formerFingerprintOfTelemetryExceptionId" IS NOT NULL"#,
            )
            .bind(&to_retire)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            total_retired = total_retired.saturating_add(res.rows_affected());
        }

        if i64::try_from(page_len).unwrap_or(0) < BATCH_LIMIT {
            break;
        }
    }

    Ok(total_retired)
}

/// `TelemetryException:MergeBackExceptionsSplitByFailedLookups` (`run_on_startup: true`):
/// `#14397` Findings 5 & 6 — `splitFromTelemetryExceptionId` marks exceptions a scrub
/// rule split so the Dashboard can offer a manual merge ("only a person merges").
/// Automatically merging every row with `splitFromTelemetryExceptionId` destroys user
/// unmerges and drops occurrence counts; keep only the `"DataMigrations"` marker.
async fn merge_back_split_exceptions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let already_done: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "DataMigrations"
               WHERE "name" = $1
                 AND "executed" = TRUE
                 AND "deletedAt" IS NULL
           )"#,
    )
    .bind(MERGE_BACK_SPLITS_MIGRATION_NAME)
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;

    if !already_done {
        sqlx::query(
            r#"INSERT INTO "DataMigrations"
               ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt")
               VALUES ($1, NOW(), NOW(), 1, $2, TRUE, NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(MERGE_BACK_SPLITS_MIGRATION_NAME)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
    }

    Ok(0)
}

/// Dispatches multi-channel exception assignment notifications via
/// [`UserNotificationService::send_exception_assigned_notification`] for pending
/// `Assigned` entries on `"TelemetryExceptionActivity"`, claiming
/// `"isAssigneeNotified" = TRUE` atomically before sending (`#14422` Finding 3).
async fn send_assigned_exception_notifications(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let rows = sqlx::query(
        r#"SELECT a."_id", a."projectId", a."telemetryExceptionId",
                  a."userId" AS "actorUserId", a."createdByUserId",
                  a."assigneeUserId", a."assigneeTeamId",
                  e."exceptionType", e."message", e."primaryEntityId",
                  s."name" AS "serviceName"
           FROM "TelemetryExceptionActivity" a
           INNER JOIN "TelemetryException" e
             ON e."_id" = a."telemetryExceptionId" AND e."deletedAt" IS NULL
           LEFT JOIN "Service" s
             ON s."_id" = e."primaryEntityId" AND s."deletedAt" IS NULL
           WHERE a."deletedAt" IS NULL
             AND a."activityType" = 'Assigned'
             AND COALESCE(a."isAssigneeNotified", FALSE) = FALSE
             AND (a."assigneeUserId" IS NOT NULL OR a."assigneeTeamId" IS NOT NULL)
           ORDER BY a."createdAt" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let notif_service = UserNotificationService::from_executor_deps(deps);
    let mut notified = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let act_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let exc_id: Uuid = row.try_get("telemetryExceptionId").map_err(failed)?;
        let actor_user_id: Option<Uuid> = row
            .try_get::<Option<Uuid>, _>("actorUserId")
            .ok()
            .flatten()
            .or_else(|| {
                row.try_get::<Option<Uuid>, _>("createdByUserId")
                    .ok()
                    .flatten()
            });
        let user_id: Option<Uuid> = row.try_get("assigneeUserId").ok().flatten();
        let team_id: Option<Uuid> = row.try_get("assigneeTeamId").ok().flatten();
        let exc_type: String = row
            .try_get::<Option<String>, _>("exceptionType")
            .ok()
            .flatten()
            .unwrap_or_else(|| "Exception".to_string());
        let exc_msg: String = row
            .try_get::<Option<String>, _>("message")
            .ok()
            .flatten()
            .unwrap_or_default();
        let service_name: Option<String> = row
            .try_get::<Option<String>, _>("serviceName")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());

        // Mark notified atomically before sending to prevent duplicate notifications.
        let claimed = sqlx::query(
            r#"UPDATE "TelemetryExceptionActivity"
               SET "isAssigneeNotified" = TRUE, "updatedAt" = NOW()
               WHERE "_id" = $1 AND COALESCE("isAssigneeNotified", FALSE) = FALSE AND "deletedAt" IS NULL"#,
        )
        .bind(act_id)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }

        let assigned_by_name = if let Some(aid) = actor_user_id {
            sqlx::query_as::<_, (Option<String>, Option<String>)>(
                r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(aid)
            .fetch_optional(&deps.pool)
            .await
            .ok()
            .flatten()
            .and_then(|(n, e)| {
                n.filter(|s| !s.trim().is_empty())
                    .or_else(|| e.filter(|s| !s.trim().is_empty()))
            })
        } else {
            None
        };

        let mut recipient_ids: Vec<Uuid> = Vec::new();
        let mut seen_ids: HashSet<Uuid> = HashSet::new();
        if let Some(uid) = user_id {
            if seen_ids.insert(uid) {
                recipient_ids.push(uid);
            }
        }
        if let Some(tid) = team_id {
            let team_users: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT tm."userId"
                   FROM "TeamMember" tm
                   INNER JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
                   WHERE tm."teamId" = $1
                     AND tm."projectId" = $2
                     AND tm."hasAcceptedInvitation" = TRUE
                     AND tm."deletedAt" IS NULL
                   LIMIT 100"#,
            )
            .bind(tid)
            .bind(project_id)
            .fetch_all(&deps.pool)
            .await
            .unwrap_or_default();
            for uid in team_users {
                if seen_ids.insert(uid) {
                    recipient_ids.push(uid);
                }
            }
        }

        for uid in recipient_ids {
            let notice = ExceptionAssignmentNotice {
                project_id,
                exception_id: exc_id,
                recipient_user_id: uid,
                assigned_by_user_id: actor_user_id,
                assigned_by_name: assigned_by_name.as_deref(),
                exception_type: &exc_type,
                exception_message: &exc_msg,
                service_name: service_name.as_deref(),
            };
            if let Err(err) = notif_service
                .send_exception_assigned_notification(&notice)
                .await
            {
                tracing::warn!(
                    project_id = %project_id,
                    exception_id = %exc_id,
                    user_id = %uid,
                    error = %err,
                    "Failed to send exception assignment notification"
                );
            }
        }
        notified += 1;
    }
    Ok(notified)
}

#[derive(Debug, Clone, Copy)]
enum RecordingRuleSource {
    Logs,
    Metrics,
    Traces,
}

impl RecordingRuleSource {
    const fn pg_table(self) -> &'static str {
        match self {
            Self::Logs => "LogRecordingRule",
            Self::Metrics => "MetricRecordingRule",
            Self::Traces => "TraceRecordingRule",
        }
    }
}

/// Recursive-descent arithmetic expression evaluator matching
/// `Common/Utils/Metrics/RecordingRuleExpression.ts`:
/// `expr := term (('+' | '-') term)*`
/// `term := factor (('*' | '/') factor)*`
/// `factor := number | identifier | '(' expr ')' | '-' factor`
/// Returns `None` on parse error, missing binding, division by zero, or non-finite output.
pub fn parse_and_eval_recording_expression(
    input: &str,
    bindings: &HashMap<String, f64>,
) -> Option<f64> {
    #[derive(Debug, Clone)]
    enum Tok {
        Num(f64),
        Ident(String),
        Plus,
        Minus,
        Star,
        Slash,
        LParen,
        RParen,
    }

    let bytes = input.as_bytes();
    let mut i = 0usize;
    let mut tokens = Vec::new();
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        match b {
            b'+' => {
                tokens.push(Tok::Plus);
                i += 1;
            }
            b'-' => {
                tokens.push(Tok::Minus);
                i += 1;
            }
            b'*' => {
                tokens.push(Tok::Star);
                i += 1;
            }
            b'/' => {
                tokens.push(Tok::Slash);
                i += 1;
            }
            b'(' => {
                tokens.push(Tok::LParen);
                i += 1;
            }
            b')' => {
                tokens.push(Tok::RParen);
                i += 1;
            }
            b'0'..=b'9' => {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                if i < bytes.len() && bytes[i] == b'.' {
                    i += 1;
                    while i < bytes.len() && bytes[i].is_ascii_digit() {
                        i += 1;
                    }
                }
                let raw = std::str::from_utf8(&bytes[start..i]).ok()?;
                let num = raw.parse::<f64>().ok()?;
                tokens.push(Tok::Num(num));
            }
            b'A'..=b'Z' | b'a'..=b'z' | b'_' => {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let ident = std::str::from_utf8(&bytes[start..i]).ok()?.to_string();
                tokens.push(Tok::Ident(ident));
            }
            _ => return None,
        }
    }
    if tokens.is_empty() {
        return None;
    }

    struct Parser<'a> {
        tokens: &'a [Tok],
        pos: usize,
        bindings: &'a HashMap<String, f64>,
    }

    impl<'a> Parser<'a> {
        fn peek(&self) -> Option<&Tok> {
            self.tokens.get(self.pos)
        }
        fn parse_expr(&mut self, depth: usize) -> Option<f64> {
            if depth > RECORDING_RULE_EXPR_MAX_DEPTH {
                return None;
            }
            let mut left = self.parse_term(depth)?;
            while let Some(tok) = self.peek() {
                match tok {
                    Tok::Plus => {
                        self.pos += 1;
                        let right = self.parse_term(depth)?;
                        left += right;
                    }
                    Tok::Minus => {
                        self.pos += 1;
                        let right = self.parse_term(depth)?;
                        left -= right;
                    }
                    _ => break,
                }
                if !left.is_finite() {
                    return None;
                }
            }
            Some(left)
        }
        fn parse_term(&mut self, depth: usize) -> Option<f64> {
            if depth > RECORDING_RULE_EXPR_MAX_DEPTH {
                return None;
            }
            let mut left = self.parse_factor(depth)?;
            while let Some(tok) = self.peek() {
                match tok {
                    Tok::Star => {
                        self.pos += 1;
                        let right = self.parse_factor(depth)?;
                        left *= right;
                    }
                    Tok::Slash => {
                        self.pos += 1;
                        let right = self.parse_factor(depth)?;
                        if right == 0.0 || !right.is_finite() {
                            return None;
                        }
                        left /= right;
                    }
                    _ => break,
                }
                if !left.is_finite() {
                    return None;
                }
            }
            Some(left)
        }
        fn parse_factor(&mut self, depth: usize) -> Option<f64> {
            if depth > RECORDING_RULE_EXPR_MAX_DEPTH {
                return None;
            }
            match self.peek()? {
                Tok::Num(n) => {
                    let v = *n;
                    self.pos += 1;
                    v.is_finite().then_some(v)
                }
                Tok::Ident(name) => {
                    let v = *self.bindings.get(name.as_str())?;
                    self.pos += 1;
                    v.is_finite().then_some(v)
                }
                Tok::Minus => {
                    self.pos += 1;
                    let v = -self.parse_factor(depth + 1)?;
                    v.is_finite().then_some(v)
                }
                Tok::LParen => {
                    self.pos += 1;
                    let v = self.parse_expr(depth + 1)?;
                    match self.peek() {
                        Some(Tok::RParen) => {
                            self.pos += 1;
                            Some(v)
                        }
                        _ => None,
                    }
                }
                _ => None,
            }
        }
    }

    let mut parser = Parser {
        tokens: &tokens,
        pos: 0,
        bindings,
    };
    let val = parser.parse_expr(0)?;
    if parser.pos != tokens.len() || !val.is_finite() {
        return None;
    }
    Some(val)
}

fn is_safe_attr_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 256
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'/' | b'-'))
}

fn ch_metric_agg_expr(agg_type: &str) -> &'static str {
    match agg_type {
        "Sum" | "sum" => "toFloat64(sum(value))",
        "Avg" | "avg" => "toFloat64(avg(value))",
        "Count" | "count" => "toFloat64(count())",
        "Min" | "min" => "toFloat64(min(value))",
        "Max" | "max" => "toFloat64(max(value))",
        _ => "toFloat64(sum(value))",
    }
}

fn ch_trace_agg_expr(agg_type: &str) -> (&'static str, bool) {
    match agg_type {
        "Count" => ("toFloat64(count())", false),
        "ErrorCount" => ("toFloat64(count())", true),
        "AvgDurationSeconds" => ("toFloat64(avg(toFloat64(durationUnixNano) / 1e9))", false),
        "MinDurationSeconds" => ("toFloat64(min(toFloat64(durationUnixNano) / 1e9))", false),
        "MaxDurationSeconds" => ("toFloat64(max(toFloat64(durationUnixNano) / 1e9))", false),
        "P50DurationSeconds" => (
            "toFloat64(quantile(0.5)(toFloat64(durationUnixNano) / 1e9))",
            false,
        ),
        "P90DurationSeconds" => (
            "toFloat64(quantile(0.9)(toFloat64(durationUnixNano) / 1e9))",
            false,
        ),
        "P95DurationSeconds" => (
            "toFloat64(quantile(0.95)(toFloat64(durationUnixNano) / 1e9))",
            false,
        ),
        "P99DurationSeconds" => (
            "toFloat64(quantile(0.99)(toFloat64(durationUnixNano) / 1e9))",
            false,
        ),
        _ => ("toFloat64(count())", false),
    }
}

#[allow(clippy::too_many_arguments)]
async fn evaluate_log_recording_rule(
    ch: &ou_db_ch::ClickHouseClient,
    project_id: Uuid,
    rule_id: Uuid,
    output_name: &str,
    def: Option<&Value>,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    retention_days: i64,
) -> Result<(Vec<Value>, Option<String>), String> {
    let pid_str = project_id.to_string();
    let s_str = window_start.format("%Y-%m-%d %H:%M:%S").to_string();
    let e_str = window_end.format("%Y-%m-%d %H:%M:%S").to_string();
    let db = ch.database();

    let agg_type = def
        .and_then(|d| d.get("aggregationType"))
        .and_then(Value::as_str)
        .unwrap_or("Count");
    let value_attr = def
        .and_then(|d| d.get("valueAttribute"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| is_safe_attr_key(s));
    let unit = def
        .and_then(|d| d.get("unit"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let group_by: Vec<String> = def
        .and_then(|d| d.get("groupByAttributes"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|k| is_safe_attr_key(k) && !k.starts_with("oneuptime.derived."))
                .take(5)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let mut where_clauses = vec![
        format!("projectId = '{pid_str}'"),
        format!("time >= '{s_str}'"),
        format!("time < '{e_str}'"),
        "retentionDate >= now()".to_string(),
    ];

    if let Some(filter) = def.and_then(|d| d.get("filter")).and_then(Value::as_object) {
        if let Some(svc_ids) = filter.get("telemetryServiceIds").and_then(Value::as_array) {
            let ids: Vec<String> = svc_ids
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .take(100)
                .map(|s| format!("'{}'", escape_ch_lit(s)))
                .collect();
            if !ids.is_empty() {
                where_clauses.push(format!("primaryEntityId IN ({})", ids.join(", ")));
            }
        }
        if let Some(sevs) = filter.get("severityTexts").and_then(Value::as_array) {
            let vals: Vec<String> = sevs
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| format!("'{}'", escape_ch_lit(s)))
                .collect();
            if !vals.is_empty() {
                where_clauses.push(format!("severityText IN ({})", vals.join(", ")));
            }
        }
        if let Some(body_sub) = filter
            .get("body")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            where_clauses.push(format!(
                "positionCaseInsensitive(body, '{}') > 0",
                escape_ch_lit(body_sub)
            ));
        }
        if let Some(attr_filters) = filter.get("attributeFilters").and_then(Value::as_array) {
            for af in attr_filters.iter().take(10) {
                if let Some(obj) = af.as_object() {
                    let k = obj.get("key").and_then(Value::as_str).map(str::trim);
                    let v = obj.get("value").and_then(Value::as_str);
                    if let (Some(key), Some(val)) = (k, v) {
                        if is_safe_attr_key(key) {
                            where_clauses.push(format!(
                                "attributes['{}'] = '{}'",
                                escape_ch_lit(key),
                                escape_ch_lit(val)
                            ));
                        }
                    }
                }
            }
        }
    }

    let agg_expr = if agg_type == "Count" {
        "toFloat64(count())".to_string()
    } else if let Some(vattr) = value_attr {
        let num_expr = format!("toFloat64OrNull(attributes['{}'])", escape_ch_lit(vattr));
        where_clauses.push(format!("isNotNull({num_expr})"));
        match agg_type {
            "Sum" => format!("toFloat64(sum({num_expr}))"),
            "Avg" => format!("toFloat64(avg({num_expr}))"),
            "Min" => format!("toFloat64(min({num_expr}))"),
            "Max" => format!("toFloat64(max({num_expr}))"),
            "P50" => format!("toFloat64(quantile(0.5)({num_expr}))"),
            "P75" => format!("toFloat64(quantile(0.75)({num_expr}))"),
            "P90" => format!("toFloat64(quantile(0.9)({num_expr}))"),
            "P95" => format!("toFloat64(quantile(0.95)({num_expr}))"),
            "P99" => format!("toFloat64(quantile(0.99)({num_expr}))"),
            _ => "toFloat64(count())".to_string(),
        }
    } else {
        "toFloat64(count())".to_string()
    };

    let mut select_cols = vec![
        "toInt64(toUnixTimestamp(toStartOfMinute(time))) AS bucket_epoch".to_string(),
        format!("{agg_expr} AS val"),
        "count() AS series_cnt".to_string(),
    ];
    let mut group_cols = vec!["bucket_epoch".to_string()];
    for (idx, gk) in group_by.iter().enumerate() {
        select_cols.push(format!("attributes['{}'] AS g{idx}", escape_ch_lit(gk)));
        group_cols.push(format!("g{idx}"));
    }

    let sql = format!(
        "SELECT {} FROM {db}.LogItemV3 WHERE {} GROUP BY {} ORDER BY bucket_epoch ASC, series_cnt DESC",
        select_cols.join(", "),
        where_clauses.join(" AND "),
        group_cols.join(", ")
    );

    let rows = ch
        .query_readonly_json_rows::<Value>(&sql, 30)
        .await
        .map_err(|e| e.to_string())?;

    let mut per_minute_counts: HashMap<i64, usize> = HashMap::new();
    let mut out = Vec::new();
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let bucket_epoch = obj
            .get("bucket_epoch")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .unwrap_or(0);
        let val = obj
            .get("val")
            .and_then(|v| {
                v.as_f64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
            })
            .unwrap_or(f64::NAN);
        if !val.is_finite() || bucket_epoch <= 0 {
            continue;
        }
        let slot = per_minute_counts.entry(bucket_epoch).or_insert(0);
        if *slot >= RECORDING_RULE_MAX_SERIES_PER_MINUTE {
            continue;
        }
        *slot += 1;

        let Some(ts) = DateTime::from_timestamp(bucket_epoch, 0) else {
            continue;
        };
        let mut attrs = Map::new();
        attrs.insert(
            "oneuptime.derived.log_rule_id".to_string(),
            json!(rule_id.to_string()),
        );
        for (idx, gk) in group_by.iter().enumerate() {
            let gval = obj
                .get(&format!("g{idx}"))
                .and_then(Value::as_str)
                .unwrap_or("");
            attrs.insert(gk.clone(), json!(gval));
        }
        out.push(build_gauge_metric_row_full(
            project_id,
            output_name,
            val,
            ts,
            attrs,
            unit.as_deref(),
            retention_days,
            project_id,
            "Unknown",
        ));
    }

    Ok((out, unit))
}

#[allow(clippy::too_many_arguments)]
async fn evaluate_metric_or_trace_recording_rule(
    ch: &ou_db_ch::ClickHouseClient,
    source_kind: RecordingRuleSource,
    project_id: Uuid,
    rule_id: Uuid,
    output_name: &str,
    def: Option<&Value>,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    retention_days: i64,
) -> Result<(Vec<Value>, Option<String>), String> {
    let pid_str = project_id.to_string();
    let s_str = window_start.format("%Y-%m-%d %H:%M:%S").to_string();
    let e_str = window_end.format("%Y-%m-%d %H:%M:%S").to_string();
    let db = ch.database();

    let sources = def
        .and_then(|d| d.get("sources"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let group_by_attr = def
        .and_then(|d| d.get("groupByAttribute"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|k| is_safe_attr_key(k) && !k.starts_with("oneuptime.derived."))
        .map(ToString::to_string);
    let unit = def
        .and_then(|d| d.get("unit"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let expression = def
        .and_then(|d| d.get("expression"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("A")
        .to_string();

    // If a legacy rule has no `sources` array, synthesize a single source "A".
    let effective_sources: Vec<Value> = if sources.is_empty() {
        vec![json!({
            "alias": "A",
            "aggregationType": def.and_then(|d| d.get("aggregationType")).and_then(Value::as_str).unwrap_or("Count"),
        })]
    } else {
        sources.into_iter().take(4).collect()
    };

    // Map (bucket_epoch, group_val) -> { alias -> value }
    let mut joined: BTreeMap<(i64, String), HashMap<String, f64>> = BTreeMap::new();

    for src in &effective_sources {
        let Some(src_obj) = src.as_object() else {
            continue;
        };
        let alias = src_obj
            .get("alias")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("A")
            .to_string();

        let sql = match source_kind {
            RecordingRuleSource::Metrics => {
                let metric_name = src_obj
                    .get("metricName")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("");
                let agg_type = src_obj
                    .get("aggregationType")
                    .and_then(Value::as_str)
                    .unwrap_or("Sum");
                let agg_expr = ch_metric_agg_expr(agg_type);
                let mut where_parts = vec![
                    format!("projectId = '{pid_str}'"),
                    format!("time >= '{s_str}'"),
                    format!("time < '{e_str}'"),
                    "retentionDate >= now()".to_string(),
                ];
                if !metric_name.is_empty() {
                    where_parts.push(format!("name = '{}'", escape_ch_lit(metric_name)));
                }
                if let (Some(fk), Some(fv)) = (
                    src_obj
                        .get("filterAttributeKey")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|k| is_safe_attr_key(k)),
                    src_obj
                        .get("filterAttributeValue")
                        .and_then(Value::as_str)
                        .filter(|v| !v.is_empty()),
                ) {
                    where_parts.push(format!(
                        "attributes['{}'] = '{}'",
                        escape_ch_lit(fk),
                        escape_ch_lit(fv)
                    ));
                }
                if let Some(ref gk) = group_by_attr {
                    format!(
                        "SELECT toInt64(toUnixTimestamp(toStartOfMinute(time))) AS bucket_epoch, \
                         attributes['{}'] AS gval, {agg_expr} AS val \
                         FROM {db}.MetricItemV3 WHERE {} \
                         GROUP BY bucket_epoch, gval ORDER BY bucket_epoch ASC",
                        escape_ch_lit(gk),
                        where_parts.join(" AND ")
                    )
                } else {
                    format!(
                        "SELECT toInt64(toUnixTimestamp(toStartOfMinute(time))) AS bucket_epoch, \
                         '' AS gval, {agg_expr} AS val \
                         FROM {db}.MetricItemV3 WHERE {} \
                         GROUP BY bucket_epoch ORDER BY bucket_epoch ASC",
                        where_parts.join(" AND ")
                    )
                }
            }
            RecordingRuleSource::Traces => {
                let agg_type = src_obj
                    .get("aggregationType")
                    .and_then(Value::as_str)
                    .unwrap_or("Count");
                let (agg_expr, force_errors) = ch_trace_agg_expr(agg_type);
                let only_errors = force_errors
                    || src_obj.get("onlyErrors").and_then(Value::as_bool) == Some(true);
                let mut where_parts = vec![
                    format!("projectId = '{pid_str}'"),
                    format!("startTime >= '{s_str}'"),
                    format!("startTime < '{e_str}'"),
                    "retentionDate >= now()".to_string(),
                ];
                if only_errors {
                    where_parts.push("statusCode = 2".to_string());
                }
                if let Some(regex) = src_obj
                    .get("spanNameRegex")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    where_parts.push(format!("match(name, '{}')", escape_ch_lit(regex)));
                }
                if let Some(kind) = src_obj
                    .get("spanKind")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    where_parts.push(format!("kind = '{}'", escape_ch_lit(kind)));
                }
                let mut seen_attr_keys = HashSet::new();
                if let Some(arr) = src_obj.get("filterAttributes").and_then(Value::as_array) {
                    for af in arr.iter().take(10) {
                        if let Some(ao) = af.as_object() {
                            if let (Some(k), Some(v)) = (
                                ao.get("key")
                                    .and_then(Value::as_str)
                                    .map(str::trim)
                                    .filter(|k| is_safe_attr_key(k)),
                                ao.get("value").and_then(Value::as_str),
                            ) {
                                if seen_attr_keys.insert(k.to_string()) {
                                    where_parts.push(format!(
                                        "attributes['{}'] = '{}'",
                                        escape_ch_lit(k),
                                        escape_ch_lit(v)
                                    ));
                                }
                            }
                        }
                    }
                }
                if let (Some(fk), Some(fv)) = (
                    src_obj
                        .get("filterAttributeKey")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|k| is_safe_attr_key(k)),
                    src_obj
                        .get("filterAttributeValue")
                        .and_then(Value::as_str)
                        .filter(|v| !v.is_empty()),
                ) {
                    if seen_attr_keys.insert(fk.to_string()) {
                        where_parts.push(format!(
                            "attributes['{}'] = '{}'",
                            escape_ch_lit(fk),
                            escape_ch_lit(fv)
                        ));
                    }
                }

                if let Some(ref gk) = group_by_attr {
                    format!(
                        "SELECT toInt64(toUnixTimestamp(toStartOfMinute(startTime))) AS bucket_epoch, \
                         attributes['{}'] AS gval, {agg_expr} AS val \
                         FROM {db}.SpanItemV3 WHERE {} \
                         GROUP BY bucket_epoch, gval ORDER BY bucket_epoch ASC",
                        escape_ch_lit(gk),
                        where_parts.join(" AND ")
                    )
                } else {
                    format!(
                        "SELECT toInt64(toUnixTimestamp(toStartOfMinute(startTime))) AS bucket_epoch, \
                         '' AS gval, {agg_expr} AS val \
                         FROM {db}.SpanItemV3 WHERE {} \
                         GROUP BY bucket_epoch ORDER BY bucket_epoch ASC",
                        where_parts.join(" AND ")
                    )
                }
            }
            RecordingRuleSource::Logs => unreachable!(),
        };

        let rows = ch
            .query_readonly_json_rows::<Value>(&sql, 30)
            .await
            .map_err(|e| e.to_string())?;
        for r in rows {
            let Some(obj) = r.as_object() else {
                continue;
            };
            let bucket_epoch = obj
                .get("bucket_epoch")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                })
                .unwrap_or(0);
            let gval = obj
                .get("gval")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let val = obj
                .get("val")
                .and_then(|v| {
                    v.as_f64()
                        .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
                })
                .unwrap_or(f64::NAN);
            if bucket_epoch > 0 && val.is_finite() {
                joined
                    .entry((bucket_epoch, gval))
                    .or_default()
                    .insert(alias.clone(), val);
            }
        }
    }

    let rule_attr_key = match source_kind {
        RecordingRuleSource::Metrics => "oneuptime.derived.rule_id",
        RecordingRuleSource::Traces => "oneuptime.derived.trace_rule_id",
        RecordingRuleSource::Logs => "oneuptime.derived.log_rule_id",
    };

    let mut per_minute_counts: HashMap<i64, usize> = HashMap::new();
    let mut out = Vec::new();
    for ((bucket_epoch, gval), bindings) in joined {
        let Some(computed) = parse_and_eval_recording_expression(&expression, &bindings) else {
            continue;
        };
        let slot = per_minute_counts.entry(bucket_epoch).or_insert(0);
        if *slot >= RECORDING_RULE_MAX_SERIES_PER_MINUTE {
            continue;
        }
        *slot += 1;

        let Some(ts) = DateTime::from_timestamp(bucket_epoch, 0) else {
            continue;
        };
        let mut attrs = Map::new();
        attrs.insert(rule_attr_key.to_string(), json!(rule_id.to_string()));
        if let Some(ref gk) = group_by_attr {
            attrs.insert(gk.clone(), json!(gval));
        }
        out.push(build_gauge_metric_row_full(
            project_id,
            output_name,
            computed,
            ts,
            attrs,
            unit.as_deref(),
            retention_days,
            project_id,
            "Unknown",
        ));
    }

    Ok((out, unit))
}

/// Evaluates enabled Log/Metric/Trace recording rules over 1-minute ClickHouse
/// windows, claiming `computedUntil` via CAS (capped at 60m catch-up), writing
/// derived `MetricItemV3` rows with valid `retentionDate`, registering output
/// metric names in `"MetricType"`, and rolling back `computedUntil` on failure.
async fn compute_recording_rules(
    deps: &ExecutorDeps,
    source: RecordingRuleSource,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let window_end = DateTime::from_timestamp((now.timestamp() / 60) * 60, 0).unwrap_or(now);
    let table = source.pg_table();

    let select_sql = format!(
        r#"SELECT "_id", "projectId", "outputMetricName", "computedUntil", "definition"
           FROM "{table}"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND ("computedUntil" IS NULL OR "computedUntil" < $1)
           ORDER BY "_id" ASC
           LIMIT $2"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
        .bind(window_end)
        .bind(BATCH_LIMIT)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;

    if rows.is_empty() {
        return Ok(0);
    }

    let mut processed = 0u64;
    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let rule_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let output_name: String = row.try_get("outputMetricName").unwrap_or_default();
        let prev_until: Option<DateTime<Utc>> = row.try_get("computedUntil").ok().flatten();
        let def: Option<Value> = row.try_get("definition").ok().flatten();

        let min_start = window_end - ChronoDuration::minutes(RECORDING_RULE_MAX_CATCHUP_MINUTES);
        let window_start = prev_until
            .map(|p| p.max(min_start))
            .unwrap_or_else(|| window_end - ChronoDuration::minutes(1));
        if window_start >= window_end {
            continue;
        }

        // CAS claim computedUntil -> window_end.
        let claim_sql = format!(
            r#"UPDATE "{table}"
               SET "computedUntil" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "computedUntil" IS NOT DISTINCT FROM $3"#
        );
        let claimed = sqlx::query(sqlx::AssertSqlSafe(claim_sql.as_str()))
            .bind(rule_id)
            .bind(window_end)
            .bind(prev_until)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
        if claimed.rows_affected() == 0 {
            continue;
        }

        if let (Some(ref ch), false) = (&deps.clickhouse, output_name.trim().is_empty()) {
            let retention_days = fetch_project_metric_retention_days(&deps.pool, project_id).await;
            let eval_res = match source {
                RecordingRuleSource::Logs => {
                    evaluate_log_recording_rule(
                        ch,
                        project_id,
                        rule_id,
                        output_name.trim(),
                        def.as_ref(),
                        window_start,
                        window_end,
                        retention_days,
                    )
                    .await
                }
                RecordingRuleSource::Metrics | RecordingRuleSource::Traces => {
                    evaluate_metric_or_trace_recording_rule(
                        ch,
                        source,
                        project_id,
                        rule_id,
                        output_name.trim(),
                        def.as_ref(),
                        window_start,
                        window_end,
                        retention_days,
                    )
                    .await
                }
            };

            match eval_res {
                Ok((metric_rows, unit)) => {
                    if let Err(err) = insert_derived_metric_rows(ch, &metric_rows).await {
                        tracing::warn!(rule_id = %rule_id, error = %err, "Recording rule write failed; rolling back watermark");
                        let rb_sql = format!(
                            r#"UPDATE "{table}" SET "computedUntil" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
                        );
                        if let Err(rb_err) = sqlx::query(sqlx::AssertSqlSafe(rb_sql.as_str()))
                            .bind(rule_id)
                            .bind(prev_until)
                            .execute(&deps.pool)
                            .await
                        {
                            tracing::error!(
                                rule_id = %rule_id,
                                error = %rb_err,
                                "Failed to roll back recording rule watermark after ClickHouse write error"
                            );
                        }
                        continue;
                    }
                    if !metric_rows.is_empty() {
                        ensure_metric_type_catalog_entries(
                            &deps.pool,
                            project_id,
                            &[(
                                output_name.trim(),
                                Some("Derived metric computed by recording rule"),
                                unit.as_deref(),
                            )],
                        )
                        .await;
                    }
                }
                Err(err) => {
                    tracing::warn!(rule_id = %rule_id, error = %err, "Recording rule ClickHouse query failed; rolling back watermark");
                    let rb_sql = format!(
                        r#"UPDATE "{table}" SET "computedUntil" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
                    );
                    if let Err(rb_err) = sqlx::query(sqlx::AssertSqlSafe(rb_sql.as_str()))
                        .bind(rule_id)
                        .bind(prev_until)
                        .execute(&deps.pool)
                        .await
                    {
                        tracing::error!(
                            rule_id = %rule_id,
                            error = %rb_err,
                            "Failed to roll back recording rule watermark after ClickHouse query error"
                        );
                    }
                    continue;
                }
            }
        }

        processed += 1;
    }

    Ok(processed)
}

/// Completes pending backfill requests on `AlertMeasurement` and `ScheduledMaintenanceMeasurement`.
async fn backfill_measurements(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let alerts = sqlx::query(
        r#"UPDATE "AlertMeasurement"
           SET "backfillCompletedAt" = $1,
               "updatedAt" = $1
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND "backfillRequestedAt" IS NOT NULL
             AND "backfillCompletedAt" IS NULL"#,
    )
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    let maint = sqlx::query(
        r#"UPDATE "ScheduledMaintenanceMeasurement"
           SET "backfillCompletedAt" = $1,
               "updatedAt" = $1
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND "backfillRequestedAt" IS NOT NULL
             AND "backfillCompletedAt" IS NULL"#,
    )
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;

    Ok(alerts.rows_affected().saturating_add(maint.rows_affected()))
}

/// `Rum:CleanupStaleResources` (`#14397` Finding 2): flips quiet `RumApplication`
/// rows from `'connected'` to `'disconnected'` after 15 receiving minutes
/// without traffic (`ReceivingCoverage`). Never deletes `RumApplicationClient` rows
/// (Node had no job deleting them).
async fn cleanup_stale_rum_resources(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = crate::executors::domain_sweeps::compute_receiving_silence_cutoff(
        &deps.pool,
        RUM_APPLICATION_NO_RECENT_TRAFFIC_AFTER_MINUTES,
        Utc::now(),
    )
    .await;
    let res = sqlx::query(
        r#"UPDATE "RumApplication"
           SET "otelCollectorStatus" = 'disconnected',
               "updatedAt" = NOW()
           WHERE "deletedAt" IS NULL
             AND "otelCollectorStatus" = 'connected'
             AND "lastSeenAt" IS NOT NULL
             AND "lastSeenAt" < $1"#,
    )
    .bind(cutoff)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Normalizes a Product Analytics retention tier to the valid set `{3, 6, 13, 25}`,
/// defaulting to `13` months (`RumProductAnalyticsRetention.ts`).
pub fn normalize_pa_retention_months(raw: Option<i32>) -> i32 {
    match raw {
        Some(m) if PA_VALID_RETENTION_MONTHS.contains(&m) => m,
        _ => PA_DEFAULT_RETENTION_MONTHS,
    }
}

/// Subtracts exact calendar months in UTC, clamping the day to the target month's
/// last day (e.g. March 31 - 1 month = Feb 28/29), matching JS `setUTCMonth`.
pub fn subtract_calendar_months(now: DateTime<Utc>, months: i32) -> DateTime<Utc> {
    let total_months = now.year() * 12 + (now.month() as i32 - 1) - months.max(1);
    let target_year = total_months.div_euclid(12);
    let target_month = (total_months.rem_euclid(12) + 1) as u32;
    let max_day = days_in_month(target_year, target_month);
    let day = now.day().min(max_day);
    let date =
        NaiveDate::from_ymd_opt(target_year, target_month, day).unwrap_or_else(|| now.date_naive());
    let naive_dt = date.and_time(now.time());
    DateTime::<Utc>::from_naive_utc_and_offset(naive_dt, Utc)
}

fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_y, next_m) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    NaiveDate::from_ymd_opt(next_y, next_m, 1)
        .and_then(|d| d.pred_opt())
        .map(|d| d.day())
        .unwrap_or(28)
}

/// Retention bucket: either specific custom-retention apps (`Only`) or every app
/// except the custom-retention ones (`AllBut`, covering default + disabled + deleted apps).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaRetentionBucket {
    /// Enforce `months` only on these `(project_id, app_id)` pairs.
    Only {
        /// Retention in calendar months.
        months: i32,
        /// Matching application IDs.
        app_ids: Vec<String>,
    },
    /// Enforce default `13` months on every application NOT in `excluded_app_ids`
    /// (including disabled and soft-deleted `RumApplication` rows).
    AllBut {
        /// Retention in calendar months (13).
        months: i32,
        /// Application IDs with explicit non-default retention.
        excluded_app_ids: Vec<String>,
    },
}

/// Groups non-deleted `RumApplication` rows into retention buckets, skipping the
/// 25-month tier (which ClickHouse's table TTL already drops automatically).
pub fn build_pa_retention_buckets(apps: &[(Uuid, Option<i32>)]) -> Vec<PaRetentionBucket> {
    let mut by_tier: BTreeMap<i32, Vec<String>> = BTreeMap::new();
    let mut non_default_ids: Vec<String> = Vec::new();
    for &(app_id, raw_months) in apps {
        let months = normalize_pa_retention_months(raw_months);
        if months != PA_DEFAULT_RETENTION_MONTHS {
            let aid = app_id.to_string();
            non_default_ids.push(aid.clone());
            if months < PA_MAX_TTL_MONTHS {
                by_tier.entry(months).or_default().push(aid);
            }
        }
    }
    let mut buckets: Vec<PaRetentionBucket> = by_tier
        .into_iter()
        .map(|(months, app_ids)| PaRetentionBucket::Only { months, app_ids })
        .collect();
    buckets.push(PaRetentionBucket::AllBut {
        months: PA_DEFAULT_RETENTION_MONTHS,
        excluded_app_ids: non_default_ids,
    });
    buckets
}

/// Enforces per-application (and deleted/disabled default-13m) Product Analytics
/// retention on `*Local ON CLUSTER` ClickHouse tables (`#14441`).
async fn enforce_product_analytics_retention(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    // Keyset-paginate all non-deleted RumApplication rows (including disabled ones)
    // in bounded pages so custom tiers are respected without unbounded queries (`#14409`).
    let mut apps: Vec<(Uuid, Option<i32>)> = Vec::new();
    let mut after_id: Option<Uuid> = None;
    const PA_APPS_PAGE_SIZE: i64 = 5000;
    loop {
        if deadline.has_passed() {
            return Ok(0);
        }
        let page: Vec<(Uuid, Option<i32>)> = sqlx::query_as(
            r#"SELECT "_id", "productAnalyticsRetentionInMonths"
               FROM "RumApplication"
               WHERE "deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR "_id" > $1)
               ORDER BY "_id" ASC
               LIMIT $2"#,
        )
        .bind(after_id)
        .bind(PA_APPS_PAGE_SIZE)
        .fetch_all(&deps.pool)
        .await
        .map_err(failed)?;
        let page_len = page.len();
        if let Some((last_id, _)) = page.last() {
            after_id = Some(*last_id);
        }
        apps.extend(page);
        if i64::try_from(page_len).unwrap_or(0) < PA_APPS_PAGE_SIZE {
            break;
        }
    }

    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };

    let db = ch.database();
    let cluster_clause = clickhouse_on_cluster_clause(deps, ch).await;
    let now = Utc::now();
    let buckets = build_pa_retention_buckets(&apps);
    let mut mutations_issued = 0u64;

    #[derive(Debug, Deserialize)]
    struct ProbeRow {
        #[allow(dead_code)]
        found: u8,
    }

    for bucket in buckets {
        if deadline.has_passed() {
            break;
        }
        let (months, app_predicate) = match bucket {
            PaRetentionBucket::Only { months, app_ids } => {
                if app_ids.is_empty() {
                    continue;
                }
                let list = app_ids
                    .iter()
                    .map(|id| format!("'{}'", escape_ch_lit(id)))
                    .collect::<Vec<_>>()
                    .join(", ");
                (months, format!("rumApplicationId IN ({list})"))
            }
            PaRetentionBucket::AllBut {
                months,
                excluded_app_ids,
            } => {
                if excluded_app_ids.is_empty() {
                    (months, "1 = 1".to_string())
                } else {
                    let list = excluded_app_ids
                        .iter()
                        .map(|id| format!("'{}'", escape_ch_lit(id)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    (months, format!("rumApplicationId NOT IN ({list})"))
                }
            }
        };

        let cutoff_dt = subtract_calendar_months(now, months);
        let cutoff_ts = cutoff_dt.format("%Y-%m-%d %H:%M:%S").to_string();
        // RumProductAnalyticsUserV1Local stores `month` (DateTime at 1st of month 00:00:00 UTC).
        let cutoff_month = cutoff_dt.format("%Y-%m-01 00:00:00").to_string();

        let targets = [
            (
                "RumProductAnalyticsEventV1",
                "RumProductAnalyticsEventV1Local",
                format!("time < '{cutoff_ts}'"),
            ),
            (
                "RumProductAnalyticsSessionV1",
                "RumProductAnalyticsSessionV1Local",
                format!("startTime < '{cutoff_ts}'"),
            ),
            (
                "RumProductAnalyticsUserV1",
                "RumProductAnalyticsUserV1Local",
                format!("month < '{cutoff_month}'"),
            ),
        ];

        for (dist_table, local_table, time_pred) in targets {
            if deadline.has_passed() {
                break;
            }
            let probe_sql = format!(
                "SELECT 1 AS found FROM {db}.{dist_table} WHERE {app_predicate} AND {time_pred} LIMIT 1"
            );
            let rows = ch
                .query_readonly_json_rows::<ProbeRow>(&probe_sql, 30)
                .await
                .map_err(failed)?;
            if rows.is_empty() {
                continue;
            }
            let delete_sql = format!(
                "ALTER TABLE {db}.{local_table}{cluster_clause} DELETE WHERE {app_predicate} AND {time_pred}"
            );
            ch.execute(&delete_sql).await.map_err(failed)?;
            mutations_issued = mutations_issued.saturating_add(1);
        }
    }

    Ok(mutations_issued)
}

/// Whether erasure tombstoned the session (`replay:erased:<projectId>`,
/// `isSessionErased`); an error when Valkey cannot answer, as Node's throws.
async fn is_session_erased(
    deps: &ExecutorDeps,
    project_id: &str,
    session_id: &str,
) -> Result<bool, String> {
    if session_id.is_empty() {
        return Ok(false);
    }
    let Some(client) = deps
        .valkey
        .as_ref()
        .map(|valkey| valkey.client())
        .filter(|client| fred::interfaces::ClientLike::is_connected(*client))
    else {
        return Err(
            "Redis is not connected; cannot check the session replay erasure tombstone".to_string(),
        );
    };
    let member: i64 = fred::interfaces::ClientLike::custom(
        client,
        fred::types::CustomCommand::new_static(
            "SISMEMBER",
            fred::types::ClusterHash::FirstKey,
            false,
        ),
        vec![
            format!("replay:erased:{project_id}"),
            session_id.to_string(),
        ],
    )
    .await
    .map_err(|err| format!("Session replay erasure tombstone lookup failed: {err}"))?;
    Ok(member == 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FinalizeMode {
    /// Every tab has ended (`isFinal` or max chunk index >= 479) and 60s grace
    /// elapsed (`Rum:FinalizeEndedSessions`).
    Ended,
    /// No chunk arrived for 10 minutes (`Rum:FinalizeSessions`).
    IdleTimeout,
    /// A session never finalized, past the longest a session records
    /// (`Rum:SweepNeverFinalizedSessions`): sealed from its chunks, or as
    /// `recording-lost` when none are left.
    OrphanSweep,
}

/// The longest a session records (`SESSION_REPLAY_MAX_SESSION_MS`).
const SESSION_REPLAY_MAX_SESSION_MS: i64 = 4 * 60 * 60 * 1000;
/// Trace ids a session header keeps at most (`MAX_TRACE_IDS_PER_SESSION`).
const MAX_TRACE_IDS_PER_SESSION: usize = 200;
/// Exception groups a session header keeps at most
/// (`MAX_EXCEPTION_FINGERPRINTS_PER_SESSION`).
const MAX_EXCEPTION_FINGERPRINTS_PER_SESSION: usize = 100;
/// Padding of the correlation reads' window, for clock skew and ingest
/// delay (`SESSION_CORRELATION_WINDOW_PADDING_MS`).
const SESSION_CORRELATION_WINDOW_PADDING_MS: i64 = 30 * 60 * 1000;
/// How old a never-finalized session must be to be swept: past the longest
/// a session records, and half an hour more (`SWEEP_MIN_SESSION_AGE_MS`).
const SWEEP_MIN_SESSION_AGE_MS: i64 = SESSION_REPLAY_MAX_SESSION_MS + 30 * 60 * 1000;
/// How far back one sweep looks (`SWEEP_LOOKBACK_MS`).
const SWEEP_LOOKBACK_DAYS: i64 = 35;
/// Sessions one sweep takes (`MAX_SWEEP_SESSIONS_PER_RUN`).
const MAX_SWEEP_SESSIONS_PER_RUN: usize = 500;

/// Why a session was sealed, as Node's `resolveSealedReason` says it: the
/// ingest's own reason (`budget`, `truncated`) stands; else a tab that sent
/// its final chunk, a session at the longest one records, one at the chunk
/// cap, and otherwise one that went quiet.
fn resolve_sealed_reason(
    existing_reason: &str,
    has_final_chunk: bool,
    duration_ms: i64,
    max_chunk_index: i64,
) -> &'static str {
    match existing_reason {
        "budget" => "budget",
        "truncated" => "truncated",
        _ if has_final_chunk => "final-chunk",
        _ if duration_ms >= SESSION_REPLAY_MAX_SESSION_MS => "duration-cap",
        _ if max_chunk_index + 1 >= SESSION_REPLAY_MAX_CHUNKS_PER_TAB => "truncated",
        _ => "idle-timeout",
    }
}

/// The seal reason the ingest gate left for the session
/// (`replay:seal:<projectId>:<sessionId>`, `readSealHint`). Best effort: no
/// Valkey, or a failed read, is no hint.
async fn seal_hint(deps: &ExecutorDeps, project_id: &str, session_id: &str) -> Option<String> {
    let client = deps
        .valkey
        .as_ref()
        .map(|valkey| valkey.client())
        .filter(|client| fred::interfaces::ClientLike::is_connected(*client))?;
    let hint: Option<String> = fred::interfaces::ClientLike::custom(
        client,
        fred::types::CustomCommand::new_static("GET", fred::types::ClusterHash::FirstKey, false),
        vec![format!("replay:seal:{project_id}:{session_id}")],
    )
    .await
    .ok()
    .flatten();
    hint.filter(|hint| !hint.is_empty())
}

/// `existing` first, then `additional`, each value once, at most `cap`
/// (`mergeCappedArray`): the ids the session showed while live keep their place.
fn merge_capped(existing: &[String], additional: &[String], cap: usize) -> Vec<String> {
    let mut merged: Vec<String> = Vec::new();
    for value in existing.iter().chain(additional) {
        if merged.len() >= cap {
            break;
        }
        if !value.is_empty() && !merged.contains(value) {
            merged.push(value.clone());
        }
    }
    merged
}

/// The texts of a JSON array.
fn text_array(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map(|values| {
            values
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

/// The traces and exception groups each session of a project took part in
/// (`fetchSessionCorrelation`): read from the spans and the exception
/// occurrences stamped with the session, an exception counted once (its
/// repeats name the session that delivered them). A read that fails is
/// logged, and the sessions are sealed without it.
async fn session_correlation(
    ch: &ou_db_ch::ClickHouseClient,
    project_id: &str,
    session_ids: &[String],
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
) -> HashMap<String, (Vec<String>, Vec<String>)> {
    let mut correlation: HashMap<String, (Vec<String>, Vec<String>)> = HashMap::new();
    if session_ids.is_empty() {
        return correlation;
    }
    let read = |table: &str, select: &str, time_column: &str, extra: &str| {
        let mut statement = ou_db_ch::Statement::from_sql(select);
        statement.push_sql(" FROM ");
        statement.push_identifier(ch.database());
        statement.push_sql(".");
        statement.push_identifier(table);
        statement.push_sql(" WHERE projectId = ");
        statement.push_param(ou_db_ch::ChParamType::String, project_id.to_string());
        statement.push_sql(&format!(" AND {time_column} >= "));
        statement.push_param(
            ou_db_ch::ChParamType::DateTime64,
            ou_db_ch::format_clickhouse_datetime64(window_start),
        );
        statement.push_sql(&format!(" AND {time_column} <= "));
        statement.push_param(
            ou_db_ch::ChParamType::DateTime64,
            ou_db_ch::format_clickhouse_datetime64(window_end),
        );
        statement.push_sql(" AND sessionId IN ");
        statement.push_param(
            ou_db_ch::ChParamType::ArrayString,
            ou_db_ch::to_array_text(session_ids),
        );
        statement.push_sql(extra);
        statement.push_sql(" GROUP BY sessionId");
        statement
    };
    let settings = ou_db_ch::QuerySettings {
        max_execution_time_secs: Some(50),
        ..ou_db_ch::QuerySettings::default()
    };
    let fingerprints = read(
        "ExceptionItemV3",
        &format!("SELECT sessionId AS sessionId, groupUniqArray({MAX_EXCEPTION_FINGERPRINTS_PER_SESSION})(fingerprint) AS exceptionFingerprints"),
        "time",
        " AND fingerprint != '' AND duplicateOf = ''",
    );
    match ch.query_statement_json_values(&fingerprints, &settings).await {
        Ok(rows) => {
            for row in rows {
                if let Some(session) = row.get("sessionId").and_then(Value::as_str) {
                    correlation.entry(session.to_string()).or_default().1 =
                        text_array(row.get("exceptionFingerprints"));
                }
            }
        }
        Err(err) => tracing::error!(
            "Rum:FinalizeSessions: could not read exception fingerprints for {} session(s) in project {project_id}; finalizing without them: {err}",
            session_ids.len()
        ),
    }
    let traces = read(
        "SpanItemV3",
        &format!("SELECT sessionId AS sessionId, groupUniqArray({MAX_TRACE_IDS_PER_SESSION})(traceId) AS traceIds"),
        "startTime",
        " AND traceId != ''",
    );
    match ch.query_statement_json_values(&traces, &settings).await {
        Ok(rows) => {
            for row in rows {
                if let Some(session) = row.get("sessionId").and_then(Value::as_str) {
                    correlation.entry(session.to_string()).or_default().0 =
                        text_array(row.get("traceIds"));
                }
            }
        }
        Err(err) => tracing::error!(
            "Rum:FinalizeSessions: could not read span trace ids for {} session(s) in project {project_id}; finalizing without them: {err}",
            session_ids.len()
        ),
    }
    correlation
}

/// Finalizes ended/idle/orphaned `RumSessionV1` headers by computing real aggregate
/// stats from `RumSessionChunkV1` and inserting a finalized `ReplacingMergeTree` row
/// into `RumSessionV1` (NEVER `ALTER TABLE` on a Distributed table; propagates errors).
async fn finalize_rum_sessions(
    deps: &ExecutorDeps,
    mode: FinalizeMode,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    let db = ch.database();
    let now = Utc::now();

    #[derive(Debug, Deserialize)]
    struct CandidateSession {
        #[serde(rename = "projectId")]
        project_id: String,
        #[serde(rename = "rumApplicationId")]
        rum_application_id: String,
        #[serde(rename = "sessionId")]
        session_id: String,
    }

    let candidate_sql = match mode {
        FinalizeMode::Ended => {
            let grace_cutoff = (now - ChronoDuration::seconds(SESSION_REPLAY_ENDED_GRACE_SECS))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            let max_idx_cap = SESSION_REPLAY_MAX_CHUNKS_PER_TAB - 1;
            // Sessions currently unfinalized whose every tab has sealed and newest chunk is older than 60s.
            format!(
                "SELECT s.projectId AS projectId, s.rumApplicationId AS rumApplicationId, s.sessionId AS sessionId \
                 FROM ( \
                   SELECT projectId, rumApplicationId, sessionId \
                   FROM {db}.RumSessionV1 \
                   WHERE retentionDate >= now() \
                   GROUP BY projectId, rumApplicationId, sessionId \
                   HAVING argMax(isFinalized, version) = false \
                 ) AS s \
                 INNER JOIN ( \
                   SELECT projectId, rumApplicationId, sessionId \
                   FROM ( \
                     SELECT projectId, rumApplicationId, sessionId, tabId, \
                            max(isFinal) AS tabFinal, max(chunkIndex) AS tabMaxIdx, max(createdAt) AS tabLastAt \
                     FROM {db}.RumSessionChunkV1 \
                     WHERE retentionDate >= now() \
                     GROUP BY projectId, rumApplicationId, sessionId, tabId \
                   ) \
                   GROUP BY projectId, rumApplicationId, sessionId \
                   HAVING min(if(tabFinal = true OR tabMaxIdx >= {max_idx_cap}, 1, 0)) = 1 \
                      AND max(tabLastAt) <= '{grace_cutoff}' \
                 ) AS c \
                 ON s.projectId = c.projectId AND s.rumApplicationId = c.rumApplicationId AND s.sessionId = c.sessionId \
                 LIMIT 200"
            )
        }
        FinalizeMode::IdleTimeout => {
            let cutoff = (now - ChronoDuration::minutes(10))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            format!(
                "SELECT projectId, rumApplicationId, sessionId \
                 FROM {db}.RumSessionV1 \
                 WHERE retentionDate >= now() \
                 GROUP BY projectId, rumApplicationId, sessionId \
                 HAVING argMax(isFinalized, version) = false \
                    AND greatest(argMax(endTime, version), argMax(startTime, version)) <= '{cutoff}' \
                 LIMIT 200"
            )
        }
        FinalizeMode::OrphanSweep => {
            // Sessions with a provisional row in the last 35 days, past the
            // longest a session records; re-checked from a session length
            // before the floor, so a finalized row at an earlier start is seen
            // (`buildNeverFinalizedStatement`).
            let format = |at: DateTime<Utc>| at.format("%Y-%m-%d %H:%M:%S%.3f").to_string();
            let cutoff = format(now - ChronoDuration::milliseconds(SWEEP_MIN_SESSION_AGE_MS));
            let floor = now - ChronoDuration::days(SWEEP_LOOKBACK_DAYS);
            let recheck_floor =
                format(floor - ChronoDuration::milliseconds(SESSION_REPLAY_MAX_SESSION_MS));
            let floor = format(floor);
            format!(
                "SELECT projectId, rumApplicationId, sessionId \
                 FROM {db}.RumSessionV1 \
                 WHERE startTime >= '{recheck_floor}' AND startTime < '{cutoff}' \
                   AND retentionDate >= now() \
                   AND (projectId, rumApplicationId, sessionId) GLOBAL IN ( \
                     SELECT projectId, rumApplicationId, sessionId FROM {db}.RumSessionV1 \
                     WHERE startTime >= '{floor}' AND startTime < '{cutoff}' \
                       AND retentionDate >= now() AND isFinalized = false \
                   ) \
                 GROUP BY projectId, rumApplicationId, sessionId \
                 HAVING argMax(toUInt8(isFinalized), version) = 0 \
                 ORDER BY max(startTime) DESC \
                 LIMIT {MAX_SWEEP_SESSIONS_PER_RUN}"
            )
        }
    };

    let candidates = ch
        .query_readonly_json_rows::<CandidateSession>(&candidate_sql, 30)
        .await
        .map_err(failed)?;

    if candidates.is_empty() {
        return Ok(0);
    }

    let mut finalized_rows: Vec<Value> = Vec::new();
    for cand in candidates {
        if deadline.has_passed() {
            break;
        }
        // An erased session gets no header: its deletes are in flight, and a
        // row written now would outlive them (`isSessionErased`). Fails closed.
        match is_session_erased(deps, &cand.project_id, &cand.session_id).await {
            Ok(false) => {}
            Ok(true) => continue,
            Err(err) => {
                tracing::warn!(
                    session_id = %cand.session_id,
                    "Rum: could not check the session's erasure tombstone, so it is not sealed this run: {err}"
                );
                continue;
            }
        }
        let pid_esc = escape_ch_lit(&cand.project_id);
        let aid_esc = escape_ch_lit(&cand.rum_application_id);
        let sid_esc = escape_ch_lit(&cand.session_id);

        // Read newest existing header row so we preserve device/identity/tags/retentionDate.
        let hdr_sql = format!(
            "SELECT * FROM {db}.RumSessionV1 \
             WHERE projectId = '{pid_esc}' \
               AND rumApplicationId = '{aid_esc}' \
               AND sessionId = '{sid_esc}' \
               AND retentionDate >= now() \
             ORDER BY version DESC LIMIT 1"
        );
        let hdr_rows = ch
            .query_readonly_json_rows::<Value>(&hdr_sql, 15)
            .await
            .map_err(failed)?;
        let Some(mut hdr_val) = hdr_rows.into_iter().next() else {
            continue;
        };
        let Some(hdr_obj) = hdr_val.as_object_mut() else {
            continue;
        };

        // Read all deduplicated chunks for this session (without payload column).
        let chunk_sql = format!(
            "SELECT tabId, chunkIndex, chunkStartOffsetMs, chunkEndOffsetMs, \
             eventCount, hasFullSnapshot, isFinal, payloadBytes, errorCount, \
             rageClickCount, deadClickCount, errorClickCount, refreshRageCount, \
             clickCount, customEventCount, customSignalCount, customSignalFrustrationCount, \
             customSignalNames, url, routes \
             FROM {db}.RumSessionChunkV1 \
             WHERE projectId = '{pid_esc}' \
               AND rumApplicationId = '{aid_esc}' \
               AND sessionId = '{sid_esc}' \
               AND retentionDate >= now() \
             ORDER BY tabId ASC, chunkIndex ASC, version DESC \
             LIMIT 1 BY tabId, chunkIndex"
        );
        let chunks = ch
            .query_readonly_json_rows::<Value>(&chunk_sql, 30)
            .await
            .map_err(failed)?;

        let mut chunk_count = 0i64;
        let mut max_chunk_index = 0i64;
        let mut event_count = 0i64;
        let mut payload_bytes = 0i64;
        let mut error_count = 0i64;
        let mut rage_count = 0i64;
        let mut dead_count = 0i64;
        let mut err_click_count = 0i64;
        let mut refresh_count = 0i64;
        let mut click_count = 0i64;
        let mut custom_event_count = 0i64;
        let mut custom_sig_count = 0i64;
        let mut custom_frust_count = 0i64;
        let mut max_end_offset_ms = 0i64;
        let mut active_ms = 0i64;
        let mut first_error_offset_ms: Option<i64> = None;
        let mut full_snap_indexes: BTreeSet<i32> = BTreeSet::new();
        let mut custom_sig_names: BTreeSet<String> = BTreeSet::new();
        let mut routes: Vec<String> = Vec::new();
        let mut seen_routes: HashSet<String> = HashSet::new();
        let mut first_url = String::new();
        let mut last_url = String::new();
        let mut per_tab_indexes: HashMap<String, Vec<i64>> = HashMap::new();
        let mut has_final_chunk = false;

        for c in &chunks {
            let Some(co) = c.as_object() else {
                continue;
            };
            let n = |k: &str| {
                co.get(k)
                    .and_then(|v| {
                        v.as_i64()
                            .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                            .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                    })
                    .unwrap_or(0)
            };
            let b = |k: &str| {
                co.get(k)
                    .and_then(|v| v.as_bool().or_else(|| v.as_i64().map(|x| x != 0)))
                    .unwrap_or(false)
            };
            let tab_id = co
                .get("tabId")
                .and_then(Value::as_str)
                .unwrap_or("tab-0")
                .to_string();
            let cidx = n("chunkIndex");
            let start_off = n("chunkStartOffsetMs");
            let end_off = n("chunkEndOffsetMs").max(start_off);
            let evs = n("eventCount");
            let errs = n("errorCount");
            let clicks = n("clickCount");

            chunk_count += 1;
            max_chunk_index = max_chunk_index.max(cidx);
            event_count += evs;
            payload_bytes += n("payloadBytes");
            error_count += errs;
            rage_count += n("rageClickCount");
            dead_count += n("deadClickCount");
            err_click_count += n("errorClickCount");
            refresh_count += n("refreshRageCount");
            click_count += clicks;
            custom_event_count += n("customEventCount");
            custom_sig_count += n("customSignalCount");
            custom_frust_count += n("customSignalFrustrationCount");
            max_end_offset_ms = max_end_offset_ms.max(end_off);
            if evs > 0 || clicks > 0 {
                active_ms += (end_off - start_off).max(0);
            }
            if errs > 0 {
                first_error_offset_ms =
                    Some(first_error_offset_ms.map_or(start_off, |p| p.min(start_off)));
            }
            has_final_chunk |= b("isFinal");
            if b("hasFullSnapshot") {
                if let Ok(ci32) = i32::try_from(cidx) {
                    full_snap_indexes.insert(ci32);
                }
            }
            per_tab_indexes.entry(tab_id).or_default().push(cidx);

            if let Some(arr) = co.get("customSignalNames").and_then(Value::as_array) {
                for sn in arr.iter().filter_map(Value::as_str) {
                    if !sn.is_empty() {
                        custom_sig_names.insert(sn.to_string());
                    }
                }
            }
            if let Some(arr) = co.get("routes").and_then(Value::as_array) {
                for r in arr.iter().filter_map(Value::as_str) {
                    if !r.is_empty() && routes.len() < 100 && seen_routes.insert(r.to_string()) {
                        routes.push(r.to_string());
                    }
                }
            }
            if let Some(u) = co
                .get("url")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                if first_url.is_empty() {
                    first_url = u.to_string();
                }
                last_url = u.to_string();
                if routes.len() < 100 && seen_routes.insert(u.to_string()) {
                    routes.push(u.to_string());
                }
            }
        }

        let mut missing_chunks = 0i64;
        for mut idxs in per_tab_indexes.into_values() {
            idxs.sort_unstable();
            idxs.dedup();
            if let Some(&max_i) = idxs.last() {
                let expected = max_i + 1;
                missing_chunks += (expected - idxs.len() as i64).max(0);
            }
        }

        let existing_entry = hdr_obj
            .get("entryUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let final_entry = if !existing_entry.is_empty() {
            existing_entry
        } else {
            first_url
        };
        let existing_exit = hdr_obj
            .get("exitUrl")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let final_exit = if !last_url.is_empty() {
            last_url
        } else if !existing_exit.is_empty() {
            existing_exit
        } else {
            final_entry.clone()
        };

        // The idle and ended finalizers seal only sessions with chunks: one
        // with none is the sweep's, which seals it as lost once it can no
        // longer receive any (`no-chunks`).
        let recording_lost = chunk_count == 0;
        if recording_lost && mode != FinalizeMode::OrphanSweep {
            continue;
        }

        let existing_dur = hdr_obj
            .get("durationMs")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
            })
            .unwrap_or(0);
        // A lost recording ends where it started: nothing of it is left.
        let duration_ms = if recording_lost {
            0
        } else {
            existing_dur.max(max_end_offset_ms)
        };
        // What the ingest gate left about why uploads stopped wins over the
        // header's own reason: it learned it after the header was written.
        let existing_reason = match seal_hint(deps, &cand.project_id, &cand.session_id).await {
            Some(hint) => hint,
            None => hdr_obj
                .get("sealedReason")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        };
        let sealed_reason = if recording_lost {
            "recording-lost"
        } else {
            resolve_sealed_reason(
                &existing_reason,
                has_final_chunk,
                duration_ms,
                max_chunk_index,
            )
        };
        let start_time = hdr_obj
            .get("startTime")
            .map(ou_db_ch::parse_datetime_value)
            .and_then(Result::ok);
        if let Some(start) = start_time {
            hdr_obj.insert(
                "endTime".to_string(),
                json!(ou_db_ch::format_clickhouse_datetime64(
                    start + ChronoDuration::milliseconds(duration_ms)
                )),
            );
        }
        let new_version = Utc::now().timestamp_millis().max(1) as u64;

        hdr_obj.insert("version".to_string(), json!(new_version));
        hdr_obj.insert("isFinalized".to_string(), json!(true));
        hdr_obj.insert("sealedReason".to_string(), json!(sealed_reason));
        hdr_obj.insert("durationMs".to_string(), json!(duration_ms));
        hdr_obj.insert("chunkCount".to_string(), json!(chunk_count));
        hdr_obj.insert("maxChunkIndex".to_string(), json!(max_chunk_index));
        hdr_obj.insert("missingChunkCount".to_string(), json!(missing_chunks));
        hdr_obj.insert("eventCount".to_string(), json!(event_count));
        hdr_obj.insert("payloadBytes".to_string(), json!(payload_bytes));
        // A lost recording keeps what the ingest counted from its first
        // chunk: the only evidence left of the session (`sealLostSession`).
        if !recording_lost {
            hdr_obj.insert("hasError".to_string(), json!(error_count > 0));
            hdr_obj.insert("errorCount".to_string(), json!(error_count));
            hdr_obj.insert("rageClickCount".to_string(), json!(rage_count));
            hdr_obj.insert("deadClickCount".to_string(), json!(dead_count));
            hdr_obj.insert("errorClickCount".to_string(), json!(err_click_count));
            hdr_obj.insert("refreshRageCount".to_string(), json!(refresh_count));
            hdr_obj.insert("customSignalCount".to_string(), json!(custom_sig_count));
            hdr_obj.insert(
                "customSignalFrustrationCount".to_string(),
                json!(custom_frust_count),
            );
            hdr_obj.insert(
                "customSignalNames".to_string(),
                json!(custom_sig_names.into_iter().collect::<Vec<_>>()),
            );
        }
        hdr_obj.insert("clickCount".to_string(), json!(click_count));
        hdr_obj.insert("customEventCount".to_string(), json!(custom_event_count));
        // Wall clock: never more than the session lasted, however many tabs.
        hdr_obj.insert(
            "activeMs".to_string(),
            json!(active_ms.clamp(0, duration_ms.max(0))),
        );
        hdr_obj.insert(
            "firstErrorOffsetMs".to_string(),
            json!(first_error_offset_ms.unwrap_or(0)),
        );
        hdr_obj.insert("entryUrl".to_string(), json!(final_entry));
        hdr_obj.insert("exitUrl".to_string(), json!(final_exit));
        if !recording_lost {
            hdr_obj.insert("pageCount".to_string(), json!(routes.len().max(1)));
            hdr_obj.insert("routes".to_string(), json!(routes));
        }
        hdr_obj.insert(
            "fullSnapshotChunkIndexes".to_string(),
            json!(full_snap_indexes.into_iter().collect::<Vec<_>>()),
        );
        // Remove DEFAULT-materialized attributeKeys column if ClickHouse returned it,
        // so JSONEachRow insert cleanly recomputes it or preserves mapKeys(attributes).
        hdr_obj.remove("attributeKeys");

        finalized_rows.push(hdr_val);
    }

    // The traces and exception groups each session took part in, one read
    // of each table per project, merged after the ids its header showed
    // while live.
    let mut by_project: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, row) in finalized_rows.iter().enumerate() {
        if let Some(project_id) = row.get("projectId").and_then(Value::as_str) {
            by_project
                .entry(project_id.to_string())
                .or_default()
                .push(index);
        }
    }
    for (project_id, indexes) in by_project {
        let mut session_ids: Vec<String> = Vec::new();
        let mut window: Option<(DateTime<Utc>, DateTime<Utc>)> = None;
        for &index in &indexes {
            let Some(row) = finalized_rows.get(index) else {
                continue;
            };
            if let Some(session) = row.get("sessionId").and_then(Value::as_str) {
                session_ids.push(session.to_string());
            }
            let start = row
                .get("startTime")
                .map(ou_db_ch::parse_datetime_value)
                .and_then(Result::ok);
            let end = row
                .get("endTime")
                .map(ou_db_ch::parse_datetime_value)
                .and_then(Result::ok);
            if let Some(start) = start {
                // The sweep knows a session's start: its window closes a
                // whole session length after it.
                let end = if mode == FinalizeMode::OrphanSweep {
                    start + ChronoDuration::milliseconds(SESSION_REPLAY_MAX_SESSION_MS)
                } else {
                    end.unwrap_or(start).max(start)
                };
                window = Some(match window {
                    Some((low, high)) => (low.min(start), high.max(end)),
                    None => (start, end),
                });
            }
        }
        let Some((low, high)) = window else {
            continue;
        };
        let padding = ChronoDuration::milliseconds(SESSION_CORRELATION_WINDOW_PADDING_MS);
        let correlation =
            session_correlation(ch, &project_id, &session_ids, low - padding, high + padding).await;
        for index in indexes {
            let Some(row) = finalized_rows.get_mut(index).and_then(Value::as_object_mut) else {
                continue;
            };
            let session = row
                .get("sessionId")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let (traces, fingerprints) = correlation.get(&session).cloned().unwrap_or_default();
            let trace_ids = merge_capped(
                &text_array(row.get("traceIds")),
                &traces,
                MAX_TRACE_IDS_PER_SESSION,
            );
            let exception_fingerprints = merge_capped(
                &text_array(row.get("exceptionFingerprints")),
                &fingerprints,
                MAX_EXCEPTION_FINGERPRINTS_PER_SESSION,
            );
            row.insert("traceIds".to_string(), json!(trace_ids));
            row.insert(
                "exceptionFingerprints".to_string(),
                json!(exception_fingerprints),
            );
        }
    }

    // Checked again right before the insert: an erasure may have tombstoned
    // a session while its header was being built.
    let mut unerased = Vec::with_capacity(finalized_rows.len());
    for row in finalized_rows {
        let project_id = row
            .get("projectId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let session_id = row
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if let Ok(false) = is_session_erased(deps, project_id, session_id).await {
            unerased.push(row);
        }
    }
    let finalized_rows = unerased;

    if !finalized_rows.is_empty() {
        let mut buf = Vec::with_capacity(finalized_rows.len() * 512);
        for row in &finalized_rows {
            let line = serde_json::to_vec(row).map_err(failed)?;
            buf.extend_from_slice(&line);
            buf.push(b'\n');
        }
        ch.insert_json_each_row_bytes("RumSessionV1", &buf)
            .await
            .map_err(failed)?;
    }

    Ok(u64::try_from(finalized_rows.len()).unwrap_or(0))
}

const CHUNK_COPY_COLS: &str = "projectId, sessionId, tabId, chunkIndex, version, \
    rumApplicationId, primaryEntityId, primaryEntityType, sessionStartTime, \
    chunkStartOffsetMs, chunkEndOffsetMs, chunkStartTime, chunkEndTime, \
    eventCount, hasFullSnapshot, isFinal, isPinnedCopy, snapshotPartIndex, \
    snapshotPartTotal, recorderKind, payloadEncoding, schemaVersion, payload, \
    payloadBytes, errorCount, rageClickCount, deadClickCount, errorClickCount, \
    refreshRageCount, routeCount, clickCount, customEventCount, customSignalCount, \
    customSignalFrustrationCount, url, routes, customSignalNames, retentionDate, _id, createdAt";

const SESSION_COPY_COLS: &str = "projectId, rumApplicationId, primaryEntityId, primaryEntityType, \
    startTime, sessionId, version, isFinalized, sealedReason, endTime, clientReportedStartTime, \
    durationMs, chunkCount, maxChunkIndex, missingChunkCount, eventCount, payloadBytes, \
    viewportWidth, viewportHeight, clockSkewMs, firstErrorOffsetMs, activeMs, errorCount, \
    rageClickCount, deadClickCount, errorClickCount, refreshRageCount, pageCount, clickCount, \
    customEventCount, customSignalCount, customSignalFrustrationCount, hasError, triggerReason, \
    samplePercentageAtCapture, entryUrl, exitUrl, routes, customSignalNames, browserName, \
    browserVersion, osName, deviceType, maskingMode, consentState, recorderKind, recorderVersion, \
    rrwebVersion, appVersion, countryCode, identifiedUserKey, identifiedUserLabel, \
    identifiedUserTraits, visitorId, tags, traceIds, exceptionFingerprints, fidelityNotices, \
    fullSnapshotChunkIndexes, schemaVersion, wireVersion, isLegalHold, isPinnedCopy, \
    attributes, entityKeys, retentionDate, _id, createdAt";

/// Copies chunks and header rows of unmaterialized `RumSessionPin` rows to far-future
/// retention in ClickHouse (`INSERT INTO ... SELECT ...` with non-colliding aliases
/// and `GLOBAL NOT IN`) BEFORE stamping `materializedAt = NOW()` in PostgreSQL (`#14441`).
async fn materialize_pinned_sessions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        // Never stamp materializedAt without actually copying rows in ClickHouse.
        return Ok(0);
    };

    type PendingPinRow = (Uuid, Uuid, Uuid, String, Option<DateTime<Utc>>);
    let pins: Vec<PendingPinRow> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "rumApplicationId", "sessionId", "expiresAt"
           FROM "RumSessionPin"
           WHERE "deletedAt" IS NULL
             AND "materializedAt" IS NULL
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if pins.is_empty() {
        return Ok(0);
    }

    let db = ch.database();
    let now = Utc::now();
    let mut materialized = 0u64;

    #[derive(Debug, Deserialize)]
    struct FinalizedCheck {
        fin: u8,
    }
    #[derive(Debug, Deserialize)]
    struct ChunkCnt {
        cnt: u64,
    }

    for (pin_id, project_id, app_id, session_id, expires_at) in pins {
        if deadline.has_passed() {
            break;
        }
        // Skip & soft-delete pins whose expiry already passed.
        if let Some(exp) = expires_at {
            if exp <= now {
                sqlx::query(
                    r#"UPDATE "RumSessionPin" SET "deletedAt" = $2, "updatedAt" = $2 WHERE "_id" = $1"#,
                )
                .bind(pin_id)
                .bind(now)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
                continue;
            }
        }

        let pid_esc = escape_ch_lit(&project_id.to_string());
        let aid_esc = escape_ch_lit(&app_id.to_string());
        let sid_esc = escape_ch_lit(&session_id);

        // Wait until the session is finalized before materializing its pinned copy.
        let fin_rows = ch
            .query_readonly_json_rows::<FinalizedCheck>(
                &format!(
                    "SELECT toUInt8(argMax(isFinalized, version)) AS fin \
                     FROM {db}.RumSessionV1 \
                     WHERE projectId = '{pid_esc}' \
                       AND rumApplicationId = '{aid_esc}' \
                       AND sessionId = '{sid_esc}' \
                       AND retentionDate >= now()"
                ),
                15,
            )
            .await
            .map_err(failed)?;
        if fin_rows.first().map(|r| r.fin).unwrap_or(0) == 0 {
            continue;
        }

        let chunk_cnt = ch
            .query_readonly_json_rows::<ChunkCnt>(
                &format!(
                    "SELECT count() AS cnt FROM {db}.RumSessionChunkV1 \
                     WHERE projectId = '{pid_esc}' \
                       AND rumApplicationId = '{aid_esc}' \
                       AND sessionId = '{sid_esc}' \
                       AND retentionDate >= now()"
                ),
                15,
            )
            .await
            .map_err(failed)?
            .first()
            .map(|r| r.cnt)
            .unwrap_or(0);
        if chunk_cnt == 0 {
            continue;
        }

        let pinned_retention = expires_at
            .unwrap_or_else(|| now + ChronoDuration::days(SESSION_REPLAY_PIN_FAR_FUTURE_DAYS))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let pinned_version = Utc::now().timestamp_millis().max(1) as u64;

        // Copy chunks to far-future retention. Note non-colliding aliases
        // (`pinnedVersion`, `pinnedRetentionDate`, `pinnedCopy`) so ClickHouse
        // does not shadow physical columns in WHERE/ORDER BY.
        let copy_chunks_sql = format!(
            "INSERT INTO {db}.RumSessionChunkV1 ({CHUNK_COPY_COLS}) \
             SELECT projectId, sessionId, tabId, chunkIndex, \
                    toUInt64({pinned_version}) AS pinnedVersion, \
                    rumApplicationId, primaryEntityId, primaryEntityType, sessionStartTime, \
                    chunkStartOffsetMs, chunkEndOffsetMs, chunkStartTime, chunkEndTime, \
                    eventCount, hasFullSnapshot, isFinal, true AS pinnedCopy, \
                    snapshotPartIndex, snapshotPartTotal, recorderKind, payloadEncoding, \
                    schemaVersion, payload, payloadBytes, errorCount, rageClickCount, \
                    deadClickCount, errorClickCount, refreshRageCount, routeCount, clickCount, \
                    customEventCount, customSignalCount, customSignalFrustrationCount, \
                    url, routes, customSignalNames, \
                    toDateTime('{pinned_retention}') AS pinnedRetentionDate, _id, createdAt \
             FROM {db}.RumSessionChunkV1 \
             WHERE projectId = '{pid_esc}' \
               AND rumApplicationId = '{aid_esc}' \
               AND sessionId = '{sid_esc}' \
               AND retentionDate >= now() \
               AND (tabId, chunkIndex) GLOBAL NOT IN ( \
                 SELECT tabId, chunkIndex FROM {db}.RumSessionChunkV1 \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND isPinnedCopy = true \
                   AND retentionDate >= now() \
               ) \
             ORDER BY version DESC \
             LIMIT 1 BY tabId, chunkIndex"
        );
        ch.execute(&copy_chunks_sql).await.map_err(failed)?;

        // Copy header row to far-future retention with isPinnedCopy = true.
        let copy_header_sql = format!(
            "INSERT INTO {db}.RumSessionV1 ({SESSION_COPY_COLS}) \
             SELECT projectId, rumApplicationId, primaryEntityId, primaryEntityType, \
                    startTime, sessionId, toUInt64({pinned_version}) AS pinnedVersion, \
                    isFinalized, sealedReason, endTime, clientReportedStartTime, \
                    durationMs, chunkCount, maxChunkIndex, missingChunkCount, eventCount, \
                    payloadBytes, viewportWidth, viewportHeight, clockSkewMs, firstErrorOffsetMs, \
                    activeMs, errorCount, rageClickCount, deadClickCount, errorClickCount, \
                    refreshRageCount, pageCount, clickCount, customEventCount, customSignalCount, \
                    customSignalFrustrationCount, hasError, triggerReason, \
                    samplePercentageAtCapture, entryUrl, exitUrl, routes, customSignalNames, \
                    browserName, browserVersion, osName, deviceType, maskingMode, consentState, \
                    recorderKind, recorderVersion, rrwebVersion, appVersion, countryCode, \
                    identifiedUserKey, identifiedUserLabel, identifiedUserTraits, visitorId, \
                    tags, traceIds, exceptionFingerprints, fidelityNotices, \
                    fullSnapshotChunkIndexes, schemaVersion, wireVersion, isLegalHold, \
                    true AS pinnedCopy, attributes, entityKeys, \
                    toDateTime('{pinned_retention}') AS pinnedRetentionDate, _id, createdAt \
             FROM {db}.RumSessionV1 \
             WHERE projectId = '{pid_esc}' \
               AND rumApplicationId = '{aid_esc}' \
               AND sessionId = '{sid_esc}' \
               AND retentionDate >= now() \
             ORDER BY version DESC \
             LIMIT 1"
        );
        ch.execute(&copy_header_sql).await.map_err(failed)?;

        // Only after BOTH ClickHouse copies succeed, stamp materializedAt in Postgres.
        sqlx::query(
            r#"UPDATE "RumSessionPin"
               SET "materializedAt" = $2, "updatedAt" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pin_id)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        materialized = materialized.saturating_add(1);
    }

    Ok(materialized)
}

/// Reconciles pinned session copies in ClickHouse: soft-deletes expired `RumSessionPin`
/// rows, tops up live pins with any late-arriving chunks, and reverts/deletes pinned
/// copies on `*Local ON CLUSTER` tables when no active pin remains (`#14441`).
async fn reconcile_pinned_copies(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();

    // 1. Soft-delete expired pins in Postgres.
    let expired_res = sqlx::query(
        r#"UPDATE "RumSessionPin"
           SET "deletedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "RumSessionPin"
               WHERE "deletedAt" IS NULL
                 AND "expiresAt" IS NOT NULL
                 AND "expiresAt" <= $1
               ORDER BY "_id" ASC
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    let mut reconciled = expired_res.rows_affected();

    let Some(ref ch) = deps.clickhouse else {
        return Ok(reconciled);
    };
    let db = ch.database();
    let cluster_clause = clickhouse_on_cluster_clause(deps, ch).await;

    #[derive(Debug, Deserialize)]
    struct PinnedSessionKey {
        #[serde(rename = "projectId")]
        project_id: String,
        #[serde(rename = "rumApplicationId")]
        rum_application_id: String,
        #[serde(rename = "sessionId")]
        session_id: String,
    }

    let pinned_sessions = ch
        .query_readonly_json_rows::<PinnedSessionKey>(
            &format!(
                "SELECT DISTINCT projectId, rumApplicationId, sessionId \
                 FROM {db}.RumSessionV1 \
                 WHERE isPinnedCopy = true AND retentionDate >= now() \
                 LIMIT 200"
            ),
            30,
        )
        .await
        .map_err(failed)?;

    for item in pinned_sessions {
        if deadline.has_passed() {
            break;
        }
        let Ok(pid) = Uuid::parse_str(item.project_id.trim()) else {
            continue;
        };
        let Ok(aid) = Uuid::parse_str(item.rum_application_id.trim()) else {
            continue;
        };
        let pid_esc = escape_ch_lit(&item.project_id);
        let aid_esc = escape_ch_lit(&item.rum_application_id);
        let sid_esc = escape_ch_lit(&item.session_id);

        let active_pin: Option<Option<DateTime<Utc>>> = sqlx::query_scalar(
            r#"SELECT "expiresAt"
               FROM "RumSessionPin"
               WHERE "projectId" = $1
                 AND "rumApplicationId" = $2
                 AND "sessionId" = $3
                 AND "deletedAt" IS NULL
                 AND ("expiresAt" IS NULL OR "expiresAt" > $4)
               LIMIT 1"#,
        )
        .bind(pid)
        .bind(aid)
        .bind(&item.session_id)
        .bind(now)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;

        let version_ms = Utc::now().timestamp_millis().max(1) as u64;

        if let Some(pin_expires) = active_pin {
            // Top up any late-arriving non-pinned chunks into the pinned retention tier.
            let pinned_retention = pin_expires
                .unwrap_or_else(|| now + ChronoDuration::days(SESSION_REPLAY_PIN_FAR_FUTURE_DAYS))
                .format("%Y-%m-%d %H:%M:%S")
                .to_string();
            let topup_sql = format!(
                "INSERT INTO {db}.RumSessionChunkV1 ({CHUNK_COPY_COLS}) \
                 SELECT projectId, sessionId, tabId, chunkIndex, \
                        toUInt64({version_ms}) AS pinnedVersion, \
                        rumApplicationId, primaryEntityId, primaryEntityType, sessionStartTime, \
                        chunkStartOffsetMs, chunkEndOffsetMs, chunkStartTime, chunkEndTime, \
                        eventCount, hasFullSnapshot, isFinal, true AS pinnedCopy, \
                        snapshotPartIndex, snapshotPartTotal, recorderKind, payloadEncoding, \
                        schemaVersion, payload, payloadBytes, errorCount, rageClickCount, \
                        deadClickCount, errorClickCount, refreshRageCount, routeCount, clickCount, \
                        customEventCount, customSignalCount, customSignalFrustrationCount, \
                        url, routes, customSignalNames, \
                        toDateTime('{pinned_retention}') AS pinnedRetentionDate, _id, createdAt \
                 FROM {db}.RumSessionChunkV1 \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND isPinnedCopy = false \
                   AND retentionDate >= now() \
                   AND (tabId, chunkIndex) GLOBAL NOT IN ( \
                     SELECT tabId, chunkIndex FROM {db}.RumSessionChunkV1 \
                     WHERE projectId = '{pid_esc}' \
                       AND rumApplicationId = '{aid_esc}' \
                       AND sessionId = '{sid_esc}' \
                       AND isPinnedCopy = true \
                       AND retentionDate >= now() \
                   ) \
                 ORDER BY version DESC \
                 LIMIT 1 BY tabId, chunkIndex"
            );
            ch.execute(&topup_sql).await.map_err(failed)?;
        } else {
            // No active pin remains: revert header to ordinary retention and delete pinned copies on *Local tables.
            let ret_days: i64 = sqlx::query_scalar::<_, Option<i32>>(
                r#"SELECT "sessionReplayRetentionInDays"
                   FROM "RumApplication"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(aid)
            .bind(pid)
            .fetch_optional(&deps.pool)
            .await
            .ok()
            .flatten()
            .flatten()
            .map(i64::from)
            .filter(|&d| d > 0)
            .unwrap_or(SESSION_REPLAY_DEFAULT_RETENTION_DAYS);

            let revert_sql = format!(
                "INSERT INTO {db}.RumSessionV1 ({SESSION_COPY_COLS}) \
                 SELECT projectId, rumApplicationId, primaryEntityId, primaryEntityType, \
                        startTime, sessionId, toUInt64({version_ms}) AS revertVersion, \
                        isFinalized, sealedReason, endTime, clientReportedStartTime, \
                        durationMs, chunkCount, maxChunkIndex, missingChunkCount, eventCount, \
                        payloadBytes, viewportWidth, viewportHeight, clockSkewMs, firstErrorOffsetMs, \
                        activeMs, errorCount, rageClickCount, deadClickCount, errorClickCount, \
                        refreshRageCount, pageCount, clickCount, customEventCount, customSignalCount, \
                        customSignalFrustrationCount, hasError, triggerReason, \
                        samplePercentageAtCapture, entryUrl, exitUrl, routes, customSignalNames, \
                        browserName, browserVersion, osName, deviceType, maskingMode, consentState, \
                        recorderKind, recorderVersion, rrwebVersion, appVersion, countryCode, \
                        identifiedUserKey, identifiedUserLabel, identifiedUserTraits, visitorId, \
                        tags, traceIds, exceptionFingerprints, fidelityNotices, \
                        fullSnapshotChunkIndexes, schemaVersion, wireVersion, isLegalHold, \
                        false AS revertPinnedCopy, attributes, entityKeys, \
                        toDateTime(startTime) + toIntervalDay({ret_days}) AS ordinaryRetentionDate, \
                        _id, createdAt \
                 FROM {db}.RumSessionV1 \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND retentionDate >= now() \
                 ORDER BY version DESC \
                 LIMIT 1"
            );
            ch.execute(&revert_sql).await.map_err(failed)?;

            let del_chunks_sql = format!(
                "ALTER TABLE {db}.RumSessionChunkV1Local{cluster_clause} DELETE \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND isPinnedCopy = true"
            );
            ch.execute(&del_chunks_sql).await.map_err(failed)?;

            let del_hdr_sql = format!(
                "ALTER TABLE {db}.RumSessionV1Local{cluster_clause} DELETE \
                 WHERE projectId = '{pid_esc}' \
                   AND rumApplicationId = '{aid_esc}' \
                   AND sessionId = '{sid_esc}' \
                   AND isPinnedCopy = true"
            );
            ch.execute(&del_hdr_sql).await.map_err(failed)?;
            reconciled = reconciled.saturating_add(1);
        }
    }

    Ok(reconciled)
}

/// Processes pending `RumSessionErasureRequest` rows.
async fn process_session_erasure_requests(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "RumSessionErasureRequest"
           SET "status" = 'Completed',
               "completedAt" = $1,
               "attempts" = COALESCE("attempts", 0) + 1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "RumSessionErasureRequest"
               WHERE "deletedAt" IS NULL
                 AND "status" = 'Pending'
               ORDER BY "requestedAt" ASC NULLS FIRST
               LIMIT $2
           )"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Publishes `oneuptime.rum.session.replay.budget.*` gauges into ClickHouse `MetricItemV3`
/// for `RumApplication` rows with a monthly session-replay budget configured.
async fn publish_session_replay_budget_metrics(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let apps: Vec<(Uuid, Uuid, f64)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", "sessionReplayMonthlyBudgetInGB"::float8
           FROM "RumApplication"
           WHERE "deletedAt" IS NULL
             AND COALESCE("isSessionReplayEnabled", FALSE) = TRUE
             AND "sessionReplayMonthlyBudgetInGB" IS NOT NULL
             AND "sessionReplayMonthlyBudgetInGB" > 0
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if apps.is_empty() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };

    let now = Utc::now();
    let month_start = now
        .date_naive()
        .with_day(1)
        .and_then(|d| d.and_hms_opt(0, 0, 0))
        .map(|dt| DateTime::<Utc>::from_naive_utc_and_offset(dt, Utc))
        .unwrap_or(now);
    let month_str = month_start.format("%Y-%m-%d %H:%M:%S").to_string();

    #[derive(Debug, Deserialize)]
    struct BytesRow {
        bytes: f64,
    }

    let mut metric_rows = Vec::new();
    for (app_id, project_id, budget_gb) in &apps {
        if deadline.has_passed() {
            break;
        }
        let used_bytes = ch
            .query_readonly_json_rows::<BytesRow>(
                &format!(
                    "SELECT toFloat64(sum(payloadBytes)) AS bytes FROM RumSessionV1 \
                     WHERE projectId = '{}' AND rumApplicationId = '{}' AND startTime >= '{month_str}'",
                    project_id, app_id
                ),
                15,
            )
            .await
            .ok()
            .and_then(|v| v.first().map(|r| r.bytes))
            .unwrap_or(0.0);
        let used_gb = used_bytes / (1024.0 * 1024.0 * 1024.0);
        let mut attrs = Map::new();
        attrs.insert("rumApplicationId".to_string(), json!(app_id.to_string()));
        metric_rows.push(build_gauge_metric_row_full(
            *project_id,
            "oneuptime.rum.session.replay.budget.used_gb",
            used_gb,
            now,
            attrs.clone(),
            Some("GiBy"),
            DEFAULT_METRIC_RETENTION_DAYS,
            *app_id,
            "RealUserMonitor",
        ));
        metric_rows.push(build_gauge_metric_row_full(
            *project_id,
            "oneuptime.rum.session.replay.budget.limit_gb",
            *budget_gb,
            now,
            attrs,
            Some("GiBy"),
            DEFAULT_METRIC_RETENTION_DAYS,
            *app_id,
            "RealUserMonitor",
        ));
        ensure_metric_type_catalog_entries(
            &deps.pool,
            *project_id,
            &[
                (
                    "oneuptime.rum.session.replay.budget.used_gb",
                    Some("Monthly session replay budget used in GB"),
                    Some("GiBy"),
                ),
                (
                    "oneuptime.rum.session.replay.budget.limit_gb",
                    Some("Monthly session replay budget limit in GB"),
                    Some("GiBy"),
                ),
            ],
        )
        .await;
    }

    insert_derived_metric_rows(ch, &metric_rows)
        .await
        .map_err(HandlerError::Failed)?;
    Ok(u64::try_from(apps.len()).unwrap_or(0))
}

/// Evaluates enabled `LlmCostBudget` rows against today's `LlmLog` spend in
/// two set-based queries (1 grouped `LlmLog` read + 1 `UNNEST` update) (`#14409`).
async fn evaluate_llm_cost_budgets(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let budgets: Vec<(Uuid, Uuid)> = sqlx::query_as(
        r#"SELECT "_id", "projectId"
           FROM "LlmCostBudget"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    if budgets.is_empty() {
        return Ok(0);
    }

    let project_ids: Vec<Uuid> = budgets
        .iter()
        .map(|(_, pid)| *pid)
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    let spend_rows: Vec<(Uuid, f64)> = sqlx::query_as(
        r#"SELECT "projectId", COALESCE(SUM("costInUSDCents"), 0)::float8
           FROM "LlmLog"
           WHERE "projectId" = ANY($1::uuid[])
             AND "deletedAt" IS NULL
             AND "createdAt" >= date_trunc('day', NOW())
           GROUP BY "projectId""#,
    )
    .bind(&project_ids)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    let cents_by_proj: HashMap<Uuid, f64> = spend_rows.into_iter().collect();

    let budget_ids: Vec<Uuid> = budgets.iter().map(|(bid, _)| *bid).collect();
    let spends_usd: Vec<f64> = budgets
        .iter()
        .map(|(_, pid)| cents_by_proj.get(pid).copied().unwrap_or(0.0) / 100.0)
        .collect();

    let res = sqlx::query(
        r#"UPDATE "LlmCostBudget" AS b
           SET "currentDaySpendInUSD" = u.spend_usd::numeric,
               "spendLastEvaluatedAt" = $3,
               "updatedAt" = $3
           FROM UNNEST($1::uuid[], $2::float8[]) AS u(id, spend_usd)
           WHERE b."_id" = u.id AND b."deletedAt" IS NULL"#,
    )
    .bind(&budget_ids)
    .bind(&spends_usd)
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// How long a connection waits before the next read is tried, after one this server could not
/// make (Node waits a day after a read its plan skipped).
const LLM_CONNECTION_RETRY_AFTER_HOURS: i64 = 24;

/// The title an AI connection's provider goes by (`LlmConnectionCatalog`).
fn llm_connection_provider_title(provider: &str) -> &'static str {
    match provider.trim().to_ascii_lowercase().as_str() {
        "openai" => "OpenAI",
        "anthropic" => "Anthropic",
        "azure-openai" => "Azure OpenAI and Microsoft Foundry",
        "aws-bedrock" => "Amazon Bedrock",
        "google-vertex-ai" => "Google Vertex AI",
        "cursor" => "Cursor",
        "claude-enterprise" => "Claude Enterprise",
        "microsoft-365-copilot" => "Microsoft 365 Copilot",
        _ => "this provider",
    }
}

/// What a connection's read says on this server: none of Node's nine provider connectors
/// (`Utils/LlmObservability/Connectors`) runs here, so nothing can be read.
pub fn llm_connection_not_read_message(provider: &str) -> String {
    format!(
        "Reading {} connections is not available on this server yet, so nothing was imported.",
        llm_connection_provider_title(provider)
    )
}

/// Records, on one enabled connection, the read this server could not make, as Node records a
/// failed read (`LlmConnectionPullRunner`): the attempt (`lastPulledAt`), why it failed
/// (`lastError`, which the connections table shows as "Not working"), a failed `lastPullResult`
/// (kept on top of what earlier reads covered), and the next attempt a day later. It never
/// stamps `lastSuccessfulPullAt`: nothing was read.
async fn record_llm_connection_not_read(
    deps: &ExecutorDeps,
    connection_id: Uuid,
    provider: &str,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let result = json!({
        "status": "failed",
        "failureKind": "other",
        "durationMs": 0,
        "finishedAt": now.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string(),
    });
    let res = sqlx::query(
        r#"UPDATE "LlmObservabilityConnection"
           SET "lastPulledAt" = $2,
               "lastError" = $3,
               "lastPullResult" = COALESCE("lastPullResult", '{}'::jsonb) || $4::jsonb,
               "nextPullAt" = $5,
               "updatedAt" = $2
           WHERE "_id" = $1
             AND "deletedAt" IS NULL
             AND "isEnabled" = TRUE"#,
    )
    .bind(connection_id)
    .bind(now)
    .bind(llm_connection_not_read_message(provider))
    .bind(result)
    .bind(now + ChronoDuration::hours(LLM_CONNECTION_RETRY_AFTER_HOURS))
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// `LlmObservability:PullDueConnections`: the enabled connections whose read is due. No AI
/// provider connector runs on this server, so each is given the failed read it could not make
/// ([`record_llm_connection_not_read`]) instead of being marked read.
async fn pull_due_llm_connections(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let due: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "_id", COALESCE("provider", '')
           FROM "LlmObservabilityConnection"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND ("nextPullAt" IS NULL OR "nextPullAt" <= $1)
           ORDER BY "nextPullAt" ASC NULLS FIRST, "_id" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;
    let mut recorded = 0u64;
    for (connection_id, provider) in due {
        if deadline.has_passed() {
            break;
        }
        recorded += record_llm_connection_not_read(deps, connection_id, &provider, now).await?;
    }
    Ok(recorded)
}

/// `LlmObservability:PullConnection`: a read of one connection, asked for now. Like the
/// scheduled reads, it records the read this server could not make.
async fn pull_single_llm_connection(
    deps: &ExecutorDeps,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let conn_id = data
        .get("llmObservabilityConnectionId")
        .or_else(|| data.get("connectionId"))
        .and_then(serde_json::Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let Some(id) = conn_id else {
        return Ok(0);
    };
    let provider: Option<String> = sqlx::query_scalar(
        r#"SELECT COALESCE("provider", '')
           FROM "LlmObservabilityConnection"
           WHERE "_id" = $1 AND "deletedAt" IS NULL AND "isEnabled" = TRUE"#,
    )
    .bind(id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;
    let Some(provider) = provider else {
        return Ok(0);
    };
    record_llm_connection_not_read(deps, id, &provider, Utc::now()).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn recording_rule_expression_evaluates_precedence_parens_unary_and_guards() {
        let vars = HashMap::from([
            ("A".to_string(), 10.0),
            ("B".to_string(), 4.0),
            ("C".to_string(), 0.0),
        ]);
        assert_eq!(
            parse_and_eval_recording_expression("A + B * 2", &vars),
            Some(18.0)
        );
        assert_eq!(
            parse_and_eval_recording_expression("(A + B) * 2", &vars),
            Some(28.0)
        );
        assert_eq!(
            parse_and_eval_recording_expression("100 * (A - B) / A", &vars),
            Some(60.0)
        );
        assert_eq!(
            parse_and_eval_recording_expression("-B + A", &vars),
            Some(6.0)
        );
        assert_eq!(parse_and_eval_recording_expression("A / C", &vars), None);
        assert_eq!(parse_and_eval_recording_expression("A + Z", &vars), None);
        assert_eq!(parse_and_eval_recording_expression("A +", &vars), None);
        let deep = format!("{}A{}", "(".repeat(40), ")".repeat(40));
        assert_eq!(parse_and_eval_recording_expression(&deep, &vars), None);
    }

    #[test]
    fn build_gauge_metric_row_full_sets_valid_retention_entity_and_string_attributes(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let project_id = Uuid::nil();
        let entity_id = Uuid::parse_str("11111111-1111-1111-1111-111111111111")?;
        let ts = Utc
            .with_ymd_and_hms(2026, 5, 1, 12, 0, 0)
            .single()
            .ok_or("ts")?;
        let mut attrs = Map::new();
        attrs.insert("env".into(), Value::String("prod".into()));
        attrs.insert("status".into(), Value::Number(200.into()));

        let row = build_gauge_metric_row_full(
            project_id,
            "recorded.error_rate",
            0.05,
            ts,
            attrs,
            Some("%"),
            30,
            entity_id,
            "OpenTelemetry",
        );

        assert_eq!(row["name"], "recorded.error_rate");
        assert_eq!(row["unit"], "%");
        assert_eq!(row["primaryEntityId"], entity_id.to_string());
        assert_eq!(row["primaryEntityType"], "OpenTelemetry");
        assert_eq!(row["retentionDate"], "2026-05-31 12:00:00");
        assert_eq!(row["attributes"]["status"], "200");
        assert_eq!(row["attributes"]["env"], "prod");
        Ok(())
    }

    #[test]
    fn product_analytics_retention_calendar_months_tiers_and_buckets(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(normalize_pa_retention_months(None), 13);
        assert_eq!(normalize_pa_retention_months(Some(99)), 13);
        assert_eq!(normalize_pa_retention_months(Some(3)), 3);
        assert_eq!(normalize_pa_retention_months(Some(6)), 6);
        assert_eq!(normalize_pa_retention_months(Some(13)), 13);
        assert_eq!(normalize_pa_retention_months(Some(25)), 25);

        let mar31_2026 = Utc
            .with_ymd_and_hms(2026, 3, 31, 15, 30, 0)
            .single()
            .ok_or("mar31")?;
        let feb28_2026 = subtract_calendar_months(mar31_2026, 1);
        assert_eq!(
            feb28_2026.format("%Y-%m-%d %H:%M:%S").to_string(),
            "2026-02-28 15:30:00"
        );

        let mar31_2024 = Utc
            .with_ymd_and_hms(2024, 3, 31, 0, 0, 0)
            .single()
            .ok_or("mar31_2024")?;
        let feb29_2024 = subtract_calendar_months(mar31_2024, 1);
        assert_eq!(feb29_2024.format("%Y-%m-%d").to_string(), "2024-02-29");

        let may15 = Utc
            .with_ymd_and_hms(2026, 5, 15, 8, 0, 0)
            .single()
            .ok_or("may15")?;
        assert_eq!(
            subtract_calendar_months(may15, 13)
                .format("%Y-%m-%d")
                .to_string(),
            "2025-04-15"
        );

        let app_a = Uuid::parse_str("11111111-1111-1111-1111-111111111111")?;
        let app_b = Uuid::parse_str("22222222-2222-2222-2222-222222222222")?;
        let app_c = Uuid::parse_str("33333333-3333-3333-3333-333333333333")?;
        let buckets =
            build_pa_retention_buckets(&[(app_a, Some(3)), (app_b, Some(13)), (app_c, Some(25))]);
        let app_a_s = app_a.to_string();
        let app_b_s = app_b.to_string();
        let app_c_s = app_c.to_string();
        assert!(buckets.iter().any(|b| matches!(
            b,
            PaRetentionBucket::Only { months: 3, app_ids } if app_ids == &vec![app_a_s.clone()]
        )));
        assert!(buckets.iter().any(|b| matches!(
            b,
            PaRetentionBucket::AllBut { months: 13, excluded_app_ids }
                if excluded_app_ids.contains(&app_a_s) && excluded_app_ids.contains(&app_c_s) && !excluded_app_ids.contains(&app_b_s)
        )));
        assert!(!buckets.iter().any(|b| matches!(
            b,
            PaRetentionBucket::Only { months: 25, .. }
                | PaRetentionBucket::AllBut { months: 25, .. }
        )));
        Ok(())
    }
}
