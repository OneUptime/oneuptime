//! Shared domain models, trait-based storage/provider interfaces, and
//! in-memory test implementations (behind the `testkit` feature) for `ou-domain-platform`.

#[cfg(any(test, feature = "testkit"))]
mod in_memory;
mod models;
mod traits;

#[cfg(any(test, feature = "testkit"))]
pub use in_memory::*;
pub use models::*;
pub use traits::*;

use crate::calendar_feed_cache::CalendarFeedCache;
use crate::live_data_source::{clickhouse_config_from_settings, LiveDataSourceExecutor};
use crate::rule_run::RuleRuns;
use crate::security_connections::SecurityConnections;
use crate::status_page_content::{StatusPageGenerations, StatusPageReads};
use crate::status_page_subscribers::{
    LiveSubscriberNotifier, LiveSubscriberNotifierParts, SubscriberMessageLimits,
};
use crate::topology::TopologyReads;
use crate::PlatformError;
use chrono::{DateTime, Utc};
use ou_analytics_api::scope::SnappedWindowCache;
use ou_analytics_api::telemetry_api::VariableValues;
use ou_base_api::{AuthResolver, SubscriptionPlan};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_config::{ConfigWarning, DatastoreConfig, EnvSource};
use ou_db_ch::ClickHouseConfig;
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::page_addresses::PageAddresses;
use ou_db_pg::server_products::{
    off_product_of_record_table, parse_server_products_starting_value, product_off_message,
    server_products_off, OffProduct, ProductKey, ServerProductOffReason, ServerProducts,
    SERVER_PRODUCTS_ENV_VAR,
};
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::{
    find_table, operational_wildcard_for, AuditEmitter, DatabaseRequestType, ModelEventEmitters,
    PgService, PgServiceConfig, PlanType, RbacEngine, RealtimeEventEmitter, SqlxPgExecutor,
    WorkflowTriggerEmitter,
};
use ou_domain_core::message_limits::{MessageLimitConfig, MessageLimits};
use ou_domain_incidents::responders::Responders;
use ou_http_kit::ssrf::SsrfPolicy;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_notifications::custom_channel::webhook_ssrf_policy;
use ou_notifications::email_service::MailService;
use ou_notifications::on_call_answers::OnCallKeypadAnswersRelay;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_user_groups::WorkspaceUserGroupSync;
use ou_security::malware_scan::{MalwareScanner, CLAMAV_DEFAULT_PORT};
use ou_security::{
    CaptchaVerifier, ClientIpResolver, FormRateLimit, FormRateLimitConfig, InMemoryRateLimitStore,
    OnCallCalendarFeedRateLimit, OnCallCalendarFeedRateLimitConfig, PublicDashboardRateLimit,
    PublicDashboardRateLimitConfig, RateLimitStore,
};
use ou_wire::ExceptionCode;
use ou_workers::external_calendars::{ExternalCalendarReader, LinkAccess, LinkSecrets};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::sync::Semaphore;

// ============================================================================
// Authentication / Caller Principal
// ============================================================================

/// Kind of credential that authenticated the request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CredentialKind {
    /// Interactive human user session (cookie/JWT).
    HumanSession,
    /// Project API key (`apikey` header).
    ApiKey,
    /// Master API key.
    MasterApiKey,
}

/// Who is calling, as the caller layer (`crate::caller`) verified it from the
/// request's credentials.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallerPrincipal {
    /// Credential kind.
    pub kind: CredentialKind,
    /// Authenticated user ID (present for human sessions).
    pub user_id: Option<String>,
    /// The user's name. Node reads it from the user's record, which no store
    /// here holds yet, so the caller layer leaves it `None`.
    pub user_name: Option<String>,
    /// Active project/tenant ID (`tenantid` header).
    pub project_id: Option<String>,
    /// Permissions an allow row grants in the project, on any of its records.
    pub permissions: HashSet<String>,
    /// Permissions an allow row grants on every record of the project, not
    /// narrowed to labels or to the caller's own records.
    pub project_wide_permissions: HashSet<String>,
    /// Permissions a block row takes away on every record of the project.
    pub blocked_permissions: HashSet<String>,
    /// Permissions a block row takes away on records with some labels.
    pub label_blocked_permissions: HashSet<String>,
    /// An instance master admin (their session, or the master API key), whom
    /// Node lets do anything.
    pub is_master_admin: bool,
    /// Whether the caller has project membership.
    pub is_project_member: bool,
    /// Optional read-only credential flag (e.g., read-only MCP token).
    pub is_read_only: bool,
}

impl CallerPrincipal {
    /// Returns `true` if caller holds `ProjectOwner` or `ProjectAdmin`, or is a master admin.
    pub fn is_owner_or_admin(&self) -> bool {
        self.is_master_admin
            || self.permissions.contains("ProjectOwner")
            || self.permissions.contains("ProjectAdmin")
    }

    /// Whether the caller may `op` records of `table_name` (Node's table-level
    /// check, `ModelPermission`): a permission the table accepts for `op` (or
    /// its operational wildcard), and none of those blocked on every record.
    /// A master admin may do anything; a table this build does not know is
    /// refused.
    pub fn may(&self, table_name: &str, op: DatabaseRequestType) -> bool {
        if self.is_master_admin {
            return true;
        }
        let Some(table) = find_table(table_name) else {
            return false;
        };
        let accepted = RbacEngine::table_permissions(table, op);
        let wildcard = operational_wildcard_for(table, op);
        !accepted.is_empty()
            && !accepted
                .iter()
                .any(|permission| self.blocked_permissions.contains(*permission))
            && (accepted
                .iter()
                .any(|permission| self.permissions.contains(*permission))
                || wildcard.is_some_and(|permission| {
                    self.permissions.contains(permission)
                        && !self.blocked_permissions.contains(permission)
                }))
    }

    /// Whether every record of `table_name` in the project is the caller's to
    /// read (`DatabaseService.readsEveryRecordInProject`): a permission the
    /// table accepts for reading (or its operational read wildcard) reaches
    /// the whole project, and no block row narrows it.
    pub fn reads_every_record_of(&self, table_name: &str) -> bool {
        if self.is_master_admin {
            return true;
        }
        let Some(table) = find_table(table_name) else {
            return false;
        };
        let accepted = table.read_permissions();
        let wildcard = operational_wildcard_for(table, DatabaseRequestType::Read);
        let is_blocked = |permission: &str| {
            self.blocked_permissions.contains(permission)
                || self.label_blocked_permissions.contains(permission)
        };
        !accepted.is_empty()
            && !accepted.iter().any(|permission| is_blocked(permission))
            && (accepted
                .iter()
                .any(|permission| self.project_wide_permissions.contains(*permission))
                || wildcard.is_some_and(|permission| {
                    self.project_wide_permissions.contains(permission) && !is_blocked(permission)
                }))
    }
}

// ============================================================================
// Configuration
// ============================================================================

