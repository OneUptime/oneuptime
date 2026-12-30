//! vSphere inventory, real-time performance counter, swap-rate, and vSAN collector
//! (`packages/Probe/Utils/VMware/VMwareInventory.ts` and `VMwareInventoryCollector.ts` at `9d77202ce4e`).

use crate::vmware::problems::{collect_problems, AlarmNames, VMwareProblems};
use crate::vmware::soap::{
    read_moref, MoRef, PerfCounterInfo, PerfEntityMetric, PerfQuery, VSphereAbout, VSphereObject,
    VSphereSoapClient, VSphereSoapError,
};
use crate::vmware::xml::XmlElement;
use chrono::{DateTime, NaiveDateTime, SecondsFormat, Utc};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Page size for `RetrievePropertiesEx` (`COLLECTION_PAGE_SIZE`).
pub const COLLECTION_PAGE_SIZE: usize = 500;
/// Maximum entity*counter pairs per `QueryPerf` call (`MAX_QUERY_METRICS`).
pub const MAX_QUERY_METRICS: usize = 256;
/// Real-time refresh interval in seconds (`REALTIME_INTERVAL_ID`).
pub const REALTIME_INTERVAL_ID: i64 = 20;
/// Maximum real-time swap-rate samples averaged per entity (`MAX_SWAP_RATE_SAMPLES`).
pub const MAX_SWAP_RATE_SAMPLES: usize = 15;
/// Real-time sample length in seconds (`REALTIME_SAMPLE_SECONDS`).
pub const REALTIME_SAMPLE_SECONDS: f64 = 20.0;

/// vSphere swap-out rate counter (`VSPHERE_SWAP_OUT_RATE_COUNTER`).
pub const VSPHERE_SWAP_OUT_RATE_COUNTER: &str = "mem.swapoutRate.average";
/// vSphere swap-in rate counter (`VSPHERE_SWAP_IN_RATE_COUNTER`).
pub const VSPHERE_SWAP_IN_RATE_COUNTER: &str = "mem.swapinRate.average";

/// Real-time counters queried for ESXi hosts (`HOST_PERF_COUNTERS`).
pub const HOST_PERF_COUNTERS: &[&str] = &[
    "net.bytesTx.average",
    "net.bytesRx.average",
    "net.packetsTx.summation",
    "net.packetsRx.summation",
    "net.usage.average",
    "net.errorsRx.summation",
    "net.errorsTx.summation",
    "net.droppedTx.summation",
    "net.droppedRx.summation",
    "disk.totalReadLatency.average",
    "disk.totalWriteLatency.average",
    "disk.maxTotalLatency.latest",
    "disk.read.average",
    "disk.write.average",
    "cpu.reservedCapacity.average",
    "cpu.totalCapacity.average",
];

/// Real-time counters queried for powered-on VMs (`VM_PERF_COUNTERS`).
pub const VM_PERF_COUNTERS: &[&str] = &[
    "net.packetsTx.summation",
    "net.packetsRx.summation",
    "net.droppedTx.summation",
    "net.droppedRx.summation",
    "net.bytesRx.average",
    "net.bytesTx.average",
    "net.usage.average",
    "disk.maxTotalLatency.latest",
    "virtualDisk.totalWriteLatency.average",
    "virtualDisk.totalReadLatency.average",
    "virtualDisk.read.average",
    "virtualDisk.write.average",
];

/// Swap-rate counters queried in their own multi-sample pass (`SWAP_RATE_PERF_COUNTERS`).
pub const SWAP_RATE_PERF_COUNTERS: &[&str] =
    &[VSPHERE_SWAP_OUT_RATE_COUNTER, VSPHERE_SWAP_IN_RATE_COUNTER];

/// Property paths for `Datastore`.
pub const DATASTORE_PATHS: &[&str] = &[
    "name",
    "summary.capacity",
    "summary.freeSpace",
    "overallStatus",
];
/// Property paths for `ComputeResource`.
pub const COMPUTE_PATHS: &[&str] = &["name", "host", "summary"];
/// Property paths for `HostSystem`.
pub const HOST_PATHS: &[&str] = &[
    "name",
    "runtime.powerState",
    "summary.hardware.memorySize",
    "summary.hardware.numCpuCores",
    "summary.hardware.cpuMhz",
    "config.vsanHostConfig.clusterInfo.nodeUuid",
    "summary.quickStats.overallMemoryUsage",
    "summary.quickStats.overallCpuUsage",
    "summary.overallStatus",
    "vm",
    "parent",
];
/// Property paths for `ResourcePool`.
pub const RESOURCE_POOL_PATHS: &[&str] = &[
    "name",
    "owner",
    "summary.config.cpuAllocation.shares.shares",
    "summary.config.memoryAllocation.shares.shares",
    "summary.quickStats",
];
/// Property paths for `VirtualMachine`.
pub const VM_PATHS: &[&str] = &[
    "name",
    "config.hardware.numCPU",
    "config.instanceUuid",
    "config.template",
    "runtime.powerState",
    "runtime.maxCpuUsage",
    "summary.quickStats.guestMemoryUsage",
    "summary.quickStats.balloonedMemory",
    "summary.quickStats.swappedMemory",
    "summary.quickStats.ssdSwappedMemory",
    "summary.quickStats.overallCpuUsage",
    "summary.quickStats.overallCpuReadiness",
    "summary.overallStatus",
    "summary.config.memorySizeMB",
    "summary.storage.committed",
    "summary.storage.uncommitted",
    "summary.runtime.host",
    "resourcePool",
];

