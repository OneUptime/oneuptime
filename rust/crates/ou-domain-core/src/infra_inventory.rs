//! The inventories of clusters, vCenters, pools and fleets, as their pages read
//! them (#14440): the `getInventorySummary` of Node's `KubernetesResourceAPI`,
//! `DockerSwarmResourceAPI`, `ProxmoxResourceAPI`, `VMwareResourceAPI`,
//! `CephResourceAPI`, `XcpNgResourceAPI` and `IoTDeviceAPI`, the latest
//! readings of a Kubernetes cluster's pods, removing a Proxmox node that has
//! stopped reporting, and trying a host's collection again.
//!
//! Each route reads the record it names as the caller asks for it - in the
//! project the request names, and one the caller may read, labels and owners
//! narrowing it (Node's `findOneById` with the caller's props) - answers
//! Node's "not found" when it is not one of those, and then counts that
//! record's inventory table in Postgres as Node's services count it. A
//! cluster's findings and an object's page are worked out in
//! `kubernetes_views`, and its compliance in `ou_workers::kubernetes_compliance`.

use crate::cloud_shared::js_number_or_zero as js_number;
use crate::network_inventory::auth_project_request;
use crate::shown_image_access::{build_pg_service, enrich_props_for_project, extract_row_uuid};
use crate::state::CoreDomainState;
use crate::{parse_json_object, DomainError};
use axum::body::Bytes;
use axum::http::HeaderMap;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::server_products::{
    parse_server_products_starting_value, product_off_message, server_products_off, OffProduct,
    ProductKey, ServerProducts,
};
use ou_db_pg::{DatabaseRequestType, DbError, InteractionProps, PgRow, PgService, UpdateBy};
use ou_kubernetes::compliance::cluster_compliance::KubernetesComplianceCluster;
use ou_telemetry::inventory::counts::{count_again, PROXMOX_CLUSTER_COUNTS};
use ou_telemetry::inventory::docker_swarm::LISTED_RESOURCES;
use ou_telemetry::inventory::storage_array::platforms::{hardware_kinds, unhealthy_statuses};
use ou_workers::kubernetes_compliance;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// The records an inventory belongs to
// ============================================================================

/// A record whose inventory a route reads: its table, and Node's words for an
/// id that is not one and for a record the caller cannot see.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InventoryOwner {
    /// Its table.
    pub table: &'static str,
    /// Node's refusal of an id in the address that is not an id.
    pub invalid_id: &'static str,
    /// Node's answer for a record that is not in the project, or that the
    /// caller may not read (one answer, so it is no way to probe for ids).
    pub not_found: &'static str,
}

/// A Kubernetes cluster (`KubernetesResourceAPI.resolveClusterForRequest`).
pub const KUBERNETES_CLUSTER: InventoryOwner = InventoryOwner {
    table: "KubernetesCluster",
    invalid_id: "Invalid Cluster ID",
    not_found: "Kubernetes Cluster not found",
};

/// A Docker Swarm cluster (`DockerSwarmResourceAPI`).
pub const DOCKER_SWARM_CLUSTER: InventoryOwner = InventoryOwner {
    table: "DockerSwarmCluster",
    invalid_id: "Invalid Cluster ID",
    not_found: "Docker Swarm Cluster not found",
};

/// A Proxmox VE cluster (`ProxmoxResourceAPI`).
pub const PROXMOX_CLUSTER: InventoryOwner = InventoryOwner {
    table: "ProxmoxCluster",
    invalid_id: "Invalid Cluster ID",
    not_found: "Proxmox Cluster not found",
};

/// A vCenter (`VMwareResourceAPI`).
pub const VMWARE_VCENTER: InventoryOwner = InventoryOwner {
    table: "VMwareVCenter",
    invalid_id: "Invalid vCenter ID",
    not_found: "vCenter not found",
};

/// A Ceph cluster (`CephResourceAPI`).
pub const CEPH_CLUSTER: InventoryOwner = InventoryOwner {
    table: "CephCluster",
    invalid_id: "Invalid Cluster ID",
    not_found: "Ceph Cluster not found",
};

/// An XCP-ng pool (`XcpNgResourceAPI`).
pub const XCP_NG_POOL: InventoryOwner = InventoryOwner {
    table: "XcpNgPool",
    invalid_id:
        "The XCP-ng pool ID in the address is not a valid ID. Copy it from the pool's page.",
    not_found:
        "No XCP-ng pool with this ID is in this project. Check the ID, and that you can see the pool.",
};

/// An IoT fleet (`IoTDeviceAPI`).
pub const IOT_FLEET: InventoryOwner = InventoryOwner {
    table: "IoTFleet",
    invalid_id: "Invalid Fleet ID",
    not_found: "IoT Fleet not found",
};

/// A storage array (`StorageArrayResourceAPI`).
pub const STORAGE_ARRAY: InventoryOwner = InventoryOwner {
    table: "StorageArray",
    invalid_id: "Invalid Storage Array ID",
    not_found: "Storage Array not found",
};

/// The platforms whose inventory summary is a count per kind of one table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InventoryPlatform {
    /// `POST /docker-swarm-resource/inventory-summary/:clusterId`.
    DockerSwarm,
    /// `POST /proxmox-resource/inventory-summary/:clusterId`.
    Proxmox,
    /// `POST /vmware-resource/inventory-summary/:vcenterId`.
    VMware,
    /// `POST /ceph-resource/inventory-summary/:clusterId`.
    Ceph,
    /// `POST /xcp-ng-resource/inventory-summary/:poolId`.
    XcpNg,
    /// `POST /iot-device/inventory-summary/:fleetId`.
    IoT,
    /// `POST /storage-array-resource/inventory-summary/:storageArrayId`.
    StorageArray,
}

impl InventoryPlatform {
    /// The record the platform's inventory belongs to.
    pub const fn owner(self) -> InventoryOwner {
        match self {
            Self::DockerSwarm => DOCKER_SWARM_CLUSTER,
            Self::Proxmox => PROXMOX_CLUSTER,
            Self::VMware => VMWARE_VCENTER,
            Self::Ceph => CEPH_CLUSTER,
            Self::XcpNg => XCP_NG_POOL,
            Self::IoT => IOT_FLEET,
            Self::StorageArray => STORAGE_ARRAY,
        }
    }
}

/// A record the caller may read, and where its inventory is.
#[derive(Debug, Clone)]
struct Inventory {
    pool: PgPool,
    project_id: Uuid,
    owner_id: Uuid,
}

/// The id in the address, or Node's refusal of it.
fn parse_owner_id(owner: &InventoryOwner, raw: &str) -> Result<Uuid, DomainError> {
    Uuid::parse_str(raw.trim()).map_err(|_| DomainError::BadData(owner.invalid_id.to_string()))
}

/// A `PgService` reading as this server is set up to read.
pub(crate) fn pg_service(state: &CoreDomainState, pool: &PgPool) -> PgService {
    build_pg_service(
        pool,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
        state.config.billing_enabled,
    )
}

/// The record `owner_id` of `owner`'s table, read as the caller reads it
/// (Node's `findOneById({ id, select: { _id, projectId }, props })`): in the
/// project the request names and one they may read, labels and owners
/// narrowing it. A caller who may read none of them is refused as Node
/// refuses them; a record that is not one they may read is "not found". A
/// store with no Postgres holds no inventory, nor a record of one.
async fn find_owner_as_caller(
    state: &CoreDomainState,
    owner: &InventoryOwner,
    owner_id: Uuid,
    project_id: &str,
    props: &InteractionProps,
) -> Result<Inventory, DomainError> {
    let not_found = || DomainError::NotFound(owner.not_found.to_string());
    let Some(pool) = state.store.pg_pool() else {
        return Err(not_found());
    };
    let table = find_table(owner.table)
        .ok_or_else(|| DomainError::Internal(format!("No table {} is known.", owner.table)))?;
    let enriched = enrich_props_for_project(pool, props, project_id).await?;
    let service = pg_service(state, pool);

    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(owner_id.to_string()));
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("projectId".to_string(), Value::Bool(true));

    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, &enriched, false)
        .await?;
    let record_project = found
        .rows
        .first()
        .and_then(|row| extract_row_uuid(row.get("projectId")))
        .and_then(|id| Uuid::parse_str(&id).ok())
        .ok_or_else(not_found)?;
    Ok(Inventory {
        pool: pool.clone(),
        project_id: record_project,
        owner_id,
    })
}

