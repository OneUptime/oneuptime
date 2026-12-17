//! Single source of truth for `oneuptime.monitor.*` and `custom.monitor.*` metric names
//! and ClickHouse `MetricItemV3` point extraction (`#14430` Finding 1, matching Node's
//! `MonitorMetricUtil.ts` and `CapturedMetricAttributeUtil.ts`).
//!
//! Both the writer (called in `evaluator.rs` BEFORE judging criteria) and the reader
//! (`history.rs::metric_name_for_filter`) import metric names from this module so
//! written series and over-time criteria queries can never drift apart.

use crate::criteria::{date_at, minutes_between};
use crate::criteria_types::{compute_disk_usage_percent, monitor_type};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Shared `oneuptime.monitor.*` metric names.
pub mod names {
    pub const ONLINE: &str = "oneuptime.monitor.online";
    pub const RESPONSE_TIME: &str = "oneuptime.monitor.response.time";
    pub const RESPONSE_STATUS_CODE: &str = "oneuptime.monitor.response.status.code";
    pub const EXECUTION_TIME: &str = "oneuptime.monitor.execution.time";

    // HTTP phase timings
    pub const HTTP_DNS_LOOKUP_TIME: &str = "oneuptime.monitor.http.dns.lookup.time";
    pub const HTTP_TCP_CONNECT_TIME: &str = "oneuptime.monitor.http.tcp.connect.time";
    pub const HTTP_TLS_HANDSHAKE_TIME: &str = "oneuptime.monitor.http.tls.handshake.time";
    pub const HTTP_TIME_TO_FIRST_BYTE: &str = "oneuptime.monitor.http.time.to.first.byte";
    pub const HTTP_DOWNLOAD_TIME: &str = "oneuptime.monitor.http.download.time";

    // Port timings
    pub const PORT_DNS_LOOKUP_TIME: &str = "oneuptime.monitor.port.dns.lookup.time";
    pub const PORT_TCP_CONNECT_TIME: &str = "oneuptime.monitor.port.tcp.connect.time";

    // Ping / ICMP
    pub const PING_PACKET_LOSS_PERCENT: &str = "oneuptime.monitor.ping.packet.loss.percent";
    pub const PING_JITTER: &str = "oneuptime.monitor.ping.jitter";
    pub const PING_REACHABLE: &str = "oneuptime.monitor.ping.reachable";
    pub const PING_ROUND_TRIP_TIME: &str = "oneuptime.monitor.ping.round.trip.time";

    // SSL & DNS
    pub const SSL_CERT_EXPIRES_IN_DAYS: &str = "oneuptime.monitor.ssl.certificate.expires.in.days";
    pub const DNS_ANSWER_FINGERPRINT: &str = "oneuptime.monitor.dns.answer.fingerprint";

    // NTP
    pub const NTP_CLOCK_OFFSET: &str = "oneuptime.monitor.ntp.clock.offset";
    pub const NTP_STRATUM: &str = "oneuptime.monitor.ntp.stratum";
    pub const NTP_SYNCHRONIZED: &str = "oneuptime.monitor.ntp.synchronized";
    pub const NTP_ROOT_DISPERSION: &str = "oneuptime.monitor.ntp.root.dispersion";

    // Server / host infrastructure
    pub const CPU_USAGE_PERCENT: &str = "oneuptime.monitor.cpu.usage.percent";
    pub const CPU_TIME_USER_PERCENT: &str = "oneuptime.monitor.cpu.time.user.percent";
    pub const CPU_TIME_SYSTEM_PERCENT: &str = "oneuptime.monitor.cpu.time.system.percent";
    pub const CPU_TIME_IOWAIT_PERCENT: &str = "oneuptime.monitor.cpu.time.iowait.percent";
    pub const CPU_TIME_IDLE_PERCENT: &str = "oneuptime.monitor.cpu.time.idle.percent";
    pub const CPU_TIME_STEAL_PERCENT: &str = "oneuptime.monitor.cpu.time.steal.percent";

    pub const MEMORY_USAGE_PERCENT: &str = "oneuptime.monitor.memory.usage.percent";
    pub const MEMORY_SWAP_USAGE_PERCENT: &str = "oneuptime.monitor.memory.swap.usage.percent";
    pub const MEMORY_AVAILABLE_BYTES: &str = "oneuptime.monitor.memory.available.bytes";

    pub const DISK_USAGE_PERCENT: &str = "oneuptime.monitor.disk.usage.percent";
    pub const DISK_IO_READ_BYTES_TOTAL: &str = "oneuptime.monitor.disk.io.read.bytes.total";
    pub const DISK_IO_WRITE_BYTES_TOTAL: &str = "oneuptime.monitor.disk.io.write.bytes.total";
    pub const DISK_IO_READ_OPS_TOTAL: &str = "oneuptime.monitor.disk.io.read.ops.total";
    pub const DISK_IO_WRITE_OPS_TOTAL: &str = "oneuptime.monitor.disk.io.write.ops.total";

    pub const LOAD_AVG_1MIN: &str = "oneuptime.monitor.load.avg.1min";
    pub const LOAD_AVG_5MIN: &str = "oneuptime.monitor.load.avg.5min";
    pub const LOAD_AVG_15MIN: &str = "oneuptime.monitor.load.avg.15min";

