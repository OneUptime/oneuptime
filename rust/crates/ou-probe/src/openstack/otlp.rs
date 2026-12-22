//! OpenStack OTLP/JSON metric builder with exact `openstack-exporter` parity
//! (`OpenStackOtlpBuilder.ts` at `9d77202ce4e`).

use crate::openstack::client::OpenStackSendGate;
use crate::openstack::inventory::{
    OctaviaRateScope, OpenStackBareMetalInventory, OpenStackComputeInventory,
    OpenStackContainerInfraInventory, OpenStackDatabaseInventory, OpenStackDnsInventory,
    OpenStackIdentityInventory, OpenStackImageInventory, OpenStackKeyManagerInventory,
    OpenStackLoadBalancerInventory, OpenStackMetricInventory, OpenStackNetworkInventory,
    OpenStackObjectStoreInventory, OpenStackOrchestrationInventory, OpenStackPlacementInventory,
    OpenStackRatingInventory, OpenStackSharedFileSystemsInventory, OpenStackVolumeInventory,
    SwiftReconServerRecord,
};
use crate::openstack::types::{
    is_openstack_rbd_protocol, parse_openstack_rbd_location, parse_openstack_utc_ms,
    to_openstack_resources_query, OpenStackServiceType,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};

mod writers;

use writers::*;

const SCOPE_NAME: &str = "oneuptime-probe-openstack";
pub const MAX_LABEL_VALUE_LENGTH: usize = 1024;
const BYTES_PER_MIB: f64 = 1024.0 * 1024.0;
const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn server_status_code(status: Option<&str>) -> f64 {
    match status.unwrap_or("") {
        "ACTIVE" => 0.0,
        "BUILD" => 1.0,
        "BUILD(spawning)" => 2.0,
        "DELETED" => 3.0,
        "ERROR" => 4.0,
        "HARD_REBOOT" => 5.0,
        "PASSWORD" => 6.0,
        "REBOOT" => 7.0,
        "REBUILD" => 8.0,
        "RESCUE" => 9.0,
        "RESIZE" => 10.0,
        "SHUTOFF" => 11.0,
        "SUSPENDED" => 12.0,
        "UNKNOWN" => 13.0,
        "VERIFY_RESIZE" => 14.0,
        "MIGRATING" => 15.0,
        "PAUSED" => 16.0,
        "REVERT_RESIZE" => 17.0,
        "SHELVED" => 18.0,
        "SHELVED_OFFLOADED" => 19.0,
        "SOFT_DELETED" => 20.0,
        _ => -1.0,
    }
}

fn network_status_code(status: Option<&str>) -> f64 {
    match status.unwrap_or("") {
        "ACTIVE" => 0.0,
        "BUILD" => 1.0,
        "DOWN" => 2.0,
        "ERROR" => 3.0,
        _ => -1.0,
    }
}

const VPN_STATUSES: [&str; 7] = [
    "ACTIVE",
    "DOWN",
    "BUILD",
    "ERROR",
    "PENDING_CREATE",
    "PENDING_UPDATE",
    "PENDING_DELETE",
];

fn vpn_status_code(status: Option<&str>) -> f64 {
    let Some(s) = status else {
        return -1.0;
    };
    VPN_STATUSES
        .iter()
        .position(|v| *v == s)
        .map_or(-1.0, |i| i as f64)
}

const VOLUME_STATUSES: [&str; 20] = [
    "creating",
    "available",
    "reserved",
    "attaching",
    "detaching",
    "in-use",
    "maintenance",
    "deleting",
    "awaiting-transfer",
    "error",
    "error_deleting",
    "backing-up",
    "restoring-backup",
    "error_backing-up",
    "error_restoring",
    "error_extending",
    "downloading",
    "uploading",
    "retyping",
    "extending",
];

fn volume_status_code(status: Option<&str>) -> f64 {
    let Some(s) = status else {
        return -1.0;
    };
    VOLUME_STATUSES
        .iter()
        .position(|v| *v == s)
        .map_or(-1.0, |i| i as f64)
}

const STACK_STATUS_LIST: [(&str, f64); 30] = [
    ("INIT_IN_PROGRESS", 0.0),
    ("INIT_FAILED", 1.0),
    ("INIT_COMPLETE", 2.0),
    ("CREATE_IN_PROGRESS", 3.0),
    ("CREATE_FAILED", 4.0),
    ("CREATE_COMPLETE", 5.0),
    ("DELETE_IN_PROGRESS", 6.0),
    ("DELETE_FAILED", 7.0),
    ("DELETE_COMPLETE", 8.0),
    ("UPDATE_IN_PROGRESS", 9.0),
    ("UPDATE_FAILED", 10.0),
    ("UPDATE_COMPLETE", 11.0),
    ("ROLLBACK_IN_PROGRESS", 12.0),
    ("ROLLBACK_FAILED", 13.0),
    ("ROLLBACK_COMPLETE", 14.0),
    ("SUSPEND_IN_PROGRESS", 15.0),
    ("SUSPEND_FAILED", 16.0),
    ("SUSPEND_COMPLETE", 17.0),
    ("RESUME_IN_PROGRESS", 18.0),
    ("RESUME_FAILED", 19.0),
    ("RESUME_COMPLETE", 20.0),
    ("ADOPT_IN_PROGRESS", 21.0),
    ("ADOPT_FAILED", 22.0),
    ("ADOPT_COMPLETE", 23.0),
    ("SNAPSHOT_IN_PROGRESS", 24.0),
    ("SNAPSHOT_FAILED", 25.0),
    ("SNAPSHOT_COMPLETE", 26.0),
    ("CHECK_IN_PROGRESS", 27.0),
    ("CHECK_FAILED", 28.0),
    ("CHECK_COMPLETE", 29.0),
];

fn stack_status_code(status: Option<&str>) -> f64 {
    let s = status.unwrap_or("");
    STACK_STATUS_LIST
        .iter()
        .find(|(k, _)| *k == s)
        .map_or(-1.0, |(_, v)| *v)
}

