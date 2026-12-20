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

fn write_volume(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackVolumeInventory) {
    for s in inv.services.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_str(
            "uuid",
            &stable_cinder_service_uuid(s.host.as_deref(), s.binary.as_deref()),
        );
        l.push_opt("hostname", s.host.as_deref());
        l.push_opt("service", s.binary.as_deref());
        l.push_opt("adminState", s.status.as_deref());
        l.push_opt("zone", s.zone.as_deref());
        l.push_opt("disabledReason", s.disabled_reason.as_deref());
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

    for pool in inv.pools.as_deref().unwrap_or(&[]) {
        let rbd = if is_openstack_rbd_protocol(pool.storage_protocol.as_deref()) {
            parse_openstack_rbd_location(pool.location_info.as_deref())
        } else {
            None
        };
        let mut l = LabelList::new();
        l.push_opt("name", pool.name.as_deref());
        l.push_opt("volume_backend_name", pool.backend_name.as_deref());
        l.push_opt("vendor_name", pool.vendor_name.as_deref());
        l.push_opt("storage_protocol", pool.storage_protocol.as_deref());
        l.push_opt("ceph_fsid", rbd.as_ref().map(|r| r.fsid.as_str()));
        l.push_opt(
            "ceph_pool",
            rbd.as_ref().and_then(|r| r.pool_name.as_deref()),
        );
        w.add("pool_capacity_free_gb", &l, pool.free_capacity_gb);
        w.add("pool_capacity_total_gb", &l, pool.total_capacity_gb);
    }

    if let Some(ref volumes) = inv.volumes {
        let mut by_status: BTreeMap<String, usize> = VOLUME_STATUSES
            .iter()
            .map(|s| ((*s).to_string(), 0))
            .collect();
        w.add("volumes", &LabelList::new(), Some(volumes.len() as f64));
        for v in volumes {
            let st = v.status.as_deref().unwrap_or("");
            *by_status.entry(st.to_string()).or_insert(0) += 1;

            let mut lgb = LabelList::new();
            lgb.push_opt("id", v.id.as_deref());
            lgb.push_opt("name", v.name.as_deref());
            lgb.push_opt("status", v.status.as_deref());
            lgb.push_opt("availability_zone", v.availability_zone.as_deref());
            lgb.push_opt("bootable", v.bootable.as_deref());
            lgb.push_opt("tenant_id", v.tenant_id.as_deref());
            lgb.push_opt("user_id", v.user_id.as_deref());
            lgb.push_opt("volume_type", v.volume_type.as_deref());
            lgb.push_opt("server_id", v.server_id.as_deref());
            lgb.push_opt("pool", v.pool_name.as_deref());
            lgb.push_opt("image_id", v.image_id.as_deref());
            lgb.push_opt("updated_at", v.updated_at.as_deref());
            w.add("volume_gb", &lgb, v.size_gb);

            let mut lst = LabelList::new();
            lst.push_opt("id", v.id.as_deref());
            lst.push_opt("name", v.name.as_deref());
            lst.push_opt("status", v.status.as_deref());
            lst.push_opt("bootable", v.bootable.as_deref());
            lst.push_opt("tenant_id", v.tenant_id.as_deref());
            lst.push_opt_f64("size", v.size_gb);
            lst.push_opt("volume_type", v.volume_type.as_deref());
            lst.push_opt("server_id", v.server_id.as_deref());
            w.add(
                "volume_status",
                &lst,
                Some(volume_status_code(v.status.as_deref())),
            );
        }
        for (status, count) in by_status {
            let mut l = LabelList::new();
            l.push_str("status", &status);
            w.add("volume_status_counter", &l, Some(count as f64));
        }
    }

    if let Some(ref snapshots) = inv.snapshots {
        w.add("snapshots", &LabelList::new(), Some(snapshots.len() as f64));
        for s in snapshots {
            let mut l = LabelList::new();
            l.push_opt("id", s.id.as_deref());
            l.push_opt("name", s.name.as_deref());
            l.push_opt("status", s.status.as_deref());
            l.push_opt("tenant_id", s.tenant_id.as_deref());
            l.push_opt("volume_id", s.volume_id.as_deref());
            l.push_opt("created_at", s.created_at.as_deref());
            l.push_opt("updated_at", s.updated_at.as_deref());
            w.add("snapshot_gb", &l, s.size_gb);
        }
    }

    for b in inv.backups.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("id", b.id.as_deref());
        l.push_opt("name", b.name.as_deref());
        l.push_opt("status", b.status.as_deref());
        l.push_opt("tenant_id", b.tenant_id.as_deref());
        l.push_opt("volume_id", b.volume_id.as_deref());
        l.push_opt("availability_zone", b.availability_zone.as_deref());
        l.push_bool("is_incremental", b.is_incremental);
        l.push_opt("updated_at", b.updated_at.as_deref());
        w.add("backup_gb", &l, b.size_gb);
    }

    for proj in inv.limits.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("tenant", proj.project_name.as_deref());
        l.push_str("tenant_id", &proj.project_id);
        w.add("limits_volume_max_gb", &l, proj.volume_max_gb);
        w.add("limits_volume_used_gb", &l, proj.volume_used_gb);
        w.add("limits_backup_max_gb", &l, proj.backup_max_gb);
        w.add("limits_backup_used_gb", &l, proj.backup_used_gb);
        for (vt, &limit) in &proj.type_quota_gb {
            let mut vl = LabelList::new();
            vl.push_opt("tenant", proj.project_name.as_deref());
            vl.push_str("tenant_id", &proj.project_id);
            vl.push_str("volume_type", vt);
            w.add("volume_type_quota_gigabytes", &vl, Some(limit));
        }
    }
}

