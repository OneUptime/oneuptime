//! The daily report of metered usage (`MeteredPlan:ReportTelemetryMeteredPlan`, #16867), as
//! Node's `MeteredReportPass`, `MeteredReportVisits` and `TelemetryMeteredPlan` ran it: which
//! projects it visits, how a pass outlives its runs, and that usage is charged once, whatever
//! happens to the run that charges it.

#[path = "support/fake_valkey.rs"]
mod fake_valkey;
#[path = "support/owed_mail.rs"]
mod owed_mail;
#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use async_trait::async_trait;
use axum::extract::{Form, Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::routing::{get, post};
use axum::Router;
use chrono::{DateTime, Datelike, Duration, NaiveTime, TimeZone, Utc};
use futures::future::try_join_all;
use ou_billing::{
    BillingProvider, BillingService, BillingSettings, ProductType, SubscriptionPlans,
};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_ee::billing::StripeBillingProvider;
use ou_ee::pg_billing::{
    MeteredReportPassState, MeteredReportTuning, PgBillingStore, PgPayAsYouGoService,
    METERED_REPORT_PASS_KEY,
};
use ou_telemetry_jobs::telemetry_usage::billed::UsageProduct;
use ou_telemetry_jobs::telemetry_usage::staging::{start_of_day, usage_day_string};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use owed_mail::OwedMail;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::future::IntoFuture;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use stripe::{list, refusal, reply, MockStripe};
use tokio::sync::Notify;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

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

/// The tables usage is counted from.
const TELEMETRY_TABLES: [&str; 9] = [
    "LogItemV3",
    "SpanItemV3",
    "MetricItemV3",
    "ExceptionItemV3",
    "ProfileItemV3",
    "ProfileSampleItemV3",
    "ProfileStackV1",
    "RumSessionV1",
    "SecurityEventItemV1",
];

/// A server that bills its projects through a scripted Stripe.
struct Server {
    mock: MockStripe,
    billing: BillingService,
    store: PgBillingStore,
    payg: PgPayAsYouGoService,
    semaphore: Semaphore,
    cache: Box<dyn CacheBackend>,
    owed: OwedMail,
    /// A project at a time.
    tuning: MeteredReportTuning,
}

impl Server {
    async fn new(pool: &PgPool, clickhouse: Option<ClickHouseClient>) -> Result<Self, AnyError> {
        let mock = MockStripe::default();
        let stripe = mock.serve().await?;
        Self::with_stripe(pool, clickhouse, mock, stripe)
    }

    /// The same, billing through the Stripe at `url`.
    fn with_stripe(
        pool: &PgPool,
        clickhouse: Option<ClickHouseClient>,
        mock: MockStripe,
        url: String,
    ) -> Result<Self, AnyError> {
        let stripe = StripeBillingProvider::new("sk_test_pass", Some(url))?;
        let stripe: Arc<dyn BillingProvider> = Arc::new(stripe.with_retry_scale_ms(1));
        let store = PgBillingStore::new(pool.clone()).with_clickhouse(clickhouse);
        let plans = SubscriptionPlans::from_env(PLANS);
        Ok(Self {
            mock,
            billing: BillingService::new(
                BillingSettings::new(true, "sk_test_pass", ""),
                Some(stripe),
            ),
            payg: PgPayAsYouGoService::new(
                Arc::new(PgBillingStore::new(pool.clone())),
                None,
                plans,
            ),
            store,
            semaphore: Semaphore::in_process(),
            cache: Box::new(LocalCacheBackend::new(16)),
            owed: owed_mail(pool),
            tuning: MeteredReportTuning {
                concurrency: 1,
                stripe_min_interval: std::time::Duration::from_millis(1),
                ..MeteredReportTuning::default()
            },
        })
    }

    /// Runs the job at `now` until it is done: how many usage rows it charged.
    async fn run(&self, now: DateTime<Utc>) -> Result<u64, String> {
        self.run_within(now, self.tuning.run_budget, &JobDeadline::none())
            .await
    }

    /// Runs the job at `now` for as long as it may.
    async fn run_within(
        &self,
        now: DateTime<Utc>,
        run_budget: std::time::Duration,
        deadline: &JobDeadline,
    ) -> Result<u64, String> {
        let tuning = MeteredReportTuning {
            run_budget,
            ..self.tuning
        };
        self.store
            .report_telemetry_metered_plan_with_tuning(
                &self.billing,
                &self.payg,
                Some(self.cache.as_ref()),
                &self.semaphore,
                now,
                false,
                tuning,
                deadline,
            )
            .await
    }

    /// The pass, as it is kept.
    async fn pass(&self) -> Result<MeteredReportPassState, AnyError> {
        let kept = self.cache.get(METERED_REPORT_PASS_KEY).await?;
        Ok(serde_json::from_str(&kept.ok_or("no pass is kept")?)?)
    }

    /// Has Stripe answer that `customer`'s usage subscription meters every product.
    fn meter(&self, customer: &str) -> Result<(), AnyError> {
        let mut items = Vec::new();
        for product in ProductType::ALL {
            if self.billing.has_metered_plan_price_id(product) {
                let price = self.billing.metered_plan_price_id(product)?;
                items.push(json!({ "id": item(customer, product), "price": { "id": price } }));
            }
        }
        let subscription = json!({
            "id": format!("sub_{customer}_metered"),
            "customer": customer,
            "status": "active",
            "items": { "data": items }
        });
        self.mock.on(
            &format!("GET /subscriptions/sub_{customer}_metered"),
            vec![reply(200, subscription); 12],
        );
        Ok(())
    }

    /// The usage written to Stripe since this was last asked, oldest first: the subscription item
    /// and the quantity.
    fn written(&self) -> Vec<(String, String)> {
        let calls = self.mock.take_calls();
        let writes = calls.iter().filter_map(usage_written);
        writes.collect()
    }

    /// What is written of `customer`'s logs since this was last asked, each write once: the
    /// quantity, and the key Stripe counts it once for.
    fn logs_written(&self, customer: &str) -> Vec<(String, String)> {
        let logs = item(customer, ProductType::Logs);
        let calls = self.mock.take_calls();
        let writes = calls.iter().filter_map(|call| {
            let (_, quantity) = usage_written(call).filter(|(item, _)| *item == logs)?;
            Some((quantity, call.header("idempotency-key")?.to_string()))
        });
        let mut writes: Vec<(String, String)> = writes.collect();
        writes.dedup();
        writes
    }

    /// Runs the job at `now` on a server that dies when it asks Stripe for `route`.
    async fn die_at(&self, now: DateTime<Utc>, route: &str) -> TestResult {
        let died = Arc::new(Notify::new());
        let (dying, last) = (Arc::clone(&died), route.to_string());
        self.mock.listen(move |call| {
            if call.route() == last {
                dying.notify_one();
            }
        });
        tokio::select! {
            ran = self.run(now) => return Err(format!("{route} was not asked: {ran:?}").into()),
            () = died.notified() => {}
        }
        self.mock.listen(|_| {});
        wait_for_the_lock_of_a_dead_run().await;
        Ok(())
    }

    /// Whether Stripe was asked about `customer` since the requests were last taken.
    fn asked_about(&self, customer: &str) -> bool {
        let calls = self.mock.calls();
        calls
            .iter()
            .any(|call| call.path.contains(customer) || call.query.contains(customer))
    }
}

/// What a request writes of usage: the subscription item and the quantity.
fn usage_written(call: &stripe::Call) -> Option<(String, String)> {
    let path = call.path.strip_prefix("/subscription_items/")?;
    let item = path.strip_suffix("/usage_records")?;
    let quantity = call.form().into_iter().find(|(key, _)| key == "quantity")?;
    Some((item.to_string(), quantity.1))
}

/// `customer`'s subscription item for a product.
fn item(customer: &str, product: ProductType) -> String {
    format!("si_{customer}_{}", product.as_str().replace(' ', ""))
}

/// The usage written of `customer`'s products, as [`Server::written`] answers it.
fn usage_of(customer: &str, quantities: &[(ProductType, u64)]) -> Vec<(String, String)> {
    quantities
        .iter()
        .map(|(product, quantity)| (item(customer, *product), quantity.to_string()))
        .collect()
}

/// The jobs that tell people what their telemetry costs, and their mail. It takes no email for
/// `full@pass.test`.
fn owed_mail(pool: &PgPool) -> OwedMail {
    let address = [("HOST", "oneuptime.test"), ("HTTP_PROTOCOL", "https")];
    let owed = OwedMail::new(pool, &EnvSource::from_pairs(address));
    owed.server.refuse_address("full@pass.test");
    owed
}

/// A project on `plan`, billed for its usage for a month.
async fn insert_project(pool: &PgPool, customer: &str, plan: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "paymentProviderCustomerId", "paymentProviderPlanId",
            "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
            "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
            "meteredBillingStartsAt")
           VALUES ($1, 1, $2, $3, $2, $4, 'sub_' || $2, 'sub_' || $2 || '_metered', 'active',
                   'active', NOW() - INTERVAL '30 days')"#,
    )
    .bind(id)
    .bind(customer)
    .bind(format!("slug-{}", id.simple()))
    .bind(plan)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A project on the Free plan that has nothing to report: no card, as was read a moment ago.
