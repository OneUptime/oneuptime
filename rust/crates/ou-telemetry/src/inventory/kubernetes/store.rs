//! The Kubernetes inventory's writes (Node's `KubernetesResourceService` and
//! `KubernetesContainerService`): a cluster's objects (`KubernetesResource`) and its
//! pods' containers (`KubernetesContainer`), as the agent's snapshots and readings say
//! them.

use crate::inventory::{is_transient_pg_error, long_text, short_text, UPSERT_BATCH_SIZE};
use chrono::{DateTime, Utc};
use ou_db_pg::storable_json;
use ou_kubernetes::health::{health_severity, HealthRow, Severity, StorageRow};
use ou_kubernetes::inventory::{ParsedContainerRow, ParsedResource};
use serde_json::Value;
use sha1::{Digest, Sha1};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};

/// `KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES`: the soonest a cluster's compliance
/// is scored again after its last scoring.
pub const KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES: i32 = 15;

/// `KUBERNETES_FULL_SNAPSHOT_INTERVAL_MINUTES`: an object that did not change is still
/// written in full once an hour.
pub const KUBERNETES_FULL_SNAPSHOT_INTERVAL_MINUTES: i64 = 60;

/// `getKubernetesInventoryKey`: an object's row key, its values clamped as the upsert
/// clamps them, so two snapshots with the same key write the same row.
pub fn inventory_key(kind: &str, namespace_key: &str, name: &str) -> String {
    format!(
        "{}\u{0}{}\u{0}{}",
        short_text(kind),
        short_text(namespace_key),
        long_text(name)
    )
}

/// The row key of a parsed resource.
pub fn resource_key(resource: &ParsedResource) -> String {
    inventory_key(&resource.kind, &resource.namespace_key, &resource.name)
}

/// `getKubernetesFullSnapshotOffsetMs`: when an object's hour starts, in milliseconds
/// past each whole hour, by its row key (FNV-1a over its UTF-16 units).
pub fn full_snapshot_offset_ms(key: &str) -> i64 {
    let mut hash: u32 = 0x811c_9dc5;
    for unit in key.encode_utf16() {
        hash ^= u32::from(unit);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    let seconds_per_interval =
        u32::try_from(KUBERNETES_FULL_SNAPSHOT_INTERVAL_MINUTES * 60).unwrap_or(3600);
    i64::from(hash % seconds_per_interval) * 1000
}

/// `getKubernetesFullSnapshotDueAfter`: the start of the object's hour that holds `at`.
pub fn full_snapshot_due_after(key: &str, at: DateTime<Utc>) -> DateTime<Utc> {
    let interval_ms = KUBERNETES_FULL_SNAPSHOT_INTERVAL_MINUTES * 60 * 1000;
    let offset_ms = full_snapshot_offset_ms(key);
    let start =
        (at.timestamp_millis() - offset_ms).div_euclid(interval_ms) * interval_ms + offset_ms;
    DateTime::<Utc>::from_timestamp_millis(start).unwrap_or(at)
}

/// `sanitizeResource`: the bounded text columns clamped, so one oversized value never
/// fails the statement that carries the rest of the snapshot.
pub fn sanitize_resource(mut resource: ParsedResource) -> ParsedResource {
    resource.kind = short_text(&resource.kind);
    resource.namespace_key = short_text(&resource.namespace_key);
    resource.name = long_text(&resource.name);
    resource.uid = resource.uid.as_deref().map(short_text);
    resource.phase = resource.phase.as_deref().map(short_text);
    resource.resource_version = resource.resource_version.as_deref().map(short_text);
    resource
}

fn sanitize_container(mut container: ParsedContainerRow) -> ParsedContainerRow {
    container.pod_namespace_key = short_text(&container.pod_namespace_key);
    container.pod_name = long_text(&container.pod_name);
    container.name = short_text(&container.name);
    container.image = container.image.as_deref().map(long_text);
    container.state = container.state.as_deref().map(short_text);
    container.reason = container.reason.as_deref().map(short_text);
    container
}

/// JSON with its keys sorted all the way down (Node's `canonical` then
/// `JSON.stringify`): two snapshots that say the same write the same text.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (index, key) in keys.into_iter().enumerate() {
                if index > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(key).unwrap_or_default());
                out.push(':');
                if let Some(item) = map.get(key) {
                    write_canonical(item, out);
                }
            }
            out.push('}');
        }
        other => out.push_str(&serde_json::to_string(other).unwrap_or_default()),
    }
}

fn sha1_hex(text: &str) -> String {
    hex::encode(Sha1::digest(text.as_bytes()))
}

/// `toJsonColumn`: a JSON column's text (cleaned of NUL bytes so PostgreSQL `::jsonb` accepts it),
/// or `None` when the value is absent or falsy.
fn json_column(value: Option<&Value>) -> Option<String> {
    value
        .filter(|value| ou_kubernetes::js::is_truthy(Some(value)))
        .map(|value| canonical_json(&storable_json(value)))
}

/// `KubernetesInventoryJson`: a snapshot's JSON columns and the two hashes the upsert
/// compares (absent values hashed as `-`).
#[derive(Debug, Clone, PartialEq)]
pub struct InventoryJson {
    /// `labels`.
    pub labels: Option<String>,
    /// `annotations`.
    pub annotations: Option<String>,
    /// `ownerReferences`.
    pub owner_references: Option<String>,
    /// `spec`.
    pub spec: Option<String>,
    /// `status`.
    pub status: Option<String>,
    /// Of labels, annotations, ownerReferences and spec.
    pub spec_fingerprint: String,
    /// Of status.
    pub status_fingerprint: String,
}

