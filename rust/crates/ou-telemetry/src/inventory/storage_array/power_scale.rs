//! Dell PowerScale and Isilon: the `powerscale_*` series the Storage Array Agent reads
//! over SNMP (Node's `PowerScaleExtractor`). A OneFS state is a number of its MIB's.

use super::{
    first_said, group, lower, number, owned, positive, whole, ArraySnapshot, Entry, Pattern,
    Severity, DRIVE, HARDWARE, NETWORK_INTERFACE,
};
use crate::inventory::snapshot::Reading;
use crate::pipelines::trim_js;
use ou_config::each_once;
use regex_automata::meta::Regex;
use serde_json::Value;
use std::sync::LazyLock;

const NODE: &str = "Node";
const QUOTA: &str = "Quota";
/// How many nodes a cluster may have. OneFS has 252 at most.
const MAX_NODES: usize = 1_000;

static ONEFS_VERSION: Pattern =
    LazyLock::new(|| Regex::new(r"(?i)\bOneFS\s+v?([0-9]+(?:\.[0-9]+)+)").ok());
static TRAILING_LNN: Pattern = LazyLock::new(|| Regex::new(r"-([0-9]+)$").ok());
static NVME_DEVICE: Pattern = LazyLock::new(|| Regex::new(r"\bnv(d|me)[0-9]").ok());

fn onefs_version<'a>(reading: &Reading<'a>) -> Option<&'a str> {
    group(&ONEFS_VERSION, reading.label("system_description")?, 1)
}

/// A label that is a whole number.
fn digits(reading: &Reading<'_>, label: &str) -> Option<f64> {
    reading
        .label(label)
        .filter(|text| text.bytes().all(|byte| byte.is_ascii_digit()))?
        .parse()
        .ok()
}

/// `parseNodeList`: the nodes "1,2, 3" lists, each once.
fn node_list(nodes: Option<&str>) -> Vec<u64> {
    let nodes = nodes.unwrap_or_default().split(',');
    let mut list = each_once(nodes.filter_map(|node| trim_js(node).parse().ok()));
    list.truncate(MAX_NODES);
    list
}

/// `extractPowerScaleSeries`.
pub(super) fn read(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    match reading.metric {
        "powerscale_cluster_health" => return read_cluster_health(reading, array),
        "powerscale_ifs_total_bytes" => {
            array.capacity_bytes = Some(positive(reading.value));
            return;
        }
        "powerscale_ifs_available_bytes" => {
            array.empty_bytes = Some(positive(reading.value));
            return;
        }
        "powerscale_ifs_used_percent" => {
            array.utilization_percent = Some(reading.value.clamp(0.0, 100.0));
            return;
        }
        metric if metric.starts_with("powerscale_quota_") => return read_quota(reading, array),
        _ => {}
    }
    let Some(node) = reading.label("node") else {
        return;
    };
    match reading.metric {
        "powerscale_fan_speed_rpm"
        | "powerscale_temperature_celsius"
        | "powerscale_power_sensor_reading" => read_sensor(reading, array, node),
        "powerscale_interface_status" => read_interface(reading, array, node),
        metric if metric.starts_with("powerscale_drive_") => read_drive(reading, array, node),
        metric
            if metric.starts_with("powerscale_node_")
                || metric.starts_with("powerscale_protocol_")
                || metric == "powerscale_chassis_service_light" =>
        {
            read_node(reading, array, node);
        }
        _ => {}
    }
}

/// The cluster's health is its one alert, and lists its nodes: one that is down sends
/// nothing itself.
fn read_cluster_health(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let cluster = reading.label("cluster");
    first_said(&mut array.reported_name, cluster);
    first_said(&mut array.system_id, reading.label("cluster_guid"));
    if let Some(version) = onefs_version(reading) {
        first_said(&mut array.os_name, Some("OneFS"));
        first_said(&mut array.os_version, Some(version));
    }
    array.saw_alerts = true;
    let health = reading.value.trunc();
    if health > 0.0 {
        let word = if health == 1.0 {
            "attention".to_string()
        } else if health == 2.0 {
            "down".to_string()
        } else if health == 3.0 {
            "invalid".to_string()
        } else {
            number(health).to_string()
        };
        let severity = if health == 2.0 {
            Severity::Critical
        } else {
            Severity::Warning
        };
        array.open_alert(format!("cluster-health:{word}"), severity);
    }
    let configured = node_list(reading.label("configured_nodes"));
    let Some(cluster) = cluster.filter(|_| !configured.is_empty()) else {
        return;
    };
    array.complete_kinds.insert(NODE);
    let offline = node_list(reading.label("offline_nodes"));
    for lnn in configured {
        let name = format!("{cluster}-{lnn}");
        array.row(reading, NODE, &name, |row| {
            row.name = Some(name.clone());
            row.detail("lnn", lnn);
            if offline.contains(&lnn) {
                row.status = owned(Some("offline"));
            }
        });
    }
}

