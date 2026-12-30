//! `Marketplace:ReportUsage` and `Marketplace:SyncPurchases` as OneUptime Cloud
//! runs them (`ee/Server/CloudMarketplace/MarketplaceUsageReporter.ts`,
//! `MarketplacePurchaseSync.ts`): purchases, projects, their people, staged
//! telemetry and top-ups as the server writes them, and stand-ins for AWS
//! Marketplace's Metering and Agreement services, for Microsoft Entra and
//! Microsoft Marketplace, and for Google's token endpoint, Procurement API and
//! Service Control. The effects are the requests each marketplace is sent and the
//! rows written: the report, what it claimed, the purchase's billed period, and
//! the status of the purchase and of its project.

#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;
#[path = "support/google_service_account.rs"]
mod google_service_account;

use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::RsaKeyPair;
use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use fake_marketplace::{FakeMarketplace, Seen};
use fred::prelude::ClientLike;
use google_service_account::service_account_key;
use ou_ai::billing::{AiBilling, RechargeGuard};
use ou_ai::store::pg::PgAiStore;
use ou_app::ai_billing::BillingProviderAiCreditCharger;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{
    find_table, DbError, DeleteBy, InteractionProps, PgHookRegistry, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_ee::billing::{BillingProvider, StripeBillingProvider};
use ou_ee::billing_hooks::{
    register_billing_model_hooks, BillingHookRuntime, BillingHookRuntimeCell,
};
use ou_ee::cloud_marketplace_adapters::{
    AwsMarketplaceAdapter, AzureMarketplaceAdapter, CloudMarketplaceAdapters,
    GoogleCloudMarketplaceAdapter, MarketplacePurchaseFacts, PurchaseStatus,
    VercelMarketplaceAdapter,
};
use ou_ee::cloud_marketplace_apis::{AwsSellerApi, AzureSaasApi};
use ou_ee::cloud_marketplace_usage::months_in_period;
use ou_ee::governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::license::{LicenseProvider, TrustedLicenseKeyRing};
use ou_ee::marketplace::{CloudMarketplaceKind, ResolvedMarketplacePurchase};
use ou_ee::marketplace_api::{
    marketplace_http_client, GoogleCloudEndpoints, GoogleCloudMarketplaceApi,
    GoogleServiceAccountKey, MARKETPLACE_HTTP_TIMEOUT,
};
use ou_ee::pg_billing::{subscription_plans_from_env, EnterpriseBillingProvider};
use ou_ee::pg_license::PgLicenseStore;
use ou_ee::pg_marketplace::{LinkTarget, PgMarketplaceStore, PurchaseLink};
use ou_ee::plan_change_notices::{OperatorSlack, SubscriptionNotices};
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_notifications::project_messaging::{
    check_project_channel_gate_with_notice, register_auto_recharge_handler, ChannelGateOutcome,
    MessageForProject, PaidMessagingChannel,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::sms_or_call_auto_recharge::SmsOrCallAutoRecharge;
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{DeadlineReason, JobDeadline};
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
const GOOGLE_ACCOUNT: &str = "E-1234-ABCD-5678";
const GOOGLE_CONSUMER: &str = "project_number:998877665544";
const GOOGLE_SERVICE: &str = "oneuptime-cloud.endpoints.oneuptime-marketplace.cloud.goog";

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

/// Stand-ins for AWS Marketplace, Microsoft Marketplace, Microsoft Entra and Google
/// Cloud, and the adapters this server would make from its settings, sending to them.
struct Marketplaces {
    aws: FakeMarketplace,
    microsoft: FakeMarketplace,
    entra: FakeMarketplace,
    google: FakeMarketplace,
    adapters: Option<CloudMarketplaceAdapters>,
    /// The channel where the people who run the server read of subscriptions.
    slack: FakeMarketplace,
    notices: SubscriptionNotices,
}

async fn marketplaces() -> Fallible<Marketplaces> {
    let aws = FakeMarketplace::default();
    let microsoft = FakeMarketplace::default();
    let entra = FakeMarketplace::default();
    let google = FakeMarketplace::default();
    let http = marketplace_http_client(MARKETPLACE_HTTP_TIMEOUT);
    let google_key = service_account_key(
        &RsaKeyPair::generate(KeySize::Rsa2048)?,
        "marketplace@oneuptime-marketplace.iam.gserviceaccount.com",
    )?;
    let google_origin = google.serve().await?;
    let adapters = CloudMarketplaceAdapters {
        google_cloud: Some(GoogleCloudMarketplaceAdapter::new(
            GoogleCloudMarketplaceApi::new(
                http.clone(),
                "oneuptime-marketplace",
                GoogleServiceAccountKey::parse(&google_key).ok_or("a key")?,
                Some(GOOGLE_SERVICE.to_string()),
            )
            .with_endpoints(GoogleCloudEndpoints {
                token_url: format!("{google_origin}/token"),
                procurement_base_url: format!("{google_origin}/procurement/v1"),
                service_control_base_url: format!("{google_origin}/control/v1"),
            }),
            GOOGLE_SERVICE,
            format!("{GOOGLE_SERVICE}/usage_units"),
        )),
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
    let slack = FakeMarketplace::default();
    let notices = SubscriptionNotices {
        operator_slack: Some(OperatorSlack {
            webhook: slack.serve().await?,
            client: SlackClient::new("https://slack.test/api", false),
        }),
        ..SubscriptionNotices::default()
    };
    Ok(Marketplaces {
        aws,
        microsoft,
        entra,
        google,
        adapters: Some(adapters),
        slack,
        notices,
    })
}

impl Marketplaces {
    fn entra_answers_a_token(&self) {
        self.entra.answer_json(
            200,
            json!({ "token_type": "Bearer", "expires_in": 3599, "access_token": ENTRA_TOKEN }),
        );
    }

    fn google_answers_a_token(&self) {
        self.google.answer_json(
            200,
            json!({ "access_token": "ya29.token", "expires_in": 3599 }),
        );
    }

    fn executor(&mut self, pool: &PgPool, env: EnvSource) -> Fallible<EnterpriseJobExecutor> {
        executor(pool, env, self.adapters.take(), self.notices.clone())
    }

    /// What the operator read: of each change of a project's subscription, its status.
    async fn told(&self, count: usize) -> Vec<String> {
        let status = |text: String| {
            let status = text.split("*Subscription Status:* ").nth(1);
            status.unwrap_or_default().to_string()
        };
        let texts = self.slack.slack_texts(count).await;
        texts.into_iter().map(status).collect()
    }
}

fn executor(
    pool: &PgPool,
    env: EnvSource,
    adapters: Option<CloudMarketplaceAdapters>,
    notices: SubscriptionNotices,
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
    )
    .telling(notices);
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
    run_until(executor, job, JobDeadline::none()).await
}

/// [`run`], with the time the job has.
async fn run_until(
    executor: &EnterpriseJobExecutor,
    job: &str,
    deadline: JobDeadline,
) -> Result<(JobExecutionResult, WorkerJobContext), HandlerError> {
    // Every log line on, so what each one says is worked out as in production.
    ou_testkit::trace_everything();
    let spec = enterprise_job_catalog()
        .iter()
        .find(|spec| spec.name == job)
        .ok_or_else(|| HandlerError::Failed("no such job".to_string()))?;
    let context = WorkerJobContext::new(spec.name, spec.queue, json!({}), deadline);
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
    reporting_id: Option<&'a str>,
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
               "usageReportedUntil", "unreportedUsageInUSD", "isUsageMetered",
               "usageReportingId"
           )
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 0, $11, $12)"#,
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
    .bind(purchase.reporting_id)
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
        reporting_id: None,
        plan: None,
        status: "Active",
        project: Some(project),
        reported_until: Some(start_of_hour(Utc::now()) - ChronoDuration::hours(1)),
        is_usage_metered: true,
    }
}

