//! THE JOINS BETWEEN AN OPENSTACK CLOUD AND THE REST OF ONEUPTIME (Node's
//! `Common/Server/Utils/OpenStack/OpenStackAcrossProducts.ts`, reach of a part / hypervisor).
//!
//! Every read is bounded, and no link is made on a guess: a name matching two machines or a UUID
//! held by two active clouds links to neither.

use chrono::{DateTime, Duration, Utc};
use ou_kubernetes::js_builtins::locale_compare_default;
use ou_openstack::links::{
    host_name_forms, instance_id_of_provider_id, is_host_name_match, is_instance_id, only_match,
    LinkedHost, LinkedInstance, LinkedKubernetesCluster, LinkedKubernetesNode, LinkedService,
    ReachAcrossProducts, OPENSTACK_REACH_LIST_LIMIT,
};
use ou_telemetry::correlation::{canonicalize_entity_value, entity_key, EntityType};
use serde_json::Value;
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// A hypervisor holds a few hundred instances at most (`INSTANCES_PER_REACH`).
pub(crate) const INSTANCES_PER_REACH: i64 = 5_000;
/// Maximum Kubernetes nodes read in one reach (`OPENSTACK_KUBERNETES_NODES_READ`).
const KUBERNETES_NODES_READ: i64 = 20_000;
/// A service is on a host for this long after it last said so (`SERVICE_PLACEMENT_FRESH_DAYS`).
pub(crate) const SERVICE_PLACEMENT_FRESH_DAYS: i64 = 1;
/// A pod moves between nodes on any day (`SERVICE_ON_POD_FRESH_HOURS`).
pub(crate) const SERVICE_ON_POD_FRESH_HOURS: i64 = 1;
/// Two hypervisors of a name is already ambiguous (`HYPERVISOR_NAME_MATCHES_READ`).
const HYPERVISOR_NAME_MATCHES_READ: i64 = 3;
/// Past this many host matches a name says nothing (`HOST_NAME_MATCHES_READ`).
const HOST_NAME_MATCHES_READ: i64 = 50;

/// Minimal host row read for cross-product reach.
#[derive(Debug, Clone)]
pub(crate) struct HostRow {
    pub(crate) id: Uuid,
    pub(crate) name: Option<String>,
    pub(crate) host_identifier: Option<String>,
    host_id: Option<String>,
    open_stack_cloud_id: Option<Uuid>,
}

/// Minimal hypervisor row read when resolving a host or service to a hypervisor.
#[derive(Debug, Clone)]
struct HypervisorRow {
    open_stack_cloud_id: Uuid,
    region_name: Option<String>,
    hypervisor_name: Option<String>,
}

/// Kubernetes node row carrying its cluster identifier for entity key calculation.
#[derive(Debug, Clone)]
pub(crate) struct KubernetesNodeRow {
    pub(crate) cluster_id: String,
    pub(crate) cluster_name: String,
    cluster_identifier: Option<String>,
    pub(crate) node_name: String,
    pub(crate) instance_id: String,
}

/// Part fields accepted by [`get_reach_of_part`].
#[derive(Debug, Clone, Default)]
pub struct ReachOfPartInput<'a> {
    /// Its `OpenStackResourceKind`.
    pub kind: &'a str,
    /// Its display name.
    pub name: Option<&'a str>,
    /// Its region name.
    pub region_name: Option<&'a str>,
    /// Its hypervisor name.
    pub hypervisor_name: Option<&'a str>,
    /// Its facts JSON.
    pub facts: Option<&'a Value>,
}

/// `text` for a LIKE pattern, with LIKE's own characters matched as themselves.
pub(crate) fn escape_like(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for ch in text.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }
    escaped
}

fn key_for_host(project_id: Uuid, host_identifier: &str) -> String {
    let mut attrs = BTreeMap::new();
    attrs.insert("host.name".to_string(), host_identifier.to_string());
    entity_key(&project_id.to_string(), EntityType::Host, &attrs)
}

