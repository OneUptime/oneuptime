//! Unified Resource AI & Host AI agent collector, `PrepareGuard`,
//! resource command policy for all 13 `AiResourceType` variants, Proxmox
//! guest power-task OTLP poller, and Data Observability poll/result loop.
//!
//! Replaces `agents/ResourceAIAgent` and `agents/HostAIAgent`.

use crate::config::{resolve_ingestion_key, resolved_agent_version, ConfigError};
use crate::data_observability::{
    data_observability_posture, report_target, resolve_data_observability_settings,
    DataObservabilitySettings, FIRST_ROUND_DELAY,
};
use crate::database_identity::{resolve_database_identity, DatabaseIdentity};
use crate::framework::{build_http_client_with_proxy, AgentError, Collector, CollectorContext};
use crate::otlp::OtlpExporter;
use crate::proxmox::{parse_pve_candidates, ProxmoxClient, ProxmoxClientConfig};
use crate::redact::is_credential_key;
use crate::spawn_sandbox::{self, JobPaths, SandboxCapture, SandboxRequest, DEFAULT_SPAWN_PATH};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_command_redaction::redact_resource_command_output;
use ou_config::EnvSource;
use ou_database_agent::reader::collect_database;
use ou_database_agent::work::{
    read_database_agent_work_list, DatabaseAgentReport, DatabaseAgentWork,
    DATABASE_AGENT_RESULT_ROUTE, DATABASE_AGENT_WORK_ROUTE,
};
use parking_lot::RwLock;
use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{watch, Semaphore};
use tracing::{debug, info, warn};

mod agent;
mod before_change;
mod client_and_proxmox;
mod executor;

pub use client_and_proxmox::*;
pub use executor::*;

/// What a resource AI agent serves and what it may run there: Node's resource command policy
/// (`ou-resource-policy`), whose types and tokenizer every part of the agent shares.
use ou_resource_policy::proxmox::{ProxmoxApiMethod, ProxmoxOutputFormat};
pub use ou_resource_policy::{
    evaluate_for_auto_execution, get_privilege_escalation_refusal, glob_matches_target,
    render_resource_display_command, tokenize_resource_command, AiResourceType, AiResourceTypeInfo,
    ResourceCommandPolicyResult, ResourceCommandTier, MAX_COMMAND_LENGTH_CHARS,
    MAX_RESOURCE_COMMAND_TOKENS,
};

/// RFC 3986 unreserved characters (matching JS `encodeURIComponent`) for URL path/query values.
const PATH_SEGMENT_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

/// Maximum output bytes returned from any command execution (1 MiB).
pub const MAX_RESOURCE_OUTPUT_BYTES: usize = 1_000_000;

/// The most entries a write or protected target list may hold (`MAX_POSTURE_LIST_ENTRIES`): the
/// posture carries both lists, and OneUptime reads a longer one as malformed.
pub const MAX_POSTURE_LIST_ENTRIES: usize = 64;

/// The longest a target entry may be, in UTF-16 units (`MAX_POSTURE_STRING_LENGTH`).
pub const MAX_POSTURE_STRING_LENGTH: usize = 256;

/// Where OneUptime AI's changes may land (`RESOURCE_AI_WRITE_TARGETS_ENV`).
pub const WRITE_TARGETS_ENV: &str = "ONEUPTIME_AI_WRITE_TARGETS";

/// What OneUptime AI never changes (`PROTECTED_TARGETS_ENV`).
pub const PROTECTED_TARGETS_ENV: &str = "ONEUPTIME_AI_PROTECTED_TARGETS";

/// An OpenStack AI agent's credential for changes, never the one it reads with
/// (`RESOURCE_AI_OPENSTACK_WRITE_CREDENTIAL_ID_ENV` / `_SECRET_ENV`).
pub const OPENSTACK_WRITE_CREDENTIAL_ID_ENV: &str =
    "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_ID";
pub const OPENSTACK_WRITE_CREDENTIAL_SECRET_ENV: &str =
    "ONEUPTIME_AI_OPENSTACK_WRITE_APPLICATION_CREDENTIAL_SECRET";

/// An XCP-ng AI agent's Xen Orchestra tokens: every read uses the first, a fix only the second
/// (`RESOURCE_AI_XO_READ_TOKEN_ENV`, `RESOURCE_AI_XO_WRITE_TOKEN_ENV`).
pub const XO_READ_TOKEN_ENV: &str = "ONEUPTIME_AI_XO_READ_TOKEN";
pub const XO_WRITE_TOKEN_ENV: &str = "ONEUPTIME_AI_XO_WRITE_TOKEN";

/// Window (seconds) for attributing a local `root@pam` Proxmox stop to HA.
pub const PROXMOX_HA_REQUEST_WINDOW_SECONDS: i64 = 600;

/// Maximum stopped guests inspected per Proxmox guest power-task poll round.
pub const PROXMOX_MAX_GUESTS_PER_ROUND: usize = 100;

/// Maximum concurrent `/nodes/{node}/tasks` queries per poll round.
pub const PROXMOX_TASK_CONCURRENCY: usize = 4;

/// Default Data Observability backoff when server reports `api_missing`.
pub const DATA_OBS_API_MISSING_BACKOFF: Duration = Duration::from_secs(300);

/// How long a report of thousands of tables may take to send.
pub const DATA_OBSERVABILITY_REPORT_TIMEOUT: Duration = Duration::from_secs(120);

/// Allowed job origins for resource AI command execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunnerJobOrigin {
    AiInvestigation,
    AiRemediation,
    AiDryRun,
    Other(String),
}

impl RunnerJobOrigin {
    pub fn parse(raw: &str) -> Self {
        match raw {
            "AiInvestigation" => Self::AiInvestigation,
            "AiRemediation" => Self::AiRemediation,
            "AiDryRun" => Self::AiDryRun,
            other => Self::Other(other.to_string()),
        }
    }

    pub fn is_ai_command_origin(&self) -> bool {
        matches!(
            self,
            Self::AiInvestigation | Self::AiRemediation | Self::AiDryRun
        )
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::AiInvestigation => "AiInvestigation",
            Self::AiRemediation => "AiRemediation",
            Self::AiDryRun => "AiDryRun",
            Self::Other(s) => s.as_str(),
        }
    }
}

/// Evaluate an argv against the resource-type command policy (total & fail-closed): every type
/// is judged by Node's own policy for it (`ou_resource_policy`), exactly as Node's agent judged it.
pub fn evaluate_resource_argv(
    resource_type: AiResourceType,
    argv: &[String],
) -> ResourceCommandPolicyResult {
    ou_resource_policy::evaluate_argv(resource_type, argv)
}

