//! OpenTelemetry (OTLP/JSON) host metric builder shared by all agentless host
//! collectors (`packages/Probe/Utils/Host/HostOtlpMetricBuilder.ts` at `9d77202ce4e`).
//!
//! Every emitted metric matches the OpenTelemetry `hostmetrics` / `systemd` /
//! `windows_service` / `hw` semantic conventions read by OneUptime's Host Overview,
//! Processes, Systemd Units, Windows Services, Host Monitors, and Host Alert Templates.

use crate::host::types::HostCollectionProtocol;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

/// OTLP instrumentation scope name (`HOST_PROBE_SCOPE_NAME`).
pub const HOST_PROBE_SCOPE_NAME: &str = "oneuptime-probe-host";
/// OTLP instrumentation scope version (`HOST_PROBE_SCOPE_VERSION`).
pub const HOST_PROBE_SCOPE_VERSION: &str = "1.0.0";

/// CPU utilization fractions by state in `[0.0, 1.0]`.
#[derive(Debug, Clone, PartialEq)]
pub struct HostCpuUtilizationSnapshot {
    /// User CPU fraction.
    pub user: f64,
    /// System/kernel CPU fraction.
    pub system: f64,
    /// Idle CPU fraction.
    pub idle: f64,
    /// I/O wait fraction.
    pub wait: Option<f64>,
    /// Nice user fraction.
    pub nice: Option<f64>,
    /// Steal fraction.
    pub steal: Option<f64>,
    /// Hardware/software interrupt fraction.
    pub interrupt: Option<f64>,
}

/// Physical RAM breakdown in bytes (disjoint states summing to `total_bytes`).
#[derive(Debug, Clone, PartialEq)]
pub struct HostMemorySnapshot {
    /// Total physical RAM in bytes.
    pub total_bytes: f64,
    /// Actively used bytes (excluding buffers/cache/slab).
    pub used_bytes: f64,
    /// Completely free bytes.
    pub free_bytes: f64,
    /// Bytes of pages that were not used for a while, which a BSD gives back when it needs them.
    pub inactive_bytes: Option<f64>,
    /// Page cache bytes.
    pub cached_bytes: Option<f64>,
    /// Buffer cache bytes.
    pub buffered_bytes: Option<f64>,
    /// Reclaimable kernel slab bytes.
    pub slab_reclaimable_bytes: Option<f64>,
    /// Unreclaimable kernel slab bytes.
    pub slab_unreclaimable_bytes: Option<f64>,
}

/// Swap / pagefile usage in bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct HostSwapSnapshot {
    /// Used swap bytes.
    pub used_bytes: f64,
    /// Free swap bytes.
    pub free_bytes: f64,
    /// Swap device label (default `"swap"`).
    pub device: Option<String>,
}

/// System load averages (`1m`, `5m`, `15m`).
#[derive(Debug, Clone, PartialEq)]
pub struct HostLoadAverageSnapshot {
    /// 1-minute load average.
    pub m1: f64,
    /// 5-minute load average.
    pub m5: Option<f64>,
    /// 15-minute load average.
    pub m15: Option<f64>,
}

/// Filesystem capacity and optional inode counts.
#[derive(Debug, Clone, PartialEq)]
pub struct HostFilesystemSnapshot {
    /// Mount point or Windows drive letter (`"/"`, `"C:"`).
    pub mountpoint: String,
    /// Backing block device or drive letter.
    pub device: String,
    /// Filesystem type (`"ext4"`, `"xfs"`, `"NTFS"`, ...).
    pub fs_type: Option<String>,
    /// Total size in bytes.
    pub total_bytes: f64,
    /// Used size in bytes.
    pub used_bytes: f64,
    /// Available/free size in bytes.
    pub free_bytes: f64,
    /// Optional used inode count.
    pub inodes_used: Option<f64>,
    /// Optional free inode count.
    pub inodes_free: Option<f64>,
}

/// Cumulative network interface byte counters.
#[derive(Debug, Clone, PartialEq)]
pub struct HostNetworkInterfaceSnapshot {
    /// Interface name (`"eth0"`, `"ens3"`, ...).
    pub device: String,
    /// Cumulative received bytes.
    pub receive_bytes: f64,
    /// Cumulative transmitted bytes.
    pub transmit_bytes: f64,
    /// Optional cumulative counter start timestamp in Unix milliseconds.
    pub start_time_ms: Option<i64>,
}

/// Cumulative block-device byte counters.
#[derive(Debug, Clone, PartialEq)]
pub struct HostDiskSnapshot {
    /// Block device name (`"sda"`, `"nvme0n1"`, `"C:"`).
    pub device: String,
    /// Cumulative bytes read.
    pub read_bytes: f64,
    /// Cumulative bytes written.
    pub write_bytes: f64,
    /// Optional cumulative counter start timestamp in Unix milliseconds.
    pub start_time_ms: Option<i64>,
}

/// Top process resource snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct HostProcessSnapshot {
    /// Process ID string.
    pub pid: String,
    /// Executable name.
    pub executable_name: String,
    /// Optional command line.
    pub command: Option<String>,
    /// Optional process owner username.
    pub owner: Option<String>,
    /// CPU fraction across all logical cores in `[0.0, 1.0]`.
    pub cpu_utilization: Option<f64>,
    /// Resident set size (RSS) in bytes.
    pub memory_rss_bytes: Option<f64>,
}