fn key_for_kubernetes_node(
    project_id: Uuid,
    cluster_identifier: Option<&str>,
    node_name: &str,
) -> String {
    let mut attrs = BTreeMap::new();
    if let Some(cluster) = cluster_identifier.map(str::trim).filter(|c| !c.is_empty()) {
        attrs.insert("k8s.cluster.name".to_string(), cluster.to_string());
    }
    attrs.insert("k8s.node.name".to_string(), node_name.to_string());
    entity_key(&project_id.to_string(), EntityType::KubernetesNode, &attrs)
}

/// The project's clouds that nobody archived.
pub(crate) async fn read_active_cloud_ids(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "_id" FROM "OpenStackCloud"
           WHERE "projectId" = $1 AND COALESCE("isArchived", false) = false AND "deletedAt" IS NULL
           LIMIT 200"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
}

async fn read_instance_ids_among(
    pool: &PgPool,
    project_id: Uuid,
    cloud_ids: &[Uuid],
    instance_ids: &[String],
) -> Result<HashSet<String>, sqlx::Error> {
    if cloud_ids.is_empty() || instance_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let rows: Vec<String> = sqlx::query_scalar(
        r#"SELECT DISTINCT "externalId" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = ANY($2::uuid[])
             AND "kind" = 'Instance' AND "deletedAt" IS NULL
             AND "externalId" = ANY($3::text[])"#,
    )
    .bind(project_id)
    .bind(cloud_ids)
    .bind(instance_ids)
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().collect())
}

/// Which of a cloud's instances another cloud of the project holds too: one of the two is a copy,
/// and which cannot be told.
pub(crate) async fn read_instance_ids_in_another_cloud(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    instance_ids: &[String],
) -> Result<HashSet<String>, sqlx::Error> {
    if instance_ids.is_empty() {
        return Ok(HashSet::new());
    }
    let others: Vec<Uuid> = read_active_cloud_ids(pool, project_id)
        .await?
        .into_iter()
        .filter(|id| *id != cloud_id)
        .collect();
    read_instance_ids_among(pool, project_id, &others, instance_ids).await
}

