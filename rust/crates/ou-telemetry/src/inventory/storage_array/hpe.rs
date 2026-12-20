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
