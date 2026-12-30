//! Data Observability's watched tables on the bill (Node's `WatchedTableMeteredPlan.reportCost`,
//! #14516): the daily count's cost of a project's watched tables told to Stripe, in cents, on its
//! metered subscription - only for a project that may be charged now, and a cost that fell to
//! nothing only where the subscription carries the price. The count itself is the community
//! server's; this is what it hands its cost to.

#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use ou_billing::{BillingProvider, BillingService, BillingSettings};
use ou_config::EnvSource;
use ou_domain_platform::data_observability::store_scanner::WatchedTableCostReport;
use ou_domain_platform::data_observability::watched_tables::WatchedTablePricing;
use ou_ee::billing::StripeBillingProvider;
use ou_ee::pg_billing::{subscription_plans_from_env, PgBillingStore, PgPayAsYouGoService};
use ou_ee::watched_table_billing::{WatchedTableCosts, NO_PAYMENT_PROVIDER};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use stripe::{pairs, refusal, reply, MockStripe, Reply};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KEY: &str = concat!("sk_", "test_watched_tables");
const PRICE: &str = "price_watched_tables";

const PLANS: [(&str, &str); 2] = [
    (
        "SUBSCRIPTION_PLAN_FREE",
        "Free,price_free_m,price_free_y,0,0,1,0",
    ),
    (
        "SUBSCRIPTION_PLAN_GROWTH",
        "Growth,price_growth_m,price_growth_y,22,220,2,14",
    ),
];

/// A project on `plan`, with a customer - or none, for one that never set up payment - and,
/// when named, a metered subscription.
async fn project(
    pool: &PgPool,
    plan: &str,
    has_customer: bool,
    metered: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "paymentProviderCustomerId", "paymentProviderPlanId",
            "paymentProviderMeteredSubscriptionId")
           VALUES ($1, 1, 'Tables', $2, $3, $4, $5)"#,
    )
    .bind(id)
    .bind(format!("slug-{}", id.simple()))
    .bind(has_customer.then(|| format!("cus_{}", id.simple())))
    .bind(plan)
    .bind(metered)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The metered subscription `id` of `project`'s customer, holding `prices`.
fn subscription(id: &str, project: Uuid, prices: &[&str]) -> Reply {
    let items: Vec<_> = prices
        .iter()
        .enumerate()
        .map(|(at, price)| json!({ "id": format!("si_{at}"), "price": { "id": price } }))
        .collect();
    reply(
        200,
        json!({ "id": id, "status": "active", "customer": { "id": format!("cus_{}", project.simple()) },
                "items": { "data": items } }),
    )
}

struct Billing {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    mock: MockStripe,
    costs: WatchedTableCosts,
}

async fn billing() -> Result<Option<Billing>, Box<dyn std::error::Error>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let mock = MockStripe::default();
    let base = mock.serve().await?;
    let stripe: Arc<dyn BillingProvider> =
        Arc::new(StripeBillingProvider::new(KEY, Some(base))?.with_retry_scale_ms(1));
    let service = BillingService::new(BillingSettings::new(true, KEY, PRICE), Some(stripe));
    let env = EnvSource::from_pairs(PLANS);
    let payg = PgPayAsYouGoService::new(
        Arc::new(PgBillingStore::new(pool.clone())),
        None,
        subscription_plans_from_env(&env),
    );
    let costs = WatchedTableCosts::new(pool.clone(), service, payg, WatchedTablePricing::default());
    Ok(Some(Billing {
        _database: database,
        pool,
        mock,
        costs,
    }))
}

