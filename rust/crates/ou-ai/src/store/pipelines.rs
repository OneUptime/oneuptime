//! Persistence trait and domain record types for OneUptime AI pipelines
//! (`ou_ai::pipelines`), matching Node's PostgreSQL tables:
//! `"AIConversation"`, `"AIConversationMessage"`, `"AIRun"`, `"AIRunEvent"`,
//! `"AutoRemediationSuggestion"`, `"AutoRemediationDecision"`,
//! `"AIAgentTaskPullRequest"`, `"AIInsight"`, `"SecurityCase"`,
//! `"SecurityCaseAiAction"`, `"SecurityCaseEvidence"`, `"LlmProvider"`, and
//! `"AIAgent"`.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::code_fix::run_outcome::CodeTaskOutcomeRead;
use crate::pipelines::{
    CodeFixTaskRecord, ConfidenceSignal, GlobalLlmEntry, InvestigationRecord, InvestigationTldr,
    RemediationHandoff, SecurityCaseAiRecord,
};

/// Truncates `value` to at most `max_chars` Unicode scalar values so writes respect
/// PostgreSQL `character varying(N)` column bounds without splitting UTF-8 code points.
pub fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_string()
    } else {
        value.chars().take(max_chars).collect()
    }
}

/// Splits a `"org/repo"` string into `(repo_org, repo_name)`.
pub fn split_repository(repository: &str) -> (&str, &str) {
    match repository.split_once('/') {
        Some((org, name)) => (org.trim(), name.trim()),
        None => ("", repository.trim()),
    }
}

// ============================================================================
// Conversations & Messages (`AIConversation`, `AIConversationMessage`)
// ============================================================================

/// A single persisted message in `"AIConversationMessage"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationMessageRecord {
    /// Message UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Owning conversation UUID.
    pub conversation_id: String,
    /// User UUID, when sent by a person.
    pub user_id: Option<String>,
    /// Role (`"User"` or `"Assistant"`).
    pub role: String,
    /// Markdown body.
    pub content_in_markdown: Option<String>,
    /// Lifecycle status (`"Pending"`, `"InProgress"`, `"WaitingForApproval"`, `"Completed"`, `"Error"`, `"Cancelled"`).
    pub status: String,
    /// Associated `"AIRun"` UUID.
    pub ai_run_id: Option<String>,
    /// Citations JSON payload.
    pub citations: Option<Value>,
    /// Error message when `status == "Error"`.
    pub error_message: Option<String>,
    /// Dashboard widgets JSON payload.
    pub widgets: Option<Value>,
    /// Pending/decided tool actions JSON payload.
    pub tool_actions: Option<Value>,
    /// User feedback rating (`"up"`, `"down"`, etc.).
    pub user_feedback: Option<String>,
    /// Created UTC timestamp.
    pub created_at: DateTime<Utc>,
}

/// A persisted conversation from `"AIConversation"` with its messages and latest run summary.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversationRecord {
    /// Conversation UUID.
    pub conversation_id: String,
    /// Project UUID.
    pub project_id: String,
    /// Display title (`varchar(100)`).
    pub title: Option<String>,
    /// Timestamp of most recent message.
    pub last_message_at: Option<DateTime<Utc>>,
    /// Creator user UUID.
    pub created_by_user_id: Option<String>,
    /// Selected LLM provider UUID.
    pub llm_provider_id: Option<String>,
    /// Permission mode (`"AskForApproval"`, etc.).
    pub permission_mode: Option<String>,
    /// Page context JSON.
    pub page_context: Option<Value>,
    /// Linked incident UUID.
    pub incident_id: Option<String>,
    /// Linked alert UUID.
    pub alert_id: Option<String>,
    /// Most recent `AIRun` UUID in this conversation.
    pub last_run_id: Option<String>,
    /// Most recent assistant answer markdown.
    pub last_answer: Option<String>,
    /// Ordered conversation messages (`createdAt ASC`).
    pub messages: Vec<ConversationMessageRecord>,
    /// Created UTC timestamp.
    pub created_at: DateTime<Utc>,
    /// Updated UTC timestamp.
    pub updated_at: DateTime<Utc>,
}

/// Input to create or update a conversation row in `"AIConversation"`.
#[derive(Debug, Clone, Default)]
pub struct UpsertConversationInput {
    /// Conversation UUID.
    pub conversation_id: String,
    /// Project UUID.
    pub project_id: String,
    /// Initial title (preserved if already titled).
    pub title: Option<String>,
    /// Most recent message timestamp.
    pub last_message_at: Option<DateTime<Utc>>,
    /// Creator user UUID.
    pub created_by_user_id: Option<String>,
    /// Selected LLM provider UUID.
    pub llm_provider_id: Option<String>,
    /// Permission mode.
    pub permission_mode: Option<String>,
    /// Page context JSON.
    pub page_context: Option<Value>,
    /// Linked incident UUID.
    pub incident_id: Option<String>,
    /// Linked alert UUID.
    pub alert_id: Option<String>,
}

/// Input to persist a message row in `"AIConversationMessage"`.
#[derive(Debug, Clone, Default)]
pub struct CreateConversationMessageInput {
    /// Optional explicit message UUID (generated if `None`).
    pub id: Option<String>,
    /// Project UUID.
    pub project_id: String,
    /// Owning conversation UUID.
    pub conversation_id: String,
    /// Optional sender user UUID.
    pub user_id: Option<String>,
    /// Role (`"User"` or `"Assistant"`).
    pub role: String,
    /// Markdown content.
    pub content_in_markdown: Option<String>,
    /// Message status (defaults to `"Completed"` if empty).
    pub status: String,
    /// Associated `AIRun` UUID.
    pub ai_run_id: Option<String>,
    /// Citations JSON.
    pub citations: Option<Value>,
    /// Error message (`varchar(500)`).
    pub error_message: Option<String>,
    /// Widgets JSON.
    pub widgets: Option<Value>,
    /// Tool actions JSON.
    pub tool_actions: Option<Value>,
    /// User feedback (`varchar(100)`).
    pub user_feedback: Option<String>,
}

// ============================================================================
// AI Runs & Run Events (`AIRun`, `AIRunEvent`)
// ============================================================================

/// How a code-fix run's attempt ended, as its worker reported it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CodeFixRunEnd {
    /// `Completed`, `NoFixFound` or `Error`.
    pub status: String,
    /// Why, for a run that failed or had no fix to propose (`AIRun.errorMessage`).
    pub error_message: Option<String>,
    /// The run's context with what the report adds to it, when it adds anything.
    pub task_context: Option<Value>,
    /// What the turn came to, when the worker said.
    pub outcome: Option<CodeTaskOutcomeRead>,
}