/// Systemd service unit state snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostSystemdUnitSnapshot {
    /// Unit name (e.g. `"nginx.service"`).
    pub name: String,
    /// Active state (`"active"`, `"failed"`, `"inactive"`, ...).
    pub active_state: String,
}

/// Windows service status snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostWindowsServiceSnapshot {
    /// Service name.
    pub name: String,
    /// Win32 `SERVICE_STATUS.dwCurrentState` (`1..=7`).
    pub status_code: u8,
    /// Mapped startup mode (`"auto_start"`, `"demand_start"`, `"disabled"`, ...).
    pub startup_mode: Option<String>,
}

/// Hardware telemetry gauge (`hw.*`, used by Redfish BMC collector).
#[derive(Debug, Clone, PartialEq)]
pub struct HostHardwareMetricSnapshot {
    /// OTLP metric name (`"hw.temperature"`, `"hw.power"`, ...).
    pub name: String,
    /// Optional UCUM unit (`"Cel"`, `"W"`, `"RPM"`, `"1"`, `"By"`).
    pub unit: Option<String>,
    /// Optional human description.
    pub description: Option<String>,
    /// Gauge value.
    pub value: f64,
    /// Datapoint attributes (`hw.id`, `hw.model`, ...).
    pub attributes: BTreeMap<String, String>,
}

/// Complete normalized host snapshot converted to OTLP/JSON by [`build_host_otlp_metrics`].
#[derive(Debug, Clone)]
pub struct HostMetricsSnapshot {
    /// Stable host identifier emitted as `host.name`.
    pub host_identifier: String,
    /// Collection timestamp in Unix milliseconds.
    pub collected_at_ms: i64,
    /// Collection protocol (`SSH`, `WinRM`, `SNMP`, `Redfish`).
    pub protocol: HostCollectionProtocol,
    /// OS type (`linux`, `windows`, `hardware`, ...).
    pub os_type: Option<String>,
    /// OS description or hardware vendor+model.
    pub os_description: Option<String>,
    /// OS version / kernel release / firmware version.
    pub os_version: Option<String>,
    /// CPU architecture.
    pub arch: Option<String>,
    /// Non-loopback host IP addresses.
    pub ip_addresses: Vec<String>,
    /// Logical CPU core count.
    pub cpu_cores: Option<f64>,
    /// CPU utilization breakdown.
    pub cpu_utilization: Option<HostCpuUtilizationSnapshot>,
    /// Physical RAM breakdown.
    pub memory: Option<HostMemorySnapshot>,
    /// Swap/pagefile usage.
    pub swap: Option<HostSwapSnapshot>,
    /// Load averages.
    pub load_average: Option<HostLoadAverageSnapshot>,
    /// System uptime in seconds.
    pub uptime_seconds: Option<f64>,
    /// Mounted filesystems.
    pub filesystems: Vec<HostFilesystemSnapshot>,
    /// Network interfaces.
    pub network_interfaces: Vec<HostNetworkInterfaceSnapshot>,
    /// Block disks.
    pub disks: Vec<HostDiskSnapshot>,
    /// Process counts keyed by status (`running`, `sleeping`, ...).
    pub process_counts_by_status: BTreeMap<String, u64>,
    /// Optional top processes (emitted as per-process OTLP resources).
    pub processes: Vec<HostProcessSnapshot>,
    /// Optional systemd units (emitted as per-unit OTLP resources).
    pub systemd_units: Vec<HostSystemdUnitSnapshot>,
    /// Optional Windows services (emitted on the host resource).
    pub windows_services: Vec<HostWindowsServiceSnapshot>,
    /// Optional bare-metal hardware metrics (`hw.*`).
    pub hardware_metrics: Vec<HostHardwareMetricSnapshot>,
    /// Additional string resource attributes (`hw.vendor`, `hw.model`, ...).
    pub extra_resource_attributes: BTreeMap<String, String>,
}

/// Output of [`build_host_otlp_metrics`].
#[derive(Debug, Clone)]
pub struct HostOtlpBuildResult {
    /// OTLP/JSON `resourceMetrics` array.
    pub resource_metrics: Vec<Value>,
    /// Number of OTLP resources emitted.
    pub resource_count: usize,
    /// Total number of OTLP datapoints emitted across all resources.
    pub datapoint_count: usize,
}

/// Formats Unix milliseconds as an OTLP nanosecond decimal string (`toUnixNanoString`).
pub fn to_unix_nano_string(ms: i64) -> String {
    let whole = ms.max(0);
    if whole == 0 {
        "0".to_string()
    } else {
        format!("{whole}000000")
    }
}

fn string_attr(key: &str, value: &str) -> Value {
    json!({
        "key": key,
        "value": { "stringValue": value },
    })
}

fn string_array_attr(key: &str, values: &[String]) -> Value {
    let encoded: Vec<Value> = values.iter().map(|v| json!({ "stringValue": v })).collect();
    json!({
        "key": key,
        "value": {
            "arrayValue": {
                "values": encoded,
            }
        },
    })
}