/// What a quota is of (`QUOTA_TYPES`).
fn quota_type(quota_type: &str) -> &str {
    match quota_type {
        "0" => "default-user",
        "1" => "user",
        "2" => "default-group",
        "3" => "group",
        "4" => "directory",
        "5" => "special",
        other => other,
    }
}

/// `quotaName`: its path, with who it is of when it is not the whole directory's.
fn quota_name(reading: &Reading<'_>) -> Option<String> {
    if let Some(name) = reading.label("quota") {
        return Some(name.to_string());
    }
    let path = reading.label("path")?;
    Some(match (reading.label("type"), reading.label("id")) {
        (None | Some("4"), _) => path.to_string(),
        (Some("1"), Some(id)) => format!("{path} (user {id})"),
        (Some("3"), Some(id)) => format!("{path} (group {id})"),
        (Some(other), _) => format!("{path} ({})", quota_type(other).replacen('-', " ", 1)),
    })
}

/// `getQuotaStatus`.
fn quota_status(
    usage: f64,
    hard: Option<f64>,
    soft: Option<f64>,
    advisory: Option<f64>,
) -> &'static str {
    let set = |limit: Option<f64>| limit.filter(|limit| *limit > 0.0);
    if set(hard).is_some_and(|limit| usage >= limit) {
        "full"
    } else if set(soft).is_some_and(|limit| usage > limit) {
        "over_soft_limit"
    } else if set(advisory).is_some_and(|limit| usage > limit) {
        "over_advisory_limit"
    } else {
        "ok"
    }
}

fn read_quota(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = quota_name(reading) else {
        return;
    };
    let is_usage = reading.metric == "powerscale_quota_usage_bytes";
    if is_usage {
        array.complete_kinds.insert(QUOTA);
    }
    let kind = reading.label("type");
    array.row(reading, QUOTA, &name, |row| {
        row.name = Some(name.clone());
        row.group_name = owned(reading.label("path"));
        row.label("path", reading.label("path"));
        row.component_type = owned(kind.map(quota_type));
        if matches!(kind, Some("1" | "3")) {
            if let Some(owner) = reading
                .label("id")
                .filter(|id| *id != "0")
                .and_then(|id| id.parse().ok())
            {
                row.number("ownerId", owner);
            }
        }
        match reading.metric {
            "powerscale_quota_physical_bytes" => {
                row.number("physicalBytes", whole(reading.value));
            }
            "powerscale_quota_inodes" => row.number("inodes", whole(reading.value)),
            "powerscale_quota_used_percent" => {
                row.number(
                    "usedPercent",
                    (positive(reading.value) * 100.0).round() / 100.0,
                );
                row.label("limit", reading.label("limit"));
            }
            _ if is_usage => read_quota_usage(reading, row),
            _ => {}
        }
    });
}

fn read_quota_usage(reading: &Reading<'_>, row: &mut Entry) {
    let is_yes = |label: &str| reading.label(label) == Some("1");
    let limit = |defined: &str, limit: &str| {
        is_yes(defined)
            .then_some(limit)
            .and_then(|limit| digits(reading, limit))
    };
    let hard = limit("hard_defined", "hard_limit");
    let soft = limit("soft_defined", "soft_limit");
    let advisory = limit("advisory_defined", "advisory_limit");
    let usage = whole(reading.value);
    row.used_bytes = Some(usage);
    row.capacity_bytes = [hard, soft]
        .into_iter()
        .flatten()
        .find(|limit| *limit > 0.0);
    for (detail, limit) in [
        ("hardLimitBytes", hard),
        ("softLimitBytes", soft),
        ("advisoryLimitBytes", advisory),
    ] {
        row.detail(detail, limit.map_or(Value::Null, number));
    }
    if let Some(grace) = digits(reading, "grace_period").filter(|grace| *grace > 0.0) {
        if soft.is_some() {
            row.number("gracePeriodSeconds", grace);
        }
    }
    for (label, detail) in [
        ("includes_snapshots", "includesSnapshots"),
        ("includes_overhead", "includesOverhead"),
    ] {
        if reading.label(label).is_some() {
            row.detail(detail, is_yes(label));
        }
    }
    row.status = owned(Some(quota_status(usage, hard, soft, advisory)));
}

