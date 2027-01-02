//! Single source of truth for `oneuptime.monitor.*` and `custom.monitor.*` metric names
//! and ClickHouse `MetricItemV3` point extraction (`#14430` Finding 1, matching Node's
//! `MonitorMetricUtil.ts` and `CapturedMetricAttributeUtil.ts`).
//!
//! Both the writer (called in `evaluator.rs` BEFORE judging criteria) and the reader
//! (`history.rs::metric_name_for_filter`) import metric names from this module so
//! written series and over-time criteria queries can never drift apart.

use crate::criteria::{date_at, is_judged_over_time, minutes_between, text_at};
use crate::criteria_types::{behind_probe_count, compute_disk_usage_percent, monitor_type};
use crate::criteria_types::{extra_check_on, interface_matches_scope, is_anomaly_filter_type};
use crate::json::items;
use crate::retry_hints::judged_conditions;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

use ou_telemetry::kept_names::kept_name;
use ou_workers::monitor_resources::ResourceKind;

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

/// How many names that are not a script's to write the log says for one check.
const MAX_DROPPED_NAMES_SAID: usize = 100;
const MAX_CAPTURED_METRICS_PER_CHECK: usize = 100;
const MAX_CAPTURED_METRIC_ATTRIBUTES: usize = 50;
const MAX_CAPTURED_ATTR_KEY_LEN: usize = 200;
const MAX_CAPTURED_ATTR_VAL_LEN: usize = 1000;
/// How many ports of a device each check writes all it measured of: they are in the charts.
const MAX_INTERFACE_METRIC_SERIES: usize = 200;
const MAX_OID_METRIC_SERIES: usize = 200;
const MAX_DNS_ANSWER_LEN: usize = 1000;

/// The monitor's own names, which every row of a check has (`MonitorIdentityAttributeKeys`).
const MONITOR_IDENTITY_KEYS: [&str; 7] = [
    "monitorId",
    "projectId",
    "monitorName",
    "probeName",
    "probeId",
    "monitorStepId",
    "isCustomMetric",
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

/// A port of a network device, or every one of them, whose earlier checks a condition looks back
/// on.
#[derive(Debug, Clone, Copy)]
pub struct PortLookedBackOn<'a> {
    metric: &'static str,
    /// As the condition names it.
    name: Option<&'a str>,
}

impl<'a> PortLookedBackOn<'a> {
    /// Those that the conditions of `step` look back on.
    pub fn of_step(step: &'a Map<String, Value>) -> Vec<Self> {
        let of_condition = |filter: &'a Map<String, Value>| {
            let metric = match filter.get("checkOn").and_then(Value::as_str)? {
                extra_check_on::SNMP_INTERFACE_UTILIZATION => names::SNMP_INTERFACE_UTILIZATION,
                extra_check_on::SNMP_INTERFACE_ERRORS => names::SNMP_INTERFACE_ERRORS,
                _ => return None,
            };
            let filter_type = filter.get("filterType").and_then(Value::as_str);
            let looks_back =
                is_judged_over_time(filter) || filter_type.is_some_and(is_anomaly_filter_type);
            let options = filter.get("snmpMonitorOptions");
            let name = options.and_then(|options| text_at(options, "interfaceName"));
            looks_back.then_some(Self { metric, name })
        };
        judged_conditions(step)
            .into_iter()
            .filter_map(of_condition)
            .collect()
    }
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

/// Whether the attribute `key` is not a script's to write (`isReservedAttributeKey`): it is the
/// monitor's own, one of OneUptime's, or a name that links a series to a resource. Nor is one
/// that no template can read.
fn is_reserved_attribute(key: &str) -> bool {
    let names_one =
        |kind: &ResourceKind| kind.id_keys().contains(&key) || kind.name_keys().contains(&key);
    MONITOR_IDENTITY_KEYS.contains(&key)
        || key.starts_with("oneuptime.")
        || key.starts_with("resource.")
        || ResourceKind::ALL.iter().any(names_one)
        || key
            .split('.')
            .any(|part| matches!(part, "__proto__" | "constructor" | "prototype"))
}

