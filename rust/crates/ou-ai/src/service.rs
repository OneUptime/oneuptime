//! One way for any crate to call a project's configured LLM provider: Node's
//! `AIService.executeWithLogging`. Every AI call of a project goes through it, so what it holds
//! to holds for callers that do not exist yet: the project's AI kill switch, the provider (the
//! project's, or the one the caller chose), its AI credits and its own daily limits, the
//! autonomous lanes' budgets, an AI Log of every call it refused, that failed or that answered,
//! and the charge for a billed one.
//!
//! [`ProjectLlm`] is what other crates take; [`AiService`] is it over the stores.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::http::StatusCode;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use ou_runtime::job_time;
use ou_runtime::own_telemetry::{note_failure, note_success};
use ou_runtime::StartupGate;
use ou_telemetry::exception::sha256_hex;
use parking_lot::RwLock;
use tracing::Instrument;
use uuid::Uuid;

use crate::agentic::LlmCompletionBackend;
use crate::billing::{auto_recharge_settings, AiBilling, AutoRechargeState};
use crate::daily_limits::ProjectAiDailyLimit;
use crate::daily_usage::AiDailyUsageCall;
use crate::governance::{get_daily_usage_lanes, is_autonomous_ai_feature, AI_DISABLED_MESSAGE};
use crate::llm::{
    js_substring, LLMCompletionRequest, LLMCompletionResponse, LLMMessage, LLMProviderConfig,
    LLMReplyReasoning, LLMToolCall, LLMToolDefinition, LLMUsage, LlmError, LlmType, StopReason,
};
use crate::llm_connections::error::redact;
use crate::llm_provider_choice::{
    decide_llm_provider, LlmProviderCandidate, LlmProviderFallbackReason, LlmProviderOptions,
    RuleLlmProviderChoice,
};
use crate::notifications::{AiCreditsUsedUpOwnerNotice, DailyLimitNoticeTracker};
use crate::prompt_text::omit_embedded_data_from_messages;
use crate::run_attempts::{classify_failure, FailureKind};
use crate::run_queue::{
    QueueingSkip, BUDGET_CHECK_FAILED, BUDGET_CHECK_FAILED_REASON, DAILY_BUDGET_EXHAUSTED,
    INSUFFICIENT_AI_BALANCE, PROJECT_DAILY_LIMIT_REACHED, PROVIDER_MISSING,
};
use crate::store::{
    is_provider_usable_by, is_unowned_global_provider, provider_for_chat, provider_for_project,
    usable_provider, AiLogStore, LlmLogRecord, LlmLogStatus, LlmProviderRecord, LlmProviderStore,
    ProjectAiRow, ProjectAiStore,
};
use crate::telemetry::{
    build_gen_ai_metric_record, span_of_call, GenAiMetricOutcome, GenAiRequestAttributesInput,
    GenAiResponseAttributesInput, GenAiTelemetrySink, LlmCallTelemetry, TracingGenAiTelemetrySink,
};
use crate::tokens::{count, AiTokenUsageSum};
use crate::usage::{
    is_billed_on, project_daily_limit_message, record_ai_token_limit_run_error, AiUsage,
    AlreadyRead, ProjectAiDailyLimitStatus, RecordAiTokenLimitKind, BOTH_SUBJECTS_MESSAGE,
};

/// A call for a project there is no row of (`assertProjectAIEnabledOnRow`).
pub const PROJECT_NOT_FOUND_MESSAGE: &str = "Project not found.";

/// A call for a project with no LLM provider to ask: a 400.
pub const NO_LLM_PROVIDER_MESSAGE: &str = "No LLM provider configured for this project. Please configure an LLM provider in Project Settings > AI > LLM Providers.";

/// An AI step whose pinned provider is gone (`AIStepExecutor.ts`): it runs with nobody watching, so
/// nobody would see that another provider answered, and the pin may be there to keep the data from
/// every other one.
pub const PINNED_LLM_PROVIDER_GONE_MESSAGE: &str = "The LLM provider pinned on this AI step is no longer available to this project. Edit the step to pick a different provider, or clear the selection to use the project default.";

/// A call on a provider whose type is not set.
pub const LLM_PROVIDER_TYPE_NOT_CONFIGURED_MESSAGE: &str =
    "LLM provider type is not configured properly.";

/// A billed call once the project's AI credits are used up, said to whoever asked
/// (`PROJECT_AI_CREDITS_USED_UP_MESSAGE`): who can add credits, and where.
pub const PROJECT_AI_CREDITS_USED_UP_MESSAGE: &str = "This project's AI credits are used up. A Project Owner or someone with Manage Billing can add AI credits in Project Settings → AI → AI Credits.";

/// What an AI Log holds in place of a preview, for a call that keeps none
/// (`LLM_LOG_PREVIEW_NOT_KEPT`).
pub const LLM_LOG_PREVIEW_NOT_KEPT: &str =
    "[Redacted — this content is private to the requesting user]";

/// What an AI Log holds in place of a provider's error it may not show
/// (`LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS`).
pub const LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS: &str = "The LLM provider request failed. Review the provider under Project Settings → AI → LLM Providers, then try again.";

/// What a person does about a provider that failed.
const REVIEW_THE_PROVIDER: &str =
    "Review the provider under Project Settings → AI → LLM Providers, then try again.";

pub use crate::llm::CONTEXT_WINDOW_OVERFLOW_ERROR;

/// The temperature of a call that names none.
pub const DEFAULT_TEMPERATURE: f64 = 0.7;

/// How long the answer of a call is still waited for once the server began to stop, where the call
/// is given up then. A second call may follow it, and what they are for has to be done in time.
const LAST_WAIT_AT_SHUTDOWN: Duration = Duration::from_secs(10);

/// Why such a call has no answer.
const STOPPED_BEFORE_THE_ANSWER: &str =
    "OneUptime was stopping, and the model had not answered yet.";

/// The hex characters of a prompt cache key (`PROMPT_CACHE_KEY_LENGTH`): 128 bits.
pub const PROMPT_CACHE_KEY_LENGTH: usize = 32;

/// How much of the prompt an AI Log keeps.
const REQUEST_PROMPT_PREVIEW_LENGTH: usize = 5000;

/// How much of the answer it keeps.
const RESPONSE_PREVIEW_LENGTH: usize = 2000;

/// How much of why a call did not answer it keeps: `statusMessage` holds 500.
const STATUS_MESSAGE_LENGTH: usize = 490;

/// The longest model name it keeps (`ColumnLength.ShortText`).
const MODEL_NAME_LENGTH: usize = 100;

/// One AI call (`AILogRequest`). [`AiLogRequest::new`] gives Node's defaults; set the rest on
/// what it returns.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct AiLogRequest {
    /// The project the call is for.
    pub project_id: Uuid,
    /// Who asked.
    pub user_id: Option<Uuid>,
    /// What asks (`feature`, an AI Log's label: "Incident Postmortem", "Incident Note").
    pub feature: String,
    /// The incident it is about.
    pub incident_id: Option<Uuid>,
    /// The alert it is about; never with an incident.
    pub alert_id: Option<Uuid>,
    /// The scheduled maintenance it is about.
    pub scheduled_maintenance_id: Option<Uuid>,
    /// The AI run it is part of.
    pub ai_run_id: Option<Uuid>,
    /// The provider to use, when the project may use it, in place of the project's own.
    pub llm_provider_id: Option<Uuid>,
    /// It is pinned: the call goes to it or to nobody ([`PINNED_LLM_PROVIDER_GONE_MESSAGE`]).
    pub is_llm_provider_pinned: bool,
    /// What the model is sent.
    pub messages: Vec<LLMMessage>,
    /// The tools it may call.
    pub tools: Option<Vec<LLMToolDefinition>>,
    /// The most it may answer.
    pub max_tokens: Option<u32>,
    /// Its temperature; [`DEFAULT_TEMPERATURE`] when none.
    pub temperature: Option<f64>,
    /// How long each attempt may take, whatever the provider's Response Timeout is: for a call
    /// that somebody waits for, or that has to end in time for something else.
    pub request_timeout_in_ms: Option<u64>,
    /// How long each attempt of a call that nobody waits for may take on a provider that has no
    /// Response Timeout. One that has gives the call that.
    pub default_timeout_in_ms: Option<u64>,
    /// The call is given up soon after the server began to stop: for an answer that what the
    /// server still has to finish can do without, such as the summary of a report.
    pub is_given_up_at_shutdown: bool,
    /// How many times a failed attempt is made again (a workflow makes none).
    pub request_retries: Option<u32>,
    /// The caller's inputs and bounds win over the provider's Additional Parameters.
    pub protect_request_parameters: bool,
    /// The provider's words may be kept and passed on (`storeErrorDetails !== false`): when
    /// not, a failure is said in OneUptime's words only.
    pub store_error_details: bool,
    /// The caller keeps the error where others read it, as a run keeps why it failed: it is told
    /// what the AI Log says of a failure, never the provider's whole answer.
    pub is_error_kept: bool,
    /// The AI Log may keep the start of the prompt and the answer
    /// (`storeContentPreviews !== false`): not for what only some of the project may read.
    pub store_content_previews: bool,
    /// The messages go exactly as given, embedded files included: only the coding agent's.
    pub keep_embedded_data: bool,
    /// A short, bounded call, run on the provider's Fast Model Name when it has one.
    pub use_fast_model: bool,
    /// Conversation identifier (`conversationId`), recorded as `gen_ai.conversation.id` (falls
    /// back to `ai_run_id` when unset).
    pub conversation_id: Option<String>,
    /// Override whether prompt and response content may be recorded in OpenTelemetry span
    /// attributes (`recordContentInTelemetry`): `Some(false)` suppresses recording even when
    /// `OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT` is enabled.
    pub record_content_in_telemetry: Option<bool>,
}