fn cluster_status_code(status: Option<&str>) -> f64 {
    match status.unwrap_or("") {
        "CREATE_COMPLETE" => 0.0,
        "CREATE_FAILED" => 1.0,
        "CREATE_IN_PROGRESS" => 2.0,
        "UPDATE_IN_PROGRESS" => 3.0,
        "UPDATE_FAILED" => 4.0,
        "UPDATE_COMPLETE" => 5.0,
        "DELETE_IN_PROGRESS" => 6.0,
        "DELETE_FAILED" => 7.0,
        "DELETE_COMPLETE" => 8.0,
        "RESUME_COMPLETE" => 9.0,
        "RESUME_FAILED" => 10.0,
        "RESTORE_COMPLETE" => 11.0,
        "ROLLBACK_IN_PROGRESS" => 12.0,
        "ROLLBACK_FAILED" => 13.0,
        "ROLLBACK_COMPLETE" => 14.0,
        "SNAPSHOT_COMPLETE" => 15.0,
        "CHECK_COMPLETE" => 16.0,
        "ADOPT_COMPLETE" => 17.0,
        _ => -1.0,
    }
}

fn dns_status_code(status: Option<&str>) -> f64 {
    match status.unwrap_or("") {
        "PENDING" => 0.0,
        "ACTIVE" => 1.0,
        "ERROR" => 3.0,
        _ => -1.0,
    }
}

fn database_status_code(status: Option<&str>) -> f64 {
    match status.unwrap_or("") {
        "BUILD" => 1.0,
        "ERROR" => 12.0,
        _ => -1.0,
    }
}

fn share_status_code(status: Option<&str>) -> f64 {
    match status.unwrap_or("") {
        "creating" => 0.0,
        "available" => 1.0,
        "error" => 9.0,
        _ => -1.0,
    }
}

const SHARE_COUNTED_STATUSES: [&str; 19] = [
    "available",
    "creating",
    "deleting",
    "error",
    "error_deleting",
    "extending",
    "inactive",
    "managing",
    "migrating",
    "migration_error",
    "restoring",
    "reverting",
    "reverting_error",
    "reverting_to_snapshot",
    "shrinking",
    "shrinking_error",
    "soft_deleting",
    "unmanaging",
    "updating",
];

fn load_balancer_operating_code(status: Option<&str>) -> f64 {
    match status.unwrap_or("") {
        "ONLINE" => 0.0,
        "DRAINING" => 1.0,
        "OFFLINE" => 2.0,
        "ERROR" => 3.0,
        _ => -1.0,
    }
}

fn amphora_status_code(status: Option<&str>) -> f64 {
    match status.unwrap_or("") {
        "BOOTING" => 0.0,
        "ALLOCATED" => 1.0,
        "READY" => 2.0,
        "PENDING_CREATE" => 3.0,
        "PENDING_DELETE" => 4.0,
        "DELETED" => 5.0,
        "ERROR" => 6.0,
        _ => -1.0,
    }
}

fn to_bound(text: &str) -> String {
    if text.chars().count() <= MAX_LABEL_VALUE_LENGTH {
        text.to_string()
    } else {
        let mut out: String = text.chars().take(MAX_LABEL_VALUE_LENGTH - 1).collect();
        out.push('…');
        out
    }
}

/// Deterministic UUID-formatted hash for a Cinder service (`stableCinderServiceUuid`).
pub fn stable_cinder_service_uuid(host: Option<&str>, binary: Option<&str>) -> String {
    let input = format!("{}/{}", host.unwrap_or(""), binary.unwrap_or(""));
    let hash = hex::encode(Sha256::digest(input.as_bytes()));
    format!(
        "{}-{}-{}-{}-{}",
        &hash[0..8],
        &hash[8..12],
        &hash[12..16],
        &hash[16..20],
        &hash[20..32]
    )
}

fn to_unix_seconds(value: Option<&str>) -> Option<f64> {
    let ms = parse_openstack_utc_ms(value)?;
    Some(ms.div_euclid(1000) as f64)
}

fn fmt_f64_label(v: Option<f64>) -> Option<String> {
    v.filter(|f| f.is_finite()).map(|f| {
        if f.fract() == 0.0 && f.abs() < 1e15 {
            format!("{}", f as i64)
        } else {
            format!("{f}")
        }
    })
}

#[derive(Debug, Clone)]
pub enum OpenStackServiceInventory {
    Identity(OpenStackIdentityInventory),
    Compute(OpenStackComputeInventory),
    Placement(OpenStackPlacementInventory),
    Network(OpenStackNetworkInventory),
    Volume(OpenStackVolumeInventory),
    Image(OpenStackImageInventory),
    BareMetal(OpenStackBareMetalInventory),
    Orchestration(OpenStackOrchestrationInventory),
    ContainerInfra(OpenStackContainerInfraInventory),
    Rating(OpenStackRatingInventory),
    SharedFileSystems(OpenStackSharedFileSystemsInventory),
    LoadBalancer(OpenStackLoadBalancerInventory),
    Database(OpenStackDatabaseInventory),
    KeyManager(OpenStackKeyManagerInventory),
    ObjectStore(OpenStackObjectStoreInventory),
    Metric(OpenStackMetricInventory),
    Dns(OpenStackDnsInventory),
}

#[derive(Debug, Clone)]
pub struct OpenStackServiceReading {
    pub service: OpenStackServiceType,
    pub region_name: String,
    pub inventory: Option<OpenStackServiceInventory>,
    pub api_up: Option<bool>,
    pub answered: bool,
    pub observed_at_ms: i64,
    pub duration_in_ms: i64,
    pub refresh_cycle_in_minutes: Option<u64>,
    pub does_not_vouch_for_rows: bool,
}

struct MetricBeingBuilt {
    name: String,
    description: String,
    unit: Option<String>,
    data_points: Vec<DataPoint>,
}

struct DataPoint {
    attributes: Vec<(String, String)>,
    time_unix_nano: String,
    value: f64,
}

