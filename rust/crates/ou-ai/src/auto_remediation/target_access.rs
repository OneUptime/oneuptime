//! Live readiness, posture, write scope, and subject linking for Kubernetes clusters and
//! infrastructure resources (Node's `KubernetesClusterAiAccessService` and
//! `ResourceAiAccessService`).
//!
//! Used by the auto-remediation rule engine (`fix_rules`), `RemediationExecutionRunner`, and
//! `RemediationCommandToolkit` to decide whether a cluster or resource can be remediated, what
//! agent reaches it right now, what write scope and allowlist apply, and why it is not ready when
//! blocked.

use std::collections::{HashMap, HashSet};

use chrono::{DateTime, Utc};
use ou_resource_policy::cloud_catalog::CloudProvider;
use serde_json::Value;
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use super::resource_type::AiResourceType;
use super::suggestion::Subject;

/// Maximum linked clusters evaluated per incident or alert (`MAX_CLUSTERS_PER_SUBJECT`).
pub const MAX_CLUSTERS_PER_SUBJECT: usize = 10;
/// Maximum linked resources evaluated per incident or alert (`MAX_RESOURCES_PER_SUBJECT`).
pub const MAX_RESOURCES_PER_SUBJECT: usize = 10;
/// Batch size when filtering out archived resources before applying the cap.
const SUBJECT_RESOURCE_READ_BATCH_SIZE: usize = 50;

/// Where cluster next steps point (`CLUSTER_AI_AGENT_PAGE`).
pub const CLUSTER_AI_AGENT_PAGE: &str = "the cluster's AI agent page (AI → Agent)";

/// Project-level AI switches and provider availability (`KubernetesClusterAiAccessProjectGates`).
#[derive(Debug, Clone)]
pub struct ProjectAiGates {
    /// `Project.enableAi` (defaults to true).
    pub is_ai_enabled: bool,
    /// Whether the project has an active LLM provider (project or global).
    pub has_llm_provider: bool,
    /// `Project.enableAutomaticIncidentRemediation`.
    pub automatic_incident_remediation: bool,
    /// `Project.enableAutomaticAlertRemediation`.
    pub automatic_alert_remediation: bool,
}

/// Reads project-level AI gates (`getProjectGates`).
pub async fn get_project_gates(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<ProjectAiGates, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT COALESCE(p."enableAi", TRUE) AS "enableAi",
                  COALESCE(p."enableAutomaticIncidentRemediation", FALSE) AS "autoIncidentRemed",
                  COALESCE(p."enableAutomaticAlertRemediation", FALSE) AS "autoAlertRemed",
                  EXISTS (
                      SELECT 1 FROM "LlmProvider" lp
                      WHERE lp."deletedAt" IS NULL
                        AND (lp."projectId" = p."_id" OR COALESCE(lp."isGlobalLlm", FALSE) = TRUE)
                  ) AS "hasLlmProvider"
             FROM "Project" p
            WHERE p."_id" = $1 AND p."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(ProjectAiGates {
            is_ai_enabled: false,
            has_llm_provider: false,
            automatic_incident_remediation: false,
            automatic_alert_remediation: false,
        });
    };

    Ok(ProjectAiGates {
        is_ai_enabled: row.try_get("enableAi")?,
        has_llm_provider: row.try_get("hasLlmProvider")?,
        automatic_incident_remediation: row.try_get("autoIncidentRemed")?,
        automatic_alert_remediation: row.try_get("autoAlertRemed")?,
    })
}

/// AI remediation mode for a Kubernetes cluster or infrastructure resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetRemediationMode {
    /// AI fixes are turned off.
    Disabled,
    /// AI proposes changes for human approval.
    RequireApproval,
    /// AI runs SafeWrite (and allowlisted RiskyWrite) changes unattended; other changes ask.
    Automatic,
    /// AI runs every permitted change unattended without asking.
    BypassApproval,
}

impl TargetRemediationMode {
    /// Parses a stored mode string, defaulting to `Disabled` for unknown values.
    pub fn parse(raw: Option<&str>) -> Self {
        match raw.map(str::trim) {
            Some("RequireApproval") => Self::RequireApproval,
            Some("Automatic") => Self::Automatic,
            Some("BypassApproval") => Self::BypassApproval,
            _ => Self::Disabled,
        }
    }

    /// Stored wire name.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "Disabled",
            Self::RequireApproval => "RequireApproval",
            Self::Automatic => "Automatic",
            Self::BypassApproval => "BypassApproval",
        }
    }

    /// Whether the first round of an incident or alert runs without a human.
    pub const fn runs_round_unattended(self) -> bool {
        matches!(self, Self::Automatic | Self::BypassApproval)
    }

    /// Whether the `round`th one does: every one under Bypass approval, only the first under
    /// Automatic, which asks before a second try (`doesResourceModeRunRoundUnattended`).
    pub const fn lets_round_run_unattended(self, round: u32) -> bool {
        self.runs_round_unattended() && (round <= 1 || matches!(self, Self::BypassApproval))
    }
}

/// What a cluster or resource gap blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GapBlocks {
    /// Blocks investigation.
    Investigation,
    /// Blocks remediation.
    Remediation,
    /// Blocks both.
    Both,
}

/// One readiness gap explaining why a cluster or resource cannot be investigated/remediated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AiAccessGap {
    /// Machine-readable gap code.
    pub code: &'static str,
    /// Short title.
    pub title: String,
    /// Explanation.
    pub description: String,
    /// Actionable next step.
    pub next_step: String,
    /// What the gap blocks.
    pub blocks: GapBlocks,
}

impl AiAccessGap {
    /// Whether this gap blocks remediation.
    pub const fn blocks_remediation(&self) -> bool {
        matches!(self.blocks, GapBlocks::Remediation | GapBlocks::Both)
    }

    /// Whether this gap blocks investigation.
    pub const fn blocks_investigation(&self) -> bool {
        matches!(self.blocks, GapBlocks::Investigation | GapBlocks::Both)
    }
}

/// Parsed `KubernetesAiAgent.posture` / legacy Runner posture (`KubernetesAgentPosture`).
#[derive(Debug, Clone, Default)]
pub struct KubernetesAgentPosture {
    /// Whether the agent runs in-cluster.
    pub in_cluster: bool,
    /// Whether writes are enabled on the agent (`allowWrites`).
    pub allow_writes: bool,
    /// Namespaces the agent allows writes in (empty = any namespace except `pod_namespace`).
    pub write_namespaces: Vec<String>,
    /// Namespace the agent pod itself runs in.
    pub pod_namespace: Option<String>,
    /// Whether node operations are enabled (`allowNodeOperations`).
    pub allow_node_operations: bool,
    /// Cluster identifier reported by the agent.
    pub cluster_identifier: Option<String>,
}

