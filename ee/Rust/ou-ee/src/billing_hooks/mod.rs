//! Billing `ModelHooks` for `BillingPaymentMethod`, `BillingInvoice`, `TeamMember`,
//! and `Monitor` (`#14238`, `#14240`).
//!
//! - `BillingPaymentMethodHooks`:
//!   - `on_before_find`: checks tenant & table read permission, runs single-flight per-project
//!     Stripe `get_payment_methods` sync, replaces project rows, throttles stale subscription pin
//!     cleanup (10m per customer), compare-and-sets `Project.paymentProviderHasPaymentMethod` /
//!     `paymentProviderPaymentMethodReadAt`, and invalidates Valkey `billing-admission`.
//!   - `on_before_delete`: detaches each deleted method at the payment provider.
//! - `BillingInvoiceHooks`:
//!   - `on_before_find`: checks tenant & table read permission, honors 5m Valkey
//!     `billing-invoice-list-read-{projectId}` cache, locks per project via Semaphore
//!     `mutex:BillingInvoiceService.readInvoiceList-{projectId}`, runs
//!     `refresh_subscription_status` (skipping marketplace projects, calling `ProjectsServedAgain`
//!     and reactivating once all invoices are paid), and runs diff-based `keep_invoices`.
//! - `TeamMemberBillingHooks`: enqueues `TeamMember:SyncSubscriptionSeats` (30s delay,
//!   deduplicated per project) on team membership create/delete when billing is enabled.
//! - `MonitorBillingHooks`: enqueues `ActiveMonitoring:ReportUsage` (60s delay, deduplicated
//!   per project) on monitor create/delete and active/archived updates when billing is enabled.

use crate::billing::{
    BillingError, BillingProvider, BillingSettings, CustomerBusinessDetails, SubscriptionPlans,
};
use crate::cloud_marketplace_adapters::CloudMarketplaceAdapters;
use crate::cloud_marketplace_usage::CloudMarketplaceBilling;
use crate::marketplace::CloudMarketplaceKind;
use crate::pg_billing::{
    BillingMailer, PgBillingStore, PgPayAsYouGoService, INVOICE_LIST_LOCK_NAMESPACE,
};
use crate::pg_marketplace::PgMarketplaceStore;
use crate::plan_change_notices::PlanChangeNotices;
use crate::vercel_marketplace_api::VercelMarketplaceApi;
use crate::vercel_marketplace_billing::VercelBilling;
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_billing::{active_monitor_limit_refusal_message, ActiveMonitorPlanLimit};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::FreePlanLimits;
use ou_db_pg::{
    CarryForward, CountBy, CreateBy, DatabaseRequestType, DbError, DeleteBy, FindBy, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnCreate, OnDelete, OnFind, OnUpdate,
    PgHookRegistry, PgRow, RbacEngine, UpdateBy,
};
use ou_domain_core::billing_projects::{
    PlanChanged, ProjectBillingHooks as CoreProjectBillingHooks,
};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_notifications::slack::SlackClient;
use ou_workers::queues::QueueName;
use parking_lot::{Mutex, RwLock};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

mod payment_and_invoice;
mod project_and_limits;
mod seats_and_monitors;

pub use payment_and_invoice::{BillingInvoiceHooks, BillingPaymentMethodHooks};
pub use project_and_limits::{
    MarketplacePlanChanges, ProjectBillingHooks, StatusPageBillingHooks,
    StatusPageSubscriberBillingHooks, TelemetryIngestionKeyBillingHooks,
};
pub use seats_and_monitors::{MonitorBillingHooks, TeamMemberBillingHooks};

/// Table name for `BillingPaymentMethod`.
pub const BILLING_PAYMENT_METHOD_TABLE: &str = "BillingPaymentMethod";

/// Table name for `BillingInvoice`.
pub const BILLING_INVOICE_TABLE: &str = "BillingInvoice";

/// Table name for `TeamMember`.
pub const TEAM_MEMBER_TABLE: &str = "TeamMember";

/// Table name for `Monitor`.
pub const MONITOR_TABLE: &str = "Monitor";

/// Table name for `Project`.
pub const PROJECT_TABLE: &str = "Project";

/// Table name for `StatusPage`.
pub const STATUS_PAGE_TABLE: &str = "StatusPage";

/// Table name for `StatusPageSubscriber`.
pub const STATUS_PAGE_SUBSCRIBER_TABLE: &str = "StatusPageSubscriber";

/// Table name for `TelemetryIngestionKey`.
pub const TELEMETRY_INGESTION_KEY_TABLE: &str = "TelemetryIngestionKey";

/// Minimum interval between best-effort subscription pin cleanups per customer (10 minutes).
pub const SUBSCRIPTION_PIN_SYNC_THROTTLE_MS: i64 = 10 * 60 * 1000;

/// Job name enqueued when team membership changes (`TeamMemberSeatSyncJob.ts`).
pub const TEAM_MEMBER_SEAT_SYNC_JOB: &str = "TeamMember:SyncSubscriptionSeats";

/// Delay before `TeamMember:SyncSubscriptionSeats` executes (30 seconds).
pub const TEAM_MEMBER_SEAT_SYNC_DELAY_SECS: u64 = 30;

