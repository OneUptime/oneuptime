//! What a cloud holds, in numbers: the Overview's figures, its regions and top projects, what a
//! list counts by, and the Bare Metal page's classes.

use super::attention::BARE_METAL_ERROR_STATES;
use super::{from_row, project_names, Cloud, PartRow, PART_COLUMNS};
use ou_kubernetes::js_builtins::locale_compare_default;
use ou_telemetry::inventory::openstack::kind;
use serde::Serialize;
use sqlx::AssertSqlSafe;
use std::collections::HashMap;

/// How many projects each of the Overview's two lists names (`OPENSTACK_TOP_CONSUMERS_LIMIT`).
const TOP_CONSUMERS: i64 = 5;
/// The most rows of a count (`OPENSTACK_COUNT_LIMIT`).
const COUNTED_VALUES: i64 = 500;
/// The most resource classes the Bare Metal page lists (`OPENSTACK_BARE_METAL_CLASS_LIMIT`).
const BARE_METAL_CLASSES: i64 = 100;
/// The most failed nodes of one class it lists (`OPENSTACK_BARE_METAL_FAILED_NODES_LIMIT`).
const BARE_METAL_FAILED_NODES: usize = 100;

/// Whether a row's capacity counts. Nova goes on reporting the last figures of a host that is
/// down or disabled, and those must not read as room to spare.
const CAN_GIVE: &str = r#"COALESCE("status", '') <> 'down'
    AND COALESCE("adminState", '') NOT IN ('disabled', 'down')"#;

/// What the rows of one kind add up to.
#[derive(Debug, Default, Clone)]
struct Sums {
    kind: String,
    region_name: Option<String>,
    count: i64,
    active: i64,
    /// Down, and not because somebody disabled it.
    down: i64,
    vcpu_capacity: i64,
    vcpu_allocated: i64,
    memory_capacity: i64,
    memory_allocated: i64,
    disk_capacity: i64,
    disk_allocated: i64,
}
from_row!(Sums {
    kind: "kind",
    region_name: "regionName",
    count: "count",
    active: "active",
    down: "down",
    vcpu_capacity: "vcpuCapacity",
    vcpu_allocated: "vcpuAllocated",
    memory_capacity: "memoryCapacity",
    memory_allocated: "memoryAllocated",
    disk_capacity: "diskCapacity",
    disk_allocated: "diskAllocated",
});

/// The columns of [`Sums`], but for the region.
fn sums() -> String {
    let sum = |column: &str, name: &str| {
        format!(r#"COALESCE(SUM("{column}") FILTER (WHERE {CAN_GIVE}), 0)::bigint AS "{name}""#)
    };
    [
        r#""kind", COUNT(*) AS "count""#.to_string(),
        r#"COUNT(*) FILTER (WHERE "status" = 'ACTIVE') AS "active""#.to_string(),
        r#"COUNT(*) FILTER (WHERE "status" = 'down'
             AND COALESCE("adminState", '') NOT IN ('disabled', 'down')) AS "down""#
            .to_string(),
        sum("vcpuCapacity", "vcpuCapacity"),
        sum("vcpuAllocated", "vcpuAllocated"),
        sum("memoryCapacityBytes", "memoryCapacity"),
        sum("memoryAllocatedBytes", "memoryAllocated"),
        sum("diskCapacityBytes", "diskCapacity"),
        sum("diskAllocatedBytes", "diskAllocated"),
    ]
    .join(", ")
}

/// What a cloud, or a region of it, holds (`OpenStackInventorySummary`).
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InventorySummary {
    region_count: i64,
    availability_zone_count: i64,
    hypervisor_count: i64,
    instance_count: i64,
    active_instance_count: i64,
    volume_count: i64,
    network_count: i64,
    router_count: i64,
    floating_ip_count: i64,
    project_count: i64,
    service_count: i64,
    down_service_count: i64,
    bare_metal_node_count: i64,
    /// How many nodes Placement holds, whatever Ironic shows this credential.
    bare_metal_provider_count: i64,
    bare_metal_providers_not_listed_count: i64,
    /// The services a read has heard from, by what Keystone's catalog calls them.
    services: Vec<String>,
    /// Of those, the ones that have never let this credential in.
    closed_services: Vec<String>,
    vcpu_capacity: i64,
    vcpu_allocated: i64,
    memory_capacity_bytes: i64,
    memory_allocated_bytes: i64,
    storage_capacity_bytes: i64,
    storage_used_bytes: i64,
    stack_count: i64,
    container_cluster_count: i64,
    share_count: i64,
    load_balancer_count: i64,
    database_instance_count: i64,
    object_container_count: i64,
    dns_zone_count: i64,
}

