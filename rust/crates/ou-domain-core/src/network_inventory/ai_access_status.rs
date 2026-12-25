//! Readiness status builders, project AI gate checks, agent auth cache invalidation, and
//! runner pending-job wake hints for `KubernetesClusterAiAccessAPI` and `ResourceAiAccessAPI`
//! (`#16545`, `#16548`).

use super::ai_access_types::{
    compute_ai_settings_source, is_in_cluster_posture_for_cluster, is_kubernetes_agent_runner_name,
    normalize_allowlist, normalize_remediation_mode, parse_k8s_agent_posture,
    parse_k8s_runner_posture, parse_resource_agent_posture, AiResourceKind,
    AI_AGENT_ONLINE_WINDOW_MINUTES, K8S_AI_AGENT_AUTH_CACHE_PREFIX, KUBERNETES_AI_AGENT_COMPONENT,
    KUBERNETES_AI_AGENT_DISPLAY_NAME, RESOURCE_AI_AGENT_AUTH_CACHE_PREFIX,
};
use crate::state::CoreDomainState;
use crate::DomainError;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::time::Duration as StdDuration;
use uuid::Uuid;

const CLUSTER_AI_AGENT_PAGE: &str = "the cluster's AI agent page (AI → Agent)";
const RUNNER_ENQ_SEQ_TTL: StdDuration = StdDuration::from_secs(3600);

/// Project-wide AI preconditions shared by Kubernetes cluster and infrastructure resource status.
#[derive(Debug, Clone)]
pub(super) struct ProjectAiGates {
    pub(super) is_ai_enabled: bool,
    pub(super) has_llm_provider: bool,
    pub(super) ai_balance_blocker: Option<String>,
    pub(super) auto_investigate_incidents: bool,
    pub(super) auto_investigate_alerts: bool,
    pub(super) auto_remediate_incidents: bool,
    pub(super) auto_remediate_alerts: bool,
}

impl Default for ProjectAiGates {
    fn default() -> Self {
        Self {
            is_ai_enabled: true,
            has_llm_provider: true,
            ai_balance_blocker: None,
            auto_investigate_incidents: false,
            auto_investigate_alerts: false,
            auto_remediate_incidents: false,
            auto_remediate_alerts: false,
        }
    }
}

/// Active Kubernetes AI access target resolved by liveness (`resolveKubernetesAiAccessTarget`).
#[derive(Debug, Clone)]
pub(super) enum K8sResolvedTarget {
    AiAgent {
        id: Uuid,
        is_online: bool,
    },
    LegacyRunner {
        id: Uuid,
        name: String,
        is_online: bool,
    },
    None,
}

/// Full result of building a Kubernetes cluster's AI access status, including the resolved target
/// so `/test` uses the exact same target resolution rule as `/status`.
pub(super) struct K8sStatusOutput {
    pub(super) json: Value,
    pub(super) target: K8sResolvedTarget,
    pub(super) cluster_name: String,
    /// The name the agent in the cluster knows it by.
    pub(super) cluster_identifier: Option<String>,
    pub(super) transport_gap: Option<(String, String)>,
}

/// Full result of building an infrastructure resource's AI access status.
pub(super) struct ResourceStatusOutput {
    pub(super) json: Value,
    pub(super) resource_name: String,
    pub(super) resource_identifier: String,
    pub(super) online_agent_id: Option<Uuid>,
    pub(super) transport_gap: Option<(String, String)>,
}

