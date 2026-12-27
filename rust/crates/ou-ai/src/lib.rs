//! OneUptime AI Engine (`ou-ai`, Phase 6.5 / `#13750`):
//! - `llm`: 7 LLM providers (`OpenAI`, `AzureOpenAI`, `Anthropic`, `Groq`, `Mistral`, `Ollama`,
//!   `OpenAICompatible`), SSE `chat.completion.chunk` reassembly, reasoning stripping,
//!   per-endpoint `RequestAdaptation` learned from a provider's refusals, and DNS-pinned SSRF
//!   egress guard.
//! - `rejected_parameter`: Node's `RejectedRequestParameter`, the parameter a provider's words say
//!   a model refuses.
//! - `governance`: `Project.enableAi` kill switch, atomic billing & locked auto-recharge with 1h
//!   backoff, stable `LlmLog` feature ledger, UTC-midnight `AiDailyUsageCounter`,
//!   `AIAgentRunLimits`, `ToolOutputPager`, `AgentLoopDetector` (cyrb53) and `UntrustedText`.
//! - `redaction`: `ToolResultSerializer::redact`, Node's redaction rules in Node's order, and
//!   `redact_and_omit_embedded_data`, with the data embedded in the text left out around them.
//! - `prompt_text`: Node's `PromptText`: embedded files and long runs of base64 left out of what a
//!   model is given, each a note saying what it was, and a field held to its length.
//! - `external_mcp_tools`: an external MCP server's tools as its row keeps them, and whether
//!   OneUptime AI calls one without asking (Node's `ExternalMcpServerTool`).
//! - `feature_flags`: OpenTelemetry `feature_flag.*` cohorts - each flag's variants of each
//!   service compared from a window of telemetry (Node's `FeatureFlagCohortAnalyzer`), for the
//!   MCP tool and AI Insights alike.
//! - `first_responder`: whether OneUptime AI may respond first to a new incident or alert, and how
//!   long an on-call rule's page waits for it (Node's `AiFirstResponderEligibility`).
//! - `auto_remediation`: what follows a fix OneUptime AI proposes or makes, worked every minute by
//!   the background jobs: a fix its run left undone is settled, saying why.
//! - `activity_insights`: what OneUptime AI did about the incidents and alerts of a month, read
//!   as the insights of every AI Insights page (Node's `AiActivityInsightsBuilder`).
//! - `adaptive_autonomy`: how much OneUptime AI may do without asking, as its record earns it: a
//!   rule whose fixes stopped helping asks again, and a detector people keep dismissing is held
//!   to a higher bar (Node's `AdaptiveAutonomyEvaluator`).
//! - `agentic`: Reusable `AgenticStepRunner` with bounded 22-tool read-only observability toolbox,
//!   external read-only MCP tool dispatch, and JSON Schema structured output extraction + repair.
//! - `pipelines`: Axum HTTP router and domain services for Ask AI Chat, SRE Investigations,
//!   Postmortems & Notes, AI Insights & Exceptions, Auto-Remediation, Security AI, Code-Fix Server
//!   APIs, Billing/Usage, LLM Providers, and External MCP Servers, with their records in memory
//!   (not mounted: [`build_router`] serves the routes ported onto PostgreSQL).
//! - `production_review`: production reviews of pull requests, ported a piece at a time ahead
//!   of the reviews themselves: what a pull request changes, in the terms production can be
//!   asked about (Node's `ProductionReviewDiff`).
//! - `slo_budget`: what the SLOs of a change's services say about shipping it now - frozen, or
//!   burning fast - and whether the change is a fix a freeze lets through (Node's
//!   `SloBudgetPolicyCheck`), for the policy gateway and production reviews.
//! - `store`, `tokens`, `daily_limits`, `daily_usage`, `usage`, `billing`, `api`, `hooks`: the
//!   AI records on PostgreSQL over Node's tables (`Project`, `LlmProvider`, `LlmLog`), today's AI
//!   usage counted in Valkey under Node's keys, AI credits and Auto Recharge, the routes served
//!   over them, and the AI models' hooks.
//! - `command_switches`: whether a cluster's or a resource's own AI settings let OneUptime AI
//!   run a command there, asked each time one is queued for its agent.
//! - `import_query`: one query of an imported dashboard or alert rule converted to PromQL by
//!   OneUptime AI, its answer checked and sent back once (Node's `ImportQueryConversion`).
//! - `service`: one way for any crate to call a project's configured LLM provider, as Node's
//!   `AIService.executeWithLogging` does: [`ProjectLlm`], and [`AiService`] over the stores.

