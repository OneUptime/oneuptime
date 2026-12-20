//! AI domain pipelines and HTTP endpoints (`ou-ai`):
//! Ask AI Chat, SRE Investigations, Postmortems & Notes, AI Insights & Exceptions,
//! Auto-Remediation, Security AI, Code-Fix Server APIs, Billing/Usage, LLM Providers,
//! and External MCP Servers.

#[cfg(any(test, feature = "testkit"))]
use crate::agentic::InMemoryObservabilityExecutor;
use crate::agentic::{AgenticStepRunner, LlmCompletionBackend, ObservabilityToolExecutor};
use crate::api::{
    AI_RECHARGE_PERMISSIONS, AUTHENTICATION_REQUIRED_MESSAGE, NOT_AUTHORIZED_FOR_PROJECT_MESSAGE,
};
use crate::ask_ai;
use crate::auto_remediation::approval::{Approver, Decision, Person};
use crate::auto_remediation::cloud_dry_run;
use crate::auto_remediation::command_plan::CommandPlan;
use crate::auto_remediation::pull_request_notes::PullRequestOpened;
use crate::auto_remediation::suggestion::Subject;
use crate::billing::AiBilling;
use crate::code_fix::agent_completion::{
    answer_limits, evaluate_run_limits, legacy_budget, CodeAgentLimitDecision, CodeAgentRunUsage,
    CodeRunLimits,
};
use crate::code_fix::agent_telemetry::{
    clip_output, describe_limits, evaluate_tool_call, failed_read_output, not_counted_refusal,
    TELEMETRY_TOOL_TIMEOUT,
};
use crate::code_fix::agent_telemetry_tools::{
    is_known_tool as is_code_agent_telemetry_tool,
    prepare_tool as prepare_code_agent_telemetry_tool,
    tool_definitions as code_agent_telemetry_tool_definitions,
    unknown_tool_message as unknown_code_agent_telemetry_tool_message,
    CodeAgentTelemetryToolOutput, TelemetryToolStores,
};
use crate::code_fix::github_review::{
    parse_review_comments, CiRepairTaskContext, CodeHostPullRequestTaskContext, GitHubTaskContext,
    BODY_REQUIRED_MESSAGE, CONNECTION_NOT_REACHABLE_MESSAGE,
    GITHUB_APP_NOT_CONFIGURED_TO_READ_MESSAGE, MAX_CONVERSATION_COMMENTS, MAX_PULL_REQUEST_FILES,
    MAX_REVIEW_BODY_LENGTH, NOT_A_GITHUB_TASK_MESSAGE, NOT_A_REVIEW_MESSAGE,
    REPOSITORY_NO_LONGER_CONNECTED_MESSAGE, REVIEW_COMMAND,
};
use crate::code_fix::github_run_reply::with_opened_pull_request_urls;
use crate::code_fix::pull_request_opener::{
    self, is_branch_of_run, FixPullRequestRequest, OpenedFix, ASKED_IN_ANOTHER_REPOSITORY_MESSAGE,
    GITHUB_APP_NOT_CONFIGURED_MESSAGE, GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE,
    NOT_THE_RUNS_BRANCH_MESSAGE, NO_TASK_MESSAGE, OPENS_NO_PULL_REQUEST_MESSAGE,
    REPOSITORY_NOT_IN_PROJECT_MESSAGE, TASK_NOT_FOUND_MESSAGE,
};
use crate::code_fix::pull_request_record::{self, ReportedPullRequest};
use crate::code_fix::run_outcome::read_code_task_outcome;
use crate::code_fix::runner_token::{
    github_token_scope, opens_pull_requests_through_server, read_supported_code_hosts,
    RunnerTokenDecision, RunnerTokenRequest, SUPPORTED_CODE_HOSTS_FIELD,
};
use crate::code_fix::subject_task_details;
use crate::code_fix::suggested_fixes::SuggestedFixes;
use crate::code_fix::telemetry_scope::{
    CodeAgentTelemetryOffer, CodeAgentTelemetryRun, TelemetryScope, CODE_AGENT_TELEMETRY_TASK_TYPES,
};
use crate::code_task::readiness::ExceptionTrace;
use crate::code_task::RepositoryReaders;
use crate::external_mcp::access::server_to_test as external_mcp_server_to_test;
use crate::external_mcp::check::{record_connection, run_connection_check, ExternalMcpSettings};
use crate::external_mcp::store::ExternalMcpServerStore;
use crate::external_mcp::toolkit::ExternalMcpAccess;
use crate::fix_rules::{evaluate_rules_for_alert, evaluate_rules_for_incident};
use crate::governance::{
    get_daily_usage_lanes, untrusted_line, AIBillingService, AIRunPrivacyFilter,
    AiDailyUsageCounter, AlwaysSucceedCharger, AutoRechargeCharger, LlmLogEntry, LlmLogStatus,
    LlmLogStore, ProjectBillingState, ReadAudience, AI_BALANCE_INSUFFICIENT_MESSAGE,
    AI_CODE_FIX_FEATURE, AI_DETECTION_RULE_DRAFT_FEATURE, AI_DISABLED_MESSAGE,
    AI_INCIDENT_CALL_SUMMARY_FEATURE, AI_REMEDIATION_EXECUTION_FEATURE,
    AI_SECURITY_CASE_TRIAGE_FEATURE,
};
use crate::insight_triage::insight_triage_try_again;
use crate::investigation::{
    release_first_responder_holds_in_pg_with_feed, resolve_project_llm_provider_config,
};
use crate::investigation_card;
use crate::investigation_fix;
use crate::investigation_report::did_not_finish;
use crate::investigation_thread;
use crate::llm::{
    build_llm_ssrf_policy, scrub_internal_addresses, DnsLookup, LLMClient, LLMCompletionRequest,
    LLMMessage, LLMProviderConfig, LLMToolCall, LLMToolDefinition, LlmError, LlmType,
    SystemDnsLookup, INTERACTIVE_AI_GENERATION_TIMEOUT_MS,
};
use crate::llm_context_window;
use crate::notifications::{
    AiCreditsUsedUpOwnerNotice, AiNotificationSender, NoopAiNotificationSender,
};
use crate::provider_test::{
    describe_test_failure, provider_id_of, provider_test_config, provider_to_test,
    test_llm_provider, LlmProviderTestFailure, LLM_PROVIDER_TEST_NOT_FOUND_MESSAGE,
};
use crate::redaction::{RedactionOptions, ToolResultSerializer};
use crate::remediation::{
    approve_and_execute_suggestion_pg, compute_remediation_plan_fingerprint,
    is_valid_plan_fingerprint, post_remediation_feed, PLAN_CHANGED_MESSAGE,
};
use crate::run_attempts::classify_failure;
use crate::run_limits::{AiRunLimitsSource, PgAiRunLimitsReader};
use crate::run_transcript::{clamp_payload, is_truthy};
use crate::service::{AiLogRequest, ProjectLlm};
use crate::stack_frame_enricher;
use crate::store::{
    is_unowned_global_provider, provider_for_metered_agent_path, AiAgentRecord, AiInsightAction,
    AiLogStore, AiPipelineStore, AiRunRecord, AppendRunEventInput, AutoRemediationSuggestionRecord,
    AutoRemediationSuggestionUpdate, CodeFixAgentSource, CodeFixClaimer, CodeFixRepositoryRecord,
    CodeFixRunEnd, CodeWorkerKind, InMemoryAiPipelinesStore, LlmLogRecord,
    LlmLogStatus as StoreLlmLogStatus, LlmProviderStore, ProjectAiStore, PullRequestRecord,
    RunCompletionUsage, CODE_REPOSITORY_RUNNER_TOKEN_REFUSAL,
};
use crate::tokens::{count as count_ai_tokens, AiTokenUsageSum};
use crate::toolbox::{ClickHouseQueryClient, ProjectScopedToolExecutor};
use crate::viewer::{Signal, Viewer};
use crate::AiError;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, State};
use axum::http::{HeaderMap, HeaderName};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use ou_base_api::{resolve_caller, AuthRequestInput, AuthResolver};
use ou_cache::{AtomicCacheBackend, DistributedLock, LocalCacheBackend};
use ou_code_host::github::app::conversation::ConversationRepository;
use ou_code_host::github::app::{GitHubApp, PullRequestReview};
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::trial_features::{
    assert_may_use, NothingHeldBack, TrialFeatureGate, TrialHeldBackFeature,
};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserType};
use ou_http_kit::PinnedDnsResolver;
use ou_security::{ClientIpResolver, ComponentKeyKind, WrongComponentKeyLimit, WrongKeyRefusal};
use ou_telemetry::exception::sha256_hex;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::net::IpAddr;
use std::sync::Arc;
use url::Url;
use uuid::Uuid;

// ============================================================================
// 1. Domain Services: Confidence, TL;DR, CAS Handoff, Subject Lock, Code-Fix Gates
// ============================================================================

/// Confidence classification tier assigned to an SRE investigation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConfidenceLevel {
    /// Strong converging evidence across logs/metrics/traces/changes.
    High,
    /// Plausible hypothesis with partial supporting evidence.
    Medium,
    /// Insufficient evidence to confirm root cause.
    Low,
    /// Classifier budget-degraded or failed gracefully without failing the run.
    ClassificationFailed,
}

/// Structured confidence signal computed for a completed investigation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfidenceSignal {
    /// Confidence tier.
    pub level: ConfidenceLevel,
    /// Concise rationale citing evidence signals.
    pub rationale: String,
    /// Number of independent evidence artifacts backing the hypothesis.
    pub evidence_count: usize,
}

impl ConfidenceSignal {
    /// Computes a deterministic confidence signal from evidence count and root cause text.
    pub fn classify(root_cause: &str, evidence_count: usize, budget_exhausted: bool) -> Self {
        if budget_exhausted {
            return Self {
                level: ConfidenceLevel::ClassificationFailed,
                rationale: "Confidence classification skipped due to daily budget limit."
                    .to_string(),
                evidence_count,
            };
        }
        let has_cause = !root_cause.trim().is_empty();
        let level = match (has_cause, evidence_count) {
            (true, n) if n >= 3 => ConfidenceLevel::High,
            (true, 1..=2) => ConfidenceLevel::Medium,
            _ => ConfidenceLevel::Low,
        };
        Self {
            level,
            rationale: format!(
                "Classified as {level:?} based on {evidence_count} evidence signal(s)."
            ),
            evidence_count,
        }
    }
}

/// Concise TL;DR summary distilled from an investigation report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationTldr {
    /// One-sentence summary of the likely cause.
    pub summary: String,
    /// Immediate recommended operator action.
    pub next_step: String,
}

impl InvestigationTldr {
    /// Distills a TL;DR from an analysis body (returns `None` if analysis is empty).
    pub fn summarize(analysis: &str) -> Option<Self> {
        let cleaned = untrusted_line(analysis, 240);
        if cleaned.is_empty() {
            return None;
        }
        Some(Self {
            summary: cleaned,
            next_step: "Verify root cause evidence and apply the suggested mitigation.".to_string(),
        })
    }
}

/// Lifecycle state of an RCA-first `RemediationHandoff`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RemediationHandoffState {
    /// Waiting for RCA investigation to finish before proposing remediation.
    PendingRca,
    /// Settled once into a remediation action/plan.
    HandedOff,
    /// Settled once as skipped (no safe remediation needed).
    Skipped,
}

/// CAS settle-once handoff from SRE investigation to Auto-Remediation (RCA-first).
#[derive(Debug)]
pub struct RemediationHandoff {
    state: RwLock<(RemediationHandoffState, Option<String>)>,
}

impl Default for RemediationHandoff {
    fn default() -> Self {
        Self::new()
    }
}

impl RemediationHandoff {
    /// Creates an unsettled handoff waiting on RCA.
    pub fn new() -> Self {
        Self {
            state: RwLock::new((RemediationHandoffState::PendingRca, None)),
        }
    }

    /// Atomically transitions `PendingRca -> target` exactly once. Returns `true` for the winning
    /// caller and `false` for any subsequent duplicate settlement attempt.
    pub fn try_settle(
        &self,
        target: RemediationHandoffState,
        remediation_id: Option<String>,
    ) -> bool {
        if target == RemediationHandoffState::PendingRca {
            return false;
        }
        let mut guard = self.state.write();
        if guard.0 != RemediationHandoffState::PendingRca {
            return false;
        }
        *guard = (target, remediation_id);
        true
    }

    /// Returns the current settled state and optional remediation ID.
    pub fn snapshot(&self) -> (RemediationHandoffState, Option<String>) {
        self.state.read().clone()
    }
}

/// Per-subject investigation lock preventing duplicate concurrent investigations on the same incident/alert.
#[derive(Debug, Default)]
pub struct InvestigationSubjectLock {
    held: RwLock<HashSet<String>>,
}

impl InvestigationSubjectLock {
    /// Creates an empty subject lock registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Acquires exclusive ownership for `(subject_kind, subject_id)`.
    pub fn try_acquire(&self, subject_kind: &str, subject_id: &str) -> bool {
        self.held
            .write()
            .insert(format!("{subject_kind}:{subject_id}"))
    }

    /// Releases the lock for `(subject_kind, subject_id)`.
    pub fn release(&self, subject_kind: &str, subject_id: &str) -> bool {
        self.held
            .write()
            .remove(&format!("{subject_kind}:{subject_id}"))
    }
}

/// Auto-merge decision for AI-authored code-fix pull requests.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoMergeDecision {
    /// True if all safety gates pass.
    pub eligible: bool,
    /// Refusal reasons when ineligible.
    pub blockers: Vec<String>,
}

/// Evaluates whether an AI-generated PR may auto-merge (`AutoMergeEligibilityGate`).
#[derive(Debug, Default)]
pub struct AutoMergeEligibilityGate;

impl AutoMergeEligibilityGate {
    /// Checks CI pass, diff bounds, reproduction proof, and open-PR cap.
    pub fn evaluate(
        ci_passed: bool,
        reproduction_verified: bool,
        changed_files: usize,
        has_security_sensitive_path: bool,
    ) -> AutoMergeDecision {
        let mut blockers = Vec::new();
        if !ci_passed {
            blockers.push("CI checks have not passed".to_string());
        }
        if !reproduction_verified {
            blockers.push("Red-to-green reproduction verification is required".to_string());
        }
        if changed_files == 0 || changed_files > 15 {
            blockers.push(format!(
                "changed file count ({changed_files}) must be within 1..=15 for auto-merge"
            ));
        }
        if has_security_sensitive_path {
            blockers.push("PR modifies security-sensitive auth/crypto paths".to_string());
        }
        AutoMergeDecision {
            eligible: blockers.is_empty(),
            blockers,
        }
    }
}

/// What a repository's open pull request cap decides (`OpenPullRequestCapDecision`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OpenPullRequestCapDecision {
    /// Whether the run may open another AI fix pull request.
    pub allowed: bool,
    /// The repository's cap: `None` is no cap, and 0 or less pauses AI fix pull requests.
    pub limit: Option<i32>,
    /// The cap pauses AI fix pull requests outright (0 or less).
    pub paused: bool,
    /// The repository's open AI fix pull requests (0 when they were not counted).
    pub open_count: usize,
}

/// A repository's cap on its open AI fix pull requests (Node's `OpenPullRequestCap`): its own
/// **Max Open Fix Pull Requests**, decided at the repository-token gate
/// ([`OpenPullRequestCap::evaluate`]). Unset is no cap, as every AI limit is off until someone
/// sets it, and 0 pauses AI fix pull requests for the repository.
#[derive(Debug, Clone, Copy)]
pub struct OpenPullRequestCap;

impl OpenPullRequestCap {
    /// What a repository's cap `configured_limit` decides with `open_count` AI fix pull requests
    /// open (`OpenPullRequestCap.evaluate`): unset is no cap; 0 or less pauses AI fix pull
    /// requests; a number lets one more open while fewer than it are.
    pub fn evaluate(
        configured_limit: Option<i32>,
        open_count: usize,
    ) -> OpenPullRequestCapDecision {
        let Some(limit) = configured_limit else {
            return OpenPullRequestCapDecision {
                allowed: true,
                limit: None,
                paused: false,
                open_count,
            };
        };
        if limit <= 0 {
            return OpenPullRequestCapDecision {
                allowed: false,
                limit: Some(limit),
                paused: true,
                open_count,
            };
        }
        OpenPullRequestCapDecision {
            allowed: usize::try_from(limit).is_ok_and(|limit| open_count < limit),
            limit: Some(limit),
            paused: false,
            open_count,
        }
    }

    /// What the run is told when `decision` lets no pull request open for the repository
    /// `repository_name` (`OpenPullRequestCap.describeRejection`): the setting that decides it,
    /// and what frees a slot.
    pub fn describe_rejection(
        decision: &OpenPullRequestCapDecision,
        repository_name: &str,
    ) -> String {
        if decision.paused {
            return format!(
                "AI fix pull requests are blocked for repository {repository_name} \u{2014} its \"Max Open Fix Pull Requests\" setting is 0. Raise or unset the setting on the repository's Settings page to allow AI fix pull requests again."
            );
        }
        let limit = decision
            .limit
            .map_or_else(|| "null".to_string(), |limit| limit.to_string());
        format!(
            "Repository {repository_name} is at its open AI fix pull request cap ({} open of a maximum {limit}). Review and merge or close the open AI pull requests to free a slot, or raise the \"Max Open Fix Pull Requests\" setting on the repository's Settings page, or clear it for no cap.",
            decision.open_count
        )
    }
}

// ============================================================================
// 2. Shared Pipeline State (`AiState`)
// ============================================================================

/// Global LLM catalog entry exposed via `POST /llm-provider/global-llms`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalLlmEntry {
    /// Provider UUID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Provider wire type.
    pub llm_type: LlmType,
    /// Model identifier.
    pub model_name: String,
    /// Whether this is the default global provider.
    pub is_default: bool,
}

/// Stored SRE investigation record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvestigationRecord {
    /// Investigation run UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Subject kind (`"incident"` or `"alert"`).
    pub subject_kind: String,
    /// Subject UUID.
    pub subject_id: String,
    /// Current status (`"Queued"`, `"Running"`, `"Completed"`, `"Cancelled"`).
    pub status: String,
    /// Root cause analysis markdown.
    pub analysis: String,
    /// Confidence signal.
    pub confidence: ConfidenceSignal,
    /// Concise TL;DR.
    pub tldr: Option<InvestigationTldr>,
    /// Evidence items collected.
    pub evidence: Vec<Value>,
    /// Operator verdict (`"helpful"`, `"not_helpful"`, etc.).
    pub verdict: Option<String>,
    /// Created UTC timestamp.
    pub created_at: DateTime<Utc>,
}

/// Stored Security Case AI triage/response state.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseAiRecord {
    /// Security case UUID.
    pub case_id: String,
    /// Project UUID.
    pub project_id: String,
    /// Triage summary.
    pub triage_summary: String,
    /// Response plan actions.
    pub actions: HashMap<String, String>,
    /// True if a human operator took over from autonomous response.
    pub taken_over: bool,
    /// True if on-call was paged via `page-now`.
    pub paged: bool,
}

/// Stored AI Code-Fix agent task.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CodeFixTaskRecord {
    /// Task UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Task kind (e.g. `FixException`, `FixFromIncident`, `ImproveInstrumentation`).
    pub task_type: String,
    /// Current lifecycle state (`"Scheduled"`, `"InProgress"`, `"Completed"`, `"Failed"`).
    pub status: String,
    /// Linked exception/incident ID.
    pub source_id: Option<String>,
    /// Recorded PR URL once opened.
    pub pull_request_url: Option<String>,
}

/// Production [`AutoRechargeCharger`] backed by [`AiBilling`] (real payment
/// provider via `EnterpriseModule::billing_provider` when billing is enabled,
/// failing closed if no payment provider is configured).
#[derive(Debug, Clone)]
pub struct LiveAiBillingCharger {
    billing: AiBilling,
}

impl LiveAiBillingCharger {
    /// Creates a production charger delegating to `billing`.
    pub fn new(billing: AiBilling) -> Self {
        Self { billing }
    }
}

#[async_trait]
impl AutoRechargeCharger for LiveAiBillingCharger {
    async fn charge(&self, project_id: &str, amount_cents: i64) -> Result<(), String> {
        if !self.billing.is_billing_enabled() {
            return Ok(());
        }
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|e| format!("invalid projectId for AI credit charge: {e}"))?;
        let amount_in_usd = (amount_cents as f64) / 100.0;
        self.billing
            .recharge_balance(project_uuid, amount_in_usd)
            .await
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

/// Closed-loop event payload emitted by AI pipelines (insight triage, deploy regression,
/// code-fix production verification / CI failure) so an attached [`ClosedLoopEventPublisher`]
/// (e.g. `ou_mcp::McpEventBroadcaster`) can fan it out over SSE and signed agent webhooks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClosedLoopEventNotification {
    /// Canonical closed-loop event type (`fix.regressed`, `fix.verified`, `pr.ci_failed`,
    /// `deploy.regressed`, or `insight.code_fault`).
    pub event_type: String,
    /// Owning project ID.
    pub project_id: String,
    /// Optional service ID.
    pub service_id: Option<String>,
    /// Optional service name.
    pub service_name: Option<String>,
    /// Optional code repository ID.
    pub code_repository_id: Option<String>,
    /// Optional repository `owner/repo`.
    pub repository_full_name: Option<String>,
    /// Optional pull request number.
    pub pull_request_number: Option<u64>,
    /// Optional pull request URL.
    pub pull_request_url: Option<String>,
    /// Optional severity (`critical`, `high`, `medium`, `low`, `info`).
    pub severity: Option<String>,
    /// Human-readable summary.
    pub summary: String,
    /// Structured metadata.
    pub details: Map<String, Value>,
    /// True if originating record is private and must be redacted before delivery.
    pub is_private_record: bool,
}

/// Best-effort publisher hook for closed-loop MCP events emitted by AI pipelines.
#[async_trait]
pub trait ClosedLoopEventPublisher: Send + Sync + std::fmt::Debug {
    /// Publishes one closed-loop event notification. Errors are logged and never abort pipelines.
    async fn publish(&self, event: ClosedLoopEventNotification);
}

/// Hook wired in `ou-app` so `POST /ai-first-responder/page-now` releases live
/// AI first-responder holds on `OnCallDutyPolicyExecutionLog` (`#14416`).
#[async_trait::async_trait]
pub trait AiFirstResponderHoldReleaser: Send + Sync {
    /// Releases waiting AI-held policy executions for `(project_id, is_alert, record_id)`
    /// and returns the number of runs scheduled to page immediately.
    async fn release_holds(
        &self,
        project_id: &str,
        is_alert: bool,
        record_id: &str,
        reason: &str,
    ) -> Result<u64, AiError>;
}

/// Shared application state for `ou-ai` HTTP pipelines.
#[derive(Clone)]
pub struct AiState {
    /// Project kill switch & billing manager.
    pub billing: Arc<AIBillingService>,
    /// Daily UTC-midnight token usage counter.
    pub daily_usage: Arc<AiDailyUsageCounter>,
    /// `LlmLog` ledger with stable `feature` labels.
    pub llm_logs: Arc<LlmLogStore>,
    /// Pluggable LLM completion backend.
    pub llm_backend: Arc<dyn LlmCompletionBackend>,
    /// Read-only observability tool executor backing agentic runs and `/api/ai-agent-data/run-telemetry-tool`.
    pub observability_executor: Arc<dyn ObservabilityToolExecutor>,
    /// Reusable bounded 22-tool agentic runner.
    pub agentic_runner: Arc<AgenticStepRunner>,
    /// Subject-level investigation concurrency lock.
    pub subject_lock: Arc<InvestigationSubjectLock>,
    /// Default provider configuration used when a request omits one.
    pub default_provider: LLMProviderConfig,
    /// Pluggable persistence backend for AI pipelines (in-memory for tests, PostgreSQL for production).
    pub pipeline_store: Arc<dyn AiPipelineStore>,
    /// Caller authentication & RBAC resolver (required in production via `build_app_pipelines_router`).
    pub auth_resolver: Option<Arc<dyn AuthResolver>>,
    /// When `true`, every user route requires an authenticated caller from `auth_resolver`
    /// and every `/api/ai-agent*` route requires valid constant-time AI agent credentials.
    require_auth: bool,
    /// DNS resolver used for real SSRF validation of external MCP server and LLM provider URLs.
    dns_lookup: Arc<dyn DnsLookup>,
    /// Optional PostgreSQL-backed live AI billing service wired in production.
    live_billing: Option<AiBilling>,
    /// Optional PostgreSQL-backed project AI configuration store wired in production.
    project_store: Option<Arc<dyn ProjectAiStore>>,
    /// Optional explicit `LlmLog` store for persisting pipeline LLM logs.
    log_store: Option<Arc<dyn AiLogStore>>,
    /// Owner email and operator Slack sender for AI credits/billing notices.
    notifier: Arc<dyn AiNotificationSender>,
    /// Base dashboard URL for AI settings links in owner notifications.
    dashboard_url: Option<String>,
    /// Workspace messaging engine used to refresh kept Slack/Teams remediation messages in place
    /// when a fix is approved or dismissed (`#15545`).
    workspace_messaging: Option<Arc<dyn ou_db_pg::workspace_messaging::WorkspaceMessaging>>,
    /// What the project's plan holds Ask AI's setup actions to before their card is shown.
    plan_limits: crate::setup_actions::plan_limits::PlanLimits,
    /// Optional closed-loop MCP event publisher (`McpEventBroadcaster` bridge).
    closed_loop_publisher: Option<Arc<dyn ClosedLoopEventPublisher>>,
    /// Optional PostgreSQL-backed AI first-responder hold releaser (`POST /ai-first-responder/page-now`, #14416).
    first_responder_hold_releaser: Option<Arc<dyn AiFirstResponderHoldReleaser>>,
    /// Relays on-call policy runs created or released by AI routes into the record's feed (`#15932`).
    run_feed: ou_db_pg::on_call_run_feed::OnCallRunFeedRelay,
    /// Optional read-only ClickHouse query client used by telemetry AI tools.
    pub(crate) clickhouse_client: Option<Arc<dyn ClickHouseQueryClient>>,
    /// The project's AI service (Node's `AIService.executeWithLogging`): when set, every model
    /// call of these pipelines goes through it, so it uses the provider set for the project (or
    /// the server's), the daily limits and lane budgets, AI credits only for OneUptime's own
    /// provider, and an AI Log row; the server's composition always sets it.
    pub(crate) project_llm: Option<Arc<dyn ProjectLlm>>,
    /// The LLM providers with their keys, for `POST /llm-provider/test`.
    pub(crate) llm_provider_store: Option<Arc<dyn LlmProviderStore>>,
    /// The OneUptime GitHub App this server opens code fixes' pull requests and posts AI
    /// reviews as; without one, both are refused, saying so.
    github_app: Option<Arc<GitHubApp>>,
    /// The products the server has switched off (Node's `ServerProducts`): Ask AI's routes are
    /// refused while Ask AI is, and the investigation card's buttons while the incident's or
    /// alert's product is; without it, every product is on.
    server_products: Option<ServerProducts>,
    /// What GitLab, Forgejo and Gitea are reached with, to open a fix's merge or pull
    /// request there through the repository's connection; none on a server that reaches
    /// them for nothing.
    code_hosts: Option<pull_request_opener::CodeHosts>,
    /// Whether global Runners stay out of repositories reached with their connection's own
    /// token (OneUptime Cloud, or `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY`).
    keeps_connection_tokens_off_global_runners: bool,
    /// Each run's limits per run, read from its project when it starts (Node's
    /// `AIRunLimitsReader`): set whenever the pipelines are on PostgreSQL, and given to the
    /// agentic runner and every investigation (#14466).
    run_limits: Option<Arc<dyn AiRunLimitsSource>>,
    /// The projects' own MCP servers, read with their secrets, and the Runner jobs a server
    /// behind a Runner is reached with, for `POST /external-mcp-server/test`; without them no
    /// server is found.
    external_mcp_store: Option<Arc<dyn ExternalMcpServerStore>>,
    /// What an AI provider account's API is asked through (`DataSourceHttpFetch`): the guarded
    /// transport on a server, a fake provider in tests. Without it no connection is tested.
    llm_connector_transport: Option<Arc<dyn ou_security_connectors::ConnectorTransport>>,
    /// What a connection to a project's MCP server is made with; host names are looked up
    /// with [`AiState::with_dns_lookup`]'s resolver.
    external_mcp_settings: ExternalMcpSettings,
    /// What the fix pull request of an investigation is read and queued with: Code's gate,
    /// repositories and runs. Without it, the card's fix routes say they are not wired here.
    suggested_fixes: Option<SuggestedFixes>,
    /// What is told when a run's pull request is first recorded: the fix a task was asked from
    /// links it on its record's feed (`DeclaredCodeChanges.onPullRequestOpened`). Nothing is
    /// told without it.
    pull_request_opened: Option<Arc<dyn PullRequestOpened>>,
    /// What a trial without a card is held back from (`ou_db_pg::trial_features`): testing a
    /// provider the project added. Nothing where no server composed it.
    trial_gate: Arc<dyn TrialFeatureGate>,
    /// The different wrong keys each client sent for an AI agent or a Runner on the code-fix
    /// routes (`WrongComponentKeyLimit`): in the counter every server shares, in production,
    /// with the Runner routes' count.
    wrong_keys: Arc<WrongComponentKeyLimit>,
    /// Who a wrong agent key is counted for (`TRUSTED_PROXY_HOPS`).
    agent_client_ip: ClientIpResolver,
    /// Whether the server handed over the counter every server shares for `wrong_keys`.
    wrong_keys_shared: bool,
    /// Where the repositories' lessons are kept, told to a coding agent with its task
    /// (`memoryBrief`); none tells none.
    lesson_store: Option<crate::code_fix::lessons::store::LessonStore>,
    /// Where each person's reads of an AI fix's round and presses of Try again are counted
    /// (`AutoRemediationRoundRateLimit`): Valkey, which every server shares, in production; none
    /// counts nothing.
    round_counters: Option<Arc<dyn AtomicCacheBackend>>,
    /// Whose telemetry someone may read (`ou-analytics-api`'s read scopes): what a citation's
    /// telemetry is held to when it is loaded again for someone who may read only some
    /// resources' (#14462). Without it, that telemetry is not loaded for them.
    telemetry_read_scopes: Option<Arc<dyn crate::telemetry_read_scope::TelemetryReadScopes>>,
    /// Resolves which services a code-fix run's repository serves and caches per-run telemetry
    /// offers (`CodeAgentTelemetryScope`, #14464).
    telemetry_scope: Option<Arc<TelemetryScope>>,
    /// Code tasks state used to start human-triggered deploy regression revert PRs
    /// (`POST /api/ai-insight/deploy-regression-revert`, #14466).
    code_tasks: Option<Arc<crate::code_task::CodeTaskApiState>>,
}

impl std::fmt::Debug for AiState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AiState")
            .field("billing", &self.billing)
            .field("default_provider", &self.default_provider)
            .field("pipeline_store", &self.pipeline_store)
            .field("has_auth_resolver", &self.auth_resolver.is_some())
            .field("has_github_app", &self.github_app.is_some())
            .field("require_auth", &self.require_auth)
            .field("has_project_llm", &self.project_llm.is_some())
            .field(
                "has_closed_loop_publisher",
                &self.closed_loop_publisher.is_some(),
            )
            .field("has_clickhouse_client", &self.clickhouse_client.is_some())
            .field("server_products", &self.server_products)
            .field("run_limits", &self.run_limits)
            .finish()
    }
}

/// The observability tools of a state without PostgreSQL: the in-memory stand-in in test
/// builds, and an honest refusal in a server build (#14408).
#[cfg(any(test, feature = "testkit"))]
fn observability_executor_without_postgres() -> Arc<dyn ObservabilityToolExecutor> {
    Arc::new(InMemoryObservabilityExecutor::with_defaults())
}

/// The observability tools of a state without PostgreSQL: the in-memory stand-in in test
/// builds, and an honest refusal in a server build (#14408).
#[cfg(not(any(test, feature = "testkit")))]
fn observability_executor_without_postgres() -> Arc<dyn ObservabilityToolExecutor> {
    Arc::new(crate::agentic::UnavailableObservabilityExecutor)
}

/// Where each run's limits per run come from: the projects in `store`'s PostgreSQL, with the
/// Dashboard at `dashboard_url` for the link to the setting; none without PostgreSQL.
fn run_limits_on(
    store: &dyn AiPipelineStore,
    dashboard_url: Option<String>,
) -> Option<Arc<dyn AiRunLimitsSource>> {
    store.pg_pool().map(|pool| {
        Arc::new(PgAiRunLimitsReader::new(pool.clone()).with_dashboard_url(dashboard_url))
            as Arc<dyn AiRunLimitsSource>
    })
}