impl KubernetesAgentPosture {
    /// Parses posture JSON stored on `KubernetesAiAgent.posture` or `Runner.posture`.
    pub fn parse(value: Option<&Value>) -> Option<Self> {
        let obj = value?.as_object()?;
        let write_namespaces = obj
            .get("writeNamespaces")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        Some(Self {
            in_cluster: obj
                .get("inCluster")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            allow_writes: obj
                .get("allowWrites")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            write_namespaces,
            pod_namespace: obj
                .get("podNamespace")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            allow_node_operations: obj
                .get("allowNodeOperations")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            cluster_identifier: obj
                .get("clusterIdentifier")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
        })
    }
}

/// Summary of the Kubernetes AI agent or legacy Runner currently serving a cluster.
#[derive(Debug, Clone)]
pub struct ClusterExecutorSummary {
    /// Row `_id` (used as `runnerId` in `PlanCommand`).
    pub id: Uuid,
    /// Display name (`Kubernetes AI agent` or legacy Runner name).
    pub name: String,
    /// Whether it is currently connected.
    pub is_online: bool,
    /// Whether this is the dedicated `KubernetesAiAgent` (vs legacy in-cluster `Runner`).
    pub is_legacy_runner: bool,
    /// Agent posture, if reported.
    pub posture: Option<KubernetesAgentPosture>,
    /// Last alive timestamp.
    pub last_alive_at: Option<DateTime<Utc>>,
}

/// Live readiness status of one Kubernetes cluster (`KubernetesClusterAiAccessStatus`).
#[derive(Debug, Clone)]
pub struct ClusterAiAccessStatus {
    /// Cluster `_id`.
    pub cluster_id: Uuid,
    /// Cluster display name.
    pub cluster_name: String,
    /// Cluster identifier.
    pub cluster_identifier: String,
    /// Active executor (dedicated `KubernetesAiAgent` or legacy in-cluster `Runner`).
    pub runner: Option<ClusterExecutorSummary>,
    /// Cluster's configured kubectl allowlist patterns.
    pub kubectl_allowlist: Vec<String>,
    /// Whether AI investigation is enabled on the cluster.
    pub is_investigation_enabled: bool,
    /// Cluster's configured AI remediation mode.
    pub remediation_mode: TargetRemediationMode,
    /// Readiness gaps.
    pub gaps: Vec<AiAccessGap>,
    /// Whether investigation with kubectl is ready.
    pub is_investigation_ready: bool,
    /// Whether AI remediation is ready.
    pub is_remediation_ready: bool,
}

impl ClusterAiAccessStatus {
    /// Short summary of blocking remediation gaps for feed/decision messages.
    pub fn remediation_gaps_summary(&self) -> String {
        let mut titles: Vec<&str> = self
            .gaps
            .iter()
            .filter(|g| g.blocks_remediation())
            .map(|g| g.title.as_str())
            .collect();
        if titles.is_empty() {
            titles.push("cluster is not ready for AI remediation");
        }
        titles.join("; ")
    }

    /// Remediation gap codes.
    pub fn remediation_gap_codes(&self) -> Vec<&'static str> {
        self.gaps
            .iter()
            .filter(|g| g.blocks_remediation())
            .map(|g| g.code)
            .collect()
    }
}

struct ClusterRow {
    id: Uuid,
    name: String,
    cluster_identifier: String,
    ai_access_runner_id: Option<Uuid>,
    is_ai_investigation_enabled: bool,
    ai_remediation_mode: TargetRemediationMode,
    kubectl_allowlist: Vec<String>,
}

fn parse_string_array(value: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if let Some(items) = value.and_then(Value::as_array) {
        for item in items {
            if let Some(text) = item.as_str() {
                let trimmed = text.trim();
                if !trimmed.is_empty() && seen.insert(trimmed.to_string()) {
                    out.push(trimmed.to_string());
                }
            }
        }
    }
    out
}

/// Loads one unarchived (or any, when `exclude_archived == false`) cluster row.
async fn load_cluster_row(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    exclude_archived: bool,
) -> Result<Option<ClusterRow>, sqlx::Error> {
    let archive_clause = if exclude_archived {
        r#" AND COALESCE("isArchived", FALSE) = FALSE"#
    } else {
        ""
    };
    let row = sqlx::query(AssertSqlSafe(format!(
        r#"SELECT "_id", "name", "clusterIdentifier", "aiAccessRunnerId",
                  COALESCE("isAiInvestigationEnabled", TRUE) AS "isAiInvestigationEnabled",
                  "aiRemediationMode", "aiKubectlCommandAllowlist"
             FROM "KubernetesCluster"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL{archive_clause}"#
    )))
    .bind(cluster_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };
    let name: Option<String> = row.try_get("name")?;
    let cluster_identifier: Option<String> = row.try_get("clusterIdentifier")?;
    let allowlist: Option<Value> = row.try_get("aiKubectlCommandAllowlist")?;
    let mode_raw: Option<String> = row.try_get("aiRemediationMode")?;
    let identifier = cluster_identifier.unwrap_or_default();
    let display = name
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!identifier.trim().is_empty()).then(|| identifier.clone()))
        .unwrap_or_else(|| "cluster".to_string());

    Ok(Some(ClusterRow {
        id: row.try_get("_id")?,
        name: display,
        cluster_identifier: identifier,
        ai_access_runner_id: row.try_get("aiAccessRunnerId")?,
        is_ai_investigation_enabled: row.try_get("isAiInvestigationEnabled")?,
        ai_remediation_mode: TargetRemediationMode::parse(mode_raw.as_deref()),
        kubectl_allowlist: parse_string_array(allowlist.as_ref()),
    }))
}

async fn load_cluster_agent(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
) -> Result<Option<ClusterExecutorSummary>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "connectionStatus", "posture", "lastAliveAt"
             FROM "KubernetesAiAgent"
            WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
            ORDER BY CASE WHEN "connectionStatus" = 'connected' THEN 0 ELSE 1 END,
                     "lastAliveAt" DESC NULLS LAST
            LIMIT 1"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let status: Option<String> = row.try_get("connectionStatus")?;
    let posture: Option<Value> = row.try_get("posture")?;
    Ok(Some(ClusterExecutorSummary {
        id: row.try_get("_id")?,
        name: "Kubernetes AI agent".to_string(),
        is_online: status.as_deref() == Some("connected"),
        is_legacy_runner: false,
        posture: KubernetesAgentPosture::parse(posture.as_ref()),
        last_alive_at: row.try_get("lastAliveAt")?,
    }))
}

async fn load_legacy_cluster_runner(
    pool: &PgPool,
    project_id: Uuid,
    runner_id: Uuid,
) -> Result<Option<ClusterExecutorSummary>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "name", "connectionStatus", "lastAlive"
             FROM "Runner"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
            LIMIT 1"#,
    )
    .bind(runner_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let status: Option<String> = row.try_get("connectionStatus")?;
    let name: Option<String> = row.try_get("name")?;
    Ok(Some(ClusterExecutorSummary {
        id: row.try_get("_id")?,
        name: name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Kubernetes Runner".to_string()),
        is_online: status.as_deref() == Some("connected"),
        is_legacy_runner: true,
        posture: None,
        last_alive_at: row.try_get("lastAlive")?,
    }))
}

