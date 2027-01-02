//! The cluster a report is of, and how long what it says is kept.

use crate::otlp_bridge::DEFAULT_TELEMETRY_RETENTION_DAYS;
use ou_config::js;
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, queue_rules_of_discovered_resource,
};
use ou_telemetry::inventory::SHORT_TEXT_MAX_LENGTH;
use ou_telemetry::otlp_http::ProjectPipelineConfig;
use ou_telemetry::retention_edition::RetentionOverrides;
use ou_telemetry::service_resolution::{resolve_telemetry_retention_days, TelemetryPillar};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Uuid;

/// A `KubernetesCluster` whose costs are stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CostCluster {
    /// Its row's id.
    pub id: String,
    /// Its name, as its telemetry first wrote it.
    pub identifier: String,
}

/// The cluster `name` is of in the project, whatever its case, made when it is not there yet
/// (`KubernetesClusterService.findOrCreateByClusterIdentifier`). Without a database, an id worked
/// out from the name.
pub async fn find_or_create_cluster(
    pool: Option<&PgPool>,
    project_id: &str,
    name: &str,
) -> Result<CostCluster, sqlx::Error> {
    // As the cluster's other telemetry is filed: a longer name is cut to its column.
    let name = js::utf16_prefix(name, SHORT_TEXT_MAX_LENGTH);
    let Some(pool) = pool else {
        return Ok(CostCluster {
            id: id_without_a_database(project_id, name),
            identifier: name.to_string(),
        });
    };
    if let Some(cluster) = find_cluster(pool, project_id, name).await? {
        return Ok(cluster);
    }
    let id = Uuid::new_v4();
    let readable: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(40)
        .collect();
    let slug = format!("{readable}-{}", &id.simple().to_string()[..8]);
    let mut transaction = pool.begin().await?;
    let made = sqlx::query(
        r#"INSERT INTO "KubernetesCluster"
             ("_id", "version", "projectId", "name", "slug", "clusterIdentifier",
               "createdByActorType")
           VALUES ($1, 1, $2::uuid, $3, $4, $3, 'System')
           ON CONFLICT DO NOTHING"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(&slug)
    .execute(&mut *transaction)
    .await?;
    let id = id.to_string();
    if made.rows_affected() > 0 {
        queue_rules_of_discovered_resource(&mut transaction, "KubernetesCluster", project_id, &id)
            .await?;
    }
    transaction.commit().await?;
    if made.rows_affected() == 0 {
        // Another request made it first: its row is the cluster.
        return find_cluster(pool, project_id, name)
            .await?
            .ok_or(sqlx::Error::RowNotFound);
    }
    // Its feed says how it came, as `KubernetesClusterService` wrote it, and its project's label
    // and owner rules are applied (`onCreateSuccess`).
    write_discovered_line_in(pool, "KubernetesCluster", &id).await;
    apply_rules_to_discovered_resource(pool, "KubernetesCluster", project_id, &id).await;
    Ok(CostCluster {
        id,
        identifier: name.to_string(),
    })
}

async fn find_cluster(
    pool: &PgPool,
    project_id: &str,
    name: &str,
) -> Result<Option<CostCluster>, sqlx::Error> {
    let found: Option<(String, String)> = sqlx::query_as(
        r#"SELECT "_id"::text, "clusterIdentifier" FROM "KubernetesCluster"
           WHERE "projectId" = $1::uuid
             AND LOWER("clusterIdentifier") = LOWER($2)
             AND "deletedAt" IS NULL
           ORDER BY "clusterIdentifier" = $2 DESC, "createdAt" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .bind(name)
    .fetch_optional(pool)
    .await?;
    Ok(found.map(|(id, identifier)| CostCluster { id, identifier }))
}

fn id_without_a_database(project_id: &str, name: &str) -> String {
    let named = format!("k8s-cluster:{project_id}:{}", name.to_ascii_lowercase());
    let digest = Sha256::digest(named.as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes).to_string()
}

/// How long a cluster's cost allocations and cost metrics are kept (`KubernetesCostIngestService`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KubernetesCostRetention {
    /// An allocation's days from the start of its window: the cluster's
    /// `retainTelemetryDataForDays`, else its project's (`dataRententionInDays`).
    pub allocation_days: i64,
    /// A cost metric's days from the start of its window: as long as the cluster's other metrics.
    pub metrics_days: i64,
}

/// [`KubernetesCostRetention`] of the cluster `cluster_id` of a project whose retention is
/// `project` (its pipeline configuration): the cluster's own settings count while the Enterprise
/// feature `telemetry-retention` is active, and both are held to the project's maximum.
///
/// # Errors
///
/// When the cluster cannot be read.
pub async fn kubernetes_cost_retention(
    pool: Option<&PgPool>,
    project_id: &str,
    cluster_id: &str,
    project: &ProjectPipelineConfig,
) -> Result<KubernetesCostRetention, sqlx::Error> {
    let mut cluster: (Option<i64>, Option<Value>) = (None, None);
    if let (Some(pool), Ok(project_uuid), Ok(cluster_uuid)) = (
        pool,
        Uuid::parse_str(project_id),
        Uuid::parse_str(cluster_id),
    ) {
        // The cluster's own retention: its days and its telemetry retention config.
        type ClusterRetentionRow = (Option<i32>, Option<Value>);
        let read: Option<ClusterRetentionRow> = sqlx::query_as(
            r#"SELECT "retainTelemetryDataForDays", "telemetryRetentionConfig"
               FROM "KubernetesCluster"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cluster_uuid)
        .bind(project_uuid)
        .fetch_optional(pool)
        .await?;
        if let Some((days, config)) = read {
            cluster = (
                days.map(i64::from),
                config.filter(|config| !config.is_null()),
            );
        }
    }
    let project_days = (project.retention_days > 0).then_some(project.retention_days);
    let max = project.max_retention_days.filter(|max| *max > 0);
    let held = |days: i64| max.map_or(days, |max| days.min(max));
    let counted = RetentionOverrides {
        resource_config: cluster.1.as_ref(),
        resource_days: cluster.0,
        project_config: project.project_retention_config.as_ref(),
    }
    .counted();
    // `retainTelemetryDataForDays || projectRetentionInDays`.
    let allocation_days = counted
        .resource_days
        .filter(|days| *days != 0)
        .or(project_days)
        .unwrap_or(DEFAULT_TELEMETRY_RETENTION_DAYS);
    let metrics_days = resolve_telemetry_retention_days(
        TelemetryPillar::Metrics,
        None,
        cluster.1.as_ref(),
        cluster.0,
        project.project_retention_config.as_ref(),
        project_days,
        max,
    );
    Ok(KubernetesCostRetention {
        allocation_days: held(allocation_days),
        metrics_days,
    })
}