/// A Google Cloud purchase - a buyer's procurement account - billing `project` through
/// its order in force.
fn google_purchase(project: Uuid) -> Purchase<'static> {
    Purchase {
        marketplace: "GoogleCloud",
        external_id: GOOGLE_ACCOUNT,
        customer: Some(GOOGLE_ACCOUNT),
        entitlement: Some("ent-1"),
        reporting_id: Some(GOOGLE_CONSUMER),
        plan: Some("pay-as-you-go"),
        ..aws_purchase(project)
    }
}

/// One order of the buyer's account, as the Procurement API lists it.
fn google_orders(state: &str) -> Value {
    json!({ "entitlements": [{
        "name": "providers/oneuptime-marketplace/entitlements/ent-1",
        "account": format!("providers/oneuptime-marketplace/accounts/{GOOGLE_ACCOUNT}"),
        "state": state,
        "plan": "pay-as-you-go",
        "productExternalName": GOOGLE_SERVICE,
        "usageReportingId": GOOGLE_CONSUMER,
        "createTime": "2026-12-01T00:00:00Z",
        "updateTime": "2026-12-17T00:00:00Z",
    }] })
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
    rows.iter()
        .map(|row| {
            Ok(StoredReport {
                id: row.try_get("_id")?,
                status: row.try_get("status")?,
                quantity: row.try_get("quantity")?,
                attempts: row.try_get("attempts")?,
                period_start: row.try_get("periodStart")?,
                period_end: row.try_get("periodEnd")?,
                external_report_id: row.try_get("externalReportId")?,
                last_error: row.try_get("lastError")?,
                breakdown: row
                    .try_get::<Option<Value>, _>("breakdown")?
                    .unwrap_or(Value::Null),
            })
        })
        .collect()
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
    Ok((row.try_get(0)?, row.try_get(1)?))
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
            Ok::<_, sqlx::Error>((
                row.try_get::<bool, _>(0)?,
                row.try_get::<Option<Uuid>, _>(1)?,
            ))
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
        row.try_get::<Option<DateTime<Utc>>, _>("usageReportedUntil")?,
        Some(report.period_end)
    );
    let carried: f64 = row.try_get("carried")?;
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
    assert_eq!(project_row.try_get::<Option<i32>, _>(0)?, Some(3));
    assert_eq!(project_row.try_get::<Option<i32>, _>(1)?, Some(2));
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
    assert_eq!(
        ou_runtime::app_metrics::access::MARKETPLACE_USAGE_REPORT_COUNT
            .sum_of(&[("marketplace.provider", "AWS"), ("outcome", "retry")]),
        1.0
    );

    let (result, _) = run(&executor, "Marketplace:ReportUsage").await?;
    assert_eq!(result.records_processed, 1);
    let sent = only_report(&pool, purchase).await?;
    assert_eq!(sent.id, waiting.id);
    assert_eq!(sent.status, "Reported");
    assert_eq!(sent.attempts, 2);
    assert_eq!(sent.last_error, None);
    assert_eq!(
        ou_runtime::app_metrics::access::MARKETPLACE_USAGE_REPORT_COUNT
            .sum_of(&[("marketplace.provider", "AWS"), ("outcome", "accepted")]),
        1.0
    );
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
    assert_eq!(row.try_get::<String, _>("status")?, "Cancelled");
    assert_eq!(
        row.try_get::<Option<String>, _>("externalState")?
            .as_deref(),
        Some("CANCELLED")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("externalOfferId")?
            .as_deref(),
        Some("offer-pay-as-you-go")
    );
    assert_eq!(
        project_statuses(&pool, project).await?,
        ("canceled".to_string(), "canceled".to_string())
    );
    assert_eq!(
        ou_runtime::app_metrics::access::MARKETPLACE_USAGE_REPORT_COUNT
            .sum_of(&[("marketplace.provider", "AWS"), ("outcome", "failed")]),
        1.0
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
    assert_eq!(
        ou_runtime::app_metrics::access::MARKETPLACE_USAGE_REPORT_COUNT
            .sum_of(&[("marketplace.provider", "AWS"), ("outcome", "expired")]),
        1.0
    );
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
async fn a_vercel_purchase_is_reported_at_once() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "Vercel", 1, Some(1)).await?;
    let vercel = seed_purchase(
        &pool,
        Purchase {
            marketplace: "Vercel",
            external_id: "5f3b1c52-7f0e-4f0f-9a55-0b5f8f0f3c11",
            customer: Some("icfg_vercel_installation"),
            entitlement: None,
            plan: None,
            ..aws_purchase(project)
        },
    )
    .await?;
    seed_telemetry(&pool, project, &staged_day(Utc::now()), 0.4, false).await?;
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
    for other in [
        &marketplaces.aws,
        &marketplaces.microsoft,
        &marketplaces.google,
    ] {
        assert!(other.seen().is_empty());
    }
    Ok(())
}

#[tokio::test]
async fn google_cloud_is_checked_then_reported_the_hour_against_the_order() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "GoogleCloud", 3, Some(2)).await?;
    let purchase = seed_purchase(&pool, google_purchase(project)).await?;
    seed_telemetry(&pool, project, &staged_day(Utc::now()), 1.5, false).await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.google_answers_a_token();
    marketplaces.google.answer_json(200, json!({}));
    marketplaces.google.answer_json(200, json!({}));

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 1);
    let report = only_report(&pool, purchase).await?;
    let units = expected_units(&report, 3.0, 2.0, 1.5);
    assert_eq!(i64::from(report.quantity), units);
    assert_eq!(report.status, "Reported");
    // Google counts the report by its own ID.
    assert_eq!(report.external_report_id, Some(report.id.to_string()));
    let seen = marketplaces.google.seen();
    let asked: Vec<&str> = seen.iter().map(|request| request.uri.as_str()).collect();
    assert_eq!(
        asked,
        vec![
            "/token".to_string(),
            format!("/control/v1/services/{GOOGLE_SERVICE}:check"),
            format!("/control/v1/services/{GOOGLE_SERVICE}:report"),
        ]
    );
    let operation = &seen[2].json()["operations"][0];
    assert_eq!(operation["operationId"], json!(report.id));
    assert_eq!(operation["consumerId"], json!(GOOGLE_CONSUMER));
    assert_eq!(
        operation["metricValueSets"],
        json!([{
            "metricName": format!("{GOOGLE_SERVICE}/usage_units"),
            "metricValues": [{ "int64Value": units.to_string() }],
        }])
    );
    assert_eq!(
        operation["userLabels"],
        json!({ "cloudmarketplace.googleapis.com/resource_name": project })
    );
    Ok(())
}