/// Computes live readiness status for one Kubernetes cluster (`getStatusForCluster`).
pub async fn get_status_for_cluster(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    gates: Option<&ProjectAiGates>,
) -> Result<Option<ClusterAiAccessStatus>, sqlx::Error> {
    let Some(cluster) = load_cluster_row(pool, project_id, cluster_id, false).await? else {
        return Ok(None);
    };
    let loaded_gates;
    let gates = match gates {
        Some(g) => g,
        None => {
            loaded_gates = get_project_gates(pool, project_id).await?;
            &loaded_gates
        }
    };
    Ok(Some(
        build_cluster_status(pool, project_id, cluster, gates).await?,
    ))
}

async fn build_cluster_status(
    pool: &PgPool,
    project_id: Uuid,
    cluster: ClusterRow,
    gates: &ProjectAiGates,
) -> Result<ClusterAiAccessStatus, sqlx::Error> {
    let agent = load_cluster_agent(pool, project_id, cluster.id).await?;
    let legacy_runner = match cluster.ai_access_runner_id {
        Some(runner_id) => load_legacy_cluster_runner(pool, project_id, runner_id).await?,
        None => None,
    };

    // Resolution order matches Node's resolveKubernetesAiAccessTarget:
    // online AI agent -> online legacy runner -> offline AI agent -> offline legacy runner -> none.
    let resolved = match (agent, legacy_runner) {
        (Some(a), _) if a.is_online => Some(a),
        (_, Some(r)) if r.is_online => Some(r),
        (Some(a), _) => Some(a),
        (None, Some(r)) => Some(r),
        (None, None) => None,
    };

    let mut gaps = Vec::new();
    let remediation_mode = cluster.ai_remediation_mode;

    match &resolved {
        None => {
            gaps.push(AiAccessGap {
                code: "runner_missing",
                title: "Kubernetes AI agent is not installed".to_string(),
                description:
                    "No Kubernetes AI agent is connected for this cluster, so OneUptime AI cannot run kubectl commands on it."
                        .to_string(),
                next_step: format!(
                    "Install and enable the Kubernetes AI agent from {CLUSTER_AI_AGENT_PAGE}."
                ),
                blocks: GapBlocks::Both,
            });
        }
        Some(exec) => {
            if !exec.is_online {
                gaps.push(AiAccessGap {
                    code: "runner_offline",
                    title: format!("{} is disconnected", exec.name),
                    description: format!(
                        "The {} for cluster \"{}\" is not connected right now.",
                        exec.name, cluster.name
                    ),
                    next_step: format!(
                        "Check the agent pod in your cluster or reconnect it on {CLUSTER_AI_AGENT_PAGE}."
                    ),
                    blocks: GapBlocks::Both,
                });
            }
            if remediation_mode != TargetRemediationMode::Disabled {
                // Only check allowWrites when posture is explicitly reported with allowWrites=false,
                // or when dedicated AI agent has not enabled writes.
                let writes_disabled = exec
                    .posture
                    .as_ref()
                    .is_some_and(|posture| !posture.allow_writes);
                if writes_disabled {
                    gaps.push(AiAccessGap {
                        code: "runner_read_only",
                        title: format!("{} is read-only", exec.name),
                        description: format!(
                            "The {} for cluster \"{}\" does not allow write commands, so OneUptime AI cannot apply fixes.",
                            exec.name, cluster.name
                        ),
                        next_step: format!(
                            "Enable fixes on the Kubernetes agent chart on {CLUSTER_AI_AGENT_PAGE}."
                        ),
                        blocks: GapBlocks::Remediation,
                    });
                }
            }
        }
    }

    if !cluster.is_ai_investigation_enabled {
        gaps.push(AiAccessGap {
            code: "investigation_disabled",
            title: "AI investigation is turned off for this cluster".to_string(),
            description:
                "OneUptime AI will investigate incidents and alerts on this cluster with OneUptime data only — it will not run kubectl."
                    .to_string(),
            next_step: format!(
                "Turn on \"Investigate with kubectl\" on {CLUSTER_AI_AGENT_PAGE}."
            ),
            blocks: GapBlocks::Investigation,
        });
    }

    if remediation_mode == TargetRemediationMode::Disabled {
        gaps.push(AiAccessGap {
            code: "remediation_disabled",
            title: "AI fixes are turned off for this cluster".to_string(),
            description:
                "OneUptime AI will diagnose but never propose or apply a fix on this cluster."
                    .to_string(),
            next_step: format!(
                "Set \"Fixes\" to \"Ask for approval\", \"Automatic\" or \"Bypass approval\" on {CLUSTER_AI_AGENT_PAGE}."
            ),
            blocks: GapBlocks::Remediation,
        });
    }

    if !gates.is_ai_enabled {
        gaps.push(AiAccessGap {
            code: "project_ai_disabled",
            title: "AI is disabled for this project".to_string(),
            description: "OneUptime AI is switched off at the project level.".to_string(),
            next_step: "Enable AI under Project Settings → AI → AI Features.".to_string(),
            blocks: GapBlocks::Both,
        });
    }

    if !gates.has_llm_provider {
        gaps.push(AiAccessGap {
            code: "llm_provider_missing",
            title: "No LLM provider is configured".to_string(),
            description:
                "OneUptime AI needs an LLM provider to investigate or remediate anything."
                    .to_string(),
            next_step:
                "Add an LLM provider under Project Settings → AI → LLM Providers (or use OneUptime AI credits)."
                    .to_string(),
            blocks: GapBlocks::Both,
        });
    }

    let blocks_investigation = gaps.iter().any(AiAccessGap::blocks_investigation);
    let blocks_remediation = gaps.iter().any(AiAccessGap::blocks_remediation);

    Ok(ClusterAiAccessStatus {
        cluster_id: cluster.id,
        cluster_name: cluster.name,
        cluster_identifier: cluster.cluster_identifier,
        runner: resolved,
        kubectl_allowlist: cluster.kubectl_allowlist,
        is_investigation_enabled: cluster.is_ai_investigation_enabled,
        remediation_mode,
        gaps,
        is_investigation_ready: cluster.is_ai_investigation_enabled && !blocks_investigation,
        is_remediation_ready: remediation_mode != TargetRemediationMode::Disabled
            && !blocks_remediation,
    })
}