/// Merge configured and executor-discovered protected targets without duplicates.
pub fn merge_targets(lists: &[&[String]]) -> Vec<String> {
    let mut merged = Vec::new();
    for list in lists {
        for entry in *list {
            let trimmed = entry.trim();
            if !trimmed.is_empty() && !merged.iter().any(|e| e == trimmed) {
                merged.push(trimmed.to_string());
            }
        }
    }
    merged
}

/// Both non-blank and equal ignoring case and outer whitespace.
pub fn is_same_resource_identifier(left: Option<&str>, right: Option<&str>) -> bool {
    let a = left.map(str::trim).unwrap_or("").to_ascii_lowercase();
    let b = right.map(str::trim).unwrap_or("").to_ascii_lowercase();
    !a.is_empty() && a == b
}

/// Refusal prefix matching `PrepareGuard.ts`.
pub fn refusal_prefix(resource_type: Option<AiResourceType>) -> String {
    let name = resource_type
        .map(|rt| rt.info().agent_display_name)
        .unwrap_or("resource AI agent");
    format!("Refused by the {name}")
}

/// Default interval for Proxmox stopped-guest power task polling (5 minutes, matching Node).
pub const DEFAULT_PROXMOX_GUEST_TASKS_INTERVAL_SECS: u64 = 300;

/// Minimum allowed interval for Proxmox stopped-guest power task polling (60s).
pub const MIN_PROXMOX_GUEST_TASKS_INTERVAL_SECS: u64 = 60;

/// Default Data Observability work polling interval (60s, matching Node).
pub const DEFAULT_DATA_OBSERVABILITY_POLL_INTERVAL: Duration = Duration::from_secs(60);

/// Maximum claim long-poll wait seconds (25s, matching Node & nginx timeouts).
pub const MAX_RESOURCE_CLAIM_WAIT_SECONDS: u64 = 25;

/// The image a resource AI agent runs in, as the operator pulls it.
pub(crate) const RESOURCE_AI_AGENT_IMAGE: &str = "oneuptime/resource-ai-agent";

/// Default in-flight job lease renewal interval (10s for a 30s lease).
pub const DEFAULT_RESOURCE_JOB_HEARTBEAT_INTERVAL: Duration = Duration::from_secs(10);

/// Agent configuration governing `PrepareGuard` and `/resource-ai-agent-ingest`.
#[derive(Debug, Clone)]
pub struct ResourceAiConfig {
    pub oneuptime_url: String,
    pub ingestion_key: String,
    pub resource_type: Option<AiResourceType>,
    pub resource_identifier: String,
    pub agent_id: String,
    pub agent_version: String,
    pub allow_writes: bool,
    pub allow_writes_setting: Option<String>,
    pub writes_off_by_fixes: bool,
    pub writes_off_reason: Option<String>,
    pub write_targets: Vec<String>,
    pub protected_targets: Vec<String>,
    pub poll_interval: Duration,
    pub heartbeat_interval: Duration,
    pub claim_wait_seconds: u64,
    pub command_timeout: Duration,
    pub proxmox_guest_tasks_enabled: bool,
    pub proxmox_guest_tasks_interval: Duration,
    /// Whether, and with which logins, a Database Agent reads its databases for Data
    /// Observability (`ONEUPTIME_DATA_OBSERVABILITY`).
    pub data_observability: DataObservabilitySettings,
    /// The id of the row in OneUptime the agent was given (`DATABASE_SERVER_ID`), and what its
    /// environment says of the database it serves.
    pub database: DatabaseIdentity,
    /// The id in OneUptime of the cloud account the agent's setup command was written for.
    pub cloud_account_id: Option<String>,
    /// What its configuration lets OneUptime AI do on the resource, defaults included.
    pub ai_settings: AgentAiSettings,
    /// Why the resource this agent serves is not one it can serve as configured: it registers as
    /// nothing until this is fixed (an XCP-ng pool named by anything but its UUID, a cloud account
    /// by anything but the id its cloud gives it).
    pub identity_problem: Option<String>,
}

/// What an agent's configuration lets OneUptime AI do (Node's `AgentAiSettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentAiSettings {
    /// AI may run read-only commands while it investigates.
    pub investigation: bool,
    /// How much a fix may do on its own.
    pub fixes: AgentAiFixesMode,
    /// Whether the configuration names at least one of the two settings: otherwise these are the
    /// agent's defaults.
    pub is_configured: bool,
}

/// How much OneUptime AI's fixes may do on their own (`AgentAiFixesMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum AgentAiFixesMode {
    /// None.
    Disabled,
    /// Each one a person approves.
    RequireApproval,
    /// Those the project's rules allow.
    Automatic,
    /// Every one.
    BypassApproval,
}

impl AgentAiFixesMode {
    /// `parseAgentAiFixesSetting`: `ask-for-approval`, `Ask for approval` and
    /// `RequireApproval` read alike.
    fn parse(value: &str) -> Option<Self> {
        match squash_setting(value).as_str() {
            "off" | "disabled" => Some(Self::Disabled),
            "askforapproval" | "requireapproval" => Some(Self::RequireApproval),
            "automatic" => Some(Self::Automatic),
            "bypassapproval" => Some(Self::BypassApproval),
            _ => None,
        }
    }

    /// How a configuration writes it (`AGENT_AI_FIXES_SETTING_VALUES`).
    const fn setting(self) -> &'static str {
        match self {
            Self::Disabled => "off",
            Self::RequireApproval => "ask-for-approval",
            Self::Automatic => "automatic",
            Self::BypassApproval => "bypass-approval",
        }
    }
}

/// What an agent makes of its AI settings (`ResolvedAgentAiSettings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAiSettings {
    /// What it reports, defaults included.
    pub settings: AgentAiSettings,
    /// Whether it runs changes: when its write switch is on, and never while its configuration
    /// turns fixes off.
    pub allow_writes: bool,
    /// What is worth saying once, as it starts.
    pub warnings: Vec<String>,
}

/// A setting without what its spelling may vary in: case, spaces, dashes and underscores.
fn squash_setting(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect()
}