#[tokio::test]
async fn a_google_cloud_order_that_ended_is_billed_to_now_and_ends_its_project() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "GoogleCloud", 1, Some(0)).await?;
    seed_telemetry(&pool, project, &staged_day(Utc::now()), 2.0, false).await?;
    let purchase = seed_purchase(
        &pool,
        Purchase {
            reported_until: Some(start_of_hour(Utc::now())),
            ..google_purchase(project)
        },
    )
    .await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.google_answers_a_token();
    marketplaces
        .google
        .answer_json(200, google_orders("ENTITLEMENT_CANCELLED"));
    marketplaces.google.answer_json(200, json!({}));
    marketplaces.google.answer_json(200, json!({}));

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:SyncPurchases",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 1);
    let read = &marketplaces.google.seen()[1];
    assert_eq!(read.method, "GET");
    assert_eq!(
        read.uri,
        format!("/procurement/v1/providers/oneuptime-marketplace/entitlements?filter=account%3D{GOOGLE_ACCOUNT}")
    );
    let report = only_report(&pool, purchase).await?;
    assert_eq!(report.status, "Reported");
    assert_eq!(report.breakdown["isFinal"], json!(true));
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Cancelled");
    assert_eq!(
        row.try_get::<Option<String>, _>("externalState")?
            .as_deref(),
        Some("ENTITLEMENT_CANCELLED")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("externalOfferId")?
            .as_deref(),
        Some(GOOGLE_SERVICE)
    );
    assert_eq!(
        project_statuses(&pool, project).await?,
        ("canceled".to_string(), "canceled".to_string())
    );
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

/// A project set up from a purchase on AWS, Microsoft, Google Cloud or Vercel adds to its balances
/// on that bill (#17263): by hand, and by Auto Recharge when a text message, a call or OneUptime AI
/// finds them used up, and the message goes out. The next report has every amount, once. While the
/// purchase is not active there nothing is added, and the refusal names the marketplace to go to.
#[tokio::test]
async fn what_a_project_adds_to_its_balances_is_on_its_marketplaces_next_bill() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // Nobody answers there: no card is asked for anything.
    let stripe = StripeBillingProvider::new("sk_test_unused", Some("http://127.0.0.1:1".into()))?;
    let provider: Arc<dyn BillingProvider> = Arc::new(EnterpriseBillingProvider::new(
        Arc::new(stripe),
        pool.clone(),
        None,
        "https://oneuptime.example.com",
    ));
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let cache = Arc::new(LocalCacheBackend::new(64));
    let ai = AiBilling::new(
        Arc::new(PgAiStore::new(pool.clone(), Arc::clone(&service))),
        RechargeGuard::new(Arc::clone(&cache) as _, Arc::clone(&cache) as _),
        true,
        Some(Arc::new(BillingProviderAiCreditCharger::new(Arc::clone(
            &provider,
        )))),
    );
    let sms_or_call = Arc::new(SmsOrCallAutoRecharge::new(
        pool.clone(),
        service,
        provider,
        Arc::clone(&cache) as _,
        cache,
    ));
    register_auto_recharge_handler(Some(Arc::clone(&sms_or_call) as _));

    let buyer = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1, 1, 'buyer@acme.test', 'buyer')"#,
    )
    .bind(buyer)
    .execute(&pool)
    .await?;
    let plans = subscription_plans_from_env(&cloud_env());
    let growth = plans.by_id(GROWTH_MONTHLY).ok_or("the Growth plan")?;
    let store = PgMarketplaceStore::new(pool.clone());
    let said = |customer: &str, entitlement: Option<&str>, plan: Option<&str>| {
        let facts = MarketplacePurchaseFacts {
            external_customer_id: Some(customer.to_string()),
            external_entitlement_id: entitlement.map(str::to_string),
            external_plan_id: plan.map(str::to_string),
            ..MarketplacePurchaseFacts::default()
        };
        MarketplacePurchaseFacts {
            usage_reporting_id: (customer == GOOGLE_ACCOUNT).then(|| GOOGLE_CONSUMER.to_string()),
            ..facts
        }
    };
    let mut set_up = Vec::new();
    for (marketplace, name, external_id, facts) in [
        (
            CloudMarketplaceKind::Aws,
            "AWS Marketplace",
            LICENSE_ARN,
            said(BUYER_ACCOUNT, Some(AGREEMENT), None),
        ),
        (
            CloudMarketplaceKind::Azure,
            "Microsoft Marketplace",
            AZURE_SUBSCRIPTION,
            said("buyer-tenant", None, Some(AZURE_PLAN)),
        ),
        (
            CloudMarketplaceKind::GoogleCloud,
            "Google Cloud Marketplace",
            GOOGLE_ACCOUNT,
            said(GOOGLE_ACCOUNT, Some("ent-1"), Some("pay-as-you-go")),
        ),
        (
            CloudMarketplaceKind::Vercel,
            "Vercel Marketplace",
            "5f3b1c52-7f0e-4f0f-9a55-0b5f8f0f3c11",
            said("icfg_vercel_installation", None, None),
        ),
    ] {
        // The buyer arrives, and an hour ago chose a new project for the purchase to pay for.
        let bought = ResolvedMarketplacePurchase {
            external_subscription_id: external_id.to_string(),
            facts,
            status: Some(PurchaseStatus::Active),
        };
        store.record_claim(marketplace, &bought).await?;
        let on_record = store.find_purchase(marketplace, external_id).await?;
        let purchase_id = on_record.ok_or("the purchase")?.id;
        let project = store
            .link_to_project(PurchaseLink {
                purchase_id,
                marketplace,
                user_id: buyer,
                target: LinkTarget::New {
                    name: "Acme",
                    plan: growth,
                },
                facts: &bought.facts,
                now: start_of_hour(Utc::now()) - ChronoDuration::hours(1),
            })
            .await?;

        assert_eq!(sms_or_call.recharge_balance(project, 20.0).await?, 2_000);
        assert_eq!(ai.recharge_balance(project, 20.0).await?, 2_000);
        sqlx::query(
            r#"UPDATE "Project"
               SET "enableSmsNotifications" = TRUE, "enableCallNotifications" = TRUE,
                   "enableAutoRechargeSmsOrCallBalance" = TRUE,
                   "autoRechargeSmsOrCallByBalanceInUSD" = 25,
                   "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD" = 10,
                   "enableAutoRechargeAiBalance" = TRUE,
                   "autoAiRechargeByBalanceInUSD" = 30,
                   "autoRechargeAiWhenCurrentBalanceFallsInUSD" = 10
               WHERE "_id" = $1"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        for channel in [PaidMessagingChannel::Sms, PaidMessagingChannel::Call] {
            sqlx::query(
                r#"UPDATE "Project"
                   SET "smsOrCallCurrentBalanceInUSDCents" = 0, "aiCurrentBalanceInUSDCents" = 0
                   WHERE "_id" = $1"#,
            )
            .bind(project)
            .execute(&pool)
            .await?;
            let url = "https://oneuptime.example.com";
            let message = MessageForProject {
                channel,
                cost_cents: 5,
                should_charge: true,
                to: "+14155550100",
                said: None,
            };
            let page = check_project_channel_gate_with_notice(&pool, project, &message, None, url);
            assert_eq!(page.await?, ChannelGateOutcome::Allowed, "{name}");
        }
        assert_eq!(ai.recharge_if_balance_is_low(project, None).await?, 3_000);
        let charges: Vec<(String, String, f64, bool)> = sqlx::query_as(
            r#"SELECT "marketplace", "balanceType", "amountInUSD"::float8, "isAutomatic"
               FROM "MarketplaceCharge" WHERE "projectId" = $1 ORDER BY "createdAt""#,
        )
        .bind(project)
        .fetch_all(&pool)
        .await?;
        let charge = |balance: &str, amount: f64, is_automatic: bool| {
            let marketplace = marketplace.as_db_str().to_string();
            (marketplace, balance.to_string(), amount, is_automatic)
        };
        assert_eq!(
            charges,
            [
                charge("SmsOrCall", 20.0, false),
                charge("AI", 20.0, false),
                charge("SmsOrCall", 25.0, true),
                charge("SmsOrCall", 25.0, true),
                charge("AI", 30.0, true),
            ]
        );
        set_up.push((marketplace, name, bought, purchase_id, project));
    }

    let mut marketplaces = marketplaces().await?;
    let recorded = json!({ "Status": "Success", "MeteringRecordId": "mr-0001" });
    marketplaces
        .aws
        .answer_json(200, json!({ "Results": [recorded] }));
    marketplaces.entra_answers_a_token();
    let accepted = json!({ "status": "Accepted", "usageEventId": "ue-0001" });
    marketplaces
        .microsoft
        .answer_json(200, json!({ "result": [accepted], "count": 1 }));
    marketplaces.google_answers_a_token();
    marketplaces.google.answer_json(200, json!({}));
    marketplaces.google.answer_json(200, json!({}));
    let executor = marketplaces.executor(&pool, cloud_env())?;
    for _ in 0..2 {
        let (_, context) = run(&executor, "Marketplace:ReportUsage").await?;
        assert!(!context.report.has_failed());
    }
    for (marketplace, name, bought, purchase_id, project) in set_up {
        // The plan's trial has just begun, so the balances are all there is to pay.
        let report = only_report(&pool, purchase_id).await?;
        assert_eq!(report.status, "Reported", "{name}");
        assert_eq!(report.quantity, 12_000, "{name}");
        for (part, amount) in [
            ("smsOrCallBalanceInUSD", 70.0),
            ("aiBalanceInUSD", 50.0),
            ("chargesInUSD", 120.0),
        ] {
            assert_eq!(report.breakdown[part], json!(amount), "{name}: {part}");
        }

        let suspended = ResolvedMarketplacePurchase {
            status: Some(PurchaseStatus::Suspended),
            ..bought
        };
        store.record_claim(marketplace, &suspended).await?;
        let refusal = DbError::BadData(format!(
            "This project is billed through {name}, and its subscription there is not active. Resolve it on {name}, then try again."
        ));
        let by_hand = sms_or_call.recharge_balance(project, 20.0).await;
        assert_eq!(by_hand, Err(refusal.clone()));
        assert_eq!(ai.recharge_balance(project, 20.0).await, Err(refusal));
    }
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
async fn telemetry_staged_in_the_trial_is_waived_and_seats_are_free_until_it_ends() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 4, Some(2)).await?;
    sqlx::query(r#"UPDATE "Project" SET "trialEndsAt" = $2 WHERE _id = $1"#)
        .bind(project)
        .bind(Utc::now() + ChronoDuration::days(3))
        .execute(&pool)
        .await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    let telemetry = seed_telemetry(&pool, project, &staged_day(Utc::now()), 9.0, false).await?;
    let mut marketplaces = marketplaces().await?;

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 1);
    // Nothing to bill: no report, and none sent.
    assert!(reports(&pool, purchase).await?.is_empty());
    assert!(marketplaces.aws.seen().is_empty());
    // The hour is done with, and the telemetry is never billed.
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(
        row.try_get::<Option<DateTime<Utc>>, _>("usageReportedUntil")?,
        Some(start_of_hour(Utc::now()))
    );
    let claimed: bool = sqlx::query_scalar(
        r#"SELECT "isReportedToBillingProvider" FROM "TelemetryUsageBilling" WHERE _id = $1"#,
    )
    .bind(telemetry)
    .fetch_one(&pool)
    .await?;
    assert!(claimed);
    Ok(())
}