/// The attributes a script gave one of its metrics, as they are kept. The names among them that
/// are not its to write are added to `dropped`.
fn sanitize_custom_attributes(
    raw: Option<&Value>,
    dropped: &mut BTreeSet<String>,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(obj) = raw.and_then(Value::as_object) else {
        return out;
    };
    for (k, v) in obj {
        if out.len() >= MAX_CAPTURED_METRIC_ATTRIBUTES {
            break;
        }
        let key: String = k.trim().chars().take(MAX_CAPTURED_ATTR_KEY_LEN).collect();
        if key.is_empty() || out.contains_key(&key) {
            continue;
        }
        if is_reserved_attribute(&key) {
            if dropped.len() < MAX_DROPPED_NAMES_SAID {
                dropped.insert(key);
            }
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

/// The fingerprint of a check's DNS answer, and the answer in words; `None` when it got none
/// (`DnsAnswerFingerprint.read`). The same records in another order are the same answer, and so
/// are names in another case; how long a record may be kept is no part of it.
pub(crate) fn dns_answer_fingerprint(dns: &Value) -> Option<(f64, String)> {
    if dns.get("isOnline") == Some(&Value::Bool(false)) {
        return None;
    }
    let records: BTreeSet<String> = dns
        .get("records")?
        .as_array()?
        .iter()
        .filter_map(dns_answer_record)
        .collect();
    if records.is_empty() {
        return None;
    }
    // JavaScript's order, which an answer kept before the upgrade was hashed in.
    let mut records: Vec<String> = records.into_iter().collect();
    records.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));

    let encoded = serde_json::to_string(&records).ok()?;
    let digest = data_encoding::HEXLOWER.encode(&Sha256::digest(encoded.as_bytes()));
    let fingerprint = u64::from_str_radix(&digest[..12], 16).ok()? as f64;
    let mut answer = records.join(", ");
    if ou_config::js::utf16_len(&answer) > MAX_DNS_ANSWER_LEN {
        answer = format!(
            "{}…",
            ou_config::js::utf16_prefix(&answer, MAX_DNS_ANSWER_LEN - 1)
        );
    }
    Some((fingerprint, answer))
}

/// One record as an answer holds it, "TYPE value"; `None` for one without a value
/// (`DnsAnswer.getRecord`).
fn dns_answer_record(record: &Value) -> Option<String> {
    let text_of = |name: &str| {
        let value = record.get(name).filter(|value| !value.is_null());
        let text = value
            .map(ou_config::js::value_to_string)
            .unwrap_or_default();
        ou_config::js::trim(&text).to_string()
    };
    let (record_type, value) = (text_of("type"), text_of("value"));
    if value.is_empty() {
        return None;
    }
    // Names and numbers alone: case is not theirs.
    let has_no_case = matches!(
        record_type.as_str(),
        "A" | "AAAA" | "CNAME" | "MX" | "NS" | "PTR" | "SOA" | "SRV"
    );
    let value = if has_no_case {
        value.to_lowercase()
    } else {
        value
    };
    Some(format!("{record_type} {value}"))
}

fn collect_captured_metrics(
    ctx: &MetricEmitCtx<'_>,
    probe_id: Option<Uuid>,
    response: &Value,
    out: &mut Vec<MonitorMetricPoint>,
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
    let mut dropped = BTreeSet::new();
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
        let mut attrs = sanitize_custom_attributes(item.get("attributes"), &mut dropped);
        attrs.insert("isCustomMetric".to_string(), "true".to_string());
        if let Some(pid) = probe_id {
            attrs.insert("probeId".to_string(), pid.to_string());
        }
        // Stamp base monitor attributes AFTER user attributes so reserved fields always win.
        for (k, v) in ctx.base_attrs {
            attrs.insert(k.clone(), v.clone());
        }
        let clean_step = ctx
            .step_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(ref sid) = clean_step {
            attrs.insert("monitorStepId".to_string(), sid.clone());
        }
        out.push(MonitorMetricPoint {
            project_id: ctx.project_id,
            primary_entity_id: ctx.monitor_id,
            primary_entity_type: "Monitor",
            name: kept_name(&format!("{}{raw_name}", names::CUSTOM_METRIC_PREFIX)).to_string(),
            point_type: "Gauge",
            time: ctx.now,
            value: val,
            attributes: attrs,
            monitor_step_id: clean_step,
            retention_days: ctx.retention_days,
        });
        emitted += 1;
    }
    if !dropped.is_empty() {
        tracing::warn!(
            monitor_id = %ctx.monitor_id,
            keys = ?dropped,
            "custom metric attributes dropped: these keys are reserved by OneUptime"
        );
    }
}

