//! Canonical `AiResourceType` metadata, AWS organization helpers, posture parsers, and
//! remediation mode normalization for `KubernetesClusterAiAccessAPI` and `ResourceAiAccessAPI`
//! (`#16545`, `#16548`).

use crate::infra_inventory::assert_server_product_is_on;
use crate::state::CoreDomainState;
use crate::DomainError;
use ou_config::each_once;
use ou_db_pg::server_products::ProductKey;
use serde_json::{json, Map, Value};

/// Admin permissions allowed to reset an AI agent or mint Cloud AI agent keys (Node's
/// `KUBERNETES_AI_ACCESS_ADMIN_PERMISSIONS` / `RESOURCE_AI_ACCESS_ADMIN_PERMISSIONS`).
pub(super) const AI_ACCESS_ADMIN_PERMISSIONS: &[&str] =
    &["ProjectOwner", "ProjectAdmin", "EditAutoRemediationRule"];

/// Display name used when a Kubernetes cluster's active access target is its Kubernetes AI agent.
pub(super) const KUBERNETES_AI_AGENT_DISPLAY_NAME: &str = "Kubernetes AI agent";

/// Component label used in `kubectl logs` instructions for the Kubernetes AI agent pod.
pub(super) const KUBERNETES_AI_AGENT_COMPONENT: &str = "ai-agent";

/// Runner name prefix used by legacy in-cluster Kubernetes agent Runners.
pub(super) const KUBERNETES_AGENT_RUNNER_NAME_PREFIX: &str = "kubernetes-agent/";

/// Auth cache key prefix for `KubernetesAiAgent` (Node's `KubernetesAiAgentService.getAuthCacheKey`).
pub(super) const K8S_AI_AGENT_AUTH_CACHE_PREFIX: &str = "k8s-ai-agent:auth:";

/// Auth cache key prefix for `ResourceAiAgent` (Node's `ResourceAiAgentService.getAuthCacheKey`).
pub(super) const RESOURCE_AI_AGENT_AUTH_CACHE_PREFIX: &str = "resource-ai-agent:auth:";

/// Alive window (minutes) for AI agents and Runners.
pub(super) const AI_AGENT_ONLINE_WINDOW_MINUTES: i64 = 5;

/// Lifetime of a newly minted pending Cloud AI agent key (24 hours, matching
/// `CLOUD_AI_AGENT_PENDING_KEY_LIFETIME_MS`).
pub(super) const CLOUD_AI_AGENT_PENDING_KEY_LIFETIME_HOURS: i64 = 24;

/// Maximum pending Cloud AI agent keys retained per account.
pub(super) const CLOUD_AI_AGENT_MAX_PENDING_KEYS: usize = 5;

/// Maximum accounts listed or keyed per AWS Organization call.
pub(super) const CLOUD_ORGANIZATION_MAX_ACCOUNTS: usize = 500;

/// Prefix of the first line `cloud whoami` prints to report whether the write path works.
pub(super) const CLOUD_WRITE_PATH_PREFIX: &str = "ONEUPTIME_WRITE_PATH:";

/// Supported `AiResourceType` enum values (exact wire & DB strings).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum AiResourceKind {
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