/// A usage report of `purchase` ended at `period_end`, in `status`.
async fn seed_report(
    pool: &PgPool,
    purchase: Uuid,
    project: Uuid,
    period_end: DateTime<Utc>,
    status: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "MarketplaceUsageReport" (
               _id, version, "marketplaceSubscriptionId", "projectId", marketplace,
               "periodStart", "periodEnd", quantity, status, attempts
           )
           VALUES ($1, 1, $2, $3, 'AWS', $4, $5, 120, $6, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(purchase)
    .bind(project)
    .bind(period_end - ChronoDuration::minutes(30))
    .bind(period_end)
    .bind(status)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_report_waiting_for_a_purchase_that_ended_is_still_sent() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    let ended = seed_purchase(
        &pool,
        Purchase {
            status: "Cancelled",
            ..aws_purchase(project)
        },
    )
    .await?;
    let hour = start_of_hour(Utc::now());
    seed_report(&pool, ended, project, hour, "Pending").await?;
    // Another one waits for a purchase deleted since: nobody is billed for it.
    let deleted = seed_purchase(
        &pool,
        Purchase {
            external_id: "arn:aws:license-manager::294406891311:license:l-deleted",
            ..aws_purchase(project)
        },
    )
    .await?;
    seed_report(&pool, deleted, project, hour, "Pending").await?;
    sqlx::query(r#"UPDATE "MarketplaceSubscription" SET "deletedAt" = NOW() WHERE _id = $1"#)
        .bind(deleted)
        .execute(&pool)
        .await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.aws.answer_json(
        200,
        json!({ "Results": [{ "Status": "Success", "MeteringRecordId": "mr-late" }] }),
    );

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 1);
    let sent = only_report(&pool, ended).await?;
    assert_eq!(sent.status, "Reported");
    assert_eq!(sent.external_report_id.as_deref(), Some("mr-late"));
    assert_eq!(only_report(&pool, deleted).await?.status, "Pending");
    assert_eq!(marketplaces.aws.seen().len(), 1);
    Ok(())
}

#[tokio::test]
async fn aws_gets_one_report_an_hour_and_the_next_one_waits() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // Billed to half past the last hour, when it was suspended, then resumed.
    let half_past = start_of_hour(Utc::now()) - ChronoDuration::minutes(30);
    let project = seed_project(&pool, "AWS", 5, Some(0)).await?;
    let purchase = seed_purchase(
        &pool,
        Purchase {
            reported_until: Some(half_past),
            ..aws_purchase(project)
        },
    )
    .await?;
    seed_report(&pool, purchase, project, half_past, "Reported").await?;
    let mut marketplaces = marketplaces().await?;

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 1);
    // A second record of the hour would be refused as a duplicate: the next hour's bills it.
    assert_eq!(reports(&pool, purchase).await?.len(), 1);
    assert!(marketplaces.aws.seen().is_empty());
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(
        row.try_get::<Option<DateTime<Utc>>, _>("usageReportedUntil")?,
        Some(half_past)
    );
    Ok(())
}