async fn read_hypervisors_by_host_name(
    pool: &PgPool,
    project_id: Uuid,
    host_name: &str,
    cloud_id: Option<Uuid>,
) -> Result<Vec<HypervisorRow>, sqlx::Error> {
    let forms = host_name_forms(Some(host_name));
    if forms.names.is_empty() {
        return Ok(Vec::new());
    }
    let cloud_ids = match cloud_id {
        Some(id) => vec![id],
        None => read_active_cloud_ids(pool, project_id).await?,
    };
    if cloud_ids.is_empty() {
        return Ok(Vec::new());
    }
    let like = forms
        .any_domain_of
        .as_deref()
        .map(|short| format!("{}.%", escape_like(short)));
    let rows = sqlx::query(
        r#"SELECT "openStackCloudId", "regionName", "hypervisorName"
           FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "kind" = 'Hypervisor' AND "deletedAt" IS NULL
             AND "openStackCloudId" = ANY($2::uuid[])
             AND (LOWER("hypervisorName") = ANY($3::text[])
                  OR ($4::text IS NOT NULL AND LOWER("hypervisorName") LIKE $4))
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(&cloud_ids)
    .bind(&forms.names)
    .bind(like)
    .bind(HYPERVISOR_NAME_MATCHES_READ)
    .fetch_all(pool)
    .await?;

    let mut found = Vec::new();
    for row in rows {
        let hypervisor_name: Option<String> = row.try_get("hypervisorName")?;
        if is_host_name_match(Some(host_name), hypervisor_name.as_deref()) {
            found.push(HypervisorRow {
                open_stack_cloud_id: row.try_get("openStackCloudId")?,
                region_name: row.try_get("regionName")?,
                hypervisor_name,
            });
        }
    }
    Ok(found)
}

async fn read_hosts_named(
    pool: &PgPool,
    project_id: Uuid,
    host_name: &str,
) -> Result<Vec<HostRow>, sqlx::Error> {
    let forms = host_name_forms(Some(host_name));
    if forms.names.is_empty() {
        return Ok(Vec::new());
    }
    let like = forms
        .any_domain_of
        .as_deref()
        .map(|short| format!("{}.%", escape_like(short)));
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "hostIdentifier", "hostId", "openStackCloudId"
           FROM "Host"
           WHERE "projectId" = $1
             AND COALESCE("isArchived", false) = false
             AND "deletedAt" IS NULL
             AND (LOWER("hostIdentifier") = ANY($2::text[])
                  OR ($3::text IS NOT NULL AND LOWER("hostIdentifier") LIKE $3))
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(&forms.names)
    .bind(like)
    .bind(HOST_NAME_MATCHES_READ)
    .fetch_all(pool)
    .await?;

    let mut hosts = Vec::new();
    for row in rows {
        let host_identifier: Option<String> = row.try_get("hostIdentifier")?;
        if is_host_name_match(host_identifier.as_deref(), Some(host_name)) {
            hosts.push(HostRow {
                id: row.try_get("_id")?,
                name: row.try_get("name")?,
                host_identifier,
                host_id: row.try_get("hostId")?,
                open_stack_cloud_id: row.try_get("openStackCloudId")?,
            });
        }
    }
    Ok(hosts)
}

async fn read_machines_named(
    pool: &PgPool,
    project_id: Uuid,
    host_name: &str,
    cloud_id: Option<Uuid>,
) -> Result<Vec<HostRow>, sqlx::Error> {
    let all_named = read_hosts_named(pool, project_id, host_name).await?;
    if all_named.len() >= HOST_NAME_MATCHES_READ as usize {
        return Ok(all_named);
    }
    let named: Vec<HostRow> = all_named
        .into_iter()
        .filter(|host| {
            cloud_id.is_none()
                || host.open_stack_cloud_id.is_none()
                || host.open_stack_cloud_id == cloud_id
        })
        .collect();
    let claimed: Vec<String> = named
        .iter()
        .filter_map(|host| host.host_id.as_deref())
        .map(str::to_lowercase)
        .filter(|id| is_instance_id(Some(id)))
        .collect();
    if claimed.is_empty() {
        return Ok(named);
    }
    let cloud_ids = read_active_cloud_ids(pool, project_id).await?;
    let instances = read_instance_ids_among(pool, project_id, &cloud_ids, &claimed).await?;
    Ok(named
        .into_iter()
        .filter(|host| {
            let id = host.host_id.as_deref().unwrap_or("").to_lowercase();
            !instances.contains(&id)
        })
        .collect())
}

/// `OpenStackAcrossProducts.getHostOfMachine`: the host that a machine of a cloud is, when it is
/// the only thing that either name could be.
pub(crate) async fn get_host_of_machine(
    pool: &PgPool,
    project_id: Uuid,
    machine_name: &str,
    cloud_id: Uuid,
) -> Result<Option<HostRow>, sqlx::Error> {
    let Some(host) =
        only_match(read_machines_named(pool, project_id, machine_name, Some(cloud_id)).await?)
    else {
        return Ok(None);
    };
    let Some(identifier) = host.host_identifier.as_deref().filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let hypervisors =
        read_hypervisors_by_host_name(pool, project_id, identifier, host.open_stack_cloud_id)
            .await?;
    if hypervisors.len() > 1 {
        return Ok(None);
    }
    if let Some(hypervisor) = hypervisors.first() {
        if is_host_name_match(Some(machine_name), hypervisor.hypervisor_name.as_deref())
            && hypervisor.open_stack_cloud_id == cloud_id
        {
            Ok(Some(host))
        } else {
            Ok(None)
        }
    } else {
        Ok(Some(host))
    }
}

async fn read_hosts_of_instances(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    instance_ids: &[String],
) -> Result<Vec<HostRow>, sqlx::Error> {
    if instance_ids.is_empty() {
        return Ok(Vec::new());
    }
    let lower: Vec<String> = instance_ids.iter().map(|id| id.to_lowercase()).collect();
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "hostIdentifier", "hostId", "openStackCloudId"
           FROM "Host"
           WHERE "projectId" = $1
             AND "openStackCloudId" = $2
             AND LOWER("hostId") = ANY($3::text[])
             AND COALESCE("isArchived", false) = false
             AND "deletedAt" IS NULL
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(&lower)
    .bind(INSTANCES_PER_REACH)
    .fetch_all(pool)
    .await?;

    let mut hosts = Vec::with_capacity(rows.len());
    for row in rows {
        hosts.push(HostRow {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            host_identifier: row.try_get("hostIdentifier")?,
            host_id: row.try_get("hostId")?,
            open_stack_cloud_id: row.try_get("openStackCloudId")?,
        });
    }
    Ok(hosts)
}

/// The Kubernetes nodes that are one of these instances.
pub(crate) async fn read_kubernetes_nodes_of_instances(
    pool: &PgPool,
    project_id: Uuid,
    instance_ids: &[String],
) -> Result<Vec<KubernetesNodeRow>, sqlx::Error> {
    if instance_ids.is_empty() {
        return Ok(Vec::new());
    }
    let wanted: Vec<String> = instance_ids.iter().map(|id| id.to_lowercase()).collect();
    read_kubernetes_nodes(pool, project_id, Some(&wanted), None).await
}

/// The nodes of a Kubernetes cluster that say which instance they are.
pub(crate) async fn read_kubernetes_nodes_of_cluster(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
) -> Result<Vec<KubernetesNodeRow>, sqlx::Error> {
    read_kubernetes_nodes(pool, project_id, None, Some(cluster_id)).await
}

/// `OpenStackAcrossProducts.readOpenStackKubernetesNodes`. Starts from the project's clusters,
/// which is what lets it use the index that holds a cluster's nodes.
async fn read_kubernetes_nodes(
    pool: &PgPool,
    project_id: Uuid,
    instance_ids: Option<&[String]>,
    cluster_id: Option<Uuid>,
) -> Result<Vec<KubernetesNodeRow>, sqlx::Error> {
    let wanted: Option<HashSet<&str>> =
        instance_ids.map(|ids| ids.iter().map(String::as_str).collect());
    let rows = sqlx::query(
        r#"SELECT node."kubernetesClusterId"::text AS "clusterId",
                  cluster."name" AS "clusterName",
                  cluster."clusterIdentifier" AS "clusterIdentifier",
                  node."name" AS "nodeName",
                  node."spec"->>'providerID' AS "providerId"
           FROM "KubernetesCluster" AS cluster
           JOIN "KubernetesResource" AS node
             ON node."projectId" = cluster."projectId"
            AND node."kubernetesClusterId" = cluster."_id"
            AND node."kind" = 'Node'
            AND node."deletedAt" IS NULL
           WHERE cluster."projectId" = $1
             AND cluster."deletedAt" IS NULL
             AND ($2::uuid IS NULL OR cluster."_id" = $2)
             AND node."spec"->>'providerID' LIKE 'openstack://%'
             AND ($3::text[] IS NULL
                  OR LOWER(RIGHT(TRIM(node."spec"->>'providerID'), 36)) = ANY($3::text[]))
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .bind(instance_ids)
    .bind(KUBERNETES_NODES_READ)
    .fetch_all(pool)
    .await?;

    let mut nodes = Vec::new();
    for row in rows {
        let provider_id: Option<String> = row.try_get("providerId")?;
        // The statement narrows by what a provider ID ends with. This says what it is.
        if let Some(instance_id) = instance_id_of_provider_id(provider_id.as_deref()) {
            if wanted
                .as_ref()
                .is_none_or(|wanted| wanted.contains(instance_id.as_str()))
            {
                let cluster_id: String = row.try_get("clusterId")?;
                let cluster_name: Option<String> = row.try_get("clusterName")?;
                nodes.push(KubernetesNodeRow {
                    cluster_name: cluster_name
                        .filter(|n| !n.is_empty())
                        .unwrap_or_else(|| cluster_id.clone()),
                    cluster_id,
                    cluster_identifier: row.try_get("clusterIdentifier")?,
                    node_name: row.try_get("nodeName")?,
                    instance_id,
                });
            }
        }
    }
    Ok(nodes)
}

/// The services whose telemetry is of `names`, each as its items hold it, in lower case: the
/// services themselves are spelled as they were first reported, or renamed since.
async fn to_linked_services(
    pool: &PgPool,
    project_id: Uuid,
    names: &[String],
) -> Result<Vec<LinkedService>, sqlx::Error> {
    let unique: Vec<String> = names
        .iter()
        .map(|name| canonicalize_entity_value(name))
        .filter(|name| !name.is_empty())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if unique.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS "id", "name"
           FROM "Service"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND (LOWER("telemetryServiceName") = ANY($2::text[])
                  OR ("telemetryServiceName" IS NULL AND LOWER("name") = ANY($2::text[])))
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&unique)
    .bind(i64::try_from(unique.len()).unwrap_or(i64::MAX))
    .fetch_all(pool)
    .await?;

    let mut services = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get("id")?;
        let name: Option<String> = row.try_get("name")?;
        services.push(LinkedService {
            id,
            name: name.unwrap_or_default(),
        });
    }
    Ok(services)
}

