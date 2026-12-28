//! Telemetry entity registry & service dependency background jobs (`#14440` Finding 3):
//! - `TelemetryEntity:ComputeServiceDependencies` (`ComputeServiceDependencies.ts` + `ServiceDependencyDiscovery.ts`)
//! - `TelemetryEntity:PruneStaleEntities` (`PruneStaleEntities.ts`)
//!
//! Uses Node's exact lowercase `EntityType` strings, 16-hex SHA-256 canonical `entityKey`
//! hashes, `'depends-on'` relationship type, latest-window overwrite metrics and keyset
//! pagination with zero arbitrary 500-row installation caps.

use crate::database_discovery::{
    date_time_sql, discover_database_servers, AutoCreateBudget, DatabaseDiscoverySettings,
};
use crate::message_queue_discovery::{
    discover_message_queues, messaging_metric_projects, MessageQueueDiscoverySettings,
    QueueAutoCreateBudget,
};
use crate::service_dependencies::{
    client_span_sql, read_rows, service_graph_sql, trace_linked_sql, write_dependency_graph,
    ClientSpanRow, DependencyRows, DependencyWindow, ServiceGraphRow, TraceLinkedRow,
    MAX_ENTRY_SPANS, MAX_ROWS_PER_SOURCE, SERVICE_GRAPH_REQUEST_TOTAL_METRIC,
};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Utc};
use ou_db_pg::inventory_items::written_by_a_person_sql;
use ou_runtime::job_failures::one_failed;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use ou_workers::ExecutorDeps;
use sqlx::types::{JsonValue, Uuid};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// Job name for `TelemetryEntity:ComputeServiceDependencies`.
pub const COMPUTE_SERVICE_DEPENDENCIES_JOB: &str = "TelemetryEntity:ComputeServiceDependencies";
/// Job name for `TelemetryEntity:PruneStaleEntities`.
pub const PRUNE_STALE_ENTITIES_JOB: &str = "TelemetryEntity:PruneStaleEntities";

const PRUNE_BATCH_SIZE: i64 = 1000;
/// `WINDOW_MINUTES`: a little past the job's ten minutes, so a slow or missed run leaves no gap.
const DEPENDENCY_WINDOW_MINUTES: i64 = 15;
/// `MAX_PROJECTS_PER_RUN`.
const MAX_PROJECTS_PER_RUN: usize = 1000;
const RELATIONSHIP_TTL_DAYS: i64 = 30;

/// Exact Node lowercase `EntityType` TTL table (`PruneStaleEntities.ts`).
pub const DISCOVERED_ENTITY_TTL_HOURS: [(&str, i64); 28] = [
    // 24 hours: ephemeral workloads & instances
    ("k8s.pod", 24),
    ("k8s.deployment", 24),
    ("service.instance", 24),
    ("container", 24),
    ("process", 24),
    ("proxmox.guest", 24),
    ("openstack.instance", 24),
    ("vmware.vm", 24),
    // 7 days (168 hours): mid-lived infrastructure & dependency targets
    ("k8s.node", 7 * 24),
    ("k8s.namespace", 7 * 24),
    ("proxmox.node", 7 * 24),
    ("openstack.hypervisor", 7 * 24),
    ("vmware.host", 7 * 24),
    ("vmware.cluster", 7 * 24),
    ("vmware.datastore", 7 * 24),
    ("database", 7 * 24),
    ("remote.service", 7 * 24),
    // 30 days (720 hours): durable services, hosts, clusters, arrays, pools
    ("telemetry.sdk", 30 * 24),
    ("service", 30 * 24),
    ("host", 30 * 24),
    ("k8s.cluster", 30 * 24),
    ("proxmox.cluster", 30 * 24),
    ("openstack.cloud", 30 * 24),
    ("ceph.cluster", 30 * 24),
    ("storage.array", 30 * 24),
    ("vmware.vcenter", 30 * 24),
    ("xcp_ng.pool", 30 * 24),
    ("docker.swarm.cluster", 30 * 24),
];

