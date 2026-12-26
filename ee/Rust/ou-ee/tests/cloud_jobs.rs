//! Two hourly jobs of OneUptime Cloud on a live PostgreSQL, with a stand-in for Stripe: the daily
//! pass over every subscription (`PaymentProvider:CheckSubscriptionStatus`), and the users each
//! license counts (`EnterpriseLicense:ReconcileInstanceUsage`). A project or license that fails
//! keeps no other from its turn, and a run that is out of time leaves the rest to the next one.

#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_ee::billing::{
    BillingProvider, PgBillingStore, StripeBillingProvider, SubscriptionStatusRun,
    SUBSCRIPTION_STATUS_PASS_KEY, SUBSCRIPTION_STATUS_RUN_BUDGET,
};
use ou_ee::license::{LicenseProvider, TrustedLicenseKeyRing};
use ou_ee::pg_governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::pg_license::{PgLicenseStore, UpsertLicenseInstance};
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_workers::catalog::{DomainJobExecutor, JobSpec};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use stripe::{list, refusal, reply, MockStripe};
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const STATUS_PASS: &str = "PaymentProvider:CheckSubscriptionStatus";
const LICENSE_COUNTS: &str = "EnterpriseLicense:ReconcileInstanceUsage";

/// A server of OneUptime Cloud, and its Stripe.
struct Cloud {
    pool: PgPool,
    stripe: MockStripe,
    provider: Arc<dyn BillingProvider>,
    cache: Arc<dyn CacheBackend>,
}

impl Cloud {
    async fn on(pool: PgPool) -> TestResult<Self> {
        let stripe = MockStripe::default();
        let calls = StripeBillingProvider::new("sk_test_cloud", Some(stripe.serve().await?))?
            .with_retry_scale_ms(1);
        Ok(Self {
            pool,
            stripe,
            provider: Arc::new(calls),
            cache: Arc::new(LocalCacheBackend::new(16)),
        })
    }

    /// One run of `job`: how much it did, and what its record says that failed.
    async fn run(&self, job: &str, deadline: JobDeadline) -> TestResult<(u64, Option<String>)> {
        let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
        let license = Arc::new(LicenseProvider::new(
            Arc::new(PgLicenseStore::new(self.pool.clone())),
            TrustedLicenseKeyRing::empty(),
        ));
        let sessions = PgSessionLengthStore::new(self.pool.clone());
        let recorder =
            PgAuditLogRecorder::new(self.pool.clone(), clickhouse.clone(), license.clone(), true);
        let context = EnterpriseJobContext::new(
            self.pool.clone(),
            None,
            EnvSource::from_pairs([("BILLING_ENABLED", "true")]),
            license,
            Arc::new(SessionLengthProvider::new(Arc::new(sessions))),
            Arc::new(recorder),
            Arc::new(PgGovernanceStore::new(self.pool.clone(), clickhouse, None)),
            Some(Arc::clone(&self.provider)),
        )
        .with_cache(Some(Arc::clone(&self.cache)));
        let spec = job_named(job)?;
        let run = WorkerJobContext::new(spec.name, spec.queue, json!({}), deadline);
        let done = EnterpriseJobExecutor::new(Arc::new(context))
            .execute(spec, &run)
            .await?;
        let failure = run.report.into_failure();
        Ok((done.records_processed, failure.map(|said| said.to_string())))
    }

