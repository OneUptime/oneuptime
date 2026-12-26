//! Where OneUptime AI keeps its records: the AI columns of a project's row, its LLM
//! providers and its AI Logs, over the tables Node's release has (`Project`, `LlmProvider`,
//! `LlmLog`), read and written as Node's `ProjectService`, `LlmProviderService` and
//! `LlmLogService` read and write them.
//!
//! Each store is a trait, kept in memory ([`memory`]) for tests and in PostgreSQL ([`pg`])
//! for the server; what Node's services decide over their reads (which provider a project
//! uses, which may be chosen) is decided here, once, over either.

#[cfg(any(test, feature = "testkit"))]
pub mod memory;
pub mod pg;
pub mod pipelines;
#[cfg(any(test, feature = "testkit"))]
pub mod pipelines_memory;
pub mod pipelines_pg;

pub use pipelines::{
    split_repository, truncate_chars, AiAgentRecord, AiInsightAction, AiInsightHighlightRow,
    AiInsightRecord, AiPipelineStore, AiRunEventRecord, AiRunRecord, AiRunUpdate,
    AppendRunEventInput, ApprovalDecisionInput, ApprovalDecisionRecord,
    AutoRemediationDecisionRecord, AutoRemediationSuggestionRecord,
    AutoRemediationSuggestionUpdate, BeginInvestigationInput, CodeFixAgentSource, CodeFixClaimer,
    CodeFixExceptionDetails, CodeFixRepositoryRecord, CodeFixRunEnd, CodeWorkerKind,
    CompleteInvestigationInput, ConversationMessageRecord, ConversationRecord,
    CreateConversationMessageInput, PullRequestRecord, RepositoryRunnerDecision,
    SecurityCaseAiActionRecord, SecurityCaseEvidenceRecord, UpsertConversationInput,
    CODE_REPOSITORY_RUNNER_TOKEN_REFUSAL,
};
#[cfg(any(test, feature = "testkit"))]
pub use pipelines_memory::InMemoryAiPipelinesStore;
pub use pipelines_pg::PgAiPipelinesStore;

use std::fmt;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use serde_json::Value;
use uuid::Uuid;

use crate::governance::AiRunLimitSettings;
use crate::owner_notices::{AiDailyLimitNotice, AiRechargeFailedNotice};
use crate::tokens::AiTokenUsageSum;

/// The AI columns of a project's row, as `AIService` and `AIBillingService` read them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectAiRow {
    /// The project's AI kill switch (`enableAi`, NOT NULL DEFAULT true).
    pub enable_ai: bool,
    /// What is left of its AI credits (`aiCurrentBalanceInUSDCents`).
    pub ai_current_balance_in_usd_cents: i64,
    /// Whether Auto Recharge is on (`enableAutoRechargeAiBalance`).
    pub enable_auto_recharge_ai_balance: bool,
    /// What Auto Recharge adds (`autoAiRechargeByBalanceInUSD`).
    pub auto_ai_recharge_by_balance_in_usd: i64,
    /// The balance it adds at (`autoRechargeAiWhenCurrentBalanceFallsInUSD`).
    pub auto_recharge_ai_when_current_balance_falls_in_usd: i64,
    /// Whether the owners were told the credits ran low
    /// (`lowAiBalanceNotificationSentToOwners`).
    pub low_ai_balance_notification_sent_to_owners: bool,
    /// The project's daily token limit (`aiDailyTokenLimit`).
    pub ai_daily_token_limit: Option<i64>,
    /// Its daily spend limit, in US dollars (`aiDailySpendLimitInUSD`).
    pub ai_daily_spend_limit_in_usd: Option<i64>,
    /// When the token limit last stopped its AI (`aiDailyTokenLimitReachedAt`).
    pub ai_daily_token_limit_reached_at: Option<DateTime<Utc>>,
    /// When the spend limit last did (`aiDailySpendLimitReachedAt`).
    pub ai_daily_spend_limit_reached_at: Option<DateTime<Utc>>,
    /// The incident lane's daily autonomous token limit
    /// (`incidentAiDailyAutonomousTokenLimit`).
    pub incident_ai_daily_autonomous_token_limit: Option<i64>,
    /// The alert lane's (`alertAiDailyAutonomousTokenLimit`).
    pub alert_ai_daily_autonomous_token_limit: Option<i64>,
}