/// `resolveAgentAiSettings`: what `ONEUPTIME_AI_INVESTIGATION` and `ONEUPTIME_AI_FIXES` allow,
/// with `write_switch` what the agent's write switch, called `write_switch_name`, says. One it
/// cannot read allows nothing.
pub fn resolve_agent_ai_settings(
    env: &EnvSource,
    write_switch: bool,
    write_switch_name: &str,
) -> ResolvedAiSettings {
    let mut warnings = Vec::new();
    let investigation = env.get_non_empty("ONEUPTIME_AI_INVESTIGATION");
    let fixes = env.get_non_empty("ONEUPTIME_AI_FIXES");
    let is_configured = investigation.is_some() || fixes.is_some();
    let investigation = match investigation {
        None => true,
        Some(value) => match squash_setting(&value).as_str() {
            "true" => true,
            "false" => false,
            _ => {
                warnings.push(format!("ONEUPTIME_AI_INVESTIGATION=\"{value}\" is not \"true\" or \"false\", so AI investigation stays off. Set it to \"true\" or \"false\"."));
                false
            }
        },
    };
    let fixes = match fixes {
        None if write_switch => AgentAiFixesMode::RequireApproval,
        None => AgentAiFixesMode::Disabled,
        Some(value) => {
            let fixes = AgentAiFixesMode::parse(&value).unwrap_or_else(|| {
                warnings.push(format!("ONEUPTIME_AI_FIXES=\"{value}\" is not one of off, ask-for-approval, automatic, bypass-approval, so AI fixes stay off."));
                AgentAiFixesMode::Disabled
            });
            match (fixes, write_switch) {
                (AgentAiFixesMode::Disabled, true) => warnings.push(format!(
                    "{write_switch_name}=true, but AI fixes are off (ONEUPTIME_AI_FIXES): the agent stays read-only."
                )),
                (AgentAiFixesMode::Disabled, false) | (_, true) => {}
                (_, false) => warnings.push(format!(
                    "ONEUPTIME_AI_FIXES={}, but {write_switch_name} is not \"true\": the agent stays read-only, so no fix can run. Set {write_switch_name}=true as well.",
                    fixes.setting()
                )),
            }
            fixes
        }
    };
    ResolvedAiSettings {
        settings: AgentAiSettings {
            investigation,
            fixes,
            is_configured,
        },
        allow_writes: write_switch && fixes != AgentAiFixesMode::Disabled,
        warnings,
    }
}

/// Resolves the resource AI agent key, accepting `ONEUPTIME_AI_AGENT_KEY`,
/// telemetry ingestion keys, and `ONEUPTIME_SERVICE_TOKEN` (including `ouca_` cloud keys).
pub fn resolve_resource_ai_agent_key(env: &EnvSource) -> Option<String> {
    env.get_non_empty("ONEUPTIME_AI_AGENT_KEY")
        .or_else(|| resolve_ingestion_key(env))
        .or_else(|| env.get_non_empty("ONEUPTIME_SERVICE_TOKEN"))
}

/// An XCP-ng pool's identity (Node's `resolveXcpNgPoolIdentity`): its XAPI UUID, in lower case,
/// from `ONEUPTIME_AI_AGENT_RESOURCE_NAME` or `XCP_NG_POOL_ID`. Unset is no problem: the agent
/// asks Xen Orchestra for the one pool it manages when it starts. A name is a problem, never
/// looked up: pools are matched by UUID, and a name would make a pool of its own.
pub fn resolve_xcp_ng_pool_identity(env: &EnvSource) -> (String, Option<String>) {
    let named = [
        "ONEUPTIME_AI_AGENT_RESOURCE_NAME",
        "RESOURCE_IDENTIFIER",
        crate::xcp_ng_ai::XCP_NG_POOL_ID_ENV,
    ]
    .into_iter()
    .find_map(|name| env.get_non_empty(name).map(|value| (name, value)));
    let Some((source, value)) = named else {
        return (String::new(), None);
    };
    let groups: Vec<&str> = value.split('-').collect();
    let is_uuid = groups.len() == 5
        && groups
            .iter()
            .zip([8usize, 4, 4, 4, 12])
            .all(|(group, length)| {
                group.len() == length && group.chars().all(|c| c.is_ascii_hexdigit())
            });
    if is_uuid {
        return (value.to_lowercase(), None);
    }
    (
        String::new(),
        Some(format!(
            "{source}=\"{}\" is not a pool's UUID. Set it to the XAPI UUID of the pool this agent serves (on the pool's Settings in OneUptime, or in Xen Orchestra), or leave it unset when Xen Orchestra manages one pool: the agent then asks Xen Orchestra which.",
            utf16_prefix(&value, 64)
        )),
    )
}

fn resolve_resource_identifier(env: &EnvSource, resource_type: Option<AiResourceType>) -> String {
    if let Some(v) = env
        .get_non_empty("ONEUPTIME_AI_AGENT_RESOURCE_NAME")
        .or_else(|| env.get_non_empty("RESOURCE_IDENTIFIER"))
    {
        return v;
    }
    let type_specific = match resource_type {
        Some(AiResourceType::Host) => env
            .get_non_empty("HOST_NAME")
            .or_else(|| env.get_non_empty("ONEUPTIME_HOST_NAME")),
        Some(AiResourceType::DockerHost) => env.get_non_empty("DOCKER_HOST_NAME"),
        Some(AiResourceType::PodmanHost) => env.get_non_empty("PODMAN_HOST_NAME"),
        Some(AiResourceType::DockerSwarmCluster) => env.get_non_empty("DOCKER_SWARM_CLUSTER_NAME"),
        Some(AiResourceType::ProxmoxCluster) => env.get_non_empty("PROXMOX_CLUSTER_NAME"),
        Some(AiResourceType::VMwareVCenter) => env
            .get_non_empty("VMWARE_VCENTER_NAME")
            .or_else(|| env.get_non_empty("VCENTER_NAME")),
        Some(AiResourceType::CephCluster) => env.get_non_empty("CEPH_CLUSTER_NAME"),
        Some(AiResourceType::DatabaseServer) => resolve_database_identity(env, None)
            .identifier
            .or_else(|| env.get_non_empty("DATABASE_SERVER_NAME"))
            .or_else(|| env.get_non_empty("DATABASE_SERVER_IDENTIFIER"))
            .or_else(|| env.get_non_empty("DATABASE_SERVER_HOST")),
        Some(AiResourceType::OpenStackCloud) => env
            .get_non_empty("OPENSTACK_CLOUD_NAME")
            .or_else(|| env.get_non_empty("OS_CLOUD")),
        // The last four are named by what they run on ([`ResourceAiConfig::from_env`]).
        None
        | Some(
            AiResourceType::AwsAccount
            | AiResourceType::AzureSubscription
            | AiResourceType::GoogleCloudProject
            | AiResourceType::XcpNgPool,
        ) => None,
    };
    if resource_type == Some(AiResourceType::Host) {
        // The host itself says what it is called when no setting does
        // ([`crate::host_ai::await_hostname`]).
        return type_specific.unwrap_or_default();
    }
    type_specific
        .or_else(|| env.get_non_empty("HOST_NAME"))
        .or_else(|| env.get_non_empty("DOCKER_HOST_NAME"))
        .or_else(|| env.get_non_empty("PODMAN_HOST_NAME"))
        .or_else(|| env.get_non_empty("DOCKER_SWARM_CLUSTER_NAME"))
        .or_else(|| env.get_non_empty("PROXMOX_CLUSTER_NAME"))
        .or_else(|| env.get_non_empty("VMWARE_VCENTER_NAME"))
        .or_else(|| env.get_non_empty("CEPH_CLUSTER_NAME"))
        .or_else(|| env.get_non_empty("DATABASE_SERVER_NAME"))
        .or_else(|| env.get_non_empty("AWS_ACCOUNT_ID"))
        .or_else(|| env.get_non_empty("AZURE_SUBSCRIPTION_ID"))
        .or_else(|| env.get_non_empty("GOOGLE_CLOUD_PROJECT"))
        .or_else(|| env.get_non_empty("XCP_NG_POOL_ID"))
        .or_else(|| env.get_non_empty("OPENSTACK_CLOUD_NAME"))
        .or_else(|| env.get_non_empty("HOSTNAME"))
        .unwrap_or_else(|| "default-resource".to_string())
}