fn write_image(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackImageInventory) {
    let Some(ref images) = inv.images else {
        return;
    };
    w.add("images", &LabelList::new(), Some(images.len() as f64));
    for img in images {
        let mut lb = LabelList::new();
        lb.push_opt("id", img.id.as_deref());
        lb.push_opt("name", img.name.as_deref());
        lb.push_opt("tenant_id", img.owner.as_deref());
        lb.push_opt("image_type", img.image_type.as_deref());
        lb.push_opt("updated_at", img.updated_at.as_deref());
        w.add("image_bytes", &lb, Some(img.size_bytes));

        if let Some(created_sec) = to_unix_seconds(img.created_at.as_deref()) {
            let mut lc = LabelList::new();
            lc.push_opt("id", img.id.as_deref());
            lc.push_opt("name", img.name.as_deref());
            lc.push_opt("tenant_id", img.owner.as_deref());
            lc.push_opt("visibility", img.visibility.as_deref());
            lc.push_bool("hidden", img.is_hidden);
            lc.push_bool("protected", img.is_protected);
            lc.push_opt("status", img.status.as_deref());
            w.add("image_created_at", &lc, Some(created_sec));
        }
    }
}

fn write_bare_metal(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackBareMetalInventory) {
    for node in inv.nodes.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("id", node.uuid.as_deref());
        l.push_opt("name", node.name.as_deref());
        l.push_opt("provision_state", node.provision_state.as_deref());
        l.push_opt("power_state", node.power_state.as_deref());
        l.push_bool("maintenance", node.is_in_maintenance);
        l.push_opt("maintenance_reason", node.maintenance_reason.as_deref());
        l.push_opt("resource_class", node.resource_class.as_deref());
        l.push_bool("retired", node.is_retired);
        l.push_opt("retired_reason", node.retired_reason.as_deref());
        l.push_bool("console_enabled", node.is_console_enabled);
        l.push_opt("driver", node.driver.as_deref());
        l.push_opt("owner", node.owner.as_deref());
        l.push_opt("lessee", node.lessee.as_deref());
        l.push_opt("instance_uuid", node.instance_uuid.as_deref());
        l.push_opt("conductor", node.conductor.as_deref());
        l.push_opt("conductor_group", node.conductor_group.as_deref());
        l.push_opt("fault", node.fault.as_deref());
        l.push_opt(
            "target_provision_state",
            node.target_provision_state.as_deref(),
        );
        l.push_opt("target_power_state", node.target_power_state.as_deref());
        l.push_opt("last_error", node.last_error.as_deref());
        w.add("node", &l, Some(1.0));

        let mut times = LabelList::new();
        times.push_opt("id", node.uuid.as_deref());
        times.push_opt("name", node.name.as_deref());
        times.push_opt("provision_state", node.provision_state.as_deref());
        w.add(
            "node_provision_updated_at",
            &times,
            to_unix_seconds(node.provision_updated_at.as_deref()),
        );
        w.add(
            "node_updated_at",
            &times,
            to_unix_seconds(node.updated_at.as_deref()),
        );
    }

    for cond in inv.conductors.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("hostname", cond.hostname.as_deref());
        l.push_str("service", "ironic-conductor");
        l.push_opt("conductor_group", cond.conductor_group.as_deref());
        w.add(
            "agent_state",
            &l,
            Some(if cond.is_alive { 1.0 } else { 0.0 }),
        );
    }
}