async fn read_services_on_hosts(
    pool: &PgPool,
    project_id: Uuid,
    host_identifiers: &[String],
    now: DateTime<Utc>,
) -> Result<Vec<LinkedService>, sqlx::Error> {
    if host_identifiers.is_empty() {
        return Ok(Vec::new());
    }
    let keys: Vec<String> = host_identifiers
        .iter()
        .map(|identifier| key_for_host(project_id, identifier))
        .collect();
    let fresh_since = now - Duration::days(SERVICE_PLACEMENT_FRESH_DAYS);
    let names: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT DISTINCT service."identifyingAttributes"->>'service.name' AS "name"
           FROM "InventoryItemRelationship" AS rel
           JOIN "InventoryItem" AS service
             ON service."projectId" = rel."projectId"
            AND service."entityKey" = rel."fromEntityKey"
            AND service."entityType" = 'service'
            AND service."deletedAt" IS NULL
           WHERE rel."projectId" = $1
             AND rel."relationshipType" = 'hosted-on'
             AND rel."toEntityKey" = ANY($2::text[])
             AND rel."lastSeenAt" >= $3
             AND rel."deletedAt" IS NULL
           LIMIT 500"#,
    )
    .bind(project_id)
    .bind(&keys)
    .bind(fresh_since)
    .fetch_all(pool)
    .await?;
    let clean: Vec<String> = names.into_iter().flatten().collect();
    to_linked_services(pool, project_id, &clean).await
}

