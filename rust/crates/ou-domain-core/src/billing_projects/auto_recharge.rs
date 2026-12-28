//! Balance formatting, billing error mapping, and what recharges a project's balances.

use super::*;
use crate::state::{CoreDomainState, ProjectRecord};
use crate::DomainError;
use ou_billing::BillingError;
use ou_db_pg::DbError;
use ou_notifications::sms_or_call_auto_recharge::{
    AutoRechargeChange, SMS_OR_CALL_AUTO_RECHARGE_FAILED_NAMESPACE,
};
use serde_json::{Map, Value};
use std::fmt;
use std::sync::{Arc, OnceLock};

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
        BillingError::ServiceUnavailable(msg)
        | BillingError::UsageWriteOutcomeUnknown(msg)
        | BillingError::PaymentOutcomeUnknown(msg) => DomainError::ServiceUnavailable(msg),
        BillingError::StripeApi { message, .. }
        | BillingError::UsageWriteRefused { message, .. } => DomainError::BadData(message),
        BillingError::Api(msg) => DomainError::Failed(msg),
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
            "{SMS_OR_CALL_AUTO_RECHARGE_FAILED_NAMESPACE}-{}",
            project.id.to_ascii_lowercase()
        );
        if matches!(cache.get(&key).await, Ok(Some(_))) {
            return "Failed";
        }
    }
    "Ready"
}

/// Charges a project for one of its balances because somebody asked for it, who is told what
/// failed (Node's `NotificationService` and `AIBillingService`).
///
/// What charges them is the Auto Recharge the messages and OneUptime AI ask, so that whoever
/// recharges a balance at the same moment waits for the other and the card is charged once
/// (#17139). OneUptime AI's is in a crate above this one, so the app hands both in here
/// ([`BalanceRechargesRelay`]).
#[async_trait]
pub trait BalanceRecharges: Send + Sync {
    /// Charges the project `amount_in_usd`, credits its SMS and call balance with it, and tells
    /// its owners (`NotificationService.rechargeBalance`).
    async fn recharge_sms_or_call(
        &self,
        project_id: Uuid,
        amount_in_usd: f64,
    ) -> Result<(), DbError>;

    /// Recharges the SMS and call balance when it is below the balance `change`, Auto Recharge as
    /// it is being saved, recharges it at. An error refuses the save.
    async fn recharge_sms_or_call_as_saved(
        &self,
        project_id: Uuid,
        change: &AutoRechargeChange,
    ) -> Result<(), DbError>;

    /// The same of the project's AI credits (`AIBillingService.rechargeIfBalanceIsLow`).
    async fn recharge_ai_as_saved(
        &self,
        project_id: Uuid,
        change: &AutoRechargeChange,
    ) -> Result<(), DbError>;
}

/// Where the app puts its [`BalanceRecharges`], or that this server has none, because it bills
/// nobody or has no payment provider: the hooks that use it are registered before it is built.
/// Every clone shares the one fill, and until then no recharge can be paid.
#[derive(Clone, Default)]
pub struct BalanceRechargesRelay(Arc<OnceLock<Option<Arc<dyn BalanceRecharges>>>>);

impl fmt::Debug for BalanceRechargesRelay {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BalanceRechargesRelay")
            .field("filled", &self.0.get().is_some())
            .finish()
    }
}

impl BalanceRechargesRelay {
    /// Puts `recharges` here, or that this server has none; `false` when that was said before,
    /// which stays.
    pub fn fill(&self, recharges: Option<Arc<dyn BalanceRecharges>>) -> bool {
        self.0.set(recharges).is_ok()
    }

    /// What recharges the projects' balances, where something can.
    pub(crate) fn get(&self) -> Option<&Arc<dyn BalanceRecharges>> {
        self.0.get().and_then(Option::as_ref)
    }
}
