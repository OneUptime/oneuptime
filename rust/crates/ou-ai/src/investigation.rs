//! Real SRE `AIInvestigationEngine` (wired to `AgenticStepRunner`, `PgClickHouseToolExecutor`,
//! and project `LlmProvider` resolution), create-path investigation trigger with rules/cooldown/wait,
//! queued run execution for `ou-workers`, and AI First Responder hold eligibility & release
//! (`#14463` Findings 1 & 6).

use crate::agentic::{
    AgenticStepRunRequest, AgenticStepRunner, LlmCompletionBackend, ObservabilityToolExecutor,
};
use crate::governance::{
    AIRunLane, AI_ALERT_INVESTIGATION_FEATURE, AI_INCIDENT_INVESTIGATION_FEATURE,
    AI_SECURITY_CASE_TRIAGE_FEATURE,
};
use crate::investigation_report::{
    build_branded_report, humanize_tool_name, not_started_reason, ReasonSource, ReportCitation,
};
use crate::llm::{LLMMessage, LLMProviderConfig, LlmType};
use crate::pipelines::{ConfidenceSignal, InvestigationTldr};
use crate::project_llm_backend::{ProjectLlmBackend, ProjectLlmCallContext};
use crate::remediation::{
    enqueue_ou_job, evaluate_rules_for_alert, evaluate_rules_for_incident, post_remediation_feed,
};
use crate::run_limits::AiRunLimitsSource;
use crate::service::ProjectLlm;
use crate::toolbox::{
    build_full_toolbox_definitions, ClickHouseQueryClient, PgClickHouseToolExecutor,
    ToolCallerContext,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
use regex_automata::meta::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Exact Node `OnCallPolicyAiHoldOutcome` value when a responder presses "Page now".
pub const AI_HOLD_PAGE_NOW_PRESSED: &str = "Page now pressed";

/// Default AI first-responder hold duration in minutes (`getAiHoldTimeInMinutes`).
pub const DEFAULT_AI_HOLD_MINUTES: i64 = 10;

/// Minimum AI first-responder hold duration in minutes.
pub const MIN_AI_HOLD_MINUTES: i64 = 1;

/// Maximum AI first-responder hold duration in minutes.
pub const MAX_AI_HOLD_MINUTES: i64 = 30;

/// Outage guard threshold: >= 3 other incidents/alerts in 5 minutes breaks/skips holds.
pub const AI_HOLD_OUTAGE_RECORD_COUNT: i64 = 3;

/// Outage guard lookback window in minutes.
pub const AI_HOLD_OUTAGE_WINDOW_MINUTES: i64 = 5;

/// Recurrence guard window in hours (24h).
pub const AI_HOLD_RECURRENCE_WINDOW_HOURS: i64 = 24;

// ============================================================================
// Project LLM Provider Resolution (with decryption)
// ============================================================================

/// Resolves the project's configured `LlmProvider` from PostgreSQL (checking
/// `preferred_provider_id`, project default `isDefault = TRUE`, any project provider,
/// then unowned global default `projectId IS NULL AND isGlobalLlm = TRUE`), decrypting
/// `apiKey` with `ENCRYPTION_SECRET` rotation support.
pub async fn resolve_project_llm_provider_config(
    pool: &PgPool,
    project_id: Uuid,
    preferred_provider_id: Option<Uuid>,
    encryption_secret: Option<&str>,
    previous_encryption_secret: Option<&str>,
) -> Result<LLMProviderConfig, String> {
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "llmType", "apiKey", "modelName", "baseUrl",
                  COALESCE("isDefault", FALSE) AS "isDefault",
                  COALESCE("isGlobalLlm", FALSE) AS "isGlobalLlm"
           FROM "LlmProvider"
           WHERE "deletedAt" IS NULL
             AND (
                 ($2::uuid IS NOT NULL AND "_id" = $2 AND ("projectId" = $1 OR "projectId" IS NULL))
                 OR "projectId" = $1
                 OR ("projectId" IS NULL AND COALESCE("isGlobalLlm", FALSE) = TRUE)
             )
           ORDER BY
               CASE WHEN $2::uuid IS NOT NULL AND "_id" = $2 THEN 0 ELSE 1 END ASC,
               CASE WHEN "projectId" = $1 THEN 0 ELSE 1 END ASC,
               CASE WHEN COALESCE("isDefault", FALSE) = TRUE THEN 0 ELSE 1 END ASC,
               "createdAt" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(preferred_provider_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to resolve LLM provider from PostgreSQL: {e}"))?;

    let Some(row) = row else {
        return Err("No LLM provider configured for this project. Please configure an LLM provider in Project Settings > AI > LLM Providers.".to_string());
    };

    let row_project_id: Option<Uuid> = row.try_get("projectId").ok().flatten();
    let is_global: bool =
        row_project_id.is_none() || row.try_get::<bool, _>("isGlobalLlm").unwrap_or(false);
    let raw_type: String = row
        .try_get::<Option<String>, _>("llmType")
        .ok()
        .flatten()
        .unwrap_or_else(|| "OpenAI".to_string());
    let llm_type = parse_llm_type(&raw_type)?;
    let raw_api_key: Option<String> = row.try_get("apiKey").ok().flatten();
    let api_key = match raw_api_key {
        Some(ref key) if key.starts_with(ENCRYPTED_VALUE_PREFIX) => {
            let Some(secret) = encryption_secret.filter(|s| !s.is_empty()) else {
                return Err(
                    "LLM provider API key is encrypted but ENCRYPTION_SECRET is not configured."
                        .to_string(),
                );
            };
            Some(
                decrypt_with_rotation(key, secret, previous_encryption_secret)
                    .map_err(|e| format!("failed to decrypt LLM provider API key: {e}"))?,
            )
        }
        other => other.filter(|s| !s.trim().is_empty()),
    };
    let model_name: Option<String> = row
        .try_get::<Option<String>, _>("modelName")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());
    let base_url: Option<String> = row
        .try_get::<Option<String>, _>("baseUrl")
        .ok()
        .flatten()
        .filter(|s| !s.trim().is_empty());

    Ok(LLMProviderConfig {
        llm_type,
        api_key,
        base_url,
        model_name,
        is_global_provider: is_global,
        request_timeout_in_seconds: None,
        azure_api_version: None,
    })
}

fn parse_llm_type(raw: &str) -> Result<LlmType, String> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai" => Ok(LlmType::OpenAI),
        "azureopenai" | "azure_openai" | "azure openai" => Ok(LlmType::AzureOpenAI),
        "anthropic" => Ok(LlmType::Anthropic),
        "groq" => Ok(LlmType::Groq),
        "mistral" => Ok(LlmType::Mistral),
        "ollama" => Ok(LlmType::Ollama),
        "openaicompatible" | "openai_compatible" | "openai compatible" => {
            Ok(LlmType::OpenAICompatible)
        }
        other => Err(format!("Unsupported LLM provider type '{other}'.")),
    }
}

// ============================================================================
// Real AI Investigation Engine (AgenticStepRunner + 106+ Tool Registry)
// ============================================================================

