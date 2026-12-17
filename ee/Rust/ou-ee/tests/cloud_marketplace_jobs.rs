//! `Marketplace:ReportUsage` and `Marketplace:SyncPurchases` as OneUptime Cloud
//! runs them (`ee/Server/CloudMarketplace/MarketplaceUsageReporter.ts`,
//! `MarketplacePurchaseSync.ts`): purchases, projects, their people, staged
//! telemetry and top-ups as the server writes them, and stand-ins for AWS
//! Marketplace's Metering and Agreement services and for Microsoft Entra and
//! Microsoft Marketplace. The effects are the requests each marketplace is sent
//! and the rows written: the report, what it claimed, the purchase's billed
//! period, and the status of the purchase and of its project.

#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;

use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use fake_marketplace::{FakeMarketplace, Seen};
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_ee::cloud_marketplace_adapters::{
    AwsMarketplaceAdapter, AzureMarketplaceAdapter, CloudMarketplaceAdapters,
    VercelMarketplaceAdapter,
};
use ou_ee::cloud_marketplace_apis::{AwsSellerApi, AzureSaasApi};
use ou_ee::cloud_marketplace_usage::months_in_period;
use ou_ee::governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::license::{LicenseProvider, TrustedLicenseKeyRing};
use ou_ee::marketplace_api::{marketplace_http_client, MARKETPLACE_HTTP_TIMEOUT};
use ou_ee::pg_license::PgLicenseStore;
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const LICENSE_ARN: &str = "arn:aws:license-manager::294406891311:license:l-0a1b2c3d4e5f6a7b8";
const BUYER_ACCOUNT: &str = "210987654321";
const AGREEMENT: &str = "agmt-4a5b6c7d8e9f0a1b2c3d4e5f";
const AZURE_SUBSCRIPTION: &str = "37f9dea2-4345-438f-b0bd-03d40d28c7e0";
const AZURE_PLAN: &str = "pay-as-you-go";
const GROWTH_MONTHLY: &str = "price_growth_monthly";
const ENTRA_TOKEN: &str = "entra-access-token-for-the-marketplace-api";

/// OneUptime Cloud's settings: billing on, and Growth at 22 dollars per user a month.
fn cloud_env() -> EnvSource {
    EnvSource::from_pairs([
        ("BILLING_ENABLED", "true"),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_monthly,price_growth_yearly,22,264,2,14",
        ),
    ])
}

/// Stand-ins for AWS Marketplace, Microsoft Marketplace and Microsoft Entra, and
/// the adapters this server would make from its settings, sending to them.
struct Marketplaces {
    aws: FakeMarketplace,
    microsoft: FakeMarketplace,
    entra: FakeMarketplace,
    adapters: Option<CloudMarketplaceAdapters>,
}

async fn marketplaces() -> Fallible<Marketplaces> {
    let aws = FakeMarketplace::default();
    let microsoft = FakeMarketplace::default();
    let entra = FakeMarketplace::default();
    let http = marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT);
    let adapters = CloudMarketplaceAdapters {
        aws: Some(AwsMarketplaceAdapter::new(
            AwsSellerApi::new(http.clone(), "AKIAOUSELLER", "seller-secret-access-key")
                .with_origin(aws.serve().await?),
        )),
        azure: Some(AzureMarketplaceAdapter::new(
            AzureSaasApi::new(http, "tenant-of-the-offer", "fulfillment-app", "app-secret")
                .with_origins(&microsoft.serve().await?, &entra.serve().await?),
        )),
        vercel: Some(VercelMarketplaceAdapter),
    };
    Ok(Marketplaces {
        aws,
        microsoft,
        entra,
        adapters: Some(adapters),
    })
}

impl Marketplaces {
    fn entra_answers_a_token(&self) {
        self.entra.answer_json(
            200,
            json!({ "token_type": "Bearer", "expires_in": 3599, "access_token": ENTRA_TOKEN }),
        );
    }

    fn executor(&mut self, pool: &PgPool, env: EnvSource) -> Fallible<EnterpriseJobExecutor> {
        executor(pool, env, self.adapters.take())
    }
}

fn executor(
    pool: &PgPool,
    env: EnvSource,
    adapters: Option<CloudMarketplaceAdapters>,
) -> Fallible<EnterpriseJobExecutor> {
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let license = Arc::new(LicenseProvider::new(
        Arc::new(PgLicenseStore::from_env(pool.clone(), &env)),
        TrustedLicenseKeyRing::empty(),
    ));
    let context = EnterpriseJobContext::new(
        pool.clone(),
        None,
        env,
        Arc::clone(&license),
        Arc::new(SessionLengthProvider::new(Arc::new(
            PgSessionLengthStore::new(pool.clone()),
        ))),
        Arc::new(PgAuditLogRecorder::new(
            pool.clone(),
            clickhouse.clone(),
            license,
            true,
        )),
        Arc::new(PgGovernanceStore::new(pool.clone(), clickhouse, None)),
        None,
    );
    let context = match adapters {
        Some(adapters) => context.with_cloud_marketplace_adapters(adapters),
        None => context,
    };
    Ok(EnterpriseJobExecutor::new(Arc::new(context)))
}

/// One run of `job`, and the report its runner reads once it has ended.
async fn run(
    executor: &EnterpriseJobExecutor,
    job: &str,
) -> Result<(JobExecutionResult, WorkerJobContext), HandlerError> {
    // Every log line on, so what each one says is worked out as in production.
    ou_testkit::trace_everything();
    let spec = enterprise_job_catalog()
        .iter()
        .find(|spec| spec.name == job)
        .ok_or_else(|| HandlerError::Failed("no such job".to_string()))?;
    let context = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
    let result = executor.execute(spec, &context).await?;
    Ok((result, context))
}

