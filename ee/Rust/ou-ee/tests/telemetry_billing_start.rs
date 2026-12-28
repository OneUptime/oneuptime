//! `MeteredPlan:ReportTelemetryMeteredPlan` stages a project's telemetry usage itself, as Node's
//! did where billing is on (#14517): the days of the past week from the one its telemetry
//! starts to be billed on, each at its price, then charges them; what was counted before that
//! day is waived. The start is the first whole UTC day after the project's first authorized
//! billing pass, stamped on its Stripe customer and kept on the project.

#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use ou_billing::{
    BillingProvider, BillingService, BillingSettings, ProductType, SubscriptionPlans,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_ee::billing::StripeBillingProvider;
use ou_ee::license::{LicenseProvider, TrustedLicenseKeyRing};
use ou_ee::pg_billing::{
    PaygVerdict, PgBillingStore, PgPayAsYouGoService, PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
};
use ou_ee::pg_governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::pg_license::PgLicenseStore;
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_telemetry_jobs::telemetry_usage::staging::usage_day_string;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use stripe::{reply, MockStripe};
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const REPORT_JOB: &str = "MeteredPlan:ReportTelemetryMeteredPlan";
const START_METADATA: &str = "oneuptime_pay_as_you_go_started_at";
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

/// A project on the Growth plan, whose first authorized billing pass was at `started`.
async fn insert_project(
    pool: &PgPool,
    customer: &str,
    started: Option<DateTime<Utc>>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "paymentProviderCustomerId", "paymentProviderPlanId",
            "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
            "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
            "meteredBillingStartsAt")
           VALUES ($1, 1, $2, $3, $2, 'price_growth_m', 'sub_' || $2, 'sub_' || $2 || '_metered',
                   'active', 'active', $4)"#,
    )
    .bind(id)
    .bind(customer)
    .bind(format!("slug-{}", id.simple()))
    .bind(started)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn stripe_on(mock: &MockStripe) -> Result<Arc<dyn BillingProvider>, AnyError> {
    let base = mock.serve().await?;
    Ok(Arc::new(
        StripeBillingProvider::new("sk_test_start", Some(base))?.with_retry_scale_ms(1),
    ))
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

/// Runs the report as the Enterprise worker runs it.
async fn report(
    pool: &PgPool,
    stripe: Arc<dyn BillingProvider>,
    ch: ClickHouseClient,
) -> Result<JobExecutionResult, AnyError> {
    let license = Arc::new(LicenseProvider::new(
        Arc::new(PgLicenseStore::new(pool.clone())),
        TrustedLicenseKeyRing::default(),
    ));
    let mut env: Vec<(&str, &str)> = vec![
        ("BILLING_ENABLED", "true"),
        ("BILLING_PRIVATE_KEY", "sk_test_start"),
    ];
    env.extend(PLANS);
    let ctx = EnterpriseJobContext::new(
        pool.clone(),
        None,
        EnvSource::from_pairs(env),
        Arc::clone(&license),
        Arc::new(SessionLengthProvider::new(Arc::new(
            PgSessionLengthStore::new(pool.clone()),
        ))),
        Arc::new(PgAuditLogRecorder::new(
            pool.clone(),
            ch.clone(),
            license,
            false,
        )),
        Arc::new(PgGovernanceStore::new(pool.clone(), ch.clone(), None)),
        Some(stripe),
    )
    .with_clickhouse(ch);
    let spec = enterprise_job_catalog()
        .iter()
        .find(|spec| spec.name == REPORT_JOB)
        .ok_or("the catalog has the report")?;
    let run = WorkerJobContext::new(REPORT_JOB, spec.queue, json!({}), JobDeadline::none());
    Ok(EnterpriseJobExecutor::new(Arc::new(ctx))
        .execute(spec, &run)
        .await?)
}

/// A project's usage rows: its day, its cost and whether it was charged, oldest first.
async fn usage(pool: &PgPool, project: Uuid) -> Result<Vec<(String, f64, bool)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT day, "totalCostInUSD"::float8, "isReportedToBillingProvider"
           FROM "TelemetryUsageBilling" WHERE "projectId" = $1 ORDER BY "createdAt", "productType""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await
}