    /// A project that is known to be behind with its payments for `subscription`.
    async fn behind(&self, subscription: &str) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderPlanId",
                   "paymentProviderCustomerId", "paymentProviderSubscriptionId",
                   "paymentProviderSubscriptionStatus")
               VALUES ($1, 1, $2, $2, 'price_growth_m', 'cus_' || $2, $2, 'past_due')"#,
        )
        .bind(id)
        .bind(subscription)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// The status a project's subscription is kept with.
    async fn kept(&self, project: Uuid) -> TestResult<String> {
        let kept = sqlx::query_scalar(
            r#"SELECT "paymentProviderSubscriptionStatus" FROM "Project" WHERE _id = $1"#,
        );
        Ok(kept.bind(project).fetch_one(&self.pool).await?)
    }

    /// Stripe lists a page of subscriptions, all of them paid for.
    fn lists(&self, subscriptions: &[&str], has_more: bool) {
        let paid = |id: &&str| json!({ "id": id, "status": "active" });
        let page: Vec<Value> = subscriptions.iter().map(paid).collect();
        self.stripe
            .on("GET /subscriptions", vec![list(json!(page), has_more)]);
    }

    /// What Stripe says of one subscription when it is asked again.
    fn says(&self, subscription: &str, status: &str) {
        let read = json!({ "id": subscription, "customer": format!("cus_{subscription}"), "status": status, "items": { "data": [] } });
        let route = format!("GET /subscriptions/{subscription}");
        self.stripe.on(&route, vec![reply(200, read)]);
    }

    /// What Stripe was asked for its list of subscriptions, page by page.
    fn pages_asked_for(&self) -> Vec<String> {
        let calls = self.stripe.take_calls().into_iter();
        calls
            .filter(|call| call.route() == "GET /subscriptions")
            .map(|call| call.query)
            .collect()
    }
}

fn job_named(name: &str) -> TestResult<&'static JobSpec> {
    let mut jobs = enterprise_job_catalog().iter();
    Ok(jobs.find(|job| job.name == name).ok_or("no such job")?)
}

/// A run whose time is up finishes its page and begins no other. The next run goes on after it,
/// and the runs after the last page have nothing to do until the next day.
#[tokio::test]
async fn a_run_that_is_out_of_time_leaves_the_rest_to_the_next() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cloud = Cloud::on(pool).await?;
    let first = cloud.behind("sub_first").await?;
    let last = cloud.behind("sub_last").await?;
    cloud.lists(&["sub_first"], true);
    cloud.lists(&["sub_last"], false);
    cloud.says("sub_first", "active");
    cloud.says("sub_last", "active");

    let deadline = JobDeadline::none();
    let ending = deadline.clone();
    cloud
        .stripe
        .listen(move |_| ending.end(DeadlineReason::Timeout("time is up".to_string())));
    assert_eq!(cloud.run(STATUS_PASS, deadline).await?, (1, None));
    assert_eq!(cloud.kept(first).await?, "active");
    assert_eq!(cloud.kept(last).await?, "past_due");
    assert_eq!(cloud.pages_asked_for(), ["status=all&limit=100"]);

    let next = cloud.run(STATUS_PASS, JobDeadline::none()).await?;
    assert_eq!(next, (1, None));
    assert_eq!(cloud.kept(last).await?, "active");
    assert_eq!(
        cloud.pages_asked_for(),
        ["status=all&limit=100&starting_after=sub_first"]
    );

    let later = cloud.run(STATUS_PASS, JobDeadline::none()).await?;
    assert_eq!(later, (0, None));
    assert_eq!(cloud.pages_asked_for(), Vec::<String>::new());
    Ok(())
}

/// A run starts pages for 25 minutes and may take 30, so the page it is at has time to finish.
#[tokio::test]
async fn a_run_has_time_to_finish_the_page_it_began() -> TestResult {
    let limit = Duration::from_millis(job_named(STATUS_PASS)?.timeout_ms);
    let five_minutes = Duration::from_secs(5 * 60);
    assert_eq!(limit, SUBSCRIPTION_STATUS_RUN_BUDGET + five_minutes);

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cloud = Cloud::on(pool.clone()).await?;
    let run = PgBillingStore::new(pool)
        .check_subscription_statuses_with_pass(
            Some(cloud.provider.as_ref()),
            Some(cloud.cache.as_ref()),
            Utc::now(),
            false,
            Duration::ZERO,
            &JobDeadline::none(),
        )
        .await?;
    assert_eq!(run, SubscriptionStatusRun::default());
    assert!(cloud.stripe.calls().is_empty());
    Ok(())
}