/// `getKubernetesInventoryJson`.
pub fn inventory_json(resource: &ParsedResource) -> InventoryJson {
    let labels = json_column(resource.labels.as_ref());
    let annotations = json_column(resource.annotations.as_ref());
    let owner_references = json_column(resource.owner_references.as_ref());
    let spec = json_column(resource.spec.as_ref());
    let status = json_column(resource.status.as_ref());
    let spec_fingerprint = sha1_hex(
        &[&labels, &annotations, &owner_references, &spec]
            .iter()
            .map(|text| text.as_deref().unwrap_or("-"))
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let status_fingerprint = sha1_hex(status.as_deref().unwrap_or("-"));
    InventoryJson {
        labels,
        annotations,
        owner_references,
        spec,
        status,
        spec_fingerprint,
        status_fingerprint,
    }
}

/// The disk columns, in the order the reads below select them.
const DISK_COLUMNS_SQL: &str = r#""latestVolumeCapacityBytes", "latestVolumeAvailableBytes",
    "latestVolumeInodes", "latestVolumeInodesFree", "latestVolumeMeasuredAt",
    "latestVolumeUsedBaselineBytes", "latestVolumeUsedBaselineAt",
    "latestImageFsCapacityBytes", "latestImageFsAvailableBytes", "metricsUpdatedAt""#;

fn as_f64(row: &sqlx::postgres::PgRow, column: &str) -> Option<f64> {
    #[allow(clippy::cast_precision_loss)]
    row.try_get::<Option<i64>, _>(column)
        .ok()
        .flatten()
        .map(|value| value as f64)
}

fn as_time(row: &sqlx::postgres::PgRow, column: &str) -> Option<DateTime<Utc>> {
    row.try_get::<Option<DateTime<Utc>>, _>(column)
        .ok()
        .flatten()
}

/// A row's disk columns (`KubernetesStorageRow`).
fn storage_of(row: &sqlx::postgres::PgRow) -> StorageRow {
    StorageRow {
        latest_volume_capacity_bytes: as_f64(row, "latestVolumeCapacityBytes"),
        latest_volume_available_bytes: as_f64(row, "latestVolumeAvailableBytes"),
        latest_volume_inodes: as_f64(row, "latestVolumeInodes"),
        latest_volume_inodes_free: as_f64(row, "latestVolumeInodesFree"),
        latest_image_fs_capacity_bytes: as_f64(row, "latestImageFsCapacityBytes"),
        latest_image_fs_available_bytes: as_f64(row, "latestImageFsAvailableBytes"),
        latest_volume_measured_at: as_time(row, "latestVolumeMeasuredAt"),
        latest_volume_used_baseline_bytes: as_f64(row, "latestVolumeUsedBaselineBytes"),
        latest_volume_used_baseline_at: as_time(row, "latestVolumeUsedBaselineAt"),
        metrics_updated_at: as_time(row, "metricsUpdatedAt"),
    }
}

fn text_of(row: &sqlx::postgres::PgRow, column: &str) -> Option<String> {
    row.try_get::<Option<String>, _>(column).ok().flatten()
}

/// A row as the health rules read it (Node's `HEALTH_COLUMNS`).
fn health_row_of(row: &sqlx::postgres::PgRow) -> HealthRow {
    let flag = |column: &str| row.try_get::<Option<bool>, _>(column).ok().flatten();
    let json = |column: &str| row.try_get::<Option<Value>, _>(column).ok().flatten();
    HealthRow {
        kind: text_of(row, "kind"),
        namespace_key: text_of(row, "namespaceKey"),
        name: text_of(row, "name"),
        phase: text_of(row, "phase"),
        is_ready: flag("isReady"),
        has_memory_pressure: flag("hasMemoryPressure"),
        has_disk_pressure: flag("hasDiskPressure"),
        has_pid_pressure: flag("hasPidPressure"),
        labels: json("labels"),
        owner_references: json("ownerReferences"),
        spec: json("spec"),
        status: json("status"),
        last_seen_at: as_time(row, "lastSeenAt"),
        resource_creation_timestamp: as_time(row, "resourceCreationTimestamp"),
        storage: storage_of(row),
    }
}

/// `withStoredDiskVerdicts`: a claim's or a node's verdict worked out with the disk
/// reading its row holds (the snapshot carries none) - unless it is a new object
/// under the old one's name, whose reading the upsert clears.
pub async fn with_stored_disk_verdicts(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    resources: &mut [ParsedResource],
) -> Result<(), sqlx::Error> {
    let with_disks: Vec<usize> = resources
        .iter()
        .enumerate()
        .filter(|(_, r)| r.kind == "PersistentVolumeClaim" || r.kind == "Node")
        .map(|(index, _)| index)
        .collect();
    if with_disks.is_empty() {
        return Ok(());
    }
    let kinds: Vec<String> = with_disks
        .iter()
        .map(|&i| resources[i].kind.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let names: Vec<String> = with_disks
        .iter()
        .map(|&i| resources[i].name.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    // Built from constants only: the values are all bound.
    let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "kind", "namespaceKey", "name", "uid", {DISK_COLUMNS_SQL}
             FROM "KubernetesResource"
            WHERE "projectId" = $1::uuid
              AND "kubernetesClusterId" = $2::uuid
              AND "deletedAt" IS NULL
              AND "kind" = ANY($3)
              AND "name" = ANY($4)
              AND (
                "latestVolumeCapacityBytes" IS NOT NULL
                OR "latestVolumeInodes" IS NOT NULL
                OR "latestImageFsCapacityBytes" IS NOT NULL
              )"#
    )))
    .bind(project_id)
    .bind(cluster_id)
    .bind(&kinds)
    .bind(&names)
    .fetch_all(pool)
    .await?;

    let mut by_key: BTreeMap<String, (Option<String>, StorageRow)> = BTreeMap::new();
    for row in &rows {
        let key = format!(
            "{}|{}|{}",
            text_of(row, "kind").unwrap_or_default(),
            text_of(row, "namespaceKey").unwrap_or_default(),
            text_of(row, "name").unwrap_or_default()
        );
        by_key.insert(key, (text_of(row, "uid"), storage_of(row)));
    }
    let now = Utc::now();
    for index in with_disks {
        let resource = &mut resources[index];
        let key = format!(
            "{}|{}|{}",
            resource.kind, resource.namespace_key, resource.name
        );
        let Some((uid, storage)) = by_key.get(&key) else {
            continue;
        };
        if let (Some(stored), Some(seen)) = (uid.as_deref(), resource.uid.as_deref()) {
            if !stored.is_empty() && !seen.is_empty() && stored != seen {
                continue;
            }
        }
        let mut row = resource.health_row();
        row.storage = storage.clone();
        resource.health_severity = health_severity(&row, now);
    }
    Ok(())
}

/// `markInventoryChanged`: the cluster's inventory changed, so its compliance is due
/// again - no sooner than the refresh interval after its last scoring, never later
/// than it was due already.
pub async fn mark_inventory_changed(pool: &PgPool, cluster_id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "KubernetesCluster"
              SET "inventoryChangedAt" = now(),
                  "complianceSummaryDueAt" = LEAST(
                    "complianceSummaryDueAt",
                    GREATEST(
                      now(),
                      "complianceSummaryRefreshedAt" + make_interval(mins => $2::int)
                    )
                  )
            WHERE "_id" = $1::uuid"#,
    )
    .bind(cluster_id)
    .bind(KUBERNETES_COMPLIANCE_SUMMARY_REFRESH_MINUTES)
    .execute(pool)
    .await?;
    Ok(())
}

/// Whether a cluster's own row says how many objects of `kind` it holds (`nodeCount`,
/// `podCount`, `namespaceCount`).
pub(super) fn is_counted(kind: &str) -> bool {
    matches!(kind, "Node" | "Pod" | "Namespace")
}

/// `touchUnchanged`: writes that these objects were seen, and their verdicts then, to
/// the rows that already hold them as they are now - the same version of the same
/// object, written in full since the start of the object's hour, seen no later.
/// Returns the keys of the objects written so; every other one is written in full.
pub async fn touch_unchanged(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    resources: &[ParsedResource],
) -> Result<BTreeSet<String>, sqlx::Error> {
    let mut touched = BTreeSet::new();
    let mut resources: Vec<ParsedResource> = resources
        .iter()
        .filter(|r| r.resource_version.as_deref().is_some_and(|v| !v.is_empty()))
        .cloned()
        .map(sanitize_resource)
        .collect();
    if resources.is_empty() {
        return Ok(touched);
    }
    with_stored_disk_verdicts(pool, project_id, cluster_id, &mut resources).await?;

    for chunk in resources.chunks(UPSERT_BATCH_SIZE) {
        let kinds: Vec<&str> = chunk.iter().map(|r| r.kind.as_str()).collect();
        let namespaces: Vec<&str> = chunk.iter().map(|r| r.namespace_key.as_str()).collect();
        let names: Vec<&str> = chunk.iter().map(|r| r.name.as_str()).collect();
        let uids: Vec<Option<&str>> = chunk.iter().map(|r| r.uid.as_deref()).collect();
        let versions: Vec<Option<&str>> = chunk
            .iter()
            .map(|r| r.resource_version.as_deref())
            .collect();
        let seen: Vec<DateTime<Utc>> = chunk.iter().map(|r| r.last_seen_at).collect();
        let severities: Vec<Option<&str>> = chunk
            .iter()
            .map(|r| r.health_severity.map(Severity::as_str))
            .collect();
        let intervals: Vec<Option<i32>> = chunk
            .iter()
            .map(|r| {
                r.refresh_interval_minutes
                    .and_then(|m| i32::try_from(m).ok())
            })
            .collect();
        let written_after: Vec<DateTime<Utc>> = chunk
            .iter()
            .map(|r| full_snapshot_due_after(&resource_key(r), r.last_seen_at))
            .collect();
        let rows = sqlx::query(
            r#"UPDATE "KubernetesResource" AS r
                  SET "lastSeenAt" = v."lastSeenAt",
                      "healthSeverity" = v."healthSeverity",
                      "refreshIntervalMinutes" = v."refreshIntervalMinutes",
                      "updatedAt" = CASE
                        WHEN r."healthSeverity" IS DISTINCT FROM v."healthSeverity"
                        THEN now() ELSE r."updatedAt" END
                 FROM UNNEST($3::text[], $4::text[], $5::text[], $6::text[], $7::text[],
                             $8::timestamptz[], $9::text[], $10::int[], $11::timestamptz[])
                   AS v("kind", "namespaceKey", "name", "uid", "resourceVersion",
                        "lastSeenAt", "healthSeverity", "refreshIntervalMinutes",
                        "writtenAfter")
                WHERE r."projectId" = $1::uuid
                  AND r."kubernetesClusterId" = $2::uuid
                  AND r."kind" = v."kind"
                  AND r."namespaceKey" = v."namespaceKey"
                  AND r."name" = v."name"
                  AND r."resourceVersion" = v."resourceVersion"
                  AND r."uid" IS NOT DISTINCT FROM v."uid"
                  AND r."snapshotWrittenAt" >= v."writtenAfter"
                  AND r."lastSeenAt" <= v."lastSeenAt"
            RETURNING r."kind", r."namespaceKey", r."name""#,
        )
        .bind(project_id)
        .bind(cluster_id)
        .bind(&kinds)
        .bind(&namespaces)
        .bind(&names)
        .bind(&uids)
        .bind(&versions)
        .bind(&seen)
        .bind(&severities)
        .bind(&intervals)
        .bind(&written_after)
        .fetch_all(pool)
        .await?;
        for row in &rows {
            touched.insert(inventory_key(
                &text_of(row, "kind").unwrap_or_default(),
                &text_of(row, "namespaceKey").unwrap_or_default(),
                &text_of(row, "name").unwrap_or_default(),
            ));
        }
    }
    Ok(touched)
}

