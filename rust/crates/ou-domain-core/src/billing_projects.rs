//! Project billing routes (`#14264`, `#13889`) and auto-recharge helpers wired to
//! `ou_billing::BillingProvider` and Valkey/cache failure state.
//!
//! Matches Node's `ProjectAPI`, `ProjectService` (`changePlan`, `extendTrial`,
//! `adjustBalance`, `deleteOneById`, `onBeforeUpdate` auto-recharge),
//! `BillingInvoiceService` (`getInvoicesForAdmin`, `voidInvoiceForAdmin`),
//! and `NotificationService` (`rechargeBalance`, `rechargeIfBalanceIsLow`,
//! `AutoRechargeStateRequest`).

use crate::projects::pg_service_for_project_delete;
use crate::projects_served_again;
use crate::shown_image_access::enrich_props_for_project;
use crate::state::{CoreDomainState, ProjectRecord};
use crate::{
    assert_credential_can_write, assert_master_admin, assert_permitted_in_project, authenticate,
    holds_any_of, parse_json_object, parse_uuid, DomainError,
};
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::Json;
use chrono::{DateTime, SecondsFormat, TimeZone, Utc};
use ou_billing::{
    BillingError, BillingProvider, ChangePlanRequest, ExtendTrialRequest, InvoiceCharge,
    InvoiceEmailOptions, MarketplaceBalanceRecharge, MarketplaceBalanceType, MeteredPlanPrice,
    MeteredPlanReportOptions, ProductType, ServerMeteredPlan,
};
use ou_cache::CacheBackend;
use ou_db_pg::{find_table, DatabaseRequestType, DeleteBy, PlanType};
use ou_notifications::operator_slack::ProjectDeletedNotice;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// A project's plan, changed and written (`ProjectService.changePlan`,
/// `changeMarketplaceBilledPlan`), as the Enterprise Edition's billing is told of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanChanged {
    /// The project.
    pub project_id: Uuid,
    /// The plan it was on (`paymentProviderPlanId`), when it had one.
    pub from_plan_id: Option<String>,
    /// The plan it is on now.
    pub to_plan_id: String,
    /// The card subscriptions the change replaced and could not cancel: still open at the
    /// payment provider, recorded against the project no more. None for a marketplace-billed
    /// project, which has no card subscriptions.
    pub subscription_ids_pending_cancellation: Vec<String>,
}

/// What the Enterprise Edition's billing does when a project's billing changes here (Node's
/// `ProjectBillingHooks`, which `EnterpriseEdition.getProjectBillingHooks` gave
/// `ProjectService`, and the billing work of `changePlan` itself, which only OneUptime Cloud
/// does). Each is told after the change, and never fails it: what goes wrong is logged where it
/// happens.
#[async_trait]
pub trait ProjectBillingHooks: Send + Sync {
    /// A project's plan was changed, card-billed or marketplace-billed, and the new plan
    /// written (the end of `changePlan` and `changeMarketplaceBilledPlan`): every server works
    /// out its pay-as-you-go answer again (`PayAsYouGoBillingService.invalidate`), replaced
    /// subscriptions that could not be cancelled are raised to the operator
    /// (`alertOnSubscriptionsPendingCancellation`), the owners hear what a downgrade stopped
    /// (`PlanDowngradeOwnerNotice.notifyIfStopped`), and the operator's Slack channel hears of
    /// the change (`sendSubscriptionChangeWebhookSlackNotification`).
    async fn after_plan_change(&self, change: &PlanChanged);

    /// A project billed through the cloud marketplace `billing_marketplace` (as the project's
    /// `billingMarketplace` names it) was moved to the plan `payment_provider_plan_id`
    /// (`afterMarketplacePlanChange`): on Vercel the plan is the resource's billing plan, which
    /// the team sees in its Vercel dashboard, and it follows. The other marketplaces bill the
    /// new plan's per-user price from the next hourly usage report on.
    async fn after_marketplace_plan_change(
        &self,
        project_id: Uuid,
        billing_marketplace: &str,
        payment_provider_plan_id: &str,
    );
}

#[derive(Debug, Clone)]
struct PlanChangeMeteredPlan {
    price: MeteredPlanPrice,
}

#[async_trait]
impl ServerMeteredPlan for PlanChangeMeteredPlan {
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

/// Exact refusal when a non-master-admin attempts to change plan with no payment method
/// (`Errors.BillingService.NO_PAYMENTS_METHODS`).
pub const NO_PAYMENTS_METHODS_MESSAGE: &str = "Payment Method not added. Please go to Project Settings > Billing and Invoices > Billing and add a payment method.";

/// Exact refusal when billing is disabled on admin-invoices / admin-void-invoice
/// (`BILLING_DISABLED_NO_INVOICES_MESSAGE`).
pub const BILLING_DISABLED_NO_INVOICES_MESSAGE: &str =
    "Billing is not enabled on this server, so projects have no invoices.";

/// Exact refusal when the payment provider has no invoice with the requested ID.
pub const ADMIN_INVOICE_NOT_FOUND_MESSAGE: &str =
    "The payment provider has no invoice with this ID. Reload the list, then try again.";

/// Exact refusal when an invoice belongs to a different Stripe customer.
pub const ADMIN_INVOICE_OF_ANOTHER_PROJECT_MESSAGE: &str =
    "This invoice does not belong to this project.";

/// Exact refusal when URL `:id` does not match the authenticated tenant project.
pub const PROJECT_ID_MISMATCH_MESSAGE: &str =
    "Project ID in the URL does not match the project the request is authenticated for";

/// Exact refusal when a non-master-admin tries to pick a custom-pricing plan on a marketplace project.
pub const CUSTOM_PRICING_MARKETPLACE_MESSAGE: &str =
    "This plan is arranged with OneUptime's sales team. Please contact sales to move to it.";

/// Exact refusal when billing is disabled on plan/trial changes (`ProjectBillingRefusals.billingNotEnabled`).
pub const BILLING_NOT_ENABLED_PLAN_MESSAGE: &str =
    "This server does not bill for projects, so there is no plan or trial to change.";

/// Exact refusal when billing is disabled on balance adjustment (`ProjectBillingRefusals.balanceBillingNotEnabled`).
pub const BILLING_NOT_ENABLED_BALANCE_MESSAGE: &str =
    "This server does not bill for projects, so there is no balance to adjust.";

/// Exact refusal when a project has no payment-provider subscription (`ProjectBillingRefusals.noSubscription`).
pub const NO_SUBSCRIPTION_MESSAGE: &str = "This project has no subscription with the payment provider, so nothing was changed or charged. Contact support to set up the project's billing.";

/// Exact refusal when a project has no metered/usage payment-provider subscription
/// (`ProjectBillingRefusals.noUsageSubscription`, `#15578`).
pub const NO_USAGE_SUBSCRIPTION_MESSAGE: &str = "This project has no usage subscription with the payment provider, so nothing was changed or charged. Contact support to set up the project's billing.";

/// Exact refusal when a project has no payment-provider customer (`ProjectBillingRefusals.noCustomer`).
pub const NO_CUSTOMER_MESSAGE: &str = "This project has no customer record with the payment provider, so nothing was changed or charged. Contact support to set up the project's billing.";

/// Exact refusal when attempting direct `Project.paymentProviderPlanId` updates through CRUD.
pub const DIRECT_PLAN_UPDATE_REFUSED_MESSAGE: &str =
    "Project plan cannot be updated directly. Please use the change plan API.";

/// Maximum single manual balance adjustment ($10,000 = 1,000,000 cents).
pub const MAX_BALANCE_ADJUSTMENT_IN_USD_CENTS: i64 = 1_000_000;

/// Maximum project deletion reason length (Node `MAX_DELETION_REASON_LENGTH`).
pub const MAX_DELETION_REASON_LENGTH: usize = 5000;

/// Cache key prefix for the invoice-list freshness marker (`INVOICE_LIST_READ_NAMESPACE`).
pub const INVOICE_LIST_READ_NAMESPACE: &str = "billing-invoice-list-read";

/// Cache key prefix for SMS/Call auto-recharge recent failure cooldown (1 hour).
pub const SMS_OR_CALL_AUTO_RECHARGE_FAILED_PREFIX: &str = "sms-or-call-auto-recharge-failed-";

/// Cache key prefix for AI credit auto-recharge recent failure cooldown (1 hour).
pub const AI_AUTO_RECHARGE_FAILED_PREFIX: &str = "ai-auto-recharge-failed-";

/// TTL for auto-recharge failure cooldown markers (1 hour, matching Node).
pub const AUTO_RECHARGE_FAILURE_TTL: Duration = Duration::from_secs(3600);

/// Formats cents as Node's `getUsdAmountText` (`50.01\u{00A0}USD`, `50\u{00A0}USD`).
pub fn format_usd_amount_text(cents: i64) -> String {
    let sign = if cents < 0 { "-" } else { "" };
    let abs = cents.unsigned_abs();
    let whole = abs / 100;
    let rem = abs % 100;
    if rem == 0 {
        format!("{sign}{whole}\u{00A0}USD")
    } else if rem.is_multiple_of(10) {
        format!("{sign}{whole}.{}\u{00A0}USD", rem / 10)
    } else {
        format!("{sign}{whole}.{rem:02}\u{00A0}USD")
    }
}

/// Maps `BillingError` from `ou-billing` into a `DomainError`.
pub fn billing_error_to_domain(err: BillingError) -> DomainError {
    match err {
        BillingError::NotEnabled => DomainError::BadData(err.to_string()),
        BillingError::BadData(msg)
        | BillingError::PaymentRequired(msg)
        | BillingError::InvalidInput(msg)
        | BillingError::InvalidWebhookSignature(msg) => DomainError::BadData(msg),
        BillingError::ServiceUnavailable(msg) | BillingError::UsageWriteOutcomeUnknown(msg) => {
            DomainError::ServiceUnavailable(msg)
        }
        BillingError::StripeApi { message, .. } => DomainError::BadData(message),
        BillingError::Api(msg) => DomainError::Internal(msg),
        BillingError::RequiresAction { .. }
        | BillingError::SubscriptionStatusCursorMissing { .. } => {
            DomainError::BadData(err.to_string())
        }
    }
}

fn data_object(payload: &Map<String, Value>) -> &Map<String, Value> {
    payload
        .get("data")
        .and_then(Value::as_object)
        .unwrap_or(payload)
}

async fn forget_invoice_list_cache(state: &CoreDomainState, project_id: &str) {
    let Some(cache) = state.cache.as_ref() else {
        return;
    };
    let key = format!(
        "{INVOICE_LIST_READ_NAMESPACE}-{}",
        project_id.to_ascii_lowercase()
    );
    let _ = cache.delete(&key).await;
}

/// Computes `AutoRechargeState` (`Off`, `Ready`, `Failed`) for a project's SMS/Call
/// balance from its Project settings and the cache's failure marker (#13889, #14264).
pub async fn compute_sms_or_call_auto_recharge_state(
    state: &CoreDomainState,
    project: &ProjectRecord,
) -> &'static str {
    if !state.config.billing_enabled {
        return "Off";
    }
    if !project.enable_auto_recharge_sms_or_call_balance
        || project.auto_recharge_sms_or_call_by_balance_in_usd <= 0
        || project.auto_recharge_sms_or_call_when_current_balance_falls_in_usd <= 0
    {
        return "Off";
    }
    if let Some(cache) = state.cache.as_ref() {
        let key = format!(
            "{SMS_OR_CALL_AUTO_RECHARGE_FAILED_PREFIX}{}",
            project.id.to_ascii_lowercase()
        );
        if matches!(cache.get(&key).await, Ok(Some(_))) {
            return "Failed";
        }
    }
    "Ready"
}