const VSAN_CLUSTER_LABELS: &[&str] = &[
    "iopsRead",
    "iopsWrite",
    "throughputRead",
    "throughputWrite",
    "latencyAvgRead",
    "latencyAvgWrite",
    "congestion",
];
const VSAN_HOST_LABELS: &[&str] = &[
    "iopsRead",
    "iopsWrite",
    "throughputRead",
    "throughputWrite",
    "latencyAvgRead",
    "latencyAvgWrite",
    "congestion",
    "clientCacheHitRate",
];
const VSAN_VM_LABELS: &[&str] = &[
    "iopsRead",
    "iopsWrite",
    "throughputRead",
    "throughputWrite",
    "latencyRead",
    "latencyWrite",
];

/// Collected `Datastore` properties.
#[derive(Debug, Clone)]
pub struct VMwareDatastore {
    pub mo_ref: MoRef,
    pub name: String,
    pub capacity: Option<f64>,
    pub free_space: Option<f64>,
    pub overall_status: Option<String>,
}

/// Collected `ComputeResource` / `ClusterComputeResource` properties.
#[derive(Debug, Clone)]
pub struct VMwareComputeResource {
    pub mo_ref: MoRef,
    pub name: String,
    pub is_cluster: bool,
    pub host_refs: Vec<String>,
    pub total_cpu: Option<f64>,
    pub total_memory: Option<f64>,
    pub effective_cpu: Option<f64>,
    pub effective_memory: Option<f64>,
    pub num_hosts: Option<f64>,
    pub num_effective_hosts: Option<f64>,
    pub overall_status: Option<String>,
    pub vsan_enabled: bool,
    pub vsan_uuid: Option<String>,
}

/// Collected `HostSystem` properties.
#[derive(Debug, Clone)]
pub struct VMwareHost {
    pub mo_ref: MoRef,
    pub name: String,
    pub power_state: Option<String>,
    pub memory_size: Option<f64>,
    pub num_cpu_cores: Option<f64>,
    pub cpu_mhz: Option<f64>,
    pub vsan_node_uuid: Option<String>,
    pub overall_memory_usage: Option<f64>,
    pub overall_cpu_usage: Option<f64>,
    pub overall_status: Option<String>,
    pub vm_refs: Vec<String>,
    pub parent_ref: Option<String>,
}

/// Collected `ResourcePool.summary.quickStats`.
#[derive(Debug, Clone)]
pub struct VMwareResourcePoolQuickStats {
    pub overall_cpu_usage: Option<f64>,
    pub guest_memory_usage: Option<f64>,
    pub host_memory_usage: Option<f64>,
    pub overhead_memory: Option<f64>,
    pub swapped_memory: Option<f64>,
    pub ballooned_memory: Option<f64>,
    pub private_memory: Option<f64>,
    pub shared_memory: Option<f64>,
}

/// Collected `ResourcePool` / `VirtualApp` properties.
#[derive(Debug, Clone)]
pub struct VMwareResourcePool {
    pub mo_ref: MoRef,
    pub is_virtual_app: bool,
    pub name: String,
    pub owner_ref: Option<String>,
    pub inventory_path: Option<String>,
    pub cpu_shares: Option<f64>,
    pub memory_shares: Option<f64>,
    pub quick_stats: Option<VMwareResourcePoolQuickStats>,
}

/// Collected `VirtualMachine` properties.
#[derive(Debug, Clone)]
pub struct VMwareVirtualMachine {
    pub mo_ref: MoRef,
    pub name: String,
    pub has_config: bool,
    pub num_cpu: Option<f64>,
    pub instance_uuid: Option<String>,
    pub is_template: bool,
    pub power_state: Option<String>,
    pub max_cpu_usage: Option<f64>,
    pub guest_memory_usage: Option<f64>,
    pub ballooned_memory: Option<f64>,
    pub swapped_memory: Option<f64>,
    pub ssd_swapped_memory: Option<f64>,
    pub overall_cpu_usage: Option<f64>,
    pub overall_cpu_readiness: Option<f64>,
    pub overall_status: Option<String>,
    pub memory_size_mb: Option<f64>,
    pub has_storage: bool,
    pub storage_committed: Option<f64>,
    pub storage_uncommitted: Option<f64>,
    pub host_ref: Option<String>,
    pub resource_pool_ref: Option<String>,
}

/// vSAN performance metric series for one entity.
#[derive(Debug, Clone)]
pub struct VMwareVsanMetric {
    pub label: String,
    pub interval_in_seconds: i64,
    pub timestamps: Vec<DateTime<Utc>>,
    pub values: Vec<i64>,
}

/// vSAN metrics indexed by entity UUID.
#[derive(Debug, Clone, Default)]
pub struct VMwareVsanResults {
    pub clusters_by_uuid: BTreeMap<String, Vec<VMwareVsanMetric>>,
    pub hosts_by_uuid: BTreeMap<String, Vec<VMwareVsanMetric>>,
    pub vms_by_uuid: BTreeMap<String, Vec<VMwareVsanMetric>>,
}

/// Averaged host or VM memory swap rates in bytes/sec (`VMwareSwapRates`).
#[derive(Debug, Clone)]
pub struct VMwareSwapRates {
    pub swap_out_bytes_per_second: Option<f64>,
    pub swap_in_bytes_per_second: Option<f64>,
    pub sampled_at: DateTime<Utc>,
}

