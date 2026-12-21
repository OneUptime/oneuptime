//! NetApp ONTAP through Harvest: the `netapp_*` series (Node's `OntapExtractor`).
//!
//! Harvest sends an object's state as a label of one series and its health as the value of
//! another, so a row's status is settled once the request's series are all read
//! ([`finish`]). Harvest also says which of ONTAP's objects it listed, which is when a kind
//! is listed whole.

use super::{
    first_said, group, lower, number, owned, positive, whole, ArraySnapshot, Entry, Pattern,
    Severity, CONTROLLER, DRIVE, HARDWARE, NETWORK_INTERFACE, VOLUME,
};
use crate::inventory::js::js_number_to_string;
use crate::inventory::snapshot::Reading;
use crate::pipelines::trim_js;
use regex_automata::meta::Regex;
use std::sync::LazyLock;

const AGGREGATE: &str = "Aggregate";
const SVM: &str = "Svm";
const LUN: &str = "Lun";
const SNAP_MIRROR: &str = "SnapMirror";

const SHELF: &str = "Shelf";
const SENSOR: &str = "Sensor";

/// The Harvest objects each kind is listed from (`KIND_SOURCES`).
const KIND_SOURCES: [(&str, &[&str]); 9] = [
    (VOLUME, &["Rest:Volume"]),
    (LUN, &["Rest:Lun"]),
    (AGGREGATE, &["Rest:Aggregate"]),
    (SVM, &["Rest:SVM"]),
    (SNAP_MIRROR, &["Rest:SnapMirror"]),
    (CONTROLLER, &["Rest:Node"]),
    (DRIVE, &["Rest:Disk"]),
    (HARDWARE, &["Rest:Shelf", "Rest:Sensor"]),
    (NETWORK_INTERFACE, &["Rest:NetPort", "Rest:FCP"]),
];

/// What Amazon FSx for NetApp ONTAP does not have: AWS manages the machine.
const FSX_ABSENT_OBJECTS: [&str; 4] = ["Rest:Disk", "Rest:Shelf", "Rest:Sensor", "Rest:FCP"];

/// The series that are each an open problem, and the labels that tell one from another
/// (`ONTAP_OPEN_PROBLEMS`).
const OPEN_PROBLEMS: [(&str, &[&str]); 11] = [
    ("netapp_health_disk_alerts", &["disk"]),
    ("netapp_health_shelf_alerts", &["shelf", "error_type"]),
    ("netapp_health_node_alerts", &["node"]),
    ("netapp_health_ha_alerts", &["node"]),
    (
        "netapp_health_network_ethernet_port_alerts",
        &["node", "port"],
    ),
    ("netapp_health_network_fc_port_alerts", &["node", "port"]),
    (
        "netapp_health_support_alerts",
        &["node", "name", "resource"],
    ),
    ("netapp_health_lif_alerts", &["svm", "lif"]),
    ("netapp_health_volume_move_alerts", &["svm", "volume"]),
    ("netapp_health_volume_ransomware_alerts", &["volume"]),
    ("netapp_health_license_alerts", &["name"]),
];

/// What the names of an object's performance series end in.
const PERFORMANCE: [&str; 6] = [
    "_read_latency",
    "_write_latency",
    "_read_ops",
    "_write_ops",
    "_read_data",
    "_write_data",
];

/// The parts of a shelf: what their series say after `netapp_shelf_`, the label of their
/// id, their type and what a name calls one (`SHELF_PARTS`).
const SHELF_PARTS: [(&str, &str, &str, &str); 6] = [
    ("psu_", "psu_id", "Power Supply", "PSU"),
    ("fan_", "fan_id", "Fan", "Fan"),
    (
        "temperature_",
        "sensor_id",
        "Temperature Sensor",
        "Temperature",
    ),
    ("voltage_", "sensor_id", "Voltage Sensor", "Voltage"),
    ("module_", "module_id", "Module", "Module"),
    ("sensor_", "sensor_id", "Current Sensor", "Current"),
];

static RELEASE: Pattern = LazyLock::new(|| Regex::new(r"Release\s+([0-9][0-9A-Za-z.]*)").ok());
static BARE_RELEASE: Pattern = LazyLock::new(|| Regex::new(r"^([0-9][0-9A-Za-z.]*)$").ok());
static FSX_CLUSTER: Pattern = LazyLock::new(|| Regex::new(r"(?i)^(FsxId[0-9a-f]{17})$").ok());
static DISK_PLACE: Pattern =
    LazyLock::new(|| Regex::new(r"^([0-9]+\.[0-9]+)\.([0-9]+)(?:\.P[0-9]+)?$").ok());
static FC_SPEED: Pattern = LazyLock::new(|| Regex::new(r"(?i)^([0-9.]+)\s*(G|M)?b").ok());

/// `parseOntapVersion`: "NetApp Release 9.14.1P2: ..." is 9.14.1P2.
fn version_of(full: &str) -> Option<String> {
    owned(group(&RELEASE, full, 1).or_else(|| group(&BARE_RELEASE, trim_js(full), 1)))
}

/// `isFsxClusterName`: AWS names a file system's cluster after its id.
fn is_fsx(cluster: &str) -> bool {
    group(&FSX_CLUSTER, trim_js(cluster), 1).is_some()
}

/// `fcSpeedBytesPerSec`: "16Gb/s" is 2,000,000,000.
fn fc_speed(speed: &str) -> Option<f64> {
    let value: f64 = group(&FC_SPEED, speed, 1)?.parse().ok()?;
    let scale = match group(&FC_SPEED, speed, 2) {
        Some("M" | "m") => 1e6,
        _ => 1e9,
    };
    (value.is_finite() && value > 0.0).then_some(value * scale / 8.0)
}

/// A reading to two places, as the page writes it.
fn written(value: f64) -> String {
    js_number_to_string((value * 100.0).round() / 100.0)
}