/// Refuses what a product that is switched off would do (Node's
/// `ServerProductRoutes.refuseWhileOff` and `assertProductIsOn`): 403 in
/// Node's words.
pub(crate) async fn assert_product_is_on(
    state: &CoreDomainState,
    pool: &PgPool,
    product: ProductKey,
) -> Result<(), DomainError> {
    let products = ServerProducts::new(
        Arc::new(pg_service(state, pool)),
        &state.server_products_env,
        state.disable_telemetry_ingestion,
    );
    Ok(products.assert_product_is_on(product).await?)
}

/// Refuses what a product that is switched off would do (Node's
/// `ServerProductRoutes.refuseWhileOff` and `assertProductIsOn`): 403 in
/// Node's words, reading `GlobalConfig.serverProducts` from PostgreSQL when a
/// pool is attached or from `state.store` when running without a pool.
pub(crate) async fn assert_server_product_is_on(
    state: &CoreDomainState,
    product: ProductKey,
) -> Result<(), DomainError> {
    if let Some(pool) = state.store.pg_pool() {
        return assert_product_is_on(state, pool, product).await;
    }
    let saved = state
        .store
        .get_global_config()
        .await
        .ok()
        .and_then(|cfg| cfg.saved_server_products());
    let starting = parse_server_products_starting_value(&state.server_products_env);
    let off = server_products_off(
        saved.as_ref(),
        &starting.off,
        state.disable_telemetry_ingestion,
    );
    if let Some(&reason) = off.get(&product) {
        return Err(DomainError::Forbidden(product_off_message(OffProduct {
            product,
            reason,
        })));
    }
    Ok(())
}

/// A failed read of an inventory table, as the server's fault.
fn read_failed(what: &'static str) -> impl FnOnce(sqlx::Error) -> DomainError {
    move |err| DomainError::Internal(format!("Failed reading {what}: {err}"))
}

/// A count read from Postgres, as Node's `parseInt(row.count, 10) || 0`.
fn count_of(counts: &BTreeMap<String, i64>, kind: &str) -> i64 {
    counts.get(kind).copied().unwrap_or(0)
}

/// `counts` as the JSON object Node answers (`countsByKind`).
fn counts_json(counts: &BTreeMap<String, i64>) -> Value {
    Value::Object(
        counts
            .iter()
            .map(|(kind, count)| (kind.clone(), Value::from(*count)))
            .collect(),
    )
}

// ============================================================================
// Docker Swarm, Proxmox, VMware, Ceph, XCP-ng, IoT and storage arrays
// ============================================================================

/// `POST /<platform>/inventory-summary/:id`: the record's inventory counted
/// as Node's `getInventorySummary` counts it, with the keys the platform's
/// pages read.
pub(crate) async fn inventory_summary(
    state: &CoreDomainState,
    platform: InventoryPlatform,
    raw_id: &str,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
) -> Result<Value, DomainError> {
    let owner = platform.owner();
    let owner_id = parse_owner_id(&owner, raw_id)?;
    let (project_id, props, _) = auth_project_request(state, headers, qp, body, false).await?;
    let inventory = find_owner_as_caller(state, &owner, owner_id, &project_id, &props).await?;
    match platform {
        InventoryPlatform::DockerSwarm => docker_swarm_summary(&inventory).await,
        InventoryPlatform::Proxmox => proxmox_summary(&inventory).await,
        InventoryPlatform::VMware => vmware_summary(&inventory).await,
        InventoryPlatform::Ceph => ceph_summary(&inventory).await,
        InventoryPlatform::XcpNg => xcp_ng_summary(&inventory).await,
        InventoryPlatform::IoT => iot_summary(&inventory).await,
        InventoryPlatform::StorageArray => storage_array_summary(&inventory).await,
    }
}

/// The rows `listed` of an inventory that name the record in `owner_column`, counted per
/// kind, with a second count of those of each kind that are as `matching` says.
async fn counts_per_kind(
    inventory: &Inventory,
    listed: &str,
    owner_column: &str,
    matching: &str,
    what: &'static str,
) -> Result<Vec<(String, i64, i64)>, DomainError> {
    let sql = format!(
        r#"SELECT "kind",
               COUNT(*)::bigint AS "count",
               COUNT(*) FILTER (WHERE {matching})::bigint AS "matching"
        FROM {listed} AS listed
        WHERE "projectId" = $1 AND "{owner_column}" = $2 AND "deletedAt" IS NULL
        GROUP BY "kind""#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(inventory.project_id)
        .bind(inventory.owner_id)
        .fetch_all(&inventory.pool)
        .await
        .map_err(read_failed(what))?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get::<String, _>("kind")?,
                row.try_get::<i64, _>("count")?,
                row.try_get::<i64, _>("matching")?,
            ))
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(read_failed(what))
}

/// The keys `DockerSwarmResourceAPI` answered, of the rows that the swarm's pages
/// list: a task that was replaced is no longer one of them.
async fn docker_swarm_summary(inventory: &Inventory) -> Result<Value, DomainError> {
    let rows = counts_per_kind(
        inventory,
        LISTED_RESOURCES,
        "dockerSwarmClusterId",
        r#""isReady" IS TRUE"#,
        "the Docker Swarm inventory",
    )
    .await?;
    let mut counts = BTreeMap::new();
    let (mut node_ready, mut task_running) = (0, 0);
    for (kind, count, ready) in rows {
        match kind.as_str() {
            "Node" => node_ready = ready,
            "Task" => task_running = ready,
            _ => {}
        }
        counts.insert(kind, count);
    }
    Ok(json!({
        "countsByKind": counts_json(&counts),
        "nodeCount": count_of(&counts, "Node"),
        "serviceCount": count_of(&counts, "Service"),
        "taskCount": count_of(&counts, "Task"),
        "stackCount": count_of(&counts, "Stack"),
        "networkCount": count_of(&counts, "Network"),
        "secretCount": count_of(&counts, "Secret"),
        "configCount": count_of(&counts, "Config"),
        "volumeCount": count_of(&counts, "Volume"),
        "nodeReadyCount": node_ready,
        "taskRunningCount": task_running,
    }))
}

/// `ProxmoxResourceService.getInventorySummary` and the keys
/// `ProxmoxResourceAPI` answers.
async fn proxmox_summary(inventory: &Inventory) -> Result<Value, DomainError> {
    let rows = counts_per_kind(
        inventory,
        r#""ProxmoxResource""#,
        "proxmoxClusterId",
        r#""isUp" IS TRUE"#,
        "the Proxmox inventory",
    )
    .await?;
    let mut counts = BTreeMap::new();
    let (mut node_online, mut guest_running) = (0, 0);
    for (kind, count, up) in rows {
        match kind.as_str() {
            "Node" => node_online = up,
            "Guest" => guest_running = up,
            _ => {}
        }
        counts.insert(kind, count);
    }
    Ok(json!({
        "countsByKind": counts_json(&counts),
        "nodeCount": count_of(&counts, "Node"),
        "guestCount": count_of(&counts, "Guest"),
        "storageCount": count_of(&counts, "Storage"),
        "nodeOnlineCount": node_online,
        "guestRunningCount": guest_running,
    }))
}

/// `VMwareResourceService.getInventorySummary` and the keys
/// `VMwareResourceAPI` answers. A template is a VM row but not a VM
/// (`VMwareVCenter.vmCount` does not count it either).
async fn vmware_summary(inventory: &Inventory) -> Result<Value, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "kind",
               COUNT(*)::bigint AS "count",
               COUNT(*) FILTER (WHERE "isPoweredOn" IS TRUE)::bigint AS "poweredOnCount",
               COUNT(*) FILTER (WHERE "isTemplate" IS TRUE)::bigint AS "templateCount"
        FROM "VMwareResource"
        WHERE "projectId" = $1 AND "vmwareVCenterId" = $2 AND "deletedAt" IS NULL
        GROUP BY "kind""#,
    )
    .bind(inventory.project_id)
    .bind(inventory.owner_id)
    .fetch_all(&inventory.pool)
    .await
    .map_err(read_failed("the VMware inventory"))?;
    let mut counts = BTreeMap::new();
    let (mut powered_on, mut templates) = (0_i64, 0_i64);
    for row in &rows {
        let kind: String = row
            .try_get("kind")
            .map_err(read_failed("the VMware inventory"))?;
        let count: i64 = row
            .try_get("count")
            .map_err(read_failed("the VMware inventory"))?;
        if kind == "VirtualMachine" {
            powered_on = row
                .try_get("poweredOnCount")
                .map_err(read_failed("the VMware inventory"))?;
            templates = row
                .try_get("templateCount")
                .map_err(read_failed("the VMware inventory"))?;
        }
        counts.insert(kind, count);
    }
    let vm_rows = count_of(&counts, "VirtualMachine");
    Ok(json!({
        "countsByKind": counts_json(&counts),
        "datacenterCount": count_of(&counts, "Datacenter"),
        "clusterCount": count_of(&counts, "Cluster"),
        "hostCount": count_of(&counts, "Host"),
        "virtualMachineCount": (vm_rows - templates).max(0),
        "poweredOnVirtualMachineCount": powered_on,
        "virtualMachineTemplateCount": templates,
        "datastoreCount": count_of(&counts, "Datastore"),
        "resourcePoolCount": count_of(&counts, "ResourcePool"),
    }))
}