#[tokio::test]
async fn a_run_out_of_time_leaves_the_rest_to_the_next_one() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    let mut marketplaces = marketplaces().await?;
    let over = JobDeadline::none();
    over.end(DeadlineReason::Timeout("time is up".to_string()));
    let (result, context) = run_until(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
        over,
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 0);
    assert!(reports(&pool, purchase).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_purchase_of_a_marketplace_not_set_up_here_is_left_as_it_is() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    // This server's own settings name no marketplace.
    let executor = executor(&pool, cloud_env(), None, SubscriptionNotices::default())?;
    for job in ["Marketplace:ReportUsage", "Marketplace:SyncPurchases"] {
        let (result, context) = run(&executor, job).await?;
        assert!(!context.report.has_failed());
        assert_eq!(result.records_processed, 1);
    }
    assert!(reports(&pool, purchase).await?.is_empty());
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Active");
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("lastSyncedAt")?
        .is_none());
    Ok(())
}

#[tokio::test]
async fn a_purchase_or_a_project_deleted_meanwhile_is_not_billed() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let mut purchases = Vec::new();
    for external_id in [
        LICENSE_ARN,
        "arn:aws:license-manager::294406891311:license:l-second",
    ] {
        let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
        seed_telemetry(&pool, project, &staged_day(Utc::now()), 1.0, false).await?;
        purchases.push(
            seed_purchase(
                &pool,
                Purchase {
                    external_id,
                    ..aws_purchase(project)
                },
            )
            .await?,
        );
    }
    // Whichever purchase is reported first, the other is deleted while it is.
    sqlx::query(
        r#"CREATE FUNCTION delete_the_other() RETURNS trigger AS $$
           BEGIN
             UPDATE "MarketplaceSubscription" SET "deletedAt" = NOW()
             WHERE marketplace = 'AWS' AND _id <> NEW."marketplaceSubscriptionId";
             RETURN NULL;
           END $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER delete_the_other AFTER INSERT ON "MarketplaceUsageReport"
           FOR EACH ROW EXECUTE FUNCTION delete_the_other()"#,
    )
    .execute(&pool)
    .await?;
    // A third one's project is gone.
    let gone = seed_project(&pool, "Vercel", 1, Some(0)).await?;
    let without_project = seed_purchase(
        &pool,
        Purchase {
            marketplace: "Vercel",
            external_id: "5f3b1c52-7f0e-4f0f-9a55-0b5f8f0f3c11",
            ..aws_purchase(gone)
        },
    )
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = NOW() WHERE _id = $1"#)
        .bind(gone)
        .execute(&pool)
        .await?;
    let mut marketplaces = marketplaces().await?;

    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 3);
    let mut written = Vec::new();
    for purchase in purchases {
        written.push(reports(&pool, purchase).await?.len());
    }
    written.sort_unstable();
    assert_eq!(written, vec![0, 1]);
    assert!(reports(&pool, without_project).await?.is_empty());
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
    assert_eq!(row.try_get::<String, _>("status")?, "Cancelled");
    assert_eq!(
        row.try_get::<Option<String>, _>("externalState")?
            .as_deref(),
        Some("Unsubscribed")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("externalOfferId")?
            .as_deref(),
        Some("oneuptime-cloud")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("externalCustomerId")?
            .as_deref(),
        Some("acme-tenant")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("purchaserEmail")?
            .as_deref(),
        Some("buyer@acme.test")
    );
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("lastSyncedAt")?
        .is_some());
    let details: Value = row
        .try_get::<Option<Value>, _>("details")?
        .unwrap_or(Value::Null);
    assert_eq!(details["termUnit"], json!("P1M"));
    assert_eq!(details["beneficiaryEmail"], json!("ops@acme.test"));
    assert_eq!(
        project_statuses(&pool, project).await?,
        ("canceled".to_string(), "canceled".to_string())
    );
    assert_eq!(marketplaces.told(1).await, ["canceled"]);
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
            reported_until: Some(Utc::now() - ChronoDuration::days(5)),
            ..aws_purchase(project)
        },
    )
    .await?;
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription" SET "unreportedUsageInUSD" = 0.0075 WHERE _id = $1"#,
    )
    .bind(purchase)
    .execute(&pool)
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

    let before_sync = Utc::now() - ChronoDuration::seconds(2);
    let (result, context) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:SyncPurchases",
    )
    .await?;
    assert!(!context.report.has_failed());
    assert_eq!(result.records_processed, 2);
    assert_eq!(marketplaces.aws.seen().len(), 1);
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Active");
    assert!(
        row.try_get::<Option<DateTime<Utc>>, _>("usageReportedUntil")?
            .is_some_and(|at| at >= before_sync),
        "reinstated purchase should advance usageReportedUntil to now (#16295)"
    );
    assert_eq!(row.try_get::<f64, _>("carried")?, 0.0);
    assert_eq!(
        project_statuses(&pool, project).await?,
        ("active".to_string(), "active".to_string())
    );
    // Told once: of the purchase nobody linked there is nothing to tell.
    assert_eq!(marketplaces.told(1).await, ["active"]);
    // An hourly usage run right after reinstatement bills nothing across the 5-day suspended gap.
    let (_, report_ctx) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert!(!report_ctx.report.has_failed());
    assert!(reports(&pool, purchase).await?.is_empty());

    // A routine sync on an already-Active purchase keeps its usage cursor and carried cents.
    let active_cursor = Utc::now() - ChronoDuration::minutes(25);
    sqlx::query(
        r#"UPDATE "MarketplaceSubscription"
           SET "usageReportedUntil" = $2, "unreportedUsageInUSD" = 0.0061
           WHERE _id = $1"#,
    )
    .bind(purchase)
    .bind(active_cursor)
    .execute(&pool)
    .await?;
    marketplaces.aws.answer_json(
        200,
        json!({ "agreementId": AGREEMENT, "status": "ACTIVE", "proposalSummary": { "offerId": "offer-1" } }),
    );
    let (_, resync_ctx) = run(
        &marketplaces.executor(&pool, cloud_env())?,
        "Marketplace:SyncPurchases",
    )
    .await?;
    assert!(!resync_ctx.report.has_failed());
    let still_active = purchase_row(&pool, purchase).await?;
    assert_eq!(
        still_active
            .try_get::<Option<DateTime<Utc>>, _>("usageReportedUntil")?
            .map(|at| at.timestamp()),
        Some(active_cursor.timestamp())
    );
    assert!((still_active.try_get::<f64, _>("carried")? - 0.0061).abs() < 1e-6);

    let untouched = purchase_row(&pool, unread).await?;
    assert_eq!(untouched.try_get::<String, _>("status")?, "Pending");
    assert!(untouched
        .try_get::<Option<DateTime<Utc>>, _>("lastSyncedAt")?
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
    // A purchase that could not be read back records a partial job failure so health
    // surfaces it, while leaving the purchase Active for the next day's run.
    assert!(context.report.has_failed());
    let failure = context
        .report
        .into_failure()
        .ok_or("expected partial failure")?;
    assert!(
        failure
            .to_string()
            .contains("Microsoft Marketplace API request failed (GET "),
        "{failure}"
    );
    assert_eq!(result.records_processed, 0);
    assert!(
        result.summary.contains(
            "1 could not be read, the first: Microsoft Marketplace API request failed (GET "
        ),
        "{}",
        result.summary
    );
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Active");
    Ok(())
}

