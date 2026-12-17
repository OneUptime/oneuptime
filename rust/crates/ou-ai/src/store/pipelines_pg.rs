//! PostgreSQL-backed [`AiPipelineStore`] (`PgAiPipelinesStore`) over Node's
//! exact PostgreSQL tables in `rust/crates/ou-db-pg/baseline/schema.sql`:
//! `"AIConversation"`, `"AIConversationMessage"`, `"AIRun"`, `"AIRunEvent"`,
//! `"AutoRemediationSuggestion"`, `"AutoRemediationDecision"`,
//! `"AIAgentTaskPullRequest"`, `"AIInsight"`, `"ExternalMcpServer"`,
//! `"SecurityCase"`, `"SecurityCaseAiAction"`, `"SecurityCaseEvidence"`,
//! `"LlmProvider"`, and `"AIAgent"`.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::{DbError, PgService, PostgresErrorTranslator};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::external_mcp_tools::read_external_mcp_server_tools;
use crate::llm::LlmType;
use crate::pipelines::{
    CodeFixTaskRecord, ConfidenceLevel, ConfidenceSignal, ExternalMcpServerEntry, GlobalLlmEntry,
    InvestigationRecord, InvestigationTldr, SecurityCaseAiRecord,
};
use crate::store::pipelines::{
    truncate_chars, AiAgentRecord, AiInsightAction, AiInsightHighlightRow, AiInsightRecord,
    AiPipelineStore, AiRunEventRecord, AiRunRecord, AiRunUpdate, AppendRunEventInput,
    ApprovalDecisionInput, ApprovalDecisionRecord, AutoRemediationDecisionRecord,
    AutoRemediationSuggestionRecord, AutoRemediationSuggestionUpdate, BeginInvestigationInput,
    CodeFixAgentSource, CodeFixClaimer, CodeFixExceptionDetails, CodeFixRepositoryRecord,
    CodeWorkerKind, CompleteInvestigationInput, ConversationMessageRecord, ConversationRecord,
    CreateConversationMessageInput, PullRequestRecord, RepositoryRunnerDecision,
    SecurityCaseAiActionRecord, SecurityCaseEvidenceRecord, UpsertConversationInput,
    UpsertExternalMcpServerInput,
};
use crate::store::pipelines_memory::apply_tool_action_decision;

/// PostgreSQL persistence store for all `ou_ai::pipelines` operations.
#[derive(Clone)]
pub struct PgAiPipelinesStore {
    pool: PgPool,
    service: Option<Arc<PgService>>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
}

impl std::fmt::Debug for PgAiPipelinesStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgAiPipelinesStore")
            .field("has_service", &self.service.is_some())
            .field("encryption_secret", &"[REDACTED]")
            .field(
                "has_previous_encryption_secret",
                &self.previous_encryption_secret.is_some(),
            )
            .finish()
    }
}

impl PgAiPipelinesStore {
    /// Creates a `PgAiPipelinesStore` directly over a PostgreSQL connection pool.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            service: None,
            encryption_secret: "secret".to_string(),
            previous_encryption_secret: None,
        }
    }

    /// Creates a `PgAiPipelinesStore` over `pool` alongside a shared `PgService`.
    pub fn with_service(pool: PgPool, service: Arc<PgService>) -> Self {
        Self {
            pool,
            service: Some(service),
            encryption_secret: "secret".to_string(),
            previous_encryption_secret: None,
        }
    }

    /// Configures `ENCRYPTION_SECRET` (and optional `ENCRYPTION_SECRET_PREVIOUS`)
    /// so encrypted `"AIAgent"."key"`, `"Runner"."key"`, and `"CodeRepository"`
    /// secret columns decrypt cleanly with key rotation.
    pub fn with_encryption_keys(
        mut self,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        self.encryption_secret = encryption_secret.into();
        self.previous_encryption_secret = previous_encryption_secret;
        self
    }

    fn decrypt_if_encrypted(&self, raw: String) -> String {
        let trimmed = raw.trim();
        if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) {
            decrypt_with_rotation(
                trimmed,
                &self.encryption_secret,
                self.previous_encryption_secret.as_deref(),
            )
            .unwrap_or(raw)
        } else {
            raw
        }
    }

    /// Returns a reference to the underlying PostgreSQL pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Returns the optional attached `PgService`, if constructed via [`Self::with_service`].
    pub fn service(&self) -> Option<&Arc<PgService>> {
        self.service.as_ref()
    }

    fn map_code_repository_row(
        &self,
        row: &sqlx::postgres::PgRow,
    ) -> Result<CodeFixRepositoryRecord, DbError> {
        let id: Uuid = row.try_get("_id").map_err(failed("CodeRepository"))?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed("CodeRepository"))?;
        let secret_token: Option<String> = row
            .try_get("secretToken")
            .map_err(failed("CodeRepository"))?;
        let conn_credentials: Option<String> = row
            .try_get("connCredentials")
            .map_err(failed("CodeRepositoryConnection"))?;
        Ok(CodeFixRepositoryRecord {
            id: id.to_string(),
            project_id: project_id.to_string(),
            name: row.try_get("name").map_err(failed("CodeRepository"))?,
            repository_hosted_at: row
                .try_get("repositoryHostedAt")
                .map_err(failed("CodeRepository"))?,
            organization_name: row
                .try_get("organizationName")
                .map_err(failed("CodeRepository"))?,
            repository_name: row
                .try_get("repositoryName")
                .map_err(failed("CodeRepository"))?,
            repository_url: row
                .try_get("repositoryUrl")
                .map_err(failed("CodeRepository"))?,
            main_branch_name: row
                .try_get::<Option<String>, _>("mainBranchName")
                .map_err(failed("CodeRepository"))?
                .unwrap_or_else(|| "main".to_string()),
            setup_command: row
                .try_get("setupCommand")
                .map_err(failed("CodeRepository"))?,
            build_command: row
                .try_get("buildCommand")
                .map_err(failed("CodeRepository"))?,
            test_command: row
                .try_get("testCommand")
                .map_err(failed("CodeRepository"))?,
            max_open_fix_pull_requests: row
                .try_get("maxOpenFixPullRequests")
                .map_err(failed("CodeRepository"))?,
            github_app_installation_id: row
                .try_get("gitHubAppInstallationId")
                .map_err(failed("CodeRepository"))?,
            gitlab_project_id: row
                .try_get("gitLabProjectId")
                .map_err(failed("CodeRepository"))?,
            secret_token: secret_token.map(|v| self.decrypt_if_encrypted(v)),
            connection_provider: row
                .try_get("connProvider")
                .map_err(failed("CodeRepositoryConnection"))?,
            connection_host_url: row
                .try_get("connHostUrl")
                .map_err(failed("CodeRepositoryConnection"))?,
            connection_credentials: conn_credentials.map(|v| self.decrypt_if_encrypted(v)),
        })
    }
}

/// Detects Kubernetes-agent Runner rows (matching Node's
/// `RunnerService.isKubernetesAgentRunnerRow`), which are minted with the
/// project's telemetry ingestion key and MUST NEVER authenticate as code-fix
/// workers.
fn is_kubernetes_agent_runner_row(name: &str, host_info: Option<&Value>) -> bool {
    if name.starts_with("oneuptime-k8s-ai-agent:")
        || name.starts_with("kubernetes-agent:")
        || name.contains("[kubernetes-agent]")
    {
        return true;
    }
    if let Some(obj) = host_info.and_then(Value::as_object) {
        if obj.get("agentPosture").is_some_and(|v| !v.is_null())
            || obj.get("kubernetesClusterId").is_some_and(|v| !v.is_null())
            || obj
                .get("kind")
                .and_then(Value::as_str)
                .is_some_and(|k| k.eq_ignore_ascii_case("kubernetes-agent"))
        {
            return true;
        }
    }
    false
}

fn failed(table: &'static str) -> impl Fn(sqlx::Error) -> DbError {
    move |err| PostgresErrorTranslator::translate_sqlx(&err, Some(table))
}

fn parse_uuid(field: &str, raw: &str) -> Result<Uuid, DbError> {
    Uuid::parse_str(raw.trim())
        .map_err(|_| DbError::BadData(format!("Invalid UUID for {field}: '{raw}'")))
}

fn parse_opt_uuid(field: &str, raw: Option<&str>) -> Result<Option<Uuid>, DbError> {
    match raw {
        Some(s) if !s.trim().is_empty() => parse_uuid(field, s).map(Some),
        _ => Ok(None),
    }
}

fn parse_or_new_uuid(field: &str, raw: Option<&str>) -> Result<Uuid, DbError> {
    match raw {
        Some(s) if !s.trim().is_empty() => parse_uuid(field, s),
        _ => Ok(Uuid::new_v4()),
    }
}

fn parse_lookup_uuid(raw: &str) -> Option<Uuid> {
    Uuid::parse_str(raw.trim()).ok()
}

fn opt_uuid_str(id: Option<Uuid>) -> Option<String> {
    id.map(|u| u.to_string())
}

fn parse_llm_type(raw: &str) -> LlmType {
    match raw {
        "OpenAI" => LlmType::OpenAI,
        "AzureOpenAI" => LlmType::AzureOpenAI,
        "Anthropic" => LlmType::Anthropic,
        "Groq" => LlmType::Groq,
        "Mistral" => LlmType::Mistral,
        "Ollama" => LlmType::Ollama,
        _ => LlmType::OpenAICompatible,
    }
}

fn map_message_row(row: &sqlx::postgres::PgRow) -> Result<ConversationMessageRecord, sqlx::Error> {
    Ok(ConversationMessageRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        conversation_id: row.try_get::<Uuid, _>("conversationId")?.to_string(),
        user_id: opt_uuid_str(row.try_get("userId")?),
        role: row.try_get("role")?,
        content_in_markdown: row.try_get("contentInMarkdown")?,
        status: row.try_get("status")?,
        ai_run_id: opt_uuid_str(row.try_get("aiRunId")?),
        citations: row.try_get("citations")?,
        error_message: row.try_get("errorMessage")?,
        widgets: row.try_get("widgets")?,
        tool_actions: row.try_get("toolActions")?,
        user_feedback: row.try_get("userFeedback")?,
        created_at: row.try_get("createdAt")?,
    })
}

const AIRUN_COLUMNS: &str = r#""_id", "projectId", "runType", "status", "userId", "conversationId", "startedAt", "completedAt", "lastHeartbeatAt", "llmCallCount", "toolCallCount", "totalTokens", "totalCostInUSDCents", "errorMessage", "pausedState", "triggeredByIncidentId", "triggeredByAlertId", "triggeredByTelemetryExceptionId", "triggeredByAiInsightId", "triggeredByAutoRemediationSuggestionId", "triggeredBySecurityCaseId", "aiAgentId", "codeFixTaskType", "taskContext", "humanVerdict", "humanVerdictAt", "humanVerdictByUserId", "autoGrade", "autoGradeAt", "analysisTldr", "codeRepositoryId", "title", "needsUserInput", "taskOutcome", "attemptCount", "llmProviderId", "modelName", "llmProviderType", "createdAt", "updatedAt""#;

fn map_run_row(row: &sqlx::postgres::PgRow) -> Result<AiRunRecord, sqlx::Error> {
    Ok(AiRunRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        run_type: row.try_get("runType")?,
        status: row.try_get("status")?,
        user_id: opt_uuid_str(row.try_get("userId")?),
        conversation_id: opt_uuid_str(row.try_get("conversationId")?),
        started_at: row.try_get("startedAt")?,
        completed_at: row.try_get("completedAt")?,
        last_heartbeat_at: row.try_get("lastHeartbeatAt")?,
        llm_call_count: row.try_get::<Option<i32>, _>("llmCallCount")?.unwrap_or(0),
        tool_call_count: row.try_get::<Option<i32>, _>("toolCallCount")?.unwrap_or(0),
        total_tokens: row.try_get::<Option<i32>, _>("totalTokens")?.unwrap_or(0),
        total_cost_in_usd_cents: row
            .try_get::<Option<i32>, _>("totalCostInUSDCents")?
            .unwrap_or(0),
        error_message: row.try_get("errorMessage")?,
        paused_state: row.try_get("pausedState")?,
        triggered_by_incident_id: opt_uuid_str(row.try_get("triggeredByIncidentId")?),
        triggered_by_alert_id: opt_uuid_str(row.try_get("triggeredByAlertId")?),
        triggered_by_telemetry_exception_id: opt_uuid_str(
            row.try_get("triggeredByTelemetryExceptionId")?,
        ),
        triggered_by_ai_insight_id: opt_uuid_str(row.try_get("triggeredByAiInsightId")?),
        triggered_by_auto_remediation_suggestion_id: opt_uuid_str(
            row.try_get("triggeredByAutoRemediationSuggestionId")?,
        ),
        triggered_by_security_case_id: opt_uuid_str(row.try_get("triggeredBySecurityCaseId")?),
        ai_agent_id: opt_uuid_str(row.try_get("aiAgentId")?),
        code_fix_task_type: row.try_get("codeFixTaskType")?,
        task_context: row.try_get("taskContext")?,
        human_verdict: row.try_get("humanVerdict")?,
        human_verdict_at: row.try_get("humanVerdictAt")?,
        human_verdict_by_user_id: opt_uuid_str(row.try_get("humanVerdictByUserId")?),
        auto_grade: row.try_get("autoGrade")?,
        auto_grade_at: row.try_get("autoGradeAt")?,
        analysis_tldr: row.try_get("analysisTldr")?,
        code_repository_id: opt_uuid_str(row.try_get("codeRepositoryId")?),
        title: row.try_get("title")?,
        needs_user_input: row.try_get("needsUserInput")?,
        task_outcome: row.try_get("taskOutcome")?,
        attempt_count: row.try_get("attemptCount")?,
        llm_provider_id: opt_uuid_str(row.try_get("llmProviderId")?),
        model_name: row.try_get("modelName")?,
        llm_provider_type: row.try_get("llmProviderType")?,
        created_at: row.try_get("createdAt")?,
        updated_at: row.try_get("updatedAt")?,
    })
}

fn map_run_event_row(row: &sqlx::postgres::PgRow) -> Result<AiRunEventRecord, sqlx::Error> {
    Ok(AiRunEventRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        ai_run_id: row.try_get::<Uuid, _>("aiRunId")?.to_string(),
        user_id: opt_uuid_str(row.try_get("userId")?),
        sequence: row.try_get("sequence")?,
        event_type: row.try_get("eventType")?,
        tool_name: row.try_get("toolName")?,
        tool_arguments: row.try_get("toolArguments")?,
        result_summary: row.try_get("resultSummary")?,
        citation_id: row.try_get("citationId")?,
        content_payload: row.try_get("contentPayload")?,
        created_at: row.try_get("createdAt")?,
    })
}