/// Records an auto-recharge failure marker in cache for 1 hour.
pub async fn mark_auto_recharge_failed(
    cache: Option<&Arc<dyn CacheBackend>>,
    prefix: &str,
    project_id: &str,
) {
    let Some(cache) = cache else {
        return;
    };
    let key = format!("{prefix}{}", project_id.to_ascii_lowercase());
    let _ = cache
        .set(&key, "1".to_string(), AUTO_RECHARGE_FAILURE_TTL)
        .await;
}

/// Clears any auto-recharge failure marker in cache after a successful recharge.
pub async fn clear_auto_recharge_failed(
    cache: Option<&Arc<dyn CacheBackend>>,
    prefix: &str,
    project_id: &str,
) {
    let Some(cache) = cache else {
        return;
    };
    let key = format!("{prefix}{}", project_id.to_ascii_lowercase());
    let _ = cache.delete(&key).await;
}

/// Charges a customer for a manual SMS/Call balance recharge (`NotificationService.rechargeBalance`)
/// when billing is enabled and a `BillingProvider` is wired, updating the project's balance
/// and clearing any auto-recharge failure marker and owner warning flags.
pub async fn recharge_sms_or_call_balance(
    state: &CoreDomainState,
    project_id: &str,
    amount_in_usd: f64,
) -> Result<(), DomainError> {
    let provider = state
        .billing_service()
        .provider()
        .map_err(billing_error_to_domain)?
        .clone();
    let project = state
        .store
        .get_project(project_id)
        .await?
        .ok_or_else(|| DomainError::BadData("Project not found".to_string()))?;
    if project
        .billing_marketplace
        .as_deref()
        .is_some_and(|m| !m.trim().is_empty())
    {
        provider
            .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                project_id,
                balance_type: MarketplaceBalanceType::SmsOrCall,
                amount_in_usd,
                is_automatic: false,
            })
            .await
            .map_err(billing_error_to_domain)?;
    } else {
        let customer_id = project
            .payment_provider_customer_id
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| DomainError::BadData(NO_CUSTOMER_MESSAGE.to_string()))?;

        if !provider
            .has_payment_methods(customer_id)
            .await
            .map_err(billing_error_to_domain)?
        {
            return Err(DomainError::BadData(
                NO_PAYMENTS_METHODS_MESSAGE.to_string(),
            ));
        }

        let mut recipients: Vec<String> = Vec::new();
        if let Some(email) = project
            .finance_accounting_email
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            recipients.push(email.to_string());
        }
        let recipient_refs: Vec<&str> = recipients.iter().map(String::as_str).collect();
        let email_opts = project
            .send_invoices_by_email
            .then_some(InvoiceEmailOptions {
                send_invoice_by_email: true,
                recipient_emails: &recipient_refs,
                project_id: Some(project_id),
            });

        provider
            .generate_invoice_and_charge_customer_with_email(
                InvoiceCharge {
                    customer_id,
                    item_text: "SMS & Call Balance Recharge",
                    amount_in_usd,
                },
                email_opts,
            )
            .await
            .map_err(billing_error_to_domain)?;
    }

    let added_cents = (amount_in_usd * 100.0).round() as i64;
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        sqlx::query(
            r#"UPDATE "Project"
               SET "smsOrCallCurrentBalanceInUSDCents" = LEAST(2147483647, GREATEST(-2147483648, COALESCE("smsOrCallCurrentBalanceInUSDCents", 0)::bigint + $2))::int4,
                   "lowCallAndSMSBalanceNotificationSentToOwners" = false,
                   "failedCallAndSMSBalanceChargeNotificationSentToOwners" = false,
                   "notEnabledSmsOrCallNotificationSentToOwners" = false,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(added_cents)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        let new_balance = project
            .sms_or_call_balance_cents
            .saturating_add(added_cents)
            .clamp(i64::from(i32::MIN), i64::from(i32::MAX));
        state
            .store
            .set_project_balance_and_reset_flags(project_id, "SmsOrCall", new_balance, true)
            .await?;
    }
    clear_auto_recharge_failed(
        state.cache.as_ref(),
        SMS_OR_CALL_AUTO_RECHARGE_FAILED_PREFIX,
        project_id,
    )
    .await;
    Ok(())
}

/// Charges a project via `BillingProvider` if its balance is below the configured threshold
/// (`NotificationService.rechargeIfBalanceIsLow` / `AIBillingService.rechargeIfBalanceIsLow`),
/// returning the added USD cents if a charge occurred, or `Ok(None)` if no recharge was needed.
#[allow(clippy::too_many_arguments)]
pub async fn recharge_if_balance_is_low(
    provider: &dyn BillingProvider,
    cache: Option<&Arc<dyn CacheBackend>>,
    project_id: &str,
    customer_id: Option<&str>,
    current_balance_cents: i64,
    recharge_by_usd: i64,
    when_falls_below_usd: i64,
    item_text: &str,
    failure_prefix: &str,
    ignore_recent_failure: bool,
) -> Result<Option<i64>, DomainError> {
    if recharge_by_usd <= 0 || when_falls_below_usd <= 0 {
        return Ok(None);
    }
    let threshold_cents = when_falls_below_usd.saturating_mul(100);
    if current_balance_cents >= threshold_cents {
        return Ok(None);
    }
    if !ignore_recent_failure {
        if let Some(cache) = cache {
            let key = format!("{failure_prefix}{}", project_id.to_ascii_lowercase());
            if matches!(cache.get(&key).await, Ok(Some(_))) {
                return Ok(None);
            }
        }
    }
    let customer_id = customer_id
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_CUSTOMER_MESSAGE.to_string()))?;

    let charge_result = provider
        .generate_invoice_and_charge_customer(InvoiceCharge {
            customer_id,
            item_text,
            amount_in_usd: recharge_by_usd as f64,
        })
        .await;
    match charge_result {
        Ok(()) => {
            clear_auto_recharge_failed(cache, failure_prefix, project_id).await;
            Ok(Some(recharge_by_usd.saturating_mul(100)))
        }
        Err(err) => {
            mark_auto_recharge_failed(cache, failure_prefix, project_id).await;
            Err(billing_error_to_domain(err))
        }
    }
}

/// Reads one subscription's status from the payment provider after a plan change, logging and
/// returning `None` on failure so an unread status leaves the existing column untouched
/// (Node's `ProjectService.findSubscriptionStatus`, `#15578`).
async fn find_subscription_status(
    provider: &dyn BillingProvider,
    subscription_id: &str,
) -> Option<String> {
    match provider.get_subscription_status(subscription_id).await {
        Ok(status) => Some(status.as_str().to_string()),
        Err(err) => {
            tracing::error!(
                subscription_id,
                error = %err,
                "Failed to read subscription status from payment provider after plan change"
            );
            None
        }
    }
}

