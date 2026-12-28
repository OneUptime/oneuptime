//! What an OpenStack cloud holds (`OpenStackResource`): its services, hypervisors,
//! instances, volumes, networks, projects and the rest, read from the series of the
//! OpenStack exporter, of a probe that reads the cloud itself and of the exporters beside
//! its control plane, as Node's ingest read them (`OpenStackSnapshotScan`,
//! `OpenStackControlPlaneScan`, `flushOpenStackSnapshotBuffers` and
//! `OpenStackResourceService`).
//!
//! A cloud is read in parts: each series says one thing of one part, and the readings of a
//! batch fold into one [`Part`] each. What a row already knows and a batch does not say is
//! kept, so a batch may say as little as it has.

pub mod control_plane;
pub mod events;
mod finish;
mod folds;
pub mod instances;
pub mod large_clouds;
pub mod links;
pub mod notifications;
pub mod store;
#[cfg(test)]
mod tests;

use super::container_host::InventoryWriteError;
use super::js::js_number_value;
use super::snapshot::Reading;
use super::snapshot_throttle::{compute_fingerprint, FingerprintPart, SnapshotThrottle};
use crate::otlp_codec::ResourceMetrics;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;

/// `OpenStackResourceKind`: what a row of the inventory is.
pub mod kind {
    /// One service's API, as it answered.
    pub const API: &str = "Api";
    /// A worker of a service: an agent, a scheduler, `nova-compute` of one host.
    pub const SERVICE: &str = "Service";
    /// A host that runs instances.
    pub const HYPERVISOR: &str = "Hypervisor";
    /// A server.
    pub const INSTANCE: &str = "Instance";
    /// A size an instance can have.
    pub const FLAVOR: &str = "Flavor";
    /// An image.
    pub const IMAGE: &str = "Image";
    /// A volume.
    pub const VOLUME: &str = "Volume";
    /// A pool volumes are made in.
    pub const STORAGE_POOL: &str = "StoragePool";
    /// A volume's snapshot.
    pub const SNAPSHOT: &str = "Snapshot";
    /// A volume's backup.
    pub const BACKUP: &str = "Backup";
    /// A network.
    pub const NETWORK: &str = "Network";
    /// A subnet.
    pub const SUBNET: &str = "Subnet";
    /// A router.
    pub const ROUTER: &str = "Router";
    /// A floating IP address.
    pub const FLOATING_IP: &str = "FloatingIp";
    /// A project.
    pub const PROJECT: &str = "Project";
    /// A domain of projects.
    pub const DOMAIN: &str = "Domain";
    /// What the control plane itself runs on: a queue, a database, a proxy of one host.
    pub const CONTROL_PLANE: &str = "ControlPlane";
    /// A Heat stack.
    pub const STACK: &str = "Stack";
    /// A Magnum cluster.
    pub const CONTAINER_CLUSTER: &str = "ContainerCluster";
    /// An Ironic node.
    pub const BARE_METAL_NODE: &str = "BareMetalNode";
    /// A host Placement counts by a resource class of its own: an Ironic node.
    pub const PLACEMENT_PROVIDER: &str = "PlacementProvider";
    /// A Manila share.
    pub const SHARE: &str = "Share";
    /// An Octavia load balancer.
    pub const LOAD_BALANCER: &str = "LoadBalancer";
    /// A load balancer's pool.
    pub const LOAD_BALANCER_POOL: &str = "LoadBalancerPool";
    /// A machine a load balancer runs on.
    pub const AMPHORA: &str = "Amphora";
    /// A load balancer's listener.
    pub const LISTENER: &str = "Listener";
    /// A pool's member.
    pub const LOAD_BALANCER_MEMBER: &str = "LoadBalancerMember";
    /// A Trove database.
    pub const DATABASE_INSTANCE: &str = "DatabaseInstance";
    /// A Swift container.
    pub const OBJECT_CONTAINER: &str = "ObjectContainer";
    /// A Designate zone.
    pub const DNS_ZONE: &str = "DnsZone";
    /// A record set of a zone that is not served yet, or failed.
    pub const DNS_RECORDSET: &str = "DnsRecordset";
}