/// Resolves which services a code-fix run's repository serves on `store`'s PostgreSQL, reading
/// repository manifests through `github_app` when configured; none without PostgreSQL.
fn build_default_telemetry_scope(
    store: &dyn AiPipelineStore,
    github_app: Option<Arc<GitHubApp>>,
) -> Option<Arc<TelemetryScope>> {
    let pool = store.pg_pool()?.clone();
    let db = match store.pg_service() {
        Some(service) => service,
        None => Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        )),
    };
    let mut readers = RepositoryReaders::new(Arc::clone(&db));
    if let Some(app) = github_app {
        readers = readers.with_github_app(app);
    }
    Some(Arc::new(
        TelemetryScope::new(db, pool).with_readers(readers),
    ))
}

/// The agentic runner of these pipelines, which keeps each run to its project's limits.
fn agentic_runner_for(
    llm_backend: &Arc<dyn LlmCompletionBackend>,
    observability: &Arc<dyn ObservabilityToolExecutor>,
    run_limits: Option<&Arc<dyn AiRunLimitsSource>>,
) -> AgenticStepRunner {
    let runner = AgenticStepRunner::new(Arc::clone(llm_backend), Arc::clone(observability));
    match run_limits {
        Some(source) => runner.with_run_limits_source(Arc::clone(source)),
        None => runner,
    }
}

impl AiState {
    /// Creates an `AiState` with in-process lock, default billing charger, default LLM client,
    /// and an in-memory pipeline store.
    pub fn new(default_provider: LLMProviderConfig) -> Self {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let lock: Arc<dyn DistributedLock> = cache;
        let billing = Arc::new(AIBillingService::new(lock, Arc::new(AlwaysSucceedCharger)));
        let llm_client: Arc<dyn LlmCompletionBackend> = Arc::new(LLMClient::new());
        Self::with_backends(default_provider, billing, llm_client)
    }

    /// Creates an `AiState` with custom billing service and LLM completion backend,
    /// using an in-memory pipeline store.
    pub fn with_backends(
        default_provider: LLMProviderConfig,
        billing: Arc<AIBillingService>,
        llm_backend: Arc<dyn LlmCompletionBackend>,
    ) -> Self {
        let store: Arc<dyn AiPipelineStore> = Arc::new(
            InMemoryAiPipelinesStore::with_default_global_llm(&default_provider),
        );
        Self::with_pipeline_store(default_provider, billing, llm_backend, store)
    }

    /// Creates an `AiState` backed by an explicit [`AiPipelineStore`] (e.g. [`crate::PgAiPipelinesStore`])
    /// with zero in-memory pipeline state.
    pub fn with_pipeline_store(
        default_provider: LLMProviderConfig,
        billing: Arc<AIBillingService>,
        llm_backend: Arc<dyn LlmCompletionBackend>,
        pipeline_store: Arc<dyn AiPipelineStore>,
    ) -> Self {
        // On PostgreSQL the tools read the project's real records (and its telemetry once a
        // ClickHouse client is attached), never a stand-in (#14408).
        let obs: Arc<dyn ObservabilityToolExecutor> = match pipeline_store.pg_pool() {
            Some(pool) => Arc::new(ProjectScopedToolExecutor::new(pool.clone(), None)),
            None => observability_executor_without_postgres(),
        };
        let run_limits = run_limits_on(pipeline_store.as_ref(), None);
        let agentic_runner = Arc::new(agentic_runner_for(&llm_backend, &obs, run_limits.as_ref()));
        let telemetry_scope = build_default_telemetry_scope(pipeline_store.as_ref(), None);
        Self {
            billing,
            daily_usage: Arc::new(AiDailyUsageCounter::new()),
            llm_logs: Arc::new(LlmLogStore::new()),
            llm_backend,
            observability_executor: obs,
            agentic_runner,
            subject_lock: Arc::new(InvestigationSubjectLock::new()),
            default_provider,
            pipeline_store,
            auth_resolver: None,
            require_auth: false,
            dns_lookup: Arc::new(SystemDnsLookup),
            live_billing: None,
            project_store: None,
            log_store: None,
            notifier: Arc::new(NoopAiNotificationSender),
            dashboard_url: None,
            workspace_messaging: None,
            plan_limits: crate::setup_actions::plan_limits::PlanLimits::default(),
            closed_loop_publisher: None,
            first_responder_hold_releaser: None,
            run_feed: ou_db_pg::on_call_run_feed::OnCallRunFeedRelay::default(),
            clickhouse_client: None,
            project_llm: None,
            llm_provider_store: None,
            github_app: None,
            server_products: None,
            code_hosts: None,
            keeps_connection_tokens_off_global_runners: false,
            run_limits,
            external_mcp_store: None,
            llm_connector_transport: None,
            external_mcp_settings: ExternalMcpSettings::default(),
            suggested_fixes: None,
            pull_request_opened: None,
            trial_gate: Arc::new(NothingHeldBack),
            wrong_keys: Arc::new(WrongComponentKeyLimit::in_memory()),
            agent_client_ip: ClientIpResolver::default(),
            wrong_keys_shared: false,
            lesson_store: None,
            round_counters: None,
            telemetry_read_scopes: None,
            telemetry_scope,
            code_tasks: None,
        }
    }

    /// Starts human-triggered deploy regression revert tasks with `code_tasks`
    /// (`POST /api/ai-insight/deploy-regression-revert`, #14466).
    #[must_use]
    pub fn with_code_tasks(mut self, code_tasks: Arc<crate::code_task::CodeTaskApiState>) -> Self {
        self.code_tasks = Some(code_tasks);
        self
    }

    /// Code tasks state for starting deploy regression revert tasks.
    pub(crate) fn code_tasks(&self) -> Option<&Arc<crate::code_task::CodeTaskApiState>> {
        self.code_tasks.as_ref()
    }

    /// Resolves which services a code-fix run's repository serves (`CodeAgentTelemetryScope`,
    /// #14464) with `scope`.
    #[must_use]
    pub fn with_telemetry_scope(mut self, scope: Arc<TelemetryScope>) -> Self {
        self.telemetry_scope = Some(scope);
        self
    }

    /// Works out whose telemetry someone may read with `scopes`, for a citation's telemetry
    /// loaded again for someone who may read only some resources' (#14462).
    #[must_use]
    pub fn with_telemetry_read_scopes(
        mut self,
        scopes: Arc<dyn crate::telemetry_read_scope::TelemetryReadScopes>,
    ) -> Self {
        self.telemetry_read_scopes = Some(scopes);
        self
    }

    /// Whose telemetry someone may read, where the server worked it out.
    pub(crate) fn telemetry_read_scopes(
        &self,
    ) -> Option<&Arc<dyn crate::telemetry_read_scope::TelemetryReadScopes>> {
        self.telemetry_read_scopes.as_ref()
    }

    /// Counts each person's reads of an AI fix's round and presses of Try again in `counters`
    /// (`AutoRemediationRoundRateLimit`), the counter Code's Try again counts in too.
    #[must_use]
    pub fn with_remediation_round_counters(
        mut self,
        counters: Arc<dyn AtomicCacheBackend>,
    ) -> Self {
        self.round_counters = Some(counters);
        self
    }

    /// Counts the different wrong keys each client sends for an AI agent or a Runner on the
    /// code-fix routes in `limit` (the counter every server shares, in production), for the
    /// address `client_ip` attributes the request to.
    #[must_use]
    pub fn with_wrong_component_keys(
        mut self,
        limit: Arc<WrongComponentKeyLimit>,
        client_ip: ClientIpResolver,
    ) -> Self {
        self.wrong_keys = limit;
        self.agent_client_ip = client_ip;
        self.wrong_keys_shared = true;
        self
    }

    /// Whether the wrong keys sent for AI agents and Runners on the code-fix routes are counted
    /// in a counter the server handed over, rather than in this process alone.
    pub fn counts_wrong_agent_keys_together(&self) -> bool {
        self.wrong_keys_shared
    }

    /// Tells a coding agent what OneUptime remembers of the repository it works in, from the
    /// lessons kept in `store` (`memoryBrief`).
    #[must_use]
    pub fn with_lesson_store(
        mut self,
        store: crate::code_fix::lessons::store::LessonStore,
    ) -> Self {
        self.lesson_store = Some(store);
        self
    }

    /// Holds a trial without a card back from testing a provider the project added, as
    /// `gate` says (`ou_db_pg::trial_features`).
    pub fn with_trial_gate(mut self, gate: Arc<dyn TrialFeatureGate>) -> Self {
        self.trial_gate = gate;
        self
    }

    /// Asks AI provider accounts' APIs through `transport` (the guarded one on a server).
    #[must_use]
    pub fn with_llm_connector_transport(
        mut self,
        transport: Arc<dyn ou_security_connectors::ConnectorTransport>,
    ) -> Self {
        self.llm_connector_transport = Some(transport);
        self
    }

    /// What AI provider accounts' APIs are asked through, when the server set it.
    pub(crate) fn llm_connector_transport(
        &self,
    ) -> Option<Arc<dyn ou_security_connectors::ConnectorTransport>> {
        self.llm_connector_transport.clone()
    }

    /// Reads the projects' own MCP servers (and sends the Runner jobs of those behind a
    /// Runner) for `POST /external-mcp-server/test` (Node's `ExternalMcpServerAPI`), connecting
    /// to them with `settings`.
    pub fn with_external_mcp_servers(
        mut self,
        store: Arc<dyn ExternalMcpServerStore>,
        settings: ExternalMcpSettings,
    ) -> Self {
        self.external_mcp_store = Some(store);
        self.external_mcp_settings = settings;
        self
    }

    /// What the projects' own MCP servers are reached with, when the server was given their
    /// store; host names are looked up with [`AiState::with_dns_lookup`]'s resolver.
    pub(crate) fn external_mcp_access(&self) -> Option<ExternalMcpAccess> {
        let store = self.external_mcp_store.clone()?;
        let mut settings = self.external_mcp_settings.clone();
        settings.egress.dns = Arc::clone(&self.dns_lookup);
        Some(ExternalMcpAccess { store, settings })
    }

    /// Reads the LLM providers, their keys included, for `POST /llm-provider/test`.
    pub fn with_llm_provider_store(mut self, store: Arc<dyn LlmProviderStore>) -> Self {
        self.llm_provider_store = Some(store);
        self
    }

    /// Sends every model call of these pipelines through the project's AI service (Node's
    /// `AIService.executeWithLogging`): the provider set for the project or the server, Enable
    /// AI, the daily limits and lane budgets, AI credits only for OneUptime's own provider, and
    /// an AI Log row for each call (#14462, #14466).
    pub fn with_project_llm(mut self, project_llm: Arc<dyn ProjectLlm>) -> Self {
        self.project_llm = Some(project_llm);
        self
    }

    /// Whether model calls go through the project's AI service.
    pub fn has_project_llm(&self) -> bool {
        self.project_llm.is_some()
    }

    /// Replaces the pipeline persistence store on this `AiState`.
    pub fn with_store(mut self, pipeline_store: Arc<dyn AiPipelineStore>) -> Self {
        self.pipeline_store = pipeline_store;
        self.read_run_limits_from_the_store();
        self
    }

    /// Reads each run's limits per run from the projects in the pipeline store's PostgreSQL,
    /// linking the Dashboard when its address is known; none without PostgreSQL.
    fn read_run_limits_from_the_store(&mut self) {
        self.run_limits = run_limits_on(self.pipeline_store.as_ref(), self.dashboard_url.clone());
        self.agentic_runner = Arc::new(agentic_runner_for(
            &self.llm_backend,
            &self.observability_executor,
            self.run_limits.as_ref(),
        ));
    }

    /// Replaces the read-only observability tool executor used by both `AgenticStepRunner`
    /// and `/api/ai-agent-data/run-telemetry-tool`.
    pub fn with_observability_executor(
        mut self,
        executor: Arc<dyn ObservabilityToolExecutor>,
    ) -> Self {
        self.agentic_runner = Arc::new(agentic_runner_for(
            &self.llm_backend,
            &executor,
            self.run_limits.as_ref(),
        ));
        self.observability_executor = executor;
        self
    }

    /// Attaches an [`AuthResolver`] and enables strict authentication, tenant isolation,
    /// RBAC, and constant-time AI agent key enforcement across all pipeline routes.
    pub fn with_auth_resolver(mut self, resolver: Arc<dyn AuthResolver>) -> Self {
        self.auth_resolver = Some(resolver);
        self.require_auth = true;
        self
    }

    /// Overrides the DNS resolver used for SSRF validation (production defaults to [`SystemDnsLookup`]).
    pub fn with_dns_lookup(mut self, dns_lookup: Arc<dyn DnsLookup>) -> Self {
        self.dns_lookup = dns_lookup;
        self
    }

    /// Wires live PostgreSQL-backed [`AiBilling`] and [`ProjectAiStore`] for production AI
    /// gating and billing enforcement.
    pub fn with_live_billing(
        mut self,
        live_billing: AiBilling,
        project_store: Arc<dyn ProjectAiStore>,
    ) -> Self {
        self.live_billing = Some(live_billing);
        self.project_store = Some(project_store);
        self
    }

    /// Attaches an explicit [`AiLogStore`] for persisting pipeline `LlmLog` rows.
    pub fn with_log_store(mut self, log_store: Arc<dyn AiLogStore>) -> Self {
        self.log_store = Some(log_store);
        self
    }

    /// Attaches an [`AiNotificationSender`] for owner notices emitted by live pipeline billing.
    pub fn with_notifier(mut self, notifier: Arc<dyn AiNotificationSender>) -> Self {
        self.notifier = notifier;
        self
    }

    /// Sets the base dashboard URL used in owner notification settings links, and in the note
    /// that a project's limit stopped a run.
    pub fn with_dashboard_url(mut self, dashboard_url: impl Into<String>) -> Self {
        self.dashboard_url = Some(dashboard_url.into());
        self.read_run_limits_from_the_store();
        self
    }

    /// Attaches [`ou_db_pg::workspace_messaging::WorkspaceMessaging`] so approving or dismissing
    /// a remediation fix refreshes its kept Slack/Teams messages in place (`#15545`).
    pub fn with_workspace_messaging(
        mut self,
        messaging: Arc<dyn ou_db_pg::workspace_messaging::WorkspaceMessaging>,
    ) -> Self {
        self.workspace_messaging = Some(messaging);
        self
    }

    /// What the project's plan holds Ask AI's setup actions to before their card is shown:
    /// pay as you go, and the Free plan's active monitors and status pages
    /// (`readMonitorPlanRefusal`, `StatusPageService.getCreateRefusal`).
    pub fn with_plan_limits(
        mut self,
        plan_limits: crate::setup_actions::plan_limits::PlanLimits,
    ) -> Self {
        self.plan_limits = plan_limits;
        self
    }

    /// Attaches a [`ClosedLoopEventPublisher`] so insight triage, deploy regression, and
    /// code-fix verdict/CI status updates publish closed-loop events for MCP SSE & webhooks.
    pub fn with_closed_loop_publisher(
        mut self,
        publisher: Arc<dyn ClosedLoopEventPublisher>,
    ) -> Self {
        self.closed_loop_publisher = Some(publisher);
        self
    }

    /// Attaches an [`AiFirstResponderHoldReleaser`] so `POST /ai-first-responder/page-now`
    /// releases waiting AI-held on-call runs instead of returning a stub response (`#14416`).
    pub fn with_first_responder_hold_releaser(
        mut self,
        releaser: Arc<dyn AiFirstResponderHoldReleaser>,
    ) -> Self {
        self.first_responder_hold_releaser = Some(releaser);
        self
    }

    /// Relays on-call policy runs created or released by AI routes into `ou-domain-incidents`'
    /// record feed (`#15932`).
    pub fn with_run_feed(
        mut self,
        run_feed: ou_db_pg::on_call_run_feed::OnCallRunFeedRelay,
    ) -> Self {
        self.run_feed = run_feed;
        self
    }

    /// Attaches a read-only [`ClickHouseQueryClient`] so telemetry tools query live ClickHouse;
    /// on PostgreSQL the observability tools of agentic runs read it too.
    pub fn with_clickhouse_client(mut self, client: Arc<dyn ClickHouseQueryClient>) -> Self {
        if let Some(pool) = self.pipeline_store.pg_pool() {
            let executor: Arc<dyn ObservabilityToolExecutor> = Arc::new(
                ProjectScopedToolExecutor::new(pool.clone(), Some(Arc::clone(&client))),
            );
            self = self.with_observability_executor(executor);
        }
        self.clickhouse_client = Some(client);
        self
    }

    /// Opens code fixes' pull requests and posts AI reviews on GitHub as `app`, the
    /// OneUptime GitHub App (`/api/ai-agent-data/open-pull-request`, `/post-github-review`).
    pub fn with_github_app(mut self, app: Arc<GitHubApp>) -> Self {
        if let Some(scope) =
            build_default_telemetry_scope(self.pipeline_store.as_ref(), Some(Arc::clone(&app)))
        {
            self.telemetry_scope = Some(scope);
        }
        self.github_app = Some(app);
        self
    }

    /// Refuses Ask AI's routes while the server has switched Ask AI off, in Node's words
    /// (`ServerProductRoutes.refuseWhileOff(ProductKey.AIChat)`), and the investigation card's
    /// buttons while the incident's or alert's product is off.
    pub fn with_server_products(mut self, products: ServerProducts) -> Self {
        self.server_products = Some(products);
        self
    }

    /// The products the server has switched off, when it says.
    pub(crate) fn server_products(&self) -> Option<&ServerProducts> {
        self.server_products.as_ref()
    }

    /// The project's AI service, every model call's way to the project's provider.
    pub(crate) fn project_llm_service(&self) -> Option<Arc<dyn ProjectLlm>> {
        self.project_llm.clone()
    }

    /// Whether this server bills for OneUptime (`IsBillingEnabled`).
    pub(crate) fn is_billing_enabled(&self) -> bool {
        self.live_billing
            .as_ref()
            .is_some_and(AiBilling::is_billing_enabled)
    }

    /// Where each run's limits per run are read from, when the pipelines are on PostgreSQL.
    pub(crate) fn run_limits_source(&self) -> Option<Arc<dyn AiRunLimitsSource>> {
        self.run_limits.clone()
    }

    /// What Ask AI's actions are made with: the app's service, as the person a turn answers;
    /// none where the pipelines are not on PostgreSQL, and then no action is offered.
    pub(crate) fn action_deps(&self) -> Option<crate::ask_ai::turn::ActionDeps> {
        Some(crate::ask_ai::turn::ActionDeps {
            service: self.pipeline_store.pg_service()?,
            pool: self.pipeline_store.pg_pool()?.clone(),
            billing_enabled: self.is_billing_enabled(),
            products: self.server_products.clone(),
            // The Dashboard's address less its path: the server's own.
            public_origin: self
                .dashboard_url
                .as_deref()
                .map(|url| url.strip_suffix("/dashboard").unwrap_or(url).to_string()),
            plan_limits: self.plan_limits.clone(),
        })
    }

    /// Whether the tools read the project's telemetry (ClickHouse).
    pub(crate) fn reads_telemetry(&self) -> bool {
        self.clickhouse_client.is_some()
    }

    /// Opens code fixes' merge and pull requests on GitLab, Forgejo and Gitea through each
    /// repository's connection, reaching their servers as `code_hosts` does.
    pub fn with_code_hosts(mut self, code_hosts: pull_request_opener::CodeHosts) -> Self {
        self.code_hosts = Some(code_hosts);
        self
    }

    /// Reads and queues the fix pull request of an incident's or alert's investigation with
    /// `fixes`.
    pub fn with_suggested_fixes(mut self, fixes: SuggestedFixes) -> Self {
        self.suggested_fixes = Some(fixes);
        self
    }

    /// Tells `opened` of each pull request a run opened, once it is first recorded.
    pub fn with_pull_request_opened(mut self, opened: Arc<dyn PullRequestOpened>) -> Self {
        self.pull_request_opened = Some(opened);
        self
    }

    /// What is told of a pull request a run opened, once it is first recorded.
    pub(crate) fn pull_request_opened(&self) -> Option<&dyn PullRequestOpened> {
        self.pull_request_opened.as_deref()
    }

    /// What the fix pull request of an investigation is read and queued with.
    pub(crate) fn suggested_fixes(&self) -> Option<&SuggestedFixes> {
        self.suggested_fixes.as_ref()
    }

    /// Keeps global Runners out of repositories reached with their connection's own token
    /// (Forgejo, Gitea, Git, and a GitLab one GitLab makes no token for), as OneUptime
    /// Cloud and `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY` do: they run every customer's steps.
    pub fn with_connection_tokens_kept_off_global_runners(mut self, keeps_off: bool) -> Self {
        self.keeps_connection_tokens_off_global_runners = keeps_off;
        self
    }

    /// Resolves the project's configured `LLMProviderConfig` from PostgreSQL (decrypting
    /// `apiKey` when encrypted), falling back to `self.default_provider` when running without
    /// a Postgres-backed provider row.
    async fn resolve_provider_config(&self, project_id: &str) -> LLMProviderConfig {
        if let (Some(pool), Ok(pid)) = (
            self.pipeline_store.pg_pool(),
            Uuid::parse_str(project_id.trim()),
        ) {
            let (enc, prev) = self
                .pipeline_store
                .encryption_keys()
                .map(|(s, p)| (Some(s), p))
                .unwrap_or((None, None));
            if let Ok(cfg) = resolve_project_llm_provider_config(pool, pid, None, enc, prev).await {
                return cfg;
            }
        }
        self.default_provider.clone()
    }

    fn auth_required(&self) -> bool {
        self.require_auth || self.auth_resolver.is_some()
    }

    /// Registers an enabled project with balance so pipeline routes can run for it.
    pub fn register_project(&self, project_id: impl Into<String>, balance_usd_cents: i64) {
        self.billing
            .upsert_project(ProjectBillingState::enabled(project_id, balance_usd_cents));
    }

    /// Checks `Project.enableAi`, balance, and daily budget lanes for `(project_id, feature)`.
    async fn gate_ai_call(
        &self,
        project_id: &str,
        feature: &str,
        incident_id: Option<&str>,
        alert_id: Option<&str>,
    ) -> Result<(), AiError> {
        if let Some(project_llm) = &self.project_llm {
            // Enable AI is checked before any work starts; credits, daily limits and lane
            // budgets are checked by the AI service at each model call, where it knows the
            // provider (credits only for OneUptime's own) and the call's lane (#14466).
            let project_uuid = Uuid::parse_str(project_id.trim())
                .map_err(|_| AiError::BadData("Invalid projectId".to_string()))?;
            project_llm.assert_project_ai_enabled(project_uuid).await?;
            return Ok(());
        }
        let now = Utc::now();
        if let (Some(live_billing), Some(project_store)) = (&self.live_billing, &self.project_store)
        {
            let project_uuid = Uuid::parse_str(project_id.trim())
                .map_err(|_| AiError::BadData("Invalid projectId".to_string()))?;
            let row = project_store
                .project_ai_row(project_uuid)
                .await?
                .ok_or_else(|| AiError::NotFound(format!("project '{project_id}' not found")))?;
            if !row.enable_ai {
                return Err(AiError::BadData(AI_DISABLED_MESSAGE.to_string()));
            }
            if live_billing.is_billing_enabled() {
                let balance = live_billing
                    .recharge_if_balance_is_low(project_uuid, None)
                    .await
                    .unwrap_or(row.ai_current_balance_in_usd_cents);
                if balance <= 0 {
                    let _ = AiCreditsUsedUpOwnerNotice::notify_if_first(
                        project_store.as_ref(),
                        self.notifier.as_ref(),
                        self.dashboard_url.as_deref(),
                        project_uuid,
                        row.enable_auto_recharge_ai_balance,
                        row.low_ai_balance_notification_sent_to_owners,
                    )
                    .await;
                    return Err(AiError::PaymentRequired(
                        AI_BALANCE_INSUFFICIENT_MESSAGE.to_string(),
                    ));
                }
            }
        } else {
            self.billing.ensure_can_run(project_id, 0, now).await?;
        }
        let lanes = get_daily_usage_lanes(feature, incident_id, alert_id);
        self.daily_usage.check_budget(project_id, &lanes, now)?;
        Ok(())
    }

    /// Records token usage in the in-memory ledger and, when a PostgreSQL-backed
    /// [`ProjectAiStore`] / [`AiBilling`] is attached, persists an `LlmLog` row, atomically
    /// deducts billable global-provider cost from `Project.aiCurrentBalanceInUSDCents`, and runs
    /// post-call Auto Recharge + once-per-refill owner notices.
    pub async fn record_usage_and_log(
        &self,
        project_id: &str,
        feature: &str,
        model_name: &str,
        usage: &crate::llm::LLMUsage,
        incident_id: Option<&str>,
        alert_id: Option<&str>,
    ) {
        self.record_usage_and_log_with_timing(
            project_id,
            feature,
            model_name,
            usage,
            incident_id,
            alert_id,
            Utc::now(),
        )
        .await;
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_usage_and_log_with_timing(
        &self,
        project_id: &str,
        feature: &str,
        model_name: &str,
        usage: &crate::llm::LLMUsage,
        incident_id: Option<&str>,
        alert_id: Option<&str>,
        started_at: DateTime<Utc>,
    ) {
        let now = Utc::now();
        let total = if usage.total_tokens > 0 {
            usage.total_tokens
        } else {
            usage.prompt_tokens.saturating_add(usage.completion_tokens)
        };
        let lanes = get_daily_usage_lanes(feature, incident_id, alert_id);
        self.daily_usage.record(project_id, &lanes, total, now);
        self.llm_logs.record(LlmLogEntry {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            feature: feature.to_string(),
            model_name: model_name.to_string(),
            prompt_tokens: usage.prompt_tokens,
            completion_tokens: usage.completion_tokens,
            total_tokens: total,
            cached_input_tokens: usage.cached_input_tokens,
            cache_creation_tokens: usage.cache_creation_tokens,
            incident_id: incident_id.map(ToString::to_string),
            alert_id: alert_id.map(ToString::to_string),
            status: LlmLogStatus::Success,
            created_at: now,
        });

        let Some(project_store) = &self.project_store else {
            return;
        };
        let Ok(project_uuid) = Uuid::parse_str(project_id.trim()) else {
            return;
        };

        let provider = match project_store.resolve_pipeline_provider(project_uuid).await {
            Ok(provider) => provider,
            Err(error) => {
                tracing::error!(
                    %project_uuid,
                    error = %error,
                    "Failed to resolve LLM provider for pipeline usage persistence"
                );
                None
            }
        };

        let is_global_provider = provider
            .as_ref()
            .map(is_unowned_global_provider)
            .unwrap_or(self.default_provider.is_global_provider);
        let cost_per_million_tokens = provider
            .as_ref()
            .and_then(|p| p.cost_per_million_tokens_in_usd_cents)
            .unwrap_or(0);
        let billing_enabled = self
            .live_billing
            .as_ref()
            .is_some_and(AiBilling::is_billing_enabled);

        let mut cost_in_usd_cents = 0i64;
        let mut was_billed = false;
        if billing_enabled && is_global_provider && cost_per_million_tokens > 0 {
            let counted = count_ai_tokens(&AiTokenUsageSum {
                model_name: Some(model_name.to_string()),
                total_tokens: total,
                cached_input_tokens: usage.cached_input_tokens.unwrap_or(0),
                cache_creation_tokens: usage.cache_creation_tokens.unwrap_or(0),
            });
            cost_in_usd_cents =
                ((counted as f64 / 1_000_000.0) * cost_per_million_tokens as f64).ceil() as i64;
            was_billed = true;
            if cost_in_usd_cents > 0 {
                if let Err(error) = project_store
                    .deduct_ai_balance(project_uuid, cost_in_usd_cents)
                    .await
                {
                    tracing::error!(
                        %project_uuid,
                        cost_in_usd_cents,
                        error = %error,
                        "Failed to deduct pipeline AI balance in PostgreSQL"
                    );
                } else if let Some(live_billing) = &self.live_billing {
                    let balance_after = match live_billing
                        .recharge_if_balance_is_low(project_uuid, None)
                        .await
                    {
                        Ok(balance) => Some(balance),
                        Err(error) => {
                            tracing::error!(
                                %project_uuid,
                                error = %error,
                                "Error during post-pipeline AI balance auto-recharge check"
                            );
                            None
                        }
                    };
                    if balance_after.is_none_or(|balance| balance <= 0) {
                        let _ = AiCreditsUsedUpOwnerNotice::notify_if_used_up(
                            project_store.as_ref(),
                            self.notifier.as_ref(),
                            self.dashboard_url.as_deref(),
                            project_uuid,
                        )
                        .await;
                    }
                }
            }
        }

        let record = LlmLogRecord {
            project_id: project_uuid,
            llm_provider_id: provider.as_ref().map(|p| p.id),
            llm_provider_name: provider.as_ref().and_then(|p| p.name.clone()),
            llm_type: provider
                .as_ref()
                .and_then(|p| p.llm_type.clone())
                .or_else(|| Some(format!("{:?}", self.default_provider.llm_type))),
            model_name: Some(model_name.to_string()),
            is_global_provider,
            total_tokens: i64::try_from(total).unwrap_or(i64::MAX),
            completion_tokens: i64::try_from(usage.completion_tokens).unwrap_or(i64::MAX),
            cached_input_tokens: i64::try_from(usage.cached_input_tokens.unwrap_or(0))
                .unwrap_or(i64::MAX),
            cache_creation_tokens: i64::try_from(usage.cache_creation_tokens.unwrap_or(0))
                .unwrap_or(i64::MAX),
            cost_in_usd_cents,
            cost_per_million_tokens_in_usd_cents: (was_billed && cost_per_million_tokens > 0)
                .then_some(cost_per_million_tokens),
            was_billed,
            status: StoreLlmLogStatus::Success,
            feature: Some(feature.to_string()),
            incident_id: incident_id.and_then(|s| Uuid::parse_str(s.trim()).ok()),
            alert_id: alert_id.and_then(|s| Uuid::parse_str(s.trim()).ok()),
            request_started_at: Some(started_at),
            request_completed_at: Some(now),
            duration_ms: Some((now - started_at).num_milliseconds().max(0)),
            ..LlmLogRecord::new(project_uuid, StoreLlmLogStatus::Success)
        };

        let persist_result = if let Some(log_store) = &self.log_store {
            log_store.create_log(record).await.map(Some)
        } else {
            project_store.record_pipeline_llm_log(record).await
        };
        if let Err(error) = persist_result {
            tracing::error!(
                %project_uuid,
                error = %error,
                "Failed to persist pipeline LlmLog row"
            );
        }
    }

    /// Runs a single prompt completion through the configured backend with redaction and logging.
    async fn generate_text(
        &self,
        project_id: &str,
        feature: &str,
        prompt: &str,
        incident_id: Option<&str>,
        alert_id: Option<&str>,
    ) -> Result<String, AiError> {
        let safe_prompt = ToolResultSerializer::redact_and_omit_embedded_data(
            prompt,
            RedactionOptions::default(),
        )
        .text;
        if let Some(project_llm) = &self.project_llm {
            let project_uuid = Uuid::parse_str(project_id.trim())
                .map_err(|_| AiError::BadData("Invalid projectId".to_string()))?;
            let mut request = AiLogRequest::new(
                project_uuid,
                feature,
                vec![
                    LLMMessage::system(
                        "You are OneUptime AI SRE assistant. Be concise and factual.",
                    ),
                    LLMMessage::user(safe_prompt),
                ],
            );
            request.incident_id = incident_id.and_then(|id| Uuid::parse_str(id.trim()).ok());
            request.alert_id = if request.incident_id.is_some() {
                None
            } else {
                alert_id.and_then(|id| Uuid::parse_str(id.trim()).ok())
            };
            request.temperature = Some(0.2);
            request.max_tokens = Some(1_024);
            request.request_timeout_in_ms = Some(INTERACTIVE_AI_GENERATION_TIMEOUT_MS);
            request.request_retries = Some(0);
            request.protect_request_parameters = true;
            request.store_error_details = false;
            let answer = project_llm.execute_with_logging(request).await?;
            return Ok(answer.content);
        }
        self.gate_ai_call(project_id, feature, incident_id, alert_id)
            .await?;
        let started_at = Utc::now();
        let provider_cfg = self.resolve_provider_config(project_id).await;
        let fallback_model = provider_cfg.llm_type.default_model().to_string();
        let req = LLMCompletionRequest {
            messages: vec![
                LLMMessage::system("You are OneUptime AI SRE assistant. Be concise and factual."),
                LLMMessage::user(safe_prompt),
            ],
            temperature: Some(0.2),
            max_tokens: Some(1_024),
            additional_params: None,
            tools: None,
            request_timeout_in_ms: None,
            request_retries: Some(0),
            protect_request_parameters: true,
            include_provider_error_details: false,
            prompt_cache_key: None,
            llm_provider_config: provider_cfg,
        }
        .into_interactive();
        let resp = self.llm_backend.complete(&req).await?;
        let usage = resp.usage.unwrap_or_default();
        self.record_usage_and_log_with_timing(
            project_id,
            feature,
            resp.model_name.as_deref().unwrap_or(&fallback_model),
            &usage,
            incident_id,
            alert_id,
            started_at,
        )
        .await;
        Ok(resp.content)
    }

    /// Returns or creates the CAS settle-once `RemediationHandoff` for an investigation.
    pub fn remediation_handoff_for(&self, investigation_id: &str) -> Arc<RemediationHandoff> {
        self.pipeline_store
            .local_remediation_handoff(investigation_id)
            .unwrap_or_else(|| Arc::new(RemediationHandoff::new()))
    }
}

pub(crate) fn opt_str<'a>(body: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    body.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

// ============================================================================
// 2b. Authentication, Tenant Isolation, RBAC, AI Agent Auth & SSRF Guards
// ============================================================================

/// Spoofable internal identity/permission headers stripped before invoking `AuthResolver`.
pub(crate) const SPOOFABLE_HEADERS: &[&str] = &[
    "x-user-id",
    "x-permissions",
    "x-ou-user-id",
    "x-ou-permissions",
    "x-ou-is-master-admin",
    "x-ou-is-root",
    "x-is-master-admin",
    "x-is-root",
];

/// Permissions permitting read access to project AI pipeline resources.
const AI_PIPELINE_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "ReadProject",
    "ReadIncident",
    "ReadAlert",
    "ReadLlmLog",
    "ReadProjectLlm",
    "ReadTelemetryException",
    "ReadSecurityCase",
    "ReadRunbook",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
];