/// A persisted AI run from `"AIRun"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiRunRecord {
    /// Run UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Run type (`"Chat"`, `"Investigation"`, `"CodeFix"`, `"RemediationPlan"`, `"RemediationExecution"`, `"SecurityCaseResponse"`).
    pub run_type: String,
    /// Run status (`"Queued"`, `"Running"`, `"WaitingForApproval"`, `"Completed"`, `"NoFixFound"`, `"Error"`, `"Cancelled"`, `"Stale"`, `"Scheduled"`, `"InProgress"`).
    pub status: String,
    /// Optional user UUID.
    pub user_id: Option<String>,
    /// Optional conversation UUID.
    pub conversation_id: Option<String>,
    /// Start timestamp.
    pub started_at: Option<DateTime<Utc>>,
    /// Completion timestamp.
    pub completed_at: Option<DateTime<Utc>>,
    /// Last heartbeat timestamp.
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    /// Total LLM calls executed.
    pub llm_call_count: i32,
    /// Total tool calls executed.
    pub tool_call_count: i32,
    /// Total tokens consumed.
    pub total_tokens: i32,
    /// Total billed cost in USD cents.
    pub total_cost_in_usd_cents: i32,
    /// Error message (`varchar(500)`).
    pub error_message: Option<String>,
    /// Paused state JSON (for `WaitingForApproval`).
    pub paused_state: Option<Value>,
    /// Triggering incident UUID.
    pub triggered_by_incident_id: Option<String>,
    /// Triggering alert UUID.
    pub triggered_by_alert_id: Option<String>,
    /// Triggering telemetry exception UUID.
    pub triggered_by_telemetry_exception_id: Option<String>,
    /// Triggering AI insight UUID.
    pub triggered_by_ai_insight_id: Option<String>,
    /// Triggering auto-remediation suggestion UUID.
    pub triggered_by_auto_remediation_suggestion_id: Option<String>,
    /// Triggering security case UUID.
    pub triggered_by_security_case_id: Option<String>,
    /// Claiming AI agent UUID.
    pub ai_agent_id: Option<String>,
    /// Code-fix task type (`varchar(100)`).
    pub code_fix_task_type: Option<String>,
    /// Task context JSON.
    pub task_context: Option<Value>,
    /// Human verdict (`varchar(100)`).
    pub human_verdict: Option<String>,
    /// Timestamp of human verdict.
    pub human_verdict_at: Option<DateTime<Utc>>,
    /// User who recorded the human verdict.
    pub human_verdict_by_user_id: Option<String>,
    /// Auto grade (`varchar(100)`).
    pub auto_grade: Option<String>,
    /// Timestamp of auto grade.
    pub auto_grade_at: Option<DateTime<Utc>>,
    /// Short TL;DR (`varchar(500)`).
    pub analysis_tldr: Option<String>,
    /// Linked code repository UUID.
    pub code_repository_id: Option<String>,
    /// Run title (`varchar(500)`).
    pub title: Option<String>,
    /// Whether user input is required.
    pub needs_user_input: bool,
    /// Structured task outcome JSON.
    pub task_outcome: Option<Value>,
    /// Attempt count.
    pub attempt_count: i32,
    /// Selected LLM provider UUID.
    pub llm_provider_id: Option<String>,
    /// Model name (`varchar(100)`).
    pub model_name: Option<String>,
    /// LLM provider type (`varchar(100)`).
    pub llm_provider_type: Option<String>,
    /// Created UTC timestamp.
    pub created_at: DateTime<Utc>,
    /// Updated UTC timestamp.
    pub updated_at: DateTime<Utc>,
}

impl AiRunRecord {
    /// Constructs a new `AiRunRecord` with sensible defaults for the required fields.
    pub fn new(
        id: impl Into<String>,
        project_id: impl Into<String>,
        run_type: impl Into<String>,
        status: impl Into<String>,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: id.into(),
            project_id: project_id.into(),
            run_type: run_type.into(),
            status: status.into(),
            user_id: None,
            conversation_id: None,
            started_at: None,
            completed_at: None,
            last_heartbeat_at: None,
            llm_call_count: 0,
            tool_call_count: 0,
            total_tokens: 0,
            total_cost_in_usd_cents: 0,
            error_message: None,
            paused_state: None,
            triggered_by_incident_id: None,
            triggered_by_alert_id: None,
            triggered_by_telemetry_exception_id: None,
            triggered_by_ai_insight_id: None,
            triggered_by_auto_remediation_suggestion_id: None,
            triggered_by_security_case_id: None,
            ai_agent_id: None,
            code_fix_task_type: None,
            task_context: None,
            human_verdict: None,
            human_verdict_at: None,
            human_verdict_by_user_id: None,
            auto_grade: None,
            auto_grade_at: None,
            analysis_tldr: None,
            code_repository_id: None,
            title: None,
            needs_user_input: false,
            task_outcome: None,
            attempt_count: 0,
            llm_provider_id: None,
            model_name: None,
            llm_provider_type: None,
            created_at: now,
            updated_at: now,
        }
    }
}

/// Partial update patch for an `"AIRun"` row.
#[derive(Debug, Clone, Default)]
pub struct AiRunUpdate {
    /// New status.
    pub status: Option<String>,
    /// Start timestamp.
    pub started_at: Option<DateTime<Utc>>,
    /// Completion timestamp.
    pub completed_at: Option<DateTime<Utc>>,
    /// Heartbeat timestamp.
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    /// Updated LLM call count.
    pub llm_call_count: Option<i32>,
    /// Updated tool call count.
    pub tool_call_count: Option<i32>,
    /// Updated token count.
    pub total_tokens: Option<i32>,
    /// Updated cost in USD cents.
    pub total_cost_in_usd_cents: Option<i32>,
    /// Error message (`varchar(500)`).
    pub error_message: Option<String>,
    /// Paused state JSON.
    pub paused_state: Option<Value>,
    /// Short TL;DR (`varchar(500)`).
    pub analysis_tldr: Option<String>,
    /// Structured task outcome JSON.
    pub task_outcome: Option<Value>,
    /// Auto grade (`varchar(100)`).
    pub auto_grade: Option<String>,
    /// Timestamp of auto grade.
    pub auto_grade_at: Option<DateTime<Utc>>,
    /// Whether user input is required.
    pub needs_user_input: Option<bool>,
    /// Claiming AI agent UUID.
    pub ai_agent_id: Option<String>,
    /// Attempt count.
    pub attempt_count: Option<i32>,
}

/// A persisted event row in `"AIRunEvent"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiRunEventRecord {
    /// Event UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Owning `AIRun` UUID.
    pub ai_run_id: String,
    /// Optional user UUID.
    pub user_id: Option<String>,
    /// Monotonic per-run sequence number (`integer`).
    pub sequence: i32,
    /// Event type (`"RunStarted"`, `"ToolCallCompleted"`, `"ActionExecuted"`, `"ActionDenied"`, etc.).
    pub event_type: String,
    /// Tool name (`varchar(100)`).
    pub tool_name: Option<String>,
    /// Tool arguments JSON.
    pub tool_arguments: Option<Value>,
    /// Result summary JSON.
    pub result_summary: Option<Value>,
    /// Citation identifier (`varchar(100)`).
    pub citation_id: Option<String>,
    /// Event content payload JSON.
    pub content_payload: Option<Value>,
    /// Created UTC timestamp.
    pub created_at: DateTime<Utc>,
}

/// Input to append an event to `"AIRunEvent"`.
#[derive(Debug, Clone, Default)]
pub struct AppendRunEventInput {
    /// Optional explicit event UUID (generated if `None`).
    pub id: Option<String>,
    /// Project UUID.
    pub project_id: String,
    /// Owning `AIRun` UUID.
    pub ai_run_id: String,
    /// Optional user UUID.
    pub user_id: Option<String>,
    /// Optional explicit sequence (`None` auto-assigns `MAX(sequence) + 1`, starting at `0`).
    pub sequence: Option<i32>,
    /// Event type (`varchar(100)`).
    pub event_type: String,
    /// Optional tool name (`varchar(100)`).
    pub tool_name: Option<String>,
    /// Optional tool arguments JSON.
    pub tool_arguments: Option<Value>,
    /// Optional result summary JSON.
    pub result_summary: Option<Value>,
    /// Optional citation ID (`varchar(100)`).
    pub citation_id: Option<String>,
    /// Optional content payload JSON.
    pub content_payload: Option<Value>,
}

/// Input to record an operator approval/denial decision for a pending AI tool action.
#[derive(Debug, Clone, Default)]
pub struct ApprovalDecisionInput {
    /// Approval / tool action identifier.
    pub approval_id: String,
    /// Decision (`"approve"` or `"reject"`).
    pub decision: String,
    /// Optional project UUID (inferred from run/message when omitted).
    pub project_id: Option<String>,
    /// Optional `AIRun` UUID to append an `ActionExecuted` / `ActionDenied` event to.
    pub ai_run_id: Option<String>,
    /// Optional `AIConversationMessage` UUID whose `toolActions` JSONB should be updated.
    pub message_id: Option<String>,
    /// Optional tool name for the run event.
    pub tool_name: Option<String>,
    /// Optional deciding user UUID.
    pub user_id: Option<String>,
}

/// Result of recording an operator approval decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApprovalDecisionRecord {
    /// Approval identifier.
    pub approval_id: String,
    /// Decision recorded (`"approve"` or `"reject"`).
    pub decision: String,
    /// Event type written (`"ActionExecuted"` or `"ActionDenied"`).
    pub event_type: String,
    /// Created `AIRunEvent` UUID, when linked to an `AIRun`.
    pub event_id: Option<String>,
    /// Whether an `AIConversationMessage.toolActions` record was updated.
    pub message_updated: bool,
}

// ============================================================================
// Investigations (`AIRun` runType = 'Investigation' + `AIRunEvent`)
// ============================================================================

/// Input to atomically reserve and start an investigation run for a subject.
#[derive(Debug, Clone)]
pub struct BeginInvestigationInput {
    /// Optional explicit run UUID (generated if `None`).
    pub id: Option<String>,
    /// Project UUID.
    pub project_id: String,
    /// Subject kind (`"incident"` or `"alert"`).
    pub subject_kind: String,
    /// Subject UUID.
    pub subject_id: String,
    /// Optional run title (`varchar(500)`).
    pub title: Option<String>,
}