fn read_node(reading: &Reading<'_>, array: &mut ArraySnapshot, node: &str) {
    let protocol = reading.label("protocol");
    let is_protocol = reading.metric.starts_with("powerscale_protocol_");
    if is_protocol && protocol.is_none() {
        return;
    }
    let value = reading.value.trunc();
    array.row(reading, NODE, node, |row| {
        row.name = owned(Some(node));
        if let Some(lnn) = group(&TRAILING_LNN, node, 1).and_then(|lnn| lnn.parse().ok()) {
            row.number("lnn", lnn);
        }
        if let (true, Some(protocol)) = (is_protocol, protocol) {
            let what = if reading.metric == "powerscale_protocol_operations_per_second" {
                "operationsPerSecond"
            } else {
                "latencyUsec"
            };
            row.number(&format!("{what}.{protocol}"), positive(reading.value));
            return;
        }
        row.firmware_version = owned(onefs_version(reading));
        match reading.metric {
            "powerscale_node_health" => {
                let status = if value == 0.0 {
                    "healthy"
                } else if value == 1.0 {
                    "attention"
                } else if value == 2.0 {
                    "offline"
                } else {
                    "unknown"
                };
                row.status = owned(Some(status));
            }
            "powerscale_node_type" => {
                row.component_type = owned(Some(if value == 1.0 {
                    "accelerator"
                } else {
                    "storage"
                }));
            }
            "powerscale_node_read_only" => row.detail("readOnly", value == 1.0),
            "powerscale_node_ifs_read_bytes_per_second" => {
                row.read_bytes_per_sec = Some(positive(reading.value));
            }
            "powerscale_node_ifs_write_bytes_per_second" => {
                row.write_bytes_per_sec = Some(positive(reading.value));
            }
            "powerscale_node_cpu_busy_percent" => {
                let percent = (reading.value.clamp(0.0, 100.0) * 10.0).round() / 10.0;
                row.number("cpuBusyPercent", percent);
            }
            "powerscale_chassis_service_light" => {
                row.model = owned(reading.label("chassis_model"));
                row.label("serialNumber", reading.label("chassis_serial"));
                row.label(
                    "configurationNumber",
                    reading.label("chassis_configuration"),
                );
                // -1 is a chassis with no light.
                if value >= 0.0 {
                    row.detail("serviceLightOn", value == 1.0);
                }
            }
            _ => {}
        }
    });
}

fn read_drive(reading: &Reading<'_>, array: &mut ArraySnapshot, node: &str) {
    let name = reading.label("drive").map(str::to_string).or_else(|| {
        let bay = reading.label("bay").or_else(|| reading.label("perf_bay"))?;
        Some(format!("{node} bay {bay}"))
    });
    let Some(name) = name else {
        return;
    };
    array.row(reading, DRIVE, &name, |row| {
        row.name = Some(name.clone());
        row.group_name = owned(Some(node));
        row.label("node", Some(node));
        if reading.metric == "powerscale_drive_operations_per_second" {
            row.number("operationsPerSecond", positive(reading.value));
            return;
        }
        row.status = lower(reading.label("status"));
        row.capacity_bytes = Some(whole(reading.value));
        row.model = owned(reading.label("model"));
        row.firmware_version = owned(reading.label("firmware"));
        if let Some(bay) = digits(reading, "bay") {
            row.number("bay", bay);
        }
        row.label("serialNumber", reading.label("serial"));
        if let Some(device) = reading.label("device") {
            row.label("device", Some(device));
            if group(&NVME_DEVICE, device, 1).is_some() {
                row.label("protocol", Some("NVMe"));
            }
        }
    });
}