#[tokio::test]
async fn a_purchase_read_back_unchanged_changes_nothing_but_when_it_was_read() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    let mut marketplaces = marketplaces().await?;
    let active = json!({ "agreementId": AGREEMENT, "status": "ACTIVE" });
    marketplaces.aws.answer_json(200, active);
    let executor = marketplaces.executor(&pool, cloud_env())?;
    run(&executor, "Marketplace:SyncPurchases").await?;
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Active");
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("lastSyncedAt")?
        .is_some());
    assert_eq!(
        project_statuses(&pool, project).await?,
        ("active".to_string(), "active".to_string())
    );

    // The project pays Stripe since: its purchase ending does not end it.
    sqlx::query(r#"UPDATE "Project" SET "billingMarketplace" = NULL WHERE _id = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    let cancelled = json!({ "agreementId": AGREEMENT, "status": "CANCELLED" });
    marketplaces.aws.answer_json(200, cancelled);
    run(&executor, "Marketplace:SyncPurchases").await?;
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Cancelled");
    assert_eq!(
        project_statuses(&pool, project).await?,
        ("active".to_string(), "active".to_string())
    );
    Ok(())
}

/// The daily read-back gives a project the status of the purchase that bills it, where a server
/// left it with another (#17593): nothing the marketplace says would, as the purchase has its
/// status already. A project that cannot be written is found again by the next day's run.
#[tokio::test]
async fn a_project_left_behind_takes_the_status_of_its_purchase_within_a_day() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let both = |status: &str| (status.to_string(), status.to_string());
    let mut projects = Vec::new();
    for (purchases, before, after) in [
        (vec!["Cancelled"], both("active"), both("canceled")),
        (vec!["Active"], both("unpaid"), both("active")),
        (
            vec!["Suspended"],
            ("unpaid".to_string(), "active".to_string()),
            both("unpaid"),
        ),
        // The one in force bills it, whatever became of another.
        (vec!["Cancelled", "Active"], both("active"), both("active")),
        // No status a marketplace's purchase has here.
        (vec!["Refunded"], both("active"), both("active")),
    ] {
        let project = seed_project(&pool, "AWS", 0, Some(0)).await?;
        sqlx::query(
            r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = $2,
                   "paymentProviderMeteredSubscriptionStatus" = $3 WHERE _id = $1"#,
        )
        .bind(project)
        .bind(&before.0)
        .bind(&before.1)
        .execute(&pool)
        .await?;
        for status in purchases {
            // Without an agreement, AWS cannot be asked about it.
            let purchase = Purchase {
                external_id: &format!("arn:aws:license-manager::1:license:{status}-{project}"),
                entitlement: None,
                status,
                ..aws_purchase(project)
            };
            seed_purchase(&pool, purchase).await?;
        }
        projects.push((project, before, after));
    }
    // One that pays Stripe since.
    let paid = seed_project(&pool, "AWS", 0, Some(0)).await?;
    seed_purchase(
        &pool,
        Purchase {
            status: "Cancelled",
            ..aws_purchase(paid)
        },
    )
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "billingMarketplace" = NULL WHERE _id = $1"#)
        .bind(paid)
        .execute(&pool)
        .await?;
    projects.push((paid, both("active"), both("active")));

    let mut marketplaces = marketplaces().await?;
    let executor = marketplaces.executor(&pool, cloud_env())?;
    refuse(&pool, "Project", "UPDATE", "not now").await?;
    let (_, context) = run(&executor, "Marketplace:SyncPurchases").await?;
    assert!(!context.report.has_failed());
    for (project, before, _) in &projects {
        assert_eq!(&project_statuses(&pool, *project).await?, before);
    }
    sqlx::query("DROP FUNCTION refuse_UPDATE() CASCADE")
        .execute(&pool)
        .await?;

    let written = || {
        sqlx::query_scalar::<_, DateTime<Utc>>(r#"SELECT "updatedAt" FROM "Project" ORDER BY _id"#)
            .fetch_all(&pool)
    };
    let mut writes = Vec::new();
    for _ in 0..2 {
        run(&executor, "Marketplace:SyncPurchases").await?;
        for (project, _, after) in &projects {
            assert_eq!(&project_statuses(&pool, *project).await?, after);
        }
        writes.push(written().await?);
    }
    assert_eq!(writes[0], writes[1], "nothing is left to write");
    let mut told = marketplaces.told(3).await;
    told.sort();
    assert_eq!(told, ["active", "canceled", "unpaid"]);
    assert!(marketplaces.aws.seen().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_purchase_ends_even_when_its_last_usage_cannot_be_billed() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let cancelled = json!({ "agreementId": AGREEMENT, "status": "CANCELLED" });
    // Its hour has a report already: what it used since cannot have another.
    // The hour a report is filed in turns a minute past the clock's: not during this test.
    while Utc::now().minute() == 0 && Utc::now().second() > 40 {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    let moment = Utc::now() - ChronoDuration::seconds(1);
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    let purchase = seed_purchase(
        &pool,
        Purchase {
            reported_until: Some(moment),
            ..aws_purchase(project)
        },
    )
    .await?;
    seed_report(&pool, purchase, project, moment, "Reported").await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.aws.answer_json(200, cancelled.clone());
    let executor = marketplaces.executor(&pool, cloud_env())?;
    let (_, context) = run(&executor, "Marketplace:SyncPurchases").await?;
    assert!(!context.report.has_failed());
    assert_eq!(reports(&pool, purchase).await?.len(), 1);
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Cancelled");

    // Another one's last report cannot be written.
    let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
    seed_telemetry(&pool, project, &staged_day(Utc::now()), 1.0, false).await?;
    let purchase = seed_purchase(
        &pool,
        Purchase {
            external_id: "arn:aws:license-manager::294406891311:license:l-second",
            ..aws_purchase(project)
        },
    )
    .await?;
    refuse(
        &pool,
        "MarketplaceUsageReport",
        "INSERT",
        "the disk is full",
    )
    .await?;
    marketplaces.aws.answer_json(200, cancelled);
    let (_, context) = run(&executor, "Marketplace:SyncPurchases").await?;
    assert!(!context.report.has_failed());
    assert!(reports(&pool, purchase).await?.is_empty());
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(row.try_get::<String, _>("status")?, "Cancelled");
    assert_eq!(
        project_statuses(&pool, project).await?,
        ("canceled".to_string(), "canceled".to_string())
    );
    Ok(())
}

#[tokio::test]
async fn a_buyer_aws_no_longer_bills_stays_as_it_is_until_the_purchase_can_be_read() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // One whose agreement AWS does not tell, and one bought without any.
    for (entitlement, answer) in [(Some(AGREEMENT), Some(500)), (None, None)] {
        let project = seed_project(&pool, "AWS", 1, Some(0)).await?;
        seed_telemetry(&pool, project, &staged_day(Utc::now()), 2.0, false).await?;
        let external_id = format!("arn:aws:license-manager::294406891311:license:l-{project}");
        let purchase = seed_purchase(
            &pool,
            Purchase {
                external_id: &external_id,
                entitlement,
                ..aws_purchase(project)
            },
        )
        .await?;
        let mut marketplaces = marketplaces().await?;
        marketplaces.aws.answer_json(
            200,
            json!({ "Results": [{ "Status": "CustomerNotSubscribed" }] }),
        );
        if let Some(status) = answer {
            marketplaces.aws.answer(status, "Internal error");
        }
        let (_, context) = run(
            &marketplaces.executor(&pool, cloud_env())?,
            "Marketplace:ReportUsage",
        )
        .await?;
        assert!(!context.report.has_failed());
        assert_eq!(only_report(&pool, purchase).await?.status, "Failed");
        let row = purchase_row(&pool, purchase).await?;
        assert_eq!(row.try_get::<String, _>("status")?, "Active");
    }
    Ok(())
}

/// Makes the database refuse every `statement` on `table` (a trigger raising `words`).
async fn refuse(pool: &PgPool, table: &str, statement: &str, words: &str) -> TestResult {
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"CREATE FUNCTION refuse_{statement}() RETURNS trigger AS $$
           BEGIN RAISE EXCEPTION '{words}'; END $$ LANGUAGE plpgsql"#
    )))
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"CREATE TRIGGER refuse_{statement} BEFORE {statement} ON "{table}"
           FOR EACH ROW EXECUTE FUNCTION refuse_{statement}()"#
    )))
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
        row.try_get::<Option<DateTime<Utc>>, _>("usageReportedUntil")?,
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