/// Input to finalize a running investigation with analysis, confidence, TL;DR, and evidence.
#[derive(Debug, Clone)]
pub struct CompleteInvestigationInput {
    /// Root cause analysis markdown.
    pub analysis: String,
    /// Confidence signal.
    pub confidence: ConfidenceSignal,
    /// Optional concise TL;DR.
    pub tldr: Option<InvestigationTldr>,
    /// Evidence items to persist as `AIRunEvent` rows.
    pub evidence: Vec<Value>,
}

// ============================================================================
// Auto-Remediation (`AutoRemediationSuggestion`, `AutoRemediationDecision`)
// ============================================================================

/// A persisted row from `"AutoRemediationSuggestion"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoRemediationSuggestionRecord {
    /// Suggestion UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Optional incident UUID.
    pub incident_id: Option<String>,
    /// Optional alert UUID.
    pub alert_id: Option<String>,
    /// Optional rule name snapshot (`varchar(100)`).
    pub rule_name_snapshot: Option<String>,
    /// Optional runbook UUID.
    pub runbook_id: Option<String>,
    /// Optional runbook name snapshot (`varchar(100)`).
    pub runbook_name_snapshot: Option<String>,
    /// Optional started runbook execution UUID (`AutoRemediationSuggestion.runbookExecutionId`).
    pub runbook_execution_id: Option<String>,
    /// Status (`"Planning"`, `"Suggested"`, `"Approved"`, `"AutoExecuted"`, `"Dismissed"`, `"NoneApplicable"`).
    pub status: String,
    /// Execution mode (`"Suggest"`, `"FullAuto"`).
    pub execution_mode: String,
    /// Suggestion type (`"Runbook"`, `"CommandPlan"`, `"McpToolCalls"`).
    pub suggestion_type: String,
    /// Rationale markdown.
    pub rationale_markdown: Option<String>,
    /// Linked `AIRun` UUID.
    pub ai_run_id: Option<String>,
    /// Command plan JSON.
    pub command_plan: Option<Value>,
    /// External MCP tool call plan JSON.
    pub mcp_tool_call_plan: Option<Value>,
    /// Approving user UUID.
    pub approved_by_user_id: Option<String>,
    /// Approval timestamp.
    pub approved_at: Option<DateTime<Utc>>,
    /// Dismissing user UUID.
    pub dismissed_by_user_id: Option<String>,
    /// Dismissal timestamp.
    pub dismissed_at: Option<DateTime<Utc>>,
    /// Saved-as-runbook UUID.
    pub saved_as_runbook_id: Option<String>,
    /// Created UTC timestamp.
    pub created_at: DateTime<Utc>,
    /// Updated UTC timestamp.
    pub updated_at: DateTime<Utc>,
}

impl AutoRemediationSuggestionRecord {
    /// Creates a new suggestion record with default `execution_mode = "Suggest"` and `suggestion_type = "Runbook"`.
    pub fn new(
        id: impl Into<String>,
        project_id: impl Into<String>,
        status: impl Into<String>,
    ) -> Self {
        let now = Utc::now();
        Self {
            id: id.into(),
            project_id: project_id.into(),
            incident_id: None,
            alert_id: None,
            rule_name_snapshot: None,
            runbook_id: None,
            runbook_name_snapshot: None,
            runbook_execution_id: None,
            status: status.into(),
            execution_mode: "Suggest".to_string(),
            suggestion_type: "Runbook".to_string(),
            rationale_markdown: None,
            ai_run_id: None,
            command_plan: None,
            mcp_tool_call_plan: None,
            approved_by_user_id: None,
            approved_at: None,
            dismissed_by_user_id: None,
            dismissed_at: None,
            saved_as_runbook_id: None,
            created_at: now,
            updated_at: now,
        }
    }
}

/// Partial update patch for an `"AutoRemediationSuggestion"` row.
#[derive(Debug, Clone, Default)]
pub struct AutoRemediationSuggestionUpdate {
    /// Updated status.
    pub status: Option<String>,
    /// Updated rationale markdown.
    pub rationale_markdown: Option<String>,
    /// Updated command plan JSON.
    pub command_plan: Option<Value>,
    /// Updated MCP tool call plan JSON.
    pub mcp_tool_call_plan: Option<Value>,
    /// Approving user UUID.
    pub approved_by_user_id: Option<String>,
    /// Approval timestamp.
    pub approved_at: Option<DateTime<Utc>>,
    /// Dismissing user UUID.
    pub dismissed_by_user_id: Option<String>,
    /// Dismissal timestamp.
    pub dismissed_at: Option<DateTime<Utc>>,
    /// Saved-as-runbook UUID.
    pub saved_as_runbook_id: Option<String>,
}

/// A persisted row from `"AutoRemediationDecision"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoRemediationDecisionRecord {
    /// Decision UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Optional incident UUID.
    pub incident_id: Option<String>,
    /// Optional alert UUID.
    pub alert_id: Option<String>,
    /// Lifecycle stage (`"WaitingForInvestigation"` or `"Evaluated"`).
    pub stage: String,
    /// Decision entries JSON array.
    pub entries: Option<Value>,
    /// Created UTC timestamp.
    pub created_at: DateTime<Utc>,
    /// Updated UTC timestamp.
    pub updated_at: DateTime<Utc>,
}

// ============================================================================
// Code-Fix Pull Requests (`AIAgentTaskPullRequest`)
// ============================================================================

/// A persisted pull request row from `"AIAgentTaskPullRequest"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestRecord {
    /// Record UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Optional AI agent UUID.
    pub ai_agent_id: Option<String>,
    /// Optional code repository UUID.
    pub code_repository_id: Option<String>,
    /// Linked code-fix `AIRun` UUID.
    pub ai_run_id: Option<String>,
    /// PR title (`varchar(100)`).
    pub title: String,
    /// Optional PR description.
    pub description: Option<String>,
    /// Pull request URL.
    pub pull_request_url: Option<String>,
    /// Pull request number (`integer` -> `i32`).
    pub pull_request_number: Option<i32>,
    /// External provider numeric PR ID (`bigint` -> `i64`).
    pub pull_request_id: Option<i64>,
    /// Lowercase PR state (`"open"`, `"closed"`, `"merged"`).
    pub pull_request_state: String,
    /// Head branch ref (`varchar(500)`).
    pub head_ref_name: Option<String>,
    /// Base branch ref (`varchar(500)`).
    pub base_ref_name: Option<String>,
    /// Repository organization name.
    pub repo_organization_name: Option<String>,
    /// Repository name (`varchar(100)`).
    pub repo_name: Option<String>,
    /// How the worker's build and test of the change went (`Passed`, `Failed` or
    /// `Skipped`), as it said (`runnerVerificationStatus`).
    #[serde(default)]
    pub runner_verification_status: Option<String>,
    /// What that verification says (`runnerVerificationSummary`, `varchar(500)`).
    #[serde(default)]
    pub runner_verification_summary: Option<String>,
    /// Whether a test reproduced the problem before the fix, as the worker said: kept with the
    /// row when it is made (`productionBaseline.reproduction`), and not read back with it.
    #[serde(skip)]
    pub reproduction: Option<Value>,
    /// Created UTC timestamp.
    pub created_at: DateTime<Utc>,
}

impl PullRequestRecord {
    /// Creates a new open pull request record (`pull_request_state = "open"`).
    pub fn new_open(
        id: impl Into<String>,
        project_id: impl Into<String>,
        title: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            project_id: project_id.into(),
            ai_agent_id: None,
            code_repository_id: None,
            ai_run_id: None,
            title: title.into(),
            description: None,
            pull_request_url: None,
            pull_request_number: None,
            pull_request_id: None,
            pull_request_state: "open".to_string(),
            head_ref_name: None,
            base_ref_name: None,
            repo_organization_name: None,
            repo_name: None,
            runner_verification_status: None,
            runner_verification_summary: None,
            reproduction: None,
            created_at: Utc::now(),
        }
    }
}

// ============================================================================
// AI Insights (`AIInsight`)
// ============================================================================