/// `OpenStackServiceType`: the services whose answer is followed.
pub mod service {
    /// Keystone.
    pub const IDENTITY: &str = "identity";
    /// Nova.
    pub const COMPUTE: &str = "compute";
    /// Placement.
    pub const PLACEMENT: &str = "placement";
    /// Neutron.
    pub const NETWORK: &str = "network";
    /// Cinder.
    pub const VOLUME: &str = "volume";
    /// Glance.
    pub const IMAGE: &str = "image";
    /// Heat.
    pub const ORCHESTRATION: &str = "orchestration";
    /// Magnum.
    pub const CONTAINER_INFRA: &str = "container-infra";
    /// CloudKitty.
    pub const RATING: &str = "rating";
    /// Ironic.
    pub const BARE_METAL: &str = "baremetal";
    /// Manila.
    pub const SHARED_FILE_SYSTEMS: &str = "sharev2";
    /// Octavia.
    pub const LOAD_BALANCER: &str = "load-balancer";
    /// Trove.
    pub const DATABASE: &str = "database";
    /// Barbican.
    pub const KEY_MANAGER: &str = "key-manager";
    /// Swift.
    pub const OBJECT_STORE: &str = "object-store";
    /// Gnocchi.
    pub const METRIC: &str = "gnocchi";
    /// Designate.
    pub const DNS: &str = "dns";
}

/// `OPENSTACK_SERVICE_STATUS_UP`.
pub const STATUS_UP: &str = "up";
/// `OPENSTACK_SERVICE_STATUS_DOWN`.
pub const STATUS_DOWN: &str = "down";
/// `OPENSTACK_SERVICE_STATUS_STOPPED`.
pub const STATUS_STOPPED: &str = "stopped";

/// `OPENSTACK_SERVICE_LABEL`: the service a scrape of the exporter read.
pub const SERVICE_LABEL: &str = "openstack_service";

/// `OPENSTACK_REGION_ATTRIBUTE`.
pub const REGION_ATTRIBUTE: &str = "openstack.region.name";

/// `OPENSTACK_SCRAPE_UP_METRIC_NAME`: whether a scrape of the exporter was answered.
const SCRAPE_UP_METRIC: &str = "up";
/// `OPENSTACK_SCRAPE_DURATION_METRIC_NAME`.
const SCRAPE_DURATION_METRIC: &str = "scrape_duration_seconds";
/// `OPENSTACK_SCRAPE_SAMPLES_METRIC_NAME`.
const SCRAPE_SAMPLES_METRIC: &str = "scrape_samples_scraped";

/// `OPENSTACK_SERVICES_EVERY_CLOUD_RUNS`.
const CORE_SERVICES: [&str; 6] = [
    service::IDENTITY,
    service::COMPUTE,
    service::PLACEMENT,
    service::NETWORK,
    service::VOLUME,
    service::IMAGE,
];

/// Whether every cloud runs the service.
pub fn is_core_service(name: &str) -> bool {
    CORE_SERVICES.contains(&name)
}

/// `isOpenStackOptionalService`: a service a cloud may run or not.
pub fn is_optional_service(name: &str) -> bool {
    matches!(
        name,
        service::RATING
            | service::BARE_METAL
            | service::ORCHESTRATION
            | service::CONTAINER_INFRA
            | service::SHARED_FILE_SYSTEMS
            | service::LOAD_BALANCER
            | service::DNS
            | service::METRIC
            | service::OBJECT_STORE
            | service::KEY_MANAGER
            | service::DATABASE
    )
}

/// `isEmptyWhenStopped`: a service whose exporter answers with nothing while the service is
/// down, so an empty answer says nothing of whether the cloud still runs it.
fn is_empty_when_stopped(name: &str) -> bool {
    matches!(
        name,
        service::BARE_METAL | service::LOAD_BALANCER | service::DNS
    )
}