/// `CephResourceService.getInventorySummary` and the keys `CephResourceAPI`
/// answers.
async fn ceph_summary(inventory: &Inventory) -> Result<Value, DomainError> {
    let rows = sqlx::query(
        r#"SELECT "kind",
               COUNT(*)::bigint AS "count",
               COUNT(*) FILTER (WHERE "isUp" IS TRUE)::bigint AS "upCount",
               COUNT(*) FILTER (WHERE "isIn" IS TRUE)::bigint AS "inCount",
               COUNT(*) FILTER (WHERE "inQuorum" IS TRUE)::bigint AS "quorumCount"
        FROM "CephResource"
        WHERE "projectId" = $1 AND "cephClusterId" = $2 AND "deletedAt" IS NULL
        GROUP BY "kind""#,
    )
    .bind(inventory.project_id)
    .bind(inventory.owner_id)
    .fetch_all(&inventory.pool)
    .await
    .map_err(read_failed("the Ceph inventory"))?;
    let mut counts = BTreeMap::new();
    let (mut osd_up, mut osd_in, mut mon_in_quorum) = (0_i64, 0_i64, 0_i64);
    for row in &rows {
        let kind: String = row
            .try_get("kind")
            .map_err(read_failed("the Ceph inventory"))?;
        let count: i64 = row
            .try_get("count")
            .map_err(read_failed("the Ceph inventory"))?;
        match kind.as_str() {
            "Osd" => {
                osd_up = row
                    .try_get("upCount")
                    .map_err(read_failed("the Ceph inventory"))?;
                osd_in = row
                    .try_get("inCount")
                    .map_err(read_failed("the Ceph inventory"))?;
            }
            "Mon" => {
                mon_in_quorum = row
                    .try_get("quorumCount")
                    .map_err(read_failed("the Ceph inventory"))?;
            }
            _ => {}
        }
        counts.insert(kind, count);
    }
    Ok(json!({
        "countsByKind": counts_json(&counts),
        "osdCount": count_of(&counts, "Osd"),
        "poolCount": count_of(&counts, "Pool"),
        "monCount": count_of(&counts, "Mon"),
        "mgrCount": count_of(&counts, "Mgr"),
        "mdsCount": count_of(&counts, "Mds"),
        "rgwCount": count_of(&counts, "Rgw"),
        "osdUpCount": osd_up,
        "osdInCount": osd_in,
        "monInQuorumCount": mon_in_quorum,
    }))
}

/// `XcpNgResourceService.getInventorySummary` and the keys
/// `XcpNgResourceAPI` answers: control domains are not VMs, and only the
/// storage repositories that hold VM disks count towards the capacity.
async fn xcp_ng_summary(inventory: &Inventory) -> Result<Value, DomainError> {
    let row = sqlx::query(
        r#"SELECT
            COUNT(*) FILTER (WHERE "kind" = 'Host')::bigint AS "hostCount",
            COUNT(*) FILTER (WHERE "kind" = 'Host' AND "isUp" IS TRUE)::bigint AS "runningHostCount",
            COUNT(*) FILTER (WHERE "kind" = 'Host' AND "isEnabled" IS FALSE)::bigint AS "disabledHostCount",
            COUNT(*) FILTER (WHERE "kind" = 'VM' AND "isControlDomain" IS NOT TRUE)::bigint AS "vmCount",
            COUNT(*) FILTER (WHERE "kind" = 'VM' AND "isControlDomain" IS NOT TRUE AND "isUp" IS TRUE)::bigint AS "runningVmCount",
            COUNT(*) FILTER (WHERE "kind" = 'StorageRepository')::bigint AS "storageRepositoryCount",
            COUNT(*) FILTER (WHERE "kind" = 'VDI')::bigint AS "vdiCount",
            COALESCE(SUM("maxDiskBytes") FILTER (WHERE "kind" = 'StorageRepository' AND COALESCE("contentType", '') NOT IN ('iso', 'disk') AND "maxDiskBytes" > 0), 0)::bigint AS "storageCapacityBytes",
            COALESCE(SUM("latestDiskBytes") FILTER (WHERE "kind" = 'StorageRepository' AND COALESCE("contentType", '') NOT IN ('iso', 'disk') AND "maxDiskBytes" > 0), 0)::bigint AS "storageUsedBytes"
        FROM "XcpNgResource"
        WHERE "projectId" = $1 AND "xcpNgPoolId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(inventory.project_id)
    .bind(inventory.owner_id)
    .fetch_one(&inventory.pool)
    .await
    .map_err(read_failed("the XCP-ng inventory"))?;
    let mut summary = Map::new();
    for key in [
        "hostCount",
        "runningHostCount",
        "disabledHostCount",
        "vmCount",
        "runningVmCount",
        "storageRepositoryCount",
        "vdiCount",
        "storageCapacityBytes",
        "storageUsedBytes",
    ] {
        let value: i64 = row
            .try_get(key)
            .map_err(read_failed("the XCP-ng inventory"))?;
        summary.insert(key.to_string(), Value::from(value));
    }
    Ok(Value::Object(summary))
}

/// `IoTDeviceService.getInventorySummary` and the keys `IoTDeviceAPI`
/// answers.
async fn iot_summary(inventory: &Inventory) -> Result<Value, DomainError> {
    let rows = counts_per_kind(
        inventory,
        r#""IoTDevice""#,
        "iotFleetId",
        r#""isUp" IS TRUE"#,
        "the IoT fleet's devices",
    )
    .await?;
    let mut counts = BTreeMap::new();
    let (mut devices, mut online) = (0_i64, 0_i64);
    for (kind, count, up) in rows {
        devices += count;
        online += up;
        counts.insert(kind, count);
    }
    Ok(json!({
        "countsByKind": counts_json(&counts),
        "deviceCount": devices,
        "onlineDeviceCount": online,
    }))
}

/// `StorageArrayResourceService.getInventorySummary` and the keys
/// `StorageArrayResourceAPI` answers. One part can have several rows under one
/// name, a drive that of its bay and its own, so the parts that need somebody
/// are counted by their names.
async fn storage_array_summary(inventory: &Inventory) -> Result<Value, DomainError> {
    const WHAT: &str = "the storage array's inventory";
    let rows: Vec<(String, i64)> = sqlx::query_as(
        r#"SELECT "kind", COUNT(*)::bigint
        FROM "StorageArrayResource"
        WHERE "projectId" = $1 AND "storageArrayId" = $2 AND "deletedAt" IS NULL
        GROUP BY "kind""#,
    )
    .bind(inventory.project_id)
    .bind(inventory.owner_id)
    .fetch_all(&inventory.pool)
    .await
    .map_err(read_failed(WHAT))?;
    let unhealthy: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(DISTINCT LOWER("externalId"))::bigint
        FROM "StorageArrayResource"
        WHERE "projectId" = $1 AND "storageArrayId" = $2 AND "deletedAt" IS NULL
          AND "kind" = ANY($3) AND LOWER(BTRIM("status")) = ANY($4)"#,
    )
    .bind(inventory.project_id)
    .bind(inventory.owner_id)
    .bind(hardware_kinds())
    .bind(unhealthy_statuses())
    .fetch_one(&inventory.pool)
    .await
    .map_err(read_failed(WHAT))?;
    let counts: BTreeMap<String, i64> = rows.into_iter().collect();
    Ok(json!({
        "countsByKind": counts_json(&counts),
        "volumeCount": count_of(&counts, "Volume"),
        "hostCount": count_of(&counts, "Host"),
        "podCount": count_of(&counts, "Pod"),
        "hardwareCount": count_of(&counts, "Hardware"),
        "driveCount": count_of(&counts, "Drive"),
        "controllerCount": count_of(&counts, "Controller"),
        "networkInterfaceCount": count_of(&counts, "NetworkInterface"),
        "directoryCount": count_of(&counts, "Directory"),
        "fileSystemCount": count_of(&counts, "FileSystem"),
        "bucketCount": count_of(&counts, "Bucket"),
        "unhealthyHardwareCount": unhealthy,
    }))
}