impl AiLogRequest {
    /// A call of `feature` for `project_id` sending `messages`, everything else as Node leaves
    /// it unset: the provider's words and the previews kept, embedded files left out.
    pub fn new(project_id: Uuid, feature: impl Into<String>, messages: Vec<LLMMessage>) -> Self {
        Self {
            project_id,
            user_id: None,
            feature: feature.into(),
            incident_id: None,
            alert_id: None,
            scheduled_maintenance_id: None,
            ai_run_id: None,
            llm_provider_id: None,
            is_llm_provider_pinned: false,
            messages,
            tools: None,
            max_tokens: None,
            temperature: None,
            request_timeout_in_ms: None,
            default_timeout_in_ms: None,
            is_given_up_at_shutdown: false,
            request_retries: None,
            protect_request_parameters: false,
            store_error_details: true,
            is_error_kept: false,
            store_content_previews: true,
            keep_embedded_data: false,
            use_fast_model: false,
            conversation_id: None,
            record_content_in_telemetry: None,
        }
    }

    /// How long each attempt may take on `provider`: the call's own time, else the provider's
    /// Response Timeout, else the call's default, else that of the provider's type.
    fn attempt_timeout(&self, provider: &LLMProviderConfig) -> Duration {
        let given = match (self.request_timeout_in_ms, provider.response_timeout()) {
            (None, None) => self.default_timeout_in_ms,
            (own, _) => own,
        };
        provider.effective_timeout(given)
    }

    /// How many seconds each attempt may take on a provider with this Response Timeout.
    #[cfg(any(test, feature = "testkit"))]
    pub fn seconds_on(&self, response_timeout: Option<u64>) -> u64 {
        let provider = LLMProviderConfig {
            request_timeout_in_seconds: response_timeout,
            ..crate::ProjectLlmBackend::request_provider_config()
        };
        self.attempt_timeout(&provider).as_secs()
    }
}

/// What a call answered (`AILogResponse`).
#[derive(Debug, Clone)]
pub struct AiLogResponse {
    /// The answer, without the model's reasoning.
    pub content: String,
    /// The tools it called.
    pub tool_calls: Option<Vec<LLMToolCall>>,
    /// Why it stopped: `Length` is an answer cut at the cap.
    pub stop_reason: Option<StopReason>,
    /// Its reasoning, when the reply carried it.
    pub reasoning: Option<LLMReplyReasoning>,
    /// The id of the AI Log the call wrote.
    pub llm_log_id: Uuid,
    /// That AI Log (`llmLog`): its tokens, cost, provider and model.
    pub llm_log: LlmLogRecord,
}

/// A project's configured LLM provider, as every AI call of the project reaches it
/// (`AIService`).
#[async_trait]
pub trait ProjectLlm: Send + Sync + fmt::Debug {
    /// Refuses a project with AI switched off, or no project, and nothing else
    /// (`assertProjectAIEnabled`): for a caller to ask before it builds a prompt, so a project
    /// with AI off pays for no reads that only build one. The call itself asks again.
    async fn assert_project_ai_enabled(&self, project_id: Uuid) -> Result<(), DbError>;

    /// The same verdict, as a yes or no (`isProjectAIEnabled`): for automatic work, which skips
    /// a project with AI off rather than failing. A project that cannot be read may not.
    async fn is_project_ai_enabled(&self, project_id: Uuid) -> bool {
        match self.assert_project_ai_enabled(project_id).await {
            Ok(()) => true,
            Err(error) => {
                let message = format!("Project AI toggle: {project_id} may not use AI — {error}");
                tracing::debug!("{message}");
                false
            }
        }
    }

    /// Whether `project_id` may use the provider `llm_provider_id` (`isProviderUsableByProject`):
    /// for work with a pinned provider to ask before it reads what it would send.
    async fn may_use_provider(
        &self,
        _project_id: Uuid,
        _llm_provider_id: Uuid,
    ) -> Result<bool, DbError> {
        Ok(true)
    }

    /// Whether one of the project's own daily AI limits stops new AI work now
    /// (`getReachedProjectDailyLimit`), for automatic work that skips rather than fails on its
    /// first model call. A limit that cannot be read stops nothing, since the call checks it
    /// again. Without a budget to read, nothing is reached.
    async fn reached_project_daily_limit(&self, _project_id: Uuid) -> bool {
        false
    }

    /// The exact sentence naming which daily AI limit stopped `project_id`, when one is
    /// reached (`getProjectDailyLimitMessage`), or `None` while there is room.
    async fn reached_project_daily_limit_message(&self, _project_id: Uuid) -> Option<String> {
        None
    }

    /// [`NO_LLM_PROVIDER_MESSAGE`] when `project_id` has no usable LLM provider configured, or
    /// `None` when a provider is available (or on transient read errors, since
    /// `execute_with_logging` enforces provider resolution again on the call).
    async fn missing_provider_refusal_message(&self, _project_id: Uuid) -> Option<String> {
        None
    }

    /// [`PROJECT_AI_CREDITS_USED_UP_MESSAGE`] when a billed AI call in `project_id` would be
    /// refused for want of AI credits (`WorkspaceAiRefusal.getCreditsRefusal`), or `None` when
    /// it may run. Fails open on transient read errors since `execute_with_logging` enforces
    /// the balance gate again on the call.
    async fn credits_refusal_message(&self, _project_id: Uuid) -> Option<String> {
        None
    }

    /// Makes the call (`executeWithLogging`): refused, with an AI Log saying why, when the
    /// project's AI is off, it has no provider, its AI credits are used up or a daily limit or
    /// lane budget is reached; else sent to the provider, logged, and billed when the provider
    /// is OneUptime's. A failure is logged in words that never quote the prompt.
    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError>;

    /// Why queued automatic AI work about `incident_id` or `alert_id` (or neither) must wait
    /// before it starts, if it must: the budget half of Node's
    /// `InvestigationQueue.passesClaimGates`. The lane's daily autonomous token budget is used
    /// up, or the project's own daily AI limit is reached. A budget that cannot be read is an
    /// error, so the work waits; a daily limit that cannot be read never holds work back,
    /// because the model call still refuses past it (`getReachedProjectDailyLimit`). Without a
    /// budget to count, nothing waits.
    async fn queued_work_must_wait(
        &self,
        _project_id: Uuid,
        _incident_id: Option<Uuid>,
        _alert_id: Option<Uuid>,
    ) -> Result<Option<String>, DbError> {
        Ok(None)
    }

