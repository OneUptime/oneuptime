//! Pure Storage's OpenMetrics exporters: FlashArray's `purefa_*` series and FlashBlade's
//! `purefb_*` (Node's `FlashArrayExtractor`, `FlashBladeExtractor` and
//! `PureStorageSeries`).

use super::platforms::{Platform, FLASH_ARRAY, FLASH_BLADE};
use super::{
    first_said, lower, owned, positive, whole, ArraySnapshot, Entry, Severity, BUCKET, CONTROLLER,
    DIRECTORY, DRIVE, FILE_SYSTEM, HARDWARE, HOST, NETWORK_INTERFACE, POD, SCRAPE_ENDPOINT_LABEL,
    VOLUME,
};
use crate::inventory::snapshot::Reading;

/// `readPureInfo`.
fn read_info(reading: &Reading<'_>, array: &mut ArraySnapshot, platform: &Platform) {
    first_said(&mut array.reported_name, reading.label("array_name"));
    first_said(&mut array.system_id, reading.label("system_id"));
    first_said(&mut array.os_name, reading.label("os"));
    first_said(&mut array.os_version, reading.label("version"));
    array.scraped(reading.label(SCRAPE_ENDPOINT_LABEL), platform);
}

/// `readPureOpenAlert`: a hidden alert is not open.
fn read_open_alert(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    array.saw_alerts = true;
    let severity = reading.label("severity");
    if lower(severity).as_deref() == Some("hidden") {
        return;
    }
    let key = [
        "code",
        "name",
        "component_name",
        "component_type",
        "created",
        "summary",
    ]
    .map(|label| reading.label(label).unwrap_or_default())
    .join("|");
    array.open_alert(key, Severity::of(severity));
}

/// The array's own space. Its alerts come from the same endpoint, so a scrape that sends
/// this and no alert says none is open.
fn read_array_space(reading: &Reading<'_>, array: &mut ArraySnapshot, metric: &str) {
    let value = Some(positive(reading.value));
    match metric {
        "space_bytes" => {
            array.saw_alerts = true;
            match reading.label("space") {
                Some("capacity") => array.capacity_bytes = value,
                Some("empty") => array.empty_bytes = value,
                _ => {}
            }
        }
        "space_utilization" => {
            array.saw_alerts = true;
            array.utilization_percent = value;
        }
        "space_data_reduction_ratio" => array.data_reduction_ratio = value,
        _ => {}
    }
}

/// What every object with a space and I/O says of them (`applyPureSpaceDimension`,
/// `applyPurePerformance`).
fn read_usage(row: &mut Entry, reading: &Reading<'_>) {
    let (metric, value) = (reading.metric, reading.value);
    if metric.ends_with("_space_data_reduction_ratio") {
        row.data_reduction_ratio = Some(positive(value));
    } else if metric.ends_with("_space_bytes") {
        match reading.label("space") {
            Some("total_provisioned") => row.capacity_bytes = Some(whole(value)),
            Some("total_physical") => row.used_bytes = Some(whole(value)),
            _ => {}
        }
    } else if metric.ends_with("_performance_latency_usec") {
        match reading.label("dimension") {
            Some("usec_per_read_op") => row.read_latency_usec = Some(positive(value)),
            Some("usec_per_write_op") => row.write_latency_usec = Some(positive(value)),
            _ => {}
        }
    } else if metric.ends_with("_performance_throughput_iops") {
        match reading.label("dimension") {
            Some("reads_per_sec") => row.read_iops = Some(positive(value)),
            Some("writes_per_sec") => row.write_iops = Some(positive(value)),
            _ => {}
        }
    } else if metric.ends_with("_performance_bandwidth_bytes") {
        match reading.label("dimension") {
            Some("read_bytes_per_sec") => row.read_bytes_per_sec = Some(positive(value)),
            Some("write_bytes_per_sec") => row.write_bytes_per_sec = Some(positive(value)),
            _ => {}
        }
    }
}

