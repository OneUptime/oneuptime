//! AI investigations of incidents and alerts: a queued run investigated to its end on
//! [`crate::investigation_engine`], and the AI First Responder's hold on a page and its
//! release (#14463, #14462). Which new records are investigated, and when, is
//! [`crate::investigation_start`]'s; what becomes of a failed attempt,
//! [`crate::run_attempts`]'.

use crate::agentic::{
    AgenticStepRunRequest, AgenticStepRunResult, AgenticStepRunner, CancellationProbe,
    LlmCompletionBackend, NewContextSource, ObservabilityToolExecutor,
};
use crate::ai_context::AiContextActivity;
use crate::ai_rules::{
    ai_context_rules, code_repository_allowance, mcp_server_allowance, RuleEntity,
};
use crate::ask_ai::history::strip_fabricated_citation_markers;
use crate::ask_ai::prompt::build_run_system_prompt;
use crate::ask_ai::tools::all_tools;
use crate::auto_remediation::{mcp_fix_runner, plan_runner, RemediationServices};
use crate::code_fix::fix_from_incident::{auto_enqueue_from_recommended_investigation, FixSubject};
use crate::code_fix::instrumentation_fix::enqueue_for_inconclusive_investigation;
use crate::command_reach::CommandReach;
use crate::external_mcp::toolkit::{
    ExternalMcpAccess, McpPurpose, McpRunToolkit, McpServerAllowance, CALL_MCP_TOOL, LIST_MCP_TOOLS,
};
use crate::governance::{
    AIAgentRunLimits, AIRunLane, AI_ALERT_INVESTIGATION_FEATURE, AI_INCIDENT_INVESTIGATION_FEATURE,
    AI_INSIGHT_TRIAGE_FEATURE, AI_SECURITY_CASE_TRIAGE_FEATURE,
};
use crate::incident_follow_up::{check_again_if_due, why_again, WhyAgain};
use crate::insight_triage::{code_repositories_of_triage, insight_summary, keep_triage};
use crate::investigation_card::SubjectKind;
use crate::investigation_context::{self, log_stall, RunSubject, StartingContext};
use crate::investigation_coverage::{CoveredAlerts, Opening};
use crate::investigation_engine::{
    offered_tools, record_summary, ActivityEvent, Confidence, EngineLlm, EngineTools, ReportReader,
    RunActivity, INVESTIGATION_PERSONA, INVESTIGATION_QUESTION,
};
use crate::investigation_impact::{take_impact_numbers, ImpactNumbers};
use crate::investigation_recording::{
    is_run_recorded, save_for_run as save_investigation_recording,
    InvestigationRecordedToolDefinition, InvestigationRecorder, InvestigationRecordingInputs,
    InvestigationRecordingRunLimits,
};
use crate::investigation_report::{build_branded_report, with_lead, ReportCitation};
use crate::llm::{LLMMessage, LLMProviderConfig, LlmType};
use crate::project_llm_backend::{ProjectLlmBackend, ProjectLlmCallContext};
use crate::prompt_text::{field, PromptOmissions, MAX_PROMPT_FIELD_LENGTH};
use crate::report_text::{extract_ruled_out_causes, report_summary, with_ai_context};
use crate::root_cause_post::{post_root_cause, RootCauseNews};
use crate::run_attempts::{fail_or_requeue, FailedAttemptOutcome};
use crate::run_limits::AiRunLimitsSource;
use crate::run_queue::hand_off_settled_investigation;
use crate::run_readers::RunReaders;
use crate::service::ProjectLlm;
use crate::toolbox::{build_full_toolbox_definitions, ClickHouseQueryClient};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_code_host::allowance::{CodeRepositoryAllowance, EVERY_CODE_REPOSITORY};
use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedRelay};
use ou_db_pg::read_audience_reader::ReadAudienceSubject;
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{announce_insert, PgService};
use parking_lot::Mutex;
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
                  "requestTimeoutInSeconds",
                  COALESCE("isDefault", FALSE) AS "isDefault",
                  COALESCE("isGlobalLlm", FALSE) AS "isGlobalLlm"
           FROM "LlmProvider"
           WHERE "deletedAt" IS NULL
             AND (
                 ($2::uuid IS NOT NULL AND "_id" = $2 AND ("projectId" = $1 OR ("projectId" IS NULL AND COALESCE("isGlobalLlm", FALSE) = TRUE)))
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
        row_project_id.is_none() && row.try_get::<bool, _>("isGlobalLlm").unwrap_or(false);
    let request_timeout_in_seconds: Option<u64> = row
        .try_get::<Option<i32>, _>("requestTimeoutInSeconds")
        .ok()
        .flatten()
        .filter(|&seconds| seconds > 0)
        .and_then(|seconds| u64::try_from(seconds).ok());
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
        request_timeout_in_seconds,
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
    } else if subject_kind.eq_ignore_ascii_case("insight") {
        AI_INSIGHT_TRIAGE_FEATURE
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
    /// The model service OneUptime AI's own writes go through, hooks and all: the fix pull
    /// request an investigation that blames the code queues on its own. Without it none is
    /// queued, and a person opens it from the card.
    pub model_service: Option<Arc<PgService>>,
    /// Percent of completed incident and alert investigations that keep an `AIRunRecording`
    /// (`AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT`, `0..=100`, default `0`).
    pub recording_sample_percent: u8,
}

/// A claimed run, and what it investigates.
#[derive(Debug, Clone)]
pub struct InvestigationToRun {
    /// `AIRun._id`, whose status is `Running`.
    pub run_id: Uuid,
    /// The project.
    pub project_id: Uuid,
    /// `"incident"`, `"alert"`, `"security_case"` or `"insight"`.
    pub subject_kind: &'static str,
    /// The incident, alert or security case.
    pub subject_id: Uuid,
    /// The LLM provider every call of the run is handed: the one its rule picked, when it is
    /// used (`RuleLlmProviderChoice.llmProviderId`).
    pub llm_provider_id: Option<Uuid>,
    /// What the run's activity says first of its provider, when a rule picked one: the provider
    /// it used, or why it used another (`LlmProviderChoice.getEventSummary`).
    pub llm_provider_event: Option<Value>,
}