fn investigation_from_run(run: &AiRunRecord, evidence: Vec<Value>) -> InvestigationRecord {
    let (subject_kind, subject_id) = if let Some(iid) = &run.triggered_by_incident_id {
        ("incident".to_string(), iid.clone())
    } else if let Some(aid) = &run.triggered_by_alert_id {
        ("alert".to_string(), aid.clone())
    } else {
        ("unknown".to_string(), String::new())
    };
    let outcome = run.task_outcome.as_ref().and_then(Value::as_object);
    let analysis = outcome
        .and_then(|o| o.get("analysis"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_default();
    let confidence = outcome
        .and_then(|o| o.get("confidence"))
        .and_then(|v| serde_json::from_value::<ConfidenceSignal>(v.clone()).ok())
        .unwrap_or_else(|| ConfidenceSignal {
            level: ConfidenceLevel::Low,
            rationale: "Confidence unavailable.".to_string(),
            evidence_count: evidence.len(),
        });
    let tldr = outcome
        .and_then(|o| o.get("tldr"))
        .and_then(|v| serde_json::from_value::<Option<InvestigationTldr>>(v.clone()).ok())
        .flatten()
        .or_else(|| {
            run.analysis_tldr
                .as_deref()
                .and_then(InvestigationTldr::summarize)
        });
    InvestigationRecord {
        id: run.id.clone(),
        project_id: run.project_id.clone(),
        subject_kind,
        subject_id,
        status: run.status.clone(),
        analysis,
        confidence,
        tldr,
        evidence,
        verdict: run.human_verdict.clone(),
        created_at: run.created_at,
    }
}

fn code_fix_task_from_row(row: &sqlx::postgres::PgRow) -> Result<CodeFixTaskRecord, sqlx::Error> {
    let id = row.try_get::<Uuid, _>("_id")?.to_string();
    let project_id = row.try_get::<Uuid, _>("projectId")?.to_string();
    let task_type = row
        .try_get::<Option<String>, _>("codeFixTaskType")?
        .unwrap_or_else(|| "FixException".to_string());
    let status: String = row.try_get("status")?;
    let exc_id = opt_uuid_str(row.try_get("triggeredByTelemetryExceptionId")?);
    let inc_id = opt_uuid_str(row.try_get("triggeredByIncidentId")?);
    let task_context: Option<Value> = row.try_get("taskContext")?;
    let ctx_source = task_context
        .as_ref()
        .and_then(|v| v.get("sourceId"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let source_id = exc_id.or(inc_id).or(ctx_source);
    let task_outcome: Option<Value> = row.try_get("taskOutcome")?;
    let pull_request_url = task_outcome
        .as_ref()
        .and_then(|v| v.get("pullRequestUrl"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    Ok(CodeFixTaskRecord {
        id,
        project_id,
        task_type,
        status,
        source_id,
        pull_request_url,
    })
}

const SUGGESTION_COLUMNS: &str = r#""_id", "projectId", "incidentId", "alertId", "ruleNameSnapshot", "runbookId", "runbookNameSnapshot", "status", "executionMode", "suggestionType", "rationaleMarkdown", "aiRunId", "commandPlan", "mcpToolCallPlan", "approvedByUserId", "approvedAt", "dismissedByUserId", "dismissedAt", "savedAsRunbookId", "createdAt", "updatedAt""#;

fn map_suggestion_row(
    row: &sqlx::postgres::PgRow,
) -> Result<AutoRemediationSuggestionRecord, sqlx::Error> {
    Ok(AutoRemediationSuggestionRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        incident_id: opt_uuid_str(row.try_get("incidentId")?),
        alert_id: opt_uuid_str(row.try_get("alertId")?),
        rule_name_snapshot: row.try_get("ruleNameSnapshot")?,
        runbook_id: opt_uuid_str(row.try_get("runbookId")?),
        runbook_name_snapshot: row.try_get("runbookNameSnapshot")?,
        status: row.try_get("status")?,
        execution_mode: row.try_get("executionMode")?,
        suggestion_type: row.try_get("suggestionType")?,
        rationale_markdown: row.try_get("rationaleMarkdown")?,
        ai_run_id: opt_uuid_str(row.try_get("aiRunId")?),
        command_plan: row.try_get("commandPlan")?,
        mcp_tool_call_plan: row.try_get("mcpToolCallPlan")?,
        approved_by_user_id: opt_uuid_str(row.try_get("approvedByUserId")?),
        approved_at: row.try_get("approvedAt")?,
        dismissed_by_user_id: opt_uuid_str(row.try_get("dismissedByUserId")?),
        dismissed_at: row.try_get("dismissedAt")?,
        saved_as_runbook_id: opt_uuid_str(row.try_get("savedAsRunbookId")?),
        created_at: row.try_get("createdAt")?,
        updated_at: row.try_get("updatedAt")?,
    })
}

fn map_decision_row(
    row: &sqlx::postgres::PgRow,
) -> Result<AutoRemediationDecisionRecord, sqlx::Error> {
    Ok(AutoRemediationDecisionRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        incident_id: opt_uuid_str(row.try_get("incidentId")?),
        alert_id: opt_uuid_str(row.try_get("alertId")?),
        stage: row.try_get("stage")?,
        entries: row.try_get("entries")?,
        created_at: row.try_get("createdAt")?,
        updated_at: row.try_get("updatedAt")?,
    })
}

const PR_COLUMNS: &str = r#""_id", "projectId", "aiAgentId", "codeRepositoryId", "aiRunId", "title", "description", "pullRequestUrl", "pullRequestNumber", "pullRequestId", "pullRequestState", "headRefName", "baseRefName", "repoOrganizationName", "repoName", "runnerVerificationStatus", "runnerVerificationSummary", "createdAt""#;

/// The join every claim statement reads a run's repository through, as it is now - not as
/// it was when the run was queued (Node's `CodeFixClaimQuery`).
const CLAIM_REPOSITORY_JOIN: &str = r#"LEFT JOIN "CodeRepository" AS "repository" ON "repository"."_id" = "run"."codeRepositoryId" AND "repository"."deletedAt" IS NULL"#;

/// A repository that follows its project's default Runner: it picks no Runner, and not the
/// Global Runner.
const REPOSITORY_FOLLOWS_PROJECT_DEFAULT: &str = r#""repository"."_id" IS NOT NULL AND "repository"."runnerId" IS NULL AND "repository"."isGlobalRunnerPicked" IS NOT TRUE"#;

/// What the in-cluster Runner the Kubernetes agent chart installs is named
/// (`KUBERNETES_AGENT_RUNNER_NAME_PATTERN`): never a project's default Runner.
const KUBERNETES_AGENT_RUNNER_NAME_PATTERN: &str = "kubernetes-agent/%";

/// The Runner row `"defaultRunner"` is its project's default Runner
/// (`PROJECT_DEFAULT_RUNNER_IS`), with `name_pattern` the parameter holding
/// [`KUBERNETES_AGENT_RUNNER_NAME_PATTERN`].
fn project_default_runner_is(name_pattern: &str) -> String {
    format!(
        r#""defaultRunner"."isProjectDefault" = true AND "defaultRunner"."deletedAt" IS NULL AND "defaultRunner"."isGlobalRunner" IS NOT TRUE AND "defaultRunner"."canRunRunbooks" IS NOT FALSE AND COALESCE(lower(btrim("defaultRunner"."name")), '') NOT LIKE {name_pattern}"#
    )
}

/// A value a claim statement is asked with.
#[derive(Debug, Clone)]
enum ClaimParameter {
    Text(String),
    Texts(Vec<String>),
    Uuid(Uuid),
}

/// Which queued code fixes a worker may take, as one SQL condition over `"run"` (the
/// `"AIRun"`) and `"repository"` (its `"CodeRepository"`, joined by
/// [`CLAIM_REPOSITORY_JOIN`]): Node's `CodeFixClaimQuery.getCondition`.
#[derive(Debug, Clone)]
struct ClaimCondition {
    condition: String,
    parameters: Vec<ClaimParameter>,
}

impl ClaimCondition {
    /// The condition for `claimer`, or `None` when it may take nothing (a project's Runner
    /// or agent with no project).
    fn of(claimer: &CodeFixClaimer) -> Option<Self> {
        // Never a recipe the server runs itself (a production review): no worker takes one.
        let task_types: Vec<String> = claimer
            .claimable_task_types
            .iter()
            .filter(|task_type| {
                !ou_code_host::task_type::CodeFixTaskType::is_run_by_server(Some(task_type))
            })
            .cloned()
            .collect();
        let mut claim = Self {
            condition: String::new(),
            parameters: vec![ClaimParameter::Texts(task_types)],
        };
        let mut conditions: Vec<String> = vec![
            r#""run"."runType" = 'CodeFix'"#.to_string(),
            r#""run"."status" = 'Queued'"#.to_string(),
            r#""run"."deletedAt" IS NULL"#.to_string(),
            // A run with no recipe is FixException (rows made before recipes existed).
            r#"("run"."codeFixTaskType" IS NULL OR "run"."codeFixTaskType" = ANY($1::text[]))"#
                .to_string(),
            // Never a turn queued again by itself before its short wait is over: it would
            // only fail the same way again.
            r#"("run"."nextAttemptAt" IS NULL OR "run"."nextAttemptAt" <= now())"#.to_string(),
        ];
        let project = claimer.project_id.as_deref().and_then(parse_lookup_uuid);
        match claimer.kind {
            CodeWorkerKind::ProjectRunner => {
                let project = project?;
                let worker = claimer.worker_id.as_deref().and_then(parse_lookup_uuid)?;
                let project = claim.add(ClaimParameter::Uuid(project));
                conditions.push(format!(r#""run"."projectId" = {project}::uuid"#));
                let worker = claim.add(ClaimParameter::Uuid(worker));
                let name_pattern = claim.add(ClaimParameter::Text(
                    KUBERNETES_AGENT_RUNNER_NAME_PATTERN.to_string(),
                ));
                // The repositories that pick it, those that follow the project's default
                // Runner while it is that Runner, and runs whose repository is not known yet.
                conditions.push(format!(
                    r#"("repository"."runnerId" = {worker}::uuid OR "repository"."_id" IS NULL OR ({REPOSITORY_FOLLOWS_PROJECT_DEFAULT} AND EXISTS (SELECT 1 FROM "Runner" AS "defaultRunner" WHERE "defaultRunner"."_id" = {worker}::uuid AND "defaultRunner"."projectId" = "run"."projectId" AND {})))"#,
                    project_default_runner_is(&name_pattern)
                ));
            }
            CodeWorkerKind::ProjectAgent => {
                let project = claim.add(ClaimParameter::Uuid(project?));
                conditions.push(format!(r#""run"."projectId" = {project}::uuid"#));
                conditions.push(r#""repository"."runnerId" IS NULL"#.to_string());
            }
            CodeWorkerKind::GlobalRunner => {
                conditions.push(r#""repository"."runnerId" IS NULL"#.to_string());
                conditions.push(
                    r#"EXISTS (SELECT 1 FROM "Project" AS "project" WHERE "project"."_id" = "run"."projectId" AND "project"."useGlobalRunners" = true AND "project"."deletedAt" IS NULL)"#
                        .to_string(),
                );
                // Never a repository that follows its project's default Runner while the
                // project has one: that Runner takes it.
                let name_pattern = claim.add(ClaimParameter::Text(
                    KUBERNETES_AGENT_RUNNER_NAME_PATTERN.to_string(),
                ));
                conditions.push(format!(
                    r#"NOT ({REPOSITORY_FOLLOWS_PROJECT_DEFAULT} AND EXISTS (SELECT 1 FROM "Runner" AS "defaultRunner" WHERE "defaultRunner"."projectId" = "run"."projectId" AND {}))"#,
                    project_default_runner_is(&name_pattern)
                ));
                // Where global Runners stay out of connections' own tokens: only a GitHub
                // repository (no host is GitHub), one not known yet - and, for a Runner that
                // pushes with a token made for its run, a GitLab repository GitLab has not
                // refused to make one for.
                if claimer.keeps_connection_repositories_off {
                    let github = claim.add(ClaimParameter::Text("GitHub".to_string()));
                    let reachable = format!(
                        r#""repository"."_id" IS NULL OR "repository"."repositoryHostedAt" IS NULL OR "repository"."repositoryHostedAt" = {github}"#
                    );
                    conditions.push(if claimer.pushes_with_run_tokens {
                        let gitlab = claim.add(ClaimParameter::Text("GitLab".to_string()));
                        format!(
                            r#"({reachable} OR ("repository"."repositoryHostedAt" = {gitlab} AND "repository"."mintedTokenRefusedAt" IS NULL))"#
                        )
                    } else {
                        format!("({reachable})")
                    });
                }
            }
            CodeWorkerKind::Unauthenticated => {
                if let Some(project) = project {
                    let project = claim.add(ClaimParameter::Uuid(project));
                    conditions.push(format!(r#""run"."projectId" = {project}::uuid"#));
                }
            }
        }
        claim.condition = conditions.join(" AND ");
        Some(claim)
    }

    /// Adds `parameter`, answering how the statement names it.
    fn add(&mut self, parameter: ClaimParameter) -> String {
        self.parameters.push(parameter);
        format!("${}", self.parameters.len())
    }

    /// `query`, asked with the condition's values in order.
    fn bind<'q>(
        self,
        mut query: sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments>,
    ) -> sqlx::query::Query<'q, sqlx::Postgres, sqlx::postgres::PgArguments> {
        for parameter in self.parameters {
            query = match parameter {
                ClaimParameter::Text(value) => query.bind(value),
                ClaimParameter::Texts(values) => query.bind(values),
                ClaimParameter::Uuid(value) => query.bind(value),
            };
        }
        query
    }
}

fn map_pr_row(row: &sqlx::postgres::PgRow) -> Result<PullRequestRecord, sqlx::Error> {
    Ok(PullRequestRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        ai_agent_id: opt_uuid_str(row.try_get("aiAgentId")?),
        code_repository_id: opt_uuid_str(row.try_get("codeRepositoryId")?),
        ai_run_id: opt_uuid_str(row.try_get("aiRunId")?),
        title: row.try_get("title")?,
        description: row.try_get("description")?,
        pull_request_url: row.try_get("pullRequestUrl")?,
        pull_request_number: row.try_get("pullRequestNumber")?,
        pull_request_id: row.try_get("pullRequestId")?,
        pull_request_state: row.try_get("pullRequestState")?,
        head_ref_name: row.try_get("headRefName")?,
        base_ref_name: row.try_get("baseRefName")?,
        repo_organization_name: row.try_get("repoOrganizationName")?,
        repo_name: row.try_get("repoName")?,
        runner_verification_status: row.try_get("runnerVerificationStatus")?,
        runner_verification_summary: row.try_get("runnerVerificationSummary")?,
        created_at: row.try_get("createdAt")?,
    })
}

/// The ids of a pull request's row, read from its record.
#[derive(Debug, Clone, Copy)]
struct PullRequestIds {
    id: Uuid,
    project_id: Uuid,
    ai_agent_id: Option<Uuid>,
    code_repository_id: Option<Uuid>,
    ai_run_id: Option<Uuid>,
}

impl PullRequestIds {
    fn of(pr: &PullRequestRecord) -> Result<Self, DbError> {
        Ok(Self {
            id: parse_uuid("pullRequestRecordId", &pr.id)?,
            project_id: parse_uuid("projectId", &pr.project_id)?,
            ai_agent_id: parse_opt_uuid("aiAgentId", pr.ai_agent_id.as_deref())?,
            code_repository_id: parse_opt_uuid(
                "codeRepositoryId",
                pr.code_repository_id.as_deref(),
            )?,
            ai_run_id: parse_opt_uuid("aiRunId", pr.ai_run_id.as_deref())?,
        })
    }
}

/// Writes `pr` as an `"AIAgentTaskPullRequest"` row, held to its columns' lengths and
/// carrying the security case its run was started for (`readRunSecurityCase`), and answers
/// the row written.
async fn insert_pull_request_row(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    pr: &PullRequestRecord,
    ids: &PullRequestIds,
) -> Result<PullRequestRecord, DbError> {
    let state = if pr.pull_request_state.is_empty() {
        "open".to_string()
    } else {
        truncate_chars(&pr.pull_request_state, 100)
    };
    let sql = format!(
        r#"INSERT INTO "AIAgentTaskPullRequest" (
               "_id", "version", "projectId", "aiAgentId", "codeRepositoryId",
               "aiRunId", "title", "description", "pullRequestUrl",
               "pullRequestNumber", "pullRequestId", "pullRequestState",
               "headRefName", "baseRefName", "repoOrganizationName", "repoName",
               "runnerVerificationStatus", "runnerVerificationSummary", "securityCaseId"
           )
           VALUES (
               $1, 1, $2, $3, $4,
               $5, $6, $7, $8,
               $9, $10, $11,
               $12, $13, $14, $15,
               $16, $17,
               (SELECT run."triggeredBySecurityCaseId"
                FROM "AIRun" run
                WHERE run."_id" = $5
                  AND run."projectId" = $2
                  AND run."deletedAt" IS NULL)
           )
           RETURNING {PR_COLUMNS}"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(ids.id)
        .bind(ids.project_id)
        .bind(ids.ai_agent_id)
        .bind(ids.code_repository_id)
        .bind(ids.ai_run_id)
        .bind(truncate_chars(&pr.title, 100))
        .bind(pr.description.as_deref())
        .bind(pr.pull_request_url.as_deref())
        .bind(pr.pull_request_number)
        .bind(pr.pull_request_id)
        .bind(state)
        .bind(pr.head_ref_name.as_deref().map(|s| truncate_chars(s, 500)))
        .bind(pr.base_ref_name.as_deref().map(|s| truncate_chars(s, 500)))
        .bind(pr.repo_organization_name.as_deref())
        .bind(pr.repo_name.as_deref().map(|s| truncate_chars(s, 100)))
        .bind(
            pr.runner_verification_status
                .as_deref()
                .map(|s| truncate_chars(s, 100)),
        )
        .bind(
            pr.runner_verification_summary
                .as_deref()
                .map(|s| truncate_chars(s, 500)),
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(failed("AIAgentTaskPullRequest"))?;
    map_pr_row(&row).map_err(failed("AIAgentTaskPullRequest"))
}

/// Names the pull request `saved` in its run's `taskOutcome`, and links the run to the
/// pull request's repository when the run names none.
async fn note_pull_request_on_run(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    saved: &PullRequestRecord,
    ids: &PullRequestIds,
) -> Result<(), DbError> {
    let Some(run_id) = ids.ai_run_id else {
        return Ok(());
    };
    let outcome_patch = json!({
        "pullRequestUrl": saved.pull_request_url,
        "pullRequestId": saved.pull_request_id,
        "pullRequestNumber": saved.pull_request_number,
        "pullRequestRecordId": saved.id,
    });
    sqlx::query(
        r#"UPDATE "AIRun"
           SET "taskOutcome" = COALESCE("taskOutcome", '{}'::jsonb) || $1,
               "codeRepositoryId" = COALESCE("codeRepositoryId", $3),
               "version" = "version" + 1,
               "updatedAt" = CURRENT_TIMESTAMP
           WHERE "_id" = $2
             AND "deletedAt" IS NULL"#,
    )
    .bind(outcome_patch)
    .bind(run_id)
    .bind(ids.code_repository_id)
    .execute(&mut **tx)
    .await
    .map_err(failed("AIRun"))?;
    Ok(())
}

/// The statuses of an insight still open in the inbox (`OPEN_INSIGHT_STATUSES`).
const OPEN_INSIGHT_STATUSES: [&str; 3] = ["Detected", "ActionRequired", "FixOpened"];

/// One open insight as `PgService::find_by` returned it (a `row_to_json` row).
fn highlight_row_of_json(row: &ou_db_pg::PgRow) -> Option<AiInsightHighlightRow> {
    let text = |key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .map(ToString::to_string)
    };
    let time = |key: &str| {
        row.get(key)
            .and_then(Value::as_str)
            .and_then(|raw| DateTime::parse_from_rfc3339(raw).ok())
            .map(|at| at.with_timezone(&Utc))
    };
    let id = text("_id")?;
    let title = text("title").filter(|title| !title.is_empty())?;
    Some(AiInsightHighlightRow {
        id,
        title,
        insight_type: text("insightType").unwrap_or_default(),
        severity: text("severity").unwrap_or_default(),
        service_name: text("serviceName"),
        telemetry_service_id: text("telemetryServiceId"),
        occurrence_count: row.get("occurrenceCount").and_then(Value::as_i64),
        first_seen_at: time("firstSeenAt"),
        last_seen_at: time("lastSeenAt"),
        triage_summary_markdown: text("triageSummaryMarkdown"),
    })
}

const INSIGHT_COLUMNS: &str = r#""_id", "projectId", "insightType", "status", "severity", "fingerprint", "title", "detailMarkdown", "serviceName", "evidence", "firstSeenAt", "lastSeenAt", "occurrenceCount", "triageAiRunId", "fixAiRunId", "triageSummaryMarkdown", "triageCompletedAt", "humanVerdict", "humanVerdictAt", "humanVerdictByUserId", "classification""#;

fn map_insight_row(row: &sqlx::postgres::PgRow) -> Result<AiInsightRecord, sqlx::Error> {
    Ok(AiInsightRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        insight_type: row.try_get("insightType")?,
        status: row.try_get("status")?,
        severity: row.try_get("severity")?,
        fingerprint: row.try_get("fingerprint")?,
        title: row.try_get("title")?,
        detail_markdown: row.try_get("detailMarkdown")?,
        service_name: row.try_get("serviceName")?,
        evidence: row.try_get("evidence")?,
        first_seen_at: row.try_get("firstSeenAt")?,
        last_seen_at: row.try_get("lastSeenAt")?,
        occurrence_count: row.try_get("occurrenceCount")?,
        triage_ai_run_id: opt_uuid_str(row.try_get("triageAiRunId")?),
        fix_ai_run_id: opt_uuid_str(row.try_get("fixAiRunId")?),
        triage_summary_markdown: row.try_get("triageSummaryMarkdown")?,
        triage_completed_at: row.try_get("triageCompletedAt")?,
        human_verdict: row.try_get("humanVerdict")?,
        human_verdict_at: row.try_get("humanVerdictAt")?,
        human_verdict_by_user_id: opt_uuid_str(row.try_get("humanVerdictByUserId")?),
        classification: row.try_get("classification")?,
    })
}

fn map_security_evidence_row(
    row: &sqlx::postgres::PgRow,
) -> Result<SecurityCaseEvidenceRecord, sqlx::Error> {
    Ok(SecurityCaseEvidenceRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        security_case_id: row.try_get::<Uuid, _>("securityCaseId")?.to_string(),
        kind: row.try_get("kind")?,
        name: row.try_get("name")?,
        description: row.try_get("description")?,
        url: row.try_get("url")?,
        event_uid: row.try_get("eventUid")?,
        event_time: row.try_get("eventTime")?,
        event_snapshot: row.try_get("eventSnapshot")?,
        created_at: row.try_get("createdAt")?,
    })
}

const SECURITY_ACTION_COLUMNS: &str = r#""_id", "projectId", "securityCaseId", "aiRunId", "kind", "area", "mode", "status", "reason", "stepKey", "target", "evidence", "report", "askedAt", "decidedAt", "decidedByUserId", "doneAt""#;

fn map_security_action_row(
    row: &sqlx::postgres::PgRow,
) -> Result<SecurityCaseAiActionRecord, sqlx::Error> {
    Ok(SecurityCaseAiActionRecord {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        project_id: row.try_get::<Uuid, _>("projectId")?.to_string(),
        security_case_id: row.try_get::<Uuid, _>("securityCaseId")?.to_string(),
        ai_run_id: opt_uuid_str(row.try_get("aiRunId")?),
        kind: row.try_get("kind")?,
        area: row.try_get("area")?,
        mode: row.try_get("mode")?,
        status: row.try_get("status")?,
        reason: row.try_get("reason")?,
        step_key: row.try_get("stepKey")?,
        target: row.try_get("target")?,
        evidence: row.try_get("evidence")?,
        report: row.try_get("report")?,
        asked_at: row.try_get("askedAt")?,
        decided_at: row.try_get("decidedAt")?,
        decided_by_user_id: opt_uuid_str(row.try_get("decidedByUserId")?),
        done_at: row.try_get("doneAt")?,
    })
}

fn map_external_mcp_row(
    row: &sqlx::postgres::PgRow,
) -> Result<ExternalMcpServerEntry, sqlx::Error> {
    let tools_json: Option<Value> = row.try_get("tools")?;
    let discovered_tools = match tools_json {
        Some(ref value) => {
            let parsed = read_external_mcp_server_tools(value);
            if !parsed.is_empty() {
                parsed.into_iter().map(|t| t.name).collect()
            } else {
                value
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(ToString::to_string)
                            .collect()
                    })
                    .unwrap_or_default()
            }
        }
        None => Vec::new(),
    };
    Ok(ExternalMcpServerEntry {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        name: row.try_get("name")?,
        url: row.try_get("url")?,
        discovered_tools,
    })
}

fn map_global_llm_row(row: &sqlx::postgres::PgRow) -> Result<GlobalLlmEntry, sqlx::Error> {
    let llm_type_str: String = row.try_get("llmType")?;
    let llm_type = parse_llm_type(&llm_type_str);
    let model_name = row
        .try_get::<Option<String>, _>("modelName")?
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| llm_type.default_model().to_string());
    Ok(GlobalLlmEntry {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        name: row.try_get("name")?,
        llm_type,
        model_name,
        is_default: row.try_get("isDefault")?,
    })
}

impl PgAiPipelinesStore {
    async fn load_investigation_evidence(&self, run_id: Uuid) -> Result<Vec<Value>, DbError> {
        let rows = sqlx::query(
            r#"SELECT "contentPayload", "resultSummary"
               FROM "AIRunEvent"
               WHERE "aiRunId" = $1
                 AND "eventType" IN ('Evidence', 'ToolCallCompleted')
                 AND "deletedAt" IS NULL
               ORDER BY "sequence" ASC, "createdAt" ASC"#,
        )
        .bind(run_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("AIRunEvent"))?;
        let mut evidence = Vec::with_capacity(rows.len());
        for row in &rows {
            let payload: Option<Value> = row
                .try_get("contentPayload")
                .map_err(failed("AIRunEvent"))?;
            let summary: Option<Value> =
                row.try_get("resultSummary").map_err(failed("AIRunEvent"))?;
            if let Some(val) = payload.or(summary) {
                evidence.push(val);
            }
        }
        Ok(evidence)
    }

    async fn load_security_case_actions_map(
        &self,
        case_uuid: Uuid,
    ) -> Result<HashMap<String, String>, DbError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "status"
               FROM "SecurityCaseAiAction"
               WHERE "securityCaseId" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(case_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("SecurityCaseAiAction"))?;
        let mut map = HashMap::with_capacity(rows.len());
        for row in &rows {
            let id = row
                .try_get::<Uuid, _>("_id")
                .map_err(failed("SecurityCaseAiAction"))?
                .to_string();
            let status: String = row
                .try_get("status")
                .map_err(failed("SecurityCaseAiAction"))?;
            map.insert(id, status);
        }
        Ok(map)
    }
}

#[async_trait]
impl AiPipelineStore for PgAiPipelinesStore {
    async fn upsert_conversation(
        &self,
        input: UpsertConversationInput,
    ) -> Result<ConversationRecord, DbError> {
        let conv_id = parse_uuid("conversationId", &input.conversation_id)?;
        let project_id = parse_uuid("projectId", &input.project_id)?;
        let created_by_user_id =
            parse_opt_uuid("createdByUserId", input.created_by_user_id.as_deref())?;
        let llm_provider_id = parse_opt_uuid("llmProviderId", input.llm_provider_id.as_deref())?;
        let incident_id = parse_opt_uuid("incidentId", input.incident_id.as_deref())?;
        let alert_id = parse_opt_uuid("alertId", input.alert_id.as_deref())?;
        let title = input.title.as_deref().map(|t| truncate_chars(t, 100));
        let permission_mode = input
            .permission_mode
            .as_deref()
            .map(|p| truncate_chars(p, 100));
        let last_message_at = input.last_message_at.unwrap_or_else(Utc::now);

        let row = sqlx::query(
            r#"INSERT INTO "AIConversation" (
                   "_id", "version", "projectId", "title", "lastMessageAt",
                   "createdByUserId", "llmProviderId", "permissionMode",
                   "pageContext", "incidentId", "alertId"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
               ON CONFLICT ("_id") DO UPDATE SET
                   "title" = COALESCE("AIConversation"."title", EXCLUDED."title"),
                   "lastMessageAt" = COALESCE(EXCLUDED."lastMessageAt", CURRENT_TIMESTAMP),
                   "llmProviderId" = COALESCE(EXCLUDED."llmProviderId", "AIConversation"."llmProviderId"),
                   "permissionMode" = COALESCE(EXCLUDED."permissionMode", "AIConversation"."permissionMode"),
                   "pageContext" = COALESCE(EXCLUDED."pageContext", "AIConversation"."pageContext"),
                   "version" = "AIConversation"."version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "AIConversation"."deletedAt" IS NULL
               RETURNING "_id", "projectId", "title", "lastMessageAt", "createdByUserId",
                         "llmProviderId", "permissionMode", "pageContext", "incidentId",
                         "alertId", "createdAt", "updatedAt""#,
        )
        .bind(conv_id)
        .bind(project_id)
        .bind(title)
        .bind(last_message_at)
        .bind(created_by_user_id)
        .bind(llm_provider_id)
        .bind(permission_mode)
        .bind(input.page_context)
        .bind(incident_id)
        .bind(alert_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIConversation"))?;

        let Some(row) = row else {
            return Err(DbError::NotFound(format!(
                "Conversation '{conv_id}' has been deleted."
            )));
        };
        Ok(ConversationRecord {
            conversation_id: row
                .try_get::<Uuid, _>("_id")
                .map_err(failed("AIConversation"))?
                .to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed("AIConversation"))?
                .to_string(),
            title: row.try_get("title").map_err(failed("AIConversation"))?,
            last_message_at: row
                .try_get("lastMessageAt")
                .map_err(failed("AIConversation"))?,
            created_by_user_id: opt_uuid_str(
                row.try_get("createdByUserId")
                    .map_err(failed("AIConversation"))?,
            ),
            llm_provider_id: opt_uuid_str(
                row.try_get("llmProviderId")
                    .map_err(failed("AIConversation"))?,
            ),
            permission_mode: row
                .try_get("permissionMode")
                .map_err(failed("AIConversation"))?,
            page_context: row
                .try_get("pageContext")
                .map_err(failed("AIConversation"))?,
            incident_id: opt_uuid_str(
                row.try_get("incidentId")
                    .map_err(failed("AIConversation"))?,
            ),
            alert_id: opt_uuid_str(row.try_get("alertId").map_err(failed("AIConversation"))?),
            last_run_id: None,
            last_answer: None,
            messages: Vec::new(),
            created_at: row.try_get("createdAt").map_err(failed("AIConversation"))?,
            updated_at: row.try_get("updatedAt").map_err(failed("AIConversation"))?,
        })
    }

    async fn create_conversation_message(
        &self,
        input: CreateConversationMessageInput,
    ) -> Result<ConversationMessageRecord, DbError> {
        let id = parse_or_new_uuid("messageId", input.id.as_deref())?;
        let project_id = parse_uuid("projectId", &input.project_id)?;
        let conversation_id = parse_uuid("conversationId", &input.conversation_id)?;
        let user_id = parse_opt_uuid("userId", input.user_id.as_deref())?;
        let ai_run_id = parse_opt_uuid("aiRunId", input.ai_run_id.as_deref())?;
        let role = truncate_chars(&input.role, 100);
        let status = if input.status.is_empty() {
            "Completed".to_string()
        } else {
            truncate_chars(&input.status, 100)
        };
        let error_message = input
            .error_message
            .as_deref()
            .map(|e| truncate_chars(e, 500));
        let user_feedback = input
            .user_feedback
            .as_deref()
            .map(|f| truncate_chars(f, 100));

        let row = sqlx::query(
            r#"INSERT INTO "AIConversationMessage" (
                   "_id", "version", "projectId", "conversationId", "userId",
                   "role", "contentInMarkdown", "status", "aiRunId",
                   "citations", "errorMessage", "widgets", "toolActions", "userFeedback"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13)
               RETURNING "_id", "projectId", "conversationId", "userId", "role",
                         "contentInMarkdown", "status", "aiRunId", "citations",
                         "errorMessage", "widgets", "toolActions", "userFeedback", "createdAt""#,
        )
        .bind(id)
        .bind(project_id)
        .bind(conversation_id)
        .bind(user_id)
        .bind(role)
        .bind(input.content_in_markdown)
        .bind(status)
        .bind(ai_run_id)
        .bind(input.citations)
        .bind(error_message)
        .bind(input.widgets)
        .bind(input.tool_actions)
        .bind(user_feedback)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;

        sqlx::query(
            r#"UPDATE "AIConversation"
               SET "lastMessageAt" = CURRENT_TIMESTAMP,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(conversation_id)
        .execute(&self.pool)
        .await
        .map_err(failed("AIConversation"))?;

        map_message_row(&row).map_err(failed("AIConversationMessage"))
    }

    async fn get_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<Option<ConversationRecord>, DbError> {
        let Some(conv_uuid) = parse_lookup_uuid(conversation_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "title", "lastMessageAt", "createdByUserId",
                      "llmProviderId", "permissionMode", "pageContext", "incidentId",
                      "alertId", "createdAt", "updatedAt"
               FROM "AIConversation"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(conv_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIConversation"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let msg_rows = sqlx::query(
            r#"SELECT "_id", "projectId", "conversationId", "userId", "role",
                      "contentInMarkdown", "status", "aiRunId", "citations",
                      "errorMessage", "widgets", "toolActions", "userFeedback", "createdAt"
               FROM "AIConversationMessage"
               WHERE "conversationId" = $1
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(conv_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;

        let mut messages = Vec::with_capacity(msg_rows.len());
        for mrow in &msg_rows {
            messages.push(map_message_row(mrow).map_err(failed("AIConversationMessage"))?);
        }

        let mut last_run_id = messages.iter().rev().find_map(|m| m.ai_run_id.clone());
        if last_run_id.is_none() {
            last_run_id = sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "_id"
                   FROM "AIRun"
                   WHERE "conversationId" = $1
                     AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC
                   LIMIT 1"#,
            )
            .bind(conv_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?
            .map(|u| u.to_string());
        }
        let last_answer = messages
            .iter()
            .rev()
            .find(|m| m.role.eq_ignore_ascii_case("assistant") && m.content_in_markdown.is_some())
            .and_then(|m| m.content_in_markdown.clone());

        Ok(Some(ConversationRecord {
            conversation_id: row
                .try_get::<Uuid, _>("_id")
                .map_err(failed("AIConversation"))?
                .to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed("AIConversation"))?
                .to_string(),
            title: row.try_get("title").map_err(failed("AIConversation"))?,
            last_message_at: row
                .try_get("lastMessageAt")
                .map_err(failed("AIConversation"))?,
            created_by_user_id: opt_uuid_str(
                row.try_get("createdByUserId")
                    .map_err(failed("AIConversation"))?,
            ),
            llm_provider_id: opt_uuid_str(
                row.try_get("llmProviderId")
                    .map_err(failed("AIConversation"))?,
            ),
            permission_mode: row
                .try_get("permissionMode")
                .map_err(failed("AIConversation"))?,
            page_context: row
                .try_get("pageContext")
                .map_err(failed("AIConversation"))?,
            incident_id: opt_uuid_str(
                row.try_get("incidentId")
                    .map_err(failed("AIConversation"))?,
            ),
            alert_id: opt_uuid_str(row.try_get("alertId").map_err(failed("AIConversation"))?),
            last_run_id,
            last_answer,
            messages,
            created_at: row.try_get("createdAt").map_err(failed("AIConversation"))?,
            updated_at: row.try_get("updatedAt").map_err(failed("AIConversation"))?,
        }))
    }

    async fn get_conversation_message(
        &self,
        message_id: &str,
    ) -> Result<Option<ConversationMessageRecord>, DbError> {
        let Some(msg_uuid) = parse_lookup_uuid(message_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "conversationId", "userId", "role",
                      "contentInMarkdown", "status", "aiRunId", "citations",
                      "errorMessage", "widgets", "toolActions", "userFeedback", "createdAt"
               FROM "AIConversationMessage"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(msg_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;
        row.as_ref()
            .map(map_message_row)
            .transpose()
            .map_err(failed("AIConversationMessage"))
    }

    async fn rename_conversation(
        &self,
        conversation_id: &str,
        title: &str,
    ) -> Result<bool, DbError> {
        let conv_uuid = parse_uuid("conversationId", conversation_id)?;
        let safe_title = truncate_chars(title, 100);
        let res = sqlx::query(
            r#"UPDATE "AIConversation"
               SET "title" = $1,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(safe_title)
        .bind(conv_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIConversation"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn record_message_feedback(
        &self,
        message_id: &str,
        feedback: &str,
    ) -> Result<bool, DbError> {
        let msg_uuid = parse_uuid("messageId", message_id)?;
        let safe_feedback = truncate_chars(feedback, 100);
        let res = sqlx::query(
            r#"UPDATE "AIConversationMessage"
               SET "userFeedback" = $1,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(safe_feedback)
        .bind(msg_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_run(&self, run: AiRunRecord) -> Result<AiRunRecord, DbError> {
        let id = parse_uuid("runId", &run.id)?;
        let project_id = parse_uuid("projectId", &run.project_id)?;
        let user_id = parse_opt_uuid("userId", run.user_id.as_deref())?;
        let conversation_id = parse_opt_uuid("conversationId", run.conversation_id.as_deref())?;
        let incident_id = parse_opt_uuid(
            "triggeredByIncidentId",
            run.triggered_by_incident_id.as_deref(),
        )?;
        let alert_id = parse_opt_uuid("triggeredByAlertId", run.triggered_by_alert_id.as_deref())?;
        let exception_id = parse_opt_uuid(
            "triggeredByTelemetryExceptionId",
            run.triggered_by_telemetry_exception_id.as_deref(),
        )?;
        let insight_id = parse_opt_uuid(
            "triggeredByAiInsightId",
            run.triggered_by_ai_insight_id.as_deref(),
        )?;
        let suggestion_id = parse_opt_uuid(
            "triggeredByAutoRemediationSuggestionId",
            run.triggered_by_auto_remediation_suggestion_id.as_deref(),
        )?;
        let security_case_id = parse_opt_uuid(
            "triggeredBySecurityCaseId",
            run.triggered_by_security_case_id.as_deref(),
        )?;
        let ai_agent_id = parse_opt_uuid("aiAgentId", run.ai_agent_id.as_deref())?;
        let verdict_user_id = parse_opt_uuid(
            "humanVerdictByUserId",
            run.human_verdict_by_user_id.as_deref(),
        )?;
        let code_repo_id = parse_opt_uuid("codeRepositoryId", run.code_repository_id.as_deref())?;
        let llm_provider_id = parse_opt_uuid("llmProviderId", run.llm_provider_id.as_deref())?;

        let sql = format!(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "status", "userId", "conversationId",
                   "startedAt", "completedAt", "lastHeartbeatAt", "llmCallCount", "toolCallCount",
                   "totalTokens", "totalCostInUSDCents", "errorMessage", "pausedState",
                   "triggeredByIncidentId", "triggeredByAlertId", "triggeredByTelemetryExceptionId",
                   "triggeredByAiInsightId", "triggeredByAutoRemediationSuggestionId",
                   "triggeredBySecurityCaseId", "aiAgentId", "codeFixTaskType", "taskContext",
                   "humanVerdict", "humanVerdictAt", "humanVerdictByUserId", "autoGrade",
                   "autoGradeAt", "analysisTldr", "codeRepositoryId", "title", "needsUserInput",
                   "taskOutcome", "attemptCount", "llmProviderId", "modelName", "llmProviderType"
               )
               VALUES (
                   $1, 1, $2, $3, $4, $5, $6,
                   $7, $8, $9, $10, $11,
                   $12, $13, $14, $15,
                   $16, $17, $18,
                   $19, $20,
                   $21, $22, $23, $24,
                   $25, $26, $27, $28,
                   $29, $30, $31, $32, $33,
                   $34, $35, $36, $37, $38
               )
               RETURNING {AIRUN_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(truncate_chars(&run.run_type, 100))
            .bind(truncate_chars(&run.status, 100))
            .bind(user_id)
            .bind(conversation_id)
            .bind(run.started_at)
            .bind(run.completed_at)
            .bind(run.last_heartbeat_at)
            .bind(run.llm_call_count)
            .bind(run.tool_call_count)
            .bind(run.total_tokens)
            .bind(run.total_cost_in_usd_cents)
            .bind(run.error_message.as_deref().map(|e| truncate_chars(e, 500)))
            .bind(run.paused_state)
            .bind(incident_id)
            .bind(alert_id)
            .bind(exception_id)
            .bind(insight_id)
            .bind(suggestion_id)
            .bind(security_case_id)
            .bind(ai_agent_id)
            .bind(
                run.code_fix_task_type
                    .as_deref()
                    .map(|t| truncate_chars(t, 100)),
            )
            .bind(run.task_context)
            .bind(run.human_verdict.as_deref().map(|v| truncate_chars(v, 100)))
            .bind(run.human_verdict_at)
            .bind(verdict_user_id)
            .bind(run.auto_grade.as_deref().map(|g| truncate_chars(g, 100)))
            .bind(run.auto_grade_at)
            .bind(run.analysis_tldr.as_deref().map(|t| truncate_chars(t, 500)))
            .bind(code_repo_id)
            .bind(run.title.as_deref().map(|t| truncate_chars(t, 500)))
            .bind(run.needs_user_input)
            .bind(run.task_outcome)
            .bind(run.attempt_count)
            .bind(llm_provider_id)
            .bind(run.model_name.as_deref().map(|m| truncate_chars(m, 100)))
            .bind(
                run.llm_provider_type
                    .as_deref()
                    .map(|t| truncate_chars(t, 100)),
            )
            .fetch_one(&self.pool)
            .await
            .map_err(failed("AIRun"))?;

        map_run_row(&row).map_err(failed("AIRun"))
    }

    async fn get_run(&self, run_id: &str) -> Result<Option<AiRunRecord>, DbError> {
        let Some(run_uuid) = parse_lookup_uuid(run_id) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {AIRUN_COLUMNS} FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(run_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        row.as_ref()
            .map(map_run_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    async fn update_run(
        &self,
        run_id: &str,
        update: AiRunUpdate,
    ) -> Result<Option<AiRunRecord>, DbError> {
        let run_uuid = parse_uuid("runId", run_id)?;
        let ai_agent_id = parse_opt_uuid("aiAgentId", update.ai_agent_id.as_deref())?;
        let sql = format!(
            r#"UPDATE "AIRun"
               SET "status" = COALESCE($1, "status"),
                   "startedAt" = COALESCE($2, "startedAt"),
                   "completedAt" = COALESCE($3, "completedAt"),
                   "lastHeartbeatAt" = COALESCE($4, "lastHeartbeatAt"),
                   "llmCallCount" = COALESCE($5, "llmCallCount"),
                   "toolCallCount" = COALESCE($6, "toolCallCount"),
                   "totalTokens" = COALESCE($7, "totalTokens"),
                   "totalCostInUSDCents" = COALESCE($8, "totalCostInUSDCents"),
                   "errorMessage" = COALESCE($9, "errorMessage"),
                   "pausedState" = COALESCE($10, "pausedState"),
                   "analysisTldr" = COALESCE($11, "analysisTldr"),
                   "taskOutcome" = COALESCE($12, "taskOutcome"),
                   "autoGrade" = COALESCE($13, "autoGrade"),
                   "autoGradeAt" = COALESCE($14, "autoGradeAt"),
                   "needsUserInput" = COALESCE($15, "needsUserInput"),
                   "aiAgentId" = COALESCE($16, "aiAgentId"),
                   "attemptCount" = COALESCE($17, "attemptCount"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $18
                 AND "deletedAt" IS NULL
               RETURNING {AIRUN_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(update.status.as_deref().map(|s| truncate_chars(s, 100)))
            .bind(update.started_at)
            .bind(update.completed_at)
            .bind(update.last_heartbeat_at)
            .bind(update.llm_call_count)
            .bind(update.tool_call_count)
            .bind(update.total_tokens)
            .bind(update.total_cost_in_usd_cents)
            .bind(
                update
                    .error_message
                    .as_deref()
                    .map(|e| truncate_chars(e, 500)),
            )
            .bind(update.paused_state)
            .bind(
                update
                    .analysis_tldr
                    .as_deref()
                    .map(|t| truncate_chars(t, 500)),
            )
            .bind(update.task_outcome)
            .bind(update.auto_grade.as_deref().map(|g| truncate_chars(g, 100)))
            .bind(update.auto_grade_at)
            .bind(update.needs_user_input)
            .bind(ai_agent_id)
            .bind(update.attempt_count)
            .bind(run_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;

        row.as_ref()
            .map(map_run_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    async fn cancel_run(&self, run_id: &str) -> Result<bool, DbError> {
        let run_uuid = parse_uuid("runId", run_id)?;
        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = 'Cancelled',
                   "completedAt" = COALESCE("completedAt", CURRENT_TIMESTAMP),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(run_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;

        sqlx::query(
            r#"UPDATE "AIConversationMessage"
               SET "status" = 'Cancelled',
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "aiRunId" = $1
                 AND "status" IN ('Pending', 'InProgress', 'WaitingForApproval')
                 AND "deletedAt" IS NULL"#,
        )
        .bind(run_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIConversationMessage"))?;

        Ok(res.rows_affected() > 0)
    }

    async fn is_run_cancelled(&self, run_id: &str) -> Result<bool, DbError> {
        let Some(run_uuid) = parse_lookup_uuid(run_id) else {
            return Ok(false);
        };
        let status: Option<String> = sqlx::query_scalar(
            r#"SELECT "status" FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(status.as_deref() == Some("Cancelled"))
    }

    async fn append_run_event(
        &self,
        event: AppendRunEventInput,
    ) -> Result<AiRunEventRecord, DbError> {
        let id = parse_or_new_uuid("eventId", event.id.as_deref())?;
        let project_id = parse_uuid("projectId", &event.project_id)?;
        let ai_run_id = parse_uuid("aiRunId", &event.ai_run_id)?;
        let user_id = parse_opt_uuid("userId", event.user_id.as_deref())?;
        let row = sqlx::query(
            r#"INSERT INTO "AIRunEvent" (
                   "_id", "version", "projectId", "aiRunId", "userId",
                   "sequence", "eventType", "toolName", "toolArguments",
                   "resultSummary", "citationId", "contentPayload"
               )
               VALUES (
                   $1, 1, $2, $3, $4,
                   COALESCE(
                       $5,
                       (SELECT COALESCE(MAX("sequence") + 1, 0)
                        FROM "AIRunEvent"
                        WHERE "aiRunId" = $3 AND "deletedAt" IS NULL)
                   ),
                   $6, $7, $8, $9, $10, $11
               )
               RETURNING "_id", "projectId", "aiRunId", "userId", "sequence", "eventType",
                         "toolName", "toolArguments", "resultSummary", "citationId",
                         "contentPayload", "createdAt""#,
        )
        .bind(id)
        .bind(project_id)
        .bind(ai_run_id)
        .bind(user_id)
        .bind(event.sequence)
        .bind(truncate_chars(&event.event_type, 100))
        .bind(event.tool_name.as_deref().map(|t| truncate_chars(t, 100)))
        .bind(event.tool_arguments)
        .bind(event.result_summary)
        .bind(event.citation_id.as_deref().map(|c| truncate_chars(c, 100)))
        .bind(event.content_payload)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIRunEvent"))?;

        map_run_event_row(&row).map_err(failed("AIRunEvent"))
    }

    async fn list_run_events(&self, run_id: &str) -> Result<Vec<AiRunEventRecord>, DbError> {
        let Some(run_uuid) = parse_lookup_uuid(run_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "aiRunId", "userId", "sequence", "eventType",
                      "toolName", "toolArguments", "resultSummary", "citationId",
                      "contentPayload", "createdAt"
               FROM "AIRunEvent"
               WHERE "aiRunId" = $1
                 AND "deletedAt" IS NULL
               ORDER BY "sequence" ASC, "createdAt" ASC"#,
        )
        .bind(run_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("AIRunEvent"))?;

        let mut events = Vec::with_capacity(rows.len());
        for row in &rows {
            events.push(map_run_event_row(row).map_err(failed("AIRunEvent"))?);
        }
        Ok(events)
    }

    async fn record_approval_decision(
        &self,
        input: ApprovalDecisionInput,
    ) -> Result<ApprovalDecisionRecord, DbError> {
        if !matches!(input.decision.as_str(), "approve" | "reject") {
            return Err(DbError::BadData(
                "decision must be 'approve' or 'reject'".to_string(),
            ));
        }
        let event_type = if input.decision == "approve" {
            "ActionExecuted"
        } else {
            "ActionDenied"
        };
        let tool_status = if input.decision == "approve" {
            "approved"
        } else {
            "denied"
        };

        let scoped_project_id = parse_opt_uuid("projectId", input.project_id.as_deref())?;
        let mut resolved_project_id = scoped_project_id;
        let mut resolved_run_id = parse_opt_uuid("aiRunId", input.ai_run_id.as_deref())?;
        let requested_msg_id = parse_opt_uuid("messageId", input.message_id.as_deref())?;
        let user_id = parse_opt_uuid("userId", input.user_id.as_deref())?;

        // Verify explicit aiRunId ownership against scoped projectId if supplied.
        let mut explicit_run_project_id: Option<Uuid> = None;
        if let Some(rid) = resolved_run_id {
            explicit_run_project_id = sqlx::query_scalar::<_, Uuid>(
                r#"SELECT "projectId" FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(rid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
            if let (Some(pid), Some(rproj)) = (scoped_project_id, explicit_run_project_id) {
                if pid != rproj {
                    return Err(DbError::Forbidden(
                        "You are not authorized to access this project's data.".to_string(),
                    ));
                }
            }
            if resolved_project_id.is_none() {
                resolved_project_id = explicit_run_project_id;
            }
        }

        // Locate the message either by explicit messageId or via aiRunId, scoped by projectId when known.
        let msg_row = if let Some(mid) = requested_msg_id {
            if let Some(pid) = resolved_project_id {
                let scoped = sqlx::query(
                    r#"SELECT "_id", "projectId", "aiRunId", "toolActions"
                       FROM "AIConversationMessage"
                       WHERE "_id" = $1
                         AND "projectId" = $2
                         AND "deletedAt" IS NULL"#,
                )
                .bind(mid)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed("AIConversationMessage"))?;
                if scoped.is_none() {
                    let owner_pid = sqlx::query_scalar::<_, Uuid>(
                        r#"SELECT "projectId"
                           FROM "AIConversationMessage"
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(mid)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(failed("AIConversationMessage"))?;
                    if let Some(owner) = owner_pid {
                        if owner != pid {
                            return Err(DbError::Forbidden(
                                "You are not authorized to access this project's data.".to_string(),
                            ));
                        }
                    }
                }
                scoped
            } else {
                sqlx::query(
                    r#"SELECT "_id", "projectId", "aiRunId", "toolActions"
                       FROM "AIConversationMessage"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(mid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed("AIConversationMessage"))?
            }
        } else if let Some(rid) = resolved_run_id {
            if let Some(pid) = resolved_project_id {
                sqlx::query(
                    r#"SELECT "_id", "projectId", "aiRunId", "toolActions"
                       FROM "AIConversationMessage"
                       WHERE "aiRunId" = $1
                         AND "projectId" = $2
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC
                       LIMIT 1"#,
                )
                .bind(rid)
                .bind(pid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed("AIConversationMessage"))?
            } else {
                sqlx::query(
                    r#"SELECT "_id", "projectId", "aiRunId", "toolActions"
                       FROM "AIConversationMessage"
                       WHERE "aiRunId" = $1 AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC
                       LIMIT 1"#,
                )
                .bind(rid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed("AIConversationMessage"))?
            }
        } else {
            None
        };

        let mut message_updated = false;
        if let Some(row) = msg_row {
            let mid: Uuid = row
                .try_get("_id")
                .map_err(failed("AIConversationMessage"))?;
            let mproj: Uuid = row
                .try_get("projectId")
                .map_err(failed("AIConversationMessage"))?;
            let mrun: Option<Uuid> = row
                .try_get("aiRunId")
                .map_err(failed("AIConversationMessage"))?;
            let existing_actions: Option<Value> = row
                .try_get("toolActions")
                .map_err(failed("AIConversationMessage"))?;

            if let Some(pid) = resolved_project_id {
                if pid != mproj {
                    return Err(DbError::Forbidden(
                        "You are not authorized to access this project's data.".to_string(),
                    ));
                }
            } else {
                resolved_project_id = Some(mproj);
            }
            if resolved_run_id.is_none() {
                resolved_run_id = mrun;
            }
            let effective_project_id = resolved_project_id.unwrap_or(mproj);

            let updated_actions = apply_tool_action_decision(
                existing_actions,
                &input.approval_id,
                tool_status,
                input.tool_name.as_deref(),
            );
            let res = sqlx::query(
                r#"UPDATE "AIConversationMessage"
                   SET "toolActions" = $1,
                       "version" = "version" + 1,
                       "updatedAt" = CURRENT_TIMESTAMP
                   WHERE "_id" = $2
                     AND "projectId" = $3
                     AND "deletedAt" IS NULL"#,
            )
            .bind(updated_actions)
            .bind(mid)
            .bind(effective_project_id)
            .execute(&self.pool)
            .await
            .map_err(failed("AIConversationMessage"))?;
            message_updated = res.rows_affected() > 0;
        }

        // Verify or resolve projectId from AIRun before appending an event.
        if let Some(rid) = resolved_run_id {
            let run_proj = match explicit_run_project_id {
                Some(rproj) if input.ai_run_id.is_some() => Some(rproj),
                _ => sqlx::query_scalar::<_, Uuid>(
                    r#"SELECT "projectId" FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(rid)
                .fetch_optional(&self.pool)
                .await
                .map_err(failed("AIRun"))?,
            };
            if let Some(rproj) = run_proj {
                if let Some(pid) = resolved_project_id {
                    if pid != rproj {
                        return Err(DbError::Forbidden(
                            "You are not authorized to access this project's data.".to_string(),
                        ));
                    }
                } else {
                    resolved_project_id = Some(rproj);
                }
            }
        }

        let event_id = match (resolved_run_id, resolved_project_id) {
            (Some(rid), Some(pid)) => {
                let ev = self
                    .append_run_event(AppendRunEventInput {
                        id: None,
                        project_id: pid.to_string(),
                        ai_run_id: rid.to_string(),
                        user_id: user_id.map(|u| u.to_string()),
                        sequence: None,
                        event_type: event_type.to_string(),
                        tool_name: input.tool_name,
                        tool_arguments: None,
                        result_summary: Some(json!({
                            "approvalId": input.approval_id,
                            "decision": input.decision,
                        })),
                        citation_id: None,
                        content_payload: None,
                    })
                    .await?;
                Some(ev.id)
            }
            _ => None,
        };

        Ok(ApprovalDecisionRecord {
            approval_id: input.approval_id,
            decision: input.decision,
            event_type: event_type.to_string(),
            event_id,
            message_updated,
        })
    }

    async fn has_active_investigation(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<bool, DbError> {
        let Some(subject_uuid) = parse_lookup_uuid(subject_id) else {
            return Ok(false);
        };
        let column = match subject_kind {
            "incident" => r#""triggeredByIncidentId""#,
            "alert" => r#""triggeredByAlertId""#,
            _ => return Ok(false),
        };
        let sql = format!(
            r#"SELECT EXISTS (
                   SELECT 1
                   FROM "AIRun"
                   WHERE "runType" = 'Investigation'
                     AND "status" IN ('Queued', 'Running')
                     AND {column} = $1
                     AND "deletedAt" IS NULL
               )"#
        );
        let active: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(subject_uuid)
            .fetch_one(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        Ok(active)
    }

    async fn try_begin_investigation(
        &self,
        input: BeginInvestigationInput,
    ) -> Result<Option<AiRunRecord>, DbError> {
        let id = parse_or_new_uuid("investigationId", input.id.as_deref())?;
        let project_id = parse_uuid("projectId", &input.project_id)?;
        let subject_uuid = parse_uuid("subjectId", &input.subject_id)?;
        let (column, incident_id, alert_id) = match input.subject_kind.as_str() {
            "incident" => (r#""triggeredByIncidentId""#, Some(subject_uuid), None),
            "alert" => (r#""triggeredByAlertId""#, None, Some(subject_uuid)),
            other => {
                return Err(DbError::BadData(format!(
                    "Unsupported investigation subject_kind: '{other}'"
                )));
            }
        };

        let mut tx = self.pool.begin().await.map_err(failed("AIRun"))?;
        let lock_key = format!("ai-investigation:{}:{}", input.subject_kind, subject_uuid);
        sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
            .bind(&lock_key)
            .execute(&mut *tx)
            .await
            .map_err(failed("AIRun"))?;

        let check_sql = format!(
            r#"SELECT EXISTS (
                   SELECT 1
                   FROM "AIRun"
                   WHERE "runType" = 'Investigation'
                     AND "status" IN ('Queued', 'Running')
                     AND {column} = $1
                     AND "deletedAt" IS NULL
               )"#
        );
        let active: bool = sqlx::query_scalar(sqlx::AssertSqlSafe(check_sql.as_str()))
            .bind(subject_uuid)
            .fetch_one(&mut *tx)
            .await
            .map_err(failed("AIRun"))?;
        if active {
            tx.rollback().await.map_err(failed("AIRun"))?;
            return Ok(None);
        }

        let insert_sql = format!(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "status",
                   "startedAt", "triggeredByIncidentId", "triggeredByAlertId", "title"
               )
               VALUES ($1, 1, $2, 'Investigation', 'Running', CURRENT_TIMESTAMP, $3, $4, $5)
               RETURNING {AIRUN_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(incident_id)
            .bind(alert_id)
            .bind(input.title.as_deref().map(|t| truncate_chars(t, 500)))
            .fetch_one(&mut *tx)
            .await
            .map_err(failed("AIRun"))?;

        tx.commit().await.map_err(failed("AIRun"))?;
        let run = map_run_row(&row).map_err(failed("AIRun"))?;
        Ok(Some(run))
    }

    async fn complete_investigation(
        &self,
        investigation_id: &str,
        input: CompleteInvestigationInput,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        let run_uuid = parse_uuid("investigationId", investigation_id)?;
        let analysis_tldr = input.tldr.as_ref().map(|t| truncate_chars(&t.summary, 500));
        let task_outcome = json!({
            "analysis": input.analysis,
            "confidence": input.confidence,
            "tldr": input.tldr,
        });
        let sql = format!(
            r#"UPDATE "AIRun"
               SET "status" = 'Completed',
                   "completedAt" = CURRENT_TIMESTAMP,
                   "analysisTldr" = $1,
                   "taskOutcome" = $2,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $3
                 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL
               RETURNING {AIRUN_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(analysis_tldr)
            .bind(task_outcome)
            .bind(run_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let run = map_run_row(&row).map_err(failed("AIRun"))?;
        for item in &input.evidence {
            self.append_investigation_evidence(&run.id, &run.project_id, item.clone())
                .await?;
        }
        let all_evidence = self.load_investigation_evidence(run_uuid).await?;
        Ok(Some(investigation_from_run(&run, all_evidence)))
    }

    async fn fail_investigation(
        &self,
        investigation_id: &str,
        error_message: &str,
    ) -> Result<bool, DbError> {
        let run_uuid = parse_uuid("investigationId", investigation_id)?;
        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = 'Error',
                   "completedAt" = CURRENT_TIMESTAMP,
                   "errorMessage" = $1,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(truncate_chars(error_message, 500))
        .bind(run_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_investigation(
        &self,
        record: InvestigationRecord,
    ) -> Result<InvestigationRecord, DbError> {
        let mut run = AiRunRecord::new(
            record.id.clone(),
            record.project_id.clone(),
            "Investigation",
            record.status.clone(),
        );
        match record.subject_kind.as_str() {
            "incident" => run.triggered_by_incident_id = Some(record.subject_id.clone()),
            "alert" => run.triggered_by_alert_id = Some(record.subject_id.clone()),
            other => {
                return Err(DbError::BadData(format!(
                    "Unsupported investigation subject_kind: '{other}'"
                )));
            }
        }
        run.started_at = Some(record.created_at);
        if record.status == "Completed" {
            run.completed_at = Some(Utc::now());
        }
        run.human_verdict = record.verdict.clone();
        run.analysis_tldr = record
            .tldr
            .as_ref()
            .map(|t| truncate_chars(&t.summary, 500));
        run.task_outcome = Some(json!({
            "analysis": record.analysis,
            "confidence": record.confidence,
            "tldr": record.tldr,
        }));

        let saved_run = self.create_run(run).await?;
        for (idx, item) in record.evidence.iter().enumerate() {
            self.append_run_event(AppendRunEventInput {
                id: None,
                project_id: saved_run.project_id.clone(),
                ai_run_id: saved_run.id.clone(),
                user_id: None,
                sequence: Some(i32::try_from(idx).unwrap_or(i32::MAX)),
                event_type: "Evidence".to_string(),
                tool_name: None,
                tool_arguments: None,
                result_summary: Some(item.clone()),
                citation_id: None,
                content_payload: Some(item.clone()),
            })
            .await?;
        }
        let run_uuid = parse_uuid("investigationId", &saved_run.id)?;
        let evidence = self.load_investigation_evidence(run_uuid).await?;
        Ok(investigation_from_run(&saved_run, evidence))
    }

    async fn get_investigation(
        &self,
        investigation_id: &str,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        let Some(run_uuid) = parse_lookup_uuid(investigation_id) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {AIRUN_COLUMNS}
               FROM "AIRun"
               WHERE "_id" = $1
                 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(run_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let run = map_run_row(&row).map_err(failed("AIRun"))?;
        let evidence = self.load_investigation_evidence(run_uuid).await?;
        Ok(Some(investigation_from_run(&run, evidence)))
    }

    async fn find_investigation_by_subject(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<Option<InvestigationRecord>, DbError> {
        let Some(subject_uuid) = parse_lookup_uuid(subject_id) else {
            return Ok(None);
        };
        let column = match subject_kind {
            "incident" => r#""triggeredByIncidentId""#,
            "alert" => r#""triggeredByAlertId""#,
            _ => return Ok(None),
        };
        let sql = format!(
            r#"SELECT {AIRUN_COLUMNS}
               FROM "AIRun"
               WHERE "runType" = 'Investigation'
                 AND {column} = $1
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(subject_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let run = map_run_row(&row).map_err(failed("AIRun"))?;
        let run_uuid = parse_uuid("investigationId", &run.id)?;
        let evidence = self.load_investigation_evidence(run_uuid).await?;
        Ok(Some(investigation_from_run(&run, evidence)))
    }

    async fn append_investigation_evidence(
        &self,
        investigation_id: &str,
        project_id: &str,
        evidence: Value,
    ) -> Result<AiRunEventRecord, DbError> {
        self.append_run_event(AppendRunEventInput {
            id: None,
            project_id: project_id.to_string(),
            ai_run_id: investigation_id.to_string(),
            user_id: None,
            sequence: None,
            event_type: "Evidence".to_string(),
            tool_name: None,
            tool_arguments: None,
            result_summary: Some(evidence.clone()),
            citation_id: None,
            content_payload: Some(evidence),
        })
        .await
    }

    async fn list_investigation_evidence(
        &self,
        investigation_id: &str,
    ) -> Result<Option<Vec<Value>>, DbError> {
        let Some(run_uuid) = parse_lookup_uuid(investigation_id) else {
            return Ok(None);
        };
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "AIRun"
                   WHERE "_id" = $1
                     AND "runType" = 'Investigation'
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(run_uuid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        if !exists {
            return Ok(None);
        }
        let evidence = self.load_investigation_evidence(run_uuid).await?;
        Ok(Some(evidence))
    }

    async fn record_investigation_verdict(
        &self,
        investigation_id: &str,
        verdict: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        let run_uuid = parse_uuid("investigationId", investigation_id)?;
        let user_uuid = parse_opt_uuid("humanVerdictByUserId", user_id)?;
        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "humanVerdict" = $1,
                   "humanVerdictAt" = CURRENT_TIMESTAMP,
                   "humanVerdictByUserId" = COALESCE($2, "humanVerdictByUserId"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $3
                 AND "runType" = 'Investigation'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(truncate_chars(verdict, 100))
        .bind(user_uuid)
        .bind(run_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_remediation_suggestion(
        &self,
        suggestion: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError> {
        let id = parse_uuid("suggestionId", &suggestion.id)?;
        let project_id = parse_uuid("projectId", &suggestion.project_id)?;
        let incident_id = parse_opt_uuid("incidentId", suggestion.incident_id.as_deref())?;
        let alert_id = parse_opt_uuid("alertId", suggestion.alert_id.as_deref())?;
        let runbook_id = parse_opt_uuid("runbookId", suggestion.runbook_id.as_deref())?;
        let ai_run_id = parse_opt_uuid("aiRunId", suggestion.ai_run_id.as_deref())?;
        let approved_by = parse_opt_uuid(
            "approvedByUserId",
            suggestion.approved_by_user_id.as_deref(),
        )?;
        let dismissed_by = parse_opt_uuid(
            "dismissedByUserId",
            suggestion.dismissed_by_user_id.as_deref(),
        )?;
        let saved_runbook_id = parse_opt_uuid(
            "savedAsRunbookId",
            suggestion.saved_as_runbook_id.as_deref(),
        )?;

        let sql = format!(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "incidentId", "alertId",
                   "ruleNameSnapshot", "runbookId", "runbookNameSnapshot",
                   "status", "executionMode", "suggestionType", "rationaleMarkdown",
                   "aiRunId", "commandPlan", "mcpToolCallPlan",
                   "approvedByUserId", "approvedAt", "dismissedByUserId", "dismissedAt",
                   "savedAsRunbookId"
               )
               VALUES (
                   $1, 1, $2, $3, $4,
                   $5, $6, $7,
                   $8, $9, $10, $11,
                   $12, $13, $14,
                   $15, $16, $17, $18,
                   $19
               )
               RETURNING {SUGGESTION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(incident_id)
            .bind(alert_id)
            .bind(
                suggestion
                    .rule_name_snapshot
                    .as_deref()
                    .map(|s| truncate_chars(s, 100)),
            )
            .bind(runbook_id)
            .bind(
                suggestion
                    .runbook_name_snapshot
                    .as_deref()
                    .map(|s| truncate_chars(s, 100)),
            )
            .bind(truncate_chars(&suggestion.status, 100))
            .bind(truncate_chars(&suggestion.execution_mode, 100))
            .bind(truncate_chars(&suggestion.suggestion_type, 100))
            .bind(suggestion.rationale_markdown)
            .bind(ai_run_id)
            .bind(suggestion.command_plan)
            .bind(suggestion.mcp_tool_call_plan)
            .bind(approved_by)
            .bind(suggestion.approved_at)
            .bind(dismissed_by)
            .bind(suggestion.dismissed_at)
            .bind(saved_runbook_id)
            .fetch_one(&self.pool)
            .await
            .map_err(failed("AutoRemediationSuggestion"))?;

        map_suggestion_row(&row).map_err(failed("AutoRemediationSuggestion"))
    }

    async fn upsert_remediation_suggestion(
        &self,
        suggestion: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError> {
        let id = parse_uuid("suggestionId", &suggestion.id)?;
        let project_id = parse_uuid("projectId", &suggestion.project_id)?;
        let incident_id = parse_opt_uuid("incidentId", suggestion.incident_id.as_deref())?;
        let alert_id = parse_opt_uuid("alertId", suggestion.alert_id.as_deref())?;
        let runbook_id = parse_opt_uuid("runbookId", suggestion.runbook_id.as_deref())?;
        let ai_run_id = parse_opt_uuid("aiRunId", suggestion.ai_run_id.as_deref())?;
        let approved_by = parse_opt_uuid(
            "approvedByUserId",
            suggestion.approved_by_user_id.as_deref(),
        )?;
        let dismissed_by = parse_opt_uuid(
            "dismissedByUserId",
            suggestion.dismissed_by_user_id.as_deref(),
        )?;
        let saved_runbook_id = parse_opt_uuid(
            "savedAsRunbookId",
            suggestion.saved_as_runbook_id.as_deref(),
        )?;

        let sql = format!(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "incidentId", "alertId",
                   "ruleNameSnapshot", "runbookId", "runbookNameSnapshot",
                   "status", "executionMode", "suggestionType", "rationaleMarkdown",
                   "aiRunId", "commandPlan", "mcpToolCallPlan",
                   "approvedByUserId", "approvedAt", "dismissedByUserId", "dismissedAt",
                   "savedAsRunbookId"
               )
               VALUES (
                   $1, 1, $2, $3, $4,
                   $5, $6, $7,
                   $8, $9, $10, $11,
                   $12, $13, $14,
                   $15, $16, $17, $18,
                   $19
               )
               ON CONFLICT ("_id") DO UPDATE SET
                   "status" = EXCLUDED."status",
                   "suggestionType" = EXCLUDED."suggestionType",
                   "rationaleMarkdown" = COALESCE(EXCLUDED."rationaleMarkdown", "AutoRemediationSuggestion"."rationaleMarkdown"),
                   "commandPlan" = COALESCE(EXCLUDED."commandPlan", "AutoRemediationSuggestion"."commandPlan"),
                   "mcpToolCallPlan" = COALESCE(EXCLUDED."mcpToolCallPlan", "AutoRemediationSuggestion"."mcpToolCallPlan"),
                   "approvedByUserId" = COALESCE(EXCLUDED."approvedByUserId", "AutoRemediationSuggestion"."approvedByUserId"),
                   "approvedAt" = COALESCE(EXCLUDED."approvedAt", "AutoRemediationSuggestion"."approvedAt"),
                   "dismissedByUserId" = COALESCE(EXCLUDED."dismissedByUserId", "AutoRemediationSuggestion"."dismissedByUserId"),
                   "dismissedAt" = COALESCE(EXCLUDED."dismissedAt", "AutoRemediationSuggestion"."dismissedAt"),
                   "savedAsRunbookId" = COALESCE(EXCLUDED."savedAsRunbookId", "AutoRemediationSuggestion"."savedAsRunbookId"),
                   "version" = "AutoRemediationSuggestion"."version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "AutoRemediationSuggestion"."deletedAt" IS NULL
               RETURNING {SUGGESTION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(incident_id)
            .bind(alert_id)
            .bind(
                suggestion
                    .rule_name_snapshot
                    .as_deref()
                    .map(|s| truncate_chars(s, 100)),
            )
            .bind(runbook_id)
            .bind(
                suggestion
                    .runbook_name_snapshot
                    .as_deref()
                    .map(|s| truncate_chars(s, 100)),
            )
            .bind(truncate_chars(&suggestion.status, 100))
            .bind(truncate_chars(&suggestion.execution_mode, 100))
            .bind(truncate_chars(&suggestion.suggestion_type, 100))
            .bind(suggestion.rationale_markdown)
            .bind(ai_run_id)
            .bind(suggestion.command_plan)
            .bind(suggestion.mcp_tool_call_plan)
            .bind(approved_by)
            .bind(suggestion.approved_at)
            .bind(dismissed_by)
            .bind(suggestion.dismissed_at)
            .bind(saved_runbook_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AutoRemediationSuggestion"))?;

        let Some(row) = row else {
            return Err(DbError::NotFound(format!(
                "AutoRemediationSuggestion '{id}' has been deleted."
            )));
        };
        map_suggestion_row(&row).map_err(failed("AutoRemediationSuggestion"))
    }

    async fn get_remediation_suggestion(
        &self,
        suggestion_id: &str,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError> {
        let Some(id) = parse_lookup_uuid(suggestion_id) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {SUGGESTION_COLUMNS}
               FROM "AutoRemediationSuggestion"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AutoRemediationSuggestion"))?;
        row.as_ref()
            .map(map_suggestion_row)
            .transpose()
            .map_err(failed("AutoRemediationSuggestion"))
    }

    async fn update_remediation_suggestion(
        &self,
        suggestion_id: &str,
        update: AutoRemediationSuggestionUpdate,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError> {
        let id = parse_uuid("suggestionId", suggestion_id)?;
        let approved_by =
            parse_opt_uuid("approvedByUserId", update.approved_by_user_id.as_deref())?;
        let dismissed_by =
            parse_opt_uuid("dismissedByUserId", update.dismissed_by_user_id.as_deref())?;
        let saved_runbook_id =
            parse_opt_uuid("savedAsRunbookId", update.saved_as_runbook_id.as_deref())?;
        let sql = format!(
            r#"UPDATE "AutoRemediationSuggestion"
               SET "status" = COALESCE($1, "status"),
                   "rationaleMarkdown" = COALESCE($2, "rationaleMarkdown"),
                   "commandPlan" = COALESCE($3, "commandPlan"),
                   "mcpToolCallPlan" = COALESCE($4, "mcpToolCallPlan"),
                   "approvedByUserId" = COALESCE($5, "approvedByUserId"),
                   "approvedAt" = COALESCE($6, "approvedAt"),
                   "dismissedByUserId" = COALESCE($7, "dismissedByUserId"),
                   "dismissedAt" = COALESCE($8, "dismissedAt"),
                   "savedAsRunbookId" = COALESCE($9, "savedAsRunbookId"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $10
                 AND "deletedAt" IS NULL
               RETURNING {SUGGESTION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(update.status.as_deref().map(|s| truncate_chars(s, 100)))
            .bind(update.rationale_markdown)
            .bind(update.command_plan)
            .bind(update.mcp_tool_call_plan)
            .bind(approved_by)
            .bind(update.approved_at)
            .bind(dismissed_by)
            .bind(update.dismissed_at)
            .bind(saved_runbook_id)
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AutoRemediationSuggestion"))?;

        row.as_ref()
            .map(map_suggestion_row)
            .transpose()
            .map_err(failed("AutoRemediationSuggestion"))
    }

    async fn create_remediation_decision(
        &self,
        decision: AutoRemediationDecisionRecord,
    ) -> Result<AutoRemediationDecisionRecord, DbError> {
        let id = parse_uuid("decisionId", &decision.id)?;
        let project_id = parse_uuid("projectId", &decision.project_id)?;
        let incident_id = parse_opt_uuid("incidentId", decision.incident_id.as_deref())?;
        let alert_id = parse_opt_uuid("alertId", decision.alert_id.as_deref())?;
        let row = sqlx::query(
            r#"INSERT INTO "AutoRemediationDecision" (
                   "_id", "version", "projectId", "incidentId", "alertId", "stage", "entries"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6)
               RETURNING "_id", "projectId", "incidentId", "alertId", "stage", "entries",
                         "createdAt", "updatedAt""#,
        )
        .bind(id)
        .bind(project_id)
        .bind(incident_id)
        .bind(alert_id)
        .bind(truncate_chars(&decision.stage, 100))
        .bind(decision.entries)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AutoRemediationDecision"))?;

        map_decision_row(&row).map_err(failed("AutoRemediationDecision"))
    }

    async fn get_remediation_decision(
        &self,
        decision_id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        let Some(id) = parse_lookup_uuid(decision_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "incidentId", "alertId", "stage", "entries",
                      "createdAt", "updatedAt"
               FROM "AutoRemediationDecision"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AutoRemediationDecision"))?;
        row.as_ref()
            .map(map_decision_row)
            .transpose()
            .map_err(failed("AutoRemediationDecision"))
    }

    async fn find_latest_remediation_decision_for_subject(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        let Some(subject_uuid) = parse_lookup_uuid(subject_id) else {
            return Ok(None);
        };
        let column = match subject_kind {
            "incident" => r#""incidentId""#,
            "alert" => r#""alertId""#,
            _ => return Ok(None),
        };
        let sql = format!(
            r#"SELECT "_id", "projectId", "incidentId", "alertId", "stage", "entries",
                      "createdAt", "updatedAt"
               FROM "AutoRemediationDecision"
               WHERE {column} = $1
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(subject_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AutoRemediationDecision"))?;
        row.as_ref()
            .map(map_decision_row)
            .transpose()
            .map_err(failed("AutoRemediationDecision"))
    }

    async fn update_remediation_decision(
        &self,
        decision_id: &str,
        stage: &str,
        entries: Option<Value>,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError> {
        let id = parse_uuid("decisionId", decision_id)?;
        let row = sqlx::query(
            r#"UPDATE "AutoRemediationDecision"
               SET "stage" = $1,
                   "entries" = COALESCE($2, "entries"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $3
                 AND "deletedAt" IS NULL
               RETURNING "_id", "projectId", "incidentId", "alertId", "stage", "entries",
                         "createdAt", "updatedAt""#,
        )
        .bind(truncate_chars(stage, 100))
        .bind(entries)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AutoRemediationDecision"))?;
        row.as_ref()
            .map(map_decision_row)
            .transpose()
            .map_err(failed("AutoRemediationDecision"))
    }

    async fn try_settle_remediation_decision(
        &self,
        decision_id: &str,
        project_id: &str,
        entries: Option<Value>,
    ) -> Result<bool, DbError> {
        let id = parse_uuid("decisionId", decision_id)?;
        let project_uuid = parse_uuid("projectId", project_id)?;
        let res = sqlx::query(
            r#"UPDATE "AutoRemediationDecision"
               SET "stage" = 'Evaluated',
                   "entries" = COALESCE($1, "entries"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "projectId" = $3
                 AND "stage" = 'WaitingForInvestigation'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(entries)
        .bind(id)
        .bind(project_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AutoRemediationDecision"))?;
        Ok(res.rows_affected() == 1)
    }

    async fn create_code_fix_task(
        &self,
        task: CodeFixTaskRecord,
    ) -> Result<CodeFixTaskRecord, DbError> {
        let id = parse_uuid("taskId", &task.id)?;
        let project_id = parse_uuid("projectId", &task.project_id)?;
        let source_uuid = match task.source_id.as_deref() {
            Some(s) if !s.trim().is_empty() => Some(parse_uuid("sourceId", s)?),
            _ => None,
        };
        let (exception_id, incident_id) = if task.task_type == "FixException" {
            (source_uuid, None)
        } else {
            (None, source_uuid)
        };
        let task_context = task.source_id.as_ref().map(|s| json!({ "sourceId": s }));
        let task_outcome = task
            .pull_request_url
            .as_ref()
            .map(|url| json!({ "pullRequestUrl": url }));

        let row = sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "version", "projectId", "runType", "status",
                   "codeFixTaskType", "triggeredByTelemetryExceptionId",
                   "triggeredByIncidentId", "taskContext", "taskOutcome"
               )
               VALUES ($1, 1, $2, 'CodeFix', $3, $4, $5, $6, $7, $8)
               RETURNING "_id", "projectId", "codeFixTaskType", "status",
                         "triggeredByTelemetryExceptionId", "triggeredByIncidentId",
                         "taskContext", "taskOutcome""#,
        )
        .bind(id)
        .bind(project_id)
        .bind(truncate_chars(&task.status, 100))
        .bind(truncate_chars(&task.task_type, 100))
        .bind(exception_id)
        .bind(incident_id)
        .bind(task_context)
        .bind(task_outcome)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIRun"))?;

        code_fix_task_from_row(&row).map_err(failed("AIRun"))
    }

    async fn get_code_fix_task(&self, task_id: &str) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let Some(id) = parse_lookup_uuid(task_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "codeFixTaskType", "status",
                      "triggeredByTelemetryExceptionId", "triggeredByIncidentId",
                      "taskContext", "taskOutcome"
               FROM "AIRun"
               WHERE "_id" = $1
                 AND "runType" = 'CodeFix'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        row.as_ref()
            .map(code_fix_task_from_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    async fn find_code_fix_task_by_source_id(
        &self,
        source_id: &str,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let source_uuid = parse_lookup_uuid(source_id);
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "codeFixTaskType", "status",
                      "triggeredByTelemetryExceptionId", "triggeredByIncidentId",
                      "taskContext", "taskOutcome"
               FROM "AIRun"
               WHERE "runType" = 'CodeFix'
                 AND "deletedAt" IS NULL
                 AND (
                     ($1::uuid IS NOT NULL AND ("triggeredByTelemetryExceptionId" = $1 OR "triggeredByIncidentId" = $1))
                     OR "taskContext"->>'sourceId' = $2
                 )
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(source_uuid)
        .bind(source_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        row.as_ref()
            .map(code_fix_task_from_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    async fn get_pending_code_fix_task(
        &self,
        project_id: Option<&str>,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let project_uuid = match project_id {
            Some(pid) => match parse_lookup_uuid(pid) {
                Some(u) => Some(u),
                None => return Ok(None),
            },
            None => None,
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "codeFixTaskType", "status",
                      "triggeredByTelemetryExceptionId", "triggeredByIncidentId",
                      "taskContext", "taskOutcome"
               FROM "AIRun"
               WHERE "runType" = 'CodeFix'
                 AND "status" = 'Queued'
                 AND "deletedAt" IS NULL
                 AND ($1::uuid IS NULL OR "projectId" = $1)
               ORDER BY "createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        row.as_ref()
            .map(code_fix_task_from_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    async fn count_claimable_code_fix_runs(
        &self,
        claimer: &CodeFixClaimer,
    ) -> Result<u64, DbError> {
        let Some(claim) = ClaimCondition::of(claimer) else {
            return Ok(0);
        };
        let sql = format!(
            r#"SELECT COUNT(*) FROM "AIRun" AS "run" {CLAIM_REPOSITORY_JOIN} WHERE {}"#,
            claim.condition
        );
        let row = claim
            .bind(sqlx::query(sqlx::AssertSqlSafe(sql.as_str())))
            .fetch_one(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        let count: i64 = row.try_get(0).map_err(failed("AIRun"))?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    async fn repository_runner_decision(
        &self,
        repository_id: &str,
    ) -> Result<Option<RepositoryRunnerDecision>, DbError> {
        let Some(repository_id) = parse_lookup_uuid(repository_id) else {
            return Ok(None);
        };
        // Built from this file's constants and a placeholder; the values are bound.
        let sql = format!(
            r#"SELECT "repository"."runnerId",
                      "repository"."isGlobalRunnerPicked",
                      (SELECT "defaultRunner"."_id" FROM "Runner" AS "defaultRunner"
                       WHERE "defaultRunner"."projectId" = "repository"."projectId"
                         AND {}
                       ORDER BY "defaultRunner"."createdAt" ASC
                       LIMIT 1) AS "defaultRunnerId",
                      COALESCE("project"."useGlobalRunners", false) AS "useGlobalRunners"
               FROM "CodeRepository" AS "repository"
               LEFT JOIN "Project" AS "project"
                 ON "project"."_id" = "repository"."projectId" AND "project"."deletedAt" IS NULL
               WHERE "repository"."_id" = $1 AND "repository"."deletedAt" IS NULL"#,
            project_default_runner_is("$2")
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(repository_id)
            .bind(KUBERNETES_AGENT_RUNNER_NAME_PATTERN)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("CodeRepository"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let runner_id: Option<Uuid> = row.try_get("runnerId").map_err(failed("CodeRepository"))?;
        let is_global_runner_picked: Option<bool> = row
            .try_get("isGlobalRunnerPicked")
            .map_err(failed("CodeRepository"))?;
        let default_runner_id: Option<Uuid> = row
            .try_get("defaultRunnerId")
            .map_err(failed("CodeRepository"))?;
        let uses_global_runners: bool = row
            .try_get("useGlobalRunners")
            .map_err(failed("CodeRepository"))?;
        Ok(Some(RepositoryRunnerDecision::decide(
            runner_id.map(|id| id.to_string()),
            is_global_runner_picked,
            default_runner_id.map(|id| id.to_string()),
            uses_global_runners,
        )))
    }

    async fn claim_next_code_fix_run(
        &self,
        claimer: &CodeFixClaimer,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let Some(claim) = ClaimCondition::of(claimer) else {
            return Ok(None);
        };
        let worker = claimer.worker_id.as_deref().and_then(parse_lookup_uuid);
        // The oldest run the worker may take, locked so a worker asking at the same moment
        // passes over it: each run starts once.
        let worker_parameter = claim.parameters.len() + 1;
        let sql = format!(
            r#"WITH candidate AS (
                   SELECT "run"."_id"
                   FROM "AIRun" AS "run" {CLAIM_REPOSITORY_JOIN}
                   WHERE {}
                   ORDER BY "run"."createdAt" ASC
                   FOR UPDATE OF "run" SKIP LOCKED
                   LIMIT 1
               )
               UPDATE "AIRun" AS r
               SET "status" = 'Running',
                   "startedAt" = CURRENT_TIMESTAMP,
                   "lastHeartbeatAt" = CURRENT_TIMESTAMP,
                   "aiAgentId" = COALESCE(${}::uuid, r."aiAgentId"),
                   "attemptCount" = r."attemptCount" + 1,
                   "nextAttemptAt" = NULL,
                   "version" = r."version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               FROM candidate
               WHERE r."_id" = candidate."_id" AND r."status" = 'Queued'
               RETURNING r."_id", r."projectId", r."codeFixTaskType", r."status",
                         r."triggeredByTelemetryExceptionId", r."triggeredByIncidentId",
                         r."taskContext", r."taskOutcome""#,
            claim.condition, worker_parameter
        );
        let row = claim
            .bind(sqlx::query(sqlx::AssertSqlSafe(sql.as_str())))
            .bind(worker)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIRun"))?;
        row.as_ref()
            .map(code_fix_task_from_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    async fn update_code_fix_task_status(
        &self,
        task_id: &str,
        status: &str,
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        self.update_code_fix_task_outcome(task_id, status, None, &[])
            .await
    }

    async fn update_code_fix_task_outcome(
        &self,
        task_id: &str,
        status: &str,
        status_message: Option<&str>,
        pull_request_urls: &[String],
    ) -> Result<Option<CodeFixTaskRecord>, DbError> {
        let id = parse_uuid("taskId", task_id)?;
        let effective_status = if status.eq_ignore_ascii_case("InProgress") {
            "Running"
        } else {
            status
        };
        let is_terminal = matches!(
            effective_status,
            "Completed" | "NoFixFound" | "Error" | "Failed" | "Cancelled"
        );
        let error_msg: Option<String> = if matches!(effective_status, "Error" | "Failed") {
            status_message
                .map(str::trim)
                .filter(|m| !m.is_empty())
                .map(|m| truncate_chars(m, 500))
        } else {
            None
        };
        let mut patch = serde_json::Map::new();
        if let Some(msg) = status_message.map(str::trim).filter(|m| !m.is_empty()) {
            patch.insert("statusMessage".to_string(), json!(msg));
        }
        if !pull_request_urls.is_empty() {
            patch.insert("pullRequestUrls".to_string(), json!(pull_request_urls));
            if let Some(first) = pull_request_urls.first() {
                patch.insert("pullRequestUrl".to_string(), json!(first));
            }
        }
        let outcome_patch = if patch.is_empty() {
            None
        } else {
            Some(Value::Object(patch))
        };
        let row = sqlx::query(
            r#"UPDATE "AIRun"
               SET "status" = $1,
                   "lastHeartbeatAt" = CURRENT_TIMESTAMP,
                   "completedAt" = CASE WHEN $2 THEN COALESCE("completedAt", CURRENT_TIMESTAMP) ELSE "completedAt" END,
                   "errorMessage" = COALESCE($3, "errorMessage"),
                   "taskOutcome" = CASE
                       WHEN $4::jsonb IS NOT NULL THEN COALESCE("taskOutcome", '{}'::jsonb) || $4::jsonb
                       ELSE "taskOutcome"
                   END,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $5
                 AND "runType" = 'CodeFix'
                 AND "deletedAt" IS NULL
               RETURNING "_id", "projectId", "codeFixTaskType", "status",
                         "triggeredByTelemetryExceptionId", "triggeredByIncidentId",
                         "taskContext", "taskOutcome""#,
        )
        .bind(truncate_chars(effective_status, 100))
        .bind(is_terminal)
        .bind(error_msg)
        .bind(outcome_patch)
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        row.as_ref()
            .map(code_fix_task_from_row)
            .transpose()
            .map_err(failed("AIRun"))
    }

    async fn touch_run_heartbeat(&self, run_id: &str, at: DateTime<Utc>) -> Result<bool, DbError> {
        let id = parse_uuid("runId", run_id)?;
        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "lastHeartbeatAt" = $1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(at)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn link_run_to_repository(
        &self,
        run_id: &str,
        code_repository_id: &str,
    ) -> Result<bool, DbError> {
        let run_uuid = parse_uuid("runId", run_id)?;
        let repo_uuid = parse_uuid("codeRepositoryId", code_repository_id)?;
        let res = sqlx::query(
            r#"UPDATE "AIRun"
               SET "codeRepositoryId" = COALESCE("codeRepositoryId", $1),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(repo_uuid)
        .bind(run_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("AIRun"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn get_telemetry_exception_details(
        &self,
        exception_id: &str,
    ) -> Result<Option<CodeFixExceptionDetails>, DbError> {
        let Some(id) = parse_lookup_uuid(exception_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT e."_id", e."projectId", e."message", e."stackTrace",
                      e."exceptionType", e."fingerprint", e."aiClassification",
                      s."_id" AS "serviceId", s."name" AS "serviceName",
                      s."serviceLanguage", s."repositoryUrl"
               FROM "TelemetryException" e
               LEFT JOIN "Service" s
                 ON s."_id" = e."primaryEntityId" AND s."deletedAt" IS NULL
               WHERE e."_id" = $1
                 AND e."deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("TelemetryException"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let exc_id: Uuid = row.try_get("_id").map_err(failed("TelemetryException"))?;
        let project_id: Uuid = row
            .try_get("projectId")
            .map_err(failed("TelemetryException"))?;
        Ok(Some(CodeFixExceptionDetails {
            id: exc_id.to_string(),
            project_id: project_id.to_string(),
            message: row
                .try_get::<Option<String>, _>("message")
                .map_err(failed("TelemetryException"))?
                .unwrap_or_default(),
            stack_trace: row
                .try_get::<Option<String>, _>("stackTrace")
                .map_err(failed("TelemetryException"))?
                .unwrap_or_default(),
            exception_type: row
                .try_get::<Option<String>, _>("exceptionType")
                .map_err(failed("TelemetryException"))?
                .unwrap_or_default(),
            fingerprint: row
                .try_get("fingerprint")
                .map_err(failed("TelemetryException"))?,
            ai_classification: row
                .try_get("aiClassification")
                .map_err(failed("TelemetryException"))?,
            service_id: opt_uuid_str(
                row.try_get("serviceId")
                    .map_err(failed("TelemetryException"))?,
            ),
            service_name: row
                .try_get("serviceName")
                .map_err(failed("TelemetryException"))?,
            service_language: row
                .try_get("serviceLanguage")
                .map_err(failed("TelemetryException"))?,
            service_repository_url: row
                .try_get("repositoryUrl")
                .map_err(failed("TelemetryException"))?,
        }))
    }

    async fn list_project_code_repositories(
        &self,
        project_id: &str,
    ) -> Result<Vec<CodeFixRepositoryRecord>, DbError> {
        let Some(pid) = parse_lookup_uuid(project_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT r."_id", r."projectId", r."name", r."repositoryHostedAt",
                      r."organizationName", r."repositoryName", r."repositoryUrl",
                      r."mainBranchName", r."setupCommand", r."buildCommand",
                      r."testCommand", r."maxOpenFixPullRequests",
                      r."gitHubAppInstallationId", r."gitLabProjectId",
                      r."secretToken",
                      c."provider" AS "connProvider",
                      c."hostUrl" AS "connHostUrl",
                      c."credentials" AS "connCredentials"
               FROM "CodeRepository" r
               LEFT JOIN "CodeRepositoryConnection" c
                 ON c."_id" = r."codeRepositoryConnectionId" AND c."deletedAt" IS NULL
               WHERE r."projectId" = $1
                 AND r."deletedAt" IS NULL
               ORDER BY r."createdAt" ASC"#,
        )
        .bind(pid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("CodeRepository"))?;
        rows.iter()
            .map(|row| self.map_code_repository_row(row))
            .collect()
    }

    async fn get_code_repository(
        &self,
        code_repository_id: &str,
    ) -> Result<Option<CodeFixRepositoryRecord>, DbError> {
        let Some(id) = parse_lookup_uuid(code_repository_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT r."_id", r."projectId", r."name", r."repositoryHostedAt",
                      r."organizationName", r."repositoryName", r."repositoryUrl",
                      r."mainBranchName", r."setupCommand", r."buildCommand",
                      r."testCommand", r."maxOpenFixPullRequests",
                      r."gitHubAppInstallationId", r."gitLabProjectId",
                      r."secretToken",
                      c."provider" AS "connProvider",
                      c."hostUrl" AS "connHostUrl",
                      c."credentials" AS "connCredentials"
               FROM "CodeRepository" r
               LEFT JOIN "CodeRepositoryConnection" c
                 ON c."_id" = r."codeRepositoryConnectionId" AND c."deletedAt" IS NULL
               WHERE r."_id" = $1
                 AND r."deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("CodeRepository"))?;
        row.as_ref()
            .map(|r| self.map_code_repository_row(r))
            .transpose()
    }

    async fn record_pull_request(
        &self,
        pr: PullRequestRecord,
    ) -> Result<PullRequestRecord, DbError> {
        let ids = PullRequestIds::of(&pr)?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(failed("AIAgentTaskPullRequest"))?;
        let saved = insert_pull_request_row(&mut tx, &pr, &ids).await?;
        note_pull_request_on_run(&mut tx, &saved, &ids).await?;
        tx.commit()
            .await
            .map_err(failed("AIAgentTaskPullRequest"))?;
        Ok(saved)
    }

    async fn record_opened_pull_request(
        &self,
        pr: PullRequestRecord,
    ) -> Result<(PullRequestRecord, bool), DbError> {
        let ids = PullRequestIds::of(&pr)?;
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(failed("AIAgentTaskPullRequest"))?;
        if let Some(run_id) = ids.ai_run_id {
            // One recording of a run's pull requests at a time (Node's run lock), so a pull
            // request asked for twice at once is recorded once.
            sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
                .bind(format!("ai-pr-record:{run_id}"))
                .execute(&mut *tx)
                .await
                .map_err(failed("AIAgentTaskPullRequest"))?;
            if let (Some(repository_id), Some(number)) =
                (ids.code_repository_id, pr.pull_request_number)
            {
                let sql = format!(
                    r#"SELECT {PR_COLUMNS}
                       FROM "AIAgentTaskPullRequest"
                       WHERE "aiRunId" = $1
                         AND "codeRepositoryId" = $2
                         AND "pullRequestNumber" = $3
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC
                       LIMIT 1"#
                );
                let recorded = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(run_id)
                    .bind(repository_id)
                    .bind(number)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(failed("AIAgentTaskPullRequest"))?;
                if let Some(row) = recorded {
                    let recorded = map_pr_row(&row).map_err(failed("AIAgentTaskPullRequest"))?;
                    tx.commit()
                        .await
                        .map_err(failed("AIAgentTaskPullRequest"))?;
                    return Ok((recorded, false));
                }
            }
        }
        let saved = insert_pull_request_row(&mut tx, &pr, &ids).await?;
        note_pull_request_on_run(&mut tx, &saved, &ids).await?;
        tx.commit()
            .await
            .map_err(failed("AIAgentTaskPullRequest"))?;
        Ok((saved, true))
    }

    async fn find_recorded_pull_request(
        &self,
        ai_run_id: &str,
        code_repository_id: &str,
    ) -> Result<Option<PullRequestRecord>, DbError> {
        let (Some(run_id), Some(repository_id)) = (
            parse_lookup_uuid(ai_run_id),
            parse_lookup_uuid(code_repository_id),
        ) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {PR_COLUMNS}
               FROM "AIAgentTaskPullRequest"
               WHERE "aiRunId" = $1
                 AND "codeRepositoryId" = $2
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC
               LIMIT 1"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(run_id)
            .bind(repository_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIAgentTaskPullRequest"))?;
        row.as_ref()
            .map(map_pr_row)
            .transpose()
            .map_err(failed("AIAgentTaskPullRequest"))
    }

    async fn project_github_installation_id(
        &self,
        project_id: &str,
    ) -> Result<Option<String>, DbError> {
        let Some(id) = parse_lookup_uuid(project_id) else {
            return Ok(None);
        };
        let installation: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "gitHubAppInstallationId"
               FROM "Project"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("Project"))?;
        Ok(installation.flatten().filter(|id| !id.is_empty()))
    }

    async fn update_pull_request_state(
        &self,
        pull_request_record_id: &str,
        state: &str,
    ) -> Result<bool, DbError> {
        let id = parse_uuid("pullRequestRecordId", pull_request_record_id)?;
        let safe_state = truncate_chars(state, 100);
        let is_merged = safe_state.eq_ignore_ascii_case("merged");
        let res = sqlx::query(
            r#"UPDATE "AIAgentTaskPullRequest"
               SET "pullRequestState" = $1,
                   "mergedAt" = CASE WHEN $2 THEN COALESCE("mergedAt", CURRENT_TIMESTAMP) ELSE "mergedAt" END,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(safe_state)
        .bind(is_merged)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(failed("AIAgentTaskPullRequest"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn count_open_pull_requests_for_repo(
        &self,
        project_id: Option<&str>,
        repo_org: &str,
        repo_name: &str,
    ) -> Result<usize, DbError> {
        let project_uuid = match project_id {
            Some(pid) => match parse_lookup_uuid(pid) {
                Some(u) => Some(u),
                None => return Ok(0),
            },
            None => None,
        };
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*)
               FROM "AIAgentTaskPullRequest"
               WHERE "pullRequestState" = 'open'
                 AND "repoOrganizationName" = $1
                 AND "repoName" = $2
                 AND ($3::uuid IS NULL OR "projectId" = $3)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(repo_org)
        .bind(repo_name)
        .bind(project_uuid)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("AIAgentTaskPullRequest"))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    async fn get_ai_agent(&self, ai_agent_id: &str) -> Result<Option<AiAgentRecord>, DbError> {
        let Ok(id) = Uuid::parse_str(ai_agent_id.trim()) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "isGlobalAIAgent", "key"
               FROM "AIAgent"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("AIAgent"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.try_get("_id").map_err(failed("AIAgent"))?;
        let project_id: Option<Uuid> = row.try_get("projectId").map_err(failed("AIAgent"))?;
        let is_global_ai_agent: bool = row.try_get("isGlobalAIAgent").map_err(failed("AIAgent"))?;
        let key: String = row.try_get("key").map_err(failed("AIAgent"))?;
        Ok(Some(AiAgentRecord {
            id: id.to_string(),
            project_id: project_id.map(|u| u.to_string()),
            is_global_ai_agent,
            source: CodeFixAgentSource::AIAgent,
            key: self.decrypt_if_encrypted(key),
        }))
    }

    async fn get_runner_for_code_fix(
        &self,
        runner_id: &str,
    ) -> Result<Option<AiAgentRecord>, DbError> {
        let Ok(id) = Uuid::parse_str(runner_id.trim()) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT r."_id", r."projectId", r."isGlobalRunner", r."isProjectDefault",
                      r."canRunCodeFixes", r."takesCodeFixes", r."name", r."hostInfo", r."key"
               FROM "Runner" r
               WHERE r."_id" = $1
                 AND r."deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("Runner"))?;
        let Some(row) = row else {
            return Ok(None);
        };
        let name: String = row.try_get("name").map_err(failed("Runner"))?;
        let host_info: Option<Value> = row.try_get("hostInfo").map_err(failed("Runner"))?;
        if is_kubernetes_agent_runner_row(&name, host_info.as_ref()) {
            return Ok(None);
        }
        let can_run_code_fixes: bool = row.try_get("canRunCodeFixes").map_err(failed("Runner"))?;
        let takes_code_fixes: Option<bool> =
            row.try_get("takesCodeFixes").map_err(failed("Runner"))?;
        if !can_run_code_fixes || takes_code_fixes == Some(false) {
            return Ok(None);
        }
        let project_id: Option<Uuid> = row.try_get("projectId").map_err(failed("Runner"))?;
        let is_global_runner: bool = row.try_get("isGlobalRunner").map_err(failed("Runner"))?;
        let is_project_default: bool = row.try_get("isProjectDefault").map_err(failed("Runner"))?;
        let key: String = row.try_get("key").map_err(failed("Runner"))?;

        if is_global_runner && project_id.is_none() {
            return Ok(Some(AiAgentRecord {
                id: id.to_string(),
                project_id: None,
                is_global_ai_agent: true,
                source: CodeFixAgentSource::Runner,
                key: self.decrypt_if_encrypted(key),
            }));
        }

        let Some(pid) = project_id else {
            return Ok(None);
        };

        // Project Runner must be assigned to at least one non-deleted repository
        // (or be the project's default Runner with a non-global unpinned repository).
        let works_in_repo: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1
                   FROM "CodeRepository"
                   WHERE "projectId" = $1
                     AND "deletedAt" IS NULL
                     AND (
                         "runnerId" = $2
                         OR ($3 AND "runnerId" IS NULL AND COALESCE("isGlobalRunnerPicked", false) = false)
                     )
               )"#,
        )
        .bind(pid)
        .bind(id)
        .bind(is_project_default)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("CodeRepository"))?;

        if !works_in_repo {
            return Ok(None);
        }

        Ok(Some(AiAgentRecord {
            id: id.to_string(),
            project_id: Some(pid.to_string()),
            is_global_ai_agent: false,
            source: CodeFixAgentSource::Runner,
            key: self.decrypt_if_encrypted(key),
        }))
    }

    async fn heartbeat_ai_agent(
        &self,
        ai_agent_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        let id = parse_uuid("aiAgentId", ai_agent_id)?;
        let res = sqlx::query(
            r#"UPDATE "AIAgent"
               SET "lastAlive" = $1,
                   "connectionStatus" = 'connected',
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(at)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(failed("AIAgent"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn heartbeat_runner(&self, runner_id: &str, at: DateTime<Utc>) -> Result<bool, DbError> {
        let id = parse_uuid("runnerId", runner_id)?;
        let res = sqlx::query(
            r#"UPDATE "Runner"
               SET "lastAlive" = $1,
                   "connectionStatus" = 'connected',
                   "markedOfflineAt" = NULL,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(at)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(failed("Runner"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_insight(&self, insight: AiInsightRecord) -> Result<AiInsightRecord, DbError> {
        let id = parse_uuid("insightId", &insight.id)?;
        let project_id = parse_uuid("projectId", &insight.project_id)?;
        let triage_run_id = parse_opt_uuid("triageAiRunId", insight.triage_ai_run_id.as_deref())?;
        let fix_run_id = parse_opt_uuid("fixAiRunId", insight.fix_ai_run_id.as_deref())?;
        let verdict_user = parse_opt_uuid(
            "humanVerdictByUserId",
            insight.human_verdict_by_user_id.as_deref(),
        )?;

        let sql = format!(
            r#"INSERT INTO "AIInsight" (
                   "_id", "version", "projectId", "insightType", "status", "severity",
                   "fingerprint", "title", "detailMarkdown", "serviceName", "evidence",
                   "firstSeenAt", "lastSeenAt", "occurrenceCount",
                   "triageAiRunId", "fixAiRunId", "triageSummaryMarkdown", "triageCompletedAt",
                   "humanVerdict", "humanVerdictAt", "humanVerdictByUserId", "classification"
               )
               VALUES (
                   $1, 1, $2, $3, $4, $5,
                   $6, $7, $8, $9, $10,
                   $11, $12, $13,
                   $14, $15, $16, $17,
                   $18, $19, $20, $21
               )
               RETURNING {INSIGHT_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(truncate_chars(&insight.insight_type, 100))
            .bind(truncate_chars(&insight.status, 100))
            .bind(truncate_chars(&insight.severity, 100))
            .bind(truncate_chars(&insight.fingerprint, 500))
            .bind(truncate_chars(&insight.title, 500))
            .bind(insight.detail_markdown)
            .bind(
                insight
                    .service_name
                    .as_deref()
                    .map(|s| truncate_chars(s, 500)),
            )
            .bind(insight.evidence)
            .bind(insight.first_seen_at)
            .bind(insight.last_seen_at)
            .bind(insight.occurrence_count)
            .bind(triage_run_id)
            .bind(fix_run_id)
            .bind(insight.triage_summary_markdown)
            .bind(insight.triage_completed_at)
            .bind(
                insight
                    .human_verdict
                    .as_deref()
                    .map(|v| truncate_chars(v, 100)),
            )
            .bind(insight.human_verdict_at)
            .bind(verdict_user)
            .bind(
                insight
                    .classification
                    .as_deref()
                    .map(|c| truncate_chars(c, 100)),
            )
            .fetch_one(&self.pool)
            .await
            .map_err(failed("AIInsight"))?;

        map_insight_row(&row).map_err(failed("AIInsight"))
    }

    async fn get_insight(&self, insight_id: &str) -> Result<Option<AiInsightRecord>, DbError> {
        let Some(id) = parse_lookup_uuid(insight_id) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {INSIGHT_COLUMNS} FROM "AIInsight" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIInsight"))?;
        row.as_ref()
            .map(map_insight_row)
            .transpose()
            .map_err(failed("AIInsight"))
    }

    async fn apply_insight_action(
        &self,
        insight_id: &str,
        action: AiInsightAction,
    ) -> Result<Option<AiInsightRecord>, DbError> {
        let id = parse_uuid("insightId", insight_id)?;
        // The open state a closed insight returns to (`AIInsightService.getReopenStatus`):
        // FixOpened while an AI fix task was queued for it, else ActionRequired.
        const REOPEN_STATUS_SQL: &str =
            r#"CASE WHEN "fixAiRunId" IS NOT NULL THEN 'FixOpened' ELSE 'ActionRequired' END"#;
        let (row, unchanged_when_absent) = match action {
            AiInsightAction::Verdict { verdict, user_id } => {
                // `AIInsightService.applyHumanVerdict`: Dismissed closes the insight;
                // Confirmed leaves the status alone unless the insight was closed AS
                // Dismissed, which it reopens (the undo of a misclicked Dismiss).
                let user_uuid = parse_opt_uuid("humanVerdictByUserId", user_id.as_deref())?;
                let sql = format!(
                    r#"UPDATE "AIInsight"
                       SET "humanVerdict" = $1,
                           "humanVerdictAt" = CURRENT_TIMESTAMP,
                           "humanVerdictByUserId" = COALESCE($2, "humanVerdictByUserId"),
                           "status" = CASE
                               WHEN $1 = 'Dismissed' THEN 'Dismissed'
                               WHEN "status" = 'Dismissed' THEN {REOPEN_STATUS_SQL}
                               ELSE "status"
                           END,
                           "version" = "version" + 1,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $3
                         AND "deletedAt" IS NULL
                       RETURNING {INSIGHT_COLUMNS}"#
                );
                let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(truncate_chars(&verdict, 100))
                    .bind(user_uuid)
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(failed("AIInsight"))?;
                (row, false)
            }
            AiInsightAction::Resolve { user_id } => {
                // `AIInsightService.resolveInsight`: resolving implies the finding was
                // real, so an insight with no verdict yet is stamped Confirmed (at, by);
                // an existing verdict is left alone. A closed insight is never resolved
                // again (a Dismissed one would trade its 7-day cooldown for 24 hours):
                // the row is returned as it is.
                let user_uuid = parse_opt_uuid("humanVerdictByUserId", user_id.as_deref())?;
                let sql = format!(
                    r#"UPDATE "AIInsight"
                       SET "status" = 'Resolved',
                           "humanVerdict" = COALESCE("humanVerdict", 'Confirmed'),
                           "humanVerdictAt" = CASE
                               WHEN "humanVerdict" IS NULL THEN CURRENT_TIMESTAMP
                               ELSE "humanVerdictAt"
                           END,
                           "humanVerdictByUserId" = CASE
                               WHEN "humanVerdict" IS NULL THEN $2
                               ELSE "humanVerdictByUserId"
                           END,
                           "version" = "version" + 1,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $1
                         AND "deletedAt" IS NULL
                         AND "status" NOT IN ('Resolved', 'Dismissed')
                       RETURNING {INSIGHT_COLUMNS}"#
                );
                let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(id)
                    .bind(user_uuid)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(failed("AIInsight"))?;
                (row, true)
            }
            AiInsightAction::Reopen => {
                // `AIInsightService.reopenInsight`: a Resolved or Dismissed insight goes
                // back to the open state the scanner would have routed it to, and the
                // verdict that closed it is cleared (it must not count toward a
                // detector's precision, nor anchor a later cooldown). Reopening an open
                // insight changes nothing: the row is returned as it is.
                let sql = format!(
                    r#"UPDATE "AIInsight"
                       SET "status" = {REOPEN_STATUS_SQL},
                           "humanVerdict" = NULL,
                           "humanVerdictAt" = NULL,
                           "humanVerdictByUserId" = NULL,
                           "version" = "version" + 1,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $1
                         AND "deletedAt" IS NULL
                         AND "status" IN ('Resolved', 'Dismissed')
                       RETURNING {INSIGHT_COLUMNS}"#
                );
                let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(failed("AIInsight"))?;
                (row, true)
            }
            AiInsightAction::RecordTriage {
                triage_ai_run_id,
                summary_markdown,
            } => {
                let run_uuid = parse_opt_uuid("triageAiRunId", triage_ai_run_id.as_deref())?;
                let sql = format!(
                    r#"UPDATE "AIInsight"
                       SET "triageAiRunId" = COALESCE($1, "triageAiRunId"),
                           "triageSummaryMarkdown" = $2,
                           "triageCompletedAt" = CURRENT_TIMESTAMP,
                           "version" = "version" + 1,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $3
                         AND "deletedAt" IS NULL
                       RETURNING {INSIGHT_COLUMNS}"#
                );
                let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(run_uuid)
                    .bind(summary_markdown)
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(failed("AIInsight"))?;
                (row, false)
            }
        };

        if row.is_none() && unchanged_when_absent {
            // A transition the row's status does not allow changed nothing: say how it is.
            return self.get_insight(insight_id).await;
        }

        row.as_ref()
            .map(map_insight_row)
            .transpose()
            .map_err(failed("AIInsight"))
    }

    async fn list_open_insights(
        &self,
        project_id: &str,
        caller: Option<&ou_db_pg::InteractionProps>,
        limit: u32,
    ) -> Result<Vec<AiInsightHighlightRow>, DbError> {
        let project_uuid = parse_uuid("projectId", project_id)?;
        if let (Some(service), Some(props)) = (self.service.as_ref(), caller) {
            // Under the caller's own props (`AIInsightService.findBy`): the read ACL and the
            // owned-through-service scope decide which open insights they may see.
            let table = ou_db_pg::find_table("AIInsight")
                .ok_or_else(|| DbError::Database("AIInsight is not a known table".to_string()))?;
            let mut query = serde_json::Map::new();
            query.insert("projectId".to_string(), json!(project_uuid.to_string()));
            query.insert(
                "status".to_string(),
                json!({ "_type": "Includes", "value": OPEN_INSIGHT_STATUSES }),
            );
            let mut select = serde_json::Map::new();
            for column in [
                "_id",
                "title",
                "insightType",
                "severity",
                "serviceName",
                "telemetryServiceId",
                "occurrenceCount",
                "firstSeenAt",
                "lastSeenAt",
                "triageSummaryMarkdown",
            ] {
                select.insert(column.to_string(), Value::Bool(true));
            }
            let mut sort = serde_json::Map::new();
            sort.insert("lastSeenAt".to_string(), json!("DESC"));
            sort.insert("_id".to_string(), json!("ASC"));
            let found = service
                .find_by(
                    table,
                    query,
                    Some(&select),
                    Some(&sort),
                    0,
                    limit,
                    props,
                    false,
                )
                .await?;
            return Ok(found
                .rows
                .iter()
                .filter_map(highlight_row_of_json)
                .collect());
        }

        let rows = sqlx::query(
            r#"SELECT "_id", "title", "insightType", "severity", "serviceName",
                      "telemetryServiceId", "occurrenceCount", "firstSeenAt", "lastSeenAt",
                      "triageSummaryMarkdown"
               FROM "AIInsight"
               WHERE "projectId" = $1
                 AND "status" = ANY($2)
                 AND "deletedAt" IS NULL
               ORDER BY "lastSeenAt" DESC, "_id" ASC
               LIMIT $3"#,
        )
        .bind(project_uuid)
        .bind(
            OPEN_INSIGHT_STATUSES
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
        )
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(failed("AIInsight"))?;
        rows.iter()
            .map(|row| -> Result<AiInsightHighlightRow, sqlx::Error> {
                Ok(AiInsightHighlightRow {
                    id: row.try_get::<Uuid, _>("_id")?.to_string(),
                    title: row.try_get("title")?,
                    insight_type: row.try_get("insightType")?,
                    severity: row.try_get("severity")?,
                    service_name: row.try_get("serviceName")?,
                    telemetry_service_id: opt_uuid_str(row.try_get("telemetryServiceId")?),
                    occurrence_count: row
                        .try_get::<Option<i32>, _>("occurrenceCount")?
                        .map(i64::from),
                    first_seen_at: row.try_get("firstSeenAt")?,
                    last_seen_at: row.try_get("lastSeenAt")?,
                    triage_summary_markdown: row.try_get("triageSummaryMarkdown")?,
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed("AIInsight"))
    }

    async fn record_security_case_triage(
        &self,
        case_id: &str,
        project_id: &str,
        triage_summary: &str,
        ai_verdict: Option<&str>,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError> {
        let case_uuid = parse_uuid("caseId", case_id)?;
        let project_uuid = parse_uuid("projectId", project_id)?;
        let row = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiTriageReport" = $1,
                   "aiTriagedAt" = CURRENT_TIMESTAMP,
                   "aiVerdict" = COALESCE($2, "aiVerdict"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $3
                 AND "projectId" = $4
                 AND "deletedAt" IS NULL
               RETURNING "_id", "projectId", "aiTriageReport",
                         "aiResponseState", "aiHandOffReason", "aiHoldOutcome""#,
        )
        .bind(triage_summary)
        .bind(ai_verdict.map(|v| truncate_chars(v, 100)))
        .bind(case_uuid)
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("SecurityCase"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let actions = self.load_security_case_actions_map(case_uuid).await?;
        let response_state: Option<String> = row
            .try_get("aiResponseState")
            .map_err(failed("SecurityCase"))?;
        let hand_off: Option<String> = row
            .try_get("aiHandOffReason")
            .map_err(failed("SecurityCase"))?;
        let hold_outcome: Option<String> = row
            .try_get("aiHoldOutcome")
            .map_err(failed("SecurityCase"))?;
        Ok(Some(SecurityCaseAiRecord {
            case_id: row
                .try_get::<Uuid, _>("_id")
                .map_err(failed("SecurityCase"))?
                .to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed("SecurityCase"))?
                .to_string(),
            triage_summary: row
                .try_get::<Option<String>, _>("aiTriageReport")
                .map_err(failed("SecurityCase"))?
                .unwrap_or_default(),
            actions,
            taken_over: response_state.as_deref() == Some("HandedToPeople")
                && hand_off.as_deref() == Some("TakenOver")
                || hold_outcome.as_deref() == Some("TakenByPerson"),
            paged: hold_outcome.as_deref() == Some("PageNow"),
        }))
    }

    async fn get_security_case_ai(
        &self,
        case_id: &str,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError> {
        let Some(case_uuid) = parse_lookup_uuid(case_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "aiTriageReport",
                      "aiResponseState", "aiHandOffReason", "aiHoldOutcome"
               FROM "SecurityCase"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(case_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("SecurityCase"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let actions = self.load_security_case_actions_map(case_uuid).await?;
        let response_state: Option<String> = row
            .try_get("aiResponseState")
            .map_err(failed("SecurityCase"))?;
        let hand_off: Option<String> = row
            .try_get("aiHandOffReason")
            .map_err(failed("SecurityCase"))?;
        let hold_outcome: Option<String> = row
            .try_get("aiHoldOutcome")
            .map_err(failed("SecurityCase"))?;
        Ok(Some(SecurityCaseAiRecord {
            case_id: row
                .try_get::<Uuid, _>("_id")
                .map_err(failed("SecurityCase"))?
                .to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed("SecurityCase"))?
                .to_string(),
            triage_summary: row
                .try_get::<Option<String>, _>("aiTriageReport")
                .map_err(failed("SecurityCase"))?
                .unwrap_or_default(),
            actions,
            taken_over: response_state.as_deref() == Some("HandedToPeople")
                && hand_off.as_deref() == Some("TakenOver")
                || hold_outcome.as_deref() == Some("TakenByPerson"),
            paged: hold_outcome.as_deref() == Some("PageNow"),
        }))
    }

    async fn add_security_case_evidence(
        &self,
        evidence: SecurityCaseEvidenceRecord,
    ) -> Result<SecurityCaseEvidenceRecord, DbError> {
        let id = parse_uuid("evidenceId", &evidence.id)?;
        let project_id = parse_uuid("projectId", &evidence.project_id)?;
        let case_id = parse_uuid("securityCaseId", &evidence.security_case_id)?;
        let row = sqlx::query(
            r#"INSERT INTO "SecurityCaseEvidence" (
                   "_id", "version", "projectId", "securityCaseId",
                   "kind", "name", "description", "url",
                   "eventUid", "eventTime", "eventSnapshot"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
               RETURNING "_id", "projectId", "securityCaseId", "kind", "name",
                         "description", "url", "eventUid", "eventTime",
                         "eventSnapshot", "createdAt""#,
        )
        .bind(id)
        .bind(project_id)
        .bind(case_id)
        .bind(truncate_chars(&evidence.kind, 100))
        .bind(truncate_chars(&evidence.name, 500))
        .bind(evidence.description)
        .bind(evidence.url)
        .bind(
            evidence
                .event_uid
                .as_deref()
                .map(|s| truncate_chars(s, 500)),
        )
        .bind(evidence.event_time)
        .bind(evidence.event_snapshot)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("SecurityCaseEvidence"))?;

        map_security_evidence_row(&row).map_err(failed("SecurityCaseEvidence"))
    }

    async fn list_security_case_evidence(
        &self,
        case_id: &str,
    ) -> Result<Vec<SecurityCaseEvidenceRecord>, DbError> {
        let Some(case_uuid) = parse_lookup_uuid(case_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "securityCaseId", "kind", "name",
                      "description", "url", "eventUid", "eventTime",
                      "eventSnapshot", "createdAt"
               FROM "SecurityCaseEvidence"
               WHERE "securityCaseId" = $1
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(case_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("SecurityCaseEvidence"))?;

        let mut list = Vec::with_capacity(rows.len());
        for row in &rows {
            list.push(map_security_evidence_row(row).map_err(failed("SecurityCaseEvidence"))?);
        }
        Ok(list)
    }

    async fn take_over_security_case(
        &self,
        case_id: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        let case_uuid = parse_uuid("caseId", case_id)?;
        let user_uuid = parse_opt_uuid("userId", user_id)?;
        let res = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiResponseState" = 'HandedToPeople',
                   "aiHandOffReason" = 'TakenOver',
                   "aiHoldOutcome" = 'TakenByPerson',
                   "aiHoldEndedAt" = COALESCE("aiHoldEndedAt", CURRENT_TIMESTAMP),
                   "aiHoldEndedByUserId" = COALESCE($1, "aiHoldEndedByUserId"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(user_uuid)
        .bind(case_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("SecurityCase"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn page_now_security_case(
        &self,
        case_id: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        let case_uuid = parse_uuid("caseId", case_id)?;
        let user_uuid = parse_opt_uuid("userId", user_id)?;
        let res = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiHoldOutcome" = 'PageNow',
                   "aiHoldEndedAt" = COALESCE("aiHoldEndedAt", CURRENT_TIMESTAMP),
                   "aiHoldEndedByUserId" = COALESCE($1, "aiHoldEndedByUserId"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(user_uuid)
        .bind(case_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("SecurityCase"))?;
        Ok(res.rows_affected() > 0)
    }

    async fn create_security_case_ai_action(
        &self,
        action: SecurityCaseAiActionRecord,
    ) -> Result<SecurityCaseAiActionRecord, DbError> {
        let id = parse_uuid("actionId", &action.id)?;
        let project_id = parse_uuid("projectId", &action.project_id)?;
        let case_id = parse_uuid("securityCaseId", &action.security_case_id)?;
        let ai_run_id = parse_opt_uuid("aiRunId", action.ai_run_id.as_deref())?;
        let decided_by = parse_opt_uuid("decidedByUserId", action.decided_by_user_id.as_deref())?;

        let sql = format!(
            r#"INSERT INTO "SecurityCaseAiAction" (
                   "_id", "version", "projectId", "securityCaseId", "aiRunId",
                   "kind", "area", "mode", "status", "reason",
                   "stepKey", "target", "evidence", "report",
                   "askedAt", "decidedAt", "decidedByUserId", "doneAt"
               )
               VALUES (
                   $1, 1, $2, $3, $4,
                   $5, $6, $7, $8, $9,
                   $10, $11, $12, $13,
                   $14, $15, $16, $17
               )
               RETURNING {SECURITY_ACTION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(case_id)
            .bind(ai_run_id)
            .bind(truncate_chars(&action.kind, 100))
            .bind(action.area.as_deref().map(|s| truncate_chars(s, 100)))
            .bind(action.mode.as_deref().map(|s| truncate_chars(s, 100)))
            .bind(truncate_chars(&action.status, 100))
            .bind(truncate_chars(&action.reason, 100))
            .bind(action.step_key.as_deref().map(|s| truncate_chars(s, 100)))
            .bind(action.target.as_deref().map(|s| truncate_chars(s, 500)))
            .bind(action.evidence)
            .bind(action.report)
            .bind(action.asked_at)
            .bind(action.decided_at)
            .bind(decided_by)
            .bind(action.done_at)
            .fetch_one(&self.pool)
            .await
            .map_err(failed("SecurityCaseAiAction"))?;

        map_security_action_row(&row).map_err(failed("SecurityCaseAiAction"))
    }

    async fn decide_security_case_ai_action(
        &self,
        case_id: &str,
        action_id: &str,
        decision: &str,
        user_id: Option<&str>,
    ) -> Result<Option<SecurityCaseAiActionRecord>, DbError> {
        if !matches!(decision, "approve" | "reject") {
            return Err(DbError::BadData(
                "decision must be 'approve' or 'reject'".to_string(),
            ));
        }
        let case_uuid = parse_uuid("caseId", case_id)?;
        let action_uuid = parse_uuid("actionId", action_id)?;
        let user_uuid = parse_opt_uuid("decidedByUserId", user_id)?;
        let (status, reason, mark_done) = if decision == "approve" {
            ("Done", "Approved", true)
        } else {
            ("Declined", "DeclinedByPerson", false)
        };
        let sql = format!(
            r#"UPDATE "SecurityCaseAiAction"
               SET "status" = $1,
                   "reason" = $2,
                   "decidedAt" = CURRENT_TIMESTAMP,
                   "decidedByUserId" = COALESCE($3, "decidedByUserId"),
                   "doneAt" = CASE WHEN $4 THEN COALESCE("doneAt", CURRENT_TIMESTAMP) ELSE "doneAt" END,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $5
                 AND "securityCaseId" = $6
                 AND "deletedAt" IS NULL
               RETURNING {SECURITY_ACTION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(status)
            .bind(reason)
            .bind(user_uuid)
            .bind(mark_done)
            .bind(action_uuid)
            .bind(case_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("SecurityCaseAiAction"))?;

        row.as_ref()
            .map(map_security_action_row)
            .transpose()
            .map_err(failed("SecurityCaseAiAction"))
    }

    async fn list_global_llms(&self) -> Result<Vec<GlobalLlmEntry>, DbError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "llmType", "modelName", "isDefault"
               FROM "LlmProvider"
               WHERE "isGlobalLlm" = true
                 AND "deletedAt" IS NULL
               ORDER BY "isDefault" DESC, "createdAt" DESC"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(failed("LlmProvider"))?;

        let mut list = Vec::with_capacity(rows.len());
        for row in &rows {
            list.push(map_global_llm_row(row).map_err(failed("LlmProvider"))?);
        }
        Ok(list)
    }

    async fn list_chat_providers(
        &self,
        project_id: Option<&str>,
    ) -> Result<Vec<GlobalLlmEntry>, DbError> {
        let Some(project_uuid) = project_id.and_then(parse_lookup_uuid) else {
            return self.list_global_llms().await;
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "llmType", "modelName", "isDefault"
               FROM "LlmProvider"
               WHERE (
                   "projectId" = $1
                   OR ("projectId" IS NULL AND "isGlobalLlm" = true)
               )
                 AND "deletedAt" IS NULL
               ORDER BY ("projectId" IS NULL) ASC, "isDefault" DESC, "name" ASC"#,
        )
        .bind(project_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("LlmProvider"))?;

        let mut list = Vec::with_capacity(rows.len());
        for row in &rows {
            list.push(map_global_llm_row(row).map_err(failed("LlmProvider"))?);
        }
        Ok(list)
    }

    async fn upsert_external_mcp_server(
        &self,
        input: UpsertExternalMcpServerInput,
    ) -> Result<ExternalMcpServerEntry, DbError> {
        let pid_str = input.project_id.as_deref().ok_or_else(|| {
            DbError::BadData("projectId is required to upsert an ExternalMcpServer".to_string())
        })?;
        let project_uuid = parse_uuid("projectId", pid_str)?;
        let tools_json = Value::Array(
            input
                .discovered_tools
                .iter()
                .map(|name| {
                    json!({
                        "name": name,
                        "readsOnly": true
                    })
                })
                .collect(),
        );
        let safe_name = truncate_chars(&input.name, 100);

        if let Some(id_str) = input.id.as_deref() {
            let server_uuid = parse_uuid("serverId", id_str)?;
            let updated = sqlx::query(
                r#"UPDATE "ExternalMcpServer"
                   SET "name" = $1,
                       "url" = $2,
                       "tools" = $3,
                       "lastCheckedAt" = CURRENT_TIMESTAMP,
                       "lastConnectedAt" = CURRENT_TIMESTAMP,
                       "lastError" = NULL,
                       "version" = "version" + 1,
                       "updatedAt" = CURRENT_TIMESTAMP
                   WHERE "_id" = $4
                     AND "projectId" = $5
                     AND "deletedAt" IS NULL
                   RETURNING "_id", "name", "url", "tools""#,
            )
            .bind(&safe_name)
            .bind(&input.url)
            .bind(&tools_json)
            .bind(server_uuid)
            .bind(project_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("ExternalMcpServer"))?;

            if let Some(row) = updated {
                return map_external_mcp_row(&row).map_err(failed("ExternalMcpServer"));
            }

            let existing =
                sqlx::query(r#"SELECT "projectId" FROM "ExternalMcpServer" WHERE "_id" = $1"#)
                    .bind(server_uuid)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(failed("ExternalMcpServer"))?;

            if let Some(existing_row) = existing {
                let owner_pid: Uuid = existing_row
                    .try_get("projectId")
                    .map_err(failed("ExternalMcpServer"))?;
                if owner_pid != project_uuid {
                    return Err(DbError::Forbidden(
                        "You are not authorized to modify this ExternalMcpServer.".to_string(),
                    ));
                }
                return Err(DbError::NotFound(format!(
                    "ExternalMcpServer '{server_uuid}' not found."
                )));
            }

            let row = sqlx::query(
                r#"INSERT INTO "ExternalMcpServer" (
                       "_id", "version", "projectId", "name", "url",
                       "authType", "isEnabled", "tools",
                       "lastCheckedAt", "lastConnectedAt"
                   )
                   VALUES ($1, 1, $2, $3, $4, 'None', true, $5, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
                   RETURNING "_id", "name", "url", "tools""#,
            )
            .bind(server_uuid)
            .bind(project_uuid)
            .bind(&safe_name)
            .bind(&input.url)
            .bind(&tools_json)
            .fetch_one(&self.pool)
            .await
            .map_err(failed("ExternalMcpServer"))?;
            return map_external_mcp_row(&row).map_err(failed("ExternalMcpServer"));
        }

        let server_uuid = Uuid::new_v4();
        let row = sqlx::query(
            r#"INSERT INTO "ExternalMcpServer" (
                   "_id", "version", "projectId", "name", "url",
                   "authType", "isEnabled", "tools",
                   "lastCheckedAt", "lastConnectedAt"
               )
               VALUES ($1, 1, $2, $3, $4, 'None', true, $5, CURRENT_TIMESTAMP, CURRENT_TIMESTAMP)
               RETURNING "_id", "name", "url", "tools""#,
        )
        .bind(server_uuid)
        .bind(project_uuid)
        .bind(&safe_name)
        .bind(&input.url)
        .bind(&tools_json)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("ExternalMcpServer"))?;

        map_external_mcp_row(&row).map_err(failed("ExternalMcpServer"))
    }

    async fn get_external_mcp_server(
        &self,
        server_id: &str,
    ) -> Result<Option<ExternalMcpServerEntry>, DbError> {
        let Some(server_uuid) = parse_lookup_uuid(server_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "name", "url", "tools"
               FROM "ExternalMcpServer"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(server_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("ExternalMcpServer"))?;
        row.as_ref()
            .map(map_external_mcp_row)
            .transpose()
            .map_err(failed("ExternalMcpServer"))
    }

    async fn list_external_mcp_servers(
        &self,
        project_id: &str,
    ) -> Result<Vec<ExternalMcpServerEntry>, DbError> {
        let Some(project_uuid) = parse_lookup_uuid(project_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "url", "tools"
               FROM "ExternalMcpServer"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(project_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("ExternalMcpServer"))?;
        let mut list = Vec::with_capacity(rows.len());
        for row in &rows {
            list.push(map_external_mcp_row(row).map_err(failed("ExternalMcpServer"))?);
        }
        Ok(list)
    }

    fn pg_pool(&self) -> Option<&sqlx::PgPool> {
        Some(&self.pool)
    }

    fn pg_service(&self) -> Option<Arc<PgService>> {
        self.service.clone()
    }

    fn encryption_keys(&self) -> Option<(&str, Option<&str>)> {
        Some((
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        ))
    }
}