impl ResourceAiConfig {
    /// Load Resource AI agent settings from environment variables (reading Node names first,
    /// keeping legacy Rust names as aliases).
    pub fn from_env(env: &EnvSource, default_type: Option<AiResourceType>) -> Self {
        let oneuptime_url = env
            .get_non_empty("ONEUPTIME_URL")
            .unwrap_or_else(|| "https://oneuptime.com".to_string());
        let ingestion_key = resolve_resource_ai_agent_key(env).unwrap_or_default();
        let resource_type = env
            .get_non_empty("ONEUPTIME_AI_AGENT_RESOURCE_TYPE")
            .or_else(|| env.get_non_empty("ONEUPTIME_RESOURCE_TYPE"))
            .or_else(|| env.get_non_empty("RESOURCE_TYPE"))
            .and_then(|v| AiResourceType::parse(&v))
            .or(default_type);
        let is_cloud = resource_type.is_some_and(AiResourceType::is_cloud);
        let (resource_identifier, identity_problem) = match resource_type {
            Some(AiResourceType::XcpNgPool) => resolve_xcp_ng_pool_identity(env),
            Some(kind) if is_cloud => crate::cloud_ai::identity::named_account(env, kind),
            _ => (resolve_resource_identifier(env, resource_type), None),
        };
        let cloud_account_id = is_cloud
            .then(|| crate::cloud_ai::identity::set_up_for(env))
            .flatten();
        let agent_id = env
            .get_non_empty("ONEUPTIME_AGENT_ID")
            .unwrap_or_else(|| format!("ou-resource-ai-{resource_identifier}"));

        let allow_writes_setting = env.get_non_empty("ONEUPTIME_AI_ALLOW_WRITES");
        // Only `true` turns changes on, as Node's `parseSwitch` reads the switch; any other value
        // leaves them off, and is said (`describeUnrecognisedSwitch`).
        let write_switch = allow_writes_setting
            .as_deref()
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"));
        if let Some(value) = allow_writes_setting.as_deref().filter(|v| {
            let read = v.trim().to_ascii_lowercase();
            !read.is_empty() && read != "true" && read != "false"
        }) {
            warn!("ONEUPTIME_AI_ALLOW_WRITES=\"{value}\" is not \"true\" or \"false\", so changes (fixes) stay off. Set it to \"true\" to allow them.");
        }
        let ai = resolve_agent_ai_settings(env, write_switch, "ONEUPTIME_AI_ALLOW_WRITES");
        for warning in &ai.warnings {
            warn!("{warning}");
        }
        let ai_settings = ai.settings;
        let writes_off_by_fixes = ai_settings.fixes == AgentAiFixesMode::Disabled
            && env.get_non_empty("ONEUPTIME_AI_FIXES").is_some();
        let mut allow_writes = ai.allow_writes;

        // Where fixes need a second opt-in, the write switch is not a choice of how they run:
        // with this agent's AI settings in its .env, only naming a mode there can be that choice.
        let fix_mode_chosen = env.get_non_empty("ONEUPTIME_AI_FIXES").is_some();
        let fixes_wait_for_a_choice =
            resource_type.is_some_and(fixes_need_a_second_opt_in) && !fix_mode_chosen;
        if fixes_wait_for_a_choice && ai_settings.is_configured {
            if write_switch {
                warn!("ONEUPTIME_AI_ALLOW_WRITES=true, but ONEUPTIME_AI_FIXES names no mode and this agent's AI settings are in its .env, so the agent stays read-only until it names one.");
            }
            allow_writes = false;
        }

        let write_targets = parse_target_list(env.get(WRITE_TARGETS_ENV), WRITE_TARGETS_ENV);
        let protected_targets =
            parse_target_list(env.get(PROTECTED_TARGETS_ENV), PROTECTED_TARGETS_ENV);
        // Fail closed, as the server will: it reads a list over the bounds as malformed and
        // treats the agent as read-only.
        for problem in [&write_targets.problem, &protected_targets.problem]
            .into_iter()
            .flatten()
        {
            if allow_writes {
                warn!("{problem} The agent stays read-only until it is fixed.");
            } else {
                warn!("{problem}");
            }
            allow_writes = false;
        }

        // What this kind of agent still needs before it writes, whatever the switch says.
        let mut writes_off_reason: Option<String> = None;
        let needs = resource_type.map_or_else(Vec::new, |resource_type| {
            describe_what_writes_still_need(
                resource_type,
                env,
                &write_targets.targets,
                &protected_targets.targets,
            )
        });
        for need in needs {
            if allow_writes {
                warn!("{need} The agent stays read-only until it is fixed.");
            } else {
                warn!("{need}");
            }
            writes_off_reason.get_or_insert(need);
            allow_writes = false;
        }
        // Said only where the switch and the AI settings would otherwise let it write.
        if !(write_switch && !writes_off_by_fixes) {
            writes_off_reason = None;
        }
        let write_targets = write_targets.targets;
        let protected_targets = protected_targets.targets;

        let poll_interval = env
            .get_non_empty("ONEUPTIME_AI_AGENT_POLL_INTERVAL_MS")
            .and_then(|v| v.parse::<u64>().ok())
            .map(|ms| Duration::from_millis(ms.max(1000)))
            .unwrap_or_else(|| {
                Duration::from_secs(
                    env.get_non_empty("RESOURCE_AI_POLL_INTERVAL_SECONDS")
                        .and_then(|v| v.parse::<u64>().ok())
                        .map_or(3, |seconds| seconds.max(1)),
                )
            });
        let heartbeat_interval = env
            .get_non_empty("ONEUPTIME_AI_AGENT_HEARTBEAT_INTERVAL_MS")
            .and_then(|v| v.parse::<u64>().ok())
            .map(|ms| Duration::from_millis(ms.max(5000)))
            .unwrap_or(Duration::from_secs(30));
        let claim_wait_seconds = env
            .get_non_empty("ONEUPTIME_AI_AGENT_CLAIM_WAIT_SECONDS")
            .or_else(|| env.get_non_empty("RESOURCE_AI_CLAIM_WAIT_SECONDS"))
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(MAX_RESOURCE_CLAIM_WAIT_SECONDS)
            .min(MAX_RESOURCE_CLAIM_WAIT_SECONDS);

        // Proxmox guest power tasks: enabled by default on ProxmoxCluster (300s interval, min 60s, 0 = off),
        // also honoring legacy PROXMOX_GUEST_TASKS_ENABLED=true|false.
        let pve_interval_raw = env
            .get_non_empty("ONEUPTIME_PROXMOX_GUEST_TASKS_INTERVAL_SECONDS")
            .and_then(|v| v.parse::<u64>().ok());
        let pve_explicit_flag = env.get_non_empty("PROXMOX_GUEST_TASKS_ENABLED");
        let proxmox_guest_tasks_enabled = match (pve_interval_raw, pve_explicit_flag.as_deref()) {
            (Some(0), _) => false,
            (Some(_), _) => true,
            (None, Some(v)) => v.eq_ignore_ascii_case("true") || v == "1",
            (None, None) => resource_type == Some(AiResourceType::ProxmoxCluster),
        };
        let proxmox_guest_tasks_interval = Duration::from_secs(
            pve_interval_raw
                .filter(|&s| s > 0)
                .map_or(DEFAULT_PROXMOX_GUEST_TASKS_INTERVAL_SECS, |s| {
                    s.max(MIN_PROXMOX_GUEST_TASKS_INTERVAL_SECS)
                }),
        );

        // Only a Database Agent reads databases for Data Observability.
        let data_observability = if resource_type == Some(AiResourceType::DatabaseServer) {
            resolve_data_observability_settings(env)
        } else {
            resolve_data_observability_settings(&EnvSource::default())
        };

        let database = if resource_type == Some(AiResourceType::DatabaseServer) {
            resolve_database_identity(
                env,
                env.get_non_empty("ONEUPTIME_AI_AGENT_RESOURCE_NAME")
                    .or_else(|| env.get_non_empty("RESOURCE_IDENTIFIER"))
                    .as_deref(),
            )
        } else {
            DatabaseIdentity::default()
        };

        Self {
            oneuptime_url,
            ingestion_key,
            resource_type,
            resource_identifier,
            agent_id,
            agent_version: resolved_agent_version(env),
            allow_writes,
            allow_writes_setting,
            writes_off_by_fixes,
            writes_off_reason,
            write_targets,
            protected_targets,
            poll_interval,
            heartbeat_interval,
            claim_wait_seconds,
            command_timeout: Duration::from_secs(
                env.get_non_empty("RESOURCE_AI_COMMAND_TIMEOUT_SECONDS")
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(30),
            ),
            proxmox_guest_tasks_enabled,
            proxmox_guest_tasks_interval,
            data_observability,
            database,
            cloud_account_id,
            ai_settings,
            identity_problem,
        }
    }

