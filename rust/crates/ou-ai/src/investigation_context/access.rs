//! What of the investigated record's infrastructure OneUptime AI can look at directly, and what
//! it cannot and why (Node's `ClusterAccessContext` and `ResourceAccessContext`), so that the
//! report says which cluster could not be looked at and what to set up. The names reach a report
//! that everyone who may see the record reads: a cluster or a resource that one of them may not
//! see is neither named nor said to be reached.

use std::collections::{BTreeMap, HashSet};
use std::fmt::Write as _;

use ou_db_pg::read_audience_reader::read_readable_ids;
use ou_db_pg::DbError;
use ou_model_hooks::resource_ai_access::readiness::{AGENT_NOT_CONNECTED, CONNECTION_MISSING};
use uuid::Uuid;

use super::{Reads, Subject};
use crate::ai_memory::MemorySubjectKind;
use crate::auto_remediation::command_policy::KUBECTL_ALWAYS_ASKS;
use crate::auto_remediation::suggestion::Subject as LinkedTo;
use crate::auto_remediation::target_access::{
    get_cluster_statuses_for_subject, get_resource_statuses_for_subject, AiAccessGap,
    ClusterAiAccessStatus, ResourceAiAccessStatus, TargetRemediationMode,
};

/// What turns a round without a human into a proposal
/// (`UNATTENDED_ROUND_BECOMES_PROPOSAL_SUMMARY`).
const UNATTENDED_BECOMES_PROPOSAL: &str = "an unattended run becomes a proposal when the hourly per-cluster circuit breaker trips or another unattended round already holds the cluster";

/// What the model is told of the clusters, or of the other infrastructure.
#[derive(Debug)]
pub(super) struct Access {
    /// The section of the starting context.
    pub(super) section: String,
    /// What the run's instructions say of looking at them.
    pub(super) instructions: String,
}

/// The Kubernetes clusters the record is linked to that everyone who may see it may see too.
pub(super) async fn clusters(
    reads: &Reads<'_>,
    subject: &Subject,
) -> Result<Vec<ClusterAiAccessStatus>, DbError> {
    let mut statuses: Vec<ClusterAiAccessStatus> = Vec::new();
    for linked_to in records_of(subject) {
        let read =
            get_cluster_statuses_for_subject(reads.pool, reads.project_id, linked_to, None).await;
        for status in own_or_covered(read, linked_to, subject, "clusters")? {
            if !statuses
                .iter()
                .any(|known| known.cluster_id == status.cluster_id)
            {
                statuses.push(status);
            }
        }
    }
    let ids: Vec<String> = statuses
        .iter()
        .map(|status| status.cluster_id.to_string())
        .collect();
    let readable = read_readable_ids(reads.db, "KubernetesCluster", &ids, reads.audience).await?;
    statuses.retain(|status| readable.contains(&status.cluster_id.to_string()));
    Ok(statuses)
}

/// The hosts, container hosts, hypervisors, databases and cloud accounts the record is linked to
/// that everyone who may see it may see too.
pub(super) async fn resources(
    reads: &Reads<'_>,
    subject: &Subject,
) -> Result<Vec<ResourceAiAccessStatus>, DbError> {
    let mut statuses: Vec<ResourceAiAccessStatus> = Vec::new();
    for linked_to in records_of(subject) {
        let read =
            get_resource_statuses_for_subject(reads.pool, reads.project_id, linked_to, None).await;
        for status in own_or_covered(read, linked_to, subject, "resources")? {
            if !statuses
                .iter()
                .any(|known| known.resource_id == status.resource_id)
            {
                statuses.push(status);
            }
        }
    }
    let mut ids: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for status in &statuses {
        let of_table = ids.entry(status.resource_type.table()).or_default();
        of_table.push(status.resource_id.to_string());
    }
    let mut readable: HashSet<String> = HashSet::new();
    for (table, ids) in &ids {
        readable.extend(read_readable_ids(reads.db, table, ids, reads.audience).await?);
    }
    statuses.retain(|status| readable.contains(&status.resource_id.to_string()));
    Ok(statuses)
}

/// What the model is told of the clusters; nothing when there are none.
pub(super) fn of_clusters(statuses: &[ClusterAiAccessStatus]) -> Option<Access> {
    (!statuses.is_empty()).then(|| Access {
        section: cluster_section(statuses),
        instructions: cluster_instructions(statuses),
    })
}

/// What the model is told of the other infrastructure; nothing when there is none.
pub(super) fn of_resources(statuses: &[ResourceAiAccessStatus]) -> Option<Access> {
    (!statuses.is_empty()).then(|| Access {
        section: resource_section(statuses),
        instructions: resource_instructions(statuses),
    })
}