/// Where a cloud is and which services answered for it.
#[derive(Debug)]
struct Places {
    region_count: i64,
    availability_zone_count: i64,
    services: Option<Vec<String>>,
    closed_services: Option<Vec<String>>,
}
from_row!(Places {
    region_count: "regionCount",
    availability_zone_count: "availabilityZoneCount",
    services: "services",
    closed_services: "closedServices",
});

/// `getInventorySummary`: what a cloud holds, or a region of it. Projects belong to a Keystone
/// rather than to a region, so they count whichever one is read. Nova's zone `internal` is where
/// its own workers sit and no instance can go, so it is none that anyone would count.
pub(crate) async fn inventory_summary(
    cloud: Cloud<'_>,
    region_name: Option<&str>,
) -> Result<InventorySummary, sqlx::Error> {
    let by_kind: Vec<Sums> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT NULL::text AS "regionName", {} FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "deletedAt" IS NULL
             AND ($3::text IS NULL OR "regionName" = $3 OR "regionName" IS NULL)
           GROUP BY "kind""#,
        sums()
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(region_name)
    .fetch_all(cloud.pool)
    .await?;
    let places: Places = sqlx::query_as(
        r#"SELECT COUNT(DISTINCT "regionName") AS "regionCount",
                  ARRAY_AGG(DISTINCT "name") FILTER (WHERE "kind" = 'Api' AND "name" <> '')
                    AS "services",
                  ARRAY_AGG(DISTINCT "name") FILTER (WHERE "kind" = 'Api' AND "status" = 'down'
                    AND "facts"->>'vouchedAt' IS NULL
                    AND "name" IN ('dns', 'gnocchi', 'object-store', 'database'))
                    AS "closedServices",
                  COUNT(DISTINCT "availabilityZone") FILTER (WHERE "availabilityZone" <> 'internal'
                    AND ("kind" = 'Hypervisor'
                      OR ("kind" = 'Service' AND "facts"->>'family' = 'compute')))
                    AS "availabilityZoneCount"
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "deletedAt" IS NULL
             AND ($3::text IS NULL OR "regionName" = $3 OR "regionName" IS NULL)
             AND "kind" IN ('Api', 'Hypervisor', 'Service')"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(region_name)
    .fetch_one(cloud.pool)
    .await?;

    let of = |part_kind: &str| {
        by_kind
            .iter()
            .find(|sums| sums.kind == part_kind)
            .cloned()
            .unwrap_or_default()
    };
    let hosts = of(kind::HYPERVISOR);
    let pools = of(kind::STORAGE_POOL);
    let instances = of(kind::INSTANCE);
    let workers = of(kind::SERVICE);
    let providers = of(kind::PLACEMENT_PROVIDER).count;
    // A read of its own, which a cloud without bare metal never pays for.
    let not_listed = if providers > 0 {
        providers_not_listed(cloud, region_name).await?
    } else {
        0
    };
    Ok(InventorySummary {
        region_count: places.region_count,
        availability_zone_count: places.availability_zone_count,
        hypervisor_count: hosts.count,
        instance_count: instances.count,
        active_instance_count: instances.active,
        volume_count: of(kind::VOLUME).count,
        network_count: of(kind::NETWORK).count,
        router_count: of(kind::ROUTER).count,
        floating_ip_count: of(kind::FLOATING_IP).count,
        project_count: of(kind::PROJECT).count,
        service_count: workers.count,
        down_service_count: workers.down,
        bare_metal_node_count: of(kind::BARE_METAL_NODE).count,
        bare_metal_provider_count: providers,
        bare_metal_providers_not_listed_count: not_listed,
        services: places.services.unwrap_or_default(),
        closed_services: places.closed_services.unwrap_or_default(),
        vcpu_capacity: hosts.vcpu_capacity,
        vcpu_allocated: hosts.vcpu_allocated,
        memory_capacity_bytes: hosts.memory_capacity,
        memory_allocated_bytes: hosts.memory_allocated,
        storage_capacity_bytes: pools.disk_capacity,
        storage_used_bytes: pools.disk_allocated,
        stack_count: of(kind::STACK).count,
        container_cluster_count: of(kind::CONTAINER_CLUSTER).count,
        share_count: of(kind::SHARE).count,
        load_balancer_count: of(kind::LOAD_BALANCER).count,
        database_instance_count: of(kind::DATABASE_INSTANCE).count,
        object_container_count: of(kind::OBJECT_CONTAINER).count,
        dns_zone_count: of(kind::DNS_ZONE).count,
    })
}

/// How many of the nodes Placement holds are none that Ironic has shown this credential.
async fn providers_not_listed(
    cloud: Cloud<'_>,
    region_name: Option<&str>,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OpenStackResource" AS provider
           WHERE provider."projectId" = $1 AND provider."openStackCloudId" = $2
             AND provider."kind" = 'PlacementProvider' AND provider."deletedAt" IS NULL
             AND ($3::text IS NULL OR provider."regionName" = $3 OR provider."regionName" IS NULL)
             AND NOT EXISTS (
               SELECT 1 FROM "OpenStackResource" AS node
               WHERE node."projectId" = $1 AND node."openStackCloudId" = $2
                 AND node."kind" = 'BareMetalNode' AND node."externalId" = provider."name"
                 AND node."deletedAt" IS NULL)"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(region_name)
    .fetch_one(cloud.pool)
    .await
}

/// What one region holds (`OpenStackRegionSummary`).
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RegionSummary {
    region_name: String,
    api_count: i64,
    down_api_count: i64,
    service_count: i64,
    down_service_count: i64,
    hypervisor_count: i64,
    instance_count: i64,
    vcpu_capacity: i64,
    vcpu_allocated: i64,
    memory_capacity_bytes: i64,
    memory_allocated_bytes: i64,
    storage_capacity_bytes: i64,
    storage_used_bytes: i64,
}

/// `getRegionSummaries`: what each region holds, in one read. A row that names no region is
/// Keystone's, or was collected before anything named its region, and is in none.
pub(crate) async fn region_summaries(cloud: Cloud<'_>) -> Result<Vec<RegionSummary>, sqlx::Error> {
    let rows: Vec<Sums> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT "regionName", {} FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "deletedAt" IS NULL
             AND "regionName" IS NOT NULL
             AND "kind" IN ('Api', 'Service', 'Hypervisor', 'Instance', 'StoragePool')
           GROUP BY "regionName", "kind""#,
        sums()
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .fetch_all(cloud.pool)
    .await?;
    let mut regions: HashMap<String, RegionSummary> = HashMap::new();
    for row in rows {
        let name = row.region_name.unwrap_or_default();
        let region = regions
            .entry(name.clone())
            .or_insert_with(|| RegionSummary {
                region_name: name,
                ..RegionSummary::default()
            });
        match row.kind.as_str() {
            kind::API => {
                region.api_count = row.count;
                region.down_api_count = row.down;
            }
            kind::SERVICE => {
                region.service_count = row.count;
                region.down_service_count = row.down;
            }
            kind::HYPERVISOR => {
                region.hypervisor_count = row.count;
                region.vcpu_capacity = row.vcpu_capacity;
                region.vcpu_allocated = row.vcpu_allocated;
                region.memory_capacity_bytes = row.memory_capacity;
                region.memory_allocated_bytes = row.memory_allocated;
            }
            kind::INSTANCE => region.instance_count = row.count,
            _ => {
                region.storage_capacity_bytes = row.disk_capacity;
                region.storage_used_bytes = row.disk_allocated;
            }
        }
    }
    let mut regions: Vec<RegionSummary> = regions.into_values().collect();
    regions
        .sort_by(|first, second| locale_compare_default(&first.region_name, &second.region_name));
    Ok(regions)
}

/// One project of a list of those that hold the most (`OpenStackTopConsumer`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopConsumer {
    /// Keystone's ID, because a project can be renamed.
    project_id: String,
    /// Its name, where the inventory holds its project row.
    name: Option<String>,
    value: i64,
}

