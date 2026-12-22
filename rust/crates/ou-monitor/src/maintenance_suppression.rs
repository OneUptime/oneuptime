//! Resource-scoped and per-series Scheduled Maintenance suppression
//! (`MonitorMaintenanceSuppression.ts`, `OpenStackMaintenanceParts.ts`, issue `#11746`).
//!
//! Complements the monitor-level `disableActiveMonitoringBecauseOfScheduledMaintenanceEvent`
//! flag (which only fires when a monitor itself is attached to a maintenance event):
//!
//! 1. **Per-series suppression** (grouped / wildcard monitors): suppresses incident and alert
//!    creation for individual breaching series whose underlying resource (Host, DockerHost,
//!    PodmanHost, KubernetesCluster, ProxmoxCluster, OpenStackCloud / OpenStack hypervisor or
//!    availability zone, VMwareVCenter, XcpNgPool, CephCluster, StorageArray,
//!    DockerSwarmCluster, IoTFleet, Service, or DatabaseServer) is inside an ongoing
//!    Scheduled Maintenance window, while peer resources outside the window keep alerting.
//! 2. **Whole-monitor suppression** (ungrouped monitors whose configuration names one or more
//!    DatabaseServer, CloudResource, or Data Observability DataStore): silences creation when
//!    every resource named by the monitor's configuration is under an ongoing maintenance window.
//!    Status timelines still update normally (except OpenStack per-series monitors whose every
//!    breaching series is under maintenance) and open records still auto-resolve.
//!
//! Cached per-project for 60 seconds keyed by the shared Valkey generation namespace
//! `"monitor-maintenance-suppression-generation"` bumped by
//! `ou-workers/src/executors/scheduled_maintenance.rs` whenever maintenance events transition
//! state, so changes propagate immediately across pods.

use crate::criteria::PerSeriesMatch;
use crate::criteria_types::monitor_type;
use crate::evaluation_summary::{MonitorEvaluationEvent, MonitorEvaluationSummary};
use crate::json::truthy;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_domain_core::openstack_reach::hosts_of_zone;
use ou_workers::monitor_resources::refs::series_refs;
use ou_workers::monitor_resources::steps::{step_refs, steps_of};
use ou_workers::monitor_resources::{ResolvedResources, ResourceKind};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Shared cache generation namespace matching `MonitorMaintenanceSuppression.CACHE_NAMESPACE`
/// and `ou-workers/src/executors/scheduled_maintenance.rs`.
pub const MAINTENANCE_SUPPRESSION_NAMESPACE: &str = "monitor-maintenance-suppression-generation";

/// Local cache entry TTL (`MonitorMaintenanceSuppression.CACHE_TTL_MS`).
pub const MAINTENANCE_SUPPRESSION_CACHE_TTL: Duration = Duration::from_secs(60);

/// Maximum cached project entries (`MonitorMaintenanceSuppression.MAX_CACHED_PROJECTS`).
pub const MAX_CACHED_PROJECTS: usize = 10_000;

/// Maximum rows loaded per project (`LIMIT_PER_PROJECT`).
const LIMIT_PER_PROJECT: i64 = 10_000;

/// Metric filter attribute for Data Observability data stores (`DataObservabilityAttribute.DataStoreId`).
const DATA_STORE_ID_ATTR: &str = "oneuptime.data.store.id";

/// Metric filter attribute for Data Observability checks (`DataCheckAttribute.CheckId`).
const DATA_CHECK_ID_ATTR: &str = "oneuptime.data.check.id";

/// OpenStack series labels naming a host/hypervisor (`OPENSTACK_SERIES_HOST_LABELS`).
const OPENSTACK_SERIES_HOST_LABELS: [&str; 4] = [
    "hostname",
    "hypervisor_hostname",
    "openstack.hypervisor.name",
    "host",
];

/// OpenStack series label naming a region (`OPENSTACK_SERIES_REGION_LABEL`).
const OPENSTACK_SERIES_REGION_LABEL: &str = "openstack.region.name";

/// IDs and identifier names of one resource kind currently inside an ongoing maintenance window.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceKeySet {
    pub ids: HashSet<String>,
    pub names: HashSet<String>,
}

impl ResourceKeySet {
    fn is_empty(&self) -> bool {
        self.ids.is_empty() && self.names.is_empty()
    }

    fn insert_id(&mut self, id: String) {
        if !id.is_empty() {
            self.ids.insert(id);
        }
    }

    fn insert_name(&mut self, name: Option<String>) {
        if let Some(n) = name.filter(|s| !s.is_empty()) {
            self.names.insert(n);
        }
    }
}

/// One part (hypervisor or expanded availability zone) of an OpenStack cloud under maintenance
/// (`OpenStackMaintainedPart`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackMaintainedPart {
    pub region_name: Option<String>,
    pub host_names: Vec<String>,
}

/// One OpenStack cloud with partial maintenance windows (`OpenStackMaintainedCloud`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenStackMaintainedCloud {
    pub cloud_id: String,
    pub cloud_name: Option<String>,
    pub parts: Vec<OpenStackMaintainedPart>,
}

/// Snapshot of every resource under an ongoing Scheduled Maintenance window in one project
/// (`MaintainedResourceKeys`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MaintainedResourceKeys {
    pub hosts: ResourceKeySet,
    pub docker_hosts: ResourceKeySet,
    pub podman_hosts: ResourceKeySet,
    pub kubernetes_clusters: ResourceKeySet,
    pub proxmox_clusters: ResourceKeySet,
    pub open_stack_clouds: ResourceKeySet,
    pub open_stack_parts: Vec<OpenStackMaintainedCloud>,
    pub vmware_vcenters: ResourceKeySet,
    pub xcp_ng_pools: ResourceKeySet,
    pub ceph_clusters: ResourceKeySet,
    pub storage_arrays: ResourceKeySet,
    pub docker_swarm_clusters: ResourceKeySet,
    pub iot_fleets: ResourceKeySet,
    pub services: ResourceKeySet,
    pub data_store_ids: HashSet<String>,
    pub database_servers: ResourceKeySet,
    pub cloud_resources: ResourceKeySet,
}