/// A persisted row from `"AIInsight"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiInsightRecord {
    /// Insight UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Insight type (`varchar(100)`).
    pub insight_type: String,
    /// Status (`"Detected"`, `"ActionRequired"`, `"FixOpened"`, `"Resolved"`, `"Dismissed"`).
    pub status: String,
    /// Severity (`varchar(100)`).
    pub severity: String,
    /// Deduplication fingerprint (`varchar(500)`).
    pub fingerprint: String,
    /// Title (`varchar(500)`).
    pub title: String,
    /// Detail markdown body.
    pub detail_markdown: String,
    /// Optional service name (`varchar(500)`).
    pub service_name: Option<String>,
    /// Optional evidence JSON.
    pub evidence: Option<Value>,
    /// First seen timestamp.
    pub first_seen_at: DateTime<Utc>,
    /// Last seen timestamp.
    pub last_seen_at: DateTime<Utc>,
    /// Occurrence count (`integer` -> `i32`).
    pub occurrence_count: i32,
    /// Triage `AIRun` UUID.
    pub triage_ai_run_id: Option<String>,
    /// Fix `AIRun` UUID.
    pub fix_ai_run_id: Option<String>,
    /// Triage summary markdown.
    pub triage_summary_markdown: Option<String>,
    /// Triage completion timestamp.
    pub triage_completed_at: Option<DateTime<Utc>>,
    /// Human verdict (`"Confirmed"`, `"Dismissed"`, etc.).
    pub human_verdict: Option<String>,
    /// Timestamp of human verdict.
    pub human_verdict_at: Option<DateTime<Utc>>,
    /// User who recorded the verdict.
    pub human_verdict_by_user_id: Option<String>,
    /// Optional classification (`varchar(100)`).
    pub classification: Option<String>,
}

/// One open `"AIInsight"` as the AI Insights highlights read it (`InsightHighlights.read`'s
/// select).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AiInsightHighlightRow {
    /// Insight UUID.
    pub id: String,
    /// Title.
    pub title: String,
    /// Insight type.
    pub insight_type: String,
    /// Severity.
    pub severity: String,
    /// What it is about by name, when the insight names it: a service, or a host, a cluster or
    /// another resource.
    pub service_name: Option<String>,
    /// Telemetry service UUID, when the insight is attributed to one.
    pub telemetry_service_id: Option<String>,
    /// The UUID of what it is about, whatever that is.
    pub resource_id: Option<String>,
    /// How many scans saw it.
    pub occurrence_count: Option<i64>,
    /// First seen timestamp.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// Last seen timestamp.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// The triage report, as written.
    pub triage_summary_markdown: Option<String>,
}

/// State transition action applied to an `"AIInsight"` row.
#[derive(Debug, Clone, PartialEq)]
pub enum AiInsightAction {
    /// Record an operator verdict (`humanVerdict`, `humanVerdictAt`, optional
    /// `humanVerdictByUserId`): `"Dismissed"` closes the insight, `"Confirmed"` reopens one
    /// closed as `"Dismissed"` and otherwise leaves its status alone.
    Verdict {
        /// Verdict string (e.g. `"Confirmed"`, `"Dismissed"`).
        verdict: String,
        /// Optional deciding user UUID.
        user_id: Option<String>,
    },
    /// Mark an open insight `"Resolved"`, stamping `"Confirmed"` (at, by) when it has no
    /// verdict yet; a closed (`"Resolved"`, `"Dismissed"`) insight is left as it is.
    Resolve {
        /// Optional resolving user UUID, stamped with the `"Confirmed"` verdict.
        user_id: Option<String>,
    },
    /// Bring a closed or a noted insight in front of people: to `"FixOpened"` (when it has a fix
    /// run) or `"ActionRequired"`, clearing its verdict and keeping when that was
    /// (`humanVerdictAt`), so nothing but a person puts it back. One that is in front of people is
    /// left as it is.
    Reopen {
        /// The closing of an insight that was only noted is undone: it is noted again
        /// (`"Detected"`), as if nobody had said anything about it.
        as_noted: bool,
    },
    /// Record AI triage output on the insight.
    RecordTriage {
        /// Optional triage `AIRun` UUID.
        triage_ai_run_id: Option<String>,
        /// Generated triage markdown summary.
        summary_markdown: String,
    },
}

// ============================================================================
// Security Cases (`SecurityCase`, `SecurityCaseAiAction`, `SecurityCaseEvidence`)
// ============================================================================

/// A persisted row from `"SecurityCaseEvidence"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseEvidenceRecord {
    /// Evidence UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Owning security case UUID.
    pub security_case_id: String,
    /// Evidence kind (`varchar(100)`).
    pub kind: String,
    /// Evidence name (`varchar(500)`).
    pub name: String,
    /// Optional description text.
    pub description: Option<String>,
    /// Optional external URL.
    pub url: Option<String>,
    /// Optional event UID (`varchar(500)`).
    pub event_uid: Option<String>,
    /// Optional event timestamp.
    pub event_time: Option<DateTime<Utc>>,
    /// Optional event snapshot JSON.
    pub event_snapshot: Option<Value>,
    /// Created UTC timestamp.
    pub created_at: DateTime<Utc>,
}

/// A persisted row from `"SecurityCaseAiAction"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseAiActionRecord {
    /// Action UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Owning security case UUID.
    pub security_case_id: String,
    /// Optional `AIRun` UUID.
    pub ai_run_id: Option<String>,
    /// Action kind (`varchar(100)` e.g. `"BlockAddress"`, `"TakeCase"`).
    pub kind: String,
    /// Action area (`varchar(100)` e.g. `"Edge"`, `"Case"`).
    pub area: Option<String>,
    /// Action mode (`varchar(100)` e.g. `"Ask"`, `"OnItsOwn"`).
    pub mode: Option<String>,
    /// Action status (`"Doing"`, `"Done"`, `"Asked"`, `"Declined"`, `"Left"`, `"Failed"`, `"Undone"`).
    pub status: String,
    /// Action reason (`"SettingAsks"`, `"Approved"`, `"DeclinedByPerson"`, etc.).
    pub reason: String,
    /// Optional step key (`varchar(100)`).
    pub step_key: Option<String>,
    /// Optional target (`varchar(500)`).
    pub target: Option<String>,
    /// Optional evidence JSON.
    pub evidence: Option<Value>,
    /// Optional report markdown.
    pub report: Option<String>,
    /// Timestamp when approval was requested.
    pub asked_at: Option<DateTime<Utc>>,
    /// Timestamp when a person decided.
    pub decided_at: Option<DateTime<Utc>>,
    /// Deciding user UUID.
    pub decided_by_user_id: Option<String>,
    /// Timestamp when execution finished.
    pub done_at: Option<DateTime<Utc>>,
}

/// Which registry a code-fix worker credential matched (`CodeFixAgentAuth.ts`).
///
/// Consumers writing `AIAgentTaskPullRequest.aiAgentId` MUST only populate the
/// column for `CodeFixAgentSource::AIAgent` because that column carries a real
/// foreign key to `"AIAgent"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum CodeFixAgentSource {
    /// Legacy project-scoped row in `"AIAgent"`.
    #[default]
    AIAgent,
    /// Project or global row in `"Runner"`.
    Runner,
}

/// Who asks for a queued code fix, for the repository's Runner choice (Node's
/// `CodeWorkerKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeWorkerKind {
    /// A Runner of a project's own: the runs of the repositories that pick it, those that
    /// follow the project's default Runner while it is that Runner, and runs whose
    /// repository is not known yet.
    ProjectRunner,
    /// An AI agent of a project's own: its project's runs of repositories that pick no
    /// Runner.
    ProjectAgent,
    /// A global Runner: the runs of repositories that pick no Runner, of every project that
    /// uses global Runners, unless the project's default Runner takes them.
    GlobalRunner,
    /// A server that does not authenticate its workers (a test's): the runs of the project
    /// the request names, by recipe and next attempt only.
    Unauthenticated,
}

/// What decides which queued code fixes a worker may take (Node's
/// `CodeFixClaimQueryFacts`): the claim and the queue count it autoscales on read the same
/// runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeFixClaimer {
    /// Who asks.
    pub kind: CodeWorkerKind,
    /// The worker's id (`"Runner"` or `"AIAgent"` `_id`), set on the run it takes.
    pub worker_id: Option<String>,
    /// The worker's project; every worker but a global Runner has one.
    pub project_id: Option<String>,
    /// The recipes it may be handed; a run with no recipe is `FixException`.
    pub claimable_task_types: Vec<String>,
    /// Whether global Runners stay out of repositories reached with their connection's own
    /// token (OneUptime Cloud, or `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY`).
    pub keeps_connection_repositories_off: bool,
    /// Whether the worker pushes with a token OneUptime makes for its run and has OneUptime
    /// open its pull requests (`codeFixCapabilities` names `serverOpensPullRequests`).
    pub pushes_with_run_tokens: bool,
}