/// `regional`: the id of something only one region knows.
pub(super) fn regional(region: Option<&str>, id: &str) -> String {
    format!("{}/{id}", region.unwrap_or("default"))
}

/// `getOpenStackShortHostName`: a host by its first label; an address is its own name.
pub(crate) fn short_host_name(host: &str) -> &str {
    let name = crate::pipelines::trim_js(host);
    let is_ipv4 = !name.is_empty() && name.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if is_ipv4 || name.contains(':') {
        return name;
    }
    match name.find('.') {
        Some(dot) if dot > 0 => &name[..dot],
        _ => name,
    }
}

/// `Date.toISOString()`.
pub(super) fn iso(at: DateTime<Utc>) -> Value {
    Value::from(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

/// What Placement says of one resource class of a host.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct PlacementReading {
    pub(super) total: Option<f64>,
    pub(super) reserved: Option<f64>,
    pub(super) ratio: Option<f64>,
    pub(super) usage: Option<f64>,
}

/// What a project holds of what it may have of one resource.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct QuotaReading {
    pub(super) used: Option<f64>,
    pub(super) limit: Option<f64>,
}

/// What Nova itself says a hypervisor has and has given away.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(super) struct NovaReadings {
    pub(super) vcpus_used: Option<f64>,
    pub(super) vcpus_available: Option<f64>,
    pub(super) memory_available_bytes: Option<f64>,
    pub(super) disk_available_bytes: Option<f64>,
}

/// What the network says of one subnet's addresses.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct SubnetAddresses {
    pub(super) total: Option<f64>,
    pub(super) used: Option<f64>,
    pub(super) cidr: Option<String>,
    pub(super) ip_version: Option<String>,
}

/// How many more instances of a flavor Placement has room for.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct PlacementAnswer {
    pub(super) asked_at: Option<String>,
    pub(super) region: Map<String, Value>,
    pub(super) by_zone: Map<String, Value>,
    pub(super) by_aggregate: Map<String, Value>,
}

/// One thing of a cloud, as a batch's readings say it is
/// (`OpenStackResourceBufferEntry`).
#[derive(Debug, Clone)]
pub struct Part {
    /// What it is ([`kind`]).
    pub kind: &'static str,
    /// Its own id; with its region, where only a region knows it.
    pub external_id: String,
    /// Its name.
    pub name: Option<String>,
    /// Its region.
    pub region_name: Option<String>,
    /// Its availability zone.
    pub availability_zone: Option<String>,
    /// The hypervisor it is, or runs on.
    pub hypervisor_name: Option<String>,
    /// The project it belongs to.
    pub openstack_project_id: Option<String>,
    /// Its status, in its service's own words.
    pub status: Option<String>,
    /// When that was read.
    pub status_observed_at: Option<DateTime<Utc>>,
    /// What somebody set it to.
    pub admin_state: Option<String>,
    /// Why, when they said.
    pub disabled_reason: Option<String>,
    /// The vCPUs it can give (a hypervisor) or takes (a flavor).
    pub vcpu_capacity: Option<f64>,
    /// The vCPUs given away.
    pub vcpu_allocated: Option<f64>,
    /// The memory it can give or takes.
    pub memory_capacity_bytes: Option<f64>,
    /// The memory given away.
    pub memory_allocated_bytes: Option<f64>,
    /// The disk it can give, takes or is.
    pub disk_capacity_bytes: Option<f64>,
    /// The disk given away or used.
    pub disk_allocated_bytes: Option<f64>,
    /// The instances a hypervisor runs.
    pub instance_count: Option<f64>,
    /// What else is known of it. A `null` takes back what an earlier reading said.
    pub facts: Map<String, Value>,
    /// When it was last read.
    pub observed_at: DateTime<Utc>,
    pub(super) placement: BTreeMap<String, PlacementReading>,
    pub(super) has_part_reading: bool,
    pub(super) quota: BTreeMap<String, QuotaReading>,
    pub(super) nova: NovaReadings,
    pub(super) subnets: BTreeMap<String, SubnetAddresses>,
    pub(super) placement_answer: Option<PlacementAnswer>,
    /// A worker's records, by id: whether each is alive. A host that was installed again
    /// keeps its old record beside its new one.
    pub(super) agent_records: BTreeMap<String, bool>,
    pub(super) router_seen_at: Option<DateTime<Utc>>,
}

