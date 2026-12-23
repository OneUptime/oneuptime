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
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_ee::billing::StripeBillingProvider;
use ou_ee::license::{LicenseProvider, TrustedLicenseKeyRing};
use ou_ee::pg_billing::{
    PgBillingStore, PgPayAsYouGoService, PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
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
const TELEMETRY_TABLES: [&str; 8] = [
    "LogItemV3",
    "SpanItemV3",
    "MetricItemV3",
    "ExceptionItemV3",
    "ProfileItemV3",
    "ProfileSampleItemV3",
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
    sqlx::query(r#"UPDATE "Project" SET "billingMarketplace" = 'aws' WHERE _id = $1"#)
        .bind(on_marketplace)
        .execute(&pool)
        .await?;
    assert_eq!(start(on_marketplace).await?, None);

    // A free plan with a card has no invoice agreement: its subscription is not asked for.
    let free = insert_project(&pool, "cus_free", Some(now - Duration::days(1))).await?;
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

/// A5-T5-08 (#16867):
/// 1. `report_unreported_telemetry_usage` sums only the actually claimed rows with `ceil()`
///    (and releases claims when claimed rows drop below `$1.00`).
/// 2. `report_active_monitor_usage_with_provider` skips zero-quantity Stripe writes when held
///    active monitors are `NULL` or `<= 0`, withdraws held counts once, and clears held counts
///    without Stripe calls on marketplace projects.
/// 3. `run_metered_report_pass` filters projects via `MeteredReportVisits` (skipping Free
///    projects with no payment method and no recent telemetry, finding projects via ClickHouse
///    fallback) and invokes `authorize_usage_now` only ONCE per visited project.
#[tokio::test]
async fn a5_t5_08_claimed_row_ceil_zero_quantity_skip_and_metered_report_visits() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(clickhouse().await?);
    let mock = MockStripe::default();
    let stripe = stripe_on(&mock).await?;
    let today = midnight(Utc::now());
    let now = Utc::now();
    let plans = SubscriptionPlans::from_env(PLANS);
    let billing_service = BillingService::new(
        BillingSettings::new(true, "sk_test_a5t508", ""),
        Some(Arc::clone(&stripe)),
    );
    let logs_price = billing_service.metered_plan_price_id(ProductType::Logs)?;
    let mon_price = billing_service.metered_plan_price_id(ProductType::ActiveMonitoring)?;
    let store = Arc::new(PgBillingStore::new(pool.clone()).with_clickhouse(Some(ch.clone())));
    let payg = PgPayAsYouGoService::new(Arc::clone(&store), None, plans);
    let semaphore = ou_cache::redis_semaphore::Semaphore::in_process();

    // --- Part 1: Partial claim + ceil() + < $1.00 claim release ---
    let proj_claim = insert_project(&pool, "cus_claim", Some(today - Duration::days(30))).await?;
    let skip_big = Uuid::new_v4();
    let keep_ceil = Uuid::new_v4();
    let skip_med = Uuid::new_v4();
    let keep_small = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling"
           (_id, version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD",
            "isReportedToBillingProvider", "primaryEntityId")
           VALUES ($1, 1, $5, 'Jan 01, 2026', 'Logs', 20, 2.00, false, $1),
                  ($2, 1, $5, 'Jan 02, 2026', 'Logs', 10, 1.001, false, $2),
                  ($3, 1, $5, 'Jan 01, 2026', 'Traces', 8, 0.80, false, $3),
                  ($4, 1, $5, 'Jan 02, 2026', 'Traces', 5, 0.50, false, $4)"#,
    )
    .bind(skip_big)
    .bind(keep_ceil)
    .bind(skip_med)
    .bind(keep_small)
    .bind(proj_claim)
    .execute(&pool)
    .await?;

    // Simulate a concurrent worker having claimed the 'Jan 01, 2026' rows (`skip_big` and
    // `skip_med`) between SELECT & UPDATE.
    sqlx::raw_sql(
        r#"CREATE FUNCTION skip_concurrent_claims() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               IF OLD.day = 'Jan 01, 2026' AND NEW."isReportedToBillingProvider" = true THEN
                   RETURN NULL;
               END IF;
               RETURN NEW;
           END $$;
           CREATE TRIGGER skip_concurrent_claims BEFORE UPDATE ON "TelemetryUsageBilling"
               FOR EACH ROW EXECUTE FUNCTION skip_concurrent_claims();"#,
    )
    .execute(&pool)
    .await?;

    let metered_sub_reply = || {
        reply(
            200,
            json!({
                "id": "sub_cus_claim_metered",
                "customer": "cus_claim",
                "status": "active",
                "items": { "data": [
                    { "id": "si_logs", "price": { "id": logs_price } },
                    { "id": "si_mon", "price": { "id": mon_price } }
                ] }
            }),
        )
    };
    mock.on(
        "GET /subscriptions/sub_cus_claim_metered",
        vec![metered_sub_reply(), metered_sub_reply()],
    );
    mock.on(
        "POST /subscription_items/si_logs/usage_records",
        vec![reply(200, json!({ "id": "ur_ceil" }))],
    );
    mock.on(
        "POST /subscription_items/si_mon/usage_records",
        vec![reply(200, json!({ "id": "ur_mon" }))],
    );

    let reported = store
        .report_telemetry_metered_plan_with_provider(
            &billing_service,
            &payg,
            None,
            &semaphore,
            now,
            true,
        )
        .await?;
    assert_eq!(reported, 1, "only keep_ceil should be billed");
    let log_calls: Vec<_> = mock
        .calls()
        .into_iter()
        .filter(|c| c.route() == "POST /subscription_items/si_logs/usage_records")
        .collect();
    assert_eq!(log_calls.len(), 1);
    // Claimed sum is $1.001 -> ceil(100.1) = 101 cents (NOT 300 pre-claim, NOT 100 from round()).
    assert!(
        log_calls[0]
            .form()
            .contains(&("quantity".to_string(), "101".to_string())),
        "{:?}",
        log_calls[0].form()
    );
    // Traces partial claim ($0.50 < $1.00) must be released cleanly without any Stripe write!
    let (traces_reported, traces_report_id): (bool, Option<Uuid>) = sqlx::query_as(
        r#"SELECT "isReportedToBillingProvider", "billingReportId"
           FROM "TelemetryUsageBilling" WHERE _id = $1"#,
    )
    .bind(keep_small)
    .fetch_one(&pool)
    .await?;
    assert!(!traces_reported);
    assert_eq!(traces_report_id, None);
    sqlx::raw_sql(
        r#"DROP TRIGGER skip_concurrent_claims ON "TelemetryUsageBilling";
           DROP FUNCTION skip_concurrent_claims();"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = NOW() WHERE _id = $1"#)
        .bind(proj_claim)
        .execute(&pool)
        .await?;
    mock.take_calls();

    // --- Part 2: Active monitors zero-quantity skip & withdrawHeldCount ---
    let free_no_held = Uuid::new_v4();
    let free_with_held = Uuid::new_v4();
    let mp_with_held = Uuid::new_v4();
    for (pid, cus, sub, held, mp) in [
        (
            free_no_held,
            "cus_free_0",
            Some("sub_free_0_m"),
            Some(0),
            None,
        ),
        (
            free_with_held,
            "cus_free_h",
            Some("sub_free_h_m"),
            Some(4),
            None,
        ),
        (mp_with_held, "cus_mp_h", None, Some(3), Some("AWS")),
    ] {
        sqlx::query(
            r#"INSERT INTO "Project"
               (_id, version, name, slug, "paymentProviderCustomerId", "paymentProviderPlanId",
                "paymentProviderMeteredSubscriptionId", "paymentProviderActiveMonitorsCount",
                "paymentProviderHasPaymentMethod", "paymentProviderPaymentMethodReadAt",
                "meteredBillingStartsAt", "billingMarketplace")
               VALUES ($1, 1, $2, $3, $2, 'price_free_m', $4, $5, false, $6, $6, $7)"#,
        )
        .bind(pid)
        .bind(cus)
        .bind(format!("sl-{}", pid.simple()))
        .bind(sub)
        .bind(held)
        .bind(now)
        .bind(mp)
        .execute(&pool)
        .await?;
    }
    mock.on(
        "GET /payment_methods",
        vec![
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
        ],
    );
    // Free project with held=0: ZERO metered subscription reads/writes!
    store
        .report_active_monitor_usage_with_provider(Some(free_no_held), &billing_service, &payg, now)
        .await?;
    let writes_0: Vec<_> = mock
        .take_calls()
        .into_iter()
        .filter(|c| c.path.contains("/usage_records") || c.path.contains("/subscriptions/"))
        .collect();
    assert!(
        writes_0.is_empty(),
        "zero-held Free project must not write to Stripe: {writes_0:?}"
    );

    // Free project with held=4: writes 0 ONCE and clears paymentProviderActiveMonitorsCount=0.
    mock.on(
        "GET /subscriptions/sub_free_h_m",
        vec![reply(
            200,
            json!({
                "id": "sub_free_h_m",
                "customer": "cus_free_h",
                "status": "active",
                "items": { "data": [{ "id": "si_mon_h", "price": { "id": mon_price } }] }
            }),
        )],
    );
    mock.on(
        "POST /subscription_items/si_mon_h/usage_records",
        vec![reply(200, json!({ "id": "ur_zero" }))],
    );
    store
        .report_active_monitor_usage_with_provider(
            Some(free_with_held),
            &billing_service,
            &payg,
            now,
        )
        .await?;
    let writes_h: Vec<_> = mock
        .take_calls()
        .into_iter()
        .filter(|c| c.route() == "POST /subscription_items/si_mon_h/usage_records")
        .collect();
    assert_eq!(writes_h.len(), 1);
    assert!(writes_h[0]
        .form()
        .contains(&("quantity".to_string(), "0".to_string())));
    let held_after: Option<i32> = sqlx::query_scalar(
        r#"SELECT "paymentProviderActiveMonitorsCount" FROM "Project" WHERE _id = $1"#,
    )
    .bind(free_with_held)
    .fetch_one(&pool)
    .await?;
    assert_eq!(held_after, Some(0));

    // Second call with held now 0: ZERO Stripe metered writes!
    store
        .report_active_monitor_usage_with_provider(
            Some(free_with_held),
            &billing_service,
            &payg,
            now,
        )
        .await?;
    assert!(mock
        .take_calls()
        .into_iter()
        .all(|c| !c.path.contains("/usage_records")));

    // Marketplace project with held=3 and metered_sub=None: ZERO Stripe calls, clears held=0!
    store
        .report_active_monitor_usage_with_provider(Some(mp_with_held), &billing_service, &payg, now)
        .await?;
    assert!(mock.take_calls().is_empty());
    let mp_held_after: Option<i32> = sqlx::query_scalar(
        r#"SELECT "paymentProviderActiveMonitorsCount" FROM "Project" WHERE _id = $1"#,
    )
    .bind(mp_with_held)
    .fetch_one(&pool)
    .await?;
    assert_eq!(mp_held_after, Some(0));

    // --- Part 3: MeteredReportVisits filtering + ClickHouse fallback + single authorize_usage_now ---
    // At this point `free_no_held` and `free_with_held` both have hasPaymentMethod=false,
    // readAt=now, meteredBillingStartsAt=now, held=0, no unreported usage, no ClickHouse rows.
    // Add one Free project that ALSO has hasPaymentMethod=false + meteredBillingStartsAt set,
    // plus a ClickHouse LogItemV3 row in the 7-day window -> found via ClickHouse fallback!
    let ch_only_proj = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "paymentProviderCustomerId", "paymentProviderPlanId",
            "paymentProviderMeteredSubscriptionId", "paymentProviderActiveMonitorsCount",
            "paymentProviderHasPaymentMethod", "paymentProviderPaymentMethodReadAt",
            "meteredBillingStartsAt")
           VALUES ($1, 1, 'ChOnly', $2, 'cus_ch_only', 'price_free_m', 'sub_ch_only_m', 0, false, $3, $3)"#,
    )
    .bind(ch_only_proj)
    .bind(format!("ch-{}", ch_only_proj.simple()))
    .bind(now)
    .execute(&pool)
    .await?;
    let log_at = today - Duration::days(1) + Duration::hours(6);
    let ch_line = format!(
        "{}\n",
        json!({
            "projectId": ch_only_proj.to_string(),
            "primaryEntityId": Uuid::new_v4().to_string(),
            "primaryEntityType": "OpenTelemetry",
            "time": log_at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "body": "hello",
            "retentionDate": "2099-01-01 00:00:00",
        })
    );
    ch.insert_json_each_row_bytes("LogItemV3", ch_line.as_bytes())
        .await?;

    // And add one Free project whose authorize_usage_now errors (Stripe 500) -> pass continues!
    let auth_err_proj = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project"
           (_id, version, name, slug, "paymentProviderCustomerId", "paymentProviderPlanId",
            "paymentProviderMeteredSubscriptionId", "paymentProviderActiveMonitorsCount",
            "paymentProviderHasPaymentMethod", "meteredBillingStartsAt")
           VALUES ($1, 1, 'AuthErr', $2, 'cus_auth_err', 'price_free_m', 'sub_auth_err_m', 0, NULL, NULL)"#,
    )
    .bind(auth_err_proj)
    .bind(format!("ae-{}", auth_err_proj.simple()))
    .execute(&pool)
    .await?;

    // MockStripe: `cus_ch_only` returns no payment methods (card/us_bank_account/sepa_debit/link = 4 calls, ONLY ONCE per project!).
    // `cus_auth_err` returns 500 on payment_methods so authorize_usage_now returns Err.
    let mut pm_replies = Vec::new();
    for _ in 0..4 {
        pm_replies.push(reply(200, json!({ "data": [], "has_more": false })));
    }
    mock.on("GET /payment_methods", pm_replies);
    mock.take_calls();

    // First run with `store_no_ch` (clickhouse = None): skips free_no_held, free_with_held, AND ch_only_proj;
    // visits ONLY auth_err_proj (because meteredBillingStartsAt IS NULL), and calls authorize_usage_now ONCE!
    let store_no_ch = PgBillingStore::new(pool.clone());
    let _ = store_no_ch
        .report_telemetry_metered_plan_with_provider(
            &billing_service,
            &payg,
            None,
            &semaphore,
            now,
            true,
        )
        .await?;
    let calls_no_ch = mock.take_calls();
    assert!(
        calls_no_ch
            .iter()
            .all(|c| !c.query.contains("cus_free_0") && !c.query.contains("cus_free_h")),
        "skipped Free projects must trigger ZERO Stripe calls: {calls_no_ch:?}"
    );
    let ae_pm_calls = calls_no_ch
        .iter()
        .filter(|c| c.path == "/payment_methods" && c.query.contains("cus_auth_err"))
        .count();
    assert_eq!(
        ae_pm_calls, 4,
        "authorize_usage_now must run ONCE (4 payment-method types), not twice: {calls_no_ch:?}"
    );

    // Now test authorize_usage_now error path + ClickHouse fallback visit on `ch_only_proj`!
    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = NOW() WHERE _id IN ($1, $2)"#)
        .bind(free_no_held)
        .bind(free_with_held)
        .execute(&pool)
        .await?;
    mock.on(
        "GET /payment_methods",
        vec![
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            reply(200, json!({ "data": [], "has_more": false })),
            stripe::refusal(500, "api_error", None, "Stripe down"),
            stripe::refusal(500, "api_error", None, "Stripe down"),
            stripe::refusal(500, "api_error", None, "Stripe down"),
            stripe::refusal(500, "api_error", None, "Stripe down"),
        ],
    );
    let _ = store
        .report_telemetry_metered_plan_with_provider(
            &billing_service,
            &payg,
            None,
            &semaphore,
            now,
            true,
        )
        .await?;
    let ch_calls = mock.take_calls();
    assert!(
        ch_calls
            .iter()
            .any(|c| c.path == "/payment_methods" && c.query.contains("cus_ch_only")),
        "ClickHouse fallback must visit ch_only_proj: {ch_calls:?}"
    );

    // Page with ZERO Stripe candidates (only marketplace project left) exercises empty candidate_ids fast return.
    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = NOW() WHERE _id IN ($1, $2)"#)
        .bind(ch_only_proj)
        .bind(auth_err_proj)
        .execute(&pool)
        .await?;
    assert_eq!(
        store
            .report_telemetry_metered_plan_with_provider(
                &billing_service,
                &payg,
                None,
                &semaphore,
                now,
                true,
            )
            .await?,
        0
    );
    Ok(())
}
