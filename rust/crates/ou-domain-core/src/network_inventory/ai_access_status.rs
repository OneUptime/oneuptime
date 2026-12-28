//! Readiness status builders, project AI gate checks, agent auth cache invalidation, and
//! runner pending-job wake hints for `KubernetesClusterAiAccessAPI` and `ResourceAiAccessAPI`
//! (`#16545`, `#16548`).

use super::ai_access_types::{
    is_in_cluster_posture_for_cluster, is_kubernetes_agent_runner_name, normalize_allowlist,
    normalize_remediation_mode, parse_k8s_agent_posture, parse_k8s_runner_posture,
    parse_resource_agent_posture, AiResourceKind, K8S_AI_AGENT_AUTH_CACHE_PREFIX,
    KUBERNETES_AI_AGENT_DISPLAY_NAME, RESOURCE_AI_AGENT_AUTH_CACHE_PREFIX,
};
use crate::state::{CoreDomainConfig, CoreDomainState};
use crate::DomainError;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_model_hooks::resource_ai_access::settings::{Place, SettingsSource};
use ou_model_hooks::resource_ai_access::{cluster_steps, readiness};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::time::Duration as StdDuration;
use uuid::Uuid;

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

/// Loads project-wide AI enablement, LLM provider, AI credit balance, and automatic flags. What
/// cannot be read is an error, not a project without it.
pub(super) async fn load_project_ai_gates(
    pool: &PgPool,
    project_id: Uuid,
    billing_enabled: bool,
) -> Result<ProjectAiGates, DomainError> {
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
    .map_err(|e| DomainError::Internal(e.to_string()))?;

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
    .map_err(|e| DomainError::Internal(e.to_string()))?;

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

    Ok(ProjectAiGates {
        is_ai_enabled,
        has_llm_provider,
        ai_balance_blocker,
        auto_investigate_incidents: auto_inv_inc,
        auto_investigate_alerts: auto_inv_alert,
        auto_remediate_incidents: auto_rem_inc,
        auto_remediate_alerts: auto_rem_alert,
    })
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

/// A gap as the API sends it (`ResourceAiAccessGap`).
fn resource_gap(gap: &readiness::Gap) -> Value {
    json!({
        "code": gap.code,
        "title": gap.title,
        "nextStep": gap.next_step,
        "blocksInvestigation": gap.blocks_investigation,
        "blocksRemediation": gap.blocks_fixes,
    })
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
    is_bound_runner_gone: bool,
    cluster_identifier: Option<&str>,
    remediation_mode: &str,
    server_version: &str,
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
                let last_text = readiness::last_report(last_alive);
                let desc = if conn_status == "disconnected" {
                    format!(
                        "The Kubernetes AI agent signed off after its last report at {last_text}: it was stopped, uninstalled, turned off with aiAgent.enabled=false, or reset, or its pod is being replaced."
                    )
                } else {
                    format!("The Kubernetes AI agent last reported in at {last_text}.")
                };
                let next = cluster_steps::check_the_agent(pod_ns);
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
                let next = cluster_steps::reset_the_agent();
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
                    "The Kubernetes AI agent was installed without write access, so it cannot apply fixes.",
                    &cluster_steps::let_the_agent_make_changes(),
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
        K8sResolvedTarget::LegacyRunner {
            name, is_online, ..
        } => {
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
                let next = cluster_steps::replace_the_runner(server_version);
                let last = readiness::last_report(legacy_runner.and_then(|r| r.last_alive));
                let title = "The previous in-cluster Runner is offline";
                transport_issue = Some((title.to_string(), next.clone()));
                gaps.push(k8s_gap(
                    "runner_offline",
                    title,
                    &format!("Runner \"{name}\" last reported in at {last}."),
                    &next,
                    "both",
                ));
            }
            if !can_run_ai {
                let next = cluster_steps::choose_the_runner_again();
                let title = "The Runner does not accept AI commands";
                if transport_issue.is_none() {
                    transport_issue = Some((title.to_string(), next.clone()));
                }
                gaps.push(k8s_gap(
                    "runner_ai_commands_disabled",
                    title,
                    &format!("Runner \"{name}\" does not run OneUptime AI's commands yet, so it will not be served kubectl work."),
                    &next,
                    "both",
                ));
            }
            if remediation_mode != "Disabled" && !allow_writes {
                gaps.push(k8s_gap(
                    "remediation_write_access_missing",
                    "The previous in-cluster Runner is read-only",
                    "The Kubernetes agent was installed without write access, so kubectl changes would be refused by the cluster.",
                    &cluster_steps::let_the_runner_make_changes(),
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
            let (code, title, desc, next) = if is_bound_runner_gone {
                (
                    "runner_missing",
                    "The bound Runner was just deleted",
                    "The Runner this cluster was bound to was deleted while its status was being read.",
                    cluster_steps::read_the_page_again(),
                )
            } else {
                (
                    "ai_agent_not_connected",
                    "The Kubernetes AI agent is not connected",
                    "OneUptime AI runs kubectl on this cluster through the Kubernetes AI agent, and no agent has connected for this cluster yet.",
                    cluster_steps::install_the_agent(server_version),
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
    let is_online = readiness::is_online(Some(conn_norm), last_alive, now);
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
    let is_online = readiness::is_online(Some(&conn), last_alive, now);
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
            &cluster_steps::turn_on_investigation(is_set_by_agent),
            "investigation",
        ));
    }

    if remediation_mode == "Disabled" {
        gaps.push(k8s_gap(
            "remediation_disabled",
            "AI fixes are turned off for this cluster",
            "OneUptime AI will diagnose but never propose or apply a fix on this cluster.",
            &cluster_steps::turn_on_fixes(is_set_by_agent),
            "remediation",
        ));
    }

    if !gates.is_ai_enabled {
        gaps.push(k8s_gap(
            "project_ai_disabled",
            "AI is disabled for this project",
            "OneUptime AI is switched off at the project level.",
            readiness::TURN_AI_ON,
            "both",
        ));
    }

    if !gates.has_llm_provider {
        gaps.push(k8s_gap(
            "llm_provider_missing",
            "No LLM provider is configured",
            "OneUptime AI needs an LLM provider to investigate or remediate anything.",
            readiness::ADD_A_PROVIDER,
            "both",
        ));
    }

    if let Some(blocker) = &gates.ai_balance_blocker {
        gaps.push(k8s_gap(
            "ai_balance_insufficient",
            "The project is out of AI credits",
            blocker,
            readiness::ADD_CREDITS,
            "both",
        ));
    }
}

/// Computes `KubernetesClusterAiAccessStatus` from PostgreSQL (matching Node's
/// `KubernetesClusterAiAccessService.getStatusForClusterModel`).
pub(super) async fn build_k8s_ai_access_status_pg(
    pool: &PgPool,
    config: &CoreDomainConfig,
    project_id: Uuid,
    cluster_id: Uuid,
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
    let gates = load_project_ai_gates(pool, project_id, config.billing_enabled).await?;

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
    .map_err(|e| DomainError::Internal(e.to_string()))?;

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
        .map_err(|e| DomainError::Internal(e.to_string()))?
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
        bound_runner_id.is_some() && runner_info.is_none(),
        cluster_identifier.as_deref(),
        remediation_mode,
        &config.server_version,
    );
    let mut gaps = target_eval.gaps;
    let runner_summary = target_eval.runner_summary;
    let access_method = target_eval.access_method;
    let transport_gap = target_eval.transport_gap;

    let ai_settings_source = SettingsSource::reported(
        Place::KubernetesCluster,
        agent_info.as_ref().and_then(|a| a.posture.as_ref()),
        has_configured_at,
    );
    append_k8s_policy_gaps(
        &mut gaps,
        is_investigation_enabled,
        remediation_mode,
        ai_settings_source.is_agent(),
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
    out.insert(
        "aiSettingsSource".to_string(),
        json!(ai_settings_source.name()),
    );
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
                    &cluster_steps::check_the_agent(None),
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
                &cluster_steps::install_the_agent(&state.config.server_version),
                "both",
            ));
            (Value::Null, Value::Null, "none")
        }
    };
    gaps.push(k8s_gap(
        "investigation_disabled",
        "AI investigation is turned off for this cluster",
        "OneUptime AI will not run kubectl on this cluster.",
        &cluster_steps::turn_on_investigation(false),
        "investigation",
    ));
    gaps.push(k8s_gap(
        "remediation_disabled",
        "AI fixes are turned off for this cluster",
        "OneUptime AI will not propose or apply fixes on this cluster.",
        &cluster_steps::turn_on_fixes(false),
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
    /// The name its collector reports.
    identifier: Option<String>,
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
        .filter(|s| !s.is_empty());
    let name = row
        .try_get::<Option<String>, _>("name")
        .ok()
        .flatten()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| ident.clone())
        .unwrap_or_else(|| resource_id.to_string());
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
    let gates = load_project_ai_gates(pool, project_id, billing_enabled).await?;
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
    .map_err(|e| DomainError::Internal(e.to_string()))?;

    let agent = agent_row
        .map(|row| LoadedResourceAgent::of(&row, now))
        .transpose()?;
    let resource = readiness::Resource {
        kind: kind.policy_kind(),
        id: resource_id,
        identifier: res.identifier.as_deref(),
        is_investigated: res.is_investigation_enabled,
        is_fixed: res.remediation_mode != "Disabled",
        is_configured: res.configured_at.is_some(),
        has_cloud_connection: res.has_cloud_connection,
        agent: agent.as_ref().map(|agent| readiness::Agent {
            connection_status: Some(agent.connection_status),
            last_alive_at: agent.last_alive_at,
            posture: agent.posture.as_ref(),
        }),
        project: readiness::Project {
            is_ai_enabled: gates.is_ai_enabled,
            has_llm_provider: gates.has_llm_provider,
            is_out_of_credits: gates.ai_balance_blocker.is_some(),
        },
    };
    let gaps = readiness::gaps(&resource, now);
    // What a command waits for: the agent that would run it.
    let transport_gap = gaps
        .iter()
        .find(|gap| gap.is_the_agent())
        .map(|gap| (gap.title.clone(), gap.next_step.clone()));
    let status_json = json!({
        "resourceType": kind.as_str(),
        "resourceId": resource_id.to_string(),
        "resourceName": res.name,
        "isAiInvestigationEnabled": res.is_investigation_enabled,
        "aiRemediationMode": res.remediation_mode,
        "aiSettingsSource": readiness::settings_source(&resource).name(),
        "aiCommandAllowlist": res.allowlist,
        "aiAccessConfiguredAt": res.configured_at.map(iso_ms),
        "aiAccessLastVerifiedAt": res.last_verified_at.map(iso_ms),
        "aiAccessLastError": res.last_error,
        "agent": agent.as_ref().map_or(Value::Null, LoadedResourceAgent::summary),
        "gaps": gaps.iter().map(resource_gap).collect::<Vec<_>>(),
        "isInvestigationReady": !gaps.iter().any(|gap| gap.blocks_investigation),
        "isRemediationReady": !gaps.iter().any(|gap| gap.blocks_fixes),
        "automaticRemediation": {
            "incidents": gates.auto_remediate_incidents,
            "alerts": gates.auto_remediate_alerts,
        },
    });

    let online_agent_id = agent
        .as_ref()
        .filter(|agent| agent.is_online)
        .map(|agent| agent.id);
    let resource_identifier = agent
        .and_then(|agent| agent.resource_identifier)
        .or(res.identifier)
        .unwrap_or_else(|| resource_id.to_string());
    Ok(Some(ResourceStatusOutput {
        json: status_json,
        resource_name: res.name,
        resource_identifier,
        online_agent_id,
        transport_gap,
    }))
}