impl MaintainedResourceKeys {
    /// Returns `true` when at least one resource of any kind is under an ongoing window.
    pub fn has_any(&self) -> bool {
        !self.hosts.is_empty()
            || !self.docker_hosts.is_empty()
            || !self.podman_hosts.is_empty()
            || !self.kubernetes_clusters.is_empty()
            || !self.proxmox_clusters.is_empty()
            || !self.open_stack_clouds.is_empty()
            || !self.open_stack_parts.is_empty()
            || !self.vmware_vcenters.is_empty()
            || !self.xcp_ng_pools.is_empty()
            || !self.ceph_clusters.is_empty()
            || !self.storage_arrays.is_empty()
            || !self.docker_swarm_clusters.is_empty()
            || !self.iot_fleets.is_empty()
            || !self.services.is_empty()
            || !self.data_store_ids.is_empty()
            || !self.database_servers.is_empty()
            || !self.cloud_resources.is_empty()
    }

    fn key_set_for_kind(&self, kind: ResourceKind) -> Option<&ResourceKeySet> {
        match kind {
            ResourceKind::Host => Some(&self.hosts),
            ResourceKind::DockerHost => Some(&self.docker_hosts),
            ResourceKind::PodmanHost => Some(&self.podman_hosts),
            ResourceKind::KubernetesCluster => Some(&self.kubernetes_clusters),
            ResourceKind::Service => Some(&self.services),
            ResourceKind::ProxmoxCluster => Some(&self.proxmox_clusters),
            ResourceKind::OpenStackCloud => Some(&self.open_stack_clouds),
            ResourceKind::VMwareVCenter => Some(&self.vmware_vcenters),
            ResourceKind::XcpNgPool => Some(&self.xcp_ng_pools),
            ResourceKind::CephCluster => Some(&self.ceph_clusters),
            ResourceKind::DockerSwarmCluster => Some(&self.docker_swarm_clusters),
            ResourceKind::IoTFleet => Some(&self.iot_fleets),
            ResourceKind::DatabaseServer => Some(&self.database_servers),
            ResourceKind::StorageArray => Some(&self.storage_arrays),
            ResourceKind::CloudResource => Some(&self.cloud_resources),
            ResourceKind::NetworkDevice => None,
        }
    }
}

/// Outcome of evaluating scheduled maintenance suppression for one monitor evaluation
/// (`MonitorMaintenanceSuppressionResult`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonitorMaintenanceSuppressionResult {
    pub suppressed_series_fingerprints: HashSet<String>,
    pub suppressing_database_server_ids: Vec<String>,
    pub suppressing_cloud_resource_ids: Vec<String>,
    pub suppressing_data_store_ids: Vec<String>,
}

impl MonitorMaintenanceSuppressionResult {
    /// Returns `true` when the entire monitor evaluation is silenced by maintenance
    /// (`MonitorMaintenanceSuppression.isMonitorSuppressed`).
    pub fn is_monitor_suppressed(&self) -> bool {
        !self.suppressing_database_server_ids.is_empty()
            || !self.suppressing_cloud_resource_ids.is_empty()
            || !self.suppressing_data_store_ids.is_empty()
    }

    /// Describes the resources silencing this monitor (`describeSuppressingResources`).
    pub fn describe_suppressing_resources(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        let mut database_ids: Vec<&str> = self
            .suppressing_database_server_ids
            .iter()
            .map(String::as_str)
            .collect();
        database_ids.extend(self.suppressing_data_store_ids.iter().map(String::as_str));

        if !self.suppressing_cloud_resource_ids.is_empty() {
            if self.suppressing_cloud_resource_ids.len() == 1 {
                parts.push(format!(
                    "the cloud resource {}",
                    self.suppressing_cloud_resource_ids[0]
                ));
            } else {
                parts.push(format!(
                    "the cloud resources {}",
                    self.suppressing_cloud_resource_ids.join(", ")
                ));
            }
        }
        if !database_ids.is_empty() {
            if database_ids.len() == 1 {
                parts.push(format!("the database {}", database_ids[0]));
            } else {
                parts.push(format!("the databases {}", database_ids.join(", ")));
            }
        }
        let total = self.suppressing_cloud_resource_ids.len() + database_ids.len();
        let verb = if total == 1 { "is" } else { "are" };
        format!("{} this monitor watches {verb}", parts.join(" and "))
    }
}

/// One row of `"ScheduledMaintenanceState"` needed to determine in-progress states.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceStateRow {
    pub id: Uuid,
    pub order: i64,
    pub is_ongoing: bool,
    pub is_ended: bool,
    pub is_resolved: bool,
}

/// Computes the project's in-progress maintenance state IDs (`ScheduledMaintenanceStartUtil.getInProgressStateIds`):
/// the built-in Ongoing state plus every custom state placed strictly after Ongoing and
/// before Ended (or Resolved if Ended is absent), such as `"Verifying"`.
pub fn in_progress_state_ids(states: &[MaintenanceStateRow]) -> Vec<Uuid> {
    let ongoing_order = states.iter().find(|s| s.is_ongoing).map(|s| s.order);
    let ended_order = states
        .iter()
        .filter(|s| s.is_ended || s.is_resolved)
        .map(|s| s.order)
        .min();

    states
        .iter()
        .filter(|s| {
            if s.is_ongoing {
                return true;
            }
            if s.is_ended || s.is_resolved {
                return false;
            }
            match (ongoing_order, ended_order) {
                (Some(ongoing), Some(ended)) => s.order > ongoing && s.order < ended,
                (Some(ongoing), None) => s.order > ongoing,
                (None, _) => false,
            }
        })
        .map(|s| s.id)
        .collect()
}

/// Pure whole-monitor suppression decision for database and cloud-resource monitors
/// (`MonitorMaintenanceSuppression.getSuppressingResourceIds`): returns the silencing
/// database and cloud-resource IDs ONLY when the monitor names at least one of them AND
/// every resource named by the monitor across all resource kinds is under maintenance.
pub fn get_suppressing_resource_ids(
    resolved: &ResolvedResources,
    maintained: &MaintainedResourceKeys,
) -> (Vec<String>, Vec<String>) {
    let db_ids = resolved.ids(ResourceKind::DatabaseServer);
    let cloud_ids = resolved.ids(ResourceKind::CloudResource);
    if db_ids.is_empty() && cloud_ids.is_empty() {
        return (Vec::new(), Vec::new());
    }

    for kind in ResourceKind::ALL {
        let Some(key_set) = maintained.key_set_for_kind(kind) else {
            continue;
        };
        for id in resolved.ids(kind) {
            let lookup = if kind == ResourceKind::CloudResource {
                id.to_ascii_lowercase()
            } else {
                id.clone()
            };
            if !key_set.ids.contains(&lookup) && !key_set.ids.contains(id) {
                return (Vec::new(), Vec::new());
            }
        }
    }

    (db_ids.to_vec(), cloud_ids.to_vec())
}

