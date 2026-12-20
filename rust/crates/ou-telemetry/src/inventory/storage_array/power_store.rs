//! Dell PowerStore's exporter: the `powerstore_*` series (Node's `PowerStoreExtractor`).

use super::platforms::POWER_STORE;
use super::{
    first_said, lower, owned, positive, whole, ArraySnapshot, Entry, DRIVE, FILE_SYSTEM, HARDWARE,
    NETWORK_INTERFACE, SCRAPE_ENDPOINT_LABEL, VOLUME,
};
use crate::inventory::slot;
use crate::inventory::snapshot::Reading;
use std::collections::{BTreeMap, BTreeSet};

const APPLIANCE: &str = "Appliance";
const VOLUME_GROUP: &str = "VolumeGroup";
const NAS_SERVER: &str = "NasServer";

/// What the names of an object's performance series end in.
const PERFORMANCE: [&str; 6] = [
    "_avg_read_latency",
    "_avg_write_latency",
    "_avg_read_iops",
    "_avg_write_iops",
    "_avg_read_bandwidth",
    "_avg_write_bandwidth",
];

/// What only a request's series together say (`BatchState`).
#[derive(Debug, Clone, Default)]
pub(super) struct Batch {
    appliances: BTreeMap<String, ApplianceSpace>,
    port_errors: BTreeMap<String, BTreeMap<String, f64>>,
    volume_group_appliances: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Debug, Clone, Copy, Default)]
struct ApplianceSpace {
    total: Option<f64>,
    used: Option<f64>,
    data_physical_used: Option<f64>,
    data_reduction: Option<f64>,
}

/// An object of an appliance: its ids are the appliance's own.
struct Object<'a> {
    kind: &'static str,
    id: String,
    name: Option<&'a str>,
    group: Option<&'a str>,
}

impl<'a> Object<'a> {
    fn named(kind: &'static str, name: &'a str) -> Self {
        Self {
            kind,
            id: name.to_string(),
            name: Some(name),
            group: None,
        }
    }

    fn part(kind: &'static str, appliance: Option<&'a str>, name: &'a str) -> Self {
        Self {
            kind,
            id: appliance.map_or_else(
                || name.to_string(),
                |appliance| format!("{appliance}/{name}"),
            ),
            name: Some(name),
            group: appliance,
        }
    }
}

/// `foldObject`.
fn fold(
    reading: &Reading<'_>,
    array: &mut ArraySnapshot,
    object: &Object<'_>,
    say: impl FnOnce(&mut Entry),
) {
    array.complete_kinds.insert(object.kind);
    array.scraped(reading.label(SCRAPE_ENDPOINT_LABEL), &POWER_STORE);
    array.row(reading, object.kind, &object.id, |row| {
        row.name = owned(object.name);
        row.group_name = owned(object.group);
        say(row);
    });
}

/// `extractPowerStoreSeries`.
pub(super) fn read(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let metric = reading.metric;
    let starts = |prefixes: &[&str]| prefixes.iter().any(|prefix| metric.starts_with(prefix));
    if metric == "powerstore_cluster" {
        first_said(&mut array.reported_name, reading.label("name"));
        first_said(&mut array.system_id, reading.label("global_id"));
        first_said(&mut array.os_name, Some("PowerStoreOS"));
        array.scraped(reading.label(SCRAPE_ENDPOINT_LABEL), &POWER_STORE);
    } else if metric == "powerstore_appliance" || starts(&["powerstore_perf_"]) {
        read_appliance(reading, array);
    } else if starts(&["powerstore_cap_last_"]) {
        read_appliance_space(reading, array);
    } else if metric == "powerstore_wear_metrics_by_drive" || starts(&["powerstore_hardware_"]) {
        read_hardware(reading, array);
    } else if starts(&["powerstore_fc_port_", "powerstore_metricfcport_"]) {
        read_port(reading, array, true);
    } else if starts(&["powerstore_eth_port_", "powerstore_metricethport_"]) {
        read_port(reading, array, false);
    } else if starts(&["powerstore_volumegroup_", "powerstore_metricvg_"]) {
        read_volume_group(reading, array);
    } else if starts(&["powerstore_volume_", "powerstore_metricvolume_"]) {
        read_volume(reading, array);
    } else if starts(&["powerstore_nas_server_", "powerstore_metricnas_"]) {
        read_nas_server(reading, array);
    } else if starts(&["powerstore_filesystem_", "powerstore_metricfilesystem_"]) {
        read_file_system(reading, array);
    }
}

