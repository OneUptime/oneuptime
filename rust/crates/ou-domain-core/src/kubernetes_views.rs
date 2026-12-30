//! A Kubernetes cluster's Needs attention and an object's own page, worked out
//! from the inventory the ingest writes (#14503), as Node's
//! `KubernetesResourceService.getNeedsAttention` and `getPart` worked them out: the
//! rows the stored verdicts flag, held to the same rules the ingest stored them by
//! (`ou_kubernetes::health`), and an object with what it runs.

use crate::DomainError;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_kubernetes::health::{
    attention_findings, owners, pod_workload, AttentionFinding, HealthRow, StorageRow,
};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// `NEEDS_ATTENTION_ROW_LIMIT`: the flagged rows one read takes, the worst first.
pub const NEEDS_ATTENTION_ROW_LIMIT: usize = 2000;

/// `NEEDS_ATTENTION_WORKLOAD_LIMIT`: the workloads a flagged pod or Job may fold into
/// that one read takes.
pub const NEEDS_ATTENTION_WORKLOAD_LIMIT: i64 = 5000;

/// `NEEDS_ATTENTION_FINDING_LIMIT`: the findings one answer lists.
pub const NEEDS_ATTENTION_FINDING_LIMIT: usize = 500;

/// `NEEDS_ATTENTION_CLAIM_POD_LIMIT`: the pods one read for the listed claims takes.
pub const NEEDS_ATTENTION_CLAIM_POD_LIMIT: i64 = 2000;

/// `NEEDS_ATTENTION_WORKLOAD_KINDS`: the workloads a pod's or a Job's finding folds
/// into.
const NEEDS_ATTENTION_WORKLOAD_KINDS: [&str; 6] = [
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "Job",
    "CronJob",
    "DeploymentConfig",
];

/// `PART_POD_LIMIT`: the pods one object's page lists.
pub const PART_POD_LIMIT: usize = 1000;

/// `PART_CANDIDATE_LIMIT`: the rows one read for an object's pods or Jobs takes.
pub const PART_CANDIDATE_LIMIT: i64 = 5000;

/// `KINDS_WITH_PODS`: the kinds whose page lists the pods they run.
const KINDS_WITH_PODS: [&str; 7] = [
    "Node",
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "Job",
    "CronJob",
    "DeploymentConfig",
];

/// What the rules read of a row (`HEALTH_COLUMNS` without the id and the stored
/// verdict), the byte counts as numbers.
const HEALTH_COLUMNS: &str = r#""kind", "namespaceKey", "name", "phase", "isReady",
  "hasMemoryPressure", "hasDiskPressure", "hasPidPressure", "labels",
  "ownerReferences", "spec", "status", "lastSeenAt", "resourceCreationTimestamp",
  "latestVolumeCapacityBytes", "latestVolumeAvailableBytes", "latestVolumeInodes",
  "latestVolumeInodesFree", "latestVolumeMeasuredAt", "latestVolumeUsedBaselineBytes",
  "latestVolumeUsedBaselineAt", "latestImageFsCapacityBytes",
  "latestImageFsAvailableBytes", "metricsUpdatedAt""#;

/// What an object's page reads of a row (`getPart`'s columns): the rules' columns,
/// its id and its latest readings. The numeric readings come as the text Postgres
/// sends, as Node's driver handed them on.
const PART_COLUMNS: &str = r#""_id"::text AS "_id", "kind", "namespaceKey", "name", "phase",
  "isReady", "hasMemoryPressure", "hasDiskPressure", "hasPidPressure", "labels",
  "ownerReferences", "spec", "status", "lastSeenAt", "resourceCreationTimestamp",
  "latestCpuPercent"::text AS "latestCpuPercent", "latestMemoryBytes",
  "latestMemoryPercent"::text AS "latestMemoryPercent", "metricsUpdatedAt",
  "latestVolumeCapacityBytes", "latestVolumeAvailableBytes", "latestVolumeInodes",
  "latestVolumeInodesFree", "latestVolumeMeasuredAt", "latestVolumeUsedBaselineBytes",
  "latestVolumeUsedBaselineAt", "latestImageFsCapacityBytes",
  "latestImageFsAvailableBytes""#;

