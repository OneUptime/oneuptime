//! The resources a record affects, as its Affected Resources card lists them (Node's
//! `LinkedAffectedResources`, `Common/Server/Utils/AffectedResources/LinkedAffectedResources.ts`):
//! the monitors, hosts, clusters, databases, cloud resources, services and SLOs an incident,
//! an alert, a maintenance event or a monitor is linked to - every kind, not the monitors
//! alone. The owner notifications name them in `resourcesAffected` and in their preheader.
//!
//! Read as OneUptime, of the record's own project only: a linked resource of another project
//! is never named, nor one that was deleted.

use std::collections::HashSet;

use ou_db_pg::{find_column, find_relation, find_table, join_table_columns};
use ou_markdown::series_labels::build_inline_summary;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// A kind of resource a record can be linked to (`LinkedAffectedResourceType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LinkedAffectedResourceType {
    /// `Monitor`.
    Monitor,
    /// `Host`.
    Host,
    /// `NetworkDevice`.
    NetworkDevice,
    /// `KubernetesCluster`.
    KubernetesCluster,
    /// `DockerHost`.
    DockerHost,
    /// `PodmanHost`.
    PodmanHost,
    /// `ProxmoxCluster`.
    ProxmoxCluster,
    /// `OpenStackCloud`.
    OpenStackCloud,
    /// `VMwareVCenter`.
    VMwareVCenter,
    /// `XcpNgPool`.
    XcpNgPool,
    /// `CephCluster`.
    CephCluster,
    /// `StorageArray`.
    StorageArray,
    /// `DockerSwarmCluster`.
    DockerSwarmCluster,
    /// `IoTFleet`.
    IoTFleet,
    /// `DatabaseServer`.
    DatabaseServer,
    /// `CloudResource`.
    CloudResource,
    /// `NetworkSite`.
    NetworkSite,
    /// `Service`.
    Service,
    /// `ServiceLevelObjective`.
    ServiceLevelObjective,
}

impl LinkedAffectedResourceType {
    /// The kind as Node writes it, in a grouping key too.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Monitor => "Monitor",
            Self::Host => "Host",
            Self::NetworkDevice => "NetworkDevice",
            Self::KubernetesCluster => "KubernetesCluster",
            Self::DockerHost => "DockerHost",
            Self::PodmanHost => "PodmanHost",
            Self::ProxmoxCluster => "ProxmoxCluster",
            Self::OpenStackCloud => "OpenStackCloud",
            Self::VMwareVCenter => "VMwareVCenter",
            Self::XcpNgPool => "XcpNgPool",
            Self::CephCluster => "CephCluster",
            Self::StorageArray => "StorageArray",
            Self::DockerSwarmCluster => "DockerSwarmCluster",
            Self::IoTFleet => "IoTFleet",
            Self::DatabaseServer => "DatabaseServer",
            Self::CloudResource => "CloudResource",
            Self::NetworkSite => "NetworkSite",
            Self::Service => "Service",
            Self::ServiceLevelObjective => "ServiceLevelObjective",
        }
    }
}

/// One relation a record names its resources by (`LinkedAffectedResourceRelation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkedAffectedResourceRelation {
    /// The record's relation (`monitors`, `hosts`, ...).
    pub column: &'static str,
    /// The kind of resource it links.
    pub resource_type: LinkedAffectedResourceType,
    /// What the card calls the kind.
    pub label: &'static str,
    /// The route of the kind's pages in the dashboard.
    pub dashboard_route: &'static str,
}

const fn relation(
    column: &'static str,
    resource_type: LinkedAffectedResourceType,
    label: &'static str,
    dashboard_route: &'static str,
) -> LinkedAffectedResourceRelation {
    LinkedAffectedResourceRelation {
        column,
        resource_type,
        label,
        dashboard_route,
    }
}

