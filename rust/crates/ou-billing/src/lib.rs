//! `ou-billing`: the billing provider Community code asks the Enterprise
//! Edition for, in Community types (Node's
//! `packages/Common/Server/Types/Billing/BillingProvider.ts`, which core's
//! `BillingService` hands every payment-provider call to through
//! `EnterpriseEdition.getBillingProvider()`).
//!
//! The contract is the Community Edition's; its implementation is the
//! Enterprise Edition's (`ee/Rust`'s Stripe provider), handed to the server
//! by the Enterprise module (`ou_app::enterprise::EnterpriseModule`). A
//! server without the Enterprise module, or without billing, has no provider.

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::fmt;
use thiserror::Error;

/// Why a billing call failed.
#[derive(Error, Clone, PartialEq, Eq)]
pub enum BillingError {
    /// Billing is disabled on this installation (`IsBillingEnabled == false`).
    #[error("billing is disabled")]
    Disabled,
    /// Invalid configuration or input parameters.
    #[error("invalid billing input: {0}")]
    InvalidInput(String),
    /// Webhook signature verification failed or timestamp outside tolerance.
    #[error("invalid webhook signature: {0}")]
    InvalidWebhookSignature(String),
    /// Invoice payment requires customer SCA authentication (`3DS` / `requires_action`).
    /// The message never carries the client secret: errors end up in logs.
    #[error("invoice requires customer authentication")]
    RequiresAction {
        /// Optional Stripe PaymentIntent client secret for customer SCA completion,
        /// for the cardholder's browser only.
        payment_intent_client_secret: Option<String>,
    },
    /// Upstream Stripe HTTP error.
    #[error("stripe api error (status {status}): {message}")]
    StripeApi {
        /// HTTP status code (0 for transport error).
        status: u16,
        /// What Stripe said went wrong, never its whole answer.
        message: String,
    },
}

/// Printing an error never shows a PaymentIntent's client secret: errors are
/// logged, and the secret completes the cardholder's payment.
impl fmt::Debug for BillingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled => f.write_str("Disabled"),
            Self::InvalidInput(detail) => f.debug_tuple("InvalidInput").field(detail).finish(),
            Self::InvalidWebhookSignature(detail) => f
                .debug_tuple("InvalidWebhookSignature")
                .field(detail)
                .finish(),
            Self::RequiresAction {
                payment_intent_client_secret,
            } => f
                .debug_struct("RequiresAction")
                .field(
                    "has_payment_intent_client_secret",
                    &payment_intent_client_secret.is_some(),
                )
                .finish_non_exhaustive(),
            Self::StripeApi { status, message } => f
                .debug_struct("StripeApi")
                .field("status", status)
                .field("message", message)
                .finish(),
        }
    }
}

/// Subscription item descriptor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionItemSpec {
    /// Stripe subscription item ID (`si_...`).
    pub item_id: String,
    /// Stripe price ID (`price_...`).
    pub price_id: String,
    /// Current seat/unit quantity (None for metered items).
    pub quantity: Option<u64>,
}

/// Subscription snapshot returned by `BillingProvider`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BillingSubscription {
    /// Stripe subscription ID (`sub_...`).
    pub id: String,
    /// Customer ID (`cus_...`).
    pub customer_id: String,
    /// Subscription status (`active`, `trialing`, `past_due`, `canceled`, etc.).
    pub status: String,
    /// Active subscription items.
    pub items: Vec<SubscriptionItemSpec>,
    /// Trial end epoch seconds if trialing.
    pub trial_end: Option<i64>,
}

/// Result of paying a Stripe invoice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvoicePaymentResult {
    /// Invoice ID (`in_...`).
    pub invoice_id: String,
    /// Final invoice status (`paid`, `open`, etc.).
    pub status: String,
}

/// The payment provider core's `BillingService` calls (Node's `BillingProvider`),
/// which the Enterprise Edition implements on Stripe (`ee/Server/Billing/`).
#[async_trait]
pub trait BillingProvider: Send + Sync + fmt::Debug {
    /// Creates a customer, with the installation's invoice footer.
    async fn create_customer(&self, email: &str, name: &str) -> Result<String, BillingError>;

