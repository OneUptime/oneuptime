//! Rust port of `ArchiveHostsRegisteredFromNonHostTelemetry` (`#11257`,
//! `NonHostTelemetryHostRepair.ts`).

use crate::error_text;
use chrono::{DateTime, Utc};
use sqlx::{PgPool, Row};
use uuid::Uuid;

const PAGE_SIZE: i64 = 500;
const YELLOW_500: &str = "#ffbf53";
const HOST_FEED_EVENT_ARCHIVED: &str = "HostArchived";

/// Why a host row is archived.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NonHostTelemetrySource {
    Kubernetes,
    ContainerEngine,
    Application,
}

/// Repair verdict for a single `Host` row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum NonHostTelemetryRepair {
    Keep,
    Archive(NonHostTelemetrySource),
}

/// Pure facts of a `Host` row used to decide whether it should be archived.
#[derive(Debug, Clone, Default)]
pub(super) struct NonHostTelemetryHostFacts {
    pub has_created_by_user_id: bool,
    pub has_collector_instance_uid: bool,
    pub has_collector_registered_at: bool,
    pub has_kubernetes_cluster_id: bool,
    pub has_readings_updated_at: bool,
    pub has_cpu_cores: bool,
    pub has_total_memory_bytes: bool,
    pub has_process_count: bool,
    pub has_container_runtime: bool,
    pub has_docker_host_id: bool,
    pub has_runtime_name: bool,
    pub has_container_host_of_same_name: bool,
}

fn is_non_empty_str(value: Option<&str>) -> bool {
    value.is_some_and(|s| !s.trim().is_empty())
}

/// Decides whether a `Host` row is kept or archived (exact port of
/// `getNonHostTelemetryRepair`).
pub(super) fn get_non_host_telemetry_repair(
    facts: &NonHostTelemetryHostFacts,
) -> NonHostTelemetryRepair {
    if facts.has_created_by_user_id
        || facts.has_collector_instance_uid
        || facts.has_collector_registered_at
    {
        return NonHostTelemetryRepair::Keep;
    }

    if facts.has_kubernetes_cluster_id {
        return NonHostTelemetryRepair::Archive(NonHostTelemetrySource::Kubernetes);
    }

    if facts.has_readings_updated_at
        || facts.has_cpu_cores
        || facts.has_total_memory_bytes
        || facts.has_process_count
    {
        return NonHostTelemetryRepair::Keep;
    }

    if facts.has_container_runtime
        || facts.has_docker_host_id
        || facts.has_container_host_of_same_name
    {
        return NonHostTelemetryRepair::Archive(NonHostTelemetrySource::ContainerEngine);
    }

    if facts.has_runtime_name {
        return NonHostTelemetryRepair::Archive(NonHostTelemetrySource::Application);
    }

    NonHostTelemetryRepair::Keep
}

/// Feed text written when a host row is archived by the upgrade.
pub(super) fn archive_feed_markdown(source: NonHostTelemetrySource) -> &'static str {
    match source {
        NonHostTelemetrySource::Kubernetes => {
            "🗄️ Archived by the upgrade: this host was registered from Kubernetes telemetry. Kubernetes nodes and pods are listed under Kubernetes, not Hosts. Unarchive it to bring it back."
        }
        NonHostTelemetrySource::ContainerEngine => {
            "🗄️ Archived by the upgrade: this host was registered from a Docker or Podman host's telemetry. Docker and Podman hosts are listed under Infrastructure → Docker and Podman, not Hosts. Unarchive it to bring it back."
        }
        NonHostTelemetrySource::Application => {
            "🗄️ Archived by the upgrade: this host was registered from an application's own telemetry - in Kubernetes, a pod's name. A host is registered from its own collector's telemetry. Unarchive it to bring it back."
        }
    }
}

struct HostRow {
    id: Uuid,
    project_id: Uuid,
    host_identifier: String,
    is_archived: bool,
    created_by_user_id: Option<Uuid>,
    collector_instance_uid: Option<String>,
    collector_registered_at: Option<DateTime<Utc>>,
    kubernetes_cluster_id: Option<Uuid>,
    readings_updated_at: Option<DateTime<Utc>>,
    cpu_cores: Option<i32>,
    total_memory_bytes: Option<i64>,
    process_count: Option<i32>,
    container_runtime: Option<String>,
    docker_host_id: Option<Uuid>,
    runtime_name: Option<String>,
}

impl HostRow {
    fn facts(&self, has_container_host_of_same_name: bool) -> NonHostTelemetryHostFacts {
        NonHostTelemetryHostFacts {
            has_created_by_user_id: self.created_by_user_id.is_some(),
            has_collector_instance_uid: is_non_empty_str(self.collector_instance_uid.as_deref()),
            has_collector_registered_at: self.collector_registered_at.is_some(),
            has_kubernetes_cluster_id: self.kubernetes_cluster_id.is_some(),
            has_readings_updated_at: self.readings_updated_at.is_some(),
            has_cpu_cores: self.cpu_cores.is_some(),
            has_total_memory_bytes: self.total_memory_bytes.is_some(),
            has_process_count: self.process_count.is_some(),
            has_container_runtime: is_non_empty_str(self.container_runtime.as_deref()),
            has_docker_host_id: self.docker_host_id.is_some(),
            has_runtime_name: is_non_empty_str(self.runtime_name.as_deref()),
            has_container_host_of_same_name,
        }
    }
}