async fn insert_quiet_project(pool: &PgPool, customer: &str) -> Result<Uuid, sqlx::Error> {
    let id = insert_project(pool, customer, "price_free_m").await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderHasPaymentMethod" = false,
                  "paymentProviderPaymentMethodReadAt" = NOW()
           WHERE _id = $1"#,
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Has `project` come from a reseller, who is paid for its plan and its usage.
async fn redeem_a_resellers_code(pool: &PgPool, project: Uuid) -> Result<(), sqlx::Error> {
    let redeem = format!(
        r#"INSERT INTO "Reseller" (_id, version, "resellerId", name, description, username, password)
           VALUES ('{project}', 1, 'r1', 'Resells', '', 'r1', 'r1');
           INSERT INTO "ResellerPlan"
               (_id, version, "resellerId", "planId", name, "planType", description)
           VALUES ('{project}', 1, '{project}', 'p1', 'P1', 'Growth', '');
           INSERT INTO "PromoCode"
               (_id, version, "promoCodeId", "userEmail", "resellerId", "projectId", "isPromoCodeUsed")
           VALUES ('{project}', 1, 'c1', 'r@example.com', '{project}', '{project}', true);
           UPDATE "Project" SET "resellerId" = '{project}', "resellerPlanId" = '{project}'
           WHERE _id = '{project}';"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(redeem))
        .execute(pool)
        .await?;
    Ok(())
}

/// Gives `project` a team of owners, whose accounts have `addresses`.
async fn insert_owners(
    pool: &PgPool,
    project: Uuid,
    addresses: &[&str],
) -> Result<(), sqlx::Error> {
    let team = format!(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug)
           VALUES ('{project}', 1, '{project}', 'Owners', 'owners');
           INSERT INTO "TeamPermission" (_id, version, "projectId", "teamId", permission)
           VALUES ('{project}', 1, '{project}', '{project}', 'ProjectOwner')"#
    );
    execute(pool, team).await?;
    sqlx::query(
        r#"WITH people AS (
               INSERT INTO "User" (_id, version, email, slug)
               SELECT gen_random_uuid(), 1, email, email FROM unnest($2) email RETURNING _id
           )
           INSERT INTO "TeamMember"
               (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           SELECT gen_random_uuid(), 1, $1, $1, _id, true FROM people"#,
    )
    .bind(project)
    .bind(addresses)
    .execute(pool)
    .await?;
    Ok(())
}

/// Sets columns of a project, as SQL.
async fn set(pool: &PgPool, project: Uuid, columns: &'static str) -> Result<(), sqlx::Error> {
    let update = format!(r#"UPDATE "Project" SET {columns} WHERE _id = $1"#);
    sqlx::query(sqlx::AssertSqlSafe(update))
        .bind(project)
        .execute(pool)
        .await?;
    Ok(())
}

/// Stages usage of `product` that costs `usd` and was never charged.
async fn owe(
    pool: &PgPool,
    project: Uuid,
    product: ProductType,
    usd: f64,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling"
           (_id, version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD",
            "isReportedToBillingProvider", "primaryEntityId")
           VALUES ($1, 1, $2, 'Jan 01, 2026', $3, 20, $4::float8, false, $1)"#,
    )
    .bind(id)
    .bind(project)
    .bind(product.as_str())
    .bind(usd)
    .execute(pool)
    .await?;
    Ok(id)
}

/// Whether a usage row is claimed as reported, and by which report.
async fn claim(pool: &PgPool, row: Uuid) -> Result<(bool, Option<Uuid>), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "isReportedToBillingProvider", "billingReportId"
           FROM "TelemetryUsageBilling" WHERE _id = $1"#,
    )
    .bind(row)
    .fetch_one(pool)
    .await
}

/// Whether a usage row holds when Stripe answered its report.
async fn is_dated(pool: &PgPool, row: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "reportedToBillingProviderAt" IS NOT NULL
           FROM "TelemetryUsageBilling" WHERE _id = $1"#,
    )
    .bind(row)
    .fetch_one(pool)
    .await
}

/// Runs SQL of a test's own.
async fn execute(pool: &PgPool, sql: String) -> Result<(), sqlx::Error> {
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(pool)
        .await?;
    Ok(())
}

/// Has the database refuse every change of a usage row that `when` holds for.
async fn refuse_changes(pool: &PgPool, when: &str) -> Result<(), sqlx::Error> {
    let trigger = format!(
        r#"CREATE OR REPLACE FUNCTION refuse_change() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'the disk is full'; END $$;
           CREATE TRIGGER refuse_change BEFORE UPDATE ON "TelemetryUsageBilling"
               FOR EACH ROW WHEN ({when}) EXECUTE FUNCTION refuse_change();"#
    );
    execute(pool, trigger).await
}

/// Has the database take them again.
async fn allow_changes(pool: &PgPool) -> Result<(), sqlx::Error> {
    let gone = r#"DROP TRIGGER refuse_change ON "TelemetryUsageBilling""#;
    execute(pool, gone.to_string()).await
}

/// A ClickHouse database of the test's own with the tables usage is counted from.
async fn clickhouse(
) -> Result<Option<(ou_testkit::TestClickHouseDatabase, ClickHouseClient)>, AnyError> {
    let Some(db) = ou_testkit::TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let client = ou_db_ch::testing::client_for(&db)?;
    let mut text = String::new();
    for object in ou_db_ch::ClickHouseBaseline::embedded()?.objects() {
        let name = object.name();
        if TELEMETRY_TABLES.contains(&name.trim_end_matches("Local")) {
            text.push_str(&format!(
                "-- ou:statement {name}\n{}\n\n",
                object.statement()
            ));
        }
    }
    let baseline = ou_db_ch::ClickHouseBaseline::parse(&text)?;
    let target =
        ou_db_ch::ClusterTarget::new(db.database(), ou_db_ch::testing::TEST_CLUSTER, None)?;
    ou_db_ch::apply_clickhouse_baseline(&client, &baseline, &target).await?;
    Ok(Some((db, client)))
}

/// Stores a session of `project`'s visitors from `at`, as large as costs `usd`.
async fn record(
    clickhouse: &ClickHouseClient,
    project: Uuid,
    at: DateTime<Utc>,
    usd: f64,
) -> TestResult {
    // A gigabyte of them, kept for the seven days nobody chose otherwise.
    let gigabyte_usd = UsageProduct::SessionReplay.cost_in_usd(1.0, 7);
    let bytes = usd / gigabyte_usd * 1024.0 * 1024.0 * 1024.0;
    let replay = json!({
        "projectId": project.to_string(),
        "rumApplicationId": project.to_string(),
        "primaryEntityId": project.to_string(),
        "primaryEntityType": "RealUserMonitor",
        "sessionId": format!("session-{}", at.format("%d")),
        "startTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "version": 1,
        "isFinalized": true,
        "payloadBytes": bytes.ceil() as u64,
        "retentionDate": "2099-01-01 00:00:00",
    });
    clickhouse
        .insert_json_each_row_bytes("RumSessionV1", format!("{replay}\n").as_bytes())
        .await?;
    Ok(())
}

/// When today's pass is due: the runs of the next 23 hours belong to it.
fn this_morning() -> DateTime<Utc> {
    let today = Utc::now().date_naive().and_time(NaiveTime::MIN).and_utc();
    today + Duration::hours(8)
}

fn yesterday_at_noon() -> DateTime<Utc> {
    let today = Utc::now().date_naive().and_time(NaiveTime::MIN).and_utc();
    today - Duration::hours(12)
}

/// Each plan of a project is reported on its own, in order (`reportMeteredPlansOfProject`): what
/// Stripe refuses of one keeps none of the others from being charged. What was refused is given
/// back, and charged by the next pass - under a key of its own, as Stripe would answer the old
/// one with the same refusal - and what was charged is not charged again.
#[tokio::test]
async fn a_product_that_is_refused_keeps_no_other_from_being_charged() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let project = insert_project(&pool, "cus_each", "price_growth_m").await?;
    server.meter("cus_each")?;
    let logs = owe(&pool, project, ProductType::Logs, 2.0).await?;
    // Two rows of $1.50 and $1.501 are $3.001: a started cent is a whole one.
    owe(&pool, project, ProductType::Traces, 1.5).await?;
    owe(&pool, project, ProductType::Traces, 1.501).await?;
    owe(&pool, project, ProductType::SecurityEvents, 1.0).await?;
    let small = owe(&pool, project, ProductType::Profiles, 0.99).await?;
    server.mock.on(
        "POST /subscription_items/si_cus_each_Logs/usage_records",
        vec![refusal(400, "invalid_request_error", None, "no")],
    );

    let now = Utc::now();
    assert_eq!(server.run(now).await?, 3);
    let keys = |calls: Vec<stripe::Call>| -> Vec<String> {
        let logs = calls.iter().filter(|call| call.path.contains("_Logs/"));
        logs.filter_map(|call| call.header("idempotency-key").map(ToString::to_string))
            .collect()
    };
    let first_keys = keys(server.mock.calls());
    assert_eq!(
        server.written(),
        usage_of(
            "cus_each",
            &[
                (ProductType::Logs, 200),
                (ProductType::Traces, 301),
                (ProductType::ActiveMonitoring, 0),
                (ProductType::SecurityEvents, 100),
            ]
        )
    );
    assert_eq!(claim(&pool, logs).await?, (false, None));
    // Less than a dollar waits.
    assert_eq!(claim(&pool, small).await?, (false, None));

    assert_eq!(server.run(now + Duration::days(1)).await?, 1);
    let second_keys = keys(server.mock.calls());
    assert_eq!(
        server.written(),
        usage_of(
            "cus_each",
            &[(ProductType::Logs, 200), (ProductType::ActiveMonitoring, 0)]
        )
    );
    assert_eq!((first_keys.len(), second_keys.len()), (1, 1));
    assert_ne!(first_keys, second_keys);
    assert!(claim(&pool, logs).await?.0);
    Ok(())
}

/// What was counted before a project's first billing day is waived where a card pays for it. A
/// reseller has agreed to pay for all of it, so none of a resold project's is.
#[tokio::test]
async fn all_that_a_resold_project_used_is_charged() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let by_card = insert_project(&pool, "cus_by_card", "price_growth_m").await?;
    let resold = insert_project(&pool, "cus_resold", "price_growth_m").await?;
    redeem_a_resellers_code(&pool, resold).await?;
    for (project, customer) in [(by_card, "cus_by_card"), (resold, "cus_resold")] {
        server.meter(customer)?;
        owe(&pool, project, ProductType::Logs, 4.0).await?;
    }
    let long_before =
        r#"UPDATE "TelemetryUsageBilling" SET "createdAt" = NOW() - INTERVAL '60 days'"#;
    execute(&pool, long_before.to_string()).await?;
    assert_eq!(server.run(this_morning()).await?, 1);
    let mut logs = server.written();
    logs.retain(|(item, _)| item.ends_with("_Logs"));
    assert_eq!(logs, usage_of("cus_resold", &[(ProductType::Logs, 400)]));
    Ok(())
}

/// Usage is claimed before it is charged, and dated once Stripe answered. A server that dies in
/// between, before Stripe was told or after, leaves it claimed and not dated: the next run sends
/// its report again under the same key, which Stripe counts once (#17221).
#[tokio::test]
async fn usage_a_server_died_with_is_charged_once() -> TestResult {
    for (customer, last_request) in [
        ("cus_untold", "GET /subscriptions/sub_cus_untold_metered"),
        (
            "cus_told",
            "POST /subscription_items/si_cus_told_Logs/usage_records",
        ),
    ] {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let server = Server::new(&pool, None).await?;
        let project = insert_project(&pool, customer, "price_growth_m").await?;
        server.meter(customer)?;
        let logs = owe(&pool, project, ProductType::Logs, 2.0).await?;
        owe(&pool, project, ProductType::Logs, 1.001).await?;
        let now = this_morning();
        server.die_at(now, last_request).await?;
        let (is_claimed, report) = claim(&pool, logs).await?;
        let key = report.ok_or("no report")?.to_string();
        assert!(is_claimed && !is_dated(&pool, logs).await?, "{customer}");
        let charge = ("301".to_string(), key);
        let told: Vec<_> = (customer == "cus_told")
            .then(|| charge.clone())
            .into_iter()
            .collect();
        assert_eq!(server.logs_written(customer), told);

        assert_eq!(server.run(now + Duration::hours(1)).await?, 2, "{customer}");
        assert_eq!(server.logs_written(customer), [charge]);
        assert!(is_dated(&pool, logs).await?, "{customer}");
        for later in [Duration::hours(2), Duration::days(1)] {
            assert_eq!(server.run(now + later).await?, 0, "{customer}");
        }
        assert_eq!(server.logs_written(customer), []);
    }
    Ok(())
}

