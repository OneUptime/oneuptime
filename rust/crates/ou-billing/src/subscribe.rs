//! What creating a project's customer and subscriptions is handed, and what
//! it answers (Node's `BillingProvider.createCustomer`, `subscribeToPlan` and
//! `subscribeToMeteredPlan`), as `ProjectService.onCreateSuccess` asks for
//! them.

use chrono::{DateTime, Utc};
use std::sync::Arc;

use crate::{ServerMeteredPlan, SubscriptionPlan};

/// A project's customer at the payment provider (`createCustomer`'s
/// `{ name, id, email }`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NewCustomer<'a> {
    /// The project's name.
    pub name: &'a str,
    /// The project's id, which the customer's metadata keeps.
    pub id: &'a str,
    /// The email of the project's owner (`Project.createdOwnerEmail`).
    pub email: &'a str,
}

/// The trial a new subscription starts with (`subscribeToPlan`'s `trial`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trial {
    /// None: Node's `false`, or no trial given.
    None,
    /// The plan's own trial (`SubscriptionPlan::trial_period`), from now:
    /// Node's `true`.
    PlansTrial,
    /// One that ends then, if that is still ahead: a trial a plan change
    /// hands over.
    Until(DateTime<Utc>),
}

/// What subscribing a customer to a plan is handed (`subscribeToPlan`).
#[derive(Debug, Clone, Copy)]
pub struct SubscribeToPlan<'a> {
    /// The project subscribed, whose usage the metered plans report.
    pub project_id: &'a str,
    /// The project's customer at the provider.
    pub customer_id: &'a str,
    /// Every metered plan (`MeteredPlanUtil.getAllMeteredPlans`): those with
    /// a price are the metered subscription's items, and each then reports
    /// the project's usage to it.
    pub server_metered_plans: &'a [Arc<dyn ServerMeteredPlan>],
    /// The plan whose price the flat-fee subscription carries.
    pub plan: &'a SubscriptionPlan,
    /// The seats billed.
    pub quantity: u64,
    /// Whether the plan's yearly price is billed, else its monthly one.
    pub is_yearly: bool,
    /// The trial both subscriptions start with.
    pub trial: Trial,
    /// A payment method both subscriptions are pinned to, ahead of the
    /// customer's default for as long as they live. Leave it out unless that
    /// is really wanted.
    pub default_payment_method_id: Option<&'a str>,
    /// A coupon both subscriptions get.
    pub promo_code: Option<&'a str>,
}

/// What subscribing a customer to the metered plans is handed
/// (`subscribeToMeteredPlan`).
#[derive(Debug, Clone, Copy)]
pub struct SubscribeToMeteredPlan<'a> {
    /// The project subscribed, whose usage the metered plans report.
    pub project_id: &'a str,
    /// The project's customer at the provider.
    pub customer_id: &'a str,
    /// Every metered plan, as [`SubscribeToPlan::server_metered_plans`].
    pub server_metered_plans: &'a [Arc<dyn ServerMeteredPlan>],
    /// When its trial ends: one still ahead makes it a trial; otherwise it
    /// bills from now.
    pub trial_date: Option<DateTime<Utc>>,
    /// A payment method it is pinned to, as
    /// [`SubscribeToPlan::default_payment_method_id`].
    pub default_payment_method_id: Option<&'a str>,
    /// A coupon it gets.
    pub promo_code: Option<&'a str>,
    /// What its metadata keeps.
    pub metadata: &'a [(&'a str, &'a str)],
}

/// The subscriptions a customer was subscribed to (`subscribeToPlan`'s
/// answer), which the project keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanSubscription {
    /// The flat-fee subscription, which carries the plan's price.
    pub subscription_id: String,
    /// The metered subscription, which carries the usage.
    pub metered_subscription_id: String,
    /// When their trial ends: `None` without one (`trialEndsAt`).
    pub trial_ends_at: Option<DateTime<Utc>>,
}

/// The metered subscription a customer was subscribed to
/// (`subscribeToMeteredPlan`'s answer).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MeteredSubscription {
    /// The metered subscription.
    pub metered_subscription_id: String,
    /// The trial date it was handed, as Node answers it.
    pub trial_ends_at: Option<DateTime<Utc>>,
}

/// What a full plan change (or subscription reactivation) is handed
/// (Node's `StripeBillingProvider.changePlan`).
#[derive(Debug, Clone, Copy)]
pub struct ChangePlanRequest<'a> {
    /// The project changing plans.
    pub project_id: &'a str,
    /// Current flat-fee subscription ID (`sub_...`).
    pub subscription_id: &'a str,
    /// Current metered subscription ID (`sub_...`), when present.
    pub metered_subscription_id: Option<&'a str>,
    /// Every metered plan (`MeteredPlanUtil.getAllMeteredPlans`), used when recreating a dead metered subscription.
    pub server_metered_plans: &'a [Arc<dyn ServerMeteredPlan>],
    /// Target subscription plan.
    pub new_plan: &'a SubscriptionPlan,
    /// Seat quantity to preserve on the flat-fee subscription item.
    pub quantity: u64,
    /// Whether the target price is yearly (`true`) or monthly (`false`).
    pub is_yearly: bool,
    /// Caller's known trial end date, if still in the future.
    pub end_trial_at: Option<DateTime<Utc>>,
    /// Whether a payment method on file is required (`false` only for master-admin moves).
    pub require_payment_method: bool,
}

