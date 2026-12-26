//! A project whose cloud marketplace purchase has ended is paid by card again (#18285), on a live
//! PostgreSQL and with a stand-in for Stripe. It becomes Stripe's customer with its first card, and
//! is subscribed once, whatever stops on the way.

#[path = "support/access_checks.rs"]
mod access_checks;
#[path = "support/identity.rs"]
mod identity;
#[allow(dead_code)]
#[path = "support/logged.rs"]
mod logged;
#[path = "support/put_off_check.rs"]
mod put_off_check;
#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;
#[path = "support/waiting_statements.rs"]
mod waiting_statements;

use access_checks::AccessChecks;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{tenant, Header, Identities};
use logged::Logged;
use ou_billing::{BillingProvider, BillingSettings, SubscriptionPlans};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{
    find_table, DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_ee::billing::{
    build_pg_billing_router, EnterpriseBillingProvider, PgBillingApiState, PgBillingStore,
    StripeBillingProvider, NO_PAYMENT_METHODS_MESSAGE,
};
use ou_ee::billing_hooks::{
    register_billing_model_hooks, BillingHookRuntime, BillingHookRuntimeCell,
    BILLING_PAYMENT_METHOD_TABLE,
};
use ou_ee::pg_billing::END_SUBSCRIPTIONS_JOB;
use ou_ee::plan_change_notices::SubscriptionNotices;
use ou_jobs::PgJobQueue;
use put_off_check::{PutOffChecks, SERVED_AGAIN};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::sync::Arc;
use std::time::Duration;
use stripe::{list, made_for, pairs, refusal, reply, Call, MockStripe};
use tower::ServiceExt;
use uuid::Uuid;
use waiting_statements::until_statements_wait;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// A server that bills through Stripe, and a project of two people on Growth. A purchase on AWS
/// paid for it since the first of December and ended three days ago: the project is not served, and
/// is no customer of Stripe's.
struct World {
    pool: PgPool,
    stripe: MockStripe,
    app: Router,
    /// The server's records, with the hooks of billing.
    records: PgService,
    ids: Identities,
    access: AccessChecks,
    cache: Arc<dyn CacheBackend>,
    project: Uuid,
    /// What Stripe knows the purchase by.
    purchase: String,
    /// Its owner, asking about it.
    owner: [Header; 2],
}

impl World {
    async fn on(pool: PgPool) -> TestResult<Self> {
        Self::taking_turns_by(pool, Semaphore::in_process()).await
    }

    /// The same, where the changes of how a project is billed wait for each other in `turns`.
    async fn taking_turns_by(pool: PgPool, turns: Semaphore) -> TestResult<Self> {
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let [project, purchase] = [(); 2].map(|()| Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "createdOwnerEmail",
                   "billingMarketplace", "paymentProviderPlanId", "planName",
                   "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
                   "paymentFailedDate")
               VALUES ($1, 1, 'Acme', 'acme', 'ada@acme.test', 'AWS', 'price_growth_m', 'Growth',
                       'canceled', 'canceled', NOW())"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MarketplaceSubscription" (_id, version, marketplace,
                   "externalSubscriptionId", status, "projectId", "linkedAt", "updatedAt")
               VALUES ($1, 1, 'AWS', 'license-1', 'Cancelled', $2, '2026-12-01T00:00:00Z',
                       NOW() - INTERVAL '3 days')"#,
        )
        .bind(purchase)
        .bind(project)
        .execute(&pool)
        .await?;
        // Both people are in both teams.
        sqlx::query(
            r#"WITH people AS (
                   INSERT INTO "User" (_id, version, email, slug, name)
                   SELECT gen_random_uuid(), 1, name || '@acme.test', name, name
                   FROM unnest(ARRAY['ada', 'bob']) name RETURNING _id
               ), teams AS (
                   INSERT INTO "Team" (_id, version, "projectId", name, slug)
                   SELECT gen_random_uuid(), 1, $1, name, name
                   FROM unnest(ARRAY['owners', 'members']) name RETURNING _id
               )
               INSERT INTO "TeamMember" (_id, version, "teamId", "projectId", "userId",
                   "hasAcceptedInvitation")
               SELECT gen_random_uuid(), 1, teams._id, $1, people._id, true FROM people, teams"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;

        let stripe = MockStripe::default();
        let calls = StripeBillingProvider::new("sk_test_acme", Some(stripe.serve().await?))?;
        let calls = Arc::new(calls.with_retry_scale_ms(1));
        let url = "https://oneuptime.test";
        let provider = EnterpriseBillingProvider::new(calls, pool.clone(), None, url);
        let provider: Arc<dyn BillingProvider> = Arc::new(provider);
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
        let (access, plans) = AccessChecks::over(&pool);
        let notices = SubscriptionNotices {
            cache: Some(Arc::clone(&cache)),
            operator_slack: None,
            plans,
        };
        let store = PgBillingStore::new(pool.clone()).telling(notices);
        let state = PgBillingApiState::new(
            true,
            "whsec_acme",
            Some(Arc::clone(&provider)),
            Arc::new(store),
        )
        .with_plans(SubscriptionPlans::from_env([
            (
                "SUBSCRIPTION_PLAN_GROWTH",
                "Growth,price_growth_m,price_growth_y,22,220,2,14",
            ),
            (
                "SUBSCRIPTION_PLAN_ENTERPRISE",
                "Enterprise,price_custom_m,price_custom_y,-1,-1,4,14",
            ),
        ]))
        .with_billing_settings(BillingSettings::new(true, "sk_test_acme", ""))
        .with_semaphore(Arc::new(turns))
        .with_dashboard_url(url);
        let mut hooks = PgHookRegistry::new();
        let runtime = BillingHookRuntime {
            is_billing_enabled: true,
            pool: Some(pool.clone()),
            provider: Some(provider),
            ..BillingHookRuntime::default()
        };
        let runtime = Arc::new(BillingHookRuntimeCell::new(runtime));
        register_billing_model_hooks(&mut hooks, runtime)?;
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let ids = Identities::new();
        let known = ids.known_project(&project.to_string());
        Ok(Self {
            stripe,
            app: build_pg_billing_router(Arc::new(state), ids.auth()),
            records: PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config),
            access,
            cache,
            project,
            purchase: format!("marketplace-purchase-{purchase}-1796083200"),
            owner: [ids.member(known, &["ProjectOwner"])?, tenant(known)],
            ids,
            pool,
        })
    }

    /// The same, where the project is Stripe's customer by now and has added a card.
    async fn with_a_card(pool: PgPool) -> TestResult<Self> {
        let world = Self::on(pool).await?;
        world
            .change(r#"UPDATE "Project" SET "paymentProviderCustomerId" = 'cus_acme'"#)
            .await?;
        world.stripe.customer_holds("cus_acme", &["pm_1"]);
        Ok(world)
    }

    async fn change(&self, sql: impl Into<String>) -> TestResult {
        let sql: String = sql.into();
        sqlx::query(AssertSqlSafe(sql)).execute(&self.pool).await?;
        Ok(())
    }

    async fn send(
        &self,
        method: &str,
        uri: &str,
        headers: &[Header],
        body: Value,
    ) -> TestResult<(StatusCode, Value)> {
        let mut request = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        let request = request.body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let answer = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&answer)?))
    }

    /// The owner opens the form that adds a card.
    async fn add_a_card(&self) -> TestResult<(StatusCode, Value)> {
        let setup = "/billing-payment-methods/setup";
        self.send("POST", setup, &self.owner, json!({})).await
    }

    /// The owner chooses the plan `plan`, to be paid by card.
    async fn pay_by_card(&self, plan: &str) -> TestResult<(StatusCode, Value)> {
        let chosen = json!({ "data": { "paymentProviderPlanId": plan } });
        self.send("PUT", "/billing/pay-by-card", &self.owner, chosen)
            .await
    }

    /// How many cards the project's Billing page lists.
    async fn cards(&self) -> Result<usize, DbError> {
        let table = find_table(BILLING_PAYMENT_METHOD_TABLE)
            .ok_or_else(|| DbError::NotFound("the table".to_string()))?;
        let page = InteractionProps {
            tenant_id: Some(self.project.to_string()),
            ..InteractionProps::root()
        };
        let listed = self
            .records
            .find_by(table, Map::new(), None, None, 0, 10, &page, false);
        Ok(listed.await?.rows.len())
    }

    async fn row(&self) -> TestResult<Value> {
        let row = sqlx::query_scalar(r#"SELECT to_jsonb(p) FROM "Project" p"#);
        Ok(row.fetch_one(&self.pool).await?)
    }

    /// Has Stripe make the subscriptions it is asked for next, the plan's and the usage's.
    fn stripe_makes_both(&self) {
        let made = ["sub_plan", "sub_usage"].map(|id| reply(200, json!({ "id": id })));
        self.stripe.on("POST /subscriptions", made.into());
        for id in ["sub_plan", "sub_usage"] {
            let active = json!({ "id": id, "customer": "cus_acme", "status": "active" });
            let route = format!("GET /subscriptions/{id}");
            self.stripe.reset(&route, vec![reply(200, active)]);
        }
    }

    /// What Stripe was asked to make or change since the last time.
    fn asked_of_stripe(&self) -> Vec<Call> {
        let calls = self.stripe.take_calls().into_iter();
        calls.filter(|call| call.method != "GET").collect()
    }
}