impl AiResourceKind {
    /// Parses a wire `resourceType` string (exact enum name in any case, or agent alias) into its
    /// canonical `AiResourceKind`.
    pub(super) fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let folded = trimmed.to_ascii_lowercase().replace('_', "-");
        match folded.as_str() {
            "dockerhost" | "docker-host" | "docker" => Some(Self::DockerHost),
            "podmanhost" | "podman-host" | "podman" => Some(Self::PodmanHost),
            "dockerswarmcluster" | "docker-swarm-cluster" | "docker-swarm" | "swarm" => {
                Some(Self::DockerSwarmCluster)
            }
            "proxmoxcluster" | "proxmox-cluster" | "proxmox" => Some(Self::ProxmoxCluster),
            "vmwarevcenter" | "vmware-vcenter" | "vmware" | "vcenter" => Some(Self::VMwareVCenter),
            "cephcluster" | "ceph-cluster" | "ceph" => Some(Self::CephCluster),
            "databaseserver" | "database-server" | "database" | "db" => Some(Self::DatabaseServer),
            "host" => Some(Self::Host),
            "awsaccount" | "aws-account" | "aws" => Some(Self::AwsAccount),
            "azuresubscription" | "azure-subscription" | "azure" => Some(Self::AzureSubscription),
            "googlecloudproject" | "google-cloud-project" | "google-cloud" | "gcp" => {
                Some(Self::GoogleCloudProject)
            }
            "openstackcloud" | "openstack-cloud" | "openstack" => Some(Self::OpenStackCloud),
            "xcpngpool" | "xcp-ng-pool" | "xcp-ng" | "xcpng" | "xen-orchestra" => {
                Some(Self::XcpNgPool)
            }
            _ => None,
        }
    }

    /// Exact canonical `AiResourceType` string (`DockerHost`, `AwsAccount`, ...).
    pub(super) const fn as_str(self) -> &'static str {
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

    /// PostgreSQL table name holding this resource.
    pub(super) const fn table_name(self) -> &'static str {
        match self {
            Self::DockerHost => "DockerHost",
            Self::PodmanHost => "PodmanHost",
            Self::DockerSwarmCluster => "DockerSwarmCluster",
            Self::ProxmoxCluster => "ProxmoxCluster",
            Self::VMwareVCenter => "VMwareVCenter",
            Self::CephCluster => "CephCluster",
            Self::DatabaseServer => "DatabaseServer",
            Self::Host => "Host",
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject => "CloudAccount",
            Self::OpenStackCloud => "OpenStackCloud",
            Self::XcpNgPool => "XcpNgPool",
        }
    }

    /// Server product owning this AI resource kind (Node's `PRODUCT_OF_AI_RESOURCE_TYPE`).
    pub(super) const fn product_key(self) -> ProductKey {
        match self {
            Self::DockerHost => ProductKey::Docker,
            Self::PodmanHost => ProductKey::Podman,
            Self::DockerSwarmCluster => ProductKey::DockerSwarm,
            Self::ProxmoxCluster => ProductKey::Proxmox,
            Self::VMwareVCenter => ProductKey::VMware,
            Self::CephCluster => ProductKey::Ceph,
            Self::DatabaseServer => ProductKey::Databases,
            Self::Host => ProductKey::Hosts,
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject => {
                ProductKey::Cloud
            }
            Self::OpenStackCloud => ProductKey::OpenStack,
            Self::XcpNgPool => ProductKey::XcpNg,
        }
    }

    /// Cloud provider filter value for `CloudAccount.provider`, if this is a cloud account kind.
    pub(super) const fn cloud_provider(self) -> Option<&'static str> {
        match self {
            Self::AwsAccount => Some("aws"),
            Self::AzureSubscription => Some("azure"),
            Self::GoogleCloudProject => Some("gcp"),
            _ => None,
        }
    }

    pub(super) const fn is_cloud_account(self) -> bool {
        self.cloud_provider().is_some()
    }

    /// Display name at start of a label or sentence.
    pub(super) const fn display_name(self) -> &'static str {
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

    /// Sentence-case noun used mid-sentence (`host`, `database server`, `AWS account`, ...).
    pub(super) const fn sentence_name(self) -> &'static str {
        match self {
            Self::DatabaseServer => "database server",
            Self::Host => "host",
            _ => self.display_name(),
        }
    }

    /// Agent display name (`Docker AI agent`, `Cloud AI agent`, ...).
    pub(super) const fn agent_display_name(self) -> &'static str {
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

    /// Read-only `testCommands` executed by `POST /resource-ai-access/test`.
    pub(super) const fn test_commands(self) -> &'static [&'static str] {
        match self {
            Self::DockerHost | Self::PodmanHost => &["docker version", "docker info"],
            Self::DockerSwarmCluster => &["docker version", "docker node ls"],
            Self::ProxmoxCluster => &["pvesh get /version", "pvesh get /cluster/status"],
            Self::VMwareVCenter => &["govc about"],
            Self::CephCluster => &["ceph health", "ceph versions"],
            Self::DatabaseServer => &["db ping", "db version"],
            Self::Host => &["uptime", "systemctl list-units --failed --no-pager"],
            Self::AwsAccount | Self::AzureSubscription | Self::GoogleCloudProject => {
                &["cloud whoami"]
            }
            Self::OpenStackCloud => &["openstack endpoint list", "openstack compute service list"],
            Self::XcpNgPool => &[
                "xo-cli rest get pools fields=name_label,master,HA_enabled",
                "xo-cli rest get hosts fields=name_label,power_state,enabled",
            ],
        }
    }

    /// Troubleshooting hint shown when the agent is online but cannot reach the resource.
    pub(super) const fn reach_hint(self) -> &'static str {
        match self {
            Self::DockerHost => {
                "that the Docker socket (/var/run/docker.sock) is mounted into the agent's container"
            }
            Self::PodmanHost => {
                "that the Podman socket (/run/podman/podman.sock) is mounted into the agent's container"
            }
            Self::DockerSwarmCluster => {
                "that the agent runs on a swarm MANAGER node with the Docker socket mounted"
            }
            Self::ProxmoxCluster => "PVE_HOST and the agent's Proxmox API token",
            Self::VMwareVCenter => "the vCenter URL and the credentials in the agent's environment",
            Self::CephCluster => {
                "the Ceph config and keyring mounted into the agent's container"
            }
            Self::DatabaseServer => {
                "the database address and the read-only credentials in the agent's environment"
            }
            Self::Host => {
                "that the agent runs privileged with the host's PID namespace (pid: host)"
            }
            Self::AwsAccount => {
                "that the agent's ECS task role can be used and the agent can reach the AWS APIs"
            }
            Self::AzureSubscription => {
                "that the agent's managed identity has its role on this subscription and the agent can reach Azure Resource Manager"
            }
            Self::GoogleCloudProject => {
                "that the agent's service account has its role on this project and the agent can reach the Google Cloud APIs"
            }
            Self::OpenStackCloud => {
                "the clouds.yaml mounted into the agent's container and its route to Keystone and the services' endpoints"
            }
            Self::XcpNgPool => {
                "Xen Orchestra's address (XO_ADDRESS), the xo-ca.pem the agent trusts for it, and the agent's read-only Xen Orchestra token (ONEUPTIME_AI_XO_READ_TOKEN)"
            }
        }
    }

    /// Cloud write-path name + posture detail key (`awsWriteRoleArn`, etc.).
    pub(super) const fn cloud_write_path_meta(
        self,
    ) -> Option<(&'static str, &'static str, &'static str)> {
        match self {
            Self::AwsAccount => Some(("write role", "awsWriteRoleArn", "account")),
            Self::AzureSubscription => {
                Some(("write identity", "azureWriteIdentity", "subscription"))
            }
            Self::GoogleCloudProject => {
                Some(("write service account", "gcpWriteServiceAccount", "project"))
            }
            _ => None,
        }
    }
}

