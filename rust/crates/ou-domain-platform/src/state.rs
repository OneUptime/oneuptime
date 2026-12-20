//! Shared domain models, trait-based storage/provider interfaces, and
//! complete in-memory reference implementations for `ou-domain-platform`.

use crate::calendar_feed_cache::CalendarFeedCache;
use crate::live_data_source::{clickhouse_config_from_settings, LiveDataSourceExecutor};
use crate::maintenance_calendar::{
    TeamMaintenanceCalendarData, TeamMaintenanceCalendarEvent, MAINTENANCE_CALENDAR_MAX_EVENTS,
};
use crate::node_rows::{ContentRead, NodeRow};
use crate::not_served::NotServed;
use crate::oncall_calendar_feed::ScheduleSegments;
use crate::rule_run::RuleRuns;
use crate::security_connections::SecurityConnections;
use crate::status_page_subscribers::{LiveSubscriberNotifier, SubscriberMessageLimits};
use crate::topology::{
    evaluate_collection_page, evaluate_collection_search, evaluate_entity,
    evaluate_entity_all_time, evaluate_entity_all_time_connections, evaluate_entity_connections,
    evaluate_infrastructure, evaluate_service_map, TopologyCollectionRequest,
    TopologyCollectionSearchRequest, TopologyEntityAllTimeConnectionsRequest,
    TopologyEntityAllTimeRequest, TopologyEntityConnectionsRequest, TopologyEntityRequest,
};
use crate::PlatformError;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_base_api::{AuthResolver, SubscriptionPlan};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_config::{ConfigWarning, DatastoreConfig, EnvSource};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::server_products::{
    off_product_of_record_table, parse_server_products_starting_value, product_off_message,
    server_products_off, OffProduct, ProductKey, ServerProductOffReason, ServerProducts,
    SERVER_PRODUCTS_ENV_VAR,
};
use ou_db_pg::trial_features::{NothingHeldBack, TrialFeatureGate};
use ou_db_pg::{
    find_table, operational_wildcard_for, AuditEmitter, DatabaseRequestType, DbError,
    ModelEventEmitters, PgService, PgServiceConfig, PlanType, RbacEngine, RealtimeEventEmitter,
    SqlxPgExecutor, WorkflowTriggerEmitter,
};
use ou_domain_core::message_limits::{MessageLimitConfig, MessageLimits};
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_notifications::email_service::MailService;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_user_groups::WorkspaceUserGroupSync;
use ou_security::{
    CaptchaVerifier, ClientIpResolver, FormRateLimit, FormRateLimitConfig, InMemoryRateLimitStore,
    OnCallCalendarFeedRateLimit, OnCallCalendarFeedRateLimitConfig, PublicDashboardRateLimit,
    PublicDashboardRateLimitConfig, RateLimitStore,
};
use ou_wire::ExceptionCode;
use ou_workers::external_calendars::{ExternalCalendarReader, LinkAccess, LinkSecrets};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use tokio::sync::{watch, Mutex, Semaphore};
use uuid::Uuid;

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
        !accepted
            .iter()
            .any(|permission| self.blocked_permissions.contains(*permission))
            && (accepted
                .iter()
                .any(|permission| self.permissions.contains(*permission))
                || wildcard.is_some_and(|permission| self.permissions.contains(permission)))
    }

    /// Whether every record of `table_name` in the project is the caller's to
    /// read (`DatabaseService.readsEveryRecordInProject`): a permission the
    /// table accepts for reading reaches the whole project, and no block row
    /// narrows it.
    pub fn reads_every_record_of(&self, table_name: &str) -> bool {
        if self.is_master_admin {
            return true;
        }
        let Some(table) = find_table(table_name) else {
            return false;
        };
        let accepted = table.read_permissions();
        accepted
            .iter()
            .any(|permission| self.project_wide_permissions.contains(*permission))
            && !accepted.iter().any(|permission| {
                self.blocked_permissions.contains(*permission)
                    || self.label_blocked_permissions.contains(*permission)
            })
    }
}

// ============================================================================
// Configuration
// ============================================================================

/// Installation and runtime configuration for `ou-domain-platform`.
#[derive(Debug)]
pub struct PlatformConfig {
    /// Mounted app name (default `"api"`). `StatusAPI` and `VersionAPI` mount on
    /// both `/{app_name}` and `/`.
    pub app_name: String,
    /// Application version returned by `GET /version`.
    pub app_version: String,
    /// Git commit SHA returned by `GET /version`.
    pub git_sha: String,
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
    /// Hard timeout ceiling for `/status/ready` (default `3500` ms).
    pub ready_check_timeout_ms: u64,
    /// Health check result TTL cache duration (default `5000` ms).
    pub health_check_cache_ttl_ms: u64,
    /// Max concurrent `.ics` calendar feed renders (default `4`).
    pub calendar_render_concurrency: usize,
    /// Retry-After seconds returned on kill switch or render cap.
    pub calendar_kill_switch_retry_after_secs: u64,
    /// How the client's address is read (`TRUSTED_PROXY_HOPS`): from the
    /// trusted, right-hand end of `X-Forwarded-For`.
    pub client_ip: ClientIpResolver,
    /// Graceful shutdown flag (immediately fails `/status/ready` with 503).
    pub graceful_shutdown: AtomicBool,
    /// Process liveness error (causes `/status/live` to return 500 without hitting datastores).
    pub process_liveness_error: RwLock<Option<String>>,
    /// Deterministic clock override for tests (`None` uses `Utc::now()`).
    pub now_override: RwLock<Option<DateTime<Utc>>>,
    /// Optional ClickHouse client configuration (`for_server` populates this from env).
    pub clickhouse: Option<ClickHouseConfig>,
    /// Subscription plans defined by `SUBSCRIPTION_PLAN_*` environment variables.
    pub subscription_plans: Vec<SubscriptionPlan>,
    /// hCaptcha verifier (`CAPTCHA_ENABLED` + `CAPTCHA_SECRET_KEY`).
    pub captcha: CaptchaVerifier,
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
            app_name: "api".to_string(),
            app_version: "18.7.0".to_string(),
            git_sha: "dev".to_string(),
            http_protocol: "https".to_string(),
            host: "oneuptime.com".to_string(),
            encryption_secret: "oneuptime-platform-dev-secret-key".to_string(),
            token_signing_key: "oneuptime-platform-dev-secret-key".to_string(),
            is_billing_enabled: true,
            previous_encryption_secret: None,
            issues_free_custom_domain_certificates: false,
            disable_on_call_calendar_feed: AtomicBool::new(false),
            ready_check_timeout_ms: 3500,
            health_check_cache_ttl_ms: 5000,
            calendar_render_concurrency: 4,
            calendar_kill_switch_retry_after_secs: 3600,
            client_ip: ClientIpResolver::default(),
            graceful_shutdown: AtomicBool::new(false),
            process_liveness_error: RwLock::new(None),
            now_override: RwLock::new(None),
            clickhouse: None,
            subscription_plans: Vec::new(),
            captcha: CaptchaVerifier::new(false, None),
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

    /// Resolves a project's `paymentProviderPlanId` to a [`PlanType`].
    pub fn resolve_plan_type(&self, plan_id: Option<&str>) -> Option<PlanType> {
        resolve_plan_type_from_list(&self.subscription_plans, plan_id)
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
    pub fn set_now(&self, now: Option<DateTime<Utc>>) {
        *self.now_override.write() = now;
    }

    /// Returns whether graceful shutdown is in progress.
    pub fn is_shutting_down(&self) -> bool {
        self.graceful_shutdown.load(Ordering::SeqCst)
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
// Wave 5 Models: SLOs, Status Pages, Scheduled Maintenance, Forms
// ============================================================================

/// SLI type for a Service Level Objective.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SliType {
    /// Time-based monitor uptime SLI.
    #[serde(rename = "Monitor Uptime")]
    MonitorUptime,
    /// Span-based request success SLI.
    #[serde(rename = "Request Success")]
    RequestSuccess,
    /// Span-based request latency SLI.
    #[serde(rename = "Request Latency")]
    RequestLatency,
    /// Telemetry metric (Counter or Histogram) SLI.
    #[serde(rename = "Metric")]
    Metric,
}

impl SliType {
    /// Returns `true` for event-based SLIs (`RequestSuccess`, `RequestLatency`, `Metric`).
    pub const fn is_event_sli(self) -> bool {
        matches!(
            self,
            Self::RequestSuccess | Self::RequestLatency | Self::Metric
        )
    }

    /// Returns `true` for trace request SLIs (`RequestSuccess`, `RequestLatency`).
    pub const fn is_request_sli(self) -> bool {
        matches!(self, Self::RequestSuccess | Self::RequestLatency)
    }
}

/// How multi-monitor downtime is combined for Monitor Uptime SLIs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SloMultiMonitorMode {
    /// Downtime when any attached monitor is down (interval union).
    #[default]
    AnyDown,
    /// Sum of downtime / sum of monitored seconds across attached monitors.
    MonitorSecondsAverage,
}

/// SLO compliance window kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SloWindowType {
    /// Rolling `window_days` ending at `now`.
    #[default]
    Rolling,
    /// Calendar month in an IANA timezone.
    CalendarMonth,
}

/// SLO health status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SloStatus {
    /// Within error budget.
    #[default]
    Healthy,
    /// Remaining error budget at or below at-risk threshold.
    #[serde(rename = "At Risk")]
    AtRisk,
    /// Error budget exhausted (`<= 0%`).
    #[serde(rename = "Budget Exhausted")]
    BudgetExhausted,
    /// Missing configuration or monitors.
    Misconfigured,
    /// Evaluation paused.
    Paused,
}

/// One monitor status timeline interval used by Monitor Uptime SLIs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorTimelineEntry {
    /// Monitor ID.
    pub monitor_id: String,
    /// Status ID (compared against downtime status IDs).
    pub status_id: String,
    /// Inclusive start instant.
    pub starts_at: DateTime<Utc>,
    /// Exclusive end instant (`None` = still ongoing at `now`).
    pub ends_at: Option<DateTime<Utc>>,
    /// True when monitoring was turned off or before the monitor's first check.
    pub is_monitoring_off: bool,
}

/// One 5-minute `SloHistory` bucket for request or metric event SLIs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloEventBucket {
    /// Start of the 5-minute bucket.
    pub bucket_start: DateTime<Utc>,
    /// Good event count.
    pub good_count: u64,
    /// Total event count.
    pub total_count: u64,
    /// Optional `resource.service.version` for canary release checks.
    pub service_version: Option<String>,
}

/// Metric SLI kind (`Counter` or `Histogram`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SloMetricKind {
    /// Monotonic counter delta matching `good_filter`.
    Counter,
    /// Explicit-bucket histogram with observations `le <= good_at_or_under`.
    Histogram,
}

/// Metric SLI configuration (`metricQueryConfig`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloMetricQueryConfig {
    /// Metric name (must not start with `oneuptime.`).
    pub metric_name: String,
    /// Counter or Histogram.
    pub kind: SloMetricKind,
    /// Counter good-event attribute filter (e.g., `@http.response.status_code:<500`).
    pub good_filter: Option<String>,
    /// Histogram upper bound for good observations (must be > 0).
    pub good_at_or_under: Option<f64>,
    /// Optional series narrowing filter.
    pub filter: Option<String>,
}

/// Burn rate rule stored on an SLO.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloBurnRateRuleRecord {
    /// Rule ID.
    pub id: String,
    /// Parent SLO ID.
    pub slo_id: String,
    /// Project ID.
    pub project_id: String,
    /// Rule name.
    pub name: String,
    /// Share of budget percentage (e.g. 2, 5, 10).
    pub budget_percentage: f64,
    /// Burn rate threshold.
    pub burn_rate_threshold: f64,
    /// Long window minutes.
    pub long_window_in_minutes: u32,
    /// Short window minutes.
    pub short_window_in_minutes: u32,
    /// Optional refire suppression minutes.
    pub refire_suppression_minutes: Option<u32>,
    /// Alert severity preference (`MostSevere` or `LeastSevere`).
    pub alert_severity: String,
    /// Whether rule is enabled.
    pub is_enabled: bool,
}

/// Error budget policy tier stored on an SLO.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloErrorBudgetPolicyTierRecord {
    /// Tier ID.
    pub id: String,
    /// Parent SLO ID.
    pub slo_id: String,
    /// Project ID.
    pub project_id: String,
    /// Tier name (`Caution`, `Reliability first`, `Budget exhausted`).
    pub name: String,
    /// Remaining budget threshold percentage (`0..=100`).
    pub threshold_percentage: f64,
    /// Markdown policy agreement ("what we do").
    pub what_we_do: String,
    /// Whether entering this tier freezes deployments.
    pub freezes_deployments: bool,
}

/// Stored Service Level Objective record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SloRecord {
    /// SLO UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Human-readable SLO name.
    pub name: String,
    /// SLI type.
    pub sli_type: SliType,
    /// Target percentage (`0 < target < 100`).
    pub target_percentage: f64,
    /// Rolling or CalendarMonth window.
    pub window_type: SloWindowType,
    /// Rolling window days (default 30).
    pub window_days: Option<u32>,
    /// IANA timezone (default `"UTC"`).
    pub timezone: Option<String>,
    /// Multi-monitor combination mode.
    pub multi_monitor_mode: SloMultiMonitorMode,
    /// Attached monitor IDs (for Monitor Uptime).
    pub monitor_ids: Vec<String>,
    /// Monitor ID -> display name mapping (for monthly reports).
    pub monitor_names: BTreeMap<String, String>,
    /// Monitor status IDs considered downtime.
    pub downtime_status_ids: Vec<String>,
    /// Monitor timelines for Monitor Uptime evaluation.
    pub monitor_timelines: Vec<MonitorTimelineEntry>,
    /// Optional `firstMeasuredAt` timestamp per monitor (time before is excluded).
    pub monitor_first_measured_at: BTreeMap<String, DateTime<Utc>>,
    /// 5-minute `SloHistory` event buckets (for Request/Metric SLIs).
    pub event_buckets: Vec<SloEventBucket>,
    /// Optional metric query configuration (for Metric SLIs).
    pub metric_query_config: Option<SloMetricQueryConfig>,
    /// Current status.
    pub status: SloStatus,
    /// At-risk remaining budget threshold percentage (default 25.0).
    pub at_risk_threshold_percentage: f64,
    /// Currently active policy tier ID.
    pub active_policy_tier_id: Option<String>,
    /// Currently active policy tier name.
    pub active_policy_tier_name: Option<String>,
    /// Deploy gate flag (`false` when frozen by policy tier).
    pub deployments_allowed: bool,
    /// Timestamp when deployments were first frozen across consecutive freezing tiers.
    pub deployments_frozen_at: Option<DateTime<Utc>>,
}

/// A custom domain a status page is reached at (a `StatusPageDomain` row).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageDomainRecord {
    /// The domain (`fullDomain`), e.g. `status.acme.com`.
    pub full_domain: String,
    /// The token its CNAME check looks for (`cnameVerificationToken`).
    pub cname_verification_token: String,
    /// Whether its CNAME points here (`isCnameVerified`).
    pub is_cname_verified: bool,
    /// Whether OneUptime's certificate for it is in (`isSslProvisioned`).
    pub is_ssl_provisioned: bool,
    /// Whether it has a certificate of its own (`isCustomCertificate`).
    pub is_custom_certificate: bool,
}

/// A secret Node keeps hashed (a `HashedString` column and its salt column).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HashedSecret {
    /// The stored hash (`scrypt$…`, or a legacy SHA-256).
    pub hash: String,
    /// Its salt, for a salted hash.
    pub salt: Option<String>,
}

/// A status page that shows its overall status badge (`enableEmbeddedOverallStatus`,
/// not archived), with the token a badge link must carry.
#[derive(Clone, PartialEq, Eq)]
pub struct StatusPageBadgeRecord {
    /// The page's project.
    pub project_id: String,
    /// `embeddedOverallStatusToken` as read (decrypted), when one is set.
    pub token: Option<String>,
}

impl fmt::Debug for StatusPageBadgeRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatusPageBadgeRecord")
            .field("project_id", &self.project_id)
            .field("token", &self.token.as_ref().map(|_| "[redacted]"))
            .finish()
    }
}

/// A stored file (a `File` row).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredFile {
    /// File UUID.
    pub id: String,
    /// The project it was uploaded in, if any (`projectId`).
    pub project_id: Option<String>,
    /// Its name (`name`).
    pub name: String,
    /// Its type, as its uploader gave it (`fileType`).
    pub file_type: String,
    /// Its bytes (`file`).
    pub bytes: Vec<u8>,
}

/// Stored Status Page record: a `StatusPage` row with its domains, files,
/// sign-in providers and embedded forms.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageRecord {
    /// Status Page UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Display name.
    pub name: String,
    /// Public page title (`pageTitle`), preferred over internal `name` on public surfaces.
    #[serde(default)]
    pub page_title: Option<String>,
    /// Description / SEO summary.
    pub description: String,
    /// Public page description (`pageDescription`), preferred over internal `description`.
    #[serde(default)]
    pub page_description: Option<String>,
    /// Default language (`defaultLanguage`).
    #[serde(default)]
    pub default_language: Option<String>,
    /// Color theme (`Light`, `Dark`, `System`).
    #[serde(default)]
    pub theme: Option<String>,
    /// Visual theme (`Modern`, `Classic`, etc.).
    #[serde(default)]
    pub visual_theme: Option<String>,
    /// Its custom domains (`StatusPageDomain`).
    pub domains: Vec<StatusPageDomainRecord>,
    /// Whether publicly visible.
    pub is_public: bool,
    /// Whether archived / disabled.
    pub is_archived: bool,
    /// Whether the owning project is blocked.
    #[serde(default)]
    pub is_project_blocked: bool,
    /// The addresses and ranges that may read it, public or not (`ipWhitelist`); none
    /// lets every address in.
    #[serde(default)]
    pub ip_allowlist: Vec<String>,
    /// Whether its readers sign in with single sign-on only (`requireSsoForLogin`).
    #[serde(default)]
    pub require_sso_for_login: bool,
    /// Whether search engine indexing is enabled.
    pub is_search_engine_indexing_enabled: bool,
    /// Its master password, when one is turned on and set
    /// (`enableMasterPassword`, `masterPassword`, `masterPasswordSalt`).
    pub master_password: Option<HashedSecret>,
    /// Whether SSO is enabled.
    pub sso_enabled: bool,
    /// Whether OIDC is enabled.
    pub oidc_enabled: bool,
    /// Enabled SAML SSO providers (used by in-memory store; PostgreSQL reads `"StatusPageSSO"`).
    #[serde(default)]
    pub sso_providers: Vec<Value>,
    /// Enabled OIDC providers (used by in-memory store; PostgreSQL reads `"StatusPageOIDC"`).
    #[serde(default)]
    pub oidc_providers: Vec<Value>,
    /// Whether it shows announcements (`showAnnouncementsOnStatusPage`).
    pub show_announcements: bool,
    /// Whether it shows scheduled maintenance events
    /// (`showScheduledMaintenanceEventsOnStatusPage`).
    pub show_scheduled_maintenance_events: bool,
    /// Embedded form IDs attached to the status page.
    pub embedded_form_ids: Vec<String>,
    /// Its images (favicon, logo, dark-theme-logo, cover-image) by key.
    pub assets: BTreeMap<String, Vec<u8>>,
    /// MIME content types for `assets` keyed by asset name (`"logo"`, `"favicon"`, etc.).
    #[serde(default)]
    pub asset_file_types: BTreeMap<String, String>,
}

/// One header or footer link returned in a status page's master-page payload.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageMasterPageLink {
    /// Link UUID (`_id`).
    pub id: String,
    /// Link display title.
    pub title: String,
    /// External target URL; absent for an internal navigation tab.
    pub link: Option<String>,
    /// Internal destination for a custom status page tab; absent for external links.
    #[serde(default)]
    pub navigation_path: Option<String>,
    /// Hidden links are kept for editing but never sent to visitors.
    #[serde(default)]
    pub is_hidden: bool,
    /// Sort order (`order ASC`).
    pub order: Option<i32>,
}

