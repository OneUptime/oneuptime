//! Balance formatting, billing error mapping, and SMS/Call/AI auto-recharge helpers.

use super::*;
use crate::state::{CoreDomainState, ProjectRecord};
use crate::DomainError;
use ou_billing::{
    BillingError, BillingProvider, InvoiceCharge, InvoiceEmailOptions, MarketplaceBalanceRecharge,
    MarketplaceBalanceType,
};
use ou_cache::CacheBackend;
use serde_json::{Map, Value};
use std::sync::Arc;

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

pub(super) fn data_object(payload: &Map<String, Value>) -> &Map<String, Value> {
    payload
        .get("data")
        .and_then(Value::as_object)
        .unwrap_or(payload)
}

pub(super) async fn forget_invoice_list_cache(state: &CoreDomainState, project_id: &str) {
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

        let recipients: Vec<String> = project
            .finance_accounting_email
            .as_deref()
            .map(|raw| {
                raw.split([',', ';'])
                    .map(str::trim)
                    .filter(|email| !email.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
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

/// Parameters for checking and charging an auto-recharge when a project balance is low.
#[derive(Debug, Clone, Copy)]
pub struct AutoRechargeRequest<'a> {
    /// Project identifier.
    pub project_id: &'a str,
    /// Payment provider customer ID, if configured.
    pub customer_id: Option<&'a str>,
    /// Current stored balance in USD cents.
    pub current_balance_cents: i64,
    /// Configured recharge amount in whole USD.
    pub recharge_by_usd: i64,
    /// Configured threshold in whole USD below which recharge triggers.
    pub when_falls_below_usd: i64,
    /// Invoice line item description.
    pub item_text: &'a str,
    /// Cache key prefix for recording recent recharge failures.
    pub failure_prefix: &'a str,
    /// When `true`, bypasses the cached recent-failure cooldown.
    pub ignore_recent_failure: bool,
}

/// Charges a project via `BillingProvider` if its balance is below the configured threshold
/// (`NotificationService.rechargeIfBalanceIsLow` / `AIBillingService.rechargeIfBalanceIsLow`),
/// returning the added USD cents if a charge occurred, or `Ok(None)` if no recharge was needed.
pub async fn recharge_if_balance_is_low(
    provider: &dyn BillingProvider,
    cache: Option<&Arc<dyn CacheBackend>>,
    req: &AutoRechargeRequest<'_>,
) -> Result<Option<i64>, DomainError> {
    let AutoRechargeRequest {
        project_id,
        customer_id,
        current_balance_cents,
        recharge_by_usd,
        when_falls_below_usd,
        item_text,
        failure_prefix,
        ignore_recent_failure,
    } = *req;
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
