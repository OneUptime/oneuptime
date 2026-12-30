//! The storage arrays OneUptime reads (Node's `StorageArrayPlatformRegistry`): how each is
//! named, which of its series say what it holds, which lists its exporter sends whole, and
//! which words mean a part is broken.

use super::{hpe, ontap, power_max, power_scale, power_store, pure, ArraySnapshot};
use crate::inventory::snapshot::Reading;
use crate::pipelines::trim_js;
use std::collections::BTreeSet;

/// A product line and how its exporter's series are read (`StorageArrayPlatform`).
#[derive(Debug)]
pub struct Platform {
    /// `storage.system`.
    pub system: &'static str,
    /// Its other spellings.
    aliases: &'static [&'static str],
    /// What its series' names start with.
    metric_prefix: &'static str,
    /// The series its inventory is read from (`snapshotMetricNames`), lower-cased as every
    /// metric's name is. Node compared PowerStore's with their capitals, so it never read
    /// its drives' states nor its objects' performance.
    metrics: &'static [&'static str],
    /// The kinds each of its exporter's endpoints lists whole (`scrapeEndpoints`).
    endpoints: &'static [(&'static str, &'static [&'static str])],
    /// The states of a part that is broken.
    critical: &'static [&'static str],
    /// The states of a part that needs a look.
    warning: &'static [&'static str],
    /// The kinds that are parts of the machine.
    pub hardware_kinds: &'static [&'static str],
    /// Its open alerts are a series of their own (`overview.alertMetricName`).
    pub reports_alerts: bool,
    /// Reads one reading into the array's snapshot.
    pub read: fn(&Reading<'_>, &mut ArraySnapshot),
    /// What only the request's readings together say.
    pub finish: Option<fn(&mut ArraySnapshot)>,
}

/// `STORAGE_ARRAY_HARDWARE_KINDS`.
const HARDWARE_KINDS: &[&str] = &["Hardware", "Drive", "Controller"];
/// `STORAGE_ARRAY_COMPONENT_STATUSES.critical`.
const CRITICAL: &[&str] = &["critical", "failed", "missing", "unhealthy"];
/// `STORAGE_ARRAY_COMPONENT_STATUSES.warning`.
const WARNING: &[&str] = &["degraded", "unknown", "unrecognized", "not ready"];

/// Pure Storage FlashArray.
pub static FLASH_ARRAY: Platform = Platform {
    system: "purestorage.flasharray",
    aliases: &[
        "purestorage_flasharray",
        "purestorage-flasharray",
        "pure.flasharray",
        "pure_flasharray",
        "pure-flasharray",
        "everpure.flasharray",
        "everpure_flasharray",
        "purefa",
        "flasharray",
    ],
    metric_prefix: "purefa_",
    metrics: &[
        "purefa_info",
        "purefa_alerts_open",
        "purefa_array_space_bytes",
        "purefa_array_space_utilization",
        "purefa_array_space_data_reduction_ratio",
        "purefa_hw_component_status",
        "purefa_hw_component_temperature_celsius",
        "purefa_drive_capacity_bytes",
        "purefa_hw_controller_info",
        "purefa_network_interface_speed_bandwidth_bytes",
        "purefa_network_interface_performance_bandwidth_bytes",
        "purefa_network_interface_performance_errors",
        "purefa_volume_space_bytes",
        "purefa_volume_space_data_reduction_ratio",
        "purefa_volume_performance_latency_usec",
        "purefa_volume_performance_throughput_iops",
        "purefa_volume_performance_bandwidth_bytes",
        "purefa_volume_qos_iops_limit",
        "purefa_volume_qos_bandwidth_bytes_per_sec_limit",
        "purefa_host_connectivity_info",
        "purefa_host_connections_info",
        "purefa_host_space_bytes",
        "purefa_host_space_data_reduction_ratio",
        "purefa_host_performance_latency_usec",
        "purefa_host_performance_throughput_iops",
        "purefa_host_performance_bandwidth_bytes",
        "purefa_pod_space_bytes",
        "purefa_pod_space_data_reduction_ratio",
        "purefa_pod_performance_latency_usec",
        "purefa_pod_performance_throughput_iops",
        "purefa_pod_performance_bandwidth_bytes",
        "purefa_pod_replica_links_lag_max_msec",
        "purefa_pod_replica_links_lag_average_msec",
        "purefa_pod_mediator_status",
        "purefa_directory_space_bytes",
        "purefa_directory_space_data_reduction_ratio",
        "purefa_directory_performance_latency_usec",
        "purefa_directory_performance_throughput_iops",
        "purefa_directory_performance_bandwidth_bytes",
    ],
    endpoints: &[
        ("volumes", &["Volume"]),
        ("hosts", &["Host"]),
        ("pods", &["Pod"]),
        ("directories", &["Directory"]),
    ],
    critical: CRITICAL,
    warning: WARNING,
    hardware_kinds: HARDWARE_KINDS,
    reports_alerts: true,
    read: pure::read_flash_array,
    finish: None,
};

