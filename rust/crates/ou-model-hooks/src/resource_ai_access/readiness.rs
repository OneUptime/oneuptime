//! What keeps OneUptime AI from looking at a resource, and what keeps it from fixing it (Node's
//! `ResourceAiAccessService.buildStatus`).
//!
//! The resource's AI agent page lists these gaps, and the investigations and the fixes of its
//! incidents go by them. Both ask here, so that no page calls ready what an investigation leaves
//! out, and no report asks for what the page says is there.
//!
//! A command runs through the resource's AI agent: without one that reaches the resource, nothing
//! there is looked at or fixed. A cloud account is the exception. An investigation reads it live
//! on the server, through the account's read-only cloud connection, so it needs the connection
//! and no agent: the Cloud AI agent is for fixes alone.

use chrono::{DateTime, Duration, Utc};
use ou_resource_policy::{
    AiResourceType, RESOURCE_AI_ALLOW_WRITES_ENV, RESOURCE_AI_WRITE_TARGETS_ENV,
};
use serde_json::{Map, Value};
use uuid::Uuid;

use super::settings::{Place, SettingsSource};
use super::AiResourceType as Kind;
use crate::js;

/// How long an agent counts as online after it last reported
/// (`RESOURCE_AI_AGENT_ALIVE_WINDOW_IN_MINUTES`).
const ONLINE_MINUTES: i64 = 5;

/// The code of a resource no agent ever connected for.
pub const AGENT_NOT_CONNECTED: &str = "ai_agent_not_connected";
/// The code of an agent that was not heard of lately, or signed off.
pub const AGENT_OFFLINE: &str = "ai_agent_offline";
/// The code of an agent that does not reach its resource.
pub const AGENT_CANNOT_REACH: &str = "ai_agent_unreachable_resource";
/// The code of a cloud account no connection reads.
pub const CONNECTION_MISSING: &str = "cloud_connection_missing";

/// What a person does about AI that is off in the project.
pub const TURN_AI_ON: &str = "Enable AI under Project Settings → AI → AI Features.";
/// What a person does in a project that has no provider to ask.
pub const ADD_A_PROVIDER: &str = "Add an LLM provider under Project Settings → AI → LLM Providers (or use OneUptime AI credits).";
/// What a person does in a project whose AI credits are used up.
pub const ADD_CREDITS: &str = "A Project Owner or someone with Manage Billing can add AI credits in Project Settings → AI → AI Credits.";

/// Whether an agent is online: it says that it is connected, and it reported lately. One that
/// never reported is not.
pub fn is_online(
    connection_status: Option<&str>,
    last_alive_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    let is_connected =
        connection_status.is_some_and(|status| status.eq_ignore_ascii_case("connected"));
    let since = now - Duration::minutes(ONLINE_MINUTES);
    is_connected && last_alive_at.is_some_and(|at| at >= since)
}

/// When an agent reported in last, as a person is told it.
pub fn last_report(last_alive_at: Option<DateTime<Utc>>) -> String {
    last_alive_at.map_or_else(
        || "an unknown time".to_string(),
        |at| at.format("%b %-d, %Y, %H:%M UTC").to_string(),
    )
}

/// The AI agent of a resource, as its row holds it.
#[derive(Debug, Clone, Copy)]
pub struct Agent<'a> {
    /// `connectionStatus`: "connected", or it signed off.
    pub connection_status: Option<&'a str>,
    /// When it last reported.
    pub last_alive_at: Option<DateTime<Utc>>,
    /// What it last reported of itself and of the resource.
    pub posture: Option<&'a Value>,
}

/// What of a project keeps OneUptime AI from working in it at all.
#[derive(Debug, Clone, Copy)]
pub struct Project {
    /// AI is on.
    pub is_ai_enabled: bool,
    /// There is a provider to ask.
    pub has_llm_provider: bool,
    /// Its AI credits are used up, and OneUptime's own provider is the one it uses.
    pub is_out_of_credits: bool,
}

