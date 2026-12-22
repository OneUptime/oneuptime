//! Telemetry entity registry & service dependency background jobs (`#14440` Finding 3):
//! - `TelemetryEntity:SyncInventoryEntities` (`InventoryEntityRegistry.ts`)
//! - `TelemetryEntity:ComputeServiceDependencies` (`ComputeServiceDependencies.ts` + `ServiceDependencyDiscovery.ts`)
//! - `TelemetryEntity:PruneStaleEntities` (`PruneStaleEntities.ts`)
//!
//! Uses Node's exact lowercase `EntityType` strings, 16-hex SHA-256 canonical `entityKey`
//! hashes, `'depends-on'` relationship type, latest-window overwrite metrics, keyset
//! pagination with zero arbitrary 500-row installation caps, and orphan sweeps.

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
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::rotation::{order_for_rotation, read_cursor, RotationRun};
use ou_workers::ExecutorDeps;
use sqlx::types::{JsonValue, Uuid};
use sqlx::Row;
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// Job name for `TelemetryEntity:SyncInventoryEntities`.
pub const SYNC_INVENTORY_ENTITIES_JOB: &str = "TelemetryEntity:SyncInventoryEntities";
/// Job name for `TelemetryEntity:ComputeServiceDependencies`.
pub const COMPUTE_SERVICE_DEPENDENCIES_JOB: &str = "TelemetryEntity:ComputeServiceDependencies";
/// Job name for `TelemetryEntity:PruneStaleEntities`.
pub const PRUNE_STALE_ENTITIES_JOB: &str = "TelemetryEntity:PruneStaleEntities";

const SYNC_PAGE_SIZE: i64 = 1000;
const PRUNE_BATCH_SIZE: i64 = 1000;
/// `WINDOW_MINUTES`: a little past the job's ten minutes, so a slow or missed run leaves no gap.
const DEPENDENCY_WINDOW_MINUTES: i64 = 15;
/// `MAX_PROJECTS_PER_RUN`.
const MAX_PROJECTS_PER_RUN: usize = 1000;
const RELATIONSHIP_TTL_DAYS: i64 = 30;

/// Exact 7 poller-collected inventory tables mirrored with `source = 'inventory'`
/// (`InventoryEntityRegistry.ts`). `Service`, `Host`, and `KubernetesCluster` are
/// deliberately NOT here — they are registered as `source = 'discovered'` by OTLP
/// `EntityRegistry` so upgraded installs never duplicate services or hosts.
struct InventorySourceSpec {
    table: &'static str,
    entity_type: &'static str,
    resource_type: &'static str,
    has_is_archived: bool,
}

const INVENTORY_SOURCES: [InventorySourceSpec; 7] = [
    InventorySourceSpec {
        table: "NetworkDevice",
        entity_type: "network.device",
        resource_type: "NetworkDevice",
        has_is_archived: true,
    },
    InventorySourceSpec {
        table: "CloudResource",
        entity_type: "cloud.resource",
        resource_type: "CloudResource",
        has_is_archived: true,
    },
    InventorySourceSpec {
        table: "ServerlessFunction",
        entity_type: "serverless.function",
        resource_type: "ServerlessFunction",
        has_is_archived: true,
    },
    InventorySourceSpec {
        table: "RumApplication",
        entity_type: "rum.application",
        resource_type: "RumApplication",
        has_is_archived: true,
    },
    InventorySourceSpec {
        table: "IoTDevice",
        entity_type: "iot.device",
        resource_type: "IoTDevice",
        has_is_archived: false,
    },
    InventorySourceSpec {
        table: "DockerHost",
        entity_type: "docker.host",
        resource_type: "DockerHost",
        has_is_archived: true,
    },
    InventorySourceSpec {
        table: "PodmanHost",
        entity_type: "podman.host",
        resource_type: "PodmanHost",
        has_is_archived: true,
    },
];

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

/// Registers the three Node-faithful telemetry entity jobs on `registry`, overriding
/// the legacy `ou-workers` implementations.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let exec = Arc::new(TelemetryEntityJobsExecutor { deps: deps.clone() });
    registry.register_job(
        SYNC_INVENTORY_ENTITIES_JOB,
        Arc::clone(&exec) as Arc<dyn DomainJobExecutor>,
    );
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
            SYNC_INVENTORY_ENTITIES_JOB => {
                sync_inventory_entities(&self.deps, &ctx.deadline).await?
            }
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

fn btree_to_json(map: &BTreeMap<String, String>) -> JsonValue {
    let mut obj = sqlx::types::JsonValue::Object(Default::default());
    if let JsonValue::Object(ref mut m) = obj {
        for (k, v) in map {
            m.insert(k.clone(), JsonValue::String(v.clone()));
        }
    }
    obj
}