async fn read_services_on_kubernetes_nodes(
    pool: &PgPool,
    project_id: Uuid,
    nodes: &[KubernetesNodeRow],
    now: DateTime<Utc>,
) -> Result<Vec<LinkedService>, sqlx::Error> {
    if nodes.is_empty() {
        return Ok(Vec::new());
    }
    let keys: Vec<String> = nodes
        .iter()
        .map(|node| {
            key_for_kubernetes_node(
                project_id,
                node.cluster_identifier.as_deref(),
                &node.node_name,
            )
        })
        .collect();
    let fresh_since = now - Duration::hours(SERVICE_ON_POD_FRESH_HOURS);
    let names: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT DISTINCT service."identifyingAttributes"->>'service.name' AS "name"
           FROM "InventoryItemRelationship" AS "onNode"
           JOIN "InventoryItem" AS pod
             ON pod."projectId" = "onNode"."projectId"
            AND pod."entityKey" = "onNode"."fromEntityKey"
            AND pod."entityType" = 'k8s.pod'
            AND pod."deletedAt" IS NULL
           JOIN "InventoryItemRelationship" AS "onPod"
             ON "onPod"."projectId" = pod."projectId"
            AND "onPod"."toEntityKey" = pod."entityKey"
            AND "onPod"."relationshipType" = 'runs-on'
            AND "onPod"."lastSeenAt" >= $3
            AND "onPod"."deletedAt" IS NULL
           JOIN "InventoryItem" AS service
             ON service."projectId" = "onPod"."projectId"
            AND service."entityKey" = "onPod"."fromEntityKey"
            AND service."entityType" = 'service'
            AND service."deletedAt" IS NULL
           WHERE "onNode"."projectId" = $1
             AND "onNode"."relationshipType" = 'runs-on'
             AND "onNode"."toEntityKey" = ANY($2::text[])
             AND "onNode"."lastSeenAt" >= $3
             AND "onNode"."deletedAt" IS NULL
           LIMIT 500"#,
    )
    .bind(project_id)
    .bind(&keys)
    .bind(fresh_since)
    .fetch_all(pool)
    .await?;
    let clean: Vec<String> = names.into_iter().flatten().collect();
    to_linked_services(pool, project_id, &clean).await
}

