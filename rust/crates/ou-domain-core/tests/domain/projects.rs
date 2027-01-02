//! The project routes: billing and the master administrator's tools,
//! numbering and retention, saved sign-in settings, deletion and the
//! caller's own projects; the companion routers (can-send, products, SSO
//! listings, member onboarding); and the team-member routes.

use crate::recorded_recharges::{Asked, RecordedRecharges};
use crate::support::*;
use axum::http::StatusCode;
use chrono::{DateTime, TimeZone, Utc};
use ou_base_api::ProjectAuthState;
use ou_billing::{
    BillingError, BillingProvider, BillingSubscription, ExtendTrialRequest, Invoice, InvoiceCharge,
    InvoicePaymentResult, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
    NewCustomer, PaymentMethod, PlanSubscription, SubscribeToMeteredPlan, SubscribeToPlan,
    SubscriptionItemSpec, SubscriptionStatus, SubscriptionStatusPage,
};
use ou_db_pg::owed_notices::OwedNotice;
use ou_db_pg::PlanType;
use ou_domain_core::billing_projects::{
    PlanChanged, ProjectBillingHooks, ADMIN_INVOICE_NOT_FOUND_MESSAGE,
    ADMIN_INVOICE_OF_ANOTHER_PROJECT_MESSAGE, BILLING_DISABLED_NO_INVOICES_MESSAGE,
    NO_PAYMENTS_METHODS_MESSAGE, NO_USAGE_SUBSCRIPTION_MESSAGE, PROJECT_ID_MISMATCH_MESSAGE,
};
use ou_domain_core::projects::{
    CLEAR_PROJECT_PERSON_SIGN_IN_NOT_CLEARABLE_MESSAGE,
    CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE, CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE,
    INVITATION_NOT_IN_PROJECT_MESSAGE, LAST_TEAM_MEMBER_ERROR_MESSAGE,
    MAX_PEOPLE_PER_SAVED_SIGN_IN_SETTINGS_ASK,
    SAVED_SIGN_IN_SETTINGS_OF_PEOPLE_BAD_REQUEST_MESSAGE,
};
use ou_domain_core::{
    CoreDomainConfig, ProjectRecord, TeamRecord, UserRecord, UserTotpAuthenticator,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;

const READ_ONLY: &str = "This credential is read-only and cannot perform write operations.";
/// Node's refusal of a write through a read-only MCP grant.
const READ_ONLY_MCP: &str = "This MCP client was connected with read-only access, so it cannot make changes. Connect it again and allow read and write access.";
const NO_ACCESS: &str = "You are not authorized to access this project's data.";
const NOT_A_MEMBER: &str = "You are not authorized to access this project's data.";
const MASTER_ONLY: &str = "Unauthorized: Only master admins can perform this action.";
/// Node's refusal, on a master admin's route, of a request with no access
/// token: anonymous, or with an API key.
const ACCESS_TOKEN_REQUIRED: &str = "Unauthorized: Access token is required.";
const TOO_SHORT: &str = "Type at least 2 letters to search the project's members.";
const NEEDS_SESSION: &str = "A logged-in user session is required.";

const SUPPORT_TEAM: &str = "0e000000-0000-4000-8000-000000000011";
const PENDING_MEMBERSHIP: &str = "0e000000-0000-4000-8000-000000000012";
const SUPPORT_MEMBERSHIP: &str = "0e000000-0000-4000-8000-000000000013";
const ELSEWHERE_MEMBERSHIP: &str = "0e000000-0000-4000-8000-000000000014";

async fn project(fx: &Fixture, id: &str) -> Res<ProjectRecord> {
    fx.store
        .get_project(id)
        .await?
        .ok_or_else(|| "no such project".into())
}

async fn user(fx: &Fixture, id: &str) -> Res<UserRecord> {
    fx.store
        .get_user(id)
        .await?
        .ok_or_else(|| "no such user".into())
}

/// Makes `UNKNOWN_PROJECT` a project the sign-in layer knows - as it knows
/// one deleted a moment ago - with no record behind it.
fn known_but_gone(fx: &Fixture) {
    fx.resolver.add_project(ProjectAuthState {
        project_id: UNKNOWN_PROJECT.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
}

fn edit_project(fx: &Fixture, id: &str, name: &str, change: impl FnOnce(&mut ProjectRecord)) {
    let mut record = ProjectRecord::new(id, name);
    change(&mut record);
    fx.store.insert_project(record);
}

/// A team that may be left empty, holding `MEMBER`, and a pending
/// invitation to it for somebody who has not signed up.
fn seed_support_team(fx: &Fixture) {
    fx.store.insert_team(TeamRecord {
        id: SUPPORT_TEAM.to_string(),
        project_id: PROJECT.to_string(),
        name: "Support".to_string(),
        should_have_at_least_one_member: false,
    });
    fx.store.insert_team_member(membership(
        SUPPORT_MEMBERSHIP,
        SUPPORT_TEAM,
        MEMBER,
        "member@acme.test",
    ));
    let mut pending = membership(PENDING_MEMBERSHIP, SUPPORT_TEAM, OUTSIDER, "new@acme.test");
    pending.user_id = None;
    pending.name = "Nina New".to_string();
    pending.has_accepted_invitation = false;
    pending.has_signed_up = false;
    pending.invitation_email_sent = false;
    fx.store.insert_team_member(pending);
}

/// Controllable fake `BillingProvider` for testing all `#14264` project billing routes.
#[derive(Debug, Default)]
pub(crate) struct FakeBilling {
    state: Mutex<FakeBillingState>,
}

#[derive(Debug, Default)]
struct FakeBillingState {
    has_payment_methods: bool,
    invoices: Vec<Invoice>,
    changed_plans: Vec<(String, String)>,
    changed_quantities: Vec<(String, u64, String)>,
    extended_trials: Vec<(String, u32)>,
    extended_trial_dates: Vec<(String, Option<String>, DateTime<Utc>)>,
    voided_invoices: Vec<String>,
    canceled_subscriptions: Vec<String>,
    charges: Vec<(String, String, f64)>,
    fail_void_ids: Vec<String>,
}

impl FakeBilling {
    pub(crate) fn new(has_payment_methods: bool) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FakeBillingState {
                has_payment_methods,
                ..FakeBillingState::default()
            }),
        })
    }

    fn with_invoices(invoices: Vec<Invoice>) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(FakeBillingState {
                has_payment_methods: true,
                invoices,
                ..FakeBillingState::default()
            }),
        })
    }
}