/// A resource, as its row, its agent and its project have it.
#[derive(Debug, Clone, Copy)]
pub struct Resource<'a> {
    pub kind: AiResourceType,
    pub id: Uuid,
    /// The name its collector reports, which its agent registers with.
    pub identifier: Option<&'a str>,
    /// AI investigation is on.
    pub is_investigated: bool,
    /// AI fixes are on, whoever approves them.
    pub is_fixed: bool,
    /// Somebody chose both here, on its AI agent page (`aiAccessConfiguredAt`).
    pub is_configured: bool,
    /// A cloud connection reads it: only a cloud account has one.
    pub has_cloud_connection: bool,
    pub agent: Option<Agent<'a>>,
    pub project: Project,
}

/// One thing that is missing, and what a person does about it (`ResourceAiAccessGap`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Gap {
    /// What the API and the Dashboard know it by.
    pub code: &'static str,
    pub title: String,
    pub next_step: String,
    pub blocks_investigation: bool,
    pub blocks_fixes: bool,
}

impl Gap {
    /// Whether it is about the agent that would run a command.
    pub fn is_the_agent(&self) -> bool {
        [AGENT_NOT_CONNECTED, AGENT_OFFLINE, AGENT_CANNOT_REACH].contains(&self.code)
    }

    fn of_both(code: &'static str, title: &str, next_step: &str) -> Self {
        Self {
            code,
            title: title.to_string(),
            next_step: next_step.to_string(),
            blocks_investigation: true,
            blocks_fixes: true,
        }
    }

    fn of_investigations(code: &'static str, title: String, next_step: String) -> Self {
        Self {
            code,
            title,
            next_step,
            blocks_investigation: true,
            blocks_fixes: false,
        }
    }

    fn of_fixes(code: &'static str, title: String, next_step: String) -> Self {
        Self {
            code,
            title,
            next_step,
            blocks_investigation: false,
            blocks_fixes: true,
        }
    }
}

/// Where a next step sends a person: the resource's AI agent page (`getResourceAiAgentPage`).
pub fn agent_page(kind: AiResourceType) -> String {
    let noun = kind.info().sentence_name;
    format!("the {noun}'s AI agent page (AI → AI agent)")
}

/// How to get the resource's agent, in a sentence or two (`getResourceAiAgentInstallNextStep`): a
/// cloud account's is started by one command its page writes, every other runs beside the
/// resource's collector and is told `identifier`, the name the collector reports.
pub fn install_the_agent(kind: AiResourceType, id: Uuid, identifier: Option<&str>) -> String {
    let info = kind.info();
    let (noun, agent, page) = (
        info.sentence_name,
        info.agent_display_name,
        agent_page(kind),
    );
    if kind.is_cloud() {
        return format!("To let OneUptime AI fix problems in this {noun}, use \"Let AI fix problems\" on the account's Overview (or {page}) and run the command it shows in the cloud's own shell: it creates the {agent}'s role and starts the agent, which connects on its own.");
    }
    let variable = info.identity_env_vars.first().copied();
    let variable = variable.unwrap_or("the identity");
    let identity = if kind == AiResourceType::DatabaseServer {
        format!("{variable}={id}")
    } else {
        identifier.map_or_else(
            || format!("{variable} set to the name its collector reports"),
            |identifier| format!("{variable}={identifier}"),
        )
    };
    format!(
        "Install the {agent} next to this {noun}'s telemetry collector: run the oneuptime/resource-ai-agent image with ONEUPTIME_AI_AGENT_RESOURCE_TYPE={} and {identity}. The complete snippet is on {page}.",
        info.agent_alias
    )
}

/// What an agent reports of a resource of the kind `kind`: nothing when it reports none, or one of
/// another kind, or does not say which resource it is about.
fn report_on(kind: AiResourceType, posture: Option<&Value>) -> Option<&Map<String, Value>> {
    let posture = posture?.as_object()?;
    let of_kind = text(posture, "resourceType").and_then(AiResourceType::parse) == Some(kind);
    (of_kind && text(posture, "resourceIdentifier").is_some()).then_some(posture)
}