fn write_orchestration(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackOrchestrationInventory) {
    if let Some(ref stacks) = inv.stacks {
        let mut counts: BTreeMap<String, usize> = STACK_STATUS_LIST
            .iter()
            .map(|(k, _)| ((*k).to_string(), 0))
            .collect();
        for stack in stacks {
            let st = stack.status.as_deref().unwrap_or("");
            *counts.entry(st.to_string()).or_insert(0) += 1;
            let mut l = LabelList::new();
            l.push_opt("id", stack.id.as_deref());
            l.push_opt("name", stack.name.as_deref());
            l.push_opt("project_id", stack.project_id.as_deref());
            l.push_opt("status", stack.status.as_deref());
            l.push_str(
                "status_reason",
                &to_bound(stack.status_reason.as_deref().unwrap_or("")),
            );
            l.push_opt("parent_id", stack.parent_id.as_deref());
            if let Some(ref res) = stack.resources {
                l.push_str("resources_read", "true");
                l.push_str("owned_instance_ids", &res.instance_ids.join(","));
                l.push_usize("owned_instance_count", res.instance_ids.len());
                l.push_str("owned_volume_ids", &res.volume_ids.join(","));
                l.push_usize("owned_volume_count", res.volume_ids.len());
            }
            w.add(
                "stack_status",
                &l,
                Some(stack_status_code(stack.status.as_deref())),
            );
        }
        for (status, count) in counts {
            let mut l = LabelList::new();
            l.push_str("status", &status);
            w.add("stack_status_counter", &l, Some(count as f64));
        }
    }

    for eng in inv.engines.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("hostname", eng.host.as_deref());
        l.push_opt("service", eng.binary.as_deref());
        l.push_opt("id", eng.id.as_deref());
        w.add("agent_state", &l, Some(if eng.is_up { 1.0 } else { 0.0 }));
    }
}

fn write_container_infra(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackContainerInfraInventory) {
    if let Some(ref clusters) = inv.clusters {
        w.add(
            "total_clusters",
            &LabelList::new(),
            Some(clusters.len() as f64),
        );
        for c in clusters {
            let mut lm = LabelList::new();
            lm.push_opt("uuid", c.uuid.as_deref());
            lm.push_opt("name", c.name.as_deref());
            lm.push_opt("stack_id", c.stack_id.as_deref());
            lm.push_opt("status", c.status.as_deref());
            lm.push_opt("project_id", c.project_id.as_deref());
            lm.push_opt_f64("node_count", c.node_count);
            w.add("cluster_masters", &lm, c.master_count);

            let mut ln = LabelList::new();
            ln.push_opt("uuid", c.uuid.as_deref());
            ln.push_opt("name", c.name.as_deref());
            ln.push_opt("stack_id", c.stack_id.as_deref());
            ln.push_opt("status", c.status.as_deref());
            ln.push_opt("project_id", c.project_id.as_deref());
            ln.push_opt_f64("master_count", c.master_count);
            w.add("cluster_nodes", &ln, c.node_count);

            let mut ls = LabelList::new();
            ls.push_opt("uuid", c.uuid.as_deref());
            ls.push_opt("name", c.name.as_deref());
            ls.push_opt("stack_id", c.stack_id.as_deref());
            ls.push_opt("status", c.status.as_deref());
            ls.push_opt("project_id", c.project_id.as_deref());
            ls.push_opt_f64("node_count", c.node_count);
            ls.push_opt_f64("master_count", c.master_count);
            ls.push_str(
                "status_reason",
                &to_bound(c.status_reason.as_deref().unwrap_or("")),
            );
            ls.push_opt("health_status", c.health_status.as_deref());
            ls.push_opt("cluster_template_id", c.cluster_template_id.as_deref());
            ls.push_opt("cluster_template_name", c.cluster_template_name.as_deref());
            ls.push_opt("coe_version", c.coe_version.as_deref());
            ls.push_opt("api_address", c.api_address.as_deref());
            w.add(
                "cluster_status",
                &ls,
                Some(cluster_status_code(c.status.as_deref())),
            );
        }
    }

    for cond in inv.conductors.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("hostname", cond.host.as_deref());
        l.push_opt("service", cond.binary.as_deref());
        l.push_str(
            "adminState",
            if cond.is_disabled {
                "disabled"
            } else {
                "enabled"
            },
        );
        l.push_opt("disabledReason", cond.disabled_reason.as_deref());
        w.add("agent_state", &l, Some(if cond.is_up { 1.0 } else { 0.0 }));
    }
}