struct MetricEmitCtx<'a> {
    project_id: Uuid,
    monitor_id: Uuid,
    base_attrs: &'a BTreeMap<String, String>,
    step_id: Option<&'a str>,
    now: DateTime<Utc>,
    retention_days: i64,
}

impl MetricEmitCtx<'_> {
    fn push(
        &self,
        out: &mut Vec<MonitorMetricPoint>,
        metric: &str,
        point_type: &'static str,
        value: f64,
        extra_attrs: &[(&str, String)],
    ) {
        if !value.is_finite() {
            return;
        }
        let mut attributes = self.base_attrs.clone();
        for (k, v) in extra_attrs {
            if !v.is_empty() {
                attributes.insert((*k).to_string(), v.clone());
            }
        }
        let clean_step = self
            .step_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if let Some(ref sid) = clean_step {
            attributes.insert("monitorStepId".to_string(), sid.clone());
        }
        out.push(MonitorMetricPoint {
            project_id: self.project_id,
            primary_entity_id: self.monitor_id,
            primary_entity_type: "Monitor",
            name: metric.to_string(),
            point_type,
            time: self.now,
            value,
            attributes,
            monitor_step_id: clean_step,
            retention_days: self.retention_days,
        });
    }
}

fn emit_probe_status_metrics(
    ctx: &MetricEmitCtx<'_>,
    response: &Value,
    out: &mut Vec<MonitorMetricPoint>,
) {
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
    ] {
        let val = keys.iter().find_map(|k| {
            finite_f64(probe_status_obj.get(*k)).or_else(|| finite_f64(response.get(*k)))
        });
        if let Some(v) = val {
            ctx.push(out, metric, "Gauge", v, &[]);
        }
    }
    let behind = behind_probe_count(probe_status_obj).or_else(|| behind_probe_count(response));
    if let Some(behind) = behind {
        ctx.push(out, names::PROBES_BEHIND, "Gauge", behind, &[]);
    }
}