// ============================================================================
// Kubernetes
// ============================================================================

/// The waits that mean a container cannot run as it is
/// (`KUBERNETES_FAILING_WAIT_REASONS`): it crashes, its image cannot be
/// pulled, or its configuration is wrong.
pub const KUBERNETES_FAILING_WAIT_REASONS: [&str; 11] = [
    "CrashLoopBackOff",
    "ImagePullBackOff",
    "ErrImagePull",
    "ErrImageNeverPull",
    "InvalidImageName",
    "CreateContainerConfigError",
    "CreateContainerError",
    "RunContainerError",
    "ContainerCannotRun",
    "PreStartHookError",
    "PostStartHookError",
];

/// The kinds a part read asks for: the kinds the inventory holds
/// (`KUBERNETES_PART_KINDS`).
pub const KUBERNETES_PART_KINDS: [&str; 15] = [
    "Pod",
    "Node",
    "Namespace",
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "Job",
    "CronJob",
    "PersistentVolumeClaim",
    "PersistentVolume",
    "HorizontalPodAutoscaler",
    "VerticalPodAutoscaler",
    "DeploymentConfig",
    "Route",
    "Service",
];

/// The owners whose pods' readings are added up (Node's allow-list, so the
/// route cannot be used to probe other `jsonb` paths).
pub const KUBERNETES_METRIC_OWNER_KINDS: [&str; 7] = [
    "Deployment",
    "StatefulSet",
    "DaemonSet",
    "Job",
    "CronJob",
    "ReplicaSet",
    "DeploymentConfig",
];

/// How old a pod's latest reading may be and still be added up: 15 minutes.
const LATEST_POD_METRICS_FRESH_MINUTES: i64 = 15;

/// `ColumnLength.LongText`: the longest name a part read takes.
const LONG_TEXT_LENGTH: usize = 500;

/// `ColumnLength.ShortText`: the longest namespace a part read takes.
const SHORT_TEXT_LENGTH: usize = 100;

/// The cluster `raw_id` names, as the caller may read it.
async fn kubernetes_cluster(
    state: &CoreDomainState,
    cluster_id: Uuid,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
) -> Result<Inventory, DomainError> {
    let (project_id, props, _) = auth_project_request(state, headers, qp, body, false).await?;
    find_owner_as_caller(state, &KUBERNETES_CLUSTER, cluster_id, &project_id, &props).await
}