fn build_attributes(attrs: &BTreeMap<String, String>) -> Vec<Value> {
    attrs
        .iter()
        .filter(|(_, v)| !v.is_empty())
        .map(|(k, v)| string_attr(k, v))
        .collect()
}

fn make_gauge_datapoint(
    time_unix_nano: &str,
    value: f64,
    attrs: &BTreeMap<String, String>,
) -> Option<Value> {
    if !value.is_finite() {
        return None;
    }
    let mut obj = Map::new();
    obj.insert(
        "timeUnixNano".to_string(),
        Value::String(time_unix_nano.to_string()),
    );
    obj.insert("asDouble".to_string(), json!(value));
    let encoded_attrs = build_attributes(attrs);
    if !encoded_attrs.is_empty() {
        obj.insert("attributes".to_string(), Value::Array(encoded_attrs));
    }
    Some(Value::Object(obj))
}

fn make_cumulative_sum_datapoint(
    time_unix_nano: &str,
    start_time_unix_nano: &str,
    value: f64,
    attrs: &BTreeMap<String, String>,
) -> Option<Value> {
    if !value.is_finite() || value < 0.0 {
        return None;
    }
    let mut obj = Map::new();
    obj.insert(
        "startTimeUnixNano".to_string(),
        Value::String(start_time_unix_nano.to_string()),
    );
    obj.insert(
        "timeUnixNano".to_string(),
        Value::String(time_unix_nano.to_string()),
    );
    obj.insert("asDouble".to_string(), json!(value));
    let encoded_attrs = build_attributes(attrs);
    if !encoded_attrs.is_empty() {
        obj.insert("attributes".to_string(), Value::Array(encoded_attrs));
    }
    Some(Value::Object(obj))
}

fn make_gauge_metric(
    name: &str,
    unit: Option<&str>,
    description: Option<&str>,
    data_points: Vec<Value>,
) -> Option<Value> {
    if data_points.is_empty() {
        return None;
    }
    let mut obj = Map::new();
    obj.insert("name".to_string(), Value::String(name.to_string()));
    obj.insert("gauge".to_string(), json!({ "dataPoints": data_points }));
    if let Some(u) = unit.filter(|s| !s.is_empty()) {
        obj.insert("unit".to_string(), Value::String(u.to_string()));
    }
    if let Some(d) = description.filter(|s| !s.is_empty()) {
        obj.insert("description".to_string(), Value::String(d.to_string()));
    }
    Some(Value::Object(obj))
}

fn make_cumulative_sum_metric(
    name: &str,
    unit: Option<&str>,
    description: Option<&str>,
    data_points: Vec<Value>,
) -> Option<Value> {
    if data_points.is_empty() {
        return None;
    }
    let mut obj = Map::new();
    obj.insert("name".to_string(), Value::String(name.to_string()));
    obj.insert(
        "sum".to_string(),
        json!({
            "dataPoints": data_points,
            "aggregationTemporality": 2,
            "isMonotonic": true,
        }),
    );
    if let Some(u) = unit.filter(|s| !s.is_empty()) {
        obj.insert("unit".to_string(), Value::String(u.to_string()));
    }
    if let Some(d) = description.filter(|s| !s.is_empty()) {
        obj.insert("description".to_string(), Value::String(d.to_string()));
    }
    Some(Value::Object(obj))
}

fn clamp_ratio(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    value.clamp(0.0, 1.0)
}

fn build_host_resource_attributes(snapshot: &HostMetricsSnapshot) -> Vec<Value> {
    let mut attrs: BTreeMap<String, Value> = BTreeMap::new();
    attrs.insert(
        "host.name".to_string(),
        string_attr("host.name", &snapshot.host_identifier),
    );
    attrs.insert(
        "host.collection.protocol".to_string(),
        string_attr("host.collection.protocol", snapshot.protocol.as_str()),
    );
    if let Some(os_type) = snapshot.os_type.as_deref().filter(|s| !s.is_empty()) {
        attrs.insert(
            "os.type".to_string(),
            string_attr("os.type", &os_type.to_ascii_lowercase()),
        );
    }
    if let Some(os_desc) = snapshot.os_description.as_deref().filter(|s| !s.is_empty()) {
        attrs.insert(
            "os.description".to_string(),
            string_attr("os.description", os_desc),
        );
    }
    if let Some(os_ver) = snapshot.os_version.as_deref().filter(|s| !s.is_empty()) {
        attrs.insert("os.version".to_string(), string_attr("os.version", os_ver));
    }
    if let Some(arch) = snapshot.arch.as_deref().filter(|s| !s.is_empty()) {
        attrs.insert("host.arch".to_string(), string_attr("host.arch", arch));
    }
    let cleaned_ips: Vec<String> = snapshot
        .ip_addresses
        .iter()
        .map(|ip| ip.trim().to_string())
        .filter(|ip| !ip.is_empty())
        .collect();
    if !cleaned_ips.is_empty() {
        attrs.insert(
            "host.ip".to_string(),
            string_array_attr("host.ip", &cleaned_ips),
        );
    }
    for (key, value) in &snapshot.extra_resource_attributes {
        if !key.is_empty() && !value.is_empty() {
            attrs.insert(key.clone(), string_attr(key, value));
        }
    }
    attrs.into_values().collect()
}