fn emit_server_monitor_metrics(
    ctx: &MetricEmitCtx<'_>,
    response: &Value,
    out: &mut Vec<MonitorMetricPoint>,
) {
    if response.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true))
        && response.get("basicInfrastructureMetrics").is_none()
    {
        return;
    }
    if let Some(online_bool) = response.get("isOnline").and_then(Value::as_bool) {
        ctx.push(
            out,
            names::ONLINE,
            "Sum",
            if online_bool { 1.0 } else { 0.0 },
            &[],
        );
    } else if let Some(received) = date_at(response.get("requestReceivedAt")) {
        let is_online = minutes_between(received, ctx.now) <= 2;
        ctx.push(
            out,
            names::ONLINE,
            "Sum",
            if is_online { 1.0 } else { 0.0 },
            &[],
        );
    }

    let Some(metrics) = response.get("basicInfrastructureMetrics") else {
        return;
    };

    if let Some(cpu) = metrics.get("cpuMetrics").and_then(Value::as_object) {
        if let Some(v) = finite_f64(cpu.get("percentUsed")) {
            ctx.push(out, names::CPU_USAGE_PERCENT, "Sum", v, &[]);
        }
        for (field, metric) in [
            ("timeUserPercent", names::CPU_TIME_USER_PERCENT),
            ("timeSystemPercent", names::CPU_TIME_SYSTEM_PERCENT),
            ("timeIdlePercent", names::CPU_TIME_IDLE_PERCENT),
            ("timeStealPercent", names::CPU_TIME_STEAL_PERCENT),
        ] {
            if let Some(v) = finite_f64(cpu.get(field)) {
                ctx.push(out, metric, "Sum", v, &[]);
            }
        }
        // Agent may omit timeIoWaitPercent when 0.0; emit 0.0 so over-time windows see it.
        let iowait = finite_f64(cpu.get("timeIoWaitPercent")).unwrap_or(0.0);
        ctx.push(out, names::CPU_TIME_IOWAIT_PERCENT, "Sum", iowait, &[]);
    }

    if let Some(mem) = metrics.get("memoryMetrics").and_then(Value::as_object) {
        if let Some(v) = finite_f64(mem.get("percentUsed")) {
            ctx.push(out, names::MEMORY_USAGE_PERCENT, "Sum", v, &[]);
        }
        let swap = finite_f64(mem.get("swapPercentUsed")).unwrap_or(0.0);
        ctx.push(out, names::MEMORY_SWAP_USAGE_PERCENT, "Sum", swap, &[]);
        if let Some(v) = finite_f64(mem.get("available")) {
            ctx.push(out, names::MEMORY_AVAILABLE_BYTES, "Sum", v, &[]);
        }
    }

    if let Some(load) = metrics.get("loadMetrics").and_then(Value::as_object) {
        for (field, metric) in [
            ("load1", names::LOAD_AVG_1MIN),
            ("load5", names::LOAD_AVG_5MIN),
            ("load15", names::LOAD_AVG_15MIN),
        ] {
            if let Some(v) = finite_f64(load.get(field)) {
                ctx.push(out, metric, "Sum", v, &[]);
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
                ctx.push(
                    out,
                    names::DISK_USAGE_PERCENT,
                    "Sum",
                    pct,
                    &[("diskPath", dpath.clone())],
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
                    ctx.push(out, metric, "Sum", v, &io_attrs);
                }
            }
        }
    }

    if let Some(net) = metrics.get("networkMetrics").and_then(Value::as_object) {
        if let Some(ifaces) = net.get("interfaces").and_then(Value::as_array) {
            for iface in ifaces {
                let iname = iface
                    .get("interfaceName")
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
                        ctx.push(out, metric, "Sum", v, &iattrs);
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
                ctx.push(out, metric, "Sum", v, &[]);
            }
        }
    }

    if let Some(uptime) = finite_f64(metrics.pointer("/hostMetrics/uptimeSeconds")) {
        ctx.push(out, names::HOST_UPTIME_SECONDS, "Sum", uptime, &[]);
    }

    let proc_count = positive_f64(metrics.pointer("/hostMetrics/numProcesses")).or_else(|| {
        response
            .get("processes")
            .and_then(Value::as_array)
            .map(|a| a.len() as f64)
    });
    if let Some(pc) = proc_count {
        ctx.push(out, names::PROCESS_COUNT_TOTAL, "Sum", pc, &[]);
    }
}