// The future of a conversation holds everything a tool may do, deeper than rustc looks unasked.
#![recursion_limit = "256"]

pub mod activity_insights;
pub mod adaptive_autonomy;
pub(crate) mod agent_command;
pub mod agentic;
pub mod ai_context;
pub mod ai_memory;
pub mod ai_rules;
pub mod analysis_metrics;
pub mod api;
pub mod ask_ai;
pub mod ask_ai_ratings;
pub mod auto_remediation;
pub mod billing;
pub mod change_code;
pub mod change_impact;
pub mod chat_ops;
pub mod closed_loop;
pub mod cloud_live_read;
pub mod code_changes;
pub mod code_connect;
pub mod code_fix;
pub mod code_host_commits;
pub mod code_reads;
pub mod code_task;
pub mod code_webhooks;
mod command_reach;
mod command_switches;
pub mod daily_limits;
pub mod daily_usage;
pub mod dashboard_record_pages;
pub mod data_security_actions;
pub mod docs_tool_reads;
pub(crate) mod evidence_for_viewer;
pub mod external_mcp;
pub mod external_mcp_tools;
pub mod feature_flags;
mod first_responder;
pub mod fix_rules;
pub mod governance;
pub mod hooks;
pub mod import_query;
mod incident_follow_up;
pub mod incidents_tool_reads;
pub mod insight_scan;
pub mod insight_triage;
pub mod insights_api;
pub mod investigation;
pub mod investigation_card;
pub(crate) mod investigation_cluster_access;
pub(crate) mod investigation_context;
mod investigation_coverage;
pub mod investigation_engine;
pub mod investigation_facts;
pub mod investigation_fix;
pub mod investigation_grading;
pub mod investigation_impact;
pub mod investigation_recording;
pub mod investigation_references;
pub mod investigation_report;
pub mod investigation_start;
pub mod investigation_thread;
mod judged_command;
pub mod labelled_answer_lines;
pub mod llm;
pub mod llm_connections;
pub mod llm_context_window;
pub mod llm_provider_choice;
pub mod meaning;
pub mod notifications;
pub mod owner_notices;
pub mod pipelines;
pub mod policy_gateway;
pub mod postmortem_memory;
pub mod production_review;
pub mod project_llm_backend;
pub mod prompt_text;
pub mod provider_exchanges;
pub mod provider_test;
pub mod read_widgets;
pub mod recent_changes;
mod record_actions;
pub mod redaction;
pub(crate) mod redaction_readings;
pub mod rejected_parameter;
pub mod remediation;
pub mod report_text;
mod root_cause_post;
pub mod run_attempts;
pub mod run_limits;
pub mod run_queue;
pub mod run_readers;
mod run_shared;
pub mod run_transcript;
pub mod security_case_runs;
pub mod service;
pub mod service_knowledge;
pub mod setup_actions;
pub mod shared_tool_reads;
pub mod slo_budget;
pub mod stack_frame_enricher;
pub mod store;
pub mod suspect_commits;
pub mod telemetry;
pub mod telemetry_ai;
pub mod telemetry_read_scope;
pub mod tokens;
mod tool_answers;
pub mod tool_frame;
pub mod tool_serialize;
pub mod toolbox;
pub mod unified_approval;
pub mod usage;
pub(crate) mod viewer;
mod workflow_draft;
mod workflow_reads;

use axum::response::{IntoResponse, Response};
use axum::Router;
use investigation_card::AiRunRefusal;
use ou_runtime::requests::{answer_error, failed_because};
use ou_wire::{ErrorField, ExceptionCode};
use serde_json::{Map, Value};
use std::sync::Arc;
use thiserror::Error;