/// Registers the two Node-faithful telemetry entity jobs on `registry`, overriding
/// the legacy `ou-workers` implementations.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let exec = Arc::new(TelemetryEntityJobsExecutor { deps: deps.clone() });
    registry.register_job(
        COMPUTE_SERVICE_DEPENDENCIES_JOB,
        Arc::clone(&exec) as Arc<dyn DomainJobExecutor>,
    );
    registry.register_job(PRUNE_STALE_ENTITIES_JOB, exec);
}

#[derive(Debug, Clone)]
struct TelemetryEntityJobsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for TelemetryEntityJobsExecutor {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let count = match spec.name {
            COMPUTE_SERVICE_DEPENDENCIES_JOB => {
                compute_service_dependencies(&self.deps, &ctx.deadline).await?
            }
            PRUNE_STALE_ENTITIES_JOB => prune_stale_entities(&self.deps, &ctx.deadline).await?,
            other => {
                return Err(HandlerError::Failed(format!(
                    "Unexpected job routed to TelemetryEntityJobsExecutor: {other}"
                )));
            }
        };
        Ok(JobExecutionResult {
            records_processed: count,
            summary: format!("{}: processed {count} record(s).", spec.name),
        })
    }
}

// ============================================================================
// SHA-256 + Canonical EntityKey (`EntityKey.ts`)
// ============================================================================

fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    ou_crypto::sha256_bytes(input)
}