/// What an attempt stops with once its run is another's (`AI_RUN_ATTEMPT_SUPERSEDED_MESSAGE`):
/// the stale sweep, a shutdown's hand-back or a cancel moved the run on.
pub(crate) const ATTEMPT_SUPERSEDED: &str =
    "This attempt stopped: the run was handed to another attempt or ended while it was working.";

/// Each attempt of a run numbers its activity in a block of its own, above every row before it
/// (`AI_RUN_ATTEMPT_SEQUENCE_STRIDE`), so two attempts are never drawn in among each other.
const ATTEMPT_SEQUENCE_STRIDE: i32 = 1_000_000;

/// One attempt of a run, as its claim numbered it. Only the attempt that still holds the run
/// says it is alive, completes it or fails it.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Attempt {
    run_id: Uuid,
    /// Which claim of the run it is.
    pub(crate) number: i32,
    /// How many of the claims a server shutting down gave back.
    pub(crate) handed_back: i32,
    /// Where its activity starts.
    pub(crate) first_event: i32,
}

impl Attempt {
    pub(crate) async fn load(pool: &PgPool, run_id: Uuid) -> Result<Self, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT COALESCE("attemptCount", 0) AS "number",
                      COALESCE("handedBackCount", 0) AS "handedBack",
                      (SELECT MAX("sequence") FROM "AIRunEvent"
                        WHERE "aiRunId" = $1 AND "deletedAt" IS NULL) AS "lastEvent"
                 FROM "AIRun" WHERE "_id" = $1"#,
        )
        .bind(run_id)
        .fetch_one(pool)
        .await?;
        let last_event: Option<i32> = row.try_get("lastEvent")?;
        Ok(Self {
            run_id,
            number: row.try_get("number")?,
            handed_back: row.try_get("handedBack")?,
            first_event: last_event.map_or(0, |last| {
                (last / ATTEMPT_SEQUENCE_STRIDE)
                    .checked_add(1)
                    .and_then(|block| block.checked_mul(ATTEMPT_SEQUENCE_STRIDE))
                    .unwrap_or_else(|| last.saturating_add(1))
            }),
        })
    }

    /// Ends the attempt as failed (`failOrRequeue`): the run is queued again for later when a
    /// repeat could fix it, else it is over, and the rules that fix what it investigated go on.
    /// What a repeat cannot fix - the record is gone - `may_not_be_repeated`.
    pub(crate) async fn fail(
        self,
        pool: &PgPool,
        activity: &RunActivity,
        error: &str,
        may_not_be_repeated: bool,
    ) {
        let run_id = self.run_id;
        let failed = match fail_or_requeue(
            pool,
            run_id,
            self.number,
            self.handed_back,
            error,
            may_not_be_repeated,
        )
        .await
        {
            Ok(failed) => failed,
            Err(error) => {
                tracing::error!(%run_id, "AI: could not end a failed attempt; the stale sweep settles its run: {error}");
                return;
            }
        };
        let Some(event_type) = failed.outcome.event_type() else {
            return;
        };
        activity
            .emit(ActivityEvent {
                event_type,
                result_summary: Some(json!({
                    "attemptEnd": failed.attempt_end,
                    "errorMessage": error.chars().take(400).collect::<String>(),
                })),
                ..ActivityEvent::default()
            })
            .await;
        if failed.outcome == FailedAttemptOutcome::Finalized {
            hand_off_settled_investigation(pool, run_id).await;
        }
    }

    /// Says the run is alive every minute, between its steps too: one slow model call can
    /// outlast the stale sweep.
    pub(crate) fn keep_alive(self, pool: PgPool) -> tokio::task::JoinHandle<()> {
        ou_runtime::requests::spawn(async move {
            let mut ticker = tokio::time::interval(Duration::from_secs(60));
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let _ = sqlx::query(
                    r#"UPDATE "AIRun" SET "lastHeartbeatAt" = now(), "updatedAt" = now()
                        WHERE "_id" = $1 AND "status" = 'Running' AND COALESCE("attemptCount", 0) = $2"#,
                )
                .bind(self.run_id)
                .bind(self.number)
                .execute(&pool)
                .await;
            }
        })
    }
}

/// Whether the run is no longer this attempt's: the loop asks before each call.
#[derive(Debug)]
pub(crate) struct RunTaken {
    pub(crate) pool: PgPool,
    pub(crate) attempt: Attempt,
}

#[async_trait]
impl CancellationProbe for RunTaken {
    async fn is_cancelled(&self) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            r#"SELECT "status" = 'Running' AND COALESCE("attemptCount", 0) = $2
                 FROM "AIRun" WHERE "_id" = $1"#,
        )
        .bind(self.attempt.run_id)
        .bind(self.attempt.number)
        .fetch_optional(&self.pool)
        .await
        .map(|is_ours| is_ours != Some(true))
        .map_err(|error| error.to_string())
    }
}

impl InvestigationToRun {
    /// Everyone who may see what it investigates: they read what the run writes.
    async fn readers(&self, services: &InvestigationServices) -> Result<RunReaders, String> {
        let subject_if = |kind: &str| (self.subject_kind == kind).then_some(self.subject_id);
        let subject = ReadAudienceSubject {
            project_id: self.project_id,
            incident_id: subject_if("incident"),
            alert_id: subject_if("alert"),
            security_case_id: subject_if("security_case"),
            ai_insight_id: subject_if("insight"),
            ..ReadAudienceSubject::default()
        };
        let (service, clickhouse) = (&services.model_service, &services.clickhouse);
        RunReaders::of_subject(
            &services.pool,
            service.as_ref(),
            clickhouse.as_ref(),
            &subject,
        )
        .await
        .map_err(|error| {
            let subject = self.subject_kind.replace('_', " ");
            format!("Failed to build {subject} context: {error}")
        })
    }
}

