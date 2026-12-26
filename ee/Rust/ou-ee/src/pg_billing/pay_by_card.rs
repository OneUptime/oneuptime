//! The way back to a card: a project whose cloud marketplace purchase has ended is subscribed to
//! a plan at the payment provider, and served again. A project that came from a marketplace is no
//! customer there until its first card is added.

use super::routes::{
    billing_error_response, checked_billing_request, load_project_customer, log_billing_error,
    no_customer, provider_of, PgBillingApiState,
};
use super::store_core::{find_subscription_status, ProjectBillingRecord};
use super::store_metered::build_initial_metered_plans;
use super::{EndedBy, SubscriptionsToEnd};
use crate::billing::{
    BillingProvider, ChangePlanOutcome, ChangePlanRequest, NewCustomer, SubscriptionPlan,
    SubscriptionStatus, NO_PAYMENT_METHODS_MESSAGE,
};
use crate::caller::{thrown, Caller};
use crate::pg_marketplace::{one_billing_change_at_a_time, with_an_ended_purchase, ProjectToMove};
use crate::plan_change_notices::StoppedByPlan;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::{Extension, Json};
use chrono::{DateTime, Utc};
use ou_db_pg::READ_ONLY_CREDENTIAL_MESSAGE;
use ou_domain_core::billing_projects::{PlanChanged, CUSTOM_PRICING_MARKETPLACE_MESSAGE};
use ou_domain_core::projects_served_again::{read_served, resume};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// Who may have a project paid by card: whoever may change its plan.
const MAY_PAY_BY_CARD: &[&str] = &["ProjectOwner", "ManageProjectBilling"];

const NOT_BILLING_MANAGER: &str =
    "Only Project Owners or members with Manage Billing access can change how the project is billed.";

const PLAN_IS_REQUIRED: &str = "Choose a plan for the project.";

const PLAN_IS_NOT_OFFERED: &str =
    "That plan is not one this server offers, so nothing was changed or charged. Choose another plan.";

const NOT_ON_A_MARKETPLACE: &str =
    "This project is not billed through a cloud marketplace. Reload the page to see how it is billed.";

const PURCHASE_HAS_NOT_ENDED: &str =
    "This project's marketplace purchase has not ended. To pay by card, first cancel the purchase on the marketplace.";

fn refused(message: &str) -> Response {
    thrown(StatusCode::BAD_REQUEST, message)
}

/// The customer that the first card of a project is added to, made here once. Only for a project
/// whose marketplace purchase has ended: while one is in force, the marketplace collects.
pub(super) async fn customer_after_a_purchase(
    state: &PgBillingApiState,
    caller: &Caller,
    headers: &HeaderMap,
    project_id: Uuid,
) -> Result<String, Response> {
    let ended = with_an_ended_purchase(&state.store.pool, &[project_id]).await;
    if ended.map_err(|err| caller.failed(err))?.is_empty() {
        return Err(no_customer());
    }
    let made = make_customer(state, caller, headers, project_id);
    let made = one_billing_change_at_a_time(&state.semaphore, project_id, made).await;
    made.map_err(|err| caller.failed(err))?
}

