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
use ou_notifications::slack::SlackClient;
use ou_jobs::{EnqueueJob, PgJobQueue};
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
            marketplace_adapters: Arc::new(CloudMarketplaceAdapters::default()),
            vercel: None,
        }
    }
}

/// What a plan change's notices are sent with on this server ([`PlanChangeNotices`]).
#[derive(Clone)]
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

impl Default for PlanChangeNoticeSettings {
    fn default() -> Self {
        Self {
            mailer: None,
            dashboard_url: String::new(),
            operator_slack_webhook: None,
            slack: SlackClient::default(),
        }
    }
}

/// Never prints the webhook: its address is the channel's credential.
impl fmt::Debug for PlanChangeNoticeSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PlanChangeNoticeSettings")
            .field("has_mailer", &self.mailer.is_some())
            .field("dashboard_url", &self.dashboard_url)
            .field("has_operator_slack_webhook", &self.operator_slack_webhook.is_some())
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

// ============================================================================
// BillingPaymentMethodHooks (#14238)
// ============================================================================

type InFlightOutcome = Option<Result<(), DbError>>;

struct InFlightGuard {
    map: Arc<Mutex<HashMap<Uuid, watch::Receiver<InFlightOutcome>>>>,
    project_id: Uuid,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        self.map.lock().remove(&self.project_id);
    }
}

/// `ModelHooks` for `BillingPaymentMethod` matching Node's `BillingPaymentMethodService`.
pub struct BillingPaymentMethodHooks {
    runtime: Arc<BillingHookRuntimeCell>,
    in_flight: Arc<Mutex<HashMap<Uuid, watch::Receiver<InFlightOutcome>>>>,
    last_subscription_sync_at: Mutex<HashMap<String, i64>>,
}

impl fmt::Debug for BillingPaymentMethodHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BillingPaymentMethodHooks").finish()
    }
}

impl BillingPaymentMethodHooks {
    /// Creates hooks bound to `runtime`.
    pub fn new(runtime: Arc<BillingHookRuntimeCell>) -> Self {
        Self {
            runtime,
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            last_subscription_sync_at: Mutex::new(HashMap::new()),
        }
    }

    /// Clears the per-customer 10-minute subscription pin throttle (for tests).
    pub fn reset_subscription_sync_throttle(&self) {
        self.last_subscription_sync_at.lock().clear();
    }

    async fn sync_payment_methods_single_flight(
        &self,
        store: PgBillingStore,
        runtime: BillingHookRuntime,
        provider: Arc<dyn BillingProvider>,
        project_id: Uuid,
        customer_id: String,
    ) -> Result<(), DbError> {
        let maybe_waiter = {
            let mut guard = self.in_flight.lock();
            if let Some(rx) = guard.get(&project_id) {
                Err(rx.clone())
            } else {
                let (tx, rx) = watch::channel::<InFlightOutcome>(None);
                guard.insert(project_id, rx);
                Ok(tx)
            }
        };

        let tx = match maybe_waiter {
            Ok(tx) => tx,
            Err(mut rx) => {
                let _ = rx.wait_for(|v| v.is_some()).await;
                let interrupted = DbError::Database("Payment method sync interrupted".to_string());
                return rx.borrow().clone().unwrap_or(Err(interrupted));
            }
        };

        let _cleanup = InFlightGuard {
            map: Arc::clone(&self.in_flight),
            project_id,
        };

        let outcome = self
            .run_payment_method_sync(
                &store,
                &runtime,
                provider.as_ref(),
                project_id,
                &customer_id,
            )
            .await;
        let _ = tx.send(Some(outcome.clone()));
        outcome
    }

    async fn run_payment_method_sync(
        &self,
        store: &PgBillingStore,
        runtime: &BillingHookRuntime,
        provider: &dyn BillingProvider,
        project_id: Uuid,
        customer_id: &str,
    ) -> Result<(), DbError> {
        let read_started_at = Utc::now();
        let methods = provider
            .get_payment_methods(customer_id)
            .await
            .map_err(billing_to_db_error)?;

        store
            .replace_payment_methods(project_id, customer_id, &methods)
            .await
            .map_err(sqlx_db_err)?;

        let has_default = methods.iter().any(|m| m.is_default);
        if has_default {
            let now_ms = Utc::now().timestamp_millis();
            let should_sync = {
                let mut map = self.last_subscription_sync_at.lock();
                let last = map.get(customer_id).copied().unwrap_or(0);
                if now_ms.saturating_sub(last) >= SUBSCRIPTION_PIN_SYNC_THROTTLE_MS {
                    map.insert(customer_id.to_string(), now_ms);
                    true
                } else {
                    false
                }
            };
            if should_sync {
                if let Err(err) = provider
                    .sync_subscription_payment_methods_with_customer_default(customer_id)
                    .await
                {
                    tracing::error!("Best-effort subscription pin sync failed for {project_id}/{customer_id}: {err}");
                }
            }
        }

        let payg = PgPayAsYouGoService::new(
            Arc::new(store.clone()),
            runtime.cache.clone(),
            runtime.plans.clone(),
        );
        let _ = payg
            .keep_payment_method(project_id, !methods.is_empty(), read_started_at)
            .await;
        payg.invalidate(project_id).await;
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for BillingPaymentMethodHooks {
    async fn on_before_find(
        &self,
        ctx: HookContext<'_>,
        find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let project_id = require_tenant_id(&find_by.props)?;
        assert_caller_may_read_table(ctx, &find_by.props, project_id)?;

        let runtime = self.runtime.get();
        let pool = require_pool(&runtime)?;
        let store = PgBillingStore::new(pool);
        let project = store
            .get_project_billing(project_id)
            .await
            .map_err(sqlx_db_err)?
            .ok_or_else(project_not_found)?;
        let customer_id = project
            .customer_id
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                DbError::BadData("Payment provider customer id not found.".to_string())
            })?;

        let provider = require_enabled_provider(&runtime)?;

        self.sync_payment_methods_single_flight(store, runtime, provider, project_id, customer_id)
            .await?;

        Ok(OnFind::new(find_by))
    }

