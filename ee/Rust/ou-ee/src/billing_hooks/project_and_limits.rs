//! `Project`, `StatusPage`, `StatusPageSubscriber`, and `TelemetryIngestionKey` billing hooks.

use super::deleted_project::{keep, read_of_the_project, record_of};
use super::*;

// ============================================================================
// Project, StatusPage, StatusPageSubscriber & TelemetryIngestionKey Billing Hooks
// (#14483 Findings 1, 3, 6; #14484 Finding 8)
// ============================================================================

pub(super) fn resolve_create_project_id(create_by: &CreateBy) -> Option<Uuid> {
    create_by
        .props
        .normalized_tenant_id()
        .and_then(|s| Uuid::parse_str(&s).ok())
        .or_else(|| extract_uuid_from_row(&create_by.data, "projectId"))
}

pub(super) async fn enforce_payg_required(
    runtime: &BillingHookRuntime,
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(), DbError> {
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let payg = PgPayAsYouGoService::new(store, runtime.cache.clone(), runtime.plans.clone());
    let allowed = payg
        .require_pay_as_you_go(
            project_id,
            runtime.is_billing_enabled,
            runtime.provider.as_deref(),
            Utc::now(),
        )
        .await
        .map_err(DbError::Database)?;
    if !allowed {
        return Err(DbError::PaymentRequired(
            crate::billing::NO_PAYMENT_METHODS_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

pub(super) async fn load_project_plan_state(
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
    let is_unpaid = !ou_billing::is_subscription_active(sub_status.as_deref())
        || !ou_billing::is_subscription_active(metered_status.as_deref());
    Ok((resolved_name, is_unpaid, monitors_limit))
}

#[derive(Debug, Clone)]
struct PromoCodeCreateCarry {
    promo_code: String,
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
        notices: &runtime.notices,
    };
    let Some(purchase) = billing.write_final_report_of_project(project_id).await else {
        return;
    };
    let runtime = runtime.clone();
    let pool = pool.clone();
    // Not awaited: the delete goes on while the marketplace answers.
    ou_runtime::requests::spawn(async move {
        let billing = CloudMarketplaceBilling {
            pool: &pool,
            adapters: &runtime.marketplace_adapters,
            plans: &runtime.plans,
            semaphore: &runtime.semaphore,
            cache: cache.as_ref(),
            notices: &runtime.notices,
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
            notices: &runtime.notices,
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
/// ([`crate::plan_change_notices`]), and for a marketplace-billed project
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
    fn owed_for(&self, change: &PlanChanged) -> Option<OwedNotice> {
        let is_billing_enabled = self.runtime.get().is_billing_enabled;
        StoppedByPlan::owed_for(change).filter(|_| is_billing_enabled)
    }

    async fn after_plan_change(&self, change: &PlanChanged) {
        let runtime = self.runtime.get();
        let (true, Some(pool)) = (runtime.is_billing_enabled, runtime.pool.as_ref()) else {
            return;
        };
        let not_cancelled = &change.subscription_ids_pending_cancellation;
        runtime
            .notices
            .subscription_changed(pool, change.project_id, not_cancelled)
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
/// - `on_before_delete` / `on_delete_success`: bills what the project used last, ends its card
///   subscriptions and its marketplace purchase, and keeps a record of it in `"DeletedProject"`
///   (`#14483` #6, #17870).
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
            Option<String>,
            Option<String>,
            Option<Uuid>,
            Option<Uuid>,
            Option<String>,
            Option<i32>,
            Option<i32>,
        );
        let promo: Option<PromoRow> = sqlx::query_as(
            r#"SELECT pc."userEmail", pc."planType",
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
            promo_email,
            promo_plan_type,
            reseller_id,
            reseller_plan_id,
            reseller_license_id,
            monitor_limit,
            seat_limit,
        )) = promo
        else {
            return Ok(OnCreate::new(create_by));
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
        let store = PgBillingStore::new(pool.clone());
        let claimed = store
            .claim_promo_code(&code, Utc::now())
            .await
            .map_err(sqlx_db_err)?;
        if !claimed {
            return Err(DbError::BadData(
                "This promo code has already been used. Leave Promo Code empty to create the project without it.".to_string(),
            ));
        }
        if let Some(ml) = monitor_limit.filter(|&v| v > 0) {
            create_by
                .data
                .insert("activeMonitorsLimit".to_string(), json!(ml));
        }
        if let Some(sl) = seat_limit.filter(|&v| v > 0) {
            create_by.data.insert("seatLimit".to_string(), json!(sl));
        }
        if let Some(rid) = reseller_id {
            create_by.data.remove("reseller");
            create_by
                .data
                .insert("resellerId".to_string(), json!(rid.to_string()));
        }
        if let Some(rpid) = reseller_plan_id {
            create_by.data.remove("resellerPlan");
            create_by
                .data
                .insert("resellerPlanId".to_string(), json!(rpid.to_string()));
        }
        if let Some(rlid) = reseller_license_id {
            create_by
                .data
                .insert("resellerLicenseId".to_string(), json!(rlid));
        }
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(PromoCodeCreateCarry { promo_code: code }),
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
            let attached = store.attach_claimed_promo_code_to_project(&carry.promo_code, pid);
            let not_used = format!(
                "Project {pid} was made with a promo code, which could not be marked as used"
            );
            or_logged(attached.await, not_used);
        }
        Ok(created)
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
        let runtime = self.runtime.get();
        if let (Some(pool), Some(carry)) = (
            runtime.pool.as_ref(),
            on_create.and_then(|oc| oc.carry_forward.take::<PromoCodeCreateCarry>()),
        ) {
            let store = PgBillingStore::new(pool.clone());
            let released = store.release_promo_code_claim(&carry.promo_code).await;
            or_logged(
                released,
                format_args!(
                    "Could not release claimed promo code {} after project creation failed",
                    carry.promo_code
                ),
            );
        }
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
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let runtime = self.runtime.get();
        let (true, Some(pool)) = (runtime.is_billing_enabled, runtime.pool.as_ref()) else {
            return Ok(OnDelete::new(delete_by));
        };
        let subscriptions = [
            "paymentProviderSubscriptionId",
            "paymentProviderMeteredSubscriptionId",
        ];
        let mut select = read_of_the_project();
        select.extend(subscriptions.map(|column| (column.to_string(), json!(true))));
        let projects = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let mut leaving: Vec<(Uuid, PgRow)> = Vec::new();
        for project in projects {
            let record = record_of(ctx.service, &project, &delete_by).await?;
            let id = extract_uuid_from_row(&project, "_id").ok_or_else(project_not_found)?;
            bill_last_usage(&runtime, pool, id).await;
            // Before the delete, so that they end whatever happens to the server after it.
            let to_end = SubscriptionsToEnd {
                project_id: id,
                subscription_ids: subscriptions
                    .into_iter()
                    .filter_map(|column| project.get(column)?.as_str().map(str::to_string))
                    .collect(),
                ended_by: EndedBy::Delete,
            };
            let mut conn = pool.acquire().await.map_err(sqlx_db_err)?;
            to_end.queue_on(&mut conn).await.map_err(sqlx_db_err)?;
            leaving.push((id, record));
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(leaving),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        // First: what comes after asks others, and can take its time. The project is gone
        // already, so nothing here fails its delete.
        let leaving = on_delete.carry_forward.take::<Vec<(Uuid, PgRow)>>();
        let deleted = |(id, _): &(Uuid, PgRow)| deleted_ids.contains(id);
        for (project_id, record) in leaving.unwrap_or_default().into_iter().filter(deleted) {
            if let Err(err) = keep(ctx.service, record).await {
                tracing::error!(
                    "Project {project_id} was deleted, and no record of it could be kept: {err}"
                );
            }
        }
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

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled
            || update_by.props.ignore_hooks
            || update_by.data.get("isEnabled") != Some(&Value::Bool(true))
        {
            return Ok(OnUpdate::new(update_by));
        }
        if let Some(pool) = runtime.pool.as_ref() {
            let select = serde_json::Map::from_iter([("projectId".to_string(), Value::Bool(true))]);
            let keys = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let mut checked_projects = HashSet::new();
            for key in &keys {
                if let Some(project_id) = extract_uuid_from_row(key, "projectId") {
                    if checked_projects.insert(project_id) {
                        enforce_payg_required(&runtime, pool, project_id).await?;
                    }
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}