/// `POST /kubernetes-resource/inventory-summary/:clusterId`
/// (`KubernetesResourceService.getInventorySummary`): the objects per kind,
/// the pods by phase and as kubectl's STATUS says them, the nodes' readiness
/// and pressure, and the containers of the pods.
pub(crate) async fn kubernetes_inventory_summary(
    state: &CoreDomainState,
    raw_id: &str,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
) -> Result<Value, DomainError> {
    let cluster_id = parse_owner_id(&KUBERNETES_CLUSTER, raw_id)?;
    let inventory = kubernetes_cluster(state, cluster_id, headers, qp, body).await?;
    let what = "the Kubernetes inventory";
    let failed = || read_failed(what);

    let kind_rows = sqlx::query(
        r#"SELECT "kind", COUNT(*)::bigint AS "count"
           FROM "KubernetesResource"
           WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
           GROUP BY "kind""#,
    )
    .bind(inventory.project_id)
    .bind(inventory.owner_id)
    .fetch_all(&inventory.pool)
    .await
    .map_err(failed())?;
    let mut counts = BTreeMap::new();
    for row in &kind_rows {
        counts.insert(
            row.try_get::<String, _>("kind").map_err(failed())?,
            row.try_get::<i64, _>("count").map_err(failed())?,
        );
    }

    // One pass for the phases and each pod's kubectl status: a pod ingest
    // flagged critical has a container that cannot run, and its word is read
    // from its status - only for those few rows (`POD_CANNOT_RUN_REASON_SQL`).
    let reasons = json!({ "reasons": KUBERNETES_FAILING_WAIT_REASONS }).to_string();
    let pod_rows = sqlx::query(
        r#"SELECT "phase",
             CASE WHEN "healthSeverity" = 'critical'
               THEN COALESCE(
                 jsonb_path_query_first(
                   "status",
                   '$.containerStatuses[*] ? (@.state == "waiting" && @.reason == $reasons[*]).reason',
                   $3::jsonb
                 ) #>> '{}',
                 'Init:' || (jsonb_path_query_first(
                   "status",
                   '$.initContainerStatuses[*] ? ((@.state == "waiting" && @.reason == $reasons[*]) || (@.state == "terminated" && @.reason != "" && @.reason != "Completed")).reason',
                   $3::jsonb
                 ) #>> '{}'),
                 ''
               )
               ELSE NULL
             END AS "cannotRunReason",
             COUNT(*)::bigint AS "count"
           FROM "KubernetesResource"
           WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "kind" = 'Pod' AND "deletedAt" IS NULL
           GROUP BY 1, 2"#,
    )
    .bind(inventory.project_id)
    .bind(inventory.owner_id)
    .bind(reasons)
    .fetch_all(&inventory.pool)
    .await
    .map_err(failed())?;
    let mut pods = Vec::with_capacity(pod_rows.len());
    for row in &pod_rows {
        pods.push((
            row.try_get::<Option<String>, _>("phase")
                .map_err(failed())?,
            row.try_get::<Option<String>, _>("cannotRunReason")
                .map_err(failed())?,
            row.try_get::<i64, _>("count").map_err(failed())?,
        ));
    }
    let (phase_counts, status_counts) = pod_counts(&pods);

    let node_row = sqlx::query(
        r#"SELECT
             COUNT(*) FILTER (WHERE "isReady" IS TRUE)::bigint AS "ready",
             COUNT(*) FILTER (WHERE "isReady" IS FALSE)::bigint AS "notReady",
             COUNT(*) FILTER (WHERE "hasMemoryPressure" IS TRUE)::bigint AS "memoryPressure",
             COUNT(*) FILTER (WHERE "hasDiskPressure" IS TRUE)::bigint AS "diskPressure",
             COUNT(*) FILTER (WHERE "hasPidPressure" IS TRUE)::bigint AS "pidPressure"
           FROM "KubernetesResource"
           WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "kind" = 'Node' AND "deletedAt" IS NULL"#,
    )
    .bind(inventory.project_id)
    .bind(inventory.owner_id)
    .fetch_one(&inventory.pool)
    .await
    .map_err(failed())?;
    let node_count = |key: &str| -> Result<i64, DomainError> {
        node_row.try_get::<i64, _>(key).map_err(read_failed(what))
    };

    // `containerCount` is kept on each pod's row by ingest; a row from
    // before it was kept counts none, as in Node.
    let container_count: i64 = sqlx::query_scalar(
        r#"SELECT COALESCE(SUM("containerCount"), 0)::bigint
           FROM "KubernetesResource"
           WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "kind" = 'Pod' AND "deletedAt" IS NULL"#,
    )
    .bind(inventory.project_id)
    .bind(inventory.owner_id)
    .fetch_one(&inventory.pool)
    .await
    .map_err(failed())?;

    Ok(json!({
        "countsByKind": counts_json(&counts),
        "podPhaseCounts": phase_counts,
        "podStatusCounts": status_counts,
        "nodeReadyCounts": {
            "ready": node_count("ready")?,
            "notReady": node_count("notReady")?,
        },
        "nodePressureCounts": {
            "memoryPressure": node_count("memoryPressure")?,
            "diskPressure": node_count("diskPressure")?,
            "pidPressure": node_count("pidPressure")?,
        },
        "pvcCount": count_of(&counts, "PersistentVolumeClaim"),
        "pvCount": count_of(&counts, "PersistentVolume"),
        "nodeCount": count_of(&counts, "Node"),
        "podCount": count_of(&counts, "Pod"),
        "namespaceCount": count_of(&counts, "Namespace"),
        "deploymentCount": count_of(&counts, "Deployment"),
        "statefulSetCount": count_of(&counts, "StatefulSet"),
        "daemonSetCount": count_of(&counts, "DaemonSet"),
        "jobCount": count_of(&counts, "Job"),
        "cronJobCount": count_of(&counts, "CronJob"),
        "hpaCount": count_of(&counts, "HorizontalPodAutoscaler"),
        "vpaCount": count_of(&counts, "VerticalPodAutoscaler"),
        "deploymentConfigCount": count_of(&counts, "DeploymentConfig"),
        "routeCount": count_of(&counts, "Route"),
        "serviceCount": count_of(&counts, "Service"),
        "clusterOperatorCount": count_of(&counts, "ClusterOperator"),
        "containerCount": container_count,
    }))
}

/// The pods by phase, and each pod once as kubectl's STATUS says it
/// (`podPhaseCounts` and `podStatusCounts` of
/// `KubernetesResourceService.getInventorySummary`), from rows of
/// `(phase, cannotRunReason, count)`.
pub fn pod_counts(rows: &[(Option<String>, Option<String>, i64)]) -> (Value, Value) {
    let mut phases = [0_i64; 5];
    let mut statuses = [0_i64; 5];
    let mut cannot_run: BTreeMap<String, i64> = BTreeMap::new();
    let slot = |phase: &str| match phase {
        "Running" => 0,
        "Pending" => 1,
        "Failed" => 2,
        "Succeeded" => 3,
        _ => 4,
    };
    for (raw_phase, reason, count) in rows {
        // A pod with no phase (or an empty one) is "Unknown", as `||` reads it.
        let phase = raw_phase
            .as_deref()
            .filter(|phase| !phase.is_empty())
            .unwrap_or("Unknown");
        phases[slot(phase)] += count;

        // A pod that cannot run never ended: a Failed or Succeeded pod is
        // counted by its phase, whatever an older verdict said.
        if let Some(reason) = reason {
            if phase != "Failed" && phase != "Succeeded" {
                *cannot_run.entry(reason.clone()).or_insert(0) += count;
                continue;
            }
        }
        match phase {
            "Running" | "Pending" | "Failed" | "Succeeded" => statuses[slot(phase)] += count,
            // Kubernetes' own Unknown; a pod with no phase yet is no problem.
            _ if raw_phase.as_deref() == Some("Unknown") => statuses[4] += count,
            _ => {}
        }
    }
    let mut cannot_run: Vec<(String, i64)> = cannot_run.into_iter().collect();
    cannot_run.sort_by(|(a_reason, a_count), (b_reason, b_count)| {
        b_count.cmp(a_count).then_with(|| {
            a_reason
                .to_lowercase()
                .cmp(&b_reason.to_lowercase())
                .then_with(|| a_reason.cmp(b_reason))
        })
    });
    let phase_counts = json!({
        "running": phases[0],
        "pending": phases[1],
        "failed": phases[2],
        "succeeded": phases[3],
        "unknown": phases[4],
    });
    let status_counts = json!({
        "running": statuses[0],
        "pending": statuses[1],
        "failed": statuses[2],
        "succeeded": statuses[3],
        "unknown": statuses[4],
        "cannotRun": cannot_run
            .into_iter()
            .map(|(reason, count)| json!({ "reason": reason, "count": count }))
            .collect::<Vec<_>>(),
    });
    (phase_counts, status_counts)
}

/// `POST /kubernetes-resource/latest-pod-metrics-by-namespace/:clusterId`
/// and `/latest-pod-metrics-by-owner/:clusterId/:ownerKind`
/// (`getLatestMetricsByNamespace` / `getLatestMetricsByOwner`): the latest
/// CPU and memory of the pods read in the last 15 minutes, added up per
/// namespace, or per owner as `<namespace>/<name>`.
pub(crate) async fn kubernetes_latest_pod_metrics(
    state: &CoreDomainState,
    raw_id: &str,
    owner_kind: Option<&str>,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
) -> Result<Value, DomainError> {
    // The owner kind is refused before the cluster is looked for, as Node
    // refuses it.
    if let Some(kind) = owner_kind {
        if !KUBERNETES_METRIC_OWNER_KINDS.contains(&kind) {
            return Err(DomainError::BadData(format!(
                "Unsupported owner kind: {kind}"
            )));
        }
    }
    let cluster_id = parse_owner_id(&KUBERNETES_CLUSTER, raw_id)?;
    let inventory = kubernetes_cluster(state, cluster_id, headers, qp, body).await?;
    let fresh_after = Utc::now() - ChronoDuration::minutes(LATEST_POD_METRICS_FRESH_MINUTES);
    let rows = latest_pod_metric_rows(&inventory, owner_kind, fresh_after).await?;

    let mut aggregates = Map::new();
    for row in rows {
        let key = match (owner_kind, row.owner_name) {
            (None, _) => row.namespace,
            (Some(_), Some(owner)) if !owner.is_empty() => format!("{}/{owner}", row.namespace),
            // A pod with no such owner is no owner's.
            (Some(_), _) => continue,
        };
        aggregates.insert(
            key,
            json!({
                "cpuPercent": js_number(row.cpu_percent.unwrap_or(0.0)),
                // A string, so a sum past 2 GiB is not cut by a client's
                // number parsing; the Dashboard reads it back as a number.
                "memoryBytes": whole_number_text(row.memory_bytes.as_deref()),
                "memoryPercent": js_number(row.memory_percent.unwrap_or(0.0)),
            }),
        );
    }
    Ok(json!({ "aggregates": aggregates }))
}

/// A sum of the latest pod readings of one namespace or owner.
#[derive(Debug)]
struct PodMetricRow {
    namespace: String,
    owner_name: Option<String>,
    cpu_percent: Option<f64>,
    memory_bytes: Option<String>,
    memory_percent: Option<f64>,
}

/// `parseInt(text, 10) || 0`, written back as text: the whole number a
/// Postgres sum reads as.
fn whole_number_text(text: Option<&str>) -> String {
    let Some(text) = text.map(str::trim) else {
        return "0".to_string();
    };
    let digits: String = text
        .char_indices()
        .take_while(|(index, ch)| ch.is_ascii_digit() || (*index == 0 && *ch == '-'))
        .map(|(_, ch)| ch)
        .collect();
    match digits.parse::<i128>() {
        Ok(0) | Err(_) => "0".to_string(),
        Ok(value) => value.to_string(),
    }
}

/// The pods' latest readings of a cluster, added up per namespace (no
/// `owner_kind`) or per owner of `owner_kind` in its namespace. A Deployment
/// or a CronJob owns its pods through a ReplicaSet or a Job, so ingest keeps
/// their names on the pod; a DeploymentConfig's pods carry its name as the
/// `deploymentconfig` label; the other owners are the pod's own
/// `ownerReferences`.
async fn latest_pod_metric_rows(
    inventory: &Inventory,
    owner_kind: Option<&str>,
    fresh_after: DateTime<Utc>,
) -> Result<Vec<PodMetricRow>, DomainError> {
    const SUMS: &str = r#"SUM("latestCpuPercent")::float8 AS "cpu",
               SUM("latestMemoryBytes")::text AS "mem",
               SUM("latestMemoryPercent")::float8 AS "memPct""#;
    const FRESH_PODS: &str = r#""projectId" = $1
           AND "kubernetesClusterId" = $2
           AND "kind" = 'Pod'
           AND "deletedAt" IS NULL
           AND "metricsUpdatedAt" IS NOT NULL
           AND "metricsUpdatedAt" >= $3"#;
    let sql = match owner_kind {
        None => format!(
            r#"SELECT "namespaceKey", NULL::text AS "ownerName", {SUMS}
               FROM "KubernetesResource"
               WHERE {FRESH_PODS}
               GROUP BY "namespaceKey""#
        ),
        Some("Deployment") => format!(
            r#"SELECT "namespaceKey", "controllerDeploymentName" AS "ownerName", {SUMS}
               FROM "KubernetesResource"
               WHERE {FRESH_PODS} AND "controllerDeploymentName" IS NOT NULL
               GROUP BY "namespaceKey", "controllerDeploymentName""#
        ),
        Some("CronJob") => format!(
            r#"SELECT "namespaceKey", "controllerCronJobName" AS "ownerName", {SUMS}
               FROM "KubernetesResource"
               WHERE {FRESH_PODS} AND "controllerCronJobName" IS NOT NULL
               GROUP BY "namespaceKey", "controllerCronJobName""#
        ),
        Some("DeploymentConfig") => format!(
            r#"SELECT "namespaceKey", "labels"->>'deploymentconfig' AS "ownerName", {SUMS}
               FROM "KubernetesResource"
               WHERE {FRESH_PODS} AND "labels"->>'deploymentconfig' IS NOT NULL
               GROUP BY "namespaceKey", "labels"->>'deploymentconfig'"#
        ),
        Some(_) => format!(
            r#"SELECT "namespaceKey", (owner->>'name') AS "ownerName", {SUMS}
               FROM "KubernetesResource",
                    jsonb_array_elements(
                      CASE WHEN jsonb_typeof("ownerReferences"->'items') = 'array'
                        THEN "ownerReferences"->'items'
                        ELSE '[]'::jsonb
                      END
                    ) AS owner
               WHERE {FRESH_PODS}
                 AND "ownerReferences" IS NOT NULL
                 AND owner->>'kind' = $4
               GROUP BY "namespaceKey", (owner->>'name')"#
        ),
    };
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(inventory.project_id)
        .bind(inventory.owner_id)
        .bind(fresh_after);
    if let Some(kind) =
        owner_kind.filter(|kind| !matches!(*kind, "Deployment" | "CronJob" | "DeploymentConfig"))
    {
        query = query.bind(kind.to_string());
    }
    let rows = query
        .fetch_all(&inventory.pool)
        .await
        .map_err(read_failed("the pods' latest readings"))?;
    rows.iter()
        .map(|row| {
            Ok(PodMetricRow {
                namespace: row
                    .try_get::<Option<String>, _>("namespaceKey")?
                    .unwrap_or_default(),
                owner_name: row.try_get("ownerName")?,
                cpu_percent: row.try_get("cpu")?,
                memory_bytes: row.try_get("mem")?,
                memory_percent: row.try_get("memPct")?,
            })
        })
        .collect::<Result<Vec<_>, sqlx::Error>>()
        .map_err(read_failed("the pods' latest readings"))
}

/// What a part read's body has to say (`KubernetesResourceAPI.getPart`):
/// one of the kinds the inventory holds, a name, and a namespace that is
/// text when there is one.
fn check_part_request(payload: &Map<String, Value>) -> Result<(), DomainError> {
    let kind = payload.get("kind").and_then(Value::as_str);
    if !kind.is_some_and(|kind| KUBERNETES_PART_KINDS.contains(&kind)) {
        return Err(DomainError::BadData("Unsupported kind".to_string()));
    }
    let name = payload.get("name").and_then(Value::as_str);
    if !name.is_some_and(|name| {
        !name.trim().is_empty() && name.encode_utf16().count() <= LONG_TEXT_LENGTH
    }) {
        return Err(DomainError::BadData("Name is required".to_string()));
    }
    match payload.get("namespace") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(namespace)) if namespace.encode_utf16().count() <= SHORT_TEXT_LENGTH => {
            Ok(())
        }
        Some(_) => Err(DomainError::BadData("Invalid namespace".to_string())),
    }
}