    async fn on_before_count(
        &self,
        _ctx: HookContext<'_>,
        count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        Ok(count_by)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let runtime = self.runtime.get();
        let provider = require_enabled_provider(&runtime)?;

        let mut lookup_query = delete_by.query.clone();
        if let Some(tid) = delete_by.props.normalized_tenant_id() {
            lookup_query.insert("projectId".to_string(), Value::String(tid));
        }
        let mut root_props = InteractionProps::root();
        root_props.ignore_hooks = true;
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                lookup_query,
                None,
                None,
                delete_by.skip,
                delete_by.limit,
                &root_props,
                false,
            )
            .await?
            .rows;

        for row in rows {
            let customer_id = row
                .get("paymentProviderCustomerId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            let pm_id = row
                .get("paymentProviderPaymentMethodId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty());
            if let (Some(cid), Some(pid)) = (customer_id, pm_id) {
                provider
                    .delete_payment_method(cid, pid)
                    .await
                    .map_err(billing_to_db_error)?;
            }
        }
        Ok(OnDelete::new(delete_by))
    }
}

// ============================================================================
// BillingInvoiceHooks (#14238)
// ============================================================================

/// `ModelHooks` for `BillingInvoice` matching Node's `BillingInvoiceService`.
pub struct BillingInvoiceHooks {
    runtime: Arc<BillingHookRuntimeCell>,
}

impl fmt::Debug for BillingInvoiceHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BillingInvoiceHooks").finish()
    }
}

impl BillingInvoiceHooks {
    /// Creates hooks bound to `runtime`.
    pub fn new(runtime: Arc<BillingHookRuntimeCell>) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl ModelHooks for BillingInvoiceHooks {
    async fn on_before_find(
        &self,
        ctx: HookContext<'_>,
        find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let project_id = require_tenant_id(&find_by.props)?;
        assert_caller_may_read_table(ctx, &find_by.props, project_id)?;

        let runtime = self.runtime.get();
        if PgBillingStore::was_invoice_list_read_recently(runtime.cache.as_deref(), project_id)
            .await
        {
            return Ok(OnFind::new(find_by));
        }

        let lock_req = LockRequest {
            namespace: INVOICE_LIST_LOCK_NAMESPACE.to_string(),
            key: project_id.to_string(),
            lock_timeout: Some(Duration::from_millis(30_000)),
            acquire_timeout: Some(Duration::from_millis(20_000)),
            ..LockRequest::default()
        };
        let held = runtime.semaphore.lock(lock_req).await.ok();

        let result: Result<(), DbError> = async {
            if held.is_some()
                && PgBillingStore::was_invoice_list_read_recently(
                    runtime.cache.as_deref(),
                    project_id,
                )
                .await
            {
                return Ok(());
            }

            let pool = require_pool(&runtime)?;
            let store = PgBillingStore::new(pool);
            let project = store
                .get_project_billing(project_id)
                .await
                .map_err(sqlx_db_err)?;

            let provider = require_enabled_provider(&runtime)?;
            let now = Utc::now();

            store
                .refresh_subscription_status_with_plans(
                    project_id,
                    provider.as_ref(),
                    &runtime.plans,
                    &BillingSettings::default(),
                    &runtime.semaphore,
                    now,
                )
                .await
                .map_err(billing_to_db_error)?;

            let project = project.ok_or_else(project_not_found)?;
            let customer_id = project
                .customer_id
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    DbError::BadData("Payment provider customer id not found.".to_string())
                })?;

            let invoices = provider
                .get_invoices(&customer_id)
                .await
                .map_err(billing_to_db_error)?;
            store
                .keep_invoices(project_id, &invoices)
                .await
                .map_err(sqlx_db_err)?;

            PgBillingStore::remember_invoice_list_read(runtime.cache.as_deref(), project_id, now)
                .await;
            Ok(())
        }
        .await;

        if let Some(lock) = held {
            let _ = runtime.semaphore.release(&lock).await;
        }
        result?;
        Ok(OnFind::new(find_by))
    }

    async fn on_before_count(
        &self,
        _ctx: HookContext<'_>,
        count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        Ok(count_by)
    }
}

// ============================================================================
// TeamMember & Monitor Job-Enqueuing Hooks (#14240)
// ============================================================================