/// Minimal form metadata read by `StatusPageAPI.readMasterPage` to decide `hasForms`.
/// Never serialized into the response.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageMasterPageForm {
    /// Form UUID.
    pub id: String,
    /// Project UUID owning the form.
    pub project_id: String,
    /// Whether the form is enabled.
    pub is_enabled: bool,
    /// Whether the form requires visitor sign-in.
    pub require_sign_in: bool,
}

/// Ownership metadata (and optional bytes for `POST /master-page`) of a status page image.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageMasterPageImage {
    /// File UUID (`_id`).
    pub id: String,
    /// Owning project UUID (used by `keepOwnStatusPageImages`, never serialized).
    pub project_id: Option<String>,
    /// File name.
    pub name: String,
    /// File MIME type.
    pub file_type: String,
    /// Raw file bytes (populated only on `POST /master-page`).
    pub bytes: Option<Vec<u8>>,
}

/// Complete settings row and related metadata read by `GET|POST /status-page/master-page/{id}`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageMasterPageRecord {
    /// Status Page UUID (`_id`).
    pub id: String,
    /// Owning project UUID (never serialized).
    pub project_id: String,
    /// Whether the owning project is blocked by a master admin.
    pub is_project_blocked: bool,
    /// Whether the owning project's billing plan includes Forms (`PlanType::Growth`).
    pub project_on_forms_plan: bool,
    /// Whether the status page is archived.
    pub is_archived: bool,
    /// Internal page name (fallback for `pageTitle`; never serialized as `name`).
    pub name: String,
    /// URL slug.
    pub slug: Option<String>,
    /// Cover image file UUID.
    pub cover_image_file_id: Option<String>,
    /// Logo file UUID.
    pub logo_file_id: Option<String>,
    /// Dark theme logo file UUID.
    pub dark_theme_logo_file_id: Option<String>,
    /// Favicon file UUID.
    pub favicon_file_id: Option<String>,
    /// Cover image file record (for ownership check and POST inlining).
    pub cover_image_file: Option<StatusPageMasterPageImage>,
    /// Logo file record.
    pub logo_file: Option<StatusPageMasterPageImage>,
    /// Dark theme logo file record.
    pub dark_theme_logo_file: Option<StatusPageMasterPageImage>,
    /// Favicon file record.
    pub favicon_file: Option<StatusPageMasterPageImage>,
    /// Logo alt text.
    pub logo_alt_text: Option<String>,
    /// Cover image alt text.
    pub cover_image_alt_text: Option<String>,
    /// Public page title.
    pub page_title: Option<String>,
    /// Public page description.
    pub page_description: Option<String>,
    /// Footer copyright text.
    pub copyright_text: Option<String>,
    /// Whether to hide "Powered by OneUptime" branding.
    pub hide_powered_by_oneuptime_branding: bool,
    /// Email subscribers enabled.
    pub enable_email_subscribers: bool,
    /// Slack subscribers enabled.
    pub enable_slack_subscribers: bool,
    /// Microsoft Teams subscribers enabled.
    pub enable_microsoft_teams_subscribers: bool,
    /// Webhook subscribers enabled.
    pub enable_webhook_subscribers: bool,
    /// SMS subscribers enabled.
    pub enable_sms_subscribers: bool,
    /// Whether the status page is public.
    pub is_public_status_page: bool,
    /// Raw `enableMasterPassword` switch stored on the row.
    pub enable_master_password: bool,
    /// Whether a non-empty `masterPassword` hash is stored (hash never leaves server).
    pub has_master_password: bool,
    /// Whether subscribers may choose specific resources.
    pub allow_subscribers_to_choose_resources: bool,
    /// Whether subscribers may choose specific event types.
    pub allow_subscribers_to_choose_event_types: bool,
    /// Whether visitors can select public incident categories.
    #[serde(default)]
    pub allow_subscribers_to_choose_incident_categories: bool,
    /// Whether subscribers are limited to private users.
    pub limit_subscribers_to_private_users: bool,
    /// Whether SSO is required for login.
    pub require_sso_for_login: bool,
    /// Raw `enableMagicLinkLogin` switch stored on the row.
    pub enable_magic_link_login: bool,
    /// Whether incidents tab is shown.
    pub show_incidents_on_status_page: bool,
    /// Whether announcements tab is shown.
    pub show_announcements_on_status_page: bool,
    /// Whether scheduled maintenance tab is shown.
    pub show_scheduled_maintenance_events_on_status_page: bool,
    /// Whether subscriber page is shown.
    pub show_subscriber_page_on_status_page: bool,
    /// Default language code.
    pub default_language: Option<String>,
    /// Enabled language codes JSON array.
    pub enabled_languages: Option<Value>,
    /// Color theme (`Light`, `Dark`, `System`).
    pub theme: Option<String>,
    /// Visual theme preset (`Modern`, `Bold`, `Minimal`, `Compact`).
    pub visual_theme: Option<String>,
    /// IP allowlist text (used only for `isOpenToEveryone`, never serialized).
    pub ip_whitelist: Option<String>,
    /// Custom CSS (populated ONLY when `allowStatusPageCustomizations == true`).
    pub custom_css: Option<String>,
    /// Custom JavaScript (populated ONLY when `allowStatusPageCustomizations == true`).
    pub custom_javascript: Option<String>,
    /// Custom header HTML (populated ONLY when `allowStatusPageCustomizations == true`).
    pub header_html: Option<String>,
    /// Custom footer HTML (populated ONLY when `allowStatusPageCustomizations == true`).
    pub footer_html: Option<String>,
    /// Header links ordered by `order ASC`.
    pub header_links: Vec<StatusPageMasterPageLink>,
    /// Footer links ordered by `order ASC`.
    pub footer_links: Vec<StatusPageMasterPageLink>,
    /// Count of enabled `StatusPageSSO` rows.
    pub has_enabled_sso: u64,
    /// Attached forms read solely to evaluate `hasForms`.
    pub forms: Vec<StatusPageMasterPageForm>,
}

impl Default for StatusPageMasterPageRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            project_id: String::new(),
            is_project_blocked: false,
            project_on_forms_plan: true,
            is_archived: false,
            name: String::new(),
            slug: None,
            cover_image_file_id: None,
            logo_file_id: None,
            dark_theme_logo_file_id: None,
            favicon_file_id: None,
            cover_image_file: None,
            logo_file: None,
            dark_theme_logo_file: None,
            favicon_file: None,
            logo_alt_text: None,
            cover_image_alt_text: None,
            page_title: None,
            page_description: None,
            copyright_text: None,
            hide_powered_by_oneuptime_branding: false,
            enable_email_subscribers: true,
            enable_slack_subscribers: false,
            enable_microsoft_teams_subscribers: false,
            enable_webhook_subscribers: false,
            enable_sms_subscribers: false,
            is_public_status_page: true,
            enable_master_password: false,
            has_master_password: false,
            allow_subscribers_to_choose_resources: false,
            allow_subscribers_to_choose_event_types: false,
            allow_subscribers_to_choose_incident_categories: false,
            limit_subscribers_to_private_users: false,
            require_sso_for_login: false,
            enable_magic_link_login: true,
            show_incidents_on_status_page: true,
            show_announcements_on_status_page: true,
            show_scheduled_maintenance_events_on_status_page: true,
            show_subscriber_page_on_status_page: true,
            default_language: Some("en".to_string()),
            enabled_languages: None,
            theme: Some("Light".to_string()),
            visual_theme: Some("Modern".to_string()),
            ip_whitelist: None,
            custom_css: None,
            custom_javascript: None,
            header_html: None,
            footer_html: None,
            header_links: Vec::new(),
            footer_links: Vec::new(),
            has_enabled_sso: 0,
            forms: Vec::new(),
        }
    }
}

/// One `InventoryItem` row for Topology queries and in-memory / twin testing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopologyInventoryItemRecord {
    /// Item UUID (`_id`).
    pub id: String,
    /// Project UUID (`projectId`).
    pub project_id: String,
    /// Unique entity key (`entityKey`).
    pub entity_key: String,
    /// Entity type (`entityType`, e.g. `"service"`, `"k8s.pod"`, `"network.device"`).
    pub entity_type: String,
    /// Human-readable display name (`displayName`).
    pub display_name: Option<String>,
    /// Lifecycle source (`"discovered"`, `"inventory"`, `"manual"`).
    pub source: String,
    /// First time observed (`firstSeenAt`).
    pub first_seen_at: Option<DateTime<Utc>>,
    /// Most recent heartbeat (`lastSeenAt`).
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Linked typed table name (`resourceType`).
    pub resource_type: Option<String>,
    /// Linked typed table UUID (`resourceId`).
    pub resource_id: Option<String>,
    /// Identifying resource attributes (`identifyingAttributes`).
    pub identifying_attributes: Option<Map<String, Value>>,
    /// Descriptive resource attributes (`descriptiveAttributes`).
    pub descriptive_attributes: Option<Map<String, Value>>,
    /// Whether archived (`isArchived`).
    pub is_archived: bool,
    /// Row creation instant (`createdAt`, used for duplicate-key tie-breaking).
    pub created_at: DateTime<Utc>,
}

/// One `InventoryItemRelationship` row for Topology queries and in-memory / twin testing.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TopologyInventoryRelationshipRecord {
    /// Relationship UUID (`_id`).
    pub id: String,
    /// Project UUID (`projectId`).
    pub project_id: String,
    /// Source entity key (`fromEntityKey`).
    pub from_entity_key: String,
    /// Target entity key (`toEntityKey`).
    pub to_entity_key: String,
    /// Relationship type (`"depends-on"`, `"runs-on"`, `"hosted-on"`, `"part-of"`, `"member-of"`, ...).
    pub relationship_type: String,
    /// Observed call count (`callCount`).
    pub call_count: Option<i64>,
    /// Observed error count (`errorCount`).
    pub error_count: Option<i64>,
    /// Observed average latency in ms (`avgDurationMs`).
    pub avg_duration_ms: Option<i64>,
    /// Most recent observation (`lastSeenAt`).
    pub last_seen_at: Option<DateTime<Utc>>,
    /// Row creation instant (`createdAt`).
    pub created_at: DateTime<Utc>,
}

/// What a status page shows, as the overview routes here give it. Node
/// builds this from its monitors, incidents, episodes, events and
/// announcements; no store reads it from Node's tables yet, so only the
/// in-memory store holds it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageContent {
    /// Overall status label (e.g. `"Operational"`, `"Degraded"`).
    pub overall_status: String,
    /// Overall uptime percentage.
    pub uptime_percentage: f64,
    /// Listed resource IDs/names.
    pub resources: Vec<Value>,
    /// Public incidents shown on the status page.
    pub incidents: Vec<Value>,
    /// Public episodes shown on the status page.
    pub episodes: Vec<Value>,
    /// Public scheduled maintenance events shown on the status page.
    pub scheduled_maintenances: Vec<Value>,
    /// Public announcements shown on the status page.
    pub announcements: Vec<Value>,
}

/// What the in-memory store answers for a status page's contents, which
/// are read from Node's tables (#14031).
pub const CONTENTS_IN_POSTGRES_ONLY: &str =
    "A status page's contents are read from PostgreSQL, and this server keeps its records in memory.";

/// What files are attached to: the records the attachment routes serve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AttachmentOwner {
    /// A `StatusPageAnnouncement` (its `StatusPageAnnouncementFile`s).
    StatusPageAnnouncement,
    /// A `ScheduledMaintenancePublicNote` (its `ScheduledMaintenancePublicNoteFile`s).
    ScheduledMaintenancePublicNote,
    /// A `ScheduledMaintenanceInternalNote` (its `ScheduledMaintenanceInternalNoteFile`s).
    ScheduledMaintenanceInternalNote,
}

/// A record files are attached to, as the attachment routes read it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachmentHolder {
    /// Record UUID.
    pub id: String,
    /// What it is.
    pub owner: AttachmentOwner,
    /// Its project.
    pub project_id: String,
    /// Its attached files.
    pub file_ids: Vec<String>,
    /// An announcement's status pages (`AnnouncementStatusPage`).
    pub status_page_ids: Vec<String>,
    /// When an announcement starts showing (`showAnnouncementAt`).
    pub show_at: Option<DateTime<Utc>>,
    /// A note's scheduled maintenance event.
    pub scheduled_maintenance_id: Option<String>,
    /// Whether a public note is published (`isPublished`); one waiting for
    /// approval is shown nowhere.
    pub is_published: bool,
}

/// Status page subscriber record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageSubscriberRecord {
    /// Subscriber UUID.
    pub id: String,
    /// Status Page UUID.
    pub status_page_id: String,
    /// Project UUID.
    pub project_id: String,
    /// Subscriber email/phone/webhook destination.
    pub subscriber_email: Option<String>,
    /// Secret unsubscribe/manage token (never exposed by legacy redirect!).
    pub unsubscribe_token: String,
    /// Whether confirmed.
    pub is_confirmed: bool,
    /// Whether unsubscribed.
    pub is_unsubscribed: bool,
    /// Subscribed resource IDs.
    pub subscribed_resource_ids: Vec<String>,
}

/// Full status page subscriber record covering all 5 contact channels,
/// confirmation codes, language, team-added provenance, and resource/event-type flags
/// (`StatusPageSubscriberService`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageSubscriberFull {
    /// Core subscriber fields.
    pub record: StatusPageSubscriberRecord,
    /// SMS phone number (E.164).
    pub subscriber_phone: Option<String>,
    /// Slack incoming webhook URL (stored encrypted in PG).
    pub slack_incoming_webhook_url: Option<String>,
    /// Slack workspace name.
    pub slack_workspace_name: Option<String>,
    /// Microsoft Teams incoming webhook URL (stored encrypted in PG).
    pub microsoft_teams_incoming_webhook_url: Option<String>,
    /// Microsoft Teams workspace name.
    pub microsoft_teams_workspace_name: Option<String>,
    /// Generic webhook URL (stored encrypted in PG).
    pub subscriber_webhook: Option<String>,
    /// 64-hex confirmation code sent in the confirmation link.
    pub subscription_confirmation_token: Option<String>,
    /// Whether the team added this subscriber (dashboard/API/workflow) vs visitor sign-up.
    pub is_added_by_team: bool,
    /// Whether to send the "You have subscribed" welcome message.
    pub send_you_have_subscribed_message: bool,
    /// Normalized subscriber language code (e.g. `"en"`, `"de"`), or `None` for page default.
    pub language: Option<String>,
    /// Creation timestamp (used for 24h confirmation-link expiry & `holdsItsContact`).
    pub created_at: Option<DateTime<Utc>>,
    /// Timestamp when unsubscribed.
    pub unsubscribed_at: Option<DateTime<Utc>>,
    /// Teammate who added this subscriber (for `notifyTeamOfUnsubscribe`).
    pub created_by_user_id: Option<String>,
    /// Whether subscribed to all resources on the status page.
    pub is_subscribed_to_all_resources: bool,
    /// Whether subscribed to all status page event types.
    pub is_subscribed_to_all_event_types: bool,
    /// Specific event types when `is_subscribed_to_all_event_types == false`.
    pub status_page_event_types: Vec<String>,
    /// All categories by default, including categories added later.
    pub is_subscribed_to_all_incident_categories: bool,
    /// Public category IDs selected on this page.
    pub status_page_incident_category_ids: Vec<String>,
}

impl StatusPageSubscriberFull {
    /// Wraps a minimal [`StatusPageSubscriberRecord`] with Node's default extra fields.
    pub fn from_record(record: StatusPageSubscriberRecord) -> Self {
        let all_resources = record.subscribed_resource_ids.is_empty();
        Self {
            record,
            subscriber_phone: None,
            slack_incoming_webhook_url: None,
            slack_workspace_name: None,
            microsoft_teams_incoming_webhook_url: None,
            microsoft_teams_workspace_name: None,
            subscriber_webhook: None,
            subscription_confirmation_token: None,
            is_added_by_team: false,
            send_you_have_subscribed_message: true,
            language: None,
            created_at: None,
            unsubscribed_at: None,
            created_by_user_id: None,
            is_subscribed_to_all_resources: all_resources,
            is_subscribed_to_all_event_types: true,
            status_page_event_types: Vec::new(),
            is_subscribed_to_all_incident_categories: true,
            status_page_incident_category_ids: Vec::new(),
        }
    }
}

/// Page- and project-level subscriber settings read by `StatusPageSubscriberService`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageSubscriberPolicy {
    /// Status Page UUID.
    pub status_page_id: String,
    /// Owning Project UUID.
    pub project_id: String,
    /// Page display title (falls back to name).
    pub page_title: String,
    /// Public base URL of the status page (custom domain or empty to resolve from server config).
    pub status_page_url: String,
    /// Whether the status page is archived.
    pub is_archived: bool,
    /// Whether the owning project is blocked by a master admin.
    pub is_project_blocked: bool,
    /// Whether subscriptions are shown/enabled on the status page (`showSubscriberPageOnStatusPage`).
    pub show_subscriber_page_on_status_page: bool,
    /// Whether the status page is public (`isPublicStatusPage`).
    pub is_public_status_page: bool,
    /// Optional status page logo URL (`{statusPageUrl}/logo` or API logo URL).
    pub logo_url: Option<String>,
    /// Optional custom `ProjectSmtpConfig` ID configured on the status page (`smtpConfigId`).
    pub smtp_config_id: Option<String>,
    /// The page's own Call & SMS config (`callSmsConfigId`): its subscribers are texted through
    /// it, or through the server's settings without one.
    pub call_sms_config_id: Option<String>,
    /// Optional custom email footer text when `enableCustomSubscriberEmailNotificationFooterText` is enabled.
    pub custom_footer_text: Option<String>,
    /// The page's Default Language (`defaultLanguage`): a subscriber without a language of its
    /// own is written to in it (`SubscriberLanguage.getStatusPageLanguage`).
    pub default_language: Option<String>,
    /// Channel enablement flags.
    pub enable_email_subscribers: bool,
    pub enable_sms_subscribers: bool,
    pub enable_slack_subscribers: bool,
    pub enable_microsoft_teams_subscribers: bool,
    pub enable_webhook_subscribers: bool,
    /// Restricts subscribers to private users of the status page (email only).
    pub limit_subscribers_to_private_users: bool,
    /// Optional allowlist of email domains (lowercased, stripped of leading `@`).
    pub allowed_subscriber_email_domains: Vec<String>,
    /// Whether the project is on the Free billing plan.
    pub is_free_plan: bool,
    /// Whether the project's billing subscription is unpaid.
    pub is_subscription_unpaid: bool,
    /// Count of existing active subscribers in the project (for Free plan limit).
    pub project_subscriber_count: u64,
}

impl Default for StatusPageSubscriberPolicy {
    fn default() -> Self {
        Self {
            status_page_id: String::new(),
            project_id: String::new(),
            page_title: String::new(),
            status_page_url: String::new(),
            is_archived: false,
            is_project_blocked: false,
            show_subscriber_page_on_status_page: true,
            is_public_status_page: true,
            logo_url: None,
            smtp_config_id: None,
            call_sms_config_id: None,
            custom_footer_text: None,
            default_language: None,
            enable_email_subscribers: true,
            enable_sms_subscribers: true,
            enable_slack_subscribers: true,
            enable_microsoft_teams_subscribers: true,
            enable_webhook_subscribers: true,
            limit_subscribers_to_private_users: false,
            allowed_subscriber_email_domains: Vec::new(),
            is_free_plan: false,
            is_subscription_unpaid: false,
            project_subscriber_count: 0,
        }
    }
}

/// Outcome returned when `atomic_unsubscribe_subscriber` actually transitions a
/// row from `isUnsubscribed = false` to `true`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsubscribedSubscriberOutcome {
    /// Unsubscribed subscriber UUID.
    pub subscriber_id: String,
    /// Owning Project UUID.
    pub project_id: String,
    /// Status Page UUID.
    pub status_page_id: String,
}