/// When Stripe breaks down nobody knows what it counted. The pass is done all the same: the runs
/// of the next hours, which have no project left to report, send the report again until Stripe
/// answers it. That it did is told by the rows' date. When that cannot be written down either,
/// the report is sent once more.
#[tokio::test]
async fn a_report_stripe_did_not_answer_is_sent_again_until_it_does() -> TestResult {
    ou_testkit::trace_everything();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let project = insert_project(&pool, "cus_open", "price_growth_m").await?;
    server.meter("cus_open")?;
    let logs = owe(&pool, project, ProductType::Logs, 2.0).await?;
    // Each write is tried three times: enough for two runs.
    server.mock.on(
        "POST /subscription_items/si_cus_open_Logs/usage_records",
        vec![refusal(500, "api_error", None, "try again later"); 6],
    );
    let now = this_morning();
    let mut charges = Vec::new();
    for hour in 0..2 {
        assert_eq!(server.run(now + Duration::hours(hour)).await?, 0);
        let pass = server.pass().await?;
        assert!(pass.completed_at.is_some() && pass.has_unanswered_reports);
        assert!(claim(&pool, logs).await?.0 && !is_dated(&pool, logs).await?);
        charges.extend(server.logs_written("cus_open"));
    }

    refuse_changes(&pool, r#"NEW."reportedToBillingProviderAt" IS NOT NULL"#).await?;
    assert_eq!(server.run(now + Duration::hours(2)).await?, 1);
    assert!(server.pass().await?.has_unanswered_reports);
    allow_changes(&pool).await?;
    charges.extend(server.logs_written("cus_open"));
    assert_eq!(server.run(now + Duration::hours(3)).await?, 1);
    assert!(is_dated(&pool, logs).await?);
    assert!(!server.pass().await?.has_unanswered_reports);
    charges.extend(server.logs_written("cus_open"));
    let (_, report) = claim(&pool, logs).await?;
    let charge = ("200".to_string(), report.ok_or("no report")?.to_string());
    assert_eq!(charges, vec![charge; 4]);

    // There is nothing to ask Stripe any more.
    assert_eq!(server.run(now + Duration::hours(4)).await?, 0);
    assert_eq!(server.mock.calls().len(), 0);
    Ok(())
}

/// Stripe forgets a key after a day, and would count a report sent again under it twice. One that
/// old stays claimed, for somebody to look up.
#[tokio::test]
async fn a_report_stripe_may_have_forgotten_is_not_sent_again() -> TestResult {
    ou_testkit::trace_everything();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let project = insert_project(&pool, "cus_old", "price_growth_m").await?;
    server.meter("cus_old")?;
    let logs = owe(&pool, project, ProductType::Logs, 2.0).await?;
    server.mock.on(
        "POST /subscription_items/si_cus_old_Logs/usage_records",
        vec![refusal(500, "api_error", None, "try again later"); 3],
    );
    let now = this_morning();
    assert_eq!(server.run(now).await?, 0);
    server.written();
    for later in [Duration::minutes(23 * 60 + 1), Duration::days(1)] {
        assert_eq!(server.run(now + later).await?, 0);
        assert_eq!(server.logs_written("cus_old"), []);
        assert!(claim(&pool, logs).await?.0 && !is_dated(&pool, logs).await?);
    }
    // It does not keep the runs of every hour busy.
    assert!(!server.pass().await?.has_unanswered_reports);
    Ok(())
}

/// A report that is sent again may have been counted the first time. So only Stripe's refusal of
/// that very record gives its usage back, to be charged anew: whatever else keeps it from being
/// sent leaves it to the next run.
#[tokio::test]
async fn a_report_sent_again_is_given_back_only_when_stripe_refuses_it() -> TestResult {
    ou_testkit::trace_everything();
    const SUBSCRIPTION: &str = "GET /subscriptions/sub_cus_again_metered";
    const LOGS: &str = "POST /subscription_items/si_cus_again_Logs/usage_records";
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let project = insert_project(&pool, "cus_again", "price_growth_m").await?;
    server.meter("cus_again")?;
    let logs = owe(&pool, project, ProductType::Logs, 2.0).await?;
    let now = this_morning();
    server.die_at(now, LOGS).await?;
    let first = server.logs_written("cus_again");
    assert_eq!(first.len(), 1);
    let is_left = |hour: i64| {
        let (server, pool) = (&server, &pool);
        async move {
            let charged = server.run(now + Duration::hours(hour)).await?;
            let is_claimed = claim(pool, logs).await?.0 && !is_dated(pool, logs).await?;
            let is_kept = server.pass().await?.has_unanswered_reports;
            Ok::<bool, AnyError>(charged == 0 && is_claimed && is_kept)
        }
    };

    // Stripe does not know the subscription.
    let gone = refusal(
        404,
        "invalid_request_error",
        Some("resource_missing"),
        "gone",
    );
    server.mock.reset(SUBSCRIPTION, vec![gone]);
    server.meter("cus_again")?;
    assert!(is_left(1).await?);
    // The project has none, or cannot be read.
    set(
        &pool,
        project,
        r#""paymentProviderMeteredSubscriptionId" = NULL"#,
    )
    .await?;
    assert!(is_left(2).await?);
    execute(
        &pool,
        r#"ALTER TABLE "Project" RENAME COLUMN "billingMarketplace" TO "away""#.into(),
    )
    .await?;
    assert!(is_left(3).await?);
    execute(
        &pool,
        r#"ALTER TABLE "Project" RENAME COLUMN "away" TO "billingMarketplace""#.into(),
    )
    .await?;
    set(
        &pool,
        project,
        r#""paymentProviderMeteredSubscriptionId" = 'sub_cus_again_metered'"#,
    )
    .await?;
    // Stripe knows the key from another request, or did not look at it.
    for (hour, status, kind) in [
        (4, 400, "idempotency_error"),
        (5, 429, "rate_limit_error"),
        (6, 401, "invalid_request_error"),
        (7, 403, "invalid_request_error"),
    ] {
        let answer = refusal(status, kind, None, "not now");
        server.mock.on(LOGS, vec![answer]);
        assert!(is_left(hour).await?, "{status}");
    }
    // Nobody could look, or there was no time to.
    let columns = r#"ALTER TABLE "TelemetryUsageBilling" RENAME COLUMN"#;
    execute(&pool, format!(r#"{columns} "billingReportId" TO "away""#)).await?;
    assert_eq!(server.run(now + Duration::hours(8)).await?, 0);
    execute(&pool, format!(r#"{columns} "away" TO "billingReportId""#)).await?;
    let (no_time, no_limit) = (std::time::Duration::ZERO, JobDeadline::none());
    let ran = server.run_within(now + Duration::hours(9), no_time, &no_limit);
    assert_eq!(ran.await?, 0);
    assert!(server.pass().await?.has_unanswered_reports);
    server.mock.take_calls();

    // Stripe refuses it, and its usage cannot be given back.
    let no = || refusal(400, "invalid_request_error", None, "no");
    server.mock.on(LOGS, vec![no(), no()]);
    refuse_changes(&pool, r#"NOT NEW."isReportedToBillingProvider""#).await?;
    assert!(is_left(10).await?);
    allow_changes(&pool).await?;
    assert_eq!(server.logs_written("cus_again"), first);
    // Now it can.
    assert_eq!(server.run(now + Duration::hours(11)).await?, 0);
    assert_eq!(claim(&pool, logs).await?, (false, None));
    assert!(!server.pass().await?.has_unanswered_reports);
    assert_eq!(server.logs_written("cus_again"), first);
    // The next pass charges it under a key of its own.
    assert_eq!(server.run(now + Duration::days(1)).await?, 1);
    let anew = server.logs_written("cus_again");
    assert_eq!(anew.len(), 1);
    assert_ne!(anew, first);
    assert!(is_dated(&pool, logs).await?);
    Ok(())
}

/// Usage Stripe refused, and the database did not take back, is sent again as well.
#[tokio::test]
async fn refused_usage_that_cannot_be_given_back_is_sent_again() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let project = insert_project(&pool, "cus_stuck", "price_growth_m").await?;
    server.meter("cus_stuck")?;
    let logs = owe(&pool, project, ProductType::Logs, 2.0).await?;
    server.mock.on(
        "POST /subscription_items/si_cus_stuck_Logs/usage_records",
        vec![refusal(400, "invalid_request_error", None, "no")],
    );
    refuse_changes(&pool, r#"NOT NEW."isReportedToBillingProvider""#).await?;
    let now = this_morning();
    assert_eq!(server.run(now).await?, 0);
    assert!(claim(&pool, logs).await?.0 && !is_dated(&pool, logs).await?);
    allow_changes(&pool).await?;
    assert_eq!(server.run(now + Duration::hours(1)).await?, 1);
    assert_eq!(server.logs_written("cus_stuck").len(), 1);
    assert!(is_dated(&pool, logs).await?);
    Ok(())
}

/// A Stripe that takes its time, meters every product of every customer, and counts a record once
/// for its key: what it counted, in cents.
#[derive(Clone, Default)]
struct SlowStripe(Arc<Mutex<HashMap<String, u64>>>);

impl SlowStripe {
    /// Serves it on a free port: its API base.
    async fn serve(&self) -> Result<String, AnyError> {
        let billing = BillingService::new(BillingSettings::new(true, "sk_test_pass", ""), None);
        let mut prices = Vec::new();
        for product in ProductType::ALL {
            if billing.has_metered_plan_price_id(product) {
                let price = billing.metered_plan_price_id(product)?;
                prices.push(json!({ "id": item("any", product), "price": { "id": price } }));
            }
        }
        let subscription = move |Path(id): Path<String>| {
            let customer = id.trim_start_matches("sub_").trim_end_matches("_metered");
            let body = json!({
                "id": id, "customer": customer, "status": "active", "items": { "data": prices }
            });
            async move {
                tokio::time::sleep(STRIPE_TAKES).await;
                axum::Json(body)
            }
        };
        let app = Router::new()
            .route("/v1/subscriptions/{id}", get(subscription))
            .route(
                "/v1/subscription_items/{id}/usage_records",
                post(Self::count),
            )
            .fallback(|| async {
                tokio::time::sleep(STRIPE_TAKES).await;
                axum::Json(json!({}))
            })
            .with_state(self.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(format!("http://{address}/v1"))
    }

    async fn count(
        State(stripe): State<Self>,
        headers: HeaderMap,
        Form(usage): Form<HashMap<String, String>>,
    ) -> axum::Json<Value> {
        tokio::time::sleep(STRIPE_TAKES).await;
        // Nobody has a monitor here: the record of their number, 0, is no usage.
        let quantity = usage
            .get("quantity")
            .and_then(|quantity| quantity.parse::<u64>().ok())
            .filter(|quantity| *quantity > 0);
        let key = headers
            .get("idempotency-key")
            .and_then(|key| key.to_str().ok());
        if let (Some(quantity), Some(key)) = (quantity, key) {
            stripe.0.lock().entry(key.to_string()).or_insert(quantity);
        }
        axum::Json(json!({}))
    }
}

/// How long [`SlowStripe`] takes to answer: a hundredth of what Stripe may.
const STRIPE_TAKES: std::time::Duration = std::time::Duration::from_millis(3);

/// A pass over many projects takes several runs. Each of them stops by itself, in good time and
/// between two projects, and a server that dies in the middle of one loses nothing: what is marked
/// as billed is what Stripe counted, to the cent (#17221).
#[tokio::test]
async fn what_is_marked_as_billed_is_what_stripe_counted() -> TestResult {
    const PROJECTS: i64 = 1200;
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    execute(
        &pool,
        format!(
            r#"INSERT INTO "Project"
               (_id, version, name, slug, "paymentProviderCustomerId", "paymentProviderPlanId",
                "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
                "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
                "meteredBillingStartsAt")
               SELECT gen_random_uuid(), 1, 'cus' || n, 'cus-' || n, 'cus' || n, 'price_growth_m',
                      'sub_cus' || n, 'sub_cus' || n || '_metered', 'active', 'active',
                      NOW() - INTERVAL '30 days'
               FROM generate_series(1, {PROJECTS}) AS n;
               INSERT INTO "TelemetryUsageBilling"
               (_id, version, "projectId", day, "productType", "dataIngestedInGB",
                "totalCostInUSD", "isReportedToBillingProvider", "primaryEntityId")
               SELECT gen_random_uuid(), 1, p._id, 'Jan 0' || n || ', 2026', 'Logs', 20,
                      2 + (random() * 8)::int / 8.0, false, p._id
               FROM "Project" p, generate_series(1, 3) AS n;"#
        ),
    )
    .await?;
    let stripe = SlowStripe::default();
    let url = stripe.serve().await?;
    let mut server = Server::with_stripe(&pool, None, MockStripe::default(), url)?;
    server.tuning = MeteredReportTuning {
        concurrency: 5,
        stripe_min_interval: std::time::Duration::ZERO,
        save_every: std::time::Duration::from_millis(50),
        ..MeteredReportTuning::default()
    };

    // The first server dies half way.
    let now = this_morning();
    let half = async {
        while (stripe.0.lock().len() as i64) < PROJECTS / 2 {
            tokio::time::sleep(STRIPE_TAKES).await;
        }
    };
    tokio::select! {
        ran = server.run(now) => return Err(format!("{ran:?}").into()),
        () = half => {}
    }
    wait_for_the_lock_of_a_dead_run().await;
    // The others are out of time after a while, which they notice by themselves.
    let mut runs = 0;
    while server.pass().await?.completed_at.is_none() {
        runs += 1;
        let later = now + Duration::minutes(runs);
        let budget = std::time::Duration::from_millis(500);
        server
            .run_within(later, budget, &JobDeadline::none())
            .await?;
    }
    assert!(runs > 1, "{runs}");

    let (reports, undated, cents): (i64, i64, i64) = sqlx::query_as(
        r#"SELECT COUNT(*), COUNT(*) FILTER (WHERE NOT is_dated), SUM(cents)::bigint
           FROM (SELECT BOOL_AND("isReportedToBillingProvider"
                                 AND "reportedToBillingProviderAt" IS NOT NULL) AS is_dated,
                        CEIL(SUM("totalCostInUSD") * 100) AS cents
                 FROM "TelemetryUsageBilling" GROUP BY "billingReportId") AS reports"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!((reports, undated), (PROJECTS, 0));
    let counted = stripe.0.lock().clone();
    assert_eq!(counted.len() as i64, reports);
    assert_eq!(counted.values().sum::<u64>() as i64, cents);
    Ok(())
}

/// A run starts projects for 45 minutes and may take 55, as on Node: the ones in flight then get
/// to finish, and the job is never dropped between a claim and its charge (#17221).
#[test]
fn a_run_has_time_to_finish_what_it_began() -> TestResult {
    let job = ou_ee::workers::enterprise_job_catalog()
        .iter()
        .find(|job| job.name == "MeteredPlan:ReportTelemetryMeteredPlan")
        .ok_or("no such job")?;
    let minutes = |minutes: u64| std::time::Duration::from_secs(minutes * 60);
    assert_eq!(
        std::time::Duration::from_millis(job.timeout_ms),
        minutes(55)
    );
    assert_eq!(MeteredReportTuning::default().run_budget, minutes(45));
    Ok(())
}

/// The lock of a run whose server died lapses.
async fn wait_for_the_lock_of_a_dead_run() {
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(5 * 60)).await;
    tokio::time::resume();
}

/// Two reports never charge the same usage: one charges the rows it claimed, not the ones it
/// read before another claimed some of them, and gives them back when they no longer come to a
/// dollar (`claimUnreportedUsageBilling`).
#[tokio::test]
async fn only_the_usage_a_report_claimed_is_charged() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let project = insert_project(&pool, "cus_claim", "price_growth_m").await?;
    server.meter("cus_claim")?;
    let taken = owe(&pool, project, ProductType::Logs, 2.0).await?;
    owe(&pool, project, ProductType::Logs, 1.001).await?;
    let taken_too = owe(&pool, project, ProductType::Traces, 0.8).await?;
    let left = owe(&pool, project, ProductType::Traces, 0.5).await?;
    // Claimed by another report since they were read: this one's claim passes them over.
    let claimed_elsewhere = format!(
        r#"CREATE FUNCTION claimed_elsewhere() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               IF NEW._id IN ('{taken}', '{taken_too}') THEN RETURN NULL; END IF;
               RETURN NEW;
           END $$;
           CREATE TRIGGER claimed_elsewhere BEFORE UPDATE ON "TelemetryUsageBilling"
               FOR EACH ROW EXECUTE FUNCTION claimed_elsewhere();"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(claimed_elsewhere))
        .execute(&pool)
        .await?;
    assert_eq!(server.run(Utc::now()).await?, 1);
    assert_eq!(
        server.written(),
        usage_of(
            "cus_claim",
            &[(ProductType::Logs, 101), (ProductType::ActiveMonitoring, 0)]
        )
    );
    assert_eq!(claim(&pool, left).await?, (false, None));
    Ok(())
}

/// A run that is out of time leaves the rest to the next one (`MeteredReportPass`): it starts no
/// project once its own time is up, and one it stopped half way is reported again from its first
/// plan, which charges nothing twice.
#[tokio::test]
async fn the_next_run_goes_on_where_the_last_one_stopped() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let mut projects = Vec::new();
    for customer in ["cus_one", "cus_two"] {
        let project = insert_project(&pool, customer, "price_growth_m").await?;
        server.meter(customer)?;
        owe(&pool, project, ProductType::Logs, 2.0).await?;
        owe(&pool, project, ProductType::SecurityEvents, 3.0).await?;
        projects.push((project, customer));
    }
    // In the order the pass takes them.
    projects.sort_unstable();
    let [(first, first_customer), (last, last_customer)] = projects[..] else {
        return Err("two projects".into());
    };
    let now = Utc::now();
    let budget = MeteredReportTuning::default().run_budget;

    // No time at all: the pass begins, and nobody is reported.
    let no_time = std::time::Duration::ZERO;
    let deadline = JobDeadline::none();
    assert_eq!(server.run_within(now, no_time, &deadline).await?, 0);
    assert_eq!(server.written(), []);
    let begun = server.pass().await?;
    assert_eq!((begun.after_project_id, begun.completed_at), (None, None));

    // Its time limit passes while the first project's logs are charged.
    let ending = deadline.clone();
    server.mock.listen(move |call| {
        if call.path.contains("_Logs/") {
            ending.end(DeadlineReason::Timeout("the job took too long".to_string()));
        }
    });
    assert_eq!(server.run_within(now, budget, &deadline).await?, 1);
    let logs = [(ProductType::Logs, 200)];
    assert_eq!(server.written(), usage_of(first_customer, &logs));
    assert_eq!(server.pass().await?, begun);

    // The next run, an hour later, ends the same pass.
    let later = now + Duration::hours(1);
    let rest = [
        (ProductType::ActiveMonitoring, 0),
        (ProductType::SecurityEvents, 300),
    ];
    let mut expected = usage_of(first_customer, &rest);
    expected.extend(usage_of(last_customer, &logs));
    expected.extend(usage_of(last_customer, &rest));
    assert_eq!(server.run(later).await?, 3);
    assert_eq!(server.written(), expected);
    let done = server.pass().await?;
    assert_eq!(done.started_at, begun.started_at);
    assert_eq!(done.after_project_id, Some(last));
    assert_eq!(done.projects_reported, 2);
    assert!(done.completed_at.is_some_and(|at| at >= later));
    assert_ne!(first, last);
    Ok(())
}

/// Where the pass is is kept as its projects are done, not only when a run ends (`saveEveryMs`):
/// when a server dies, the next run goes on with the project it was at, and sends the report it
/// was sending again.
#[tokio::test]
async fn a_server_that_dies_has_kept_where_the_pass_is() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut server = Server::new(&pool, None).await?;
    server.tuning.save_every = std::time::Duration::ZERO;
    let mut projects = Vec::new();
    for customer in ["cus_one", "cus_two"] {
        let project = insert_project(&pool, customer, "price_growth_m").await?;
        server.meter(customer)?;
        owe(&pool, project, ProductType::Logs, 2.0).await?;
        owe(&pool, project, ProductType::SecurityEvents, 3.0).await?;
        projects.push((project, customer));
    }
    projects.sort_unstable();
    let [(first, first_customer), (_, last_customer)] = projects[..] else {
        return Err("two projects".into());
    };

    // The server dies while it charges the last project's logs.
    let died = Arc::new(Notify::new());
    let dying = Arc::clone(&died);
    let last_logs = item(last_customer, ProductType::Logs);
    server.mock.listen(move |call| {
        if call.path.contains(&last_logs) {
            dying.notify_one();
        }
    });
    let now = Utc::now();
    tokio::select! {
        ran = server.run(now) => return Err(format!("{ran:?}").into()),
        () = died.notified() => {}
    }
    let kept = server.pass().await?;
    let place = (kept.after_project_id, kept.projects_reported);
    assert_eq!((place, kept.completed_at), ((Some(first), 1), None));

    wait_for_the_lock_of_a_dead_run().await;
    server.mock.take_calls();
    server.run(now + Duration::hours(1)).await?;
    assert!(!server.asked_about(first_customer));
    let left = [
        (ProductType::Logs, 200),
        (ProductType::ActiveMonitoring, 0),
        (ProductType::SecurityEvents, 300),
    ];
    assert_eq!(server.written(), usage_of(last_customer, &left));
    assert!(server.pass().await?.completed_at.is_some());
    Ok(())
}

/// Projects are read 500 at a time (`readMeteredReportProjectPage`). A full page is not the end of
/// the pass, and neither is a page after the last project.
#[tokio::test]
async fn a_pass_reads_every_page_of_projects() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    // Free projects that never set anything up, before every other one.
    let insert_quiet = |from: i32, to: i32| {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderPlanId")
               SELECT ('00000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid, 1, 'Quiet',
                      'quiet-' || n, 'price_free_m'
               FROM generate_series($1, $2) AS n"#,
        )
        .bind(from)
        .bind(to)
    };
    let last = insert_project(&pool, "cus_last", "price_growth_m").await?;
    server.meter("cus_last")?;
    let mut now = Utc::now();
    // The last project ends the first page, then it is alone on the second.
    for (from, to) in [(1, 499), (500, 500)] {
        insert_quiet(from, to).execute(&pool).await?;
        owe(&pool, last, ProductType::Logs, 2.0).await?;
        assert_eq!(server.run(now).await?, 1, "{to}");
        let done = server.pass().await?;
        assert_eq!(
            (done.after_project_id, done.projects_reported),
            (Some(last), 1)
        );
        assert!(done.completed_at.is_some(), "{to}");
        now += Duration::days(1);
    }
    Ok(())
}

/// A cache under which the database goes away once a pass that has begun is kept again.
#[derive(Debug)]
struct LastSave(LocalCacheBackend, PgPool);

#[async_trait]
impl CacheBackend for LastSave {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.0.get(key).await
    }

    async fn set(
        &self,
        key: &str,
        value: String,
        ttl: std::time::Duration,
    ) -> Result<(), CacheError> {
        if self.0.get(key).await?.is_some() {
            self.1.close().await;
        }
        self.0.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.0.delete(key).await
    }
}

/// How many projects a pass has left is counted once a run is over, to be watched: a run that
/// cannot count them did what it could all the same, and the next one goes on where it stopped.
#[tokio::test]
async fn a_run_that_cannot_count_the_projects_left_is_no_failed_run() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut server = Server::new(&pool, None).await?;
    insert_project(&pool, "cus_left", "price_growth_m").await?;
    server.cache = Box::new(LastSave(LocalCacheBackend::new(16), pool));
    let (no_time, no_limit) = (std::time::Duration::ZERO, JobDeadline::none());
    let ran = server.run_within(Utc::now(), no_time, &no_limit).await?;
    assert_eq!(ran, 0);
    let kept = server.pass().await?;
    assert_eq!((kept.after_project_id, kept.completed_at), (None, None));
    Ok(())
}

/// A run that is made to stop claims nothing more: it may be gone before it has charged it.
#[tokio::test]
async fn a_run_that_must_stop_claims_nothing_more() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let project = insert_project(&pool, "cus_late", "price_growth_m").await?;
    server.meter("cus_late")?;
    let logs = owe(&pool, project, ProductType::Logs, 2.0).await?;
    // Its time limit passes while its first plan reads how the project pays.
    let deadline = JobDeadline::none();
    let ending = deadline.clone();
    server.mock.listen(move |_| {
        ending.end(DeadlineReason::Timeout("the job took too long".to_string()));
    });
    let budget = MeteredReportTuning::default().run_budget;
    assert_eq!(server.run_within(Utc::now(), budget, &deadline).await?, 0);
    assert!(server.asked_about("cus_late"));
    assert_eq!(server.written(), []);
    assert_eq!(claim(&pool, logs).await?, (false, None));
    assert_eq!(server.pass().await?.after_project_id, None);
    Ok(())
}

/// A new pass begins only once the last one is done and on a later day, which begins at 08:00
/// UTC: a day's telemetry has had the night to arrive (`isNewPassDue`).
#[tokio::test]
async fn a_new_pass_begins_the_next_morning() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let project = insert_project(&pool, "cus_day", "price_growth_m").await?;
    server.meter("cus_day")?;
    for (at, charged) in [
        ("2026-03-02T09:00:00Z", 1),
        ("2026-03-02T23:00:00Z", 0),
        ("2026-03-03T07:00:00Z", 0),
        ("2026-03-03T08:00:00Z", 3),
    ] {
        owe(&pool, project, ProductType::Logs, 2.0).await?;
        assert_eq!(server.run(at.parse()?).await?, charged, "{at}");
    }
    let begun: DateTime<Utc> = "2026-03-03T08:00:00Z".parse()?;
    assert_eq!(server.pass().await?.started_at, begun);
    Ok(())
}