fn start_of_hour(moment: DateTime<Utc>) -> DateTime<Utc> {
    moment
        .with_nanosecond(0)
        .and_then(|moment| moment.with_second(0))
        .and_then(|moment| moment.with_minute(0))
        .unwrap_or(moment)
}

/// The day staged telemetry is written under, as the daily staging writes it.
fn staged_day(moment: DateTime<Utc>) -> String {
    moment.format("%b %-d, %Y").to_string()
}

/// A project on Growth, billed through `marketplace`, with `people` people in it
/// (one of them in two teams) and one removed, and `monitors` monitors written
/// down as active.
async fn seed_project(
    pool: &PgPool,
    marketplace: &str,
    people: usize,
    monitors: Option<i32>,
) -> Fallible<Uuid> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (
               _id, version, name, slug, "paymentProviderPlanId", "billingMarketplace",
               "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus",
               "currentActiveMonitorsCount"
           )
           VALUES ($1, 1, 'Acme', $2, $3, $4, 'active', 'active', $5)"#,
    )
    .bind(project)
    .bind(format!("acme-{project}"))
    .bind(GROWTH_MONTHLY)
    .bind(marketplace)
    .bind(monitors)
    .execute(pool)
    .await?;
    for index in 0..=people {
        let user = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, $2, $3)"#)
            .bind(user)
            .bind(format!("person{index}-{project}@acme.test"))
            .bind(format!("person-{index}-{project}"))
            .execute(pool)
            .await?;
        // The last one was removed; the first is in two teams.
        let memberships = if index == 0 { 2 } else { 1 };
        for _ in 0..memberships {
            sqlx::query(
                r#"INSERT INTO "TeamMember" (_id, version, "projectId", "userId", "deletedAt")
                   VALUES ($1, 1, $2, $3, $4)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(user)
            .bind((index == people).then(Utc::now))
            .execute(pool)
            .await?;
        }
    }
    Ok(project)
}

/// Two monitors that count, a manual one and a deleted one, in `project`.
async fn seed_monitors(pool: &PgPool, project: Uuid) -> TestResult {
    let status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority)
           VALUES ($1, 1, $2, 'Operational', 'operational', '#22c55e', 1)"#,
    )
    .bind(status)
    .bind(project)
    .execute(pool)
    .await?;
    for (index, (kind, deleted)) in [
        ("Website", false),
        ("API", false),
        ("Manual", false),
        ("Ping", true),
    ]
    .into_iter()
    .enumerate()
    {
        sqlx::query(
            r#"INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType",
                   "currentMonitorStatusId", "deletedAt")
               VALUES ($1, 1, $2, $3, $3, $4, $5, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(format!("monitor-{index}"))
        .bind(kind)
        .bind(status)
        .bind(deleted.then(Utc::now))
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// A day of telemetry the staging priced at `cost`, reported to a billing provider or not.
async fn seed_telemetry(
    pool: &PgPool,
    project: Uuid,
    day: &str,
    cost: f64,
    reported: bool,
) -> Fallible<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TelemetryUsageBilling" (
               _id, version, "projectId", day, "productType", "dataIngestedInGB",
               "totalCostInUSD", "primaryEntityId", "isReportedToBillingProvider"
           )
           VALUES ($1, 1, $2, $3, 'Logs', 5, $4::numeric, $5, $6)"#,
    )
    .bind(id)
    .bind(project)
    .bind(day)
    .bind(cost.to_string())
    .bind(project)
    .bind(reported)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A balance top-up bought through the marketplace, not billed yet.
async fn seed_top_up(
    pool: &PgPool,
    purchase: Uuid,
    project: Uuid,
    marketplace: &str,
    balance: &str,
    amount: f64,
) -> Fallible<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MarketplaceCharge" (
               _id, version, "marketplaceSubscriptionId", "projectId", marketplace,
               "balanceType", "amountInUSD"
           )
           VALUES ($1, 1, $2, $3, $4, $5, $6::numeric)"#,
    )
    .bind(id)
    .bind(purchase)
    .bind(project)
    .bind(marketplace)
    .bind(balance)
    .bind(amount.to_string())
    .execute(pool)
    .await?;
    Ok(id)
}

/// What a purchase is recorded with.
struct Purchase<'a> {
    marketplace: &'a str,
    external_id: &'a str,
    customer: Option<&'a str>,
    entitlement: Option<&'a str>,
    plan: Option<&'a str>,
    status: &'a str,
    project: Option<Uuid>,
    reported_until: Option<DateTime<Utc>>,
    is_usage_metered: bool,
}

async fn seed_purchase(pool: &PgPool, purchase: Purchase<'_>) -> Fallible<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MarketplaceSubscription" (
               _id, version, marketplace, "externalSubscriptionId", "externalCustomerId",
               "externalEntitlementId", "externalPlanId", status, "projectId", "linkedAt",
               "usageReportedUntil", "unreportedUsageInUSD", "isUsageMetered"
           )
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 0, $11)"#,
    )
    .bind(id)
    .bind(purchase.marketplace)
    .bind(purchase.external_id)
    .bind(purchase.customer)
    .bind(purchase.entitlement)
    .bind(purchase.plan)
    .bind(purchase.status)
    .bind(purchase.project)
    .bind(
        purchase
            .project
            .map(|_| Utc::now() - ChronoDuration::days(3)),
    )
    .bind(purchase.reported_until)
    .bind(purchase.is_usage_metered)
    .execute(pool)
    .await?;
    Ok(id)
}

/// An AWS purchase billing `project`, reported up to the start of the last hour.
fn aws_purchase(project: Uuid) -> Purchase<'static> {
    Purchase {
        marketplace: "AWS",
        external_id: LICENSE_ARN,
        customer: Some(BUYER_ACCOUNT),
        entitlement: Some(AGREEMENT),
        plan: None,
        status: "Active",
        project: Some(project),
        reported_until: Some(start_of_hour(Utc::now()) - ChronoDuration::hours(1)),
        is_usage_metered: true,
    }
}