fn emit_probe_network_metrics(
    ctx: &MetricEmitCtx<'_>,
    response: &Value,
    probe_attrs: &[(&str, String)],
    out: &mut Vec<MonitorMetricPoint>,
) {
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
        ctx.push(
            out,
            names::ONLINE,
            "Sum",
            if online { 1.0 } else { 0.0 },
            probe_attrs,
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
        ctx.push(out, names::RESPONSE_TIME, "Sum", rt, probe_attrs);
    }

    if let Some(code) = positive_f64(response.get("responseCode")) {
        ctx.push(out, names::RESPONSE_STATUS_CODE, "Sum", code, probe_attrs);
    }

    if let Some(timings) = response.get("httpTimings").and_then(Value::as_object) {
        for (field, metric) in [
            ("dnsLookupInMs", names::HTTP_DNS_LOOKUP_TIME),
            ("tcpConnectInMs", names::HTTP_TCP_CONNECT_TIME),
            ("tlsHandshakeInMs", names::HTTP_TLS_HANDSHAKE_TIME),
            ("timeToFirstByteInMs", names::HTTP_TIME_TO_FIRST_BYTE),
            ("downloadInMs", names::HTTP_DOWNLOAD_TIME),
        ] {
            if let Some(v) = finite_f64(timings.get(field)) {
                ctx.push(out, metric, "Sum", v, probe_attrs);
            }
        }
    }

    if let Some(timings) = response.get("portTimings").and_then(Value::as_object) {
        for (field, metric) in [
            ("dnsLookupInMs", names::PORT_DNS_LOOKUP_TIME),
            ("tcpConnectInMs", names::PORT_TCP_CONNECT_TIME),
        ] {
            if let Some(v) = finite_f64(timings.get(field)) {
                ctx.push(out, metric, "Sum", v, probe_attrs);
            }
        }
    }

    if let Some(ping) = response.get("pingResponse").and_then(Value::as_object) {
        if let Some(v) = finite_f64(ping.get("packetLossPercent")) {
            ctx.push(out, names::PING_PACKET_LOSS_PERCENT, "Sum", v, probe_attrs);
        }
        if let Some(v) = finite_f64(ping.get("jitterInMs")) {
            ctx.push(out, names::PING_JITTER, "Sum", v, probe_attrs);
        }
        if let Some(reachable) = ping.get("isReachable").and_then(Value::as_bool) {
            ctx.push(
                out,
                names::PING_REACHABLE,
                "Sum",
                if reachable { 1.0 } else { 0.0 },
                probe_attrs,
            );
            if reachable {
                if let Some(rtt) = finite_f64(ping.get("avgRoundTripTimeInMs")) {
                    ctx.push(out, names::PING_ROUND_TRIP_TIME, "Sum", rtt, probe_attrs);
                }
            }
        }
    }

    if let Some(expires_at) = date_at(response.pointer("/sslResponse/expiresAt")) {
        let days = ((expires_at - ctx.now).num_milliseconds() / 86_400_000) as f64;
        ctx.push(
            out,
            names::SSL_CERT_EXPIRES_IN_DAYS,
            "Sum",
            days,
            probe_attrs,
        );
    }

    if let Some(dns) = response.get("dnsResponse") {
        if let Some((fp_val, answer_str)) = dns_answer_fingerprint(dns) {
            let mut attrs = probe_attrs.to_vec();
            attrs.push(("dnsAnswer", answer_str));
            ctx.push(out, names::DNS_ANSWER_FINGERPRINT, "Gauge", fp_val, &attrs);
        }
    }

    if let Some(ntp) = response.get("ntpResponse").and_then(Value::as_object) {
        if ntp.get("isOnline") == Some(&Value::Bool(true)) {
            if let Some(off) = finite_f64(ntp.get("clockOffsetInMs")) {
                ctx.push(out, names::NTP_CLOCK_OFFSET, "Sum", off.abs(), probe_attrs);
            }
            if let Some(s) = finite_f64(ntp.get("stratum")) {
                let effective = if !(1.0..=15.0).contains(&s) { 16.0 } else { s };
                ctx.push(out, names::NTP_STRATUM, "Sum", effective, probe_attrs);
            }
            if let Some(sync) = ntp.get("isSynchronized").and_then(Value::as_bool) {
                ctx.push(
                    out,
                    names::NTP_SYNCHRONIZED,
                    "Sum",
                    if sync { 1.0 } else { 0.0 },
                    probe_attrs,
                );
            }
            if let Some(disp) = finite_f64(ntp.get("rootDispersionInMs")) {
                ctx.push(out, names::NTP_ROOT_DISPERSION, "Sum", disp, probe_attrs);
            }
        }
    }
}