/// Result of running a real tool-backed AI investigation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecutedInvestigationResult {
    /// `AIRun._id`.
    pub run_id: Uuid,
    /// Markdown investigation report / root cause analysis.
    pub analysis: String,
    /// Concise TL;DR summary.
    pub tldr: Option<InvestigationTldr>,
    /// Confidence signal derived from real cited evidence & analysis.
    pub confidence: ConfidenceSignal,
    /// Real evidence items collected from tool calls executed during the investigation.
    pub evidence: Vec<Value>,
    /// Ruled-out causes extracted from the investigation (up to 5).
    pub ruled_out_causes: Vec<String>,
    /// Number of LLM calls made.
    pub llm_calls: u32,
    /// Number of tool calls made.
    pub tool_calls: u32,
    /// Total tokens consumed.
    pub total_tokens: u64,
    /// Whether post-investigation rule evaluation settled a `WaitingForInvestigation` handoff.
    pub remediation_handoff_settled: bool,
}

/// The AI Log label (`feature`) of an investigation of a `subject_kind`.
pub fn investigation_feature(subject_kind: &str) -> &'static str {
    if subject_kind.eq_ignore_ascii_case("alert") {
        AI_ALERT_INVESTIGATION_FEATURE
    } else if subject_kind.eq_ignore_ascii_case("security_case") {
        AI_SECURITY_CASE_TRIAGE_FEATURE
    } else {
        AI_INCIDENT_INVESTIGATION_FEATURE
    }
}

/// The model of an investigation run: every call goes through the project's [`ProjectLlm`]
/// (Node's `AIService.executeWithLogging`), so it uses the provider the run's rule picked or the
/// project's (or the server's), is refused when Enable AI is off, a daily limit or an
/// investigation lane budget is reached, or the project has no credits for OneUptime's own
/// provider, and leaves an AI Log row naming the run and its incident or alert.
#[allow(clippy::too_many_arguments)]
pub fn investigation_llm_backend(
    project_llm: Arc<dyn ProjectLlm>,
    project_id: Uuid,
    subject_kind: &str,
    subject_id: Uuid,
    run_id: Uuid,
    user_id: Option<Uuid>,
    llm_provider_id: Option<Uuid>,
) -> Arc<dyn LlmCompletionBackend> {
    let mut context = ProjectLlmCallContext::new(project_id, investigation_feature(subject_kind));
    if subject_kind.eq_ignore_ascii_case("incident") {
        context.incident_id = Some(subject_id);
    } else if subject_kind.eq_ignore_ascii_case("alert") {
        context.alert_id = Some(subject_id);
    }
    context.ai_run_id = Some(run_id);
    context.user_id = user_id;
    context.llm_provider_id = llm_provider_id;
    Arc::new(ProjectLlmBackend::new(project_llm, context))
}