/// Returns the unarchived Kubernetes clusters linked to an incident or alert, falling back to
/// the subject's Kubernetes monitors' configured `clusterIdentifier` when none are linked directly
/// (`getClustersForSubject`).
pub async fn get_clusters_for_subject(
    pool: &PgPool,
    project_id: Uuid,
    subject: Subject,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let direct_ids: Vec<Uuid> = match subject {
        Subject::Incident(incident_id) => {
            sqlx::query_scalar(
                r#"SELECT kc."_id"
                     FROM "IncidentKubernetesCluster" ikc
                     INNER JOIN "KubernetesCluster" kc
                       ON kc."_id" = ikc."kubernetesClusterId"
                      AND kc."projectId" = $2
                      AND kc."deletedAt" IS NULL
                      AND COALESCE(kc."isArchived", FALSE) = FALSE
                    WHERE ikc."incidentId" = $1
                    LIMIT $3"#,
            )
            .bind(incident_id)
            .bind(project_id)
            .bind(MAX_CLUSTERS_PER_SUBJECT as i64)
            .fetch_all(pool)
            .await?
        }
        Subject::Alert(alert_id) => {
            sqlx::query_scalar(
                r#"SELECT kc."_id"
                     FROM "AlertKubernetesCluster" akc
                     INNER JOIN "KubernetesCluster" kc
                       ON kc."_id" = akc."kubernetesClusterId"
                      AND kc."projectId" = $2
                      AND kc."deletedAt" IS NULL
                      AND COALESCE(kc."isArchived", FALSE) = FALSE
                    WHERE akc."alertId" = $1
                    LIMIT $3"#,
            )
            .bind(alert_id)
            .bind(project_id)
            .bind(MAX_CLUSTERS_PER_SUBJECT as i64)
            .fetch_all(pool)
            .await?
        }
    };

    if !direct_ids.is_empty() {
        return Ok(dedup_uuids(direct_ids, MAX_CLUSTERS_PER_SUBJECT));
    }

    // Fallback: inspect monitors attached to the subject for kubernetesMonitor.clusterIdentifier.
    let monitor_steps_list = read_subject_monitor_steps(pool, project_id, subject).await?;
    let mut identifiers = Vec::new();
    for steps in &monitor_steps_list {
        for step in extract_monitor_steps(steps) {
            if let Some(ident) = step
                .pointer("/value/kubernetesMonitor/clusterIdentifier")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let lower = ident.to_lowercase();
                if !identifiers.contains(&lower) {
                    identifiers.push(lower);
                }
            }
        }
    }
    if identifiers.is_empty() {
        return Ok(Vec::new());
    }

    let matched: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
             FROM "KubernetesCluster"
            WHERE "projectId" = $1
              AND "deletedAt" IS NULL
              AND COALESCE("isArchived", FALSE) = FALSE
              AND lower("clusterIdentifier") = ANY($2)
            LIMIT $3"#,
    )
    .bind(project_id)
    .bind(&identifiers)
    .bind(MAX_CLUSTERS_PER_SUBJECT as i64)
    .fetch_all(pool)
    .await?;

    Ok(dedup_uuids(matched, MAX_CLUSTERS_PER_SUBJECT))
}

/// Live readiness statuses of all unarchived clusters linked to `subject`
/// (`getStatusesForSubject`).
pub async fn get_cluster_statuses_for_subject(
    pool: &PgPool,
    project_id: Uuid,
    subject: Subject,
    gates: Option<&ProjectAiGates>,
) -> Result<Vec<ClusterAiAccessStatus>, sqlx::Error> {
    let cluster_ids = get_clusters_for_subject(pool, project_id, subject).await?;
    if cluster_ids.is_empty() {
        return Ok(Vec::new());
    }
    let loaded_gates;
    let gates = match gates {
        Some(g) => g,
        None => {
            loaded_gates = get_project_gates(pool, project_id).await?;
            &loaded_gates
        }
    };
    let mut statuses = Vec::with_capacity(cluster_ids.len());
    for cluster_id in cluster_ids {
        if let Some(cluster) = load_cluster_row(pool, project_id, cluster_id, true).await? {
            statuses.push(build_cluster_status(pool, project_id, cluster, gates).await?);
        }
    }
    Ok(statuses)
}

/// Parsed `ResourceAiAgent.posture` (`ResourceAiAgentPosture`).
#[derive(Debug, Clone, Default)]
pub struct ResourceAiAgentPosture {
    /// Resource type reported by the agent.
    pub resource_type: Option<String>,
    /// Whether the resource is reachable from the agent (defaults to true when absent).
    pub reachable: bool,
    /// Reachability error message, if unreachable.
    pub reach_error: Option<String>,
    /// Whether writes are allowed (`allowWrites`).
    pub allow_writes: bool,
    /// Why writes are turned off, if any.
    pub writes_off_reason: Option<String>,
    /// Globs of targets the agent allows writes on (empty = unrestricted except protected).
    pub write_targets: Vec<String>,
    /// Protected targets the agent never writes to.
    pub protected_targets: Vec<String>,
    /// Arbitrary extra details map.
    pub details: Option<Value>,
}

impl ResourceAiAgentPosture {
    /// Parses `ResourceAiAgent.posture` JSON.
    pub fn parse(value: Option<&Value>) -> Option<Self> {
        let obj = value?.as_object()?;
        Some(Self {
            resource_type: obj
                .get("resourceType")
                .and_then(Value::as_str)
                .map(str::to_string),
            reachable: obj
                .get("reachable")
                .and_then(Value::as_bool)
                .unwrap_or(true),
            reach_error: obj
                .get("reachError")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            allow_writes: obj
                .get("allowWrites")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            writes_off_reason: obj
                .get("writesOffReason")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            write_targets: parse_string_array(obj.get("writeTargets")),
            protected_targets: parse_string_array(obj.get("protectedTargets")),
            details: obj.get("details").cloned(),
        })
    }
}

/// Summary of one `ResourceAiAgent` row (`ResourceAiAgentSummary`).
#[derive(Debug, Clone)]
pub struct ResourceAiAgentSummary {
    /// Agent row `_id` (used as `runnerId` in `PlanCommand`).
    pub id: Uuid,
    /// Whether connected.
    pub is_online: bool,
    /// Resource identifier reported by the agent.
    pub resource_identifier: Option<String>,
    /// Parsed posture.
    pub posture: Option<ResourceAiAgentPosture>,
    /// Last alive timestamp.
    pub last_alive_at: Option<DateTime<Utc>>,
}

/// Reference to a specific infrastructure resource (`ResourceAiAccessRef`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResourceRef {
    /// Resource kind.
    pub resource_type: AiResourceType,
    /// Row `_id`.
    pub resource_id: Uuid,
}

/// Loaded resource row (`ResourceAiAccessRow`).
#[derive(Debug, Clone)]
pub struct ResourceRow {
    /// Resource kind.
    pub resource_type: AiResourceType,
    /// Row `_id`.
    pub id: Uuid,
    /// Resource display name.
    pub name: String,
    /// Whether AI investigation is enabled on the resource.
    pub is_ai_investigation_enabled: bool,
    /// Configured AI remediation mode.
    pub ai_remediation_mode: TargetRemediationMode,
    /// Configured allowlist patterns.
    pub ai_command_allowlist: Vec<String>,
    /// Whether the resource is archived.
    pub is_archived: bool,
}

