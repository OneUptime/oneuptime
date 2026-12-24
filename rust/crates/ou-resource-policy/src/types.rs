//! The infrastructure resources a resource AI agent gives OneUptime AI access to, and what each
//! one's agent runs (Node's `Types/ResourceAiAgent/AiResourceType.ts`), and the tiers a command
//! is rated in (`ResourceCommandTier`, `Types/ResourceAiAgent/ResourceAiAccess.ts`).

use serde::{Deserialize, Serialize};

/// The CLIs a Host agent runs through nsenter on the host itself (`HOST_PROGRAMS`).
pub const HOST_PROGRAMS: &[&str] = &[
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

/// The agent's write switch (`RESOURCE_AI_ALLOW_WRITES_ENV`).
pub const RESOURCE_AI_ALLOW_WRITES_ENV: &str = "ONEUPTIME_AI_ALLOW_WRITES";

/// The globs a write must stay inside (`RESOURCE_AI_WRITE_TARGETS_ENV`).
pub const RESOURCE_AI_WRITE_TARGETS_ENV: &str = "ONEUPTIME_AI_WRITE_TARGETS";

/// What a write never touches (`RESOURCE_AI_PROTECTED_TARGETS_ENV`).
pub const RESOURCE_AI_PROTECTED_TARGETS_ENV: &str = "ONEUPTIME_AI_PROTECTED_TARGETS";

/// Every infrastructure resource type a resource AI agent serves. Each wire name is stored as a
/// plain string (`ResourceAiAgent.resourceType`, `RunnerJob` rows, job payloads), so it IS the
/// wire and database contract: never rename one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AiResourceType {
    DockerHost,
    PodmanHost,
    DockerSwarmCluster,
    ProxmoxCluster,
    VMwareVCenter,
    CephCluster,
    DatabaseServer,
    Host,
    AwsAccount,
    AzureSubscription,
    GoogleCloudProject,
    OpenStackCloud,
    XcpNgPool,
}

/// What each resource type is called and what its agent runs (`AiResourceTypeInfo`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AiResourceTypeInfo {
    /// The enum value as it is stored and sent: `DockerHost`.
    pub wire_name: &'static str,
    /// How the resource is named as a label: `Docker host`, `Host`.
    pub display_name: &'static str,
    /// How it is named in the middle of a sentence: `Docker host`, `host`.
    pub sentence_name: &'static str,
    /// How its agent is named in refusals and on plan steps: `Docker AI agent`.
    pub agent_display_name: &'static str,
    /// What `ONEUPTIME_AI_AGENT_RESOURCE_TYPE` is set to to select it: `docker`.
    pub agent_alias: &'static str,
    /// The programs a command for this resource may start with (argv[0]).
    pub programs: &'static [&'static str],
    /// The read-only commands "Test connection" runs through the agent.
    pub test_commands: &'static [&'static str],
    /// The collector variables the agent reads its resource identity from.
    pub identity_env_vars: &'static [&'static str],
    /// The identities the collectors fall back to when nobody set one.
    pub default_identity_placeholders: &'static [&'static str],
}

impl AiResourceType {
    /// Every type, in Node's declaration order (`ALL_AI_RESOURCE_TYPES`): also the priority in
    /// which a remediation round picks among several resources of one incident.
    pub const ALL: [AiResourceType; 13] = [
        AiResourceType::DockerHost,
        AiResourceType::PodmanHost,
        AiResourceType::DockerSwarmCluster,
        AiResourceType::ProxmoxCluster,
        AiResourceType::VMwareVCenter,
        AiResourceType::CephCluster,
        AiResourceType::DatabaseServer,
        AiResourceType::Host,
        AiResourceType::AwsAccount,
        AiResourceType::AzureSubscription,
        AiResourceType::GoogleCloudProject,
        AiResourceType::OpenStackCloud,
        AiResourceType::XcpNgPool,
    ];