/// `extractFlashArraySeries`.
pub(super) fn read_flash_array(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let metric = reading.metric;
    match metric {
        "purefa_info" => read_info(reading, array, &FLASH_ARRAY),
        "purefa_alerts_open" => read_open_alert(reading, array),
        _ => {
            if let Some(space) = metric.strip_prefix("purefa_array_") {
                read_array_space(reading, array, space);
            } else if metric.starts_with("purefa_network_interface_") {
                read_network_interface(reading, array);
            } else if metric.starts_with("purefa_volume_group_") {
                // A group's own series: no volume's.
            } else if metric.starts_with("purefa_volume_") {
                read_volume(reading, array);
            } else if metric.starts_with("purefa_host_") {
                read_host(reading, array);
            } else if metric.starts_with("purefa_pod_") {
                read_pod(reading, array);
            } else if metric.starts_with("purefa_directory_") {
                if let Some(name) = reading.label("name") {
                    array.complete_kinds.insert(DIRECTORY);
                    array.row(reading, DIRECTORY, name, |row| {
                        row.name = owned(Some(name));
                        read_usage(row, reading);
                    });
                }
            } else {
                read_hardware(reading, array);
            }
        }
    }
}

fn read_hardware(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    if reading.metric == "purefa_hw_controller_info" {
        if let Some(name) = reading.label("name") {
            array.complete_kinds.insert(CONTROLLER);
            array.row(reading, CONTROLLER, name, |row| {
                row.name = owned(Some(name));
                row.status = lower(reading.label("status"));
                row.status_detail = owned(reading.label("mode"));
                row.model = owned(reading.label("model"));
                row.firmware_version = owned(reading.label("version"));
                row.component_type = owned(reading.label("type"));
            });
        }
        return;
    }
    let Some(name) = reading.label("component_name") else {
        return;
    };
    let component_type = owned(reading.label("component_type"));
    let status = lower(reading.label("component_status"));
    match reading.metric {
        "purefa_hw_component_status" => {
            array.complete_kinds.insert(HARDWARE);
            array.row(reading, HARDWARE, name, |row| {
                row.name = owned(Some(name));
                row.status = status;
                row.component_type = component_type;
            });
        }
        "purefa_hw_component_temperature_celsius" => {
            array.row(reading, HARDWARE, name, |row| {
                row.name = owned(Some(name));
                row.component_type = component_type;
                row.temperature_celsius = Some(reading.value);
            });
        }
        "purefa_drive_capacity_bytes" => {
            array.complete_kinds.insert(DRIVE);
            array.row(reading, DRIVE, name, |row| {
                row.name = owned(Some(name));
                row.status = status;
                row.component_type = component_type;
                row.capacity_bytes = Some(whole(reading.value));
                row.label("protocol", reading.label("component_protocol"));
            });
        }
        _ => {}
    }
}

fn read_network_interface(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = reading.label("name") else {
        return;
    };
    let value = positive(reading.value);
    let dimension = reading.label("dimension");
    let rate = match reading.metric {
        "purefa_network_interface_speed_bandwidth_bytes" => {
            array.complete_kinds.insert(NETWORK_INTERFACE);
            "speedBytesPerSec"
        }
        "purefa_network_interface_performance_bandwidth_bytes" => match dimension {
            Some("received_bytes_per_sec") => "receivedBytesPerSec",
            Some("transmitted_bytes_per_sec") => "transmittedBytesPerSec",
            _ => return,
        },
        "purefa_network_interface_performance_errors"
            if dimension == Some("total_errors_per_sec") =>
        {
            "errorsPerSec"
        }
        _ => return,
    };
    array.row(reading, NETWORK_INTERFACE, name, |row| {
        row.name = owned(Some(name));
        row.component_type = owned(reading.label("type"));
        row.number(rate, value);
        if rate == "speedBytesPerSec" {
            row.status = match lower(reading.label("enabled")).as_deref() {
                Some("true") => Some("enabled".to_string()),
                Some("false") => Some("disabled".to_string()),
                _ => None,
            };
            row.label("services", reading.label("services"));
            row.label("ethSubtype", reading.label("ethsubtype"));
        }
    });
}

fn read_volume(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = reading.label("name") else {
        return;
    };
    array.complete_kinds.insert(VOLUME);
    array.row(reading, VOLUME, name, |row| {
        row.name = owned(Some(name));
        row.group_name = owned(
            reading
                .label("pod")
                .or_else(|| reading.label("volume_group")),
        );
        row.label("naaId", reading.label("naa_id"));
        match reading.metric {
            "purefa_volume_qos_iops_limit" => {
                row.number("qosIopsLimit", positive(reading.value));
            }
            "purefa_volume_qos_bandwidth_bytes_per_sec_limit" => {
                row.number("qosBandwidthBytesPerSecLimit", positive(reading.value));
            }
            _ => read_usage(row, reading),
        }
    });
}