    pub const NETWORK_BYTES_RECEIVED_TOTAL: &str = "oneuptime.monitor.network.bytes.received.total";
    pub const NETWORK_BYTES_SENT_TOTAL: &str = "oneuptime.monitor.network.bytes.sent.total";
    pub const NETWORK_PACKETS_RECEIVED_TOTAL: &str =
        "oneuptime.monitor.network.packets.received.total";
    pub const NETWORK_PACKETS_SENT_TOTAL: &str = "oneuptime.monitor.network.packets.sent.total";
    pub const NETWORK_ERRORS_IN: &str = "oneuptime.monitor.network.errors.in";
    pub const NETWORK_ERRORS_OUT: &str = "oneuptime.monitor.network.errors.out";
    pub const NETWORK_CONNECTIONS_ESTABLISHED: &str =
        "oneuptime.monitor.network.connections.established";
    pub const NETWORK_CONNECTIONS_LISTEN: &str = "oneuptime.monitor.network.connections.listen";

    pub const HOST_UPTIME_SECONDS: &str = "oneuptime.monitor.host.uptime.seconds";
    pub const PROCESS_COUNT_TOTAL: &str = "oneuptime.monitor.process.count.total";

    // SNMP / Network Device
    pub const SNMP_INTERFACE_OPER_STATUS: &str = "oneuptime.monitor.snmp.interface.oper.status";
    pub const SNMP_INTERFACE_IN_BPS: &str = "oneuptime.monitor.snmp.interface.in.bits.per.second";
    pub const SNMP_INTERFACE_OUT_BPS: &str = "oneuptime.monitor.snmp.interface.out.bits.per.second";
    pub const SNMP_INTERFACE_UTILIZATION: &str =
        "oneuptime.monitor.snmp.interface.utilization.percent";
    pub const SNMP_INTERFACE_ERRORS: &str = "oneuptime.monitor.snmp.interface.errors.per.second";
    pub const SNMP_INTERFACE_FC_PER_SECOND: &str =
        "oneuptime.monitor.snmp.interface.fibre.channel.per.second";
    pub const SNMP_OID_VALUE: &str = "oneuptime.monitor.snmp.oid.value";
    pub const SNMP_TABLE_VALUE: &str = "oneuptime.monitor.snmp.table.value";
    pub const SNMP_TRANSCEIVER_TEMPERATURE: &str = "oneuptime.monitor.snmp.transceiver.temperature";
    pub const SNMP_TRANSCEIVER_VOLTAGE: &str = "oneuptime.monitor.snmp.transceiver.voltage";
    pub const SNMP_TRANSCEIVER_BIAS_CURRENT: &str =
        "oneuptime.monitor.snmp.transceiver.bias.current";
    pub const SNMP_TRANSCEIVER_TX_POWER: &str = "oneuptime.monitor.snmp.transceiver.tx.power";
    pub const SNMP_TRANSCEIVER_RX_POWER: &str = "oneuptime.monitor.snmp.transceiver.rx.power";

    // Probe Status
    pub const PROBES_CONNECTED: &str = "oneuptime.monitor.probes.connected";
    pub const PROBES_DISCONNECTED: &str = "oneuptime.monitor.probes.disconnected";
    pub const PROBES_BEHIND: &str = "oneuptime.monitor.probes.behind";

    /// Prefix for user script `oneuptime.captureMetric()` metrics.
    pub const CUSTOM_METRIC_PREFIX: &str = "custom.monitor.";
}

const MAX_CAPTURED_METRICS_PER_CHECK: usize = 100;
const MAX_CAPTURED_METRIC_ATTRIBUTES: usize = 50;
const MAX_CAPTURED_ATTR_KEY_LEN: usize = 200;
const MAX_CAPTURED_ATTR_VAL_LEN: usize = 1000;
const MAX_INTERFACE_METRIC_SERIES: usize = 200;
const MAX_OID_METRIC_SERIES: usize = 200;
const MAX_DNS_ANSWER_LEN: usize = 1000;

const RESERVED_CUSTOM_ATTR_KEYS: &[&str] = &[
    "monitorId",
    "projectId",
    "monitorName",
    "probeName",
    "probeId",
    "monitorStepId",
    "isCustomMetric",
    "service.name",
    "service.id",
    "host.name",
    "host.id",
    "k8s.cluster.name",
    "k8s.namespace.name",
    "k8s.node.name",
    "k8s.pod.name",
    "container.name",
    "container.id",
    "networkDeviceId",
];

/// A single metric point to be written to ClickHouse `MetricItemV3` (or an in-memory series reader).
#[derive(Debug, Clone, PartialEq)]
pub struct MonitorMetricPoint {
    pub project_id: Uuid,
    pub primary_entity_id: Uuid,
    pub primary_entity_type: &'static str,
    pub name: String,
    pub point_type: &'static str,
    pub time: DateTime<Utc>,
    pub value: f64,
    pub attributes: BTreeMap<String, String>,
    pub monitor_step_id: Option<String>,
    pub retention_days: i64,
}

fn finite_f64(val: Option<&Value>) -> Option<f64> {
    val.and_then(|v| {
        v.as_f64()
            .or_else(|| v.as_i64().map(|i| i as f64))
            .or_else(|| v.as_u64().map(|u| u as f64))
    })
    .filter(|v| v.is_finite())
}

fn positive_f64(val: Option<&Value>) -> Option<f64> {
    finite_f64(val).filter(|&v| v > 0.0)
}

#[allow(clippy::too_many_arguments)]
fn push_point(
    out: &mut Vec<MonitorMetricPoint>,
    project_id: Uuid,
    primary_entity_id: Uuid,
    primary_entity_type: &'static str,
    name: impl Into<String>,
    point_type: &'static str,
    time: DateTime<Utc>,
    value: f64,
    base_attrs: &BTreeMap<String, String>,
    extra_attrs: &[(&str, String)],
    step_id: Option<&str>,
    retention_days: i64,
) {
    if !value.is_finite() {
        return;
    }
    let mut attributes = base_attrs.clone();
    for (k, v) in extra_attrs {
        if !v.is_empty() {
            attributes.insert((*k).to_string(), v.clone());
        }
    }
    let clean_step = step_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if let Some(ref sid) = clean_step {
        attributes.insert("monitorStepId".to_string(), sid.clone());
    }
    out.push(MonitorMetricPoint {
        project_id,
        primary_entity_id,
        primary_entity_type,
        name: name.into(),
        point_type,
        time,
        value,
        attributes,
        monitor_step_id: clean_step,
        retention_days,
    });
}