/// Live readiness status of one infrastructure resource (`ResourceAiAccessStatus`).
#[derive(Debug, Clone)]
pub struct ResourceAiAccessStatus {
    /// Resource kind.
    pub resource_type: AiResourceType,
    /// Resource `_id`.
    pub resource_id: Uuid,
    /// Resource display name.
    pub resource_name: String,
    /// Whether AI investigation is enabled.
    pub is_ai_investigation_enabled: bool,
    /// Effective AI remediation mode.
    pub ai_remediation_mode: TargetRemediationMode,
    /// Configured allowlist patterns.
    pub ai_command_allowlist: Vec<String>,
    /// Active `ResourceAiAgent` row (online or offline).
    pub agent: Option<ResourceAiAgentSummary>,
    /// Readiness gaps.
    pub gaps: Vec<AiAccessGap>,
    /// Whether AI investigation is ready.
    pub is_investigation_ready: bool,
    /// Whether AI remediation is ready.
    pub is_remediation_ready: bool,
}

impl ResourceAiAccessStatus {
    /// Short summary of blocking remediation gaps for feed/decision messages.
    pub fn remediation_gaps_summary(&self) -> String {
        let mut titles: Vec<&str> = self
            .gaps
            .iter()
            .filter(|g| g.blocks_remediation())
            .map(|g| g.title.as_str())
            .collect();
        if titles.is_empty() {
            titles.push("resource is not ready for AI remediation");
        }
        titles.join("; ")
    }

    /// Remediation gap codes.
    pub fn remediation_gap_codes(&self) -> Vec<&'static str> {
        self.gaps
            .iter()
            .filter(|g| g.blocks_remediation())
            .map(|g| g.code)
            .collect()
    }
}

/// Loads one resource row of `resource_type` in `project_id` (`loadResource`).
pub async fn load_resource_row(
    pool: &PgPool,
    project_id: Uuid,
    resource_type: AiResourceType,
    resource_id: Uuid,
    exclude_archived: bool,
) -> Result<Option<ResourceRow>, sqlx::Error> {
    let table = resource_type.table();
    let archive_select = if resource_type.has_archive() {
        r#"COALESCE("isArchived", FALSE) AS "isArchived""#
    } else {
        r#"FALSE AS "isArchived""#
    };
    let archive_filter = if exclude_archived && resource_type.has_archive() {
        r#" AND COALESCE("isArchived", FALSE) = FALSE"#
    } else {
        ""
    };
    let provider_filter = match resource_type.cloud() {
        Some(cloud) => format!(r#" AND "provider" = '{}'"#, cloud.key()),
        None => String::new(),
    };

    let row = sqlx::query(AssertSqlSafe(format!(
        r#"SELECT "_id", "name",
                  COALESCE("isAiInvestigationEnabled", TRUE) AS "isAiInvestigationEnabled",
                  "aiRemediationMode", "aiCommandAllowlist",
                  {archive_select}
             FROM "{table}"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL{provider_filter}{archive_filter}"#
    )))
    .bind(resource_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };
    let name: Option<String> = row.try_get("name")?;
    let mode_raw: Option<String> = row.try_get("aiRemediationMode")?;
    let allowlist: Option<Value> = row.try_get("aiCommandAllowlist")?;

    Ok(Some(ResourceRow {
        resource_type,
        id: row.try_get("_id")?,
        name: name
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| resource_type.display_name().to_string()),
        is_ai_investigation_enabled: row.try_get("isAiInvestigationEnabled")?,
        ai_remediation_mode: TargetRemediationMode::parse(mode_raw.as_deref()),
        ai_command_allowlist: parse_string_array(allowlist.as_ref()),
        is_archived: row.try_get("isArchived")?,
    }))
}

async fn load_resource_agent(
    pool: &PgPool,
    project_id: Uuid,
    resource_type: AiResourceType,
    resource_id: Uuid,
) -> Result<Option<ResourceAiAgentSummary>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "connectionStatus", "resourceIdentifier", "posture", "lastAliveAt"
             FROM "ResourceAiAgent"
            WHERE "projectId" = $1
              AND "resourceType" = $2
              AND "resourceId" = $3
              AND "deletedAt" IS NULL
            ORDER BY CASE WHEN "connectionStatus" = 'connected' THEN 0 ELSE 1 END,
                     "lastAliveAt" DESC NULLS LAST
            LIMIT 1"#,
    )
    .bind(project_id)
    .bind(resource_type.as_str())
    .bind(resource_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let status: Option<String> = row.try_get("connectionStatus")?;
    let posture: Option<Value> = row.try_get("posture")?;
    Ok(Some(ResourceAiAgentSummary {
        id: row.try_get("_id")?,
        is_online: status.as_deref() == Some("connected"),
        resource_identifier: row.try_get("resourceIdentifier")?,
        posture: ResourceAiAgentPosture::parse(posture.as_ref()),
        last_alive_at: row.try_get("lastAliveAt")?,
    }))
}

/// Computes live readiness status for one infrastructure resource (`getStatusForResource`).
pub async fn get_status_for_resource(
    pool: &PgPool,
    project_id: Uuid,
    resource_type: AiResourceType,
    resource_id: Uuid,
    gates: Option<&ProjectAiGates>,
) -> Result<Option<ResourceAiAccessStatus>, sqlx::Error> {
    let Some(resource) =
        load_resource_row(pool, project_id, resource_type, resource_id, false).await?
    else {
        return Ok(None);
    };
    let loaded_gates;
    let gates = match gates {
        Some(g) => g,
        None => {
            loaded_gates = get_project_gates(pool, project_id).await?;
            &loaded_gates
        }
    };
    Ok(Some(
        build_resource_status(pool, project_id, resource, gates).await?,
    ))
}