/// Kind of subscriber notification message sent by `StatusPageSubscriberService`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SubscriberNotificationKind {
    /// Confirmation link (`confirm-subscription/{id}?verification-token={code}`).
    Confirmation,
    /// Welcome ("You have subscribed") notification.
    Subscribed,
    /// Manage-subscription link (`update-subscription/{id}-{token}`).
    ManageSubscriptionLink,
}

/// Outbound subscriber message dispatched by [`SubscriberNotifier`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriberNotificationMessage {
    /// Message kind.
    pub kind: SubscriberNotificationKind,
    /// Project UUID.
    pub project_id: String,
    /// Status Page UUID.
    pub status_page_id: String,
    /// Subscriber UUID.
    pub subscriber_id: String,
    /// Status Page title.
    pub page_title: String,
    /// Channel (`email`, `sms`, `slack`, `microsoft-teams`, `webhook`).
    pub channel: String,
    /// Destination address/phone/webhook URL.
    pub destination: String,
    /// Action link (confirmation link, manage link, or unsubscribe link).
    pub action_url: String,
    /// Unsubscribe link (`{statusPageUrl}/unsubscribe/{id}-{token}`).
    pub unsubscribe_url: String,
    /// Language code if set.
    pub language: Option<String>,
    /// Public status page base URL (`https://...`).
    #[serde(default)]
    pub status_page_url: String,
    /// Optional status page logo URL for branded email templates.
    #[serde(default)]
    pub logo_url: Option<String>,
    /// Whether the status page is public (`isPublicStatusPage`).
    #[serde(default)]
    pub is_public_status_page: bool,
    /// Optional custom `ProjectSmtpConfig` ID (`smtpConfigId`).
    #[serde(default)]
    pub smtp_config_id: Option<String>,
    /// The page's own `ProjectCallSMSConfig` ID (`callSmsConfigId`), which a text goes out
    /// through; the server's settings send it without one.
    #[serde(default)]
    pub call_sms_config_id: Option<String>,
    /// Optional custom email footer text (`subscriberEmailNotificationFooterText`).
    #[serde(default)]
    pub footer_text: Option<String>,
    /// The page's own template of this message on its channel, when it has one that Node
    /// used (`StatusPageSubscriberNotificationTemplate`): an email's with the page's own SMTP
    /// config, a text's with its own Call & SMS config, and for the manage link Slack's and
    /// Microsoft Teams' too.
    #[serde(default)]
    pub template: Option<SubscriberMessageTemplate>,
    /// Whether the team added the subscriber (`isAddedByTeam`): its webhook is held to the
    /// rule for the team's own URLs, as Node's `StatusPageSubscriberWebhookUtil` held it.
    #[serde(default)]
    pub is_added_by_team: bool,
}

/// A status page's own template of a subscriber message
/// (`StatusPageSubscriberNotificationTemplate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriberMessageTemplate {
    /// Its email subject (`emailSubject`), a template too; the default subject without one.
    #[serde(default)]
    pub email_subject: Option<String>,
    /// Its body (`templateBody`).
    pub template_body: String,
}

/// Team notification emitted when a team-added subscriber unsubscribes itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamUnsubscribeNotice {
    /// Project UUID.
    pub project_id: String,
    /// Status Page UUID.
    pub status_page_id: String,
    /// Subscriber UUID.
    pub subscriber_id: String,
    /// The status page's name, else its title, else `Status Page` (Node's
    /// `statusPage.name || statusPage.pageTitle || "Status Page"`).
    pub status_page_name: String,
    /// The subscriber's channel, as Node's `StatusPageSubscriberUnsubscribeChannel` names it
    /// (`Email`, `SMS`, `Slack`, `MicrosoftTeams`, `Webhook`).
    pub channel: String,
    /// Its contact on it: the email address, the phone number (not masked), the workspace's
    /// name, or the webhook's host.
    pub contact: String,
    /// Source of unsubscribe (`unsubscribe-link`, `manage-subscription`, etc.).
    pub source: String,
    /// Who is told: the page's owners and the subscriber's creator who are members of the
    /// project, each once.
    pub recipients: Vec<NoticeRecipient>,
    /// When the unsubscribe occurred.
    pub unsubscribed_at: DateTime<Utc>,
    /// Who added the subscriber: the teammate's name, else their email address.
    pub added_by_name: Option<String>,
    /// When the subscriber was added.
    pub added_at: Option<DateTime<Utc>>,
    /// The status page's list of subscribers on the subscriber's channel, in the Dashboard.
    pub subscriber_list_url: String,
}

/// A teammate told that a subscriber the team added unsubscribed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeRecipient {
    /// The teammate's user id.
    pub user_id: String,
    /// Their email address.
    pub email: String,
}

/// OneUptime AI's conversion of one query of a dashboard being imported to
/// PromQL (Node's `ImportQueryConversion`), for `DashboardAPI`'s
/// `/import/convert-query-with-ai`.
#[async_trait]
pub trait ImportQueryConverter: Send + Sync + fmt::Debug {
    /// Converts the query the import's preview sent in `body` (its `language`,
    /// `query` and `variableNames`) for a chart of `project_id`, asked by
    /// `user_id`. Answers `{ promQL, explanation }`.
    async fn convert_query(
        &self,
        project_id: &str,
        user_id: Option<&str>,
        body: &Value,
    ) -> Result<Value, DbError>;
}

/// Asynchronous dispatcher for subscriber confirmation, welcome, manage-link,
/// and team unsubscribe notifications (#14032).
#[async_trait]
pub trait SubscriberNotifier: Send + Sync + fmt::Debug {
    /// Sends a confirmation, welcome, or manage-subscription notification.
    async fn send_subscriber_message(&self, message: SubscriberNotificationMessage);
    /// Notifies status page owners and the creator when a team-added subscriber unsubscribes.
    async fn send_team_unsubscribe_notice(&self, notice: TeamUnsubscribeNotice);
}

/// In-memory recording [`SubscriberNotifier`] used in unit and integration tests.
#[derive(Debug, Default)]
pub struct RecordingSubscriberNotifier {
    messages: RwLock<Vec<SubscriberNotificationMessage>>,
    team_notices: RwLock<Vec<TeamUnsubscribeNotice>>,
}

impl RecordingSubscriberNotifier {
    /// Snapshot of all dispatched subscriber messages.
    pub fn messages(&self) -> Vec<SubscriberNotificationMessage> {
        self.messages.read().clone()
    }

    /// Snapshot of all dispatched team unsubscribe notices.
    pub fn team_notices(&self) -> Vec<TeamUnsubscribeNotice> {
        self.team_notices.read().clone()
    }
}

#[async_trait]
impl SubscriberNotifier for RecordingSubscriberNotifier {
    async fn send_subscriber_message(&self, message: SubscriberNotificationMessage) {
        self.messages.write().push(message);
    }

    async fn send_team_unsubscribe_notice(&self, notice: TeamUnsubscribeNotice) {
        self.team_notices.write().push(notice);
    }
}

/// Stored Scheduled Maintenance event (a `ScheduledMaintenance` row).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledMaintenanceRecord {
    /// Maintenance UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Title.
    pub title: String,
    /// Description.
    pub description: String,
    /// Start instant.
    pub starts_at: DateTime<Utc>,
    /// End instant.
    pub ends_at: DateTime<Utc>,
    /// Its current state's name (`currentScheduledMaintenanceState.name`).
    pub current_state_name: String,
    /// The status pages it is on (`ScheduledMaintenanceStatusPage`).
    pub status_page_ids: Vec<String>,
    /// Whether status pages show it (`isVisibleOnStatusPage`).
    pub is_visible_on_status_page: bool,
    /// When status pages start showing it, if not at once (`publishOnStatusPageAt`).
    pub publish_on_status_page_at: Option<DateTime<Utc>>,
    /// Last modified timestamp (used for `.ics` DTSTAMP).
    pub updated_at: DateTime<Utc>,
}

/// Stored Form record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormRecord {
    /// Form UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Public share key UUID.
    pub share_key: String,
    /// Optional custom domain hostname.
    pub custom_domain: Option<String>,
    /// Optional CNAME verification token.
    pub cname_verification_token: Option<String>,
    /// Form title (`Form.name`).
    pub title: String,
    /// Form description.
    pub description: String,
    /// Questions schema (`Form.fields`).
    pub fields: Vec<Value>,
    /// Whether form is enabled.
    pub is_enabled: bool,
    /// Whether visitors must sign in.
    pub require_sign_in: bool,
    /// Allowed client IP CIDRs/addresses (empty = allow all).
    pub ip_allowlist: Vec<String>,
    /// Record kind created on submit (`Incident`, `ScheduledMaintenance`, `Alert`).
    #[serde(default = "default_form_target_type")]
    pub target_type: String,
    /// Target creation settings (`Form.targetSettings`).
    #[serde(default)]
    pub target_settings: Option<Value>,
    /// Prefill / field-setting templates (`Form.templates`).
    #[serde(default)]
    pub templates: Option<Value>,
    /// Markdown thank-you message shown after submit (`Form.successMessage`).
    #[serde(default)]
    pub success_message: Option<String>,
    /// Whether submitter follow-up links are enabled (`Form.enableFollowUps`).
    #[serde(default = "default_true")]
    pub enable_follow_ups: bool,
    /// Optional logo `File._id` (`Form.logoFileId`).
    #[serde(default)]
    pub logo_file_id: Option<String>,
    /// Optional logo alt text (`Form.logoAltText`).
    #[serde(default)]
    pub logo_alt_text: Option<String>,
    /// Optional favicon `File._id` (`Form.faviconFileId`).
    #[serde(default)]
    pub favicon_file_id: Option<String>,
    /// Owned branding logo `(fileType, bytes)` loaded only when `File.projectId == form.projectId`.
    #[serde(default)]
    pub branding_logo: Option<(String, Vec<u8>)>,
    /// Owned branding favicon `(fileType, bytes)` loaded only when `File.projectId == form.projectId`.
    #[serde(default)]
    pub branding_favicon: Option<(String, Vec<u8>)>,
}

fn default_form_target_type() -> String {
    "Incident".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for FormRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            project_id: String::new(),
            share_key: String::new(),
            custom_domain: None,
            cname_verification_token: None,
            title: String::new(),
            description: String::new(),
            fields: Vec::new(),
            is_enabled: true,
            require_sign_in: false,
            ip_allowlist: Vec::new(),
            target_type: default_form_target_type(),
            target_settings: None,
            templates: None,
            success_message: None,
            enable_follow_ups: true,
            logo_file_id: None,
            logo_alt_text: None,
            favicon_file_id: None,
            branding_logo: None,
            branding_favicon: None,
        }
    }
}

/// Stored Form follow-up record (submitted request + replies + followers).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormFollowUpRecord {
    /// Record ID (created incident/alert/request ID).
    pub record_id: String,
    /// Record type (`incident`, `alert`, `request`).
    pub record_type: String,
    /// Form ID.
    pub form_id: String,
    /// Project ID.
    pub project_id: String,
    /// Submitter email.
    pub submitter_email: String,
    /// Submitted answers.
    pub answers: Value,
    /// Replies timeline.
    pub replies: Vec<Value>,
    /// Follower list (`id` -> email).
    pub followers: BTreeMap<String, String>,
    /// Whether submitter stopped following.
    pub stopped_emails: HashSet<String>,
}

/// Additional form sign-in & follow-up flags stored on `"Form"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FormSecuritySettings {
    /// Whether only SSO/OIDC sessions count for sign-in (`Form.requireSsoForLogin`).
    pub require_sso_for_login: bool,
    /// Whether follow-ups are enabled on the form (`Form.enableFollowUps`).
    pub enable_follow_ups: bool,
    /// Whether signed-in visitors can view all requests of this form
    /// (`Form.allowSignedInVisitorsToSeeAllRequests`).
    pub allow_signed_in_visitors_to_see_all_requests: bool,
}

impl Default for FormSecuritySettings {
    fn default() -> Self {
        Self {
            require_sso_for_login: false,
            enable_follow_ups: true,
            allow_signed_in_visitors_to_see_all_requests: false,
        }
    }
}

/// Verified live form private-user session (`FormPrivateUserSession` + `FormPrivateUser`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActiveFormPrivateUserSession {
    /// `FormPrivateUserSession._id`.
    pub session_id: String,
    /// `FormPrivateUser._id`.
    pub private_user_id: String,
    /// Verified private user email (lowercase trimmed).
    pub email: String,
}

/// In-memory seed record for a form private-user session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormPrivateUserSessionRecord {
    /// `FormPrivateUserSession._id`.
    pub session_id: String,
    /// `Form._id`.
    pub form_id: String,
    /// `FormPrivateUser._id`.
    pub private_user_id: String,
    /// `FormPrivateUser.email`.
    pub email: String,
    /// Whether the session is revoked.
    pub is_revoked: bool,
    /// When the session's refresh token expires.
    pub refresh_token_expires_at: DateTime<Utc>,
    /// Whether this row is an unexchanged SSO login-code placeholder.
    pub is_login_code: bool,
    /// Whether the session was created via an active SSO/OIDC provider.
    pub is_sso_session: bool,
}

/// One active follower of a form submission, including its server-side access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormFollowerRecord {
    /// `FormSubmissionFollower._id`.
    pub id: String,
    /// Follower email address.
    pub email: String,
    /// Optional follower display name.
    pub name: Option<String>,
    /// Whether this follower is the original submitter.
    pub is_submitter: bool,
    /// Decrypted 64-char hex access token (`FormSubmissionFollower.accessToken`).
    pub access_token: Option<String>,
    /// When the follower was added.
    pub created_at: DateTime<Utc>,
}

/// Detailed form follow-up view for public/custom-domain follow-up routes.
#[derive(Debug, Clone, PartialEq)]
pub struct FormFollowUpDetail {
    /// `FormSubmission._id`.
    pub submission_id: String,
    /// Underlying follow-up record (compatible with `upsert_follow_up`).
    pub record: FormFollowUpRecord,
    /// Active followers with decrypted server-side access tokens (never sent raw in views).
    pub followers: Vec<FormFollowerRecord>,
    /// When the submission was created.
    pub created_at: DateTime<Utc>,
}

// ============================================================================
// Wave 6 Models: Security, Data Observability/Security/Sources, Dashboards,
// Integrations, Topology
// ============================================================================

/// Status of a Security Playbook Run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlaybookRunStatus {
    /// Queued for execution.
    Queued,
    /// Actively running.
    Running,
    /// Paused awaiting two-person approval.
    #[serde(rename = "Waiting for Approval")]
    WaitingForApproval,
    /// Completed successfully.
    Completed,
    /// Rejected by approver.
    Rejected,
    /// Failed during execution.
    Failed,
}

/// State of a contained target within a playbook step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybookStepTarget {
    /// Target identifier (IP, username, host ID).
    pub value: String,
    /// Target kind (`ip`, `user`, `host`).
    pub kind: String,
    /// State (`Pending`, `Contained`, `Skipped`, `Undone`).
    pub state: String,
}

/// One step result inside a Security Playbook Run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybookStepResult {
    /// Step ID.
    pub step_id: String,
    /// Step index.
    pub step_index: usize,
    /// Step title.
    pub title: String,
    /// Proposed / contained targets.
    pub targets: Vec<PlaybookStepTarget>,
    /// Approval decision (`Approved` / `Rejected`).
    pub decision: Option<String>,
    /// User ID who decided.
    pub decided_by_user_id: Option<String>,
    /// Comment left by approver.
    pub decision_comment: Option<String>,
    /// Kept target values on approval.
    pub kept_targets: Vec<String>,
}

/// Stored Security Playbook Run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityPlaybookRunRecord {
    /// Run UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Linked Security Case UUID.
    pub security_case_id: Option<String>,
    /// Playbook display name.
    pub playbook_name: String,
    /// Current status.
    pub status: PlaybookRunStatus,
    /// User ID who started the run (cannot self-approve!).
    pub triggered_by_user_id: String,
    /// Active step index.
    pub current_step_index: usize,
    /// Step results.
    pub step_results: Vec<PlaybookStepResult>,
    /// Monotonic version for atomic compare-and-set.
    pub version: u64,
}

/// Stored Security Case record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityCaseRecord {
    /// Case UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Title.
    pub title: String,
    /// Severity.
    pub severity: String,
    /// Status.
    pub status: String,
    /// Linked incident ID once declared.
    pub declared_incident_id: Option<String>,
    /// AI triage status.
    pub ai_triage_status: String,
    /// AI response status (`Idle`, `Running`, `TakenOver`, `Paged`).
    pub ai_response_status: String,
    /// AI response action statuses (`actionId` -> `Pending` | `Approved` | `Declined`).
    pub ai_response_actions: BTreeMap<String, String>,
    /// Evidence files (`evidenceId` -> `(file_name, bytes)`).
    pub evidence_files: BTreeMap<String, (String, Vec<u8>)>,
    /// Attached event IDs.
    pub attached_events: Vec<Value>,
}

/// Entry served by a Security Blocklist Feed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlocklistFeedEntry {
    /// IP address or CIDR (e.g. `"203.0.113.5"` or `"198.51.100.0/24"` or `"2001:db8::/32"`).
    pub address: String,
    /// Whether this entry is IPv6 (`false` = IPv4).
    pub is_ipv6: bool,
    /// Optional comment explaining why it is blocked.
    pub comment: Option<String>,
    /// Whether currently active (non-expired, non-lifted).
    pub active: bool,
}

/// Stored Security Blocklist Feed record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecurityBlocklistFeedRecord {
    /// Feed UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Feed name.
    pub name: String,
    /// SHA-256 hex digest of current secret (`None` when revoked).
    pub secret_hash: Option<String>,
    /// SHA-256 hex digest of previous secret during 24h rotation grace.
    pub previous_secret_hash: Option<String>,
    /// Expiration instant of the previous secret (24h after rotation).
    pub previous_secret_expires_at: Option<DateTime<Utc>>,
    /// Allowed source firewall IPs (empty = allow any IP).
    pub source_ip_allowlist: Vec<String>,
    /// Active blocked entries for this feed.
    pub entries: Vec<BlocklistFeedEntry>,
    /// Protected addresses and ranges that MUST NEVER appear in the served blocklist, as
    /// [`PlatformStore::hold_blocklist_feed_to_protections`] reads them.
    pub protected_addresses: HashSet<String>,
    /// What would protect an entry could not be read: the feed serves nothing new (HTTP 503 with
    /// Retry-After).
    pub protection_check_unavailable: bool,
    /// Total successful fetches recorded (non-HEAD 200/304).
    pub fetch_count: u64,
    /// Last fetched timestamp.
    pub last_fetched_at: Option<DateTime<Utc>>,
}

/// Stored Data Source record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataSourceRecord {
    /// Data source UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Name.
    pub name: String,
    /// Connector type (e.g., `"Prometheus"`, `"Loki"`, `"ClickHouse"`, `"PostgreSQL"`).
    pub data_source_type: String,
    /// Connection endpoint URL (HTTP sources, or `host:port` fallback for DB sources).
    pub endpoint: String,
    /// Database host (PostgreSQL, MySQL, SQL Server, ClickHouse).
    #[serde(default)]
    pub database_host: Option<String>,
    /// Database port.
    #[serde(default)]
    pub database_port: Option<u16>,
    /// Database name.
    #[serde(default)]
    pub database_name: Option<String>,
    /// Username (database or HTTP basic auth).
    #[serde(default)]
    pub username: Option<String>,
    /// Decrypted password (database or HTTP basic auth; never serialize to API responses).
    #[serde(default)]
    pub password: Option<String>,
    /// Decrypted API Bearer token (never serialize to API responses).
    #[serde(default)]
    pub api_token: Option<String>,
    /// Decrypted custom HTTP headers (never serialize to API responses).
    #[serde(default)]
    pub custom_headers: BTreeMap<String, String>,
    /// Additional per-connector options JSON (`sslEnabled`, `elasticsearchIndex`, etc.).
    #[serde(default)]
    pub additional_options: Option<Value>,
}