fn refused(words: &str) -> (StatusCode, Value) {
    (StatusCode::BAD_REQUEST, json!({ "error": words }))
}

const NOT_ENDED: &str = "This project's marketplace purchase has not ended. To pay by card, first cancel the purchase on the marketplace.";
const NOT_ON_A_MARKETPLACE: &str =
    "This project is not billed through a cloud marketplace. Reload the page to see how it is billed.";

/// The owner adds a card, for which the project becomes Stripe's customer once, and chooses a plan:
/// the project is subscribed to it for the people it has and served again at once. The purchase
/// lets go of it, and the telemetry that one had not billed is charged to nobody.
#[tokio::test]
async fn a_project_whose_purchase_has_ended_is_paid_by_card() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let checks = PutOffChecks::of(&world.pool, world.project).await?;
    assert!(world.access.are_unpaid(world.project).await?);
    assert_eq!(world.cards().await?, 0);
    let no_card = refused(NO_PAYMENT_METHODS_MESSAGE);
    assert_eq!(world.pay_by_card("price_growth_y").await?, no_card);
    assert!(world.stripe.take_calls().is_empty());

    // Two people open the form at the same moment: the project is no customer yet for either.
    let customer = reply(200, json!({ "id": "cus_acme" }));
    world.stripe.on("POST /customers", vec![customer]);
    let secret = reply(200, json!({ "client_secret": "seti_secret" }));
    let intents = vec![secret; 2];
    world.stripe.on("POST /setup_intents", intents);
    let mut elsewhere = world.pool.begin().await?;
    sqlx::query(r#"LOCK TABLE "MarketplaceSubscription""#)
        .execute(&mut *elsewhere)
        .await?;
    let (first, second, went) = tokio::join!(world.add_a_card(), world.add_a_card(), async {
        until_statements_wait(&world.pool, 2).await?;
        TestResult::Ok(elsewhere.commit().await?)
    });
    went?;
    let ready = (StatusCode::OK, json!({ "setupIntent": "seti_secret" }));
    assert_eq!((&first?, &second?), (&ready, &ready));
    let asked = world.asked_of_stripe();
    let made = asked.iter().filter(|call| call.path == "/customers");
    let made: Vec<_> = made.flat_map(Call::form).take(3).collect();
    let project = world.project.to_string();
    assert_eq!(
        made,
        pairs(&[
            ("name", "Acme"),
            ("email", "ada@acme.test"),
            ("metadata[id]", project.as_str()),
        ])
    );
    let intents = asked
        .iter()
        .filter(|call| call.body == "customer=cus_acme")
        .count();
    assert_eq!((intents, asked.len()), (2, 3));
    assert_eq!(world.pay_by_card("price_growth_y").await?, no_card);
    assert!(world.asked_of_stripe().is_empty());

    world.stripe.customer_holds("cus_acme", &["pm_1"]);
    assert_eq!(world.cards().await?, 1);
    world
        .change(format!(
            r#"INSERT INTO "TelemetryUsageBilling" (_id, version, "projectId", "primaryEntityId",
                   day, "productType", "dataIngestedInGB", "isReportedToBillingProvider",
                   "totalCostInUSD")
               VALUES (gen_random_uuid(), 1, '{project}', gen_random_uuid(), 'Dec 14, 2026', 'Logs',
                       1.5, false, 0.5)"#
        ))
        .await?;
    world.stripe_makes_both();
    world.stripe.take_calls();

    let paid = world.pay_by_card("price_growth_y").await?;

    assert_eq!(paid, (StatusCode::OK, json!({})));
    let asked = world.asked_of_stripe();
    let [plan, usage] = &asked[..] else {
        return Err(format!("two subscriptions were to be made: {asked:?}").into());
    };
    let plan_of_two = pairs(&[
        ("customer", "cus_acme"),
        ("items[0][price]", "price_growth_y"),
        ("items[0][quantity]", "2"),
        ("proration_behavior", "always_invoice"),
        ("trial_end", "now"),
        ("metadata[projectId]", project.as_str()),
        ("metadata[replacedSubscriptionId]", world.purchase.as_str()),
    ]);
    assert_eq!(plan.form(), plan_of_two);
    let usage = made_for(usage, "sub_usage");
    let replaced = &usage["metadata"]["replacedSubscriptionId"];
    assert_eq!(*replaced, json!(format!("{}-usage", world.purchase)));
    let row = world.row().await?;
    for (column, written) in [
        ("billingMarketplace", Value::Null),
        ("paymentProviderPlanId", json!("price_growth_y")),
        ("planName", json!("Growth")),
        ("paymentProviderSubscriptionId", json!("sub_plan")),
        ("paymentProviderMeteredSubscriptionId", json!("sub_usage")),
        ("paymentProviderSubscriptionSeats", json!(2)),
        ("paymentProviderSubscriptionStatus", json!("active")),
        ("paymentProviderMeteredSubscriptionStatus", json!("active")),
        ("trialEndsAt", Value::Null),
        ("paymentFailedDate", Value::Null),
    ] {
        assert_eq!(row[column], written, "{column}");
    }
    assert!(!world.access.are_unpaid(world.project).await?);
    let due_and_told = checks.due_and_told(&world.pool, world.cache.as_ref());
    assert_eq!(due_and_told.await?, SERVED_AGAIN);
    let (left, unbilled, starts_at): (bool, f64, DateTime<Utc>) = sqlx::query_as(
        r#"SELECT m."projectId" IS NULL, u."totalCostInUSD"::float8, p."meteredBillingStartsAt"
           FROM "MarketplaceSubscription" m, "TelemetryUsageBilling" u, "Project" p"#,
    )
    .fetch_one(&world.pool)
    .await?;
    assert_eq!((left, unbilled), (true, 0.0));
    // The day it is billed from is the first whole one after this moment: today.
    let a_day_ago = Utc::now() - ChronoDuration::days(1);
    assert!((a_day_ago - starts_at).num_seconds().abs() < 60);

    // Asked again, as from a page that was open before: nothing more is bought.
    let again = world.pay_by_card("price_growth_m").await?;
    assert_eq!(again, refused(NOT_ON_A_MARKETPLACE));
    assert!(world.stripe.take_calls().is_empty());
    Ok(())
}