fn midnight(at: DateTime<Utc>) -> DateTime<Utc> {
    at.date_naive().and_time(NaiveTime::MIN).and_utc()
}

#[tokio::test]
async fn each_day_is_staged_and_charged_from_the_one_billing_starts_on() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(clickhouse().await?);
    let mock = MockStripe::default();
    let stripe = stripe_on(&mock).await?;

    // Its first authorized pass was in the middle of the day three days ago: that day is
    // forgiven, and the two whole days since are billed.
    let today = midnight(Utc::now());
    let project = insert_project(
        &pool,
        "cus_start",
        Some(today - Duration::days(3) + Duration::hours(13)),
    )
    .await?;
    // Kept long enough that a log line costs more than a dollar.
    let service = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" (_id, version, "projectId", name, slug, "retainTelemetryDataForDays")
           VALUES ($1, 1, $2, 'checkout', 'checkout', 2000000000)"#,
    )
    .bind(service)
    .bind(project)
    .execute(&pool)
    .await?;
    let mut lines = Vec::new();
    for days_ago in 1..=5 {
        let at = today - Duration::days(days_ago) + Duration::hours(9);
        let row = json!({
            "projectId": project.to_string(),
            "primaryEntityId": service.to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "body": "x".repeat(2_000),
            "retentionDate": "2099-01-01 00:00:00",
        });
        lines.extend_from_slice(row.to_string().as_bytes());
        lines.push(b'\n');
    }
    ch.insert_json_each_row_bytes("LogItemV3", &lines).await?;
    // Counted before billing starts, and not charged yet: waived.
    let old_day = today - Duration::days(5);
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling"
           (_id, version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD",
            "isReportedToBillingProvider", "primaryEntityId", "createdAt")
           VALUES ($1, 1, $2, $3, 'Logs', 40, 4.00, false, $4, $5)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(usage_day_string(old_day.date_naive()))
    .bind(service)
    .bind(old_day)
    .execute(&pool)
    .await?;

    let logs_price = BillingService::new(BillingSettings::new(true, "sk_test_start", ""), None)
        .metered_plan_price_id(ProductType::Logs)?;
    mock.on(
        "GET /subscriptions/sub_cus_start_metered",
        vec![reply(
            200,
            json!({
                "id": "sub_cus_start_metered",
                "customer": "cus_start",
                "status": "active",
                "items": { "data": [{ "id": "si_logs", "price": { "id": logs_price } }] }
            }),
        )],
    );
    mock.on(
        "POST /subscription_items/si_logs/usage_records",
        vec![reply(200, json!({ "id": "ur_1" }))],
    );
    let ran = report(&pool, stripe, ch).await?;
    assert_eq!(ran.records_processed, 2, "{}", ran.summary);

    let rows = usage(&pool, project).await?;
    let day = |days_ago| usage_day_string((today - Duration::days(days_ago)).date_naive());
    let seen: Vec<(&str, bool)> = rows
        .iter()
        .map(|(day, _, charged)| (day.as_str(), *charged))
        .collect();
    assert_eq!(
        seen,
        [
            (day(5).as_str(), false),
            (day(2).as_str(), true),
            (day(1).as_str(), true)
        ],
        "{rows:?}"
    );
    assert_eq!(rows[0].1, 0.0, "what is before the start is waived");
    let cents = ((rows[1].1 + rows[2].1) * 100.0).ceil();
    let sent = mock
        .calls()
        .into_iter()
        .find(|call| call.route() == "POST /subscription_items/si_logs/usage_records")
        .ok_or("the usage is sent to Stripe")?;
    assert!(
        sent.form()
            .contains(&("quantity".to_string(), format!("{cents}"))),
        "{cents}: {:?}",
        sent.form()
    );
    Ok(())
}