/// A new project's AI columns: the defaults Node's columns have.
impl Default for ProjectAiRow {
    fn default() -> Self {
        Self {
            enable_ai: true,
            ai_current_balance_in_usd_cents: 0,
            enable_auto_recharge_ai_balance: false,
            auto_ai_recharge_by_balance_in_usd: 20,
            auto_recharge_ai_when_current_balance_falls_in_usd: 10,
            low_ai_balance_notification_sent_to_owners: false,
            ai_daily_token_limit: None,
            ai_daily_spend_limit_in_usd: None,
            ai_daily_token_limit_reached_at: None,
            ai_daily_spend_limit_reached_at: None,
            incident_ai_daily_autonomous_token_limit: None,
            alert_ai_daily_autonomous_token_limit: None,
        }
    }
}

/// A project owner user who receives billing and AI limit emails (`ProjectService.getOwners`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectOwnerRecipient {
    /// Owner's user id.
    pub user_id: Uuid,
    /// Owner's email address.
    pub email: String,
    /// Owner's display name, when set.
    pub name: Option<String>,
}

/// What charging a project for AI credits reads of its row (`AIBillingService.chargeAndCredit`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectBillingDetails {
    /// The project's name, for the owners' and the operator's notices.
    pub name: Option<String>,
    /// Its customer at the payment provider (`paymentProviderCustomerId`).
    pub payment_provider_customer_id: Option<String>,
    /// The cloud marketplace it is billed through, if any (`billingMarketplace`).
    pub billing_marketplace: Option<String>,
    /// Whether its invoices are sent by email (`sendInvoicesByEmail`).
    pub send_invoices_by_email: bool,
    /// Who they are sent to (`financeAccountingEmail`, a list).
    pub finance_accounting_email: Option<String>,
    /// Name of the owner who created the project (`createdOwnerName`), for operator Slack notices.
    pub created_owner_name: Option<String>,
    /// Email of the owner who created the project (`createdOwnerEmail`), for operator Slack notices.
    pub created_owner_email: Option<String>,
}

/// The AI columns of the `Project` table.
#[async_trait]
pub trait ProjectAiStore: Send + Sync + fmt::Debug {
    /// The AI columns of the project `project_id`; `None` when there is no such project (or it
    /// was deleted).
    async fn project_ai_row(&self, project_id: Uuid) -> Result<Option<ProjectAiRow>, DbError>;

    /// What the project `project_id` set for each of its AI runs (`AIRunLimitsReader.read`);
    /// `None` when there is no such project, or the store keeps no project rows: its runs get
    /// the defaults, no cap and the default time limit, as Node runs a project it cannot read.
    async fn project_run_limit_settings(
        &self,
        _project_id: Uuid,
    ) -> Result<Option<AiRunLimitSettings>, DbError> {
        Ok(None)
    }

    /// What charging the project reads of its row; `None` when there is no such project.
    async fn project_billing_details(
        &self,
        project_id: Uuid,
    ) -> Result<Option<ProjectBillingDetails>, DbError>;

    /// Takes `amount_in_usd_cents` off the project's AI credits in one statement, so calls
    /// billed at once each take theirs (`ProjectService.deductAiBalanceInUSDCents`). The
    /// balance may go below 0.
    async fn deduct_ai_balance(
        &self,
        project_id: Uuid,
        amount_in_usd_cents: i64,
    ) -> Result<(), DbError>;

    /// Adds `amount_in_usd_cents` to the project's AI credits in one statement, and marks its
    /// owners as not told the credits ran low, failed to recharge or are not enabled, so they
    /// are told again next time (`AIBillingService.chargeAndCredit`).
    async fn credit_ai_balance(
        &self,
        project_id: Uuid,
        amount_in_usd_cents: i64,
    ) -> Result<(), DbError>;