/// The unit of a series Harvest declares none for (`ONTAP_UNIT_RULES`, the first that fits).
pub(super) fn unit_of(metric: &str) -> Option<&'static str> {
    let ends = |ends: &[&str]| ends.iter().any(|end| metric.ends_with(end));
    let starts = |starts: &[&str]| starts.iter().any(|start| metric.starts_with(start));
    // `_space`, `_size`, `_size_used`, `_space_available`.
    let is_a_size = || {
        ["_space", "_size"].iter().any(|size| {
            metric.match_indices(size).any(|(index, _)| {
                let rest = &metric[index + size.len()..];
                rest.is_empty()
                    || (rest.len() > 1
                        && rest.starts_with('_')
                        && rest
                            .bytes()
                            .all(|byte| byte.is_ascii_lowercase() || byte == b'_'))
            })
        })
    };
    Some(match metric {
        _ if starts(&["netapp_metadata_"]) || ends(&["_labels", "_status"]) => return None,
        "netapp_disk_stats_average_latency" => "ms",
        "netapp_node_uptime"
        | "netapp_snapmirror_lag_time"
        | "netapp_snapmirror_last_transfer_duration"
        | "netapp_snapmirror_schedule_seconds" => "s",
        "netapp_disk_power_on_hours" => "h",
        "netapp_shelf_fan_rpm" => "rpm",
        "netapp_shelf_temperature_reading" => "°C",
        "netapp_shelf_power" | "netapp_environment_sensor_power" => "W",
        "netapp_nic_rx_bytes" | "netapp_nic_tx_bytes" => "bytes/s",
        "netapp_snapmirror_total_transfer_bytes" => "bytes",
        "netapp_ems_events"
        | "netapp_node_failed_fan"
        | "netapp_node_failed_power"
        | "netapp_fcp_link_failure"
        | "netapp_fcp_loss_of_signal"
        | "netapp_fcp_loss_of_sync"
        | "netapp_fcp_invalid_crc"
        | "netapp_cluster_subsystem_outstanding_alerts" => "count",
        _ if starts(&["netapp_health_"]) && ends(&["_alerts"]) => "count",
        _ if ends(&["_latency"]) => "µs",
        _ if ends(&["_ops"]) => "ops/s",
        _ if ends(&["_data"]) => "bytes/s",
        _ if ends(&["_percent", "_busy"]) => "%",
        _ if ends(&["_timestamp"]) => "s",
        _ if ends(&["_count", "_errors"]) => "count",
        "netapp_aggr_logical_used_wo_snapshots"
        | "netapp_aggr_logical_used_wo_snapshots_flexclones"
        | "netapp_aggr_physical_used_wo_snapshots"
        | "netapp_aggr_physical_used_wo_snapshots_flexclones" => "bytes",
        _ if is_a_size()
            || starts(&[
                "netapp_aggr_efficiency_savings",
                "netapp_aggr_total_logical_used",
                "netapp_aggr_total_physical_used",
            ]) =>
        {
            "bytes"
        }
        _ => return None,
    })
}

/// `extractOntapSeries`.
pub(super) fn read(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let metric = reading.metric;
    if let Some(cluster) = reading.label("cluster") {
        if array.reported_name.is_none() {
            array.reported_name = owned(Some(cluster));
            array.os_name = owned(Some(if is_fsx(cluster) {
                "Amazon FSx for NetApp ONTAP"
            } else {
                "ONTAP"
            }));
        }
    }
    if metric == "netapp_metadata_collector_instances" {
        if reading.label("task").is_none_or(|task| task == "data") {
            listed(array, reading.label("collector"), reading.label("object"));
        }
    } else if metric == "netapp_metadata_component_status" {
        // A collector that found none of an object listed it all the same.
        if reading.label("type") == Some("collector")
            && reading.value == 1.0
            && lower(reading.label("reason")).is_some_and(|reason| reason.contains("no instances"))
        {
            listed(array, reading.label("name"), reading.label("target"));
        }
    } else if let Some((_, key_labels)) = OPEN_PROBLEMS.iter().find(|(name, _)| *name == metric) {
        read_open_problem(reading, array, key_labels);
    } else if metric == "netapp_cluster_new_status" {
        // The nodes say their own health.
    } else if metric.starts_with("netapp_cluster_") {
        first_said(&mut array.system_id, reading.label("uuid"));
    } else if metric.starts_with("netapp_node_") {
        read_node(reading, array);
    } else if metric.starts_with("netapp_aggr_") {
        read_aggregate(reading, array);
    } else if metric.starts_with("netapp_svm_") {
        read_svm(reading, array);
    } else if metric.starts_with("netapp_volume_") {
        read_volume(reading, array);
    } else if metric.starts_with("netapp_lun_") {
        read_lun(reading, array);
    } else if metric.starts_with("netapp_disk_") {
        read_disk(reading, array);
    } else if metric.starts_with("netapp_shelf_") {
        read_shelf(reading, array);
    } else if metric.starts_with("netapp_environment_sensor_") {
        read_sensor(reading, array);
    } else if metric.starts_with("netapp_net_port_") || metric.starts_with("netapp_nic_") {
        read_ethernet_port(reading, array);
    } else if metric.starts_with("netapp_fcp_") {
        read_fc_port(reading, array);
    } else if metric.starts_with("netapp_snapmirror_") {
        read_snap_mirror(reading, array);
    }
}

/// `markListed`.
fn listed(array: &mut ArraySnapshot, collector: Option<&str>, object: Option<&str>) {
    let (Some(collector), Some(object)) = (collector, object) else {
        return;
    };
    let object = format!("{collector}:{object}");
    array.saw_alerts |= object == "Rest:Health";
    array.harvested.insert(object);
}

fn read_open_problem(reading: &Reading<'_>, array: &mut ArraySnapshot, key_labels: &[&str]) {
    if !reading.is_on() {
        return;
    }
    let key = std::iter::once(reading.metric)
        .chain(
            key_labels
                .iter()
                .map(|label| reading.label(label).unwrap_or_default()),
        )
        .collect::<Vec<_>>()
        .join("|");
    let severity = match lower(reading.label("severity")).as_deref() {
        Some("error") => Severity::Critical,
        _ => Severity::Warning,
    };
    array.open_alert(key, severity);
    if reading.metric != "netapp_health_ha_alerts" {
        return;
    }
    if let Some(node) = reading.label("node") {
        array.row(reading, CONTROLLER, node, |row| {
            row.name = owned(Some(node));
            row.detail("takeoverPossible", false);
            row.label("haState", reading.label("state_description"));
        });
    }
}

fn read_node(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(node) = reading.label("node") else {
        return;
    };
    let version = reading.label("version").and_then(version_of);
    if reading.metric == "netapp_node_labels" {
        first_said(&mut array.os_version, version.as_deref());
    }
    array.row(reading, CONTROLLER, node, |row| {
        row.name = owned(Some(node));
        row.component_type = owned(Some("Node"));
        match reading.metric {
            "netapp_node_labels" => {
                row.model = owned(reading.label("model"));
                row.firmware_version = version;
                row.label("haPartner", reading.label("ha_partner"));
                row.label("serial", reading.label("serial"));
                row.label("location", reading.label("location"));
                row.label("warnings", reading.label("warnings"));
            }
            "netapp_node_new_status" => row.detail("healthy", reading.is_on()),
            "netapp_node_avg_processor_busy" => {
                row.number("cpuBusyPercent", positive(reading.value));
            }
            "netapp_node_failed_fan" => row.number("failedFans", whole(reading.value)),
            "netapp_node_failed_power" => row.number("failedPowerSupplies", whole(reading.value)),
            "netapp_node_uptime" => row.number("uptimeSeconds", whole(reading.value)),
            _ => {}
        }
    });
}