/// A cache that fails to answer, or to keep, what it is told to.
#[derive(Debug, Default)]
struct BrokenCache {
    kept: Option<String>,
    is_unreadable: bool,
}

#[async_trait]
impl CacheBackend for BrokenCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        if self.is_unreadable {
            return Err(CacheError::Backend("not now".to_string()));
        }
        Ok(self.kept.clone())
    }

    async fn set(&self, _: &str, _: String, _: std::time::Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("not now".to_string()))
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Ok(())
    }
}

/// While Valkey cannot say where the pass is, nothing is reported: the next run asks again. What
/// is kept and is no pass, or cannot be kept, only costs a pass that starts again.
#[tokio::test]
async fn nothing_is_reported_while_the_pass_cannot_be_read() -> TestResult {
    ou_testkit::trace_everything();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut server = Server::new(&pool, None).await?;
    let project = insert_project(&pool, "cus_where", "price_growth_m").await?;
    server.meter("cus_where")?;
    owe(&pool, project, ProductType::Logs, 2.0).await?;
    server.cache = Box::new(BrokenCache {
        is_unreadable: true,
        ..BrokenCache::default()
    });
    assert_eq!(server.run(Utc::now()).await?, 0);
    assert!(server.mock.calls().is_empty());
    server.cache = Box::new(BrokenCache {
        kept: Some("not a pass".to_string()),
        ..BrokenCache::default()
    });
    assert_eq!(server.run(Utc::now()).await?, 1);
    Ok(())
}

