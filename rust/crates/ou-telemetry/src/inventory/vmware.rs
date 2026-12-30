//! What a vCenter holds (`VMwareResource`): its datacenters, clusters, hosts, virtual
//! machines, datastores and resource pools, read from the vCenter receiver's metrics as
//! Node's ingest read them (`bufferVMwareSnapshotMetric`, `flushVMwareSnapshotBuffers` and
//! `VMwareResourceService`'s `bulkUpsert` and `bulkUpdateLatestMetrics`), and the swap rates
//! worked out between two reports (`VMwareSwapRateMetrics`). How many of them the vCenter holds
//! is counted from the rows ([`VMWARE_VCENTER_COUNTS`]). What vCenter itself reports as wrong on
//! one of them (an alarm, a configuration issue) is on its row as the latest report says it (#21623).
//!
//! The receiver sends one resource per vSphere object and names the object on the resource
//! (`vcenter.vm.id`, `vcenter.host.name`...), so a block's identity is read once.

use super::container_host::{parse_id, InventoryWriteError};
use super::counts::{self, VMWARE_VCENTER_COUNTS};
use super::heartbeat::{self, VMWARE_VCENTER};
use super::js::js_number_to_string;
use super::snapshot::{int4, int8, keep_first, numeric, Reading};
use super::snapshot_throttle::{
    compute_fingerprint, window_for_stale_threshold_ms, SnapshotThrottle,
};
use super::{clamp_text, long_text, short_text, SHORT_TEXT_MAX_LENGTH, UPSERT_BATCH_SIZE};
use crate::otlp_codec::{
    AnyValue, KeyValue, NumberDataPoint, NumberValue, OtlpMetric, OtlpMetricData,
};
use crate::pipelines::trim_js;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use sqlx::{PgPool, Postgres, QueryBuilder, Row};
use std::collections::BTreeMap;

/// `VMwareResourceKind`.
const DATACENTER: &str = "Datacenter";
const CLUSTER: &str = "Cluster";
const HOST: &str = "Host";
const VIRTUAL_MACHINE: &str = "VirtualMachine";
const DATASTORE: &str = "Datastore";
const RESOURCE_POOL: &str = "ResourcePool";

const MEBIBYTE: f64 = 1024.0 * 1024.0;

/// `VMWARE_SWAP_RATE_MAX_GAP_SECONDS`: two reports further apart than this say nothing of
/// how fast memory was swapped between them.
const SWAP_RATE_MAX_GAP_SECONDS: u32 = 15 * 60;

/// `VMWARE_HEALTH_READINGS_KEEP_SECONDS`: how long a row keeps its readings for the health
/// rules: the longest a rule waits (30 minutes) and one gap more.
const HEALTH_READINGS_KEEP_SECONDS: u32 = 30 * 60 + 15 * 60;

/// `VMWARE_HEALTH_READINGS_MAX`.
const HEALTH_READINGS_MAX: u32 = 64;

/// The most problems of one object a row keeps by name, the critical ones first; its counts are
/// of all of them.
const PROBLEMS_KEPT_MAX: usize = 50;

/// `anyValueToString`: a value as text, trimmed; none for an empty one, a list or a map.
fn value_text(value: &AnyValue) -> Option<String> {
    let text = match value {
        AnyValue::String(text) => trim_js(text).to_string(),
        AnyValue::Bool(flag) => flag.to_string(),
        AnyValue::Int(number) => number.to_string(),
        AnyValue::Double(number) => js_number_to_string(*number),
        _ => return None,
    };
    (!text.is_empty()).then_some(text)
}

/// The vSphere object a block of the receiver's metrics is of (`VMwareResourceIdentity`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VMwareIdentity {
    /// `VMwareResourceKind`.
    pub kind: &'static str,
    /// `<kind>/<...>`: a virtual machine by its instance UUID, any other by where it is.
    pub external_id: String,
    /// `name`.
    pub name: Option<String>,
    /// `datacenterName`.
    pub datacenter_name: Option<String>,
    /// `clusterName`.
    pub cluster_name: Option<String>,
    /// `hostName`.
    pub host_name: Option<String>,
    /// `resourcePoolName`.
    pub resource_pool_name: Option<String>,
    /// `resourcePoolPath`.
    pub resource_pool_path: Option<String>,
    /// `virtualAppName`.
    pub virtual_app_name: Option<String>,
    /// `vmInstanceUuid`.
    pub vm_instance_uuid: Option<String>,
    /// `isTemplate`.
    pub is_template: Option<bool>,
}

/// `boundVMwareExternalId`: an id no longer than its column; a longer one keeps its start
/// and ends in a digest of all of it, so two long ids stay two.
fn bound_external_id(id: String) -> String {
    if id.encode_utf16().count() <= SHORT_TEXT_MAX_LENGTH {
        return id;
    }
    let digest = hex::encode(Sha1::digest(id.as_bytes()));
    let digest = &digest[..16];
    let prefix = clamp_text(&id, SHORT_TEXT_MAX_LENGTH - 1 - digest.len());
    format!("{prefix}~{digest}")
}

/// `resolveVMwareResourceIdentity`: the object the resource names, the most particular
/// first: a virtual machine also names its host, its cluster and its datacenter.
pub fn resolve_identity(attributes: &[KeyValue]) -> Option<VMwareIdentity> {
    let read = |key: &str| -> Option<String> {
        let last_of = |key: &str| {
            attributes
                .iter()
                .rev()
                .filter(|attribute| attribute.key == key)
                .find_map(|attribute| value_text(&attribute.value))
        };
        last_of(key).or_else(|| last_of(&format!("resource.{key}")))
    };
    let join = |prefix: &str, parts: &[&Option<String>]| {
        let mut id = prefix.to_string();
        for part in parts.iter().filter_map(|part| part.as_deref()) {
            id.push('/');
            id.push_str(part);
        }
        bound_external_id(id)
    };
    let datacenter_name = read("vcenter.datacenter.name");
    let cluster_name = read("vcenter.cluster.name");
    let host_name = read("vcenter.host.name");
    let resource_pool_name = read("vcenter.resource_pool.name");
    let resource_pool_path = read("vcenter.resource_pool.inventory_path");
    let base = VMwareIdentity {
        kind: DATACENTER,
        external_id: String::new(),
        name: None,
        datacenter_name: datacenter_name.clone(),
        cluster_name: cluster_name.clone(),
        host_name: host_name.clone(),
        resource_pool_name: resource_pool_name.clone(),
        resource_pool_path: resource_pool_path
            .clone()
            .or_else(|| read("vcenter.virtual_app.inventory_path")),
        virtual_app_name: read("vcenter.virtual_app.name"),
        vm_instance_uuid: None,
        is_template: None,
    };
    for (id_key, name_key, is_template) in [
        ("vcenter.vm.id", "vcenter.vm.name", false),
        ("vcenter.vm_template.id", "vcenter.vm_template.name", true),
    ] {
        let (id, name) = (read(id_key), read(name_key));
        if id.is_some() || name.is_some() {
            return Some(VMwareIdentity {
                kind: VIRTUAL_MACHINE,
                external_id: if id.is_some() {
                    join("vm", &[&id])
                } else {
                    join("vm", &[&datacenter_name, &host_name, &name])
                },
                name,
                vm_instance_uuid: id,
                is_template: Some(is_template),
                ..base
            });
        }
    }
    if resource_pool_path.is_some() {
        return Some(VMwareIdentity {
            kind: RESOURCE_POOL,
            external_id: join("resourcepool", &[&resource_pool_path]),
            name: resource_pool_name,
            ..base
        });
    }
    if host_name.is_some() {
        return Some(VMwareIdentity {
            kind: HOST,
            external_id: join("host", &[&datacenter_name, &host_name]),
            name: host_name,
            ..base
        });
    }
    let datastore_name = read("vcenter.datastore.name");
    if datastore_name.is_some() {
        return Some(VMwareIdentity {
            kind: DATASTORE,
            external_id: join("datastore", &[&datacenter_name, &datastore_name]),
            name: datastore_name,
            ..base
        });
    }
    if cluster_name.is_some() {
        return Some(VMwareIdentity {
            kind: CLUSTER,
            external_id: join("cluster", &[&datacenter_name, &cluster_name]),
            name: cluster_name,
            ..base
        });
    }
    datacenter_name.is_some().then(|| VMwareIdentity {
        external_id: join("datacenter", &[&datacenter_name]),
        name: datacenter_name.clone(),
        ..base
    })
}

