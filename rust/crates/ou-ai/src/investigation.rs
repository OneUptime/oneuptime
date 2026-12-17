//! AI investigations of incidents and alerts: which new ones are investigated, and when
//! (`InvestigationEligibility`, the project's switches, rules, severity floor, cooldown and
//! waits), a queued run investigated to its end on [`crate::investigation_engine`], and the
//! AI First Responder's hold on a page and its release (#14463, #14462).

use crate::agentic::{
    AgenticStepRunRequest, AgenticStepRunResult, AgenticStepRunner, CancellationProbe,
    LlmCompletionBackend, ObservabilityToolExecutor,
};
use crate::ai_context::AiContextActivity;
use crate::ai_rules::{
    ai_context_rules, investigation_rules, investigation_scope, mcp_server_allowance,
    InvestigationScope, RuleEntity, RuleSubject,
};
use crate::ask_ai::history::strip_fabricated_citation_markers;
use crate::ask_ai::prompt::build_run_system_prompt;
use crate::external_mcp::toolkit::{
    ExternalMcpAccess, McpPurpose, McpRunToolkit, McpServerAllowance, CALL_MCP_TOOL, LIST_MCP_TOOLS,
};
use crate::governance::{
    AIRunLane, AI_ALERT_INVESTIGATION_FEATURE, AI_INCIDENT_INVESTIGATION_FEATURE,
    AI_SECURITY_CASE_TRIAGE_FEATURE,
};
use crate::investigation_engine::{
    has_command_targets, offered_tools, record_summary, ActivityEvent, Confidence, EngineLlm,
    EngineTools, ReportReader, RunActivity, COMMAND_ACCESS_ADDENDUM, INVESTIGATION_PERSONA,
    INVESTIGATION_QUESTION,
};
use crate::investigation_impact::take_impact_numbers;
use crate::investigation_report::{
    build_branded_report, not_started_reason, ReasonSource, ReportCitation,
};
use crate::llm::{LLMMessage, LLMProviderConfig, LlmType};
use crate::pipelines::InvestigationTldr;
use crate::project_llm_backend::{ProjectLlmBackend, ProjectLlmCallContext};
use crate::prompt_text::{field, MAX_PROMPT_FIELD_LENGTH};
use crate::remediation::{
    enqueue_ou_job, evaluate_rules_for_alert, evaluate_rules_for_incident, post_remediation_feed,
};
use crate::run_limits::AiRunLimitsSource;
use crate::service::ProjectLlm;
use crate::toolbox::{ClickHouseQueryClient, PgClickHouseToolExecutor, ToolCallerContext};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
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
    /// The report in a sentence or two, as the card shows it.
    pub tldr: Option<String>,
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

/// What an investigation works with.
#[derive(Debug, Clone)]
pub struct InvestigationServices {
    /// The project's records.
    pub pool: PgPool,
    /// The project's telemetry, when the server reads ClickHouse.
    pub clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    /// The model the run asks.
    pub llm: Arc<dyn LlmCompletionBackend>,
    /// The provider the model's requests name; the project's AI service picks its own.
    pub provider_config: LLMProviderConfig,
    /// The project's AI service, which reads the finished report for its TL;DR and for how
    /// sure it is; without it the TL;DR is the report's own first lines.
    pub project_llm: Option<Arc<dyn ProjectLlm>>,
    /// The project's limits per run.
    pub run_limits: Arc<dyn AiRunLimitsSource>,
    /// What the project's own MCP servers are reached with; without it the run uses none.
    pub external_mcp: Option<ExternalMcpAccess>,
}

/// A claimed run, and what it investigates.
#[derive(Debug, Clone, Copy)]
pub struct InvestigationToRun {
    /// `AIRun._id`, whose status is `Running`.
    pub run_id: Uuid,
    /// The project.
    pub project_id: Uuid,
    /// `"incident"`, `"alert"` or `"security_case"`.
    pub subject_kind: &'static str,
    /// The incident, alert or security case.
    pub subject_id: Uuid,
    /// Who started it, when a person did.
    pub user_id: Option<Uuid>,
    /// The LLM provider its rule picked.
    pub llm_provider_id: Option<Uuid>,
}