/// The bigint columns of the rows (Node's driver handed them on as text).
const BIGINT_COLUMNS: [&str; 7] = [
    "latestVolumeCapacityBytes",
    "latestVolumeAvailableBytes",
    "latestVolumeInodes",
    "latestVolumeInodesFree",
    "latestVolumeUsedBaselineBytes",
    "latestImageFsCapacityBytes",
    "latestImageFsAvailableBytes",
];

/// The time columns of the rows (Dates, sent as JavaScript's ISO text).
const TIME_COLUMNS: [&str; 5] = [
    "lastSeenAt",
    "resourceCreationTimestamp",
    "metricsUpdatedAt",
    "latestVolumeMeasuredAt",
    "latestVolumeUsedBaselineAt",
];

fn failed(what: &'static str) -> impl Fn(sqlx::Error) -> DomainError {
    move |err| DomainError::Internal(format!("Failed reading {what}: {err}"))
}

fn text(row: &PgRow, column: &str) -> Result<Option<String>, sqlx::Error> {
    row.try_get::<Option<String>, _>(column)
}

fn flag(row: &PgRow, column: &str) -> Result<Option<bool>, sqlx::Error> {
    row.try_get::<Option<bool>, _>(column)
}

fn json_of(row: &PgRow, column: &str) -> Result<Option<Value>, sqlx::Error> {
    row.try_get::<Option<Value>, _>(column)
}

fn time(row: &PgRow, column: &str) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    row.try_get::<Option<DateTime<Utc>>, _>(column)
}

fn bigint(row: &PgRow, column: &str) -> Result<Option<i64>, sqlx::Error> {
    row.try_get::<Option<i64>, _>(column)
}

/// A row as the rules read it (`KubernetesHealthRow`).
fn health_row(row: &PgRow) -> Result<HealthRow, sqlx::Error> {
    let number = |column: &str| -> Result<Option<f64>, sqlx::Error> {
        // Byte counts stay exact as JavaScript numbers below 2^53.
        #[allow(clippy::cast_precision_loss)]
        Ok(bigint(row, column)?.map(|value| value as f64))
    };
    Ok(HealthRow {
        kind: text(row, "kind")?,
        namespace_key: text(row, "namespaceKey")?,
        name: text(row, "name")?,
        phase: text(row, "phase")?,
        is_ready: flag(row, "isReady")?,
        has_memory_pressure: flag(row, "hasMemoryPressure")?,
        has_disk_pressure: flag(row, "hasDiskPressure")?,
        has_pid_pressure: flag(row, "hasPidPressure")?,
        labels: json_of(row, "labels")?,
        owner_references: json_of(row, "ownerReferences")?,
        spec: json_of(row, "spec")?,
        status: json_of(row, "status")?,
        last_seen_at: time(row, "lastSeenAt")?,
        resource_creation_timestamp: time(row, "resourceCreationTimestamp")?,
        storage: StorageRow {
            latest_volume_capacity_bytes: number("latestVolumeCapacityBytes")?,
            latest_volume_available_bytes: number("latestVolumeAvailableBytes")?,
            latest_volume_inodes: number("latestVolumeInodes")?,
            latest_volume_inodes_free: number("latestVolumeInodesFree")?,
            latest_image_fs_capacity_bytes: number("latestImageFsCapacityBytes")?,
            latest_image_fs_available_bytes: number("latestImageFsAvailableBytes")?,
            latest_volume_measured_at: time(row, "latestVolumeMeasuredAt")?,
            latest_volume_used_baseline_bytes: number("latestVolumeUsedBaselineBytes")?,
            latest_volume_used_baseline_at: time(row, "latestVolumeUsedBaselineAt")?,
            metrics_updated_at: time(row, "metricsUpdatedAt")?,
        },
    })
}