/// The text `key` holds, when it holds one.
fn text<'a>(of: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    of.get(key)
        .and_then(Value::as_str)
        .map(js::trim)
        .filter(|text| !text.is_empty())
}

/// Everything that is missing for OneUptime AI to look at `resource` or to fix it, in the order
/// the resource's AI agent page lists it: what its agent lacks first.
pub fn gaps(resource: &Resource<'_>, now: DateTime<Utc>) -> Vec<Gap> {
    let mut gaps: Vec<Gap> = Vec::new();
    gaps.extend(agent_gap(resource, now));
    if resource.kind.is_cloud() && !resource.has_cloud_connection {
        let noun = resource.kind.info().sentence_name;
        gaps.push(Gap::of_investigations(
            CONNECTION_MISSING,
            format!("No cloud connection reads this {noun}"),
            "Connect it under Cloud → Connect: investigations read the account live through its read-only connection.".to_string(),
        ));
    }
    gaps.extend(switched_off(resource));
    gaps.extend(read_only_agent(resource));
    gaps.extend(changes_as_itself(resource, now));
    if !resource.project.is_ai_enabled {
        gaps.push(Gap::of_both(
            "ai_disabled_for_project",
            "AI is disabled for this project",
            TURN_AI_ON,
        ));
    }
    if !resource.project.has_llm_provider {
        gaps.push(Gap::of_both(
            "llm_provider_missing",
            "No LLM provider is configured",
            ADD_A_PROVIDER,
        ));
    }
    if resource.project.is_out_of_credits {
        gaps.push(Gap::of_both(
            "ai_balance_insufficient",
            "The project is out of AI credits",
            ADD_CREDITS,
        ));
    }
    gaps
}

/// The first thing its agent lacks: there is none, it is offline, or it does not reach the
/// resource. An agent that does not say whether it reaches it is not taken for one that does not.
fn agent_gap(resource: &Resource<'_>, now: DateTime<Utc>) -> Option<Gap> {
    let kind = resource.kind;
    let info = kind.info();
    let (noun, name, page) = (
        info.sentence_name,
        info.agent_display_name,
        agent_page(kind),
    );
    let gap = |code: &'static str, title: String, next_step: String| {
        Some(Gap {
            code,
            title,
            next_step,
            // The server reads a cloud account itself.
            blocks_investigation: !kind.is_cloud(),
            blocks_fixes: true,
        })
    };
    let Some(agent) = &resource.agent else {
        return gap(
            AGENT_NOT_CONNECTED,
            format!("No {name} is connected"),
            install_the_agent(kind, resource.id, resource.identifier),
        );
    };
    if !is_online(agent.connection_status, agent.last_alive_at, now) {
        let last = last_report(agent.last_alive_at);
        let is_connected = agent
            .connection_status
            .is_some_and(|status| status.eq_ignore_ascii_case("connected"));
        let signed_off = if is_connected {
            ""
        } else {
            " and then signed off (it was stopped, restarted or reset)"
        };
        return gap(
            AGENT_OFFLINE,
            format!("The {name} is offline"),
            format!("It last reported in at {last}{signed_off}. Check that its container is running and can reach your OneUptime URL (its logs say why it cannot)."),
        );
    }
    let Some(report) = report_on(kind, agent.posture) else {
        return gap(
            AGENT_CANNOT_REACH,
            format!("The {name} has not reported that it can reach this {noun}"),
            format!("Wait for its next report (within a minute), or reset the agent on {page}."),
        );
    };
    if report.get("reachable") != Some(&Value::Bool(false)) {
        return None;
    }
    let error = text(report, "reachError").map_or_else(String::new, |error| format!(": {error}"));
    gap(
        AGENT_CANNOT_REACH,
        format!("The {name} cannot reach this {noun}"),
        format!(
            "Its last check failed{error}. Check {}, then use \"Test connection\" on {page}.",
            reach_hint(kind)
        ),
    )
}