/// A report as it is stored.
#[derive(Debug)]
struct StoredReport {
    id: Uuid,
    status: String,
    quantity: i32,
    attempts: i32,
    period_start: DateTime<Utc>,
    period_end: DateTime<Utc>,
    external_report_id: Option<String>,
    last_error: Option<String>,
    breakdown: Value,
}

async fn reports(pool: &PgPool, purchase: Uuid) -> Fallible<Vec<StoredReport>> {
    let rows = sqlx::query(
        r#"SELECT _id, status, quantity, attempts, "periodStart", "periodEnd",
                  "externalReportId", "lastError", breakdown
           FROM "MarketplaceUsageReport" WHERE "marketplaceSubscriptionId" = $1
           ORDER BY "periodEnd" ASC"#,
    )
    .bind(purchase)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .iter()
        .map(|row| StoredReport {
            id: row.get("_id"),
            status: row.get("status"),
            quantity: row.get("quantity"),
            attempts: row.get("attempts"),
            period_start: row.get("periodStart"),
            period_end: row.get("periodEnd"),
            external_report_id: row.get("externalReportId"),
            last_error: row.get("lastError"),
            breakdown: row
                .get::<Option<Value>, _>("breakdown")
                .unwrap_or(Value::Null),
        })
        .collect())
}

async fn only_report(pool: &PgPool, purchase: Uuid) -> Fallible<StoredReport> {
    let mut all = reports(pool, purchase).await?;
    assert_eq!(all.len(), 1, "{all:?}");
    all.pop().ok_or_else(|| "a report".into())
}

/// The purchase's billed period and carried fraction of a cent, and its status.
async fn purchase_row(pool: &PgPool, purchase: Uuid) -> Fallible<sqlx::postgres::PgRow> {
    Ok(sqlx::query(
        r#"SELECT status, "usageReportedUntil", "unreportedUsageInUSD"::float8 AS carried,
                  "externalState", "externalOfferId", "externalPlanId", "externalCustomerId",
                  "purchaserEmail", "isFreeTrial", details, "lastSyncedAt"
           FROM "MarketplaceSubscription" WHERE _id = $1"#,
    )
    .bind(purchase)
    .fetch_one(pool)
    .await?)
}

async fn project_statuses(pool: &PgPool, project: Uuid) -> Fallible<(String, String)> {
    let row = sqlx::query(
        r#"SELECT "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus"
           FROM "Project" WHERE _id = $1"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    Ok((row.get(0), row.get(1)))
}

/// Whole cents of what an hour-priced period costs, as Node adds it up: each
/// part rounded to millionths of a dollar.
fn expected_units(report: &StoredReport, seats: f64, monitors: f64, other_in_usd: f64) -> i64 {
    let months = months_in_period(report.period_start, report.period_end, None);
    let micros = |usd: f64| (usd * 1_000_000.0 + 0.5).floor() as i64;
    let total = micros(seats * 22.0 * months) + micros(monitors * months) + micros(other_in_usd);
    total / 10_000
}

fn aws_record(seen: &Seen) -> Value {
    seen.json()["UsageRecords"][0].clone()
}

// ============================================================================
// Marketplace:ReportUsage
// ============================================================================

#[tokio::test]
async fn an_aws_purchase_is_billed_its_last_hour_of_seats_monitors_telemetry_and_top_ups(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 3, None).await?;
    seed_monitors(&pool, project).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    let today = staged_day(Utc::now());
    let unbilled = seed_telemetry(&pool, project, &today, 0.5, false).await?;
    let billed_before = seed_telemetry(&pool, project, &today, 0.75, true).await?;
    let free = seed_telemetry(&pool, project, &today, 0.0, false).await?;
    let top_up = seed_top_up(&pool, purchase, project, "AWS", "SMSOrCall", 10.0).await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.aws.answer_json(
        200,
        json!({ "Results": [{ "Status": "Success", "MeteringRecordId": "mr-0001" }] }),
    );

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 1);

    let report = only_report(&pool, purchase).await?;
    // Three people (one in two teams), two monitors that count, the telemetry no
    // provider was told of, and the top-up.
    let units = expected_units(&report, 3.0, 2.0, 10.5);
    assert_eq!(i64::from(report.quantity), units);
    assert_eq!(report.status, "Reported");
    assert_eq!(report.external_report_id.as_deref(), Some("mr-0001"));
    assert_eq!(report.attempts, 1);
    assert_eq!(report.last_error, None);
    assert_eq!(
        report.period_start,
        start_of_hour(Utc::now()) - ChronoDuration::hours(1)
    );
    for (key, value) in [
        ("seats", json!(3.0)),
        ("activeMonitors", json!(2.0)),
        ("telemetryRows", json!(1)),
        ("charges", json!(1)),
        ("smsOrCallBalanceInUSD", json!(10.0)),
        ("aiBalanceInUSD", json!(0.0)),
        ("planId", json!(GROWTH_MONTHLY)),
        ("isUsageMetered", json!(true)),
        ("isFinal", json!(false)),
        ("units", json!(units)),
    ] {
        assert_eq!(report.breakdown[key], value, "{key}: {}", report.breakdown);
    }

    // AWS was sent one record against the license, in the buyer's account, filed
    // a minute before the hour ended, signed as the seller account.
    let seen = marketplaces.aws.seen();
    assert_eq!(seen.len(), 1);
    let call = &seen[0];
    assert_eq!(call.method, "POST");
    assert_eq!(call.uri, "/");
    assert_eq!(
        call.header("x-amz-target"),
        "AWSMPMeteringService.BatchMeterUsage"
    );
    assert_eq!(call.header("content-type"), "application/x-amz-json-1.1");
    let authorization = call.header("authorization");
    assert!(
        authorization.starts_with("AWS4-HMAC-SHA256 Credential=AKIAOUSELLER/")
            && authorization.contains("/us-east-1/aws-marketplace/aws4_request"),
        "{authorization}"
    );
    assert_eq!(
        aws_record(call),
        json!({
            "CustomerAWSAccountId": BUYER_ACCOUNT,
            "LicenseArn": LICENSE_ARN,
            "Dimension": "usage_units",
            "Quantity": units,
            "Timestamp": (report.period_end - ChronoDuration::seconds(60)).timestamp(),
        })
    );

    // What the report bills is claimed for it; the rest is left as it was.
    let claimed = |id: Uuid| {
        let pool = pool.clone();
        async move {
            let row = sqlx::query(
                r#"SELECT "isReportedToBillingProvider", "billingReportId"
                   FROM "TelemetryUsageBilling" WHERE _id = $1"#,
            )
            .bind(id)
            .fetch_one(&pool)
            .await?;
            Ok::<_, sqlx::Error>((row.get::<bool, _>(0), row.get::<Option<Uuid>, _>(1)))
        }
    };
    assert_eq!(claimed(unbilled).await?, (true, Some(report.id)));
    assert_eq!(claimed(billed_before).await?, (true, None));
    assert_eq!(claimed(free).await?, (false, None));
    let charge_report: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "marketplaceUsageReportId" FROM "MarketplaceCharge" WHERE _id = $1"#,
    )
    .bind(top_up)
    .fetch_one(&pool)
    .await?;
    assert_eq!(charge_report, Some(report.id));

    // The purchase is billed up to the report's end, carrying the fraction of a cent.
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(
        row.get::<Option<DateTime<Utc>>, _>("usageReportedUntil"),
        Some(report.period_end)
    );
    let carried: f64 = row.get("carried");
    let total = report.breakdown["totalInUSD"].as_f64().unwrap_or_default();
    assert!(
        (carried - (total - units as f64 / 100.0)).abs() < 1e-9,
        "{carried}"
    );
    // The Billing page's seats, and the monitors counted for the report.
    let project_row = sqlx::query(
        r#"SELECT "paymentProviderSubscriptionSeats", "currentActiveMonitorsCount"
           FROM "Project" WHERE _id = $1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(project_row.get::<Option<i32>, _>(0), Some(3));
    assert_eq!(project_row.get::<Option<i32>, _>(1), Some(2));
    Ok(())
}