fn compare_datapoints_as_exporter(a: &DataPoint, b: &DataPoint) -> std::cmp::Ordering {
    let mut ia = 0usize;
    let mut ib = 0usize;
    while ia < a.attributes.len() || ib < b.attributes.len() {
        let ka = a.attributes.get(ia).map(|(k, _)| k.as_str());
        let kb = b.attributes.get(ib).map(|(k, _)| k.as_str());
        let both = ka == kb;
        let from_a = both || kb.is_none() || ka.is_some_and(|a_k| kb.is_some_and(|b_k| a_k < b_k));
        let from_b = both || ka.is_none() || kb.is_some_and(|b_k| ka.is_some_and(|a_k| b_k < a_k));
        let va = if from_a {
            a.attributes[ia].1.as_str()
        } else {
            ""
        };
        let vb = if from_b {
            b.attributes[ib].1.as_str()
        } else {
            ""
        };
        if from_a {
            ia += 1;
        }
        if from_b {
            ib += 1;
        }
        if va != vb {
            return va.cmp(vb);
        }
    }
    std::cmp::Ordering::Equal
}

#[derive(Default)]
struct LabelList(Vec<(&'static str, String)>);

impl LabelList {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn push_str(&mut self, key: &'static str, val: &str) {
        if !val.is_empty() {
            self.0.push((key, val.to_string()));
        }
    }

    fn push_opt(&mut self, key: &'static str, val: Option<&str>) {
        if let Some(s) = val {
            if !s.is_empty() {
                self.0.push((key, s.to_string()));
            }
        }
    }

    fn push_bool(&mut self, key: &'static str, val: bool) {
        self.0
            .push((key, if val { "true" } else { "false" }.to_string()));
    }

    fn push_opt_bool(&mut self, key: &'static str, val: Option<bool>) {
        if let Some(b) = val {
            self.push_bool(key, b);
        }
    }

    fn push_usize(&mut self, key: &'static str, val: usize) {
        self.0.push((key, val.to_string()));
    }

    fn push_u64(&mut self, key: &'static str, val: u64) {
        self.0.push((key, val.to_string()));
    }

    fn push_opt_f64(&mut self, key: &'static str, val: Option<f64>) {
        if let Some(s) = fmt_f64_label(val) {
            self.0.push((key, s));
        }
    }

    fn as_pairs(&self) -> Vec<(&str, &str)> {
        self.0.iter().map(|(k, v)| (*k, v.as_str())).collect()
    }
}

struct SeriesWriter<'a, 'b> {
    datapoint_count: usize,
    held_back_count: usize,
    metrics: Vec<MetricBeingBuilt>,
    metric_index: HashMap<String, usize>,
    region_name: String,
    service: OpenStackServiceType,
    time_unix_nano: String,
    gate: Option<&'a mut (dyn OpenStackSendGate + 'b)>,
}

impl<'a, 'b> SeriesWriter<'a, 'b> {
    fn new(
        reading: &OpenStackServiceReading,
        gate: Option<&'a mut (dyn OpenStackSendGate + 'b)>,
    ) -> Self {
        let nanos = (reading.observed_at_ms as i128).saturating_mul(1_000_000);
        Self {
            datapoint_count: 0,
            held_back_count: 0,
            metrics: Vec::new(),
            metric_index: HashMap::new(),
            region_name: reading.region_name.clone(),
            service: reading.service,
            time_unix_nano: nanos.to_string(),
            gate,
        }
    }

    fn add(&mut self, name: &str, labels: &LabelList, value: Option<f64>) {
        let metric_name = format!("{}_{name}", self.service.metric_prefix());
        if let Some(ref mut gate) = self.gate {
            let pairs = labels.as_pairs();
            if !gate.should_send(&metric_name, &pairs, value) {
                self.held_back_count += 1;
                return;
            }
        }
        if self.write(&metric_name, name, None, labels, value) {
            self.datapoint_count += 1;
        }
    }

    fn add_scrape_series(&mut self, name: &str, description: &str, unit: Option<&str>, value: f64) {
        let empty = LabelList::new();
        self.write(name, description, unit, &empty, Some(value));
    }

    fn write(
        &mut self,
        name: &str,
        description: &str,
        unit: Option<&str>,
        labels: &LabelList,
        value: Option<f64>,
    ) -> bool {
        let Some(val) = value.filter(|v| v.is_finite()) else {
            return false;
        };

        let idx = if let Some(&existing) = self.metric_index.get(name) {
            existing
        } else {
            let next = self.metrics.len();
            self.metrics.push(MetricBeingBuilt {
                name: name.to_string(),
                description: description.to_string(),
                unit: unit.map(ToString::to_string),
                data_points: Vec::new(),
            });
            self.metric_index.insert(name.to_string(), next);
            next
        };

        let mut attrs: Vec<(String, String)> = labels
            .0
            .iter()
            .filter(|(_, v)| !v.is_empty())
            .map(|(k, v)| ((*k).to_string(), to_bound(v)))
            .collect();
        attrs.push((
            "openstack.region.name".to_string(),
            self.region_name.clone(),
        ));
        attrs.push((
            "openstack_service".to_string(),
            self.service.as_str().to_string(),
        ));
        attrs.sort_by(|a, b| a.0.cmp(&b.0));

        self.metrics[idx].data_points.push(DataPoint {
            attributes: attrs,
            time_unix_nano: self.time_unix_nano.clone(),
            value: val,
        });
        true
    }

    fn into_metrics(self) -> Vec<Value> {
        let mut out = Vec::with_capacity(self.metrics.len());
        for mut metric in self.metrics {
            metric.data_points.sort_by(compare_datapoints_as_exporter);
            let dps: Vec<Value> = metric
                .data_points
                .into_iter()
                .map(|dp| {
                    let attrs: Vec<Value> = dp
                        .attributes
                        .into_iter()
                        .map(|(k, v)| json!({ "key": k, "value": { "stringValue": v } }))
                        .collect();
                    json!({
                        "attributes": attrs,
                        "timeUnixNano": dp.time_unix_nano,
                        "asDouble": dp.value,
                    })
                })
                .collect();
            let mut obj = serde_json::Map::new();
            obj.insert("name".to_string(), Value::String(metric.name));
            obj.insert("description".to_string(), Value::String(metric.description));
            if let Some(unit) = metric.unit {
                obj.insert("unit".to_string(), Value::String(unit));
            }
            obj.insert("gauge".to_string(), json!({ "dataPoints": dps }));
            obj.insert(
                "metadata".to_string(),
                json!([{ "key": "prometheus.type", "value": { "stringValue": "gauge" } }]),
            );
            out.push(Value::Object(obj));
        }
        out
    }
}

