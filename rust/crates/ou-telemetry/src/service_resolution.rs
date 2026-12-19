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
//! 3. Others are filed under the first of the resources their attributes name that can own
//!    telemetry ([`crate::discovery::discover`]), inheriting that resource's retention
//!    overrides. Every resource they name is kept, whoever owns them.
//! 4. Telemetry with no service or discoverable resource falls back to the
//!    project as `Unknown`.

use crate::auth::{TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType};
use crate::auto_create_budget::AutoCreateBudget;
use crate::correlation::{entity_key, EntityType};
use crate::database_servers::{
    Claim, CollectorReport, DatabaseServerRow, DatabaseServerWrites, DiscoverySource,
    NewDatabaseServer,
};
use crate::discovery::{
    self, cloud_platform, Batch, DatabaseReport, DiscoveredResource, Heartbeat,
};
use crate::entity_registry::{extract_registry_entities, reconcile_entities_in_pg};
use crate::inventory::heartbeat as resource_heartbeat;
use crate::inventory::openstack::links as openstack_links;
use crate::inventory::snapshot_throttle::with_jitter;
use crate::inventory::xcp_ng;
use crate::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use crate::otlp_codec::{AnyValue, KeyValue};
use crate::retention_edition::RetentionOverrides;
use crate::ttl_cache::TtlCache;
use async_trait::async_trait;
use axum::http::HeaderMap;
use chrono::Utc;
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_databases::endpoint::Scope;
use ou_databases::evidence::Evidence;
use ou_databases::resolver::{shown_name, FALLBACK_NAME as DATABASE_FALLBACK_NAME};
use ou_databases::system::normalize as normalize_engine;
use ou_db_pg::{PgService, PgServiceConfig, Slug, SqlxPgExecutor};
use ou_model_hooks::resource_feeds::write_discovered_line;
use ou_model_hooks::resource_rules::apply_rules_to_discovered_resource;
use ou_model_hooks::DashboardUrl;
use parking_lot::Mutex;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use uuid::Uuid;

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
pub const IOT_FLEET_ENTITY_TYPE: &str = "IoTDevice";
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
/// `HOST_PROXMOX_LINK_CACHE_NAMESPACE`: a host linked to its Proxmox guest's cluster, or
/// found linked already, is not looked at again for a day. A miss is not remembered: the
/// guest inventory may not have been read yet.
const HOST_PROXMOX_LINK_CACHE_NAMESPACE: &str = "host-proxmox-guest-link";
/// `HOST_PROXMOX_LINK_CACHE_EXPIRY_SECONDS`.
const HOST_PROXMOX_LINK_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// `HOST_OPENSTACK_LINK_CACHE_NAMESPACE`: a host linked to the OpenStack cloud it is a part
/// of, or found linked already, is not looked at again for a day. A miss is not remembered:
/// the cloud's inventory may not have been read yet.
const HOST_OPENSTACK_LINK_CACHE_NAMESPACE: &str = "host-openstack-link";
/// `HOST_OPENSTACK_LINK_CACHE_EXPIRY_SECONDS`.
const HOST_OPENSTACK_LINK_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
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

/// How long this process remembers that a database's telemetry found no row and could make
/// none (`unresolvedDatabaseServerMemo`): a collector scraping an address nobody owns would
/// otherwise cost a read a batch, and a row a person adds starts receiving within a minute.
const UNRESOLVED_DATABASE_MEMO_TTL: Duration = Duration::from_secs(60);
/// How many such misses this process remembers.
const UNRESOLVED_DATABASE_MEMO_MAX_ENTRIES: usize = 10_000;
/// `AUTO_RESTORE_CHECK_CACHE_NAMESPACE`: how often, fleet-wide, a collector's heartbeat looks
/// at its database's row again - whether discovery archived it, and the engine it reports.
const AUTO_RESTORE_CHECK_CACHE_NAMESPACE: &str = "database-server-auto-restore-check";
/// `AUTO_RESTORE_CHECK_WINDOW_SECONDS`.
const AUTO_RESTORE_CHECK_WINDOW_SECONDS: u64 = 600;
/// `autoRestoreCheckMemo`: this process asks the shared gate at most once a minute a database.
const AUTO_RESTORE_CHECK_MEMO_TTL: Duration = Duration::from_secs(60);

const FIND_BY_TELEMETRY_NAME_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "Service" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("telemetryServiceName") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const FIND_BY_NAME_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "Service" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND "telemetryServiceName" IS NULL AND LOWER(name) = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_SQL: &str = r#"INSERT INTO "Service" ("projectId", name, slug, description, "telemetryServiceName", "serviceColor", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $2, $2, $4, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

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
///
/// The resource's and the project's overrides (1 to 5) count only while the Enterprise feature
/// `telemetry-retention` is active ([`crate::retention_edition`], Node's
/// `applyRetentionOverrideEdition`): without it every row gets the project's default.
pub fn resolve_telemetry_retention_days(
    pillar: TelemetryPillar,
    bucket_key: Option<&str>,
    resource_config: Option<&Value>,
    resource_retention_days: Option<i64>,
    project_config: Option<&Value>,
    project_retention_days: Option<i64>,
    max_retention_days: Option<i64>,
) -> i64 {
    let RetentionOverrides {
        resource_config,
        resource_days: resource_retention_days,
        project_config,
    } = RetentionOverrides {
        resource_config,
        resource_days: resource_retention_days,
        project_config,
    }
    .counted();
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

/// The `byStatus` key a span of OTLP status `status_code` is kept by: its code, as Node's
/// `SpanStatus` enum is a number (`Unset` 0, `Ok` 1, `Error` 2) and the retention form saves it
/// so (`{"traces": {"byStatus": {"2": 60}}}`), and Node's ingest looked it up by the span's
/// `statusCode`. A code that is none of the three is kept by no bucket.
pub fn span_status_retention_bucket(status_code: i32) -> &'static str {
    match status_code {
        0 => "0",
        1 => "1",
        2 => "2",
        _ => "",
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
    /// What the resource says of the database it is the telemetry of, found in a row or not
    /// (`DatabaseServerResourceResolution`): it names the rows, and its endpoint keys them.
    pub database: Option<Box<DatabaseReport>>,
}

impl ResolvedPrimaryEntity {
    /// The database the rows are of: found in its row (`databaseServerId`).
    pub fn database_id(&self) -> Option<&str> {
        self.infra_ids
            .get(&NonServiceResourceKind::DatabaseServer)
            .map(String::as_str)
    }

    /// Whether the rows describe the database rather than the machine their collector runs
    /// on (`primaryDatabaseServerId`): a database was found for them, and they carry no
    /// machine's own metrics. The machine's heuristic host is then no entity of theirs.
    pub fn describes_database(&self) -> bool {
        self.database_id().is_some()
            && self
                .database
                .as_ref()
                .is_some_and(|database| database.describes_batch)
    }

    /// What the rows' database is called (`oneuptime.database.server.name`): its endpoint's
    /// or engine's name, else `Database`. None when no database was found for them.
    pub fn database_name(&self) -> Option<String> {
        self.database_id()?;
        Some(
            self.database
                .as_ref()
                .and_then(|database| shown_name(&database.resolved))
                .unwrap_or_else(|| DATABASE_FALLBACK_NAME.to_string()),
        )
    }

    /// The database endpoint whose key the rows carry (`getDatabaseEndpointForEntityKey`).
    pub fn database_endpoint_for_entity_key(
        &self,
    ) -> Option<&ou_databases::endpoint::DatabaseEndpoint> {
        ou_databases::resolver::endpoint_for_entity_key(
            &self.database.as_ref()?.resolved,
            self.database_id(),
        )
        .filter(|endpoint| !endpoint.host.is_empty())
    }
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
    /// IoT Fleet (`"IoTDevice"`, as Node files its telemetry).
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

    /// The scope its maintenance is fenced in.
    fn fence_scope(self) -> &'static str {
        match self {
            Self::RumApplication => "rum-application",
            other => other.cache_prefix(),
        }
    }
}