/// `POST /kubernetes-resource/needs-attention/:clusterId`
/// (`KubernetesResourceService.getNeedsAttention`): what in the cluster needs
/// someone, the worst first, from the verdicts the ingest stored.
pub(crate) async fn kubernetes_needs_attention(
    state: &CoreDomainState,
    raw_id: &str,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
) -> Result<Value, DomainError> {
    let cluster_id = parse_owner_id(&KUBERNETES_CLUSTER, raw_id)?;
    let inventory = kubernetes_cluster(state, cluster_id, headers, qp, body).await?;
    crate::kubernetes_views::needs_attention(
        &inventory.pool,
        inventory.project_id,
        inventory.owner_id,
        Utc::now(),
    )
    .await
}

/// `POST /kubernetes-resource/part/:clusterId` (`KubernetesResourceService.getPart`):
/// one object with what it runs, for its own page.
pub(crate) async fn kubernetes_part(
    state: &CoreDomainState,
    raw_id: &str,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
) -> Result<Value, DomainError> {
    let cluster_id = parse_owner_id(&KUBERNETES_CLUSTER, raw_id)?;
    let payload = parse_json_object(body)?;
    check_part_request(&payload)?;
    let inventory = kubernetes_cluster(state, cluster_id, headers, qp, body).await?;
    let kind = payload
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or_default();
    // An empty namespace is no namespace (`namespace ? namespace : undefined`).
    let namespace = payload
        .get("namespace")
        .and_then(Value::as_str)
        .filter(|namespace| !namespace.is_empty());
    crate::kubernetes_views::part(
        &inventory.pool,
        inventory.project_id,
        inventory.owner_id,
        kind,
        name,
        namespace,
    )
    .await
}