async fn enqueue_billing_job(
    pool: &sqlx::PgPool,
    job_name: &str,
    project_id: Uuid,
    dedup_prefix: &str,
    delay_secs: u64,
) {
    let queue = PgJobQueue::new(pool.clone());
    let now = Utc::now();
    let due_at = now + ChronoDuration::seconds(delay_secs as i64);
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": job_name,
            "isScheduledRun": false,
            "dueAt": due_at.to_rfc3339(),
            "data": { "projectId": project_id.to_string() },
        }),
    );
    job.delay = Duration::from_secs(delay_secs);
    job.max_attempts = 3;
    job.idempotency_key = Some(format!("{dedup_prefix}-{project_id}"));
    if let Err(err) = queue.enqueue(&job).await {
        tracing::warn!("Failed to enqueue billing job {job_name} for {project_id}: {err}");
    }
}

async fn find_affected_project_ids(
    ctx: HookContext<'_>,
    query: &serde_json::Map<String, Value>,
    props: &InteractionProps,
    skip: u64,
    limit: u32,
) -> Vec<Uuid> {
    let mut lookup_query = query.clone();
    if let Some(tid) = props.normalized_tenant_id() {
        lookup_query.insert("projectId".to_string(), Value::String(tid));
    }
    let mut root_props = InteractionProps::root();
    root_props.ignore_hooks = true;
    let Ok(found) = ctx
        .service
        .find_by(
            ctx.table,
            lookup_query,
            None,
            None,
            skip,
            limit,
            &root_props,
            false,
        )
        .await
    else {
        return Vec::new();
    };
    let ids: HashSet<Uuid> = found
        .rows
        .iter()
        .filter_map(|row| extract_uuid_from_row(row, "projectId"))
        .collect();
    ids.into_iter().collect()
}

/// Enqueues `TeamMember:SyncSubscriptionSeats` whenever team memberships are created or deleted.
pub struct TeamMemberBillingHooks {
    runtime: Arc<BillingHookRuntimeCell>,
}

impl fmt::Debug for TeamMemberBillingHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TeamMemberBillingHooks").finish()
    }
}

impl TeamMemberBillingHooks {
    /// Creates hooks bound to `runtime`.
    pub fn new(runtime: Arc<BillingHookRuntimeCell>) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl ModelHooks for TeamMemberBillingHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut ou_db_pg::OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let runtime = self.runtime.get();
        if runtime.is_billing_enabled {
            if let (Some(pool), Some(pid)) = (
                runtime.pool.as_ref(),
                extract_uuid_from_row(&created, "projectId"),
            ) {
                enqueue_billing_job(
                    pool,
                    TEAM_MEMBER_SEAT_SYNC_JOB,
                    pid,
                    "team-member-seat-sync",
                    TEAM_MEMBER_SEAT_SYNC_DELAY_SECS,
                )
                .await;
            }
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled {
            return Ok(OnDelete::new(delete_by));
        }
        let pids = find_affected_project_ids(
            ctx,
            &delete_by.query,
            &delete_by.props,
            delete_by.skip,
            delete_by.limit,
        )
        .await;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(pids),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let runtime = self.runtime.get();
        if let (Some(pool), Some(pids)) = (
            runtime.pool.as_ref(),
            on_delete.carry_forward.take::<Vec<Uuid>>(),
        ) {
            for pid in pids {
                enqueue_billing_job(
                    pool,
                    TEAM_MEMBER_SEAT_SYNC_JOB,
                    pid,
                    "team-member-seat-sync",
                    TEAM_MEMBER_SEAT_SYNC_DELAY_SECS,
                )
                .await;
            }
        }
        Ok(())
    }
}

/// Enqueues `ActiveMonitoring:ReportUsage` whenever monitors are created, deleted,
/// archived/unarchived, or have active monitoring toggled.
pub struct MonitorBillingHooks {
    runtime: Arc<BillingHookRuntimeCell>,
}

impl fmt::Debug for MonitorBillingHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonitorBillingHooks").finish()
    }
}