/// Pure Storage FlashBlade.
pub static FLASH_BLADE: Platform = Platform {
    system: "purestorage.flashblade",
    aliases: &[
        "purestorage_flashblade",
        "purestorage-flashblade",
        "pure.flashblade",
        "pure_flashblade",
        "pure-flashblade",
        "everpure.flashblade",
        "everpure_flashblade",
        "purefb",
        "flashblade",
    ],
    metric_prefix: "purefb_",
    metrics: &[
        "purefb_info",
        "purefb_alerts_open",
        "purefb_array_space_bytes",
        "purefb_array_space_utilization",
        "purefb_array_space_data_reduction_ratio",
        "purefb_hardware_health",
        "purefb_file_systems_space_bytes",
        "purefb_file_systems_space_data_reduction_ratio",
        "purefb_file_systems_performance_latency_usec",
        "purefb_file_systems_performance_throughput_iops",
        "purefb_file_systems_performance_bandwidth_bytes",
        "purefb_buckets_space_bytes",
        "purefb_buckets_quota_space_bytes",
        "purefb_buckets_space_data_reduction_ratio",
        "purefb_buckets_object_count",
        "purefb_buckets_performance_latency_usec",
        "purefb_buckets_performance_throughput_iops",
        "purefb_buckets_performance_bandwidth_bytes",
    ],
    endpoints: &[
        ("filesystems", &["FileSystem"]),
        ("objectstore", &["Bucket"]),
    ],
    critical: CRITICAL,
    warning: WARNING,
    hardware_kinds: HARDWARE_KINDS,
    reports_alerts: true,
    read: pure::read_flash_blade,
    finish: None,
};