/// Collected objects and performance data for one `Datacenter`.
#[derive(Debug, Clone)]
pub struct VMwareDatacenter {
    pub mo_ref: MoRef,
    pub name: String,
    pub datastores: Vec<VMwareDatastore>,
    pub computes: BTreeMap<String, VMwareComputeResource>,
    pub hosts: BTreeMap<String, VMwareHost>,
    pub resource_pools: BTreeMap<String, VMwareResourcePool>,
    pub vms: BTreeMap<String, VMwareVirtualMachine>,
    pub host_perf: BTreeMap<String, PerfEntityMetric>,
    pub vm_perf: BTreeMap<String, PerfEntityMetric>,
    pub host_swap_rates: BTreeMap<String, VMwareSwapRates>,
    pub vm_swap_rates: BTreeMap<String, VMwareSwapRates>,
    pub vsan: VMwareVsanResults,
    /// What vCenter reports as wrong on them; none when it could not be read.
    pub problems: Option<VMwareProblems>,
}

/// Complete vCenter inventory and metrics snapshot (`VMwareInventorySnapshot`).
#[derive(Debug, Clone)]
pub struct VMwareInventorySnapshot {
    pub about: VSphereAbout,
    pub datacenters: Vec<VMwareDatacenter>,
    pub counter_names: HashMap<i64, String>,
    pub collected_at: DateTime<Utc>,
    pub warnings: Vec<String>,
}

/// Options controlling [`collect_vmware_inventory`].
#[derive(Debug, Clone, Copy)]
pub struct VMwareInventoryCollectorOptions {
    /// Whether to query vSAN performance on vSAN-enabled clusters.
    pub collect_vsan: bool,
    /// Number of 20-second real-time samples averaged for swap rates.
    pub swap_rate_sample_count: usize,
    /// Timestamp stamped on the snapshot.
    pub collected_at: DateTime<Utc>,
}

/// Converts a vSphere rate counter value to bytes/sec (`toVSphereBytesPerSecond`).
pub fn to_vsphere_bytes_per_second(value: f64, unit: Option<&str>) -> Option<f64> {
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    match unit.map(str::trim) {
        Some("kiloBytesPerSecond") => Some(value * 1024.0),
        Some("megaBytesPerSecond") => Some(value * 1024.0 * 1024.0),
        _ => None,
    }
}

/// Computes how many 20-second real-time samples cover `collection_interval_in_minutes`
/// (`getSwapRateSampleCount`).
pub fn get_swap_rate_sample_count(collection_interval_in_minutes: Option<u32>) -> usize {
    let minutes = collection_interval_in_minutes
        .filter(|&m| m > 0)
        .unwrap_or(2);
    let needed = ((f64::from(minutes) * 60.0) / REALTIME_SAMPLE_SECONDS).ceil() as usize;
    needed.clamp(1, MAX_SWAP_RATE_SAMPLES)
}

/// Computes the entity batch size for `QueryPerf` (`getPerfBatchSize`).
pub fn get_perf_batch_size(counter_count: usize) -> usize {
    if counter_count == 0 {
        return 1;
    }
    (MAX_QUERY_METRICS / counter_count).max(1)
}

/// Averages `mem.swapoutRate.average` and `mem.swapinRate.average` samples (`readSwapRates`).
pub fn read_swap_rates(
    perf: &PerfEntityMetric,
    counter_names: &HashMap<i64, String>,
    counter_units: &HashMap<i64, Option<String>>,
) -> Option<VMwareSwapRates> {
    let average_of = |target_name: &str| -> Option<f64> {
        let mut total = 0.0_f64;
        let mut count = 0usize;
        for series in &perf.series {
            if counter_names.get(&series.counter_id).map(String::as_str) != Some(target_name) {
                continue;
            }
            if !series.instance.is_empty() && series.instance != "*" {
                continue;
            }
            let unit = counter_units
                .get(&series.counter_id)
                .and_then(Option::as_deref);
            for &val in &series.values {
                if val < 0 {
                    continue;
                }
                if let Some(bps) = to_vsphere_bytes_per_second(val as f64, unit) {
                    total += bps;
                    count += 1;
                }
            }
        }
        (count > 0).then_some(total / (count as f64))
    };

    let swap_out = average_of(VSPHERE_SWAP_OUT_RATE_COUNTER);
    let swap_in = average_of(VSPHERE_SWAP_IN_RATE_COUNTER);
    if swap_out.is_none() && swap_in.is_none() {
        return None;
    }

    let mut newest: Option<DateTime<Utc>> = None;
    for sample in &perf.sample_info {
        if let Ok(dt) = DateTime::parse_from_rfc3339(&sample.timestamp) {
            let utc = dt.with_timezone(&Utc);
            if newest.is_none_or(|prev| utc > prev) {
                newest = Some(utc);
            }
        }
    }
    let sampled_at = newest?;
    Some(VMwareSwapRates {
        swap_out_bytes_per_second: swap_out,
        swap_in_bytes_per_second: swap_in,
        sampled_at,
    })
}