#[tokio::test]
async fn a_record_aws_did_not_process_is_sent_again_as_the_same_record() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 2, Some(1)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    seed_telemetry(&pool, project, &staged_day(Utc::now()), 1.25, false).await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.aws.answer_json(
        200,
        json!({ "Results": [], "UnprocessedRecords": [{ "Quantity": 1 }] }),
    );
    marketplaces.aws.answer_json(
        200,
        json!({ "Results": [{ "Status": "Success", "MeteringRecordId": "mr-0002" }] }),
    );
    let executor = marketplaces.executor(&pool, cloud_env())?;

    let (_, context) = run(&executor, "Marketplace:ReportUsage").await?;
    assert!(!context.report.has_failed());
    let waiting = only_report(&pool, purchase).await?;
    assert_eq!(waiting.status, "Pending");
    assert_eq!(waiting.attempts, 1);
    assert_eq!(
        waiting.last_error.as_deref(),
        Some("AWS did not process the record.")
    );

    let (result, _) = run(&executor, "Marketplace:ReportUsage").await?;
    assert_eq!(result.records_processed, 1);
    let sent = only_report(&pool, purchase).await?;
    assert_eq!(sent.id, waiting.id);
    assert_eq!(sent.status, "Reported");
    assert_eq!(sent.attempts, 2);
    assert_eq!(sent.last_error, None);
    let seen = marketplaces.aws.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(aws_record(&seen[0]), aws_record(&seen[1]));
    Ok(())
}

#[tokio::test]
async fn a_buyer_aws_no_longer_bills_fails_the_report_and_the_purchase_is_read_again() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    seed_telemetry(&pool, project, &staged_day(Utc::now()), 2.0, false).await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.aws.answer_json(
        200,
        json!({ "Results": [{ "Status": "CustomerNotSubscribed" }] }),
    );
    marketplaces.aws.answer_json(
        200,
        json!({
            "agreementId": AGREEMENT,
            "status": "CANCELLED",
            "acceptor": { "accountId": BUYER_ACCOUNT },
            "proposalSummary": { "offerId": "offer-pay-as-you-go" },
        }),
    );

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    // The report was sent, and AWS answered: the purchase did not fail.
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 1);
    let report = only_report(&pool, purchase).await?;
    assert_eq!(report.status, "Failed");
    assert_eq!(report.attempts, 1);
    assert_eq!(
        report.last_error.as_deref(),
        Some("AWS says the buyer is not subscribed any more.")
    );
    let seen = marketplaces.aws.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[1].header("x-amz-target"),
        "AWSMPCommerceService_v20200301.DescribeAgreement"
    );
    assert_eq!(seen[1].header("content-type"), "application/x-amz-json-1.0");
    assert_eq!(seen[1].json(), json!({ "agreementId": AGREEMENT }));

    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.get::<String, _>("status"), "Cancelled");
    assert_eq!(
        row.get::<Option<String>, _>("externalState").as_deref(),
        Some("CANCELLED")
    );
    assert_eq!(
        row.get::<Option<String>, _>("externalOfferId").as_deref(),
        Some("offer-pay-as-you-go")
    );
    assert_eq!(
        project_statuses(&pool, project).await?,
        ("canceled".to_string(), "canceled".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn a_report_past_the_marketplaces_deadline_is_failed_without_being_sent() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    let purchase = seed_purchase(
        &pool,
        Purchase {
            reported_until: Some(start_of_hour(Utc::now())),
            ..aws_purchase(project)
        },
    )
    .await?;
    let ended = start_of_hour(Utc::now()) - ChronoDuration::hours(25);
    sqlx::query(
        r#"INSERT INTO "MarketplaceUsageReport" (
               _id, version, "marketplaceSubscriptionId", "projectId", marketplace,
               "periodStart", "periodEnd", quantity, status, attempts
           )
           VALUES ($1, 1, $2, $3, 'AWS', $4, $5, 120, 'Pending', 3)"#,
    )
    .bind(Uuid::new_v4())
    .bind(purchase)
    .bind(project)
    .bind(ended - ChronoDuration::hours(1))
    .bind(ended)
    .execute(&pool)
    .await?;
    let mut marketplaces = marketplaces().await?;

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 1);
    let report = only_report(&pool, purchase).await?;
    assert_eq!(report.status, "Failed");
    assert_eq!(report.attempts, 3);
    assert_eq!(
        report.last_error.as_deref(),
        Some("Not accepted before the marketplace's 24-hour deadline.")
    );
    assert!(marketplaces.aws.seen().is_empty());
    Ok(())
}