/// Which worker a repository's AI work runs on (Node's `CodeRepositoryRunnerDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RepositoryRunnerDecision {
    /// The Runner the repository picks.
    Custom(String),
    /// The project's default Runner, which a repository that picks none follows.
    ProjectDefault(String),
    /// A global Runner: the repository picks none, and the project uses them.
    Global,
    /// Nothing: the project uses no global Runners.
    NoRunner,
}

impl RepositoryRunnerDecision {
    /// Decides as Node's `decideForRepository`: the Runner the repository picks; for one
    /// that picks none (and not the Global Runner), the project's default Runner; else a
    /// global Runner while the project uses them.
    pub fn decide(
        runner_id: Option<String>,
        is_global_runner_picked: Option<bool>,
        project_default_runner_id: Option<String>,
        project_uses_global_runners: bool,
    ) -> Self {
        if let Some(runner_id) = runner_id {
            return Self::Custom(runner_id);
        }
        if is_global_runner_picked != Some(true) {
            if let Some(default_runner) = project_default_runner_id {
                return Self::ProjectDefault(default_runner);
            }
        }
        if project_uses_global_runners {
            Self::Global
        } else {
            Self::NoRunner
        }
    }

    /// Whether the worker `kind`, `worker_id` works in the repository
    /// (`mayWorkInCodeRepository`). A server that does not authenticate its workers
    /// decides nothing.
    pub fn lets_work(&self, kind: CodeWorkerKind, worker_id: Option<&str>) -> bool {
        let is_worker = |runner_id: &str| {
            kind == CodeWorkerKind::ProjectRunner
                && worker_id.is_some_and(|id| id.trim().eq_ignore_ascii_case(runner_id.trim()))
        };
        match (self, kind) {
            (_, CodeWorkerKind::Unauthenticated) => true,
            (Self::Custom(runner_id), _) => is_worker(runner_id),
            (Self::ProjectDefault(runner_id), _) => {
                is_worker(runner_id) || kind == CodeWorkerKind::ProjectAgent
            }
            (Self::Global, _) => {
                matches!(
                    kind,
                    CodeWorkerKind::GlobalRunner | CodeWorkerKind::ProjectAgent
                )
            }
            (Self::NoRunner, _) => kind == CodeWorkerKind::ProjectAgent,
        }
    }
}

/// What a worker the repository does not pick is told (`CODE_REPOSITORY_RUNNER_TOKEN_REFUSAL`),
/// without naming the Runner it picks.
pub const CODE_REPOSITORY_RUNNER_TOKEN_REFUSAL: &str = "This repository's AI work runs on the Runner its settings in Code pick - the project's default Runner when they pick none - and that is not this Runner, so it was not given access to the repository. Start the task again: it goes to the repository's Runner.";

/// Registered AI agent or Runner credential record loaded from `"AIAgent"` or `"Runner"`.
#[derive(Clone, PartialEq, Eq)]
pub struct AiAgentRecord {
    /// Agent or Runner UUID (`"_id"`).
    pub id: String,
    /// Owning project UUID (`"projectId"`), `None` for a global Runner.
    pub project_id: Option<String>,
    /// Whether this agent/Runner is global (`isGlobalAIAgent` / `isGlobalRunner`).
    pub is_global_ai_agent: bool,
    /// Registry source (`AIAgent` vs `Runner`).
    pub source: CodeFixAgentSource,
    /// Stored secret key (plaintext or SHA-256 hex digest) used for constant-time auth.
    pub key: String,
}

impl AiAgentRecord {
    /// Whether this identity is a global Runner serving repositories across projects.
    pub fn is_global_runner(&self) -> bool {
        self.source == CodeFixAgentSource::Runner
            && self.is_global_ai_agent
            && self.project_id.is_none()
    }

    /// Returns `Some(&self.id)` ONLY when backed by an `"AIAgent"` row (safe for
    /// foreign keys targeting `"AIAgent"."_id"`).
    pub fn ai_agent_table_id(&self) -> Option<&str> {
        (self.source == CodeFixAgentSource::AIAgent).then_some(self.id.as_str())
    }
}

impl fmt::Debug for AiAgentRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiAgentRecord")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("is_global_ai_agent", &self.is_global_ai_agent)
            .field("source", &self.source)
            .field("key", &"[REDACTED]")
            .finish()
    }
}

/// Exception + owning service details served by `POST /api/ai-agent-data/get-exception-details`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeFixExceptionDetails {
    /// `"TelemetryException"."_id"`.
    pub id: String,
    /// `"TelemetryException"."projectId"`.
    pub project_id: String,
    /// Exception message.
    pub message: String,
    /// Exception stack trace.
    pub stack_trace: String,
    /// Exception type / class name.
    pub exception_type: String,
    /// Exception fingerprint.
    pub fingerprint: Option<String>,
    /// Optional AI classification label.
    pub ai_classification: Option<String>,
    /// Optional owning `"Service"."_id"`.
    pub service_id: Option<String>,
    /// Optional owning `"Service"."name"`.
    pub service_name: Option<String>,
    /// Optional owning `"Service"."description"`.
    #[serde(default)]
    pub service_description: Option<String>,
    /// Optional owning `"Service"."serviceLanguage"`.
    pub service_language: Option<String>,
    /// Optional `"Service"."repositoryUrl"`.
    pub service_repository_url: Option<String>,
    /// `"TelemetryException"."primaryEntityId"`: the service whose source maps its frames
    /// resolve through.
    #[serde(default)]
    pub primary_entity_id: Option<String>,
    /// The releases it was first and last seen in.
    #[serde(default)]
    pub first_seen_in_release: Option<String>,
    #[serde(default)]
    pub last_seen_in_release: Option<String>,
}

/// Connected code repository metadata (plus optional encrypted/decrypted access
/// credentials) loaded from `"CodeRepository"` and `"CodeRepositoryConnection"`.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct CodeFixRepositoryRecord {
    /// `"CodeRepository"."_id"`.
    pub id: String,
    /// `"CodeRepository"."projectId"`.
    pub project_id: String,
    /// Display name.
    pub name: String,
    /// Host provider (e.g. `"GitHub"`, `"GitLab"`).
    pub repository_hosted_at: String,
    /// Organization / owner name.
    pub organization_name: String,
    /// Repository slug / name.
    pub repository_name: String,
    /// Optional clone / web URL.
    pub repository_url: Option<String>,
    /// Default base branch (e.g. `"main"`).
    pub main_branch_name: String,
    /// Optional setup command (zeroed for global Runners).
    pub setup_command: Option<String>,
    /// Optional build command (zeroed for global Runners).
    pub build_command: Option<String>,
    /// Optional test command (zeroed for global Runners).
    pub test_command: Option<String>,
    /// Optional open-fix-PR cap configured on the repository.
    pub max_open_fix_pull_requests: Option<i32>,
    /// Optional GitHub App installation ID.
    pub github_app_installation_id: Option<String>,
    /// Optional GitLab project ID.
    pub gitlab_project_id: Option<String>,
    /// Optional decrypted repository token (`"CodeRepository"."secretToken"`).
    pub secret_token: Option<String>,
    /// Optional `"CodeRepositoryConnection"."provider"`.
    pub connection_provider: Option<String>,
    /// Optional `"CodeRepositoryConnection"."hostUrl"`.
    pub connection_host_url: Option<String>,
    /// Optional decrypted `"CodeRepositoryConnection"."credentials"` JSON/token.
    pub connection_credentials: Option<String>,
}

impl fmt::Debug for CodeFixRepositoryRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeFixRepositoryRecord")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("name", &self.name)
            .field("repository_hosted_at", &self.repository_hosted_at)
            .field("organization_name", &self.organization_name)
            .field("repository_name", &self.repository_name)
            .field("main_branch_name", &self.main_branch_name)
            .field(
                "max_open_fix_pull_requests",
                &self.max_open_fix_pull_requests,
            )
            .field(
                "secret_token",
                &self.secret_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field(
                "connection_credentials",
                &self.connection_credentials.as_ref().map(|_| "[REDACTED]"),
            )
            .finish()
    }
}

