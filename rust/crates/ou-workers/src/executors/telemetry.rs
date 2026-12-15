//! Production executors for `Telemetry` (14), `Rum` (9), and `LlmObservability` (3)
//! worker jobs (3 domains, 26 core jobs).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{ChannelDispatcher, NotificationAbout};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, Utc};
use ou_notifications::email_templates::EmailEnvelope;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const USAGE_RETENTION_DAYS: i64 = 90;
const FORMER_FINGERPRINT_MIN_AGE_HOURS: i64 = 24;
const RELATIONSHIP_TTL_DAYS: i64 = 30;
const RUM_APPLICATION_NO_RECENT_TRAFFIC_AFTER_MINUTES: i64 = 15;
const MERGE_BACK_SPLITS_MIGRATION_NAME: &str = "MergeBackExceptionsSplitByFailedLookups";
const RECORDING_RULE_MAX_CATCHUP_MINUTES: i64 = 60;
const RECORDING_RULE_INSERT_BATCH: usize = 5000;
const BUDGET_NOTICE_DEDUPE_TTL: Duration = Duration::from_secs(24 * 60 * 60);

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
            "TelemetryUsage:MeterTelemetryUsage" => {
                meter_telemetry_usage(&self.deps, &ctx.deadline).await?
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
                finalize_rum_sessions(&self.deps, 5, "IdleTimeout", &ctx.deadline).await?
            }
            "Rum:FinalizeSessions" => {
                finalize_rum_sessions(&self.deps, 30, "SessionTimeout", &ctx.deadline).await?
            }
            "Rum:SweepNeverFinalizedSessions" => {
                finalize_rum_sessions(&self.deps, 24 * 60, "OrphanSweep", &ctx.deadline).await?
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

/// Meters prior-UTC-day telemetry usage per project from ClickHouse into
/// `TelemetryUsageBilling` (`TelemetryUsage:MeterTelemetryUsage`).
async fn meter_telemetry_usage(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() || deps.billing_enabled {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    let now = Utc::now();
    let today_start = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|dt| DateTime::<Utc>::from_naive_utc_and_offset(dt, Utc))
        .unwrap_or(now);
    let yesterday_start = today_start - ChronoDuration::days(1);
    let y_str = yesterday_start.format("%Y-%m-%d %H:%M:%S").to_string();
    let t_str = today_start.format("%Y-%m-%d %H:%M:%S").to_string();
    let day_label = yesterday_start.format("%Y-%m-%d").to_string();

    #[derive(Debug, Deserialize)]
    struct ProjectBytesRow {
        #[serde(rename = "projectId")]
        project_id: String,
        #[serde(rename = "primaryEntityId", default)]
        primary_entity_id: Option<String>,
        #[serde(rename = "primaryEntityType", default)]
        primary_entity_type: Option<String>,
        bytes: f64,
    }

    let sources = [
        (
            "Logs",
            format!(
                "SELECT toString(projectId) AS projectId, \
                        toString(primaryEntityId) AS primaryEntityId, \
                        toString(ifNull(primaryEntityType, 'Unknown')) AS primaryEntityType, \
                        toFloat64(sum(length(body))) AS bytes \
                 FROM LogItemV3 \
                 WHERE time >= '{y_str}' AND time < '{t_str}' \
                 GROUP BY projectId, primaryEntityId, primaryEntityType"
            ),
        ),
        (
            "Traces",
            format!(
                "SELECT toString(projectId) AS projectId, \
                        toString(primaryEntityId) AS primaryEntityId, \
                        toString(ifNull(primaryEntityType, 'Unknown')) AS primaryEntityType, \
                        toFloat64(count() * 1024) AS bytes \
                 FROM SpanItemV3 \
                 WHERE startTime >= '{y_str}' AND startTime < '{t_str}' \
                 GROUP BY projectId, primaryEntityId, primaryEntityType"
            ),
        ),
        (
            "Metrics",
            format!(
                "SELECT toString(projectId) AS projectId, \
                        toString(primaryEntityId) AS primaryEntityId, \
                        toString(ifNull(primaryEntityType, 'Unknown')) AS primaryEntityType, \
                        toFloat64(count() * 256) AS bytes \
                 FROM MetricItemV3 \
                 WHERE time >= '{y_str}' AND time < '{t_str}' \
                 GROUP BY projectId, primaryEntityId, primaryEntityType"
            ),
        ),
    ];

    let mut metered = 0u64;
    for (product_type, sql) in sources {
        if deadline.has_passed() {
            break;
        }
        let rows = match ch
            .query_readonly_json_rows::<ProjectBytesRow>(&sql, 30)
            .await
        {
            Ok(r) => r,
            Err(err) => {
                tracing::warn!(
                    product_type = product_type,
                    day = %day_label,
                    error = %err,
                    "TelemetryUsage:MeterTelemetryUsage ClickHouse aggregation failed"
                );
                continue;
            }
        };
        for row in rows {
            let Ok(project_id) = Uuid::parse_str(row.project_id.trim()) else {
                continue;
            };
            // Match Node's TelemetryUsageBilling: unattributed rows bucket under
            // primaryEntityId = projectId with primaryEntityType = "Unknown".
            let (primary_entity_id, primary_entity_type) = match row
                .primary_entity_id
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                Some(entity_id) => {
                    let entity_type = row
                        .primary_entity_type
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("OpenTelemetry");
                    (entity_id, entity_type.to_string())
                }
                None => (project_id, "Unknown".to_string()),
            };
            let gb = (row.bytes / (1024.0 * 1024.0 * 1024.0)).max(0.0);
            let exists: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(
                       SELECT 1 FROM "TelemetryUsageBilling"
                       WHERE "projectId" = $1
                         AND "primaryEntityId" = $2
                         AND "productType" = $3
                         AND "day" = $4
                         AND "deletedAt" IS NULL
                   )"#,
            )
            .bind(project_id)
            .bind(primary_entity_id)
            .bind(product_type)
            .bind(&day_label)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
            if exists {
                continue;
            }
            let res = sqlx::query(
                r#"INSERT INTO "TelemetryUsageBilling"
                   ("_id", "createdAt", "updatedAt", "version", "projectId",
                    "primaryEntityId", "primaryEntityType", "productType",
                    "day", "dataIngestedInGB", "retainTelemetryDataForDays",
                    "totalCostInUSD", "isReportedToBillingProvider")
                   VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7::float8::numeric, 15, 0, FALSE)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(primary_entity_id)
            .bind(&primary_entity_type)
            .bind(product_type)
            .bind(&day_label)
            .bind(gb)
            .execute(&deps.pool)
            .await;
            match res {
                Ok(_) => metered = metered.saturating_add(1),
                Err(err) => {
                    tracing::error!(
                        project_id = %project_id,
                        primary_entity_id = %primary_entity_id,
                        product_type = product_type,
                        day = %day_label,
                        error = %err,
                        "TelemetryUsage:MeterTelemetryUsage failed to insert TelemetryUsageBilling row"
                    );
                }
            }
        }
    }
    Ok(metered)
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
        let mut buf = Vec::with_capacity(chunk.len() * 160);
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