/// Outcome of a full plan change or subscription reactivation
/// (Node's `StripeBillingProvider.changePlan` return value).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangePlanOutcome {
    /// Resulting flat-fee subscription ID (same when swapped in place, new when replaced).
    pub subscription_id: String,
    /// Resulting metered subscription ID (same when kept, new when replaced).
    pub metered_subscription_id: String,
    /// Effective trial end date applied to both subscriptions, if still in the future.
    pub trial_ends_at: Option<DateTime<Utc>>,
    /// Any replaced subscriptions that failed cancellation after retries and need follow-up.
    pub subscription_ids_pending_cancellation: Vec<String>,
}

/// Parameters for extending a project's trial to an exact target date
/// (Node's `StripeBillingProvider.extendTrial`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtendTrialRequest<'a> {
    /// Flat-fee subscription ID (`sub_...`).
    pub subscription_id: &'a str,
    /// Metered subscription ID (`sub_...`), moved before the flat-fee subscription.
    pub metered_subscription_id: Option<&'a str>,
    /// Target trial end date (must be in the future and <= 730 days ahead).
    pub trial_ends_at: DateTime<Utc>,
    /// Reference current time.
    pub now: DateTime<Utc>,
}

/// Customer invoice & business details synced to Stripe
/// (Node's `StripeBillingProvider.updateCustomerBusinessDetails`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CustomerBusinessDetails<'a> {
    /// Stripe customer ID (`cus_...`).
    pub customer_id: &'a str,
    /// Free-form company/address details.
    pub business_details: &'a str,
    /// Optional 2-letter ISO country code.
    pub country_code: Option<&'a str>,
    /// Optional comma/semicolon-separated finance/accounting emails.
    pub finance_accounting_email: Option<&'a str>,
    /// Optional toggle for emailing invoices (`metadata.send_invoices_by_email`).
    pub send_invoices_by_email: Option<bool>,
}

/// Stripe coupon creation request for reseller plans (Node's `createCoupon`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResellerCouponRequest<'a> {
    /// Coupon name.
    pub name: &'a str,
    /// Percentage discount (`0.0..=100.0`).
    pub percent_off: f64,
    /// Max redemptions (optional).
    pub max_redemptions: Option<u64>,
    /// Duration in months (`None` = `"forever"`, `Some(m)` = `"repeating"`).
    pub duration_in_months: Option<u32>,
    /// Optional Stripe coupon metadata pairs (e.g. `licenseKey`, `resellerPlanId`).
    pub metadata: &'a [(&'a str, &'a str)],
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_and_answers_copy_compare_and_print() {
        let customer = NewCustomer {
            name: "Acme",
            id: "project-1",
            email: "ops@acme.test",
        };
        let copied = customer;
        assert_eq!(copied, customer);
        assert!(format!("{customer:?}").contains("project-1"));

        let ends = DateTime::from_timestamp(1_900_000_000, 0);
        let plan = SubscriptionPlan::from_env_value("Growth,price_gm,price_gy,22,220,2,14");
        let request = SubscribeToPlan {
            project_id: "project-1",
            customer_id: "cus_1",
            server_metered_plans: &[],
            plan: &plan,
            quantity: 1,
            is_yearly: false,
            trial: Trial::PlansTrial,
            default_payment_method_id: None,
            promo_code: Some("WELCOME"),
        };
        let again = request;
        assert_eq!(again.trial, Trial::PlansTrial);
        assert_ne!(Trial::None, Trial::Until(ends.unwrap_or_default()));
        assert!(format!("{request:?}").contains("WELCOME"));

        let metered = SubscribeToMeteredPlan {
            project_id: "project-1",
            customer_id: "cus_1",
            server_metered_plans: &[],
            trial_date: ends,
            default_payment_method_id: Some("pm_1"),
            promo_code: None,
            metadata: &[("replaces", "sub_old")],
        };
        let again = metered;
        assert_eq!(again.metadata, [("replaces", "sub_old")]);
        assert!(format!("{metered:?}").contains("sub_old"));

        let subscribed = PlanSubscription {
            subscription_id: "sub_1".into(),
            metered_subscription_id: "sub_m".into(),
            trial_ends_at: ends,
        };
        assert_eq!(subscribed.clone(), subscribed);
        assert!(format!("{subscribed:?}").contains("sub_m"));
        let metered_only = MeteredSubscription {
            metered_subscription_id: "sub_m".into(),
            trial_ends_at: None,
        };
        assert_eq!(metered_only.clone(), metered_only);
        assert!(format!("{metered_only:?}").contains("sub_m"));
    }
}
