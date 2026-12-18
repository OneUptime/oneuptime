//! The monitor types whose check reads metrics, which a record's words read the metric of
//! (`MonitorTypeHelper.getMetricBackedMonitorTypes`).

/// All 13 metric-backed monitor types (`MonitorTypeHelper.getMetricBackedMonitorTypes`).
pub const METRIC_BACKED_MONITOR_TYPES: [&str; 13] = [
    "Metrics",
    "Kubernetes",
    "Docker",
    "Host",
    "Podman",
    "Docker Swarm",
    "Proxmox",
    "OpenStack",
    "VMware",
    "XCP-ng",
    "Ceph",
    "Storage Array",
    "IoT Device",
];

/// Returns `true` if `mt` is a metric-backed monitor type.
pub fn is_metric_backed_monitor_type(mt: &str) -> bool {
    METRIC_BACKED_MONITOR_TYPES.contains(&mt)
}