    /// Atomically claims the once-per-refill `lowAiBalanceNotificationSentToOwners` flag
    /// (`ProjectService.claimAiCreditsUsedUpNotice`), and writes down with it that the project's
    /// owners are owed an email. Returns `true` ONLY for the first caller that transitions it from
    /// `false` to `true` on a non-deleted project.
    async fn claim_ai_credits_used_up_notice(&self, _project_id: Uuid) -> Result<bool, DbError> {
        Ok(false)
    }

    /// Atomically marks the project's daily AI limit `reached` as reached today (`now`) if it has
    /// not yet been marked today (`ProjectService.markAiDailyLimitReached`), and writes down with
    /// it that the project's owners are owed an email. Returns `true` ONLY for the first caller
    /// that writes the UTC day's timestamp.
    async fn mark_ai_daily_limit_reached(
        &self,
        _reached: &AiDailyLimitNotice,
        _now: DateTime<Utc>,
    ) -> Result<bool, DbError> {
        Ok(false)
    }

    /// Writes down that the project's owners are owed an email about an Auto Recharge that failed.
    async fn owe_recharge_failed_notice(
        &self,
        _notice: &AiRechargeFailedNotice,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Records that owners were notified of a failed AI balance auto-recharge
    /// (`failedAiBalanceChargeNotificationSentToOwners = true`).
    async fn mark_failed_ai_balance_charge_notified(
        &self,
        _project_id: Uuid,
    ) -> Result<(), DbError> {
        Ok(())
    }

    /// Atomically claims `notEnabledAiNotificationSentToOwners` once per refill.
    async fn claim_not_enabled_ai_notice(&self, _project_id: Uuid) -> Result<bool, DbError> {
        Ok(false)
    }

    /// Accepted project-owner recipients for `project_id` (`ProjectService.getOwners`).
    async fn project_owner_recipients(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<ProjectOwnerRecipient>, DbError> {
        Ok(Vec::new())
    }

    /// Resolves the LLM provider for a pipeline call when backed by a unified AI store.
    async fn resolve_pipeline_provider(
        &self,
        _project_id: Uuid,
    ) -> Result<Option<LlmProviderRecord>, DbError> {
        Ok(None)
    }

    /// Persists an `LlmLog` row for a pipeline call when backed by a unified AI store.
    async fn record_pipeline_llm_log(&self, _log: LlmLogRecord) -> Result<Option<Uuid>, DbError> {
        Ok(None)
    }
}

/// An LLM provider, as `LlmProviderService` reads one to call it or list it.
#[derive(Clone, Default, PartialEq)]
pub struct LlmProviderRecord {
    /// Its id.
    pub id: Uuid,
    /// The project that owns it; `None` for a global provider no project owns.
    pub project_id: Option<Uuid>,
    /// Its name.
    pub name: Option<String>,
    /// Its description.
    pub description: Option<String>,
    /// Its type (`LlmType`: `OpenAI`, `Anthropic`, ...).
    pub llm_type: Option<String>,
    /// Its API key, decrypted.
    pub api_key: Option<String>,
    /// Its base URL.
    pub base_url: Option<String>,
    /// Its model.
    pub model_name: Option<String>,
    /// The model its short calls run on (`fastModelName`).
    pub fast_model_name: Option<String>,
    /// How long a request to it may take.
    pub request_timeout_in_seconds: Option<i64>,
    /// What every request to it carries beside the prompt (`additionalParams`).
    pub additional_params: Option<Value>,
    /// Whether every project may use it (`isGlobalLlm`).
    pub is_global_llm: bool,
    /// Whether it is its project's default (`isDefault`).
    pub is_default: bool,
    /// What a million of its tokens cost, billed (`costPerMillionTokensInUSDCents`).
    pub cost_per_million_tokens_in_usd_cents: Option<i64>,
    /// What a million of its fast model's tokens cost.
    pub fast_model_cost_per_million_tokens_in_usd_cents: Option<i64>,
}

/// Its key is never printed.
impl fmt::Debug for LlmProviderRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LlmProviderRecord")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("name", &self.name)
            .field("llm_type", &self.llm_type)
            .field("model_name", &self.model_name)
            .field("is_global_llm", &self.is_global_llm)
            .field("is_default", &self.is_default)
            .finish_non_exhaustive()
    }
}

