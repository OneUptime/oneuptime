//! Metered usage reporting, spend alerts, seat/trial sweeps, and webhook persistence.

use super::routes::{format_claim_release_outcome, log_billing_error};
use super::store_core::{billing_err_str, pg_billing_err, ProjectBillingRow};
use super::*;
use crate::billing::{
    BillingError, BillingProvider, BillingService, BillingSettings, ExtendTrialRequest,
    LiveUsageAuthorization, MeteredPlanPrice, MeteredUsageWriteOptions, NewCustomer, ProductType,
    StripeWebhookEvent, SubscribeToPlan, SubscriptionPlans,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_billing::{
    BeforeUsageWrite, MeteredPlanReportOptions, ServerMeteredPlan, Trial, UsageWriteFuture,
};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::CacheBackend;
use ou_runtime::app_metrics::access::{
    count_billing_metered_report, count_billing_metered_report_pass_started,
    record_billing_metered_report_pass_finished, set_billing_metered_report_pass_projects_left,
};
use ou_telemetry_jobs::telemetry_usage::billed::UsageProduct;
use ou_telemetry_jobs::telemetry_usage::staging::{UsageCost, UsageStaging};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

mod report_pass;
mod report_visits;
mod spend_alerts;
mod telemetry_usage;
mod unanswered_reports;

pub use spend_alerts::{
    evaluate_telemetry_spend_alert, TelemetrySpendEvaluation, TelemetrySpendRow,
    TELEMETRY_SPEND_ALERT_MILESTONES_USD, TELEMETRY_SPEND_SPIKE_MIN_BASELINE_DAYS,
    TELEMETRY_SPEND_SPIKE_MIN_BASELINE_USD, TELEMETRY_SPEND_SPIKE_MIN_DAILY_USD,
    TELEMETRY_SPEND_SPIKE_MULTIPLIER,
};
pub use telemetry_usage::calculate_telemetry_usage_cost_usd;

/// Who usage is reported to, and who may be charged for it.
#[derive(Clone, Copy)]
struct UsageReporting<'a> {
    billing_service: &'a BillingService,
    provider: &'a dyn BillingProvider,
    payg: &'a PgPayAsYouGoService,
    /// Done before each write: how the daily report waits for its turn.
    before_usage_write: Option<&'a BeforeUsageWrite>,
}

/// How much of a product a subscription used.
struct UsageWrite<'a> {
    subscription_id: &'a str,
    product: ProductType,
    quantity: u64,
    /// The live check, made a moment ago, that the project may be charged.
    live: Option<&'a LiveUsageAuthorization>,
    /// What the payment provider counts the usage once for.
    idempotency_key: Option<&'a str>,
}

impl UsageReporting<'_> {
    /// Tells the payment provider of `usage`: more than none only when the project may be
    /// charged for it, asked again when the live check is no longer from a moment ago.
    async fn write(&self, usage: UsageWrite<'_>, now: DateTime<Utc>) -> Result<(), BillingError> {
        let payment_check = PgMeteredPaymentCheck::new(self.payg, self.provider, now);
        let options = MeteredUsageWriteOptions {
            payment_check: &payment_check,
            live_authorization: usage.live,
            before_usage_write: self.before_usage_write,
            idempotency_key: usage.idempotency_key,
        };
        let plan = self.billing_service.metered_plan(usage.product);
        self.provider
            .add_or_update_metered_pricing(usage.subscription_id, &plan, usage.quantity, options)
            .await
    }
}

/// How many active monitors a project has: every one but a manual one, turned on or off
/// (`ActiveMonitorLimit.COUNT_STATEMENT`, #14483, #14484).
async fn count_monitors(
    db: impl sqlx::PgExecutor<'_>,
    project_id: Uuid,
) -> Result<i32, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*)::int FROM "Monitor"
           WHERE "projectId" = $1 AND "monitorType" <> 'Manual' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(db)
    .await
}