async fn build_resource_status(
    pool: &PgPool,
    project_id: Uuid,
    resource: ResourceRow,
    gates: &ProjectAiGates,
) -> Result<ResourceAiAccessStatus, sqlx::Error> {
    let kind = resource.resource_type;
    let agent = load_resource_agent(pool, project_id, kind, resource.id).await?;
    let is_read_only = kind.is_read_only();
    let remediation_mode = if is_read_only {
        TargetRemediationMode::Disabled
    } else {
        resource.ai_remediation_mode
    };
    let agent_name = kind.agent_display_name();
    let noun = kind.noun();
    let mut gaps = Vec::new();

    match &agent {
        None => {
            gaps.push(AiAccessGap {
                code: "agent_missing",
                title: format!("{agent_name} is not connected"),
                description: format!(
                    "No {agent_name} is connected for {noun} \"{}\".",
                    resource.name
                ),
                next_step: format!(
                    "Install and connect the {agent_name} on the {noun}'s AI agent page."
                ),
                blocks: GapBlocks::Both,
            });
        }
        Some(summary) => {
            if !summary.is_online {
                gaps.push(AiAccessGap {
                    code: "agent_offline",
                    title: format!("{agent_name} is disconnected"),
                    description: format!(
                        "The {agent_name} for {noun} \"{}\" is not connected right now.",
                        resource.name
                    ),
                    next_step: format!(
                        "Check the {agent_name} process and reconnect it on the {noun}'s AI agent page."
                    ),
                    blocks: GapBlocks::Both,
                });
            }
            if let Some(posture) = &summary.posture {
                if !posture.reachable {
                    gaps.push(AiAccessGap {
                        code: "resource_unreachable",
                        title: format!("{agent_name} cannot reach the {noun}"),
                        description: posture.reach_error.clone().unwrap_or_else(|| {
                            format!(
                                "The {agent_name} reported that {noun} \"{}\" is currently unreachable.",
                                resource.name
                            )
                        }),
                        next_step: format!(
                            "Verify network connectivity and credentials for the {agent_name}."
                        ),
                        blocks: GapBlocks::Both,
                    });
                }
                if remediation_mode != TargetRemediationMode::Disabled && !posture.allow_writes {
                    gaps.push(AiAccessGap {
                        code: "agent_read_only",
                        title: format!("{agent_name} is read-only"),
                        description: posture.writes_off_reason.clone().unwrap_or_else(|| {
                            format!(
                                "The {agent_name} for {noun} \"{}\" does not allow write commands (ONEUPTIME_AI_ALLOW_WRITES=true is not set).",
                                resource.name
                            )
                        }),
                        next_step: format!(
                            "Set ONEUPTIME_AI_ALLOW_WRITES=true on the {agent_name} and restart it."
                        ),
                        blocks: GapBlocks::Remediation,
                    });
                }
            }
        }
    }

    if !resource.is_ai_investigation_enabled {
        gaps.push(AiAccessGap {
            code: "investigation_disabled",
            title: format!("AI investigation is turned off for this {noun}"),
            description: format!(
                "OneUptime AI will not run commands on {noun} \"{}\" during investigations.",
                resource.name
            ),
            next_step: format!("Turn on AI investigation on the {noun}'s AI agent page."),
            blocks: GapBlocks::Investigation,
        });
    }

    if remediation_mode == TargetRemediationMode::Disabled {
        gaps.push(AiAccessGap {
            code: "remediation_disabled",
            title: format!("AI fixes are turned off for this {noun}"),
            description: format!(
                "OneUptime AI will diagnose but never propose or apply a fix on {noun} \"{}\".",
                resource.name
            ),
            next_step: format!(
                "Set \"Fixes\" to \"Ask for approval\", \"Automatic\" or \"Bypass approval\" on the {noun}'s AI agent page."
            ),
            blocks: GapBlocks::Remediation,
        });
    }

    if !gates.is_ai_enabled {
        gaps.push(AiAccessGap {
            code: "project_ai_disabled",
            title: "AI is disabled for this project".to_string(),
            description: "OneUptime AI is switched off at the project level.".to_string(),
            next_step: "Enable AI under Project Settings → AI → AI Features.".to_string(),
            blocks: GapBlocks::Both,
        });
    }

    if !gates.has_llm_provider {
        gaps.push(AiAccessGap {
            code: "llm_provider_missing",
            title: "No LLM provider is configured".to_string(),
            description:
                "OneUptime AI needs an LLM provider to investigate or remediate anything."
                    .to_string(),
            next_step:
                "Add an LLM provider under Project Settings → AI → LLM Providers (or use OneUptime AI credits)."
                    .to_string(),
            blocks: GapBlocks::Both,
        });
    }

    let blocks_investigation = gaps.iter().any(AiAccessGap::blocks_investigation);
    let blocks_remediation = gaps.iter().any(AiAccessGap::blocks_remediation);

    Ok(ResourceAiAccessStatus {
        resource_type: kind,
        resource_id: resource.id,
        resource_name: resource.name,
        is_ai_investigation_enabled: resource.is_ai_investigation_enabled,
        ai_remediation_mode: remediation_mode,
        ai_command_allowlist: resource.ai_command_allowlist,
        agent,
        gaps,
        is_investigation_ready: resource.is_ai_investigation_enabled && !blocks_investigation,
        is_remediation_ready: !is_read_only
            && remediation_mode != TargetRemediationMode::Disabled
            && !blocks_remediation,
    })
}

/// Returns the unarchived resources of the project linked to `subject`, in `AiResourceType::ALL`
/// order, up to `MAX_RESOURCES_PER_SUBJECT` (`getResourcesForSubject`).
pub async fn get_resources_for_subject(
    pool: &PgPool,
    project_id: Uuid,
    subject: Subject,
) -> Result<Vec<ResourceRef>, sqlx::Error> {
    let mut by_type: HashMap<AiResourceType, Vec<Uuid>> = HashMap::new();

    for kind in AiResourceType::ALL {
        if kind.is_cloud() {
            continue;
        }
        let join = match subject {
            Subject::Incident(_) => kind.incident_join(),
            Subject::Alert(_) => kind.alert_join(),
        };
        let Some((join_table, fk_col)) = join else {
            continue;
        };
        let (subject_col, subject_id) = match subject {
            Subject::Incident(id) => ("incidentId", id),
            Subject::Alert(id) => ("alertId", id),
        };
        let ids: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
            r#"SELECT "{fk_col}" FROM "{join_table}" WHERE "{subject_col}" = $1"#
        )))
        .bind(subject_id)
        .fetch_all(pool)
        .await?;
        if !ids.is_empty() {
            by_type.insert(kind, ids);
        }
    }

    // Cloud accounts: map linked CloudResources to their CloudAccount rows.
    let (cloud_join, subject_col, subject_id) = match subject {
        Subject::Incident(id) => ("IncidentCloudResource", "incidentId", id),
        Subject::Alert(id) => ("AlertCloudResource", "alertId", id),
    };
    let cloud_resource_ids: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(format!(
        r#"SELECT "cloudResourceId" FROM "{cloud_join}" WHERE "{subject_col}" = $1"#
    )))
    .bind(subject_id)
    .fetch_all(pool)
    .await?;
    if !cloud_resource_ids.is_empty() {
        let cloud_accounts =
            get_cloud_accounts_of_resources(pool, project_id, &cloud_resource_ids).await?;
        for (kind, ids) in cloud_accounts {
            by_type.insert(kind, ids);
        }
    }

    let flattened = flatten_resource_refs(&by_type);
    let kept = keep_unarchived_refs(pool, project_id, &flattened).await?;
    Ok(kept)
}