/// Pure whole-monitor suppression decision for Data Observability monitors
/// (`MonitorMaintenanceSuppression.getSuppressingDataStoreIds`).
pub fn get_suppressing_data_store_ids(
    stores: &[String],
    maintained: &MaintainedResourceKeys,
) -> Vec<String> {
    if !stores.is_empty()
        && stores
            .iter()
            .all(|id| maintained.data_store_ids.contains(id))
    {
        stores.to_vec()
    } else {
        Vec::new()
    }
}

/// Pure per-series matching step (`MonitorMaintenanceSuppression.getSuppressedFingerprintsForMaintainedResources`).
pub fn get_suppressed_fingerprints_for_maintained_resources(
    matches: &[&PerSeriesMatch],
    monitor_type_str: &str,
    maintained: &MaintainedResourceKeys,
) -> HashSet<String> {
    let mut suppressed = HashSet::new();
    for m in matches {
        if m.fingerprint.is_empty() || m.labels.is_empty() {
            continue;
        }
        let refs = series_refs(&m.labels, monitor_type_str);
        let under_maintenance = intersects(refs.ids(ResourceKind::Host), &maintained.hosts.ids)
            || intersects(refs.names(ResourceKind::Host), &maintained.hosts.names)
            || intersects(
                refs.ids(ResourceKind::DockerHost),
                &maintained.docker_hosts.ids,
            )
            || intersects(
                refs.names(ResourceKind::DockerHost),
                &maintained.docker_hosts.names,
            )
            || intersects(
                refs.ids(ResourceKind::PodmanHost),
                &maintained.podman_hosts.ids,
            )
            || intersects(
                refs.names(ResourceKind::PodmanHost),
                &maintained.podman_hosts.names,
            )
            || intersects(
                refs.ids(ResourceKind::KubernetesCluster),
                &maintained.kubernetes_clusters.ids,
            )
            || intersects(
                refs.names(ResourceKind::KubernetesCluster),
                &maintained.kubernetes_clusters.names,
            )
            || intersects(
                refs.names(ResourceKind::ProxmoxCluster),
                &maintained.proxmox_clusters.names,
            )
            || intersects(
                refs.names(ResourceKind::OpenStackCloud),
                &maintained.open_stack_clouds.names,
            )
            || intersects(
                refs.names(ResourceKind::VMwareVCenter),
                &maintained.vmware_vcenters.names,
            )
            || intersects(
                refs.names(ResourceKind::XcpNgPool),
                &maintained.xcp_ng_pools.names,
            )
            || intersects(
                refs.names(ResourceKind::CephCluster),
                &maintained.ceph_clusters.names,
            )
            || intersects(
                refs.names(ResourceKind::StorageArray),
                &maintained.storage_arrays.names,
            )
            || intersects(
                refs.names(ResourceKind::DockerSwarmCluster),
                &maintained.docker_swarm_clusters.names,
            )
            || intersects(
                refs.names(ResourceKind::IoTFleet),
                &maintained.iot_fleets.names,
            )
            || intersects(refs.ids(ResourceKind::Service), &maintained.services.ids)
            || intersects(
                refs.names(ResourceKind::Service),
                &maintained.services.names,
            )
            || intersects(
                refs.ids(ResourceKind::DatabaseServer),
                &maintained.database_servers.ids,
            );

        if under_maintenance {
            suppressed.insert(m.fingerprint.clone());
        }
    }
    suppressed
}

/// Short machine name of an OpenStack host (`getOpenStackMachineOfHost`): strips `@backend`
/// suffix and domain portion after the first `.`, lower-cased.
pub fn openstack_machine_of_host(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let before_at = trimmed
        .split_once('@')
        .map_or(trimmed, |(host, _)| host)
        .trim();
    before_at
        .split_once('.')
        .map_or(before_at, |(short, _)| short)
        .trim()
        .to_ascii_lowercase()
}

/// Whether one OpenStack series is about a machine inside `parts`
/// (`isOpenStackSeriesOnMaintainedPart`).
pub fn is_openstack_series_on_maintained_part(
    labels: &Map<String, Value>,
    parts: &[OpenStackMaintainedPart],
) -> bool {
    if parts.is_empty() {
        return false;
    }
    let read_label = |key: &str| -> Option<String> {
        let prefixed = format!("resource.{key}");
        for candidate in [key, prefixed.as_str()] {
            if let Some(val) = labels
                .get(candidate)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(val.to_string());
            }
        }
        None
    };

    let machines: Vec<String> = OPENSTACK_SERIES_HOST_LABELS
        .iter()
        .filter_map(|k| read_label(k))
        .map(|raw| openstack_machine_of_host(&raw))
        .filter(|m| !m.is_empty())
        .collect();
    if machines.is_empty() {
        return false;
    }
    let region = read_label(OPENSTACK_SERIES_REGION_LABEL);

    parts.iter().any(|part| {
        if part.region_name.as_deref() != region.as_deref() {
            return false;
        }
        part.host_names.iter().any(|host_name| {
            let machine = openstack_machine_of_host(host_name);
            !machine.is_empty() && machines.contains(&machine)
        })
    })
}

/// OpenStack per-series suppression matching whole-cloud and hypervisor/AZ maintenance
/// (`MonitorMaintenanceSuppression.getOpenStackSuppressedFingerprints`).
pub fn get_openstack_suppressed_fingerprints(
    monitor_type_str: &str,
    monitor_steps: &Value,
    matches: &[&PerSeriesMatch],
    maintained: &MaintainedResourceKeys,
) -> HashSet<String> {
    let mut suppressed = HashSet::new();
    if monitor_type_str != monitor_type::OPENSTACK {
        return suppressed;
    }
    let mut clouds: Vec<(String, Option<String>)> = Vec::new();
    for step in steps_of(Some(monitor_steps)) {
        if let Some(cfg) = step.get("openstackMonitor").and_then(Value::as_object) {
            if let Some(name) = cfg
                .get("cloudIdentifier")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let id = cfg
                    .get("resourceId")
                    .and_then(|v| {
                        v.as_str()
                            .or_else(|| v.get("value").and_then(Value::as_str))
                    })
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty());
                clouds.push((name.to_string(), id));
            }
        }
    }

    let whole_cloud_under_maintenance = clouds.iter().any(|(name, id)| {
        maintained.open_stack_clouds.names.contains(name)
            || id
                .as_deref()
                .is_some_and(|cid| maintained.open_stack_clouds.ids.contains(cid))
    });

    let parts_of_cloud: Vec<&OpenStackMaintainedCloud> = maintained
        .open_stack_parts
        .iter()
        .filter(|mc| {
            clouds.iter().any(|(name, id)| {
                mc.cloud_name.as_deref() == Some(name.as_str())
                    || id
                        .as_deref()
                        .is_some_and(|cid| mc.cloud_id.eq_ignore_ascii_case(cid))
            })
        })
        .collect();

    for m in matches {
        if m.fingerprint.is_empty() {
            continue;
        }
        if whole_cloud_under_maintenance
            || parts_of_cloud
                .iter()
                .any(|cloud| is_openstack_series_on_maintained_part(&m.labels, &cloud.parts))
        {
            suppressed.insert(m.fingerprint.clone());
        }
    }
    suppressed
}