impl PgBillingStore {
    /// Marks trials whose `"trialEndsAt" <= now` and status is still `'trialing'` as `'past_due'`.
    pub async fn check_trial_expiry(&self, now: DateTime<Utc>) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionStatus" = 'past_due',
                   "paymentFailedDate" = COALESCE("paymentFailedDate", $1),
                   "updatedAt" = NOW()
               WHERE "deletedAt" IS NULL
                 AND "billingMarketplace" IS NULL
                 AND "paymentProviderSubscriptionStatus" = 'trialing'
                 AND "trialEndsAt" IS NOT NULL
                 AND "trialEndsAt" <= $1"#,
        )
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Reconciles subscription statuses from `provider` (if provided) plus expired trials.
    pub async fn check_subscription_statuses(
        &self,
        provider: Option<&dyn BillingProvider>,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let mut updated = self
            .check_trial_expiry(now)
            .await
            .map_err(billing_err_str)?;
        let Some(provider) = provider else {
            return Ok(updated);
        };
        let mut starting_after: Option<String> = None;
        loop {
            let page = provider
                .list_subscription_statuses(starting_after.as_deref(), 100)
                .await
                .map_err(billing_err_str)?;
            for entry in &page.subscriptions {
                updated += self
                    .update_subscription_status_by_id(&entry.id, entry.status.as_str(), now)
                    .await
                    .map_err(billing_err_str)?;
            }
            let last_id = page.subscriptions.last().map(|s| s.id.clone());
            if !page.has_more || last_id.is_none() {
                break;
            }
            starting_after = last_id;
        }
        Ok(updated)
    }

    /// Node's `SubscriptionStatusReconciliation`: daily cursor pass backed by Valkey
    /// `billing-subscription-status-pass-v1`, skipping marketplace projects, applying
    /// `status_to_store` + CAS writes + `ProjectsServedAgain`, and resetting the cursor
    /// if Stripe returns [`BillingError::SubscriptionStatusCursorMissing`].
    pub async fn check_subscription_statuses_with_pass(
        &self,
        provider: Option<&dyn BillingProvider>,
        cache: Option<&dyn CacheBackend>,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
    ) -> Result<u64, String> {
        let Some(provider) = provider else {
            return self.check_trial_expiry(now).await.map_err(billing_err_str);
        };
        let trial_updates = 0u64;

        let existing: Option<SubscriptionStatusPassState> = match cache {
            Some(c) => c
                .get(SUBSCRIPTION_STATUS_PASS_KEY)
                .await
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str(&raw).ok()),
            None => None,
        };

        let mut state = match existing {
            Some(prev) if prev.completed_at.is_some() => {
                if !start_pass_when_done && prev.started_at.date_naive() == now.date_naive() {
                    return Ok(trial_updates);
                }
                SubscriptionStatusPassState {
                    started_at: now,
                    starting_after: None,
                    completed_at: None,
                    subscriptions_read: 0,
                    statuses_written: 0,
                }
            }
            Some(prev) => prev,
            None => SubscriptionStatusPassState {
                started_at: now,
                starting_after: None,
                completed_at: None,
                subscriptions_read: 0,
                statuses_written: 0,
            },
        };

        let mut run_written = trial_updates;
        let mut unpaid_cache: HashMap<String, bool> = HashMap::new();

        loop {
            let page = match provider
                .list_subscription_statuses(state.starting_after.as_deref(), 100)
                .await
            {
                Ok(page) => page,
                Err(BillingError::SubscriptionStatusCursorMissing { .. }) => {
                    state.starting_after = None;
                    state.started_at = now;
                    state.subscriptions_read = 0;
                    state.statuses_written = 0;
                    self.save_subscription_pass(cache, &state).await;
                    provider
                        .list_subscription_statuses(None, 100)
                        .await
                        .map_err(billing_err_str)?
                }
                Err(err) => return Err(err.to_string()),
            };

            state.subscriptions_read += page.subscriptions.len() as u64;
            for entry in &page.subscriptions {
                let subs = self
                    .find_project_subscriptions_by_sub_id(&entry.id)
                    .await
                    .map_err(billing_err_str)?;
                for sub in &subs {
                    let has_unpaid = if is_subscription_status_active(entry.status.as_str()) {
                        false
                    } else if let Some(cid) = sub.customer_id.as_deref() {
                        match unpaid_cache.get(cid) {
                            Some(&u) => u,
                            None => match provider.get_invoices(cid).await {
                                Ok(invs) => {
                                    let unpaid = invs.iter().any(|i| {
                                        matches!(i.status.as_str(), "open" | "uncollectible")
                                    });
                                    unpaid_cache.insert(cid.to_string(), unpaid);
                                    unpaid
                                }
                                Err(err) => {
                                    log_billing_error(&format!(
                                        "CheckSubscriptionStatus project={} customer={cid}: get_invoices failed ({err}); continuing",
                                        sub.project_id
                                    ));
                                    continue;
                                }
                            },
                        }
                    } else {
                        false
                    };
                    let target = status_to_store(entry.status.clone(), has_unpaid);
                    if sub.stored_status.as_deref() == Some(target.as_str()) {
                        continue;
                    }
                    // Re-read fresh status before writing so a concurrent webhook is never overwritten.
                    let fresh = match provider.get_subscription_status(&sub.subscription_id).await {
                        Ok(status) => status,
                        Err(err) => {
                            log_billing_error(&format!(
                                "CheckSubscriptionStatus project={} subscription={}: get_subscription_status failed ({err}); continuing",
                                sub.project_id, sub.subscription_id
                            ));
                            continue;
                        }
                    };
                    let fresh_target = status_to_store(fresh, has_unpaid);
                    if sub.stored_status.as_deref() == Some(fresh_target.as_str()) {
                        continue;
                    }
                    if self
                        .write_subscription_status_cas(sub, fresh_target.as_str(), now)
                        .await
                        .map_err(billing_err_str)?
                    {
                        state.statuses_written += 1;
                        run_written += 1;
                    }
                }
            }

            let last_id = page.subscriptions.last().map(|s| s.id.clone());
            state.starting_after = last_id.clone();
            if !page.has_more || last_id.is_none() {
                state.completed_at = Some(now);
                self.save_subscription_pass(cache, &state).await;
                break;
            }
            self.save_subscription_pass(cache, &state).await;
        }
        Ok(run_written)
    }

    async fn save_subscription_pass(
        &self,
        cache: Option<&dyn CacheBackend>,
        state: &SubscriptionStatusPassState,
    ) {
        if let (Some(cache), Ok(encoded)) = (cache, serde_json::to_string(state)) {
            let _ = cache
                .set(
                    SUBSCRIPTION_STATUS_PASS_KEY,
                    encoded,
                    Duration::from_secs(PASS_CURSOR_TTL_SECS),
                )
                .await;
        }
    }

    /// Fills NULL `"Project"."planName"` rows from `"paymentProviderPlanId"` (or `"Free"`).
    pub async fn populate_missing_plan_names(&self) -> Result<u64, sqlx::Error> {
        self.populate_missing_plan_names_with_plans(&SubscriptionPlans::default())
            .await
    }

    /// Fills NULL `"Project"."planName"` rows using [`SubscriptionPlans`] (mapping Stripe
    /// price IDs to plan names like `"Growth"`, `"Scale"`, `"Free"`), falling back to
    /// raw/Free only when `plans` has no configured plans.
    pub async fn populate_missing_plan_names_with_plans(
        &self,
        plans: &SubscriptionPlans,
    ) -> Result<u64, sqlx::Error> {
        let rows: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT _id, "paymentProviderPlanId"
               FROM "Project"
               WHERE "planName" IS NULL
                 AND "paymentProviderPlanId" IS NOT NULL
                 AND "deletedAt" IS NULL"#,
        )
        .fetch_all(&self.pool)
        .await?;

        let mut updated = 0u64;
        let has_configured_plans = !plans.plans().is_empty();
        for (pid, plan_id) in rows {
            let Some(id) = plan_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let resolved_name: Option<&str> = if has_configured_plans {
                plans.by_id(id).map(|p| p.name())
            } else {
                Some(id)
            };
            let Some(name) = resolved_name else {
                tracing::warn!(project_id = %pid, "Skipping unknown paymentProviderPlanId during PopulatePlanNameInProject");
                continue;
            };
            let res = sqlx::query(
                r#"UPDATE "Project"
                   SET "planName" = $2, "updatedAt" = NOW()
                   WHERE _id = $1 AND "planName" IS NULL AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(name)
            .execute(&self.pool)
            .await?;
            updated += res.rows_affected();
        }
        Ok(updated)
    }

    /// Fills NULL `"Project"."paymentProviderSubscriptionSeats"` from distinct `"TeamMember"` count.
    pub async fn update_team_members_if_null(&self) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project" p
               SET "paymentProviderSubscriptionSeats" = GREATEST(
                       1,
                       COALESCE(
                           (SELECT COUNT(DISTINCT tm."userId")::int
                            FROM "TeamMember" tm
                            WHERE tm."projectId" = p._id AND tm."deletedAt" IS NULL),
                           1
                       )
                   ),
                   "updatedAt" = NOW()
               WHERE p."paymentProviderSubscriptionSeats" IS NULL
                 AND p."deletedAt" IS NULL"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Node's `SeatReconciliation`: finds subscribed projects whose stored
    /// `paymentProviderSubscriptionSeats` `IS DISTINCT FROM` distinct `TeamMember.userId`
    /// count (paged by `_id`, filtered to known `SubscriptionPlans` when configured) and
    /// syncs each through `sync_project_seats_locked`.
    pub async fn reconcile_drifted_seats(
        &self,
        provider: Option<&dyn BillingProvider>,
        plans: &SubscriptionPlans,
        semaphore: &Semaphore,
    ) -> Result<u64, String> {
        let plan_ids: Vec<String> = plans
            .plans()
            .iter()
            .flat_map(|p| {
                [p.monthly_plan_id(), p.yearly_plan_id()]
                    .into_iter()
                    .flatten()
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            })
            .collect();

        if plan_ids.is_empty() && provider.is_none() {
            return self
                .update_team_members_if_null()
                .await
                .map_err(billing_err_str);
        }

        let mut after = Uuid::nil();
        let mut synced = 0u64;
        let plan_filter: Option<&[String]> = (!plan_ids.is_empty()).then_some(plan_ids.as_slice());
        loop {
            let drifted: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT p._id
                   FROM "Project" p
                   WHERE p."deletedAt" IS NULL
                     AND p."billingMarketplace" IS NULL
                     AND p."paymentProviderSubscriptionId" IS NOT NULL
                     AND ($1::text[] IS NULL OR p."paymentProviderPlanId" = ANY($1::text[]))
                     AND p._id > $2
                     AND p."paymentProviderSubscriptionSeats" IS DISTINCT FROM GREATEST(
                         1,
                         (SELECT COUNT(DISTINCT tm."userId")::int
                          FROM "TeamMember" tm
                          WHERE tm."projectId" = p._id AND tm."deletedAt" IS NULL)
                     )
                   ORDER BY p._id ASC
                   LIMIT 500"#,
            )
            .bind(plan_filter)
            .bind(after)
            .fetch_all(&self.pool)
            .await
            .map_err(billing_err_str)?;

            if drifted.is_empty() {
                break;
            }
            for pid in &drifted {
                after = *pid;
                match self
                    .sync_project_seats_locked(*pid, provider, semaphore)
                    .await
                {
                    Ok(_) => synced += 1,
                    Err(err) => {
                        log_billing_error(&format!(
                            "UpdateTeamMembersIfNull project={pid}: seat sync failed ({err}); continuing"
                        ));
                    }
                }
            }
        }
        Ok(synced)
    }

    /// Increments `"unpaidSubscriptionNotificationCount"` on past-due projects (`#14484` #6).
    pub async fn process_overdue_subscriptions(&self) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "Project"
               SET "unpaidSubscriptionNotificationCount" = COALESCE("unpaidSubscriptionNotificationCount", 0) + 1,
                   "updatedAt" = NOW()
               WHERE "deletedAt" IS NULL
                 AND (
                     "paymentProviderSubscriptionStatus" = 'past_due'
                     OR "paymentProviderMeteredSubscriptionStatus" = 'past_due'
                 )"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Queries accepted project owners `(user_id, email)` via `"TeamMember"` + `"TeamPermission"`.
    pub async fn find_project_owners(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<(Uuid, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT DISTINCT u._id, u.email
               FROM "User" u
               INNER JOIN "TeamMember" tm ON tm."userId" = u._id
               INNER JOIN "TeamPermission" tp ON tp."teamId" = tm."teamId"
               WHERE tm."projectId" = $1
                 AND tm."deletedAt" IS NULL
                 AND COALESCE(tm."hasAcceptedInvitation", false) = true
                 AND tp."projectId" = $1
                 AND tp."deletedAt" IS NULL
                 AND tp."permission" = 'ProjectOwner'
                 AND COALESCE(tp."isBlockPermission", false) = false
                 AND u."deletedAt" IS NULL
                 AND u.email IS NOT NULL
                 AND TRIM(u.email) <> ''"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
    }

    /// Node's `PaymentProvider:SendDailyEmailsToOwnersIfSubscriptionIsOverdue`:
    /// emails every project owner of overdue (plan or metered) projects using
    /// `"ProjectSubscriptionOverdue.hbs"` and increments `unpaidSubscriptionNotificationCount`.
    pub async fn send_overdue_subscription_emails(
        &self,
        mailer: Option<&dyn BillingMailer>,
        dashboard_url: &str,
    ) -> Result<u64, sqlx::Error> {
        let rows: Vec<(Uuid, String)> = sqlx::query_as(
            r#"SELECT _id, name
               FROM "Project"
               WHERE "deletedAt" IS NULL
                 AND (
                     "paymentProviderSubscriptionStatus" = 'past_due'
                     OR "paymentProviderMeteredSubscriptionStatus" = 'past_due'
                 )"#,
        )
        .fetch_all(&self.pool)
        .await?;

        let trimmed_base = dashboard_url.trim_end_matches('/');
        let mut notified_projects = 0u64;
        for (project_id, project_name) in rows {
            if let Some(mailer) = mailer {
                let owners = self.find_project_owners(project_id).await?;
                let dashboard_link = format!("{trimmed_base}/dashboard/{project_id}");
                for (_owner_id, email) in owners {
                    let mut vars = Map::new();
                    vars.insert(
                        "projectName".to_string(),
                        Value::String(project_name.clone()),
                    );
                    vars.insert(
                        "projectId".to_string(),
                        Value::String(project_id.to_string()),
                    );
                    vars.insert(
                        "dashboardLink".to_string(),
                        Value::String(dashboard_link.clone()),
                    );
                    if let Err(err) = mailer
                        .send_template(
                            &email,
                            "[Action Required] OneUptime subscription is past due.",
                            "ProjectSubscriptionOverdue.hbs",
                            vars,
                            Some(project_id),
                        )
                        .await
                    {
                        let msg = format!("Overdue email failed for {project_id} ({email}): {err}");
                        tracing::error!("{msg}");
                    }
                }
            }
            sqlx::query(
                r#"UPDATE "Project"
                   SET "unpaidSubscriptionNotificationCount" = COALESCE("unpaidSubscriptionNotificationCount", 0) + 1,
                       "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(project_id)
            .execute(&self.pool)
            .await?;
            notified_projects += 1;
        }
        Ok(notified_projects)
    }

    /// Syncs one project's seat count from `"TeamMember"` to `"Project"` and optionally Stripe.
    pub async fn sync_project_seats(
        &self,
        project_id: Uuid,
        provider: Option<&dyn BillingProvider>,
    ) -> Result<u64, String> {
        let seats: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(DISTINCT "userId") FROM "TeamMember"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await
        .map_err(billing_err_str)?;
        let seats_u64 = u64::try_from(seats.max(1)).unwrap_or(1);

        if let (Some(prov), Some(proj)) = (
            provider,
            self.get_project_billing(project_id)
                .await
                .map_err(billing_err_str)?,
        ) {
            if let (Some(sub_id), Some(plan_id)) = (proj.subscription_id, proj.plan_id) {
                // Mark seats unknown before calling Stripe so a mid-call failure is reconciled later.
                sqlx::query(
                    r#"UPDATE "Project"
                       SET "paymentProviderSubscriptionSeats" = NULL
                       WHERE _id = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(project_id)
                .execute(&self.pool)
                .await
                .map_err(billing_err_str)?;
                prov.change_quantity(&sub_id, seats_u64, &plan_id)
                    .await
                    .map_err(billing_err_str)?;
            }
        }

        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderSubscriptionSeats" = $2, "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(i32::try_from(seats_u64).unwrap_or(i32::MAX))
        .execute(&self.pool)
        .await
        .map_err(billing_err_str)?;

        Ok(seats_u64)
    }

    /// Syncs one project's seat count under a per-project distributed lock, held for a minute
    /// and waited for five seconds, as Node's `updateSubscriptionSeatsByUniqueTeamMembersInProject`
    /// took it. A lock that cannot be taken (another sync holds it, or Valkey is not reached)
    /// fails the sync, so the run that asked for it is tried again rather than racing the other.
    pub async fn sync_project_seats_locked(
        &self,
        project_id: Uuid,
        provider: Option<&dyn BillingProvider>,
        semaphore: &Semaphore,
    ) -> Result<u64, String> {
        let held = semaphore
            .lock(LockRequest {
                namespace: TEAM_MEMBER_SEAT_SYNC_LOCK_NAMESPACE.to_string(),
                key: project_id.to_string(),
                lock_timeout: Some(Duration::from_secs(60)),
                acquire_timeout: Some(Duration::from_secs(5)),
                ..LockRequest::default()
            })
            .await
            .map_err(|err| {
                format!("the seats of project {project_id} were not synced: their lock was not taken ({err})")
            })?;
        let res = self.sync_project_seats(project_id, provider).await;
        let _ = semaphore.release(&held).await;
        res
    }

    /// How many active monitors `project_id` has: what its plan's limit is held to, and what it is
    /// billed for.
    pub async fn count_active_monitors(&self, project_id: Uuid) -> Result<u64, sqlx::Error> {
        let count = count_monitors(&self.pool, project_id).await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Counts a project's active monitors and keeps the count on the project, when it changed
    /// (`ActiveMonitorLimit.refreshCount`). Under the lock its monitors are created under, so
    /// one that is about to be there is counted, and of two counts the last one is kept.
    async fn refresh_active_monitor_count(&self, project_id: Uuid) -> Result<i32, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
            .bind(format!("project-limit:active-monitors:{project_id}"))
            .execute(&mut *tx)
            .await?;
        let count = count_monitors(&mut *tx, project_id).await?;
        sqlx::query(
            r#"UPDATE "Project" SET "currentActiveMonitorsCount" = $2
               WHERE _id = $1 AND "currentActiveMonitorsCount" IS DISTINCT FROM $2"#,
        )
        .bind(project_id)
        .bind(count)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(count)
    }

    /// Tells the payment provider how many active monitors `project_id` has, as the job a change
    /// of its monitors queues does (#12372), and answers how many projects it told of: none on a
    /// server without billing.
    pub async fn report_active_monitor_usage_with_provider(
        &self,
        project_id: Uuid,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let Some(provider) = billing_service.provider_if_enabled() else {
            return Ok(0);
        };
        let usage = UsageReporting {
            billing_service,
            provider: provider.as_ref(),
            payg,
            before_usage_write: None,
        };
        self.report_active_monitors(&usage, project_id, None, now)
            .await?;
        Ok(1)
    }

    /// Counts a project's active monitors and tells the payment provider
    /// (`ActiveMonitoringMeteredPlan.reportQuantityToBillingProvider`). `handed` is the daily
    /// report's check of whether the project may be charged; without it, one is made.
    ///
    /// A project that may not be charged is written nothing, so a Free project's monitors cost
    /// nothing, not even a request. But when the provider still holds a count of it - from the
    /// paid plan it left, or the card it removed - it is told there are none, once.
    async fn report_active_monitors(
        &self,
        usage: &UsageReporting<'_>,
        project_id: Uuid,
        handed: Option<Option<&LiveUsageAuthorization>>,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let count = self
            .refresh_active_monitor_count(project_id)
            .await
            .map_err(billing_err_str)?;
        let checked = match handed {
            Some(_) => None,
            None => {
                let provider = Some(usage.provider);
                usage
                    .payg
                    .authorize_usage_now(project_id, true, provider, now)
                    .await?
            }
        };
        let live = handed.unwrap_or(checked.as_ref());
        let project: Option<(Option<String>, Option<String>, Option<i32>)> = sqlx::query_as(
            r#"SELECT CASE WHEN "billingMarketplace" IS NULL
                           THEN NULLIF("paymentProviderMeteredSubscriptionId", '') END,
                      NULLIF("paymentProviderPlanId", ''),
                      "paymentProviderActiveMonitorsCount"
               FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(billing_err_str)?;
        let Some((subscription_id, plan_id, held)) = project else {
            return Ok(());
        };
        let (count, live) = match (&subscription_id, live) {
            (Some(_), Some(live)) if plan_id.is_some() => (count, Some(live)),
            (Some(_), Some(_)) => return Ok(()),
            _ if held.is_some_and(|held| held > 0) => (0, None),
            _ => return Ok(()),
        };
        if let Some(subscription_id) = &subscription_id {
            let monitors = UsageWrite {
                subscription_id,
                product: ProductType::ActiveMonitoring,
                quantity: u64::try_from(count).unwrap_or(0),
                live,
                idempotency_key: None,
            };
            usage.write(monitors, now).await.map_err(billing_err_str)?;
        }
        let kept = sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderActiveMonitorsCount" = $2
               WHERE _id = $1 AND "paymentProviderActiveMonitorsCount" IS DISTINCT FROM $2"#,
        )
        .bind(project_id)
        .bind(count)
        .execute(&self.pool)
        .await;
        // What was written stands: the next report writes the count once more.
        if let Err(err) = kept {
            tracing::warn!(
                "The active monitor count of project {project_id} was written to the payment provider, but could not be kept on the project: {err}"
            );
        }
        Ok(())
    }

    /// Dispatches a verified Stripe webhook event to PostgreSQL billing tables (legacy direct path).
    pub async fn apply_webhook_event(
        &self,
        event: &StripeWebhookEvent,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let obj = &event.data["object"];
        match event.event_type.as_str() {
            "payment_method.attached" => {
                if let (Some(cid), Some(pm_id)) = (obj["customer"].as_str(), obj["id"].as_str()) {
                    if let Some(pid) = self.find_project_by_customer_id(cid).await? {
                        let method_type = obj["type"].as_str().unwrap_or("card");
                        let last4 = obj["card"]["last4"].as_str().unwrap_or("0000");
                        self.upsert_payment_method(pid, cid, pm_id, method_type, last4, true, now)
                            .await?;
                    }
                }
            }
            "payment_method.detached" => {
                if let Some(pm_id) = obj["id"].as_str() {
                    self.detach_payment_method(pm_id, now).await?;
                }
            }
            "customer.subscription.created"
            | "customer.subscription.updated"
            | "customer.subscription.deleted" => {
                if let Some(sub_id) = obj["id"].as_str() {
                    let status = obj["status"].as_str().unwrap_or("canceled");
                    self.update_subscription_status_by_id(sub_id, status, now)
                        .await?;
                }
            }
            "invoice.payment_succeeded" | "invoice.paid" | "invoice.payment_failed" => {
                if let (Some(cid), Some(inv_id)) = (obj["customer"].as_str(), obj["id"].as_str()) {
                    if let Some(pid) = self.find_project_by_customer_id(cid).await? {
                        let amount_cents = obj["amount_paid"]
                            .as_i64()
                            .or_else(|| obj["amount_due"].as_i64())
                            .unwrap_or(0);
                        let currency = obj["currency"].as_str().unwrap_or("usd");
                        let link = obj["invoice_pdf"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .or_else(|| obj["hosted_invoice_url"].as_str())
                            .unwrap_or("https://billing.stripe.com");
                        let status = if event.event_type == "invoice.payment_failed" {
                            "open"
                        } else {
                            "paid"
                        };
                        self.upsert_invoice(
                            pid,
                            cid,
                            obj["subscription"].as_str(),
                            inv_id,
                            amount_cents as f64,
                            currency,
                            link,
                            status,
                            Some(now),
                            obj["number"].as_str(),
                        )
                        .await?;
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }
}

pub(super) fn row_to_project_billing(row: ProjectBillingRow) -> ProjectBillingRecord {
    ProjectBillingRecord {
        project_id: row.0,
        customer_id: row.1,
        plan_id: row.2,
        plan_name: row.3,
        subscription_id: row.4,
        subscription_status: row.5,
        subscription_seats: row.6,
        has_payment_method: row.7,
        billing_marketplace: row.8,
        trial_ends_at: row.9,
    }
}

/// Static [`ServerMeteredPlan`] carrying one product's Stripe price ID for initial
/// subscription creation and reactivation.
#[derive(Debug, Clone)]
struct StaticMeteredPlan {
    price: MeteredPlanPrice,
}

#[async_trait]
impl ServerMeteredPlan for StaticMeteredPlan {
    fn price(&self) -> MeteredPlanPrice {
        self.price.clone()
    }

    async fn report_quantity_to_billing_provider(
        &self,
        _project_id: &str,
        _options: MeteredPlanReportOptions<'_>,
    ) -> Result<(), BillingError> {
        Ok(())
    }
}

pub(super) fn build_initial_metered_plans(
    settings: &BillingSettings,
) -> Vec<Arc<dyn ServerMeteredPlan>> {
    let svc = BillingService::new(settings.clone(), None);
    ProductType::ALL
        .into_iter()
        .map(|pt| {
            Arc::new(StaticMeteredPlan {
                price: svc.metered_plan(pt),
            }) as Arc<dyn ServerMeteredPlan>
        })
        .collect()
}

impl PgBillingStore {
    /// One-off repair pass for OneUptime Cloud projects created without a Stripe customer
    /// (`#14483` Finding 1): creates customer + flat-fee & metered subscriptions and writes
    /// only billing columns on `"Project"`.
    pub async fn repair_projects_missing_stripe_customer(
        &self,
        billing_service: &BillingService,
        plans: &SubscriptionPlans,
        billing_settings: &BillingSettings,
    ) -> Result<u64, String> {
        let Some(provider) = billing_service.provider_if_enabled() else {
            return Ok(0);
        };
        type MissingCustomerRow = (Uuid, String, Option<String>, Option<String>, Option<String>);
        let rows: Vec<MissingCustomerRow> = sqlx::query_as(
            r#"SELECT _id, name, "paymentProviderPlanId", "createdOwnerEmail", "paymentProviderPromoCode"
               FROM "Project"
               WHERE "deletedAt" IS NULL
                 AND "billingMarketplace" IS NULL
                 AND "paymentProviderPlanId" IS NOT NULL
                 AND ("paymentProviderCustomerId" IS NULL OR TRIM("paymentProviderCustomerId") = '')
               ORDER BY "createdAt" ASC"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(billing_err_str)?;

        let metered_plans = build_initial_metered_plans(billing_settings);
        let mut repaired = 0u64;
        for (pid, name, plan_id_opt, owner_email_opt, promo_opt) in rows {
            let Some(plan_id) = plan_id_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let Some(plan) = plans.by_id(plan_id) else {
                continue;
            };
            let pid_str = pid.to_string();
            let customer_id = match provider
                .create_customer(NewCustomer {
                    name: &name,
                    id: &pid_str,
                    email: owner_email_opt.as_deref().unwrap_or_default(),
                })
                .await
            {
                Ok(cid) => cid,
                Err(err) => {
                    tracing::error!(project_id = %pid, %err, "repair_projects_missing_stripe_customer: create_customer failed");
                    continue;
                }
            };
            let _ = sqlx::query(
                r#"UPDATE "Project"
                   SET "paymentProviderCustomerId" = $2, "planName" = $3, "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(&customer_id)
            .bind(plan.name())
            .execute(&self.pool)
            .await;

            match provider
                .subscribe_to_plan(SubscribeToPlan {
                    project_id: &pid_str,
                    customer_id: &customer_id,
                    server_metered_plans: &metered_plans,
                    plan,
                    quantity: 1,
                    is_yearly: plans.is_yearly_plan(plan_id),
                    trial: Trial::PlansTrial,
                    default_payment_method_id: None,
                    promo_code: promo_opt.as_deref(),
                })
                .await
            {
                Ok(sub) => {
                    sqlx::query(
                        r#"UPDATE "Project"
                           SET "paymentProviderSubscriptionId" = $2,
                               "paymentProviderMeteredSubscriptionId" = $3,
                               "paymentProviderSubscriptionSeats" = 1,
                               "trialEndsAt" = $4,
                               "updatedAt" = NOW()
                           WHERE _id = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(pid)
                    .bind(&sub.subscription_id)
                    .bind(&sub.metered_subscription_id)
                    .bind(sub.trial_ends_at)
                    .execute(&self.pool)
                    .await
                    .map_err(billing_err_str)?;
                    repaired += 1;
                }
                Err(err) => {
                    tracing::error!(project_id = %pid, %err, "repair_projects_missing_stripe_customer: subscribe_to_plan failed");
                }
            }
        }
        Ok(repaired)
    }

    /// Extends a project's trial via Node's 3-step `extend_trial_to_date` and updates ONLY
    /// the trial/status columns on `"Project"` (`#14484` Findings 5 & 7).
    pub async fn extend_project_trial(
        &self,
        project_id: Uuid,
        trial_ends_at: DateTime<Utc>,
        provider: &dyn BillingProvider,
        now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, BillingError> {
        let row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId"
               FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(pg_billing_err)?;
        let Some((sub_id_opt, metered_sub_id_opt)) = row else {
            return Err(BillingError::BadData("Project not found".to_string()));
        };
        let sub_id = sub_id_opt
            .filter(|s| !s.is_empty())
            .ok_or_else(|| BillingError::BadData("Subscription not found.".to_string()))?;

        provider
            .extend_trial_to_date(ExtendTrialRequest {
                subscription_id: &sub_id,
                metered_subscription_id: metered_sub_id_opt.as_deref().filter(|s| !s.is_empty()),
                trial_ends_at,
                now,
            })
            .await?;

        sqlx::query(
            r#"UPDATE "Project"
               SET "trialEndsAt" = $2,
                   "paymentProviderSubscriptionStatus" = 'trialing',
                   "paymentProviderMeteredSubscriptionStatus" = CASE
                       WHEN "paymentProviderMeteredSubscriptionId" IS NOT NULL THEN 'trialing'
                       ELSE "paymentProviderMeteredSubscriptionStatus"
                   END,
                   "updatedAt" = NOW()
               WHERE _id = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(trial_ends_at)
        .execute(&self.pool)
        .await
        .map_err(pg_billing_err)?;
        Ok(trial_ends_at)
    }
}