    /// The resource the agent found it serves at start-up (an XCP-ng pool Xen Orchestra named, the
    /// cloud account it runs in), written where everything reads it: its id too, when it was made
    /// from it.
    pub fn adopt_resource_identifier(&mut self, identifier: &str) {
        let derived = format!("ou-resource-ai-{}", self.resource_identifier);
        if self.agent_id == derived {
            self.agent_id = format!("ou-resource-ai-{identifier}");
        }
        self.resource_identifier = identifier.to_string();
    }

    /// Builds the nested `posture` JSON object expected by `/resource-ai-agent-ingest/register`
    /// and `/resource-ai-agent-ingest/heartbeat`.
    pub fn build_posture(&self, protected_targets: &[String]) -> Value {
        let mut posture = json!({
            "resourceType": self.resource_type.map(|rt| rt.info().wire_name),
            "resourceIdentifier": self.resource_identifier,
            "agentVersion": self.agent_version,
            "allowWrites": self.allow_writes,
            "allowWritesSetting": self.allow_writes_setting,
            "writeTargets": self.write_targets,
            "protectedTargets": protected_targets,
            "aiSettings": self.ai_settings,
        });
        if let Some(reason) = &self.writes_off_reason {
            posture["writesOffReason"] = json!(reason);
        }
        if !self.database.details.is_empty() {
            posture["details"] = Value::Object(self.database.details.clone());
        }
        // What a Database Agent says of Data Observability: never a login, never an endpoint.
        if self.resource_type == Some(AiResourceType::DatabaseServer) {
            posture["dataObservability"] =
                serde_json::to_value(data_observability_posture(&self.data_observability))
                    .unwrap_or(Value::Null);
        }
        posture
    }

    /// The posture with what the executor last saw of its resource (Node's `buildPosture`): its
    /// version, whether it answered and why not, its facts - the configuration's identity facts
    /// winning over the executor's - and the targets it protects; and when it was reported.
    /// Without an answer, what the configuration says.
    pub fn build_posture_probed(
        &self,
        protected_targets: &[String],
        probe: Option<&crate::posture::NormalizedProbe>,
        now: chrono::DateTime<chrono::Utc>,
    ) -> Value {
        let protected = match probe {
            Some(probe) => merge_targets(&[protected_targets, &probe.protected_targets]),
            None => protected_targets.to_vec(),
        };
        let within_bounds = protected.len() <= MAX_POSTURE_LIST_ENTRIES
            && self.write_targets.len() <= MAX_POSTURE_LIST_ENTRIES;
        let shown: Vec<String> = protected
            .iter()
            .take(MAX_POSTURE_LIST_ENTRIES)
            .cloned()
            .collect();
        let mut posture = self.build_posture(&shown);
        if !within_bounds {
            posture["allowWrites"] = json!(false);
        }
        posture["reportedAt"] = json!(now.to_rfc3339_opts(chrono::SecondsFormat::Millis, true));
        if let Some(probe) = probe {
            posture["reachable"] = json!(probe.reachable);
            if let Some(version) = &probe.tool_version {
                posture["toolVersion"] = json!(version);
            }
            if let (false, Some(reason)) = (probe.reachable, &probe.reach_error) {
                posture["reachError"] = json!(reason);
            }
            posture["details"] = Value::Object(crate::posture::read_details(
                probe
                    .details
                    .clone()
                    .into_iter()
                    .chain(self.database.details.clone()),
            ));
        }
        posture
    }
}

/// A write or protected target list as Node's `parseTargetList` read it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedTargetList {
    /// The entries: trimmed, without blanks or repeats, case kept (target globs match
    /// case-sensitively).
    pub targets: Vec<String>,
    /// Why the list breaks the posture's bounds (more than [`MAX_POSTURE_LIST_ENTRIES`] entries,
    /// or one longer than [`MAX_POSTURE_STRING_LENGTH`]), or `None`. Such a list is reported,
    /// never silently cut: dropping an entry would change what a write may touch.
    pub problem: Option<String>,
}

