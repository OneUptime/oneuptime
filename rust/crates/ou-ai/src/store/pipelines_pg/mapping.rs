//! Row mappers and SQL helpers for [`PgAiPipelinesStore`].

use super::*;
use std::collections::HashMap;

use chrono::{DateTime, Utc};
use ou_db_pg::{DbError, PostgresErrorTranslator};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::llm::LlmType;
use crate::pipelines::{
    CodeFixTaskRecord, ConfidenceLevel, ConfidenceSignal, GlobalLlmEntry, InvestigationRecord,
    InvestigationTldr,
};
use crate::store::pipelines::{
    truncate_chars, AiInsightHighlightRow, AiInsightRecord, AiRunEventRecord, AiRunRecord,
    AutoRemediationDecisionRecord, AutoRemediationSuggestionRecord, CodeFixClaimer, CodeWorkerKind,
    ConversationMessageRecord, PullRequestRecord, SecurityCaseAiActionRecord,
    SecurityCaseEvidenceRecord,
};

pub(super) fn failed(table: &'static str) -> impl Fn(sqlx::Error) -> DbError {
    move |err| PostgresErrorTranslator::translate_sqlx(&err, Some(table))
}

pub(super) fn parse_uuid(field: &str, raw: &str) -> Result<Uuid, DbError> {
    Uuid::parse_str(raw.trim())
        .map_err(|_| DbError::BadData(format!("Invalid UUID for {field}: '{raw}'")))
}

pub(super) fn parse_opt_uuid(field: &str, raw: Option<&str>) -> Result<Option<Uuid>, DbError> {
    match raw {
        Some(s) if !s.trim().is_empty() => parse_uuid(field, s).map(Some),
        _ => Ok(None),
    }
}

pub(super) fn parse_or_new_uuid(field: &str, raw: Option<&str>) -> Result<Uuid, DbError> {
    match raw {
        Some(s) if !s.trim().is_empty() => parse_uuid(field, s),
        _ => Ok(Uuid::new_v4()),
    }
}

pub(super) fn parse_lookup_uuid(raw: &str) -> Option<Uuid> {
    Uuid::parse_str(raw.trim()).ok()
}

pub(super) fn opt_uuid_str(id: Option<Uuid>) -> Option<String> {
    id.map(|u| u.to_string())
}