/// A Date as Express sends it: JavaScript's `toISOString`, to the millisecond.
fn js_iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A row of an object's page (`KubernetesPartRow`) as Node answered it: the row as
/// its Postgres driver read it (bigint and numeric as text, Dates as ISO text).
fn part_json(row: &PgRow) -> Result<Value, sqlx::Error> {
    let mut out = Map::new();
    for column in [
        "_id",
        "kind",
        "namespaceKey",
        "name",
        "phase",
        "latestCpuPercent",
        "latestMemoryPercent",
    ] {
        out.insert(column.to_string(), json!(text(row, column)?));
    }
    for column in [
        "isReady",
        "hasMemoryPressure",
        "hasDiskPressure",
        "hasPidPressure",
    ] {
        out.insert(column.to_string(), json!(flag(row, column)?));
    }
    for column in ["labels", "ownerReferences", "spec", "status"] {
        out.insert(
            column.to_string(),
            json_of(row, column)?.unwrap_or(Value::Null),
        );
    }
    for column in TIME_COLUMNS {
        out.insert(column.to_string(), json!(time(row, column)?.map(js_iso)));
    }
    out.insert(
        "latestMemoryBytes".to_string(),
        json!(bigint(row, "latestMemoryBytes")?.map(|value| value.to_string())),
    );
    for column in BIGINT_COLUMNS {
        out.insert(
            column.to_string(),
            json!(bigint(row, column)?.map(|value| value.to_string())),
        );
    }
    Ok(Value::Object(out))
}

/// A part row with what the rules read of it.
struct PartRow {
    json: Value,
    health: HealthRow,
}

fn part_rows(rows: &[PgRow]) -> Result<Vec<PartRow>, sqlx::Error> {
    rows.iter()
        .map(|row| {
            Ok(PartRow {
                json: part_json(row)?,
                health: health_row(row)?,
            })
        })
        .collect()
}