// ============================================================================
// Unified Async Persistence Trait (`AiPipelineStore`)
// ============================================================================

/// Async persistence backend for all `ou_ai::pipelines` operations.
///
/// Implemented on PostgreSQL ([`super::PgAiPipelinesStore`]) over Node's schema for
/// production deployments, and in memory (`InMemoryAiPipelinesStore`, gated behind
/// `#[cfg(any(test, feature = "testkit"))]`) for unit tests.
#[async_trait]
pub trait AiPipelineStore: Send + Sync + fmt::Debug {
    // --- Conversations & Messages ---

    /// Creates or updates a conversation in `"AIConversation"`.
    async fn upsert_conversation(
        &self,
        input: UpsertConversationInput,
    ) -> Result<ConversationRecord, DbError>;

    /// Persists a user or assistant message in `"AIConversationMessage"`.
    async fn create_conversation_message(
        &self,
        input: CreateConversationMessageInput,
    ) -> Result<ConversationMessageRecord, DbError>;

    /// Fetches a conversation along with its messages and latest run summary.
    async fn get_conversation(
        &self,
        conversation_id: &str,
    ) -> Result<Option<ConversationRecord>, DbError>;

    /// Fetches a single conversation message by ID.
    async fn get_conversation_message(
        &self,
        message_id: &str,
    ) -> Result<Option<ConversationMessageRecord>, DbError>;

    /// Updates a conversation's title, returning whether a matching row existed.
    async fn rename_conversation(
        &self,
        conversation_id: &str,
        title: &str,
    ) -> Result<bool, DbError>;

    /// Records `userFeedback` on an `"AIConversationMessage"`, returning whether a row matched.
    async fn record_message_feedback(
        &self,
        message_id: &str,
        feedback: &str,
    ) -> Result<bool, DbError>;

    // --- Runs & Events ---

    /// Inserts a new `"AIRun"` row.
    async fn create_run(&self, run: AiRunRecord) -> Result<AiRunRecord, DbError>;

    /// Fetches an `"AIRun"` by ID.
    async fn get_run(&self, run_id: &str) -> Result<Option<AiRunRecord>, DbError>;

    /// Applies a partial update to an `"AIRun"` row.
    async fn update_run(
        &self,
        run_id: &str,
        update: AiRunUpdate,
    ) -> Result<Option<AiRunRecord>, DbError>;

    /// Marks an `"AIRun"` as `status = 'Cancelled'` with `completedAt = CURRENT_TIMESTAMP`.
    async fn cancel_run(&self, run_id: &str) -> Result<bool, DbError>;

    /// Returns whether a run has been cancelled.
    async fn is_run_cancelled(&self, run_id: &str) -> Result<bool, DbError>;

    /// Appends an `"AIRunEvent"` row, auto-assigning the next `sequence` when `None`.
    async fn append_run_event(
        &self,
        event: AppendRunEventInput,
    ) -> Result<AiRunEventRecord, DbError>;

    /// Lists all non-deleted `"AIRunEvent"` rows for a run ordered by `sequence ASC`.
    async fn list_run_events(&self, run_id: &str) -> Result<Vec<AiRunEventRecord>, DbError>;

    /// Records an approval decision as an `ActionExecuted`/`ActionDenied` event and updates
    /// the linked message's `toolActions` state when available.
    async fn record_approval_decision(
        &self,
        input: ApprovalDecisionInput,
    ) -> Result<ApprovalDecisionRecord, DbError>;

    // --- Investigations ---