/// Runs a full tool-backed AI investigation via [`AgenticStepRunner`] and
/// [`PgClickHouseToolExecutor`], maintaining 60s heartbeats, recording real
/// `AIRunEvent` rows, posting the summary to the subject feed, and never marking
/// an empty or failed run as `Completed` (`#14463` Finding 1). The run keeps to its project's
/// limits per run from `run_limits`, an incident's or alert's own time limit first (#14466).
#[allow(clippy::too_many_arguments)]
pub async fn run_agentic_investigation(
    pool: &PgPool,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    llm_backend: Arc<dyn LlmCompletionBackend>,
    run_limits: Arc<dyn AiRunLimitsSource>,
    provider_config: LLMProviderConfig,
    run_id: Uuid,
    project_id: Uuid,
    subject_kind: &str,
    subject_id: Uuid,
    user_id: Option<Uuid>,
) -> Result<ExecutedInvestigationResult, String> {
    let now = Utc::now();
    // Record RunStarted event.
    let _ = insert_ai_run_event(pool, project_id, run_id, 0, "RunStarted", None, None).await;

    // Gather real subject context from PostgreSQL.
    let subject_context = load_subject_context(pool, project_id, subject_kind, subject_id).await?;

    // Spawn periodic 60s heartbeat updater while the investigation runs.
    let hb_pool = pool.clone();
    let hb_handle = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let _ = sqlx::query(
                r#"UPDATE "AIRun" SET "lastHeartbeatAt" = NOW(), "updatedAt" = NOW() WHERE "_id" = $1 AND "status" = 'Running'"#,
            )
            .bind(run_id)
            .execute(&hb_pool)
            .await;
        }
    });

    // Build real read-only toolbox (66 read tools + read-only run tools: run_kubectl, run_infrastructure_command, list_command_targets, list_mcp_tools, call_mcp_tool).
    let tool_executor: Arc<dyn ObservabilityToolExecutor> =
        Arc::new(PgClickHouseToolExecutor::new(
            pool.clone(),
            clickhouse,
            ToolCallerContext {
                project_id,
                user_id,
                ai_run_id: Some(run_id),
                allow_mutations: false,
                allowed_label_ids: Vec::new(),
            },
        ));
    let mut all_read_tools = build_full_toolbox_definitions(false, true);
    // Keep definitions concise for model context: keep all read tools including kubectl/infra/mcp.
    all_read_tools.retain(|t| !t.name.is_empty());

    let system_prompt = "You are OneUptime AI SRE Investigator. \
Investigate the incident, alert, or security case using the available observability, incident, change, cluster, and infrastructure tools. \
Cite concrete evidence returned by the tools (metric spikes, error logs, failing spans, recent deploys, monitor statuses). \
List up to 5 ruled-out causes when evidence eliminates alternatives, state your root cause clearly, and suggest actionable next steps. \
Never fabricate telemetry values that were not returned by a tool.";

    let user_prompt = format!(
        "Investigate this {subject_kind} (ID: {subject_id}) in project {project_id}.\n\nContext:\n{subject_context}\n\n\
Use tools to inspect related incidents/alerts, monitors, logs, traces, metrics, exceptions, and recent changes before concluding."
    );

    let feature = investigation_feature(subject_kind);
    let mut step_req = AgenticStepRunRequest::new(
        project_id.to_string(),
        feature,
        vec![
            LLMMessage::system(system_prompt.to_string()),
            LLMMessage::user(user_prompt),
        ],
        provider_config,
    );
    step_req.temperature = Some(0.2);
    step_req.max_tokens = 4_096;
    step_req.max_steps = Some(8);
    step_req.max_tool_calls = Some(20);
    step_req.enable_observability_toolbox = true;
    step_req.allowed_toolbox_tool_names =
        Some(all_read_tools.iter().map(|t| t.name.clone()).collect());
    step_req.redact_tool_outputs = true;
    step_req.redact_output_secrets = true;
    step_req.protect_request_parameters = true;
    // The lane's time limit comes first (Node's `lane: subjectType === "Alert" ? "Alert" :
    // "Incident"`); a security case has no lane of its own and keeps to the project's.
    step_req.run_lane = AIRunLane::of_subject(subject_kind);

    let runner =
        AgenticStepRunner::new(llm_backend, tool_executor).with_run_limits_source(run_limits);
    let step_result = runner.run(&step_req).await;
    hb_handle.abort();

    let result = match step_result {
        Ok(res) if res.success && !res.content.trim().is_empty() => res,
        Ok(res) => {
            let err_msg = res
                .error_message
                .unwrap_or_else(|| "Investigation produced no analysis text.".to_string());
            mark_run_failed(pool, project_id, run_id, &err_msg).await;
            return Err(err_msg);
        }
        Err(err) => {
            let err_msg = format!("Investigation failed: {err}");
            mark_run_failed(pool, project_id, run_id, &err_msg).await;
            return Err(err_msg);
        }
    };

    // The run's activity, as Node's engine records each tool call: its start with the
    // arguments, then its end - completed with the citation it minted (`C1`…), which the report
    // cites and the card's evidence re-runs, or failed with why. Written when the run ends, at
    // the times the calls ran.
    let mut evidence: Vec<Value> = Vec::new();
    let mut citations: Vec<ReportCitation> = Vec::new();
    let mut seq = 1i32;
    for exec in &result.tool_executions {
        let started_at = DateTime::<Utc>::from_timestamp_millis(exec.started_at_ms)
            .filter(|_| exec.started_at_ms > 0)
            .unwrap_or_else(Utc::now);
        let ended_at = started_at
            + chrono::Duration::milliseconds(i64::try_from(exec.duration_ms).unwrap_or(0));
        let arguments = Value::Object(exec.arguments.clone());
        let _ = insert_tool_call_event(
            pool,
            ToolCallEvent {
                project_id,
                run_id,
                sequence: seq,
                event_type: "ToolCallStarted",
                tool_name: &exec.name,
                tool_arguments: Some(&arguments),
                result_summary: None,
                citation_id: None,
                created_at: started_at,
            },
        )
        .await;
        seq += 1;
        if exec.success {
            let citation_id = format!("C{}", citations.len() + 1);
            let row_count = exec.row_count.unwrap_or(0);
            let summary = json!({
                "rowCount": row_count,
                "durationInMs": exec.duration_ms,
            });
            let _ = insert_tool_call_event(
                pool,
                ToolCallEvent {
                    project_id,
                    run_id,
                    sequence: seq,
                    event_type: "ToolCallCompleted",
                    tool_name: &exec.name,
                    tool_arguments: Some(&arguments),
                    result_summary: Some(&summary),
                    citation_id: Some(&citation_id),
                    created_at: ended_at,
                },
            )
            .await;
            citations.push(ReportCitation {
                id: citation_id.clone(),
                tool_name: exec.name.clone(),
                label: humanize_tool_name(&exec.name),
                row_count: u64::try_from(row_count).unwrap_or(u64::MAX),
            });
            evidence.push(json!({
                "kind": "tool_execution",
                "citationId": citation_id,
                "toolName": exec.name,
                "success": true,
                "rowCount": exec.row_count,
                "durationMs": exec.duration_ms,
            }));
        } else {
            let summary = json!({
                "durationInMs": exec.duration_ms,
                "errorMessage": exec.error_message,
            });
            let _ = insert_tool_call_event(
                pool,
                ToolCallEvent {
                    project_id,
                    run_id,
                    sequence: seq,
                    event_type: "ToolCallFailed",
                    tool_name: &exec.name,
                    tool_arguments: None,
                    result_summary: Some(&summary),
                    citation_id: None,
                    created_at: ended_at,
                },
            )
            .await;
        }
        seq += 1;
    }

    // A run a limit stopped says so in its activity, as a warning: which limit, and where to
    // change it, whatever it went on to write (Node's `ProgressLog` of `stopNoteText`).
    if let Some(stop_note_text) = result.stop_note_text.as_deref() {
        let _ = insert_ai_run_event(
            pool,
            project_id,
            run_id,
            seq,
            "ProgressLog",
            None,
            Some(&json!({ "message": stop_note_text, "severity": "Warning" })),
        )
        .await;
        seq += 1;
    }

    let ruled_out_causes = extract_ruled_out_causes(&result.content, 5);
    let confidence = ConfidenceSignal::classify(&result.content, evidence.len(), false);
    let tldr = InvestigationTldr::summarize(&result.content);
    let completed_at = Utc::now();

    let tldr_summary: String = tldr
        .as_ref()
        .map(|t| t.summary.clone())
        .unwrap_or_else(|| result.content.chars().take(240).collect());

    let _ = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Completed',
               "analysisTldr" = $2,
               "llmCallCount" = $3,
               "toolCallCount" = $4,
               "totalTokens" = $5,
               "completedAt" = $6,
               "lastHeartbeatAt" = $6,
               "updatedAt" = $6,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(tldr_summary.chars().take(500).collect::<String>())
    .bind(i32::try_from(result.llm_call_count).unwrap_or(i32::MAX))
    .bind(i32::try_from(result.tool_call_count).unwrap_or(i32::MAX))
    .bind(i64::try_from(result.total_tokens).unwrap_or(i64::MAX))
    .bind(completed_at)
    .execute(pool)
    .await;

    let _ = insert_ai_run_event(
        pool,
        project_id,
        run_id,
        seq,
        "RunCompleted",
        None,
        Some(&json!({
            "tldr": tldr_summary,
            "confidence": format!("{:?}", confidence.level),
            "evidenceCount": evidence.len(),
            "ruledOutCauses": ruled_out_causes,
            "analysis": result.content,
        })),
    )
    .await;

    // The report, posted to the incident's or alert's feed as its root cause analysis (Node's
    // `buildBrandedMarkdown` and `RootCause` feed item), which the investigation card shows. A
    // run a limit stopped says so under its analysis, with the link to the setting.
    let feed_md = build_branded_report(
        &result.content,
        result.stop_note.as_deref(),
        &citations,
        result.tool_call_count,
        Some(result.model_name.as_str()),
    );
    let remediation_handoff_settled = match subject_kind {
        "incident" => {
            let _ = sqlx::query(
                r#"UPDATE "Incident"
                   SET "rootCause" = COALESCE(NULLIF("rootCause", ''), $2),
                       "updatedAt" = $3
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(subject_id)
            .bind(&result.content)
            .bind(completed_at)
            .execute(pool)
            .await;
            post_root_cause_feed(
                pool,
                project_id,
                InvestigationSubject::Incident(subject_id),
                run_id,
                &feed_md,
                completed_at,
            )
            .await;
            // Hand off to AutoRemediationRuleEngine (best-effort).
            evaluate_rules_for_incident(pool, project_id, subject_id)
                .await
                .map(|o| o.settled_waiting_decision)
                .unwrap_or(false)
        }
        "alert" => {
            let _ = sqlx::query(
                r#"UPDATE "Alert"
                   SET "rootCause" = COALESCE(NULLIF("rootCause", ''), $2),
                       "updatedAt" = $3
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(subject_id)
            .bind(&result.content)
            .bind(completed_at)
            .execute(pool)
            .await;
            post_root_cause_feed(
                pool,
                project_id,
                InvestigationSubject::Alert(subject_id),
                run_id,
                &feed_md,
                completed_at,
            )
            .await;
            evaluate_rules_for_alert(pool, project_id, subject_id)
                .await
                .map(|o| o.settled_waiting_decision)
                .unwrap_or(false)
        }
        _ => false,
    };

    let _ = now;
    Ok(ExecutedInvestigationResult {
        run_id,
        analysis: result.content,
        tldr,
        confidence,
        evidence,
        ruled_out_causes,
        llm_calls: u32::try_from(result.llm_call_count).unwrap_or(u32::MAX),
        tool_calls: u32::try_from(result.tool_call_count).unwrap_or(u32::MAX),
        total_tokens: result.total_tokens,
        remediation_handoff_settled,
    })
}

/// Entry point exposed for `ou-workers/src/consumers/ai_investigation.rs`:
/// executes a queued `AIRun` (by `run_id`) OR creates & runs a `SecurityCaseResponse`
/// investigation (by `security_case_id`) with the full toolbox, every model call through the
/// project's [`ProjectLlm`] (see [`investigation_llm_backend`]), within the project's limits
/// per run from `run_limits`. Never marks a failed or unconfigured run as `Completed`: a run
/// whose project has no provider, has AI off or is out of credits ends as `Error` with the
/// reason.
pub async fn execute_queued_ai_run(
    pool: &PgPool,
    clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    project_llm: Arc<dyn ProjectLlm>,
    run_limits: Arc<dyn AiRunLimitsSource>,
    run_id: Option<Uuid>,
    security_case_id: Option<Uuid>,
    project_id_hint: Option<Uuid>,
) -> Result<ExecutedInvestigationResult, String> {
    let (resolved_run_id, project_id, subject_kind, subject_id, preferred_provider) = if let Some(
        rid,
    ) = run_id
    {
        let row = sqlx::query(
            r#"SELECT "projectId", "llmProviderId",
                          "triggeredByIncidentId", "triggeredByAlertId", "triggeredBySecurityCaseId"
                   FROM "AIRun"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(rid)
        .fetch_optional(pool)
        .await
        .map_err(|e| format!("failed to load AIRun {rid}: {e}"))?
        .ok_or_else(|| format!("AIRun '{rid}' not found."))?;
        let pid: Uuid = row.try_get("projectId").map_err(|e| e.to_string())?;
        let pref: Option<Uuid> = row.try_get("llmProviderId").ok().flatten();
        let inc: Option<Uuid> = row.try_get("triggeredByIncidentId").ok().flatten();
        let al: Option<Uuid> = row.try_get("triggeredByAlertId").ok().flatten();
        let sc: Option<Uuid> = row.try_get("triggeredBySecurityCaseId").ok().flatten();
        let (kind, sid) = if let Some(id) = inc {
            ("incident", id)
        } else if let Some(id) = al {
            ("alert", id)
        } else if let Some(id) = sc {
            ("security_case", id)
        } else {
            let msg = "Queued AIRun has no incident, alert, or security case subject.";
            mark_run_failed(pool, pid, rid, msg).await;
            return Err(msg.to_string());
        };
        (rid, pid, kind, sid, pref)
    } else if let Some(sc_id) = security_case_id {
        let pid = match project_id_hint {
                Some(p) => p,
                None => sqlx::query_scalar::<_, Uuid>(
                    r#"SELECT "projectId" FROM "SecurityCase" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(sc_id)
                .fetch_optional(pool)
                .await
                .map_err(|e| format!("failed to look up SecurityCase {sc_id}: {e}"))?
                .ok_or_else(|| format!("SecurityCase '{sc_id}' not found."))?,
            };
        let rid = Uuid::new_v4();
        let now = Utc::now();
        sqlx::query(
                r#"INSERT INTO "AIRun" (
                       "_id", "createdAt", "updatedAt", "version", "projectId",
                       "runType", "status", "startedAt", "lastHeartbeatAt",
                       "attemptCount", "handedBackCount", "triggeredBySecurityCaseId"
                   )
                   VALUES ($1, $2, $2, 1, $3, 'SecurityCaseResponse', 'Running', $2, $2, 1, 0, $4)"#,
            )
            .bind(rid)
            .bind(now)
            .bind(pid)
            .bind(sc_id)
            .execute(pool)
            .await
            .map_err(|e| format!("failed to create SecurityCaseResponse AIRun: {e}"))?;
        (rid, pid, "security_case", sc_id, None)
    } else {
        return Err("Either runId or securityCaseId is required.".to_string());
    };

    let llm_backend = investigation_llm_backend(
        project_llm,
        project_id,
        subject_kind,
        subject_id,
        resolved_run_id,
        None,
        preferred_provider,
    );

    run_agentic_investigation(
        pool,
        clickhouse,
        llm_backend,
        run_limits,
        ProjectLlmBackend::request_provider_config(),
        resolved_run_id,
        project_id,
        subject_kind,
        subject_id,
        None,
    )
    .await
}

async fn load_subject_context(
    pool: &PgPool,
    project_id: Uuid,
    subject_kind: &str,
    subject_id: Uuid,
) -> Result<String, String> {
    match subject_kind {
        "incident" => {
            let row = sqlx::query(
                r#"SELECT i."title", i."description", i."createdAt",
                          s."name" AS "stateName", sev."name" AS "severityName"
                   FROM "Incident" i
                   LEFT JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
                   LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId"
                   WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
            )
            .bind(subject_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("failed to load incident context: {e}"))?;
            let Some(r) = row else {
                return Ok(format!("Incident {subject_id}"));
            };
            let monitors: Vec<String> = sqlx::query_scalar(
                r#"SELECT m."name" FROM "IncidentMonitor" im
                   INNER JOIN "Monitor" m ON m."_id" = im."monitorId"
                   WHERE im."incidentId" = $1 LIMIT 20"#,
            )
            .bind(subject_id)
            .fetch_all(pool)
            .await
            .unwrap_or_default();
            Ok(json!({
                "type": "Incident",
                "id": subject_id.to_string(),
                "title": r.try_get::<Option<String>, _>("title").ok().flatten(),
                "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                "state": r.try_get::<Option<String>, _>("stateName").ok().flatten(),
                "severity": r.try_get::<Option<String>, _>("severityName").ok().flatten(),
                "monitors": monitors,
            })
            .to_string())
        }
        "alert" => {
            let row = sqlx::query(
                r#"SELECT a."title", a."description", a."createdAt",
                          s."name" AS "stateName", sev."name" AS "severityName", m."name" AS "monitorName"
                   FROM "Alert" a
                   LEFT JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
                   LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId"
                   LEFT JOIN "Monitor" m ON m."_id" = a."monitorId"
                   WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
            )
            .bind(subject_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("failed to load alert context: {e}"))?;
            let Some(r) = row else {
                return Ok(format!("Alert {subject_id}"));
            };
            Ok(json!({
                "type": "Alert",
                "id": subject_id.to_string(),
                "title": r.try_get::<Option<String>, _>("title").ok().flatten(),
                "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                "state": r.try_get::<Option<String>, _>("stateName").ok().flatten(),
                "severity": r.try_get::<Option<String>, _>("severityName").ok().flatten(),
                "monitor": r.try_get::<Option<String>, _>("monitorName").ok().flatten(),
            })
            .to_string())
        }
        "security_case" => {
            let row = sqlx::query(
                r#"SELECT "title", "description", "status", "severity"
                   FROM "SecurityCase"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(subject_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("failed to load security case context: {e}"))?;
            let Some(r) = row else {
                return Ok(format!("SecurityCase {subject_id}"));
            };
            Ok(json!({
                "type": "SecurityCase",
                "id": subject_id.to_string(),
                "title": r.try_get::<Option<String>, _>("title").ok().flatten(),
                "description": r.try_get::<Option<String>, _>("description").ok().flatten(),
                "status": r.try_get::<Option<String>, _>("status").ok().flatten(),
                "severity": r.try_get::<Option<String>, _>("severity").ok().flatten(),
            })
            .to_string())
        }
        _ => Ok(format!("{subject_kind} {subject_id}")),
    }
}

async fn mark_run_failed(pool: &PgPool, project_id: Uuid, run_id: Uuid, reason: &str) {
    let now = Utc::now();
    let clipped: String = reason.chars().take(500).collect();
    let _ = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Error',
               "errorMessage" = $2,
               "completedAt" = $3,
               "lastHeartbeatAt" = $3,
               "updatedAt" = $3,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(&clipped)
    .bind(now)
    .execute(pool)
    .await;
    let _ = insert_ai_run_event(
        pool,
        project_id,
        run_id,
        999_999,
        "RunFailed",
        None,
        Some(&json!({ "error": clipped })),
    )
    .await;
}

async fn insert_ai_run_event(
    pool: &PgPool,
    project_id: Uuid,
    run_id: Uuid,
    sequence: i32,
    event_type: &str,
    tool_name: Option<&str>,
    data: Option<&Value>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "AIRunEvent" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "aiRunId",
               "sequence", "eventType", "toolName", "resultSummary", "contentPayload"
           )
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, $7)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(run_id)
    .bind(sequence)
    .bind(event_type)
    .bind(tool_name)
    .bind(data)
    .execute(pool)
    .await?;
    Ok(())
}

/// One tool call's event of a run's activity, as Node's engine writes it.
#[derive(Debug, Clone, Copy)]
struct ToolCallEvent<'a> {
    project_id: Uuid,
    run_id: Uuid,
    sequence: i32,
    event_type: &'a str,
    tool_name: &'a str,
    tool_arguments: Option<&'a Value>,
    result_summary: Option<&'a Value>,
    citation_id: Option<&'a str>,
    created_at: DateTime<Utc>,
}

