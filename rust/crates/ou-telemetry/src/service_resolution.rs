//! Which entity a resource's telemetry is filed under: the `primaryEntityId`
//! and `primaryEntityType` of every row, chosen as Node's ingest chooses them
//! (`OtelIngestBaseService.selectPrimaryEntity`), together with each resource's
//! retention overrides (`TelemetryRetentionConfig`) and fenced maintenance
//! (`lastSeenAt` + `oneuptime.label.*` promotion).
//!
//! Resolution order matches Node:
//! 1. RUM clients (a Browser/Mobile key or browser/mobile resource attributes)
//!    are filed under their `RumApplication` row (`RealUserMonitor`), never a
//!    backend `Service` or `Host`.
//! 2. Resources naming a service (`pinned_service_name`, `service.name`,
//!    `x-oneuptime-service-name`, or Docker/Podman container name) are filed
//!    under their `Service` row (`OpenTelemetry`), behind L1 + shared L2 caches
//!    (`service-resolution`).
//! 3. Non-service infrastructure resources are filed under their `KubernetesCluster`,
//!    `DockerHost`, `PodmanHost`, or `Host` row (with Node's `getNotAHostReason`
//!    phantom-host gates), inheriting that resource's retention overrides.
//! 4. Telemetry with no service or discoverable resource falls back to the
//!    project as `Unknown`.

use crate::auth::{TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType};
use crate::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use crate::otlp_codec::{AnyValue, KeyValue};
use async_trait::async_trait;
use axum::http::HeaderMap;
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_db_pg::{PgService, PgServiceConfig, Slug, SqlxPgExecutor};
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

/// `ServiceType.OpenTelemetry`: a row filed under a `Service`.
pub const SERVICE_ENTITY_TYPE: &str = "OpenTelemetry";
/// `ServiceType.Host`: a row filed under a `Host`.
pub const HOST_ENTITY_TYPE: &str = "Host";
/// `ServiceType.DockerHost`: a row filed under a `DockerHost`.
pub const DOCKER_HOST_ENTITY_TYPE: &str = "DockerHost";
/// `ServiceType.PodmanHost`: a row filed under a `PodmanHost`.
pub const PODMAN_HOST_ENTITY_TYPE: &str = "PodmanHost";
/// `ServiceType.KubernetesCluster`: a row filed under a `KubernetesCluster`.
pub const KUBERNETES_CLUSTER_ENTITY_TYPE: &str = "KubernetesCluster";
/// `ServiceType.ProxmoxCluster`: a row filed under a `ProxmoxCluster`.
pub const PROXMOX_CLUSTER_ENTITY_TYPE: &str = "ProxmoxCluster";
/// `ServiceType.OpenStackCloud`: a row filed under an `OpenStackCloud`.
pub const OPENSTACK_CLOUD_ENTITY_TYPE: &str = "OpenStackCloud";
/// `ServiceType.VMwareVCenter`: a row filed under a `VMwareVCenter`.
pub const VMWARE_VCENTER_ENTITY_TYPE: &str = "VMwareVCenter";
/// `ServiceType.CephCluster`: a row filed under a `CephCluster`.
pub const CEPH_CLUSTER_ENTITY_TYPE: &str = "CephCluster";
/// `ServiceType.StorageArray`: a row filed under a `StorageArray`.
pub const STORAGE_ARRAY_ENTITY_TYPE: &str = "StorageArray";
/// `ServiceType.XcpNgPool`: a row filed under an `XcpNgPool`.
pub const XCP_NG_POOL_ENTITY_TYPE: &str = "XcpNgPool";
/// `ServiceType.DockerSwarmCluster`: a row filed under a `DockerSwarmCluster`.
pub const DOCKER_SWARM_CLUSTER_ENTITY_TYPE: &str = "DockerSwarmCluster";
/// `ServiceType.ServerlessFunction`: a row filed under a `ServerlessFunction`.
pub const SERVERLESS_FUNCTION_ENTITY_TYPE: &str = "ServerlessFunction";
/// `ServiceType.CloudResource`: a row filed under a `CloudResource`.
pub const CLOUD_RESOURCE_ENTITY_TYPE: &str = "CloudResource";
/// `ServiceType.IoTFleet`: a row filed under an `IoTFleet`.
pub const IOT_FLEET_ENTITY_TYPE: &str = "IoTFleet";
/// `ServiceType.DatabaseServer`: a row filed under a `DatabaseServer`.
pub const DATABASE_SERVER_ENTITY_TYPE: &str = "DatabaseServer";
/// `ServiceType.RealUserMonitor`: a row filed under a `RumApplication`.
pub const RUM_APPLICATION_ENTITY_TYPE: &str = "RealUserMonitor";
/// `ServiceType.Unknown`: a row filed under its project.
pub const UNKNOWN_ENTITY_TYPE: &str = "Unknown";
/// Hardcoded fallback retention days (`HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS`).
pub const HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS: i64 = 15;
/// The header a sender names the service of a batch whose resources name none in.
pub const SERVICE_NAME_HEADER: &str = "x-oneuptime-service-name";
/// The resource attribute a public key's batch is stamped with: the kind of RUM client it is from.
pub const RUM_CLIENT_KIND_RESOURCE_ATTRIBUTE: &str = "oneuptime.rum.client.kind";
/// Resource-attribute prefix promoted to project Labels (`ONEUPTIME_LABEL_ATTRIBUTE_PREFIX`).
pub const ONEUPTIME_LABEL_ATTRIBUTE_PREFIX: &str = "oneuptime.label.";

/// The namespace of the shared cache's resolutions (Node's `GlobalCache` namespace).
pub const SERVICE_RESOLUTION_CACHE_NAMESPACE: &str = "service-resolution";
/// The namespace of the shared cache's non-service resource resolutions.
pub const RESOURCE_RESOLUTION_CACHE_NAMESPACE: &str = "resource-resolution";
/// `INSTANCE_RESIGHTING_WINDOW_MINUTES`: a serverless function's instance seen again
/// within this many minutes is not written again. Below the maintenance fence's 5
/// minutes, so every sighting the fence lets through moves `lastSeenAt` on; it holds back
/// only what a fence that lets more through would add (the shared cache unavailable, a
/// second replica). Far inside the stale threshold (`SERVERLESS_INSTANCE_STALE_MINUTES`,
/// at least 10), so it never ages a live instance out.
pub const SERVERLESS_INSTANCE_RESIGHTING_WINDOW_MINUTES: i32 = 4;

/// Maintenance fence TTL for per-entity `lastSeenAt` and label promotion (5 minutes).
const MAINTENANCE_FENCE_TTL: Duration = Duration::from_secs(5 * 60);
const MAINTENANCE_FENCE_MAX_ENTRIES: u64 = 20_000;
const MAX_LABEL_NAME_LENGTH: usize = 100;
/// How long a resolution is kept, in this process and in the shared cache.
pub const SERVICE_RESOLUTION_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
/// How many resolutions this process keeps.
pub const SERVICE_RESOLUTION_CACHE_MAX_ENTRIES: u64 = 20_000;
/// The namespace of the shared cache's Docker container names, by container id.
pub const DOCKER_CONTAINER_NAME_CACHE_NAMESPACE: &str = "docker-container-name";
/// The namespace of the shared cache's Podman container names, by container id.
pub const PODMAN_CONTAINER_NAME_CACHE_NAMESPACE: &str = "podman-container-name";
/// How long the shared cache keeps a container's name.
pub const CONTAINER_NAME_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long this process remembers a container's name.
const CONTAINER_NAME_MEMO_TTL: Duration = Duration::from_secs(60);
/// How many container names this process remembers.
const CONTAINER_NAME_MEMO_MAX_ENTRIES: u64 = 10_000;

/// The longest name a `Service` row holds (`ColumnLength.ShortText`), in UTF-16 units as
/// Node counts them.
pub const SERVICE_NAME_MAX_LENGTH: usize = 100;
/// The longest slug a `Service` row holds (`ColumnLength.Slug`).
const SERVICE_SLUG_MAX_LENGTH: usize = 100;
/// The colours a new service is given one of at random (`DISTINCT_COLORS`), as stored.
pub const SERVICE_COLORS: [&str; 10] = [
    "#6366f1", "#d97706", "#0d9488", "#ec4899", "#65a30d", "#0284c7", "#ef4444", "#a855f7",
    "#16a34a", "#d946ef",
];

const FIND_BY_TELEMETRY_NAME_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "Service" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("telemetryServiceName") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const FIND_BY_NAME_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "Service" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND "telemetryServiceName" IS NULL AND LOWER(name) = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_SQL: &str = r#"INSERT INTO "Service" ("projectId", name, slug, description, "telemetryServiceName", "serviceColor", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $2, $2, $4, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_HOST_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "Host" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("hostIdentifier") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_HOST_SQL: &str = r#"INSERT INTO "Host" ("projectId", name, slug, "hostIdentifier", "osType", "osVersion", "hostId", "hostType", "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, $8, $9, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_DOCKER_HOST_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "DockerHost" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("hostIdentifier") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_DOCKER_HOST_SQL: &str = r#"INSERT INTO "DockerHost" ("projectId", name, slug, "hostIdentifier", "osType", "osVersion", "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_PODMAN_HOST_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "PodmanHost" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("hostIdentifier") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_PODMAN_HOST_SQL: &str = r#"INSERT INTO "PodmanHost" ("projectId", name, slug, "hostIdentifier", "osType", "osVersion", "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_K8S_CLUSTER_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "KubernetesCluster" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("clusterIdentifier") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_K8S_CLUSTER_SQL: &str = r#"INSERT INTO "KubernetesCluster" ("projectId", name, slug, "clusterIdentifier", "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, $5, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_RUM_APP_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "RumApplication" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("appIdentifier") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_RUM_APP_SQL: &str = r#"INSERT INTO "RumApplication" ("projectId", name, slug, "appIdentifier", "clientType", "sdkLanguage", "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, $5, $6, $7, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_PROXMOX_CLUSTER_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "ProxmoxCluster" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER(name) = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_PROXMOX_CLUSTER_SQL: &str = r#"INSERT INTO "ProxmoxCluster" ("projectId", name, slug, "agentVersion", "otelCollectorStatus", "lastSeenAt", "agentLastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, 'connected', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_OPENSTACK_CLOUD_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "OpenStackCloud" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER(name) = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_OPENSTACK_CLOUD_SQL: &str = r#"INSERT INTO "OpenStackCloud" ("projectId", name, slug, "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_VMWARE_VCENTER_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "VMwareVCenter" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER(name) = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_VMWARE_VCENTER_SQL: &str = r#"INSERT INTO "VMwareVCenter" ("projectId", name, slug, "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_CEPH_CLUSTER_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "CephCluster" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER(name) = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_CEPH_CLUSTER_SQL: &str = r#"INSERT INTO "CephCluster" ("projectId", name, slug, "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_STORAGE_ARRAY_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "StorageArray" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND (LOWER(COALESCE("reportedName", name)) = $2 OR LOWER(name) = $2) ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_STORAGE_ARRAY_SQL: &str = r#"INSERT INTO "StorageArray" ("projectId", name, slug, "reportedName", "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, $5, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_XCP_NG_POOL_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "XcpNgPool" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("poolIdentifier") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_XCP_NG_POOL_SQL: &str = r#"INSERT INTO "XcpNgPool" ("projectId", name, slug, "poolIdentifier", "agentVersion", "otelCollectorStatus", "lastSeenAt", "agentLastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, $5, 'connected', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_DOCKER_SWARM_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "DockerSwarmCluster" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER(name) = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_DOCKER_SWARM_SQL: &str = r#"INSERT INTO "DockerSwarmCluster" ("projectId", name, slug, "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_SERVERLESS_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "ServerlessFunction" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("functionIdentifier") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_SERVERLESS_SQL: &str = r#"INSERT INTO "ServerlessFunction" ("projectId", name, slug, "functionIdentifier", "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, $5, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_CLOUD_RESOURCE_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "CloudResource" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("resourceIdentifier") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_CLOUD_RESOURCE_SQL: &str = r#"INSERT INTO "CloudResource" ("projectId", name, slug, "resourceIdentifier", "cloudResourceKind", "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, 'environment', $5, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_IOT_FLEET_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "IoTFleet" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER(name) = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_IOT_FLEET_SQL: &str = r#"INSERT INTO "IoTFleet" ("projectId", name, slug, "agentVersion", "otelCollectorStatus", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, 'connected', CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_DATABASE_SERVER_BY_ID_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "DatabaseServer" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND _id = $2::uuid LIMIT 1"#;
const FIND_DATABASE_SERVER_BY_IDENT_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "DatabaseServer" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("databaseIdentifier") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_DATABASE_SERVER_SQL: &str = r#"INSERT INTO "DatabaseServer" ("projectId", name, slug, "databaseIdentifier", "dbSystem", "discoverySource", "agentVersion", "otelCollectorStatus", "collectorLastSeenAt", "lastSeenAt", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, $5, 'collector', $6, 'connected', CURRENT_TIMESTAMP, CURRENT_TIMESTAMP, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const TOUCH_SERVICE_LAST_SEEN_SQL: &str = r#"UPDATE "Service" SET "lastSeenAt" = CURRENT_TIMESTAMP WHERE _id = $1::uuid AND "deletedAt" IS NULL"#;
const FIND_LABEL_BY_NAME_SQL: &str = r#"SELECT _id::text FROM "Label" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER(name) = LOWER($2) ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_LABEL_SQL: &str = r#"INSERT INTO "Label" ("projectId", name, slug, color, version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, 1, 'System') RETURNING _id::text"#;