/// `getNeedsAttention`: what in the cluster needs someone, the worst first.
pub async fn needs_attention(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Value, DomainError> {
    let what = "what needs attention in the Kubernetes cluster";
    let sql = format!(
        r#"SELECT {HEALTH_COLUMNS}
           FROM "KubernetesResource"
           WHERE "projectId" = $1
             AND "kubernetesClusterId" = $2
             AND "deletedAt" IS NULL
             AND "healthSeverity" IS NOT NULL
           ORDER BY
             CASE "healthSeverity" WHEN 'critical' THEN 0 ELSE 1 END,
             "lastSeenAt" DESC
           LIMIT {limit}"#,
        limit = NEEDS_ATTENTION_ROW_LIMIT + 1
    );
    let flagged = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(cluster_id)
        .fetch_all(pool)
        .await
        .map_err(failed(what))?;
    let is_row_limit_hit = flagged.len() > NEEDS_ATTENTION_ROW_LIMIT;
    let rows: Vec<HealthRow> = flagged
        .iter()
        .take(NEEDS_ATTENTION_ROW_LIMIT)
        .map(health_row)
        .collect::<Result<_, _>>()
        .map_err(failed(what))?;

    // The namespaces whose workloads a flagged pod or Job may fold into, in the
    // order they first come.
    let mut namespaces: Vec<String> = Vec::new();
    for row in &rows {
        if let Some(namespace) = row.namespace_key.as_deref().filter(|ns| !ns.is_empty()) {
            if !namespaces.iter().any(|seen| seen == namespace) {
                namespaces.push(namespace.to_string());
            }
        }
    }
    let workloads: Vec<HealthRow> = if namespaces.is_empty() {
        Vec::new()
    } else {
        let sql = format!(
            r#"SELECT {HEALTH_COLUMNS}
               FROM "KubernetesResource"
               WHERE "projectId" = $1
                 AND "kubernetesClusterId" = $2
                 AND "deletedAt" IS NULL
                 AND "kind" = ANY($3)
                 AND "namespaceKey" = ANY($4)
               LIMIT {NEEDS_ATTENTION_WORKLOAD_LIMIT}"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(project_id)
            .bind(cluster_id)
            .bind(NEEDS_ATTENTION_WORKLOAD_KINDS.map(str::to_string).to_vec())
            .bind(&namespaces)
            .fetch_all(pool)
            .await
            .map_err(failed(what))?
            .iter()
            .map(health_row)
            .collect::<Result<_, _>>()
            .map_err(failed(what))?
    };

    let mut all = workloads;
    all.extend(rows.iter().cloned());
    let findings = attention_findings(&all, now, true);
    let is_finding_limit_hit = findings.len() > NEEDS_ATTENTION_FINDING_LIMIT;
    let mut shown: Vec<AttentionFinding> = findings
        .into_iter()
        .take(NEEDS_ATTENTION_FINDING_LIMIT)
        .collect();
    add_claim_pods(pool, project_id, cluster_id, &mut shown, &rows).await?;

    Ok(json!({
        "findings": shown,
        "isTruncated": is_row_limit_hit || is_finding_limit_hit,
    }))
}

/// `addClaimPods`: a claim listed names a pod that mounts it, as a step to the
/// workload that writes to it: its owner for a generic ephemeral volume's claim,
/// else a pod in its namespace whose spec mounts it, a running pod first.
async fn add_claim_pods(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    findings: &mut [AttentionFinding],
    rows: &[HealthRow],
) -> Result<(), DomainError> {
    let claim_key = |namespace: &str, name: &str| format!("{namespace}/{name}");
    if !findings
        .iter()
        .any(|finding| finding.kind == "PersistentVolumeClaim")
    {
        return Ok(());
    }

    let mut owner_pods: BTreeMap<String, String> = BTreeMap::new();
    for row in rows {
        if row.kind.as_deref() != Some("PersistentVolumeClaim") {
            continue;
        }
        if let Some(owner) = owners(row.owner_references.as_ref())
            .into_iter()
            .find(|owner| owner.kind == "Pod")
        {
            owner_pods.insert(
                claim_key(
                    row.namespace_key.as_deref().unwrap_or(""),
                    row.name.as_deref().unwrap_or(""),
                ),
                owner.name,
            );
        }
    }

    let mut to_find: Vec<usize> = Vec::new();
    for (index, finding) in findings.iter_mut().enumerate() {
        if finding.kind != "PersistentVolumeClaim" {
            continue;
        }
        match owner_pods.get(&claim_key(&finding.namespace, &finding.name)) {
            Some(owner) => finding.pod = Some(owner.clone()),
            None => to_find.push(index),
        }
    }
    if to_find.is_empty() {
        return Ok(());
    }

    let mut namespaces: Vec<String> = Vec::new();
    let mut names: Vec<String> = Vec::new();
    for &index in &to_find {
        if let Some(finding) = findings.get(index) {
            if !namespaces.contains(&finding.namespace) {
                namespaces.push(finding.namespace.clone());
            }
            if !names.contains(&finding.name) {
                names.push(finding.name.clone());
            }
        }
    }
    let pods = sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"SELECT "namespaceKey", "name", "phase", "spec"
           FROM "KubernetesResource"
           WHERE "projectId" = $1
             AND "kubernetesClusterId" = $2
             AND "deletedAt" IS NULL
             AND "kind" = 'Pod'
             AND "namespaceKey" = ANY($3)
             AND jsonb_path_exists(
               "spec",
               '$.volumes[*] ? (@.type == "persistentVolumeClaim" && @.source == $claims[*])',
               jsonb_build_object('claims', $4::jsonb)
             )
           ORDER BY "name" ASC
           LIMIT {NEEDS_ATTENTION_CLAIM_POD_LIMIT}"#
    )))
    .bind(project_id)
    .bind(cluster_id)
    .bind(&namespaces)
    .bind(Value::from(names).to_string())
    .fetch_all(pool)
    .await
    .map_err(failed("the pods that mount the claims"))?;

    // A running pod first, then by name: the one that writes to it now.
    let mut mounted_by: BTreeMap<String, (String, bool)> = BTreeMap::new();
    for pod in &pods {
        let read = failed("the pods that mount the claims");
        let Some(name) = text(pod, "name").map_err(&read)?.filter(|n| !n.is_empty()) else {
            continue;
        };
        let namespace = text(pod, "namespaceKey")
            .map_err(&read)?
            .unwrap_or_default();
        let is_running = text(pod, "phase").map_err(&read)?.as_deref() == Some("Running");
        let spec = json_of(pod, "spec").map_err(&read)?;
        let Some(volumes) = spec
            .as_ref()
            .and_then(|spec| spec.get("volumes"))
            .and_then(Value::as_array)
        else {
            continue;
        };
        for volume in volumes {
            if volume.get("type").and_then(Value::as_str) != Some("persistentVolumeClaim") {
                continue;
            }
            let Some(source) = volume
                .get("source")
                .and_then(Value::as_str)
                .filter(|source| !source.is_empty())
            else {
                continue;
            };
            let key = claim_key(&namespace, source);
            let replace = match mounted_by.get(&key) {
                None => true,
                Some((_, current_running)) => is_running && !current_running,
            };
            if replace {
                mounted_by.insert(key, (name.clone(), is_running));
            }
        }
    }

    for index in to_find {
        if let Some(finding) = findings.get_mut(index) {
            if let Some((pod, _)) = mounted_by.get(&claim_key(&finding.namespace, &finding.name)) {
                finding.pod = Some(pod.clone());
            }
        }
    }
    Ok(())
}