/// Stored Dashboard record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardRecord {
    /// Dashboard UUID.
    pub id: String,
    /// Project UUID.
    pub project_id: String,
    /// Title.
    pub name: String,
    /// Description.
    pub description: String,
    /// Public page title (`Dashboard.pageTitle`).
    #[serde(default)]
    pub page_title: String,
    /// Public page description (`Dashboard.pageDescription`).
    #[serde(default)]
    pub page_description: String,
    /// Public theme (`Light`, `Dark`, `System`).
    #[serde(default)]
    pub theme: Option<String>,
    /// Custom domain hostname.
    pub custom_domain: Option<String>,
    /// Whether publicly shared.
    pub is_public: bool,
    /// Whether archived.
    pub is_archived: bool,
    /// Whether master-password protection is enabled (`Dashboard.enableMasterPassword`).
    #[serde(default)]
    pub enable_master_password: bool,
    /// Optional master password hash and salt (when `enableMasterPassword` is true).
    pub master_password: Option<HashedSecret>,
    /// Allowed client IP CIDRs/addresses (empty = allow all).
    #[serde(default)]
    pub ip_whitelist: Vec<String>,
    /// Whether private-user sign-in is required on the public link (`Dashboard.requireSignIn`).
    #[serde(default)]
    pub require_sign_in: bool,
    /// Whether its private users sign in with single sign-on only (`requireSsoForLogin`).
    #[serde(default)]
    pub require_sso_for_login: bool,
    /// Whether the owning project is blocked: its public link then answers no one.
    #[serde(default)]
    pub is_project_blocked: bool,
    /// Owned favicon `File._id`.
    #[serde(default)]
    pub favicon_file_id: Option<String>,
    /// Owned light-theme logo `File._id`.
    #[serde(default)]
    pub logo_file_id: Option<String>,
    /// Owned dark-theme logo `File._id`.
    #[serde(default)]
    pub dark_theme_logo_file_id: Option<String>,
    /// Stored PromQL widget queries (`widgetId` -> PromQL expression).
    pub stored_promql_queries: BTreeMap<String, String>,
    /// Widget config JSON.
    pub view_config: Value,
    /// Asset bytes (favicon, logo, dark-theme-logo).
    pub assets: BTreeMap<String, Vec<u8>>,
    /// Asset MIME types (`favicon`, `logo`, `dark-theme-logo`).
    #[serde(default)]
    pub asset_file_types: BTreeMap<String, String>,
}

impl Default for DashboardRecord {
    fn default() -> Self {
        Self {
            id: String::new(),
            project_id: String::new(),
            name: String::new(),
            description: String::new(),
            page_title: String::new(),
            page_description: String::new(),
            theme: None,
            custom_domain: None,
            is_public: false,
            is_archived: false,
            enable_master_password: false,
            master_password: None,
            ip_whitelist: Vec::new(),
            require_sign_in: false,
            require_sso_for_login: false,
            is_project_blocked: false,
            favicon_file_id: None,
            logo_file_id: None,
            dark_theme_logo_file_id: None,
            stored_promql_queries: BTreeMap::new(),
            view_config: Value::Object(Map::new()),
            assets: BTreeMap::new(),
            asset_file_types: BTreeMap::new(),
        }
    }
}

/// Verifies a presented master password against `stored` using the current
/// encryption secret (or `previous_encryption_secret` during rotation),
/// matching Node's `DatabaseService.verifyHashedColumnValue`.
///
/// - Returns `None` when the password does not match.
/// - Returns `Some(None)` when valid under the current secret and already at
///   current scrypt parameters (`!ou_crypto::password_needs_upgrade`).
/// - Returns `Some(Some(upgraded))` when valid AND the hash was verified under
///   `previous_encryption_secret` OR `ou_crypto::password_needs_upgrade` is true,
///   providing a freshly salted current-scrypt `HashedSecret` to persist.
pub fn verify_and_upgrade_master_password(
    supplied: &str,
    stored: &HashedSecret,
    config: &PlatformConfig,
) -> Option<Option<HashedSecret>> {
    if supplied.is_empty() || stored.hash.is_empty() {
        return None;
    }
    let valid_current = ou_crypto::verify_password(
        supplied,
        &stored.hash,
        stored.salt.as_deref(),
        &config.encryption_secret,
    )
    .unwrap_or(false);

    let valid_previous = !valid_current
        && config
            .previous_encryption_secret
            .as_deref()
            .filter(|prev| !prev.is_empty() && *prev != config.encryption_secret)
            .is_some_and(|prev| {
                ou_crypto::verify_password(supplied, &stored.hash, stored.salt.as_deref(), prev)
                    .unwrap_or(false)
            });

    if !valid_current && !valid_previous {
        return None;
    }

    if valid_previous || ou_crypto::password_needs_upgrade(&stored.hash) {
        let new_salt = ou_crypto::generate_password_salt();
        match ou_crypto::hash_password(supplied, &new_salt, &config.encryption_secret) {
            Ok(new_hash) if !new_hash.is_empty() => Some(Some(HashedSecret {
                hash: new_hash,
                salt: Some(new_salt),
            })),
            _ => Some(None),
        }
    } else {
        Some(None)
    }
}

// ============================================================================
// Phase 5.9 Models: Calendar Feeds, ShortLinks, ToolImport
// ============================================================================

/// Scope of an `.ics` calendar feed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CalendarFeedKind {
    /// Personal user shifts (`/on-call-calendar/user/:token/shifts.ics`).
    OnCallUser,
    /// Single schedule shifts (`/on-call-calendar/schedule/:token/schedule.ics`).
    OnCallSchedule,
    /// Project-wide shifts (`/on-call-calendar/project/:token/project.ics`).
    OnCallProject,
    /// Project-wide scheduled maintenance (`/scheduled-maintenance-calendar/project/:token/maintenance.ics`).
    ScheduledMaintenanceProject,
}

/// A schedule someone can hold a shift on, as `/my-shifts` reads it: the schedule and its
/// project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserShiftSchedule {
    /// The project.
    pub project_id: String,
    /// Its name, when it has one and still exists (`loadProjectNames`).
    pub project_name: Option<String>,
    /// The schedule.
    pub schedule: CalendarFeedSchedule,
}

/// Stored capability-token calendar feed row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CalendarFeedRecord {
    /// Feed row UUID.
    pub id: String,
    /// Feed kind.
    pub kind: CalendarFeedKind,
    /// Project UUID.
    pub project_id: String,
    /// Owner user UUID (for `OnCallUser`).
    pub user_id: Option<String>,
    /// Target schedule UUID (for `OnCallSchedule`).
    pub schedule_id: Option<String>,
    /// Calendar display name.
    pub calendar_name: String,
    /// Whether the feed is enabled (`false` -> 200 empty VCALENDAR).
    pub is_enabled: bool,
    /// Whether the project's plan includes calendar feeds (`false` -> 200 empty VCALENDAR).
    pub plan_enabled: bool,
    /// Whether the personal feed owner is still an active project member (`false` -> 200 empty VCALENDAR).
    pub owner_is_project_member: bool,
    /// Whether a personal feed shows the shifts its owner covers for others through an override
    /// (`includeCoveringShifts`, on unless turned off); `true` for every other feed.
    pub include_covering_shifts: bool,
    /// Whether a schedule or project feed shows where nobody is on call though a layer means
    /// to cover (`includeCoverageGaps`); `false` for every other feed.
    pub include_coverage_gaps: bool,
    /// The shortest such gap it shows, in minutes (`minimumGapMinutes`, 60 by default).
    pub minimum_gap_minutes: i64,
    /// Whether a schedule or project feed's link is regenerated when a member leaves the
    /// project (`rotateWhenMemberLeaves`); `false` for every other feed.
    #[serde(default)]
    pub rotate_when_member_leaves: bool,
    /// Encrypted plaintext token (read ONLY by `/current`, never by public `.ics` routes).
    pub encrypted_token: String,
    /// Unkeyed SHA-256 hex digest of the active 43-char base64url token.
    pub token_hash: String,
    /// Last 4 characters of token for UI display.
    pub token_hint: String,
    /// When last rotated.
    pub rotated_at: DateTime<Utc>,
    /// Previous token's unkeyed SHA-256 hex digest (30-day grace returning 200 empty VCALENDAR).
    pub previous_token_hash: Option<String>,
    /// End of 30-day grace period for `previous_token_hash`.
    pub previous_token_expires_at: Option<DateTime<Utc>>,
    /// Past window days (default 2, max 60).
    pub past_days: u32,
    /// Future window days (default 90, 7..=180).
    pub future_days: u32,
    /// Refresh interval ISO 8601 duration (default `"PT1H"`).
    pub refresh_interval: String,
    /// Last modified instant of schedule/maintenance inputs.
    pub last_modified: DateTime<Utc>,
    /// Total fetches served.
    pub fetch_count: u64,
    /// Last fetched timestamp.
    pub last_fetched_at: Option<DateTime<Utc>>,
    /// Last fetched User-Agent classification.
    pub last_fetched_client: Option<String>,
    /// Whether last render truncated `future_days` due to `MAX_EVENTS = 5000`.
    pub last_render_truncated: bool,
    /// Optional simulated render error (triggers stale-while-error `Warning: 110` or 503).
    pub simulate_render_error: bool,
    /// Optional simulated render delay in ms (for testing concurrency cap = 4).
    pub simulate_render_delay_ms: u64,
}

/// One schedule an on-call feed is rendered from (`ScheduleInfo`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarFeedSchedule {
    /// Schedule UUID.
    pub id: String,
    /// Its `shiftConfigVersion`, which moves on with every change to who is on call in it.
    pub shift_config_version: i64,
    /// Its name.
    pub name: String,
    /// The zone it is set in, when it has one.
    pub timezone: Option<String>,
}

/// What an on-call feed's render is decided from, read on every fetch before any cache
/// (`OnCallCalendarFeedRenderer.resolveContext`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CalendarFeedFacts {
    /// Whether a personal feed's owner still exists.
    pub owner_exists: bool,
    /// The zone they chose.
    pub owner_timezone: Option<String>,
    /// Whether the feed's project still exists.
    pub project_exists: bool,
    /// Its name.
    pub project_name: Option<String>,
    /// The name of the schedule a personal feed's `?schedule=` names, when it is one of the
    /// feed's project's: no other project's schedule is ever named.
    pub filter_schedule_name: Option<String>,
    /// The schedules it is rendered from, each of the feed's project and not deleted: a
    /// personal feed's owner's (`getCandidateScheduleIdsForUser`: those whose layers have
    /// them and, unless the feed leaves them out, those of the people they cover for through
    /// an override overlapping the window), narrowed to its `?schedule=`; a schedule feed's
    /// schedule; a project feed's every schedule, by name. A maintenance feed has none.
    pub schedules: Vec<CalendarFeedSchedule>,
}

/// Stored ShortLink record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShortLinkRecord {
    /// ShortLink UUID.
    pub id: String,
    /// 8-character random short ID.
    pub short_id: String,
    /// Destination URL.
    pub link: String,
    /// Creation timestamp (subject to 3-day TTL when billing is enabled).
    pub created_at: DateTime<Utc>,
}

// ============================================================================
// Provider & Storage Traits
// ============================================================================

/// Result of querying a data source (`DataSourceAPI`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DataSourceQueryResult {
    /// `"TimeSeries"` or `"Table"`.
    pub result_kind: String,
    /// Returned `AggregatedResult` (`{ data, truncated }`) for `TimeSeries`, or
    /// `DataSourceTableResult` (`{ columns, rows, truncated }`) for `Table`.
    pub result: Value,
    /// Applied service narrowing IDs (if any).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub narrowed_service_ids: Option<Vec<String>>,
    /// Applied series labels (if any).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub narrowed_series_labels: Option<Map<String, Value>>,
}

/// Validated query input passed to `DataSourceExecutor::execute_query`.
#[derive(Debug, Clone)]
pub struct DataSourceQueryRequest<'a> {
    /// Owning project UUID (scopes built-in project metrics PromQL queries).
    pub project_id: &'a str,
    /// Target external data source (`None` for built-in project metrics).
    pub source: Option<&'a DataSourceRecord>,
    /// Query text (already validated `1..=100_000` chars).
    pub query: &'a str,
    /// `"TimeSeries"` or `"Table"`.
    pub result_kind: &'a str,
    /// Inclusive window start.
    pub start_date: DateTime<Utc>,
    /// Exclusive window end.
    pub end_date: DateTime<Utc>,
    /// Optional positive step in seconds.
    pub step_in_seconds: Option<u64>,
    /// Only these services of the built-in project metrics: those the caller may read, of
    /// those the request names (`None` reads every service).
    pub service_ids: Option<&'a [String]>,
    /// The services of the built-in project metrics the caller is blocked from.
    pub excluded_service_ids: Option<&'a [String]>,
    /// Optional validated narrowing series labels (`<= 100`).
    pub series_labels: Option<&'a Map<String, Value>>,
}

/// Pluggable data source connection tester & query executor.
#[async_trait]
pub trait DataSourceExecutor: Send + Sync + fmt::Debug {
    /// Tests connectivity to a configured `DataSourceRecord`.
    async fn test_connection(&self, source: &DataSourceRecord) -> Result<(), String>;

    /// Executes a validated query against a configured or built-in data source.
    async fn execute_query(
        &self,
        req: DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String>;
}

/// Pluggable Video Call OAuth provider (Zoom, Google Meet, Microsoft Teams).
#[async_trait]
pub trait OAuthProvider: Send + Sync + fmt::Debug {
    /// Returns the production [`crate::video_call_oauth::LiveVideoCallOAuthProvider`]
    /// when backed by real Zoom/Google Meet/Microsoft Teams OAuth rather than a test mock.
    fn as_video_call_oauth(&self) -> Option<&crate::video_call_oauth::LiveVideoCallOAuthProvider> {
        None
    }

    /// Builds the provider's OAuth authorization URL.
    async fn authorize_url(&self, provider: &str, state_token: &str) -> Result<String, String>;

    /// Exchanges an authorization code in the OAuth callback.
    async fn handle_callback(
        &self,
        provider: &str,
        code: &str,
        state_token: Option<&str>,
    ) -> Result<Value, String>;

    /// Processes a provider webhook event (e.g., Zoom `endpoint.url_validation` / meeting events).
    async fn handle_webhook_event(&self, provider: &str, payload: &Value) -> Result<Value, String>;
}

/// Pluggable dependency health probes behind `StatusAPI`.
#[async_trait]
pub trait HealthProbe: Send + Sync + fmt::Debug {
    /// Readiness probe: checks Postgres + Valkey, intentionally omitting ClickHouse.
    async fn check_ready(&self) -> Result<(), String>;
    /// Process liveness probe: process state only, NEVER datastores.
    async fn check_live(&self) -> Result<(), String>;
    /// Postgres probe (`/status/database`).
    async fn check_database(&self) -> Result<(), String>;
    /// Valkey global cache probe (`/status/global-cache`).
    async fn check_global_cache(&self) -> Result<(), String>;
    /// ClickHouse analytics probe (`/status/analytics-database`).
    async fn check_analytics_database(&self) -> Result<(), String>;
}

/// Trait-based persistence store backing all Wave 5, Wave 6, and Phase 5.9 engines.
/// What a store answers: its value, or why it could not give one (Node's
/// database being unreachable answers as Node's does when it is).
pub type StoreResult<T> = Result<T, crate::PlatformError>;

#[async_trait]
pub trait PlatformStore: Send + Sync + fmt::Debug {
    /// Underlying PostgreSQL pool when backed by PostgreSQL (`PgPlatformStore`).
    fn pg_pool(&self) -> Option<&sqlx::PgPool> {
        None
    }

    /// Underlying ClickHouse client when backed by PostgreSQL + ClickHouse (`PgPlatformStore`).
    fn clickhouse_client(&self) -> Option<&ClickHouseClient> {
        None
    }

    // -- SLOs ---------------------------------------------------------------
    /// Loads an SLO by project & ID.
    async fn get_slo(&self, project_id: &str, slo_id: &str) -> StoreResult<Option<SloRecord>>;
    /// Lists all SLOs for a project.
    async fn list_slos(&self, project_id: &str) -> StoreResult<Vec<SloRecord>>;
    /// Lists burn rate rules for an SLO.
    async fn list_burn_rate_rules(&self, slo_id: &str) -> StoreResult<Vec<SloBurnRateRuleRecord>>;
    /// Adds burn rate rules to an SLO.
    async fn add_burn_rate_rules(&self, rules: Vec<SloBurnRateRuleRecord>) -> StoreResult<()>;
    /// Lists error budget policy tiers for an SLO.
    async fn list_policy_tiers(
        &self,
        slo_id: &str,
    ) -> StoreResult<Vec<SloErrorBudgetPolicyTierRecord>>;
    /// Adds error budget policy tiers to an SLO.
    async fn add_policy_tiers(&self, tiers: Vec<SloErrorBudgetPolicyTierRecord>)
        -> StoreResult<()>;

