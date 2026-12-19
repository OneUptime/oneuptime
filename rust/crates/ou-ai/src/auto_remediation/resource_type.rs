//! The infrastructure resources a resource AI agent gives OneUptime AI access to (Node's
//! `Types/ResourceAiAgent/AiResourceType.ts`). Kubernetes clusters are not here: they keep their
//! own Kubernetes AI agent.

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

    /// The table its rows are in.
    pub const fn table(self) -> &'static str {
        match self {
            // The clouds share one: which one an account is of is a column of it.
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject => "CloudAccount",
            kind => kind.as_str(),
        }
    }
}