/// Whether an OpenStack per-series monitor should keep its current monitor status because
/// every breaching series of alert/incident-creating criteria is under maintenance
/// (`MonitorMaintenanceSuppression.isEveryBreachUnderMaintenance`).
pub fn is_every_breach_under_maintenance(
    monitor_type_str: &str,
    is_per_series: bool,
    status_criteria: Option<&Map<String, Value>>,
    breaching_fingerprints: &HashSet<String>,
    suppressed_fingerprints: &HashSet<String>,
) -> bool {
    if monitor_type_str != monitor_type::OPENSTACK
        || !is_per_series
        || breaching_fingerprints.is_empty()
    {
        return false;
    }
    let Some(criteria) = status_criteria else {
        return false;
    };
    if !truthy(criteria.get("createIncidents")) && !truthy(criteria.get("createAlerts")) {
        return false;
    }
    breaching_fingerprints
        .iter()
        .all(|fp| suppressed_fingerprints.contains(fp))
}

/// Records `incident-skipped` / `alert-skipped` summary events for whole-monitor suppression
/// (`MonitorMaintenanceSuppression.recordMonitorSuppressed`).
pub fn record_monitor_suppressed(
    summary: &mut MonitorEvaluationSummary,
    criteria: &Map<String, Value>,
    suppression: &MonitorMaintenanceSuppressionResult,
    now: DateTime<Utc>,
) {
    let resources = suppression.describe_suppressing_resources();
    if truthy(criteria.get("createIncidents")) {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "incident-skipped".to_string(),
            title: "Incident suppressed by scheduled maintenance".to_string(),
            message: Some(format!(
                "Skipped creating incidents because {resources} under an active scheduled maintenance window. This monitor's status still updates normally; open incidents still auto-resolve."
            )),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: None,
            not_evaluated_reason: None,
        });
    }
    if truthy(criteria.get("createAlerts")) {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "alert-skipped".to_string(),
            title: "Alert suppressed by scheduled maintenance".to_string(),
            message: Some(format!(
                "Skipped creating alerts because {resources} under an active scheduled maintenance window. This monitor's status still updates normally; open alerts still auto-resolve."
            )),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: None,
            not_evaluated_reason: None,
        });
    }
}

/// Records `incident-skipped` / `alert-skipped` summary events for a single suppressed series.
pub fn record_series_suppressed(
    summary: &mut MonitorEvaluationSummary,
    criteria: &Map<String, Value>,
    fingerprint: &str,
    now: DateTime<Utc>,
) {
    if truthy(criteria.get("createIncidents")) {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "incident-skipped".to_string(),
            title: "Incident suppressed by scheduled maintenance".to_string(),
            message: Some(
                "Skipped creating incidents for this series because its resource is under an active scheduled maintenance window."
                    .to_string(),
            ),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: Some(fingerprint.to_string()),
            not_evaluated_reason: None,
        });
    }
    if truthy(criteria.get("createAlerts")) {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "alert-skipped".to_string(),
            title: "Alert suppressed by scheduled maintenance".to_string(),
            message: Some(
                "Skipped creating alerts for this series because its resource is under an active scheduled maintenance window."
                    .to_string(),
            ),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: Some(fingerprint.to_string()),
            not_evaluated_reason: None,
        });
    }
}

type CachedMaintenanceEntry = (Instant, Arc<MaintainedResourceKeys>);

/// Per-project generation-keyed cache of maintained resources backed by Valkey and PostgreSQL
/// (`MonitorMaintenanceSuppression`).
#[derive(Clone, Default)]
pub struct MaintenanceSuppressionCache {
    cache: Option<Arc<dyn CacheBackend>>,
    entries: Arc<Mutex<HashMap<String, CachedMaintenanceEntry>>>,
}