fn read_aggregate(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(aggregate) = reading.label("aggr") else {
        return;
    };
    let bytes = whole(reading.value);
    array.row(reading, AGGREGATE, aggregate, |row| {
        row.name = owned(Some(aggregate));
        row.group_name = owned(reading.label("node"));
        match reading.metric {
            "netapp_aggr_labels" => {
                row.component_type = reading.label("type").map(str::to_uppercase);
                row.label("state", lower(reading.label("state")).as_deref());
                if let Some(encrypted) = reading.label("is_encrypted") {
                    row.detail("isEncrypted", encrypted == "true");
                }
            }
            "netapp_aggr_new_status" => row.detail("online", reading.is_on()),
            "netapp_aggr_space_total" => row.capacity_bytes = Some(bytes),
            "netapp_aggr_space_used" => row.used_bytes = Some(bytes),
            "netapp_aggr_space_available" => row.number("availableBytes", bytes),
            "netapp_aggr_inode_used_percent" => {
                row.number("inodeUsedPercent", positive(reading.value));
            }
            "netapp_aggr_logical_used_wo_snapshots_flexclones" => {
                row.number("logicalUsedBytes", bytes);
            }
            "netapp_aggr_physical_used_wo_snapshots_flexclones" => {
                row.number("physicalUsedBytes", bytes);
            }
            metric => row.performance(PERFORMANCE, metric, reading.value),
        }
    });
}

fn read_svm(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(svm) = reading.label("svm") else {
        return;
    };
    array.row(reading, SVM, svm, |row| {
        row.name = owned(Some(svm));
        match reading.metric {
            "netapp_svm_labels" => {
                row.component_type = owned(reading.label("type"));
                row.label("svmType", lower(reading.label("type")).as_deref());
                row.label("state", lower(reading.label("state")).as_deref());
                let protocols: Vec<&str> = [
                    ("nfs_protocol_enabled", "NFS"),
                    ("cifs_protocol_enabled", "SMB"),
                    ("iscsi_service_enabled", "iSCSI"),
                ]
                .into_iter()
                .filter(|(label, _)| reading.label(label) == Some("true"))
                .map(|(_, protocol)| protocol)
                .collect();
                if !protocols.is_empty() {
                    row.detail("protocols", protocols.join(", "));
                }
            }
            "netapp_svm_new_status" => row.detail("running", reading.is_on()),
            metric if metric.starts_with("netapp_svm_vol_") => {
                row.performance(PERFORMANCE, metric, reading.value);
            }
            _ => {}
        }
    });
}

fn read_volume(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let (Some(volume), Some(svm)) = (reading.label("volume"), reading.label("svm")) else {
        return;
    };
    let bytes = whole(reading.value);
    array.row(reading, VOLUME, &format!("{svm}:{volume}"), |row| {
        row.name = owned(Some(volume));
        row.group_name = owned(Some(svm));
        row.label("aggregate", reading.label("aggr"));
        // A FlexGroup's nodes are a list: its first.
        row.label(
            "node",
            reading
                .label("node")
                .and_then(|nodes| nodes.split(',').next())
                .map(trim_js)
                .filter(|node| !node.is_empty()),
        );
        row.label("style", reading.label("style"));
        match reading.metric {
            "netapp_volume_labels" => {
                row.component_type = owned(reading.label("type"));
                row.label("state", lower(reading.label("state")).as_deref());
                row.label("junctionPath", reading.label("junction_path"));
                row.label("snapshotPolicy", reading.label("snapshot_policy"));
                if let Some(root) = reading.label("svm_root") {
                    row.detail("svmRoot", root == "true" || root == "Yes");
                }
            }
            "netapp_volume_new_status" => row.detail("online", reading.is_on()),
            "netapp_volume_size_total" => row.capacity_bytes = Some(bytes),
            "netapp_volume_size_used" => row.used_bytes = Some(bytes),
            "netapp_volume_size_available" => row.number("availableBytes", bytes),
            "netapp_volume_size_used_percent" => {
                row.number("usedPercent", positive(reading.value));
            }
            "netapp_volume_snapshots_size_used" => row.number("snapshotUsedBytes", bytes),
            "netapp_volume_sis_total_saved_percent" => {
                let saved = positive(reading.value).min(99.99);
                row.data_reduction_ratio = Some(100.0 / (100.0 - saved));
            }
            metric => row.performance(PERFORMANCE, metric, reading.value),
        }
    });
}

fn read_lun(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let (Some(lun), Some(volume), Some(svm)) = (
        reading.label("lun"),
        reading.label("volume"),
        reading.label("svm"),
    ) else {
        return;
    };
    let id = format!("{svm}:/vol/{volume}/{lun}");
    array.row(reading, LUN, &id, |row| {
        row.group_name = owned(Some(svm));
        row.label("lun", Some(lun));
        row.label("volume", Some(volume));
        row.label("node", reading.label("node"));
        // Only the configuration's series say the qtree; the performance's leave it out.
        if matches!(
            reading.metric,
            "netapp_lun_labels"
                | "netapp_lun_new_status"
                | "netapp_lun_size"
                | "netapp_lun_size_used"
        ) {
            let qtree = reading.label("qtree");
            row.label("qtree", qtree);
            row.name = Some(qtree.map_or_else(
                || format!("/vol/{volume}/{lun}"),
                |qtree| format!("/vol/{volume}/{qtree}/{lun}"),
            ));
        }
        match reading.metric {
            "netapp_lun_labels" => {
                row.label("state", lower(reading.label("state")).as_deref());
                row.label("serialHex", reading.label("serial_hex"));
            }
            "netapp_lun_new_status" => row.detail("online", reading.is_on()),
            "netapp_lun_size" => row.capacity_bytes = Some(whole(reading.value)),
            "netapp_lun_size_used" => row.used_bytes = Some(whole(reading.value)),
            metric => row.performance(PERFORMANCE, metric, reading.value),
        }
    });
}

fn read_disk(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(disk) = reading.label("disk") else {
        return;
    };
    array.row(reading, DRIVE, disk, |row| {
        row.name = owned(Some(disk));
        match reading.metric {
            "netapp_disk_labels" => {
                row.model = owned(reading.label("model"));
                row.component_type = owned(reading.label("type"));
                row.label(
                    "containerType",
                    lower(reading.label("container_type")).as_deref(),
                );
                // "1.0.14" is bay 14 of shelf 1.0.
                let shelf = group(&DISK_PLACE, disk, 1);
                let bay = reading
                    .label("shelf_bay")
                    .or_else(|| group(&DISK_PLACE, disk, 2));
                row.group_name = owned(shelf);
                let place: Vec<&str> = [shelf, bay].into_iter().flatten().collect();
                if !place.is_empty() {
                    row.detail("shelfBay", place.join(" / "));
                }
                row.label(
                    "ownerNode",
                    reading
                        .label("owner_node")
                        .or_else(|| reading.label("node")),
                );
                row.label("outage", reading.label("outage"));
                row.label("serial", reading.label("serial_number"));
            }
            "netapp_disk_new_status" => row.detail("healthy", reading.is_on()),
            "netapp_disk_usable_size" => row.capacity_bytes = Some(whole(reading.value)),
            _ => {}
        }
    });
}