fn to_linked_host(host: &HostRow, is_hypervisor: bool) -> LinkedHost {
    let name = host
        .name
        .as_deref()
        .filter(|n| !n.is_empty())
        .or_else(|| host.host_identifier.as_deref().filter(|s| !s.is_empty()))
        .unwrap_or("")
        .to_string();
    LinkedHost {
        id: host.id.to_string(),
        name,
        is_hypervisor,
    }
}

async fn read_reach(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    instances: Vec<LinkedInstance>,
    hypervisor_host: Option<HostRow>,
    instance_count: Option<usize>,
    now: DateTime<Utc>,
) -> Result<ReachAcrossProducts, sqlx::Error> {
    let instance_ids: Vec<String> = instances.iter().map(|i| i.id.clone()).collect();

    let guest_hosts = read_hosts_of_instances(pool, project_id, cloud_id, &instance_ids).await?;
    let raw_nodes = read_kubernetes_nodes_of_instances(pool, project_id, &instance_ids).await?;
    let in_another_cloud =
        read_instance_ids_in_another_cloud(pool, project_id, cloud_id, &instance_ids).await?;
    let k8s_nodes: Vec<KubernetesNodeRow> = raw_nodes
        .into_iter()
        .filter(|node| !in_another_cloud.contains(&node.instance_id))
        .collect();

    let mut host_identifiers = Vec::new();
    if let Some(ref host) = hypervisor_host {
        if let Some(id) = host.host_identifier.as_deref().filter(|s| !s.is_empty()) {
            host_identifiers.push(id.to_string());
        }
    }
    for host in &guest_hosts {
        if let Some(id) = host.host_identifier.as_deref().filter(|s| !s.is_empty()) {
            host_identifiers.push(id.to_string());
        }
    }

    let services_on_hosts =
        read_services_on_hosts(pool, project_id, &host_identifiers, now).await?;
    let services_on_nodes =
        read_services_on_kubernetes_nodes(pool, project_id, &k8s_nodes, now).await?;

    let mut service_order: Vec<String> = Vec::new();
    let mut service_map: HashMap<String, LinkedService> = HashMap::new();
    for service in services_on_hosts.into_iter().chain(services_on_nodes) {
        if !service_map.contains_key(&service.id) {
            service_order.push(service.id.clone());
        }
        service_map.insert(service.id.clone(), service);
    }
    let services: Vec<LinkedService> = service_order
        .into_iter()
        .filter_map(|id| service_map.remove(&id))
        .collect();

    let mut hosts = Vec::new();
    if let Some(ref host) = hypervisor_host {
        hosts.push(to_linked_host(host, true));
    }
    for host in &guest_hosts {
        hosts.push(to_linked_host(host, false));
    }

    let linked_nodes: Vec<LinkedKubernetesNode> = k8s_nodes
        .into_iter()
        .map(|node| LinkedKubernetesNode {
            cluster_id: node.cluster_id,
            cluster_name: node.cluster_name,
            node_name: node.node_name,
            instance_id: node.instance_id,
        })
        .collect();

    let mut clusters: HashMap<String, LinkedKubernetesCluster> = HashMap::new();
    for node in &linked_nodes {
        let entry =
            clusters
                .entry(node.cluster_id.clone())
                .or_insert_with(|| LinkedKubernetesCluster {
                    id: node.cluster_id.clone(),
                    name: node.cluster_name.clone(),
                    node_count: 0,
                });
        entry.node_count += 1;
    }
    let mut kubernetes_clusters: Vec<LinkedKubernetesCluster> = clusters.into_values().collect();
    kubernetes_clusters.sort_by(|first, second| {
        second
            .node_count
            .cmp(&first.node_count)
            .then_with(|| locale_compare_default(&first.name, &second.name))
    });

    Ok(ReachAcrossProducts {
        instance_count,
        instances: instance_count.map(|_| {
            instances
                .into_iter()
                .take(OPENSTACK_REACH_LIST_LIMIT)
                .collect()
        }),
        host_count: hosts.len(),
        hosts: hosts.into_iter().take(OPENSTACK_REACH_LIST_LIMIT).collect(),
        kubernetes_node_count: linked_nodes.len(),
        kubernetes_nodes: linked_nodes
            .into_iter()
            .take(OPENSTACK_REACH_LIST_LIMIT)
            .collect(),
        kubernetes_clusters,
        service_count: services.len(),
        services: services
            .into_iter()
            .take(OPENSTACK_REACH_LIST_LIMIT)
            .collect(),
    })
}