/// Refuses a `ResourceAiAccessAPI` write request while the server product owning the
/// requested `resourceType` is switched off (Node's
/// `ServerProductRoutes.refuseWhileOffFor(ProductsOfRequest.aiResource)`). An unknown or
/// absent `resourceType` passes through so the handler returns its normal `400 BadData`.
pub(super) async fn assert_ai_resource_product_is_on(
    state: &CoreDomainState,
    payload: &Map<String, Value>,
) -> Result<(), DomainError> {
    if let Some(kind) = payload
        .get("resourceType")
        .and_then(Value::as_str)
        .and_then(AiResourceKind::parse)
    {
        assert_server_product_is_on(state, kind.product_key()).await?;
    }
    Ok(())
}

/// Parses `{ resourceType, resourceId }` from a `ResourceAiAccessAPI` request body.
pub(super) fn parse_resource_ai_target(
    payload: &Map<String, Value>,
) -> Result<(AiResourceKind, String), DomainError> {
    let raw_type = payload
        .get("resourceType")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData(invalid_resource_type_message()))?;
    let kind = AiResourceKind::parse(raw_type)
        .ok_or_else(|| DomainError::BadData(invalid_resource_type_message()))?;
    let raw_id = payload
        .get("resourceId")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("resourceId is required.".to_string()))?;
    let resource_id = crate::parse_uuid(raw_id, "resourceId is required.")?;
    Ok((kind, resource_id))
}