fn read_shelf(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(shelf) = reading.label("shelf") else {
        return;
    };
    let metric = reading.metric;
    let says = metric.strip_prefix("netapp_shelf_").unwrap_or_default();
    if let Some((_, id_label, part_type, noun)) = SHELF_PARTS
        .iter()
        .find(|(family, ..)| says.starts_with(family))
    {
        if let Some(id) = reading.label(id_label) {
            read_shelf_part(
                reading,
                array,
                shelf,
                &format!("{shelf} {noun} {id}"),
                part_type,
            );
        }
        return;
    }
    array.row(reading, HARDWARE, shelf, |row| {
        row.name = owned(Some(shelf));
        row.component_type = owned(Some(SHELF));
        match metric {
            "netapp_shelf_labels" => {
                row.model = owned(reading.label("model"));
                row.label("state", lower(reading.label("state")).as_deref());
                row.label(
                    "moduleType",
                    reading
                        .label("module_type")
                        .map(str::to_uppercase)
                        .as_deref(),
                );
                row.label("serial", reading.label("serial_number"));
            }
            "netapp_shelf_new_status" => row.detail("online", reading.is_on()),
            "netapp_shelf_disk_count" => row.number("diskCount", whole(reading.value)),
            _ => {}
        }
    });
}

fn read_shelf_part(
    reading: &Reading<'_>,
    array: &mut ArraySnapshot,
    shelf: &str,
    name: &str,
    part_type: &str,
) {
    let metric = reading.metric;
    array.row(reading, HARDWARE, name, |row| {
        row.name = owned(Some(name));
        row.component_type = owned(Some(part_type));
        row.group_name = owned(Some(shelf));
        row.label("location", reading.label("location"));
        if metric.ends_with("_labels") {
            row.label("partStatus", lower(reading.label("status")).as_deref());
            row.label("serial", reading.label("serial"));
            row.model = owned(reading.label("type"));
        } else if metric.ends_with("_status") {
            row.detail("normal", reading.is_on());
        } else if metric == "netapp_shelf_temperature_reading" {
            row.temperature_celsius = Some(reading.value);
        } else if metric.ends_with("_reading") {
            row.detail("reading", written(reading.value));
        } else if metric == "netapp_shelf_fan_rpm" {
            row.number("rpm", positive(reading.value));
        }
    });
}

/// `getSensorStatus`: a sensor's state in the words a part's status is read by.
fn sensor_status(state: &str) -> String {
    let word = trim_js(state).to_lowercase();
    let status = if word == "normal" || word == "ok" {
        "normal"
    } else if word.contains("crit") {
        "critical"
    } else if word.contains("warn") {
        "degraded"
    } else if word.contains("fail") || word.contains("fault") {
        "failed"
    } else {
        return word;
    };
    status.to_string()
}

fn read_sensor(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let (Some(sensor), Some(node)) = (reading.label("sensor"), reading.label("node")) else {
        return;
    };
    let name = format!("{node} {sensor}");
    array.row(reading, HARDWARE, &name, |row| {
        row.name = Some(name.clone());
        row.component_type = owned(Some(SENSOR));
        row.group_name = owned(Some(node));
        row.label("sensorType", reading.label("type"));
        match reading.metric {
            "netapp_environment_sensor_status" => {
                let state = reading
                    .label("threshold_state")
                    .or_else(|| reading.label("discrete_state"));
                row.status = match state {
                    Some(state) => Some(sensor_status(state)),
                    None => reading.is_on().then(|| "normal".to_string()),
                };
                row.label(
                    "thresholdState",
                    state.filter(|_| row.status.as_deref() != Some("normal")),
                );
            }
            "netapp_environment_sensor_threshold_value" => {
                let value = written(reading.value);
                row.detail(
                    "reading",
                    match reading.label("unit") {
                        Some(unit) => format!("{value}\u{a0}{unit}"),
                        None => value,
                    },
                );
            }
            _ => {}
        }
    });
}

fn read_ethernet_port(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let port = reading.label("port").or_else(|| reading.label("nic"));
    let (Some(node), Some(port)) = (reading.label("node"), port) else {
        return;
    };
    let name = format!("{node}:{port}");
    let value = positive(reading.value);
    array.row(reading, NETWORK_INTERFACE, &name, |row| {
        row.name = Some(name.clone());
        row.component_type = owned(Some("Ethernet"));
        row.group_name = owned(Some(node));
        match reading.metric {
            "netapp_net_port_status" => {
                row.status = owned(Some(if reading.is_on() {
                    "up"
                } else if reading.label("admin_up") == Some("false") {
                    "disabled"
                } else {
                    "down"
                }));
                let megabits = reading
                    .label("op_speed")
                    .and_then(|speed| speed.parse::<f64>().ok())
                    .filter(|speed| speed.is_finite() && *speed > 0.0);
                if let Some(megabits) = megabits {
                    row.number("speedBytesPerSec", megabits * 1e6 / 8.0);
                }
                row.label("services", reading.label("role"));
                row.label("portType", reading.label("port_type"));
            }
            "netapp_nic_rx_bytes" => row.number("receivedBytesPerSec", value),
            "netapp_nic_tx_bytes" => row.number("transmittedBytesPerSec", value),
            "netapp_nic_util_percent" => row.number("utilizationPercent", value),
            "netapp_nic_rx_total_errors" => row.number("receiveErrors", value),
            "netapp_nic_tx_total_errors" => row.number("transmitErrors", value),
            _ => {}
        }
    });
}

fn read_fc_port(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let (Some(node), Some(port)) = (reading.label("node"), reading.label("port")) else {
        return;
    };
    let name = format!("{node}:{port}");
    let value = positive(reading.value);
    array.row(reading, NETWORK_INTERFACE, &name, |row| {
        row.name = Some(name.clone());
        row.component_type = owned(Some("Fibre Channel"));
        row.group_name = owned(Some(node));
        if let Some(speed) = reading.label("speed").and_then(fc_speed) {
            row.number("speedBytesPerSec", speed);
        }
        match reading.metric {
            "netapp_fcp_labels" => {
                row.status = lower(reading.label("state")).map(|state| {
                    if state == "offlined_by_user" || reading.label("enabled") == Some("false") {
                        "disabled".to_string()
                    } else {
                        state
                    }
                });
                row.label("fabric", reading.label("fabric_name"));
                row.label("services", Some("FC"));
            }
            // What hosts write, the port receives.
            "netapp_fcp_write_data" => row.number("receivedBytesPerSec", value),
            "netapp_fcp_read_data" => row.number("transmittedBytesPerSec", value),
            "netapp_fcp_util_percent" => row.number("utilizationPercent", value),
            "netapp_fcp_link_failure" => row.number("linkFailures", value),
            _ => {}
        }
    });
}

fn read_snap_mirror(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let (Some(id), Some(destination)) = (
        reading.label("relationship_id"),
        reading.label("destination_location"),
    ) else {
        return;
    };
    let value = positive(reading.value);
    array.row(reading, SNAP_MIRROR, id, |row| {
        row.name = owned(Some(destination));
        row.label("source", reading.label("source_location"));
        row.label("sourceCluster", reading.label("source_cluster"));
        match reading.metric {
            "netapp_snapmirror_labels" => {
                match reading.label("healthy") {
                    Some("true") => row.status = owned(Some("healthy")),
                    Some("false") => {
                        row.status = owned(Some("unhealthy"));
                        row.status_detail = owned(reading.label("unhealthy_reason"));
                    }
                    _ => {}
                }
                for (label, detail) in [
                    ("schedule", "schedule"),
                    ("relationship_state", "relationshipState"),
                    ("relationship_status", "relationshipStatus"),
                    ("policy_type", "policyType"),
                    ("relationship_type", "relationshipType"),
                ] {
                    row.label(detail, reading.label(label));
                }
            }
            "netapp_snapmirror_lag_time" => row.replication_lag_ms = Some(value * 1000.0),
            "netapp_snapmirror_schedule_seconds" => row.number("scheduleSeconds", value),
            "netapp_snapmirror_last_transfer_size" => {
                row.number("lastTransferSizeBytes", whole(value));
            }
            "netapp_snapmirror_last_transfer_duration" => {
                row.number("lastTransferDurationSeconds", value);
            }
            _ => {}
        }
    });
}