/// What an attempt stops with once its run is another's (`AI_RUN_ATTEMPT_SUPERSEDED_MESSAGE`):
/// the stale sweep, a shutdown's hand-back or a cancel moved the run on.
const ATTEMPT_SUPERSEDED: &str =
    "This attempt stopped: the run was handed to another attempt or ended while it was working.";

/// Each attempt of a run numbers its activity in a block of its own, above every row before it
/// (`AI_RUN_ATTEMPT_SEQUENCE_STRIDE`), so two attempts are never drawn in among each other.
const ATTEMPT_SEQUENCE_STRIDE: i32 = 1_000_000;

/// Where this attempt's activity starts.
async fn attempt_sequence_base(pool: &PgPool, run_id: Uuid) -> i32 {
    let last: Option<i32> = sqlx::query_scalar(
        r#"SELECT MAX("sequence") FROM "AIRunEvent" WHERE "aiRunId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .fetch_one(pool)
    .await
    .unwrap_or_else(|error| {
        tracing::error!(%run_id, "AI: could not read the run's last activity; numbering it from 0: {error}");
        None
    });
    match last {
        None => 0,
        Some(last) => (last / ATTEMPT_SEQUENCE_STRIDE)
            .checked_add(1)
            .and_then(|block| block.checked_mul(ATTEMPT_SEQUENCE_STRIDE))
            .unwrap_or_else(|| last.saturating_add(1)),
    }
}

/// Whether the run is no longer this attempt's: the loop asks before each call.
#[derive(Debug)]
struct RunTaken {
    pool: PgPool,
    run_id: Uuid,
}

#[async_trait]
impl CancellationProbe for RunTaken {
    async fn is_cancelled(&self) -> Result<bool, String> {
        sqlx::query_scalar::<_, String>(r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(self.run_id)
            .fetch_optional(&self.pool)
            .await
            .map(|status| status.as_deref() != Some("Running"))
            .map_err(|error| error.to_string())
    }
}

/// Says the run is alive every minute, between its steps too: one slow model call can outlast
/// the stale sweep.
fn keep_alive(pool: PgPool, run_id: Uuid) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_secs(60));
        ticker.tick().await;
        loop {
            ticker.tick().await;
            let _ = sqlx::query(
                r#"UPDATE "AIRun" SET "lastHeartbeatAt" = NOW(), "updatedAt" = NOW() WHERE "_id" = $1 AND "status" = 'Running'"#,
            )
            .bind(run_id)
            .execute(&pool)
            .await;
        }
    })
}

/// What a run is told before it starts: its system prompt's own part and its question.
struct Briefing {
    system: String,
    question: String,
    offered_tools: Vec<String>,
}

/// The briefing of an incident's or alert's investigation, or of a security case's response,
/// with what the starting context left out written to the run's activity.
async fn brief(
    services: &InvestigationServices,
    run: &InvestigationToRun,
    activity: &RunActivity,
    mcp: Option<&McpRunToolkit>,
) -> Result<Briefing, String> {
    let mut offered_tools = offered_tools(
        services.clickhouse.is_some(),
        has_command_targets(&services.pool, run.project_id).await,
    );
    let can_run_commands = offered_tools.iter().any(|tool| tool == "run_kubectl");
    if mcp.is_some() {
        offered_tools.extend([LIST_MCP_TOOLS.to_string(), CALL_MCP_TOOL.to_string()]);
    }
    let (persona, context) = if run.subject_kind == "security_case" {
        let context = load_security_case(&services.pool, run.project_id, run.subject_id)
            .await
            .map_err(|error| format!("Failed to build security case context: {error}"))?
            .ok_or_else(|| "The security case no longer exists.".to_string())?;
        (SECURITY_CASE_PERSONA, context)
    } else {
        let (context, omissions) = record_summary(
            &services.pool,
            run.project_id,
            run.subject_kind,
            run.subject_id,
        )
        .await
        .map_err(|error| format!("Failed to build {} context: {error}", run.subject_kind))?
        .ok_or_else(|| format!("The {} no longer exists.", run.subject_kind))?;
        if omissions.has_omissions() {
            activity
                .emit(ActivityEvent {
                    event_type: "ProgressLog",
                    result_summary: Some(json!({
                        "message": omissions.describe(),
                        "severity": "Info",
                        "promptOmissions": omissions,
                    })),
                    ..ActivityEvent::default()
                })
                .await;
        }
        (INVESTIGATION_PERSONA, context)
    };
    let mut system = format!(
        "{}\n\n{persona}",
        build_run_system_prompt(Utc::now(), &offered_tools)
    );
    if can_run_commands {
        system.push_str("\n\n");
        system.push_str(COMMAND_ACCESS_ADDENDUM);
    }
    // The external MCP servers last: what the run may do with them.
    if let Some(mcp) = mcp {
        system.push_str("\n\n");
        system.push_str(&mcp.addendum());
    }
    Ok(Briefing {
        system,
        question: format!("{INVESTIGATION_QUESTION}\n\n{context}"),
        offered_tools,
    })
}

