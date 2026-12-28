//! The kinds of resource an incident or alert a monitor opens can be about, and how each is
//! named (`SeriesResourceLabels`' key lists, `SeriesResourceLinker.resourceKinds`), and the
//! resources one record is about (`SeriesResolvedResourceIds`).

use crate::affected_resources::LinkedAffectedResourceType;

/// A kind of resource a monitor's incident or alert can be about besides the monitor, in the
/// order a resolution lists them (`SeriesResolvedResourceIds`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ResourceKind {
    /// `Host`.
    Host,
    /// `DockerHost`.
    DockerHost,
    /// `PodmanHost`.
    PodmanHost,
    /// `KubernetesCluster`.
    KubernetesCluster,
    /// `Service`.
    Service,
    /// `ProxmoxCluster`.
    ProxmoxCluster,
    /// `OpenStackCloud`.
    OpenStackCloud,
    /// `VMwareVCenter`.
    VMwareVCenter,
    /// `XcpNgPool`.
    XcpNgPool,
    /// `CephCluster`.
    CephCluster,
    /// `DockerSwarmCluster`.
    DockerSwarmCluster,
    /// `IoTFleet`.
    IoTFleet,
    /// `DatabaseServer`.
    DatabaseServer,
    /// `StorageArray`.
    StorageArray,
    /// `CloudResource`.
    CloudResource,
    /// `NetworkDevice`.
    NetworkDevice,
}

/// How many kinds there are.
pub const KIND_COUNT: usize = 16;

impl ResourceKind {
    /// Every kind, in the order a resolution lists them.
    pub const ALL: [Self; KIND_COUNT] = [
        Self::Host,
        Self::DockerHost,
        Self::PodmanHost,
        Self::KubernetesCluster,
        Self::Service,
        Self::ProxmoxCluster,
        Self::OpenStackCloud,
        Self::VMwareVCenter,
        Self::XcpNgPool,
        Self::CephCluster,
        Self::DockerSwarmCluster,
        Self::IoTFleet,
        Self::DatabaseServer,
        Self::StorageArray,
        Self::CloudResource,
        Self::NetworkDevice,
    ];

    /// Its place in [`Self::ALL`].
    pub(crate) const fn index(self) -> usize {
        self as usize
    }