pub(super) fn iso_ms(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Invalidates cached `KubernetesAiAgent` authentication immediately on agent reset (`#16545`).
pub(super) async fn invalidate_k8s_agent_auth_cache(state: &CoreDomainState, agent_id: &str) {
    let Some(cache) = state.cache.as_deref() else {
        return;
    };
    let key = format!("{K8S_AI_AGENT_AUTH_CACHE_PREFIX}{agent_id}");
    if let Err(err) = cache.delete(&key).await {
        tracing::warn!(key, error = %err, "failed to invalidate k8s AI agent auth cache");
    }
}

/// Invalidates cached `ResourceAiAgent` authentication immediately on agent reset (`#16545`).
pub(super) async fn invalidate_resource_agent_auth_cache(state: &CoreDomainState, agent_id: &str) {
    let Some(cache) = state.cache.as_deref() else {
        return;
    };
    let key = format!("{RESOURCE_AI_AGENT_AUTH_CACHE_PREFIX}{agent_id}");
    if let Err(err) = cache.delete(&key).await {
        tracing::warn!(key, error = %err, "failed to invalidate resource AI agent auth cache");
    }
}

/// Bumps `runner:enq-seq:<scope>` and clears `runner:idle:<scope>` so an agent waiting on
/// claim-next-job wakes promptly when a test job is enqueued.
pub(super) async fn notify_runner_job_pending(state: &CoreDomainState, scope: &str) {
    let Some(cache) = state.cache.as_deref() else {
        return;
    };
    let trimmed = scope.trim();
    if trimmed.is_empty() {
        return;
    }
    let seq_key = format!("runner:enq-seq:{trimmed}");
    let idle_key = format!("runner:idle:{trimmed}");
    let token = Uuid::new_v4().to_string();
    if let Err(err) = cache.set(&seq_key, token, RUNNER_ENQ_SEQ_TTL).await {
        tracing::warn!(scope = trimmed, error = %err, "failed to bump runner enqueue sequence");
    }
    if let Err(err) = cache.delete(&idle_key).await {
        tracing::warn!(scope = trimmed, error = %err, "failed to clear runner idle marker");
    }
}

/// Loads project-wide AI enablement, LLM provider, AI credit balance, and automatic flags.
pub(super) async fn load_project_ai_gates(
    pool: &PgPool,
    project_id: Uuid,
    billing_enabled: bool,
) -> ProjectAiGates {
    let project_row = sqlx::query(
        r#"SELECT "enableAi",
                  "enableAutomaticIncidentInvestigation",
                  "enableAutomaticAlertInvestigation",
                  "enableAutomaticIncidentRemediation",
                  "enableAutomaticAlertRemediation",
                  "aiCurrentBalanceInUSDCents",
                  "enableAutoRechargeAiBalance"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let (
        is_ai_enabled,
        auto_inv_inc,
        auto_inv_alert,
        auto_rem_inc,
        auto_rem_alert,
        ai_balance_cents,
        auto_recharge,
    ) = if let Some(row) = project_row {
        (
            row.try_get::<Option<bool>, _>("enableAi")
                .ok()
                .flatten()
                .unwrap_or(true),
            row.try_get::<Option<bool>, _>("enableAutomaticIncidentInvestigation")
                .ok()
                .flatten()
                .unwrap_or(false),
            row.try_get::<Option<bool>, _>("enableAutomaticAlertInvestigation")
                .ok()
                .flatten()
                .unwrap_or(false),
            row.try_get::<Option<bool>, _>("enableAutomaticIncidentRemediation")
                .ok()
                .flatten()
                .unwrap_or(false),
            row.try_get::<Option<bool>, _>("enableAutomaticAlertRemediation")
                .ok()
                .flatten()
                .unwrap_or(false),
            row.try_get::<Option<i32>, _>("aiCurrentBalanceInUSDCents")
                .ok()
                .flatten()
                .unwrap_or(0),
            row.try_get::<Option<bool>, _>("enableAutoRechargeAiBalance")
                .ok()
                .flatten()
                .unwrap_or(false),
        )
    } else {
        (true, false, false, false, false, 0, false)
    };

    let llm_row = sqlx::query(
        r#"SELECT "isGlobalLlm"
           FROM "LlmProvider"
           WHERE "deletedAt" IS NULL
             AND ("projectId" = $1 OR "isGlobalLlm" = TRUE)
           ORDER BY ("projectId" = $1) DESC, "isDefault" DESC, "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let (has_llm_provider, using_global_llm) = match llm_row {
        Some(row) => (
            true,
            row.try_get::<Option<bool>, _>("isGlobalLlm")
                .ok()
                .flatten()
                .unwrap_or(false),
        ),
        None => (false, false),
    };

    let ai_balance_blocker = if billing_enabled
        && using_global_llm
        && ai_balance_cents <= 0
        && !auto_recharge
    {
        Some(
                "This project has no AI credits left and auto-recharge is off, so OneUptime AI cannot run."
                    .to_string(),
            )
    } else {
        None
    };

    ProjectAiGates {
        is_ai_enabled,
        has_llm_provider,
        ai_balance_blocker,
        auto_investigate_incidents: auto_inv_inc,
        auto_investigate_alerts: auto_inv_alert,
        auto_remediate_incidents: auto_rem_inc,
        auto_remediate_alerts: auto_rem_alert,
    }
}

fn k8s_gap(code: &str, title: &str, description: &str, next_step: &str, blocks: &str) -> Value {
    json!({
        "code": code,
        "title": title,
        "description": description,
        "nextStep": next_step,
        "blocks": blocks,
    })
}

fn resource_gap(
    code: &str,
    title: &str,
    next_step: &str,
    blocks_investigation: bool,
    blocks_remediation: bool,
) -> Value {
    json!({
        "code": code,
        "title": title,
        "nextStep": next_step,
        "blocksInvestigation": blocks_investigation,
        "blocksRemediation": blocks_remediation,
    })
}

fn is_agent_row_online(
    connection_status: &str,
    last_alive: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> bool {
    let cutoff = now - Duration::minutes(AI_AGENT_ONLINE_WINDOW_MINUTES);
    connection_status.eq_ignore_ascii_case("connected") && last_alive.is_some_and(|t| t >= cutoff)
}

fn k8s_agent_logs_command(pod_namespace: Option<&str>) -> String {
    let ns = pod_namespace
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("<namespace>");
    format!("kubectl logs -n {ns} -l component={KUBERNETES_AI_AGENT_COMPONENT} --tail=100")
}

struct K8sAgentInfo {
    id: Uuid,
    is_online: bool,
    connection_status: String,
    last_alive: Option<DateTime<Utc>>,
    posture: Option<Value>,
    summary: Value,
}

struct K8sRunnerInfo {
    id: Uuid,
    name: String,
    is_online: bool,
    last_alive: Option<DateTime<Utc>>,
    can_run_ai: bool,
    posture: Option<Value>,
    is_legacy_for_cluster: bool,
}

struct K8sTargetEval {
    runner_summary: Value,
    access_method: &'static str,
    transport_gap: Option<(String, String)>,
    gaps: Vec<Value>,
}

fn evaluate_k8s_target_access(
    resolved_target: &K8sResolvedTarget,
    agent_info: Option<&K8sAgentInfo>,
    legacy_runner: Option<&K8sRunnerInfo>,
    bound_runner_id: Option<Uuid>,
    has_bound_runner_row: bool,
    cluster_identifier: Option<&str>,
    remediation_mode: &str,
) -> K8sTargetEval {
    let mut gaps: Vec<Value> = Vec::new();
    match resolved_target {
        K8sResolvedTarget::AiAgent { is_online, .. } => {
            let mut transport_issue: Option<(String, String)> = None;
            let mut summary = Map::new();
            let mut posture_val = None;
            let mut conn_status = "disconnected";
            let mut last_alive = None;
            let mut agent_id_str = String::new();
            if let Some(a) = agent_info {
                agent_id_str = a.id.to_string();
                posture_val = a.posture.clone();
                conn_status = a.connection_status.as_str();
                last_alive = a.last_alive;
            }
            summary.insert("id".to_string(), json!(agent_id_str));
            summary.insert("name".to_string(), json!(KUBERNETES_AI_AGENT_DISPLAY_NAME));
            summary.insert("kind".to_string(), json!("ai_agent"));
            summary.insert("isOnline".to_string(), json!(*is_online));
            if let Some(t) = last_alive {
                summary.insert("lastAliveAt".to_string(), json!(iso_ms(t)));
            }
            summary.insert("canRunAiCommands".to_string(), json!(true));
            if let Some(p) = posture_val.clone() {
                summary.insert("posture".to_string(), p);
            }
            let pod_ns = posture_val
                .as_ref()
                .and_then(|p| p.get("podNamespace"))
                .and_then(Value::as_str);
            if !*is_online {
                let last_text = last_alive
                    .map(iso_ms)
                    .unwrap_or_else(|| "an unknown time".to_string());
                let desc = if conn_status == "disconnected" {
                    format!(
                        "The Kubernetes AI agent signed off after its last report at {last_text}: it was stopped, uninstalled, turned off with aiAgent.enabled=false, or reset, or its pod is being replaced."
                    )
                } else {
                    format!("The Kubernetes AI agent last reported in at {last_text}.")
                };
                let next = format!(
                    "Check the agent's pod: {}. It must be able to reach your OneUptime URL.",
                    k8s_agent_logs_command(pod_ns)
                );
                transport_issue = Some((
                    "The Kubernetes AI agent is offline".to_string(),
                    next.clone(),
                ));
                gaps.push(k8s_gap(
                    "ai_agent_offline",
                    "The Kubernetes AI agent is offline",
                    &desc,
                    &next,
                    "both",
                ));
            } else if !is_in_cluster_posture_for_cluster(posture_val.as_ref(), cluster_identifier) {
                let next = format!(
                    "Reset the agent on {CLUSTER_AI_AGENT_PAGE}; it reconnects on its own within a few minutes."
                );
                transport_issue = Some((
                    "The Kubernetes AI agent has not reported this cluster".to_string(),
                    next.clone(),
                ));
                gaps.push(k8s_gap(
                    "runner_cluster_mismatch",
                    "The Kubernetes AI agent has not reported this cluster",
                    "The agent's last report does not name this cluster, so OneUptime AI does not use it yet.",
                    &next,
                    "both",
                ));
            }
            let allow_writes = posture_val
                .as_ref()
                .and_then(|p| p.get("allowWrites"))
                .and_then(Value::as_bool)
                == Some(true);
            if remediation_mode != "Disabled" && !allow_writes {
                gaps.push(k8s_gap(
                    "remediation_write_access_missing",
                    "The Kubernetes AI agent is read-only",
                    "The agent does not have write access enabled for remediation.",
                    &format!(
                        "Upgrade the Kubernetes agent chart with --set aiAgent.fixes=ask-for-approval (or automatic, or bypass-approval); the complete command is on {CLUSTER_AI_AGENT_PAGE}."
                    ),
                    "remediation",
                ));
            }
            K8sTargetEval {
                runner_summary: Value::Object(summary),
                access_method: "in_cluster",
                transport_gap: transport_issue,
                gaps,
            }
        }
        K8sResolvedTarget::LegacyRunner { is_online, .. } => {
            let mut transport_issue: Option<(String, String)> = None;
            let mut summary = Map::new();
            let mut can_run_ai = false;
            let mut allow_writes = false;
            if let Some(r) = legacy_runner {
                can_run_ai = r.can_run_ai;
                allow_writes = r
                    .posture
                    .as_ref()
                    .and_then(|p| p.get("allowWrites"))
                    .and_then(Value::as_bool)
                    == Some(true);
                summary.insert("id".to_string(), json!(r.id.to_string()));
                summary.insert("name".to_string(), json!(r.name));
                summary.insert("kind".to_string(), json!("runner"));
                summary.insert("isOnline".to_string(), json!(*is_online));
                if let Some(t) = r.last_alive {
                    summary.insert("lastAliveAt".to_string(), json!(iso_ms(t)));
                }
                summary.insert("canRunAiCommands".to_string(), json!(r.can_run_ai));
                if let Some(p) = r.posture.clone() {
                    summary.insert("posture".to_string(), p);
                }
            }
            if !*is_online {
                let next = format!("Check the Runner pod or upgrade to the Kubernetes AI agent on {CLUSTER_AI_AGENT_PAGE}.");
                transport_issue = Some(("The bound Runner is offline".to_string(), next.clone()));
                gaps.push(k8s_gap(
                    "runner_offline",
                    "The bound Runner is offline",
                    "The in-cluster Runner bound to this cluster has not sent a recent heartbeat.",
                    &next,
                    "both",
                ));
            }
            if !can_run_ai {
                let next = format!("Enable AI commands on this Runner or upgrade to the Kubernetes AI agent on {CLUSTER_AI_AGENT_PAGE}.");
                if transport_issue.is_none() {
                    transport_issue = Some((
                        "AI commands are disabled on the bound Runner".to_string(),
                        next.clone(),
                    ));
                }
                gaps.push(k8s_gap(
                    "runner_ai_commands_disabled",
                    "AI commands are disabled on the bound Runner",
                    "The bound Runner does not allow AI commands.",
                    &next,
                    "both",
                ));
            }
            if remediation_mode != "Disabled" && !allow_writes {
                gaps.push(k8s_gap(
                    "remediation_write_access_missing",
                    "The bound Runner is read-only",
                    "The in-cluster Runner does not have write access enabled.",
                    &format!(
                        "Upgrade the Kubernetes agent chart with --set aiAgent.fixes=ask-for-approval; the complete command is on {CLUSTER_AI_AGENT_PAGE}."
                    ),
                    "remediation",
                ));
            }
            K8sTargetEval {
                runner_summary: Value::Object(summary),
                access_method: "in_cluster",
                transport_gap: transport_issue,
                gaps,
            }
        }
        K8sResolvedTarget::None => {
            let (code, title, desc, next) = if bound_runner_id.is_some() && !has_bound_runner_row {
                (
                    "runner_missing",
                    "The bound Runner was just deleted",
                    "The Runner this cluster was bound to was deleted while its status was being read.",
                    format!("Reload {CLUSTER_AI_AGENT_PAGE}."),
                )
            } else {
                (
                    "ai_agent_not_connected",
                    "The Kubernetes AI agent is not connected",
                    "OneUptime AI runs kubectl on this cluster through the Kubernetes AI agent, and no agent has connected for this cluster yet.",
                    format!(
                        "Install the Kubernetes AI agent from {CLUSTER_AI_AGENT_PAGE} (--set aiAgent.enabled=true)."
                    ),
                )
            };
            gaps.push(k8s_gap(code, title, desc, &next, "both"));
            K8sTargetEval {
                runner_summary: Value::Null,
                access_method: "none",
                transport_gap: Some((title.to_string(), next)),
                gaps,
            }
        }
    }
}

fn parse_k8s_agent_row(row: &sqlx::postgres::PgRow, now: DateTime<Utc>) -> Option<K8sAgentInfo> {
    let id: Uuid = row.try_get("_id").ok()?;
    let conn: String = row
        .try_get::<Option<String>, _>("connectionStatus")
        .ok()
        .flatten()
        .unwrap_or_else(|| "disconnected".to_string());
    let conn_norm = if conn.eq_ignore_ascii_case("connected") {
        "connected"
    } else {
        "disconnected"
    };
    let last_alive: Option<DateTime<Utc>> = row.try_get("lastAliveAt").ok().flatten();
    let last_reg: Option<DateTime<Utc>> = row.try_get("lastRegisteredAt").ok().flatten();
    let agent_ver: Option<String> = row.try_get("agentVersion").ok().flatten();
    let ref_at: Option<DateTime<Utc>> = row.try_get("lastRefusedRegistrationAt").ok().flatten();
    let ref_reason: Option<String> = row.try_get("lastRefusedRegistrationReason").ok().flatten();
    let raw_posture: Option<Value> = row.try_get("posture").ok().flatten();
    let posture = parse_k8s_agent_posture(raw_posture.as_ref());
    let is_online = is_agent_row_online(conn_norm, last_alive, now);
    let mut summary = Map::new();
    summary.insert("id".to_string(), json!(id.to_string()));
    summary.insert("isOnline".to_string(), json!(is_online));
    summary.insert("connectionStatus".to_string(), json!(conn_norm));
    if let Some(t) = last_alive {
        summary.insert("lastAliveAt".to_string(), json!(iso_ms(t)));
    }
    if let Some(t) = last_reg {
        summary.insert("lastRegisteredAt".to_string(), json!(iso_ms(t)));
    }
    if let Some(v) = agent_ver.filter(|s| !s.trim().is_empty()) {
        summary.insert("agentVersion".to_string(), json!(v));
    }
    if let Some(p) = posture.clone() {
        summary.insert("posture".to_string(), p);
    }
    if let Some(t) = ref_at {
        summary.insert("lastRefusedRegistrationAt".to_string(), json!(iso_ms(t)));
    }
    if let Some(r) = ref_reason.filter(|s| !s.trim().is_empty()) {
        summary.insert("lastRefusedRegistrationReason".to_string(), json!(r));
    }
    Some(K8sAgentInfo {
        id,
        is_online,
        connection_status: conn_norm.to_string(),
        last_alive,
        posture,
        summary: Value::Object(summary),
    })
}

fn parse_k8s_runner_row(
    row: &sqlx::postgres::PgRow,
    cluster_identifier: Option<&str>,
    now: DateTime<Utc>,
) -> Option<K8sRunnerInfo> {
    let id: Uuid = row.try_get("_id").ok()?;
    let name: String = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .unwrap_or_else(|| "Runner".to_string());
    let conn: String = row
        .try_get::<Option<String>, _>("connectionStatus")
        .ok()
        .flatten()
        .unwrap_or_default();
    let last_alive: Option<DateTime<Utc>> = row.try_get("lastAlive").ok().flatten();
    let can_run_ai = row
        .try_get::<Option<bool>, _>("canRunAiCommands")
        .ok()
        .flatten()
        .unwrap_or(false);
    let host_info: Option<Value> = row.try_get("hostInfo").ok().flatten();
    let posture = parse_k8s_runner_posture(host_info.as_ref());
    let is_online = is_agent_row_online(&conn, last_alive, now);
    let is_legacy_for_cluster = is_kubernetes_agent_runner_name(Some(&name))
        && is_in_cluster_posture_for_cluster(posture.as_ref(), cluster_identifier);
    Some(K8sRunnerInfo {
        id,
        name,
        is_online,
        last_alive,
        can_run_ai,
        posture,
        is_legacy_for_cluster,
    })
}

fn append_k8s_policy_gaps(
    gaps: &mut Vec<Value>,
    is_investigation_enabled: bool,
    remediation_mode: &str,
    is_set_by_agent: bool,
    gates: &ProjectAiGates,
) {
    if !is_investigation_enabled {
        gaps.push(k8s_gap(
            "investigation_disabled",
            "AI investigation is turned off for this cluster",
            "OneUptime AI will investigate incidents and alerts on this cluster with OneUptime data only — it will not run kubectl.",
            if is_set_by_agent {
                "Set aiAgent.investigation=true on the Kubernetes agent chart."
            } else {
                "Turn on \"Investigate with kubectl\" on the cluster's AI agent page (AI → Agent)."
            },
            "investigation",
        ));
    }

    if remediation_mode == "Disabled" {
        gaps.push(k8s_gap(
            "remediation_disabled",
            "AI fixes are turned off for this cluster",
            "OneUptime AI will diagnose but never propose or apply a fix on this cluster.",
            if is_set_by_agent {
                "Set aiAgent.fixes to ask-for-approval, automatic or bypass-approval on the Kubernetes agent chart."
            } else {
                "Set \"Fixes\" to \"Ask for approval\", \"Automatic\" or \"Bypass approval\" on the cluster's AI agent page (AI → Agent)."
            },
            "remediation",
        ));
    }

    if !gates.is_ai_enabled {
        gaps.push(k8s_gap(
            "project_ai_disabled",
            "AI is disabled for this project",
            "OneUptime AI is switched off at the project level.",
            "Enable AI under Project Settings → AI → AI Features.",
            "both",
        ));
    }

    if !gates.has_llm_provider {
        gaps.push(k8s_gap(
            "llm_provider_missing",
            "No LLM provider is configured",
            "OneUptime AI needs an LLM provider to investigate or remediate anything.",
            "Add an LLM provider under Project Settings → AI → LLM Providers (or use OneUptime AI credits).",
            "both",
        ));
    }

    if let Some(blocker) = &gates.ai_balance_blocker {
        gaps.push(k8s_gap(
            "ai_balance_insufficient",
            "The project is out of AI credits",
            blocker,
            "Add AI credits or turn on auto-recharge under Project Settings → Billing → AI Balance.",
            "both",
        ));
    }
}

/// Computes `KubernetesClusterAiAccessStatus` from PostgreSQL (matching Node's
/// `KubernetesClusterAiAccessService.getStatusForClusterModel`).
pub(super) async fn build_k8s_ai_access_status_pg(
    pool: &PgPool,
    project_id: Uuid,
    cluster_id: Uuid,
    billing_enabled: bool,
) -> Result<Option<K8sStatusOutput>, DomainError> {
    let cluster_row = sqlx::query(
        r#"SELECT "_id", "name", "clusterIdentifier", "aiAccessRunnerId",
                  "isAiInvestigationEnabled", "aiRemediationMode",
                  "aiKubectlCommandAllowlist", "aiAccessLastVerifiedAt",
                  "aiAccessLastError", "aiAccessConfiguredAt"
           FROM "KubernetesCluster"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
           LIMIT 1"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let Some(cluster_row) = cluster_row else {
        return Ok(None);
    };

    let cluster_name_raw: Option<String> = cluster_row.try_get("name").ok().flatten();
    let cluster_identifier: Option<String> =
        cluster_row.try_get("clusterIdentifier").ok().flatten();
    let cluster_name = cluster_name_raw
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            cluster_identifier
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
        .unwrap_or("cluster")
        .to_string();
    let bound_runner_id: Option<Uuid> = cluster_row.try_get("aiAccessRunnerId").ok().flatten();
    let is_investigation_enabled = cluster_row
        .try_get::<Option<bool>, _>("isAiInvestigationEnabled")
        .ok()
        .flatten()
        .unwrap_or(false);
    let remediation_mode_raw: Option<String> =
        cluster_row.try_get("aiRemediationMode").ok().flatten();
    let remediation_mode = normalize_remediation_mode(remediation_mode_raw.as_deref());
    let allowlist_raw: Option<Value> = cluster_row
        .try_get("aiKubectlCommandAllowlist")
        .ok()
        .flatten();
    let kubectl_allowlist = normalize_allowlist(allowlist_raw.as_ref());
    let last_verified_at: Option<DateTime<Utc>> =
        cluster_row.try_get("aiAccessLastVerifiedAt").ok().flatten();
    let last_error: Option<String> = cluster_row
        .try_get::<Option<String>, _>("aiAccessLastError")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    let has_configured_at = cluster_row
        .try_get::<Option<DateTime<Utc>>, _>("aiAccessConfiguredAt")
        .ok()
        .flatten()
        .is_some();

    let now = Utc::now();
    let gates = load_project_ai_gates(pool, project_id, billing_enabled).await;

    let agent_row = sqlx::query(
        r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt",
                  "lastRegisteredAt", "lastRefusedRegistrationAt",
                  "lastRefusedRegistrationReason", "posture"
           FROM "KubernetesAiAgent"
           WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
           ORDER BY "lastAliveAt" DESC NULLS LAST, "updatedAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(cluster_id)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let bound_runner_row = if let Some(rid) = bound_runner_id {
        sqlx::query(
            r#"SELECT "_id", "name", "lastAlive", "connectionStatus",
                      "canRunAiCommands", "hostInfo"
               FROM "Runner"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(rid)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
    } else {
        None
    };

    let agent_info = agent_row
        .as_ref()
        .and_then(|row| parse_k8s_agent_row(row, now));
    let runner_info = bound_runner_row
        .as_ref()
        .and_then(|row| parse_k8s_runner_row(row, cluster_identifier.as_deref(), now));
    let legacy_runner = runner_info.as_ref().filter(|r| r.is_legacy_for_cluster);

    let resolved_target = if let Some(a) = agent_info.as_ref().filter(|a| a.is_online) {
        K8sResolvedTarget::AiAgent {
            id: a.id,
            is_online: true,
        }
    } else if let Some(r) = legacy_runner.filter(|r| r.is_online) {
        K8sResolvedTarget::LegacyRunner {
            id: r.id,
            name: r.name.clone(),
            is_online: true,
        }
    } else if let Some(a) = agent_info.as_ref() {
        K8sResolvedTarget::AiAgent {
            id: a.id,
            is_online: false,
        }
    } else if let Some(r) = legacy_runner {
        K8sResolvedTarget::LegacyRunner {
            id: r.id,
            name: r.name.clone(),
            is_online: false,
        }
    } else {
        K8sResolvedTarget::None
    };

    let target_eval = evaluate_k8s_target_access(
        &resolved_target,
        agent_info.as_ref(),
        legacy_runner,
        bound_runner_id,
        runner_info.is_some(),
        cluster_identifier.as_deref(),
        remediation_mode,
    );
    let mut gaps = target_eval.gaps;
    let runner_summary = target_eval.runner_summary;
    let access_method = target_eval.access_method;
    let transport_gap = target_eval.transport_gap;

    let ai_settings_source = compute_ai_settings_source(
        agent_info.as_ref().and_then(|a| a.posture.as_ref()),
        has_configured_at,
    );
    append_k8s_policy_gaps(
        &mut gaps,
        is_investigation_enabled,
        remediation_mode,
        ai_settings_source != "oneuptime",
        &gates,
    );

    let blocks_investigation = gaps.iter().any(|g| {
        matches!(
            g.get("blocks").and_then(Value::as_str),
            Some("investigation" | "both")
        )
    });
    let blocks_remediation = gaps.iter().any(|g| {
        matches!(
            g.get("blocks").and_then(Value::as_str),
            Some("remediation" | "both")
        )
    });

    let mut out = Map::new();
    out.insert("clusterId".to_string(), json!(cluster_id.to_string()));
    out.insert("clusterName".to_string(), json!(cluster_name));
    if let Some(cid) = &cluster_identifier {
        out.insert("clusterIdentifier".to_string(), json!(cid));
    }
    out.insert("runner".to_string(), runner_summary);
    out.insert("accessMethod".to_string(), json!(access_method));
    out.insert(
        "aiAgent".to_string(),
        agent_info.map_or(Value::Null, |a| a.summary),
    );
    out.insert(
        "automaticInvestigation".to_string(),
        json!({
            "incidents": gates.auto_investigate_incidents,
            "alerts": gates.auto_investigate_alerts,
        }),
    );
    out.insert(
        "automaticRemediation".to_string(),
        json!({
            "incidents": gates.auto_remediate_incidents,
            "alerts": gates.auto_remediate_alerts,
        }),
    );
    out.insert("kubectlAllowlist".to_string(), json!(kubectl_allowlist));
    out.insert(
        "isInvestigationEnabled".to_string(),
        json!(is_investigation_enabled),
    );
    out.insert("aiSettingsSource".to_string(), json!(ai_settings_source));
    out.insert(
        "isInvestigationReady".to_string(),
        json!(is_investigation_enabled && !blocks_investigation),
    );
    out.insert("remediationMode".to_string(), json!(remediation_mode));
    out.insert(
        "isRemediationReady".to_string(),
        json!(remediation_mode != "Disabled" && !blocks_remediation),
    );
    out.insert("gaps".to_string(), Value::Array(gaps));
    if let Some(t) = last_verified_at {
        out.insert("lastVerifiedAt".to_string(), json!(iso_ms(t)));
    }
    if let Some(err) = last_error {
        out.insert("lastError".to_string(), json!(err));
    }
    out.insert("evaluatedAt".to_string(), json!(iso_ms(now)));

    Ok(Some(K8sStatusOutput {
        json: Value::Object(out),
        target: resolved_target,
        cluster_name,
        cluster_identifier,
        transport_gap,
    }))
}

/// In-memory fallback builder for `KubernetesClusterAiAccessStatus` (unit tests without PG).
pub(super) async fn build_k8s_ai_access_status_mem(
    state: &CoreDomainState,
    project_id: &str,
    cluster_id: &str,
) -> Result<Value, DomainError> {
    let agent = state
        .store
        .get_resource_ai_agent(project_id, "kubernetes-cluster", cluster_id)
        .await?;
    let now = Utc::now();
    let mut gaps = Vec::new();
    let (runner, ai_agent, access_method) = match agent {
        Some(rec) => {
            let conn = if rec.connected {
                "connected"
            } else {
                "disconnected"
            };
            if !rec.connected {
                gaps.push(k8s_gap(
                    "ai_agent_offline",
                    "The Kubernetes AI agent is offline",
                    "The Kubernetes AI agent is disconnected.",
                    "Check the agent's pod logs.",
                    "both",
                ));
            }
            let summary = json!({
                "id": cluster_id,
                "isOnline": rec.connected,
                "connectionStatus": conn,
            });
            let runner_val = json!({
                "id": cluster_id,
                "name": KUBERNETES_AI_AGENT_DISPLAY_NAME,
                "kind": "ai_agent",
                "isOnline": rec.connected,
                "canRunAiCommands": true,
            });
            (runner_val, summary, "in_cluster")
        }
        None => {
            gaps.push(k8s_gap(
                "ai_agent_not_connected",
                "The Kubernetes AI agent is not connected",
                "No Kubernetes AI agent has connected for this cluster yet.",
                "Install the Kubernetes AI agent (--set aiAgent.enabled=true).",
                "both",
            ));
            (Value::Null, Value::Null, "none")
        }
    };
    gaps.push(k8s_gap(
        "investigation_disabled",
        "AI investigation is turned off for this cluster",
        "OneUptime AI will not run kubectl on this cluster.",
        "Turn on AI investigation on the cluster's AI agent page.",
        "investigation",
    ));
    gaps.push(k8s_gap(
        "remediation_disabled",
        "AI fixes are turned off for this cluster",
        "OneUptime AI will not propose or apply fixes on this cluster.",
        "Set Fixes on the cluster's AI agent page.",
        "remediation",
    ));
    Ok(json!({
        "clusterId": cluster_id,
        "clusterName": cluster_id,
        "runner": runner,
        "accessMethod": access_method,
        "aiAgent": ai_agent,
        "automaticInvestigation": { "incidents": false, "alerts": false },
        "automaticRemediation": { "incidents": false, "alerts": false },
        "kubectlAllowlist": [],
        "isInvestigationEnabled": false,
        "aiSettingsSource": "oneuptime",
        "isInvestigationReady": false,
        "remediationMode": "Disabled",
        "isRemediationReady": false,
        "gaps": gaps,
        "evaluatedAt": iso_ms(now),
    }))
}

/// Loads the resource's AI-access metadata row from its PostgreSQL table.
struct LoadedResourceRow {
    name: String,
    identifier: String,
    is_investigation_enabled: bool,
    remediation_mode: &'static str,
    allowlist: Vec<String>,
    configured_at: Option<DateTime<Utc>>,
    last_verified_at: Option<DateTime<Utc>>,
    last_error: Option<String>,
    has_cloud_connection: bool,
}

fn select_resource_row_sql(kind: AiResourceKind) -> &'static str {
    match kind {
        AiResourceKind::AwsAccount
        | AiResourceKind::AzureSubscription
        | AiResourceKind::GoogleCloudProject => {
            r#"SELECT "name", "accountId" AS "ident", "cloudConnectionId",
                      "isAiInvestigationEnabled", "aiRemediationMode",
                      "aiCommandAllowlist", "aiAccessConfiguredAt",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "CloudAccount"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                 AND LOWER(COALESCE("provider", '')) = $3
               LIMIT 1"#
        }
        AiResourceKind::DockerHost => {
            r#"SELECT "name", "hostIdentifier" AS "ident", NULL::uuid AS "cloudConnectionId",
                      "isAiInvestigationEnabled", "aiRemediationMode",
                      "aiCommandAllowlist", "aiAccessConfiguredAt",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "DockerHost"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#
        }
        AiResourceKind::PodmanHost => {
            r#"SELECT "name", "hostIdentifier" AS "ident", NULL::uuid AS "cloudConnectionId",
                      "isAiInvestigationEnabled", "aiRemediationMode",
                      "aiCommandAllowlist", "aiAccessConfiguredAt",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "PodmanHost"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#
        }
        AiResourceKind::Host => {
            r#"SELECT "name", "hostIdentifier" AS "ident", NULL::uuid AS "cloudConnectionId",
                      "isAiInvestigationEnabled", "aiRemediationMode",
                      "aiCommandAllowlist", "aiAccessConfiguredAt",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "Host"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#
        }
        AiResourceKind::XcpNgPool => {
            r#"SELECT "name", "poolIdentifier" AS "ident", NULL::uuid AS "cloudConnectionId",
                      "isAiInvestigationEnabled", "aiRemediationMode",
                      "aiCommandAllowlist", "aiAccessConfiguredAt",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "XcpNgPool"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#
        }
        AiResourceKind::DatabaseServer => {
            r#"SELECT "name", COALESCE("databaseIdentifier", "serverAddress") AS "ident",
                      NULL::uuid AS "cloudConnectionId",
                      "isAiInvestigationEnabled", "aiRemediationMode",
                      "aiCommandAllowlist", "aiAccessConfiguredAt",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "DatabaseServer"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#
        }
        AiResourceKind::DockerSwarmCluster => {
            r#"SELECT "name", "name" AS "ident", NULL::uuid AS "cloudConnectionId",
                      "isAiInvestigationEnabled", "aiRemediationMode",
                      "aiCommandAllowlist", "aiAccessConfiguredAt",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "DockerSwarmCluster"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#
        }
        AiResourceKind::ProxmoxCluster => {
            r#"SELECT "name", "name" AS "ident", NULL::uuid AS "cloudConnectionId",
                      "isAiInvestigationEnabled", "aiRemediationMode",
                      "aiCommandAllowlist", "aiAccessConfiguredAt",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "ProxmoxCluster"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#
        }
        AiResourceKind::VMwareVCenter => {
            r#"SELECT "name", "name" AS "ident", NULL::uuid AS "cloudConnectionId",
                      "isAiInvestigationEnabled", "aiRemediationMode",
                      "aiCommandAllowlist", "aiAccessConfiguredAt",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "VMwareVCenter"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#
        }
        AiResourceKind::CephCluster => {
            r#"SELECT "name", "name" AS "ident", NULL::uuid AS "cloudConnectionId",
                      "isAiInvestigationEnabled", "aiRemediationMode",
                      "aiCommandAllowlist", "aiAccessConfiguredAt",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "CephCluster"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#
        }
        AiResourceKind::OpenStackCloud => {
            r#"SELECT "name", "name" AS "ident", NULL::uuid AS "cloudConnectionId",
                      "isAiInvestigationEnabled", "aiRemediationMode",
                      "aiCommandAllowlist", "aiAccessConfiguredAt",
                      "aiAccessLastVerifiedAt", "aiAccessLastError"
               FROM "OpenStackCloud"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
               LIMIT 1"#
        }
    }
}

async fn load_resource_row_pg(
    pool: &PgPool,
    kind: AiResourceKind,
    project_id: Uuid,
    resource_id: Uuid,
) -> Result<Option<LoadedResourceRow>, DomainError> {
    let sql = select_resource_row_sql(kind);

    let mut q = sqlx::query(sql).bind(resource_id).bind(project_id);
    if let Some(provider) = kind.cloud_provider() {
        q = q.bind(provider);
    }
    let row = q
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    let Some(row) = row else {
        return Ok(None);
    };

    let ident = row
        .try_get::<Option<String>, _>("ident")
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| resource_id.to_string());
    let name = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| ident.clone());
    let cloud_conn_id: Option<Uuid> = row.try_get("cloudConnectionId").ok().flatten();
    let is_investigation_enabled = row
        .try_get::<Option<bool>, _>("isAiInvestigationEnabled")
        .ok()
        .flatten()
        .unwrap_or(false);
    let remediation_raw: Option<String> = row.try_get("aiRemediationMode").ok().flatten();
    let allowlist_raw: Option<Value> = row.try_get("aiCommandAllowlist").ok().flatten();
    let configured_at: Option<DateTime<Utc>> = row.try_get("aiAccessConfiguredAt").ok().flatten();
    let last_verified_at: Option<DateTime<Utc>> =
        row.try_get("aiAccessLastVerifiedAt").ok().flatten();
    let last_error: Option<String> = row
        .try_get::<Option<String>, _>("aiAccessLastError")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());

    Ok(Some(LoadedResourceRow {
        name,
        identifier: ident,
        is_investigation_enabled,
        remediation_mode: normalize_remediation_mode(remediation_raw.as_deref()),
        allowlist: normalize_allowlist(allowlist_raw.as_ref()),
        configured_at,
        last_verified_at,
        last_error,
        has_cloud_connection: cloud_conn_id.is_some(),
    }))
}