impl std::fmt::Debug for MaintenanceSuppressionCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MaintenanceSuppressionCache")
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl MaintenanceSuppressionCache {
    /// Creates an uncached reader (queries PostgreSQL directly on each breaching evaluation).
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a cache keyed by the shared Valkey generation token under
    /// [`MAINTENANCE_SUPPRESSION_NAMESPACE`].
    pub fn with_cache(cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            cache: Some(cache),
            entries: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Drops all in-process cached project snapshots.
    pub fn clear(&self) {
        self.entries.lock().clear();
    }

    /// Reads the resources under ongoing maintenance for `project_id`, honoring the shared
    /// Valkey generation key when a [`CacheBackend`] is configured.
    pub async fn get_resources_under_ongoing_maintenance(
        &self,
        pool: &PgPool,
        project_id: Uuid,
    ) -> Arc<MaintainedResourceKeys> {
        let Some(cache) = &self.cache else {
            return Arc::new(load_resources_under_ongoing_maintenance(pool, project_id).await);
        };
        let project_key = project_id.to_string().to_ascii_lowercase();
        let gen_key = format!("{MAINTENANCE_SUPPRESSION_NAMESPACE}-{project_key}");
        let generation = match cache.get(&gen_key).await {
            Ok(Some(token)) if !token.trim().is_empty() => token.trim().to_string(),
            Ok(_) => "0".to_string(),
            Err(err) => {
                tracing::debug!(
                    project_id = %project_id,
                    error = %err,
                    "maintenance suppression generation lookup failed; reading PostgreSQL directly"
                );
                return Arc::new(load_resources_under_ongoing_maintenance(pool, project_id).await);
            }
        };

        let cache_key = format!("{project_key}:{generation}");
        let now = Instant::now();
        {
            let guard = self.entries.lock();
            if let Some((expires_at, snapshot)) = guard.get(&cache_key) {
                if *expires_at > now {
                    return Arc::clone(snapshot);
                }
            }
        }

        let loaded = Arc::new(load_resources_under_ongoing_maintenance(pool, project_id).await);
        let mut guard = self.entries.lock();
        if guard.len() >= MAX_CACHED_PROJECTS {
            guard.retain(|_, (exp, _)| *exp > now);
            if guard.len() >= MAX_CACHED_PROJECTS {
                guard.clear();
            }
        }
        guard.insert(
            cache_key,
            (now + MAINTENANCE_SUPPRESSION_CACHE_TTL, Arc::clone(&loaded)),
        );
        loaded
    }

    /// Evaluates both per-series and whole-monitor scheduled maintenance suppression for one
    /// monitor evaluation (`MonitorMaintenanceSuppression.getMaintenanceSuppression`).
    pub async fn evaluate<F, Fut>(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        monitor_type_str: &str,
        monitor_steps: &Value,
        matches: &[&PerSeriesMatch],
        resolve_configured: F,
    ) -> MonitorMaintenanceSuppressionResult
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ResolvedResources>,
    {
        let mut result = MonitorMaintenanceSuppressionResult::default();
        let has_series = !matches.is_empty();
        let names_held_kind = monitor_names_silenceable_resource(monitor_type_str, monitor_steps);
        let data_filters = collect_metric_filter_attributes(monitor_steps);
        let watches_data = data_filters.contains_key(DATA_STORE_ID_ATTR)
            || data_filters.contains_key(DATA_CHECK_ID_ATTR);

        if !has_series && !names_held_kind && !watches_data {
            return result;
        }

        let maintained = self
            .get_resources_under_ongoing_maintenance(pool, project_id)
            .await;
        if !maintained.has_any() {
            return result;
        }

        if has_series {
            result.suppressed_series_fingerprints =
                get_suppressed_fingerprints_for_maintained_resources(
                    matches,
                    monitor_type_str,
                    &maintained,
                );
            for fp in get_openstack_suppressed_fingerprints(
                monitor_type_str,
                monitor_steps,
                matches,
                &maintained,
            ) {
                result.suppressed_series_fingerprints.insert(fp);
            }
        }

        if watches_data && !maintained.data_store_ids.is_empty() {
            let stores = read_data_stores_of_monitor(pool, &data_filters).await;
            result.suppressing_data_store_ids =
                get_suppressing_data_store_ids(&stores, &maintained);
        }

        if names_held_kind
            && (!maintained.database_servers.ids.is_empty()
                || !maintained.cloud_resources.ids.is_empty())
        {
            let resolved = resolve_configured().await;
            let (db_ids, cloud_ids) = get_suppressing_resource_ids(&resolved, &maintained);
            result.suppressing_database_server_ids = db_ids;
            result.suppressing_cloud_resource_ids = cloud_ids;
        }

        result
    }
}

fn intersects(values: &[String], set: &HashSet<String>) -> bool {
    values.iter().any(|v| set.contains(v))
}

fn monitor_names_silenceable_resource(monitor_type_str: &str, monitor_steps: &Value) -> bool {
    let refs = step_refs(monitor_type_str, Some(monitor_steps));
    !refs.ids(ResourceKind::DatabaseServer).is_empty()
        || !refs.database_endpoints().is_empty()
        || !refs.ids(ResourceKind::CloudResource).is_empty()
}

/// Collects plain string metric query filter attributes across every step's metric view
/// config (`MonitorStepResourceIdentity.getMetricFilterAttributes`).
pub fn collect_metric_filter_attributes(monitor_steps: &Value) -> HashMap<String, Vec<String>> {
    const VIEW_KEYS: [&str; 13] = [
        "metricMonitor",
        "hostMonitor",
        "kubernetesMonitor",
        "dockerMonitor",
        "podmanMonitor",
        "proxmoxMonitor",
        "openstackMonitor",
        "vmwareMonitor",
        "xcpNgMonitor",
        "cephMonitor",
        "storageArrayMonitor",
        "dockerSwarmMonitor",
        "iotMonitor",
    ];
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    for step in steps_of(Some(monitor_steps)) {
        for view_key in VIEW_KEYS {
            let Some(query_configs) = step
                .get(view_key)
                .and_then(|v| v.get("metricViewConfig"))
                .and_then(|v| v.get("queryConfigs"))
                .and_then(Value::as_array)
            else {
                continue;
            };
            for qc in query_configs {
                let Some(attrs) = qc
                    .pointer("/metricQueryData/filterData/attributes")
                    .and_then(Value::as_object)
                else {
                    continue;
                };
                for (k, v) in attrs {
                    let Some(s) = v.as_str().filter(|s| !s.is_empty()) else {
                        continue;
                    };
                    let list = out.entry(k.clone()).or_default();
                    if !list.iter().any(|existing| existing == s) {
                        list.push(s.to_string());
                    }
                }
            }
        }
    }
    out
}

async fn read_data_stores_of_monitor(
    pool: &PgPool,
    filters: &HashMap<String, Vec<String>>,
) -> Vec<String> {
    if let Some(stores) = filters
        .get(DATA_STORE_ID_ATTR)
        .filter(|list| !list.is_empty())
    {
        return stores.clone();
    }
    let Some(check_ids) = filters
        .get(DATA_CHECK_ID_ATTR)
        .filter(|list| !list.is_empty())
    else {
        return Vec::new();
    };
    let parsed: Vec<Uuid> = check_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id.trim()).ok())
        .collect();
    if parsed.is_empty() {
        return Vec::new();
    }
    match sqlx::query(
        r#"SELECT DISTINCT "dataStoreId" FROM "DataCheck"
           WHERE "_id" = ANY($1) AND "deletedAt" IS NULL AND "dataStoreId" IS NOT NULL"#,
    )
    .bind(&parsed)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|row| row.try_get::<Uuid, _>("dataStoreId").ok())
            .map(|id| id.to_string())
            .collect(),
        Err(err) => {
            tracing::warn!(error = %err, "failed to read DataCheck stores for maintenance suppression");
            Vec::new()
        }
    }
}

#[derive(Debug, Clone)]
struct ParsedOpenStackPart {
    cloud_id: String,
    is_zone: bool,
    name: String,
    region_name: Option<String>,
}

fn parse_openstack_parts(value: Option<&Value>) -> Vec<ParsedOpenStackPart> {
    let Some(items) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut parts = Vec::new();
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let Some(cloud_id) = obj
            .get("openStackCloudId")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(name) = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let is_zone = match obj.get("kind").and_then(Value::as_str) {
            Some("Hypervisor") => false,
            Some("AvailabilityZone") => true,
            _ => continue,
        };
        let region_name = obj
            .get("regionName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
        parts.push(ParsedOpenStackPart {
            cloud_id: cloud_id.to_ascii_lowercase(),
            is_zone,
            name: name.to_string(),
            region_name,
        });
    }
    parts
}

