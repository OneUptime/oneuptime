//! `ou-billing`: the billing provider Community code asks the Enterprise
//! Edition for, in Community types (Node's
//! `packages/Common/Server/Types/Billing/BillingProvider.ts`, which core's
//! `BillingService` hands every payment-provider call to through
//! `EnterpriseEdition.getBillingProvider()`), and core's `BillingService`
//! facade itself.
//!
//! The contract is the Community Edition's; its implementation is the
//! Enterprise Edition's (`ee/Rust`'s Stripe provider), handed to the server
//! by the Enterprise module (`ou_app::enterprise::EnterpriseModule`). A
//! server without the Enterprise module, or without billing, has no provider,
//! and [`BillingService`] answers each call as Node's does then: "Billing is
//! not enabled for this server.".

mod error;
#[cfg(test)]
mod fake;
mod metered;
mod plan;
mod provider;
mod recharge;
mod service;
mod subscribe;
mod types;

pub use error::{
    payment_not_completed_message, BillingError, BILLING_NOT_ENABLED, CLIENT_SECRET_MISSING,
    INVOICE_NOT_GENERATED, MIN_REQUIRED_PAYMENT_METHOD_NOT_MET, PAYMENT_METHOD_NOT_OWNED,
    PAYMENT_PROVIDER_REFUSED_MESSAGE, PROMO_CODE_INVALID, SUBSCRIPTION_ITEM_NOT_FOUND,
    UNEXPECTED_INVOICE_DISCOUNT,
};
pub use metered::{
    BeforeUsageWrite, LiveUsageAuthorization, MeteredPaymentCheck, MeteredPlanPrice,
    MeteredPlanReportOptions, MeteredReportAuthorization, MeteredUsageWriteOptions, ProductType,
    ServerMeteredPlan, UsageWriteFuture,
};
pub use plan::{
    active_monitor_limit_refusal_message, is_plan_gated_table_switch_off,
    plan_upgrade_required_message, ActiveMonitorLimitKind, ActiveMonitorPlanLimit,
    SubscriptionPlan, SubscriptionPlans, ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN,
    PLAN_GATED_TABLE_SWITCH_COLUMN,
};
pub use provider::BillingProvider;
pub use recharge::{BalanceRecharge, BalanceRecharged};
pub use service::{BillingService, BillingSettings};
pub use subscribe::{
    ChangePlanOutcome, ChangePlanRequest, CustomerBusinessDetails, ExtendTrialRequest,
    MeteredSubscription, NewCustomer, PlanSubscription, ResellerCouponRequest,
    SubscribeToMeteredPlan, SubscribeToPlan, Trial,
};
pub use types::{
    cloud_marketplace_display_name, is_subscription_active, BillingSubscription, Invoice,
    InvoiceCharge, InvoiceEmailOptions, InvoicePaymentResult, MarketplaceBalanceRecharge,
    MarketplaceBalanceType, PaymentIntentState, PaymentMethod, SubscriptionItemSpec,
    SubscriptionStatus, SubscriptionStatusEntry, SubscriptionStatusPage,
};