#[async_trait::async_trait]
impl BillingProvider for FakeBilling {
    async fn create_customer(&self, _c: NewCustomer<'_>) -> Result<String, BillingError> {
        Ok("cus_fake".to_string())
    }
    async fn subscribe_to_plan(
        &self,
        _r: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn subscribe_to_metered_plan(
        &self,
        _r: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn is_promo_code_valid(&self, _c: &str) -> Result<bool, BillingError> {
        Ok(true)
    }
    async fn change_plan(
        &self,
        subscription_id: &str,
        _current_items: &[SubscriptionItemSpec],
        new_plan_price_id: &str,
    ) -> Result<BillingSubscription, BillingError> {
        self.state
            .lock()
            .changed_plans
            .push((subscription_id.to_string(), new_plan_price_id.to_string()));
        Ok(BillingSubscription {
            id: subscription_id.to_string(),
            customer_id: "cus_acme".to_string(),
            status: "active".to_string(),
            items: vec![SubscriptionItemSpec {
                item_id: "si_1".to_string(),
                price_id: new_plan_price_id.to_string(),
                quantity: Some(1),
            }],
            trial_end: None,
            collection_method: Some("charge_automatically".to_string()),
        })
    }
    async fn change_quantity(
        &self,
        subscription_id: &str,
        quantity: u64,
        plan_price_id: &str,
    ) -> Result<(), BillingError> {
        self.state.lock().changed_quantities.push((
            subscription_id.to_string(),
            quantity,
            plan_price_id.to_string(),
        ));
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
    async fn pay_invoice(&self, id: &str) -> Result<InvoicePaymentResult, BillingError> {
        Ok(InvoicePaymentResult {
            invoice_id: id.to_string(),
            status: "paid".to_string(),
        })
    }
    async fn extend_trial(
        &self,
        subscription_id: &str,
        trial_days: u32,
        now_unix_secs: i64,
    ) -> Result<i64, BillingError> {
        self.state
            .lock()
            .extended_trials
            .push((subscription_id.to_string(), trial_days));
        Ok(now_unix_secs + i64::from(trial_days) * 86_400)
    }
    async fn extend_trial_to_date(
        &self,
        request: ExtendTrialRequest<'_>,
    ) -> Result<(), BillingError> {
        self.state.lock().extended_trial_dates.push((
            request.subscription_id.to_string(),
            request.metered_subscription_id.map(str::to_string),
            request.trial_ends_at,
        ));
        Ok(())
    }
    async fn cancel_subscription(&self, subscription_id: &str) -> Result<(), BillingError> {
        self.state
            .lock()
            .canceled_subscriptions
            .push(subscription_id.to_string());
        Ok(())
    }
    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Ok(0)
    }
    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Ok(vec![SubscriptionItemSpec {
            item_id: "si_1".to_string(),
            price_id: "price_growth_m".to_string(),
            quantity: Some(1),
        }])
    }
    async fn get_subscription(&self, id: &str) -> Result<BillingSubscription, BillingError> {
        Ok(BillingSubscription {
            id: id.to_string(),
            customer_id: "cus_acme".to_string(),
            status: "active".to_string(),
            items: Vec::new(),
            trial_end: None,
            collection_method: None,
        })
    }
    async fn get_subscription_status(&self, id: &str) -> Result<SubscriptionStatus, BillingError> {
        let st = self.state.lock();
        let is_extended = st
            .extended_trial_dates
            .iter()
            .any(|(sub, metered, _)| sub == id || metered.as_deref() == Some(id));
        if is_extended {
            Ok(SubscriptionStatus::Trialing)
        } else {
            Ok(SubscriptionStatus::Active)
        }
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
        Ok(self.state.lock().has_payment_methods)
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
        Ok("seti_secret".to_string())
    }
    async fn get_invoices(&self, _customer_id: &str) -> Result<Vec<Invoice>, BillingError> {
        Ok(self.state.lock().invoices.clone())
    }
    async fn get_invoice(
        &self,
        _customer_id: &str,
        invoice_id: &str,
    ) -> Result<Invoice, BillingError> {
        self.state
            .lock()
            .invoices
            .iter()
            .find(|i| i.id == invoice_id)
            .cloned()
            .ok_or_else(|| BillingError::StripeApi {
                status: 404,
                message: "No such invoice".to_string(),
            })
    }
    async fn void_invoice(&self, invoice_id: &str) -> Result<(), BillingError> {
        let mut st = self.state.lock();
        if st.fail_void_ids.iter().any(|id| id == invoice_id) {
            return Err(BillingError::BadData("Cannot void in Stripe".to_string()));
        }
        st.voided_invoices.push(invoice_id.to_string());
        for inv in &mut st.invoices {
            if inv.id == invoice_id {
                inv.status = "void".to_string();
            }
        }
        Ok(())
    }
    async fn generate_invoice_and_charge_customer(
        &self,
        charge: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        self.state.lock().charges.push((
            charge.customer_id.to_string(),
            charge.item_text.to_string(),
            charge.amount_in_usd,
        ));
        Ok(())
    }
}

fn seed_billed_project(fx: &Fixture) {
    edit_project(fx, PROJECT, "Acme Prod", |p| {
        p.payment_provider_customer_id = Some("cus_acme".to_string());
        p.payment_provider_subscription_id = Some("sub_plan_1".to_string());
        p.payment_provider_metered_subscription_id = Some("sub_metered_1".to_string());
        p.payment_provider_plan_id = Some("price_growth_m".to_string());
        p.payment_provider_subscription_status = Some("active".to_string());
    });
}

#[tokio::test]
async fn a_billing_owner_changes_the_projects_plan() -> TestResult {
    let billing = FakeBilling::new(false);
    let billing_handle = Arc::clone(&billing);
    let fx = Fixture::build(CoreDomainConfig::default(), move |state| {
        state.billing_provider = Some(billing_handle);
    })?;
    known_but_gone(&fx);
    seed_billed_project(&fx);
    let uri = format!("/api/project/{PROJECT}/change-plan");

    // Without a payment method on file, non-master-admin plan change is refused (#14264).
    fx.put(&uri)
        .by_owner()
        .json(json!({ "data": { "paymentProviderPlanId": "price_scale_y" } }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, NO_PAYMENTS_METHODS_MESSAGE);
    assert!(billing.state.lock().changed_plans.is_empty());

    // Once a payment method exists, ProjectOwner changes the plan through Stripe,
    // preserving paid seats (`MAX(stored_seats, distinct TeamMember count, 1)`).
    let mut seated = project(&fx, PROJECT).await?;
    seated.payment_provider_subscription_seats = Some(5);
    fx.store.upsert_project(seated).await?;
    billing.state.lock().has_payment_methods = true;
    let reply = fx
        .put(&uri)
        .by_owner()
        .json(json!({ "data": { "paymentProviderPlanId": "price_scale_y" } }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    assert_eq!(
        billing.state.lock().changed_plans,
        vec![("sub_plan_1".to_string(), "price_scale_y".to_string())]
    );
    assert_eq!(
        billing.state.lock().changed_quantities,
        vec![("sub_plan_1".to_string(), 5, "price_scale_y".to_string())]
    );
    let saved = project(&fx, PROJECT).await?;
    assert_eq!(saved.plan, PlanType::Scale);
    assert_eq!(saved.payment_provider_subscription_seats, Some(5));
    assert_eq!(
        saved.payment_provider_plan_id.as_deref(),
        Some("price_scale_y")
    );
    assert!(saved.is_yearly);

    // ManageProjectBilling can also change the plan.
    grant(&fx.resolver, MEMBER, PROJECT, &["ManageProjectBilling"]);
    let reply = fx
        .put(&uri)
        .by_member()
        .json(json!({ "data": { "paymentProviderPlanId": "price_free_m" } }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    let saved = project(&fx, PROJECT).await?;
    assert_eq!(saved.plan, PlanType::Free);
    assert_eq!(
        saved.payment_provider_plan_id.as_deref(),
        Some("price_free_m")
    );

    // Tenant mismatch is refused.
    fx.put(&format!("/api/project/{OTHER_PROJECT}/change-plan"))
        .by_owner()
        .json(json!({ "data": { "paymentProviderPlanId": "price_scale_m" } }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, PROJECT_ID_MISMATCH_MESSAGE);

    for (body, message) in [
        (json!({}), "Plan ID is required to change plan"),
        (
            json!({ "data": { "paymentProviderPlanId": "price_unknown" } }),
            "That plan is not one this server offers, so nothing was changed or charged. Choose one of these plans: Free, Growth, Scale, Enterprise.",
        ),
    ] {
        fx.put(&uri)
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    grant(&fx.resolver, MEMBER, PROJECT, &["ProjectMember"]);
    fx.put(&uri)
        .by_member()
        .json(json!({ "data": { "paymentProviderPlanId": "price_scale_m" } }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "You need ProjectOwner or ManageProjectBilling permission to change project plan",
        );
    fx.put(&uri)
        .with_read_only_api_key()
        .json(json!({ "data": { "paymentProviderPlanId": "price_scale_m" } }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_ONLY);
    fx.put("/api/project/nope/change-plan")
        .by_owner()
        .json(json!({ "data": { "paymentProviderPlanId": "price_scale_m" } }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid project ID.");
    Ok(())
}

/// What the Enterprise Edition's billing was told of plan changes: each change, and each
/// marketplace-billed project's marketplace and new plan.
#[derive(Default)]
struct ToldPlanChanges(
    Mutex<Vec<(String, String, String)>>,
    Mutex<Vec<PlanChanged>>,
);

#[async_trait::async_trait]
impl ProjectBillingHooks for ToldPlanChanges {
    fn owed_for(&self, _change: &PlanChanged) -> Option<OwedNotice> {
        None
    }

    async fn after_plan_change(&self, change: &PlanChanged) {
        self.1.lock().push(change.clone());
    }

    async fn after_marketplace_plan_change(
        &self,
        project_id: uuid::Uuid,
        billing_marketplace: &str,
        payment_provider_plan_id: &str,
    ) {
        self.0.lock().push((
            project_id.to_string(),
            billing_marketplace.to_string(),
            payment_provider_plan_id.to_string(),
        ));
    }
}

/// A project a marketplace bills moves to another plan with no card (Node's
/// `changeMarketplaceBilledPlan`), and the Enterprise Edition's marketplace billing is told
/// (`afterMarketplacePlanChange`), so a Vercel resource's plan follows; a project billed by
/// card tells it nothing. Either change tells the Enterprise Edition's billing what changed,
/// from which plan to which, so it says so to the people who hear of a plan change.
#[tokio::test]
async fn a_marketplace_billed_projects_new_plan_is_told_to_its_marketplace() -> TestResult {
    let billing = FakeBilling::new(false);
    let told = Arc::new(ToldPlanChanges::default());
    let (billing_handle, hooks) = (Arc::clone(&billing), Arc::clone(&told));
    let fx = Fixture::build(CoreDomainConfig::default(), move |state| {
        state.billing_provider = Some(billing_handle);
        state.project_billing_hooks = Some(hooks);
    })?;
    edit_project(&fx, PROJECT, "Acme on Vercel", |p| {
        p.billing_marketplace = Some("Vercel".to_string());
        p.payment_provider_plan_id = Some("price_growth_m".to_string());
    });
    let uri = format!("/api/project/{PROJECT}/change-plan");

    fx.put(&uri)
        .by_owner()
        .json(json!({ "data": { "paymentProviderPlanId": "price_scale_m" } }))
        .send()
        .await?
        .assert_ok();
    let saved = project(&fx, PROJECT).await?;
    assert_eq!(saved.plan, PlanType::Scale);
    assert_eq!(
        saved.payment_provider_plan_id.as_deref(),
        Some("price_scale_m")
    );
    // No card is charged: the marketplace bills the new plan from its next hourly report.
    assert!(billing.state.lock().changed_plans.is_empty());
    assert_eq!(
        *told.0.lock(),
        vec![(
            PROJECT.to_string(),
            "Vercel".to_string(),
            "price_scale_m".to_string()
        )]
    );
    let project_id = uuid::Uuid::parse_str(PROJECT)?;
    assert_eq!(
        *told.1.lock(),
        vec![PlanChanged {
            project_id,
            from_plan_id: Some("price_growth_m".to_string()),
            to_plan_id: "price_scale_m".to_string(),
            subscription_ids_pending_cancellation: Vec::new(),
        }]
    );

    // A project billed by card changes plan through its card, and tells the marketplaces
    // nothing.
    seed_billed_project(&fx);
    billing.state.lock().has_payment_methods = true;
    fx.put(&uri)
        .by_owner()
        .json(json!({ "data": { "paymentProviderPlanId": "price_scale_y" } }))
        .send()
        .await?
        .assert_ok();
    assert_eq!(billing.state.lock().changed_plans.len(), 1);
    assert_eq!(told.0.lock().len(), 1);
    assert_eq!(
        told.1.lock().last(),
        Some(&PlanChanged {
            project_id,
            from_plan_id: Some("price_growth_m".to_string()),
            to_plan_id: "price_scale_y".to_string(),
            subscription_ids_pending_cancellation: Vec::new(),
        })
    );
    Ok(())
}

/// Extending a trial calls `BillingProvider::extend_trial`, updates the project's
/// trial end and status, and optionally voids open invoices (#14264).
#[tokio::test]
async fn a_master_administrator_extends_a_trial_from_the_later_of_its_end_and_now() -> TestResult {
    let billing = FakeBilling::with_invoices(vec![
        Invoice {
            id: "in_open_1".to_string(),
            amount: 2200,
            currency_code: "usd".to_string(),
            subscription_id: Some("sub_plan_1".to_string()),
            status: "open".to_string(),
            downloadable_link: "https://stripe.test/in_open_1.pdf".to_string(),
            customer_id: "cus_acme".to_string(),
            invoice_date: Utc
                .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
                .single()
                .ok_or("valid date")?,
            invoice_number: Some("INV-001".to_string()),
            payment_intent_id: None,
        },
        Invoice {
            id: "in_paid_1".to_string(),
            amount: 1000,
            currency_code: "usd".to_string(),
            subscription_id: Some("sub_plan_1".to_string()),
            status: "paid".to_string(),
            downloadable_link: String::new(),
            customer_id: "cus_acme".to_string(),
            invoice_date: Utc
                .with_ymd_and_hms(2025, 12, 1, 0, 0, 0)
                .single()
                .ok_or("valid date")?,
            invoice_number: Some("INV-000".to_string()),
            payment_intent_id: None,
        },
    ]);
    let billing_handle = Arc::clone(&billing);
    let fx = Fixture::build(CoreDomainConfig::default(), move |state| {
        state.billing_provider = Some(billing_handle);
    })?;
    seed_billed_project(&fx);
    let uri = format!("/api/project/{PROJECT}/extend-trial");

    let reply = fx
        .put(&uri)
        .by_master()
        .json(json!({
            "data": {
                "trialEndsAt": "2026-01-08T12:34:56.000Z",
                "voidOpenInvoices": true,
            }
        }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "voidedInvoiceIds": ["in_open_1"],
            "failedToVoidInvoices": [],
        })
    );
    let expected_end = Utc
        .with_ymd_and_hms(2026, 1, 8, 12, 34, 56)
        .single()
        .ok_or("valid date")?;
    assert_eq!(
        billing.state.lock().extended_trial_dates,
        vec![(
            "sub_plan_1".to_string(),
            Some("sub_metered_1".to_string()),
            expected_end,
        )]
    );
    assert!(
        billing.state.lock().extended_trials.is_empty(),
        "must call exact-timestamp extend_trial_to_date instead of day-rounded extend_trial"
    );
    assert_eq!(billing.state.lock().voided_invoices, vec!["in_open_1"]);
    let saved = project(&fx, PROJECT).await?;
    assert_eq!(
        saved.trial_ends_at_ms,
        Some(expected_end.timestamp_millis())
    );
    assert_eq!(
        saved.payment_provider_subscription_status.as_deref(),
        Some("trialing")
    );
    assert_eq!(
        saved
            .payment_provider_metered_subscription_status
            .as_deref(),
        Some("trialing")
    );

    // Missing metered subscription must refuse with NO_USAGE_SUBSCRIPTION_MESSAGE (#16134).
    let mut without_metered = saved;
    without_metered.payment_provider_metered_subscription_id = None;
    fx.store.upsert_project(without_metered).await?;
    fx.put(&uri)
        .by_master()
        .json(json!({ "data": { "trialEndsAt": "2026-01-10T00:00:00.000Z" } }))
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, NO_USAGE_SUBSCRIPTION_MESSAGE);

    for (body, message) in [
        (json!({}), "Trial end date is required to extend the trial"),
        (
            json!({ "data": { "trialEndsAt": "not-a-date" } }),
            "Trial end date is not a valid date",
        ),
        (
            json!({ "data": { "trialEndsAt": "2025-12-31T00:00:00.000Z" } }),
            "Trial end date must be in the future",
        ),
    ] {
        fx.put(&uri)
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    fx.put(&uri)
        .by_owner()
        .json(json!({ "data": { "trialEndsAt": "2026-01-10T00:00:00.000Z" } }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    Ok(())
}

#[tokio::test]
async fn a_master_administrator_changes_a_plan_and_adjusts_the_balance() -> TestResult {
    // Master admin changes plan even with NO payment method on file (#14264).
    let billing = FakeBilling::new(false);
    let billing_handle = Arc::clone(&billing);
    let fx = Fixture::build(CoreDomainConfig::default(), move |state| {
        state.billing_provider = Some(billing_handle);
    })?;
    seed_billed_project(&fx);
    let plan = format!("/api/project/{PROJECT}/admin-change-plan");
    let reply = fx
        .put(&plan)
        .by_master()
        .json(json!({ "data": { "paymentProviderPlanId": "price_ent_m" } }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    assert_eq!(project(&fx, PROJECT).await?.plan, PlanType::Enterprise);

    for (body, message) in [
        (json!({}), "Plan ID is required to change plan"),
        (
            json!({ "data": { "paymentProviderPlanId": "price_platinum" } }),
            "That plan is not one this server offers, so nothing was changed or charged. Choose one of these plans: Free, Growth, Scale, Enterprise.",
        ),
        (
            json!({ "data": { "paymentProviderPlanId": "price_ent_m" } }),
            "This project is already on that plan.",
        ),
    ] {
        fx.put(&plan)
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }

    let balance = format!("/api/project/{PROJECT}/adjust-balance");
    edit_project(&fx, PROJECT, "Acme Prod", |p| {
        p.sms_or_call_balance_cents = 5_000;
        p.low_sms_or_call_notification_sent = true;
    });
    let reply = fx
        .put(&balance)
        .by_master()
        .json(json!({
            "data": {
                "balanceType": "SmsOrCall",
                "adjustmentType": "Add",
                "amountInUSD": 15.5,
                "reason": "Goodwill credit",
            }
        }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "previousBalanceInUSDCents": 5_000, "newBalanceInUSDCents": 6_550 })
    );
    assert!(
        !project(&fx, PROJECT)
            .await?
            .low_sms_or_call_notification_sent
    );

    // Deducting more than the balance is refused with NBSP-formatted USD amounts.
    fx.put(&balance)
        .by_master()
        .json(json!({
            "data": {
                "balanceType": "SmsOrCall",
                "adjustmentType": "Deduct",
                "amountInUSD": 70,
                "reason": "Typo",
            }
        }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "The balance was not changed: 70\u{00A0}USD is more than the 65.5\u{00A0}USD the balance holds. Deduct 65.5\u{00A0}USD or less.",
        );

    // AI balance Set adjustment with numeric string.
    let reply = fx
        .put(&balance)
        .by_master()
        .json(json!({
            "data": {
                "balanceType": "AI",
                "adjustmentType": "Set",
                "amountInUSD": "25.00",
                "reason": "Starter AI credit",
            }
        }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({ "previousBalanceInUSDCents": 0, "newBalanceInUSDCents": 2_500 })
    );
    assert_eq!(project(&fx, PROJECT).await?.ai_balance_cents, 2_500);

    // Exceeding max single adjustment ($10,000) is refused.
    fx.put(&balance)
        .by_master()
        .json(json!({
            "data": {
                "balanceType": "AI",
                "adjustmentType": "Add",
                "amountInUSD": 10_000.01,
                "reason": "Too big",
            }
        }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "The balance was not changed: one adjustment can be 10000\u{00A0}USD at most. Adjust it in steps of 10000\u{00A0}USD or less.",
        );

    for uri in [&plan, &balance] {
        fx.put(uri)
            .by_owner()
            .json(json!({ "data": { "paymentProviderPlanId": "price_free_m" } }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    }
    Ok(())
}

#[tokio::test]
async fn a_master_administrator_lists_and_voids_invoices() -> TestResult {
    let billing = FakeBilling::with_invoices(vec![
        Invoice {
            id: "in_older".to_string(),
            amount: 900,
            currency_code: "usd".to_string(),
            subscription_id: Some("sub_metered_1".to_string()),
            status: "paid".to_string(),
            downloadable_link: "https://stripe.test/in_older.pdf".to_string(),
            customer_id: "cus_acme".to_string(),
            invoice_date: Utc
                .with_ymd_and_hms(2025, 12, 1, 0, 0, 0)
                .single()
                .ok_or("valid date")?,
            invoice_number: Some("INV-001".to_string()),
            payment_intent_id: None,
        },
        Invoice {
            id: "in_newer".to_string(),
            amount: 2_200,
            currency_code: "usd".to_string(),
            subscription_id: Some("sub_plan_1".to_string()),
            status: "open".to_string(),
            downloadable_link: "https://stripe.test/in_newer.pdf".to_string(),
            customer_id: "cus_acme".to_string(),
            invoice_date: Utc
                .with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
                .single()
                .ok_or("valid date")?,
            invoice_number: Some("INV-002".to_string()),
            payment_intent_id: None,
        },
        Invoice {
            id: "in_other_customer".to_string(),
            amount: 500,
            currency_code: "usd".to_string(),
            subscription_id: None,
            status: "open".to_string(),
            downloadable_link: String::new(),
            customer_id: "cus_stranger".to_string(),
            invoice_date: Utc
                .with_ymd_and_hms(2025, 11, 1, 0, 0, 0)
                .single()
                .ok_or("valid date")?,
            invoice_number: None,
            payment_intent_id: None,
        },
    ]);
    let billing_handle = Arc::clone(&billing);
    let fx = Fixture::build(CoreDomainConfig::default(), move |state| {
        state.billing_provider = Some(billing_handle);
    })?;
    seed_billed_project(&fx);

    let list = format!("/api/project/{PROJECT}/admin-invoices");
    let reply = fx.get(&list).by_master().send().await?;
    reply.assert_ok();
    // Sorted newest first with billedFor tag ("plan" vs "usage").
    assert_eq!(reply.json["invoices"][0]["id"], "in_newer");
    assert_eq!(reply.json["invoices"][0]["billedFor"], "plan");
    assert_eq!(reply.json["invoices"][0]["amount"], 2_200);
    assert_eq!(reply.json["invoices"][1]["id"], "in_older");
    assert_eq!(reply.json["invoices"][1]["billedFor"], "usage");

    let void = format!("/api/project/{PROJECT}/admin-void-invoice");
    let reply = fx
        .put(&void)
        .by_master()
        .json(json!({ "data": { "paymentProviderInvoiceId": "in_newer" } }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    assert_eq!(billing.state.lock().voided_invoices, vec!["in_newer"]);

    for (body, message) in [
        (json!({}), "Invoice ID is required."),
        (
            json!({ "data": { "paymentProviderInvoiceId": "in_missing" } }),
            ADMIN_INVOICE_NOT_FOUND_MESSAGE,
        ),
        (
            json!({ "data": { "paymentProviderInvoiceId": "in_other_customer" } }),
            ADMIN_INVOICE_OF_ANOTHER_PROJECT_MESSAGE,
        ),
    ] {
        fx.put(&void)
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }

    // With billing disabled, admin-invoices refuses with Node's exact message.
    let self_hosted = Fixture::build(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    self_hosted
        .get(&list)
        .by_master()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            BILLING_DISABLED_NO_INVOICES_MESSAGE,
        );

    fx.get(&list)
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    fx.put(&void)
        .by_owner()
        .json(json!({ "data": { "paymentProviderInvoiceId": "in_newer" } }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    Ok(())
}

/// Numbering and retention are read by anyone of the project with the route's
/// read permission when `:id` matches the authenticated tenant (#13943).
#[tokio::test]
async fn numbering_and_retention_are_read_by_the_projects_principals() -> TestResult {
    let fx = Fixture::new()?;
    known_but_gone(&fx);
    grant(&fx.resolver, OWNER, UNKNOWN_PROJECT, &["ProjectOwner"]);
    edit_project(&fx, PROJECT, "Acme Prod", |p| {
        p.numbering.incident_counter = 42;
        p.numbering.incident_prefix = "OPS-".to_string();
        p.numbering.incident_numbers_start_at = Some(100);
        p.retention.incident_days = 30;
        p.retention.eligible_incidents = 3;
        p.retention.eligible_alerts = 4;
        p.max_telemetry_retention_in_days = Some(45);
    });
    let mut gcfg = fx.store.get_global_config().await?;
    gcfg.max_incident_retention_in_days = Some(365);
    gcfg.max_alert_retention_in_days = Some(180);
    gcfg.max_telemetry_retention_in_days = Some(90);
    fx.store.set_global_config(gcfg).await?;

    let numbering = fx
        .get(&format!("/api/project/{PROJECT}/numbering"))
        .by_member()
        .send()
        .await?;
    numbering.assert_ok();
    assert_eq!(
        numbering.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    let rows = numbering.json["numbering"].as_array().ok_or("no array")?;
    assert_eq!(rows.len(), 6);
    assert_eq!(
        rows[0],
        json!({
            "kind": "Incident",
            "prefix": "OPS-",
            "highestNumber": 42,
            "nextNumber": 100,
            "numbersStartAt": 100,
        })
    );
    assert_eq!(rows[2]["kind"], "Alert");
    assert_eq!(rows[2]["prefix"], "ALT-");

    // Cross-tenant URL `:id` != `tenantid` is refused (422).
    fx.get(&format!("/api/project/{OTHER_PROJECT}/numbering"))
        .by_member()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);

    let retention = fx
        .get(&format!("/api/project/{PROJECT}/resolved-record-retention"))
        .with_api_key()
        .send()
        .await?;
    retention.assert_ok();
    assert_eq!(
        retention.json,
        json!({ "incidentMaximumInDays": 365, "alertMaximumInDays": 180 })
    );

    // A member who holds only a product-specific role (plus the ProjectUser marker every
    // project member holds) can read numbering and resolved-record-retention, matching the
    // schema read permissions of `Project.incidentNumbersStartAt` and `incidentRetentionInDays`,
    // while `telemetry-retention-limits` keeps the narrower `defaultTelemetryRetentionInDays` list.
    for (idx, product_role) in ["IncidentAdmin", "AlertAdmin", "EditProject"]
        .into_iter()
        .enumerate()
    {
        let user_id = format!("00000000-0000-4000-8000-0000000009{:02}", idx + 1);
        grant(
            &fx.resolver,
            &user_id,
            PROJECT,
            &[product_role, "ProjectUser"],
        );
        let token = sign(&fx.resolver, &user_id, false)?;
        let res = fx
            .get(&format!("/api/project/{PROJECT}/numbering"))
            .bearer(&token)
            .project(PROJECT)
            .send()
            .await?;
        res.assert_ok();
        let res = fx
            .get(&format!("/api/project/{PROJECT}/resolved-record-retention"))
            .bearer(&token)
            .project(PROJECT)
            .send()
            .await?;
        res.assert_ok();
        assert_eq!(
            res.json,
            json!({ "incidentMaximumInDays": 365, "alertMaximumInDays": 180 })
        );
        fx.get(&format!(
            "/api/project/{PROJECT}/telemetry-retention-limits"
        ))
        .bearer(&token)
        .project(PROJECT)
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to read this project's telemetry retention settings.",
        );
    }

    // Count requires ProjectOwner or ProjectAdmin (plain member is refused).
    fx.post(&format!(
        "/api/project/{PROJECT}/resolved-record-retention/count"
    ))
    .by_member()
    .json(json!({ "kind": "Incident", "retentionInDays": 30 }))
    .send()
    .await?
    .assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Only a Project Owner or Project Admin can count records due for retention.",
    );
    let count = fx
        .post(&format!(
            "/api/project/{PROJECT}/resolved-record-retention/count"
        ))
        .by_owner()
        .json(json!({ "kind": "Incident", "retentionInDays": 30 }))
        .send()
        .await?;
    count.assert_ok();
    assert!(count.json["count"].is_u64());
    assert_eq!(count.json["isAtLeast"], false);

    let limits = fx
        .get(&format!(
            "/api/project/{PROJECT}/telemetry-retention-limits"
        ))
        .by_member()
        .send()
        .await?;
    limits.assert_ok();
    assert_eq!(
        limits.json,
        json!({
            "effectiveMaxInDays": 45,
            "source": "project",
            "serverMaxInDays": 90,
            "projectMaxOverrideInDays": 45,
        })
    );

    for (get, uri) in [
        (true, format!("/api/project/{PROJECT}/numbering")),
        (
            true,
            format!("/api/project/{PROJECT}/resolved-record-retention"),
        ),
        (
            false,
            format!("/api/project/{PROJECT}/resolved-record-retention/count"),
        ),
        (
            true,
            format!("/api/project/{PROJECT}/telemetry-retention-limits"),
        ),
    ] {
        let call = if get { fx.get(&uri) } else { fx.post(&uri) };
        call.by_outsider()
            .json(json!({ "kind": "Incident", "retentionInDays": 30 }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
        let call = if get { fx.get(&uri) } else { fx.post(&uri) };
        call.by_master()
            .json(json!({ "kind": "Incident", "retentionInDays": 30 }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
        let gone = uri.replace(PROJECT, UNKNOWN_PROJECT);
        let call = if get { fx.get(&gone) } else { fx.post(&gone) };
        call.bearer(&fx.owner)
            .project(UNKNOWN_PROJECT)
            .json(json!({ "kind": "Incident", "retentionInDays": 30 }))
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    }
    Ok(())
}

/// Two people of a project that manages sign-in with SSO saved a way in of
/// their own; the master administrator and the owner asking are never
/// counted, nor is a membership whose account is gone.
fn seed_saved_sign_in(fx: &Fixture, managed: bool) {
    edit_project(fx, PROJECT, "Acme Prod", |p| {
        p.require_sso_for_login = managed;
        p.manage_sign_in_with_sso = managed;
    });
    seed_support_team(fx);
    let mut member = UserRecord::new(MEMBER, "member@acme.test", "Milo Member");
    member.password_hash = Some("hash".to_string());
    member.password_salt = Some("salt".to_string());
    member.enable_two_factor_auth = true;
    member.totp_authenticators = vec![UserTotpAuthenticator {
        id: "0f000000-0000-4000-8000-0000000000c1".to_string(),
        name: "Phone".to_string(),
        secret: "secret".to_string(),
        is_verified: true,
    }];
    member.backup_code_hashes = vec!["b".to_string()];
    fx.store.insert_user(member);
    let mut owner = UserRecord::new(OWNER, "owner@acme.test", "Olive Owner");
    owner.has_local_sign_in = true;
    fx.store.insert_user(owner);
    let mut admin = UserRecord::new(MASTER, "master@oneuptime.test", "Mara Master");
    admin.is_master_admin = true;
    admin.has_local_sign_in = true;
    fx.store.insert_user(admin);
    fx.store.insert_team_member(membership(
        "0e000000-0000-4000-8000-000000000021",
        OWNERS_TEAM,
        MASTER,
        "master@oneuptime.test",
    ));
    // Somebody whose only way in is SSO already has nothing to clear.
    let mut sso_only = UserRecord::new(OUTSIDER, "sso@acme.test", "Sam Sso");
    sso_only.has_local_sign_in = false;
    fx.store.insert_user(sso_only);
    fx.store.insert_team_member(membership(
        "0e000000-0000-4000-8000-000000000022",
        SUPPORT_TEAM,
        OUTSIDER,
        "sso@acme.test",
    ));
    fx.store.insert_team_member(membership(
        "0e000000-0000-4000-8000-000000000023",
        SUPPORT_TEAM,
        "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee",
        "gone@acme.test",
    ));
}

#[tokio::test]
async fn saved_sign_in_settings_are_counted_only_where_sso_manages_sign_in() -> TestResult {
    let fx = Fixture::new()?;
    seed_saved_sign_in(&fx, false);
    fx.confirm_owner().await?;
    let uri = format!("/api/project/{PROJECT}/saved-sign-in-settings");
    let reply = fx.get(&uri).by_owner().send().await?;
    assert_eq!(reply.json, json!({ "peopleCount": 0 }));
    let people = fx
        .post(&format!("{uri}/people"))
        .by_owner()
        .json(json!({ "userIds": [MEMBER] }))
        .send()
        .await?;
    assert_eq!(people.json, json!({ "people": [] }));
    fx.post(&format!("{uri}/clear"))
        .by_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE,
        );
    fx.post(&format!("{uri}/people/{MEMBER}/clear"))
        .by_owner()
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            CLEAR_PROJECT_SIGN_IN_NEEDS_MANAGED_SSO_MESSAGE,
        );

    seed_saved_sign_in(&fx, true);
    let reply = fx.get(&uri).by_owner().send().await?;
    assert_eq!(reply.json, json!({ "peopleCount": 1 }));
    let people = fx
        .post(&format!("{uri}/people"))
        .by_owner()
        .json(json!({ "userIds": [MEMBER, OUTSIDER] }))
        .send()
        .await?;
    assert_eq!(
        people.json,
        json!({
            "people": [{
                "userId": MEMBER,
                "settings": {
                    "hasPassword": true,
                    "hasPasswordResetLink": false,
                    "isTwoFactorAuthEnabled": true,
                    "authenticatorAppCount": 1,
                    "passkeyAndSecurityKeyCount": 0,
                    "backupCodeCount": 1,
                },
            }],
        })
    );
    let named = fx
        .post(&format!("{uri}/people"))
        .by_owner()
        .json(json!({ "userIds": [MEMBER.to_uppercase()] }))
        .send()
        .await?;
    assert_eq!(named.json["people"][0]["userId"], MEMBER);
    // People are asked about by their user ids, a page of them at most.
    for asked in [
        json!({}),
        json!({ "userIds": "everyone" }),
        json!({ "userIds": [format!(" {MEMBER} ")] }),
        json!({ "userIds": [42] }),
    ] {
        fx.post(&format!("{uri}/people"))
            .by_owner()
            .json(asked)
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                SAVED_SIGN_IN_SETTINGS_OF_PEOPLE_BAD_REQUEST_MESSAGE,
            );
    }
    let too_many: Vec<String> = (0..=MAX_PEOPLE_PER_SAVED_SIGN_IN_SETTINGS_ASK)
        .map(|n| format!("0f000000-0000-4000-8000-{n:012}"))
        .collect();
    fx.post(&format!("{uri}/people"))
        .by_owner()
        .json(json!({ "userIds": too_many }))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Ask about at most 100 people at a time.",
        );
    Ok(())
}

#[tokio::test]
async fn an_owner_clears_the_sign_in_people_saved() -> TestResult {
    let fx = Fixture::new()?;
    seed_saved_sign_in(&fx, true);
    let uri = format!("/api/project/{PROJECT}/saved-sign-in-settings");

    // A clear waits until the owner's session confirmed it's theirs.
    let refused = fx
        .post(&format!("{uri}/people/{MEMBER}/clear"))
        .by_owner()
        .send()
        .await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST, "{}", refused.json);
    assert_eq!(refused.json["refusalCode"], "reauthentication_required");
    assert!(user(&fx, MEMBER).await?.password_hash.is_some());
    fx.confirm_owner().await?;

    // Somebody the owner may not clear is told the rule, never which part of it.
    for person in [OUTSIDER, MASTER, OWNER, "nope"] {
        fx.post(&format!("{uri}/people/{person}/clear"))
            .by_owner()
            .send()
            .await?
            .assert_error(
                StatusCode::BAD_REQUEST,
                CLEAR_PROJECT_PERSON_SIGN_IN_NOT_CLEARABLE_MESSAGE,
            );
    }
    let reply = fx
        .post(&format!("{uri}/people/{MEMBER}/clear"))
        .by_owner()
        .send()
        .await?;
    assert_eq!(reply.json, json!({ "peopleCleared": 1 }));
    let cleared = user(&fx, MEMBER).await?;
    assert_eq!(cleared.password_hash, None);
    assert!(!cleared.enable_two_factor_auth && cleared.totp_authenticators.is_empty());
    assert!(cleared.backup_code_hashes.is_empty());
    assert_eq!(cleared.sessions_without_sso, 0);

    seed_saved_sign_in(&fx, true);
    let reply = fx.post(&format!("{uri}/clear")).by_owner().send().await?;
    assert_eq!(reply.json, json!({ "peopleCleared": 1 }));
    assert_eq!(user(&fx, MEMBER).await?.password_hash, None);
    assert!(
        user(&fx, OWNER).await?.has_local_sign_in,
        "the caller keeps theirs"
    );
    assert!(
        user(&fx, MASTER).await?.has_local_sign_in,
        "so does a master admin"
    );
    Ok(())
}

#[tokio::test]
async fn saved_sign_in_settings_are_for_signed_in_project_owners() -> TestResult {
    let fx = Fixture::new()?;
    known_but_gone(&fx);
    seed_saved_sign_in(&fx, true);
    let base = format!("/api/project/{PROJECT}/saved-sign-in-settings");
    let routes = [
        (true, base.clone()),
        (false, format!("{base}/clear")),
        (false, format!("{base}/people")),
        (false, format!("{base}/people/{MEMBER}/clear")),
    ];
    for (get, uri) in &routes {
        let call = if *get { fx.get(uri) } else { fx.post(uri) };
        call.by_member().send().await?.assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE,
        );
        // Never by a master admin's standing.
        let call = if *get { fx.get(uri) } else { fx.post(uri) };
        call.by_master().send().await?.assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE,
        );
        let call = if *get { fx.get(uri) } else { fx.post(uri) };
        call.with_api_key()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NEEDS_SESSION);
    }
    for uri in [
        format!("{base}/clear"),
        format!("{base}/people/{MEMBER}/clear"),
    ] {
        fx.post(&uri)
            .through_read_only_mcp()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_ONLY_MCP);
    }
    for uri in [
        format!("/api/project/{UNKNOWN_PROJECT}/saved-sign-in-settings"),
        format!("/api/project/{UNKNOWN_PROJECT}/saved-sign-in-settings/clear"),
        format!("/api/project/{UNKNOWN_PROJECT}/saved-sign-in-settings/people/{MEMBER}/clear"),
    ] {
        let call = if uri.ends_with("settings") {
            fx.get(&uri)
        } else {
            fx.post(&uri)
        };
        call.by_master().send().await?.assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            CLEAR_PROJECT_SIGN_IN_OWNERS_ONLY_MESSAGE,
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_owner_deletes_the_project_and_it_is_gone() -> TestResult {
    let billing = FakeBilling::new(true);
    let billing_handle = Arc::clone(&billing);
    let fx = Fixture::build(CoreDomainConfig::default(), move |state| {
        state.billing_provider = Some(billing_handle);
    })?;
    seed_billed_project(&fx);
    let uri = format!("/api/project/{PROJECT}/delete-project");
    fx.post(&uri).by_member().send().await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "Only Project Owners can delete a project.",
    );
    fx.post(&uri)
        .with_read_only_api_key()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_ONLY);

    let reply = fx
        .post(&uri)
        .by_owner()
        .json(json!({ "data": { "deletionReason": "Moving to another org" } }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    assert_eq!(
        billing.state.lock().canceled_subscriptions,
        vec!["sub_plan_1", "sub_metered_1"]
    );
    assert!(fx.store.get_project(PROJECT).await?.is_none());
    fx.get(&format!("/api/project/{PROJECT}/numbering"))
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    fx.post(&uri)
        .by_owner()
        .send()
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Project not found.");

    grant(&fx.resolver, MEMBER, OTHER_PROJECT, &["DeleteProject"]);
    let reply = fx
        .post(&format!("/api/project/{OTHER_PROJECT}/delete-project"))
        .bearer(&fx.member)
        .project(OTHER_PROJECT)
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    Ok(())
}

#[tokio::test]
async fn a_user_lists_the_projects_they_have_joined() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    // An invitation not yet accepted, and a project that is gone.
    let mut invited = membership(
        ELSEWHERE_MEMBERSHIP,
        SUPPORT_TEAM,
        MEMBER,
        "member@acme.test",
    );
    invited.project_id = OTHER_PROJECT.to_string();
    invited.has_accepted_invitation = false;
    fx.store.insert_team_member(invited);
    let mut gone = membership(
        "0e000000-0000-4000-8000-000000000015",
        SUPPORT_TEAM,
        MEMBER,
        "member@acme.test",
    );
    gone.project_id = UNKNOWN_PROJECT.to_string();
    fx.store.insert_team_member(gone);

    let reply = fx
        .post("/api/project/list-user-projects")
        .bearer(&fx.member)
        .send()
        .await?;
    assert_eq!(reply.json["count"], json!(1));
    assert_eq!(reply.json["skip"], json!(0));
    assert_eq!(reply.json["limit"], json!(50));
    assert_eq!(reply.json["data"][0]["_id"], json!(PROJECT));
    assert_eq!(reply.json["data"][0]["id"], json!(PROJECT));
    assert_eq!(reply.json["data"][0]["name"], json!("Acme Prod"));
    assert_eq!(reply.json["data"][0]["plan"], json!("Growth"));
    fx.post("/api/project/list-user-projects")
        .with_api_key()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NEEDS_SESSION);
    Ok(())
}

/// Of a project whose required single sign-on this session has not gone through, the list says
/// what sends the person to sign in there and nothing else (`getProjectBeforeSsoSignIn`); of the
/// others, and of this one once they have, everything.
#[tokio::test]
async fn a_project_that_awaits_its_single_sign_on_is_listed_by_its_name_alone() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let mut elsewhere = membership(
        ELSEWHERE_MEMBERSHIP,
        SUPPORT_TEAM,
        MEMBER,
        "member@acme.test",
    );
    elsewhere.project_id = OTHER_PROJECT.to_string();
    fx.store.insert_team_member(elsewhere);
    // The person's own server may have more projects than one page of any other list.
    let list = "/api/project/list-user-projects?limit=1";
    let listed = |reply: &Reply| -> Vec<(Value, Value)> {
        let projects = reply.json["data"].as_array().cloned().unwrap_or_default();
        let told = |project: Value| (project["_id"].clone(), project);
        projects.into_iter().map(told).collect()
    };
    let reply = fx.post(list).bearer(&fx.member).send().await?;
    reply.assert_ok();
    let before = listed(&reply);
    assert_eq!(before.len(), 2, "{}", reply.json);

    fx.resolver.add_project(ProjectAuthState {
        project_id: OTHER_PROJECT.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: true,
    });
    let reply = fx.post(list).bearer(&fx.member).send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["count"], json!(2));
    for ((id, now), (_, whole)) in listed(&reply).iter().zip(&before) {
        if *id == json!(OTHER_PROJECT) {
            let name = &whole["name"];
            assert!(name.is_string(), "{whole}");
            assert_eq!(*now, json!({ "_id": id, "name": name, "isBlocked": false }));
        } else {
            assert_eq!(now, whole);
        }
    }

    fx.resolver.mark_sso_satisfied(MEMBER, OTHER_PROJECT);
    let reply = fx.post(list).bearer(&fx.member).send().await?;
    assert_eq!(listed(&reply), before);
    Ok(())
}

#[tokio::test]
async fn what_a_project_can_send_and_shows_is_read_by_its_principals() -> TestResult {
    let fx = Fixture::new()?;
    known_but_gone(&fx);
    // Cloud (`billing_enabled: true`) always answers { email: true, sms: true, call: true }.
    let reply = fx.get("/api/project-can-send").by_member().send().await?;
    reply.assert_ok();
    assert_eq!(
        reply.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    assert_eq!(
        reply.json,
        json!({ "email": true, "sms": true, "call": true })
    );

    // Self-hosted derives from GlobalConfig sending status & project Twilio health.
    let self_hosted = Fixture::build(
        CoreDomainConfig {
            billing_enabled: false,
            ..CoreDomainConfig::default()
        },
        |_| {},
    )?;
    let mut gcfg = self_hosted.store.get_global_config().await?;
    gcfg.email_configured = false;
    gcfg.twilio_configured = false;
    self_hosted.store.set_global_config(gcfg).await?;
    let reply = self_hosted
        .get("/api/project-can-send")
        .by_member()
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "email": false, "sms": false, "call": false })
    );

    let pin_reply = fx
        .post("/api/project-products/pins")
        .by_member()
        .json(json!({ "pinned": ["monitors", "incidents"] }))
        .send()
        .await?;
    pin_reply.assert_ok();
    assert_eq!(pin_reply.json["pinned"], json!(["monitors", "incidents"]));

    let mine = fx.get("/api/project-products").by_member().send().await?;
    mine.assert_ok();
    assert_eq!(mine.json["pinned"], json!(["monitors", "incidents"]));
    assert_eq!(mine.json["canChooseProducts"], false);
    assert!(mine.json["hidden"].is_array());
    assert!(mine.json["offOnServer"].is_object());

    let theirs = fx.get("/api/project-products").by_owner().send().await?;
    assert_eq!(theirs.json["pinned"], json!([]));
    assert_eq!(theirs.json["canChooseProducts"], true);

    // Both are a signed-in member's (Node's `assertAuthenticatedProjectMember`):
    // a key, an outsider and a master admin outside the project are refused.
    grant(&fx.resolver, OWNER, UNKNOWN_PROJECT, &["ProjectOwner"]);
    for uri in ["/api/project-can-send", "/api/project-products"] {
        for call in [
            fx.get(uri).by_outsider(),
            fx.get(uri).with_api_key(),
            fx.get(uri).by_master(),
        ] {
            call.send()
                .await?
                .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
        }
        fx.get(uri)
            .bearer(&fx.owner)
            .project(UNKNOWN_PROJECT)
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    }
    Ok(())
}

#[tokio::test]
async fn product_visibility_is_an_owners_or_admins_and_pins_are_each_members() -> TestResult {
    let fx = Fixture::new()?;
    known_but_gone(&fx);

    // Hide a single product -> full ProjectProductsAnswer.
    let reply = fx
        .post("/api/project-products/visibility")
        .by_owner()
        .json(json!({ "product": "logs", "isShown": false }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["hidden"], json!(["logs"]));
    assert_eq!(reply.json["chosenBy"], "member");

    // Batch hide/show + preset + showAll.
    let preset_reply = fx
        .post("/api/project-products/visibility")
        .by_owner()
        .json(json!({ "preset": "uptime-and-status-pages" }))
        .send()
        .await?;
    preset_reply.assert_ok();
    assert!(preset_reply.json["hidden"]
        .as_array()
        .is_some_and(|a| a.contains(&json!("logs")) && !a.contains(&json!("monitors"))));

    // EditProject permission is allowed too (#13943).
    grant(&fx.resolver, MEMBER, PROJECT, &["EditProject"]);
    let show_all = fx
        .post("/api/project-products/visibility")
        .by_member()
        .json(json!({ "showAll": true }))
        .send()
        .await?;
    show_all.assert_ok();
    assert_eq!(show_all.json["hidden"], json!([]));

    // Plain member cannot choose products.
    grant(&fx.resolver, MEMBER, PROJECT, &["ProjectMember"]);
    fx.post("/api/project-products/visibility")
        .by_member()
        .json(json!({ "showAll": true }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Only someone who may edit the project can choose the products it shows.",
        );
    fx.post("/api/project-products/visibility")
        .by_outsider()
        .json(json!({ "showAll": true }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);

    // Pins read `pinned` (max 5 unique valid keys).
    let reply = fx
        .post("/api/project-products/pins")
        .by_owner()
        .json(json!({ "pinned": ["logs"] }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["pinned"], json!(["logs"]));
    assert_eq!(
        project(&fx, PROJECT).await?.user_pinned_products.get(OWNER),
        Some(&vec!["logs".to_string()])
    );
    fx.post("/api/project-products/pins")
        .by_owner()
        .json(json!({}))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Send pinned as a list of product keys.",
        );
    fx.post("/api/project-products/pins")
        .by_outsider()
        .json(json!({ "pinned": [] }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
    grant(&fx.resolver, MASTER, UNKNOWN_PROJECT, &["ProjectOwner"]);
    for uri in [
        "/api/project-products/visibility",
        "/api/project-products/pins",
    ] {
        fx.post(uri)
            .bearer(&fx.master)
            .project(UNKNOWN_PROJECT)
            .json(json!({ "showAll": true, "pinned": [] }))
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    }
    Ok(())
}

#[tokio::test]
async fn member_onboarding_is_configured_by_owners_and_finished_by_each_member() -> TestResult {
    let fx = Fixture::new()?;
    known_but_gone(&fx);
    let reply = fx.get("/api/member-onboarding").by_member().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json["effectivePhoneStepMode"], "optional");
    assert_eq!(reply.json["isRequirePhoneForOnCallOn"], false);
    assert_eq!(
        reply.json["userState"],
        json!({ "completedAt": null, "deferredAt": null })
    );
    assert_eq!(reply.json["shouldAutoOpen"], false);
    assert_eq!(reply.json["canEditConfig"], false);

    let reply = fx
        .post("/api/member-onboarding/config")
        .by_owner()
        .json(json!({
            "openForNewMembersOnJoin": true,
            "phoneStepMode": "required",
            "customInstructionsTitle": "Welcome aboard!",
        }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["config"]["openForNewMembersOnJoin"], true);
    assert_eq!(reply.json["config"]["phoneStepMode"], "required");
    assert_eq!(
        reply.json["config"]["customInstructionsTitle"],
        "Welcome aboard!"
    );
    assert_eq!(reply.json["effectivePhoneStepMode"], "required");
    assert_eq!(reply.json["canEditConfig"], true);

    fx.post("/api/member-onboarding/config")
        .by_member()
        .json(json!({ "phoneStepMode": "off" }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Only a Project Owner, Project Admin, or someone with Edit Project permission can change member onboarding settings.",
        );

    let reply = fx
        .post("/api/member-onboarding/defer")
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert!(reply.json["userState"]["deferredAt"].is_string());
    assert_eq!(reply.json["userState"]["completedAt"], Value::Null);
    assert_eq!(reply.json["shouldAutoOpen"], false);

    fx.advance_ms(1_000);
    let reply = fx
        .post("/api/member-onboarding/complete")
        .by_member()
        .send()
        .await?;
    reply.assert_ok();
    assert!(reply.json["userState"]["completedAt"].is_string());

    let mine = fx.get("/api/member-onboarding").by_member().send().await?;
    assert!(mine.json["userState"]["completedAt"].is_string());
    assert_eq!(mine.json["config"]["phoneStepMode"], "required");
    let theirs = fx.get("/api/member-onboarding").by_owner().send().await?;
    assert_eq!(theirs.json["userState"]["completedAt"], Value::Null);

    for uri in [
        "/api/member-onboarding/defer",
        "/api/member-onboarding/complete",
    ] {
        fx.post(uri)
            .with_api_key()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
        fx.post(uri)
            .by_outsider()
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
    }
    // Being a master admin makes nobody a member.
    fx.get("/api/member-onboarding")
        .by_master()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
    grant(&fx.resolver, MASTER, UNKNOWN_PROJECT, &["ProjectOwner"]);
    for (get, uri) in [
        (true, "/api/member-onboarding"),
        (false, "/api/member-onboarding/config"),
    ] {
        let call = if get { fx.get(uri) } else { fx.post(uri) };
        call.bearer(&fx.master)
            .project(UNKNOWN_PROJECT)
            .send()
            .await?
            .assert_error(StatusCode::NOT_FOUND, "Project not found.");
    }
    Ok(())
}

#[tokio::test]
async fn searching_members_finds_accepted_people_by_name_or_email_once() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let search = |body: Value| {
        fx.post("/api/team-member/search-members")
            .by_member()
            .json(body)
            .send()
    };
    let reply = search(json!({ "text": " MEMBER@ " })).await?;
    reply.assert_ok();
    assert_eq!(
        reply.json,
        json!({
            "members": [{
                "userId": MEMBER,
                "name": "member",
                "email": "member@acme.test",
            }],
        })
    );
    let by_name = search(json!({ "text": "own" })).await?;
    assert_eq!(by_name.json["members"][0]["userId"], OWNER);
    // Searching a string that matches neither accepted users nor invitee names returns empty.
    let nobody = search(json!({ "text": "zzzz-no-match" })).await?;
    assert_eq!(nobody.json["members"], json!([]));

    search(json!({})).await?.assert_error(
        StatusCode::BAD_REQUEST,
        "Send what was typed as text, a string.",
    );
    search(json!({ "text": " m " }))
        .await?
        .assert_error(StatusCode::BAD_REQUEST, TOO_SHORT);
    fx.post("/api/team-member/search-members")
        .by_outsider()
        .json(json!({ "text": "member" }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NO_ACCESS);
    Ok(())
}

#[tokio::test]
async fn invite_suggestions_offer_each_address_once() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let reply = fx
        .post("/api/team-member/invite-suggestions")
        .by_owner()
        .json(json!({ "text": "acme", "teamId": SUPPORT_TEAM }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(
        reply.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );
    let people = reply.json["people"].as_array().ok_or("no people")?;
    let mut emails: Vec<&str> = people.iter().filter_map(|s| s["email"].as_str()).collect();
    emails.sort_unstable();
    assert_eq!(
        emails,
        ["member@acme.test", "new@acme.test", "owner@acme.test"]
    );
    // Check standings relative to SUPPORT_TEAM: MEMBER is InThisTeam, Nina is InvitedToThisTeam, OWNER is Member.
    let standing_of = |email: &str| {
        people
            .iter()
            .find(|p| p["email"] == email)
            .and_then(|p| p["standing"].as_str())
    };
    assert_eq!(standing_of("member@acme.test"), Some("InThisTeam"));
    assert_eq!(standing_of("new@acme.test"), Some("InvitedToThisTeam"));
    assert_eq!(standing_of("owner@acme.test"), Some("Member"));

    let reply = fx
        .post(&format!(
            "/api/team-member/invite-suggestions-in-project/{PROJECT}"
        ))
        .bearer(&fx.master)
        .json(json!({ "text": "Nina" }))
        .send()
        .await?;
    reply.assert_ok();
    let invitee = fx
        .store
        .get_team_member(PENDING_MEMBERSHIP)
        .await?
        .ok_or("no invitation")?
        .user_id
        .unwrap_or_else(|| PENDING_MEMBERSHIP.to_string());
    assert_eq!(
        reply.json,
        json!({
            "people": [{
                "userId": invitee,
                "name": "Nina New",
                "email": "new@acme.test",
                "standing": "Invited",
            }]
        })
    );

    // Any principal of the project asks, a project API key too, as in
    // Node; a master admin outside it is not one.
    let reply = fx
        .post("/api/team-member/invite-suggestions")
        .with_api_key()
        .json(json!({ "text": "acme" }))
        .send()
        .await?;
    assert_eq!(reply.json["people"].as_array().map(Vec::len), Some(3));
    for call in [
        fx.post("/api/team-member/invite-suggestions").by_outsider(),
        fx.post("/api/team-member/invite-suggestions").by_master(),
    ] {
        call.json(json!({ "text": "acme" }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, NOT_A_MEMBER);
    }
    fx.post("/api/team-member/invite-suggestions-in-project/nope")
        .bearer(&fx.master)
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "The project to suggest people for must be a project's ID. Open the project from the Projects list, then try again.",
        );
    Ok(())
}

/// The Admin Dashboard's invitation forms work in no project: the project
/// is the one the path names - never the request's tenant, so a project
/// that is gone is a 404 rather than the 405 the browser signs out on - and
/// only a master administrator asks.
#[tokio::test]
async fn invite_suggestions_in_a_named_project_are_a_master_administrators() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let uri = format!("/api/team-member/invite-suggestions-in-project/{PROJECT}");
    for call in [fx.post(&uri).by_owner(), fx.post(&uri).by_member()] {
        call.json(json!({ "text": "acme" }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    }
    fx.post(&uri)
        .with_api_key()
        .json(json!({ "text": "acme" }))
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);
    // A tenant the request names as well is not the project read.
    let reply = fx
        .post(&uri)
        .bearer(&fx.master)
        .project(OTHER_PROJECT)
        .json(json!({ "text": "nina" }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["people"].as_array().map(Vec::len), Some(1));
    fx.post(&format!(
        "/api/team-member/invite-suggestions-in-project/{UNKNOWN_PROJECT}"
    ))
    .bearer(&fx.master)
    .json(json!({ "text": "acme" }))
    .send()
    .await?
    .assert_error(
        StatusCode::NOT_FOUND,
        "This project does not exist. It may have been deleted: open another one from the Projects list.",
    );
    Ok(())
}

const NOT_INVITED: &str = "They are no longer invited to this team. Reload the page to see who is.";

#[tokio::test]
async fn pending_invitations_are_listed_and_resent() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let reply = fx
        .post("/api/team-member/not-signed-up")
        .bearer(&fx.master)
        .json(json!({ "teamMemberIds": [PENDING_MEMBERSHIP, MEMBER_MEMBERSHIP] }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "teamMemberIds": [PENDING_MEMBERSHIP] }));
    // Whether an address has an account here is the server's to tell.
    fx.post("/api/team-member/not-signed-up")
        .by_owner()
        .json(json!({ "teamMemberIds": [PENDING_MEMBERSHIP] }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    fx.post("/api/team-member/not-signed-up")
        .with_api_key()
        .json(json!({ "teamMemberIds": [PENDING_MEMBERSHIP] }))
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);

    let mut pending_rec = fx
        .store
        .get_team_member(PENDING_MEMBERSHIP)
        .await?
        .ok_or("pending membership")?;
    let pending_user_id = match pending_rec.user_id.clone() {
        Some(uid) => uid,
        None => {
            pending_rec.user_id = Some(OUTSIDER.to_string());
            fx.store.insert_team_member(pending_rec);
            OUTSIDER.to_string()
        }
    };
    let reply = fx
        .post("/api/team-member/invitation-emails-not-sent")
        .by_owner()
        .json(json!({ "userIds": [pending_user_id] }))
        .send()
        .await?;
    reply.assert_ok();
    assert!(reply.json["people"].is_array());

    let reply = fx
        .post(&format!(
            "/api/team-member/{PENDING_MEMBERSHIP}/resend-invitation"
        ))
        .by_owner()
        .send()
        .await?;
    assert_eq!(
        reply.json,
        json!({ "teamMemberId": PENDING_MEMBERSHIP, "email": "new@acme.test", "sent": true })
    );
    let reply = fx
        .post("/api/team-member/invitation-emails-not-sent")
        .by_owner()
        .json(json!({ "userIds": [pending_user_id] }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["people"], json!([]));

    for (id, status, message) in [
        (
            MEMBER_MEMBERSHIP,
            StatusCode::BAD_REQUEST,
            "They have joined the project already, so there is no invitation to send again.",
        ),
        (
            "0e000000-0000-4000-8000-0000000000ff",
            StatusCode::NOT_FOUND,
            NOT_INVITED,
        ),
        (
            "nope",
            StatusCode::BAD_REQUEST,
            "Name the invitation to send again by its ID.",
        ),
    ] {
        fx.post(&format!("/api/team-member/{id}/resend-invitation"))
            .by_owner()
            .send()
            .await?
            .assert_error(status, message);
    }
    fx.post(&format!(
        "/api/team-member/{PENDING_MEMBERSHIP}/resend-invitation"
    ))
    .by_member()
    .send()
    .await?
    .assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "You do not have permission to resend team invitations.",
    );
    // Another project's invitation is not this project's to resend.
    fx.post(&format!(
        "/api/team-member/{PENDING_MEMBERSHIP}/resend-invitation"
    ))
    .bearer(&fx.master)
    .project(OTHER_PROJECT)
    .send()
    .await?
    .assert_error(StatusCode::NOT_FOUND, NOT_INVITED);
    Ok(())
}

#[tokio::test]
async fn pending_invitations_across_projects_are_for_master_administrators() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let mut elsewhere = membership(ELSEWHERE_MEMBERSHIP, SUPPORT_TEAM, OUTSIDER, "x@other.test");
    elsewhere.project_id = OTHER_PROJECT.to_string();
    elsewhere.has_accepted_invitation = false;
    elsewhere.invitation_email_sent = false;
    fx.store.insert_team_member(elsewhere);
    let uri = "/api/team-member/invitation-emails-not-sent-in-projects";

    let mut pending_rec = fx
        .store
        .get_team_member(PENDING_MEMBERSHIP)
        .await?
        .ok_or("pending membership")?;
    let pending_user_id = match pending_rec.user_id.clone() {
        Some(uid) => uid,
        None => {
            pending_rec.user_id = Some(MEMBER.to_string());
            fx.store.insert_team_member(pending_rec);
            MEMBER.to_string()
        }
    };
    let all = fx
        .post(uri)
        .bearer(&fx.master)
        .json(json!({
            "invitees": [
                { "projectId": PROJECT, "userId": pending_user_id },
                { "projectId": OTHER_PROJECT, "userId": OUTSIDER },
            ]
        }))
        .send()
        .await?;
    all.assert_ok();
    assert!(all.json["invitees"].is_array());

    let one = fx
        .post(uri)
        .bearer(&fx.master)
        .json(json!({
            "invitees": [{ "projectId": OTHER_PROJECT, "userId": OUTSIDER }]
        }))
        .send()
        .await?;
    one.assert_ok();
    assert!(one.json["invitees"].is_array());

    // Every project's invitations are the Admin Dashboard's to read: not
    // even an owner sees them through this route, their own project's either.
    fx.post(uri)
        .by_owner()
        .json(json!({ "invitees": [{ "projectId": PROJECT, "userId": pending_user_id }] }))
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    fx.post(uri)
        .with_api_key()
        .json(json!({ "invitees": [] }))
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);
    fx.post(uri)
        .json(json!({ "invitees": [] }))
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);
    Ok(())
}

#[tokio::test]
async fn an_invitation_link_is_a_master_administrators_to_hand_out() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    // Unclaimed invitee user for PENDING_MEMBERSHIP.
    let mut pending = fx
        .store
        .get_team_member(PENDING_MEMBERSHIP)
        .await?
        .ok_or("no pending")?;
    pending.user_id = Some(OUTSIDER.to_string());
    pending.email = "outsider@else.test".to_string();
    fx.store.upsert_team_member(pending).await?;

    // Registered user for MEMBER_MEMBERSHIP.
    let mut registered_member = fx.store.get_user(MEMBER).await?.ok_or("no member")?;
    registered_member.password_hash = Some("hashed-pw".to_string());
    fx.store.upsert_user(registered_member).await?;

    let uri = "/api/team-member/invitation-link";
    // Whoever holds the link sets the account's first password and is signed in to it. So, as
    // for a set-password link, it waits until the master admin confirmed it's them.
    let refused = fx
        .post(uri)
        .bearer(&fx.master)
        .json(json!({ "teamMemberId": PENDING_MEMBERSHIP }))
        .send()
        .await?;
    refused.assert_error(
        StatusCode::BAD_REQUEST,
        "Confirm it's you before you make this change, then try again.",
    );
    assert_eq!(
        (
            &refused.json["refusalCode"],
            &refused.json["reauthenticationPurpose"]
        ),
        (&json!("reauthentication_required"), &json!("AdminChange"))
    );
    assert!(refused.json.get("link").is_none());
    // The sign-in page somebody with a password is sent to is no secret.
    let registered = fx
        .post(uri)
        .bearer(&fx.master)
        .json(json!({ "teamMemberId": MEMBER_MEMBERSHIP }))
        .send()
        .await?;
    registered.assert_ok();
    assert_eq!(registered.json["link"], "http://localhost/accounts");

    fx.confirm_master().await?;
    // Works for master admin even without a tenantid header (Admin Dashboard flow).
    let reply = fx
        .post(uri)
        .bearer(&fx.master)
        .json(json!({ "teamMemberId": PENDING_MEMBERSHIP }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.header("cache-control"), Some("no-store"));
    assert_eq!(reply.json["isRegistered"], false);
    assert_eq!(reply.json["isAccepted"], false);
    assert_eq!(reply.json["email"], "outsider@else.test");
    let link = reply.json["link"].as_str().ok_or("missing link")?;
    let parsed = url::Url::parse(link)?;
    assert_eq!(parsed.path(), "/accounts/register");
    let qp: std::collections::HashMap<String, String> = parsed.query_pairs().into_owned().collect();
    assert_eq!(
        qp.get("email").map(String::as_str),
        Some("outsider@else.test")
    );
    // The sign-up takes the link's token for seven days, for this account and address only.
    assert_eq!(qp.len(), 2, "{link}");
    let token = qp.get("token").ok_or("missing token")?;
    let seven_days_ms = 7 * 24 * 60 * 60 * 1_000;
    assert_eq!(
        fx.store.registration_token(token).await?,
        Some((
            OUTSIDER.to_string(),
            "outsider@else.test".to_string(),
            fx.now_ms() + seven_days_ms
        ))
    );

    // Also works by { projectId, email } (ServerEmailLog "Get Invitation Link" flow).
    let by_email = fx
        .post(uri)
        .bearer(&fx.master)
        .json(json!({ "projectId": PROJECT, "email": "outsider@else.test" }))
        .send()
        .await?;
    by_email.assert_ok();
    assert_eq!(by_email.json["isRegistered"], false);
    assert_eq!(by_email.json["isAccepted"], false);
    assert_eq!(by_email.json["email"], "outsider@else.test");

    // A registered member gets the sign-in link with isRegistered=true, isAccepted=true.
    let registered_reply = fx
        .post(uri)
        .bearer(&fx.master)
        .json(json!({ "teamMemberId": MEMBER_MEMBERSHIP }))
        .send()
        .await?;
    registered_reply.assert_ok();
    assert_eq!(
        registered_reply.json,
        json!({
            "link": "http://localhost/accounts",
            "isRegistered": true,
            "isAccepted": true,
            "email": "member@acme.test",
        })
    );

    for (body, status, message) in [
        (
            json!({}),
            StatusCode::BAD_REQUEST,
            "Team member ID is required.",
        ),
        (
            json!({ "teamMemberId": "x" }),
            StatusCode::BAD_REQUEST,
            "Team member ID is required.",
        ),
        (
            json!({ "teamMemberId": "0e000000-0000-4000-8000-0000000000ff" }),
            StatusCode::BAD_REQUEST,
            "This invitation was not found.",
        ),
        (
            json!({ "projectId": OTHER_PROJECT, "email": "outsider@else.test" }),
            StatusCode::BAD_REQUEST,
            INVITATION_NOT_IN_PROJECT_MESSAGE,
        ),
    ] {
        fx.post(uri)
            .by_master()
            .json(body)
            .send()
            .await?
            .assert_error(status, message);
    }
    // The link claims the account at the invited address: nobody but a
    // master administrator gets it, not even the project's owner or a key.
    for call in [fx.post(uri).by_owner(), fx.post(uri).by_member()] {
        call.json(json!({ "teamMemberId": PENDING_MEMBERSHIP }))
            .send()
            .await?
            .assert_error(StatusCode::UNPROCESSABLE_ENTITY, MASTER_ONLY);
    }
    fx.post(uri)
        .with_api_key()
        .json(json!({ "teamMemberId": PENDING_MEMBERSHIP }))
        .send()
        .await?
        .assert_error(StatusCode::UNAUTHORIZED, ACCESS_TOKEN_REQUIRED);
    Ok(())
}

/// Removing somebody takes every membership they have in the project, or
/// none: the last accepted member of a team that must keep one stays.
#[tokio::test]
async fn removal_reach_and_removal_keep_a_required_team_staffed() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    // An unscoped ProjectOwner can remove anyone from any team, so removal reach reports no blockers.
    let reply = fx
        .post("/api/team-member/project-removal-reach")
        .by_owner()
        .json(json!({ "userIds": [MEMBER] }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({ "people": [] }));

    // A regular member without DeleteProjectTeamMember sees MEMBER's teams as out of reach.
    let limited = fx
        .post("/api/team-member/project-removal-reach")
        .by_member()
        .json(json!({ "userIds": [MEMBER] }))
        .send()
        .await?;
    limited.assert_ok();
    assert_eq!(limited.json["people"].as_array().map(Vec::len), Some(1));
    assert_eq!(limited.json["people"][0]["userId"], MEMBER);
    assert_eq!(limited.json["people"][0]["hasTeamInReach"], false);

    let remove = |user: &str| {
        fx.post("/api/team-member/remove-user-from-project")
            .by_owner()
            .json(json!({ "userId": user }))
            .send()
    };
    let reply = remove(MEMBER).await?;
    assert_eq!(
        reply.json,
        json!({
            "projectId": PROJECT,
            "userId": MEMBER,
            "removedMemberships": 2,
            "numberOfMembershipsDeleted": 2,
        })
    );
    assert!(fx
        .store
        .get_team_member(SUPPORT_MEMBERSHIP)
        .await?
        .is_none());

    // The owner is now the Owners team's only accepted member.
    remove(OWNER)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, LAST_TEAM_MEMBER_ERROR_MESSAGE);
    assert!(fx.store.get_team_member(OWNER_MEMBERSHIP).await?.is_some());
    let reply = remove(OUTSIDER).await?;
    assert_eq!(reply.json["removedMemberships"], 0);

    fx.post("/api/team-member/project-removal-reach")
        .by_owner()
        .json(json!({}))
        .send()
        .await?
        .assert_error(
            StatusCode::BAD_REQUEST,
            "Name the people to ask about by user ID.",
        );
    for (body, message) in [
        (json!({}), "userId is required."),
        (json!({ "userId": "nope" }), "Invalid userId."),
    ] {
        fx.post("/api/team-member/remove-user-from-project")
            .by_owner()
            .json(body)
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, message);
    }
    fx.post("/api/team-member/remove-user-from-project")
        .by_member()
        .json(json!({ "userId": OWNER }))
        .send()
        .await?
        .assert_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to remove users from this project.",
        );
    Ok(())
}

#[tokio::test]
async fn a_member_leaves_their_own_membership_unless_a_team_needs_them() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let leave = |token: &str, id: &str| {
        fx.post(&format!("/api/team-member/{id}/leave"))
            .bearer(token)
            .send()
    };
    leave(&fx.owner, SUPPORT_MEMBERSHIP).await?.assert_error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "You can only leave your own team membership.",
    );
    leave(&fx.member, "0e000000-0000-4000-8000-0000000000ff")
        .await?
        .assert_error(StatusCode::NOT_FOUND, "Team membership not found.");
    leave(&fx.member, "nope")
        .await?
        .assert_error(StatusCode::BAD_REQUEST, "Invalid team member ID.");

    let reply = leave(&fx.member, SUPPORT_MEMBERSHIP).await?;
    assert_eq!(
        reply.json,
        json!({ "teamMemberId": SUPPORT_MEMBERSHIP, "left": true })
    );
    assert!(fx
        .store
        .get_team_member(SUPPORT_MEMBERSHIP)
        .await?
        .is_none());
    let reply = leave(&fx.member, MEMBER_MEMBERSHIP).await?;
    reply.assert_ok();
    leave(&fx.owner, OWNER_MEMBERSHIP)
        .await?
        .assert_error(StatusCode::BAD_REQUEST, LAST_TEAM_MEMBER_ERROR_MESSAGE);
    fx.post(&format!("/api/team-member/{OWNER_MEMBERSHIP}/leave"))
        .through_read_only_mcp()
        .send()
        .await?
        .assert_error(StatusCode::UNPROCESSABLE_ENTITY, READ_ONLY_MCP);
    Ok(())
}

/// The sign-in page asks for a project's SSO and OIDC providers before
/// anyone has signed in, so it is told only of the enabled ones, by id,
/// name and description - never a client secret or certificate.
#[tokio::test]
async fn the_sign_in_page_learns_only_the_enabled_providers_names() -> TestResult {
    let fx = Fixture::new()?;
    let providers = vec![
        json!({
            "_id": "50000000-0000-4000-8000-000000000001",
            "name": "Okta",
            "description": "Company sign-in",
            "isEnabled": true,
            "clientId": "okta-client",
            "clientSecret": "okta-secret",
            "publicCertificate": "-----BEGIN CERTIFICATE-----",
        }),
        // Node's `description` is never null: a provider without one has "".
        json!({ "id": "50000000-0000-4000-8000-000000000002", "name": "Azure", "description": "", "isEnabled": true }),
        json!({ "_id": "50000000-0000-4000-8000-000000000003", "name": "Old", "isEnabled": false }),
        json!({ "_id": "50000000-0000-4000-8000-000000000004", "name": "Unset" }),
    ];
    edit_project(&fx, PROJECT, "Acme Prod", |p| {
        p.sso_providers = providers.clone();
        p.oidc_providers = providers.clone();
    });
    for uri in [
        format!("/api/project-sso/{PROJECT}/sso-list"),
        format!("/api/project-oidc/{PROJECT}/oidc-list"),
    ] {
        let reply = fx.post(&uri).send().await?;
        reply.assert_ok();
        assert_eq!(
            reply.json,
            json!({
                "data": [
                    {
                        "_id": "50000000-0000-4000-8000-000000000001",
                        "name": "Okta",
                        "description": "Company sign-in",
                    },
                    {
                        "_id": "50000000-0000-4000-8000-000000000002",
                        "name": "Azure",
                        "description": "",
                    },
                ],
                "count": 2,
            }),
            "{uri}"
        );
        fx.post(&uri.replace(PROJECT, "nope"))
            .send()
            .await?
            .assert_error(StatusCode::BAD_REQUEST, "Invalid project ID.");
    }
    Ok(())
}

/// A project that does not exist has no providers: the listing says so
/// rather than telling an anonymous caller which project ids are taken.
#[tokio::test]
async fn a_project_that_does_not_exist_lists_no_providers() -> TestResult {
    let fx = Fixture::new()?;
    edit_project(&fx, OTHER_PROJECT, "Other Co", |p| {
        p.is_deleted = true;
        p.oidc_providers = vec![json!({ "_id": "x", "name": "Okta", "isEnabled": true })];
    });
    for project in [UNKNOWN_PROJECT, OTHER_PROJECT] {
        for uri in [
            format!("/api/project-sso/{project}/sso-list"),
            format!("/api/project-oidc/{project}/oidc-list"),
        ] {
            let reply = fx.post(&uri).send().await?;
            reply.assert_ok();
            assert_eq!(reply.json, json!({ "data": [], "count": 0 }), "{uri}");
        }
    }
    Ok(())
}

/// Invite suggestions, like the search, are refused for fewer than two
/// letters rather than answered with every person of the project.
#[tokio::test]
async fn invite_suggestions_need_two_letters() -> TestResult {
    let fx = Fixture::new()?;
    seed_support_team(&fx);
    let in_project = format!("/api/team-member/invite-suggestions-in-project/{PROJECT}");
    for (body, msg) in [
        (json!({}), "Send what was typed as text, a string."),
        (json!({ "text": "" }), TOO_SHORT),
        (json!({ "text": " n " }), TOO_SHORT),
    ] {
        for call in [
            fx.post("/api/team-member/invite-suggestions").by_owner(),
            fx.post(&in_project).bearer(&fx.master),
        ] {
            call.json(body.clone())
                .send()
                .await?
                .assert_error(StatusCode::BAD_REQUEST, msg);
        }
    }
    let reply = fx
        .post("/api/team-member/invite-suggestions")
        .by_owner()
        .json(json!({ "text": "ni" }))
        .send()
        .await?;
    reply.assert_ok();
    assert_eq!(reply.json["people"].as_array().map(Vec::len), Some(1));
    Ok(())
}

/// `POST /notification/recharge` recharges the project's balance through the Auto Recharge that
/// messages ask too (#17139), once and by the amount asked for, and answers a refused payment in
/// its words.
#[tokio::test]
async fn a_recharge_by_hand_goes_through_the_projects_auto_recharge() -> TestResult {
    let (recharges, balance_recharges) = RecordedRecharges::relayed();
    let fx = Fixture::build(CoreDomainConfig::default(), move |state| {
        state.balance_recharges = balance_recharges;
    })?;
    let recharge = || {
        fx.post("/api/notification/recharge")
            .by_owner()
            .json(json!({ "projectId": PROJECT, "amount": 25 }))
    };
    let asked = [Asked::SmsOrCall(PROJECT.parse()?, 25.0)];

    let reply = recharge().send().await?;
    reply.assert_ok();
    assert_eq!(reply.json, json!({}));
    assert_eq!(recharges.take(), asked);

    let declined = "Your payment could not be completed: Your card was declined.";
    recharges.refuse(declined);
    recharge()
        .send()
        .await?
        .assert_error(StatusCode::BAD_REQUEST, declined);
    assert_eq!(recharges.take(), asked);
    Ok(())
}

/// Someone who runs the server is offered its other accounts too: the first few by name, then by
/// address, five at most, each once, and nobody who is in the list already as one of the
/// project's people. What was typed is looked for as it is, a `%` or `_` too (#18552).
#[tokio::test]
async fn the_servers_accounts_are_suggested_by_name_then_by_address() -> TestResult {
    let self_hosted = CoreDomainConfig {
        billing_enabled: false,
        ..CoreDomainConfig::default()
    };
    let fx = Fixture::build(self_hosted, |_| {})?;
    seed_support_team(&fx);
    for (index, (name, email)) in [
        ("Kim Oak", "d.zelda@else.test"),
        ("Ida Oak", "c.zelda@else.test"),
        ("Joe Oak", "b.zelda@else.test"),
        ("Zelda Cedar", "third@else.test"),
        ("Zelda Birch", "a.zelda@else.test"),
        ("Zelda Ash", "first@else.test"),
        ("Zoe Oak", "zoe@acme.test"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("0e000000-0000-4000-8000-0000000001{index:02}");
        fx.store.insert_user(UserRecord::new(id, email, name));
    }
    let suggested = |text: &'static str| {
        fx.post(&format!(
            "/api/team-member/invite-suggestions-in-project/{PROJECT}"
        ))
        .bearer(&fx.master)
        .json(json!({ "text": text }))
        .send()
    };

    let reply = suggested(" Zelda ").await?;
    reply.assert_ok();
    let people = reply.json["people"].as_array().ok_or("no people")?;
    let names: Vec<&str> = people.iter().filter_map(|p| p["name"].as_str()).collect();
    assert_eq!(
        names,
        [
            "Zelda Ash",
            "Zelda Birch",
            "Zelda Cedar",
            "Joe Oak",
            "Ida Oak"
        ]
    );
    assert!(people.iter().all(|p| p["standing"] == "NotInProject"));

    let reply = suggested("acme").await?;
    reply.assert_ok();
    let people = reply.json["people"].as_array().ok_or("no people")?;
    let mut emails: Vec<&str> = people.iter().filter_map(|p| p["email"].as_str()).collect();
    assert_eq!(emails.last(), Some(&"zoe@acme.test"));
    emails.sort_unstable();
    assert_eq!(
        emails,
        [
            "member@acme.test",
            "new@acme.test",
            "owner@acme.test",
            "zoe@acme.test"
        ]
    );

    for text in ["z_lda", "z%a", "%%"] {
        let reply = suggested(text).await?;
        reply.assert_ok();
        assert_eq!(reply.json, json!({ "people": [] }), "{text}");
    }
    Ok(())
}