/// Installation and runtime configuration for `ou-domain-platform`.
#[derive(Debug)]
pub struct PlatformConfig {
    /// Public HTTP protocol (`"http"` or `"https"`).
    pub http_protocol: String,
    /// Public host (e.g., `"oneuptime.com"`).
    pub host: String,
    /// Encryption secret used for encrypting calendar feed tokens for `/current`.
    pub encryption_secret: String,
    /// The installation's token signing key (Node's `TokenSigningKey.get()`):
    /// the operator's `ENCRYPTION_SECRET` when it is set to something of
    /// their own, else the installation's generated key. Every token and
    /// proof one server signs, another checks with it: the master password's
    /// cookie, a custom domain's readiness proof.
    pub token_signing_key: String,
    /// Enables 3-day billing TTL on `ShortLink`.
    pub is_billing_enabled: bool,
    /// The encryption secret before the last rotation
    /// (`ENCRYPTION_SECRET_PREVIOUS`): a hash made under it still verifies.
    pub previous_encryption_secret: Option<String>,
    /// Whether this installation orders free certificates for custom
    /// domains itself (`issuesFreeCustomDomainCertificates()`): then a
    /// domain is linked to only once its certificate is in.
    pub issues_free_custom_domain_certificates: bool,
    /// Kill switch (`DISABLE_ON_CALL_CALENDAR_FEED`) returning 503 + `Retry-After`.
    pub disable_on_call_calendar_feed: AtomicBool,
    /// Max concurrent `.ics` calendar feed renders (default `4`).
    pub calendar_render_concurrency: usize,
    /// Retry-After seconds returned on kill switch or render cap.
    pub calendar_kill_switch_retry_after_secs: u64,
    /// How the client's address is read (`TRUSTED_PROXY_HOPS`): from the
    /// trusted, right-hand end of `X-Forwarded-For`.
    pub client_ip: ClientIpResolver,
    /// Deterministic clock override for tests (`None` uses `Utc::now()`).
    pub now_override: RwLock<Option<DateTime<Utc>>>,
    /// Optional ClickHouse client configuration (`for_server` populates this from env).
    pub clickhouse: Option<ClickHouseConfig>,
    /// Subscription plans defined by `SUBSCRIPTION_PLAN_*` environment variables.
    pub subscription_plans: Vec<SubscriptionPlan>,
    /// hCaptcha verifier (`CAPTCHA_ENABLED` + `CAPTCHA_SECRET_KEY`).
    pub captcha: CaptchaVerifier,
    /// What the files sent through public forms are scanned with (`CLAMAV_HOST`,
    /// `CLAMAV_PORT`); without a host nothing is scanned.
    pub malware_scanner: MalwareScanner,
    /// How many sign-ups and manage links a client and a contact may ask
    /// for (`PUBLIC_MESSAGE_RATE_LIMIT_STATUS_PAGE_*`).
    pub subscriber_message_limits: SubscriberMessageLimits,
    /// How many checked monitors a project on the Free plan may have
    /// (`ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`, 10).
    pub free_plan_active_monitor_limit: u64,
    /// Whether an address a project member names may not be on a private
    /// network ([`blocks_private_addresses_from_env`]).
    pub blocks_private_addresses: bool,
    /// Whether this server is running OneUptime Enterprise Edition (`EnterpriseEdition.isLoaded`).
    pub is_enterprise_edition: bool,
}

impl Default for PlatformConfig {
    fn default() -> Self {
        Self {
            http_protocol: "https".to_string(),
            host: "oneuptime.com".to_string(),
            encryption_secret: "oneuptime-platform-dev-secret-key".to_string(),
            token_signing_key: "oneuptime-platform-dev-secret-key".to_string(),
            is_billing_enabled: true,
            previous_encryption_secret: None,
            issues_free_custom_domain_certificates: false,
            disable_on_call_calendar_feed: AtomicBool::new(false),
            calendar_render_concurrency: 4,
            calendar_kill_switch_retry_after_secs: 3600,
            client_ip: ClientIpResolver::default(),
            now_override: RwLock::new(None),
            clickhouse: None,
            subscription_plans: Vec::new(),
            captcha: CaptchaVerifier::new(false, None),
            malware_scanner: MalwareScanner::new("", CLAMAV_DEFAULT_PORT),
            subscriber_message_limits: SubscriberMessageLimits::default(),
            free_plan_active_monitor_limit: 10,
            blocks_private_addresses: true,
            is_enterprise_edition: false,
        }
    }
}

/// What a server knows of itself that the platform's settings start from.
#[derive(Clone)]
pub struct ServerSettings {
    /// Where it is served: its public host (`HOST`).
    pub host: String,
    /// And its protocol (`HTTP_PROTOCOL`).
    pub http_protocol: String,
    /// The encryption secret, as the server reads `ENCRYPTION_SECRET`.
    pub encryption_secret: String,
    /// The installation's token signing key.
    pub token_signing_key: String,
    /// Whether the server orders free certificates for custom domains
    /// itself (`issuesFreeCustomDomainCertificates()`).
    pub issues_free_custom_domain_certificates: bool,
}

/// The secrets are not printed.
impl fmt::Debug for ServerSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerSettings")
            .field("host", &self.host)
            .field("http_protocol", &self.http_protocol)
            .field(
                "issues_free_custom_domain_certificates",
                &self.issues_free_custom_domain_certificates,
            )
            .finish_non_exhaustive()
    }
}

impl PlatformConfig {
    /// The settings a server's platform routes run with: `server`'s own, and
    /// the rest from `env` as Node reads them - `ENCRYPTION_SECRET_PREVIOUS`,
    /// `BILLING_ENABLED` (exactly `true`, as `BillingConfig` reads it),
    /// `DISABLE_ON_CALL_CALENDAR_FEED` and `TRUSTED_PROXY_HOPS` - with a
    /// warning in `warnings` for each value Node would warn of. Its status
    /// checks' settings are left as they are: a server answers those itself.
    pub fn for_server(
        server: ServerSettings,
        env: &EnvSource,
        warnings: &mut Vec<ConfigWarning>,
    ) -> Self {
        let is_billing_enabled = env.parse_switch("BILLING_ENABLED", false, true, warnings);
        Self {
            http_protocol: server.http_protocol,
            host: server.host,
            encryption_secret: server.encryption_secret,
            token_signing_key: server.token_signing_key,
            issues_free_custom_domain_certificates: server.issues_free_custom_domain_certificates,
            previous_encryption_secret: env.previous_encryption_secret(),
            is_billing_enabled,
            disable_on_call_calendar_feed: AtomicBool::new(env.parse_switch(
                "DISABLE_ON_CALL_CALENDAR_FEED",
                false,
                false,
                warnings,
            )),
            client_ip: ClientIpResolver::from_env(env),
            clickhouse: Some(clickhouse_config_from_settings(
                &DatastoreConfig::from_env(env).clickhouse,
            )),
            subscription_plans: subscription_plans_from_env(env),
            captcha: CaptchaVerifier::from_env(env),
            malware_scanner: MalwareScanner::from_env(env),
            subscriber_message_limits: SubscriberMessageLimits::from_env(env, warnings),
            free_plan_active_monitor_limit: free_plan_active_monitor_limit_from_env(env),
            blocks_private_addresses: blocks_private_addresses_from_env(env, is_billing_enabled),
            ..Self::default()
        }
    }

    /// Attaches subscription plans (for tests or explicit billing config).
    pub fn with_subscription_plans(mut self, plans: Vec<SubscriptionPlan>) -> Self {
        self.subscription_plans = plans;
        self
    }

    /// Where this installation serves its status pages and forms, as links name them.
    pub fn page_addresses(&self) -> PageAddresses {
        let is_https = self.http_protocol.eq_ignore_ascii_case("https");
        let protocol = if is_https { "https" } else { "http" };
        PageAddresses::new(
            &format!("{protocol}://{}", self.host),
            self.issues_free_custom_domain_certificates,
        )
    }

    /// Attaches a ClickHouse client configuration (for tests or server wiring).
    pub fn with_clickhouse(mut self, clickhouse: ClickHouseConfig) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// Returns the current wall clock or deterministic test override.
    pub fn now(&self) -> DateTime<Utc> {
        self.now_override.read().unwrap_or_else(Utc::now)
    }

    /// Sets or clears the deterministic clock override.
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_now(&self, now: Option<DateTime<Utc>>) {
        *self.now_override.write() = now;
    }

    /// Returns whether the on-call calendar feed kill switch is engaged.
    pub fn is_calendar_feed_disabled(&self) -> bool {
        self.disable_on_call_calendar_feed.load(Ordering::SeqCst)
    }
}

/// How many checked monitors a project on the Free plan may have
/// (`ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`), read as the core routes
/// read it ([`ou_config::free_plan_active_monitor_limit`]): an integer from
/// 0, and 10 when it is not set or is not one. The server warns of a value
/// that is not one once, when it starts.
pub fn free_plan_active_monitor_limit_from_env(env: &EnvSource) -> u64 {
    ou_config::free_plan_active_monitor_limit(env, &mut Vec::new())
}

/// Whether an address a project member names may not be on a private
/// network (`DataSourceEgressGuard.shouldBlockPrivateAddresses`): on OneUptime
/// Cloud (`billing_enabled`), and wherever `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`
/// says so. A self-hosted install may otherwise reach its own network. The
/// live data sources warn of a value that is not a switch when they start.
pub fn blocks_private_addresses_from_env(env: &EnvSource, billing_enabled: bool) -> bool {
    billing_enabled
        || env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            false,
            false,
            &mut Vec::new(),
        )
}

