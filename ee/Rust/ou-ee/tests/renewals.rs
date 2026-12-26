//! A project whose subscriptions have ended, or are charged no more, is subscribed again at Stripe:
//! when somebody opens its invoices and it owes nothing, or when its plan is changed (#18230). That
//! takes several requests, and may stop after any of them. The next time goes on with what is
//! there, so the card is charged once (#17774).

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
use std::collections::BTreeSet;
use stripe::{list, made_for, pairs, refusal, reply, Call, MockStripe};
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
        self.subscriptions_are("canceled", "canceled");
        let listed = vec![list(json!(made), false); 2];
        self.stripe.reset("GET /subscriptions", listed);
    }

    /// How the project's two subscriptions are at Stripe from now on.
    fn subscriptions_are(&self, plan: &str, usage: &str) {
        for (id, status) in [("sub_plan", plan), ("sub_usage", usage)] {
            let subscription = json!({
                "id": id,
                "customer": "cus_acme",
                "status": status,
                "items": { "data": [{ "id": format!("si_{id}"), "price": { "id": "price_1" } }] },
            });
            let route = format!("GET /subscriptions/{id}");
            self.stripe.reset(&route, vec![reply(200, subscription); 4]);
        }
    }

    /// Has Stripe make `ids` when it is asked for new subscriptions the next times.
    fn stripe_makes(&self, ids: &[&str]) {
        let made = |id: &&str| json!({ "id": id, "customer": "cus_acme", "status": "active" });
        let created = ids.iter().map(|id| reply(200, made(id))).collect();
        self.stripe.reset("POST /subscriptions", created);
        for id in ids {
            let route = format!("GET /subscriptions/{id}");
            self.stripe.reset(&route, vec![reply(200, made(id)); 2]);
        }
    }

    /// The project names `sub_plan` and `sub_usage`, which are so at Stripe, where nothing was
    /// made in their place yet. `made` are the new ones Stripe makes next.
    async fn starts_with(&self, plan: &str, usage: &str, made: &[&str]) -> TestResult {
        self.stripe_has(&[]);
        self.subscriptions_are(plan, usage);
        self.stripe_makes(made);
        sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderSubscriptionId" = 'sub_plan',
                                   "paymentProviderMeteredSubscriptionId" = 'sub_usage'"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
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

    /// What Stripe was asked to make, to change or to end since the last time.
    fn writes(&self) -> Vec<String> {
        let calls = self.stripe.take_calls().into_iter();
        calls
            .filter(|call| call.method != "GET")
            .map(|call| match call.query.as_str() {
                "" => call.route(),
                query => format!("{}?{query}", call.route()),
            })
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
/// never went through can no longer be paid. So does one that was made in place of a subscription
/// Stripe charges again, as when an old invoice was paid after all.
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
    let writes = calls.iter().filter(|call| call.method != "GET");
    let in_order = [
        "POST /subscriptions",
        "DELETE /subscriptions/sub_unpaid",
        "POST /subscriptions",
    ];
    assert_eq!(writes.map(Call::route).collect::<Vec<_>>(), in_order);

    world.stripe_has(&[made("sub_newest", "active", own, "sub_plan")]);
    world.subscriptions_are("active", "unpaid");
    world.stripe_makes(&["sub_new_usage"]);
    assert_eq!(world.change_plan().await?.subscription_id, "sub_plan");
    let in_order = [
        "POST /subscriptions/sub_plan",
        "DELETE /subscriptions/sub_newest?invoice_now=true&prorate=true",
        "POST /subscriptions",
        "DELETE /subscriptions/sub_usage",
    ];
    assert_eq!(world.writes(), in_order);
    Ok(())
}

/// Stripe has given up on a subscription that is `unpaid` or `paused`: it is still there, and is
/// charged no more. A visit to the invoices makes another in its place and ends it, and so does a
/// plan change: the plan's and the usage's, each on its own. One that is charged stays the
/// project's, also while a payment is late. What was used on one that ends is charged to nobody.
#[tokio::test]
async fn a_subscription_that_is_charged_no_more_is_replaced() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let nothing: &[&str] = &[];
    let new_price: &[&str] = &["POST /subscriptions/sub_plan"];
    let new_plan: &[&str] = &["POST /subscriptions", "DELETE /subscriptions/sub_plan"];
    let new_usage: &[&str] = &["POST /subscriptions", "DELETE /subscriptions/sub_usage"];
    for (plan_is, usage_is, own, asked) in [
        (
            "unpaid",
            "active",
            ["sub_new_plan", "sub_usage"],
            [new_plan, nothing],
        ),
        (
            "paused",
            "past_due",
            ["sub_new_plan", "sub_usage"],
            [new_plan, nothing],
        ),
        (
            "active",
            "unpaid",
            ["sub_plan", "sub_new_usage"],
            [new_price, new_usage],
        ),
        (
            "past_due",
            "paused",
            ["sub_plan", "sub_new_usage"],
            [new_price, new_usage],
        ),
        (
            "unpaid",
            "unpaid",
            ["sub_new_plan", "sub_new_usage"],
            [new_plan, new_usage],
        ),
        (
            "paused",
            "paused",
            ["sub_new_plan", "sub_new_usage"],
            [new_plan, new_usage],
        ),
    ] {
        let case = format!("{plan_is} and {usage_is}");
        let (asked, own_two) = (asked.concat(), named(own[0], own[1]));
        let made: Vec<&str> = own
            .into_iter()
            .filter(|id| id.starts_with("sub_new_"))
            .collect();

        world.starts_with(plan_is, usage_is, &made).await?;
        assert_eq!(world.open_invoices().await?, own_two, "{case}");
        assert_eq!(world.writes(), asked, "{case}");
        let statuses: (String, String) = sqlx::query_as(
            r#"SELECT "paymentProviderSubscriptionStatus",
                      "paymentProviderMeteredSubscriptionStatus" FROM "Project""#,
        )
        .fetch_one(&world.pool)
        .await?;
        assert_eq!(statuses, named("active", "active"), "{case}");

        world.starts_with(plan_is, usage_is, &made).await?;
        let changed = world.change_plan().await?;
        assert_eq!(world.writes(), asked, "{case}");
        let left = changed.subscription_ids_pending_cancellation;
        assert!(left.is_empty(), "{case}: {left:?}");
        let goes_on_with = (changed.subscription_id, changed.metered_subscription_id);
        assert_eq!(goes_on_with, own_two, "{case}");
    }
    Ok(())
}