/// One run reports at a time. One that cannot even ask Valkey whether another does reports
/// nothing, and says so: two would charge a project's usage at once.
#[tokio::test]
async fn a_run_without_the_lock_reports_nothing() -> TestResult {
    ou_testkit::trace_everything();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut server = Server::new(&pool, None).await?;
    let project = insert_project(&pool, "cus_lock", "price_growth_m").await?;
    server.meter("cus_lock")?;
    owe(&pool, project, ProductType::Logs, 2.0).await?;
    let request = ou_cache::redis_semaphore::LockRequest::new(
        "Workers.Cron",
        "MeteredPlan:ReportTelemetryMeteredPlan",
    );
    let held = server.semaphore.lock(request).await?;
    assert_eq!(server.run(Utc::now()).await?, 0);
    server.semaphore.release(&held).await?;

    // It knows no lock: it answers every such command with an error.
    let valkey = fake_valkey::start(8, fake_valkey::Info::Answered, fake_valkey::Later::Full);
    let valkey = ValkeyCacheBackend::connect(&valkey.await?).await?;
    server.semaphore = Semaphore::from_backend(Some(&valkey));
    let ran = server.run(Utc::now()).await;
    assert!(
        ran.as_ref().is_err_and(|err| err.starts_with(
            "MeteredPlan:ReportTelemetryMeteredPlan: could not take the run's lock in Valkey, so this run did none of its work: "
        )),
        "{ran:?}"
    );
    assert!(server.mock.calls().is_empty());

    server.semaphore = Semaphore::in_process();
    assert_eq!(server.run(Utc::now()).await?, 1);
    Ok(())
}

/// Only a project with something to report is visited (`MeteredReportVisits`, #12340): one with no
/// telemetry anybody is billed for - OneUptime's own measurements are not - no monitors, no card
/// and no usage left to charge costs no request at all. Neither does one with no plan, or an
/// unpaid subscription, which is not reported (`getMeteredReportProjectQuery`).
#[tokio::test]
async fn only_a_project_with_something_to_report_is_visited() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(clickhouse().await?);
    let server = Server::new(&pool, Some(ch.clone())).await?;
    let telemetry = |project: Uuid, more: Value| {
        let mut row = json!({
            "projectId": project.to_string(),
            "primaryEntityId": Uuid::new_v4().to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": yesterday_at_noon().format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "retentionDate": "2099-01-01 00:00:00",
        });
        if let (Some(row), Value::Object(more)) = (row.as_object_mut(), more) {
            row.extend(more);
        }
        format!("{row}\n").into_bytes()
    };

    insert_quiet_project(&pool, "cus_quiet").await?;
    let measured = insert_quiet_project(&pool, "cus_measured").await?;
    let usage_metric = json!({ "name": "oneuptime.telemetry.usage.bytes" });
    ch.insert_json_each_row_bytes("MetricItemV3", &telemetry(measured, usage_metric))
        .await?;
    let monitored = insert_quiet_project(&pool, "cus_monitored").await?;
    let by_monitor = json!({ "name": "http.duration", "primaryEntityType": "Monitor" });
    ch.insert_json_each_row_bytes("MetricItemV3", &telemetry(monitored, by_monitor))
        .await?;
    let unpaid = insert_project(&pool, "cus_unpaid", "price_growth_m").await?;
    set(
        &pool,
        unpaid,
        r#""paymentProviderSubscriptionStatus" = 'unpaid'"#,
    )
    .await?;
    owe(&pool, unpaid, ProductType::Logs, 2.0).await?;
    let without_plan = insert_project(&pool, "cus_no_plan", "price_growth_m").await?;
    set(&pool, without_plan, r#""paymentProviderPlanId" = NULL"#).await?;
    owe(&pool, without_plan, ProductType::Logs, 2.0).await?;
    // Something to report: a metric of its own, logs, usage never charged, a card that failed
    // while Stripe goes on trying it.
    let with_metric = insert_quiet_project(&pool, "cus_metric").await?;
    let own_metric = json!({ "name": "http.duration" });
    ch.insert_json_each_row_bytes("MetricItemV3", &telemetry(with_metric, own_metric))
        .await?;
    let with_logs = insert_quiet_project(&pool, "cus_logs").await?;
    ch.insert_json_each_row_bytes("LogItemV3", &telemetry(with_logs, json!({ "body": "hi" })))
        .await?;
    let past_due = insert_project(&pool, "cus_past_due", "price_growth_m").await?;
    set(
        &pool,
        past_due,
        r#""paymentProviderSubscriptionStatus" = 'past_due'"#,
    )
    .await?;
    owe(&pool, past_due, ProductType::Logs, 2.0).await?;

    server.run(Utc::now()).await?;
    for customer in [
        "cus_quiet",
        "cus_measured",
        "cus_monitored",
        "cus_unpaid",
        "cus_no_plan",
    ] {
        assert!(!server.asked_about(customer), "{customer}");
    }
    for customer in ["cus_metric", "cus_logs", "cus_past_due"] {
        assert!(server.asked_about(customer), "{customer}");
    }
    // How a project pays is read once for all of its plans: one read of each kind of card.
    let reads =
        server.mock.calls().into_iter().filter(|call| {
            call.path == "/payment_methods" && call.query.contains("customer=cus_logs")
        });
    assert_eq!(reads.count(), 4);
    assert_eq!(server.pass().await?.projects_reported, 3);
    Ok(())
}

