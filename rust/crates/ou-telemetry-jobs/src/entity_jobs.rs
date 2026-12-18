//! Telemetry entity registry & service dependency background jobs (`#14440` Finding 3):
//! - `TelemetryEntity:SyncInventoryEntities` (`InventoryEntityRegistry.ts`)
//! - `TelemetryEntity:ComputeServiceDependencies` (`ComputeServiceDependencies.ts` + `ServiceDependencyDiscovery.ts`)
//! - `TelemetryEntity:PruneStaleEntities` (`PruneStaleEntities.ts`)
//!
//! Uses Node's exact lowercase `EntityType` strings, 16-hex SHA-256 canonical `entityKey`
//! hashes, `'depends-on'` relationship type, latest-window overwrite metrics, keyset
//! pagination with zero arbitrary 500-row installation caps, and orphan sweeps.

use crate::database_discovery::{
    discover_database_servers, AutoCreateBudget, DatabaseDiscoverySettings,
};
use crate::message_queue_discovery::{
    discover_message_queues, messaging_metric_projects, MessageQueueDiscoverySettings,
    QueueAutoCreateBudget,
};
use async_trait::async_trait;
use chrono::{DateTime, Datelike, Duration as ChronoDuration, TimeZone, Utc};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::ExecutorDeps;
use sqlx::types::{JsonValue, Uuid};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// Job name for `TelemetryEntity:SyncInventoryEntities`.
pub const SYNC_INVENTORY_ENTITIES_JOB: &str = "TelemetryEntity:SyncInventoryEntities";
/// Job name for `TelemetryEntity:ComputeServiceDependencies`.
pub const COMPUTE_SERVICE_DEPENDENCIES_JOB: &str = "TelemetryEntity:ComputeServiceDependencies";
/// Job name for `TelemetryEntity:PruneStaleEntities`.
pub const PRUNE_STALE_ENTITIES_JOB: &str = "TelemetryEntity:PruneStaleEntities";