/// What a run is told before it starts: its system prompt's own part and its question.
struct Briefing {
    system: String,
    question: String,
    context_text: String,
    additional_instructions: Option<String>,
    offered_tools: Vec<String>,
    extra_tools: Vec<InvestigationRecordedToolDefinition>,
    reach: CommandReach,
    /// Why its incident is checked again, of a second investigation.
    again: Option<WhyAgain>,
}

impl Briefing {
    /// Adds the alerts of other series that joined the run, and what it does with them.
    fn covers(&mut self, opening: &Opening) {
        self.question.push_str(&opening.context);
        self.context_text.push_str(&opening.context);
        let instructions = self.additional_instructions.get_or_insert_with(String::new);
        for text in [&mut self.system, instructions] {
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(opening.instructions);
        }
    }
}

/// The briefing of an incident's or alert's investigation, or of a security case's response,
/// with what the starting context left out written to the run's activity. `Ok(None)` when the
/// record is gone.
async fn brief(
    services: &InvestigationServices,
    run: &InvestigationToRun,
    readers: &RunReaders,
    activity: &RunActivity,
    mcp: Option<&McpRunToolkit>,
    prompt_time: DateTime<Utc>,
) -> Result<Option<Briefing>, String> {
    let (pool, project_id) = (&services.pool, run.project_id);
    let again = why_again(pool, run, activity).await;
    let whole = |summary: Option<String>| summary.map(|text| (text, PromptOmissions::default()));
    let summary = match run.subject_kind {
        "insight" => insight_summary(pool, project_id, run.subject_id)
            .await
            .map(whole),
        "security_case" => load_security_case(pool, project_id, run.subject_id)
            .await
            .map(whole),
        kind => record_summary(pool, project_id, kind, run.subject_id).await,
    };
    let failed = |error| {
        let subject = run.subject_kind.replace('_', " ");
        format!("Failed to build {subject} context: {error}")
    };
    let Some((mut context, omissions)) = summary.map_err(|error| failed(error.to_string()))? else {
        return Ok(None);
    };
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
    // Beside an insight or a security case nothing is read for its run, and it runs no command:
    // nobody asked.
    let about = RunSubject::of(run.run_id, project_id, run.subject_kind, run.subject_id);
    let starting = match about {
        Some(about) => investigation_context::read(readers, about)
            .await
            .map_err(|error| failed(error.to_string()))?,
        None => StartingContext::default(),
    };
    let StartingContext {
        text,
        activity: notes,
        instructions,
        reach,
    } = starting;
    context.push_str(&text);
    for note in notes {
        activity
            .emit(ActivityEvent {
                event_type: "ProgressLog",
                result_summary: Some(note),
                ..ActivityEvent::default()
            })
            .await;
    }
    if let Some(again) = &again {
        context = format!("{}\n{context}", again.context());
    }
    let mut offered_tools = offered_tools(services.clickhouse.is_some());
    offered_tools.extend(reach.tools().into_iter().map(str::to_string));
    if mcp.is_some() {
        offered_tools.extend([LIST_MCP_TOOLS.to_string(), CALL_MCP_TOOL.to_string()]);
    }
    let standard_names: HashSet<&str> = all_tools().map(|tool| tool.name).collect();
    let offered_set: HashSet<&str> = offered_tools.iter().map(String::as_str).collect();
    let extra_tools: Vec<InvestigationRecordedToolDefinition> =
        build_full_toolbox_definitions(false, true)
            .into_iter()
            .filter(|def| {
                offered_set.contains(def.name.as_str())
                    && !standard_names.contains(def.name.as_str())
            })
            .map(|def| InvestigationRecordedToolDefinition {
                name: def.name,
                description: def.description,
                input_schema: def.input_schema,
            })
            .collect();
    let persona = if run.subject_kind == "security_case" {
        SECURITY_CASE_PERSONA
    } else {
        INVESTIGATION_PERSONA
    };
    let mut system = format!(
        "{}\n\n{persona}",
        build_run_system_prompt(prompt_time, &offered_tools)
    );
    let mut addenda = instructions;
    // The external MCP servers last: what the run may do with them.
    if let Some(mcp) = mcp {
        addenda.push(mcp.addendum());
    }
    let additional_instructions = (!addenda.is_empty()).then(|| addenda.join("\n\n"));
    if let Some(addendum) = &additional_instructions {
        system.push_str("\n\n");
        system.push_str(addendum);
    }
    Ok(Some(Briefing {
        system,
        question: format!("{INVESTIGATION_QUESTION}\n\n{context}"),
        context_text: context,
        additional_instructions,
        offered_tools,
        extra_tools,
        reach,
        again,
    }))
}

/// The alerts that joined an alert's run. Its briefing names those that did already; its model is
/// told of the others before its next step.
async fn covered_alerts(
    readers: &RunReaders,
    run: &InvestigationToRun,
    briefing: &mut Briefing,
) -> Option<Arc<CoveredAlerts>> {
    if run.subject_kind != "alert" {
        return None;
    }
    let covered = CoveredAlerts::new(readers.clone(), run.run_id, run.subject_id);
    if let Some(opening) = covered.opening().await {
        briefing.covers(&opening);
    }
    Some(Arc::new(covered))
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
        // An insight's triage uses none: which it may is its AI rules' to say (#14466).
        None if run.subject_kind == "insight" => return None,
        None => McpServerAllowance::Every,
    };
    McpRunToolkit::for_run(access, run.project_id, &allowance, McpPurpose::Investigation)
        .await
        .unwrap_or_else(|error| {
            tracing::error!(run_id = %run.run_id, "AI: could not offer the project's external MCP servers; investigating without them: {error}");
            None
        })
}

