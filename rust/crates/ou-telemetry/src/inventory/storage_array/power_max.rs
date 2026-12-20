//! Dell PowerMax and VMAX: the `powermax_*` series the Storage Array Agent reads from
//! Unisphere (Node's `PowerMaxExtractor`).

use super::platforms::POWER_MAX;
use super::{
    first_said, lower, owned, positive, unless_negative, ArraySnapshot, Severity,
    NETWORK_INTERFACE, SCRAPE_ENDPOINT_LABEL, VOLUME,
};
use crate::inventory::snapshot::Reading;

const STORAGE_GROUP: &str = "StorageGroup";
const STORAGE_RESOURCE_POOL: &str = "StorageResourcePool";
const DIRECTOR: &str = "Director";
const SRDF_GROUP: &str = "SrdfGroup";

/// The series of the array's own.
pub(super) fn read(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let value = unless_negative(reading.value);
    match reading.metric {
        "powermax_array_info" => {
            let microcode = reading.label("microcode");
            first_said(&mut array.system_id, reading.label("symmetrix_id"));
            first_said(&mut array.reported_name, reading.label("symmetrix_id"));
            // 5977 is the code of the VMAX All Flash and VMAX3.
            let is_hypermax = microcode.is_some_and(|code| code.starts_with("5977"));
            first_said(
                &mut array.os_name,
                Some(if is_hypermax {
                    "HYPERMAX OS"
                } else {
                    "PowerMaxOS"
                }),
            );
            first_said(&mut array.os_version, microcode);
        }
        "powermax_inventory_listed" => {
            array.scraped(reading.label(SCRAPE_ENDPOINT_LABEL), &POWER_MAX);
        }
        "powermax_array_capacity_usable_bytes" => array.capacity_bytes = value,
        "powermax_array_capacity_used_bytes" => {
            if let (Some(capacity), Some(used)) = (array.capacity_bytes, value) {
                array.empty_bytes = Some(positive(capacity - used));
            }
        }
        "powermax_array_capacity_used_percent" => array.utilization_percent = value,
        "powermax_array_data_reduction_ratio" => array.data_reduction_ratio = value,
        "powermax_alert_open" => {
            array.saw_alerts = true;
            let key = reading.label("alert_id").map_or_else(
                || {
                    format!(
                        "{}|{}",
                        reading.label("object").unwrap_or_default(),
                        reading.label("description").unwrap_or_default()
                    )
                },
                str::to_string,
            );
            array.open_alert(key, Severity::of(reading.label("severity")));
        }
        metric if metric.starts_with("powermax_storage_group_") => {
            read_storage_group(reading, array);
        }
        metric if metric.starts_with("powermax_volume_") => read_volume(reading, array),
        metric if metric.starts_with("powermax_srp_") => read_pool(reading, array),
        metric if metric.starts_with("powermax_port_") => read_port(reading, array),
        metric if metric.starts_with("powermax_srdf_group_") => read_srdf_group(reading, array),
        "powermax_director_info" => {
            let Some(director) = reading.label("director") else {
                return;
            };
            array.row(reading, DIRECTOR, director, |row| {
                row.name = owned(Some(director));
                row.status = lower(reading.label("status"));
                row.component_type = owned(reading.label("director_type"));
                for label in ["role", "engine", "slot"] {
                    row.label(label, reading.label(label));
                }
            });
        }
        _ => {}
    }
}