/// Reads the standard `SUBSCRIPTION_PLAN_*` entries from `env`.
pub fn subscription_plans_from_env(env: &EnvSource) -> Vec<SubscriptionPlan> {
    const PLAN_KEYS: &[&str] = &[
        "SUBSCRIPTION_PLAN_FREE",
        "SUBSCRIPTION_PLAN_BASIC",
        "SUBSCRIPTION_PLAN_GROWTH",
        "SUBSCRIPTION_PLAN_SCALE",
        "SUBSCRIPTION_PLAN_ENTERPRISE",
    ];
    let pairs = PLAN_KEYS
        .iter()
        .filter_map(|&key| env.get_non_empty(key).map(|value| (key.to_string(), value)));
    SubscriptionPlan::from_env(pairs)
}

/// Resolves a `Project.paymentProviderPlanId` against configured `plans` (falling
/// back to parsing direct plan names when no plan catalog is configured).
pub fn resolve_plan_type_from_list(
    plans: &[SubscriptionPlan],
    plan_id: Option<&str>,
) -> Option<PlanType> {
    let plan_id = plan_id.map(str::trim).filter(|s| !s.is_empty())?;
    if let Some(found) = plans
        .iter()
        .find(|p| p.monthly_plan_id == plan_id || p.yearly_plan_id == plan_id)
    {
        return PlanType::parse(&found.name);
    }
    PlanType::parse(plan_id)
}

// ============================================================================
// Top-Level Shared Platform State
// ============================================================================

/// Shared Axum router state for `ou-domain-platform`.
pub struct PlatformDomainState {
    /// Installation & runtime configuration.
    pub config: PlatformConfig,
    /// Persistence backend (`PlatformStore`).
    pub store: Arc<dyn PlatformStore>,
    /// Data source connector executor (`DataSourceExecutor`).
    pub data_source_executor: Arc<dyn DataSourceExecutor>,
    /// Video call OAuth provider (`OAuthProvider`).
    pub oauth_provider: Arc<dyn OAuthProvider>,
    /// Separate read/submit form rate limiter (`ou-security`).
    pub form_rate_limit: FormRateLimit,
    /// Calendar feed rate limiter (`ou-security`).
    pub calendar_rate_limit: OnCallCalendarFeedRateLimit,
    /// Public dashboard rate limiter (`ou-security`).
    pub public_dashboard_rate_limit: PublicDashboardRateLimit,
    /// Public & follow-up message rate limits (Node's `PublicMessageRateLimit`,
    /// including `FormFollowUpInvite`).
    pub message_limits: Arc<MessageLimits>,
    /// Shared rate-limit counter store (Valkey in production, in-memory in tests).
    pub rate_limit_store: Arc<dyn RateLimitStore>,
    /// Optional production mail service for form follow-ups and notifications.
    pub mail_service: Option<Arc<MailService>>,
    /// Render concurrency semaphore (`RENDER_CONCURRENCY = 4`).
    pub calendar_render_semaphore: Arc<Semaphore>,
    /// The calendar feeds' bodies, kept 300 s, and their last good bodies, kept a day
    /// (`OnCallCalendarFeedCache`): in the cache every process reads where the server has
    /// Valkey ([`Self::for_server`]), else in this process.
    pub calendar_feed_cache: CalendarFeedCache,
    /// Products switched off in memory (unit tests or `for_server` without PG).
    pub server_disabled_products: RwLock<BTreeMap<ProductKey, ServerProductOffReason>>,
    /// Live server-wide product switches backed by `GlobalConfig.serverProducts`
    /// (`ServerProducts`, `Admin Dashboard > Settings > Products`).
    pub(super) server_products: RwLock<Option<ServerProducts>>,
    /// Subscriber notification dispatcher (confirmation, welcome, manage-link, team notice).
    pub subscriber_notifier: Arc<dyn SubscriberNotifier>,
    /// Optional audit emitter (`AuditEmitter`) for subscriber/domain writes.
    pub audit_emitter: Option<Arc<dyn AuditEmitter>>,
    /// Optional workflow trigger emitter (`WorkflowTriggerEmitter`) for subscriber/domain writes.
    pub workflow_emitter: Option<Arc<dyn WorkflowTriggerEmitter>>,
    /// Optional realtime event emitter (`RealtimeEventEmitter`) for subscriber/domain writes.
    pub realtime_emitter: Option<Arc<dyn RealtimeEventEmitter>>,
    /// Cache backend holding single-use `WorkspaceOAuthState` entries
    /// (`workspace-oauth-state-{sha256}`): for a server, the cache every
    /// replica shares ([`Self::for_server`]), so a connect flow started on one
    /// replica is finished on another.
    pub oauth_state_cache: Arc<dyn AtomicCacheBackend>,
    /// Whether [`Self::oauth_state_cache`] is Valkey, which every replica shares.
    pub(super) oauth_states_in_valkey: bool,
    /// What Node keeps in its `GlobalCache` for the workspace routes, under
    /// Node's keys: how the last ask of a project's members to connect
    /// their Slack or Microsoft Teams accounts went
    /// (`workspace-ask-to-connect-run-*`), and whether a server is asking
    /// (`workspace-ask-to-connect-lock-*`). Valkey on a server.
    pub workspace_cache: Arc<dyn CacheBackend>,
    /// The same cache as [`Self::workspace_cache`], for the changes that
    /// happen in one step: taking and giving back the lock of an ask of a
    /// project's members (`setStringIfNotExists`, `deleteKeyIfValue`), and
    /// marking the team told about a status page subscriber unsubscribing
    /// (`status-page-subscriber-unsubscribe-notice-*`).
    pub workspace_lock_cache: Arc<dyn AtomicCacheBackend>,
    /// What the pickers of public dashboards' variables offer, kept in
    /// [`Self::workspace_cache`].
    pub(crate) variable_values: VariableValues,
    /// The server's database service, with every table's hooks: what a route
    /// that saves records as its caller - through each table's own checks and
    /// hooks, as Node's services do - writes with. `None` where no server
    /// composed it; those routes then refuse as they did before they were
    /// served.
    pub hooked_service: Option<Arc<PgService>>,
    /// What answers the on-call pages of whoever presses Acknowledge in Mattermost or Matrix;
    /// empty where no server composed it.
    pub on_call_answers: OnCallKeypadAnswersRelay,
    /// Auth resolver used for enriching chat member props (plan & edition) when
    /// drawing the Slack Home tab after OAuth connect.
    pub auth_resolver: Option<Arc<dyn AuthResolver>>,
    /// Tells what the reader answers for, for the bell to tell their open work from everybody
    /// else's; `None` where no server composed it, which then shows all of it as theirs.
    pub responders: Option<Arc<dyn Responders>>,
    /// What Run now applies a rule with; `None` where no server composed it, which then runs none.
    pub rule_runs: Option<Arc<dyn RuleRuns>>,
    /// Reads a calendar drawn on the maintenance calendar at once (Read now on Calendar
    /// Settings), as the scheduled reads do; `None` without a PostgreSQL database.
    pub external_calendar_reader: Option<ExternalCalendarReader>,
    /// What runs and tests the project's connections to security products; `None` where no server
    /// composed it, whose routes then refuse.
    pub security_connections: Option<Arc<SecurityConnections>>,
    /// Starts a person's one-step `Block Address` playbook run from a case
    /// (`ou_domain_security::playbook::run_hooks::start_one_step_run`).
    pub one_step_block_run_starter:
        Option<Arc<dyn crate::security_playbook_one_step::OneStepBlockRunStarter>>,
    /// The way out to the BI tools Read Now reads; `None` for the server's own, over the egress
    /// guard (`crate::data_observability::bi::server_bi_transport`).
    pub bi_transport: Option<Arc<dyn ou_security_connectors::ConnectorTransport>>,
    /// Where a decided playbook step's approval messages are drawn again, in Slack and Microsoft
    /// Teams; `None` where no server composed it, whose copies then stay as they were.
    pub workspace_messaging: Option<Arc<dyn ou_db_pg::workspace_messaging::WorkspaceMessaging>>,
    /// What decides a press of a public note's Approve or Reject in Mattermost: what its page
    /// decides with. `None` where no server composed it, which answers to try again.
    pub public_note_approvals:
        Option<Arc<dyn ou_notifications::public_note_approval::PublicNoteApprovalPresses>>,
    /// What decides a press of Approve or Dismiss on a workflow's request in Mattermost: what the
    /// Dashboard decides with. `None` where no server composed it, which answers to try again.
    pub workflow_approvals:
        Option<Arc<dyn ou_notifications::workflow_approval::WorkflowApprovalPresses>>,
    /// When OneUptime itself was not receiving data (`ReceivingCoverage`),
    /// read from the store's PostgreSQL database; `None` without one.
    pub receiving_coverage: Option<ReceivingCoverage>,
    /// OneUptime AI's conversion of an imported dashboard's query; `None` on
    /// a server without OneUptime AI, where the route refuses as not served.
    pub import_query_converter: Option<Arc<dyn ImportQueryConverter>>,
    /// What a form does by itself once somebody submitted it: its webhook and its workflow.
    pub form_automations: crate::status_pages_forms::FormAutomations,
    /// What this process keeps for some seconds of the status pages it reads, for all their
    /// readers; `None` where no server composed it, which reads a page anew for each.
    pub status_page_reads: Option<StatusPageReads>,
    /// How many answers of Topology this process reads at a time, and the maps it keeps for a
    /// minute for all who may see them.
    pub(crate) topology_reads: Arc<TopologyReads>,
    /// The project's OneUptime AI, for the routes that ask it as the person waits (a check from
    /// a sentence, a security case's exposure write-up); `None` on a server without OneUptime AI,
    /// where they refuse as not served.
    pub project_llm: Option<Arc<dyn ou_ai::ProjectLlm>>,
    /// Code's task runner & repository access (`CodeTaskApiState`), used by Data Security's
    /// Fix with AI action; `None` where no server composed it.
    pub code_tasks: Option<Arc<ou_ai::code_task::CodeTaskApiState>>,
    /// What keeps the on-call user groups (Slack user groups, Microsoft Teams
    /// tags) in step, for the schedule page's card: the server's, with its
    /// Microsoft Teams app and its locks in Valkey; where none is set, one
    /// made from the store's database for each request.
    pub workspace_user_groups: Option<Arc<WorkspaceUserGroupSync>>,
    /// What posts a test as a project's bot ("Send Test Now"). The server sets its own, with
    /// the tables' hooks and the Microsoft Teams app; where none is set, one made from the
    /// store's database for each request.
    pub workspace_bot_posts: Option<WorkspaceBotPosts>,
    /// What a trial without a card is held back from
    /// (`ou_db_pg::trial_features`): testing or querying a data source, and
    /// the Data Observability actions that change what is watched. Nothing
    /// where no server composed it.
    pub trial_gate: Arc<dyn TrialFeatureGate>,
    /// Enterprise Edition feature entitlement gate (`EnterpriseEdition.isFeatureActive`,
    /// `A4-T3-08`): defaults to [`CommunityEditionFeatures`] (all Enterprise features off)
    /// until wired by `ou-app` with [`Self::with_enterprise_features`].
    pub enterprise_features: Arc<dyn EnterpriseFeatures>,
    /// The server's Microsoft Teams app, which the project and its people
    /// connect with (`MICROSOFT_TEAMS_APP_*`): none set up where no server
    /// composed it.
    pub teams_connect: crate::teams_connect::TeamsConnectApp,
    /// The server's Slack app, which the project and its people connect with
    /// (`SLACK_APP_CLIENT_ID`, `SLACK_APP_CLIENT_SECRET`): none set up where no
    /// server composed it.
    pub slack_connect: crate::slack_connect::SlackConnectApp,
    /// What the install charges for watched tables, and how a project's way to pay is read
    /// (`WatchedTableLimit`): nothing is charged where no server composed it.
    pub watched_table_billing: crate::data_observability::watched_tables::WatchedTableBilling,
    /// Optional injectable DNS resolver for AWS load balancers in
    /// `POST /api/security-trusted-proxies/automatic` (`None` uses the caching system resolver).
    pub own_load_balancer_dns:
        Option<Arc<dyn crate::security_own_load_balancers::OwnLoadBalancerDnsResolver>>,
    /// The clouds Data Security, Cloud WAF routes, and cloud readers reach
    /// (`ou_domain_core::cloud_savings::clouds::Clouds`): real clouds on a server,
    /// or a local test double; `None` where none is wired.
    pub clouds: Option<Arc<ou_domain_core::cloud_savings::clouds::Clouds>>,
}

