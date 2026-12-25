//! A project whose subscriptions have ended is subscribed again at Stripe: when somebody opens its
//! invoices and it owes nothing, or when its plan is changed. That takes several requests, and may
//! stop after any of them. The next time goes on with what is there, so the card is charged once
//! (#17774).

#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use chrono::Utc;
use ou_billing::{
    BillingProvider, BillingSettings, ChangePlanOutcome, ChangePlanRequest, SubscriptionPlans,
};
use ou_cache::redis_semaphore::Semaphore;
use ou_ee::billing::{PgBillingStore, StripeBillingProvider};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeSet, HashMap};
use stripe::{list, pairs, refusal, reply, Call, MockStripe};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Stripe, and a project of two people on Growth, by the month, with a card. Its subscriptions,
/// `sub_plan` and `sub_usage`, are over, and it owes nothing.
struct World {
    pool: PgPool,
    stripe: MockStripe,
    provider: StripeBillingProvider,
    plans: SubscriptionPlans,
    project: Uuid,
}

impl World {
    async fn on(pool: PgPool) -> TestResult<Self> {
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderCustomerId",
                   "paymentProviderPlanId", "paymentProviderSubscriptionSeats",
                   "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
                   "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus")
               VALUES ($1, 1, 'Acme', 'acme', 'cus_acme', 'price_growth_m', 2, 'sub_plan',
                       'sub_usage', 'canceled', 'canceled')"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        let stripe = MockStripe::default();
        stripe.customer_holds("cus_acme", &["pm_1"]);
        let provider = StripeBillingProvider::new("sk_test_acme", Some(stripe.serve().await?))?;
        Ok(Self {
            stripe,
            provider: provider.with_retry_scale_ms(1),
            plans: SubscriptionPlans::from_env([
                (
                    "SUBSCRIPTION_PLAN_GROWTH",
                    "Growth,price_growth_m,price_growth_y,22,220,2,14",
                ),
                (
                    "SUBSCRIPTION_PLAN_SCALE",
                    "Scale,price_scale_m,price_scale_y,99,990,3,14",
                ),
            ]),
            project,
            pool,
        })
    }

    /// What Stripe has of the project from now on: its two subscriptions, which are over, and
    /// `made`, the newest first.
    fn stripe_has(&self, made: &[Value]) {
        for id in ["sub_plan", "sub_usage"] {
            let ended = json!({ "id": id, "customer": "cus_acme", "status": "canceled" });
            let route = format!("GET /subscriptions/{id}");
            self.stripe.reset(&route, vec![reply(200, ended); 4]);
        }
        let listed = vec![list(json!(made), false); 2];
        self.stripe.reset("GET /subscriptions", listed);
    }

    /// Opens the project's invoices, and reads which subscriptions it names then.
    async fn open_invoices(&self) -> TestResult<(String, String)> {
        PgBillingStore::new(self.pool.clone())
            .refresh_subscription_status_with_plans(
                self.project,
                &self.provider,
                &self.plans,
                &BillingSettings::default(),
                &Semaphore::in_process(),
                Utc::now(),
            )
            .await?;
        Ok(sqlx::query_as(
            r#"SELECT "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId"
               FROM "Project" WHERE _id = $1"#,
        )
        .bind(self.project)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Changes the project's plan to Scale, by the month.
    async fn change_plan(&self) -> TestResult<ChangePlanOutcome> {
        let project_id = self.project.to_string();
        let request = ChangePlanRequest {
            project_id: &project_id,
            subscription_id: "sub_plan",
            metered_subscription_id: Some("sub_usage"),
            server_metered_plans: &[],
            new_plan: self.plans.by_id("price_scale_m").ok_or("no such plan")?,
            quantity: 2,
            is_yearly: false,
            end_trial_at: None,
            require_payment_method: true,
        };
        Ok(self.provider.change_plan_full(request).await?)
    }

    /// The new subscriptions Stripe was asked for since the last time.
    fn asked_for(&self) -> Vec<Call> {
        let calls = self.stripe.take_calls().into_iter();
        calls
            .filter(|call| call.route() == "POST /subscriptions")
            .collect()
    }

    /// Has the project refuse to name another subscription for its plan, or no more.
    async fn cannot_be_written(&self, cannot: bool) -> TestResult {
        let statement = if cannot {
            r#"ALTER TABLE "Project" ADD CONSTRAINT "keeps_its_subscription"
               CHECK ("paymentProviderSubscriptionId" = 'sub_plan')"#
        } else {
            r#"ALTER TABLE "Project" DROP CONSTRAINT "keeps_its_subscription""#
        };
        sqlx::query(statement).execute(&self.pool).await?;
        Ok(())
    }
}

/// How Stripe lists the subscription `call` asked it for, under `id`.
fn made_for(call: &Call, id: &str) -> Value {
    let form: HashMap<String, String> = call.form().into_iter().collect();
    json!({
        "id": id,
        "customer": form.get("customer"),
        "status": "active",
        "items": { "data": [{ "id": format!("si_{id}"), "price": { "id": form.get("items[0][price]") } }] },
        "metadata": {
            "projectId": form.get("metadata[projectId]"),
            "replacedSubscriptionId": form.get("metadata[replacedSubscriptionId]"),
        },
    })
}

fn named(plan: &str, usage: &str) -> (String, String) {
    (plan.to_string(), usage.to_string())
}

/// The plan's new subscription is there, for which the card was charged, when Stripe refuses the
/// one for the usage; and then both are, when the project cannot be written. Each visit to the
/// invoices goes on from there: the plan is subscribed to once in all, and so is the usage.
#[tokio::test]
async fn a_renewal_that_stopped_is_gone_on_with_at_the_next_visit() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let before = named("sub_plan", "sub_usage");

    world.stripe_has(&[]);
    world.stripe.on(
        "POST /subscriptions",
        vec![
            reply(200, json!({ "id": "sub_new_plan" })),
            refusal(400, "invalid_request_error", None, "No such price"),
        ],
    );
    assert_eq!(world.open_invoices().await?, before);
    let asked = world.asked_for();
    let [plan, _refused] = &asked[..] else {
        return Err(format!("both were to be asked for: {asked:?}").into());
    };
    let plan = made_for(plan, "sub_new_plan");

    world.stripe_has(std::slice::from_ref(&plan));
    let usage = reply(200, json!({ "id": "sub_new_usage" }));
    world.stripe.on("POST /subscriptions", vec![usage]);
    world.cannot_be_written(true).await?;
    assert_eq!(world.open_invoices().await?, before);
    let asked = world.asked_for();
    let [usage] = &asked[..] else {
        return Err(format!("only the usage was to be asked for: {asked:?}").into());
    };
    let usage = made_for(usage, "sub_new_usage");
    assert_eq!(usage["metadata"]["replacedSubscriptionId"], "sub_usage");

    world.stripe_has(&[usage, plan]);
    world.cannot_be_written(false).await?;
    let renewed = named("sub_new_plan", "sub_new_usage");
    assert_eq!(world.open_invoices().await?, renewed);
    assert!(world.asked_for().is_empty());
    Ok(())
}

