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
//!    (`service-resolution`). A row that is deleted or renamed is looked for again
//!    ([`TelemetryConfigVersions::names_generation`]).
//! 3. Others are filed under the first of the resources their attributes name that can own
//!    telemetry ([`crate::discovery::discover`]), inheriting that resource's retention
//!    overrides. Every resource they name is kept, whoever owns them.
//! 4. Telemetry with no service or discoverable resource falls back to the
//!    project as `Unknown`.

use crate::auth::{TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType};
use crate::auto_create_budget::AutoCreateBudget;
use crate::cache_room::CacheRoom;
use crate::change_detection::ChangeDetector;
use crate::correlation::{entity_key, EntityType};
use crate::database_servers::{
    Claim, CollectorReport, DatabaseServerRow, DatabaseServerWrites, DiscoverySource,
    NewDatabaseServer,
};
use crate::discovery::{
    self, cloud_platform, Batch, DatabaseReport, DiscoveredResource, Heartbeat,
};
use crate::entity_registry::{
    all_said, details_said, digest, extract_registry_entities, reconcile_entities_in_pg,
    registry_signature, write_items, write_relationships, ExtractedRegistryEntity, Teller,
};
use crate::inventory::heartbeat as resource_heartbeat;
use crate::inventory::openstack::links as openstack_links;
use crate::inventory::snapshot_throttle::with_jitter;
use crate::inventory::xcp_ng;
use crate::kept_names::{in_a_key, kept_name};
use crate::metric_catalog::{index_metric_name_service_name_map, MetricTypeEntry};
use crate::otlp_codec::{AnyValue, KeyValue};
use crate::retention_edition::RetentionOverrides;
use crate::telemetry_config::TelemetryConfigVersions;
use crate::ttl_cache::TtlCache;
use crate::validation::TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS;
use async_trait::async_trait;
use axum::http::HeaderMap;
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend, ServerCache, ValkeyCacheBackend};
use ou_config::{each_once, EnvSource};
use ou_databases::endpoint::Scope;
use ou_databases::evidence::Evidence;
use ou_databases::resolver::{shown_name, FALLBACK_NAME as DATABASE_FALLBACK_NAME};
use ou_databases::system::normalize as normalize_engine;
use ou_db_pg::{PgService, PgServiceConfig, Slug, SqlxPgExecutor};
use ou_model_hooks::resource_feeds::write_discovered_line;
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, queue_rules_of_discovered_resource,
};
use ou_model_hooks::DashboardUrl;
use parking_lot::Mutex;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, QueryBuilder};
use std::collections::BTreeMap;
use std::future::Future;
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
/// The attribute of a row filed under a `Service` that holds the name its telemetry came under.
pub(crate) const SERVICE_NAME_STAMP: &str = "oneuptime.service.name";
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
/// A client of a RUM application seen again within this many minutes is not written again
/// either, whichever server saw it.
const RUM_CLIENT_RESIGHTING_WINDOW_MINUTES: i32 = 4;

/// Maintenance fence TTL for per-entity `lastSeenAt` and label promotion (5 minutes).
const MAINTENANCE_FENCE_TTL: Duration = Duration::from_secs(5 * 60);
/// How long what a batch says of its resource's entities is not looked at again when another kind of
/// telemetry says the same. Shorter than the fence of a kind, so that it is over when that opens.
const SAID_WINDOW: Duration = Duration::from_secs(4 * 60 + 30);
/// How often a service is marked as seen while its telemetry arrives (`LAST_SEEN_THROTTLE_SECONDS`).
const SERVICE_SEEN_WINDOW: Duration = Duration::from_secs(60);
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
/// How many labels a resource may give a project. People write them by hand, a few for an agent.
pub const MAX_LABELS_OF_A_RESOURCE: usize = 100;
/// How long a resolution is kept in the shared cache.
pub const SERVICE_RESOLUTION_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
/// How long this process goes by a resolution before it asks the shared cache again: that a row is
/// gone may have been noticed on another server (`DISCOVERED_RESOURCE_ID_L1_TTL_IN_MS`).
const RESOLUTION_MEMO_TTL: Duration = Duration::from_secs(60);
/// How many resolutions this process keeps.
pub const SERVICE_RESOLUTION_CACHE_MAX_ENTRIES: u64 = 20_000;
/// The namespace of the shared cache's Docker container names, by container id.
pub const DOCKER_CONTAINER_NAME_CACHE_NAMESPACE: &str = "docker-container-name";
/// The namespace of the shared cache's Podman container names, by container id.
pub const PODMAN_CONTAINER_NAME_CACHE_NAMESPACE: &str = "podman-container-name";
/// How long the shared cache keeps a container's name.
pub const CONTAINER_NAME_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long it keeps the names of the containers a project has no more room for: their metrics
/// say them again long before.
const MORE_CONTAINER_NAMES_CACHE_TTL: Duration = Duration::from_secs(15 * 60);
/// What the names of a project's containers take of the shared cache at most, some 60,000 of them.
const MAX_CONTAINER_NAME_BYTES_PER_PROJECT: usize = 16 * 1024 * 1024;
/// What those of all projects take at most.
const MAX_CONTAINER_NAME_BYTES: usize = 48 * 1024 * 1024;
/// How long this process remembers a container's name.
const CONTAINER_NAME_MEMO_TTL: Duration = Duration::from_secs(60);
/// How many container names this process remembers.
const CONTAINER_NAME_MEMO_MAX_ENTRIES: u64 = 10_000;

