//! What OneUptime AI may do on the infrastructure its AI agents reach - Docker and Podman hosts,
//! Docker Swarm, Proxmox and Ceph clusters, VMware vCenters, database servers, hosts, OpenStack
//! clouds, XCP-ng pools, cloud accounts and Kubernetes clusters - and who may say so (Node's
//! `ResourceAiAccessSettings` and `ResourceAiDeleteCleanup`, which their services called from
//! their hooks, and the same rules of a cluster's own in `KubernetesClusterService`):
//!
//! - [`settings`]: the rules a write of a resource's AI access is held to, and what its feed
//!   says of the change;
//! - [`allowlist`]: which entries of a command allowlist can pre-approve a change, and
//!   [`cloud_catalog`] the closed catalog of changes a Cloud AI agent makes;
//! - [`binding`]: which Runner a Kubernetes cluster may be bound to;
//! - [`agent_keys`]: the keys a Cloud AI agent connects with, its account's own;
//! - [`readiness`]: what keeps AI from looking at a resource, and what from fixing it;
//! - [`cluster_steps`]: what a person does about what keeps AI from a Kubernetes cluster;
//! - [`cleanup`]: the AI fixes in flight and the AI agent of a resource that is deleted;
//! - [`last_command`]: what a command that ran says of the access, on the AI agent page;
//! - [`hooks`]: the hooks of every such table but `CloudAccount`, whose own are in
//!   `cloud_account`.

pub mod agent_keys;
pub mod allowlist;
mod binding;
pub mod cleanup;
pub mod cloud_catalog;
pub mod cluster_steps;
pub mod fix_again;
pub mod hooks;
pub mod last_command;
pub mod readiness;
pub mod settings;

/// A kind of resource an AI agent serves (`AiResourceType`). Its [`name`](Self::name) is what
/// `ResourceAiAgent`, `RunnerJob` and `AutoRemediationSuggestion` rows store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiResourceType {
    /// A Docker host.
    DockerHost,
    /// A Podman host.
    PodmanHost,
    /// A Docker Swarm cluster.
    DockerSwarmCluster,
    /// A Proxmox cluster.
    ProxmoxCluster,
    /// A VMware vCenter.
    VMwareVCenter,
    /// A Ceph cluster.
    CephCluster,
    /// A database server.
    DatabaseServer,
    /// A host.
    Host,
    /// A cloud account on AWS.
    AwsAccount,
    /// A cloud account that is an Azure subscription.
    AzureSubscription,
    /// A cloud account that is a Google Cloud project.
    GoogleCloudProject,
    /// An OpenStack cloud.
    OpenStackCloud,
    /// An XCP-ng pool.
    XcpNgPool,
}

/// The programs a host's AI agent runs on the host itself.
const HOST_PROGRAMS: &[&str] = &[
    "systemctl",
    "journalctl",
    "df",
    "free",
    "uptime",
    "ps",
    "ss",
    "ip",
    "dmesg",
    "lsblk",
    "cat",
    "top",
    "uname",
    "hostnamectl",
    "timedatectl",
    "kill",
];

impl AiResourceType {
    /// Every kind, in the order an AI fix picks among them (`ALL_AI_RESOURCE_TYPES`).
    pub const ALL: [Self; 13] = [
        Self::DockerHost,
        Self::PodmanHost,
        Self::DockerSwarmCluster,
        Self::ProxmoxCluster,
        Self::VMwareVCenter,
        Self::CephCluster,
        Self::DatabaseServer,
        Self::Host,
        Self::AwsAccount,
        Self::AzureSubscription,
        Self::GoogleCloudProject,
        Self::OpenStackCloud,
        Self::XcpNgPool,
    ];

    /// The kinds that are cloud accounts, each cloud its own (`CLOUD_AI_RESOURCE_TYPES`).
    pub const CLOUDS: [Self; 3] = [
        Self::AwsAccount,
        Self::AzureSubscription,
        Self::GoogleCloudProject,
    ];