pub(super) fn parse_llm_type(raw: &str) -> LlmType {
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

pub(super) fn map_message_row(
    row: &sqlx::postgres::PgRow,
) -> Result<ConversationMessageRecord, sqlx::Error> {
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

pub(super) const AIRUN_COLUMNS: &str = r#""_id", "projectId", "runType", "status", "userId", "conversationId", "startedAt", "completedAt", "lastHeartbeatAt", "llmCallCount", "toolCallCount", "totalTokens", "totalCostInUSDCents", "errorMessage", "pausedState", "triggeredByIncidentId", "triggeredByAlertId", "triggeredByTelemetryExceptionId", "triggeredByAiInsightId", "triggeredByAutoRemediationSuggestionId", "triggeredBySecurityCaseId", "aiAgentId", "codeFixTaskType", "taskContext", "humanVerdict", "humanVerdictAt", "humanVerdictByUserId", "autoGrade", "autoGradeAt", "analysisTldr", "codeRepositoryId", "title", "needsUserInput", "taskOutcome", "attemptCount", "llmProviderId", "modelName", "llmProviderType", "createdAt", "updatedAt""#;

pub(super) fn map_run_row(row: &sqlx::postgres::PgRow) -> Result<AiRunRecord, sqlx::Error> {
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

pub(super) fn map_run_event_row(
    row: &sqlx::postgres::PgRow,
) -> Result<AiRunEventRecord, sqlx::Error> {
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

pub(super) fn investigation_from_run(
    run: &AiRunRecord,
    evidence: Vec<Value>,
) -> InvestigationRecord {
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

pub(super) fn code_fix_task_from_row(
    row: &sqlx::postgres::PgRow,
) -> Result<CodeFixTaskRecord, sqlx::Error> {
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

pub(super) const SUGGESTION_COLUMNS: &str = r#""_id", "projectId", "incidentId", "alertId", "ruleNameSnapshot", "runbookId", "runbookNameSnapshot", "runbookExecutionId", "status", "executionMode", "suggestionType", "rationaleMarkdown", "aiRunId", "commandPlan", "mcpToolCallPlan", "approvedByUserId", "approvedAt", "dismissedByUserId", "dismissedAt", "savedAsRunbookId", "createdAt", "updatedAt""#;

pub(super) fn map_suggestion_row(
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
        runbook_execution_id: opt_uuid_str(row.try_get("runbookExecutionId")?),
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

pub(super) fn map_decision_row(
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

pub(super) const PR_COLUMNS: &str = r#""_id", "projectId", "aiAgentId", "codeRepositoryId", "aiRunId", "title", "description", "pullRequestUrl", "pullRequestNumber", "pullRequestId", "pullRequestState", "headRefName", "baseRefName", "repoOrganizationName", "repoName", "runnerVerificationStatus", "runnerVerificationSummary", "createdAt""#;

/// The join every claim statement reads a run's repository through, as it is now - not as
/// it was when the run was queued (Node's `CodeFixClaimQuery`).
pub(super) const CLAIM_REPOSITORY_JOIN: &str = r#"LEFT JOIN "CodeRepository" AS "repository" ON "repository"."_id" = "run"."codeRepositoryId" AND "repository"."deletedAt" IS NULL"#;

/// A repository that follows its project's default Runner: it picks no Runner, and not the
/// Global Runner.
pub(super) const REPOSITORY_FOLLOWS_PROJECT_DEFAULT: &str = r#""repository"."_id" IS NOT NULL AND "repository"."runnerId" IS NULL AND "repository"."isGlobalRunnerPicked" IS NOT TRUE"#;

/// What the in-cluster Runner the Kubernetes agent chart installs is named
/// (`KUBERNETES_AGENT_RUNNER_NAME_PATTERN`): never a project's default Runner.
pub(super) const KUBERNETES_AGENT_RUNNER_NAME_PATTERN: &str = "kubernetes-agent/%";

/// The Runner row `"defaultRunner"` is its project's default Runner
/// (`PROJECT_DEFAULT_RUNNER_IS`), with `name_pattern` the parameter holding
/// [`KUBERNETES_AGENT_RUNNER_NAME_PATTERN`].
pub(super) fn project_default_runner_is(name_pattern: &str) -> String {
    format!(
        r#""defaultRunner"."isProjectDefault" = true AND "defaultRunner"."deletedAt" IS NULL AND "defaultRunner"."isGlobalRunner" IS NOT TRUE AND "defaultRunner"."canRunRunbooks" IS NOT FALSE AND COALESCE(lower(btrim("defaultRunner"."name")), '') NOT LIKE {name_pattern}"#
    )
}

/// A value a claim statement is asked with.
#[derive(Debug, Clone)]
pub(super) enum ClaimParameter {
    Text(String),
    Texts(Vec<String>),
    Uuid(Uuid),
}

/// Which queued code fixes a worker may take, as one SQL condition over `"run"` (the
/// `"AIRun"`) and `"repository"` (its `"CodeRepository"`, joined by
/// [`CLAIM_REPOSITORY_JOIN`]): Node's `CodeFixClaimQuery.getCondition`.
#[derive(Debug, Clone)]
pub(super) struct ClaimCondition {
    pub(super) condition: String,
    pub(super) parameters: Vec<ClaimParameter>,
}

impl ClaimCondition {
    /// The condition for `claimer`, or `None` when it may take nothing (a project's Runner
    /// or agent with no project).
    pub(super) fn of(claimer: &CodeFixClaimer) -> Option<Self> {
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
    pub(super) fn add(&mut self, parameter: ClaimParameter) -> String {
        self.parameters.push(parameter);
        format!("${}", self.parameters.len())
    }

    /// `query`, asked with the condition's values in order.
    pub(super) fn bind<'q>(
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

pub(super) fn map_pr_row(row: &sqlx::postgres::PgRow) -> Result<PullRequestRecord, sqlx::Error> {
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
        reproduction: None,
        created_at: row.try_get("createdAt")?,
    })
}

/// The ids of a pull request's row, read from its record.
#[derive(Debug, Clone, Copy)]
pub(super) struct PullRequestIds {
    pub(super) id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) ai_agent_id: Option<Uuid>,
    pub(super) code_repository_id: Option<Uuid>,
    pub(super) ai_run_id: Option<Uuid>,
}

impl PullRequestIds {
    pub(super) fn of(pr: &PullRequestRecord) -> Result<Self, DbError> {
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
pub(super) async fn insert_pull_request_row(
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
               "runnerVerificationStatus", "runnerVerificationSummary", "securityCaseId",
               "productionBaseline", "createdByActorType"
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
                  AND run."deletedAt" IS NULL),
               $18, 'System'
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
        .bind(
            pr.reproduction
                .as_ref()
                .map(|reproduction| json!({ "reproduction": reproduction })),
        )
        .fetch_one(&mut **tx)
        .await
        .map_err(failed("AIAgentTaskPullRequest"))?;
    map_pr_row(&row).map_err(failed("AIAgentTaskPullRequest"))
}

/// Names the pull request `saved` in its run's `taskOutcome`, and links the run to the
/// pull request's repository when the run names none.
pub(super) async fn note_pull_request_on_run(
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
pub(super) const OPEN_INSIGHT_STATUSES: [&str; 3] = ["Detected", "ActionRequired", "FixOpened"];

/// One open insight as `PgService::find_by` returned it (a `row_to_json` row).
pub(super) fn highlight_row_of_json(row: &ou_db_pg::PgRow) -> Option<AiInsightHighlightRow> {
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
        resource_id: text("resourceId"),
        occurrence_count: row.get("occurrenceCount").and_then(Value::as_i64),
        first_seen_at: time("firstSeenAt"),
        last_seen_at: time("lastSeenAt"),
        triage_summary_markdown: text("triageSummaryMarkdown"),
    })
}

pub(super) const INSIGHT_COLUMNS: &str = r#""_id", "projectId", "insightType", "status", "severity", "fingerprint", "title", "detailMarkdown", "serviceName", "evidence", "firstSeenAt", "lastSeenAt", "occurrenceCount", "triageAiRunId", "fixAiRunId", "triageSummaryMarkdown", "triageCompletedAt", "humanVerdict", "humanVerdictAt", "humanVerdictByUserId", "classification""#;

pub(super) fn map_insight_row(row: &sqlx::postgres::PgRow) -> Result<AiInsightRecord, sqlx::Error> {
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

pub(super) fn map_security_evidence_row(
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

pub(super) const SECURITY_ACTION_COLUMNS: &str = r#""_id", "projectId", "securityCaseId", "aiRunId", "kind", "area", "mode", "status", "reason", "stepKey", "target", "evidence", "report", "askedAt", "decidedAt", "decidedByUserId", "doneAt""#;

pub(super) fn map_security_action_row(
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

pub(super) fn map_global_llm_row(
    row: &sqlx::postgres::PgRow,
) -> Result<GlobalLlmEntry, sqlx::Error> {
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
    pub(super) async fn load_investigation_evidence(
        &self,
        run_id: Uuid,
    ) -> Result<Vec<Value>, DbError> {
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

    pub(super) async fn load_security_case_actions_map(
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

#[cfg(test)]
#[path = "mapping_tests.rs"]
mod coverage_tests;