/// Converts a normalized [`HostMetricsSnapshot`] into OTLP/JSON `resourceMetrics`
/// matching `HostOtlpMetricBuilder.build`.
pub fn build_host_otlp_metrics(snapshot: &HostMetricsSnapshot) -> HostOtlpBuildResult {
    let time_unix_nano = to_unix_nano_string(snapshot.collected_at_ms);
    let mut host_metrics: Vec<Value> = Vec::new();
    let mut datapoint_count: usize = 0;

    append_host_compute_metrics(
        snapshot,
        &time_unix_nano,
        &mut host_metrics,
        &mut datapoint_count,
    );
    append_host_io_and_service_metrics(
        snapshot,
        &time_unix_nano,
        &mut host_metrics,
        &mut datapoint_count,
    );

    let mut resource_metrics: Vec<Value> = Vec::new();
    let base_host_attrs = build_host_resource_attributes(snapshot);

    if !host_metrics.is_empty() {
        resource_metrics.push(json!({
            "resource": {
                "attributes": base_host_attrs,
            },
            "scopeMetrics": [{
                "scope": {
                    "name": HOST_PROBE_SCOPE_NAME,
                    "version": HOST_PROBE_SCOPE_VERSION,
                },
                "metrics": host_metrics,
            }],
        }));
    }

    append_process_and_systemd_resources(
        snapshot,
        &time_unix_nano,
        &mut resource_metrics,
        &mut datapoint_count,
    );

    let resource_count = resource_metrics.len();
    HostOtlpBuildResult {
        resource_metrics,
        resource_count,
        datapoint_count,
    }
}

fn push_otlp_metric(
    host_metrics: &mut Vec<Value>,
    datapoint_count: &mut usize,
    metric: Option<Value>,
) {
    let Some(m) = metric else {
        return;
    };
    let pts = m
        .get("gauge")
        .or_else(|| m.get("sum"))
        .and_then(|c| c.get("dataPoints"))
        .and_then(Value::as_array)
        .map(Vec::len)
        .unwrap_or(0);
    *datapoint_count += pts;
    host_metrics.push(m);
}