async fn has_container_host_of_same_name(
    pool: &PgPool,
    host: &HostRow,
) -> Result<bool, sqlx::Error> {
    let identifier = host.host_identifier.trim();
    if identifier.is_empty() {
        return Ok(false);
    }

    let without = get_non_host_telemetry_repair(&host.facts(false));
    let with = get_non_host_telemetry_repair(&host.facts(true));
    if matches!(
        (without, with),
        (NonHostTelemetryRepair::Keep, NonHostTelemetryRepair::Keep)
            | (
                NonHostTelemetryRepair::Archive(_),
                NonHostTelemetryRepair::Archive(_)
            )
    ) {
        return Ok(false);
    }

    let lower = identifier.to_lowercase();
    let has_docker: bool = sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "DockerHost"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("hostIdentifier") = $2
           )"#,
    )
    .bind(host.project_id)
    .bind(&lower)
    .fetch_one(pool)
    .await?;
    if has_docker {
        return Ok(true);
    }

    sqlx::query_scalar(
        r#"SELECT EXISTS(
               SELECT 1 FROM "PodmanHost"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("hostIdentifier") = $2
           )"#,
    )
    .bind(host.project_id)
    .bind(&lower)
    .fetch_one(pool)
    .await
}

/// `ArchiveHostsRegisteredFromNonHostTelemetry` (`#11257`).
pub(super) async fn archive_hosts_registered_from_non_host_telemetry(
    pool: &PgPool,
) -> Result<(), String> {
    let mut cursor: Option<Uuid> = None;
    let mut archived_count: u64 = 0;
    let mut cleared_runtime_count: u64 = 0;

    loop {
        let rows = match cursor {
            Some(after) => sqlx::query(
                r#"SELECT "_id", "projectId", "hostIdentifier", "isArchived",
                          "createdByUserId", "collectorInstanceUid", "collectorRegisteredAt",
                          "kubernetesClusterId", "readingsUpdatedAt", "cpuCores",
                          "totalMemoryBytes", "processCount", "containerRuntime",
                          "dockerHostId", "runtimeName"
                   FROM "Host"
                   WHERE "deletedAt" IS NULL AND "_id" > $2
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .bind(after)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
            None => sqlx::query(
                r#"SELECT "_id", "projectId", "hostIdentifier", "isArchived",
                          "createdByUserId", "collectorInstanceUid", "collectorRegisteredAt",
                          "kubernetesClusterId", "readingsUpdatedAt", "cpuCores",
                          "totalMemoryBytes", "processCount", "containerRuntime",
                          "dockerHostId", "runtimeName"
                   FROM "Host"
                   WHERE "deletedAt" IS NULL
                   ORDER BY "_id" ASC
                   LIMIT $1"#,
            )
            .bind(PAGE_SIZE)
            .fetch_all(pool)
            .await
            .map_err(error_text)?,
        };

        if rows.is_empty() {
            break;
        }
        let page_len = rows.len();

        for row in rows {
            let host = HostRow {
                id: row.try_get("_id").map_err(error_text)?,
                project_id: row.try_get("projectId").map_err(error_text)?,
                host_identifier: row.try_get("hostIdentifier").map_err(error_text)?,
                is_archived: row.try_get("isArchived").map_err(error_text)?,
                created_by_user_id: row.try_get("createdByUserId").map_err(error_text)?,
                collector_instance_uid: row.try_get("collectorInstanceUid").map_err(error_text)?,
                collector_registered_at: row
                    .try_get("collectorRegisteredAt")
                    .map_err(error_text)?,
                kubernetes_cluster_id: row.try_get("kubernetesClusterId").map_err(error_text)?,
                readings_updated_at: row.try_get("readingsUpdatedAt").map_err(error_text)?,
                cpu_cores: row.try_get("cpuCores").map_err(error_text)?,
                total_memory_bytes: row.try_get("totalMemoryBytes").map_err(error_text)?,
                process_count: row.try_get("processCount").map_err(error_text)?,
                container_runtime: row.try_get("containerRuntime").map_err(error_text)?,
                docker_host_id: row.try_get("dockerHostId").map_err(error_text)?,
                runtime_name: row.try_get("runtimeName").map_err(error_text)?,
            };
            cursor = Some(host.id);

            if let Err(err) =
                repair_one_host(pool, &host, &mut archived_count, &mut cleared_runtime_count).await
            {
                tracing::error!(
                    "NonHostTelemetryHostRepair: failed to repair host {}: {err}",
                    host.id
                );
            }
        }

        if (page_len as i64) < PAGE_SIZE {
            break;
        }
    }

    if archived_count > 0 || cleared_runtime_count > 0 {
        tracing::info!(
            "ArchiveHostsRegisteredFromNonHostTelemetry: archived {archived_count} host(s) registered from a Docker or Podman host's, Kubernetes' or an application's telemetry, and cleared the container runtime of {cleared_runtime_count} host(s) kept."
        );
    }
    Ok(())
}

async fn repair_one_host(
    pool: &PgPool,
    host: &HostRow,
    archived_count: &mut u64,
    cleared_runtime_count: &mut u64,
) -> Result<(), sqlx::Error> {
    if host.is_archived {
        return Ok(());
    }

    let same_name = has_container_host_of_same_name(pool, host).await?;
    let verdict = get_non_host_telemetry_repair(&host.facts(same_name));

    if let NonHostTelemetryRepair::Archive(source) = verdict {
        let done = sqlx::query(
            r#"UPDATE "Host"
               SET "isArchived" = true, "archivedAt" = now(), "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "isArchived" = false"#,
        )
        .bind(host.id)
        .execute(pool)
        .await?;

        if done.rows_affected() > 0 {
            *archived_count += 1;
            if let Err(err) = sqlx::query(
                r#"INSERT INTO "HostFeed"
                       ("_id", "version", "projectId", "hostId", "hostFeedEventType",
                        "displayColor", "feedInfoInMarkdown", "postedAt", "createdByActorType")
                   VALUES ($1, 1, $2, $3, $4, $5, $6, now(), 'System')"#,
            )
            .bind(Uuid::now_v7())
            .bind(host.project_id)
            .bind(host.id)
            .bind(HOST_FEED_EVENT_ARCHIVED)
            .bind(YELLOW_500)
            .bind(archive_feed_markdown(source))
            .execute(pool)
            .await
            {
                tracing::error!(
                    "NonHostTelemetryHostRepair: failed to write HostFeed for {}: {err}",
                    host.id
                );
            }
        }
        return Ok(());
    }

    if let Some(runtime) = host.container_runtime.as_deref() {
        if !runtime.is_empty() {
            let done = sqlx::query(
                r#"UPDATE "Host"
                   SET "containerRuntime" = NULL
                   WHERE "_id" = $1 AND "deletedAt" IS NULL AND "containerRuntime" = $2"#,
            )
            .bind(host.id)
            .bind(runtime)
            .execute(pool)
            .await?;

            if done.rows_affected() > 0 {
                *cleared_runtime_count += 1;
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_precedence_matches_node_rules() {
        // User-created or managed collector is always kept, even with k8s cluster.
        assert_eq!(
            get_non_host_telemetry_repair(&NonHostTelemetryHostFacts {
                has_created_by_user_id: true,
                has_kubernetes_cluster_id: true,
                ..Default::default()
            }),
            NonHostTelemetryRepair::Keep
        );
        assert_eq!(
            get_non_host_telemetry_repair(&NonHostTelemetryHostFacts {
                has_collector_instance_uid: true,
                has_container_runtime: true,
                ..Default::default()
            }),
            NonHostTelemetryRepair::Keep
        );

        // Kubernetes cluster archives even if readings exist.
        assert_eq!(
            get_non_host_telemetry_repair(&NonHostTelemetryHostFacts {
                has_kubernetes_cluster_id: true,
                has_cpu_cores: true,
                ..Default::default()
            }),
            NonHostTelemetryRepair::Archive(NonHostTelemetrySource::Kubernetes)
        );

        // Host metrics keep a row that also has containerRuntime/runtimeName.
        assert_eq!(
            get_non_host_telemetry_repair(&NonHostTelemetryHostFacts {
                has_total_memory_bytes: true,
                has_container_runtime: true,
                has_runtime_name: true,
                ..Default::default()
            }),
            NonHostTelemetryRepair::Keep
        );

        // Container runtime, dockerHostId, or same-name container host archives as ContainerEngine.
        assert_eq!(
            get_non_host_telemetry_repair(&NonHostTelemetryHostFacts {
                has_container_host_of_same_name: true,
                has_runtime_name: true,
                ..Default::default()
            }),
            NonHostTelemetryRepair::Archive(NonHostTelemetrySource::ContainerEngine)
        );

        // Application runtime alone archives as Application.
        assert_eq!(
            get_non_host_telemetry_repair(&NonHostTelemetryHostFacts {
                has_runtime_name: true,
                ..Default::default()
            }),
            NonHostTelemetryRepair::Archive(NonHostTelemetrySource::Application)
        );

        // Plain host without extra markers is kept.
        assert_eq!(
            get_non_host_telemetry_repair(&NonHostTelemetryHostFacts::default()),
            NonHostTelemetryRepair::Keep
        );
    }
}
