//! WHERE A HOST, A KUBERNETES NODE OR A SERVICE RUNS ON OPENSTACK, AND WHICH KUBERNETES CLUSTER A
//! MAGNUM CLUSTER IS (Node's `OpenStackAcrossProducts`), for the pages of either end.
//!
//! No link is made on a guess: a name or an ID that two parts have links to neither. All of the
//! project is looked at to say so, and who asks is told only what they may read: see the routes.

use crate::openstack_across_products::{
    read_active_cloud_ids, read_instance_ids_in_another_cloud, read_kubernetes_nodes_of_cluster,
    read_kubernetes_nodes_of_instances, KubernetesNodeRow, INSTANCES_PER_REACH,
    SERVICE_ON_POD_FRESH_HOURS, SERVICE_PLACEMENT_FRESH_DAYS,
};
use crate::openstack_inventory::from_row;
use chrono::{DateTime, Duration, Utc};
use ou_openstack::links::{
    instance_id_of_provider_id, magnum_cluster_of_servers, only_match, server_names_of_stack,
    stack_name_of_server, MagnumCluster, ServerOfNode,
};
use ou_telemetry::correlation::canonicalize_entity_value;
use ou_telemetry::inventory::openstack::kind;
use ou_telemetry::inventory::openstack::links::find_part_of_host;
use serde::Serialize;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap, HashSet};
use uuid::Uuid;

/// The most places a service's page names (`OPENSTACK_SERVICE_PLACEMENT_LIMIT`).
const PLACEMENTS_OF_A_SERVICE: usize = 10;
/// The most machines of a service that are looked at, of either sort (`SERVICE_MACHINES_READ`).
const MACHINES_OF_A_SERVICE: i64 = 20;
/// A cloud's Magnum clusters are few. This keeps a mistaken read harmless (`MAGNUM_CLUSTERS_READ`).
const MAGNUM_CLUSTERS_READ: i64 = 500;

/// Which part of a cloud something runs on, and where that is (`OpenStackPlacement`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Placement {
    /// The part's own row.
    #[serde(skip)]
    part_id: Uuid,
    pub(crate) open_stack_cloud_id: Uuid,
    pub(crate) cloud_name: Option<String>,
    /// `instance` or `hypervisor`.
    kind: String,
    /// The instance's UUID, or the hypervisor's own ID.
    pub(crate) external_id: String,
    pub(crate) name: Option<String>,
    region_name: Option<String>,
    pub(crate) availability_zone: Option<String>,
    /// The hypervisor it runs on, or this one. None for an instance that was never placed.
    pub(crate) hypervisor_name: Option<String>,
    hypervisor_external_id: Option<String>,
    /// Whose it is, for an instance.
    pub(crate) open_stack_project_id: Option<String>,
    pub(crate) open_stack_project_name: Option<String>,
    status: Option<String>,
}
from_row!(Placement {
    part_id: "_id",
    open_stack_cloud_id: "openStackCloudId",
    cloud_name: "cloudName",
    kind: "kind",
    external_id: "externalId",
    name: "name",
    region_name: "regionName",
    availability_zone: "availabilityZone",
    hypervisor_name: "hypervisorName",
    hypervisor_external_id: "hypervisorExternalId",
    open_stack_project_id: "openStackProjectId",
    open_stack_project_name: "openStackProjectName",
    status: "status",
});

impl Placement {
    /// Whether the machine is a hypervisor itself, not an instance on one.
    pub(crate) fn is_hypervisor(&self) -> bool {
        self.kind == "hypervisor"
    }
}

/// One of the places a service runs at (`OpenStackServicePlacement`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ServicePlacement {
    /// The host or the Kubernetes node, as its telemetry names it.
    pub(crate) host_name: String,
    /// The host's own page, when it is a host that OneUptime knows.
    pub(crate) host_id: Option<Uuid>,
    /// The cluster of a Kubernetes node.
    pub(crate) kubernetes_cluster_id: Option<Uuid>,
    pub(crate) placement: Placement,
}