fn append_host_compute_metrics(
    snapshot: &HostMetricsSnapshot,
    time_unix_nano: &str,
    host_metrics: &mut Vec<Value>,
    datapoint_count: &mut usize,
) {
    // 1. CPU logical core count
    if let Some(cores) = snapshot.cpu_cores.filter(|c| c.is_finite() && *c > 0.0) {
        if let Some(dp) = make_gauge_datapoint(time_unix_nano, cores.round(), &BTreeMap::new()) {
            push_otlp_metric(
                host_metrics,
                datapoint_count,
                make_gauge_metric(
                    "system.cpu.logical.count",
                    Some("{cpu}"),
                    Some("Number of logical CPUs available to the host."),
                    vec![dp],
                ),
            );
        }
    }

    // 2. CPU utilization by state (each in [0, 1])
    if let Some(ref cpu) = snapshot.cpu_utilization {
        let states: [(&str, Option<f64>); 7] = [
            ("user", Some(cpu.user)),
            ("system", Some(cpu.system)),
            ("idle", Some(cpu.idle)),
            ("wait", cpu.wait),
            ("nice", cpu.nice),
            ("steal", cpu.steal),
            ("interrupt", cpu.interrupt),
        ];
        let mut cpu_points = Vec::new();
        for (state, raw_val) in states {
            let Some(v) = raw_val.filter(|x| x.is_finite()) else {
                continue;
            };
            let attrs = BTreeMap::from([("state".to_string(), state.to_string())]);
            if let Some(dp) = make_gauge_datapoint(time_unix_nano, clamp_ratio(v), &attrs) {
                cpu_points.push(dp);
            }
        }
        push_otlp_metric(
            host_metrics,
            datapoint_count,
            make_gauge_metric(
                "system.cpu.utilization",
                Some("1"),
                Some("Percentage of CPU time broken down by state."),
                cpu_points,
            ),
        );
    }

    // 3. Memory usage (bytes, disjoint states summing to totalBytes) + utilization ratios
    if let Some(mem) = snapshot
        .memory
        .as_ref()
        .filter(|m| m.total_bytes.is_finite() && m.total_bytes > 0.0)
    {
        let total = mem.total_bytes;
        let mem_states: [(&str, Option<f64>); 7] = [
            ("used", Some(mem.used_bytes)),
            ("free", Some(mem.free_bytes)),
            ("inactive", mem.inactive_bytes),
            ("cached", mem.cached_bytes),
            ("buffered", mem.buffered_bytes),
            ("slab_reclaimable", mem.slab_reclaimable_bytes),
            ("slab_unreclaimable", mem.slab_unreclaimable_bytes),
        ];
        let mut usage_points = Vec::new();
        let mut util_points = Vec::new();
        for (state, raw_bytes) in mem_states {
            let Some(raw) = raw_bytes.filter(|x| x.is_finite() && *x >= 0.0) else {
                continue;
            };
            let bytes = raw.round();
            let attrs = BTreeMap::from([("state".to_string(), state.to_string())]);
            if let Some(dp) = make_gauge_datapoint(time_unix_nano, bytes, &attrs) {
                usage_points.push(dp);
            }
            if let Some(dp) =
                make_gauge_datapoint(time_unix_nano, clamp_ratio(bytes / total), &attrs)
            {
                util_points.push(dp);
            }
        }
        push_otlp_metric(
            host_metrics,
            datapoint_count,
            make_gauge_metric(
                "system.memory.usage",
                Some("By"),
                Some("Bytes of memory in use by state."),
                usage_points,
            ),
        );
        push_otlp_metric(
            host_metrics,
            datapoint_count,
            make_gauge_metric(
                "system.memory.utilization",
                Some("1"),
                Some("Fraction of physical memory in use by state."),
                util_points,
            ),
        );
    }

    // 4. Swap / paging usage
    if let Some(swap) = snapshot
        .swap
        .as_ref()
        .filter(|s| s.used_bytes > 0.0 || s.free_bytes > 0.0)
    {
        let device = swap.device.as_deref().unwrap_or("swap");
        let mut swap_points = Vec::new();
        let used_attrs = BTreeMap::from([
            ("device".to_string(), device.to_string()),
            ("state".to_string(), "used".to_string()),
        ]);
        if let Some(dp) = make_gauge_datapoint(
            time_unix_nano,
            swap.used_bytes.round().max(0.0),
            &used_attrs,
        ) {
            swap_points.push(dp);
        }
        let free_attrs = BTreeMap::from([
            ("device".to_string(), device.to_string()),
            ("state".to_string(), "free".to_string()),
        ]);
        if let Some(dp) = make_gauge_datapoint(
            time_unix_nano,
            swap.free_bytes.round().max(0.0),
            &free_attrs,
        ) {
            swap_points.push(dp);
        }
        push_otlp_metric(
            host_metrics,
            datapoint_count,
            make_gauge_metric(
                "system.paging.usage",
                Some("By"),
                Some("Swap space usage in bytes."),
                swap_points,
            ),
        );
    }

    // 5. Load averages (1m, 5m, 15m)
    if let Some(ref load) = snapshot.load_average {
        let loads: [(&str, Option<f64>); 3] = [
            ("system.cpu.load_average.1m", Some(load.m1)),
            ("system.cpu.load_average.5m", load.m5),
            ("system.cpu.load_average.15m", load.m15),
        ];
        for (name, val) in loads {
            let Some(v) = val.filter(|x| x.is_finite() && *x >= 0.0) else {
                continue;
            };
            if let Some(dp) = make_gauge_datapoint(time_unix_nano, v, &BTreeMap::new()) {
                push_otlp_metric(
                    host_metrics,
                    datapoint_count,
                    make_gauge_metric(name, Some("1"), None, vec![dp]),
                );
            }
        }
    }

    // 6. Uptime
    if let Some(uptime) = snapshot
        .uptime_seconds
        .filter(|u| u.is_finite() && *u >= 0.0)
    {
        if let Some(dp) = make_gauge_datapoint(time_unix_nano, uptime, &BTreeMap::new()) {
            push_otlp_metric(
                host_metrics,
                datapoint_count,
                make_gauge_metric(
                    "system.uptime",
                    Some("s"),
                    Some("The time the operating system has been running."),
                    vec![dp],
                ),
            );
        }
    }
}