/// The `LlmProvider` table, read as OneUptime (`props: { isRoot: true }`).
#[async_trait]
pub trait LlmProviderStore: Send + Sync + fmt::Debug {
    /// A provider of the project marked its default (`{ projectId, isDefault: true }`).
    async fn project_default_provider(
        &self,
        project_id: Uuid,
    ) -> Result<Option<LlmProviderRecord>, DbError>;

    /// A global provider no project owns (`{ projectId: isNull, isGlobalLlm: true }`).
    async fn unowned_global_provider(&self) -> Result<Option<LlmProviderRecord>, DbError>;

    /// The provider `id`, whoever owns it.
    async fn provider_by_id(&self, id: Uuid) -> Result<Option<LlmProviderRecord>, DbError>;

    /// The project's own providers, its default first, then by name.
    async fn project_providers(&self, project_id: Uuid) -> Result<Vec<LlmProviderRecord>, DbError>;

    /// The global providers no project owns, by name.
    async fn unowned_global_providers(&self) -> Result<Vec<LlmProviderRecord>, DbError>;

    /// Every provider marked global, a project's included (`{ isGlobalLlm: true }`): what
    /// Settings → AI lists as the shared providers.
    async fn global_providers(&self) -> Result<Vec<LlmProviderRecord>, DbError>;

    /// The project's own provider (`LlmProviderService.getProjectOwnedLlmProvider`): its
    /// default, else another of its own - the oldest, where the store knows when each was
    /// added, as [`pg::PgAiStore`] does; else the first of [`Self::project_providers`].
    async fn project_owned_provider(
        &self,
        project_id: Uuid,
    ) -> Result<Option<LlmProviderRecord>, DbError> {
        if let Some(provider) = self.project_default_provider(project_id).await? {
            return Ok(Some(provider));
        }
        Ok(self.project_providers(project_id).await?.into_iter().next())
    }
}

/// The provider a coding agent's calls use (`getLlmProviderForMeteredAgentPath`): the
/// project's own ([`LlmProviderStore::project_owned_provider`]), else a global provider no
/// project owns.
pub async fn provider_for_metered_agent_path(
    store: &dyn LlmProviderStore,
    project_id: Uuid,
) -> Result<Option<LlmProviderRecord>, DbError> {
    match store.project_owned_provider(project_id).await? {
        Some(provider) => Ok(Some(provider)),
        None => store.unowned_global_provider().await,
    }
}

/// The provider a project's AI uses (`LlmProviderService.getLLMProviderForProject`): its
/// default, else a global provider no project owns.
pub async fn provider_for_project(
    store: &dyn LlmProviderStore,
    project_id: Uuid,
) -> Result<Option<LlmProviderRecord>, DbError> {
    match store.project_default_provider(project_id).await? {
        Some(provider) => Ok(Some(provider)),
        None => store.unowned_global_provider().await,
    }
}

/// The provider a call uses (`LlmProviderService.getProviderForChat`): the one the caller
/// chose, `llm_provider_id`, when it names one the project may use; else the project's
/// (`provider_for_project`). A chosen id that is not a UUID, or names a provider that is gone
/// or another project's, falls back.
pub async fn provider_for_chat(
    store: &dyn LlmProviderStore,
    project_id: Uuid,
    llm_provider_id: Option<&str>,
) -> Result<Option<LlmProviderRecord>, DbError> {
    if let Some(id) = llm_provider_id.and_then(parse_uuid) {
        if let Some(provider) = usable_provider(store, project_id, id).await? {
            return Ok(Some(provider));
        }
    }
    provider_for_project(store, project_id).await
}

/// The provider `id`, when `project_id` may use it (`isProviderUsableByProject`): one of its own
/// or a global one. None for one that is gone, or another project's.
pub(crate) async fn usable_provider(
    store: &dyn LlmProviderStore,
    project_id: Uuid,
    id: Uuid,
) -> Result<Option<LlmProviderRecord>, DbError> {
    let provider = store.provider_by_id(id).await?;
    Ok(provider.filter(|provider| is_provider_usable_by(provider, project_id)))
}