    /// What keeps the project's automatic AI work from starting at all, if anything does, the
    /// first of (`AIInvestigationEngine.getDisabledReason`, past the project's own switches):
    /// - no LLM provider it could use: `llm_provider_id`, when a rule picks one and the project
    ///   may use it, else the project's own (`provider_missing`);
    /// - OneUptime's provider without AI credits to pay it, and nothing that adds some
    ///   (`insufficient_ai_balance`);
    /// - one of the project's own daily limits reached (`project_daily_limit_reached`).
    ///
    /// Without a provider or a budget to read, nothing is known to.
    async fn automatic_work_blocker(
        &self,
        _project_id: Uuid,
        _llm_provider_id: Option<Uuid>,
    ) -> Result<Option<&'static str>, DbError> {
        Ok(None)
    }

    /// The LLM provider for work a rule starts, from the provider the rule picks
    /// (`LlmProviderChoice.decideIfPicked`): the pick, else what it falls back to, and what the
    /// run's activity says of it. With no pick nothing is read or said, and each call resolves
    /// the project's provider itself. A service that decides nothing hands the pick to every
    /// call as it is.
    async fn decide_llm_provider(
        &self,
        _project_id: Uuid,
        picked_provider_id: Option<Uuid>,
    ) -> RuleLlmProviderChoice {
        RuleLlmProviderChoice::as_picked(picked_provider_id)
    }

    /// Why automatic AI work about `incident_id` or `alert_id` is not to be queued at all, if
    /// it is not: the cost gates of Node's `InvestigationQueue.enqueue`.
    /// - The lane's daily autonomous token budget is used up (`daily_budget_exhausted`).
    /// - That budget cannot be read (`budget_check_failed`).
    /// - The project has reached one of its own daily AI limits
    ///   (`project_daily_limit_reached`). A limit that cannot be read stops nothing, because
    ///   the model call still refuses past it.
    ///
    /// Without a budget to count, nothing is skipped.
    async fn queueing_must_skip(
        &self,
        _project_id: Uuid,
        _incident_id: Option<Uuid>,
        _alert_id: Option<Uuid>,
    ) -> Option<QueueingSkip> {
        None
    }
}

/// The project's AI service, handed to a part of the server that was built before it. The
/// model hooks are registered before the AI service exists, so they hold this relay. It is
/// empty until [`Self::set`].
#[derive(Debug, Clone, Default)]
pub struct ProjectLlmRelay(Arc<RwLock<Option<Arc<dyn ProjectLlm>>>>);

impl ProjectLlmRelay {
    /// An empty relay.
    pub fn new() -> Self {
        Self::default()
    }

    /// Hands over the AI service.
    pub fn set(&self, llm: Arc<dyn ProjectLlm>) {
        *self.0.write() = Some(llm);
    }

    /// The AI service, once it was handed over.
    pub fn get(&self) -> Option<Arc<dyn ProjectLlm>> {
        self.0.read().clone()
    }
}

/// The model a call runs on (`getModelNameForCall`): the provider's Fast Model Name for a call
/// that asks for it and a provider that has one, else its Model Name, which, left empty,
/// leaves the model to the provider's type.
pub fn model_name_for_call(provider: &LlmProviderRecord, use_fast_model: bool) -> Option<String> {
    let fast_model_name = provider
        .fast_model_name
        .as_deref()
        .map(js_trim)
        .unwrap_or_default();
    if use_fast_model && !fast_model_name.is_empty() {
        return Some(fast_model_name.to_string());
    }
    provider
        .model_name
        .clone()
        .filter(|model_name| !model_name.is_empty())
}

/// What a call is charged per million tokens (`getCostPerMillionTokensForCall`): a call on the
/// Fast Model Name, its Fast Model Cost when one is set; every other call, and a fast one while
/// that is empty, the provider's cost.
pub fn cost_per_million_tokens_for_call(provider: &LlmProviderRecord, use_fast_model: bool) -> i64 {
    let has_fast_model = provider
        .fast_model_name
        .as_deref()
        .is_some_and(|name| !js_trim(name).is_empty());
    match provider.fast_model_cost_per_million_tokens_in_usd_cents {
        Some(cost) if use_fast_model && has_fast_model && cost >= 0 => cost,
        _ => provider.cost_per_million_tokens_in_usd_cents.unwrap_or(0),
    }
}

/// The prompt cache of a project's kind of AI work on OpenAI (`LLMPromptCacheKey.build`): no
/// project's prompts share a cache with another's, and calls that send the same prompt read it
/// back.
pub fn prompt_cache_key(project_id: Uuid, feature: &str) -> String {
    let mut key = sha256_hex(&format!(
        "prompt-cache-key\n{}\n{}",
        project_id.to_string().to_lowercase(),
        js_trim(feature)
    ));
    key.truncate(PROMPT_CACHE_KEY_LENGTH);
    key
}

/// What failed once the call was made (Node's `catch (error)`): the provider, or a store.
#[derive(Debug)]
pub enum CallFailure {
    /// The provider, or the way to it.
    Llm(LlmError),
    /// A store.
    Db(DbError),
}

impl CallFailure {
    /// What the failure says (`error.message`).
    fn message(&self) -> String {
        match self {
            Self::Llm(
                LlmError::InvalidConfig(message)
                | LlmError::SsrfBlocked(message)
                | LlmError::Unanswered(message)
                | LlmError::UnusableAnswer { message, .. }
                | LlmError::ProviderHttp { message, .. },
            ) => message.clone(),
            Self::Llm(error) => error.to_string(),
            Self::Db(error) => error.to_string(),
        }
    }

    /// What the provider counted for an answer that could not be used.
    fn usage(&self) -> Option<&LLMUsage> {
        match self {
            Self::Llm(LlmError::UnusableAnswer { usage, .. }) => Some(usage),
            _ => None,
        }
    }

    /// The error the caller is given, as Node rethrows it: a provider's refusal, a
    /// configuration the call cannot be made on, a blocked address or no answer is bad data
    /// (`BadDataException`); the LLM client's other failures are a server error in its words
    /// (`APIException`).
    fn into_db_error(self) -> DbError {
        let message = self.message();
        self.into_db_error_saying(message)
    }

    /// The same, in the words of `message`; what a store failed with stays as it is.
    fn into_db_error_saying(self, message: String) -> DbError {
        match self {
            Self::Db(error) => error,
            Self::Llm(
                LlmError::InvalidConfig(_)
                | LlmError::SsrfBlocked(_)
                | LlmError::Unanswered(_)
                | LlmError::UnusableAnswer { .. }
                | LlmError::ProviderHttp { .. },
            ) => DbError::BadData(message),
            Self::Llm(_) => DbError::Failed(message),
        }
    }
}

/// A failed call's error as its AI Log keeps it (`LLMService.formatProviderErrorForLog`),
/// which every member of the project can read: OneUptime's own static errors (a blocked
/// address, an answer too large, a context window overflowed), and a provider's first line
/// when it quotes nothing but the model it was asked for, `model_name`, and echoes no request
/// field ("model not found"). Where a provider's words cannot be kept, as a web page's, what
/// OneUptime makes of its refusal, else the status it answered with. A run is tried again or not
/// by these words (`run_attempts`), so the status stands behind words that do not tell why the
/// call failed ("slow down (HTTP 429 Too Many Requests)"). `fallback` for everything else.
pub fn format_provider_error_for_log(
    failure: &CallFailure,
    model_name: Option<&str>,
    fallback: &str,
) -> String {
    let safe_line = |text: &str| extract_safe_first_line(&unquoted(text, model_name));
    match failure {
        CallFailure::Llm(LlmError::SsrfBlocked(_) | LlmError::AnswerTooLarge { .. }) => {
            failure.message()
        }
        CallFailure::Llm(LlmError::ProviderHttp {
            status,
            message,
            provider_message,
            hint,
        }) => {
            let prefix = provider_error_prefix(message);
            let hint = hint.as_deref().map(str::trim).filter(|h| !h.is_empty());
            let status = status_words(*status);
            let said = match (hint, safe_line(provider_message)) {
                (Some(hint), Some(line)) => format!("{prefix}{hint} {line}"),
                (None, Some(line)) => format!("{prefix}{line}"),
                (Some(hint), None) => format!("{prefix}{hint}"),
                (None, None) => {
                    format!("The LLM provider answered HTTP {status}. {REVIEW_THE_PROVIDER}")
                }
            };
            match classify_failure(&said) {
                FailureKind::Other => format!("{said} (HTTP {status})"),
                _ => said,
            }
        }
        _ => {
            let raw = failure.message();
            if raw.contains(CONTEXT_WINDOW_OVERFLOW_ERROR) {
                return raw;
            }
            safe_line(&raw).unwrap_or_else(|| fallback.to_string())
        }
    }
}

/// "502 Bad Gateway", or the number alone of a status that has no name.
fn status_words(status: u16) -> String {
    StatusCode::from_u16(status)
        .ok()
        .and_then(|known| known.canonical_reason())
        .map_or_else(|| status.to_string(), |reason| format!("{status} {reason}"))
}

