//! The tests' provider: one in the contract's shape, as the Enterprise
//! Edition's is, which refuses every call but the balance.

use async_trait::async_trait;

use crate::{
    BillingError, BillingProvider, BillingSubscription, Invoice, InvoiceCharge,
    InvoicePaymentResult, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
    NewCustomer, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionStatus, SubscriptionStatusPage,
};

/// A provider in the contract's shape, as the Enterprise Edition's is.
#[derive(Debug)]
pub(crate) struct Refusing;

#[async_trait]
impl BillingProvider for Refusing {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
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
        Err(BillingError::NotEnabled)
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
        Err(BillingError::NotEnabled)
    }
    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: &MeteredPlanPrice,
        _: u64,
        options: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        options
            .payment_check
            .require_metered_subscription_payment("cus", options.live_authorization)
            .await
    }
    async fn pay_invoice(&self, _: &str) -> Result<InvoicePaymentResult, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_customer_balance(&self, customer_id: &str) -> Result<i64, BillingError> {
        Ok(i64::try_from(customer_id.len()).unwrap_or_default())
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription(&self, _: &str) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_subscription_status(&self, _: &str) -> Result<SubscriptionStatus, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_payment_methods(&self, _: &str) -> Result<Vec<PaymentMethod>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn has_payment_methods(&self, _: &str) -> Result<bool, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_invoices(&self, _: &str) -> Result<Vec<Invoice>, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn get_invoice(&self, _: &str, _: &str) -> Result<Invoice, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn void_invoice(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        _: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
}