pub(super) fn invalid_resource_type_message() -> String {
    "resourceType is required and must be one of DockerHost, PodmanHost, DockerSwarmCluster, \
     ProxmoxCluster, VMwareVCenter, CephCluster, DatabaseServer, Host, AwsAccount, \
     AzureSubscription, GoogleCloudProject, OpenStackCloud, XcpNgPool."
        .to_string()
}

/// Normalizes a remediation mode string; any unknown or absent value fails closed to `"Disabled"`.
pub(super) fn normalize_remediation_mode(raw: Option<&str>) -> &'static str {
    match raw.map(str::trim) {
        Some("RequireApproval") => "RequireApproval",
        Some("Automatic") => "Automatic",
        Some("BypassApproval") => "BypassApproval",
        _ => "Disabled",
    }
}

/// Normalizes a JSON array of command/kubectl allowlist patterns.
pub(super) fn normalize_allowlist(raw: Option<&Value>) -> Vec<String> {
    let Some(items) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    let texts = items.iter().filter_map(Value::as_str).map(str::trim);
    let texts = each_once(texts.filter(|text| !text.is_empty()));
    texts.into_iter().map(str::to_string).collect()
}

/// Computes `aiSettingsSource` (`"agent_configuration"` | `"agent_defaults"` | `"oneuptime"`),
/// matching `AgentAiSettings.getAiSettingsSource`.
pub(super) fn compute_ai_settings_source(
    posture: Option<&Value>,
    has_configured_at: bool,
) -> &'static str {
    let Some(ai_settings) = posture
        .and_then(Value::as_object)
        .and_then(|p| p.get("aiSettings"))
        .and_then(Value::as_object)
    else {
        return "oneuptime";
    };
    let source = ai_settings
        .get("source")
        .and_then(Value::as_str)
        .unwrap_or("");
    match source {
        "configuration" | "agent_configuration" => "agent_configuration",
        "defaults" | "agent_defaults" => {
            if has_configured_at {
                "oneuptime"
            } else {
                "agent_defaults"
            }
        }
        _ => {
            if ai_settings.contains_key("investigation") || ai_settings.contains_key("fixes") {
                "agent_configuration"
            } else {
                "oneuptime"
            }
        }
    }
}

/// Whether `name` is a legacy `kubernetes-agent/<cluster>` Runner name.
pub(super) fn is_kubernetes_agent_runner_name(name: Option<&str>) -> bool {
    name.map(|n| {
        n.trim()
            .to_ascii_lowercase()
            .starts_with(KUBERNETES_AGENT_RUNNER_NAME_PREFIX)
    })
    .unwrap_or(false)
}

/// Extracts `hostInfo.kubernetes` posture for a legacy in-cluster Runner (stripping `aiSettings`).
pub(super) fn parse_k8s_runner_posture(host_info: Option<&Value>) -> Option<Value> {
    let raw = host_info?.as_object()?.get("kubernetes")?;
    let mut obj = parse_k8s_agent_posture(Some(raw))?.as_object()?.clone();
    obj.remove("aiSettings");
    Some(Value::Object(obj))
}