impl Part {
    fn new(kind: &'static str, external_id: String, observed_at: DateTime<Utc>) -> Self {
        Self {
            kind,
            external_id,
            name: None,
            region_name: None,
            availability_zone: None,
            hypervisor_name: None,
            openstack_project_id: None,
            status: None,
            status_observed_at: None,
            admin_state: None,
            disabled_reason: None,
            vcpu_capacity: None,
            vcpu_allocated: None,
            memory_capacity_bytes: None,
            memory_allocated_bytes: None,
            disk_capacity_bytes: None,
            disk_allocated_bytes: None,
            instance_count: None,
            facts: Map::new(),
            observed_at,
            placement: BTreeMap::new(),
            has_part_reading: false,
            quota: BTreeMap::new(),
            nova: NovaReadings::default(),
            subnets: BTreeMap::new(),
            placement_answer: None,
            agent_records: BTreeMap::new(),
            router_seen_at: None,
        }
    }

    /// `setStatus`: the newest one said.
    pub(super) fn set_status(&mut self, status: Option<&str>, observed_at: DateTime<Utc>) {
        let Some(status) = status.filter(|status| !status.is_empty()) else {
            return;
        };
        if self.status_observed_at.is_none_or(|at| observed_at >= at) {
            self.status = Some(status.to_string());
            self.status_observed_at = Some(observed_at);
        }
    }

    /// Says `fact` of the part, `null` included.
    pub(super) fn tell(&mut self, fact: &str, value: Value) {
        self.facts.insert(fact.to_string(), value);
    }

    /// [`Self::tell`] of a text a label may hold.
    pub(super) fn tell_text(&mut self, fact: &str, value: Option<&str>) {
        self.tell(fact, value.map_or(Value::Null, Value::from));
    }

    /// [`Self::tell`] of a number.
    pub(super) fn tell_number(&mut self, fact: &str, value: Option<f64>) {
        self.tell(fact, value.map_or(Value::Null, js_number_value));
    }

    /// `setFact`: says `fact` when the label holds one, and nothing when it does not.
    pub(super) fn tell_if_said(&mut self, fact: &str, value: Option<&str>) {
        if let Some(value) = value.filter(|value| !value.is_empty()) {
            self.tell(fact, Value::from(value));
        }
    }

    /// `setBooleanFact`.
    pub(super) fn tell_flag(&mut self, fact: &str, label: Option<&str>) {
        match label {
            Some("true" | "True") => self.tell(fact, Value::Bool(true)),
            Some("false" | "False") => self.tell(fact, Value::Bool(false)),
            _ => {}
        }
    }

    /// The host a worker says it runs on.
    pub(super) fn host_fact(&self) -> Option<&str> {
        self.facts.get("host").and_then(Value::as_str)
    }
}

/// `setIdentity` of one field: the first value said.
pub(super) fn keep(field: &mut Option<String>, value: Option<&str>) {
    if field.is_none() {
        *field = value.filter(|value| !value.is_empty()).map(str::to_string);
    }
}