/// A machine a service runs on that is a part of a cloud, before that part is read.
struct Machine {
    host_name: String,
    host_id: Option<Uuid>,
    kubernetes_cluster_id: Option<Uuid>,
    part_id: Uuid,
}

/// Where these parts are, by their rows (`toPlacement`).
async fn read_placements(
    pool: &PgPool,
    project_id: Uuid,
    part_ids: &[Uuid],
) -> Result<HashMap<Uuid, Placement>, sqlx::Error> {
    if part_ids.is_empty() {
        return Ok(HashMap::new());
    }
    // Two regions can each have a host of one name: without the instance's region, neither is it.
    let placements: Vec<Placement> = sqlx::query_as(
        r#"SELECT part."_id", part."openStackCloudId",
                  NULLIF(cloud."name", '') AS "cloudName",
                  CASE part."kind" WHEN 'Hypervisor' THEN 'hypervisor' ELSE 'instance' END AS "kind",
                  part."externalId",
                  NULLIF(part."name", '') AS "name",
                  NULLIF(part."regionName", '') AS "regionName",
                  NULLIF(part."availabilityZone", '') AS "availabilityZone",
                  NULLIF(part."hypervisorName", '') AS "hypervisorName",
                  CASE part."kind" WHEN 'Hypervisor' THEN part."externalId" ELSE (
                      SELECT CASE COUNT(*) WHEN 1 THEN MIN(host."externalId") END
                      FROM "OpenStackResource" AS host
                      WHERE host."projectId" = part."projectId"
                        AND host."openStackCloudId" = part."openStackCloudId"
                        AND host."kind" = 'Hypervisor' AND host."deletedAt" IS NULL
                        AND host."hypervisorName" = part."hypervisorName"
                        AND (NULLIF(part."regionName", '') IS NULL
                             OR host."regionName" = part."regionName")
                  ) END AS "hypervisorExternalId",
                  NULLIF(part."openStackProjectId", '') AS "openStackProjectId",
                  (SELECT NULLIF(owner."name", '')
                   FROM "OpenStackResource" AS owner
                   WHERE owner."projectId" = part."projectId"
                     AND owner."openStackCloudId" = part."openStackCloudId"
                     AND owner."kind" = 'Project' AND owner."deletedAt" IS NULL
                     AND owner."externalId" = part."openStackProjectId"
                   ORDER BY owner."createdAt" DESC
                   LIMIT 1) AS "openStackProjectName",
                  NULLIF(part."status", '') AS "status"
           FROM "OpenStackResource" AS part
           JOIN "OpenStackCloud" AS cloud
             ON cloud."_id" = part."openStackCloudId" AND cloud."deletedAt" IS NULL
           WHERE part."projectId" = $1 AND part."_id" = ANY($2) AND part."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(part_ids)
    .fetch_all(pool)
    .await?;
    Ok(placements
        .into_iter()
        .map(|placement| (placement.part_id, placement))
        .collect())
}

/// `OpenStackAcrossProducts.getPlacementOfHost`: which part of its cloud a host is. Only a host
/// that was linked to a cloud is one, and it is looked for in that cloud alone.
pub(crate) async fn placement_of_host(
    pool: &PgPool,
    project_id: Uuid,
    host_id: Uuid,
) -> Result<Option<Placement>, sqlx::Error> {
    let host: Option<(Option<String>, Option<String>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "hostId", "hostIdentifier", "openStackCloudId" FROM "Host"
           WHERE "projectId" = $1 AND "_id" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(host_id)
    .fetch_optional(pool)
    .await?;
    let Some((said, host_identifier, Some(cloud_id))) = host else {
        return Ok(None);
    };
    let part = find_part_of_host(
        pool,
        project_id,
        said.as_deref(),
        host_identifier.as_deref(),
        Some(cloud_id),
    )
    .await?;
    let Some(part) = part else {
        return Ok(None);
    };
    Ok(read_placements(pool, project_id, &[part.id])
        .await?
        .remove(&part.id))
}

/// The instance that a Kubernetes node says it is, in `spec.providerID`. That is no name and
/// cannot be mistaken, but an ID that two clouds hold still says nothing.
async fn part_of_kubernetes_node(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    node_name: &str,
) -> Result<Option<Uuid>, sqlx::Error> {
    let provider_ids: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "spec"->>'providerID' FROM "KubernetesResource"
           WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
             AND "kind" = 'Node' AND "name" = $3 AND "deletedAt" IS NULL
           LIMIT 2"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(node_name)
    .fetch_all(pool)
    .await?;
    let provider_id = only_match(provider_ids).flatten();
    let Some(instance_id) = instance_id_of_provider_id(provider_id.as_deref()) else {
        return Ok(None);
    };
    let part = find_part_of_host(pool, project_id, Some(&instance_id), None, None).await?;
    Ok(part.map(|part| part.id))
}

/// `OpenStackAcrossProducts.getPlacementOfKubernetesNode`.
pub(crate) async fn placement_of_kubernetes_node(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    node_name: &str,
) -> Result<Option<Placement>, sqlx::Error> {
    let part = part_of_kubernetes_node(pool, project_id, cluster_id, node_name).await?;
    let Some(part_id) = part else {
        return Ok(None);
    };
    Ok(read_placements(pool, project_id, &[part_id])
        .await?
        .remove(&part_id))
}

/// The name that the telemetry of a service calls it by: the one it was first reported with,
/// whatever it is called since. None when the project has no such service.
pub(crate) async fn telemetry_name_of_service(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let name: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT COALESCE(NULLIF("telemetryServiceName", ''), "name") FROM "Service"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(service_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(name.flatten())
}

/// `OpenStackAcrossProducts.getPlacementsOfService`: every host that the service's telemetry names
/// and every Kubernetes node its pods are on, as far as they are a part of a cloud. A service on
/// several machines has several places, and that is an answer, not a guess. `telemetry_name` is
/// what its telemetry calls it. A place that both a host and a node name is one place.
pub(crate) async fn placements_of_service(
    pool: &PgPool,
    project_id: Uuid,
    telemetry_name: &str,
    now: DateTime<Utc>,
) -> Result<Vec<ServicePlacement>, sqlx::Error> {
    // Items hold what names them as this has it: see `correlation`.
    let name = canonicalize_entity_value(telemetry_name);
    let mut machines = hosts_of_service(pool, project_id, &name, now).await?;
    machines.extend(kubernetes_nodes_of_service(pool, project_id, &name, now).await?);
    let mut parts = HashSet::new();
    machines.retain(|machine| parts.insert(machine.part_id));
    machines.truncate(PLACEMENTS_OF_A_SERVICE);

    let part_ids: Vec<Uuid> = machines.iter().map(|machine| machine.part_id).collect();
    let mut placements = read_placements(pool, project_id, &part_ids).await?;
    Ok(machines
        .into_iter()
        .filter_map(|machine| {
            Some(ServicePlacement {
                host_name: machine.host_name,
                host_id: machine.host_id,
                kubernetes_cluster_id: machine.kubernetes_cluster_id,
                placement: placements.remove(&machine.part_id)?,
            })
        })
        .collect())
}

/// The hosts that the service's own telemetry names (`readPlacementsThroughHosts`).
async fn hosts_of_service(
    pool: &PgPool,
    project_id: Uuid,
    service_name: &str,
    now: DateTime<Utc>,
) -> Result<Vec<Machine>, sqlx::Error> {
    let named: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT DISTINCT host."identifyingAttributes"->>'host.name',
                  host."descriptiveAttributes"->>'host.id'
           FROM "InventoryItem" AS service
           JOIN "InventoryItemRelationship" AS rel
             ON rel."projectId" = service."projectId"
            AND rel."fromEntityKey" = service."entityKey"
            AND rel."relationshipType" = 'hosted-on'
            AND rel."lastSeenAt" >= $3
            AND rel."deletedAt" IS NULL
           JOIN "InventoryItem" AS host
             ON host."projectId" = rel."projectId"
            AND host."entityKey" = rel."toEntityKey"
            AND host."entityType" = 'host'
            AND host."deletedAt" IS NULL
           WHERE service."projectId" = $1
             AND service."entityType" = 'service'
             AND service."identifyingAttributes"->>'service.name' = $2
             AND service."deletedAt" IS NULL
           ORDER BY 1, 2
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(service_name)
    .bind(now - Duration::days(SERVICE_PLACEMENT_FRESH_DAYS))
    .bind(MACHINES_OF_A_SERVICE)
    .fetch_all(pool)
    .await?;
    let names: Vec<String> = named
        .iter()
        .filter_map(|(name, _)| name.as_deref().map(str::to_lowercase))
        .collect();
    let known: HashMap<String, (Uuid, Option<String>, Option<Uuid>)> =
        sqlx::query_as::<_, (String, Uuid, Option<String>, Option<Uuid>)>(
            r#"SELECT DISTINCT ON (LOWER("hostIdentifier"))
                      LOWER("hostIdentifier"), "_id", "hostId", "openStackCloudId"
               FROM "Host"
               WHERE "projectId" = $1 AND LOWER("hostIdentifier") = ANY($2)
                 AND "deletedAt" IS NULL
               ORDER BY LOWER("hostIdentifier"), "createdAt" DESC"#,
        )
        .bind(project_id)
        .bind(&names)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|(name, id, said, cloud_id)| (name, (id, said, cloud_id)))
        .collect();

    let mut machines = Vec::new();
    for (host_name, said) in named {
        let Some(host_name) = host_name.filter(|name| !name.is_empty()) else {
            continue;
        };
        let host = known.get(&host_name.to_lowercase());
        let host_said = host
            .and_then(|(_, said, _)| said.as_deref())
            .filter(|said| !said.is_empty());
        let part = find_part_of_host(
            pool,
            project_id,
            host_said.or(said.as_deref()),
            Some(&host_name),
            host.and_then(|(_, _, cloud_id)| *cloud_id),
        )
        .await?;
        if let Some(part) = part {
            machines.push(Machine {
                host_name,
                host_id: host.map(|(id, _, _)| *id),
                kubernetes_cluster_id: None,
                part_id: part.id,
            });
        }
    }
    Ok(machines)
}

/// The nodes that the service's pods are on (`readPlacementsThroughKubernetesNodes`). A service
/// in Kubernetes names no host: its pod's own name is no machine's.
async fn kubernetes_nodes_of_service(
    pool: &PgPool,
    project_id: Uuid,
    service_name: &str,
    now: DateTime<Utc>,
) -> Result<Vec<Machine>, sqlx::Error> {
    let named: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
        r#"SELECT DISTINCT node."identifyingAttributes"->>'k8s.cluster.name',
                  node."identifyingAttributes"->>'k8s.node.name'
           FROM "InventoryItem" AS service
           JOIN "InventoryItemRelationship" AS "onPod"
             ON "onPod"."projectId" = service."projectId"
            AND "onPod"."fromEntityKey" = service."entityKey"
            AND "onPod"."relationshipType" = 'runs-on'
            AND "onPod"."lastSeenAt" >= $3
            AND "onPod"."deletedAt" IS NULL
           JOIN "InventoryItem" AS pod
             ON pod."projectId" = "onPod"."projectId"
            AND pod."entityKey" = "onPod"."toEntityKey"
            AND pod."entityType" = 'k8s.pod'
            AND pod."deletedAt" IS NULL
           JOIN "InventoryItemRelationship" AS "onNode"
             ON "onNode"."projectId" = pod."projectId"
            AND "onNode"."fromEntityKey" = pod."entityKey"
            AND "onNode"."relationshipType" = 'runs-on'
            AND "onNode"."lastSeenAt" >= $3
            AND "onNode"."deletedAt" IS NULL
           JOIN "InventoryItem" AS node
             ON node."projectId" = "onNode"."projectId"
            AND node."entityKey" = "onNode"."toEntityKey"
            AND node."entityType" = 'k8s.node'
            AND node."deletedAt" IS NULL
           WHERE service."projectId" = $1
             AND service."entityType" = 'service'
             AND service."identifyingAttributes"->>'service.name' = $2
             AND service."deletedAt" IS NULL
           ORDER BY 1, 2
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(service_name)
    .bind(now - Duration::hours(SERVICE_ON_POD_FRESH_HOURS))
    .bind(MACHINES_OF_A_SERVICE)
    .fetch_all(pool)
    .await?;
    let identifiers: Vec<String> = named
        .iter()
        .filter_map(|(cluster, _)| cluster.as_deref().map(str::to_lowercase))
        .filter(|identifier| !identifier.is_empty())
        .collect();
    if identifiers.is_empty() {
        return Ok(Vec::new());
    }
    let clusters: HashMap<String, Uuid> = sqlx::query_as::<_, (String, Uuid)>(
        r#"SELECT DISTINCT ON (LOWER("clusterIdentifier")) LOWER("clusterIdentifier"), "_id"
           FROM "KubernetesCluster"
           WHERE "projectId" = $1 AND LOWER("clusterIdentifier") = ANY($2)
             AND "deletedAt" IS NULL
           ORDER BY LOWER("clusterIdentifier"), "createdAt" DESC"#,
    )
    .bind(project_id)
    .bind(&identifiers)
    .fetch_all(pool)
    .await?
    .into_iter()
    .collect();

    let mut machines = Vec::new();
    for (identifier, node_name) in named {
        let cluster_id = identifier.and_then(|name| clusters.get(&name.to_lowercase()).copied());
        let (Some(cluster_id), Some(node_name)) = (cluster_id, node_name) else {
            continue;
        };
        let part = part_of_kubernetes_node(pool, project_id, cluster_id, &node_name).await?;
        if let Some(part_id) = part {
            machines.push(Machine {
                host_name: node_name,
                host_id: None,
                kubernetes_cluster_id: Some(cluster_id),
                part_id,
            });
        }
    }
    Ok(machines)
}

/// What either end of the link says of the other (`OpenStackContainerClusterLink`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ContainerClusterLink {
    pub(crate) open_stack_cloud_id: String,
    cloud_name: Option<String>,
    region_name: Option<String>,
    /// Magnum's UUID of the cluster.
    external_id: String,
    name: Option<String>,
    status: Option<String>,
    pub(crate) kubernetes_cluster_id: String,
    kubernetes_cluster_name: String,
    /// How many of the Kubernetes cluster's nodes are this cluster's servers.
    node_count: usize,
}

/// The row of a [`MagnumCluster`].
struct MagnumClusterRow {
    cloud_id: String,
    region_name: Option<String>,
    external_id: String,
    stack_name: Option<String>,
    name: Option<String>,
    status: Option<String>,
    master_count: Option<Value>,
    node_count: Option<Value>,
}
from_row!(MagnumClusterRow {
    cloud_id: "cloudId",
    region_name: "regionName",
    external_id: "externalId",
    stack_name: "stackName",
    name: "name",
    status: "status",
    master_count: "masterCount",
    node_count: "nodeCount",
});

/// The Magnum clusters of these clouds and the stacks that built them, by a stack's name or by
/// Magnum's UUID (`readMagnumClusters`).
async fn read_magnum_clusters(
    pool: &PgPool,
    project_id: Uuid,
    cloud_ids: &[Uuid],
    stack_names: Option<&[String]>,
    external_id: Option<&str>,
) -> Result<Vec<MagnumCluster>, sqlx::Error> {
    let rows: Vec<MagnumClusterRow> = sqlx::query_as(
        r#"SELECT cluster."openStackCloudId"::text AS "cloudId",
                  cluster."regionName",
                  cluster."externalId",
                  stack."name" AS "stackName",
                  cluster."name",
                  cluster."status",
                  cluster."facts"->'masterCount' AS "masterCount",
                  cluster."facts"->'nodeCount' AS "nodeCount"
           FROM "OpenStackResource" AS cluster
           JOIN "OpenStackResource" AS stack
             ON stack."projectId" = cluster."projectId"
            AND stack."openStackCloudId" = cluster."openStackCloudId"
            AND stack."regionName" IS NOT DISTINCT FROM cluster."regionName"
            AND stack."kind" = 'Stack'
            AND stack."deletedAt" IS NULL
            AND stack."externalId" = cluster."facts"->>'stackId'
           WHERE cluster."projectId" = $1
             AND cluster."openStackCloudId" = ANY($2)
             AND cluster."kind" = 'ContainerCluster'
             AND cluster."deletedAt" IS NULL
             AND ($3::text[] IS NULL OR stack."name" = ANY($3))
             AND ($4::text IS NULL OR cluster."externalId" = $4)
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(cloud_ids)
    .bind(stack_names)
    .bind(external_id)
    .bind(MAGNUM_CLUSTERS_READ)
    .fetch_all(pool)
    .await?;
    let count = |fact: Option<Value>| fact.as_ref().and_then(Value::as_f64);
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            Some(MagnumCluster {
                cloud_id: row.cloud_id,
                region_name: row.region_name,
                external_id: row.external_id,
                stack_name: row.stack_name.filter(|name| !name.is_empty())?,
                name: row.name,
                status: row.status,
                master_count: count(row.master_count),
                node_count: count(row.node_count),
            })
        })
        .collect())
}