/// A plan change goes on with what is there too, and gives it the new plan's price. Where there is
/// more than one, as from the time before, the newest is the project's from now on. The others
/// end: what was paid for one is given back for the time it had left, and one whose first payment
/// never went through can no longer be paid.
#[tokio::test]
async fn a_plan_change_goes_on_with_one_subscription_and_ends_the_others() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let made = |id: &str, status: &str, project: Uuid, replaced: &str| {
        json!({
            "id": id,
            "customer": "cus_acme",
            "status": status,
            "items": { "data": [{ "id": format!("si_{id}"), "price": { "id": "price_growth_m" } }] },
            "metadata": { "projectId": project.to_string(), "replacedSubscriptionId": replaced },
        })
    };
    let own = world.project;
    world.stripe_has(&[
        made("sub_unpaid", "incomplete", own, "sub_plan"),
        made("sub_of_another", "active", Uuid::new_v4(), "sub_plan"),
        made("sub_newest", "active", own, "sub_plan"),
        made("sub_new_usage", "active", own, "sub_usage"),
        made("sub_oldest", "active", own, "sub_plan"),
    ]);

    let changed = world.change_plan().await?;

    assert_eq!(changed.subscription_id, "sub_newest");
    assert_eq!(changed.metered_subscription_id, "sub_new_usage");
    assert!(changed.subscription_ids_pending_cancellation.is_empty());
    let calls = world.stripe.take_calls();
    let writes: Vec<&Call> = calls.iter().filter(|call| call.method != "GET").collect();
    let [change, unpaid, oldest] = &writes[..] else {
        return Err(format!("{writes:?}").into());
    };
    assert_eq!(change.route(), "POST /subscriptions/sub_newest");
    let new_price = pairs(&[
        ("items[0][id]", "si_sub_newest"),
        ("items[0][price]", "price_scale_m"),
        ("items[0][quantity]", "2"),
        ("proration_behavior", "create_prorations"),
    ]);
    assert_eq!(change.form(), new_price);
    assert_eq!(unpaid.route(), "DELETE /subscriptions/sub_unpaid");
    assert_eq!(unpaid.query, "");
    assert_eq!(oldest.route(), "DELETE /subscriptions/sub_oldest");
    assert_eq!(oldest.query, "invoice_now=true&prorate=true");

    // Only the one that was never paid is there: another is made in place of both, under a key of
    // its own, as Stripe answers the same key with the same subscription.
    world.stripe_has(&[made("sub_unpaid", "incomplete", own, "sub_plan")]);
    let created = ["sub_new_plan", "sub_new_usage"].map(|id| reply(200, json!({ "id": id })));
    world.stripe.on("POST /subscriptions", created.into());
    assert_eq!(world.change_plan().await?.subscription_id, "sub_new_plan");
    let calls = world.stripe.take_calls();
    let key = |call: &Call| call.header("idempotency-key").map(str::to_string);
    let keys: Vec<String> = calls.iter().filter_map(key).collect();
    assert!(keys[0].starts_with("replace-sub_unpaid-"), "{keys:?}");
    assert!(keys[1].starts_with("replace-sub_usage-"), "{keys:?}");
    let ended = calls.last().map(Call::route);
    assert_eq!(ended.as_deref(), Some("DELETE /subscriptions/sub_unpaid"));
    Ok(())
}

/// Two servers renew the project at the same moment, and neither finds anything made yet. Both ask
/// for the same two subscriptions under the same keys, so that Stripe makes each once. They change
/// its plan: of two who open its invoices, one waits until the other is done.
#[tokio::test]
async fn two_renewals_at_the_same_moment_ask_for_the_same_subscriptions() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    world.stripe_has(&[]);
    // Neither is told what there is before the other has asked too.
    world.stripe.answers_together("GET /subscriptions", 2);
    let made = reply(200, json!({ "id": "sub_new" }));
    world.stripe.on("POST /subscriptions", vec![made; 4]);

    tokio::try_join!(world.change_plan(), world.change_plan())?;

    let asked = world.asked_for();
    assert_eq!(asked.len(), 4);
    let keys: BTreeSet<&str> = asked
        .iter()
        .filter_map(|call| call.header("idempotency-key"))
        .collect();
    let of = |replaced: &str| {
        let start = format!("replace-{replaced}-");
        keys.iter().filter(|key| key.starts_with(&start)).count()
    };
    assert_eq!((of("sub_plan"), of("sub_usage"), keys.len()), (1, 1, 2));
    Ok(())
}