    // -- Status Pages & Subscribers -----------------------------------------
    /// Looks up a status page by UUID or custom domain.
    async fn find_status_page(&self, id_or_domain: &str) -> StoreResult<Option<StatusPageRecord>>;
    /// What a status page shows (its overview's content).
    async fn status_page_content(&self, status_page_id: &str) -> StoreResult<StatusPageContent>;
    /// The custom domains of a status page, whether or not the page is
    /// still there (`StatusPageDomain` rows by `statusPageId`).
    async fn find_status_page_domains(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageDomainRecord>>;
    /// Whether `normalized_host` is a verified custom domain bound to `status_page_id`
    /// (`StatusPageDomain.isCnameVerified = true` AND `Domain.isVerified = true`, non-deleted).
    async fn has_verified_status_page_custom_domain(
        &self,
        status_page_id: &str,
        normalized_host: &str,
    ) -> StoreResult<bool>;
    /// Loads the full master-page settings, header/footer links, SSO count,
    /// attached forms, and image ownership/bytes for `status_page_id`.
    async fn get_status_page_master_page(
        &self,
        status_page_id: &str,
        include_customizations: bool,
        include_image_files: bool,
    ) -> StoreResult<Option<StatusPageMasterPageRecord>>;
    /// The answer to an ACME HTTP-01 challenge (`AcmeChallenge.challenge`
    /// by its `token`).
    async fn find_acme_challenge(&self, token: &str) -> StoreResult<Option<String>>;
    /// A status page by its id, when it shows its overall status badge: there,
    /// `enableEmbeddedOverallStatus`, and not archived.
    async fn find_status_page_badge(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageBadgeRecord>>;
    /// Rows of Node's tables a status page's contents are read from
    /// (#14031), as Node's services read them as root. Only PostgreSQL
    /// holds them.
    async fn read_content(&self, read: &ContentRead) -> StoreResult<Vec<NodeRow>>;
    /// Looks up a subscriber by ID.
    async fn get_subscriber(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberRecord>>;
    /// Lists subscribers for a status page.
    async fn list_subscribers(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberRecord>>;
    /// Upserts a subscriber.
    async fn upsert_subscriber(&self, subscriber: StatusPageSubscriberRecord) -> StoreResult<()>;

    /// Loads the full subscriber record (all channels, confirmation code, team flag, timestamps).
    async fn get_subscriber_full(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberFull>> {
        Ok(self
            .get_subscriber(subscriber_id)
            .await?
            .map(StatusPageSubscriberFull::from_record))
    }

    /// Lists all non-deleted full subscribers on a status page.
    async fn list_subscribers_full(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberFull>> {
        Ok(self
            .list_subscribers(status_page_id)
            .await?
            .into_iter()
            .map(StatusPageSubscriberFull::from_record)
            .collect())
    }

    /// Persists a full subscriber record (including encrypted webhooks/token & resource joins).
    async fn upsert_subscriber_full(
        &self,
        subscriber: StatusPageSubscriberFull,
    ) -> StoreResult<()> {
        self.upsert_subscriber(subscriber.record).await
    }

    /// Soft-deletes a replaced subscriber row (`deletedAt = now()`).
    async fn soft_delete_subscriber(&self, _subscriber_id: &str) -> StoreResult<()> {
        Ok(())
    }

    /// Atomically transitions a subscriber from `isUnsubscribed = false` to `true` in a
    /// single statement, returning `Some(...)` ONLY when the transition occurred (idempotent).
    async fn atomic_unsubscribe_subscriber(
        &self,
        status_page_id: &str,
        subscriber_id: &str,
        _unsubscribed_at: DateTime<Utc>,
    ) -> StoreResult<Option<UnsubscribedSubscriberOutcome>> {
        let Some(mut sub) = self.get_subscriber(subscriber_id).await? else {
            return Ok(None);
        };
        if !sub.status_page_id.eq_ignore_ascii_case(status_page_id) || sub.is_unsubscribed {
            return Ok(None);
        }
        sub.is_unsubscribed = true;
        let out = UnsubscribedSubscriberOutcome {
            subscriber_id: sub.id.clone(),
            project_id: sub.project_id.clone(),
            status_page_id: sub.status_page_id.clone(),
        };
        self.upsert_subscriber(sub).await?;
        Ok(Some(out))
    }

    /// The page's own template of a subscriber message, for `event_type` on `method`
    /// (`StatusPageSubscriberNotificationTemplateService.getTemplateForStatusPage`): none
    /// without one, or one whose body is empty.
    async fn get_subscriber_message_template(
        &self,
        _status_page_id: &str,
        _event_type: &str,
        _method: &str,
    ) -> StoreResult<Option<SubscriberMessageTemplate>> {
        Ok(None)
    }

    /// Reads page- and project-level subscriber validation settings for `status_page_id`.
    async fn get_status_page_subscriber_policy(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberPolicy>> {
        let Some(page) = self.find_status_page(status_page_id).await? else {
            return Ok(None);
        };
        let count = self.list_subscribers(&page.id).await?.len() as u64;
        Ok(Some(StatusPageSubscriberPolicy {
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            page_title: page
                .page_title
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| page.name.clone()),
            status_page_url: page
                .domains
                .iter()
                .find(|d| d.is_cname_verified && !d.full_domain.trim().is_empty())
                .map(|d| format!("https://{}", d.full_domain.trim()))
                .unwrap_or_default(),
            is_archived: page.is_archived,
            is_project_blocked: page.is_project_blocked,
            is_public_status_page: page.is_public,
            default_language: page.default_language.clone(),
            project_subscriber_count: count,
            ..StatusPageSubscriberPolicy::default()
        }))
    }

    /// The address of the private user signed in to `status_page_id` with `session_id`,
    /// while that sign-in counts (`StatusPageService.findSignedInSession`): the session
    /// neither ended nor expired, its user still the page's, and within the page's Require
    /// SSO to Sign In and Sign Readers Out After.
    async fn signed_in_status_page_reader(
        &self,
        _status_page_id: &str,
        _session_id: &str,
        _private_user_id: &str,
    ) -> StoreResult<Option<String>> {
        Ok(None)
    }

    /// Returns whether every ID in `resource_ids` is a live resource of `status_page_id`.
    async fn validate_status_page_resource_ids(
        &self,
        _status_page_id: &str,
        _resource_ids: &[String],
    ) -> StoreResult<bool> {
        Ok(true)
    }

    /// The teammates told when a subscriber the team added unsubscribes: the status page's
    /// owners and its creator, who are members of the project, each once
    /// (`StatusPageService.findOwners`, `TeamMemberService.filterUsersToProjectMembers`).
    async fn find_status_page_notice_recipients(
        &self,
        _status_page_id: &str,
        _creator_user_id: Option<&str>,
    ) -> StoreResult<Vec<NoticeRecipient>> {
        Ok(Vec::new())
    }

    /// A user's name, else their email address: who added a subscriber, as the team's notice
    /// names them. `None` for a user not there.
    async fn find_user_name_or_email(&self, _user_id: &str) -> StoreResult<Option<String>> {
        Ok(None)
    }

    /// A status page's name, else its title, else `Status Page`: `None` for a page not there.
    async fn find_status_page_name(&self, _status_page_id: &str) -> StoreResult<Option<String>> {
        Ok(None)
    }

    // -- Scheduled Maintenance & Attachments ----------------------------------
    /// Looks up a scheduled maintenance event by project & ID.
    async fn get_scheduled_maintenance(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<ScheduledMaintenanceRecord>>;
    /// Lists all scheduled maintenance events in a project.
    async fn list_scheduled_maintenances(
        &self,
        project_id: &str,
    ) -> StoreResult<Vec<ScheduledMaintenanceRecord>>;
    /// An announcement or a note, with the files attached to it.
    async fn find_attachment_holder(
        &self,
        owner: AttachmentOwner,
        id: &str,
    ) -> StoreResult<Option<AttachmentHolder>>;
    /// A stored file (`File` by ID).
    async fn get_file(&self, file_id: &str) -> StoreResult<Option<StoredFile>>;

    // -- Forms & Follow-Ups -------------------------------------------------
    /// Looks up a form by share key.
    async fn find_form_by_share_key(&self, share_key: &str) -> StoreResult<Option<FormRecord>>;
    /// Looks up a form by custom domain hostname.
    async fn find_form_by_custom_domain(&self, domain: &str) -> StoreResult<Option<FormRecord>>;
    /// Looks up a form by ID.
    async fn get_form(&self, form_id: &str) -> StoreResult<Option<FormRecord>>;
    /// Looks up a follow-up record by `(record_type, record_id)`.
    async fn get_follow_up(
        &self,
        record_type: &str,
        record_id: &str,
    ) -> StoreResult<Option<FormFollowUpRecord>>;
    /// Upserts a follow-up record.
    async fn upsert_follow_up(&self, record: FormFollowUpRecord) -> StoreResult<()>;
    /// Persists a follower's 64-char hex follow-up access token (encrypted at rest in PG).
    async fn set_follow_up_follower_token(
        &self,
        follower_id: &str,
        access_token: &str,
    ) -> StoreResult<()>;
    /// Looks up a form's follow-up submission by submission ID or target record ID.
    async fn find_form_follow_up_by_id(
        &self,
        form_id: &str,
        submission_or_record_id: &str,
    ) -> StoreResult<Option<FormFollowUpDetail>>;
    /// Looks up a form's follow-up submission by active follower ID (for link credentials).
    async fn find_form_follow_up_by_follower(
        &self,
        form_id: &str,
        follower_id: &str,
    ) -> StoreResult<Option<(FormFollowUpDetail, FormFollowerRecord)>>;
    /// Lists all follow-up submissions for `form_id`.
    async fn list_form_follow_ups(&self, form_id: &str) -> StoreResult<Vec<FormFollowUpDetail>>;
    /// Reads form sign-in & follow-up security flags.
    async fn get_form_security_settings(&self, form_id: &str) -> StoreResult<FormSecuritySettings>;
    /// Looks up a live, non-revoked, non-expired, non-login-code form private-user
    /// session matching `(form_id, session_id, private_user_id)` and enforcing
    /// `require_sso_for_login`.
    async fn find_active_form_private_user_session(
        &self,
        form_id: &str,
        session_id: &str,
        private_user_id: &str,
        require_sso_for_login: bool,
        now: DateTime<Utc>,
    ) -> StoreResult<Option<ActiveFormPrivateUserSession>>;

    // -- Security Cases, Playbooks & Blocklist Feeds ------------------------
    /// Looks up a security case by project & ID.
    async fn get_security_case(
        &self,
        project_id: &str,
        case_id: &str,
    ) -> StoreResult<Option<SecurityCaseRecord>>;
    /// Lists security cases in a project.
    async fn list_security_cases(&self, project_id: &str) -> StoreResult<Vec<SecurityCaseRecord>>;
    /// Upserts a security case.
    async fn upsert_security_case(&self, record: SecurityCaseRecord) -> StoreResult<()>;
    /// Looks up a playbook run by project & ID.
    async fn get_playbook_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> StoreResult<Option<SecurityPlaybookRunRecord>>;
    /// Atomically compares `expected_version` and `expected_status` and replaces the run.
    async fn cas_playbook_run(
        &self,
        expected_version: u64,
        expected_status: PlaybookRunStatus,
        updated: SecurityPlaybookRunRecord,
    ) -> StoreResult<bool>;
    /// Inserts or overwrites a playbook run.
    async fn upsert_playbook_run(&self, record: SecurityPlaybookRunRecord) -> StoreResult<()>;
    /// Looks up a blocklist feed by ID (unauthenticated firewall lookup).
    async fn get_blocklist_feed(
        &self,
        feed_id: &str,
    ) -> StoreResult<Option<SecurityBlocklistFeedRecord>>;
    /// What OneUptime protects of `project_id` by itself, source by source, read as `props`
    /// reads (`SecurityProtectedAddresses.listAutomaticProtections`); `None` from a store that
    /// reads none of it.
    async fn list_automatic_protections(
        &self,
        _project_id: &str,
        _props: &ou_db_pg::InteractionProps,
    ) -> StoreResult<Option<Vec<crate::security_protected_addresses::ProtectedAddressGroup>>> {
        Ok(None)
    }
    /// What reads what a project protects (`SecurityProtectedAddresses`); `None` from a store
    /// that reads none of it.
    fn protected_addresses(
        &self,
    ) -> Option<Arc<crate::security_protected_addresses::ProtectedAddresses>> {
        None
    }
    /// `feed` held to everything its project protects as it is served
    /// (`SecurityBlocklistFeedProtection.check`), read only once a fetch is let in: its protected
    /// addresses, and whether what would protect an entry could not be read. A store that reads
    /// nothing of the kind keeps the feed's own.
    async fn hold_blocklist_feed_to_protections(
        &self,
        feed: SecurityBlocklistFeedRecord,
    ) -> StoreResult<SecurityBlocklistFeedRecord> {
        Ok(feed)
    }
    /// Upserts a blocklist feed.
    async fn upsert_blocklist_feed(&self, record: SecurityBlocklistFeedRecord) -> StoreResult<()>;
    /// Records a successful firewall fetch on a blocklist feed.
    async fn record_blocklist_feed_fetch(
        &self,
        feed_id: &str,
        fetched_at: DateTime<Utc>,
    ) -> StoreResult<()>;

    // -- Data Sources & Dashboards ------------------------------------------
    /// Looks up a data source by project & ID.
    async fn get_data_source(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<DataSourceRecord>>;
    /// Looks up a dashboard by UUID or custom domain.
    async fn find_dashboard(&self, id_or_domain: &str) -> StoreResult<Option<DashboardRecord>>;
    /// Upgrades a status page's stored master-password hash and salt after
    /// verification under a rotated secret or legacy hash format.
    async fn update_status_page_master_password(
        &self,
        _status_page_id: &str,
        _secret: HashedSecret,
    ) -> StoreResult<()> {
        Ok(())
    }
    /// Upgrades a dashboard's stored master-password hash and salt after
    /// verification under a rotated secret or legacy hash format.
    async fn update_dashboard_master_password(
        &self,
        _dashboard_id: &str,
        _secret: HashedSecret,
    ) -> StoreResult<()> {
        Ok(())
    }

    // -- Calendar Feeds (.ics) ----------------------------------------------
    /// Looks up a calendar feed by `(kind, token_hash)` matching current or previous hash.
    /// Returns `(feed, matched_previous_token)`.
    async fn find_calendar_feed_by_token_hash(
        &self,
        kind: CalendarFeedKind,
        token_hash: &str,
    ) -> StoreResult<Option<(CalendarFeedRecord, bool)>>;
    /// Looks up a calendar feed by scope (`kind`, `project_id`, optional `user_id` or `schedule_id`).
    async fn find_calendar_feed_by_scope(
        &self,
        kind: CalendarFeedKind,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> StoreResult<Option<CalendarFeedRecord>>;
    /// Upserts a calendar feed.
    async fn upsert_calendar_feed(&self, feed: CalendarFeedRecord) -> StoreResult<()>;
    /// Records a served fetch of `fetched` (`recordFetch`): its fetch count, when and by what
    /// it was last fetched and whether that fetch was served a shortened body, and nothing
    /// else, so a fetch that began before its link was rotated or turned off writes none of
    /// that back.
    async fn record_calendar_feed_fetch(&self, fetched: &CalendarFeedRecord) -> StoreResult<()>;
    /// Every project `user_id` is a member of now, each once
    /// (`ProjectMembership.getMemberProjectIds`): never one they left or were only invited to.
    async fn list_member_project_ids(&self, user_id: &str) -> StoreResult<Vec<String>>;
    /// The schedules of `project_ids` that `user_id` can hold a shift on between
    /// `window_start` and `window_end` (`getCandidateScheduleIdsForUser` with
    /// `includeCoveringShifts`, then `loadSchedules`): those whose layers have them, and those
    /// whose layers have someone they cover for through an override overlapping the window.
    /// Each once, and not one deleted.
    async fn list_user_shift_schedules(
        &self,
        user_id: &str,
        project_ids: &[String],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<Vec<UserShiftSchedule>>;
    /// What an on-call feed's render is decided from ([`CalendarFeedFacts`]), its schedules
    /// over `window_start` to `window_end`, narrowed to a personal feed's `schedule_filter`.
    async fn read_calendar_feed_facts(
        &self,
        feed: &CalendarFeedRecord,
        schedule_filter: Option<&str>,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<CalendarFeedFacts>;
    /// Each of `schedules` worked out from its layers and overrides over `window_start` to
    /// `window_end`, in one pass for all of them (`renderScheduleSegments` over
    /// `OnCallShiftMaterializer.materializeForSchedules`): its shifts and where its layers
    /// mean to cover. One that no longer exists has no shifts and `now` as its last edit.
    async fn materialize_calendar_schedules(
        &self,
        project_id: &str,
        schedules: &[CalendarFeedSchedule],
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<ScheduleSegments>>;
    /// The project's display name, for maintenance calendar headers (`TeamMaintenanceCalendar.getProjectName`).
    async fn read_project_name(&self, project_id: &str) -> StoreResult<Option<String>>;
    /// The project's scheduled maintenance events overlapping `[window_start, window_end]`
    /// with their state, called-off verdict, monitors, status pages, and labels
    /// (`TeamMaintenanceCalendar.render`).
    async fn read_team_maintenance_calendar(
        &self,
        project_id: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<TeamMaintenanceCalendarData>;

    // -- ShortLinks ---------------------------------------------------------
    /// Looks up a short link by its 8-char `short_id`.
    async fn find_short_link(&self, short_id: &str) -> StoreResult<Option<ShortLinkRecord>>;
    /// Deletes a short link by `short_id`.
    async fn delete_short_link(&self, short_id: &str) -> StoreResult<()>;

    // -- Topology (`/api/telemetry/topology/*`) -----------------------------
    /// Computes the Service Map payload (`POST /telemetry/topology/service-map`).
    async fn topology_service_map(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes the Infrastructure payload (`POST /telemetry/topology/infrastructure`).
    async fn topology_infrastructure(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes one page of a flat infrastructure collection (`POST /telemetry/topology/infrastructure/collection`).
    async fn topology_collection_page(
        &self,
        project_id: &str,
        req: &TopologyCollectionRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes search match counts per flat collection (`POST /telemetry/topology/infrastructure/collection-search`).
    async fn topology_collection_search(
        &self,
        project_id: &str,
        req: &TopologyCollectionSearchRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes the ranged entity drawer payload (`POST /telemetry/topology/entity`).
    async fn topology_entity(
        &self,
        project_id: &str,
        req: &TopologyEntityRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes one ranged connection section page (`POST /telemetry/topology/entity/connections`).
    async fn topology_entity_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes the all-time entity detail payload (`POST /telemetry/topology/entity/all-time`).
    async fn topology_entity_all_time(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
    /// Computes one all-time connection section page (`POST /telemetry/topology/entity/all-time/connections`).
    async fn topology_entity_all_time_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value>;
}

// ============================================================================
// Health Check Single-Flight + 5s TTL Coordinator
// ============================================================================

/// Cached health probe outcome (caches BOTH success and failure).
#[derive(Debug, Clone)]
pub enum CachedHealthOutcome {
    /// Probe succeeded.
    Ok,
    /// Probe failed with HTTP status code and message.
    Err {
        /// HTTP status code (500 or 503).
        status: u16,
        /// Error message.
        message: String,
    },
}

#[derive(Debug, Clone)]
struct HealthCacheEntry {
    outcome: CachedHealthOutcome,
    expires_at: DateTime<Utc>,
}

/// Coordinates 5-second TTL caching and single-flight deduplication across health checks.
#[derive(Debug, Default)]
pub struct HealthCheckCoordinator {
    cache: HashMap<String, HealthCacheEntry>,
    inflight: HashMap<String, watch::Receiver<Option<CachedHealthOutcome>>>,
}

impl HealthCheckCoordinator {
    /// Invalidates a cached health check entry immediately (e.g., on graceful shutdown).
    pub fn invalidate(&mut self, check_name: &str) {
        self.cache.remove(check_name);
    }

    /// Reads a non-expired cached outcome, if present.
    pub fn get_cached(
        &mut self,
        check_name: &str,
        now: DateTime<Utc>,
    ) -> Option<CachedHealthOutcome> {
        if let Some(entry) = self.cache.get(check_name) {
            if now < entry.expires_at {
                return Some(entry.outcome.clone());
            }
            self.cache.remove(check_name);
        }
        None
    }

    /// Returns an existing single-flight receiver if a probe is already running, or registers
    /// a new flight and returns its sender for the leader task.
    pub fn join_or_start(
        &mut self,
        check_name: &str,
    ) -> Result<
        watch::Sender<Option<CachedHealthOutcome>>,
        watch::Receiver<Option<CachedHealthOutcome>>,
    > {
        if let Some(rx) = self.inflight.get(check_name) {
            return Err(rx.clone());
        }
        let (tx, rx) = watch::channel(None);
        self.inflight.insert(check_name.to_string(), rx);
        Ok(tx)
    }

    /// Completes an in-flight probe, optionally caching its outcome for `ttl_ms`.
    pub fn finish(
        &mut self,
        check_name: &str,
        outcome: CachedHealthOutcome,
        now: DateTime<Utc>,
        ttl_ms: u64,
        should_cache: bool,
    ) {
        self.inflight.remove(check_name);
        if should_cache {
            let ttl = Duration::milliseconds(i64::try_from(ttl_ms).unwrap_or(5000));
            self.cache.insert(
                check_name.to_string(),
                HealthCacheEntry {
                    outcome,
                    expires_at: now + ttl,
                },
            );
        } else {
            self.cache.remove(check_name);
        }
    }
}

// ============================================================================
// Complete In-Memory Reference Implementations
// ============================================================================

type VerifiedDomainEntry = (String, bool, bool);

/// Thread-safe in-memory reference `PlatformStore`.
#[derive(Debug, Default)]
pub struct InMemoryPlatformStore {
    slos: RwLock<HashMap<(String, String), SloRecord>>,
    burn_rate_rules: RwLock<HashMap<String, Vec<SloBurnRateRuleRecord>>>,
    policy_tiers: RwLock<HashMap<String, Vec<SloErrorBudgetPolicyTierRecord>>>,
    status_pages: RwLock<HashMap<String, StatusPageRecord>>,
    status_page_master_pages: RwLock<HashMap<String, StatusPageMasterPageRecord>>,
    status_page_verified_domains: RwLock<HashMap<String, Vec<VerifiedDomainEntry>>>,
    status_page_contents: RwLock<HashMap<String, StatusPageContent>>,
    status_page_domains: RwLock<HashMap<String, Vec<StatusPageDomainRecord>>>,
    acme_challenges: RwLock<HashMap<String, String>>,
    badge_tokens: RwLock<HashMap<String, Option<String>>>,
    subscribers: RwLock<HashMap<String, StatusPageSubscriberRecord>>,
    subscribers_full: RwLock<HashMap<String, StatusPageSubscriberFull>>,
    subscriber_policies: RwLock<HashMap<String, StatusPageSubscriberPolicy>>,
    /// The pages' own subscriber message templates, by page, event type and method.
    subscriber_message_templates:
        RwLock<HashMap<(String, String, String), SubscriberMessageTemplate>>,
    status_page_private_sessions: RwLock<HashMap<(String, String, String), String>>,
    status_page_notice_recipients: RwLock<HashMap<String, Vec<NoticeRecipient>>>,
    maintenances: RwLock<HashMap<(String, String), ScheduledMaintenanceRecord>>,
    project_names: RwLock<HashMap<String, String>>,
    team_maintenance_calendars: RwLock<HashMap<String, TeamMaintenanceCalendarData>>,
    attachment_holders: RwLock<HashMap<(AttachmentOwner, String), AttachmentHolder>>,
    files: RwLock<HashMap<String, StoredFile>>,
    forms: RwLock<HashMap<String, FormRecord>>,
    form_settings: RwLock<HashMap<String, FormSecuritySettings>>,
    form_sessions: RwLock<HashMap<String, FormPrivateUserSessionRecord>>,
    follow_ups: RwLock<HashMap<(String, String), FormFollowUpRecord>>,
    follower_tokens: RwLock<HashMap<String, String>>,
    follow_up_created_at: RwLock<HashMap<(String, String), DateTime<Utc>>>,
    security_cases: RwLock<HashMap<(String, String), SecurityCaseRecord>>,
    playbook_runs: RwLock<HashMap<(String, String), SecurityPlaybookRunRecord>>,
    blocklist_feeds: RwLock<HashMap<String, SecurityBlocklistFeedRecord>>,
    data_sources: RwLock<HashMap<(String, String), DataSourceRecord>>,
    dashboards: RwLock<HashMap<String, DashboardRecord>>,
    calendar_feeds: RwLock<HashMap<String, CalendarFeedRecord>>,
    calendar_schedules: RwLock<HashMap<String, Vec<ScheduleSegments>>>,
    calendar_materializations: AtomicUsize,
    short_links: RwLock<HashMap<String, ShortLinkRecord>>,
    inventory_items: RwLock<Vec<TopologyInventoryItemRecord>>,
    inventory_relationships: RwLock<Vec<TopologyInventoryRelationshipRecord>>,
}

impl InMemoryPlatformStore {
    /// Creates an empty in-memory store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Keeps a status page, its domains with it (as a page's `StatusPageDomain` rows).
    pub fn seed_status_page(&self, page: StatusPageRecord) {
        self.status_page_domains
            .write()
            .insert(page.id.clone(), page.domains.clone());
        self.status_pages.write().insert(page.id.clone(), page);
    }

    /// Seeds a full master-page settings record for in-memory tests.
    pub fn seed_status_page_master_page(&self, record: StatusPageMasterPageRecord) {
        self.status_page_master_pages
            .write()
            .insert(record.id.to_ascii_lowercase(), record);
    }

    /// Seeds an explicit custom-domain verification entry (`isCnameVerified`, `Domain.isVerified`)
    /// for a status page in memory.
    pub fn seed_status_page_verified_domain(
        &self,
        status_page_id: &str,
        full_domain: &str,
        is_cname_verified: bool,
        is_domain_verified: bool,
    ) {
        self.status_page_verified_domains
            .write()
            .entry(status_page_id.to_ascii_lowercase())
            .or_default()
            .push((
                full_domain.to_ascii_lowercase(),
                is_cname_verified,
                is_domain_verified,
            ));
    }

    /// Seeds an `InventoryItem` record for in-memory Topology tests.
    pub fn seed_inventory_item(&self, item: TopologyInventoryItemRecord) {
        self.inventory_items.write().push(item);
    }

    /// Seeds an `InventoryItemRelationship` record for in-memory Topology tests.
    pub fn seed_inventory_relationship(&self, rel: TopologyInventoryRelationshipRecord) {
        self.inventory_relationships.write().push(rel);
    }

    /// Keeps what a status page shows.
    pub fn seed_status_page_content(&self, status_page_id: &str, content: StatusPageContent) {
        self.status_page_contents
            .write()
            .insert(status_page_id.to_string(), content);
    }

    /// Keeps an ACME challenge's answer (`AcmeChallenge`).
    pub fn seed_acme_challenge(&self, token: &str, challenge: &str) {
        self.acme_challenges
            .write()
            .insert(token.to_string(), challenge.to_string());
    }

    /// Turns a status page's overall status badge on, with its token.
    pub fn seed_status_page_badge(&self, status_page_id: &str, token: Option<&str>) {
        self.badge_tokens
            .write()
            .insert(status_page_id.to_string(), token.map(str::to_string));
    }

    /// Seeds additional form sign-in & follow-up security flags (`requireSsoForLogin`,
    /// `enableFollowUps`, `allowSignedInVisitorsToSeeAllRequests`).
    pub fn seed_form_security_settings(&self, form_id: &str, settings: FormSecuritySettings) {
        self.form_settings
            .write()
            .insert(form_id.to_string(), settings);
    }

    /// Seeds a form private-user session for in-memory sign-in tests.
    pub fn seed_form_private_user_session(&self, session: FormPrivateUserSessionRecord) {
        self.form_sessions
            .write()
            .insert(session.session_id.clone(), session);
    }

    /// Seeds subscriber validation policy for a status page in memory.
    pub fn seed_subscriber_policy(&self, policy: StatusPageSubscriberPolicy) {
        self.subscriber_policies
            .write()
            .insert(policy.status_page_id.clone(), policy);
    }

    /// Seeds a page's own template of a subscriber message, for `event_type` on `method`.
    pub fn seed_subscriber_message_template(
        &self,
        status_page_id: &str,
        event_type: &str,
        method: &str,
        template: SubscriberMessageTemplate,
    ) {
        self.subscriber_message_templates.write().insert(
            (
                status_page_id.to_string(),
                event_type.to_string(),
                method.to_string(),
            ),
            template,
        );
    }

    /// Seeds a full subscriber record in memory.
    pub fn seed_subscriber_full(&self, sub: StatusPageSubscriberFull) {
        self.subscribers
            .write()
            .insert(sub.record.id.clone(), sub.record.clone());
        self.subscribers_full
            .write()
            .insert(sub.record.id.clone(), sub);
    }

    /// Seeds an active private user session `(status_page_id, session_id, private_user_id)`
    /// on a status page in memory, of a reader who signs in with `email`.
    pub fn seed_status_page_private_session(
        &self,
        status_page_id: &str,
        session_id: &str,
        private_user_id: &str,
        email: &str,
    ) {
        self.status_page_private_sessions.write().insert(
            (
                status_page_id.to_string(),
                session_id.to_string(),
                private_user_id.to_string(),
            ),
            email.to_string(),
        );
    }

    /// Seeds the teammates told about a status page's subscriber unsubscribing (for
    /// `notifyTeamOfUnsubscribe` tests).
    pub fn seed_status_page_notice_recipients(
        &self,
        status_page_id: &str,
        recipients: Vec<NoticeRecipient>,
    ) {
        self.status_page_notice_recipients
            .write()
            .insert(status_page_id.to_string(), recipients);
    }

    /// Seeds a scheduled maintenance event.
    pub fn seed_scheduled_maintenance(&self, record: ScheduledMaintenanceRecord) {
        self.maintenances
            .write()
            .insert((record.project_id.clone(), record.id.clone()), record);
    }

    /// Seeds a project's display name (used by maintenance calendar rendering in tests).
    pub fn seed_project_name(&self, project_id: impl Into<String>, name: impl Into<String>) {
        self.project_names
            .write()
            .insert(project_id.into(), name.into());
    }

    /// Seeds rich team maintenance calendar data for a project (monitors, status pages, labels,
    /// versions, called-off flags).
    pub fn seed_team_maintenance_calendar(
        &self,
        project_id: impl Into<String>,
        data: TeamMaintenanceCalendarData,
    ) {
        self.team_maintenance_calendars
            .write()
            .insert(project_id.into(), data);
    }

    /// Keeps an announcement or a note with its attached files.
    pub fn seed_attachment_holder(&self, holder: AttachmentHolder) {
        self.attachment_holders
            .write()
            .insert((holder.owner, holder.id.clone()), holder);
    }

    /// Keeps a file.
    pub fn seed_file(&self, file: StoredFile) {
        self.files.write().insert(file.id.clone(), file);
    }

    /// Keeps an SLO.
    pub fn seed_slo(&self, slo: SloRecord) {
        self.slos
            .write()
            .insert((slo.project_id.clone(), slo.id.clone()), slo);
    }

    /// Keeps a form.
    pub fn seed_form(&self, form: FormRecord) {
        self.forms.write().insert(form.id.clone(), form);
    }

    /// Keeps a data source.
    pub fn seed_data_source(&self, record: DataSourceRecord) {
        self.data_sources
            .write()
            .insert((record.project_id.clone(), record.id.clone()), record);
    }

    /// Keeps a dashboard.
    pub fn seed_dashboard(&self, record: DashboardRecord) {
        self.dashboards.write().insert(record.id.clone(), record);
    }

    /// Keeps an on-call schedule of `project_id`, its shifts as worked out over any window:
    /// a personal feed is rendered from the schedules its owner has a shift on, a project
    /// feed from all, by name.
    pub fn seed_calendar_schedule(&self, project_id: &str, segments: ScheduleSegments) {
        let mut schedules = self.calendar_schedules.write();
        let kept = schedules.entry(project_id.to_string()).or_default();
        kept.retain(|schedule| schedule.schedule_id != segments.schedule_id);
        kept.push(segments);
    }

    /// How many times schedules were worked out for a feed.
    pub fn calendar_materializations(&self) -> usize {
        self.calendar_materializations.load(Ordering::SeqCst)
    }

    /// Keeps a short link.
    pub fn seed_short_link(&self, record: ShortLinkRecord) {
        self.short_links
            .write()
            .insert(record.short_id.clone(), record);
    }
}

fn in_memory_follow_up_detail(
    rec: &FormFollowUpRecord,
    tokens: &HashMap<String, String>,
    created_at: DateTime<Utc>,
) -> FormFollowUpDetail {
    let followers = rec
        .followers
        .iter()
        .map(|(fid, email)| FormFollowerRecord {
            id: fid.clone(),
            email: email.clone(),
            name: None,
            is_submitter: email.eq_ignore_ascii_case(&rec.submitter_email),
            access_token: tokens.get(fid).cloned(),
            created_at,
        })
        .collect();
    FormFollowUpDetail {
        submission_id: rec.record_id.clone(),
        record: rec.clone(),
        followers,
        created_at,
    }
}

#[async_trait]
impl PlatformStore for InMemoryPlatformStore {
    async fn get_slo(&self, project_id: &str, slo_id: &str) -> StoreResult<Option<SloRecord>> {
        Ok(self
            .slos
            .read()
            .get(&(project_id.to_string(), slo_id.to_string()))
            .cloned())
    }

    async fn list_slos(&self, project_id: &str) -> StoreResult<Vec<SloRecord>> {
        Ok(self
            .slos
            .read()
            .values()
            .filter(|s| s.project_id == project_id)
            .cloned()
            .collect())
    }

    async fn list_burn_rate_rules(&self, slo_id: &str) -> StoreResult<Vec<SloBurnRateRuleRecord>> {
        Ok(self
            .burn_rate_rules
            .read()
            .get(slo_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn add_burn_rate_rules(&self, rules: Vec<SloBurnRateRuleRecord>) -> StoreResult<()> {
        let mut guard = self.burn_rate_rules.write();
        for rule in rules {
            guard.entry(rule.slo_id.clone()).or_default().push(rule);
        }
        Ok(())
    }

    async fn list_policy_tiers(
        &self,
        slo_id: &str,
    ) -> StoreResult<Vec<SloErrorBudgetPolicyTierRecord>> {
        Ok(self
            .policy_tiers
            .read()
            .get(slo_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn add_policy_tiers(
        &self,
        tiers: Vec<SloErrorBudgetPolicyTierRecord>,
    ) -> StoreResult<()> {
        let mut guard = self.policy_tiers.write();
        for tier in tiers {
            guard.entry(tier.slo_id.clone()).or_default().push(tier);
        }
        Ok(())
    }

    async fn find_status_page(&self, id_or_domain: &str) -> StoreResult<Option<StatusPageRecord>> {
        let needle = id_or_domain.trim();
        Ok(self
            .status_pages
            .read()
            .values()
            .find(|p| {
                p.id.eq_ignore_ascii_case(needle)
                    || p.domains
                        .iter()
                        .any(|d| d.full_domain.eq_ignore_ascii_case(needle))
            })
            .cloned())
    }

    async fn status_page_content(&self, status_page_id: &str) -> StoreResult<StatusPageContent> {
        Ok(self
            .status_page_contents
            .read()
            .get(status_page_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn find_status_page_domains(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageDomainRecord>> {
        Ok(self
            .status_page_domains
            .read()
            .get(status_page_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn has_verified_status_page_custom_domain(
        &self,
        status_page_id: &str,
        normalized_host: &str,
    ) -> StoreResult<bool> {
        let key = status_page_id.to_ascii_lowercase();
        if let Some(entries) = self.status_page_verified_domains.read().get(&key) {
            return Ok(entries.iter().any(|(dom, cname, domain_ok)| {
                dom.eq_ignore_ascii_case(normalized_host) && *cname && *domain_ok
            }));
        }
        let domains_guard = self.status_page_domains.read();
        let matched = domains_guard
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(status_page_id))
            .flat_map(|(_, list)| list.iter())
            .any(|d| d.is_cname_verified && d.full_domain.eq_ignore_ascii_case(normalized_host));
        Ok(matched)
    }

    async fn get_status_page_master_page(
        &self,
        status_page_id: &str,
        include_customizations: bool,
        include_image_files: bool,
    ) -> StoreResult<Option<StatusPageMasterPageRecord>> {
        let key = status_page_id.to_ascii_lowercase();
        if let Some(mut record) = self.status_page_master_pages.read().get(&key).cloned() {
            if record.is_project_blocked {
                return Ok(None);
            }
            if !include_customizations {
                record.custom_css = None;
                record.custom_javascript = None;
                record.header_html = None;
                record.footer_html = None;
            }
            if !include_image_files {
                for img in [
                    &mut record.cover_image_file,
                    &mut record.logo_file,
                    &mut record.dark_theme_logo_file,
                    &mut record.favicon_file,
                ]
                .into_iter()
                .flatten()
                {
                    img.bytes = None;
                }
            }
            record.header_links.sort_by(|a, b| {
                (a.order.is_none(), a.order, &a.id).cmp(&(b.order.is_none(), b.order, &b.id))
            });
            record.footer_links.sort_by(|a, b| {
                (a.order.is_none(), a.order, &a.id).cmp(&(b.order.is_none(), b.order, &b.id))
            });
            return Ok(Some(record));
        }
        let page = self
            .status_pages
            .read()
            .values()
            .find(|p| p.id.eq_ignore_ascii_case(status_page_id))
            .cloned();
        let Some(page) = page else {
            return Ok(None);
        };
        let forms_guard = self.forms.read();
        let forms: Vec<StatusPageMasterPageForm> = page
            .embedded_form_ids
            .iter()
            .filter_map(|fid| {
                forms_guard
                    .values()
                    .find(|f| f.id.eq_ignore_ascii_case(fid))
                    .map(|f| StatusPageMasterPageForm {
                        id: f.id.clone(),
                        project_id: f.project_id.clone(),
                        is_enabled: f.is_enabled,
                        require_sign_in: f.require_sign_in,
                    })
            })
            .collect();
        let has_pw = page.master_password.is_some();
        Ok(Some(StatusPageMasterPageRecord {
            id: page.id,
            project_id: page.project_id,
            is_archived: page.is_archived,
            name: page.name,
            page_description: if page.description.is_empty() {
                None
            } else {
                Some(page.description)
            },
            is_public_status_page: page.is_public,
            enable_master_password: has_pw,
            has_master_password: has_pw,
            show_announcements_on_status_page: page.show_announcements,
            show_scheduled_maintenance_events_on_status_page: page
                .show_scheduled_maintenance_events,
            has_enabled_sso: u64::from(page.sso_enabled),
            forms,
            ..StatusPageMasterPageRecord::default()
        }))
    }

    async fn find_acme_challenge(&self, token: &str) -> StoreResult<Option<String>> {
        Ok(self.acme_challenges.read().get(token).cloned())
    }

    async fn find_status_page_badge(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageBadgeRecord>> {
        let pages = self.status_pages.read();
        let Some(page) = pages.get(status_page_id).filter(|page| !page.is_archived) else {
            return Ok(None);
        };
        Ok(self
            .badge_tokens
            .read()
            .get(status_page_id)
            .map(|token| StatusPageBadgeRecord {
                project_id: page.project_id.clone(),
                token: token.clone(),
            }))
    }

    async fn read_content(&self, _read: &ContentRead) -> StoreResult<Vec<NodeRow>> {
        Err(crate::PlatformError::ServiceUnavailable {
            message: CONTENTS_IN_POSTGRES_ONLY.to_string(),
            retry_after_secs: None,
        })
    }

    async fn get_subscriber(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberRecord>> {
        Ok(self.subscribers.read().get(subscriber_id).cloned())
    }

    async fn list_subscribers(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberRecord>> {
        Ok(self
            .subscribers
            .read()
            .values()
            .filter(|s| s.status_page_id == status_page_id)
            .cloned()
            .collect())
    }

    async fn upsert_subscriber(&self, subscriber: StatusPageSubscriberRecord) -> StoreResult<()> {
        let id = subscriber.id.clone();
        self.subscribers
            .write()
            .insert(id.clone(), subscriber.clone());
        let mut full_map = self.subscribers_full.write();
        if let Some(existing) = full_map.get_mut(&id) {
            existing.record = subscriber;
        } else {
            full_map.insert(id, StatusPageSubscriberFull::from_record(subscriber));
        }
        Ok(())
    }

    async fn get_subscriber_full(
        &self,
        subscriber_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberFull>> {
        if let Some(full) = self.subscribers_full.read().get(subscriber_id).cloned() {
            return Ok(Some(full));
        }
        Ok(self
            .subscribers
            .read()
            .get(subscriber_id)
            .cloned()
            .map(StatusPageSubscriberFull::from_record))
    }

    async fn list_subscribers_full(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Vec<StatusPageSubscriberFull>> {
        let full_map = self.subscribers_full.read();
        let basic_map = self.subscribers.read();
        let mut out = Vec::new();
        for (id, rec) in basic_map.iter() {
            if rec.status_page_id == status_page_id {
                if let Some(full) = full_map.get(id) {
                    out.push(full.clone());
                } else {
                    out.push(StatusPageSubscriberFull::from_record(rec.clone()));
                }
            }
        }
        Ok(out)
    }

    async fn upsert_subscriber_full(
        &self,
        subscriber: StatusPageSubscriberFull,
    ) -> StoreResult<()> {
        self.subscribers
            .write()
            .insert(subscriber.record.id.clone(), subscriber.record.clone());
        self.subscribers_full
            .write()
            .insert(subscriber.record.id.clone(), subscriber);
        Ok(())
    }

    async fn soft_delete_subscriber(&self, subscriber_id: &str) -> StoreResult<()> {
        self.subscribers.write().remove(subscriber_id);
        self.subscribers_full.write().remove(subscriber_id);
        Ok(())
    }

    async fn atomic_unsubscribe_subscriber(
        &self,
        status_page_id: &str,
        subscriber_id: &str,
        unsubscribed_at: DateTime<Utc>,
    ) -> StoreResult<Option<UnsubscribedSubscriberOutcome>> {
        let mut basic = self.subscribers.write();
        let mut full = self.subscribers_full.write();
        let Some(rec) = basic.get_mut(subscriber_id) else {
            return Ok(None);
        };
        if !rec.status_page_id.eq_ignore_ascii_case(status_page_id) || rec.is_unsubscribed {
            return Ok(None);
        }
        rec.is_unsubscribed = true;
        if let Some(f) = full.get_mut(subscriber_id) {
            f.record.is_unsubscribed = true;
            f.unsubscribed_at = Some(unsubscribed_at);
        }
        Ok(Some(UnsubscribedSubscriberOutcome {
            subscriber_id: rec.id.clone(),
            project_id: rec.project_id.clone(),
            status_page_id: rec.status_page_id.clone(),
        }))
    }

    async fn get_subscriber_message_template(
        &self,
        status_page_id: &str,
        event_type: &str,
        method: &str,
    ) -> StoreResult<Option<SubscriberMessageTemplate>> {
        Ok(self
            .subscriber_message_templates
            .read()
            .get(&(
                status_page_id.to_string(),
                event_type.to_string(),
                method.to_string(),
            ))
            .filter(|template| !template.template_body.trim().is_empty())
            .cloned())
    }

    async fn get_status_page_subscriber_policy(
        &self,
        status_page_id: &str,
    ) -> StoreResult<Option<StatusPageSubscriberPolicy>> {
        if let Some(mut policy) = self.subscriber_policies.read().get(status_page_id).cloned() {
            let count = self
                .subscribers
                .read()
                .values()
                .filter(|s| s.project_id == policy.project_id)
                .count() as u64;
            policy.project_subscriber_count = count;
            return Ok(Some(policy));
        }
        let Some(page) = self.status_pages.read().get(status_page_id).cloned() else {
            return Ok(None);
        };
        let count = self
            .subscribers
            .read()
            .values()
            .filter(|s| s.project_id == page.project_id)
            .count() as u64;
        Ok(Some(StatusPageSubscriberPolicy {
            status_page_id: page.id.clone(),
            project_id: page.project_id.clone(),
            page_title: page
                .page_title
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| page.name.clone()),
            status_page_url: page
                .domains
                .iter()
                .find(|d| d.is_cname_verified && !d.full_domain.trim().is_empty())
                .map(|d| format!("https://{}", d.full_domain.trim()))
                .unwrap_or_default(),
            is_archived: page.is_archived,
            is_project_blocked: page.is_project_blocked,
            is_public_status_page: page.is_public,
            default_language: page.default_language.clone(),
            project_subscriber_count: count,
            ..StatusPageSubscriberPolicy::default()
        }))
    }

    async fn signed_in_status_page_reader(
        &self,
        status_page_id: &str,
        session_id: &str,
        private_user_id: &str,
    ) -> StoreResult<Option<String>> {
        Ok(self
            .status_page_private_sessions
            .read()
            .get(&(
                status_page_id.to_string(),
                session_id.to_string(),
                private_user_id.to_string(),
            ))
            .cloned())
    }

    async fn find_status_page_notice_recipients(
        &self,
        status_page_id: &str,
        _creator_user_id: Option<&str>,
    ) -> StoreResult<Vec<NoticeRecipient>> {
        Ok(self
            .status_page_notice_recipients
            .read()
            .get(status_page_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn find_status_page_name(&self, status_page_id: &str) -> StoreResult<Option<String>> {
        Ok(self
            .subscriber_policies
            .read()
            .get(status_page_id)
            .map(|policy| policy.page_title.clone()))
    }

    async fn get_scheduled_maintenance(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<ScheduledMaintenanceRecord>> {
        Ok(self
            .maintenances
            .read()
            .get(&(project_id.to_string(), id.to_string()))
            .cloned())
    }

    async fn list_scheduled_maintenances(
        &self,
        project_id: &str,
    ) -> StoreResult<Vec<ScheduledMaintenanceRecord>> {
        Ok(self
            .maintenances
            .read()
            .values()
            .filter(|m| m.project_id == project_id)
            .cloned()
            .collect())
    }

    async fn find_attachment_holder(
        &self,
        owner: AttachmentOwner,
        id: &str,
    ) -> StoreResult<Option<AttachmentHolder>> {
        Ok(self
            .attachment_holders
            .read()
            .get(&(owner, id.to_string()))
            .cloned())
    }

    async fn get_file(&self, file_id: &str) -> StoreResult<Option<StoredFile>> {
        Ok(self.files.read().get(file_id).cloned())
    }

    async fn find_form_by_share_key(&self, share_key: &str) -> StoreResult<Option<FormRecord>> {
        Ok(self
            .forms
            .read()
            .values()
            .find(|f| f.share_key.eq_ignore_ascii_case(share_key))
            .cloned())
    }

    async fn find_form_by_custom_domain(&self, domain: &str) -> StoreResult<Option<FormRecord>> {
        let host = domain.split(':').next().unwrap_or(domain).trim();
        Ok(self
            .forms
            .read()
            .values()
            .find(|f| {
                f.custom_domain
                    .as_deref()
                    .is_some_and(|d| d.eq_ignore_ascii_case(host))
            })
            .cloned())
    }

    async fn get_form(&self, form_id: &str) -> StoreResult<Option<FormRecord>> {
        Ok(self.forms.read().get(form_id).cloned())
    }

    async fn get_follow_up(
        &self,
        record_type: &str,
        record_id: &str,
    ) -> StoreResult<Option<FormFollowUpRecord>> {
        Ok(self
            .follow_ups
            .read()
            .get(&(record_type.to_string(), record_id.to_string()))
            .cloned())
    }

    async fn upsert_follow_up(&self, record: FormFollowUpRecord) -> StoreResult<()> {
        let key = (record.record_type.clone(), record.record_id.clone());
        self.follow_up_created_at
            .write()
            .entry(key.clone())
            .or_insert_with(Utc::now);
        self.follow_ups.write().insert(key, record);
        Ok(())
    }

    async fn set_follow_up_follower_token(
        &self,
        follower_id: &str,
        access_token: &str,
    ) -> StoreResult<()> {
        self.follower_tokens
            .write()
            .insert(follower_id.to_string(), access_token.to_string());
        Ok(())
    }

    async fn find_form_follow_up_by_id(
        &self,
        form_id: &str,
        submission_or_record_id: &str,
    ) -> StoreResult<Option<FormFollowUpDetail>> {
        let follow_ups = self.follow_ups.read();
        let tokens = self.follower_tokens.read();
        let created_map = self.follow_up_created_at.read();
        let found = follow_ups.values().find(|rec| {
            rec.form_id.eq_ignore_ascii_case(form_id)
                && rec.record_id.eq_ignore_ascii_case(submission_or_record_id)
        });
        Ok(found.map(|rec| {
            let created_at = created_map
                .get(&(rec.record_type.clone(), rec.record_id.clone()))
                .copied()
                .unwrap_or_else(Utc::now);
            in_memory_follow_up_detail(rec, &tokens, created_at)
        }))
    }

    async fn find_form_follow_up_by_follower(
        &self,
        form_id: &str,
        follower_id: &str,
    ) -> StoreResult<Option<(FormFollowUpDetail, FormFollowerRecord)>> {
        let follow_ups = self.follow_ups.read();
        let tokens = self.follower_tokens.read();
        let created_map = self.follow_up_created_at.read();
        for rec in follow_ups.values() {
            if !rec.form_id.eq_ignore_ascii_case(form_id) {
                continue;
            }
            if let Some((fid, _)) = rec
                .followers
                .iter()
                .find(|(fid, _)| fid.eq_ignore_ascii_case(follower_id))
            {
                let created_at = created_map
                    .get(&(rec.record_type.clone(), rec.record_id.clone()))
                    .copied()
                    .unwrap_or_else(Utc::now);
                let detail = in_memory_follow_up_detail(rec, &tokens, created_at);
                if let Some(follower) = detail
                    .followers
                    .iter()
                    .find(|f| f.id.eq_ignore_ascii_case(fid))
                    .cloned()
                {
                    return Ok(Some((detail, follower)));
                }
            }
        }
        Ok(None)
    }

    async fn list_form_follow_ups(&self, form_id: &str) -> StoreResult<Vec<FormFollowUpDetail>> {
        let follow_ups = self.follow_ups.read();
        let tokens = self.follower_tokens.read();
        let created_map = self.follow_up_created_at.read();
        let mut out: Vec<FormFollowUpDetail> = follow_ups
            .values()
            .filter(|rec| rec.form_id.eq_ignore_ascii_case(form_id))
            .map(|rec| {
                let created_at = created_map
                    .get(&(rec.record_type.clone(), rec.record_id.clone()))
                    .copied()
                    .unwrap_or_else(Utc::now);
                in_memory_follow_up_detail(rec, &tokens, created_at)
            })
            .collect();
        out.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        Ok(out)
    }

    async fn get_form_security_settings(&self, form_id: &str) -> StoreResult<FormSecuritySettings> {
        Ok(self
            .form_settings
            .read()
            .get(form_id)
            .copied()
            .unwrap_or_default())
    }

    async fn find_active_form_private_user_session(
        &self,
        form_id: &str,
        session_id: &str,
        private_user_id: &str,
        require_sso_for_login: bool,
        now: DateTime<Utc>,
    ) -> StoreResult<Option<ActiveFormPrivateUserSession>> {
        let sessions = self.form_sessions.read();
        let found = sessions.values().find(|s| {
            s.session_id.eq_ignore_ascii_case(session_id)
                && s.form_id.eq_ignore_ascii_case(form_id)
                && s.private_user_id.eq_ignore_ascii_case(private_user_id)
                && !s.is_revoked
                && !s.is_login_code
                && s.refresh_token_expires_at > now
                && (!require_sso_for_login || s.is_sso_session)
        });
        Ok(found.map(|s| ActiveFormPrivateUserSession {
            session_id: s.session_id.clone(),
            private_user_id: s.private_user_id.clone(),
            email: s.email.trim().to_ascii_lowercase(),
        }))
    }

    async fn get_security_case(
        &self,
        project_id: &str,
        case_id: &str,
    ) -> StoreResult<Option<SecurityCaseRecord>> {
        Ok(self
            .security_cases
            .read()
            .get(&(project_id.to_string(), case_id.to_string()))
            .cloned())
    }

    async fn list_security_cases(&self, project_id: &str) -> StoreResult<Vec<SecurityCaseRecord>> {
        Ok(self
            .security_cases
            .read()
            .values()
            .filter(|c| c.project_id == project_id)
            .cloned()
            .collect())
    }

    async fn upsert_security_case(&self, record: SecurityCaseRecord) -> StoreResult<()> {
        self.security_cases
            .write()
            .insert((record.project_id.clone(), record.id.clone()), record);
        Ok(())
    }

    async fn get_playbook_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> StoreResult<Option<SecurityPlaybookRunRecord>> {
        Ok(self
            .playbook_runs
            .read()
            .get(&(project_id.to_string(), run_id.to_string()))
            .cloned())
    }

    async fn cas_playbook_run(
        &self,
        expected_version: u64,
        expected_status: PlaybookRunStatus,
        mut updated: SecurityPlaybookRunRecord,
    ) -> StoreResult<bool> {
        let mut guard = self.playbook_runs.write();
        let key = (updated.project_id.clone(), updated.id.clone());
        let Some(current) = guard.get(&key) else {
            return Ok(false);
        };
        if current.version != expected_version || current.status != expected_status {
            return Ok(false);
        }
        updated.version = expected_version.saturating_add(1);
        guard.insert(key, updated);
        Ok(true)
    }

    async fn upsert_playbook_run(&self, record: SecurityPlaybookRunRecord) -> StoreResult<()> {
        self.playbook_runs
            .write()
            .insert((record.project_id.clone(), record.id.clone()), record);
        Ok(())
    }

    async fn get_blocklist_feed(
        &self,
        feed_id: &str,
    ) -> StoreResult<Option<SecurityBlocklistFeedRecord>> {
        Ok(self.blocklist_feeds.read().get(feed_id).cloned())
    }

    async fn upsert_blocklist_feed(&self, record: SecurityBlocklistFeedRecord) -> StoreResult<()> {
        self.blocklist_feeds
            .write()
            .insert(record.id.clone(), record);
        Ok(())
    }

    async fn record_blocklist_feed_fetch(
        &self,
        feed_id: &str,
        fetched_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        if let Some(feed) = self.blocklist_feeds.write().get_mut(feed_id) {
            feed.fetch_count = feed.fetch_count.saturating_add(1);
            feed.last_fetched_at = Some(fetched_at);
        }
        Ok(())
    }

    async fn get_data_source(
        &self,
        project_id: &str,
        id: &str,
    ) -> StoreResult<Option<DataSourceRecord>> {
        Ok(self
            .data_sources
            .read()
            .get(&(project_id.to_string(), id.to_string()))
            .cloned())
    }

    async fn find_dashboard(&self, id_or_domain: &str) -> StoreResult<Option<DashboardRecord>> {
        let needle = id_or_domain.trim().to_ascii_lowercase();
        let guard = self.dashboards.read();
        if let Some(exact) = guard.get(id_or_domain) {
            return Ok(Some(exact.clone()));
        }
        Ok(guard
            .values()
            .find(|d| {
                d.id.eq_ignore_ascii_case(&needle)
                    || d.custom_domain
                        .as_deref()
                        .is_some_and(|dom| dom.eq_ignore_ascii_case(&needle))
            })
            .cloned())
    }

    async fn update_status_page_master_password(
        &self,
        status_page_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        if let Some(page) = self.status_pages.write().get_mut(status_page_id) {
            page.master_password = Some(secret);
        }
        Ok(())
    }

    async fn update_dashboard_master_password(
        &self,
        dashboard_id: &str,
        secret: HashedSecret,
    ) -> StoreResult<()> {
        if let Some(dash) = self.dashboards.write().get_mut(dashboard_id) {
            dash.master_password = Some(secret);
        }
        Ok(())
    }

    async fn find_calendar_feed_by_token_hash(
        &self,
        kind: CalendarFeedKind,
        token_hash: &str,
    ) -> StoreResult<Option<(CalendarFeedRecord, bool)>> {
        let guard = self.calendar_feeds.read();
        for feed in guard.values().filter(|f| f.kind == kind) {
            if feed.token_hash == token_hash {
                return Ok(Some((feed.clone(), false)));
            }
            if feed.previous_token_hash.as_deref() == Some(token_hash) {
                return Ok(Some((feed.clone(), true)));
            }
        }
        Ok(None)
    }

    async fn find_calendar_feed_by_scope(
        &self,
        kind: CalendarFeedKind,
        project_id: &str,
        user_id: Option<&str>,
        schedule_id: Option<&str>,
    ) -> StoreResult<Option<CalendarFeedRecord>> {
        Ok(self
            .calendar_feeds
            .read()
            .values()
            .find(|f| {
                f.kind == kind
                    && f.project_id == project_id
                    && (user_id.is_none() || f.user_id.as_deref() == user_id)
                    && (schedule_id.is_none() || f.schedule_id.as_deref() == schedule_id)
            })
            .cloned())
    }

    async fn upsert_calendar_feed(&self, feed: CalendarFeedRecord) -> StoreResult<()> {
        self.calendar_feeds.write().insert(feed.id.clone(), feed);
        Ok(())
    }

    async fn record_calendar_feed_fetch(&self, fetched: &CalendarFeedRecord) -> StoreResult<()> {
        if let Some(kept) = self.calendar_feeds.write().get_mut(&fetched.id) {
            kept.fetch_count = fetched.fetch_count;
            kept.last_fetched_at = fetched.last_fetched_at;
            kept.last_fetched_client = fetched.last_fetched_client.clone();
            kept.last_render_truncated = fetched.last_render_truncated;
        }
        Ok(())
    }

    /// In memory nobody is a member of a project: membership is kept in the database.
    async fn list_member_project_ids(&self, _user_id: &str) -> StoreResult<Vec<String>> {
        Ok(Vec::new())
    }

    /// In memory a person can hold a shift on the seeded schedules
    /// ([`InMemoryPlatformStore::seed_calendar_schedule`]) of `project_ids` they have a shift
    /// on, and every project is nameless.
    async fn list_user_shift_schedules(
        &self,
        user_id: &str,
        project_ids: &[String],
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
    ) -> StoreResult<Vec<UserShiftSchedule>> {
        let seeded = self.calendar_schedules.read();
        Ok(project_ids
            .iter()
            .flat_map(|project_id| {
                seeded
                    .get(project_id)
                    .into_iter()
                    .flatten()
                    .filter(|segments| {
                        segments
                            .shifts
                            .iter()
                            .any(|shift| shift.user_id.eq_ignore_ascii_case(user_id))
                    })
                    .map(|segments| UserShiftSchedule {
                        project_id: project_id.clone(),
                        project_name: None,
                        schedule: CalendarFeedSchedule {
                            id: segments.schedule_id.clone(),
                            shift_config_version: segments.shift_config_version,
                            name: segments.schedule_name.clone(),
                            timezone: segments.schedule_timezone.clone(),
                        },
                    })
            })
            .collect())
    }

    /// In memory every owner and project exists, and a schedule is one seeded
    /// ([`InMemoryPlatformStore::seed_calendar_schedule`]): a personal feed's are those its
    /// owner has a shift on, a project feed's every one, by name.
    async fn read_calendar_feed_facts(
        &self,
        feed: &CalendarFeedRecord,
        schedule_filter: Option<&str>,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
    ) -> StoreResult<CalendarFeedFacts> {
        let seeded = self
            .calendar_schedules
            .read()
            .get(&feed.project_id)
            .cloned()
            .unwrap_or_default();
        let info = |segments: &ScheduleSegments| CalendarFeedSchedule {
            id: segments.schedule_id.clone(),
            shift_config_version: segments.shift_config_version,
            name: segments.schedule_name.clone(),
            timezone: segments.schedule_timezone.clone(),
        };
        let mut schedules: Vec<CalendarFeedSchedule> = match feed.kind {
            CalendarFeedKind::ScheduledMaintenanceProject => Vec::new(),
            CalendarFeedKind::OnCallSchedule => seeded
                .iter()
                .filter(|segments| feed.schedule_id.as_deref() == Some(&segments.schedule_id))
                .map(info)
                .collect(),
            CalendarFeedKind::OnCallProject => seeded.iter().map(info).collect(),
            CalendarFeedKind::OnCallUser => {
                let owner = feed.user_id.as_deref().unwrap_or_default();
                seeded
                    .iter()
                    .filter(|segments| {
                        segments
                            .shifts
                            .iter()
                            .any(|shift| shift.user_id.eq_ignore_ascii_case(owner))
                    })
                    .filter(|segments| schedule_filter.is_none_or(|id| segments.schedule_id == id))
                    .map(info)
                    .collect()
            }
        };
        schedules.sort_by(|a, b| a.name.cmp(&b.name).then_with(|| a.id.cmp(&b.id)));
        Ok(CalendarFeedFacts {
            owner_exists: true,
            owner_timezone: None,
            project_exists: true,
            project_name: None,
            filter_schedule_name: schedule_filter.and_then(|id| {
                seeded
                    .iter()
                    .find(|segments| segments.schedule_id == id)
                    .map(|segments| segments.schedule_name.clone())
            }),
            schedules,
        })
    }

    async fn materialize_calendar_schedules(
        &self,
        project_id: &str,
        schedules: &[CalendarFeedSchedule],
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> StoreResult<Vec<ScheduleSegments>> {
        self.calendar_materializations
            .fetch_add(1, Ordering::SeqCst);
        let seeded = self
            .calendar_schedules
            .read()
            .get(project_id)
            .cloned()
            .unwrap_or_default();
        Ok(schedules
            .iter()
            .map(|schedule| {
                seeded
                    .iter()
                    .find(|segments| segments.schedule_id == schedule.id)
                    .cloned()
                    .unwrap_or_else(|| ScheduleSegments {
                        schedule_id: schedule.id.clone(),
                        schedule_name: schedule.name.clone(),
                        schedule_timezone: schedule.timezone.clone(),
                        project_id: project_id.to_string(),
                        shift_config_version: schedule.shift_config_version,
                        last_modified_at: now,
                        truncated: false,
                        shifts: Vec::new(),
                        envelope: Vec::new(),
                        envelope_truncated: false,
                    })
            })
            .collect())
    }

    async fn read_project_name(&self, project_id: &str) -> StoreResult<Option<String>> {
        if let Some(name) = self.project_names.read().get(project_id).cloned() {
            return Ok((!name.is_empty()).then_some(name));
        }
        if let Some(cal) = self.team_maintenance_calendars.read().get(project_id) {
            if !cal.project_name.is_empty() {
                return Ok(Some(cal.project_name.clone()));
            }
        }
        Ok(None)
    }

    async fn read_team_maintenance_calendar(
        &self,
        project_id: &str,
        window_start: DateTime<Utc>,
        window_end: DateTime<Utc>,
    ) -> StoreResult<TeamMaintenanceCalendarData> {
        let project_name = self
            .read_project_name(project_id)
            .await?
            .unwrap_or_default();
        if let Some(seeded) = self
            .team_maintenance_calendars
            .read()
            .get(project_id)
            .cloned()
        {
            let mut events: Vec<TeamMaintenanceCalendarEvent> = seeded
                .events
                .into_iter()
                .filter(|ev| {
                    let effective_end = ev.ends_at.unwrap_or(ev.starts_at);
                    ev.starts_at <= window_end && effective_end >= window_start
                })
                .collect();
            events.sort_by(|a, b| a.starts_at.cmp(&b.starts_at).then_with(|| a.id.cmp(&b.id)));
            let is_truncated =
                seeded.is_truncated || events.len() > MAINTENANCE_CALENDAR_MAX_EVENTS;
            events.truncate(MAINTENANCE_CALENDAR_MAX_EVENTS);
            return Ok(TeamMaintenanceCalendarData {
                project_name: if seeded.project_name.is_empty() {
                    project_name
                } else {
                    seeded.project_name
                },
                events,
                is_truncated,
            });
        }
        let status_pages = self.status_pages.read();
        let mut events: Vec<TeamMaintenanceCalendarEvent> = self
            .maintenances
            .read()
            .values()
            .filter(|m| {
                m.project_id == project_id && m.starts_at <= window_end && m.ends_at >= window_start
            })
            .map(|m| TeamMaintenanceCalendarEvent {
                id: m.id.clone(),
                title: m.title.clone(),
                description: (!m.description.is_empty()).then(|| m.description.clone()),
                starts_at: m.starts_at,
                ends_at: Some(m.ends_at),
                state_name: (!m.current_state_name.is_empty())
                    .then(|| m.current_state_name.clone()),
                is_called_off: false,
                created_at: Some(m.updated_at),
                updated_at: Some(m.updated_at),
                version: Some(1),
                monitors: Vec::new(),
                status_pages: m
                    .status_page_ids
                    .iter()
                    .filter_map(|id| status_pages.get(id).map(|sp| sp.name.clone()))
                    .collect(),
                labels: Vec::new(),
            })
            .collect();
        events.sort_by(|a, b| a.starts_at.cmp(&b.starts_at).then_with(|| a.id.cmp(&b.id)));
        let is_truncated = events.len() > MAINTENANCE_CALENDAR_MAX_EVENTS;
        events.truncate(MAINTENANCE_CALENDAR_MAX_EVENTS);
        Ok(TeamMaintenanceCalendarData {
            project_name,
            events,
            is_truncated,
        })
    }

    async fn find_short_link(&self, short_id: &str) -> StoreResult<Option<ShortLinkRecord>> {
        Ok(self.short_links.read().get(short_id).cloned())
    }

    async fn delete_short_link(&self, short_id: &str) -> StoreResult<()> {
        self.short_links.write().remove(short_id);
        Ok(())
    }

    async fn topology_service_map(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_service_map(
            &items,
            &rels,
            project_id,
            range_start,
            generated_at,
        ))
    }

    async fn topology_infrastructure(
        &self,
        project_id: &str,
        range_start: DateTime<Utc>,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_infrastructure(
            &items,
            &rels,
            project_id,
            range_start,
            generated_at,
        ))
    }

    async fn topology_collection_page(
        &self,
        project_id: &str,
        req: &TopologyCollectionRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        Ok(evaluate_collection_page(
            &items,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_collection_search(
        &self,
        project_id: &str,
        req: &TopologyCollectionSearchRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        Ok(evaluate_collection_search(
            &items,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity(
        &self,
        project_id: &str,
        req: &TopologyEntityRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity_connections(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity_all_time(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity_all_time(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }

    async fn topology_entity_all_time_connections(
        &self,
        project_id: &str,
        req: &TopologyEntityAllTimeConnectionsRequest,
        generated_at: DateTime<Utc>,
    ) -> StoreResult<Value> {
        let items = self.inventory_items.read();
        let rels = self.inventory_relationships.read();
        Ok(evaluate_entity_all_time_connections(
            &items,
            &rels,
            project_id,
            req,
            generated_at,
        ))
    }
}

/// Reference in-memory `DataSourceExecutor`.
#[derive(Debug, Default)]
pub struct InMemoryDataSourceExecutor {
    /// Optional error message to simulate failed connectivity test.
    pub fail_test_message: RwLock<Option<String>>,
}

#[async_trait]
impl DataSourceExecutor for InMemoryDataSourceExecutor {
    async fn test_connection(&self, source: &DataSourceRecord) -> Result<(), String> {
        if let Some(msg) = self.fail_test_message.read().clone() {
            return Err(msg);
        }
        if source.endpoint.trim().is_empty() {
            return Err("Data source endpoint URL is empty.".to_string());
        }
        Ok(())
    }

    async fn execute_query(
        &self,
        req: DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let source_name = req.source.map_or("project-metrics", |s| s.name.as_str());
        let result = if req.result_kind == "Table" {
            json!({
                "columns": [
                    { "name": "timestamp", "type": "date" },
                    { "name": "source", "type": "string" },
                    { "name": "query", "type": "string" },
                    { "name": "value", "type": "number" }
                ],
                "rows": [{
                    "timestamp": req.start_date.to_rfc3339(),
                    "source": source_name,
                    "query": req.query,
                    "value": 1.0
                }],
                "truncated": false
            })
        } else {
            json!({
                "data": [
                    {
                        "timestamp": req.start_date.to_rfc3339(),
                        "value": 1.0,
                        "attributes": { "source": source_name }
                    },
                    {
                        "timestamp": req.end_date.to_rfc3339(),
                        "value": 1.0,
                        "attributes": { "source": source_name }
                    }
                ],
                "truncated": false
            })
        };
        Ok(DataSourceQueryResult {
            result_kind: req.result_kind.to_string(),
            result,
            narrowed_service_ids: req.service_ids.map(<[String]>::to_vec),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }
}

/// Reference in-memory `OAuthProvider` for Zoom, Google Meet, and Microsoft Teams.
#[derive(Debug, Default)]
pub struct InMemoryOAuthProvider;

#[async_trait]
impl OAuthProvider for InMemoryOAuthProvider {
    async fn authorize_url(&self, provider: &str, state_token: &str) -> Result<String, String> {
        let base = match provider {
            "zoom" => "https://zoom.us/oauth/authorize",
            "google-meet" => "https://accounts.google.com/o/oauth2/v2/auth",
            "microsoft-teams" => "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            other => return Err(format!("Unsupported video call provider: {other}")),
        };
        Ok(format!("{base}?response_type=code&state={state_token}"))
    }

    async fn handle_callback(
        &self,
        provider: &str,
        code: &str,
        state_token: Option<&str>,
    ) -> Result<Value, String> {
        if code.trim().is_empty() {
            return Err("Authorization code is required.".to_string());
        }
        Ok(json!({
            "connected": true,
            "provider": provider,
            "state": state_token,
            "connectionId": Uuid::new_v4().to_string()
        }))
    }

    async fn handle_webhook_event(&self, provider: &str, payload: &Value) -> Result<Value, String> {
        let event_type = payload
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        if provider == "zoom" && event_type == "endpoint.url_validation" {
            let plain_token = payload
                .pointer("/payload/plainToken")
                .and_then(Value::as_str)
                .unwrap_or("");
            return Ok(json!({
                "plainToken": plain_token,
                "encryptedToken": hex::encode(ou_crypto::derive_purpose_key("zoom-webhook-secret", plain_token))
            }));
        }
        Ok(json!({
            "received": true,
            "provider": provider,
            "event": event_type
        }))
    }
}

/// Reference in-memory `HealthProbe` with controllable latency, failures, and call counters.
#[derive(Debug, Default)]
pub struct InMemoryHealthProbe {
    /// Simulated Postgres error (`None` = healthy).
    pub postgres_error: RwLock<Option<String>>,
    /// Simulated Valkey error (`None` = healthy).
    pub valkey_error: RwLock<Option<String>>,
    /// Simulated ClickHouse error (`None` = healthy). Intentionally NOT checked by `check_ready`!
    pub clickhouse_error: RwLock<Option<String>>,
    /// Simulated live check error.
    pub live_error: RwLock<Option<String>>,
    /// Optional delay on `check_ready` (ms) to exercise single-flight and 3500ms timeout.
    pub ready_delay_ms: RwLock<u64>,
    /// Invocation counters keyed by probe name.
    pub call_counts: RwLock<HashMap<String, u64>>,
}

impl InMemoryHealthProbe {
    /// Returns how many times `probe` was executed.
    pub fn calls(&self, probe: &str) -> u64 {
        self.call_counts.read().get(probe).copied().unwrap_or(0)
    }

    fn bump(&self, probe: &str) {
        let mut guard = self.call_counts.write();
        let entry = guard.entry(probe.to_string()).or_insert(0);
        *entry = entry.saturating_add(1);
    }
}

#[async_trait]
impl HealthProbe for InMemoryHealthProbe {
    async fn check_ready(&self) -> Result<(), String> {
        self.bump("ready");
        let delay = *self.ready_delay_ms.read();
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        // Readiness checks Postgres + Valkey, intentionally omitting ClickHouse!
        if let Some(err) = self.postgres_error.read().clone() {
            return Err(err);
        }
        if let Some(err) = self.valkey_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_live(&self) -> Result<(), String> {
        self.bump("live");
        if let Some(err) = self.live_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_database(&self) -> Result<(), String> {
        self.bump("database");
        if let Some(err) = self.postgres_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_global_cache(&self) -> Result<(), String> {
        self.bump("global-cache");
        if let Some(err) = self.valkey_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_analytics_database(&self) -> Result<(), String> {
        self.bump("analytics-database");
        if let Some(err) = self.clickhouse_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }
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
    /// Health probes (`HealthProbe`).
    pub health_probe: Arc<dyn HealthProbe>,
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
    /// 5s TTL + single-flight coordinator for `StatusAPI`.
    pub health_coordinator: Mutex<HealthCheckCoordinator>,
    /// Products switched off in memory (unit tests or `for_server` without PG).
    pub server_disabled_products: RwLock<BTreeMap<ProductKey, ServerProductOffReason>>,
    /// Live server-wide product switches backed by `GlobalConfig.serverProducts`
    /// (`ServerProducts`, `Admin Dashboard > Settings > Products`).
    server_products: RwLock<Option<ServerProducts>>,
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
    oauth_states_in_valkey: bool,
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
    /// The server's database service, with every table's hooks: what a route
    /// that saves records as its caller - through each table's own checks and
    /// hooks, as Node's services do - writes with. `None` where no server
    /// composed it; those routes then refuse as they did before they were
    /// served.
    pub hooked_service: Option<Arc<PgService>>,
    /// Auth resolver used for enriching chat member props (plan & edition) when
    /// drawing the Slack Home tab after OAuth connect.
    pub auth_resolver: Option<Arc<dyn AuthResolver>>,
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
    /// When OneUptime itself was not receiving data (`ReceivingCoverage`),
    /// read from the store's PostgreSQL database; `None` without one.
    pub receiving_coverage: Option<ReceivingCoverage>,
    /// OneUptime AI's conversion of an imported dashboard's query; `None` on
    /// a server without OneUptime AI, where the route refuses as not served.
    pub import_query_converter: Option<Arc<dyn ImportQueryConverter>>,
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
    /// Constructs a `PlatformDomainState` with all in-memory reference implementations.
    pub fn in_memory() -> Self {
        Self::with_components(
            PlatformConfig::default(),
            Arc::new(InMemoryPlatformStore::new()),
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
    }

    /// Constructs a `PlatformDomainState` with custom config and trait adapters.
    pub fn with_components(
        config: PlatformConfig,
        store: Arc<dyn PlatformStore>,
        data_source_executor: Arc<dyn DataSourceExecutor>,
        oauth_provider: Arc<dyn OAuthProvider>,
        health_probe: Arc<dyn HealthProbe>,
    ) -> Self {
        let rl_store = Arc::new(InMemoryRateLimitStore::new());
        let concurrency = config.calendar_render_concurrency.max(1);
        let receiving_coverage = store.pg_pool().cloned().map(ReceivingCoverage::new);
        let workspace_cache = Arc::new(LocalCacheBackend::new(4096));
        Self {
            config,
            store,
            data_source_executor,
            oauth_provider,
            health_probe,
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
            health_coordinator: Mutex::new(HealthCheckCoordinator::default()),
            server_disabled_products: RwLock::new(BTreeMap::new()),
            server_products: RwLock::new(None),
            subscriber_notifier: Arc::new(RecordingSubscriberNotifier::default()),
            audit_emitter: None,
            workflow_emitter: None,
            realtime_emitter: None,
            oauth_state_cache: Arc::new(LocalCacheBackend::new(4096)),
            oauth_states_in_valkey: false,
            workspace_cache: Arc::clone(&workspace_cache) as Arc<dyn CacheBackend>,
            workspace_lock_cache: workspace_cache,
            hooked_service: None,
            auth_resolver: None,
            rule_runs: None,
            external_calendar_reader: None,
            security_connections: None,
            one_step_block_run_starter: None,
            bi_transport: None,
            workspace_messaging: None,
            receiving_coverage,
            import_query_converter: None,
            project_llm: None,
            code_tasks: None,
            workspace_user_groups: None,
            workspace_bot_posts: None,
            trial_gate: Arc::new(NothingHeldBack),
            teams_connect: crate::teams_connect::TeamsConnectApp::default(),
            slack_connect: crate::slack_connect::SlackConnectApp::default(),
            watched_table_billing: Default::default(),
            own_load_balancer_dns: None,
            clouds: None,
        }
    }

    /// The state a OneUptime server mounts the platform's routes on, with
    /// [`crate::build_api_router`] or [`crate::build_router_without_probes`]
    /// (the server answers its own status checks): its records in `store`,
    /// its rate limits counted in `rate_limits` with the windows and limits
    /// `env` sets, the connect flows' single-use OAuth states (Zoom, Microsoft
    /// Teams, Google Meet, Mattermost, the workspaces) kept in `oauth_states` -
    /// the cache every replica shares, Valkey where there is one, as Node
    /// keeps them in Redis - what a subscriber's write tells told through
    /// `emitters` (the audit log, the workflows listening for it, the pages
    /// open on it), its server product switches from
    /// `GlobalConfig.serverProducts` and `env`, and what it has no port of yet
    /// refused ([`NotServed`], set up from `env`).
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
        let not_served = Arc::new(NotServed::from_env(env));
        let is_billing_enabled = config.is_billing_enabled;
        let host = config.host.clone();
        let data_source_executor =
            Arc::new(LiveDataSourceExecutor::from_config_and_env(&config, env));
        let oauth_provider =
            Arc::new(crate::video_call_oauth::LiveVideoCallOAuthProvider::from_env(env));
        // A subscriber's text is reported on at this server's own address.
        let public_base_url = format!(
            "{}://{}",
            config.http_protocol.trim().trim_end_matches("://"),
            host.trim_end_matches('/')
        );
        let notifier = Arc::new(LiveSubscriberNotifier::from_env(
            store.pg_pool().cloned(),
            env,
            is_billing_enabled,
            &host,
            &public_base_url,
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
        let mut state = Self::with_components(
            config,
            store.clone(),
            data_source_executor,
            oauth_provider,
            not_served,
        )
        .with_rate_limits(rate_limits, env)
        .with_subscriber_notifier(notifier);
        state.mail_service = mail_service;
        state.external_calendar_reader = external_calendar_reader;
        state.teams_connect = crate::teams_connect::TeamsConnectApp::from_env(env);
        state.slack_connect = crate::slack_connect::SlackConnectApp::from_env(env);
        state.clouds = ou_domain_core::cloud_savings::clouds::Clouds::new(Arc::new(env.clone()))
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
                PgServiceConfig::default(),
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
            ("has_realtime_emitter", self.realtime_emitter.is_some()),
        ]
    }

    /// Keeps what the workspace routes keep in Node's `GlobalCache` in
    /// `cache` (Valkey on a server, so every replica reads the same).
    pub fn with_workspace_cache<C>(mut self, cache: Arc<C>) -> Self
    where
        C: CacheBackend + AtomicCacheBackend + 'static,
    {
        self.workspace_cache = Arc::clone(&cache) as Arc<dyn CacheBackend>;
        self.workspace_lock_cache = cache;
        self
    }

    /// Saves records through `service`, the server's database service with
    /// every table's hooks.
    pub fn with_hooked_service(mut self, service: Arc<PgService>) -> Self {
        self.hooked_service = Some(service);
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
    pub fn with_own_load_balancer_dns(
        mut self,
        dns: Arc<dyn crate::security_own_load_balancers::OwnLoadBalancerDnsResolver>,
    ) -> Self {
        self.own_load_balancer_dns = Some(dns);
        self
    }

    /// Resolves project plans and edition when drawing the Slack Home tab.
    pub fn with_auth_resolver(mut self, auth: Arc<dyn AuthResolver>) -> Self {
        self.auth_resolver = Some(auth);
        self
    }

    /// Keeps the calendar feeds' bodies in `cache` (a test's, shared by the states it
    /// makes as a cluster's processes share Valkey).
    pub fn with_calendar_feed_cache(mut self, cache: CalendarFeedCache) -> Self {
        self.calendar_feed_cache = cache;
        self
    }

    /// Reads calendars now through `reader` (a test's, whose server is on this machine).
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
    #[must_use]
    pub fn with_bi_transport(
        mut self,
        transport: Arc<dyn ou_security_connectors::ConnectorTransport>,
    ) -> Self {
        self.bi_transport = Some(transport);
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
    pub fn with_receiving_coverage(mut self, coverage: ReceivingCoverage) -> Self {
        self.receiving_coverage = Some(coverage);
        self
    }

    /// Overrides the data source executor (for tests or custom connector setups).
    pub fn with_data_source_executor(mut self, executor: Arc<dyn DataSourceExecutor>) -> Self {
        self.data_source_executor = executor;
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
    pub fn with_form_rate_limit(mut self, rate_limit: FormRateLimit) -> Self {
        self.form_rate_limit = rate_limit;
        self
    }

    /// Replaces the `PublicDashboardRateLimit` (useful for tests exercising custom tight limits).
    pub fn with_public_dashboard_rate_limit(
        mut self,
        rate_limit: PublicDashboardRateLimit,
    ) -> Self {
        self.public_dashboard_rate_limit = rate_limit;
        self
    }

    /// Attaches a custom [`SubscriberNotifier`] (e.g. recording test spy or live mail/SMS sender).
    pub fn with_subscriber_notifier(mut self, notifier: Arc<dyn SubscriberNotifier>) -> Self {
        self.subscriber_notifier = notifier;
        self
    }

    /// Attaches OneUptime AI's conversion of an imported dashboard's query.
    pub fn with_import_query_converter(mut self, converter: Arc<dyn ImportQueryConverter>) -> Self {
        self.import_query_converter = Some(converter);
        self
    }

    /// Attaches the project's OneUptime AI, for the routes that ask it as the person waits.
    pub fn with_project_llm(mut self, llm: Arc<dyn ou_ai::ProjectLlm>) -> Self {
        self.project_llm = Some(llm);
        self
    }

    /// Attaches Code's task runner & repository access for Fix with AI.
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
    pub fn set_product_off(&self, product: ProductKey, reason: ServerProductOffReason) {
        self.server_disabled_products
            .write()
            .insert(product, reason);
    }

    /// Clears all in-memory disabled products.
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

    /// Triggers graceful shutdown and immediately invalidates cached `/status/ready` success.
    pub async fn begin_graceful_shutdown(&self) {
        self.config.graceful_shutdown.store(true, Ordering::SeqCst);
        self.health_coordinator.lock().await.invalidate("ready");
    }
}