/// `LINKED_AFFECTED_RESOURCE_RELATIONS`, in the order the card lists the kinds.
pub const LINKED_AFFECTED_RESOURCE_RELATIONS: &[LinkedAffectedResourceRelation] = &[
    relation(
        "monitors",
        LinkedAffectedResourceType::Monitor,
        "Monitor",
        "monitors",
    ),
    relation(
        "monitor",
        LinkedAffectedResourceType::Monitor,
        "Monitor",
        "monitors",
    ),
    relation("hosts", LinkedAffectedResourceType::Host, "Host", "host"),
    relation(
        "networkDevices",
        LinkedAffectedResourceType::NetworkDevice,
        "Network Device",
        "network-devices",
    ),
    relation(
        "kubernetesClusters",
        LinkedAffectedResourceType::KubernetesCluster,
        "Kubernetes Cluster",
        "kubernetes",
    ),
    relation(
        "dockerHosts",
        LinkedAffectedResourceType::DockerHost,
        "Docker Host",
        "docker",
    ),
    relation(
        "podmanHosts",
        LinkedAffectedResourceType::PodmanHost,
        "Podman Host",
        "podman",
    ),
    relation(
        "proxmoxClusters",
        LinkedAffectedResourceType::ProxmoxCluster,
        "Proxmox Cluster",
        "proxmox",
    ),
    relation(
        "openStackClouds",
        LinkedAffectedResourceType::OpenStackCloud,
        "OpenStack Cloud",
        "openstack",
    ),
    relation(
        "vmwareVCenters",
        LinkedAffectedResourceType::VMwareVCenter,
        "VMware vCenter",
        "vmware",
    ),
    relation(
        "xcpNgPools",
        LinkedAffectedResourceType::XcpNgPool,
        "XCP-ng Pool",
        "xcp-ng",
    ),
    relation(
        "cephClusters",
        LinkedAffectedResourceType::CephCluster,
        "Ceph Cluster",
        "ceph",
    ),
    relation(
        "storageArrays",
        LinkedAffectedResourceType::StorageArray,
        "Storage Array",
        "storage-arrays",
    ),
    relation(
        "dockerSwarmClusters",
        LinkedAffectedResourceType::DockerSwarmCluster,
        "Docker Swarm Cluster",
        "docker-swarm",
    ),
    relation(
        "iotFleets",
        LinkedAffectedResourceType::IoTFleet,
        "IoT Fleet",
        "iot",
    ),
    relation(
        "databaseServers",
        LinkedAffectedResourceType::DatabaseServer,
        "Database",
        "databases",
    ),
    relation(
        "cloudResources",
        LinkedAffectedResourceType::CloudResource,
        "Cloud Resource",
        "cloud",
    ),
    relation(
        "networkSites",
        LinkedAffectedResourceType::NetworkSite,
        "Network Site",
        "network-sites/view",
    ),
    relation(
        "services",
        LinkedAffectedResourceType::Service,
        "Service",
        "service",
    ),
    relation(
        "serviceLevelObjectives",
        LinkedAffectedResourceType::ServiceLevelObjective,
        "SLO",
        "slos",
    ),
];

/// One resource a record affects (`LinkedAffectedResource`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedAffectedResource {
    /// Its kind.
    pub resource_type: LinkedAffectedResourceType,
    /// Its id.
    pub id: Uuid,
    /// Its name; empty when it has none.
    pub name: String,
    /// A cloud resource's kind (`cloudResourceKind`), when it says one.
    pub cloud_resource_kind: Option<String>,
}