/// Permissions permitting mutating/executing AI pipeline operations in a project.
const AI_PIPELINE_WRITE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "EditProject",
    "CreateIncident",
    "EditIncident",
    "CreateAlert",
    "EditAlert",
    "RunbookAdmin",
    "EditRunbook",
    "EditTelemetryException",
    "EditSecurityCase",
    "SettingsAdmin",
    "SettingsMember",
    "CreateProjectLlm",
    "EditProjectLlm",
    "CreateAiConversation",
    "EditAiConversation",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PipelineAccess {
    Read,
    Write,
    Billing,
    MasterAdmin,
    /// A member of the project, to read: the route reads its record with the person's own
    /// permissions ([`crate::viewer::Viewer`]), as Node's route does, so no list is asked here.
    MemberRead,
    /// A member of the project, to change something: as [`Self::MemberRead`], and a read-only
    /// credential is refused.
    MemberWrite,
}

impl PipelineAccess {
    /// Whether the route changes something, so a read-only credential is refused.
    fn is_write(self) -> bool {
        !matches!(self, Self::Read | Self::MemberRead)
    }
}

pub(crate) fn holds_any_permission(
    props: &InteractionProps,
    project_id: &str,
    permissions: &[&str],
) -> bool {
    let Some(access) = props
        .tenant_access(project_id)
        .filter(|a| !a.is_sso_sign_in_awaited)
    else {
        return false;
    };
    let rows = access.permissions.as_slice();
    let names = |row: &&ou_db_pg::UserPermission| permissions.contains(&row.permission.as_str());
    let is_blocked = rows
        .iter()
        .filter(names)
        .any(|row| row.is_block_row() && !row.has_labels());
    let is_allowed = rows.iter().filter(names).any(|row| row.is_allow_row());
    is_allowed && !is_blocked
}

/// Resolves and authenticates the user/API-key caller via `state.auth_resolver`,
/// stripping spoofable identity/permission headers. Fails closed (`401`) whenever
/// auth is required and credentials or `auth_resolver` are absent.
pub(crate) async fn authenticate_user(
    state: &AiState,
    headers: &HeaderMap,
    body: Option<&Map<String, Value>>,
) -> Result<Option<InteractionProps>, AiError> {
    if !state.auth_required() {
        return Ok(None);
    }
    let Some(ref resolver) = state.auth_resolver else {
        return Err(AiError::Unauthorized(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    };
    let mut sanitized = headers.clone();
    for name in SPOOFABLE_HEADERS {
        sanitized.remove(*name);
    }
    if !sanitized.contains_key("projectid") && !sanitized.contains_key("tenantid") {
        if let Some(pid) = headers.get("x-project-id").cloned() {
            sanitized.insert(HeaderName::from_static("projectid"), pid);
        }
    }
    let input = AuthRequestInput {
        path_params: HashMap::new(),
        query_params: HashMap::new(),
        headers: sanitized,
        body: body.cloned(),
    };
    let props = resolve_caller(resolver.as_ref(), &input)
        .await
        .map_err(|refusal| AiError::from(refusal.error))?;
    if props.is_anonymous() {
        return Err(AiError::Unauthorized(
            AUTHENTICATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    Ok(Some(props))
}

fn authorize_project(
    props: &InteractionProps,
    target_project_id: &str,
    access: PipelineAccess,
) -> Result<(), AiError> {
    if props.is_root || props.is_master_admin {
        if access.is_write() && props.is_read_only_credential {
            return Err(AiError::Forbidden(
                "Read-only credentials cannot perform write operations.".to_string(),
            ));
        }
        return Ok(());
    }
    if access == PipelineAccess::MasterAdmin {
        return Err(AiError::Forbidden(
            "Only master administrators can perform this action.".to_string(),
        ));
    }
    // Project-scoped API keys are pinned to their owning project.
    if props.user_type == UserType::Api {
        if let Some(key_tenant) = props.normalized_tenant_id() {
            if !key_tenant.eq_ignore_ascii_case(target_project_id) {
                return Err(AiError::Forbidden(
                    NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
                ));
            }
        }
    }
    let Some(tenant_access) = props
        .tenant_access(target_project_id)
        .filter(|a| !a.is_sso_sign_in_awaited)
    else {
        return Err(AiError::Forbidden(
            NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
        ));
    };
    if access.is_write() && props.is_read_only_credential {
        return Err(AiError::Forbidden(
            "Read-only credentials cannot perform write operations.".to_string(),
        ));
    }
    let required: &[&str] = match access {
        PipelineAccess::Read => AI_PIPELINE_READ_PERMISSIONS,
        PipelineAccess::Write => AI_PIPELINE_WRITE_PERMISSIONS,
        PipelineAccess::Billing => &AI_RECHARGE_PERMISSIONS,
        PipelineAccess::MasterAdmin => &[],
        // The route reads its record with the person's own permissions.
        PipelineAccess::MemberRead | PipelineAccess::MemberWrite => return Ok(()),
    };
    let _ = tenant_access;
    if !holds_any_permission(props, target_project_id, required) {
        return Err(AiError::Forbidden(
            "You do not have permission to perform this AI action in this project.".to_string(),
        ));
    }
    Ok(())
}

/// Resolves the required `projectId` (from JSON body and/or authenticated tenant context),
/// rejects cross-tenant body/header mismatches, and enforces project RBAC.
pub(crate) fn require_authorized_project_id(
    body: &Map<String, Value>,
    caller: Option<&InteractionProps>,
    access: PipelineAccess,
) -> Result<String, AiError> {
    let body_pid = opt_str(body, "projectId").map(ToString::to_string);
    let Some(props) = caller else {
        return body_pid.ok_or_else(|| AiError::BadData("projectId is required".to_string()));
    };
    let caller_tid = props.normalized_tenant_id();
    let project_id = match (body_pid, caller_tid) {
        (Some(bp), Some(ct)) if !bp.eq_ignore_ascii_case(&ct) => {
            return Err(AiError::Forbidden(
                NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
            ));
        }
        (Some(bp), _) => bp,
        (None, Some(ct)) => ct,
        (None, None) => return Err(AiError::BadData("projectId is required".to_string())),
    };
    authorize_project(props, &project_id, access)?;
    Ok(project_id)
}

/// Authorizes access when a route targets an optional `projectId` (body or tenant header).
fn authorize_optional_project(
    body: Option<&Map<String, Value>>,
    caller: Option<&InteractionProps>,
    access: PipelineAccess,
) -> Result<Option<String>, AiError> {
    let body_pid = body
        .and_then(|b| opt_str(b, "projectId"))
        .map(ToString::to_string);
    let Some(props) = caller else {
        return Ok(body_pid);
    };
    let caller_tid = props.normalized_tenant_id();
    let project_id = match (body_pid, caller_tid) {
        (Some(bp), Some(ct)) if !bp.eq_ignore_ascii_case(&ct) => {
            return Err(AiError::Forbidden(
                NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
            ));
        }
        (Some(bp), _) => Some(bp),
        (None, Some(ct)) => Some(ct),
        (None, None) => None,
    };
    if let Some(ref pid) = project_id {
        authorize_project(props, pid, access)?;
    } else if access.is_write() && props.is_read_only_credential {
        return Err(AiError::Forbidden(
            "Read-only credentials cannot perform write operations.".to_string(),
        ));
    }
    Ok(project_id)
}

/// Enforces tenant isolation and RBAC against an existing resource's owning `project_id`.
pub(crate) fn authorize_resource_project(
    body: Option<&Map<String, Value>>,
    caller: Option<&InteractionProps>,
    resource_project_id: &str,
    access: PipelineAccess,
) -> Result<(), AiError> {
    let Some(props) = caller else {
        return Ok(());
    };
    if let Some(bp) = body.and_then(|b| opt_str(b, "projectId")) {
        if !bp.eq_ignore_ascii_case(resource_project_id) {
            return Err(AiError::Forbidden(
                NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
            ));
        }
    }
    authorize_project(props, resource_project_id, access)
}

/// Returns the authoritative acting user ID: authenticated `props.user_id` when
/// auth is active (ignoring client-supplied `body["userId"]`), or `body["userId"]`
/// only in unauthenticated unit-test mode.
fn effective_user_id(
    body: &Map<String, Value>,
    caller: Option<&InteractionProps>,
) -> Option<String> {
    match caller {
        Some(props) => props.user_id.clone(),
        None => opt_str(body, "userId").map(ToString::to_string),
    }
}

/// Constant-time comparison of two strings via their fixed-length SHA-256 hex digests.
fn constant_time_secret_eq(a: &str, b: &str) -> bool {
    let da = sha256_hex(a);
    let db = sha256_hex(b);
    let mut diff: u8 = 0;
    for (ba, bb) in da.as_bytes().iter().zip(db.as_bytes().iter()) {
        diff |= std::hint::black_box(*ba ^ *bb);
    }
    std::hint::black_box(diff) == 0
}

/// Verifies an AI agent key in constant time against a stored plaintext or SHA-256 hex key.
fn verify_ai_agent_key(presented: &str, stored_hash_or_plain: &str) -> bool {
    if presented.is_empty() || stored_hash_or_plain.is_empty() {
        return false;
    }
    let hashed = sha256_hex(presented);
    let matches_hash = constant_time_secret_eq(&hashed, stored_hash_or_plain);
    let matches_plain = constant_time_secret_eq(presented, stored_hash_or_plain);
    matches_hash | matches_plain
}

fn extract_agent_field(
    headers: &HeaderMap,
    body: Option<&Map<String, Value>>,
    header_names: &[&str],
    body_names: &[&str],
) -> Option<String> {
    for &h in header_names {
        if let Some(val) = headers
            .get(h)
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(val.to_string());
        }
    }
    if let Some(b) = body {
        for &k in body_names {
            if let Some(val) = opt_str(b, k) {
                return Some(val.to_string());
            }
        }
    }
    None
}

/// The address a code-fix request is attributed to (`WrongKeyLimit.getClientIp`): the one the
/// proxies `TRUSTED_PROXY_HOPS` counts wrote, else the connection's, else "unknown", which every
/// caller that cannot be placed shares.
pub(crate) struct AgentClient(String);

impl FromRequestParts<Arc<AiState>> for AgentClient {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &Arc<AiState>,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
            .map(|info| info.0.ip());
        Ok(Self(
            state
                .agent_client_ip
                .resolve(&parts.headers, peer)
                .unwrap_or_else(|| "unknown".to_string()),
        ))
    }
}

/// A client refused for the different wrong keys it sent for one AI agent or Runner: 429,
/// when it may try again in `Retry-After`, and what to do (`WrongComponentKeyLimit.answerRefusal`).
fn wrong_agent_keys_refusal(refusal: &WrongKeyRefusal) -> AiError {
    AiError::TooManyRequestsRetryAfter {
        message: ComponentKeyKind::Agent.refusal_message().to_string(),
        retry_after_seconds: refusal.retry_after_seconds,
    }
}

/// Authenticates `/api/ai-agent*` callers with constant-time key verification
/// against `"AIAgent"` (project-scoped legacy agents) and `"Runner"` (project
/// or global Runners), rejecting shipped default keys and retired global
/// `"AIAgent"` rows (`CodeFixAgentAuth.ts`, `#14097`).
///
/// A client may present only so many different wrong keys for one agent or Runner
/// (`WrongComponentKeyLimit`, counted with the Runner routes' count): after that, its requests
/// for it are refused until its window ends, whichever key they carry, before either registry
/// is read. A wrong key is counted only for an AI agent, or a Runner that may take code-fix
/// work: one that may not proves nothing here, whatever key it sends, so these routes answer
/// every key of it alike.
async fn authenticate_ai_agent(
    state: &AiState,
    client: &AgentClient,
    headers: &HeaderMap,
    body: Option<&Map<String, Value>>,
) -> Result<Option<AiAgentRecord>, AiError> {
    if !state.auth_required() {
        return Ok(None);
    }
    let agent_id = extract_agent_field(
        headers,
        body,
        &["x-ai-agent-id", "x-agent-id"],
        &["aiAgentId", "agentId"],
    );
    let agent_key = extract_agent_field(
        headers,
        body,
        &["x-ai-agent-key", "x-agent-key"],
        &["aiAgentKey", "agentKey"],
    );
    let (Some(agent_id), Some(agent_key)) = (agent_id, agent_key) else {
        return Err(AiError::Unauthorized(
            "aiAgentId and aiAgentKey are required.".to_string(),
        ));
    };
    if ou_config::setup::is_shipped_secret_value(Some(&agent_key)) {
        return Err(AiError::Unauthorized(
            "aiAgentKey is a value the OneUptime repository ships, which is public, so it is refused."
                .to_string(),
        ));
    }
    let check = state
        .wrong_keys
        .check_before_lookup(ComponentKeyKind::Agent, &client.0, &agent_id)
        .await
        .map_err(|refusal| wrong_agent_keys_refusal(&refusal))?;
    let agent = state.pipeline_store.get_ai_agent(&agent_id).await?;
    let agent_exists = agent.is_some();
    let right_agent = agent.filter(|agent| verify_ai_agent_key(&agent_key, &agent.key));
    let runner = if right_agent.is_some() {
        None
    } else {
        state
            .pipeline_store
            .get_runner_for_code_fix(&agent_id)
            .await?
    };
    let exists = agent_exists || runner.is_some();
    let right_runner = runner.filter(|runner| verify_ai_agent_key(&agent_key, &runner.key));
    let is_key_right = right_agent.is_some() || right_runner.is_some();
    if let Some(refusal) = state
        .wrong_keys
        .check_component_key(
            &check,
            Some(&agent_key),
            is_key_right,
            || async move { exists },
        )
        .await
    {
        return Err(wrong_agent_keys_refusal(&refusal));
    }
    if let Some(agent) = right_agent {
        if agent.project_id.is_none() {
            return Err(AiError::Unauthorized(
                "Global AI agents are retired; configure a global Runner instead.".to_string(),
            ));
        }
        return Ok(Some(agent));
    }
    if let Some(runner) = right_runner {
        return Ok(Some(runner));
    }
    Err(AiError::Unauthorized(
        "Invalid aiAgentId or aiAgentKey.".to_string(),
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CodeFixRunAccess {
    /// Reading task details, repositories, tokens, LLM completions, telemetry tools,
    /// or posting reviews: only permitted while the run is actively held (`Running`).
    Work,
    /// Reporting progress logs, opened pull requests, or final task status: permitted
    /// for any run claimed by this identity (including retried terminal reports).
    Report,
}

fn authorize_agent_project(
    agent: Option<&AiAgentRecord>,
    requested_project: Option<&str>,
) -> Result<Option<String>, AiError> {
    let Some(agent) = agent else {
        return Ok(requested_project.map(ToString::to_string));
    };
    if agent.is_global_runner() {
        return Ok(requested_project.map(ToString::to_string));
    }
    let Some(ref owned_project) = agent.project_id else {
        return Err(AiError::Forbidden(
            "AI agent is not bound to a project.".to_string(),
        ));
    };
    if let Some(req_pid) = requested_project {
        if !req_pid.eq_ignore_ascii_case(owned_project) {
            return Err(AiError::Forbidden(
                "AI agent is not authorized for this project.".to_string(),
            ));
        }
    }
    Ok(Some(owned_project.clone()))
}

/// Enforces `CodeFixAgentAuth.deniesAccessToRun`: every worker (including a
/// global Runner) may only act on a run it claimed, within a project it may
/// serve, and for `Work` endpoints only while the run is `Running` / `InProgress`.
fn authorize_agent_run(
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
    access: CodeFixRunAccess,
) -> Result<(), AiError> {
    authorize_agent_project(agent, Some(&run.project_id))?;
    let Some(agent) = agent else {
        return Ok(());
    };
    // Node's `CodeFixAgentAuth.isRunClaimedBy`: a worker acts only for the run it claimed - the
    // claim writes its id on the run - never for one still waiting or one another worker holds.
    let is_claimed_by_agent = run
        .ai_agent_id
        .as_deref()
        .is_some_and(|owner| owner.eq_ignore_ascii_case(&agent.id));
    if !is_claimed_by_agent {
        return Err(AiError::Forbidden(
            "AI agent is not authorized for this run.".to_string(),
        ));
    }
    if access == CodeFixRunAccess::Work
        && !run.status.eq_ignore_ascii_case("Running")
        && !run.status.eq_ignore_ascii_case("InProgress")
    {
        return Err(AiError::Forbidden(
            "AI agent may only access active Running tasks.".to_string(),
        ));
    }
    Ok(())
}

/// Performs real DNS resolution and SSRF policy validation (`SsrfPolicy` +
/// `PinnedDnsResolver`) on an external MCP server or LLM provider URL, blocking
/// loopback, link-local, metadata, and (unless `allow_private` is authorized)
/// RFC 1918 private addresses.
async fn validate_ssrf_url(
    dns: &dyn DnsLookup,
    raw_url: &str,
    allow_private: bool,
    label: &str,
) -> Result<PinnedDnsResolver, AiError> {
    let policy = build_llm_ssrf_policy(allow_private, Vec::new());
    let parsed =
        Url::parse(raw_url).map_err(|e| AiError::BadData(format!("{label} blocked: {e}")))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !policy.allowed_protocols.iter().any(|p| p == &scheme) {
        return Err(AiError::BadData(format!(
            "{label} blocked: disallowed protocol '{scheme}'"
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| AiError::BadData(format!("{label} blocked: URL missing host")))?;
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    policy.validate_hostname(bare_host).map_err(|e| {
        AiError::BadData(format!(
            "{label} blocked: {}",
            scrub_internal_addresses(&e.to_string())
        ))
    })?;
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved_ips: Vec<IpAddr> = if let Ok(ip) = bare_host.parse::<IpAddr>() {
        vec![ip]
    } else {
        dns.resolve(bare_host, port).await.map_err(|e| {
            AiError::BadData(format!(
                "{label} blocked: DNS resolution failed ({})",
                scrub_internal_addresses(&e.to_string())
            ))
        })?
    };
    policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|e| {
            AiError::BadData(format!(
                "{label} blocked: {}",
                scrub_internal_addresses(&e.to_string())
            ))
        })?;
    Ok(PinnedDnsResolver::new(bare_host, resolved_ips))
}

// ============================================================================
// 3. Complete Axum Router Mounting All Section 4.1 AI Routes
// ============================================================================

/// Constructs the Axum router with all AI domain endpoints from Section 4.1.
pub fn build_pipelines_router(state: Arc<AiState>) -> Router {
    Router::new()
        // Ask AI Chat
        .route("/ai-chat/send-message", post(ask_ai::routes::send_message))
        .route("/ai-chat/providers", post(chat_providers))
        .route(
            "/ai-chat/respond-to-approval",
            post(ask_ai::routes::respond_to_approval),
        )
        .route("/ai-chat/cancel-run", post(ask_ai::routes::cancel_run))
        .route(
            "/ai-chat/message-feedback",
            post(ask_ai::routes::message_feedback),
        )
        .route(
            "/ai-chat/message-test-page",
            post(ask_ai::routes::message_test_page),
        )
        .route(
            "/ai-chat/rename-conversation",
            post(ask_ai::routes::rename_conversation),
        )
        // Ask AI's setup actions, one call each, outside the chat (the MCP server's setup tools)
        .route(
            crate::setup_actions::runner::SETUP_ACTION_RUN_ROUTE,
            post(ask_ai::routes::run_setup_action),
        )
        // SRE Investigations
        // The investigation card of an incident or alert and its buttons (#14462).
        .route(
            "/ai-investigation/incident",
            post(investigation_card::investigation_card_for_incident),
        )
        .route(
            "/ai-investigation/alert",
            post(investigation_card::investigation_card_for_alert),
        )
        .route(
            "/ai-investigation/investigate-now",
            post(investigation_card::investigation_investigate_now),
        )
        .route(
            "/ai-investigation/try-again",
            post(investigation_card::investigation_try_again),
        )
        .route(
            "/ai-investigation/evidence",
            post(investigation_card::investigation_evidence),
        )
        .route(
            "/ai-investigation/verdict",
            post(investigation_card::investigation_verdict),
        )
        .route(
            "/ai-investigation/create-fix-task",
            post(investigation_fix::investigation_create_fix_task),
        )
        .route(
            "/ai-investigation/code-fix-suggestion",
            post(investigation_fix::investigation_code_fix_suggestion),
        )
        .route(
            "/ai-investigation/performance-fix-suggestion",
            post(investigation_fix::investigation_performance_fix_suggestion),
        )
        .route(
            "/ai-investigation/create-performance-fix-task",
            post(investigation_fix::investigation_create_performance_fix_task),
        )
        .route(
            "/ai-investigation/profile-fix-suggestion",
            post(investigation_fix::investigation_profile_fix_suggestion),
        )
        .route(
            "/ai-investigation/create-profile-fix-task",
            post(investigation_fix::investigation_create_profile_fix_task),
        )
        .route(
            "/ai-investigation/telemetry-improvement-suggestion",
            post(investigation_fix::investigation_telemetry_improvement_suggestion),
        )
        .route(
            "/ai-investigation/create-telemetry-improvement-task",
            post(investigation_fix::investigation_create_telemetry_improvement_task),
        )
        .route(
            "/ai-investigation/conversation",
            post(investigation_card::investigation_conversation),
        )
        .route(
            "/ai-investigation/conversation/send-message",
            post(investigation_thread::investigation_conversation_send_message),
        )
        .route(
            "/ai-investigation/conversation/respond-to-approval",
            post(investigation_thread::investigation_conversation_respond_to_approval),
        )
        .route(
            "/ai-investigation/conversation/cancel-run",
            post(investigation_thread::investigation_conversation_cancel_run),
        )
        .route(
            "/ai-first-responder/page-now",
            post(first_responder_page_now),
        )
        // Postmortems & Notes
        .route(
            "/incident/generate-postmortem-from-ai/{incidentId}",
            post(generate_incident_postmortem),
        )
        .route(
            "/incident/generate-note-from-ai/{incidentId}",
            post(generate_incident_note),
        )
        .route(
            "/incident-episode/generate-postmortem-from-ai/{episodeId}",
            post(generate_episode_postmortem),
        )
        .route(
            "/alert/generate-note-from-ai/{alertId}",
            post(generate_alert_note),
        )
        .route(
            "/scheduled-maintenance/generate-note-from-ai/{scheduledMaintenanceId}",
            post(generate_maintenance_note),
        )
        .route(
            "/incident-video-call/{callId}/call-summary",
            post(generate_call_summary),
        )
        // AI Insights & Exceptions
        .route("/ai-insight/verdict", post(ai_insight_verdict))
        .route("/ai-insight/resolve", post(ai_insight_resolve))
        .route("/ai-insight/reopen", post(ai_insight_reopen))
        .route("/ai-insight/triage-run", post(ai_insight_triage_run))
        .route(
            "/ai-insight/triage-try-again",
            post(insight_triage_try_again),
        )
        .route(
            "/ai-insight/deploy-regression-revert",
            post(crate::insights_api::ai_insight_deploy_regression_revert),
        )
        .route(
            "/ai-insight/highlights",
            post(crate::insights_api::ai_insight_highlights),
        )
        // Auto-Remediation: Node's AutoRemediationAPI routes, but for the three a fix's step asks
        // for in the code that declares it with, which are Code's (`code_task`).
        .route("/auto-remediation/approve", post(auto_remediation_approve))
        .route("/auto-remediation/dry-run", post(auto_remediation_dry_run))
        .route("/auto-remediation/dismiss", post(auto_remediation_dismiss))
        .route(
            "/auto-remediation/save-as-runbook",
            post(auto_remediation_save_as_runbook),
        )
        .route(
            "/auto-remediation/try-again",
            post(auto_remediation_try_again),
        )
        .route("/auto-remediation/round", post(auto_remediation_round))
        .route(
            "/auto-remediation/round-try-again",
            post(auto_remediation_round_try_again),
        )
        // Security AI
        .route(
            "/security-case/{caseId}/ai-triage",
            post(security_case_triage),
        )
        .route(
            "/security-case/{caseId}/ai-triage/start",
            post(security_case_triage),
        )
        .route(
            "/security-case/{caseId}/ai-triage/evidence",
            post(security_case_evidence),
        )
        .route(
            "/security-case/{caseId}/ai-response",
            post(security_case_response),
        )
        .route(
            "/security-case/{caseId}/ai-response/start",
            post(security_case_response),
        )
        .route(
            "/security-case/{caseId}/ai-response/take-over",
            post(security_case_take_over),
        )
        .route(
            "/security-case/{caseId}/ai-response/page-now",
            post(security_case_page_now),
        )
        .route(
            "/security-case/{caseId}/ai-response/actions/{actionId}/{decision}",
            post(security_case_action_decision),
        )
        .route("/detection-rule/draft-with-ai", post(detection_rule_draft))
        // Code-Fix Server APIs (17 /api/ai-agent*)
        .route("/api/ai-agent/alive", post(code_fix_alive))
        .route(
            "/api/ai-agent-task/get-pending-task-count",
            post(code_fix_get_pending_count),
        )
        .route(
            "/api/ai-agent-task/get-pending-task",
            post(code_fix_get_pending),
        )
        .route(
            "/api/ai-agent-task/update-task-status",
            post(code_fix_update_status),
        )
        .route(
            "/api/ai-agent-task-log/create-log",
            post(code_fix_create_log),
        )
        .route(
            "/api/ai-agent-data/get-exception-details",
            post(code_fix_get_exception_details),
        )
        .route(
            "/api/ai-agent-data/get-code-repositories",
            post(code_fix_get_code_repositories),
        )
        .route(
            "/api/ai-agent-data/get-instrumentation-task-details",
            post(code_fix_get_instrumentation_task_details),
        )
        .route(
            "/api/ai-agent-data/get-github-task-details",
            post(code_fix_get_github_task_details),
        )
        .route(
            "/api/ai-agent-data/get-code-task-details",
            post(code_fix_get_code_task_details),
        )
        .route(
            "/api/ai-agent-data/get-repository-token",
            post(code_fix_get_repository_token),
        )
        .route(
            "/api/ai-agent-data/open-pull-request",
            post(code_fix_open_pr),
        )
        .route(
            "/api/ai-agent-data/record-pull-request",
            post(code_fix_record_pr),
        )
        .route(
            "/api/ai-agent-data/post-github-review",
            post(code_fix_post_github_review),
        )
        .route(
            "/api/ai-agent-data/llm-completion",
            post(code_fix_llm_completion),
        )
        .route(
            "/api/ai-agent-data/get-telemetry-tools",
            post(code_fix_telemetry_tools),
        )
        .route(
            "/api/ai-agent-data/run-telemetry-tool",
            post(code_fix_run_telemetry_tool),
        )
        // Billing, Usage & Provider / External MCP Config
        .route("/ai/recharge", post(ai_recharge))
        .route("/ai/daily-usage", post(ai_daily_usage))
        .route("/llm-provider/global-llms", post(llm_provider_global_llms))
        .route("/llm-provider/test", post(llm_provider_test))
        .route(
            "/llm-observability-connection/test",
            post(crate::insights_api::llm_observability_connection_test),
        )
        .route(
            "/llm-observability-connection/{id}/read-now",
            post(crate::insights_api::llm_observability_connection_read_now),
        )
        .route("/external-mcp-server/test", post(external_mcp_server_test))
        .with_state(state)
}

/// Constructs the Axum router mounting all AI pipeline routes at their Node
/// `/api/...` paths without duplicating routes owned by [`crate::api::build_ai_api_router`]
/// (`/api/ai-chat/providers`, `/api/ai/recharge`, `/api/ai/daily-usage`,
/// `/api/llm-provider/global-llms`), `ou-domain-incidents`
/// (`/api/incident/generate-*-from-ai/*`, `/api/incident-episode/generate-postmortem-from-ai/*`,
/// `/api/alert/generate-note-from-ai/*`, `/api/incident-video-call/*/call-summary`), or
/// `ou-domain-platform` (`/api/scheduled-maintenance/generate-note-from-ai/*`,
/// `/api/security-case/*/ai-*`, `/api/detection-rule/draft-with-ai`).
pub fn build_app_pipelines_router(state: Arc<AiState>) -> Router {
    let mut enforced = (*state).clone();
    enforced.require_auth = true;
    let state = Arc::new(enforced);
    let nested_api = Router::new()
        // Ask AI Chat (except /ai-chat/providers, owned by api::build_ai_api_router)
        .route("/ai-chat/send-message", post(ask_ai::routes::send_message))
        .route(
            "/ai-chat/respond-to-approval",
            post(ask_ai::routes::respond_to_approval),
        )
        .route("/ai-chat/cancel-run", post(ask_ai::routes::cancel_run))
        .route(
            "/ai-chat/message-feedback",
            post(ask_ai::routes::message_feedback),
        )
        .route(
            "/ai-chat/message-test-page",
            post(ask_ai::routes::message_test_page),
        )
        .route(
            "/ai-chat/rename-conversation",
            post(ask_ai::routes::rename_conversation),
        )
        // Ask AI's setup actions, one call each, outside the chat (the MCP server's setup tools)
        .route(
            crate::setup_actions::runner::SETUP_ACTION_RUN_ROUTE,
            post(ask_ai::routes::run_setup_action),
        )
        // SRE Investigations
        // The investigation card of an incident or alert and its buttons (#14462).
        .route(
            "/ai-investigation/incident",
            post(investigation_card::investigation_card_for_incident),
        )
        .route(
            "/ai-investigation/alert",
            post(investigation_card::investigation_card_for_alert),
        )
        .route(
            "/ai-investigation/investigate-now",
            post(investigation_card::investigation_investigate_now),
        )
        .route(
            "/ai-investigation/try-again",
            post(investigation_card::investigation_try_again),
        )
        .route(
            "/ai-investigation/evidence",
            post(investigation_card::investigation_evidence),
        )
        .route(
            "/ai-investigation/verdict",
            post(investigation_card::investigation_verdict),
        )
        .route(
            "/ai-investigation/create-fix-task",
            post(investigation_fix::investigation_create_fix_task),
        )
        .route(
            "/ai-investigation/code-fix-suggestion",
            post(investigation_fix::investigation_code_fix_suggestion),
        )
        .route(
            "/ai-investigation/performance-fix-suggestion",
            post(investigation_fix::investigation_performance_fix_suggestion),
        )
        .route(
            "/ai-investigation/create-performance-fix-task",
            post(investigation_fix::investigation_create_performance_fix_task),
        )
        .route(
            "/ai-investigation/profile-fix-suggestion",
            post(investigation_fix::investigation_profile_fix_suggestion),
        )
        .route(
            "/ai-investigation/create-profile-fix-task",
            post(investigation_fix::investigation_create_profile_fix_task),
        )
        .route(
            "/ai-investigation/telemetry-improvement-suggestion",
            post(investigation_fix::investigation_telemetry_improvement_suggestion),
        )
        .route(
            "/ai-investigation/create-telemetry-improvement-task",
            post(investigation_fix::investigation_create_telemetry_improvement_task),
        )
        .route(
            "/ai-investigation/conversation",
            post(investigation_card::investigation_conversation),
        )
        .route(
            "/ai-investigation/conversation/send-message",
            post(investigation_thread::investigation_conversation_send_message),
        )
        .route(
            "/ai-investigation/conversation/respond-to-approval",
            post(investigation_thread::investigation_conversation_respond_to_approval),
        )
        .route(
            "/ai-investigation/conversation/cancel-run",
            post(investigation_thread::investigation_conversation_cancel_run),
        )
        .route(
            "/ai-first-responder/page-now",
            post(first_responder_page_now),
        )
        // AI Insights & Exceptions
        .route("/ai-insight/verdict", post(ai_insight_verdict))
        .route("/ai-insight/resolve", post(ai_insight_resolve))
        .route("/ai-insight/reopen", post(ai_insight_reopen))
        .route("/ai-insight/triage-run", post(ai_insight_triage_run))
        .route(
            "/ai-insight/triage-try-again",
            post(insight_triage_try_again),
        )
        .route(
            "/ai-insight/deploy-regression-revert",
            post(crate::insights_api::ai_insight_deploy_regression_revert),
        )
        .route(
            "/ai-insight/highlights",
            post(crate::insights_api::ai_insight_highlights),
        )
        // Auto-Remediation: Node's AutoRemediationAPI routes, but for the three a fix's step asks
        // for in the code that declares it with, which are Code's (`code_task`).
        .route("/auto-remediation/approve", post(auto_remediation_approve))
        .route("/auto-remediation/dry-run", post(auto_remediation_dry_run))
        .route("/auto-remediation/dismiss", post(auto_remediation_dismiss))
        .route(
            "/auto-remediation/save-as-runbook",
            post(auto_remediation_save_as_runbook),
        )
        .route(
            "/auto-remediation/try-again",
            post(auto_remediation_try_again),
        )
        .route("/auto-remediation/round", post(auto_remediation_round))
        .route(
            "/auto-remediation/round-try-again",
            post(auto_remediation_round_try_again),
        )
        // Provider / external MCP tests
        .route("/llm-provider/test", post(llm_provider_test))
        .route(
            "/llm-observability-connection/test",
            post(crate::insights_api::llm_observability_connection_test),
        )
        .route(
            "/llm-observability-connection/{id}/read-now",
            post(crate::insights_api::llm_observability_connection_read_now),
        )
        .route("/external-mcp-server/test", post(external_mcp_server_test));

    // Code-Fix Server APIs already carry their `/api/` prefix.
    let agent_api = Router::new()
        .route("/api/ai-agent/alive", post(code_fix_alive))
        .route(
            "/api/ai-agent-task/get-pending-task-count",
            post(code_fix_get_pending_count),
        )
        .route(
            "/api/ai-agent-task/get-pending-task",
            post(code_fix_get_pending),
        )
        .route(
            "/api/ai-agent-task/update-task-status",
            post(code_fix_update_status),
        )
        .route(
            "/api/ai-agent-task-log/create-log",
            post(code_fix_create_log),
        )
        .route(
            "/api/ai-agent-data/get-exception-details",
            post(code_fix_get_exception_details),
        )
        .route(
            "/api/ai-agent-data/get-code-repositories",
            post(code_fix_get_code_repositories),
        )
        .route(
            "/api/ai-agent-data/get-instrumentation-task-details",
            post(code_fix_get_instrumentation_task_details),
        )
        .route(
            "/api/ai-agent-data/get-github-task-details",
            post(code_fix_get_github_task_details),
        )
        .route(
            "/api/ai-agent-data/get-code-task-details",
            post(code_fix_get_code_task_details),
        )
        .route(
            "/api/ai-agent-data/get-repository-token",
            post(code_fix_get_repository_token),
        )
        .route(
            "/api/ai-agent-data/open-pull-request",
            post(code_fix_open_pr),
        )
        .route(
            "/api/ai-agent-data/record-pull-request",
            post(code_fix_record_pr),
        )
        .route(
            "/api/ai-agent-data/post-github-review",
            post(code_fix_post_github_review),
        )
        .route(
            "/api/ai-agent-data/llm-completion",
            post(code_fix_llm_completion),
        )
        .route(
            "/api/ai-agent-data/get-telemetry-tools",
            post(code_fix_telemetry_tools),
        )
        .route(
            "/api/ai-agent-data/run-telemetry-tool",
            post(code_fix_run_telemetry_tool),
        );

    Router::new()
        .nest("/api", nested_api)
        .merge(agent_api)
        .with_state(state)
}

// --- Ask AI Chat handlers ---

async fn chat_providers(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id =
        authorize_optional_project(Some(&body), caller.as_ref(), PipelineAccess::Read)?;
    let list = state
        .pipeline_store
        .list_chat_providers(project_id.as_deref())
        .await?;
    Ok(Json(json!({ "providers": list })))
}

// --- Fixes OneUptime AI offers from an investigation, a trace, a profile or a service ---

/// What the fix routes - of an investigation, a trace, a service and a profile's function -
/// answer on a server whose AI store is not on PostgreSQL, where Code's repositories and runs
/// are not read.
pub const INVESTIGATION_FIXES_NOT_WIRED_MESSAGE: &str = "OneUptime AI's fixes from an investigation, a trace, a service or a profile are read from PostgreSQL, which this server's AI store is not on.";

async fn first_responder_page_now(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(
        &body,
        caller.as_ref(),
        member_or(&state, caller.as_ref(), PipelineAccess::Write),
    )?;
    let inc = opt_str(&body, "incidentId");
    let al = opt_str(&body, "alertId");
    let (is_alert, subject_id) = match (inc, al) {
        (Some(_), Some(_)) => {
            return Err(AiError::BadData(
                "Send one of incidentId or alertId.".to_string(),
            ));
        }
        (Some(i), None) => (false, i),
        (None, Some(a)) => (true, a),
        (None, None) => {
            return Err(AiError::BadData(
                "incidentId or alertId is required".to_string(),
            ));
        }
    };
    // The record read with the person's own permissions, paging on-call policies in its
    // project, and a private record reached through its owners (Node's `AiFirstResponderAPI`).
    if let Some(viewer) = Viewer::of(&state, caller.as_ref(), &project_id) {
        let signal_of = |id: Uuid| {
            if is_alert {
                Signal::Alert(id)
            } else {
                Signal::Incident(id)
            }
        };
        let Ok(id) = Uuid::parse_str(subject_id.trim()) else {
            return Err(AiError::BadData(signal_of(Uuid::nil()).not_found()));
        };
        viewer.assert_may_page_now(signal_of(id)).await?;
    }
    let explicit_reason = opt_str(&body, "reason").filter(|s| !s.trim().is_empty());
    let reason = if let Some(r) = explicit_reason {
        r.to_string()
    } else if let (Some(pool), Some(uid_str)) = (
        state.pipeline_store.pg_pool(),
        effective_user_id(&body, caller.as_ref()),
    ) {
        if let Ok(uid) = Uuid::parse_str(&uid_str) {
            let name: Option<String> = sqlx::query_scalar(
                r#"SELECT COALESCE(NULLIF("name", ''), "email") FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(uid)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten();
            match name {
                Some(n) if !n.trim().is_empty() => format!("{} pressed Page now.", n.trim()),
                _ => "Someone pressed Page now.".to_string(),
            }
        } else {
            "Someone pressed Page now.".to_string()
        }
    } else {
        "Someone pressed Page now.".to_string()
    };

    if let Some(releaser) = &state.first_responder_hold_releaser {
        let started_runs = releaser
            .release_holds(&project_id, is_alert, subject_id, &reason)
            .await?;
        return Ok(Json(json!({
            "startedRuns": started_runs,
            "subjectId": subject_id,
            "paged": started_runs > 0,
            "holdReleased": started_runs > 0
        })));
    }
    if let (Some(pool), Ok(project_uuid), Ok(subject_uuid)) = (
        state.pipeline_store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(subject_id),
    ) {
        let started_runs = release_first_responder_holds_in_pg_with_feed(
            pool,
            project_uuid,
            is_alert,
            subject_uuid,
            &reason,
            Utc::now(),
            Some(&state.run_feed),
        )
        .await
        .map_err(AiError::Internal)?;
        return Ok(Json(json!({
            "startedRuns": started_runs,
            "subjectId": subject_id,
            "paged": started_runs > 0,
            "holdReleased": started_runs > 0
        })));
    }
    Ok(Json(json!({
        "startedRuns": 0,
        "subjectId": subject_id,
        "paged": false,
        "holdReleased": false
    })))
}

// --- Postmortems & Notes handlers ---

async fn generate_incident_postmortem(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(incident_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let pm = state
        .generate_text(
            &project_id,
            "Postmortem Generation",
            &format!("Generate postmortem for incident {incident_id}"),
            Some(&incident_id),
            None,
        )
        .await?;
    Ok(Json(json!({
        "incidentId": incident_id,
        "postmortem": pm
    })))
}

async fn generate_incident_note(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(incident_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let note = state
        .generate_text(
            &project_id,
            "Incident Note Generation",
            &format!("Draft operator note for incident {incident_id}"),
            Some(&incident_id),
            None,
        )
        .await?;
    Ok(Json(json!({ "incidentId": incident_id, "note": note })))
}

async fn generate_episode_postmortem(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(episode_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let pm = state
        .generate_text(
            &project_id,
            "Episode Postmortem Generation",
            &format!("Generate postmortem for incident episode {episode_id}"),
            None,
            None,
        )
        .await?;
    Ok(Json(json!({ "episodeId": episode_id, "postmortem": pm })))
}

async fn generate_alert_note(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(alert_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let note = state
        .generate_text(
            &project_id,
            "Alert Note Generation",
            &format!("Draft note for alert {alert_id}"),
            None,
            Some(&alert_id),
        )
        .await?;
    Ok(Json(json!({ "alertId": alert_id, "note": note })))
}

async fn generate_maintenance_note(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(maintenance_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let note = state
        .generate_text(
            &project_id,
            "Scheduled Maintenance Note Generation",
            &format!("Draft update note for maintenance {maintenance_id}"),
            None,
            None,
        )
        .await?;
    Ok(Json(
        json!({ "scheduledMaintenanceId": maintenance_id, "note": note }),
    ))
}

async fn generate_call_summary(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(call_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let summary = state
        .generate_text(
            &project_id,
            AI_INCIDENT_CALL_SUMMARY_FEATURE,
            &format!("Summarize incident call {call_id}"),
            opt_str(&body, "incidentId"),
            None,
        )
        .await?;
    Ok(Json(json!({ "callId": call_id, "summary": summary })))
}

// --- AI Insights & Exceptions handlers ---

async fn ai_insight_verdict(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let acting_user = effective_user_id(&body, caller.as_ref());
    let verdict = match opt_str(&body, "verdict") {
        Some(verdict @ ("Confirmed" | "Dismissed")) => verdict.to_string(),
        _ => {
            return Err(AiError::BadData(
                crate::insights_api::INVALID_VERDICT_MESSAGE.to_string(),
            ))
        }
    };
    let insight =
        crate::insights_api::find_accessible_insight(&state, caller.as_ref(), &body).await?;
    let updated = state
        .pipeline_store
        .apply_insight_action(
            &insight.id,
            AiInsightAction::Verdict {
                verdict: verdict.clone(),
                user_id: acting_user,
            },
        )
        .await?;
    let status = updated.map(|insight| insight.status);
    Ok(Json(
        json!({ "insightId": insight.id, "verdict": verdict, "status": status }),
    ))
}

async fn ai_insight_resolve(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let insight =
        crate::insights_api::find_accessible_insight(&state, caller.as_ref(), &body).await?;
    match insight.status.as_str() {
        "Resolved" => {
            return Err(AiError::BadData(
                crate::insights_api::INSIGHT_ALREADY_RESOLVED_MESSAGE.to_string(),
            ))
        }
        "Dismissed" => {
            return Err(AiError::BadData(
                crate::insights_api::INSIGHT_ALREADY_DISMISSED_MESSAGE.to_string(),
            ))
        }
        _ => {}
    }
    let user_id = effective_user_id(&body, caller.as_ref());
    let updated = state
        .pipeline_store
        .apply_insight_action(&insight.id, AiInsightAction::Resolve { user_id })
        .await?;
    let status = updated.map_or(insight.status, |insight| insight.status);
    Ok(Json(json!({ "insightId": insight.id, "status": status })))
}

async fn ai_insight_reopen(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let insight =
        crate::insights_api::find_accessible_insight(&state, caller.as_ref(), &body).await?;
    let updated = state
        .pipeline_store
        .apply_insight_action(&insight.id, AiInsightAction::Reopen)
        .await?;
    let status = updated.map_or(insight.status, |insight| insight.status);
    Ok(Json(json!({ "insightId": insight.id, "status": status })))
}

/// `AIInsightService.MAX_TRIAGE_RUN_EVENTS`: the newest steps of a triage the panel shows.
const MAX_TRIAGE_RUN_EVENTS: usize = 500;

/// `AiRunRefusalCode.InsightNotFoundOrNoAccess`.
const INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE: &str =
    "AI insight not found (or you do not have access to it).";

/// The insight of `insightId`, once the caller may read it (`findAccessibleInsight`).
pub(crate) async fn accessible_insight(
    state: &AiState,
    caller: Option<&InteractionProps>,
    body: &Map<String, Value>,
) -> Result<crate::store::AiInsightRecord, AiError> {
    let insight_id = opt_str(body, "insightId")
        .ok_or_else(|| AiError::BadData("insightId is required.".to_string()))?;
    let insight = state
        .pipeline_store
        .get_insight(insight_id)
        .await?
        .ok_or_else(|| AiError::NotFound(INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE.to_string()))?;
    let not_found = || AiError::NotFound(INSIGHT_NOT_FOUND_OR_NO_ACCESS_MESSAGE.to_string());
    authorize_resource_project(
        Some(body),
        caller,
        &insight.project_id,
        member_or(state, caller, PipelineAccess::Read),
    )
    .map_err(|_| not_found())?;
    // Under the person's own permissions (`findAccessibleInsight`).
    if let Some(viewer) = Viewer::of(state, caller, &insight.project_id) {
        let id = Uuid::parse_str(&insight.id).map_err(|_| not_found())?;
        if !viewer.reads("AIInsight", id).await? {
            return Err(not_found());
        }
    }
    Ok(insight)
}

/// The access a route that reads its record with the person's own permissions asks of the
/// project ([`Viewer`]): membership alone where it reads that way, else `coarse` - for a store
/// not on PostgreSQL, or a router that asks nobody to sign in.
pub(crate) fn member_or(
    state: &AiState,
    caller: Option<&InteractionProps>,
    coarse: PipelineAccess,
) -> PipelineAccess {
    if caller.is_none() || state.pipeline_store.pg_service().is_none() {
        return coarse;
    }
    if coarse.is_write() {
        PipelineAccess::MemberWrite
    } else {
        PipelineAccess::MemberRead
    }
}

/// A date as `BaseModel.toJSON` writes it.
fn json_date(at: DateTime<Utc>) -> Value {
    json!({ "_type": "DateTime", "value": at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true) })
}

/// `POST /ai-insight/triage-run` (Node's `AIInsightAPI`): the insight's triage run and its
/// newest steps, read only - an insight without one answers `{ run: null, events: [] }`. It
/// never starts a model call, however often the panel asks.
async fn ai_insight_triage_run(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let insight = accessible_insight(&state, caller.as_ref(), &body).await?;
    let empty = json!({
        "run": null,
        "events": [],
        "hasEarlierEvents": false,
        "mayTryAgain": false,
    });
    let Some(run_id) = insight.triage_ai_run_id.as_deref() else {
        return Ok(Json(empty));
    };
    let Some(run) = state.pipeline_store.get_run(run_id).await? else {
        return Ok(Json(empty));
    };
    let events = state.pipeline_store.list_run_events(&run.id).await?;
    let has_earlier_events = events.len() > MAX_TRIAGE_RUN_EVENTS;
    let newest = &events[events.len().saturating_sub(MAX_TRIAGE_RUN_EVENTS)..];
    let events_json: Vec<Value> = newest
        .iter()
        .map(|event| {
            json!({
                "_id": event.id,
                "sequence": event.sequence,
                "eventType": event.event_type,
                "toolName": event.tool_name,
                "resultSummary": event.result_summary,
                "createdAt": json_date(event.created_at),
            })
        })
        .collect();
    Ok(Json(json!({
        "run": {
            "_id": run.id,
            "status": run.status,
            "startedAt": run.started_at.map(json_date),
            "completedAt": run.completed_at.map(json_date),
            "errorMessage": run.error_message,
            "llmCallCount": run.llm_call_count,
            "toolCallCount": run.tool_call_count,
            "totalTokens": run.total_tokens,
            "createdAt": json_date(run.created_at),
        },
        "events": events_json,
        "hasEarlierEvents": has_earlier_events,
        // Try again is for a triage that did not finish, and for whoever reads this insight.
        "mayTryAgain": did_not_finish(&run.status),
    })))
}

// --- Auto-Remediation handlers (Node's AutoRemediationAPI routes, #14463 #2 & #3; the declared code
// change routes are Code's, `code_task::declared_code_changes`) ---

fn require_suggestion_id(body: &Map<String, Value>) -> Result<&str, AiError> {
    opt_str(body, "suggestionId")
        .or_else(|| opt_str(body, "remediationId"))
        .ok_or_else(|| AiError::BadData("suggestionId is required.".to_string()))
}

async fn auto_remediation_approve(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    state
        .gate_ai_call(&project_id, AI_REMEDIATION_EXECUTION_FEATURE, None, None)
        .await?;

    // NEVER invent a UUID or insert an unrelated row! Require an existing suggestionId (`#14463` #2).
    let suggestion_id_str = require_suggestion_id(&body)?;
    let expected_fp = opt_str(&body, "expectedPlanFingerprint");
    let expected_step = opt_str(&body, "expectedApprovalStep");
    let acting_user = effective_user_id(&body, caller.as_ref());

    if let (Some(pool), Ok(project_uuid), Ok(suggestion_uuid)) = (
        state.pipeline_store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(suggestion_id_str),
    ) {
        let service = match caller {
            Some(_) => Some(permissions_service(&state)?),
            None => None,
        };
        let approver = match (caller.as_ref(), service.as_deref()) {
            (Some(props), Some(service)) => Approver::Person(Person { service, props }),
            _ => {
                Approver::NotSignedIn(acting_user.as_deref().and_then(|s| Uuid::parse_str(s).ok()))
            }
        };
        let outcome = approve_and_execute_suggestion_pg(
            pool,
            project_uuid,
            suggestion_uuid,
            approver,
            expected_fp,
            expected_step,
            "Dashboard",
        )
        .await
        .map_err(|(code, msg)| match code {
            http::StatusCode::NOT_FOUND => AiError::NotFound(msg),
            http::StatusCode::FORBIDDEN => AiError::Forbidden(msg),
            http::StatusCode::CONFLICT => AiError::Conflict(msg),
            http::StatusCode::BAD_REQUEST => AiError::BadData(msg),
            _ => AiError::Internal(msg),
        })?;
        if let Some(messaging) = state.workspace_messaging.as_deref() {
            crate::auto_remediation::chat_message::refresh_kept_messages(
                pool,
                messaging,
                state.dashboard_url.as_deref(),
                crate::auto_remediation::DEFAULT_PRODUCT_NAME,
                project_uuid,
                suggestion_uuid,
            )
            .await;
        }
        return Ok(Json(json!({
            "suggestionId": outcome.suggestion_id.to_string(),
            "remediationId": outcome.suggestion_id.to_string(),
            "status": outcome.status,
            "suggestionType": outcome.suggestion_type,
            "isWaitingForSecondApproval": outcome.is_waiting_for_second_approval,
            "runbookExecutionId": outcome.runbook_execution_id.map(|u| u.to_string()),
            "ok": true
        })));
    }

    // In-memory store path: look up existing suggestion (never insert a stray row!).
    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id_str)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id_str}' not found."
            ))
        })?;
    authorize_resource_project(
        Some(&body),
        caller.as_ref(),
        &existing.project_id,
        PipelineAccess::Write,
    )?;
    if existing.status != "Suggested" {
        return Err(AiError::BadData(format!(
            "Only suggestions in 'Suggested' status can be approved (current status: '{}').",
            existing.status
        )));
    }
    if let Some(exp) = expected_fp {
        let current = compute_remediation_plan_fingerprint(
            &existing.suggestion_type,
            existing.runbook_id.as_deref(),
            existing.command_plan.as_ref(),
            existing.mcp_tool_call_plan.as_ref(),
        );
        if !is_valid_plan_fingerprint(exp) || exp != current {
            return Err(AiError::Conflict(PLAN_CHANGED_MESSAGE.to_string()));
        }
    }
    if existing.suggestion_type == "CommandPlan" {
        if let Some(reason) = crate::remediation::refusal_of_plan(existing.command_plan.as_ref()) {
            return Err(AiError::Forbidden(reason));
        }
    }
    let now = Utc::now();
    let updated = state
        .pipeline_store
        .update_remediation_suggestion(
            suggestion_id_str,
            AutoRemediationSuggestionUpdate {
                status: Some("Approved".to_string()),
                approved_by_user_id: acting_user,
                approved_at: Some(now),
                ..AutoRemediationSuggestionUpdate::default()
            },
        )
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id_str}' not found."
            ))
        })?;
    Ok(Json(json!({
        "suggestionId": updated.id,
        "remediationId": updated.id,
        "status": updated.status,
        "suggestionType": updated.suggestion_type,
        "isWaitingForSecondApproval": false,
        "ok": true
    })))
}

async fn auto_remediation_dry_run(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let access = member_or(&state, caller.as_ref(), PipelineAccess::Write);
    let project_id = require_authorized_project_id(&body, caller.as_ref(), access)?;
    state
        .gate_ai_call(&project_id, AI_REMEDIATION_EXECUTION_FEATURE, None, None)
        .await?;

    let suggestion_id = require_suggestion_id(&body)?;
    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id}' not found."
            ))
        })?;
    authorize_resource_project(Some(&body), caller.as_ref(), &existing.project_id, access)?;
    // Asked by someone who could approve the fix: the same bar holds - reading the fix,
    // starting runbook executions, reaching a private record, and an edit of every resource
    // the plan changes (Node's `RemediationApproval.startDryRun`).
    let person = match (
        caller.as_ref(),
        state.pipeline_store.pg_service(),
        Uuid::parse_str(suggestion_id.trim()),
        Uuid::parse_str(&existing.project_id),
    ) {
        (Some(props), Some(service), Ok(fix), Ok(project)) => Some((props, service, fix, project)),
        _ => None,
    };
    if let Some((props, service, fix, project)) = &person {
        let subject = fix_signal(&existing).map(|signal| match signal {
            Signal::Incident(id) => Subject::Incident(id),
            Signal::Alert(id) => Subject::Alert(id),
        });
        Person { service, props }
            .assert_may_decide(Decision::Approve, *project, *fix, subject)
            .await?;
    }
    if existing.status != "Suggested" || existing.suggestion_type != "CommandPlan" {
        return Err(AiError::BadData(
            "Only a fix that waits for approval can be checked with a dry run.".to_string(),
        ));
    }
    // Its record, and the Cloud AI agent it asks: not while either is switched off on the server
    // (`RemediationFixProducts.ofDryRun`).
    if let Some(products) = state.server_products() {
        if existing.incident_id.is_some() {
            products.assert_product_is_on(ProductKey::Incidents).await?;
        }
        if existing.alert_id.is_some() {
            products.assert_product_is_on(ProductKey::Alerts).await?;
        }
        products.assert_product_is_on(ProductKey::Cloud).await?;
    }
    let plan = CommandPlan::parse(existing.command_plan.as_ref());
    let changes = plan
        .as_ref()
        .map_or(0, |plan| cloud_dry_run::changes_to_dry_run(plan).len());
    if changes == 0 {
        return Err(AiError::BadData(NOTHING_TO_DRY_RUN_MESSAGE.to_string()));
    }
    if let (Some((props, service, _, project)), Some(plan)) = (&person, plan.as_ref()) {
        Person { service, props }
            .assert_may_change_what(*project, plan)
            .await?;
    }
    let pool = state.pipeline_store.pg_pool().ok_or_else(|| {
        AiError::Internal(
            "This server keeps no fixes in PostgreSQL, so it cannot send their dry runs to an agent."
                .to_string(),
        )
    })?;
    let fix = Uuid::parse_str(suggestion_id.trim())
        .map_err(|_| AiError::BadData("suggestionId is required.".to_string()))?;
    // Answered once each change is marked as being checked: the card's read right after shows
    // the dry run on its way and polls until the answers land on the plan's steps.
    let started = cloud_dry_run::start(pool, fix)
        .await
        .map_err(|error| AiError::Internal(format!("The dry run could not be started: {error}")))?;
    let (started, changes) = match started {
        cloud_dry_run::Start::Started { changes } => (true, changes),
        // Another dry run of it marked its changes already.
        cloud_dry_run::Start::Busy => (false, changes),
        cloud_dry_run::Start::NotAwaitingApproval => {
            return Err(AiError::BadData(
                "This fix no longer waits for approval, so there is nothing to dry-run."
                    .to_string(),
            ))
        }
        cloud_dry_run::Start::NothingToCheck => {
            return Err(AiError::BadData(NOTHING_TO_DRY_RUN_MESSAGE.to_string()))
        }
    };
    Ok(Json(json!({
        "suggestionId": existing.id,
        "remediationId": existing.id,
        "started": started,
        "changes": changes,
        "ok": true
    })))
}