fn read_appliance(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(id) = reading.label("appliance_id") else {
        return;
    };
    let mut appliance = Object {
        kind: APPLIANCE,
        id: id.to_string(),
        name: None,
        group: None,
    };
    let value = positive(reading.value);
    let Some(reads) = reading.metric.strip_prefix("powerstore_perf_avg_") else {
        fold(reading, array, &appliance, |row| {
            row.label("serviceTag", reading.label("service_tag"));
        });
        return;
    };
    let detail = match reads {
        "latency" => Some("averageLatencyUsec"),
        "total_iops" => Some("totalIops"),
        "total_bandwidth" => Some("totalBytesPerSec"),
        "io_workload_cpu_utilization" => Some("ioCpuUtilizationPercent"),
        "io_size" => Some("averageIoSizeBytes"),
        _ => None,
    };
    if detail.is_none() && !PERFORMANCE.iter().any(|end| reading.metric.ends_with(end)) {
        return;
    }
    appliance.name = reading.label("appliance_name");
    fold(reading, array, &appliance, |row| match detail {
        Some(detail) => row.number(detail, value),
        None => row.performance(PERFORMANCE, reading.metric, value),
    });
}

fn read_appliance_space(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(id) = reading.label("appliance_id") else {
        return;
    };
    let bytes = whole(reading.value);
    let ratio = positive(reading.value);
    let says = reading
        .metric
        .strip_prefix("powerstore_cap_last_")
        .unwrap_or_default();
    let space = slot(&mut array.power_store.appliances, id);
    match says {
        "physical_total" => space.total = Some(bytes),
        "physical_used" => space.used = Some(bytes),
        "data_physical_used" => space.data_physical_used = Some(bytes),
        "data_reduction" => space.data_reduction = Some(ratio),
        _ => {}
    }
    let appliance = Object {
        kind: APPLIANCE,
        id: id.to_string(),
        name: None,
        group: None,
    };
    fold(reading, array, &appliance, |row| match says {
        "physical_total" => row.capacity_bytes = Some(bytes),
        "physical_used" => row.used_bytes = Some(bytes),
        "data_physical_used" => row.number("dataPhysicalUsedBytes", bytes),
        "data_reduction" => row.data_reduction_ratio = Some(ratio),
        "logical_provisioned" => row.number("logicalProvisionedBytes", bytes),
        "logical_used" => row.number("logicalUsedBytes", bytes),
        "efficiency_ratio" => row.number("efficiencyRatio", ratio),
        "snapshot_savings" => row.number("snapshotSavings", ratio),
        "thin_savings" => row.number("thinSavings", ratio),
        _ => {}
    });
    sum_appliances(array);
}

/// `updateClusterSpace`: the cluster's space is its appliances' together, and its data
/// reduction theirs, each weighed by the data it holds where every one says how much.
fn sum_appliances(array: &mut ArraySnapshot) {
    let appliances: Vec<ApplianceSpace> = array.power_store.appliances.values().copied().collect();
    let with_total: Vec<(f64, Option<f64>)> = appliances
        .iter()
        .filter_map(|space| Some((space.total?, space.used)))
        .collect();
    if !with_total.is_empty() {
        let total: f64 = with_total.iter().map(|(total, _)| total).sum();
        array.capacity_bytes = Some(total);
        // Free space is known once every appliance says what it uses.
        array.empty_bytes = with_total
            .iter()
            .map(|(_, used)| *used)
            .sum::<Option<f64>>()
            .map(|used| positive(total - used));
    }
    let reductions: Vec<(f64, f64)> = appliances
        .iter()
        .filter_map(|space| {
            Some((
                space.data_reduction?,
                space.data_physical_used.unwrap_or_default(),
            ))
        })
        .collect();
    if reductions.is_empty() {
        return;
    }
    let weight: f64 = reductions.iter().map(|(_, held)| held).sum();
    let every_one_weighs = reductions.iter().all(|(_, held)| *held > 0.0);
    array.data_reduction_ratio = Some(if every_one_weighs {
        reductions
            .iter()
            .map(|(reduction, held)| reduction * held)
            .sum::<f64>()
            / weight
    } else {
        reductions
            .iter()
            .map(|(reduction, _)| reduction)
            .sum::<f64>()
            / reductions.len() as f64
    });
}