/// The providers a member can choose from (`getSelectableProvidersForProject`): the project's
/// own, then the global ones no project owns.
pub async fn selectable_providers(
    store: &dyn LlmProviderStore,
    project_id: Uuid,
) -> Result<Vec<LlmProviderRecord>, DbError> {
    let read = tokio::try_join!(
        store.project_providers(project_id),
        store.unowned_global_providers()
    );
    let (own, global) = read?;
    Ok(own.into_iter().chain(global).collect())
}

/// Whether `project_id` may use `provider` (`isProviderUsableBy`): every project may use a
/// global provider, and a project its own.
pub fn is_provider_usable_by(provider: &LlmProviderRecord, project_id: Uuid) -> bool {
    provider.is_global_llm || provider.project_id == Some(project_id)
}

/// Whether `provider` is a global provider no project owns (`isUnownedGlobalProvider`): its
/// address comes from the server's own settings, so it may reach private addresses.
pub fn is_unowned_global_provider(provider: &LlmProviderRecord) -> bool {
    provider.is_global_llm && provider.project_id.is_none()
}

/// `text` as a UUID, as Node's `ObjectID.isValidUUID` reads one.
pub fn parse_uuid(text: &str) -> Option<Uuid> {
    let is_uuid = text.len() == 36
        && text.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        });
    is_uuid.then(|| Uuid::parse_str(text).ok()).flatten()
}

/// How an AI call ended (`LlmLogStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LlmLogStatus {
    /// It answered.
    Success,
    /// It failed.
    Error,
    /// It was refused: the project's AI credits are used up.
    InsufficientBalance,
    /// It was refused: a daily limit or budget was reached.
    BudgetExceeded,
}

impl LlmLogStatus {
    /// The status as the `status` column holds it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "Success",
            Self::Error => "Error",
            Self::InsufficientBalance => "Insufficient Balance",
            Self::BudgetExceeded => "Budget Exceeded",
        }
    }
}

/// An AI Log row (`LlmLog`), as `AIService.executeWithLogging` writes one per call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlmLogRecord {
    /// The project the call was made for.
    pub project_id: Uuid,
    /// The provider it went to.
    pub llm_provider_id: Option<Uuid>,
    /// The provider's name.
    pub llm_provider_name: Option<String>,
    /// The provider's type.
    pub llm_type: Option<String>,
    /// The model that answered, or was asked.
    pub model_name: Option<String>,
    /// Whether the provider is a global one.
    pub is_global_provider: bool,
    /// What the call cost, billed.
    pub cost_in_usd_cents: i64,
    /// What a million tokens cost when it was billed.
    pub cost_per_million_tokens_in_usd_cents: Option<i64>,
    /// Whether it was billed to the project's AI credits.
    pub was_billed: bool,
    /// How it ended.
    pub status: LlmLogStatus,
    /// Why, when it did not answer.
    pub status_message: Option<String>,
    /// What asked for it (`AILogRequest.feature`).
    pub feature: Option<String>,
    /// The start of its prompt.
    pub request_prompt: Option<String>,
    /// The start of its answer.
    pub response_preview: Option<String>,
    /// The incident it was about.
    pub incident_id: Option<Uuid>,
    /// The alert it was about.
    pub alert_id: Option<Uuid>,
    /// The scheduled maintenance it was about.
    pub scheduled_maintenance_id: Option<Uuid>,
    /// Who asked.
    pub user_id: Option<Uuid>,
    /// The AI run it was part of.
    pub ai_run_id: Option<Uuid>,
    /// When it was sent.
    pub request_started_at: Option<DateTime<Utc>>,
    /// When it ended.
    pub request_completed_at: Option<DateTime<Utc>>,
    /// How long it took.
    pub duration_ms: Option<i64>,
    /// Its tokens.
    pub total_tokens: i64,
    /// The tokens of its answer.
    pub completion_tokens: i64,
    /// The tokens read from the provider's prompt cache.
    pub cached_input_tokens: i64,
    /// The tokens written to it.
    pub cache_creation_tokens: i64,
}