/// What one request's readings say of one cloud, by what each part is.
#[derive(Debug, Default)]
pub struct CloudSnapshot {
    parts: BTreeMap<(&'static str, String), Part>,
    scrapes: BTreeMap<String, OptionalServiceScrape>,
}

/// What a scrape of the exporter said of a service the cloud may not run
/// (`OpenStackOptionalServiceScrape`). It is kept only on a service that answered once.
#[derive(Debug, Clone)]
pub struct OptionalServiceScrape {
    /// The service.
    pub service: String,
    /// Its region.
    pub region_name: Option<String>,
    /// Whether the exporter answered.
    pub answered: Option<bool>,
    /// How many samples it answered with.
    pub samples: Option<f64>,
    /// How long it took, in seconds.
    pub seconds: Option<f64>,
    /// When it was scraped.
    pub observed_at: DateTime<Utc>,
}

impl CloudSnapshot {
    /// `getOrCreateEntry`.
    pub(super) fn part(
        &mut self,
        kind: &'static str,
        external_id: &str,
        observed_at: DateTime<Utc>,
    ) -> &mut Part {
        let part = self
            .parts
            .entry((kind, external_id.to_string()))
            .or_insert_with(|| Part::new(kind, external_id.to_string(), observed_at));
        part.observed_at = part.observed_at.max(observed_at);
        part
    }

    /// Reads one reading of the cloud's series.
    pub fn observe(&mut self, reading: &Reading<'_>) {
        if control_plane::is_control_plane_reading(reading) {
            self.observe_control_plane(reading);
            return;
        }
        if matches!(
            reading.metric,
            SCRAPE_UP_METRIC | SCRAPE_DURATION_METRIC | SCRAPE_SAMPLES_METRIC
        ) {
            if let Some(service) = reading.label(SERVICE_LABEL) {
                if is_optional_service(service) {
                    self.observe_scrape(service, reading);
                } else if is_core_service(service) {
                    self.fold_scrape(service, reading);
                }
            }
            return;
        }
        self.fold(reading);
    }

    /// `bufferOpenStackOptionalServiceScrape`.
    fn observe_scrape(&mut self, service: &str, reading: &Reading<'_>) {
        let region = reading.label(REGION_ATTRIBUTE);
        let scrape = self
            .scrapes
            .entry(regional(region, service))
            .or_insert_with(|| OptionalServiceScrape {
                service: service.to_string(),
                region_name: region.map(str::to_string),
                answered: None,
                samples: None,
                seconds: None,
                observed_at: reading.observed_at,
            });
        scrape.observed_at = scrape.observed_at.max(reading.observed_at);
        match reading.metric {
            SCRAPE_UP_METRIC => scrape.answered = Some(reading.value > 0.0),
            SCRAPE_SAMPLES_METRIC => scrape.samples = Some(reading.value),
            _ => scrape.seconds = Some(reading.value),
        }
    }

    /// The parts the batch read, each finished (`finishOpenStackBatch`).
    pub fn finish(self) -> Vec<Part> {
        finish::finish_batch(self.parts.into_values().collect())
    }
}

/// What a request says of the OpenStack clouds, by cloud row id.
#[derive(Debug, Default)]
pub struct OpenStackInventory {
    /// By cloud.
    pub clouds: BTreeMap<String, CloudSnapshot>,
}

impl OpenStackInventory {
    /// Whether it holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.clouds
            .values()
            .all(|cloud| cloud.parts.is_empty() && cloud.scrapes.is_empty())
    }

    /// `flushOpenStackSnapshotBuffers` and `flushOpenStackOptionalServiceScrapes`. Never
    /// fails: a failure is logged, and the next batch writes it again. What is returned is
    /// the counts a large cloud's summary series say now, to be stored as metrics.
    pub async fn flush(self, pool: &PgPool, project_id: &str) -> Vec<ResourceMetrics> {
        let mut summary_series = Vec::new();
        for (cloud_id, mut cloud) in self.clouds {
            let scrapes = std::mem::take(&mut cloud.scrapes);
            summary_series.extend(flush_parts(pool, project_id, &cloud_id, cloud.finish()).await);
            flush_scrapes(pool, project_id, &cloud_id, scrapes.into_values().collect()).await;
        }
        summary_series
    }
}