#[tokio::test]
async fn nothing_is_charged_while_the_start_or_a_day_cannot_be_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mock = MockStripe::default();
    let stripe = stripe_on(&mock).await?;
    let project = insert_project(&pool, "cus_gone", None).await?;
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling"
           (_id, version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD",
            "isReportedToBillingProvider", "primaryEntityId")
           VALUES ($1, 1, $2, 'Jan 01, 2026', 'Logs', 40, 4.00, false, $1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(&pool)
    .await?;
    mock.on(
        "GET /customers/cus_gone",
        vec![reply(200, json!({ "id": "cus_gone", "deleted": true }))],
    );
    // No ClickHouse answers here, so no day can be staged either.
    let nowhere = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let ran = report(&pool, Arc::clone(&stripe), nowhere.clone()).await?;
    assert_eq!(ran.records_processed, 0);
    assert_eq!(
        usage(&pool, project).await?,
        [("Jan 01, 2026".to_string(), 4.0, false)],
        "it waits, unwaived and uncharged"
    );

    // With the start known, a day that cannot be staged keeps none of the others from it.
    sqlx::query(r#"UPDATE "Project" SET "meteredBillingStartsAt" = $2 WHERE _id = $1"#)
        .bind(project)
        .bind(Utc::now() - Duration::days(30))
        .execute(&pool)
        .await?;
    let logs_price = BillingService::new(BillingSettings::new(true, "sk_test_start", ""), None)
        .metered_plan_price_id(ProductType::Logs)?;
    mock.on(
        "GET /subscriptions/sub_cus_gone_metered",
        vec![reply(
            200,
            json!({
                "id": "sub_cus_gone_metered",
                "customer": "cus_gone",
                "status": "active",
                "items": { "data": [{ "id": "si_logs", "price": { "id": logs_price } }] }
            }),
        )],
    );
    report(&pool, stripe, nowhere).await?;
    assert_eq!(
        usage(&pool, project).await?,
        [("Jan 01, 2026".to_string(), 4.0, true)]
    );
    Ok(())
}

#[tokio::test]
async fn nothing_is_charged_while_older_usage_cannot_be_waived() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mock = MockStripe::default();
    let stripe = stripe_on(&mock).await?;
    let started = Utc::now() - Duration::days(3);
    let project = insert_project(&pool, "cus_stuck", Some(started)).await?;
    for (day, counted) in [
        ("Jan 01, 2026", started - Duration::days(2)),
        ("Jan 02, 2026", Utc::now()),
    ] {
        sqlx::query(
            r#"INSERT INTO "TelemetryUsageBilling"
               (_id, version, "projectId", day, "productType", "dataIngestedInGB",
                "totalCostInUSD", "isReportedToBillingProvider", "primaryEntityId", "createdAt")
               VALUES ($1, 1, $2, $3, 'Logs', 40, 4.00, false, $1, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(day)
        .bind(counted)
        .execute(&pool)
        .await?;
    }
    sqlx::raw_sql(
        r#"CREATE FUNCTION refuse_waiver() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               IF NEW."totalCostInUSD" = 0 THEN RAISE EXCEPTION 'not now'; END IF;
               RETURN NEW;
           END $$;
           CREATE TRIGGER refuse_waiver BEFORE UPDATE ON "TelemetryUsageBilling"
               FOR EACH ROW EXECUTE FUNCTION refuse_waiver();"#,
    )
    .execute(&pool)
    .await?;
    // Its plan is paid by card, and its usage would be charged on its logs item.
    mock.on(
        "GET /subscriptions/sub_cus_stuck",
        vec![reply(
            200,
            json!({
                "id": "sub_cus_stuck",
                "customer": "cus_stuck",
                "status": "active",
                "collection_method": "charge_automatically",
                "items": { "data": [] }
            }),
        )],
    );
    let logs_price = BillingService::new(BillingSettings::new(true, "sk_test_start", ""), None)
        .metered_plan_price_id(ProductType::Logs)?;
    let metered = json!({
        "id": "sub_cus_stuck_metered",
        "customer": "cus_stuck",
        "status": "active",
        "items": { "data": [{ "id": "si_logs", "price": { "id": logs_price } }] }
    });
    mock.on(
        "GET /subscriptions/sub_cus_stuck_metered",
        vec![reply(200, metered.clone()), reply(200, metered)],
    );

    let nowhere = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let ran = report(&pool, stripe, nowhere).await?;
    assert_eq!(ran.records_processed, 0);
    assert_eq!(
        usage(&pool, project).await?,
        [
            ("Jan 01, 2026".to_string(), 4.0, false),
            ("Jan 02, 2026".to_string(), 4.0, false)
        ]
    );
    // The same pass still sends its count of active monitors, which is no telemetry.
    let charged: Vec<String> = mock
        .calls()
        .into_iter()
        .filter(|call| call.route() == "POST /subscription_items/si_logs/usage_records")
        .map(|call| call.body)
        .collect();
    assert!(charged.is_empty(), "{charged:?}");
    Ok(())
}

#[tokio::test]
async fn the_start_is_stamped_once_and_an_agreement_has_none() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mock = MockStripe::default();
    let stripe = stripe_on(&mock).await?;
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let payg = PgPayAsYouGoService::new(store, None, SubscriptionPlans::from_env(PLANS));
    let now = Utc
        .with_ymd_and_hms(2026, 12, 14, 10, 30, 0)
        .single()
        .ok_or("a time")?;
    let next_day = Utc
        .with_ymd_and_hms(2026, 12, 15, 0, 0, 0)
        .single()
        .ok_or("a time")?;

    // The first pass stamps the customer, and the project keeps it.
    let new_customer = insert_project(&pool, "cus_new", None).await?;
    let start = |project| payg.telemetry_billing_start(project, stripe.as_ref(), now);
    assert_eq!(start(new_customer).await?, Some(next_day));
    let stamped: Vec<(String, String)> = mock
        .take_calls()
        .iter()
        .filter(|call| call.route() == "POST /customers/cus_new")
        .flat_map(|call| call.form())
        .collect();
    assert_eq!(
        stamped,
        [(
            format!("metadata[{START_METADATA}]"),
            "2026-12-14T10:30:00.000Z".to_string()
        )]
    );
    assert_eq!(start(new_customer).await?, Some(next_day));
    let asked_again = mock
        .take_calls()
        .iter()
        .any(|call| call.path.starts_with("/customers/"));
    assert!(!asked_again, "the project keeps it");

    // One stamped before, by another installation's report or Node's, is read.
    let stamped_before = insert_project(&pool, "cus_before", None).await?;
    mock.on(
        "GET /customers/cus_before",
        vec![reply(
            200,
            json!({ "id": "cus_before", "metadata": { START_METADATA: "2026-11-30T23:59:59.000Z" } }),
        )],
    );
    assert_eq!(
        start(stamped_before).await?,
        Utc.with_ymd_and_hms(2026, 12, 1, 0, 0, 0).single()
    );

    // A plan paid by invoice bills all its usage already, as its contract says.
    let by_invoice = insert_project(&pool, "cus_invoice", None).await?;
    mock.on(
        "GET /subscriptions/sub_cus_invoice",
        vec![reply(
            200,
            json!({
                "id": "sub_cus_invoice",
                "customer": "cus_invoice",
                "status": "active",
                "collection_method": "send_invoice",
                "items": { "data": [] }
            }),
        )],
    );
    assert_eq!(start(by_invoice).await?, None);
    // So does a cloud marketplace's.
    let on_marketplace = insert_project(&pool, "cus_market", None).await?;
    let took_over = insert_project(&pool, "cus_took_over", Some(now - Duration::days(1))).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "billingMarketplace" = 'aws', "paymentProviderCustomerId" = NULL
           WHERE _id = ANY($1)"#,
    )
    .bind([on_marketplace, took_over])
    .execute(&pool)
    .await?;
    assert_eq!(start(on_marketplace).await?, None);
    // A purchase that took over from one that had ended does so from then on (#18285).
    assert_eq!(start(took_over).await?, Some(midnight(now)));

    // A free plan with a card has no invoice agreement: its subscription is not asked for.
    let free = insert_project(&pool, "cus_free", Some(now - Duration::days(1))).await?;
    mock.customer_holds("cus_free", &["pm_free_card"]);
    sqlx::query(r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_free_m' WHERE _id = $1"#)
        .bind(free)
        .execute(&pool)
        .await?;
    mock.take_calls();
    assert_eq!(start(free).await?, Some(midnight(now)));
    let seats_read = mock
        .take_calls()
        .iter()
        .any(|call| call.path.starts_with("/subscriptions/"));
    assert!(!seats_read);

    // A project with no customer, or that is gone, has nothing to bill.
    let no_customer = insert_project(&pool, "cus_none", None).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderCustomerId" = NULL, "paymentProviderSubscriptionId" = NULL WHERE _id = $1"#,
    )
    .bind(no_customer)
    .execute(&pool)
    .await?;
    for project in [no_customer, Uuid::new_v4()] {
        assert_eq!(
            start(project).await,
            Err(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string())
        );
    }
    Ok(())
}