fn read_hardware(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = reading.label("name") else {
        return;
    };
    let appliance = reading.label("appliance_id");
    let health = if reading.is_on() {
        "healthy"
    } else {
        "unhealthy"
    };
    let part = match reading.metric {
        "powerstore_hardware_node_state" => Some("Node"),
        "powerstore_hardware_fan_state" => Some("Fan"),
        "powerstore_hardware_power_supply_state" => Some("Power Supply"),
        "powerstore_hardware_battery_state" => Some("Battery"),
        _ => None,
    };
    if let Some(part) = part {
        let object = Object::part(HARDWARE, appliance, name);
        fold(reading, array, &object, |row| {
            row.component_type = owned(Some(part));
            row.status = owned(Some(health));
            if part == "Node" {
                // A node says its state in words.
                row.status = lower(reading.label("state")).or(row.status.take());
                row.label("serialNumber", reading.label("serial_number"));
            }
        });
        return;
    }
    let object = Object::part(DRIVE, appliance, name);
    match reading.metric {
        "powerstore_hardware_drive_state" => fold(reading, array, &object, |row| {
            row.status = owned(Some(health));
        }),
        "powerstore_hardware_drive_size" => fold(reading, array, &object, |row| {
            row.capacity_bytes = Some(whole(reading.value));
            if let Some(drive_type) = reading.label("drive_type") {
                row.component_type = Some(drive_type.replace('_', " "));
                // "NVMe_SSD", "SAS_SSD".
                row.label(
                    "protocol",
                    ["NVMe", "SAS"].into_iter().find(|protocol| {
                        drive_type
                            .strip_prefix(protocol)
                            .and_then(|rest| rest.strip_prefix('_'))
                            .is_some_and(|rest| !rest.is_empty())
                    }),
                );
            }
        }),
        "powerstore_wear_metrics_by_drive" => fold(reading, array, &object, |row| {
            row.number("enduranceRemainingPercent", positive(reading.value));
        }),
        _ => {}
    }
}

/// What a port's error series counts (`FC_ERROR_DETAILS`, `ETH_ERROR_DETAILS`).
fn error_detail(metric: &str) -> Option<&'static str> {
    Some(match metric {
        "powerstore_metricfcport_avg_invalid_crc_count_ps"
        | "powerstore_metricethport_avg_pkt_rx_crc_error_ps" => "crcErrorsPerSec",
        "powerstore_metricfcport_avg_link_failure_count_ps" => "linkFailuresPerSec",
        "powerstore_metricfcport_avg_loss_of_signal_count_ps" => "lossOfSignalPerSec",
        "powerstore_metricfcport_avg_loss_of_sync_count_ps" => "lossOfSyncPerSec",
        "powerstore_metricfcport_avg_invalid_tx_word_count_ps" => "invalidTxWordsPerSec",
        "powerstore_metricfcport_avg_prim_seq_prot_err_count_ps" => "primitiveSequenceErrorsPerSec",
        "powerstore_metricfcport_avg_dumped_frames_ps" => "dumpedFramesPerSec",
        "powerstore_metricethport_avg_pkt_rx_no_buffer_error_ps" => "noBufferErrorsPerSec",
        "powerstore_metricethport_avg_pkt_tx_error_ps" => "transmitErrorsPerSec",
        _ => return None,
    })
}

fn read_port(reading: &Reading<'_>, array: &mut ArraySnapshot, is_fibre_channel: bool) {
    let label = if is_fibre_channel {
        "fc_port_id"
    } else {
        "eth_port_id"
    };
    let Some(name) = reading.label(label) else {
        return;
    };
    let port = Object::part(NETWORK_INTERFACE, reading.label("appliance_id"), name);
    let value = positive(reading.value);
    let component_type = if is_fibre_channel {
        "Fibre Channel"
    } else {
        "Ethernet"
    };
    let mut say = |apply: &dyn Fn(&mut Entry)| {
        fold(reading, array, &port, |row| {
            row.component_type = owned(Some(component_type));
            apply(row);
        });
    };
    match reading.metric {
        "powerstore_fc_port_is_link_up" | "powerstore_eth_port_is_link_up" => say(&|row| {
            row.status = owned(Some(if reading.is_on() { "up" } else { "down" }));
        }),
        "powerstore_fc_port_current_speed" | "powerstore_eth_port_current_speed" => say(&|row| {
            if value > 0.0 {
                row.number("speedGbps", value);
                row.number("speedBytesPerSec", value * 1e9 / 8.0);
            }
        }),
        "powerstore_metricfcport_avg_read_latency" => {
            say(&|row| row.read_latency_usec = Some(value));
        }
        "powerstore_metricfcport_avg_write_latency" => {
            say(&|row| row.write_latency_usec = Some(value));
        }
        "powerstore_metricfcport_avg_total_iops" => say(&|row| row.number("totalIops", value)),
        "powerstore_metricfcport_avg_total_bandwidth" => {
            say(&|row| row.number("totalBytesPerSec", value));
        }
        "powerstore_metricethport_avg_bytes_rx_ps" => {
            say(&|row| row.number("receivedBytesPerSec", value));
        }
        "powerstore_metricethport_avg_bytes_tx_ps" => {
            say(&|row| row.number("transmittedBytesPerSec", value));
        }
        metric => {
            let Some(detail) = error_detail(metric) else {
                return;
            };
            // `addPortError`: a port's errors are all its kinds of them together.
            let errors = slot(&mut array.power_store.port_errors, &port.id);
            errors.insert(metric.to_string(), value);
            let together: f64 = errors.values().sum();
            fold(reading, array, &port, |row| {
                row.component_type = owned(Some(component_type));
                row.number(detail, value);
                row.number("errorsPerSec", together);
            });
        }
    }
}