/// Parses a `KubernetesAiAgent.posture` JSON object with fail-closed validation.
pub(super) fn parse_k8s_agent_posture(raw: Option<&Value>) -> Option<Value> {
    let obj = raw?.as_object()?;
    let mut out = Map::new();
    if let Some(cid) = obj.get("clusterIdentifier").and_then(Value::as_str) {
        out.insert("clusterIdentifier".to_string(), json!(cid));
    }
    out.insert(
        "inCluster".to_string(),
        json!(obj.get("inCluster").and_then(Value::as_bool) == Some(true)),
    );
    out.insert(
        "allowWrites".to_string(),
        json!(obj.get("allowWrites").and_then(Value::as_bool) == Some(true)),
    );
    if let Some(v) = obj.get("kubectlVersion").and_then(Value::as_str) {
        out.insert("kubectlVersion".to_string(), json!(v));
    }
    if let Some(v) = obj.get("agentChartVersion").and_then(Value::as_str) {
        out.insert("agentChartVersion".to_string(), json!(v));
    }
    if let Some(arr) = obj.get("writeNamespaces").and_then(Value::as_array) {
        let ns: Vec<Value> = arr
            .iter()
            .filter_map(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| json!(s))
            .collect();
        out.insert("writeNamespaces".to_string(), Value::Array(ns));
    }
    if let Some(v) = obj
        .get("podNamespace")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        out.insert("podNamespace".to_string(), json!(v));
    }
    if let Some(v) = obj.get("allowNodeOperations").and_then(Value::as_bool) {
        out.insert("allowNodeOperations".to_string(), json!(v));
    }
    if let Some(settings) = obj.get("aiSettings").filter(|v| v.is_object()) {
        out.insert("aiSettings".to_string(), settings.clone());
    }
    Some(Value::Object(out))
}

/// Whether `posture` reports `inCluster: true` for `cluster_identifier` (case-insensitive).
pub(super) fn is_in_cluster_posture_for_cluster(
    posture: Option<&Value>,
    cluster_identifier: Option<&str>,
) -> bool {
    let Some(obj) = posture.and_then(Value::as_object) else {
        return false;
    };
    if obj.get("inCluster").and_then(Value::as_bool) != Some(true) {
        return false;
    }
    let reported = obj
        .get("clusterIdentifier")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let expected = cluster_identifier
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    !reported.is_empty() && !expected.is_empty() && reported == expected
}

