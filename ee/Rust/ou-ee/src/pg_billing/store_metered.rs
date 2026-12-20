//! Metered usage reporting, spend alerts, seat/trial sweeps, and webhook persistence.

use super::routes::{format_claim_release_outcome, log_billing_error};
use super::store_core::{
    billing_err_str, pg_billing_err, release_optional_lock, ProjectBillingRow,
};
use super::*;
use crate::billing::{
    BillingError, BillingProvider, BillingService, BillingSettings, ExtendTrialRequest,
    LiveUsageAuthorization, MeteredPlanPrice, MeteredUsageWriteOptions, NewCustomer, ProductType,
    StripeWebhookEvent, SubscribeToPlan, SubscriptionPlans,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures::future::join_all;
use ou_billing::{MeteredPlanReportOptions, ServerMeteredPlan, Trial};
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

    /// Counts billed active monitors for `project_id` using Node's canonical
    /// `ActiveMonitorLimit.COUNT_STATEMENT`: every non-deleted monitor except `Manual`
    /// (`#14483` #3, `#14484` #3).
    pub async fn count_active_monitors(&self, project_id: Uuid) -> Result<u64, sqlx::Error> {
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "Monitor"
               WHERE "projectId" = $1
                 AND "monitorType" <> 'Manual'
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(u64::try_from(count.max(0)).unwrap_or(0))
    }

    /// Updates active monitor count meters on `"Project"` for `project_id` (or all projects when `None`).
    pub async fn report_active_monitor_usage(
        &self,
        project_id: Option<Uuid>,
    ) -> Result<u64, sqlx::Error> {
        let project_ids: Vec<Uuid> = match project_id {
            Some(pid) => vec![pid],
            None => sqlx::query_scalar(
                r#"SELECT _id FROM "Project" WHERE "deletedAt" IS NULL ORDER BY "createdAt" ASC"#,
            )
            .fetch_all(&self.pool)
            .await?,
        };
        let mut updated = 0u64;
        for pid in project_ids {
            let count_u64 = self.count_active_monitors(pid).await?;
            let count_i32 = i32::try_from(count_u64).unwrap_or(i32::MAX);
            sqlx::query(
                r#"UPDATE "Project"
                   SET "currentActiveMonitorsCount" = $2,
                       "paymentProviderActiveMonitorsCount" = $2,
                       "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(count_i32)
            .execute(&self.pool)
            .await?;
            updated += 1;
        }
        Ok(updated)
    }

    /// Node's `ActiveMonitoringMeteredPlan.reportQuantityToBillingProvider`: counts non-Manual
    /// monitors, updates `currentActiveMonitorsCount`, reports quantity (or `0` when the project
    /// may no longer be charged) to Stripe metered subscription, and records
    /// `paymentProviderActiveMonitorsCount` (`#14484` #3). Interactive requests are never paced.
    pub async fn report_active_monitor_usage_with_provider(
        &self,
        project_id: Option<Uuid>,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        self.report_active_monitor_usage_with_provider_paced(
            project_id,
            billing_service,
            payg,
            None,
            now,
        )
        .await
    }

    async fn report_active_monitor_usage_with_provider_paced(
        &self,
        project_id: Option<Uuid>,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        pacer: Option<&PaymentProviderWritePacer>,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let Some(provider) = billing_service.provider_if_enabled() else {
            return self
                .report_active_monitor_usage(project_id)
                .await
                .map_err(billing_err_str);
        };
        let project_ids: Vec<Uuid> = match project_id {
            Some(pid) => vec![pid],
            None => sqlx::query_scalar(
                r#"SELECT _id FROM "Project" WHERE "deletedAt" IS NULL ORDER BY _id ASC"#,
            )
            .fetch_all(&self.pool)
            .await
            .map_err(billing_err_str)?,
        };
        let plan = billing_service.metered_plan(ProductType::ActiveMonitoring);
        let payment_check = PgMeteredPaymentCheck::new(payg, provider.as_ref(), now);
        let mut updated = 0u64;

        for pid in project_ids {
            let count_u64 = self
                .count_active_monitors(pid)
                .await
                .map_err(billing_err_str)?;
            let count_i32 = i32::try_from(count_u64).unwrap_or(i32::MAX);

            sqlx::query(
                r#"UPDATE "Project"
                   SET "currentActiveMonitorsCount" = $2, "updatedAt" = NOW()
                   WHERE _id = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .bind(count_i32)
            .execute(&self.pool)
            .await
            .map_err(billing_err_str)?;

            let metered_row: Option<(Option<String>, Option<String>)> = sqlx::query_as(
                r#"SELECT "paymentProviderMeteredSubscriptionId", "billingMarketplace"
                   FROM "Project"
                   WHERE _id = $1 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(pid)
            .fetch_optional(&self.pool)
            .await
            .map_err(billing_err_str)?;

            let metered_sub = metered_row
                .and_then(|(sub_id, marketplace)| marketplace.is_none().then_some(sub_id).flatten())
                .filter(|s| !s.is_empty());
            if let Some(metered_sub_id) = metered_sub {
                let auth = payg
                    .authorize_usage_now(pid, true, Some(provider.as_ref()), now)
                    .await?;
                let (reported_qty, live_auth) = match auth {
                    Some(a) => (count_u64, Some(a)),
                    None => (0, None),
                };
                let mut opts = MeteredUsageWriteOptions::new(&payment_check);
                opts.live_authorization = live_auth.as_ref();
                if let Some(write_pacer) = pacer {
                    write_pacer.before_write().await;
                }
                let report_result = provider
                    .add_or_update_metered_pricing(&metered_sub_id, &plan, reported_qty, opts)
                    .await;
                count_billing_metered_report(
                    ProductType::ActiveMonitoring.as_str(),
                    report_result.is_ok(),
                );
                report_result.map_err(billing_err_str)?;
                sqlx::query(
                    r#"UPDATE "Project"
                       SET "paymentProviderActiveMonitorsCount" = $2, "updatedAt" = NOW()
                       WHERE _id = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(i32::try_from(reported_qty).unwrap_or(i32::MAX))
                .execute(&self.pool)
                .await
                .map_err(billing_err_str)?;
            }
            updated += 1;
        }
        Ok(updated)
    }

    /// Marks unreported `"TelemetryUsageBilling"` rows as reported and returns count processed
    /// (used when no Stripe provider is configured).
    /// Never marks `"TelemetryUsageBilling"` rows reported without a configured billing provider
    /// (`#14484` Finding 1); use [`Self::report_telemetry_metered_plan_with_alerts`] with a live
    /// provider so usage is reported to Stripe before being marked reported.
    pub async fn report_telemetry_metered_plan(
        &self,
        _now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        Ok(0)
    }

    /// Node's `MeteredPlan:ReportTelemetryMeteredPlan`: Valkey pass cursor
    /// (`billing-metered-report-pass-v1`), distributed lock, claim -> Stripe
    /// `add_or_update_metered_pricing` (idempotency key = `billingReportId`) -> release on
    /// non-unknown failure (keep claim on `UsageWriteOutcomeUnknown`), waives unauthorized/
    /// pre-cutoff usage, reports active monitors, and fires telemetry spend alerts.
    pub async fn report_telemetry_metered_plan_with_provider(
        &self,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        cache: Option<&dyn CacheBackend>,
        semaphore: &Semaphore,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
    ) -> Result<u64, String> {
        self.report_telemetry_metered_plan_with_alerts(
            billing_service,
            payg,
            cache,
            semaphore,
            None,
            "",
            now,
            start_pass_when_done,
        )
        .await
    }

    /// Full daily metered report pass with optional [`BillingMailer`] for spend alerts
    /// (`#14484` Findings 1, 3, 4), using [`MeteredReportTuning::default`].
    #[allow(clippy::too_many_arguments)]
    pub async fn report_telemetry_metered_plan_with_alerts(
        &self,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        cache: Option<&dyn CacheBackend>,
        semaphore: &Semaphore,
        mailer: Option<&dyn BillingMailer>,
        dashboard_url: &str,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
    ) -> Result<u64, String> {
        self.report_telemetry_metered_plan_with_tuning(
            billing_service,
            payg,
            cache,
            semaphore,
            mailer,
            dashboard_url,
            now,
            start_pass_when_done,
            MeteredReportTuning::default(),
        )
        .await
    }

    /// Full daily metered report pass honoring operator concurrency and Stripe write-pacing
    /// settings (`BILLING_METERED_REPORT_CONCURRENCY`, `BILLING_STRIPE_MIN_INTERVAL_MS`, `#14693`).
    #[allow(clippy::too_many_arguments)]
    pub async fn report_telemetry_metered_plan_with_tuning(
        &self,
        billing_service: &BillingService,
        payg: &PgPayAsYouGoService,
        cache: Option<&dyn CacheBackend>,
        semaphore: &Semaphore,
        mailer: Option<&dyn BillingMailer>,
        dashboard_url: &str,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
        tuning: MeteredReportTuning,
    ) -> Result<u64, String> {
        let Some(provider) = billing_service.provider_if_enabled() else {
            // Never mark usage rows reported when no payment provider is configured (#14484 #1).
            return Ok(0);
        };
        let held = semaphore
            .lock(LockRequest {
                namespace: METERED_REPORT_LOCK_NAMESPACE.to_string(),
                key: METERED_REPORT_LOCK_KEY.to_string(),
                lock_timeout: Some(Duration::from_secs(300)),
                acquire_timeout: Some(Duration::from_secs(5)),
                ..LockRequest::default()
            })
            .await
            .ok();

        let res = self
            .run_metered_report_pass(
                billing_service,
                provider.as_ref(),
                payg,
                cache,
                mailer,
                dashboard_url,
                now,
                start_pass_when_done,
                tuning,
            )
            .await;

        release_optional_lock(semaphore, held).await;
        res
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_metered_report_pass(
        &self,
        billing_service: &BillingService,
        provider: &dyn BillingProvider,
        payg: &PgPayAsYouGoService,
        cache: Option<&dyn CacheBackend>,
        mailer: Option<&dyn BillingMailer>,
        dashboard_url: &str,
        now: DateTime<Utc>,
        start_pass_when_done: bool,
        tuning: MeteredReportTuning,
    ) -> Result<u64, String> {
        let existing: Option<MeteredReportPassState> = match cache {
            Some(c) => c
                .get(METERED_REPORT_PASS_KEY)
                .await
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str(&raw).ok()),
            None => None,
        };
        let (mut state, started_new_pass) = match existing {
            Some(prev) if prev.completed_at.is_some() => {
                if !start_pass_when_done && prev.started_at.date_naive() == now.date_naive() {
                    set_billing_metered_report_pass_projects_left(0);
                    return Ok(0);
                }
                (
                    MeteredReportPassState {
                        started_at: now,
                        after_project_id: None,
                        completed_at: None,
                        projects_reported: 0,
                    },
                    true,
                )
            }
            Some(prev) => (prev, false),
            None => (
                MeteredReportPassState {
                    started_at: now,
                    after_project_id: None,
                    completed_at: None,
                    projects_reported: 0,
                },
                true,
            ),
        };
        if started_new_pass {
            count_billing_metered_report_pass_started();
        }

        let mut rows_reported = 0u64;
        let payment_check = PgMeteredPaymentCheck::new(payg, provider, now);
        let concurrency = tuning.concurrency.max(1);
        let pacer = PaymentProviderWritePacer::new(tuning.stripe_min_interval);

        loop {
            let after = state.after_project_id.unwrap_or_else(Uuid::nil);
            let page: Vec<(Uuid, Option<String>, Option<String>)> = sqlx::query_as(
                r#"SELECT _id, "paymentProviderMeteredSubscriptionId", "billingMarketplace"
                   FROM "Project"
                   WHERE "deletedAt" IS NULL AND _id > $1
                   ORDER BY _id ASC
                   LIMIT 500"#,
            )
            .bind(after)
            .fetch_all(&self.pool)
            .await
            .map_err(billing_err_str)?;

            if page.is_empty() {
                state.completed_at = Some(now);
                self.save_metered_pass(cache, &state).await;
                let duration_secs =
                    (now - state.started_at).num_milliseconds().max(0) as f64 / 1000.0;
                record_billing_metered_report_pass_finished(duration_secs);
                set_billing_metered_report_pass_projects_left(0);
                break;
            }

            for chunk in page.chunks(concurrency) {
                let results = join_all(chunk.iter().map(|(pid, metered_sub_id, marketplace)| {
                    let payment_check = &payment_check;
                    let pacer = &pacer;
                    async move {
                        let mut project_rows = 0u64;
                        if marketplace.is_none() {
                            if let Some(sub_id) =
                                metered_sub_id.as_deref().filter(|s| !s.is_empty())
                            {
                                match self
                                    .report_project_telemetry_usage(
                                        *pid,
                                        sub_id,
                                        billing_service,
                                        provider,
                                        payg,
                                        payment_check,
                                        pacer,
                                        now,
                                    )
                                    .await
                                {
                                    Ok(count) => project_rows += count,
                                    Err(err) => {
                                        log_billing_error(&format!(
                                            "ReportTelemetryMeteredPlan project={pid}: project telemetry report failed ({err}); continuing"
                                        ));
                                    }
                                }
                                if let Err(err) = self
                                    .report_active_monitor_usage_with_provider_paced(
                                        Some(*pid),
                                        billing_service,
                                        payg,
                                        Some(pacer),
                                        now,
                                    )
                                    .await
                                {
                                    log_billing_error(&format!(
                                        "ReportTelemetryMeteredPlan project={pid}: active monitor report failed ({err}); continuing"
                                    ));
                                }
                                if let Some(m) = mailer {
                                    let _ = self
                                        .send_telemetry_spend_alerts_for_project(
                                            *pid,
                                            m,
                                            cache,
                                            dashboard_url,
                                            now,
                                        )
                                        .await;
                                }
                            }
                        }
                        (*pid, project_rows)
                    }
                }))
                .await;

                for (pid, project_rows) in results {
                    rows_reported += project_rows;
                    state.after_project_id = Some(pid);
                    state.projects_reported += 1;
                }
            }
            self.save_metered_pass(cache, &state).await;
            let remaining: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*) FROM "Project" WHERE "deletedAt" IS NULL AND _id > $1"#,
            )
            .bind(state.after_project_id.unwrap_or_else(Uuid::nil))
            .fetch_one(&self.pool)
            .await
            .unwrap_or(0);
            set_billing_metered_report_pass_projects_left(u64::try_from(remaining).unwrap_or(0));
        }
        Ok(rows_reported)
    }

    /// Waives unreported `"TelemetryUsageBilling"` rows by setting `totalCostInUSD = 0`
    /// (`TelemetryUsageBillingService.waiveUnreportedUsageBilling`, `#14484` #1).
    pub async fn waive_unreported_telemetry_usage(
        &self,
        project_id: Uuid,
        product_type: Option<ProductType>,
        before: Option<DateTime<Utc>>,
    ) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "TelemetryUsageBilling"
               SET "totalCostInUSD" = 0, "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "isReportedToBillingProvider" = false
                 AND "totalCostInUSD" > 0
                 AND "deletedAt" IS NULL
                 AND ($2::text IS NULL OR "productType" = $2)
                 AND ($3::timestamptz IS NULL OR "createdAt" < $3)"#,
        )
        .bind(project_id)
        .bind(product_type.map(ProductType::as_str))
        .bind(before)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Stages one daily `"TelemetryUsageBilling"` row with NOT NULL `primaryEntityId` and
    /// Node's canonical retention-prorated cost formula (`$0.10/GB * max(retention_days, 7) / 15.0`,
    /// `0.0` when `is_billable` is `false`, `#14484` Findings 1 & 2).
    #[allow(clippy::too_many_arguments)]
    pub async fn stage_telemetry_usage_row(
        &self,
        project_id: Uuid,
        primary_entity_id: Uuid,
        primary_entity_type: Option<&str>,
        day_utc: &str,
        product_type: ProductType,
        retention_days: i32,
        data_ingested_in_gb: f64,
        is_billable: bool,
    ) -> Result<Uuid, sqlx::Error> {
        let effective_retention = retention_days.max(7);
        let cost_usd = calculate_telemetry_usage_cost_usd(
            data_ingested_in_gb,
            effective_retention,
            is_billable,
        );
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelemetryUsageBilling" (
                   _id, version, "projectId", "primaryEntityId", "primaryEntityType",
                   day, "productType", "retainTelemetryDataForDays",
                   "dataIngestedInGB", "totalCostInUSD", "isReportedToBillingProvider"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, false)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(primary_entity_id)
        .bind(primary_entity_type)
        .bind(day_utc)
        .bind(product_type.as_str())
        .bind(effective_retention)
        .bind(data_ingested_in_gb)
        .bind(cost_usd)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn report_project_telemetry_usage(
        &self,
        project_id: Uuid,
        metered_sub_id: &str,
        billing_service: &BillingService,
        provider: &dyn BillingProvider,
        payg: &PgPayAsYouGoService,
        payment_check: &PgMeteredPaymentCheck<'_>,
        pacer: &PaymentProviderWritePacer,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let Some(auth) = payg
            .authorize_usage_now(project_id, true, Some(provider), now)
            .await?
        else {
            self.waive_unreported_telemetry_usage(project_id, None, None)
                .await
                .map_err(billing_err_str)?;
            return Ok(0);
        };

        // Old usage is no debt of a customer who adds their first card: what was counted
        // before the project's telemetry starts to be billed is waived, and never staged.
        // Nothing is charged while it could not be waived.
        let billing_start = payg
            .telemetry_billing_start(project_id, provider, now)
            .await;
        let starts_at = billing_start.as_ref().ok().copied().flatten();
        if let Some(starts_at) = starts_at {
            self.waive_unreported_telemetry_usage(project_id, None, Some(starts_at))
                .await
                .map_err(billing_err_str)?;
        }
        let staged = self.stage_telemetry_usage(project_id, starts_at, now).await;
        // The start could not be read: the days are staged, so the usage pages show them,
        // and nothing is charged until a later report reads it and waives what is before it.
        billing_start?;

        let reported = self
            .report_unreported_telemetry_usage(
                project_id,
                metered_sub_id,
                billing_service,
                provider,
                payment_check,
                pacer,
                &auth,
                now,
            )
            .await;
        // A day that failed to stage kept none of the others from being billed.
        match staged {
            Ok(()) => reported,
            Err(err) => reported.and(Err(err)),
        }
    }

    /// Stages the usage of every day of the past week `project_id` sent telemetry on and has
    /// no usage row of yet, from `starts_at` on, each product at its price
    /// (`stageUnstagedTelemetryUsageForProject`). A day that fails is staged by the next
    /// report; the first failure is answered once every product was tried.
    async fn stage_telemetry_usage(
        &self,
        project_id: Uuid,
        starts_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let Some(clickhouse) = self.clickhouse.as_ref() else {
            return Ok(());
        };
        let staging = UsageStaging {
            pool: &self.pool,
            clickhouse,
        };
        let mut first_failure = None;
        for product in UsageProduct::ALL {
            let staged = staging
                .stage_unstaged_days(project_id, product, starts_at, UsageCost::Billed, now)
                .await;
            if let Err(err) = staged {
                first_failure.get_or_insert_with(|| err.to_string());
            }
        }
        first_failure.map_or(Ok(()), Err)
    }

    /// Charges a project's unreported usage, a product at a time, once it comes to a dollar.
    #[allow(clippy::too_many_arguments)]
    async fn report_unreported_telemetry_usage(
        &self,
        project_id: Uuid,
        metered_sub_id: &str,
        billing_service: &BillingService,
        provider: &dyn BillingProvider,
        payment_check: &PgMeteredPaymentCheck<'_>,
        pacer: &PaymentProviderWritePacer,
        auth: &LiveUsageAuthorization,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let rows: Vec<(Uuid, String, f64)> = sqlx::query_as(
            r#"SELECT _id, "productType", COALESCE("totalCostInUSD"::float8, 0.0)
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = $1
                 AND "isReportedToBillingProvider" = false
                 AND "totalCostInUSD" > 0
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(billing_err_str)?;

        if rows.is_empty() {
            return Ok(0);
        }

        let mut by_product: HashMap<ProductType, (Vec<Uuid>, f64)> = HashMap::new();
        for (id, raw_product, cost) in rows {
            if let Some(product) = ProductType::parse(&raw_product) {
                let entry = by_product
                    .entry(product)
                    .or_insert_with(|| (Vec::new(), 0.0));
                entry.0.push(id);
                entry.1 += cost;
            }
        }

        let mut total_rows_reported = 0u64;
        for (product, (ids, total_usd)) in by_product {
            if total_usd < 1.0 || !billing_service.has_metered_plan_price_id(product) {
                continue;
            }
            let total_cents = (total_usd * 100.0).round() as u64;
            let report_id = Uuid::new_v4();
            let claimed: Vec<Uuid> = sqlx::query_scalar(
                r#"UPDATE "TelemetryUsageBilling"
                   SET "isReportedToBillingProvider" = true,
                       "reportedToBillingProviderAt" = $2,
                       "billingReportId" = $3,
                       "updatedAt" = NOW()
                   WHERE "projectId" = $1
                     AND _id = ANY($4::uuid[])
                     AND "isReportedToBillingProvider" = false
                     AND "deletedAt" IS NULL
                   RETURNING _id"#,
            )
            .bind(project_id)
            .bind(now)
            .bind(report_id)
            .bind(&ids)
            .fetch_all(&self.pool)
            .await
            .map_err(billing_err_str)?;
            if claimed.is_empty() {
                continue;
            }

            let report_id_str = report_id.to_string();
            let mut opts = MeteredUsageWriteOptions::new(payment_check);
            opts.live_authorization = Some(auth);
            opts.idempotency_key = Some(&report_id_str);
            let plan = billing_service.metered_plan(product);
            pacer.before_write().await;
            let write_result = provider
                .add_or_update_metered_pricing(metered_sub_id, &plan, total_cents, opts)
                .await;
            count_billing_metered_report(product.as_str(), write_result.is_ok());
            match write_result {
                Ok(()) => {
                    total_rows_reported += claimed.len() as u64;
                }
                Err(BillingError::UsageWriteOutcomeUnknown(msg)) => {
                    tracing::error!("Telemetry usage outcome unknown for {project_id}/{report_id}; keeping claimed: {msg}");
                    return Err(msg);
                }
                Err(err) => {
                    let release_res = sqlx::query(
                        r#"UPDATE "TelemetryUsageBilling"
                           SET "isReportedToBillingProvider" = false,
                               "reportedToBillingProviderAt" = NULL,
                               "billingReportId" = NULL,
                               "updatedAt" = NOW()
                           WHERE "projectId" = $1
                             AND _id = ANY($2::uuid[])
                             AND "billingReportId" = $3"#,
                    )
                    .bind(project_id)
                    .bind(&claimed)
                    .bind(report_id)
                    .execute(&self.pool)
                    .await;
                    return Err(format_claim_release_outcome(
                        &err.to_string(),
                        release_res.err(),
                        project_id,
                        report_id,
                    ));
                }
            }
        }
        Ok(total_rows_reported)
    }

    async fn save_metered_pass(
        &self,
        cache: Option<&dyn CacheBackend>,
        state: &MeteredReportPassState,
    ) {
        if let (Some(cache), Ok(encoded)) = (cache, serde_json::to_string(state)) {
            let _ = cache
                .set(
                    METERED_REPORT_PASS_KEY,
                    encoded,
                    Duration::from_secs(PASS_CURSOR_TTL_SECS),
                )
                .await;
        }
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

/// Node's telemetry usage cost formula (`$0.10/GB` for 15-day retention, 7-day minimum,
/// `$0.0` when `is_billable` is `false`, `#14484` Findings 1 & 2).
pub fn calculate_telemetry_usage_cost_usd(
    data_ingested_in_gb: f64,
    retention_days: i32,
    is_billable: bool,
) -> f64 {
    if !is_billable || !data_ingested_in_gb.is_finite() || data_ingested_in_gb <= 0.0 {
        return 0.0;
    }
    let effective_days = f64::from(retention_days.max(7));
    data_ingested_in_gb * 0.10 * (effective_days / 15.0)
}

/// Monthly spend alert milestones in USD (`ee/Server/Billing/TelemetrySpendAlertService.ts`).
pub const TELEMETRY_SPEND_ALERT_MILESTONES_USD: &[f64] =
    &[50.0, 200.0, 500.0, 1000.0, 2500.0, 5000.0];

/// Minimum daily spend in USD before a daily 3x spike alert fires.
pub const TELEMETRY_SPEND_SPIKE_MIN_DAILY_USD: f64 = 25.0;

/// Minimum trailing 7-day baseline daily spend in USD for a spike alert.
pub const TELEMETRY_SPEND_SPIKE_MIN_BASELINE_USD: f64 = 1.0;

/// Minimum prior days with positive spend in the trailing 7-day baseline window.
pub const TELEMETRY_SPEND_SPIKE_MIN_BASELINE_DAYS: usize = 3;

/// Spike ratio threshold (`latest_day >= 3x baseline`).
pub const TELEMETRY_SPEND_SPIKE_MULTIPLIER: f64 = 3.0;

/// One daily telemetry billing row input to [`evaluate_telemetry_spend_alert`].
#[derive(Debug, Clone)]
pub struct TelemetrySpendRow {
    /// UTC date string `YYYY-MM-DD`.
    pub utc_day: String,
    /// Product type (`Logs`, `Traces`, `Metrics`, etc.).
    pub product_type: String,
    /// Total cost in USD.
    pub total_cost_in_usd: f64,
}

/// Evaluated spend-alert triggers for a project (`#14484` Finding 1).
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetrySpendEvaluation {
    /// Current UTC month key `YYYY-MM`.
    pub month_key: String,
    /// Total month-to-date cost in USD.
    pub month_to_date_usd: f64,
    /// Highest crossed milestone in USD this month, if any.
    pub milestone_usd: Option<f64>,
    /// Daily spike trigger `(latest_day, latest_day_usd, baseline_daily_usd)`, if any.
    pub spike: Option<(String, f64, f64)>,
    /// Product with the highest month-to-date cost, if any.
    pub top_signal: Option<String>,
}

/// Evaluates monthly milestone and 3x daily spike spend alerts from `rows`
/// (Node's `evaluateTelemetrySpendAlert`, `#14484` Finding 1).
pub fn evaluate_telemetry_spend_alert(
    rows: &[TelemetrySpendRow],
    now: DateTime<Utc>,
) -> TelemetrySpendEvaluation {
    let month_key = now.format("%Y-%m").to_string();
    let month_prefix = format!("{month_key}-");
    let mut cost_by_day: BTreeMap<String, f64> = BTreeMap::new();
    let mut signal_totals: BTreeMap<String, f64> = BTreeMap::new();
    let mut month_to_date_usd = 0.0f64;

    for row in rows {
        if !row.total_cost_in_usd.is_finite() || row.total_cost_in_usd <= 0.0 {
            continue;
        }
        *cost_by_day.entry(row.utc_day.clone()).or_insert(0.0) += row.total_cost_in_usd;
        if row.utc_day.starts_with(&month_prefix) {
            month_to_date_usd += row.total_cost_in_usd;
            *signal_totals.entry(row.product_type.clone()).or_insert(0.0) += row.total_cost_in_usd;
        }
    }

    let milestone_usd = TELEMETRY_SPEND_ALERT_MILESTONES_USD
        .iter()
        .copied()
        .rfind(|&m| month_to_date_usd >= m);

    let top_signal = signal_totals
        .into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(k, _)| k);

    let latest_month_day = cost_by_day
        .keys()
        .rfind(|d| d.starts_with(&month_prefix))
        .cloned();

    let spike = latest_month_day.and_then(|latest_day| {
        let latest_cost = cost_by_day.get(&latest_day).copied().unwrap_or(0.0);
        let latest_date = chrono::NaiveDate::parse_from_str(&latest_day, "%Y-%m-%d").ok()?;
        let window_start = (latest_date - ChronoDuration::days(7))
            .format("%Y-%m-%d")
            .to_string();
        let prior: Vec<f64> = cost_by_day
            .iter()
            .filter(|(d, c)| {
                d.as_str() >= window_start.as_str() && d.as_str() < latest_day.as_str() && **c > 0.0
            })
            .map(|(_, c)| *c)
            .collect();
        if prior.len() < TELEMETRY_SPEND_SPIKE_MIN_BASELINE_DAYS {
            return None;
        }
        let baseline = prior.iter().sum::<f64>() / prior.len() as f64;
        (latest_cost >= TELEMETRY_SPEND_SPIKE_MIN_DAILY_USD
            && baseline >= TELEMETRY_SPEND_SPIKE_MIN_BASELINE_USD
            && latest_cost >= baseline * TELEMETRY_SPEND_SPIKE_MULTIPLIER)
            .then_some((latest_day, latest_cost, baseline))
    });

    TelemetrySpendEvaluation {
        month_key,
        month_to_date_usd,
        milestone_usd,
        spike,
        top_signal,
    }
}

impl PgBillingStore {
    /// Evaluates and emails telemetry spend alerts (`TelemetrySpendAlert.hbs`) to project
    /// owners and `Project.financeAccountingEmail`, deduplicated via `cache` (`#14484` #1).
    pub async fn send_telemetry_spend_alerts_for_project(
        &self,
        project_id: Uuid,
        mailer: &dyn BillingMailer,
        cache: Option<&dyn CacheBackend>,
        dashboard_url: &str,
        now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        let project_meta: Option<(String, Option<String>)> = sqlx::query_as(
            r#"SELECT name, "financeAccountingEmail" FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((project_name, finance_email)) = project_meta else {
            return Ok(0);
        };

        let lookback_start = (now - ChronoDuration::days(40))
            .format("%Y-%m-%d")
            .to_string();
        let db_rows: Vec<(String, String, f64)> = sqlx::query_as(
            r#"SELECT day, "productType", COALESCE("totalCostInUSD"::float8, 0.0)
               FROM "TelemetryUsageBilling"
               WHERE "projectId" = $1 AND day >= $2 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&lookback_start)
        .fetch_all(&self.pool)
        .await?;
        let spend_rows: Vec<TelemetrySpendRow> = db_rows
            .into_iter()
            .map(
                |(utc_day, product_type, total_cost_in_usd)| TelemetrySpendRow {
                    utc_day,
                    product_type,
                    total_cost_in_usd,
                },
            )
            .collect();
        let eval = evaluate_telemetry_spend_alert(&spend_rows, now);
        if eval.milestone_usd.is_none() && eval.spike.is_none() {
            return Ok(0);
        }

        let mut recipients: Vec<String> = self
            .find_project_owners(project_id)
            .await?
            .into_iter()
            .map(|(_, email)| email.to_ascii_lowercase())
            .collect();
        if let Some(fin) = finance_email.as_deref() {
            for addr in parse_email_list(fin) {
                let lower = addr.to_ascii_lowercase();
                if !recipients.contains(&lower) {
                    recipients.push(lower);
                }
            }
        }
        let base = dashboard_url.trim_end_matches('/');
        let usage_link = format!("{base}/dashboard/{project_id}/settings/usage-history");
        let billing_link = format!("{base}/dashboard/{project_id}/settings/billing");
        let mut sent = 0u64;

        let mut alerts: Vec<(String, Duration, String, String)> = Vec::new();
        if let Some(threshold) = eval.milestone_usd {
            let dedup = format!(
                "Billing.TelemetrySpendAlert:milestone:{project_id}:{}:{threshold:.0}",
                eval.month_key
            );
            let subject =
                format!("[{project_name}] Telemetry spend reached ${threshold:.0} this month");
            let summary = format!(
                "{project_name} reached ${:.2} in month-to-date telemetry spend (milestone: ${threshold:.0}).",
                eval.month_to_date_usd
            );
            alerts.push((dedup, Duration::from_secs(45 * 86_400), subject, summary));
        }
        if let Some((day, latest_usd, baseline_usd)) = eval.spike {
            let dedup = format!("Billing.TelemetrySpendAlert:spike:{project_id}:{day}");
            let subject = format!("[{project_name}] Unusual telemetry spend spike on {day}");
            let summary = format!(
                "{project_name} spent ${latest_usd:.2} on {day}, more than 3x its trailing daily average (${baseline_usd:.2})."
            );
            alerts.push((dedup, Duration::from_secs(14 * 86_400), subject, summary));
        }

        for (dedup_key, ttl, subject, summary) in alerts {
            if let Some(c) = cache {
                if c.get(&dedup_key).await.ok().flatten().is_some() {
                    continue;
                }
                let _ = c.set(&dedup_key, "1".to_string(), ttl).await;
            }
            for email in &recipients {
                let mut vars = Map::new();
                vars.insert(
                    "projectName".to_string(),
                    Value::String(project_name.clone()),
                );
                vars.insert("title".to_string(), Value::String(subject.clone()));
                vars.insert("summary".to_string(), Value::String(summary.clone()));
                vars.insert(
                    "monthToDateSpend".to_string(),
                    Value::String(format!("${:.2}", eval.month_to_date_usd)),
                );
                vars.insert(
                    "topSignal".to_string(),
                    Value::String(eval.top_signal.clone().unwrap_or_default()),
                );
                vars.insert("usageLink".to_string(), Value::String(usage_link.clone()));
                vars.insert(
                    "billingLink".to_string(),
                    Value::String(billing_link.clone()),
                );
                let _ = mailer
                    .send_template(
                        email,
                        &subject,
                        "TelemetrySpendAlert.hbs",
                        vars,
                        Some(project_id),
                    )
                    .await;
                sent += 1;
            }
        }
        Ok(sent)
    }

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