/// The longest name a `Service` row holds (`ColumnLength.ShortText`), in UTF-16 units as
/// Node counts them.
pub const SERVICE_NAME_MAX_LENGTH: usize = 100;
/// How many services of a project may be called alike, with a number behind the name.
const MAX_SERVICES_CALLED_ALIKE: usize = 100;
/// How long this process remembers that a service could be neither found nor created.
const UNRESOLVED_SERVICE_MEMO_TTL: Duration = Duration::from_secs(60);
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

/// `$2` is the name as it was sent. PostgreSQL lower-cases it and the row's: some letters, as the
/// `İ`, it lower-cases in another way than this process, and its way is that in which no two
/// resources of a project are given the same name. Where two have it all the same, the row is the
/// one that is spelled so, else the oldest.
const FIND_BY_TELEMETRY_NAME_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "Service" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("telemetryServiceName") = LOWER($2) ORDER BY "telemetryServiceName" = $2 DESC, "createdAt" ASC LIMIT 1"#;
const FIND_BY_NAME_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "Service" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND "telemetryServiceName" IS NULL AND LOWER(name) = LOWER($2) ORDER BY name = $2 DESC, "createdAt" ASC LIMIT 1"#;
/// No row when the service is there already, or when another one has the name.
const CREATE_SQL: &str = r#"INSERT INTO "Service" ("projectId", name, slug, description, "telemetryServiceName", "serviceColor", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $4, $4, $5, 1, 'System') ON CONFLICT DO NOTHING RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