/// Where a kind of resource is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ResourceTable {
    /// Its table; `<table>Label` joins its labels.
    table: &'static str,
    /// The column that finds a row, case aside.
    identity: &'static str,
    /// The label table's column of the resource.
    label_column: &'static str,
}

impl NonServiceResourceKind {
    fn table(self) -> ResourceTable {
        let (table, identity, label_column) = match self {
            Self::Host => ("Host", "hostIdentifier", "hostId"),
            Self::DockerHost => ("DockerHost", "hostIdentifier", "dockerHostId"),
            Self::PodmanHost => ("PodmanHost", "hostIdentifier", "podmanHostId"),
            Self::KubernetesCluster => (
                "KubernetesCluster",
                "clusterIdentifier",
                "kubernetesClusterId",
            ),
            Self::RumApplication => ("RumApplication", "appIdentifier", "rumApplicationId"),
            Self::ProxmoxCluster => ("ProxmoxCluster", "name", "proxmoxClusterId"),
            Self::OpenStackCloud => ("OpenStackCloud", "name", "openStackCloudId"),
            Self::VMwareVCenter => ("VMwareVCenter", "name", "vmwareVCenterId"),
            Self::CephCluster => ("CephCluster", "name", "cephClusterId"),
            Self::StorageArray => ("StorageArray", "name", "storageArrayId"),
            Self::XcpNgPool => ("XcpNgPool", "poolIdentifier", "xcpNgPoolId"),
            Self::DockerSwarmCluster => ("DockerSwarmCluster", "name", "dockerSwarmClusterId"),
            Self::ServerlessFunction => (
                "ServerlessFunction",
                "functionIdentifier",
                "serverlessFunctionId",
            ),
            Self::CloudResource => ("CloudResource", "resourceIdentifier", "cloudResourceId"),
            Self::IoTFleet => ("IoTFleet", "name", "iotFleetId"),
            Self::DatabaseServer => ("DatabaseServer", "databaseIdentifier", "databaseServerId"),
        };
        ResourceTable {
            table,
            identity,
            label_column,
        }
    }
}

/// How long a discovered column may be: the operating system's description is the one long
/// text among them, and a host's addresses are not bounded.
fn clamp_fact(column: &str, value: &str) -> String {
    match column {
        "hostIpAddresses" => value.to_string(),
        "osVersion" => truncate_utf16(value, 500),
        _ => truncate_utf16(value, SERVICE_NAME_MAX_LENGTH),
    }
}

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

/// The row a database's own telemetry was found in ([`TelemetryServiceStore::find_or_create_database`]).
#[derive(Debug, Clone, PartialEq)]
pub struct DatabaseFound {
    /// The row, and the retention of the telemetry filed under it.
    pub resolution: ServiceResolution,
    /// Whether the answer may be remembered: not when claiming the address a linked
    /// database's telemetry reported failed, so that the next batch claims it again.
    pub cacheable: bool,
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

    /// Finds or creates a non-service resource and returns its id & retention overrides.
    async fn find_or_create_resource(
        &self,
        _project_id: &str,
        _resource: &DiscoveredResource,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        Ok(None)
    }

    /// `autoDiscoverDatabaseServer`'s rows for what a database's own telemetry reports: the
    /// row its `oneuptime.database.server.id` names in the project, the address it reports
    /// claimed for it when that is a stable one nobody owns; else the row that owns its
    /// endpoint, told of the sighting; else a new one, when the report may make one and the
    /// project's budget allows. None when no row is the database's.
    async fn find_or_create_database(
        &self,
        _project_id: &str,
        _report: &DatabaseReport,
    ) -> Result<Option<DatabaseFound>, ServiceResolutionError> {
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

    /// Best-effort fenced maintenance for a resolved non-service resource row: that it was
    /// seen, as its batch says it, with RUM's `<signal>LastReceivedAt`; what its attributes
    /// say of it; and its `oneuptime.label.*` labels. Whether the row is still there: a row
    /// deleted while its id was remembered is not (`isRowGone`).
    async fn touch_resource_maintenance(
        &self,
        _project_id: &str,
        _resource: &DiscoveredResource,
        _resource_id: &str,
        _labels: &[String],
        _signal: TelemetryPillar,
    ) -> bool {
        true
    }

    /// The read and the write of `tryLinkHostToProxmoxGuest`: the host `host_id` is linked
    /// to the cluster of the project's Proxmox guest called what the host is (`host_name`,
    /// whatever its case), unless it has a cluster already, which is never changed. Whether
    /// the host is linked now; a host that is gone, or a name no guest has (yet), is not.
    async fn link_host_to_proxmox_guest(
        &self,
        _project_id: &str,
        _host_id: &str,
        _host_name: &str,
    ) -> Result<bool, ServiceResolutionError> {
        Ok(false)
    }

    /// The link of `tryLinkHostToOpenStack`: the host `host_id` is linked to the OpenStack
    /// cloud it is a part of (`OpenStackAcrossProducts.findCloudOfHost`): the instance its
    /// `host.id` names (`host_id_attribute`, else the one it said before), or else the
    /// hypervisor called what it is (`host_name`), never on a guess. A cloud it has already is
    /// never changed. Whether the host is linked now; a host that is gone, or one no part of a
    /// cloud is (yet), is not.
    async fn link_host_to_openstack(
        &self,
        _project_id: &str,
        _host_id: &str,
        _host_name: &str,
        _host_id_attribute: Option<&str>,
    ) -> Result<bool, ServiceResolutionError> {
        Ok(false)
    }

    /// The rest of `tryLinkHostToOpenStack`: Topology's Infrastructure view draws each
    /// service the entity graph says ran on the host `host_id` (called `host_name`) in the
    /// last day under the instance or hypervisor of its cloud the host is
    /// (`getPlacementOfHost`, `reconcilePlacementInTopology`). Nothing for a host that is not
    /// linked to a cloud, or is no part of it found.
    async fn place_host_in_topology(
        &self,
        _project_id: &str,
        _host_id: &str,
        _host_name: &str,
    ) -> Result<(), ServiceResolutionError> {
        Ok(())
    }

    /// Best-effort: puts labels, by name, on a resource's row.
    async fn attach_resource_labels(
        &self,
        _project_id: &str,
        _kind: NonServiceResourceKind,
        _resource_id: &str,
        _labels: &[String],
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
    /// Where the dashboard is, for the links of a new resource's feed line; read from the
    /// server's settings when the first one is written, where none was given.
    dashboard_url: Option<DashboardUrl>,
    /// The databases discovery may create for a project
    /// (`DATABASE_SERVER_AUTO_CREATE_BUDGET`).
    database_server_budget: Arc<AutoCreateBudget>,
    /// The databases' lookups that found no row and could make none, and the databases whose
    /// rows this process looked at again lately: each remembered a minute.
    database_memos: Arc<Mutex<DatabaseMemos>>,
}

/// What this process remembers of its databases' lookups for a minute.
struct DatabaseMemos {
    /// `unresolvedDatabaseServerMemo`: a lookup that found no row and could make none.
    unresolved: TtlCache<bool>,
    /// `autoRestoreCheckMemo`: a database whose row a heartbeat looked at again.
    reconciled: TtlCache<bool>,
}

impl Default for DatabaseMemos {
    fn default() -> Self {
        Self {
            unresolved: TtlCache::new(UNRESOLVED_DATABASE_MEMO_MAX_ENTRIES),
            reconciled: TtlCache::new(UNRESOLVED_DATABASE_MEMO_MAX_ENTRIES),
        }
    }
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
            dashboard_url: None,
            database_server_budget: Arc::new(AutoCreateBudget::default()),
            database_memos: Arc::new(Mutex::new(DatabaseMemos::default())),
        }
    }