pub(crate) async fn get_cloud_accounts_of_resources(
    pool: &PgPool,
    project_id: Uuid,
    cloud_resource_ids: &[Uuid],
) -> Result<HashMap<AiResourceType, Vec<Uuid>>, sqlx::Error> {
    let mut by_type: HashMap<AiResourceType, Vec<Uuid>> = HashMap::new();
    let deduped = dedup_uuids(
        cloud_resource_ids.to_vec(),
        SUBJECT_RESOURCE_READ_BATCH_SIZE,
    );
    if deduped.is_empty() {
        return Ok(by_type);
    }

    let rows = sqlx::query(
        r#"SELECT "_id", "cloudProvider", "cloudAccountId"
             FROM "CloudResource"
            WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(&deduped)
    .fetch_all(pool)
    .await?;

    let order: HashMap<Uuid, usize> = deduped.iter().enumerate().map(|(i, id)| (*id, i)).collect();
    let mut pairs: Vec<(usize, String, String)> = Vec::new();
    for row in rows {
        let id: Uuid = row.try_get("_id")?;
        let provider: Option<String> = row.try_get("cloudProvider")?;
        let account_id: Option<String> = row.try_get("cloudAccountId")?;
        let provider = provider.unwrap_or_default().trim().to_string();
        let account_id = account_id.unwrap_or_default().trim().to_string();
        if !provider.is_empty() && !account_id.is_empty() {
            pairs.push((*order.get(&id).unwrap_or(&usize::MAX), provider, account_id));
        }
    }
    pairs.sort_by_key(|(idx, _, _)| *idx);

    let mut unique_accounts: Vec<(String, String)> = Vec::new();
    for (_, provider, account_id) in pairs {
        if !unique_accounts
            .iter()
            .any(|(p, a)| p == &provider && a.eq_ignore_ascii_case(&account_id))
        {
            unique_accounts.push((provider, account_id));
        }
    }

    for kind in AiResourceType::ALL {
        let Some(provider) = kind.cloud().map(CloudProvider::key) else {
            continue;
        };
        let account_ids: Vec<String> = unique_accounts
            .iter()
            .filter(|(p, _)| p.eq_ignore_ascii_case(provider))
            .map(|(_, a)| a.to_lowercase())
            .collect();
        if account_ids.is_empty() {
            continue;
        }
        let account_rows = sqlx::query(
            r#"SELECT "_id", "accountId"
                 FROM "CloudAccount"
                WHERE "projectId" = $1
                  AND "provider" = $2
                  AND lower("accountId") = ANY($3)
                  AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(provider)
        .bind(&account_ids)
        .fetch_all(pool)
        .await?;

        let mut matched = Vec::new();
        for wanted in &account_ids {
            for row in &account_rows {
                let id: Uuid = row.try_get("_id")?;
                let acct: String = row.try_get("accountId")?;
                if acct.to_lowercase() == *wanted && !matched.contains(&id) {
                    matched.push(id);
                }
            }
        }
        if !matched.is_empty() {
            by_type.insert(kind, matched);
        }
    }

    Ok(by_type)
}

fn flatten_resource_refs(by_type: &HashMap<AiResourceType, Vec<Uuid>>) -> Vec<ResourceRef> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for kind in AiResourceType::ALL {
        if let Some(ids) = by_type.get(&kind) {
            for id in ids {
                let item = ResourceRef {
                    resource_type: kind,
                    resource_id: *id,
                };
                if seen.insert(item) {
                    out.push(item);
                }
            }
        }
    }
    out
}

async fn keep_unarchived_refs(
    pool: &PgPool,
    project_id: Uuid,
    refs: &[ResourceRef],
) -> Result<Vec<ResourceRef>, sqlx::Error> {
    let mut kept = Vec::new();
    for item in refs {
        if kept.len() >= MAX_RESOURCES_PER_SUBJECT {
            break;
        }
        if load_resource_row(pool, project_id, item.resource_type, item.resource_id, true)
            .await?
            .is_some()
        {
            kept.push(*item);
        }
    }
    Ok(kept)
}

/// Live readiness statuses for all unarchived resources linked to `subject`
/// (`getStatusesForSubject`).
pub async fn get_resource_statuses_for_subject(
    pool: &PgPool,
    project_id: Uuid,
    subject: Subject,
    gates: Option<&ProjectAiGates>,
) -> Result<Vec<ResourceAiAccessStatus>, sqlx::Error> {
    let refs = get_resources_for_subject(pool, project_id, subject).await?;
    if refs.is_empty() {
        return Ok(Vec::new());
    }
    let loaded_gates;
    let gates = match gates {
        Some(g) => g,
        None => {
            loaded_gates = get_project_gates(pool, project_id).await?;
            &loaded_gates
        }
    };
    let mut statuses = Vec::with_capacity(refs.len());
    for item in refs {
        if let Some(row) =
            load_resource_row(pool, project_id, item.resource_type, item.resource_id, true).await?
        {
            statuses.push(build_resource_status(pool, project_id, row, gates).await?);
        }
    }
    Ok(statuses)
}

/// A linked `CloudResource` on the incident/alert belonging to a cloud account round, used to
/// detect `managedAsCode` tags (Terraform / Pulumi / CloudFormation / CDK) and provide resource
/// identity to the remediation prompt.
#[derive(Debug, Clone)]
pub struct LinkedCloudResourceInfo {
    /// CloudResource `_id`.
    pub id: Uuid,
    /// Display name.
    pub name: String,
    /// Cloud provider (`AWS`, `Azure`, `GCP`).
    pub cloud_provider: Option<String>,
    /// Cloud account identifier string.
    pub cloud_account_id: Option<String>,
    /// Cloud region.
    pub cloud_region: Option<String>,
    /// Resource type (e.g. `ecs-service`, `asg`).
    pub cloud_resource_type: Option<String>,
    /// Provider resource identifier (ARN, Azure resource ID, etc.).
    pub provider_resource_id: Option<String>,
    /// Detected Infrastructure-as-Code manager label from tags, if any.
    pub managed_as_code: Option<String>,
}

/// Loads `CloudResource`s linked to `subject` that belong to the given `CloudAccount` (`cloud_account_row_id`).
pub async fn load_linked_cloud_resources_for_account(
    pool: &PgPool,
    project_id: Uuid,
    subject: Subject,
    cloud_account_row_id: Uuid,
) -> Result<Vec<LinkedCloudResourceInfo>, sqlx::Error> {
    let acct = sqlx::query(
        r#"SELECT "provider", "accountId"
             FROM "CloudAccount"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cloud_account_row_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(acct) = acct else {
        return Ok(Vec::new());
    };
    let provider: String = acct.try_get("provider")?;
    let account_id: String = acct.try_get("accountId")?;

    let (join_table, subject_col, subject_id) = match subject {
        Subject::Incident(id) => ("IncidentCloudResource", "incidentId", id),
        Subject::Alert(id) => ("AlertCloudResource", "alertId", id),
    };
    let rows = sqlx::query(AssertSqlSafe(format!(
        r#"SELECT cr."_id", cr."name", cr."cloudProvider", cr."cloudAccountId",
                  cr."cloudRegion", cr."cloudResourceType", cr."providerResourceId",
                  cr."cloudTags"
             FROM "{join_table}" j
             INNER JOIN "CloudResource" cr
               ON cr."_id" = j."cloudResourceId"
              AND cr."projectId" = $2
              AND cr."deletedAt" IS NULL
            WHERE j."{subject_col}" = $1
              AND lower(COALESCE(cr."cloudProvider", '')) = lower($3)
              AND lower(COALESCE(cr."cloudAccountId", '')) = lower($4)
            LIMIT 25"#
    )))
    .bind(subject_id)
    .bind(project_id)
    .bind(&provider)
    .bind(&account_id)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let tags: Option<Value> = row.try_get("cloudTags")?;
        out.push(LinkedCloudResourceInfo {
            id: row.try_get("_id")?,
            name: row.try_get("name")?,
            cloud_provider: row.try_get("cloudProvider")?,
            cloud_account_id: row.try_get("cloudAccountId")?,
            cloud_region: row.try_get("cloudRegion")?,
            cloud_resource_type: row.try_get("cloudResourceType")?,
            provider_resource_id: row.try_get("providerResourceId")?,
            managed_as_code: detect_managed_as_code(tags.as_ref()),
        });
    }
    Ok(out)
}

/// Detects Infrastructure-as-Code management tags (`detectManagedAsCode` in Node's
/// `CloudResourceManagedAsCode.ts`).
pub fn detect_managed_as_code(tags: Option<&Value>) -> Option<String> {
    let obj = tags?.as_object()?;
    for (raw_key, raw_value) in obj {
        let key = raw_key.trim().to_lowercase();
        let value = raw_value.as_str().map(str::trim).unwrap_or_default();
        let value_lower = value.to_lowercase();
        if key == "aws:cloudformation:stack-name"
            || key == "cloudformation:stack-name"
            || key == "aws:cloudformation:stack-id"
        {
            return Some(if value.is_empty() {
                "CloudFormation".to_string()
            } else {
                format!("CloudFormation ({value})")
            });
        }
        if key.starts_with("pulumi:") || value_lower == "pulumi" {
            return Some("Pulumi".to_string());
        }
        if key == "terraform" && matches!(value_lower.as_str(), "true" | "1" | "yes") {
            return Some("Terraform".to_string());
        }
        if matches!(
            key.as_str(),
            "managed-by" | "managed_by" | "managedby" | "iac" | "provisioned-by" | "provisioned_by"
        ) {
            if value_lower.contains("terraform") || value_lower.contains("opentofu") {
                return Some("Terraform".to_string());
            }
            if value_lower.contains("pulumi") {
                return Some("Pulumi".to_string());
            }
            if value_lower.contains("cdk") {
                return Some("AWS CDK".to_string());
            }
            if value_lower.contains("cloudformation") {
                return Some("CloudFormation".to_string());
            }
            if value_lower.contains("bicep") {
                return Some("Bicep".to_string());
            }
            if value_lower.contains("crossplane") {
                return Some("Crossplane".to_string());
            }
        }
    }
    None
}

async fn read_subject_monitor_steps(
    pool: &PgPool,
    project_id: Uuid,
    subject: Subject,
) -> Result<Vec<Value>, sqlx::Error> {
    match subject {
        Subject::Alert(alert_id) => {
            let steps: Option<Value> = sqlx::query_scalar(
                r#"SELECT m."monitorSteps"
                     FROM "Alert" a
                     INNER JOIN "Monitor" m
                       ON m."_id" = a."monitorId"
                      AND m."projectId" = $2
                      AND m."deletedAt" IS NULL
                    WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
            )
            .bind(alert_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await?
            .flatten();
            Ok(steps.into_iter().collect())
        }
        Subject::Incident(incident_id) => {
            let rows: Vec<Option<Value>> = sqlx::query_scalar(
                r#"SELECT m."monitorSteps"
                     FROM "IncidentMonitor" im
                     INNER JOIN "Monitor" m
                       ON m."_id" = im."monitorId"
                      AND m."projectId" = $2
                      AND m."deletedAt" IS NULL
                    WHERE im."incidentId" = $1
                    LIMIT $3"#,
            )
            .bind(incident_id)
            .bind(project_id)
            .bind(MAX_CLUSTERS_PER_SUBJECT as i64)
            .fetch_all(pool)
            .await?;
            Ok(rows.into_iter().flatten().collect())
        }
    }
}

fn extract_monitor_steps(steps_json: &Value) -> Vec<&Value> {
    steps_json
        .pointer("/value/monitorStepsInstanceArray")
        .or_else(|| steps_json.get("monitorStepsInstanceArray"))
        .and_then(Value::as_array)
        .map(|arr| arr.iter().collect())
        .unwrap_or_default()
}

fn dedup_uuids(ids: Vec<Uuid>, max: usize) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for id in ids {
        if out.len() >= max {
            break;
        }
        if seen.insert(id) {
            out.push(id);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_remediation_modes_and_unattended_flag() {
        assert_eq!(
            TargetRemediationMode::parse(Some("Disabled")),
            TargetRemediationMode::Disabled
        );
        assert_eq!(
            TargetRemediationMode::parse(Some("RequireApproval")),
            TargetRemediationMode::RequireApproval
        );
        assert_eq!(
            TargetRemediationMode::parse(Some("Automatic")),
            TargetRemediationMode::Automatic
        );
        assert_eq!(
            TargetRemediationMode::parse(Some("BypassApproval")),
            TargetRemediationMode::BypassApproval
        );
        assert_eq!(
            TargetRemediationMode::parse(Some("bogus")),
            TargetRemediationMode::Disabled
        );
        for (mode, first, second) in [
            (TargetRemediationMode::Disabled, false, false),
            (TargetRemediationMode::RequireApproval, false, false),
            (TargetRemediationMode::Automatic, true, false),
            (TargetRemediationMode::BypassApproval, true, true),
        ] {
            assert_eq!(mode.lets_round_run_unattended(1), first, "{mode:?}");
            assert_eq!(mode.lets_round_run_unattended(2), second, "{mode:?}");
        }
    }

    #[test]
    fn detects_managed_as_code_tags() {
        assert_eq!(
            detect_managed_as_code(Some(&json!({"managed-by": "terraform"}))),
            Some("Terraform".to_string())
        );
        assert_eq!(
            detect_managed_as_code(Some(&json!({"aws:cloudformation:stack-name": "prod-app"}))),
            Some("CloudFormation (prod-app)".to_string())
        );
        assert_eq!(
            detect_managed_as_code(Some(&json!({"pulumi:project": "core"}))),
            Some("Pulumi".to_string())
        );
        assert_eq!(detect_managed_as_code(Some(&json!({"env": "prod"}))), None);
    }
}