const FIND_LABEL_BY_NAME_SQL: &str = r#"SELECT _id::text FROM "Label" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER(name) = LOWER($2) ORDER BY name = $2 DESC, "createdAt" ASC LIMIT 1"#;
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

    /// The severities or statuses that can have days of their own: what
    /// [`log_severity_retention_bucket`] and [`span_status_retention_bucket`] answer.
    pub fn retention_buckets(self) -> &'static [&'static str] {
        match self {
            Self::Logs => &[
                "Fatal",
                "Error",
                "Warning",
                "Information",
                "Debug",
                "Trace",
                "Unspecified",
            ],
            Self::Traces => &["0", "1", "2"],
            Self::Metrics | Self::Profiles | Self::SecurityEvents => &[],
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
/// Finally clamped to `max_retention_days` when positive, and to
/// [`TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS`]: a longer number saved before it was refused would
/// add up to a day that no date reaches.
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
    max_retention_days
        .filter(|&most| most > 0)
        .map_or(resolved, |most| resolved.min(most))
        .min(TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS)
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
    /// Whether `entity_name` for a `Service` came from a fallback/external source
    /// (`pinned_service_name`, `x-oneuptime-service-name` header, or Docker/Podman container name)
    /// rather than from a resource `service.name` attribute.
    pub(crate) service_name_from_fallback: bool,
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
    /// Every kind.
    const ALL: [Self; 16] = [
        Self::Host,
        Self::DockerHost,
        Self::PodmanHost,
        Self::KubernetesCluster,
        Self::RumApplication,
        Self::ProxmoxCluster,
        Self::OpenStackCloud,
        Self::VMwareVCenter,
        Self::CephCluster,
        Self::StorageArray,
        Self::XcpNgPool,
        Self::DockerSwarmCluster,
        Self::ServerlessFunction,
        Self::CloudResource,
        Self::IoTFleet,
        Self::DatabaseServer,
    ];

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
    /// Whether it is found by a machine's name, which is kept in one spelling
    /// ([`crate::canonicalize_entity_value`]).
    fn is_a_machine(self) -> bool {
        matches!(self, Self::Host | Self::DockerHost | Self::PodmanHost)
    }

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

/// The table of the services.
pub(crate) const SERVICE_TABLE: &str = "Service";

/// The tables of the services and other resources that telemetry is filed under by name.
pub(crate) fn named_tables() -> impl Iterator<Item = &'static str> {
    let resources = NonServiceResourceKind::ALL.map(|kind| kind.table().table);
    std::iter::once(SERVICE_TABLE).chain(resources)
}

/// Whether telemetry finds the rows of `table` by the name in their `column`.
pub(crate) fn finds_rows_by(table: &str, column: &str) -> bool {
    if table == SERVICE_TABLE {
        return matches!(column, "telemetryServiceName" | "name");
    }
    NonServiceResourceKind::ALL.into_iter().any(|kind| {
        let resources = kind.table();
        resources.table == table && resources.identity == column
    })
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
/// `<dimension>:<value>` project label names, the first [`MAX_LABELS_OF_A_RESOURCE`] of them
/// (`OneuptimeLabel.extractOneuptimeLabelNames`).
pub fn extract_oneuptime_label_names(attributes: &[KeyValue]) -> Vec<String> {
    let name_of = |attribute: &KeyValue| {
        let rest = attribute
            .key
            .strip_prefix(ONEUPTIME_LABEL_ATTRIBUTE_PREFIX)?;
        let AnyValue::String(value) = &attribute.value else {
            return None;
        };
        let (dimension, value) = (js_trim(rest), js_trim(value));
        if dimension.is_empty() || value.is_empty() {
            return None;
        }
        let name = format!("{dimension}:{value}");
        Some(name.chars().take(MAX_LABEL_NAME_LENGTH).collect::<String>())
    };
    let mut names = each_once(attributes.iter().filter_map(name_of));
    names.truncate(MAX_LABELS_OF_A_RESOURCE);
    names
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

    /// What the kind is called on a batch's resources and in the row of its app.
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Browser => "browser",
            Self::Mobile => "mobile",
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

    /// The kind of RUM client a resource with `attributes` is from: what the request's key is
    /// for, or else what the resource says; `None` for a backend's.
    pub(crate) fn rum_client(&self, attributes: &[KeyValue]) -> Option<RumClientKind> {
        self.public_key_client
            .or_else(|| rum_client_kind_of_resource(attributes))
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

/// Why a resource could not be filed under its service, or under its own row.
#[derive(Debug, Error)]
pub enum ServiceResolutionError {
    /// The store did not answer. It may the next time, so the telemetry is to be sent again.
    #[error("the service store failed: {0}")]
    Store(String),
    /// The service could be neither created nor found, and can not be the next time either.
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
    /// finds it: one whose telemetry name is that name, case and surrounding white space aside,
    /// else one with no telemetry name whose name is. Of two, the one spelled so, else the oldest.
    async fn find_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError>;

    /// A new service of the project whose telemetry names it `service_name`, or the one that
    /// another process created a moment before. It is called so too, or `service_name (2)` when
    /// another service is.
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

    /// Best-effort fenced maintenance for a resolved `Service` row: updates `lastSeenAt` and
    /// the columns its resource fills (`facts`; one it does not say keeps its value), and
    /// promotes `oneuptime.label.*` attributes into project `Label` / `ServiceLabel` rows.
    /// Whether the row is still there: a service deleted while its id was remembered is not.
    async fn touch_service_maintenance(
        &self,
        _project_id: &str,
        _service_id: &str,
        _facts: &[(&'static str, String)],
        _labels: &[String],
    ) -> bool {
        true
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

    /// A serverless function's instance was seen now
    /// (`ServerlessFunctionInstanceService.recordInstance`).
    async fn record_serverless_instance(
        &self,
        _project_id: &str,
        _serverless_function_id: &str,
        _instance_name: &str,
    ) -> Result<(), ServiceResolutionError> {
        Ok(())
    }

    /// A RUM application was seen now on a client, the platform of a browser or the model of a
    /// phone (`RumApplicationClientService.recordClient`).
    async fn record_rum_client(
        &self,
        _project_id: &str,
        _rum_application_id: &str,
        _client_name: &str,
        _kind: RumClientKind,
    ) -> Result<(), ServiceResolutionError> {
        Ok(())
    }

    /// Underlying PostgreSQL pool when this store is backed by PostgreSQL.
    fn pg_pool(&self) -> Option<&PgPool> {
        None
    }
}

mod pg_store;
mod resolver;

pub use pg_store::PgTelemetryServiceStore;
use resolver::*;
pub use resolver::{rum_client_kind_of_resource, TelemetryServiceResolver};
pub(crate) use resolver::{same_text, truncate_utf16};