    /// `AI_RESOURCE_TYPE_INFO[type]`.
    pub fn info(self) -> AiResourceTypeInfo {
        match self {
            AiResourceType::DockerHost => AiResourceTypeInfo {
                wire_name: "DockerHost",
                display_name: "Docker host",
                sentence_name: "Docker host",
                agent_display_name: "Docker AI agent",
                agent_alias: "docker",
                programs: &["docker"],
                test_commands: &["docker version", "docker info"],
                identity_env_vars: &["DOCKER_HOST_NAME"],
                default_identity_placeholders: &["docker-host"],
            },
            AiResourceType::PodmanHost => AiResourceTypeInfo {
                wire_name: "PodmanHost",
                display_name: "Podman host",
                sentence_name: "Podman host",
                agent_display_name: "Podman AI agent",
                agent_alias: "podman",
                programs: &["docker"],
                test_commands: &["docker version", "docker info"],
                identity_env_vars: &["PODMAN_HOST_NAME"],
                default_identity_placeholders: &["podman-host"],
            },
            AiResourceType::DockerSwarmCluster => AiResourceTypeInfo {
                wire_name: "DockerSwarmCluster",
                display_name: "Docker Swarm cluster",
                sentence_name: "Docker Swarm cluster",
                agent_display_name: "Docker Swarm AI agent",
                agent_alias: "docker-swarm",
                programs: &["docker"],
                test_commands: &["docker version", "docker node ls"],
                identity_env_vars: &["DOCKER_SWARM_CLUSTER_NAME"],
                default_identity_placeholders: &["docker-swarm", "my-swarm"],
            },
            AiResourceType::ProxmoxCluster => AiResourceTypeInfo {
                wire_name: "ProxmoxCluster",
                display_name: "Proxmox cluster",
                sentence_name: "Proxmox cluster",
                agent_display_name: "Proxmox AI agent",
                agent_alias: "proxmox",
                programs: &["pvesh"],
                test_commands: &["pvesh get /version", "pvesh get /cluster/status"],
                identity_env_vars: &["PROXMOX_CLUSTER_NAME"],
                default_identity_placeholders: &["proxmox-cluster"],
            },
            AiResourceType::VMwareVCenter => AiResourceTypeInfo {
                wire_name: "VMwareVCenter",
                display_name: "VMware vCenter",
                sentence_name: "VMware vCenter",
                agent_display_name: "VMware AI agent",
                agent_alias: "vmware",
                programs: &["govc"],
                test_commands: &["govc about"],
                identity_env_vars: &["VMWARE_VCENTER_NAME"],
                default_identity_placeholders: &["vmware-vcenter"],
            },
            AiResourceType::CephCluster => AiResourceTypeInfo {
                wire_name: "CephCluster",
                display_name: "Ceph cluster",
                sentence_name: "Ceph cluster",
                agent_display_name: "Ceph AI agent",
                agent_alias: "ceph",
                programs: &["ceph"],
                test_commands: &["ceph health", "ceph versions"],
                identity_env_vars: &["CEPH_CLUSTER_NAME"],
                default_identity_placeholders: &["ceph"],
            },
            AiResourceType::DatabaseServer => AiResourceTypeInfo {
                wire_name: "DatabaseServer",
                display_name: "Database server",
                sentence_name: "database server",
                agent_display_name: "Database AI agent",
                agent_alias: "database",
                programs: &["db"],
                test_commands: &["db ping", "db version"],
                identity_env_vars: &[
                    "DATABASE_SERVER_ID",
                    "DATABASE_SYSTEM",
                    "DATABASE_SERVER_ADDRESS",
                    "DATABASE_SERVER_PORT",
                ],
                default_identity_placeholders: &[],
            },
            AiResourceType::Host => AiResourceTypeInfo {
                wire_name: "Host",
                display_name: "Host",
                sentence_name: "host",
                agent_display_name: "Host AI agent",
                agent_alias: "host",
                programs: HOST_PROGRAMS,
                test_commands: &["uptime", "systemctl list-units --failed --no-pager"],
                identity_env_vars: &["HOST_NAME"],
                default_identity_placeholders: &[],
            },
            AiResourceType::AwsAccount => AiResourceTypeInfo {
                wire_name: "AwsAccount",
                display_name: "AWS account",
                sentence_name: "AWS account",
                agent_display_name: "Cloud AI agent",
                agent_alias: "aws",
                programs: &["cloud"],
                test_commands: &["cloud whoami"],
                identity_env_vars: &["AWS_ACCOUNT_ID"],
                default_identity_placeholders: &[],
            },
            AiResourceType::AzureSubscription => AiResourceTypeInfo {
                wire_name: "AzureSubscription",
                display_name: "Azure subscription",
                sentence_name: "Azure subscription",
                agent_display_name: "Cloud AI agent",
                agent_alias: "azure",
                programs: &["cloud"],
                test_commands: &["cloud whoami"],
                identity_env_vars: &["AZURE_SUBSCRIPTION_ID"],
                default_identity_placeholders: &[],
            },
            AiResourceType::GoogleCloudProject => AiResourceTypeInfo {
                wire_name: "GoogleCloudProject",
                display_name: "Google Cloud project",
                sentence_name: "Google Cloud project",
                agent_display_name: "Cloud AI agent",
                agent_alias: "gcp",
                programs: &["cloud"],
                test_commands: &["cloud whoami"],
                identity_env_vars: &["GOOGLE_CLOUD_PROJECT"],
                default_identity_placeholders: &[],
            },
            AiResourceType::OpenStackCloud => AiResourceTypeInfo {
                wire_name: "OpenStackCloud",
                display_name: "OpenStack cloud",
                sentence_name: "OpenStack cloud",
                agent_display_name: "OpenStack AI agent",
                agent_alias: "openstack",
                programs: &["openstack"],
                test_commands: &["openstack endpoint list", "openstack compute service list"],
                identity_env_vars: &["OPENSTACK_CLOUD_NAME"],
                default_identity_placeholders: &["openstack"],
            },
            AiResourceType::XcpNgPool => AiResourceTypeInfo {
                wire_name: "XcpNgPool",
                display_name: "XCP-ng pool",
                sentence_name: "XCP-ng pool",
                agent_display_name: "XCP-ng AI agent",
                agent_alias: "xcp-ng",
                programs: &["xo-cli"],
                test_commands: &[
                    "xo-cli rest get pools fields=name_label,master,HA_enabled",
                    "xo-cli rest get hosts fields=name_label,power_state,enabled",
                ],
                identity_env_vars: &["XCP_NG_POOL_ID"],
                default_identity_placeholders: &[],
            },
        }
    }