#[tokio::test]
async fn microsoft_is_sent_one_usage_event_for_the_hour_as_the_offers_app() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "Azure", 2, Some(4)).await?;
    let purchase = seed_purchase(
        &pool,
        Purchase {
            marketplace: "Azure",
            external_id: AZURE_SUBSCRIPTION,
            customer: Some("buyer-tenant"),
            entitlement: None,
            plan: Some(AZURE_PLAN),
            ..aws_purchase(project)
        },
    )
    .await?;
    seed_top_up(&pool, purchase, project, "Azure", "AI", 5.0).await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.entra_answers_a_token();
    marketplaces.microsoft.answer_json(
        200,
        json!({ "result": [{ "status": "Accepted", "usageEventId": "ue-0001" }], "count": 1 }),
    );

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 1);
    let report = only_report(&pool, purchase).await?;
    let units = expected_units(&report, 2.0, 4.0, 5.0);
    assert_eq!(i64::from(report.quantity), units);
    assert_eq!(report.status, "Reported");
    assert_eq!(report.external_report_id.as_deref(), Some("ue-0001"));
    assert_eq!(report.breakdown["aiBalanceInUSD"], json!(5.0));

    // A client-credentials token for the marketplace API's own resource...
    let token = marketplaces.entra.last().ok_or("a token request")?;
    assert_eq!(token.method, "POST");
    assert_eq!(token.uri, "/tenant-of-the-offer/oauth2/v2.0/token");
    for (field, value) in [
        ("grant_type", "client_credentials"),
        ("client_id", "fulfillment-app"),
        ("client_secret", "app-secret"),
        ("scope", "20e940b3-4c77-4b0b-9a53-9e16a1b010a7/.default"),
    ] {
        assert_eq!(token.field(field), value, "{field}");
    }
    // ...and one event, in the hour the usage ended in, against the plan bought.
    let event = marketplaces.microsoft.last().ok_or("a usage event")?;
    assert_eq!(event.method, "POST");
    assert_eq!(event.uri, "/api/batchUsageEvent?api-version=2018-08-31");
    assert_eq!(
        event.header("authorization"),
        format!("Bearer {ENTRA_TOKEN}")
    );
    assert_eq!(event.header("content-type"), "application/json");
    assert!(Uuid::parse_str(&event.header("x-ms-requestid")).is_ok());
    let hour = start_of_hour(report.period_end - ChronoDuration::seconds(60));
    assert_eq!(
        event.json(),
        json!({ "request": [{
            "resourceId": AZURE_SUBSCRIPTION,
            "quantity": units,
            "dimension": "usage_units",
            "effectiveStartTime": hour.format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            "planId": AZURE_PLAN,
        }] })
    );
    Ok(())
}

