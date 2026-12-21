//! HPE: the `hpewsapi_*` series the Storage Array Agent reads from 3PAR, Primera and
//! Alletra 9000, and the `hpenimble_*` ones from Nimble and Alletra 5000 and 6000 (Node's
//! `HpeWsapiExtractor` and `HpeNimbleExtractor`).

use super::platforms::{Platform, HPE_NIMBLE, HPE_WSAPI};
use super::{
    first_said, lower, owned, positive, unless_negative, ArraySnapshot, Entry, Severity,
    CONTROLLER, DRIVE, HARDWARE, HOST, NETWORK_INTERFACE, SCRAPE_ENDPOINT_LABEL, VOLUME,
};
use crate::inventory::snapshot::Reading;

const CPG: &str = "Cpg";
const REMOTE_COPY_GROUP: &str = "RemoteCopyGroup";
const NIMBLE_POOL: &str = "NimblePool";
const REPLICATION_PARTNER: &str = "ReplicationPartner";

/// What the two families say of an array in the same words: its capacity, its alerts and
/// what was listed. Whether it was one of those.
fn read_array(
    reading: &Reading<'_>,
    array: &mut ArraySnapshot,
    says: &str,
    platform: &Platform,
    alert_labels: [&str; 2],
) -> bool {
    let value = unless_negative(reading.value);
    match says {
        "inventory_listed" => array.scraped(reading.label(SCRAPE_ENDPOINT_LABEL), platform),
        "array_capacity_total_bytes" => array.capacity_bytes = value,
        "array_capacity_free_bytes" => array.empty_bytes = value,
        "array_capacity_used_bytes" => {
            if let (Some(capacity), None, Some(used)) =
                (array.capacity_bytes, array.empty_bytes, value)
            {
                array.empty_bytes = Some(positive(capacity - used));
            }
        }
        "array_capacity_used_percent" => array.utilization_percent = value,
        "array_data_reduction_ratio" => array.data_reduction_ratio = value,
        "alert_open" | "alarm_open" => {
            array.saw_alerts = true;
            let [id_label, object_label] = alert_labels;
            let key = reading.label(id_label).map_or_else(
                || {
                    format!(
                        "{}|{}",
                        reading.label(object_label).unwrap_or_default(),
                        reading.label("description").unwrap_or_default()
                    )
                },
                str::to_string,
            );
            array.open_alert(key, Severity::of(reading.label("severity")));
        }
        _ => return false,
    }
    true
}

/// A volume's space and performance, which both families say in the same words.
fn read_volume_usage(row: &mut Entry, says: &str, value: Option<f64>) {
    let column = match says {
        "capacity_bytes" => &mut row.capacity_bytes,
        "used_bytes" => &mut row.used_bytes,
        "data_reduction_ratio" => &mut row.data_reduction_ratio,
        "read_latency_usec" => &mut row.read_latency_usec,
        "write_latency_usec" => &mut row.write_latency_usec,
        "read_iops" => &mut row.read_iops,
        "write_iops" => &mut row.write_iops,
        "read_throughput_bytes" => &mut row.read_bytes_per_sec,
        "write_throughput_bytes" => &mut row.write_bytes_per_sec,
        _ => return,
    };
    *column = value;
}

/// `getHpeWsapiOsName`: what the system is, by its model, else by its version's number.
fn wsapi_os_name(model: Option<&str>, version: Option<&str>) -> &'static str {
    let model = model.unwrap_or_default().to_lowercase();
    if model.contains("alletra") {
        return "HPE Alletra OS";
    }
    if model.contains("primera") {
        return "HPE Primera OS";
    }
    let major: Option<u32> = version
        .and_then(|version| version.split_once('.'))
        .and_then(|(major, _)| major.parse().ok());
    match major {
        Some(9..) => "HPE Alletra OS",
        Some(4..) => "HPE Primera OS",
        _ => "HPE 3PAR OS",
    }
}