/// The AI agent of a resource, as its row holds it.
struct LoadedResourceAgent {
    id: Uuid,
    /// "connected" or "disconnected".
    connection_status: &'static str,
    is_online: bool,
    last_alive_at: Option<DateTime<Utc>>,
    last_registered_at: Option<DateTime<Utc>>,
    agent_version: Option<String>,
    refused_at: Option<DateTime<Utc>>,
    refused_reason: Option<String>,
    /// What it last reported, as it is stored.
    posture: Option<Value>,
    resource_identifier: Option<String>,
}

impl LoadedResourceAgent {
    fn of(row: &sqlx::postgres::PgRow, now: DateTime<Utc>) -> Result<Self, DomainError> {
        let id = row
            .try_get("_id")
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let status: Option<String> = row.try_get("connectionStatus").ok().flatten();
        let last_alive_at = row.try_get("lastAliveAt").ok().flatten();
        let is_connected = status.is_some_and(|status| status.eq_ignore_ascii_case("connected"));
        let connection_status = if is_connected {
            "connected"
        } else {
            "disconnected"
        };
        let resource_identifier: Option<String> = row.try_get("resourceIdentifier").ok().flatten();
        Ok(Self {
            id,
            connection_status,
            is_online: readiness::is_online(Some(connection_status), last_alive_at, now),
            last_alive_at,
            last_registered_at: row.try_get("lastRegisteredAt").ok().flatten(),
            agent_version: row.try_get("agentVersion").ok().flatten(),
            refused_at: row.try_get("lastRefusedRegistrationAt").ok().flatten(),
            refused_reason: row.try_get("lastRefusedRegistrationReason").ok().flatten(),
            posture: row.try_get("posture").ok().flatten(),
            resource_identifier: resource_identifier.filter(|name| !name.trim().is_empty()),
        })
    }

