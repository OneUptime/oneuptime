//! Production executors for `Telemetry` (12), `Rum` (7), and `LlmObservability` (1)
//! worker jobs (3 domains, 20 core jobs); the domains' other jobs are run by
//! domain crates ([`crate::catalog::RUN_BY_A_DOMAIN_CRATE`]), such as the reads of AI
//! connections, which `ou_ai` runs with its connectors.

mod pinned_sessions;
mod product_analytics_and_rum;
mod recording_rule_window;
mod recording_rules;
#[cfg(test)]
mod tests;
mod waiting_sessions;

use pinned_sessions::*;
pub use product_analytics_and_rum::*;
pub use recording_rules::*;

use crate::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobSpec,
};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, ExecutorDeps};
use crate::user_notifications::{ExceptionAssignmentNotice, UserNotificationService};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{quote_clickhouse_string, ChParamType, QuerySettings, Statement};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

pub(super) const BATCH_LIMIT: i64 = 500;
pub(super) const DEFAULT_METRIC_RETENTION_DAYS: i64 = 15;
pub(super) const FORMER_FINGERPRINT_MIN_AGE_HOURS: i64 = 24;
/// Default number of recording rules evaluated in parallel (`RECORDING_RULE_CONCURRENCY`, `#14693`).
pub const DEFAULT_RECORDING_RULE_CONCURRENCY: usize = 8;
pub(super) const RECORDING_RULE_INSERT_BATCH: usize = 5000;
pub(super) const RECORDING_RULE_MAX_SERIES_PER_MINUTE: usize = 1000;
pub(super) const RECORDING_RULE_EXPR_MAX_DEPTH: usize = 32;
pub(super) const DEFAULT_CLICKHOUSE_CLUSTER_NAME: &str = "oneuptime";
pub(super) const PA_DEFAULT_RETENTION_MONTHS: i32 = 13;
pub(super) const PA_MAX_TTL_MONTHS: i32 = 25;
pub(super) const PA_VALID_RETENTION_MONTHS: [i32; 4] = [3, 6, 13, 25];
pub(super) const SESSION_REPLAY_ENDED_GRACE_SECS: i64 = 60;
pub(super) const SESSION_REPLAY_MAX_CHUNKS_PER_TAB: i64 = 480;
/// Two-year default retention for pins without explicit `expiresAt`
/// (matching Node's `PINNED_DEFAULT_RETENTION_DAYS = 730`).
pub(super) const SESSION_REPLAY_PIN_FAR_FUTURE_DAYS: i64 = 730;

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
    pub(super) deps: ExecutorDeps,
}

impl TelemetryExecutor {
    /// Constructs a [`TelemetryExecutor`] backed by `deps`.
    pub fn new(deps: ExecutorDeps) -> Self {
        Self { deps }
    }

    async fn compute_rules(
        &self,
        source: RecordingRuleSource,
        ctx: &WorkerJobContext,
    ) -> Result<u64, HandlerError> {
        compute_recording_rules(&self.deps, source, &ctx.deadline, Utc::now()).await
    }