    /// Links a new resource's feed line to the dashboard at `dashboard_url`.
    pub fn with_dashboard_url(mut self, dashboard_url: DashboardUrl) -> Self {
        self.dashboard_url = Some(dashboard_url);
        self
    }

    /// Where the dashboard is: as given, else as the server's settings say.
    fn dashboard_url(&self) -> DashboardUrl {
        self.dashboard_url.clone().unwrap_or_else(|| {
            DashboardUrl::from_env(
                &EnvSource::from_process_env().unwrap_or_else(|_| EnvSource::new()),
            )
        })
    }

    /// What Node's services did when ingest made a resource through them, for the resource `id`
    /// of `table` this store has just made in `project_id` with its own SQL, where no hook runs:
    /// its feed line (`write<Resource>CreatedFeed` with no person), then its project's label and
    /// owner rules (`applyRulesTo<Resource>`). Never fails the ingest.
    async fn after_creating(&self, project_id: &str, table: &str, id: &str) {
        let dashboard_url = self.dashboard_url();
        write_discovered_line(&self.pg_service, &dashboard_url, table, id).await;
        apply_rules_to_discovered_resource(&self.pool, table, project_id, id).await;
    }

    /// Whether this process remembers that the database lookup `key` found no row and could
    /// make none.
    fn is_unresolved(&self, key: &str) -> bool {
        self.database_memos
            .lock()
            .unresolved
            .get(key, Instant::now())
            .is_some()
    }

    /// Remembers, for a minute, that the database lookup `key` found no row.
    fn remember_unresolved(&self, key: &str) {
        self.database_memos.lock().unresolved.set(
            key,
            true,
            UNRESOLVED_DATABASE_MEMO_TTL,
            Instant::now(),
        );
    }

    /// `findLinkedDatabaseServerId`: the row `linked` names, when it is in the project, with
    /// the address its telemetry reported claimed for it (`claimObservedDatabaseEndpoint`).
    /// A row that is not is remembered a minute, per address.
    async fn find_linked_database(
        &self,
        writes: &DatabaseServerWrites<'_>,
        project: Uuid,
        report: &DatabaseReport,
        linked: &str,
    ) -> Result<Option<DatabaseFound>, ServiceResolutionError> {
        let memo = format!("{project}:{}", report.cache_identity());
        if self.is_unresolved(&memo) {
            return Ok(None);
        }
        let row = match Uuid::parse_str(linked) {
            Ok(id) => writes.find_row(project, id).await.map_err(store_error)?,
            Err(_) => None,
        };
        let Some(row) = row else {
            self.remember_unresolved(&memo);
            return Ok(None);
        };
        let settled = claim_observed_endpoint(writes, project, &row, report).await;
        Ok(Some(DatabaseFound {
            resolution: resolution_of_database(&row),
            cacheable: settled,
        }))
    }

    /// `findOrCreateByEndpoint` with the `collector` source: the row that owns `report`'s
    /// endpoint, the endpoint marked matched and the row told of the sighting (the engine
    /// reported weighed as a collector's, a row discovery archived restored); else, when the
    /// report may make one (a stable address of an engine whose address says which database
    /// it is), the endpoint means one database everywhere and the project's budget allows, a
    /// new row. None, remembered a minute per permission, when neither is there.
    async fn find_or_create_database_by_endpoint(
        &self,
        writes: &DatabaseServerWrites<'_>,
        project: Uuid,
        report: &DatabaseReport,
    ) -> Result<Option<DatabaseFound>, ServiceResolutionError> {
        let Some(endpoint) = report
            .endpoint()
            .filter(|endpoint| !endpoint.host.is_empty())
        else {
            return Ok(None);
        };
        let formatted = endpoint.format();
        let resolved = &report.resolved;
        let memo = format!(
            "{project}:{formatted}:{}",
            if resolved.allow_create {
                "create"
            } else {
                "join"
            }
        );
        if self.is_unresolved(&memo) {
            return Ok(None);
        }
        let now = Utc::now();
        if let Some(owner) = writes
            .find_owner(project, &formatted)
            .await
            .map_err(store_error)?
        {
            let row = writes
                .find_row(project, owner.database_server_id)
                .await
                .map_err(store_error)?;
            writes.mark_endpoint_matched(&owner, now).await;
            let Some(row) = row else {
                self.remember_unresolved(&memo);
                return Ok(None);
            };
            writes
                .record_owner_sighting(&row, &resolved.system, DiscoverySource::Collector, now)
                .await;
            return Ok(Some(DatabaseFound {
                resolution: resolution_of_database(&row),
                cacheable: true,
            }));
        }
        let system = normalize_engine(&resolved.system);
        let Some(system) =
            system.filter(|_| resolved.allow_create && endpoint.scope() == Scope::Global)
        else {
            self.remember_unresolved(&memo);
            return Ok(None);
        };
        let project_id = project.to_string();
        if !self.allows_database_server(&project_id, &formatted).await {
            self.remember_unresolved(&memo);
            return Ok(None);
        }
        let new = NewDatabaseServer {
            system: &system,
            endpoint,
            display_name: resolved.display_name.as_deref(),
            source: DiscoverySource::Collector,
            collector: Some(CollectorReport {
                agent_version: report.agent_version.as_deref(),
                db_version: resolved.version.as_deref(),
                by_database_agent: report.by_database_agent,
            }),
        };
        match writes
            .create_row(project, new, now)
            .await
            .map_err(store_error)?
        {
            Some((row, created)) => {
                if created {
                    self.database_server_budget.created(&project_id);
                }
                Ok(Some(DatabaseFound {
                    resolution: resolution_of_database(&row),
                    cacheable: true,
                }))
            }
            None => {
                self.remember_unresolved(&memo);
                Ok(None)
            }
        }
    }