/// `text` with `model_name` out of the quotes a provider names it in ("The model `gpt-9` does not
/// exist"): it is the provider's setting, and nothing of what the model was sent.
fn unquoted(text: &str, model_name: Option<&str>) -> String {
    let Some(name) = model_name.filter(|name| !name.is_empty()) else {
        return text.to_string();
    };
    ['`', '"', '\'']
        .into_iter()
        .fold(text.to_string(), |text, quote| {
            text.replace(&format!("{quote}{name}{quote}"), name)
        })
}

/// The `"<provider> API error: "` an error's message begins with, if it does
/// (`/^([^:\n]+ API error: )/`).
fn provider_error_prefix(message: &str) -> &str {
    const MARK: &str = " API error: ";
    match message.find(MARK) {
        Some(at) if at > 0 && !message[..at].contains([':', '\n']) => &message[..at + MARK.len()],
        _ => "",
    }
}

/// The first line of `text` with something on it, when it is safe to show
/// (`extractSafeFirstLine`).
fn extract_safe_first_line(text: &str) -> Option<String> {
    let mut lines = text
        .split('\n')
        .map(js_trim)
        .filter(|line| !line.is_empty());
    let first = lines.next()?;
    is_safe_provider_error_first_line(first, lines.next().is_some()).then(|| first.to_string())
}

/// Whether a provider's error line states a diagnostic rather than quoting or echoing the
/// request (`isSafeProviderErrorFirstLine`, #10457): no quotes, JSON or HTML delimiters, no
/// request field named as a path or a label, and no single quote but in a contraction.
fn is_safe_provider_error_first_line(line: &str, has_more_lines: bool) -> bool {
    !(has_more_lines && line.ends_with(':'))
        && !line.contains(['"', '`', '“', '”', '‘', '’', '«', '»', '{', '}', '<', '>'])
        && !echoes_a_request_field(line)
        && !has_quote_outside_contractions(line)
}

/// `/\b(?:messages|contents|input|prompt|system|tools)\s*(?:\[|\.\d+\b|:)/i`.
fn echoes_a_request_field(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    ["messages", "contents", "input", "prompt", "system", "tools"]
        .into_iter()
        .any(|field| {
            lower.match_indices(field).any(|(at, _)| {
                let starts_a_word = at == 0 || !is_word_byte(bytes[at - 1]);
                let rest = lower[at + field.len()..].trim_start_matches(is_js_space);
                starts_a_word
                    && (rest.starts_with(['[', ':'])
                        || rest.strip_prefix('.').is_some_and(|after| {
                            let digits = after.bytes().take_while(u8::is_ascii_digit).count();
                            digits > 0
                                && !after
                                    .as_bytes()
                                    .get(digits)
                                    .copied()
                                    .is_some_and(is_word_byte)
                        }))
            })
        })
}

/// Whether a single quote is left once every contraction or possessive is taken out
/// (`/\b[A-Za-z]+'[A-Za-z]+\b/g`): "don't" and "model's" are plain English, `'a prompt'` is
/// not.
fn has_quote_outside_contractions(line: &str) -> bool {
    let bytes = line.as_bytes();
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        if byte == b'\'' {
            return true;
        }
        at = contraction_at(bytes, at).unwrap_or(at + 1);
    }
    false
}

/// Where a contraction that starts at `start` ends, if one does.
fn contraction_at(bytes: &[u8], start: usize) -> Option<usize> {
    if start > 0 && is_word_byte(bytes[start - 1]) {
        return None;
    }
    let letters = |from: usize| {
        bytes
            .get(from..)
            .unwrap_or_default()
            .iter()
            .take_while(|byte| byte.is_ascii_alphabetic())
            .count()
    };
    let first = letters(start);
    if first == 0 || bytes.get(start + first) != Some(&b'\'') {
        return None;
    }
    let second_start = start + first + 1;
    let end = second_start + letters(second_start);
    (end > second_start && !bytes.get(end).copied().is_some_and(is_word_byte)).then_some(end)
}

/// A JavaScript word character (`\w`, `[A-Za-z0-9_]`).
fn is_word_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

/// JavaScript white space (`\s`, what `trim` takes off): Unicode's, less U+0085, and U+FEFF.
fn is_js_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `text.trim()`.
fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// A project's AI calls over the stores (`AIService`).
#[derive(Clone)]
pub struct AiService {
    projects: Arc<dyn ProjectAiStore>,
    providers: Arc<dyn LlmProviderStore>,
    logs: Arc<dyn AiLogStore>,
    usage: AiUsage,
    billing: AiBilling,
    llm: Arc<dyn LlmCompletionBackend>,
    telemetry: Arc<dyn GenAiTelemetrySink>,
    capture_message_content_override: Option<bool>,
    daily_limit_tracker: Arc<DailyLimitNoticeTracker>,
    gate: Option<StartupGate>,
}

/// The stores hold the providers' keys: only what the service counts with is printed.
impl fmt::Debug for AiService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AiService")
            .field("usage", &self.usage)
            .field("billing", &self.billing)
            .finish_non_exhaustive()
    }
}

/// A call refused before it was sent, logged as `status` saying `message`.
struct Refusal {
    status: LlmLogStatus,
    message: String,
}

impl AiService {
    /// Calls over these stores, counters and credits, sent through `llm`.
    pub fn new(
        projects: Arc<dyn ProjectAiStore>,
        providers: Arc<dyn LlmProviderStore>,
        logs: Arc<dyn AiLogStore>,
        usage: AiUsage,
        billing: AiBilling,
        llm: Arc<dyn LlmCompletionBackend>,
    ) -> Self {
        Self {
            projects,
            providers,
            logs,
            usage,
            billing,
            llm,
            telemetry: Arc::new(TracingGenAiTelemetrySink),
            capture_message_content_override: None,
            daily_limit_tracker: Arc::new(DailyLimitNoticeTracker::new()),
            gate: None,
        }
    }

    /// The gate of the server, which says when it stops
    /// ([`AiLogRequest::is_given_up_at_shutdown`]).
    pub fn with_gate(mut self, gate: StartupGate) -> Self {
        self.gate = Some(gate);
        self
    }