/// The 3PAR, Primera and Alletra 9000 series.
pub(super) fn read_wsapi(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let says = reading.metric.strip_prefix("hpewsapi_").unwrap_or_default();
    if says == "array_info" {
        let version = reading.label("system_version");
        let serial = reading.label("serial_number");
        first_said(&mut array.system_id, serial);
        first_said(
            &mut array.reported_name,
            reading.label("array_name").or(serial),
        );
        let os_name = wsapi_os_name(reading.label("model"), version);
        first_said(&mut array.os_name, Some(os_name));
        first_said(&mut array.os_version, version);
        return;
    }
    if read_array(reading, array, says, &HPE_WSAPI, ["alert_id", "component"]) {
        return;
    }
    let Some((object, says)) = says.split_once('_') else {
        return;
    };
    let component = |label: &str| reading.label(label).or_else(|| reading.label("component"));
    let (kind, name) = match object {
        "cpg" => (CPG, reading.label("cpg")),
        "volume" => (VOLUME, reading.label("volume")),
        "host" => (HOST, reading.label("host")),
        "node" => (CONTROLLER, component("node")),
        "disk" => (DRIVE, component("disk")),
        "port" => (NETWORK_INTERFACE, component("port")),
        "rcg" => (REMOTE_COPY_GROUP, reading.label("rcg")),
        _ => return,
    };
    let Some(name) = name else {
        return;
    };
    let value = unless_negative(reading.value);
    array.row(reading, kind, name, |row| {
        row.name = owned(Some(name));
        if says == "info" {
            row.status = lower(reading.label("status"));
            read_wsapi_info(row, reading);
            return;
        }
        match (kind, says) {
            (VOLUME, says) => read_volume_usage(row, says, value),
            (CPG, "capacity_total_bytes") => {
                if let Some(total) = value {
                    row.number("allocatedBytes", total);
                    row.capacity_bytes = Some(total);
                }
            }
            (CPG, "growth_limit_bytes") => {
                // A CPG grows until its limit, so that is how much it holds.
                if let Some(limit) = value.filter(|limit| *limit > 0.0) {
                    row.number("growthLimitBytes", limit);
                    row.capacity_bytes = Some(limit);
                }
            }
            (CPG, "capacity_used_bytes") => row.used_bytes = value,
            (CPG | REMOTE_COPY_GROUP, "volumes") => {
                row.number_unless_negative("volumes", reading.value);
            }
            (HOST, "active_paths") => row.connection_count = value.map(f64::round),
            (HOST, "vluns") => row.number_unless_negative("vluns", reading.value),
            (CONTROLLER, "cpu_busy_percent") => {
                row.number_unless_negative("cpuBusyPercent", reading.value);
            }
            (DRIVE, "capacity_bytes") => row.capacity_bytes = value,
            (DRIVE, "temperature_celsius") => row.temperature_celsius = value,
            (NETWORK_INTERFACE, says) => read_port_rate(row, says, reading.value),
            _ => {}
        }
    });
}

/// A port's speed and traffic: what hosts read, it transmits.
fn read_port_rate(row: &mut Entry, says: &str, value: f64) {
    let detail = match says {
        "speed_bytes" => "speedBytesPerSec",
        "read_throughput_bytes" => "transmittedBytesPerSec",
        "write_throughput_bytes" => "receivedBytesPerSec",
        _ => return,
    };
    row.number_unless_negative(detail, value);
}

/// What an object's `_info` series says besides its status.
fn read_wsapi_info(row: &mut Entry, reading: &Reading<'_>) {
    let label = |label: &str| reading.label(label);
    match row.kind {
        CPG => {
            row.status_detail = owned(label("status_detail"));
            row.group_name = owned(label("domain"));
            let layout: Vec<&str> = [label("raid_type"), label("disk_type")]
                .into_iter()
                .flatten()
                .collect();
            row.component_type = (!layout.is_empty()).then(|| layout.join(" · "));
        }
        VOLUME => {
            row.component_type = owned(label("provisioning_type"));
            row.group_name = owned(label("cpg"));
            row.label("wwn", label("wwn"));
        }
        HOST => {
            row.component_type = owned(label("persona"));
            row.group_name = owned(label("domain"));
            row.label("os", label("os"));
        }
        CONTROLLER => {
            row.status_detail = owned((label("is_master") == Some("true")).then_some("Master"));
            row.model = owned(label("model"));
            row.firmware_version = owned(label("system_version"));
        }
        DRIVE => {
            row.component_type = owned(label("disk_type"));
            row.model = owned(label("model"));
            row.firmware_version = owned(label("firmware"));
            row.group_name = owned(label("position"));
            row.label("manufacturer", label("manufacturer"));
        }
        NETWORK_INTERFACE => {
            row.status_detail = owned(label("failover_state"));
            row.component_type = owned(label("protocol"));
            row.group_name = owned(label("port_type"));
            row.label("mode", label("mode"));
            row.detail("inUse", label("in_use") == Some("true"));
        }
        _ => {
            row.status_detail = owned(label("mode"));
            row.component_type = owned(label("role"));
            row.group_name = owned(label("target"));
            row.label("syncStatus", label("sync_status"));
        }
    }
}