/// Who holds the most of a cloud (`OpenStackTopConsumers`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TopConsumers {
    projects_by_instances: Vec<TopConsumer>,
    projects_by_volume_bytes: Vec<TopConsumer>,
}

/// `getTopConsumers`: who runs the most instances of a cloud or a region, and who has asked
/// Cinder for the most.
pub(crate) async fn top_consumers(
    cloud: Cloud<'_>,
    region_name: Option<&str>,
) -> Result<TopConsumers, sqlx::Error> {
    let top = async |part_kind: &str, value: &str| -> Result<Vec<(String, i64)>, sqlx::Error> {
        sqlx::query_as(AssertSqlSafe(format!(
            r#"SELECT "openStackProjectId", {value} FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = $3
                 AND "deletedAt" IS NULL AND "openStackProjectId" IS NOT NULL
                 AND ($4::text IS NULL OR "regionName" = $4)
               GROUP BY 1 ORDER BY 2 DESC, 1 ASC LIMIT $5"#
        )))
        .bind(cloud.project_id)
        .bind(cloud.id)
        .bind(part_kind)
        .bind(region_name)
        .bind(TOP_CONSUMERS)
        .fetch_all(cloud.pool)
        .await
    };
    let by_instances = top(kind::INSTANCE, "COUNT(*)").await?;
    let by_volume_bytes = top(
        kind::VOLUME,
        r#"COALESCE(SUM("diskCapacityBytes"), 0)::bigint"#,
    )
    .await?;
    let ids: Vec<&str> = by_instances
        .iter()
        .chain(&by_volume_bytes)
        .map(|(id, _)| id.as_str())
        .collect();
    let names = project_names(cloud, &ids).await?;
    let named = |rows: Vec<(String, i64)>| {
        rows.into_iter()
            .map(|(project_id, value)| TopConsumer {
                name: names.get(&project_id).cloned(),
                project_id,
                value,
            })
            .collect()
    };
    Ok(TopConsumers {
        projects_by_instances: named(by_instances),
        projects_by_volume_bytes: named(by_volume_bytes),
    })
}