fn write_identity(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackIdentityInventory) {
    if let Some(ref domains) = inv.domains {
        w.add("domains", &LabelList::new(), Some(domains.len() as f64));
        for d in domains {
            let mut l = LabelList::new();
            l.push_opt("description", d.description.as_deref());
            l.push_bool("enabled", d.enabled);
            l.push_opt("id", d.id.as_deref());
            l.push_opt("name", d.name.as_deref());
            w.add("domain_info", &l, Some(1.0));
        }
    }
    if let Some(ref projects) = inv.projects {
        w.add("projects", &LabelList::new(), Some(projects.len() as f64));
        for p in projects {
            let mut l = LabelList::new();
            l.push_bool("is_domain", p.is_domain);
            l.push_opt("description", p.description.as_deref());
            l.push_opt("domain_id", p.domain_id.as_deref());
            l.push_bool("enabled", p.enabled);
            l.push_opt("id", p.id.as_deref());
            l.push_opt("name", p.name.as_deref());
            l.push_opt("parent_id", p.parent_id.as_deref());
            l.push_str("tags", &p.tags.join(","));
            w.add("project_info", &l, Some(1.0));
        }
    }
    if let Some(n) = inv.region_count {
        w.add("regions", &LabelList::new(), Some(n as f64));
    }
    if let Some(n) = inv.user_count {
        w.add("users", &LabelList::new(), Some(n as f64));
    }
    if let Some(n) = inv.group_count {
        w.add("groups", &LabelList::new(), Some(n as f64));
    }
}

fn write_compute(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackComputeInventory) {
    if let Some(ref services) = inv.services {
        for s in services {
            let mut l = LabelList::new();
            l.push_opt("id", s.id.as_deref());
            l.push_opt("hostname", s.host.as_deref());
            l.push_opt("service", s.binary.as_deref());
            l.push_opt("adminState", s.status.as_deref());
            l.push_opt("zone", s.zone.as_deref());
            l.push_opt("disabledReason", s.disabled_reason.as_deref());
            l.push_opt_bool("forced_down", s.forced_down);
            w.add(
                "agent_state",
                &l,
                Some(if s.state.as_deref() == Some("up") {
                    1.0
                } else {
                    0.0
                }),
            );
        }
    }

    if let Some(ref hypervisors) = inv.hypervisors {
        let mut zone_of_host: HashMap<&str, &str> = HashMap::new();
        let mut aggs_of_host: HashMap<&str, Vec<&str>> = HashMap::new();
        for agg in inv.aggregates.as_deref().unwrap_or(&[]) {
            for host in &agg.hosts {
                if let Some(ref z) = agg.availability_zone {
                    zone_of_host.insert(host.as_str(), z.as_str());
                }
                if !agg.is_zone_only {
                    if let Some(ref name) = agg.name {
                        aggs_of_host
                            .entry(host.as_str())
                            .or_default()
                            .push(name.as_str());
                    }
                }
            }
        }
        for hv in hypervisors {
            let sh = hv.service_host.as_deref().unwrap_or("");
            let mut agg_names = aggs_of_host.get(sh).cloned().unwrap_or_default();
            agg_names.sort_unstable();
            let mut l = LabelList::new();
            l.push_opt("hostname", hv.hostname.as_deref());
            l.push_opt("availability_zone", zone_of_host.get(sh).copied());
            l.push_str("aggregates", &agg_names.join(","));

            w.add("running_vms", &l, hv.running_vms);
            w.add("current_workload", &l, hv.current_workload);
            w.add("vcpus_available", &l, hv.vcpus);
            w.add("vcpus_used", &l, hv.vcpus_used);
            w.add(
                "memory_available_bytes",
                &l,
                hv.memory_mb.map(|v| v * BYTES_PER_MIB),
            );
            w.add(
                "memory_used_bytes",
                &l,
                hv.memory_mb_used.map(|v| v * BYTES_PER_MIB),
            );
            w.add(
                "local_storage_available_bytes",
                &l,
                hv.local_gb.map(|v| v * BYTES_PER_GIB),
            );
            w.add(
                "local_storage_used_bytes",
                &l,
                hv.local_gb_used.map(|v| v * BYTES_PER_GIB),
            );
            w.add(
                "free_disk_bytes",
                &l,
                hv.free_disk_gb.map(|v| v * BYTES_PER_GIB),
            );
        }
    }

    if let Some(ref flavors) = inv.flavors {
        w.add("flavors", &LabelList::new(), Some(flavors.len() as f64));
        for flv in flavors {
            let mut l = LabelList::new();
            l.push_opt("id", flv.id.as_deref());
            l.push_opt("name", flv.name.as_deref());
            l.push_opt_f64("vcpus", flv.vcpus);
            l.push_opt_f64("ram", flv.ram);
            l.push_opt_f64("disk", flv.disk);
            l.push_bool("is_public", flv.is_public);
            l.push_str(
                "placement_resources",
                &to_openstack_resources_query(&flv.request.resources),
            );
            l.push_str("placement_required", &flv.request.required_traits.join(","));
            l.push_str(
                "placement_forbidden",
                &flv.request.forbidden_traits.join(","),
            );
            if flv.is_disabled {
                l.push_bool("is_disabled", true);
            }
            w.add("flavor", &l, Some(1.0));
        }
    }

    if let Some(azs) = inv.availability_zone_count {
        w.add("availability_zones", &LabelList::new(), Some(azs as f64));
    }

    if let Some(ref servers) = inv.servers {
        let mut flavor_id_by_name: HashMap<&str, &str> = HashMap::new();
        for flv in inv.flavors.as_deref().unwrap_or(&[]) {
            if let (Some(ref name), Some(ref id)) = (&flv.name, &flv.id) {
                flavor_id_by_name.insert(name.as_str(), id.as_str());
            }
        }
        w.add("total_vms", &LabelList::new(), Some(servers.len() as f64));
        for srv in servers {
            let flavor_id = srv.flavor_id.as_deref().or_else(|| {
                srv.flavor_name
                    .as_deref()
                    .and_then(|n| flavor_id_by_name.get(n).copied())
            });
            let mut l = LabelList::new();
            l.push_str("id", &srv.id);
            l.push_opt("status", srv.status.as_deref());
            l.push_opt("name", srv.name.as_deref());
            l.push_opt("tenant_id", srv.tenant_id.as_deref());
            l.push_opt("user_id", srv.user_id.as_deref());
            l.push_opt("address_ipv4", srv.address_ipv4.as_deref());
            l.push_opt("address_ipv6", srv.address_ipv6.as_deref());
            if let Ok(nets_json) = serde_json::to_string(&srv.network_names) {
                l.push_str("network_names", &nets_json);
            }
            l.push_opt("host_id", srv.host_id.as_deref());
            l.push_opt("hypervisor_hostname", srv.hypervisor_hostname.as_deref());
            l.push_str("uuid", &srv.id);
            l.push_opt("availability_zone", srv.availability_zone.as_deref());
            l.push_opt("flavor_id", flavor_id);
            l.push_opt("instance_libvirt", srv.instance_name.as_deref());
            l.push_opt("image_id", srv.image_id.as_deref());
            l.push_opt("task_state", srv.task_state.as_deref());
            l.push_opt("updated_at", srv.updated_at.as_deref());
            l.push_opt("fault_message", srv.fault_message.as_deref());
            w.add(
                "server_status",
                &l,
                Some(server_status_code(srv.status.as_deref())),
            );
        }
    }

    for proj in inv.quotas.as_deref().unwrap_or(&[]) {
        for (name, detail) in &proj.quotas {
            for (kind, val) in [
                ("in_use", detail.in_use),
                ("reserved", detail.reserved),
                ("limit", detail.limit),
            ] {
                let mut l = LabelList::new();
                l.push_str("type", kind);
                l.push_opt("tenant", proj.project_name.as_deref());
                l.push_str("tenant_id", &proj.project_id);
                w.add(&format!("quota_{name}"), &l, Some(val));
            }
        }
    }

    for proj in inv.limits.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("tenant", proj.project_name.as_deref());
        l.push_str("tenant_id", &proj.project_id);
        w.add("limits_vcpus_max", &l, proj.max_total_cores);
        w.add("limits_vcpus_used", &l, proj.total_cores_used);
        w.add("limits_memory_max", &l, proj.max_total_ram_size);
        w.add("limits_memory_used", &l, proj.total_ram_used);
        w.add("limits_instances_max", &l, proj.max_total_instances);
        w.add("limits_instances_used", &l, proj.total_instances_used);
    }
}