/// The record, and the alerts of other series that its run covers.
fn records_of(subject: &Subject) -> Vec<LinkedTo> {
    match subject.kind {
        MemorySubjectKind::Incident => vec![LinkedTo::Incident(subject.id)],
        MemorySubjectKind::Alert => std::iter::once(&subject.id)
            .chain(&subject.covered)
            .map(|id: &Uuid| LinkedTo::Alert(*id))
            .collect(),
    }
}

/// What was read of `linked_to`: a covered alert that cannot be read adds none, the run's own
/// record's failure is one.
fn own_or_covered<T>(
    read: Result<Vec<T>, sqlx::Error>,
    linked_to: LinkedTo,
    subject: &Subject,
    what: &str,
) -> Result<Vec<T>, DbError> {
    read.or_else(|error| match linked_to {
        LinkedTo::Alert(covered) if covered != subject.id => {
            tracing::error!("AI: could not read the {what} of covered alert {covered}; the investigation reaches the others: {error}");
            Ok(Vec::new())
        }
        _ => Err(DbError::Database(format!(
            "Reading whether AI reaches the linked {what} failed: {error}"
        ))),
    })
}

/// Why it cannot be looked at, as titles.
fn reasons(gaps: &[AiAccessGap]) -> String {
    let titles: Vec<&str> = gaps
        .iter()
        .filter(|gap| gap.blocks_investigation())
        .map(|gap| gap.title.as_str())
        .collect();
    if titles.is_empty() {
        "not configured".to_string()
    } else {
        titles.join("; ")
    }
}

/// `ClusterAccessContext.buildContextSection`.
pub(crate) fn cluster_section(statuses: &[ClusterAiAccessStatus]) -> String {
    let mut text = "\n\n# Cluster access".to_string();
    for status in statuses {
        let _ = write!(
            text,
            "\n- Cluster \"{}\" (clusterId: {}): ",
            status.cluster_name, status.cluster_id
        );
        if !status.is_investigation_ready {
            let _ = write!(
                text,
                "NO kubectl access — {}. Investigate with OneUptime telemetry only.",
                reasons(&status.gaps)
            );
            continue;
        }
        let through = match &status.runner {
            Some(runner) if runner.is_legacy_runner => " (in-cluster Runner)",
            Some(_) => " (via the in-cluster Kubernetes AI agent)",
            None => "",
        };
        let _ = write!(
            text,
            "kubectl READ access available via run_kubectl{through}. Remediation: {}.",
            cluster_remediation(status)
        );
    }
    text
}

/// What a cluster's remediation mode runs without a human, what it proposes instead, and what
/// always asks (`describeRemediationMode`).
fn cluster_remediation(status: &ClusterAiAccessStatus) -> String {
    let mode = match (status.remediation_mode, status.is_remediation_ready) {
        (TargetRemediationMode::BypassApproval, true) => {
            return format!("Bypass approval (AI does not ask: every kubectl fix the policy allows, safe and riskier, runs without a human, follow-up rounds included — except that a {KUBECTL_ALWAYS_ASKS}, and {UNATTENDED_BECOMES_PROPOSAL}; destructive commands never run)");
        }
        (TargetRemediationMode::Automatic, true) => {
            return format!("Automatic (safe kubectl fixes run without a human, and so do riskier ones whose shape the cluster's kubectl allowlist names; any other riskier fix never runs without one — a round that finds only riskier fixes proposes them for one-click approval, and after safe fixes a riskier one is proposed only if verification shows they did not recover the signal, in a follow-up round that asks. A {KUBECTL_ALWAYS_ASKS}, and {UNATTENDED_BECOMES_PROPOSAL}; destructive commands never run)");
        }
        (TargetRemediationMode::RequireApproval, true) => {
            "a human approves any kubectl fix before it runs"
        }
        (TargetRemediationMode::BypassApproval, false) => "Bypass approval, but not ready",
        (TargetRemediationMode::Automatic, false) => "Automatic, but not ready",
        (TargetRemediationMode::RequireApproval, false) => "requires approval, but not ready",
        (TargetRemediationMode::Disabled, _) => "disabled — AI may only inspect",
    };
    mode.to_string()
}