/// Stripe does not have the project's usage subscription any more. Another is made with the next
/// plan change, or as soon as the plan's is made anew, and there is none to end. Until then
/// nothing is subscribed to, and the invoices are there to read. When Stripe does not say whether
/// it has the subscription, the plan change is refused and nothing is changed.
#[tokio::test]
async fn a_usage_subscription_stripe_does_not_have_is_made_anew() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let usage = "GET /subscriptions/sub_usage";
    let missing = refusal(
        404,
        "invalid_request_error",
        Some("resource_missing"),
        "No such subscription: 'sub_usage'",
    );

    world
        .starts_with("active", "active", &["sub_new_usage"])
        .await?;
    world.stripe.reset(usage, vec![missing.clone(); 2]);
    let before = named("sub_plan", "sub_usage");
    assert_eq!(world.open_invoices().await?, before);
    assert!(world.writes().is_empty());
    let changed = world.change_plan().await?;
    assert_eq!(changed.metered_subscription_id, "sub_new_usage");
    let in_order = ["POST /subscriptions/sub_plan", "POST /subscriptions"];
    assert_eq!(world.writes(), in_order);

    let both = ["sub_new_plan", "sub_new_usage"];
    world.starts_with("unpaid", "active", &both).await?;
    world.stripe.reset(usage, vec![missing; 2]);
    assert_eq!(world.open_invoices().await?, named(both[0], both[1]));
    let in_order = [
        "POST /subscriptions",
        "DELETE /subscriptions/sub_plan",
        "POST /subscriptions",
    ];
    assert_eq!(world.writes(), in_order);

    world.starts_with("unpaid", "active", &both).await?;
    let busy = refusal(429, "rate_limit_error", None, "Too many requests");
    world.stripe.reset(usage, vec![busy]);
    assert!(world.change_plan().await.is_err());
    assert!(world.writes().is_empty());
    Ok(())
}

/// A subscription that was replaced ends at a later try when Stripe refuses it at first, and one
/// Stripe says is gone has ended. Only what is still there after three tries is for the operator
/// to end. An unpaid one ends before anything else can fail: once its invoice was paid, Stripe
/// would charge it beside the new one.
#[tokio::test]
async fn only_a_subscription_that_is_still_there_is_left_to_the_operator() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let busy = refusal(429, "rate_limit_error", None, "Too many requests");
    let of_the_request =
        |status, code, message| refusal(status, "invalid_request_error", code, message);
    let missing = of_the_request(404, Some("resource_missing"), "No such subscription");
    let ended = of_the_request(400, None, "The subscription has already been canceled");
    let ends_the_plans = "DELETE /subscriptions/sub_plan";
    for (answers, tries, left) in [
        (vec![busy.clone(); 2], 3, vec![]),
        (vec![busy.clone(), missing], 2, vec![]),
        (vec![ended], 1, vec![]),
        (vec![busy.clone(); 3], 3, vec!["sub_plan"]),
    ] {
        world
            .starts_with("unpaid", "active", &["sub_new_plan"])
            .await?;
        world.stripe.reset(ends_the_plans, answers);
        let changed = world.change_plan().await?;
        assert_eq!(changed.subscription_id, "sub_new_plan");
        assert_eq!(changed.subscription_ids_pending_cancellation, left);
        let writes = world.writes().into_iter();
        let tried = writes.filter(|write| write == ends_the_plans).count();
        assert_eq!(tried, tries, "{left:?}");
    }

    let both = ["sub_new_plan", "sub_new_usage"];
    world.starts_with("unpaid", "unpaid", &both).await?;
    for id in ["sub_plan", "sub_usage"] {
        let ends = format!("DELETE /subscriptions/{id}");
        world.stripe.reset(&ends, vec![busy.clone(); 3]);
    }
    let left = world.change_plan().await?;
    let left = left.subscription_ids_pending_cancellation;
    assert_eq!(left, ["sub_plan", "sub_usage"]);
    world.stripe.take_calls();

    world
        .starts_with("unpaid", "unpaid", &["sub_new_plan"])
        .await?;
    let refused = of_the_request(400, None, "No such price");
    world.stripe.on("POST /subscriptions", vec![refused]);
    assert!(world.change_plan().await.is_err());
    let in_order = ["POST /subscriptions", ends_the_plans, "POST /subscriptions"];
    assert_eq!(world.writes(), in_order);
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