/// `bulkUpsert`: writes these objects' rows. `lastSeenAt` moves on every snapshot; the
/// JSON columns are written only when their hash changed, and `updatedAt` only when
/// anything did. An object that appeared, or whose declaration changed, marks the
/// cluster's inventory changed.
pub async fn bulk_upsert(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    resources: Vec<ParsedResource>,
) -> Result<(), sqlx::Error> {
    if resources.is_empty() {
        return Ok(());
    }
    let mut resources: Vec<ParsedResource> = resources
        .into_iter()
        .map(|resource| {
            let original_name = resource.name.clone();
            let sanitized = sanitize_resource(resource);
            if sanitized.name != original_name {
                tracing::warn!(
                    cluster_id,
                    name = %sanitized.name,
                    "KubernetesResource name exceeds 500 chars; truncated"
                );
            }
            sanitized
        })
        .collect();
    with_stored_disk_verdicts(pool, project_id, cluster_id, &mut resources).await?;

    let mut inventory_changed = false;
    for chunk in resources.chunks(UPSERT_BATCH_SIZE) {
        match upsert_resource_chunk(pool, project_id, cluster_id, chunk).await {
            Ok(changed) => inventory_changed |= changed,
            Err(err) if chunk.len() <= 1 || is_transient_pg_error(&err) => return Err(err),
            Err(batch_err) => {
                tracing::warn!(
                    project_id,
                    cluster_id,
                    rows = chunk.len(),
                    error = %batch_err,
                    "KubernetesResource batch upsert failed; retrying objects individually so one bad object cannot drop siblings"
                );
                for resource in chunk {
                    match upsert_resource_chunk(
                        pool,
                        project_id,
                        cluster_id,
                        std::slice::from_ref(resource),
                    )
                    .await
                    {
                        Ok(changed) => inventory_changed |= changed,
                        Err(err) if is_transient_pg_error(&err) => return Err(err),
                        Err(row_err) => {
                            tracing::error!(
                                project_id,
                                cluster_id,
                                kind = %resource.kind,
                                namespace = %resource.namespace_key,
                                name = %resource.name,
                                error = %row_err,
                                "Skipping KubernetesResource row that PostgreSQL refused"
                            );
                        }
                    }
                }
            }
        }
    }
    if inventory_changed {
        mark_inventory_changed(pool, cluster_id).await?;
    }
    Ok(())
}

async fn upsert_resource_chunk(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    chunk: &[ParsedResource],
) -> Result<bool, sqlx::Error> {
    let json: Vec<InventoryJson> = chunk.iter().map(inventory_json).collect();
    let kinds: Vec<&str> = chunk.iter().map(|r| r.kind.as_str()).collect();
    let namespaces: Vec<&str> = chunk.iter().map(|r| r.namespace_key.as_str()).collect();
    let names: Vec<&str> = chunk.iter().map(|r| r.name.as_str()).collect();
    let uids: Vec<Option<&str>> = chunk.iter().map(|r| r.uid.as_deref()).collect();
    let phases: Vec<Option<&str>> = chunk.iter().map(|r| r.phase.as_deref()).collect();
    let ready: Vec<Option<bool>> = chunk.iter().map(|r| r.is_ready).collect();
    let memory: Vec<Option<bool>> = chunk.iter().map(|r| r.has_memory_pressure).collect();
    let disk: Vec<Option<bool>> = chunk.iter().map(|r| r.has_disk_pressure).collect();
    let pid: Vec<Option<bool>> = chunk.iter().map(|r| r.has_pid_pressure).collect();
    let labels: Vec<Option<&str>> = json.iter().map(|j| j.labels.as_deref()).collect();
    let annotations: Vec<Option<&str>> = json.iter().map(|j| j.annotations.as_deref()).collect();
    let owners: Vec<Option<&str>> = json.iter().map(|j| j.owner_references.as_deref()).collect();
    let specs: Vec<Option<&str>> = json.iter().map(|j| j.spec.as_deref()).collect();
    let containers: Vec<Option<i32>> = chunk.iter().map(|r| r.container_count).collect();
    let statuses: Vec<Option<&str>> = json.iter().map(|j| j.status.as_deref()).collect();
    let seen: Vec<DateTime<Utc>> = chunk.iter().map(|r| r.last_seen_at).collect();
    let created: Vec<Option<DateTime<Utc>>> = chunk
        .iter()
        .map(|r| r.resource_creation_timestamp)
        .collect();
    let severities: Vec<Option<&str>> = chunk
        .iter()
        .map(|r| r.health_severity.map(Severity::as_str))
        .collect();
    let spec_prints: Vec<&str> = json.iter().map(|j| j.spec_fingerprint.as_str()).collect();
    let status_prints: Vec<&str> = json.iter().map(|j| j.status_fingerprint.as_str()).collect();
    let versions: Vec<Option<&str>> = chunk
        .iter()
        .map(|r| r.resource_version.as_deref())
        .collect();
    let intervals: Vec<Option<i32>> = chunk
        .iter()
        .map(|r| {
            r.refresh_interval_minutes
                .and_then(|m| i32::try_from(m).ok())
        })
        .collect();

    let rows = sqlx::query(UPSERT_SQL)
        .bind(project_id)
        .bind(cluster_id)
        .bind(&kinds)
        .bind(&namespaces)
        .bind(&names)
        .bind(&uids)
        .bind(&phases)
        .bind(&ready)
        .bind(&memory)
        .bind(&disk)
        .bind(&pid)
        .bind(&labels)
        .bind(&annotations)
        .bind(&owners)
        .bind(&specs)
        .bind(&containers)
        .bind(&statuses)
        .bind(&seen)
        .bind(&created)
        .bind(&severities)
        .bind(&spec_prints)
        .bind(&status_prints)
        .bind(&versions)
        .bind(&intervals)
        .fetch_all(pool)
        .await?;
    Ok(rows.iter().any(|row| {
        row.try_get::<Option<bool>, _>("inventoryChanged")
            .ok()
            .flatten()
            == Some(true)
    }))
}