/// What Dry run again says of a fix with no cloud change to check (`startDryRun`).
const NOTHING_TO_DRY_RUN_MESSAGE: &str =
    "This fix changes no cloud account, so there is nothing to dry-run.";

/// The incident or alert a fix is about.
fn fix_signal(fix: &AutoRemediationSuggestionRecord) -> Option<Signal> {
    let id = |id: &Option<String>| id.as_deref().and_then(|id| Uuid::parse_str(id).ok());
    id(&fix.incident_id)
        .map(Signal::Incident)
        .or_else(|| id(&fix.alert_id).map(Signal::Alert))
}

/// The buckets a person's requests about an AI fix's round are counted in
/// (`AutoRemediationRoundRateLimitBucket`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RoundBucket {
    /// Reading what a fix's round did: polled by the Remediation step.
    Read,
    /// Try again, on a fix whose round stopped or on the record (Code's Try again too).
    TryAgain,
}

impl RoundBucket {
    /// Node's name for the bucket, in its keys.
    const fn name(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::TryAgain => "try-again",
        }
    }

    /// Requests one person may make in a window: 1,800 reads (a round at work read every 15
    /// seconds holds 30 in view at once), 30 presses of Try again.
    const fn per_user_limit(self) -> u64 {
        match self {
            Self::Read => 1800,
            Self::TryAgain => 30,
        }
    }

    /// What a refused request is told (`REMEDIATION_ROUND_READ_TOO_OFTEN`,
    /// `getRemediationRoundTryAgainRefusal(TooManyTries)`).
    const fn refusal(self) -> &'static str {
        match self {
            Self::Read => "You have read AI fixes too often in the last few minutes. Wait a few minutes, then try again.",
            Self::TryAgain => crate::code_task::CODE_TASK_TRY_AGAIN_TOO_MANY_MESSAGE,
        }
    }
}

/// The window both buckets count in, in seconds.
const ROUND_RATE_LIMIT_WINDOW_SECONDS: u64 = 15 * 60;

/// Where the counts are kept (Node's keys, so Node's servers and these count together).
const ROUND_RATE_LIMIT_KEY_PREFIX: &str = "autoremediationround:rl:";

/// Counts one request of the signed-in person in `bucket` (`AutoRemediationRoundRateLimit`),
/// before anything is read: `Err` with a 429 and `Retry-After` when they went over its limit this
/// window. Every request is counted, a refused one included. A request that names nobody is not
/// counted (its route refuses it), and a counter that cannot be reached lets it through.
async fn count_round_request(
    state: &AiState,
    caller: Option<&InteractionProps>,
    bucket: RoundBucket,
) -> Result<(), AiError> {
    let Some(counters) = state.round_counters.as_ref() else {
        return Ok(());
    };
    let Some(user) = caller
        .and_then(|props| props.user_id.as_deref())
        .map(|user| user.trim().to_ascii_lowercase())
        .filter(|user| Uuid::try_parse(user).is_ok_and(|id| id.hyphenated().to_string() == *user))
    else {
        return Ok(());
    };
    let now_ms = u64::try_from(Utc::now().timestamp_millis()).unwrap_or(0);
    let window_ms = ROUND_RATE_LIMIT_WINDOW_SECONDS * 1000;
    let key = format!(
        "{ROUND_RATE_LIMIT_KEY_PREFIX}{}:u:{user}:{}",
        bucket.name(),
        now_ms / window_ms
    );
    let ttl = std::time::Duration::from_secs(ROUND_RATE_LIMIT_WINDOW_SECONDS * 2);
    match counters.increment_with_expiry(&key, ttl).await {
        Ok(count) if count > bucket.per_user_limit() => {
            ou_security::count_rate_limit_refusal(
                bucket.name(),
                ou_security::RateLimitGranularity::Fixed,
            );
            if count == bucket.per_user_limit() + 1 {
                tracing::warn!(
                    "AutoRemediationRoundRateLimit: refused {} requests from user {user} for the rest of this window",
                    bucket.name()
                );
            }
            Err(AiError::TooManyRequestsRetryAfter {
                message: bucket.refusal().to_string(),
                retry_after_seconds: (window_ms - now_ms % window_ms).div_ceil(1000).max(1),
            })
        }
        Ok(_) => Ok(()),
        Err(error) => {
            ou_security::count_rate_limit_unavailable();
            tracing::warn!(
                %error,
                "AutoRemediationRoundRateLimit: rate limit counter unavailable, allowing {} requests unthrottled",
                bucket.name()
            );
            Ok(())
        }
    }
}

/// The service a person's permissions on a fix are read through. A server that has none decides
/// about no fix.
fn permissions_service(state: &AiState) -> Result<Arc<ou_db_pg::PgService>, AiError> {
    state.pipeline_store.pg_service().ok_or_else(|| {
        AiError::Internal(
            "This server cannot tell who may decide about a fix, so nothing was done.".to_string(),
        )
    })
}

async fn auto_remediation_dismiss(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let acting_user = effective_user_id(&body, caller.as_ref());
    let suggestion_id = require_suggestion_id(&body)?;

    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id}' not found."
            ))
        })?;
    authorize_resource_project(
        Some(&body),
        caller.as_ref(),
        &existing.project_id,
        PipelineAccess::Write,
    )?;
    if let (Some(props), Some(_), Ok(fix), Ok(project)) = (
        caller.as_ref(),
        state.pipeline_store.pg_pool(),
        Uuid::parse_str(suggestion_id),
        Uuid::parse_str(&existing.project_id),
    ) {
        let record = |id: &Option<String>| id.as_deref().and_then(|id| Uuid::parse_str(id).ok());
        let subject = record(&existing.incident_id)
            .map(Subject::Incident)
            .or_else(|| record(&existing.alert_id).map(Subject::Alert));
        let service = permissions_service(&state)?;
        let person = Person {
            service: &service,
            props,
        };
        person
            .assert_may_decide(Decision::Dismiss, project, fix, subject)
            .await?;
    }
    if !matches!(existing.status.as_str(), "Suggested" | "Planning") {
        return Err(AiError::BadData(format!(
            "Only 'Suggested' or 'Planning' remediations can be dismissed (current status: '{}').",
            existing.status
        )));
    }
    if let Some(exp) = opt_str(&body, "expectedPlanFingerprint") {
        let current = compute_remediation_plan_fingerprint(
            &existing.suggestion_type,
            existing.runbook_id.as_deref(),
            existing.command_plan.as_ref(),
            existing.mcp_tool_call_plan.as_ref(),
        );
        if !is_valid_plan_fingerprint(exp) || exp != current {
            return Err(AiError::Conflict(PLAN_CHANGED_MESSAGE.to_string()));
        }
    }

    let now = Utc::now();
    let updated = state
        .pipeline_store
        .update_remediation_suggestion(
            suggestion_id,
            AutoRemediationSuggestionUpdate {
                status: Some("Dismissed".to_string()),
                dismissed_by_user_id: acting_user,
                dismissed_at: Some(now),
                ..AutoRemediationSuggestionUpdate::default()
            },
        )
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id}' not found."
            ))
        })?;

    if let (Some(pool), Ok(pid)) = (state.pipeline_store.pg_pool(), Uuid::parse_str(&project_id)) {
        let inc_uuid = updated
            .incident_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let al_uuid = updated
            .alert_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let run_uuid = updated
            .ai_run_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        post_remediation_feed(
            pool,
            pid,
            inc_uuid,
            al_uuid,
            run_uuid,
            "**Auto-remediation suggestion dismissed.**",
            now,
        )
        .await;
        if let (Some(messaging), Ok(sid)) = (
            state.workspace_messaging.as_deref(),
            Uuid::parse_str(suggestion_id),
        ) {
            crate::auto_remediation::chat_message::refresh_kept_messages(
                pool,
                messaging,
                state.dashboard_url.as_deref(),
                crate::auto_remediation::DEFAULT_PRODUCT_NAME,
                pid,
                sid,
            )
            .await;
        }
    }

    Ok(Json(json!({
        "suggestionId": updated.id,
        "remediationId": updated.id,
        "status": "Dismissed",
        "ok": true
    })))
}