async fn make_customer(
    state: &PgBillingApiState,
    caller: &Caller,
    headers: &HeaderMap,
    project_id: Uuid,
) -> Result<String, Response> {
    type NamedProject = (Option<String>, Option<String>, Option<String>);
    let project: Result<Option<NamedProject>, sqlx::Error> = sqlx::query_as(
        r#"SELECT "paymentProviderCustomerId", "name", "createdOwnerEmail"
           FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(&state.store.pool)
    .await;
    let project = project.map_err(|err| caller.failed(err))?;
    let (customer, name, email) = project.ok_or_else(no_customer)?;
    // Somebody else has added a card in the meantime.
    if let Some(customer) = customer.filter(|id| !id.is_empty()) {
        return Ok(customer);
    }
    let customer = NewCustomer {
        name: &name.unwrap_or_default(),
        id: &project_id.to_string(),
        email: &email.unwrap_or_default(),
    };
    let provider = provider_of(state, headers)?;
    let made = provider.create_customer(customer).await;
    let customer = made.map_err(|err| billing_error_response(err, headers))?;
    let written = sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderCustomerId" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .bind(&customer)
    .execute(&state.store.pool)
    .await;
    written.map_err(|err| caller.failed(err))?;
    Ok(customer)
}

/// `PUT /billing/pay-by-card`, with `{data: {paymentProviderPlanId}}`: subscribes the project to
/// that plan, paid by its card, once its marketplace purchase has ended.
pub(super) async fn pg_pay_by_card(
    State(state): State<Arc<PgBillingApiState>>,
    Extension(caller): Extension<Caller>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Result<Response, Response> {
    let may = MAY_PAY_BY_CARD;
    let (session, body) =
        checked_billing_request(&state, &caller, &raw_body, may, NOT_BILLING_MANAGER).await?;
    if session.props().is_read_only_credential {
        let refusal = thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            READ_ONLY_CREDENTIAL_MESSAGE,
        );
        return Err(refusal);
    }
    let plan_id = body
        .get("data")
        .and_then(|data| data["paymentProviderPlanId"].as_str());
    let plan_id = plan_id.map(str::trim).filter(|id| !id.is_empty());
    let plan_id = plan_id.ok_or_else(|| refused(PLAN_IS_REQUIRED))?;
    let plan = state.plans.by_id(plan_id);
    let plan = plan.ok_or_else(|| refused(PLAN_IS_NOT_OFFERED))?;
    if plan.is_custom_pricing() {
        return Err(refused(CUSTOM_PRICING_MARKETPLACE_MESSAGE));
    }
    let (project_id, _) = load_project_customer(&state, session.project_id(), &headers).await?;
    let provider = provider_of(&state, &headers)?;
    let to_card = ToCard {
        state: &state,
        caller: &caller,
        headers: &headers,
        provider: provider.as_ref(),
        project_id,
        plan,
        plan_id,
        now: Utc::now(),
    };
    let moved = one_billing_change_at_a_time(&state.semaphore, project_id, to_card.go()).await;
    moved.map_err(|err| caller.failed(err))??;
    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

/// A project on its way from a purchase that has ended to a plan paid by card.
struct ToCard<'a> {
    state: &'a PgBillingApiState,
    caller: &'a Caller,
    headers: &'a HeaderMap,
    provider: &'a dyn BillingProvider,
    project_id: Uuid,
    plan: &'a SubscriptionPlan,
    plan_id: &'a str,
    now: DateTime<Utc>,
}

/// What the project is subscribed to now, as the payment provider says.
struct Subscribed {
    outcome: ChangePlanOutcome,
    status: Option<SubscriptionStatus>,
    usage_status: Option<SubscriptionStatus>,
    seats: i32,
}

impl Subscribed {
    fn subscription_ids(&self) -> Vec<String> {
        let made = &self.outcome;
        vec![
            made.subscription_id.clone(),
            made.metered_subscription_id.clone(),
        ]
    }
}

impl ToCard<'_> {
    async fn go(&self) -> Result<(), Response> {
        let store = &self.state.store;
        let project = store.get_project_billing(self.project_id).await;
        let project = project.map_err(|err| self.caller.failed(err))?;
        let project = project.ok_or_else(|| refused("Project not found"))?;
        if project.billing_marketplace.is_none() {
            return Err(refused(NOT_ON_A_MARKETPLACE));
        }
        let subscribed = self.subscribe(&project).await?;
        let change = PlanChanged {
            project_id: self.project_id,
            from_plan_id: project.plan_id,
            to_plan_id: self.plan_id.to_string(),
            subscription_ids_pending_cancellation: subscribed
                .outcome
                .subscription_ids_pending_cancellation
                .clone(),
        };

        let served_before = read_served(&store.pool, &[self.project_id]).await;
        let is_moved = self.write(&subscribed, &change).await.map_err(|err| {
            let made = subscribed.subscription_ids().join(" and ");
            log_billing_error(&format!(
                "Project {} is subscribed ({made}), and that could not be written: {err}. The next request to pay by card goes on with these.",
                self.project_id
            ));
            self.caller.failed(err)
        })?;
        if !is_moved {
            return Err(refused(PURCHASE_HAS_NOT_ENDED));
        }

        let subscriptions = store.notices();
        let not_cancelled = &change.subscription_ids_pending_cancellation;
        subscriptions
            .subscription_changed(&store.pool, self.project_id, not_cancelled)
            .await;
        let cache = subscriptions.cache.as_deref();
        resume(
            &store.pool,
            cache,
            &[self.project_id],
            served_before.as_ref(),
        )
        .await;
        Ok(())
    }

    /// Subscribes the project's customer to the plan, for the people the project has, from now on
    /// or from the end of a trial that is not over yet. The payment provider knows the
    /// subscriptions by the purchase they come after, so asked again it goes on with those that
    /// are there.
    async fn subscribe(&self, project: &ProjectBillingRecord) -> Result<Subscribed, Response> {
        let pool = &self.state.store.pool;
        let purchase = last_ended_purchase(pool, self.project_id).await;
        let purchase = purchase.map_err(|err| self.caller.failed(err))?;
        let purchase = purchase.ok_or_else(|| refused(PURCHASE_HAS_NOT_ENDED))?;
        let customer = project.customer_id.as_deref().filter(|id| !id.is_empty());
        let customer = customer.ok_or_else(|| refused(NO_PAYMENT_METHODS_MESSAGE))?;
        let people: Result<i64, sqlx::Error> = sqlx::query_scalar(
            r#"SELECT COUNT(DISTINCT "userId") FROM "TeamMember"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .fetch_one(pool)
        .await;
        let people = people.map_err(|err| self.caller.failed(err))?;
        let seats = i32::try_from(people).unwrap_or(i32::MAX).max(1);

        let metered_plans = build_initial_metered_plans(&self.state.billing_settings);
        let project_id = self.project_id.to_string();
        let usage = format!("{purchase}-usage");
        let request = ChangePlanRequest {
            project_id: &project_id,
            subscription_id: &purchase,
            metered_subscription_id: Some(&usage),
            server_metered_plans: &metered_plans,
            new_plan: self.plan,
            quantity: u64::from(seats.unsigned_abs()),
            is_yearly: self.state.plans.is_yearly_plan(self.plan_id),
            end_trial_at: project.trial_ends_at.filter(|end| *end > self.now),
            require_payment_method: true,
        };
        let provider = self.provider;
        let made = provider.subscribe_after_a_purchase(customer, request).await;
        let outcome = made.map_err(|err| billing_error_response(err, self.headers))?;
        let usage_id = &outcome.metered_subscription_id;
        Ok(Subscribed {
            status: find_subscription_status(provider, &outcome.subscription_id).await,
            usage_status: find_subscription_status(provider, usage_id).await,
            outcome,
            seats,
        })
    }

    /// Has the project name its subscriptions in place of the purchase, and writes down with it
    /// what its owners are owed for the `change` of its plan. `false` when there is no
    /// purchase that has ended any more, as it was renewed or the project was deleted meanwhile:
    /// the subscriptions are ended again then.
    async fn write(
        &self,
        subscribed: &Subscribed,
        change: &PlanChanged,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = self.state.store.pool.begin().await?;
        let project = ProjectToMove::hold(&mut tx, self.project_id).await?;
        let ended_by = project
            .as_ref()
            .map_or(EndedBy::Delete, |_| EndedBy::Marketplace);
        let Some(project) = project.filter(ProjectToMove::has_ended_purchase) else {
            let to_end = SubscriptionsToEnd {
                project_id: self.project_id,
                subscription_ids: subscribed.subscription_ids(),
                ended_by,
            };
            to_end.queue_on(&mut tx).await?;
            tx.commit().await?;
            return Ok(false);
        };
        project.leave_ended_purchase(&mut tx, self.now).await?;
        let status = subscribed.status.as_ref();
        let usage_status = subscribed.usage_status.as_ref();
        sqlx::query(
            r#"UPDATE "Project"
               SET "billingMarketplace" = NULL,
                   "paymentProviderPlanId" = $2,
                   "planName" = $3,
                   "paymentProviderSubscriptionId" = $4,
                   "paymentProviderMeteredSubscriptionId" = $5,
                   "paymentProviderSubscriptionSeats" = $6,
                   "paymentProviderSubscriptionStatus" = $7,
                   "paymentProviderMeteredSubscriptionStatus" = $8,
                   "trialEndsAt" = COALESCE($9, "trialEndsAt"),
                   "paymentFailedDate" = NULL,
                   "version" = "version" + 1,
                   "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(self.project_id)
        .bind(self.plan_id)
        .bind(self.plan.name())
        .bind(&subscribed.outcome.subscription_id)
        .bind(&subscribed.outcome.metered_subscription_id)
        .bind(subscribed.seats)
        .bind(status.map(SubscriptionStatus::as_str))
        .bind(usage_status.map(SubscriptionStatus::as_str))
        .bind(subscribed.outcome.trial_ends_at)
        .execute(&mut *tx)
        .await?;
        if let Some(owed) = StoppedByPlan::owed_for(change) {
            owed.write_on(&mut tx).await?;
        }
        tx.commit().await?;
        Ok(true)
    }
}

/// What the payment provider knows the project's purchase by, in place of a subscription, once it
/// has ended: another each time one is linked to a project.
async fn last_ended_purchase(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    if with_an_ended_purchase(pool, &[project_id])
        .await?
        .is_empty()
    {
        return Ok(None);
    }
    let last: Option<(Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "_id", "linkedAt" FROM "MarketplaceSubscription"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "linkedAt" DESC NULLS LAST, "_id" LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await?;
    Ok(last.map(|(id, linked_at)| {
        let linked_at = linked_at.map_or(0, |at| at.timestamp());
        format!("marketplace-purchase-{id}-{linked_at}")
    }))
}