#[tokio::test]
async fn a_paid_project_is_told_its_watched_tables_cost_in_cents() -> TestResult {
    let Some(billing) = billing().await? else {
        return Ok(());
    };
    let paid = project(&billing.pool, "price_growth_m", true, Some("sub_paid")).await?;
    billing.mock.on(
        "GET /subscriptions/sub_paid",
        vec![
            subscription("sub_paid", paid, &["price_growth_m", PRICE]),
            subscription("sub_paid", paid, &["price_growth_m", PRICE]),
            subscription("sub_paid", paid, &["price_growth_m", PRICE]),
        ],
    );
    billing.mock.on(
        "POST /subscription_items/si_1/usage_records",
        vec![
            reply(200, json!({ "id": "mbur_1" })),
            reply(200, json!({ "id": "mbur_2" })),
        ],
    );

    // 1,200 tables: 900 at 1 USD past the 100 free ones, 200 at 0.25 past 1,000 - 95,000 cents.
    billing.costs.report(paid, 1200, 0).await?;
    let calls = billing.mock.take_calls();
    assert_eq!(
        calls.iter().map(|call| call.route()).collect::<Vec<_>>(),
        [
            "GET /subscriptions/sub_paid",
            "POST /subscription_items/si_1/usage_records",
        ]
    );
    assert_eq!(calls[1].form(), pairs(&[("quantity", "95000")]));

    // Free tables cost nothing: nothing now and nothing before is nothing to tell.
    billing.costs.report(paid, 40, 100).await?;
    assert!(billing.mock.take_calls().is_empty());

    // Down to its free tables from a cost: the month is told it costs nothing.
    billing.costs.report(paid, 40, 1200).await?;
    let calls = billing.mock.take_calls();
    assert_eq!(
        calls.iter().map(|call| call.route()).collect::<Vec<_>>(),
        [
            "GET /subscriptions/sub_paid",
            "GET /subscriptions/sub_paid",
            "POST /subscription_items/si_1/usage_records",
        ]
    );
    assert_eq!(calls[2].form(), pairs(&[("quantity", "0")]));
    Ok(())
}

#[tokio::test]
async fn nothing_is_told_of_a_project_that_may_not_be_charged_or_has_nothing_to_meter() -> TestResult
{
    let Some(billing) = billing().await? else {
        return Ok(());
    };
    // On the free plan, with no way to pay: not charged.
    let free = project(&billing.pool, "price_free_m", false, Some("sub_free")).await?;
    billing.costs.report(free, 500, 0).await?;
    // No metered subscription, or no plan: nothing to meter.
    let unmetered = project(&billing.pool, "price_growth_m", true, None).await?;
    billing.costs.report(unmetered, 500, 0).await?;
    let blank = project(&billing.pool, "price_growth_m", true, Some("")).await?;
    billing.costs.report(blank, 500, 0).await?;
    billing.costs.report(Uuid::new_v4(), 500, 0).await?;
    // A cost that fell to nothing on a subscription without the price: nothing to tell it.
    let paid = project(&billing.pool, "price_growth_m", true, Some("sub_other")).await?;
    billing.mock.on(
        "GET /subscriptions/sub_other",
        vec![subscription("sub_other", paid, &["price_growth_m"])],
    );
    billing.costs.report(paid, 10, 500).await?;
    assert_eq!(billing.mock.routes(), ["GET /subscriptions/sub_other"]);
    // A subscription the provider cannot read: the report fails, so the count is left as it was.
    let broken = project(&billing.pool, "price_growth_m", true, Some("sub_broken")).await?;
    billing.mock.on(
        "GET /subscriptions/sub_broken",
        vec![refusal(
            404,
            "invalid_request_error",
            Some("resource_missing"),
            "No such subscription: 'sub_broken'",
        )],
    );
    assert!(billing.costs.report(broken, 10, 500).await.is_err());
    Ok(())
}

#[tokio::test]
async fn without_a_payment_provider_the_report_fails_and_the_count_is_left() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let service = BillingService::new(BillingSettings::new(true, KEY, PRICE), None);
    let payg = PgPayAsYouGoService::new(
        Arc::new(PgBillingStore::new(pool.clone())),
        None,
        subscription_plans_from_env(&EnvSource::from_pairs(PLANS)),
    );
    let costs = WatchedTableCosts::new(pool.clone(), service, payg, WatchedTablePricing::default());
    let paid = project(&pool, "price_growth_m", true, Some("sub_paid")).await?;
    assert_eq!(
        costs.report(paid, 500, 0).await,
        Err(NO_PAYMENT_PROVIDER.to_string())
    );
    Ok(())
}