/// Answers every read of ClickHouse as one that ran into the rows it may read, but for those that
/// ask one project at a time: there, `project` has a log line.
async fn clickhouse_of_too_many_rows(project: Uuid) -> Result<ClickHouseClient, AnyError> {
    async fn answer(State(project): State<Uuid>, uri: Uri, sql: String) -> (StatusCode, String) {
        if sql.contains("SELECT DISTINCT") {
            let error =
                "Code: 158. DB::Exception: Limit for rows to read exceeded. (TOO_MANY_ROWS)";
            return (StatusCode::INTERNAL_SERVER_ERROR, error.to_string());
        }
        // The table a statement reads is one of its parameters.
        let reads_logs = uri.query().is_some_and(|query| query.contains("LogItemV3"));
        let has_row = reads_logs && sql.contains(" LIMIT 1)");
        let row = json!({ "projectId": project.to_string() });
        (
            StatusCode::OK,
            if has_row {
                format!("{row}\n")
            } else {
                String::new()
            },
        )
    }
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let app = Router::new().fallback(answer).with_state(project);
    tokio::spawn(async move { axum::serve(listener, app).await });
    Ok(ClickHouseClient::new(ClickHouseConfig::new(url))?)
}

/// What the page's projects sent is one read. When they sent more rows than a read may take, each
/// is asked on its own, down to its first row (`getProjectIdsWithRows`); when it cannot be read
/// at all, every one of them is visited, as one that is passed over is not billed.
#[tokio::test]
async fn a_page_whose_telemetry_cannot_be_read_at_once_is_not_passed_over() -> TestResult {
    ou_testkit::trace_everything();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    insert_quiet_project(&pool, "cus_still").await?;
    let busy = insert_quiet_project(&pool, "cus_busy").await?;
    let too_many = clickhouse_of_too_many_rows(busy).await?;
    let server = Server::new(&pool, Some(too_many)).await?;
    server.run(Utc::now()).await?;
    assert!(server.asked_about("cus_busy"));
    assert!(!server.asked_about("cus_still"));

    let nowhere = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let server = Server::new(&pool, Some(nowhere)).await?;
    server.run(Utc::now()).await?;
    assert!(server.asked_about("cus_busy"));
    assert!(server.asked_about("cus_still"));
    Ok(())
}

/// A project a cloud marketplace bills has no subscription at Stripe: its telemetry is staged at
/// its price all the same, for the marketplace to be told of, and nothing of it is charged here.
#[tokio::test]
async fn a_marketplaces_project_is_staged_and_not_charged() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(clickhouse().await?);
    let server = Server::new(&pool, Some(ch.clone())).await?;
    let project = insert_project(&pool, "cus_bought", "price_growth_m").await?;
    set(
        &pool,
        project,
        r#""billingMarketplace" = 'aws', "paymentProviderMeteredSubscriptionId" = NULL,
           "paymentProviderSubscriptionId" = NULL, "paymentProviderActiveMonitorsCount" = 3"#,
    )
    .await?;
    let owed = owe(&pool, project, ProductType::Logs, 5.0).await?;
    let line = json!({
        "projectId": project.to_string(),
        "primaryEntityId": Uuid::new_v4().to_string(),
        "primaryEntityType": "OpenTelemetry",
        "time": yesterday_at_noon().format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "body": "hi",
        "retentionDate": "2099-01-01 00:00:00",
    });
    ch.insert_json_each_row_bytes("LogItemV3", format!("{line}\n").as_bytes())
        .await?;

    assert_eq!(server.run(Utc::now()).await?, 0);
    assert!(server.mock.calls().is_empty(), "{:?}", server.mock.calls());
    let staged: Vec<(f64, bool)> = sqlx::query_as(
        r#"SELECT "totalCostInUSD"::float8, "isReportedToBillingProvider"
           FROM "TelemetryUsageBilling" WHERE "projectId" = $1 AND day = $2"#,
    )
    .bind(project)
    .bind(usage_day_string(yesterday_at_noon().date_naive()))
    .fetch_all(&pool)
    .await?;
    assert!(
        matches!(staged[..], [(cost, false)] if cost > 0.0),
        "{staged:?}"
    );
    assert_eq!(claim(&pool, owed).await?, (false, None));
    Ok(())
}

/// Nobody opens a recording below the Growth plan, so a project there pays for none, with a card
/// or bought through a marketplace: what is left to charge from before it came to its plan is
/// waived, and a day counted there is never charged, on whatever plan the project is by then. Its
/// other telemetry is charged as ever (#20436).
#[tokio::test]
async fn a_project_pays_for_no_recording_its_plan_does_not_show() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(clickhouse().await?);
    let server = Server::new(&pool, Some(ch.clone())).await?;
    server.mock.customer_holds("cus_low", &["pm_1"]);
    let low = insert_project(&pool, "cus_low", "price_free_m").await?;
    let high = insert_project(&pool, "cus_high", "price_growth_m").await?;
    let bought = insert_project(&pool, "cus_bought", "price_free_m").await?;
    set(&pool, bought, r#""billingMarketplace" = 'aws'"#).await?;
    for (project, customer) in [(low, "cus_low"), (high, "cus_high"), (bought, "cus_bought")] {
        server.meter(customer)?;
        owe(&pool, project, ProductType::Logs, 2.0).await?;
        owe(&pool, project, ProductType::SessionReplay, 3.0).await?;
        record(&ch, project, yesterday_at_noon(), 4.995).await?;
    }

    // What is written of telemetry: every project is told of its monitors as well.
    let telemetry_written = || {
        let mut written = server.written();
        written.retain(|(item, _)| !item.ends_with("_ActiveMonitoring"));
        written.sort();
        written
    };
    let today = this_morning();
    server.run(today).await?;
    let (logs, replays) = (ProductType::Logs, ProductType::SessionReplay);
    let paid = [(logs, 200), (replays, 800)];
    assert_eq!(
        telemetry_written(),
        [
            usage_of("cus_high", &paid),
            usage_of("cus_low", &[(logs, 200)])
        ]
        .concat()
    );
    // The usage pages say what was sent, at no cost.
    let kept: Vec<(Uuid, bool, bool, bool)> = sqlx::query_as(
        r#"SELECT "projectId", "dataIngestedInGB" > 0, "totalCostInUSD" > 0,
                  "isReportedToBillingProvider"
           FROM "TelemetryUsageBilling" WHERE "productType" = 'Session Replay'"#,
    )
    .fetch_all(&pool)
    .await?;
    for project in [low, bought] {
        let of_project = kept.iter().filter(|(id, ..)| *id == project);
        let of_project: Vec<_> = of_project
            .map(|(_, sent, cost, told)| (*sent, *cost, *told))
            .collect();
        assert_eq!(of_project, [(true, false, false); 2]);
    }

    // On the Growth plan it pays for what is recorded from then on.
    set(&pool, low, r#""paymentProviderPlanId" = 'price_growth_y'"#).await?;
    server.run(today + Duration::days(1)).await?;
    assert_eq!(telemetry_written(), []);
    record(&ch, low, today + Duration::days(1), 4.995).await?;
    server.run(today + Duration::days(2)).await?;
    assert_eq!(telemetry_written(), usage_of("cus_low", &[(replays, 500)]));
    Ok(())
}

/// While Stripe cannot say whether a project may be charged, none of its usage is charged, nor
/// waived: it waits for the next pass, and keeps no other project waiting
/// (`MeteredReportAuthorization`).
#[tokio::test]
async fn a_project_whose_payment_setup_cannot_be_read_waits_for_the_next_pass() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let customers = [
        ("cus_unread", "price_free_m"),
        ("cus_read", "price_growth_m"),
    ];
    for (customer, plan) in customers {
        let project = insert_project(&pool, customer, plan).await?;
        server.meter(customer)?;
        owe(&pool, project, ProductType::Logs, 2.0).await?;
    }
    let card = json!([{ "id": "pm_1", "card": { "last4": "4242" } }]);
    server.mock.on(
        "GET /payment_methods",
        vec![
            refusal(400, "invalid_request_error", None, "no"),
            list(card, false),
        ],
    );
    let usage = [(ProductType::Logs, 200), (ProductType::ActiveMonitoring, 0)];
    let now = Utc::now();
    assert_eq!(server.run(now).await?, 1);
    assert_eq!(server.written(), usage_of("cus_read", &usage));
    assert!(server.pass().await?.completed_at.is_some());

    assert_eq!(server.run(now + Duration::days(1)).await?, 1);
    let mut written = server.written();
    written.retain(|(item, _)| item.contains("cus_unread"));
    assert_eq!(written, usage_of("cus_unread", &usage));
    Ok(())
}