/// The project's MCP servers the run may use (`McpInvestigationTools`): those the rules that
/// investigate the incident or alert allow; every one for a security case. A failure leaves
/// the run with every other tool.
async fn mcp_servers(
    services: &InvestigationServices,
    run: &InvestigationToRun,
) -> Option<McpRunToolkit> {
    let access = services.external_mcp.clone()?;
    let allowance = match RuleEntity::of_kind(run.subject_kind) {
        Some(entity) => {
            mcp_server_allowance(&services.pool, run.project_id, entity, run.subject_id).await
        }
        None => McpServerAllowance::Every,
    };
    McpRunToolkit::for_run(access, run.project_id, &allowance, McpPurpose::Investigation)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(run_id = %run.run_id, "AI: could not offer the project's external MCP servers; investigating without them: {error}");
            None
        })
}

/// What a security case's response is told it is. Its own triage and response are not ported
/// here (#14511).
const SECURITY_CASE_PERSONA: &str = "You are OneUptime AI. A security case needs a first look: investigate it with your read tools and write a short note for the people who will work on it - what happened, the evidence for it, each factual claim carrying its [C#] citation, up to 5 causes you ruled out and why, and the next steps. If the evidence is inconclusive, say so plainly. You are read-only: never claim to have changed anything.";

/// Investigates a claimed run to its end (`AIInvestigationEngine.executeRun`): what the team
/// wrote for OneUptime AI first, then the incident or alert, with the tools that read this
/// project, each step written to the run as it happens. The report is posted to the record's
/// timeline and as an internal note; the run keeps its TL;DR and the impact's numbers, and
/// the record is handed to the rules that fix it. A run that failed, or that is no longer this
/// attempt's, posts nothing. The run keeps to its project's limits per run, an incident's or
/// alert's own time limit first (#14466).
pub async fn run_agentic_investigation(
    services: &InvestigationServices,
    run: InvestigationToRun,
) -> Result<ExecutedInvestigationResult, String> {
    let pool = &services.pool;
    let InvestigationToRun {
        run_id,
        project_id,
        subject_kind,
        subject_id,
        ..
    } = run;
    let activity = Arc::new(RunActivity::new(
        pool.clone(),
        project_id,
        run_id,
        attempt_sequence_base(pool, run_id).await,
    ));
    activity
        .emit(ActivityEvent {
            event_type: "RunStarted",
            ..ActivityEvent::default()
        })
        .await;

    // What the project's team wrote for OneUptime AI, and the notes of the AI rules that
    // investigate this incident or alert and match it: first in the prompt, and recorded in the
    // run's activity word for word.
    let rules = match RuleEntity::of_kind(subject_kind) {
        Some(entity) => ai_context_rules(pool, project_id, entity, subject_id).await,
        None => Vec::new(),
    };
    let ai_context = AiContextActivity::read(pool, project_id, &rules).await;
    if let Some(ai_context) = &ai_context {
        activity
            .emit(ActivityEvent {
                event_type: "ProgressLog",
                result_summary: Some(ai_context.event_summary()),
                ..ActivityEvent::default()
            })
            .await;
    }
    let mcp = mcp_servers(services, &run).await;
    let briefing = match brief(services, &run, &activity, mcp.as_ref()).await {
        Ok(briefing) => briefing,
        Err(error) => {
            mark_run_failed(pool, &activity, run_id, &error).await;
            return Err(error);
        }
    };

    // The report is read by everyone who may see the incident or alert, so the project's other
    // private records are left out of what the run reads.
    let tools = Arc::new(EngineTools::new(
        Arc::clone(&activity),
        Arc::new(PgClickHouseToolExecutor::new(
            pool.clone(),
            services.clickhouse.clone(),
            ToolCallerContext {
                project_id,
                user_id: run.user_id,
                ai_run_id: Some(run_id),
                allow_mutations: false,
                allowed_label_ids: Vec::new(),
                shared_report_of: Some(subject_id),
            },
        )),
        mcp,
    ));
    let system = match &ai_context {
        Some(ai_context) => ai_context.with_prompt(&briefing.system),
        None => briefing.system,
    };
    let mut step = AgenticStepRunRequest::new(
        project_id.to_string(),
        investigation_feature(subject_kind),
        vec![
            LLMMessage::system(system),
            LLMMessage::user(briefing.question),
        ],
        services.provider_config.clone(),
    );
    step.temperature = Some(0.2);
    step.max_tokens = 4_096;
    step.enable_observability_toolbox = true;
    step.allowed_toolbox_tool_names = Some(briefing.offered_tools);
    step.inject_observability_instructions = false;
    step.redact_tool_outputs = true;
    step.redact_output_secrets = true;
    step.protect_request_parameters = true;
    // The lane's time limit comes first (Node's `lane: subjectType === "Alert" ? "Alert" :
    // "Incident"`); a security case has no lane of its own and keeps to the project's.
    step.run_lane = AIRunLane::of_subject(subject_kind);
    step.is_cancelled = Some(Arc::new(RunTaken {
        pool: pool.clone(),
        run_id,
    }));

    let heartbeat = keep_alive(pool.clone(), run_id);
    let answered = AgenticStepRunner::new(
        Arc::new(EngineLlm {
            activity: Arc::clone(&activity),
            inner: Arc::clone(&services.llm),
        }),
        Arc::clone(&tools) as Arc<dyn ObservabilityToolExecutor>,
    )
    .with_run_limits_source(Arc::clone(&services.run_limits))
    .run(&step)
    .await;
    heartbeat.abort();

    let result = match answered {
        Ok(result) if result.cancelled => return Err(ATTEMPT_SUPERSEDED.to_string()),
        Ok(result) if result.success && !result.content.trim().is_empty() => result,
        Ok(result) => {
            let error = result
                .error_message
                .unwrap_or_else(|| "Investigation produced no analysis text.".to_string());
            mark_run_failed(pool, &activity, run_id, &error).await;
            return Err(error);
        }
        Err(error) => {
            let error = format!("Investigation failed: {error}");
            mark_run_failed(pool, &activity, run_id, &error).await;
            return Err(error);
        }
    };

    // The impact's numbers are for the card, and a citation the run never minted is no source:
    // both are off the report before anything reads it.
    let citations = tools.citations();
    let minted: HashSet<String> = citations
        .iter()
        .map(|citation| citation.id.clone())
        .collect();
    let (report, impact) = take_impact_numbers(result.content.trim());
    let report = strip_fabricated_citation_markers(&report, &minted);

    // Only the attempt that still holds the run completes it, and only that one posts.
    let completed_at = Utc::now();
    let completed = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Completed',
               "llmCallCount" = $2,
               "toolCallCount" = $3,
               "totalTokens" = $4,
               "modelName" = NULLIF($5, ''),
               "completedAt" = $6,
               "lastHeartbeatAt" = $6,
               "updatedAt" = $6,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Running' AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(i32::try_from(result.llm_call_count).unwrap_or(i32::MAX))
    .bind(i32::try_from(result.tool_call_count).unwrap_or(i32::MAX))
    .bind(i32::try_from(result.total_tokens).unwrap_or(i32::MAX))
    .bind(
        result
            .model_name
            .trim()
            .chars()
            .take(100)
            .collect::<String>(),
    )
    .bind(completed_at)
    .execute(pool)
    .await
    .map_err(|error| format!("could not complete the run: {error}"))?;
    if completed.rows_affected() == 0 {
        return Err(ATTEMPT_SUPERSEDED.to_string());
    }

    // A run a limit stopped says so in its activity, as a warning: which limit, and where to
    // change it, whatever it went on to write (Node's `ProgressLog` of `stopNoteText`).
    if let Some(stop_note_text) = result.stop_note_text.as_deref() {
        activity
            .emit(ActivityEvent {
                event_type: "ProgressLog",
                result_summary: Some(json!({ "message": stop_note_text, "severity": "Warning" })),
                ..ActivityEvent::default()
            })
            .await;
    }

    let reader = services.project_llm.clone().map(|llm| ReportReader {
        llm,
        project_id,
        run_id,
        incident_id: (subject_kind == "incident").then_some(subject_id),
        alert_id: (subject_kind == "alert").then_some(subject_id),
        llm_provider_id: run.llm_provider_id,
    });
    let (tldr, confidence) = match &reader {
        Some(reader) => {
            let (tldr, confidence) =
                tokio::join!(reader.tldr(&report), reader.confidence(&report, &citations));
            (tldr, Some(confidence))
        }
        None => (None, None),
    };
    // What the card shows above the report, stored before the report is posted.
    let summary = tldr.or_else(|| InvestigationTldr::summarize(&report).map(|tldr| tldr.summary));
    if let Some(summary) = &summary {
        let stored = sqlx::query(
            r#"UPDATE "AIRun" SET "analysisTldr" = $2, "updatedAt" = now() WHERE "_id" = $1"#,
        )
        .bind(run_id)
        .bind(summary.chars().take(500).collect::<String>())
        .execute(pool)
        .await;
        if let Err(error) = stored {
            tracing::error!(%run_id, "AI: failed to store the TL;DR: {error}");
        }
    }
    if let Some(impact) = &impact {
        activity
            .emit(ActivityEvent {
                event_type: "InvestigationImpact",
                result_summary: Some(json!({
                    "message": impact.describe(),
                    "impactNumbers": impact.to_json(),
                })),
                ..ActivityEvent::default()
            })
            .await;
    }

    // The report as it is posted, kept and shown: the heading, the analysis, the note of a
    // limit that stopped the run, the evidence it checked (Node's `buildBrandedMarkdown`).
    let posted = build_branded_report(
        &report,
        result.stop_note.as_deref(),
        &citations,
        result.tool_call_count,
        Some(result.model_name.as_str()),
    );
    let subject = match subject_kind {
        "incident" => Some(InvestigationSubject::Incident(subject_id)),
        "alert" => Some(InvestigationSubject::Alert(subject_id)),
        _ => None,
    };
    if let Some(subject) = subject {
        post_root_cause_feed(pool, project_id, subject, run_id, &posted, completed_at).await;
        post_internal_note(pool, project_id, subject, &posted).await;
    }
    let ruled_out_causes = extract_ruled_out_causes(&report, 5);
    activity
        .emit(ActivityEvent {
            event_type: "RunCompleted",
            result_summary: Some(json!({
                "tldr": summary,
                "isConfident": confidence.map(Confidence::is_confident),
                "evidenceCount": citations.len(),
                "ruledOutCauses": ruled_out_causes,
                "analysis": report,
            })),
            ..ActivityEvent::default()
        })
        .await;

    // The record waited for its investigation: the rules that fix it are asked now.
    let handed_off = match subject {
        Some(InvestigationSubject::Incident(id)) => {
            evaluate_rules_for_incident(pool, project_id, id).await
        }
        Some(InvestigationSubject::Alert(id)) => {
            evaluate_rules_for_alert(pool, project_id, id).await
        }
        None => {
            return Ok(executed(
                run_id,
                report,
                summary,
                citations,
                ruled_out_causes,
                &result,
                false,
            ))
        }
    };
    let settled = match handed_off {
        Ok(outcome) => outcome.settled_waiting_decision,
        Err(error) => {
            tracing::error!(%run_id, "AI: could not ask the rules that fix what was investigated: {error}");
            false
        }
    };
    Ok(executed(
        run_id,
        report,
        summary,
        citations,
        ruled_out_causes,
        &result,
        settled,
    ))
}