fn write_placement(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackPlacementInventory) {
    for p in inv.providers.as_deref().unwrap_or(&[]) {
        for item in p.inventories.as_deref().unwrap_or(&[]) {
            let mut l = LabelList::new();
            l.push_opt("hostname", p.name.as_deref());
            l.push_str("resourcetype", &item.resource_class);
            w.add("resource_total", &l, item.total);
            w.add("resource_allocation_ratio", &l, item.allocation_ratio);
            w.add("resource_generation", &l, p.generation);
            w.add("resource_reserved", &l, item.reserved);
        }
        if let Some(ref usages) = p.usages {
            for (rc, &val) in usages {
                let mut l = LabelList::new();
                l.push_opt("hostname", p.name.as_deref());
                l.push_str("resourcetype", rc);
                w.add("resource_usage", &l, Some(val));
            }
        }
        for alloc in p.allocations.as_deref().unwrap_or(&[]) {
            let mut l = LabelList::new();
            l.push_opt("hostname", p.name.as_deref());
            l.push_str("uuid", &alloc.consumer_id);
            l.push_str("resourcetype", &alloc.resource_class);
            w.add("resource_provider_allocations", &l, Some(alloc.amount));
        }
    }

    for ans in inv.flavor_answers.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_str("flavor_id", &ans.flavor_id);
        l.push_opt("flavor", ans.flavor_name.as_deref());
        l.push_str("scope", "region");
        l.push_str("asked_at", &ans.asked_at);
        l.push_u64("hosts_with_room", ans.answer.hosts_with_room);
        l.push_bool("is_capped", ans.answer.is_capped);
        w.add("flavor_fits", &l, Some(ans.answer.fits as f64));

        for (zone, &fits) in &ans.answer.by_zone {
            let mut zl = LabelList::new();
            zl.push_str("flavor_id", &ans.flavor_id);
            zl.push_opt("flavor", ans.flavor_name.as_deref());
            zl.push_str("scope", "zone");
            zl.push_str("scope_name", zone);
            w.add("flavor_fits", &zl, Some(fits as f64));
        }
        for (agg, &fits) in &ans.answer.by_aggregate {
            let mut al = LabelList::new();
            al.push_str("flavor_id", &ans.flavor_id);
            al.push_opt("flavor", ans.flavor_name.as_deref());
            al.push_str("scope", "aggregate");
            al.push_str("scope_name", agg);
            w.add("flavor_fits", &al, Some(fits as f64));
        }
    }
}