#[tokio::test]
async fn unauthorized_free_project_refuses_telemetry_start_and_stale_negative_pm_heals_after_one_hour(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mock = MockStripe::default();
    let stripe = stripe_on(&mock).await?;
    let store = Arc::new(PgBillingStore::new(pool.clone()));
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
    let payg = PgPayAsYouGoService::new(
        store,
        Some(Arc::clone(&cache)),
        SubscriptionPlans::from_env(PLANS),
    );
    let now = Utc
        .with_ymd_and_hms(2026, 12, 14, 12, 0, 0)
        .single()
        .ok_or("a time")?;

    // Free-plan project with a Stripe customer ID but no payment method must not stamp Stripe.
    let free_no_card = insert_project(&pool, "cus_free_nocard", None).await?;
    sqlx::query(r#"UPDATE "Project" SET "paymentProviderPlanId" = 'price_free_m' WHERE _id = $1"#)
        .bind(free_no_card)
        .execute(&pool)
        .await?;
    mock.take_calls();
    assert_eq!(
        payg.telemetry_billing_start(free_no_card, stripe.as_ref(), now)
            .await,
        Err(PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string())
    );
    let stamped_calls: Vec<String> = mock
        .take_calls()
        .into_iter()
        .filter(|c| c.route() == "POST /customers/cus_free_nocard")
        .map(|c| c.route())
        .collect();
    assert!(stamped_calls.is_empty(), "{stamped_calls:?}");
    let stored_start: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "meteredBillingStartsAt" FROM "Project" WHERE _id = $1"#)
            .bind(free_no_card)
            .fetch_one(&pool)
            .await?;
    assert!(stored_start.is_none());

    // Negative payment-method cache is trusted for at most 1 hour, not 24 hours; once Stripe
    // reports a card after >1h, the flip updates Postgres and invalidates cached denials.
    let two_hours_ago = now - Duration::hours(2);
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderHasPaymentMethod" = false,
               "paymentProviderPaymentMethodReadAt" = $2
           WHERE _id = $1"#,
    )
    .bind(free_no_card)
    .bind(two_hours_ago)
    .execute(&pool)
    .await?;
    // Seed a stale cached denial at the current generation before the card is added.
    let gen_key = format!("billing-admission-{free_no_card}-generation");
    let gen_before: u64 = cache
        .get(&gen_key)
        .await?
        .as_deref()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let verdict_key = format!("billing-admission-{free_no_card}");
    cache
        .set(
            &verdict_key,
            format!("none|{gen_before}"),
            std::time::Duration::from_secs(300),
        )
        .await?;
    mock.customer_holds("cus_free_nocard", &["pm_added_later"]);

    // Bypass cache (`use_cache = false`, as user-facing check does) or expire past 1h (`use_cache = true`
    // after deleting the Valkey key): verify both 1h expiry AND invalidation on flip.
    cache.delete(&verdict_key).await?;
    let verdict = payg
        .evaluate_verdict(free_no_card, true, Some(stripe.as_ref()), true, now)
        .await?;
    assert_eq!(verdict, PaygVerdict::PaymentMethod);

    // Generation must have bumped because paymentProviderHasPaymentMethod flipped false -> true.
    let gen_after: u64 = cache
        .get(&gen_key)
        .await?
        .as_deref()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    assert_eq!(gen_after, gen_before + 1);
    Ok(())
}