async fn load_joined_id_and_name(
    pool: &PgPool,
    event_ids: &[Uuid],
    join_table: &'static str,
    sql: &'static str,
) -> Vec<(Uuid, String, Option<String>)> {
    match sqlx::query(sql).bind(event_ids).fetch_all(pool).await {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|row| {
                let event_id = row.try_get::<Uuid, _>("event_id").ok()?;
                let res_id = row.try_get::<Uuid, _>("res_id").ok()?.to_string();
                let res_name = row.try_get::<Option<String>, _>("res_name").ok().flatten();
                Some((event_id, res_id, res_name))
            })
            .collect(),
        Err(err) => {
            tracing::warn!(
                join_table,
                error = %err,
                "failed reading ongoing maintenance resources"
            );
            Vec::new()
        }
    }
}

async fn load_joined_ids_only(
    pool: &PgPool,
    event_ids: &[Uuid],
    join_table: &'static str,
    sql: &'static str,
) -> Vec<String> {
    match sqlx::query(sql).bind(event_ids).fetch_all(pool).await {
        Ok(rows) => rows
            .into_iter()
            .filter_map(|row| row.try_get::<Uuid, _>("res_id").ok())
            .map(|id| id.to_string())
            .collect(),
        Err(err) => {
            tracing::warn!(
                join_table,
                error = %err,
                "failed reading ongoing maintenance resource IDs"
            );
            Vec::new()
        }
    }
}

/// Queries PostgreSQL for every resource currently inside an in-progress scheduled
/// maintenance window in `project_id` (`loadResourcesUnderOngoingMaintenance`).
/// Fails open to an empty snapshot on transient database errors so an outage is never
/// silently hidden.
pub async fn load_resources_under_ongoing_maintenance(
    pool: &PgPool,
    project_id: Uuid,
) -> MaintainedResourceKeys {
    let mut maintained = MaintainedResourceKeys::default();

    let state_rows = match sqlx::query(
        r#"SELECT "_id", "order", "isOngoingState", "isEndedState", "isResolvedState"
           FROM "ScheduledMaintenanceState"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(project_id = %project_id, error = %err, "failed loading maintenance states");
            return maintained;
        }
    };

    let parsed_states: Vec<MaintenanceStateRow> = state_rows
        .into_iter()
        .filter_map(|row| {
            Some(MaintenanceStateRow {
                id: row.try_get("_id").ok()?,
                order: i64::from(row.try_get::<i16, _>("order").ok().unwrap_or(0)),
                is_ongoing: row.try_get("isOngoingState").ok().unwrap_or(false),
                is_ended: row.try_get("isEndedState").ok().unwrap_or(false),
                is_resolved: row.try_get("isResolvedState").ok().unwrap_or(false),
            })
        })
        .collect();
    let in_progress_ids = in_progress_state_ids(&parsed_states);
    if in_progress_ids.is_empty() {
        return maintained;
    }

    let event_rows = match sqlx::query(
        r#"SELECT "_id", "dataStoreIds", "openStackParts"
           FROM "ScheduledMaintenance"
           WHERE "projectId" = $1
             AND "currentScheduledMaintenanceStateId" = ANY($2)
             AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&in_progress_ids)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(project_id = %project_id, error = %err, "failed loading ongoing maintenance events");
            return maintained;
        }
    };
    if event_rows.is_empty() {
        return maintained;
    }

    let mut event_ids: Vec<Uuid> = Vec::with_capacity(event_rows.len());
    let mut clouds_with_parts_by_event: HashMap<Uuid, HashSet<String>> = HashMap::new();
    let mut all_openstack_parts: Vec<ParsedOpenStackPart> = Vec::new();

    for row in event_rows {
        let Ok(eid) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        event_ids.push(eid);
        if let Ok(Some(Value::Array(stores))) = row.try_get::<Option<Value>, _>("dataStoreIds") {
            for item in stores {
                if let Some(s) = item.as_str().filter(|s| !s.is_empty()) {
                    maintained.data_store_ids.insert(s.to_string());
                }
            }
        }
        if let Ok(parts_val) = row.try_get::<Option<Value>, _>("openStackParts") {
            let parsed = parse_openstack_parts(parts_val.as_ref());
            if !parsed.is_empty() {
                let cloud_set = clouds_with_parts_by_event.entry(eid).or_default();
                for p in parsed {
                    cloud_set.insert(p.cloud_id.clone());
                    all_openstack_parts.push(p);
                }
            }
        }
    }

    populate_maintained_resource_joins(
        pool,
        &event_ids,
        &clouds_with_parts_by_event,
        &mut maintained,
    )
    .await;
    load_data_stores_on_maintained_databases(pool, project_id, &mut maintained).await;

    if !all_openstack_parts.is_empty() {
        maintained.open_stack_parts =
            load_maintained_openstack_clouds(pool, project_id, &all_openstack_parts).await;
    }

    maintained
}