/// `parseTargetList`: a comma-separated list of target globs named `name`.
pub fn parse_target_list(value: Option<&str>, name: &str) -> ParsedTargetList {
    let mut targets: Vec<String> = Vec::new();
    let mut too_long: Option<&str> = None;
    for part in value.unwrap_or_default().split(',') {
        let target = ou_resource_policy::core::js_trim(part);
        if target.is_empty() {
            continue;
        }
        if target.encode_utf16().count() > MAX_POSTURE_STRING_LENGTH {
            too_long = too_long.or(Some(target));
            continue;
        }
        if !targets.iter().any(|known| known == target) {
            targets.push(target.to_string());
        }
    }
    let problem = match too_long {
        Some(entry) => Some(format!(
            "{name} has an entry longer than {MAX_POSTURE_STRING_LENGTH} characters (\"{}...\").",
            utf16_prefix(entry, 40)
        )),
        None if targets.len() > MAX_POSTURE_LIST_ENTRIES => Some(format!(
            "{name} has {} entries; at most {MAX_POSTURE_LIST_ENTRIES} are allowed.",
            targets.len()
        )),
        None => None,
    };
    if problem.is_some() {
        targets.truncate(MAX_POSTURE_LIST_ENTRIES);
    }
    ParsedTargetList { targets, problem }
}

/// The first `units` UTF-16 units of `text` (`text.slice(0, units)`), never half a character.
fn utf16_prefix(text: &str, units: usize) -> &str {
    let mut seen = 0;
    for (index, c) in text.char_indices() {
        if seen + c.len_utf16() > units {
            return text.get(..index).unwrap_or_default();
        }
        seen += c.len_utf16();
    }
    text
}

/// The types whose fixes only come on when someone says so twice: the agent's write switch, and
/// a mode that is not Off (`FIXES_NEED_A_SECOND_OPT_IN_AI_RESOURCE_TYPES`).
pub fn fixes_need_a_second_opt_in(resource_type: AiResourceType) -> bool {
    resource_type == AiResourceType::OpenStackCloud
}

/// Why an entry of the write or protected targets means nothing to this type's tool, or `None`
/// (`describeTargetEntryProblem`).
pub fn describe_target_entry_problem(resource_type: AiResourceType, entry: &str) -> Option<String> {
    ou_resource_policy::describe_target_entry_problem(resource_type, entry)
}

/// What an agent of this kind still needs before it may write, each in words an operator can act
/// on (Node's `describeWhatWritesStillNeed`): an entry that can never match reads as protecting
/// something; an OpenStack agent changes things with a credential of its own or not at all; an
/// XCP-ng agent with a Xen Orchestra token of its own, never the read-only one.
pub fn describe_what_writes_still_need(
    resource_type: AiResourceType,
    env: &EnvSource,
    write_targets: &[String],
    protected_targets: &[String],
) -> Vec<String> {
    let mut needs = Vec::new();
    for (name, list) in [
        (WRITE_TARGETS_ENV, write_targets),
        (PROTECTED_TARGETS_ENV, protected_targets),
    ] {
        for entry in list {
            if let Some(problem) = describe_target_entry_problem(resource_type, entry) {
                needs.push(format!("{name}: {problem}"));
            }
        }
    }
    if resource_type == AiResourceType::OpenStackCloud
        && (env
            .get_non_empty(OPENSTACK_WRITE_CREDENTIAL_ID_ENV)
            .is_none()
            || env
                .get_non_empty(OPENSTACK_WRITE_CREDENTIAL_SECRET_ENV)
                .is_none())
    {
        needs.push(format!(
            "Changes use a credential of their own: set {OPENSTACK_WRITE_CREDENTIAL_ID_ENV} and {OPENSTACK_WRITE_CREDENTIAL_SECRET_ENV}."
        ));
    }
    if resource_type == AiResourceType::XcpNgPool {
        // Worded with no colon after a token's name: the output redactor reads "<name>: <value>"
        // with a credential-like name as a secret.
        match env.get_non_empty(XO_WRITE_TOKEN_ENV) {
            None => needs.push(format!(
                "Changes use a Xen Orchestra token of their own, so set {XO_WRITE_TOKEN_ENV} to a token of a user whose role allows the fixes (the XCP-ng Agent's README lists them)."
            )),
            Some(write_token) if Some(&write_token) == env.get_non_empty(XO_READ_TOKEN_ENV).as_ref() => {
                needs.push(format!(
                    "{XO_WRITE_TOKEN_ENV} is the read token, which Xen Orchestra keeps read-only, so set it to a token of another user, whose role allows the fixes."
                ));
            }
            Some(_) => {}
        }
    }
    needs
}

/// Incoming command job request from `/resource-ai-agent-ingest/claim-next-job`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceCommandJob {
    pub job_id: String,
    pub origin: String,
    #[serde(default)]
    pub timeout_in_ms: Option<u64>,
    #[serde(default)]
    pub payload: Value,
}

/// Verified command ready for execution after passing all 7 `PrepareGuard` checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardedCommand {
    pub resource_type: AiResourceType,
    pub program: String,
    pub args: Vec<String>,
    pub argv: Vec<String>,
    pub tier: ResourceCommandTier,
    pub display_command: String,
    pub policy: ResourceCommandPolicyResult,
    pub timeout_in_ms: u64,
}

/// Trust-boundary guard mirroring `agents/ResourceAIAgent/Executors/PrepareGuard.ts`.
#[derive(Debug)]
pub struct PrepareGuard;

impl PrepareGuard {
    /// Explain why a write command would be refused, or `None` if allowed.
    pub fn describe_write_refusal(
        config: &ResourceAiConfig,
        result: &ResourceCommandPolicyResult,
        protected_targets: &[String],
        resource_type: AiResourceType,
    ) -> Option<String> {
        let info = resource_type.info();
        if !config.allow_writes {
            if let Some(reason) = &config.writes_off_reason {
                return Some(format!(
                    "\"{}\" changes the {}, and this agent is read-only until this is fixed: {reason}",
                    result.display_command, info.sentence_name
                ));
            }
            if config.writes_off_by_fixes {
                return Some(format!(
                    "\"{}\" changes the {}, and AI fixes are off in this agent's configuration (ONEUPTIME_AI_FIXES=off). To let OneUptime AI apply fixes, set ONEUPTIME_AI_FIXES=ask-for-approval (or automatic, or bypass-approval) on the agent and restart it.",
                    result.display_command, info.sentence_name
                ));
            }
            let setting = match config.allow_writes_setting.as_deref() {
                Some(s) if !s.trim().is_empty() => format!("ONEUPTIME_AI_ALLOW_WRITES=\"{s}\""),
                _ => "ONEUPTIME_AI_ALLOW_WRITES is not set".to_string(),
            };
            return Some(format!(
                "\"{}\" changes the {}, and this agent is read-only ({setting}). To let OneUptime AI apply fixes, set ONEUPTIME_AI_ALLOW_WRITES=true on the agent and restart it.",
                result.display_command, info.sentence_name
            ));
        }
        if protected_targets.len() > MAX_POSTURE_LIST_ENTRIES {
            return Some(format!(
                "it protects {} targets, more than the {MAX_POSTURE_LIST_ENTRIES} OneUptime accepts, so it runs no changes. Shorten {PROTECTED_TARGETS_ENV}.",
                protected_targets.len()
            ));
        }
        ou_resource_policy::get_write_scope_refusal(
            result,
            config.allow_writes,
            &config.write_targets,
            protected_targets,
            resource_type,
        )
    }