    /// The type a stored or sent value names, exactly (case included), as a row must hold it
    /// (`isAiResourceType`).
    pub fn from_wire_name(raw: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|variant| variant.info().wire_name == raw)
    }

    /// Read a resource type from configuration or a request (`parseAiResourceType`): an enum
    /// value in any case, or an agent alias (`_` read as `-`), with the spellings the Rust agent
    /// has always accepted besides. Anything else is `None` - never a guess.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let folded = trimmed.to_lowercase();
        if let Some(found) = Self::ALL
            .into_iter()
            .find(|variant| variant.info().wire_name.to_lowercase() == folded)
        {
            return Some(found);
        }
        let alias = folded.replace('_', "-");
        if let Some(found) = Self::ALL
            .into_iter()
            .find(|variant| variant.info().agent_alias == alias)
        {
            return Some(found);
        }
        match alias.as_str() {
            // Node's EXTRA_AGENT_ALIASES.
            "swarm" => Some(Self::DockerSwarmCluster),
            "vcenter" => Some(Self::VMwareVCenter),
            "db" => Some(Self::DatabaseServer),
            "google-cloud" => Some(Self::GoogleCloudProject),
            "xcpng" | "xen-orchestra" => Some(Self::XcpNgPool),
            // What the Rust agent read besides.
            "docker-host" => Some(Self::DockerHost),
            "podman-host" => Some(Self::PodmanHost),
            "pve" | "proxmox-cluster" => Some(Self::ProxmoxCluster),
            "vmware-vcenter" => Some(Self::VMwareVCenter),
            "ceph-cluster" => Some(Self::CephCluster),
            "database-server" => Some(Self::DatabaseServer),
            "linux-host" | "server" => Some(Self::Host),
            "aws-account" => Some(Self::AwsAccount),
            "azure-subscription" => Some(Self::AzureSubscription),
            "google-cloud-project" => Some(Self::GoogleCloudProject),
            "openstack-cloud" => Some(Self::OpenStackCloud),
            "xcp-ng-pool" => Some(Self::XcpNgPool),
            _ => None,
        }
    }

    /// A cloud account served by a Cloud AI agent (`isCloudAiResourceType`).
    pub fn is_cloud(self) -> bool {
        matches!(
            self,
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject
        )
    }

    /// Whether its agent finds out itself which resource it serves when no setting names one
    /// (`isIdentityResolvedByAgent`): a host has a hostname, a cloud says which account the
    /// agent is in, and Xen Orchestra which pool it manages.
    pub fn is_named_by_its_agent(self) -> bool {
        matches!(self, Self::Host | Self::XcpNgPool) || self.is_cloud()
    }

    /// Whether `identifier` is what this type's collector calls a resource nobody named, which
    /// many resources can be called at once (`isDefaultIdentityPlaceholder`).
    pub fn is_default_identity(self, identifier: &str) -> bool {
        let folded = identifier.trim().to_lowercase();
        let defaults = self.info().default_identity_placeholders;
        defaults.contains(&folded.as_str())
    }
}