/// The kind a metric is of, by its name (`metricKindOf`).
fn metric_kind(metric: &str) -> Option<&'static str> {
    [
        ("vcenter.host.", HOST),
        ("vcenter.vm.", VIRTUAL_MACHINE),
        ("vcenter.datastore.", DATASTORE),
        ("vcenter.cluster.", CLUSTER),
        ("vcenter.datacenter.", DATACENTER),
        ("vcenter.resource_pool.", RESOURCE_POOL),
    ]
    .into_iter()
    .find_map(|(prefix, kind)| metric.starts_with(prefix).then_some(kind))
}

/// One thing vCenter reports as wrong on an object, by its name: an alarm triggered on it or a
/// configuration issue. Only a probe tells them (`vcenter.host.problem` and its like, one point
/// a problem); the pages read what is kept of it (`Types/VMware/VMwareProblems`).
#[derive(Debug, Clone, PartialEq)]
struct Problem {
    is_critical: bool,
    kept: Value,
}

impl Problem {
    fn read(reading: &Reading<'_>, label: &dyn Fn(&str) -> Option<String>) -> Option<Self> {
        let one_of = |key: &str, known: [&str; 2]| {
            label(key).filter(|value| known.contains(&value.as_str()))
        };
        let severity = one_of("vcenter.problem.severity", ["critical", "warning"])?;
        let kind = one_of("vcenter.problem.type", ["alarm", "configuration-issue"])?;
        let name = label("vcenter.problem.name")?;
        if !reading.is_on() {
            return None;
        }
        let started_at = label("vcenter.problem.started_at")
            .and_then(|time| DateTime::parse_from_rfc3339(&time).ok())
            .map(|time| {
                time.with_timezone(&Utc)
                    .to_rfc3339_opts(SecondsFormat::Millis, true)
            });
        Some(Self {
            is_critical: severity == "critical",
            kept: json!({
                "type": kind,
                "severity": severity,
                "name": long_text(&name),
                "startedAt": started_at,
                "isAcknowledged": label("vcenter.problem.acknowledged").as_deref() == Some("true"),
                "systemName": label("vcenter.problem.system_name").as_deref().map(short_text),
            }),
        })
    }
}

/// What a batch's readings say of one object: its identity, its latest readings by the
/// column that holds them, the counts the receiver splits by state, which are summed, and
/// what vCenter reports as wrong on it.
#[derive(Debug, Clone, PartialEq)]
pub struct VMwareEntry {
    /// The object.
    pub identity: VMwareIdentity,
    saw_cpu_metric: bool,
    saw_non_cpu_metric: bool,
    readings: BTreeMap<&'static str, f64>,
    counts: BTreeMap<&'static str, (f64, DateTime<Utc>)>,
    problems: Option<(Vec<Problem>, DateTime<Utc>)>,
    /// The latest of its readings.
    pub observed_at: DateTime<Utc>,
}

/// The receiver's readings no column holds as they come: the free part of a disk.
const DISK_AVAILABLE: &str = "diskAvailableBytes";
const SWAP_OUT_RATE: &str = "swapOutRate";
const SWAP_IN_RATE: &str = "swapInRate";

const CRITICAL_PROBLEM_COUNT: &str = "criticalProblemCount";
const WARNING_PROBLEM_COUNT: &str = "warningProblemCount";
const PROBLEMS: &str = "problems";