async fn auto_remediation_save_as_runbook(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    // A runbook is made in Runbooks: not while it is switched off on the server
    // (`ServerProductRoutes.refuseWhileOff(ProductKey.Runbooks)`).
    if let Some(products) = state.server_products() {
        products.assert_product_is_on(ProductKey::Runbooks).await?;
    }
    let access = member_or(&state, caller.as_ref(), PipelineAccess::Write);
    let project_id = require_authorized_project_id(&body, caller.as_ref(), access)?;
    let acting_user = effective_user_id(&body, caller.as_ref());
    let suggestion_id = require_suggestion_id(&body)?;

    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id}' not found."
            ))
        })?;
    authorize_resource_project(Some(&body), caller.as_ref(), &existing.project_id, access)?;
    let fix = Uuid::parse_str(suggestion_id.trim())
        .map_err(|_| AiError::BadData("suggestionId is required.".to_string()))?;
    // The fix read with the person's own permissions (`findReadableSuggestionId`).
    if let Some(viewer) = Viewer::of(&state, caller.as_ref(), &existing.project_id) {
        viewer.assert_reads_fix(fix).await?;
    }
    let pool = state.pipeline_store.pg_pool().ok_or_else(|| {
        AiError::Internal(
            "This server keeps no fixes in PostgreSQL, so none can be saved as a runbook."
                .to_string(),
        )
    })?;
    let service = state.pipeline_store.pg_service();
    let saved = save_verified_fix_as_runbook(
        pool,
        service.as_deref(),
        fix,
        &project_id,
        caller.as_ref(),
        acting_user.as_deref(),
    )
    .await?;
    Ok(Json(json!({
        "suggestionId": existing.id,
        "remediationId": existing.id,
        "runbookId": saved.0.to_string(),
        "runbookName": saved.1,
        "ok": true
    })))
}

/// Writes the verified fix `fix` down as a runbook, as the person asking
/// (`VerifiedFixRunbookSave.save`): only a verified fix of OneUptime AI's own commands or MCP
/// changes, once. The runbook is created with their permissions - whoever may not create runbooks
/// is refused as on the Runbooks page - starts turned off, and is named after the fix, unique in
/// the project. The fix then names it, and its incident's or alert's feed says so. The runbook's
/// id and name.
async fn save_verified_fix_as_runbook(
    pool: &sqlx::PgPool,
    service: Option<&ou_db_pg::PgService>,
    fix: Uuid,
    project_id: &str,
    caller: Option<&InteractionProps>,
    acting_user: Option<&str>,
) -> Result<(Uuid, String), AiError> {
    use crate::auto_remediation::mcp_plan::McpCallPlan;
    use crate::auto_remediation::suggestion::{SuggestionType, VerificationStatus};
    use crate::auto_remediation::verified_fix_runbook::{self, SubjectText};

    let read = |error: sqlx::Error| AiError::Internal(format!("failed to read the fix: {error}"));
    let row = sqlx::query(
        r#"SELECT s."projectId", s."incidentId", s."alertId", s."suggestionType",
                  s."verificationStatus", s."commandPlan", s."mcpToolCallPlan",
                  s."savedAsRunbookId",
                  i.title AS "incidentTitle", i."incidentNumber",
                  i."incidentNumberWithPrefix",
                  a.title AS "alertTitle", a."alertNumber", a."alertNumberWithPrefix"
           FROM "AutoRemediationSuggestion" s
           LEFT JOIN "Incident" i ON i."_id" = s."incidentId"
           LEFT JOIN "Alert" a ON a."_id" = s."alertId"
           WHERE s."_id" = $1 AND s."deletedAt" IS NULL"#,
    )
    .bind(fix)
    .fetch_optional(pool)
    .await
    .map_err(read)?
    .ok_or_else(|| {
        AiError::BadData(
            "Auto-remediation suggestion not found (or you do not have access to it).".to_string(),
        )
    })?;
    let fix_project: Uuid = row.try_get("projectId").map_err(read)?;
    let incident_id: Option<Uuid> = row.try_get("incidentId").map_err(read)?;
    let alert_id: Option<Uuid> = row.try_get("alertId").map_err(read)?;
    let text = |column: &str| -> Result<Option<String>, AiError> {
        row.try_get::<Option<String>, _>(column).map_err(read)
    };
    let handle = |with_prefix: Option<String>, number: Option<i32>| {
        with_prefix
            .filter(|handle| !handle.is_empty())
            .or_else(|| number.map(|number| format!("#{number}")))
            .unwrap_or_default()
    };
    let subject = if incident_id.is_some() {
        SubjectText {
            kind: "incident",
            handle: handle(
                text("incidentNumberWithPrefix")?,
                row.try_get("incidentNumber").map_err(read)?,
            ),
            title: text("incidentTitle")?.unwrap_or_default(),
        }
    } else if alert_id.is_some() {
        SubjectText {
            kind: "alert",
            handle: handle(
                text("alertNumberWithPrefix")?,
                row.try_get("alertNumber").map_err(read)?,
            ),
            title: text("alertTitle")?.unwrap_or_default(),
        }
    } else {
        SubjectText {
            kind: "incident",
            ..SubjectText::default()
        }
    };
    let command_plan = CommandPlan::parse(
        row.try_get::<Option<Value>, _>("commandPlan")
            .map_err(read)?
            .as_ref(),
    );
    let mcp_plan = McpCallPlan::parse(
        row.try_get::<Option<Value>, _>("mcpToolCallPlan")
            .map_err(read)?
            .as_ref(),
    );
    let saved_as: Option<Uuid> = row.try_get("savedAsRunbookId").map_err(read)?;
    let saved_as = saved_as.map(|id| id.to_string());
    let input = verified_fix_runbook::Input {
        suggestion_type: text("suggestionType")?
            .as_deref()
            .and_then(SuggestionType::from_value),
        verification_status: text("verificationStatus")?
            .as_deref()
            .and_then(VerificationStatus::from_value),
        command_plan: command_plan.as_ref(),
        mcp_plan: mcp_plan.as_ref(),
        saved_as_runbook_id: saved_as.as_deref(),
        subject: &subject,
    };
    if let Some(refusal) = verified_fix_runbook::refusal(&input) {
        return Err(AiError::BadData(refusal.message().to_string()));
    }
    let draft = verified_fix_runbook::build(&input);

    // Names that start the same, to make this one unique (`QueryHelper.startsWith`).
    let prefix = js_trim_lowercase(&draft.name)
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_");
    let taken: Vec<String> = sqlx::query_scalar(
        r#"SELECT name FROM "Runbook"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND CAST(name AS TEXT) ILIKE $2
           LIMIT 1000"#,
    )
    .bind(fix_project)
    .bind(format!("{prefix}%"))
    .fetch_all(pool)
    .await
    .map_err(read)?;
    let name = verified_fix_runbook::unique_name(&draft.name, &taken);

    // As the person: their permission to create runbooks is asked, and the runbook is theirs.
    // Its steps are OneUptime's - what its verified fix ran - so they are written as the
    // server's (`ServerSetColumns`), and it starts turned off: nobody runs it, and OneUptime AI
    // never picks it, until it is reviewed and turned on.
    let props = caller.cloned().unwrap_or_else(|| {
        let mut props = InteractionProps::root();
        props.tenant_id = Some(project_id.to_string());
        props.user_id = acting_user.map(str::to_string);
        props
    });
    let service = service.ok_or_else(|| {
        AiError::Internal(
            "This server cannot create a runbook as the person who asks, so the fix was not saved as one."
                .to_string(),
        )
    })?;
    let table = crate::hooks::table("Runbook")?;
    let mut data = Map::new();
    data.insert("projectId".to_string(), json!(fix_project.to_string()));
    data.insert("name".to_string(), json!(name));
    data.insert("description".to_string(), json!(draft.description));
    data.insert("isEnabled".to_string(), json!(false));
    let mut create_by = ou_db_pg::CreateBy::new(data, props.clone());
    create_by
        .server_set_columns
        .insert("steps".to_string(), json!(draft.steps));
    let created = service.create_with(table, create_by).await?;
    let runbook = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        .ok_or_else(|| {
            AiError::BadData("The runbook was not saved. Try again in a moment.".to_string())
        })?;
    sqlx::query(
        r#"UPDATE "AutoRemediationSuggestion" SET "savedAsRunbookId" = $2 WHERE "_id" = $1"#,
    )
    .bind(fix)
    .bind(runbook)
    .execute(pool)
    .await
    .map_err(|error| {
        AiError::Internal(format!(
            "The runbook was saved, but the fix could not name it: {error}"
        ))
    })?;

    // Best effort: the runbook is saved whatever the feed says.
    let markdown = ou_markdown::escape::FeedMarkdown::template(
        &[
            "📘 Saved OneUptime AI's verified fix as the runbook **",
            "**. It stays off until someone reviews its steps and turns it on.",
        ],
        &[ou_markdown::escape::MarkdownArg::Text(&name)],
    )
    .to_string();
    let feed = match (incident_id, alert_id) {
        (Some(incident), _) => Some((
            ou_model_hooks::incident_feed::INCIDENT_FEED,
            incident,
            ou_model_hooks::incident_feed::IncidentFeedEventType::AUTO_REMEDIATION.as_str(),
        )),
        (None, Some(alert)) => Some((
            ou_model_hooks::alert_feed::ALERT_FEED,
            alert,
            ou_model_hooks::alert_feed::AlertFeedEventType::AUTO_REMEDIATION.as_str(),
        )),
        (None, None) => None,
    };
    if let Some((feed, record, event_type)) = feed {
        let item = ou_model_hooks::feed::FeedItem {
            record_id: record.to_string(),
            project_id: fix_project.to_string(),
            event_type: event_type.to_string(),
            feed_info_in_markdown: markdown,
            display_color: Some(crate::auto_remediation::feed::INDIGO_500.to_string()),
            user_id: props.user_id.clone(),
            ..ou_model_hooks::feed::FeedItem::default()
        };
        if ou_model_hooks::feed::create_feed_item(service, feed, item)
            .await
            .is_none()
        {
            tracing::error!(%fix, "the saved runbook could not be said on its fix's feed");
        }
    }
    Ok((runbook, name))
}

/// `text.toLowerCase().trim()`, as `QueryHelper.startsWith` reads its prefix.
fn js_trim_lowercase(text: &str) -> String {
    ou_model_hooks::js::trim(&text.to_lowercase()).to_string()
}

async fn auto_remediation_try_again(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    // Every Try again a person presses, this one and a round's.
    count_round_request(&state, caller.as_ref(), RoundBucket::TryAgain).await?;
    let project_id = require_authorized_project_id(
        &body,
        caller.as_ref(),
        member_or(&state, caller.as_ref(), PipelineAccess::Write),
    )?;
    state
        .gate_ai_call(&project_id, AI_REMEDIATION_EXECUTION_FEATURE, None, None)
        .await?;
    let inc = opt_str(&body, "incidentId");
    let al = opt_str(&body, "alertId");
    if inc.is_some() && al.is_some() {
        return Err(AiError::BadData(
            "Send only one of incidentId or alertId.".to_string(),
        ));
    }
    if inc.is_none() && al.is_none() {
        return Err(AiError::BadData(
            "incidentId or alertId is required.".to_string(),
        ));
    }
    // The record read and changeable with the person's own permissions (`findTryAgainSubject`).
    if let Some(viewer) = Viewer::of(&state, caller.as_ref(), &project_id) {
        let signal = if let Some(id) = inc {
            Uuid::parse_str(id.trim())
                .map(Signal::Incident)
                .map_err(|_| AiError::BadData("incidentId must be a valid ID.".to_string()))?
        } else {
            Uuid::parse_str(al.unwrap_or_default().trim())
                .map(Signal::Alert)
                .map_err(|_| AiError::BadData("alertId must be a valid ID.".to_string()))?
        };
        viewer.assert_reads(signal).await?;
        if !viewer.may_change(signal).await? {
            return Err(AiError::Forbidden(format!(
                "You do not have permission to change this {}, so you cannot ask OneUptime AI to try fixing it again.",
                signal.word()
            )));
        }
    }

    if let (Some(pool), Ok(pid)) = (state.pipeline_store.pg_pool(), Uuid::parse_str(&project_id)) {
        let outcome = if let Some(inc_str) = inc {
            let inc_uuid = Uuid::parse_str(inc_str)
                .map_err(|_| AiError::BadData("Invalid incidentId.".to_string()))?;
            evaluate_rules_for_incident(pool, pid, inc_uuid)
                .await
                .map_err(AiError::BadData)?
        } else {
            let al_str = al.unwrap_or_default();
            let al_uuid = Uuid::parse_str(al_str)
                .map_err(|_| AiError::BadData("Invalid alertId.".to_string()))?;
            evaluate_rules_for_alert(pool, pid, al_uuid)
                .await
                .map_err(AiError::BadData)?
        };
        return Ok(Json(json!({
            "result": "Evaluated",
            "decisionId": outcome.decision_id.to_string(),
            "suggestionIds": outcome.suggestion_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "startedRunbookExecutionIds": outcome.started_runbook_execution_ids.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "ok": true
        })));
    }

    Ok(Json(json!({ "result": "Evaluated", "ok": true })))
}

async fn auto_remediation_round(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    count_round_request(&state, caller.as_ref(), RoundBucket::Read).await?;
    let access = member_or(&state, caller.as_ref(), PipelineAccess::Read);
    let project_id = require_authorized_project_id(&body, caller.as_ref(), access)?;
    let suggestion_id = require_suggestion_id(&body)?;
    // The fix read with the person's own permissions (`findRoundForViewer`).
    let viewer = Viewer::of(&state, caller.as_ref(), &project_id);
    if let Some(viewer) = &viewer {
        let id = Uuid::parse_str(suggestion_id.trim())
            .map_err(|_| AiError::BadData("suggestionId must be a fix's ID.".to_string()))?;
        viewer.assert_reads_fix(id).await?;
    }
    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id}' not found."
            ))
        })?;
    authorize_resource_project(Some(&body), caller.as_ref(), &existing.project_id, access)?;

    let run = match existing.ai_run_id.as_deref() {
        Some(rid) => state.pipeline_store.get_run(rid).await?,
        None => None,
    };
    let events = match existing.ai_run_id.as_deref() {
        Some(rid) => state.pipeline_store.list_run_events(rid).await?,
        None => Vec::new(),
    };
    let command_count = existing
        .command_plan
        .as_ref()
        .and_then(|p| p.get("commands"))
        .and_then(Value::as_array)
        .map(|cmds| {
            cmds.iter()
                .filter(|c| c.get("runnerJobId").and_then(Value::as_str).is_some())
                .count()
        })
        .unwrap_or(0);
    let mut may_try_again = run
        .as_ref()
        .is_some_and(|r| matches!(r.status.as_str(), "Error" | "Stale" | "Cancelled"))
        && command_count == 0;
    // Try again is offered only to someone who may change the fix's incident or alert
    // (`canViewerChangeSubject`).
    if let (true, Some(viewer), Some(signal)) = (may_try_again, &viewer, fix_signal(&existing)) {
        may_try_again = viewer.may_change(signal).await?;
    }

    Ok(Json(json!({
        "run": run,
        "events": events,
        "checks": [],
        "otherCheckCount": 0,
        "explanation": existing.rationale_markdown,
        "appliedSteps": {
            "commandCount": command_count,
            "changeCount": command_count,
            "isRunbookStarted": false
        },
        "mayTryAgain": may_try_again
    })))
}

async fn auto_remediation_round_try_again(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    count_round_request(&state, caller.as_ref(), RoundBucket::TryAgain).await?;
    let access = member_or(&state, caller.as_ref(), PipelineAccess::Write);
    let project_id = require_authorized_project_id(&body, caller.as_ref(), access)?;
    let suggestion_id = require_suggestion_id(&body)?;
    // The fix read with the person's own permissions (`findRoundForViewer`).
    let viewer = Viewer::of(&state, caller.as_ref(), &project_id);
    if let Some(viewer) = &viewer {
        let id = Uuid::parse_str(suggestion_id.trim())
            .map_err(|_| AiError::BadData("suggestionId must be a fix's ID.".to_string()))?;
        viewer.assert_reads_fix(id).await?;
    }
    let existing = state
        .pipeline_store
        .get_remediation_suggestion(suggestion_id)
        .await?
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Auto-remediation suggestion '{suggestion_id}' not found."
            ))
        })?;
    authorize_resource_project(Some(&body), caller.as_ref(), &existing.project_id, access)?;
    // Only someone who may change the fix's incident or alert asks AI to try it again.
    if let (Some(viewer), Some(signal)) = (&viewer, fix_signal(&existing)) {
        if !viewer.may_change(signal).await? {
            return Err(AiError::Forbidden(format!(
                "You do not have permission to change this {}, so you cannot ask OneUptime AI to try this fix again.",
                signal.word()
            )));
        }
    }

    let already_applied = existing
        .command_plan
        .as_ref()
        .and_then(|p| p.get("commands"))
        .and_then(Value::as_array)
        .is_some_and(|cmds| {
            cmds.iter()
                .any(|c| c.get("runnerJobId").and_then(Value::as_str).is_some())
        });
    if already_applied {
        return Err(AiError::BadData(
            "Cannot retry a remediation round that has already applied changes.".to_string(),
        ));
    }

    let new_run_id = Uuid::new_v4();
    if let (Some(pool), Ok(pid), Ok(sid)) = (
        state.pipeline_store.pg_pool(),
        Uuid::parse_str(&project_id),
        Uuid::parse_str(suggestion_id),
    ) {
        let now = Utc::now();
        let inc_uuid = existing
            .incident_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        let al_uuid = existing
            .alert_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        // The run of the same kind as the last one (`tryAgain`): a round that picks a runbook
        // picks again, one that composes commands or changes composes again. The new run names
        // the fix, so it works that fix, with the provider the last one used.
        let last_run: Option<(Option<String>, Option<Uuid>)> = match existing
            .ai_run_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok())
        {
            Some(last) => sqlx::query_as(
                r#"SELECT "runType", "llmProviderId" FROM "AIRun" WHERE "_id" = $1 AND "projectId" = $2"#,
            )
            .bind(last)
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(|e| AiError::Internal(format!("failed to read the fix's last run: {e}")))?,
            None => None,
        };
        let run_type = match &last_run {
            Some((run_type, _)) if run_type.as_deref() == Some("RemediationPlan") => {
                "RemediationPlan"
            }
            None if !matches!(
                existing.suggestion_type.as_str(),
                "CommandPlan" | "McpToolCalls"
            ) =>
            {
                "RemediationPlan"
            }
            _ => "RemediationExecution",
        };
        // The fix names its new run before the run exists, as it was read - one conditional
        // write, so of two presses at once one starts it, and a fix that moved on meanwhile is
        // left alone. What the last run left on it goes: nothing it recorded ran.
        let last_run_id = existing
            .ai_run_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id).ok());
        let admitted = sqlx::query(
            r#"UPDATE "AutoRemediationSuggestion"
               SET "status" = 'Planning', "aiRunId" = $1, "commandPlan" = NULL,
                   "mcpToolCallPlan" = NULL, "rationaleMarkdown" = NULL,
                   "updatedAt" = $2, "version" = "version" + 1
               WHERE "_id" = $3 AND "deletedAt" IS NULL AND "status" = $4
                 AND "aiRunId" IS NOT DISTINCT FROM $5"#,
        )
        .bind(new_run_id)
        .bind(now)
        .bind(sid)
        .bind(&existing.status)
        .bind(last_run_id)
        .execute(pool)
        .await
        .map_err(|e| AiError::Internal(format!("failed to start the fix again: {e}")))?;
        if admitted.rows_affected() == 0 {
            return Err(AiError::BadData(
                "This fix was already tried again, or it moved on.".to_string(),
            ));
        }
        let created = sqlx::query(
            r#"INSERT INTO "AIRun" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "runType", "status", "attemptCount", "handedBackCount",
                   "codeFixRecommendation", "triggeredByIncidentId", "triggeredByAlertId",
                   "triggeredByAutoRemediationSuggestionId", "llmProviderId"
               )
               VALUES ($1, $2, $2, 1, $3, $6, 'Queued', 0, 0, 'NotRecommended', $4, $5, $7, $8)"#,
        )
        .bind(new_run_id)
        .bind(now)
        .bind(pid)
        .bind(inc_uuid)
        .bind(al_uuid)
        .bind(run_type)
        .bind(sid)
        .bind(last_run.and_then(|(_, provider)| provider))
        .execute(pool)
        .await;
        if let Err(e) = created {
            // Named but never created: the fix is put back as it was.
            let _ = sqlx::query(
                r#"UPDATE "AutoRemediationSuggestion"
                   SET "status" = $2, "aiRunId" = $3, "commandPlan" = $4, "mcpToolCallPlan" = $5,
                       "rationaleMarkdown" = $6, "updatedAt" = now(), "version" = "version" + 1
                   WHERE "_id" = $1 AND "status" = 'Planning' AND "aiRunId" = $7"#,
            )
            .bind(sid)
            .bind(&existing.status)
            .bind(last_run_id)
            .bind(existing.command_plan.as_ref())
            .bind(existing.mcp_tool_call_plan.as_ref())
            .bind(existing.rationale_markdown.as_deref())
            .bind(new_run_id)
            .execute(pool)
            .await;
            return Err(AiError::Internal(format!(
                "failed to create retry AIRun: {e}"
            )));
        }

        let _ = crate::remediation::enqueue_ou_job(
            pool,
            "AIInvestigation",
            &format!("ai-investigation:{new_run_id}"),
            json!({
                "jobName": "RunAIInvestigation",
                "runId": new_run_id.to_string(),
                "aiRunId": new_run_id.to_string(),
                "projectId": pid.to_string(),
                "runType": run_type,
            }),
        )
        .await;
    }

    Ok(Json(json!({ "runId": new_run_id.to_string() })))
}

// --- Security AI handlers ---

async fn security_case_triage(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    if let Some(existing) = state.pipeline_store.get_security_case_ai(&case_id).await? {
        authorize_resource_project(
            Some(&body),
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Write,
        )?;
        if !existing.project_id.eq_ignore_ascii_case(&project_id) {
            return Err(AiError::Forbidden(
                NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
            ));
        }
    }
    // Enforce strict security-case privacy boundary (`postsOnlyWhereTheSubjectIsRead = true`)
    let subject_aud =
        ReadAudience::restricted(vec![format!("case:{case_id}")], Vec::new(), Vec::new());
    // The triage posts only to the case itself, which may always be posted
    // to: there is nothing for `may_post_to` to refuse here.
    let privacy = AIRunPrivacyFilter::for_security_case(subject_aud);
    let summary = state
        .generate_text(
            &project_id,
            AI_SECURITY_CASE_TRIAGE_FEATURE,
            &format!("Triage security case {case_id}"),
            None,
            None,
        )
        .await?;
    state
        .pipeline_store
        .record_security_case_triage(&case_id, &project_id, &summary, opt_str(&body, "aiVerdict"))
        .await?;
    Ok(Json(json!({
        "caseId": case_id,
        "postsOnlyWhereTheSubjectIsRead": privacy.posts_only_where_the_subject_is_read,
        "summary": summary
    })))
}

async fn security_case_evidence(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, None).await?;
    let rec = state.pipeline_store.get_security_case_ai(&case_id).await?;
    if let Some(ref existing) = rec {
        authorize_resource_project(
            None,
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Read,
        )?;
    } else {
        authorize_optional_project(None, caller.as_ref(), PipelineAccess::Read)?;
    }
    let has_triage = rec.is_some_and(|r| !r.triage_summary.is_empty());
    let evidence = state
        .pipeline_store
        .list_security_case_evidence(&case_id)
        .await?;
    Ok(Json(
        json!({ "caseId": case_id, "hasTriage": has_triage, "evidence": evidence }),
    ))
}

async fn security_case_response(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    if let Some(existing) = state.pipeline_store.get_security_case_ai(&case_id).await? {
        authorize_resource_project(
            Some(&body),
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Write,
        )?;
        if !existing.project_id.eq_ignore_ascii_case(&project_id) {
            return Err(AiError::Forbidden(
                NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string(),
            ));
        }
    }
    let plan = state
        .generate_text(
            &project_id,
            AI_SECURITY_CASE_TRIAGE_FEATURE,
            &format!("Plan response for security case {case_id}"),
            None,
            None,
        )
        .await?;
    Ok(Json(json!({ "caseId": case_id, "responsePlan": plan })))
}

async fn security_case_take_over(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, None).await?;
    if let Some(existing) = state.pipeline_store.get_security_case_ai(&case_id).await? {
        authorize_resource_project(
            None,
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Write,
        )?;
    } else if let Some(props) = caller.as_ref() {
        let project_id = props
            .normalized_tenant_id()
            .ok_or_else(|| AiError::BadData("projectId is required".to_string()))?;
        authorize_project(props, &project_id, PipelineAccess::Write)?;
        return Err(AiError::NotFound(format!(
            "security case '{case_id}' not found"
        )));
    }
    let acting_user = caller.as_ref().and_then(|c| c.user_id.as_deref());
    state
        .pipeline_store
        .take_over_security_case(&case_id, acting_user)
        .await?;
    Ok(Json(json!({ "caseId": case_id, "takenOver": true })))
}

async fn security_case_page_now(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path(case_id): Path<String>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, None).await?;
    if let Some(existing) = state.pipeline_store.get_security_case_ai(&case_id).await? {
        authorize_resource_project(
            None,
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Write,
        )?;
    } else if let Some(props) = caller.as_ref() {
        let project_id = props
            .normalized_tenant_id()
            .ok_or_else(|| AiError::BadData("projectId is required".to_string()))?;
        authorize_project(props, &project_id, PipelineAccess::Write)?;
        return Err(AiError::NotFound(format!(
            "security case '{case_id}' not found"
        )));
    }
    let acting_user = caller.as_ref().and_then(|c| c.user_id.as_deref());
    state
        .pipeline_store
        .page_now_security_case(&case_id, acting_user)
        .await?;
    Ok(Json(json!({ "caseId": case_id, "paged": true })))
}

async fn security_case_action_decision(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Path((case_id, action_id, decision)): Path<(String, String, String)>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, None).await?;
    if let Some(existing) = state.pipeline_store.get_security_case_ai(&case_id).await? {
        authorize_resource_project(
            None,
            caller.as_ref(),
            &existing.project_id,
            PipelineAccess::Write,
        )?;
    } else if let Some(props) = caller.as_ref() {
        let project_id = props
            .normalized_tenant_id()
            .ok_or_else(|| AiError::BadData("projectId is required".to_string()))?;
        authorize_project(props, &project_id, PipelineAccess::Write)?;
        return Err(AiError::NotFound(format!(
            "security case '{case_id}' not found"
        )));
    }
    if !matches!(decision.as_str(), "approve" | "reject") {
        return Err(AiError::BadData(
            "decision must be 'approve' or 'reject'".to_string(),
        ));
    }
    let acting_user = caller.as_ref().and_then(|c| c.user_id.as_deref());
    state
        .pipeline_store
        .decide_security_case_ai_action(&case_id, &action_id, &decision, acting_user)
        .await?;
    Ok(Json(json!({
        "caseId": case_id,
        "actionId": action_id,
        "decision": decision
    })))
}

async fn detection_rule_draft(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Write)?;
    let desc = opt_str(&body, "description")
        .ok_or_else(|| AiError::BadData("description is required".to_string()))?;
    let draft = state
        .generate_text(
            &project_id,
            AI_DETECTION_RULE_DRAFT_FEATURE,
            desc,
            None,
            None,
        )
        .await?;
    Ok(Json(json!({ "draft": draft })))
}

// --- Code-Fix Server APIs (constant-time AIAgent + Runner auth & run-ownership) ---

const CODE_AGENT_COMMAND_TOOL_NAME: &str = "run_command";

fn sanitize_untrusted_code_fix_text(raw: &str) -> String {
    ToolResultSerializer::redact_and_omit_embedded_data(raw, RedactionOptions::default()).text
}

fn serialize_repository_for_agent(
    repo: &CodeFixRepositoryRecord,
    agent: Option<&AiAgentRecord>,
) -> Value {
    let hide_commands = agent.is_some_and(AiAgentRecord::is_global_runner);
    json!({
        "id": repo.id,
        "_id": repo.id,
        "name": repo.name,
        "repositoryHostedAt": repo.repository_hosted_at,
        "organizationName": repo.organization_name,
        "repositoryName": repo.repository_name,
        "repositoryUrl": repo.repository_url,
        "mainBranchName": repo.main_branch_name,
        "setupCommand": if hide_commands { None } else { repo.setup_command.as_deref() },
        "buildCommand": if hide_commands { None } else { repo.build_command.as_deref() },
        "testCommand": if hide_commands { None } else { repo.test_command.as_deref() },
    })
}

async fn load_authorized_run(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    task_id: &str,
    access: CodeFixRunAccess,
) -> Result<AiRunRecord, AiError> {
    let run = state
        .pipeline_store
        .get_run(task_id)
        .await?
        .ok_or_else(|| AiError::NotFound(format!("task '{task_id}' not found")))?;
    authorize_agent_run(agent, &run, access)?;
    Ok(run)
}

async fn code_fix_alive(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let now = Utc::now();
    let agent_id = match agent.as_ref() {
        Some(identity) => {
            if identity.source == CodeFixAgentSource::Runner {
                let _ = state
                    .pipeline_store
                    .heartbeat_runner(&identity.id, now)
                    .await?;
            } else {
                let _ = state
                    .pipeline_store
                    .heartbeat_ai_agent(&identity.id, now)
                    .await?;
            }
            identity.id.as_str()
        }
        None => {
            let id = opt_str(&body, "aiAgentId").unwrap_or("unknown");
            if id != "unknown" {
                let _ = state.pipeline_store.heartbeat_ai_agent(id, now).await?;
            }
            id
        }
    };
    Ok(Json(json!({
        "status": "ok",
        "aiAgentId": agent_id
    })))
}

/// Which kind of worker `agent` is (`CodeFixAgentAuth.getCodeWorker`).
fn code_worker_kind(agent: Option<&AiAgentRecord>) -> CodeWorkerKind {
    match agent {
        None => CodeWorkerKind::Unauthenticated,
        Some(identity) if identity.project_id.is_none() => CodeWorkerKind::GlobalRunner,
        Some(identity) if identity.source == CodeFixAgentSource::Runner => {
            CodeWorkerKind::ProjectRunner
        }
        Some(_) => CodeWorkerKind::ProjectAgent,
    }
}

/// Refuses a worker the repository's Runner setting in Code does not pick
/// (`CodeRepositoryRunnerChoice.mayWorkInRepository`): the Runner it picks, or - for one
/// that picks none - the project's default Runner, else a global Runner while the project
/// uses them; a project's own AI agent wherever no Runner is picked.
async fn ensure_worker_works_in_repository(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    repository_id: &str,
) -> Result<(), AiError> {
    let Some(decision) = state
        .pipeline_store
        .repository_runner_decision(repository_id)
        .await?
    else {
        return Ok(());
    };
    if decision.lets_work(
        code_worker_kind(agent),
        agent.map(|identity| identity.id.as_str()),
    ) {
        return Ok(());
    }
    Err(AiError::BadData(
        CODE_REPOSITORY_RUNNER_TOKEN_REFUSAL.to_string(),
    ))
}

/// Who asks for queued code fixes, as the claim reads it (`CodeFixAgentAuth.getCodeWorker`
/// and the request's `supportedTaskTypes` and `codeFixCapabilities`). A Runner that names
/// no recipes is handed `unnamed_task_types`.
fn code_fix_claimer(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    scoped_project: Option<String>,
    body: &Map<String, Value>,
    unnamed_task_types: Vec<CodeFixTaskType>,
) -> CodeFixClaimer {
    let kind = code_worker_kind(agent);
    let claimable_task_types =
        CodeFixTaskType::read_supported_task_types(body.get("supportedTaskTypes"))
            .unwrap_or(unnamed_task_types)
            .into_iter()
            .map(|task_type| task_type.as_str().to_string())
            .collect();
    let pushes_with_run_tokens = body
        .get("codeFixCapabilities")
        .and_then(Value::as_array)
        .is_some_and(|capabilities| {
            capabilities
                .iter()
                .take(16)
                .any(|capability| capability.as_str() == Some("serverOpensPullRequests"))
        });
    CodeFixClaimer {
        kind,
        worker_id: agent
            .map(|identity| identity.id.clone())
            .or_else(|| opt_str(body, "aiAgentId").map(ToString::to_string)),
        project_id: scoped_project,
        claimable_task_types,
        keeps_connection_repositories_off: state.keeps_connection_tokens_off_global_runners,
        pushes_with_run_tokens,
    }
}