/// Dell PowerStore.
pub static POWER_STORE: Platform = Platform {
    system: "dell.powerstore",
    aliases: &[
        "dell_powerstore",
        "dell-powerstore",
        "dellemc.powerstore",
        "dellemc_powerstore",
        "dellemc-powerstore",
        "emc.powerstore",
        "powerstore",
    ],
    metric_prefix: "powerstore_",
    metrics: &[
        "powerstore_cluster",
        "powerstore_appliance",
        "powerstore_perf_avg_read_latency",
        "powerstore_perf_avg_write_latency",
        "powerstore_perf_avg_latency",
        "powerstore_perf_avg_read_iops",
        "powerstore_perf_avg_write_iops",
        "powerstore_perf_avg_total_iops",
        "powerstore_perf_avg_read_bandwidth",
        "powerstore_perf_avg_write_bandwidth",
        "powerstore_perf_avg_total_bandwidth",
        "powerstore_perf_avg_io_workload_cpu_utilization",
        "powerstore_perf_avg_io_size",
        "powerstore_cap_last_physical_total",
        "powerstore_cap_last_physical_used",
        "powerstore_cap_last_data_physical_used",
        "powerstore_cap_last_logical_provisioned",
        "powerstore_cap_last_logical_used",
        "powerstore_cap_last_efficiency_ratio",
        "powerstore_cap_last_data_reduction",
        "powerstore_cap_last_snapshot_savings",
        "powerstore_cap_last_thin_savings",
        "powerstore_hardware_node_state",
        "powerstore_hardware_drive_state",
        "powerstore_hardware_fan_state",
        "powerstore_hardware_power_supply_state",
        "powerstore_hardware_battery_state",
        "powerstore_hardware_drive_size",
        "powerstore_wear_metrics_by_drive",
        "powerstore_fc_port_is_link_up",
        "powerstore_fc_port_current_speed",
        "powerstore_eth_port_is_link_up",
        "powerstore_eth_port_current_speed",
        "powerstore_metricfcport_avg_read_latency",
        "powerstore_metricfcport_avg_write_latency",
        "powerstore_metricfcport_avg_total_iops",
        "powerstore_metricfcport_avg_total_bandwidth",
        "powerstore_metricfcport_avg_dumped_frames_ps",
        "powerstore_metricfcport_avg_loss_of_signal_count_ps",
        "powerstore_metricfcport_avg_invalid_crc_count_ps",
        "powerstore_metricfcport_avg_loss_of_sync_count_ps",
        "powerstore_metricfcport_avg_invalid_tx_word_count_ps",
        "powerstore_metricfcport_avg_prim_seq_prot_err_count_ps",
        "powerstore_metricfcport_avg_link_failure_count_ps",
        "powerstore_metricethport_avg_bytes_rx_ps",
        "powerstore_metricethport_avg_bytes_tx_ps",
        "powerstore_metricethport_avg_pkt_rx_crc_error_ps",
        "powerstore_metricethport_avg_pkt_rx_no_buffer_error_ps",
        "powerstore_metricethport_avg_pkt_tx_error_ps",
        "powerstore_volume_state",
        "powerstore_volume_size",
        "powerstore_volume_logical_used",
        "powerstore_metricvolume_avg_read_latency",
        "powerstore_metricvolume_avg_write_latency",
        "powerstore_metricvolume_avg_read_iops",
        "powerstore_metricvolume_avg_write_iops",
        "powerstore_metricvolume_avg_read_bandwidth",
        "powerstore_metricvolume_avg_write_bandwidth",
        "powerstore_metricvolume_avg_io_size",
        "powerstore_volumegroup_logical_provisioned",
        "powerstore_volumegroup_logical_used",
        "powerstore_metricvg_avg_read_latency",
        "powerstore_metricvg_avg_write_latency",
        "powerstore_metricvg_avg_read_iops",
        "powerstore_metricvg_avg_write_iops",
        "powerstore_metricvg_avg_read_bandwidth",
        "powerstore_metricvg_avg_write_bandwidth",
        "powerstore_nas_server_operational_status",
        "powerstore_metricnas_avg_read_latency",
        "powerstore_metricnas_avg_write_latency",
        "powerstore_metricnas_avg_read_iops",
        "powerstore_metricnas_avg_write_iops",
        "powerstore_metricnas_avg_read_bandwidth",
        "powerstore_metricnas_avg_write_bandwidth",
        "powerstore_filesystem_logical_provisioned",
        "powerstore_filesystem_logical_used",
        "powerstore_filesystem_thin_savings",
        "powerstore_metricfilesystem_avg_read_latency",
        "powerstore_metricfilesystem_avg_write_latency",
        "powerstore_metricfilesystem_avg_read_iops",
        "powerstore_metricfilesystem_avg_write_iops",
        "powerstore_metricfilesystem_avg_read_bandwidth",
        "powerstore_metricfilesystem_avg_write_bandwidth",
    ],
    endpoints: &[
        ("cluster", &[]),
        ("appliance", &["Appliance"]),
        ("capacity", &["Appliance"]),
        ("hardware", &["Hardware", "Drive"]),
        ("port", &["NetworkInterface"]),
        ("volume", &["Volume"]),
        ("volumegroup", &["VolumeGroup"]),
        ("nas", &["NasServer"]),
        ("file", &["FileSystem"]),
    ],
    critical: &[
        "critical",
        "failed",
        "missing",
        "unhealthy",
        "prepare_failed",
        "disconnected",
    ],
    warning: &[
        "degraded",
        "unknown",
        "unrecognized",
        "not ready",
        "uninitialized",
        "initializing",
        "trigger_update",
        "not started",
    ],
    hardware_kinds: &["Hardware", "Drive"],
    reports_alerts: false,
    read: power_store::read,
    finish: None,
};