/// The tier a command is rated in: what it may do, and so who must approve it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ResourceCommandTier {
    /// Changes nothing.
    Read,
    /// A reversible change to one named object: may run unattended where allowed.
    SafeWrite,
    /// A change that needs a person's approval (or the allowlist, or Bypass approval).
    RiskyWrite,
    /// Never runs, whoever approves it.
    Denied,
}

impl ResourceCommandTier {
    /// How much a tier may do, for comparing two of them (`Denied` is `None`).
    pub fn rank(self) -> Option<u8> {
        match self {
            Self::Read => Some(0),
            Self::SafeWrite => Some(1),
            Self::RiskyWrite => Some(2),
            Self::Denied => None,
        }
    }

    /// A tier a job may say its command is in (`Read`, `SafeWrite`, `RiskyWrite`).
    pub fn parse_non_denied(raw: &str) -> Option<Self> {
        match raw {
            "Read" => Some(Self::Read),
            "SafeWrite" => Some(Self::SafeWrite),
            "RiskyWrite" => Some(Self::RiskyWrite),
            _ => None,
        }
    }

    /// The tier as it is stored and sent.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::SafeWrite => "SafeWrite",
            Self::RiskyWrite => "RiskyWrite",
            Self::Denied => "Denied",
        }
    }

    /// `SafeWrite` or `RiskyWrite`.
    pub fn is_write(self) -> bool {
        matches!(self, Self::SafeWrite | Self::RiskyWrite)
    }
}