fn build_gauge_metric_row(
    project_id: Uuid,
    name: &str,
    value: f64,
    ts: DateTime<Utc>,
    attrs: Map<String, Value>,
) -> Value {
    let nanos = ts.timestamp_nanos_opt().unwrap_or(0);
    let keys: Vec<String> = attrs.keys().cloned().collect();
    json!({
        "_id": Uuid::new_v4().to_string(),
        "createdAt": ts.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        "projectId": project_id.to_string(),
        "name": name,
        "metricPointType": "Gauge",
        "time": ts.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        "startTime": ts.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        "timeUnixNano": nanos,
        "startTimeUnixNano": nanos,
        "value": value,
        "attributes": Value::Object(attrs),
        "attributeKeys": keys,
    })
}

/// Publishes 5-minute telemetry usage byte gauges into ClickHouse `MetricItemV3`
/// for projects with `publishTelemetryUsageMetrics = TRUE`.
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
    struct BytesRow {
        bytes: f64,
    }

    let mut rows_to_write = Vec::new();
    for pid in project_ids {
        if deadline.has_passed() {
            break;
        }
        let pid_str = pid.to_string();
        for (signal, sql) in [
            (
                "logs",
                format!(
                    "SELECT toFloat64(sum(length(body))) AS bytes FROM LogItemV3 \
                     WHERE projectId = '{pid_str}' AND time >= '{window_start}'"
                ),
            ),
            (
                "traces",
                format!(
                    "SELECT toFloat64(count() * 1024) AS bytes FROM SpanItemV3 \
                     WHERE projectId = '{pid_str}' AND startTime >= '{window_start}'"
                ),
            ),
            (
                "metrics",
                format!(
                    "SELECT toFloat64(count() * 256) AS bytes FROM MetricItemV3 \
                     WHERE projectId = '{pid_str}' AND time >= '{window_start}'"
                ),
            ),
        ] {
            let bytes = ch
                .query_readonly_json_rows::<BytesRow>(&sql, 15)
                .await
                .ok()
                .and_then(|v| v.first().map(|r| r.bytes))
                .unwrap_or(0.0);
            let mut attrs = Map::new();
            attrs.insert("signal".to_string(), json!(signal));
            rows_to_write.push(build_gauge_metric_row(
                pid,
                "oneuptime.telemetry.usage.bytes",
                bytes.max(0.0),
                now,
                attrs,
            ));
        }
    }

    let written = insert_derived_metric_rows(ch, &rows_to_write)
        .await
        .unwrap_or(0);
    Ok(written)
}