/// Computes `ResourceAiAccessStatus` from PostgreSQL (matching Node's
/// `ResourceAiAccessService.buildStatus`).
pub(super) async fn build_resource_ai_access_status_pg(
    pool: &PgPool,
    kind: AiResourceKind,
    project_id: Uuid,
    resource_id: Uuid,
    billing_enabled: bool,
) -> Result<Option<ResourceStatusOutput>, DomainError> {
    let Some(res) = load_resource_row_pg(pool, kind, project_id, resource_id).await? else {
        return Ok(None);
    };
    let now = Utc::now();
    let gates = load_project_ai_gates(pool, project_id, billing_enabled).await;
    let normalized_type = kind.as_str().to_ascii_lowercase();
    let agent_row = sqlx::query(
        r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt",
                  "lastRegisteredAt", "lastRefusedRegistrationAt",
                  "lastRefusedRegistrationReason", "posture", "resourceIdentifier"
           FROM "ResourceAiAgent"
           WHERE "projectId" = $1
             AND "resourceId" = $2
             AND LOWER(REPLACE(REPLACE("resourceType", '-', ''), '_', '')) = $3
             AND "deletedAt" IS NULL
           ORDER BY "lastAliveAt" DESC NULLS LAST, "updatedAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(resource_id)
    .bind(&normalized_type)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten();

    let is_cloud = kind.is_cloud_account();
    let agent_blocks_inv = !is_cloud;
    let agent_name = kind.agent_display_name();
    let noun = kind.sentence_name();
    let page = format!("the {noun}'s AI agent page (AI → AI agent)");

    let mut gaps: Vec<Value> = Vec::new();
    let mut online_agent_id: Option<Uuid> = None;
    let mut transport_gap: Option<(String, String)> = None;
    let mut parsed_posture: Option<Value> = None;
    let mut agent_resource_ident: Option<String> = None;

    let agent_summary = if let Some(row) = agent_row {
        let aid: Uuid = row
            .try_get("_id")
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let conn_raw: String = row
            .try_get::<Option<String>, _>("connectionStatus")
            .ok()
            .flatten()
            .unwrap_or_else(|| "disconnected".to_string());
        let conn = if conn_raw.eq_ignore_ascii_case("connected") {
            "connected"
        } else {
            "disconnected"
        };
        let last_alive: Option<DateTime<Utc>> = row.try_get("lastAliveAt").ok().flatten();
        let last_reg: Option<DateTime<Utc>> = row.try_get("lastRegisteredAt").ok().flatten();
        let agent_ver: Option<String> = row.try_get("agentVersion").ok().flatten();
        let ref_at: Option<DateTime<Utc>> = row.try_get("lastRefusedRegistrationAt").ok().flatten();
        let ref_reason: Option<String> =
            row.try_get("lastRefusedRegistrationReason").ok().flatten();
        let raw_posture: Option<Value> = row.try_get("posture").ok().flatten();
        agent_resource_ident = row
            .try_get::<Option<String>, _>("resourceIdentifier")
            .ok()
            .flatten()
            .filter(|s| !s.trim().is_empty());
        parsed_posture = parse_resource_agent_posture(raw_posture.as_ref());
        let is_online = is_agent_row_online(conn, last_alive, now);
        if is_online {
            online_agent_id = Some(aid);
        }

        if !is_online {
            let last_text = last_alive
                .map(iso_ms)
                .unwrap_or_else(|| "an unknown time".to_string());
            let signed_off = if conn == "disconnected" {
                " and then signed off (it was stopped, restarted or reset)"
            } else {
                ""
            };
            let title = format!("The {agent_name} is offline");
            let next = format!(
                "It last reported in at {last_text}{signed_off}. Check that its container is running and can reach your OneUptime URL (its logs say why it cannot)."
            );
            transport_gap = Some((title.clone(), next.clone()));
            gaps.push(resource_gap(
                "ai_agent_offline",
                &title,
                &next,
                agent_blocks_inv,
                true,
            ));
        } else {
            let posture_ok = parsed_posture
                .as_ref()
                .and_then(|p| p.get("resourceType"))
                .and_then(Value::as_str)
                == Some(kind.as_str());
            if !posture_ok {
                let title =
                    format!("The {agent_name} has not reported that it can reach this {noun}");
                let next = format!(
                    "Wait for its next report (within a minute), or reset the agent on {page}."
                );
                transport_gap = Some((title.clone(), next.clone()));
                gaps.push(resource_gap(
                    "ai_agent_unreachable_resource",
                    &title,
                    &next,
                    agent_blocks_inv,
                    true,
                ));
            } else if parsed_posture
                .as_ref()
                .and_then(|p| p.get("reachable"))
                .and_then(Value::as_bool)
                == Some(false)
            {
                let reach_err = parsed_posture
                    .as_ref()
                    .and_then(|p| p.get("reachError"))
                    .and_then(Value::as_str)
                    .map(|e| format!(": {e}"))
                    .unwrap_or_default();
                let title = format!("The {agent_name} cannot reach this {noun}");
                let next = format!(
                    "Its last check failed{reach_err}. Check {}, then use \"Test connection\" on {page}.",
                    kind.reach_hint()
                );
                transport_gap = Some((title.clone(), next.clone()));
                gaps.push(resource_gap(
                    "ai_agent_unreachable_resource",
                    &title,
                    &next,
                    agent_blocks_inv,
                    true,
                ));
            }
        }

        json!({
            "agentId": aid.to_string(),
            "connectionStatus": conn,
            "isOnline": is_online,
            "agentVersion": agent_ver,
            "lastAliveAt": last_alive.map(iso_ms),
            "lastRegisteredAt": last_reg.map(iso_ms),
            "posture": parsed_posture,
            "lastRefusedRegistrationAt": ref_at.map(iso_ms),
            "lastRefusedRegistrationReason": ref_reason,
        })
    } else {
        let title = format!("No {agent_name} is connected");
        let next = format!("Install the {agent_name} from {page}.");
        transport_gap = Some((title.clone(), next.clone()));
        gaps.push(resource_gap(
            "ai_agent_not_connected",
            &title,
            &next,
            agent_blocks_inv,
            true,
        ));
        Value::Null
    };

    let ai_settings_source =
        compute_ai_settings_source(parsed_posture.as_ref(), res.configured_at.is_some());
    append_resource_policy_gaps(
        &mut gaps,
        &ResourcePolicyGapInput {
            kind,
            res: &res,
            parsed_posture: parsed_posture.as_ref(),
            has_agent: !agent_summary.is_null(),
            agent_is_online: online_agent_id.is_some(),
            ai_settings_source,
            gates: &gates,
        },
    );

    let blocks_inv = gaps
        .iter()
        .any(|g| g.get("blocksInvestigation").and_then(Value::as_bool) == Some(true));
    let blocks_rem = gaps
        .iter()
        .any(|g| g.get("blocksRemediation").and_then(Value::as_bool) == Some(true));

    let status_json = json!({
        "resourceType": kind.as_str(),
        "resourceId": resource_id.to_string(),
        "resourceName": res.name,
        "isAiInvestigationEnabled": res.is_investigation_enabled,
        "aiRemediationMode": res.remediation_mode,
        "aiSettingsSource": ai_settings_source,
        "aiCommandAllowlist": res.allowlist,
        "aiAccessConfiguredAt": res.configured_at.map(iso_ms),
        "aiAccessLastVerifiedAt": res.last_verified_at.map(iso_ms),
        "aiAccessLastError": res.last_error,
        "agent": agent_summary,
        "gaps": gaps,
        "isInvestigationReady": res.is_investigation_enabled && !blocks_inv,
        "isRemediationReady": res.remediation_mode != "Disabled" && !blocks_rem,
        "automaticRemediation": {
            "incidents": gates.auto_remediate_incidents,
            "alerts": gates.auto_remediate_alerts,
        },
    });

    Ok(Some(ResourceStatusOutput {
        json: status_json,
        resource_name: res.name,
        resource_identifier: agent_resource_ident.unwrap_or(res.identifier),
        online_agent_id,
        transport_gap,
    }))
}

struct ResourcePolicyGapInput<'a> {
    kind: AiResourceKind,
    res: &'a LoadedResourceRow,
    parsed_posture: Option<&'a Value>,
    has_agent: bool,
    agent_is_online: bool,
    ai_settings_source: &'a str,
    gates: &'a ProjectAiGates,
}