/// The in-memory observability stand-in exists in test builds only (#14408).
#[cfg(any(test, feature = "testkit"))]
pub use agentic::InMemoryObservabilityExecutor;
pub use agentic::RunEnd;
pub use agentic::{
    build_observability_toolbox_definitions, build_observability_toolbox_instructions,
    build_structured_output_instructions, build_structured_output_repair_prompt,
    extract_json_from_text, format_schema_validation_errors, join_answer_continuation,
    join_answer_parts, parse_and_validate_structured_output, parse_output_json_schema,
    redact_structured_output_secrets, strip_json_comments_and_trailing_commas,
    validate_against_json_schema, AgenticStepRunRequest, AgenticStepRunResult, AgenticStepRunner,
    AgenticStepToolExecutionSummary, AgenticToolSource, AnswerPart, CancellationProbe,
    ExternalMcpToolExecutor, ExternalReadOnlyMcpTool, ExtractedJson, JsonExtractionMethod,
    JsonSchemaValidationError, LlmCompletionBackend, ObservabilityToolExecutor, ReadDetails,
    ResolvedTools, StructuredOutputFailure, StructuredOutputMatch, ToolCallInterruption,
    ToolExecutionOutcome, UnavailableObservabilityExecutor, AGENTIC_OBSERVABILITY_TOOL_NAMES,
    CALL_MCP_TOOL_WITH_APPROVAL_TOOL_NAME, CONTINUE_ANSWER_INSTRUCTION, DEFAULT_AGENTIC_MAX_STEPS,
    DEFAULT_AGENTIC_MAX_TOOL_CALLS, DEFAULT_SCHEMA_REPAIR_ATTEMPTS, MAX_AGENTIC_MAX_STEPS,
    MAX_ANSWER_CONTINUATIONS, MAX_OUTPUT_SCHEMA_BYTES, MAX_PATTERN_LENGTH, MAX_SCHEMA_DEPTH,
    MAX_SCHEMA_REPAIR_ATTEMPTS, MAX_TOOL_RESULT_CHARS, MAX_VALIDATION_DEPTH, MAX_VALIDATION_ERRORS,
    MIN_AGENTIC_MAX_STEPS, OBSERVABILITY_TOOLS_UNAVAILABLE_MESSAGE,
};
pub use daily_limits::{apply_ai_daily_limit_rules, coerce_numeric_column_value};
pub use first_responder::{
    ai_hold_time, records_opened_lately, FirstResponder, AI_HOLD_OUTAGE_RECORD_COUNT,
    AI_HOLD_OUTAGE_WINDOW_MINUTES,
};
pub use fix_rules::{
    apply_rules_to_new_record, decide_again_after_linking, decide_fixes_again,
    evaluate_rules_for_alert, evaluate_rules_for_incident, get_try_again_refusal,
    remediation_retry_lock_key, try_again_for_subject, RemediationTryAgainOutcome,
    RemediationTryAgainRefusal, RuleEvaluationOutcome, IN_FLIGHT_SUGGESTION_STATUSES,
    REMEDIATION_RETRY_LOCK_NAMESPACE, REMEDIATION_TRY_AGAIN_COOLDOWN_SECONDS,
};
pub use governance::{
    agent_loop_result_key, canonical_arguments, escape_untrusted_context, fingerprint_text,
    frame_memory_reference, frame_untrusted_tool_result, get_daily_usage_lanes,
    has_agent_truncation_marker, is_autonomous_ai_feature, quoted_untrusted_line, untrusted_line,
    AIAgentRunLimits, AIAgentRunUsage, AIBillingService, AIRunLane, AIRunStopDecision,
    AIRunStopReason, AIRunTimeLimitSource, AgentLoopDetector, AgentLoopToolCall, AgentLoopVerdict,
    AiDailyUsageCounter, AiDailyUsageLane, AiDayUsageSnapshot, AiRunLimitSettings,
    AlwaysSucceedCharger, AutoRechargeCharger, DailyUsageLimits, GovernanceError, LlmLogEntry,
    LlmLogStatus, LlmLogStore, PagedToolOutput, ProjectBillingState, ToolOutputPage,
    ToolOutputPager, AI_ALERT_INVESTIGATION_FEATURE, AI_AUTO_RECHARGE_FAILED_MESSAGE,
    AI_BALANCE_INSUFFICIENT_MESSAGE, AI_CODE_FIX_FEATURE, AI_CONFIDENCE_CLASSIFICATION_FEATURE,
    AI_DATA_SECURITY_AUDIT_EVIDENCE_FEATURE, AI_DATA_SECURITY_DATA_TYPE_DESCRIBE_FEATURE,
    AI_DATA_SECURITY_DATA_TYPE_DRAFT_FEATURE, AI_DATA_SECURITY_EXPOSURE_ASSESSMENT_FEATURE,
    AI_DATA_SECURITY_EXPOSURE_ASSESSMENT_REQUEST_FEATURE,
    AI_DATA_SECURITY_FIELD_SUGGESTION_FEATURE, AI_DATA_SECURITY_FINDING_VERDICTS_FEATURE,
    AI_DATA_SECURITY_IMPACT_ASSESSMENT_FEATURE, AI_DATA_SECURITY_ISSUE_ANALYSIS_FEATURE,
    AI_DATA_SECURITY_ISSUE_GROUP_NAME_FEATURE, AI_DATA_SECURITY_PULL_REQUEST_REVIEW_FEATURE,
    AI_DATA_SECURITY_RECORD_DRAFT_FEATURE, AI_DATA_SECURITY_RECORD_DRAFT_REQUEST_FEATURE,
    AI_DATA_SECURITY_SCRUB_RULES_FEATURE, AI_DATA_SECURITY_STORE_OWNERS_FEATURE,
    AI_DETECTION_RULE_DRAFT_FEATURE, AI_DISABLED_MESSAGE, AI_INCIDENT_CALL_SUMMARY_FEATURE,
    AI_INCIDENT_INVESTIGATION_FEATURE, AI_INSIGHT_TRIAGE_FEATURE, AI_INVESTIGATION_GRADING_FEATURE,
    AI_INVESTIGATION_TLDR_FEATURE, AI_PRODUCTION_REVIEW_FEATURE, AI_REMEDIATION_EXECUTION_FEATURE,
    AI_REMEDIATION_PLANNING_FEATURE, AI_SECURITY_CASE_TRIAGE_FEATURE,
    ALERT_AI_INVESTIGATION_LIMITS_LOCATION, AUTONOMOUS_AI_FEATURES,
    AUTO_RECHARGE_FAILURE_BACKOFF_SECS, CHAT_APP_ANSWER_TIME_LIMIT_IN_MINUTES,
    DEFAULT_AI_RUN_TIME_LIMIT_IN_MINUTES, INCIDENT_AI_INVESTIGATION_LIMITS_LOCATION,
    LEGACY_AUTONOMOUS_AI_FEATURES, MAX_STORED_TOOL_OUTPUT_CHARS, MAX_TOOL_OUTPUT_READ_CHARS,
    NO_PROGRESS_ROUNDS_BEFORE_NUDGE, NO_PROGRESS_ROUNDS_BEFORE_STOP,
    PROJECT_AI_RUN_LIMITS_LOCATION, READ_TOOL_OUTPUT_TOOL_NAME, REPEATED_FAILURE_LIMIT,
    RUNBOOK_AI_STEP_FEATURE, TOOL_OUTPUT_PAGE_CHARS, WORKFLOW_AI_FEATURE,
};
pub use hooks::ProjectAiDailyLimitsHooks;
pub use incident_follow_up::check_incidents_again;
pub use investigation::{
    execute_queued_ai_run, release_first_responder_holds_in_pg,
    release_first_responder_holds_in_pg_with_feed, resolve_project_llm_provider_config,
    run_agentic_investigation, ExecutedInvestigationResult, InvestigationServices,
    InvestigationToRun, QueuedRunServices, AI_HOLD_PAGE_NOW_PRESSED,
};
pub use investigation_recording::{
    compress_recording, get_for_run as get_investigation_recording, inflate_recording,
    is_run_recorded, is_valid_recording, save_for_run as save_investigation_recording,
    InvestigationRecordedToolCall, InvestigationRecordedToolDefinition, InvestigationRecorder,
    InvestigationRecording, InvestigationRecordingInputs, InvestigationRecordingRunLimits,
    RecordedToolOutcome, INVESTIGATION_RECORDING_MAX_ARGUMENT_CHARACTERS,
    INVESTIGATION_RECORDING_MAX_RESULT_CHARACTERS, INVESTIGATION_RECORDING_MAX_TOOL_CALLS,
    INVESTIGATION_RECORDING_MAX_TOTAL_CHARACTERS, INVESTIGATION_RECORDING_RETENTION_IN_DAYS,
    INVESTIGATION_RECORDING_VERSION, MAX_INFLATED_RECORDING_BYTES, RECORDING_BROTLI_QUALITY,
};
pub use investigation_start::{
    catch_up_after_daily_limit, end_rule_waits, follow_changed_record, take_back_failed_start,
    trigger_investigation_on_create, InvestigationStarter, InvestigationTriggerOutcome,
};
pub use llm::{
    anthropic_adaptation_for_error, azure_endpoint_uses_v1_api, build_llm_ssrf_policy,
    build_llm_ssrf_policy_for_deployment, build_openai_compatible_models_url,
    build_provider_request_body, describe_anthropic_failure, describe_azure_openai_failure,
    describe_context_window_overflow, describe_empty_model_name_models_list_hint,
    describe_provider_http_error, describe_provider_http_error_with_hint,
    describe_transport_failure, format_answer_too_large_error, format_egress_refusal,
    format_provider_transport_error, format_response_size, get_first_listed_model,
    is_retryable_status, parse_provider_response, parse_tool_arguments, provider_error_text,
    request_adaptation_for_error, response_too_large_message, retry_deadline, retry_delay,
    scrub_internal_addresses, AnthropicPromptCache, AttemptedTokenLimitParams, DnsLookup,
    LLMClient, LLMCompletionRequest, LLMCompletionResponse, LLMMessage, LLMProviderConfig,
    LLMReplyReasoning, LLMStreamedAnswer, LLMStreamedAnswerReading, LLMToolCall, LLMToolDefinition,
    LLMUsage, LlmError, LlmType, MessageRole, ModelReasoning, ModelReasoningReading,
    RequestAdaptation, RequestAdaptationCache, RetryClock, StaticDnsLookup, StopReason,
    SystemDnsLookup, SystemRetryClock, TokenLimitParam, ADAPTATION_CACHE_TTL,
    CONTEXT_WINDOW_OVERFLOW_ERROR, DEFAULT_REQUEST_ATTEMPTS, DEFAULT_RETRY_DEADLINE,
    DROPPABLE_UNSUPPORTED_PARAMETERS, INTERACTIVE_AI_GENERATION_TIMEOUT_MS,
    LLM_PROVIDER_DEFAULT_TIMEOUT_SECS, LLM_PROVIDER_MAX_ANSWER_BYTES,
    LLM_PROVIDER_MAX_MODELS_LIST_BYTES, MAX_ADAPTATION_CACHE_ENTRIES,
    MAX_ANTHROPIC_CACHE_BREAKPOINTS, MAX_PROVIDER_TIMEOUT_SECS, MAX_REQUEST_ADAPTATION_ATTEMPTS,
    MAX_RETRY_BACKOFF, MAX_STREAMED_TOOL_CALLS, MIN_PROVIDER_TIMEOUT_SECS,
    OLLAMA_DEFAULT_TIMEOUT_SECS, RECOMMENDED_OLLAMA_NUM_CTX, THINKING_ROOM_TOKENS,
};
pub use notifications::{
    billing_failure_notice_throttle_key, cloud_marketplace_display_name, escape_html,
    format_reset_timestamp_utc, AiAutoRechargeFailedOwnerNotice, AiBalanceRechargeOwnerNotice,
    AiCreditsUsedUpNoticeOutcome, AiCreditsUsedUpOwnerNotice, AiNotificationSender,
    DailyLimitNoticeTracker, HttpOperatorSlackSender, NoopAiNotificationSender,
    OperatorSlackMessage, OperatorSlackNotice, OwnerEmailMessage, ProjectAiDailyLimitNoticeOutcome,
    ProjectAiDailyLimitOwnerNotice, RecordingAiNotificationSender, AI_CREDIT_RECHARGE_FAILED_KIND,
    BILLING_FAILURE_NOTICE_NAMESPACE, BILLING_FAILURE_NOTICE_WINDOW,
    PROJECT_AI_AUTO_RECHARGE_COULD_NOT_ADD_OWNER_SENTENCE, PROJECT_AI_BALANCE_OWNER_SENTENCE,
    PROJECT_AI_CREDITS_SETTINGS_PAGE, PROJECT_AI_CREDITS_SETTINGS_PATH,
    PROJECT_AI_CREDITS_USED_UP_OWNER_FREQUENCY_SENTENCE, PROJECT_AI_CREDITS_USED_UP_OWNER_SENTENCE,
    PROJECT_AI_DAILY_LIMITS_SETTINGS_PATH, PROJECT_AI_DAILY_LIMIT_OWNER_FREQUENCY_SENTENCE,
};
/// The OneUptime GitHub App, as this server opens code fixes' pull requests and posts AI
/// reviews as it ([`AiState::with_github_app`]).
pub use ou_code_host::github::app::GitHubApp;
pub use pipelines::{
    build_app_pipelines_router, AiState, AutoMergeDecision, AutoMergeEligibilityGate,
    ClosedLoopEventNotification, ClosedLoopEventPublisher, CodeFixTaskRecord, ConfidenceLevel,
    ConfidenceSignal, GlobalLlmEntry, InvestigationRecord, InvestigationSubjectLock,
    InvestigationTldr, LiveAiBillingCharger, OpenPullRequestCap, OpenPullRequestCapDecision,
    RemediationHandoff, RemediationHandoffState, SecurityCaseAiRecord,
};
pub use project_llm_backend::{ProjectLlmBackend, ProjectLlmCallContext};
pub use record_actions::playbook_steps_in_words;
pub use redaction::{RedactionOptions, RedactionResult, ToolResultSerializer};
pub use remediation::{
    approve_and_execute_suggestion_pg, command_plan_is_risky, compute_approval_step,
    compute_remediation_plan_fingerprint, determine_approvals_needed, enqueue_ou_job,
    is_valid_plan_fingerprint, post_remediation_feed, start_runbook_execution_in_pg,
    ApproveSuggestionOutcome, ALREADY_APPROVED_FIRST_MESSAGE,
    MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR, MAX_SUGGESTIONS_PER_SUBJECT, PLAN_CHANGED_MESSAGE,
    REMEDIATION_PLAN_FINGERPRINT_LENGTH,
};
pub use run_limits::{run_limits_settings_url, AiRunLimitsSource, PgAiRunLimitsReader};
pub use run_queue::{
    process_queued_runs, queued_run_must_wait, settle_stale_runs, QueuedAiRun, QueueingSkip,
};
pub use run_shared::RunShared;
pub use service::{AiLogRequest, AiLogResponse, AiService, ProjectLlm, ProjectLlmRelay};
#[cfg(any(test, feature = "testkit"))]
pub use store::InMemoryAiPipelinesStore;
pub use store::{
    AiAgentRecord, AiInsightAction, AiInsightHighlightRow, AiInsightRecord, AiPipelineStore,
    AiRunEventRecord, AiRunRecord, AiRunUpdate, AppendRunEventInput, ApprovalDecisionInput,
    ApprovalDecisionRecord, AutoRemediationDecisionRecord, AutoRemediationSuggestionRecord,
    AutoRemediationSuggestionUpdate, BeginInvestigationInput, CodeFixAgentSource,
    CodeFixExceptionDetails, CodeFixRepositoryRecord, CompleteInvestigationInput,
    ConversationMessageRecord, ConversationRecord, CreateConversationMessageInput,
    PgAiPipelinesStore, PullRequestRecord, SecurityCaseAiActionRecord, SecurityCaseEvidenceRecord,
    UpsertConversationInput,
};
pub use telemetry::{
    build_gen_ai_metric_record, cut_text, normalize_metric_model, normalize_metric_token_counts,
    GenAiAttributes, GenAiMessage, GenAiMetricOutcome, GenAiMetricRecord, GenAiPart,
    GenAiRequestAttributesInput, GenAiResponseAttributesInput, GenAiTelemetrySink, GenAiTextPart,
    GenAiToolCallPart, GenAiToolCallResponsePart, InMemoryGenAiTelemetrySink, LlmCallContentLimits,
    LlmCallTelemetry, RecordedOperationDuration, RecordedTokenUsage, TelemetryAttributeValue,
    TracingGenAiTelemetrySink, CAPTURE_MESSAGE_CONTENT_ENV_VAR, LLM_CALL_CONTENT_LIMITS,
    MAX_GEN_AI_METRIC_MODEL_LENGTH,
};
pub use telemetry_read_scope::{TelemetryReadScopes, TelemetryScope};
pub use toolbox::{
    build_all_tool_metadata, build_full_toolbox_definitions, enqueue_kubectl_job,
    enqueue_resource_command_job, test_resource_ai_access, AiToolMetadata, ClickHouseQueryClient,
    EnqueueKubectlJobRequest, EnqueueResourceCommandJobRequest, EnqueuedAgentJob,
    HttpClickHouseQueryClient, PgClickHouseToolExecutor, ProjectScopedToolExecutor,
    ResourceAiAccessTestResult, ToolCallerContext, ALL_AI_READ_TOOL_NAMES, ALL_AI_WRITE_TOOL_NAMES,
    RUN_ONLY_AI_TOOL_NAMES, TOOL_EXECUTION_TIMEOUT,
};