/// The Nimble, Alletra 5000 and Alletra 6000 series.
pub(super) fn read_nimble(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let says = reading
        .metric
        .strip_prefix("hpenimble_")
        .unwrap_or_default();
    if says == "array_info" {
        let id = reading
            .label("serial_number")
            .or_else(|| reading.label("group_id"));
        first_said(&mut array.system_id, id);
        first_said(&mut array.reported_name, reading.label("array_name").or(id));
        let is_alletra =
            lower(reading.label("model")).is_some_and(|model| model.contains("alletra"));
        first_said(
            &mut array.os_name,
            Some(if is_alletra {
                "HPE Alletra OS"
            } else {
                "HPE Nimble OS"
            }),
        );
        first_said(&mut array.os_version, reading.label("os_version"));
        return;
    }
    let alert_labels = ["alarm_id", "object_name"];
    if read_array(reading, array, says, &HPE_NIMBLE, alert_labels) {
        return;
    }
    let Some((object, says)) = says.split_once('_') else {
        return;
    };
    let (kind, label) = match object {
        "pool" => (NIMBLE_POOL, "pool"),
        "volume" => (VOLUME, "volume"),
        "host" => (HOST, "host"),
        "controller" => (CONTROLLER, "component"),
        "disk" => (DRIVE, "component"),
        "shelf" => (HARDWARE, "component"),
        "port" => (NETWORK_INTERFACE, "component"),
        "partner" => (REPLICATION_PARTNER, "partner"),
        _ => return,
    };
    let Some(name) = reading.label(label) else {
        return;
    };
    let value = unless_negative(reading.value);
    array.row(reading, kind, name, |row| {
        row.name = owned(Some(name));
        if says == "info" {
            row.status = lower(reading.label("status"));
            read_nimble_info(row, reading);
            return;
        }
        match (kind, says) {
            (VOLUME, says) => read_volume_usage(row, says, value),
            (NIMBLE_POOL, "capacity_total_bytes") | (DRIVE, "capacity_bytes") => {
                row.capacity_bytes = value;
            }
            (NIMBLE_POOL, "capacity_used_bytes") => row.used_bytes = value,
            (NIMBLE_POOL | HOST, "volumes") => {
                row.number_unless_negative("volumes", reading.value);
            }
            (HOST, "initiators") => row.connection_count = value.map(f64::round),
            (_, "temperature_celsius") => row.temperature_celsius = value,
            (NETWORK_INTERFACE, says) => read_port_rate(row, says, reading.value),
            _ => {}
        }
    });
}