/// Telemetry signal pillar used for per-pillar retention lookup (`TelemetryPillar`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TelemetryPillar {
    /// Logs pillar (`logs`, supports `bySeverity`).
    Logs,
    /// Traces pillar (`traces`, supports `byStatus`).
    Traces,
    /// Metrics pillar (`metrics`).
    Metrics,
    /// Profiles pillar (`profiles`).
    Profiles,
    /// Security events pillar (`securityEvents`).
    SecurityEvents,
}

impl TelemetryPillar {
    /// JSON key inside `telemetryRetentionConfig`.
    pub fn config_key(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Traces => "traces",
            Self::Metrics => "metrics",
            Self::Profiles => "profiles",
            Self::SecurityEvents => "securityEvents",
        }
    }
}

fn pick_positive_days(val: Option<&Value>) -> Option<i64> {
    let n = val?.as_i64().or_else(|| {
        val?.as_f64()
            .filter(|f| f.is_finite() && *f > 0.0)
            .map(|f| f as i64)
    })?;
    (n > 0).then_some(n)
}

fn retention_bucket_days(
    config: Option<&Value>,
    pillar: TelemetryPillar,
    bucket_key: Option<&str>,
) -> Option<i64> {
    let bucket = bucket_key.filter(|b| !b.is_empty())?;
    let pillar_obj = config?.as_object()?.get(pillar.config_key())?.as_object()?;
    let map = match pillar {
        TelemetryPillar::Logs => pillar_obj.get("bySeverity")?.as_object()?,
        TelemetryPillar::Traces => pillar_obj.get("byStatus")?.as_object()?,
        _ => return None,
    };
    pick_positive_days(map.get(bucket))
}

fn retention_pillar_default_days(config: Option<&Value>, pillar: TelemetryPillar) -> Option<i64> {
    let pillar_obj = config?.as_object()?.get(pillar.config_key())?.as_object()?;
    pick_positive_days(pillar_obj.get("default"))
}

/// Resolves telemetry retention in days matching Node's `resolveTelemetryRetentionInDays`
/// (`TelemetryRetentionConfig.ts`), narrowest-first:
/// 1. `resource[pillar].bySeverity/byStatus[bucket]`
/// 2. `resource[pillar].default`
/// 3. `resource.retainTelemetryDataForDays`
/// 4. `project[pillar].bySeverity/byStatus[bucket]`
/// 5. `project[pillar].default`
/// 6. `project.defaultTelemetryRetentionInDays`
/// 7. `HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS` (15)
///
/// Finally clamped to `max_retention_days` when positive.
pub fn resolve_telemetry_retention_days(
    pillar: TelemetryPillar,
    bucket_key: Option<&str>,
    resource_config: Option<&Value>,
    resource_retention_days: Option<i64>,
    project_config: Option<&Value>,
    project_retention_days: Option<i64>,
    max_retention_days: Option<i64>,
) -> i64 {
    let candidates = [
        retention_bucket_days(resource_config, pillar, bucket_key),
        retention_pillar_default_days(resource_config, pillar),
        resource_retention_days.filter(|&d| d > 0),
        retention_bucket_days(project_config, pillar, bucket_key),
        retention_pillar_default_days(project_config, pillar),
        project_retention_days.filter(|&d| d > 0),
    ];
    let resolved = candidates
        .into_iter()
        .flatten()
        .next()
        .unwrap_or(HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS);
    match max_retention_days.filter(|&m| m > 0) {
        Some(max) => resolved.min(max),
        None => resolved,
    }
}

/// Maps a log severity text/number to Node's `LogSeverity` bucket key for `bySeverity`.
pub fn log_severity_retention_bucket(severity_text: &str, severity_number: i32) -> &'static str {
    let upper = severity_text.trim().to_ascii_uppercase();
    if upper.starts_with("FATAL") || upper == "CRITICAL" || severity_number >= 21 {
        "Fatal"
    } else if upper.starts_with("ERR") || severity_number >= 17 {
        "Error"
    } else if upper.starts_with("WARN") || severity_number >= 13 {
        "Warning"
    } else if upper.starts_with("INFO") || severity_number >= 9 {
        "Information"
    } else if upper.starts_with("DEBUG") || severity_number >= 5 {
        "Debug"
    } else if upper.starts_with("TRACE") || severity_number >= 1 {
        "Trace"
    } else {
        "Unspecified"
    }
}

/// Maps an OTLP span status code (`0=Unset, 1=Ok, 2=Error`) to Node's `SpanStatus` bucket key.
pub fn span_status_retention_bucket(status_code: i32) -> &'static str {
    match status_code {
        1 => "Ok",
        2 => "Error",
        _ => "Unset",
    }
}

/// Resolved entity together with any per-service / per-resource retention overrides.
#[derive(Debug, Clone, PartialEq)]
pub struct ResolvedPrimaryEntity {
    /// Primary entity id and type (`ServiceType`).
    pub entity: PrimaryEntity,
    /// Human-readable name / identifier of the resolved entity (for `oneuptime.*.name` stamps).
    pub entity_name: Option<String>,
    /// Optional flat retention override on the Service / Host / Cluster / RumApplication row.
    pub retain_telemetry_data_for_days: Option<i64>,
    /// Optional per-pillar / per-severity / per-status JSON retention config.
    pub telemetry_retention_config: Option<Value>,
    /// Every infrastructure resource the resource's attributes name, found or created and
    /// kept connected, by kind: its row id (Node's `autoDiscover*` results, which the
    /// inventory writers key their rows on). Empty for RUM clients.
    pub infra_ids: std::collections::BTreeMap<NonServiceResourceKind, String>,
}

/// Non-service resource kinds auto-discovered from OTLP resource attributes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum NonServiceResourceKind {
    /// Infrastructure Host (`"Host"`).
    Host,
    /// Docker Host (`"DockerHost"`).
    DockerHost,
    /// Podman Host (`"PodmanHost"`).
    PodmanHost,
    /// Kubernetes Cluster (`"KubernetesCluster"`).
    KubernetesCluster,
    /// Browser or Mobile RUM Application (`"RumApplication"`).
    RumApplication,
    /// Proxmox VE Cluster (`"ProxmoxCluster"`).
    ProxmoxCluster,
    /// OpenStack Cloud (`"OpenStackCloud"`).
    OpenStackCloud,
    /// VMware vCenter (`"VMwareVCenter"`).
    VMwareVCenter,
    /// Ceph Cluster (`"CephCluster"`).
    CephCluster,
    /// Storage Array (`"StorageArray"`).
    StorageArray,
    /// XCP-ng Pool (`"XcpNgPool"`).
    XcpNgPool,
    /// Docker Swarm Cluster (`"DockerSwarmCluster"`).
    DockerSwarmCluster,
    /// Serverless Function (`"ServerlessFunction"`).
    ServerlessFunction,
    /// Cloud Resource (`"CloudResource"`).
    CloudResource,
    /// IoT Fleet (`"IoTFleet"`).
    IoTFleet,
    /// Database Server (`"DatabaseServer"`).
    DatabaseServer,
}

impl NonServiceResourceKind {
    /// `ServiceType` string stored in `primaryEntityType`.
    pub fn entity_type(self) -> &'static str {
        match self {
            Self::Host => HOST_ENTITY_TYPE,
            Self::DockerHost => DOCKER_HOST_ENTITY_TYPE,
            Self::PodmanHost => PODMAN_HOST_ENTITY_TYPE,
            Self::KubernetesCluster => KUBERNETES_CLUSTER_ENTITY_TYPE,
            Self::RumApplication => RUM_APPLICATION_ENTITY_TYPE,
            Self::ProxmoxCluster => PROXMOX_CLUSTER_ENTITY_TYPE,
            Self::OpenStackCloud => OPENSTACK_CLOUD_ENTITY_TYPE,
            Self::VMwareVCenter => VMWARE_VCENTER_ENTITY_TYPE,
            Self::CephCluster => CEPH_CLUSTER_ENTITY_TYPE,
            Self::StorageArray => STORAGE_ARRAY_ENTITY_TYPE,
            Self::XcpNgPool => XCP_NG_POOL_ENTITY_TYPE,
            Self::DockerSwarmCluster => DOCKER_SWARM_CLUSTER_ENTITY_TYPE,
            Self::ServerlessFunction => SERVERLESS_FUNCTION_ENTITY_TYPE,
            Self::CloudResource => CLOUD_RESOURCE_ENTITY_TYPE,
            Self::IoTFleet => IOT_FLEET_ENTITY_TYPE,
            Self::DatabaseServer => DATABASE_SERVER_ENTITY_TYPE,
        }
    }

    fn cache_prefix(self) -> &'static str {
        match self {
            Self::Host => "host",
            Self::DockerHost => "docker-host",
            Self::PodmanHost => "podman-host",
            Self::KubernetesCluster => "k8s-cluster",
            Self::RumApplication => "rum-app",
            Self::ProxmoxCluster => "proxmox-cluster",
            Self::OpenStackCloud => "openstack-cloud",
            Self::VMwareVCenter => "vmware-vcenter",
            Self::CephCluster => "ceph-cluster",
            Self::StorageArray => "storage-array",
            Self::XcpNgPool => "xcp-ng-pool",
            Self::DockerSwarmCluster => "docker-swarm-cluster",
            Self::ServerlessFunction => "serverless-function",
            Self::CloudResource => "cloud-resource",
            Self::IoTFleet => "iot-fleet",
            Self::DatabaseServer => "database-server",
        }
    }
}