fn sanitize_custom_attributes(raw: Option<&Value>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(obj) = raw.and_then(Value::as_object) else {
        return out;
    };
    for (k, v) in obj {
        if out.len() >= MAX_CAPTURED_METRIC_ATTRIBUTES {
            break;
        }
        let key: String = k.trim().chars().take(MAX_CAPTURED_ATTR_KEY_LEN).collect();
        if key.is_empty()
            || out.contains_key(&key)
            || RESERVED_CUSTOM_ATTR_KEYS.contains(&key.as_str())
            || key.starts_with("oneuptime.")
            || key.starts_with("resource.")
            || key
                .split('.')
                .any(|seg| matches!(seg, "__proto__" | "constructor" | "prototype"))
        {
            continue;
        }
        let coerced = match v {
            Value::String(s) => Some(s.clone()),
            Value::Bool(b) => Some(b.to_string()),
            Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).map(|_| n.to_string()),
            _ => None,
        };
        if let Some(val_str) = coerced {
            let truncated: String = val_str.chars().take(MAX_CAPTURED_ATTR_VAL_LEN).collect();
            out.insert(key, truncated);
        }
    }
    out
}

fn dns_answer_fingerprint(dns: &Value) -> Option<(f64, String)> {
    if dns.get("isOnline") == Some(&Value::Bool(false)) {
        return None;
    }
    let records = dns.get("records").and_then(Value::as_array)?;
    let mut normalized: BTreeSet<String> = BTreeSet::new();
    for rec in records {
        let rtype = rec
            .get("type")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_ascii_uppercase();
        let raw_val = rec
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if raw_val.is_empty() {
            continue;
        }
        let val = if matches!(
            rtype.as_str(),
            "A" | "AAAA" | "CNAME" | "MX" | "NS" | "PTR" | "SOA" | "SRV"
        ) {
            raw_val.to_ascii_lowercase()
        } else {
            raw_val.to_string()
        };
        let entry = if rtype.is_empty() {
            val
        } else {
            format!("{rtype} {val}")
        };
        normalized.insert(entry);
    }
    if normalized.is_empty() {
        return None;
    }
    let ordered: Vec<String> = normalized.into_iter().collect();
    let encoded = serde_json::to_string(&ordered).ok()?;
    let digest = Sha256::digest(encoded.as_bytes());
    let hex_str = data_encoding::HEXLOWER.encode(&digest);
    let prefix = &hex_str[..12];
    let num = u64::from_str_radix(prefix, 16).ok()? as f64;
    let joined = ordered.join(", ");
    let answer_attr = if joined.chars().count() > MAX_DNS_ANSWER_LEN {
        let mut s: String = joined.chars().take(MAX_DNS_ANSWER_LEN - 1).collect();
        s.push('…');
        s
    } else {
        joined
    };
    Some((num, answer_attr))
}

#[allow(clippy::too_many_arguments)]
fn collect_captured_metrics(
    out: &mut Vec<MonitorMetricPoint>,
    project_id: Uuid,
    monitor_id: Uuid,
    base_attrs: &BTreeMap<String, String>,
    probe_id: Option<Uuid>,
    step_id: Option<&str>,
    response: &Value,
    time: DateTime<Utc>,
    retention_days: i64,
) {
    let mut raw_list: Vec<&Value> = Vec::new();
    if let Some(arr) = response
        .pointer("/customCodeMonitorResponse/capturedMetrics")
        .and_then(Value::as_array)
    {
        raw_list.extend(arr.iter());
    }
    if let Some(synths) = response
        .get("syntheticMonitorResponse")
        .and_then(Value::as_array)
    {
        for entry in synths {
            if let Some(arr) = entry.get("capturedMetrics").and_then(Value::as_array) {
                raw_list.extend(arr.iter());
            }
        }
    }

    let mut emitted = 0usize;
    for item in raw_list {
        if emitted >= MAX_CAPTURED_METRICS_PER_CHECK {
            break;
        }
        let Some(raw_name) = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let Some(val) = finite_f64(item.get("value")) else {
            continue;
        };
        let mut attrs = sanitize_custom_attributes(item.get("attributes"));
        attrs.insert("isCustomMetric".to_string(), "true".to_string());
        if let Some(pid) = probe_id {
            attrs.insert("probeId".to_string(), pid.to_string());
        }
        // Stamp base monitor attributes AFTER user attributes so reserved fields always win.
        for (k, v) in base_attrs {
            attrs.insert(k.clone(), v.clone());
        }
        let clean_step = step_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(ref sid) = clean_step {
            attrs.insert("monitorStepId".to_string(), sid.clone());
        }
        out.push(MonitorMetricPoint {
            project_id,
            primary_entity_id: monitor_id,
            primary_entity_type: "Monitor",
            name: format!("{}{raw_name}", names::CUSTOM_METRIC_PREFIX),
            point_type: "Gauge",
            time,
            value: val,
            attributes: attrs,
            monitor_step_id: clean_step,
            retention_days,
        });
        emitted += 1;
    }
}