/// NetApp ONTAP.
pub static ONTAP: Platform = Platform {
    system: "netapp.ontap",
    aliases: &[
        "netapp_ontap",
        "netapp-ontap",
        "netapp.cdot",
        "netapp.fas",
        "netapp.aff",
        "netapp.fsx",
        "aws.fsx_ontap",
        "ontap",
    ],
    metric_prefix: "netapp_",
    metrics: &[
        "netapp_metadata_component_status",
        "netapp_metadata_collector_instances",
        "netapp_cluster_new_status",
        "netapp_cluster_read_ops",
        "netapp_node_labels",
        "netapp_node_new_status",
        "netapp_node_avg_processor_busy",
        "netapp_node_failed_fan",
        "netapp_node_failed_power",
        "netapp_node_uptime",
        "netapp_aggr_labels",
        "netapp_aggr_new_status",
        "netapp_aggr_space_total",
        "netapp_aggr_space_used",
        "netapp_aggr_space_available",
        "netapp_aggr_inode_used_percent",
        "netapp_aggr_logical_used_wo_snapshots_flexclones",
        "netapp_aggr_physical_used_wo_snapshots_flexclones",
        "netapp_aggr_read_latency",
        "netapp_aggr_write_latency",
        "netapp_aggr_read_ops",
        "netapp_aggr_write_ops",
        "netapp_aggr_read_data",
        "netapp_aggr_write_data",
        "netapp_svm_labels",
        "netapp_svm_new_status",
        "netapp_svm_vol_read_latency",
        "netapp_svm_vol_write_latency",
        "netapp_svm_vol_read_ops",
        "netapp_svm_vol_write_ops",
        "netapp_svm_vol_read_data",
        "netapp_svm_vol_write_data",
        "netapp_volume_labels",
        "netapp_volume_new_status",
        "netapp_volume_size_total",
        "netapp_volume_size_used",
        "netapp_volume_size_available",
        "netapp_volume_size_used_percent",
        "netapp_volume_snapshots_size_used",
        "netapp_volume_sis_total_saved_percent",
        "netapp_volume_read_latency",
        "netapp_volume_write_latency",
        "netapp_volume_read_ops",
        "netapp_volume_write_ops",
        "netapp_volume_read_data",
        "netapp_volume_write_data",
        "netapp_lun_labels",
        "netapp_lun_new_status",
        "netapp_lun_size",
        "netapp_lun_size_used",
        "netapp_lun_avg_read_latency",
        "netapp_lun_avg_write_latency",
        "netapp_lun_read_ops",
        "netapp_lun_write_ops",
        "netapp_lun_read_data",
        "netapp_lun_write_data",
        "netapp_disk_labels",
        "netapp_disk_new_status",
        "netapp_disk_usable_size",
        "netapp_shelf_labels",
        "netapp_shelf_new_status",
        "netapp_shelf_disk_count",
        "netapp_shelf_psu_status",
        "netapp_shelf_psu_labels",
        "netapp_shelf_fan_status",
        "netapp_shelf_fan_labels",
        "netapp_shelf_fan_rpm",
        "netapp_shelf_temperature_status",
        "netapp_shelf_temperature_labels",
        "netapp_shelf_temperature_reading",
        "netapp_shelf_voltage_status",
        "netapp_shelf_voltage_labels",
        "netapp_shelf_module_status",
        "netapp_shelf_module_labels",
        "netapp_shelf_sensor_status",
        "netapp_shelf_sensor_labels",
        "netapp_environment_sensor_status",
        "netapp_environment_sensor_threshold_value",
        "netapp_net_port_status",
        "netapp_nic_rx_bytes",
        "netapp_nic_tx_bytes",
        "netapp_nic_util_percent",
        "netapp_nic_rx_total_errors",
        "netapp_nic_tx_total_errors",
        "netapp_fcp_labels",
        "netapp_fcp_read_data",
        "netapp_fcp_write_data",
        "netapp_fcp_util_percent",
        "netapp_fcp_link_failure",
        "netapp_snapmirror_labels",
        "netapp_snapmirror_lag_time",
        "netapp_snapmirror_schedule_seconds",
        "netapp_snapmirror_last_transfer_size",
        "netapp_snapmirror_last_transfer_duration",
        "netapp_health_disk_alerts",
        "netapp_health_shelf_alerts",
        "netapp_health_node_alerts",
        "netapp_health_ha_alerts",
        "netapp_health_network_ethernet_port_alerts",
        "netapp_health_network_fc_port_alerts",
        "netapp_health_support_alerts",
        "netapp_health_lif_alerts",
        "netapp_health_volume_move_alerts",
        "netapp_health_volume_ransomware_alerts",
        "netapp_health_license_alerts",
    ],
    endpoints: &[],
    critical: &[
        "critical",
        "failed",
        "missing",
        "unhealthy",
        "offline",
        "inconsistent",
        "broken",
        "error",
        "offlined_by_system",
    ],
    warning: &[
        "degraded",
        "unknown",
        "unrecognized",
        "not ready",
        "restricted",
        "unmounted",
        "relocating",
        "onlining",
        "offlining",
        "mixed",
        "stopped",
        "starting",
        "stopping",
        "unassigned",
        "link_not_connected",
    ],
    hardware_kinds: HARDWARE_KINDS,
    reports_alerts: false,
    read: ontap::read,
    finish: Some(ontap::finish),
};

