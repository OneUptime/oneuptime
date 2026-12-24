//! The infrastructure resources a resource AI agent gives OneUptime AI access to (Node's
//! `Types/ResourceAiAgent/AiResourceType.ts`). Kubernetes clusters are not here: they keep their
//! own Kubernetes AI agent.

use ou_resource_policy::cloud_catalog::CloudProvider;

stored_names! {
    /// A kind of resource, as rows and job payloads name it.
    pub enum AiResourceType {
        /// A Docker host.
        DockerHost = "DockerHost",
        /// A Podman host, driven with the same docker CLI.
        PodmanHost = "PodmanHost",
        /// A Docker Swarm cluster.
        DockerSwarmCluster = "DockerSwarmCluster",
        /// A Proxmox cluster.
        ProxmoxCluster = "ProxmoxCluster",
        /// A VMware vCenter.
        VMwareVCenter = "VMwareVCenter",
        /// A Ceph cluster.
        CephCluster = "CephCluster",
        /// A database server.
        DatabaseServer = "DatabaseServer",
        /// A host.
        Host = "Host",
        /// An AWS account.
        AwsAccount = "AwsAccount",
        /// An Azure subscription.
        AzureSubscription = "AzureSubscription",
        /// A Google Cloud project.
        GoogleCloudProject = "GoogleCloudProject",
        /// An OpenStack cloud.
        OpenStackCloud = "OpenStackCloud",
        /// An XCP-ng pool.
        XcpNgPool = "XcpNgPool",
    }
}

impl AiResourceType {
    /// Every infrastructure resource type in priority order (`ALL_AI_RESOURCE_TYPES`).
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

    /// Converts to the policy crate's matching enum.
    pub const fn to_policy_type(self) -> ou_resource_policy::AiResourceType {
        match self {
            Self::DockerHost => ou_resource_policy::AiResourceType::DockerHost,
            Self::PodmanHost => ou_resource_policy::AiResourceType::PodmanHost,
            Self::DockerSwarmCluster => ou_resource_policy::AiResourceType::DockerSwarmCluster,
            Self::ProxmoxCluster => ou_resource_policy::AiResourceType::ProxmoxCluster,
            Self::VMwareVCenter => ou_resource_policy::AiResourceType::VMwareVCenter,
            Self::CephCluster => ou_resource_policy::AiResourceType::CephCluster,
            Self::DatabaseServer => ou_resource_policy::AiResourceType::DatabaseServer,
            Self::Host => ou_resource_policy::AiResourceType::Host,
            Self::AwsAccount => ou_resource_policy::AiResourceType::AwsAccount,
            Self::AzureSubscription => ou_resource_policy::AiResourceType::AzureSubscription,
            Self::GoogleCloudProject => ou_resource_policy::AiResourceType::GoogleCloudProject,
            Self::OpenStackCloud => ou_resource_policy::AiResourceType::OpenStackCloud,
            Self::XcpNgPool => ou_resource_policy::AiResourceType::XcpNgPool,
        }
    }

    /// Converts from the policy crate's matching enum.
    pub const fn from_policy_type(kind: ou_resource_policy::AiResourceType) -> Self {
        match kind {
            ou_resource_policy::AiResourceType::DockerHost => Self::DockerHost,
            ou_resource_policy::AiResourceType::PodmanHost => Self::PodmanHost,
            ou_resource_policy::AiResourceType::DockerSwarmCluster => Self::DockerSwarmCluster,
            ou_resource_policy::AiResourceType::ProxmoxCluster => Self::ProxmoxCluster,
            ou_resource_policy::AiResourceType::VMwareVCenter => Self::VMwareVCenter,
            ou_resource_policy::AiResourceType::CephCluster => Self::CephCluster,
            ou_resource_policy::AiResourceType::DatabaseServer => Self::DatabaseServer,
            ou_resource_policy::AiResourceType::Host => Self::Host,
            ou_resource_policy::AiResourceType::AwsAccount => Self::AwsAccount,
            ou_resource_policy::AiResourceType::AzureSubscription => Self::AzureSubscription,
            ou_resource_policy::AiResourceType::GoogleCloudProject => Self::GoogleCloudProject,
            ou_resource_policy::AiResourceType::OpenStackCloud => Self::OpenStackCloud,
            ou_resource_policy::AiResourceType::XcpNgPool => Self::XcpNgPool,
        }
    }

    /// What a sentence calls the resource (`describeResourceNoun`): "Docker host", "host".
    pub const fn noun(self) -> &'static str {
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