fn json_str(row: &JsonValue, key: &str) -> String {
    match row.get(key) {
        Some(JsonValue::String(s)) => s.trim().to_string(),
        Some(JsonValue::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

// ============================================================================
// 1. TelemetryEntity:SyncInventoryEntities
// ============================================================================

/// Projects the 7 poller-collected inventory tables into `"InventoryItem"` with
/// `source = 'inventory'`, Node's exact lowercase `entityType` & 16-hex SHA-256
/// `entityKey`, keyset paging, and orphan sweep.
pub async fn sync_inventory_entities(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let coarse_day = coarse_last_seen_day(now);
    let mut total_processed = 0u64;

    for spec in &INVENTORY_SOURCES {
        if deadline.has_passed() {
            break;
        }
        let mut live_ids: HashSet<Uuid> = HashSet::new();
        let mut after_id: Option<Uuid> = None;
        let mut completed_forward = true;

        let select_sql = if spec.has_is_archived {
            format!(
                r#"SELECT "_id", "projectId", "name", COALESCE("isArchived", FALSE) AS "isArchived"
                   FROM "{}"
                   WHERE "deletedAt" IS NULL
                     AND ($1::uuid IS NULL OR "_id" > $1)
                   ORDER BY "_id" ASC
                   LIMIT $2"#,
                spec.table
            )
        } else {
            format!(
                r#"SELECT "_id", "projectId", "name", FALSE AS "isArchived"
                   FROM "{}"
                   WHERE "deletedAt" IS NULL
                     AND ($1::uuid IS NULL OR "_id" > $1)
                   ORDER BY "_id" ASC
                   LIMIT $2"#,
                spec.table
            )
        };

        loop {
            if deadline.has_passed() {
                completed_forward = false;
                break;
            }
            let rows = match sqlx::query(sqlx::AssertSqlSafe(select_sql.as_str()))
                .bind(after_id)
                .bind(SYNC_PAGE_SIZE)
                .fetch_all(&deps.pool)
                .await
            {
                Ok(r) => r,
                Err(err) => {
                    tracing::warn!(
                        table = spec.table,
                        error = %err,
                        "SyncInventoryEntities failed reading source table"
                    );
                    completed_forward = false;
                    break;
                }
            };
            if rows.is_empty() {
                break;
            }
            let page_len = rows.len();

            let mut ins_ids: Vec<Uuid> = Vec::with_capacity(page_len);
            let mut proj_ids: Vec<Uuid> = Vec::with_capacity(page_len);
            let mut keys: Vec<String> = Vec::with_capacity(page_len);
            let mut names: Vec<String> = Vec::with_capacity(page_len);
            let mut res_ids: Vec<Uuid> = Vec::with_capacity(page_len);
            let mut ident_jsons: Vec<JsonValue> = Vec::with_capacity(page_len);
            let mut archived_flags: Vec<bool> = Vec::with_capacity(page_len);

            for row in &rows {
                let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                    continue;
                };
                after_id = Some(id);
                let Ok(project_id) = row.try_get::<Uuid, _>("projectId") else {
                    continue;
                };
                live_ids.insert(id);
                let raw_name: String = row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| id.to_string());
                let display_name: String = raw_name.trim().chars().take(100).collect();
                let is_archived: bool = row.try_get("isArchived").unwrap_or(false);

                let mut ident = BTreeMap::new();
                ident.insert("oneuptime.resource.id".to_string(), id.to_string());
                let entity_key =
                    compute_entity_key(&project_id.to_string(), spec.entity_type, &ident);

                ins_ids.push(Uuid::new_v4());
                proj_ids.push(project_id);
                keys.push(entity_key);
                names.push(display_name);
                res_ids.push(id);
                ident_jsons.push(btree_to_json(&ident));
                archived_flags.push(is_archived);
            }

            if !proj_ids.is_empty() {
                let res = sqlx::query(
                    r#"INSERT INTO "InventoryItem" (
                           "_id", "createdAt", "updatedAt", "version", "projectId",
                           "entityType", "entityKey", "displayName",
                           "identifyingAttributes", "source",
                           "resourceType", "resourceId",
                           "firstSeenAt", "lastSeenAt", "coarseLastSeenAt",
                           "isArchived", "createdByActorType"
                       )
                       SELECT u.id, $10, $10, 1, u.project_id,
                              $8, u.entity_key, u.display_name,
                              u.ident, 'inventory',
                              $9, u.res_id,
                              $10, $10, $11,
                              u.is_archived, 'System'
                       FROM UNNEST(
                           $1::uuid[], $2::uuid[], $3::text[], $4::text[],
                           $5::uuid[], $6::jsonb[], $7::bool[]
                       ) AS u(id, project_id, entity_key, display_name, res_id, ident, is_archived)
                       ON CONFLICT ("projectId", "entityType", "entityKey") DO UPDATE
                       SET "displayName" = EXCLUDED."displayName",
                           "identifyingAttributes" = EXCLUDED."identifyingAttributes",
                           "source" = 'inventory',
                           "resourceType" = EXCLUDED."resourceType",
                           "resourceId" = EXCLUDED."resourceId",
                           "lastSeenAt" = EXCLUDED."lastSeenAt",
                           "coarseLastSeenAt" = GREATEST(COALESCE("InventoryItem"."coarseLastSeenAt", EXCLUDED."coarseLastSeenAt"), EXCLUDED."coarseLastSeenAt"),
                           "isArchived" = EXCLUDED."isArchived",
                           "deletedAt" = NULL,
                           "updatedAt" = EXCLUDED."updatedAt""#,
                )
                .bind(&ins_ids)
                .bind(&proj_ids)
                .bind(&keys)
                .bind(&names)
                .bind(&res_ids)
                .bind(&ident_jsons)
                .bind(&archived_flags)
                .bind(spec.entity_type)
                .bind(spec.resource_type)
                .bind(now)
                .bind(coarse_day)
                .execute(&deps.pool)
                .await
                .map_err(failed)?;
                total_processed = total_processed.saturating_add(res.rows_affected());
            }

            if i64::try_from(page_len).unwrap_or(0) < SYNC_PAGE_SIZE {
                break;
            }
        }

        // Orphan sweep: only runs if the full forward scan completed without deadline interruption.
        if completed_forward && !deadline.has_passed() {
            let mut inv_after_id: Option<Uuid> = None;
            loop {
                if deadline.has_passed() {
                    break;
                }
                type OrphanInventoryRow =
                    (Uuid, Uuid, String, Option<Uuid>, Option<JsonValue>, bool);
                let inv_rows: Vec<OrphanInventoryRow> = sqlx::query_as(
                    r#"SELECT "_id", "projectId", "entityKey", "resourceId", "customFields",
                                  COALESCE("isArchived", FALSE)
                           FROM "InventoryItem"
                           WHERE "source" = 'inventory'
                             AND "entityType" = $1
                             AND "deletedAt" IS NULL
                             AND ($2::uuid IS NULL OR "_id" > $2)
                           ORDER BY "_id" ASC
                           LIMIT $3"#,
                )
                .bind(spec.entity_type)
                .bind(inv_after_id)
                .bind(SYNC_PAGE_SIZE)
                .fetch_all(&deps.pool)
                .await
                .map_err(failed)?;

                if inv_rows.is_empty() {
                    break;
                }
                let page_len = inv_rows.len();
                inv_after_id = inv_rows.last().map(|r| r.0);

                let mut to_delete_ids: Vec<Uuid> = Vec::new();
                let mut to_delete_keys: Vec<(Uuid, String)> = Vec::new();
                let mut to_archive_ids: Vec<Uuid> = Vec::new();

                for (inv_id, proj_id, entity_key, resource_id, custom_fields, is_archived) in
                    inv_rows
                {
                    let is_live = resource_id.is_some_and(|rid| live_ids.contains(&rid));
                    if is_live {
                        continue;
                    }
                    let has_custom_fields = custom_fields
                        .as_ref()
                        .and_then(JsonValue::as_object)
                        .is_some_and(|m| !m.is_empty());
                    if has_custom_fields {
                        if !is_archived {
                            to_archive_ids.push(inv_id);
                        }
                    } else {
                        to_delete_ids.push(inv_id);
                        to_delete_keys.push((proj_id, entity_key));
                    }
                }

                if !to_archive_ids.is_empty() {
                    let res = sqlx::query(
                        r#"UPDATE "InventoryItem"
                           SET "isArchived" = TRUE,
                               "archivedAt" = $2,
                               "updatedAt" = $2
                           WHERE "_id" = ANY($1::uuid[])"#,
                    )
                    .bind(&to_archive_ids)
                    .bind(now)
                    .execute(&deps.pool)
                    .await
                    .map_err(failed)?;
                    total_processed = total_processed.saturating_add(res.rows_affected());
                }

                if !to_delete_ids.is_empty() {
                    let del_proj_ids: Vec<Uuid> = to_delete_keys.iter().map(|(p, _)| *p).collect();
                    let del_keys: Vec<String> =
                        to_delete_keys.iter().map(|(_, k)| k.clone()).collect();
                    if let Err(err) = sqlx::query(
                        r#"DELETE FROM "InventoryItemRelationship" AS r
                           USING UNNEST($1::uuid[], $2::text[]) AS u(project_id, entity_key)
                           WHERE r."projectId" = u.project_id
                             AND (r."fromEntityKey" = u.entity_key OR r."toEntityKey" = u.entity_key)"#,
                    )
                    .bind(&del_proj_ids)
                    .bind(&del_keys)
                    .execute(&deps.pool)
                    .await
                    {
                        tracing::warn!(
                            entity_type = spec.entity_type,
                            count = del_keys.len(),
                            error = %err,
                            "SyncInventoryEntities failed deleting orphaned InventoryItemRelationship rows"
                        );
                    }

                    let res =
                        sqlx::query(r#"DELETE FROM "InventoryItem" WHERE "_id" = ANY($1::uuid[])"#)
                            .bind(&to_delete_ids)
                            .execute(&deps.pool)
                            .await
                            .map_err(failed)?;
                    total_processed = total_processed.saturating_add(res.rows_affected());
                }

                if i64::try_from(page_len).unwrap_or(0) < SYNC_PAGE_SIZE {
                    break;
                }
            }
        }
    }

    Ok(total_processed)
}

// ============================================================================
// 2. TelemetryEntity:ComputeServiceDependencies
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
            Err(error) => tracing::error!(
                "ComputeServiceDependencies: failed for project {project_id}: {error}"
            ),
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
            tracing::error!("ComputeServiceDependencies: span project scan failed: {error}")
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
        Err(error) => tracing::error!(
            "ComputeServiceDependencies: service graph project scan failed: {error}"
        ),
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
// 3. TelemetryEntity:PruneStaleEntities
// ============================================================================

/// Hard-deletes stale `source = 'discovered'` `"InventoryItem"` and
/// `"InventoryItemRelationship"` rows matching Node's exact lowercase `EntityType` TTLs
/// (`PruneStaleEntities.ts`), checking both `lastSeenAt` and `coarseLastSeenAt`.
pub async fn prune_stale_entities(
    deps: &ExecutorDeps,
    deadline: &ou_workers::execution::JobDeadline,
) -> Result<u64, HandlerError> {
    let now = Utc::now();
    let mut deleted = 0u64;

    for &(entity_type, ttl_hours) in &DISCOVERED_ENTITY_TTL_HOURS {
        if deadline.has_passed() {
            break;
        }
        let cutoff = now - ChronoDuration::hours(ttl_hours);
        loop {
            if deadline.has_passed() {
                break;
            }
            let res = sqlx::query(
                r#"DELETE FROM "InventoryItem"
                   WHERE "_id" IN (
                       SELECT "_id"
                       FROM "InventoryItem"
                       WHERE "source" = 'discovered'
                         AND "entityType" = $1
                         AND "lastSeenAt" < $2
                         AND ("coarseLastSeenAt" IS NULL OR "coarseLastSeenAt" < $2)
                       ORDER BY "_id" ASC
                       LIMIT $3
                   )"#,
            )
            .bind(entity_type)
            .bind(cutoff)
            .bind(PRUNE_BATCH_SIZE)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            let n = res.rows_affected();
            deleted = deleted.saturating_add(n);
            if i64::try_from(n).unwrap_or(0) < PRUNE_BATCH_SIZE {
                break;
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
            deleted = deleted.saturating_add(n);
            if i64::try_from(n).unwrap_or(0) < PRUNE_BATCH_SIZE {
                break;
            }
        }
    }

    Ok(deleted)
}

/// Ensures `pool` has a helper for tests to verify entity key parity.
pub fn entity_key_for_inventory_row(project_id: &str, entity_type: &str, row_id: &str) -> String {
    let mut ident = BTreeMap::new();
    ident.insert("oneuptime.resource.id".to_string(), row_id.to_string());
    compute_entity_key(project_id, entity_type, &ident)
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
        assert_eq!(
            entity_key_for_inventory_row("proj-1", "host", "id-1").len(),
            16
        );
        let obj = json!({ "s": "  hi ", "n": 42, "b": true });
        assert_eq!(json_str(&obj, "s"), "hi");
        assert_eq!(json_str(&obj, "n"), "42");
        assert_eq!(json_str(&obj, "b"), "");
        assert_eq!(json_str(&obj, "missing"), "");
    }

    #[tokio::test]
    async fn sync_and_prune_respect_passed_deadline_and_handle_unreachable_db(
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
        assert_eq!(sync_inventory_entities(&deps, &passed).await?, 0);
        assert_eq!(prune_stale_entities(&deps, &passed).await?, 0);

        // Unreachable DB: sync warns and returns 0, prune returns Err.
        assert_eq!(
            sync_inventory_entities(&deps, &JobDeadline::none()).await?,
            0
        );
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