/// Parses a `ResourceAiAgent.posture` JSON object with fail-closed validation.
pub(super) fn parse_resource_agent_posture(raw: Option<&Value>) -> Option<Value> {
    let obj = raw?.as_object()?;
    let rtype = obj
        .get("resourceType")
        .and_then(Value::as_str)
        .and_then(AiResourceKind::parse)?;
    let identifier = obj
        .get("resourceIdentifier")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 256)?;

    let mut out = Map::new();
    out.insert("resourceType".to_string(), json!(rtype.as_str()));
    out.insert("resourceIdentifier".to_string(), json!(identifier));
    out.insert(
        "agentVersion".to_string(),
        obj.get("agentVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    out.insert(
        "allowWrites".to_string(),
        json!(obj.get("allowWrites").and_then(Value::as_bool) == Some(true)),
    );
    out.insert(
        "allowWritesSetting".to_string(),
        obj.get("allowWritesSetting")
            .and_then(Value::as_str)
            .map(|s| json!(s.trim()))
            .unwrap_or(Value::Null),
    );
    if let Some(reason) = obj
        .get("writesOffReason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        out.insert("writesOffReason".to_string(), json!(reason));
    }
    let read_list = |key: &str| -> Vec<Value> {
        obj.get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| json!(s))
                    .collect()
            })
            .unwrap_or_default()
    };
    out.insert(
        "writeTargets".to_string(),
        Value::Array(read_list("writeTargets")),
    );
    out.insert(
        "protectedTargets".to_string(),
        Value::Array(read_list("protectedTargets")),
    );
    out.insert(
        "toolVersion".to_string(),
        obj.get("toolVersion")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    // Kept only when the agent says it: one that does not is not shown as unable to reach it.
    if let Some(reachable) = obj.get("reachable").and_then(Value::as_bool) {
        out.insert("reachable".to_string(), json!(reachable));
    }
    out.insert(
        "reachError".to_string(),
        obj.get("reachError")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| json!(s))
            .unwrap_or(Value::Null),
    );
    if let Some(details) = obj.get("details").and_then(Value::as_object) {
        out.insert("details".to_string(), Value::Object(details.clone()));
    } else {
        out.insert("details".to_string(), json!({}));
    }
    if let Some(reported) = obj.get("reportedAt").and_then(Value::as_str) {
        out.insert("reportedAt".to_string(), json!(reported));
    }
    if let Some(settings) = obj.get("aiSettings").filter(|v| v.is_object()) {
        out.insert("aiSettings".to_string(), settings.clone());
    }
    if let Some(dobs) = obj.get("dataObservability").filter(|v| v.is_object()) {
        out.insert("dataObservability".to_string(), dobs.clone());
    }
    Some(Value::Object(out))
}

/// Parses an AWS management account ID (12 digits) from `CloudConnection.config` when the
/// connection reads an AWS Organization via an IAM role (`CloudOrganizationAgents.ts`).
pub(super) fn aws_org_management_account_id(config: Option<&Value>) -> Option<String> {
    let settings = config?.as_object()?;
    let scope = settings.get("readScope")?.as_str()?.trim();
    if scope != "organization" {
        return None;
    }
    // `getCloudConnectionAuthMethod`: AWS offers `aws-role` (default) and `aws-access-key`.
    let auth_method = match settings.get("authMethod").and_then(Value::as_str) {
        Some("aws-access-key") => "aws-access-key",
        _ => "aws-role",
    };
    if auth_method != "aws-role" {
        return None;
    }
    let role_arn = settings.get("roleArn")?.as_str()?.trim();
    role_arn_account_id(role_arn)
}

/// Extracts the 12-digit AWS account ID from `arn:aws:iam::<12-digits>:role/...`.
pub(super) fn role_arn_account_id(role_arn: &str) -> Option<String> {
    let parts: Vec<&str> = role_arn.split(':').collect();
    if parts.len() < 6 {
        return None;
    }
    let account = parts[4];
    if parts[0] == "arn"
        && parts[2] == "iam"
        && account.len() == 12
        && account.bytes().all(|b| b.is_ascii_digit())
        && parts[5].starts_with("role/")
    {
        Some(account.to_string())
    } else {
        None
    }
}

/// Splits a static test command line into `(program, args)` for `ResourceCommandJobPayload`.
pub(super) fn split_command_argv(command: &str) -> (String, Vec<String>) {
    let mut parts = command.split_whitespace();
    let program = parts.next().unwrap_or_default().to_string();
    let args = parts.map(str::to_string).collect();
    (program, args)
}

/// Reads an optional `ONEUPTIME_WRITE_PATH:<state>` header from `cloud whoami` output and strips
/// that machine-readable header line from what the UI renders.
pub(super) fn parse_cloud_write_path_output(raw_output: &str) -> (Option<String>, String) {
    let Some(first_line) = raw_output.lines().next() else {
        return (None, String::new());
    };
    let Some(rest) = first_line.strip_prefix(CLOUD_WRITE_PATH_PREFIX) else {
        return (None, raw_output.to_string());
    };
    let cleaned = raw_output
        .split_once('\n')
        .map(|(_, tail)| tail.to_string())
        .unwrap_or_default();
    let token = rest.trim();
    let problem = match token {
        "unusable:unreadable-setting" | "unreadable-setting" => {
            Some("unreadable-setting".to_string())
        }
        "unusable:another-account" | "another-account" => Some("another-account".to_string()),
        "unusable:cannot-sign-in" | "cannot-sign-in" => Some("cannot-sign-in".to_string()),
        _ => None,
    };
    (problem, cleaned)
}