impl VMwareEntry {
    /// `bufferVMwareSnapshotMetric`'s patch: what one reading says of its object; none for
    /// a metric of another kind, or one the inventory does not read.
    fn read(identity: &VMwareIdentity, reading: &Reading<'_>) -> Option<Self> {
        if metric_kind(reading.metric) != Some(identity.kind) {
            return None;
        }
        let mut entry = Self {
            identity: identity.clone(),
            saw_cpu_metric: false,
            saw_non_cpu_metric: false,
            readings: BTreeMap::new(),
            counts: BTreeMap::new(),
            problems: None,
            observed_at: reading.observed_at,
        };
        let value = reading.value;
        let mebibytes = (value * MEBIBYTE).trunc().max(0.0);
        let label = |key: &str| {
            reading
                .labels
                .iter()
                .filter(|label| label.key == key)
                .find_map(|label| value_text(&label.value))
        };
        let mut say = |column: &'static str, value: f64| {
            entry.readings.insert(column, value);
        };
        match reading.metric {
            "vcenter.host.cpu.utilization" | "vcenter.vm.cpu.utilization" => {
                say("latestCpuPercent", value);
            }
            "vcenter.host.cpu.usage"
            | "vcenter.vm.cpu.usage"
            | "vcenter.resource_pool.cpu.usage" => {
                say("latestCpuMhz", reading.whole());
            }
            "vcenter.host.cpu.capacity"
            | "vcenter.cluster.cpu.limit"
            | "vcenter.datacenter.cpu.limit" => say("cpuCapacityMhz", reading.whole()),
            "vcenter.cluster.cpu.effective" => say("cpuEffectiveMhz", reading.whole()),
            "vcenter.vm.cpu.readiness" => say("cpuReadinessPercent", value),
            "vcenter.host.memory.usage" | "vcenter.vm.memory.usage" => {
                say("latestMemoryBytes", mebibytes);
            }
            "vcenter.host.memory.capacity" => say("maxMemoryBytes", mebibytes),
            "vcenter.cluster.memory.limit" | "vcenter.datacenter.memory.limit" => {
                say("maxMemoryBytes", reading.whole());
            }
            "vcenter.cluster.memory.effective" => say("memoryEffectiveBytes", reading.whole()),
            "vcenter.host.memory.utilization" | "vcenter.vm.memory.utilization" => {
                say("latestMemoryPercent", value);
            }
            "vcenter.vm.memory.ballooned" | "vcenter.resource_pool.memory.ballooned" => {
                say("memoryBalloonedBytes", mebibytes);
            }
            "vcenter.vm.memory.swapped" | "vcenter.resource_pool.memory.swapped" => {
                say("memorySwappedBytes", mebibytes);
            }
            // A negative rate says nothing, but the object was read.
            "vcenter.host.memory.swap_out.rate" | "vcenter.vm.memory.swap_out.rate" => {
                if value >= 0.0 {
                    say(SWAP_OUT_RATE, value);
                }
            }
            "vcenter.host.memory.swap_in.rate" | "vcenter.vm.memory.swap_in.rate" => {
                if value >= 0.0 {
                    say(SWAP_IN_RATE, value);
                }
            }
            "vcenter.vm.disk.usage"
            | "vcenter.datastore.disk.usage"
            | "vcenter.datacenter.disk.space" => match label("disk_state").as_deref() {
                Some("used") => say("latestDiskBytes", reading.whole()),
                Some("available") => say(DISK_AVAILABLE, reading.whole()),
                _ => return None,
            },
            "vcenter.vm.disk.utilization" | "vcenter.datastore.disk.utilization" => {
                say("latestDiskPercent", value);
            }
            // A pool's memory is sent by what it is for; the guests' is what its VMs use.
            "vcenter.resource_pool.memory.usage" => {
                if label("type").is_some_and(|kind| kind != "guest") {
                    return None;
                }
                say("latestMemoryBytes", mebibytes);
            }
            "vcenter.host.problem"
            | "vcenter.vm.problem"
            | "vcenter.cluster.problem"
            | "vcenter.datastore.problem" => {
                let problem = Problem::read(reading, &label)?;
                entry.problems = Some((vec![problem], reading.observed_at));
                return Some(entry);
            }
            _ => return entry.read_count(reading, &label).then_some(entry),
        }
        if identity.kind == VIRTUAL_MACHINE {
            entry.saw_cpu_metric = reading.metric.starts_with("vcenter.vm.cpu.");
            entry.saw_non_cpu_metric = !entry.saw_cpu_metric;
        }
        Some(entry)
    }

    /// The counts of a cluster or a datacenter, and of the alarms triggered on a host or a
    /// datastore, sent as one series a state: every series adds to the whole, and the ones in
    /// a state to that state's count.
    fn read_count(
        &mut self,
        reading: &Reading<'_>,
        label: &dyn Fn(&str) -> Option<String>,
    ) -> bool {
        let mut count = |column: &'static str, counts: bool| {
            let value = if counts { reading.whole() } else { 0.0 };
            self.counts.insert(column, (value, reading.observed_at));
        };
        let power_is = |state: &str| label("power_state").as_deref() == Some(state);
        let status_is = |status: &str| label("status").as_deref() == Some(status);
        match reading.metric {
            "vcenter.cluster.host.count" => {
                count("hostCount", true);
                count(
                    "effectiveHostCount",
                    label("effective").as_deref() == Some("true"),
                );
            }
            "vcenter.cluster.vm.count" => {
                count("vmCount", true);
                count("poweredOnVmCount", power_is("on"));
            }
            "vcenter.cluster.vm_template.count" => count("vmTemplateCount", true),
            "vcenter.datacenter.host.count" => {
                count("hostCount", true);
                count("poweredOnHostCount", power_is("on"));
                count("notRespondingHostCount", power_is("unknown"));
                count("standbyHostCount", power_is("standby"));
                count("criticalHostCount", status_is("red"));
                count("warningHostCount", status_is("yellow"));
            }
            "vcenter.datacenter.vm.count" => {
                count("vmCount", true);
                count("poweredOnVmCount", power_is("on"));
                count("criticalVmCount", status_is("red"));
            }
            "vcenter.datacenter.cluster.count" => {
                count("clusterCount", true);
                count("criticalClusterCount", status_is("red"));
            }
            "vcenter.datacenter.datastore.count" => count("datastoreCount", true),
            "vcenter.host.alarm.count" | "vcenter.datastore.alarm.count" => {
                let state = label("vcenter.alarm.state");
                count(CRITICAL_PROBLEM_COUNT, state.as_deref() == Some("red"));
                count(WARNING_PROBLEM_COUNT, state.as_deref() == Some("yellow"));
            }
            _ => return false,
        }
        true
    }

    /// `foldVMwareResourceSnapshot`.
    fn fold(&mut self, patch: Self) {
        let newer = patch.observed_at >= self.observed_at;
        {
            let (existing, patch) = (&mut self.identity, &patch.identity);
            keep_first!(
                existing,
                patch,
                name,
                datacenter_name,
                cluster_name,
                host_name,
                resource_pool_name,
                resource_pool_path,
                virtual_app_name,
                vm_instance_uuid,
                is_template,
            );
        }
        self.saw_cpu_metric |= patch.saw_cpu_metric;
        self.saw_non_cpu_metric |= patch.saw_non_cpu_metric;
        if newer {
            self.readings.extend(patch.readings);
        }
        for (column, (value, observed_at)) in patch.counts {
            self.counts
                .entry(column)
                .and_modify(|(sum, summed_at)| {
                    if observed_at > *summed_at {
                        (*sum, *summed_at) = (value, observed_at);
                    } else if observed_at == *summed_at {
                        *sum += value;
                    }
                })
                .or_insert((value, observed_at));
        }
        if let Some((more, observed_at)) = patch.problems {
            match &mut self.problems {
                Some((problems, seen_at)) if observed_at == *seen_at => problems.extend(more),
                Some((_, seen_at)) if observed_at < *seen_at => {}
                known => *known = Some((more, observed_at)),
            }
        }
        self.observed_at = self.observed_at.max(patch.observed_at);
    }

    fn reading(&self, column: &str) -> Option<f64> {
        self.readings.get(column).copied()
    }

    /// `computeVMwareIsPoweredOn`: vSphere reads a machine's CPU only while it runs.
    fn is_powered_on(&self) -> Option<bool> {
        if self.identity.kind != VIRTUAL_MACHINE || self.identity.is_template == Some(true) {
            return None;
        }
        if self.saw_cpu_metric {
            Some(true)
        } else {
            self.saw_non_cpu_metric.then_some(false)
        }
    }

    /// Whether the report says what vCenter finds wrong on the object, "nothing" too.
    fn says_problems(&self) -> bool {
        self.problems.is_some() || self.counts.contains_key(CRITICAL_PROBLEM_COUNT)
    }

    /// How many problems of a severity it has: the ones told by name, or as many as are counted
    /// where the names are not told.
    fn problem_count(&self, column: &str) -> Option<f64> {
        let is_critical = column == CRITICAL_PROBLEM_COUNT;
        let named = self.problems.as_ref().map(|(problems, _)| {
            problems
                .iter()
                .filter(|problem| problem.is_critical == is_critical)
                .count() as f64
        });
        let counted = self.counts.get(column).map(|(count, _)| *count);
        match (named, counted) {
            (Some(named), Some(counted)) => Some(named.max(counted)),
            (named, counted) => named.or(counted),
        }
    }

    /// The problems told by name, as the row keeps them: the critical ones first.
    fn named_problems(&self) -> Option<Value> {
        let (problems, _) = self.problems.as_ref()?;
        let critical = problems.iter().filter(|problem| problem.is_critical);
        let warnings = problems.iter().filter(|problem| !problem.is_critical);
        Some(Value::Array(
            critical
                .chain(warnings)
                .take(PROBLEMS_KEPT_MAX)
                .map(|problem| problem.kept.clone())
                .collect(),
        ))
    }

    fn max_disk_bytes(&self) -> Option<f64> {
        Some(self.reading("latestDiskBytes")? + self.reading(DISK_AVAILABLE)?)
    }

    /// `deriveVMwareResourceLatestMetric`'s disk share: as sent, else, for a datacenter,
    /// worked out.
    fn disk_percent(&self) -> Option<f64> {
        self.reading("latestDiskPercent").or_else(|| {
            let max = self.max_disk_bytes().filter(|max| *max > 0.0)?;
            (self.identity.kind == DATACENTER)
                .then(|| self.reading("latestDiskBytes"))
                .flatten()
                .map(|used| (used / max) * 100.0)
        })
    }

    /// The memory a host or a machine has: as sent, else worked out from its share in use.
    fn max_memory_bytes(&self) -> Option<f64> {
        self.reading("maxMemoryBytes").or_else(|| {
            if !matches!(self.identity.kind, HOST | VIRTUAL_MACHINE) {
                return None;
            }
            let percent = self
                .reading("latestMemoryPercent")
                .filter(|percent| *percent > 0.0)?;
            Some((self.reading("latestMemoryBytes")? * 100.0 / percent).trunc())
        })
    }

    /// What a column is written with.
    fn column(&self, column: &str) -> Option<f64> {
        match column {
            "maxMemoryBytes" => self.max_memory_bytes(),
            "maxDiskBytes" => self.max_disk_bytes(),
            "latestDiskPercent" => self.disk_percent(),
            _ => self
                .reading(column)
                .or_else(|| self.counts.get(column).map(|(count, _)| *count)),
        }
    }
}

/// What a request says of one vCenter, by `<kind>|<externalId>`.
#[derive(Debug, Clone, Default)]
pub struct VMwareSnapshot {
    entries: BTreeMap<String, VMwareEntry>,
}

impl VMwareSnapshot {
    /// One reading of the object `identity` names.
    pub fn observe(&mut self, identity: &VMwareIdentity, reading: &Reading<'_>) {
        let Some(entry) = VMwareEntry::read(identity, reading) else {
            return;
        };
        let key = format!("{}|{}", identity.kind, identity.external_id);
        match self.entries.get_mut(&key) {
            Some(existing) => existing.fold(entry),
            None => {
                self.entries.insert(key, entry);
            }
        }
    }