/// Dell PowerMax.
pub static POWER_MAX: Platform = Platform {
    system: "dell.powermax",
    aliases: &[
        "dell_powermax",
        "dell-powermax",
        "dellemc.powermax",
        "emc.powermax",
        "powermax",
        "dell.vmax",
        "vmax",
    ],
    metric_prefix: "powermax_",
    metrics: &[
        "powermax_array_info",
        "powermax_inventory_listed",
        "powermax_array_capacity_usable_bytes",
        "powermax_array_capacity_used_bytes",
        "powermax_array_capacity_used_percent",
        "powermax_array_data_reduction_ratio",
        "powermax_alert_open",
        "powermax_storage_group_info",
        "powermax_storage_group_capacity_bytes",
        "powermax_storage_group_used_bytes",
        "powermax_storage_group_data_reduction_ratio",
        "powermax_storage_group_read_response_time_usec",
        "powermax_storage_group_write_response_time_usec",
        "powermax_storage_group_read_iops",
        "powermax_storage_group_write_iops",
        "powermax_storage_group_read_throughput_bytes",
        "powermax_storage_group_write_throughput_bytes",
        "powermax_volume_info",
        "powermax_volume_capacity_bytes",
        "powermax_volume_used_bytes",
        "powermax_volume_read_response_time_usec",
        "powermax_volume_write_response_time_usec",
        "powermax_srp_info",
        "powermax_srp_capacity_usable_bytes",
        "powermax_srp_capacity_used_bytes",
        "powermax_srp_data_reduction_ratio",
        "powermax_director_info",
        "powermax_port_info",
        "powermax_port_speed_bytes",
        "powermax_port_read_throughput_bytes",
        "powermax_port_write_throughput_bytes",
        "powermax_srdf_group_info",
        "powermax_srdf_group_lag_seconds",
        "powermax_srdf_group_capacity_bytes",
    ],
    endpoints: &[
        ("storage_groups", &["StorageGroup"]),
        ("volumes", &["Volume"]),
        ("srps", &["StorageResourcePool"]),
        ("directors", &["Director"]),
        ("ports", &["NetworkInterface"]),
        ("srdf_groups", &["SrdfGroup"]),
    ],
    critical: &[
        "critical",
        "failed",
        "missing",
        "unhealthy",
        "offline",
        "dead",
        "suspended",
        "partitioned",
        "failed over",
        "failedover",
        "split",
        "invalid",
    ],
    warning: &[
        "degraded",
        "unknown",
        "unrecognized",
        "not ready",
        "pending",
        "pendon",
        "pendoff",
        "transidle",
        "trans idle",
    ],
    hardware_kinds: &["Director"],
    reports_alerts: true,
    read: power_max::read,
    finish: None,
};

/// Dell PowerScale.
pub static POWER_SCALE: Platform = Platform {
    system: "dell.powerscale",
    aliases: &[
        "dell_powerscale",
        "dell-powerscale",
        "dellemc.powerscale",
        "powerscale",
        "dell.isilon",
        "dell_isilon",
        "dell-isilon",
        "emc.isilon",
        "emc_isilon",
        "dellemc.isilon",
        "isilon",
        "onefs",
    ],
    metric_prefix: "powerscale_",
    metrics: &[
        "powerscale_cluster_health",
        "powerscale_ifs_total_bytes",
        "powerscale_ifs_available_bytes",
        "powerscale_ifs_used_percent",
        "powerscale_quota_usage_bytes",
        "powerscale_quota_physical_bytes",
        "powerscale_quota_inodes",
        "powerscale_quota_used_percent",
        "powerscale_node_health",
        "powerscale_node_type",
        "powerscale_node_read_only",
        "powerscale_node_ifs_read_bytes_per_second",
        "powerscale_node_ifs_write_bytes_per_second",
        "powerscale_node_cpu_busy_percent",
        "powerscale_chassis_service_light",
        "powerscale_protocol_operations_per_second",
        "powerscale_protocol_latency_microseconds",
        "powerscale_drive_size_bytes",
        "powerscale_drive_operations_per_second",
        "powerscale_fan_speed_rpm",
        "powerscale_temperature_celsius",
        "powerscale_power_sensor_reading",
        "powerscale_interface_status",
    ],
    endpoints: &[("cluster", &["Node"]), ("quotas", &["Quota"])],
    critical: &["offline", "dead", "stalled", "full"],
    warning: &[
        "attention",
        "over_soft_limit",
        "over_advisory_limit",
        "smartfail",
        "replace",
        "sed_error",
        "wrong_type",
        "insecure",
        "unencrypted",
        "unknown",
    ],
    hardware_kinds: &["Node", "Drive"],
    reports_alerts: false,
    read: power_scale::read,
    finish: None,
};