fn write_network(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackNetworkInventory) {
    let mut nets_of_dhcp: HashMap<&str, usize> = HashMap::new();
    let mut dhcps_of_net: HashMap<&str, Vec<&str>> = HashMap::new();
    for rec in inv.dhcp_agent_networks.as_deref().unwrap_or(&[]) {
        nets_of_dhcp.insert(rec.agent_id.as_str(), rec.network_ids.len());
        for nid in &rec.network_ids {
            dhcps_of_net
                .entry(nid.as_str())
                .or_default()
                .push(rec.agent_id.as_str());
        }
    }

    for agent in inv.agents.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("id", agent.id.as_deref());
        l.push_opt("hostname", agent.host.as_deref());
        l.push_opt("service", agent.binary.as_deref());
        l.push_str("adminState", if agent.is_admin_up { "up" } else { "down" });
        l.push_opt("availability_zone", agent.availability_zone.as_deref());
        if let Some(cnt) = agent.id.as_deref().and_then(|id| nets_of_dhcp.get(id)) {
            l.push_usize("dhcp_network_count", *cnt);
        }
        w.add(
            "agent_state",
            &l,
            Some(if agent.is_alive { 1.0 } else { 0.0 }),
        );
    }

    if let Some(ref networks) = inv.networks {
        w.add("networks", &LabelList::new(), Some(networks.len() as f64));
        for net in networks {
            let mut l = LabelList::new();
            l.push_opt("id", net.id.as_deref());
            l.push_opt("tenant_id", net.tenant_id.as_deref());
            l.push_opt("status", net.status.as_deref());
            l.push_opt("name", net.name.as_deref());
            l.push_bool("is_shared", net.is_shared);
            l.push_bool("is_external", net.is_external);
            l.push_opt("provider_network_type", net.network_type.as_deref());
            l.push_opt("provider_physical_network", net.physical_network.as_deref());
            l.push_opt("provider_segmentation_id", net.segmentation_id.as_deref());
            l.push_str("subnets", &net.subnets.join(","));
            l.push_str("tags", &net.tags.join(","));
            l.push_opt_f64("mtu", Some(net.mtu));
            if let Some(mut ids) = net
                .id
                .as_deref()
                .and_then(|id| dhcps_of_net.get(id).cloned())
            {
                ids.sort_unstable();
                l.push_str("dhcp_agent_ids", &ids.join(","));
            }
            w.add(
                "network",
                &l,
                Some(network_status_code(net.status.as_deref())),
            );
        }
    }

    if let Some(ref subnets) = inv.subnets {
        w.add("subnets", &LabelList::new(), Some(subnets.len() as f64));
        for sub in subnets {
            let mut l = LabelList::new();
            l.push_opt("id", sub.id.as_deref());
            l.push_opt("tenant_id", sub.tenant_id.as_deref());
            l.push_opt("name", sub.name.as_deref());
            l.push_opt("network_id", sub.network_id.as_deref());
            l.push_opt("cidr", sub.cidr.as_deref());
            l.push_opt("gateway_ip", sub.gateway_ip.as_deref());
            l.push_bool("enable_dhcp", sub.enable_dhcp);
            l.push_str("dns_nameservers", &sub.dns_nameservers.join(","));
            l.push_str("tags", &sub.tags.join(","));
            w.add("subnet", &l, Some(1.0));
        }
    }

    if let Some(ref routers) = inv.routers {
        let mut not_active = 0usize;
        for r in routers {
            if r.status.as_deref() != Some("ACTIVE") {
                not_active += 1;
            }
            let mut l = LabelList::new();
            l.push_opt("id", r.id.as_deref());
            l.push_opt("name", r.name.as_deref());
            l.push_opt("project_id", r.project_id.as_deref());
            l.push_bool("admin_state_up", r.is_admin_up);
            l.push_opt("status", r.status.as_deref());
            l.push_opt("external_network_id", r.external_network_id.as_deref());
            w.add("router", &l, Some(1.0));
        }
        w.add("routers", &LabelList::new(), Some(routers.len() as f64));
        w.add(
            "routers_not_active",
            &LabelList::new(),
            Some(not_active as f64),
        );
    }

    for agent in inv.l3_agents.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_str("router_id", &agent.router_id);
        l.push_opt("l3_agent_id", agent.agent_id.as_deref());
        l.push_opt("ha_state", agent.ha_state.as_deref());
        l.push_bool("agent_alive", agent.is_alive);
        l.push_bool("agent_admin_up", agent.is_admin_up);
        l.push_opt("agent_host", agent.host.as_deref());
        w.add(
            "l3_agent_of_router",
            &l,
            Some(if agent.is_alive { 1.0 } else { 0.0 }),
        );
    }

    if let Some(ref fips) = inv.floating_ips {
        let mut assoc_not_active = 0usize;
        for f in fips {
            if f.fixed_ip.as_deref().is_some_and(|s| !s.is_empty())
                && f.status.as_deref() != Some("ACTIVE")
            {
                assoc_not_active += 1;
            }
            let mut l = LabelList::new();
            l.push_opt("id", f.id.as_deref());
            l.push_opt("floating_network_id", f.network_id.as_deref());
            l.push_opt("router_id", f.router_id.as_deref());
            l.push_opt("status", f.status.as_deref());
            l.push_opt("project_id", f.project_id.as_deref());
            l.push_opt("floating_ip_address", f.address.as_deref());
            l.push_opt("port_id", f.port_id.as_deref());
            w.add("floating_ip", &l, Some(1.0));
        }
        w.add("floating_ips", &LabelList::new(), Some(fips.len() as f64));
        w.add(
            "floating_ips_associated_not_active",
            &LabelList::new(),
            Some(assoc_not_active as f64),
        );
    }

    for sub in inv.ip_availabilities.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("network_id", sub.network_id.as_deref());
        l.push_opt("network_name", sub.network_name.as_deref());
        l.push_opt_f64("ip_version", sub.ip_version);
        l.push_opt("cidr", sub.cidr.as_deref());
        l.push_opt("subnet_name", sub.subnet_name.as_deref());
        l.push_opt("project_id", sub.project_id.as_deref());
        w.add("network_ip_availabilities_total", &l, sub.total_ips);
        w.add("network_ip_availabilities_used", &l, sub.used_ips);
    }

    if let Some(sg) = inv.security_group_count {
        w.add("security_groups", &LabelList::new(), Some(sg as f64));
    }

    if let Some(ref ports) = inv.ports {
        let mut without_addr = 0usize;
        let mut lb_not_active = 0usize;
        for p in ports {
            if p.status.as_deref() == Some("ACTIVE") && p.fixed_ips.is_empty() {
                without_addr += 1;
            }
            if p.device_owner.as_deref() == Some("neutron:LOADBALANCERV2")
                && p.status.as_deref() != Some("ACTIVE")
            {
                lb_not_active += 1;
            }
            let mut l = LabelList::new();
            l.push_opt("uuid", p.id.as_deref());
            l.push_opt("network_id", p.network_id.as_deref());
            l.push_opt("mac_address", p.mac_address.as_deref());
            l.push_opt("device_owner", p.device_owner.as_deref());
            l.push_opt("device_id", p.device_id.as_deref());
            l.push_opt("status", p.status.as_deref());
            l.push_opt("binding_vif_type", p.vif_type.as_deref());
            l.push_bool("admin_state_up", p.is_admin_up);
            l.push_str("fixed_ips", &p.fixed_ips.join(","));
            w.add("port", &l, Some(1.0));
        }
        w.add("ports", &LabelList::new(), Some(ports.len() as f64));
        w.add("ports_no_ips", &LabelList::new(), Some(without_addr as f64));
        w.add(
            "ports_lb_not_active",
            &LabelList::new(),
            Some(lb_not_active as f64),
        );
    }

    if let Some(n) = inv.vpn_endpoint_group_count {
        w.add("vpn_endpoint_groups", &LabelList::new(), Some(n as f64));
    }
    if let Some(n) = inv.vpn_ike_policy_count {
        w.add("vpn_ike_policies", &LabelList::new(), Some(n as f64));
    }
    if let Some(n) = inv.vpn_ipsec_policy_count {
        w.add("vpn_ipsec_policies", &LabelList::new(), Some(n as f64));
    }
    if let Some(ref svcs) = inv.vpn_services {
        w.add("vpn_services", &LabelList::new(), Some(svcs.len() as f64));
        for s in svcs {
            let mut l = LabelList::new();
            l.push_opt("id", s.id.as_deref());
            l.push_opt("project_id", s.project_id.as_deref());
            l.push_opt("subnet_id", s.subnet_id.as_deref());
            l.push_opt("router_id", s.router_id.as_deref());
            l.push_bool("admin_state_up", s.is_admin_up);
            l.push_opt("name", s.name.as_deref());
            l.push_opt("external_ipv4", s.external_ipv4.as_deref());
            l.push_opt("external_ipv6", s.external_ipv6.as_deref());
            l.push_opt("flavor_id", s.flavor_id.as_deref());
            w.add(
                "vpn_service",
                &l,
                Some(vpn_status_code(s.status.as_deref())),
            );
        }
    }
    if let Some(ref conns) = inv.vpn_connections {
        w.add(
            "vpn_siteconnections",
            &LabelList::new(),
            Some(conns.len() as f64),
        );
        for c in conns {
            let mut l = LabelList::new();
            l.push_opt("id", c.id.as_deref());
            l.push_opt("project_id", c.project_id.as_deref());
            l.push_bool("admin_state_up", c.is_admin_up);
            l.push_opt("name", c.name.as_deref());
            l.push_opt("vpn_service_id", c.vpn_service_id.as_deref());
            l.push_opt("ike_policy_id", c.ike_policy_id.as_deref());
            l.push_opt("ipsec_policy_id", c.ipsec_policy_id.as_deref());
            l.push_opt("peer_id", c.peer_id.as_deref());
            l.push_opt("peer_ep_group_id", c.peer_endpoint_group_id.as_deref());
            l.push_opt("local_id", c.local_id.as_deref());
            l.push_opt("local_ep_group_id", c.local_endpoint_group_id.as_deref());
            w.add(
                "vpn_siteconnection",
                &l,
                Some(vpn_status_code(c.status.as_deref())),
            );
        }
    }

    for proj in inv.quotas.as_deref().unwrap_or(&[]) {
        for (name, detail) in &proj.quotas {
            for (kind, val) in [
                ("used", detail.used),
                ("reserved", detail.reserved),
                ("limit", detail.limit),
            ] {
                let mut l = LabelList::new();
                l.push_str("type", kind);
                l.push_opt("tenant", proj.project_name.as_deref());
                l.push_str("tenant_id", &proj.project_id);
                w.add(&format!("quota_{name}"), &l, Some(val));
            }
        }
    }
}