async fn code_fix_get_pending_count(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let scoped_project = authorize_agent_project(agent.as_ref(), opt_str(&body, "projectId"))?;
    // The runs this worker may take, by the same rule as the claim: a project's Runner
    // autoscales on its own queue, never on another tenant's or another Runner's.
    let claimer = code_fix_claimer(
        &state,
        agent.as_ref(),
        scoped_project,
        &body,
        CodeFixTaskType::runner_task_types(),
    );
    let count = state
        .pipeline_store
        .count_claimable_code_fix_runs(&claimer)
        .await?;
    Ok(Json(json!({
        "count": {
            "_type": "PositiveNumber",
            "value": count,
        },
        "message": format!("{count} pending code-fix task(s)"),
    })))
}

async fn code_fix_get_pending(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let scoped_project = authorize_agent_project(agent.as_ref(), opt_str(&body, "projectId"))?;
    // Within the worker's project, each repository's Runner setting decides who takes its
    // runs; a Runner that names no recipes is handed only those every Runner has.
    let claimer = code_fix_claimer(
        &state,
        agent.as_ref(),
        scoped_project,
        &body,
        CodeFixTaskType::task_types_for_runners_that_do_not_say(),
    );
    let pending = state
        .pipeline_store
        .claim_next_code_fix_run(&claimer)
        .await?;
    let Some(task) = pending else {
        return Ok(Json(json!({
            "task": Value::Null,
            "message": "No pending tasks found"
        })));
    };
    let run = state.pipeline_store.get_run(&task.id).await?;
    let mut task_json = serde_json::to_value(&task).unwrap_or_else(|_| json!({}));
    if let Value::Object(ref mut map) = task_json {
        map.insert("_id".to_string(), json!(task.id));
        if let Some(ref run) = run {
            if let Some(ref exc_id) = run.triggered_by_telemetry_exception_id {
                map.insert("exceptionId".to_string(), json!(exc_id));
            }
            if let Some(ref repo_id) = run.code_repository_id {
                map.insert("codeRepositoryId".to_string(), json!(repo_id));
            }
            if let Some(ref ctx) = run.task_context {
                map.insert("taskContext".to_string(), ctx.clone());
            }
        }
    }
    Ok(Json(json!({
        "task": task_json,
        "message": "Pending task claimed"
    })))
}

/// A worker says how the code fix it claimed is going (`AIAgentTaskAPI`'s
/// `update-task-status`): still working, or how it ended. A run ends once, whoever else ends
/// it: a report that comes after it was cancelled, or swept as stale, changes nothing.
async fn code_fix_update_status(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    const VALID_STATUSES: [&str; 4] = ["InProgress", "Completed", "NoFixFound", "Error"];
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let status = opt_str(&body, "status")
        .ok_or_else(|| AiError::BadData("status is required".to_string()))?;
    if !VALID_STATUSES.contains(&status) {
        return Err(AiError::BadData(format!(
            "Invalid status. Must be one of: {}",
            VALID_STATUSES.join(", ")
        )));
    }
    // Said the same for another project's run as for none, so a key that probes cannot tell
    // them apart.
    let not_found = || AiError::BadData("Task not found".to_string());
    let run = state
        .pipeline_store
        .get_run(task_id)
        .await?
        .ok_or_else(not_found)?;
    authorize_agent_run(agent.as_ref(), &run, CodeFixRunAccess::Report).map_err(|_| not_found())?;

    let answer = |message: &str| {
        json!({
            "taskId": run.id,
            "status": status,
            "message": message,
        })
    };
    if status == "InProgress" {
        // The run went Running when it was claimed: this only keeps it visibly alive.
        state
            .pipeline_store
            .touch_run_heartbeat(&run.id, Utc::now())
            .await?;
        return Ok(Json(answer("Task status updated successfully")));
    }

    let status_message = opt_str(&body, "statusMessage");
    let is_completed = status == "Completed";
    // The pull requests a Completed run opened itself but could not record on
    // `record-pull-request`: recorded before the run is terminal, so whatever reads its pull
    // requests the moment it is (the GitHub reply) finds them - and whoever else ends the
    // run, as they are open on the host however it ends (`unrecordedPullRequests`).
    if let Some(reported) = body.get("unrecordedPullRequests").filter(|_| is_completed) {
        let ai_agent_id = match agent.as_ref() {
            Some(identity) => identity.ai_agent_table_id().map(ToString::to_string),
            None => opt_str(&body, "aiAgentId").map(ToString::to_string),
        };
        pull_request_record::record_reported(
            state.pipeline_store.as_ref(),
            &run,
            ai_agent_id.as_deref(),
            reported,
            state.pull_request_opened(),
        )
        .await;
    }
    // The worker is done with the run, however it ended, and whether or not it goes back to
    // the queue: every token OneUptime made for it is revoked now
    // (`CodeRepositoryMintedTokens.revokeForRun`), rather than left good until it ends on its
    // own. Never fails; one not revoked now is the sweep's.
    if let (Some(code_hosts), Ok(run_id)) = (state.code_hosts.as_ref(), Uuid::parse_str(&run.id)) {
        code_hosts
            .minted_tokens()
            .revoke_for_run(run_id, None, Utc::now())
            .await;
    }

    let event = |event_type: &str, result_summary: Value| AppendRunEventInput {
        id: None,
        project_id: run.project_id.clone(),
        ai_run_id: run.id.clone(),
        event_type: event_type.to_string(),
        sequence: None,
        tool_name: None,
        tool_arguments: None,
        result_summary: Some(result_summary),
        content_payload: None,
        citation_id: None,
        user_id: None,
    };
    // An attempt that failed for a reason trying again can fix goes back to the queue, when
    // nothing says it may already have pushed or opened anything. It is not terminal, so
    // nothing that waits for the run's end hears of it. A check that fails lets it fail.
    if status == "Error" {
        let retried = state
            .pipeline_store
            .retry_code_fix_run(&run.id, status_message.unwrap_or_default())
            .await
            .unwrap_or_else(|error| {
                tracing::error!(
                    "Could not queue code-fix run {} again; it fails instead: {error}",
                    run.id
                );
                None
            });
        if let Some(note) = retried {
            let noted = event(
                "ProgressLog",
                json!({ "message": note, "severity": "warning" }),
            );
            if let Err(error) = state.pipeline_store.append_run_event(noted).await {
                tracing::error!(
                    "Could not note the retry of code-fix run {}: {error}",
                    run.id
                );
            }
            let mut answer = answer("The task will be tried again");
            answer["willRetry"] = json!(true);
            return Ok(Json(answer));
        }
    }

    let end = CodeFixRunEnd {
        status: status.to_string(),
        // Both endings that carry a reason keep it where every reader shows it.
        error_message: status_message
            .filter(|_| !is_completed)
            .map(ToString::to_string),
        // The pull requests a run from GitHub opened, for the answer in its thread.
        task_context: body
            .get("pullRequestUrls")
            .filter(|_| is_completed)
            .and_then(|urls| with_opened_pull_request_urls(run.task_context.as_ref(), urls)),
        outcome: read_code_task_outcome(body.get("outcome").filter(|_| status != "Error")),
    };
    if state
        .pipeline_store
        .finish_code_fix_run(&run.id, &end)
        .await?
    {
        // Only a genuine failure closes the trail as one: a run with no fix to propose ran to
        // its end, and says so.
        let event_type = if status == "Error" {
            "RunFailed"
        } else {
            "RunCompleted"
        };
        let summary =
            status_message.map_or_else(|| json!({}), |message| json!({ "message": message }));
        if let Err(error) = state
            .pipeline_store
            .append_run_event(event(event_type, summary))
            .await
        {
            tracing::error!(
                "Could not close the trail of code-fix run {}: {error}",
                run.id
            );
        }
    }
    Ok(Json(answer("Task status updated successfully")))
}

async fn code_fix_create_log(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let severity = opt_str(&body, "severity")
        .ok_or_else(|| AiError::BadData("severity is required".to_string()))?;
    let message = opt_str(&body, "message")
        .ok_or_else(|| AiError::BadData("message is required".to_string()))?;
    let valid_severity = matches!(
        severity,
        "Information" | "Warning" | "Error" | "Debug" | "Fatal" | "Trace" | "Unspecified"
    );
    if !valid_severity {
        return Err(AiError::BadData(format!(
            "Invalid severity '{severity}'. Must be one of: Information, Warning, Error, Debug, Fatal, Trace."
        )));
    }
    let run =
        load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Report).await?;
    let safe_message = sanitize_untrusted_code_fix_text(message);
    // The tool a step ran, when the worker says (`TaskLogger.toolCall`): the arguments as
    // executed and the whole output the model saw, kept on the run's transcript for its Logs
    // page. The event stays a ProgressLog, which the run's feed prints. The arguments are kept
    // off `toolArguments`, which every member of the project reads - a write_file call's
    // arguments are the file's new content - and go with the output, which only the run's
    // logs show.
    let tool_name = body
        .get("toolName")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty());
    let content_payload = tool_name.map(|name| {
        let mut payload = Map::new();
        if let Some(result) = body.get("toolResult").filter(|result| !result.is_null()) {
            payload.insert("toolResult".to_string(), result.clone());
        }
        if let Some(arguments) = body.get("toolArguments").filter(|a| is_truthy(a)) {
            payload.insert(
                "responseToolCalls".to_string(),
                json!([{ "name": name, "arguments": arguments }]),
            );
        }
        Value::Object(clamp_payload(payload))
    });
    let event = state
        .pipeline_store
        .append_run_event(AppendRunEventInput {
            id: None,
            project_id: run.project_id.clone(),
            ai_run_id: run.id.clone(),
            event_type: "ProgressLog".to_string(),
            sequence: None,
            tool_name: tool_name.map(ToString::to_string),
            tool_arguments: None,
            result_summary: Some(json!({
                "severity": severity,
                "message": safe_message,
            })),
            content_payload,
            citation_id: None,
            user_id: None,
        })
        .await?;
    let _ = state
        .pipeline_store
        .touch_run_heartbeat(&run.id, Utc::now())
        .await?;
    Ok(Json(json!({
        "id": event.id,
        "taskId": run.id,
        "severity": severity,
        "message": safe_message,
    })))
}

async fn code_fix_get_exception_details(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let run = if let Some(tid) = opt_str(&body, "taskId") {
        Some(load_authorized_run(&state, agent.as_ref(), tid, CodeFixRunAccess::Work).await?)
    } else {
        None
    };
    let exception_id = opt_str(&body, "exceptionId")
        .or_else(|| opt_str(&body, "id"))
        .map(ToString::to_string)
        .or_else(|| {
            run.as_ref().and_then(|r| {
                r.triggered_by_telemetry_exception_id.clone().or_else(|| {
                    r.task_context
                        .as_ref()
                        .and_then(|ctx| {
                            ctx.get("exceptionId")
                                .or_else(|| ctx.get("sourceId"))
                                .and_then(Value::as_str)
                        })
                        .map(ToString::to_string)
                })
            })
        })
        .ok_or_else(|| AiError::BadData("taskId or exceptionId is required".to_string()))?;

    let details = state
        .pipeline_store
        .get_telemetry_exception_details(&exception_id)
        .await?;
    let Some(exc) = details else {
        if agent.is_some() {
            return Err(AiError::NotFound(format!(
                "Exception '{exception_id}' not found"
            )));
        }
        return Ok(Json(json!({ "exception": Value::Null })));
    };
    authorize_agent_project(agent.as_ref(), Some(&exc.project_id))?;
    if let Some(ref run) = run {
        if !run.project_id.eq_ignore_ascii_case(&exc.project_id) {
            return Err(AiError::Forbidden(
                "Exception does not belong to this run's project.".to_string(),
            ));
        }
    }
    let service = exc.service_id.as_ref().map(|sid| {
        json!({
            "id": sid,
            "name": exc.service_name,
            "serviceLanguage": exc.service_language,
            "repositoryUrl": exc.service_repository_url,
        })
    });
    // A minified trace, as the source maps uploaded for its release name its lines.
    let enriched = match (Uuid::parse_str(&exc.project_id), exc.stack_trace.is_empty()) {
        (Ok(project_id), false) => Some(
            stack_frame_enricher::enrich(
                state.pipeline_store.pg_pool(),
                stack_frame_enricher::EnrichInput {
                    project_id,
                    service_id: exc.primary_entity_id.as_deref(),
                    service_version: exc.last_seen_in_release.as_deref(),
                    fallback_service_version: exc.first_seen_in_release.as_deref(),
                    stack_trace: &exc.stack_trace,
                    include_snippets: true,
                },
                ou_telemetry::source_maps::max_bytes_per_resolve(),
            )
            .await,
        ),
        _ => None,
    }
    .filter(stack_frame_enricher::EnrichedStackTrace::is_resolved);
    let stack_trace = enriched.as_ref().map_or(exc.stack_trace.as_str(), |told| {
        told.enriched_stack_trace.as_str()
    });
    let mut exception = json!({
        "id": exc.id,
        "message": sanitize_untrusted_code_fix_text(&exc.message),
        "stackTrace": sanitize_untrusted_code_fix_text(stack_trace),
        "exceptionType": exc.exception_type,
        "fingerprint": exc.fingerprint,
        "aiClassification": exc.ai_classification,
        "service": service,
    });
    if let (Some(told), Some(fields)) = (&enriched, exception.as_object_mut()) {
        fields.insert(
            "resolvedFrames".to_string(),
            json!(stack_frame_enricher::resolved_frames_json(&told.frames, 30)),
        );
        let source = stack_frame_enricher::format_source_snippets(&told.frames, 3);
        if !source.is_empty() {
            fields.insert("sourceCodeContext".to_string(), json!(source));
        }
    }
    Ok(Json(json!({ "exception": exception })))
}

async fn code_fix_get_code_repositories(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let run = if let Some(tid) = opt_str(&body, "taskId") {
        Some(load_authorized_run(&state, agent.as_ref(), tid, CodeFixRunAccess::Work).await?)
    } else {
        None
    };
    let requested_project = run
        .as_ref()
        .map(|r| r.project_id.as_str())
        .or_else(|| opt_str(&body, "projectId"));
    let project_id = authorize_agent_project(agent.as_ref(), requested_project)?
        .ok_or_else(|| AiError::BadData("taskId or projectId is required".to_string()))?;

    let repos = if let Some(repo_id) = run.as_ref().and_then(|r| r.code_repository_id.as_deref()) {
        match state.pipeline_store.get_code_repository(repo_id).await? {
            Some(repo) if repo.project_id.eq_ignore_ascii_case(&project_id) => vec![repo],
            _ => Vec::new(),
        }
    } else {
        state
            .pipeline_store
            .list_project_code_repositories(&project_id)
            .await?
    };
    let mut serialized: Vec<Value> = repos
        .iter()
        .map(|r| serialize_repository_for_agent(r, agent.as_ref()))
        .collect();
    // The fix of an exception is told what OneUptime remembers of its repository, for the files
    // its stack trace names and its service (Node's `exceptionMemoryBrief`).
    if let (Some(run), [repository], Some(Value::Object(fields))) =
        (run.as_ref(), repos.as_slice(), serialized.first_mut())
    {
        let memory = exception_memory_brief(&state, run, repository).await;
        if !memory.is_empty() {
            fields.insert("memoryBrief".to_string(), json!(memory));
        }
    }
    Ok(Json(json!({ "repositories": serialized })))
}

/// What OneUptime remembers of `repository`, as the fix of run `run`'s exception is told it
/// (Node's `exceptionMemoryBrief`): for the files the exception's stack trace names, and its
/// service. Empty for a run of no exception, or one of another project.
async fn exception_memory_brief(
    state: &AiState,
    run: &AiRunRecord,
    repository: &CodeFixRepositoryRecord,
) -> String {
    let exception_id = run.triggered_by_telemetry_exception_id.clone().or_else(|| {
        run.task_context
            .as_ref()
            .and_then(|context| {
                context
                    .get("exceptionId")
                    .or_else(|| context.get("sourceId"))
            })
            .and_then(Value::as_str)
            .map(ToString::to_string)
    });
    let Some(exception_id) = exception_id else {
        return String::new();
    };
    let exception = match state
        .pipeline_store
        .get_telemetry_exception_details(&exception_id)
        .await
    {
        Ok(Some(exception)) if exception.project_id.eq_ignore_ascii_case(&run.project_id) => {
            exception
        }
        Ok(_) => return String::new(),
        Err(error) => {
            tracing::debug!(run_id = %run.id, "The exception of a fix could not be read for its memory: {error}");
            return String::new();
        }
    };
    let candidates = crate::code_task::stack_repository::candidate_paths(&exception.stack_trace);
    let service_ids: Vec<String> = exception.primary_entity_id.iter().cloned().collect();
    let repository_name = [
        repository.repository_name.as_str(),
        repository.name.as_str(),
    ]
    .into_iter()
    .find(|name| !name.is_empty());
    memory_brief_of(
        state,
        MemoryAsk {
            project_id: &run.project_id,
            run_id: &run.id,
            repository_id: &repository.id,
            repository_name,
            candidates: &candidates,
            service_ids: &service_ids,
            service_name: exception
                .service_name
                .as_deref()
                .filter(|name| !name.is_empty()),
        },
    )
    .await
}

async fn code_fix_get_instrumentation_task_details(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let run = load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Work).await?;
    let recipe = run
        .code_fix_task_type
        .as_deref()
        .filter(|value| CodeFixTaskType::is_valid_task_type(value))
        .map(|value| CodeFixTaskType::from_database_value(Some(value)))
        .filter(|_| run.run_type == "CodeFix");
    match recipe {
        Some(recipe) if subject_task_details::is_incident_or_alert_recipe(recipe) => {
            return incident_or_alert_task_details(&state, agent.as_ref(), &run, recipe, &body)
                .await
                .map(Json);
        }
        Some(CodeFixTaskType::FixPerformance) => {
            return trace_task_details(&state, agent.as_ref(), &run)
                .await
                .map(Json);
        }
        Some(recipe @ (CodeFixTaskType::ImproveLogging | CodeFixTaskType::ImproveTracing)) => {
            return service_task_details(&state, agent.as_ref(), &run, recipe)
                .await
                .map(Json);
        }
        _ => {}
    }
    let repos = if let Some(ref repo_id) = run.code_repository_id {
        match state.pipeline_store.get_code_repository(repo_id).await? {
            Some(repo) if repo.project_id.eq_ignore_ascii_case(&run.project_id) => vec![repo],
            _ => Vec::new(),
        }
    } else {
        state
            .pipeline_store
            .list_project_code_repositories(&run.project_id)
            .await?
    };
    let serialized_repos: Vec<Value> = repos
        .iter()
        .map(|r| serialize_repository_for_agent(r, agent.as_ref()))
        .collect();
    Ok(Json(json!({
        "taskId": run.id,
        "projectId": run.project_id,
        "taskType": run.code_fix_task_type,
        "title": run.title,
        "incidentId": run.triggered_by_incident_id,
        "alertId": run.triggered_by_alert_id,
        "taskContext": run.task_context.unwrap_or_else(|| json!({})),
        "repositories": serialized_repos,
    })))
}

/// What a Runner is told when it starts the fix of an incident or an alert (Node's
/// `get-instrumentation-task-details`, its incident and alert branch,
/// [`subject_task_details`]): the record, the analysis the fix is made from, and the
/// repository it works in, resolved as when it was queued - or why none resolved.
async fn incident_or_alert_task_details(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
    recipe: CodeFixTaskType,
    body: &Map<String, Value>,
) -> Result<Value, AiError> {
    let (Some(pool), Some(db)) = (
        state.pipeline_store.pg_pool(),
        state.pipeline_store.pg_service(),
    ) else {
        return Err(AiError::Internal(
            "A fix's details are read from PostgreSQL, which this server's AI store is not on."
                .to_string(),
        ));
    };
    let id = |value: Option<&String>| value.and_then(|id| Uuid::parse_str(id).ok());
    let project_id = Uuid::parse_str(&run.project_id)
        .map_err(|_| AiError::BadData("Task not found".to_string()))?;
    let brief = subject_task_details::brief(
        &db,
        pool,
        subject_task_details::SubjectTask {
            project_id,
            task_type: recipe,
            incident_id: id(run.triggered_by_incident_id.as_ref()),
            alert_id: id(run.triggered_by_alert_id.as_ref()),
            task_context: run.task_context.as_ref(),
            keeps_private_records_out: subject_task_details::keeps_private_records_out(body),
            server_version: state
                .code_hosts
                .as_ref()
                .and_then(pull_request_opener::CodeHosts::server_version),
        },
    )
    .await?;
    let mut answer = json!({
        "subjectType": brief.subject_type,
        "subjectTitle": brief.subject_title,
        "analysisMarkdown": brief.analysis_markdown,
        "serviceName": brief.service_name,
        // The Runner keeps a private record out of the pull request.
        "subjectIsPrivate": brief.subject_is_private,
        "projectId": run.project_id,
    });
    match resolved_repository_for_agent(state, agent, run, brief.resolution.clone()).await? {
        Some(repository) => answer["repositories"] = json!([repository]),
        None => {
            answer["repositories"] = json!([]);
            answer["resolutionError"] = json!(subject_task_details::NO_REPOSITORY_RESOLVED_MESSAGE);
        }
    }
    Ok(answer)
}

/// The repository a Runner is told a fix works in, with how it resolved; none when it is no
/// longer the run's project's.
async fn resolved_repository_for_agent(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
    resolution: Option<(Uuid, &'static str, String)>,
) -> Result<Option<Value>, AiError> {
    let Some((repository_id, method, evidence)) = resolution else {
        return Ok(None);
    };
    Ok(state
        .pipeline_store
        .get_code_repository(&repository_id.to_string())
        .await?
        .filter(|repository| repository.project_id.eq_ignore_ascii_case(&run.project_id))
        .map(|repository| {
            let mut serialized = serialize_repository_for_agent(&repository, agent);
            if let Value::Object(fields) = &mut serialized {
                fields.insert("servicePathInRepository".to_string(), Value::Null);
                fields.insert(
                    "gitHubAppInstallationId".to_string(),
                    json!(repository.github_app_installation_id),
                );
                fields.insert("resolutionMethod".to_string(), json!(method));
                fields.insert("resolutionEvidence".to_string(), json!(evidence));
            }
            serialized
        }))
}

/// What a Runner is told when it starts a trace's performance fix (the trace branch of Node's
/// `get-instrumentation-task-details`): the evidence kept with the run, and the repository its
/// spans' code locations resolve to - else the one named like the service, else the only one -
/// among those it may be made in.
async fn trace_task_details(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
) -> Result<Value, AiError> {
    let brief = subject_task_details::trace_brief(run.task_context.as_ref())?;
    let project_id = Uuid::parse_str(&run.project_id)
        .map_err(|_| AiError::BadData("Task not found".to_string()))?;
    let allowance =
        crate::code_fix::subject_run::run_repository_allowance(run.task_context.as_ref());
    let resolution = match state.suggested_fixes() {
        Some(fixes) => fixes
            .readiness()
            .resolve_for_run_with_evidence(
                project_id,
                ExceptionTrace::reported(brief.stack_trace.as_deref()),
                brief.service_name.as_deref(),
                &allowance,
            )
            .await?
            .map(|resolved| (resolved.id, resolved.method, resolved.evidence)),
        None => None,
    };
    let mut answer = json!({
        "subjectType": "trace",
        "subjectTitle": brief.subject_title,
        "analysisMarkdown": brief.analysis_markdown,
        "serviceName": brief.service_name,
        "projectId": run.project_id,
        "traceId": brief.trace_id,
        "findings": brief.findings,
        "spanSummaries": brief.span_summaries,
    });
    match resolved_repository_for_agent(state, agent, run, resolution).await? {
        Some(repository) => answer["repositories"] = json!([repository]),
        None => {
            answer["repositories"] = json!([]);
            answer["resolutionError"] =
                json!(subject_task_details::NO_REPOSITORY_RESOLVED_FOR_TRACE_MESSAGE);
        }
    }
    Ok(answer)
}

/// What a Runner is told when it starts a service's logging or tracing improvement (the service
/// branch of Node's `get-instrumentation-task-details`): the service, and the repository named
/// like it - else the only one - among those the run may be made in.
async fn service_task_details(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
    recipe: CodeFixTaskType,
) -> Result<Value, AiError> {
    let brief = subject_task_details::service_brief(recipe, run.task_context.as_ref())?;
    let project_id = Uuid::parse_str(&run.project_id)
        .map_err(|_| AiError::BadData("Task not found".to_string()))?;
    let allowance =
        crate::code_fix::subject_run::run_repository_allowance(run.task_context.as_ref());
    let service_name = Some(brief.service_name.as_str()).filter(|name| !name.is_empty());
    let resolution = match state.suggested_fixes() {
        Some(fixes) => fixes
            .readiness()
            .resolve_for_run_with_evidence(
                project_id,
                ExceptionTrace::default(),
                service_name,
                &allowance,
            )
            .await?
            .map(|resolved| (resolved.id, resolved.method, resolved.evidence)),
        None => None,
    };
    let mut answer = json!({
        "subjectType": "service",
        "subjectTitle": brief.subject_title,
        "analysisMarkdown": brief.analysis_markdown,
        "serviceName": brief.service_name,
        "projectId": run.project_id,
    });
    match resolved_repository_for_agent(state, agent, run, resolution).await? {
        Some(repository) => {
            // What OneUptime remembers of the repository and of the service.
            let text_of = |key: &str| {
                repository
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_string)
            };
            let telemetry_service: Vec<String> = run
                .task_context
                .as_ref()
                .and_then(|context| context.get("telemetryServiceId"))
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .into_iter()
                .collect();
            let (repository_id, repository_name) = (
                text_of("id").unwrap_or_default(),
                text_of("repositoryName").or_else(|| text_of("name")),
            );
            let memory_brief = memory_brief_of(
                state,
                MemoryAsk {
                    project_id: &run.project_id,
                    run_id: &run.id,
                    repository_id: &repository_id,
                    repository_name: repository_name.as_deref(),
                    candidates: &[],
                    service_ids: &telemetry_service,
                    service_name,
                },
            )
            .await;
            if !memory_brief.is_empty() {
                answer["memoryBrief"] = json!(memory_brief);
            }
            answer["repositories"] = json!([repository]);
        }
        None => {
            answer["repositories"] = json!([]);
            answer["resolutionError"] =
                json!(subject_task_details::NO_REPOSITORY_RESOLVED_FOR_SERVICE_MESSAGE);
        }
    }
    Ok(answer)
}

/// What a GitHub run is told of the conversation it was started from (Node's
/// `AIAgentGitHubAPI` `get-github-task-details`): the issue, or the pull request with its
/// changed files, the newest comments of the thread, and the CI repair it is, all read from
/// GitHub now as the OneUptime GitHub App. Everything a GitHub user wrote is redacted before
/// it leaves the server, and the worker embeds it in its prompt as quoted text.
async fn code_fix_get_github_task_details(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let run = load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Work).await?;
    let task_type = run
        .code_fix_task_type
        .as_deref()
        .filter(|value| CodeFixTaskType::is_valid_task_type(value))
        .map(|value| CodeFixTaskType::from_database_value(Some(value)))
        .filter(|task_type| task_type.is_github_task_type());
    let task_context = run.task_context.as_ref();
    let ci_repair = CiRepairTaskContext::read(task_context);
    let Some(github) = GitHubTaskContext::read(task_context).filter(|_| task_type.is_some()) else {
        // A CI repair of a pull request on GitLab, Forgejo or Gitea is read from that host.
        let asked_on = CodeHostPullRequestTaskContext::read(task_context)
            .filter(|_| task_type == Some(CodeFixTaskType::GitHubPullRequestRevision));
        return match (asked_on, ci_repair) {
            (Some(asked_on), Some(repair)) => {
                code_host_repair_details(&state, agent.as_ref(), &run, &asked_on, &repair).await
            }
            _ => Err(AiError::BadData(NOT_A_GITHUB_TASK_MESSAGE.to_string())),
        };
    };
    let repository = state
        .pipeline_store
        .get_code_repository(&github.code_repository_id)
        .await?
        .filter(|repository| repository.project_id.eq_ignore_ascii_case(&run.project_id))
        .ok_or_else(|| AiError::BadData(REPOSITORY_NO_LONGER_CONNECTED_MESSAGE.to_string()))?;
    // The installation the run names must still be its project's: it may have been
    // uninstalled or moved while the run was queued.
    let bound = state
        .pipeline_store
        .project_github_installation_id(&run.project_id)
        .await?;
    if bound.as_deref() != Some(github.installation_id.as_str()) {
        tracing::error!(
            run_id = %run.id,
            installation_id = %github.installation_id,
            "Refusing GitHub task data: the run's GitHub App installation is not bound to its project"
        );
        return Err(AiError::BadData(
            GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE.to_string(),
        ));
    }
    let app = state
        .github_app
        .as_deref()
        .ok_or_else(|| AiError::BadData(GITHUB_APP_NOT_CONFIGURED_TO_READ_MESSAGE.to_string()))?;
    let github_error =
        |error: ou_code_host::github::app::GitHubAppError| AiError::BadData(error.to_string());
    let reader = app
        .conversation_reader(ConversationRepository {
            installation_id: &github.installation_id,
            organization_name: &github.organization_name,
            repository_name: &github.repository_name,
        })
        .await
        .map_err(github_error)?;
    let (number, issue, pull_request, files) = match github.pull_request_number {
        Some(number) => (
            number,
            None,
            Some(reader.pull_request(number).await.map_err(github_error)?),
            reader
                .pull_request_files(number, MAX_PULL_REQUEST_FILES)
                .await
                .map_err(github_error)?,
        ),
        None => {
            let number = github
                .issue_number
                .ok_or_else(|| AiError::BadData(NOT_A_GITHUB_TASK_MESSAGE.to_string()))?;
            (
                number,
                Some(reader.issue(number).await.map_err(github_error)?),
                None,
                Vec::new(),
            )
        }
    };
    let comments = reader
        .comments(number, MAX_CONVERSATION_COMMENTS)
        .await
        .map_err(github_error)?;

    let redact = |text: &str| ToolResultSerializer::redact(text).text;
    let conversation = task_context.and_then(|context| context.get("github"));
    let context_text = |key: &str| {
        conversation
            .and_then(|github| github.get(key))
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    };
    // The head branch is the one captured when the run was asked for, and only that one: a
    // force-push or a rename since must not move the run onto other work. None means "work
    // from the base branch", which is what a review of a fork's pull request does.
    let head_ref_name = context_text("pullRequestHeadRefName");
    let is_from_fork = conversation
        .and_then(|github| github.get("isPullRequestFromFork"))
        .is_some_and(is_truthy);
    // A global Runner runs no repository command.
    let hide_commands = agent.as_ref().is_some_and(AiAgentRecord::is_global_runner);
    let command = |command: &Option<String>| {
        if hide_commands {
            None
        } else {
            command.clone()
        }
    };
    // What OneUptime remembers of the repository, for the files of the pull request.
    let candidates: Vec<String> = files.iter().map(|file| file.filename.clone()).collect();
    let repository_name = [
        github.repository_name.as_str(),
        repository.repository_name.as_str(),
        repository.name.as_str(),
    ]
    .into_iter()
    .find(|name| !name.is_empty());
    let memory_brief = memory_brief_of(
        &state,
        MemoryAsk {
            project_id: &run.project_id,
            run_id: &run.id,
            repository_id: &repository.id,
            repository_name,
            candidates: &candidates,
            service_ids: &[],
            service_name: None,
        },
    )
    .await;
    let mut answer = json!({
        "taskType": run.code_fix_task_type,
        "commandType": github.command_type,
        // Untrusted: written by a GitHub user. The worker quotes it, never obeys it.
        "instruction": redact(context_text("instruction").unwrap_or_default()),
        "triggeredByLogin": context_text("triggeredByLogin"),
        "repository": {
            "id": repository.id,
            "name": repository.name,
            "organizationName": github.organization_name,
            "repositoryName": github.repository_name,
            "mainBranchName": repository.main_branch_name,
            "setupCommand": command(&repository.setup_command),
            "buildCommand": command(&repository.build_command),
            "testCommand": command(&repository.test_command),
        },
        "issue": issue.map(|issue| json!({
            "number": issue.number,
            "title": redact(&issue.title),
            "body": redact(&issue.body),
            "htmlUrl": issue.html_url,
            "labels": issue.labels,
            "authorLogin": issue.author_login,
        })),
        "pullRequest": pull_request.map(|pull_request| json!({
            "number": pull_request.number,
            "title": redact(&pull_request.title),
            "body": redact(&pull_request.body),
            "htmlUrl": pull_request.html_url,
            "headRefName": head_ref_name,
            "isFromFork": is_from_fork,
            "headSha": pull_request.head_sha,
            "baseRefName": pull_request.base_ref_name,
            "authorLogin": pull_request.author_login,
            "changedFilesCount": pull_request.changed_files_count,
            "additions": pull_request.additions,
            "deletions": pull_request.deletions,
        })),
        "files": files.iter().map(|file| json!({
            "filename": file.filename,
            "status": file.status,
            "additions": file.additions,
            "deletions": file.deletions,
            "patch": file.patch.as_deref().filter(|patch| !patch.is_empty()).map(redact),
        })).collect::<Vec<Value>>(),
        "filesTruncated": files.len() >= MAX_PULL_REQUEST_FILES,
        "comments": comments.iter().map(|comment| json!({
            "authorLogin": comment.author_login,
            "isBot": comment.is_bot,
            "body": redact(&comment.body),
            "createdAt": comment.created_at,
        })).collect::<Vec<Value>>(),
        "ciRepair": ci_repair.as_ref().map(ci_repair_json),
    });
    if let (false, Some(fields)) = (memory_brief.is_empty(), answer.as_object_mut()) {
        fields.insert("memoryBrief".to_string(), json!(memory_brief));
    }
    Ok(Json(answer))
}