/// Extracts all `oneuptime.monitor.*` (and `custom.monitor.*`) metric points for one check.
#[allow(clippy::too_many_arguments)]
pub fn extract_monitor_metric_points(
    mtype: &str,
    project_id: Uuid,
    monitor_id: Uuid,
    monitor_name: Option<&str>,
    probe_id: Option<Uuid>,
    probe_name: Option<&str>,
    step_id: Option<&str>,
    response: &Value,
    now: DateTime<Utc>,
    retention_days: i64,
) -> Vec<MonitorMetricPoint> {
    let mut out = Vec::new();
    // Incoming Request and Incoming Email emit no MetricItemV3 rows in Node.
    if matches!(
        mtype,
        crate::criteria::INCOMING_REQUEST | monitor_type::INCOMING_EMAIL
    ) {
        return out;
    }

    let mut base_attrs = BTreeMap::new();
    base_attrs.insert("monitorId".to_string(), monitor_id.to_string());
    base_attrs.insert("projectId".to_string(), project_id.to_string());
    if let Some(mn) = monitor_name.map(str::trim).filter(|s| !s.is_empty()) {
        base_attrs.insert("monitorName".to_string(), mn.to_string());
    }
    if mtype != monitor_type::SERVER && mtype != monitor_type::PROBE_STATUS {
        if let Some(pn) = probe_name.map(str::trim).filter(|s| !s.is_empty()) {
            base_attrs.insert("probeName".to_string(), pn.to_string());
        }
    }

    // ---- Probe Status monitor ----
    if mtype == monitor_type::PROBE_STATUS {
        let probe_status_obj = response.get("probeStatusResponse").unwrap_or(response);
        for (metric, keys) in [
            (
                names::PROBES_CONNECTED,
                &["connectedProbesCount", "connectedProbeCount"][..],
            ),
            (
                names::PROBES_DISCONNECTED,
                &["disconnectedProbesCount", "disconnectedProbeCount"][..],
            ),
            (
                names::PROBES_BEHIND,
                &["probesBehindCount", "behindProbeCount"][..],
            ),
        ] {
            let val = keys.iter().find_map(|k| {
                finite_f64(probe_status_obj.get(*k)).or_else(|| finite_f64(response.get(*k)))
            });
            if let Some(v) = val {
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    metric,
                    "Gauge",
                    now,
                    v,
                    &base_attrs,
                    &[],
                    step_id,
                    retention_days,
                );
            }
        }
        return out;
    }

    // ---- Server monitor ----
    if mtype == monitor_type::SERVER {
        if response.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true))
            && response.get("basicInfrastructureMetrics").is_none()
        {
            return out;
        }
        if let Some(online_bool) = response.get("isOnline").and_then(Value::as_bool) {
            push_point(
                &mut out,
                project_id,
                monitor_id,
                "Monitor",
                names::ONLINE,
                "Sum",
                now,
                if online_bool { 1.0 } else { 0.0 },
                &base_attrs,
                &[],
                step_id,
                retention_days,
            );
        } else if let Some(received) = date_at(response.get("requestReceivedAt")) {
            let is_online = minutes_between(received, now) <= 2;
            push_point(
                &mut out,
                project_id,
                monitor_id,
                "Monitor",
                names::ONLINE,
                "Sum",
                now,
                if is_online { 1.0 } else { 0.0 },
                &base_attrs,
                &[],
                step_id,
                retention_days,
            );
        }

        let Some(metrics) = response.get("basicInfrastructureMetrics") else {
            return out;
        };

        if let Some(cpu) = metrics.get("cpuMetrics").and_then(Value::as_object) {
            if let Some(v) = finite_f64(cpu.get("percentUsed")) {
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    names::CPU_USAGE_PERCENT,
                    "Sum",
                    now,
                    v,
                    &base_attrs,
                    &[],
                    step_id,
                    retention_days,
                );
            }
            for (field, metric) in [
                ("timeUserPercent", names::CPU_TIME_USER_PERCENT),
                ("timeSystemPercent", names::CPU_TIME_SYSTEM_PERCENT),
                ("timeIdlePercent", names::CPU_TIME_IDLE_PERCENT),
                ("timeStealPercent", names::CPU_TIME_STEAL_PERCENT),
            ] {
                if let Some(v) = finite_f64(cpu.get(field)) {
                    push_point(
                        &mut out,
                        project_id,
                        monitor_id,
                        "Monitor",
                        metric,
                        "Sum",
                        now,
                        v,
                        &base_attrs,
                        &[],
                        step_id,
                        retention_days,
                    );
                }
            }
            // Agent may omit timeIoWaitPercent when 0.0; emit 0.0 so over-time windows see it.
            let iowait = finite_f64(cpu.get("timeIoWaitPercent")).unwrap_or(0.0);
            push_point(
                &mut out,
                project_id,
                monitor_id,
                "Monitor",
                names::CPU_TIME_IOWAIT_PERCENT,
                "Sum",
                now,
                iowait,
                &base_attrs,
                &[],
                step_id,
                retention_days,
            );
        }

        if let Some(mem) = metrics.get("memoryMetrics").and_then(Value::as_object) {
            if let Some(v) = finite_f64(mem.get("percentUsed")) {
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    names::MEMORY_USAGE_PERCENT,
                    "Sum",
                    now,
                    v,
                    &base_attrs,
                    &[],
                    step_id,
                    retention_days,
                );
            }
            let swap = finite_f64(mem.get("swapPercentUsed")).unwrap_or(0.0);
            push_point(
                &mut out,
                project_id,
                monitor_id,
                "Monitor",
                names::MEMORY_SWAP_USAGE_PERCENT,
                "Sum",
                now,
                swap,
                &base_attrs,
                &[],
                step_id,
                retention_days,
            );
            if let Some(v) = finite_f64(mem.get("available")) {
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    names::MEMORY_AVAILABLE_BYTES,
                    "Sum",
                    now,
                    v,
                    &base_attrs,
                    &[],
                    step_id,
                    retention_days,
                );
            }
        }

        if let Some(load) = metrics.get("loadMetrics").and_then(Value::as_object) {
            for (field, metric) in [
                ("load1", names::LOAD_AVG_1MIN),
                ("load5", names::LOAD_AVG_5MIN),
                ("load15", names::LOAD_AVG_15MIN),
            ] {
                if let Some(v) = finite_f64(load.get(field)) {
                    push_point(
                        &mut out,
                        project_id,
                        monitor_id,
                        "Monitor",
                        metric,
                        "Sum",
                        now,
                        v,
                        &base_attrs,
                        &[],
                        step_id,
                        retention_days,
                    );
                }
            }
        }

        if let Some(disks) = metrics.get("diskMetrics").and_then(Value::as_array) {
            for disk in disks {
                let dpath = disk
                    .get("diskPath")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                let device = disk
                    .get("device")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                let fstype = disk
                    .get("fstype")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                if let Some(pct) = compute_disk_usage_percent(disk) {
                    push_point(
                        &mut out,
                        project_id,
                        monitor_id,
                        "Monitor",
                        names::DISK_USAGE_PERCENT,
                        "Sum",
                        now,
                        pct,
                        &base_attrs,
                        &[("diskPath", dpath.clone())],
                        step_id,
                        retention_days,
                    );
                }
                let io_attrs = [("diskPath", dpath), ("device", device), ("fstype", fstype)];
                for (field, metric) in [
                    ("readBytes", names::DISK_IO_READ_BYTES_TOTAL),
                    ("writeBytes", names::DISK_IO_WRITE_BYTES_TOTAL),
                    ("readCount", names::DISK_IO_READ_OPS_TOTAL),
                    ("writeCount", names::DISK_IO_WRITE_OPS_TOTAL),
                ] {
                    if let Some(v) = finite_f64(disk.get(field)) {
                        push_point(
                            &mut out,
                            project_id,
                            monitor_id,
                            "Monitor",
                            metric,
                            "Sum",
                            now,
                            v,
                            &base_attrs,
                            &io_attrs,
                            step_id,
                            retention_days,
                        );
                    }
                }
            }
        }

        if let Some(net) = metrics.get("networkMetrics").and_then(Value::as_object) {
            if let Some(ifaces) = net.get("interfaces").and_then(Value::as_array) {
                for iface in ifaces {
                    let iname = iface
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or("")
                        .to_string();
                    let iattrs = [("interfaceName", iname)];
                    for (field, metric) in [
                        ("bytesReceived", names::NETWORK_BYTES_RECEIVED_TOTAL),
                        ("bytesSent", names::NETWORK_BYTES_SENT_TOTAL),
                        ("packetsReceived", names::NETWORK_PACKETS_RECEIVED_TOTAL),
                        ("packetsSent", names::NETWORK_PACKETS_SENT_TOTAL),
                        ("errorsIn", names::NETWORK_ERRORS_IN),
                        ("errorsOut", names::NETWORK_ERRORS_OUT),
                    ] {
                        if let Some(v) = finite_f64(iface.get(field)) {
                            push_point(
                                &mut out,
                                project_id,
                                monitor_id,
                                "Monitor",
                                metric,
                                "Sum",
                                now,
                                v,
                                &base_attrs,
                                &iattrs,
                                step_id,
                                retention_days,
                            );
                        }
                    }
                }
            }
            for (field, metric) in [
                (
                    "connectionsEstablished",
                    names::NETWORK_CONNECTIONS_ESTABLISHED,
                ),
                ("connectionsListen", names::NETWORK_CONNECTIONS_LISTEN),
            ] {
                if let Some(v) = finite_f64(net.get(field)) {
                    push_point(
                        &mut out,
                        project_id,
                        monitor_id,
                        "Monitor",
                        metric,
                        "Sum",
                        now,
                        v,
                        &base_attrs,
                        &[],
                        step_id,
                        retention_days,
                    );
                }
            }
        }

        if let Some(uptime) = finite_f64(metrics.pointer("/hostMetrics/uptimeSeconds")) {
            push_point(
                &mut out,
                project_id,
                monitor_id,
                "Monitor",
                names::HOST_UPTIME_SECONDS,
                "Sum",
                now,
                uptime,
                &base_attrs,
                &[],
                step_id,
                retention_days,
            );
        }

        let proc_count = positive_f64(metrics.pointer("/hostMetrics/numProcesses")).or_else(|| {
            response
                .get("processes")
                .and_then(Value::as_array)
                .map(|a| a.len() as f64)
        });
        if let Some(pc) = proc_count {
            push_point(
                &mut out,
                project_id,
                monitor_id,
                "Monitor",
                names::PROCESS_COUNT_TOTAL,
                "Sum",
                now,
                pc,
                &base_attrs,
                &[],
                step_id,
                retention_days,
            );
        }

        return out;
    }

    // ---- Probed & Network Device monitors ----
    let probe_attrs: Vec<(&str, String)> = probe_id
        .map(|p| vec![("probeId", p.to_string())])
        .unwrap_or_default();

    // Online status
    let is_online = response
        .get("isOnline")
        .and_then(Value::as_bool)
        .or_else(|| {
            response
                .pointer("/dnsResponse/isOnline")
                .and_then(Value::as_bool)
        })
        .or_else(|| {
            response
                .pointer("/ntpResponse/isOnline")
                .and_then(Value::as_bool)
        })
        .or_else(|| {
            response
                .pointer("/sqlQueryMonitorResponse/isOnline")
                .and_then(Value::as_bool)
        })
        .or_else(|| {
            response
                .pointer("/databaseMonitorResponse/isOnline")
                .and_then(Value::as_bool)
        })
        .or_else(|| {
            response
                .pointer("/externalStatusPageResponse/isOnline")
                .and_then(Value::as_bool)
        })
        .or_else(|| {
            if response.get("isStalePoll") == Some(&Value::Bool(true)) {
                Some(false)
            } else {
                response
                    .pointer("/snmpResponse/isOnline")
                    .and_then(Value::as_bool)
            }
        });
    if let Some(online) = is_online {
        push_point(
            &mut out,
            project_id,
            monitor_id,
            "Monitor",
            names::ONLINE,
            "Sum",
            now,
            if online { 1.0 } else { 0.0 },
            &base_attrs,
            &probe_attrs,
            step_id,
            retention_days,
        );
    }

    // Response time (ms)
    let response_time = positive_f64(response.get("responseTimeInMs"))
        .or_else(|| positive_f64(response.pointer("/dnsResponse/responseTimeInMs")))
        .or_else(|| positive_f64(response.pointer("/ntpResponse/responseTimeInMs")))
        .or_else(|| positive_f64(response.pointer("/snmpResponse/responseTimeInMs")))
        .or_else(|| positive_f64(response.pointer("/sqlQueryMonitorResponse/responseTimeInMs")))
        .or_else(|| positive_f64(response.pointer("/externalStatusPageResponse/responseTimeInMs")));
    if let Some(rt) = response_time {
        push_point(
            &mut out,
            project_id,
            monitor_id,
            "Monitor",
            names::RESPONSE_TIME,
            "Sum",
            now,
            rt,
            &base_attrs,
            &probe_attrs,
            step_id,
            retention_days,
        );
    }

    // Response status code
    if let Some(code) = positive_f64(response.get("responseCode")) {
        push_point(
            &mut out,
            project_id,
            monitor_id,
            "Monitor",
            names::RESPONSE_STATUS_CODE,
            "Sum",
            now,
            code,
            &base_attrs,
            &probe_attrs,
            step_id,
            retention_days,
        );
    }

    // HTTP phase timings
    if let Some(timings) = response.get("httpTimings").and_then(Value::as_object) {
        for (field, metric) in [
            ("dnsLookupInMs", names::HTTP_DNS_LOOKUP_TIME),
            ("tcpConnectInMs", names::HTTP_TCP_CONNECT_TIME),
            ("tlsHandshakeInMs", names::HTTP_TLS_HANDSHAKE_TIME),
            ("timeToFirstByteInMs", names::HTTP_TIME_TO_FIRST_BYTE),
            ("downloadInMs", names::HTTP_DOWNLOAD_TIME),
        ] {
            if let Some(v) = finite_f64(timings.get(field)) {
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    metric,
                    "Sum",
                    now,
                    v,
                    &base_attrs,
                    &probe_attrs,
                    step_id,
                    retention_days,
                );
            }
        }
    }

    // Port timings
    if let Some(timings) = response.get("portTimings").and_then(Value::as_object) {
        for (field, metric) in [
            ("dnsLookupInMs", names::PORT_DNS_LOOKUP_TIME),
            ("tcpConnectInMs", names::PORT_TCP_CONNECT_TIME),
        ] {
            if let Some(v) = finite_f64(timings.get(field)) {
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    metric,
                    "Sum",
                    now,
                    v,
                    &base_attrs,
                    &probe_attrs,
                    step_id,
                    retention_days,
                );
            }
        }
    }

    // Ping / ICMP
    if let Some(ping) = response.get("pingResponse").and_then(Value::as_object) {
        if let Some(v) = finite_f64(ping.get("packetLossPercent")) {
            push_point(
                &mut out,
                project_id,
                monitor_id,
                "Monitor",
                names::PING_PACKET_LOSS_PERCENT,
                "Sum",
                now,
                v,
                &base_attrs,
                &probe_attrs,
                step_id,
                retention_days,
            );
        }
        if let Some(v) = finite_f64(ping.get("jitterInMs")) {
            push_point(
                &mut out,
                project_id,
                monitor_id,
                "Monitor",
                names::PING_JITTER,
                "Sum",
                now,
                v,
                &base_attrs,
                &probe_attrs,
                step_id,
                retention_days,
            );
        }
        if let Some(reachable) = ping.get("isReachable").and_then(Value::as_bool) {
            push_point(
                &mut out,
                project_id,
                monitor_id,
                "Monitor",
                names::PING_REACHABLE,
                "Sum",
                now,
                if reachable { 1.0 } else { 0.0 },
                &base_attrs,
                &probe_attrs,
                step_id,
                retention_days,
            );
            if reachable {
                if let Some(rtt) = finite_f64(ping.get("avgRoundTripTimeInMs")) {
                    push_point(
                        &mut out,
                        project_id,
                        monitor_id,
                        "Monitor",
                        names::PING_ROUND_TRIP_TIME,
                        "Sum",
                        now,
                        rtt,
                        &base_attrs,
                        &probe_attrs,
                        step_id,
                        retention_days,
                    );
                }
            }
        }
    }

    // SSL certificate days until expiry
    if let Some(expires_at) = date_at(response.pointer("/sslResponse/expiresAt")) {
        let days = ((expires_at - now).num_milliseconds() / 86_400_000) as f64;
        push_point(
            &mut out,
            project_id,
            monitor_id,
            "Monitor",
            names::SSL_CERT_EXPIRES_IN_DAYS,
            "Sum",
            now,
            days,
            &base_attrs,
            &probe_attrs,
            step_id,
            retention_days,
        );
    }

    // DNS answer fingerprint
    if let Some(dns) = response.get("dnsResponse") {
        if let Some((fp_val, answer_str)) = dns_answer_fingerprint(dns) {
            let mut attrs = probe_attrs.clone();
            attrs.push(("dnsAnswer", answer_str));
            push_point(
                &mut out,
                project_id,
                monitor_id,
                "Monitor",
                names::DNS_ANSWER_FINGERPRINT,
                "Gauge",
                now,
                fp_val,
                &base_attrs,
                &attrs,
                step_id,
                retention_days,
            );
        }
    }

    // NTP (only when online)
    if let Some(ntp) = response.get("ntpResponse").and_then(Value::as_object) {
        if ntp.get("isOnline") == Some(&Value::Bool(true)) {
            if let Some(off) = finite_f64(ntp.get("clockOffsetInMs")) {
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    names::NTP_CLOCK_OFFSET,
                    "Sum",
                    now,
                    off.abs(),
                    &base_attrs,
                    &probe_attrs,
                    step_id,
                    retention_days,
                );
            }
            if let Some(s) = finite_f64(ntp.get("stratum")) {
                let effective = if !(1.0..=15.0).contains(&s) { 16.0 } else { s };
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    names::NTP_STRATUM,
                    "Sum",
                    now,
                    effective,
                    &base_attrs,
                    &probe_attrs,
                    step_id,
                    retention_days,
                );
            }
            if let Some(sync) = ntp.get("isSynchronized").and_then(Value::as_bool) {
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    names::NTP_SYNCHRONIZED,
                    "Sum",
                    now,
                    if sync { 1.0 } else { 0.0 },
                    &base_attrs,
                    &probe_attrs,
                    step_id,
                    retention_days,
                );
            }
            if let Some(disp) = finite_f64(ntp.get("rootDispersionInMs")) {
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    names::NTP_ROOT_DISPERSION,
                    "Sum",
                    now,
                    disp,
                    &base_attrs,
                    &probe_attrs,
                    step_id,
                    retention_days,
                );
            }
        }
    }

    // Database health metrics map
    if let Some(db_metrics) = response
        .pointer("/databaseMonitorResponse/metrics")
        .and_then(Value::as_object)
    {
        for (metric_name, val) in db_metrics {
            if let Some(v) = finite_f64(Some(val)) {
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    metric_name.as_str(),
                    "Sum",
                    now,
                    v,
                    &base_attrs,
                    &probe_attrs,
                    step_id,
                    retention_days,
                );
            }
        }
    }

    // SQL query execution time
    if let Some(exec_ms) = positive_f64(
        response
            .pointer("/sqlQueryMonitorResponse/executionTimeInMs")
            .or_else(|| response.pointer("/sqlQueryMonitorResponse/executionTimeInMS")),
    ) {
        push_point(
            &mut out,
            project_id,
            monitor_id,
            "Monitor",
            names::EXECUTION_TIME,
            "Sum",
            now,
            exec_ms,
            &base_attrs,
            &probe_attrs,
            step_id,
            retention_days,
        );
    }

    // Custom JavaScript Code execution time
    if let Some(cc) = response
        .get("customCodeMonitorResponse")
        .and_then(Value::as_object)
    {
        if let Some(exec_ms) = finite_f64(
            cc.get("executionTimeInMS")
                .or_else(|| cc.get("executionTimeInMs")),
        ) {
            push_point(
                &mut out,
                project_id,
                monitor_id,
                "Monitor",
                names::EXECUTION_TIME,
                "Sum",
                now,
                exec_ms,
                &base_attrs,
                &probe_attrs,
                step_id,
                retention_days,
            );
        }
    }

    // Synthetic monitor per-browser/screen execution times
    if let Some(synths) = response
        .get("syntheticMonitorResponse")
        .and_then(Value::as_array)
    {
        for entry in synths {
            if let Some(exec_ms) = finite_f64(
                entry
                    .get("executionTimeInMS")
                    .or_else(|| entry.get("executionTimeInMs")),
            ) {
                let mut attrs = probe_attrs.clone();
                if let Some(bt) = entry.get("browserType").and_then(Value::as_str) {
                    attrs.push(("browserType", bt.to_string()));
                }
                if let Some(ss) = entry.get("screenSizeType").and_then(Value::as_str) {
                    attrs.push(("screenSizeType", ss.to_string()));
                }
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    names::EXECUTION_TIME,
                    "Sum",
                    now,
                    exec_ms,
                    &base_attrs,
                    &attrs,
                    step_id,
                    retention_days,
                );
            }
        }
    }

    // Custom `oneuptime.captureMetric()` metrics (Custom JS & Synthetic)
    collect_captured_metrics(
        &mut out,
        project_id,
        monitor_id,
        &base_attrs,
        probe_id,
        step_id,
        response,
        now,
        retention_days,
    );

    // SNMP / Network Device monitor metrics
    if let Some(snmp) = response.get("snmpResponse").and_then(Value::as_object) {
        if let Some(ifaces) = snmp.get("interfaces").and_then(Value::as_array) {
            for iface in ifaces.iter().take(MAX_INTERFACE_METRIC_SERIES) {
                let mut iattrs = probe_attrs.clone();
                if let Some(n) = iface.get("name").and_then(Value::as_str) {
                    iattrs.push(("interfaceName", n.to_string()));
                }
                if let Some(idx) = iface.get("interfaceIndex").and_then(Value::as_u64) {
                    iattrs.push(("interfaceIndex", idx.to_string()));
                }
                if let Some(up) = iface.get("isOperationallyUp").and_then(Value::as_bool) {
                    push_point(
                        &mut out,
                        project_id,
                        monitor_id,
                        "Monitor",
                        names::SNMP_INTERFACE_OPER_STATUS,
                        "Sum",
                        now,
                        if up { 1.0 } else { 0.0 },
                        &base_attrs,
                        &iattrs,
                        step_id,
                        retention_days,
                    );
                }
                for (field, metric) in [
                    ("inBitsPerSecond", names::SNMP_INTERFACE_IN_BPS),
                    ("outBitsPerSecond", names::SNMP_INTERFACE_OUT_BPS),
                    ("utilizationPercent", names::SNMP_INTERFACE_UTILIZATION),
                    ("errorsPerSecond", names::SNMP_INTERFACE_ERRORS),
                ] {
                    if let Some(v) = finite_f64(iface.get(field)) {
                        push_point(
                            &mut out,
                            project_id,
                            monitor_id,
                            "Monitor",
                            metric,
                            "Sum",
                            now,
                            v,
                            &base_attrs,
                            &iattrs,
                            step_id,
                            retention_days,
                        );
                    }
                }
            }
        }
        if let Some(oids) = snmp.get("oidResponses").and_then(Value::as_array) {
            for oid_resp in oids.iter().take(MAX_OID_METRIC_SERIES) {
                let Some(v) = finite_f64(oid_resp.get("value")) else {
                    continue;
                };
                let oid = oid_resp
                    .get("oid")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let oid_name = oid_resp
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_string)
                    .unwrap_or_else(|| oid.clone());
                let mut oattrs = probe_attrs.clone();
                oattrs.push(("oid", oid));
                oattrs.push(("oidName", oid_name));
                push_point(
                    &mut out,
                    project_id,
                    monitor_id,
                    "Monitor",
                    names::SNMP_OID_VALUE,
                    "Sum",
                    now,
                    v,
                    &base_attrs,
                    &oattrs,
                    step_id,
                    retention_days,
                );
            }
        }
    }

    out
}