async fn part_namespace(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    namespace_name: &str,
    part_row: Value,
) -> Result<Value, DomainError> {
    let what = "the Kubernetes object";
    let live = r#""projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL"#;
    let sql = format!(
        r#"SELECT {PART_COLUMNS}
           FROM "KubernetesResource"
           WHERE {live}
             AND "namespaceKey" = $3
             AND "kind" = 'Pod'
             AND "healthSeverity" IS NOT NULL
           ORDER BY
             CASE "healthSeverity" WHEN 'critical' THEN 0 ELSE 1 END,
             "lastSeenAt" DESC
           LIMIT {limit}"#,
        limit = PART_POD_LIMIT + 1
    );
    let flagged_pods = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(cluster_id)
        .bind(namespace_name)
        .fetch_all(pool)
        .await
        .map_err(failed(what))?;
    let workloads_too = !flagged_pods.is_empty();
    let sql = format!(
        r#"SELECT {PART_COLUMNS}
           FROM "KubernetesResource"
           WHERE {live}
             AND "namespaceKey" = $3
             AND "kind" <> 'Pod'
             AND (
               "healthSeverity" IS NOT NULL
               {workloads}
             )
           ORDER BY
             CASE "healthSeverity" WHEN 'critical' THEN 0 WHEN 'warning' THEN 1 ELSE 2 END,
             "lastSeenAt" DESC
           LIMIT {PART_CANDIDATE_LIMIT}"#,
        workloads = if workloads_too {
            r#"OR "kind" = ANY($4)"#
        } else {
            ""
        }
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(cluster_id)
        .bind(namespace_name);
    if workloads_too {
        query = query.bind(NEEDS_ATTENTION_WORKLOAD_KINDS.map(str::to_string).to_vec());
    }
    let objects = query.fetch_all(pool).await.map_err(failed(what))?;
    let is_truncated = flagged_pods.len() > PART_POD_LIMIT;
    let pods = flagged_pods
        .iter()
        .take(PART_POD_LIMIT)
        .map(part_json)
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed(what))?;
    let objects = objects
        .iter()
        .map(part_json)
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed(what))?;
    Ok(part_answer(
        part_row,
        pods,
        Vec::new(),
        objects,
        is_truncated,
    ))
}