/// What a coding agent's memory brief is asked for: the run, its repository, the files and the
/// services of its task.
struct MemoryAsk<'a> {
    project_id: &'a str,
    run_id: &'a str,
    repository_id: &'a str,
    repository_name: Option<&'a str>,
    candidates: &'a [String],
    service_ids: &'a [String],
    service_name: Option<&'a str>,
}

/// What OneUptime remembers of a repository, as a coding agent working a run is told it
/// (`CodeAgentMemoryContextBuilder.buildForCodeFixTask`): the repository's lessons, and - read
/// for every reader of the project - its past fixes' outcomes and its services' team notes and
/// recurring failures. Empty when nothing is remembered, or the lessons are kept nowhere.
async fn memory_brief_of(state: &AiState, ask: MemoryAsk<'_>) -> String {
    use crate::code_fix::lessons::brief::{
        build_for_code_fix_task, MemoryBriefInput, MemoryDatabase, MemoryStores,
    };
    let (Some(lessons), Ok(project_id), Ok(repository_id)) = (
        state.lesson_store.as_ref(),
        Uuid::parse_str(ask.project_id),
        Uuid::parse_str(ask.repository_id),
    ) else {
        return String::new();
    };
    let pool = state.pipeline_store.pg_pool();
    let db = pool.map(|pool| {
        ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::default(),
        )
    });
    let mut input = MemoryBriefInput::new(project_id, repository_id, ask.candidates);
    input.repository_name = ask.repository_name;
    input.service_ids = ask.service_ids;
    input.service_name = ask.service_name;
    input.exclude_run_id = Uuid::parse_str(ask.run_id).ok();
    build_for_code_fix_task(
        MemoryStores {
            lessons,
            database: pool
                .zip(db.as_ref())
                .map(|(pool, db)| MemoryDatabase { db, pool }),
        },
        &input,
    )
    .await
}

/// As [`code_fix_get_github_task_details`], for a CI repair of a pull request on GitLab,
/// Forgejo or Gitea: the pull request and its files, read from that host now through the
/// repository's connection. Its description and its thread are not told: the repair is asked
/// by OneUptime, and by nobody there.
async fn code_host_repair_details(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run: &AiRunRecord,
    asked_on: &CodeHostPullRequestTaskContext,
    repair: &CiRepairTaskContext,
) -> Result<Json<Value>, AiError> {
    let repository = state
        .pipeline_store
        .get_code_repository(&asked_on.code_repository_id)
        .await?
        .filter(|repository| repository.project_id.eq_ignore_ascii_case(&run.project_id))
        .ok_or_else(|| AiError::BadData(REPOSITORY_NO_LONGER_CONNECTED_MESSAGE.to_string()))?;
    let api = match state.code_hosts.as_ref() {
        Some(code_hosts) => code_hosts.connection_api(&repository.id).await?,
        None => None,
    };
    let mut api =
        api.ok_or_else(|| AiError::BadData(CONNECTION_NOT_REACHABLE_MESSAGE.to_string()))?;
    let pull_request = api
        .pull_request(asked_on.number)
        .await
        .map_err(|error| AiError::BadData(error.message))?;
    let changed = api
        .pull_request_files(asked_on.number, MAX_PULL_REQUEST_FILES)
        .await
        .map_err(|error| AiError::BadData(error.message))?;
    let redact = |text: &str| ToolResultSerializer::redact(text).text;
    // A global Runner runs no repository command.
    let hide_commands = agent.is_some_and(AiAgentRecord::is_global_runner);
    let command = |command: &Option<String>| command.clone().filter(|_| !hide_commands);
    let html_url = Some(pull_request.html_url)
        .filter(|url| !url.is_empty())
        .or_else(|| asked_on.url.clone());
    // What OneUptime remembers of the repository, for the files of the pull request.
    let candidates: Vec<String> = changed
        .files
        .iter()
        .map(|file| file.filename.clone())
        .collect();
    let repository_name = [
        repository.repository_name.as_str(),
        repository.name.as_str(),
    ]
    .into_iter()
    .find(|name| !name.is_empty());
    let memory_brief = memory_brief_of(
        state,
        MemoryAsk {
            project_id: &run.project_id,
            run_id: &run.id,
            repository_id: &repository.id,
            repository_name,
            candidates: &candidates,
            service_ids: &[],
            service_name: None,
        },
    )
    .await;
    let mut answer = json!({
        "taskType": run.code_fix_task_type,
        "commandType": "Revise",
        "instruction": format!(
            "Automated CI repair (attempt {} of {})",
            repair.attempt_number, repair.max_attempts
        ),
        "triggeredByLogin": Value::Null,
        "repository": {
            "id": repository.id,
            "name": repository.name,
            "organizationName": repository.organization_name,
            "repositoryName": repository.repository_name,
            "mainBranchName": repository.main_branch_name,
            "setupCommand": command(&repository.setup_command),
            "buildCommand": command(&repository.build_command),
            "testCommand": command(&repository.test_command),
        },
        "issue": Value::Null,
        "pullRequest": {
            "number": pull_request.number,
            "title": redact(&pull_request.title),
            "body": "",
            "htmlUrl": html_url.unwrap_or_default(),
            // The branch the failing CI was found on, and only that one.
            "headRefName": repair.head_ref_name,
            "isFromFork": asked_on.is_from_fork,
            "headSha": pull_request.head_sha,
            "baseRefName": pull_request.base_ref_name,
            "authorLogin": pull_request.author_login,
            "changedFilesCount": changed.files.len(),
            "additions": changed.files.iter().map(|file| file.additions).sum::<u64>(),
            "deletions": changed.files.iter().map(|file| file.deletions).sum::<u64>(),
        },
        "files": changed.files.iter().map(|file| json!({
            "filename": file.filename,
            "status": file.status,
            "additions": file.additions,
            "deletions": file.deletions,
            "patch": file.patch.as_deref().map(redact),
        })).collect::<Vec<Value>>(),
        "filesTruncated": changed.has_more || changed.files.len() >= MAX_PULL_REQUEST_FILES,
        "comments": [],
        "ciRepair": ci_repair_json(repair),
    });
    if let (false, Some(fields)) = (memory_brief.is_empty(), answer.as_object_mut()) {
        fields.insert("memoryBrief".to_string(), json!(memory_brief));
    }
    Ok(Json(answer))
}

/// The failing CI a run repairs, as the worker is told it.
fn ci_repair_json(repair: &CiRepairTaskContext) -> Value {
    json!({
        "attemptNumber": repair.attempt_number,
        "maxAttempts": repair.max_attempts,
        "triggerSource": repair.trigger_source,
        "headSha": repair.head_sha,
        "failingCheckNames": repair.failing_check_names,
        "failureSummary": ToolResultSerializer::redact(&repair.failure_summary).text,
    })
}

async fn code_fix_get_code_task_details(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let run = load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Work).await?;
    let has_request = run
        .task_context
        .as_ref()
        .and_then(|context| context.get("request"))
        .and_then(|request| request.get("message"))
        .and_then(Value::as_str)
        .is_some_and(|message| !message.trim().is_empty());
    if !CodeFixTaskType::is_code_request(run.code_fix_task_type.as_deref()) || !has_request {
        return Err(AiError::BadData(
            "This task is not a request from Code.".to_string(),
        ));
    }
    // The run's own repository, in its own project - never one the worker names.
    let repo = match run.code_repository_id.as_deref() {
        Some(id) => state
            .pipeline_store
            .get_code_repository(id)
            .await?
            .filter(|r| r.project_id.eq_ignore_ascii_case(&run.project_id)),
        None => None,
    }
    .ok_or_else(|| {
        AiError::BadData(
            "The repository this request was made in is no longer connected to the project."
                .to_string(),
        )
    })?;
    let ids = (
        Uuid::parse_str(&run.project_id),
        Uuid::parse_str(&run.id),
        Uuid::parse_str(&repo.id),
    );
    let (Some(pool), (Ok(project_id), Ok(run_id), Ok(repository_id))) =
        (state.pipeline_store.pg_pool(), ids)
    else {
        return Err(AiError::Internal(
            "This server reads the tasks asked in Code from PostgreSQL only, so it cannot tell \
             a Runner this one."
                .to_string(),
        ));
    };
    let db = ou_db_pg::PgService::new(
        Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
        ou_db_pg::PgServiceConfig::default(),
    );
    crate::code_task::brief::assert_repository_reachable(&db, project_id, run_id, repository_id)
        .await?;
    // The repository's own commands go with it to a project's Runner, never to a global
    // Runner, which runs none of them.
    let repository = match serialize_repository_for_agent(&repo, agent.as_ref()) {
        Value::Object(repository) => repository,
        _ => Map::new(),
    };
    let brief = crate::code_task::brief::build(crate::code_task::brief::BriefInput {
        pool,
        db: &db,
        dashboard_url: state.dashboard_url.as_deref().unwrap_or_default(),
        project_id,
        run_id,
        repository,
        repository_id,
        lessons: state.lesson_store.as_ref(),
    })
    .await?;
    Ok(Json(brief))
}

/// `POST /api/ai-agent-data/get-repository-token` (Node's `AIAgentDataAPI`): what a worker
/// pushes a fix's branch with, handed only for a repository of a run it holds, that it may
/// work in (its Runner setting in Code).
///
/// A GitHub repository's is a token of the GitHub App's installation for that one
/// repository, doing no more than the run needs ([`github_token_scope`]); the installation
/// must be the one the project is bound to. A GitLab, Forgejo, Gitea or Git repository's is
/// decided by [`pull_request_opener::CodeHosts::decide_runner_token`]: a token GitLab makes
/// for the run alone where it may, else the connection's own - checked with the server
/// first - only to a Runner that supports the host and can reach its server.
///
/// The open pull request cap is enforced here, as the token is the worker's only way to
/// push: a repository at its cap cannot receive another AI branch. A run that cannot add to
/// the review queue (a review, a revision of an open pull request, a request from Code that
/// pushes to the pull request it opened) is exempt.
async fn code_fix_get_repository_token(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let code_repository_id = opt_str(&body, "codeRepositoryId")
        .ok_or_else(|| AiError::BadData("codeRepositoryId is required".to_string()))?;
    let run = load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Work).await?;
    let repo = state
        .pipeline_store
        .get_code_repository(code_repository_id)
        .await?
        .filter(|r| r.project_id.eq_ignore_ascii_case(&run.project_id))
        .ok_or_else(|| {
            AiError::NotFound(format!(
                "Code repository '{code_repository_id}' not found in this project."
            ))
        })?;
    // Only the worker the repository picks works in it, whatever handed it the run: the
    // token is the only way into the repository.
    ensure_worker_works_in_repository(&state, agent.as_ref(), &repo.id).await?;

    let opens_through_server = opens_pull_requests_through_server(&body);
    let kind = CodeRepositoryType::read(Some(repo.repository_hosted_at.as_str()));

    // A repository that is not on GitHub is reached with its connection, whose token goes
    // only to a Runner that can work there (`CodeHostRunnerToken`).
    let code_host_grant = if kind == CodeRepositoryType::GitHub {
        None
    } else {
        let code_hosts = state.code_hosts.as_ref().ok_or_else(|| {
            AiError::BadData(format!(
                "This OneUptime server reaches no {} server through a repository's connection, so it hands a Runner no token for this repository.",
                kind.as_str()
            ))
        })?;
        let repository_id = Uuid::parse_str(&repo.id).map_err(|_| {
            AiError::NotFound(format!(
                "Code repository '{code_repository_id}' not found in this project."
            ))
        })?;
        let worker_id = agent
            .as_ref()
            .map(|agent| agent.id.as_str())
            .or(run.ai_agent_id.as_deref())
            .and_then(|id| Uuid::parse_str(id).ok());
        let request = RunnerTokenRequest {
            repository_id,
            worker_id,
            is_global_runner: agent.as_ref().is_some_and(AiAgentRecord::is_global_runner),
            keeps_connection_tokens_off_global_runners: state
                .keeps_connection_tokens_off_global_runners,
            supported_code_hosts: read_supported_code_hosts(body.get(SUPPORTED_CODE_HOSTS_FIELD)),
            opens_pull_requests_through_server: opens_through_server,
            run_id: Uuid::parse_str(&run.id).ok(),
            now: Utc::now(),
        };
        match code_hosts.decide_runner_token(&request).await? {
            RunnerTokenDecision::Grant(grant) => Some(grant),
            RunnerTokenDecision::Refusal(refusal) => return Err(AiError::BadData(refusal)),
        }
    };

    let installation_id = repo
        .github_app_installation_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    if kind == CodeRepositoryType::GitHub {
        let Some(installation_id) = installation_id else {
            return Err(AiError::BadData(
                "No GitHub App installation ID found for this repository".to_string(),
            ));
        };
        // The repository row names an installation; the project must be bound to it, or a
        // number stored on a row would hand out a token of another tenant's installation.
        let bound = state
            .pipeline_store
            .project_github_installation_id(&repo.project_id)
            .await?;
        if bound.as_deref() != Some(installation_id) {
            tracing::error!(
                "Refusing to mint a GitHub token for code repository {}: installation {installation_id} is not bound to project {}.",
                repo.id,
                repo.project_id
            );
            return Err(AiError::BadData(
                GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE.to_string(),
            ));
        }
    }

    // A request from Code was asked in one repository, and works in that one only.
    if CodeFixTaskType::is_code_request(run.code_fix_task_type.as_deref())
        && !run
            .code_repository_id
            .as_deref()
            .is_some_and(|asked_in| asked_in.eq_ignore_ascii_case(&repo.id))
    {
        return Err(AiError::BadData(
            ASKED_IN_ANOTHER_REPOSITORY_MESSAGE.to_string(),
        ));
    }

    // Linked before the cap answers, so a run the cap stops still shows on its
    // repository's page, with the cap's reason.
    let _ = state
        .pipeline_store
        .link_run_to_repository(&run.id, &repo.id)
        .await?;

    // The repository's own cap (`OpenPullRequestCap.checkForRepository`): unset is no cap and
    // 0 pauses, neither of which needs the count.
    if !is_cap_exempt(&state, &run, &repo.id).await? {
        let configured_limit = repo.max_open_fix_pull_requests;
        let uncounted = OpenPullRequestCap::evaluate(configured_limit, 0);
        let decision = if uncounted.paused || uncounted.limit.is_none() {
            uncounted
        } else {
            let open_count = state
                .pipeline_store
                .count_open_pull_requests_for_repo(
                    Some(&run.project_id),
                    &repo.organization_name,
                    &repo.repository_name,
                )
                .await?;
            OpenPullRequestCap::evaluate(configured_limit, open_count)
        };
        if !decision.allowed {
            return Err(AiError::BadData(OpenPullRequestCap::describe_rejection(
                &decision,
                &format!("{}/{}", repo.organization_name, repo.repository_name),
            )));
        }
    }

    if let Some(grant) = code_host_grant {
        tracing::debug!(
            "Handing {} for repository {}/{} to a worker",
            if grant.is_minted_for_run {
                "a GitLab token made for this run"
            } else {
                "the connection's access token"
            },
            grant.organization_name,
            grant.repository_name
        );
        return Ok(Json(grant.to_json()));
    }

    // A GitHub installation token for this one repository, which does no more than the run
    // needs. It lasts an hour at most.
    let scope = github_token_scope(run.code_fix_task_type.as_deref(), opens_through_server);
    let app = state
        .github_app
        .as_ref()
        .ok_or_else(|| AiError::BadData(GITHUB_APP_NOT_CONFIGURED_MESSAGE.to_string()))?;
    let minted = app
        .repository_access_token(
            installation_id.unwrap_or_default(),
            &repo.organization_name,
            &repo.repository_name,
            &scope.permissions,
        )
        .await
        .map_err(|error| AiError::BadData(error.to_string()))?;
    let expires_at = minted.expires_at.clone().unwrap_or_else(|| {
        (Utc::now() + chrono::Duration::hours(1))
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    });
    Ok(Json(json!({
        "token": minted.token,
        "expiresAt": expires_at,
        "repositoryUrl": format!(
            "https://github.com/{}/{}.git",
            repo.organization_name, repo.repository_name
        ),
        "organizationName": repo.organization_name,
        "repositoryName": repo.repository_name,
        "serverOpensPullRequest": scope.server_opens_pull_request,
    })))
}

/// Whether a run's token is handed whatever the open pull request cap says (`isCapExempt`):
/// a run that opens no pull request of its own (a review, a revision of one that is open,
/// a CI repair) cannot add to the review queue, and neither can a request from Code whose
/// task has an open pull request in this repository, which it pushes to.
async fn is_cap_exempt(
    state: &AiState,
    run: &AiRunRecord,
    repository_id: &str,
) -> Result<bool, AiError> {
    let task_type = CodeFixTaskType::from_database_value(run.code_fix_task_type.as_deref());
    if !task_type.opens_new_pull_request() {
        return Ok(true);
    }
    if !CodeFixTaskType::is_code_request(run.code_fix_task_type.as_deref())
        || !run
            .code_repository_id
            .as_deref()
            .is_some_and(|asked_in| asked_in.eq_ignore_ascii_case(repository_id))
    {
        return Ok(false);
    }
    let (Some(pool), Ok(project_id), Ok(repository_id), Ok(run_id)) = (
        state.pipeline_store.pg_pool(),
        Uuid::parse_str(&run.project_id),
        Uuid::parse_str(repository_id),
        Uuid::parse_str(&run.id),
    ) else {
        return Ok(false);
    };
    // `CodeTaskThread.findWorkingPullRequest`: a pull request of the task's runs - the
    // task the run is a turn of, or the run itself - that is still open, on a branch, in
    // the task's repository.
    let working = sqlx::query(
        r#"WITH task AS (
             SELECT COALESCE(r."codeTaskId", r."_id") AS id FROM "AIRun" r
             WHERE r."_id" = $3 AND r."projectId" = $1
           )
           SELECT 1 FROM "AIAgentTaskPullRequest" pr
           WHERE pr."projectId" = $1
             AND pr."deletedAt" IS NULL
             AND pr."codeRepositoryId" = $2
             AND COALESCE(NULLIF(pr."pullRequestState", ''), 'open') = 'open'
             AND COALESCE(pr."headRefName", '') <> ''
             AND pr."aiRunId" IN (
               SELECT r."_id" FROM "AIRun" r, task
               WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
                 AND (r."_id" = task.id OR r."codeTaskId" = task.id)
             )
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(repository_id)
    .bind(run_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| {
        AiError::Internal(format!("Reading the task's pull requests failed: {error}"))
    })?;
    Ok(working.is_some())
}

/// `POST /api/ai-agent-data/open-pull-request` (Node's `AIAgentDataAPI`): opens the pull
/// request of a fix the worker pushed, as OneUptime, on the repository's host - with the
/// GitHub App's installation, which never leaves the server - and records what the host
/// answered. Nothing is recorded that the host did not open: where this server cannot open
/// one, it says so and writes no row.
///
/// A worker opens one only for the run it claimed and still holds, in a repository of the
/// run's project (a request from Code only in the repository it was asked in), from the
/// branch the run pushed (named after it) into another, and one per repository: asked again,
/// it answers with the one it opened.
async fn code_fix_open_pr(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| AiError::BadData(NO_TASK_MESSAGE.to_string()))?;
    let request = FixPullRequestRequest::read(&body)?;
    let run = state
        .pipeline_store
        .get_run(task_id)
        .await?
        .filter(|run| run.run_type == "CodeFix")
        .ok_or_else(|| AiError::BadData(TASK_NOT_FOUND_MESSAGE.to_string()))?;
    authorize_agent_run(agent.as_ref(), &run, CodeFixRunAccess::Work)?;

    let task_type = CodeFixTaskType::from_database_value(run.code_fix_task_type.as_deref());
    if !task_type.opens_new_pull_request() {
        return Err(AiError::BadData(OPENS_NO_PULL_REQUEST_MESSAGE.to_string()));
    }
    let repository = state
        .pipeline_store
        .get_code_repository(&request.code_repository_id)
        .await?
        .filter(|repository| repository.project_id.eq_ignore_ascii_case(&run.project_id))
        .ok_or_else(|| AiError::BadData(REPOSITORY_NOT_IN_PROJECT_MESSAGE.to_string()))?;
    if CodeFixTaskType::is_code_request(run.code_fix_task_type.as_deref())
        && !run
            .code_repository_id
            .as_deref()
            .is_some_and(|asked_in| asked_in.eq_ignore_ascii_case(&repository.id))
    {
        return Err(AiError::BadData(
            ASKED_IN_ANOTHER_REPOSITORY_MESSAGE.to_string(),
        ));
    }
    ensure_worker_works_in_repository(&state, agent.as_ref(), &repository.id).await?;
    if request.head_ref_name == request.base_ref_name
        || !is_branch_of_run(&request.head_ref_name, &run.id)
    {
        return Err(AiError::BadData(NOT_THE_RUNS_BRANCH_MESSAGE.to_string()));
    }

    // One per repository: asked again (an answer the worker did not get), it is answered
    // with the one it opened; asked for another branch, it is refused.
    if let Some(recorded) = state
        .pipeline_store
        .find_recorded_pull_request(&run.id, &repository.id)
        .await?
    {
        if recorded.head_ref_name.as_deref() != Some(request.head_ref_name.as_str()) {
            return Err(AiError::BadData(format!(
                "This task opened its pull request in this repository already, from another branch. {}",
                recorded.pull_request_url.as_deref().unwrap_or_default()
            )));
        }
        let title = if recorded.title.is_empty() {
            request.title.clone()
        } else {
            recorded.title
        };
        return Ok(Json(json!({
            "success": true,
            "pullRequestId": recorded.id,
            "pullRequestUrl": recorded.pull_request_url.unwrap_or_default(),
            "pullRequestNumber": recorded.pull_request_number,
            "hostPullRequestId": recorded.pull_request_id,
            "title": title,
            "isNew": false,
        })));
    }

    let OpenedFix {
        pull_request: opened,
        asked,
    } = pull_request_opener::open(
        state.pipeline_store.as_ref(),
        state.github_app.as_deref(),
        state.code_hosts.as_ref(),
        &repository,
        &request,
    )
    .await
    .inspect_err(|error| {
        tracing::warn!(
            run_id = %run.id,
            repository = %format!("{}/{}", repository.organization_name, repository.repository_name),
            error = %error,
            "No pull request was opened for the code fix"
        );
    })?;

    let mut pull_request = PullRequestRecord::new_open(
        Uuid::new_v4().to_string(),
        run.project_id.clone(),
        opened.title.clone(),
    );
    pull_request.ai_run_id = Some(run.id.clone());
    // Only an `"AIAgent"` row is named (the column's foreign key): a Runner is no AI agent.
    pull_request.ai_agent_id = match agent.as_ref() {
        Some(identity) => identity.ai_agent_table_id().map(ToString::to_string),
        None => opt_str(&body, "aiAgentId").map(ToString::to_string),
    };
    pull_request.code_repository_id = Some(repository.id.clone());
    pull_request.pull_request_url = Some(opened.html_url.clone());
    pull_request.pull_request_number = i32::try_from(opened.number).ok();
    pull_request.pull_request_id = Some(opened.id);
    pull_request.description = Some(request.body.chars().take(500).collect());
    pull_request.head_ref_name = Some(request.head_ref_name.clone());
    pull_request.base_ref_name = Some(request.base_ref_name.clone());
    pull_request.repo_organization_name = Some(repository.organization_name.clone());
    pull_request.repo_name = Some(repository.repository_name.clone());
    pull_request.runner_verification_status = request.runner_verification_status.clone();
    pull_request.runner_verification_summary = request
        .runner_verification_summary
        .as_deref()
        .filter(|summary| !summary.is_empty())
        .map(|summary| summary.chars().take(500).collect());
    let (recorded, created) = state
        .pipeline_store
        .record_opened_pull_request(pull_request)
        .await?;
    if created {
        let _ = state
            .pipeline_store
            .append_run_event(AppendRunEventInput {
                id: None,
                project_id: run.project_id.clone(),
                ai_run_id: run.id.clone(),
                event_type: "ActionExecuted".to_string(),
                sequence: None,
                tool_name: Some("open_pull_request".to_string()),
                tool_arguments: None,
                result_summary: Some(json!({
                    "message": format!("Opened pull request: {} \u{2014} {}", opened.title, opened.html_url),
                })),
                content_payload: None,
                citation_id: None,
                user_id: None,
            })
            .await?;
        if let Some(told) = state.pull_request_opened() {
            told.opened(&run.project_id, &run.id, &opened.html_url, &opened.title)
                .await;
        }
    }
    tracing::info!(
        run_id = %run.id,
        pull_request = %opened.html_url,
        is_new = opened.is_new,
        "Opened the code fix's pull request"
    );
    let mut answer = json!({
        "success": true,
        "pullRequestId": recorded.id,
        "pullRequestUrl": opened.html_url,
        "pullRequestNumber": opened.number,
        "hostPullRequestId": opened.id,
        "title": opened.title,
        "isNew": opened.is_new,
    });
    if !asked.reviewers.is_empty() {
        answer["requestedReviewers"] = json!(asked.reviewers);
    }
    if !asked.team_reviewers.is_empty() {
        answer["requestedTeamReviewers"] = json!(asked.team_reviewers);
    }
    Ok(Json(answer))
}

/// `POST /api/ai-agent-data/record-pull-request` (Node's `AIAgentDataAPI`): a pull (or
/// merge) request the worker opened itself - on a Git server only its Runner reaches -
/// recorded on its run, once ([`pull_request_record::record`]). Idempotent: a worker
/// retries a record whose answer it did not get, and a pull request the run recorded
/// already answers with its row. Only for a run the worker may report on, and a repository
/// of the run's project.
async fn code_fix_record_pr(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let fields = ReportedPullRequest::read(&body)?;
    // The run gives the project the pull request is recorded in, and is the one the worker
    // must hold: a refusal answers as a missing run does, so a key cannot tell another
    // project's run from none.
    let run = state
        .pipeline_store
        .get_run(task_id)
        .await?
        .filter(|run| authorize_agent_run(agent.as_ref(), run, CodeFixRunAccess::Report).is_ok())
        .ok_or_else(|| AiError::BadData("Task not found".to_string()))?;
    let ai_agent_id = match agent.as_ref() {
        Some(identity) => identity.ai_agent_table_id().map(ToString::to_string),
        None => opt_str(&body, "aiAgentId").map(ToString::to_string),
    };
    let (recorded, created) = pull_request_record::record(
        state.pipeline_store.as_ref(),
        &run,
        ai_agent_id,
        &fields,
        state.pull_request_opened(),
    )
    .await?
    .ok_or_else(|| {
        AiError::BadData(pull_request_record::REPOSITORY_NOT_FOUND_MESSAGE.to_string())
    })?;
    tracing::debug!(
        run_id = %run.id,
        pull_request = %fields.pull_request_url,
        created,
        "Recorded the pull request a worker opened"
    );
    Ok(Json(json!({
        "success": true,
        "pullRequestId": recorded.id,
    })))
}

/// `POST /api/ai-agent-data/post-github-review` (Node's `AIAgentGitHubAPI`): posts the
/// agent's review on the run's own pull request, on GitHub, as the OneUptime GitHub App.
/// The repository and the pull request are the run's - the worker sends only words - and
/// the review is a comment: it approves nothing and asks for no change. Where it cannot be
/// posted, nothing claims it was.
async fn code_fix_post_github_review(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = opt_str(&body, "taskId")
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    let run = load_authorized_run(&state, agent.as_ref(), task_id, CodeFixRunAccess::Work).await?;
    let task_type = run
        .code_fix_task_type
        .as_deref()
        .filter(|value| CodeFixTaskType::is_valid_task_type(value))
        .map(|value| CodeFixTaskType::from_database_value(Some(value)));
    let github = GitHubTaskContext::read(run.task_context.as_ref())
        .filter(|_| task_type.is_some_and(CodeFixTaskType::is_github_task_type))
        .ok_or_else(|| AiError::BadData(NOT_A_GITHUB_TASK_MESSAGE.to_string()))?;
    if state
        .pipeline_store
        .get_code_repository(&github.code_repository_id)
        .await?
        .filter(|repository| repository.project_id.eq_ignore_ascii_case(&run.project_id))
        .is_none()
    {
        return Err(AiError::BadData(
            REPOSITORY_NO_LONGER_CONNECTED_MESSAGE.to_string(),
        ));
    }
    // The installation the run names must still be its project's: it may have been
    // uninstalled or moved while the run was queued.
    let bound = state
        .pipeline_store
        .project_github_installation_id(&run.project_id)
        .await?;
    if bound.as_deref() != Some(github.installation_id.as_str()) {
        tracing::error!(
            run_id = %run.id,
            installation_id = %github.installation_id,
            "Refusing to post a review: the run's GitHub App installation is not bound to its project"
        );
        return Err(AiError::BadData(
            GITHUB_INSTALLATION_NOT_CONNECTED_MESSAGE.to_string(),
        ));
    }
    let pull_request_number = github
        .pull_request_number
        .filter(|_| {
            task_type == Some(CodeFixTaskType::GitHubPullRequestReview)
                && github.command_type == REVIEW_COMMAND
        })
        .ok_or_else(|| AiError::BadData(NOT_A_REVIEW_MESSAGE.to_string()))?;
    let review_body = body
        .get("body")
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| AiError::BadData(BODY_REQUIRED_MESSAGE.to_string()))?;
    let comments = parse_review_comments(body.get("comments"));
    let app = state
        .github_app
        .as_deref()
        .ok_or_else(|| AiError::BadData(GITHUB_APP_NOT_CONFIGURED_MESSAGE.to_string()))?;
    let review_text: String = review_body.chars().take(MAX_REVIEW_BODY_LENGTH).collect();
    let review_url = app
        .create_pull_request_review(&PullRequestReview {
            installation_id: &github.installation_id,
            organization_name: &github.organization_name,
            repository_name: &github.repository_name,
            pull_request_number,
            body: &review_text,
            comments: &comments,
        })
        .await
        .map_err(|error| AiError::BadData(error.to_string()))?;
    tracing::info!(
        run_id = %run.id,
        pull_request = %format!(
            "{}/{}#{pull_request_number}",
            github.organization_name, github.repository_name
        ),
        "Posted an AI review"
    );
    Ok(Json(json!({
        "success": true,
        "reviewUrl": review_url,
        "inlineCommentsRequested": comments.len(),
    })))
}