/// What the run came to, for its caller.
fn executed(
    run_id: Uuid,
    analysis: String,
    tldr: Option<String>,
    citations: Vec<ReportCitation>,
    ruled_out_causes: Vec<String>,
    result: &AgenticStepRunResult,
    remediation_handoff_settled: bool,
) -> ExecutedInvestigationResult {
    ExecutedInvestigationResult {
        run_id,
        analysis,
        tldr,
        evidence: citations
            .into_iter()
            .map(|citation| {
                json!({
                    "kind": "tool_execution",
                    "citationId": citation.id,
                    "toolName": citation.tool_name,
                    "rowCount": citation.row_count,
                })
            })
            .collect(),
        ruled_out_causes,
        llm_calls: u32::try_from(result.llm_call_count).unwrap_or(u32::MAX),
        tool_calls: u32::try_from(result.tool_call_count).unwrap_or(u32::MAX),
        total_tokens: result.total_tokens,
        remediation_handoff_settled,
    }
}

/// What the queue's worker runs an investigation with.
#[derive(Debug, Clone)]
pub struct QueuedRunServices {
    /// The projects' records.
    pub pool: PgPool,
    /// Their telemetry, when the server reads ClickHouse.
    pub clickhouse: Option<Arc<dyn ClickHouseQueryClient>>,
    /// The projects' AI service, every model call's way to the provider.
    pub project_llm: Arc<dyn ProjectLlm>,
    /// The projects' limits per run.
    pub run_limits: Arc<dyn AiRunLimitsSource>,
    /// What the projects' own MCP servers are reached with.
    pub external_mcp: Option<ExternalMcpAccess>,
}

