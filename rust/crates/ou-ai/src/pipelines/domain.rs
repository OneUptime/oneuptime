//! AI pipeline domain services and shared `AiState`.

#[cfg(any(test, feature = "testkit"))]
use crate::agentic::InMemoryObservabilityExecutor;
use crate::agentic::{AgenticStepRunner, LlmCompletionBackend, ObservabilityToolExecutor};
use crate::auto_remediation::pull_request_notes::PullRequestOpened;
use crate::billing::AiBilling;
use crate::code_fix::pull_request_opener::{self};
use crate::code_fix::suggested_fixes::SuggestedFixes;
use crate::code_fix::telemetry_scope::TelemetryScope;
use crate::code_task::RepositoryReaders;
use crate::external_mcp::check::ExternalMcpSettings;
use crate::external_mcp::store::ExternalMcpServerStore;
use crate::external_mcp::toolkit::ExternalMcpAccess;
#[cfg(any(test, feature = "testkit"))]
use crate::governance::AlwaysSucceedCharger;
use crate::governance::{
    get_daily_usage_lanes, untrusted_line, AIBillingService, AiDailyUsageCounter,
    AutoRechargeCharger, LlmLogEntry, LlmLogStatus, LlmLogStore, ProjectBillingState,
    AI_BALANCE_INSUFFICIENT_MESSAGE, AI_DISABLED_MESSAGE,
};
#[cfg(any(test, feature = "testkit"))]
use crate::llm::LLMClient;
use crate::llm::{DnsLookup, LLMProviderConfig, LlmType, SystemDnsLookup};
use crate::notifications::{
    AiCreditsUsedUpOwnerNotice, AiNotificationSender, NoopAiNotificationSender,
};
use crate::run_limits::{AiRunLimitsSource, PgAiRunLimitsReader};
use crate::service::ProjectLlm;
#[cfg(any(test, feature = "testkit"))]
use crate::store::InMemoryAiPipelinesStore;
use crate::store::{
    is_unowned_global_provider, AiLogStore, AiPipelineStore, LlmLogRecord,
    LlmLogStatus as StoreLlmLogStatus, LlmProviderStore, ProjectAiStore,
};
use crate::tokens::{count as count_ai_tokens, AiTokenUsageSum};
use crate::toolbox::{ClickHouseQueryClient, ProjectScopedToolExecutor};
use crate::AiError;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_base_api::AuthResolver;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::AtomicCacheBackend;
#[cfg(any(test, feature = "testkit"))]
use ou_cache::{DistributedLock, LocalCacheBackend};
use ou_code_host::github::app::GitHubApp;
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_security::{ClientIpResolver, WrongComponentKeyLimit};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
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
    pub(super) state: RwLock<(RemediationHandoffState, Option<String>)>,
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
    pub(super) held: RwLock<HashSet<String>>,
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
    pub(super) billing: AiBilling,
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
    pub(super) require_auth: bool,
    /// DNS resolver used for real SSRF validation of external MCP server and LLM provider URLs.
    pub(super) dns_lookup: Arc<dyn DnsLookup>,
    /// Optional PostgreSQL-backed live AI billing service wired in production.
    pub(super) live_billing: Option<AiBilling>,
    /// Optional PostgreSQL-backed project AI configuration store wired in production.
    pub(super) project_store: Option<Arc<dyn ProjectAiStore>>,
    /// Optional explicit `LlmLog` store for persisting pipeline LLM logs.
    pub(super) log_store: Option<Arc<dyn AiLogStore>>,
    /// Owner email and operator Slack sender for AI credits/billing notices.
    pub(super) notifier: Arc<dyn AiNotificationSender>,
    /// Base dashboard URL for AI settings links in owner notifications.
    pub(super) dashboard_url: Option<String>,
    /// Workspace messaging engine used to refresh kept Slack/Teams remediation messages in place
    /// when a fix is approved or dismissed (`#15545`).
    pub(super) workspace_messaging:
        Option<Arc<dyn ou_db_pg::workspace_messaging::WorkspaceMessaging>>,
    /// What the project's plan holds Ask AI's setup actions to before their card is shown.
    pub(super) plan_limits: crate::setup_actions::plan_limits::PlanLimits,
    /// Optional closed-loop MCP event publisher (`McpEventBroadcaster` bridge).
    pub(super) closed_loop_publisher: Option<Arc<dyn ClosedLoopEventPublisher>>,
    /// Optional PostgreSQL-backed AI first-responder hold releaser (`POST /ai-first-responder/page-now`, #14416).
    pub(super) first_responder_hold_releaser: Option<Arc<dyn AiFirstResponderHoldReleaser>>,
    /// Relays on-call policy runs created or released by AI routes into the record's feed (`#15932`).
    pub(super) run_feed: ou_db_pg::on_call_run_feed::OnCallRunFeedRelay,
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
    pub(super) github_app: Option<Arc<GitHubApp>>,
    /// The products the server has switched off (Node's `ServerProducts`): Ask AI's routes are
    /// refused while Ask AI is, and the investigation card's buttons while the incident's or
    /// alert's product is; without it, every product is on.
    pub(super) server_products: Option<ServerProducts>,
    /// What GitLab, Forgejo and Gitea are reached with, to open a fix's merge or pull
    /// request there through the repository's connection; none on a server that reaches
    /// them for nothing.
    pub(super) code_hosts: Option<pull_request_opener::CodeHosts>,
    /// Whether global Runners stay out of repositories reached with their connection's own
    /// token (OneUptime Cloud, or `GLOBAL_RUNNERS_CODE_FIX_GITHUB_ONLY`).
    pub(super) keeps_connection_tokens_off_global_runners: bool,
    /// Each run's limits per run, read from its project when it starts (Node's
    /// `AIRunLimitsReader`): set whenever the pipelines are on PostgreSQL, and given to the
    /// agentic runner and every investigation (#14466).
    pub(super) run_limits: Option<Arc<dyn AiRunLimitsSource>>,
    /// The projects' own MCP servers, read with their secrets, and the Runner jobs a server
    /// behind a Runner is reached with, for `POST /external-mcp-server/test`; without them no
    /// server is found.
    pub(super) external_mcp_store: Option<Arc<dyn ExternalMcpServerStore>>,
    /// What an AI provider account's API is asked through (`DataSourceHttpFetch`): the guarded
    /// transport on a server, a fake provider in tests. Without it no connection is tested.
    pub(super) llm_connector_transport: Option<Arc<dyn ou_security_connectors::ConnectorTransport>>,
    /// What a connection to a project's MCP server is made with; host names are looked up
    /// with [`AiState::with_dns_lookup`]'s resolver.
    pub(super) external_mcp_settings: ExternalMcpSettings,
    /// What the fix pull request of an investigation is read and queued with: Code's gate,
    /// repositories and runs. Without it, the card's fix routes say they are not wired here.
    pub(super) suggested_fixes: Option<SuggestedFixes>,
    /// What is told when a run's pull request is first recorded: the fix a task was asked from
    /// links it on its record's feed (`DeclaredCodeChanges.onPullRequestOpened`). Nothing is
    /// told without it.
    pub(super) pull_request_opened: Option<Arc<dyn PullRequestOpened>>,
    /// What a trial without a card is held back from (`ou_db_pg::trial_features`): testing a
    /// provider the project added. Nothing where no server composed it.
    pub(super) trial_gate: Arc<dyn TrialFeatureGate>,
    /// The different wrong keys each client sent for an AI agent or a Runner on the code-fix
    /// routes (`WrongComponentKeyLimit`): in the counter every server shares, in production,
    /// with the Runner routes' count.
    pub(super) wrong_keys: Arc<WrongComponentKeyLimit>,
    /// Who a wrong agent key is counted for (`TRUSTED_PROXY_HOPS`).
    pub(super) agent_client_ip: ClientIpResolver,
    /// Whether the server handed over the counter every server shares for `wrong_keys`.
    pub(super) wrong_keys_shared: bool,
    /// Where the repositories' lessons are kept, told to a coding agent with its task
    /// (`memoryBrief`); none tells none.
    pub(super) lesson_store: Option<crate::code_fix::lessons::store::LessonStore>,
    /// Where each person's reads of an AI fix's round and presses of Try again are counted
    /// (`AutoRemediationRoundRateLimit`): Valkey, which every server shares, in production; none
    /// counts nothing.
    pub(super) round_counters: Option<Arc<dyn AtomicCacheBackend>>,
    /// Whose telemetry someone may read (`ou-analytics-api`'s read scopes): what a citation's
    /// telemetry is held to when it is loaded again for someone who may read only some
    /// resources' (#14462). Without it, that telemetry is not loaded for them.
    pub(super) telemetry_read_scopes:
        Option<Arc<dyn crate::telemetry_read_scope::TelemetryReadScopes>>,
    /// Resolves which services a code-fix run's repository serves and caches per-run telemetry
    /// offers (`CodeAgentTelemetryScope`, #14464).
    pub(super) telemetry_scope: Option<Arc<TelemetryScope>>,
    /// Code tasks state used to start human-triggered deploy regression revert PRs
    /// (`POST /api/ai-insight/deploy-regression-revert`, #14466) and Ask AI data-security fixes.
    pub(super) code_tasks: Option<Arc<crate::code_task::CodeTaskApiState>>,
    /// Reads shipped commits and pull/merge requests for `get_change_details` (`#16581`).
    pub(crate) code_commits: Option<Arc<crate::code_host_commits::CodeHostCommits>>,
    /// Whether private RFC1918/ULA/CGNAT addresses are blocked for tenant-chosen LLM providers
    /// (`BILLING_ENABLED || DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, matching Node's
    /// `DataSourceEgressGuard`, #16577). Defaults to `true` (fail-closed).
    pub(super) block_private_addresses: bool,
    /// Enterprise product branding name source used when refreshing auto-remediation chat cards.
    pub(super) product_name: Option<Arc<dyn crate::code_webhooks::ProductNameSource>>,
    /// Enterprise features source used by setup actions (e.g. gating SCIM Push Groups locks).
    pub(super) enterprise_features: Option<Arc<dyn EnterpriseFeatures>>,
    /// Per-subject distributed lock semaphore used by `POST /api/auto-remediation/try-again`.
    pub(super) remediation_locks: Semaphore,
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
pub(super) fn observability_executor_without_postgres() -> Arc<dyn ObservabilityToolExecutor> {
    Arc::new(InMemoryObservabilityExecutor::with_defaults())
}