/// HPE 3PAR, Primera and Alletra 9000.
pub static HPE_WSAPI: Platform = Platform {
    system: "hpe.3par",
    aliases: &[
        "hpe_3par",
        "hpe-3par",
        "hp.3par",
        "3par",
        "hpe.primera",
        "hpe_primera",
        "hpe-primera",
        "primera",
        "hpe.alletra9000",
        "hpe.alletra",
        "hpe_alletra",
        "hpe-alletra",
        "alletra9000",
        "hpe.wsapi",
    ],
    metric_prefix: "hpewsapi_",
    metrics: &[
        "hpewsapi_array_info",
        "hpewsapi_inventory_listed",
        "hpewsapi_array_capacity_total_bytes",
        "hpewsapi_array_capacity_used_bytes",
        "hpewsapi_array_capacity_free_bytes",
        "hpewsapi_array_capacity_used_percent",
        "hpewsapi_array_data_reduction_ratio",
        "hpewsapi_alert_open",
        "hpewsapi_cpg_info",
        "hpewsapi_cpg_capacity_total_bytes",
        "hpewsapi_cpg_capacity_used_bytes",
        "hpewsapi_cpg_growth_limit_bytes",
        "hpewsapi_cpg_volumes",
        "hpewsapi_volume_info",
        "hpewsapi_volume_capacity_bytes",
        "hpewsapi_volume_used_bytes",
        "hpewsapi_volume_data_reduction_ratio",
        "hpewsapi_volume_read_latency_usec",
        "hpewsapi_volume_write_latency_usec",
        "hpewsapi_volume_read_iops",
        "hpewsapi_volume_write_iops",
        "hpewsapi_volume_read_throughput_bytes",
        "hpewsapi_volume_write_throughput_bytes",
        "hpewsapi_host_info",
        "hpewsapi_host_active_paths",
        "hpewsapi_host_vluns",
        "hpewsapi_node_info",
        "hpewsapi_node_cpu_busy_percent",
        "hpewsapi_disk_info",
        "hpewsapi_disk_capacity_bytes",
        "hpewsapi_disk_temperature_celsius",
        "hpewsapi_port_info",
        "hpewsapi_port_speed_bytes",
        "hpewsapi_port_read_throughput_bytes",
        "hpewsapi_port_write_throughput_bytes",
        "hpewsapi_rcg_info",
        "hpewsapi_rcg_volumes",
    ],
    endpoints: &[
        ("cpgs", &["Cpg"]),
        ("volumes", &["Volume"]),
        ("hosts", &["Host"]),
        ("nodes", &["Controller"]),
        ("disks", &["Drive"]),
        ("ports", &["NetworkInterface"]),
        ("remote_copy_groups", &["RemoteCopyGroup"]),
    ],
    critical: &[
        "critical",
        "failed",
        "missing",
        "unhealthy",
        "offline",
        "loss_sync",
        "error_state",
        "fwdead",
        "coredump",
        "failsafe",
        "stale",
        "failed_over",
        "active_failed",
    ],
    warning: &[
        "degraded",
        "unknown",
        "unrecognized",
        "not ready",
        "stopped",
        "config_wait",
        "alpa_wait",
        "login_wait",
        "nonparticipate",
        "idle_for_reset",
        "pending_reset",
        "logging",
        "not_synced",
        "failover_pending",
        "failback_pending",
        "active_down",
        "no paths",
    ],
    hardware_kinds: &["Controller", "Drive"],
    reports_alerts: true,
    read: hpe::read_wsapi,
    finish: None,
};