fn escape_identity_token(token: &str) -> String {
    let mut out = String::with_capacity(token.len());
    for ch in token.chars() {
        if matches!(ch, '\\' | '|' | '=') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Computes the exact 16-lowercase-hex-char SHA-256 canonical entity key matching
/// `Common/Utils/Telemetry/EntityKey.ts::computeEntityKey`.
pub fn compute_entity_key(
    project_id: &str,
    entity_type: &str,
    attrs: &BTreeMap<String, String>,
) -> String {
    let mut preimage = String::with_capacity(project_id.len() + 64);
    preimage.push_str(project_id);
    preimage.push('|');
    preimage.push_str(entity_type);
    preimage.push('|');
    for (idx, (k, v)) in attrs.iter().enumerate() {
        if idx > 0 {
            preimage.push('|');
        }
        preimage.push_str(&escape_identity_token(k));
        preimage.push('=');
        preimage.push_str(&escape_identity_token(&v.trim().to_lowercase()));
    }
    let digest = sha256_bytes(preimage.as_bytes());
    let mut hex = String::with_capacity(16);
    for b in &digest[..8] {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// Truncates `ts` to UTC midnight (`InventoryLastSeen.ts`).
pub fn coarse_last_seen_day(ts: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(ts.year(), ts.month(), ts.day(), 0, 0, 0)
        .single()
        .unwrap_or(ts)
}

fn json_str(row: &JsonValue, key: &str) -> String {
    match row.get(key) {
        Some(JsonValue::String(s)) => s.trim().to_string(),
        Some(JsonValue::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

// ============================================================================
// 1. TelemetryEntity:ComputeServiceDependencies
// ============================================================================

/// `TelemetryEntity:ComputeServiceDependencies` (`ComputeServiceDependencies.ts`): for each
/// project with telemetry in the last 15 minutes, from the one after the project the last run
/// started last until the run's deadline (`JobRotation`), the service map's edges from the
/// three sources (`service_dependencies`), then the databases and the message queues services
/// use from the same window, then the edges and the nodes they reference written to the
/// registry. Answers how many edges were written.
pub async fn compute_service_dependencies(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let Some(ref ch) = deps.clickhouse else {
        return Ok(0);
    };
    let now = Utc::now();
    let window_start = now - ChronoDuration::minutes(DEPENDENCY_WINDOW_MINUTES);
    let start_sql = date_time_sql(window_start);
    let end_sql = date_time_sql(now);

    let projects =
        projects_with_recent_telemetry(ch, window_start, now, &start_sql, &end_sql).await;
    if projects.is_empty() {
        return Ok(0);
    }

    let database_settings = DatabaseDiscoverySettings::of(&deps.env);
    let mut database_budget = AutoCreateBudget::default();
    let queue_settings = MessageQueueDiscoverySettings::of(&deps.env);
    let mut queue_budget = QueueAutoCreateBudget::default();
    let cursor = read_cursor(deps.cache.as_ref(), COMPUTE_SERVICE_DEPENDENCIES_JOB).await;
    let total = projects.len();
    let ordered = order_for_rotation(
        projects,
        |project| Some(project.to_string()),
        cursor.as_deref(),
    );
    let mut rotation = RotationRun::new(deps.cache.as_ref(), COMPUTE_SERVICE_DEPENDENCIES_JOB);
    let mut written = 0u64;
    for (key, project_id) in ordered {
        if !rotation.begin(&key, deadline).await {
            break;
        }
        let window = DependencyWindow {
            project_id: project_id.to_string(),
            start_sql: start_sql.clone(),
            end_sql: end_sql.clone(),
            max_entry_spans: MAX_ENTRY_SPANS,
            max_rows: MAX_ROWS_PER_SOURCE,
        };
        let rows = DependencyRows {
            traced: read_source(
                ch,
                &window,
                "trace-linked calls",
                &trace_linked_sql(&window),
            )
            .await
            .iter()
            .map(TraceLinkedRow::of_json)
            .collect(),
            client: read_source(
                ch,
                &window,
                "client span dependencies",
                &client_span_sql(&window),
            )
            .await
            .iter()
            .map(ClientSpanRow::of_json)
            .collect(),
            graph: read_source(
                ch,
                &window,
                "service graph metrics",
                &service_graph_sql(&window),
            )
            .await
            .iter()
            .map(ServiceGraphRow::of_json)
            .collect(),
        };

        // Databases from the same window, after the dependency scans (both read the window's
        // attribute maps), whatever the edges come to; it never fails
        // (`discoverDatabaseServersForProject`).
        discover_database_servers(
            deps,
            ch,
            project_id,
            window_start,
            now,
            &database_settings,
            &mut database_budget,
        )
        .await;
        // Queues after the databases, for the same reason (`discoverMessageQueuesForProject`).
        discover_message_queues(
            deps,
            ch,
            project_id,
            window_start,
            now,
            &queue_settings,
            &mut queue_budget,
        )
        .await;

        match write_dependency_graph(&deps.pool, project_id, &rows, now).await {
            Ok(edges) => written = written.saturating_add(edges),
            Err(error) => {
                tracing::error!(
                    "ComputeServiceDependencies: failed for project {project_id}: {error}"
                );
                one_failed("projects", &error);
            }
        }
    }
    rotation.finish(total);
    if written > 0 {
        tracing::debug!(
            "ComputeServiceDependencies: reconciled {written} depends-on edge(s) across {total} project(s)."
        );
    }
    Ok(written)
}

/// One source's rows for one project: none when it fails, which costs the project not the
/// other two; a source at its cap is said to have been cut short.
async fn read_source(
    ch: &ou_db_ch::ClickHouseClient,
    window: &DependencyWindow,
    name: &str,
    sql: &str,
) -> Vec<JsonValue> {
    match read_rows(ch, sql).await {
        Ok(rows) => {
            if rows.len() >= window.max_rows {
                tracing::warn!(
                    "ComputeServiceDependencies: {name} for project {} reached the {}-row cap in the window; rows past it were not read this run, so their edges were not refreshed",
                    window.project_id,
                    window.max_rows
                );
            }
            rows
        }
        Err(error) => {
            tracing::error!(
                "ComputeServiceDependencies: {name} failed for project {}: {error}",
                window.project_id
            );
            one_failed("projects", &error);
            Vec::new()
        }
    }
}

/// `findProjectsWithRecentTelemetry`: the projects with spans, service graph counters or
/// broker metrics in the window.
async fn projects_with_recent_telemetry(
    ch: &ou_db_ch::ClickHouseClient,
    window_start: DateTime<Utc>,
    now: DateTime<Utc>,
    start_sql: &str,
    end_sql: &str,
) -> Vec<Uuid> {
    let mut projects: HashSet<Uuid> = HashSet::new();
    let span_sql = format!(
        "SELECT DISTINCT toString(projectId) AS projectId FROM SpanItemV3 \
         WHERE startTime >= {start_sql} AND startTime < {end_sql} \
         LIMIT {MAX_PROJECTS_PER_RUN} \
         SETTINGS max_execution_time = 60, timeout_overflow_mode = 'break', max_memory_usage = 2000000000, max_bytes_before_external_group_by = 1000000000, max_bytes_before_external_sort = 1000000000"
    );
    match read_rows(ch, &span_sql).await {
        Ok(rows) => projects.extend(
            rows.iter()
                .filter_map(|row| Uuid::parse_str(&json_str(row, "projectId")).ok()),
        ),
        Err(error) => {
            tracing::error!("ComputeServiceDependencies: span project scan failed: {error}");
            one_failed("projects", &error);
        }
    }
    let metric_sql = format!(
        "SELECT DISTINCT toString(projectId) AS projectId FROM MetricItemV3 \
         WHERE name = '{SERVICE_GRAPH_REQUEST_TOTAL_METRIC}' AND time >= {start_sql} AND time < {end_sql} \
         LIMIT {MAX_PROJECTS_PER_RUN} \
         SETTINGS max_execution_time = 60, timeout_overflow_mode = 'break', max_memory_usage = 2000000000, max_bytes_before_external_group_by = 1000000000, max_bytes_before_external_sort = 1000000000"
    );
    // The counters are an optional source: never let them block the span edges.
    match read_rows(ch, &metric_sql).await {
        Ok(rows) => projects.extend(
            rows.iter()
                .filter_map(|row| Uuid::parse_str(&json_str(row, "projectId")).ok()),
        ),
        Err(error) => {
            tracing::error!(
                "ComputeServiceDependencies: service graph project scan failed: {error}"
            );
            one_failed("projects", &error);
        }
    }
    // Projects whose brokers report queues: a queue only a collector's broker metrics name
    // would never be discovered in a project no application sends spans to.
    projects.extend(
        messaging_metric_projects(
            ch,
            window_start,
            now,
            i64::try_from(MAX_PROJECTS_PER_RUN).unwrap_or(i64::MAX),
        )
        .await,
    );
    projects.into_iter().collect()
}

// ============================================================================
// 2. TelemetryEntity:PruneStaleEntities
// ============================================================================

/// Takes the discovered items out of Inventory that have been silent for longer than their kind's
/// window (`PruneStaleEntities.ts`), by both `lastSeenAt` and `coarseLastSeenAt`, and deletes the
/// discovered relationships not seen for thirty days. An item that a person wrote on is archived,
/// not deleted (#20444): once, so that one a person takes back stays in the list. Telemetry brings
/// it back ([`ou_db_pg::inventory_items::bring_back`]).
pub async fn prune_stale_entities(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    let now = Utc::now();
    let mut taken_out = 0u64;
    let silent = r#"i."source" = 'discovered' AND i."entityType" = $1 AND i."lastSeenAt" < $2
                    AND (i."coarseLastSeenAt" IS NULL OR i."coarseLastSeenAt" < $2)"#;
    let written = written_by_a_person_sql("i");
    let archive = format!(
        r#"UPDATE "InventoryItem" AS i
           SET "isArchived" = TRUE, "archivedAt" = now(), "autoArchivedAt" = now(), "updatedAt" = now()
           WHERE i."_id" IN (
               SELECT i."_id" FROM "InventoryItem" AS i
               WHERE {silent} AND NOT i."isArchived" AND i."autoArchivedAt" IS NULL AND {written}
               ORDER BY i."_id" ASC
               LIMIT $3
           )"#
    );
    let delete = format!(
        r#"DELETE FROM "InventoryItem" AS i
           WHERE i."_id" IN (
               SELECT i."_id" FROM "InventoryItem" AS i
               WHERE {silent} AND NOT {written}
               ORDER BY i."_id" ASC
               LIMIT $3
           ) AND NOT {written}"#
    );

    for &(entity_type, ttl_hours) in &DISCOVERED_ENTITY_TTL_HOURS {
        let cutoff = now - ChronoDuration::hours(ttl_hours);
        for statement in [&archive, &delete] {
            while !deadline.has_passed() {
                let res = sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
                    .bind(entity_type)
                    .bind(cutoff)
                    .bind(PRUNE_BATCH_SIZE)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?;
                let n = res.rows_affected();
                taken_out = taken_out.saturating_add(n);
                if i64::try_from(n).unwrap_or(0) < PRUNE_BATCH_SIZE {
                    break;
                }
            }
        }
    }

    if !deadline.has_passed() {
        let edge_cutoff = now - ChronoDuration::days(RELATIONSHIP_TTL_DAYS);
        loop {
            if deadline.has_passed() {
                break;
            }
            let res = sqlx::query(
                r#"DELETE FROM "InventoryItemRelationship"
                   WHERE "_id" IN (
                       SELECT "_id"
                       FROM "InventoryItemRelationship"
                       WHERE "source" = 'discovered'
                         AND "lastSeenAt" < $1
                         AND ("coarseLastSeenAt" IS NULL OR "coarseLastSeenAt" < $1)
                       ORDER BY "_id" ASC
                       LIMIT $2
                   )"#,
            )
            .bind(edge_cutoff)
            .bind(PRUNE_BATCH_SIZE)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            let n = res.rows_affected();
            taken_out = taken_out.saturating_add(n);
            if i64::try_from(n).unwrap_or(0) < PRUNE_BATCH_SIZE {
                break;
            }
        }
    }

    Ok(taken_out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_workers::execution::{DeadlineReason, JobDeadline};
    use serde_json::json;
    use std::sync::Arc;

    #[test]
    fn entity_key_escapes_special_characters_and_json_str_handles_numbers_and_nulls() {
        let mut attrs = BTreeMap::new();
        attrs.insert("k|1=a\\b".to_string(), "V|2=c\\d".to_string());
        attrs.insert("other".to_string(), "val".to_string());
        let key = compute_entity_key("proj-1", "service", &attrs);
        assert_eq!(key.len(), 16);
        let obj = json!({ "s": "  hi ", "n": 42, "b": true });
        assert_eq!(json_str(&obj, "s"), "hi");
        assert_eq!(json_str(&obj, "n"), "42");
        assert_eq!(json_str(&obj, "b"), "");
        assert_eq!(json_str(&obj, "missing"), "");
    }

    #[tokio::test]
    async fn prune_and_dependencies_respect_a_passed_deadline_and_handle_an_unreachable_db(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let bad_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(150))
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(bad_pool.clone(), None)),
            PgServiceConfig::default(),
        );
        let deps = ExecutorDeps::new(
            bad_pool,
            Arc::new(service),
            Arc::new(ou_cache::LocalCacheBackend::new(32)),
        );

        let passed = JobDeadline::none();
        passed.end(DeadlineReason::Shutdown("stop".into()));
        assert_eq!(prune_stale_entities(&deps, &passed).await?, 0);

        assert!(prune_stale_entities(&deps, &JobDeadline::none())
            .await
            .is_err());

        // ComputeServiceDependencies: passed deadline -> Ok(0); missing ClickHouse -> Ok(0);
        // unreachable ClickHouse -> logs span/metric scan errors and returns Ok(0).
        assert_eq!(compute_service_dependencies(&deps, &passed).await?, 0);
        assert_eq!(
            compute_service_dependencies(&deps, &JobDeadline::none()).await?,
            0
        );
        let bad_ch =
            ou_db_ch::ClickHouseClient::new(ou_db_ch::ClickHouseConfig::new("http://127.0.0.1:1"))?;
        let deps_ch = deps.with_clickhouse(bad_ch.clone());
        assert_eq!(
            compute_service_dependencies(&deps_ch, &JobDeadline::none()).await?,
            0
        );

        // Direct `read_source` error branch returns empty Vec.
        let win = DependencyWindow {
            project_id: Uuid::new_v4().to_string(),
            start_sql: "'2026-01-01 00:00:00'".to_string(),
            end_sql: "'2026-01-01 00:15:00'".to_string(),
            max_entry_spans: 10,
            max_rows: 1,
        };
        assert!(read_source(&bad_ch, &win, "test source", "SELECT 1")
            .await
            .is_empty());

        Ok(())
    }
}