/// Attributes needed to find or create a non-service resource row.
#[derive(Debug, Clone, Copy)]
pub struct NonServiceResourceSpec<'a> {
    /// Kind of resource to resolve.
    pub kind: NonServiceResourceKind,
    /// Canonical identifier (`host.name`, `k8s.cluster.name`, or RUM `service.name`).
    pub identifier: &'a str,
    /// Browser or Mobile client kind (for `RumApplication`).
    pub rum_client_kind: Option<RumClientKind>,
    /// `os.type` attribute.
    pub os_type: Option<&'a str>,
    /// `os.description` / `os.version` attribute.
    pub os_version: Option<&'a str>,
    /// `host.id` attribute.
    pub host_id: Option<&'a str>,
    /// `host.type` attribute.
    pub host_type: Option<&'a str>,
    /// `telemetry.sdk.language` attribute.
    pub sdk_language: Option<&'a str>,
    /// `oneuptime.agent.version` / `telemetry.sdk.version` attribute.
    pub agent_version: Option<&'a str>,
}

/// Managed / serverless `cloud.platform` values owned by CloudResource / ServerlessFunction,
/// never Host (`OtelIngestBaseService.autoDiscoverHost`).
const NON_HOST_CLOUD_PLATFORMS: [&str; 12] = [
    "aws_ecs",
    "aws_eks",
    "aws_lambda",
    "aws_app_runner",
    "gcp_cloud_run",
    "gcp_cloud_functions",
    "gcp_app_engine",
    "gcp_kubernetes_engine",
    "azure_aks",
    "azure_functions",
    "azure_container_apps",
    "azure_app_service",
];

/// Returns why a resource is NOT a Host's own telemetry (`HostResource.getNotAHostReason`),
/// or `None` when nothing rules it out.
pub fn not_a_host_reason(attributes: &[KeyValue]) -> Option<&'static str> {
    const K8S_KEYS: [&str; 7] = [
        "k8s.cluster.name",
        "k8s.namespace.name",
        "k8s.node.name",
        "k8s.node.uid",
        "k8s.pod.name",
        "k8s.pod.uid",
        "k8s.deployment.name",
    ];
    if K8S_KEYS
        .iter()
        .any(|k| string_attribute(attributes, k).is_some())
    {
        return Some("Kubernetes");
    }
    if string_attribute(attributes, "container.runtime").is_some() {
        return Some("ContainerEngine");
    }
    if string_attribute(attributes, "container.id").is_some() {
        return Some("Container");
    }
    if string_attribute(attributes, "telemetry.sdk.name").is_some()
        || string_attribute(attributes, "telemetry.sdk.language").is_some()
    {
        return Some("Application");
    }
    if let Some(platform) = string_attribute(attributes, "cloud.platform") {
        let lower = platform.to_ascii_lowercase();
        if NON_HOST_CLOUD_PLATFORMS.contains(&lower.as_str()) {
            return Some("ManagedPlatform");
        }
    }
    if string_attribute(attributes, "faas.name").is_some() {
        return Some("Serverless");
    }
    None
}

/// Extracts `oneuptime.label.<dimension>=<value>` resource attributes into
/// `<dimension>:<value>` project label names (`OneuptimeLabel.extractOneuptimeLabelNames`).
pub fn extract_oneuptime_label_names(attributes: &[KeyValue]) -> Vec<String> {
    let mut out = Vec::new();
    for kv in attributes {
        let Some(rest) = kv.key.strip_prefix(ONEUPTIME_LABEL_ATTRIBUTE_PREFIX) else {
            continue;
        };
        let dimension = js_trim(rest);
        if dimension.is_empty() {
            continue;
        }
        let AnyValue::String(raw_val) = &kv.value else {
            continue;
        };
        let value = js_trim(raw_val);
        if value.is_empty() {
            continue;
        }
        let name: String = format!("{dimension}:{value}")
            .chars()
            .take(MAX_LABEL_NAME_LENGTH)
            .collect();
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

/// The entity a resource's rows are filed under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimaryEntity {
    /// `primaryEntityId`: the `Service` row's id, or the project's.
    pub id: String,
    /// `primaryEntityType`: `OpenTelemetry` or `Unknown`.
    pub entity_type: &'static str,
}

/// The kind of RUM client a batch is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RumClientKind {
    /// A web page.
    Browser,
    /// A mobile app.
    Mobile,
}

impl RumClientKind {
    /// The kind of client a key's batches are from: a Browser key's its page's, a Mobile
    /// key's its app's, whatever the batch says; `None` for a server key.
    pub fn of_key(key_type: TelemetryIngestionKeyType) -> Option<Self> {
        match key_type {
            TelemetryIngestionKeyType::Browser => Some(Self::Browser),
            TelemetryIngestionKeyType::Mobile => Some(Self::Mobile),
            TelemetryIngestionKeyType::Server => None,
        }
    }
}

/// What a request says about the service its resources are from, past the resources.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestFiling<'a> {
    /// The key's pinned service name, which every resource is filed under.
    pub pinned_service_name: Option<&'a str>,
    /// The kind of client a public key's batches are from.
    pub public_key_client: Option<RumClientKind>,
    /// The `x-oneuptime-service-name` header, as Node reads it.
    pub service_name_header: Option<&'a str>,
}

impl<'a> RequestFiling<'a> {
    /// The filing of a request made with `policy`'s key and `service_name_header`.
    pub fn new(
        policy: &'a TelemetryIngestionKeyPolicy,
        service_name_header: Option<&'a str>,
    ) -> Self {
        Self {
            pinned_service_name: policy.pinned_service_name.as_deref(),
            public_key_client: RumClientKind::of_key(policy.key_type),
            service_name_header,
        }
    }
}

/// The `x-oneuptime-service-name` header as Node reads it: each of its values as Latin-1
/// text, joined with `, ` as Node's HTTP/1 and HTTP/2 servers join a repeated header.
pub fn service_name_header(headers: &HeaderMap) -> Option<String> {
    let values: Vec<String> = headers
        .get_all(SERVICE_NAME_HEADER)
        .iter()
        .map(|value| value.as_bytes().iter().copied().map(char::from).collect())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// What Node keeps of a `Service` row to file telemetry under it (its `ServiceResolution`),
/// in the shape both releases keep it in the shared cache.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceResolution {
    /// The `Service` row's id.
    pub service_id: String,
    /// The service's own retention, in days.
    #[serde(default)]
    pub retain_telemetry_data_for_days: Option<i64>,
    /// The service's own per-signal retention.
    #[serde(default)]
    pub telemetry_retention_config: Option<Value>,
}

/// Why a resource could not be filed under its service.
#[derive(Debug, Error)]
pub enum ServiceResolutionError {
    /// The store refused, or could not be reached.
    #[error("the service store failed: {0}")]
    Store(String),
    /// The service could be neither created nor found.
    #[error("Failed to create or find service: {0}")]
    NotFound(String),
}

/// Where a project's `Service` rows are found and created.
#[async_trait]
pub trait TelemetryServiceStore: Send + Sync {
    /// The project's service named `service_name`, as Node's `findServiceByTelemetryName`
    /// finds it: the oldest whose telemetry name is that name, case and surrounding white
    /// space aside, else the oldest with no telemetry name whose name is.
    async fn find_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError>;

    /// A new service named `service_name` in the project, as Node's ingest creates one.
    async fn create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError>;

    /// Finds or creates a non-service resource (`Host`, `DockerHost`, `PodmanHost`,
    /// `KubernetesCluster`, `RumApplication`) and returns its id & retention overrides.
    async fn find_or_create_resource(
        &self,
        _project_id: &str,
        _spec: &NonServiceResourceSpec<'_>,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        Ok(None)
    }

    /// Best-effort fenced maintenance for a resolved `Service` row: updates `lastSeenAt`
    /// and promotes `oneuptime.label.*` attributes into project `Label` / `ServiceLabel` rows.
    async fn touch_service_maintenance(
        &self,
        _project_id: &str,
        _service_id: &str,
        _labels: &[String],
    ) {
    }

    /// Best-effort fenced maintenance for a resolved non-service resource row: updates
    /// `lastSeenAt`, RUM `<signal>LastReceivedAt`, and promotes `oneuptime.label.*` labels.
    async fn touch_resource_maintenance(
        &self,
        _project_id: &str,
        _kind: NonServiceResourceKind,
        _resource_id: &str,
        _labels: &[String],
        _signal: Option<TelemetryPillar>,
    ) {
    }

    /// Best-effort catalog indexing for ingested metric names, metadata, and services
    /// (`TelemetryUtil.indexMetricNameServiceNameMap`).
    async fn index_metrics(&self, _project_id: &str, _metrics: &[MetricTypeEntry]) {}

    /// Best-effort: a serverless function's instance was seen now
    /// (`ServerlessFunctionInstanceService.recordInstance`).
    async fn record_serverless_instance(
        &self,
        _project_id: &str,
        _serverless_function_id: &str,
        _instance_name: &str,
    ) {
    }

    /// Underlying PostgreSQL pool when this store is backed by PostgreSQL.
    fn pg_pool(&self) -> Option<&PgPool> {
        None
    }
}

/// The `Service` (and non-service resource) store in OneUptime's Postgres database.
#[derive(Clone)]
pub struct PgTelemetryServiceStore {
    pool: PgPool,
    pg_service: Arc<PgService>,
    valkey: Option<Arc<ValkeyCacheBackend>>,
}

impl std::fmt::Debug for PgTelemetryServiceStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgTelemetryServiceStore")
            .field("has_valkey", &self.valkey.is_some())
            .finish_non_exhaustive()
    }
}

impl PgTelemetryServiceStore {
    /// A store over `pool`.
    pub fn new(pool: PgPool) -> Self {
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        Self {
            pool,
            pg_service,
            valkey: None,
        }
    }

    /// Attaches a Valkey backend for distributed metric-catalog fencing and
    /// catalog-generation cache invalidation.
    pub fn with_valkey(mut self, valkey: Option<Arc<ValkeyCacheBackend>>) -> Self {
        self.valkey = valkey;
        self
    }