/// Entry point exposed for `ou-workers/src/consumers/ai_investigation.rs`:
/// executes a queued `AIRun` (by `run_id`) OR creates & runs a `SecurityCaseResponse`
/// investigation (by `security_case_id`) with the full toolbox, every model call through the
/// project's [`ProjectLlm`] (see [`investigation_llm_backend`]), within the project's limits
/// per run from `run_limits`. Never marks a failed or unconfigured run as `Completed`: a run
/// whose project has no provider, has AI off or is out of credits ends as `Error` with the
/// reason.
pub async fn execute_queued_ai_run(
    services: &QueuedRunServices,
    run_id: Option<Uuid>,
    security_case_id: Option<Uuid>,
    project_id_hint: Option<Uuid>,
) -> Result<ExecutedInvestigationResult, String> {
    let pool = &services.pool;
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
            let base = attempt_sequence_base(pool, rid).await;
            let activity = RunActivity::new(pool.clone(), pid, rid, base);
            mark_run_failed(pool, &activity, rid, msg).await;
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
        Arc::clone(&services.project_llm),
        project_id,
        subject_kind,
        subject_id,
        resolved_run_id,
        None,
        preferred_provider,
    );

    run_agentic_investigation(
        &InvestigationServices {
            pool: pool.clone(),
            clickhouse: services.clickhouse.clone(),
            llm: llm_backend,
            provider_config: ProjectLlmBackend::request_provider_config(),
            project_llm: Some(Arc::clone(&services.project_llm)),
            run_limits: Arc::clone(&services.run_limits),
            external_mcp: services.external_mcp.clone(),
        },
        InvestigationToRun {
            run_id: resolved_run_id,
            project_id,
            subject_kind,
            subject_id,
            user_id: None,
            llm_provider_id: preferred_provider,
        },
    )
    .await
}