/// Optional `endTrialAt` parsed from request `data`:
/// - absent -> `Ok(None)` (caller omitted `endTrialAt`; carry over project's existing trial)
/// - `null` -> `Ok(Some(None))` (caller explicitly cleared the trial)
/// - RFC 3339 date string -> `Ok(Some(Some(dt)))`
fn parse_optional_end_trial_at(
    data: &Map<String, Value>,
) -> Result<Option<Option<DateTime<Utc>>>, DomainError> {
    let Some(raw) = data.get("endTrialAt") else {
        return Ok(None);
    };
    if raw.is_null() {
        return Ok(Some(None));
    }
    let text = raw
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Trial end date is not a valid date".to_string()))?;
    let parsed = DateTime::parse_from_rfc3339(text)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| DomainError::BadData("Trial end date is not a valid date".to_string()))?;
    Ok(Some(Some(parsed)))
}

fn lookup_target_plan<'a>(
    state: &'a CoreDomainState,
    payment_provider_plan_id: &str,
) -> Result<(&'a ou_billing::SubscriptionPlan, PlanType, bool), DomainError> {
    let Some(target_plan) = state.subscription_plans.by_id(payment_provider_plan_id) else {
        let names: Vec<&str> = state
            .subscription_plans
            .plans()
            .iter()
            .map(|p| p.name())
            .collect();
        let listed = if names.is_empty() {
            "none".to_string()
        } else {
            names.join(", ")
        };
        return Err(DomainError::BadData(format!(
            "That plan is not one this server offers, so nothing was changed or charged. Choose one of these plans: {listed}."
        )));
    };
    let new_plan_type = PlanType::parse(target_plan.name())
        .ok_or_else(|| DomainError::BadData(format!("Unknown plan '{}'.", target_plan.name())))?;
    let is_yearly = state
        .subscription_plans
        .is_yearly_plan(payment_provider_plan_id);
    Ok((target_plan, new_plan_type, is_yearly))
}

async fn change_marketplace_project_plan(
    state: &CoreDomainState,
    mut project: ProjectRecord,
    pid: Uuid,
    project_id: &str,
    from_plan_id: Option<String>,
    payment_provider_plan_id: &str,
    marketplace: &str,
) -> Result<(), DomainError> {
    let (_target_plan, new_plan_type, is_yearly) =
        lookup_target_plan(state, payment_provider_plan_id)?;
    if project.payment_provider_plan_id.as_deref() == Some(payment_provider_plan_id)
        || (project.plan == PlanType::Free && new_plan_type == PlanType::Free)
    {
        return Err(DomainError::BadData(
            "This project is already on that plan.".to_string(),
        ));
    }
    let marketplace_seats = u64::try_from(
        project
            .payment_provider_subscription_seats
            .unwrap_or(1)
            .max(1),
    )
    .unwrap_or(1);
    if let Some(pool) = state.store.pg_pool() {
        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderPlanId" = $2,
                   "planName" = $3,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(payment_provider_plan_id)
        .bind(new_plan_type.as_str())
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
    } else {
        project.payment_provider_plan_id = Some(payment_provider_plan_id.to_string());
        project.plan = new_plan_type;
        project.is_yearly = is_yearly;
        state.store.upsert_project(project).await?;
    }
    state.auth.forget_current_plan(project_id).await;
    if let Some(pool) = state.store.pg_pool() {
        state
            .saas_analytics
            .on_plan_changed(
                pool,
                &state.subscription_plans,
                pid,
                from_plan_id.as_deref(),
                payment_provider_plan_id,
                marketplace_seats,
            )
            .await;
    }
    // What every plan change tells people, then the marketplace billing in the Enterprise
    // Edition hears of it (Node's `changeMarketplaceBilledPlan`): on Vercel the resource's
    // plan follows.
    if let Some(hooks) = &state.project_billing_hooks {
        hooks
            .after_plan_change(&PlanChanged {
                project_id: pid,
                from_plan_id,
                to_plan_id: payment_provider_plan_id.to_string(),
                subscription_ids_pending_cancellation: Vec::new(),
            })
            .await;
        hooks
            .after_marketplace_plan_change(pid, marketplace, payment_provider_plan_id)
            .await;
    }
    Ok(())
}

/// Stored seats when positive, else the project's unique team member count (Node's
/// `ProjectService.changePlan`, `#15578`).
async fn resolve_project_subscription_seats(
    state: &CoreDomainState,
    project: &ProjectRecord,
    pid: Uuid,
    project_id: &str,
) -> Result<u64, DomainError> {
    match project.payment_provider_subscription_seats {
        Some(stored) if stored > 0 => Ok(u64::try_from(stored).unwrap_or(0)),
        _ => {
            if let Some(pool) = state.store.pg_pool() {
                let count: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(DISTINCT "userId")::bigint
                       FROM "TeamMember"
                       WHERE "projectId" = $1
                         AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .fetch_one(pool)
                .await
                .map_err(|e| DomainError::Internal(e.to_string()))?;
                Ok(u64::try_from(count.max(0)).unwrap_or(0))
            } else {
                let members = state.store.list_team_members_in_project(project_id).await?;
                let distinct: HashSet<String> = members
                    .into_iter()
                    .filter_map(|m| m.user_id.map(|u| u.to_ascii_lowercase()))
                    .collect();
                Ok(u64::try_from(distinct.len()).unwrap_or(0))
            }
        }
    }
}

struct PersistedPlanChange<'a> {
    pid: Uuid,
    project_id: &'a str,
    from_plan_id: Option<String>,
    payment_provider_plan_id: &'a str,
    new_plan_type: PlanType,
    is_yearly: bool,
    next_sub_id: String,
    next_metered_sub_id: String,
    seats: u64,
    subscription_state: Option<String>,
    metered_subscription_state: Option<String>,
    next_trial_end_dt: Option<DateTime<Utc>>,
    pending_cancellation: Vec<String>,
}