/// The upsert of `bulkUpsert`, one row per element of the arrays. Every SET reads the
/// row as it was, so each CASE compares the stored hashes, not the written ones.
const UPSERT_SQL: &str = r#"
INSERT INTO "KubernetesResource" (
  "projectId", "kubernetesClusterId", "kind", "namespaceKey", "name",
  "uid", "phase", "isReady",
  "hasMemoryPressure", "hasDiskPressure", "hasPidPressure",
  "labels", "annotations", "ownerReferences", "spec", "containerCount", "status",
  "lastSeenAt", "resourceCreationTimestamp", "healthSeverity",
  "specFingerprint", "statusFingerprint",
  "resourceVersion", "snapshotWrittenAt", "refreshIntervalMinutes",
  "version", "createdByActorType"
)
SELECT $1::uuid, $2::uuid, v."kind", v."namespaceKey", v."name",
       v."uid", v."phase", v."isReady",
       v."hasMemoryPressure", v."hasDiskPressure", v."hasPidPressure",
       v."labels"::jsonb, v."annotations"::jsonb, v."ownerReferences"::jsonb, v."spec"::jsonb,
       v."containerCount", v."status"::jsonb,
       v."lastSeenAt", v."resourceCreationTimestamp", v."healthSeverity",
       v."specFingerprint", v."statusFingerprint",
       v."resourceVersion", v."lastSeenAt", v."refreshIntervalMinutes",
       0, 'System'
  FROM UNNEST($3::text[], $4::text[], $5::text[], $6::text[], $7::text[], $8::bool[],
              $9::bool[], $10::bool[], $11::bool[],
              $12::text[], $13::text[], $14::text[], $15::text[], $16::int[], $17::text[],
              $18::timestamptz[], $19::timestamptz[], $20::text[],
              $21::text[], $22::text[], $23::text[], $24::int[])
    AS v("kind", "namespaceKey", "name", "uid", "phase", "isReady",
         "hasMemoryPressure", "hasDiskPressure", "hasPidPressure",
         "labels", "annotations", "ownerReferences", "spec", "containerCount", "status",
         "lastSeenAt", "resourceCreationTimestamp", "healthSeverity",
         "specFingerprint", "statusFingerprint", "resourceVersion", "refreshIntervalMinutes")
ON CONFLICT ("projectId", "kubernetesClusterId", "kind", "namespaceKey", "name")
DO UPDATE SET
  "uid" = EXCLUDED."uid",
  "phase" = EXCLUDED."phase",
  "isReady" = EXCLUDED."isReady",
  "hasMemoryPressure" = EXCLUDED."hasMemoryPressure",
  "hasDiskPressure" = EXCLUDED."hasDiskPressure",
  "hasPidPressure" = EXCLUDED."hasPidPressure",
  "containerCount" = EXCLUDED."containerCount",
  "resourceCreationTimestamp" = EXCLUDED."resourceCreationTimestamp",
  "healthSeverity" = EXCLUDED."healthSeverity",
  "labels" = CASE WHEN EXCLUDED."specFingerprint" IS DISTINCT FROM "KubernetesResource"."specFingerprint" THEN EXCLUDED."labels" ELSE "KubernetesResource"."labels" END,
  "annotations" = CASE WHEN EXCLUDED."specFingerprint" IS DISTINCT FROM "KubernetesResource"."specFingerprint" THEN EXCLUDED."annotations" ELSE "KubernetesResource"."annotations" END,
  "ownerReferences" = CASE WHEN EXCLUDED."specFingerprint" IS DISTINCT FROM "KubernetesResource"."specFingerprint" THEN EXCLUDED."ownerReferences" ELSE "KubernetesResource"."ownerReferences" END,
  "spec" = CASE WHEN EXCLUDED."specFingerprint" IS DISTINCT FROM "KubernetesResource"."specFingerprint" THEN EXCLUDED."spec" ELSE "KubernetesResource"."spec" END,
  "status" = CASE WHEN EXCLUDED."statusFingerprint" IS DISTINCT FROM "KubernetesResource"."statusFingerprint" THEN EXCLUDED."status" ELSE "KubernetesResource"."status" END,
  "specFingerprint" = EXCLUDED."specFingerprint",
  "statusFingerprint" = EXCLUDED."statusFingerprint",
  "specChangedAt" = CASE WHEN EXCLUDED."specFingerprint" IS DISTINCT FROM "KubernetesResource"."specFingerprint" THEN now() ELSE "KubernetesResource"."specChangedAt" END,
  "lastSeenAt" = EXCLUDED."lastSeenAt",
  "resourceVersion" = EXCLUDED."resourceVersion",
  "snapshotWrittenAt" = EXCLUDED."snapshotWrittenAt",
  "refreshIntervalMinutes" = EXCLUDED."refreshIntervalMinutes",
  "latestVolumeCapacityBytes" = CASE WHEN "KubernetesResource"."uid" IS NOT NULL AND EXCLUDED."uid" IS NOT NULL AND "KubernetesResource"."uid" <> EXCLUDED."uid" THEN NULL ELSE "KubernetesResource"."latestVolumeCapacityBytes" END,
  "latestVolumeAvailableBytes" = CASE WHEN "KubernetesResource"."uid" IS NOT NULL AND EXCLUDED."uid" IS NOT NULL AND "KubernetesResource"."uid" <> EXCLUDED."uid" THEN NULL ELSE "KubernetesResource"."latestVolumeAvailableBytes" END,
  "latestVolumeInodes" = CASE WHEN "KubernetesResource"."uid" IS NOT NULL AND EXCLUDED."uid" IS NOT NULL AND "KubernetesResource"."uid" <> EXCLUDED."uid" THEN NULL ELSE "KubernetesResource"."latestVolumeInodes" END,
  "latestVolumeInodesFree" = CASE WHEN "KubernetesResource"."uid" IS NOT NULL AND EXCLUDED."uid" IS NOT NULL AND "KubernetesResource"."uid" <> EXCLUDED."uid" THEN NULL ELSE "KubernetesResource"."latestVolumeInodesFree" END,
  "latestVolumeMeasuredAt" = CASE WHEN "KubernetesResource"."uid" IS NOT NULL AND EXCLUDED."uid" IS NOT NULL AND "KubernetesResource"."uid" <> EXCLUDED."uid" THEN NULL ELSE "KubernetesResource"."latestVolumeMeasuredAt" END,
  "latestVolumeUsedBaselineBytes" = CASE WHEN "KubernetesResource"."uid" IS NOT NULL AND EXCLUDED."uid" IS NOT NULL AND "KubernetesResource"."uid" <> EXCLUDED."uid" THEN NULL ELSE "KubernetesResource"."latestVolumeUsedBaselineBytes" END,
  "latestVolumeUsedBaselineAt" = CASE WHEN "KubernetesResource"."uid" IS NOT NULL AND EXCLUDED."uid" IS NOT NULL AND "KubernetesResource"."uid" <> EXCLUDED."uid" THEN NULL ELSE "KubernetesResource"."latestVolumeUsedBaselineAt" END,
  "latestImageFsCapacityBytes" = CASE WHEN "KubernetesResource"."uid" IS NOT NULL AND EXCLUDED."uid" IS NOT NULL AND "KubernetesResource"."uid" <> EXCLUDED."uid" THEN NULL ELSE "KubernetesResource"."latestImageFsCapacityBytes" END,
  "latestImageFsAvailableBytes" = CASE WHEN "KubernetesResource"."uid" IS NOT NULL AND EXCLUDED."uid" IS NOT NULL AND "KubernetesResource"."uid" <> EXCLUDED."uid" THEN NULL ELSE "KubernetesResource"."latestImageFsAvailableBytes" END,
  "updatedAt" = CASE
    WHEN EXCLUDED."specFingerprint" IS DISTINCT FROM "KubernetesResource"."specFingerprint"
      OR EXCLUDED."statusFingerprint" IS DISTINCT FROM "KubernetesResource"."statusFingerprint"
      OR EXCLUDED."uid" IS DISTINCT FROM "KubernetesResource"."uid"
      OR EXCLUDED."phase" IS DISTINCT FROM "KubernetesResource"."phase"
      OR EXCLUDED."isReady" IS DISTINCT FROM "KubernetesResource"."isReady"
      OR EXCLUDED."hasMemoryPressure" IS DISTINCT FROM "KubernetesResource"."hasMemoryPressure"
      OR EXCLUDED."hasDiskPressure" IS DISTINCT FROM "KubernetesResource"."hasDiskPressure"
      OR EXCLUDED."hasPidPressure" IS DISTINCT FROM "KubernetesResource"."hasPidPressure"
      OR EXCLUDED."containerCount" IS DISTINCT FROM "KubernetesResource"."containerCount"
      OR EXCLUDED."resourceCreationTimestamp" IS DISTINCT FROM "KubernetesResource"."resourceCreationTimestamp"
      OR EXCLUDED."healthSeverity" IS DISTINCT FROM "KubernetesResource"."healthSeverity"
    THEN now() ELSE "KubernetesResource"."updatedAt" END