    /// Subscribes `customer_id` to `plan_price_id` with `quantity` seats and optional trial days.
    async fn subscribe_to_plan(
        &self,
        customer_id: &str,
        plan_price_id: &str,
        quantity: u64,
        trial_days: Option<u32>,
    ) -> Result<BillingSubscription, BillingError>;

    /// Subscribes `customer_id` to a metered price plan.
    async fn subscribe_to_metered_plan(
        &self,
        customer_id: &str,
        metered_price_id: &str,
    ) -> Result<BillingSubscription, BillingError>;

    /// Changes plan on `subscription_id`, stripping the retired licensed metered prices
    /// without proration.
    async fn change_plan(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError>;

    /// Changes quantity ONLY on the item whose `price_id == plan_price_id`
    /// (protects negotiated custom deals from accidental quantity overrides).
    async fn change_quantity(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        plan_price_id: &str,
        quantity: u64,
    ) -> Result<bool, BillingError>;

    /// Reports metered usage using `billing_report_id` as the Stripe `Idempotency-Key`.
    async fn add_or_update_metered_pricing(
        &self,
        subscription_item_id: &str,
        quantity: u64,
        billing_report_id: &str,
    ) -> Result<(), BillingError>;

    /// Pays an invoice, mapping `invoice_payment_intent_requires_action` /
    /// `authentication_required` into `BillingError::RequiresAction`.
    async fn pay_invoice(&self, invoice_id: &str) -> Result<InvoicePaymentResult, BillingError>;

    /// Extends a trial, to at most the longest trial a subscription may have.
    async fn extend_trial(
        &self,
        subscription_id: &str,
        trial_days: u32,
        now_unix_secs: i64,
    ) -> Result<i64, BillingError>;

    /// Cancels a subscription, trying again as the provider allows.
    async fn cancel_subscription(&self, subscription_id: &str) -> Result<(), BillingError>;

    /// Returns a customer's account balance in minor currency units.
    async fn get_customer_balance(&self, customer_id: &str) -> Result<i64, BillingError>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn errors_say_what_failed_and_never_print_the_client_secret() {
        let secret = ["pi_test_", "client", "_secret_value"].concat();
        let requires_action = BillingError::RequiresAction {
            payment_intent_client_secret: Some(secret.clone()),
        };
        assert_eq!(
            requires_action.to_string(),
            "invoice requires customer authentication"
        );
        let printed = format!("{requires_action:?}");
        assert_eq!(
            printed,
            "RequiresAction { has_payment_intent_client_secret: true, .. }"
        );
        assert!(!printed.contains(&secret));
        assert_eq!(
            format!(
                "{:?}",
                BillingError::RequiresAction {
                    payment_intent_client_secret: None
                }
            ),
            "RequiresAction { has_payment_intent_client_secret: false, .. }"
        );

        let cases = [
            (BillingError::Disabled, "billing is disabled", "Disabled"),
            (
                BillingError::InvalidInput("no plan".into()),
                "invalid billing input: no plan",
                "InvalidInput(\"no plan\")",
            ),
            (
                BillingError::InvalidWebhookSignature("stale".into()),
                "invalid webhook signature: stale",
                "InvalidWebhookSignature(\"stale\")",
            ),
            (
                BillingError::StripeApi {
                    status: 402,
                    message: "card declined".into(),
                },
                "stripe api error (status 402): card declined",
                "StripeApi { status: 402, message: \"card declined\" }",
            ),
        ];
        for (error, shown, printed) in cases {
            assert_eq!(error.to_string(), shown);
            assert_eq!(format!("{error:?}"), printed);
            assert_eq!(error.clone(), error);
        }
    }

    #[test]
    fn subscriptions_and_payments_are_written_in_camel_case() -> TestResult {
        let item = SubscriptionItemSpec {
            item_id: "si_1".into(),
            price_id: "price_1".into(),
            quantity: Some(3),
        };
        let subscription = BillingSubscription {
            id: "sub_1".into(),
            customer_id: "cus_1".into(),
            status: "trialing".into(),
            items: vec![item.clone()],
            trial_end: Some(1_700_000_000),
        };
        let written = serde_json::to_value(&subscription)?;
        assert_eq!(
            written,
            json!({
                "id": "sub_1",
                "customerId": "cus_1",
                "status": "trialing",
                "items": [{"itemId": "si_1", "priceId": "price_1", "quantity": 3}],
                "trialEnd": 1_700_000_000,
            })
        );
        let read: BillingSubscription = serde_json::from_value(written)?;
        assert_eq!(read, subscription.clone());
        assert!(format!("{read:?}").contains("sub_1"));
        let read_item: SubscriptionItemSpec = serde_json::from_value(json!({
            "itemId": "si_2", "priceId": "price_2", "quantity": null
        }))?;
        assert_eq!(read_item.quantity, None);
        assert_ne!(read_item, item);
        assert!(format!("{item:?}").contains("si_1"));

        let paid = InvoicePaymentResult {
            invoice_id: "in_1".into(),
            status: "paid".into(),
        };
        let written = serde_json::to_value(&paid)?;
        assert_eq!(written, json!({"invoiceId": "in_1", "status": "paid"}));
        let read: InvoicePaymentResult = serde_json::from_value(written)?;
        assert_eq!(read, paid.clone());
        assert!(format!("{read:?}").contains("in_1"));
        Ok(())
    }

    /// A provider in the contract's shape, as the Enterprise Edition's is.
    #[derive(Debug)]
    struct Refusing;

    #[async_trait]
    impl BillingProvider for Refusing {
        async fn create_customer(&self, _: &str, _: &str) -> Result<String, BillingError> {
            Err(BillingError::Disabled)
        }
        async fn subscribe_to_plan(
            &self,
            _: &str,
            _: &str,
            _: u64,
            _: Option<u32>,
        ) -> Result<BillingSubscription, BillingError> {
            Err(BillingError::Disabled)
        }
        async fn subscribe_to_metered_plan(
            &self,
            _: &str,
            _: &str,
        ) -> Result<BillingSubscription, BillingError> {
            Err(BillingError::Disabled)
        }
        async fn change_plan(
            &self,
            _: &str,
            _: &[SubscriptionItemSpec],
            _: &str,
        ) -> Result<BillingSubscription, BillingError> {
            Err(BillingError::Disabled)
        }
        async fn change_quantity(
            &self,
            _: &str,
            _: &[SubscriptionItemSpec],
            _: &str,
            _: u64,
        ) -> Result<bool, BillingError> {
            Err(BillingError::Disabled)
        }
        async fn add_or_update_metered_pricing(
            &self,
            _: &str,
            _: u64,
            _: &str,
        ) -> Result<(), BillingError> {
            Err(BillingError::Disabled)
        }
        async fn pay_invoice(&self, _: &str) -> Result<InvoicePaymentResult, BillingError> {
            Err(BillingError::Disabled)
        }
        async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
            Err(BillingError::Disabled)
        }
        async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
            Err(BillingError::Disabled)
        }
        async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
            Err(BillingError::Disabled)
        }
    }

    #[tokio::test]
    async fn a_provider_is_called_through_the_contract() {
        let provider: std::sync::Arc<dyn BillingProvider> = std::sync::Arc::new(Refusing);
        let refused = Err(BillingError::Disabled);
        assert_eq!(provider.create_customer("a@b.c", "A").await, refused);
        assert_eq!(
            provider.subscribe_to_plan("cus", "price", 1, None).await,
            Err(BillingError::Disabled)
        );
        assert_eq!(
            provider.subscribe_to_metered_plan("cus", "price").await,
            Err(BillingError::Disabled)
        );
        assert_eq!(
            provider.change_plan("sub", &[], "price").await,
            Err(BillingError::Disabled)
        );
        assert_eq!(
            provider.change_quantity("sub", &[], "price", 2).await,
            Err(BillingError::Disabled)
        );
        assert_eq!(
            provider.add_or_update_metered_pricing("si", 1, "r").await,
            Err(BillingError::Disabled)
        );
        assert_eq!(
            provider.pay_invoice("in").await,
            Err(BillingError::Disabled)
        );
        assert_eq!(
            provider.extend_trial("sub", 1, 0).await,
            Err(BillingError::Disabled)
        );
        assert_eq!(
            provider.cancel_subscription("sub").await,
            Err(BillingError::Disabled)
        );
        assert_eq!(
            provider.get_customer_balance("cus").await,
            Err(BillingError::Disabled)
        );
        assert_eq!(format!("{provider:?}"), "Refusing");
    }
}