/// Job name enqueued when active monitors change (`ActiveMonitorUsageReportJob.ts`).
pub const ACTIVE_MONITOR_USAGE_REPORT_JOB: &str = "ActiveMonitoring:ReportUsage";

/// Delay before `ActiveMonitoring:ReportUsage` executes (60 seconds).
pub const ACTIVE_MONITOR_USAGE_REPORT_DELAY_SECS: u64 = 60;

/// Live dependencies shared by billing model hooks once the server boots.
#[derive(Clone)]
pub struct BillingHookRuntime {
    /// Whether `BILLING_ENABLED=true`.
    pub is_billing_enabled: bool,
    /// PostgreSQL pool for billing table reads/writes and job enqueues.
    pub pool: Option<PgPool>,
    /// Enterprise/Stripe billing provider when billing is enabled.
    pub provider: Option<Arc<dyn BillingProvider>>,
    /// Shared Valkey/local cache backend (`billing-admission`, `billing-invoice-list-read`).
    pub cache: Option<Arc<dyn CacheBackend>>,
    /// Shared Semaphore backend (`mutex:BillingInvoiceService.readInvoiceList-...`).
    pub semaphore: Arc<Semaphore>,
    /// Configured subscription plans.
    pub plans: SubscriptionPlans,
    /// Stripe environment and metered price settings (`IS_TEST_ENVIRONMENT`, `WATCHED_TABLE_STRIPE_PRICE_ID`).
    pub billing_settings: BillingSettings,
    /// The cloud marketplaces this server sells through, which bill a deleted project's last
    /// usage.
    pub marketplace_adapters: Arc<CloudMarketplaceAdapters>,
    /// Vercel, on a server that sells through it: a resource whose project is deleted is
    /// deleted there too.
    pub vercel: Option<Arc<VercelHookAccess>>,
}

/// How the hooks call Vercel for an installation: its API, and the secrets its access tokens
/// are encrypted with.
pub struct VercelHookAccess {
    pub api: VercelMarketplaceApi,
    /// The server's `ENCRYPTION_SECRET`.
    pub encryption_secret: String,
    /// The one before it, during a rotation.
    pub previous_encryption_secret: Option<String>,
}

/// Never prints a secret.
impl fmt::Debug for VercelHookAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VercelHookAccess").finish_non_exhaustive()
    }
}

impl fmt::Debug for BillingHookRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BillingHookRuntime")
            .field("is_billing_enabled", &self.is_billing_enabled)
            .field("has_pool", &self.pool.is_some())
            .field("has_provider", &self.provider.is_some())
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

impl Default for BillingHookRuntime {
    fn default() -> Self {
        Self {
            is_billing_enabled: false,
            pool: None,
            provider: None,
            cache: None,
            semaphore: Arc::new(Semaphore::in_process()),
            plans: SubscriptionPlans::default(),
            billing_settings: BillingSettings::default(),
            marketplace_adapters: Arc::new(CloudMarketplaceAdapters::default()),
            vercel: None,
        }
    }
}

/// What a plan change's notices are sent with on this server ([`PlanChangeNotices`]).
#[derive(Clone, Default)]
pub struct PlanChangeNoticeSettings {
    /// Where the owners' emails go out.
    pub mailer: Option<Arc<dyn BillingMailer>>,
    /// The Dashboard's address (`DashboardClientUrl`), the emails link to.
    pub dashboard_url: String,
    /// The operator's Slack channel for subscription changes
    /// (`NOTIFICATION_SLACK_WEBHOOK_ON_SUBSCRIPTION_UPDATE`).
    pub operator_slack_webhook: Option<String>,
    /// What posts to it.
    pub slack: SlackClient,
}

/// Never prints the webhook: its address is the channel's credential.
impl fmt::Debug for PlanChangeNoticeSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlanChangeNoticeSettings")
            .field("has_mailer", &self.mailer.is_some())
            .field("dashboard_url", &self.dashboard_url)
            .field(
                "has_operator_slack_webhook",
                &self.operator_slack_webhook.is_some(),
            )
            .finish_non_exhaustive()
    }
}

/// Thread-safe cell allowing `OneUptimeEnterprise::register_model_hooks` (called before
/// `init`/`routers`) to bind hooks that receive live runtime config as soon as boot runs.
#[derive(Debug, Default)]
pub struct BillingHookRuntimeCell {
    inner: RwLock<BillingHookRuntime>,
    /// What a project on the Free plan may have (`ALLOWED_*_IN_FREE_PLAN`).
    free_plan: RwLock<FreePlanLimits>,
    /// What a plan change's notices are sent with.
    plan_change_notices: RwLock<PlanChangeNoticeSettings>,
}

impl BillingHookRuntimeCell {
    /// Creates a cell initialized with `runtime` and Node's Free plan limits.
    pub fn new(runtime: BillingHookRuntime) -> Self {
        Self {
            inner: RwLock::new(runtime),
            free_plan: RwLock::new(FreePlanLimits::default()),
            plan_change_notices: RwLock::new(PlanChangeNoticeSettings::default()),
        }
    }