/// What an object's `_info` series says besides its status.
fn read_nimble_info(row: &mut Entry, reading: &Reading<'_>) {
    let label = |label: &str| reading.label(label);
    let array_name = label("array_name");
    match row.kind {
        NIMBLE_POOL => {
            row.status.get_or_insert_with(|| "online".to_string());
            let mut parts = Vec::new();
            match label("all_flash") {
                Some("true") => parts.push("All-Flash"),
                Some("false") => parts.push("Hybrid"),
                _ => {}
            }
            if label("dedupe_enabled") == Some("true") {
                parts.push("Dedup");
            }
            row.component_type = (!parts.is_empty()).then(|| parts.join(" · "));
        }
        VOLUME => {
            row.component_type = owned(label("provisioning_type"));
            row.group_name = owned(label("pool"));
            row.label("serialNumber", label("serial_number"));
            row.label("perfPolicy", label("perf_policy"));
        }
        HOST => row.component_type = owned(label("protocol")),
        NETWORK_INTERFACE => {
            row.component_type = owned(label("protocol"));
            row.group_name = owned(label("port_type").or(array_name));
            row.detail("inUse", label("in_use") == Some("true"));
        }
        REPLICATION_PARTNER => {
            row.status_detail = owned(label("status_detail"));
            row.component_type = owned(label("partner_type"));
            row.group_name = owned(label("target"));
            let is_paused = label("paused") == Some("true");
            row.label("paused", Some(if is_paused { "Yes" } else { "No" }));
        }
        // A controller, a disk or a shelf.
        kind => {
            row.status_detail = owned(label("status_detail"));
            row.model = owned(label("model"));
            row.group_name = owned(match kind {
                CONTROLLER => array_name,
                DRIVE => label("position").or(array_name),
                _ => array_name.or_else(|| label("position")),
            });
            row.firmware_version = owned(match kind {
                CONTROLLER => label("os_version"),
                DRIVE => label("firmware"),
                _ => None,
            });
            row.component_type = owned(match kind {
                DRIVE => label("disk_type"),
                HARDWARE => Some("Shelf"),
                _ => None,
            });
        }
    }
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
    fn wsapi_os_name_classifies_model_and_version() {
        assert_eq!(wsapi_os_name(Some("Alletra 9060"), None), "HPE Alletra OS");
        assert_eq!(wsapi_os_name(Some("Primera A650"), None), "HPE Primera OS");
        assert_eq!(wsapi_os_name(None, Some("9.5.1")), "HPE Alletra OS");
        assert_eq!(wsapi_os_name(None, Some("4.5.0")), "HPE Primera OS");
        assert_eq!(wsapi_os_name(None, Some("3.3.1")), "HPE 3PAR OS");
        assert_eq!(wsapi_os_name(None, None), "HPE 3PAR OS");
    }

    #[test]
    fn hpe_wsapi_extracts_array_and_all_object_kinds() {
        let mut array = ArraySnapshot::default();
        let cases: Vec<(&str, f64, Vec<(&str, &str)>)> = vec![
            (
                "hpewsapi_array_info",
                1.0,
                vec![
                    ("array_name", "primera-1"),
                    ("serial_number", "SN-W1"),
                    ("model", "Primera A650"),
                    ("system_version", "4.5.0"),
                ],
            ),
            (
                "hpewsapi_inventory_listed",
                1.0,
                vec![("scrape_endpoint", "cpgs")],
            ),
            ("hpewsapi_array_capacity_total_bytes", 10_000.0, vec![]),
            ("hpewsapi_array_capacity_used_bytes", 3_000.0, vec![]),
            ("hpewsapi_array_capacity_free_bytes", 7_000.0, vec![]),
            ("hpewsapi_array_capacity_used_percent", 30.0, vec![]),
            ("hpewsapi_array_data_reduction_ratio", 3.5, vec![]),
            (
                "hpewsapi_alert_open",
                1.0,
                vec![("alert_id", "al-1"), ("severity", "critical")],
            ),
            (
                "hpewsapi_alert_open",
                1.0,
                vec![
                    ("component", "disk0"),
                    ("description", "degraded"),
                    ("severity", "warning"),
                ],
            ),
            ("hpewsapi_noop", 1.0, vec![]),
            ("hpewsapi_unknown_info", 1.0, vec![]),
            ("hpewsapi_cpg_info", 1.0, vec![]),
            // CPG
            (
                "hpewsapi_cpg_info",
                1.0,
                vec![
                    ("cpg", "cpg1"),
                    ("status", "NORMAL"),
                    ("status_detail", "ok"),
                    ("domain", "dom1"),
                    ("raid_type", "RAID6"),
                    ("disk_type", "SSD"),
                ],
            ),
            (
                "hpewsapi_cpg_capacity_total_bytes",
                2000.0,
                vec![("cpg", "cpg1")],
            ),
            (
                "hpewsapi_cpg_growth_limit_bytes",
                4000.0,
                vec![("cpg", "cpg1")],
            ),
            (
                "hpewsapi_cpg_capacity_used_bytes",
                1000.0,
                vec![("cpg", "cpg1")],
            ),
            ("hpewsapi_cpg_volumes", 8.0, vec![("cpg", "cpg1")]),
            ("hpewsapi_cpg_unknown", 1.0, vec![("cpg", "cpg1")]),
            // Volume
            (
                "hpewsapi_volume_info",
                1.0,
                vec![
                    ("volume", "vol1"),
                    ("status", "NORMAL"),
                    ("provisioning_type", "thin"),
                    ("cpg", "cpg1"),
                    ("wwn", "wwn-1"),
                ],
            ),
            (
                "hpewsapi_volume_capacity_bytes",
                1000.0,
                vec![("volume", "vol1")],
            ),
            (
                "hpewsapi_volume_used_bytes",
                400.0,
                vec![("volume", "vol1")],
            ),
            (
                "hpewsapi_volume_data_reduction_ratio",
                2.5,
                vec![("volume", "vol1")],
            ),
            (
                "hpewsapi_volume_read_latency_usec",
                15.0,
                vec![("volume", "vol1")],
            ),
            (
                "hpewsapi_volume_write_latency_usec",
                25.0,
                vec![("volume", "vol1")],
            ),
            ("hpewsapi_volume_read_iops", 100.0, vec![("volume", "vol1")]),
            (
                "hpewsapi_volume_write_iops",
                200.0,
                vec![("volume", "vol1")],
            ),
            (
                "hpewsapi_volume_read_throughput_bytes",
                5000.0,
                vec![("volume", "vol1")],
            ),
            (
                "hpewsapi_volume_write_throughput_bytes",
                6000.0,
                vec![("volume", "vol1")],
            ),
            ("hpewsapi_volume_other", 1.0, vec![("volume", "vol1")]),
            // Host
            (
                "hpewsapi_host_info",
                1.0,
                vec![
                    ("host", "h1"),
                    ("persona", "VMware"),
                    ("domain", "dom1"),
                    ("os", "ESXi"),
                ],
            ),
            ("hpewsapi_host_active_paths", 4.0, vec![("host", "h1")]),
            ("hpewsapi_host_vluns", 12.0, vec![("host", "h1")]),
            // Controller node
            (
                "hpewsapi_node_info",
                1.0,
                vec![
                    ("node", "node0"),
                    ("is_master", "true"),
                    ("model", "A650"),
                    ("system_version", "4.5.0"),
                ],
            ),
            (
                "hpewsapi_node_cpu_busy_percent",
                22.0,
                vec![("component", "node0")],
            ),
            // Disk
            (
                "hpewsapi_disk_info",
                1.0,
                vec![
                    ("disk", "pd0"),
                    ("disk_type", "SSD"),
                    ("model", "M1"),
                    ("firmware", "F1"),
                    ("position", "0:1:0"),
                    ("manufacturer", "HPE"),
                ],
            ),
            (
                "hpewsapi_disk_capacity_bytes",
                3840.0,
                vec![("disk", "pd0")],
            ),
            (
                "hpewsapi_disk_temperature_celsius",
                31.0,
                vec![("disk", "pd0")],
            ),
            // Port
            (
                "hpewsapi_port_info",
                1.0,
                vec![
                    ("port", "0:1:1"),
                    ("failover_state", "none"),
                    ("protocol", "FC"),
                    ("port_type", "host"),
                    ("mode", "target"),
                    ("in_use", "true"),
                ],
            ),
            ("hpewsapi_port_speed_bytes", 4000.0, vec![("port", "0:1:1")]),
            (
                "hpewsapi_port_read_throughput_bytes",
                100.0,
                vec![("port", "0:1:1")],
            ),
            (
                "hpewsapi_port_write_throughput_bytes",
                200.0,
                vec![("port", "0:1:1")],
            ),
            ("hpewsapi_port_other", 1.0, vec![("port", "0:1:1")]),
            // RCG
            (
                "hpewsapi_rcg_info",
                1.0,
                vec![
                    ("rcg", "rcg1"),
                    ("mode", "sync"),
                    ("role", "primary"),
                    ("target", "peer-1"),
                    ("sync_status", "synced"),
                ],
            ),
            ("hpewsapi_rcg_volumes", 3.0, vec![("rcg", "rcg1")]),
        ];

        for (metric, value, pairs) in &cases {
            let labels = map(pairs);
            let reading = mk_reading(metric, *value, &labels);
            read_wsapi(&reading, &mut array);
        }

        assert_eq!(array.reported_name.as_deref(), Some("primera-1"));
        assert_eq!(array.os_name.as_deref(), Some("HPE Primera OS"));
        assert_eq!(array.open_alerts.len(), 2);
        assert_eq!(
            array
                .entries
                .get(&(CPG, "cpg1".to_string()))
                .and_then(|r| r.capacity_bytes),
            Some(4000.0)
        );
        assert_eq!(
            array
                .entries
                .get(&(HOST, "h1".to_string()))
                .and_then(|r| r.connection_count),
            Some(4.0)
        );
    }

    #[test]
    fn hpe_nimble_extracts_array_and_all_object_kinds() {
        let mut array = ArraySnapshot::default();
        let cases: Vec<(&str, f64, Vec<(&str, &str)>)> = vec![
            (
                "hpenimble_array_info",
                1.0,
                vec![
                    ("group_id", "grp-1"),
                    ("model", "Alletra 6050"),
                    ("os_version", "6.1.2"),
                ],
            ),
            (
                "hpenimble_alarm_open",
                1.0,
                vec![("alarm_id", "a1"), ("severity", "warning")],
            ),
            ("hpenimble_noop", 1.0, vec![]),
            ("hpenimble_unknown_info", 1.0, vec![]),
            ("hpenimble_pool_info", 1.0, vec![]),
            // Pool all-flash + dedup, and hybrid pool.
            (
                "hpenimble_pool_info",
                1.0,
                vec![
                    ("pool", "default"),
                    ("all_flash", "true"),
                    ("dedupe_enabled", "true"),
                ],
            ),
            (
                "hpenimble_pool_info",
                1.0,
                vec![("pool", "hybrid"), ("all_flash", "false")],
            ),
            (
                "hpenimble_pool_capacity_total_bytes",
                8000.0,
                vec![("pool", "default")],
            ),
            (
                "hpenimble_pool_capacity_used_bytes",
                2000.0,
                vec![("pool", "default")],
            ),
            ("hpenimble_pool_volumes", 5.0, vec![("pool", "default")]),
            ("hpenimble_pool_other", 1.0, vec![("pool", "default")]),
            // Volume
            (
                "hpenimble_volume_info",
                1.0,
                vec![
                    ("volume", "v1"),
                    ("provisioning_type", "thin"),
                    ("pool", "default"),
                    ("serial_number", "VS1"),
                    ("perf_policy", "SQL"),
                ],
            ),
            ("hpenimble_volume_used_bytes", 512.0, vec![("volume", "v1")]),
            // Host
            (
                "hpenimble_host_info",
                1.0,
                vec![("host", "ig1"), ("protocol", "iSCSI")],
            ),
            ("hpenimble_host_volumes", 2.0, vec![("host", "ig1")]),
            ("hpenimble_host_initiators", 4.0, vec![("host", "ig1")]),
            // Controller, disk, shelf, port, partner
            (
                "hpenimble_controller_info",
                1.0,
                vec![
                    ("component", "A"),
                    ("array_name", "arr1"),
                    ("os_version", "6.1.2"),
                    ("model", "AF60"),
                    ("status_detail", "active"),
                ],
            ),
            (
                "hpenimble_controller_temperature_celsius",
                39.0,
                vec![("component", "A")],
            ),
            (
                "hpenimble_disk_info",
                1.0,
                vec![
                    ("component", "d0"),
                    ("position", "slot0"),
                    ("firmware", "F2"),
                    ("disk_type", "NVMe"),
                ],
            ),
            (
                "hpenimble_disk_capacity_bytes",
                7680.0,
                vec![("component", "d0")],
            ),
            (
                "hpenimble_shelf_info",
                1.0,
                vec![("component", "sh0"), ("array_name", "arr1")],
            ),
            (
                "hpenimble_port_info",
                1.0,
                vec![
                    ("component", "eth1"),
                    ("protocol", "iSCSI"),
                    ("port_type", "data"),
                    ("in_use", "true"),
                ],
            ),
            (
                "hpenimble_port_speed_bytes",
                1250.0,
                vec![("component", "eth1")],
            ),
            (
                "hpenimble_partner_info",
                1.0,
                vec![
                    ("partner", "dr-site"),
                    ("status_detail", "connected"),
                    ("partner_type", "downstream"),
                    ("target", "dr-1"),
                    ("paused", "true"),
                ],
            ),
            (
                "hpenimble_partner_info",
                1.0,
                vec![("partner", "dr-site-2"), ("paused", "false")],
            ),
        ];

        for (metric, value, pairs) in &cases {
            let labels = map(pairs);
            let reading = mk_reading(metric, *value, &labels);
            read_nimble(&reading, &mut array);
        }

        assert_eq!(array.os_name.as_deref(), Some("HPE Alletra OS"));
        assert_eq!(
            array
                .entries
                .get(&(NIMBLE_POOL, "default".to_string()))
                .and_then(|r| r.component_type.as_deref()),
            Some("All-Flash · Dedup")
        );
        assert_eq!(
            array
                .entries
                .get(&(HARDWARE, "sh0".to_string()))
                .and_then(|r| r.component_type.as_deref()),
            Some("Shelf")
        );

        // Non-Alletra model maps to HPE Nimble OS.
        let mut nimble_only = ArraySnapshot::default();
        let labels = map(&[("serial_number", "NS1"), ("model", "HF40")]);
        read_nimble(
            &mk_reading("hpenimble_array_info", 1.0, &labels),
            &mut nimble_only,
        );
        assert_eq!(nimble_only.os_name.as_deref(), Some("HPE Nimble OS"));
    }
}