/// What `counts` can count the parts of a kind by (`OPENSTACK_COUNTABLE`), as the column that
/// says it.
pub(crate) fn counted_column(part_kind: &str, by: &str) -> Option<&'static str> {
    match (part_kind, by) {
        (kind::INSTANCE, "flavor") => Some(r#""facts"->>'flavorId'"#),
        (kind::VOLUME, "volumeType") => Some(r#""facts"->>'volumeType'"#),
        (
            kind::INSTANCE
            | kind::VOLUME
            | kind::SNAPSHOT
            | kind::BACKUP
            | kind::NETWORK
            | kind::SUBNET
            | kind::ROUTER
            | kind::FLOATING_IP
            | kind::SHARE
            | kind::LOAD_BALANCER
            | kind::DATABASE_INSTANCE
            | kind::OBJECT_CONTAINER
            | kind::DNS_ZONE
            | kind::STACK
            | kind::CONTAINER_CLUSTER,
            "project",
        ) => Some(r#""openStackProjectId""#),
        _ => None,
    }
}

/// How many of a kind hold one value in one region (`OpenStackCountRow`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CountRow {
    value: Option<String>,
    region_name: Option<String>,
    count: i64,
    /// What they add up to, of those that have a size.
    size_bytes: i64,
}
from_row!(CountRow {
    value: "value",
    region_name: "regionName",
    count: "count",
    size_bytes: "sizeBytes",
});

/// `getCounts`: how many of a kind there are by what they hold, in each region, in one read, so
/// that a list can say how many instances use each flavor on its page. `column` is
/// [`counted_column`]'s.
pub(crate) async fn counts(
    cloud: Cloud<'_>,
    part_kind: &str,
    column: &'static str,
) -> Result<Vec<CountRow>, sqlx::Error> {
    sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT {column} AS "value", "regionName", COUNT(*) AS "count",
                  COALESCE(SUM("diskCapacityBytes"), 0)::bigint AS "sizeBytes"
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = $3
             AND "deletedAt" IS NULL
           GROUP BY 1, 2 ORDER BY 3 DESC, 1 ASC, 2 ASC LIMIT $4"#
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(part_kind)
    .bind(COUNTED_VALUES)
    .fetch_all(cloud.pool)
    .await
}

/// What there is of one resource class (`OpenStackBareMetalClass`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BareMetalClass {
    /// `None` for the nodes that have none.
    resource_class: Option<String>,
    node_count: i64,
    /// Those that can take an instance now.
    available_count: i64,
    deployed_count: i64,
    maintenance_count: i64,
    failed_count: i64,
}
from_row!(BareMetalClass {
    resource_class: "resourceClass",
    node_count: "nodeCount",
    available_count: "availableCount",
    deployed_count: "deployedCount",
    maintenance_count: "maintenanceCount",
    failed_count: "failedCount",
});