/// Builds the amber warning message when a Cloud AI agent's read path works but its write path
/// fails (`ResourceAiAccessAPI.getAccessTestWritePathMessage`).
pub(super) fn cloud_write_path_message(
    kind: AiResourceKind,
    problem: &str,
    agent_name: &str,
) -> String {
    let (write_path, _, account) =
        kind.cloud_write_path_meta()
            .unwrap_or(("write role", "", "account"));
    let rerun = "Run its setup command again from Change on this page";
    match problem {
        "unreadable-setting" => format!(
            "The {agent_name} reads this {account}, but it makes no change: the {write_path} it is set up with is not one it can use. {rerun}, which sets it. The output below says what is wrong."
        ),
        "another-account" => format!(
            "The {agent_name} reads this {account}, but it makes no change: its {write_path} belongs to another {account}. {rerun}, in this {account}. The output below says which."
        ),
        _ => {
            let fix = match kind {
                AiResourceKind::AwsAccount => {
                    "it makes the write role and lets the agent's own role assume it"
                }
                AiResourceKind::AzureSubscription => {
                    "it makes the write identity and attaches it where the agent runs"
                }
                AiResourceKind::GoogleCloudProject => {
                    "it makes the write service account and lets the agent's own service account ask for its token. A grant made a few minutes ago can still be on its way"
                }
                _ => "it makes what changes run as",
            };
            format!(
                "The {agent_name} reads this {account}, but every change will fail: it could not sign in as its {write_path}. {rerun}: {fix}. The output below says what the cloud answered."
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{normalize_allowlist, split_command_argv, AiResourceKind};
    use ou_resource_policy::{evaluate_argv, AiResourceType, ResourceCommandTier};

    /// An agent refuses a command that its policy reads in other words than it was sent, and one
    /// that changes something (#17689).
    #[test]
    fn a_connection_is_tested_with_commands_the_agents_run() -> Result<(), String> {
        for kind in [
            AiResourceKind::DockerHost,
            AiResourceKind::PodmanHost,
            AiResourceKind::DockerSwarmCluster,
            AiResourceKind::ProxmoxCluster,
            AiResourceKind::VMwareVCenter,
            AiResourceKind::CephCluster,
            AiResourceKind::DatabaseServer,
            AiResourceKind::Host,
            AiResourceKind::AwsAccount,
            AiResourceKind::AzureSubscription,
            AiResourceKind::GoogleCloudProject,
            AiResourceKind::OpenStackCloud,
            AiResourceKind::XcpNgPool,
        ] {
            let resource = AiResourceType::from_wire_name(kind.as_str())
                .ok_or_else(|| format!("no resource {}", kind.as_str()))?;
            for command in kind.test_commands() {
                let (program, args) = split_command_argv(command);
                let mut argv = vec![program.clone()];
                argv.extend(args.iter().cloned());
                let read = evaluate_argv(resource, &argv);
                assert_eq!(
                    read.tier,
                    ResourceCommandTier::Read,
                    "{command}: {}",
                    read.reason
                );
                assert_eq!((read.program, read.args), (program, args), "{command}");
            }
        }
        Ok(())
    }

    #[test]
    fn many_allowed_commands_are_read_in_a_time_in_line_with_their_number() {
        let commands = ou_testkit::very_many_ids();
        let twice =
            serde_json::json!([commands.as_slice(), &[format!(" {} ", commands[0])]].concat());
        assert_eq!(normalize_allowlist(Some(&twice)), commands);
    }
}