async fn insert_tool_call_event(
    pool: &PgPool,
    event: ToolCallEvent<'_>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "AIRunEvent" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "aiRunId",
               "sequence", "eventType", "toolName", "toolArguments", "resultSummary",
               "contentPayload", "citationId"
           )
           VALUES ($1, $2, $2, 1, $3, $4, $5, $6, $7, $8, $9, $9, $10)"#,
    )
    .bind(Uuid::new_v4())
    .bind(event.created_at)
    .bind(event.project_id)
    .bind(event.run_id)
    .bind(event.sequence)
    .bind(event.event_type)
    .bind(event.tool_name)
    .bind(event.tool_arguments)
    .bind(event.result_summary)
    .bind(event.citation_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The incident or alert an investigation's report is posted to.
#[derive(Debug, Clone, Copy)]
enum InvestigationSubject {
    Incident(Uuid),
    Alert(Uuid),
}

/// Posts a run's report to its incident's or alert's feed as the root cause analysis
/// (`createIncidentFeedItem` / `createAlertFeedItem` with `RootCause`, Blue500 and the run).
async fn post_root_cause_feed(
    pool: &PgPool,
    project_id: Uuid,
    subject: InvestigationSubject,
    run_id: Uuid,
    markdown: &str,
    now: DateTime<Utc>,
) {
    let (table, subject_column, type_column, subject_id) = match subject {
        InvestigationSubject::Incident(id) => {
            ("IncidentFeed", "incidentId", "incidentFeedEventType", id)
        }
        InvestigationSubject::Alert(id) => ("AlertFeed", "alertId", "alertFeedEventType", id),
    };
    let sql = format!(
        r#"INSERT INTO "{table}" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "{subject_column}",
               "feedInfoInMarkdown", "{type_column}", "displayColor", "postedAt", "aiRunId"
           )
           VALUES ($1, $2, $2, 1, $3, $4, $5, 'RootCause', '{ROOT_CAUSE_FEED_COLOR}', $2, $6)"#
    );
    if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(Uuid::new_v4())
        .bind(now)
        .bind(project_id)
        .bind(subject_id)
        .bind(markdown)
        .bind(run_id)
        .execute(pool)
        .await
    {
        tracing::error!("AI: failed to post the investigation report of run {run_id}: {err}");
    }
}