/// Parses one `VsanPerfQueryPerf` `returnval` element (`parseVsanEntityMetrics`).
pub fn parse_vsan_entity_metrics(entity: &XmlElement) -> (Option<String>, Vec<VMwareVsanMetric>) {
    let entity_ref_id = entity.child_text("entityRefId").unwrap_or_default().trim();
    let uuid = entity_ref_id
        .split_once(':')
        .map(|(_, id)| id)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let sample_info = entity.child_text("sampleInfo").unwrap_or_default().trim();
    if sample_info.is_empty() {
        return (uuid, Vec::new());
    }

    let mut timestamps = Vec::new();
    for raw in sample_info.split(',') {
        let cleaned = raw.trim();
        let parsed = DateTime::parse_from_rfc3339(&format!("{}Z", cleaned.replace(' ', "T")))
            .map(|dt| dt.with_timezone(&Utc))
            .or_else(|_| {
                NaiveDateTime::parse_from_str(cleaned, "%Y-%m-%d %H:%M:%S").map(|ndt| ndt.and_utc())
            });
        match parsed {
            Ok(dt) => timestamps.push(dt),
            Err(_) => return (uuid, Vec::new()),
        }
    }

    let mut metrics = Vec::new();
    for series in entity.children_named("value") {
        let label = series
            .path(&["metricId", "label"])
            .map(|e| e.text.trim())
            .unwrap_or_default();
        if label.is_empty() {
            continue;
        }
        let interval = series
            .path(&["metricId", "metricsCollectInterval"])
            .and_then(|e| e.text.trim().parse::<i64>().ok())
            .filter(|&v| v > 0)
            .unwrap_or(300);

        let raw_vals = series.child_text("values").unwrap_or_default();
        let mut values = Vec::with_capacity(timestamps.len());
        let mut all_valid = true;
        for part in raw_vals.split(',') {
            match part.trim().parse::<i64>() {
                Ok(n) => values.push(n),
                Err(_) => {
                    all_valid = false;
                    break;
                }
            }
        }
        if !all_valid || values.len() != timestamps.len() {
            continue;
        }
        metrics.push(VMwareVsanMetric {
            label: label.to_string(),
            interval_in_seconds: interval,
            timestamps: timestamps.clone(),
            values,
        });
    }

    (uuid, metrics)
}

/// Computes an entity's `/<datacenter>/...` inventory path (`getInventoryPath`).
pub fn get_inventory_path(
    mo_ref: &str,
    root_folder: &str,
    names: &HashMap<String, String>,
    parents: &HashMap<String, Option<String>>,
) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    let mut current: Option<&str> = Some(mo_ref);
    let mut seen: HashSet<&str> = HashSet::new();

    while let Some(cur) = current {
        if cur == root_folder {
            break;
        }
        if !seen.insert(cur) {
            return None;
        }
        let name = names.get(cur)?.as_str();
        parts.push(name);
        current = parents.get(cur).and_then(Option::as_deref);
    }

    if current != Some(root_folder) {
        return None;
    }
    parts.reverse();
    Some(format!("/{}", parts.join("/")))
}

fn parse_number(text: Option<&str>) -> Option<f64> {
    let trimmed = text?.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed.parse::<f64>().ok().filter(|n| n.is_finite())
}

fn read_number(obj: &VSphereObject, path: &str) -> Option<f64> {
    parse_number(obj.properties.get(path).map(|e| e.text.as_str()))
}

fn read_string(obj: &VSphereObject, path: &str) -> Option<String> {
    obj.properties.get(path).map(|e| e.text.clone())
}

fn read_boolean(obj: &VSphereObject, path: &str) -> bool {
    obj.properties
        .get(path)
        .is_some_and(|e| e.text.trim() == "true")
}

fn read_ref_value(obj: &VSphereObject, path: &str) -> Option<String> {
    read_moref(obj.properties.get(path)).map(|r| r.value)
}

fn read_ref_list(obj: &VSphereObject, path: &str) -> Vec<String> {
    let Some(el) = obj.properties.get(path) else {
        return Vec::new();
    };
    el.children
        .iter()
        .filter_map(|child| read_moref(Some(child)).map(|r| r.value))
        .collect()
}

fn child_number(el: Option<&XmlElement>, path: &[&str]) -> Option<f64> {
    parse_number(el.and_then(|e| e.path(path)).map(|v| v.text.as_str()))
}

fn read_quick_stats(el: Option<&XmlElement>) -> Option<VMwareResourcePoolQuickStats> {
    let el = el?;
    Some(VMwareResourcePoolQuickStats {
        overall_cpu_usage: child_number(Some(el), &["overallCpuUsage"]),
        guest_memory_usage: child_number(Some(el), &["guestMemoryUsage"]),
        host_memory_usage: child_number(Some(el), &["hostMemoryUsage"]),
        overhead_memory: child_number(Some(el), &["overheadMemory"]),
        swapped_memory: child_number(Some(el), &["swappedMemory"]),
        ballooned_memory: child_number(Some(el), &["balloonedMemory"]),
        private_memory: child_number(Some(el), &["privateMemory"]),
        shared_memory: child_number(Some(el), &["sharedMemory"]),
    })
}