    /// `reconcileAfterHeartbeat`: at most once in ten minutes a database, fleet-wide, its
    /// collector's heartbeat looks at its row again - the engine the receiver or the agent
    /// reported weighed as a collector's evidence, and a row discovery archived restored. A
    /// shared gate that does not answer holds it off: it is looked at in the next window.
    async fn reconcile_database(&self, project_id: &str, id: &str, reported_system: &str) {
        {
            let mut memos = self.database_memos.lock();
            let now = Instant::now();
            if memos.reconciled.get(id, now).is_some() {
                return;
            }
            memos
                .reconciled
                .set(id, true, AUTO_RESTORE_CHECK_MEMO_TTL, now);
        }
        let valkey = self.valkey.clone().or_else(resource_heartbeat::valkey);
        let claimed = match valkey {
            Some(valkey) => valkey
                .set_if_absent(
                    &format!("{AUTO_RESTORE_CHECK_CACHE_NAMESPACE}-{id}"),
                    "1".to_string(),
                    Duration::from_secs(with_jitter(AUTO_RESTORE_CHECK_WINDOW_SECONDS)),
                )
                .await
                .unwrap_or(false),
            // One process and no shared cache: its memo is the gate.
            None => true,
        };
        if !claimed {
            return;
        }
        let (Ok(project), Ok(database_server_id)) =
            (Uuid::parse_str(project_id), Uuid::parse_str(id))
        else {
            return;
        };
        let dashboard = self.dashboard_url();
        let writes = DatabaseServerWrites {
            pool: &self.pool,
            service: &self.pg_service,
            dashboard: &dashboard,
        };
        match writes.find_row(project, database_server_id).await {
            Ok(Some(row)) => {
                if !reported_system.is_empty() {
                    writes
                        .apply_engine_evidence(&row, reported_system, Evidence::Collector)
                        .await;
                }
                writes.restore_if_auto_archived(&row).await;
            }
            Ok(None) => {}
            Err(err) => tracing::warn!(
                "DatabaseServerService: auto-archive check failed for database {id}: {err}"
            ),
        }
    }

    /// Attaches a Valkey backend for distributed metric-catalog fencing and
    /// catalog-generation cache invalidation.
    pub fn with_valkey(mut self, valkey: Option<Arc<ValkeyCacheBackend>>) -> Self {
        self.valkey = valkey;
        self
    }

    /// The oldest row of `kind` found by `lookup_key`, case aside.
    async fn find_resource(
        &self,
        project_id: &str,
        kind: NonServiceResourceKind,
        lookup_key: &str,
    ) -> Result<Option<ServiceRow>, ServiceResolutionError> {
        let ResourceTable {
            table, identity, ..
        } = kind.table();
        let find = format!(
            r#"SELECT "_id"::text, "retainTelemetryDataForDays", "telemetryRetentionConfig"
               FROM "{table}"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("{identity}") = $2
               ORDER BY "createdAt" ASC LIMIT 1"#
        );
        sqlx::query_as(sqlx::AssertSqlSafe(find))
            .bind(project_id)
            .bind(lookup_key)
            .fetch_optional(&self.pool)
            .await
            .map_err(store_error)
    }