async fn fetch_part_pod_candidates(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    kind: &str,
    name: &str,
    part_namespace: &str,
) -> Result<(Vec<PgRow>, Vec<PartRow>), DomainError> {
    let what = "the Kubernetes object";
    let live = r#""projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL"#;
    let mut jobs: Vec<PartRow> = Vec::new();
    let candidates: Vec<PgRow> = match kind {
        "Node" => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT {PART_COLUMNS}
                   FROM "KubernetesResource"
                   WHERE {live}
                     AND "kind" = 'Pod'
                     AND "spec"->>'nodeName' = $3
                   ORDER BY "lastSeenAt" DESC
                   LIMIT {limit}"#,
                limit = PART_POD_LIMIT + 1
            )))
            .bind(project_id)
            .bind(cluster_id)
            .bind(name)
            .fetch_all(pool)
            .await
        }
        // A Deployment's pods belong to its ReplicaSets, `<name>-<hash>`; a
        // DeploymentConfig's to its ReplicationControllers, `<name>-<n>`, and
        // OpenShift labels them with its name. A name prefix finds them, and a
        // longer-named neighbour's too: the owner rule below drops those.
        "Deployment" | "DeploymentConfig" => {
            let owner_kind = if kind == "Deployment" {
                "ReplicaSet"
            } else {
                "ReplicationController"
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT {PART_COLUMNS}
                   FROM "KubernetesResource"
                   WHERE {live}
                     AND "kind" = 'Pod'
                     AND "namespaceKey" = $3
                     AND (
                       jsonb_path_exists(
                         "ownerReferences",
                         '$.items[*] ? (@.kind == $kind && @.name starts with $prefix)',
                         jsonb_build_object('kind', $4::text, 'prefix', $5::text)
                       )
                       OR "labels"->>'deploymentconfig' = $6
                       OR "labels"->>'openshift.io/deployment-config.name' = $6
                     )
                   ORDER BY "lastSeenAt" DESC
                   LIMIT {PART_CANDIDATE_LIMIT}"#
            )))
            .bind(project_id)
            .bind(cluster_id)
            .bind(part_namespace)
            .bind(owner_kind)
            .bind(format!("{name}-"))
            .bind(name)
            .fetch_all(pool)
            .await
        }
        "CronJob" => {
            let job_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT {PART_COLUMNS}
                   FROM "KubernetesResource"
                   WHERE {live}
                     AND "kind" = 'Job'
                     AND "namespaceKey" = $3
                     AND "ownerReferences"->'items' @> jsonb_build_array(
                       jsonb_build_object('kind', 'CronJob', 'name', $4::text)
                     )
                   ORDER BY "resourceCreationTimestamp" DESC NULLS LAST
                   LIMIT {PART_CANDIDATE_LIMIT}"#
            )))
            .bind(project_id)
            .bind(cluster_id)
            .bind(part_namespace)
            .bind(name)
            .fetch_all(pool)
            .await
            .map_err(failed(what))?;
            jobs = part_rows(&job_rows).map_err(failed(what))?;
            // A CronJob's Jobs are `<cronjob>-<scheduled minute>`.
            if jobs.is_empty() {
                Ok(Vec::new())
            } else {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"SELECT {PART_COLUMNS}
                       FROM "KubernetesResource"
                       WHERE {live}
                         AND "kind" = 'Pod'
                         AND "namespaceKey" = $3
                         AND jsonb_path_exists(
                           "ownerReferences",
                           '$.items[*] ? (@.kind == "Job" && @.name starts with $prefix)',
                           jsonb_build_object('prefix', $4::text)
                         )
                       ORDER BY "lastSeenAt" DESC
                       LIMIT {PART_CANDIDATE_LIMIT}"#
                )))
                .bind(project_id)
                .bind(cluster_id)
                .bind(part_namespace)
                .bind(format!("{name}-"))
                .fetch_all(pool)
                .await
            }
        }
        // A StatefulSet, DaemonSet or Job owns its pods by name.
        _ => {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"SELECT {PART_COLUMNS}
                   FROM "KubernetesResource"
                   WHERE {live}
                     AND "kind" = 'Pod'
                     AND "namespaceKey" = $3
                     AND "ownerReferences"->'items' @> jsonb_build_array(
                       jsonb_build_object('kind', $4::text, 'name', $5::text)
                     )
                   ORDER BY "lastSeenAt" DESC
                   LIMIT {limit}"#,
                limit = PART_POD_LIMIT + 1
            )))
            .bind(project_id)
            .bind(cluster_id)
            .bind(part_namespace)
            .bind(kind)
            .bind(name)
            .fetch_all(pool)
            .await
        }
    }
    .map_err(failed(what))?;
    Ok((candidates, jobs))
}