    /// Whether it holds nothing.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// How fast an object's memory is swapped, as its row holds it after a report
/// (`VMwareResourceSwapRateReading`).
#[derive(Debug, Clone, PartialEq)]
pub struct SwapRate {
    /// The vCenter's row id.
    pub vcenter_id: String,
    /// `VirtualMachine` or `ResourcePool`.
    pub kind: String,
    /// The object's id.
    pub external_id: String,
    /// Bytes a second written to swap.
    pub out: Option<f64>,
    /// Bytes a second read back.
    pub back_in: Option<f64>,
    /// `vSphere` as measured, `Derived` worked out between two reports.
    pub source: String,
    /// When the report was taken.
    pub observed_at: DateTime<Utc>,
}

/// `VMwareSwapRateMetric`, with each metric's description.
const SWAP_RATE_METRICS: [(&str, bool, &str, &str); 4] = [
    (
        VIRTUAL_MACHINE,
        true,
        "oneuptime.vmware.vm.memory.swap_out.rate",
        "How fast the ESXi host swaps the VM's memory out to disk, in bytes per second: vSphere's mem.swapoutRate where a probe collects the vCenter, else worked out from the growth of its swapped memory between two reports.",
    ),
    (
        VIRTUAL_MACHINE,
        false,
        "oneuptime.vmware.vm.memory.swap_in.rate",
        "How fast the VM reads its swapped memory back from the host's swap file, in bytes per second: vSphere's mem.swapinRate where a probe collects the vCenter, else worked out from the shrinking of its swapped memory between two reports.",
    ),
    (
        RESOURCE_POOL,
        true,
        "oneuptime.vmware.resource_pool.memory.swap_out.rate",
        "How fast the ESXi hosts swap the memory of the resource pool's VMs out to disk, in bytes per second, worked out from the growth of the pool's swapped memory between two reports.",
    ),
    (
        RESOURCE_POOL,
        false,
        "oneuptime.vmware.resource_pool.memory.swap_in.rate",
        "How fast the resource pool's VMs read swapped memory back, in bytes per second, worked out from the shrinking of the pool's swapped memory between two reports.",
    ),
];

/// `VMWARE_SWAP_RATE_METRIC_UNIT`.
const SWAP_RATE_UNIT: &str = "By/s";

impl SwapRate {
    /// `VMwareSwapRateMetrics.getPoints`: the metrics stored beside the vCenter's own, for
    /// monitors and charts.
    pub fn metrics(&self) -> Vec<OtlpMetric> {
        let source = if self.source == "vSphere" {
            "vsphere"
        } else {
            "derived"
        };
        SWAP_RATE_METRICS
            .iter()
            .filter(|(kind, _, _, _)| *kind == self.kind)
            .filter_map(|(_, is_out, name, description)| {
                let rate = if *is_out { self.out } else { self.back_in }
                    .filter(|rate| rate.is_finite() && *rate >= 0.0)?;
                Some(OtlpMetric {
                    name: (*name).to_string(),
                    description: (*description).to_string(),
                    unit: SWAP_RATE_UNIT.to_string(),
                    data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                        attributes: vec![KeyValue {
                            key: "source".to_string(),
                            value: AnyValue::String(source.to_string()),
                        }],
                        time_unix_nano: u64::try_from(self.observed_at.timestamp_millis())
                            .unwrap_or_default()
                            .saturating_mul(1_000_000),
                        value: Some(NumberValue::Double(rate)),
                        ..NumberDataPoint::default()
                    }]),
                })
            })
            .collect()
    }
}

/// Whether an object's swap rates are stored as metrics (`rememberRowContext`).
pub fn has_swap_rate_metrics(identity: &VMwareIdentity) -> bool {
    identity.is_template != Some(true) && matches!(identity.kind, VIRTUAL_MACHINE | RESOURCE_POOL)
}

/// `VMwareResourceService.getStaleThresholdMinutes` (`VMWARE_INVENTORY_STALE_MINUTES`).
fn stale_threshold_minutes() -> f64 {
    super::settings::current().vmware_stale_minutes
}

/// What a request says of the vCenters, by vCenter row id.
#[derive(Debug, Default)]
pub struct VMwareInventory {
    /// By vCenter.
    pub vcenters: BTreeMap<String, VMwareSnapshot>,
}

impl VMwareInventory {
    /// Whether it holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.vcenters.values().all(VMwareSnapshot::is_empty)
    }

    /// `flushVMwareSnapshotBuffers`: the rows, and the swap rates they hold now. A row's
    /// identity is written when it changed, or often enough that the clean-up never takes
    /// it; its readings every minute. Never fails: a failure is logged.
    pub async fn flush(self, pool: &PgPool, project_id: &str) -> Vec<SwapRate> {
        let throttle = SnapshotThrottle::global();
        let mut swap_rates = Vec::new();
        for (vcenter_id, snapshot) in self.vcenters {
            if snapshot.is_empty() {
                continue;
            }
            let entity_key = |entry: &VMwareEntry| {
                format!(
                    "{vcenter_id}:{}:{}",
                    entry.identity.kind, entry.identity.external_id
                )
            };
            let fingerprint = |entry: &VMwareEntry| {
                let identity = &entry.identity;
                compute_fingerprint(&[
                    identity.name.as_deref().into(),
                    identity.datacenter_name.as_deref().into(),
                    identity.cluster_name.as_deref().into(),
                    identity.host_name.as_deref().into(),
                    identity.resource_pool_name.as_deref().into(),
                    identity.resource_pool_path.as_deref().into(),
                    identity.virtual_app_name.as_deref().into(),
                    identity.vm_instance_uuid.as_deref().into(),
                    identity.is_template.into(),
                    entry.is_powered_on().into(),
                ])
            };
            let selection = throttle
                .filter_due(
                    "vmware-resource",
                    snapshot.entries.into_values().collect(),
                    entity_key,
                    fingerprint,
                )
                .await;
            if !selection.due.is_empty() {
                let inventory = throttle
                    .filter_due_within(
                        "vmware-resource-inventory",
                        window_for_stale_threshold_ms(stale_threshold_minutes()),
                        selection.due.clone(),
                        entity_key,
                        fingerprint,
                    )
                    .await;
                let written = async {
                    upsert_resources(pool, project_id, &vcenter_id, &inventory.due).await?;
                    update_latest_metrics(pool, project_id, &vcenter_id, &selection.due).await
                }
                .await;
                match written {
                    Ok(rates) => {
                        swap_rates.extend(rates);
                        inventory.commit();
                        selection.commit();
                        counts::count_again(pool, &VMWARE_VCENTER_COUNTS, &vcenter_id).await;
                    }
                    Err(err) => {
                        inventory.release().await;
                        selection.release().await;
                        tracing::warn!(
                            "VMware snapshot writeback (inventory) failed for vCenter {vcenter_id}: {err}"
                        );
                    }
                }
            }
            heartbeat::write_liveness(pool, &VMWARE_VCENTER, &vcenter_id).await;
        }
        swap_rates
    }
}