fn read_host(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = reading.label("host") else {
        return;
    };
    array.complete_kinds.insert(HOST);
    let connects = reading.metric == "purefa_host_connections_info";
    if connects {
        array.connect(name, reading.label("volume"), reading.observed_at);
    }
    array.row(reading, HOST, name, |row| {
        row.name = owned(Some(name));
        if connects {
            row.group_name = owned(reading.label("hostgroup"));
        } else if reading.metric == "purefa_host_connectivity_info" {
            row.status = lower(reading.label("status"));
            row.status_detail = owned(reading.label("details"));
        } else {
            read_usage(row, reading);
        }
    });
}

fn read_pod(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let metric = reading.metric;
    let name = reading.label(if metric.starts_with("purefa_pod_replica_links_") {
        "local_pod"
    } else if metric == "purefa_pod_mediator_status" {
        "pod"
    } else {
        "name"
    });
    let Some(name) = name else {
        return;
    };
    array.complete_kinds.insert(POD);
    array.row(reading, POD, name, |row| {
        row.name = owned(Some(name));
        match metric {
            "purefa_pod_replica_links_lag_max_msec" => {
                row.replication_lag_ms = Some(positive(reading.value));
                row.status = lower(reading.label("status"));
                row.label("remote", reading.label("remote"));
                row.label("remotePod", reading.label("remote_pod"));
                row.label("direction", reading.label("direction"));
            }
            "purefa_pod_replica_links_lag_average_msec" => {
                row.number("averageLagMs", positive(reading.value));
            }
            "purefa_pod_mediator_status" => {
                row.label("mediatorStatus", lower(reading.label("status")).as_deref());
            }
            _ => read_usage(row, reading),
        }
    });
}

/// `extractFlashBladeSeries`.
pub(super) fn read_flash_blade(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let metric = reading.metric;
    match metric {
        "purefb_info" => read_info(reading, array, &FLASH_BLADE),
        "purefb_alerts_open" => read_open_alert(reading, array),
        "purefb_hardware_health" => {
            let Some(name) = reading.label("name") else {
                return;
            };
            array.complete_kinds.insert(HARDWARE);
            array.row(reading, HARDWARE, name, |row| {
                row.name = owned(Some(name));
                row.component_type = owned(reading.label("type"));
                let status = if reading.value == 1.0 {
                    "healthy"
                } else if reading.value == 2.0 {
                    "unused"
                } else {
                    "unhealthy"
                };
                row.status = Some(status.to_string());
                row.label("slot", reading.label("slot"));
            });
        }
        _ => {
            if let Some(space) = metric.strip_prefix("purefb_array_") {
                // The other rows are of the array's file systems or its object store alone.
                if reading.label("type") == Some("array") {
                    read_array_space(reading, array, space);
                }
            } else if metric.starts_with("purefb_file_systems_") {
                read_file_system(reading, array);
            } else if metric.starts_with("purefb_buckets_") {
                read_bucket(reading, array);
            }
        }
    }
}

fn read_file_system(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = reading.label("name") else {
        return;
    };
    array.complete_kinds.insert(FILE_SYSTEM);
    array.row(reading, FILE_SYSTEM, name, |row| {
        row.name = owned(Some(name));
        row.label("nfs", reading.label("nfs"));
        row.label("smb", reading.label("smb"));
        row.label("nfsPolicy", reading.label("nfspolicy"));
        if reading.metric == "purefb_file_systems_space_bytes"
            && reading.label("space") == Some("provisioned")
        {
            row.number("provisionedBytes", whole(reading.value));
        }
        read_usage(row, reading);
    });
}

fn read_bucket(reading: &Reading<'_>, array: &mut ArraySnapshot) {
    let Some(name) = reading.label("name") else {
        return;
    };
    array.complete_kinds.insert(BUCKET);
    array.row(reading, BUCKET, name, |row| {
        row.name = owned(Some(name));
        row.group_name = owned(reading.label("account"));
        match reading.metric {
            "purefb_buckets_space_bytes" => match reading.label("space") {
                Some("total_physical") => row.used_bytes = Some(whole(reading.value)),
                Some("virtual") => row.number("virtualBytes", whole(reading.value)),
                _ => {}
            },
            "purefb_buckets_quota_space_bytes" => {
                row.capacity_bytes = Some(whole(reading.value));
                if let Some(hard) = reading.label("hard_limit_enabled") {
                    row.detail("hardLimitEnabled", hard == "true");
                }
            }
            "purefb_buckets_object_count" => row.number("objectCount", whole(reading.value)),
            _ => read_usage(row, reading),
        }
    });
}
