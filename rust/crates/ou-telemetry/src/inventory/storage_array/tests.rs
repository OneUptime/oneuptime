use super::*;
use crate::otlp_codec::{AnyValue, KeyValue};
use chrono::Duration;
use serde_json::json;

type TestResult = Result<(), String>;

/// One series of an exporter: its name, its value and its labels.
type Series<'a> = (&'a str, f64, &'a [(&'a str, &'a str)]);

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::<Utc>::from_timestamp_nanos(1_790_298_600_000_000_000) + Duration::seconds(seconds)
}

fn observe(array: &mut ArraySnapshot, observed_at: DateTime<Utc>, series: &[Series<'_>]) {
    for (metric, value, labels) in series {
        let labels: Vec<KeyValue> = labels
            .iter()
            .map(|(key, value)| KeyValue {
                key: (*key).to_string(),
                value: AnyValue::String((*value).to_string()),
            })
            .collect();
        array.observe(&Reading {
            scope: "",
            metric: &metric.to_lowercase(),
            value: *value,
            observed_at,
            is_stale: false,
            labels: &labels,
        });
    }
}

/// What one scrape says, its rows settled.
fn scraped(series: &[Series<'_>]) -> ArraySnapshot {
    let mut array = ArraySnapshot::default();
    observe(&mut array, at(0), series);
    array.finish();
    array
}

fn row<'a>(array: &'a ArraySnapshot, kind: &'static str, id: &str) -> Result<&'a Entry, String> {
    array
        .entries
        .get(&(kind, id.to_string()))
        .ok_or_else(|| format!("no {kind} {id} in {:?}", array.entries.keys()))
}

/// What the array says of itself, without what it does not.
fn said(array: &ArraySnapshot) -> BTreeMap<&'static str, Value> {
    array
        .extras()
        .into_iter()
        .filter_map(|(column, value)| {
            let value = match value? {
                MetadataValue::Text(text) => Value::from(text),
                MetadataValue::Integer(number) => Value::from(number),
                MetadataValue::Bigint(number) => Value::from(number),
                MetadataValue::Number(value) => number(value),
                MetadataValue::Flag(flag) => Value::from(flag),
                MetadataValue::Json(value) => value,
                MetadataValue::Timestamp(at) => Value::from(at.to_rfc3339()),
            };
            Some((column, value))
        })
        .collect()
}

fn statuses(array: &ArraySnapshot, kind: &str) -> Vec<(String, Option<String>)> {
    array
        .entries
        .values()
        .filter(|entry| entry.kind == kind)
        .map(|entry| (entry.external_id.clone(), entry.status.clone()))
        .collect()
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

#[test]
fn a_flash_array_s_volumes_hosts_and_alerts_are_read_from_its_exporter() -> TestResult {
    let volume = [("name", "prod/vol1"), ("naa_id", "naa.1"), ("pod", "prod")];
    let array = scraped(&[
        (
            "purefa_info",
            1.0,
            &[
                ("array_name", "fa-01"),
                ("system_id", "sys-1"),
                ("os", "Purity//FA"),
                ("version", "6.4.10"),
            ],
        ),
        (
            "purefa_array_space_bytes",
            100.0 * GIB,
            &[("space", "capacity")],
        ),
        (
            "purefa_array_space_bytes",
            75.0 * GIB,
            &[("space", "empty")],
        ),
        ("purefa_array_space_data_reduction_ratio", 4.257, &[]),
        (
            "purefa_alerts_open",
            1.0,
            &[("severity", "critical"), ("code", "41"), ("name", "a")],
        ),
        (
            "purefa_alerts_open",
            1.0,
            &[("severity", "hidden"), ("code", "42"), ("name", "b")],
        ),
        (
            "purefa_volume_space_bytes",
            10.0 * GIB,
            &[
                volume[0],
                volume[1],
                volume[2],
                ("space", "total_provisioned"),
            ],
        ),
        (
            "purefa_volume_space_bytes",
            2.5 * GIB,
            &[volume[0], volume[1], volume[2], ("space", "total_physical")],
        ),
        (
            "purefa_volume_performance_latency_usec",
            310.5,
            &[volume[0], ("dimension", "usec_per_read_op")],
        ),
        (
            "purefa_volume_performance_throughput_iops",
            -1.0,
            &[volume[0], ("dimension", "writes_per_sec")],
        ),
        ("purefa_volume_qos_iops_limit", 5000.0, &[volume[0]]),
        (
            "purefa_host_connections_info",
            1.0,
            &[
                ("host", "esx-1"),
                ("volume", "prod/vol1"),
                ("hostgroup", "esx"),
            ],
        ),
        (
            "purefa_host_connections_info",
            1.0,
            &[("host", "esx-1"), ("volume", "vol-unlisted")],
        ),
        ("purefa_host_connections_info", 1.0, &[("host", "esx-2")]),
        (
            "purefa_hw_component_status",
            1.0,
            &[
                ("component_name", "CH0.BAY1"),
                ("component_status", "Healthy"),
                ("component_type", "drive_bay"),
            ],
        ),
    ]);
    assert_eq!(
        Value::from_iter(said(&array)),
        json!({
            "storageSystem": "purestorage.flasharray", "reportedName": "fa-01",
            "systemId": "sys-1", "osName": "Purity//FA", "osVersion": "6.4.10",
            "capacityBytes": 107_374_182_400_i64, "usedBytes": 26_843_545_600_i64,
            "capacityUsedPercent": 25, "dataReductionRatio": 4.26,
            "openAlertCount": 1, "criticalAlertCount": 1, "warningAlertCount": 0,
            "volumeCount": 1, "hostCount": 2, "hardwareComponentCount": 1,
            "unhealthyHardwareCount": 0, "healthStatus": 2,
        })
    );
    let vol1 = row(&array, VOLUME, "prod/vol1")?;
    assert_eq!(vol1.group_name.as_deref(), Some("prod"));
    assert_eq!(vol1.capacity_bytes, Some(10.0 * GIB));
    assert_eq!(vol1.used_bytes, Some(2.5 * GIB));
    assert_eq!(vol1.read_latency_usec, Some(310.5));
    assert_eq!(vol1.write_iops, Some(0.0));
    assert_eq!(vol1.connection_count, Some(1.0));
    assert_eq!(
        Value::Object(vol1.details.clone()),
        json!({"naaId": "naa.1", "qosIopsLimit": 5000})
    );
    // A volume only a connection tells of has a row, and is not one of the volumes listed.
    let unlisted = row(&array, VOLUME, "vol-unlisted")?;
    assert_eq!(unlisted.connection_count, Some(1.0));
    assert_eq!(row(&array, HOST, "esx-1")?.connection_count, Some(2.0));
    assert_eq!(row(&array, HOST, "esx-2")?.connection_count, Some(0.0));
    assert_eq!(
        array.volume_connections(),
        Some(BTreeMap::from([("prod/vol1", 1), ("vol-unlisted", 1)]))
    );
    assert_eq!(
        row(&array, HARDWARE, "CH0.BAY1")?.status.as_deref(),
        Some("healthy")
    );
    Ok(())
}

#[test]
fn a_kind_is_counted_only_when_the_exporter_lists_it_whole() {
    // The hosts' endpoint was scraped and there are none; nothing is said of the volumes.
    let hosts = scraped(&[(
        "purefa_info",
        1.0,
        &[("array_name", "fa-01"), ("scrape_endpoint", "Hosts")],
    )]);
    assert_eq!(
        hosts.counts_by_kind().map(Value::Object),
        Some(json!({"Host": 0}))
    );
    assert_eq!(hosts.volume_connections(), Some(BTreeMap::new()));
    assert!(!said(&hosts).contains_key("openAlertCount"));

    let everything = scraped(&[("purefa_info", 1.0, &[("scrape_endpoint", "metrics")])]);
    assert_eq!(
        everything.counts_by_kind().map(Value::Object),
        Some(json!({"Directory": 0, "Host": 0, "Pod": 0, "Volume": 0}))
    );
    assert_eq!(said(&everything).get("openAlertCount"), Some(&json!(0)));

    let nothing = scraped(&[("purefa_array_space_utilization", 12.0, &[])]);
    assert_eq!(nothing.counts_by_kind(), None);
    assert_eq!(nothing.volume_connections(), None);
}

#[test]
fn a_pod_is_as_far_behind_as_its_worst_link() -> TestResult {
    let link = |remote: &'static str, status: &'static str| {
        [
            ("local_pod", "prod"),
            ("remote", remote),
            ("status", status),
        ]
    };
    let mut array = ArraySnapshot::default();
    observe(
        &mut array,
        at(0),
        &[
            (
                "purefa_pod_replica_links_lag_max_msec",
                900.0,
                &link("dr-east", "Lagging"),
            ),
            (
                "purefa_pod_replica_links_lag_max_msec",
                20.0,
                &link("dr-west", "Replicating"),
            ),
            (
                "purefa_pod_mediator_status",
                1.0,
                &[("pod", "prod"), ("status", "unreachable")],
            ),
            (
                "purefa_pod_mediator_status",
                1.0,
                &[("pod", "prod"), ("status", "online")],
            ),
        ],
    );
    let pod = row(&array, POD, "prod")?;
    assert_eq!(pod.replication_lag_ms, Some(900.0));
    assert_eq!(pod.status.as_deref(), Some("lagging"));
    assert_eq!(
        Value::Object(pod.details.clone()),
        json!({"remote": "dr-east", "mediatorStatus": "unreachable"})
    );
    Ok(())
}

#[test]
fn a_later_reading_stands_and_an_earlier_one_fills_what_is_missing() -> TestResult {
    let space = |space: &'static str| [("name", "vol1"), ("space", space)];
    let mut array = ArraySnapshot::default();
    observe(
        &mut array,
        at(60),
        &[("purefa_volume_space_bytes", 20.0, &space("total_physical"))],
    );
    observe(
        &mut array,
        at(0),
        &[
            ("purefa_volume_space_bytes", 10.0, &space("total_physical")),
            (
                "purefa_volume_space_bytes",
                99.0,
                &space("total_provisioned"),
            ),
        ],
    );
    let volume = row(&array, VOLUME, "vol1")?;
    assert_eq!(volume.used_bytes, Some(20.0));
    assert_eq!(volume.capacity_bytes, Some(99.0));
    assert_eq!(volume.observed_at, at(60));
    Ok(())
}

#[test]
fn a_flash_blade_s_own_space_is_not_its_file_systems_or_its_buckets() -> TestResult {
    let array = scraped(&[
        (
            "purefb_array_space_bytes",
            50.0 * GIB,
            &[("type", "array"), ("space", "capacity")],
        ),
        (
            "purefb_array_space_bytes",
            9.0 * GIB,
            &[("type", "file-system"), ("space", "capacity")],
        ),
        ("purefb_array_space_utilization", 40.0, &[("type", "array")]),
        (
            "purefb_file_systems_space_bytes",
            100.0,
            &[("name", "home"), ("space", "provisioned"), ("nfs", "v3")],
        ),
        (
            "purefb_buckets_space_bytes",
            7.0,
            &[("name", "logs"), ("account", "ops"), ("space", "virtual")],
        ),
        (
            "purefb_buckets_quota_space_bytes",
            70.0,
            &[("name", "logs"), ("hard_limit_enabled", "true")],
        ),
        (
            "purefb_hardware_health",
            3.0,
            &[("name", "CH1.FM1"), ("type", "fm"), ("slot", "1")],
        ),
    ]);
    let said = said(&array);
    assert_eq!(said.get("capacityBytes"), Some(&json!(53_687_091_200_i64)));
    assert_eq!(said.get("usedBytes"), Some(&json!(21_474_836_480_i64)));
    assert_eq!(said.get("capacityUsedPercent"), Some(&json!(40)));
    assert_eq!(said.get("healthStatus"), Some(&json!(2)));
    assert_eq!(
        Value::Object(row(&array, FILE_SYSTEM, "home")?.details.clone()),
        json!({"nfs": "v3", "provisionedBytes": 100})
    );
    let bucket = row(&array, BUCKET, "logs")?;
    assert_eq!(bucket.capacity_bytes, Some(70.0));
    assert_eq!(
        Value::Object(bucket.details.clone()),
        json!({"hardLimitEnabled": true, "virtualBytes": 7})
    );
    assert_eq!(
        row(&array, HARDWARE, "CH1.FM1")?.status.as_deref(),
        Some("unhealthy")
    );
    Ok(())
}

#[test]
fn a_power_store_s_series_are_read_whatever_case_they_are_sent_in() -> TestResult {
    let a1 = ("appliance_id", "A1");
    let a2 = ("appliance_id", "A2");
    let array = scraped(&[
        (
            "powerstore_cluster",
            1.0,
            &[
                ("name", "ps-01"),
                ("global_id", "PS1"),
                ("scrape_endpoint", "cluster"),
            ],
        ),
        ("powerstore_cap_last_physical_total", 100.0 * GIB, &[a1]),
        ("powerstore_cap_last_physical_used", 25.0 * GIB, &[a1]),
        ("powerstore_cap_last_data_physical_used", 30.0, &[a1]),
        ("powerstore_cap_last_data_reduction", 2.0, &[a1]),
        ("powerstore_cap_last_physical_total", 300.0 * GIB, &[a2]),
        ("powerstore_cap_last_physical_used", 75.0 * GIB, &[a2]),
        ("powerstore_cap_last_data_physical_used", 10.0, &[a2]),
        ("powerstore_cap_last_data_reduction", 6.0, &[a2]),
        (
            "powerstore_hardware_Drive_state",
            0.0,
            &[a1, ("name", "Drive_0_0_1")],
        ),
        (
            "powerstore_hardware_drive_size",
            1000.0,
            &[a1, ("name", "Drive_0_0_1"), ("drive_type", "NVMe_SSD")],
        ),
        (
            "powerstore_hardware_Fan_state",
            1.0,
            &[a1, ("name", "Fan_1")],
        ),
        (
            "powerstore_metricVolume_avg_read_latency",
            410.0,
            &[("volume_id", "vol1")],
        ),
        ("powerstore_volume_state", 1.0, &[("name", "vol1"), a1]),
        (
            "powerstore_metricFcPort_avg_invalid_crc_count_ps",
            2.0,
            &[a1, ("fc_port_id", "FC0")],
        ),
        (
            "powerstore_metricFcPort_avg_link_failure_count_ps",
            3.0,
            &[a1, ("fc_port_id", "FC0")],
        ),
        (
            "powerstore_volumegroup_logical_used",
            5.0,
            &[("name", "vg1"), a2],
        ),
        (
            "powerstore_volumegroup_logical_provisioned",
            50.0,
            &[("name", "vg1"), a1],
        ),
    ]);
    let said = said(&array);
    assert_eq!(said.get("reportedName"), Some(&json!("ps-01")));
    assert_eq!(said.get("capacityBytes"), Some(&json!(429_496_729_600_i64)));
    assert_eq!(said.get("usedBytes"), Some(&json!(107_374_182_400_i64)));
    // Weighed by the data each appliance holds: (2 * 30 + 6 * 10) / 40.
    assert_eq!(said.get("dataReductionRatio"), Some(&json!(3)));
    assert_eq!(said.get("unhealthyHardwareCount"), Some(&json!(1)));
    // Its alerts come over syslog, so its health is its parts'.
    assert_eq!(said.get("healthStatus"), Some(&json!(2)));

    let drive = row(&array, DRIVE, "A1/Drive_0_0_1")?;
    assert_eq!(drive.status.as_deref(), Some("unhealthy"));
    assert_eq!(drive.component_type.as_deref(), Some("NVMe SSD"));
    assert_eq!(drive.details.get("protocol"), Some(&json!("NVMe")));
    let volume = row(&array, VOLUME, "vol1")?;
    assert_eq!(volume.read_latency_usec, Some(410.0));
    assert_eq!(volume.status.as_deref(), Some("ready"));
    assert_eq!(
        Value::Object(row(&array, NETWORK_INTERFACE, "A1/FC0")?.details.clone()),
        json!({"crcErrorsPerSec": 2, "linkFailuresPerSec": 3, "errorsPerSec": 5})
    );
    let group = row(&array, "VolumeGroup", "vg1")?;
    assert_eq!(group.capacity_bytes, Some(50.0));
    assert_eq!(group.details.get("appliances"), Some(&json!("A1, A2")));
    Ok(())
}

#[test]
fn an_ontap_cluster_s_states_are_settled_from_all_its_series() -> TestResult {
    let cluster = ("cluster", "prod");
    let listed = |object: &'static str| {
        [
            cluster,
            ("collector", "Rest"),
            ("object", object),
            ("task", "data"),
        ]
    };
    let array = scraped(&[
        ("netapp_metadata_collector_instances", 2.0, &listed("Node")),
        ("netapp_metadata_collector_instances", 1.0, &listed("SVM")),
        (
            "netapp_metadata_collector_instances",
            1.0,
            &listed("Health"),
        ),
        (
            "netapp_metadata_component_status",
            1.0,
            &[
                ("type", "collector"),
                ("name", "Rest"),
                ("target", "Lun"),
                ("reason", "No instances found"),
            ],
        ),
        (
            "netapp_node_labels",
            1.0,
            &[
                cluster,
                ("node", "n1"),
                ("version", "NetApp Release 9.14.1P2: Wed Jan 17"),
                ("ha_partner", "n2"),
                (
                    "warnings",
                    "There are no failed fans; 1 power supply failed",
                ),
            ],
        ),
        ("netapp_node_new_status", 1.0, &[("node", "n1")]),
        ("netapp_node_failed_power", 1.0, &[("node", "n1")]),
        ("netapp_node_new_status", 0.0, &[("node", "n2")]),
        (
            "netapp_svm_labels",
            1.0,
            &[
                ("svm", "web"),
                ("type", "data"),
                ("state", "Running"),
                ("nfs_protocol_enabled", "true"),
                ("iscsi_service_enabled", "true"),
            ],
        ),
        (
            "netapp_svm_labels",
            1.0,
            &[("svm", "prod-admin"), ("type", "Admin")],
        ),
        (
            "netapp_volume_new_status",
            0.0,
            &[("svm", "web"), ("volume", "data"), ("node", "n1, n2")],
        ),
        (
            "netapp_volume_sis_total_saved_percent",
            50.0,
            &[("svm", "web"), ("volume", "data")],
        ),
        ("netapp_aggr_space_total", 100.0 * GIB, &[("aggr", "a1")]),
        ("netapp_aggr_space_used", 60.0 * GIB, &[("aggr", "a1")]),
        (
            "netapp_disk_labels",
            1.0,
            &[
                ("disk", "1.0.14"),
                ("container_type", "Broken"),
                ("outage", "failed"),
                ("node", "n1"),
            ],
        ),
        (
            "netapp_environment_sensor_status",
            0.0,
            &[
                ("node", "n1"),
                ("sensor", "CPU Temp"),
                ("threshold_state", "warn_high"),
            ],
        ),
        (
            "netapp_environment_sensor_threshold_value",
            81.456,
            &[("node", "n1"), ("sensor", "CPU Temp"), ("unit", "C")],
        ),
        (
            "netapp_nic_rx_total_errors",
            90.0,
            &[("node", "n1"), ("nic", "e0a")],
        ),
        (
            "netapp_nic_tx_total_errors",
            30.0,
            &[("node", "n1"), ("nic", "e0a")],
        ),
        (
            "netapp_health_ha_alerts",
            1.0,
            &[
                ("node", "n2"),
                ("severity", "error"),
                ("state_description", "down"),
            ],
        ),
        (
            "netapp_health_lif_alerts",
            1.0,
            &[("svm", "web"), ("lif", "l1")],
        ),
        (
            "netapp_snapmirror_lag_time",
            90.0,
            &[
                ("relationship_id", "r1"),
                ("destination_location", "dr:data"),
            ],
        ),
    ]);
    let said = said(&array);
    for (column, value) in [
        ("reportedName", json!("prod")),
        ("osName", json!("ONTAP")),
        ("osVersion", json!("9.14.1P2")),
        ("capacityUsedPercent", json!(60)),
        ("openAlertCount", json!(2)),
        ("criticalAlertCount", json!(1)),
        ("warningAlertCount", json!(1)),
        ("healthStatus", json!(2)),
    ] {
        assert_eq!(said.get(column), Some(&value), "{column}");
    }
    assert_eq!(
        array.counts_by_kind().map(Value::Object),
        Some(json!({"Controller": 2, "Lun": 0, "Svm": 1}))
    );

    let n1 = row(&array, CONTROLLER, "n1")?;
    assert_eq!(n1.status.as_deref(), Some("degraded"));
    assert_eq!(n1.status_detail.as_deref(), Some("1 power supply failed"));
    let n2 = row(&array, CONTROLLER, "n2")?;
    assert_eq!(n2.status.as_deref(), Some("unhealthy"));
    assert_eq!(n2.details.get("takeoverPossible"), Some(&json!(false)));
    assert_eq!(
        statuses(&array, "Svm"),
        [("web".to_string(), Some("running".to_string()))]
    );
    assert_eq!(
        row(&array, "Svm", "web")?.details.get("protocols"),
        Some(&json!("NFS, iSCSI"))
    );
    let volume = row(&array, VOLUME, "web:data")?;
    assert_eq!(volume.status.as_deref(), Some("offline"));
    assert_eq!(volume.data_reduction_ratio, Some(2.0));
    assert_eq!(volume.details.get("node"), Some(&json!("n1")));
    let disk = row(&array, DRIVE, "1.0.14")?;
    assert_eq!(disk.status.as_deref(), Some("broken"));
    assert_eq!(disk.group_name.as_deref(), Some("1.0"));
    assert_eq!(disk.details.get("shelfBay"), Some(&json!("1.0 / 14")));
    let sensor = row(&array, HARDWARE, "n1 CPU Temp")?;
    assert_eq!(sensor.status.as_deref(), Some("degraded"));
    assert_eq!(
        sensor.details.get("statusReason"),
        Some(&json!("warn_high, 81.46\u{a0}C"))
    );
    assert_eq!(
        row(&array, NETWORK_INTERFACE, "n1:e0a")?
            .details
            .get("errorsPerSec"),
        Some(&json!(2))
    );
    assert_eq!(
        row(&array, "SnapMirror", "r1")?.replication_lag_ms,
        Some(90_000.0)
    );
    Ok(())
}

#[test]
fn fsx_for_ontap_has_no_hardware_to_list() {
    let array = scraped(&[(
        "netapp_metadata_collector_instances",
        1.0,
        &[
            ("cluster", "FsxId0123456789abcdef0"),
            ("collector", "Rest"),
            ("object", "NetPort"),
        ],
    )]);
    assert_eq!(
        said(&array).get("osName"),
        Some(&json!("Amazon FSx for NetApp ONTAP"))
    );
    assert_eq!(
        array.counts_by_kind().map(Value::Object),
        Some(json!({"Drive": 0, "Hardware": 0, "NetworkInterface": 0}))
    );
}

#[test]
fn a_power_max_s_groups_volumes_and_directors_are_read() -> TestResult {
    let array = scraped(&[
        (
            "powermax_array_info",
            1.0,
            &[("symmetrix_id", "000120200287"), ("microcode", "5977.1131")],
        ),
        ("powermax_array_capacity_usable_bytes", 80.0 * GIB, &[]),
        ("powermax_array_capacity_used_bytes", 20.0 * GIB, &[]),
        (
            "powermax_inventory_listed",
            1.0,
            &[("scrape_endpoint", "directors")],
        ),
        (
            "powermax_director_info",
            1.0,
            &[
                ("director", "FA-1D"),
                ("status", "Offline"),
                ("role", "frontend"),
            ],
        ),
        (
            "powermax_storage_group_info",
            1.0,
            &[
                ("storage_group", "sg1"),
                ("state", "Stable"),
                ("srp", "SRP_1"),
            ],
        ),
        (
            "powermax_storage_group_read_response_time_usec",
            -1.0,
            &[("storage_group", "sg1")],
        ),
        (
            "powermax_volume_capacity_bytes",
            5.0,
            &[("volume", "00123"), ("volume_name", "oracle")],
        ),
        (
            "powermax_srdf_group_lag_seconds",
            1.2345,
            &[("srdf_group", "10"), ("srdf_label", "dr")],
        ),
    ]);
    let said = said(&array);
    for (column, value) in [
        ("systemId", json!("000120200287")),
        ("osName", json!("HYPERMAX OS")),
        ("capacityUsedPercent", json!(25)),
        ("unhealthyHardwareCount", json!(1)),
    ] {
        assert_eq!(said.get(column), Some(&value), "{column}");
    }
    // It sends its open alerts as a series, and this scrape was not of them.
    assert_eq!(said.get("healthStatus"), None);
    assert_eq!(
        array.counts_by_kind().map(Value::Object),
        Some(json!({"Director": 1}))
    );
    let group = row(&array, "StorageGroup", "sg1")?;
    assert_eq!(group.status.as_deref(), Some("stable"));
    assert_eq!(group.read_latency_usec, None);
    assert_eq!(
        row(&array, VOLUME, "00123")?.name.as_deref(),
        Some("oracle (00123)")
    );
    let srdf = row(&array, "SrdfGroup", "10")?;
    assert_eq!(srdf.replication_lag_ms, Some(1235.0));
    assert_eq!(srdf.name.as_deref(), Some("10 dr"));
    Ok(())
}

#[test]
fn a_power_scale_node_that_is_down_is_listed_by_its_cluster() -> TestResult {
    let description = ("system_description", "ISILON Isilon OneFS v9.5.0.8 ");
    let array = scraped(&[
        (
            "powerscale_cluster_health",
            2.0,
            &[
                ("cluster", "isi"),
                ("cluster_guid", "guid-1"),
                ("configured_nodes", "1,2, 3,3"),
                ("offline_nodes", "3"),
                description,
            ],
        ),
        (
            "powerscale_node_health",
            1.0,
            &[("node", "isi-1"), description],
        ),
        (
            "powerscale_protocol_latency_microseconds",
            12.5,
            &[("node", "isi-1"), ("protocol", "nfs3")],
        ),
        (
            "powerscale_quota_usage_bytes",
            120.0,
            &[
                ("path", "/ifs/home"),
                ("type", "1"),
                ("id", "1001"),
                ("soft_defined", "1"),
                ("soft_limit", "100"),
                ("hard_defined", "2"),
                ("hard_limit", "110"),
                ("includes_snapshots", "2"),
            ],
        ),
        (
            "powerscale_drive_size_bytes",
            1000.0,
            &[
                ("node", "isi-1"),
                ("bay", "4"),
                ("status", "HEALTHY"),
                ("device", "/dev/nvd4"),
            ],
        ),
        (
            "powerscale_power_sensor_reading",
            11.9,
            &[
                ("node", "isi-1"),
                ("power_sensor", "3"),
                ("power_sensor_description", "PSU 1 Input Current"),
            ],
        ),
        (
            "powerscale_interface_status",
            1.0,
            &[
                ("node", "isi-1"),
                ("interface", "ext-1"),
                ("interface_type", "6"),
                ("speed_mbps", "10000"),
            ],
        ),
    ]);
    let said = said(&array);
    for (column, value) in [
        ("osVersion", json!("9.5.0.8")),
        ("systemId", json!("guid-1")),
        ("openAlertCount", json!(1)),
        ("criticalAlertCount", json!(1)),
        ("unhealthyHardwareCount", json!(2)),
        ("healthStatus", json!(2)),
    ] {
        assert_eq!(said.get(column), Some(&value), "{column}");
    }
    assert_eq!(
        statuses(&array, "Node"),
        [
            ("isi-1".to_string(), Some("attention".to_string())),
            ("isi-2".to_string(), None),
            ("isi-3".to_string(), Some("offline".to_string())),
        ]
    );
    let quota = row(&array, "Quota", "/ifs/home (user 1001)")?;
    assert_eq!(quota.status.as_deref(), Some("over_soft_limit"));
    assert_eq!(quota.capacity_bytes, Some(100.0));
    assert_eq!(
        Value::Object(quota.details.clone()),
        json!({
            "path": "/ifs/home", "ownerId": 1001, "hardLimitBytes": null,
            "softLimitBytes": 100, "advisoryLimitBytes": null, "includesSnapshots": false,
        })
    );
    let drive = row(&array, DRIVE, "isi-1 bay 4")?;
    assert_eq!(drive.status.as_deref(), Some("healthy"));
    assert_eq!(drive.details.get("protocol"), Some(&json!("NVMe")));
    let sensor = row(&array, HARDWARE, "isi-1/power/3")?;
    assert_eq!(sensor.component_type.as_deref(), Some("current sensor"));
    assert_eq!(sensor.details.get("unit"), Some(&json!("A")));
    let port = row(&array, NETWORK_INTERFACE, "isi-1/ext-1")?;
    assert_eq!(port.status.as_deref(), Some("up"));
    assert_eq!(
        port.details.get("speedBytesPerSec"),
        Some(&json!(1_250_000_000))
    );
    Ok(())
}

#[test]
fn the_hpe_families_are_read_by_their_own_series() -> TestResult {
    let primera = scraped(&[
        (
            "hpewsapi_array_info",
            1.0,
            &[
                ("serial_number", "CZ1"),
                ("array_name", "primera-1"),
                ("system_version", "4.5.0"),
            ],
        ),
        ("hpewsapi_array_capacity_total_bytes", 10.0 * GIB, &[]),
        ("hpewsapi_array_capacity_used_bytes", 4.0 * GIB, &[]),
        (
            "hpewsapi_alert_open",
            1.0,
            &[("component", "disk 3"), ("severity", "Warning")],
        ),
        (
            "hpewsapi_cpg_info",
            1.0,
            &[
                ("cpg", "SSD_r6"),
                ("raid_type", "RAID6"),
                ("disk_type", "SSD"),
                ("status", "Normal"),
            ],
        ),
        (
            "hpewsapi_cpg_capacity_total_bytes",
            50.0,
            &[("cpg", "SSD_r6")],
        ),
        (
            "hpewsapi_cpg_growth_limit_bytes",
            200.0,
            &[("cpg", "SSD_r6")],
        ),
        (
            "hpewsapi_node_info",
            1.0,
            &[("node", "0"), ("is_master", "true"), ("status", "OK")],
        ),
        (
            "hpewsapi_port_write_throughput_bytes",
            8.0,
            &[("component", "0:1:1")],
        ),
        ("hpewsapi_host_active_paths", 3.6, &[("host", "esx-1")]),
    ]);
    let primera_said = said(&primera);
    for (column, value) in [
        ("osName", json!("HPE Primera OS")),
        ("systemId", json!("CZ1")),
        ("capacityUsedPercent", json!(40)),
        ("warningAlertCount", json!(1)),
    ] {
        assert_eq!(primera_said.get(column), Some(&value), "{column}");
    }
    let cpg = row(&primera, "Cpg", "SSD_r6")?;
    assert_eq!(cpg.component_type.as_deref(), Some("RAID6 · SSD"));
    assert_eq!(cpg.capacity_bytes, Some(200.0));
    assert_eq!(cpg.details.get("allocatedBytes"), Some(&json!(50)));
    assert_eq!(
        row(&primera, CONTROLLER, "0")?.status_detail.as_deref(),
        Some("Master")
    );
    assert_eq!(
        row(&primera, NETWORK_INTERFACE, "0:1:1")?
            .details
            .get("receivedBytesPerSec"),
        Some(&json!(8))
    );
    assert_eq!(row(&primera, HOST, "esx-1")?.connection_count, Some(4.0));

    let nimble = scraped(&[
        (
            "hpenimble_array_info",
            1.0,
            &[("group_id", "g1"), ("model", "Alletra 6010")],
        ),
        (
            "hpenimble_inventory_listed",
            1.0,
            &[("scrape_endpoint", "shelves")],
        ),
        (
            "hpenimble_pool_info",
            1.0,
            &[
                ("pool", "default"),
                ("all_flash", "true"),
                ("dedupe_enabled", "true"),
            ],
        ),
        (
            "hpenimble_shelf_info",
            1.0,
            &[
                ("component", "AF-1"),
                ("status", "Faulty"),
                ("array_name", "n1"),
            ],
        ),
        (
            "hpenimble_partner_info",
            1.0,
            &[
                ("partner", "dr"),
                ("status", "Reachable"),
                ("paused", "true"),
            ],
        ),
        (
            "hpenimble_disk_temperature_celsius",
            31.0,
            &[("component", "1.2")],
        ),
    ]);
    let nimble_said = said(&nimble);
    for (column, value) in [
        ("osName", json!("HPE Alletra OS")),
        ("reportedName", json!("g1")),
        ("hardwareComponentCount", json!(1)),
        ("unhealthyHardwareCount", json!(1)),
    ] {
        assert_eq!(nimble_said.get(column), Some(&value), "{column}");
    }
    let pool = row(&nimble, "NimblePool", "default")?;
    assert_eq!(pool.status.as_deref(), Some("online"));
    assert_eq!(pool.component_type.as_deref(), Some("All-Flash · Dedup"));
    let shelf = row(&nimble, HARDWARE, "AF-1")?;
    assert_eq!(shelf.status.as_deref(), Some("faulty"));
    assert_eq!(shelf.group_name.as_deref(), Some("n1"));
    assert_eq!(
        row(&nimble, "ReplicationPartner", "dr")?
            .details
            .get("paused"),
        Some(&json!("Yes"))
    );
    assert_eq!(row(&nimble, DRIVE, "1.2")?.temperature_celsius, Some(31.0));
    Ok(())
}

#[test]
fn a_system_nothing_here_reads_is_kept_as_its_collector_says_it() {
    let mut array = ArraySnapshot {
        declared_system: Some("acme.box".to_string()),
        ..ArraySnapshot::default()
    };
    observe(&mut array, at(0), &[("acme_volume_bytes", 1.0, &[])]);
    array.finish();
    assert_eq!(
        Value::from_iter(said(&array)),
        json!({"storageSystem": "acme.box"})
    );
    // One OneUptime reads is not taken at its word: its series say it.
    array.declared_system = Some("netapp.ontap".to_string());
    assert!(said(&array).is_empty());
}

#[test]
fn harvest_s_series_are_given_the_units_it_leaves_out() {
    for (metric, unit) in [
        ("netapp_volume_read_latency", Some("µs")),
        ("netapp_disk_stats_average_latency", Some("ms")),
        ("netapp_volume_size_used_percent", Some("%")),
        ("netapp_volume_size_used", Some("bytes")),
        ("netapp_aggr_space_total", Some("bytes")),
        ("netapp_aggr_total_logical_used_wo_snapshots", Some("bytes")),
        ("netapp_shelf_disk_count", Some("count")),
        ("netapp_health_disk_alerts", Some("count")),
        ("netapp_nic_rx_bytes", Some("bytes/s")),
        ("netapp_node_new_status", None),
        ("netapp_volume_labels", None),
        ("netapp_metadata_collector_instances", None),
        ("purefa_volume_read_latency", None),
    ] {
        assert_eq!(stored_unit(metric, Some("")), unit, "{metric}");
    }
    assert_eq!(
        stored_unit("netapp_volume_read_latency", Some("ms")),
        Some("ms")
    );
}