/// `VMwareResourceService.bulkUpsert`.
async fn upsert_resources(
    pool: &PgPool,
    project_id: &str,
    vcenter_id: &str,
    entries: &[VMwareEntry],
) -> Result<(), InventoryWriteError> {
    let project = parse_id(project_id)?;
    let vcenter = parse_id(vcenter_id)?;
    let kept: String = [
        "name",
        "datacenterName",
        "clusterName",
        "hostName",
        "resourcePoolName",
        "resourcePoolPath",
        "virtualAppName",
        "vmInstanceUuid",
        "isTemplate",
        "isPoweredOn",
    ]
    .iter()
    .map(|column| {
        format!(r#""{column}" = COALESCE(EXCLUDED."{column}", "VMwareResource"."{column}"), "#)
    })
    .collect();
    for chunk in entries.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"INSERT INTO "VMwareResource" (
              "projectId", "vmwareVCenterId", "kind", "externalId",
              "name", "datacenterName", "clusterName", "hostName",
              "resourcePoolName", "resourcePoolPath", "virtualAppName", "vmInstanceUuid",
              "isTemplate", "isPoweredOn", "lastSeenAt", "version", "createdByActorType") "#,
        );
        query.push_values(chunk, |mut row, entry| {
            let identity = &entry.identity;
            let short = |value: &Option<String>| value.as_deref().map(short_text);
            row.push_bind(project)
                .push_bind(vcenter)
                .push_bind(identity.kind)
                .push_bind(&identity.external_id)
                .push_bind(short(&identity.name))
                .push_bind(short(&identity.datacenter_name))
                .push_bind(short(&identity.cluster_name))
                .push_bind(short(&identity.host_name))
                .push_bind(short(&identity.resource_pool_name))
                .push_bind(identity.resource_pool_path.as_deref().map(long_text))
                .push_bind(short(&identity.virtual_app_name))
                .push_bind(short(&identity.vm_instance_uuid))
                .push_bind(identity.is_template)
                .push_bind(entry.is_powered_on())
                .push_bind(entry.observed_at)
                .push_bind(0_i32)
                .push("'System'");
        });
        query.push(format!(
            r#" ON CONFLICT ("projectId", "vmwareVCenterId", "kind", "externalId") DO UPDATE SET
              {kept}"lastSeenAt" = EXCLUDED."lastSeenAt", "updatedAt" = now()
            WHERE EXCLUDED."lastSeenAt" >= "VMwareResource"."lastSeenAt""#
        ));
        query.build().execute(pool).await?;
    }
    Ok(())
}

/// How a reading is bound to its column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ColumnType {
    Numeric,
    Integer,
    Bigint,
}

/// The reading columns a report writes, each kept when the report does not say it.
const READING_COLUMNS: [(&str, ColumnType); 28] = [
    ("latestCpuPercent", ColumnType::Numeric),
    ("latestCpuMhz", ColumnType::Integer),
    ("cpuCapacityMhz", ColumnType::Integer),
    ("cpuEffectiveMhz", ColumnType::Integer),
    ("latestMemoryBytes", ColumnType::Bigint),
    ("maxMemoryBytes", ColumnType::Bigint),
    ("memoryEffectiveBytes", ColumnType::Bigint),
    ("latestMemoryPercent", ColumnType::Numeric),
    ("latestDiskBytes", ColumnType::Bigint),
    ("maxDiskBytes", ColumnType::Bigint),
    ("latestDiskPercent", ColumnType::Numeric),
    ("cpuReadinessPercent", ColumnType::Numeric),
    ("memoryBalloonedBytes", ColumnType::Bigint),
    ("memorySwappedBytes", ColumnType::Bigint),
    ("hostCount", ColumnType::Integer),
    ("effectiveHostCount", ColumnType::Integer),
    ("poweredOnHostCount", ColumnType::Integer),
    ("vmCount", ColumnType::Integer),
    ("poweredOnVmCount", ColumnType::Integer),
    ("vmTemplateCount", ColumnType::Integer),
    ("datastoreCount", ColumnType::Integer),
    ("clusterCount", ColumnType::Integer),
    ("notRespondingHostCount", ColumnType::Integer),
    ("standbyHostCount", ColumnType::Integer),
    ("criticalHostCount", ColumnType::Integer),
    ("warningHostCount", ColumnType::Integer),
    ("criticalVmCount", ColumnType::Integer),
    ("criticalClusterCount", ColumnType::Integer),
];

/// What a column of the object's problems is written with: what the report says; as it was when
/// this is the same report again, a part of it at a time; empty when a newer report says nothing
/// of them. A problem that is gone would stay for good, were it kept as the readings are.
fn problem_sql(column: &str) -> String {
    format!(
        r#"CASE
          WHEN v."saysProblems" THEN v."{column}"
          WHEN v."observedAt" = p."metricsUpdatedAt" THEN p."{column}"
        END"#
    )
}

/// `swapRateSql`: the rate as the report measured it; else what `moved` between the two
/// last reports; as it was when the report says nothing of swap, or is the same report
/// again; nothing when there is no report close enough to compare with.
fn swap_rate_sql(column: &str, measured: &str, moved: &str) -> String {
    format!(
        r#"CASE
          WHEN v."{SWAP_OUT_RATE}" IS NOT NULL OR v."{SWAP_IN_RATE}" IS NOT NULL THEN v."{measured}"
          WHEN v."memorySwappedBytes" IS NULL THEN p."{column}"
          WHEN v."observedAt" = p."metricsUpdatedAt" THEN p."{column}"
          WHEN {} THEN NULL
          ELSE ({moved})::numeric / EXTRACT(EPOCH FROM (v."observedAt" - p."metricsUpdatedAt"))::numeric
        END"#,
        nothing_to_compare_sql()
    )
}

fn nothing_to_compare_sql() -> String {
    format!(
        r#"(p."memorySwappedBytes" IS NULL OR p."metricsUpdatedAt" IS NULL
            OR v."observedAt" - p."metricsUpdatedAt" > make_interval(secs => {SWAP_RATE_MAX_GAP_SECONDS}))"#
    )
}

/// `swapRateSourceSql`.
fn swap_rate_source_sql() -> String {
    format!(
        r#"CASE
          WHEN v."{SWAP_OUT_RATE}" IS NOT NULL OR v."{SWAP_IN_RATE}" IS NOT NULL THEN 'vSphere'
          WHEN v."memorySwappedBytes" IS NULL THEN p."memorySwapRateSource"
          WHEN v."observedAt" = p."metricsUpdatedAt" THEN p."memorySwapRateSource"
          WHEN {} THEN NULL
          ELSE 'Derived'
        END"#,
        nothing_to_compare_sql()
    )
}

/// `healthReadingsSql`: the row's readings of the last 45 minutes with this report's, the
/// oldest first, which the health rules read to tell how long a threshold is passed.
fn health_readings_sql(swap_out: &str, swap_in: &str) -> String {
    let seconds = r#"EXTRACT(EPOCH FROM v."observedAt")::bigint"#;
    let says_swap = format!(
        r#"(v."memorySwappedBytes" IS NOT NULL OR v."{SWAP_OUT_RATE}" IS NOT NULL OR v."{SWAP_IN_RATE}" IS NOT NULL)"#
    );
    format!(
        r#"CASE WHEN p."kind" IN ('Host', 'VirtualMachine', 'Datastore', 'ResourcePool') THEN (
          SELECT COALESCE(jsonb_agg(kept."reading" ORDER BY kept."t"), '[]'::jsonb)
          FROM (
            SELECT entry."reading", entry."t"
            FROM (
              SELECT earlier."reading", (earlier."reading"->>'t')::bigint AS "t"
              FROM jsonb_array_elements(
                CASE WHEN jsonb_typeof(p."healthReadings") = 'array' THEN p."healthReadings" ELSE '[]'::jsonb END
              ) AS earlier("reading")
              WHERE jsonb_typeof(earlier."reading") = 'object'
                AND (earlier."reading"->>'t') ~ '^[0-9]{{1,12}}$'
                AND (earlier."reading"->>'t')::bigint < {seconds}
                AND (earlier."reading"->>'t')::bigint >= {seconds} - {HEALTH_READINGS_KEEP_SECONDS}
              UNION ALL
              SELECT jsonb_strip_nulls(jsonb_build_object(
                't', {seconds},
                'cpu', CASE WHEN p."kind" = 'Host' THEN v."latestCpuPercent" END,
                'mem', CASE WHEN p."kind" = 'Host' THEN v."latestMemoryPercent" END,
                'disk', CASE WHEN p."kind" = 'Datastore' THEN COALESCE(
                  v."latestDiskPercent",
                  CASE WHEN v."maxDiskBytes" > 0 THEN v."latestDiskBytes"::numeric * 100 / v."maxDiskBytes" END
                ) END,
                'so', CASE WHEN p."kind" IN ('VirtualMachine', 'ResourcePool') AND {says_swap} THEN ({swap_out}) END,
                'si', CASE WHEN p."kind" = 'VirtualMachine' AND {says_swap} THEN ({swap_in}) END,
                'sw', CASE WHEN p."kind" = 'VirtualMachine' THEN v."memorySwappedBytes" END,
                'bl', CASE WHEN p."kind" = 'VirtualMachine' THEN v."memoryBalloonedBytes" END,
                'rd', CASE WHEN p."kind" = 'VirtualMachine' THEN v."cpuReadinessPercent" END
              )), {seconds}
            ) AS entry
            ORDER BY entry."t" DESC
            LIMIT {HEALTH_READINGS_MAX}
          ) AS kept
        ) ELSE p."healthReadings" END"#
    )
}