async fn populate_maintained_resource_joins(
    pool: &PgPool,
    event_ids: &[Uuid],
    clouds_with_parts_by_event: &HashMap<Uuid, HashSet<String>>,
    maintained: &mut MaintainedResourceKeys,
) {
    type KeySetSelector = fn(&mut MaintainedResourceKeys) -> &mut ResourceKeySet;
    let named_specs: [(&'static str, &'static str, KeySetSelector); 12] = [
        (
            "ScheduledMaintenanceHost",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."hostIdentifier" AS res_name FROM "ScheduledMaintenanceHost" j INNER JOIN "Host" r ON r."_id" = j."hostId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.hosts,
        ),
        (
            "ScheduledMaintenanceDockerHost",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."hostIdentifier" AS res_name FROM "ScheduledMaintenanceDockerHost" j INNER JOIN "DockerHost" r ON r."_id" = j."dockerHostId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.docker_hosts,
        ),
        (
            "ScheduledMaintenancePodmanHost",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."hostIdentifier" AS res_name FROM "ScheduledMaintenancePodmanHost" j INNER JOIN "PodmanHost" r ON r."_id" = j."podmanHostId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.podman_hosts,
        ),
        (
            "ScheduledMaintenanceKubernetesCluster",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."clusterIdentifier" AS res_name FROM "ScheduledMaintenanceKubernetesCluster" j INNER JOIN "KubernetesCluster" r ON r."_id" = j."kubernetesClusterId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.kubernetes_clusters,
        ),
        (
            "ScheduledMaintenanceProxmoxCluster",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."name" AS res_name FROM "ScheduledMaintenanceProxmoxCluster" j INNER JOIN "ProxmoxCluster" r ON r."_id" = j."proxmoxClusterId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.proxmox_clusters,
        ),
        (
            "ScheduledMaintenanceVMwareVCenter",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."name" AS res_name FROM "ScheduledMaintenanceVMwareVCenter" j INNER JOIN "VMwareVCenter" r ON r."_id" = j."vmwareVCenterId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.vmware_vcenters,
        ),
        (
            "ScheduledMaintenanceXcpNgPool",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."poolIdentifier" AS res_name FROM "ScheduledMaintenanceXcpNgPool" j INNER JOIN "XcpNgPool" r ON r."_id" = j."xcpNgPoolId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.xcp_ng_pools,
        ),
        (
            "ScheduledMaintenanceCephCluster",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."name" AS res_name FROM "ScheduledMaintenanceCephCluster" j INNER JOIN "CephCluster" r ON r."_id" = j."cephClusterId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.ceph_clusters,
        ),
        (
            "ScheduledMaintenanceStorageArray",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."name" AS res_name FROM "ScheduledMaintenanceStorageArray" j INNER JOIN "StorageArray" r ON r."_id" = j."storageArrayId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.storage_arrays,
        ),
        (
            "ScheduledMaintenanceDockerSwarmCluster",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."name" AS res_name FROM "ScheduledMaintenanceDockerSwarmCluster" j INNER JOIN "DockerSwarmCluster" r ON r."_id" = j."dockerSwarmClusterId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.docker_swarm_clusters,
        ),
        (
            "ScheduledMaintenanceIoTFleet",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."name" AS res_name FROM "ScheduledMaintenanceIoTFleet" j INNER JOIN "IoTFleet" r ON r."_id" = j."iotFleetId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.iot_fleets,
        ),
        (
            "ScheduledMaintenanceService",
            r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."name" AS res_name FROM "ScheduledMaintenanceService" j INNER JOIN "Service" r ON r."_id" = j."serviceId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
            |m| &mut m.services,
        ),
    ];

    for (join_table, sql, target) in named_specs {
        for (_, id, name) in load_joined_id_and_name(pool, event_ids, join_table, sql).await {
            let set = target(maintained);
            set.insert_id(id);
            set.insert_name(name);
        }
    }

    for (eid, id, name) in load_joined_id_and_name(
        pool,
        event_ids,
        "ScheduledMaintenanceOpenStackCloud",
        r#"SELECT j."scheduledMaintenanceId" AS event_id, r."_id" AS res_id, r."name" AS res_name FROM "ScheduledMaintenanceOpenStackCloud" j INNER JOIN "OpenStackCloud" r ON r."_id" = j."openStackCloudId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
    )
    .await
    {
        let lower_id = id.to_ascii_lowercase();
        if !clouds_with_parts_by_event
            .get(&eid)
            .is_some_and(|set| set.contains(&lower_id))
        {
            maintained.open_stack_clouds.insert_id(lower_id);
            maintained.open_stack_clouds.insert_name(name);
        }
    }

    for id in load_joined_ids_only(
        pool,
        event_ids,
        "ScheduledMaintenanceDatabaseServer",
        r#"SELECT r."_id" AS res_id FROM "ScheduledMaintenanceDatabaseServer" j INNER JOIN "DatabaseServer" r ON r."_id" = j."databaseServerId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
    )
    .await
    {
        maintained.database_servers.insert_id(id);
    }
    for id in load_joined_ids_only(
        pool,
        event_ids,
        "ScheduledMaintenanceCloudResource",
        r#"SELECT r."_id" AS res_id FROM "ScheduledMaintenanceCloudResource" j INNER JOIN "CloudResource" r ON r."_id" = j."cloudResourceId" WHERE j."scheduledMaintenanceId" = ANY($1) AND r."deletedAt" IS NULL"#,
    )
    .await
    {
        maintained
            .cloud_resources
            .insert_id(id.to_ascii_lowercase());
    }
}

async fn load_data_stores_on_maintained_databases(
    pool: &PgPool,
    project_id: Uuid,
    maintained: &mut MaintainedResourceKeys,
) {
    if maintained.database_servers.ids.is_empty() {
        return;
    }
    let db_uuids: Vec<Uuid> = maintained
        .database_servers
        .ids
        .iter()
        .filter_map(|s| Uuid::parse_str(s).ok())
        .collect();
    if db_uuids.is_empty() {
        return;
    }
    if let Ok(rows) = sqlx::query(
        r#"SELECT "_id" FROM "DataStore"
           WHERE "projectId" = $1 AND "databaseServerId" = ANY($2) AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&db_uuids)
    .bind(LIMIT_PER_PROJECT)
    .fetch_all(pool)
    .await
    {
        for row in rows {
            if let Ok(store_id) = row.try_get::<Uuid, _>("_id") {
                maintained.data_store_ids.insert(store_id.to_string());
            }
        }
    }
}

