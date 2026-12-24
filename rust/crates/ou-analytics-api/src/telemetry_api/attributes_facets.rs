//! The facets of resources (`ResourceFacetCatalog`): hosts, clusters and the other kinds beside the
//! services.

use super::*;

// ============================================================================
// Resource Facet Catalog (`ResourceFacetCatalog.ts`, `PrimaryEntityTypeCondition.ts`)
// ============================================================================

/// Canonical catalog order of virtual non-Service resource facet keys
/// (`ResourceFacetCatalog.ts:RESOURCE_FACET_CATALOG_KEYS`).
pub(super) const RESOURCE_FACET_CATALOG_KEYS: &[&str] = &[
    "hostId",
    "dockerHostId",
    "podmanHostId",
    "kubernetesClusterId",
    "dockerSwarmClusterId",
    "proxmoxClusterId",
    "openStackCloudId",
    "vmwareVCenterId",
    "xcpNgPoolId",
    "cephClusterId",
    "storageArrayId",
    "serverlessFunctionId",
    "cloudResourceId",
    "rumApplicationId",
    "iotFleetId",
    "databaseServerId",
];

/// Normalizes pre-rename legacy facet aliases (`serviceId` -> `primaryEntityId`).
pub(super) fn normalize_facet_key(key: &str) -> &str {
    match key {
        "serviceId" => "primaryEntityId",
        other => other,
    }
}

/// Maps a virtual resource facet key to its `primaryEntityType` (`ServiceType`)
/// discriminator stored in ClickHouse (`ResourceFacetCatalog.ts`).
pub(super) fn resource_facet_service_type(key: &str) -> Option<&'static str> {
    match key {
        "hostId" => Some("Host"),
        "dockerHostId" => Some("DockerHost"),
        "podmanHostId" => Some("PodmanHost"),
        "kubernetesClusterId" => Some("KubernetesCluster"),
        "dockerSwarmClusterId" => Some("DockerSwarmCluster"),
        "proxmoxClusterId" => Some("ProxmoxCluster"),
        "openStackCloudId" => Some("OpenStackCloud"),
        "vmwareVCenterId" => Some("VMwareVCenter"),
        "xcpNgPoolId" => Some("XcpNgPool"),
        "cephClusterId" => Some("CephCluster"),
        "storageArrayId" => Some("StorageArray"),
        "serverlessFunctionId" => Some("ServerlessFunction"),
        "cloudResourceId" => Some("CloudResource"),
        "rumApplicationId" => Some("RealUserMonitor"),
        "iotFleetId" => Some("IoTDevice"),
        "databaseServerId" => Some("DatabaseServer"),
        _ => None,
    }
}

/// Appends the skip-index-friendly `primaryEntityType` equality predicate for one
/// resource type (`PrimaryEntityTypeCondition.ts:primaryEntityTypeIs`, #12641).
pub(super) fn append_primary_entity_type_is(
    stmt: &mut Statement,
    service_type: &str,
    is_mutable_metric: bool,
) {
    if is_mutable_metric {
        stmt.push_sql(" AND primaryEntityType = ");
    } else {
        stmt.push_sql(" AND assumeNotNull(primaryEntityType) = ");
    }
    stmt.push_text_param(service_type, ParamOptions::plain());
}

/// Constrains the canonical Services facet / `primaryEntityId` dimension to rows
/// belonging to a Service (`OpenTelemetry`, legacy `""` / `NULL`, or `"Service"`),
/// keeping infrastructure/cloud/database entity UUIDs out of the Services facet.
pub(super) fn append_primary_entity_type_is_service(stmt: &mut Statement, is_mutable_metric: bool) {
    if is_mutable_metric {
        stmt.push_sql(" AND primaryEntityType IN ('', 'OpenTelemetry', 'Service')");
    } else {
        stmt.push_sql(" AND assumeNotNull(primaryEntityType) IN ('', 'OpenTelemetry', 'Service')");
    }
}

/// Builds a default facet key vector combining signal-specific prefix/suffix keys
/// with all `RESOURCE_FACET_CATALOG_KEYS`.
pub(super) fn build_default_facet_keys(prefix: &[&str], suffix: &[&str]) -> Vec<String> {
    let mut out =
        Vec::with_capacity(prefix.len() + RESOURCE_FACET_CATALOG_KEYS.len() + suffix.len());
    for k in prefix {
        out.push((*k).to_string());
    }
    for k in RESOURCE_FACET_CATALOG_KEYS {
        out.push((*k).to_string());
    }
    for k in suffix {
        out.push((*k).to_string());
    }
    out
}