/// HPE Nimble, Alletra 5000 and 6000.
pub static HPE_NIMBLE: Platform = Platform {
    system: "hpe.nimble",
    aliases: &[
        "hpe_nimble",
        "hpe-nimble",
        "nimble",
        "nimbleos",
        "hpe.nimbleos",
        "hpe.alletra6000",
        "hpe_alletra6000",
        "hpe-alletra6000",
        "alletra6000",
        "hpe.alletra5000",
        "hpe_alletra5000",
        "hpe-alletra5000",
        "alletra5000",
    ],
    metric_prefix: "hpenimble_",
    metrics: &[
        "hpenimble_array_info",
        "hpenimble_inventory_listed",
        "hpenimble_array_capacity_total_bytes",
        "hpenimble_array_capacity_used_bytes",
        "hpenimble_array_capacity_free_bytes",
        "hpenimble_array_capacity_used_percent",
        "hpenimble_array_data_reduction_ratio",
        "hpenimble_alarm_open",
        "hpenimble_pool_info",
        "hpenimble_pool_capacity_total_bytes",
        "hpenimble_pool_capacity_used_bytes",
        "hpenimble_pool_volumes",
        "hpenimble_volume_info",
        "hpenimble_volume_capacity_bytes",
        "hpenimble_volume_used_bytes",
        "hpenimble_volume_data_reduction_ratio",
        "hpenimble_volume_read_latency_usec",
        "hpenimble_volume_write_latency_usec",
        "hpenimble_volume_read_iops",
        "hpenimble_volume_write_iops",
        "hpenimble_volume_read_throughput_bytes",
        "hpenimble_volume_write_throughput_bytes",
        "hpenimble_host_info",
        "hpenimble_host_initiators",
        "hpenimble_host_volumes",
        "hpenimble_controller_info",
        "hpenimble_controller_temperature_celsius",
        "hpenimble_disk_info",
        "hpenimble_disk_capacity_bytes",
        "hpenimble_disk_temperature_celsius",
        "hpenimble_shelf_info",
        "hpenimble_shelf_temperature_celsius",
        "hpenimble_port_info",
        "hpenimble_port_speed_bytes",
        "hpenimble_partner_info",
    ],
    endpoints: &[
        ("pools", &["NimblePool"]),
        ("volumes", &["Volume"]),
        ("hosts", &["Host"]),
        ("controllers", &["Controller"]),
        ("disks", &["Drive"]),
        ("shelves", &["Hardware"]),
        ("ports", &["NetworkInterface"]),
        ("replication_partners", &["ReplicationPartner"]),
    ],
    critical: &[
        "critical",
        "failed",
        "missing",
        "unhealthy",
        "offline",
        "unreachable",
        "faulty",
        "t_fail",
        "removed",
        "absent",
        "non-operational",
        "error",
    ],
    warning: &[
        "degraded",
        "unknown",
        "unrecognized",
        "not ready",
        "resynchronizing",
        "rebuilding",
        "sync_error",
        "solo",
        "foreign",
    ],
    hardware_kinds: &["Controller", "Drive", "Hardware"],
    reports_alerts: true,
    read: hpe::read_nimble,
    finish: None,
};

/// Every one of them, in the registry's order.
static PLATFORMS: [&Platform; 8] = [
    &FLASH_ARRAY,
    &FLASH_BLADE,
    &POWER_STORE,
    &ONTAP,
    &POWER_MAX,
    &POWER_SCALE,
    &HPE_WSAPI,
    &HPE_NIMBLE,
];

impl Platform {
    /// `StorageArrayPlatformRegistry.getPlatform`.
    pub fn of(system: &str) -> Option<&'static Self> {
        PLATFORMS
            .into_iter()
            .find(|platform| platform.system == system)
    }

    /// `StorageArrayExtractors.resolve`: what reads a series - the array's own platform,
    /// where it says one whose series this is, else the one its name starts like. None for
    /// a series no platform's inventory is read from.
    pub fn reading(metric: &str, declared: Option<&str>) -> Option<&'static Self> {
        declared
            .and_then(Self::of)
            .into_iter()
            .chain(
                PLATFORMS
                    .into_iter()
                    .filter(|platform| metric.starts_with(platform.metric_prefix)),
            )
            .find(|platform| platform.metrics.contains(&metric))
    }

    /// The kinds an endpoint's scrape lists whole (`markScrapedEndpoint`), all of them for
    /// one that scrapes the whole array.
    pub fn kinds_listed_by(&self, endpoint: &str) -> impl Iterator<Item = &'static str> + use<'_> {
        let endpoint = trim_js(endpoint).to_lowercase();
        self.endpoints
            .iter()
            .filter(move |(name, _)| is_whole_array(&endpoint) || *name == endpoint)
            .flat_map(|(_, kinds)| kinds.iter().copied())
    }

    /// `isCriticalComponentStatus`.
    pub fn is_critical(&self, status: &str) -> bool {
        self.critical
            .contains(&trim_js(status).to_lowercase().as_str())
    }

    /// `isUnhealthyComponentStatus`.
    pub fn is_unhealthy(&self, status: &str) -> bool {
        self.is_critical(status)
            || self
                .warning
                .contains(&trim_js(status).to_lowercase().as_str())
    }
}