async fn load_maintained_openstack_clouds(
    pool: &PgPool,
    project_id: Uuid,
    parts: &[ParsedOpenStackPart],
) -> Vec<OpenStackMaintainedCloud> {
    let cloud_uuids: Vec<Uuid> = parts
        .iter()
        .filter_map(|p| Uuid::parse_str(&p.cloud_id).ok())
        .collect::<HashSet<_>>()
        .into_iter()
        .collect();
    if cloud_uuids.is_empty() {
        return Vec::new();
    }
    let cloud_rows = match sqlx::query(
        r#"SELECT "_id", "name" FROM "OpenStackCloud"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&cloud_uuids)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(project_id = %project_id, error = %err, "failed reading OpenStack clouds for maintenance parts");
            return Vec::new();
        }
    };

    let mut out = Vec::with_capacity(cloud_rows.len());
    for row in cloud_rows {
        let Ok(cloud_uuid) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let cloud_id = cloud_uuid.to_string().to_ascii_lowercase();
        let cloud_name = row.try_get::<Option<String>, _>("name").ok().flatten();
        let mut maintained_parts = Vec::new();
        for part in parts.iter().filter(|p| p.cloud_id == cloud_id) {
            let host_names = if part.is_zone {
                hosts_of_zone(
                    pool,
                    project_id,
                    cloud_uuid,
                    &part.name,
                    part.region_name.as_deref(),
                )
                .await
                .unwrap_or_default()
            } else {
                vec![part.name.clone()]
            };
            maintained_parts.push(OpenStackMaintainedPart {
                region_name: part.region_name.clone(),
                host_names,
            });
        }
        out.push(OpenStackMaintainedCloud {
            cloud_id,
            cloud_name,
            parts: maintained_parts,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn series_match(fp: &str, labels: Value) -> PerSeriesMatch {
        PerSeriesMatch {
            criteria_id: "c1".to_string(),
            root_cause: "breach".to_string(),
            criteria: Map::new(),
            fingerprint: fp.to_string(),
            labels: labels.as_object().cloned().unwrap_or_default(),
            context: None,
        }
    }

    #[test]
    fn in_progress_state_ids_includes_ongoing_and_custom_states_before_ended() {
        let sched = Uuid::new_v4();
        let confirmed = Uuid::new_v4();
        let ongoing = Uuid::new_v4();
        let verifying = Uuid::new_v4();
        let ended = Uuid::new_v4();
        let completed = Uuid::new_v4();
        let rows = vec![
            MaintenanceStateRow {
                id: sched,
                order: 1,
                is_ongoing: false,
                is_ended: false,
                is_resolved: false,
            },
            MaintenanceStateRow {
                id: confirmed,
                order: 2,
                is_ongoing: false,
                is_ended: false,
                is_resolved: false,
            },
            MaintenanceStateRow {
                id: ongoing,
                order: 3,
                is_ongoing: true,
                is_ended: false,
                is_resolved: false,
            },
            MaintenanceStateRow {
                id: verifying,
                order: 4,
                is_ongoing: false,
                is_ended: false,
                is_resolved: false,
            },
            MaintenanceStateRow {
                id: ended,
                order: 5,
                is_ongoing: false,
                is_ended: true,
                is_resolved: false,
            },
            MaintenanceStateRow {
                id: completed,
                order: 6,
                is_ongoing: false,
                is_ended: false,
                is_resolved: true,
            },
        ];
        assert_eq!(in_progress_state_ids(&rows), vec![ongoing, verifying]);
    }

    #[test]
    fn per_series_suppression_silences_only_maintained_hosts_and_clusters() {
        let mut maintained = MaintainedResourceKeys::default();
        maintained.hosts.insert_name(Some("web-01".to_string()));
        maintained
            .kubernetes_clusters
            .insert_name(Some("prod-eu".to_string()));

        let m1 = series_match("fp-web-01", json!({ "resource.host.name": "web-01" }));
        let m2 = series_match("fp-web-02", json!({ "resource.host.name": "web-02" }));
        let m3 = series_match(
            "fp-k8s-eu",
            json!({ "resource.k8s.cluster.name": "prod-eu" }),
        );
        let suppressed = get_suppressed_fingerprints_for_maintained_resources(
            &[&m1, &m2, &m3],
            monitor_type::METRICS,
            &maintained,
        );
        assert!(suppressed.contains("fp-web-01"));
        assert!(!suppressed.contains("fp-web-02"));
        assert!(suppressed.contains("fp-k8s-eu"));
    }

    #[test]
    fn openstack_part_suppression_matches_short_host_and_exact_region() {
        let mut maintained = MaintainedResourceKeys::default();
        maintained.open_stack_parts.push(OpenStackMaintainedCloud {
            cloud_id: "11111111-1111-1111-1111-111111111111".to_string(),
            cloud_name: Some("openstack-prod".to_string()),
            parts: vec![OpenStackMaintainedPart {
                region_name: Some("RegionOne".to_string()),
                host_names: vec!["compute-01.corp.local".to_string()],
            }],
        });

        let steps = json!({
            "_type": "MonitorSteps",
            "value": {
                "monitorStepsInstanceArray": [{
                    "_type": "MonitorStep",
                    "value": {
                        "openstackMonitor": {
                            "cloudIdentifier": "openstack-prod",
                            "resourceId": "11111111-1111-1111-1111-111111111111"
                        }
                    }
                }]
            }
        });
        let m_hit = series_match(
            "fp-hit",
            json!({
                "openstack.region.name": "RegionOne",
                "host": "compute-01@ceph#pool0"
            }),
        );
        let m_other_region = series_match(
            "fp-other-region",
            json!({
                "openstack.region.name": "RegionTwo",
                "host": "compute-01"
            }),
        );
        let m_other_host = series_match(
            "fp-other-host",
            json!({
                "openstack.region.name": "RegionOne",
                "host": "compute-02"
            }),
        );

        let suppressed = get_openstack_suppressed_fingerprints(
            monitor_type::OPENSTACK,
            &steps,
            &[&m_hit, &m_other_region, &m_other_host],
            &maintained,
        );
        assert_eq!(suppressed, HashSet::from(["fp-hit".to_string()]));

        // Status hold only triggers when EVERY breaching series is suppressed.
        let crit = json!({ "createAlerts": true })
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(is_every_breach_under_maintenance(
            monitor_type::OPENSTACK,
            true,
            Some(&crit),
            &HashSet::from(["fp-hit".to_string()]),
            &suppressed,
        ));
        assert!(!is_every_breach_under_maintenance(
            monitor_type::OPENSTACK,
            true,
            Some(&crit),
            &HashSet::from(["fp-hit".to_string(), "fp-other-host".to_string()]),
            &suppressed,
        ));
    }

    #[test]
    fn whole_monitor_suppression_requires_every_named_resource_under_maintenance() {
        let db1 = Uuid::new_v4().to_string();
        let db2 = Uuid::new_v4().to_string();
        let mut resolved = ResolvedResources::default();
        resolved.merge(ResourceKind::DatabaseServer, &[db1.clone(), db2.clone()]);

        let mut maintained = MaintainedResourceKeys::default();
        maintained.database_servers.insert_id(db1.clone());
        // Only one of two named databases is in maintenance -> must NOT silence the monitor!
        assert_eq!(
            get_suppressing_resource_ids(&resolved, &maintained),
            (Vec::new(), Vec::new())
        );

        // Both named databases in maintenance -> monitor is silenced.
        maintained.database_servers.insert_id(db2.clone());
        assert_eq!(
            get_suppressing_resource_ids(&resolved, &maintained),
            (vec![db1.clone(), db2.clone()], Vec::new())
        );

        let res = MonitorMaintenanceSuppressionResult {
            suppressing_database_server_ids: vec![db1.clone()],
            ..MonitorMaintenanceSuppressionResult::default()
        };
        assert!(res.is_monitor_suppressed());
        assert_eq!(
            res.describe_suppressing_resources(),
            format!("the database {db1} this monitor watches is")
        );
    }
}