    async fn ensure_label_ids(&self, project_id: &str, labels: &[String]) -> Vec<String> {
        let mut ids = Vec::new();
        for name in labels {
            let found: Option<String> = sqlx::query_scalar(FIND_LABEL_BY_NAME_SQL)
                .bind(project_id)
                .bind(name)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
            if let Some(id) = found {
                ids.push(id);
                continue;
            }
            let slug = Slug::get_slug(name, Some(SERVICE_SLUG_MAX_LENGTH));
            let color = SERVICE_COLORS[rand::thread_rng().gen_range(0..SERVICE_COLORS.len())];
            match sqlx::query_scalar::<_, String>(CREATE_LABEL_SQL)
                .bind(project_id)
                .bind(name)
                .bind(slug)
                .bind(color)
                .fetch_one(&self.pool)
                .await
            {
                Ok(id) => ids.push(id),
                Err(_) => {
                    if let Ok(Some(id)) = sqlx::query_scalar::<_, String>(FIND_LABEL_BY_NAME_SQL)
                        .bind(project_id)
                        .bind(name)
                        .fetch_optional(&self.pool)
                        .await
                    {
                        ids.push(id);
                    }
                }
            }
        }
        ids
    }
}

type ServiceRow = (String, Option<i32>, Option<Value>);

fn resolution_of((service_id, retain, config): ServiceRow) -> ServiceResolution {
    ServiceResolution {
        service_id,
        retain_telemetry_data_for_days: retain.map(i64::from),
        telemetry_retention_config: config,
    }
}

fn store_error(err: sqlx::Error) -> ServiceResolutionError {
    ServiceResolutionError::Store(err.to_string())
}

#[async_trait]
impl TelemetryServiceStore for PgTelemetryServiceStore {
    async fn record_serverless_instance(
        &self,
        project_id: &str,
        serverless_function_id: &str,
        instance_name: &str,
    ) {
        // A row seen again within the resighting window is not written again.
        let result = sqlx::query(
            r#"INSERT INTO "ServerlessFunctionInstance" AS i
                 ("projectId", "serverlessFunctionId", "instanceName", "lastSeenAt",
                  "version", "createdByActorType")
               VALUES ($1::uuid, $2::uuid, $3, now(), 1, 'System')
               ON CONFLICT ("projectId", "serverlessFunctionId", "instanceName")
               DO UPDATE SET "lastSeenAt" = EXCLUDED."lastSeenAt",
                 "updatedAt" = now(),
                 "version" = i."version" + 1
               WHERE i."lastSeenAt" < EXCLUDED."lastSeenAt" - make_interval(mins => $4::int)"#,
        )
        .bind(project_id)
        .bind(serverless_function_id)
        .bind(crate::inventory::short_text(instance_name))
        .bind(SERVERLESS_INSTANCE_RESIGHTING_WINDOW_MINUTES)
        .execute(&self.pool)
        .await;
        if let Err(err) = result {
            tracing::warn!(
                error = %err,
                "ServerlessFunctionInstanceService.recordInstance failed"
            );
        }
    }