/// The color of a root cause analysis on a feed (Node's `Blue500`).
const ROOT_CAUSE_FEED_COLOR: &str = "#3b82f6";

/// Extracts up to `max_items` ruled-out causes from a markdown investigation report.
pub fn extract_ruled_out_causes(markdown: &str, max_items: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_section = false;
    for line in markdown.lines() {
        let trimmed = line.trim();
        let lower = trimmed.to_ascii_lowercase();
        if trimmed.starts_with('#') {
            in_section = lower.contains("ruled out") || lower.contains("ruled-out");
            continue;
        }
        if in_section {
            if let Some(item) = trimmed
                .strip_prefix("- ")
                .or_else(|| trimmed.strip_prefix("* "))
            {
                let clean = item.trim();
                if !clean.is_empty() {
                    out.push(clean.to_string());
                    if out.len() >= max_items {
                        break;
                    }
                }
            }
        }
    }
    out
}

// ============================================================================
// Create-Path Automatic Investigation Trigger (`IncidentInvestigationRunner` / `AlertInvestigationRunner`)
// ============================================================================

/// Outcome of evaluating automatic investigation eligibility on incident/alert creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InvestigationTriggerOutcome {
    /// Queued a new `AIRun` (`status = 'Queued'`) and dispatched onto `AIInvestigation`.
    Queued { run_id: Uuid },
    /// Deferred until `wait_until` per matching rule's `onlyIfOpenAfterMinutes`.
    Waiting { wait_until: DateTime<Utc> },
    /// Skipped with a structured decision code persisted on `aiInvestigationDecision`.
    Skipped { code: String, reason: String },
}

