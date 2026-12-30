//! Host readings & infrastructure facts scanner (`HostReadingsScan.ts` and
//! `OtelMetricsIngestService.runBatchHostEnrichment` / `scanHostInfraStatsFromMetrics`).
//!
//! Extracts CPU, memory, swap, fullest filesystem disk & inodes, 15m load average,
//! boot time, failed systemd units, plus host hardware/OS metadata from an OTLP metrics
//! batch and persists them onto the project's `"Host"` PostgreSQL row through the host's
//! heartbeat (`HostService.updateLastSeen`), at most about once a minute: only what a batch
//! says is written, so nothing it omits is cleared.

use crate::discovery::{database_report, Batch, DiscoveredResource};
use crate::inventory::heartbeat::{self, MetadataValue};
use crate::otlp_codec::{
    AnyValue, KeyValue, NumberDataPoint, NumberValue, OtlpMetric, OtlpMetricData, ResourceMetrics,
    ScopeMetrics,
};
use crate::service_resolution::{
    extract_oneuptime_label_names, not_a_host_reason, rum_client_kind_of_resource,
    NonServiceResourceKind, TelemetryPillar, TelemetryServiceResolver,
};
use chrono::{DateTime, Utc};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// How many failed systemd unit names are stored in `"Host"."failedSystemdUnits"`
/// (the exact total count is stored in `"failedSystemdUnitCount"`).
pub const HOST_FAILED_SYSTEMD_UNITS_KEPT: usize = 20;

/// Maximum length for mountpoint and systemd unit name columns.
pub const HOST_READING_NAME_MAX_LENGTH: usize = 500;

/// Host readings extracted from one or more OTLP `ResourceMetrics` for a host.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HostReadings {
    /// Mean `user` + mean `system` share of `system.cpu.utilization` (0..=100).
    pub cpu_percent: Option<f64>,
    /// `used` share of `system.memory.utilization` or `system.memory.usage` (0..=100).
    pub memory_percent: Option<f64>,
    /// `used / (used + free)` share of `system.paging.usage` (0..=100).
    pub swap_percent: Option<f64>,
    /// Fullest mountpoint disk utilization percentage (0..=100).
    pub disk_percent: Option<f64>,
    /// Mountpoint with highest `disk_percent`.
    pub disk_mountpoint: Option<String>,
    /// Fullest mountpoint inode utilization percentage (0..=100).
    pub inodes_percent: Option<f64>,
    /// Mountpoint with highest `inodes_percent`.
    pub inodes_mountpoint: Option<String>,
    /// 15-minute load average (`system.cpu.load_average.15m`).
    pub load_average_15m: Option<f64>,
    /// Host boot timestamp (`datapoint_time - system.uptime`, rounded to whole seconds).
    pub booted_at: Option<DateTime<Utc>>,
    /// Sorted failed systemd unit names (`Some(vec![])` when systemd reported zero failed).
    pub failed_systemd_units: Option<Vec<String>>,
}

/// Hardware/capacity facts extracted from `system.*` / `process.*` metrics.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostInfraStats {
    /// True when the batch carries any `system.*` or `process.*` metric.
    pub has_infra_signal: bool,
    /// Logical CPU count (`system.cpu.logical.count`).
    pub cpu_cores: Option<i32>,
    /// Total memory bytes summed across `system.memory.usage` states.
    pub total_memory_bytes: Option<i64>,
    /// Total process count summed across `system.processes.count` states.
    pub process_count: Option<i32>,
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn clamp_percent(value: f64) -> f64 {
    round2(value.clamp(0.0, 100.0))
}

fn cut_chars(value: &str, max_len: usize) -> String {
    value.trim().chars().take(max_len).collect()
}

fn non_empty_trimmed<'a>(attrs: &'a [KeyValue], key: &str) -> Option<&'a str> {
    attrs.iter().find_map(|kv| match &kv.value {
        AnyValue::String(s) if kv.key == key => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        }
        _ => None,
    })
}

fn attr_as_text(attrs: &[KeyValue], key: &str) -> Option<String> {
    attrs.iter().find_map(|kv| {
        if kv.key != key {
            return None;
        }
        match &kv.value {
            AnyValue::String(s) => Some(s.clone()),
            AnyValue::Int(i) => Some(i.to_string()),
            AnyValue::Double(d) if d.is_finite() => Some(d.to_string()),
            AnyValue::Bool(b) => Some(b.to_string()),
            _ => None,
        }
    })
}