impl LlmLogRecord {
    /// A row of `project_id` that ended as `status`, with nothing else known yet.
    pub fn new(project_id: Uuid, status: LlmLogStatus) -> Self {
        Self {
            project_id,
            llm_provider_id: None,
            llm_provider_name: None,
            llm_type: None,
            model_name: None,
            is_global_provider: false,
            cost_in_usd_cents: 0,
            cost_per_million_tokens_in_usd_cents: None,
            was_billed: false,
            status,
            status_message: None,
            feature: None,
            request_prompt: None,
            response_preview: None,
            incident_id: None,
            alert_id: None,
            scheduled_maintenance_id: None,
            user_id: None,
            ai_run_id: None,
            request_started_at: None,
            request_completed_at: None,
            duration_ms: None,
            total_tokens: 0,
            completion_tokens: 0,
            cached_input_tokens: 0,
            cache_creation_tokens: 0,
        }
    }
}

/// A day's usage: each model's tokens, and the cents billed for them (`AiDayUsage`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AiDayUsage {
    /// Each model's tokens.
    pub by_model: Vec<AiTokenUsageSum>,
    /// The cents billed (`wasBilled` rows' `costInUSDCents`).
    pub billed_cost_in_usd_cents: i64,
}

/// What one run's model calls have used, from its own AI Logs
/// (`LlmLogService.getRunCompletionUsage`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RunCompletionUsage {
    /// Its model calls: one AI Log each, answered or not.
    pub completion_calls: u64,
    /// The tokens the model wrote for it (`completionTokens`).
    pub output_tokens: u64,
    /// Each model's tokens, to count as OneUptime counts them (`AiTokenCount`).
    pub by_model: Vec<AiTokenUsageSum>,
}

impl RunCompletionUsage {
    /// The run's tokens, as OneUptime counts them.
    pub fn tokens(&self) -> u64 {
        crate::tokens::count_all(&self.by_model)
    }
}

/// Which AI Logs a lane's usage counts (`TokensUsedQuery`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokensUsedQuery {
    /// The project.
    pub project_id: Uuid,
    /// Rows written from this moment on.
    pub since: DateTime<Utc>,
    /// The features whose calls count.
    pub features: Vec<String>,
    /// Counts the incident lane.
    pub incident_id: Option<Uuid>,
    /// Counts the alert lane.
    pub alert_id: Option<Uuid>,
    /// Features whose calls about no record count in the incident lane.
    pub legacy_incident_features: Vec<String>,
    /// Features whose calls about no record count in the alert lane.
    pub legacy_alert_features: Vec<String>,
}

/// The `LlmLog` table.
#[async_trait]
pub trait AiLogStore: Send + Sync + fmt::Debug {
    /// Writes `log` as OneUptime (`LlmLogService.create`, `isRoot`); its id.
    async fn create_log(&self, log: LlmLogRecord) -> Result<Uuid, DbError>;

    /// Every call of the project since `since`, by model, and the cents billed
    /// (`LlmLogService.getProjectUsageByModelSince`).
    async fn project_usage_by_model_since(
        &self,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<AiDayUsage, DbError>;

    /// The calls of `query`'s lane, by model: `query` names one lane at most and some
    /// features (see [`tokens_used_by_model_since`]).
    async fn lane_usage_by_model_since(
        &self,
        query: &TokensUsedQuery,
    ) -> Result<Vec<AiTokenUsageSum>, DbError>;

    /// What the run `ai_run_id`'s model calls have used, from its AI Logs
    /// (`LlmLogService.getRunCompletionUsage`).
    async fn run_completion_usage(&self, ai_run_id: Uuid) -> Result<RunCompletionUsage, DbError>;
}

/// Asking for both lanes at once (`getTokensUsedByModelSince`).
pub const BOTH_LANES_MESSAGE: &str =
    "An LLM usage query cannot select both the incident and alert lanes.";

/// The tokens of `query`'s lane since its moment, by model
/// (`LlmLogService.getTokensUsedByModelSince`): none for no feature; both lanes at once is
/// refused.
pub async fn tokens_used_by_model_since(
    store: &dyn AiLogStore,
    query: &TokensUsedQuery,
) -> Result<Vec<AiTokenUsageSum>, DbError> {
    if query.incident_id.is_some() && query.alert_id.is_some() {
        return Err(DbError::BadData(BOTH_LANES_MESSAGE.to_string()));
    }
    if query.features.is_empty() {
        return Ok(Vec::new());
    }
    store.lane_usage_by_model_since(query).await
}