/// Wire-compliant HTTP error type for `ou-ai` routes.
#[derive(Debug, Error)]
pub enum AiError {
    /// HTTP 400 Bad Data.
    #[error("{0}")]
    BadData(String),
    /// HTTP 400 Bad Data, with the code the Dashboard words it by in the reader's language.
    #[error("{}", .0.message)]
    Refused(AiRunRefusal),
    /// HTTP 401 Not Authenticated.
    #[error("{0}")]
    Unauthorized(String),
    /// HTTP 402 Payment Required.
    #[error("{0}")]
    PaymentRequired(String),
    /// HTTP 403 Forbidden: switched off on this server, or barred by a rule.
    #[error("{0}")]
    Forbidden(String),
    /// HTTP 406: the project asks for single sign-on, and the person signed in another way.
    #[error("{0}")]
    SsoRequired(String),
    /// HTTP 422 Not Authorized: the person, the API key or the connection may not do it.
    #[error("{0}")]
    NotAuthorized(String),
    /// HTTP 404 Not Found.
    #[error("{0}")]
    NotFound(String),
    /// HTTP 409 Conflict.
    #[error("{0}")]
    Conflict(String),
    /// HTTP 429 Too Many Requests.
    #[error("{0}")]
    TooManyRequests(String),
    /// HTTP 429 Too Many Requests, with when to try again in `Retry-After`.
    #[error("{message}")]
    TooManyRequestsRetryAfter {
        /// What the caller is told.
        message: String,
        /// Seconds until the caller may try again (`>= 1`).
        retry_after_seconds: u64,
    },
    /// HTTP 500 Internal Server Error, in a developer's words: the answer says that nothing
    /// explains it, and the log says why.
    #[error("{0}")]
    Internal(String),
    /// HTTP 500 Internal Server Error, in words meant for the person.
    #[error("{0}")]
    Failed(String),
    /// HTTP 503 Service Unavailable.
    #[error("{0}")]
    ServiceUnavailable(String),
    /// HTTP 504: the database stopped a read at its time limit.
    #[error("{0}")]
    QueryTimeout(String),
}