async fn persist_plan_change_and_notify(
    state: &CoreDomainState,
    mut project: ProjectRecord,
    change: PersistedPlanChange<'_>,
) -> Result<(), DomainError> {
    let seats_i32 = i32::try_from(change.seats).unwrap_or(i32::MAX);
    if let Some(pool) = state.store.pg_pool() {
        let may_serve = projects_served_again::may_serve_again(
            None,
            change.subscription_state.as_deref().map(Some),
            change.metered_subscription_state.as_deref().map(Some),
        );
        let served_before =
            projects_served_again::read_served_before(pool, &[change.pid], may_serve).await;

        sqlx::query(
            r#"UPDATE "Project"
               SET "paymentProviderPlanId" = $2,
                   "planName" = $3,
                   "paymentProviderSubscriptionId" = $4,
                   "paymentProviderMeteredSubscriptionId" = $5,
                   "paymentProviderSubscriptionSeats" = $6,
                   "paymentProviderSubscriptionStatus" = COALESCE($7, "paymentProviderSubscriptionStatus"),
                   "paymentProviderMeteredSubscriptionStatus" = COALESCE($8, "paymentProviderMeteredSubscriptionStatus"),
                   "trialEndsAt" = COALESCE($9, "trialEndsAt"),
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(change.pid)
        .bind(change.payment_provider_plan_id)
        .bind(change.new_plan_type.as_str())
        .bind(&change.next_sub_id)
        .bind(&change.next_metered_sub_id)
        .bind(seats_i32)
        .bind(change.subscription_state.as_deref())
        .bind(change.metered_subscription_state.as_deref())
        .bind(change.next_trial_end_dt)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        projects_served_again::resume(
            pool,
            state.cache.as_deref(),
            &[change.pid],
            served_before.as_ref(),
        )
        .await;
    } else {
        project.payment_provider_plan_id = Some(change.payment_provider_plan_id.to_string());
        project.plan = change.new_plan_type;
        project.is_yearly = change.is_yearly;
        project.payment_provider_subscription_id = Some(change.next_sub_id);
        project.payment_provider_metered_subscription_id = Some(change.next_metered_sub_id);
        project.payment_provider_subscription_seats = Some(seats_i32);
        if let Some(status) = change.subscription_state {
            project.payment_provider_subscription_status = Some(status);
        }
        if let Some(status) = change.metered_subscription_state {
            project.payment_provider_metered_subscription_status = Some(status);
        }
        if let Some(trial_end) = change.next_trial_end_dt {
            project.trial_ends_at_ms = Some(trial_end.timestamp_millis());
        }
        state.store.upsert_project(project).await?;
    }
    // The new plan applies to this server's next request (`forgetCurrentPlan`), and what a
    // plan change tells people is the Enterprise Edition's billing's to tell.
    state.auth.forget_current_plan(change.project_id).await;
    if let Some(pool) = state.store.pg_pool() {
        state
            .saas_analytics
            .on_plan_changed(
                pool,
                &state.subscription_plans,
                change.pid,
                change.from_plan_id.as_deref(),
                change.payment_provider_plan_id,
                change.seats.max(1),
            )
            .await;
    }
    if let Some(hooks) = &state.project_billing_hooks {
        hooks
            .after_plan_change(&PlanChanged {
                project_id: change.pid,
                from_plan_id: change.from_plan_id,
                to_plan_id: change.payment_provider_plan_id.to_string(),
                subscription_ids_pending_cancellation: change.pending_cancellation,
            })
            .await;
    }
    Ok(())
}

async fn perform_change_plan(
    state: &CoreDomainState,
    project_id: &str,
    payment_provider_plan_id: &str,
    end_trial_at: Option<Option<DateTime<Utc>>>,
    require_payment_method: bool,
) -> Result<(), DomainError> {
    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            BILLING_NOT_ENABLED_PLAN_MESSAGE.to_string(),
        ));
    }
    let project = state
        .store
        .get_project(project_id)
        .await?
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "Project {project_id} is not on this server any more, so nothing was changed or charged."
            ))
        })?;

    // The plan it moves from, for the owners' notice of what the move stopped.
    let from_plan_id = project.payment_provider_plan_id.clone();
    let pid = Uuid::parse_str(project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;

    if let Some(marketplace) = project.billing_marketplace.clone() {
        return change_marketplace_project_plan(
            state,
            project,
            pid,
            project_id,
            from_plan_id,
            payment_provider_plan_id,
            &marketplace,
        )
        .await;
    }

    let (target_plan, new_plan_type, is_yearly) =
        lookup_target_plan(state, payment_provider_plan_id)?;
    if project.payment_provider_plan_id.as_deref() == Some(payment_provider_plan_id)
        || (project.plan == PlanType::Free && new_plan_type == PlanType::Free)
    {
        return Err(DomainError::BadData(
            "This project is already on that plan.".to_string(),
        ));
    }

    let subscription_id = project
        .payment_provider_subscription_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_SUBSCRIPTION_MESSAGE.to_string()))?;

    let metered_subscription_id = project
        .payment_provider_metered_subscription_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_USAGE_SUBSCRIPTION_MESSAGE.to_string()))?;

    let customer_id = project
        .payment_provider_customer_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_CUSTOMER_MESSAGE.to_string()))?;

    let provider = state
        .billing_service()
        .provider()
        .map_err(billing_error_to_domain)?
        .clone();

    if require_payment_method {
        let has_methods = provider
            .has_payment_methods(customer_id)
            .await
            .map_err(billing_error_to_domain)?;
        if !has_methods {
            return Err(DomainError::BadData(
                NO_PAYMENTS_METHODS_MESSAGE.to_string(),
            ));
        }
    }

    let seats = resolve_project_subscription_seats(state, &project, pid, project_id).await?;

    let billing_svc = state.billing_service();
    let metered_plans: Vec<Arc<dyn ServerMeteredPlan>> = ProductType::ALL
        .into_iter()
        .map(|pt| {
            Arc::new(PlanChangeMeteredPlan {
                price: billing_svc.metered_plan(pt),
            }) as Arc<dyn ServerMeteredPlan>
        })
        .collect();
    let existing_trial_end = project
        .trial_ends_at_ms
        .and_then(DateTime::<Utc>::from_timestamp_millis);
    let requested_end_trial_at: Option<DateTime<Utc>> = match end_trial_at {
        Some(explicit) => explicit,
        None => existing_trial_end,
    };

    let (next_sub_id, next_metered_sub_id, provider_trial_end, pending_cancellation) =
        match provider
            .change_plan_full(ChangePlanRequest {
                project_id,
                subscription_id,
                metered_subscription_id: Some(metered_subscription_id),
                server_metered_plans: &metered_plans,
                new_plan: target_plan,
                quantity: seats,
                is_yearly,
                end_trial_at: requested_end_trial_at,
                require_payment_method,
            })
            .await
        {
            Ok(outcome) => (
                outcome.subscription_id,
                outcome.metered_subscription_id,
                outcome.trial_ends_at,
                outcome.subscription_ids_pending_cancellation,
            ),
            Err(BillingError::NotEnabled) => {
                let current_items = provider
                    .get_subscription_items(subscription_id)
                    .await
                    .map_err(billing_error_to_domain)?;
                let updated = provider
                    .change_plan(subscription_id, &current_items, payment_provider_plan_id)
                    .await
                    .map_err(billing_error_to_domain)?;
                if seats > 1 {
                    provider
                        .change_quantity(&updated.id, seats, payment_provider_plan_id)
                        .await
                        .map_err(billing_error_to_domain)?;
                }
                let trial_end_dt = updated
                    .trial_end
                    .and_then(|secs| Utc.timestamp_opt(secs, 0).single());
                (
                    updated.id,
                    metered_subscription_id.to_string(),
                    trial_end_dt,
                    Vec::new(),
                )
            }
            Err(err) => return Err(billing_error_to_domain(err)),
        };

    // Read both subscriptions' statuses back from the payment provider (`findSubscriptionStatus`)
    // and write each column only when read (`#15578`).
    let subscription_state = find_subscription_status(provider.as_ref(), &next_sub_id).await;
    let metered_subscription_state =
        find_subscription_status(provider.as_ref(), &next_metered_sub_id).await;

    // Provider's trial end wins over the one sent; with neither, a row still claiming a future
    // trial is closed now, while a row with no trial or a past trial is left alone (`#15578`).
    let now = DateTime::<Utc>::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now);
    let next_trial_end_dt: Option<DateTime<Utc>> =
        if let Some(trial_end) = provider_trial_end.or(requested_end_trial_at) {
            Some(trial_end)
        } else if existing_trial_end.is_some_and(|existing| existing > now) {
            Some(now)
        } else {
            None
        };

    persist_plan_change_and_notify(
        state,
        project,
        PersistedPlanChange {
            pid,
            project_id,
            from_plan_id,
            payment_provider_plan_id,
            new_plan_type,
            is_yearly,
            next_sub_id,
            next_metered_sub_id,
            seats,
            subscription_state,
            metered_subscription_state,
            next_trial_end_dt,
            pending_cancellation,
        },
    )
    .await
}

/// `PUT /api/project/:id/change-plan` (`ProjectAPI`, #14264).
pub(crate) async fn change_plan(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            BILLING_NOT_ENABLED_PLAN_MESSAGE.to_string(),
        ));
    }

    let tenant_matches = props
        .tenant_id
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case(&project_id));
    if !tenant_matches {
        return Err(DomainError::BadData(
            PROJECT_ID_MISMATCH_MESSAGE.to_string(),
        ));
    }

    let data = data_object(&payload);
    let payment_provider_plan_id = data
        .get("paymentProviderPlanId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Plan ID is required to change plan".to_string()))?;

    let project = state
        .store
        .get_project(&project_id)
        .await?
        .ok_or_else(|| DomainError::BadData("Project not found".to_string()))?;

    let is_master_admin = props.is_master_admin;
    let has_billing_perm = holds_any_of(
        &props,
        &project_id,
        &["ProjectOwner", "ManageProjectBilling"],
    );
    if !has_billing_perm && !is_master_admin {
        return Err(DomainError::BadData(
            "You need ProjectOwner or ManageProjectBilling permission to change project plan"
                .to_string(),
        ));
    }

    if project.billing_marketplace.is_some() {
        if state
            .subscription_plans
            .is_custom_pricing_plan(payment_provider_plan_id)
            && !is_master_admin
        {
            return Err(DomainError::BadData(
                CUSTOM_PRICING_MARKETPLACE_MESSAGE.to_string(),
            ));
        }
    } else if project
        .payment_provider_customer_id
        .as_deref()
        .is_none_or(|s| s.trim().is_empty())
    {
        return Err(DomainError::BadData(
            "Payment Provider customer not found".to_string(),
        ));
    }

    let end_trial_at = parse_optional_end_trial_at(data)?;
    perform_change_plan(
        &state,
        &project_id,
        payment_provider_plan_id,
        end_trial_at,
        !is_master_admin,
    )
    .await?;

    Ok(Json(json!({})))
}

/// `PUT /api/project/:id/admin-change-plan` (`ProjectAPI`, #14264).
pub(crate) async fn admin_change_plan(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            "Billing is not enabled for this server".to_string(),
        ));
    }

    let data = data_object(&payload);
    let payment_provider_plan_id = data
        .get("paymentProviderPlanId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Plan ID is required to change plan".to_string()))?;

    let end_trial_at = parse_optional_end_trial_at(data)?;
    perform_change_plan(
        &state,
        &project_id,
        payment_provider_plan_id,
        end_trial_at,
        false,
    )
    .await?;
    Ok(Json(json!({})))
}

struct VoidOpenInvoicesOutcome {
    voided_invoice_ids: Vec<String>,
    failed_to_void: Vec<Value>,
    error: Option<String>,
}