#[tokio::test]
async fn an_event_microsoft_already_has_for_the_hour_is_billed_once() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut purchases = Vec::new();
    for subscription in [AZURE_SUBSCRIPTION, "5c1f7a6e-0b44-4b6e-9a43-2f1d8e7c6b5a"] {
        // Nobody left in the project: three dollars of telemetry, 300 units.
        let project = seed_project(&pool, "Azure", 0, Some(0)).await?;
        seed_telemetry(&pool, project, &staged_day(Utc::now()), 3.0, false).await?;
        purchases.push(
            seed_purchase(
                &pool,
                Purchase {
                    marketplace: "Azure",
                    external_id: subscription,
                    plan: Some(AZURE_PLAN),
                    ..aws_purchase(project)
                },
            )
            .await?,
        );
    }
    let mut marketplaces = marketplaces().await?;
    marketplaces.entra_answers_a_token();
    // The same event sent again, then another for an hour Microsoft has one for.
    for (kept_id, kept_quantity) in [("ue-kept-same", 300), ("ue-kept-other", 299)] {
        marketplaces.microsoft.answer_json(
            200,
            json!({ "result": [{
                "status": "Duplicate",
                "error": { "code": "Conflict", "additionalInfo": { "acceptedMessage": {
                    "usageEventId": kept_id, "quantity": kept_quantity,
                } } },
            }] }),
        );
    }

    let (_, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!context.report.has_failed());
    let mut outcomes = Vec::new();
    for purchase in purchases {
        let report = only_report(&pool, purchase).await?;
        assert_eq!(report.quantity, 300);
        outcomes.push((report.status, report.external_report_id, report.last_error));
    }
    outcomes.sort();
    assert_eq!(
        outcomes,
        vec![
            (
                "Failed".to_string(),
                None,
                Some("Microsoft already has another usage event for this hour (299 units, event ue-kept-other).".to_string())
            ),
            ("Reported".to_string(), Some("ue-kept-same".to_string()), None),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_vercel_purchase_is_reported_at_once_and_a_google_cloud_one_is_left_alone() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let vercel_project = seed_project(&pool, "Vercel", 1, Some(1)).await?;
    let vercel = seed_purchase(
        &pool,
        Purchase {
            marketplace: "Vercel",
            external_id: "icfg_vercel_installation:resource-1",
            customer: Some("icfg_vercel_installation"),
            entitlement: None,
            plan: None,
            ..aws_purchase(vercel_project)
        },
    )
    .await?;
    seed_telemetry(&pool, vercel_project, &staged_day(Utc::now()), 0.4, false).await?;
    let google_project = seed_project(&pool, "GoogleCloud", 1, Some(1)).await?;
    let google = seed_purchase(
        &pool,
        Purchase {
            marketplace: "GoogleCloud",
            external_id: "providers/oneuptime/accounts/E-1234",
            customer: None,
            entitlement: Some("entitlement-1"),
            plan: None,
            ..aws_purchase(google_project)
        },
    )
    .await?;
    let mut marketplaces = marketplaces().await?;

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 1);
    // Vercel's running totals and invoices are made from the reports.
    let report = only_report(&pool, vercel).await?;
    assert_eq!(report.status, "Reported");
    assert_eq!(report.external_report_id, Some(report.id.to_string()));
    assert!(reports(&pool, google).await?.is_empty());
    let row = purchase_row(&pool, google).await?;
    assert_eq!(
        row.get::<Option<DateTime<Utc>>, _>("usageReportedUntil"),
        Some(start_of_hour(Utc::now()) - ChronoDuration::hours(1))
    );
    assert!(marketplaces.aws.seen().is_empty());
    assert!(marketplaces.microsoft.seen().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_deal_the_marketplace_charges_in_full_bills_only_its_top_ups() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 5, Some(9)).await?;
    let purchase = seed_purchase(
        &pool,
        Purchase {
            is_usage_metered: false,
            ..aws_purchase(project)
        },
    )
    .await?;
    let telemetry = seed_telemetry(&pool, project, &staged_day(Utc::now()), 4.0, false).await?;
    seed_top_up(&pool, purchase, project, "AWS", "SMSOrCall", 25.0).await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.aws.answer_json(
        200,
        json!({ "Results": [{ "Status": "Success", "MeteringRecordId": "mr-0003" }] }),
    );

    run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    let report = only_report(&pool, purchase).await?;
    assert_eq!(report.quantity, 2500);
    assert_eq!(report.breakdown["seats"], json!(0.0));
    assert_eq!(report.breakdown["isUsageMetered"], json!(false));
    let still_unreported: bool = sqlx::query_scalar(
        r#"SELECT "isReportedToBillingProvider" FROM "TelemetryUsageBilling" WHERE _id = $1"#,
    )
    .bind(telemetry)
    .fetch_one(&pool)
    .await?;
    assert!(!still_unreported);
    let seats: Option<i32> = sqlx::query_scalar(
        r#"SELECT "paymentProviderSubscriptionSeats" FROM "Project" WHERE _id = $1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(seats, None);
    Ok(())
}

#[tokio::test]
async fn a_token_microsoft_refuses_fails_the_report_and_says_why() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "Azure", 1, Some(0)).await?;
    seed_telemetry(&pool, project, &staged_day(Utc::now()), 1.0, false).await?;
    let purchase = seed_purchase(
        &pool,
        Purchase {
            marketplace: "Azure",
            external_id: AZURE_SUBSCRIPTION,
            plan: Some(AZURE_PLAN),
            ..aws_purchase(project)
        },
    )
    .await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.entra.answer_json(
        401,
        json!({ "error": "invalid_client", "error_description": "AADSTS7000215: Invalid client secret provided." }),
    );

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert_eq!(result.records_processed, 1);
    // The token was refused for good: the report is not billed, and says why.
    let report = only_report(&pool, purchase).await?;
    assert_eq!(report.status, "Failed");
    assert_eq!(
        report.last_error.as_deref(),
        Some("Could not get a Microsoft Entra access token (HTTP 401): invalid_client AADSTS7000215: Invalid client secret provided.")
    );
    assert!(!context.report.has_failed());
    Ok(())
}

#[tokio::test]
async fn nothing_is_reported_or_read_back_where_billing_is_not_enabled() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(1)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    let mut marketplaces = marketplaces().await?;
    let executor =
        marketplaces.executor(&pool, EnvSource::from_pairs([("BILLING_ENABLED", "false")]))?;
    for job in ["Marketplace:ReportUsage", "Marketplace:SyncPurchases"] {
        let (result, context) = run(&executor, job).await?;
        assert_eq!(result.records_processed, 0);
        assert_eq!(
            result.summary,
            "billing is not enabled: no marketplace bills a project here"
        );
        assert!(!context.report.has_failed());
    }
    assert!(reports(&pool, purchase).await?.is_empty());
    assert!(marketplaces.aws.seen().is_empty());
    Ok(())
}

// ============================================================================
// Marketplace:SyncPurchases
// ============================================================================