/// `getPart`: an object with what it runs, for its own page. Without a namespace
/// the object is the first of that name by namespace.
pub async fn part(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    kind: &str,
    name: &str,
    namespace: Option<&str>,
) -> Result<Value, DomainError> {
    let what = "the Kubernetes object";
    let live = r#""projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL"#;

    let sql = format!(
        r#"SELECT {PART_COLUMNS}
           FROM "KubernetesResource"
           WHERE {live}
             AND "kind" = $3
             AND "name" = $4
             {namespace_filter}
           ORDER BY "namespaceKey" ASC
           LIMIT 1"#,
        namespace_filter = if namespace.is_some() {
            r#"AND "namespaceKey" = $5"#
        } else {
            ""
        }
    );
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .bind(cluster_id)
        .bind(kind)
        .bind(name);
    if let Some(namespace) = namespace {
        query = query.bind(namespace);
    }
    let found = query.fetch_optional(pool).await.map_err(failed(what))?;
    let Some(found) = found else {
        return Ok(part_answer(
            Value::Null,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            false,
        ));
    };
    let part_row = part_json(&found).map_err(failed(what))?;
    let part_name = text(&found, "name")
        .map_err(failed(what))?
        .unwrap_or_default();
    let part_namespace_key = text(&found, "namespaceKey")
        .map_err(failed(what))?
        .unwrap_or_default();

    // A namespace's page lists what in it needs attention (#9595): its flagged pods,
    // worst first, and its other flagged objects with the workloads a pod folds
    // into, read only when a pod needs them.
    if kind == "Namespace" {
        let namespace_name = if part_name.is_empty() {
            name.to_string()
        } else {
            part_name
        };
        return part_namespace(pool, project_id, cluster_id, &namespace_name, part_row).await;
    }

    if !KINDS_WITH_PODS.contains(&kind) {
        return Ok(part_answer(
            part_row,
            Vec::new(),
            Vec::new(),
            Vec::new(),
            false,
        ));
    }

    let (candidates, jobs) = fetch_part_pod_candidates(
        pool,
        project_id,
        cluster_id,
        kind,
        name,
        &part_namespace_key,
    )
    .await?;

    let job_names: BTreeSet<String> = jobs
        .iter()
        .map(|job| job.health.name.clone().unwrap_or_default())
        .collect();
    let pods: Vec<PartRow> = part_rows(&candidates)
        .map_err(failed(what))?
        .into_iter()
        .filter(|pod| {
            if kind == "Node" {
                return true;
            }
            let Some(workload) = pod_workload(&pod.health) else {
                return false;
            };
            if kind == "CronJob" {
                return workload.kind == "Job" && job_names.contains(&workload.name);
            }
            workload.kind == kind && workload.name == name
        })
        .collect();
    let is_truncated = pods.len() > PART_POD_LIMIT;
    Ok(part_answer(
        part_row,
        pods.into_iter()
            .take(PART_POD_LIMIT)
            .map(|pod| pod.json)
            .collect(),
        jobs.into_iter().map(|job| job.json).collect(),
        Vec::new(),
        is_truncated,
    ))
}