/// Evaluates project switches, `"AutoRemediationRule"` rows where `investigates = TRUE`,
/// severity floor, monitor cooldown, and `onlyIfOpenAfterMinutes` wait rules when a new
/// Incident or Alert is created (ready for parent to wire in incident/alert create hooks,
/// `#14463` Finding 1). Before anything is queued, `admission` (the project's AI service,
/// where the server has handed it over) answers the cost gates of Node's
/// `InvestigationQueue.enqueue`. If the lane's daily budget is used up, or the project has
/// reached its own daily AI limit, nothing is queued and the record says why.
pub async fn trigger_investigation_on_create(
    pool: &PgPool,
    admission: Option<&dyn ProjectLlm>,
    project_id: Uuid,
    subject_kind: &str,
    subject_id: Uuid,
) -> Result<InvestigationTriggerOutcome, String> {
    let is_incident = subject_kind.eq_ignore_ascii_case("incident");
    let entity_type = if is_incident { "Incident" } else { "Alert" };
    let now = Utc::now();

    let proj = sqlx::query(
        r#"SELECT COALESCE("enableAi", TRUE) AS "enableAi",
                  COALESCE("enableAutomaticIncidentInvestigation", FALSE) AS "autoInc",
                  COALESCE("enableAutomaticAlertInvestigation", FALSE) AS "autoAlert",
                  "incidentInvestigationMinimumSeverityId",
                  "alertInvestigationMinimumSeverityId",
                  "incidentInvestigationDedupeWindowMinutes",
                  "alertInvestigationDedupeWindowMinutes"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to load project investigation settings: {e}"))?
    .ok_or_else(|| "Project not found.".to_string())?;

    if !proj.try_get::<bool, _>("enableAi").unwrap_or(true) {
        return skip_with_decision(
            pool,
            is_incident,
            subject_id,
            "ai_disabled",
            "OneUptime AI is disabled for this project.",
            now,
        )
        .await;
    }

    let auto_on = if is_incident {
        proj.try_get::<bool, _>("autoInc").unwrap_or(false)
    } else {
        proj.try_get::<bool, _>("autoAlert").unwrap_or(false)
    };
    if !auto_on {
        return skip_with_decision(
            pool,
            is_incident,
            subject_id,
            "automatic_investigation_disabled",
            "Automatic investigation is turned off for this project.",
            now,
        )
        .await;
    }

    // Load subject metadata (title, description, severity order, resolved flag, monitorId).
    let (title, description, is_resolved, sev_order, monitor_id) = if is_incident {
        let r = sqlx::query(
            r#"SELECT i."title", i."description",
                      COALESCE(s."isResolvedState", FALSE) AS "isResolved",
                      sev."order" AS "sevOrder"
               FROM "Incident" i
               LEFT JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               LEFT JOIN "IncidentSeverity" sev ON sev."_id" = i."incidentSeverityId"
               WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL"#,
        )
        .bind(subject_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Incident not found.".to_string())?;
        let mon: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "monitorId" FROM "IncidentMonitor" WHERE "incidentId" = $1 LIMIT 1"#,
        )
        .bind(subject_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten();
        (
            r.try_get::<Option<String>, _>("title")
                .ok()
                .flatten()
                .unwrap_or_default(),
            r.try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default(),
            r.try_get::<bool, _>("isResolved").unwrap_or(false),
            r.try_get::<Option<i32>, _>("sevOrder").ok().flatten(),
            mon,
        )
    } else {
        let r = sqlx::query(
            r#"SELECT a."title", a."description", a."monitorId",
                      COALESCE(s."isResolvedState", FALSE) AS "isResolved",
                      sev."order" AS "sevOrder"
               FROM "Alert" a
               LEFT JOIN "AlertState" s ON s."_id" = a."currentAlertStateId"
               LEFT JOIN "AlertSeverity" sev ON sev."_id" = a."alertSeverityId"
               WHERE a."_id" = $1 AND a."projectId" = $2 AND a."deletedAt" IS NULL"#,
        )
        .bind(subject_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Alert not found.".to_string())?;
        (
            r.try_get::<Option<String>, _>("title")
                .ok()
                .flatten()
                .unwrap_or_default(),
            r.try_get::<Option<String>, _>("description")
                .ok()
                .flatten()
                .unwrap_or_default(),
            r.try_get::<bool, _>("isResolved").unwrap_or(false),
            r.try_get::<Option<i32>, _>("sevOrder").ok().flatten(),
            r.try_get::<Option<Uuid>, _>("monitorId").ok().flatten(),
        )
    };

    if is_resolved {
        return skip_with_decision(
            pool,
            is_incident,
            subject_id,
            "resolved_before_investigation",
            "Record was already resolved before investigation started.",
            now,
        )
        .await;
    }

    // Check severity floor (lower order = higher severity in OneUptime).
    let min_sev_id: Option<Uuid> = if is_incident {
        proj.try_get("incidentInvestigationMinimumSeverityId")
            .ok()
            .flatten()
    } else {
        proj.try_get("alertInvestigationMinimumSeverityId")
            .ok()
            .flatten()
    };
    if let (Some(floor_id), Some(actual_order)) = (min_sev_id, sev_order) {
        let sev_table = if is_incident {
            "IncidentSeverity"
        } else {
            "AlertSeverity"
        };
        let sql = format!(
            r#"SELECT "order" FROM "{sev_table}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        if let Ok(Some(floor_order)) =
            sqlx::query_scalar::<_, i32>(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(floor_id)
                .fetch_optional(pool)
                .await
        {
            if actual_order > floor_order {
                return skip_with_decision(
                    pool,
                    is_incident,
                    subject_id,
                    "severity_below_threshold",
                    "Severity is below the project's automatic investigation minimum severity.",
                    now,
                )
                .await;
            }
        }
    }

    // Check AutoRemediationRule rows with investigates = TRUE (merged AIInvestigationRule).
    let inv_rules = sqlx::query(
        r#"SELECT "_id", "titlePattern", "descriptionPattern", "onlyIfOpenAfterMinutes", "llmProviderId"
           FROM "AutoRemediationRule"
           WHERE "projectId" = $1
             AND "triggerEntityType" = $2
             AND COALESCE("isEnabled", TRUE) = TRUE
             AND COALESCE("investigates", FALSE) = TRUE
             AND "deletedAt" IS NULL
           ORDER BY "name" ASC"#,
    )
    .bind(project_id)
    .bind(entity_type)
    .fetch_all(pool)
    .await
    .unwrap_or_default();

    let mut chosen_provider_id: Option<Uuid> = None;
    let mut shortest_wait_mins: Option<i32> = None;
    if !inv_rules.is_empty() {
        let mut any_matched = false;
        for r in &inv_rules {
            let t_pat: Option<String> = r.try_get("titlePattern").ok().flatten();
            let d_pat: Option<String> = r.try_get("descriptionPattern").ok().flatten();
            if let Some(p) = t_pat.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if !Regex::new(p).is_ok_and(|re| re.is_match(&title)) {
                    continue;
                }
            }
            if let Some(p) = d_pat.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if !Regex::new(p).is_ok_and(|re| re.is_match(&description)) {
                    continue;
                }
            }
            any_matched = true;
            if chosen_provider_id.is_none() {
                chosen_provider_id = r.try_get("llmProviderId").ok().flatten();
            }
            let wait_m = r
                .try_get::<Option<i32>, _>("onlyIfOpenAfterMinutes")
                .ok()
                .flatten()
                .unwrap_or(0);
            shortest_wait_mins = Some(match shortest_wait_mins {
                Some(prev) => prev.min(wait_m),
                None => wait_m,
            });
        }
        if !any_matched {
            return skip_with_decision(
                pool,
                is_incident,
                subject_id,
                "no_investigation_rule_matched",
                "Did not match any enabled AI investigation rule.",
                now,
            )
            .await;
        }
    }

    // Check per-monitor cooldown.
    let dedupe_mins: i64 = if is_incident {
        proj.try_get::<Option<i32>, _>("incidentInvestigationDedupeWindowMinutes")
            .ok()
            .flatten()
            .map(i64::from)
            .unwrap_or(0)
    } else {
        proj.try_get::<Option<i32>, _>("alertInvestigationDedupeWindowMinutes")
            .ok()
            .flatten()
            .map(i64::from)
            .unwrap_or(0)
    };
    if dedupe_mins > 0 {
        if let Some(mon_id) = monitor_id {
            let recent: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "AIRun"
                   WHERE "projectId" = $1
                     AND "monitorId" = $2
                     AND "runType" = 'Investigation'
                     AND "createdAt" >= $3
                     AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .bind(mon_id)
            .bind(now - ChronoDuration::minutes(dedupe_mins))
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            if recent > 0 {
                return skip_with_decision(
                    pool,
                    is_incident,
                    subject_id,
                    "monitor_cooldown",
                    "Another AI investigation ran recently for this monitor within the cooldown window.",
                    now,
                )
                .await;
            }
        }
    }

    // Handle rule wait (`onlyIfOpenAfterMinutes > 0`).
    if let Some(wait_m) = shortest_wait_mins.filter(|&m| m > 0) {
        let wait_until = now + ChronoDuration::minutes(i64::from(wait_m));
        let table = if is_incident { "Incident" } else { "Alert" };
        let sql = format!(
            r#"UPDATE "{table}" SET "aiInvestigationWaitUntil" = $1, "updatedAt" = $2 WHERE "_id" = $3 AND "aiInvestigationWaitUntil" IS NULL AND "deletedAt" IS NULL"#
        );
        let _ = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(wait_until)
            .bind(now)
            .bind(subject_id)
            .execute(pool)
            .await;
        return Ok(InvestigationTriggerOutcome::Waiting { wait_until });
    }

    // The cost gates of Node's `InvestigationQueue.enqueue`: what would only wait for a budget
    // used up today is not queued, and the record says why.
    if let Some(admission) = admission {
        let (incident_id, alert_id) = if is_incident {
            (Some(subject_id), None)
        } else {
            (None, Some(subject_id))
        };
        if let Some(skip) = admission
            .queueing_must_skip(project_id, incident_id, alert_id)
            .await
        {
            return skip_with_decision(pool, is_incident, subject_id, skip.code, &skip.reason, now)
                .await;
        }
    }

    // Queue AIRun & dispatch on AIInvestigation queue.
    let run_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AIRun" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "runType", "status", "attemptCount", "handedBackCount",
               "triggeredByIncidentId", "triggeredByAlertId", "monitorId", "llmProviderId"
           )
           VALUES ($1, $2, $2, 1, $3, 'Investigation', 'Queued', 0, 0, $4, $5, $6, $7)"#,
    )
    .bind(run_id)
    .bind(now)
    .bind(project_id)
    .bind(is_incident.then_some(subject_id))
    .bind((!is_incident).then_some(subject_id))
    .bind(monitor_id)
    .bind(chosen_provider_id)
    .execute(pool)
    .await
    .map_err(|e| format!("failed to insert queued Investigation AIRun: {e}"))?;

    enqueue_ou_job(
        pool,
        "AIInvestigation",
        &format!("ai-investigation:{run_id}"),
        json!({
            "jobName": "RunAIInvestigation",
            "runId": run_id.to_string(),
            "aiRunId": run_id.to_string(),
            "projectId": project_id.to_string(),
            "runType": "Investigation",
        }),
    )
    .await?;

    Ok(InvestigationTriggerOutcome::Queued { run_id })
}

async fn skip_with_decision(
    pool: &PgPool,
    is_incident: bool,
    subject_id: Uuid,
    code: &str,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<InvestigationTriggerOutcome, String> {
    let (table, kind) = if is_incident {
        ("Incident", "incident")
    } else {
        ("Alert", "alert")
    };
    // Recorded as Node records it (`InvestigationEligibility.recordSkipped`): the reason the
    // investigation card shows, never over the first decision, and without touching when the
    // record was last updated.
    let decision = not_started_reason(code, kind, ReasonSource::Recorded, now);
    let sql = format!(
        r#"UPDATE "{table}" SET "aiInvestigationDecision" = $1
            WHERE "_id" = $2 AND "aiInvestigationDecision" IS NULL AND "deletedAt" IS NULL"#
    );
    let _ = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(&decision)
        .bind(subject_id)
        .execute(pool)
        .await;
    Ok(InvestigationTriggerOutcome::Skipped {
        code: code.to_string(),
        reason: reason.to_string(),
    })
}

// ============================================================================
// AI First Responder Eligibility & Immediate Hold Release (`#14463` Finding 6)
// ============================================================================

/// Decision returned by [`decide_ai_first_responder_hold`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AiFirstResponderHoldDecision {
    /// Hold on-call paging until `paging_starts_at` (`hold_minutes` clamped `1..=30`).
    Hold {
        hold_minutes: i64,
        paging_starts_at: DateTime<Utc>,
    },
    /// Page immediately with the exact reason why the hold was skipped.
    PageImmediately { code: String, reason: String },
}

/// Evaluates all 9 Node `AiFirstResponderEligibility.decideAiHold` checks before
/// holding an on-call page for OneUptime AI (`#14463` Finding 6).
#[allow(clippy::too_many_arguments)]
pub async fn decide_ai_first_responder_hold(
    pool: &PgPool,
    project_id: Uuid,
    is_alert: bool,
    record_id: Uuid,
    when_to_page: Option<&str>,
    rule_hold_minutes: Option<i32>,
    is_created_by_person: bool,
    now: DateTime<Utc>,
) -> Result<AiFirstResponderHoldDecision, String> {
    if !when_to_page.is_some_and(|w| w.eq_ignore_ascii_case("After OneUptime AI")) {
        return Ok(AiFirstResponderHoldDecision::PageImmediately {
            code: "rule_pages_right_away".to_string(),
            reason: "On-call rule is configured to page right away.".to_string(),
        });
    }
    // 1. Created by a person -> never hold.
    if is_created_by_person {
        return Ok(AiFirstResponderHoldDecision::PageImmediately {
            code: "created_by_person".to_string(),
            reason: "Manually declared incidents and alerts page responders immediately."
                .to_string(),
        });
    }

    // 2. Highest severity (lowest `order` in project) -> never hold.
    let is_highest_sev: bool = if is_alert {
        sqlx::query_scalar(
            r#"SELECT COALESCE(s."order" = (
                   SELECT MIN("order") FROM "AlertSeverity"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ), FALSE)
               FROM "Alert" a
               LEFT JOIN "AlertSeverity" s ON s."_id" = a."alertSeverityId" AND s."deletedAt" IS NULL
               WHERE a."_id" = $2 AND a."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(record_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
    } else {
        sqlx::query_scalar(
            r#"SELECT COALESCE(s."order" = (
                   SELECT MIN("order") FROM "IncidentSeverity"
                   WHERE "projectId" = $1 AND "deletedAt" IS NULL
               ), FALSE)
               FROM "Incident" i
               LEFT JOIN "IncidentSeverity" s ON s."_id" = i."incidentSeverityId" AND s."deletedAt" IS NULL
               WHERE i."_id" = $2 AND i."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(record_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
    };
    if is_highest_sev {
        return Ok(AiFirstResponderHoldDecision::PageImmediately {
            code: "highest_severity".to_string(),
            reason: "Highest-severity incidents and alerts are never held.".to_string(),
        });
    }

    // 3. Outage guard: >= 3 other incidents/alerts in last 5 minutes.
    let outage_cutoff = now - ChronoDuration::minutes(AI_HOLD_OUTAGE_WINDOW_MINUTES);
    let other_incidents: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Incident"
           WHERE "projectId" = $1 AND "_id" <> $2 AND "createdAt" >= $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(record_id)
    .bind(outage_cutoff)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    let other_alerts: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Alert"
           WHERE "projectId" = $1 AND "_id" <> $2 AND "createdAt" >= $3 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(record_id)
    .bind(outage_cutoff)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if other_incidents + other_alerts >= AI_HOLD_OUTAGE_RECORD_COUNT {
        return Ok(AiFirstResponderHoldDecision::PageImmediately {
            code: "broad_outage_detected".to_string(),
            reason: "Multiple incidents/alerts opened in the last 5 minutes; paging immediately."
                .to_string(),
        });
    }

    // 4-6. Project AI, automatic investigation, and automatic remediation switches.
    let proj = sqlx::query(
        r#"SELECT COALESCE("enableAi", TRUE) AS "enableAi",
                  COALESCE("enableAutomaticIncidentInvestigation", FALSE) AS "autoIncInv",
                  COALESCE("enableAutomaticAlertInvestigation", FALSE) AS "autoAlertInv",
                  COALESCE("enableAutomaticIncidentRemediation", FALSE) AS "autoIncRem",
                  COALESCE("enableAutomaticAlertRemediation", FALSE) AS "autoAlertRem"
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to load project AI settings for hold decision: {e}"))?
    .ok_or_else(|| "Project not found.".to_string())?;

    if !proj.try_get::<bool, _>("enableAi").unwrap_or(true) {
        return Ok(AiFirstResponderHoldDecision::PageImmediately {
            code: "ai_disabled".to_string(),
            reason: "OneUptime AI is disabled for this project.".to_string(),
        });
    }
    let inv_on = if is_alert {
        proj.try_get::<bool, _>("autoAlertInv").unwrap_or(false)
    } else {
        proj.try_get::<bool, _>("autoIncInv").unwrap_or(false)
    };
    if !inv_on {
        return Ok(AiFirstResponderHoldDecision::PageImmediately {
            code: "automatic_investigation_disabled".to_string(),
            reason: "Automatic AI investigation is disabled.".to_string(),
        });
    }
    let rem_on = if is_alert {
        proj.try_get::<bool, _>("autoAlertRem").unwrap_or(false)
    } else {
        proj.try_get::<bool, _>("autoIncRem").unwrap_or(false)
    };
    if !rem_on {
        return Ok(AiFirstResponderHoldDecision::PageImmediately {
            code: "automatic_remediation_disabled".to_string(),
            reason: "Automatic remediation is disabled.".to_string(),
        });
    }

    // 7. Must have a linked monitor (or telemetry signal).
    let has_monitor: bool = if is_alert {
        sqlx::query_scalar(
            r#"SELECT "monitorId" IS NOT NULL FROM "Alert" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(record_id)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or(false)
    } else {
        sqlx::query_scalar(
            r#"SELECT EXISTS(SELECT 1 FROM "IncidentMonitor" WHERE "incidentId" = $1)"#,
        )
        .bind(record_id)
        .fetch_one(pool)
        .await
        .unwrap_or(false)
    };
    if !has_monitor {
        return Ok(AiFirstResponderHoldDecision::PageImmediately {
            code: "no_verification_signal".to_string(),
            reason: "No linked monitor is available to verify an unattended AI fix.".to_string(),
        });
    }

    // 8. Must have at least one FullAuto rule or connected AI agent able to act unattended.
    let full_auto_rules: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AutoRemediationRule"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND COALESCE("isEnabled", TRUE) = TRUE
             AND "executionMode" = 'FullAuto'"#,
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    let alive_cutoff = now - ChronoDuration::minutes(5);
    let connected_agents: i64 = sqlx::query_scalar(
        r#"SELECT (
               (SELECT COUNT(*) FROM "KubernetesAiAgent" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "connectionStatus" = 'connected' AND ("lastAliveAt" IS NULL OR "lastAliveAt" >= $2))
             + (SELECT COUNT(*) FROM "ResourceAiAgent" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "connectionStatus" = 'connected' AND ("lastAliveAt" IS NULL OR "lastAliveAt" >= $2))
           )"#,
    )
    .bind(project_id)
    .bind(alive_cutoff)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if full_auto_rules == 0 && connected_agents == 0 {
        return Ok(AiFirstResponderHoldDecision::PageImmediately {
            code: "no_unattended_fix_target".to_string(),
            reason: "No FullAuto remediation rule or connected AI agent is available.".to_string(),
        });
    }

    // 9. Recurrence guard: skip hold if AI already resolved a hold on this project within 24h on same monitor.
    let rec_cutoff = now - ChronoDuration::hours(AI_HOLD_RECURRENCE_WINDOW_HOURS);
    let recent_ai_resolved: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyExecutionLog"
           WHERE "projectId" = $1
             AND "aiHoldOutcome" = 'Resolved by AI'
             AND "updatedAt" >= $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(rec_cutoff)
    .fetch_one(pool)
    .await
    .unwrap_or(0);
    if recent_ai_resolved > 0 {
        return Ok(AiFirstResponderHoldDecision::PageImmediately {
            code: "recent_ai_resolved_recurrence".to_string(),
            reason: "A similar issue recurred within 24 hours of an AI resolution; paging responders immediately."
                .to_string(),
        });
    }

    let hold_minutes = rule_hold_minutes
        .map(i64::from)
        .unwrap_or(DEFAULT_AI_HOLD_MINUTES)
        .clamp(MIN_AI_HOLD_MINUTES, MAX_AI_HOLD_MINUTES);
    Ok(AiFirstResponderHoldDecision::Hold {
        hold_minutes,
        paging_starts_at: now + ChronoDuration::minutes(hold_minutes),
    })
}