    /// Run all 7 checks plus credential-key refusal on an incoming job.
    pub fn check(
        config: &ResourceAiConfig,
        job: &ResourceCommandJob,
        agent_resource_id: Option<&str>,
        executor_protected_targets: &[String],
    ) -> Result<GuardedCommand, String> {
        let refused = refusal_prefix(config.resource_type);
        let Some(resource_type) = config.resource_type else {
            return Err(format!(
                "{refused}: it has no resource type configured, so it runs nothing."
            ));
        };
        let info = resource_type.info();
        if config.resource_identifier.trim().is_empty() {
            return Err(format!(
                "{refused}: it does not know which {} it serves, so it runs nothing.",
                info.sentence_name
            ));
        }

        let Some(payload) = job.payload.as_object() else {
            return Err(format!("{refused}: the job arrived without a command."));
        };

        // Refuse any job payload carrying unexpected credential-looking keys.
        if let Some(cred_key) = find_credential_key(&job.payload) {
            return Err(format!(
                "{refused}: job payload contains credential field \"{cred_key}\", which the agent never accepts."
            ));
        }

        let origin = RunnerJobOrigin::parse(&job.origin);
        if !origin.is_ai_command_origin() {
            return Err(format!(
                "{refused}: it only runs commands for OneUptime AI investigations and fixes, and this job came from \"{}\".",
                if job.origin.is_empty() {
                    "(unknown)"
                } else {
                    job.origin.as_str()
                }
            ));
        }

        let program = payload
            .get("program")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                format!("{refused}: the job arrived without a command to run (a program and its arguments).")
            })?;

        let args_arr = payload
            .get("args")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                format!("{refused}: the job arrived without a command to run (a program and its arguments).")
            })?;
        let mut args = Vec::with_capacity(args_arr.len());
        for entry in args_arr {
            let Some(s) = entry.as_str() else {
                return Err(format!(
                    "{refused}: the job arrived without a command to run (a program and its arguments)."
                ));
            };
            args.push(s.to_string());
        }

        let payload_type = payload.get("resourceType").and_then(Value::as_str);
        if payload_type != Some(info.wire_name) {
            return Err(format!(
                "{refused}: this command is for another kind of resource (\"{}\"), and this agent serves only its own {}.",
                payload_type.unwrap_or("(not specified)"),
                info.sentence_name
            ));
        }

        let payload_ident = payload.get("resourceIdentifier").and_then(Value::as_str);
        if !is_same_resource_identifier(payload_ident, Some(&config.resource_identifier)) {
            return Err(format!(
                "{refused}: this command is for {} \"{}\", but this agent serves \"{}\". Check {} on the agent installed next to that {}.",
                info.sentence_name,
                payload_ident
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("(not specified)"),
                config.resource_identifier.trim(),
                info.identity_env_vars.join(" / "),
                info.sentence_name
            ));
        }

        if let Some(expected_id) = agent_resource_id.filter(|s| !s.trim().is_empty()) {
            let payload_id = payload.get("resourceId").and_then(Value::as_str);
            if !is_same_resource_identifier(payload_id, Some(expected_id)) {
                return Err(format!(
                    "{refused}: this command is for resource id \"{}\", but this agent is registered for \"{expected_id}\".",
                    payload_id.unwrap_or("(not specified)")
                ));
            }
        }

        if !info.programs.contains(&program) {
            return Err(format!(
                "{refused}: \"{program}\" is not a program the {} runs (it runs {}).",
                info.agent_display_name,
                info.programs.join(", ")
            ));
        }

        let mut argv = Vec::with_capacity(args.len() + 1);
        argv.push(program.to_string());
        argv.extend(args.iter().cloned());

        // The policy reads `program`/`args` straight from this argv, so it cannot
        // disagree with the job about which command runs.
        let policy = evaluate_resource_argv(resource_type, &argv);
        if policy.tier == ResourceCommandTier::Denied {
            return Err(format!("{refused}: {}.", policy.reason));
        }
        // The policy must read the argv exactly as OneUptime sent it, or the two sides disagree
        // about which command this is.
        if policy.program != program || policy.args != args {
            return Err(format!(
                "{refused}: its command policy reads \"{}\" differently from OneUptime, so the command does not run. Run the agent image version that matches your OneUptime server.",
                if policy.display_command.is_empty() {
                    program
                } else {
                    policy.display_command.as_str()
                }
            ));
        }

        let claimed_tier_raw = payload.get("tier").and_then(Value::as_str).ok_or_else(|| {
            format!(
                "{refused}: the job does not say which tier \"{}\" is, so it does not run.",
                policy.display_command
            )
        })?;
        let claimed_tier =
            ResourceCommandTier::parse_non_denied(claimed_tier_raw).ok_or_else(|| {
                format!(
                    "{refused}: the job does not say which tier \"{}\" is, so it does not run.",
                    policy.display_command
                )
            })?;

        if policy.tier.rank().unwrap_or(u8::MAX) > claimed_tier.rank().unwrap_or(0) {
            return Err(format!(
                "{refused}: OneUptime sent \"{}\" as {}, but this agent's policy reads it as {}, so it was not approved for what it does. Run the agent image version that matches your OneUptime server.",
                policy.display_command,
                claimed_tier.as_str(),
                policy.tier.as_str()
            ));
        }

        if origin == RunnerJobOrigin::AiInvestigation && policy.tier != ResourceCommandTier::Read {
            return Err(format!(
                "{refused}: an investigation may only run read-only commands, and \"{}\" is {}.",
                policy.display_command,
                policy.tier.as_str()
            ));
        }

        let merged_protected =
            merge_targets(&[&config.protected_targets, executor_protected_targets]);
        if policy.tier != ResourceCommandTier::Read {
            if let Some(write_refusal) =
                Self::describe_write_refusal(config, &policy, &merged_protected, resource_type)
            {
                return Err(format!("{refused}: {write_refusal}"));
            }
        }

        Ok(GuardedCommand {
            resource_type,
            program: program.to_string(),
            args,
            argv,
            tier: policy.tier,
            display_command: policy.display_command.clone(),
            policy,
            timeout_in_ms: job
                .timeout_in_ms
                .unwrap_or(config.command_timeout.as_millis() as u64),
        })
    }
}