    /// A new row for a resource telemetry named first, created by OneUptime itself.
    async fn create_resource(
        &self,
        project_id: &str,
        resource: &DiscoveredResource,
        identifier: &str,
    ) -> Result<ServiceRow, sqlx::Error> {
        let kind = resource.kind;
        let ResourceTable {
            table, identity, ..
        } = kind.table();
        let name = truncate_utf16(
            resource.name.as_deref().unwrap_or(identifier),
            SERVICE_NAME_MAX_LENGTH,
        );
        let name = match (kind, uuid::Uuid::parse_str(project_id)) {
            (NonServiceResourceKind::XcpNgPool, Ok(project)) => {
                xcp_ng::unused_name(&self.pool, project, &name, identifier, None).await?
            }
            _ => name,
        };
        let mut columns: Vec<(&str, String)> = vec![
            ("slug", Slug::get_slug(&name, Some(SERVICE_SLUG_MAX_LENGTH))),
            ("name", name),
        ];
        if identity != "name" {
            columns.push((identity, identifier.to_string()));
        }
        columns.extend(
            resource
                .facts
                .iter()
                .chain(&resource.on_create)
                .map(|(column, value)| (*column, clamp_fact(column, value))),
        );
        let seen: &[&str] = match kind {
            // Seen once its inventory is read, not when its agent is first heard.
            NonServiceResourceKind::ProxmoxCluster | NonServiceResourceKind::XcpNgPool => &[],
            _ => &["lastSeenAt"],
        };
        let mut query =
            QueryBuilder::<Postgres>::new(format!(r#"INSERT INTO "{table}" ("projectId""#));
        for (column, _) in &columns {
            query.push(format!(r#", "{column}""#));
        }
        for column in seen {
            query.push(format!(r#", "{column}""#));
        }
        if !seen.is_empty() {
            query.push(r#", "otelCollectorStatus""#);
        }
        query
            .push(r#", "version", "createdByActorType") VALUES ("#)
            .push_bind(project_id)
            .push("::uuid");
        for (_, value) in columns {
            query.push(", ").push_bind(value);
        }
        for _ in seen {
            query.push(", CURRENT_TIMESTAMP");
        }
        if !seen.is_empty() {
            query.push(", 'connected'");
        }
        query.push(
            r#", 1, 'System') RETURNING "_id"::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#,
        );
        query
            .build_query_as::<ServiceRow>()
            .fetch_one(&self.pool)
            .await
    }

    /// Lets discovery create at most `budget` databases a project
    /// (`DATABASE_SERVER_AUTO_CREATE_BUDGET`; 0 none).
    pub fn with_database_server_budget(mut self, budget: u64) -> Self {
        self.database_server_budget = Arc::new(AutoCreateBudget::new(budget));
        self
    }

    /// Whether a database may be created for `project_id`'s collector
    /// endpoint `endpoint`: not past the project's budget, saying so when it is,
    /// and not when its count cannot be read.
    async fn allows_database_server(&self, project_id: &str, endpoint: &str) -> bool {
        match self
            .database_server_budget
            .allows(&self.pool, project_id)
            .await
        {
            Ok(true) => true,
            Ok(false) => {
                self.database_server_budget
                    .say_reached(project_id, endpoint);
                false
            }
            Err(err) => {
                tracing::error!(
                    project_id,
                    error = %err,
                    "The auto-create budget of project {project_id} could not be read; not creating a database for collector endpoint {endpoint}."
                );
                false
            }
        }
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

/// The resolution of a database's row: its id and the retention of its telemetry.
fn resolution_of_database(row: &DatabaseServerRow) -> ServiceResolution {
    ServiceResolution {
        service_id: row.id.to_string(),
        retain_telemetry_data_for_days: row.retain_telemetry_data_for_days.map(i64::from),
        telemetry_retention_config: row.telemetry_retention_config.clone(),
    }
}

/// `claimObservedDatabaseEndpoint`: the address a linked database's telemetry reports becomes
/// an alias of its row, so the traces of the applications that call that address join it
/// too - only a stable one (no name only its own network resolves, no pod's address) that
/// means one database everywhere, and only while nobody owns it: another database's is never
/// taken. Whether the claim settled: false only when it failed.
async fn claim_observed_endpoint(
    writes: &DatabaseServerWrites<'_>,
    project: Uuid,
    row: &DatabaseServerRow,
    report: &DatabaseReport,
) -> bool {
    let Some(endpoint) = report.endpoint() else {
        return true;
    };
    if !report.resolved.is_endpoint_stable || endpoint.scope() != Scope::Global {
        return true;
    }
    let formatted = endpoint.format();
    match writes
        .claim_endpoint(project, row.id, &formatted, false, Utc::now())
        .await
    {
        Ok(Claim::OwnedByOther) => {
            tracing::debug!(
                "Database {} reports endpoint {formatted}, which another database already owns; not claimed.",
                row.id
            );
            true
        }
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(
                "Claiming endpoint {formatted} for database {} failed: {err}",
                row.id
            );
            false
        }
    }
}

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
        self.after_creating(project_id, "Service", &row.0).await;
        Ok(resolution_of(row))
    }

    async fn find_or_create_resource(
        &self,
        project_id: &str,
        resource: &DiscoveredResource,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        let kind = resource.kind;
        // A database is found by what its own telemetry reports of it
        // (`find_or_create_database`), never made of an identifier alone.
        if kind == NonServiceResourceKind::DatabaseServer {
            return Ok(None);
        }
        let identifier = truncate_utf16(js_trim(&resource.identifier), SERVICE_NAME_MAX_LENGTH);
        if identifier.is_empty() {
            return Ok(None);
        }
        let lookup_key = same_text(&identifier);
        if let Some(row) = self.find_resource(project_id, kind, &lookup_key).await? {
            return Ok(Some(resolution_of(row)));
        }
        match self
            .create_resource(project_id, resource, &identifier)
            .await
        {
            Ok(row) => {
                self.after_creating(project_id, kind.table().table, &row.0)
                    .await;
                Ok(Some(resolution_of(row)))
            }
            // Another replica created it first.
            Err(_) => Ok(self
                .find_resource(project_id, kind, &lookup_key)
                .await?
                .map(resolution_of)),
        }
    }

    async fn find_or_create_database(
        &self,
        project_id: &str,
        report: &DatabaseReport,
    ) -> Result<Option<DatabaseFound>, ServiceResolutionError> {
        let Ok(project) = Uuid::parse_str(project_id) else {
            return Ok(None);
        };
        let dashboard = self.dashboard_url();
        let writes = DatabaseServerWrites {
            pool: &self.pool,
            service: &self.pg_service,
            dashboard: &dashboard,
        };
        // The row the agent was told the id of; when it is not in the project, the row of the
        // address it reports.
        if let Some(linked) = report.resolved.linked_server_id.as_deref() {
            if let Some(found) = self
                .find_linked_database(&writes, project, report, linked)
                .await?
            {
                return Ok(Some(found));
            }
        }
        self.find_or_create_database_by_endpoint(&writes, project, report)
            .await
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
        resource: &DiscoveredResource,
        resource_id: &str,
        labels: &[String],
        signal: TelemetryPillar,
    ) -> bool {
        let table = resource.kind.table().table;
        let mut set: Vec<&str> = match resource.heartbeat {
            Heartbeat::None => return true,
            Heartbeat::Agent => vec![r#""agentLastSeenAt" = CURRENT_TIMESTAMP"#],
            Heartbeat::Resource => vec![
                r#""lastSeenAt" = CURRENT_TIMESTAMP"#,
                r#""otelCollectorStatus" = 'connected'"#,
            ],
        };
        match (resource.kind, signal) {
            (NonServiceResourceKind::DatabaseServer, _) => {
                set.push(r#""collectorLastSeenAt" = CURRENT_TIMESTAMP"#);
            }
            (NonServiceResourceKind::RumApplication, TelemetryPillar::Logs) => {
                set.push(r#""logsLastReceivedAt" = CURRENT_TIMESTAMP"#);
            }
            (NonServiceResourceKind::RumApplication, TelemetryPillar::Traces) => {
                set.push(r#""tracesLastReceivedAt" = CURRENT_TIMESTAMP"#);
            }
            (NonServiceResourceKind::RumApplication, TelemetryPillar::Metrics) => {
                set.push(r#""metricsLastReceivedAt" = CURRENT_TIMESTAMP"#);
            }
            _ => {}
        }
        let mut query =
            QueryBuilder::<Postgres>::new(format!(r#"UPDATE "{table}" SET {}"#, set.join(", ")));
        for (column, value) in &resource.facts {
            query
                .push(format!(r#", "{column}" = "#))
                .push_bind(clamp_fact(column, value));
        }
        query
            .push(r#" WHERE "_id" = "#)
            .push_bind(resource_id)
            .push(r#"::uuid AND "deletedAt" IS NULL"#);
        match query.build().execute(&self.pool).await {
            // Deleted while its id was remembered: the caller finds it again.
            Ok(done) if done.rows_affected() == 0 => return false,
            Ok(_) => {}
            Err(err) => tracing::warn!("{table} {resource_id} was not marked as seen: {err}"),
        }
        if let Some(report) = resource.database.as_deref() {
            self.reconcile_database(project_id, resource_id, &report.resolved.system)
                .await;
        }
        self.attach_resource_labels(project_id, resource.kind, resource_id, labels)
            .await;
        true
    }

    async fn link_host_to_proxmox_guest(
        &self,
        project_id: &str,
        host_id: &str,
        host_name: &str,
    ) -> Result<bool, ServiceResolutionError> {
        let linked: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "proxmoxClusterId"::text FROM "Host"
               WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
        )
        .bind(host_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        let Some(linked) = linked else {
            return Ok(false);
        };
        if linked.is_some() {
            return Ok(true);
        }
        // `ProxmoxResourceService.findGuestClusterIdByName`: `findWithSameText`, the name
        // trimmed and compared whatever its case, and of two guests so called the newest, as
        // `findOneBy` reads with no order asked.
        let name = host_name.trim().to_lowercase();
        if name.is_empty() {
            return Ok(false);
        }
        let cluster: Option<String> = sqlx::query_scalar(
            r#"SELECT "proxmoxClusterId"::text FROM "ProxmoxResource"
               WHERE "projectId" = $1::uuid AND "kind" = 'Guest' AND LOWER("name") = $2
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&name)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        let Some(cluster) = cluster else {
            return Ok(false);
        };
        // A link made meanwhile, by a person or another replica, stands.
        sqlx::query(
            r#"UPDATE "Host" SET "proxmoxClusterId" = $1::uuid, "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2::uuid AND "proxmoxClusterId" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(&cluster)
        .bind(host_id)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(true)
    }

    async fn link_host_to_openstack(
        &self,
        project_id: &str,
        host_id: &str,
        host_name: &str,
        host_id_attribute: Option<&str>,
    ) -> Result<bool, ServiceResolutionError> {
        let (Ok(project), Ok(host)) = (
            uuid::Uuid::parse_str(project_id),
            uuid::Uuid::parse_str(host_id),
        ) else {
            return Ok(false);
        };
        let found: Option<(Option<uuid::Uuid>, Option<String>)> = sqlx::query_as(
            r#"SELECT "openStackCloudId", "hostId" FROM "Host"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(host)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        let Some((linked, said_before)) = found else {
            return Ok(false);
        };
        if linked.is_some() {
            return Ok(true);
        }
        // A batch that does not carry `host.id` still comes from the host that once said it:
        // without it, a guest called what a hypervisor is called would read as that machine.
        let host_id_attribute = host_id_attribute
            .filter(|said| !said.is_empty())
            .or(said_before.as_deref());
        let Some(cloud) = openstack_links::find_cloud_of_host(
            &self.pool,
            project,
            host_id_attribute,
            Some(host_name),
        )
        .await
        .map_err(store_error)?
        else {
            return Ok(false);
        };
        // A link made meanwhile, by a person or another replica, stands.
        sqlx::query(
            r#"UPDATE "Host" SET "openStackCloudId" = $1, "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2 AND "openStackCloudId" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(cloud)
        .bind(host)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(true)
    }

    async fn place_host_in_topology(
        &self,
        project_id: &str,
        host_id: &str,
        host_name: &str,
    ) -> Result<(), ServiceResolutionError> {
        let (Ok(project), Ok(host)) = (
            uuid::Uuid::parse_str(project_id),
            uuid::Uuid::parse_str(host_id),
        ) else {
            return Ok(());
        };
        let Some(placement) = openstack_links::placement_of_host(&self.pool, project, host)
            .await
            .map_err(store_error)?
        else {
            return Ok(());
        };
        let host_key = entity_key(
            project_id,
            EntityType::Host,
            &BTreeMap::from([("host.name".to_string(), host_name.to_string())]),
        );
        let mut services = openstack_links::services_on_host(&self.pool, project, &host_key)
            .await
            .map_err(store_error)?;
        // With no service on it, the cloud's parts are still drawn.
        if services.is_empty() {
            services.push((None, None));
        }
        for (name, namespace) in &services {
            let service = name.as_deref().map(|name| (name, namespace.as_deref()));
            let Some(attributes) = openstack_links::placement_attributes(&placement, service)
            else {
                continue;
            };
            let entities =
                extract_registry_entities(project_id, &attributes, &[], "", "", &BTreeMap::new());
            reconcile_entities_in_pg(&self.pool, project_id, &entities, &[], chrono::Utc::now())
                .await;
        }
        Ok(())
    }

    async fn attach_resource_labels(
        &self,
        project_id: &str,
        kind: NonServiceResourceKind,
        resource_id: &str,
        labels: &[String],
    ) {
        if labels.is_empty() {
            return;
        }
        let ResourceTable {
            table,
            label_column,
            ..
        } = kind.table();
        let join = format!(
            r#"INSERT INTO "{table}Label" ("{label_column}", "labelId") VALUES ($1::uuid, $2::uuid) ON CONFLICT DO NOTHING"#
        );
        for label_id in self.ensure_label_ids(project_id, labels).await {
            let _ = sqlx::query(sqlx::AssertSqlSafe(join.as_str()))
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

/// Files each resource's telemetry under its entity, finding or making its service and the
/// resources it names, with retention overrides and fenced maintenance.
pub struct TelemetryServiceResolver {
    store: Arc<dyn TelemetryServiceStore>,
    shared: Arc<dyn CacheBackend>,
    resolutions: LocalCacheBackend,
    resource_resolutions: LocalCacheBackend,
    container_names: LocalCacheBackend,
    fleet_names: LocalCacheBackend,
    /// `cloudAppIdMemo`.
    pub(crate) cloud_app_ids: LocalCacheBackend,
    /// The rows of the cloud resources a cloud's monitoring tells of, by identity; empty
    /// for one the project has no room for.
    pub(crate) monitored_resource_ids: LocalCacheBackend,
    /// What a probe reads of what agents name.
    pub(crate) probe_reads: LocalCacheBackend,
    dashboard_url: DashboardUrl,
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
            fleet_names: LocalCacheBackend::new(CONTAINER_NAME_MEMO_MAX_ENTRIES),
            cloud_app_ids: LocalCacheBackend::new(CONTAINER_NAME_MEMO_MAX_ENTRIES),
            monitored_resource_ids: LocalCacheBackend::new(CONTAINER_NAME_MEMO_MAX_ENTRIES),
            probe_reads: LocalCacheBackend::new(CONTAINER_NAME_MEMO_MAX_ENTRIES),
            dashboard_url: DashboardUrl::default(),
            maintenance_fences: LocalCacheBackend::new(MAINTENANCE_FENCE_MAX_ENTRIES),
        }
    }

    /// The same, with the dashboard at `dashboard_url`, for the links of the lines it writes
    /// in a record's feed.
    pub fn with_dashboard_url(mut self, dashboard_url: DashboardUrl) -> Self {
        self.dashboard_url = dashboard_url;
        self
    }

    /// Where the dashboard is.
    pub fn dashboard_url(&self) -> &DashboardUrl {
        &self.dashboard_url
    }

    /// The entity the rows of a resource with `attributes`, in a request filed as `filing`,
    /// are filed under.
    pub async fn primary_entity(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
    ) -> Result<PrimaryEntity, ServiceResolutionError> {
        self.resolve_primary_entity(
            project_id,
            attributes,
            filing,
            Batch::of(TelemetryPillar::Metrics),
        )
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
        resource: &DiscoveredResource,
    ) -> Option<ServiceResolution> {
        self.resolve_non_service_resource(project_id, resource)
            .await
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
                .attach_resource_labels(project_id, kind, resource_id, labels)
                .await;
        }
    }

    /// Claims a 5-minute maintenance fence for EntityRegistry reconciliation.
    pub async fn claim_entity_registry_fence(&self, project_id: &str, fence_sig: &str) -> bool {
        self.claim_maintenance_fence("entity-reconcile", project_id, Some(fence_sig))
            .await
    }

    /// Finds or creates each of `resources` and keeps it, at most once a fence window: that
    /// it was seen, what the batch says of it, and its labels. Those found, in the order
    /// given.
    async fn keep_resources(
        &self,
        project_id: &str,
        resources: Vec<DiscoveredResource>,
        labels: &[String],
        signal: TelemetryPillar,
    ) -> Vec<(DiscoveredResource, ServiceResolution)> {
        let mut kept = Vec::with_capacity(resources.len());
        // Whether the batch is a database's own telemetry, found in its row: the machine its
        // collector runs on is not what it describes (`getDiscoverableHostName`).
        let mut is_a_database_s = false;
        for resource in resources {
            if resource.kind == NonServiceResourceKind::Host && is_a_database_s {
                continue;
            }
            let Some(mut resolution) = self
                .resolve_non_service_resource(project_id, &resource)
                .await
            else {
                continue;
            };
            // What a fence's window holds back for a web or mobile app is each signal's.
            let subscope = (resource.kind == NonServiceResourceKind::RumApplication)
                .then(|| signal.config_key());
            if self
                .claim_maintenance_fence(
                    resource.kind.fence_scope(),
                    &resolution.service_id,
                    subscope,
                )
                .await
            {
                let is_there = self
                    .store
                    .touch_resource_maintenance(
                        project_id,
                        &resource,
                        &resolution.service_id,
                        labels,
                        signal,
                    )
                    .await;
                // A database deleted while its id was remembered is found again, as on first
                // contact: the row that owns its endpoint now, or a new one where one may be
                // made.
                if !is_there && resource.database.is_some() {
                    self.forget_resource(project_id, &resource).await;
                    let Some(again) = self
                        .resolve_non_service_resource(project_id, &resource)
                        .await
                    else {
                        continue;
                    };
                    resolution = again;
                    if self
                        .claim_maintenance_fence(
                            resource.kind.fence_scope(),
                            &resolution.service_id,
                            None,
                        )
                        .await
                    {
                        self.store
                            .touch_resource_maintenance(
                                project_id,
                                &resource,
                                &resolution.service_id,
                                labels,
                                signal,
                            )
                            .await;
                    }
                }
                if resource.kind == NonServiceResourceKind::Host {
                    self.link_host_to_proxmox_guest(
                        project_id,
                        &resolution.service_id,
                        &resource.identifier,
                    )
                    .await;
                    let host_id_attribute = resource
                        .facts
                        .iter()
                        .find(|(column, _)| *column == "hostId")
                        .map(|(_, value)| value.as_str());
                    self.link_host_to_openstack(
                        project_id,
                        &resolution.service_id,
                        &resource.identifier,
                        host_id_attribute,
                    )
                    .await;
                }
            }
            if resource.kind == NonServiceResourceKind::DatabaseServer && resource.owns_batch {
                is_a_database_s = true;
            }
            kept.push((resource, resolution));
        }
        kept
    }

    /// The entity a resource's telemetry is filed under, with its retention overrides. Keeps
    /// every resource the attributes name ([`Self::keep_resources`]), and the serverless
    /// function's instance among them.
    pub async fn resolve_primary_entity(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
        batch: Batch,
    ) -> Result<ResolvedPrimaryEntity, ServiceResolutionError> {
        let resolved = self
            .resolve_primary_entity_and_parents(project_id, attributes, filing, batch)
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
        batch: Batch,
    ) -> Result<ResolvedPrimaryEntity, ServiceResolutionError> {
        let labels = extract_oneuptime_label_names(attributes);
        let unknown = ResolvedPrimaryEntity {
            entity: PrimaryEntity {
                id: project_id.to_string(),
                entity_type: UNKNOWN_ENTITY_TYPE,
            },
            entity_name: None,
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
            infra_ids: BTreeMap::new(),
            database: None,
        };

        // 1. RUM clients (browser/mobile keys or RUM resource attributes) belong to
        // their `RumApplication`, never a backend `Service` or `Host`.
        let rum_kind = filing
            .public_key_client
            .or_else(|| rum_client_kind_of_resource(attributes));
        if let Some(client) = rum_kind {
            let app_identifier = filing
                .pinned_service_name
                .map(js_trim)
                .filter(|s| !s.is_empty())
                .or_else(|| string_attribute(attributes, "service.name"));
            let Some(app_identifier) = app_identifier else {
                return Ok(unknown);
            };
            let application = discovery::rum_application(app_identifier, client, attributes);
            return Ok(self
                .keep_resources(project_id, vec![application], &labels, batch.signal)
                .await
                .into_iter()
                .next()
                .map_or(unknown, |(_, resolution)| ResolvedPrimaryEntity {
                    entity: PrimaryEntity {
                        id: resolution.service_id,
                        entity_type: RUM_APPLICATION_ENTITY_TYPE,
                    },
                    entity_name: Some(app_identifier.to_string()),
                    retain_telemetry_data_for_days: resolution.retain_telemetry_data_for_days,
                    telemetry_retention_config: resolution.telemetry_retention_config,
                    infra_ids: BTreeMap::new(),
                    database: None,
                }));
        }

        // 2. Every resource the attributes name is kept, whoever owns the batch: the service
        // on a host keeps the host (`#14440` Finding 2).
        let discovered = discovery::discover(attributes, batch);
        let database = discovered
            .iter()
            .find_map(|resource| resource.database.clone());
        let kept = self
            .keep_resources(project_id, discovered, &labels, batch.signal)
            .await;
        let infra_ids: BTreeMap<NonServiceResourceKind, String> = kept
            .iter()
            .map(|(resource, resolution)| (resource.kind, resolution.service_id.clone()))
            .collect();

        // 3. A named service (`pinned_service_name` -> `service.name` -> header -> container)
        // owns the batch; else the first resource that can.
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
            return Ok(ResolvedPrimaryEntity {
                entity: PrimaryEntity {
                    id: resolution.service_id,
                    entity_type: SERVICE_ENTITY_TYPE,
                },
                entity_name: Some(truncated_name),
                retain_telemetry_data_for_days: resolution.retain_telemetry_data_for_days,
                telemetry_retention_config: resolution.telemetry_retention_config,
                infra_ids,
                database,
            });
        }
        let owner = kept.into_iter().find(|(resource, _)| resource.owns_batch);
        Ok(match owner {
            Some((resource, resolution)) => ResolvedPrimaryEntity {
                entity: PrimaryEntity {
                    id: resolution.service_id,
                    entity_type: resource.kind.entity_type(),
                },
                // A database's telemetry is called what it is shown as (`database/<name>`),
                // `Database` when it names no engine or endpoint.
                entity_name: if resource.kind == NonServiceResourceKind::DatabaseServer {
                    resource.name
                } else {
                    Some(resource.identifier)
                },
                retain_telemetry_data_for_days: resolution.retain_telemetry_data_for_days,
                telemetry_retention_config: resolution.telemetry_retention_config,
                infra_ids,
                database,
            },
            None => ResolvedPrimaryEntity {
                infra_ids,
                database,
                ..unknown
            },
        })
    }

    /// Computes OneUptime cross-cutting resource attribution stamps
    /// (`oneuptime.service.*`, `oneuptime.host.*`, `oneuptime.docker.host.*`,
    /// `oneuptime.podman.host.*`, `oneuptime.kubernetes.cluster.*`,
    /// `oneuptime.database.server.*`) matching `Telemetry.ts:525-596`.
    pub async fn resolve_resource_stamps(
        &self,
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

        // What a service, or another owner, runs on: each stamped by its row and its name.
        for (kind, prefix, name) in [
            (
                NonServiceResourceKind::KubernetesCluster,
                "oneuptime.kubernetes.cluster",
                string_attribute(attributes, "k8s.cluster.name"),
            ),
            (
                NonServiceResourceKind::DockerHost,
                "oneuptime.docker.host",
                discovery::container_host_name(attributes),
            ),
            (
                NonServiceResourceKind::PodmanHost,
                "oneuptime.podman.host",
                discovery::container_host_name(attributes),
            ),
            (
                NonServiceResourceKind::Host,
                "oneuptime.host",
                string_attribute(attributes, "host.name"),
            ),
        ] {
            let id_key = format!("{prefix}.id");
            if stamps.contains_key(&id_key) {
                continue;
            }
            if let (Some(id), Some(name)) = (resolved.infra_ids.get(&kind), name) {
                stamps.insert(id_key, id.clone());
                stamps.insert(format!("{prefix}.name"), name.to_string());
            }
        }

        // The names the pages filter by, where the resource wrote them another way: a cloud
        // platform by its one name, a Function App by the function its row is found by, and
        // an IoT fleet as OneUptime stores it.
        if let Some(platform) = string_attribute(attributes, "cloud.platform") {
            let normalized = cloud_platform::normalize_platform(platform);
            if normalized != platform {
                stamps.insert(
                    "resource.cloud.platform".to_string(),
                    normalized.to_string(),
                );
            }
        }
        if let Some((name, true)) = discovery::serverless_function(attributes) {
            stamps.insert("resource.faas.name".to_string(), name.to_string());
        }
        if let (Some(sent), Some(fleet_id)) = (
            string_attribute(attributes, "iot.fleet.name"),
            resolved.infra_ids.get(&NonServiceResourceKind::IoTFleet),
        ) {
            if let Some(stored) = self.stored_fleet_name(fleet_id).await {
                if stored != sent && same_text(&stored) == same_text(sent) {
                    stamps.insert("resource.iot.fleet.name".to_string(), stored);
                }
            }
        }

        // The database the rows are of, found in its row, whatever owns them: its id, which
        // monitors link by, and what it is shown as (`getAttributesForDatabaseServerIdAndName`).
        if let (Some(id), Some(name)) = (resolved.database_id(), resolved.database_name()) {
            stamps.insert("oneuptime.database.server.id".to_string(), id.to_string());
            stamps.insert("oneuptime.database.server.name".to_string(), name);
        }

        stamps
    }

    /// `getStoredIoTFleetName`: what an IoT fleet is called now, read once a minute.
    async fn stored_fleet_name(&self, fleet_id: &str) -> Option<String> {
        if let Some(name) = self.fleet_names.get(fleet_id).await.ok().flatten() {
            return Some(name);
        }
        let name: Option<String> =
            sqlx::query_scalar(r#"SELECT "name" FROM "IoTFleet" WHERE "_id" = $1::uuid"#)
                .bind(fleet_id)
                .fetch_optional(self.pg_pool()?)
                .await
                .ok()
                .flatten();
        let name = name
            .map(|name| js_trim(&name).to_string())
            .filter(|name| !name.is_empty())?;
        let _ = self
            .fleet_names
            .set(fleet_id, name.clone(), Duration::from_secs(60))
            .await;
        Some(name)
    }

    /// What a resource's row is remembered by, in this process and in the shared cache: its
    /// kind and identifier, case aside - but a database's address as its telemetry said it.
    fn resource_cache_keys(project_id: &str, resource: &DiscoveredResource) -> (String, String) {
        let identity = if resource.database.is_some() {
            resource.identifier.clone()
        } else {
            same_text(&resource.identifier)
        };
        let key = format!("{project_id}:{}:{identity}", resource.kind.cache_prefix());
        let shared_key = format!("{RESOURCE_RESOLUTION_CACHE_NAMESPACE}-{key}");
        (key, shared_key)
    }

    /// Forgets the row a resource was remembered by (`DiscoveredResourceIdCache.forget`).
    async fn forget_resource(&self, project_id: &str, resource: &DiscoveredResource) {
        let (key, shared_key) = Self::resource_cache_keys(project_id, resource);
        let _ = self.resource_resolutions.delete(&key).await;
        let _ = self.shared.delete(&shared_key).await;
    }

    async fn resolve_non_service_resource(
        &self,
        project_id: &str,
        resource: &DiscoveredResource,
    ) -> Option<ServiceResolution> {
        let (key, shared_key) = Self::resource_cache_keys(project_id, resource);
        if let Some(memoed) = read_resolution(&self.resource_resolutions, &key).await {
            return Some(memoed);
        }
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
        let found = match resource.database.as_deref() {
            Some(report) => self
                .store
                .find_or_create_database(project_id, report)
                .await
                .map(|found| found.map(|found| (found.resolution, found.cacheable))),
            None => self
                .store
                .find_or_create_resource(project_id, resource)
                .await
                .map(|found| found.map(|resolution| (resolution, true))),
        };
        match found {
            Ok(Some((resolved, cacheable))) => {
                if cacheable {
                    let json = serde_json::to_string(&resolved).unwrap_or_default();
                    let _ = self
                        .resource_resolutions
                        .set(&key, json.clone(), SERVICE_RESOLUTION_CACHE_TTL)
                        .await;
                    let _ = self
                        .shared
                        .set(&shared_key, json, SERVICE_RESOLUTION_CACHE_TTL)
                        .await;
                }
                Some(resolved)
            }
            Ok(None) => None,
            Err(err) => {
                tracing::debug!(
                    project_id,
                    kind = resource.kind.entity_type(),
                    identifier = resource.identifier.as_str(),
                    error = %err,
                    "Non-service resource resolution failed; falling back to Unknown"
                );
                None
            }
        }
    }

    /// `tryLinkHostToProxmoxGuest`: a host called what a Proxmox guest of its project is
    /// called is (almost certainly) the agent running inside that guest, so the host is
    /// linked to the guest's cluster and their pages show each other. On the host's
    /// maintenance fence, so at most one look a host a window; a link made, or found, is
    /// remembered for a day, a miss not at all. Best effort: finding a host never waits on
    /// the Proxmox inventory.
    async fn link_host_to_proxmox_guest(&self, project_id: &str, host_id: &str, host_name: &str) {
        let cache_key = format!("{HOST_PROXMOX_LINK_CACHE_NAMESPACE}:{project_id}:{host_id}");
        if self.shared.get(&cache_key).await.ok().flatten().is_some() {
            return;
        }
        match self
            .store
            .link_host_to_proxmox_guest(project_id, host_id, host_name)
            .await
        {
            Ok(true) => {
                let _ = self
                    .shared
                    .set(&cache_key, "1".to_string(), HOST_PROXMOX_LINK_CACHE_TTL)
                    .await;
            }
            Ok(false) => {}
            Err(err) => {
                tracing::warn!("Host -> Proxmox guest link failed for host {host_id}: {err}");
            }
        }
    }

    /// `tryLinkHostToOpenStack`: a host that is a part of an OpenStack cloud, the instance its
    /// `host.id` names or a hypervisor its name matches, is linked to that cloud, and its
    /// services are drawn under that part in Topology. On the host's maintenance fence; a link
    /// made, or found, is remembered for a day, a miss not at all. Best effort: finding a host
    /// never waits on the OpenStack inventory.
    async fn link_host_to_openstack(
        &self,
        project_id: &str,
        host_id: &str,
        host_name: &str,
        host_id_attribute: Option<&str>,
    ) {
        let cache_key = format!("{HOST_OPENSTACK_LINK_CACHE_NAMESPACE}:{project_id}:{host_id}");
        let is_linked = self.shared.get(&cache_key).await.ok().flatten().is_some();
        if !is_linked {
            match self
                .store
                .link_host_to_openstack(project_id, host_id, host_name, host_id_attribute)
                .await
            {
                Ok(true) => {
                    let _ = self
                        .shared
                        .set(&cache_key, "1".to_string(), HOST_OPENSTACK_LINK_CACHE_TTL)
                        .await;
                }
                // Nothing matches, or two parts do: the next window looks again.
                Ok(false) => return,
                Err(err) => {
                    tracing::warn!("Host -> OpenStack link failed for host {host_id}: {err}");
                    return;
                }
            }
        }
        // Every window, not once a day: a map leaves out what has not reported inside its
        // time range, and an instance can move.
        if let Err(err) = self
            .store
            .place_host_in_topology(project_id, host_id, host_name)
            .await
        {
            tracing::warn!("Host -> OpenStack link failed for host {host_id}: {err}");
        }
    }

    /// Whether the maintenance of `entity_id` is this process's to do now: at most once a
    /// window, on one process.
    pub(crate) async fn claim_maintenance_fence(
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

    /// Lets go of a fence whose maintenance failed, so that the next batch does it
    /// (`releaseMaintenanceFences`).
    pub(crate) async fn release_maintenance_fence(&self, scope: &str, entity_id: &str) {
        let fence_key = format!("otel-maintenance-fence-{scope}:{entity_id}");
        let _ = self.shared.delete(&fence_key).await;
        let _ = self.maintenance_fences.delete(&fence_key).await;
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

    /// The project's service named `service_name` for a source that names nothing else (the
    /// syslog a probe forwards), as Node's `telemetryServiceFromName` files one: found or
    /// created ([`Self::resolve_service`], its name cut to what a service's name holds), and
    /// seen - its `lastSeenAt` moved on - at most once a fence's window.
    pub async fn resolve_named_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        let name = truncate_utf16(service_name, SERVICE_NAME_MAX_LENGTH);
        let resolution = self.resolve_service(project_id, &name).await?;
        if self
            .claim_maintenance_fence("service", &resolution.service_id, None)
            .await
        {
            self.store
                .touch_service_maintenance(project_id, &resolution.service_id, &[])
                .await;
        }
        Ok(resolution)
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