/// Subscribing takes several requests, and may stop after any of them. The plan's subscription is
/// there, for which the card was charged, when Stripe refuses the one for the usage; and then both
/// are, when the project cannot be written. Each next try goes on from there, on the plan chosen
/// last: the project is subscribed once in all.
#[tokio::test]
async fn a_move_to_a_card_that_stopped_is_gone_on_with() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::with_a_card(pool).await?;
    let plan = reply(200, json!({ "id": "sub_plan" }));
    let no_usage = refusal(400, "invalid_request_error", None, "No such price");
    world.stripe.on("POST /subscriptions", vec![plan, no_usage]);
    let stopped = StatusCode::INTERNAL_SERVER_ERROR;
    assert_eq!(world.pay_by_card("price_growth_m").await?.0, stopped);
    let asked = world.asked_of_stripe();
    let [plan, _refused] = &asked[..] else {
        return Err(format!("both were to be asked for: {asked:?}").into());
    };
    let plan = made_for(plan, "sub_plan");

    let there = vec![list(json!([plan]), false)];
    world.stripe.reset("GET /subscriptions", there);
    let usage = reply(200, json!({ "id": "sub_usage" }));
    world.stripe.on("POST /subscriptions", vec![usage]);
    world
        .change(
            r#"ALTER TABLE "Project"
               ADD CONSTRAINT "stays" CHECK ("billingMarketplace" IS NOT NULL)"#,
        )
        .await?;
    let (logged, guard) = Logged::start();
    assert_eq!(world.pay_by_card("price_growth_m").await?.0, stopped);
    let said = logged.with("is subscribed (sub_plan and sub_usage), and that could not be written");
    assert_eq!(said.len(), 1, "{:?}", logged.with(""));
    drop(guard);
    let asked = world.asked_of_stripe();
    let [_same_plan, usage] = &asked[..] else {
        return Err(format!("only the usage was to be asked for: {asked:?}").into());
    };
    assert_eq!(asked[0].path, "/subscriptions/sub_plan");
    let usage = made_for(usage, "sub_usage");
    assert_eq!(world.row().await?["billingMarketplace"], json!("AWS"));

    let there = vec![list(json!([usage, plan]), false)];
    world.stripe.reset("GET /subscriptions", there);
    world
        .change(r#"ALTER TABLE "Project" DROP CONSTRAINT "stays""#)
        .await?;
    let paid = world.pay_by_card("price_growth_y").await?;
    assert_eq!(paid, (StatusCode::OK, json!({})));
    let asked = world.asked_of_stripe();
    let [change] = &asked[..] else {
        return Err(format!("only the plan was to be changed: {asked:?}").into());
    };
    assert_eq!(change.route(), "POST /subscriptions/sub_plan");
    let price = ("items[0][price]".to_string(), "price_growth_y".to_string());
    assert!(change.form().contains(&price), "{}", change.body);
    let row = world.row().await?;
    assert_eq!(row["paymentProviderSubscriptionId"], json!("sub_plan"));
    let usage = &row["paymentProviderMeteredSubscriptionId"];
    assert_eq!(*usage, json!("sub_usage"));
    Ok(())
}

