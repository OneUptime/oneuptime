//! `BillingPaymentMethod` and `BillingInvoice` billing hooks.

use super::*;

const PAYMENT_METHOD_DELETE_LOCK_NAMESPACE: &str = "billing-payment-method-delete";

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
    #[cfg(any(test, feature = "testkit"))]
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
        let kept = payg
            .keep_payment_method(project_id, !methods.is_empty(), read_started_at)
            .await;
        or_logged(
            kept,
            format_args!("Whether project {project_id} has a payment method could not be written"),
        );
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
        let customer_id = project.customer_id.filter(|s| !s.is_empty());
        if customer_id.is_none() && project.billing_marketplace.is_some() {
            // The marketplace collects, or did until its purchase ended: no card is added yet.
            return Ok(OnFind::new(find_by));
        }
        let customer_id = customer_id.ok_or_else(|| {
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
        let tenant_id = delete_by.props.normalized_tenant_id();
        if let Some(ref tid) = tenant_id {
            lookup_query.insert("projectId".to_string(), Value::String(tid.clone()));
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

        let lock_key = tenant_id.or_else(|| {
            rows.first()
                .and_then(|row| row.get("projectId").and_then(Value::as_str))
                .map(str::to_string)
        });
        let held = match lock_key {
            Some(key) => runtime
                .semaphore
                .lock(LockRequest {
                    namespace: PAYMENT_METHOD_DELETE_LOCK_NAMESPACE.to_string(),
                    key,
                    lock_timeout: Some(Duration::from_millis(30_000)),
                    acquire_timeout: Some(Duration::from_millis(20_000)),
                    ..LockRequest::default()
                })
                .await
                .ok(),
            None => None,
        };

        let result: Result<(), DbError> = async {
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
            Ok(())
        }
        .await;

        if let Some(lock) = held {
            let _ = runtime.semaphore.release(&lock).await;
        }
        result?;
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
            let store = PgBillingStore::new(pool).telling(runtime.notices.clone());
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
                    &runtime.billing_settings,
                    &runtime.semaphore,
                    now,
                )
                .await
                .map_err(billing_to_db_error)?;

            let project = project.ok_or_else(project_not_found)?;
            let customer_id = project.customer_id.filter(|s| !s.is_empty());
            if customer_id.is_none() && project.billing_marketplace.is_some() {
                return Ok(());
            }
            let customer_id = customer_id.ok_or_else(|| {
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