impl MonitorBillingHooks {
    /// Creates hooks bound to `runtime`.
    pub fn new(runtime: Arc<BillingHookRuntimeCell>) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl ModelHooks for MonitorBillingHooks {
    /// Enforces OneUptime Cloud Free/reseller active monitor limits and PAYG card check
    /// on create (`MonitorService.onBeforeCreate`, `#14483` Finding 3).
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled || create_by.props.ignore_hooks {
            return Ok(OnCreate::new(create_by));
        }
        let monitor_type = create_by
            .data
            .get("monitorType")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if monitor_type == "Manual" {
            return Ok(OnCreate::new(create_by));
        }
        if let (Some(pool), Some(project_id)) =
            (runtime.pool.as_ref(), resolve_create_project_id(&create_by))
        {
            enforce_payg_required(&runtime, pool, project_id).await?;
            let (plan_name, is_unpaid, active_monitors_limit) =
                load_project_plan_state(pool, &runtime.plans, project_id).await?;
            if is_unpaid {
                return Err(DbError::BadData(
                    "Your subscription is unpaid. Please update your payment method and pay all the outstanding invoices to add more monitors.".to_string(),
                ));
            }
            if let Some(limit) = ActiveMonitorPlanLimit::resolve(
                active_monitors_limit.map(i64::from),
                plan_name.as_deref() == Some("Free"),
            ) {
                let store = PgBillingStore::new(pool.clone());
                let count = store
                    .count_active_monitors(project_id)
                    .await
                    .map_err(sqlx_db_err)?;
                if let Some(refusal) =
                    active_monitor_limit_refusal_message(limit, count as usize, 1)
                {
                    return Err(DbError::BadData(refusal));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut ou_db_pg::OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let runtime = self.runtime.get();
        if runtime.is_billing_enabled {
            if let (Some(pool), Some(pid)) = (
                runtime.pool.as_ref(),
                extract_uuid_from_row(&created, "projectId"),
            ) {
                enqueue_billing_job(
                    pool,
                    ACTIVE_MONITOR_USAGE_REPORT_JOB,
                    pid,
                    "active-monitor-usage",
                    ACTIVE_MONITOR_USAGE_REPORT_DELAY_SECS,
                )
                .await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let runtime = self.runtime.get();
        let affects_active_count = update_by.data.contains_key("disableActiveMonitoring")
            || update_by.data.contains_key("isArchived");
        if !runtime.is_billing_enabled || !affects_active_count {
            return Ok(OnUpdate::new(update_by));
        }
        let pids = find_affected_project_ids(
            ctx,
            &update_by.query,
            &update_by.props,
            update_by.skip,
            update_by.limit,
        )
        .await;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(pids),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let runtime = self.runtime.get();
        if let (Some(pool), Some(pids)) = (
            runtime.pool.as_ref(),
            on_update.carry_forward.take::<Vec<Uuid>>(),
        ) {
            for pid in pids {
                enqueue_billing_job(
                    pool,
                    ACTIVE_MONITOR_USAGE_REPORT_JOB,
                    pid,
                    "active-monitor-usage",
                    ACTIVE_MONITOR_USAGE_REPORT_DELAY_SECS,
                )
                .await;
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled {
            return Ok(OnDelete::new(delete_by));
        }
        let pids = find_affected_project_ids(
            ctx,
            &delete_by.query,
            &delete_by.props,
            delete_by.skip,
            delete_by.limit,
        )
        .await;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(pids),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let runtime = self.runtime.get();
        if let (Some(pool), Some(pids)) = (
            runtime.pool.as_ref(),
            on_delete.carry_forward.take::<Vec<Uuid>>(),
        ) {
            for pid in pids {
                enqueue_billing_job(
                    pool,
                    ACTIVE_MONITOR_USAGE_REPORT_JOB,
                    pid,
                    "active-monitor-usage",
                    ACTIVE_MONITOR_USAGE_REPORT_DELAY_SECS,
                )
                .await;
            }
        }
        Ok(())
    }
}

// ============================================================================
// Project, StatusPage, StatusPageSubscriber & TelemetryIngestionKey Billing Hooks
// (#14483 Findings 1, 3, 6; #14484 Finding 8)
// ============================================================================

fn resolve_create_project_id(create_by: &CreateBy) -> Option<Uuid> {
    create_by
        .props
        .normalized_tenant_id()
        .and_then(|s| Uuid::parse_str(&s).ok())
        .or_else(|| extract_uuid_from_row(&create_by.data, "projectId"))
}

async fn enforce_payg_required(
    runtime: &BillingHookRuntime,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(), DbError> {
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let payg = PgPayAsYouGoService::new(store, runtime.cache.clone(), runtime.plans.clone());
    let authorized = payg
        .authorize_usage_now(
            project_id,
            runtime.is_billing_enabled,
            runtime.provider.as_deref(),
            Utc::now(),
        )
        .await
        .map_err(DbError::Database)?;
    if authorized.is_none() {
        return Err(DbError::PaymentRequired(
            crate::billing::NO_PAYMENT_METHODS_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

async fn load_project_plan_state(
    pool: &PgPool,
    plans: &SubscriptionPlans,
    project_id: Uuid,
) -> Result<(Option<String>, bool, Option<i32>), DbError> {
    type PlanStateRow = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
    );
    let row: Option<PlanStateRow> = sqlx::query_as(
        r#"SELECT "paymentProviderPlanId", "planName",
                  "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
                  "activeMonitorsLimit"
           FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(sqlx_db_err)?;
    let Some((plan_id, plan_name, sub_status, metered_status, monitors_limit)) = row else {
        return Ok((None, false, None));
    };
    let resolved_name = plan_id
        .as_deref()
        .and_then(|id| plans.by_id(id).map(|p| p.name().to_string()))
        .or(plan_name);
    let is_unpaid = sub_status
        .as_deref()
        .is_some_and(ou_billing::SubscriptionPlan::is_unpaid)
        || metered_status
            .as_deref()
            .is_some_and(ou_billing::SubscriptionPlan::is_unpaid);
    Ok((resolved_name, is_unpaid, monitors_limit))
}

#[derive(Debug, Clone)]
struct PromoCodeCreateCarry {
    promo_code: String,
    reseller_id: Option<Uuid>,
    reseller_plan_id: Option<Uuid>,
    reseller_license_id: Option<String>,
}

#[derive(Debug, Clone)]
struct DeletedProjectRowCarry {
    id: Uuid,
    name: String,
    slug: Option<String>,
    plan_name: Option<String>,
    plan_id: Option<String>,
    customer_id: Option<String>,
    subscription_id: Option<String>,
    subscription_status: Option<String>,
    subscription_seats: Option<i32>,
    created_by_user_id: Option<Uuid>,
    created_owner_name: Option<String>,
    created_owner_email: Option<String>,
}

/// A marketplace bills a project's usage by the hour, after the hour: what a project it bills
/// used since the last hourly report, and the balance top-ups bought since, are written down
/// now, while the project is still there to be priced, and sent once the delete has moved on
/// (`ProjectBillingHooks.beforeProjectsDelete`). A project billed by card has nothing to report.
async fn bill_last_usage(runtime: &BillingHookRuntime, pool: &PgPool, project_id: Uuid) {
    let billed_by: Option<Option<String>> = sqlx::query_scalar(
        r#"SELECT "billingMarketplace" FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .unwrap_or_default();
    if billed_by.flatten().is_none() {
        return;
    }
    let local: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let cache = runtime.cache.clone().unwrap_or(local);
    let billing = CloudMarketplaceBilling {
        pool,
        adapters: &runtime.marketplace_adapters,
        plans: &runtime.plans,
        semaphore: &runtime.semaphore,
        cache: cache.as_ref(),
    };
    let Some(purchase) = billing.write_final_report_of_project(project_id).await else {
        return;
    };
    let runtime = runtime.clone();
    let pool = pool.clone();
    // Not awaited: the delete goes on while the marketplace answers.
    tokio::spawn(async move {
        let billing = CloudMarketplaceBilling {
            pool: &pool,
            adapters: &runtime.marketplace_adapters,
            plans: &runtime.plans,
            semaphore: &runtime.semaphore,
            cache: cache.as_ref(),
        };
        billing.send_waiting_reports(&purchase).await;
    });
}

/// What bills Vercel's resources, as the hooks call it: the runtime's marketplaces, plans,
/// locks and cache (`local` when it has none), and Vercel's API.
fn vercel_billing<'a>(
    runtime: &'a BillingHookRuntime,
    vercel: &'a VercelHookAccess,
    pool: &'a PgPool,
    local: &'a LocalCacheBackend,
) -> VercelBilling<'a> {
    VercelBilling {
        marketplace: CloudMarketplaceBilling {
            pool,
            adapters: &runtime.marketplace_adapters,
            plans: &runtime.plans,
            semaphore: &runtime.semaphore,
            cache: runtime.cache.as_deref().unwrap_or(local),
        },
        api: &vercel.api,
        encryption_secret: &vercel.encryption_secret,
        previous_encryption_secret: vercel.previous_encryption_secret.as_deref(),
    }
}

/// Deletes the Vercel resource whose project was just deleted
/// (`VercelMarketplaceResources.onProjectDeleted`). Never fails the delete: what goes wrong is
/// logged.
async fn delete_vercel_resource(
    runtime: &BillingHookRuntime,
    vercel: &VercelHookAccess,
    pool: &PgPool,
    project_id: Uuid,
) {
    let local = LocalCacheBackend::new(64);
    let billing = vercel_billing(runtime, vercel, pool, &local);
    if let Err(err) = billing.on_project_deleted(project_id).await {
        tracing::error!(
            "The Vercel resource of deleted project {project_id} could not be ended: {err}"
        );
    }
}

/// What a project's plan change in OneUptime does here: what every plan change tells people
/// ([`PlanChangeNotices`]), and for a marketplace-billed project
/// (`ProjectBillingHooks.afterMarketplacePlanChange`) on Vercel the plan is the resource's
/// billing plan, which the team sees in its Vercel dashboard, and it follows. The other
/// marketplaces bill the new plan's per-user price from the next hourly usage report on, and
/// need telling nothing. Asked only with billing on, as Node's `ProjectService` asked.
#[derive(Debug)]
pub struct MarketplacePlanChanges {
    runtime: Arc<BillingHookRuntimeCell>,
}

impl MarketplacePlanChanges {
    /// The plan changes of the projects `runtime` bills.
    pub fn new(runtime: Arc<BillingHookRuntimeCell>) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl CoreProjectBillingHooks for MarketplacePlanChanges {
    async fn after_plan_change(&self, change: &PlanChanged) {
        let runtime = self.runtime.get();
        let (true, Some(pool)) = (runtime.is_billing_enabled, runtime.pool.as_ref()) else {
            return;
        };
        let settings = self.runtime.plan_change_notices();
        PlanChangeNotices {
            pool,
            plans: &runtime.plans,
            mailer: settings.mailer.as_deref(),
            dashboard_url: &settings.dashboard_url,
            cache: runtime.cache.clone(),
            operator_slack_webhook: settings.operator_slack_webhook.as_deref(),
            slack: &settings.slack,
        }
        .after_plan_change(change)
        .await;
    }

    async fn after_marketplace_plan_change(
        &self,
        project_id: Uuid,
        billing_marketplace: &str,
        payment_provider_plan_id: &str,
    ) {
        if billing_marketplace != CloudMarketplaceKind::Vercel.as_db_str() {
            return;
        }
        let runtime = self.runtime.get();
        let (true, Some(pool), Some(vercel)) = (
            runtime.is_billing_enabled,
            runtime.pool.as_ref(),
            runtime.vercel.as_deref(),
        ) else {
            return;
        };
        let local = LocalCacheBackend::new(64);
        let billing = vercel_billing(&runtime, vercel, pool, &local);
        if let Err(err) = billing
            .on_plan_changed(project_id, payment_provider_plan_id)
            .await
        {
            tracing::error!(
                "The Vercel resource of project {project_id} could not be moved to its new plan: {err}"
            );
        }
    }
}

/// Enterprise `ModelHooks` layered onto `Project`:
/// - `on_before_create` / `on_create_success`: validates & redeems `"PromoCode"` table entries
///   and applies reseller limits (`#14483` #1).
/// - `on_update_success`: syncs `businessDetails`, `businessDetailsCountry`,
///   `financeAccountingEmail`, `sendInvoicesByEmail` to Stripe (`#14484` #8).
/// - `on_before_delete` / `on_delete_success`: records deleted projects into `"DeletedProject"`
///   (`#14483` #6).
pub struct ProjectBillingHooks {
    runtime: Arc<BillingHookRuntimeCell>,
}

impl fmt::Debug for ProjectBillingHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProjectBillingHooks").finish()
    }
}

impl ProjectBillingHooks {
    /// Creates hooks bound to `runtime`.
    pub fn new(runtime: Arc<BillingHookRuntimeCell>) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl ModelHooks for ProjectBillingHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled || create_by.props.is_root || create_by.props.ignore_hooks {
            return Ok(OnCreate::new(create_by));
        }
        let promo_code = create_by
            .data
            .get("paymentProviderPromoCode")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let (Some(pool), Some(code)) = (runtime.pool.as_ref(), promo_code) else {
            return Ok(OnCreate::new(create_by));
        };

        type PromoRow = (
            bool,
            Option<String>,
            Option<String>,
            Option<Uuid>,
            Option<Uuid>,
            Option<String>,
            Option<i32>,
            Option<i32>,
        );
        let promo: Option<PromoRow> = sqlx::query_as(
            r#"SELECT pc."isPromoCodeUsed", pc."userEmail", pc."planType",
                      pc."resellerId", pc."resellerPlanId", pc."resellerLicenseId",
                      rp."monitorLimit", rp."teamMemberLimit"
               FROM "PromoCode" pc
               LEFT JOIN "ResellerPlan" rp ON rp._id = pc."resellerPlanId" AND rp."deletedAt" IS NULL
               WHERE pc."promoCodeId" = $1 AND pc."deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(&code)
        .fetch_optional(pool)
        .await
        .map_err(sqlx_db_err)?;

        let Some((
            is_used,
            promo_email,
            promo_plan_type,
            reseller_id,
            reseller_plan_id,
            reseller_license_id,
            monitor_limit,
            seat_limit,
        )) = promo
        else {
            return Ok(OnCreate::with_carry_forward(
                create_by,
                CarryForward::new(PromoCodeCreateCarry {
                    promo_code: code,
                    reseller_id: None,
                    reseller_plan_id: None,
                    reseller_license_id: None,
                }),
            ));
        };

        if let Some(expected_email) = promo_email
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let creator_email: Option<String> = match create_by
                .props
                .user_id
                .as_deref()
                .and_then(|s| Uuid::parse_str(s).ok())
            {
                Some(uid) => sqlx::query_scalar(
                    r#"SELECT email FROM "User" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
                )
                .bind(uid)
                .fetch_optional(pool)
                .await
                .map_err(sqlx_db_err)?,
                None => None,
            };
            if creator_email
                .as_deref()
                .map(str::trim)
                .is_none_or(|e| !e.eq_ignore_ascii_case(expected_email))
            {
                return Err(DbError::BadData(
                    "This promo code belongs to another account. Leave Promo Code empty to create the project without it.".to_string(),
                ));
            }
        }
        if is_used {
            return Err(DbError::BadData(
                "This promo code has already been used. Leave Promo Code empty to create the project without it.".to_string(),
            ));
        }
        let requested_plan_name = create_by
            .data
            .get("paymentProviderPlanId")
            .and_then(Value::as_str)
            .and_then(|pid| runtime.plans.by_id(pid).map(|p| p.name().to_string()));
        if let Some(expected_plan) = promo_plan_type
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if requested_plan_name.as_deref() != Some(expected_plan) {
                return Err(DbError::BadData(format!(
                    "Promocode is not valid for this plan. Please select the {expected_plan} plan."
                )));
            }
        }
        if let Some(ml) = monitor_limit.filter(|&v| v > 0) {
            create_by
                .data
                .insert("activeMonitorsLimit".to_string(), json!(ml));
        }
        if let Some(sl) = seat_limit.filter(|&v| v > 0) {
            create_by.data.insert("seatLimit".to_string(), json!(sl));
        }
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(PromoCodeCreateCarry {
                promo_code: code,
                reseller_id,
                reseller_plan_id,
                reseller_license_id,
            }),
        ))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let runtime = self.runtime.get();
        if let (Some(pool), Some(pid), Some(carry)) = (
            runtime.pool.as_ref(),
            extract_uuid_from_row(&created, "_id"),
            on_create.carry_forward.take::<PromoCodeCreateCarry>(),
        ) {
            let store = PgBillingStore::new(pool.clone());
            let _ = store
                .redeem_promo_code(&carry.promo_code, pid, Utc::now())
                .await;
            if carry.reseller_id.is_some()
                || carry.reseller_plan_id.is_some()
                || carry.reseller_license_id.is_some()
            {
                let _ = sqlx::query(
                    r#"UPDATE "Project"
                       SET "resellerId" = COALESCE($2, "resellerId"),
                           "resellerPlanId" = COALESCE($3, "resellerPlanId"),
                           "resellerLicenseId" = COALESCE($4, "resellerLicenseId"),
                           "updatedAt" = NOW()
                       WHERE _id = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(carry.reseller_id)
                .bind(carry.reseller_plan_id)
                .bind(carry.reseller_license_id.as_deref())
                .execute(pool)
                .await;
            }
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let runtime = self.runtime.get();
        let touches_invoice_details = on_update.update_by.data.contains_key("businessDetails")
            || on_update
                .update_by
                .data
                .contains_key("businessDetailsCountry")
            || on_update
                .update_by
                .data
                .contains_key("financeAccountingEmail")
            || on_update.update_by.data.contains_key("sendInvoicesByEmail");
        if !runtime.is_billing_enabled || !touches_invoice_details {
            return Ok(());
        }
        let (Some(pool), Some(provider)) = (runtime.pool.as_ref(), runtime.provider.as_ref())
        else {
            return Ok(());
        };
        for &pid in updated_ids {
            type InvoiceDetailsRow = (
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<bool>,
            );
            let row: Option<InvoiceDetailsRow> = sqlx::query_as(
                r#"SELECT "paymentProviderCustomerId", "businessDetails",
                          "businessDetailsCountry", "financeAccountingEmail",
                          "sendInvoicesByEmail"
                   FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .map_err(sqlx_db_err)?;
            if let Some((Some(cid), details, country, finance, send_email)) = row {
                if !cid.trim().is_empty() {
                    if let Err(err) = provider
                        .update_customer_business_details(CustomerBusinessDetails {
                            customer_id: &cid,
                            business_details: details.as_deref().unwrap_or_default(),
                            country_code: country.as_deref(),
                            finance_accounting_email: finance.as_deref(),
                            send_invoices_by_email: send_email,
                        })
                        .await
                    {
                        tracing::error!(project_id = %pid, %err, "Failed to sync invoice details to Stripe");
                    }
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let runtime = self.runtime.get();
        let Some(pool) = runtime.pool.as_ref() else {
            return Ok(OnDelete::new(delete_by));
        };
        let mut root_props = InteractionProps::root();
        root_props.ignore_hooks = true;
        let Ok(found) = ctx
            .service
            .find_by(
                ctx.table,
                delete_by.query.clone(),
                None,
                None,
                delete_by.skip,
                delete_by.limit,
                &root_props,
                false,
            )
            .await
        else {
            return Ok(OnDelete::new(delete_by));
        };
        let mut snaps = Vec::new();
        for row in found.rows {
            let Some(id) = extract_uuid_from_row(&row, "_id") else {
                continue;
            };
            if runtime.is_billing_enabled {
                bill_last_usage(&runtime, pool, id).await;
            }
            type SnapRow = (
                String,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<String>,
                Option<i32>,
                Option<Uuid>,
                Option<String>,
                Option<String>,
            );
            if let Ok(Some(r)) = sqlx::query_as::<_, SnapRow>(
                r#"SELECT name, slug, "planName", "paymentProviderPlanId",
                          "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                          "paymentProviderSubscriptionStatus", "paymentProviderSubscriptionSeats",
                          "createdByUserId", "createdOwnerName", "createdOwnerEmail"
                   FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await
            {
                snaps.push(DeletedProjectRowCarry {
                    id,
                    name: r.0,
                    slug: r.1,
                    plan_name: r.2,
                    plan_id: r.3,
                    customer_id: r.4,
                    subscription_id: r.5,
                    subscription_status: r.6,
                    subscription_seats: r.7,
                    created_by_user_id: r.8,
                    created_owner_name: r.9,
                    created_owner_email: r.10,
                });
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(snaps),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let runtime = self.runtime.get();
        // Every deleted project's marketplace purchase stops being reported against it: its
        // last usage was billed before the delete. The purchase is the buyer's, on the
        // marketplace: cancelled there, or linked to another project from its link
        // (`MarketplacePurchases.unlinkProject`).
        if let (true, Some(pool)) = (runtime.is_billing_enabled, runtime.pool.as_ref()) {
            // A Vercel resource IS its project: deleting the project deletes the resource on
            // Vercel too, before its purchase is unlinked.
            if let Some(vercel) = runtime.vercel.as_deref() {
                for &project_id in deleted_ids {
                    delete_vercel_resource(&runtime, vercel, pool, project_id).await;
                }
            }
            let store = PgMarketplaceStore::new(pool.clone());
            for &project_id in deleted_ids {
                if let Err(err) = store.unlink_project_subscription(project_id).await {
                    tracing::error!("The marketplace purchase of deleted project {project_id} could not be unlinked from it: {err}");
                }
            }
        }
        let (Some(pool), Some(snaps)) = (
            runtime.pool.as_ref(),
            on_delete
                .carry_forward
                .take::<Vec<DeletedProjectRowCarry>>(),
        ) else {
            return Ok(());
        };
        let deleted_by = on_delete
            .delete_by
            .props
            .user_id
            .as_deref()
            .and_then(|s| Uuid::parse_str(s).ok());
        for snap in snaps {
            if !deleted_ids.contains(&snap.id) {
                continue;
            }
            let _ = sqlx::query(
                r#"INSERT INTO "DeletedProject" (
                       _id, version, "projectId", "projectName", "projectSlug",
                       "projectDeletedAt", "projectDeletedByUserId",
                       "projectCreatedByUserId", "projectCreatedByUserName", "projectCreatedByUserEmail",
                       "planName", "paymentProviderPlanId", "paymentProviderCustomerId",
                       "paymentProviderSubscriptionId", "paymentProviderSubscriptionStatus",
                       "paymentProviderSubscriptionSeats"
                   )
                   VALUES ($1, 1, $2, $3, $4, NOW(), $5, $6, $7, $8, $9, $10, $11, $12, $13, $14)"#,
            )
            .bind(Uuid::new_v4())
            .bind(snap.id)
            .bind(&snap.name)
            .bind(snap.slug.as_deref())
            .bind(deleted_by)
            .bind(snap.created_by_user_id)
            .bind(snap.created_owner_name.as_deref())
            .bind(snap.created_owner_email.as_deref())
            .bind(snap.plan_name.as_deref())
            .bind(snap.plan_id.as_deref())
            .bind(snap.customer_id.as_deref())
            .bind(snap.subscription_id.as_deref())
            .bind(snap.subscription_status.as_deref())
            .bind(snap.subscription_seats)
            .execute(pool)
            .await;
        }
        Ok(())
    }
}

/// Enforces the Free plan status page cap (`ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN`, `1` by
/// default) and unpaid refusal (`StatusPageService.onBeforeCreate`, `#14483` Finding 3).
pub struct StatusPageBillingHooks {
    runtime: Arc<BillingHookRuntimeCell>,
}

impl fmt::Debug for StatusPageBillingHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatusPageBillingHooks").finish()
    }
}

impl StatusPageBillingHooks {
    /// Creates hooks bound to `runtime`.
    pub fn new(runtime: Arc<BillingHookRuntimeCell>) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl ModelHooks for StatusPageBillingHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled || create_by.props.ignore_hooks {
            return Ok(OnCreate::new(create_by));
        }
        if let (Some(pool), Some(project_id)) =
            (runtime.pool.as_ref(), resolve_create_project_id(&create_by))
        {
            let (plan_name, is_unpaid, _) =
                load_project_plan_state(pool, &runtime.plans, project_id).await?;
            if is_unpaid {
                return Err(DbError::BadData(
                    "Your subscription is unpaid. Please update your payment method and pay all the outstanding invoices to add more status pages.".to_string(),
                ));
            }
            if plan_name.as_deref() == Some("Free") {
                let count: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(*) FROM "StatusPage" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .fetch_one(pool)
                .await
                .map_err(sqlx_db_err)?;
                if u64::try_from(count.max(0)).unwrap_or(0)
                    >= self.runtime.free_plan_limits().status_pages
                {
                    return Err(DbError::BadData(
                        "You have reached the maximum allowed status page limit for the free plan. Please upgrade your plan to add more status pages.".to_string(),
                    ));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

/// Enforces the Free plan subscriber cap (`ALLOWED_SUBSCRIBERS_COUNT_IN_FREE_PLAN`, `100` by
/// default) and unpaid refusal (`StatusPageSubscriberService`, `#14483` Finding 3).
pub struct StatusPageSubscriberBillingHooks {
    runtime: Arc<BillingHookRuntimeCell>,
}

impl fmt::Debug for StatusPageSubscriberBillingHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StatusPageSubscriberBillingHooks").finish()
    }
}

impl StatusPageSubscriberBillingHooks {
    /// Creates hooks bound to `runtime`.
    pub fn new(runtime: Arc<BillingHookRuntimeCell>) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl ModelHooks for StatusPageSubscriberBillingHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled || create_by.props.ignore_hooks {
            return Ok(OnCreate::new(create_by));
        }
        if let (Some(pool), Some(project_id)) =
            (runtime.pool.as_ref(), resolve_create_project_id(&create_by))
        {
            let (plan_name, is_unpaid, _) =
                load_project_plan_state(pool, &runtime.plans, project_id).await?;
            if is_unpaid {
                return Err(DbError::BadData(
                    "Your subscription is unpaid. Please update your payment method and to add subscribers.".to_string(),
                ));
            }
            if plan_name.as_deref() == Some("Free") {
                let count: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(*) FROM "StatusPageSubscriber" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .fetch_one(pool)
                .await
                .map_err(sqlx_db_err)?;
                if u64::try_from(count.max(0)).unwrap_or(0)
                    >= self.runtime.free_plan_limits().subscribers
                {
                    return Err(DbError::BadData(
                        "You have reached the maximum allowed subscriber limit for the free plan. Please upgrade your plan to add more subscribers.".to_string(),
                    ));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }
}

/// Enforces PAYG payment method check on `TelemetryIngestionKey` create
/// (`TelemetryIngestionKeyService.onBeforeCreate`, `#14483` Finding 3).
pub struct TelemetryIngestionKeyBillingHooks {
    runtime: Arc<BillingHookRuntimeCell>,
}

impl fmt::Debug for TelemetryIngestionKeyBillingHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelemetryIngestionKeyBillingHooks").finish()
    }
}

impl TelemetryIngestionKeyBillingHooks {
    /// Creates hooks bound to `runtime`.
    pub fn new(runtime: Arc<BillingHookRuntimeCell>) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl ModelHooks for TelemetryIngestionKeyBillingHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled || create_by.props.ignore_hooks {
            return Ok(OnCreate::new(create_by));
        }
        if let (Some(pool), Some(project_id)) =
            (runtime.pool.as_ref(), resolve_create_project_id(&create_by))
        {
            enforce_payg_required(&runtime, pool, project_id).await?;
        }
        Ok(OnCreate::new(create_by))
    }
}