    /// Capitalized display name (`AI_RESOURCE_TYPE_INFO[type].displayName`).
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::DockerHost => "Docker host",
            Self::PodmanHost => "Podman host",
            Self::DockerSwarmCluster => "Docker Swarm cluster",
            Self::ProxmoxCluster => "Proxmox cluster",
            Self::VMwareVCenter => "VMware vCenter",
            Self::CephCluster => "Ceph cluster",
            Self::DatabaseServer => "Database server",
            Self::Host => "Host",
            Self::AwsAccount => "AWS account",
            Self::AzureSubscription => "Azure subscription",
            Self::GoogleCloudProject => "Google Cloud project",
            Self::OpenStackCloud => "OpenStack cloud",
            Self::XcpNgPool => "XCP-ng pool",
        }
    }

    /// What its agent is called where a Runner's name would otherwise be (`agentDisplayName`).
    pub const fn agent_display_name(self) -> &'static str {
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

    /// Whether it is a cloud account a Cloud AI agent serves (`isCloudAiResourceType`).
    pub const fn is_cloud(self) -> bool {
        matches!(
            self,
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject
        )
    }

    /// The cloud it is an account of, if it is one. Its key is how `"CloudAccount"."provider"`
    /// and `"CloudResource"."cloudProvider"` spell it.
    pub const fn cloud(self) -> Option<CloudProvider> {
        CloudProvider::of(self.to_policy_type())
    }

    /// Whether the underlying resource table has an `"isArchived"` column.
    pub const fn has_archive(self) -> bool {
        !self.is_cloud()
    }

    /// Whether this resource type is read-only (`isReadOnlyAiResourceType`).
    pub const fn is_read_only(self) -> bool {
        false
    }

    /// The column of its table with the name its collector reports, which its agent registers with.
    pub(super) const fn identity_column(self) -> &'static str {
        match self {
            Self::DockerHost | Self::PodmanHost | Self::Host => "hostIdentifier",
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject => "accountId",
            Self::DatabaseServer => "databaseIdentifier",
            Self::XcpNgPool => "poolIdentifier",
            Self::DockerSwarmCluster
            | Self::ProxmoxCluster
            | Self::VMwareVCenter
            | Self::CephCluster
            | Self::OpenStackCloud => "name",
        }
    }

    /// The table its rows are in.
    pub const fn table(self) -> &'static str {
        match self {
            // The clouds share one: which one an account is of is a column of it.
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject => "CloudAccount",
            kind => kind.as_str(),
        }
    }

    /// The join table linking this non-cloud resource type to an `Incident`, and its FK column.
    pub const fn incident_join(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::DockerHost => Some(("IncidentDockerHost", "dockerHostId")),
            Self::PodmanHost => Some(("IncidentPodmanHost", "podmanHostId")),
            Self::DockerSwarmCluster => {
                Some(("IncidentDockerSwarmCluster", "dockerSwarmClusterId"))
            }
            Self::ProxmoxCluster => Some(("IncidentProxmoxCluster", "proxmoxClusterId")),
            Self::VMwareVCenter => Some(("IncidentVMwareVCenter", "vmwareVCenterId")),
            Self::CephCluster => Some(("IncidentCephCluster", "cephClusterId")),
            Self::DatabaseServer => Some(("IncidentDatabaseServer", "databaseServerId")),
            Self::Host => Some(("IncidentHost", "hostId")),
            Self::OpenStackCloud => Some(("IncidentOpenStackCloud", "openStackCloudId")),
            Self::XcpNgPool => Some(("IncidentXcpNgPool", "xcpNgPoolId")),
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject => None,
        }
    }

    /// The join table linking this non-cloud resource type to an `Alert`, and its FK column.
    pub const fn alert_join(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::DockerHost => Some(("AlertDockerHost", "dockerHostId")),
            Self::PodmanHost => Some(("AlertPodmanHost", "podmanHostId")),
            Self::DockerSwarmCluster => Some(("AlertDockerSwarmCluster", "dockerSwarmClusterId")),
            Self::ProxmoxCluster => Some(("AlertProxmoxCluster", "proxmoxClusterId")),
            Self::VMwareVCenter => Some(("AlertVMwareVCenter", "vmwareVCenterId")),
            Self::CephCluster => Some(("AlertCephCluster", "cephClusterId")),
            Self::DatabaseServer => Some(("AlertDatabaseServer", "databaseServerId")),
            Self::Host => Some(("AlertHost", "hostId")),
            Self::OpenStackCloud => Some(("AlertOpenStackCloud", "openStackCloudId")),
            Self::XcpNgPool => Some(("AlertXcpNgPool", "xcpNgPoolId")),
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject => None,
        }
    }
}

#[cfg(test)]
#[path = "resource_type_tests.rs"]
mod coverage_tests;