/// `ClusterAccessContext.buildPersonaAddendum`.
fn cluster_instructions(statuses: &[ClusterAiAccessStatus]) -> String {
    let named = |is_ready: bool| {
        let names: Vec<String> = statuses
            .iter()
            .filter(|status| status.is_investigation_ready == is_ready)
            .map(|status| format!("\"{}\"", status.cluster_name))
            .collect();
        names.join(", ")
    };
    let mut lines: Vec<String> = Vec::new();
    let (ready, not_ready) = (named(true), named(false));
    if !ready.is_empty() {
        lines.push(format!("This signal is linked to Kubernetes cluster(s) OneUptime AI can inspect directly: {ready}. Use run_kubectl for READ-ONLY inspection — kubectl get/describe/events/logs/top/rollout status — the way an on-call engineer would open a terminal: describe the failing pod, read its recent events, check node capacity and pending-pod reasons, tail the crashing container's logs. Prefer direct cluster inspection over guessing from metrics when the two disagree. Every kubectl command that ran is cited like any other tool result; a command that could not run comes back as an error, is not evidence, and must never be described as inspected. The agent (or Runner) that runs kubectl lives in the cluster and can itself be down: if run_kubectl says a cluster's agent or Runner did not pick up a command, that cluster is unreachable for the rest of this investigation — do not call run_kubectl on it again, continue with OneUptime telemetry, and say so in your report. Reading Secrets is refused and credential-looking values (Secret data, passwords, tokens, keys) are redacted from every output before you see it — never ask for them and never treat a redaction marker as a finding."));
    }
    if !not_ready.is_empty() {
        lines.push(format!("This signal is linked to Kubernetes cluster(s) OneUptime AI CANNOT reach with kubectl: {not_ready}. Investigate with OneUptime's own telemetry (metrics, logs, events, traces) and say plainly in your report that you could not inspect the cluster directly. Do NOT invent kubectl output."));
    }
    lines.push("Add a section **Cluster access** before Suggested next steps: one or two sentences on what you inspected directly on the cluster (or that you could not — access not set up, or the cluster's AI agent or Runner not responding — and that the human should check the cluster's AI agent page (AI → Agent)).".to_string());
    lines.join("\n")
}

/// `Docker host "web-1"`: a resource where it starts a line (`describeResource`).
pub(crate) fn describe_resource(status: &ResourceAiAccessStatus) -> String {
    let kind = status.resource_type.display_name();
    format!("{kind} \"{}\"", status.resource_name)
}

/// `ResourceAccessContext.buildContextSection`.
pub(crate) fn resource_section(statuses: &[ResourceAiAccessStatus]) -> String {
    let mut text = "\n\n# Infrastructure access".to_string();
    for status in statuses {
        let _ = write!(
            text,
            "\n- {} (resourceId: {}): ",
            describe_resource(status),
            status.resource_id
        );
        let kind = status.resource_type;
        if status.is_investigation_ready {
            let through = if kind.is_cloud() {
                "LIVE READ access via run_infrastructure_command, through its read-only cloud connection and without an agent".to_string()
            } else {
                let agent = kind.agent_display_name();
                format!("READ access via run_infrastructure_command through its {agent}")
            };
            let _ = write!(
                text,
                "{through} (programs: {}). Remediation: {}.",
                kind.to_policy_type().info().programs.join(", "),
                resource_remediation(status)
            );
            continue;
        }
        // Where something is to be set up first, it says how.
        let missing = first_reason(status)
            .filter(|gap| [AGENT_NOT_CONNECTED, CONNECTION_MISSING].contains(&gap.code));
        let set_up = missing.map(|gap| format!(" {}", gap.next_step));
        let _ = write!(
            text,
            "NO direct access — {}.{} Investigate with OneUptime telemetry only.",
            reasons(&status.gaps),
            set_up.unwrap_or_default()
        );
    }
    text
}

/// `ResourceAccessContext.describeRemediationMode`.
fn resource_remediation(status: &ResourceAiAccessStatus) -> String {
    let noun = status.resource_type.noun();
    let mode = match (status.ai_remediation_mode, status.is_remediation_ready) {
        (TargetRemediationMode::BypassApproval, true) => {
            return format!("Bypass approval (AI does not ask: every fix the {noun}'s command policy allows, safe and riskier, runs without a human — except commands the policy says always need a human; destructive commands never run)");
        }
        (TargetRemediationMode::Automatic, true) => {
            return format!("Automatic (safe fixes run without a human, and so do riskier ones whose shape the {noun}'s command allowlist names; any other riskier fix is proposed for one-click approval, commands the policy says always need a human always ask, and destructive commands never run)");
        }
        (TargetRemediationMode::RequireApproval, true) => "a human approves any fix before it runs",
        (TargetRemediationMode::BypassApproval, false) => "Bypass approval, but not ready",
        (TargetRemediationMode::Automatic, false) => "Automatic, but not ready",
        (TargetRemediationMode::RequireApproval, false) => "requires approval, but not ready",
        (TargetRemediationMode::Disabled, _) => "disabled — AI may only inspect",
    };
    mode.to_string()
}