fn write_load_balancer(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackLoadBalancerInventory) {
    if let Some(ref lbs) = inv.load_balancers {
        w.add(
            "total_loadbalancers",
            &LabelList::new(),
            Some(lbs.len() as f64),
        );
        for lb in lbs {
            let mut l = LabelList::new();
            l.push_opt("id", lb.id.as_deref());
            l.push_opt("name", lb.name.as_deref());
            l.push_opt("operating_status", lb.operating_status.as_deref());
            l.push_opt("project_id", lb.project_id.as_deref());
            l.push_opt("provider", lb.provider.as_deref());
            l.push_opt("provisioning_status", lb.provisioning_status.as_deref());
            l.push_opt("vip_address", lb.vip_address.as_deref());
            w.add(
                "loadbalancer_status",
                &l,
                Some(load_balancer_operating_code(lb.operating_status.as_deref())),
            );
        }
    }

    if let Some(ref pools) = inv.pools {
        w.add("total_pools", &LabelList::new(), Some(pools.len() as f64));
        for p in pools {
            let mut l = LabelList::new();
            l.push_opt("id", p.id.as_deref());
            l.push_opt("lb_algorithm", p.algorithm.as_deref());
            l.push_opt("loadbalancers", p.load_balancer_ids.as_deref());
            l.push_opt("name", p.name.as_deref());
            l.push_opt("operating_status", p.operating_status.as_deref());
            l.push_opt("project_id", p.project_id.as_deref());
            l.push_opt("protocol", p.protocol.as_deref());
            l.push_opt("provisioning_status", p.provisioning_status.as_deref());
            w.add(
                "pool_status",
                &l,
                Some(if p.provisioning_status.as_deref() == Some("ACTIVE") {
                    0.0
                } else {
                    -1.0
                }),
            );
        }
    }

    if let Some(ref amphorae) = inv.amphorae {
        w.add(
            "total_amphorae",
            &LabelList::new(),
            Some(amphorae.len() as f64),
        );
        for a in amphorae {
            let mut l = LabelList::new();
            l.push_opt("cert_expiration", a.cert_expiration.as_deref());
            l.push_opt("compute_id", a.compute_id.as_deref());
            l.push_opt("ha_ip", a.ha_ip.as_deref());
            l.push_opt("id", a.id.as_deref());
            l.push_opt("lb_network_ip", a.management_ip.as_deref());
            l.push_opt("loadbalancer_id", a.load_balancer_id.as_deref());
            l.push_opt("role", a.role.as_deref());
            l.push_opt("status", a.status.as_deref());
            w.add(
                "amphora_status",
                &l,
                Some(amphora_status_code(a.status.as_deref())),
            );
        }
    }

    for listener in inv.listeners.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("id", listener.id.as_deref());
        l.push_opt("name", listener.name.as_deref());
        l.push_opt("project_id", listener.project_id.as_deref());
        l.push_opt("loadbalancer_id", listener.load_balancer_id.as_deref());
        l.push_opt("default_pool_id", listener.default_pool_id.as_deref());
        l.push_opt("protocol", listener.protocol.as_deref());
        l.push_opt_f64("protocol_port", listener.protocol_port);
        l.push_opt(
            "provisioning_status",
            listener.provisioning_status.as_deref(),
        );
        l.push_opt("operating_status", listener.operating_status.as_deref());
        w.add("listener_status", &l, Some(1.0));
    }

    for m in inv.members.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("id", m.id.as_deref());
        l.push_opt("name", m.name.as_deref());
        l.push_str("pool_id", &m.pool_id);
        l.push_opt("project_id", m.project_id.as_deref());
        l.push_opt("address", m.address.as_deref());
        l.push_opt_f64("protocol_port", m.protocol_port);
        l.push_opt_f64("weight", m.weight);
        l.push_bool("backup", m.is_backup);
        l.push_opt("provisioning_status", m.provisioning_status.as_deref());
        l.push_opt("operating_status", m.operating_status.as_deref());
        w.add("member_status", &l, Some(1.0));
    }

    for r in inv.rates.as_deref().unwrap_or(&[]) {
        let prefix = match r.scope {
            OctaviaRateScope::Listener => "listener_stats",
            OctaviaRateScope::LoadBalancer => "stats",
        };
        let mut l = LabelList::new();
        l.push_str("id", &r.id);
        l.push_opt("name", r.name.as_deref());
        if r.scope == OctaviaRateScope::Listener {
            l.push_opt("loadbalancer_id", r.load_balancer_id.as_deref());
        }
        for (suffix, val) in [
            ("active_connections", r.active_connections),
            ("connections_per_second", r.connections_per_second),
            ("bytes_in_per_second", r.bytes_in_per_second),
            ("bytes_out_per_second", r.bytes_out_per_second),
            ("request_errors_per_second", r.request_errors_per_second),
        ] {
            if val.is_some() {
                w.add(&format!("{prefix}_{suffix}"), &l, val);
            }
        }
    }
}

