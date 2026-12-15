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

use crate::billing::{BillingError, BillingProvider, SubscriptionPlans};
use crate::pg_billing::{PgBillingStore, PgPayAsYouGoService, INVOICE_LIST_LOCK_NAMESPACE};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::CacheBackend;
use ou_db_pg::{
    CarryForward, CountBy, DatabaseRequestType, DbError, DeleteBy, FindBy, HookContext,
    HookRegistryError, InteractionProps, ModelHooks, OnDelete, OnFind, OnUpdate, PgHookRegistry,
    PgRow, RbacEngine, UpdateBy,
};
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
        }
    }
}

/// Thread-safe cell allowing `OneUptimeEnterprise::register_model_hooks` (called before
/// `init`/`routers`) to bind hooks that receive live runtime config as soon as boot runs.
#[derive(Debug, Default)]
pub struct BillingHookRuntimeCell {
    inner: RwLock<BillingHookRuntime>,
}

impl BillingHookRuntimeCell {
    /// Creates a cell initialized with `runtime`.
    pub fn new(runtime: BillingHookRuntime) -> Self {
        Self {
            inner: RwLock::new(runtime),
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
    registry.register_additional(MONITOR_TABLE, Arc::new(MonitorBillingHooks::new(runtime)))?;
    Ok(())
}

async fn count_via_find(
    hooks: &dyn ModelHooks,
    ctx: HookContext<'_>,
    count_by: CountBy,
) -> Result<CountBy, DbError> {
    if count_by.props.ignore_hooks {
        return Ok(count_by);
    }
    let mut find_by = FindBy::new(count_by.query, count_by.props);
    find_by.narrowed_by = count_by.narrowed_by;
    let read = hooks.on_before_find(ctx, find_by).await?.find_by;
    let mut next = CountBy::new(read.query, read.props);
    next.narrowed_by = read.narrowed_by;
    Ok(next)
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
                return rx.borrow().clone().unwrap_or_else(|| {
                    Err(DbError::Database(
                        "Payment method sync interrupted".to_string(),
                    ))
                });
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
        ctx: HookContext<'_>,
        count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        count_via_find(self, ctx, count_by).await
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
                .refresh_subscription_status(project_id, provider.as_ref(), &runtime.semaphore, now)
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
        ctx: HookContext<'_>,
        count_by: CountBy,
    ) -> Result<CountBy, DbError> {
        count_via_find(self, ctx, count_by).await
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