/// What a walk measured of a port of a device, of the series that `is_written` says.
fn emit_port_metrics(
    ctx: &MetricEmitCtx<'_>,
    port: &Value,
    probe_attrs: &[(&str, String)],
    is_written: impl Fn(&str) -> bool,
    out: &mut Vec<MonitorMetricPoint>,
) {
    let is_up = port.get("isOperationallyUp").and_then(Value::as_bool);
    let measured = |field: &str| finite_f64(port.get(field));
    let values: Vec<(&str, f64)> = [
        (names::SNMP_INTERFACE_OPER_STATUS, is_up.map(f64::from)),
        (names::SNMP_INTERFACE_IN_BPS, measured("inBitsPerSecond")),
        (names::SNMP_INTERFACE_OUT_BPS, measured("outBitsPerSecond")),
        (
            names::SNMP_INTERFACE_UTILIZATION,
            measured("utilizationPercent"),
        ),
        (names::SNMP_INTERFACE_ERRORS, measured("errorsPerSecond")),
    ]
    .into_iter()
    .filter_map(|(metric, value)| Some((metric, value?)))
    .filter(|(metric, _)| is_written(metric))
    .collect();
    if values.is_empty() {
        return;
    }
    let mut attributes = probe_attrs.to_vec();
    if let Some(name) = port.get("name").and_then(Value::as_str) {
        attributes.push(("interfaceName", name.to_string()));
    }
    if let Some(index) = port.get("interfaceIndex").and_then(Value::as_u64) {
        attributes.push(("interfaceIndex", index.to_string()));
    }
    for (metric, value) in values {
        ctx.push(out, metric, "Sum", value, &attributes);
    }
}

fn emit_probe_app_and_snmp_metrics(
    ctx: &MetricEmitCtx<'_>,
    response: &Value,
    probe_id: Option<Uuid>,
    probe_attrs: &[(&str, String)],
    looked_back_on: &[PortLookedBackOn<'_>],
    out: &mut Vec<MonitorMetricPoint>,
) {
    if let Some(db_metrics) = response
        .pointer("/databaseMonitorResponse/metrics")
        .and_then(Value::as_object)
    {
        for (metric_name, val) in db_metrics {
            if let Some(v) = finite_f64(Some(val)) {
                ctx.push(out, metric_name.as_str(), "Sum", v, probe_attrs);
            }
        }
    }

    if let Some(exec_ms) = positive_f64(
        response
            .pointer("/sqlQueryMonitorResponse/executionTimeInMs")
            .or_else(|| response.pointer("/sqlQueryMonitorResponse/executionTimeInMS")),
    ) {
        ctx.push(out, names::EXECUTION_TIME, "Sum", exec_ms, probe_attrs);
    }

    if let Some(cc) = response
        .get("customCodeMonitorResponse")
        .and_then(Value::as_object)
    {
        if let Some(exec_ms) = finite_f64(
            cc.get("executionTimeInMS")
                .or_else(|| cc.get("executionTimeInMs")),
        ) {
            ctx.push(out, names::EXECUTION_TIME, "Sum", exec_ms, probe_attrs);
        }
    }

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
                let mut attrs = probe_attrs.to_vec();
                if let Some(bt) = entry.get("browserType").and_then(Value::as_str) {
                    attrs.push(("browserType", bt.to_string()));
                }
                if let Some(ss) = entry.get("screenSizeType").and_then(Value::as_str) {
                    attrs.push(("screenSizeType", ss.to_string()));
                }
                ctx.push(out, names::EXECUTION_TIME, "Sum", exec_ms, &attrs);
            }
        }
    }

    collect_captured_metrics(ctx, probe_id, response, out);

    if let Some(snmp) = response.get("snmpResponse").and_then(Value::as_object) {
        let ports = items(snmp.get("interfaces"));
        let (charted, others) = ports.split_at(ports.len().min(MAX_INTERFACE_METRIC_SERIES));
        for port in charted {
            emit_port_metrics(ctx, port, probe_attrs, |_| true, out);
        }
        // A window over the checks of a port has to have them, whichever port it is.
        let others = others.iter().filter(|_| !looked_back_on.is_empty());
        for port in others {
            let is_looked_back_on = |metric: &str| {
                let mut of_metric = looked_back_on.iter().filter(|one| one.metric == metric);
                of_metric.any(|one| interface_matches_scope(port, one.name))
            };
            emit_port_metrics(ctx, port, probe_attrs, is_looked_back_on, out);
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
                let mut oattrs = probe_attrs.to_vec();
                oattrs.push(("oid", oid));
                oattrs.push(("oidName", oid_name));
                ctx.push(out, names::SNMP_OID_VALUE, "Sum", v, &oattrs);
            }
        }
    }
}