/// `POST /kubernetes-resource/compliance/:clusterId` (`KubernetesResourceAPI.getCompliance`):
/// how the cluster stands against the Pod Security Standards, the CIS Kubernetes Benchmark
/// and the NSA and CISA's hardening guidance, scored now from its inventory for whoever may
/// read the cluster. The answer just worked out is the cluster's summary too, so Kubernetes'
/// own Compliance page shows it without waiting for `Kubernetes:RefreshComplianceSummaries`.
pub(crate) async fn kubernetes_compliance(
    state: &CoreDomainState,
    raw_id: &str,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
) -> Result<Value, DomainError> {
    let cluster_id = parse_owner_id(&KUBERNETES_CLUSTER, raw_id)?;
    let (project_id, props, _) = auth_project_request(state, headers, qp, body, false).await?;
    // Refused while Kubernetes is switched off, as it sets Kubernetes to work.
    assert_server_product_is_on(state, ProductKey::Kubernetes).await?;
    let inventory =
        find_owner_as_caller(state, &KUBERNETES_CLUSTER, cluster_id, &project_id, &props).await?;
    // The caller may read it (above): its name and platform, as OneUptime.
    let what = "the cluster";
    let row = sqlx::query(
        r#"SELECT "name", "clusterIdentifier", "provider" FROM "KubernetesCluster"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inventory.owner_id)
    .fetch_optional(&inventory.pool)
    .await
    .map_err(read_failed(what))?;
    let column = |name: &str| -> Result<Option<String>, DomainError> {
        row.as_ref()
            .map(|row| row.try_get::<Option<String>, _>(name))
            .transpose()
            .map(Option::flatten)
            .map_err(read_failed(what))
    };
    let named = |value: Option<String>| value.filter(|value| !value.is_empty());
    let cluster = KubernetesComplianceCluster {
        id: inventory.owner_id.to_string(),
        name: named(column("name")?)
            .or(named(column("clusterIdentifier")?))
            .unwrap_or_else(|| inventory.owner_id.to_string()),
        provider: named(column("provider")?),
    };

    // Read before the answer, so a change made while it is worked out stays due.
    let change_mark = kubernetes_compliance::read_change_mark(&inventory.pool, inventory.owner_id)
        .await
        .map_err(read_failed("what changed on the cluster"))?;
    let compliance = kubernetes_compliance::read_compliance(
        &inventory.pool,
        inventory.project_id,
        inventory.owner_id,
        cluster,
        Utc::now(),
    )
    .await
    .map_err(read_failed("the cluster's compliance"))?;
    kubernetes_compliance::store_summary_quietly(
        &inventory.pool,
        inventory.owner_id,
        &compliance,
        Utc::now(),
        change_mark.as_deref(),
    )
    .await;
    serde_json::to_value(&compliance).map_err(|err| {
        DomainError::Internal(format!("Failed writing the cluster's compliance: {err}"))
    })
}

// ============================================================================
// Removing a Proxmox node that stopped reporting
// ============================================================================

/// A node's `externalId` on the agent and the native push: `node/<name>`.
const PROXMOX_NODE_EXTERNAL_ID_PREFIX: &str = "node/";

/// `ColumnLength.ShortText`, the length ingest clamps an `externalId` to.
const PROXMOX_EXTERNAL_ID_LENGTH: usize = 100;

/// Node's one answer for "no such cluster in this project" and "a cluster
/// you may not edit", so the refusal is not a way to probe for ids.
pub const PROXMOX_EDITABLE_CLUSTER_NOT_FOUND_MESSAGE: &str = "Proxmox Cluster not found, or you do not have permission to edit it. Removing a node needs permission to edit its cluster.";

/// Node's refusal of a node that is still reporting.
pub const PROXMOX_NODE_STILL_REPORTING_MESSAGE: &str = "Only a node that has stopped reporting can be removed. A node that is still reporting would come back on its next report.";

/// Node's answer for a node the cluster's inventory does not hold.
pub const PROXMOX_NODE_NOT_FOUND_MESSAGE: &str =
    "This node is not in the cluster's inventory. It may already have been removed.";

/// Node's refusal of a node the Proxmox Agent reports.
pub const PROXMOX_NODE_NOT_NATIVE_MESSAGE: &str = "Only a node that reports over Proxmox VE's built-in metric push can be removed here. With the Proxmox Agent, a node leaves OneUptime on its own once the cluster no longer lists it.";

/// The node name of a remove-node request, trimmed, or Node's refusal of it.
fn read_proxmox_node_name(payload: &Map<String, Value>) -> Result<String, DomainError> {
    let name = payload
        .get("nodeName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| DomainError::BadData("Node name is required".to_string()))?;
    if name.contains('/') {
        return Err(DomainError::BadData(
            "Node name must not contain a slash".to_string(),
        ));
    }
    if name.chars().any(|ch| (ch as u32) < 32 || ch as u32 == 127) {
        return Err(DomainError::BadData(
            "Node name must not contain control characters".to_string(),
        ));
    }
    Ok(name.to_string())
}

/// Whether the caller may edit the cluster (Node's
/// `checkUpdateQueryPermissions` and `checkUpdatePermissionByModel`): the
/// cluster in the project the request names that their update permissions
/// reach, labels and owners narrowing them. A refusal is the same answer as
/// a cluster that is not there.
async fn may_edit_proxmox_cluster(
    state: &CoreDomainState,
    pool: &PgPool,
    cluster_id: Uuid,
    project_id: &str,
    props: &InteractionProps,
) -> Result<bool, DomainError> {
    let table = find_table(PROXMOX_CLUSTER.table).ok_or_else(|| {
        DomainError::Internal(format!("No table {} is known.", PROXMOX_CLUSTER.table))
    })?;
    let enriched = enrich_props_for_project(pool, props, project_id).await?;
    let service = pg_service(state, pool);
    let mut query = Map::new();
    query.insert("_id".to_string(), Value::String(cluster_id.to_string()));
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let mut update_by = UpdateBy::new(query, PgRow::new(), enriched);
    update_by.limit = 1;
    match service
        .find_one_row_and_hold_update_to_it(table, &mut update_by, &Map::new())
        .await
    {
        Ok(reached) => Ok(reached.row.is_some()),
        Err(DbError::NotAuthorized(_) | DbError::Forbidden(_) | DbError::NotFound(_)) => Ok(false),
        Err(err) => Err(err.into()),
    }
}

/// `POST /proxmox-resource/remove-node/:clusterId` (`ProxmoxResourceAPI.removeNode`
/// and `ProxmoxResourceService.removeOfflineNode`): removes a node that
/// reports over Proxmox VE's own metric push and has stopped reporting, for
/// whoever may edit its cluster; refuses one still reporting, or one the
/// Proxmox Agent reports. The cluster's own row says at once how many are left.
pub(crate) async fn remove_proxmox_node(
    state: &CoreDomainState,
    raw_id: &str,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
) -> Result<Value, DomainError> {
    let cluster_id = parse_owner_id(&PROXMOX_CLUSTER, raw_id)?;
    let (project_id, props, payload) = auth_project_request(state, headers, qp, body, true).await?;
    let not_editable = || DomainError::NotFound(PROXMOX_EDITABLE_CLUSTER_NOT_FOUND_MESSAGE.into());
    assert_server_product_is_on(state, ProductKey::Proxmox).await?;
    let node_name = read_proxmox_node_name(&payload)?;
    let Some(pool) = state.store.pg_pool() else {
        return Err(not_editable());
    };
    if !may_edit_proxmox_cluster(state, pool, cluster_id, &project_id, &props).await? {
        return Err(not_editable());
    }
    let project = Uuid::parse_str(&project_id).map_err(|_| not_editable())?;
    let external_id: String = format!("{PROXMOX_NODE_EXTERNAL_ID_PREFIX}{node_name}")
        .chars()
        .take(PROXMOX_EXTERNAL_ID_LENGTH)
        .collect();

    let removed = sqlx::query(
        r#"DELETE FROM "ProxmoxResource"
           WHERE "projectId" = $1 AND "proxmoxClusterId" = $2
             AND "kind" = 'Node' AND "externalId" = $3
             AND "deletedAt" IS NULL
             AND "isUp" IS FALSE AND "isNativePush" IS TRUE"#,
    )
    .bind(project)
    .bind(cluster_id)
    .bind(&external_id)
    .execute(pool)
    .await
    .map_err(|err| DomainError::Internal(format!("Failed removing the Proxmox node: {err}")))?;
    if removed.rows_affected() > 0 {
        count_again(pool, &PROXMOX_CLUSTER_COUNTS, &cluster_id.to_string()).await;
        return Ok(json!({ "removed": true }));
    }

    // Not removed: say why.
    let node: Option<(Option<bool>, Option<bool>)> = sqlx::query_as(
        r#"SELECT "isUp", "isNativePush" FROM "ProxmoxResource"
           WHERE "projectId" = $1 AND "proxmoxClusterId" = $2
             AND "kind" = 'Node' AND "externalId" = $3
             AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project)
    .bind(cluster_id)
    .bind(&external_id)
    .fetch_optional(pool)
    .await
    .map_err(read_failed("the Proxmox node"))?;
    match node {
        None => Err(DomainError::NotFound(PROXMOX_NODE_NOT_FOUND_MESSAGE.into())),
        Some((_, is_native)) if is_native != Some(true) => {
            Err(DomainError::BadData(PROXMOX_NODE_NOT_NATIVE_MESSAGE.into()))
        }
        Some(_) => Err(DomainError::BadData(
            PROXMOX_NODE_STILL_REPORTING_MESSAGE.into(),
        )),
    }
}

// ============================================================================
// Trying a host's collection again
// ============================================================================

/// Node's refusal of a host collected through a shared OneUptime Cloud probe.
const SHARED_PROBE_REFUSAL: &str = "Pick a custom probe of your own. Shared OneUptime Cloud probes never receive host credentials — add a custom probe in your network and select it here.";

/// What a host's retry changes, after the caller is let through.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostRetry {
    /// `POST /host/:id/try-collector-config-again`: the collector may try the
    /// configuration it failed to apply once more.
    CollectorConfig,
    /// `POST /host/:id/retry-probe-collection`: the host's probe collects it
    /// again now.
    ProbeCollection,
}

/// The caller may change the host: it is one their update permissions reach
/// (Node's `updateOneById` as the caller), or Node's answer why not - "not
/// found" for a host they may not read, refused for one they may only read.
async fn assert_may_update_host(
    service: &PgService,
    host_id: Uuid,
    props: &InteractionProps,
) -> Result<(), DomainError> {
    let table = find_table("Host")
        .ok_or_else(|| DomainError::Internal("No table Host is known.".to_string()))?;
    let mut update_by = UpdateBy::by_id(host_id, PgRow::new(), props.clone());
    let reached = service
        .find_one_row_and_hold_update_to_it(table, &mut update_by, &Map::new())
        .await;
    match reached {
        Ok(reached) if reached.row.is_some() => Ok(()),
        Ok(_) | Err(DbError::NotAuthorized(_) | DbError::NotFound(_)) => Err(service
            .get_unwritten_by_id_error(table, host_id, props, DatabaseRequestType::Update)
            .await
            .into()),
        Err(err) => Err(err.into()),
    }
}

/// `POST /host/:id/try-collector-config-again` and
/// `/host/:id/retry-probe-collection` (`HostAPI`): what Node wrote, for
/// whoever may change the host, answered with Node's empty success.
pub(crate) async fn retry_host(
    state: &CoreDomainState,
    retry: HostRetry,
    raw_id: &str,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    body: &Bytes,
) -> Result<Value, DomainError> {
    let host_id = Uuid::parse_str(raw_id.trim())
        .map_err(|_| DomainError::BadData("Invalid host ID.".to_string()))?;
    let (project_id, props, _) = auth_project_request(state, headers, qp, body, true).await?;
    assert_server_product_is_on(state, ProductKey::Hosts).await?;
    let Some(pool) = state.store.pg_pool() else {
        return Err(DomainError::NotFound("Host not found.".to_string()));
    };
    let project = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::NotFound("Host not found.".to_string()))?;
    let enriched = enrich_props_for_project(pool, &props, &project_id).await?;
    let service = pg_service(state, pool);
    assert_may_update_host(&service, host_id, &enriched).await?;

    let failed =
        |err: sqlx::Error| DomainError::Internal(format!("Failed retrying the host: {err}"));
    match retry {
        HostRetry::CollectorConfig => {
            sqlx::query(
                r#"UPDATE "Host"
                   SET "collectorFailedConfigHash" = NULL,
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(host_id)
            .bind(project)
            .execute(pool)
            .await
            .map_err(failed)?;
        }
        HostRetry::ProbeCollection => {
            sqlx::query(
                r#"UPDATE "Host"
                   SET "collectionErrorCode" = NULL,
                       "collectionErrorMessage" = NULL,
                       "nextCollectionAt" = NOW(),
                       "updatedAt" = NOW(),
                       "version" = "version" + 1
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(host_id)
            .bind(project)
            .execute(pool)
            .await
            .map_err(failed)?;
            retry_probe_collection(pool, host_id, project, state.config.billing_enabled).await?;
        }
    }
    Ok(json!({}))
}

/// `HostProbeCollectionStore.retryHostCollection`: a host its probe collects
/// is due again now, its last error and claim cleared and its settings
/// version moved on - unless its probe is one it may not be collected
/// through (`HostCollectionSettings.getProbeRefusal`). Whether it was
/// retried is not the caller's to know, as in Node.
async fn retry_probe_collection(
    pool: &PgPool,
    host_id: Uuid,
    project_id: Uuid,
    billing_enabled: bool,
) -> Result<bool, DomainError> {
    let failed =
        |err: sqlx::Error| DomainError::Internal(format!("Failed retrying the host: {err}"));
    let host: Option<(Uuid, String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "projectId", "collectionMethod", "collectionProbeId"
           FROM "Host" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(host_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some((host_project, method, Some(probe_id))) = host else {
        return Ok(false);
    };
    if host_project != project_id || method != "Probe" {
        return Ok(false);
    }
    let probe: Option<(Option<bool>, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "isGlobalProbe", "projectId" FROM "Probe"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(probe_id)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some((is_global, probe_project)) = probe else {
        return Ok(false);
    };
    if probe_refusal(is_global, probe_project, project_id, billing_enabled).is_some() {
        return Ok(false);
    }
    sqlx::query(
        r#"UPDATE "Host"
           SET "collectionStatus" = 'Pending',
               "collectionErrorCode" = NULL,
               "collectionErrorMessage" = NULL,
               "nextCollectionAt" = NOW(),
               "collectionClaimedAt" = NULL,
               "collectionClaimedByProbeId" = NULL,
               "collectionSettingsVersion" = COALESCE("collectionSettingsVersion", 0) + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(host_id)
    .execute(pool)
    .await
    .map_err(failed)?;
    Ok(true)
}

/// Whether a probe serves every project, not one: a global probe, or one of no project.
fn is_shared_probe(is_global: Option<bool>, probe_project: Option<Uuid>) -> bool {
    is_global == Some(true) || probe_project.is_none()
}

/// Whether a probe is one that OneUptime hosts, in a network that projects which do not trust
/// each other share: a shared probe of a server that bills its projects. On a self-hosted server
/// the shared probes are its owner's.
pub(crate) fn is_hosted_probe(
    is_global: Option<bool>,
    probe_project: Option<Uuid>,
    billing_enabled: bool,
) -> bool {
    billing_enabled && is_shared_probe(is_global, probe_project)
}

/// Why a host may not be collected through a probe
/// (`HostCollectionSettings.getProbeRefusal`): a shared probe never gets
/// host credentials on OneUptime Cloud, and a project's own probe has to be
/// this project's.
pub fn probe_refusal(
    is_global: Option<bool>,
    probe_project: Option<Uuid>,
    project_id: Uuid,
    billing_enabled: bool,
) -> Option<&'static str> {
    if is_hosted_probe(is_global, probe_project, billing_enabled) {
        return Some(SHARED_PROBE_REFUSAL);
    }
    (!is_shared_probe(is_global, probe_project) && probe_project != Some(project_id))
        .then_some("This probe belongs to another project. Pick one of this project's probes.")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(
        phase: Option<&str>,
        reason: Option<&str>,
        count: i64,
    ) -> (Option<String>, Option<String>, i64) {
        (phase.map(str::to_string), reason.map(str::to_string), count)
    }

    #[test]
    fn a_pod_that_cannot_run_is_counted_by_its_reason_not_its_phase() {
        let (phases, statuses) = pod_counts(&[
            row(Some("Running"), None, 5),
            row(Some("Running"), Some("CrashLoopBackOff"), 2),
            row(Some("Pending"), Some("ImagePullBackOff"), 3),
            row(Some("Failed"), Some("CrashLoopBackOff"), 1),
            row(None, None, 4),
            row(Some("Unknown"), None, 1),
            row(Some("Pending"), Some("Init:CrashLoopBackOff"), 3),
        ]);
        assert_eq!(
            phases,
            json!({ "running": 7, "pending": 6, "failed": 1, "succeeded": 0, "unknown": 5 })
        );
        assert_eq!(
            statuses,
            json!({
                "running": 5,
                "pending": 0,
                "failed": 1,
                "succeeded": 0,
                "unknown": 1,
                "cannotRun": [
                    { "reason": "ImagePullBackOff", "count": 3 },
                    { "reason": "Init:CrashLoopBackOff", "count": 3 },
                    { "reason": "CrashLoopBackOff", "count": 2 },
                ],
            })
        );
    }

    #[test]
    fn a_sum_of_bytes_is_written_as_its_whole_number() {
        assert_eq!(whole_number_text(Some("3221225472")), "3221225472");
        assert_eq!(whole_number_text(Some("12.5")), "12");
        assert_eq!(whole_number_text(None), "0");
        assert_eq!(whole_number_text(Some("x")), "0");
        assert_eq!(js_number(12.0), json!(12));
        assert_eq!(js_number(12.5), json!(12.5));
        assert_eq!(js_number(f64::NAN), json!(0));
    }

    #[test]
    fn a_shared_probe_takes_no_host_on_oneuptime_cloud() {
        let project = Uuid::from_u128(1);
        let other = Uuid::from_u128(2);
        assert_eq!(
            probe_refusal(Some(true), None, project, true),
            Some(SHARED_PROBE_REFUSAL)
        );
        assert_eq!(probe_refusal(Some(true), None, project, false), None);
        assert_eq!(probe_refusal(None, Some(project), project, true), None);
        assert!(probe_refusal(Some(false), Some(other), project, false).is_some());
    }

    #[test]
    fn a_part_read_names_a_kind_the_inventory_holds_and_a_name() {
        let body = |value: Value| value.as_object().cloned().unwrap_or_default();
        assert!(check_part_request(&body(json!({ "kind": "Pod", "name": "web-1" }))).is_ok());
        assert!(check_part_request(&body(
            json!({ "kind": "Deployment", "name": "web", "namespace": "shop" })
        ))
        .is_ok());
        for (payload, message) in [
            (json!({}), "Unsupported kind"),
            (json!({ "kind": "Secret", "name": "x" }), "Unsupported kind"),
            (json!({ "kind": "Pod", "name": "  " }), "Name is required"),
            (
                json!({ "kind": "Pod", "name": "x", "namespace": 3 }),
                "Invalid namespace",
            ),
        ] {
            let refused = check_part_request(&body(payload));
            assert!(
                matches!(&refused, Err(DomainError::BadData(said)) if said == message),
                "expected {message}, got {refused:?}"
            );
        }
    }

    #[test]
    fn a_node_name_is_trimmed_and_holds_no_slash_or_control_character() {
        let body = |value: Value| value.as_object().cloned().unwrap_or_default();
        assert_eq!(
            read_proxmox_node_name(&body(json!({ "nodeName": " pve-2 " }))).ok(),
            Some("pve-2".to_string())
        );
        for (payload, message) in [
            (json!({}), "Node name is required"),
            (json!({ "nodeName": 3 }), "Node name is required"),
            (
                json!({ "nodeName": "a/b" }),
                "Node name must not contain a slash",
            ),
            (
                json!({ "nodeName": "a\u{7}b" }),
                "Node name must not contain control characters",
            ),
        ] {
            let refused = read_proxmox_node_name(&body(payload));
            assert!(
                matches!(&refused, Err(DomainError::BadData(said)) if said == message),
                "expected {message}, got {refused:?}"
            );
        }
    }
}