fn read_sensor(reading: &Reading<'_>, array: &mut ArraySnapshot, node: &str) {
    let (sensor_type, label) = match reading.metric {
        "powerscale_fan_speed_rpm" => ("fan", "fan"),
        "powerscale_temperature_celsius" => ("temperature", "sensor"),
        _ => ("power", "power_sensor"),
    };
    let Some(sensor) = reading.label(label) else {
        return;
    };
    let called = reading
        .label(&format!("{label}_description"))
        .unwrap_or(sensor);
    let id = format!("{node}/{sensor_type}/{sensor}");
    array.row(reading, HARDWARE, &id, |row| {
        row.name = Some(format!("{node} {called}"));
        row.group_name = owned(Some(node));
        row.label("node", Some(node));
        row.label("sensor", Some(sensor));
        match sensor_type {
            "fan" => {
                row.component_type = owned(Some("fan"));
                row.number("rpm", whole(reading.value));
            }
            "temperature" => {
                row.component_type = owned(Some("temperature sensor"));
                row.temperature_celsius = Some(reading.value);
            }
            _ => {
                let called = called.to_lowercase();
                let is_current = called.contains("current") || called.contains("amp");
                row.component_type = owned(Some(if is_current {
                    "current sensor"
                } else {
                    "voltage sensor"
                }));
                row.number("reading", reading.value);
                row.label("unit", Some(if is_current { "A" } else { "V" }));
            }
        }
    });
}