/// Has `project` pay $75 for its telemetry of the day before `now`, and names who its bills go to.
async fn spend_much(pool: &PgPool, project: Uuid, now: DateTime<Utc>) -> Result<(), sqlx::Error> {
    let bills_to = r#""financeAccountingEmail" = 'bills@pass.test'"#;
    set(pool, project, bills_to).await?;
    let yesterday = now.date_naive() - Duration::days(1);
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling"
           (_id, version, "projectId", day, "productType", "dataIngestedInGB",
            "totalCostInUSD", "isReportedToBillingProvider", "primaryEntityId", "createdAt")
           VALUES ($1, 1, $2, $3, 'Logs', 750, 75, true, $1, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(usage_day_string(yesterday))
    .bind(start_of_day(yesterday))
    .execute(pool)
    .await?;
    Ok(())
}

/// The note, under Node's name, of the alert that `project` passed $50 by what it spent on the day
/// before `now`.
fn milestone_note(project: Uuid, now: DateTime<Utc>) -> String {
    let month = (now - Duration::days(1)).format("%Y-%m");
    format!("Billing.TelemetrySpendAlert-milestone:{project}:{month}:50")
}

/// The email that a project called `name` passed $50 by what it spent on the day before `now`, to
/// the address `spend_much` names.
fn passed_fifty(name: &str, now: DateTime<Utc>) -> Vec<(String, String)> {
    let month = match (now - Duration::days(1)).month() == now.month() {
        true => "this month",
        false => "last month",
    };
    let subject = format!("[Telemetry Spend Alert] {name} crossed $50 {month}");
    vec![("bills@pass.test".to_string(), subject)]
}

/// Who is told that a project's telemetry costs much is read once the project is reported. When
/// that fails nobody is told, its report stands, and it is not noted that they were: a later
/// report tells them.
#[tokio::test]
async fn an_alert_with_nobody_to_send_it_to_undoes_no_report() -> TestResult {
    ou_testkit::trace_everything();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let now = Utc::now();
    let project = insert_project(&pool, "cus_spender", "price_growth_m").await?;
    server.meter("cus_spender")?;
    spend_much(&pool, project, now).await?;
    let logs = owe(&pool, project, ProductType::Logs, 2.0).await?;
    sqlx::query(r#"ALTER TABLE "TeamPermission" RENAME TO "NotNow""#)
        .execute(&pool)
        .await?;
    assert_eq!(server.run(now).await?, 1);
    assert!(claim(&pool, logs).await?.0);
    assert!(server.pass().await?.completed_at.is_some());
    let note = server.cache.get(&milestone_note(project, now)).await?;
    assert_eq!(note, None);
    sqlx::query(r#"ALTER TABLE "NotNow" RENAME TO "TeamPermission""#)
        .execute(&pool)
        .await?;
    assert!(server.owed.emails().await?.is_empty());
    let (store, cache) = (&server.store, server.cache.as_ref());
    let alerts = store.owe_telemetry_spend_alerts(project, cache, now);
    assert_eq!(alerts.await?, 1);
    let told = passed_fifty("cus_spender", now);
    assert_eq!(server.owed.emails().await?, told);
    Ok(())
}

/// The owners of a project are told that its telemetry costs more than they may expect only when
/// it was reported: not when each of its products failed, nor when it may not be charged.
#[tokio::test]
async fn nobody_is_alerted_to_usage_that_was_not_reported() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let nowhere = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let now = Utc::now();
    let paying = insert_project(&pool, "cus_paying", "price_growth_m").await?;
    let free = insert_quiet_project(&pool, "cus_no_card").await?;
    for project in [paying, free] {
        spend_much(&pool, project, now).await?;
    }
    for (clickhouse, alerts) in [
        (Some(nowhere), Vec::new()),
        (None, passed_fifty("cus_paying", now)),
    ] {
        let server = Server::new(&pool, clickhouse).await?;
        server.meter("cus_paying")?;
        server.run(now).await?;
        assert!(server.asked_about("cus_paying") && server.asked_about("cus_no_card"));
        assert_eq!(server.owed.emails().await?, alerts);
    }
    Ok(())
}

/// Nine in the morning of a day of December 2026, after whose 31st comes the 1st of January: what
/// a project spends in a month is told by the month, so what these tests see does not depend on
/// today.
fn december(day: u32) -> DateTime<Utc> {
    let first = Utc.with_ymd_and_hms(2026, 12, 1, 9, 0, 0);
    first.single().unwrap_or_default() + Duration::days(i64::from(day) - 1)
}

/// A project that spends on session replays, which cost most: `cus_spender`, with an owner.
struct Spender {
    server: Server,
    clickhouse: ClickHouseClient,
    project: Uuid,
    /// How many emails were looked at already.
    emails_read: AtomicUsize,
}

impl Spender {
    async fn new(pool: &PgPool, clickhouse: ClickHouseClient) -> Result<Self, AnyError> {
        let server = Server::new(pool, Some(clickhouse.clone())).await?;
        let project = insert_project(pool, "cus_spender", "price_growth_m").await?;
        let columns = r#""meteredBillingStartsAt" = '2026-11-01',
            "financeAccountingEmail" = 'full@pass.test, bills@pass.test, OWNER@pass.test'"#;
        set(pool, project, columns).await?;
        insert_owners(pool, project, &["Owner@pass.test"]).await?;
        Ok(Self {
            server,
            clickhouse,
            project,
            emails_read: AtomicUsize::new(0),
        })
    }

    /// Has its visitors' replays of a day of December cost `usd`.
    async fn spend(&self, day: u32, usd: f64) -> TestResult {
        record(&self.clickhouse, self.project, december(day), usd).await
    }

    /// The emails its people have since this was last asked, oldest first, once everything that
    /// is owed was told to whom it could be.
    async fn emails(&self) -> Result<Vec<(String, String)>, AnyError> {
        self.server.owed.run().await?;
        let emails = self.server.owed.server.taken();
        let read = self.emails_read.swap(emails.len(), Ordering::Relaxed);
        Ok(emails.into_iter().skip(read).collect())
    }

    /// The subjects its people are emailed by the report of a morning, counted as `december`
    /// does: each to the owner, and to whom its bills go.
    async fn told_on(&self, morning: u32) -> Result<Vec<String>, AnyError> {
        self.server.meter("cus_spender")?;
        self.server.run(december(morning)).await?;
        let emails = self.emails().await?;
        let subjects_of = |address: &str| -> Vec<String> {
            let to_them = emails.iter().filter(|(to, _)| to == address);
            to_them.map(|(_, subject)| subject.clone()).collect()
        };
        let subjects = subjects_of("owner@pass.test");
        assert_eq!(subjects_of("bills@pass.test"), subjects);
        assert_eq!(emails.len(), 2 * subjects.len(), "{emails:?}");
        Ok(subjects)
    }
}

/// The people of a project are told once a month of each amount its telemetry passes (#17387), as
/// the daily report stored what it costs: its owners, and whom its bills go to. An address that
/// takes no email keeps nobody else from being told. It has the email once it takes one (#18836):
/// of the highest amount passed by then, and none of the others.
#[tokio::test]
async fn a_projects_people_are_told_of_each_amount_once() -> TestResult {
    ou_testkit::trace_everything();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(clickhouse().await?);
    let spender = Spender::new(&pool, clickhouse).await?;
    let passed = |usd: &str| {
        vec![format!(
            "[Telemetry Spend Alert] cus_spender crossed ${usd} this month"
        )]
    };
    spender.spend(8, 30.0).await?;
    assert!(spender.told_on(9).await?.is_empty());
    spender.spend(9, 30.0).await?;
    assert_eq!(spender.told_on(10).await?, passed("50"));
    assert!(spender.told_on(11).await?.is_empty());
    spender.spend(11, 150.0).await?;
    assert_eq!(spender.told_on(12).await?, passed("200"));
    assert!(spender.told_on(13).await?.is_empty());
    spender.server.owed.server.take_every_address();
    let subjects = passed("200").into_iter();
    let told: Vec<_> = subjects
        .map(|subject| ("full@pass.test".to_string(), subject))
        .collect();
    assert_eq!(spender.emails().await?, told);
    assert!(spender.told_on(14).await?.is_empty());
    Ok(())
}

/// They are told of a day that costs more than three times what the week before it did on average,
/// once. A day that passes an amount as well is told as the amount, in one email.
#[tokio::test]
async fn a_projects_people_are_told_of_a_day_that_costs_far_more() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(clickhouse().await?);
    let spender = Spender::new(&pool, clickhouse).await?;
    for day in 2..9 {
        spender.spend(day, 3.0).await?;
    }
    assert!(spender.told_on(9).await?.is_empty());
    spender.spend(9, 12.0).await?;
    let sudden = |usd: &str| {
        vec![format!(
            "[Telemetry Spend Spike] cus_spender daily telemetry spend reached ${usd}"
        )]
    };
    assert_eq!(spender.told_on(10).await?, sudden("12.00"));
    assert!(spender.told_on(11).await?.is_empty());

    spender.spend(11, 60.0).await?;
    let passed = "[Telemetry Spend Alert] cus_spender crossed $50 this month";
    assert_eq!(spender.told_on(12).await?, [passed]);
    assert!(spender.told_on(13).await?.is_empty());

    // That amount is told: the next sudden day is told as one, while no other is passed.
    spender.spend(13, 90.0).await?;
    assert_eq!(spender.told_on(14).await?, sudden("90.00"));
    Ok(())
}

/// The last day of a month is reported once the month is over, and a project's people are told of
/// it all the same (#17595): of a sudden day, and of the amount it passed, in the name of its
/// month. They are told by the first report that goes back to it, and not again; what the new
/// month costs is told as that month's.
#[tokio::test]
async fn the_last_day_of_a_month_is_told_of_in_the_next() -> TestResult {
    let sudden = "[Telemetry Spend Spike] cus_spender daily telemetry spend reached $12.00";
    let passed = "[Telemetry Spend Alert] cus_spender crossed $50 last month";
    // The report of the 1st of January, and one of the 2nd, as if the 1st had none.
    for (usd, first_report, told) in [(12.0, 32, sudden), (60.0, 33, passed)] {
        let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (_ch_db, clickhouse) = ou_testkit::or_skip!(clickhouse().await?);
        let spender = Spender::new(&pool, clickhouse).await?;
        for day in 26..31 {
            spender.spend(day, 3.0).await?;
        }
        assert!(spender.told_on(31).await?.is_empty());
        spender.spend(31, usd).await?;
        assert_eq!(spender.told_on(first_report).await?, [told]);
        let page = spender.server.owed.server.bodies().pop();
        let page = page.unwrap_or_default();
        assert!(page.contains("2026-12"), "{page}");
        for morning in first_report + 1..36 {
            assert!(spender.told_on(morning).await?.is_empty(), "{morning}");
        }
        spender.spend(35, 90.0).await?;
        let of_january = "[Telemetry Spend Alert] cus_spender crossed $50 this month";
        assert_eq!(spender.told_on(36).await?, [of_january]);
    }
    Ok(())
}

/// The email says what the month cost and its latest day, and which product and which sources cost
/// most: a source by its name, and what belongs to none or is gone by what it is.
#[tokio::test]
async fn an_alert_says_what_the_spend_was_made_of() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = insert_project(&pool, "cus_spender", "price_growth_m").await?;
    let columns = r#"name = 'Acme {{Cloud}}', "financeAccountingEmail" = 'bills@pass.test'"#;
    set(&pool, project, columns).await?;
    let (checkout, gone, small) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let usage = [
        ("11-30", "Logs", small, "Host", 9000.0, 900.0),
        ("12-02", "Logs", checkout, "OpenTelemetry", 750.0, 75.0),
        ("12-03", "Logs", checkout, "", 450.5, 45.25),
        ("12-03", "Traces", project, "Unknown", 60.25, 6.02),
        ("12-03", "Metrics", gone, "KubernetesCluster", 20.0, 2.0),
        ("12-03", "Logs", small, "Host", 5.0, 0.5),
    ];
    let usage = usage.map(|(day, product, source, kind, gb, usd)| {
        format!("(1, '{project}', '{day}', '{product}', {gb}, {usd}, true, '{source}', '{kind}', '2026-{day}T00:00:00Z')")
    });
    let made = format!(
        r#"INSERT INTO "Service" (_id, version, "projectId", name, slug)
           VALUES ('{checkout}', 1, '{project}', 'checkout', 'checkout');
           INSERT INTO "TelemetryUsageBilling"
               (version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD",
                "isReportedToBillingProvider", "primaryEntityId", "primaryEntityType", "createdAt")
           VALUES {}"#,
        usage.join(", ")
    );
    execute(&pool, made).await?;
    let store = PgBillingStore::new(pool.clone());
    let (owed, cache) = (owed_mail(&pool), LocalCacheBackend::new(4));
    let now = december(8);
    let alerts = store.owe_telemetry_spend_alerts(project, &cache, now);
    assert_eq!(alerts.await?, 1);
    let told = passed_fifty("Acme {{Cloud}}", now);
    assert_eq!(owed.emails().await?, told);
    let page = owed.server.bodies().concat();
    for text in [
        "Telemetry spend crossed $50 this month",
        "metered telemetry spend for 2026-12 has reached $128.77, crossing the $50 alert milestone.",
        "Acme {{Cloud}}",
        "$53.77 (2026-12-03 UTC)",
        "Logs: 1,205.5 GB ($120.75)",
        "checkout (Service): 1,200.5 GB ($120.25) · Unknown Service: 60.25 GB ($6.02) · Kubernetes Cluster: 20.00 GB ($2.00)",
        &format!("https://oneuptime.test/dashboard/{project}/settings/usage-history"),
        &format!("https://oneuptime.test/dashboard/{project}/settings/billing"),
    ] {
        assert!(page.contains(text), "{text} is not in {page}");
    }
    Ok(())
}