/// What the project's team wrote for OneUptime AI, and the notes of the AI rules that investigate
/// this incident or alert and match it: first in the prompt, and recorded in the run's activity
/// word for word.
async fn ai_context(
    pool: &PgPool,
    run: &InvestigationToRun,
    activity: &RunActivity,
) -> Option<AiContextActivity> {
    let rules = match RuleEntity::of_kind(run.subject_kind) {
        Some(entity) => ai_context_rules(pool, run.project_id, entity, run.subject_id).await,
        None => Vec::new(),
    };
    let ai_context = AiContextActivity::read(pool, run.project_id, &rules).await?;
    activity
        .emit(ActivityEvent {
            event_type: "ProgressLog",
            result_summary: Some(ai_context.event_summary()),
            ..ActivityEvent::default()
        })
        .await;
    Some(ai_context)
}

/// The code repositories the run may read: those that the AI rules that investigate its incident
/// or alert name, or those of the product whose problem its insight is.
async fn code_repositories(pool: &PgPool, run: &InvestigationToRun) -> CodeRepositoryAllowance {
    match RuleEntity::of_kind(run.subject_kind) {
        Some(entity) => {
            code_repository_allowance(pool, run.project_id, entity, run.subject_id).await
        }
        None if run.subject_kind == "insight" => {
            code_repositories_of_triage(pool, run.project_id, run.subject_id).await
        }
        None => EVERY_CODE_REPOSITORY,
    }
}

/// System persona for a security case first-look investigation. Security case triage and
/// response routes themselves are served by `ou-domain-platform`.
const SECURITY_CASE_PERSONA: &str = "You are OneUptime AI. A security case needs a first look: investigate it with your read tools and write a short note for the people who will work on it - what happened, the evidence for it, each factual claim carrying its [C#] citation, up to 5 causes you ruled out and why, and the next steps. If the evidence is inconclusive, say so plainly. You are read-only: never claim to have changed anything.";