/// The verdict a remediation command gets (`AiRemediationCommandPolicyVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AutoExecutionVerdict {
    /// May run without a person.
    AutoApproved,
    /// A person must approve it first.
    RequiresApproval,
    /// Never runs.
    Denied,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resource_nobody_named_is_told_from_one_that_names_itself() {
        let named_by_their_agent: Vec<_> = AiResourceType::ALL
            .into_iter()
            .filter(|kind| kind.is_named_by_its_agent())
            .collect();
        assert_eq!(
            named_by_their_agent,
            [
                AiResourceType::Host,
                AiResourceType::AwsAccount,
                AiResourceType::AzureSubscription,
                AiResourceType::GoogleCloudProject,
                AiResourceType::XcpNgPool,
            ]
        );
        for (kind, name, is_default) in [
            (AiResourceType::DockerHost, "docker-host", true),
            (AiResourceType::DockerHost, " Docker-Host ", true),
            (AiResourceType::DockerHost, "docker-host-1", false),
            (AiResourceType::DockerHost, "podman-host", false),
            (AiResourceType::DockerSwarmCluster, "my-swarm", true),
            (AiResourceType::Host, "", false),
        ] {
            assert_eq!(kind.is_default_identity(name), is_default, "{name}");
        }
    }

    #[test]
    fn parses_every_resource_type_wire_name_and_alias_and_tiers() {
        for variant in AiResourceType::ALL {
            let info = variant.info();
            assert_eq!(
                AiResourceType::from_wire_name(info.wire_name),
                Some(variant)
            );
            assert_eq!(AiResourceType::parse(info.wire_name), Some(variant));
            assert_eq!(
                AiResourceType::parse(&info.wire_name.to_uppercase()),
                Some(variant)
            );
            assert_eq!(AiResourceType::parse(info.agent_alias), Some(variant));
            assert_eq!(
                variant.is_cloud(),
                matches!(
                    variant,
                    AiResourceType::AwsAccount
                        | AiResourceType::AzureSubscription
                        | AiResourceType::GoogleCloudProject
                )
            );
        }
        assert_eq!(AiResourceType::from_wire_name("nope"), None);
        assert_eq!(AiResourceType::parse("   "), None);
        assert_eq!(AiResourceType::parse("nope"), None);
        for (alias, expected) in [
            ("swarm", AiResourceType::DockerSwarmCluster),
            ("vcenter", AiResourceType::VMwareVCenter),
            ("db", AiResourceType::DatabaseServer),
            ("google_cloud", AiResourceType::GoogleCloudProject),
            ("xcpng", AiResourceType::XcpNgPool),
            ("xen-orchestra", AiResourceType::XcpNgPool),
            ("docker-host", AiResourceType::DockerHost),
            ("podman-host", AiResourceType::PodmanHost),
            ("pve", AiResourceType::ProxmoxCluster),
            ("proxmox-cluster", AiResourceType::ProxmoxCluster),
            ("vmware-vcenter", AiResourceType::VMwareVCenter),
            ("ceph-cluster", AiResourceType::CephCluster),
            ("database-server", AiResourceType::DatabaseServer),
            ("linux-host", AiResourceType::Host),
            ("server", AiResourceType::Host),
            ("aws-account", AiResourceType::AwsAccount),
            ("azure-subscription", AiResourceType::AzureSubscription),
            ("google-cloud-project", AiResourceType::GoogleCloudProject),
            ("openstack-cloud", AiResourceType::OpenStackCloud),
            ("xcp-ng-pool", AiResourceType::XcpNgPool),
        ] {
            assert_eq!(AiResourceType::parse(alias), Some(expected), "{alias}");
        }

        assert_eq!(ResourceCommandTier::Read.rank(), Some(0));
        assert_eq!(ResourceCommandTier::SafeWrite.rank(), Some(1));
        assert_eq!(ResourceCommandTier::RiskyWrite.rank(), Some(2));
        assert_eq!(ResourceCommandTier::Denied.rank(), None);
        assert_eq!(
            ResourceCommandTier::parse_non_denied("Read"),
            Some(ResourceCommandTier::Read)
        );
        assert_eq!(
            ResourceCommandTier::parse_non_denied("SafeWrite"),
            Some(ResourceCommandTier::SafeWrite)
        );
        assert_eq!(
            ResourceCommandTier::parse_non_denied("RiskyWrite"),
            Some(ResourceCommandTier::RiskyWrite)
        );
        assert_eq!(ResourceCommandTier::parse_non_denied("Denied"), None);
        assert_eq!(ResourceCommandTier::Read.as_str(), "Read");
        assert_eq!(ResourceCommandTier::SafeWrite.as_str(), "SafeWrite");
        assert_eq!(ResourceCommandTier::RiskyWrite.as_str(), "RiskyWrite");
        assert_eq!(ResourceCommandTier::Denied.as_str(), "Denied");
    }
}