/// Runs a full vCenter inventory + real-time perf + swap-rate + optional vSAN collection.
pub async fn collect_vmware_inventory(
    client: &mut VSphereSoapClient,
    options: VMwareInventoryCollectorOptions,
) -> Result<VMwareInventorySnapshot, VSphereSoapError> {
    let content = client.service_content()?.clone();
    let mut warnings: Vec<String> = Vec::new();
    let mut names: HashMap<String, String> = HashMap::new();
    let mut parents: HashMap<String, Option<String>> = HashMap::new();
    let mut vapp_parent_folders: HashMap<String, Option<String>> = HashMap::new();
    let mut vapp_parent_vapps: HashMap<String, Option<String>> = HashMap::new();

    let root_view = client
        .create_container_view(
            &content.root_folder,
            &["Folder", "Datacenter", "ComputeResource", "ResourcePool"],
        )
        .await?;

    let mut datacenter_objects: Vec<VSphereObject> = Vec::new();
    let root_res: Result<(), VSphereSoapError> = async {
        for kind in ["Folder", "Datacenter", "ComputeResource"] {
            let objects = client
                .retrieve_from_view(&root_view, kind, &["name", "parent"], COLLECTION_PAGE_SIZE)
                .await?;
            for obj in &objects {
                names.insert(
                    obj.mo_ref.value.clone(),
                    read_string(obj, "name").unwrap_or_default(),
                );
                parents.insert(obj.mo_ref.value.clone(), read_ref_value(obj, "parent"));
            }
            if kind == "Datacenter" {
                datacenter_objects = objects;
            }
        }

        let pools = client
            .retrieve_from_view(
                &root_view,
                "ResourcePool",
                &["name", "parent"],
                COLLECTION_PAGE_SIZE,
            )
            .await?;
        for pool in &pools {
            names.insert(
                pool.mo_ref.value.clone(),
                read_string(pool, "name").unwrap_or_default(),
            );
            parents.insert(pool.mo_ref.value.clone(), read_ref_value(pool, "parent"));
        }

        let vapps = client
            .retrieve_from_view(
                &root_view,
                "VirtualApp",
                &["parentFolder", "parentVApp"],
                COLLECTION_PAGE_SIZE,
            )
            .await?;
        for vapp in &vapps {
            vapp_parent_folders.insert(
                vapp.mo_ref.value.clone(),
                read_ref_value(vapp, "parentFolder"),
            );
            vapp_parent_vapps.insert(
                vapp.mo_ref.value.clone(),
                read_ref_value(vapp, "parentVApp"),
            );
        }
        Ok(())
    }
    .await;
    let _ = client.destroy_view(&root_view).await;
    root_res?;

    let counters: Vec<PerfCounterInfo> = match client.get_perf_counters().await {
        Ok(list) => list,
        Err(err) => {
            push_warning(
                &mut warnings,
                format!(
                    "Performance counters could not be read, so latency, throughput and network rates are left out: {err}"
                ),
            );
            Vec::new()
        }
    };

    let mut counter_names: HashMap<i64, String> = HashMap::new();
    let mut counter_units: HashMap<i64, Option<String>> = HashMap::new();
    let mut counters_by_name: HashMap<String, i64> = HashMap::new();
    for counter in counters {
        counter_names.insert(counter.key, counter.name.clone());
        counter_units.insert(counter.key, counter.unit);
        counters_by_name.insert(counter.name, counter.key);
    }

    let hierarchy = HierarchyLookup {
        root_folder: content.root_folder.value.as_str(),
        names: &names,
        parents: &parents,
        vapp_parent_folders: &vapp_parent_folders,
        vapp_parent_vapps: &vapp_parent_vapps,
    };

    let mut alarm_names = AlarmNames::default();
    let mut datacenters = Vec::with_capacity(datacenter_objects.len());
    for dc_obj in datacenter_objects {
        let mut dc = VMwareDatacenter {
            mo_ref: dc_obj.mo_ref.clone(),
            name: read_string(&dc_obj, "name").unwrap_or_default(),
            datastores: Vec::new(),
            computes: BTreeMap::new(),
            hosts: BTreeMap::new(),
            resource_pools: BTreeMap::new(),
            vms: BTreeMap::new(),
            host_perf: BTreeMap::new(),
            vm_perf: BTreeMap::new(),
            host_swap_rates: BTreeMap::new(),
            vm_swap_rates: BTreeMap::new(),
            vsan: VMwareVsanResults::default(),
            problems: None,
        };

        let perf_counters = PerfCounterMaps {
            by_name: &counters_by_name,
            names: &counter_names,
            units: &counter_units,
        };
        collect_datacenter(
            client,
            &mut dc,
            &hierarchy,
            &perf_counters,
            options,
            &mut warnings,
        )
        .await?;
        collect_problems(client, &mut dc, &mut alarm_names, &mut warnings).await;
        datacenters.push(dc);
    }

    Ok(VMwareInventorySnapshot {
        about: content.about,
        datacenters,
        counter_names,
        collected_at: options.collected_at,
        warnings,
    })
}

struct HierarchyLookup<'a> {
    root_folder: &'a str,
    names: &'a HashMap<String, String>,
    parents: &'a HashMap<String, Option<String>>,
    vapp_parent_folders: &'a HashMap<String, Option<String>>,
    vapp_parent_vapps: &'a HashMap<String, Option<String>>,
}

impl HierarchyLookup<'_> {
    fn vapp_path(&self, mo_ref: &str, depth: usize) -> Option<String> {
        if depth > 16 {
            return None;
        }
        let name = self.names.get(mo_ref)?;
        let parent_folder = self
            .vapp_parent_folders
            .get(mo_ref)
            .and_then(Option::as_deref);
        let parent_vapp = self
            .vapp_parent_vapps
            .get(mo_ref)
            .and_then(Option::as_deref);
        let parent_path = if let Some(pf) = parent_folder {
            get_inventory_path(pf, self.root_folder, self.names, self.parents)
        } else if let Some(pv) = parent_vapp {
            self.vapp_path(pv, depth + 1)
        } else {
            None
        }?;
        Some(format!("{parent_path}/{name}"))
    }
}