/// Immediately releases any active AI first-responder holds (`status = 'Waiting' AND
/// aiHoldOutcome = 'Holding'`) on `record_id` in PostgreSQL, transitioning them to
/// `'Started'` with `aiHoldOutcome = 'Page now pressed'`, setting `pagingStartsAt = now`,
/// recording `pagingStartedEarlyReason`, and posting a feed entry (`#14463` Finding 6).
pub async fn release_first_responder_holds_in_pg(
    pool: &PgPool,
    project_id: Uuid,
    is_alert: bool,
    record_id: Uuid,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    let record_col = if is_alert {
        "triggeredByAlertId"
    } else {
        "triggeredByIncidentId"
    };
    let clipped_reason: String = reason.chars().take(500).collect();
    let sql = format!(
        r#"UPDATE "OnCallDutyPolicyExecutionLog"
           SET "status" = 'Scheduled',
               "pagingStartsAt" = $3,
               "aiHoldOutcome" = $4,
               "pagingStartedEarlyReason" = $5,
               "statusMessage" = $5,
               "version" = "version" + 1,
               "updatedAt" = $3
           WHERE "projectId" = $1
             AND "{record_col}" = $2
             AND "status" = 'Waiting'
             AND "aiHoldOutcome" = 'Holding'
             AND "deletedAt" IS NULL"#
    );
    let res = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(record_id)
        .bind(now)
        .bind(AI_HOLD_PAGE_NOW_PRESSED)
        .bind(&clipped_reason)
        .execute(pool)
        .await
        .map_err(|e| format!("failed to release AI first-responder holds: {e}"))?;

    let started = res.rows_affected();
    if started > 0 {
        post_remediation_feed(
            pool,
            project_id,
            (!is_alert).then_some(record_id),
            is_alert.then_some(record_id),
            None,
            &format!("**Page now**: {clipped_reason} ({started} on-call policy run(s) started)."),
            now,
        )
        .await;
    }
    Ok(started)
}