/// An object's own series names it by `name`, and its performance's by `performance_label`.
fn object_name<'a>(reading: &Reading<'a>, performance_label: &str) -> Option<&'a str> {
    reading.label(if reading.metric.starts_with("powerstore_metric") {
        performance_label
    } else {
        "name"
    })
}

/// `performanceApplier`: whether the series is one of an object's performance.
fn is_performance(metric: &str) -> bool {
    metric.starts_with("powerstore_metric")
        && (metric.ends_with("_avg_io_size") || PERFORMANCE.iter().any(|end| metric.ends_with(end)))
}

fn read_performance(row: &mut Entry, reading: &Reading<'_>) {
    if reading.metric.ends_with("_avg_io_size") {
        row.number("averageIoSizeBytes", positive(reading.value));
    } else {
        row.performance(PERFORMANCE, reading.metric, reading.value);
    }
}

fn read_volume(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = object_name(reading, "volume_id") else {
        return;
    };
    let volume = Object {
        group: reading.label("appliance_id"),
        ..Object::named(VOLUME, name)
    };
    let bytes = whole(reading.value);
    match reading.metric {
        "powerstore_volume_state" => fold(reading, array, &volume, |row| {
            row.status = owned(Some(if reading.is_on() {
                "ready"
            } else {
                "not ready"
            }));
        }),
        "powerstore_volume_size" => {
            fold(reading, array, &volume, |row| {
                row.capacity_bytes = Some(bytes);
            });
        }
        "powerstore_volume_logical_used" => {
            fold(reading, array, &volume, |row| row.used_bytes = Some(bytes));
        }
        metric if is_performance(metric) => {
            fold(reading, array, &volume, |row| {
                read_performance(row, reading);
            });
        }
        _ => {}
    }
}

fn read_volume_group(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = object_name(reading, "volume_group_id") else {
        return;
    };
    let group = Object::named(VOLUME_GROUP, name);
    let is_capacity = reading.metric == "powerstore_volumegroup_logical_provisioned";
    if is_capacity || reading.metric == "powerstore_volumegroup_logical_used" {
        let appliances = slot(&mut array.power_store.volume_group_appliances, name);
        appliances.extend(owned(reading.label("appliance_id")));
        let spanned = appliances
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        fold(reading, array, &group, |row| {
            let bytes = Some(whole(reading.value));
            if is_capacity {
                row.capacity_bytes = bytes;
            } else {
                row.used_bytes = bytes;
            }
            row.label(
                "appliances",
                Some(spanned.as_str()).filter(|spanned| !spanned.is_empty()),
            );
        });
    } else if is_performance(reading.metric) {
        fold(reading, array, &group, |row| read_performance(row, reading));
    }
}

fn read_nas_server(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = object_name(reading, "nas_id") else {
        return;
    };
    let server = Object::named(NAS_SERVER, name);
    if reading.metric == "powerstore_nas_server_operational_status" {
        fold(reading, array, &server, |row| {
            row.status = owned(Some(if reading.is_on() {
                "started"
            } else {
                "not started"
            }));
        });
    } else if is_performance(reading.metric) {
        fold(reading, array, &server, |row| {
            read_performance(row, reading);
        });
    }
}

fn read_file_system(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = reading.label("name") else {
        return;
    };
    let file_system = Object::named(FILE_SYSTEM, name);
    let bytes = whole(reading.value);
    match reading.metric {
        "powerstore_filesystem_logical_provisioned" => {
            fold(reading, array, &file_system, |row| {
                row.capacity_bytes = Some(bytes);
            });
        }
        "powerstore_filesystem_logical_used" => {
            fold(reading, array, &file_system, |row| {
                row.used_bytes = Some(bytes);
            });
        }
        "powerstore_filesystem_thin_savings" => fold(reading, array, &file_system, |row| {
            row.number("thinSavings", positive(reading.value));
        }),
        metric if is_performance(metric) => fold(reading, array, &file_system, |row| {
            read_performance(row, reading);
        }),
        _ => {}
    }
}