fn append_host_io_and_service_metrics(
    snapshot: &HostMetricsSnapshot,
    time_unix_nano: &str,
    host_metrics: &mut Vec<Value>,
    datapoint_count: &mut usize,
) {
    // 7. Filesystems (utilization, bytes used/free, inodes used/free)
    if !snapshot.filesystems.is_empty() {
        let mut fs_util_points = Vec::new();
        let mut fs_usage_points = Vec::new();
        let mut fs_inode_points = Vec::new();

        for fs in &snapshot.filesystems {
            let mut base_attrs = BTreeMap::from([
                ("mountpoint".to_string(), fs.mountpoint.clone()),
                ("device".to_string(), fs.device.clone()),
            ]);
            if let Some(fs_type) = fs.fs_type.as_deref().filter(|s| !s.is_empty()) {
                base_attrs.insert("type".to_string(), fs_type.to_string());
            }
            let effective_total = if fs.total_bytes > 0.0 {
                fs.total_bytes
            } else {
                fs.used_bytes + fs.free_bytes
            };
            if effective_total > 0.0 {
                if let Some(dp) = make_gauge_datapoint(
                    time_unix_nano,
                    clamp_ratio(fs.used_bytes / effective_total),
                    &base_attrs,
                ) {
                    fs_util_points.push(dp);
                }
            }

            let mut used_attrs = base_attrs.clone();
            used_attrs.insert("state".to_string(), "used".to_string());
            if let Some(dp) =
                make_gauge_datapoint(time_unix_nano, fs.used_bytes.round().max(0.0), &used_attrs)
            {
                fs_usage_points.push(dp);
            }
            let mut free_attrs = base_attrs.clone();
            free_attrs.insert("state".to_string(), "free".to_string());
            if let Some(dp) =
                make_gauge_datapoint(time_unix_nano, fs.free_bytes.round().max(0.0), &free_attrs)
            {
                fs_usage_points.push(dp);
            }

            if let (Some(i_used), Some(i_free)) = (fs.inodes_used, fs.inodes_free) {
                if i_used + i_free > 0.0 {
                    if let Some(dp) =
                        make_gauge_datapoint(time_unix_nano, i_used.round().max(0.0), &used_attrs)
                    {
                        fs_inode_points.push(dp);
                    }
                    if let Some(dp) =
                        make_gauge_datapoint(time_unix_nano, i_free.round().max(0.0), &free_attrs)
                    {
                        fs_inode_points.push(dp);
                    }
                }
            }
        }

        push_otlp_metric(
            host_metrics,
            datapoint_count,
            make_gauge_metric(
                "system.filesystem.utilization",
                Some("1"),
                Some("Fraction of filesystem space used."),
                fs_util_points,
            ),
        );
        push_otlp_metric(
            host_metrics,
            datapoint_count,
            make_gauge_metric(
                "system.filesystem.usage",
                Some("By"),
                Some("Filesystem bytes used and free."),
                fs_usage_points,
            ),
        );
        push_otlp_metric(
            host_metrics,
            datapoint_count,
            make_gauge_metric(
                "system.filesystem.inodes.usage",
                Some("{inodes}"),
                Some("Filesystem inodes used and free."),
                fs_inode_points,
            ),
        );
    }

    // 8. Network I/O (cumulative monotonic bytes per device & direction)
    if !snapshot.network_interfaces.is_empty() {
        let mut net_points = Vec::new();
        for iface in &snapshot.network_interfaces {
            let start_nano =
                to_unix_nano_string(iface.start_time_ms.unwrap_or(snapshot.collected_at_ms));
            let rx_attrs = BTreeMap::from([
                ("device".to_string(), iface.device.clone()),
                ("direction".to_string(), "receive".to_string()),
            ]);
            if let Some(dp) = make_cumulative_sum_datapoint(
                time_unix_nano,
                &start_nano,
                iface.receive_bytes,
                &rx_attrs,
            ) {
                net_points.push(dp);
            }
            let tx_attrs = BTreeMap::from([
                ("device".to_string(), iface.device.clone()),
                ("direction".to_string(), "transmit".to_string()),
            ]);
            if let Some(dp) = make_cumulative_sum_datapoint(
                time_unix_nano,
                &start_nano,
                iface.transmit_bytes,
                &tx_attrs,
            ) {
                net_points.push(dp);
            }
        }
        push_otlp_metric(
            host_metrics,
            datapoint_count,
            make_cumulative_sum_metric(
                "system.network.io",
                Some("By"),
                Some("Network bytes received and transmitted."),
                net_points,
            ),
        );
    }

    // 9. Disk I/O (cumulative monotonic bytes per device & direction)
    if !snapshot.disks.is_empty() {
        let mut disk_points = Vec::new();
        for disk in &snapshot.disks {
            let start_nano =
                to_unix_nano_string(disk.start_time_ms.unwrap_or(snapshot.collected_at_ms));
            let read_attrs = BTreeMap::from([
                ("device".to_string(), disk.device.clone()),
                ("direction".to_string(), "read".to_string()),
            ]);
            if let Some(dp) = make_cumulative_sum_datapoint(
                time_unix_nano,
                &start_nano,
                disk.read_bytes,
                &read_attrs,
            ) {
                disk_points.push(dp);
            }
            let write_attrs = BTreeMap::from([
                ("device".to_string(), disk.device.clone()),
                ("direction".to_string(), "write".to_string()),
            ]);
            if let Some(dp) = make_cumulative_sum_datapoint(
                time_unix_nano,
                &start_nano,
                disk.write_bytes,
                &write_attrs,
            ) {
                disk_points.push(dp);
            }
        }
        push_otlp_metric(
            host_metrics,
            datapoint_count,
            make_cumulative_sum_metric(
                "system.disk.io",
                Some("By"),
                Some("Disk bytes read and written."),
                disk_points,
            ),
        );
    }

    // 10. Process counts by status
    if !snapshot.process_counts_by_status.is_empty() {
        let mut count_points = Vec::new();
        for (status, count) in &snapshot.process_counts_by_status {
            let attrs = BTreeMap::from([("status".to_string(), status.clone())]);
            if let Some(dp) = make_gauge_datapoint(time_unix_nano, *count as f64, &attrs) {
                count_points.push(dp);
            }
        }
        push_otlp_metric(
            host_metrics,
            datapoint_count,
            make_gauge_metric(
                "system.processes.count",
                Some("{processes}"),
                Some("Number of processes in each status."),
                count_points,
            ),
        );
    }

    // 11. Windows Services (live on the host resource, matching windowsservicereceiver)
    if !snapshot.windows_services.is_empty() {
        let mut svc_points = Vec::new();
        for svc in &snapshot.windows_services {
            let mut attrs = BTreeMap::from([("name".to_string(), svc.name.clone())]);
            if let Some(mode) = svc.startup_mode.as_deref().filter(|s| !s.is_empty()) {
                attrs.insert("startup_mode".to_string(), mode.to_string());
            }
            if let Some(dp) =
                make_gauge_datapoint(time_unix_nano, f64::from(svc.status_code), &attrs)
            {
                svc_points.push(dp);
            }
        }
        push_otlp_metric(
            host_metrics,
            datapoint_count,
            make_gauge_metric(
                "windows.service.status",
                Some("1"),
                Some("Win32 Service Control Manager current state (1-7)."),
                svc_points,
            ),
        );
    }

    // 12. Hardware metrics (Redfish BMC: hw.*)
    if !snapshot.hardware_metrics.is_empty() {
        struct HwBucket {
            unit: Option<String>,
            description: Option<String>,
            data_points: Vec<Value>,
        }
        let mut by_name: BTreeMap<String, HwBucket> = BTreeMap::new();
        for hw in &snapshot.hardware_metrics {
            let Some(dp) = make_gauge_datapoint(time_unix_nano, hw.value, &hw.attributes) else {
                continue;
            };
            let bucket = by_name.entry(hw.name.clone()).or_insert_with(|| HwBucket {
                unit: hw.unit.clone(),
                description: hw.description.clone(),
                data_points: Vec::new(),
            });
            bucket.data_points.push(dp);
        }
        for (name, bucket) in by_name {
            push_otlp_metric(
                host_metrics,
                datapoint_count,
                make_gauge_metric(
                    &name,
                    bucket.unit.as_deref(),
                    bucket.description.as_deref(),
                    bucket.data_points,
                ),
            );
        }
    }
}

