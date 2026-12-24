//! `Project`, `StatusPage`, `StatusPageSubscriber`, and `TelemetryIngestionKey` billing hooks.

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
            subscriptions: &runtime.notices,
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
            let redeemed = store.redeem_promo_code(&carry.promo_code, pid, Utc::now());
            let not_used = format!(
                "Project {pid} was made with a promo code, which could not be marked as used"
            );
            or_logged(redeemed.await, not_used);
            if carry.reseller_id.is_some()
                || carry.reseller_plan_id.is_some()
                || carry.reseller_license_id.is_some()
            {
                let written = sqlx::query(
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
                or_logged(written, format_args!("Project {pid} was made with a promo code, and which reseller it is from could not be written"));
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
        let found = ctx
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
            .await?;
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
                Option<String>,
            );
            let row: Option<SnapRow> = sqlx::query_as(
                r#"SELECT name, slug, "planName", "paymentProviderPlanId",
                          "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                          "paymentProviderSubscriptionStatus", "paymentProviderSubscriptionSeats",
                          "createdByUserId", "createdOwnerName", "createdOwnerEmail",
                          "paymentProviderMeteredSubscriptionId"
                   FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
            )
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(sqlx_db_err)?;
            if let Some(r) = row {
                if runtime.is_billing_enabled {
                    // Before the delete, so that they end whatever happens to the server after it.
                    let to_end = SubscriptionsToEnd {
                        project_id: id,
                        subscription_ids: [r.5.clone(), r.11].into_iter().flatten().collect(),
                        ended_by: EndedBy::Delete,
                    };
                    let mut conn = pool.acquire().await.map_err(sqlx_db_err)?;
                    to_end.queue_on(&mut conn).await.map_err(sqlx_db_err)?;
                }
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