/// A security case, as its first look starts from it.
async fn load_security_case(
    pool: &PgPool,
    project_id: Uuid,
    case_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "title", "description", "status", "severity"
             FROM "SecurityCase"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(case_id)
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let mut lines = vec![
        "# Security case".to_string(),
        format!("securityCaseId: {case_id}"),
    ];
    for (name, label) in [
        ("title", "Title"),
        ("severity", "Severity"),
        ("status", "Status"),
        ("description", "Description"),
    ] {
        let text: Option<String> = row.try_get(name)?;
        if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
            lines.push(format!(
                "{label}: {}",
                field(Some(&text), MAX_PROMPT_FIELD_LENGTH, None)
            ));
        }
    }
    Ok(Some(lines.join("\n")))
}

/// Ends a run that is still this attempt's as failed, with why.
async fn mark_run_failed(pool: &PgPool, activity: &RunActivity, run_id: Uuid, reason: &str) {
    let clipped: String = reason.chars().take(500).collect();
    let failed = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Error',
               "errorMessage" = $2,
               "completedAt" = now(),
               "lastHeartbeatAt" = now(),
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Running' AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .bind(&clipped)
    .execute(pool)
    .await;
    match failed {
        Ok(done) if done.rows_affected() == 0 => {}
        Ok(_) => {
            activity
                .emit(ActivityEvent {
                    event_type: "RunFailed",
                    result_summary: Some(json!({ "errorMessage": clipped })),
                    ..ActivityEvent::default()
                })
                .await;
        }
        Err(error) => tracing::error!(%run_id, "AI: could not mark the run as failed: {error}"),
    }
}