fn append_resource_policy_gaps(gaps: &mut Vec<Value>, input: &ResourcePolicyGapInput<'_>) {
    let ResourcePolicyGapInput {
        kind,
        res,
        parsed_posture,
        has_agent,
        agent_is_online,
        ai_settings_source,
        gates,
    } = *input;
    let is_cloud = kind.is_cloud_account();
    let agent_name = kind.agent_display_name();
    let noun = kind.sentence_name();
    let page = format!("the {noun}'s AI agent page (AI → AI agent)");
    let is_set_by_agent = ai_settings_source != "oneuptime";

    if is_cloud && !res.has_cloud_connection {
        gaps.push(resource_gap(
            "cloud_connection_missing",
            &format!("No cloud connection reads this {noun}"),
            "Connect it under Cloud → Connect: investigations read the account live through its read-only connection.",
            true,
            false,
        ));
    }
    if !res.is_investigation_enabled {
        gaps.push(resource_gap(
            "investigation_disabled",
            &format!("AI investigation is turned off for this {noun}"),
            &if is_set_by_agent {
                format!(
                    "Set ONEUPTIME_AI_INVESTIGATION=true where the {agent_name} runs and restart it; {page} shows how."
                )
            } else {
                format!("Turn on AI investigation on {page}.")
            },
            true,
            false,
        ));
    }
    if res.remediation_mode == "Disabled" {
        gaps.push(resource_gap(
            "remediation_disabled",
            &format!("AI fixes are turned off for this {noun}"),
            &if is_set_by_agent {
                format!(
                    "Set ONEUPTIME_AI_FIXES to ask-for-approval, automatic or bypass-approval (and ONEUPTIME_AI_ALLOW_WRITES=true) where the {agent_name} runs and restart it; {page} shows how."
                )
            } else {
                format!("Set \"Fixes\" to \"Ask for approval\", \"Automatic\" or \"Bypass approval\" on {page}.")
            },
            false,
            true,
        ));
    } else if has_agent {
        let allow_writes = parsed_posture
            .and_then(|p| p.get("allowWrites"))
            .and_then(Value::as_bool)
            == Some(true);
        if !allow_writes {
            let next = parsed_posture
                .and_then(|p| p.get("writesOffReason"))
                .and_then(Value::as_str)
                .map(|r| format!("{r} Then restart the {agent_name}."))
                .unwrap_or_else(|| {
                    format!(
                        "Set ONEUPTIME_AI_ALLOW_WRITES=true on the {agent_name} and restart it (ONEUPTIME_AI_WRITE_TARGETS limits what it may change)."
                    )
                });
            gaps.push(resource_gap(
                "remediation_write_access_missing",
                &format!("The {agent_name} is read-only"),
                &next,
                false,
                true,
            ));
        } else if matches!(
            kind,
            AiResourceKind::OpenStackCloud | AiResourceKind::XcpNgPool
        ) && parsed_posture
            .and_then(|p| p.get("details"))
            .and_then(|d| d.get("writeCredentialWorks"))
            .and_then(Value::as_bool)
            == Some(false)
        {
            let is_xcp = kind == AiResourceKind::XcpNgPool;
            let problem = parsed_posture
                .and_then(|p| p.get("details"))
                .and_then(|d| d.get("writeCredentialProblem"))
                .and_then(Value::as_str)
                .unwrap_or(if is_xcp {
                    "Xen Orchestra refused it. Make a new token for changes."
                } else {
                    "It did not log in. Make a new application credential for changes."
                });
            gaps.push(resource_gap(
                "remediation_write_access_missing",
                &format!(
                    "The {agent_name}'s {} for changes does not work",
                    if is_xcp { "token" } else { "credential" }
                ),
                problem,
                false,
                true,
            ));
        }
    }

    if is_cloud && agent_is_online {
        if let (Some((write_path_name, detail_key, _)), Some(posture)) =
            (kind.cloud_write_path_meta(), parsed_posture)
        {
            let details = posture.get("details").and_then(Value::as_object);
            let has_cloud_provider = details
                .and_then(|d| d.get("cloudProvider"))
                .and_then(Value::as_str)
                .is_some();
            let allow_writes = posture.get("allowWrites").and_then(Value::as_bool) == Some(true);
            let reachable = posture.get("reachable").and_then(Value::as_bool) == Some(true);
            let has_settings_problem = details
                .and_then(|d| d.get("settingsProblem"))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            let has_write_path = details
                .and_then(|d| d.get(detail_key))
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            if has_cloud_provider
                && allow_writes
                && reachable
                && !has_settings_problem
                && !has_write_path
            {
                gaps.push(resource_gap(
                    "cloud_agent_changes_as_itself",
                    &format!("The {agent_name} makes its changes as the identity it reads with"),
                    &format!(
                        "Run its setup command again from Change on {page}: it gives the changes a {write_path_name} of their own, and leaves the agent's own identity with the reads alone."
                    ),
                    false,
                    false,
                ));
            }
        }
    }

    if !gates.is_ai_enabled {
        gaps.push(resource_gap(
            "ai_disabled_for_project",
            "AI is disabled for this project",
            "Enable AI under Project Settings → AI → AI Features.",
            true,
            true,
        ));
    }
    if !gates.has_llm_provider {
        gaps.push(resource_gap(
            "llm_provider_missing",
            "No LLM provider is configured",
            "Add an LLM provider under Project Settings → AI → LLM Providers (or use OneUptime AI credits).",
            true,
            true,
        ));
    }
    if gates.ai_balance_blocker.is_some() {
        gaps.push(resource_gap(
            "ai_balance_insufficient",
            "The project is out of AI credits",
            "Add AI credits or turn on auto-recharge under Project Settings → Billing → AI Balance.",
            true,
            true,
        ));
    }
}