/// Investigation, or fixes, that somebody turned off: here, or where the agent runs.
fn switched_off(resource: &Resource<'_>) -> Vec<Gap> {
    let info = resource.kind.info();
    let (noun, name) = (info.sentence_name, info.agent_display_name);
    let page = agent_page(resource.kind);
    let is_set_by_agent = settings_source(resource).is_agent();
    let mut gaps = Vec::new();
    if !resource.is_investigated {
        gaps.push(Gap::of_investigations(
            "investigation_disabled",
            format!("AI investigation is turned off for this {noun}"),
            if is_set_by_agent {
                format!("Set ONEUPTIME_AI_INVESTIGATION=true where the {name} runs and restart it; {page} shows how.")
            } else {
                format!("Turn on AI investigation on {page}.")
            },
        ));
    }
    if !resource.is_fixed {
        gaps.push(Gap::of_fixes(
            "remediation_disabled",
            format!("AI fixes are turned off for this {noun}"),
            if is_set_by_agent {
                format!("Set ONEUPTIME_AI_FIXES to ask-for-approval, automatic or bypass-approval (and {RESOURCE_AI_ALLOW_WRITES_ENV}=true) where the {name} runs and restart it; {page} shows how.")
            } else {
                format!("Set \"Fixes\" to \"Ask for approval\", \"Automatic\" or \"Bypass approval\" on {page}.")
            },
        ));
    }
    gaps
}

/// Where the investigation and the fixes of `resource` are set.
pub fn settings_source(resource: &Resource<'_>) -> SettingsSource {
    let posture = resource.agent.and_then(|agent| agent.posture);
    Kind::from_name(resource.kind.info().wire_name).map_or(SettingsSource::OneUptime, |kind| {
        SettingsSource::reported(Place::Resource(kind), posture, resource.is_configured)
    })
}

/// An agent that changes nothing, on a resource whose fixes are on: told so, or with a credential
/// for changes that does not work. The agents of an OpenStack cloud and of an XCP-ng pool try
/// theirs at every report, so that a person hears of it before a fix is needed.
fn read_only_agent(resource: &Resource<'_>) -> Option<Gap> {
    let agent = resource.agent.filter(|_| resource.is_fixed)?;
    let name = resource.kind.info().agent_display_name;
    let report = report_on(resource.kind, agent.posture);
    let gap = |title: String, next_step: String| {
        Some(Gap::of_fixes(
            "remediation_write_access_missing",
            title,
            next_step,
        ))
    };
    let Some(report) =
        report.filter(|report| report.get("allowWrites") == Some(&Value::Bool(true)))
    else {
        let reason = report.and_then(|report| text(report, "writesOffReason"));
        return gap(
            format!("The {name} is read-only"),
            reason.map_or_else(
                || format!("Set {RESOURCE_AI_ALLOW_WRITES_ENV}=true on the {name} and restart it ({RESOURCE_AI_WRITE_TARGETS_ENV} limits what it may change)."),
                |reason| format!("{reason} Then restart the {name}."),
            ),
        );
    };
    let (secret, advice) = match resource.kind {
        AiResourceType::OpenStackCloud => (
            "credential",
            "It did not log in. Make it again, as the OpenStack agent's README says.",
        ),
        AiResourceType::XcpNgPool => (
            "token",
            "Xen Orchestra refused it. Make a new token for changes, as the XCP-ng Agent's README says.",
        ),
        _ => return None,
    };
    let details = report.get("details").and_then(Value::as_object)?;
    if details.get("writeCredentialWorks") != Some(&Value::Bool(false)) {
        return None;
    }
    gap(
        format!("The {name}'s {secret} for changes does not work"),
        text(details, "writeCredentialProblem")
            .unwrap_or(advice)
            .to_string(),
    )
}