    /// Its table.
    pub const fn table(self) -> &'static str {
        match self {
            Self::Host => "Host",
            Self::DockerHost => "DockerHost",
            Self::PodmanHost => "PodmanHost",
            Self::KubernetesCluster => "KubernetesCluster",
            Self::Service => "Service",
            Self::ProxmoxCluster => "ProxmoxCluster",
            Self::OpenStackCloud => "OpenStackCloud",
            Self::VMwareVCenter => "VMwareVCenter",
            Self::XcpNgPool => "XcpNgPool",
            Self::CephCluster => "CephCluster",
            Self::DockerSwarmCluster => "DockerSwarmCluster",
            Self::IoTFleet => "IoTFleet",
            Self::DatabaseServer => "DatabaseServer",
            Self::StorageArray => "StorageArray",
            Self::CloudResource => "CloudResource",
            Self::NetworkDevice => "NetworkDevice",
        }
    }

    /// The relation an incident or an alert is linked to it by (`SeriesLinkableModel`).
    pub const fn relation(self) -> &'static str {
        match self {
            Self::Host => "hosts",
            Self::DockerHost => "dockerHosts",
            Self::PodmanHost => "podmanHosts",
            Self::KubernetesCluster => "kubernetesClusters",
            Self::Service => "services",
            Self::ProxmoxCluster => "proxmoxClusters",
            Self::OpenStackCloud => "openStackClouds",
            Self::VMwareVCenter => "vmwareVCenters",
            Self::XcpNgPool => "xcpNgPools",
            Self::CephCluster => "cephClusters",
            Self::DockerSwarmCluster => "dockerSwarmClusters",
            Self::IoTFleet => "iotFleets",
            Self::DatabaseServer => "databaseServers",
            Self::StorageArray => "storageArrays",
            Self::CloudResource => "cloudResources",
            Self::NetworkDevice => "networkDevices",
        }
    }

    /// The column a name of it is matched on (`nameColumn`): none for a kind named by its id
    /// alone - a database (by its id or an endpoint it owns), a cloud resource and a network
    /// device. An XCP-ng pool's "name" is its XAPI UUID, never its name.
    pub const fn name_column(self) -> Option<&'static str> {
        match self {
            Self::Host | Self::DockerHost | Self::PodmanHost => Some("hostIdentifier"),
            Self::KubernetesCluster => Some("clusterIdentifier"),
            Self::XcpNgPool => Some("poolIdentifier"),
            Self::Service
            | Self::ProxmoxCluster
            | Self::OpenStackCloud
            | Self::VMwareVCenter
            | Self::CephCluster
            | Self::DockerSwarmCluster
            | Self::IoTFleet
            | Self::StorageArray => Some("name"),
            Self::DatabaseServer | Self::CloudResource | Self::NetworkDevice => None,
        }
    }

    /// The attribute keys that name one by its id, in the order they are read
    /// (`HostIdLabelKeys`, ...): the `oneuptime.*.id` stamps ingest adds. None for the kinds
    /// ingest stamps no id on, by construction.
    pub const fn id_keys(self) -> &'static [&'static str] {
        match self {
            Self::Host => &["resource.oneuptime.host.id", "oneuptime.host.id"],
            Self::DockerHost => &[
                "resource.oneuptime.docker.host.id",
                "oneuptime.docker.host.id",
            ],
            Self::PodmanHost => &[
                "resource.oneuptime.podman.host.id",
                "oneuptime.podman.host.id",
            ],
            Self::KubernetesCluster => &[
                "resource.oneuptime.kubernetes.cluster.id",
                "oneuptime.kubernetes.cluster.id",
            ],
            Self::Service => &["resource.oneuptime.service.id", "oneuptime.service.id"],
            // Id-only, and only UUID-shaped values (`DatabaseServerIdLabelKeys`).
            Self::DatabaseServer => &[
                "resource.oneuptime.database.server.id",
                "oneuptime.database.server.id",
            ],
            _ => &[],
        }
    }

    /// The attribute keys that name one by its name, in the order they are read
    /// (`HostNameLabelKeys`, ...). A Docker or Podman host is named by its own stamps only:
    /// `host.name` is a Host's.
    pub const fn name_keys(self) -> &'static [&'static str] {
        match self {
            Self::Host => &[
                "resource.oneuptime.host.name",
                "oneuptime.host.name",
                "resource.host.name",
                "host.name",
            ],
            Self::DockerHost => &[
                "resource.oneuptime.docker.host.name",
                "oneuptime.docker.host.name",
            ],
            Self::PodmanHost => &[
                "resource.oneuptime.podman.host.name",
                "oneuptime.podman.host.name",
            ],
            Self::KubernetesCluster => &[
                "resource.oneuptime.kubernetes.cluster.name",
                "oneuptime.kubernetes.cluster.name",
                "resource.k8s.cluster.name",
                "k8s.cluster.name",
            ],
            Self::Service => &[
                "resource.oneuptime.service.name",
                "oneuptime.service.name",
                "resource.service.name",
                "service.name",
            ],
            Self::ProxmoxCluster => &["resource.proxmox.cluster.name", "proxmox.cluster.name"],
            Self::OpenStackCloud => &["resource.openstack.cloud.name", "openstack.cloud.name"],
            Self::VMwareVCenter => &["resource.vmware.vcenter.name", "vmware.vcenter.name"],
            Self::XcpNgPool => &["resource.xcp_ng.pool.id", "xcp_ng.pool.id"],
            Self::CephCluster => &["resource.ceph.cluster.name", "ceph.cluster.name"],
            Self::DockerSwarmCluster => &[
                "resource.docker.swarm.cluster.name",
                "docker.swarm.cluster.name",
            ],
            Self::IoTFleet => &["resource.iot.fleet.name", "iot.fleet.name"],
            Self::StorageArray => &["resource.storage.array.name", "storage.array.name"],
            Self::DatabaseServer | Self::CloudResource | Self::NetworkDevice => &[],
        }
    }

    /// The kind a resource linked to a monitor by hand is (`LINKED_RESOURCE_KEYS`): none for a
    /// monitor, a network site or an SLO, which no record is linked to this way.
    pub const fn of_linked(kind: LinkedAffectedResourceType) -> Option<Self> {
        Some(match kind {
            LinkedAffectedResourceType::Host => Self::Host,
            LinkedAffectedResourceType::NetworkDevice => Self::NetworkDevice,
            LinkedAffectedResourceType::KubernetesCluster => Self::KubernetesCluster,
            LinkedAffectedResourceType::DockerHost => Self::DockerHost,
            LinkedAffectedResourceType::PodmanHost => Self::PodmanHost,
            LinkedAffectedResourceType::ProxmoxCluster => Self::ProxmoxCluster,
            LinkedAffectedResourceType::OpenStackCloud => Self::OpenStackCloud,
            LinkedAffectedResourceType::VMwareVCenter => Self::VMwareVCenter,
            LinkedAffectedResourceType::XcpNgPool => Self::XcpNgPool,
            LinkedAffectedResourceType::CephCluster => Self::CephCluster,
            LinkedAffectedResourceType::StorageArray => Self::StorageArray,
            LinkedAffectedResourceType::DockerSwarmCluster => Self::DockerSwarmCluster,
            LinkedAffectedResourceType::IoTFleet => Self::IoTFleet,
            LinkedAffectedResourceType::DatabaseServer => Self::DatabaseServer,
            LinkedAffectedResourceType::CloudResource => Self::CloudResource,
            LinkedAffectedResourceType::Service => Self::Service,
            LinkedAffectedResourceType::Monitor
            | LinkedAffectedResourceType::NetworkSite
            | LinkedAffectedResourceType::ServiceLevelObjective => return None,
        })
    }
}

/// The resources one record is about besides its monitor, of each kind, each once
/// (`SeriesResolvedResourceIds`): by id, as Postgres writes a uuid.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedResources {
    by_kind: [Vec<String>; KIND_COUNT],
}