fn read_storage_group(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = reading.label("storage_group") else {
        return;
    };
    let value = unless_negative(reading.value);
    array.row(reading, STORAGE_GROUP, name, |row| {
        row.name = owned(Some(name));
        let column = match reading.metric {
            "powermax_storage_group_info" => {
                row.component_type = owned(reading.label("storage_group_type"));
                row.group_name = owned(reading.label("srp"));
                row.status = lower(reading.label("state"));
                row.status_detail = owned(reading.label("mode"));
                row.label("serviceLevel", reading.label("service_level"));
                row.detail("realtime", reading.label("realtime") == Some("true"));
                return;
            }
            "powermax_storage_group_capacity_bytes" => &mut row.capacity_bytes,
            "powermax_storage_group_used_bytes" => &mut row.used_bytes,
            "powermax_storage_group_data_reduction_ratio" => &mut row.data_reduction_ratio,
            "powermax_storage_group_read_response_time_usec" => &mut row.read_latency_usec,
            "powermax_storage_group_write_response_time_usec" => &mut row.write_latency_usec,
            "powermax_storage_group_read_iops" => &mut row.read_iops,
            "powermax_storage_group_write_iops" => &mut row.write_iops,
            "powermax_storage_group_read_throughput_bytes" => &mut row.read_bytes_per_sec,
            "powermax_storage_group_write_throughput_bytes" => &mut row.write_bytes_per_sec,
            _ => return,
        };
        *column = value;
    });
}

fn read_volume(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(volume) = reading.label("volume") else {
        return;
    };
    let value = unless_negative(reading.value);
    array.row(reading, VOLUME, volume, |row| {
        row.name = Some(
            reading
                .label("volume_name")
                .map_or_else(|| volume.to_string(), |name| format!("{name} ({volume})")),
        );
        match reading.metric {
            "powermax_volume_info" => {
                row.status = lower(reading.label("status"));
                row.component_type = owned(reading.label("emulation"));
                row.group_name = owned(reading.label("storage_group"));
            }
            "powermax_volume_capacity_bytes" => row.capacity_bytes = value,
            "powermax_volume_used_bytes" => row.used_bytes = value,
            "powermax_volume_read_response_time_usec" => row.read_latency_usec = value,
            "powermax_volume_write_response_time_usec" => row.write_latency_usec = value,
            _ => {}
        }
    });
}

fn read_pool(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(pool) = reading.label("srp") else {
        return;
    };
    let value = unless_negative(reading.value);
    array.row(reading, STORAGE_RESOURCE_POOL, pool, |row| {
        row.name = owned(Some(pool));
        match reading.metric {
            "powermax_srp_info" => row.component_type = owned(reading.label("emulation")),
            "powermax_srp_capacity_usable_bytes" => row.capacity_bytes = value,
            "powermax_srp_capacity_used_bytes" => row.used_bytes = value,
            "powermax_srp_data_reduction_ratio" => row.data_reduction_ratio = value,
            _ => {}
        }
    });
}

fn read_port(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(port) = reading.label("port_id") else {
        return;
    };
    array.row(reading, NETWORK_INTERFACE, port, |row| {
        row.name = owned(Some(port));
        match reading.metric {
            "powermax_port_info" => {
                row.status = lower(reading.label("status"));
                row.component_type = owned(reading.label("protocol"));
                row.label("services", reading.label("director"));
                row.detail("inUse", reading.label("in_use") == Some("true"));
            }
            "powermax_port_speed_bytes" => {
                row.number_unless_negative("speedBytesPerSec", reading.value);
            }
            // What hosts read, the port transmits.
            "powermax_port_read_throughput_bytes" => {
                row.number_unless_negative("transmittedBytesPerSec", reading.value);
            }
            "powermax_port_write_throughput_bytes" => {
                row.number_unless_negative("receivedBytesPerSec", reading.value);
            }
            _ => {}
        }
    });
}

fn read_srdf_group(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(group) = reading.label("srdf_group") else {
        return;
    };
    let value = unless_negative(reading.value);
    array.row(reading, SRDF_GROUP, group, |row| {
        row.name = Some(
            reading
                .label("srdf_label")
                .map_or_else(|| group.to_string(), |label| format!("{group} {label}")),
        );
        match reading.metric {
            "powermax_srdf_group_info" => {
                row.status = lower(reading.label("state"));
                row.status_detail = owned(reading.label("mode"));
                row.group_name = owned(reading.label("remote_symmetrix_id"));
                row.label("remoteSrdfGroup", reading.label("remote_srdf_group"));
            }
            "powermax_srdf_group_lag_seconds" => {
                row.replication_lag_ms = value.map(|lag| (lag * 1000.0).round());
            }
            "powermax_srdf_group_capacity_bytes" => row.capacity_bytes = value,
            _ => {}
        }
    });
}