#[tokio::test]
async fn a_subscription_microsoft_ended_is_billed_to_now_and_ends_its_project() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "Azure", 2, Some(0)).await?;
    seed_telemetry(&pool, project, &staged_day(Utc::now()), 0.9, false).await?;
    let purchase = seed_purchase(
        &pool,
        Purchase {
            marketplace: "Azure",
            external_id: AZURE_SUBSCRIPTION,
            plan: Some(AZURE_PLAN),
            reported_until: Some(start_of_hour(Utc::now())),
            ..aws_purchase(project)
        },
    )
    .await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.entra_answers_a_token();
    marketplaces.microsoft.answer_json(
        200,
        json!({
            "id": AZURE_SUBSCRIPTION,
            "name": "Acme's OneUptime",
            "offerId": "oneuptime-cloud",
            "planId": AZURE_PLAN,
            "saasSubscriptionStatus": " Unsubscribed ",
            "beneficiary": { "emailId": "ops@acme.test", "tenantId": "acme-tenant" },
            "purchaser": { "emailId": "buyer@acme.test", "tenantId": "acme-tenant" },
            "isFreeTrial": false,
            "term": { "startDate": "2026-12-01", "endDate": "2026-12-31", "termUnit": "P1M" },
            "autoRenew": true,
        }),
    );
    marketplaces.microsoft.answer_json(
        200,
        json!({ "result": [{ "status": "Accepted", "usageEventId": "ue-final" }] }),
    );

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:SyncPurchases",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 1);
    let read = &marketplaces.microsoft.seen()[0];
    assert_eq!(read.method, "GET");
    assert_eq!(
        read.uri,
        format!("/api/saas/subscriptions/{AZURE_SUBSCRIPTION}?api-version=2018-08-31")
    );
    // What it used up to now is billed before it stops being billable.
    let report = only_report(&pool, purchase).await?;
    assert_eq!(report.status, "Reported");
    assert_eq!(report.breakdown["isFinal"], json!(true));
    assert_eq!(report.external_report_id.as_deref(), Some("ue-final"));

    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.get::<String, _>("status"), "Cancelled");
    assert_eq!(
        row.get::<Option<String>, _>("externalState").as_deref(),
        Some("Unsubscribed")
    );
    assert_eq!(
        row.get::<Option<String>, _>("externalOfferId").as_deref(),
        Some("oneuptime-cloud")
    );
    assert_eq!(
        row.get::<Option<String>, _>("externalCustomerId")
            .as_deref(),
        Some("acme-tenant")
    );
    assert_eq!(
        row.get::<Option<String>, _>("purchaserEmail").as_deref(),
        Some("buyer@acme.test")
    );
    assert!(row
        .get::<Option<DateTime<Utc>>, _>("lastSyncedAt")
        .is_some());
    let details: Value = row
        .get::<Option<Value>, _>("details")
        .unwrap_or(Value::Null);
    assert_eq!(details["termUnit"], json!("P1M"));
    assert_eq!(details["beneficiaryEmail"], json!("ops@acme.test"));
    assert_eq!(
        project_statuses(&pool, project).await?,
        ("canceled".to_string(), "canceled".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn an_agreement_aws_reinstated_serves_its_project_again() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'unpaid',
               "paymentProviderMeteredSubscriptionStatus" = 'unpaid' WHERE _id = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let purchase = seed_purchase(
        &pool,
        Purchase {
            status: "Suspended",
            ..aws_purchase(project)
        },
    )
    .await?;
    // Not reported: no agreement to read it by.
    let unread = seed_purchase(
        &pool,
        Purchase {
            external_id: "arn:aws:license-manager::294406891311:license:l-unread",
            entitlement: None,
            status: "Pending",
            project: None,
            ..aws_purchase(project)
        },
    )
    .await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.aws.answer_json(
        200,
        json!({ "agreementId": AGREEMENT, "status": "ACTIVE", "proposalSummary": { "offerId": "offer-1" } }),
    );

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:SyncPurchases",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 2);
    assert_eq!(marketplaces.aws.seen().len(), 1);
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.get::<String, _>("status"), "Active");
    assert_eq!(
        project_statuses(&pool, project).await?,
        ("active".to_string(), "active".to_string())
    );
    let untouched = purchase_row(&pool, unread).await?;
    assert_eq!(untouched.get::<String, _>("status"), "Pending");
    assert!(untouched
        .get::<Option<DateTime<Utc>>, _>("lastSyncedAt")
        .is_none());
    Ok(())
}

#[tokio::test]
async fn a_purchase_that_cannot_be_read_back_is_logged_and_the_others_are_read() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "Azure", 1, Some(0)).await?;
    let purchase = seed_purchase(
        &pool,
        Purchase {
            marketplace: "Azure",
            external_id: AZURE_SUBSCRIPTION,
            plan: Some(AZURE_PLAN),
            ..aws_purchase(project)
        },
    )
    .await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.entra_answers_a_token();
    marketplaces.microsoft.answer(503, "Service Unavailable");

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:SyncPurchases",
    )
    .await?;
    // As Node's sync, a purchase that could not be read fails nothing: the next
    // day's run reads it again.
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 0);
    assert!(
        result.summary.contains(
            "1 could not be read, the first: Microsoft Marketplace API request failed (GET "
        ),
        "{}",
        result.summary
    );
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.get::<String, _>("status"), "Active");
    Ok(())
}