fn part_answer(
    part: Value,
    pods: Vec<Value>,
    jobs: Vec<Value>,
    objects: Vec<Value>,
    is_pods_truncated: bool,
) -> Value {
    json!({
        "part": part,
        "pods": pods,
        "jobs": jobs,
        "objects": objects,
        "isPodsTruncated": is_pods_truncated,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn kubernetes_views_part_and_needs_attention_pvc_owner_pod_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let cid = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'K8sViews', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("kv-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "KubernetesCluster"
               ("_id", "projectId", "name", "slug", "clusterIdentifier", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'prod', $3, 'prod-1', NOW(), NOW(), 1)"#,
        )
        .bind(cid)
        .bind(pid)
        .bind(format!("kc-{}", cid.simple()))
        .execute(&pool)
        .await?;

        // Seed Namespace, ConfigMap (non-pod kind), Deployment, Pod, and flagged PVCs
        // (status.phase = "Lost" triggers assess_volume_claim so add_claim_pods runs!).
        for (kind, ns, name, phase, severity, owners, spec, status) in [
            (
                "Namespace",
                "",
                "apps",
                Some("Active"),
                "healthy",
                None,
                None,
                None,
            ),
            (
                "ConfigMap",
                "apps",
                "app-cfg",
                None,
                "healthy",
                None,
                None,
                None,
            ),
            (
                "Deployment",
                "apps",
                "web",
                None,
                "healthy",
                None,
                None,
                None,
            ),
            (
                "Pod",
                "apps",
                "web-0",
                Some("Running"),
                "critical",
                Some(json!({"items": [{"kind": "Deployment", "name": "web"}]})),
                Some(json!({"volumes": [{"type": "persistentVolumeClaim", "source": "data-vol"}]})),
                Some(json!({"phase": "Running"})),
            ),
            (
                "PersistentVolumeClaim",
                "apps",
                "ephemeral-vol",
                Some("Lost"),
                "critical",
                Some(json!({"items": [{"kind": "Pod", "name": "web-0"}]})),
                None,
                Some(json!({"phase": "Lost"})),
            ),
            (
                "PersistentVolumeClaim",
                "apps",
                "data-vol",
                Some("Lost"),
                "critical",
                None,
                None,
                Some(json!({"phase": "Lost"})),
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "KubernetesResource" (
                       "_id", "projectId", "kubernetesClusterId", "kind", "namespaceKey", "name",
                       "phase", "healthSeverity", "ownerReferences", "spec", "status", "lastSeenAt",
                       "createdAt", "updatedAt", "version"
                   ) VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, NOW(), NOW(), 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(pid)
            .bind(cid)
            .bind(kind)
            .bind(ns)
            .bind(name)
            .bind(phase)
            .bind(severity)
            .bind(owners)
            .bind(spec)
            .bind(status)
            .bind(now)
            .execute(&pool)
            .await?;
        }

        // 1. needs_attention covers PVC owner Pod lookup & volume-mount Pod lookup
        let attn = needs_attention(&pool, pid, cid, now).await?;
        let findings = attn
            .get("findings")
            .and_then(Value::as_array)
            .ok_or("missing findings")?;
        for claim in ["ephemeral-vol", "data-vol"] {
            let found = findings
                .iter()
                .find(|f| f["kind"] == "PersistentVolumeClaim" && f["name"] == claim)
                .ok_or("expected PVC finding")?;
            assert_eq!(found["pod"], json!("web-0"), "{found}");
        }

        // 2. part() for missing object -> null part
        let missing = part(&pool, pid, cid, "Pod", "none", Some("apps")).await?;
        assert!(missing["part"].is_null());

        // 3. part() for Namespace -> part_namespace
        let ns_part = part(&pool, pid, cid, "Namespace", "apps", None).await?;
        assert_eq!(ns_part["part"]["name"], "apps");

        // 4. part() for ConfigMap (not in KINDS_WITH_PODS) -> empty pods early return
        let cm_part = part(&pool, pid, cid, "ConfigMap", "app-cfg", Some("apps")).await?;
        assert_eq!(cm_part["pods"], json!([]));

        // 5. part() for Deployment -> fetches pod candidates
        let dep_part = part(&pool, pid, cid, "Deployment", "web", Some("apps")).await?;
        assert_eq!(dep_part["part"]["name"], "web");
        Ok(())
    }
}