    /// Replaces the current runtime snapshot.
    pub fn set(&self, runtime: BillingHookRuntime) {
        *self.inner.write() = runtime;
    }

    /// Clones the current runtime snapshot.
    pub fn get(&self) -> BillingHookRuntime {
        self.inner.read().clone()
    }

    /// Holds a project on the Free plan to `limits` from now on.
    pub fn set_free_plan_limits(&self, limits: FreePlanLimits) {
        *self.free_plan.write() = limits;
    }

    /// What a project on the Free plan may have now.
    pub fn free_plan_limits(&self) -> FreePlanLimits {
        *self.free_plan.read()
    }

    /// Replaces what a plan change's notices are sent with.
    pub fn set_plan_change_notices(&self, settings: PlanChangeNoticeSettings) {
        *self.plan_change_notices.write() = settings;
    }

    /// What a plan change's notices are sent with now.
    pub fn plan_change_notices(&self) -> PlanChangeNoticeSettings {
        self.plan_change_notices.read().clone()
    }
}

/// Registers all billing model hooks (`BillingPaymentMethod`, `BillingInvoice`,
/// `TeamMember`, `Monitor`) into `registry`.
pub fn register_billing_model_hooks(
    registry: &mut PgHookRegistry,
    runtime: Arc<BillingHookRuntimeCell>,
) -> Result<(), HookRegistryError> {
    registry.register(
        BILLING_PAYMENT_METHOD_TABLE,
        Arc::new(BillingPaymentMethodHooks::new(Arc::clone(&runtime))),
    )?;
    registry.register(
        BILLING_INVOICE_TABLE,
        Arc::new(BillingInvoiceHooks::new(Arc::clone(&runtime))),
    )?;
    registry.register_additional(
        TEAM_MEMBER_TABLE,
        Arc::new(TeamMemberBillingHooks::new(Arc::clone(&runtime))),
    )?;
    registry.register_additional(
        MONITOR_TABLE,
        Arc::new(MonitorBillingHooks::new(Arc::clone(&runtime))),
    )?;
    registry.register_additional(
        PROJECT_TABLE,
        Arc::new(ProjectBillingHooks::new(Arc::clone(&runtime))),
    )?;
    registry.register_additional(
        STATUS_PAGE_TABLE,
        Arc::new(StatusPageBillingHooks::new(Arc::clone(&runtime))),
    )?;
    registry.register_additional(
        STATUS_PAGE_SUBSCRIBER_TABLE,
        Arc::new(StatusPageSubscriberBillingHooks::new(Arc::clone(&runtime))),
    )?;
    registry.register_additional(
        TELEMETRY_INGESTION_KEY_TABLE,
        Arc::new(TelemetryIngestionKeyBillingHooks::new(runtime)),
    )?;
    Ok(())
}

fn require_tenant_id(props: &InteractionProps) -> Result<Uuid, DbError> {
    props
        .normalized_tenant_id()
        .and_then(|raw| Uuid::parse_str(&raw).ok())
        .ok_or_else(|| DbError::BadData("ProjectID not found.".to_string()))
}

fn assert_caller_may_read_table(
    ctx: HookContext<'_>,
    props: &InteractionProps,
    tenant_id: Uuid,
) -> Result<(), DbError> {
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let tid = tenant_id.to_string();
    let held = RbacEngine::held_permissions_for(props, Some(&tid));
    RbacEngine::new().check_table_permission(ctx.table, props, DatabaseRequestType::Read, &held)
}

fn require_pool(runtime: &BillingHookRuntime) -> Result<PgPool, DbError> {
    runtime
        .pool
        .clone()
        .ok_or_else(|| DbError::BadData(ou_billing::BILLING_NOT_ENABLED.to_string()))
}

fn billing_to_db_error(err: BillingError) -> DbError {
    match err {
        BillingError::NotEnabled => DbError::BadData(ou_billing::BILLING_NOT_ENABLED.to_string()),
        BillingError::BadData(msg) | BillingError::InvalidInput(msg) => DbError::BadData(msg),
        BillingError::PaymentRequired(msg) => DbError::PaymentRequired(msg),
        BillingError::ServiceUnavailable(msg) | BillingError::UsageWriteOutcomeUnknown(msg) => {
            DbError::ServiceUnavailable(msg)
        }
        other => DbError::Database(other.to_string()),
    }
}

fn sqlx_db_err(err: sqlx::Error) -> DbError {
    DbError::Database(err.to_string())
}

fn project_not_found() -> DbError {
    DbError::BadData("Project not found".to_string())
}

fn require_enabled_provider(
    runtime: &BillingHookRuntime,
) -> Result<Arc<dyn BillingProvider>, DbError> {
    if !runtime.is_billing_enabled {
        return Err(DbError::BadData(
            ou_billing::BILLING_NOT_ENABLED.to_string(),
        ));
    }
    runtime
        .provider
        .clone()
        .ok_or_else(|| DbError::BadData(ou_billing::BILLING_NOT_ENABLED.to_string()))
}

fn extract_uuid_from_row(row: &PgRow, key: &str) -> Option<Uuid> {
    row.get(key)
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok())
}