    /// Installs a custom [`GenAiTelemetrySink`] to observe `gen_ai.*` span attributes and
    /// metrics emitted for every [`ProjectLlm::execute_with_logging`] call.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_telemetry_sink(mut self, telemetry: Arc<dyn GenAiTelemetrySink>) -> Self {
        self.telemetry = telemetry;
        self
    }

    /// Overrides `OTEL_INSTRUMENTATION_GENAI_CAPTURE_MESSAGE_CONTENT` for this service instance
    /// (useful for deterministic tests without mutating process environment variables).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_capture_message_content(mut self, enabled: bool) -> Self {
        self.capture_message_content_override = Some(enabled);
        self
    }

    fn is_content_recording_on(&self) -> bool {
        self.capture_message_content_override
            .unwrap_or_else(LlmCallTelemetry::is_content_recording_on_env)
    }

    /// The kill switch over a row already read (`assertProjectAIEnabledOnRow`): strictly a
    /// project that switched AI off, and no project at all, are refused.
    fn assert_project_ai_enabled_on_row(
        project: Option<ProjectAiRow>,
    ) -> Result<ProjectAiRow, DbError> {
        let project =
            project.ok_or_else(|| DbError::BadData(PROJECT_NOT_FOUND_MESSAGE.to_string()))?;
        if !project.enable_ai {
            return Err(DbError::BadData(AI_DISABLED_MESSAGE.to_string()));
        }
        Ok(project)
    }

    /// Writes `log`, refused for `refusal`, records `gen_ai` metrics, and refuses the call in
    /// the same words.
    async fn refuse(
        &self,
        mut log: LlmLogRecord,
        started_at: DateTime<Utc>,
        refusal: Refusal,
    ) -> Result<AiLogResponse, DbError> {
        log.status = refusal.status;
        log.status_message = Some(js_substring(&refusal.message, STATUS_MESSAGE_LENGTH));
        finish(&mut log, started_at);
        let provider_name = log.llm_type.clone().unwrap_or_default();
        let model_name = log.model_name.clone();
        let duration_ms = log.duration_ms.unwrap_or(0);
        let outcome = match refusal.status {
            LlmLogStatus::InsufficientBalance => GenAiMetricOutcome::InsufficientBalance,
            LlmLogStatus::BudgetExceeded => GenAiMetricOutcome::BudgetExceeded,
            LlmLogStatus::Error => GenAiMetricOutcome::Error,
            LlmLogStatus::Success => GenAiMetricOutcome::Success,
        };
        self.logs.create_log(log).await?;
        self.telemetry.record_metrics(build_gen_ai_metric_record(
            &provider_name,
            model_name.as_deref(),
            outcome,
            duration_ms,
            None,
        ));
        Err(DbError::BadData(refusal.message))
    }

    /// Auto Recharge before a billed call that found the credits used up
    /// (`rechargeUsedUpAiCredits`): the balance it leaves, which the call runs on; a recharge
    /// that fails leaves the balance as it was.
    async fn recharge_used_up_ai_credits(&self, project_id: Uuid, balance: i64) -> i64 {
        match self
            .billing
            .recharge_if_balance_is_low(project_id, None)
            .await
        {
            Ok(balance) => balance,
            Err(error) => {
                let message = format!("AI: Auto Recharge could not refill the used-up AI credits of project {project_id}: {error}");
                tracing::error!("{message}");
                balance
            }
        }
    }

    /// The provider for work a rule starts, from its pick (`LlmProviderChoice.decide`): the
    /// pick, when the project may use it and nothing stops it; else the project's default,
    /// else the global provider. Never fails: a provider that cannot be read is a pick that
    /// cannot be used, and a budget that cannot be read stops nothing, since the call checks it
    /// again.
    pub async fn decide_rule_llm_provider(
        &self,
        project_id: Uuid,
        picked_provider_id: Uuid,
    ) -> RuleLlmProviderChoice {
        let picked = match self.providers.provider_by_id(picked_provider_id).await {
            Ok(provider) => provider.filter(|provider| is_provider_usable_by(provider, project_id)),
            Err(error) => {
                tracing::error!(%project_id, "AI: could not read the LLM provider {picked_provider_id} a rule picks; using the project's provider: {error}");
                None
            }
        };
        let blocker = match &picked {
            Some(provider) => self.blocker_of_picked(project_id, provider).await,
            None => None,
        };
        let picked_candidate = picked.as_ref().map(LlmProviderCandidate::of);
        // The pick, used as it is: nothing else to read.
        if picked.is_some() && blocker.is_none() {
            let decision = decide_llm_provider(&LlmProviderOptions {
                picked_provider_id: Some(picked_provider_id),
                picked_provider: picked_candidate.as_ref(),
                ..LlmProviderOptions::default()
            });
            return RuleLlmProviderChoice::decided(
                Some(picked_provider_id),
                decision,
                &[picked.as_ref()],
            );
        }
        let project_provider = provider_for_project(self.providers.as_ref(), project_id)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%project_id, "AI: could not read the LLM provider of a project: {error}");
                None
            });
        let project_candidate = project_provider.as_ref().map(LlmProviderCandidate::of);
        let is_project_default = project_provider
            .as_ref()
            .is_some_and(|provider| !provider.is_global_llm);
        let decision = decide_llm_provider(&LlmProviderOptions {
            picked_provider_id: Some(picked_provider_id),
            picked_provider: picked_candidate.as_ref(),
            picked_provider_blocker: blocker,
            project_default: project_candidate.as_ref().filter(|_| is_project_default),
            global_provider: project_candidate.as_ref().filter(|_| !is_project_default),
        });
        RuleLlmProviderChoice::decided(
            Some(picked_provider_id),
            decision,
            &[picked.as_ref(), project_provider.as_ref()],
        )
    }

    /// What stops `provider`, which a rule picks, from running now, when the project's AI
    /// credits pay for it (`getBlocker`): the credits used up with nothing to refill them first
    /// (`getAiBalanceBlocker`), or the project's daily AI spend limit reached. Nothing stops a
    /// provider they do not pay for here: the token limit and the lanes' budgets stop every
    /// provider alike. What cannot be read stops nothing.
    async fn blocker_of_picked(
        &self,
        project_id: Uuid,
        provider: &LlmProviderRecord,
    ) -> Option<LlmProviderFallbackReason> {
        if !is_billed_on(Some(provider), self.usage.is_billing_enabled()) {
            return None;
        }
        let project = match self.projects.project_ai_row(project_id).await {
            Ok(project) => project,
            Err(error) => {
                tracing::error!(%project_id, "AI: could not check the AI credits of a project for the LLM provider a rule picks; not stopping on them: {error}");
                return None;
            }
        };
        if let Some(row) = project.as_ref() {
            let is_used_up = row.ai_current_balance_in_usd_cents <= 0
                && self.billing.auto_recharge_state(project_id, row).await
                    != AutoRechargeState::Ready;
            if is_used_up {
                return Some(LlmProviderFallbackReason::CreditsUsedUp);
            }
        }
        let already = AlreadyRead {
            project: Some(project.as_ref()),
            is_billed: Some(true),
            llm_provider: Some(Some(provider)),
        };
        match self
            .usage
            .project_daily_limit_status(project_id, already, Utc::now())
            .await
        {
            Ok(status) if status.reached_limit == Some(ProjectAiDailyLimit::Spend) => {
                Some(LlmProviderFallbackReason::SpendLimitReached)
            }
            Ok(_) => None,
            Err(error) => {
                tracing::error!(%project_id, "AI: could not check the daily AI spend limit of a project for the LLM provider a rule picks; not stopping on it: {error}");
                None
            }
        }
    }

    /// The project's own daily AI limit that stops new AI work now, or `None`
    /// (`getReachedProjectDailyLimit`): for the places that decide whether to start AI work, so
    /// it is skipped instead of failing on its first model call. Fails open, since the model
    /// call itself still enforces the limit. A limit found reached tells the project's owners,
    /// the first time that day.
    pub async fn reached_project_daily_limit(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Option<ProjectAiDailyLimitStatus> {
        let read = async {
            let project = self.projects.project_ai_row(project_id).await?;
            let already = AlreadyRead {
                project: Some(project.as_ref()),
                ..AlreadyRead::default()
            };
            let status = self
                .usage
                .project_daily_limit_status(project_id, already, now)
                .await?;
            Ok::<_, DbError>((project, status))
        };
        let (project, status) = match read.await {
            Ok(read) => read,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %error,
                    "AI: could not check the daily AI limits of a project; not stopping on them"
                );
                return None;
            }
        };
        let reached_limit = status.reached_limit?;
        let last_reached_at = project.as_ref().and_then(|project| match reached_limit {
            ProjectAiDailyLimit::Tokens => project.ai_daily_token_limit_reached_at,
            ProjectAiDailyLimit::Spend => project.ai_daily_spend_limit_reached_at,
        });
        self.daily_limit_tracker
            .notify_if_first_today(
                self.projects.as_ref(),
                project_id,
                &status,
                last_reached_at,
                now,
            )
            .await;
        Some(status)
    }

    /// The provider the call is sent to (`getProviderForChat`): the one it names, or the
    /// project's; a pinned one, or none.
    async fn provider_of(&self, request: &AiLogRequest) -> Result<LlmProviderRecord, DbError> {
        let (providers, project_id) = (self.providers.as_ref(), request.project_id);
        let (found, missing) = match request.llm_provider_id {
            Some(pinned) if request.is_llm_provider_pinned => (
                usable_provider(providers, project_id, pinned).await?,
                PINNED_LLM_PROVIDER_GONE_MESSAGE,
            ),
            named => {
                let named = named.map(|id| id.to_string());
                (
                    provider_for_chat(providers, project_id, named.as_deref()).await?,
                    NO_LLM_PROVIDER_MESSAGE,
                )
            }
        };
        found.ok_or_else(|| DbError::BadData(missing.to_string()))
    }

    /// Why the call may not be sent, if it may not: the AI credits are used up, the project's
    /// daily limit is reached, or the lane's autonomous budget is.
    async fn refusal_of(
        &self,
        request: &AiLogRequest,
        project: &ProjectAiRow,
        should_bill: bool,
        now: DateTime<Utc>,
    ) -> Result<Option<Refusal>, DbError> {
        if should_bill && project.ai_current_balance_in_usd_cents <= 0 {
            let is_auto_recharge_on = auto_recharge_settings(project, None).is_set_up;
            let balance = if is_auto_recharge_on {
                self.recharge_used_up_ai_credits(
                    request.project_id,
                    project.ai_current_balance_in_usd_cents,
                )
                .await
            } else {
                project.ai_current_balance_in_usd_cents
            };
            if balance <= 0 {
                AiCreditsUsedUpOwnerNotice::notify_if_first(
                    self.projects.as_ref(),
                    request.project_id,
                    project.low_ai_balance_notification_sent_to_owners,
                )
                .await;
                return Ok(Some(Refusal {
                    status: LlmLogStatus::InsufficientBalance,
                    message: PROJECT_AI_CREDITS_USED_UP_MESSAGE.to_string(),
                }));
            }
        }
        let already = AlreadyRead {
            project: Some(Some(project)),
            is_billed: Some(should_bill),
            llm_provider: None,
        };
        let daily_limit = self
            .usage
            .project_daily_limit_status(request.project_id, already, now)
            .await?;
        if let Some(reached_limit) = daily_limit.reached_limit {
            let last_reached_at = match reached_limit {
                ProjectAiDailyLimit::Tokens => project.ai_daily_token_limit_reached_at,
                ProjectAiDailyLimit::Spend => project.ai_daily_spend_limit_reached_at,
            };
            self.daily_limit_tracker
                .notify_if_first_today(
                    self.projects.as_ref(),
                    request.project_id,
                    &daily_limit,
                    last_reached_at,
                    now,
                )
                .await;
            return Ok(Some(Refusal {
                status: LlmLogStatus::BudgetExceeded,
                message: project_daily_limit_message(&daily_limit),
            }));
        }
        if is_autonomous_ai_feature(&request.feature) {
            let budget = self
                .usage
                .autonomous_daily_budget_status(
                    request.project_id,
                    request.incident_id,
                    request.alert_id,
                    now,
                )
                .await?;
            if budget.exhausted {
                let kind = if request.incident_id.is_some() {
                    RecordAiTokenLimitKind::Incident
                } else {
                    RecordAiTokenLimitKind::Alert
                };
                return Ok(Some(Refusal {
                    status: LlmLogStatus::BudgetExceeded,
                    message: record_ai_token_limit_run_error(kind, &budget),
                }));
            }
        }
        Ok(None)
    }

    /// Sends the call and books what it answered on `log` (Node's `try` block): its tokens,
    /// its charge, the day's count and the AI Log.
    async fn send(
        &self,
        request: &AiLogRequest,
        call: Call<'_>,
        log: &mut LlmLogRecord,
        call_id: &str,
        record_content: bool,
    ) -> Result<AiLogResponse, CallFailure> {
        let completion_request = call.completion_request(request)?;
        let conversation_id = request
            .conversation_id
            .as_deref()
            .map(js_trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string)
            .or_else(|| request.ai_run_id.map(|id| id.to_string()));
        self.telemetry.record_span_attributes(
            call_id,
            LlmCallTelemetry::get_request_attributes(&GenAiRequestAttributesInput {
                llm_type: completion_request.llm_provider_config.llm_type,
                model_name: completion_request.llm_provider_config.model_name.as_deref(),
                feature: Some(request.feature.as_str()),
                conversation_id: conversation_id.as_deref(),
                max_tokens: request.max_tokens,
                temperature: completion_request.temperature,
                messages: &call.messages,
                record_content,
            }),
        );
        let answered = self.answer(request, &completion_request).await;
        let response = match answered.map_err(CallFailure::Llm) {
            Ok(response) => response,
            Err(failure) => {
                // An answer that cannot be used took its tokens all the same.
                if let Some(usage) = failure.usage() {
                    if let Err(error) = self.book(request, &call, Some(usage), log).await {
                        let project_id = request.project_id;
                        tracing::error!(%project_id, %error, "AI: could not charge for an answer that could not be used");
                    }
                }
                return Err(failure);
            }
        };
        log.status = LlmLogStatus::Success;
        if let Some(model_name) = response
            .model_name
            .as_deref()
            .filter(|name| !name.is_empty())
        {
            log.model_name = Some(js_substring(model_name, MODEL_NAME_LENGTH));
        }
        log.response_preview = Some(if request.store_content_previews {
            js_substring(&response.content, RESPONSE_PREVIEW_LENGTH)
        } else {
            LLM_LOG_PREVIEW_NOT_KEPT.to_string()
        });
        self.book(request, &call, response.usage.as_ref(), log)
            .await
            .map_err(CallFailure::Db)?;
        let effective_model = response
            .model_name
            .as_deref()
            .filter(|name| !name.is_empty())
            .or(call.model_name.as_deref());
        self.telemetry.record_span_attributes(
            call_id,
            LlmCallTelemetry::get_response_attributes(&GenAiResponseAttributesInput {
                model_name: effective_model,
                response: &response,
                usage: response.usage.as_ref(),
                cost_in_usd_cents: (log.cost_in_usd_cents != 0).then_some(log.cost_in_usd_cents),
                record_content,
            }),
        );
        let llm_log_id = self
            .logs
            .create_log(log.clone())
            .await
            .map_err(CallFailure::Db)?;
        self.telemetry.record_metrics(build_gen_ai_metric_record(
            &format!("{:?}", completion_request.llm_provider_config.llm_type),
            effective_model,
            GenAiMetricOutcome::Success,
            log.duration_ms.unwrap_or(0),
            response.usage.clone(),
        ));
        Ok(answer_of(response, llm_log_id, log.clone()))
    }

    /// Books on `log` what an answer to `call` took, as its provider counted it: its tokens, its
    /// charge and the day's count. A provider that counted nothing is charged nothing.
    async fn book(
        &self,
        request: &AiLogRequest,
        call: &Call<'_>,
        usage: Option<&LLMUsage>,
        log: &mut LlmLogRecord,
    ) -> Result<(), DbError> {
        let tokens = usage.cloned().unwrap_or_default();
        log.total_tokens = whole(tokens.total_tokens);
        log.completion_tokens = whole(tokens.completion_tokens);
        log.cached_input_tokens = whole(tokens.cached_input_tokens.unwrap_or(0));
        log.cache_creation_tokens = whole(tokens.cache_creation_tokens.unwrap_or(0));
        finish(log, call.started_at);
        if call.should_bill && usage.is_some() {
            self.bill(request, call.cost_per_million_tokens, log)
                .await?;
        }
        // Counted in today's usage before its AI Log is written, so the next check counts it.
        self.usage
            .counter()
            .record_call(&AiDailyUsageCall {
                project_id: request.project_id,
                now: Utc::now(),
                model_name: log.model_name.clone(),
                total_tokens: log.total_tokens,
                cached_input_tokens: log.cached_input_tokens,
                cache_creation_tokens: log.cache_creation_tokens,
                billed_cost_in_usd_cents: if log.was_billed {
                    log.cost_in_usd_cents
                } else {
                    0
                },
                lanes: get_daily_usage_lanes(
                    &request.feature,
                    request.incident_id.map(|id| id.to_string()).as_deref(),
                    request.alert_id.map(|id| id.to_string()).as_deref(),
                ),
            })
            .await;
        Ok(())
    }

    /// What the model answers `call`, which `request` asks for.
    async fn answer(
        &self,
        request: &AiLogRequest,
        call: &LLMCompletionRequest,
    ) -> Result<LLMCompletionResponse, LlmError> {
        let stops = async {
            match self
                .gate
                .as_ref()
                .filter(|_| request.is_given_up_at_shutdown)
            {
                Some(gate) => {
                    gate.wait_for_shutdown().await;
                    tokio::time::sleep(LAST_WAIT_AT_SHUTDOWN).await;
                }
                None => std::future::pending().await,
            }
        };
        let answer = async {
            tokio::select! {
                answer = self.llm.complete(call) => answer,
                () = stops => Err(LlmError::Unanswered(STOPPED_BEFORE_THE_ANSWER.to_string())),
            }
        };
        // What nobody waits for has the time its provider gives it, however little its job has.
        if request.request_timeout_in_ms.is_none() {
            job_time::not_counted(answer).await
        } else {
            answer.await
        }
    }

    /// Charges a billed call for its tokens as OneUptime counts them (`AiTokenCount`): a token
    /// read from the provider's prompt cache, or written to it, at what the model charges for it
    /// next to a fresh one; then Auto Recharge tops the credits up, after the call answered.
    async fn bill(
        &self,
        request: &AiLogRequest,
        cost_per_million_tokens: i64,
        log: &mut LlmLogRecord,
    ) -> Result<(), DbError> {
        let counted = count(&AiTokenUsageSum {
            model_name: log.model_name.clone(),
            total_tokens: u64::try_from(log.total_tokens).unwrap_or(0),
            cached_input_tokens: u64::try_from(log.cached_input_tokens).unwrap_or(0),
            cache_creation_tokens: u64::try_from(log.cache_creation_tokens).unwrap_or(0),
        });
        let total_cost =
            ((counted as f64 / 1_000_000.0) * cost_per_million_tokens as f64).ceil() as i64;
        log.cost_in_usd_cents = total_cost;
        log.cost_per_million_tokens_in_usd_cents = Some(cost_per_million_tokens);
        log.was_billed = true;
        if total_cost > 0 {
            // One statement: calls billed at once each take theirs.
            self.projects
                .deduct_ai_balance(request.project_id, total_cost)
                .await?;
            ou_runtime::requests::spawn(after_billed_call(
                self.billing.clone(),
                Arc::clone(&self.projects),
                request.project_id,
                request.user_id,
            ));
        }
        Ok(())
    }
}