WHERE EXCLUDED."lastSeenAt" >= "KubernetesResource"."lastSeenAt"
RETURNING ("specChangedAt" = now() OR ("kind" = 'Node' AND "updatedAt" = now())) AS "inventoryChanged"
"#;

/// An object of a cluster's inventory: its row's key, and which object of that name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObjectRef {
    /// `kind`.
    pub kind: String,
    /// `namespaceKey`.
    pub namespace_key: String,
    /// `name`.
    pub name: String,
    /// `uid`.
    pub uid: Option<String>,
}

/// `deleteObjects`: the rows of the objects a watch said were deleted, deleted
/// (a row of another object under the same name - another uid - stays). Returns the
/// rows that went; any going marks the cluster's inventory changed.
pub async fn delete_objects(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    objects: &[ObjectRef],
) -> Result<Vec<ObjectRef>, sqlx::Error> {
    let mut deleted = Vec::new();
    for chunk in objects.chunks(UPSERT_BATCH_SIZE) {
        let kinds: Vec<String> = chunk.iter().map(|o| short_text(&o.kind)).collect();
        let namespaces: Vec<String> = chunk.iter().map(|o| short_text(&o.namespace_key)).collect();
        let names: Vec<String> = chunk.iter().map(|o| long_text(&o.name)).collect();
        let uids: Vec<Option<String>> = chunk
            .iter()
            .map(|o| {
                o.uid
                    .as_deref()
                    .filter(|uid| !uid.is_empty())
                    .map(short_text)
            })
            .collect();
        let rows = sqlx::query(
            r#"DELETE FROM "KubernetesResource" AS r
                USING UNNEST($3::text[], $4::text[], $5::text[], $6::text[])
                  AS v("kind", "namespaceKey", "name", "uid")
                WHERE r."projectId" = $1::uuid
                  AND r."kubernetesClusterId" = $2::uuid
                  AND r."kind" = v."kind"
                  AND r."namespaceKey" = v."namespaceKey"
                  AND r."name" = v."name"
                  AND (v."uid" IS NULL OR r."uid" IS NULL OR r."uid" = v."uid")
            RETURNING r."kind", r."namespaceKey", r."name", r."uid""#,
        )
        .bind(project_id)
        .bind(cluster_id)
        .bind(&kinds)
        .bind(&namespaces)
        .bind(&names)
        .bind(&uids)
        .fetch_all(pool)
        .await?;
        for row in &rows {
            deleted.push(ObjectRef {
                kind: text_of(row, "kind").unwrap_or_default(),
                namespace_key: text_of(row, "namespaceKey").unwrap_or_default(),
                name: text_of(row, "name").unwrap_or_default(),
                uid: text_of(row, "uid"),
            });
        }
    }
    if !deleted.is_empty() {
        mark_inventory_changed(pool, cluster_id).await?;
    }
    Ok(deleted)
}