impl AiError {
    /// Maps this error to OneUptime's exact `ExceptionCode`.
    pub const fn exception_code(&self) -> ExceptionCode {
        match self {
            Self::BadData(_) | Self::Refused(_) => ExceptionCode::BadDataException,
            Self::Unauthorized(_) => ExceptionCode::NotAuthenticatedException,
            Self::PaymentRequired(_) => ExceptionCode::PaymentRequiredException,
            Self::Forbidden(_) => ExceptionCode::ForbiddenException,
            Self::SsoRequired(_) => ExceptionCode::SsoAuthorizationException,
            Self::NotAuthorized(_) => ExceptionCode::NotAuthorizedException,
            Self::NotFound(_) => ExceptionCode::NotFoundException,
            Self::Conflict(_) => ExceptionCode::ConflictException,
            Self::TooManyRequests(_) | Self::TooManyRequestsRetryAfter { .. } => {
                ExceptionCode::TooManyRequestsException
            }
            Self::Internal(_) | Self::Failed(_) => ExceptionCode::ServerException,
            Self::ServiceUnavailable(_) => ExceptionCode::ServiceUnavailableException,
            Self::QueryTimeout(_) => ExceptionCode::QueryTimeoutException,
        }
    }

    /// The error's answer, with `details` beside its message.
    pub(crate) fn answer_with(&self, details: Option<&Map<String, Value>>) -> Response {
        let message = match self {
            Self::Internal(why) => {
                failed_because(why);
                String::new()
            }
            told => told.to_string(),
        };
        let retry_after = match self {
            Self::TooManyRequestsRetryAfter {
                retry_after_seconds,
                ..
            } => Some((*retry_after_seconds).max(1)),
            _ => None,
        };
        let coded = match self {
            Self::Refused(refusal) => Some(refusal.details()),
            _ => None,
        };
        let details = coded.as_ref().or(details);
        let code = self.exception_code();
        answer_error(code, &message, ErrorField::Message, details, retry_after)
    }
}