/// The observability tools of a state without PostgreSQL: the in-memory stand-in in test
/// builds, and an honest refusal in a server build (#14408).
#[cfg(not(any(test, feature = "testkit")))]
pub(super) fn observability_executor_without_postgres() -> Arc<dyn ObservabilityToolExecutor> {
    Arc::new(crate::agentic::UnavailableObservabilityExecutor)
}

/// Where each run's limits per run come from: the projects in `store`'s PostgreSQL, with the
/// Dashboard at `dashboard_url` for the link to the setting; none without PostgreSQL.
pub(super) fn run_limits_on(
    store: &dyn AiPipelineStore,
    dashboard_url: Option<String>,
) -> Option<Arc<dyn AiRunLimitsSource>> {
    store.pg_pool().map(|pool| {
        Arc::new(PgAiRunLimitsReader::new(pool.clone()).with_dashboard_url(dashboard_url))
            as Arc<dyn AiRunLimitsSource>
    })
}

/// The records in `store`'s PostgreSQL: through the server's own service, or, for a store that
/// holds none, through one with the store's key. None without PostgreSQL.
pub(super) fn records_of(store: &dyn AiPipelineStore) -> Option<Arc<PgService>> {
    if let Some(service) = store.pg_service().filter(|_| false) {
        return Some(service);
    }
    let mut config = PgServiceConfig::without_key();
    if let Some((secret, previous)) = store.encryption_keys() {
        config.encryption_secret = format!("not {secret}");
        config.previous_encryption_secret = previous.map(str::to_string);
    }
    let executor = SqlxPgExecutor::new(store.pg_pool()?.clone(), None);
    Some(Arc::new(PgService::new(Arc::new(executor), config)))
}