/// What follows a call that spent AI credits, which the call does not wait for
/// (`afterBilledCall`): Auto Recharge tops the credits up when they fell low, under the same
/// lock as every other recharge; if credits remain exhausted (or Auto Recharge failed/was off),
/// project owners are told once (`AiCreditsUsedUpOwnerNotice.notifyIfUsedUp`).
async fn after_billed_call(
    billing: AiBilling,
    projects: Arc<dyn ProjectAiStore>,
    project_id: Uuid,
    user_id: Option<Uuid>,
) {
    let balance_after = match billing.recharge_if_balance_is_low(project_id, None).await {
        Ok(balance) => Some(balance),
        Err(error) => {
            let message = format!("Error during AI balance auto-recharge check: {error}");
            tracing::error!(%project_id, ?user_id, "{message}");
            None
        }
    };
    if balance_after.is_none_or(|balance| balance <= 0) {
        AiCreditsUsedUpOwnerNotice::notify_if_used_up(projects.as_ref(), project_id).await;
    }
}

/// What a call is sent on, once it may be sent.
struct Call<'a> {
    provider: &'a LlmProviderRecord,
    model_name: Option<String>,
    messages: Vec<LLMMessage>,
    should_bill: bool,
    cost_per_million_tokens: i64,
    started_at: DateTime<Utc>,
}