/// Investigates a claimed run to its end (`AIInvestigationEngine.executeRun`): what the team
/// wrote for OneUptime AI first, then the incident or alert, with the tools that read this
/// project, each step written to the run as it happens. The report is posted to the record's
/// timeline, an incident's as an internal note too, and to the timelines of the alerts that
/// joined the run; the run keeps its TL;DR and the impact's numbers, and the record is handed to
/// the rules that fix it. A run that failed, or that is no longer this attempt's, posts nothing.
/// The run keeps to its project's limits per run, an incident's or alert's own time limit first
/// (#14466).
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
    let attempt = Attempt::load(pool, run_id).await.map_err(|error| {
        tracing::error!(%run_id, "AI: could not read which attempt of a run this is: {error}");
        format!("could not read which attempt of run {run_id} this is: {error}")
    })?;
    let activity = Arc::new(RunActivity::new(
        pool.clone(),
        project_id,
        run_id,
        attempt.first_event,
    ));
    activity
        .emit(ActivityEvent {
            event_type: "RunStarted",
            ..ActivityEvent::default()
        })
        .await;
    // Everyone who may see the incident, alert or insight reads what the run writes. Without
    // them nothing is read.
    let readers = match run.readers(services).await {
        Ok(readers) => readers.with_code_repositories(code_repositories(pool, &run).await),
        Err(error) => {
            attempt.fail(pool, &activity, &error, false).await;
            return Err(error);
        }
    };
    // When a rule picked the run's LLM provider: which it uses, or why another, first.
    if let Some(llm_provider_event) = run.llm_provider_event.clone() {
        activity
            .emit(ActivityEvent {
                event_type: "ProgressLog",
                result_summary: Some(llm_provider_event),
                ..ActivityEvent::default()
            })
            .await;
    }

    let ai_context = ai_context(pool, &run, &activity).await;
    let mcp = mcp_servers(services, &run).await;
    let prompt_time = Utc::now();
    let briefing = brief(
        services,
        &run,
        &readers,
        &activity,
        mcp.as_ref(),
        prompt_time,
    );
    let mut briefing = match briefing.await {
        Ok(Some(briefing)) => briefing,
        Ok(None) => {
            let gone = format!("The {} no longer exists.", subject_kind.replace('_', " "));
            attempt.fail(pool, &activity, &gone, true).await;
            return Err(gone);
        }
        Err(error) => {
            attempt.fail(pool, &activity, &error, false).await;
            return Err(error);
        }
    };
    let covered = covered_alerts(&readers, &run, &mut briefing).await;

    // Incident and alert investigations sampled by `AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT`
    // keep what they saw so a replay can run on the exact same data later (#14717).
    let record_for_replay = matches!(subject_kind, "incident" | "alert");
    let recorder = (record_for_replay
        && is_run_recorded(run_id, services.recording_sample_percent))
    .then(|| Arc::new(Mutex::new(InvestigationRecorder::new())));

    let run_lane = AIRunLane::of_subject(subject_kind);
    let run_limits = services
        .run_limits
        .read(&project_id.to_string(), run_lane)
        .await;
    let ends_at = run_limits.deadline_at_ms(Utc::now().timestamp_millis());
    let reach = briefing
        .reach
        .until(DateTime::from_timestamp_millis(ends_at));
    let tools = Arc::new(
        EngineTools::new(Arc::clone(&activity), &readers, mcp)
            .with_commands(&readers, Arc::new(reach))
            .with_recorder(recorder.clone()),
    );
    let system = with_ai_context(ai_context.as_ref(), briefing.system);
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
    step.run_lane = run_lane;
    step.run_limits = Some(run_limits.clone());
    step.is_cancelled = Some(Arc::new(RunTaken {
        pool: pool.clone(),
        attempt,
    }));
    step.new_context = covered
        .clone()
        .map(|covered| covered as Arc<dyn NewContextSource>);

    let heartbeat = attempt.keep_alive(pool.clone());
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
            attempt.fail(pool, &activity, &error, false).await;
            return Err(error);
        }
        Err(error) => {
            let error = format!("Investigation failed: {error}");
            attempt.fail(pool, &activity, &error, false).await;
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

    // Only the attempt that still holds the run completes it, and only that one posts. An
    // incident's or alert's run decides whether a change in the code is recommended once its
    // report is posted: pending until then.
    let completed_at = Utc::now();
    let fix_subject = match subject_kind {
        "incident" => Some(FixSubject {
            kind: SubjectKind::Incident,
            id: subject_id,
        }),
        "alert" => Some(FixSubject {
            kind: SubjectKind::Alert,
            id: subject_id,
        }),
        _ => None,
    };
    let completed = sqlx::query(
        r#"UPDATE "AIRun"
           SET "status" = 'Completed',
               "codeFixRecommendation" = CASE WHEN $8 THEN 'Pending' ELSE "codeFixRecommendation" END,
               "llmCallCount" = $2,
               "toolCallCount" = $3,
               "totalTokens" = $4,
               "modelName" = NULLIF($5, ''),
               "llmProviderType" = COALESCE(
                   (SELECT call."llmType" FROM "LlmLog" call
                     WHERE call."aiRunId" = $1 AND call."status" = 'Success'
                     ORDER BY call."createdAt" DESC LIMIT 1),
                   "llmProviderType"),
               "completedAt" = $6,
               "lastHeartbeatAt" = $6,
               "updatedAt" = $6,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Running' AND COALESCE("attemptCount", 0) = $7
             AND "deletedAt" IS NULL"#,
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
    .bind(attempt.number)
    .bind(fix_subject.is_some())
    .execute(pool)
    .await
    .map_err(|error| format!("could not complete the run: {error}"))?;
    if completed.rows_affected() == 0 {
        return Err(ATTEMPT_SUPERSEDED.to_string());
    }

    // Not of a run that was told of more alerts while it worked: a replay would not be.
    let was_told_more = covered
        .as_ref()
        .is_some_and(|covered| covered.has_told_while_it_worked());
    if let Some(recorder) = recorder.filter(|_| !was_told_more) {
        save_completed_investigation_recording(
            services,
            project_id,
            run_id,
            recorder,
            briefing.context_text,
            briefing.additional_instructions,
            briefing.extra_tools,
            ai_context.as_ref(),
            prompt_time,
            &run_limits,
            step.max_tokens,
            &result.model_name,
        )
        .await;
    }

    // What the last line of the report counts.
    let counted = AgenticStepRunResult {
        tool_call_count: tools.calls_to_count(result.tool_call_count),
        ..result.clone()
    };
    let (summary, ruled_out_causes) = finalize_and_post_investigation_report(
        services,
        &activity,
        project_id,
        run_id,
        subject_kind,
        subject_id,
        run.llm_provider_id,
        fix_subject,
        briefing.again.as_ref(),
        covered.as_deref(),
        completed_at,
        &report,
        impact.as_ref(),
        &citations,
        &counted,
    )
    .await;

    // The record waited for its investigation: the rules that fix it are asked now.
    let settled = hand_off_settled_investigation(pool, run_id)
        .await
        .is_some_and(|outcome| outcome.settled_waiting_decision);
    if subject_kind == "incident" {
        check_again_if_due(services, project_id, run_id).await;
    }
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

#[allow(clippy::too_many_arguments)]
async fn save_completed_investigation_recording(
    services: &InvestigationServices,
    project_id: Uuid,
    run_id: Uuid,
    recorder: Arc<Mutex<InvestigationRecorder>>,
    context_text: String,
    additional_instructions: Option<String>,
    extra_tools: Vec<InvestigationRecordedToolDefinition>,
    ai_context: Option<&AiContextActivity>,
    prompt_time: DateTime<Utc>,
    run_limits: &AIAgentRunLimits,
    max_output_tokens: u32,
    raw_model_name: &str,
) {
    let pool = &services.pool;
    let provider_name = services
        .llm
        .last_provider_name()
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty());
    let model_name = {
        let trimmed = raw_model_name.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    };
    let inputs = InvestigationRecordingInputs {
        context_text,
        additional_instructions,
        persona_override: None,
        question_override: None,
        ai_context: ai_context.map(AiContextActivity::to_json),
        prompt_time: prompt_time.to_rfc3339_opts(SecondsFormat::Millis, true),
        run_limits: InvestigationRecordingRunLimits::from(run_limits),
        max_output_tokens,
        excluded_tool_names: vec![
            "get_ai_investigation".to_string(),
            "start_investigation".to_string(),
        ],
        extra_tools,
        provider_name,
        model_name,
        // Its tools read for its readers: what they answered is theirs to read, so a replay shown
        // to them may use it (#9811).
        read_for_its_readers: Some(true),
    };
    let recording = recorder.lock().get_recording(inputs);
    if let Err(error) = save_investigation_recording(pool, project_id, run_id, &recording).await {
        tracing::error!(
            %run_id,
            "AI: failed to keep what run {run_id} saw for a replay: {error}"
        );
    }
}

#[allow(clippy::too_many_arguments)]
async fn finalize_and_post_investigation_report(
    services: &InvestigationServices,
    activity: &Arc<RunActivity>,
    project_id: Uuid,
    run_id: Uuid,
    subject_kind: &'static str,
    subject_id: Uuid,
    llm_provider_id: Option<Uuid>,
    fix_subject: Option<FixSubject>,
    again: Option<&WhyAgain>,
    covered: Option<&CoveredAlerts>,
    completed_at: DateTime<Utc>,
    report: &str,
    impact: Option<&ImpactNumbers>,
    citations: &[ReportCitation],
    result: &AgenticStepRunResult,
) -> (Option<String>, Vec<String>) {
    let pool = &services.pool;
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

    let subject = match subject_kind {
        "incident" => Some(InvestigationSubject::Incident(subject_id)),
        "alert" => Some(InvestigationSubject::Alert(subject_id)),
        _ => None,
    };
    // Only the card of an incident or alert shows a short summary, and only its fix asks how
    // sure the report is of the cause. Nobody reads either of an insight's triage or a security
    // case's first look, so the model is not asked again after those.
    let reader = services
        .project_llm
        .clone()
        .filter(|_| subject.is_some())
        .map(|llm| ReportReader {
            llm,
            project_id,
            run_id,
            incident_id: (subject_kind == "incident").then_some(subject_id),
            alert_id: (subject_kind == "alert").then_some(subject_id),
            llm_provider_id,
        });
    let (tldr, confidence) = match &reader {
        Some(reader) => {
            let (tldr, confidence) =
                tokio::join!(reader.tldr(report), reader.confidence(report, citations));
            (tldr, Some(confidence))
        }
        None => (None, None),
    };
    // An investigation that could not tell the cause for lack of logs says so, before its report
    // is posted, so that the card reads it beside the report.
    if matches!(
        confidence,
        Some(Confidence::NoEvidence | Confidence::Inconclusive)
    ) {
        if let Some(about) = RunSubject::of(run_id, project_id, subject_kind, subject_id) {
            let clickhouse = services.clickhouse.as_ref();
            if let Some(stall) = log_stall::check(pool, clickhouse, about, citations).await {
                activity
                    .emit(ActivityEvent {
                        event_type: "InvestigationStalled",
                        result_summary: Some(stall),
                        ..ActivityEvent::default()
                    })
                    .await;
            }
        }
    }
    // What the card shows above the report, stored before the report is posted. Where the model
    // gave none, the report's own summary.
    let summary = tldr
        .or_else(|| report_summary(report))
        .filter(|_| subject.is_some());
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
    if let Some(impact) = impact {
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

    // The report as it is posted, kept and shown: the heading, why it was written when it is not
    // the first, the analysis, the note of a limit that stopped the run, the evidence it checked
    // (Node's `buildBrandedMarkdown`).
    let mut posted = build_branded_report(
        report,
        result.stop_note.as_deref(),
        citations,
        result.tool_call_count,
        Some(result.model_name.as_str()),
    );
    if let Some(again) = again {
        posted = with_lead(&posted, &again.report_lead());
    }
    if subject_kind == "insight" {
        if let Err(error) = keep_triage(pool, subject_id, report, &posted).await {
            tracing::error!(%run_id, "AI insights: could not keep a triage on its insight: {error}");
        }
    }
    if let Some(subject) = subject {
        // One whose check failed is told in the channels too: nobody knows that it found nothing.
        post_root_cause(
            pool,
            &subject.record(project_id),
            run_id,
            &posted,
            completed_at,
            RootCauseNews {
                is_told_in_channels: confidence.is_none_or(Confidence::is_told_in_channels),
                is_second_look: again.is_some(),
            },
        )
        .await;
        if let InvestigationSubject::Incident(incident_id) = subject {
            post_internal_note(pool, project_id, incident_id, &posted).await;
        }
    }
    if let Some(covered) = covered {
        covered.post_report(&posted, completed_at).await;
    }
    // Only once the report is posted is its fix pull request offered: when the classification
    // positively says a change in the code addresses the cause, with the posted report kept as
    // the analysis the fix is made from - and queued on its own where the project lets it.
    if let Some(fix_subject) = fix_subject {
        let analysis = posted.trim();
        if confidence == Some(Confidence::Cause { code_fix: true }) {
            if finalize_code_fix_recommendation(pool, run_id, Some(analysis)).await {
                match &services.model_service {
                    Some(model_service) => {
                        auto_enqueue_from_recommended_investigation(
                            model_service,
                            pool,
                            project_id,
                            run_id,
                            analysis,
                            fix_subject,
                        )
                        .await;
                    }
                    None => {
                        tracing::debug!(%run_id, "AI: no model service to queue an investigation's fix pull request on its own with; a person opens it from the card.")
                    }
                }
            }
        } else {
            finalize_code_fix_recommendation(pool, run_id, None).await;
        }
        // Inconclusive, the telemetry was not enough to diagnose: the instrumentation fix that
        // adds what it lacked, where the project lets OneUptime AI open it on its own. Only a
        // positive verdict queues it - no tool read anything, or the classification said so; a
        // failed classification opens nothing.
        if matches!(
            confidence,
            Some(Confidence::NoEvidence | Confidence::Inconclusive)
        ) {
            match &services.model_service {
                Some(model_service) => {
                    enqueue_for_inconclusive_investigation(
                        model_service,
                        pool,
                        project_id,
                        fix_subject,
                    )
                    .await;
                }
                None => {
                    tracing::debug!(%run_id, "AI: no model service to queue an inconclusive investigation's instrumentation fix with.")
                }
            }
        }
    }
    let ruled_out_causes = extract_ruled_out_causes(report, 5);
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
    (summary, ruled_out_causes)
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

/// Message used when a `Remediation*` run is claimed by a worker that has no remediation
/// services configured (or an unrecognized remediation run type).
pub(crate) const FIXES_NOT_WORKED_OUT: &str =
    "OneUptime AI remediation services are not configured on this worker, so nothing was changed.";

/// Ends a claimed run that cannot be run, for good, with why.
pub(crate) async fn refuse_run(pool: &PgPool, project_id: Uuid, run_id: Uuid, why: &str) -> String {
    match Attempt::load(pool, run_id).await {
        Ok(attempt) => {
            let activity = RunActivity::new(pool.clone(), project_id, run_id, attempt.first_event);
            attempt.fail(pool, &activity, why, true).await;
            why.to_string()
        }
        Err(error) => {
            tracing::error!(%run_id, "AI: could not read run attempt while refusing run: {error}");
            format!("could not read which attempt of run {run_id} this is: {error}")
        }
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
    /// The model service OneUptime AI's own writes go through: the fix pull request an
    /// investigation queues on its own.
    pub model_service: Option<Arc<PgService>>,
    /// What a run that works out a fix settles it through: the fix's row, the feed and the
    /// channels of its incident or alert, the runbook it starts. Without them such a run ends
    /// at once, saying that fixes are not worked out here.
    pub remediation: Option<RemediationServices>,
    /// Percent of completed incident and alert investigations that keep an `AIRunRecording`
    /// (`AI_INVESTIGATION_RECORDING_SAMPLE_PERCENT`, `0..=100`, default `0`).
    pub recording_sample_percent: u8,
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
            r#"SELECT "projectId", "llmProviderId", "runType", "triggeredByIncidentId",
                          "triggeredByAlertId", "triggeredBySecurityCaseId", "triggeredByAiInsightId"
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
        let insight: Option<Uuid> = row.try_get("triggeredByAiInsightId").ok().flatten();
        let run_type: Option<String> = row.try_get("runType").ok().flatten();
        // A run that picks a fix's runbook is the fix's (`RemediationPlanRunner.executePlan`),
        // routed on its type before the incident or alert it also names.
        if run_type.as_deref() == Some("RemediationPlan") {
            if let Some(remediation) = &services.remediation {
                return plan_runner::execute_plan(services, remediation, rid, pid, pref).await;
            }
        }
        // As is one that works out a fix's changes through MCP servers
        // (`RemediationExecutionRunner.executeRemediation`).
        if run_type.as_deref() == Some("RemediationExecution") {
            if let Some(remediation) = &services.remediation {
                return mcp_fix_runner::execute_remediation(services, remediation, rid, pid, pref)
                    .await;
            }
        }
        // A remediation run that was not handled above (e.g. remediation services unavailable on
        // this worker or an unknown `Remediation*` run type) is not an investigation: refuse it
        // cleanly without posting an investigation report.
        let is_fix = run_type.is_some_and(|run_type| run_type.starts_with("Remediation"));
        let (kind, sid) = if is_fix {
            return Err(refuse_run(pool, pid, rid, FIXES_NOT_WORKED_OUT).await);
        } else if let Some(id) = inc {
            ("incident", id)
        } else if let Some(id) = al {
            ("alert", id)
        } else if let Some(id) = sc {
            ("security_case", id)
        } else if let Some(id) = insight {
            ("insight", id)
        } else {
            let gone = "The run names nothing to investigate: what it was about may be deleted.";
            return Err(refuse_run(pool, pid, rid, gone).await);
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

    // The LLM provider the run uses: the one the rule that started it picks, else what it falls
    // back to; every call of the run uses it (`LlmProviderChoice.decideForRun`). A run no rule
    // picked one for reads and says nothing more.
    let llm_provider = services
        .project_llm
        .decide_llm_provider(project_id, preferred_provider)
        .await;
    let llm_backend = investigation_llm_backend(
        Arc::clone(&services.project_llm),
        project_id,
        subject_kind,
        subject_id,
        resolved_run_id,
        None,
        llm_provider.llm_provider_id,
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
            model_service: services.model_service.clone(),
            recording_sample_percent: services.recording_sample_percent,
        },
        InvestigationToRun {
            run_id: resolved_run_id,
            project_id,
            subject_kind,
            subject_id,
            llm_provider_id: llm_provider.llm_provider_id,
            llm_provider_event: llm_provider.event_summary(),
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
        r#"SELECT c."title",
                  c."description",
                  st."name" AS "status",
                  pr."name" AS "severity"
             FROM "SecurityCase" c
             LEFT JOIN "SecurityCaseStatus" st
               ON st."_id" = c."securityCaseStatusId" AND st."deletedAt" IS NULL
             LEFT JOIN "SecurityCasePriority" pr
               ON pr."_id" = c."securityCasePriorityId" AND pr."deletedAt" IS NULL
            WHERE c."_id" = $1 AND c."projectId" = $2 AND c."deletedAt" IS NULL"#,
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

/// Files the report as an internal note too, where responders work together: without the
/// notice a person's note gives, since the report's feed item is the one that tells them
/// (`isOwnerNotified`).
async fn post_internal_note(pool: &PgPool, project_id: Uuid, incident_id: Uuid, markdown: &str) {
    let note_id = Uuid::new_v4();
    let posted = sqlx::query(
        r#"INSERT INTO "IncidentInternalNote" ("_id", "version", "projectId", "incidentId", "note", "isOwnerNotified")
           VALUES ($1, 1, $2, $3, $4, TRUE)"#,
    )
    .bind(note_id)
    .bind(project_id)
    .bind(incident_id)
    .bind(markdown)
    .execute(pool)
    .await;
    match posted {
        Ok(_) => announce_insert("IncidentInternalNote", &[note_id]).await,
        Err(error) => {
            tracing::error!(%incident_id, "AI: failed to file the investigation's report as an internal note: {error}");
        }
    }
}

/// The incident or alert an investigation's report is posted to.
#[derive(Debug, Clone, Copy)]
enum InvestigationSubject {
    Incident(Uuid),
    Alert(Uuid),
}

impl InvestigationSubject {
    /// The record, as its feed and its channels know it.
    fn record(self, project_id: Uuid) -> WorkspaceRecord {
        let (event_type, id) = match self {
            Self::Incident(id) => (WorkspaceEventType::Incident, id),
            Self::Alert(id) => (WorkspaceEventType::Alert, id),
        };
        WorkspaceRecord::new(project_id.to_string(), event_type, id.to_string())
    }
}

/// How many times a run's recommendation is written before it is left as it is
/// (`CODE_FIX_RECOMMENDATION_PERSIST_ATTEMPTS`).
const CODE_FIX_RECOMMENDATION_PERSIST_ATTEMPTS: u32 = 3;

/// Settles the pending recommendation of a completed run once (`finalizeCodeFixRecommendation`):
/// `Recommended`, with the posted report as the analysis a fix of it is made from, when
/// `analysis` is given, else `NotRecommended`. Never one another actor already settled; never
/// failing the run. Whether this call settled it.
async fn finalize_code_fix_recommendation(
    pool: &PgPool,
    run_id: Uuid,
    analysis: Option<&str>,
) -> bool {
    let task_context = analysis.map(|analysis| {
        json!({
            "sourceInvestigationRunId": run_id.to_string(),
            "sourceInvestigationAnalysisMarkdown": analysis,
        })
    });
    let recommendation = if task_context.is_some() {
        "Recommended"
    } else {
        "NotRecommended"
    };
    for attempt in 1..=CODE_FIX_RECOMMENDATION_PERSIST_ATTEMPTS {
        let settled = sqlx::query(
            r#"UPDATE "AIRun"
               SET "codeFixRecommendation" = $2,
                   "taskContext" = COALESCE($3::jsonb, "taskContext"),
                   "updatedAt" = now(),
                   "version" = "version" + 1
               WHERE "_id" = $1 AND "status" = 'Completed'
                 AND "codeFixRecommendation" = 'Pending' AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(recommendation)
        .bind(task_context.as_ref())
        .execute(pool)
        .await;
        match settled {
            Ok(done) if done.rows_affected() == 0 => {
                tracing::warn!(%run_id, "AI: the code-fix recommendation of the run was no longer pending; leaving the existing decision unchanged.");
                return false;
            }
            Ok(_) => return true,
            Err(error) if attempt == CODE_FIX_RECOMMENDATION_PERSIST_ATTEMPTS => {
                tracing::error!(%run_id, "AI: failed to persist the code-fix recommendation after {attempt} attempts: {error}");
            }
            Err(error) => {
                tracing::warn!(%run_id, "AI: failed to persist the code-fix recommendation (attempt {attempt}/{CODE_FIX_RECOMMENDATION_PERSIST_ATTEMPTS}); retrying: {error}");
            }
        }
    }
    false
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
/// `'Scheduled'` with `aiHoldOutcome = 'Page now pressed'`, setting `pagingStartsAt = now` and
/// recording `pagingStartedEarlyReason` (`#14463` Finding 6).
pub async fn release_first_responder_holds_in_pg(
    pool: &PgPool,
    project_id: Uuid,
    is_alert: bool,
    record_id: Uuid,
    reason: &str,
    now: DateTime<Utc>,
) -> Result<u64, String> {
    release_first_responder_holds_in_pg_with_feed(
        pool, project_id, is_alert, record_id, reason, now, None,
    )
    .await
}

/// Same as [`release_first_responder_holds_in_pg`], additionally telling each released run to
/// `run_feed`: the record's feed says that its policy pages now, and why, and its first level is
/// paged at once (`OnCallRunFeedNews::StartedFromWaiting`, `#15932`).
pub async fn release_first_responder_holds_in_pg_with_feed(
    pool: &PgPool,
    project_id: Uuid,
    is_alert: bool,
    record_id: Uuid,
    reason: &str,
    now: DateTime<Utc>,
    run_feed: Option<&OnCallRunFeedRelay>,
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
               "statusMessage" = 'Execution started.',
               "version" = "version" + 1,
               "updatedAt" = $3
           WHERE "projectId" = $1
             AND "{record_col}" = $2
             AND "status" = 'Waiting'
             AND "aiHoldOutcome" = 'Holding'
             AND "deletedAt" IS NULL
           RETURNING "_id""#
    );
    let released_ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(record_id)
        .bind(now)
        .bind(AI_HOLD_PAGE_NOW_PRESSED)
        .bind(&clipped_reason)
        .fetch_all(pool)
        .await
        .map_err(|e| format!("failed to release AI first-responder holds: {e}"))?;

    if let Some(relay) = run_feed {
        for run_id in &released_ids {
            relay
                .tell_run(*run_id, OnCallRunFeedNews::StartedFromWaiting)
                .await;
        }
    }
    Ok(u64::try_from(released_ids.len()).unwrap_or(u64::MAX))
}

#[cfg(test)]
mod attempt_load_tests {
    use super::*;

    #[tokio::test]
    async fn attempt_load_propagates_db_errors_and_reads_seeded_attempt(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        // Missing AIRun must return Err(RowNotFound) rather than silently falling back to attempt 0.
        let missing = Attempt::load(&pool, Uuid::new_v4()).await;
        assert!(
            matches!(missing, Err(sqlx::Error::RowNotFound)),
            "expected RowNotFound, got {missing:?}"
        );

        let project_id = Uuid::new_v4();
        let run_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'AttemptProj', $2)"#,
        )
        .bind(project_id)
        .bind(format!("attempt-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", version, "projectId", "runType", status, "attemptCount", "handedBackCount")
               VALUES ($1, 1, $2, 'IncidentInvestigation', 'Running', 2, 1)"#,
        )
        .bind(run_id)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let loaded = Attempt::load(&pool, run_id).await?;
        assert_eq!(loaded.number, 2);
        assert_eq!(loaded.handed_back, 1);
        assert_eq!(loaded.first_event, 0);

        // Closed pool must propagate a pool error rather than returning a fake zeroed Attempt.
        pool.close().await;
        assert!(Attempt::load(&pool, run_id).await.is_err());
        Ok(())
    }
}

#[cfg(test)]
#[path = "investigation_tests.rs"]
mod investigation_tests;