const SYNC_PAGE_SIZE: i64 = 1000;
const PRUNE_BATCH_SIZE: i64 = 1000;
const DEPENDENCY_WINDOW_MINUTES: i64 = 15;
const PARENT_LOOKBACK_MINUTES: i64 = 5;
const MAX_PROJECTS_PER_RUN: usize = 1000;
const MAX_ROWS_PER_SOURCE: usize = 1000;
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
// Pure-Rust SHA-256 + Canonical EntityKey (`EntityKey.ts`)
// ============================================================================

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let bit_len = (input.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(input.len() + 72);
    msg.extend_from_slice(input);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = [0u8; 32];
    for (i, word) in h.iter().enumerate() {
        let bytes = word.to_be_bytes();
        out[i * 4..i * 4 + 4].copy_from_slice(&bytes);
    }
    out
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

fn escape_ch_lit(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

fn json_str(row: &JsonValue, key: &str) -> String {
    match row.get(key) {
        Some(JsonValue::String(s)) => s.trim().to_string(),
        Some(JsonValue::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn json_u64(row: &JsonValue, key: &str) -> u64 {
    match row.get(key) {
        Some(JsonValue::Number(n)) => n
            .as_u64()
            .or_else(|| {
                n.as_f64()
                    .filter(|f| f.is_finite() && *f >= 0.0)
                    .map(|f| f as u64)
            })
            .unwrap_or(0),
        Some(JsonValue::String(s)) => s
            .trim()
            .parse::<u64>()
            .or_else(|_| {
                s.trim().parse::<f64>().map(|f| {
                    if f.is_finite() && f >= 0.0 {
                        f as u64
                    } else {
                        0
                    }
                })
            })
            .unwrap_or(0),
        _ => 0,
    }
}

fn json_f64(row: &JsonValue, key: &str) -> f64 {
    match row.get(key) {
        Some(JsonValue::Number(n)) => n.as_f64().filter(|f| f.is_finite()).unwrap_or(0.0),
        Some(JsonValue::String(s)) => s
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|f| f.is_finite())
            .unwrap_or(0.0),
        _ => 0.0,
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
                    let _ = sqlx::query(
                        r#"DELETE FROM "InventoryItemRelationship" AS r
                           USING UNNEST($1::uuid[], $2::text[]) AS u(project_id, entity_key)
                           WHERE r."projectId" = u.project_id
                             AND (r."fromEntityKey" = u.entity_key OR r."toEntityKey" = u.entity_key)"#,
                    )
                    .bind(&del_proj_ids)
                    .bind(&del_keys)
                    .execute(&deps.pool)
                    .await;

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

#[derive(Debug, Clone)]
struct DepEdgeMetrics {
    priority: u8, // 1 = trace-linked, 2 = unanswered client span, 3 = service-graph metric
    calls: i32,
    errors: i32,
    avg_ms: i32,
}

#[derive(Debug, Clone)]
struct DiscoveredDepEntity {
    entity_type: &'static str,
    entity_key: String,
    display_name: String,
    identifying_attributes: BTreeMap<String, String>,
    descriptive_attributes: BTreeMap<String, String>,
}

fn is_loopback_or_blank(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    lower.is_empty()
        || matches!(
            lower.as_str(),
            "localhost" | "127.0.0.1" | "::1" | "0.0.0.0"
        )
        || lower.contains("[redacted]")
        || lower.contains("[hashed:")
}

fn canonical_service_key_for_name(project_id: &str, name: &str) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert("service.name".to_string(), name.to_string());
    compute_entity_key(project_id, "service", &attrs)
}

/// Computes `depends-on` edges from all 3 ClickHouse sources (trace-linked server/consumer
/// calls, unanswered client/producer spans resolving `database` and `remote.service`, and
/// `traces_service_graph_request_*` metrics), merges by priority without double-counting,
/// reconciles discovered dependency targets into `"InventoryItem"`, and writes latest-window
/// metrics to `"InventoryItemRelationship"` (`relationshipType = 'depends-on'`).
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
    let coarse_day = coarse_last_seen_day(now);
    let win_start = (now - ChronoDuration::minutes(DEPENDENCY_WINDOW_MINUTES))
        .format("%Y-%m-%d %H:%M:%S")
        .to_string();
    let parent_start = (now
        - ChronoDuration::minutes(DEPENDENCY_WINDOW_MINUTES + PARENT_LOOKBACK_MINUTES))
    .format("%Y-%m-%d %H:%M:%S")
    .to_string();
    let win_end = now.format("%Y-%m-%d %H:%M:%S").to_string();

    // Find active projects across SpanItemV3 and MetricItemV3 service graph metrics.
    let mut active_projects: HashSet<Uuid> = HashSet::new();
    let span_proj_sql = format!(
        "SELECT DISTINCT toString(projectId) AS projectId \
         FROM SpanItemV3 \
         WHERE startTime >= '{win_start}' AND startTime <= '{win_end}' \
         LIMIT {MAX_PROJECTS_PER_RUN}"
    );
    if let Ok(rows) = ch
        .query_readonly_json_rows::<JsonValue>(&span_proj_sql, 30)
        .await
    {
        for r in rows {
            if let Ok(pid) = Uuid::parse_str(&json_str(&r, "projectId")) {
                active_projects.insert(pid);
            }
        }
    }
    let metric_proj_sql = format!(
        "SELECT DISTINCT toString(projectId) AS projectId \
         FROM MetricItemV3 \
         WHERE name = 'traces_service_graph_request_total' \
           AND time >= '{win_start}' AND time <= '{win_end}' \
         LIMIT {MAX_PROJECTS_PER_RUN}"
    );
    if let Ok(rows) = ch
        .query_readonly_json_rows::<JsonValue>(&metric_proj_sql, 30)
        .await
    {
        for r in rows {
            if let Ok(pid) = Uuid::parse_str(&json_str(&r, "projectId")) {
                active_projects.insert(pid);
            }
        }
    }

    let window_start = now - ChronoDuration::minutes(DEPENDENCY_WINDOW_MINUTES);
    // Projects whose brokers report queues: without them, a queue only a collector's broker
    // metrics name would never be discovered in a project no application sends spans to.
    active_projects.extend(
        messaging_metric_projects(
            ch,
            window_start,
            now,
            i64::try_from(MAX_PROJECTS_PER_RUN).unwrap_or(i64::MAX),
        )
        .await,
    );

    if active_projects.is_empty() {
        return Ok(0);
    }

    let mut project_list: Vec<Uuid> = active_projects.into_iter().collect();
    project_list.sort();
    let mut total_upserted = 0u64;
    let database_settings = DatabaseDiscoverySettings::of(&deps.env);
    let mut database_budget = AutoCreateBudget::default();
    let queue_settings = MessageQueueDiscoverySettings::of(&deps.env);
    let mut queue_budget = QueueAutoCreateBudget::default();

    for project_id in project_list {
        if deadline.has_passed() {
            break;
        }
        let pid_str = project_id.to_string();
        let pid_esc = escape_ch_lit(&pid_str);

        // The Databases product is fed from the same window, on its own: whatever the edges
        // come to, and never failing them (`discoverDatabaseServersForProject`).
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
        // Queues from the same window, after the databases: one scan of the window's
        // attribute maps at a time (`discoverMessageQueuesForProject`). It never fails either.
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

        // Load project's Service rows so we map primaryEntityId & peer names to canonical service entity keys.
        let svc_rows: Vec<(Uuid, Option<String>, String)> = sqlx::query_as(
            r#"SELECT "_id", "telemetryServiceName", "name"
               FROM "Service"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_all(&deps.pool)
        .await
        .unwrap_or_default();

        let mut service_id_to_key: HashMap<String, String> = HashMap::new();
        let mut service_lower_name_to_key: HashMap<String, String> = HashMap::new();
        for (sid, telem_name, name) in svc_rows {
            let effective = telem_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(name.trim());
            if effective.is_empty() {
                continue;
            }
            let key = canonical_service_key_for_name(&pid_str, effective);
            service_id_to_key.insert(sid.to_string(), key.clone());
            service_lower_name_to_key.insert(effective.to_ascii_lowercase(), key.clone());
            service_lower_name_to_key.insert(name.trim().to_ascii_lowercase(), key);
        }

        let resolve_caller_key = |entity_id: &str, service_entity_key: &str| -> Option<String> {
            if !service_entity_key.is_empty() {
                return Some(service_entity_key.to_string());
            }
            service_id_to_key.get(entity_id).cloned()
        };

        let mut edge_map: HashMap<(String, String), DepEdgeMetrics> = HashMap::new();
        let mut dep_entities: HashMap<(String, String), DiscoveredDepEntity> = HashMap::new();

        let mut insert_edge = |from_key: String, to_key: String, metrics: DepEdgeMetrics| {
            if from_key.is_empty() || to_key.is_empty() || from_key == to_key {
                return;
            }
            edge_map
                .entry((from_key, to_key))
                .and_modify(|cur| {
                    if metrics.priority < cur.priority {
                        *cur = metrics.clone();
                    } else if metrics.priority == cur.priority {
                        let prev_calls = i64::from(cur.calls);
                        let add_calls = i64::from(metrics.calls);
                        let total_calls = prev_calls + add_calls;
                        if total_calls > 0 {
                            cur.avg_ms = ((prev_calls * i64::from(cur.avg_ms)
                                + add_calls * i64::from(metrics.avg_ms))
                                / total_calls) as i32;
                        }
                        cur.calls = cur.calls.saturating_add(metrics.calls);
                        cur.errors = cur.errors.saturating_add(metrics.errors);
                    }
                })
                .or_insert(metrics);
        };

        // ------------------------------------------------------------------
        // Source 1: Trace-linked SERVER/CONSUMER spans whose parent is another service
        // ------------------------------------------------------------------
        let trace_linked_sql = format!(
            "SELECT toString(p.primaryEntityId) AS fromEntityId, \
                    p.serviceEntityKey AS fromServiceKey, \
                    toString(c.primaryEntityId) AS toEntityId, \
                    c.serviceEntityKey AS toServiceKey, \
                    count() AS calls, \
                    countIf(c.statusCode = 2) AS errors, \
                    avg(toFloat64(c.durationUnixNano) / 1000000.0) AS avgMs \
             FROM SpanItemV3 AS c \
             INNER JOIN ( \
                 SELECT traceId, spanId, primaryEntityId, serviceEntityKey \
                 FROM SpanItemV3 \
                 WHERE projectId = '{pid_esc}' \
                   AND startTime >= '{parent_start}' AND startTime <= '{win_end}' \
             ) AS p ON c.traceId = p.traceId AND c.parentSpanId = p.spanId \
             WHERE c.projectId = '{pid_esc}' \
               AND c.startTime >= '{win_start}' AND c.startTime <= '{win_end}' \
               AND c.kind IN ('SPAN_KIND_SERVER', 'SPAN_KIND_CONSUMER') \
               AND p.primaryEntityId != c.primaryEntityId \
             GROUP BY fromEntityId, fromServiceKey, toEntityId, toServiceKey \
             ORDER BY calls DESC \
             LIMIT {MAX_ROWS_PER_SOURCE}"
        );
        if let Ok(rows) = ch
            .query_readonly_json_rows::<JsonValue>(&trace_linked_sql, 60)
            .await
        {
            for r in rows {
                let Some(from_key) = resolve_caller_key(
                    &json_str(&r, "fromEntityId"),
                    &json_str(&r, "fromServiceKey"),
                ) else {
                    continue;
                };
                let Some(to_key) =
                    resolve_caller_key(&json_str(&r, "toEntityId"), &json_str(&r, "toServiceKey"))
                else {
                    continue;
                };
                insert_edge(
                    from_key,
                    to_key,
                    DepEdgeMetrics {
                        priority: 1,
                        calls: i32::try_from(json_u64(&r, "calls")).unwrap_or(i32::MAX),
                        errors: i32::try_from(json_u64(&r, "errors")).unwrap_or(i32::MAX),
                        avg_ms: json_f64(&r, "avgMs").round() as i32,
                    },
                );
            }
        }

        // ------------------------------------------------------------------
        // Source 2: Unanswered CLIENT / PRODUCER spans (databases, brokers, remote services)
        // ------------------------------------------------------------------
        let client_span_sql = format!(
            "SELECT toString(c.primaryEntityId) AS fromEntityId, \
                    c.serviceEntityKey AS fromServiceKey, \
                    multiIf(c.attributes['db.system.name'] != '', c.attributes['db.system.name'], c.attributes['db.system'], '') AS dbSystem, \
                    multiIf(c.attributes['db.namespace'] != '', c.attributes['db.namespace'], c.attributes['db.name'], '') AS dbName, \
                    c.attributes['messaging.system'] AS messagingSystem, \
                    c.attributes['peer.service'] AS peerService, \
                    c.attributes['rpc.service'] AS rpcService, \
                    multiIf(c.attributes['server.address'] != '', c.attributes['server.address'], c.attributes['net.peer.name'], '') AS serverAddress, \
                    multiIf(c.attributes['server.port'] != '', c.attributes['server.port'], c.attributes['net.peer.port'], '') AS serverPort, \
                    count() AS calls, \
                    countIf(c.statusCode = 2) AS errors, \
                    avg(toFloat64(c.durationUnixNano) / 1000000.0) AS avgMs \
             FROM SpanItemV3 AS c \
             LEFT ANTI JOIN ( \
                 SELECT traceId, parentSpanId \
                 FROM SpanItemV3 \
                 WHERE projectId = '{pid_esc}' \
                   AND startTime >= '{win_start}' AND startTime <= '{win_end}' \
                   AND kind IN ('SPAN_KIND_SERVER', 'SPAN_KIND_CONSUMER') \
                   AND parentSpanId != '' \
             ) AS child ON c.traceId = child.traceId AND c.spanId = child.parentSpanId \
             WHERE c.projectId = '{pid_esc}' \
               AND c.startTime >= '{win_start}' AND c.startTime <= '{win_end}' \
               AND c.kind IN ('SPAN_KIND_CLIENT', 'SPAN_KIND_PRODUCER') \
             GROUP BY fromEntityId, fromServiceKey, dbSystem, dbName, messagingSystem, peerService, rpcService, serverAddress, serverPort \
             ORDER BY calls DESC \
             LIMIT {MAX_ROWS_PER_SOURCE}"
        );
        if let Ok(rows) = ch
            .query_readonly_json_rows::<JsonValue>(&client_span_sql, 60)
            .await
        {
            for r in rows {
                let Some(from_key) = resolve_caller_key(
                    &json_str(&r, "fromEntityId"),
                    &json_str(&r, "fromServiceKey"),
                ) else {
                    continue;
                };
                let db_system = json_str(&r, "dbSystem");
                let db_name = json_str(&r, "dbName");
                let msg_system = json_str(&r, "messagingSystem");
                let peer_service = json_str(&r, "peerService");
                let rpc_service = json_str(&r, "rpcService");
                let server_addr = json_str(&r, "serverAddress");
                let server_port = json_str(&r, "serverPort");
                let metrics = DepEdgeMetrics {
                    priority: 2,
                    calls: i32::try_from(json_u64(&r, "calls")).unwrap_or(i32::MAX),
                    errors: i32::try_from(json_u64(&r, "errors")).unwrap_or(i32::MAX),
                    avg_ms: json_f64(&r, "avgMs").round() as i32,
                };

                // 2a. Database dependency (`entityType = "database"`).
                if !db_system.is_empty() {
                    let mut ident = BTreeMap::new();
                    ident.insert("db.system".to_string(), db_system.clone());
                    let db_label = if !db_name.is_empty() {
                        ident.insert("db.name".to_string(), db_name.clone());
                        format!("{db_system} ({db_name})")
                    } else if !is_loopback_or_blank(&server_addr) {
                        ident.insert("server.address".to_string(), server_addr.clone());
                        format!("{db_system} ({server_addr})")
                    } else {
                        db_system.clone()
                    };
                    let mut desc = BTreeMap::new();
                    if !is_loopback_or_blank(&server_addr) {
                        let ep = if !server_port.is_empty() {
                            format!("{server_addr}:{server_port}")
                        } else {
                            server_addr.clone()
                        };
                        desc.insert("oneuptime.database.endpoint".to_string(), ep);
                    }
                    if !server_port.is_empty() {
                        desc.insert("server.port".to_string(), server_port.clone());
                    }
                    let target_key = compute_entity_key(&pid_str, "database", &ident);
                    dep_entities
                        .entry(("database".to_string(), target_key.clone()))
                        .or_insert_with(|| DiscoveredDepEntity {
                            entity_type: "database",
                            entity_key: target_key.clone(),
                            display_name: db_label.chars().take(100).collect(),
                            identifying_attributes: ident,
                            descriptive_attributes: desc,
                        });
                    insert_edge(from_key, target_key, metrics);
                    continue;
                }

                // 2b. Known instrumented service via `peer.service`.
                if !peer_service.is_empty() {
                    if let Some(known_svc_key) =
                        service_lower_name_to_key.get(&peer_service.to_ascii_lowercase())
                    {
                        insert_edge(from_key, known_svc_key.clone(), metrics);
                        continue;
                    }
                }

                // 2c. Remote service / broker (`entityType = "remote.service"`).
                let remote_host = if !peer_service.is_empty() {
                    Some(peer_service)
                } else if !msg_system.is_empty() {
                    Some(if !is_loopback_or_blank(&server_addr) {
                        format!("{msg_system} ({server_addr})")
                    } else {
                        msg_system
                    })
                } else if !is_loopback_or_blank(&server_addr) {
                    Some(server_addr)
                } else if !rpc_service.is_empty() {
                    Some(rpc_service)
                } else {
                    None
                };

                if let Some(host) = remote_host {
                    let mut ident = BTreeMap::new();
                    ident.insert("server.address".to_string(), host.clone());
                    let target_key = compute_entity_key(&pid_str, "remote.service", &ident);
                    dep_entities
                        .entry(("remote.service".to_string(), target_key.clone()))
                        .or_insert_with(|| DiscoveredDepEntity {
                            entity_type: "remote.service",
                            entity_key: target_key.clone(),
                            display_name: host.chars().take(100).collect(),
                            identifying_attributes: ident,
                            descriptive_attributes: BTreeMap::new(),
                        });
                    insert_edge(from_key, target_key, metrics);
                }
            }
        }

        // ------------------------------------------------------------------
        // Source 3: eBPF / OTel connector `traces_service_graph_request_*` metrics
        // ------------------------------------------------------------------
        let sg_sql = format!(
            "SELECT attributes['client'] AS clientName, \
                    attributes['server'] AS serverName, \
                    sumIf(value, name = 'traces_service_graph_request_total') AS calls, \
                    sumIf(value, name = 'traces_service_graph_request_failed_total') AS errors, \
                    sumIf(value, name = 'traces_service_graph_request_server_seconds_sum') AS durSum, \
                    sumIf(value, name = 'traces_service_graph_request_server_seconds_count') AS durCnt \
             FROM MetricItemV3 \
             WHERE projectId = '{pid_esc}' \
               AND time >= '{win_start}' AND time <= '{win_end}' \
               AND name IN ( \
                   'traces_service_graph_request_total', \
                   'traces_service_graph_request_failed_total', \
                   'traces_service_graph_request_server_seconds_sum', \
                   'traces_service_graph_request_server_seconds_count' \
               ) \
               AND attributes['client'] != '' \
               AND attributes['server'] != '' \
             GROUP BY clientName, serverName \
             HAVING calls > 0 \
             ORDER BY calls DESC \
             LIMIT {MAX_ROWS_PER_SOURCE}"
        );
        if let Ok(rows) = ch.query_readonly_json_rows::<JsonValue>(&sg_sql, 60).await {
            for r in rows {
                let client_name = json_str(&r, "clientName");
                let server_name = json_str(&r, "serverName");
                if client_name.is_empty()
                    || server_name.is_empty()
                    || client_name.eq_ignore_ascii_case(&server_name)
                {
                    continue;
                }
                let from_key = service_lower_name_to_key
                    .get(&client_name.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_else(|| canonical_service_key_for_name(&pid_str, &client_name));
                let to_key = service_lower_name_to_key
                    .get(&server_name.to_ascii_lowercase())
                    .cloned()
                    .unwrap_or_else(|| canonical_service_key_for_name(&pid_str, &server_name));
                let calls = json_f64(&r, "calls").round().max(1.0) as i32;
                let errors = json_f64(&r, "errors").round().max(0.0) as i32;
                let dur_sum = json_f64(&r, "durSum");
                let dur_cnt = json_f64(&r, "durCnt");
                let avg_ms = if dur_cnt > 0.0 {
                    ((dur_sum / dur_cnt) * 1000.0).round() as i32
                } else {
                    0
                };
                insert_edge(
                    from_key,
                    to_key,
                    DepEdgeMetrics {
                        priority: 3,
                        calls,
                        errors,
                        avg_ms,
                    },
                );
            }
        }

        // Reconcile discovered `database` / `remote.service` target InventoryItem rows.
        for dep in dep_entities.into_values() {
            let ident_json = btree_to_json(&dep.identifying_attributes);
            let desc_json = (!dep.descriptive_attributes.is_empty())
                .then(|| btree_to_json(&dep.descriptive_attributes));
            let _ = sqlx::query(
                r#"INSERT INTO "InventoryItem" (
                       "_id", "createdAt", "updatedAt", "version", "projectId",
                       "entityType", "entityKey", "displayName",
                       "identifyingAttributes", "descriptiveAttributes",
                       "source", "firstSeenAt", "lastSeenAt", "coarseLastSeenAt",
                       "isArchived", "createdByActorType"
                   ) VALUES (
                       $1, $8, $8, 1, $2,
                       $3, $4, $5,
                       $6::jsonb, $7::jsonb,
                       'discovered', $8, $8, $9,
                       FALSE, 'System'
                   )
                   ON CONFLICT ("projectId", "entityType", "entityKey") DO UPDATE
                   SET "displayName" = COALESCE(NULLIF(EXCLUDED."displayName", ''), "InventoryItem"."displayName"),
                       "descriptiveAttributes" = CASE
                           WHEN EXCLUDED."descriptiveAttributes" IS NOT NULL
                           THEN COALESCE("InventoryItem"."descriptiveAttributes", '{}'::jsonb) || EXCLUDED."descriptiveAttributes"
                           ELSE "InventoryItem"."descriptiveAttributes"
                       END,
                       "lastSeenAt" = GREATEST(COALESCE("InventoryItem"."lastSeenAt", EXCLUDED."lastSeenAt"), EXCLUDED."lastSeenAt"),
                       "coarseLastSeenAt" = GREATEST(COALESCE("InventoryItem"."coarseLastSeenAt", EXCLUDED."coarseLastSeenAt"), EXCLUDED."coarseLastSeenAt"),
                       "deletedAt" = NULL,
                       "updatedAt" = EXCLUDED."updatedAt""#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(dep.entity_type)
            .bind(&dep.entity_key)
            .bind(&dep.display_name)
            .bind(&ident_json)
            .bind(&desc_json)
            .bind(now)
            .bind(coarse_day)
            .execute(&deps.pool)
            .await;
        }

        // Upsert all `depends-on` edges, OVERWRITING latest-window callCount/errorCount/avgDurationMs.
        if !edge_map.is_empty() {
            let mut ins_ids = Vec::with_capacity(edge_map.len());
            let mut froms = Vec::with_capacity(edge_map.len());
            let mut tos = Vec::with_capacity(edge_map.len());
            let mut calls_vec = Vec::with_capacity(edge_map.len());
            let mut errors_vec = Vec::with_capacity(edge_map.len());
            let mut avg_ms_vec = Vec::with_capacity(edge_map.len());
            for ((from_k, to_k), m) in edge_map {
                ins_ids.push(Uuid::new_v4());
                froms.push(from_k);
                tos.push(to_k);
                calls_vec.push(m.calls);
                errors_vec.push(m.errors);
                avg_ms_vec.push(m.avg_ms);
            }
            let res = sqlx::query(
                r#"INSERT INTO "InventoryItemRelationship" (
                       "_id", "createdAt", "updatedAt", "version", "projectId",
                       "fromEntityKey", "toEntityKey", "relationshipType",
                       "source", "callCount", "errorCount", "avgDurationMs",
                       "firstSeenAt", "lastSeenAt", "coarseLastSeenAt",
                       "createdByActorType"
                   )
                   SELECT u.id, $8, $8, 1, $7,
                          u.from_key, u.to_key, 'depends-on',
                          'discovered', u.calls, u.errors, u.avg_ms,
                          $8, $8, $9,
                          'System'
                   FROM UNNEST(
                       $1::uuid[], $2::text[], $3::text[], $4::int4[], $5::int4[], $6::int4[]
                   ) AS u(id, from_key, to_key, calls, errors, avg_ms)
                   ON CONFLICT ("projectId", "fromEntityKey", "toEntityKey", "relationshipType") DO UPDATE
                   SET "callCount" = EXCLUDED."callCount",
                       "errorCount" = EXCLUDED."errorCount",
                       "avgDurationMs" = EXCLUDED."avgDurationMs",
                       "lastSeenAt" = GREATEST(COALESCE("InventoryItemRelationship"."lastSeenAt", EXCLUDED."lastSeenAt"), EXCLUDED."lastSeenAt"),
                       "coarseLastSeenAt" = GREATEST(COALESCE("InventoryItemRelationship"."coarseLastSeenAt", EXCLUDED."coarseLastSeenAt"), EXCLUDED."coarseLastSeenAt"),
                       "deletedAt" = NULL,
                       "updatedAt" = EXCLUDED."updatedAt""#,
            )
            .bind(&ins_ids)
            .bind(&froms)
            .bind(&tos)
            .bind(&calls_vec)
            .bind(&errors_vec)
            .bind(&avg_ms_vec)
            .bind(project_id)
            .bind(now)
            .bind(coarse_day)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            total_upserted = total_upserted.saturating_add(res.rows_affected());
        }
    }

    Ok(total_upserted)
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

#[allow(dead_code)]
fn _pool_marker(_: &PgPool) {}