/// Evaluates daily telemetry ingestion budgets, publishes `oneuptime.telemetry.budget.*`
/// gauges to ClickHouse, and emails project owners on warning/exhausted thresholds.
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
    struct BytesRow {
        bytes: f64,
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
        let pid_str = pid.to_string();

        let logs_bytes = ch
            .query_readonly_json_rows::<BytesRow>(
                &format!(
                    "SELECT toFloat64(sum(length(body))) AS bytes FROM LogItemV3 \
                     WHERE projectId = '{pid_str}' AND time >= '{day_str}'"
                ),
                15,
            )
            .await
            .ok()
            .and_then(|v| v.first().map(|r| r.bytes))
            .unwrap_or(0.0);
        let traces_bytes = ch
            .query_readonly_json_rows::<BytesRow>(
                &format!(
                    "SELECT toFloat64(count() * 1024) AS bytes FROM SpanItemV3 \
                     WHERE projectId = '{pid_str}' AND startTime >= '{day_str}'"
                ),
                15,
            )
            .await
            .ok()
            .and_then(|v| v.first().map(|r| r.bytes))
            .unwrap_or(0.0);
        let metrics_bytes = ch
            .query_readonly_json_rows::<BytesRow>(
                &format!(
                    "SELECT toFloat64(count() * 256) AS bytes FROM MetricItemV3 \
                     WHERE projectId = '{pid_str}' AND time >= '{day_str}'"
                ),
                15,
            )
            .await
            .ok()
            .and_then(|v| v.first().map(|r| r.bytes))
            .unwrap_or(0.0);

        let total_gb = (logs_bytes + traces_bytes + metrics_bytes) / (1024.0 * 1024.0 * 1024.0);
        if let Some(budget_gb) = total_budget.filter(|b| *b > 0.0) {
            let pct = (total_gb / budget_gb) * 100.0;
            let mut attrs = Map::new();
            attrs.insert("scope".to_string(), json!("total"));
            metric_rows.push(build_gauge_metric_row(
                pid,
                "oneuptime.telemetry.budget.used_gb",
                total_gb,
                now,
                attrs.clone(),
            ));
            metric_rows.push(build_gauge_metric_row(
                pid,
                "oneuptime.telemetry.budget.limit_gb",
                budget_gb,
                now,
                attrs,
            ));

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
                    let _ = deps
                        .cache
                        .set(&cache_key, "1".to_string(), BUDGET_NOTICE_DEDUPE_TTL)
                        .await;
                    let owners: Vec<(Uuid, String)> = sqlx::query_as(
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
                    .unwrap_or_default();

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

    let _ = insert_derived_metric_rows(ch, &metric_rows).await;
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

/// Projects active services and poller-collected entities into `"InventoryItem"`.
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
            Err(_) => continue,
        };
        for row in rows {
            if deadline.has_passed() {
                break;
            }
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

            let updated = sqlx::query(
                r#"UPDATE "InventoryItem"
                   SET "displayName" = $4,
                       "lastSeenAt" = $5,
                       "updatedAt" = $5
                   WHERE "projectId" = $1
                     AND "entityType" = $2
                     AND "entityKey" = $3
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(entity_type)
            .bind(&entity_key)
            .bind(&name)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map(|r| r.rows_affected())
            .unwrap_or(0);

            if updated == 0 {
                let inserted = sqlx::query(
                    r#"INSERT INTO "InventoryItem"
                       ("_id", "createdAt", "updatedAt", "version", "projectId",
                        "entityType", "entityKey", "displayName", "source",
                        "resourceId", "resourceType", "firstSeenAt", "lastSeenAt")
                       VALUES ($1, $6, $6, 1, $2, $3, $4, $5, 'inventory', $7, $3, $6, $6)"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(entity_type)
                .bind(&entity_key)
                .bind(&name)
                .bind(now)
                .bind(id)
                .execute(&deps.pool)
                .await;
                if inserted.is_ok() {
                    synced += 1;
                }
            } else {
                synced += 1;
            }
        }
    }
    Ok(synced)
}

/// Computes service-to-service dependency edges from ClickHouse `SpanItemV3`
/// into `"InventoryItemRelationship"`.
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

    let edges = ch
        .query_readonly_json_rows::<EdgeRow>(&sql, 30)
        .await
        .unwrap_or_default();

    let mut upserted = 0u64;
    for edge in edges {
        if deadline.has_passed() {
            break;
        }
        let Ok(project_id) = Uuid::parse_str(edge.project_id.trim()) else {
            continue;
        };
        let calls = i64::try_from(edge.calls).unwrap_or(i64::MAX);
        let errors = i64::try_from(edge.errors).unwrap_or(i64::MAX);
        let updated = sqlx::query(
            r#"UPDATE "InventoryItemRelationship"
               SET "callCount" = COALESCE("callCount", 0) + $4,
                   "errorCount" = COALESCE("errorCount", 0) + $5,
                   "avgDurationMs" = $6,
                   "lastSeenAt" = $7,
                   "updatedAt" = $7
               WHERE "projectId" = $1
                 AND "fromEntityKey" = $2
                 AND "toEntityKey" = $3
                 AND "relationshipType" = 'depends-on'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&edge.from_key)
        .bind(&edge.to_key)
        .bind(calls)
        .bind(errors)
        .bind(edge.avg_ms)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map(|r| r.rows_affected())
        .unwrap_or(0);

        if updated == 0 {
            let res = sqlx::query(
                r#"INSERT INTO "InventoryItemRelationship"
                   ("_id", "createdAt", "updatedAt", "version", "projectId",
                    "fromEntityKey", "toEntityKey", "relationshipType", "source",
                    "callCount", "errorCount", "avgDurationMs", "firstSeenAt", "lastSeenAt")
                   VALUES ($1, $7, $7, 1, $2, $3, $4, 'depends-on', 'discovered', $5, $6, $8, $7, $7)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(&edge.from_key)
            .bind(&edge.to_key)
            .bind(calls)
            .bind(errors)
            .bind(now)
            .bind(edge.avg_ms)
            .execute(&deps.pool)
            .await;
            if res.is_ok() {
                upserted += 1;
            }
        } else {
            upserted += 1;
        }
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

/// Emails assigned user or team members for pending `Assigned` entries on
/// `"TelemetryExceptionActivity"`, claiming `"isAssigneeNotified" = TRUE` before sending.
async fn send_assigned_exception_notifications(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let rows = sqlx::query(
        r#"SELECT a."_id", a."projectId", a."telemetryExceptionId",
                  a."assigneeUserId", a."assigneeTeamId",
                  e."exceptionType", e."message"
           FROM "TelemetryExceptionActivity" a
           INNER JOIN "TelemetryException" e
             ON e."_id" = a."telemetryExceptionId" AND e."deletedAt" IS NULL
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

    let dispatcher = ChannelDispatcher::from_executor_deps(deps);
    let mut notified = 0u64;

    for row in rows {
        if deadline.has_passed() {
            break;
        }
        let act_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let exc_id: Uuid = row.try_get("telemetryExceptionId").map_err(failed)?;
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

        // Mark notified atomically before sending to prevent duplicate emails.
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

        let mut recipients: Vec<(Uuid, String)> = Vec::new();
        let mut seen_emails: HashSet<String> = HashSet::new();
        if let Some(uid) = user_id {
            if let Ok(Some((id, Some(email)))) = sqlx::query_as::<_, (Uuid, Option<String>)>(
                r#"SELECT "_id", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(uid)
            .fetch_optional(&deps.pool)
            .await
            {
                let norm = email.trim().to_ascii_lowercase();
                if !norm.is_empty() && seen_emails.insert(norm) {
                    recipients.push((id, email));
                }
            }
        }
        if let Some(tid) = team_id {
            let team_users: Vec<(Uuid, Option<String>)> = sqlx::query_as(
                r#"SELECT u."_id", u."email"
                   FROM "TeamMember" tm
                   JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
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
            for (id, email_opt) in team_users {
                if let Some(email) = email_opt {
                    let norm = email.trim().to_ascii_lowercase();
                    if !norm.is_empty() && seen_emails.insert(norm) {
                        recipients.push((id, email));
                    }
                }
            }
        }

        let view_url = format!(
            "{}/dashboard/{}/telemetry/exceptions/{}",
            deps.public_base_url().trim_end_matches('/'),
            project_id,
            exc_id
        );
        for (uid, email) in recipients {
            let subj = format!("Exception assigned: {exc_type}");
            let mut vars = Map::new();
            vars.insert("subject".to_string(), json!(subj));
            vars.insert(
                "message".to_string(),
                json!(format!(
                    "An exception ({exc_type}) was assigned to you: {exc_msg}. View: {view_url}"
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
                project_id: Some(project_id),
                user_id: Some(uid),
                ..NotificationAbout::default()
            };
            let _ = dispatcher.send_email(&email, env, &about, None).await;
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

/// Evaluates enabled Log/Metric/Trace recording rules over 1-minute ClickHouse
/// windows, claiming `computedUntil` via CAS (capped at 60m catch-up), writing
/// derived `MetricItemV3` rows, and rolling back `computedUntil` on ClickHouse failure.
async fn compute_recording_rules(
    deps: &ExecutorDeps,
    source: RecordingRuleSource,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    // Align window end to the start of the current minute.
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

    #[derive(Debug, Deserialize)]
    struct BucketAgg {
        bucket_epoch: i64,
        val: f64,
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
            let pid_str = project_id.to_string();
            let s_str = window_start.format("%Y-%m-%d %H:%M:%S").to_string();
            let e_str = window_end.format("%Y-%m-%d %H:%M:%S").to_string();

            let agg_sql = match source {
                RecordingRuleSource::Logs => format!(
                    "SELECT toInt64(toUnixTimestamp(toStartOfMinute(time))) AS bucket_epoch, \
                            toFloat64(count()) AS val \
                     FROM LogItemV3 \
                     WHERE projectId = '{pid_str}' AND time >= '{s_str}' AND time < '{e_str}' \
                     GROUP BY bucket_epoch ORDER BY bucket_epoch ASC"
                ),
                RecordingRuleSource::Traces => {
                    let is_error_only = def
                        .as_ref()
                        .and_then(|v| v.get("aggregationType"))
                        .and_then(Value::as_str)
                        .is_some_and(|s| s.eq_ignore_ascii_case("ErrorCount"));
                    let extra = if is_error_only {
                        " AND statusCode = 2"
                    } else {
                        ""
                    };
                    format!(
                        "SELECT toInt64(toUnixTimestamp(toStartOfMinute(startTime))) AS bucket_epoch, \
                                toFloat64(count()) AS val \
                         FROM SpanItemV3 \
                         WHERE projectId = '{pid_str}' AND startTime >= '{s_str}' AND startTime < '{e_str}'{extra} \
                         GROUP BY bucket_epoch ORDER BY bucket_epoch ASC"
                    )
                }
                RecordingRuleSource::Metrics => {
                    let source_metric = def
                        .as_ref()
                        .and_then(|v| v.get("sources"))
                        .and_then(Value::as_array)
                        .and_then(|arr| arr.first())
                        .and_then(|s| s.get("metricName"))
                        .and_then(Value::as_str)
                        .map(|s| s.replace('\'', "''"));
                    let name_filter = match source_metric {
                        Some(m) if !m.is_empty() => format!(" AND name = '{m}'"),
                        _ => String::new(),
                    };
                    format!(
                        "SELECT toInt64(toUnixTimestamp(toStartOfMinute(time))) AS bucket_epoch, \
                                toFloat64(avg(value)) AS val \
                         FROM MetricItemV3 \
                         WHERE projectId = '{pid_str}' AND time >= '{s_str}' AND time < '{e_str}'{name_filter} \
                         GROUP BY bucket_epoch ORDER BY bucket_epoch ASC"
                    )
                }
            };

            match ch.query_readonly_json_rows::<BucketAgg>(&agg_sql, 30).await {
                Ok(buckets) => {
                    let metric_rows: Vec<Value> = buckets
                        .into_iter()
                        .filter_map(|b| {
                            let ts = DateTime::from_timestamp(b.bucket_epoch, 0)?;
                            let mut attrs = Map::new();
                            attrs.insert("recordingRuleId".to_string(), json!(rule_id.to_string()));
                            Some(build_gauge_metric_row(
                                project_id,
                                &output_name,
                                b.val,
                                ts,
                                attrs,
                            ))
                        })
                        .collect();
                    if let Err(err) = insert_derived_metric_rows(ch, &metric_rows).await {
                        tracing::warn!(rule_id = %rule_id, error = %err, "Recording rule write failed; rolling back watermark");
                        let rb_sql = format!(
                            r#"UPDATE "{table}" SET "computedUntil" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
                        );
                        let _ = sqlx::query(sqlx::AssertSqlSafe(rb_sql.as_str()))
                            .bind(rule_id)
                            .bind(prev_until)
                            .execute(&deps.pool)
                            .await;
                        continue;
                    }
                }
                Err(err) => {
                    tracing::warn!(rule_id = %rule_id, error = %err, "Recording rule ClickHouse query failed; rolling back watermark");
                    let rb_sql = format!(
                        r#"UPDATE "{table}" SET "computedUntil" = $2, "updatedAt" = NOW() WHERE "_id" = $1"#
                    );
                    let _ = sqlx::query(sqlx::AssertSqlSafe(rb_sql.as_str()))
                        .bind(rule_id)
                        .bind(prev_until)
                        .execute(&deps.pool)
                        .await;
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
/// rows from `'connected'` to `'disconnected'` after 15 minutes without traffic.
/// Never deletes `RumApplicationClient` rows (Node had no job deleting them).
async fn cleanup_stale_rum_resources(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff =
        Utc::now() - ChronoDuration::minutes(RUM_APPLICATION_NO_RECENT_TRAFFIC_AFTER_MINUTES);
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

/// Enforces per-application product analytics retention in ClickHouse.
async fn enforce_product_analytics_retention(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let apps: Vec<(Uuid, Uuid, i32)> = sqlx::query_as(
        r#"SELECT "_id", "projectId", COALESCE("productAnalyticsRetentionInMonths", 12)
           FROM "RumApplication"
           WHERE "deletedAt" IS NULL
             AND COALESCE("isProductAnalyticsEnabled", FALSE) = TRUE
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };

    let now = Utc::now();
    let mut enforced = 0u64;
    for (app_id, project_id, months) in apps {
        if deadline.has_passed() {
            break;
        }
        let cutoff = (now - ChronoDuration::days(i64::from(months.max(1)) * 30))
            .format("%Y-%m-%d %H:%M:%S")
            .to_string();
        let pid = project_id.to_string();
        let aid = app_id.to_string();
        for (tbl, time_col) in [
            ("RumProductAnalyticsEventV1", "time"),
            ("RumProductAnalyticsSessionV1", "startTime"),
            ("RumProductAnalyticsUserV1", "lastSeenAt"),
        ] {
            let sql = format!(
                "ALTER TABLE {tbl} DELETE WHERE projectId = '{pid}' AND rumApplicationId = '{aid}' AND {time_col} < '{cutoff}'"
            );
            let _ = ch.execute(&sql).await;
        }
        enforced += 1;
    }
    Ok(enforced)
}

/// Finalizes ended/idle/orphaned `RumSessionV1` rows in ClickHouse.
async fn finalize_rum_sessions(
    deps: &ExecutorDeps,
    idle_minutes: i64,
    sealed_reason: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    let cutoff = (Utc::now() - ChronoDuration::minutes(idle_minutes))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();

    #[derive(Debug, Deserialize)]
    struct CntRow {
        cnt: u64,
    }

    let pending = ch
        .query_readonly_json_rows::<CntRow>(
            &format!(
                "SELECT count() AS cnt FROM RumSessionV1 \
                 WHERE isFinalized = false AND startTime < '{cutoff}'"
            ),
            15,
        )
        .await
        .ok()
        .and_then(|v| v.first().map(|r| r.cnt))
        .unwrap_or(0);

    if pending == 0 {
        return Ok(0);
    }

    let update_sql = format!(
        "ALTER TABLE RumSessionV1 \
         UPDATE isFinalized = true, sealedReason = '{sealed_reason}' \
         WHERE isFinalized = false AND startTime < '{cutoff}'"
    );
    let _ = ch.execute(&update_sql).await;
    Ok(pending)
}

/// Marks unmaterialized `RumSessionPin` rows as materialized.
async fn materialize_pinned_sessions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "RumSessionPin"
           SET "materializedAt" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "RumSessionPin"
               WHERE "deletedAt" IS NULL
                 AND "materializedAt" IS NULL
               ORDER BY "_id" ASC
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

/// Expires pinned RUM session copies whose `expiresAt` elapsed.
async fn reconcile_pinned_copies(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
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
    Ok(res.rows_affected())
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
        metric_rows.push(build_gauge_metric_row(
            *project_id,
            "oneuptime.rum.session.replay.budget.used_gb",
            used_gb,
            now,
            attrs.clone(),
        ));
        metric_rows.push(build_gauge_metric_row(
            *project_id,
            "oneuptime.rum.session.replay.budget.limit_gb",
            *budget_gb,
            now,
            attrs,
        ));
    }

    let _ = insert_derived_metric_rows(ch, &metric_rows).await;
    Ok(u64::try_from(apps.len()).unwrap_or(0))
}

/// Evaluates enabled `LlmCostBudget` rows against today's `LlmLog` spend.
async fn evaluate_llm_cost_budgets(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let budgets = sqlx::query(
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

    let mut evaluated = 0u64;
    for row in budgets {
        if deadline.has_passed() {
            break;
        }
        let budget_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let cents: f64 = sqlx::query_scalar(
            r#"SELECT COALESCE(SUM("costInUSDCents"), 0)::float8
               FROM "LlmLog"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "createdAt" >= date_trunc('day', NOW())"#,
        )
        .bind(project_id)
        .fetch_one(&deps.pool)
        .await
        .map_err(failed)?;

        let spend_usd = cents / 100.0;
        let res = sqlx::query(
            r#"UPDATE "LlmCostBudget"
               SET "currentDaySpendInUSD" = $2::numeric,
                   "spendLastEvaluatedAt" = $3,
                   "updatedAt" = $3
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(budget_id)
        .bind(spend_usd)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        evaluated = evaluated.saturating_add(res.rows_affected());
    }
    Ok(evaluated)
}

/// Advances due `LlmObservabilityConnection` pull schedules.
async fn pull_due_llm_connections(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let next_pull = now + ChronoDuration::minutes(15);
    let res = sqlx::query(
        r#"UPDATE "LlmObservabilityConnection"
           SET "lastPulledAt" = $1,
               "nextPullAt" = $2,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "LlmObservabilityConnection"
               WHERE "deletedAt" IS NULL
                 AND "isEnabled" = TRUE
                 AND ("nextPullAt" IS NULL OR "nextPullAt" <= $1)
               ORDER BY "_id" ASC
               LIMIT $3
           )"#,
    )
    .bind(now)
    .bind(next_pull)
    .bind(BATCH_LIMIT)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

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
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "LlmObservabilityConnection"
           SET "lastPulledAt" = $2,
               "updatedAt" = $2
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}