fn write_inventory(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackServiceInventory) {
    match inv {
        OpenStackServiceInventory::Identity(i) => write_identity(w, i),
        OpenStackServiceInventory::Compute(i) => write_compute(w, i),
        OpenStackServiceInventory::Placement(i) => write_placement(w, i),
        OpenStackServiceInventory::Network(i) => write_network(w, i),
        OpenStackServiceInventory::Volume(i) => write_volume(w, i),
        OpenStackServiceInventory::Image(i) => write_image(w, i),
        OpenStackServiceInventory::BareMetal(i) => write_bare_metal(w, i),
        OpenStackServiceInventory::Orchestration(i) => write_orchestration(w, i),
        OpenStackServiceInventory::ContainerInfra(i) => write_container_infra(w, i),
        OpenStackServiceInventory::Rating(i) => write_rating(w, i),
        OpenStackServiceInventory::SharedFileSystems(i) => write_shared_file_systems(w, i),
        OpenStackServiceInventory::LoadBalancer(i) => write_load_balancer(w, i),
        OpenStackServiceInventory::Database(i) => write_database(w, i),
        OpenStackServiceInventory::KeyManager(i) => write_key_manager(w, i),
        OpenStackServiceInventory::ObjectStore(i) => write_object_store(w, i),
        OpenStackServiceInventory::Metric(i) => write_metric(w, i),
        OpenStackServiceInventory::Dns(i) => write_dns(w, i),
    }
}

#[derive(Debug, Clone)]
pub struct OpenStackOtlpBuildResult {
    pub resource_metrics: Vec<Value>,
    pub resource_count: usize,
    pub datapoint_count: usize,
}