/// `VMwareResourceService.bulkUpdateLatestMetrics`: each row's latest readings, its swap
/// rates, its readings for the health rules and what vCenter reports as wrong on it; what the
/// rows' swap rates are now.
async fn update_latest_metrics(
    pool: &PgPool,
    project_id: &str,
    vcenter_id: &str,
    entries: &[VMwareEntry],
) -> Result<Vec<SwapRate>, InventoryWriteError> {
    let project = parse_id(project_id)?;
    let vcenter = parse_id(vcenter_id)?;
    let swap_out = swap_rate_sql(
        "memorySwapOutBytesPerSecond",
        SWAP_OUT_RATE,
        r#"GREATEST(v."memorySwappedBytes" - p."memorySwappedBytes", 0)"#,
    );
    let swap_in = swap_rate_sql(
        "memorySwapInBytesPerSecond",
        SWAP_IN_RATE,
        r#"GREATEST(p."memorySwappedBytes" - v."memorySwappedBytes", 0)"#,
    );
    let set: String = READING_COLUMNS
        .iter()
        .map(|(column, _)| format!(r#""{column}" = COALESCE(v."{column}", p."{column}"), "#))
        .collect();
    let problems: String = [CRITICAL_PROBLEM_COUNT, WARNING_PROBLEM_COUNT, PROBLEMS]
        .iter()
        .map(|column| format!(r#""{column}" = {}, "#, problem_sql(column)))
        .collect();
    let aliases: String = READING_COLUMNS
        .iter()
        .map(|(column, _)| format!(r#", "{column}""#))
        .collect();
    let mut swap_rates = Vec::new();
    for chunk in entries.chunks(UPSERT_BATCH_SIZE) {
        let mut query = QueryBuilder::<Postgres>::new(format!(
            r#"UPDATE "VMwareResource" AS p SET
              {set}
              "memorySwapOutBytesPerSecond" = {swap_out},
              "memorySwapInBytesPerSecond" = {swap_in},
              "memorySwapRateSource" = {source},
              "healthReadings" = {health},
              {problems}
              "metricsUpdatedAt" = v."observedAt",
              "updatedAt" = now()
            FROM ("#,
            source = swap_rate_source_sql(),
            health = health_readings_sql(&swap_out, &swap_in),
        ));
        query.push_values(chunk, |mut row, entry| {
            row.push_bind(entry.identity.kind)
                .push_bind(&entry.identity.external_id)
                .push_bind(entry.observed_at)
                .push_bind(numeric(entry.reading(SWAP_OUT_RATE)))
                .push_unseparated("::numeric")
                .push_bind(numeric(entry.reading(SWAP_IN_RATE)))
                .push_unseparated("::numeric");
            for (column, column_type) in READING_COLUMNS {
                let value = entry.column(column);
                match column_type {
                    ColumnType::Numeric => {
                        row.push_bind(numeric(value)).push_unseparated("::numeric")
                    }
                    ColumnType::Integer => row.push_bind(int4(value)),
                    ColumnType::Bigint => row.push_bind(int8(value)),
                };
            }
            row.push_bind(entry.says_problems())
                .push_bind(int4(entry.problem_count(CRITICAL_PROBLEM_COUNT)))
                .push_bind(int4(entry.problem_count(WARNING_PROBLEM_COUNT)))
                .push_bind(entry.named_problems());
        });
        query
            .push(format!(
                r#") AS v("kind", "externalId", "observedAt", "{SWAP_OUT_RATE}", "{SWAP_IN_RATE}"{aliases},
                  "saysProblems", "{CRITICAL_PROBLEM_COUNT}", "{WARNING_PROBLEM_COUNT}", "{PROBLEMS}")
                WHERE p."projectId" = "#
            ))
            .push_bind(project)
            .push(r#" AND p."vmwareVCenterId" = "#)
            .push_bind(vcenter)
            .push(
                r#" AND p."kind" = v."kind" AND p."externalId" = v."externalId"
                AND (p."metricsUpdatedAt" IS NULL OR v."observedAt" >= p."metricsUpdatedAt")
              RETURNING p."kind", p."externalId",
                p."memorySwapOutBytesPerSecond"::float8 AS "out",
                p."memorySwapInBytesPerSecond"::float8 AS "in",
                p."memorySwapRateSource" AS "source""#,
            );
        let written = query.build().fetch_all(pool).await?;
        swap_rates.extend(read_swap_rates(vcenter_id, chunk, &written)?);
    }
    Ok(swap_rates)
}

/// `readSwapRateReadings`: the rates of the machines and pools whose report said something
/// of swap.
fn read_swap_rates(
    vcenter_id: &str,
    reported: &[VMwareEntry],
    written: &[sqlx::postgres::PgRow],
) -> Result<Vec<SwapRate>, sqlx::Error> {
    let mut rates = Vec::new();
    for row in written {
        let kind: String = row.try_get("kind")?;
        let external_id: String = row.try_get("externalId")?;
        let Some(entry) = reported
            .iter()
            .find(|entry| entry.identity.kind == kind && entry.identity.external_id == external_id)
        else {
            continue;
        };
        let says_swap = ["memorySwappedBytes", SWAP_OUT_RATE, SWAP_IN_RATE]
            .iter()
            .any(|reading| entry.reading(reading).is_some());
        let (out, back_in): (Option<f64>, Option<f64>) = (row.try_get("out")?, row.try_get("in")?);
        let source: Option<String> = row.try_get("source")?;
        if let Some(source) = source.filter(|_| {
            says_swap
                && matches!(entry.identity.kind, VIRTUAL_MACHINE | RESOURCE_POOL)
                && (out.is_some() || back_in.is_some())
        }) {
            rates.push(SwapRate {
                vcenter_id: vcenter_id.to_string(),
                kind,
                external_id,
                out,
                back_in,
                source,
                observed_at: entry.observed_at,
            });
        }
    }
    Ok(rates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration as ChronoDuration;
    use ou_model_hooks::resource_rules::testing::seed;
    use uuid::Uuid;

    fn kv(k: &str, v: &str) -> KeyValue {
        KeyValue {
            key: k.to_string(),
            value: AnyValue::String(v.to_string()),
        }
    }

    fn mk_reading<'a>(
        metric: &'a str,
        value: f64,
        observed_at: DateTime<Utc>,
        labels: &'a [KeyValue],
    ) -> Reading<'a> {
        Reading {
            scope: "",
            metric,
            value,
            observed_at,
            is_stale: false,
            labels,
        }
    }

    #[test]
    fn resolve_identity_and_value_text_cover_all_vmware_kinds_and_long_ids() {
        assert_eq!(value_text(&AnyValue::Bool(true)).as_deref(), Some("true"));
        assert_eq!(value_text(&AnyValue::Int(42)).as_deref(), Some("42"));
        assert_eq!(value_text(&AnyValue::Double(3.5)).as_deref(), Some("3.5"));
        assert_eq!(value_text(&AnyValue::Empty), None);
        assert_eq!(value_text(&AnyValue::String("  ".to_string())), None);

        let long_id = format!("vm/{}", "x".repeat(SHORT_TEXT_MAX_LENGTH + 40));
        let bounded = bound_external_id(long_id);
        assert!(bounded.encode_utf16().count() <= SHORT_TEXT_MAX_LENGTH);
        assert!(bounded.contains('~'));

        // VM by id + resource.* fallback + virtual_app path.
        let vm = resolve_identity(&[
            kv("resource.vcenter.datacenter.name", "dc1"),
            kv("vcenter.cluster.name", "cl1"),
            kv("vcenter.host.name", "esx1"),
            kv("vcenter.virtual_app.name", "vapp1"),
            kv("vcenter.virtual_app.inventory_path", "/dc1/vapp1"),
            kv("vcenter.vm.id", "vm-101"),
            kv("vcenter.vm.name", "app-01"),
        ]);
        assert!(vm.as_ref().is_some_and(|i| i.kind == VIRTUAL_MACHINE
            && i.external_id == "vm/vm-101"
            && has_swap_rate_metrics(i)));

        // VM by name only (no id).
        let vm_named = resolve_identity(&[
            kv("vcenter.datacenter.name", "dc1"),
            kv("vcenter.host.name", "esx1"),
            kv("vcenter.vm.name", "app-02"),
        ]);
        assert_eq!(
            vm_named.as_ref().map(|i| i.external_id.as_str()),
            Some("vm/dc1/esx1/app-02")
        );

        // Template is not eligible for swap rate metrics.
        let tmpl = resolve_identity(&[kv("vcenter.vm_template.name", "ubuntu-tmpl")]);
        assert!(tmpl
            .as_ref()
            .is_some_and(|i| i.is_template == Some(true) && !has_swap_rate_metrics(i)));

        // ResourcePool, Host, Datastore, Cluster, Datacenter, and empty.
        let rp = resolve_identity(&[
            kv("vcenter.resource_pool.name", "prod"),
            kv("vcenter.resource_pool.inventory_path", "/dc1/prod"),
        ]);
        assert!(rp
            .as_ref()
            .is_some_and(|i| i.kind == RESOURCE_POOL && has_swap_rate_metrics(i)));
        let host = resolve_identity(&[
            kv("vcenter.datacenter.name", "dc1"),
            kv("vcenter.host.name", "esx1"),
        ]);
        assert_eq!(host.as_ref().map(|i| i.kind), Some(HOST));
        let ds = resolve_identity(&[
            kv("vcenter.datacenter.name", "dc1"),
            kv("vcenter.datastore.name", "ds1"),
        ]);
        assert_eq!(ds.as_ref().map(|i| i.kind), Some(DATASTORE));
        let cl = resolve_identity(&[
            kv("vcenter.datacenter.name", "dc1"),
            kv("vcenter.cluster.name", "cl1"),
        ]);
        assert_eq!(cl.as_ref().map(|i| i.kind), Some(CLUSTER));
        let dc = resolve_identity(&[kv("vcenter.datacenter.name", "dc1")]);
        assert_eq!(dc.as_ref().map(|i| i.kind), Some(DATACENTER));
        assert_eq!(resolve_identity(&[]), None);
    }

    #[test]
    fn snapshot_observe_reads_all_metric_families_and_swap_rate_metrics() {
        let t1 = Utc::now();
        let t2 = t1 + ChronoDuration::seconds(60);
        let mut snap = VMwareSnapshot::default();
        assert!(snap.is_empty());

        let vm_id = resolve_identity(&[kv("vcenter.vm.id", "vm-1"), kv("vcenter.vm.name", "vm1")]);
        let rp_id = resolve_identity(&[
            kv("vcenter.resource_pool.name", "rp1"),
            kv("vcenter.resource_pool.inventory_path", "/dc1/rp1"),
        ]);
        let host_id = resolve_identity(&[
            kv("vcenter.datacenter.name", "dc1"),
            kv("vcenter.host.name", "esx1"),
        ]);
        let ds_id = resolve_identity(&[
            kv("vcenter.datacenter.name", "dc1"),
            kv("vcenter.datastore.name", "ds1"),
        ]);
        let cl_id = resolve_identity(&[
            kv("vcenter.datacenter.name", "dc1"),
            kv("vcenter.cluster.name", "cl1"),
        ]);
        let dc_id = resolve_identity(&[kv("vcenter.datacenter.name", "dc1")]);

        let (Some(vm_id), Some(rp_id), Some(host_id), Some(ds_id), Some(cl_id), Some(dc_id)) =
            (vm_id, rp_id, host_id, ds_id, cl_id, dc_id)
        else {
            return;
        };

        // Mismatched kind ignored.
        snap.observe(&vm_id, &mk_reading("vcenter.host.cpu.usage", 10.0, t1, &[]));
        assert!(snap.is_empty());

        // VM metrics (cpu + memory + swap + disk + negative swap rates).
        for (m, v, lbls) in [
            ("vcenter.vm.cpu.utilization", 25.0, vec![]),
            ("vcenter.vm.cpu.usage", 1200.0, vec![]),
            ("vcenter.vm.cpu.readiness", 1.5, vec![]),
            ("vcenter.vm.memory.usage", 512.0, vec![]),
            ("vcenter.vm.memory.utilization", 50.0, vec![]),
            ("vcenter.vm.memory.ballooned", 16.0, vec![]),
            ("vcenter.vm.memory.swapped", 32.0, vec![]),
            ("vcenter.vm.memory.swap_out.rate", 1024.0, vec![]),
            ("vcenter.vm.memory.swap_out.rate", -1.0, vec![]),
            ("vcenter.vm.memory.swap_in.rate", 512.0, vec![]),
            ("vcenter.vm.memory.swap_in.rate", -1.0, vec![]),
            (
                "vcenter.vm.disk.usage",
                1000.0,
                vec![kv("disk_state", "used")],
            ),
            (
                "vcenter.vm.disk.usage",
                2000.0,
                vec![kv("disk_state", "available")],
            ),
            (
                "vcenter.vm.disk.usage",
                500.0,
                vec![kv("disk_state", "unknown")],
            ),
            ("vcenter.vm.disk.utilization", 33.3, vec![]),
            ("vcenter.vm.unknown", 1.0, vec![]),
        ] {
            snap.observe(&vm_id, &mk_reading(m, v, t1, &lbls));
        }

        // ResourcePool memory guest vs non-guest.
        let guest = [kv("type", "guest")];
        let overhead = [kv("type", "overhead")];
        snap.observe(
            &rp_id,
            &mk_reading("vcenter.resource_pool.memory.usage", 10.0, t1, &overhead),
        );
        snap.observe(
            &rp_id,
            &mk_reading("vcenter.resource_pool.memory.usage", 20.0, t1, &guest),
        );
        snap.observe(
            &rp_id,
            &mk_reading("vcenter.resource_pool.cpu.usage", 500.0, t1, &[]),
        );

        // Host metrics.
        snap.observe(
            &host_id,
            &mk_reading("vcenter.host.cpu.capacity", 32_000.0, t1, &[]),
        );
        snap.observe(
            &host_id,
            &mk_reading("vcenter.host.memory.capacity", 65_536.0, t1, &[]),
        );

        // Datastore metrics.
        let used = [kv("disk_state", "used")];
        let avail = [kv("disk_state", "available")];
        snap.observe(
            &ds_id,
            &mk_reading("vcenter.datastore.disk.usage", 400.0, t1, &used),
        );
        snap.observe(
            &ds_id,
            &mk_reading("vcenter.datastore.disk.usage", 600.0, t1, &avail),
        );

        // Cluster limits + counts at t1 (summed) then t2 (replaced).
        snap.observe(
            &cl_id,
            &mk_reading("vcenter.cluster.cpu.effective", 10_000.0, t1, &[]),
        );
        snap.observe(
            &cl_id,
            &mk_reading("vcenter.cluster.memory.limit", 100_000.0, t1, &[]),
        );
        snap.observe(
            &cl_id,
            &mk_reading("vcenter.cluster.memory.effective", 90_000.0, t1, &[]),
        );
        let eff_true = [kv("effective", "true")];
        let eff_false = [kv("effective", "false")];
        snap.observe(
            &cl_id,
            &mk_reading("vcenter.cluster.host.count", 2.0, t1, &eff_true),
        );
        snap.observe(
            &cl_id,
            &mk_reading("vcenter.cluster.host.count", 1.0, t1, &eff_false),
        );
        let p_on = [kv("power_state", "on")];
        snap.observe(
            &cl_id,
            &mk_reading("vcenter.cluster.vm.count", 5.0, t1, &p_on),
        );
        snap.observe(
            &cl_id,
            &mk_reading("vcenter.cluster.vm_template.count", 2.0, t1, &[]),
        );
        snap.observe(
            &cl_id,
            &mk_reading("vcenter.cluster.host.count", 4.0, t2, &eff_true),
        );

        // Datacenter counts + disk space (derived disk_percent).
        let dc_host_labels = [kv("power_state", "on"), kv("status", "red")];
        let dc_warn_labels = [kv("power_state", "standby"), kv("status", "yellow")];
        snap.observe(
            &dc_id,
            &mk_reading("vcenter.datacenter.host.count", 3.0, t1, &dc_host_labels),
        );
        snap.observe(
            &dc_id,
            &mk_reading("vcenter.datacenter.host.count", 1.0, t1, &dc_warn_labels),
        );
        snap.observe(
            &dc_id,
            &mk_reading("vcenter.datacenter.vm.count", 8.0, t1, &dc_host_labels),
        );
        snap.observe(
            &dc_id,
            &mk_reading("vcenter.datacenter.cluster.count", 2.0, t1, &dc_host_labels),
        );
        snap.observe(
            &dc_id,
            &mk_reading("vcenter.datacenter.datastore.count", 4.0, t1, &[]),
        );
        snap.observe(
            &dc_id,
            &mk_reading("vcenter.datacenter.disk.space", 250.0, t1, &used),
        );
        snap.observe(
            &dc_id,
            &mk_reading("vcenter.datacenter.disk.space", 750.0, t1, &avail),
        );

        let dc_entry = snap.entries.get("Datacenter|datacenter/dc1");
        assert_eq!(
            dc_entry.and_then(|e| e.column("latestDiskPercent")),
            Some(25.0)
        );
        let vm_entry = snap.entries.get("VirtualMachine|vm/vm-1");
        assert!(vm_entry.and_then(|e| e.column("maxMemoryBytes")).is_some());

        let rate = SwapRate {
            vcenter_id: "vc1".to_string(),
            kind: VIRTUAL_MACHINE.to_string(),
            external_id: "vm/vm-1".to_string(),
            out: Some(128.0),
            back_in: Some(64.0),
            source: "vSphere".to_string(),
            observed_at: t1,
        };
        assert_eq!(rate.metrics().len(), 2);
        let derived = SwapRate {
            kind: RESOURCE_POOL.to_string(),
            source: "Derived".to_string(),
            back_in: Some(-1.0),
            ..rate
        };
        assert_eq!(derived.metrics().len(), 1);
    }

    /// A row stays small, and is right about how many problems there are (#21623).
    #[test]
    fn a_row_names_the_worst_of_many_problems_and_counts_them_all() {
        let Some(host) = resolve_identity(&[
            kv("vcenter.datacenter.name", "dc1"),
            kv("vcenter.host.name", "esx1"),
        ]) else {
            return;
        };
        let earlier = Utc::now();
        let now = earlier + ChronoDuration::minutes(5);
        let problem = |severity: &str, name: String| {
            [
                kv("vcenter.problem.type", "alarm"),
                kv("vcenter.problem.severity", severity),
                kv("vcenter.problem.name", &name),
            ]
        };
        let mut snapshot = VMwareSnapshot::default();
        let mut observe = |severity: &str, name: String, at: DateTime<Utc>| {
            let labels = problem(severity, name);
            snapshot.observe(&host, &mk_reading("vcenter.host.problem", 1.0, at, &labels));
        };
        for number in 0..PROBLEMS_KEPT_MAX + 10 {
            observe("warning", format!("Alarm {number}"), now);
        }
        observe("critical", "Host hardware power status".to_string(), now);
        // What an earlier report said is no longer so.
        observe("critical", "Host cpu usage".to_string(), earlier);

        let entry = snapshot.entries.values().next();
        assert_eq!(
            entry.and_then(|entry| entry.problem_count(CRITICAL_PROBLEM_COUNT)),
            Some(1.0)
        );
        assert_eq!(
            entry.and_then(|entry| entry.problem_count(WARNING_PROBLEM_COUNT)),
            Some(60.0)
        );
        let kept = entry
            .and_then(VMwareEntry::named_problems)
            .unwrap_or_default();
        assert_eq!(kept.as_array().map(Vec::len), Some(PROBLEMS_KEPT_MAX));
        assert_eq!(kept[0]["name"], "Host hardware power status");
    }

    #[tokio::test]
    async fn inventory_flush_upserts_vmware_resources_and_computes_swap_rates_on_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let vcenter_id = Uuid::new_v4();
        seed(
            &pool,
            &project_id.to_string(),
            "Project",
            serde_json::json!({ "_id": project_id, "name": "VMware", "slug": "vmware" }),
        )
        .await?;
        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            r#"INSERT INTO "VMwareVCenter"
               ("_id", "projectId", "name", "slug", "collectionMethod", "collectionIntervalInMinutes",
                "collectionSettingsVersion", "isVCenterPasswordSet", "isArchived",
                "isAiInvestigationEnabled", "aiRemediationMode", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'vc-test', 'vc-test', 'Probe', 5, 1, FALSE, FALSE, FALSE, 'Off', 1, NOW(), NOW())"#,
        )
        .bind(vcenter_id)
        .bind(project_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let Some(vm_id) = resolve_identity(&[
            kv("vcenter.vm.id", "vm-swap-1"),
            kv("vcenter.vm.name", "db"),
        ]) else {
            return Ok(());
        };
        let t1 = Utc::now();
        let t2 = t1 + ChronoDuration::seconds(60);

        // First flush with measured vSphere swap rate.
        let mut snap1 = VMwareSnapshot::default();
        snap1.observe(
            &vm_id,
            &mk_reading("vcenter.vm.memory.swapped", 10.0, t1, &[]),
        );
        snap1.observe(
            &vm_id,
            &mk_reading("vcenter.vm.memory.swap_out.rate", 2048.0, t1, &[]),
        );
        let mut inv1 = VMwareInventory::default();
        inv1.vcenters.insert(vcenter_id.to_string(), snap1);
        assert!(!inv1.is_empty());
        let rates1 = inv1.flush(&pool, &project_id.to_string()).await;
        assert_eq!(rates1.len(), 1);
        assert_eq!(rates1[0].source, "vSphere");
        assert_eq!(rates1[0].out, Some(2048.0));

        // Second direct metric update at t2 derives swap rate from swapped bytes delta.
        let mut snap2 = VMwareSnapshot::default();
        snap2.observe(
            &vm_id,
            &mk_reading("vcenter.vm.memory.swapped", 70.0, t2, &[]),
        );
        let entries2: Vec<VMwareEntry> = snap2.entries.into_values().collect();
        let rates2 = update_latest_metrics(
            &pool,
            &project_id.to_string(),
            &vcenter_id.to_string(),
            &entries2,
        )
        .await?;
        assert_eq!(rates2.len(), 1);
        assert_eq!(rates2[0].source, "Derived");

        // Invalid UUID triggers logged error release branch without panicking.
        let mut bad_snap = VMwareSnapshot::default();
        bad_snap.observe(&vm_id, &mk_reading("vcenter.vm.cpu.usage", 50.0, t2, &[]));
        let mut bad_inv = VMwareInventory::default();
        bad_inv.vcenters.insert("not-a-uuid".to_string(), bad_snap);
        bad_inv
            .vcenters
            .insert(Uuid::new_v4().to_string(), VMwareSnapshot::default());
        assert!(bad_inv.flush(&pool, "not-a-uuid").await.is_empty());
        Ok(())
    }
}