/// A project whose status cannot be read or written is left for the next pass. The others of its
/// page are brought up to date, the pass goes on, and the run says how many it left.
#[tokio::test]
async fn a_project_that_fails_does_not_hold_the_pass() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cloud = Cloud::on(pool.clone()).await?;
    let unread = cloud.behind("sub_unread").await?;
    let unwritten = cloud.behind("sub_unwritten").await?;
    let fine = cloud.behind("sub_fine").await?;
    sqlx::raw_sql(
        r#"CREATE FUNCTION not_now() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'not now'; END $$;
           CREATE TRIGGER not_now BEFORE UPDATE ON "Project" FOR EACH ROW
               WHEN (OLD."paymentProviderSubscriptionId" = 'sub_unwritten')
               EXECUTE FUNCTION not_now();"#,
    )
    .execute(&pool)
    .await?;
    cloud.lists(&["sub_unread", "sub_unwritten"], true);
    cloud.lists(&["sub_fine"], false);
    let refused = refusal(400, "invalid_request_error", None, "not to be read");
    cloud
        .stripe
        .on("GET /subscriptions/sub_unread", vec![refused]);
    cloud.says("sub_unwritten", "active");
    cloud.says("sub_fine", "active");

    let (written, failure) = cloud.run(STATUS_PASS, JobDeadline::none()).await?;
    let failure = failure.ok_or("the record names nothing that failed")?;
    assert_eq!(written, 1, "{failure}");
    assert!(
        failure.contains("2 of 3 subscriptions failed, the first: ")
            && failure.contains("not to be read"),
        "{failure}"
    );
    assert_eq!(cloud.kept(fine).await?, "active");
    for left in [unread, unwritten] {
        assert_eq!(cloud.kept(left).await?, "past_due");
    }

    // The pass is done, and the next one begins tomorrow.
    cloud.stripe.take_calls();
    let next = cloud.run(STATUS_PASS, JobDeadline::none()).await?;
    assert_eq!(next, (0, None));
    assert_eq!(cloud.pages_asked_for(), Vec::<String>::new());
    Ok(())
}

/// A subscription that ended since its page was listed is kept as ended while its customer has an
/// invoice to pay.
#[tokio::test]
async fn a_status_goes_by_the_invoices_of_the_moment_it_is_read() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cloud = Cloud::on(pool).await?;
    let project = cloud.behind("sub_ended").await?;
    cloud.lists(&["sub_ended"], false);
    cloud.says("sub_ended", "unpaid");
    let to_pay = json!([{ "id": "in_open", "status": "open", "customer": "cus_sub_ended" }]);
    cloud.stripe.on("GET /invoices", vec![list(to_pay, false)]);
    assert_eq!(
        cloud.run(STATUS_PASS, JobDeadline::none()).await?,
        (1, None)
    );
    assert_eq!(cloud.kept(project).await?, "unpaid");
    Ok(())
}

/// A cache that cannot say what it keeps.
#[derive(Debug)]
struct Unreadable;

#[async_trait]
impl CacheBackend for Unreadable {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("not now".to_string()))
    }

    async fn set(&self, _: &str, _: String, _: Duration) -> Result<(), CacheError> {
        Ok(())
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Ok(())
    }
}

/// While Valkey cannot say where the pass is, no other begins: the next run asks again.
#[tokio::test]
async fn no_pass_begins_while_nobody_knows_where_the_last_one_is() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut cloud = Cloud::on(pool).await?;
    cloud.cache = Arc::new(Unreadable);
    assert_eq!(
        cloud.run(STATUS_PASS, JobDeadline::none()).await?,
        (0, None)
    );
    assert!(cloud.stripe.calls().is_empty());
    Ok(())
}