/// `KubernetesContainerService.bulkUpsert`: a pod's containers, as each snapshot says
/// them; `updatedAt` moves only when one of them changed.
pub async fn upsert_containers(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    containers: Vec<ParsedContainerRow>,
) -> Result<(), sqlx::Error> {
    if containers.is_empty() {
        return Ok(());
    }
    // One row per key: a pod listed twice in a batch keeps its latest record's.
    let mut by_key: BTreeMap<(String, String, String), ParsedContainerRow> = BTreeMap::new();
    for container in containers {
        let original_pod = container.pod_name.clone();
        let container = sanitize_container(container);
        if container.pod_name != original_pod {
            tracing::warn!(
                cluster_id,
                pod = %container.pod_name,
                "KubernetesContainer podName exceeds 500 chars; truncated"
            );
        }
        by_key.insert(
            (
                container.pod_namespace_key.clone(),
                container.pod_name.clone(),
                container.name.clone(),
            ),
            container,
        );
    }
    let containers: Vec<ParsedContainerRow> = by_key.into_values().collect();
    for chunk in containers.chunks(UPSERT_BATCH_SIZE) {
        match upsert_container_chunk(pool, project_id, cluster_id, chunk).await {
            Ok(()) => {}
            Err(err) if chunk.len() <= 1 || is_transient_pg_error(&err) => return Err(err),
            Err(batch_err) => {
                tracing::warn!(
                    project_id,
                    cluster_id,
                    rows = chunk.len(),
                    error = %batch_err,
                    "KubernetesContainer batch upsert failed; retrying containers individually"
                );
                for container in chunk {
                    if let Err(err) = upsert_container_chunk(
                        pool,
                        project_id,
                        cluster_id,
                        std::slice::from_ref(container),
                    )
                    .await
                    {
                        if is_transient_pg_error(&err) {
                            return Err(err);
                        }
                        tracing::error!(
                            project_id,
                            cluster_id,
                            pod = %container.pod_name,
                            container = %container.name,
                            error = %err,
                            "Skipping KubernetesContainer row that PostgreSQL refused"
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

async fn upsert_container_chunk(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    chunk: &[ParsedContainerRow],
) -> Result<(), sqlx::Error> {
    let namespaces: Vec<&str> = chunk.iter().map(|c| c.pod_namespace_key.as_str()).collect();
    let pods: Vec<&str> = chunk.iter().map(|c| c.pod_name.as_str()).collect();
    let names: Vec<&str> = chunk.iter().map(|c| c.name.as_str()).collect();
    let images: Vec<Option<&str>> = chunk.iter().map(|c| c.image.as_deref()).collect();
    let states: Vec<Option<&str>> = chunk.iter().map(|c| c.state.as_deref()).collect();
    let reasons: Vec<Option<&str>> = chunk.iter().map(|c| c.reason.as_deref()).collect();
    let ready: Vec<Option<bool>> = chunk.iter().map(|c| c.is_ready).collect();
    let restarts: Vec<Option<i32>> = chunk
        .iter()
        .map(|c| {
            c.restart_count
                .map(|n| i32::try_from(n).unwrap_or(i32::MAX))
        })
        .collect();
    let limits: Vec<Option<i64>> = chunk.iter().map(|c| c.memory_limit_bytes).collect();
    let seen: Vec<DateTime<Utc>> = chunk.iter().map(|c| c.last_seen_at).collect();
    sqlx::query(
        r#"INSERT INTO "KubernetesContainer" (
             "projectId", "kubernetesClusterId",
             "podNamespaceKey", "podName", "name",
             "image", "state", "reason", "isReady", "restartCount",
             "memoryLimitBytes", "lastSeenAt", "version", "createdByActorType"
           )
           SELECT $1::uuid, $2::uuid, v."ns", v."pod", v."name", v."image", v."state",
                  v."reason", v."ready", v."restarts", v."limit", v."seen", 0, 'System'
             FROM UNNEST($3::text[], $4::text[], $5::text[], $6::text[], $7::text[],
                         $8::text[], $9::bool[], $10::int[], $11::int8[], $12::timestamptz[])
               AS v("ns", "pod", "name", "image", "state", "reason", "ready", "restarts",
                    "limit", "seen")
           ON CONFLICT ("projectId", "kubernetesClusterId", "podNamespaceKey", "podName", "name")
           DO UPDATE SET
             "image" = EXCLUDED."image",
             "state" = EXCLUDED."state",
             "reason" = EXCLUDED."reason",
             "isReady" = EXCLUDED."isReady",
             "restartCount" = EXCLUDED."restartCount",
             "memoryLimitBytes" = EXCLUDED."memoryLimitBytes",
             "lastSeenAt" = EXCLUDED."lastSeenAt",
             "updatedAt" = CASE
               WHEN EXCLUDED."image" IS DISTINCT FROM "KubernetesContainer"."image"
                 OR EXCLUDED."state" IS DISTINCT FROM "KubernetesContainer"."state"
                 OR EXCLUDED."reason" IS DISTINCT FROM "KubernetesContainer"."reason"
                 OR EXCLUDED."isReady" IS DISTINCT FROM "KubernetesContainer"."isReady"
                 OR EXCLUDED."restartCount" IS DISTINCT FROM "KubernetesContainer"."restartCount"
                 OR EXCLUDED."memoryLimitBytes" IS DISTINCT FROM "KubernetesContainer"."memoryLimitBytes"
               THEN now() ELSE "KubernetesContainer"."updatedAt" END
           WHERE EXCLUDED."lastSeenAt" >= "KubernetesContainer"."lastSeenAt""#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(&namespaces)
    .bind(&pods)
    .bind(&names)
    .bind(&images)
    .bind(&states)
    .bind(&reasons)
    .bind(&ready)
    .bind(&restarts)
    .bind(&limits)
    .bind(&seen)
    .execute(pool)
    .await?;
    Ok(())
}

/// `KubernetesContainerService.deleteForPods`: the containers of pods that went.
pub async fn delete_containers_for_pods(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    pods: &[(String, String)],
) -> Result<u64, sqlx::Error> {
    let mut affected = 0;
    for chunk in pods.chunks(UPSERT_BATCH_SIZE) {
        let namespaces: Vec<String> = chunk.iter().map(|(ns, _)| short_text(ns)).collect();
        let names: Vec<String> = chunk.iter().map(|(_, pod)| long_text(pod)).collect();
        affected += sqlx::query(
            r#"DELETE FROM "KubernetesContainer" AS c
                USING UNNEST($3::text[], $4::text[]) AS v("ns", "pod")
                WHERE c."projectId" = $1::uuid
                  AND c."kubernetesClusterId" = $2::uuid
                  AND c."podNamespaceKey" = v."ns"
                  AND c."podName" = v."pod""#,
        )
        .bind(project_id)
        .bind(cluster_id)
        .bind(&namespaces)
        .bind(&names)
        .execute(pool)
        .await?
        .rows_affected();
    }
    Ok(affected)
}

/// `ResourceLatestMetric`: a pod's or a node's latest CPU and memory.
#[derive(Debug, Clone, PartialEq)]
pub struct ResourceLatestMetric {
    /// `Pod` or `Node`.
    pub kind: String,
    /// The namespace (`""` for a node).
    pub namespace_key: String,
    /// The object's name.
    pub name: String,
    /// CPU, as a percent of the node's allocatable CPU.
    pub cpu_percent: Option<f64>,
    /// Memory in use, in bytes.
    pub memory_bytes: Option<i64>,
    /// Memory, as a percent of the node's allocatable memory.
    pub memory_percent: Option<f64>,
    /// When the latest point was taken.
    pub observed_at: DateTime<Utc>,
    /// A pod's Deployment, as the collector resolved its owners.
    pub controller_deployment_name: Option<String>,
    /// A pod's CronJob.
    pub controller_cron_job_name: Option<String>,
}

/// `KubernetesResourceService.bulkUpdateLatestMetrics`: a plain UPDATE (a row the next
/// snapshot has yet to write is caught up on the next flush), guarded by
/// `metricsUpdatedAt`.
pub async fn update_latest_metrics(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    metrics: &[ResourceLatestMetric],
) -> Result<(), sqlx::Error> {
    for chunk in metrics.chunks(UPSERT_BATCH_SIZE) {
        let kinds: Vec<String> = chunk.iter().map(|m| short_text(&m.kind)).collect();
        let namespaces: Vec<String> = chunk.iter().map(|m| short_text(&m.namespace_key)).collect();
        let names: Vec<String> = chunk.iter().map(|m| long_text(&m.name)).collect();
        let cpu: Vec<Option<f64>> = chunk.iter().map(|m| m.cpu_percent).collect();
        let memory: Vec<Option<i64>> = chunk.iter().map(|m| m.memory_bytes).collect();
        let memory_percent: Vec<Option<f64>> = chunk.iter().map(|m| m.memory_percent).collect();
        let observed: Vec<DateTime<Utc>> = chunk.iter().map(|m| m.observed_at).collect();
        let deployments: Vec<Option<String>> = chunk
            .iter()
            .map(|m| m.controller_deployment_name.as_deref().map(long_text))
            .collect();
        let cron_jobs: Vec<Option<String>> = chunk
            .iter()
            .map(|m| m.controller_cron_job_name.as_deref().map(short_text))
            .collect();
        sqlx::query(
            r#"UPDATE "KubernetesResource" AS k
                  SET "latestCpuPercent" = COALESCE(v."cpu"::numeric, k."latestCpuPercent"),
                      "latestMemoryBytes" = COALESCE(v."mem", k."latestMemoryBytes"),
                      "latestMemoryPercent" = COALESCE(v."memPct"::numeric, k."latestMemoryPercent"),
                      "metricsUpdatedAt" = v."observedAt",
                      "controllerDeploymentName" = COALESCE(v."deployName", k."controllerDeploymentName"),
                      "controllerCronJobName" = COALESCE(v."cronName", k."controllerCronJobName"),
                      "updatedAt" = now()
                 FROM UNNEST($3::text[], $4::text[], $5::text[], $6::float8[], $7::int8[],
                             $8::float8[], $9::timestamptz[], $10::text[], $11::text[])
                   AS v("kind", "ns", "name", "cpu", "mem", "memPct", "observedAt",
                        "deployName", "cronName")
                WHERE k."projectId" = $1::uuid
                  AND k."kubernetesClusterId" = $2::uuid
                  AND k."kind" = v."kind"
                  AND k."namespaceKey" = v."ns"
                  AND k."name" = v."name"
                  AND (k."metricsUpdatedAt" IS NULL OR v."observedAt" >= k."metricsUpdatedAt")"#,
        )
        .bind(project_id)
        .bind(cluster_id)
        .bind(&kinds)
        .bind(&namespaces)
        .bind(&names)
        .bind(&cpu)
        .bind(&memory)
        .bind(&memory_percent)
        .bind(&observed)
        .bind(&deployments)
        .bind(&cron_jobs)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// `ContainerLatestMetric`: a container's latest CPU and memory.
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerLatestMetric {
    /// The pod's namespace.
    pub pod_namespace_key: String,
    /// The pod.
    pub pod_name: String,
    /// The container.
    pub name: String,
    /// CPU, as a percent of the node's allocatable CPU.
    pub cpu_percent: Option<f64>,
    /// Memory in use, in bytes.
    pub memory_bytes: Option<i64>,
    /// When the latest point was taken.
    pub observed_at: DateTime<Utc>,
}

/// `KubernetesContainerService.bulkUpdateLatestMetrics`.
pub async fn update_container_latest_metrics(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    metrics: &[ContainerLatestMetric],
) -> Result<(), sqlx::Error> {
    for chunk in metrics.chunks(UPSERT_BATCH_SIZE) {
        let namespaces: Vec<String> = chunk
            .iter()
            .map(|m| short_text(&m.pod_namespace_key))
            .collect();
        let pods: Vec<String> = chunk.iter().map(|m| long_text(&m.pod_name)).collect();
        let names: Vec<String> = chunk.iter().map(|m| short_text(&m.name)).collect();
        let cpu: Vec<Option<f64>> = chunk.iter().map(|m| m.cpu_percent).collect();
        let memory: Vec<Option<i64>> = chunk.iter().map(|m| m.memory_bytes).collect();
        let observed: Vec<DateTime<Utc>> = chunk.iter().map(|m| m.observed_at).collect();
        sqlx::query(
            r#"UPDATE "KubernetesContainer" AS k
                  SET "latestCpuPercent" = COALESCE(v."cpu"::numeric, k."latestCpuPercent"),
                      "latestMemoryBytes" = COALESCE(v."mem", k."latestMemoryBytes"),
                      "metricsUpdatedAt" = v."observedAt",
                      "updatedAt" = now()
                 FROM UNNEST($3::text[], $4::text[], $5::text[], $6::float8[], $7::int8[],
                             $8::timestamptz[])
                   AS v("ns", "pod", "name", "cpu", "mem", "observedAt")
                WHERE k."projectId" = $1::uuid
                  AND k."kubernetesClusterId" = $2::uuid
                  AND k."podNamespaceKey" = v."ns"
                  AND k."podName" = v."pod"
                  AND k."name" = v."name"
                  AND (k."metricsUpdatedAt" IS NULL OR v."observedAt" >= k."metricsUpdatedAt")"#,
        )
        .bind(project_id)
        .bind(cluster_id)
        .bind(&namespaces)
        .bind(&pods)
        .bind(&names)
        .bind(&cpu)
        .bind(&memory)
        .bind(&observed)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// `ResourceLatestVolumeStats`: a claim's latest volume reading.
#[derive(Debug, Clone, PartialEq)]
pub struct VolumeStats {
    /// The claim's namespace.
    pub namespace_key: String,
    /// The claim.
    pub name: String,
    /// `k8s.volume.capacity`.
    pub capacity_bytes: Option<i64>,
    /// `k8s.volume.available`.
    pub available_bytes: Option<i64>,
    /// `k8s.volume.inodes`.
    pub inodes: Option<i64>,
    /// `k8s.volume.inodes.free`.
    pub inodes_free: Option<i64>,
    /// When the latest point was taken.
    pub observed_at: DateTime<Utc>,
}

/// Node's `KUBERNETES_VOLUME_FILL_MAX_WINDOW_MS` (6 hours), in seconds.
const VOLUME_FILL_MAX_WINDOW_SECONDS: i64 = 6 * 60 * 60;

/// `HEALTH_COLUMNS` of an UPDATE's RETURNING, the row named `k`.
const HEALTH_RETURNING_SQL: &str = r#"k."_id"::text AS "_id", k."kind", k."namespaceKey",
    k."name", k."phase", k."isReady", k."hasMemoryPressure", k."hasDiskPressure",
    k."hasPidPressure", k."labels", k."ownerReferences", k."spec", k."status",
    k."lastSeenAt", k."resourceCreationTimestamp", k."healthSeverity",
    k."latestVolumeCapacityBytes", k."latestVolumeAvailableBytes", k."latestVolumeInodes",
    k."latestVolumeInodesFree", k."latestVolumeMeasuredAt", k."latestVolumeUsedBaselineBytes",
    k."latestVolumeUsedBaselineAt", k."latestImageFsCapacityBytes",
    k."latestImageFsAvailableBytes", k."metricsUpdatedAt""#;

/// `bulkUpdateLatestVolumeStats`: each claim's latest usage onto its row, its fill
/// baseline moved, and its verdict worked out again with the new reading.
pub async fn update_latest_volume_stats(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    volumes: &[VolumeStats],
) -> Result<(), sqlx::Error> {
    let used = r#"(CASE
      WHEN COALESCE(v."capacity", k."latestVolumeCapacityBytes") IS NULL
        OR COALESCE(v."available", k."latestVolumeAvailableBytes") IS NULL
      THEN NULL
      ELSE GREATEST(COALESCE(v."capacity", k."latestVolumeCapacityBytes") - COALESCE(v."available", k."latestVolumeAvailableBytes"), 0)
    END)"#;
    let restarts = r#"k."latestVolumeUsedBaselineAt" IS NULL OR k."latestVolumeUsedBaselineBytes" IS NULL OR v."observedAt" < k."latestVolumeUsedBaselineAt""#;
    let too_old = format!(
        r#"v."observedAt" - k."latestVolumeUsedBaselineAt" > interval '{VOLUME_FILL_MAX_WINDOW_SECONDS} seconds'"#
    );
    let sql = format!(
        r#"UPDATE "KubernetesResource" AS k
              SET "latestVolumeCapacityBytes" = COALESCE(v."capacity", k."latestVolumeCapacityBytes"),
                  "latestVolumeAvailableBytes" = COALESCE(v."available", k."latestVolumeAvailableBytes"),
                  "latestVolumeInodes" = COALESCE(v."inodes", k."latestVolumeInodes"),
                  "latestVolumeInodesFree" = COALESCE(v."inodesFree", k."latestVolumeInodesFree"),
                  "latestVolumeMeasuredAt" = v."observedAt",
                  "latestVolumeUsedBaselineBytes" = CASE
                    WHEN {used} IS NULL THEN k."latestVolumeUsedBaselineBytes"
                    WHEN {restarts} THEN {used}
                    WHEN {too_old}
                      THEN k."latestVolumeUsedBaselineBytes" + ({used} - k."latestVolumeUsedBaselineBytes") / 2
                    ELSE k."latestVolumeUsedBaselineBytes"
                  END,
                  "latestVolumeUsedBaselineAt" = CASE
                    WHEN {used} IS NULL THEN k."latestVolumeUsedBaselineAt"
                    WHEN {restarts} THEN v."observedAt"
                    WHEN {too_old}
                      THEN k."latestVolumeUsedBaselineAt" + (v."observedAt" - k."latestVolumeUsedBaselineAt") / 2
                    ELSE k."latestVolumeUsedBaselineAt"
                  END,
                  "metricsUpdatedAt" = v."observedAt",
                  "updatedAt" = now()
             FROM UNNEST($3::text[], $4::text[], $5::int8[], $6::int8[], $7::int8[], $8::int8[],
                         $9::timestamptz[])
               AS v("ns", "name", "capacity", "available", "inodes", "inodesFree", "observedAt")
            WHERE k."projectId" = $1::uuid
              AND k."kubernetesClusterId" = $2::uuid
              AND k."kind" = 'PersistentVolumeClaim'
              AND k."namespaceKey" = v."ns"
              AND k."name" = v."name"
              AND (k."metricsUpdatedAt" IS NULL OR v."observedAt" >= k."metricsUpdatedAt")
        RETURNING {HEALTH_RETURNING_SQL}"#
    );
    for chunk in volumes.chunks(UPSERT_BATCH_SIZE) {
        let namespaces: Vec<String> = chunk.iter().map(|v| short_text(&v.namespace_key)).collect();
        let names: Vec<String> = chunk.iter().map(|v| long_text(&v.name)).collect();
        let bigint = |value: Option<i64>| value.map(|v| v.max(0));
        let capacity: Vec<Option<i64>> = chunk.iter().map(|v| bigint(v.capacity_bytes)).collect();
        let available: Vec<Option<i64>> = chunk.iter().map(|v| bigint(v.available_bytes)).collect();
        let inodes: Vec<Option<i64>> = chunk.iter().map(|v| bigint(v.inodes)).collect();
        let inodes_free: Vec<Option<i64>> = chunk.iter().map(|v| bigint(v.inodes_free)).collect();
        let observed: Vec<DateTime<Utc>> = chunk.iter().map(|v| v.observed_at).collect();
        // Built from constants only: the values are all bound.
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(cluster_id)
            .bind(&namespaces)
            .bind(&names)
            .bind(&capacity)
            .bind(&available)
            .bind(&inodes)
            .bind(&inodes_free)
            .bind(&observed)
            .fetch_all(pool)
            .await?;
        refresh_health_severity(pool, &rows).await?;
    }
    Ok(())
}

/// A node's image filesystem, as one scrape tells it (`KubernetesImageFsReading`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ImageFs {
    /// The scrape cannot tell: what is stored stays.
    Unknown,
    /// The same disk as the root filesystem: no image disk of its own.
    Same,
    /// A disk of its own.
    Separate {
        /// Its capacity.
        capacity_bytes: i64,
        /// Its free bytes.
        available_bytes: i64,
    },
}

impl ImageFs {
    /// `imageFs.state`.
    pub fn state(&self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Same => "same",
            Self::Separate { .. } => "separate",
        }
    }
}

/// `ResourceLatestNodeFilesystem`: a node's latest disk readings.
#[derive(Debug, Clone, PartialEq)]
pub struct NodeFilesystem {
    /// The node.
    pub name: String,
    /// Its root filesystem's capacity.
    pub capacity_bytes: Option<i64>,
    /// Its root filesystem's free bytes.
    pub available_bytes: Option<i64>,
    /// Its image filesystem.
    pub image_fs: ImageFs,
    /// When the latest point was taken.
    pub observed_at: DateTime<Utc>,
}

/// `bulkUpdateLatestNodeFilesystems`: each node's disks onto its row, dated (and
/// guarded) by `latestVolumeMeasuredAt`, and its verdict worked out again.
pub async fn update_latest_node_filesystems(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    nodes: &[NodeFilesystem],
) -> Result<(), sqlx::Error> {
    let image_column = |column: &str, value: &str| {
        format!(
            r#"CASE v."imageFsState" WHEN 'separate' THEN v."{value}" WHEN 'same' THEN NULL ELSE k."{column}" END"#
        )
    };
    let sql = format!(
        r#"UPDATE "KubernetesResource" AS k
              SET "latestVolumeCapacityBytes" = COALESCE(v."capacity", k."latestVolumeCapacityBytes"),
                  "latestVolumeAvailableBytes" = COALESCE(v."available", k."latestVolumeAvailableBytes"),
                  "latestImageFsCapacityBytes" = {},
                  "latestImageFsAvailableBytes" = {},
                  "latestVolumeMeasuredAt" = v."observedAt",
                  "updatedAt" = now()
             FROM UNNEST($3::text[], $4::int8[], $5::int8[], $6::text[], $7::int8[], $8::int8[],
                         $9::timestamptz[])
               AS v("name", "capacity", "available", "imageFsState", "imageCapacity",
                    "imageAvailable", "observedAt")
            WHERE k."projectId" = $1::uuid
              AND k."kubernetesClusterId" = $2::uuid
              AND k."kind" = 'Node'
              AND k."namespaceKey" = ''
              AND k."name" = v."name"
              AND (k."latestVolumeMeasuredAt" IS NULL OR v."observedAt" >= k."latestVolumeMeasuredAt")
        RETURNING {HEALTH_RETURNING_SQL}"#,
        image_column("latestImageFsCapacityBytes", "imageCapacity"),
        image_column("latestImageFsAvailableBytes", "imageAvailable"),
    );
    for chunk in nodes.chunks(UPSERT_BATCH_SIZE) {
        let names: Vec<String> = chunk.iter().map(|n| long_text(&n.name)).collect();
        let capacity: Vec<Option<i64>> = chunk
            .iter()
            .map(|n| n.capacity_bytes.map(|v| v.max(0)))
            .collect();
        let available: Vec<Option<i64>> = chunk
            .iter()
            .map(|n| n.available_bytes.map(|v| v.max(0)))
            .collect();
        let states: Vec<&str> = chunk.iter().map(|n| n.image_fs.state()).collect();
        let image_capacity: Vec<Option<i64>> = chunk
            .iter()
            .map(|n| match n.image_fs {
                ImageFs::Separate { capacity_bytes, .. } => Some(capacity_bytes.max(0)),
                _ => None,
            })
            .collect();
        let image_available: Vec<Option<i64>> = chunk
            .iter()
            .map(|n| match n.image_fs {
                ImageFs::Separate {
                    available_bytes, ..
                } => Some(available_bytes.max(0)),
                _ => None,
            })
            .collect();
        let observed: Vec<DateTime<Utc>> = chunk.iter().map(|n| n.observed_at).collect();
        // Built from constants only: the values are all bound.
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_id)
            .bind(cluster_id)
            .bind(&names)
            .bind(&capacity)
            .bind(&available)
            .bind(&states)
            .bind(&image_capacity)
            .bind(&image_available)
            .bind(&observed)
            .fetch_all(pool)
            .await?;
        refresh_health_severity(pool, &rows).await?;
    }
    Ok(())
}

/// `refreshHealthSeverity`: the verdicts of the rows an UPDATE returned, worked out
/// again with their new disk reading, written where they changed - and only while the
/// stored verdict is still the one read, so a newer snapshot's is never overwritten.
pub async fn refresh_health_severity(
    pool: &PgPool,
    rows: &[sqlx::postgres::PgRow],
) -> Result<(), sqlx::Error> {
    let now = Utc::now();
    let mut changed: Vec<(String, Option<&'static str>, Option<String>)> = Vec::new();
    for row in rows {
        let Some(id) = text_of(row, "_id").filter(|id| !id.is_empty()) else {
            continue;
        };
        let severity = health_severity(&health_row_of(row), now).map(Severity::as_str);
        let previous = text_of(row, "healthSeverity").filter(|s| !s.is_empty());
        if severity != previous.as_deref() {
            changed.push((id, severity, previous));
        }
    }
    for chunk in changed.chunks(UPSERT_BATCH_SIZE) {
        let ids: Vec<&str> = chunk.iter().map(|(id, _, _)| id.as_str()).collect();
        let severities: Vec<Option<&str>> = chunk.iter().map(|(_, s, _)| *s).collect();
        let previous: Vec<Option<&str>> = chunk.iter().map(|(_, _, p)| p.as_deref()).collect();
        sqlx::query(
            r#"UPDATE "KubernetesResource" AS k
                  SET "healthSeverity" = v."severity", "updatedAt" = now()
                 FROM UNNEST($1::uuid[], $2::text[], $3::text[]) AS v("id", "severity", "previous")
                WHERE k."_id" = v."id"
                  AND k."healthSeverity" IS NOT DISTINCT FROM v."previous""#,
        )
        .bind(&ids)
        .bind(&severities)
        .bind(&previous)
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// `getPodOwnedVolumeClaims`: the claims a pod owns (its generic ephemeral volumes'),
/// by the pod's name, as `(namespace, claim, pod)`.
pub async fn pod_owned_volume_claims(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
) -> Result<Vec<(String, String, String)>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "namespaceKey", "name",
                  jsonb_path_query_first("ownerReferences", '$.items[*] ? (@.kind == "Pod").name') #>> '{}' AS "podName"
             FROM "KubernetesResource"
            WHERE "projectId" = $1::uuid
              AND "kubernetesClusterId" = $2::uuid
              AND "kind" = 'PersistentVolumeClaim'
              AND "deletedAt" IS NULL
              AND jsonb_path_exists("ownerReferences", '$.items[*] ? (@.kind == "Pod")')
            LIMIT 20000"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let name = text_of(row, "name").filter(|name| !name.is_empty())?;
            let pod = text_of(row, "podName").filter(|pod| !pod.is_empty())?;
            Some((text_of(row, "namespaceKey").unwrap_or_default(), name, pod))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn spreads_each_objects_full_write_over_its_hour() {
        // FNV-1a of "" is the offset basis: 2166136261 % 3600 = 1861 seconds.
        assert_eq!(full_snapshot_offset_ms(""), 1_861_000);
        // Over UTF-16 units, as JavaScript's charCodeAt reads a key.
        assert_eq!(full_snapshot_offset_ms("Pod\u{0}shop\u{0}web-1"), 2_488_000);
        assert_eq!(full_snapshot_offset_ms("Node\u{0}\u{0}node-é😀"), 3_126_000);
        let key = inventory_key("Pod", "shop", "web-1");
        let offset = full_snapshot_offset_ms(&key);
        assert!((0..3_600_000).contains(&offset));
        let at = DateTime::<Utc>::from_timestamp_millis(1_800_000_000_000).unwrap_or_default();
        let due = full_snapshot_due_after(&key, at);
        assert!(due <= at);
        assert!(at - due < chrono::Duration::hours(1));
        assert_eq!(due.timestamp_millis().rem_euclid(3_600_000), offset);
    }

    #[test]
    fn hashes_what_a_snapshot_says_whatever_its_key_order() {
        let mut first = ParsedResource {
            kind: "Pod".into(),
            namespace_key: "shop".into(),
            name: "web-1".into(),
            uid: None,
            phase: None,
            is_ready: None,
            has_memory_pressure: None,
            has_disk_pressure: None,
            has_pid_pressure: None,
            labels: Some(json!({"b": "2", "a": "1"})),
            annotations: None,
            owner_references: None,
            spec: Some(json!({"containers": [{"name": "app", "image": "x"}]})),
            container_count: Some(1),
            status: None,
            last_seen_at: Utc::now(),
            resource_creation_timestamp: None,
            health_severity: None,
            resource_version: None,
            refresh_interval_minutes: None,
        };
        let json_one = inventory_json(&first);
        assert_eq!(json_one.labels.as_deref(), Some(r#"{"a":"1","b":"2"}"#));
        assert_eq!(json_one.status, None);
        assert_eq!(json_one.status_fingerprint, sha1_hex("-"));
        first.labels = Some(json!({"a": "1", "b": "2"}));
        assert_eq!(
            inventory_json(&first).spec_fingerprint,
            json_one.spec_fingerprint
        );
        first.spec = Some(json!({"containers": [{"name": "app", "image": "y"}]}));
        assert_ne!(
            inventory_json(&first).spec_fingerprint,
            json_one.spec_fingerprint
        );
    }
}