    /// Checks whether an active (`Queued` or `Running`) investigation exists for `(subject_kind, subject_id)`.
    async fn has_active_investigation(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<bool, DbError>;

    /// Atomically checks for an active investigation on `(subject_kind, subject_id)` and,
    /// if none is active, creates a new `Running` investigation `"AIRun"` and returns it.
    /// Returns `Ok(None)` if another investigation is already active for the subject.
    async fn try_begin_investigation(
        &self,
        input: BeginInvestigationInput,
    ) -> Result<Option<AiRunRecord>, DbError>;

    /// Finalizes a running investigation with analysis, confidence, TL;DR, and evidence events.
    async fn complete_investigation(
        &self,
        investigation_id: &str,
        input: CompleteInvestigationInput,
    ) -> Result<Option<InvestigationRecord>, DbError>;

    /// Marks an active investigation as `Error` so the subject lock is released.
    async fn fail_investigation(
        &self,
        investigation_id: &str,
        error_message: &str,
    ) -> Result<bool, DbError>;

    /// Persists a completed or queued `InvestigationRecord` directly (run + evidence events).
    async fn create_investigation(
        &self,
        record: InvestigationRecord,
    ) -> Result<InvestigationRecord, DbError>;

    /// Loads an investigation by run ID along with its evidence events.
    async fn get_investigation(
        &self,
        investigation_id: &str,
    ) -> Result<Option<InvestigationRecord>, DbError>;

    /// Finds the latest investigation for `("incident" | "alert", subject_id)`.
    async fn find_investigation_by_subject(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<Option<InvestigationRecord>, DbError>;

    /// Appends a single evidence payload as an `"AIRunEvent"` for an investigation.
    async fn append_investigation_evidence(
        &self,
        investigation_id: &str,
        project_id: &str,
        evidence: Value,
    ) -> Result<AiRunEventRecord, DbError>;

    /// Lists evidence items for an investigation (`None` if the investigation does not exist).
    async fn list_investigation_evidence(
        &self,
        investigation_id: &str,
    ) -> Result<Option<Vec<Value>>, DbError>;

    /// Records `humanVerdict` and `humanVerdictAt` on an investigation `"AIRun"`.
    async fn record_investigation_verdict(
        &self,
        investigation_id: &str,
        verdict: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError>;

    // --- Auto-Remediation ---

    /// Creates a new `"AutoRemediationSuggestion"` row.
    async fn create_remediation_suggestion(
        &self,
        suggestion: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError>;

    /// Inserts or updates an `"AutoRemediationSuggestion"` row by ID.
    async fn upsert_remediation_suggestion(
        &self,
        suggestion: AutoRemediationSuggestionRecord,
    ) -> Result<AutoRemediationSuggestionRecord, DbError>;

    /// Fetches an `"AutoRemediationSuggestion"` by ID.
    async fn get_remediation_suggestion(
        &self,
        suggestion_id: &str,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError>;

    /// Applies a partial update to an `"AutoRemediationSuggestion"`.
    async fn update_remediation_suggestion(
        &self,
        suggestion_id: &str,
        update: AutoRemediationSuggestionUpdate,
    ) -> Result<Option<AutoRemediationSuggestionRecord>, DbError>;

    /// Creates an `"AutoRemediationDecision"` row.
    async fn create_remediation_decision(
        &self,
        decision: AutoRemediationDecisionRecord,
    ) -> Result<AutoRemediationDecisionRecord, DbError>;

    /// Fetches an `"AutoRemediationDecision"` by ID.
    async fn get_remediation_decision(
        &self,
        decision_id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError>;

    /// Finds the most recent `"AutoRemediationDecision"` for `("incident" | "alert", subject_id)`.
    async fn find_latest_remediation_decision_for_subject(
        &self,
        subject_kind: &str,
        subject_id: &str,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError>;

    /// Updates stage and/or entries on an `"AutoRemediationDecision"`.
    async fn update_remediation_decision(
        &self,
        decision_id: &str,
        stage: &str,
        entries: Option<Value>,
    ) -> Result<Option<AutoRemediationDecisionRecord>, DbError>;

    /// Atomic settle-once CAS handoff: transitions `"AutoRemediationDecision"` from
    /// `stage = 'WaitingForInvestigation'` to `'Evaluated'` scoped to `project_id`,
    /// returning `true` only to the winner.
    async fn try_settle_remediation_decision(
        &self,
        decision_id: &str,
        project_id: &str,
        entries: Option<Value>,
    ) -> Result<bool, DbError>;

    /// Optional in-process handoff handle used only by the in-memory test store.
    fn local_remediation_handoff(
        &self,
        _investigation_id: &str,
    ) -> Option<Arc<RemediationHandoff>> {
        None
    }

    // --- Code-Fix Tasks & Pull Requests ---

    /// Creates a code-fix `"AIRun"` (`runType = 'CodeFix'`).
    async fn create_code_fix_task(
        &self,
        task: CodeFixTaskRecord,
    ) -> Result<CodeFixTaskRecord, DbError>;

    /// Fetches a code-fix `"AIRun"` by ID.
    async fn get_code_fix_task(&self, task_id: &str) -> Result<Option<CodeFixTaskRecord>, DbError>;

    /// Finds the latest code-fix `"AIRun"` matching a source exception/incident/investigation ID.
    async fn find_code_fix_task_by_source_id(
        &self,
        source_id: &str,
    ) -> Result<Option<CodeFixTaskRecord>, DbError>;

    /// Peeks the oldest queued code-fix task (`status = 'Queued'`).
    async fn get_pending_code_fix_task(
        &self,
        project_id: Option<&str>,
    ) -> Result<Option<CodeFixTaskRecord>, DbError>;

    /// How many queued code fixes `claimer` may take now (Node's
    /// `countClaimableCodeFixRuns`): by the same rule as the claim.
    async fn count_claimable_code_fix_runs(&self, claimer: &CodeFixClaimer)
        -> Result<u64, DbError>;

    /// Which worker the repository's AI work runs on, or `None` where the store keeps no
    /// Runner choice (the in-memory store) or has no such repository.
    async fn repository_runner_decision(
        &self,
        repository_id: &str,
    ) -> Result<Option<RepositoryRunnerDecision>, DbError> {
        let _ = repository_id;
        Ok(None)
    }

    /// Takes the oldest queued code fix `claimer` may take now (Node's
    /// `claimNextQueuedCodeFixRun`): `Queued` -> `Running` once, whoever else asks at
    /// the same moment, never before its next attempt is due, and only where the
    /// repository's Runner choice lets the worker work.
    async fn claim_next_code_fix_run(
        &self,
        claimer: &CodeFixClaimer,
    ) -> Result<Option<CodeFixTaskRecord>, DbError>;

    /// Ends a code fix as its worker reported it: `Running` -> `end.status` once, whoever
    /// else ends it at the same moment, with what it came to
    /// (`AIRunService.attemptStatusTransition`). Whether it did: a run that ended already -
    /// cancelled, or swept as stale - keeps its own outcome.
    async fn finish_code_fix_run(&self, run_id: &str, end: &CodeFixRunEnd)
        -> Result<bool, DbError>;

    /// Queues a code fix again for its next attempt when its `failure` is one trying again
    /// can fix and it has written nothing yet (`CodeFixAutoRetry.tryAgainLater`): the note
    /// its conversation gets, or none when it should fail now.
    async fn retry_code_fix_run(
        &self,
        run_id: &str,
        failure: &str,
    ) -> Result<Option<String>, DbError> {
        let _ = (run_id, failure);
        Ok(None)
    }

    /// Updates `"AIRun"."lastHeartbeatAt"` of a run that is `Running`, so a chatty worker is
    /// not swept as stale.
    async fn touch_run_heartbeat(&self, run_id: &str, at: DateTime<Utc>) -> Result<bool, DbError> {
        let _ = (run_id, at);
        Ok(false)
    }

    /// Reserves one production telemetry tool call on a `Running` code-fix run claimed by
    /// `agent_id` (`AIRunService.reserveCodeAgentToolCall`): one conditional `UPDATE` incrementing
    /// `"toolCallCount"` while it is below `max_tool_calls` (when set), so neither a restarted
    /// worker nor concurrent calls can exceed the project's limit.
    async fn reserve_code_agent_tool_call(
        &self,
        run_id: &str,
        agent_id: Option<&str>,
        max_tool_calls: Option<u64>,
    ) -> Result<bool, DbError> {
        let _ = (run_id, agent_id, max_tool_calls);
        Ok(false)
    }

    /// Links `"AIRun"."codeRepositoryId"` to `code_repository_id` when not already linked.
    async fn link_run_to_repository(
        &self,
        run_id: &str,
        code_repository_id: &str,
    ) -> Result<bool, DbError> {
        let _ = (run_id, code_repository_id);
        Ok(false)
    }

    /// Loads a `"TelemetryException"` + owning `"Service"` for `/api/ai-agent-data/get-exception-details`.
    async fn get_telemetry_exception_details(
        &self,
        exception_id: &str,
    ) -> Result<Option<CodeFixExceptionDetails>, DbError> {
        let _ = exception_id;
        Ok(None)
    }

    /// The active (`Running`) `CodeFix` run that `agent_id` holds in `project_id`, for a worker
    /// that names none (Node's `AIAgentDataAPI.holdsRunOfProject`): a fix of `exception_id`, where
    /// one is given; in `code_repository_id`, where one is given, or without a repository yet. Of
    /// several it is the one in that repository, or else the last that was started.
    async fn active_code_fix_run_of_agent(
        &self,
        agent_id: &str,
        project_id: &str,
        exception_id: Option<&str>,
        code_repository_id: Option<&str>,
    ) -> Result<Option<String>, DbError> {
        let _ = (agent_id, project_id, exception_id, code_repository_id);
        Ok(None)
    }

    /// Lists non-deleted `"CodeRepository"` rows for `project_id`.
    async fn list_project_code_repositories(
        &self,
        project_id: &str,
    ) -> Result<Vec<CodeFixRepositoryRecord>, DbError> {
        let _ = project_id;
        Ok(Vec::new())
    }

    /// Loads one non-deleted `"CodeRepository"` (plus joined `"CodeRepositoryConnection"`) by ID.
    async fn get_code_repository(
        &self,
        code_repository_id: &str,
    ) -> Result<Option<CodeFixRepositoryRecord>, DbError> {
        let _ = code_repository_id;
        Ok(None)
    }

    /// Records a pull request in `"AIAgentTaskPullRequest"` and updates `"AIRun"."taskOutcome"` when linked.
    async fn record_pull_request(
        &self,
        pr: PullRequestRecord,
    ) -> Result<PullRequestRecord, DbError>;

    /// Records a pull request a code host opened for a run, once
    /// (`CodeFixPullRequestRecord.record`): when the run recorded this pull request (its
    /// repository and number) already, that row is answered with `false` and nothing is
    /// written; else the row is written, the run's `taskOutcome` names it and the run is
    /// linked to the repository if it names none, and it is answered with `true`.
    ///
    /// Only what the host answered is recorded here: no pull request is ever made up.
    async fn record_opened_pull_request(
        &self,
        pr: PullRequestRecord,
    ) -> Result<(PullRequestRecord, bool), DbError>;

    /// The pull request a run recorded in a repository, if it recorded one
    /// (`CodeFixPullRequestOpener.findRecordedPullRequest`): a run opens one per repository.
    async fn find_recorded_pull_request(
        &self,
        ai_run_id: &str,
        code_repository_id: &str,
    ) -> Result<Option<PullRequestRecord>, DbError> {
        let _ = (ai_run_id, code_repository_id);
        Ok(None)
    }

    /// The GitHub App installation the project is bound to (`Project.gitHubAppInstallationId`,
    /// `GitHubInstallationBinding.getBoundInstallationId`), if any: the one installation
    /// OneUptime acts through for the project's repositories.
    async fn project_github_installation_id(
        &self,
        project_id: &str,
    ) -> Result<Option<String>, DbError> {
        let _ = project_id;
        Ok(None)
    }

    /// Updates `pullRequestState` on `"AIAgentTaskPullRequest"` (e.g. `"closed"`, `"merged"`).
    async fn update_pull_request_state(
        &self,
        pull_request_record_id: &str,
        state: &str,
    ) -> Result<bool, DbError>;

    /// Counts open pull requests (`pullRequestState = 'open'`) for a repository by org/name.
    async fn count_open_pull_requests_for_repo(
        &self,
        project_id: Option<&str>,
        repo_org: &str,
        repo_name: &str,
    ) -> Result<usize, DbError>;

    /// Counts open pull requests (`pullRequestState = 'open'`) for a `CodeRepository` by ID
    /// (`OpenPullRequestCap.checkForRepository`).
    async fn count_open_pull_requests_for_code_repository(
        &self,
        code_repository_id: &str,
    ) -> Result<usize, DbError>;

    /// Loads a non-deleted `"AIAgent"` credential record by ID for constant-time key verification.
    async fn get_ai_agent(&self, ai_agent_id: &str) -> Result<Option<AiAgentRecord>, DbError>;

    /// Loads the credential record of a `"Runner"` that may do code fixes by its ID: a global one
    /// a master admin did not turn them off for (`canRunCodeFixes`), or a project's own that a
    /// code repository works on; never the Kubernetes agent's.
    async fn get_runner_for_code_fix(
        &self,
        runner_id: &str,
    ) -> Result<Option<AiAgentRecord>, DbError> {
        let _ = runner_id;
        Ok(None)
    }

    /// Records a heartbeat by updating `"AIAgent"."lastAlive"` alone: its `connectionStatus` is
    /// `AIAgent:UpdateConnectionStatus`'s.
    async fn heartbeat_ai_agent(
        &self,
        ai_agent_id: &str,
        at: DateTime<Utc>,
    ) -> Result<bool, DbError>;

    /// Records a heartbeat by updating `"Runner"."lastAlive"` and `"connectionStatus"`.
    async fn heartbeat_runner(&self, runner_id: &str, at: DateTime<Utc>) -> Result<bool, DbError> {
        let _ = (runner_id, at);
        Ok(false)
    }

    // --- AI Insights ---

    /// Creates a new `"AIInsight"` row.
    async fn create_insight(&self, insight: AiInsightRecord) -> Result<AiInsightRecord, DbError>;

    /// Fetches an `"AIInsight"` by ID.
    async fn get_insight(&self, insight_id: &str) -> Result<Option<AiInsightRecord>, DbError>;

    /// Applies a verdict, resolve, reopen, or triage update to an `"AIInsight"`.
    async fn apply_insight_action(
        &self,
        insight_id: &str,
        action: AiInsightAction,
    ) -> Result<Option<AiInsightRecord>, DbError>;

    /// The project's insights in front of people (`ActionRequired`, `FixOpened`; what is only
    /// noted is not), newest seen first (`lastSeenAt` descending, then `_id`), at most `limit` of
    /// them (`InsightHighlights.read`). With `caller`, they are read under the caller's own
    /// permissions where the store can apply them, so a caller whose grants reach only the
    /// services they own hears only about those (`AIInsight` is owned through its service).
    async fn list_asking_insights(
        &self,
        project_id: &str,
        caller: Option<&ou_db_pg::InteractionProps>,
        limit: u32,
    ) -> Result<Vec<AiInsightHighlightRow>, DbError>;

    // --- Security Cases ---

    /// Persists AI triage output on `"SecurityCase"`.
    async fn record_security_case_triage(
        &self,
        case_id: &str,
        project_id: &str,
        triage_summary: &str,
        ai_verdict: Option<&str>,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError>;

    /// Fetches AI triage/response state for a `"SecurityCase"`.
    async fn get_security_case_ai(
        &self,
        case_id: &str,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError>;

    /// Adds a row to `"SecurityCaseEvidence"`.
    async fn add_security_case_evidence(
        &self,
        evidence: SecurityCaseEvidenceRecord,
    ) -> Result<SecurityCaseEvidenceRecord, DbError>;

    /// Lists non-deleted evidence rows in `"SecurityCaseEvidence"` for a case.
    async fn list_security_case_evidence(
        &self,
        case_id: &str,
    ) -> Result<Vec<SecurityCaseEvidenceRecord>, DbError>;

    /// Marks a `"SecurityCase"` as taken over by a human operator (`HandedToPeople` / `TakenOver`).
    async fn take_over_security_case(
        &self,
        case_id: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError>;

    /// Ends any AI hold on `"SecurityCase"` with `aiHoldOutcome = 'PageNow'`.
    async fn page_now_security_case(
        &self,
        case_id: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError>;

    /// Creates a row in `"SecurityCaseAiAction"`.
    async fn create_security_case_ai_action(
        &self,
        action: SecurityCaseAiActionRecord,
    ) -> Result<SecurityCaseAiActionRecord, DbError>;

    /// Applies an operator `"approve"` or `"reject"` decision to a `"SecurityCaseAiAction"`.
    async fn decide_security_case_ai_action(
        &self,
        case_id: &str,
        action_id: &str,
        decision: &str,
        user_id: Option<&str>,
    ) -> Result<Option<SecurityCaseAiActionRecord>, DbError>;

    // --- Global LLMs ---

    /// Lists global LLM providers (`isGlobalLlm = true`).
    async fn list_global_llms(&self) -> Result<Vec<GlobalLlmEntry>, DbError>;

    /// Lists selectable chat providers for an optional project (project providers + global providers).
    async fn list_chat_providers(
        &self,
        project_id: Option<&str>,
    ) -> Result<Vec<GlobalLlmEntry>, DbError>;

    /// Returns the underlying PostgreSQL pool if this store is Postgres-backed.
    fn pg_pool(&self) -> Option<&sqlx::PgPool> {
        None
    }

    /// The model service the store reads records through as a person (Node's services with
    /// the caller's props), if it holds one.
    fn pg_service(&self) -> Option<std::sync::Arc<ou_db_pg::PgService>> {
        None
    }

    /// Returns `(encryption_secret, previous_encryption_secret)` if configured on this store.
    fn encryption_keys(&self) -> Option<(&str, Option<&str>)> {
        None
    }
}

/// Applies an approval/denial status update to a message's `toolActions` JSONB array.
pub(crate) fn apply_tool_action_decision(
    existing: Option<Value>,
    approval_id: &str,
    status: &str,
    tool_name: Option<&str>,
) -> Value {
    let mut actions = match existing {
        Some(Value::Array(items)) => items,
        _ => Vec::new(),
    };
    let mut updated = false;
    for item in &mut actions {
        if let Some(obj) = item.as_object_mut() {
            let matches_id = obj
                .get("id")
                .or_else(|| obj.get("approvalId"))
                .and_then(Value::as_str)
                == Some(approval_id);
            if matches_id {
                obj.insert("status".to_string(), Value::String(status.to_string()));
                updated = true;
            }
        }
    }
    if !updated {
        actions.push(json!({
            "id": approval_id,
            "toolName": tool_name,
            "status": status,
        }));
    }
    Value::Array(actions)
}

#[cfg(test)]
mod tests {
    use super::*;

    const PICKED: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    const OTHER: &str = "7c9e6679-7425-40de-944b-e07fc1f90ae7";

    #[test]
    fn a_repository_works_on_the_runner_it_picks_else_the_default_else_a_global_one() {
        let decide = |runner: Option<&str>,
                      global_picked: Option<bool>,
                      default: Option<&str>,
                      uses_global: bool| {
            RepositoryRunnerDecision::decide(
                runner.map(ToString::to_string),
                global_picked,
                default.map(ToString::to_string),
                uses_global,
            )
        };
        assert_eq!(
            decide(Some(PICKED), Some(true), Some(OTHER), true),
            RepositoryRunnerDecision::Custom(PICKED.to_string())
        );
        assert_eq!(
            decide(None, None, Some(OTHER), true),
            RepositoryRunnerDecision::ProjectDefault(OTHER.to_string())
        );
        assert_eq!(
            decide(None, Some(true), Some(OTHER), true),
            RepositoryRunnerDecision::Global
        );
        assert_eq!(
            decide(None, None, None, false),
            RepositoryRunnerDecision::NoRunner
        );
    }

    #[test]
    fn only_the_worker_the_repository_picks_works_in_it() {
        use CodeWorkerKind::{GlobalRunner, ProjectAgent, ProjectRunner, Unauthenticated};
        let custom = RepositoryRunnerDecision::Custom(PICKED.to_string());
        assert!(custom.lets_work(ProjectRunner, Some(&PICKED.to_uppercase())));
        assert!(!custom.lets_work(ProjectRunner, Some(OTHER)));
        assert!(!custom.lets_work(ProjectAgent, Some(PICKED)));
        assert!(!custom.lets_work(GlobalRunner, Some(PICKED)));
        let default = RepositoryRunnerDecision::ProjectDefault(PICKED.to_string());
        assert!(default.lets_work(ProjectRunner, Some(PICKED)));
        assert!(default.lets_work(ProjectAgent, Some(OTHER)));
        assert!(!default.lets_work(GlobalRunner, None));
        assert!(RepositoryRunnerDecision::Global.lets_work(GlobalRunner, None));
        assert!(!RepositoryRunnerDecision::Global.lets_work(ProjectRunner, Some(PICKED)));
        assert!(RepositoryRunnerDecision::NoRunner.lets_work(ProjectAgent, None));
        assert!(!RepositoryRunnerDecision::NoRunner.lets_work(GlobalRunner, None));
        assert!(RepositoryRunnerDecision::NoRunner.lets_work(Unauthenticated, None));
    }
}

#[cfg(test)]
#[path = "pipelines_tests.rs"]
mod coverage_tests;