/// `getBareMetalClasses`: what there is of each resource class. A node can take an instance when
/// it is available, not in maintenance, not retired, and answers for its power.
pub(crate) async fn bare_metal_classes(
    cloud: Cloud<'_>,
    region_name: Option<&str>,
) -> Result<Vec<BareMetalClass>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "facts"->>'resourceClass' AS "resourceClass", COUNT(*) AS "nodeCount",
                  COUNT(*) FILTER (WHERE "status" = 'available'
                    AND COALESCE("adminState", '') <> 'maintenance'
                    AND COALESCE("facts"->>'powerState', '') NOT IN ('', 'error')
                    AND COALESCE("facts"->>'isRetired', 'false') <> 'true') AS "availableCount",
                  COUNT(*) FILTER (WHERE "status" = 'active') AS "deployedCount",
                  COUNT(*) FILTER (WHERE "adminState" = 'maintenance') AS "maintenanceCount",
                  COUNT(*) FILTER (WHERE "status" = ANY($3)) AS "failedCount"
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = 'BareMetalNode'
             AND "deletedAt" IS NULL AND ($4::text IS NULL OR "regionName" = $4)
           GROUP BY 1 ORDER BY 2 DESC, 1 ASC NULLS LAST LIMIT $5"#,
    )
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(&BARE_METAL_ERROR_STATES[..])
    .bind(region_name)
    .bind(BARE_METAL_CLASSES)
    .fetch_all(cloud.pool)
    .await
}

/// The failed nodes of one class, and whether there were more.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FailedNodes {
    rows: Vec<PartRow>,
    is_truncated: bool,
}

/// `getBareMetalFailedNodes`: the very nodes [`bare_metal_classes`] counts as failed of one class,
/// `None` for the nodes that have none.
pub(crate) async fn bare_metal_failed_nodes(
    cloud: Cloud<'_>,
    resource_class: Option<&str>,
    region_name: Option<&str>,
) -> Result<FailedNodes, sqlx::Error> {
    let mut rows: Vec<PartRow> = sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT {PART_COLUMNS} FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2 AND "kind" = 'BareMetalNode'
             AND "deletedAt" IS NULL AND "status" = ANY($3)
             AND ("facts"->>'resourceClass') IS NOT DISTINCT FROM $4::text
             AND ($5::text IS NULL OR "regionName" = $5)
           ORDER BY "name" ASC NULLS LAST, "externalId" ASC
           LIMIT {}"#,
        BARE_METAL_FAILED_NODES + 1
    )))
    .bind(cloud.project_id)
    .bind(cloud.id)
    .bind(&BARE_METAL_ERROR_STATES[..])
    .bind(resource_class)
    .bind(region_name)
    .fetch_all(cloud.pool)
    .await?;
    let is_truncated = rows.len() > BARE_METAL_FAILED_NODES;
    rows.truncate(BARE_METAL_FAILED_NODES);
    Ok(FailedNodes { rows, is_truncated })
}
