//! Project billing routes (`#14264`, `#13889`) and auto-recharge helpers split into
//! `auto_recharge`, `plan_and_trial`, `balance_and_invoices`, and `delete_project`.

mod auto_recharge;
mod balance_and_invoices;
mod delete_project;
mod plan_and_trial;
#[cfg(test)]
mod tests;

pub use auto_recharge::{
    billing_error_to_domain, clear_auto_recharge_failed, compute_sms_or_call_auto_recharge_state,
    format_usd_amount_text, mark_auto_recharge_failed, recharge_if_balance_is_low,
    recharge_sms_or_call_balance, AutoRechargeRequest,
};
use auto_recharge::{data_object, forget_invoice_list_cache};
pub(crate) use balance_and_invoices::{adjust_balance, admin_invoices, admin_void_invoice};
pub(crate) use delete_project::delete_project;
pub(crate) use plan_and_trial::{admin_change_plan, change_plan, extend_trial};

use async_trait::async_trait;
use ou_billing::{BillingError, MeteredPlanPrice, MeteredPlanReportOptions, ServerMeteredPlan};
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