/// A trial that is not over goes on with a card until the day it was to end, and there is no other
/// one. Where Stripe cannot say how the new subscriptions stand, the project is not taken for one
/// whose purchase has ended: it is served.
#[tokio::test]
async fn a_trial_goes_on_with_a_card_until_it_was_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::with_a_card(pool).await?;
    world
        .change(
            r#"UPDATE "Project" SET "trialEndsAt" = DATE_TRUNC('day', NOW()) + INTERVAL '5 days'"#,
        )
        .await?;
    let ends: DateTime<Utc> = sqlx::query_scalar(r#"SELECT "trialEndsAt" FROM "Project""#)
        .fetch_one(&world.pool)
        .await?;
    world.stripe_makes_both();
    for id in ["sub_plan", "sub_usage"] {
        let unsaid = refusal(400, "invalid_request_error", None, "Not now");
        let route = format!("GET /subscriptions/{id}");
        world.stripe.reset(&route, vec![unsaid]);
    }

    let paid = world.pay_by_card("price_growth_m").await?;

    assert_eq!(paid, (StatusCode::OK, json!({})));
    let trial = ("trial_end".to_string(), ends.timestamp().to_string());
    let asked = world.asked_of_stripe();
    assert_eq!(asked.len(), 2);
    for made in &asked {
        assert!(made.form().contains(&trial), "{}", made.body);
    }
    let row = world.row().await?;
    let kept: DateTime<Utc> = serde_json::from_value(row["trialEndsAt"].clone())?;
    assert_eq!(kept, ends);
    assert_eq!(row["paymentProviderSubscriptionStatus"], Value::Null);
    assert!(!world.access.are_unpaid(world.project).await?);
    Ok(())
}