/// Files the report as an internal note too, where responders work together: without the
/// notice a person's note gives, since the report's feed item is the one that tells them
/// (`isOwnerNotified`).
async fn post_internal_note(
    pool: &PgPool,
    project_id: Uuid,
    subject: InvestigationSubject,
    markdown: &str,
) {
    let (sql, subject_id) = match subject {
        InvestigationSubject::Incident(id) => (
            r#"INSERT INTO "IncidentInternalNote" ("_id", "version", "projectId", "incidentId", "note", "isOwnerNotified")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
            id,
        ),
        InvestigationSubject::Alert(id) => (
            r#"INSERT INTO "AlertInternalNote" ("_id", "version", "projectId", "alertId", "note", "isOwnerNotified")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
            id,
        ),
    };
    let posted = sqlx::query(sql)
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(subject_id)
        .bind(markdown)
        .execute(pool)
        .await;
    if let Err(error) = posted {
        tracing::error!(%subject_id, "AI: failed to file the investigation's report as an internal note: {error}");
    }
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
        // A heading, or a section's title in bold as the persona asks for it.
        if trimmed.starts_with('#') || trimmed.starts_with("**") {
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
    let entity = if is_incident {
        RuleEntity::Incident
    } else {
        RuleEntity::Alert
    };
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

    // Load subject metadata (severity order, resolved flag, monitorId).
    let (is_resolved, sev_order, monitor_id) = if is_incident {
        let r = sqlx::query(
            r#"SELECT COALESCE(s."isResolvedState", FALSE) AS "isResolved",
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
            r.try_get::<bool, _>("isResolved").unwrap_or(false),
            r.try_get::<Option<i32>, _>("sevOrder").ok().flatten(),
            mon,
        )
    } else {
        let r = sqlx::query(
            r#"SELECT a."monitorId",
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

    // The project's AI rules that investigate say which incidents (or alerts) OneUptime AI
    // works on, after how long, and with which provider. Investigating only reads, so rules
    // that cannot be read leave the record in scope.
    let scope = match investigation_rules(pool, project_id, entity).await {
        Ok(rules) => match RuleSubject::load(pool, project_id, entity, subject_id).await {
            Ok(Some(subject)) => investigation_scope(&rules, &subject),
            Ok(None) => return Err(format!("{} not found.", entity.name())),
            Err(error) => {
                tracing::error!(%project_id, "AI: could not read what the AI rules match on; investigating as if there were none: {error}");
                InvestigationScope::without_rules()
            }
        },
        Err(error) => {
            tracing::error!(%project_id, "AI: could not read the AI rules that investigate; investigating as if there were none: {error}");
            InvestigationScope::without_rules()
        }
    };
    if !scope.is_in_scope {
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
    let chosen_provider_id = scope.llm_provider_id;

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
    if scope.wait_minutes > 0 {
        let wait_until = now + ChronoDuration::minutes(i64::from(scope.wait_minutes));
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