fn append_process_and_systemd_resources(
    snapshot: &HostMetricsSnapshot,
    time_unix_nano: &str,
    resource_metrics: &mut Vec<Value>,
    datapoint_count: &mut usize,
) {
    // 13. Per-process OTLP resources (matching OTel hostmetrics process scraper)
    for proc in &snapshot.processes {
        let mut proc_metrics: Vec<Value> = Vec::new();
        if let Some(cpu_util) = proc.cpu_utilization.filter(|v| v.is_finite() && *v >= 0.0) {
            let attrs = BTreeMap::from([("state".to_string(), "user".to_string())]);
            if let Some(dp) = make_gauge_datapoint(time_unix_nano, clamp_ratio(cpu_util), &attrs) {
                if let Some(m) =
                    make_gauge_metric("process.cpu.utilization", Some("1"), None, vec![dp])
                {
                    proc_metrics.push(m);
                    *datapoint_count += 1;
                }
            }
        }
        if let Some(rss) = proc.memory_rss_bytes.filter(|v| v.is_finite() && *v >= 0.0) {
            if let Some(dp) = make_gauge_datapoint(time_unix_nano, rss.round(), &BTreeMap::new()) {
                if let Some(m) =
                    make_gauge_metric("process.memory.usage", Some("By"), None, vec![dp])
                {
                    proc_metrics.push(m);
                    *datapoint_count += 1;
                }
            }
        }
        if proc_metrics.is_empty() {
            continue;
        }
        let mut proc_resource_attrs = vec![
            string_attr("host.name", &snapshot.host_identifier),
            string_attr("process.pid", &proc.pid),
            string_attr("process.executable.name", &proc.executable_name),
        ];
        if let Some(os_type) = snapshot.os_type.as_deref().filter(|s| !s.is_empty()) {
            proc_resource_attrs.push(string_attr("os.type", &os_type.to_ascii_lowercase()));
        }
        if let Some(cmd) = proc.command.as_deref().filter(|s| !s.is_empty()) {
            proc_resource_attrs.push(string_attr("process.command", cmd));
        }
        if let Some(owner) = proc.owner.as_deref().filter(|s| !s.is_empty()) {
            proc_resource_attrs.push(string_attr("process.owner", owner));
        }
        resource_metrics.push(json!({
            "resource": {
                "attributes": proc_resource_attrs,
            },
            "scopeMetrics": [{
                "scope": {
                    "name": HOST_PROBE_SCOPE_NAME,
                    "version": HOST_PROBE_SCOPE_VERSION,
                },
                "metrics": proc_metrics,
            }],
        }));
    }

    // 14. Per-systemd-unit OTLP resources (matching OTel systemd receiver)
    for unit in &snapshot.systemd_units {
        let active_state = unit.active_state.trim().to_ascii_lowercase();
        if unit.name.is_empty() || active_state.is_empty() {
            continue;
        }
        let mut unit_points = Vec::new();
        let active_attrs = BTreeMap::from([(
            "systemd.unit.active_state".to_string(),
            active_state.clone(),
        )]);
        if let Some(dp) = make_gauge_datapoint(time_unix_nano, 1.0, &active_attrs) {
            unit_points.push(dp);
        }
        // Emit 0 for "failed" whenever the unit is NOT failed so the "Systemd Unit Failed"
        // alert template resolves promptly after restart/reset-failed.
        if active_state != "failed" {
            let not_failed_attrs = BTreeMap::from([(
                "systemd.unit.active_state".to_string(),
                "failed".to_string(),
            )]);
            if let Some(dp) = make_gauge_datapoint(time_unix_nano, 0.0, &not_failed_attrs) {
                unit_points.push(dp);
            }
        }
        let pts_len = unit_points.len();
        let Some(unit_metric) =
            make_gauge_metric("systemd.unit.state", Some("1"), None, unit_points)
        else {
            continue;
        };
        *datapoint_count += pts_len;
        let os_type = snapshot
            .os_type
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or("linux")
            .to_ascii_lowercase();
        resource_metrics.push(json!({
            "resource": {
                "attributes": [
                    string_attr("host.name", &snapshot.host_identifier),
                    string_attr("os.type", &os_type),
                    string_attr("systemd.unit.name", &unit.name),
                ],
            },
            "scopeMetrics": [{
                "scope": {
                    "name": HOST_PROBE_SCOPE_NAME,
                    "version": HOST_PROBE_SCOPE_VERSION,
                },
                "metrics": [unit_metric],
            }],
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn emits_exact_host_process_and_systemd_otlp_resources() {
        let snapshot = HostMetricsSnapshot {
            host_identifier: "app-01.prod".to_string(),
            collected_at_ms: 1_700_000_000_000,
            protocol: HostCollectionProtocol::Ssh,
            os_type: Some("Linux".to_string()),
            os_description: Some("Ubuntu 24.04".to_string()),
            os_version: Some("24.04".to_string()),
            arch: Some("x86_64".to_string()),
            ip_addresses: vec!["10.0.0.12".to_string()],
            cpu_cores: Some(4.0),
            cpu_utilization: Some(HostCpuUtilizationSnapshot {
                user: 0.25,
                system: 0.1,
                idle: 0.65,
                wait: Some(0.0),
                nice: Some(0.0),
                steal: Some(0.0),
                interrupt: Some(0.0),
            }),
            memory: Some(HostMemorySnapshot {
                total_bytes: 8_000_000_000.0,
                used_bytes: 2_000_000_000.0,
                free_bytes: 4_000_000_000.0,
                inactive_bytes: None,
                cached_bytes: Some(1_500_000_000.0),
                buffered_bytes: Some(500_000_000.0),
                slab_reclaimable_bytes: None,
                slab_unreclaimable_bytes: None,
            }),
            swap: Some(HostSwapSnapshot {
                used_bytes: 1024.0,
                free_bytes: 2048.0,
                device: None,
            }),
            load_average: Some(HostLoadAverageSnapshot {
                m1: 0.5,
                m5: Some(0.4),
                m15: Some(0.3),
            }),
            uptime_seconds: Some(3600.0),
            filesystems: vec![HostFilesystemSnapshot {
                mountpoint: "/".to_string(),
                device: "/dev/sda1".to_string(),
                fs_type: Some("ext4".to_string()),
                total_bytes: 100_000.0,
                used_bytes: 40_000.0,
                free_bytes: 60_000.0,
                inodes_used: Some(100.0),
                inodes_free: Some(900.0),
            }],
            network_interfaces: vec![HostNetworkInterfaceSnapshot {
                device: "eth0".to_string(),
                receive_bytes: 5000.0,
                transmit_bytes: 7000.0,
                start_time_ms: Some(1_699_999_000_000),
            }],
            disks: vec![HostDiskSnapshot {
                device: "sda".to_string(),
                read_bytes: 10_240.0,
                write_bytes: 20_480.0,
                start_time_ms: Some(1_699_999_000_000),
            }],
            process_counts_by_status: BTreeMap::from([("running".to_string(), 2)]),
            processes: vec![HostProcessSnapshot {
                pid: "42".to_string(),
                executable_name: "nginx".to_string(),
                command: Some("nginx -g daemon off;".to_string()),
                owner: Some("www-data".to_string()),
                cpu_utilization: Some(0.12),
                memory_rss_bytes: Some(65_536.0),
            }],
            systemd_units: vec![
                HostSystemdUnitSnapshot {
                    name: "nginx.service".to_string(),
                    active_state: "active".to_string(),
                },
                HostSystemdUnitSnapshot {
                    name: "broken.service".to_string(),
                    active_state: "failed".to_string(),
                },
            ],
            windows_services: Vec::new(),
            hardware_metrics: Vec::new(),
            extra_resource_attributes: BTreeMap::new(),
        };

        let out = build_host_otlp_metrics(&snapshot);
        // 1 host resource + 1 process resource + 2 systemd unit resources = 4
        assert_eq!(out.resource_count, 4);
        assert!(out.datapoint_count > 25);

        // Active systemd unit emits both active=1 and failed=0.
        let nginx_pts = out.resource_metrics[2]["scopeMetrics"][0]["metrics"][0]["gauge"]
            ["dataPoints"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0);
        assert_eq!(nginx_pts, 2);

        // Failed systemd unit emits only failed=1.
        let broken_pts = out.resource_metrics[3]["scopeMetrics"][0]["metrics"][0]["gauge"]
            ["dataPoints"]
            .as_array()
            .map(Vec::len)
            .unwrap_or(0);
        assert_eq!(broken_pts, 1);
    }
}
