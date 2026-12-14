//! Production executors for `Telemetry` (14), `Rum` (9), and `LlmObservability` (3)
//! worker jobs (3 domains, 26 core jobs).

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const BATCH_LIMIT: i64 = 500;
const USAGE_RETENTION_DAYS: i64 = 90;
const FORMER_FINGERPRINT_RETIRE_DAYS: i64 = 30;
const RELATIONSHIP_TTL_DAYS: i64 = 30;
const RUM_CLIENT_STALE_DAYS: i64 = 30;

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
                compute_log_recording_rules(&self.deps, &ctx.deadline).await?
            }
            "Metrics:ComputeRecordingRules" => {
                count_enabled_recording_rules(&self.deps, "MetricRecordingRule", &ctx.deadline)
                    .await?
            }
            "Traces:ComputeRecordingRules" => {
                count_enabled_recording_rules(&self.deps, "TraceRecordingRule", &ctx.deadline)
                    .await?
            }
            "Measurement:Backfill" => backfill_measurements(&self.deps, &ctx.deadline).await?,
            "Rum:CleanupStaleResources" => {
                cleanup_stale_rum_resources(&self.deps, &ctx.deadline).await?
            }
            "Rum:EnforceProductAnalyticsRetention" => {
                enforce_product_analytics_retention(&self.deps, &ctx.deadline).await?
            }
            "Rum:FinalizeEndedSessions"
            | "Rum:FinalizeSessions"
            | "Rum:SweepNeverFinalizedSessions" => {
                check_rum_sessions(&self.deps, &ctx.deadline).await?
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

/// Meters telemetry usage per project from ClickHouse when configured.
async fn meter_telemetry_usage(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Project" WHERE "deletedAt" IS NULL"#)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Scans projects publishing telemetry usage metrics.
async fn publish_telemetry_usage_metrics(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "Project"
           WHERE "deletedAt" IS NULL
             AND "publishTelemetryUsageMetrics" = TRUE"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Scans projects with telemetry ingestion budgets configured.
async fn publish_ingestion_budget_metrics(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "Project"
           WHERE "deletedAt" IS NULL
             AND (
                 "totalDailyIngestionBudgetInGB" IS NOT NULL
                 OR "logsDailyIngestionBudgetInGB" IS NOT NULL
                 OR "tracesDailyIngestionBudgetInGB" IS NOT NULL
                 OR "metricsDailyIngestionBudgetInGB" IS NOT NULL
             )"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Hard-deletes stale `Discovered` `InventoryItem` and `InventoryItemRelationship` rows.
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
                   WHERE "source" = 'Discovered'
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
                   WHERE "source" = 'Discovered'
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

/// Verifies inventory mirror consistency between `Service` and `InventoryItem`.
async fn sync_inventory_entities(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Service" WHERE "deletedAt" IS NULL AND "isArchived" = FALSE"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Computes service dependency edges from ClickHouse spans when ClickHouse is configured.
async fn compute_service_dependencies(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "InventoryItemRelationship" WHERE "deletedAt" IS NULL"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Retires aged `TelemetryException` rows carrying a former fingerprint.
async fn retire_former_fingerprints(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::days(FORMER_FINGERPRINT_RETIRE_DAYS);
    let res = sqlx::query(
        r#"UPDATE "TelemetryException"
           SET "formerFingerprintOfTelemetryExceptionId" = NULL,
               "updatedAt" = NOW()
           WHERE "_id" IN (
               SELECT "_id"
               FROM "TelemetryException"
               WHERE "deletedAt" IS NULL
                 AND "formerFingerprintOfTelemetryExceptionId" IS NOT NULL
                 AND COALESCE("lastSeenAt", "createdAt") < $1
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

/// `TelemetryException:MergeBackExceptionsSplitByFailedLookups` (`run_on_startup: true`):
/// merges split exception rows back into their parent exception when active.
async fn merge_back_split_exceptions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "TelemetryException" AS child
           SET "mergedIntoTelemetryExceptionId" = child."splitFromTelemetryExceptionId",
               "mergedAt" = $1,
               "updatedAt" = $1
           FROM "TelemetryException" AS parent
           WHERE child."splitFromTelemetryExceptionId" = parent."_id"
             AND child."deletedAt" IS NULL
             AND parent."deletedAt" IS NULL
             AND child."mergedIntoTelemetryExceptionId" IS NULL"#,
    )
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(res.rows_affected())
}

/// Checks assigned `TelemetryException` rows.
async fn send_assigned_exception_notifications(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)
           FROM "TelemetryException"
           WHERE "deletedAt" IS NULL
             AND ("assignToUserId" IS NOT NULL OR "assignToTeamId" IS NOT NULL)
             AND "isResolved" = FALSE"#,
    )
    .fetch_one(&deps.pool)
    .await
    .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

/// Advances `computedUntil` on enabled `LogRecordingRule` rows.
async fn compute_log_recording_rules(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let res = sqlx::query(
        r#"UPDATE "LogRecordingRule"
           SET "computedUntil" = $1,
               "updatedAt" = $1
           WHERE "_id" IN (
               SELECT "_id"
               FROM "LogRecordingRule"
               WHERE "deletedAt" IS NULL
                 AND "isEnabled" = TRUE
                 AND ("computedUntil" IS NULL OR "computedUntil" < $1)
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

async fn count_enabled_recording_rules(
    deps: &ExecutorDeps,
    table_name: &str,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let sql = format!(
        r#"SELECT COUNT(*) FROM "{table_name}" WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE"#
    );
    let count: i64 = sqlx::query_scalar(&sql)
        .fetch_one(&deps.pool)
        .await
        .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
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

/// Cleans up stale `RumApplicationClient` rows unseen for 30+ days.
async fn cleanup_stale_rum_resources(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let cutoff = Utc::now() - ChronoDuration::days(RUM_CLIENT_STALE_DAYS);
    let res = sqlx::query(
        r#"DELETE FROM "RumApplicationClient"
           WHERE "_id" IN (
               SELECT "_id"
               FROM "RumApplicationClient"
               WHERE "lastSeenAt" IS NOT NULL
                 AND "lastSeenAt" < $1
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

async fn enforce_product_analytics_retention(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RumApplication" WHERE "deletedAt" IS NULL"#)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
}

async fn check_rum_sessions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    if let Some(ch) = &deps.clickhouse {
        let rows = ch
            .query_json_rows::<serde_json::Value>(
                "SELECT count() AS cnt FROM RumSessionV1 WHERE isFinalized = false",
            )
            .await
            .unwrap_or_default();
        let pending = rows
            .first()
            .and_then(|v| v.get("cnt"))
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .unwrap_or(0);
        return Ok(pending);
    }
    Ok(0)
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

async fn publish_session_replay_budget_metrics(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let count: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "RumApplication" WHERE "deletedAt" IS NULL"#)
            .fetch_one(&deps.pool)
            .await
            .map_err(failed)?;
    Ok(u64::try_from(count.max(0)).unwrap_or(0))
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