async fn flush_parts(
    pool: &PgPool,
    project_id: &str,
    cloud_id: &str,
    parts: Vec<Part>,
) -> Option<ResourceMetrics> {
    let selection = SnapshotThrottle::global()
        .filter_due(
            "openstack-resource",
            parts,
            |part: &Part| format!("{cloud_id}:{}:{}", part.kind, part.external_id),
            |part: &Part| {
                compute_fingerprint(&[
                    part.name.as_deref().into(),
                    part.region_name.as_deref().into(),
                    part.availability_zone.as_deref().into(),
                    part.hypervisor_name.as_deref().into(),
                    part.openstack_project_id.as_deref().into(),
                    part.status.as_deref().into(),
                    part.admin_state.as_deref().into(),
                    part.disabled_reason.as_deref().into(),
                    FingerprintPart::Json(&Value::Object(part.facts.clone())),
                ])
            },
        )
        .await;
    if selection.due.is_empty() {
        return None;
    }
    match write_parts(pool, project_id, cloud_id, &selection.due).await {
        Ok(summary_series) => {
            selection.commit();
            summary_series
        }
        Err(err) => {
            selection.release().await;
            tracing::warn!("OpenStack snapshot writeback failed for cloud {cloud_id}: {err}");
            None
        }
    }
}

async fn write_parts(
    pool: &PgPool,
    project_id: &str,
    cloud_id: &str,
    due: &[Part],
) -> Result<Option<ResourceMetrics>, InventoryWriteError> {
    let cloud = store::Cloud::new(project_id, cloud_id)?;
    cloud.upsert_parts(pool, due).await?;
    cloud
        .reconcile_hypervisor_states(pool, &finish::hosts_to_reconcile(due))
        .await?;
    cloud
        .reconcile_hypervisor_capacity(pool, &finish::hosts_with_part_readings(due))
        .await?;
    cloud
        .forget_agents_of_routers(pool, &finish::routers_without_agents(due))
        .await?;
    if finish::has_container_cluster_project_to_join(due) {
        cloud.reconcile_container_cluster_projects(pool).await?;
    }
    // A part this scrape just told the inventory about may have an event waiting.
    events::apply_pending_state_changes(pool, project_id, cloud_id, Utc::now()).await;
    if !large_clouds::is_recount_due(cloud_id) {
        cloud.mark_seen(pool, None).await;
        return Ok(None);
    }
    let counts = cloud.inventory_counts(pool).await?;
    large_clouds::note_recount(cloud_id, counts.instance_count);
    cloud.mark_seen(pool, Some(&counts)).await;
    Ok(large_clouds::summary_series_if_due(pool, &cloud).await)
}

async fn flush_scrapes(
    pool: &PgPool,
    project_id: &str,
    cloud_id: &str,
    scrapes: Vec<OptionalServiceScrape>,
) {
    let selection = SnapshotThrottle::global()
        .filter_due(
            "openstack-optional-scrape",
            scrapes,
            |scrape: &OptionalServiceScrape| {
                format!(
                    "{cloud_id}:{}:{}",
                    scrape.service,
                    scrape.region_name.as_deref().unwrap_or("")
                )
            },
            |scrape: &OptionalServiceScrape| {
                compute_fingerprint(&[
                    scrape.answered.into(),
                    FingerprintPart::Bool(scrape.samples.is_some_and(|samples| samples > 0.0)),
                ])
            },
        )
        .await;
    if selection.due.is_empty() {
        return;
    }
    let written = match store::Cloud::new(project_id, cloud_id) {
        Ok(cloud) => cloud.record_scrapes(pool, &selection.due).await,
        Err(err) => Err(err),
    };
    match written {
        Ok(()) => selection.commit(),
        Err(err) => {
            selection.release().await;
            tracing::warn!("OpenStack service scrape writeback failed for cloud {cloud_id}: {err}");
        }
    }
}
