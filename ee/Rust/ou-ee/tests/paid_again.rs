//! A project OneUptime Cloud bills by card stops being paid for, and is paid for again, on a live
//! PostgreSQL with a stand-in for Stripe. Whoever reads that from Stripe - a webhook, the hourly
//! check, or somebody who opens the project's invoices - has the checks of a project served again
//! made due and its probes told (#17597), and the project's next request answered by its new
//! status (#17594).

#[path = "support/access_checks.rs"]
mod access_checks;
#[path = "support/identity.rs"]
mod identity;
#[path = "support/put_off_check.rs"]
mod put_off_check;
#[allow(dead_code)]
#[path = "support/stripe.rs"]
mod stripe;

use access_checks::AccessChecks;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::Utc;
use identity::Identities;
use ou_billing::{BillingProvider, BillingSettings, SubscriptionPlans};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_ee::billing::{
    build_pg_billing_router, sign_stripe_webhook_payload, PgBillingApiState, PgBillingStore,
    StripeBillingProvider, SUBSCRIPTION_STATUS_PASS_KEY,
};
use ou_ee::license::{LicenseProvider, TrustedLicenseKeyRing};
use ou_ee::pg_governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::pg_license::PgLicenseStore;
use ou_ee::plan_change_notices::SubscriptionNotices;
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_workers::catalog::DomainJobExecutor;
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use put_off_check::{PutOffChecks, SERVED_AGAIN};
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use stripe::{list, reply, MockStripe};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const WEBHOOK_SECRET: &str = "whsec_of_the_endpoint";

/// Who reads the state of a project's subscriptions from Stripe.
#[derive(Debug, Clone, Copy)]
enum Reader {
    Webhook,
    HourlyCheck,
    Invoices,
}

/// A server of OneUptime Cloud, Stripe, and a project it bills by card.
struct Cloud {
    pool: PgPool,
    stripe: MockStripe,
    provider: Arc<dyn BillingProvider>,
    cache: Arc<dyn CacheBackend>,
    notices: SubscriptionNotices,
    access: AccessChecks,
    project: Uuid,
}