fn string_array_attribute(attrs: &[KeyValue], key: &str) -> Vec<String> {
    let mut out = Vec::new();
    for kv in attrs {
        if kv.key != key {
            continue;
        }
        match &kv.value {
            AnyValue::String(s) => {
                let t = s.trim();
                if !t.is_empty() {
                    out.push(t.to_string());
                }
            }
            AnyValue::Array(items) => {
                for item in items {
                    if let AnyValue::String(s) = item {
                        let t = s.trim();
                        if !t.is_empty() {
                            out.push(t.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Normalizes `host.ip` values into a comma-separated string, dropping blank,
/// loopback, and link-local entries while preserving stable deduplicated order.
pub fn normalize_host_ip_addresses(attrs: &[KeyValue]) -> Option<String> {
    let ips = string_array_attribute(attrs, "host.ip");
    if ips.is_empty() {
        return None;
    }
    let mut kept: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for raw in ips {
        let ip = raw.trim();
        let lower = ip.to_ascii_lowercase();
        if lower.is_empty()
            || lower == "127.0.0.1"
            || lower == "::1"
            || lower.starts_with("127.")
            || lower.starts_with("fe80:")
            || lower.starts_with("169.254.")
        {
            continue;
        }
        if seen.insert(lower) {
            kept.push(ip.to_string());
        }
    }
    if kept.is_empty() {
        None
    } else {
        Some(kept.join(", "))
    }
}

fn number_datapoints(metric: &OtlpMetric) -> &[NumberDataPoint] {
    match &metric.data {
        OtlpMetricData::Gauge(pts) => pts.as_slice(),
        OtlpMetricData::Sum { data_points, .. } => data_points.as_slice(),
        _ => &[],
    }
}

fn finite_dp_value(dp: &NumberDataPoint) -> Option<f64> {
    dp.value.map(|v| v.as_f64()).filter(|v| v.is_finite())
}

fn dp_time_utc(dp: &NumberDataPoint) -> Option<DateTime<Utc>> {
    if dp.time_unix_nano == 0 {
        return None;
    }
    let ms = i64::try_from(dp.time_unix_nano / 1_000_000).ok()?;
    (ms > 0)
        .then(|| DateTime::from_timestamp_millis(ms))
        .flatten()
}

fn mean_of(values: &[f64]) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    let sum: f64 = values.iter().copied().sum();
    Some(sum / (values.len() as f64))
}

fn read_cpu_percent(metric: &OtlpMetric) -> Option<f64> {
    let mut user = Vec::new();
    let mut system = Vec::new();
    for dp in number_datapoints(metric) {
        let Some(v) = finite_dp_value(dp) else {
            continue;
        };
        match attr_as_text(&dp.attributes, "state").as_deref() {
            Some("user") => user.push(v),
            Some("system") => system.push(v),
            _ => {}
        }
    }
    let user_mean = mean_of(&user);
    let system_mean = mean_of(&system);
    if user_mean.is_none() && system_mean.is_none() {
        return None;
    }
    Some(clamp_percent(
        (user_mean.unwrap_or(0.0) + system_mean.unwrap_or(0.0)) * 100.0,
    ))
}

fn read_used_ratio_percent(metric: &OtlpMetric) -> Option<f64> {
    let mut used = Vec::new();
    for dp in number_datapoints(metric) {
        let Some(v) = finite_dp_value(dp) else {
            continue;
        };
        if attr_as_text(&dp.attributes, "state").as_deref() == Some("used") {
            used.push(v);
        }
    }
    mean_of(&used).map(|m| clamp_percent(m * 100.0))
}

fn read_used_share_of_usage(metric: &OtlpMetric, total_states: Option<&[&str]>) -> Option<f64> {
    let mut used = 0.0;
    let mut total = 0.0;
    let mut saw_used = false;
    for dp in number_datapoints(metric) {
        let Some(v) = finite_dp_value(dp) else {
            continue;
        };
        if v < 0.0 {
            continue;
        }
        let state = attr_as_text(&dp.attributes, "state");
        if state.as_deref() == Some("used") {
            used += v;
            saw_used = true;
        }
        let in_total = match total_states {
            None => true,
            Some(allowed) => state.as_deref().is_some_and(|s| allowed.contains(&s)),
        };
        if in_total {
            total += v;
        }
    }
    if !saw_used || total <= 0.0 {
        return None;
    }
    Some(clamp_percent((used / total) * 100.0))
}

fn read_fullest_mount(metric: &OtlpMetric, total_states: &[&str]) -> Option<(String, f64)> {
    let mut by_mount: BTreeMap<String, (f64, f64, bool)> = BTreeMap::new();
    for dp in number_datapoints(metric) {
        let Some(v) = finite_dp_value(dp) else {
            continue;
        };
        if v < 0.0 {
            continue;
        }
        let Some(mount) = attr_as_text(&dp.attributes, "mountpoint").filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(state) = attr_as_text(&dp.attributes, "state").filter(|s| !s.is_empty()) else {
            continue;
        };
        let entry = by_mount.entry(mount).or_insert((0.0, 0.0, false));
        if state == "used" {
            entry.0 += v;
            entry.2 = true;
        }
        if total_states.contains(&state.as_str()) {
            entry.1 += v;
        }
    }

    let mut fullest: Option<(String, f64)> = None;
    for (mount, (used, total, saw_used)) in by_mount {
        if !saw_used || total <= 0.0 {
            continue;
        }
        let pct = clamp_percent((used / total) * 100.0);
        let replace = match &fullest {
            None => true,
            Some((cur_mount, cur_pct)) => pct > *cur_pct || (pct == *cur_pct && mount < *cur_mount),
        };
        if replace {
            fullest = Some((cut_chars(&mount, HOST_READING_NAME_MAX_LENGTH), pct));
        }
    }
    fullest
}

fn read_fullest_mount_from_utilization(metric: &OtlpMetric) -> Option<(String, f64)> {
    let mut fullest: Option<(String, f64)> = None;
    for dp in number_datapoints(metric) {
        let Some(v) = finite_dp_value(dp) else {
            continue;
        };
        let Some(mount) = attr_as_text(&dp.attributes, "mountpoint").filter(|s| !s.is_empty())
        else {
            continue;
        };
        let pct = clamp_percent(v * 100.0);
        let replace = match &fullest {
            None => true,
            Some((cur_mount, cur_pct)) => pct > *cur_pct || (pct == *cur_pct && mount < *cur_mount),
        };
        if replace {
            fullest = Some((cut_chars(&mount, HOST_READING_NAME_MAX_LENGTH), pct));
        }
    }
    fullest
}

fn read_first_dp_value(metric: &OtlpMetric) -> Option<(f64, &NumberDataPoint)> {
    for dp in number_datapoints(metric) {
        if let Some(v) = finite_dp_value(dp) {
            return Some((v, dp));
        }
    }
    None
}

fn is_systemd_unit_failed(metric: &OtlpMetric) -> bool {
    number_datapoints(metric).iter().any(|dp| {
        attr_as_text(&dp.attributes, "systemd.unit.active_state").as_deref() == Some("failed")
            && finite_dp_value(dp).is_some_and(|v| v > 0.0)
    })
}

/// Scans host health readings from a single `ResourceMetrics` entry
/// (matches `Common/Server/Utils/Telemetry/HostReadingsScan.ts::scanHostReadings`).
pub fn scan_host_readings(
    resource_attributes: &[KeyValue],
    scope_metrics: &[ScopeMetrics],
    received_at: DateTime<Utc>,
) -> HostReadings {
    let mut readings = HostReadings::default();
    let mut memory_from_usage: Option<f64> = None;
    let mut disk_from_utilization: Option<(String, f64)> = None;
    let mut saw_unit_state = false;
    let mut unit_failed = false;

    for sm in scope_metrics {
        for metric in &sm.metrics {
            match metric.name.as_str() {
                "system.cpu.utilization" => {
                    if let Some(cpu) = read_cpu_percent(metric) {
                        readings.cpu_percent = Some(cpu);
                    }
                }
                "system.memory.utilization" => {
                    if let Some(mem) = read_used_ratio_percent(metric) {
                        readings.memory_percent = Some(mem);
                    }
                }
                "system.memory.usage" => {
                    memory_from_usage = read_used_share_of_usage(metric, None);
                }
                "system.paging.usage" => {
                    if let Some(swap) = read_used_share_of_usage(metric, Some(&["used", "free"])) {
                        readings.swap_percent = Some(swap);
                    }
                }
                "system.filesystem.usage" => {
                    if let Some((mp, pct)) = read_fullest_mount(metric, &["used", "free"]) {
                        readings.disk_percent = Some(pct);
                        readings.disk_mountpoint = Some(mp);
                    }
                }
                "system.filesystem.utilization" => {
                    disk_from_utilization = read_fullest_mount_from_utilization(metric);
                }
                "system.filesystem.inodes.usage" => {
                    if let Some((mp, pct)) = read_fullest_mount(metric, &["used", "free"]) {
                        readings.inodes_percent = Some(pct);
                        readings.inodes_mountpoint = Some(mp);
                    }
                }
                "system.cpu.load_average.15m" => {
                    if let Some((load, _)) = read_first_dp_value(metric) {
                        if load >= 0.0 {
                            readings.load_average_15m = Some(round2(load));
                        }
                    }
                }
                "system.uptime" => {
                    if let Some((uptime_secs, dp)) = read_first_dp_value(metric) {
                        if uptime_secs >= 0.0 {
                            let at = dp_time_utc(dp).unwrap_or(received_at);
                            let boot_ms = ((at.timestamp_millis() as f64 - uptime_secs * 1000.0)
                                / 1000.0)
                                .round() as i64
                                * 1000;
                            if let Some(dt) = DateTime::from_timestamp_millis(boot_ms) {
                                readings.booted_at = Some(dt);
                            }
                        }
                    }
                }
                "systemd.unit.state" => {
                    saw_unit_state = true;
                    if is_systemd_unit_failed(metric) {
                        unit_failed = true;
                    }
                }
                _ => {}
            }
        }
    }

    if readings.memory_percent.is_none() {
        readings.memory_percent = memory_from_usage;
    }
    if readings.disk_percent.is_none() {
        if let Some((mp, pct)) = disk_from_utilization {
            readings.disk_percent = Some(pct);
            readings.disk_mountpoint = Some(mp);
        }
    }
    if saw_unit_state {
        let unit_name = non_empty_trimmed(resource_attributes, "systemd.unit.name");
        readings.failed_systemd_units = Some(match (unit_failed, unit_name) {
            (true, Some(name)) => vec![cut_chars(name, HOST_READING_NAME_MAX_LENGTH)],
            _ => Vec::new(),
        });
    }

    readings
}

/// Merges two [`HostReadings`] from the same host in one batch (`HostReadingsScan.mergeHostReadings`).
pub fn merge_host_readings(mut into: HostReadings, from: HostReadings) -> HostReadings {
    if into.cpu_percent.is_none() {
        into.cpu_percent = from.cpu_percent;
    }
    if into.memory_percent.is_none() {
        into.memory_percent = from.memory_percent;
    }
    if into.swap_percent.is_none() {
        into.swap_percent = from.swap_percent;
    }
    if into.load_average_15m.is_none() {
        into.load_average_15m = from.load_average_15m;
    }
    if into.booted_at.is_none() {
        into.booted_at = from.booted_at;
    }
    if let Some(pct) = from.disk_percent {
        if into.disk_percent.is_none_or(|cur| pct > cur) {
            into.disk_percent = Some(pct);
            into.disk_mountpoint = from.disk_mountpoint;
        }
    }
    if let Some(pct) = from.inodes_percent {
        if into.inodes_percent.is_none_or(|cur| pct > cur) {
            into.inodes_percent = Some(pct);
            into.inodes_mountpoint = from.inodes_mountpoint;
        }
    }
    if let Some(from_units) = from.failed_systemd_units {
        let mut names: BTreeSet<String> = into
            .failed_systemd_units
            .unwrap_or_default()
            .into_iter()
            .collect();
        names.extend(from_units);
        into.failed_systemd_units = Some(names.into_iter().collect());
    }
    into
}

impl HostReadings {
    /// Returns `true` when at least one reading was populated.
    pub fn has_any(&self) -> bool {
        self.cpu_percent.is_some()
            || self.memory_percent.is_some()
            || self.swap_percent.is_some()
            || self.disk_percent.is_some()
            || self.inodes_percent.is_some()
            || self.load_average_15m.is_some()
            || self.booted_at.is_some()
            || self.failed_systemd_units.is_some()
    }
}

/// Scans capacity facts (`cpuCores`, `totalMemoryBytes`, `processCount`) and whether
/// the batch carries any `system.*`/`process.*` metric (`scanHostInfraStatsFromMetrics`).
pub fn scan_host_infra_stats_from_metrics(scope_metrics: &[ScopeMetrics]) -> HostInfraStats {
    let mut out = HostInfraStats::default();
    for sm in scope_metrics {
        for m in &sm.metrics {
            let lower = m.name.to_ascii_lowercase();
            if lower.starts_with("system.") || lower.starts_with("process.") {
                out.has_infra_signal = true;
            }
            match lower.as_str() {
                "system.cpu.logical.count" => {
                    if let Some((v, _)) = read_first_dp_value(m) {
                        let rounded = v.round() as i64;
                        if let Ok(c) = i32::try_from(rounded) {
                            if c > 0 {
                                out.cpu_cores = Some(c);
                            }
                        }
                    }
                }
                "system.memory.usage" => {
                    let mut sum = 0.0;
                    let mut saw = false;
                    for dp in number_datapoints(m) {
                        if let Some(v) = finite_dp_value(dp) {
                            if v >= 0.0 {
                                sum += v;
                                saw = true;
                            }
                        }
                    }
                    if saw && sum > 0.0 {
                        out.total_memory_bytes = Some(sum.round() as i64);
                    }
                }
                "system.processes.count" => {
                    let mut sum = 0.0;
                    let mut saw = false;
                    for dp in number_datapoints(m) {
                        if let Some(v) = finite_dp_value(dp) {
                            if v >= 0.0 {
                                sum += v;
                                saw = true;
                            }
                        }
                    }
                    if saw {
                        if let Ok(c) = i32::try_from(sum.round() as i64) {
                            out.process_count = Some(c);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    out
}

/// `isDatabaseEngineResourceWithoutHostMetrics`: a block that is a database's own telemetry
/// (`resolveDatabaseServerResource`, with the receiver its scopes name) and no machine's: it
/// carries no `system.*` / `process.*` metrics. Its host.name is the collector's machine's,
/// or the database server's own, so it makes no host.
fn is_database_engine_resource_without_host_metrics(
    resource_attrs: &[KeyValue],
    scope_metrics: &[ScopeMetrics],
    stats: &HostInfraStats,
) -> bool {
    if stats.has_infra_signal {
        return false;
    }
    let batch = Batch::of(TelemetryPillar::Metrics).with_scopes(
        scope_metrics
            .iter()
            .filter_map(|sm| sm.scope.as_ref())
            .map(|scope| scope.name.as_str())
            .filter(|name| !name.is_empty()),
    );
    database_report(resource_attrs, batch).is_some()
}

#[derive(Default)]
struct HostBatchEntry {
    /// `os.type` as the batch's first resource that says it says it.
    os_type: Option<String>,
    /// `os.name`: `Android` makes the host's OS type `android` (`HostOperatingSystem`).
    os_name: Option<String>,
    os_version: Option<String>,
    host_id: Option<String>,
    host_arch: Option<String>,
    host_type: Option<String>,
    host_ip_addresses: Option<String>,
    agent_version: Option<String>,
    cpu_cores: Option<i32>,
    total_memory_bytes: Option<i64>,
    process_count: Option<i32>,
    has_infra_signal: bool,
    labels: BTreeSet<String>,
    readings: HostReadings,
}

impl HostBatchEntry {
    /// The OS type the host keeps (`HostOperatingSystem.getOsType`): `android` when `os.name`
    /// says Android, otherwise `os.type` as it came.
    fn host_os_type(&self) -> Option<String> {
        let os_name = self.os_name.as_deref().unwrap_or("").trim();
        if os_name.eq_ignore_ascii_case("android") {
            return Some("android".to_string());
        }
        self.os_type
            .as_deref()
            .map(str::trim)
            .filter(|os_type| !os_type.is_empty())
            .map(str::to_string)
    }

    /// `HostService.fingerprintExtras`: the SHA-256 of what the batch says of the host, as
    /// `JSON.stringify` writes it, `null` for what it does not say. The process count, the
    /// capacity and the readings are left out: gauges that move on every scrape would make
    /// every batch a change, and the window would never hold.
    fn fingerprint(&self) -> String {
        let text = |value: &Option<String>| {
            value
                .as_deref()
                .and_then(|value| serde_json::to_string(value).ok())
                .unwrap_or_else(|| "null".to_string())
        };
        let fields = [
            ("osType", text(&self.os_type)),
            ("osName", text(&self.os_name)),
            ("osVersion", text(&self.os_version)),
            ("hostId", text(&self.host_id)),
            ("hostArch", text(&self.host_arch)),
            ("hostType", text(&self.host_type)),
            ("hostIpAddresses", text(&self.host_ip_addresses)),
            ("agentVersion", text(&self.agent_version)),
            // What only a resource's own sighting says of its host (`autoDiscoverHost`).
            ("deploymentEnvironment", "null".to_string()),
            ("runtimeName", "null".to_string()),
            ("runtimeVersion", "null".to_string()),
            ("cloudProvider", "null".to_string()),
            ("cloudPlatform", "null".to_string()),
            ("cloudRegion", "null".to_string()),
            ("cloudAccountId", "null".to_string()),
        ];
        let json: Vec<String> = fields
            .iter()
            .map(|(key, value)| format!(r#""{key}":{value}"#))
            .collect();
        hex::encode(Sha256::digest(format!("{{{}}}", json.join(",")).as_bytes()))
    }

    /// What `updateLastSeen` writes of the batch (`metadata`): the host's facts, its capacity
    /// and process count, and its readings with when they were taken (`now`), each only when
    /// the batch says it.
    fn metadata(&self, now: DateTime<Utc>) -> Vec<(&'static str, MetadataValue)> {
        let mut metadata = Vec::new();
        let texts = [
            ("osType", self.host_os_type()),
            ("osVersion", self.os_version.clone()),
            ("hostId", self.host_id.clone()),
            ("hostArch", self.host_arch.clone()),
            ("hostType", self.host_type.clone()),
            ("hostIpAddresses", self.host_ip_addresses.clone()),
        ];
        for (column, value) in texts {
            if let Some(value) = value {
                metadata.push((column, MetadataValue::Text(value)));
            }
        }
        if let Some(cores) = self.cpu_cores {
            metadata.push(("cpuCores", MetadataValue::Integer(cores)));
        }
        if let Some(bytes) = self.total_memory_bytes {
            metadata.push(("totalMemoryBytes", MetadataValue::Bigint(bytes)));
        }
        if let Some(count) = self.process_count {
            metadata.push(("processCount", MetadataValue::Integer(count)));
        }
        if let Some(version) = &self.agent_version {
            metadata.push(("agentVersion", MetadataValue::Text(version.clone())));
        }
        // `toHostReadingColumns`: only what was read, a mountpoint with its percent.
        let readings = &self.readings;
        if !readings.has_any() {
            return metadata;
        }
        let numbers = [
            ("latestCpuPercent", readings.cpu_percent),
            ("latestMemoryPercent", readings.memory_percent),
            ("latestSwapPercent", readings.swap_percent),
        ];
        for (column, value) in numbers {
            if let Some(value) = value {
                metadata.push((column, MetadataValue::Number(value)));
            }
        }
        let fullest = [
            (
                ("latestDiskPercent", readings.disk_percent),
                ("latestDiskMountpoint", &readings.disk_mountpoint),
            ),
            (
                ("latestInodesPercent", readings.inodes_percent),
                ("latestInodesMountpoint", &readings.inodes_mountpoint),
            ),
        ];
        for ((column, percent), (mountpoint_column, mountpoint)) in fullest {
            if let Some(percent) = percent {
                metadata.push((column, MetadataValue::Number(percent)));
                if let Some(mountpoint) = mountpoint {
                    metadata.push((mountpoint_column, MetadataValue::Text(mountpoint.clone())));
                }
            }
        }
        if let Some(load) = readings.load_average_15m {
            metadata.push(("latestLoadAverage15m", MetadataValue::Number(load)));
        }
        if let Some(booted_at) = readings.booted_at {
            metadata.push(("bootedAt", MetadataValue::Timestamp(booted_at)));
        }
        if let Some(units) = &readings.failed_systemd_units {
            metadata.push((
                "failedSystemdUnitCount",
                heartbeat::count_value(units.len()),
            ));
            let kept = units
                .iter()
                .take(HOST_FAILED_SYSTEMD_UNITS_KEPT)
                .cloned()
                .map(serde_json::Value::String)
                .collect();
            metadata.push((
                "failedSystemdUnits",
                MetadataValue::Json(serde_json::Value::Array(kept)),
            ));
        }
        metadata.push(("readingsUpdatedAt", MetadataValue::Timestamp(now)));
        metadata
    }
}

/// `oneuptime.host.heartbeat`: what says when a host's collector was heard, so that a page
/// and a monitor can tell a host that is down from one that has nothing to say.
pub const HOST_HEARTBEAT_METRIC: &str = "oneuptime.host.heartbeat";

/// Its description in the metric catalogue.
const HOST_HEARTBEAT_DESCRIPTION: &str = "Synthetic heartbeat emitted by OneUptime each time the host's OTel collector ships a metric batch. Use `count > 0` over a window to detect host up/down.";

/// `HEARTBEAT_MAX_BACKDATE_MS`: a heartbeat is dated by the batch's own readings, but no
/// further back than this from when the batch arrived: a host whose clock is behind is up all
/// the same.
const HEARTBEAT_MAX_BACKDATE: chrono::Duration = chrono::Duration::minutes(2);

/// When a metrics batch reached OneUptime (`OtelMetricsIngestService.getBatchArrivalUnixNano`):
/// the ingest endpoint's stamp (`received_at`), or `now` when the batch carries none or an
/// invalid non-positive timestamp. Never later than `now`, in case the ingest endpoint's clock
/// ran slightly ahead of the processing worker's clock.
pub fn batch_arrival_time(received_at: Option<DateTime<Utc>>, now: DateTime<Utc>) -> DateTime<Utc> {
    match received_at {
        Some(arrived) if arrived.timestamp_millis() > 0 => arrived.min(now),
        _ => now,
    }
}

/// The heartbeats of a request's hosts: one each, dated by the latest reading the request
/// holds of the host.
#[derive(Debug, Default)]
pub struct HostHeartbeats {
    latest_readings: std::collections::HashMap<String, u64>,
    beaten: std::collections::HashSet<String>,
}

impl HostHeartbeats {
    /// Reads when each host's readings were taken.
    pub fn of(resource_metrics: &[ResourceMetrics]) -> Self {
        let mut heartbeats = Self::default();
        for received in resource_metrics {
            let attributes = crate::inventory::attributes_of(received);
            let Some(host) = crate::discovery::container_host_name(attributes) else {
                continue;
            };
            let latest = received
                .scope_metrics
                .iter()
                .flat_map(|scope| &scope.metrics)
                .flat_map(|metric| metric.data.times_unix_nano())
                .max()
                .unwrap_or_default();
            let kept = heartbeats
                .latest_readings
                .entry(host.to_string())
                .or_default();
            *kept = latest.max(*kept);
        }
        heartbeats
    }

    /// The heartbeat of the host a resource names, once a request, clamped to when the batch
    /// arrived (`arrival`); none for a resource that names no host.
    pub fn beat(&mut self, attributes: &[KeyValue], arrival: DateTime<Utc>) -> Option<OtlpMetric> {
        let host = crate::discovery::container_host_name(attributes)?;
        if !self.beaten.insert(host.to_string()) {
            return None;
        }
        let nanos = |at: DateTime<Utc>| {
            at.timestamp_nanos_opt()
                .and_then(|nanos| u64::try_from(nanos).ok())
                .unwrap_or_default()
        };
        let arrived = nanos(arrival);
        let taken = self
            .latest_readings
            .get(host)
            .copied()
            .filter(|taken| *taken > 0)
            .unwrap_or(arrived);
        Some(OtlpMetric {
            name: HOST_HEARTBEAT_METRIC.to_string(),
            description: HOST_HEARTBEAT_DESCRIPTION.to_string(),
            unit: "1".to_string(),
            data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                value: Some(NumberValue::Int(1)),
                time_unix_nano: taken.clamp(nanos(arrival - HEARTBEAT_MAX_BACKDATE), arrived),
                ..NumberDataPoint::default()
            }]),
        })
    }
}

/// Walks an OTLP metrics batch once per host, creates/finds `"Host"` rows (respecting
/// Node's phantom-host gates), and writes what the batch says of each host: its facts, its
/// capacity, its process count and its latest readings (`OtelMetricsIngestService.
/// runBatchHostEnrichment`). Each host's row is written through `HostService.updateLastSeen`'s
/// heartbeat ([`heartbeat::HOST`]): seen alive at most about once a minute across every ingest
/// process, and what the batch says at most once a window too, so a host costs one write a
/// minute or so however many batches name it, and its readings refresh as often as the Host
/// page says. What only a resource's own sighting says of its host (its environment, runtime
/// and cloud) is written there, as Node's `autoDiscoverHost` wrote it.
pub async fn run_batch_host_enrichment(
    pool: &PgPool,
    resolver: &TelemetryServiceResolver,
    project_id: &str,
    resource_metrics: &[ResourceMetrics],
    received_at: DateTime<Utc>,
) {
    let mut aggregator: HashMap<String, HostBatchEntry> = HashMap::new();

    for rm in resource_metrics {
        let attrs = rm
            .resource
            .as_ref()
            .map_or(&[][..], |r| r.attributes.as_slice());
        let Some(host_name) = non_empty_trimmed(attrs, "host.name") else {
            continue;
        };
        if not_a_host_reason(attrs).is_some() {
            continue;
        }
        if rum_client_kind_of_resource(attrs).is_some() {
            continue;
        }
        let stats = scan_host_infra_stats_from_metrics(&rm.scope_metrics);
        if is_database_engine_resource_without_host_metrics(attrs, &rm.scope_metrics, &stats) {
            continue;
        }

        let entry = aggregator.entry(host_name.to_string()).or_default();
        let batch_readings = scan_host_readings(attrs, &rm.scope_metrics, received_at);
        entry.readings = merge_host_readings(std::mem::take(&mut entry.readings), batch_readings);
        for lbl in extract_oneuptime_label_names(attrs) {
            entry.labels.insert(lbl);
        }

        if entry.os_type.is_none() {
            entry.os_type = non_empty_trimmed(attrs, "os.type").map(|v| cut_chars(v, 100));
        }
        if entry.os_name.is_none() {
            entry.os_name = non_empty_trimmed(attrs, "os.name").map(|v| cut_chars(v, 100));
        }
        if entry.os_version.is_none() {
            entry.os_version = non_empty_trimmed(attrs, "os.description")
                .or_else(|| non_empty_trimmed(attrs, "os.version"))
                .map(|v| cut_chars(v, 500));
        }
        if entry.host_id.is_none() {
            entry.host_id = non_empty_trimmed(attrs, "host.id").map(|v| cut_chars(v, 100));
        }
        if entry.host_arch.is_none() {
            entry.host_arch = non_empty_trimmed(attrs, "host.arch").map(|v| cut_chars(v, 100));
        }
        if entry.host_type.is_none() {
            entry.host_type = non_empty_trimmed(attrs, "host.type").map(|v| cut_chars(v, 100));
        }
        if entry.host_ip_addresses.is_none() {
            entry.host_ip_addresses = normalize_host_ip_addresses(attrs);
        }
        if entry.agent_version.is_none() {
            entry.agent_version =
                non_empty_trimmed(attrs, "oneuptime.agent.version").map(|v| cut_chars(v, 100));
        }

        if stats.has_infra_signal {
            entry.has_infra_signal = true;
        }
        if entry.cpu_cores.is_none() {
            entry.cpu_cores = stats.cpu_cores;
        }
        if entry.total_memory_bytes.is_none() {
            entry.total_memory_bytes = stats.total_memory_bytes;
        }
        if entry.process_count.is_none() {
            entry.process_count = stats.process_count;
        }
    }

    for (host_name, entry) in aggregator {
        // Phantom-host gate: a host is written only when the batch carries a real host signal
        // of it - its `os.type`, or any `system.*` / `process.*` metric.
        if entry.os_type.is_none() && !entry.has_infra_signal {
            continue;
        }

        let mut host = DiscoveredResource::new(NonServiceResourceKind::Host, host_name.as_str());
        host.facts = [
            ("osType", entry.host_os_type()),
            ("osVersion", entry.os_version.clone()),
            ("hostId", entry.host_id.clone()),
            ("hostType", entry.host_type.clone()),
            ("agentVersion", entry.agent_version.clone()),
        ]
        .into_iter()
        .filter_map(|(column, value)| Some((column, value?)))
        .collect();
        let Some(res) = resolver
            .resolve_or_discover_resource(project_id, &host)
            .await
        else {
            continue;
        };

        heartbeat::write_heartbeat(
            pool,
            &heartbeat::HOST,
            &res.service_id,
            &entry.metadata(Utc::now()),
            &entry.fingerprint(),
        )
        .await;

        if !entry.labels.is_empty() {
            let labels_vec: Vec<String> = entry.labels.into_iter().collect();
            resolver
                .touch_discovered_resource_labels(
                    project_id,
                    NonServiceResourceKind::Host,
                    &res.service_id,
                    &labels_vec,
                )
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{InstrumentationScope, OtlpResource};
    use crate::service_resolution::PgTelemetryServiceStore;
    use ou_cache::LocalCacheBackend;
    use ou_model_hooks::resource_rules::testing::seed;
    use std::sync::Arc;
    use uuid::Uuid;

    fn kv(k: &str, v: &str) -> KeyValue {
        KeyValue {
            key: k.to_string(),
            value: AnyValue::String(v.to_string()),
        }
    }

    fn dp(val: f64, pairs: &[(&str, &str)], time_ns: u64) -> NumberDataPoint {
        NumberDataPoint {
            attributes: pairs.iter().map(|(k, v)| kv(k, v)).collect(),
            time_unix_nano: time_ns,
            value: Some(NumberValue::Double(val)),
            ..NumberDataPoint::default()
        }
    }

    fn gauge(name: &str, pts: Vec<NumberDataPoint>) -> OtlpMetric {
        OtlpMetric {
            name: name.to_string(),
            description: String::new(),
            unit: String::new(),
            data: OtlpMetricData::Gauge(pts),
        }
    }

    #[test]
    fn host_readings_ips_merge_infra_stats_and_heartbeats_cover_all_branches() {
        // IP normalization filters loopback/link-local and deduplicates.
        assert_eq!(normalize_host_ip_addresses(&[]), None);
        assert_eq!(
            normalize_host_ip_addresses(&[kv("host.ip", "127.0.0.1"), kv("host.ip", "::1")]),
            None
        );
        let ip_attrs = [
            KeyValue {
                key: "host.ip".to_string(),
                value: AnyValue::Array(vec![
                    AnyValue::String("10.0.0.5".to_string()),
                    AnyValue::String("fe80::1".to_string()),
                    AnyValue::String("169.254.1.2".to_string()),
                    AnyValue::String("10.0.0.5".to_string()),
                    AnyValue::String("192.168.1.10".to_string()),
                    AnyValue::Int(1),
                ]),
            },
            kv("host.ip", "127.0.0.2"),
        ];
        assert_eq!(
            normalize_host_ip_addresses(&ip_attrs).as_deref(),
            Some("10.0.0.5, 192.168.1.10")
        );

        let now = Utc::now();
        let now_ns = u64::try_from(now.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0);
        let sm = vec![ScopeMetrics {
            scope: None,
            metrics: vec![
                gauge(
                    "system.cpu.utilization",
                    vec![
                        dp(0.3, &[("state", "user")], now_ns),
                        dp(0.1, &[("state", "system")], now_ns),
                        dp(0.6, &[("state", "idle")], now_ns),
                    ],
                ),
                gauge(
                    "system.memory.usage",
                    vec![
                        dp(300.0, &[("state", "used")], now_ns),
                        dp(700.0, &[("state", "free")], now_ns),
                        dp(-1.0, &[("state", "bad")], now_ns),
                    ],
                ),
                gauge(
                    "system.paging.usage",
                    vec![
                        dp(25.0, &[("state", "used")], now_ns),
                        dp(75.0, &[("state", "free")], now_ns),
                    ],
                ),
                gauge(
                    "system.filesystem.utilization",
                    vec![
                        dp(0.4, &[("mountpoint", "/var")], now_ns),
                        dp(0.8, &[("mountpoint", "/data")], now_ns),
                        dp(0.8, &[("mountpoint", "/app")], now_ns),
                    ],
                ),
                gauge(
                    "system.filesystem.inodes.usage",
                    vec![
                        dp(60.0, &[("mountpoint", "/"), ("state", "used")], now_ns),
                        dp(40.0, &[("mountpoint", "/"), ("state", "free")], now_ns),
                    ],
                ),
                gauge("system.cpu.load_average.15m", vec![dp(2.345, &[], now_ns)]),
                gauge("system.uptime", vec![dp(3600.0, &[], now_ns)]),
                gauge("system.cpu.logical.count", vec![dp(8.0, &[], now_ns)]),
                gauge(
                    "system.processes.count",
                    vec![dp(120.0, &[("status", "running")], now_ns)],
                ),
                gauge(
                    "systemd.unit.state",
                    vec![dp(1.0, &[("systemd.unit.active_state", "failed")], now_ns)],
                ),
            ],
            schema_url: String::new(),
        }];

        let r1 = scan_host_readings(&[kv("systemd.unit.name", "nginx.service")], &sm, now);
        assert!(r1.has_any());
        assert_eq!(r1.cpu_percent, Some(40.0));
        assert_eq!(r1.memory_percent, Some(30.0));
        assert_eq!(r1.swap_percent, Some(25.0));
        assert_eq!(r1.disk_percent, Some(80.0));
        assert_eq!(r1.disk_mountpoint.as_deref(), Some("/app"));
        assert_eq!(r1.inodes_percent, Some(60.0));
        assert_eq!(r1.load_average_15m, Some(2.35));
        assert!(r1.booted_at.is_some());
        assert_eq!(
            r1.failed_systemd_units,
            Some(vec!["nginx.service".to_string()])
        );

        // Utilization & filesystem usage precedence + merge_host_readings.
        let sm2 = vec![ScopeMetrics {
            scope: None,
            metrics: vec![
                gauge(
                    "system.memory.utilization",
                    vec![dp(0.55, &[("state", "used")], 0)],
                ),
                gauge(
                    "system.filesystem.usage",
                    vec![
                        dp(90.0, &[("mountpoint", "/mnt"), ("state", "used")], 0),
                        dp(10.0, &[("mountpoint", "/mnt"), ("state", "free")], 0),
                    ],
                ),
                gauge(
                    "systemd.unit.state",
                    vec![dp(1.0, &[("systemd.unit.active_state", "failed")], 0)],
                ),
            ],
            schema_url: String::new(),
        }];
        let r2 = scan_host_readings(&[kv("systemd.unit.name", "redis.service")], &sm2, now);
        assert_eq!(r2.memory_percent, Some(55.0));
        assert_eq!(r2.disk_percent, Some(90.0));
        let merged = merge_host_readings(HostReadings::default(), r1.clone());
        let merged = merge_host_readings(merged, r2);
        assert_eq!(merged.disk_percent, Some(90.0));
        assert_eq!(
            merged.failed_systemd_units,
            Some(vec![
                "nginx.service".to_string(),
                "redis.service".to_string()
            ])
        );

        let stats = scan_host_infra_stats_from_metrics(&sm);
        assert!(stats.has_infra_signal);
        assert_eq!(stats.cpu_cores, Some(8));
        assert_eq!(stats.total_memory_bytes, Some(1000));
        assert_eq!(stats.process_count, Some(120));

        // Heartbeats emit once per host.
        let rm = ResourceMetrics {
            resource: Some(OtlpResource {
                attributes: vec![kv("host.name", "web-01")],
                dropped_attributes_count: 0,
            }),
            scope_metrics: sm,
            schema_url: String::new(),
        };
        let mut hb = HostHeartbeats::of(&[rm]);
        assert!(hb.beat(&[kv("host.name", "web-01")], now).is_some());
        assert!(hb.beat(&[kv("host.name", "web-01")], now).is_none());
        assert!(hb.beat(&[], now).is_none());
    }

    #[test]
    fn batch_arrival_time_and_host_heartbeat_clamp_to_arrival_not_worker_clock() {
        let now = Utc::now();
        let ten_min_ago = now - chrono::Duration::minutes(10);
        let future = now + chrono::Duration::seconds(45);
        let epoch_zero = DateTime::<Utc>::UNIX_EPOCH;
        let before_epoch = DateTime::<Utc>::UNIX_EPOCH - chrono::Duration::seconds(1);

        assert_eq!(batch_arrival_time(None, now), now);
        assert_eq!(batch_arrival_time(Some(epoch_zero), now), now);
        assert_eq!(batch_arrival_time(Some(before_epoch), now), now);
        assert_eq!(batch_arrival_time(Some(future), now), now);
        assert_eq!(batch_arrival_time(Some(ten_min_ago), now), ten_min_ago);

        let to_ns = |at: DateTime<Utc>| {
            at.timestamp_nanos_opt()
                .and_then(|n| u64::try_from(n).ok())
                .unwrap_or_default()
        };
        let beat_time = |reading_ns: u64, arrival: DateTime<Utc>| -> Option<u64> {
            let rm = ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![kv("host.name", "web-backlog")],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: None,
                    metrics: vec![gauge(
                        "system.cpu.utilization",
                        vec![dp(0.4, &[], reading_ns)],
                    )],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            };
            let mut hb = HostHeartbeats::of(&[rm]);
            match hb.beat(&[kv("host.name", "web-backlog")], arrival)?.data {
                OtlpMetricData::Gauge(points) => points.first().map(|pt| pt.time_unix_nano),
                _ => None,
            }
        };

        // Reading taken 15s before arrival lands at that reading, not worker's `now`.
        let scraped = ten_min_ago - chrono::Duration::seconds(15);
        assert_eq!(beat_time(to_ns(scraped), ten_min_ago), Some(to_ns(scraped)));

        // Behind-skewed host clock is floored at `arrival - HEARTBEAT_MAX_BACKDATE`.
        let way_behind = ten_min_ago - chrono::Duration::minutes(8);
        assert_eq!(
            beat_time(to_ns(way_behind), ten_min_ago),
            Some(to_ns(ten_min_ago - HEARTBEAT_MAX_BACKDATE))
        );

        // Future-skewed host clock is clamped to `arrival`.
        let ahead_of_arrival = ten_min_ago + chrono::Duration::minutes(1);
        assert_eq!(
            beat_time(to_ns(ahead_of_arrival), ten_min_ago),
            Some(to_ns(ten_min_ago))
        );

        // Missing/zero datapoint timestamp stamps `arrival`.
        assert_eq!(beat_time(0, ten_min_ago), Some(to_ns(ten_min_ago)));
    }

    #[tokio::test]
    async fn run_batch_host_enrichment_discovers_host_and_writes_readings_on_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let now = Utc::now();
        let now_ns = u64::try_from(now.timestamp_nanos_opt().unwrap_or(0)).unwrap_or(0);
        let resolver = TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(pool.clone())),
            Arc::new(LocalCacheBackend::new(128)),
        );

        let batch = vec![
            // No host.name -> skipped.
            ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![kv("os.type", "linux")],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![],
                schema_url: String::new(),
            },
            // Phantom host (no os.type and no system.* metrics) -> skipped.
            ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![kv("host.name", "phantom-host")],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![],
                schema_url: String::new(),
            },
            // DB engine without host metrics -> skipped.
            ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![kv("host.name", "db-only"), kv("db.system", "postgresql")],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: Some(InstrumentationScope {
                        name: "github.com/open-telemetry/opentelemetry-collector-contrib/receiver/postgresqlreceiver".to_string(),
                        ..InstrumentationScope::default()
                    }),
                    metrics: vec![gauge("postgresql.commits", vec![dp(5.0, &[], now_ns)])],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            },
            // Real host with full facts, infra metrics, readings, and labels.
            ResourceMetrics {
                resource: Some(OtlpResource {
                    attributes: vec![
                        kv("host.name", "prod-web-01"),
                        kv("os.type", "linux"),
                        kv("os.name", "Android"),
                        kv("os.description", "Android 15"),
                        kv("host.id", "h-123"),
                        kv("host.arch", "arm64"),
                        kv("host.type", "mobile"),
                        kv("host.ip", "10.1.2.3"),
                        kv("oneuptime.agent.version", "1.2.3"),
                        kv("oneuptime.labels", "prod"),
                        kv("systemd.unit.name", "app.service"),
                    ],
                    dropped_attributes_count: 0,
                }),
                scope_metrics: vec![ScopeMetrics {
                    scope: None,
                    metrics: vec![
                        gauge(
                            "system.cpu.utilization",
                            vec![dp(0.45, &[("state", "user")], now_ns)],
                        ),
                        gauge("system.cpu.logical.count", vec![dp(4.0, &[], now_ns)]),
                        gauge(
                            "system.memory.usage",
                            vec![
                                dp(500.0, &[("state", "used")], now_ns),
                                dp(500.0, &[("state", "free")], now_ns),
                            ],
                        ),
                        gauge(
                            "system.processes.count",
                            vec![dp(42.0, &[("status", "running")], now_ns)],
                        ),
                        gauge(
                            "system.filesystem.usage",
                            vec![
                                dp(80.0, &[("mountpoint", "/"), ("state", "used")], now_ns),
                                dp(20.0, &[("mountpoint", "/"), ("state", "free")], now_ns),
                            ],
                        ),
                        gauge(
                            "system.filesystem.inodes.usage",
                            vec![
                                dp(30.0, &[("mountpoint", "/"), ("state", "used")], now_ns),
                                dp(70.0, &[("mountpoint", "/"), ("state", "free")], now_ns),
                            ],
                        ),
                        gauge("system.cpu.load_average.15m", vec![dp(1.5, &[], now_ns)]),
                        gauge("system.uptime", vec![dp(600.0, &[], now_ns)]),
                        gauge(
                            "systemd.unit.state",
                            vec![dp(1.0, &[("systemd.unit.active_state", "failed")], now_ns)],
                        ),
                    ],
                    schema_url: String::new(),
                }],
                schema_url: String::new(),
            },
        ];

        seed(
            &pool,
            &project_id.to_string(),
            "Project",
            serde_json::json!({ "_id": project_id, "name": "Hosts", "slug": "hosts" }),
        )
        .await?;

        run_batch_host_enrichment(&pool, &resolver, &project_id.to_string(), &batch, now).await;

        let os_type: Option<String> = sqlx::query_scalar(
            r#"SELECT "osType" FROM "Host" WHERE "projectId" = $1 AND "name" = 'prod-web-01'"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(os_type.as_deref(), Some("android"));
        Ok(())
    }
}