fn write_shared_file_systems(
    w: &mut SeriesWriter<'_, '_>,
    inv: &OpenStackSharedFileSystemsInventory,
) {
    if let Some(ref shares) = inv.shares {
        w.add(
            "shares_counter",
            &LabelList::new(),
            Some(shares.len() as f64),
        );
        let mut counts: BTreeMap<String, usize> = SHARE_COUNTED_STATUSES
            .iter()
            .map(|s| ((*s).to_string(), 0))
            .collect();
        for sh in shares {
            let st = sh.status.as_deref().unwrap_or("");
            *counts.entry(st.to_string()).or_insert(0) += 1;

            let mut lgb = LabelList::new();
            lgb.push_opt("id", sh.id.as_deref());
            lgb.push_opt("name", sh.name.as_deref());
            lgb.push_opt("project_id", sh.project_id.as_deref());
            lgb.push_opt("share_proto", sh.protocol.as_deref());
            lgb.push_opt("share_type", sh.share_type_name.as_deref());
            lgb.push_opt("status", sh.status.as_deref());
            lgb.push_opt("access_rules_status", sh.access_rules_status.as_deref());
            lgb.push_opt("host", sh.host.as_deref());
            lgb.push_opt("availability_zone", sh.availability_zone.as_deref());
            w.add("share_gb", &lgb, sh.size_gb);

            let mut lst = LabelList::new();
            lst.push_opt("id", sh.id.as_deref());
            lst.push_opt("name", sh.name.as_deref());
            lst.push_opt("project_id", sh.project_id.as_deref());
            lst.push_opt("share_proto", sh.protocol.as_deref());
            lst.push_opt("share_type", sh.share_type_name.as_deref());
            lst.push_opt("status", sh.status.as_deref());
            lst.push_opt("access_rules_status", sh.access_rules_status.as_deref());
            lst.push_opt("host", sh.host.as_deref());
            lst.push_opt_f64("size", sh.size_gb);
            w.add(
                "share_status",
                &lst,
                Some(share_status_code(sh.status.as_deref())),
            );
        }
        for (status, count) in counts {
            let mut l = LabelList::new();
            l.push_str("status", &status);
            w.add("share_status_counter", &l, Some(count as f64));
        }
    }

    for svc in inv.services.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("hostname", svc.host.as_deref());
        l.push_opt("service", svc.binary.as_deref());
        l.push_opt("zone", svc.zone.as_deref());
        l.push_opt("state", svc.state.as_deref());
        l.push_str(
            "adminState",
            if svc.is_disabled {
                "disabled"
            } else {
                "enabled"
            },
        );
        w.add(
            "agent_state",
            &l,
            Some(if svc.state.as_deref() == Some("up") {
                1.0
            } else {
                0.0
            }),
        );
    }
}