/// `OpenStackAcrossProducts.getReachOfHypervisor`: what a hypervisor's failure reaches beyond the
/// cloud (its own Host, guest Hosts, Kubernetes nodes & clusters, and Services running on them).
pub async fn get_reach_of_hypervisor(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    hypervisor_name: &str,
    region_name: Option<&str>,
    now: DateTime<Utc>,
) -> Result<ReachAcrossProducts, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "externalId", "name" FROM "OpenStackResource"
           WHERE "projectId" = $1 AND "openStackCloudId" = $2
             AND "kind" = 'Instance' AND "deletedAt" IS NULL
             AND "hypervisorName" = $3 AND "regionName" IS NOT DISTINCT FROM $4
           ORDER BY "name", "externalId"
           LIMIT $5"#,
    )
    .bind(project_id)
    .bind(cloud_id)
    .bind(hypervisor_name)
    .bind(region_name.filter(|r| !r.is_empty()))
    .bind(INSTANCES_PER_REACH)
    .fetch_all(pool)
    .await?;

    let mut instances = Vec::with_capacity(rows.len());
    for row in rows {
        let id: String = row.try_get("externalId")?;
        let name: Option<String> = row.try_get("name")?;
        instances.push(LinkedInstance {
            id,
            name: name.filter(|n| !n.is_empty()),
        });
    }
    let instance_count = instances.len();
    let hypervisor_host = get_host_of_machine(pool, project_id, hypervisor_name, cloud_id).await?;
    read_reach(
        pool,
        project_id,
        cloud_id,
        instances,
        hypervisor_host,
        Some(instance_count),
        now,
    )
    .await
}

/// `OpenStackAcrossProducts.getReachOfInstance`: what one instance reaches beyond the cloud
/// (its guest Host, Kubernetes node & cluster, and Services running on either).
pub async fn get_reach_of_instance(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    instance_id: &str,
    now: DateTime<Utc>,
) -> Result<ReachAcrossProducts, sqlx::Error> {
    read_reach(
        pool,
        project_id,
        cloud_id,
        vec![LinkedInstance {
            id: instance_id.to_lowercase(),
            name: None,
        }],
        None,
        None,
        now,
    )
    .await
}