    /// The kind as it is stored.
    pub const fn name(self) -> &'static str {
        match self {
            Self::DockerHost => "DockerHost",
            Self::PodmanHost => "PodmanHost",
            Self::DockerSwarmCluster => "DockerSwarmCluster",
            Self::ProxmoxCluster => "ProxmoxCluster",
            Self::VMwareVCenter => "VMwareVCenter",
            Self::CephCluster => "CephCluster",
            Self::DatabaseServer => "DatabaseServer",
            Self::Host => "Host",
            Self::AwsAccount => "AwsAccount",
            Self::AzureSubscription => "AzureSubscription",
            Self::GoogleCloudProject => "GoogleCloudProject",
            Self::OpenStackCloud => "OpenStackCloud",
            Self::XcpNgPool => "XcpNgPool",
        }
    }

    /// The kind a row stores as `name`, its case included (`isAiResourceType`).
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.name() == name)
    }

    /// The table its resources are in: a cloud account's for each of the clouds.
    pub const fn table(self) -> &'static str {
        match self {
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject => "CloudAccount",
            other => other.name(),
        }
    }

    /// The cloud a cloud account's kind is in (`getCloudCatalogProvider`), as `CloudAccount`
    /// stores it.
    pub const fn cloud(self) -> Option<&'static str> {
        match self {
            Self::AwsAccount => Some("aws"),
            Self::AzureSubscription => Some("azure"),
            Self::GoogleCloudProject => Some("gcp"),
            _ => None,
        }
    }

    /// The kind an account of the cloud `provider` is (`getCloudAccountAiResourceType`).
    pub fn of_cloud(provider: &str) -> Option<Self> {
        Self::CLOUDS
            .into_iter()
            .find(|kind| kind.cloud() == Some(provider))
    }

    /// How it is named where it starts a line ("Docker host", "AWS account").
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::DatabaseServer => "Database server",
            Self::Host => "Host",
            other => other.sentence_name(),
        }
    }

    /// How it is named in the middle of a sentence ("Docker host", but "database server").
    pub const fn sentence_name(self) -> &'static str {
        match self {
            Self::DockerHost => "Docker host",
            Self::PodmanHost => "Podman host",
            Self::DockerSwarmCluster => "Docker Swarm cluster",
            Self::ProxmoxCluster => "Proxmox cluster",
            Self::VMwareVCenter => "VMware vCenter",
            Self::CephCluster => "Ceph cluster",
            Self::DatabaseServer => "database server",
            Self::Host => "host",
            Self::AwsAccount => "AWS account",
            Self::AzureSubscription => "Azure subscription",
            Self::GoogleCloudProject => "Google Cloud project",
            Self::OpenStackCloud => "OpenStack cloud",
            Self::XcpNgPool => "XCP-ng pool",
        }
    }

    /// How its AI agent is named ("Docker AI agent").
    pub const fn agent_name(self) -> &'static str {
        match self {
            Self::DockerHost => "Docker AI agent",
            Self::PodmanHost => "Podman AI agent",
            Self::DockerSwarmCluster => "Docker Swarm AI agent",
            Self::ProxmoxCluster => "Proxmox AI agent",
            Self::VMwareVCenter => "VMware AI agent",
            Self::CephCluster => "Ceph AI agent",
            Self::DatabaseServer => "Database AI agent",
            Self::Host => "Host AI agent",
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject => {
                "Cloud AI agent"
            }
            Self::OpenStackCloud => "OpenStack AI agent",
            Self::XcpNgPool => "XCP-ng AI agent",
        }
    }

    /// The programs a command on it may start with.
    pub const fn programs(self) -> &'static [&'static str] {
        match self {
            Self::DockerHost | Self::PodmanHost | Self::DockerSwarmCluster => &["docker"],
            Self::ProxmoxCluster => &["pvesh"],
            Self::VMwareVCenter => &["govc"],
            Self::CephCluster => &["ceph"],
            Self::DatabaseServer => &["db"],
            Self::Host => HOST_PROGRAMS,
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject => {
                &[cloud_catalog::CLOUD_PROGRAM]
            }
            Self::OpenStackCloud => &["openstack"],
            Self::XcpNgPool => &["xo-cli"],
        }
    }

    /// An entry its command allowlist may hold, for the refusal of one that is not a list
    /// (`RESOURCE_AI_ALLOWLIST_EXAMPLES`).
    pub const fn allowlist_example(self) -> &'static str {
        match self {
            Self::DockerHost | Self::PodmanHost => "docker stop web",
            Self::DockerSwarmCluster => "docker service update --image nginx:1.27 web",
            Self::ProxmoxCluster => "pvesh create /nodes/pve1/qemu/100/status/shutdown",
            Self::VMwareVCenter => "govc vm.power -off web-01",
            Self::CephCluster => "ceph osd out 3",
            Self::DatabaseServer => "db terminate-session 12345",
            Self::Host => "systemctl stop nginx",
            Self::AwsAccount => {
                "cloud scale-in arn:aws:ecs:us-east-1:123456789012:service/prod/web --count 2"
            }
            Self::AzureSubscription => {
                "cloud restart-service /subscriptions/00000000-0000-0000-0000-000000000000/resourceGroups/prod/providers/Microsoft.Web/sites/web"
            }
            Self::GoogleCloudProject => {
                "cloud reboot-instance //compute.googleapis.com/projects/my-project/zones/us-central1-a/instances/web-1"
            }
            Self::OpenStackCloud => {
                "openstack server reboot --hard 358ee736-ba74-40ba-a354-7ead413c5df6"
            }
            Self::XcpNgPool => {
                "xo-cli rest post vms/613f541c-4bed-fc77-7ca8-2db6b68f079c/actions/clean_reboot"
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_kind_is_found_by_its_stored_name_and_lives_in_a_table() {
        for kind in AiResourceType::ALL {
            assert_eq!(AiResourceType::from_name(kind.name()), Some(kind));
            assert!(
                ou_db_pg::find_table(kind.table()).is_some(),
                "{}",
                kind.table()
            );
            assert!(!kind.programs().is_empty());
        }
        assert_eq!(AiResourceType::from_name("dockerhost"), None);
    }

    #[test]
    fn a_cloud_account_is_the_kind_of_its_cloud() {
        assert_eq!(
            AiResourceType::of_cloud("azure"),
            Some(AiResourceType::AzureSubscription)
        );
        assert_eq!(AiResourceType::of_cloud("openstack"), None);
        for kind in AiResourceType::CLOUDS {
            assert_eq!(kind.table(), "CloudAccount");
            assert_eq!(kind.cloud().and_then(AiResourceType::of_cloud), Some(kind));
        }
    }
}