// ============================================================================
// A project deleted while a marketplace bills it (`ProjectBillingHooks`)
// ============================================================================

/// The records' service of OneUptime Cloud, selling through the marketplaces of `adapters`,
/// with its billing hooks and report locks in `semaphore`.
fn billing_service(
    pool: &PgPool,
    adapters: CloudMarketplaceAdapters,
    semaphore: Arc<Semaphore>,
) -> Fallible<PgService> {
    let runtime = Arc::new(BillingHookRuntimeCell::new(BillingHookRuntime {
        is_billing_enabled: true,
        pool: Some(pool.clone()),
        provider: None,
        cache: Some(Arc::new(LocalCacheBackend::new(64))),
        semaphore,
        plans: subscription_plans_from_env(&cloud_env()),
        marketplace_adapters: Arc::new(adapters),
        ..BillingHookRuntime::default()
    }));
    let mut hooks = PgHookRegistry::new();
    register_billing_model_hooks(&mut hooks, runtime)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// Deletes `project` as the Dashboard's delete reaches the records' service.
async fn delete_project(service: &PgService, pool: &PgPool, project: Uuid) -> TestResult {
    let table = find_table("Project").ok_or("the Project table")?;
    let mut query = serde_json::Map::new();
    query.insert("_id".to_string(), json!(project.to_string()));
    service
        .delete_by(table, DeleteBy::new(query, InteractionProps::root()))
        .await?;
    let left: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Project" WHERE _id = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_one(pool)
    .await?;
    assert_eq!(left, 0, "the project is deleted");
    Ok(())
}

/// The project the purchase pays for now, and its status.
async fn purchase_link(pool: &PgPool, purchase: Uuid) -> Fallible<(Option<Uuid>, String)> {
    Ok(sqlx::query_as(
        r#"SELECT "projectId", status FROM "MarketplaceSubscription" WHERE _id = $1"#,
    )
    .bind(purchase)
    .fetch_one(pool)
    .await?)
}

/// Waits, a few seconds at most, until AWS has been sent `count` requests.
async fn aws_sent(marketplaces: &Marketplaces, count: usize) -> Fallible<Vec<Seen>> {
    for _ in 0..100 {
        let seen = marketplaces.aws.seen();
        if seen.len() >= count {
            return Ok(seen);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Err(format!("AWS was sent {:?}", marketplaces.aws.seen()).into())
}

/// Deleting a project AWS bills writes down what it used since the last hourly report - its
/// people and monitors for the part of the hour, its staged telemetry and its top-ups - in
/// one final report before the project goes, sends it once the delete has moved on, and
/// frees the purchase: still active on AWS, linked to no project, billed no more
/// (`MarketplaceUsageReporter.reportFinalUsageOfProject`, `MarketplacePurchases.unlinkProject`).
#[tokio::test]
async fn a_deleted_projects_last_usage_is_billed_and_its_purchase_freed() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 2, None).await?;
    seed_monitors(&pool, project).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    seed_telemetry(&pool, project, &staged_day(Utc::now()), 0.5, false).await?;
    let top_up = seed_top_up(&pool, purchase, project, "AWS", "SMSOrCall", 5.0).await?;
    let mut marketplaces = marketplaces().await?;
    marketplaces.aws.answer_json(
        200,
        json!({ "Results": [{ "Status": "Success", "MeteringRecordId": "mr-final" }] }),
    );
    let service = billing_service(
        &pool,
        marketplaces.adapters.take().ok_or("adapters")?,
        Arc::new(Semaphore::in_process()),
    )?;
    let before = Utc::now();

    delete_project(&service, &pool, project).await?;

    // Written before the project went: the part of the hour so far, and what was bought.
    let report = only_report(&pool, purchase).await?;
    assert_eq!(
        report.breakdown["isFinal"],
        json!(true),
        "{}",
        report.breakdown
    );
    assert_eq!(report.breakdown["seats"], json!(2.0));
    assert_eq!(report.breakdown["activeMonitors"], json!(2.0));
    assert_eq!(report.breakdown["telemetryRows"], json!(1));
    assert_eq!(report.breakdown["charges"], json!(1));
    assert!(report.period_end >= before && report.period_end <= Utc::now());
    assert_eq!(
        i64::from(report.quantity),
        expected_units(&report, 2.0, 2.0, 5.5)
    );
    let charged: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "marketplaceUsageReportId" FROM "MarketplaceCharge" WHERE _id = $1"#,
    )
    .bind(top_up)
    .fetch_one(&pool)
    .await?;
    assert_eq!(charged, Some(report.id));
    // Freed: still active on AWS, linked to nothing, billed up to the delete.
    assert_eq!(
        purchase_link(&pool, purchase).await?,
        (None, "Active".to_string())
    );
    let row = purchase_row(&pool, purchase).await?;
    assert_eq!(
        row.try_get::<Option<DateTime<Utc>>, _>("usageReportedUntil")?,
        Some(report.period_end)
    );
    // Sent after: one record, filed in the hour the report ends in.
    let seen = aws_sent(&marketplaces, 1).await?;
    assert_eq!(seen.len(), 1);
    assert_eq!(aws_record(&seen[0])["Quantity"], json!(report.quantity));
    assert_eq!(
        aws_record(&seen[0])["Timestamp"],
        json!((report.period_end - ChronoDuration::seconds(60)).timestamp())
    );
    for _ in 0..100 {
        if only_report(&pool, purchase).await?.status == "Reported" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let sent = only_report(&pool, purchase).await?;
    assert_eq!(
        (sent.status.as_str(), sent.external_report_id.as_deref()),
        ("Reported", Some("mr-final"))
    );

    // The hourly report bills the purchase no more.
    let (result, _) = run(
        &executor(&pool, cloud_env(), None, SubscriptionNotices::default())?,
        "Marketplace:ReportUsage",
    )
    .await?;
    assert_eq!(result.records_processed, 0);
    assert_eq!(reports(&pool, purchase).await?.len(), 1);
    Ok(())
}

/// Nothing is reported for a project paid by card, for one whose purchase does not bill it
/// now, or for one billed by a marketplace this server does not sell through; every deleted
/// project's purchase is freed all the same.
#[tokio::test]
async fn a_deleted_project_no_marketplace_bills_now_is_reported_for_nothing() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let card = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1, 1, 'Card', 'card')"#,
    )
    .bind(card)
    .execute(&pool)
    .await?;
    let suspended = seed_project(&pool, "AWS", 1, Some(1)).await?;
    let suspended_purchase = seed_purchase(
        &pool,
        Purchase {
            external_id: "arn:aws:license-manager::1:license:l-suspended",
            status: "Suspended",
            ..aws_purchase(suspended)
        },
    )
    .await?;
    let elsewhere = seed_project(&pool, "AWS", 1, Some(1)).await?;
    let elsewhere_purchase = seed_purchase(&pool, aws_purchase(elsewhere)).await?;
    let marketplaces = marketplaces().await?;
    // A server that sells through Microsoft only.
    let service = billing_service(
        &pool,
        CloudMarketplaceAdapters::default(),
        Arc::new(Semaphore::in_process()),
    )?;
    for project in [card, suspended, elsewhere] {
        delete_project(&service, &pool, project).await?;
    }
    for purchase in [suspended_purchase, elsewhere_purchase] {
        assert!(reports(&pool, purchase).await?.is_empty());
        assert_eq!(purchase_link(&pool, purchase).await?.0, None);
    }
    assert_eq!(
        purchase_link(&pool, suspended_purchase).await?.1,
        "Suspended"
    );
    assert!(marketplaces.aws.seen().is_empty());
    Ok(())
}