fn read_interface(reading: &Reading<'_>, array: &mut ArraySnapshot, node: &str) {
    let Some(port) = reading.label("interface") else {
        return;
    };
    array.row(
        reading,
        NETWORK_INTERFACE,
        &format!("{node}/{port}"),
        |row| {
            row.name = Some(format!("{node} {port}"));
            row.group_name = owned(Some(node));
            row.label("node", Some(node));
            row.label("port", Some(port));
            // IANA's `ifType`.
            row.component_type = owned(Some(match reading.label("interface_type") {
                Some("6") => "ethernet",
                Some("53") => "virtual",
                Some("135") => "vlan",
                Some("161") => "aggregate",
                Some("199") => "infiniband",
                _ => "port",
            }));
            // `ifOperStatus`.
            let state = reading.value.trunc();
            let status = [
                (1.0, "up"),
                (2.0, "down"),
                (3.0, "testing"),
                (5.0, "dormant"),
                (6.0, "not_present"),
                (7.0, "down"),
            ]
            .into_iter()
            .find(|(code, _)| *code == state)
            .map_or("unknown", |(_, word)| word);
            row.status = owned(Some(if reading.label("admin_status") == Some("2") {
                "disabled"
            } else {
                status
            }));
            if let Some(megabits) = digits(reading, "speed_mbps").filter(|speed| *speed > 0.0) {
                row.number("speedBytesPerSec", megabits * 1e6 / 8.0);
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{AnyValue, KeyValue};
    use chrono::Utc;

    fn mk_reading<'a>(metric: &'a str, value: f64, labels: &'a [KeyValue]) -> Reading<'a> {
        Reading {
            scope: "",
            metric,
            value,
            observed_at: Utc::now(),
            is_stale: false,
            labels,
        }
    }

    fn map(pairs: &[(&str, &str)]) -> Vec<KeyValue> {
        pairs
            .iter()
            .map(|(k, v)| KeyValue {
                key: (*k).to_string(),
                value: AnyValue::String((*v).to_string()),
            })
            .collect()
    }

    #[test]
    fn powerscale_extracts_cluster_quotas_nodes_drives_sensors_and_interfaces() {
        let mut array = ArraySnapshot::default();
        let cases = vec![
            (
                "powerscale_cluster_health",
                0.0,
                vec![
                    ("cluster", "isilon-a"),
                    ("cluster_guid", "guid-1"),
                    ("system_description", "Isilon OneFS v9.5.0.4"),
                    ("configured_nodes", "1, 2, 2, bad"),
                    ("offline_nodes", "2"),
                ],
            ),
            ("powerscale_cluster_health", 1.0, vec![]),
            ("powerscale_cluster_health", 2.0, vec![]),
            ("powerscale_cluster_health", 3.0, vec![]),
            ("powerscale_cluster_health", 9.0, vec![]),
            ("powerscale_ifs_total_bytes", 10_000.0, vec![]),
            ("powerscale_ifs_available_bytes", 4_000.0, vec![]),
            ("powerscale_ifs_used_percent", 60.5, vec![]),
            // Quotas: missing labels, explicit quota name, all quota types, statuses & details.
            ("powerscale_quota_usage_bytes", 10.0, vec![]),
            (
                "powerscale_quota_usage_bytes",
                1000.0,
                vec![
                    ("quota", "custom-quota"),
                    ("path", "/ifs/custom"),
                    ("type", "4"),
                    ("hard_defined", "1"),
                    ("hard_limit", "1000"),
                    ("soft_defined", "1"),
                    ("soft_limit", "800"),
                    ("advisory_defined", "1"),
                    ("advisory_limit", "500"),
                    ("grace_period", "86400"),
                    ("includes_snapshots", "1"),
                    ("includes_overhead", "0"),
                ],
            ),
            (
                "powerscale_quota_usage_bytes",
                850.0,
                vec![
                    ("path", "/ifs/u"),
                    ("type", "1"),
                    ("id", "1001"),
                    ("soft_defined", "1"),
                    ("soft_limit", "800"),
                ],
            ),
            (
                "powerscale_quota_usage_bytes",
                600.0,
                vec![
                    ("path", "/ifs/g"),
                    ("type", "3"),
                    ("id", "2002"),
                    ("advisory_defined", "1"),
                    ("advisory_limit", "500"),
                ],
            ),
            (
                "powerscale_quota_usage_bytes",
                100.0,
                vec![("path", "/ifs/du"), ("type", "0")],
            ),
            (
                "powerscale_quota_usage_bytes",
                100.0,
                vec![("path", "/ifs/dg"), ("type", "2")],
            ),
            (
                "powerscale_quota_usage_bytes",
                100.0,
                vec![("path", "/ifs/sp"), ("type", "5")],
            ),
            (
                "powerscale_quota_usage_bytes",
                100.0,
                vec![("path", "/ifs/ot"), ("type", "other")],
            ),
            (
                "powerscale_quota_physical_bytes",
                900.0,
                vec![("path", "/ifs/u"), ("type", "1"), ("id", "1001")],
            ),
            (
                "powerscale_quota_inodes",
                42.0,
                vec![("path", "/ifs/u"), ("type", "1"), ("id", "1001")],
            ),
            (
                "powerscale_quota_used_percent",
                85.126,
                vec![
                    ("path", "/ifs/u"),
                    ("type", "1"),
                    ("id", "1001"),
                    ("limit", "soft"),
                ],
            ),
            (
                "powerscale_quota_other",
                1.0,
                vec![("path", "/ifs/u"), ("type", "4")],
            ),
            // Missing node label.
            ("powerscale_node_health", 0.0, vec![]),
            (
                "powerscale_unknown_metric",
                0.0,
                vec![("node", "isilon-a-1")],
            ),
            // Node metrics and protocols.
            (
                "powerscale_protocol_operations_per_second",
                12.0,
                vec![("node", "isilon-a-1")],
            ),
            (
                "powerscale_protocol_operations_per_second",
                120.0,
                vec![("node", "isilon-a-1"), ("protocol", "smb2")],
            ),
            (
                "powerscale_protocol_latency_usec",
                35.0,
                vec![("node", "isilon-a-1"), ("protocol", "nfs3")],
            ),
            (
                "powerscale_node_health",
                0.0,
                vec![
                    ("node", "isilon-a-1"),
                    ("system_description", "OneFS 9.5.0"),
                ],
            ),
            ("powerscale_node_health", 1.0, vec![("node", "isilon-a-3")]),
            ("powerscale_node_health", 2.0, vec![("node", "isilon-a-4")]),
            ("powerscale_node_health", 9.0, vec![("node", "isilon-a-5")]),
            ("powerscale_node_type", 1.0, vec![("node", "isilon-a-1")]),
            ("powerscale_node_type", 0.0, vec![("node", "isilon-a-3")]),
            (
                "powerscale_node_read_only",
                1.0,
                vec![("node", "isilon-a-1")],
            ),
            (
                "powerscale_node_ifs_read_bytes_per_second",
                500.0,
                vec![("node", "isilon-a-1")],
            ),
            (
                "powerscale_node_ifs_write_bytes_per_second",
                300.0,
                vec![("node", "isilon-a-1")],
            ),
            (
                "powerscale_node_cpu_busy_percent",
                45.67,
                vec![("node", "isilon-a-1")],
            ),
            (
                "powerscale_chassis_service_light",
                1.0,
                vec![
                    ("node", "isilon-a-1"),
                    ("chassis_model", "F600"),
                    ("chassis_serial", "SN1"),
                    ("chassis_configuration", "CFG1"),
                ],
            ),
            (
                "powerscale_chassis_service_light",
                -1.0,
                vec![("node", "isilon-a-3")],
            ),
            ("powerscale_node_other", 1.0, vec![("node", "isilon-a-1")]),
            // Drives.
            (
                "powerscale_drive_capacity_bytes",
                1.0,
                vec![("node", "isilon-a-1")],
            ),
            (
                "powerscale_drive_capacity_bytes",
                4_000_000.0,
                vec![
                    ("node", "isilon-a-1"),
                    ("bay", "1"),
                    ("status", "HEALTHY"),
                    ("model", "SSD-1"),
                    ("firmware", "FW1"),
                    ("serial", "DRV1"),
                    ("device", "/dev/nvme0n1"),
                ],
            ),
            (
                "powerscale_drive_operations_per_second",
                250.0,
                vec![("node", "isilon-a-1"), ("perf_bay", "1")],
            ),
            (
                "powerscale_drive_capacity_bytes",
                2_000_000.0,
                vec![
                    ("node", "isilon-a-1"),
                    ("drive", "bay-2"),
                    ("device", "/dev/da0"),
                ],
            ),
            // Sensors.
            (
                "powerscale_fan_speed_rpm",
                3200.0,
                vec![("node", "isilon-a-1")],
            ),
            (
                "powerscale_fan_speed_rpm",
                3200.0,
                vec![
                    ("node", "isilon-a-1"),
                    ("fan", "fan1"),
                    ("fan_description", "Chassis Fan 1"),
                ],
            ),
            (
                "powerscale_temperature_celsius",
                34.5,
                vec![("node", "isilon-a-1"), ("sensor", "cpu0")],
            ),
            (
                "powerscale_power_sensor_reading",
                12.1,
                vec![
                    ("node", "isilon-a-1"),
                    ("power_sensor", "v12"),
                    ("power_sensor_description", "12V Rail"),
                ],
            ),
            (
                "powerscale_power_sensor_reading",
                5.4,
                vec![
                    ("node", "isilon-a-1"),
                    ("power_sensor", "i1"),
                    ("power_sensor_description", "PSU Current"),
                ],
            ),
            // Interfaces.
            (
                "powerscale_interface_status",
                1.0,
                vec![("node", "isilon-a-1")],
            ),
            (
                "powerscale_interface_status",
                1.0,
                vec![
                    ("node", "isilon-a-1"),
                    ("interface", "ext-1"),
                    ("interface_type", "6"),
                    ("speed_mbps", "10000"),
                ],
            ),
            (
                "powerscale_interface_status",
                2.0,
                vec![
                    ("node", "isilon-a-1"),
                    ("interface", "virt-1"),
                    ("interface_type", "53"),
                ],
            ),
            (
                "powerscale_interface_status",
                3.0,
                vec![
                    ("node", "isilon-a-1"),
                    ("interface", "vlan-1"),
                    ("interface_type", "135"),
                ],
            ),
            (
                "powerscale_interface_status",
                5.0,
                vec![
                    ("node", "isilon-a-1"),
                    ("interface", "agg-1"),
                    ("interface_type", "161"),
                ],
            ),
            (
                "powerscale_interface_status",
                6.0,
                vec![
                    ("node", "isilon-a-1"),
                    ("interface", "ib-1"),
                    ("interface_type", "199"),
                ],
            ),
            (
                "powerscale_interface_status",
                7.0,
                vec![
                    ("node", "isilon-a-1"),
                    ("interface", "oth-1"),
                    ("interface_type", "999"),
                    ("admin_status", "2"),
                ],
            ),
            (
                "powerscale_interface_status",
                99.0,
                vec![("node", "isilon-a-1"), ("interface", "unk-1")],
            ),
        ];

        for (metric, value, pairs) in &cases {
            let labels = map(pairs);
            let reading = mk_reading(metric, *value, &labels);
            read(&reading, &mut array);
        }

        assert_eq!(array.reported_name.as_deref(), Some("isilon-a"));
        assert_eq!(array.os_name.as_deref(), Some("OneFS"));
        assert_eq!(array.os_version.as_deref(), Some("9.5.0.4"));
        assert_eq!(array.capacity_bytes, Some(10_000.0));
        assert_eq!(array.empty_bytes, Some(4_000.0));
        assert_eq!(array.utilization_percent, Some(60.5));
        assert_eq!(array.open_alerts.len(), 4);
        assert!(array.complete_kinds.contains(NODE));
        assert!(array.complete_kinds.contains(QUOTA));
        let full_quota = array
            .entries
            .get(&(QUOTA, "custom-quota".to_string()))
            .map(|row| row.status.as_deref());
        assert_eq!(full_quota, Some(Some("full")));
        let disabled_iface = array
            .entries
            .get(&(NETWORK_INTERFACE, "isilon-a-1/oth-1".to_string()))
            .map(|row| row.status.as_deref());
        assert_eq!(disabled_iface, Some(Some("disabled")));
    }
}