/// The states, in lower case, by which a platform says that a part needs somebody
/// (`getUnhealthyHardwareStatuses`).
pub fn unhealthy_statuses() -> Vec<&'static str> {
    let states = |platform: &'static Platform| platform.critical.iter().chain(platform.warning);
    let states: BTreeSet<_> = PLATFORMS.into_iter().flat_map(states).copied().collect();
    states.into_iter().collect()
}

/// The kinds that are parts of the machine on any platform (`getHardwareKinds`).
pub fn hardware_kinds() -> Vec<&'static str> {
    let kinds = |platform: &'static Platform| platform.hardware_kinds;
    let kinds: BTreeSet<_> = PLATFORMS.into_iter().flat_map(kinds).copied().collect();
    kinds.into_iter().collect()
}

/// An endpoint that scrapes all an array says.
fn is_whole_array(endpoint: &str) -> bool {
    endpoint == "all" || endpoint == "metrics"
}

/// Whether an endpoint's scrape tells of the array itself, its alerts among it.
pub fn tells_of_the_array(endpoint: &str) -> bool {
    let endpoint = trim_js(endpoint).to_lowercase();
    is_whole_array(&endpoint) || endpoint == "array"
}

/// `StorageSystemUtil.normalize`: a `storage.system` by its one spelling; one OneUptime
/// does not know, as it is when it is well-formed, else none.
pub fn normalize_system(system: &str) -> Option<String> {
    let system = trim_js(system).to_lowercase();
    if let Some(known) = PLATFORMS
        .into_iter()
        .find(|platform| platform.system == system || platform.aliases.contains(&system.as_str()))
    {
        return Some(known.system.to_string());
    }
    let is_well_formed = system.len() <= 64
        && system.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || b"._-".contains(&byte)
        })
        && system
            .bytes()
            .next()
            .is_some_and(|first| first.is_ascii_alphanumeric());
    is_well_formed.then_some(system)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_system_goes_by_one_spelling() {
        assert_eq!(
            normalize_system(" PureFA ").as_deref(),
            Some("purestorage.flasharray")
        );
        assert_eq!(normalize_system("ontap").as_deref(), Some("netapp.ontap"));
        assert_eq!(
            normalize_system("acme.box_9").as_deref(),
            Some("acme.box_9")
        );
        for malformed in ["", "  ", "-box", "acme box"] {
            assert_eq!(normalize_system(malformed), None, "{malformed}");
        }
    }

    #[test]
    fn a_series_is_read_by_the_platform_it_is_of() {
        let read_by = |metric: &str, declared: Option<&str>| {
            Platform::reading(metric, declared).map(|platform| platform.system)
        };
        assert_eq!(read_by("purefa_info", None), Some("purestorage.flasharray"));
        assert_eq!(
            read_by("purefa_info", Some("dell.powerstore")),
            Some("purestorage.flasharray")
        );
        // The exporter writes `powerstore_hardware_Drive_state`; every name is stored in
        // lower case.
        assert_eq!(
            read_by("powerstore_hardware_drive_state", Some("dell.powerstore")),
            Some("dell.powerstore")
        );
        assert_eq!(read_by("purefa_something_new", None), None);
        assert_eq!(read_by("system.cpu.utilization", None), None);
    }

    #[test]
    fn each_platform_reads_only_series_of_its_own_prefix() {
        for platform in PLATFORMS {
            for metric in platform.metrics {
                assert!(metric.starts_with(platform.metric_prefix), "{metric}");
                assert_eq!(*metric, metric.to_lowercase());
            }
        }
    }
}