    async fn finish_sessions(
        &self,
        mode: FinalizeMode,
        ctx: &WorkerJobContext,
    ) -> Result<u64, HandlerError> {
        finalize_rum_sessions(&self.deps, mode, &ctx.deadline, &ctx.report).await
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
            "TelemetryUsage:DeleteOldTelemetryUsage"
            | "TelemetryEntity:PruneStaleEntities"
            | "TelemetryEntity:ComputeServiceDependencies"
            | "Rum:CleanupStaleResources" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by ou_telemetry_jobs, which this process did not register.",
                    spec.name
                )));
            }
            "TelemetryEntity:SyncInventoryEntities" => {
                return Err(HandlerError::Failed(format!(
                    "{} is run by ou_domain_core, which this process did not register.",
                    spec.name
                )));
            }
            "TelemetryException:RetireFormerFingerprints" => {
                retire_former_fingerprints(&self.deps, &ctx.deadline).await?
            }
            "TelemetryException:SendAssignedNotification" => {
                send_assigned_exception_notifications(&self.deps, &ctx.deadline).await?
            }
            "Logs:ComputeRecordingRules" => {
                self.compute_rules(RecordingRuleSource::Logs, ctx).await?
            }
            "Metrics:ComputeRecordingRules" => {
                self.compute_rules(RecordingRuleSource::Metrics, ctx)
                    .await?
            }
            "Traces:ComputeRecordingRules" => {
                self.compute_rules(RecordingRuleSource::Traces, ctx).await?
            }
            "Rum:EnforceProductAnalyticsRetention" => {
                enforce_product_analytics_retention(&self.deps, &ctx.deadline, &ctx.report).await?
            }
            "Rum:FinalizeEndedSessions" => self.finish_sessions(FinalizeMode::Ended, ctx).await?,
            "Rum:FinalizeSessions" => self.finish_sessions(FinalizeMode::IdleTimeout, ctx).await?,
            "Rum:SweepNeverFinalizedSessions" => {
                self.finish_sessions(FinalizeMode::OrphanSweep, ctx).await?
            }
            "Rum:MaterializePinnedSessions" => {
                materialize_pinned_sessions(&self.deps, &ctx.deadline, &ctx.report).await?
            }
            "Rum:ReconcilePinnedCopies" => {
                reconcile_pinned_copies(&self.deps, &ctx.deadline, &ctx.report).await?
            }
            "Llm:EvaluateLlmCostBudgets" => {
                return crate::executors::llm_budgets::evaluate_llm_cost_budgets(
                    &self.deps,
                    &ctx.deadline,
                )
                .await;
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

/// Resolves ` ON CLUSTER '<name>'` when ClickHouse has the configured cluster,
/// or an empty string on standalone single-node ClickHouse instances.
pub(super) async fn clickhouse_on_cluster_clause(
    deps: &ExecutorDeps,
    ch: &ou_db_ch::ClickHouseClient,
) -> String {
    let cluster_name = deps
        .env
        .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
        .unwrap_or_else(|| DEFAULT_CLICKHOUSE_CLUSTER_NAME.to_string());
    #[derive(Debug, Deserialize)]
    struct ClusterCnt {
        cnt: u64,
    }
    let mut stmt =
        Statement::from_sql("SELECT count() AS cnt FROM system.clusters WHERE cluster = ");
    stmt.push_param(ChParamType::String, &cluster_name);
    let settings = QuerySettings {
        max_execution_time_secs: Some(5),
        ..QuerySettings::default()
    };
    let has_cluster = ch
        .query_statement_rows::<ClusterCnt>(&stmt, &settings)
        .await
        .ok()
        .and_then(|v| v.first().map(|r| r.cnt > 0))
        .unwrap_or(false);
    if has_cluster {
        format!(" ON CLUSTER {}", quote_clickhouse_string(&cluster_name))
    } else {
        String::new()
    }
}

/// Ensures derived/internal metric names exist in PostgreSQL `"MetricType"` so they
/// appear immediately in Metrics discovery, pickers, and dashboards (#14437).
pub async fn ensure_metric_type_catalog_entries(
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

pub(super) async fn fetch_project_metric_retention_days(
    pool: &sqlx::PgPool,
    project_id: Uuid,
) -> i64 {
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

pub(crate) async fn insert_derived_metric_rows(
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
    _unit: Option<&str>,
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
        "metricPointType": "Gauge",
        "isMonotonic": false,
        "aggregationTemporality": "",
        "time": ts.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        "startTime": ts.format("%Y-%m-%d %H:%M:%S%.3f").to_string(),
        "timeUnixNano": nanos,
        "startTimeUnixNano": nanos,
        "value": value,
        "count": Value::Null,
        "sum": Value::Null,
        "min": Value::Null,
        "max": Value::Null,
        "attributes": Value::Object(string_attrs),
        "attributeKeys": keys,
        "entityKeys": [],
        "retentionDate": retention_dt.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

/// `TelemetryException:RetireFormerFingerprints` (`FormerExceptionFingerprints.ts`
/// parity, `#14397`): **deletes** merged former-fingerprint `TelemetryException`
/// rows at least 24 hours after their move once ClickHouse no longer carries any
/// live occurrence with that fingerprint. Never clears the column and keeps the
/// row when ClickHouse is unavailable or fails for a project.
pub(super) async fn retire_former_fingerprints(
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
                .map(|(_, fp)| ou_db_ch::quote_clickhouse_string(fp))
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

/// Dispatches multi-channel exception assignment notifications via
/// [`UserNotificationService::send_exception_assigned_notification`] for pending
/// `Assigned` entries on `"TelemetryExceptionActivity"`, claiming
/// `"isAssigneeNotified" = TRUE` atomically before sending (`#14422` Finding 3).
pub(super) async fn send_assigned_exception_notifications(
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