/// A delete never fails because of its project's last usage: a report that cannot be
/// written, a purchase whose freeing the database refuses, and the hourly report holding the
/// purchase's lock are each logged, and the project is deleted.
#[tokio::test]
async fn a_last_usage_that_cannot_be_billed_never_stops_the_delete() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    ou_testkit::trace_everything();
    let semaphore = Arc::new(Semaphore::in_process());

    // The hourly report holds the purchase's lock for as long as the delete waits for it.
    let waited = seed_project(&pool, "AWS", 1, Some(1)).await?;
    let waited_purchase = seed_purchase(&pool, aws_purchase(waited)).await?;
    let held = semaphore
        .lock(LockRequest {
            lock_timeout: Some(std::time::Duration::from_secs(120)),
            ..LockRequest::new("marketplace-usage-report", waited_purchase.to_string())
        })
        .await?;
    let mut marketplaces = marketplaces().await?;
    let service = billing_service(
        &pool,
        marketplaces.adapters.take().ok_or("adapters")?,
        Arc::clone(&semaphore),
    )?;
    delete_project(&service, &pool, waited).await?;
    assert!(reports(&pool, waited_purchase).await?.is_empty());
    assert_eq!(purchase_link(&pool, waited_purchase).await?.0, None);
    semaphore.release(&held).await?;

    // The report cannot be written, and the purchase cannot be freed.
    let refused = seed_project(&pool, "AWS", 1, Some(1)).await?;
    let refused_purchase = seed_purchase(
        &pool,
        Purchase {
            external_id: "arn:aws:license-manager::1:license:l-refused",
            ..aws_purchase(refused)
        },
    )
    .await?;
    refuse(
        &pool,
        "MarketplaceUsageReport",
        "INSERT",
        "The report cannot be written.",
    )
    .await?;
    refuse(
        &pool,
        "MarketplaceSubscription",
        "UPDATE",
        "The purchase cannot be freed.",
    )
    .await?;
    delete_project(&service, &pool, refused).await?;
    assert!(reports(&pool, refused_purchase).await?.is_empty());
    assert_eq!(
        purchase_link(&pool, refused_purchase).await?.0,
        Some(refused)
    );
    assert!(marketplaces.aws.seen().is_empty());
    Ok(())
}

/// A purchase that stopped billing the project while the delete waited for its report lock
/// - a webhook ended it - is read again under the lock and reported for nothing.
#[tokio::test]
async fn a_purchase_ended_while_the_delete_waited_is_reported_for_nothing() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool, "AWS", 1, Some(1)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    let semaphore = Arc::new(Semaphore::in_process());
    let held = semaphore
        .lock(LockRequest {
            lock_timeout: Some(std::time::Duration::from_secs(120)),
            ..LockRequest::new("marketplace-usage-report", purchase.to_string())
        })
        .await?;
    let mut marketplaces = marketplaces().await?;
    let service = Arc::new(billing_service(
        &pool,
        marketplaces.adapters.take().ok_or("adapters")?,
        Arc::clone(&semaphore),
    )?);
    let deleting = tokio::spawn({
        let service = Arc::clone(&service);
        let pool = pool.clone();
        async move {
            delete_project(&service, &pool, project)
                .await
                .map_err(|err| err.to_string())
        }
    });
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    sqlx::query(r#"UPDATE "MarketplaceSubscription" SET status = 'Cancelled' WHERE _id = $1"#)
        .bind(purchase)
        .execute(&pool)
        .await?;
    semaphore.release(&held).await?;
    deleting.await??;
    assert!(reports(&pool, purchase).await?.is_empty());
    assert_eq!(
        purchase_link(&pool, purchase).await?,
        (None, "Cancelled".to_string())
    );
    assert!(marketplaces.aws.seen().is_empty());
    Ok(())
}

/// Valkey not reached for the purchase's report lock when its project is deleted: what the
/// project used since its last report cannot be billed, which is said, and the project is
/// deleted and its purchase freed all the same.
#[tokio::test]
async fn a_report_lock_valkey_cannot_give_never_stops_the_delete() -> TestResult {
    let Ok(url) = std::env::var("OU_TEST_VALKEY_URL") else {
        return Ok(());
    };
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    ou_testkit::trace_everything();
    let client = fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?)
        .with_performance_config(|performance| {
            performance.default_command_timeout = std::time::Duration::from_millis(300);
        })
        .build()?;
    client.init().await?;
    client.quit().await?;
    let project = seed_project(&pool, "AWS", 1, Some(1)).await?;
    let purchase = seed_purchase(&pool, aws_purchase(project)).await?;
    let mut marketplaces = marketplaces().await?;
    let service = billing_service(
        &pool,
        marketplaces.adapters.take().ok_or("adapters")?,
        Arc::new(Semaphore::new(client)),
    )?;
    delete_project(&service, &pool, project).await?;
    assert!(reports(&pool, purchase).await?.is_empty());
    assert_eq!(
        purchase_link(&pool, purchase).await?,
        (None, "Active".to_string())
    );
    assert!(marketplaces.aws.seen().is_empty());
    Ok(())
}