/// In-memory fallback builder for `ResourceAiAccessStatus` (unit tests without PG).
pub(super) async fn build_resource_ai_access_status_mem(
    state: &CoreDomainState,
    kind: AiResourceKind,
    project_id: &str,
    resource_id: &str,
) -> Result<Value, DomainError> {
    let agent = match state
        .store
        .get_resource_ai_agent(project_id, kind.as_str(), resource_id)
        .await?
    {
        Some(a) => Some(a),
        None => {
            state
                .store
                .get_resource_ai_agent(project_id, &kind.as_str().to_ascii_lowercase(), resource_id)
                .await?
        }
    };
    let agent_blocks_inv = !kind.is_cloud_account();
    let mut gaps = Vec::new();
    let agent_summary = match agent {
        Some(rec) => {
            let conn = if rec.connected {
                "connected"
            } else {
                "disconnected"
            };
            if !rec.connected {
                gaps.push(resource_gap(
                    "ai_agent_offline",
                    &format!("The {} is offline", kind.agent_display_name()),
                    "Check that its container is running.",
                    agent_blocks_inv,
                    true,
                ));
            }
            json!({
                "agentId": resource_id,
                "connectionStatus": conn,
                "isOnline": rec.connected,
                "agentVersion": Value::Null,
                "lastAliveAt": Value::Null,
                "lastRegisteredAt": Value::Null,
                "posture": Value::Null,
                "lastRefusedRegistrationAt": Value::Null,
                "lastRefusedRegistrationReason": Value::Null,
            })
        }
        None => {
            gaps.push(resource_gap(
                "ai_agent_not_connected",
                &format!("No {} is connected", kind.agent_display_name()),
                &format!("Install the {}.", kind.agent_display_name()),
                agent_blocks_inv,
                true,
            ));
            Value::Null
        }
    };
    gaps.push(resource_gap(
        "investigation_disabled",
        &format!(
            "AI investigation is turned off for this {}",
            kind.sentence_name()
        ),
        "Turn on AI investigation on the resource's AI agent page.",
        true,
        false,
    ));
    gaps.push(resource_gap(
        "remediation_disabled",
        &format!("AI fixes are turned off for this {}", kind.sentence_name()),
        "Set Fixes on the resource's AI agent page.",
        false,
        true,
    ));
    Ok(json!({
        "resourceType": kind.as_str(),
        "resourceId": resource_id,
        "resourceName": resource_id,
        "isAiInvestigationEnabled": false,
        "aiRemediationMode": "Disabled",
        "aiSettingsSource": "oneuptime",
        "aiCommandAllowlist": [],
        "aiAccessConfiguredAt": Value::Null,
        "aiAccessLastVerifiedAt": Value::Null,
        "aiAccessLastError": Value::Null,
        "agent": agent_summary,
        "gaps": gaps,
        "isInvestigationReady": false,
        "isRemediationReady": false,
        "automaticRemediation": { "incidents": false, "alerts": false },
    }))
}