async fn void_open_invoices_for_trial_extension(
    state: &CoreDomainState,
    provider: &dyn BillingProvider,
    project_id: &str,
    customer_id: Option<&str>,
) -> VoidOpenInvoicesOutcome {
    let mut outcome = VoidOpenInvoicesOutcome {
        voided_invoice_ids: Vec::new(),
        failed_to_void: Vec::new(),
        error: None,
    };
    let Some(cid) = customer_id.filter(|s| !s.trim().is_empty()) else {
        return outcome;
    };
    match provider.get_invoices(cid).await {
        Ok(invoices) => {
            for inv in invoices.into_iter().filter(|i| i.status == "open") {
                match provider.void_invoice(&inv.id).await {
                    Ok(()) => {
                        if let Err(err) = state
                            .store
                            .update_billing_invoice_status(project_id, &inv.id, "void")
                            .await
                        {
                            tracing::error!(
                                project_id = %project_id,
                                invoice_id = %inv.id,
                                error = %err,
                                "Stripe voided invoice but local DB status update failed"
                            );
                            let mut entry = Map::new();
                            entry.insert("invoiceId".to_string(), json!(inv.id));
                            if let Some(num) = inv.invoice_number {
                                entry.insert("invoiceNumber".to_string(), json!(num));
                            }
                            entry.insert(
                                "error".to_string(),
                                json!(format!(
                                    "Invoice was voided at Stripe, but updating local status failed: {err}"
                                )),
                            );
                            outcome.failed_to_void.push(Value::Object(entry));
                        } else {
                            outcome.voided_invoice_ids.push(inv.id);
                        }
                    }
                    Err(err) => {
                        let mut entry = Map::new();
                        entry.insert("invoiceId".to_string(), json!(inv.id));
                        if let Some(num) = inv.invoice_number {
                            entry.insert("invoiceNumber".to_string(), json!(num));
                        }
                        entry.insert("error".to_string(), json!(err.to_string()));
                        outcome.failed_to_void.push(Value::Object(entry));
                    }
                }
            }
            if !outcome.voided_invoice_ids.is_empty() {
                forget_invoice_list_cache(state, project_id).await;
            }
        }
        Err(err) => {
            tracing::error!(
                project_id = %project_id,
                error = %err,
                "Could not read the project's open invoices to void them"
            );
            outcome.error = Some(err.to_string());
        }
    }
    outcome
}

/// `PUT /api/project/:id/extend-trial` (`ProjectAPI`, #14264).
pub(crate) async fn extend_trial(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            "Billing is not enabled for this server".to_string(),
        ));
    }

    let data = data_object(&payload);
    let trial_ends_at_raw = data.get("trialEndsAt").ok_or_else(|| {
        DomainError::BadData("Trial end date is required to extend the trial".to_string())
    })?;
    let trial_ends_at_str = trial_ends_at_raw
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Trial end date is not a valid date".to_string()))?;
    let parsed_end = DateTime::parse_from_rfc3339(trial_ends_at_str)
        .map(|dt| dt.with_timezone(&Utc))
        .map_err(|_| DomainError::BadData("Trial end date is not a valid date".to_string()))?;

    let void_open_invoices = match data.get("voidOpenInvoices") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(_) => {
            return Err(DomainError::BadData(
                "voidOpenInvoices must be a boolean".to_string(),
            ))
        }
    };

    let now_ms = state.now_ms();
    let now_unix = now_ms / 1_000;
    let now_dt = DateTime::<Utc>::from_timestamp_millis(now_ms).unwrap_or_else(Utc::now);
    let target_ms = parsed_end.timestamp_millis();
    if target_ms <= now_ms {
        return Err(DomainError::BadData(
            "Trial end date must be in the future".to_string(),
        ));
    }

    let mut project = state
        .store
        .get_project(&project_id)
        .await?
        .ok_or_else(|| {
            DomainError::BadData(format!(
                "Project {project_id} is not on this server any more, so nothing was changed or charged."
            ))
        })?;

    let provider = state
        .billing_service()
        .provider()
        .map_err(billing_error_to_domain)?
        .clone();

    let subscription_id = project
        .payment_provider_subscription_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_SUBSCRIPTION_MESSAGE.to_string()))?
        .to_string();

    let metered_subscription_id = project
        .payment_provider_metered_subscription_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_USAGE_SUBSCRIPTION_MESSAGE.to_string()))?
        .to_string();

    let (new_trial_end_dt, used_exact_date_api) = match provider
        .extend_trial_to_date(ExtendTrialRequest {
            subscription_id: &subscription_id,
            metered_subscription_id: Some(&metered_subscription_id),
            trial_ends_at: parsed_end,
            now: now_dt,
        })
        .await
    {
        Ok(()) => (parsed_end, true),
        Err(BillingError::NotEnabled) => {
            let delta_secs = (target_ms - now_ms + 999) / 1_000;
            let trial_days =
                u32::try_from(((delta_secs + 86_399) / 86_400).max(1)).unwrap_or(u32::MAX);
            let new_trial_end_unix = provider
                .extend_trial(&subscription_id, trial_days, now_unix)
                .await
                .map_err(billing_error_to_domain)?;
            provider
                .extend_trial(&metered_subscription_id, trial_days, now_unix)
                .await
                .map_err(billing_error_to_domain)?;
            let dt = Utc
                .timestamp_opt(new_trial_end_unix, 0)
                .single()
                .unwrap_or(parsed_end);
            (dt, false)
        }
        Err(err) => return Err(billing_error_to_domain(err)),
    };

    let customer_id = project.payment_provider_customer_id.clone();
    let previous_trial_ends_at = project
        .trial_ends_at_ms
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .map(|dt| dt.to_rfc3339_opts(SecondsFormat::Millis, true))
        .unwrap_or_else(|| "none".to_string());

    let void_outcome = if void_open_invoices {
        void_open_invoices_for_trial_extension(
            &state,
            provider.as_ref(),
            &project_id,
            customer_id.as_deref(),
        )
        .await
    } else {
        VoidOpenInvoicesOutcome {
            voided_invoice_ids: Vec::new(),
            failed_to_void: Vec::new(),
            error: None,
        }
    };

    let (subscription_status, metered_subscription_status) = if used_exact_date_api {
        let sub = find_subscription_status(provider.as_ref(), &subscription_id)
            .await
            .unwrap_or_else(|| "trialing".to_string());
        let metered = find_subscription_status(provider.as_ref(), &metered_subscription_id)
            .await
            .unwrap_or_else(|| "trialing".to_string());
        (sub, metered)
    } else {
        ("trialing".to_string(), "trialing".to_string())
    };

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let may_serve = projects_served_again::may_serve_again(
            None,
            Some(Some(subscription_status.as_str())),
            Some(Some(metered_subscription_status.as_str())),
        );
        let served_before =
            projects_served_again::read_served_before(pool, &[pid], may_serve).await;

        sqlx::query(
            r#"UPDATE "Project"
               SET "trialEndsAt" = $2,
                   "paymentProviderSubscriptionStatus" = $3,
                   "paymentProviderMeteredSubscriptionStatus" = $4,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(pid)
        .bind(new_trial_end_dt)
        .bind(&subscription_status)
        .bind(&metered_subscription_status)
        .execute(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        projects_served_again::resume(pool, state.cache.as_deref(), &[pid], served_before.as_ref())
            .await;
    } else {
        project.trial_ends_at_ms = Some(new_trial_end_dt.timestamp_millis());
        project.payment_provider_subscription_status = Some(subscription_status);
        project.payment_provider_metered_subscription_status = Some(metered_subscription_status);
        state.store.upsert_project(project).await?;
    }

    state.auth.forget_current_plan(&project_id).await;

    tracing::info!(
        project_id = %project_id,
        previous_trial_ends_at = %previous_trial_ends_at,
        trial_ends_at = %new_trial_end_dt.to_rfc3339_opts(SecondsFormat::Millis, true),
        extended_by_user_id = props.user_id.map(|u| u.to_string()).as_deref().unwrap_or("unknown"),
        void_open_invoices,
        voided_count = void_outcome.voided_invoice_ids.len(),
        failed_count = void_outcome.failed_to_void.len(),
        "Trial extended by master admin"
    );

    let mut answer = Map::new();
    answer.insert(
        "voidedInvoiceIds".to_string(),
        json!(void_outcome.voided_invoice_ids),
    );
    answer.insert(
        "failedToVoidInvoices".to_string(),
        json!(void_outcome.failed_to_void),
    );
    if let Some(err) = void_outcome.error {
        answer.insert("voidOpenInvoicesError".to_string(), json!(err));
    }
    Ok(Json(Value::Object(answer)))
}