impl Call<'_> {
    /// The request `LLMService.getCompletion` is given: the provider's settings, a project's
    /// own prompt cache, and the caller's inputs.
    fn completion_request(
        &self,
        request: &AiLogRequest,
    ) -> Result<LLMCompletionRequest, CallFailure> {
        let llm_type_name = self.provider.llm_type.clone().unwrap_or_default();
        let llm_type =
            serde_json::from_value::<LlmType>(serde_json::Value::String(llm_type_name.clone()))
                .map_err(|_| {
                    CallFailure::Db(DbError::BadData(format!(
                        "Unsupported LLM type: {llm_type_name}"
                    )))
                })?;
        let provider = self.provider;
        let llm_provider_config = LLMProviderConfig {
            llm_type,
            api_key: provider.api_key.clone().filter(|key| !key.is_empty()),
            base_url: provider.base_url.clone().filter(|url| !url.is_empty()),
            model_name: self.model_name.clone(),
            // Lets an operator's provider reach a private address, as the Helm chart's
            // in-cluster model server; a project's own may not.
            is_global_provider: is_unowned_global_provider(provider),
            request_timeout_in_seconds: provider
                .request_timeout_in_seconds
                .filter(|seconds| *seconds > 0)
                .and_then(|seconds| u64::try_from(seconds).ok()),
            azure_api_version: None,
        };
        let timeout = request.attempt_timeout(&llm_provider_config);
        Ok(LLMCompletionRequest {
            project_id: Some(request.project_id),
            messages: self.messages.clone(),
            temperature: Some(request.temperature.unwrap_or(DEFAULT_TEMPERATURE)),
            max_tokens: request.max_tokens,
            additional_params: provider
                .additional_params
                .as_ref()
                .and_then(serde_json::Value::as_object)
                .cloned(),
            tools: request.tools.clone(),
            request_timeout_in_ms: u64::try_from(timeout.as_millis()).ok(),
            request_retries: request.request_retries,
            protect_request_parameters: request.protect_request_parameters,
            include_provider_error_details: request.store_error_details,
            prompt_cache_key: Some(prompt_cache_key(request.project_id, &request.feature)),
            llm_provider_config,
        })
    }
}

/// Sets when `log`'s call ended, and how long it took.
fn finish(log: &mut LlmLogRecord, started_at: DateTime<Utc>) {
    let completed_at = Utc::now();
    log.request_completed_at = Some(completed_at);
    log.duration_ms = Some((completed_at - started_at).num_milliseconds());
}

/// A provider's token count as a column holds it.
fn whole(tokens: u64) -> i64 {
    i64::try_from(tokens).unwrap_or(i64::MAX)
}

fn answer_of(
    response: LLMCompletionResponse,
    llm_log_id: Uuid,
    llm_log: LlmLogRecord,
) -> AiLogResponse {
    AiLogResponse {
        content: response.content,
        tool_calls: response.tool_calls,
        stop_reason: response.stop_reason,
        reasoning: response.reasoning,
        llm_log_id,
        llm_log,
    }
}

/// The AI Log of `request` on `provider`, before the call is made.
fn log_of(
    request: &AiLogRequest,
    provider: &LlmProviderRecord,
    model_name: Option<&str>,
    messages: &[LLMMessage],
    started_at: DateTime<Utc>,
) -> LlmLogRecord {
    let mut log = LlmLogRecord::new(request.project_id, LlmLogStatus::Error);
    log.is_global_provider = provider.is_global_llm;
    log.feature = Some(request.feature.clone());
    log.request_prompt = Some(if request.store_content_previews {
        let prompt = messages
            .iter()
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        js_substring(&prompt, REQUEST_PROMPT_PREVIEW_LENGTH)
    } else {
        LLM_LOG_PREVIEW_NOT_KEPT.to_string()
    });
    log.request_started_at = Some(started_at);
    log.llm_provider_id = Some(provider.id);
    log.llm_provider_name = provider.name.clone().filter(|name| !name.is_empty());
    log.llm_type = provider.llm_type.clone();
    log.model_name = model_name.map(str::to_string);
    log.user_id = request.user_id;
    log.incident_id = request.incident_id;
    log.alert_id = request.alert_id;
    log.scheduled_maintenance_id = request.scheduled_maintenance_id;
    log.ai_run_id = request.ai_run_id;
    log
}

#[async_trait]
impl ProjectLlm for AiService {
    async fn assert_project_ai_enabled(&self, project_id: Uuid) -> Result<(), DbError> {
        Self::assert_project_ai_enabled_on_row(self.projects.project_ai_row(project_id).await?)
            .map(|_| ())
    }

    async fn may_use_provider(
        &self,
        project_id: Uuid,
        llm_provider_id: Uuid,
    ) -> Result<bool, DbError> {
        let provider = usable_provider(self.providers.as_ref(), project_id, llm_provider_id);
        Ok(provider.await?.is_some())
    }

    async fn queued_work_must_wait(
        &self,
        project_id: Uuid,
        incident_id: Option<Uuid>,
        alert_id: Option<Uuid>,
    ) -> Result<Option<String>, DbError> {
        let now = Utc::now();
        let budget = self
            .usage
            .autonomous_daily_budget_status(project_id, incident_id, alert_id, now)
            .await?;
        if budget.exhausted {
            let kind = if incident_id.is_some() {
                RecordAiTokenLimitKind::Incident
            } else {
                RecordAiTokenLimitKind::Alert
            };
            return Ok(Some(record_ai_token_limit_run_error(kind, &budget)));
        }
        Ok(self
            .reached_project_daily_limit(project_id, now)
            .await
            .map(|status| project_daily_limit_message(&status)))
    }