/// `ResourceAccessContext.buildPersonaAddendum`. Node's text spoke of a cloud account's agent,
/// which none of its reads needs: the accounts have a paragraph of their own.
fn resource_instructions(statuses: &[ResourceAiAccessStatus]) -> String {
    let mut lines: Vec<String> = Vec::new();
    let ready = |is_cloud: bool| {
        let named: Vec<String> = statuses
            .iter()
            .filter(|status| status.is_investigation_ready)
            .filter(|status| status.resource_type.is_cloud() == is_cloud)
            .map(describe_resource)
            .collect();
        named.join(", ")
    };
    let (by_agents, clouds) = (ready(false), ready(true));
    if !by_agents.is_empty() {
        lines.push(format!("This signal is linked to infrastructure resource(s) OneUptime AI can inspect directly through their AI agents: {by_agents}. Use run_infrastructure_command for READ-ONLY inspection the way an on-call engineer would open a terminal on the box: list and inspect the failing containers or services and read their recent logs, check the resource's health, capacity and recent events. Each call runs ONE command (an argv — no shell, no pipes or redirects, no sudo) with the programs the tool lists for that resource. Prefer direct inspection over guessing from metrics when the two disagree. Every command that ran is cited like any other tool result; a command that could not run comes back as an error, is not evidence, and must never be described as inspected. A resource's agent can itself be down: if run_infrastructure_command says an agent did not pick up a command, that resource is unreachable for the rest of this investigation — do not run commands on it again, continue with OneUptime telemetry, and say so in your report. Anything that changes a resource is refused, and credential-looking values (passwords, tokens, keys, connection strings) are redacted from every output before you see it — never ask for them and never treat a redaction marker as a finding."));
    }
    if !clouds.is_empty() {
        lines.push(format!("This signal is linked to cloud account(s) OneUptime AI can read live: {clouds}. Use run_infrastructure_command for READ-ONLY inspection the way an on-call engineer would look in the cloud's own console: describe the failing resource as it is now, read what changed on it lately, the health of its targets, its quotas and its logs. Each call runs ONE operation of the cloud's catalog, as the tool lists them. OneUptime makes these reads itself, through the account's read-only cloud connection: they need no agent, so never report a missing Cloud AI agent as what kept you from looking. Prefer a live read over guessing from metrics when the two disagree. Every read that ran is cited like any other tool result; a read that could not run comes back as an error, is not evidence, and must never be described as inspected. Anything that changes the account is refused, and credential-looking values are redacted from every output before you see it: never ask for them and never treat a redaction marker as a finding."));
    }
    let not_ready: Vec<String> = statuses
        .iter()
        .filter(|status| !status.is_investigation_ready)
        .map(|status| format!("{} ({})", describe_resource(status), why_not(status)))
        .collect();
    if !not_ready.is_empty() {
        lines.push(format!("This signal is linked to infrastructure resource(s) OneUptime AI CANNOT inspect directly: {}. Investigate them with OneUptime's own telemetry (metrics, logs, events, traces) and say plainly in your report that you could not inspect them directly. Do NOT invent command output.", not_ready.join(", ")));
    }
    let of_agents = "no AI agent connected, the agent not responding, or AI investigation turned off for it — and that the human should check the resource's AI agent page (AI → AI agent), where the agent's install snippet is";
    let is_cloud = |status: &ResourceAiAccessStatus| status.resource_type.is_cloud();
    let why = if statuses.iter().all(is_cloud) {
        "no cloud connection reads the account, or AI investigation turned off for it — and that the human should check Cloud → Connect, or the account's AI agent page (AI → AI agent)".to_string()
    } else if statuses.iter().any(is_cloud) {
        format!("{of_agents}; a cloud account needs its read-only connection for this, under Cloud → Connect, and no agent")
    } else {
        of_agents.to_string()
    };
    lines.push(format!("Add a section **Infrastructure access** before Suggested next steps: one or two sentences on what you inspected directly on each linked resource (or that you could not — {why})."));
    lines.join("\n")
}

/// What stops an investigation from looking at a resource first.
fn first_reason(status: &ResourceAiAccessStatus) -> Option<&AiAccessGap> {
    let mut gaps = status.gaps.iter();
    gaps.find(|gap| gap.blocks_investigation())
}

/// Why a resource cannot be looked at, as a clause: what stops it first, and what to set up where
/// that is a missing agent or connection (`describeWhyNotReady`).
fn why_not(status: &ResourceAiAccessStatus) -> String {
    let Some(gap) = first_reason(status) else {
        return "not configured".to_string();
    };
    let mut letters = gap.title.chars();
    let title = match letters.next() {
        Some(first) => format!("{}{}", first.to_lowercase(), letters.as_str()),
        None => String::new(),
    };
    match gap.code {
        AGENT_NOT_CONNECTED => format!(
            "{title} — the operator should install the {} (see the {}'s AI agent page (AI → AI agent))",
            status.resource_type.agent_display_name(),
            status.resource_type.noun()
        ),
        CONNECTION_MISSING => {
            format!("{title} — the operator should connect it under Cloud → Connect")
        }
        _ => title,
    }
}

#[cfg(test)]
#[path = "access_tests.rs"]
mod tests;