/// A Cloud AI agent that makes its changes as the identity it reads with, because no other was
/// made for them. It works, so this blocks nothing; its setup command, run again, gives the
/// changes an identity of their own. Said only while the agent says so itself (`isChangingAsItself`).
fn changes_as_itself(resource: &Resource<'_>, now: DateTime<Utc>) -> Option<Gap> {
    let (identity, detail) = write_path(resource.kind)?;
    let agent = resource
        .agent
        .filter(|agent| is_online(agent.connection_status, agent.last_alive_at, now))?;
    let report = report_on(resource.kind, agent.posture)?;
    let is_true = |key: &str| report.get(key) == Some(&Value::Bool(true));
    let details = report.get("details").and_then(Value::as_object)?;
    let does = is_true("reachable")
        && is_true("allowWrites")
        && details.get("cloudProvider").is_some_and(Value::is_string)
        && text(details, "settingsProblem").is_none()
        && text(details, detail).is_none();
    does.then(|| Gap {
        code: "cloud_agent_changes_as_itself",
        title: format!(
            "The {} makes its changes as the identity it reads with",
            resource.kind.info().agent_display_name
        ),
        next_step: format!(
            "Run its setup command again from Change on {}: it gives the changes a {identity} of their own, and leaves the agent's own identity with the reads alone.",
            agent_page(resource.kind)
        ),
        blocks_investigation: false,
        blocks_fixes: false,
    })
}

/// What the changes of a Cloud AI agent run as on each cloud, and the detail of its report that
/// names it (`CLOUD_WRITE_PATH_NAMES`, `CLOUD_WRITE_PATH_DETAILS`).
const fn write_path(kind: AiResourceType) -> Option<(&'static str, &'static str)> {
    match kind {
        AiResourceType::AwsAccount => Some(("write role", "awsWriteRoleArn")),
        AiResourceType::AzureSubscription => Some(("write identity", "azureWriteIdentity")),
        AiResourceType::GoogleCloudProject => {
            Some(("write service account", "gcpWriteServiceAccount"))
        }
        _ => None,
    }
}

/// What a person checks when the agent is online but does not reach its resource (`REACH_HINTS`).
const fn reach_hint(kind: AiResourceType) -> &'static str {
    match kind {
        AiResourceType::DockerHost => {
            "that the Docker socket (/var/run/docker.sock) is mounted into the agent's container"
        }
        AiResourceType::PodmanHost => {
            "that the Podman socket (/run/podman/podman.sock) is mounted into the agent's container"
        }
        AiResourceType::DockerSwarmCluster => {
            "that the agent runs on a swarm MANAGER node with the Docker socket mounted"
        }
        AiResourceType::ProxmoxCluster => "PVE_HOST and the agent's Proxmox API token",
        AiResourceType::VMwareVCenter => {
            "the vCenter URL and the credentials in the agent's environment"
        }
        AiResourceType::CephCluster => {
            "the Ceph config and keyring mounted into the agent's container"
        }
        AiResourceType::DatabaseServer => {
            "the database address and the read-only credentials in the agent's environment"
        }
        AiResourceType::Host => {
            "that the agent runs privileged with the host's PID namespace (pid: host)"
        }
        AiResourceType::AwsAccount => {
            "that the agent's ECS task role can be used and the agent can reach the AWS APIs"
        }
        AiResourceType::AzureSubscription => {
            "that the agent's managed identity has its role on this subscription and the agent can reach Azure Resource Manager"
        }
        AiResourceType::GoogleCloudProject => {
            "that the agent's service account has its role on this project and the agent can reach the Google Cloud APIs"
        }
        AiResourceType::OpenStackCloud => {
            "the clouds.yaml mounted into the agent's container and its route to Keystone and the services' endpoints"
        }
        AiResourceType::XcpNgPool => {
            "Xen Orchestra's address (XO_ADDRESS), the xo-ca.pem the agent trusts for it, and the agent's read-only Xen Orchestra token (ONEUPTIME_AI_XO_READ_TOKEN)"
        }
    }
}

#[cfg(test)]
#[path = "readiness_tests.rs"]
mod tests;