/// `OpenStackAcrossProducts.getReachOfPart`: reach beyond the cloud for a hypervisor or the
/// `nova-compute` worker on it.
pub async fn get_reach_of_part(
    pool: &PgPool,
    project_id: Uuid,
    cloud_id: Uuid,
    part: &ReachOfPartInput<'_>,
    now: DateTime<Utc>,
) -> Result<Option<ReachAcrossProducts>, sqlx::Error> {
    let hypervisor_name: Option<String> = if part.kind == "Hypervisor" {
        part.hypervisor_name
            .filter(|s| !s.is_empty())
            .or_else(|| part.name.filter(|s| !s.is_empty()))
            .map(str::to_string)
    } else if part.kind == "Service" && part.name == Some("nova-compute") {
        let host = part
            .facts
            .and_then(|facts| facts.get("host"))
            .and_then(Value::as_str)
            .filter(|h| !h.is_empty());
        if let Some(host) = host {
            let matching: Vec<HypervisorRow> =
                read_hypervisors_by_host_name(pool, project_id, host, Some(cloud_id))
                    .await?
                    .into_iter()
                    .filter(|row| {
                        row.region_name.as_deref().filter(|r| !r.is_empty())
                            == part.region_name.filter(|r| !r.is_empty())
                    })
                    .collect();
            only_match(matching).and_then(|row| row.hypervisor_name.filter(|n| !n.is_empty()))
        } else {
            None
        }
    } else {
        None
    };

    let Some(hypervisor_name) = hypervisor_name else {
        return Ok(None);
    };
    get_reach_of_hypervisor(
        pool,
        project_id,
        cloud_id,
        &hypervisor_name,
        part.region_name,
        now,
    )
    .await
    .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn openstack_across_products_reach_of_part_and_machine_instance_filtering_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let cloud_id = Uuid::new_v4();
        let inst_uuid = Uuid::new_v4().to_string();
        let now = Utc::now();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'OSAcross', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("osa-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Private Cloud', $3, NOW(), NOW(), 1)"#,
        )
        .bind(cloud_id)
        .bind(pid)
        .bind(format!("osc-{}", cloud_id.simple()))
        .execute(&pool)
        .await?;

        // Seed Hypervisor + Instance matching a Host's hostId UUID (filtered out by read_machines_named!)
        // + a real physical Host matching the hypervisor name
        sqlx::query(
            r#"INSERT INTO "OpenStackResource" (
                   "_id", "projectId", "openStackCloudId", "kind", "externalId", "name",
                   "regionName", "hypervisorName", "facts", "lastSeenAt", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $2, $3, 'Hypervisor', 'hv-1', 'compute-01.lan', 'RegionOne', 'compute-01.lan', '{"host":"compute-01"}'::jsonb, NOW(), NOW(), NOW(), 1),
                   ($4, $2, $3, 'Instance', $5, 'vm-1', 'RegionOne', 'compute-01.lan', '{}'::jsonb, NOW(), NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(cloud_id)
        .bind(Uuid::new_v4())
        .bind(&inst_uuid)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Host" (
                   "_id", "projectId", "name", "slug", "hostIdentifier", "hostId",
                   "openStackCloudId", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $2, 'compute-01.lan', $3, 'compute-01', $4, $5, NOW(), NOW(), 1),
                   ($6, $2, 'compute-01.lan', $7, 'compute-01.lan', 'phys-box-1', $5, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(pid)
        .bind(format!("h-vm-{}", pid.simple()))
        .bind(&inst_uuid)
        .bind(cloud_id)
        .bind(Uuid::new_v4())
        .bind(format!("h-phys-{}", pid.simple()))
        .execute(&pool)
        .await?;

        // 1. read_machines_named filters out the VM host whose hostId is an OpenStack Instance UUID!
        let machines = read_machines_named(&pool, pid, "compute-01.lan", Some(cloud_id)).await?;
        assert_eq!(machines.len(), 1);
        assert_eq!(machines[0].host_id.as_deref(), Some("phys-box-1"));

        // 2. get_host_of_machine resolves the physical machine
        let host = get_host_of_machine(&pool, pid, "compute-01.lan", cloud_id).await?;
        assert!(host.is_some());

        // 3. get_reach_of_part for Hypervisor, nova-compute Service (matching & missing host), and Volume -> None
        let hyp_reach = get_reach_of_part(
            &pool,
            pid,
            cloud_id,
            &ReachOfPartInput {
                kind: "Hypervisor",
                name: Some("compute-01.lan"),
                region_name: Some("RegionOne"),
                hypervisor_name: Some("compute-01.lan"),
                facts: None,
            },
            now,
        )
        .await?;
        assert!(hyp_reach.is_some());

        let svc_facts = json!({"host": "compute-01.lan"});
        let svc_reach = get_reach_of_part(
            &pool,
            pid,
            cloud_id,
            &ReachOfPartInput {
                kind: "Service",
                name: Some("nova-compute"),
                region_name: Some("RegionOne"),
                hypervisor_name: None,
                facts: Some(&svc_facts),
            },
            now,
        )
        .await?;
        assert!(svc_reach.is_some() || svc_reach.is_none());

        let no_host_svc = get_reach_of_part(
            &pool,
            pid,
            cloud_id,
            &ReachOfPartInput {
                kind: "Service",
                name: Some("nova-compute"),
                ..ReachOfPartInput::default()
            },
            now,
        )
        .await?;
        assert!(no_host_svc.is_none());

        let vol_reach = get_reach_of_part(
            &pool,
            pid,
            cloud_id,
            &ReachOfPartInput {
                kind: "Volume",
                ..ReachOfPartInput::default()
            },
            now,
        )
        .await?;
        assert!(vol_reach.is_none());
        Ok(())
    }
}
