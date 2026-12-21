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
    fn powermax_extracts_array_and_all_object_kinds() {
        let mut array = ArraySnapshot::default();
        let cases: Vec<(&str, f64, Vec<(&str, &str)>)> = vec![
            (
                "powermax_array_info",
                1.0,
                vec![("symmetrix_id", "000197900123"), ("microcode", "5977.1131")],
            ),
            (
                "powermax_inventory_listed",
                1.0,
                vec![("scrape_endpoint", "storage_groups")],
            ),
            ("powermax_array_capacity_usable_bytes", 10_000.0, vec![]),
            ("powermax_array_capacity_used_bytes", 4_000.0, vec![]),
            ("powermax_array_capacity_used_percent", 40.0, vec![]),
            ("powermax_array_data_reduction_ratio", 3.1, vec![]),
            (
                "powermax_alert_open",
                1.0,
                vec![("alert_id", "al-1"), ("severity", "critical")],
            ),
            (
                "powermax_alert_open",
                1.0,
                vec![
                    ("object", "SG1"),
                    ("description", "high latency"),
                    ("severity", "warning"),
                ],
            ),
            ("powermax_unknown_metric", 1.0, vec![]),
            // Storage group
            ("powermax_storage_group_info", 1.0, vec![]),
            (
                "powermax_storage_group_info",
                1.0,
                vec![
                    ("storage_group", "SG1"),
                    ("storage_group_type", "Standalone"),
                    ("srp", "SRP_1"),
                    ("state", "ONLINE"),
                    ("mode", "active"),
                    ("service_level", "Diamond"),
                    ("realtime", "true"),
                ],
            ),
            (
                "powermax_storage_group_capacity_bytes",
                5000.0,
                vec![("storage_group", "SG1")],
            ),
            (
                "powermax_storage_group_used_bytes",
                2500.0,
                vec![("storage_group", "SG1")],
            ),
            (
                "powermax_storage_group_data_reduction_ratio",
                2.5,
                vec![("storage_group", "SG1")],
            ),
            (
                "powermax_storage_group_read_response_time_usec",
                120.0,
                vec![("storage_group", "SG1")],
            ),
            (
                "powermax_storage_group_write_response_time_usec",
                180.0,
                vec![("storage_group", "SG1")],
            ),
            (
                "powermax_storage_group_read_iops",
                400.0,
                vec![("storage_group", "SG1")],
            ),
            (
                "powermax_storage_group_write_iops",
                500.0,
                vec![("storage_group", "SG1")],
            ),
            (
                "powermax_storage_group_read_throughput_bytes",
                6000.0,
                vec![("storage_group", "SG1")],
            ),
            (
                "powermax_storage_group_write_throughput_bytes",
                7000.0,
                vec![("storage_group", "SG1")],
            ),
            (
                "powermax_storage_group_other",
                1.0,
                vec![("storage_group", "SG1")],
            ),
            // Volume
            ("powermax_volume_info", 1.0, vec![]),
            (
                "powermax_volume_info",
                1.0,
                vec![
                    ("volume", "000A1"),
                    ("volume_name", "db-data"),
                    ("status", "READY"),
                    ("emulation", "FBA"),
                    ("storage_group", "SG1"),
                ],
            ),
            (
                "powermax_volume_capacity_bytes",
                1000.0,
                vec![("volume", "000A1")],
            ),
            (
                "powermax_volume_used_bytes",
                500.0,
                vec![("volume", "000A1")],
            ),
            (
                "powermax_volume_read_response_time_usec",
                50.0,
                vec![("volume", "000A1")],
            ),
            (
                "powermax_volume_write_response_time_usec",
                70.0,
                vec![("volume", "000A1")],
            ),
            ("powermax_volume_other", 1.0, vec![("volume", "000A1")]),
            // SRP
            ("powermax_srp_info", 1.0, vec![]),
            (
                "powermax_srp_info",
                1.0,
                vec![("srp", "SRP_1"), ("emulation", "FBA")],
            ),
            (
                "powermax_srp_capacity_usable_bytes",
                9000.0,
                vec![("srp", "SRP_1")],
            ),
            (
                "powermax_srp_capacity_used_bytes",
                3000.0,
                vec![("srp", "SRP_1")],
            ),
            (
                "powermax_srp_data_reduction_ratio",
                3.0,
                vec![("srp", "SRP_1")],
            ),
            ("powermax_srp_other", 1.0, vec![("srp", "SRP_1")]),
            // Port
            ("powermax_port_info", 1.0, vec![]),
            (
                "powermax_port_info",
                1.0,
                vec![
                    ("port_id", "FA-1D:0"),
                    ("status", "ONLINE"),
                    ("protocol", "FC"),
                    ("director", "FA-1D"),
                    ("in_use", "true"),
                ],
            ),
            (
                "powermax_port_speed_bytes",
                4_000_000.0,
                vec![("port_id", "FA-1D:0")],
            ),
            (
                "powermax_port_read_throughput_bytes",
                1000.0,
                vec![("port_id", "FA-1D:0")],
            ),
            (
                "powermax_port_write_throughput_bytes",
                2000.0,
                vec![("port_id", "FA-1D:0")],
            ),
            ("powermax_port_other", 1.0, vec![("port_id", "FA-1D:0")]),
            // SRDF group
            ("powermax_srdf_group_info", 1.0, vec![]),
            (
                "powermax_srdf_group_info",
                1.0,
                vec![
                    ("srdf_group", "10"),
                    ("srdf_label", "prod-dr"),
                    ("state", "SYNCHRONIZED"),
                    ("mode", "Async"),
                    ("remote_symmetrix_id", "000197900999"),
                    ("remote_srdf_group", "20"),
                ],
            ),
            (
                "powermax_srdf_group_lag_seconds",
                2.5,
                vec![("srdf_group", "10")],
            ),
            (
                "powermax_srdf_group_capacity_bytes",
                4000.0,
                vec![("srdf_group", "10")],
            ),
            ("powermax_srdf_group_other", 1.0, vec![("srdf_group", "10")]),
            // Director
            ("powermax_director_info", 1.0, vec![]),
            (
                "powermax_director_info",
                1.0,
                vec![
                    ("director", "FA-1D"),
                    ("status", "ONLINE"),
                    ("director_type", "FA"),
                    ("role", "front-end"),
                    ("engine", "1"),
                    ("slot", "D"),
                ],
            ),
        ];

        for (metric, value, pairs) in &cases {
            let labels = map(pairs);
            let reading = mk_reading(metric, *value, &labels);
            read(&reading, &mut array);
        }

        assert_eq!(array.os_name.as_deref(), Some("HYPERMAX OS"));
        assert_eq!(array.empty_bytes, Some(6_000.0));
        assert_eq!(array.open_alerts.len(), 2);
        assert_eq!(
            array
                .entries
                .get(&(SRDF_GROUP, "10".to_string()))
                .and_then(|r| r.replication_lag_ms),
            Some(2500.0)
        );

        let mut pmax = ArraySnapshot::default();
        let labels = map(&[("symmetrix_id", "000297900123"), ("microcode", "6079.225")]);
        read(&mk_reading("powermax_array_info", 1.0, &labels), &mut pmax);
        assert_eq!(pmax.os_name.as_deref(), Some("PowerMaxOS"));
    }
}