pub(crate) fn push_warning(warnings: &mut Vec<String>, msg: String) {
    if !warnings.contains(&msg) {
        warnings.push(msg);
    }
}

async fn retrieve_in_datacenter(
    client: &mut VSphereSoapClient,
    dc_ref: &MoRef,
    kind: &str,
    paths: &[&str],
) -> Result<Vec<VSphereObject>, VSphereSoapError> {
    let view = client.create_container_view(dc_ref, &[kind]).await?;
    let res = client
        .retrieve_from_view(&view, kind, paths, COLLECTION_PAGE_SIZE)
        .await;
    let _ = client.destroy_view(&view).await;
    res
}

struct PerfCounterMaps<'a> {
    by_name: &'a HashMap<String, i64>,
    names: &'a HashMap<i64, String>,
    units: &'a HashMap<i64, Option<String>>,
}

async fn collect_datacenter(
    client: &mut VSphereSoapClient,
    dc: &mut VMwareDatacenter,
    hierarchy: &HierarchyLookup<'_>,
    perf_counters: &PerfCounterMaps<'_>,
    options: VMwareInventoryCollectorOptions,
    warnings: &mut Vec<String>,
) -> Result<(), VSphereSoapError> {
    // 1. Datastores.
    for obj in retrieve_in_datacenter(client, &dc.mo_ref, "Datastore", DATASTORE_PATHS).await? {
        dc.datastores.push(VMwareDatastore {
            mo_ref: obj.mo_ref.clone(),
            name: read_string(&obj, "name").unwrap_or_default(),
            capacity: read_number(&obj, "summary.capacity"),
            free_space: read_number(&obj, "summary.freeSpace"),
            overall_status: read_string(&obj, "overallStatus")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
        });
    }

    // 2. Clusters & standalone ComputeResources.
    for obj in retrieve_in_datacenter(client, &dc.mo_ref, "ComputeResource", COMPUTE_PATHS).await? {
        let summary = obj.properties.get("summary");
        let compute = VMwareComputeResource {
            mo_ref: obj.mo_ref.clone(),
            name: read_string(&obj, "name").unwrap_or_default(),
            is_cluster: obj.mo_ref.kind == "ClusterComputeResource",
            host_refs: read_ref_list(&obj, "host"),
            total_cpu: child_number(summary, &["totalCpu"]),
            total_memory: child_number(summary, &["totalMemory"]),
            effective_cpu: child_number(summary, &["effectiveCpu"]),
            effective_memory: child_number(summary, &["effectiveMemory"]),
            num_hosts: child_number(summary, &["numHosts"]),
            num_effective_hosts: child_number(summary, &["numEffectiveHosts"]),
            overall_status: summary
                .and_then(|s| s.child_text("overallStatus"))
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string),
            vsan_enabled: false,
            vsan_uuid: None,
        };
        dc.computes.insert(obj.mo_ref.value.clone(), compute);
    }

    // 3. ESXi hosts.
    for obj in retrieve_in_datacenter(client, &dc.mo_ref, "HostSystem", HOST_PATHS).await? {
        let host = VMwareHost {
            mo_ref: obj.mo_ref.clone(),
            name: read_string(&obj, "name").unwrap_or_default(),
            power_state: read_string(&obj, "runtime.powerState")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            memory_size: read_number(&obj, "summary.hardware.memorySize"),
            num_cpu_cores: read_number(&obj, "summary.hardware.numCpuCores"),
            cpu_mhz: read_number(&obj, "summary.hardware.cpuMhz"),
            vsan_node_uuid: read_string(&obj, "config.vsanHostConfig.clusterInfo.nodeUuid")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            overall_memory_usage: read_number(&obj, "summary.quickStats.overallMemoryUsage"),
            overall_cpu_usage: read_number(&obj, "summary.quickStats.overallCpuUsage"),
            overall_status: read_string(&obj, "summary.overallStatus")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            vm_refs: read_ref_list(&obj, "vm"),
            parent_ref: read_ref_value(&obj, "parent"),
        };
        dc.hosts.insert(obj.mo_ref.value.clone(), host);
    }

    let host_entities: Vec<MoRef> = dc.hosts.values().map(|h| h.mo_ref.clone()).collect();
    dc.host_perf = query_realtime_perf(
        client,
        &host_entities,
        HOST_PERF_COUNTERS,
        perf_counters.by_name,
        "hosts",
        1,
        warnings,
    )
    .await;
    dc.host_swap_rates = query_swap_rates(
        client,
        &host_entities,
        perf_counters,
        "hosts",
        options.swap_rate_sample_count,
        warnings,
    )
    .await;

    // 4. Resource pools & vApps.
    for obj in
        retrieve_in_datacenter(client, &dc.mo_ref, "ResourcePool", RESOURCE_POOL_PATHS).await?
    {
        let is_virtual_app = obj.mo_ref.kind == "VirtualApp";
        let key = obj.mo_ref.value.clone();
        let own_name = read_string(&obj, "name").unwrap_or_default();
        let inventory_path = if is_virtual_app {
            let parent_folder = hierarchy
                .vapp_parent_folders
                .get(&key)
                .and_then(Option::as_deref);
            let parent_vapp = hierarchy
                .vapp_parent_vapps
                .get(&key)
                .and_then(Option::as_deref);
            let parent_path = if let Some(pf) = parent_folder {
                get_inventory_path(
                    pf,
                    hierarchy.root_folder,
                    hierarchy.names,
                    hierarchy.parents,
                )
            } else if let Some(pv) = parent_vapp {
                hierarchy.vapp_path(pv, 0)
            } else {
                None
            };
            parent_path.map(|pp| format!("{pp}/{own_name}"))
        } else {
            get_inventory_path(
                &key,
                hierarchy.root_folder,
                hierarchy.names,
                hierarchy.parents,
            )
        };

        let pool = VMwareResourcePool {
            mo_ref: obj.mo_ref.clone(),
            is_virtual_app,
            name: own_name,
            owner_ref: read_ref_value(&obj, "owner"),
            inventory_path,
            cpu_shares: read_number(&obj, "summary.config.cpuAllocation.shares.shares"),
            memory_shares: read_number(&obj, "summary.config.memoryAllocation.shares.shares"),
            quick_stats: read_quick_stats(obj.properties.get("summary.quickStats")),
        };
        dc.resource_pools.insert(key, pool);
    }

    // 5. Virtual machines & templates.
    for obj in retrieve_in_datacenter(client, &dc.mo_ref, "VirtualMachine", VM_PATHS).await? {
        let has_config = obj.properties.contains_key("config.hardware.numCPU")
            || obj.properties.contains_key("config.instanceUuid")
            || obj.properties.contains_key("config.template");
        let has_storage = obj.properties.contains_key("summary.storage.committed")
            || obj.properties.contains_key("summary.storage.uncommitted");
        let vm = VMwareVirtualMachine {
            mo_ref: obj.mo_ref.clone(),
            name: read_string(&obj, "name").unwrap_or_default(),
            has_config,
            num_cpu: read_number(&obj, "config.hardware.numCPU"),
            instance_uuid: read_string(&obj, "config.instanceUuid")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            is_template: read_boolean(&obj, "config.template"),
            power_state: read_string(&obj, "runtime.powerState")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            max_cpu_usage: read_number(&obj, "runtime.maxCpuUsage"),
            guest_memory_usage: read_number(&obj, "summary.quickStats.guestMemoryUsage"),
            ballooned_memory: read_number(&obj, "summary.quickStats.balloonedMemory"),
            swapped_memory: read_number(&obj, "summary.quickStats.swappedMemory"),
            ssd_swapped_memory: read_number(&obj, "summary.quickStats.ssdSwappedMemory"),
            overall_cpu_usage: read_number(&obj, "summary.quickStats.overallCpuUsage"),
            overall_cpu_readiness: read_number(&obj, "summary.quickStats.overallCpuReadiness"),
            overall_status: read_string(&obj, "summary.overallStatus")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            memory_size_mb: read_number(&obj, "summary.config.memorySizeMB"),
            has_storage,
            storage_committed: read_number(&obj, "summary.storage.committed"),
            storage_uncommitted: read_number(&obj, "summary.storage.uncommitted"),
            host_ref: read_ref_value(&obj, "summary.runtime.host"),
            resource_pool_ref: read_ref_value(&obj, "resourcePool"),
        };
        dc.vms.insert(obj.mo_ref.value.clone(), vm);
    }

    let powered_on_vms: Vec<MoRef> = dc
        .vms
        .values()
        .filter(|vm| !vm.is_template && vm.power_state.as_deref() == Some("poweredOn"))
        .map(|vm| vm.mo_ref.clone())
        .collect();
    dc.vm_perf = query_realtime_perf(
        client,
        &powered_on_vms,
        VM_PERF_COUNTERS,
        perf_counters.by_name,
        "virtual machines",
        1,
        warnings,
    )
    .await;
    dc.vm_swap_rates = query_swap_rates(
        client,
        &powered_on_vms,
        perf_counters,
        "virtual machines",
        options.swap_rate_sample_count,
        warnings,
    )
    .await;

    // 6. Optional vSAN performance.
    if options.collect_vsan {
        collect_vsan(client, dc, options.collected_at, warnings).await;
    }

    Ok(())
}