impl From<GovernanceError> for AiError {
    fn from(err: GovernanceError) -> Self {
        match err {
            GovernanceError::AiDisabled => Self::BadData(AI_DISABLED_MESSAGE.to_string()),
            GovernanceError::InsufficientBalance(m) => Self::PaymentRequired(m),
            GovernanceError::DailyLimitExceeded { .. } => Self::TooManyRequests(err.to_string()),
            GovernanceError::ProjectNotFound(m) => Self::NotFound(m),
            GovernanceError::RechargePaymentFailed(m) => Self::PaymentRequired(m),
        }
    }
}

impl From<LlmError> for AiError {
    fn from(err: LlmError) -> Self {
        match err {
            LlmError::InvalidConfig(m)
            | LlmError::SsrfBlocked(m)
            | LlmError::Unanswered(m)
            | LlmError::ProviderHttp { message: m, .. } => Self::BadData(m),
            // Node's `APIException`: why the provider gave nothing is the person's to read.
            other => Self::Failed(other.to_string()),
        }
    }
}

impl From<ou_db_pg::DbError> for AiError {
    fn from(err: ou_db_pg::DbError) -> Self {
        match err {
            ou_db_pg::DbError::BadData(m) => Self::BadData(m),
            ou_db_pg::DbError::ReauthenticationRequired { message, .. }
            | ou_db_pg::DbError::NameTaken { message, .. }
            | ou_db_pg::DbError::ValueTaken { message, .. } => Self::BadData(message),
            ou_db_pg::DbError::PaymentRequired(m) => Self::PaymentRequired(m),
            ou_db_pg::DbError::NotAuthenticated(m) => Self::Unauthorized(m),
            ou_db_pg::DbError::Forbidden(m) => Self::Forbidden(m),
            ou_db_pg::DbError::SsoRequired(m) => Self::SsoRequired(m),
            ou_db_pg::DbError::NotAuthorized(m) => Self::NotAuthorized(m),
            ou_db_pg::DbError::NotFound(m) | ou_db_pg::DbError::TenantNotFound(m) => {
                Self::NotFound(m)
            }
            ou_db_pg::DbError::Conflict(m) => Self::Conflict(m),
            ou_db_pg::DbError::TooManyRequestsWithRetryAfter {
                message,
                retry_after_secs,
            } => Self::TooManyRequestsRetryAfter {
                message,
                retry_after_seconds: retry_after_secs,
            },
            ou_db_pg::DbError::TooManyRequests(m) => Self::TooManyRequests(m),
            ou_db_pg::DbError::Database(m) => Self::Internal(m),
            ou_db_pg::DbError::Failed(m) => Self::Failed(m),
            ou_db_pg::DbError::ServiceUnavailable(m) => Self::ServiceUnavailable(m),
            ou_db_pg::DbError::QueryTimeout(m) => Self::QueryTimeout(m),
        }
    }
}

impl IntoResponse for AiError {
    fn into_response(self) -> Response {
        self.answer_with(None)
    }
}

/// The AI routes served on PostgreSQL (see [`api`]): `/ai/daily-usage`, `/ai/recharge`,
/// `/ai/auto-recharge-state`, `/llm-provider/global-llms` and `/ai-chat/providers`, with
/// investigation rules' retired route (410 Gone).
///
/// The remaining AI pipeline routes (Ask AI chat, investigations, insights, auto-remediation,
/// security AI, code-fix server APIs, LLM provider & external MCP tests) are mounted via
/// [`pipelines::build_app_pipelines_router`] backed by [`PgAiPipelinesStore`].
pub fn build_router(state: Arc<api::AiApiState>) -> Router {
    api::build_ai_api_router(state)
}

#[cfg(test)]
#[path = "public_p0_and_zero_coverage_tests.rs"]
mod public_p0_and_zero_coverage_tests;

#[cfg(test)]
#[path = "public_p0_routes_tests.rs"]
mod public_p0_routes_tests;

#[cfg(test)]
#[path = "tool_schemas_tests.rs"]
mod tool_schemas_tests;