    async fn find_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        // `QueryHelper.findWithSameText`: the column, lower-cased, against the name lower-cased
        // and trimmed.
        let same_text = same_text(service_name);
        for sql in [FIND_BY_TELEMETRY_NAME_SQL, FIND_BY_NAME_SQL] {
            let row: Option<ServiceRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(project_id)
                .bind(&same_text)
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            if let Some(row) = row {
                return Ok(Some(resolution_of(row)));
            }
        }
        Ok(None)
    }

    async fn create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        // `checkMaxLengthOfFields`: Node refuses a name its column cannot hold, counted in
        // UTF-16 units.
        if service_name.encode_utf16().count() > SERVICE_NAME_MAX_LENGTH {
            return Err(ServiceResolutionError::Store(format!(
                "name length cannot be more than {SERVICE_NAME_MAX_LENGTH} characters"
            )));
        }
        // `generateSlug`: a name of white space alone is slugged from a random name.
        let slug_source = if js_trim(service_name).is_empty() {
            random_name()
        } else {
            service_name.to_string()
        };
        let slug = Slug::get_slug(&slug_source, Some(SERVICE_SLUG_MAX_LENGTH));
        let color = SERVICE_COLORS[rand::thread_rng().gen_range(0..SERVICE_COLORS.len())];
        let row: ServiceRow = sqlx::query_as(CREATE_SQL)
            .bind(project_id)
            .bind(service_name)
            .bind(slug)
            .bind(color)
            .fetch_one(&self.pool)
            .await
            .map_err(store_error)?;
        Ok(resolution_of(row))
    }

    async fn find_or_create_resource(
        &self,
        project_id: &str,
        spec: &NonServiceResourceSpec<'_>,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        let identifier: String = js_trim(spec.identifier)
            .chars()
            .take(SERVICE_NAME_MAX_LENGTH)
            .collect();
        if identifier.is_empty() {
            return Ok(None);
        }
        let lookup_key = same_text(&identifier);
        if spec.kind == NonServiceResourceKind::DatabaseServer
            && uuid::Uuid::parse_str(&identifier).is_ok()
        {
            if let Some(row) = sqlx::query_as::<_, ServiceRow>(FIND_DATABASE_SERVER_BY_ID_SQL)
                .bind(project_id)
                .bind(&identifier)
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?
            {
                return Ok(Some(resolution_of(row)));
            }
        }
        let find_sql = match spec.kind {
            NonServiceResourceKind::Host => FIND_HOST_SQL,
            NonServiceResourceKind::DockerHost => FIND_DOCKER_HOST_SQL,
            NonServiceResourceKind::PodmanHost => FIND_PODMAN_HOST_SQL,
            NonServiceResourceKind::KubernetesCluster => FIND_K8S_CLUSTER_SQL,
            NonServiceResourceKind::RumApplication => FIND_RUM_APP_SQL,
            NonServiceResourceKind::ProxmoxCluster => FIND_PROXMOX_CLUSTER_SQL,
            NonServiceResourceKind::OpenStackCloud => FIND_OPENSTACK_CLOUD_SQL,
            NonServiceResourceKind::VMwareVCenter => FIND_VMWARE_VCENTER_SQL,
            NonServiceResourceKind::CephCluster => FIND_CEPH_CLUSTER_SQL,
            NonServiceResourceKind::StorageArray => FIND_STORAGE_ARRAY_SQL,
            NonServiceResourceKind::XcpNgPool => FIND_XCP_NG_POOL_SQL,
            NonServiceResourceKind::DockerSwarmCluster => FIND_DOCKER_SWARM_SQL,
            NonServiceResourceKind::ServerlessFunction => FIND_SERVERLESS_SQL,
            NonServiceResourceKind::CloudResource => FIND_CLOUD_RESOURCE_SQL,
            NonServiceResourceKind::IoTFleet => FIND_IOT_FLEET_SQL,
            NonServiceResourceKind::DatabaseServer => FIND_DATABASE_SERVER_BY_IDENT_SQL,
        };
        if let Some(row) = sqlx::query_as::<_, ServiceRow>(sqlx::AssertSqlSafe(find_sql))
            .bind(project_id)
            .bind(&lookup_key)
            .fetch_optional(&self.pool)
            .await
            .map_err(store_error)?
        {
            return Ok(Some(resolution_of(row)));
        }

        let slug = Slug::get_slug(&identifier, Some(SERVICE_SLUG_MAX_LENGTH));
        let clamp100 = |s: Option<&str>| -> Option<String> {
            s.map(|v| js_trim(v).chars().take(100).collect::<String>())
                .filter(|v| !v.is_empty())
        };
        let clamp500 = |s: Option<&str>| -> Option<String> {
            s.map(|v| js_trim(v).chars().take(500).collect::<String>())
                .filter(|v| !v.is_empty())
        };

        let created: Result<ServiceRow, sqlx::Error> = match spec.kind {
            NonServiceResourceKind::Host => {
                sqlx::query_as(CREATE_HOST_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(&identifier)
                    .bind(clamp100(spec.os_type))
                    .bind(clamp500(spec.os_version))
                    .bind(clamp100(spec.host_id))
                    .bind(clamp100(spec.host_type))
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::DockerHost => {
                sqlx::query_as(CREATE_DOCKER_HOST_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(&identifier)
                    .bind(clamp100(spec.os_type))
                    .bind(clamp500(spec.os_version))
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::PodmanHost => {
                sqlx::query_as(CREATE_PODMAN_HOST_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(&identifier)
                    .bind(clamp100(spec.os_type))
                    .bind(clamp500(spec.os_version))
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::KubernetesCluster => {
                sqlx::query_as(CREATE_K8S_CLUSTER_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(&identifier)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::RumApplication => {
                let client_type = match spec.rum_client_kind {
                    Some(RumClientKind::Mobile) => "mobile",
                    Some(RumClientKind::Browser) | None => "browser",
                };
                sqlx::query_as(CREATE_RUM_APP_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(&identifier)
                    .bind(client_type)
                    .bind(clamp100(spec.sdk_language))
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::ProxmoxCluster => {
                sqlx::query_as(CREATE_PROXMOX_CLUSTER_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::OpenStackCloud => {
                sqlx::query_as(CREATE_OPENSTACK_CLOUD_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::VMwareVCenter => {
                sqlx::query_as(CREATE_VMWARE_VCENTER_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::CephCluster => {
                sqlx::query_as(CREATE_CEPH_CLUSTER_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::StorageArray => {
                sqlx::query_as(CREATE_STORAGE_ARRAY_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(&identifier)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::XcpNgPool => {
                sqlx::query_as(CREATE_XCP_NG_POOL_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(&identifier)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::DockerSwarmCluster => {
                sqlx::query_as(CREATE_DOCKER_SWARM_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::ServerlessFunction => {
                sqlx::query_as(CREATE_SERVERLESS_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(&identifier)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::CloudResource => {
                sqlx::query_as(CREATE_CLOUD_RESOURCE_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(&identifier)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::IoTFleet => {
                sqlx::query_as(CREATE_IOT_FLEET_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
            NonServiceResourceKind::DatabaseServer => {
                if uuid::Uuid::parse_str(&identifier).is_ok() {
                    // An explicit `oneuptime.database.server.id` that doesn't exist is never
                    // fabricated into a bogus row keyed by UUID.
                    return Ok(None);
                }
                let db_system = clamp100(spec.host_type).unwrap_or_else(|| "other".to_string());
                sqlx::query_as(CREATE_DATABASE_SERVER_SQL)
                    .bind(project_id)
                    .bind(&identifier)
                    .bind(&slug)
                    .bind(&identifier)
                    .bind(db_system)
                    .bind(clamp100(spec.agent_version))
                    .fetch_one(&self.pool)
                    .await
            }
        };

        match created {
            Ok(row) => Ok(Some(resolution_of(row))),
            Err(_) => {
                // Race with another replica creating the same resource: re-select.
                let found: Option<ServiceRow> = sqlx::query_as(sqlx::AssertSqlSafe(find_sql))
                    .bind(project_id)
                    .bind(&lookup_key)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(store_error)?;
                Ok(found.map(resolution_of))
            }
        }
    }

    async fn touch_service_maintenance(
        &self,
        project_id: &str,
        service_id: &str,
        labels: &[String],
    ) {
        if let Err(err) = sqlx::query(TOUCH_SERVICE_LAST_SEEN_SQL)
            .bind(service_id)
            .execute(&self.pool)
            .await
        {
            tracing::debug!(service_id, error = %err, "Service lastSeenAt update failed");
        }
        if labels.is_empty() {
            return;
        }
        for label_id in self.ensure_label_ids(project_id, labels).await {
            let _ = sqlx::query(
                r#"INSERT INTO "ServiceLabel" ("serviceId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#,
            )
            .bind(service_id)
            .bind(&label_id)
            .execute(&self.pool)
            .await;
        }
    }

    async fn touch_resource_maintenance(
        &self,
        project_id: &str,
        kind: NonServiceResourceKind,
        resource_id: &str,
        labels: &[String],
        signal: Option<TelemetryPillar>,
    ) {
        let touch_sql = match (kind, signal) {
            (NonServiceResourceKind::Host, _) => {
                r#"UPDATE "Host" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::DockerHost, _) => {
                r#"UPDATE "DockerHost" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::PodmanHost, _) => {
                r#"UPDATE "PodmanHost" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::KubernetesCluster, _) => {
                r#"UPDATE "KubernetesCluster" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::ProxmoxCluster, _) => {
                r#"UPDATE "ProxmoxCluster" SET "lastSeenAt" = CURRENT_TIMESTAMP, "agentLastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::OpenStackCloud, _) => {
                r#"UPDATE "OpenStackCloud" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::VMwareVCenter, _) => {
                r#"UPDATE "VMwareVCenter" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::CephCluster, _) => {
                r#"UPDATE "CephCluster" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::StorageArray, _) => {
                r#"UPDATE "StorageArray" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::XcpNgPool, _) => {
                r#"UPDATE "XcpNgPool" SET "lastSeenAt" = CURRENT_TIMESTAMP, "agentLastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::DockerSwarmCluster, _) => {
                r#"UPDATE "DockerSwarmCluster" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::ServerlessFunction, _) => {
                r#"UPDATE "ServerlessFunction" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::CloudResource, _) => {
                r#"UPDATE "CloudResource" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::IoTFleet, _) => {
                r#"UPDATE "IoTFleet" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::DatabaseServer, _) => {
                r#"UPDATE "DatabaseServer" SET "lastSeenAt" = CURRENT_TIMESTAMP, "collectorLastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::RumApplication, Some(TelemetryPillar::Logs)) => {
                r#"UPDATE "RumApplication" SET "lastSeenAt" = CURRENT_TIMESTAMP, "logsLastReceivedAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::RumApplication, Some(TelemetryPillar::Traces)) => {
                r#"UPDATE "RumApplication" SET "lastSeenAt" = CURRENT_TIMESTAMP, "tracesLastReceivedAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::RumApplication, Some(TelemetryPillar::Metrics)) => {
                r#"UPDATE "RumApplication" SET "lastSeenAt" = CURRENT_TIMESTAMP, "metricsLastReceivedAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
            (NonServiceResourceKind::RumApplication, _) => {
                r#"UPDATE "RumApplication" SET "lastSeenAt" = CURRENT_TIMESTAMP, "otelCollectorStatus" = 'connected' WHERE _id = $1::uuid AND "deletedAt" IS NULL"#
            }
        };
        let _ = sqlx::query(sqlx::AssertSqlSafe(touch_sql))
            .bind(resource_id)
            .execute(&self.pool)
            .await;

        if labels.is_empty() {
            return;
        }
        let join_sql = match kind {
            NonServiceResourceKind::Host => {
                r#"INSERT INTO "HostLabel" ("hostId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::DockerHost => {
                r#"INSERT INTO "DockerHostLabel" ("dockerHostId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::PodmanHost => {
                r#"INSERT INTO "PodmanHostLabel" ("podmanHostId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::KubernetesCluster => {
                r#"INSERT INTO "KubernetesClusterLabel" ("kubernetesClusterId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::RumApplication => {
                r#"INSERT INTO "RumApplicationLabel" ("rumApplicationId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::ProxmoxCluster => {
                r#"INSERT INTO "ProxmoxClusterLabel" ("proxmoxClusterId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::OpenStackCloud => {
                r#"INSERT INTO "OpenStackCloudLabel" ("openStackCloudId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::VMwareVCenter => {
                r#"INSERT INTO "VMwareVCenterLabel" ("vmwareVCenterId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::CephCluster => {
                r#"INSERT INTO "CephClusterLabel" ("cephClusterId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::StorageArray => {
                r#"INSERT INTO "StorageArrayLabel" ("storageArrayId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::XcpNgPool => {
                r#"INSERT INTO "XcpNgPoolLabel" ("xcpNgPoolId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::DockerSwarmCluster => {
                r#"INSERT INTO "DockerSwarmClusterLabel" ("dockerSwarmClusterId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::ServerlessFunction => {
                r#"INSERT INTO "ServerlessFunctionLabel" ("serverlessFunctionId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::CloudResource => {
                r#"INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::IoTFleet => {
                r#"INSERT INTO "IoTFleetLabel" ("iotFleetId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
            NonServiceResourceKind::DatabaseServer => {
                r#"INSERT INTO "DatabaseServerLabel" ("databaseServerId", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
            }
        };
        for label_id in self.ensure_label_ids(project_id, labels).await {
            let _ = sqlx::query(sqlx::AssertSqlSafe(join_sql))
                .bind(resource_id)
                .bind(&label_id)
                .execute(&self.pool)
                .await;
        }
    }

    async fn index_metrics(&self, project_id: &str, metrics: &[MetricTypeEntry]) {
        if metrics.is_empty() {
            return;
        }
        index_metric_name_service_name_map(
            &self.pool,
            &self.pg_service,
            self.valkey.as_deref(),
            project_id,
            metrics,
        )
        .await;
    }

    fn pg_pool(&self) -> Option<&PgPool> {
        Some(&self.pool)
    }
}

/// Files each resource's telemetry under its entity, finding or creating its service
/// or non-service resource (`Host`, `DockerHost`, `PodmanHost`, `KubernetesCluster`,
/// `RumApplication`) with retention overrides and fenced maintenance.
pub struct TelemetryServiceResolver {
    store: Arc<dyn TelemetryServiceStore>,
    shared: Arc<dyn CacheBackend>,
    resolutions: LocalCacheBackend,
    resource_resolutions: LocalCacheBackend,
    container_names: LocalCacheBackend,
    maintenance_fences: LocalCacheBackend,
}

impl std::fmt::Debug for TelemetryServiceResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryServiceResolver")
            .field("resolutions", &self.resolutions)
            .field("resource_resolutions", &self.resource_resolutions)
            .field("container_names", &self.container_names)
            .finish()
    }
}

/// The container runtimes whose containers are services of their own.
#[derive(Debug, Clone, Copy)]
enum ContainerRuntime {
    Docker,
    Podman,
}

impl ContainerRuntime {
    fn name(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }

    fn cache_namespace(self) -> &'static str {
        match self {
            Self::Docker => DOCKER_CONTAINER_NAME_CACHE_NAMESPACE,
            Self::Podman => PODMAN_CONTAINER_NAME_CACHE_NAMESPACE,
        }
    }

    /// Whether a resource says it is from this runtime's container.
    fn runs(self, attributes: &[KeyValue]) -> bool {
        attributes.iter().any(|kv| {
            kv.key == "container.runtime"
                && matches!(&kv.value, AnyValue::String(runtime) if runtime == self.name())
        })
    }
}

impl TelemetryServiceResolver {
    /// A resolver over `store`, sharing what it finds with other processes through `shared`.
    pub fn new(store: Arc<dyn TelemetryServiceStore>, shared: Arc<dyn CacheBackend>) -> Self {
        Self {
            store,
            shared,
            resolutions: LocalCacheBackend::new(SERVICE_RESOLUTION_CACHE_MAX_ENTRIES),
            resource_resolutions: LocalCacheBackend::new(SERVICE_RESOLUTION_CACHE_MAX_ENTRIES),
            container_names: LocalCacheBackend::new(CONTAINER_NAME_MEMO_MAX_ENTRIES),
            maintenance_fences: LocalCacheBackend::new(MAINTENANCE_FENCE_MAX_ENTRIES),
        }
    }

    /// The entity the rows of a resource with `attributes`, in a request filed as `filing`,
    /// are filed under.
    pub async fn primary_entity(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
    ) -> Result<PrimaryEntity, ServiceResolutionError> {
        self.resolve_primary_entity(project_id, attributes, filing, None)
            .await
            .map(|resolved| resolved.entity)
    }

    /// Indexes ingested metric names, metadata, and service associations in the
    /// PostgreSQL `MetricType` catalog (non-fatal best-effort).
    pub async fn index_metrics(&self, project_id: &str, metrics: &[MetricTypeEntry]) {
        if !metrics.is_empty() {
            self.store.index_metrics(project_id, metrics).await;
        }
    }

    /// Underlying PostgreSQL pool when backed by [`PgTelemetryServiceStore`].
    pub fn pg_pool(&self) -> Option<&PgPool> {
        self.store.pg_pool()
    }

    /// Finds or auto-creates a non-service infrastructure resource via L1/L2 cache + store.
    pub async fn resolve_or_discover_resource(
        &self,
        project_id: &str,
        spec: &NonServiceResourceSpec<'_>,
    ) -> Option<ServiceResolution> {
        self.resolve_non_service_resource(project_id, spec).await
    }

    /// Promotes `oneuptime.label.*` labels onto an already-discovered resource row.
    pub async fn touch_discovered_resource_labels(
        &self,
        project_id: &str,
        kind: NonServiceResourceKind,
        resource_id: &str,
        labels: &[String],
    ) {
        if labels.is_empty() {
            return;
        }
        if self
            .claim_maintenance_fence(kind.cache_prefix(), resource_id, Some("labels"))
            .await
        {
            self.store
                .touch_resource_maintenance(project_id, kind, resource_id, labels, None)
                .await;
        }
    }

    /// Claims a 5-minute maintenance fence for EntityRegistry reconciliation.
    pub async fn claim_entity_registry_fence(&self, project_id: &str, fence_sig: &str) -> bool {
        self.claim_maintenance_fence("entity-reconcile", project_id, Some(fence_sig))
            .await
    }

    /// Auto-discovers and runs fenced `lastSeenAt` + `otelCollectorStatus = 'connected'`
    /// heartbeats for EVERY infrastructure resource named in `attributes`, even when the
    /// resource's primary owner is a `Service` or `RumApplication` (`#14440` Finding 2).
    pub async fn discover_and_heartbeat_all_infra_resources(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        labels: &[String],
        signal: Option<TelemetryPillar>,
    ) -> std::collections::BTreeMap<NonServiceResourceKind, (String, String)> {
        let mut discovered = std::collections::BTreeMap::new();
        for spec in detect_all_infra_resources(attributes) {
            if let Some(res) = self.resolve_non_service_resource(project_id, &spec).await {
                if self
                    .claim_maintenance_fence(spec.kind.cache_prefix(), &res.service_id, None)
                    .await
                {
                    self.store
                        .touch_resource_maintenance(
                            project_id,
                            spec.kind,
                            &res.service_id,
                            labels,
                            signal,
                        )
                        .await;
                }
                discovered.insert(spec.kind, (res.service_id, spec.identifier.to_string()));
            }
        }
        discovered
    }

    /// Resolves the primary entity (`Service`, `RumApplication`, `KubernetesCluster`,
    /// `DockerHost`, `PodmanHost`, `Host`, or `Unknown`) together with its retention
    /// overrides, and runs fenced best-effort `lastSeenAt` + `oneuptime.label.*` maintenance,
    /// and records the serverless function instance the resource names (#14502).
    pub async fn resolve_primary_entity(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
        signal: Option<TelemetryPillar>,
    ) -> Result<ResolvedPrimaryEntity, ServiceResolutionError> {
        let resolved = self
            .resolve_primary_entity_and_parents(project_id, attributes, filing, signal)
            .await?;
        self.record_serverless_instance(project_id, attributes, &resolved.infra_ids)
            .await;
        Ok(resolved)
    }

    /// Node's live inventory of a function's instances (`autoDiscoverServerless`): the
    /// instance a resource names (`faas.instance`, trimmed) is recorded under the
    /// function the resolver found, at most once a fence window per instance
    /// (`serverless-fn-instance`).
    async fn record_serverless_instance(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        infra_ids: &std::collections::BTreeMap<NonServiceResourceKind, String>,
    ) {
        let Some(function_id) = infra_ids
            .get(&NonServiceResourceKind::ServerlessFunction)
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let Some(instance) = string_attribute(attributes, "faas.instance") else {
            return;
        };
        let fence_id = format!("{function_id}:{instance}");
        if !self
            .claim_maintenance_fence("serverless-fn-instance", &fence_id, None)
            .await
        {
            return;
        }
        self.store
            .record_serverless_instance(project_id, function_id, instance)
            .await;
    }

    /// [`Self::resolve_primary_entity`] without the instances it records.
    async fn resolve_primary_entity_and_parents(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
        signal: Option<TelemetryPillar>,
    ) -> Result<ResolvedPrimaryEntity, ServiceResolutionError> {
        let labels = extract_oneuptime_label_names(attributes);

        // 1. RUM clients (browser/mobile keys or RUM resource attributes) belong to
        // their `RumApplication`, never a backend `Service` or `Host`.
        let rum_kind = filing
            .public_key_client
            .or_else(|| rum_client_kind_of_resource(attributes));
        if let Some(kind) = rum_kind {
            let app_identifier = filing
                .pinned_service_name
                .map(js_trim)
                .filter(|s| !s.is_empty())
                .or_else(|| string_attribute(attributes, "service.name"));
            if let Some(app_id) = app_identifier {
                let spec = NonServiceResourceSpec {
                    kind: NonServiceResourceKind::RumApplication,
                    identifier: app_id,
                    rum_client_kind: Some(kind),
                    os_type: None,
                    os_version: None,
                    host_id: None,
                    host_type: None,
                    sdk_language: string_attribute(attributes, "telemetry.sdk.language"),
                    agent_version: string_attribute(attributes, "telemetry.sdk.version")
                        .or_else(|| string_attribute(attributes, "oneuptime.agent.version")),
                };
                if let Some(res) = self.resolve_non_service_resource(project_id, &spec).await {
                    if self
                        .claim_maintenance_fence(
                            "rum-application",
                            &res.service_id,
                            signal.map(TelemetryPillar::config_key),
                        )
                        .await
                    {
                        self.store
                            .touch_resource_maintenance(
                                project_id,
                                NonServiceResourceKind::RumApplication,
                                &res.service_id,
                                &labels,
                                signal,
                            )
                            .await;
                    }
                    return Ok(ResolvedPrimaryEntity {
                        entity: PrimaryEntity {
                            id: res.service_id,
                            entity_type: RUM_APPLICATION_ENTITY_TYPE,
                        },
                        entity_name: Some(app_id.to_string()),
                        retain_telemetry_data_for_days: res.retain_telemetry_data_for_days,
                        telemetry_retention_config: res.telemetry_retention_config,
                        infra_ids: std::collections::BTreeMap::new(),
                    });
                }
            }
            return Ok(ResolvedPrimaryEntity {
                entity: PrimaryEntity {
                    id: project_id.to_string(),
                    entity_type: UNKNOWN_ENTITY_TYPE,
                },
                entity_name: None,
                retain_telemetry_data_for_days: None,
                telemetry_retention_config: None,
                infra_ids: std::collections::BTreeMap::new(),
            });
        }

        // 2. Named service (`pinned_service_name` -> `service.name` -> header -> container).
        // Always auto-discover and heartbeat every co-present infrastructure resource
        // (KubernetesCluster, DockerHost, PodmanHost, Host, Proxmox, OpenStack, VMware,
        // Ceph, StorageArray, XcpNg, DockerSwarm, Serverless, CloudResource, IoT, DatabaseServer)
        // even when `service.name` is present (`#14440` Finding 2).
        if let Some(service_name) = self.service_name(project_id, attributes, filing).await {
            let truncated_name = truncate_utf16(&service_name, SERVICE_NAME_MAX_LENGTH);
            let resolution = self.resolve_service(project_id, &truncated_name).await?;
            if self
                .claim_maintenance_fence("service", &resolution.service_id, None)
                .await
            {
                self.store
                    .touch_service_maintenance(project_id, &resolution.service_id, &labels)
                    .await;
            }
            let infra_ids = self
                .discover_and_heartbeat_all_infra_resources(project_id, attributes, &labels, signal)
                .await
                .into_iter()
                .map(|(kind, (id, _))| (kind, id))
                .collect();
            return Ok(ResolvedPrimaryEntity {
                entity: PrimaryEntity {
                    id: resolution.service_id,
                    entity_type: SERVICE_ENTITY_TYPE,
                },
                entity_name: Some(truncated_name),
                retain_telemetry_data_for_days: resolution.retain_telemetry_data_for_days,
                telemetry_retention_config: resolution.telemetry_retention_config,
                infra_ids,
            });
        }

        // 3. Non-service infrastructure resources: discover & heartbeat all kinds present in
        // attributes, and select the highest-precedence one as primary entity.
        let all_specs = detect_all_infra_resources(attributes);
        let mut primary_non_service: Option<ResolvedPrimaryEntity> = None;
        let mut infra_ids = std::collections::BTreeMap::new();
        for spec in all_specs {
            if let Some(res) = self.resolve_non_service_resource(project_id, &spec).await {
                if self
                    .claim_maintenance_fence(spec.kind.cache_prefix(), &res.service_id, None)
                    .await
                {
                    self.store
                        .touch_resource_maintenance(
                            project_id,
                            spec.kind,
                            &res.service_id,
                            &labels,
                            signal,
                        )
                        .await;
                }
                infra_ids
                    .entry(spec.kind)
                    .or_insert_with(|| res.service_id.clone());
                if primary_non_service.is_none() {
                    primary_non_service = Some(ResolvedPrimaryEntity {
                        entity: PrimaryEntity {
                            id: res.service_id,
                            entity_type: spec.kind.entity_type(),
                        },
                        entity_name: Some(spec.identifier.to_string()),
                        retain_telemetry_data_for_days: res.retain_telemetry_data_for_days,
                        telemetry_retention_config: res.telemetry_retention_config,
                        infra_ids: std::collections::BTreeMap::new(),
                    });
                }
            }
        }
        if let Some(mut resolved) = primary_non_service {
            resolved.infra_ids = infra_ids;
            return Ok(resolved);
        }

        Ok(ResolvedPrimaryEntity {
            entity: PrimaryEntity {
                id: project_id.to_string(),
                entity_type: UNKNOWN_ENTITY_TYPE,
            },
            entity_name: None,
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
            infra_ids,
        })
    }

    /// Computes OneUptime cross-cutting resource attribution stamps
    /// (`oneuptime.service.*`, `oneuptime.host.*`, `oneuptime.docker.host.*`,
    /// `oneuptime.podman.host.*`, `oneuptime.kubernetes.cluster.*`,
    /// `oneuptime.database.server.*`) matching `Telemetry.ts:525-596`.
    pub async fn resolve_resource_stamps(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        resolved: &ResolvedPrimaryEntity,
    ) -> std::collections::BTreeMap<String, String> {
        let mut stamps = std::collections::BTreeMap::new();
        let entity_id = resolved.entity.id.trim();
        let entity_name = resolved
            .entity_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if !entity_id.is_empty() {
            match resolved.entity.entity_type {
                SERVICE_ENTITY_TYPE => {
                    stamps.insert("oneuptime.service.id".to_string(), entity_id.to_string());
                    if let Some(name) = entity_name {
                        stamps.insert("oneuptime.service.name".to_string(), name.to_string());
                    }
                }
                HOST_ENTITY_TYPE => {
                    stamps.insert("oneuptime.host.id".to_string(), entity_id.to_string());
                    if let Some(name) = entity_name {
                        stamps.insert("oneuptime.host.name".to_string(), name.to_string());
                    }
                }
                DOCKER_HOST_ENTITY_TYPE => {
                    stamps.insert(
                        "oneuptime.docker.host.id".to_string(),
                        entity_id.to_string(),
                    );
                    if let Some(name) = entity_name {
                        stamps.insert("oneuptime.docker.host.name".to_string(), name.to_string());
                    }
                }
                PODMAN_HOST_ENTITY_TYPE => {
                    stamps.insert(
                        "oneuptime.podman.host.id".to_string(),
                        entity_id.to_string(),
                    );
                    if let Some(name) = entity_name {
                        stamps.insert("oneuptime.podman.host.name".to_string(), name.to_string());
                    }
                }
                KUBERNETES_CLUSTER_ENTITY_TYPE => {
                    stamps.insert(
                        "oneuptime.kubernetes.cluster.id".to_string(),
                        entity_id.to_string(),
                    );
                    if let Some(name) = entity_name {
                        stamps.insert(
                            "oneuptime.kubernetes.cluster.name".to_string(),
                            name.to_string(),
                        );
                    }
                }
                _ => {}
            }
        }

        // Cross-cutting secondary stamps when a service runs on a K8s cluster, Docker/Podman host, or Host.
        if !stamps.contains_key("oneuptime.kubernetes.cluster.id") {
            if let Some(cluster_name) = string_attribute(attributes, "k8s.cluster.name") {
                let spec = NonServiceResourceSpec {
                    kind: NonServiceResourceKind::KubernetesCluster,
                    identifier: cluster_name,
                    rum_client_kind: None,
                    os_type: None,
                    os_version: None,
                    host_id: None,
                    host_type: None,
                    sdk_language: None,
                    agent_version: None,
                };
                if let Some(res) = self.resolve_non_service_resource(project_id, &spec).await {
                    stamps.insert(
                        "oneuptime.kubernetes.cluster.id".to_string(),
                        res.service_id,
                    );
                    stamps.insert(
                        "oneuptime.kubernetes.cluster.name".to_string(),
                        cluster_name.to_string(),
                    );
                }
            }
        }

        if !stamps.contains_key("oneuptime.docker.host.id") {
            if let Some(docker_host) = container_host_name(attributes)
                .filter(|_| is_container_runtime(attributes, "docker"))
            {
                let spec = NonServiceResourceSpec {
                    kind: NonServiceResourceKind::DockerHost,
                    identifier: docker_host,
                    rum_client_kind: None,
                    os_type: None,
                    os_version: None,
                    host_id: None,
                    host_type: None,
                    sdk_language: None,
                    agent_version: None,
                };
                if let Some(res) = self.resolve_non_service_resource(project_id, &spec).await {
                    stamps.insert("oneuptime.docker.host.id".to_string(), res.service_id);
                    stamps.insert(
                        "oneuptime.docker.host.name".to_string(),
                        docker_host.to_string(),
                    );
                }
            }
        }

        if !stamps.contains_key("oneuptime.podman.host.id") {
            if let Some(podman_host) = container_host_name(attributes)
                .filter(|_| is_container_runtime(attributes, "podman"))
            {
                let spec = NonServiceResourceSpec {
                    kind: NonServiceResourceKind::PodmanHost,
                    identifier: podman_host,
                    rum_client_kind: None,
                    os_type: None,
                    os_version: None,
                    host_id: None,
                    host_type: None,
                    sdk_language: None,
                    agent_version: None,
                };
                if let Some(res) = self.resolve_non_service_resource(project_id, &spec).await {
                    stamps.insert("oneuptime.podman.host.id".to_string(), res.service_id);
                    stamps.insert(
                        "oneuptime.podman.host.name".to_string(),
                        podman_host.to_string(),
                    );
                }
            }
        }

        if !stamps.contains_key("oneuptime.host.id") {
            if let Some(spec) = detect_host_only_resource(attributes) {
                if let Some(res) = self.resolve_non_service_resource(project_id, &spec).await {
                    stamps.insert("oneuptime.host.id".to_string(), res.service_id);
                    stamps.insert(
                        "oneuptime.host.name".to_string(),
                        spec.identifier.to_string(),
                    );
                }
            }
        }

        // Preserve explicit database server stamps passed on collector resources.
        if let Some(db_id) = string_attribute(attributes, "oneuptime.database.server.id")
            .or_else(|| string_attribute(attributes, "database.server.id"))
        {
            stamps.insert(
                "oneuptime.database.server.id".to_string(),
                db_id.to_string(),
            );
            if let Some(db_name) = string_attribute(attributes, "oneuptime.database.server.name")
                .or_else(|| string_attribute(attributes, "database.server.name"))
                .or_else(|| string_attribute(attributes, "server.address"))
            {
                stamps.insert(
                    "oneuptime.database.server.name".to_string(),
                    db_name.to_string(),
                );
            }
        }

        stamps
    }

    async fn resolve_non_service_resource(
        &self,
        project_id: &str,
        spec: &NonServiceResourceSpec<'_>,
    ) -> Option<ServiceResolution> {
        let key = format!(
            "{project_id}:{}:{}",
            spec.kind.cache_prefix(),
            same_text(spec.identifier)
        );
        if let Some(memoed) = read_resolution(&self.resource_resolutions, &key).await {
            return Some(memoed);
        }
        let shared_key = format!("{RESOURCE_RESOLUTION_CACHE_NAMESPACE}-{key}");
        if let Some(cached) = read_resolution(self.shared.as_ref(), &shared_key).await {
            let _ = self
                .resource_resolutions
                .set(
                    &key,
                    serde_json::to_string(&cached).unwrap_or_default(),
                    SERVICE_RESOLUTION_CACHE_TTL,
                )
                .await;
            return Some(cached);
        }
        match self.store.find_or_create_resource(project_id, spec).await {
            Ok(Some(resolved)) => {
                let json = serde_json::to_string(&resolved).unwrap_or_default();
                let _ = self
                    .resource_resolutions
                    .set(&key, json.clone(), SERVICE_RESOLUTION_CACHE_TTL)
                    .await;
                let _ = self
                    .shared
                    .set(&shared_key, json, SERVICE_RESOLUTION_CACHE_TTL)
                    .await;
                Some(resolved)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::debug!(
                    project_id,
                    kind = spec.kind.entity_type(),
                    identifier = spec.identifier,
                    error = %err,
                    "Non-service resource resolution failed; falling back to Unknown"
                );
                None
            }
        }
    }

    async fn claim_maintenance_fence(
        &self,
        scope: &str,
        entity_id: &str,
        subscope: Option<&str>,
    ) -> bool {
        let fence_key = match subscope {
            Some(sub) => format!("otel-maintenance-fence-{scope}:{entity_id}:{sub}"),
            None => format!("otel-maintenance-fence-{scope}:{entity_id}"),
        };
        if self
            .maintenance_fences
            .get(&fence_key)
            .await
            .ok()
            .flatten()
            .is_some()
        {
            return false;
        }
        // Check shared Valkey fence across replicas so many pods don't each write `lastSeenAt`.
        if self.shared.get(&fence_key).await.ok().flatten().is_some() {
            let _ = self
                .maintenance_fences
                .set(&fence_key, "1".to_string(), MAINTENANCE_FENCE_TTL)
                .await;
            return false;
        }
        let _ = self
            .shared
            .set(&fence_key, "1".to_string(), MAINTENANCE_FENCE_TTL)
            .await;
        let _ = self
            .maintenance_fences
            .set(&fence_key, "1".to_string(), MAINTENANCE_FENCE_TTL)
            .await;
        true
    }

    /// The service a resource is from, as Node's `getServiceNameFromAttributes` reads it once
    /// the key's pin is applied: none for a RUM client's; else its `service.name`; else the
    /// `x-oneuptime-service-name` header; else the name of the Docker or Podman container it
    /// is from.
    async fn service_name(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
    ) -> Option<String> {
        if filing.public_key_client.is_some() || rum_client_kind_of_resource(attributes).is_some() {
            return None;
        }
        if let Some(pinned) = filing
            .pinned_service_name
            .map(js_trim)
            .filter(|pinned| !pinned.is_empty())
        {
            return Some(pinned.to_string());
        }
        let named = attributes.iter().find_map(|kv| match &kv.value {
            AnyValue::String(name) if kv.key == "service.name" && !name.is_empty() => {
                Some(name.clone())
            }
            _ => None,
        });
        if named.is_some() {
            return named;
        }
        if let Some(header) = filing.service_name_header.filter(|h| !h.is_empty()) {
            return Some(header.to_string());
        }
        for runtime in [ContainerRuntime::Docker, ContainerRuntime::Podman] {
            if runtime.runs(attributes) {
                let name = self
                    .container_service_name(project_id, attributes, runtime)
                    .await;
                if name.is_some() {
                    return name;
                }
            }
        }
        None
    }

    /// A container's service: its name, less a leading `/` and a trailing replica number.
    /// A container's metrics name it and its id, and its name is kept by id for its logs,
    /// which name only the id.
    async fn container_service_name(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        runtime: ContainerRuntime,
    ) -> Option<String> {
        let container_name = string_attribute(attributes, "container.name");
        let container_id = string_attribute(attributes, "container.id");
        let namespace = runtime.cache_namespace();
        // The shared cache's key (`GlobalCache`'s `<namespace>-<key>`), and this process's.
        let keys = |id: &str| {
            (
                format!("{namespace}-{project_id}:{id}"),
                format!("{namespace}:{project_id}:{id}"),
            )
        };

        if let (Some(id), Some(name)) = (container_id, container_name) {
            let (shared_key, memo_key) = keys(id);
            let memoed = self.container_names.get(&memo_key).await.ok().flatten();
            if memoed.as_deref() != Some(name)
                && self
                    .shared
                    .set(&shared_key, name.to_string(), CONTAINER_NAME_CACHE_TTL)
                    .await
                    .is_ok()
            {
                let _ = self
                    .container_names
                    .set(&memo_key, name.to_string(), CONTAINER_NAME_MEMO_TTL)
                    .await;
            }
        }

        if let Some(name) = container_name {
            return non_empty(normalize_container_name(name));
        }
        let (shared_key, memo_key) = keys(container_id?);
        if let Ok(Some(memoed)) = self.container_names.get(&memo_key).await {
            return non_empty(normalize_container_name(&memoed));
        }
        let cached = self
            .shared
            .get(&shared_key)
            .await
            .ok()
            .flatten()
            .filter(|cached| !cached.is_empty())?;
        let _ = self
            .container_names
            .set(&memo_key, cached.clone(), CONTAINER_NAME_MEMO_TTL)
            .await;
        non_empty(normalize_container_name(&cached))
    }

    /// The project's service named `service_name`, as Node's `findOrCreateTelemetryService`
    /// resolves it: from this process's cache, else the shared one, else Postgres, where it
    /// is created when it is not there. A create that fails (another process created it a
    /// moment before) is answered by finding it again.
    pub async fn resolve_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        let bounded = truncate_utf16(service_name, SERVICE_NAME_MAX_LENGTH);
        let key = format!("{project_id}:{}", same_text(&bounded));
        if let Some(cached) = self.cached_resolution(&key).await {
            return Ok(cached);
        }
        if let Some(found) = self.store.find_service(project_id, &bounded).await? {
            self.remember(&key, &found).await;
            return Ok(found);
        }
        let resolution = match self.store.create_service(project_id, &bounded).await {
            Ok(created) => created,
            Err(_) => self
                .store
                .find_service(project_id, &bounded)
                .await?
                .ok_or_else(|| ServiceResolutionError::NotFound(bounded.clone()))?,
        };
        self.remember(&key, &resolution).await;
        Ok(resolution)
    }

    async fn cached_resolution(&self, key: &str) -> Option<ServiceResolution> {
        if let Some(memoed) = read_resolution(&self.resolutions, key).await {
            return Some(memoed);
        }
        let cached = read_resolution(self.shared.as_ref(), &shared_resolution_key(key)).await?;
        let _ = self
            .resolutions
            .set(
                key,
                serde_json::to_string(&cached).unwrap_or_default(),
                SERVICE_RESOLUTION_CACHE_TTL,
            )
            .await;
        Some(cached)
    }

    async fn remember(&self, key: &str, resolution: &ServiceResolution) {
        let json = serde_json::to_string(resolution).unwrap_or_default();
        let _ = self
            .resolutions
            .set(key, json.clone(), SERVICE_RESOLUTION_CACHE_TTL)
            .await;
        let _ = self
            .shared
            .set(
                &shared_resolution_key(key),
                json,
                SERVICE_RESOLUTION_CACHE_TTL,
            )
            .await;
    }
}

/// Detects ALL non-service infrastructure resources described by OTLP resource attributes,
/// ordered by Node's `selectPrimaryEntity` precedence so index 0 is the primary owner when
/// no `Service` or `RumApplication` owns the batch (`#14440` Finding 2).
fn detect_all_infra_resources(attributes: &[KeyValue]) -> Vec<NonServiceResourceSpec<'_>> {
    let mut specs = Vec::new();
    let os_type = string_attribute(attributes, "os.type");
    let os_version = string_attribute(attributes, "os.description")
        .or_else(|| string_attribute(attributes, "os.version"));
    let agent_version = string_attribute(attributes, "oneuptime.agent.version");

    // 1. Kubernetes cluster (`k8s.cluster.name`).
    if let Some(cluster_name) = string_attribute(attributes, "k8s.cluster.name") {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::KubernetesCluster,
            identifier: cluster_name,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: None,
            sdk_language: None,
            agent_version,
        });
    }

    // 2. Docker / Podman host: a container runtime's (`container.runtime` exactly
    // `docker` / `podman`) host by its `host.name`, else its `k8s.node.name`
    // (`autoDiscoverDockerHost` / `autoDiscoverPodmanHost`).
    let runtime_host_name = container_host_name(attributes);
    if is_container_runtime(attributes, "docker") {
        if let Some(host_name) = runtime_host_name {
            specs.push(NonServiceResourceSpec {
                kind: NonServiceResourceKind::DockerHost,
                identifier: host_name,
                rum_client_kind: None,
                os_type,
                os_version,
                host_id: None,
                host_type: None,
                sdk_language: None,
                agent_version,
            });
        }
    }
    if is_container_runtime(attributes, "podman") {
        if let Some(host_name) = runtime_host_name {
            specs.push(NonServiceResourceSpec {
                kind: NonServiceResourceKind::PodmanHost,
                identifier: host_name,
                rum_client_kind: None,
                os_type,
                os_version,
                host_id: None,
                host_type: None,
                sdk_language: None,
                agent_version,
            });
        }
    }

    // 3. Virtualization & storage clusters/platforms.
    if let Some(name) = string_attribute(attributes, "proxmox.cluster.name") {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::ProxmoxCluster,
            identifier: name,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: None,
            sdk_language: None,
            agent_version,
        });
    }
    if let Some(name) = string_attribute(attributes, "openstack.cloud.name") {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::OpenStackCloud,
            identifier: name,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: None,
            sdk_language: None,
            agent_version,
        });
    }
    if let Some(name) = string_attribute(attributes, "vmware.vcenter.name") {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::VMwareVCenter,
            identifier: name,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: None,
            sdk_language: None,
            agent_version,
        });
    }
    if let Some(name) = string_attribute(attributes, "ceph.cluster.name") {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::CephCluster,
            identifier: name,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: None,
            sdk_language: None,
            agent_version,
        });
    }
    if let Some(name) = string_attribute(attributes, "storage.array.name") {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::StorageArray,
            identifier: name,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: None,
            sdk_language: None,
            agent_version,
        });
    }
    if let Some(pool_id) = string_attribute(attributes, "xcp_ng.pool.id") {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::XcpNgPool,
            identifier: pool_id,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: None,
            sdk_language: None,
            agent_version,
        });
    }
    if let Some(swarm) = string_attribute(attributes, "docker.swarm.cluster.name") {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::DockerSwarmCluster,
            identifier: swarm,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: None,
            sdk_language: None,
            agent_version,
        });
    }

    // 4. Serverless, CloudResource, IoT Fleet, Database Server.
    if let Some(faas_name) = string_attribute(attributes, "faas.name") {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::ServerlessFunction,
            identifier: faas_name,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: None,
            sdk_language: None,
            agent_version,
        });
    }
    if let Some(cloud_res_id) = string_attribute(attributes, "oneuptime.cloud.resource.id")
        .or_else(|| string_attribute(attributes, "cloud.resource_id"))
    {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::CloudResource,
            identifier: cloud_res_id,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: None,
            sdk_language: None,
            agent_version,
        });
    }
    if let Some(fleet) = string_attribute(attributes, "iot.fleet.name")
        .or_else(|| string_attribute(attributes, "oneuptime.iot.fleet.name"))
    {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::IoTFleet,
            identifier: fleet,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: None,
            sdk_language: None,
            agent_version,
        });
    }
    if let Some(db_id) = string_attribute(attributes, "oneuptime.database.server.id")
        .or_else(|| string_attribute(attributes, "database.server.id"))
    {
        specs.push(NonServiceResourceSpec {
            kind: NonServiceResourceKind::DatabaseServer,
            identifier: db_id,
            rum_client_kind: None,
            os_type: None,
            os_version: None,
            host_id: None,
            host_type: string_attribute(attributes, "db.system.name")
                .or_else(|| string_attribute(attributes, "db.system")),
            sdk_language: None,
            agent_version,
        });
    }

    // 5. Infrastructure Host (`host.name` + OS/host signal, passing `not_a_host_reason`).
    if let Some(host_spec) = detect_host_only_resource(attributes) {
        specs.push(host_spec);
    }

    specs
}

fn detect_host_only_resource(attributes: &[KeyValue]) -> Option<NonServiceResourceSpec<'_>> {
    if not_a_host_reason(attributes).is_some() {
        return None;
    }
    let host_name = string_attribute(attributes, "host.name")?;
    let os_type = string_attribute(attributes, "os.type");
    let os_version = string_attribute(attributes, "os.description")
        .or_else(|| string_attribute(attributes, "os.version"));
    let agent_version = string_attribute(attributes, "oneuptime.agent.version");
    let host_id = string_attribute(attributes, "host.id");
    let host_type = string_attribute(attributes, "host.type");
    let host_arch = string_attribute(attributes, "host.arch");
    if os_type.is_some() || host_id.is_some() || host_arch.is_some() {
        return Some(NonServiceResourceSpec {
            kind: NonServiceResourceKind::Host,
            identifier: host_name,
            rum_client_kind: None,
            os_type,
            os_version,
            host_id,
            host_type,
            sdk_language: None,
            agent_version,
        });
    }
    None
}

fn truncate_utf16(input: &str, max_units: usize) -> String {
    let mut units = 0usize;
    let mut end_byte = 0usize;
    for (idx, ch) in input.char_indices() {
        let len16 = ch.len_utf16();
        if units + len16 > max_units {
            break;
        }
        units += len16;
        end_byte = idx + ch.len_utf8();
    }
    input[..end_byte].to_string()
}

/// The shared cache's key of a resolution (`GlobalCache`'s `<namespace>-<key>`).
fn shared_resolution_key(key: &str) -> String {
    format!("{SERVICE_RESOLUTION_CACHE_NAMESPACE}-{key}")
}

/// A resolution `cache` holds under `key`; one it cannot read, or that names no service,
/// is none.
async fn read_resolution(cache: &dyn CacheBackend, key: &str) -> Option<ServiceResolution> {
    let json = cache.get(key).await.ok().flatten()?;
    serde_json::from_str::<ServiceResolution>(&json)
        .ok()
        .filter(|resolution| !resolution.service_id.is_empty())
}

/// The kind of RUM client a resource says it is from, as Node's `getRumClientKindOfResource`
/// reads it: the kind a public key's batch is stamped with; else a browser, for a resource
/// with a browser's platform, language or brands; else a mobile app, for one with a device's
/// id or model, or a device's make on a resource with no host's identity.
pub fn rum_client_kind_of_resource(attributes: &[KeyValue]) -> Option<RumClientKind> {
    match string_attribute(attributes, RUM_CLIENT_KIND_RESOURCE_ATTRIBUTE) {
        Some("mobile") => return Some(RumClientKind::Mobile),
        Some("browser") => return Some(RumClientKind::Browser),
        _ => {}
    }
    let names = |key: &str| string_attribute(attributes, key).is_some();
    if names("browser.platform")
        || names("browser.language")
        || names_any_text(attributes, "browser.brands")
    {
        return Some(RumClientKind::Browser);
    }
    if names("device.id") || names("device.model.identifier") {
        return Some(RumClientKind::Mobile);
    }
    let has_host_identity = names("host.name") || names("k8s.node.name") || names("host.id");
    if names("device.manufacturer") && !has_host_identity {
        return Some(RumClientKind::Mobile);
    }
    None
}

/// Whether a resource names `runtime` as its `container.runtime`, exactly as sent
/// (`isDockerRuntime` / `isPodmanRuntime`).
fn is_container_runtime(attributes: &[KeyValue], runtime: &str) -> bool {
    attributes.iter().any(|kv| {
        kv.key == "container.runtime"
            && matches!(&kv.value, AnyValue::String(text) if text == runtime)
    })
}

/// The name a Docker or Podman host is known by: its `host.name`, else its
/// `k8s.node.name` (`getHostNameFromAttributes`).
fn container_host_name(attributes: &[KeyValue]) -> Option<&str> {
    string_attribute(attributes, "host.name")
        .or_else(|| string_attribute(attributes, "k8s.node.name"))
}

/// The first text value of `key` that is not white space alone, trimmed (Node's
/// `getStringAttribute`).
fn string_attribute<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a str> {
    attributes.iter().find_map(|kv| match &kv.value {
        AnyValue::String(text) if kv.key == key && !js_trim(text).is_empty() => Some(js_trim(text)),
        _ => None,
    })
}

/// Whether `key` holds text that is not white space alone, on its own or in a list (Node's
/// `getStringArrayAttribute` finding any).
fn names_any_text(attributes: &[KeyValue], key: &str) -> bool {
    let is_text =
        |value: &AnyValue| matches!(value, AnyValue::String(text) if !js_trim(text).is_empty());
    attributes
        .iter()
        .filter(|kv| kv.key == key)
        .any(|kv| match &kv.value {
            AnyValue::Array(values) => values.iter().any(is_text),
            value => is_text(value),
        })
}

/// Node's `normalizeDockerContainerName`: the name trimmed, less one leading `/`, and less a
/// trailing `-<digits>` or `_<digits>` replica number when something is left before it.
fn normalize_container_name(name: &str) -> String {
    let trimmed = js_trim(name);
    let without_slash = trimmed.strip_prefix('/').unwrap_or(trimmed);
    let digits = without_slash
        .bytes()
        .rev()
        .take_while(u8::is_ascii_digit)
        .count();
    let head = &without_slash[..without_slash.len() - digits];
    // `^(.+)[-_](\d+)$`: `.` matches no line terminator.
    match head.strip_suffix(|c: char| c == '-' || c == '_') {
        Some(stem)
            if digits > 0
                && !stem.is_empty()
                && !stem.contains(&['\n', '\r', '\u{2028}', '\u{2029}'][..]) =>
        {
            stem.to_string()
        }
        _ => without_slash.to_string(),
    }
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// The name as Node compares names: lower-cased, then trimmed.
fn same_text(name: &str) -> String {
    js_trim(&name.to_lowercase()).to_string()
}

/// JavaScript's `trim()`: Unicode's white space less U+0085, and U+FEFF.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace()))
}

/// `Faker.generateName()`: 10 characters picked from `a-z`, `A-Z` and `0-9`.
fn random_name() -> String {
    rand::thread_rng()
        .sample_iter(&rand::distributions::Alphanumeric)
        .take(10)
        .map(char::from)
        .collect()
}