/// `readForIncident`.
pub async fn read_for_incident(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<Vec<LinkedAffectedResource>, sqlx::Error> {
    read(pool, "Incident", project_id, &[incident_id]).await
}

/// `readForIncidents`: the resources of all the incidents, each once.
pub async fn read_for_incidents(
    pool: &PgPool,
    project_id: Uuid,
    incident_ids: &[Uuid],
) -> Result<Vec<LinkedAffectedResource>, sqlx::Error> {
    read(pool, "Incident", project_id, incident_ids).await
}

/// `readForAlert`.
pub async fn read_for_alert(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<Vec<LinkedAffectedResource>, sqlx::Error> {
    read(pool, "Alert", project_id, &[alert_id]).await
}

/// `readForAlerts`: the resources of all the alerts, each once.
pub async fn read_for_alerts(
    pool: &PgPool,
    project_id: Uuid,
    alert_ids: &[Uuid],
) -> Result<Vec<LinkedAffectedResource>, sqlx::Error> {
    read(pool, "Alert", project_id, alert_ids).await
}

/// `readForScheduledMaintenance`.
pub async fn read_for_scheduled_maintenance(
    pool: &PgPool,
    project_id: Uuid,
    scheduled_maintenance_id: Uuid,
) -> Result<Vec<LinkedAffectedResource>, sqlx::Error> {
    read(
        pool,
        "ScheduledMaintenance",
        project_id,
        &[scheduled_maintenance_id],
    )
    .await
}

/// `readForMonitors`: the resources the monitors are linked to, each once.
pub async fn read_for_monitors(
    pool: &PgPool,
    project_id: Uuid,
    monitor_ids: &[Uuid],
) -> Result<Vec<LinkedAffectedResource>, sqlx::Error> {
    read(pool, "Monitor", project_id, monitor_ids).await
}

/// `getNames`: the names to say - the series' own summary first, standing in for the
/// monitors when there is one - each once, none empty.
pub fn names(resources: &[LinkedAffectedResource], series_summary: Option<&str>) -> Vec<String> {
    let series_summary = series_summary.map(str::trim).unwrap_or_default();
    let mut names: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |name: &str| {
        let trimmed = name.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
            names.push(trimmed.to_string());
        }
    };
    add(series_summary);
    for resource in resources {
        if !series_summary.is_empty()
            && resource.resource_type == LinkedAffectedResourceType::Monitor
        {
            continue;
        }
        add(&resource.name);
    }
    names
}

/// `getText`: the names joined by ", ", or `fallback` when there are none.
pub fn text(
    resources: &[LinkedAffectedResource],
    series_summary: Option<&str>,
    fallback: &str,
) -> String {
    let joined = names(resources, series_summary).join(", ");
    if joined.is_empty() {
        fallback.to_string()
    } else {
        joined
    }
}

/// `getText(readForIncident(...))`: every resource the incident's card lists, or `fallback`.
/// A read that fails is logged and says `fallback`, so the owners are still told.
pub async fn text_for_incident(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
    fallback: &str,
) -> String {
    let resources = read_for_incident(pool, project_id, incident_id).await;
    text_of_read(resources, None, fallback, "incident", incident_id)
}

/// `getText(readForAlert(...), seriesSummary)`: the breaching series' labels
/// ([`ou_markdown::series_labels::build_inline_summary`] of the alert's `seriesLabels`) standing
/// in for its monitor, then every other resource the alert's card lists; `fallback` when none.
pub async fn text_for_alert(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
    series_labels: Option<&Map<String, Value>>,
    fallback: &str,
) -> String {
    let series_summary = build_inline_summary(series_labels);
    let resources = read_for_alert(pool, project_id, alert_id).await;
    text_of_read(
        resources,
        Some(&series_summary),
        fallback,
        "alert",
        alert_id,
    )
}

/// `getText(readForScheduledMaintenance(...))`: every resource the event's card lists, or
/// `fallback`.
pub async fn text_for_scheduled_maintenance(
    pool: &PgPool,
    project_id: Uuid,
    scheduled_maintenance_id: Uuid,
    fallback: &str,
) -> String {
    let resources =
        read_for_scheduled_maintenance(pool, project_id, scheduled_maintenance_id).await;
    text_of_read(
        resources,
        None,
        fallback,
        "scheduled maintenance event",
        scheduled_maintenance_id,
    )
}

fn text_of_read(
    resources: Result<Vec<LinkedAffectedResource>, sqlx::Error>,
    series_summary: Option<&str>,
    fallback: &str,
    noun: &str,
    record_id: Uuid,
) -> String {
    match resources {
        Ok(resources) => text(&resources, series_summary, fallback),
        Err(error) => {
            tracing::warn!(
                record_id = %record_id,
                error = %error,
                "the resources a {noun} affects could not be read; the notification names none"
            );
            text(&[], series_summary, fallback)
        }
    }
}

/// `read`: the records' resources, kind by kind in the card's order, each once; only the
/// records of `project_id` are read, and only the resources of that project named.
async fn read(
    pool: &PgPool,
    table_name: &str,
    project_id: Uuid,
    record_ids: &[Uuid],
) -> Result<Vec<LinkedAffectedResource>, sqlx::Error> {
    let mut ids: Vec<Uuid> = Vec::with_capacity(record_ids.len());
    for id in record_ids {
        if !ids.contains(id) {
            ids.push(*id);
        }
    }
    let Some(table) = find_table(table_name) else {
        return Ok(Vec::new());
    };
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let record_alive = if find_column(table, "deletedAt").is_some() {
        r#" AND s."deletedAt" IS NULL"#
    } else {
        ""
    };
    let mut resources: Vec<LinkedAffectedResource> = Vec::new();
    let mut seen: HashSet<(LinkedAffectedResourceType, Uuid)> = HashSet::new();
    for linked in LINKED_AFFECTED_RESOURCE_RELATIONS {
        let Some(rel) = find_relation(table, linked.column) else {
            continue;
        };
        let Some(target) = find_table(rel.target_table) else {
            continue;
        };
        let target_alive = if find_column(target, "deletedAt").is_some() {
            r#" AND r."deletedAt" IS NULL"#
        } else {
            ""
        };
        let kind = if linked.resource_type == LinkedAffectedResourceType::CloudResource
            && find_column(target, "cloudResourceKind").is_some()
        {
            r#"r."cloudResourceKind"::text"#
        } else {
            "NULL::text"
        };
        let source = table.table_name;
        let target_table = target.table_name;
        let sql = match (rel.relation_type, rel.join_table, rel.join_column) {
            ("many-to-many", Some(join_table), _) => {
                let (source_fk, target_fk) = join_table_columns(table, rel);
                format!(
                    r#"SELECT r."_id" AS id, r."name"::text AS name, {kind} AS kind
                       FROM "{join_table}" j
                       INNER JOIN "{source}" s ON s."_id" = j."{source_fk}"
                       INNER JOIN "{target_table}" r ON r."_id" = j."{target_fk}"
                       WHERE j."{source_fk}" = ANY($1)
                         AND s."projectId" = $2{record_alive}
                         AND r."projectId" = $2{target_alive}
                       ORDER BY array_position($1, s."_id"), r."name" ASC, r."_id" ASC"#
                )
            }
            ("many-to-one", _, Some(join_column)) => format!(
                r#"SELECT r."_id" AS id, r."name"::text AS name, {kind} AS kind
                   FROM "{source}" s
                   INNER JOIN "{target_table}" r ON r."_id" = s."{join_column}"
                   WHERE s."_id" = ANY($1)
                     AND s."projectId" = $2{record_alive}
                     AND r."projectId" = $2{target_alive}
                   ORDER BY array_position($1, s."_id"), r."_id" ASC"#
            ),
            _ => continue,
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(&ids)
            .bind(project_id)
            .fetch_all(pool)
            .await?;
        for row in rows {
            let id: Uuid = row.try_get("id")?;
            if !seen.insert((linked.resource_type, id)) {
                continue;
            }
            let name: Option<String> = row.try_get("name")?;
            let kind: Option<String> = row.try_get("kind")?;
            resources.push(LinkedAffectedResource {
                resource_type: linked.resource_type,
                id,
                name: name.unwrap_or_default(),
                cloud_resource_kind: kind,
            });
        }
    }
    Ok(resources)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resource(resource_type: LinkedAffectedResourceType, name: &str) -> LinkedAffectedResource {
        LinkedAffectedResource {
            resource_type,
            id: Uuid::new_v4(),
            name: name.to_string(),
            cloud_resource_kind: None,
        }
    }

    #[test]
    fn names_are_said_once_and_a_series_stands_in_for_the_monitors() {
        let resources = vec![
            resource(LinkedAffectedResourceType::Monitor, "API check"),
            resource(LinkedAffectedResourceType::Host, " web-01 "),
            resource(LinkedAffectedResourceType::Service, "web-01"),
            resource(LinkedAffectedResourceType::DatabaseServer, ""),
        ];
        assert_eq!(names(&resources, None), vec!["API check", "web-01"]);
        assert_eq!(
            names(&resources, Some(" Pod: api-1 ")),
            vec!["Pod: api-1", "web-01"]
        );
        assert_eq!(text(&resources, None, "None"), "API check, web-01");
        assert_eq!(text(&[], Some("  "), "None"), "None");
    }

    #[test]
    fn every_relation_the_records_have_is_known_to_the_schema() {
        for table_name in ["Incident", "Alert", "ScheduledMaintenance", "Monitor"] {
            let table = find_table(table_name);
            assert!(table.is_some(), "{table_name} is in the schema");
            let Some(table) = table else { continue };
            let linked = LINKED_AFFECTED_RESOURCE_RELATIONS
                .iter()
                .filter(|linked| find_relation(table, linked.column).is_some())
                .count();
            assert!(linked >= 15, "{table_name} links {linked} kinds");
        }
    }
}