/// `finishOntapBatch`.
pub(super) fn finish(array: &mut ArraySnapshot) {
    // ONTAP's own SVMs hold no one's data.
    array.entries.retain(|_, row| {
        row.kind != SVM
            || !row
                .text_of("svmType")
                .is_some_and(|svm_type| ["admin", "node", "system"].contains(&svm_type))
    });
    for row in array.entries.values_mut() {
        match row.kind {
            CONTROLLER => finish_node(row),
            AGGREGATE | VOLUME | LUN => finish_state(row, "online", "online", "offline"),
            SVM => finish_state(row, "running", "running", "stopped"),
            DRIVE => finish_disk(row),
            HARDWARE => match row.component_type.as_deref() {
                Some(SHELF) => finish_state(row, "online", "online", "offline"),
                Some(SENSOR) => finish_sensor(row),
                _ => finish_shelf_part(row),
            },
            SNAP_MIRROR if row.status.as_deref() == Some("unhealthy") => {
                let reason = row.status_detail.clone();
                row.label("statusReason", reason.as_deref());
            }
            NETWORK_INTERFACE => finish_port(row),
            _ => {}
        }
    }
    finish_capacity(array);
    let is_on_fsx = array.reported_name.as_deref().is_some_and(is_fsx);
    for (kind, sources) in KIND_SOURCES {
        let is_whole = sources
            .iter()
            .filter(|source| !is_on_fsx || !FSX_ABSENT_OBJECTS.contains(source))
            .all(|source| array.harvested.contains(*source));
        // A kind FSx has none of is listed whole: there is nothing of it to list.
        if is_whole && !array.harvested.is_empty() {
            array.complete_kinds.insert(kind);
        }
    }
}

/// `finishNode`.
fn finish_node(row: &mut Entry) {
    let Some(is_healthy) = row.flag_of("healthy") else {
        return;
    };
    if !is_healthy {
        row.status = owned(Some("unhealthy"));
        return;
    }
    let failed = row.number_of("failedFans").unwrap_or_default()
        + row.number_of("failedPowerSupplies").unwrap_or_default();
    if failed <= 0.0 {
        row.status = owned(Some("healthy"));
        return;
    }
    row.status = owned(Some("degraded"));
    if let Some(problems) = row.text_of("warnings").and_then(node_problems) {
        row.label("statusReason", Some(&problems));
        row.status_detail = Some(problems);
    }
}

/// `getNodeProblems`: what is wrong in "There are no failed fans; 1 power supply failed".
fn node_problems(warnings: &str) -> Option<String> {
    let problems: Vec<&str> = warnings
        .split(';')
        .map(trim_js)
        .filter(|part| {
            let lower = part.to_lowercase();
            !lower.is_empty()
                && lower != "normal"
                && lower != "false"
                && !lower.starts_with("there are no failed")
        })
        .collect();
    (!problems.is_empty()).then(|| problems.join("; "))
}

/// `finishState`: what it says of its state, else whether it is up.
fn finish_state(row: &mut Entry, flag: &str, up: &str, down: &str) {
    let status = row
        .text_of("state")
        .or_else(|| row.flag_of(flag).map(|is_up| if is_up { up } else { down }));
    if let Some(status) = owned(status) {
        row.status = Some(status);
    }
}

/// `finishDisk`.
fn finish_disk(row: &mut Entry) {
    let container = owned(row.text_of("containerType"));
    let is_healthy = row.flag_of("healthy");
    match container.as_deref() {
        container if container == Some("broken") || is_healthy == Some(false) => {
            row.status = owned(Some("broken"));
            row.status_detail = owned(row.text_of("outage"));
            let reason = row.status_detail.clone();
            row.label("statusReason", reason.as_deref());
        }
        Some("unassigned" | "spare") => row.status = container,
        Some(_) => row.status = owned(Some("healthy")),
        None if is_healthy == Some(true) => row.status = owned(Some("healthy")),
        None => {}
    }
}

/// `finishSensor`.
fn finish_sensor(row: &mut Entry) {
    let Some(state) = row.text_of("thresholdState") else {
        return;
    };
    let reason = match row.text_of("reading") {
        Some(reading) => format!("{state}, {reading}"),
        None => state.to_string(),
    };
    row.label("statusReason", Some(&reason));
}

/// `finishShelfPart`.
fn finish_shelf_part(row: &mut Entry) {
    let status = row.text_of("partStatus").or_else(|| {
        row.flag_of("normal")
            .map(|is_normal| if is_normal { "normal" } else { "error" })
    });
    if let Some(status) = owned(status) {
        row.status = Some(status);
    }
}

/// `finishPort`: Harvest counts a minute's errors.
fn finish_port(row: &mut Entry) {
    let errors: Vec<f64> = ["receiveErrors", "transmitErrors", "linkFailures"]
        .into_iter()
        .filter_map(|detail| row.number_of(detail))
        .collect();
    if !errors.is_empty() {
        row.detail("errorsPerSec", number(errors.iter().sum::<f64>() / 60.0));
    }
}