async fn query_swap_rates(
    client: &mut VSphereSoapClient,
    entities: &[MoRef],
    perf_counters: &PerfCounterMaps<'_>,
    kind: &str,
    sample_count: usize,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, VMwareSwapRates> {
    let samples = query_realtime_perf(
        client,
        entities,
        SWAP_RATE_PERF_COUNTERS,
        perf_counters.by_name,
        kind,
        sample_count.max(1),
        warnings,
    )
    .await;
    let mut rates = BTreeMap::new();
    for (key, perf) in samples {
        if let Some(read) = read_swap_rates(&perf, perf_counters.names, perf_counters.units) {
            rates.insert(key, read);
        }
    }
    rates
}

async fn query_realtime_perf(
    client: &mut VSphereSoapClient,
    entities: &[MoRef],
    requested_counters: &[&str],
    counters_by_name: &HashMap<String, i64>,
    kind: &str,
    max_sample: usize,
    warnings: &mut Vec<String>,
) -> BTreeMap<String, PerfEntityMetric> {
    let mut results = BTreeMap::new();
    if entities.is_empty() || counters_by_name.is_empty() {
        return results;
    }

    let mut counter_ids = Vec::with_capacity(requested_counters.len());
    for &name in requested_counters {
        match counters_by_name.get(name) {
            Some(&id) => counter_ids.push(id),
            None => push_warning(
                warnings,
                format!(
                    "This vCenter has no {name} performance counter, so the metrics built from it are left out."
                ),
            ),
        }
    }
    if counter_ids.is_empty() {
        return results;
    }

    let batch_size = get_perf_batch_size(counter_ids.len());
    for chunk in entities.chunks(batch_size) {
        let mut batch: Vec<MoRef> = chunk.to_vec();
        while !batch.is_empty() {
            let queries: Vec<PerfQuery> = batch
                .iter()
                .map(|entity| PerfQuery {
                    entity: entity.clone(),
                    counter_ids: counter_ids.clone(),
                    interval_id: REALTIME_INTERVAL_ID,
                    max_sample: max_sample.max(1),
                })
                .collect();

            match client.query_perf(&queries).await {
                Ok(metrics) => {
                    for metric in metrics {
                        results.insert(metric.entity.value.clone(), metric);
                    }
                    break;
                }
                Err(VSphereSoapError::Fault {
                    ref fault_type,
                    object_ref: Some(ref missing_ref),
                    ..
                }) if fault_type == "ManagedObjectNotFound" => {
                    let before = batch.len();
                    batch.retain(|e| e.value != missing_ref.value);
                    if batch.len() < before {
                        continue;
                    }
                    // Fall through to per-entity fallback if missing ref was not in batch.
                    query_perf_individually(
                        client,
                        &batch,
                        &counter_ids,
                        kind,
                        max_sample,
                        &mut results,
                        warnings,
                    )
                    .await;
                    break;
                }
                Err(_) => {
                    query_perf_individually(
                        client,
                        &batch,
                        &counter_ids,
                        kind,
                        max_sample,
                        &mut results,
                        warnings,
                    )
                    .await;
                    break;
                }
            }
        }
    }

    results
}

async fn query_perf_individually(
    client: &mut VSphereSoapClient,
    batch: &[MoRef],
    counter_ids: &[i64],
    kind: &str,
    max_sample: usize,
    results: &mut BTreeMap<String, PerfEntityMetric>,
    warnings: &mut Vec<String>,
) {
    for entity in batch {
        let single = [PerfQuery {
            entity: entity.clone(),
            counter_ids: counter_ids.to_vec(),
            interval_id: REALTIME_INTERVAL_ID,
            max_sample: max_sample.max(1),
        }];
        match client.query_perf(&single).await {
            Ok(metrics) => {
                for m in metrics {
                    results.insert(m.entity.value.clone(), m);
                }
            }
            Err(err) => push_warning(
                warnings,
                format!("Performance samples of some {kind} could not be read: {err}"),
            ),
        }
    }
}

async fn collect_vsan(
    client: &mut VSphereSoapClient,
    dc: &mut VMwareDatacenter,
    now: DateTime<Utc>,
    warnings: &mut Vec<String>,
) {
    if !dc.computes.values().any(|c| c.is_cluster) {
        return;
    }

    let configs = match retrieve_in_datacenter(
        client,
        &dc.mo_ref,
        "ClusterComputeResource",
        &["configurationEx"],
    )
    .await
    {
        Ok(list) => list,
        Err(err) => {
            push_warning(
                warnings,
                format!("vSAN configuration could not be read: {err}"),
            );
            return;
        }
    };

    for cfg in configs {
        let Some(compute) = dc.computes.get_mut(&cfg.mo_ref.value) else {
            continue;
        };
        let Some(vsan_cfg) = cfg
            .properties
            .get("configurationEx")
            .and_then(|e| e.child("vsanConfigInfo"))
        else {
            continue;
        };
        compute.vsan_enabled = vsan_cfg.child_text("enabled").map(str::trim) == Some("true");
        compute.vsan_uuid = vsan_cfg
            .path(&["defaultConfig", "uuid"])
            .map(|e| e.text.trim())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);
    }

    let vsan_clusters: Vec<(MoRef, String)> = dc
        .computes
        .values()
        .filter(|c| c.is_cluster && c.vsan_enabled)
        .map(|c| (c.mo_ref.clone(), c.name.clone()))
        .collect();
    if vsan_clusters.is_empty() {
        return;
    }

    let time = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let targets: [(&str, &[&str], u8); 3] = [
        ("cluster-domclient:*", VSAN_CLUSTER_LABELS, 0),
        ("host-domclient:*", VSAN_HOST_LABELS, 1),
        ("virtual-machine:*", VSAN_VM_LABELS, 2),
    ];

    for (cluster_ref, cluster_name) in vsan_clusters {
        for (entity_ref_id, labels, bucket) in targets {
            match client
                .query_vsan_perf(&cluster_ref, entity_ref_id, labels, &time, &time)
                .await
            {
                Ok(entities) => {
                    for entity in &entities {
                        let (uuid, metrics) = parse_vsan_entity_metrics(entity);
                        if let Some(uuid) = uuid {
                            if !metrics.is_empty() {
                                match bucket {
                                    0 => {
                                        dc.vsan.clusters_by_uuid.insert(uuid, metrics);
                                    }
                                    1 => {
                                        dc.vsan.hosts_by_uuid.insert(uuid, metrics);
                                    }
                                    _ => {
                                        dc.vsan.vms_by_uuid.insert(uuid, metrics);
                                    }
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    let is_not_here = matches!(
                        err,
                        VSphereSoapError::Fault { ref fault_type, .. }
                            if matches!(
                                fault_type.as_str(),
                                "NotSupported" | "NotFound" | "ManagedObjectNotFound"
                            )
                    );
                    if !is_not_here {
                        push_warning(
                            warnings,
                            format!(
                                "vSAN performance of cluster {cluster_name} could not be read: {err}"
                            ),
                        );
                    }
                    break;
                }
            }
        }
    }
}