/// Extracts all `oneuptime.monitor.*` (and `custom.monitor.*`) metric points for one check. Of a
/// device with very many ports it takes only the first, and of the others what
/// `looked_back_on` says.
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
    looked_back_on: &[PortLookedBackOn<'_>],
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

    let ctx = MetricEmitCtx {
        project_id,
        monitor_id,
        base_attrs: &base_attrs,
        step_id,
        now,
        retention_days,
    };

    if mtype == monitor_type::PROBE_STATUS {
        emit_probe_status_metrics(&ctx, response, &mut out);
        return out;
    }
    if mtype == monitor_type::SERVER {
        emit_server_monitor_metrics(&ctx, response, &mut out);
        return out;
    }

    let probe_attrs: Vec<(&str, String)> = probe_id
        .map(|p| vec![("probeId", p.to_string())])
        .unwrap_or_default();
    emit_probe_network_metrics(&ctx, response, &probe_attrs, &mut out);
    emit_probe_app_and_snmp_metrics(
        &ctx,
        response,
        probe_id,
        &probe_attrs,
        looked_back_on,
        &mut out,
    );
    out
}

/// The rows of `points` as `MetricItemV3` takes them, one JSON object a line.
pub fn serialize_metric_points_ndjson(points: &[MonitorMetricPoint]) -> String {
    let mut ndjson = String::new();
    for pt in points {
        if !pt.value.is_finite() {
            continue;
        }
        let retention = ou_tz::later(pt.time, ChronoDuration::try_days(pt.retention_days.max(1)));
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
            &[],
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

    /// A probe cuts the name that a script gives a metric, but a probe is the customer's own.
    #[test]
    fn the_name_of_a_custom_metric_is_kept_up_to_512_characters_long() {
        let named = |length: usize| {
            let answer = json!({"customCodeMonitorResponse": {
                "capturedMetrics": [{"name": "m".repeat(length), "value": 1}],
            }});
            extract_monitor_metric_points(
                monitor_type::CUSTOM_JS_CODE,
                Uuid::new_v4(),
                Uuid::new_v4(),
                None,
                None,
                None,
                None,
                &answer,
                Utc::now(),
                30,
                &[],
            )
            .into_iter()
            .map(|point| point.name)
            .find(|name| name.starts_with(names::CUSTOM_METRIC_PREFIX))
        };
        for length in [200, 497, 100_000] {
            let whole = format!("{}{}", names::CUSTOM_METRIC_PREFIX, "m".repeat(length));
            let kept: String = whole.chars().take(512).collect();
            assert_eq!(named(length), Some(kept), "{length}");
        }
    }

    /// The names that the guide of the Custom Code monitor keeps from a script. It gives a whole
    /// namespace with its dot.
    fn reserved_in_the_guide() -> Result<Vec<String>, &'static str> {
        const GUIDE: &str = include_str!(
            "../../../../packages/App/FeatureSet/Docs/Content/en/monitor/custom-code-monitor.md"
        );
        let (_, section) = GUIDE
            .split_once("### Reserved attribute keys")
            .ok_or("the guide has no such section")?;
        let of_the_list = section
            .lines()
            .take_while(|line| !line.starts_with('#'))
            .filter(|line| line.starts_with("- "));
        let names = of_the_list.flat_map(|line| line.split('`').skip(1).step_by(2));
        let in_full = |name: &str| match name.strip_suffix('.') {
            Some(namespace) => format!("{namespace}.anything"),
            None => name.to_string(),
        };
        Ok(names.map(in_full).collect())
    }

    #[test]
    fn a_script_writes_every_attribute_but_those_the_guide_reserves() -> Result<(), &'static str> {
        let mut reserved: BTreeSet<String> = reserved_in_the_guide()?.into_iter().collect();
        assert_eq!(reserved.len(), 20, "{reserved:?}");
        // The names that link a series to a resource, whichever kind it is.
        let links = ResourceKind::ALL
            .iter()
            .flat_map(|kind| [kind.id_keys(), kind.name_keys()].concat());
        reserved.extend(links.map(str::to_string));
        let own = [
            "container.id",
            "container.name",
            "host.id",
            "k8s.namespace.name",
            "k8s.node.name",
            "k8s.pod.name",
            "networkDeviceId",
            "region",
            "service.id",
        ];
        let written: Value = reserved
            .iter()
            .map(String::as_str)
            .chain(own)
            .map(|name| (name.to_string(), json!("claimed")))
            .collect();

        let mut dropped = BTreeSet::new();
        let kept = sanitize_custom_attributes(Some(&written), &mut dropped);

        assert_eq!(dropped, reserved);
        assert_eq!(kept.keys().map(String::as_str).collect::<Vec<_>>(), own);
        Ok(())
    }

    #[test]
    fn the_attributes_a_check_dropped_are_said_once_with_the_monitor() {
        let base_attrs = BTreeMap::new();
        let ctx = MetricEmitCtx {
            project_id: Uuid::new_v4(),
            monitor_id: Uuid::new_v4(),
            base_attrs: &base_attrs,
            step_id: None,
            now: Utc::now(),
            retention_days: 30,
        };
        let monitor = ctx.monitor_id;
        let said = |code: Value, page: Value| {
            let response = json!({
                "customCodeMonitorResponse": { "capturedMetrics": [
                    { "name": "queue.depth", "value": 1, "attributes": code },
                    { "name": "queue.age", "value": 2, "attributes": code }
                ] },
                "syntheticMonitorResponse": [{ "capturedMetrics": [
                    { "name": "checkout", "value": 3, "attributes": page }
                ] }]
            });
            let log = ou_testkit::CapturedLog::default();
            let listening = log.listen();
            let mut points = Vec::new();
            collect_captured_metrics(&ctx, None, &response, &mut points);
            drop(listening);
            assert_eq!(points.len(), 3);
            log.lines()
        };
        assert_eq!(
            said(
                json!({ "service.name": "payments-api", "region": "eu" }),
                json!({ "service.name": "payments-api", "iot.fleet.name": "sensors" })
            ),
            [format!("WARN custom metric attributes dropped: these keys are reserved by OneUptime monitor_id={monitor} keys={{\"iot.fleet.name\", \"service.name\"}}")]
        );
        assert_eq!(
            said(
                json!({ "region": "eu" }),
                json!({ "k8s.pod.name": "web-1" })
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn server_online_custom_attr_types_and_execution_time_cover_branches() {
        let pid = Uuid::new_v4();
        let mid = Uuid::new_v4();
        let now = Utc::now();
        // Server monitor with onlyCheckRequestReceivedAt & no basicInfrastructureMetrics -> returns early
        let skip = extract_monitor_metric_points(
            "Server",
            pid,
            mid,
            None,
            None,
            None,
            None,
            &json!({ "onlyCheckRequestReceivedAt": true }),
            now,
            7,
            &[],
        );
        assert!(skip.is_empty());
        // Server monitor with basicInfrastructureMetrics -> emits ONLINE Sum + cpu/mem
        let srv = extract_monitor_metric_points(
            "Server",
            pid,
            mid,
            None,
            None,
            None,
            None,
            &json!({
                "isOnline": true,
                "basicInfrastructureMetrics": {
                    "cpuMetrics": { "percentUsed": 45.0 },
                    "memoryMetrics": { "percentUsed": 60.0 }
                }
            }),
            now,
            7,
            &[],
        );
        assert!(srv.iter().any(|p| p.name == names::ONLINE));

        // Synthetic/Custom JS executionTime + custom metric with bool/number/null attrs
        let js = extract_monitor_metric_points(
            "Custom JavaScript Code",
            pid,
            mid,
            None,
            None,
            None,
            None,
            &json!({
                "customCodeMonitorResponse": {
                    "executionTimeInMS": 150.0,
                    "capturedMetrics": [{
                        "name": "m1",
                        "value": 5,
                        "attributes": { "flag": true, "num": 42, "skip": null }
                    }]
                }
            }),
            now,
            7,
            &[],
        );
        assert!(js.iter().any(|p| p.name == names::EXECUTION_TIME));
        assert!(js
            .iter()
            .any(|p| p.attributes.get("flag").map(String::as_str) == Some("true")));
        assert!(js
            .iter()
            .any(|p| p.attributes.get("num").map(String::as_str) == Some("42")));
    }
}