impl fmt::Debug for PlatformDomainState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlatformDomainState")
            .field("config", &self.config)
            .field("has_audit_emitter", &self.audit_emitter.is_some())
            .field("has_workflow_emitter", &self.workflow_emitter.is_some())
            .field("has_realtime_emitter", &self.realtime_emitter.is_some())
            .field("oauth_states_in_valkey", &self.oauth_states_in_valkey)
            .finish()
    }
}

impl PlatformDomainState {
    /// Constructs a `PlatformDomainState` with all in-memory test implementations.
    /// Production servers use [`Self::for_server`].
    #[cfg(any(test, feature = "testkit"))]
    pub fn in_memory() -> Self {
        Self::with_components(
            PlatformConfig::default(),
            Arc::new(InMemoryPlatformStore::new()),
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
        )
    }

    /// Constructs a `PlatformDomainState` with custom config and trait adapters, backed by
    /// [`RecordingSubscriberNotifier`] (for tests). Production servers use [`Self::for_server`].
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_components(
        config: PlatformConfig,
        store: Arc<dyn PlatformStore>,
        data_source_executor: Arc<dyn DataSourceExecutor>,
        oauth_provider: Arc<dyn OAuthProvider>,
    ) -> Self {
        let mut state = Self::assemble_state(
            config,
            store,
            data_source_executor,
            oauth_provider,
            Arc::new(RecordingSubscriberNotifier::default()),
        );
        state.workspace_messaging = Some(Arc::new(
            ou_db_pg::workspace_messaging::NoopWorkspaceMessaging,
        ));
        state
    }

    fn assemble_state(
        config: PlatformConfig,
        store: Arc<dyn PlatformStore>,
        data_source_executor: Arc<dyn DataSourceExecutor>,
        oauth_provider: Arc<dyn OAuthProvider>,
        subscriber_notifier: Arc<dyn SubscriberNotifier>,
    ) -> Self {
        let rl_store = Arc::new(InMemoryRateLimitStore::new());
        let concurrency = config.calendar_render_concurrency.max(1);
        let receiving_coverage = store.pg_pool().cloned().map(ReceivingCoverage::new);
        let topology_reads = TopologyReads::over(store.pg_pool());
        let workspace_cache = Arc::new(LocalCacheBackend::new(4096));
        Self {
            config,
            store,
            data_source_executor,
            oauth_provider,
            form_rate_limit: FormRateLimit::new(rl_store.clone(), FormRateLimitConfig::default()),
            calendar_rate_limit: OnCallCalendarFeedRateLimit::new(
                rl_store.clone(),
                OnCallCalendarFeedRateLimitConfig::default(),
            ),
            public_dashboard_rate_limit: PublicDashboardRateLimit::new(
                rl_store.clone(),
                PublicDashboardRateLimitConfig::default(),
            ),
            message_limits: Arc::new(MessageLimits::new(
                rl_store.clone(),
                MessageLimitConfig::default(),
                ClientIpResolver::default(),
            )),
            rate_limit_store: rl_store,
            mail_service: None,
            calendar_render_semaphore: Arc::new(Semaphore::new(concurrency)),
            calendar_feed_cache: CalendarFeedCache::in_process(),
            server_disabled_products: RwLock::new(BTreeMap::new()),
            server_products: RwLock::new(None),
            subscriber_notifier,
            audit_emitter: None,
            workflow_emitter: None,
            realtime_emitter: None,
            oauth_state_cache: Arc::new(LocalCacheBackend::new(4096)),
            oauth_states_in_valkey: false,
            workspace_cache: Arc::clone(&workspace_cache) as Arc<dyn CacheBackend>,
            variable_values: VariableValues::new(SnappedWindowCache::new(workspace_cache.clone())),
            workspace_lock_cache: workspace_cache,
            hooked_service: None,
            on_call_answers: OnCallKeypadAnswersRelay::default(),
            auth_resolver: None,
            responders: None,
            rule_runs: None,
            external_calendar_reader: None,
            security_connections: None,
            one_step_block_run_starter: None,
            bi_transport: None,
            workspace_messaging: None,
            public_note_approvals: None,
            workflow_approvals: None,
            receiving_coverage,
            import_query_converter: None,
            form_automations: Default::default(),
            status_page_reads: None,
            topology_reads,
            project_llm: None,
            code_tasks: None,
            workspace_user_groups: None,
            workspace_bot_posts: None,
            trial_gate: Arc::new(NothingHeldBack),
            enterprise_features: Arc::new(CommunityEditionFeatures),
            teams_connect: crate::teams_connect::TeamsConnectApp::default(),
            slack_connect: crate::slack_connect::SlackConnectApp::default(),
            watched_table_billing: Default::default(),
            own_load_balancer_dns: None,
            clouds: None,
        }
    }