/// `PUT /api/project/:id/adjust-balance` (`ProjectAPI`, #14264).
pub(crate) async fn adjust_balance(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            BILLING_NOT_ENABLED_BALANCE_MESSAGE.to_string(),
        ));
    }

    let data = data_object(&payload);
    let balance_type = data
        .get("balanceType")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "SmsOrCall" | "AI"))
        .ok_or_else(|| {
            DomainError::BadData("Balance type must be one of: SmsOrCall, AI".to_string())
        })?;

    let adjustment_type = data
        .get("adjustmentType")
        .and_then(Value::as_str)
        .filter(|s| matches!(*s, "Add" | "Deduct" | "Set"))
        .ok_or_else(|| {
            DomainError::BadData("Adjustment type must be one of: Add, Deduct, Set".to_string())
        })?;

    let amount_usd = match data.get("amountInUSD") {
        Some(Value::Number(n)) => n
            .as_f64()
            .filter(|v| v.is_finite())
            .ok_or_else(|| DomainError::BadData("Amount is not a valid number".to_string()))?,
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err(DomainError::BadData(
                    "Amount is not a valid number".to_string(),
                ));
            }
            trimmed
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .ok_or_else(|| DomainError::BadData("Amount is not a valid number".to_string()))?
        }
        _ => {
            return Err(DomainError::BadData(
                "Amount is not a valid number".to_string(),
            ))
        }
    };

    let reason = data
        .get("reason")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            DomainError::BadData("A reason is required to adjust the balance".to_string())
        })?;

    let amount_cents = (amount_usd * 100.0).round() as i64;
    if amount_cents < 0 {
        return Err(DomainError::BadData(
            "The amount is below zero, so the balance was not changed. Enter a positive amount, and choose Deduct to take it away."
                .to_string(),
        ));
    }
    if adjustment_type != "Set" && amount_cents == 0 {
        return Err(DomainError::BadData(
            "The amount is zero, so there is nothing to add or deduct. Enter an amount above zero."
                .to_string(),
        ));
    }
    if amount_cents > MAX_BALANCE_ADJUSTMENT_IN_USD_CENTS {
        let limit = format_usd_amount_text(MAX_BALANCE_ADJUSTMENT_IN_USD_CENTS);
        return Err(DomainError::BadData(format!(
            "The balance was not changed: one adjustment can be {limit} at most. Adjust it in steps of {limit} or less."
        )));
    }

    let (previous_balance, new_balance) = if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let mut tx = pool
            .begin()
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let bal_col = if balance_type == "AI" {
            "aiCurrentBalanceInUSDCents"
        } else {
            "smsOrCallCurrentBalanceInUSDCents"
        };
        let prev_opt: Option<Option<i32>> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "{bal_col}" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL FOR UPDATE"#
        )))
        .bind(pid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        let Some(prev_i32) = prev_opt else {
            return Err(DomainError::BadData(format!(
                "Project {project_id} is not on this server any more, so nothing was changed or charged."
            )));
        };
        let previous_balance = i64::from(prev_i32.unwrap_or(0));
        let next_balance = match adjustment_type {
            "Add" => previous_balance
                .saturating_add(amount_cents)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)),
            "Deduct" => {
                let next = previous_balance.saturating_sub(amount_cents);
                if next < 0 {
                    let amt_text = format_usd_amount_text(amount_cents);
                    let bal_text = format_usd_amount_text(previous_balance);
                    return Err(DomainError::BadData(format!(
                        "The balance was not changed: {amt_text} is more than the {bal_text} the balance holds. Deduct {bal_text} or less."
                    )));
                }
                next
            }
            _ => amount_cents.clamp(i64::from(i32::MIN), i64::from(i32::MAX)),
        };
        let reset_flags = next_balance > previous_balance;
        let next_i32 = i32::try_from(next_balance).unwrap_or(i32::MAX);
        let update_sql = if balance_type == "AI" {
            if reset_flags {
                r#"UPDATE "Project"
                   SET "aiCurrentBalanceInUSDCents" = $2,
                       "lowAiBalanceNotificationSentToOwners" = false,
                       "failedAiBalanceChargeNotificationSentToOwners" = false,
                       "notEnabledAiNotificationSentToOwners" = false,
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            } else {
                r#"UPDATE "Project"
                   SET "aiCurrentBalanceInUSDCents" = $2,
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#
            }
        } else if reset_flags {
            r#"UPDATE "Project"
               SET "smsOrCallCurrentBalanceInUSDCents" = $2,
                   "lowCallAndSMSBalanceNotificationSentToOwners" = false,
                   "failedCallAndSMSBalanceChargeNotificationSentToOwners" = false,
                   "notEnabledSmsOrCallNotificationSentToOwners" = false,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        } else {
            r#"UPDATE "Project"
               SET "smsOrCallCurrentBalanceInUSDCents" = $2,
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        };
        sqlx::query(sqlx::AssertSqlSafe(update_sql))
            .bind(pid)
            .bind(next_i32)
            .execute(&mut *tx)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        tx.commit()
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        (previous_balance, next_balance)
    } else {
        let project = state
            .store
            .get_project(&project_id)
            .await?
            .ok_or_else(|| {
                DomainError::BadData(format!(
                    "Project {project_id} is not on this server any more, so nothing was changed or charged."
                ))
            })?;

        let previous_balance = if balance_type == "AI" {
            project.ai_balance_cents
        } else {
            project.sms_or_call_balance_cents
        };

        let new_balance = match adjustment_type {
            "Add" => previous_balance
                .saturating_add(amount_cents)
                .clamp(i64::from(i32::MIN), i64::from(i32::MAX)),
            "Deduct" => {
                let next = previous_balance.saturating_sub(amount_cents);
                if next < 0 {
                    let amt_text = format_usd_amount_text(amount_cents);
                    let bal_text = format_usd_amount_text(previous_balance);
                    return Err(DomainError::BadData(format!(
                        "The balance was not changed: {amt_text} is more than the {bal_text} the balance holds. Deduct {bal_text} or less."
                    )));
                }
                next
            }
            _ => amount_cents,
        };

        let reset_flags = new_balance > previous_balance;
        state
            .store
            .set_project_balance_and_reset_flags(
                &project_id,
                balance_type,
                new_balance,
                reset_flags,
            )
            .await?;
        (previous_balance, new_balance)
    };

    tracing::info!(
        project_id = %project_id,
        admin_user_id = ?props.user_id,
        balance_type,
        adjustment_type,
        previous_balance_cents = previous_balance,
        new_balance_cents = new_balance,
        reason,
        "Master admin adjusted project balance"
    );

    Ok(Json(json!({
        "previousBalanceInUSDCents": previous_balance,
        "newBalanceInUSDCents": new_balance,
    })))
}

/// `GET /api/project/:id/admin-invoices` (`ProjectAPI`, #14264).
pub(crate) async fn admin_invoices(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            BILLING_DISABLED_NO_INVOICES_MESSAGE.to_string(),
        ));
    }

    let project = state.store.get_project(&project_id).await?.ok_or_else(|| {
        DomainError::BadData("This project no longer exists. It may have been deleted.".to_string())
    })?;

    let Some(customer_id) = project
        .payment_provider_customer_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    else {
        return Ok(Json(json!({ "invoices": [] })));
    };

    let provider = state
        .billing_service()
        .provider()
        .map_err(billing_error_to_domain)?
        .clone();

    let mut invoices = provider
        .get_invoices(customer_id)
        .await
        .map_err(billing_error_to_domain)?;
    invoices.sort_by_key(|a| std::cmp::Reverse(a.invoice_date));

    let formatted: Vec<Value> = invoices
        .into_iter()
        .map(|inv| {
            let billed_for = match inv.subscription_id.as_deref() {
                Some(sub) if project.payment_provider_subscription_id.as_deref() == Some(sub) => {
                    Some("plan")
                }
                Some(sub)
                    if project.payment_provider_metered_subscription_id.as_deref() == Some(sub) =>
                {
                    Some("usage")
                }
                _ => None,
            };
            let mut obj = Map::new();
            obj.insert("id".to_string(), json!(inv.id));
            if let Some(num) = inv.invoice_number.filter(|s| !s.trim().is_empty()) {
                obj.insert("invoiceNumber".to_string(), json!(num));
            }
            obj.insert(
                "invoiceDate".to_string(),
                json!(inv
                    .invoice_date
                    .to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
            obj.insert("amount".to_string(), json!(inv.amount));
            obj.insert("currencyCode".to_string(), json!(inv.currency_code));
            obj.insert("status".to_string(), json!(inv.status));
            if !inv.downloadable_link.trim().is_empty() {
                obj.insert("downloadableLink".to_string(), json!(inv.downloadable_link));
            }
            if let Some(bf) = billed_for {
                obj.insert("billedFor".to_string(), json!(bf));
            }
            Value::Object(obj)
        })
        .collect();

    Ok(Json(json!({ "invoices": formatted })))
}

fn is_valid_provider_invoice_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 255 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `PUT /api/project/:id/admin-void-invoice` (`ProjectAPI`, #14264).
pub(crate) async fn admin_void_invoice(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    if !state.config.billing_enabled {
        return Err(DomainError::BadData(
            BILLING_DISABLED_NO_INVOICES_MESSAGE.to_string(),
        ));
    }

    let data = data_object(&payload);
    let invoice_id = data
        .get("paymentProviderInvoiceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Invoice ID is required.".to_string()))?;

    if !is_valid_provider_invoice_id(invoice_id) {
        return Err(DomainError::BadData(
            "Invalid payment provider invoice ID.".to_string(),
        ));
    }

    let project = state.store.get_project(&project_id).await?.ok_or_else(|| {
        DomainError::BadData("This project no longer exists. It may have been deleted.".to_string())
    })?;

    let customer_id = project
        .payment_provider_customer_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(NO_CUSTOMER_MESSAGE.to_string()))?;

    let provider = state
        .billing_service()
        .provider()
        .map_err(billing_error_to_domain)?
        .clone();

    let invoice = match provider.get_invoice(customer_id, invoice_id).await {
        Ok(inv) => inv,
        Err(BillingError::StripeApi { status: 404, .. }) => {
            return Err(DomainError::BadData(
                ADMIN_INVOICE_NOT_FOUND_MESSAGE.to_string(),
            ));
        }
        Err(BillingError::BadData(ref msg))
            if msg.to_ascii_lowercase().contains("no such invoice")
                || msg.to_ascii_lowercase().contains("not found") =>
        {
            return Err(DomainError::BadData(
                ADMIN_INVOICE_NOT_FOUND_MESSAGE.to_string(),
            ));
        }
        Err(err) => return Err(billing_error_to_domain(err)),
    };

    if !invoice.customer_id.is_empty() && invoice.customer_id != customer_id {
        return Err(DomainError::BadData(
            ADMIN_INVOICE_OF_ANOTHER_PROJECT_MESSAGE.to_string(),
        ));
    }

    if !matches!(invoice.status.as_str(), "open" | "uncollectible") {
        return Err(DomainError::BadData(format!(
            "Invoice cannot be voided because its status is '{}'. Only open or uncollectible invoices can be voided.",
            invoice.status
        )));
    }

    provider
        .void_invoice(invoice_id)
        .await
        .map_err(billing_error_to_domain)?;

    state
        .store
        .update_billing_invoice_status(&project_id, invoice_id, "void")
        .await?;
    forget_invoice_list_cache(&state, &project_id).await;

    Ok(Json(json!({})))
}