fn write_dns(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackDnsInventory) {
    if let Some(ref zones) = inv.zones {
        w.add("zones", &LabelList::new(), Some(zones.len() as f64));
        for z in zones {
            let mut l = LabelList::new();
            l.push_opt("id", z.id.as_deref());
            l.push_opt("name", z.name.as_deref());
            l.push_opt("status", z.status.as_deref());
            l.push_opt("tenant_id", z.project_id.as_deref());
            l.push_opt("type", z.zone_type.as_deref());
            l.push_opt("action", z.action.as_deref());
            w.add(
                "zone_status",
                &l,
                Some(dns_status_code(z.status.as_deref())),
            );
        }
    }

    let mut held_by: BTreeMap<String, (Option<String>, Option<String>, usize)> = BTreeMap::new();
    for rs in inv.recordsets.as_deref().unwrap_or(&[]) {
        let zid = rs.zone_id.clone().unwrap_or_default();
        let entry = held_by
            .entry(zid)
            .or_insert_with(|| (rs.zone_name.clone(), rs.project_id.clone(), 0));
        entry.2 += 1;

        let mut l = LabelList::new();
        l.push_opt("id", rs.id.as_deref());
        l.push_opt("name", rs.name.as_deref());
        l.push_opt("status", rs.status.as_deref());
        l.push_opt("type", rs.record_type.as_deref());
        l.push_opt("zone_id", rs.zone_id.as_deref());
        l.push_opt("zone_name", rs.zone_name.as_deref());
        w.add(
            "recordsets_status",
            &l,
            Some(dns_status_code(rs.status.as_deref())),
        );
    }
    for (zone_id, (zone_name, project_id, count)) in held_by {
        let mut l = LabelList::new();
        l.push_opt("tenant_id", project_id.as_deref());
        l.push_str("zone_id", &zone_id);
        l.push_opt("zone_name", zone_name.as_deref());
        w.add("recordsets", &l, Some(count as f64));
    }

    for svc in inv.services.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("hostname", svc.host.as_deref());
        l.push_opt("service", svc.name.as_deref());
        l.push_opt("state", svc.status.as_deref());
        l.push_str("adminState", "enabled");
        w.add(
            "agent_state",
            &l,
            Some(if svc.status.as_deref() == Some("UP") {
                1.0
            } else {
                0.0
            }),
        );
    }
}