    async fn queueing_must_skip(
        &self,
        project_id: Uuid,
        incident_id: Option<Uuid>,
        alert_id: Option<Uuid>,
    ) -> Option<QueueingSkip> {
        let now = Utc::now();
        match self
            .usage
            .autonomous_daily_budget_status(project_id, incident_id, alert_id, now)
            .await
        {
            Ok(budget) if budget.exhausted => {
                let kind = if incident_id.is_some() {
                    RecordAiTokenLimitKind::Incident
                } else {
                    RecordAiTokenLimitKind::Alert
                };
                return Some(QueueingSkip {
                    code: DAILY_BUDGET_EXHAUSTED,
                    reason: record_ai_token_limit_run_error(kind, &budget),
                    budget: Some(budget),
                });
            }
            Ok(_) => {}
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %error,
                    "AI: budget check failed, not enqueueing investigation"
                );
                return Some(QueueingSkip {
                    code: BUDGET_CHECK_FAILED,
                    reason: BUDGET_CHECK_FAILED_REASON.to_string(),
                    budget: None,
                });
            }
        }
        self.reached_project_daily_limit(project_id, now)
            .await
            .map(|status| QueueingSkip {
                code: PROJECT_DAILY_LIMIT_REACHED,
                reason: project_daily_limit_message(&status),
                budget: None,
            })
    }

    async fn automatic_work_blocker(
        &self,
        project_id: Uuid,
        llm_provider_id: Option<Uuid>,
    ) -> Result<Option<&'static str>, DbError> {
        // The provider the work would use: a rule's pick, or what it falls back to
        // (`getProviderOrBalanceReason`).
        let provider = match llm_provider_id {
            Some(picked) => {
                self.decide_rule_llm_provider(project_id, picked)
                    .await
                    .provider_row
            }
            None => provider_for_project(self.providers.as_ref(), project_id).await?,
        };
        let Some(provider) = provider else {
            return Ok(Some(PROVIDER_MISSING));
        };
        let is_billed = self.usage.is_billing_enabled()
            && provider.is_global_llm
            && cost_per_million_tokens_for_call(&provider, false) > 0;
        if is_billed {
            // Credits Auto Recharge adds before the next call hold nothing back; one whose last
            // charge failed adds none until it may try the card again (`getAiBalanceBlocker`).
            if let Some(project) = self.projects.project_ai_row(project_id).await? {
                if project.ai_current_balance_in_usd_cents <= 0
                    && self.billing.auto_recharge_state(project_id, &project).await
                        != AutoRechargeState::Ready
                {
                    return Ok(Some(INSUFFICIENT_AI_BALANCE));
                }
            }
        }
        Ok(self
            .reached_project_daily_limit(project_id, Utc::now())
            .await
            .map(|_| PROJECT_DAILY_LIMIT_REACHED))
    }

    async fn decide_llm_provider(
        &self,
        project_id: Uuid,
        picked_provider_id: Option<Uuid>,
    ) -> RuleLlmProviderChoice {
        match picked_provider_id {
            Some(picked) => self.decide_rule_llm_provider(project_id, picked).await,
            None => RuleLlmProviderChoice::no_pick(),
        }
    }

    async fn reached_project_daily_limit(&self, project_id: Uuid) -> bool {
        AiService::reached_project_daily_limit(self, project_id, Utc::now())
            .await
            .is_some()
    }

    async fn reached_project_daily_limit_message(&self, project_id: Uuid) -> Option<String> {
        AiService::reached_project_daily_limit(self, project_id, Utc::now())
            .await
            .map(|status| project_daily_limit_message(&status))
    }

    async fn missing_provider_refusal_message(&self, project_id: Uuid) -> Option<String> {
        match provider_for_project(self.providers.as_ref(), project_id).await {
            Ok(Some(_)) => None,
            Ok(None) => Some(NO_LLM_PROVIDER_MESSAGE.to_owned()),
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %error,
                    "AI: could not check LLM provider for chat pre-check; not stopping"
                );
                None
            }
        }
    }

    async fn credits_refusal_message(&self, project_id: Uuid) -> Option<String> {
        let provider = match provider_for_project(self.providers.as_ref(), project_id).await {
            Ok(provider) => provider,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %error,
                    "AI: could not check LLM provider for chat AI credits pre-check; not stopping"
                );
                return None;
            }
        };
        if !is_billed_on(provider.as_ref(), self.usage.is_billing_enabled()) {
            return None;
        }
        let project = match self.projects.project_ai_row(project_id).await {
            Ok(Some(project)) => project,
            Ok(None) => return None,
            Err(error) => {
                tracing::error!(
                    %project_id,
                    %error,
                    "AI: could not check project AI credits for chat pre-check; not stopping"
                );
                return None;
            }
        };
        if project.ai_current_balance_in_usd_cents > 0 {
            return None;
        }
        let auto_state = self.billing.auto_recharge_state(project_id, &project).await;
        if auto_state == AutoRechargeState::Ready {
            return None;
        }
        AiCreditsUsedUpOwnerNotice::notify_if_first(
            self.projects.as_ref(),
            project_id,
            project.low_ai_balance_notification_sent_to_owners,
        )
        .await;
        Some(PROJECT_AI_CREDITS_USED_UP_MESSAGE.to_string())
    }

    async fn execute_with_logging(&self, request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        if request.incident_id.is_some() && request.alert_id.is_some() {
            return Err(DbError::BadData(BOTH_SUBJECTS_MESSAGE.to_string()));
        }
        // Every AI call comes through here, so the kill switch holds for every caller.
        let project = Self::assert_project_ai_enabled_on_row(
            self.projects.project_ai_row(request.project_id).await?,
        )?;
        let started_at = Utc::now();
        let provider = self.provider_of(&request).await?;
        if provider.llm_type.as_deref().is_none_or(str::is_empty) {
            return Err(DbError::BadData(
                LLM_PROVIDER_TYPE_NOT_CONFIGURED_MESSAGE.to_string(),
            ));
        }
        let model_name = model_name_for_call(&provider, request.use_fast_model);
        let cost_per_million_tokens =
            cost_per_million_tokens_for_call(&provider, request.use_fast_model);
        // What the model reads: an embedded image is billed as text it cannot read.
        let messages = if request.keep_embedded_data {
            request.messages.clone()
        } else {
            omit_embedded_data_from_messages(&request.messages)
                .messages
                .into_owned()
        };
        let mut log = log_of(
            &request,
            &provider,
            model_name.as_deref(),
            &messages,
            started_at,
        );
        // Billed only on OneUptime's provider, and only when the call has a per-token cost.
        let should_bill = self.usage.is_billing_enabled()
            && provider.is_global_llm
            && cost_per_million_tokens > 0;
        if let Some(refusal) = self
            .refusal_of(&request, &project, should_bill, started_at)
            .await?
        {
            return self.refuse(log, started_at, refusal).await;
        }
        let call_id = Uuid::new_v4().to_string();
        let record_content =
            request.record_content_in_telemetry != Some(false) && self.is_content_recording_on();
        let provider_type = provider.llm_type.clone().unwrap_or_default();
        let model_name_for_error = model_name.clone();
        let call = Call {
            provider: &provider,
            model_name,
            messages,
            should_bill,
            cost_per_million_tokens,
            started_at,
        };
        let span = span_of_call(model_name_for_error.as_deref());
        let failure = match self
            .send(&request, call, &mut log, &call_id, record_content)
            .instrument(span.clone())
            .await
        {
            Ok(answer) => {
                span.in_scope(note_success);
                return Ok(answer);
            }
            Err(failure) => failure,
        };
        // Only a safe first line of the provider's words is kept, without the provider's key:
        // every member reads AI Logs.
        let error_message = if request.store_error_details {
            let said = format_provider_error_for_log(
                &failure,
                model_name_for_error.as_deref(),
                LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS,
            );
            redact(&said, provider.api_key.as_slice())
        } else {
            LLM_LOG_PROVIDER_ERROR_WITHOUT_DETAILS.to_string()
        };
        log.status = LlmLogStatus::Error;
        log.status_message = Some(js_substring(&error_message, STATUS_MESSAGE_LENGTH));
        finish(&mut log, started_at);
        span.in_scope(|| {
            let attributes = LlmCallTelemetry::get_failure_attributes(&failure);
            self.telemetry.record_span_attributes(&call_id, attributes);
            let error_type = LlmCallTelemetry::get_error_type(&failure);
            note_failure(&error_type, &error_message, "");
        });
        drop(span);
        self.telemetry.record_metrics(build_gen_ai_metric_record(
            &provider_type,
            model_name_for_error.as_deref(),
            GenAiMetricOutcome::Error,
            log.duration_ms.unwrap_or(0),
            failure.usage().cloned(),
        ));
        self.logs.create_log(log).await?;
        Err(if !request.store_error_details {
            DbError::BadData(error_message)
        } else if request.is_error_kept {
            failure.into_db_error_saying(error_message)
        } else {
            failure.into_db_error()
        })
    }
}