/// `POST /api/project/:id/delete-project` (`ProjectAPI`, #13889, #14264).
pub(crate) async fn delete_project(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let project_id = parse_uuid(&id, "Invalid project ID.")?;
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;
    if !props
        .tenant_id
        .as_deref()
        .is_some_and(|t| t.eq_ignore_ascii_case(&project_id))
    {
        return Err(DomainError::BadData(
            PROJECT_ID_MISMATCH_MESSAGE.to_string(),
        ));
    }
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "DeleteProject"],
        "Only Project Owners can delete a project.",
    )?;

    let deletion_reason: Option<String> = data_object(&payload)
        .get("deletionReason")
        .and_then(Value::as_str)
        .map(|s| {
            s.replace('\0', "")
                .trim()
                .chars()
                .take(MAX_DELETION_REASON_LENGTH)
                .collect::<String>()
        })
        .filter(|s| !s.is_empty());

    let project = state
        .store
        .get_project(&project_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("Project not found.".to_string()))?;

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let project_table = find_table("Project").ok_or_else(|| {
            DomainError::Internal("Project table missing from schema.".to_string())
        })?;
        let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
        let service = pg_service_for_project_delete(&state, pool);

        let mut delete_by = DeleteBy::new(
            Map::from_iter([("_id".to_string(), Value::String(project_id.clone()))]),
            caller_props.clone(),
        );
        if let Some(ref reason) = deletion_reason {
            delete_by
                .misc_data_props
                .insert("deletionReason".to_string(), Value::String(reason.clone()));
        }

        // Delete through PgService so ProjectHooks (AccessChange, Slack, post-delete Stripe
        // cancellation) and Enterprise ProjectBillingHooks (marketplace billing & Vercel
        // unlinking) run in Node's exact onBeforeDelete -> DELETE -> onDeleteSuccess order.
        if service.delete_by(project_table, delete_by).await? == 0 {
            return Err(service
                .get_unwritten_by_id_error(
                    project_table,
                    pid,
                    &caller_props,
                    DatabaseRequestType::Delete,
                )
                .await
                .into());
        }

        // Record DeletedProject unconditionally (even when billing_enabled == false), without
        // duplicating an Enterprise row while ensuring deletionReason is preserved.
        let already_recorded: bool = sqlx::query_scalar(
            r#"SELECT EXISTS (SELECT 1 FROM "DeletedProject" WHERE "projectId" = $1)"#,
        )
        .bind(pid)
        .fetch_one(pool)
        .await
        .unwrap_or(false);
        if already_recorded {
            if let Some(ref reason) = deletion_reason {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "DeletedProject" SET "deletionReason" = $1, "updatedAt" = now()
                       WHERE "projectId" = $2 AND "deletionReason" IS NULL"#,
                )
                .bind(reason)
                .bind(pid)
                .execute(pool)
                .await
                {
                    tracing::warn!(project_id = %project_id, error = %err, "failed to backfill deletionReason on DeletedProject");
                }
            }
        } else if let Err(err) = state
            .store
            .record_deleted_project(
                &project,
                deletion_reason.as_deref(),
                props.user_id.as_deref(),
            )
            .await
        {
            tracing::warn!(project_id = %project_id, error = %err, "failed to record DeletedProject after project deletion");
        }
        state.auth.forget_current_plan(&project_id).await;
        return Ok(Json(json!({})));
    }

    // In-memory store path: delete first, log DeletedProject unconditionally, forget plan,
    // notify Slack, and cancel subscriptions best-effort.
    let mut deleted_project = project.clone();
    deleted_project.is_deleted = true;
    state.store.upsert_project(deleted_project).await?;
    if let Err(err) = state
        .store
        .record_deleted_project(
            &project,
            deletion_reason.as_deref(),
            props.user_id.as_deref(),
        )
        .await
    {
        tracing::warn!(project_id = %project_id, error = %err, "failed to record DeletedProject after in-memory deletion");
    }
    state.auth.forget_current_plan(&project_id).await;
    let billing_svc = state.billing_service();
    let provider = state
        .config
        .billing_enabled
        .then(|| billing_svc.provider_if_enabled())
        .flatten();
    if state.config.operator_slack.on_deleted_project.is_some() {
        state
            .config
            .operator_slack
            .notify_project_deleted(&ProjectDeletedNotice {
                project_id: Some(project_id.clone()),
                project_name: (!project.name.is_empty()).then(|| project.name.clone()),
                created_at: None,
                plan_name: Some(project.plan.as_str().to_owned()),
                subscription_status: project.payment_provider_subscription_status.clone(),
                created_by_name: None,
                created_by_email: None,
                deletion_reason,
            });
    }
    if let Some(provider) = provider {
        for sub_id in [
            project.payment_provider_subscription_id.as_deref(),
            project.payment_provider_metered_subscription_id.as_deref(),
        ]
        .into_iter()
        .flatten()
        .filter(|s| !s.trim().is_empty())
        {
            if let Err(err) = provider.cancel_subscription(sub_id).await {
                tracing::warn!(project_id = %project_id, subscription_id = %sub_id, error = %err, "failed to cancel subscription after project deletion");
            }
        }
    }
    Ok(Json(json!({})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_router;
    use crate::state::{CoreDomainConfig, CoreStore, InMemoryCoreStore, ProjectRecord, UserRecord};
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode};
    use axum::Router;
    use http_body_util::BodyExt as _;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_billing::{
        BillingSubscription, Invoice, InvoiceCharge, InvoicePaymentResult, MeteredPlanPrice,
        MeteredSubscription, MeteredUsageWriteOptions, NewCustomer, PaymentMethod,
        PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan, SubscriptionItemSpec,
        SubscriptionStatus, SubscriptionStatusPage,
    };
    use ou_db_pg::{
        PlanType, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
    };
    use tower::ServiceExt as _;

    #[derive(Debug)]
    struct TestBillingProvider;

    #[async_trait]
    impl BillingProvider for TestBillingProvider {
        async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
            Ok("cus_1".into())
        }
        async fn subscribe_to_plan(
            &self,
            _: SubscribeToPlan<'_>,
        ) -> Result<PlanSubscription, BillingError> {
            Err(BillingError::NotEnabled)
        }
        async fn subscribe_to_metered_plan(
            &self,
            _: SubscribeToMeteredPlan<'_>,
        ) -> Result<MeteredSubscription, BillingError> {
            Err(BillingError::NotEnabled)
        }
        async fn is_promo_code_valid(&self, _: &str) -> Result<bool, BillingError> {
            Ok(true)
        }
        async fn change_plan(
            &self,
            _: &str,
            _: &[SubscriptionItemSpec],
            _: &str,
        ) -> Result<BillingSubscription, BillingError> {
            Err(BillingError::NotEnabled)
        }
        async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
            Ok(())
        }
        async fn add_or_update_metered_pricing(
            &self,
            _: &str,
            _: &MeteredPlanPrice,
            _: u64,
            _: MeteredUsageWriteOptions<'_>,
        ) -> Result<(), BillingError> {
            Ok(())
        }
        async fn pay_invoice(&self, _: &str) -> Result<InvoicePaymentResult, BillingError> {
            Err(BillingError::NotEnabled)
        }
        async fn extend_trial(
            &self,
            _: &str,
            days: u32,
            now_unix: i64,
        ) -> Result<i64, BillingError> {
            Ok(now_unix + i64::from(days) * 86_400)
        }
        async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
            Ok(())
        }
        async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
            Ok(0)
        }
        async fn get_subscription_items(
            &self,
            _: &str,
        ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
            Ok(Vec::new())
        }
        async fn get_subscription(&self, _: &str) -> Result<BillingSubscription, BillingError> {
            Err(BillingError::NotEnabled)
        }
        async fn get_subscription_status(
            &self,
            _: &str,
        ) -> Result<SubscriptionStatus, BillingError> {
            Ok(SubscriptionStatus::Trialing)
        }
        async fn list_subscription_statuses(
            &self,
            _: Option<&str>,
            _: u32,
        ) -> Result<SubscriptionStatusPage, BillingError> {
            Ok(SubscriptionStatusPage {
                subscriptions: Vec::new(),
                has_more: false,
            })
        }
        async fn get_payment_methods(&self, _: &str) -> Result<Vec<PaymentMethod>, BillingError> {
            Ok(Vec::new())
        }
        async fn has_payment_methods(&self, _: &str) -> Result<bool, BillingError> {
            Ok(true)
        }
        async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
            Ok(())
        }
        async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
            Ok(())
        }
        async fn sync_subscription_payment_methods_with_customer_default(
            &self,
            _: &str,
        ) -> Result<Vec<String>, BillingError> {
            Ok(Vec::new())
        }
        async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
            Ok(())
        }
        async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
            Ok("seti_secret".into())
        }
        async fn get_invoices(&self, customer_id: &str) -> Result<Vec<Invoice>, BillingError> {
            Ok(vec![
                Invoice {
                    id: "in_open_ok".into(),
                    amount: 2500,
                    currency_code: "usd".into(),
                    subscription_id: Some("sub_test_1".into()),
                    status: "open".into(),
                    downloadable_link: String::new(),
                    customer_id: customer_id.to_string(),
                    invoice_number: Some("INV-001".into()),
                    invoice_date: Utc::now(),
                    payment_intent_id: None,
                },
                Invoice {
                    id: "in_open_fail".into(),
                    amount: 1000,
                    currency_code: "usd".into(),
                    subscription_id: Some("sub_test_1".into()),
                    status: "open".into(),
                    downloadable_link: String::new(),
                    customer_id: customer_id.to_string(),
                    invoice_number: Some("INV-002".into()),
                    invoice_date: Utc::now(),
                    payment_intent_id: None,
                },
            ])
        }
        async fn get_invoice(
            &self,
            customer_id: &str,
            invoice_id: &str,
        ) -> Result<Invoice, BillingError> {
            Ok(Invoice {
                id: invoice_id.to_string(),
                amount: 2500,
                currency_code: "usd".into(),
                subscription_id: Some("sub_test_1".into()),
                status: "open".into(),
                downloadable_link: String::new(),
                customer_id: customer_id.to_string(),
                invoice_number: Some("INV-001".into()),
                invoice_date: Utc::now(),
                payment_intent_id: None,
            })
        }
        async fn void_invoice(&self, invoice_id: &str) -> Result<(), BillingError> {
            if invoice_id == "in_open_fail" {
                Err(BillingError::BadData("already finalized".into()))
            } else {
                Ok(())
            }
        }
        async fn generate_invoice_and_charge_customer(
            &self,
            _: InvoiceCharge<'_>,
        ) -> Result<(), BillingError> {
            Ok(())
        }
    }

    async fn call_json(
        app: &Router,
        method: Method,
        uri: &str,
        token: &str,
        pid: Option<&str>,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let mut b = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"));
        if let Some(p) = pid {
            b = b.header("tenantid", p);
        }
        let req = match body {
            Some(v) => b
                .header("content-type", "application/json")
                .body(Body::from(v.to_string()))?,
            None => b.body(Body::empty())?,
        };
        let resp = app.clone().oneshot(req).await?;
        let st = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((st, val))
    }

    #[tokio::test]
    async fn billing_project_admin_routes_cover_extend_trial_adjust_balance_invoices_and_delete(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = Arc::new(InMemoryCoreStore::new());
        let admin_id = Uuid::new_v4().to_string();
        let mut admin = UserRecord::new(&admin_id, "admin@example.com", "Master Admin");
        admin.is_master_admin = true;
        store.insert_user(admin);

        let pid = Uuid::new_v4().to_string();
        let mut proj = ProjectRecord::new(&pid, "BillingProj");
        proj.payment_provider_customer_id = Some("cus_test_1".into());
        proj.payment_provider_subscription_id = Some("sub_test_1".into());
        proj.payment_provider_metered_subscription_id = Some("sub_metered_1".into());
        proj.plan = PlanType::Growth;
        store.insert_project(proj);

        let resolver = Arc::new(InMemoryAuthResolver::new("bp-test-jwt"));
        resolver.add_project(ProjectAuthState {
            project_id: pid.clone(),
            is_blocked: false,
            current_plan: Some(PlanType::Growth),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_global_permissions(
            &admin_id,
            UserGlobalAccessPermission {
                project_ids: vec![pid.clone()],
                global_permissions: vec!["CurrentUser".into(), "User".into()],
            },
        );
        resolver.set_user_tenant_permissions(
            &admin_id,
            &pid,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: admin_id.clone(),
            session_id: Some("sess-bp-admin".into()),
            is_master_admin: true,
            exp: None,
        })?;
        let auth: Arc<dyn AuthResolver> = resolver;

        // 1. Billing disabled -> 400 on extend-trial & adjust-balance
        let off_state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                billing_enabled: false,
                ..CoreDomainConfig::default()
            },
            Arc::clone(&auth),
            Arc::clone(&store) as Arc<dyn CoreStore>,
        );
        let off_app = build_router(Arc::new(off_state));
        let (st, _) = call_json(
            &off_app,
            Method::PUT,
            &format!("/api/project/{pid}/extend-trial"),
            &token,
            None,
            Some(json!({ "trialEndsAt": "2027-01-01T00:00:00Z" })),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _) = call_json(
            &off_app,
            Method::PUT,
            &format!("/api/project/{pid}/adjust-balance"),
            &token,
            None,
            Some(json!({ "balanceType": "sms", "amountInUsdCents": 500 })),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        // 2. Billing enabled -> extend-trial (bad date + valid date), adjust-balance (bad type + sms/ai), admin-invoices, delete-project
        let mut on_state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                billing_enabled: true,
                ..CoreDomainConfig::default()
            },
            auth,
            Arc::clone(&store) as Arc<dyn CoreStore>,
        );
        on_state.billing_provider = Some(Arc::new(TestBillingProvider));
        let on_app = build_router(Arc::new(on_state));

        let (st, _) = call_json(
            &on_app,
            Method::PUT,
            &format!("/api/project/{pid}/extend-trial"),
            &token,
            None,
            Some(json!({ "trialEndsAt": "not-a-date" })),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let future = (Utc::now() + chrono::Duration::days(30)).to_rfc3339();
        let (st, ext_body) = call_json(
            &on_app,
            Method::PUT,
            &format!("/api/project/{pid}/extend-trial"),
            &token,
            None,
            Some(json!({ "trialEndsAt": future, "voidOpenInvoices": true })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{ext_body}");

        for bad_adj in [
            json!({ "balanceType": "unknown", "adjustmentType": "Add", "amountInUSD": 10, "reason": "x" }),
            json!({ "balanceType": "SmsOrCall", "adjustmentType": "Bogus", "amountInUSD": 10, "reason": "x" }),
            json!({ "balanceType": "SmsOrCall", "adjustmentType": "Add", "amountInUSD": "", "reason": "x" }),
            json!({ "balanceType": "SmsOrCall", "adjustmentType": "Add", "amountInUSD": -5, "reason": "x" }),
            json!({ "balanceType": "SmsOrCall", "adjustmentType": "Add", "amountInUSD": 0, "reason": "x" }),
            json!({ "balanceType": "SmsOrCall", "adjustmentType": "Add", "amountInUSD": 999999999, "reason": "x" }),
            json!({ "balanceType": "SmsOrCall", "adjustmentType": "Add", "amountInUSD": 5, "reason": "  " }),
        ] {
            let (st, _) = call_json(
                &on_app,
                Method::PUT,
                &format!("/api/project/{pid}/adjust-balance"),
                &token,
                None,
                Some(bad_adj),
            )
            .await?;
            assert_eq!(st, StatusCode::BAD_REQUEST);
        }

        for (bt, adj, amt) in [
            ("SmsOrCall", "Add", json!(5.0)),
            ("SmsOrCall", "Deduct", json!("2.0")),
            ("AI", "Set", json!(10.0)),
        ] {
            let (st, b) = call_json(
                &on_app,
                Method::PUT,
                &format!("/api/project/{pid}/adjust-balance"),
                &token,
                None,
                Some(json!({
                    "balanceType": bt,
                    "adjustmentType": adj,
                    "amountInUSD": amt,
                    "reason": "credit"
                })),
            )
            .await?;
            assert_eq!(st, StatusCode::OK, "{bt}/{adj}: {b}");
        }

        let (st, inv_body) = call_json(
            &on_app,
            Method::GET,
            &format!("/api/project/{pid}/admin-invoices"),
            &token,
            None,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{inv_body}");

        let (st, _) = call_json(
            &on_app,
            Method::PUT,
            &format!("/api/project/{pid}/admin-void-invoice"),
            &token,
            None,
            Some(json!({ "paymentProviderInvoiceId": "bad id!" })),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, void_ok) = call_json(
            &on_app,
            Method::PUT,
            &format!("/api/project/{pid}/admin-void-invoice"),
            &token,
            None,
            Some(json!({ "paymentProviderInvoiceId": "in_open_ok" })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{void_ok}");

        let (st, del_body) = call_json(
            &on_app,
            Method::POST,
            &format!("/api/project/{pid}/delete-project"),
            &token,
            Some(&pid),
            Some(json!({ "deletionReason": "Testing cleanup" })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{del_body}");
        Ok(())
    }
}