/// What is kept of the last pass cannot be read as one. That holds no project up: another pass
/// begins at the first subscription.
#[tokio::test]
async fn a_pass_begins_where_what_is_kept_is_none() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cloud = Cloud::on(pool).await?;
    let project = cloud.behind("sub_paid").await?;
    let (kept, an_hour) = ("not a pass".to_string(), Duration::from_secs(3600));
    let cache = &cloud.cache;
    cache
        .set(SUBSCRIPTION_STATUS_PASS_KEY, kept, an_hour)
        .await?;
    cloud.lists(&["sub_paid"], false);
    cloud.says("sub_paid", "active");
    let run = cloud.run(STATUS_PASS, JobDeadline::none()).await?;
    assert_eq!(run, (1, None));
    assert_eq!(cloud.pages_asked_for(), ["status=all&limit=100"]);
    assert_eq!(cloud.kept(project).await?, "active");
    Ok(())
}

/// The users of every license are counted, also when those of one before it cannot be, and the
/// run says how many it left. A run whose time is up counts none.
#[tokio::test]
async fn a_license_that_cannot_be_counted_keeps_no_other_from_being_counted() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cloud = Cloud::on(pool.clone()).await?;
    let licenses = PgLicenseStore::new(pool.clone());
    // In the order a run takes them.
    let mut ids = [Uuid::new_v4(), Uuid::new_v4()];
    ids.sort_unstable();
    for (id, company) in ids.iter().zip(["Uncounted", "Counted"]) {
        sqlx::query(
            r#"INSERT INTO "EnterpriseLicense" (_id, version, "companyName", "licenseKey", email,
                   "expiresAt", "isEvaluationLicense", "canBeWhiteLabelled", "isLicenseEmailPending")
               VALUES ($1, 1, $2, $2, 'buyer@example.com', $3, false, false, false)"#,
        )
        .bind(id)
        .bind(company)
        .bind(Utc::now() + ChronoDuration::days(90))
        .execute(&pool)
        .await?;
        let added = licenses
            .upsert_instance(&UpsertLicenseInstance {
                license_id: *id,
                instance_id: &Uuid::new_v4().to_string(),
                host: None,
                version: None,
                user_count: Some(3),
                user_email_hashes: None,
                master_admin_emails: None,
                last_reported_at: Some(Utc::now()),
            })
            .await?;
        assert!(added.is_ok());
    }
    sqlx::query(r#"UPDATE "EnterpriseLicense" SET "currentUserCount" = NULL"#)
        .execute(&pool)
        .await?;
    sqlx::raw_sql(
        r#"CREATE FUNCTION not_now() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN RAISE EXCEPTION 'not now'; END $$;
           CREATE TRIGGER not_now BEFORE UPDATE ON "EnterpriseLicense" FOR EACH ROW
               WHEN (OLD."companyName" = 'Uncounted') EXECUTE FUNCTION not_now();"#,
    )
    .execute(&pool)
    .await?;

    let over = JobDeadline::none();
    over.end(DeadlineReason::Timeout("time is up".to_string()));
    assert_eq!(cloud.run(LICENSE_COUNTS, over).await?, (0, None));

    let (counted, failure) = cloud.run(LICENSE_COUNTS, JobDeadline::none()).await?;
    let failure = failure.ok_or("the record names nothing that failed")?;
    assert_eq!(counted, 1, "{failure}");
    assert!(
        failure.contains("1 of 2 licenses failed, the first: ") && failure.contains("not now"),
        "{failure}"
    );
    let counts: Vec<(String, Option<i32>)> = sqlx::query_as(
        r#"SELECT "companyName"::text, "currentUserCount" FROM "EnterpriseLicense" ORDER BY 1"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        counts,
        [
            ("Counted".to_string(), Some(3)),
            ("Uncounted".to_string(), None)
        ]
    );
    Ok(())
}