fn write_swift_recon(w: &mut SeriesWriter<'_, '_>, servers: &[SwiftReconServerRecord]) {
    w.add(
        "recon_servers",
        &LabelList::new(),
        Some(servers.len() as f64),
    );
    if servers.is_empty() {
        return;
    }

    let answering: Vec<&SwiftReconServerRecord> =
        servers.iter().filter(|s| s.is_answering).collect();
    let mut oldest: Option<f64> = None;

    for server in servers {
        let mut la = LabelList::new();
        la.push_str("address", &server.address);
        w.add(
            "recon_up",
            &la,
            Some(if server.is_answering { 1.0 } else { 0.0 }),
        );
        for rep in &server.replication {
            let mut lr = LabelList::new();
            lr.push_str("address", &server.address);
            lr.push_str("ring", &rep.ring);
            w.add("recon_replication_age_seconds", &lr, rep.age_seconds);
            w.add("recon_replication_failures", &lr, rep.failures);
            if let Some(age) = rep.age_seconds {
                oldest = Some(oldest.map_or(age, |prev| prev.max(age)));
            }
        }
        w.add("recon_unmounted_drives", &la, server.unmounted_drives);
    }

    let mut checksums: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for server in &answering {
        for (ring, md5) in &server.ring_checksums {
            checksums
                .entry(ring.as_str())
                .or_default()
                .insert(md5.as_str());
        }
    }
    let mut differing = 0usize;
    for (ring, set) in checksums {
        let differs = set.len() > 1;
        if differs {
            differing += 1;
        }
        let mut l = LabelList::new();
        l.push_str("ring", ring);
        w.add(
            "recon_rings_differ",
            &l,
            Some(if differs { 1.0 } else { 0.0 }),
        );
    }
    w.add(
        "recon_servers_not_answering",
        &LabelList::new(),
        Some((servers.len() - answering.len()) as f64),
    );
    w.add(
        "recon_rings_differing",
        &LabelList::new(),
        Some(differing as f64),
    );
    w.add(
        "recon_oldest_replication_seconds",
        &LabelList::new(),
        oldest,
    );
}

fn write_object_store(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackObjectStoreInventory) {
    write_swift_recon(w, inv.recon_servers.as_deref().unwrap_or(&[]));
    for c in inv.containers.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_opt("container_name", c.name.as_deref());
        l.push_opt("tenant_id", c.project_id.as_deref());
        w.add("bytes", &l, c.bytes);
        w.add("objects", &l, c.objects);
    }
}

fn write_metric(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackMetricInventory) {
    let Some(ref st) = inv.status else {
        return;
    };
    w.add(
        "status_measures_to_process",
        &LabelList::new(),
        st.measures_to_process,
    );
    w.add(
        "status_metric_having_measures_to_process",
        &LabelList::new(),
        st.metrics_with_measures,
    );
    w.add(
        "status_metricd_processors",
        &LabelList::new(),
        st.processors.map(|p| p as f64),
    );
}

fn write_key_manager(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackKeyManagerInventory) {
    w.add(
        "secrets",
        &LabelList::new(),
        inv.secret_count.map(|n| n as f64),
    );
    w.add(
        "orders",
        &LabelList::new(),
        inv.order_count.map(|n| n as f64),
    );
    w.add(
        "containers",
        &LabelList::new(),
        inv.container_count.map(|n| n as f64),
    );
}

fn write_database(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackDatabaseInventory) {
    let Some(ref instances) = inv.instances else {
        return;
    };
    w.add(
        "total_instances",
        &LabelList::new(),
        Some(instances.len() as f64),
    );
    for inst in instances {
        let mut shared = LabelList::new();
        shared.push_opt("id", inst.id.as_deref());
        shared.push_opt("name", inst.name.as_deref());
        shared.push_opt("tenant_id", inst.project_id.as_deref());
        shared.push_opt("status", inst.status.as_deref());
        shared.push_opt("region", inst.region_name.as_deref());
        shared.push_opt("datastore_type", inst.datastore_type.as_deref());
        shared.push_opt("datastore_version", inst.datastore_version.as_deref());
        shared.push_opt("health_status", inst.health_status.as_deref());

        let mut lst = LabelList(shared.0.clone());
        lst.push_str(
            "fault_message",
            &to_bound(inst.fault_message.as_deref().unwrap_or("")),
        );
        lst.push_str(
            "task_description",
            &to_bound(inst.task_description.as_deref().unwrap_or("")),
        );
        w.add(
            "instance_status",
            &lst,
            Some(database_status_code(inst.status.as_deref())),
        );
        w.add("instance_volume_size_gb", &shared, inst.volume_size_gb);
        w.add(
            "instance_volume_used_gb",
            &shared,
            Some(inst.volume_used_gb.unwrap_or(0.0)),
        );
    }
}

fn write_rating(w: &mut SeriesWriter<'_, '_>, inv: &OpenStackRatingInventory) {
    for r in inv.rated.as_deref().unwrap_or(&[]) {
        let mut l = LabelList::new();
        l.push_str("project_id", &r.project_id);
        l.push_str("period", &r.period);
        w.add("rated", &l, Some(r.rate));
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