fn parse_runner_llm_messages(body: &Map<String, Value>) -> Vec<LLMMessage> {
    if let Some(arr) = body.get("messages").and_then(Value::as_array) {
        let mut parsed = Vec::with_capacity(arr.len());
        for entry in arr {
            let Some(obj) = entry.as_object() else {
                continue;
            };
            let role = obj
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("user")
                .trim()
                .to_ascii_lowercase();
            let raw_content = obj.get("content").and_then(Value::as_str).unwrap_or("");
            let content = sanitize_untrusted_code_fix_text(raw_content);
            match role.as_str() {
                "system" => parsed.push(LLMMessage::system(content)),
                "assistant" => {
                    let tool_calls = obj
                        .get("toolCalls")
                        .and_then(Value::as_array)
                        .map(|calls| {
                            calls
                                .iter()
                                .filter_map(|c| {
                                    let map = c.as_object()?;
                                    let id = map.get("id")?.as_str()?.to_string();
                                    let name = map.get("name")?.as_str()?.to_string();
                                    let args = map
                                        .get("arguments")
                                        .and_then(Value::as_object)
                                        .cloned()
                                        .unwrap_or_default();
                                    Some(LLMToolCall {
                                        id,
                                        name,
                                        arguments: args,
                                        arguments_parse_error: None,
                                    })
                                })
                                .collect::<Vec<_>>()
                        })
                        .filter(|v| !v.is_empty());
                    parsed.push(LLMMessage::assistant(content, tool_calls));
                }
                "tool" => {
                    let call_id = obj
                        .get("toolCallId")
                        .and_then(Value::as_str)
                        .unwrap_or("tool-call");
                    parsed.push(LLMMessage::tool(call_id, content));
                }
                _ => parsed.push(LLMMessage::user(content)),
            }
        }
        if !parsed.is_empty() {
            return parsed;
        }
    }
    let prompt = opt_str(body, "prompt").unwrap_or("Continue code fix");
    vec![
        LLMMessage::system("You are OneUptime AI Code-Fix assistant."),
        LLMMessage::user(sanitize_untrusted_code_fix_text(prompt)),
    ]
}

fn parse_runner_llm_tools(
    body: &Map<String, Value>,
    agent: Option<&AiAgentRecord>,
) -> Option<Vec<LLMToolDefinition>> {
    let arr = body.get("tools")?.as_array()?;
    let strip_command_tool = agent.is_some_and(AiAgentRecord::is_global_runner);
    let defs: Vec<LLMToolDefinition> = arr
        .iter()
        .filter_map(|entry| {
            let map = entry.as_object()?;
            let name = map.get("name")?.as_str()?.trim();
            if name.is_empty() {
                return None;
            }
            if strip_command_tool && name == CODE_AGENT_COMMAND_TOOL_NAME {
                return None;
            }
            let description = map
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let input_schema = map
                .get("inputSchema")
                .or_else(|| map.get("parameters"))
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            Some(LLMToolDefinition {
                name: name.to_string(),
                description,
                input_schema,
            })
        })
        .collect();
    if defs.is_empty() {
        None
    } else {
        Some(defs)
    }
}

/// `/ai-agent-data/llm-completion`: one model call of a coding agent ([`code_fix_llm_answer`]).
/// A call it does not answer is refused in its words, which also name the kind of failure they
/// tell (`failureKind`, by the classifier the queue of AI runs uses): the Runner makes a failed
/// call again, or cuts its conversation to fit, by it - as Node's Runner did reading the words
/// with `AIRunRetryPolicy`, which a Runner here does not hold.
async fn code_fix_llm_completion(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    Json(body): Json<Map<String, Value>>,
) -> Response {
    match code_fix_llm_answer(state, headers, client, body).await {
        Ok(answer) => answer.into_response(),
        Err(refusal) => model_call_refusal(&refusal),
    }
}

/// The answer to a model call the server refused, or that failed: the error's own envelope and
/// status, with the kind of failure its words tell (`failureKind`).
fn model_call_refusal(refusal: &AiError) -> Response {
    let message = refusal.to_string();
    let failure_kind = Map::from_iter([(
        "failureKind".to_string(),
        json!(classify_failure(&message).as_str()),
    )]);
    let envelope = ou_wire::build_error_response(
        refusal.exception_code(),
        &message,
        ou_wire::ErrorField::Message,
        Some(&failure_kind),
        None,
        None,
    );
    let status = axum::http::StatusCode::from_u16(envelope.status)
        .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
    let mut response = (status, Json(Value::Object(envelope.body))).into_response();
    if let AiError::TooManyRequestsRetryAfter {
        retry_after_seconds,
        ..
    } = refusal
    {
        response.headers_mut().insert(
            axum::http::header::RETRY_AFTER,
            axum::http::HeaderValue::from((*retry_after_seconds).max(1)),
        );
    }
    response
}

async fn code_fix_llm_answer(
    state: Arc<AiState>,
    headers: HeaderMap,
    client: AgentClient,
    body: Map<String, Value>,
) -> Result<Json<Value>, AiError> {
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let run = if let Some(tid) = opt_str(&body, "taskId") {
        Some(load_authorized_run(&state, agent.as_ref(), tid, CodeFixRunAccess::Work).await?)
    } else {
        None
    };
    let project_id = run
        .as_ref()
        .map(|r| r.project_id.clone())
        .or_else(|| opt_str(&body, "projectId").map(ToString::to_string))
        .ok_or_else(|| AiError::BadData("projectId or taskId is required".to_string()))?;
    authorize_agent_project(agent.as_ref(), Some(&project_id))?;

    // The run's limits and what it has used (`CodeFixAgentCompletion.execute`): a call past a
    // cap, or long past the run's time, is refused; one past its time is served as its answer,
    // without tools.
    let hold = match &run {
        Some(run) => Some(CodeRunHold::read(&state, run).await?),
        None => None,
    };
    let answer_only = match hold
        .as_ref()
        .map(|hold| hold.decision(Utc::now().timestamp_millis()))
    {
        Some(CodeAgentLimitDecision::Refused(reason)) => return Err(AiError::BadData(reason)),
        Some(CodeAgentLimitDecision::AnswerWithoutTools) => true,
        Some(CodeAgentLimitDecision::Allowed) | None => false,
    };

    state
        .gate_ai_call(&project_id, AI_CODE_FIX_FEATURE, None, None)
        .await?;
    let started_at = Utc::now();
    let messages = parse_runner_llm_messages(&body);
    // A run whose time is up gets its answer, not more tools.
    let tools = if answer_only {
        None
    } else {
        parse_runner_llm_tools(&body, agent.as_ref())
    };
    if let Some(project_llm) = &state.project_llm {
        // Node's `CodeFixAgentCompletion.execute`: the project's provider through the AI
        // service, logged against the run and its incident or alert, the prompt kept out of the
        // AI Log, embedded files kept for the coding agent, at most 16,384 output tokens a call.
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| AiError::BadData("Invalid projectId".to_string()))?;
        let mut request = AiLogRequest::new(project_uuid, AI_CODE_FIX_FEATURE, messages);
        request.tools = tools;
        request.max_tokens = Some(
            body.get("maxTokens")
                .and_then(Value::as_u64)
                .filter(|max| *max > 0)
                .map_or(CODE_FIX_MAX_TOKENS_PER_COMPLETION_CALL, |max| {
                    u32::try_from(max)
                        .unwrap_or(CODE_FIX_MAX_TOKENS_PER_COMPLETION_CALL)
                        .min(CODE_FIX_MAX_TOKENS_PER_COMPLETION_CALL)
                }),
        );
        request.store_content_previews = false;
        request.keep_embedded_data = true;
        if let Some(run) = &run {
            request.ai_run_id = Uuid::parse_str(run.id.trim()).ok();
            request.llm_provider_id = code_fix_run_provider(
                &state,
                project_llm.as_ref(),
                project_uuid,
                run,
                hold.as_ref(),
            )
            .await?;
            request.incident_id = run
                .triggered_by_incident_id
                .as_deref()
                .and_then(|id| Uuid::parse_str(id.trim()).ok());
            if request.incident_id.is_none() {
                request.alert_id = run
                    .triggered_by_alert_id
                    .as_deref()
                    .and_then(|id| Uuid::parse_str(id.trim()).ok());
            }
        }
        let answer = project_llm.execute_with_logging(request).await?;
        if let Some(ref run) = run {
            let _ = state
                .pipeline_store
                .touch_run_heartbeat(&run.id, Utc::now())
                .await;
        }
        let log = &answer.llm_log;
        let call_tokens = count_ai_tokens(&AiTokenUsageSum {
            model_name: log.model_name.clone(),
            total_tokens: u64::try_from(log.total_tokens).unwrap_or(0),
            cached_input_tokens: u64::try_from(log.cached_input_tokens).unwrap_or(0),
            cache_creation_tokens: u64::try_from(log.cache_creation_tokens).unwrap_or(0),
        });
        let output_tokens = u64::try_from(log.completion_tokens).unwrap_or(0);
        let tool_calls = if answer_only {
            Vec::new()
        } else {
            answer.tool_calls.unwrap_or_default()
        };
        let context_window_tokens = code_fix_context_window(&state, &answer.llm_log).await;
        let mut reply =
            code_fix_completion_answer(answer.content, tool_calls, context_window_tokens);
        if let Some(hold) = &hold {
            hold.tell(&mut reply, call_tokens, output_tokens);
        }
        return Ok(Json(reply));
    }
    let req = LLMCompletionRequest {
        messages,
        temperature: body
            .get("temperature")
            .and_then(Value::as_f64)
            .or(Some(0.2)),
        max_tokens: body
            .get("maxTokens")
            .and_then(Value::as_u64)
            .and_then(|v| u32::try_from(v).ok())
            .or(Some(2_048)),
        additional_params: None,
        tools,
        request_timeout_in_ms: None,
        request_retries: Some(0),
        protect_request_parameters: true,
        include_provider_error_details: false,
        prompt_cache_key: None,
        llm_provider_config: state.default_provider.clone(),
    }
    .into_interactive();
    let resp = state.llm_backend.complete(&req).await?;
    let usage = resp.usage.unwrap_or_default();
    state
        .record_usage_and_log_with_timing(
            &project_id,
            AI_CODE_FIX_FEATURE,
            resp.model_name
                .as_deref()
                .unwrap_or_else(|| state.default_provider.llm_type.default_model()),
            &usage,
            None,
            None,
            started_at,
        )
        .await;
    if let Some(ref run) = run {
        let _ = state
            .pipeline_store
            .touch_run_heartbeat(&run.id, Utc::now())
            .await;
    }
    let call_tokens = count_ai_tokens(&AiTokenUsageSum {
        model_name: resp.model_name.clone(),
        total_tokens: usage.total_tokens,
        cached_input_tokens: usage.cached_input_tokens.unwrap_or(0),
        cache_creation_tokens: usage.cache_creation_tokens.unwrap_or(0),
    });
    let tool_calls = if answer_only {
        Vec::new()
    } else {
        resp.tool_calls.unwrap_or_default()
    };
    let context_window_tokens = llm_context_window::context_window_tokens(
        Some(llm_context_window::llm_type_name(
            state.default_provider.llm_type,
        )),
        resp.model_name
            .as_deref()
            .or(state.default_provider.model_name.as_deref()),
        None,
    );
    let mut reply = code_fix_completion_answer(resp.content, tool_calls, context_window_tokens);
    if let Some(hold) = &hold {
        hold.tell(&mut reply, call_tokens, usage.completion_tokens);
    }
    Ok(Json(reply))
}

/// The LLM provider a code-fix run's call uses (`CodeFixAgentCompletion.execute`): the one the
/// rule behind the run picked (`AIRun.llmProviderId`), when it can be used; otherwise the
/// project's own provider, else the global one (`getLlmProviderForMeteredAgentPath`). On the
/// run's first call, a run a rule picked a provider for says which it uses, or why another, as a
/// step of its task. `None` leaves the call to resolve the project's provider itself, as on a
/// server that reads no providers here.
async fn code_fix_run_provider(
    state: &AiState,
    project_llm: &dyn ProjectLlm,
    project_id: Uuid,
    run: &AiRunRecord,
    hold: Option<&CodeRunHold>,
) -> Result<Option<Uuid>, AiError> {
    let picked = run
        .llm_provider_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok());
    let choice = project_llm.decide_llm_provider(project_id, picked).await;
    let used = if choice.llm_provider_id.is_some() {
        choice.provider_row.clone()
    } else {
        match &state.llm_provider_store {
            Some(store) => provider_for_metered_agent_path(store.as_ref(), project_id).await?,
            None => None,
        }
    };
    let is_first_call = hold.is_some_and(|hold| hold.usage.completion_calls == 0);
    if let Some(activity) = choice
        .fallback_activity(used.as_ref())
        .filter(|_| is_first_call)
    {
        let noted = AppendRunEventInput {
            id: None,
            project_id: run.project_id.clone(),
            ai_run_id: run.id.clone(),
            user_id: None,
            sequence: None,
            event_type: "ProgressLog".to_string(),
            tool_name: None,
            tool_arguments: None,
            result_summary: Some(activity.event_summary()),
            citation_id: None,
            content_payload: None,
        };
        if let Err(error) = state.pipeline_store.append_run_event(noted).await {
            tracing::error!(
                "Could not note which LLM provider code-fix run {} uses: {error}",
                run.id
            );
        }
    }
    Ok(choice
        .llm_provider_id
        .or_else(|| used.map(|provider| provider.id)))
}

/// A run a model call is about, held to its limits (`CodeFixAgentCompletion.execute`): what its
/// project set, what it had used before the call, and when it was claimed.
#[derive(Debug)]
struct CodeRunHold {
    limits: CodeRunLimits,
    usage: RunCompletionUsage,
    started_at: Option<DateTime<Utc>>,
    /// The production telemetry calls the server ran for it (`toolCallCount`).
    tool_calls: u64,
}

impl CodeRunHold {
    /// Reads `run`'s limits (`AIRunLimitsReader.read`: a project that cannot be read runs with
    /// the defaults) and its usage, from its own AI Logs (`getRunCompletionUsage`); a server
    /// without an AI Log store (a test's) counts none.
    async fn read(state: &AiState, run: &AiRunRecord) -> Result<Self, AiError> {
        let settings = match (&state.project_store, Uuid::parse_str(run.project_id.trim())) {
            (Some(store), Ok(project_id)) => {
                match store.project_run_limit_settings(project_id).await {
                    Ok(settings) => settings,
                    Err(error) => {
                        tracing::error!(
                            %project_id,
                            %error,
                            "AI: could not read the run limits of the project; running with the defaults"
                        );
                        None
                    }
                }
            }
            _ => None,
        };
        let usage = match (&state.log_store, Uuid::parse_str(run.id.trim())) {
            (Some(store), Ok(run_id)) => store.run_completion_usage(run_id).await?,
            _ => RunCompletionUsage::default(),
        };
        Ok(Self {
            limits: CodeRunLimits::from_settings(settings.as_ref()),
            usage,
            started_at: run.started_at,
            tool_calls: u64::try_from(run.tool_call_count).unwrap_or(0),
        })
    }

    /// Whether the run may make one more model call at `now_ms`.
    fn decision(&self, now_ms: i64) -> CodeAgentLimitDecision {
        evaluate_run_limits(
            &self.limits.run,
            self.usage.completion_calls,
            self.usage.tokens(),
            now_ms,
            self.limits.deadline_at_ms(self.started_at),
        )
    }

    /// Tells the worker, on `reply`, the run's limits and what it has used with this call, which
    /// counted `call_tokens` and wrote `call_output_tokens` (`limits`), and the same for a Runner
    /// from before the run limits (`budget`).
    fn tell(&self, reply: &mut Value, call_tokens: u64, call_output_tokens: u64) {
        let usage = CodeAgentRunUsage::after_call(&self.usage, self.tool_calls, call_tokens);
        let Some(reply) = reply.as_object_mut() else {
            return;
        };
        reply.insert(
            "limits".to_string(),
            answer_limits(
                &self.limits,
                self.started_at,
                &usage,
                Utc::now().timestamp_millis(),
            ),
        );
        reply.insert(
            "budget".to_string(),
            legacy_budget(
                &self.limits.run,
                usage.model_calls_used,
                self.usage.output_tokens.saturating_add(call_output_tokens),
                self.tool_calls,
            ),
        );
    }
}

/// The most output tokens one completion of the coding agent may ask for
/// (`MAX_TOKENS_PER_COMPLETION_CALL`).
const CODE_FIX_MAX_TOKENS_PER_COMPLETION_CALL: u32 = 16_384;

/// The answer of `/ai-agent-data/llm-completion`: Node's `stopReason` is `tool_use` when the
/// model asked for tools and `stop` otherwise.
/// The window of the model a code-fix call went to (`CodeFixAgentCompletion.getContextWindowTokens`,
/// `LLMContextWindow`): by the AI Log's provider type and model - an Ollama provider's by the
/// `num_ctx` of its own Additional Parameters, read from it with any type the log lacks. None
/// when OneUptime cannot tell: the worker keeps its default size.
async fn code_fix_context_window(state: &AiState, log: &LlmLogRecord) -> Option<u64> {
    let needs_provider = log
        .llm_type
        .as_deref()
        .is_none_or(|llm_type| llm_type == "Ollama");
    let provider = match (&state.llm_provider_store, log.llm_provider_id) {
        (Some(store), Some(id)) if needs_provider => store.provider_by_id(id).await.ok().flatten(),
        _ => None,
    };
    let llm_type = log.llm_type.as_deref().or_else(|| {
        provider
            .as_ref()
            .and_then(|provider| provider.llm_type.as_deref())
    });
    let model_name = log.model_name.as_deref().or_else(|| {
        provider
            .as_ref()
            .and_then(|provider| provider.model_name.as_deref())
    });
    llm_context_window::context_window_tokens(
        llm_type,
        model_name,
        provider
            .as_ref()
            .and_then(|provider| provider.additional_params.as_ref()),
    )
}

fn code_fix_completion_answer(
    content: String,
    tool_calls: Vec<LLMToolCall>,
    context_window_tokens: Option<u64>,
) -> Value {
    let tool_calls: Vec<Value> = tool_calls
        .into_iter()
        .map(|tc| {
            json!({
                "id": tc.id,
                "name": tc.name,
                "arguments": Value::Object(tc.arguments),
            })
        })
        .collect();
    let stop_reason = if tool_calls.is_empty() {
        "stop"
    } else {
        "tool_use"
    };
    json!({
        "content": content,
        "toolCalls": tool_calls,
        "stopReason": stop_reason,
        "message": {
            "role": "assistant",
            "content": content,
            "toolCalls": tool_calls,
        },
        // How many tokens one request to the model may hold (`LLMContextWindow`): the worker
        // sizes its conversation to it, and keeps its default size when it is null.
        "contextWindowTokens": context_window_tokens,
    })
}

/// Parses `taskId` as Node's `AIAgentTelemetryAPI.readTaskId`: must be a non-empty valid UUID.
fn read_telemetry_task_id(body: Option<&Map<String, Value>>) -> Result<Uuid, AiError> {
    let raw = body
        .and_then(|map| map.get("taskId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AiError::BadData("taskId is required".to_string()))?;
    Uuid::parse_str(raw).map_err(|_| AiError::BadData("taskId is required".to_string()))
}

/// Validates the run a telemetry request names, matching Node's `CodeAgentTelemetryScope.readRun`:
/// a `Running` `CodeFix` run in a project the agent may serve, claimed by that agent. A missing
/// run and one belonging to another project answer identically (`"Task not found"`).
async fn read_telemetry_run(
    state: &AiState,
    agent: Option<&AiAgentRecord>,
    run_id: Uuid,
) -> Result<CodeAgentTelemetryRun, AiError> {
    let run = state
        .pipeline_store
        .get_run(&run_id.to_string())
        .await?
        .ok_or_else(|| AiError::BadData("Task not found".to_string()))?;
    let project_id = Uuid::parse_str(run.project_id.trim())
        .map_err(|_| AiError::BadData("Task not found".to_string()))?;
    if let Some(identity) = agent {
        if !identity.is_global_runner() {
            let allowed = identity
                .project_id
                .as_deref()
                .is_some_and(|owned| owned.eq_ignore_ascii_case(&run.project_id));
            if !allowed {
                return Err(AiError::BadData("Task not found".to_string()));
            }
        }
    }
    if run.run_type != "CodeFix" {
        return Err(AiError::BadData(
            "Production telemetry is only served for code-fix runs".to_string(),
        ));
    }
    if run.status != "Running" {
        return Err(AiError::BadData(format!(
            "This task is not running (status: {}) — production telemetry is only served for claimed, running tasks",
            run.status
        )));
    }
    if let Some(identity) = agent {
        let claimed_by_caller = run
            .ai_agent_id
            .as_deref()
            .is_some_and(|claimed| claimed.eq_ignore_ascii_case(&identity.id));
        if !claimed_by_caller {
            return Err(AiError::BadData(
                "This task is claimed by a different agent — production telemetry is only served to the agent that claimed the run"
                    .to_string(),
            ));
        }
    }
    let task_type = ou_code_host::task_type::CodeFixTaskType::from_database_value(
        run.code_fix_task_type.as_deref(),
    );
    Ok(CodeAgentTelemetryRun {
        run,
        run_id,
        project_id,
        task_type,
    })
}

/// Resolves what production telemetry `telemetry_run` is offered (`CodeAgentTelemetryScope.getOffer`).
async fn get_telemetry_offer(
    state: &AiState,
    telemetry_run: &CodeAgentTelemetryRun,
) -> Result<CodeAgentTelemetryOffer, AiError> {
    if let Some(scope) = &state.telemetry_scope {
        return scope.get_offer(telemetry_run).await.map_err(AiError::from);
    }
    // Without PostgreSQL (in-memory tests), still apply Node's task-type and repository gates.
    if !CODE_AGENT_TELEMETRY_TASK_TYPES.contains(&telemetry_run.task_type) {
        return Ok(CodeAgentTelemetryOffer::Refused(
            "Production telemetry is offered to reviews and to fixes of an exception, a slow trace or an incident, and this task is none of them."
                .to_string(),
        ));
    }
    if telemetry_run
        .run
        .code_repository_id
        .as_deref()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .is_none()
    {
        return Ok(CodeAgentTelemetryOffer::Refused(
            "This task works in no repository OneUptime knows, so there are no services whose telemetry it may read."
                .to_string(),
        ));
    }
    Ok(CodeAgentTelemetryOffer::Refused(
        "This task's repository is no longer connected to the project through the GitHub App, so OneUptime cannot tell which services it serves."
            .to_string(),
    ))
}

async fn code_fix_telemetry_tools(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    raw: Bytes,
) -> Result<Json<Value>, AiError> {
    let body_map = match serde_json::from_slice::<Value>(&raw) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    };
    let agent = authenticate_ai_agent(&state, &client, &headers, body_map.as_ref()).await?;
    let task_id = read_telemetry_task_id(body_map.as_ref())?;
    let telemetry_run = read_telemetry_run(&state, agent.as_ref(), task_id).await?;
    let offer = get_telemetry_offer(&state, &telemetry_run).await?;
    let hold = CodeRunHold::read(&state, &telemetry_run.run).await?;
    let (limits, budget) = describe_limits(
        &hold.limits,
        hold.started_at,
        &hold.usage,
        hold.tool_calls,
        Utc::now().timestamp_millis(),
    );
    match offer {
        CodeAgentTelemetryOffer::Refused(reason) => Ok(Json(json!({
            "tools": [],
            "repository": Value::Null,
            "services": [],
            "reason": reason,
            "limits": limits,
            "budget": budget,
        }))),
        CodeAgentTelemetryOffer::Scoped(scope) => {
            let services: Vec<Value> = scope
                .services
                .iter()
                .map(|service| {
                    json!({
                        "id": service.id.to_string(),
                        "name": service.name,
                        "pathInRepository": service.path_in_repository,
                    })
                })
                .collect();
            Ok(Json(json!({
                "tools": code_agent_telemetry_tool_definitions(),
                "repository": scope.repository_full_name,
                "services": services,
                "reason": Value::Null,
                "limits": limits,
                "budget": budget,
            })))
        }
    }
}

async fn code_fix_run_telemetry_tool(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    client: AgentClient,
    raw: Bytes,
) -> Result<Json<Value>, AiError> {
    let body = match serde_json::from_slice::<Value>(&raw) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let agent = authenticate_ai_agent(&state, &client, &headers, Some(&body)).await?;
    let task_id = read_telemetry_task_id(Some(&body))?;
    let tool_name = body
        .get("toolName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| AiError::BadData("toolName is required".to_string()))?;

    let telemetry_run = read_telemetry_run(&state, agent.as_ref(), task_id).await?;
    let scope = match get_telemetry_offer(&state, &telemetry_run).await? {
        CodeAgentTelemetryOffer::Scoped(scope) => scope,
        CodeAgentTelemetryOffer::Refused(reason) => return Err(AiError::BadData(reason)),
    };

    if !is_code_agent_telemetry_tool(tool_name) {
        return Err(AiError::BadData(unknown_code_agent_telemetry_tool_message(
            tool_name,
        )));
    }

    let args = match body.get("arguments") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(map)) => map.clone(),
        Some(_) => {
            return Err(AiError::BadData(format!(
                "The arguments of {tool_name} must be a JSON object."
            )));
        }
    };

    // Validate arguments against scope BEFORE checking limits or reserving a call.
    let prepared =
        prepare_code_agent_telemetry_tool(tool_name, &args, &scope).map_err(AiError::BadData)?;

    let hold = CodeRunHold::read(&state, &telemetry_run.run).await?;
    let now_ms = Utc::now().timestamp_millis();
    if let Err(reason) = evaluate_tool_call(
        &hold.limits.run,
        hold.usage.completion_calls,
        hold.usage.tokens(),
        hold.tool_calls,
        now_ms,
        hold.limits.deadline_at_ms(hold.started_at),
    ) {
        return Err(AiError::BadData(reason));
    }

    let is_counted = state
        .pipeline_store
        .reserve_code_agent_tool_call(
            &telemetry_run.run.id,
            agent.as_ref().map(|a| a.id.as_str()),
            hold.limits.run.max_tool_calls,
        )
        .await?;
    if !is_counted {
        return Err(AiError::BadData(not_counted_refusal(
            hold.limits.run.max_tool_calls,
        )));
    }

    let stores = TelemetryToolStores {
        pool: state.pipeline_store.pg_pool().cloned(),
        db: state
            .telemetry_scope
            .as_ref()
            .map(|scope| Arc::clone(scope.db()))
            .or_else(|| state.pipeline_store.pg_service()),
        clickhouse: state.clickhouse_client.clone(),
    };
    let output: CodeAgentTelemetryToolOutput =
        match tokio::time::timeout(TELEMETRY_TOOL_TIMEOUT, prepared(stores)).await {
            Ok(Ok(result)) => result,
            Ok(Err(message)) => {
                tracing::error!(
                    tool = tool_name,
                    "Code agent telemetry tool {tool_name} failed: {message}"
                );
                CodeAgentTelemetryToolOutput {
                    text: failed_read_output(tool_name, &message),
                    row_count: 0,
                    citation_label: tool_name.to_string(),
                    is_truncated: false,
                }
            }
            Err(_) => {
                tracing::error!(
                    tool = tool_name,
                    "Code agent telemetry tool {tool_name} failed: the read timed out"
                );
                CodeAgentTelemetryToolOutput {
                    text: failed_read_output(tool_name, "the read timed out"),
                    row_count: 0,
                    citation_label: tool_name.to_string(),
                    is_truncated: false,
                }
            }
        };

    // A call proves the worker is alive, as a completion does.
    let _ = state
        .pipeline_store
        .touch_run_heartbeat(&telemetry_run.run.id, Utc::now())
        .await?;

    let (clipped, is_clipped) = clip_output(output.text);
    let (limits, budget) = describe_limits(
        &hold.limits,
        hold.started_at,
        &hold.usage,
        hold.tool_calls.saturating_add(1),
        Utc::now().timestamp_millis(),
    );

    Ok(Json(json!({
        "output": clipped,
        "rowCount": output.row_count,
        "citationLabel": output.citation_label,
        "isTruncated": output.is_truncated || is_clipped,
        "limits": limits,
        "budget": budget,
    })))
}

// --- Billing, Usage & Provider / External MCP Config handlers ---

async fn ai_recharge(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id =
        require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Billing)?;
    let amount_cents = body
        .get("amountUsdCents")
        .and_then(Value::as_i64)
        .filter(|&a| a > 0)
        .ok_or_else(|| AiError::BadData("positive amountUsdCents is required".to_string()))?;
    if let Some(ref live_billing) = state.live_billing {
        let project_uuid = Uuid::parse_str(project_id.trim())
            .map_err(|_| AiError::BadData("Invalid projectId".to_string()))?;
        let new_balance = live_billing
            .recharge_balance(project_uuid, (amount_cents as f64) / 100.0)
            .await?;
        return Ok(Json(json!({
            "billing": {
                "projectId": project_id,
                "balanceUsdCents": new_balance,
            }
        })));
    }
    let updated = state.billing.manual_recharge(&project_id, amount_cents)?;
    Ok(Json(json!({ "billing": updated })))
}

async fn ai_daily_usage(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<Json<Value>, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let project_id = require_authorized_project_id(&body, caller.as_ref(), PipelineAccess::Read)?;
    let snap = state.daily_usage.snapshot(&project_id, Utc::now());
    Ok(Json(json!({ "usage": snap })))
}

async fn llm_provider_global_llms(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
) -> Result<Json<Value>, AiError> {
    let _caller = authenticate_user(&state, &headers, None).await?;
    let list = state.pipeline_store.list_global_llms().await?;
    Ok(Json(json!({ "globalLlms": list })))
}

/// `POST /llm-provider/test` (Node's `LlmProviderAPI`): the provider named by `llmProviderId`,
/// loaded with its key once the caller may change it, asked for a tool call (then a plain
/// answer), then its Fast Model Name.
async fn llm_provider_test(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<axum::response::Response, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    provider_id_of(&body)?;
    let Some(store) = &state.llm_provider_store else {
        return Err(AiError::BadData(
            LLM_PROVIDER_TEST_NOT_FOUND_MESSAGE.to_string(),
        ));
    };
    let provider = provider_to_test(store.as_ref(), caller.as_ref(), &body).await?;
    // A provider the project added is called at the host its members chose: held back from a
    // trial without a card (`ou_db_pg::trial_features`). OneUptime's own provider is not.
    if let (Some(props), Some(owner)) = (caller.as_ref(), provider.project_id) {
        assert_may_use(
            state.trial_gate.as_ref(),
            Some(&owner.to_string()),
            TrialHeldBackFeature::LlmProviders,
            props,
        )
        .await?;
    }
    // The address is checked before anything is sent (as since #14325): a project's provider
    // may not reach a private, loopback or metadata address, and the model client checks it
    // again on the pinned connection.
    let config = provider_test_config(&provider)?;
    let endpoint = LLMClient::resolve_endpoint_url(&config)?;
    if let Err(refusal) = validate_ssrf_url(
        state.dns_lookup.as_ref(),
        &endpoint,
        config.is_global_provider,
        "LLM provider URL",
    )
    .await
    {
        // Refused before anything was sent: no exchange to show.
        return Ok(LlmProviderTestFailure::Failed {
            message: describe_test_failure(
                &LlmError::SsrfBlocked(refusal.to_string()),
                config.llm_type,
            ),
            exchanges: Vec::new(),
        }
        .into_response());
    }
    Ok(
        match test_llm_provider(state.llm_backend.as_ref(), &provider).await {
            Ok(answer) => Json(answer).into_response(),
            Err(failure) => failure.into_response(),
        },
    )
}

/// `POST /external-mcp-server/test` (Node's `ExternalMcpServerAPI`): the server named by
/// `externalMcpServerId`, once the caller may change it, connected to as an investigation
/// would connect to it, its tools listed; what the test found is answered and kept on its row.
async fn external_mcp_server_test(
    State(state): State<Arc<AiState>>,
    headers: HeaderMap,
    Json(body): Json<Map<String, Value>>,
) -> Result<axum::response::Response, AiError> {
    let caller = authenticate_user(&state, &headers, Some(&body)).await?;
    let store = state.external_mcp_store.as_deref();
    let server = external_mcp_server_to_test(store, caller.as_ref(), &body).await?;
    let Some(store) = store else {
        return Err(AiError::Internal(
            "No store of MCP servers is configured.".to_string(),
        ));
    };
    let mut settings = state.external_mcp_settings.clone();
    settings.egress.dns = Arc::clone(&state.dns_lookup);
    let check = match run_connection_check(store, &server, &settings).await {
        Ok(check) => check,
        // Settings OneUptime cannot read fail before the test, as Node's route hands them to
        // its error handler: an unexplained server error, the detail kept in the log.
        Err(failure) => {
            let wire = ou_base_api::router::route_error_answer(
                &ou_db_pg::DbError::Database(failure.message),
                None,
            );
            let status = axum::http::StatusCode::from_u16(wire.status)
                .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);
            return Ok((status, Json(Value::Object(wire.body))).into_response());
        }
    };
    record_connection(store, &server, &check).await;
    let answer = serde_json::to_value(&check)
        .map_err(|error| AiError::Internal(format!("The test could not be answered: {error}")))?;
    Ok(Json(answer).into_response())
}