/// The Magnum cluster that these Kubernetes nodes' servers say they are
/// (`readMagnumClusterOfNodes`).
async fn magnum_cluster_of_nodes(
    pool: &PgPool,
    project_id: Uuid,
    nodes: &[KubernetesNodeRow],
) -> Result<Option<MagnumCluster>, sqlx::Error> {
    // Most Kubernetes clusters are on no cloud, and this is asked for each one's page.
    if nodes.is_empty() {
        return Ok(None);
    }
    let cloud_ids = read_active_cloud_ids(pool, project_id).await?;
    if cloud_ids.is_empty() {
        return Ok(None);
    }
    let instance_ids: Vec<&str> = nodes.iter().map(|node| node.instance_id.as_str()).collect();
    let servers: Vec<ServerOfNode> =
        sqlx::query_as::<_, (String, String, Option<String>, Option<String>)>(
            r#"SELECT "externalId", "openStackCloudId"::text, "regionName", "name"
               FROM "OpenStackResource"
               WHERE "projectId" = $1 AND "openStackCloudId" = ANY($2)
                 AND "kind" = $3 AND "deletedAt" IS NULL AND "externalId" = ANY($4)"#,
        )
        .bind(project_id)
        .bind(&cloud_ids)
        .bind(kind::INSTANCE)
        .bind(&instance_ids)
        .fetch_all(pool)
        .await?
        .into_iter()
        .map(|(instance_id, cloud_id, region_name, name)| ServerOfNode {
            instance_id,
            cloud_id,
            region_name,
            name,
        })
        .collect();
    let stack_names: Vec<String> = servers
        .iter()
        .filter_map(|server| stack_name_of_server(server.name.as_deref()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if stack_names.is_empty() {
        return Ok(None);
    }
    let clusters =
        read_magnum_clusters(pool, project_id, &cloud_ids, Some(&stack_names), None).await?;
    Ok(magnum_cluster_of_servers(&servers, clusters))
}

/// What makes it a link, whichever end asks: the Kubernetes nodes on this cluster's servers are
/// all of one Kubernetes cluster, and that one's nodes say that this is their Magnum cluster
/// (`readLinkOfMagnumCluster`).
async fn link_of_magnum_cluster(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    cluster: MagnumCluster,
) -> Result<Option<ContainerClusterLink>, sqlx::Error> {
    let instance_ids: Vec<String> = sqlx::query_scalar(
        r#"SELECT "externalId" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = $3 AND "deletedAt" IS NULL
             AND "regionName" IS NOT DISTINCT FROM $4
             AND "name" = ANY($5)
           LIMIT $6"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(kind::INSTANCE)
    .bind(cluster.region_name.as_deref())
    .bind(server_names_of_stack(
        &cluster.stack_name,
        cluster.master_count,
        cluster.node_count,
    ))
    .bind(INSTANCES_PER_REACH)
    .fetch_all(pool)
    .await?;
    let in_another_cloud =
        read_instance_ids_in_another_cloud(pool, project_id, cloud_id, &instance_ids).await?;
    let mut nodes = read_kubernetes_nodes_of_instances(pool, project_id, &instance_ids).await?;
    nodes.retain(|node| !in_another_cloud.contains(&node.instance_id));

    let of_clusters: BTreeSet<&str> = nodes.iter().map(|node| node.cluster_id.as_str()).collect();
    let kubernetes_cluster_id = only_match(of_clusters.into_iter().collect());
    let Some(there) = kubernetes_cluster_id.and_then(|id| Uuid::parse_str(id).ok()) else {
        return Ok(None);
    };
    let its_nodes = read_kubernetes_nodes_of_cluster(pool, project_id, there).await?;
    let said_there = magnum_cluster_of_nodes(pool, project_id, &its_nodes).await?;
    let is_this_one = said_there.is_some_and(|said| {
        said.external_id == cluster.external_id && said.cloud_id == cluster.cloud_id
    });
    if !is_this_one {
        return Ok(None);
    }
    let cloud_name: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT NULLIF("name", '') FROM "OpenStackCloud"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(cloud_id)
    .fetch_optional(pool)
    .await?;
    let kubernetes_cluster_name = nodes
        .first()
        .map_or_else(|| there.to_string(), |node| node.cluster_name.clone());
    Ok(Some(ContainerClusterLink {
        open_stack_cloud_id: cluster.cloud_id,
        cloud_name: cloud_name.flatten(),
        region_name: cluster.region_name,
        external_id: cluster.external_id,
        name: cluster.name,
        status: cluster.status,
        kubernetes_cluster_id: there.to_string(),
        kubernetes_cluster_name,
        node_count: nodes.len(),
    }))
}

/// `OpenStackAcrossProducts.getKubernetesClusterOfMagnumCluster`: the Kubernetes cluster that
/// OneUptime's agent reports from a Magnum cluster's servers.
pub(crate) async fn kubernetes_cluster_of_magnum_cluster(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    external_id: &str,
) -> Result<Option<ContainerClusterLink>, sqlx::Error> {
    let clusters =
        read_magnum_clusters(pool, project_id, &[cloud_id], None, Some(external_id)).await?;
    match only_match(clusters) {
        Some(cluster) => link_of_magnum_cluster(pool, project_id, cloud_id, cluster).await,
        None => Ok(None),
    }
}

/// `OpenStackAcrossProducts.getMagnumClusterOfKubernetesCluster`: the same answer from the other
/// end, or none.
pub(crate) async fn magnum_cluster_of_kubernetes_cluster(
    pool: &PgPool,
    project_id: Uuid,
    kubernetes_cluster_id: Uuid,
) -> Result<Option<ContainerClusterLink>, sqlx::Error> {
    let nodes = read_kubernetes_nodes_of_cluster(pool, project_id, kubernetes_cluster_id).await?;
    let cluster = magnum_cluster_of_nodes(pool, project_id, &nodes).await?;
    let Some(cluster) = cluster else {
        return Ok(None);
    };
    let Ok(cloud_id) = Uuid::parse_str(&cluster.cloud_id) else {
        return Ok(None);
    };
    let link = link_of_magnum_cluster(pool, project_id, cloud_id, cluster).await?;
    Ok(link.filter(|link| link.kubernetes_cluster_id == kubernetes_cluster_id.to_string()))
}

/// Places for the tests of what is said about one.
#[cfg(test)]
impl Placement {
    pub(crate) fn of_an_instance(open_stack_cloud_id: Uuid, external_id: &str) -> Self {
        let known = |text: &str| Some(text.to_string());
        Self {
            part_id: Uuid::nil(),
            open_stack_cloud_id,
            cloud_name: known("prod-eu"),
            kind: "instance".to_string(),
            external_id: external_id.to_string(),
            name: known("web-1"),
            region_name: known("RegionOne"),
            availability_zone: known("az-1"),
            hypervisor_name: known("compute-01"),
            hypervisor_external_id: None,
            open_stack_project_id: known("p-1"),
            open_stack_project_name: known("ou-payments"),
            status: known("ACTIVE"),
        }
    }

    pub(crate) fn into_hypervisor(self) -> Self {
        Self {
            kind: "hypervisor".to_string(),
            open_stack_project_id: None,
            ..self
        }
    }
}