fn find_credential_key(val: &Value) -> Option<String> {
    match val {
        Value::Object(map) => {
            for (k, v) in map {
                if is_credential_key(k) {
                    return Some(k.clone());
                }
                if let Some(found) = find_credential_key(v) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(arr) => arr.iter().find_map(find_credential_key),
        _ => None,
    }
}

/// Truncate UTF-8 text to `max_bytes` safely with an explicit truncation marker.
pub fn cap_output_bytes(text: &str, max_bytes: usize) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = text[..end].to_string();
    out.push_str("\n... [output truncated at 1 MiB]");
    (out, true)
}

/// Result of executing a guarded command locally.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceCommandExecutionResult {
    pub success: bool,
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The result of a command that never ran, and why: without output or an exit code, which would
/// tell OneUptime that it did.
pub(crate) fn never_ran(reason: String) -> ResourceCommandExecutionResult {
    ResourceCommandExecutionResult {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        error: Some(reason),
    }
}

/// The environment of a program that runs on a host: nothing of the agent's own (Node's
/// `buildHostEnvironment`). No home, so nothing reads a dotfile or writes a cache there.
pub fn host_command_environment() -> Vec<(String, String)> {
    [
        ("PATH", DEFAULT_SPAWN_PATH),
        ("LANG", "C.UTF-8"),
        ("LC_ALL", "C.UTF-8"),
        ("SYSTEMD_PAGER", "cat"),
        ("PAGER", "cat"),
        ("SYSTEMD_COLORS", "0"),
        ("SYSTEMD_LESS", ""),
        ("TERM", "dumb"),
        ("HOME", "/nonexistent"),
    ]
    .iter()
    .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
    .collect()
}

/// A tool's text with the credentials in it masked before it leaves the agent (Node's
/// `SpawnSandbox.redactOutput`, which every executor's own `redact` goes through): the program's
/// own rules for this resource type, then the generic ones, with U+0000 replaced first. Text the
/// rules cannot read is withheld, never sent unread.
pub fn redact_output(resource_type: AiResourceType, program: &str, text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    redact_resource_command_output(
        resource_type,
        program,
        &spawn_sandbox::replace_nul_characters(text),
    )
}

/// What one sandboxed program did, as the job result OneUptime stores: stdout and stderr each
/// redacted, the exit code, and why it failed (Node's `SpawnSandbox.toExecResult`).
pub fn exec_result_from_capture(
    resource_type: AiResourceType,
    program: &str,
    binary: &str,
    timeout: Duration,
    captured: SandboxCapture,
) -> ResourceCommandExecutionResult {
    let failed = |error: String| ResourceCommandExecutionResult {
        success: false,
        exit_code: -1,
        stdout: String::new(),
        stderr: String::new(),
        truncated: false,
        error: Some(error),
    };
    if let Some(problem) = captured.setup_error {
        return failed(format!(
            "Could not prepare a private directory for {program}: {problem}"
        ));
    }
    if let Some((not_found, message)) = captured.spawn_error {
        return failed(if not_found {
            format!("{program} is not installed here ({binary} was not found).")
        } else {
            format!("Could not start {program}: {message}")
        });
    }
    let redacted_stdout = redact_output(resource_type, program, &captured.stdout);
    let redacted_stderr = redact_output(resource_type, program, &captured.stderr);
    let (stdout, stdout_capped) = cap_output_bytes(&redacted_stdout, MAX_RESOURCE_OUTPUT_BYTES);
    let (stderr, stderr_capped) = cap_output_bytes(&redacted_stderr, MAX_RESOURCE_OUTPUT_BYTES);
    let truncated =
        captured.stdout_truncated || captured.stderr_truncated || stdout_capped || stderr_capped;
    let produced_output = !stdout.trim().is_empty() || !stderr.trim().is_empty();
    let (success, exit_code, error) = if captured.timed_out {
        (
            false,
            -1,
            Some(spawn_sandbox::describe_kill(
                timeout,
                produced_output,
                program,
            )),
        )
    } else if captured.signaled {
        (
            false,
            -1,
            // Named so that OneUptime knows it ran, whatever it printed.
            Some(format!(
                "Killed (by a signal): {program} did not come to its end."
            )),
        )
    } else {
        match captured.exit_code {
            Some(0) => (true, 0, None),
            code => {
                let reason = spawn_sandbox::last_stderr_line(&stderr);
                (
                    false,
                    code.unwrap_or(-1),
                    Some(format!(
                        "Exit code {}{}",
                        code.map_or_else(|| "?".to_string(), |code| code.to_string()),
                        if reason.is_empty() {
                            String::new()
                        } else {
                            format!(": {reason}")
                        }
                    )),
                )
            }
        }
    };
    ResourceCommandExecutionResult {
        success,
        exit_code,
        stdout,
        stderr,
        truncated,
        error,
    }
}

/// Run `binary` with `args` in the sandbox (Node's `SpawnSandbox.run`): the environment exactly
/// as `build_env` builds it for this one command, a private job directory, no stdin, capped
/// output, and the whole process group killed at the timeout. Output redacted as `program`'s on
/// a `resource_type`.
pub async fn run_sandboxed(
    resource_type: AiResourceType,
    program: &str,
    binary: &str,
    args: &[String],
    private_dirs: &[&str],
    timeout: Duration,
    build_env: impl FnOnce(&JobPaths<'_>) -> Vec<(String, String)>,
) -> ResourceCommandExecutionResult {
    let request = SandboxRequest {
        binary: binary.to_string(),
        args: args.to_vec(),
        private_dirs: private_dirs.iter().map(|dir| (*dir).to_string()).collect(),
        timeout,
        max_output_bytes: spawn_sandbox::MAX_OUTPUT_BYTES,
    };
    let captured = spawn_sandbox::capture(&request, build_env).await;
    exec_result_from_capture(resource_type, program, binary, timeout, captured)
}

/// Execute a verified `GuardedCommand` directly (no shell) in the sandbox, with a host's closed
/// environment; output redacted and capped.
pub async fn execute_guarded_command(
    cmd: &GuardedCommand,
    program_override: Option<&str>,
) -> ResourceCommandExecutionResult {
    let binary = program_override.unwrap_or(cmd.program.as_str());
    let timeout = Duration::from_millis(cmd.timeout_in_ms.clamp(1_000, 300_000));
    run_sandboxed(
        cmd.resource_type,
        &cmd.program,
        binary,
        &cmd.args,
        &[],
        timeout,
        |_| host_command_environment(),
    )
    .await
}

#[cfg(test)]
pub(crate) mod job_tests;
#[cfg(test)]
mod tests;
