//! Bridges [`ou_billing::BillingProvider`] (implemented by the Enterprise
//! Edition's Stripe provider) into [`ou_ai::billing::AiCreditCharger`] so
//! `POST /api/ai/recharge` and Auto Recharge charge real payment methods.

use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::billing::{AiCreditCharger, ChargeError, CustomerCharge, NO_PAYMENT_METHODS_MESSAGE};
use ou_billing::{BillingError, BillingProvider, InvoiceCharge, BILLING_NOT_ENABLED};
use ou_db_pg::DbError;
use uuid::Uuid;

/// Refusal when a project billed via a cloud marketplace requests an AI credit
/// top-up before marketplace usage reporting is wired into `ou-app`.
pub const MARKETPLACE_AI_RECHARGE_UNAVAILABLE: &str =
    "Cloud marketplace AI credit recharges are not wired on this server yet.";

/// Message shown to cardholders when Stripe requires 3DS / SCA action.
const REQUIRES_ACTION_MESSAGE: &str =
    "Your card requires additional authentication to complete this payment.";

/// [`AiCreditCharger`] backed by an Enterprise [`BillingProvider`].
#[derive(Debug, Clone)]
pub struct BillingProviderAiCreditCharger {
    provider: Arc<dyn BillingProvider>,
}

impl BillingProviderAiCreditCharger {
    /// Wraps `provider` so `AiBilling` can inspect payment methods and charge
    /// standalone prepaid invoices through it.
    pub fn new(provider: Arc<dyn BillingProvider>) -> Self {
        Self { provider }
    }
}

/// Maps a [`BillingError`] from the payment provider into [`ChargeError`] so
/// card/provider refusals surface as `ChargeError::Refused` (formatted for the
/// caller with guidance to update their payment method) while configuration or
/// availability errors stay structured `DbError`s.
pub fn map_billing_error(error: BillingError) -> ChargeError {
    match error {
        BillingError::NotEnabled => {
            ChargeError::Failed(DbError::BadData(BILLING_NOT_ENABLED.to_string()))
        }
        BillingError::BadData(message) | BillingError::InvalidInput(message) => {
            ChargeError::Failed(DbError::BadData(message))
        }
        BillingError::PaymentRequired(message) => {
            ChargeError::Failed(DbError::PaymentRequired(message))
        }
        BillingError::ServiceUnavailable(message)
        | BillingError::UsageWriteOutcomeUnknown(message) => {
            ChargeError::Failed(DbError::ServiceUnavailable(message))
        }
        BillingError::RequiresAction { .. } => {
            ChargeError::Refused(REQUIRES_ACTION_MESSAGE.to_string())
        }
        BillingError::StripeApi { message, .. } | BillingError::Api(message) => {
            ChargeError::Refused(message)
        }
        BillingError::InvalidWebhookSignature(_)
        | BillingError::SubscriptionStatusCursorMissing { .. } => {
            ChargeError::Failed(DbError::Database(error.to_string()))
        }
    }
}

#[async_trait]
impl AiCreditCharger for BillingProviderAiCreditCharger {
    async fn record_marketplace_recharge(
        &self,
        _project_id: Uuid,
        _amount_in_usd: f64,
        _is_automatic: bool,
    ) -> Result<(), ChargeError> {
        Err(ChargeError::Failed(DbError::ServiceUnavailable(
            MARKETPLACE_AI_RECHARGE_UNAVAILABLE.to_string(),
        )))
    }

    async fn has_payment_methods(&self, customer_id: Option<&str>) -> Result<bool, ChargeError> {
        let Some(customer_id) = customer_id.map(str::trim).filter(|id| !id.is_empty()) else {
            return Ok(false);
        };
        self.provider
            .has_payment_methods(customer_id)
            .await
            .map_err(map_billing_error)
    }

    async fn charge_customer(&self, charge: &CustomerCharge) -> Result<(), ChargeError> {
        let Some(customer_id) = charge
            .customer_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            return Err(ChargeError::Failed(DbError::BadData(
                NO_PAYMENT_METHODS_MESSAGE.to_string(),
            )));
        };
        self.provider
            .generate_invoice_and_charge_customer(InvoiceCharge {
                customer_id,
                item_text: charge.item,
                amount_in_usd: charge.amount_in_usd,
            })
            .await
            .map_err(map_billing_error)
    }
}