impl Cloud {
    async fn on(pool: PgPool) -> TestResult<Self> {
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "paymentProviderCustomerId",
                   "paymentProviderSubscriptionId", "paymentProviderMeteredSubscriptionId",
                   "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus")
               VALUES ($1, 1, 'Acme', 'acme', 'cus_acme', 'sub_plan', 'sub_usage', 'active',
                       'active')"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        let stripe = MockStripe::default();
        let provider = StripeBillingProvider::new("sk_test_acme", Some(stripe.serve().await?))?;
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
        let (access, plans) = AccessChecks::over(&pool);
        Ok(Self {
            stripe,
            provider: Arc::new(provider),
            notices: SubscriptionNotices {
                cache: Some(Arc::clone(&cache)),
                plans,
                ..SubscriptionNotices::default()
            },
            cache,
            access,
            project,
            pool,
        })
    }

    /// What Stripe answers from now on: both subscriptions are in `status`, and the customer owes
    /// an invoice or does not.
    fn stripe_says(&self, status: &str, owes: bool) {
        let subscriptions = ["sub_plan", "sub_usage"]
            .map(|id| json!({ "id": id, "customer": "cus_acme", "status": status }));
        for subscription in &subscriptions {
            let route = format!(
                "GET /subscriptions/{}",
                subscription["id"].as_str().unwrap_or_default()
            );
            let answers = vec![reply(200, subscription.clone()); 2];
            self.stripe.reset(&route, answers);
        }
        let all = vec![list(json!(subscriptions), false)];
        self.stripe.reset("GET /subscriptions", all);
        let owed = json!([{ "id": "in_owed", "customer": "cus_acme", "status": "open",
            "amount_due": 2200, "currency": "usd", "created": 1_797_000_000 }]);
        let invoices = if owes { owed } else { json!([]) };
        let invoices = vec![list(invoices, false); 2];
        self.stripe.reset("GET /invoices", invoices);
    }

    fn store(&self) -> PgBillingStore {
        PgBillingStore::new(self.pool.clone()).telling(self.notices.clone())
    }

    /// `reader` reads it, `event` being what Stripe sends the webhook.
    async fn read_by(&self, reader: Reader, event: &str) -> TestResult {
        match reader {
            Reader::Webhook => self.webhook(event).await,
            Reader::HourlyCheck => self.hourly_check().await,
            Reader::Invoices => Ok(self
                .store()
                .refresh_subscription_status_with_plans(
                    self.project,
                    self.provider.as_ref(),
                    &SubscriptionPlans::default(),
                    &BillingSettings::default(),
                    &Semaphore::in_process(),
                    Utc::now(),
                )
                .await?),
        }
    }

    async fn webhook(&self, event: &str) -> TestResult {
        let state = PgBillingApiState::new(
            true,
            WEBHOOK_SECRET,
            Some(Arc::clone(&self.provider)),
            Arc::new(self.store()),
        );
        let invoice = json!({ "id": "in_owed", "customer": "cus_acme", "amount_due": 2200 });
        let event = json!({ "id": "evt_1", "type": event, "data": { "object": invoice } });
        let body = event.to_string();
        let now = Utc::now().timestamp();
        let signature = sign_stripe_webhook_payload(body.as_bytes(), WEBHOOK_SECRET, now)?;
        let request = Request::post("/billing/webhook")
            .header("stripe-signature", signature)
            .body(Body::from(body))?;
        let api = build_pg_billing_router(Arc::new(state), Identities::new().auth());
        assert_eq!(api.oneshot(request).await?.status(), StatusCode::OK);
        Ok(())
    }

    async fn hourly_check(&self) -> TestResult {
        let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
        let license = Arc::new(LicenseProvider::new(
            Arc::new(PgLicenseStore::new(self.pool.clone())),
            TrustedLicenseKeyRing::empty(),
        ));
        let sessions = PgSessionLengthStore::new(self.pool.clone());
        let recorder = PgAuditLogRecorder::new(
            self.pool.clone(),
            clickhouse.clone(),
            Arc::clone(&license),
            true,
        );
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
        .with_cache(Some(Arc::clone(&self.cache)))
        .telling(self.notices.clone());
        // It goes through every subscription once a day.
        self.cache.delete(SUBSCRIPTION_STATUS_PASS_KEY).await?;
        let name = "PaymentProvider:CheckSubscriptionStatus";
        let job = enterprise_job_catalog().iter().find(|job| job.name == name);
        let job = job.ok_or("no such job")?;
        let run = WorkerJobContext::new(name, job.queue, json!({}), JobDeadline::none());
        let done = EnterpriseJobExecutor::new(Arc::new(context))
            .execute(job, &run)
            .await
            .map_err(|err| err.to_string())?;
        assert_eq!(done.records_processed, 2, "both subscriptions are written");
        Ok(())
    }
}

/// Stripe has a project's subscriptions unpaid, and then paid: active again, or ended with
/// nothing owed for them, which counts as paid. The project's next request is refused at once, and
/// answered at once. The check its probe put off while nobody paid is due, and the probe told, so
/// that the first check comes within seconds and not in up to five minutes; one that is not due
/// for a day keeps its time.
#[tokio::test]
async fn a_project_paid_for_again_is_served_at_once_whoever_reads_it_from_stripe() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cloud = Cloud::on(pool).await?;
    let project = cloud.project;
    assert!(!cloud.access.are_unpaid(project).await?);
    for reader in [Reader::Webhook, Reader::HourlyCheck, Reader::Invoices] {
        for paid in ["active", "canceled"] {
            cloud.stripe_says("unpaid", true);
            cloud.read_by(reader, "invoice.payment_failed").await?;
            assert!(
                cloud.access.are_unpaid(project).await?,
                "{reader:?}, {paid}"
            );
            let checks = PutOffChecks::of(&cloud.pool, project).await?;

            cloud.stripe_says(paid, false);
            cloud.read_by(reader, "invoice.paid").await?;
            assert!(
                !cloud.access.are_unpaid(project).await?,
                "{reader:?}, {paid}"
            );
            let due_and_told = checks.due_and_told(&cloud.pool, cloud.cache.as_ref());
            assert_eq!(due_and_told.await?, SERVED_AGAIN, "{reader:?}, {paid}");
        }
    }
    Ok(())
}