    /// The agent as the page shows it (`ResourceAiAgentSummary`).
    fn summary(&self) -> Value {
        json!({
            "agentId": self.id.to_string(),
            "connectionStatus": self.connection_status,
            "isOnline": self.is_online,
            "agentVersion": self.agent_version,
            "lastAliveAt": self.last_alive_at.map(iso_ms),
            "lastRegisteredAt": self.last_registered_at.map(iso_ms),
            "posture": parse_resource_agent_posture(self.posture.as_ref()),
            "lastRefusedRegistrationAt": self.refused_at.map(iso_ms),
            "lastRefusedRegistrationReason": self.refused_reason,
        })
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
    let now = Utc::now();
    let connection_status = agent.map(|agent| {
        if agent.connected {
            "connected"
        } else {
            "disconnected"
        }
    });
    let posture = json!({ "resourceType": kind.as_str(), "resourceIdentifier": resource_id });
    let gaps = readiness::gaps(
        &readiness::Resource {
            kind: kind.policy_kind(),
            id: Uuid::parse_str(resource_id).unwrap_or_default(),
            identifier: None,
            is_investigated: false,
            is_fixed: false,
            is_configured: false,
            has_cloud_connection: true,
            agent: connection_status.map(|status| readiness::Agent {
                connection_status: Some(status),
                last_alive_at: Some(now),
                posture: Some(&posture),
            }),
            project: readiness::Project {
                is_ai_enabled: true,
                has_llm_provider: true,
                is_out_of_credits: false,
            },
        },
        now,
    );
    let agent_summary = connection_status.map_or(Value::Null, |status| {
        json!({
            "agentId": resource_id,
            "connectionStatus": status,
            "isOnline": status == "connected",
            "agentVersion": Value::Null,
            "lastAliveAt": Value::Null,
            "lastRegisteredAt": Value::Null,
            "posture": Value::Null,
            "lastRefusedRegistrationAt": Value::Null,
            "lastRefusedRegistrationReason": Value::Null,
        })
    });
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
        "gaps": gaps.iter().map(resource_gap).collect::<Vec<_>>(),
        "isInvestigationReady": false,
        "isRemediationReady": false,
        "automaticRemediation": { "incidents": false, "alerts": false },
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluate_k8s_target_access_reports_legacy_runner_and_deleted_bound_runner_gaps() {
        let runner_id = Uuid::new_v4();
        let last_alive = Utc::now();
        let runner = K8sRunnerInfo {
            id: runner_id,
            name: "legacy-runner-1".to_string(),
            is_online: false,
            last_alive: Some(last_alive),
            can_run_ai: false,
            posture: Some(json!({ "allowWrites": false })),
            is_legacy_for_cluster: true,
        };
        let target = K8sResolvedTarget::LegacyRunner {
            id: runner_id,
            name: "legacy-runner-1".to_string(),
            is_online: false,
        };
        let eval = evaluate_k8s_target_access(
            &target,
            None,
            Some(&runner),
            false,
            Some("prod-cluster"),
            "RequireApproval",
            "18.7.6",
        );
        assert_eq!(eval.access_method, "in_cluster");
        assert_eq!(eval.runner_summary["kind"], json!("runner"));
        assert_eq!(eval.runner_summary["isOnline"], json!(false));
        assert_eq!(eval.runner_summary["canRunAiCommands"], json!(false));
        let codes: Vec<&str> = eval
            .gaps
            .iter()
            .filter_map(|g| g.get("code").and_then(Value::as_str))
            .collect();
        assert_eq!(
            codes,
            vec![
                "runner_offline",
                "runner_ai_commands_disabled",
                "remediation_write_access_missing",
            ]
        );
        assert!(eval
            .transport_gap
            .as_ref()
            .is_some_and(|(title, _)| title.contains("offline")));

        // Online legacy runner that still lacks can_run_ai sets transport_gap to ai_commands_disabled
        let online_target = K8sResolvedTarget::LegacyRunner {
            id: runner_id,
            name: "legacy-runner-1".to_string(),
            is_online: true,
        };
        let eval_online = evaluate_k8s_target_access(
            &online_target,
            None,
            Some(&K8sRunnerInfo {
                is_online: true,
                ..runner
            }),
            false,
            Some("prod-cluster"),
            "Disabled",
            "18.7.6",
        );
        let online_codes: Vec<&str> = eval_online
            .gaps
            .iter()
            .filter_map(|g| g.get("code").and_then(Value::as_str))
            .collect();
        assert_eq!(online_codes, vec!["runner_ai_commands_disabled"]);
        assert!(eval_online
            .transport_gap
            .as_ref()
            .is_some_and(|(title, _)| title.contains("does not accept AI commands")));

        // None target when bound runner was just deleted -> runner_missing
        let gone_eval = evaluate_k8s_target_access(
            &K8sResolvedTarget::None,
            None,
            None,
            true,
            Some("prod-cluster"),
            "Disabled",
            "18.7.6",
        );
        assert_eq!(gone_eval.access_method, "none");
        assert_eq!(gone_eval.gaps[0]["code"], json!("runner_missing"));

        // None target with no bound runner -> ai_agent_not_connected
        let missing_eval = evaluate_k8s_target_access(
            &K8sResolvedTarget::None,
            None,
            None,
            false,
            Some("prod-cluster"),
            "Disabled",
            "18.7.6",
        );
        assert_eq!(
            missing_eval.gaps[0]["code"],
            json!("ai_agent_not_connected")
        );
    }
}