/// `finishCapacity`: the cluster's space is its aggregates' together.
fn finish_capacity(array: &mut ArraySnapshot) {
    let (mut capacity, mut used) = (None, None);
    let (mut logical, mut physical) = (0.0, 0.0);
    let add = |sum: &mut Option<f64>, value: Option<f64>| {
        if let Some(value) = value {
            *sum = Some(sum.unwrap_or_default() + value);
        }
    };
    for row in array.entries.values_mut() {
        if row.kind != AGGREGATE {
            continue;
        }
        add(&mut capacity, row.capacity_bytes);
        add(&mut used, row.used_bytes);
        let held = row
            .number_of("logicalUsedBytes")
            .zip(row.number_of("physicalUsedBytes"))
            .filter(|(_, physical)| *physical > 0.0);
        if let Some((row_logical, row_physical)) = held {
            logical += row_logical;
            physical += row_physical;
            row.data_reduction_ratio = Some(row_logical / row_physical);
        }
    }
    if let Some(capacity) = capacity {
        array.capacity_bytes = Some(capacity);
        if let Some(used) = used {
            array.empty_bytes = Some(positive(capacity - used));
            array.utilization_percent = Some(if capacity > 0.0 {
                used / capacity * 100.0
            } else {
                0.0
            });
        }
    }
    if physical > 0.0 {
        array.data_reduction_ratio = Some(logical / physical);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{AnyValue, KeyValue};
    use chrono::Utc;

    fn mk<'a>(metric: &'a str, value: f64, labels: &'a [KeyValue]) -> Reading<'a> {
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
    fn unit_version_fsx_and_fc_speed_helpers_cover_all_variants() {
        assert_eq!(unit_of("netapp_metadata_collector_instances"), None);
        assert_eq!(unit_of("netapp_node_labels"), None);
        assert_eq!(unit_of("netapp_disk_stats_average_latency"), Some("ms"));
        assert_eq!(unit_of("netapp_node_uptime"), Some("s"));
        assert_eq!(unit_of("netapp_disk_power_on_hours"), Some("h"));
        assert_eq!(unit_of("netapp_shelf_fan_rpm"), Some("rpm"));
        assert_eq!(unit_of("netapp_shelf_temperature_reading"), Some("°C"));
        assert_eq!(unit_of("netapp_shelf_power"), Some("W"));
        assert_eq!(unit_of("netapp_nic_rx_bytes"), Some("bytes/s"));
        assert_eq!(
            unit_of("netapp_snapmirror_total_transfer_bytes"),
            Some("bytes")
        );
        assert_eq!(unit_of("netapp_ems_events"), Some("count"));
        assert_eq!(unit_of("netapp_health_ha_alerts"), Some("count"));
        assert_eq!(unit_of("netapp_volume_read_latency"), Some("µs"));
        assert_eq!(unit_of("netapp_volume_read_ops"), Some("ops/s"));
        assert_eq!(unit_of("netapp_volume_read_data"), Some("bytes/s"));
        assert_eq!(unit_of("netapp_node_cpu_busy"), Some("%"));
        assert_eq!(unit_of("netapp_snapmirror_timestamp"), Some("s"));
        assert_eq!(unit_of("netapp_nic_rx_total_errors"), Some("count"));
        assert_eq!(
            unit_of("netapp_aggr_logical_used_wo_snapshots"),
            Some("bytes")
        );
        assert_eq!(unit_of("netapp_volume_size_total"), Some("bytes"));
        assert_eq!(unit_of("netapp_aggr_efficiency_savings"), Some("bytes"));
        assert_eq!(unit_of("netapp_something_else"), None);

        assert_eq!(
            version_of("NetApp Release 9.14.1P2: Mon Jan 01"),
            Some("9.14.1P2".to_string())
        );
        assert_eq!(version_of("9.14.1"), Some("9.14.1".to_string()));
        assert_eq!(version_of("unknown"), None);

        assert!(is_fsx("FsxId0123456789abcdef0"));
        assert!(!is_fsx("ontap-prod"));

        assert_eq!(fc_speed("16Gb/s"), Some(2_000_000_000.0));
        assert_eq!(fc_speed("1000Mb/s"), Some(125_000_000.0));
        assert_eq!(fc_speed("auto"), None);
        assert_eq!(fc_speed("0Gb/s"), None);
    }

    #[test]
    fn ontap_extracts_all_objects_problems_ports_shelves_and_finishes_capacity() {
        let mut array = ArraySnapshot::default();
        let cases: Vec<(&str, f64, Vec<(&str, &str)>)> = vec![
            (
                "netapp_cluster_labels",
                1.0,
                vec![("cluster", "ontap-01"), ("uuid", "clu-uuid-1")],
            ),
            (
                "netapp_cluster_new_status",
                1.0,
                vec![("cluster", "ontap-01")],
            ),
            (
                "netapp_metadata_collector_instances",
                5.0,
                vec![("collector", "Rest"), ("object", "Health")],
            ),
            (
                "netapp_metadata_component_status",
                1.0,
                vec![
                    ("type", "collector"),
                    ("name", "Rest"),
                    ("target", "Lun"),
                    ("reason", "no instances found"),
                ],
            ),
            (
                "netapp_health_ha_alerts",
                1.0,
                vec![
                    ("node", "n1"),
                    ("severity", "error"),
                    ("state_description", "takeover disabled"),
                ],
            ),
            ("netapp_health_ha_alerts", 0.0, vec![("node", "n1")]),
            (
                "netapp_health_disks_alerts",
                1.0,
                vec![("disk", "1.0.1"), ("severity", "warning")],
            ),
            (
                "netapp_node_labels",
                1.0,
                vec![
                    ("node", "n1"),
                    ("model", "AFF-A400"),
                    ("version", "NetApp Release 9.14.1P2: Jan"),
                    ("ha_partner", "n2"),
                    ("serial", "SN1"),
                    ("location", "rack-1"),
                    (
                        "warnings",
                        "There are no failed fans; 1 power supply failed",
                    ),
                ],
            ),
            ("netapp_node_new_status", 1.0, vec![("node", "n1")]),
            ("netapp_node_avg_processor_busy", 42.5, vec![("node", "n1")]),
            ("netapp_node_failed_fan", 0.0, vec![("node", "n1")]),
            ("netapp_node_failed_power", 1.0, vec![("node", "n1")]),
            ("netapp_node_uptime", 86400.0, vec![("node", "n1")]),
            ("netapp_node_other", 1.0, vec![("node", "n1")]),
            ("netapp_node_new_status", 0.0, vec![("node", "n2")]),
            ("netapp_node_new_status", 1.0, vec![("node", "n3")]),
            ("netapp_node_new_status", 1.0, vec![]),
            (
                "netapp_aggr_labels",
                1.0,
                vec![
                    ("aggr", "aggr1"),
                    ("node", "n1"),
                    ("type", "ssd"),
                    ("state", "online"),
                    ("is_encrypted", "true"),
                ],
            ),
            ("netapp_aggr_new_status", 1.0, vec![("aggr", "aggr1")]),
            ("netapp_aggr_space_total", 10_000.0, vec![("aggr", "aggr1")]),
            ("netapp_aggr_space_used", 4_000.0, vec![("aggr", "aggr1")]),
            (
                "netapp_aggr_space_available",
                6_000.0,
                vec![("aggr", "aggr1")],
            ),
            (
                "netapp_aggr_inode_used_percent",
                12.0,
                vec![("aggr", "aggr1")],
            ),
            (
                "netapp_aggr_logical_used_wo_snapshots_flexclones",
                8_000.0,
                vec![("aggr", "aggr1")],
            ),
            (
                "netapp_aggr_physical_used_wo_snapshots_flexclones",
                2_000.0,
                vec![("aggr", "aggr1")],
            ),
            ("netapp_aggr_read_ops", 50.0, vec![("aggr", "aggr1")]),
            ("netapp_aggr_space_total", 1.0, vec![]),
            (
                "netapp_svm_labels",
                1.0,
                vec![
                    ("svm", "svm_data"),
                    ("type", "data"),
                    ("state", "running"),
                    ("nfs_protocol_enabled", "true"),
                    ("cifs_protocol_enabled", "true"),
                    ("iscsi_service_enabled", "true"),
                ],
            ),
            ("netapp_svm_new_status", 1.0, vec![("svm", "svm_data")]),
            ("netapp_svm_vol_read_ops", 100.0, vec![("svm", "svm_data")]),
            ("netapp_svm_other", 1.0, vec![("svm", "svm_data")]),
            (
                "netapp_svm_labels",
                1.0,
                vec![("svm", "svm_admin"), ("type", "admin")],
            ),
            ("netapp_svm_new_status", 0.0, vec![("svm", "svm_stopped")]),
            ("netapp_svm_new_status", 1.0, vec![]),
            (
                "netapp_volume_labels",
                1.0,
                vec![
                    ("volume", "vol1"),
                    ("svm", "svm_data"),
                    ("aggr", "aggr1"),
                    ("node", "n1, n2"),
                    ("style", "flexvol"),
                    ("type", "rw"),
                    ("state", "online"),
                    ("junction_path", "/vol1"),
                    ("snapshot_policy", "default"),
                    ("svm_root", "true"),
                ],
            ),
            (
                "netapp_volume_new_status",
                1.0,
                vec![("volume", "vol1"), ("svm", "svm_data")],
            ),
            (
                "netapp_volume_size_total",
                5000.0,
                vec![("volume", "vol1"), ("svm", "svm_data")],
            ),
            (
                "netapp_volume_size_used",
                2500.0,
                vec![("volume", "vol1"), ("svm", "svm_data")],
            ),
            (
                "netapp_volume_size_available",
                2500.0,
                vec![("volume", "vol1"), ("svm", "svm_data")],
            ),
            (
                "netapp_volume_size_used_percent",
                50.0,
                vec![("volume", "vol1"), ("svm", "svm_data")],
            ),
            (
                "netapp_volume_snapshots_size_used",
                500.0,
                vec![("volume", "vol1"), ("svm", "svm_data")],
            ),
            (
                "netapp_volume_sis_total_saved_percent",
                50.0,
                vec![("volume", "vol1"), ("svm", "svm_data")],
            ),
            (
                "netapp_volume_read_ops",
                11.0,
                vec![("volume", "vol1"), ("svm", "svm_data")],
            ),
            ("netapp_volume_size_total", 1.0, vec![]),
            (
                "netapp_lun_labels",
                1.0,
                vec![
                    ("lun", "lun0"),
                    ("volume", "vol1"),
                    ("svm", "svm_data"),
                    ("qtree", "q1"),
                    ("node", "n1"),
                    ("state", "online"),
                    ("serial_hex", "deadbeef"),
                ],
            ),
            (
                "netapp_lun_new_status",
                1.0,
                vec![("lun", "lun0"), ("volume", "vol1"), ("svm", "svm_data")],
            ),
            (
                "netapp_lun_size",
                2048.0,
                vec![("lun", "lun0"), ("volume", "vol1"), ("svm", "svm_data")],
            ),
            (
                "netapp_lun_size_used",
                1024.0,
                vec![("lun", "lun0"), ("volume", "vol1"), ("svm", "svm_data")],
            ),
            (
                "netapp_lun_read_ops",
                5.0,
                vec![("lun", "lun0"), ("volume", "vol1"), ("svm", "svm_data")],
            ),
            ("netapp_lun_size", 1.0, vec![]),
            (
                "netapp_disk_labels",
                1.0,
                vec![
                    ("disk", "1.0.14"),
                    ("model", "X356"),
                    ("type", "SSD"),
                    ("container_type", "broken"),
                    ("owner_node", "n1"),
                    ("outage", "media error"),
                    ("serial_number", "DSK1"),
                ],
            ),
            ("netapp_disk_new_status", 0.0, vec![("disk", "1.0.14")]),
            (
                "netapp_disk_usable_size",
                1_000_000.0,
                vec![("disk", "1.0.14")],
            ),
            ("netapp_disk_other", 1.0, vec![("disk", "1.0.14")]),
            (
                "netapp_disk_labels",
                1.0,
                vec![("disk", "1.0.2"), ("container_type", "spare")],
            ),
            (
                "netapp_disk_labels",
                1.0,
                vec![("disk", "1.0.3"), ("container_type", "aggregate")],
            ),
            ("netapp_disk_new_status", 1.0, vec![("disk", "1.0.4")]),
            ("netapp_disk_other", 1.0, vec![("disk", "1.0.5")]),
            ("netapp_disk_usable_size", 1.0, vec![]),
            (
                "netapp_shelf_labels",
                1.0,
                vec![
                    ("shelf", "1.0"),
                    ("model", "DS224C"),
                    ("state", "ok"),
                    ("module_type", "iom12"),
                    ("serial_number", "SH1"),
                ],
            ),
            ("netapp_shelf_new_status", 1.0, vec![("shelf", "1.0")]),
            ("netapp_shelf_disk_count", 24.0, vec![("shelf", "1.0")]),
            ("netapp_shelf_other", 1.0, vec![("shelf", "1.0")]),
            (
                "netapp_shelf_psu_labels",
                1.0,
                vec![
                    ("shelf", "1.0"),
                    ("psu_id", "1"),
                    ("status", "ok"),
                    ("serial", "P1"),
                    ("type", "AC"),
                    ("location", "rear"),
                ],
            ),
            (
                "netapp_shelf_psu_status",
                0.0,
                vec![("shelf", "1.0"), ("psu_id", "2")],
            ),
            (
                "netapp_shelf_fan_rpm",
                4200.0,
                vec![("shelf", "1.0"), ("fan_id", "1")],
            ),
            (
                "netapp_shelf_temperature_reading",
                31.0,
                vec![("shelf", "1.0"), ("sensor_id", "1")],
            ),
            (
                "netapp_shelf_voltage_reading",
                12.1,
                vec![("shelf", "1.0"), ("sensor_id", "2")],
            ),
            ("netapp_shelf_new_status", 1.0, vec![]),
            (
                "netapp_environment_sensor_status",
                1.0,
                vec![
                    ("node", "n1"),
                    ("sensor", "Temp0"),
                    ("type", "thermal"),
                    ("threshold_state", "normal"),
                ],
            ),
            (
                "netapp_environment_sensor_status",
                0.0,
                vec![
                    ("node", "n1"),
                    ("sensor", "Temp1"),
                    ("threshold_state", "crit_high"),
                ],
            ),
            (
                "netapp_environment_sensor_threshold_value",
                85.5,
                vec![("node", "n1"), ("sensor", "Temp1"), ("unit", "C")],
            ),
            (
                "netapp_environment_sensor_status",
                0.0,
                vec![
                    ("node", "n1"),
                    ("sensor", "Temp2"),
                    ("discrete_state", "warn_low"),
                ],
            ),
            (
                "netapp_environment_sensor_status",
                0.0,
                vec![
                    ("node", "n1"),
                    ("sensor", "Fan1"),
                    ("discrete_state", "fault"),
                ],
            ),
            (
                "netapp_environment_sensor_status",
                0.0,
                vec![
                    ("node", "n1"),
                    ("sensor", "Misc1"),
                    ("discrete_state", "other"),
                ],
            ),
            (
                "netapp_environment_sensor_status",
                1.0,
                vec![("node", "n1"), ("sensor", "Plain1")],
            ),
            (
                "netapp_environment_sensor_threshold_value",
                10.0,
                vec![("node", "n1"), ("sensor", "Plain1")],
            ),
            (
                "netapp_environment_sensor_other",
                1.0,
                vec![("node", "n1"), ("sensor", "Plain1")],
            ),
            ("netapp_environment_sensor_status", 1.0, vec![]),
            (
                "netapp_net_port_status",
                1.0,
                vec![
                    ("node", "n1"),
                    ("port", "e0a"),
                    ("op_speed", "10000"),
                    ("role", "data"),
                    ("port_type", "physical"),
                ],
            ),
            (
                "netapp_net_port_status",
                0.0,
                vec![("node", "n1"), ("port", "e0b"), ("admin_up", "false")],
            ),
            (
                "netapp_net_port_status",
                0.0,
                vec![("node", "n1"), ("port", "e0c")],
            ),
            (
                "netapp_nic_rx_bytes",
                1000.0,
                vec![("node", "n1"), ("nic", "e0a")],
            ),
            (
                "netapp_nic_tx_bytes",
                2000.0,
                vec![("node", "n1"), ("nic", "e0a")],
            ),
            (
                "netapp_nic_util_percent",
                12.0,
                vec![("node", "n1"), ("nic", "e0a")],
            ),
            (
                "netapp_nic_rx_total_errors",
                60.0,
                vec![("node", "n1"), ("nic", "e0a")],
            ),
            (
                "netapp_nic_tx_total_errors",
                120.0,
                vec![("node", "n1"), ("nic", "e0a")],
            ),
            (
                "netapp_nic_other",
                1.0,
                vec![("node", "n1"), ("nic", "e0a")],
            ),
            ("netapp_nic_rx_bytes", 1.0, vec![]),
            (
                "netapp_fcp_labels",
                1.0,
                vec![
                    ("node", "n1"),
                    ("port", "0c"),
                    ("state", "online"),
                    ("speed", "32Gb/s"),
                    ("fabric_name", "fab1"),
                ],
            ),
            (
                "netapp_fcp_labels",
                1.0,
                vec![
                    ("node", "n1"),
                    ("port", "0d"),
                    ("state", "offlined_by_user"),
                ],
            ),
            (
                "netapp_fcp_write_data",
                100.0,
                vec![("node", "n1"), ("port", "0c")],
            ),
            (
                "netapp_fcp_read_data",
                200.0,
                vec![("node", "n1"), ("port", "0c")],
            ),
            (
                "netapp_fcp_util_percent",
                15.0,
                vec![("node", "n1"), ("port", "0c")],
            ),
            (
                "netapp_fcp_link_failure",
                60.0,
                vec![("node", "n1"), ("port", "0c")],
            ),
            (
                "netapp_fcp_other",
                1.0,
                vec![("node", "n1"), ("port", "0c")],
            ),
            ("netapp_fcp_labels", 1.0, vec![]),
            (
                "netapp_snapmirror_labels",
                1.0,
                vec![
                    ("relationship_id", "sm-1"),
                    ("destination_location", "svm_dr:vol1_dr"),
                    ("source_location", "svm_data:vol1"),
                    ("source_cluster", "ontap-01"),
                    ("healthy", "false"),
                    ("unhealthy_reason", "network unreachable"),
                    ("schedule", "hourly"),
                    ("relationship_state", "snapmirrored"),
                    ("relationship_status", "idle"),
                    ("policy_type", "async_mirror"),
                    ("relationship_type", "extended_data_protection"),
                ],
            ),
            (
                "netapp_snapmirror_lag_time",
                120.0,
                vec![
                    ("relationship_id", "sm-1"),
                    ("destination_location", "svm_dr:vol1_dr"),
                ],
            ),
            (
                "netapp_snapmirror_schedule_seconds",
                3600.0,
                vec![
                    ("relationship_id", "sm-1"),
                    ("destination_location", "svm_dr:vol1_dr"),
                ],
            ),
            (
                "netapp_snapmirror_last_transfer_size",
                4096.0,
                vec![
                    ("relationship_id", "sm-1"),
                    ("destination_location", "svm_dr:vol1_dr"),
                ],
            ),
            (
                "netapp_snapmirror_last_transfer_duration",
                12.0,
                vec![
                    ("relationship_id", "sm-1"),
                    ("destination_location", "svm_dr:vol1_dr"),
                ],
            ),
            (
                "netapp_snapmirror_other",
                1.0,
                vec![
                    ("relationship_id", "sm-1"),
                    ("destination_location", "svm_dr:vol1_dr"),
                ],
            ),
            (
                "netapp_snapmirror_labels",
                1.0,
                vec![
                    ("relationship_id", "sm-2"),
                    ("destination_location", "svm_dr:vol2_dr"),
                    ("healthy", "true"),
                ],
            ),
            ("netapp_snapmirror_lag_time", 1.0, vec![]),
        ];

        for (metric, val, pairs) in cases {
            let attrs = map(&pairs);
            read(&mk(metric, val, &attrs), &mut array);
        }
        finish(&mut array);

        assert_eq!(array.reported_name.as_deref(), Some("ontap-01"));
        assert_eq!(array.os_version.as_deref(), Some("9.14.1P2"));
        assert_eq!(array.capacity_bytes, Some(10_000.0));
        assert_eq!(array.empty_bytes, Some(6_000.0));
        assert_eq!(array.utilization_percent, Some(40.0));
        assert_eq!(array.data_reduction_ratio, Some(4.0));
        assert!(!array.open_alerts.is_empty());
        assert!(array
            .entries
            .contains_key(&(AGGREGATE, "aggr1".to_string())));
        assert!(array.entries.contains_key(&(SVM, "svm_data".to_string())));
        assert!(!array.entries.contains_key(&(SVM, "svm_admin".to_string())));
        assert!(array
            .entries
            .contains_key(&(VOLUME, "svm_data:vol1".to_string())));
        assert!(array.entries.contains_key(&(DRIVE, "1.0.14".to_string())));
        assert_eq!(
            array.entries[&(CONTROLLER, "n1".to_string())]
                .status
                .as_deref(),
            Some("degraded")
        );
        assert_eq!(
            array.entries[&(CONTROLLER, "n2".to_string())]
                .status
                .as_deref(),
            Some("unhealthy")
        );
        assert_eq!(
            array.entries[&(CONTROLLER, "n3".to_string())]
                .status
                .as_deref(),
            Some("healthy")
        );

        // FSx ONTAP finish with 0-capacity aggregate & FSx cluster id.
        let mut fsx = ArraySnapshot {
            reported_name: Some("FsxId0123456789abcdef0".to_string()),
            ..ArraySnapshot::default()
        };
        let attrs = map(&[("aggr", "a0")]);
        read(&mk("netapp_aggr_space_total", 0.0, &attrs), &mut fsx);
        read(&mk("netapp_aggr_space_used", 0.0, &attrs), &mut fsx);
        let meta = map(&[("collector", "Rest"), ("object", "Volume")]);
        read(
            &mk("netapp_metadata_collector_instances", 1.0, &meta),
            &mut fsx,
        );
        finish(&mut fsx);
        assert_eq!(fsx.utilization_percent, Some(0.0));
    }
}