/// Resolves which services a code-fix run's repository serves on `store`'s PostgreSQL, reading
/// repository manifests through `github_app` when configured; none without PostgreSQL.
pub(super) fn build_default_telemetry_scope(
    store: &dyn AiPipelineStore,
    github_app: Option<Arc<GitHubApp>>,
) -> Option<Arc<TelemetryScope>> {
    let pool = store.pg_pool()?.clone();
    let db = records_of(store)?;
    let mut readers = RepositoryReaders::new(Arc::clone(&db));
    if let Some(app) = github_app {
        readers = readers.with_github_app(app);
    }
    Some(Arc::new(
        TelemetryScope::new(db, pool).with_readers(readers),
    ))
}

/// The agentic runner of these pipelines, which keeps each run to its project's limits.
pub(super) fn agentic_runner_for(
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
    /// and an in-memory pipeline store (test-only; production builds use
    /// [`Self::with_pipeline_store`]).
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(default_provider: LLMProviderConfig) -> Self {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let lock: Arc<dyn DistributedLock> = cache;
        let billing = Arc::new(AIBillingService::new(lock, Arc::new(AlwaysSucceedCharger)));
        let llm_client: Arc<dyn LlmCompletionBackend> = Arc::new(LLMClient::new());
        Self::with_backends(default_provider, billing, llm_client)
    }

    /// Creates an `AiState` with custom billing service and LLM completion backend,
    /// using an in-memory pipeline store (test-only; production builds use
    /// [`Self::with_pipeline_store`]).
    #[cfg(any(test, feature = "testkit"))]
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
            code_commits: None,
            block_private_addresses: true,
            product_name: None,
            enterprise_features: None,
            remediation_locks: Semaphore::in_process(),
        }
    }

    /// Rebuilds the live [`ProjectScopedToolExecutor`] when `self.observability_executor` is
    /// already the live toolbox on PostgreSQL, keeping ClickHouse, commit history, and
    /// telemetry read scopes in sync.
    fn rebuild_live_tool_executor(&mut self) {
        if !self.observability_executor.is_live_toolbox() {
            return;
        }
        let Some(pool) = self.pipeline_store.pg_pool() else {
            return;
        };
        let mut executor =
            ProjectScopedToolExecutor::new(pool.clone(), self.clickhouse_client.clone())
                .with_code_commits(self.code_commits.clone());
        if let Some(scopes) = &self.telemetry_read_scopes {
            executor = executor.with_telemetry_read_scopes(Arc::clone(scopes));
        }
        let executor: Arc<dyn ObservabilityToolExecutor> = Arc::new(executor);
        self.agentic_runner = Arc::new(agentic_runner_for(
            &self.llm_backend,
            &executor,
            self.run_limits.as_ref(),
        ));
        self.observability_executor = executor;
    }

    /// Attaches a commit-history reader so `get_change_details` fetches shipped commits, PRs,
    /// authors, and touched files from connected repositories (`#16581`).
    #[must_use]
    pub fn with_code_commits(
        mut self,
        code_commits: Arc<crate::code_host_commits::CodeHostCommits>,
    ) -> Self {
        self.code_commits = Some(code_commits);
        self.rebuild_live_tool_executor();
        self
    }

    /// Configures whether private-network addresses are blocked for tenant-chosen LLM providers
    /// in `POST /llm-provider/test` (`BILLING_ENABLED || DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`,
    /// #16577).
    #[must_use]
    pub fn with_block_private_addresses(mut self, block_private_addresses: bool) -> Self {
        self.block_private_addresses = block_private_addresses;
        self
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
        self.rebuild_live_tool_executor();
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
    pub(super) fn read_run_limits_from_the_store(&mut self) {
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

    /// Attaches the Enterprise product branding name source used when refreshing kept
    /// auto-remediation approval messages in Slack/Teams.
    #[must_use]
    pub fn with_product_name(
        mut self,
        product_name: Arc<dyn crate::code_webhooks::ProductNameSource>,
    ) -> Self {
        self.product_name = Some(product_name);
        self
    }

    /// Attaches the server's live [`EnterpriseFeatures`] so setup actions (such as
    /// `invite_people`'s SCIM Push Groups check) follow active Enterprise license state.
    #[must_use]
    pub fn with_enterprise_features(
        mut self,
        enterprise_features: Arc<dyn EnterpriseFeatures>,
    ) -> Self {
        self.enterprise_features = Some(enterprise_features);
        self
    }

    /// Attaches the distributed [`Semaphore`] used to serialize per-subject
    /// `POST /api/auto-remediation/try-again` evaluations across replicas.
    #[must_use]
    pub fn with_remediation_locks(mut self, locks: Semaphore) -> Self {
        self.remediation_locks = locks;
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
        self.clickhouse_client = Some(client);
        self.rebuild_live_tool_executor();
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
            run_feed: self.run_feed.clone(),
            code_tasks: self.code_tasks.clone(),
            enterprise_features: self.enterprise_features.clone(),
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

    pub(super) fn auth_required(&self) -> bool {
        self.require_auth || self.auth_resolver.is_some()
    }

    /// Registers an enabled project with balance so pipeline routes can run for it.
    pub fn register_project(&self, project_id: impl Into<String>, balance_usd_cents: i64) {
        self.billing
            .upsert_project(ProjectBillingState::enabled(project_id, balance_usd_cents));
    }

    /// Checks `Project.enableAi`, balance, and daily budget lanes for `(project_id, feature)`.
    pub(super) async fn gate_ai_call(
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
    pub(super) async fn record_usage_and_log_with_timing(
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

#[cfg(test)]
#[path = "domain_tests.rs"]
mod coverage_tests;
