//! The monitor types that watch a host, a cluster or a vCenter by its telemetry
//! (`InfrastructureResourceBinding.RESOURCE_KEYS`).
//!
//! A step names what it watches by the name its telemetry is matched on, and holds the id of it
//! beside the name, since somebody may rename it. A step without a name watches all of the kind.

/// Where a step holds the id of what it watches.
pub const RESOURCE_ID: &str = "resourceId";

/// A monitor type that watches a resource of one kind.
#[derive(Debug, PartialEq, Eq)]
pub struct InfrastructureType {
    pub monitor_type: &'static str,
    /// Where a step keeps the settings of this type, and where in them it names its resource.
    pub settings: &'static str,
    pub name_field: &'static str,
    /// The table of the resources, and the column with the name their telemetry is matched on.
    pub table: &'static str,
    pub name_column: &'static str,
}

const fn watches(
    monitor_type: &'static str,
    (settings, name_field): (&'static str, &'static str),
    (table, name_column): (&'static str, &'static str),
) -> InfrastructureType {
    InfrastructureType {
        monitor_type,
        settings,
        name_field,
        table,
        name_column,
    }
}

/// The column of a host's name, which ingest stores trimmed and in lower case.
const HOST_NAME: &str = "hostIdentifier";
const NAME: &str = "name";

pub static INFRASTRUCTURE_TYPES: [InfrastructureType; 12] = [
    watches(
        "Host",
        ("hostMonitor", "hostIdentifier"),
        ("Host", HOST_NAME),
    ),
    watches(
        "Docker",
        ("dockerMonitor", "hostIdentifier"),
        ("DockerHost", HOST_NAME),
    ),
    watches(
        "Podman",
        ("podmanMonitor", "hostIdentifier"),
        ("PodmanHost", HOST_NAME),
    ),
    watches(
        "Kubernetes",
        ("kubernetesMonitor", "clusterIdentifier"),
        ("KubernetesCluster", "clusterIdentifier"),
    ),
    watches(
        "Docker Swarm",
        ("dockerSwarmMonitor", "clusterIdentifier"),
        ("DockerSwarmCluster", NAME),
    ),
    watches(
        "Proxmox",
        ("proxmoxMonitor", "clusterIdentifier"),
        ("ProxmoxCluster", NAME),
    ),
    watches(
        "OpenStack",
        ("openstackMonitor", "cloudIdentifier"),
        ("OpenStackCloud", NAME),
    ),
    watches(
        "VMware",
        ("vmwareMonitor", "vcenterIdentifier"),
        ("VMwareVCenter", NAME),
    ),
    // By the pool's own id: a pool may have no name, and two may have the same.
    watches(
        "XCP-ng",
        ("xcpNgMonitor", "poolIdentifier"),
        ("XcpNgPool", "poolIdentifier"),
    ),
    watches(
        "Ceph",
        ("cephMonitor", "clusterIdentifier"),
        ("CephCluster", NAME),
    ),
    watches(
        "Storage Array",
        ("storageArrayMonitor", "arrayIdentifier"),
        ("StorageArray", NAME),
    ),
    watches(
        "IoT Device",
        ("iotMonitor", "fleetIdentifier"),
        ("IoTFleet", NAME),
    ),
];

impl InfrastructureType {
    /// The type of this name, when it is one that watches infrastructure.
    pub fn of(monitor_type: &str) -> Option<&'static Self> {
        INFRASTRUCTURE_TYPES
            .iter()
            .find(|known| known.monitor_type == monitor_type)
    }

    /// Whether two names are the same to the telemetry of this kind.
    pub fn is_matched_alike(&self, name: &str, other: &str) -> bool {
        let (name, other) = (name.trim(), other.trim());
        name == other
            || (self.name_column == HOST_NAME && name.to_lowercase() == other.to_lowercase())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitor_types::METRIC_BACKED_MONITOR_TYPES;

    #[test]
    fn every_type_that_reads_metrics_of_a_resource_is_known() {
        for monitor_type in METRIC_BACKED_MONITOR_TYPES {
            let known = InfrastructureType::of(monitor_type);
            // A Metrics monitor reads whatever its queries name.
            assert_eq!(known.is_some(), monitor_type != "Metrics", "{monitor_type}");
        }
        assert_eq!(InfrastructureType::of("Website"), None);
    }

    #[test]
    fn only_a_hosts_name_is_the_same_in_other_capitals() {
        let matched_alike = |monitor_type, name, other| {
            InfrastructureType::of(monitor_type)
                .is_some_and(|kind| kind.is_matched_alike(name, other))
        };
        assert!(matched_alike("Podman", " Web-01", "web-01"));
        assert!(matched_alike("Ceph", "archive ", "archive"));
        assert!(!matched_alike("Ceph", "Archive", "archive"));
    }
}
