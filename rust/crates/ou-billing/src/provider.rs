//! The payment provider core's `BillingService` calls (Node's
//! `Common/Server/Types/Billing/BillingProvider.ts`).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use std::fmt;

use crate::{
    BalanceRecharge, BalanceRecharged, BillingError, BillingSubscription, ChangePlanOutcome,
    ChangePlanRequest, CustomerBusinessDetails, ExtendTrialRequest, Invoice, InvoiceCharge,
    InvoiceEmailOptions, InvoicePaymentResult, MarketplaceBalanceRecharge, MeteredPlanPrice,
    MeteredSubscription, MeteredUsageWriteOptions, NewCustomer, PaymentIntentState, PaymentMethod,
    PlanSubscription, ResellerCouponRequest, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionStatus, SubscriptionStatusPage,
};

/// The payment provider core's `BillingService` calls (Node's `BillingProvider`),
/// which the Enterprise Edition implements on Stripe (`ee/Server/Billing/`).
#[async_trait]
pub trait BillingProvider: Send + Sync + fmt::Debug {
    /// Creates a project's customer, its id in the customer's metadata, with
    /// the installation's invoice footer; the customer's id (Node's
    /// `createCustomer`).
    async fn create_customer(&self, customer: NewCustomer<'_>) -> Result<String, BillingError>;

    /// Subscribes a customer to a plan: a flat-fee subscription on the plan's
    /// price, and a metered one on the metered plans' prices, both with the
    /// same trial, after which each metered plan reports the project's usage
    /// to the metered one (Node's `subscribeToPlan`).
    async fn subscribe_to_plan(
        &self,
        request: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError>;

    /// Subscribes a customer to the metered plans that have a price, and has
    /// each metered plan report the project's usage to the new subscription
    /// (Node's `subscribeToMeteredPlan`).
    async fn subscribe_to_metered_plan(
        &self,
        request: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError>;

    /// Whether the provider's coupon `promo_code` can still be redeemed
    /// (Node's `isPromoCodeValid`). Any refusal is Node's 400, in the
    /// provider's words or else [`crate::PROMO_CODE_INVALID`].
    async fn is_promo_code_valid(&self, promo_code: &str) -> Result<bool, BillingError>;

    /// Changes plan on `subscription_id`, stripping the retired licensed metered prices
    /// without proration.
    async fn change_plan(
        &self,
        subscription_id: &str,
        current_items: &[SubscriptionItemSpec],
        new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError>;

    /// Puts the project's seat count on its flat-fee subscription (Node's
    /// `changeQuantity`). Only the item on `plan_price_id`, the plan price
    /// OneUptime put there (`Project.paymentProviderPlanId`), is billed per
    /// seat: a subscription whose price was replaced by hand (a negotiated
    /// deal) has no such item, and is left as it is.
    async fn change_quantity(
        &self,
        subscription_id: &str,
        quantity: u64,
        plan_price_id: &str,
    ) -> Result<(), BillingError>;

    /// Charges `quantity` of `plan`'s usage on `subscription_id`, adding the
    /// plan's price to it first when it is not there (Node's
    /// `addOrUpdateMeteredPricingOnSubscription`). A plan without a price
    /// charges nothing; a quantity above zero is charged only after
    /// `options.payment_check` passes.
    ///
    /// Fails with [`BillingError::UsageWriteRefused`] when the provider was
    /// told of the usage and refused it, and with
    /// [`BillingError::UsageWriteOutcomeUnknown`] when it may have counted it.
    /// Any other error kept the usage from being written this time.
    async fn add_or_update_metered_pricing(
        &self,
        subscription_id: &str,
        plan: &MeteredPlanPrice,
        quantity: u64,
        options: MeteredUsageWriteOptions<'_>,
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

    /// A subscription's items (Node's `getSubscriptionItems`).
    async fn get_subscription_items(
        &self,
        subscription_id: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError>;

    /// A subscription (Node's `getSubscription`).
    async fn get_subscription(
        &self,
        subscription_id: &str,
    ) -> Result<BillingSubscription, BillingError>;

    /// A subscription's status (Node's `getSubscriptionStatus`).
    async fn get_subscription_status(
        &self,
        subscription_id: &str,
    ) -> Result<SubscriptionStatus, BillingError>;

    /// A page of `limit` of the provider's subscriptions, of every status,
    /// newest first, after `starting_after` when given (Node's
    /// `listSubscriptionStatuses`). A `starting_after` the provider no longer
    /// has is [`BillingError::SubscriptionStatusCursorMissing`].
    async fn list_subscription_statuses(
        &self,
        starting_after: Option<&str>,
        limit: u32,
    ) -> Result<SubscriptionStatusPage, BillingError>;

    /// The customer's payment methods, its default first (Node's
    /// `getPaymentMethods`). A customer with methods and no default has its
    /// first made the default.
    async fn get_payment_methods(
        &self,
        customer_id: &str,
    ) -> Result<Vec<PaymentMethod>, BillingError>;

    /// Whether the customer holds a payment method (Node's `hasPaymentMethods`).
    async fn has_payment_methods(&self, customer_id: &str) -> Result<bool, BillingError>;

    /// When the customer's first authorized billing pass was, kept by the
    /// provider: `now`, stamped, for one that had none (Node's
    /// `getMeteredBillingStartDate`). Usage from before it is never billed, so
    /// old usage is no debt of a customer who adds their first card.
    async fn metered_billing_start(
        &self,
        _customer_id: &str,
        _now: DateTime<Utc>,
    ) -> Result<DateTime<Utc>, BillingError> {
        Err(BillingError::NotEnabled)
    }

    /// Makes `payment_method_id` the method the customer's invoices are
    /// charged to (Node's `setDefaultPaymentMethod`).
    async fn set_default_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError>;

    /// [`Self::set_default_payment_method`] of a method the customer holds,
    /// with its subscriptions moved to it (Node's `makePaymentMethodDefault`).
    async fn make_payment_method_default(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError>;

    /// Unpins the payment method of each of the customer's subscriptions that
    /// pins another than the customer's default, so the default pays them;
    /// the ids of the subscriptions changed (Node's
    /// `syncSubscriptionPaymentMethodsWithCustomerDefault`).
    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        customer_id: &str,
    ) -> Result<Vec<String>, BillingError>;

    /// Detaches a method the customer holds, unless it is the customer's
    /// only one (Node's `deletePaymentMethod`).
    async fn delete_payment_method(
        &self,
        customer_id: &str,
        payment_method_id: &str,
    ) -> Result<(), BillingError>;

    /// The client secret of a new setup intent for the customer, with which
    /// the browser adds a payment method (Node's `getSetupIntentSecret`).
    async fn get_setup_intent_secret(&self, customer_id: &str) -> Result<String, BillingError>;

    /// The customer's invoices, one page of 100, oldest first (Node's `getInvoices`).
    async fn get_invoices(&self, customer_id: &str) -> Result<Vec<Invoice>, BillingError>;

    /// An invoice (Node's `getInvoice`).
    async fn get_invoice(
        &self,
        customer_id: &str,
        invoice_id: &str,
    ) -> Result<Invoice, BillingError>;

    /// Voids an invoice (Node's `voidInvoice`).
    async fn void_invoice(&self, invoice_id: &str) -> Result<(), BillingError>;

    /// Creates, finalizes (with customer-level discounts cleared and the item
    /// marked non-discountable), and charges a standalone invoice for `charge`
    /// (Node's `generateInvoiceAndChargeCustomer`), voiding it if an unexpected
    /// discount was applied or if payment fails.
    async fn generate_invoice_and_charge_customer(
        &self,
        charge: InvoiceCharge<'_>,
    ) -> Result<(), BillingError>;

    /// Pays an invoice with explicit customer context and 3DS/SCA prompt control
    /// (Node's `payInvoice(customerId, invoiceId, { canSurfaceAuthenticationPrompt })`).
    async fn pay_invoice_with_options(
        &self,
        _customer_id: &str,
        invoice_id: &str,
        _can_surface_authentication_prompt: bool,
    ) -> Result<InvoicePaymentResult, BillingError> {
        self.pay_invoice(invoice_id).await
    }

    /// Reads the live state of a Stripe `PaymentIntent` (Node's `getPaymentIntent`).
    async fn get_payment_intent(
        &self,
        _payment_intent_id: &str,
    ) -> Result<PaymentIntentState, BillingError> {
        Err(BillingError::NotEnabled)
    }

    /// Checks whether Stripe customer metadata enables invoice emails
    /// (`metadata.send_invoices_by_email === "true"`, Node's `shouldSendInvoicesByEmail`).
    async fn should_send_invoices_by_email(
        &self,
        _customer_id: &str,
    ) -> Result<bool, BillingError> {
        Ok(false)
    }

    /// Creates, finalizes, and charges a standalone prepaid invoice, optionally
    /// delivering it by email to finance/customer addresses after payment succeeds.
    async fn generate_invoice_and_charge_customer_with_email(
        &self,
        charge: InvoiceCharge<'_>,
        _email: Option<InvoiceEmailOptions<'_>>,
    ) -> Result<(), BillingError> {
        self.generate_invoice_and_charge_customer(charge).await
    }

    /// Recharges one of a project's prepaid balances from its payment method. A provider that
    /// keeps what each charge was for adds it to the balance itself, exactly once whatever
    /// happens in between ([`BalanceRecharged::Credited`]); any other only charges, and whoever
    /// asked adds it. [`BillingError::PaymentOutcomeUnknown`]: it may have been paid, and is
    /// added later if it was.
    async fn recharge_balance(
        &self,
        recharge: BalanceRecharge<'_>,
    ) -> Result<BalanceRecharged, BillingError> {
        self.generate_invoice_and_charge_customer_with_email(recharge.charge, Some(recharge.email))
            .await
            .map(|()| BalanceRecharged::Charged)
    }

    /// Finds out what became of the balance recharges that nobody has an answer for: one that
    /// was paid is added to its balance, any other is taken back. Answers how many are settled;
    /// an error names what is still open.
    async fn settle_balance_recharges(&self) -> Result<u64, BillingError> {
        Ok(0)
    }

    /// Bills a recharge of one of a project's prepaid balances to the cloud marketplace that the
    /// project pays through (Node's `MarketplaceChargeService.recordBalanceRecharge`). As with
    /// [`BillingProvider::recharge_balance`], a provider that adds it to the balance itself says
    /// so, and after any other whoever asked adds it. [`BillingError::PaymentOutcomeUnknown`]: it
    /// was billed and added, or neither.
    async fn record_marketplace_balance_recharge(
        &self,
        _recharge: MarketplaceBalanceRecharge<'_>,
    ) -> Result<BalanceRecharged, BillingError> {
        Err(BillingError::NotEnabled)
    }

    /// Ends a subscription now and settles it on one final invoice (Node's
    /// `cancelSubscriptionWithFinalInvoice`).
    async fn cancel_subscription_with_final_invoice(
        &self,
        _subscription_id: &str,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    /// Full plan change or subscription reactivation preserving paid seats, trial dates,
    /// and replacing a flat-fee or metered subscription that is not charged any more (Node's
    /// `StripeBillingProvider.changePlan`).
    async fn change_plan_full(
        &self,
        _request: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        Err(BillingError::NotEnabled)
    }

    /// Subscribes a customer to a plan whose project a cloud marketplace purchase paid for until
    /// it ended, so that the project has no subscription here. The request's subscription IDs
    /// name that purchase in their place, and the new subscriptions are known by them: the same
    /// request again answers those the first one made, and nothing is paid for twice.
    async fn subscribe_after_a_purchase(
        &self,
        _customer_id: &str,
        _request: ChangePlanRequest<'_>,
    ) -> Result<ChangePlanOutcome, BillingError> {
        Err(BillingError::NotEnabled)
    }

    /// Extends a project's trial to an exact date: validates both subscriptions are active,
    /// clears accrued metered usage first, then moves metered then flat-fee `trial_end` with
    /// `proration_behavior = "none"` (Node's `StripeBillingProvider.extendTrial`).
    async fn extend_trial_to_date(
        &self,
        _request: ExtendTrialRequest<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    /// Syncs company address, country, finance email list, and `send_invoices_by_email`
    /// metadata to the Stripe customer (Node's `StripeBillingProvider.updateCustomerBusinessDetails`).
    async fn update_customer_business_details(
        &self,
        _details: CustomerBusinessDetails<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    /// Creates a Stripe coupon (used by Reseller Plan activation, Node's `createCoupon`).
    async fn create_coupon(
        &self,
        _coupon: ResellerCouponRequest<'_>,
    ) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Refusing;
    use crate::{MeteredPaymentCheck, ProductType, SubscriptionPlan, Trial};
    use std::sync::Arc;

    #[derive(Debug)]
    struct Refused;

    #[async_trait]
    impl MeteredPaymentCheck for Refused {
        async fn require_metered_subscription_payment(
            &self,
            customer_id: &str,
            _: Option<&crate::LiveUsageAuthorization>,
        ) -> Result<(), BillingError> {
            Err(BillingError::PaymentRequired(customer_id.to_string()))
        }
    }

    #[tokio::test]
    async fn a_provider_is_called_through_the_contract() {
        let provider: Arc<dyn BillingProvider> = Arc::new(Refusing);
        let refused: Result<(), BillingError> = Err(BillingError::NotEnabled);
        let customer = NewCustomer {
            name: "A",
            id: "project-1",
            email: "a@b.c",
        };
        assert_eq!(
            provider.create_customer(customer).await,
            Err(BillingError::NotEnabled)
        );
        let plan = SubscriptionPlan::from_env_value("Growth,price_gm,price_gy,22,220,2,14");
        let subscribe = SubscribeToPlan {
            project_id: "project-1",
            customer_id: "cus",
            server_metered_plans: &[],
            plan: &plan,
            quantity: 1,
            is_yearly: false,
            trial: Trial::None,
            default_payment_method_id: None,
            promo_code: None,
        };
        assert_eq!(
            provider.subscribe_to_plan(subscribe).await,
            Err(BillingError::NotEnabled)
        );
        let metered = SubscribeToMeteredPlan {
            project_id: "project-1",
            customer_id: "cus",
            server_metered_plans: &[],
            trial_date: None,
            default_payment_method_id: None,
            promo_code: None,
            metadata: &[],
        };
        assert_eq!(
            provider.subscribe_to_metered_plan(metered).await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.is_promo_code_valid("WELCOME").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.change_plan("sub", &[], "price").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(provider.change_quantity("sub", 2, "price").await, refused);
        let plan = MeteredPlanPrice {
            product_type: ProductType::Logs,
            price_id: Some("price_logs".into()),
        };
        assert_eq!(
            provider
                .add_or_update_metered_pricing(
                    "sub",
                    &plan,
                    1,
                    MeteredUsageWriteOptions::new(&Refused)
                )
                .await,
            Err(BillingError::PaymentRequired("cus".into()))
        );
        assert_eq!(
            provider.pay_invoice("in").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.extend_trial("sub", 1, 0).await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(provider.cancel_subscription("sub").await, refused);
        // The one call it answers: how long the customer's id is.
        assert_eq!(provider.get_customer_balance("cus").await, Ok(3));
        assert_eq!(
            provider.get_subscription_items("sub").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.get_subscription("sub").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.get_subscription_status("sub").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.list_subscription_statuses(None, 100).await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.get_payment_methods("cus").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.has_payment_methods("cus").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.set_default_payment_method("cus", "pm").await,
            refused
        );
        assert_eq!(
            provider.make_payment_method_default("cus", "pm").await,
            refused
        );
        assert_eq!(
            provider
                .sync_subscription_payment_methods_with_customer_default("cus")
                .await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(provider.delete_payment_method("cus", "pm").await, refused);
        assert_eq!(
            provider.get_setup_intent_secret("cus").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.get_invoices("cus").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.get_invoice("cus", "in").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(provider.void_invoice("in").await, refused);
        assert_eq!(
            provider
                .generate_invoice_and_charge_customer(InvoiceCharge {
                    customer_id: "cus",
                    item_text: "AI Balance Recharge",
                    amount_in_usd: 25.0,
                })
                .await,
            refused
        );
        assert_eq!(
            provider.pay_invoice_with_options("cus", "in", true).await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.get_payment_intent("pi_1").await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider.should_send_invoices_by_email("cus").await,
            Ok(false)
        );
        assert_eq!(
            provider
                .generate_invoice_and_charge_customer_with_email(
                    InvoiceCharge {
                        customer_id: "cus",
                        item_text: "AI Balance Recharge",
                        amount_in_usd: 25.0,
                    },
                    Some(InvoiceEmailOptions {
                        send_invoice_by_email: true,
                        recipient_emails: &["fin@example.com"],
                        project_id: Some("proj-1"),
                    }),
                )
                .await,
            refused
        );
        assert_eq!(
            provider
                .recharge_balance(BalanceRecharge {
                    project_id: "proj-1",
                    balance: crate::MarketplaceBalanceType::Ai,
                    charge: InvoiceCharge {
                        customer_id: "cus",
                        item_text: "AI Balance Recharge",
                        amount_in_usd: 25.0,
                    },
                    email: InvoiceEmailOptions::default(),
                    fills_low_balance: false,
                })
                .await,
            Err(BillingError::NotEnabled)
        );
        // It keeps no record of what it charged, so there is nothing to settle.
        assert_eq!(provider.settle_balance_recharges().await, Ok(0));
        assert_eq!(
            provider
                .record_marketplace_balance_recharge(MarketplaceBalanceRecharge {
                    project_id: "proj-1",
                    balance_type: crate::MarketplaceBalanceType::Ai,
                    amount_in_usd: 25.0,
                    is_automatic: false,
                })
                .await,
            Err(BillingError::NotEnabled)
        );
        let plan_for_change =
            SubscriptionPlan::from_env_value("Scale,price_sm,price_sy,99,990,3,14");
        let plan_change = || ChangePlanRequest {
            project_id: "proj-1",
            subscription_id: "sub_1",
            metered_subscription_id: Some("sub_m"),
            server_metered_plans: &[],
            new_plan: &plan_for_change,
            quantity: 5,
            is_yearly: false,
            end_trial_at: None,
            require_payment_method: true,
        };
        assert_eq!(
            provider.change_plan_full(plan_change()).await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider
                .subscribe_after_a_purchase("cus_1", plan_change())
                .await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider
                .extend_trial_to_date(ExtendTrialRequest {
                    subscription_id: "sub_1",
                    metered_subscription_id: Some("sub_m"),
                    trial_ends_at: chrono::Utc::now(),
                    now: chrono::Utc::now(),
                })
                .await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider
                .update_customer_business_details(CustomerBusinessDetails {
                    customer_id: "cus_1",
                    business_details: "Acme Inc",
                    country_code: Some("US"),
                    finance_accounting_email: Some("fin@acme.test"),
                    send_invoices_by_email: Some(true),
                })
                .await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider
                .create_coupon(ResellerCouponRequest {
                    name: "Reseller 100%",
                    percent_off: 100.0,
                    max_redemptions: Some(1),
                    duration_in_months: None,
                    metadata: &[("licenseKey", "lic-1")],
                })
                .await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(
            provider
                .metered_billing_start("cus_1", chrono::Utc::now())
                .await,
            Err(BillingError::NotEnabled)
        );
        assert_eq!(format!("{provider:?}"), "Refusing");
    }
}