/// Makes the database refuse every `statement` on `table` (a trigger raising `words`).
async fn refuse(pool: &PgPool, table: &str, statement: &str, words: &str) -> TestResult {
    sqlx::query(&format!(
        r#"CREATE FUNCTION refuse_{statement}() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION '{words}'; END $$ LANGUAGE plpgsql"#
    ))
    .execute(pool)
    .await?;
    sqlx::query(&format!(
        r#"CREATE TRIGGER refuse_{statement} BEFORE {statement} ON "{table}"
           FOR EACH ROW EXECUTE FUNCTION refuse_{statement}()"#
    ))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_report_that_cannot_be_written_claims_nothing_and_fails_the_run() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    let telemetry = seed_telemetry(&pool, project, &staged_day(Utc::now()), 1.0, false).await?;
    let top_up = seed_top_up(&pool, purchase, project, "AWS", "SMSOrCall", 2.0).await?;
    refuse(
        &pool,
        "MarketplaceUsageReport",
        "INSERT",
        "the disk is full",
    )
    .await?;
    let mut marketplaces = marketplaces().await?;

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert_eq!(result.records_processed, 0);
    let failure = context
        .report
        .into_failure()
        .ok_or("the run failed")?
        .to_string();
    assert!(
        failure.starts_with("1 of 1 purchases failed, the first: ")
            && failure.contains("the disk is full"),
        "{failure}"
    );
    // Nothing was claimed for it, and the period waits for the next report.
    let claimed: bool = sqlx::query_scalar(
        r#"SELECT "isReportedToBillingProvider" FROM "TelemetryUsageBilling" WHERE _id = $1"#,
    )
    .bind(telemetry)
    .fetch_one(&pool)
    .await?;
    assert!(!claimed);
    let charge_report: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "marketplaceUsageReportId" FROM "MarketplaceCharge" WHERE _id = $1"#,
    )
    .bind(top_up)
    .fetch_one(&pool)
    .await?;
    assert_eq!(charge_report, None);
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(
        row.get::<Option<DateTime<Utc>>, _>("usageReportedUntil"),
        Some(start_of_hour(Utc::now()) - ChronoDuration::hours(1))
    );
    assert!(marketplaces.aws.seen().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_purchase_gone_while_its_report_was_priced_bills_nothing() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    let telemetry = seed_telemetry(&pool, project, &staged_day(Utc::now()), 1.0, false).await?;
    // Its billed period cannot be moved on: as if it was deleted meanwhile.
    sqlx::query(
        r#"CREATE FUNCTION keep_purchase() RETURNS trigger AS $$
           BEGIN RETURN NULL; END $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER keep_purchase BEFORE UPDATE ON "MarketplaceSubscription"
           FOR EACH ROW EXECUTE FUNCTION keep_purchase()"#,
    )
    .execute(&pool)
    .await?;
    let mut marketplaces = marketplaces().await?;

    let (_, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    let failure = context
        .report
        .into_failure()
        .ok_or("the run failed")?
        .to_string();
    assert!(
        failure.contains(&format!(
            "Marketplace purchase {purchase} is gone, so its billed period was not moved on."
        )),
        "{failure}"
    );
    let claimed: bool = sqlx::query_scalar(
        r#"SELECT "isReportedToBillingProvider" FROM "TelemetryUsageBilling" WHERE _id = $1"#,
    )
    .bind(telemetry)
    .fetch_one(&pool)
    .await?;
    assert!(!claimed);
    assert!(reports(&pool, purchase).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_report_lock_that_cannot_be_asked_for_fails_the_run_and_reports_nothing() -> TestResult {
    let Some(url) = std::env::var("OU_TEST_VALKEY_URL").ok() else {
        return Ok(());
    };
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    // Valkey not reached.
    let client = fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?)
        .with_performance_config(|performance| {
            performance.default_command_timeout = std::time::Duration::from_millis(300);
        })
        .build()?;
    client.init().await?;
    client.quit().await?;
    let mut marketplaces = marketplaces().await?;
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let env = cloud_env();
    let license = Arc::new(LicenseProvider::new(
        Arc::new(PgLicenseStore::from_env(pool.clone(), &env)),
        TrustedLicenseKeyRing::empty(),
    ));
    let context = EnterpriseJobContext::new(
        pool.clone(),
        None,
        env,
        Arc::clone(&license),
        Arc::new(SessionLengthProvider::new(Arc::new(
            PgSessionLengthStore::new(pool.clone()),
        ))),
        Arc::new(PgAuditLogRecorder::new(
            pool.clone(),
            clickhouse.clone(),
            license,
            true,
        )),
        Arc::new(PgGovernanceStore::new(pool.clone(), clickhouse, None)),
        None,
    )
    .with_semaphore(Arc::new(ou_cache::redis_semaphore::Semaphore::new(client)))
    .with_cloud_marketplace_adapters(marketplaces.adapters.take().ok_or("adapters")?);

    let (result, run_context) = run(
        &EnterpriseJobExecutor::new(Arc::new(context)),
        "Marketplace:ReportUsage",
    )
    .await?;
    assert_eq!(result.records_processed, 0);
    let failure = run_context
        .report
        .into_failure()
        .ok_or("the run failed")?
        .to_string();
    assert!(
        failure.contains(&format!(
            "the report lock of purchase {purchase} could not be asked for, so its usage was not reported"
        )),
        "{failure}"
    );
    assert!(reports(&pool, purchase).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_purchase_another_run_is_reporting_is_left_to_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    seed_telemetry(&pool, project, &staged_day(Utc::now()), 1.0, false).await?;
    let semaphore = Arc::new(ou_cache::redis_semaphore::Semaphore::in_process());
    let held = semaphore
        .lock(ou_cache::redis_semaphore::LockRequest {
            lock_timeout: Some(std::time::Duration::from_secs(120)),
            ..ou_cache::redis_semaphore::LockRequest::new(
                "marketplace-usage-report",
                purchase.to_string(),
            )
        })
        .await?;
    let mut marketplaces = marketplaces().await?;
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let env = cloud_env();
    let license = Arc::new(LicenseProvider::new(
        Arc::new(PgLicenseStore::from_env(pool.clone(), &env)),
        TrustedLicenseKeyRing::empty(),
    ));
    let context = EnterpriseJobContext::new(
        pool.clone(),
        None,
        env,
        Arc::clone(&license),
        Arc::new(SessionLengthProvider::new(Arc::new(
            PgSessionLengthStore::new(pool.clone()),
        ))),
        Arc::new(PgAuditLogRecorder::new(
            pool.clone(),
            clickhouse.clone(),
            license,
            true,
        )),
        Arc::new(PgGovernanceStore::new(pool.clone(), clickhouse, None)),
        None,
    )
    .with_semaphore(Arc::clone(&semaphore))
    .with_cloud_marketplace_adapters(marketplaces.adapters.take().ok_or("adapters")?);

    // The run waits for the lock as Node's did, then leaves the purchase to the
    // run holding it.
    let (result, run_context) = run(
        &EnterpriseJobExecutor::new(Arc::new(context)),
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!run_context.report.has_failed());
    assert_eq!(result.records_processed, 1);
    assert!(reports(&pool, purchase).await?.is_empty());
    assert!(marketplaces.aws.seen().is_empty());
    semaphore.release(&held).await?;
    Ok(())
}