/// Builds OTLP/JSON `resourceMetrics` matching `OpenStackOtlpBuilder.build`.
pub fn build_openstack_otlp_metrics(
    readings: &[OpenStackServiceReading],
    scope_version: &str,
    mut gate: Option<&mut dyn OpenStackSendGate>,
) -> OpenStackOtlpBuildResult {
    let mut resource_metrics = Vec::with_capacity(readings.len());
    let mut datapoint_count = 0usize;

    for reading in readings {
        let mut writer = SeriesWriter::new(reading, gate.as_deref_mut());
        if let Some(ref inv) = reading.inventory {
            write_inventory(&mut writer, inv);
        }

        if let Some(api_up) = reading.api_up {
            let mut l = LabelList::new();
            if let Some(rc) = reading.refresh_cycle_in_minutes {
                l.push_u64("refresh_cycle_minutes", rc);
            }
            if reading.does_not_vouch_for_rows {
                l.push_str("vouches_for_rows", "false");
            }
            writer.add("up", &l, Some(if api_up { 1.0 } else { 0.0 }));
        }

        let samples = (writer.datapoint_count + writer.held_back_count) as f64;
        writer.add_scrape_series(
            "up",
            "The scraping was successful",
            None,
            if reading.answered { 1.0 } else { 0.0 },
        );
        writer.add_scrape_series(
            "scrape_samples_scraped",
            "The number of samples the target exposed",
            None,
            samples,
        );
        writer.add_scrape_series(
            "scrape_duration_seconds",
            "Duration of the scrape",
            Some("s"),
            reading.duration_in_ms as f64 / 1000.0,
        );

        let dp_added = writer.datapoint_count + 3;
        let metrics = writer.into_metrics();
        resource_metrics.push(json!({
            "resource": { "attributes": [] },
            "scopeMetrics": [{
                "scope": { "name": SCOPE_NAME, "version": scope_version },
                "metrics": metrics,
            }]
        }));
        datapoint_count += dp_added;
    }

    let resource_count = resource_metrics.len();
    OpenStackOtlpBuildResult {
        resource_metrics,
        resource_count,
        datapoint_count,
    }
}

/// Retains only availability anchor series (`up`, `scrape_*`, `openstack_*_up`)
/// (`OpenStackOtlpBuilder.toAvailabilityOnly`).
pub fn to_availability_only(resource_metrics: &[Value]) -> Vec<Value> {
    let is_availability = |name: &str| {
        name == "up"
            || name == "scrape_samples_scraped"
            || name == "scrape_duration_seconds"
            || (name.starts_with("openstack_") && name.ends_with("_up"))
    };

    resource_metrics
        .iter()
        .map(|res| {
            let scopes = res
                .get("scopeMetrics")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .map(|sm| {
                            let filtered: Vec<Value> = sm
                                .get("metrics")
                                .and_then(Value::as_array)
                                .map(|ms| {
                                    ms.iter()
                                        .filter(|m| {
                                            m.get("name")
                                                .and_then(Value::as_str)
                                                .is_some_and(is_availability)
                                        })
                                        .cloned()
                                        .collect()
                                })
                                .unwrap_or_default();
                            json!({
                                "scope": sm.get("scope").cloned().unwrap_or_else(|| json!({})),
                                "metrics": filtered,
                            })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            json!({
                "resource": res.get("resource").cloned().unwrap_or_else(|| json!({ "attributes": [] })),
                "scopeMetrics": scopes,
            })
        })
        .collect()
}

#[cfg(test)]
mod status_code_tests {
    use super::*;

    #[test]
    fn all_openstack_status_code_tables_map_every_known_and_unknown_state() {
        for (i, s) in [
            "ACTIVE",
            "BUILD",
            "BUILD(spawning)",
            "DELETED",
            "ERROR",
            "HARD_REBOOT",
            "PASSWORD",
            "REBOOT",
            "REBUILD",
            "RESCUE",
            "RESIZE",
            "SHUTOFF",
            "SUSPENDED",
            "UNKNOWN",
            "VERIFY_RESIZE",
            "MIGRATING",
            "PAUSED",
            "REVERT_RESIZE",
            "SHELVED",
            "SHELVED_OFFLOADED",
            "SOFT_DELETED",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(server_status_code(Some(s)), i as f64);
        }
        assert_eq!(server_status_code(Some("OTHER")), -1.0);
        assert_eq!(server_status_code(None), -1.0);

        for (i, s) in ["ACTIVE", "BUILD", "DOWN", "ERROR"].iter().enumerate() {
            assert_eq!(network_status_code(Some(s)), i as f64);
        }
        assert_eq!(network_status_code(None), -1.0);

        for (i, s) in VPN_STATUSES.iter().enumerate() {
            assert_eq!(vpn_status_code(Some(s)), i as f64);
        }
        assert_eq!(vpn_status_code(None), -1.0);

        for (i, s) in VOLUME_STATUSES.iter().enumerate() {
            assert_eq!(volume_status_code(Some(s)), i as f64);
        }
        assert_eq!(volume_status_code(None), -1.0);

        for (s, code) in STACK_STATUS_LIST {
            assert_eq!(stack_status_code(Some(s)), code);
        }
        assert_eq!(stack_status_code(None), -1.0);

        for (i, s) in [
            "CREATE_COMPLETE",
            "CREATE_FAILED",
            "CREATE_IN_PROGRESS",
            "UPDATE_IN_PROGRESS",
            "UPDATE_FAILED",
            "UPDATE_COMPLETE",
            "DELETE_IN_PROGRESS",
            "DELETE_FAILED",
            "DELETE_COMPLETE",
            "RESUME_COMPLETE",
            "RESUME_FAILED",
            "RESTORE_COMPLETE",
            "ROLLBACK_IN_PROGRESS",
            "ROLLBACK_FAILED",
            "ROLLBACK_COMPLETE",
            "SNAPSHOT_COMPLETE",
            "CHECK_COMPLETE",
            "ADOPT_COMPLETE",
        ]
        .iter()
        .enumerate()
        {
            assert_eq!(cluster_status_code(Some(s)), i as f64);
        }
        assert_eq!(cluster_status_code(None), -1.0);

        assert_eq!(dns_status_code(Some("PENDING")), 0.0);
        assert_eq!(dns_status_code(Some("ACTIVE")), 1.0);
        assert_eq!(dns_status_code(Some("ERROR")), 3.0);
        assert_eq!(dns_status_code(Some("DELETED")), -1.0);
        assert_eq!(dns_status_code(None), -1.0);
        assert_eq!(database_status_code(Some("BUILD")), 1.0);
        assert_eq!(database_status_code(Some("ERROR")), 12.0);
        assert_eq!(database_status_code(None), -1.0);
    }
}