    /// The state a OneUptime server mounts the platform's routes on, with
    /// [`crate::build_api_router`]: its records in `store`,
    /// its rate limits counted in `rate_limits` with the windows and limits
    /// `env` sets, the connect flows' single-use OAuth states (Zoom, Microsoft
    /// Teams, Google Meet, Mattermost, the workspaces) kept in `oauth_states` -
    /// the cache every replica shares, Valkey where there is one, as Node
    /// keeps them in Redis - as are the names of the metrics that dashboards
    /// ask for, what a subscriber's write tells told through
    /// `emitters` (the audit log, the workflows listening for it, the pages
    /// open on it), its server product switches from
    /// `GlobalConfig.serverProducts` and `env`.
    pub fn for_server<C>(
        config: PlatformConfig,
        store: Arc<dyn PlatformStore>,
        rate_limits: Arc<dyn RateLimitStore>,
        oauth_states: Arc<C>,
        emitters: ModelEventEmitters,
        env: &EnvSource,
    ) -> Self
    where
        C: CacheBackend + AtomicCacheBackend + 'static,
    {
        let is_billing_enabled = config.is_billing_enabled;
        let host = config.host.clone();
        let data_source_executor = LiveDataSourceExecutor::from_config_and_env(&config, env)
            .with_metric_names(
                store.pg_pool().cloned(),
                Arc::clone(&oauth_states) as Arc<dyn CacheBackend>,
            );
        let oauth_provider =
            Arc::new(crate::video_call_oauth::LiveVideoCallOAuthProvider::from_env(env));
        // A subscriber's text is reported on at this server's own address.
        let public_base_url = format!(
            "{}://{}",
            config.http_protocol.trim().trim_end_matches("://"),
            host.trim_end_matches('/')
        );
        let notifier = Arc::new(LiveSubscriberNotifier::from_parts(
            LiveSubscriberNotifierParts {
                pool: store.pg_pool().cloned(),
                env,
                encryption_secret: Some(config.encryption_secret.clone()),
                previous_encryption_secret: config.previous_encryption_secret.clone(),
                cache: Some(Arc::clone(&oauth_states) as Arc<dyn CacheBackend>),
                is_billing_enabled,
                host: &host,
                public_base_url: &public_base_url,
                milestones: store.project_milestones(),
            },
        ));
        let mail_service = notifier.mail_service();
        let external_calendar_reader = store.pg_pool().map(|pool| {
            let secrets = LinkSecrets {
                current: config.encryption_secret.clone(),
                previous: config.previous_encryption_secret.clone(),
            };
            let access = LinkAccess::from_env(env, is_billing_enabled);
            ExternalCalendarReader::new(pool.clone(), secrets, access)
        });
        let mut state = Self::assemble_state(
            config,
            store.clone(),
            Arc::new(data_source_executor),
            oauth_provider,
            notifier,
        )
        .with_rate_limits(rate_limits, env);
        state.mail_service = mail_service;
        state.external_calendar_reader = external_calendar_reader;
        state.form_automations.webhook_policy = webhook_ssrf_policy(env);
        state.teams_connect = crate::teams_connect::TeamsConnectApp::from_env(env);
        state.slack_connect = crate::slack_connect::SlackConnectApp::from_env(env);
        let shared_cache = Arc::clone(&oauth_states) as Arc<dyn CacheBackend>;
        state.clouds = ou_domain_core::cloud_savings::clouds::Clouds::new(
            Arc::new(env.clone()),
            Some(shared_cache),
        )
        .ok()
        .map(Arc::new);
        state.oauth_states_in_valkey = oauth_states.as_valkey().is_some();
        // Where the server has Valkey, every process keeps the feeds' bodies there, as Node
        // kept them in Redis; without it, this process is the whole cluster.
        if state.oauth_states_in_valkey {
            state.calendar_feed_cache =
                CalendarFeedCache::shared(Arc::clone(&oauth_states) as Arc<dyn CacheBackend>);
        }
        state.oauth_state_cache = oauth_states;
        let ModelEventEmitters {
            audit,
            workflow,
            realtime,
        } = emitters;
        state.audit_emitter = audit;
        state.workflow_emitter = Some(workflow);
        state.realtime_emitter = Some(realtime);
        let mut sp_warnings = Vec::new();
        if let Some(pool) = store.pg_pool() {
            let service = Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::without_key(),
            ));
            let products = ServerProducts::from_env(service, env, &mut sp_warnings);
            state.set_server_products(products);
        } else {
            let is_telemetry_stopped = env.parse_switch(
                "DISABLE_TELEMETRY_INGESTION",
                false,
                false,
                &mut sp_warnings,
            );
            let starting = parse_server_products_starting_value(
                env.get(SERVER_PRODUCTS_ENV_VAR).unwrap_or_default(),
            );
            let off = server_products_off(None, &starting.off, is_telemetry_stopped);
            *state.server_disabled_products.write() = off;
        }
        for warning in &sp_warnings {
            tracing::warn!(key = %warning.key, "{}", warning.message);
        }
        state
    }

    /// What this state was built with, for the server's start-up report:
    /// whether the connect flows' OAuth states are kept in Valkey, and
    /// whether a subscriber's write tells the audit log, the workflows and
    /// the pages open on it.
    pub fn wiring(&self) -> Vec<(&'static str, bool)> {
        vec![
            ("oauth_states_in_valkey", self.oauth_states_in_valkey),
            (
                "calendar_feeds_cached_in_valkey",
                self.calendar_feed_cache.is_shared(),
            ),
            ("has_audit_emitter", self.audit_emitter.is_some()),
            ("has_workflow_emitter", self.workflow_emitter.is_some()),
            (
                "starts_form_workflows",
                self.form_automations.workflow_runs.is_some(),
            ),
            ("shares_status_page_reads", self.status_page_reads.is_some()),
            ("tells_whose_open_work_is_whose", self.responders.is_some()),
            ("has_realtime_emitter", self.realtime_emitter.is_some()),
        ]
    }

    /// Keeps what the workspace routes keep in Node's `GlobalCache`, and what
    /// the pickers of public dashboards offer, in `cache` (Valkey on a server,
    /// so every replica reads the same).
    pub fn with_workspace_cache<C>(mut self, cache: Arc<C>) -> Self
    where
        C: CacheBackend + AtomicCacheBackend + 'static,
    {
        self.workspace_cache = Arc::clone(&cache) as Arc<dyn CacheBackend>;
        self.variable_values =
            VariableValues::new(SnappedWindowCache::new(Arc::clone(&self.workspace_cache)));
        self.workspace_lock_cache = cache;
        self
    }

    /// Saves records through `service`, the server's database service with
    /// every table's hooks.
    pub fn with_hooked_service(mut self, service: Arc<PgService>) -> Self {
        self.hooked_service = Some(service);
        self
    }

    /// Answers on-call pages with `answers`, the server's own.
    pub fn with_on_call_answers(mut self, answers: OnCallKeypadAnswersRelay) -> Self {
        self.on_call_answers = answers;
        self
    }

    /// Replaces the platform's live subscriber notifier and shared `MailService`
    /// with the server's fully wired mail & SMS stack (`#16627`).
    pub fn with_live_subscriber_notifier(mut self, notifier: Arc<LiveSubscriberNotifier>) -> Self {
        self.mail_service = notifier.mail_service();
        self.subscriber_notifier = notifier;
        self
    }

    /// Holds a trial without a card back as `gate` says
    /// (`ou_db_pg::trial_features`).
    pub fn with_trial_gate(mut self, gate: Arc<dyn TrialFeatureGate>) -> Self {
        self.trial_gate = gate;
        self
    }

    /// Charges for watched tables as `billing` says (`WatchedTableLimit`).
    pub fn with_watched_table_billing(
        mut self,
        billing: crate::data_observability::watched_tables::WatchedTableBilling,
    ) -> Self {
        self.watched_table_billing = billing;
        self
    }

    /// Runs rules over the records there are already through `runs`.
    pub fn with_rule_runs(mut self, runs: Arc<dyn RuleRuns>) -> Self {
        self.rule_runs = Some(runs);
        self
    }

    /// Overrides DNS resolution for AWS load balancers in automatic trusted proxies (for tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_own_load_balancer_dns(
        mut self,
        dns: Arc<dyn crate::security_own_load_balancers::OwnLoadBalancerDnsResolver>,
    ) -> Self {
        self.own_load_balancer_dns = Some(dns);
        self
    }

    /// Tells the bell what its reader answers for through `responders`.
    pub fn with_responders(mut self, responders: Arc<dyn Responders>) -> Self {
        self.responders = Some(responders);
        self
    }

    /// Resolves project plans and edition when drawing the Slack Home tab.
    pub fn with_auth_resolver(mut self, auth: Arc<dyn AuthResolver>) -> Self {
        self.auth_resolver = Some(auth);
        self
    }

    /// Reads calendars now through `reader` (a test's, whose server is on this machine).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_external_calendar_reader(mut self, reader: ExternalCalendarReader) -> Self {
        self.external_calendar_reader = Some(reader);
        self
    }

    /// Runs and tests the project's connections to security products through `connections`.
    pub fn with_security_connections(mut self, connections: SecurityConnections) -> Self {
        self.security_connections = Some(Arc::new(connections));
        self
    }

    /// Starts one-step block runs from a case through `starter`.
    pub fn with_one_step_block_run_starter(
        mut self,
        starter: Arc<dyn crate::security_playbook_one_step::OneStepBlockRunStarter>,
    ) -> Self {
        self.one_step_block_run_starter = Some(starter);
        self
    }

    /// Reads the BI tools through `transport`: a test's fake tools.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_bi_transport(
        mut self,
        transport: Arc<dyn ou_security_connectors::ConnectorTransport>,
    ) -> Self {
        self.bi_transport = Some(transport);
        self
    }

    /// Sets what decides public notes for whoever presses Approve or Reject in Mattermost.
    #[must_use]
    pub fn with_public_note_approvals(
        mut self,
        presses: Arc<dyn ou_notifications::public_note_approval::PublicNoteApprovalPresses>,
    ) -> Self {
        self.public_note_approvals = Some(presses);
        self
    }

    /// Sets what decides workflows' requests for whoever presses Approve or Dismiss in
    /// Mattermost.
    #[must_use]
    pub fn with_workflow_approvals(
        mut self,
        presses: Arc<dyn ou_notifications::workflow_approval::WorkflowApprovalPresses>,
    ) -> Self {
        self.workflow_approvals = Some(presses);
        self
    }

    /// Draws a decided playbook step's approval messages again through `messaging`.
    pub fn with_workspace_messaging(
        mut self,
        messaging: Arc<dyn ou_db_pg::workspace_messaging::WorkspaceMessaging>,
    ) -> Self {
        self.workspace_messaging = Some(messaging);
        self
    }

    /// Where a decided playbook step's approval messages are drawn again, if anywhere.
    pub fn workspace_messaging(
        &self,
    ) -> Option<&Arc<dyn ou_db_pg::workspace_messaging::WorkspaceMessaging>> {
        self.workspace_messaging.as_ref()
    }

    /// Reads when OneUptime was not receiving data through `coverage` (a
    /// test's, without its cache).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_receiving_coverage(mut self, coverage: ReceivingCoverage) -> Self {
        self.receiving_coverage = Some(coverage);
        self
    }

    /// Counts the forms', calendar feeds' and public dashboards' rate limits
    /// in `store` - for a server, Valkey, where Node counts them in Redis,
    /// under the same keys - with the windows and limits `env` sets
    /// (`FORM_RATE_LIMIT_*`, `ON_CALL_CALENDAR_FEED_RATE_LIMIT_*`,
    /// `PUBLIC_DASHBOARD_RATE_LIMIT_*` and their kin).
    pub fn with_rate_limits(mut self, store: Arc<dyn RateLimitStore>, env: &EnvSource) -> Self {
        self.form_rate_limit =
            FormRateLimit::new(store.clone(), FormRateLimitConfig::from_env(env));
        self.calendar_rate_limit = OnCallCalendarFeedRateLimit::new(
            store.clone(),
            OnCallCalendarFeedRateLimitConfig::from_env(env),
        );
        self.public_dashboard_rate_limit = PublicDashboardRateLimit::new(
            store.clone(),
            PublicDashboardRateLimitConfig::from_env(env),
        );
        self.message_limits = Arc::new(MessageLimits::new(
            store.clone(),
            MessageLimitConfig::from_env(env),
            ClientIpResolver::from_env(env),
        ));
        self.rate_limit_store = store;
        self
    }

    /// Replaces the `MessageLimits` (useful for tests exercising custom tight limits).
    pub fn with_message_limits(mut self, message_limits: Arc<MessageLimits>) -> Self {
        self.message_limits = message_limits;
        self
    }

    /// Replaces the `FormRateLimit` (useful for tests exercising custom tight limits).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_form_rate_limit(mut self, rate_limit: FormRateLimit) -> Self {
        self.form_rate_limit = rate_limit;
        self
    }

    /// Replaces the `PublicDashboardRateLimit` (useful for tests exercising custom tight limits).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_public_dashboard_rate_limit(
        mut self,
        rate_limit: PublicDashboardRateLimit,
    ) -> Self {
        self.public_dashboard_rate_limit = rate_limit;
        self
    }

    /// Attaches a custom [`SubscriberNotifier`] (e.g. recording test spy or live mail/SMS sender).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_subscriber_notifier(mut self, notifier: Arc<dyn SubscriberNotifier>) -> Self {
        self.subscriber_notifier = notifier;
        self
    }

    /// Attaches OneUptime AI's conversion of an imported dashboard's query.
    pub fn with_import_query_converter(mut self, converter: Arc<dyn ImportQueryConverter>) -> Self {
        self.import_query_converter = Some(converter);
        self
    }

    /// Starts the workflow a form names on its On Submit page through `runs`.
    pub fn with_form_workflow_runs(mut self, runs: Arc<ou_workflow::PgRunQueue>) -> Self {
        self.form_automations.workflow_runs = Some(runs);
        self
    }

    /// Sets the SSRF policy applied when a form's On Submit page posts to its webhook
    /// (`ALLOW_PRIVATE_NETWORK_WEBHOOKS`, `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`).
    pub fn with_form_webhook_policy(mut self, policy: SsrfPolicy) -> Self {
        self.form_automations.webhook_policy = policy;
        self
    }

    /// Reads a status page once for all who open it within some seconds, as long as
    /// `generations` says nothing left it: those the server's database service tells of its
    /// writes ([`crate::status_page_content::announce_writes`]).
    pub fn with_shared_status_page_reads(
        mut self,
        generations: Arc<StatusPageGenerations>,
    ) -> Self {
        self.status_page_reads = Some(StatusPageReads::new(generations));
        self
    }

    /// Attaches the project's OneUptime AI, for the routes that ask it as the person waits.
    pub fn with_project_llm(mut self, llm: Arc<dyn ou_ai::ProjectLlm>) -> Self {
        self.project_llm = Some(llm);
        self
    }

    /// Attaches Code's task runner & repository access for Fix with AI.
    pub fn with_enterprise_features(mut self, features: Arc<dyn EnterpriseFeatures>) -> Self {
        self.enterprise_features = features;
        self
    }

    /// Whether `StatusPage.hidePoweredByOneUptimeBranding` may take effect on read
    /// (`StatusPagePoweredBy.ts:21-33`, `A4-T3-08`): active only while the Enterprise
    /// feature `"status-page-branding"` is active (Enterprise license / trial / grace,
    /// or OneUptime Cloud via `LicensedFeatures`).
    pub fn is_status_page_branding_active(&self) -> bool {
        self.enterprise_features
            .is_feature_active("status-page-branding")
    }
    pub fn with_code_tasks(mut self, code_tasks: Arc<ou_ai::code_task::CodeTaskApiState>) -> Self {
        self.code_tasks = Some(code_tasks);
        self
    }

    /// Reaches AWS / Azure / GCP through `clouds` (for server wiring or a local fake cloud in tests).
    pub fn with_clouds(
        mut self,
        clouds: Arc<ou_domain_core::cloud_savings::clouds::Clouds>,
    ) -> Self {
        self.clouds = Some(clouds);
        self
    }

    /// Keeps the on-call user groups in step through `engine`.
    pub fn with_workspace_user_groups(mut self, engine: Arc<WorkspaceUserGroupSync>) -> Self {
        self.workspace_user_groups = Some(engine);
        self
    }

    /// Posts tests as projects' bots through `posts`.
    pub fn with_workspace_bot_posts(mut self, posts: WorkspaceBotPosts) -> Self {
        self.workspace_bot_posts = Some(posts);
        self
    }

    /// Attaches an [`AuditEmitter`] for subscriber and platform write hooks.
    pub fn with_audit_emitter(mut self, emitter: Arc<dyn AuditEmitter>) -> Self {
        self.audit_emitter = Some(emitter);
        self
    }

    /// Attaches a [`WorkflowTriggerEmitter`] for subscriber and platform write hooks.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_workflow_emitter(mut self, emitter: Arc<dyn WorkflowTriggerEmitter>) -> Self {
        self.workflow_emitter = Some(emitter);
        self
    }

    /// Attaches a [`RealtimeEventEmitter`] for subscriber and platform write hooks.
    pub fn with_realtime_emitter(mut self, emitter: Arc<dyn RealtimeEventEmitter>) -> Self {
        self.realtime_emitter = Some(emitter);
        self
    }

    /// Wires the live server-wide [`ServerProducts`] reader (backed by
    /// `GlobalConfig.serverProducts`).
    pub fn set_server_products(&self, products: ServerProducts) {
        *self.server_products.write() = Some(products);
    }

    /// Builder variant of [`Self::set_server_products`].
    pub fn with_server_products(self, products: ServerProducts) -> Self {
        self.set_server_products(products);
        self
    }

    /// Marks `product` as switched off in memory (useful for unit tests without PG).
    #[cfg(any(test, feature = "testkit"))]
    pub fn set_product_off(&self, product: ProductKey, reason: ServerProductOffReason) {
        self.server_disabled_products
            .write()
            .insert(product, reason);
    }

    /// Clears all in-memory disabled products.
    #[cfg(any(test, feature = "testkit"))]
    pub fn clear_disabled_products(&self) {
        self.server_disabled_products.write().clear();
    }

    /// Refuses what cannot be done while `product` is switched off on this server,
    /// matching Node's `ServerProductRoutes.refuseWhileOff` (`ProductSwitchedOffException`,
    /// HTTP 403 with `getProductOffMessage`).
    pub async fn assert_product_is_on(&self, product: ProductKey) -> Result<(), PlatformError> {
        if let Some(reason) = self.server_disabled_products.read().get(&product).copied() {
            return Err(PlatformError::Thrown {
                code: ExceptionCode::ForbiddenException,
                message: product_off_message(OffProduct { product, reason }),
            });
        }
        let server_products = self.server_products.read().clone();
        if let Some(sp) = server_products {
            if let Some(reason) = sp.off_reason(product).await {
                return Err(PlatformError::Thrown {
                    code: ExceptionCode::ForbiddenException,
                    message: product_off_message(OffProduct { product, reason }),
                });
            }
        }
        Ok(())
    }

    /// Refuses while any product in `products` is switched off.
    pub async fn assert_products_on(&self, products: &[ProductKey]) -> Result<(), PlatformError> {
        for &product in products {
            self.assert_product_is_on(product).await?;
        }
        Ok(())
    }

    /// Refuses while every product `table_name` serves is switched off
    /// (`ServerProductRoutes.refuseWhileRecordTableIsOff`).
    pub async fn assert_record_table_is_on(&self, table_name: &str) -> Result<(), PlatformError> {
        if table_name.is_empty() {
            return Ok(());
        }
        let disabled = self.server_disabled_products.read().clone();
        if !disabled.is_empty() {
            if let Some(product) =
                off_product_of_record_table(table_name, |p| disabled.contains_key(&p))
            {
                if let Some(&reason) = disabled.get(&product) {
                    return Err(PlatformError::Thrown {
                        code: ExceptionCode::ForbiddenException,
                        message: product_off_message(OffProduct { product, reason }),
                    });
                }
            }
        }
        let server_products = self.server_products.read().clone();
        if let Some(sp) = server_products {
            if let Some(off) = sp.off_product_of_table(table_name).await {
                return Err(PlatformError::Thrown {
                    code: ExceptionCode::ForbiddenException,
                    message: product_off_message(off),
                });
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::rule_run::{RuleRunRefusal, RuleRunRequest, RuleRuns};
    use crate::security_own_load_balancers::{DnsResolution, OwnLoadBalancerDnsResolver};
    use crate::security_playbook_one_step::{OneStepBlockRunRequest, OneStepBlockRunStarter};

    use async_trait::async_trait;
    use ou_ai::{AiLogRequest, AiLogResponse, ProjectLlm};
    use ou_base_api::InMemoryAuthResolver;
    use ou_cache::LocalCacheBackend;
    use ou_config::EnvSource;
    use ou_db_pg::server_products::{ServerProductOffReason, ServerProducts};
    use ou_db_pg::workspace_messaging::NoopWorkspaceMessaging;
    use ou_db_pg::{DbError, ModelEventEmitters, PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_domain_core::cloud_savings::clouds::Clouds;
    use ou_security::{
        FormRateLimit, FormRateLimitConfig, InMemoryRateLimitStore, PublicDashboardRateLimit,
        PublicDashboardRateLimitConfig,
    };
    use ou_security_connectors::transport::GuardedTransport;

    use serde_json::{json, Value};

    impl PlatformDomainState {
        /// Keeps the calendar feeds' bodies in `cache` (a test's, shared by the states it
        /// makes as a cluster's processes share Valkey).
        fn with_calendar_feed_cache(mut self, cache: CalendarFeedCache) -> Self {
            self.calendar_feed_cache = cache;
            self
        }

        /// Overrides the data source executor (for tests or custom connector setups).
        fn with_data_source_executor(mut self, executor: Arc<dyn DataSourceExecutor>) -> Self {
            self.data_source_executor = executor;
            self
        }
    }

    struct TestRuleRuns;

    #[async_trait]
    impl RuleRuns for TestRuleRuns {
        fn runs(&self, _rule_type: &str) -> bool {
            false
        }
        async fn run_pass(&self, _request: RuleRunRequest) -> Result<Value, RuleRunRefusal> {
            Ok(json!({}))
        }
    }

    #[derive(Debug)]
    struct TestDnsResolver;

    #[async_trait]
    impl OwnLoadBalancerDnsResolver for TestDnsResolver {
        async fn lookup(&self, _hostname: &str) -> DnsResolution {
            DnsResolution {
                addresses: Vec::new(),
                is_resolved: false,
            }
        }
    }

    struct TestOneStepStarter;

    #[async_trait]
    impl OneStepBlockRunStarter for TestOneStepStarter {
        async fn start(
            &self,
            _request: OneStepBlockRunRequest,
        ) -> Result<uuid::Uuid, PlatformError> {
            Ok(uuid::Uuid::new_v4())
        }
    }

    #[derive(Debug)]
    struct TestProjectLlm;

    #[async_trait]
    impl ProjectLlm for TestProjectLlm {
        async fn assert_project_ai_enabled(&self, _project_id: uuid::Uuid) -> Result<(), DbError> {
            Ok(())
        }
        async fn execute_with_logging(
            &self,
            _request: AiLogRequest,
        ) -> Result<AiLogResponse, DbError> {
            Err(DbError::BadData("stub".to_string()))
        }
    }

    #[tokio::test]
    async fn state_builders_wiring_products_and_for_server_work() {
        let env = EnvSource::from_pairs([
            ("DISABLE_TELEMETRY_INGESTION", "true"),
            ("SERVER_PRODUCTS", "dashboards=off"),
        ]);
        let store = Arc::new(InMemoryPlatformStore::new());
        let rl = Arc::new(InMemoryRateLimitStore::new());
        let cache = Arc::new(LocalCacheBackend::new(64));
        let emitters = ModelEventEmitters::recording();
        let emitters2 = ModelEventEmitters::recording();
        let state = PlatformDomainState::for_server(
            PlatformConfig::default(),
            store,
            rl.clone(),
            Arc::clone(&cache),
            emitters,
            &env,
        )
        .with_workspace_cache(Arc::clone(&cache))
        .with_trial_gate(Arc::new(NothingHeldBack))
        .with_watched_table_billing(Default::default())
        .with_rule_runs(Arc::new(TestRuleRuns))
        .with_own_load_balancer_dns(Arc::new(TestDnsResolver))
        .with_calendar_feed_cache(CalendarFeedCache::in_process())
        .with_one_step_block_run_starter(Arc::new(TestOneStepStarter))
        .with_bi_transport(Arc::new(GuardedTransport::new(false, "oneuptime-test")))
        .with_workspace_messaging(Arc::new(NoopWorkspaceMessaging))
        .with_data_source_executor(Arc::new(InMemoryDataSourceExecutor::default()))
        .with_form_rate_limit(FormRateLimit::new(
            rl.clone(),
            FormRateLimitConfig::default(),
        ))
        .with_public_dashboard_rate_limit(PublicDashboardRateLimit::new(
            rl.clone(),
            PublicDashboardRateLimitConfig::default(),
        ))
        .with_message_limits(Arc::new(MessageLimits::new(
            rl,
            MessageLimitConfig::default(),
            ClientIpResolver::default(),
        )))
        .with_subscriber_notifier(Arc::new(RecordingSubscriberNotifier::default()))
        .with_project_llm(Arc::new(TestProjectLlm))
        .with_workflow_emitter(emitters2.workflow)
        .with_realtime_emitter(emitters2.realtime);

        let clouds_env = Arc::new(EnvSource::new());
        let state = if let Ok(clouds) = Clouds::new(clouds_env, None) {
            state.with_clouds(Arc::new(clouds))
        } else {
            state
        };

        let dbg = format!("{state:?}");
        assert!(dbg.contains("PlatformDomainState"));
        // What the server's start-up report says of a state with these parts.
        let wiring = state.wiring();
        for said in [
            ("has_workflow_emitter", true),
            ("has_realtime_emitter", true),
            ("calendar_feeds_cached_in_valkey", false),
            ("tells_whose_open_work_is_whose", false),
        ] {
            assert!(wiring.contains(&said), "{said:?} is not in {wiring:?}");
        }
        assert!(state.workspace_messaging().is_some());

        // Product off checks + record table checks + clear
        state.set_product_off(ProductKey::Dashboards, ServerProductOffReason::SwitchedOff);
        assert!(state
            .assert_product_is_on(ProductKey::Dashboards)
            .await
            .is_err());
        assert!(state
            .assert_products_on(&[ProductKey::StatusPages, ProductKey::Dashboards])
            .await
            .is_err());
        assert!(state.assert_record_table_is_on("Dashboard").await.is_err());
        assert!(state.assert_record_table_is_on("").await.is_ok());

        state.clear_disabled_products();
        assert!(state
            .assert_product_is_on(ProductKey::Dashboards)
            .await
            .is_ok());
        assert!(state.assert_record_table_is_on("Dashboard").await.is_ok());

        // Live PG-backed builders (`with_auth_resolver`, `with_security_connections`,
        // `with_server_products` + `assert_record_table_is_on` via ServerProducts).
        if let Ok(Some((_db, pool))) = ou_db_pg::testing::fresh_pool().await {
            let auth: Arc<dyn AuthResolver> = Arc::new(InMemoryAuthResolver::default());
            let pg_svc = Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::default(),
            ));
            let deps = ou_workers::ExecutorDeps::new(
                pool.clone(),
                Arc::clone(&pg_svc),
                Arc::new(LocalCacheBackend::new(16)),
            );
            let sec = SecurityConnections::new(deps);
            let mut sp_warnings = Vec::new();
            let sp = ServerProducts::from_env(
                pg_svc,
                &EnvSource::from_pairs([("SERVER_PRODUCTS", "incident-response")]),
                &mut sp_warnings,
            );
            let state = state
                .with_auth_resolver(auth)
                .with_security_connections(sec)
                .with_server_products(sp);
            assert!(state
                .assert_product_is_on(ProductKey::Dashboards)
                .await
                .is_err());
            assert!(state.assert_record_table_is_on("Dashboard").await.is_err());
            assert!(state.assert_record_table_is_on("Project").await.is_ok());
        }
    }

    #[test]
    fn the_servers_settings_print_no_secret() {
        let settings = ServerSettings {
            host: "status.example.test".to_string(),
            http_protocol: "https".to_string(),
            encryption_secret: "top-secret-enc".to_string(),
            token_signing_key: "top-secret-jwt".to_string(),
            issues_free_custom_domain_certificates: true,
        };
        let dbg = format!("{settings:?}");
        assert!(dbg.contains("status.example.test"));
        assert!(!dbg.contains("top-secret-enc"));
        assert!(!dbg.contains("top-secret-jwt"));
    }

    #[test]
    fn a_projects_plan_is_known_by_its_price_or_its_name() {
        let plan = SubscriptionPlan {
            name: "Growth".to_string(),
            monthly_plan_id: "price_growth_m".to_string(),
            yearly_plan_id: "price_growth_y".to_string(),
        };
        let config = PlatformConfig::default().with_subscription_plans(vec![plan]);
        for (stored, plan) in [
            (Some("price_growth_m"), Some(PlanType::Growth)),
            (Some("price_growth_y"), Some(PlanType::Growth)),
            (Some("Scale"), Some(PlanType::Scale)),
            (None, None),
        ] {
            let read = resolve_plan_type_from_list(&config.subscription_plans, stored);
            assert_eq!(read, plan, "{stored:?}");
        }
    }

    #[test]
    fn caller_principal_respects_blocked_operational_wildcards_and_reads_every_record() {
        let base = CallerPrincipal {
            kind: CredentialKind::HumanSession,
            user_id: Some("u-1".to_string()),
            user_name: None,
            project_id: Some("p-1".to_string()),
            permissions: HashSet::new(),
            project_wide_permissions: HashSet::new(),
            blocked_permissions: HashSet::new(),
            label_blocked_permissions: HashSet::new(),
            is_master_admin: false,
            is_project_member: true,
            is_read_only: false,
        };

        // Operational read wildcard grants Read on Monitor (and reads_every_record_of when
        // project-wide).
        let mut wildcard_only = base.clone();
        wildcard_only
            .permissions
            .insert("ReadAllOperationalResources".to_string());
        wildcard_only
            .project_wide_permissions
            .insert("ReadAllOperationalResources".to_string());
        assert!(wildcard_only.may("Monitor", DatabaseRequestType::Read));
        assert!(wildcard_only.reads_every_record_of("Monitor"));

        // Blocking ReadAllOperationalResources revokes the wildcard in both `may` and
        // `reads_every_record_of`.
        let mut wildcard_blocked = wildcard_only.clone();
        wildcard_blocked
            .blocked_permissions
            .insert("ReadAllOperationalResources".to_string());
        assert!(!wildcard_blocked.may("Monitor", DatabaseRequestType::Read));
        assert!(!wildcard_blocked.reads_every_record_of("Monitor"));

        // Label-blocking the wildcard narrows `reads_every_record_of` (returns false), while
        // table-level `may` stays true so row-level CRUD filtering can narrow records.
        let mut wildcard_label_blocked = wildcard_only.clone();
        wildcard_label_blocked
            .label_blocked_permissions
            .insert("ReadAllOperationalResources".to_string());
        assert!(wildcard_label_blocked.may("Monitor", DatabaseRequestType::Read));
        assert!(!wildcard_label_blocked.reads_every_record_of("Monitor"));

        // Blocking the wildcard takes away ONLY the wildcard, not an explicit table grant.
        let mut explicit_plus_blocked_wildcard = wildcard_blocked;
        explicit_plus_blocked_wildcard
            .permissions
            .insert("ReadProjectMonitor".to_string());
        explicit_plus_blocked_wildcard
            .project_wide_permissions
            .insert("ReadProjectMonitor".to_string());
        assert!(explicit_plus_blocked_wildcard.may("Monitor", DatabaseRequestType::Read));
        assert!(explicit_plus_blocked_wildcard.reads_every_record_of("Monitor"));
    }
}