impl ResolvedResources {
    /// Its resources of one kind, in the order they were added.
    pub fn ids(&self, kind: ResourceKind) -> &[String] {
        &self.by_kind[kind.index()]
    }

    /// Adds the ids of a kind it does not hold yet, after those it holds (`mergeById`).
    pub fn merge(&mut self, kind: ResourceKind, ids: &[String]) {
        let held = &mut self.by_kind[kind.index()];
        for id in ids {
            if !held.contains(id) {
                held.push(id.clone());
            }
        }
    }

    /// Adds what `other` holds, kind by kind (`attachResolvedResources`): merged, never
    /// overwritten, so what is linked first stays.
    pub fn merge_all(&mut self, other: &Self) {
        for kind in ResourceKind::ALL {
            self.merge(kind, other.ids(kind));
        }
    }

    /// It is about nothing besides its monitor.
    pub fn is_empty(&self) -> bool {
        self.by_kind.iter().all(Vec::is_empty)
    }

    /// The kinds it holds a resource of, with their ids, in [`ResourceKind::ALL`]'s order.
    pub fn non_empty(&self) -> impl Iterator<Item = (ResourceKind, &[String])> {
        ResourceKind::ALL
            .into_iter()
            .map(|kind| (kind, self.ids(kind)))
            .filter(|(_, ids)| !ids.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::affected_resources::LINKED_AFFECTED_RESOURCE_RELATIONS;
    use ou_db_pg::{find_column, find_relation, find_table};

    #[test]
    fn every_kind_is_a_table_an_incident_and_an_alert_are_linked_to_by_its_relation() {
        for (at, kind) in ResourceKind::ALL.into_iter().enumerate() {
            assert_eq!(kind.index(), at, "{kind:?}");
            let table = find_table(kind.table());
            assert!(table.is_some(), "{kind:?} has a table");
            let Some(table) = table else { continue };
            for column in ["projectId", "deletedAt", "createdAt"] {
                assert!(find_column(table, column).is_some(), "{kind:?}.{column}");
            }
            if let Some(column) = kind.name_column() {
                assert!(find_column(table, column).is_some(), "{kind:?}.{column}");
            }
            for record in ["Incident", "Alert"] {
                let record_table = find_table(record);
                assert!(record_table.is_some(), "{record}");
                let Some(record_table) = record_table else {
                    continue;
                };
                let relation = find_relation(record_table, kind.relation());
                assert!(
                    relation.is_some_and(|relation| relation.target_table == kind.table()),
                    "{record}.{} links {kind:?}",
                    kind.relation()
                );
            }
        }
    }

    #[test]
    fn every_kind_a_monitor_is_linked_to_by_hand_is_a_kind_its_records_are_linked_to() {
        for linked in LINKED_AFFECTED_RESOURCE_RELATIONS {
            match ResourceKind::of_linked(linked.resource_type) {
                Some(kind) => assert_eq!(kind.relation(), linked.column, "{linked:?}"),
                None => assert!(
                    matches!(
                        linked.resource_type,
                        LinkedAffectedResourceType::Monitor
                            | LinkedAffectedResourceType::NetworkSite
                            | LinkedAffectedResourceType::ServiceLevelObjective
                    ),
                    "{linked:?}"
                ),
            }
        }
    }

    #[test]
    fn a_kind_with_no_name_column_is_named_by_no_attribute_and_one_with_ids_is_stamped() {
        for kind in ResourceKind::ALL {
            if kind.name_column().is_none() {
                assert!(kind.name_keys().is_empty(), "{kind:?}");
            }
        }
        let stamped: Vec<ResourceKind> = ResourceKind::ALL
            .into_iter()
            .filter(|kind| !kind.id_keys().is_empty())
            .collect();
        assert_eq!(
            stamped,
            [
                ResourceKind::Host,
                ResourceKind::DockerHost,
                ResourceKind::PodmanHost,
                ResourceKind::KubernetesCluster,
                ResourceKind::Service,
                ResourceKind::DatabaseServer,
            ]
        );
    }

    #[test]
    fn what_a_record_is_about_holds_each_resource_once_in_the_order_attached() {
        let mut about = ResolvedResources::default();
        about.merge(ResourceKind::Host, &["h1".to_string(), "h2".to_string()]);
        about.merge(ResourceKind::Host, &["h2".to_string(), "h3".to_string()]);
        let mut other = ResolvedResources::default();
        other.merge(ResourceKind::Host, &["h3".to_string(), "h4".to_string()]);
        other.merge(ResourceKind::CephCluster, &["c1".to_string()]);
        about.merge_all(&other);
        assert_eq!(about.ids(ResourceKind::Host), ["h1", "h2", "h3", "h4"]);
        assert_eq!(about.ids(ResourceKind::CephCluster), ["c1"]);
        assert!(about.ids(ResourceKind::Service).is_empty());
        let held: Vec<ResourceKind> = about.non_empty().map(|(kind, _)| kind).collect();
        assert_eq!(held, [ResourceKind::Host, ResourceKind::CephCluster]);
        assert!(!about.is_empty());
        assert!(ResolvedResources::default().is_empty());
    }
}