/// Who may change the project's plan has it paid by card, on a plan with a list price, and only
/// once its purchase has ended: while one is in force, also a suspended one, the marketplace goes on
/// collecting, and the project is not made a customer of Stripe's. Stripe is asked nothing.
#[tokio::test]
async fn a_project_is_paid_by_card_only_once_its_purchase_has_ended() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::with_a_card(pool).await?;
    let project = world.owner[1];
    let member = world.ids.member(project.1, &["ProjectMember"])?;
    let read_only = Uuid::new_v4();
    let owners = json!({ "permissions": [{ "permission": "ProjectOwner" }] });
    world.ids.resolver().add_project_api_key(
        read_only,
        project.1,
        Uuid::new_v4().to_string(),
        "Reports",
        serde_json::from_value(owners)?,
        true,
    );
    let read_only: Header = ("apikey", Box::leak(read_only.to_string().into_boxed_str()));
    let growth = json!({ "data": { "paymentProviderPlanId": "price_growth_m" } });
    for (caller, status) in [
        (vec![], StatusCode::UNAUTHORIZED),
        (vec![member, project], StatusCode::BAD_REQUEST),
        (vec![read_only, project], StatusCode::UNPROCESSABLE_ENTITY),
    ] {
        let asked = world.send("PUT", "/billing/pay-by-card", &caller, growth.clone());
        assert_eq!(asked.await?.0, status, "{caller:?}");
    }
    let none = "Choose a plan for the project.";
    let unknown = "That plan is not one this server offers, so nothing was changed or charged. Choose another plan.";
    let custom =
        "This plan is arranged with OneUptime's sales team. Please contact sales to move to it.";
    for (plan, words) in [
        (Value::Null, none),
        (json!("  "), none),
        (json!("price_unknown"), unknown),
        (json!("price_custom_y"), custom),
    ] {
        let chosen = json!({ "data": { "paymentProviderPlanId": plan } });
        let asked = world.send("PUT", "/billing/pay-by-card", &world.owner, chosen);
        assert_eq!(asked.await?, refused(words), "{plan}");
    }

    for status in ["Pending", "Active", "Suspended"] {
        world
            .change(format!(
                r#"UPDATE "MarketplaceSubscription" SET status = '{status}'"#
            ))
            .await?;
        let asked = world.pay_by_card("price_growth_m").await?;
        assert_eq!(asked, refused(NOT_ENDED), "{status}");
    }
    world
        .change(r#"UPDATE "Project" SET "paymentProviderCustomerId" = NULL"#)
        .await?;
    let no_customer = refused("Payment Provider customer not found");
    assert_eq!(world.add_a_card().await?, no_customer);
    // One that is billed by card, and one that is gone.
    world
        .change(r#"UPDATE "Project" SET "billingMarketplace" = NULL"#)
        .await?;
    let asked = world.pay_by_card("price_growth_m").await?;
    assert_eq!(asked, refused(NOT_ON_A_MARKETPLACE));
    let unlisted = DbError::BadData("Payment provider customer id not found.".to_string());
    assert_eq!(world.cards().await, Err(unlisted));
    world
        .change(r#"UPDATE "Project" SET "deletedAt" = NOW()"#)
        .await?;
    let asked = world.pay_by_card("price_growth_m").await?;
    assert_eq!(asked, refused("Project not found"));
    assert!(world.stripe.calls().is_empty());
    Ok(())
}

/// The purchase is renewed, or the project is deleted, while the project is being subscribed: it
/// stays as it is then, and the new subscriptions are ended again, so nobody pays twice.
#[tokio::test]
async fn a_project_that_is_paid_for_again_meanwhile_keeps_no_card_subscription() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::with_a_card(pool).await?;
    for (meanwhile, ended_by) in [
        (
            r#"UPDATE "MarketplaceSubscription" SET status = 'Active'"#,
            "marketplace",
        ),
        (r#"UPDATE "Project" SET "deletedAt" = NOW()"#, "delete"),
    ] {
        world
            .change(r#"UPDATE "MarketplaceSubscription" SET status = 'Cancelled'"#)
            .await?;
        world.stripe_makes_both();
        world.stripe.take_calls();
        // It is written while Stripe is asked, before anybody can read it.
        let mut news = world.pool.begin().await?;
        sqlx::query(meanwhile).execute(&mut *news).await?;
        let (paid, told) = tokio::join!(world.pay_by_card("price_growth_m"), async {
            for _ in 0..1000 {
                let routes = world.stripe.routes();
                if routes.iter().any(|to| to == "GET /subscriptions/sub_usage") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            news.commit().await
        });
        told?;
        assert_eq!(paid?, refused(NOT_ENDED), "{ended_by}");
        let row = world.row().await?;
        assert_eq!(row["billingMarketplace"], json!("AWS"), "{ended_by}");
        assert_eq!(row["paymentProviderSubscriptionId"], Value::Null);
        let to_end: Value = sqlx::query_scalar(
            r#"SELECT "payload"->'data' FROM "ou_jobs"
               WHERE "payload"->>'jobName' = $1 ORDER BY "id" DESC LIMIT 1"#,
        )
        .bind(END_SUBSCRIPTIONS_JOB)
        .fetch_one(&world.pool)
        .await?;
        let both = json!({
            "projectId": world.project,
            "subscriptionIds": ["sub_plan", "sub_usage"],
            "endedBy": ended_by,
        });
        assert_eq!(to_end, both);
    }
    Ok(())
}

/// Each thing that is read before Stripe is asked can fail alone: the answer says that the server
/// ran into a problem, what failed is in the log, and nothing is made at Stripe.
#[tokio::test]
async fn nothing_is_subscribed_while_the_project_cannot_be_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    for (table, column, adds_a_card) in [
        ("MarketplaceSubscription", "status", true),
        ("Project", "createdOwnerEmail", true),
        ("Project", "trialEndsAt", false),
        ("MarketplaceSubscription", "linkedAt", false),
        ("TeamMember", "userId", false),
    ] {
        let customer = if adds_a_card { "NULL" } else { "'cus_acme'" };
        world
            .change(format!(
                r#"UPDATE "Project" SET "paymentProviderCustomerId" = {customer}"#
            ))
            .await?;
        let renamed = |from: &str, to: &str| {
            world.change(format!(
                r#"ALTER TABLE "{table}" RENAME COLUMN "{from}" TO "{to}""#
            ))
        };
        renamed(column, "unreadable").await?;
        let (status, answer) = if adds_a_card {
            world.add_a_card().await?
        } else {
            world.pay_by_card("price_growth_m").await?
        };
        renamed("unreadable", column).await?;
        let failed = StatusCode::INTERNAL_SERVER_ERROR;
        assert_eq!(status, failed, "{table}.{column}: {answer}");
        assert!(!answer.to_string().contains(column), "{answer}");
    }
    assert!(world.stripe.calls().is_empty());
    Ok(())
}

/// A project becomes Stripe's customer with its first card. Where Stripe refuses it, or it cannot
/// be written, the answer says that the server ran into a problem, and the log says why. No card
/// is asked for then. The next try goes through.
#[tokio::test]
async fn a_card_is_asked_for_once_the_project_is_a_customer() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::on(pool).await?;
    let (logged, _guard) = Logged::start();
    let project = |change: &str| world.change(format!(r#"ALTER TABLE "Project" {change}"#));
    let customer = reply(200, json!({ "id": "cus_acme" }));
    let invalid = refusal(400, "invalid_request_error", None, "Invalid email address");
    for (made, why) in [
        (invalid, "Invalid email address"),
        (customer.clone(), "violates check constraint"),
    ] {
        world.stripe.on("POST /customers", vec![made]);
        project(r#"ADD CONSTRAINT "not_now" CHECK ("paymentProviderCustomerId" IS NULL)"#).await?;
        let (status, answer) = world.add_a_card().await?;
        project(r#"DROP CONSTRAINT "not_now""#).await?;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
        assert!(!answer.to_string().contains(why), "{answer}");
        assert_eq!(logged.with(why).len(), 1, "{:?}", logged.with(""));
    }

    world.stripe.on("POST /customers", vec![customer]);
    let secret = reply(200, json!({ "client_secret": "seti_secret" }));
    world.stripe.on("POST /setup_intents", vec![secret]);
    let ready = (StatusCode::OK, json!({ "setupIntent": "seti_secret" }));
    assert_eq!(world.add_a_card().await?, ready);
    let asked: Vec<String> = world.asked_of_stripe().iter().map(Call::route).collect();
    let customer = "POST /customers";
    assert_eq!(asked, [customer, customer, customer, "POST /setup_intents"]);
    let row = world.row().await?;
    assert_eq!(row["paymentProviderCustomerId"], json!("cus_acme"));
    Ok(())
}

/// How a project is billed is changed by one request at a time. While Valkey cannot say whose turn
/// it is, nothing is asked of Stripe, and the answer says that the server ran into a problem.
#[tokio::test]
async fn nothing_is_asked_of_stripe_before_it_is_the_requests_turn() -> TestResult {
    use fred::interfaces::ClientLike;
    let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
        return Ok(());
    };
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?)
        .with_performance_config(|performance| {
            performance.default_command_timeout = Duration::from_millis(300);
        })
        .build()?;
    valkey.init().await?;
    valkey.quit().await?;
    let world = World::taking_turns_by(pool, Semaphore::new(valkey)).await?;
    for (status, answer) in [
        world.add_a_card().await?,
        world.pay_by_card("price_growth_m").await?,
    ] {
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{answer}");
    }
    assert!(world.stripe.calls().is_empty());
    let row = world.row().await?;
    assert_eq!(row["paymentProviderCustomerId"], Value::Null);
    assert_eq!(row["billingMarketplace"], json!("AWS"));
    Ok(())
}