/// Serializes `MonitorMetricPoint` rows into ClickHouse `JSONEachRow` NDJSON using the
/// 21-column format compatible with BOTH 41-column production `MetricItemV3` and 21-column
/// test `MetricItemV3` tables.
pub fn serialize_metric_points_ndjson(points: &[MonitorMetricPoint]) -> String {
    let mut ndjson = String::new();
    for pt in points {
        if !pt.value.is_finite() {
            continue;
        }
        let retention = ou_tz::later(
            pt.time,
            ChronoDuration::try_days(pt.retention_days.max(1)),
        );
        let attr_keys: Vec<&String> = pt.attributes.keys().collect();
        let entity_prefix = if pt.primary_entity_type == "NetworkDevice" {
            "network_device"
        } else {
            "monitor"
        };
        let row = json!({
            "_id": Uuid::now_v7().to_string(),
            "createdAt": pt.time.format("%Y-%m-%d %H:%M:%S").to_string(),
            "projectId": pt.project_id.to_string(),
            "primaryEntityId": pt.primary_entity_id.to_string(),
            "primaryEntityType": pt.primary_entity_type,
            "name": pt.name,
            "metricPointType": pt.point_type,
            "time": pt.time.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "timeUnixNano": pt.time.timestamp_nanos_opt().unwrap_or(0).max(0) as u64,
            "attributes": pt.attributes,
            "attributeKeys": attr_keys,
            "monitorStepId": pt.monitor_step_id.as_deref().unwrap_or(""),
            "entityKeys": [format!("{entity_prefix}:{}", pt.primary_entity_id)],
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "value": pt.value,
            "retentionDate": retention.format("%Y-%m-%d %H:%M:%S").to_string(),
        });
        ndjson.push_str(&row.to_string());
        ndjson.push('\n');
    }
    ndjson
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_captured_metrics_strip_reserved_keys_and_cap_at_100() {
        let now = Utc::now();
        let mut captured = Vec::new();
        for i in 0..120 {
            captured.push(json!({
                "name": format!("m_{i}"),
                "value": i as f64,
                "attributes": {
                    "region": "us-east",
                    "monitorId": "spoofed",
                    "oneuptime.secret": "bad",
                    "resource.host.name": "spoofed-host",
                    "__proto__": "bad"
                }
            }));
        }
        let resp = json!({
            "customCodeMonitorResponse": {
                "executionTimeInMS": 42.5,
                "capturedMetrics": captured
            }
        });
        let pid = Uuid::new_v4();
        let mid = Uuid::new_v4();
        let pts = extract_monitor_metric_points(
            monitor_type::CUSTOM_JS_CODE,
            pid,
            mid,
            Some("Script Mon"),
            None,
            None,
            Some("step-1"),
            &resp,
            now,
            30,
        );
        let custom: Vec<&MonitorMetricPoint> = pts
            .iter()
            .filter(|p| p.name.starts_with(names::CUSTOM_METRIC_PREFIX))
            .collect();
        assert_eq!(custom.len(), 100);
        let first = custom[0];
        assert_eq!(first.name, "custom.monitor.m_0");
        assert_eq!(
            first.attributes.get("region").map(String::as_str),
            Some("us-east")
        );
        assert_eq!(
            first.attributes.get("monitorId").map(String::as_str),
            Some(mid.to_string().as_str())
        );
        assert!(!first.attributes.contains_key("oneuptime.secret"));
        assert!(!first.attributes.contains_key("resource.host.name"));
        assert!(!first.attributes.contains_key("__proto__"));
        assert_eq!(
            first.attributes.get("isCustomMetric").map(String::as_str),
            Some("true")
        );
    }
}