/// What Node told of a month is not told again by the server that takes over from it.
#[tokio::test]
async fn what_node_told_of_a_month_is_not_told_again() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let now = Utc::now();
    let told = insert_project(&pool, "cus_told", "price_growth_m").await?;
    let untold = insert_project(&pool, "cus_untold", "price_growth_m").await?;
    for project in [told, untold] {
        spend_much(&pool, project, now).await?;
    }
    let (note, a_day) = (
        milestone_note(told, now),
        std::time::Duration::from_secs(86_400),
    );
    let at = "2026-12-05T08:12:31.604Z".to_string();
    server.cache.set(&note, at, a_day).await?;
    server.run(now).await?;
    let told = passed_fifty("cus_untold", now);
    assert_eq!(server.owed.emails().await?, told);
    Ok(())
}

/// Of the servers that report at the same moment one owes a project's people an alert, and they
/// are told once. While Valkey cannot say whether a server that runs Node told them, none does.
#[tokio::test]
async fn servers_tell_a_projects_people_once_and_only_when_valkey_answers() -> TestResult {
    ou_testkit::trace_everything();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let valkey = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?);
    let valkey = ValkeyCacheBackend::connect(&valkey).await?;
    // It knows no command that reads or writes: it answers every one with an error.
    let refusing = fake_valkey::start(8, fake_valkey::Info::Answered, fake_valkey::Later::Full);
    let refusing = ValkeyCacheBackend::connect(&refusing.await?).await?;
    let now = Utc::now();
    let project = insert_project(&pool, "cus_spender", "price_growth_m").await?;
    spend_much(&pool, project, now).await?;
    let store = PgBillingStore::new(pool.clone());
    let owed = owed_mail(&pool);
    for (cache, alerts, emails) in [(&refusing, 0, 0), (&valkey, 1, 1), (&valkey, 0, 1)] {
        let servers = (0..8).map(|_| store.owe_telemetry_spend_alerts(project, cache, now));
        let owes: u64 = try_join_all(servers).await?.into_iter().sum();
        assert_eq!((owes, owed.emails().await?.len()), (alerts, emails));
    }
    Ok(())
}

/// Valkey does not keep that a project's people were told, which a server that runs Node may tell
/// them again for. They are told all the same, and this server tells them once.
#[tokio::test]
async fn people_are_told_once_also_where_valkey_keeps_nothing() -> TestResult {
    ou_testkit::trace_everything();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project = insert_project(&pool, "cus_unkept", "price_growth_m").await?;
    spend_much(&pool, project, now).await?;
    let store = PgBillingStore::new(pool.clone());
    let (owed, cache) = (owed_mail(&pool), BrokenCache::default());
    for told in [1, 0] {
        let alerts = store.owe_telemetry_spend_alerts(project, &cache, now);
        assert_eq!(alerts.await?, told);
        assert_eq!(owed.emails().await?, passed_fifty("cus_unkept", now));
    }
    Ok(())
}

/// Two owners whose addresses are the same but for a capital have one mailbox, which gets one
/// email.
#[tokio::test]
async fn owners_with_one_mailbox_get_one_email() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project = insert_project(&pool, "cus_shared", "price_growth_m").await?;
    insert_owners(&pool, project, &["Ada@pass.test", "ada@pass.test"]).await?;
    spend_much(&pool, project, now).await?;
    let store = PgBillingStore::new(pool.clone());
    let (owed, cache) = (owed_mail(&pool), LocalCacheBackend::new(4));
    let alerts = store.owe_telemetry_spend_alerts(project, &cache, now);
    assert_eq!(alerts.await?, 1);
    let emails = owed.emails().await?;
    let told: Vec<&str> = emails.iter().map(|(to, _)| to.as_str()).collect();
    assert_eq!(told, ["ada@pass.test", "bills@pass.test"]);
    Ok(())
}

/// Where a project names nobody who could be told, or is gone, it is not noted that they were.
/// Nobody is told of a project that is gone by the time they would be.
#[tokio::test]
async fn an_alert_waits_for_somebody_to_tell() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = Utc::now();
    let project = insert_project(&pool, "cus_alone", "price_growth_m").await?;
    spend_much(&pool, project, now).await?;
    let store = PgBillingStore::new(pool.clone());
    let (owed, cache) = (owed_mail(&pool), LocalCacheBackend::new(4));
    for (columns, told) in [
        (r#""financeAccountingEmail" = NULL"#, 0),
        (
            r#""financeAccountingEmail" = 'bills@pass.test', "deletedAt" = NOW()"#,
            0,
        ),
        (r#""deletedAt" = NULL"#, 1),
    ] {
        set(&pool, project, columns).await?;
        let alerts = store.owe_telemetry_spend_alerts(project, &cache, now);
        assert_eq!(alerts.await?, told, "{columns}");
    }
    set(&pool, project, r#""deletedAt" = NOW()"#).await?;
    assert!(owed.emails().await?.is_empty());
    Ok(())
}

/// How many active monitors a project has, and what Stripe was last told of.
async fn monitor_counts(
    pool: &PgPool,
    project: Uuid,
) -> Result<(Option<i32>, Option<i32>), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "currentActiveMonitorsCount", "paymentProviderActiveMonitorsCount"
           FROM "Project" WHERE _id = $1"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await
}

/// Stripe is told how many active monitors a project has only while it may be charged for them
/// (`ActiveMonitoringMeteredPlan`, #12607): a Free project's cost nothing, not even a request.
/// A count Stripe still holds of one that may not be - from the plan it left, the card it
/// removed or the subscription it no longer has - is taken back, once.
#[tokio::test]
async fn a_free_projects_monitors_are_never_written_to_stripe() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let now = Utc::now();
    let report = |project| {
        let (billing, payg) = (&server.billing, &server.payg);
        let store = &server.store;
        store.report_active_monitor_usage_with_provider(project, billing, payg, now)
    };
    let monitors = |project: Uuid| {
        let status = Uuid::new_v4();
        let text = format!(
            r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, "isOperationalState", priority)
               VALUES ('{status}', 1, '{project}', 'Up', 'up-{status}', '#00ff00', true, 1);
               INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               SELECT gen_random_uuid(), 1, '{project}', kind, kind || '-{project}', kind, '{status}'
               FROM unnest(ARRAY['API', 'Ping', 'Manual']) AS kind;"#
        );
        sqlx::raw_sql(sqlx::AssertSqlSafe(text)).execute(&pool)
    };
    let count =
        |customer, quantity| usage_of(customer, &[(ProductType::ActiveMonitoring, quantity)]);

    let free = insert_quiet_project(&pool, "cus_free").await?;
    monitors(free).await?;
    server.meter("cus_free")?;
    report(free).await?;
    assert!(!server.asked_about("sub_cus_free"));
    assert_eq!(monitor_counts(&pool, free).await?, (Some(2), None));
    server.mock.take_calls();
    // It was on a paid plan before.
    set(&pool, free, r#""paymentProviderActiveMonitorsCount" = 4"#).await?;
    report(free).await?;
    assert_eq!(server.written(), count("cus_free", 0));
    assert_eq!(monitor_counts(&pool, free).await?, (Some(2), Some(0)));
    report(free).await?;
    assert_eq!(server.written(), []);

    // With no subscription left there is nobody to tell.
    let moved = insert_project(&pool, "cus_moved", "price_growth_m").await?;
    set(
        &pool,
        moved,
        r#""billingMarketplace" = 'aws', "paymentProviderMeteredSubscriptionId" = NULL,
           "paymentProviderActiveMonitorsCount" = 3"#,
    )
    .await?;
    report(moved).await?;
    assert!(server.mock.take_calls().is_empty());
    assert_eq!(monitor_counts(&pool, moved).await?, (Some(0), Some(0)));

    // One that pays is billed for its monitors.
    let paying = insert_project(&pool, "cus_pays", "price_growth_m").await?;
    monitors(paying).await?;
    server.meter("cus_pays")?;
    report(paying).await?;
    assert_eq!(server.written(), count("cus_pays", 2));
    assert_eq!(monitor_counts(&pool, paying).await?, (Some(2), Some(2)));
    // Where nobody knows which plan a project is on, nobody is billed for its monitors: whether it
    // has a card is not even asked (#17389), and that a reseller sold it changes nothing.
    let unplanned = insert_project(&pool, "cus_unplanned", "").await?;
    monitors(unplanned).await?;
    let resold = insert_project(&pool, "cus_resold", "").await?;
    monitors(resold).await?;
    redeem_a_resellers_code(&pool, resold).await?;
    for project in [unplanned, resold] {
        report(project).await?;
        assert!(server.mock.take_calls().is_empty());
        assert_eq!(monitor_counts(&pool, project).await?, (Some(2), None));
    }
    // A project that is gone has nothing to be told of.
    assert_eq!(report(Uuid::new_v4()).await?, 1);
    Ok(())
}

/// Stripe was told, so the report is done, even when the count cannot be kept on the project: the
/// next report tells it once more, which charges nothing twice.
#[tokio::test]
async fn a_monitor_count_that_cannot_be_kept_was_told_all_the_same() -> TestResult {
    ou_testkit::trace_everything();
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let server = Server::new(&pool, None).await?;
    let project = insert_project(&pool, "cus_kept", "price_growth_m").await?;
    server.meter("cus_kept")?;
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_count() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'not now'; END $$;
           CREATE TRIGGER refuse_count
               BEFORE UPDATE OF "paymentProviderActiveMonitorsCount" ON "Project"
               FOR EACH ROW EXECUTE FUNCTION refuse_count();"#,
    )
    .execute(&pool)
    .await?;
    let told = server
        .store
        .report_active_monitor_usage_with_provider(
            project,
            &server.billing,
            &server.payg,
            Utc::now(),
        )
        .await?;
    assert_eq!(told, 1);
    assert_eq!(
        server.written(),
        usage_of("cus_kept", &[(ProductType::ActiveMonitoring, 0)])
    );
    assert_eq!(monitor_counts(&pool, project).await?, (Some(0), None));

    // A server without billing tells nobody, and counts nothing.
    let without_billing = BillingService::new(BillingSettings::new(false, "", ""), None);
    let told = server
        .store
        .report_active_monitor_usage_with_provider(
            project,
            &without_billing,
            &server.payg,
            Utc::now(),
        )
        .await?;
    assert_eq!(told, 0);
    Ok(())
}
