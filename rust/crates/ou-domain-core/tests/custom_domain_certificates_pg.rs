//! The custom domains' certificate jobs (#14509) on a fresh PostgreSQL, with the in-process
//! cache standing in for Valkey: domains made as the Custom Domains API makes them, the jobs
//! run as the worker runs them, and their effects read back: the rows' flags, the certificates
//! kept, the failures Valkey keeps, and the orders the certificate authority (a fake that
//! stores what it is asked to order, as the ACME client does) and the domains (a fake of the
//! verification requests, and of DNS) were asked for.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::custom_domain_certificates::domains::{
    sweep_budget, verification_url, CnameTargets, CustomDomainCertificates,
};
use ou_domain_core::custom_domain_certificates::jobs::{self, CertificateStep};
use ou_domain_core::custom_domain_certificates::orders::{
    failures_of, record_failure, window_index, CertificateAuthority, CertificateOrderError,
    CertificateOrderFailureCause, CertificateOrderReason, CertificateOrders, ALLOWANCE_NAMESPACE,
    SHARE_NAMESPACE,
};
use ou_domain_core::custom_domain_certificates::reach::{DnsLookup, DomainReach};
use ou_domain_core::custom_domains::{DnsLookupAnswer, DnsLookupFailure};
use ou_domain_core::state::CustomDomainKind;
use ou_testkit::or_skip;
use ou_workers::catalog::{core_job_catalog, DomainExecutorRegistry, InMemoryDomainExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TARGET: &str = "oneuptime.acme.test";
const SECRET: &str = "custom-domain-certificates-secret";

// ---------------------------------------------------------------------------------------
// Fakes: the certificate authority, the domains' verification addresses, DNS
// ---------------------------------------------------------------------------------------

/// Orders as the ACME client does: one order per call, the certificate kept in
/// `AcmeCertificate`, its row for the name replaced in place.
#[derive(Debug)]
struct FakeCa {
    pool: PgPool,
    lets_encrypt: bool,
    refusal: Mutex<Option<String>>,
    failing: Mutex<HashMap<String, CertificateOrderError>>,
    ordered: Mutex<Vec<String>>,
}

impl FakeCa {
    fn new(pool: PgPool) -> Self {
        Self {
            pool,
            lets_encrypt: true,
            refusal: Mutex::new(None),
            failing: Mutex::new(HashMap::new()),
            ordered: Mutex::new(Vec::new()),
        }
    }

    fn ordered(&self) -> Vec<String> {
        self.ordered.lock().clone()
    }
}

#[async_trait]
impl CertificateAuthority for FakeCa {
    fn is_lets_encrypt(&self) -> bool {
        self.lets_encrypt
    }

    fn refusal(&self) -> Option<String> {
        self.refusal.lock().clone()
    }

    async fn order_and_store(&self, domain: &str) -> Result<(), CertificateOrderError> {
        self.ordered.lock().push(domain.to_string());
        if let Some(failure) = self.failing.lock().get(domain).cloned() {
            return Err(failure);
        }
        let now = Utc::now();
        store_certificate(&self.pool, domain, now, now + Duration::days(90))
            .await
            .map_err(|err| CertificateOrderError {
                message: err.to_string(),
                cause: CertificateOrderFailureCause::Other,
            })
    }
}

/// What each verification address answers; no answer at all for one not set.
#[derive(Debug, Default)]
struct FakeReach {
    answers: Mutex<HashMap<String, u16>>,
    asked: Mutex<Vec<String>>,
}

impl FakeReach {
    fn answer(&self, url: &str, status: u16) {
        self.answers.lock().insert(url.to_string(), status);
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().clone()
    }
}

#[async_trait]
impl DomainReach for FakeReach {
    async fn get(&self, url: &str, _target_label: &str) -> Result<u16, String> {
        self.asked.lock().push(url.to_string());
        self.answers
            .lock()
            .get(url)
            .copied()
            .ok_or_else(|| "connect ECONNREFUSED".to_string())
    }
}

/// Each name's CNAME record; NXDOMAIN for one not set.
#[derive(Debug, Default)]
struct FakeDns {
    cnames: Mutex<HashMap<String, String>>,
}

impl FakeDns {
    fn point(&self, name: &str, target: &str) {
        self.cnames
            .lock()
            .insert(name.to_string(), format!("{target}."));
    }

    fn remove(&self, name: &str) {
        self.cnames.lock().remove(name);
    }
}

#[async_trait]
impl DnsLookup for FakeDns {
    async fn resolve_cname(&self, name: &str) -> DnsLookupAnswer {
        match self.cnames.lock().get(name) {
            Some(value) => DnsLookupAnswer {
                values: vec![value.clone()],
                failure: None,
                error_code: None,
            },
            None => DnsLookupAnswer {
                values: Vec::new(),
                failure: Some(DnsLookupFailure::NameNotFound),
                error_code: Some("NXDOMAIN".to_string()),
            },
        }
    }

    async fn resolve_addresses(&self, _name: &str) -> DnsLookupAnswer {
        DnsLookupAnswer {
            values: Vec::new(),
            failure: Some(DnsLookupFailure::NameNotFound),
            error_code: Some("NXDOMAIN".to_string()),
        }
    }
}

// ---------------------------------------------------------------------------------------
// A project with a status page, a dashboard and a form on custom domains
// ---------------------------------------------------------------------------------------

struct World {
    pool: PgPool,
    cache: Arc<LocalCacheBackend>,
    ca: Arc<FakeCa>,
    reach: Arc<FakeReach>,
    dns: Arc<FakeDns>,
    certs: Arc<CustomDomainCertificates>,
    project_id: Uuid,
    apex_id: Uuid,
    status_page_id: Uuid,
    dashboard_id: Uuid,
    form_id: Uuid,
}

#[derive(Debug, Clone, Copy, Default)]
struct Flags {
    verified: bool,
    ordered: bool,
    provisioned: bool,
    custom: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RowNow {
    verified: bool,
    ordered: bool,
    provisioned: bool,
    updated_at: DateTime<Utc>,
}

fn targets(dashboard: &str) -> CnameTargets {
    CnameTargets {
        status_page: TARGET.to_string(),
        dashboard: dashboard.to_string(),
        form: TARGET.to_string(),
    }
}

impl World {
    async fn new(pool: PgPool, targets: CnameTargets) -> Result<Self, Box<dyn std::error::Error>> {
        let cache = Arc::new(LocalCacheBackend::new(10_000));
        let ca = Arc::new(FakeCa::new(pool.clone()));
        let reach = Arc::new(FakeReach::default());
        let dns = Arc::new(FakeDns::default());
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let orders = CertificateOrders::new(
            pool.clone(),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>),
            Semaphore::in_process(),
            Arc::clone(&ca) as Arc<dyn CertificateAuthority>,
        );
        let certs = Arc::new(CustomDomainCertificates::new(
            orders,
            service,
            Arc::clone(&reach) as Arc<dyn DomainReach>,
            Arc::clone(&dns) as Arc<dyn DnsLookup>,
            targets,
        ));
        let world = Self {
            pool,
            cache,
            ca,
            reach,
            dns,
            certs,
            project_id: Uuid::new_v4(),
            apex_id: Uuid::new_v4(),
            status_page_id: Uuid::new_v4(),
            dashboard_id: Uuid::new_v4(),
            form_id: Uuid::new_v4(),
        };
        world.seed().await?;
        Ok(world)
    }

    async fn seed(&self) -> Result<(), sqlx::Error> {
        let suffix = self.project_id.simple().to_string();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', $2, 1)"#)
            .bind(self.project_id)
            .bind(format!("acme-{suffix}"))
            .execute(&self.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "domainVerificationText", "isVerified", "slug", "version")
               VALUES ($1, $2, 'acme.test', 'verify', true, $3, 1)"#,
        )
        .bind(self.apex_id)
        .bind(self.project_id)
        .bind(format!("domain-{suffix}"))
        .execute(&self.pool)
        .await?;
        sqlx::query(r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Status', $3, 1)"#)
            .bind(self.status_page_id)
            .bind(self.project_id)
            .bind(format!("status-{suffix}"))
            .execute(&self.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "Dashboard" ("_id", "projectId", "name", "slug", "dashboardViewConfig", "version")
               VALUES ($1, $2, 'Board', $3, '{}'::jsonb, 1)"#,
        )
        .bind(self.dashboard_id)
        .bind(self.project_id)
        .bind(format!("board-{suffix}"))
        .execute(&self.pool)
        .await?;
        sqlx::query(r#"INSERT INTO "Form" ("_id", "projectId", "name", "shareKey", "version") VALUES ($1, $2, 'Form', $3, 1)"#)
            .bind(self.form_id)
            .bind(self.project_id)
            .bind(Uuid::new_v4())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    fn parent(&self, kind: CustomDomainKind) -> (&'static str, &'static str, Uuid) {
        match kind {
            CustomDomainKind::StatusPage => {
                ("StatusPageDomain", "statusPageId", self.status_page_id)
            }
            CustomDomainKind::Dashboard => ("DashboardDomain", "dashboardId", self.dashboard_id),
            CustomDomainKind::Form => ("FormDomain", "formId", self.form_id),
        }
    }

    /// A domain as the Custom Domains API adds it, last changed at `updated_at`.
    async fn add_domain(
        &self,
        kind: CustomDomainKind,
        full_domain: &str,
        flags: Flags,
        updated_at: DateTime<Utc>,
    ) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        let (table, parent_column, parent_id) = self.parent(kind);
        let subdomain = full_domain.split('.').next().unwrap_or("status");
        let sql = format!(
            r#"INSERT INTO "{table}" ("_id", "projectId", "domainId", "{parent_column}", "subdomain",
                   "fullDomain", "cnameVerificationToken", "isCnameVerified", "isSslOrdered",
                   "isSslProvisioned", "isCustomCertificate", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 1, $12, $12)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(self.project_id)
            .bind(self.apex_id)
            .bind(parent_id)
            .bind(subdomain)
            .bind(full_domain)
            .bind(token(id))
            .bind(flags.verified)
            .bind(flags.ordered)
            .bind(flags.provisioned)
            .bind(flags.custom)
            .bind(updated_at)
            .execute(&self.pool)
            .await?;
        Ok(id)
    }

    async fn row(&self, kind: CustomDomainKind, id: Uuid) -> Result<RowNow, sqlx::Error> {
        let (table, _, _) = self.parent(kind);
        let sql = format!(
            r#"SELECT "isCnameVerified", "isSslOrdered", "isSslProvisioned", "updatedAt" FROM "{table}" WHERE "_id" = $1"#
        );
        let (verified, ordered, provisioned, updated_at): (bool, bool, bool, DateTime<Utc>) =
            sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(id)
                .fetch_one(&self.pool)
                .await?;
        Ok(RowNow {
            verified,
            ordered,
            provisioned,
            updated_at,
        })
    }

    /// The domain answers its verification address on this installation, over http.
    fn reaches(&self, kind: CustomDomainKind, full_domain: &str, id: Uuid) {
        self.reach.answer(
            &verification_url(kind, "http", full_domain, &token(id)),
            200,
        );
    }

    /// The domain serves its certificate: its verification address answers over HTTPS.
    fn serves(&self, kind: CustomDomainKind, full_domain: &str, id: Uuid) {
        self.reach.answer(
            &verification_url(kind, "https", full_domain, &token(id)),
            200,
        );
    }

    async fn run(
        &self,
        kind: CustomDomainKind,
        step: CertificateStep,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let mut registry = DomainExecutorRegistry::new(Arc::new(InMemoryDomainExecutor::default()));
        jobs::register_executors(&mut registry, &self.certs);
        let name = step.job_name(kind);
        let spec = core_job_catalog()
            .iter()
            .find(|spec| spec.name == name)
            .ok_or_else(|| format!("{name} is not in the catalog"))?;
        let ctx = WorkerJobContext::new(
            name.clone(),
            QueueName::Worker,
            Value::Null,
            JobDeadline::with_timeout(std::time::Duration::from_secs(spec.timeout_ms / 1000)),
        );
        let done = registry.resolve(spec).execute(spec, &ctx).await?;
        Ok(done.summary)
    }

    async fn count(&self, key: &str) -> Result<Option<String>, Box<dyn std::error::Error>> {
        Ok(self.cache.get(key).await?)
    }
}

fn token(id: Uuid) -> String {
    format!("token-{}", id.simple())
}

async fn store_certificate(
    pool: &PgPool,
    domain: &str,
    issued_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let updated = sqlx::query(
        r#"UPDATE "AcmeCertificate" SET "issuedAt" = $2, "expiresAt" = $3, "updatedAt" = now()
           WHERE "domain" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(domain)
    .bind(issued_at)
    .bind(expires_at)
    .execute(pool)
    .await?;
    if updated.rows_affected() == 0 {
        sqlx::query(
            r#"INSERT INTO "AcmeCertificate" ("_id", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt", "version")
               VALUES ($1, $2, '-----BEGIN CERTIFICATE-----', 'key', $3, $4, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(domain)
        .bind(issued_at)
        .bind(expires_at)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn certificate_of(pool: &PgPool, domain: &str) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "expiresAt" FROM "AcmeCertificate" WHERE "domain" = $1 AND "deletedAt" IS NULL
           ORDER BY "expiresAt" DESC LIMIT 1"#,
    )
    .bind(domain)
    .fetch_optional(pool)
    .await
}

/// `at` as PostgreSQL keeps it: to the microsecond.
fn micros(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_micros(at.timestamp_micros()).unwrap_or(at)
}

/// A moment the CNAME sweep never checks a domain at: three days and two hours before now,
/// neither in the last hour, nor the last day, nor in the hour of the day it is now.
fn long_ago() -> DateTime<Utc> {
    micros(Utc::now() - Duration::days(3) - Duration::hours(2))
}

// ---------------------------------------------------------------------------------------
// VerifyCnameWhoseCnameisNotVerified
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_cname_sweep_verifies_due_domains_orders_their_certificates_and_writes_only_changes(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::StatusPage;
    let now = Utc::now();
    let recently = micros(now - Duration::minutes(5));

    // Its record went live: found through DNS.
    let live = world
        .add_domain(kind, "live.acme.test", Flags::default(), recently)
        .await?;
    world.dns.point("live.acme.test", TARGET);
    // Its record is not there yet.
    let missing = world
        .add_domain(kind, "missing.acme.test", Flags::default(), recently)
        .await?;
    // Found, but not due a check: looked for since long ago, in another hour.
    let not_due = world
        .add_domain(kind, "later.acme.test", Flags::default(), long_ago())
        .await?;
    world.dns.point("later.acme.test", TARGET);
    // Recorded as ordered once, and its record is gone.
    let lost = world
        .add_domain(
            kind,
            "lost.acme.test",
            Flags {
                ordered: true,
                provisioned: true,
                ..Flags::default()
            },
            recently,
        )
        .await?;
    // Serves the certificate its owner uploaded: verified, never ordered.
    let uploaded = world
        .add_domain(
            kind,
            "uploaded.acme.test",
            Flags {
                custom: true,
                ..Flags::default()
            },
            recently,
        )
        .await?;
    world.reaches(kind, "uploaded.acme.test", uploaded);

    let summary = world.run(kind, CertificateStep::VerifyCname).await?;
    assert!(
        summary.contains("4 unverified status page domain(s): 2 verified now"),
        "{summary}"
    );

    let live_row = world.row(kind, live).await?;
    assert!(live_row.verified && live_row.ordered, "{live_row:?}");
    assert!(certificate_of(&world.pool, "live.acme.test")
        .await?
        .is_some());
    assert_eq!(world.ca.ordered(), vec!["live.acme.test".to_string()]);

    // A check that finds the record missing again writes nothing.
    assert_eq!(world.row(kind, missing).await?.updated_at, recently);
    assert!(!world.row(kind, missing).await?.verified);
    // Not due: not even asked.
    let asked = world.reach.asked();
    assert!(
        !asked.iter().any(|url| url.contains("later.acme.test")),
        "{asked:?}"
    );
    assert!(!world.row(kind, not_due).await?.verified);
    // A record gone from a domain recorded as ordered: its certificate unrecorded.
    let lost_row = world.row(kind, lost).await?;
    assert!(
        !lost_row.verified && !lost_row.ordered && !lost_row.provisioned,
        "{lost_row:?}"
    );
    // The uploaded one: verified, and nothing ordered for it.
    let uploaded_row = world.row(kind, uploaded).await?;
    assert!(
        uploaded_row.verified && !uploaded_row.ordered,
        "{uploaded_row:?}"
    );
    // The order placed right after the check did not check the record again.
    let live_requests = asked
        .iter()
        .filter(|url| url.contains("live.acme.test"))
        .count();
    assert_eq!(live_requests, 2, "{asked:?}");
    Ok(())
}

// ---------------------------------------------------------------------------------------
// OrderSSL
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_order_sweep_orders_five_records_issued_ones_and_shares_its_window() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::StatusPage;
    let verified = Flags {
        verified: true,
        ..Flags::default()
    };
    let mut waiting_ids = Vec::new();
    for index in 0..7 {
        let name = format!("d{index}.acme.test");
        let id = world.add_domain(kind, &name, verified, Utc::now()).await?;
        world.reaches(kind, &name, id);
        waiting_ids.push((name, id));
    }
    // Verified again after a blip, its certificate still good: only recorded as ordered.
    let issued = world
        .add_domain(kind, "issued.acme.test", verified, Utc::now())
        .await?;
    store_certificate(
        &world.pool,
        "issued.acme.test",
        Utc::now(),
        Utc::now() + Duration::days(60),
    )
    .await?;
    // Its last order failed a moment ago: it waits.
    let backing_off = world
        .add_domain(kind, "backoff.acme.test", verified, Utc::now())
        .await?;
    world.reaches(kind, "backoff.acme.test", backing_off);
    record_failure(
        world.cache.as_ref(),
        "backoff.acme.test",
        "A CAA record leaves Let's Encrypt out.",
        Some(CertificateOrderFailureCause::Caa),
        Utc::now(),
    )
    .await;

    let window = window_index(Utc::now());
    world.run(kind, CertificateStep::OrderSsl).await?;

    let ordered = world.ca.ordered();
    assert_eq!(ordered.len(), 5, "{ordered:?}");
    assert!(!ordered.contains(&"issued.acme.test".to_string()));
    assert!(!ordered.contains(&"backoff.acme.test".to_string()));
    for name in &ordered {
        let (_, id) = waiting_ids
            .iter()
            .find(|(candidate, _)| candidate == name)
            .ok_or("an order for a domain nobody added")?;
        let row = world.row(kind, *id).await?;
        assert!(row.verified && row.ordered, "{name}: {row:?}");
        // Checked once more before the order: the sweep did not just verify it.
        assert!(world
            .reach
            .asked()
            .iter()
            .any(|url| url.contains(name.as_str())));
    }
    assert!(world.row(kind, issued).await?.ordered);
    assert!(!world.row(kind, backing_off).await?.ordered);

    if window_index(Utc::now()) == window {
        // The kind's sweeps share five orders a window, and the installation counted them.
        let share = format!("{SHARE_NAMESPACE}-{}-{window}", sweep_budget(kind));
        assert_eq!(world.count(&share).await?.as_deref(), Some("5"));
        let allowance = format!("{ALLOWANCE_NAMESPACE}-window-{window}");
        assert_eq!(world.count(&allowance).await?.as_deref(), Some("5"));
        // A second run in the window orders none of the two left.
        world.run(kind, CertificateStep::OrderSsl).await?;
        if window_index(Utc::now()) == window {
            assert_eq!(world.ca.ordered().len(), 5);
            assert_eq!(world.count(&allowance).await?.as_deref(), Some("5"));
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_failed_order_is_kept_with_its_cause_and_its_domain_waits_before_the_next() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::Form;
    let id = world
        .add_domain(
            kind,
            "caa.acme.test",
            Flags {
                verified: true,
                ..Flags::default()
            },
            Utc::now(),
        )
        .await?;
    world.reaches(kind, "caa.acme.test", id);
    world.ca.failing.lock().insert(
        "caa.acme.test".to_string(),
        CertificateOrderError {
            message: "A CAA DNS record on caa.acme.test forbids Let's Encrypt from issuing."
                .to_string(),
            cause: CertificateOrderFailureCause::Caa,
        },
    );

    world.run(kind, CertificateStep::OrderSsl).await?;
    let failures = failures_of(world.cache.as_ref(), &["caa.acme.test".to_string()]).await;
    let failure = failures
        .get("caa.acme.test")
        .ok_or("the failure was not kept")?;
    assert_eq!(failure.cause.as_deref(), Some("caa"));
    assert_eq!(failure.failures, 1);
    assert!(failure.error.contains("forbids Let's Encrypt"));
    assert_eq!(
        failure.first_failed_at.as_deref(),
        Some(failure.failed_at.as_str())
    );
    assert!(!world.row(kind, id).await?.ordered);

    // The next run waits out the domain's back-off: no second order.
    world.run(kind, CertificateStep::OrderSsl).await?;
    assert_eq!(world.ca.ordered().len(), 1);

    // Once an order succeeds, the failure is forgotten.
    world.ca.failing.lock().clear();
    world
        .cache
        .delete("CustomDomainCertificateOrderFailure-caa.acme.test")
        .await?;
    world.run(kind, CertificateStep::OrderSsl).await?;
    assert!(world.row(kind, id).await?.ordered);
    let failures = failures_of(world.cache.as_ref(), &["caa.acme.test".to_string()]).await;
    assert!(failures.is_empty(), "{failures:?}");
    Ok(())
}

#[tokio::test]
async fn without_an_account_key_nothing_is_ordered_and_why_is_kept() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::StatusPage;
    let id = world
        .add_domain(
            kind,
            "nokey.acme.test",
            Flags {
                verified: true,
                ..Flags::default()
            },
            Utc::now(),
        )
        .await?;
    world.reaches(kind, "nokey.acme.test", id);
    *world.ca.refusal.lock() =
        Some("No Let's Encrypt account key found in environment variables.".to_string());
    let window = window_index(Utc::now());

    world.run(kind, CertificateStep::OrderSsl).await?;

    assert!(world.ca.ordered().is_empty());
    let failures = failures_of(world.cache.as_ref(), &["nokey.acme.test".to_string()]).await;
    let failure = failures
        .get("nokey.acme.test")
        .ok_or("the refusal was not kept")?;
    assert!(failure.error.starts_with("No Let's Encrypt account key"));
    assert_eq!(failure.cause.as_deref(), Some("other"));
    if window_index(Utc::now()) == window {
        // Nothing was taken from the installation's allowance.
        let allowance = format!("{ALLOWANCE_NAMESPACE}-window-{window}");
        assert_eq!(world.count(&allowance).await?, None);
    }
    Ok(())
}

#[tokio::test]
async fn an_order_of_a_name_already_being_ordered_is_not_placed() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::Dashboard;
    let id = world
        .add_domain(
            kind,
            "busy.acme.test",
            Flags {
                verified: true,
                ..Flags::default()
            },
            Utc::now(),
        )
        .await?;
    world.reaches(kind, "busy.acme.test", id);

    // Another replica holds the name's order lock.
    let held = world
        .certs
        .orders()
        .try_lock("busy.acme.test")
        .await
        .ok_or("the lock was not taken")?;
    world.run(kind, CertificateStep::OrderSsl).await?;
    assert!(world.ca.ordered().is_empty());
    assert!(!world.row(kind, id).await?.ordered);

    world.certs.orders().release(held).await;
    world.run(kind, CertificateStep::OrderSsl).await?;
    assert_eq!(world.ca.ordered(), vec!["busy.acme.test".to_string()]);
    Ok(())
}

#[tokio::test]
async fn renewals_may_use_the_whole_window_and_new_certificates_only_part_of_it() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let orders = world.certs.orders();
    let now = Utc::now();
    let window = window_index(now);
    for _ in 0..12 {
        assert!(
            orders
                .take_allowance(
                    CertificateOrderReason::FirstCertificate,
                    now,
                    "new.acme.test"
                )
                .await
        );
    }
    // New certificates have used theirs; a refusal adds nothing to the count.
    assert!(
        !orders
            .take_allowance(
                CertificateOrderReason::FirstCertificate,
                now,
                "new.acme.test"
            )
            .await
    );
    let allowance = format!("{ALLOWANCE_NAMESPACE}-window-{window}");
    assert_eq!(world.count(&allowance).await?.as_deref(), Some("12"));
    for _ in 0..8 {
        assert!(
            orders
                .take_allowance(CertificateOrderReason::Renewal, now, "old.acme.test")
                .await
        );
    }
    assert!(
        !orders
            .take_allowance(CertificateOrderReason::Renewal, now, "old.acme.test")
            .await
    );
    assert_eq!(world.count(&allowance).await?.as_deref(), Some("20"));
    Ok(())
}

// ---------------------------------------------------------------------------------------
// CheckOrderStatus
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_order_status_sweep_reorders_a_missing_certificate_and_never_one_that_is_there(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::StatusPage;
    let ordered = Flags {
        verified: true,
        ordered: true,
        ..Flags::default()
    };
    let has_one = world
        .add_domain(kind, "has.acme.test", ordered, Utc::now())
        .await?;
    world.reaches(kind, "has.acme.test", has_one);
    store_certificate(
        &world.pool,
        "has.acme.test",
        Utc::now(),
        Utc::now() + Duration::days(70),
    )
    .await?;
    let lost_one = world
        .add_domain(kind, "gone.acme.test", ordered, Utc::now())
        .await?;
    world.reaches(kind, "gone.acme.test", lost_one);
    // Its certificate is gone and so is its record: the re-order checks it, and records it.
    let unpointed = world
        .add_domain(kind, "unpointed.acme.test", ordered, Utc::now())
        .await?;
    // Uploaded: never re-ordered.
    world
        .add_domain(
            kind,
            "own.acme.test",
            Flags {
                custom: true,
                ..ordered
            },
            Utc::now(),
        )
        .await?;

    world.run(kind, CertificateStep::CheckOrderStatus).await?;

    assert_eq!(world.ca.ordered(), vec!["gone.acme.test".to_string()]);
    assert!(certificate_of(&world.pool, "gone.acme.test")
        .await?
        .is_some());
    let unpointed_row = world.row(kind, unpointed).await?;
    assert!(
        !unpointed_row.verified && !unpointed_row.ordered,
        "{unpointed_row:?}"
    );
    assert!(world.row(kind, has_one).await?.ordered);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// CheckSslProvisioningStatus
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_provisioning_sweep_records_served_certificates_and_unverifies_a_removed_record(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::Form;
    let ordered = Flags {
        verified: true,
        ordered: true,
        ..Flags::default()
    };
    let served = world
        .add_domain(kind, "served.acme.test", ordered, Utc::now())
        .await?;
    world.serves(kind, "served.acme.test", served);
    // Was served; is not now, but its record still points here.
    let lapsed = world
        .add_domain(
            kind,
            "lapsed.acme.test",
            Flags {
                provisioned: true,
                ..ordered
            },
            Utc::now(),
        )
        .await?;
    world.dns.point("lapsed.acme.test", TARGET);
    // Not served, and its record is gone.
    let removed = world
        .add_domain(kind, "removed.acme.test", ordered, Utc::now())
        .await?;
    world.dns.remove("removed.acme.test");

    let summary = world
        .run(kind, CertificateStep::CheckSslProvisioningStatus)
        .await?;
    assert!(summary.contains("3 ordered form domain(s)"), "{summary}");

    let served_row = world.row(kind, served).await?;
    assert!(served_row.provisioned && served_row.verified && served_row.ordered);
    let lapsed_row = world.row(kind, lapsed).await?;
    assert!(
        !lapsed_row.provisioned && lapsed_row.verified && lapsed_row.ordered,
        "{lapsed_row:?}"
    );
    let removed_row = world.row(kind, removed).await?;
    assert!(
        !removed_row.provisioned && !removed_row.verified && !removed_row.ordered,
        "{removed_row:?}"
    );
    // The form's own verification address, over HTTPS.
    let asked = world.reach.asked();
    assert!(
        asked.contains(&format!(
            "https://served.acme.test/api/form/custom-domain/cname-verification/{}",
            token(served)
        )),
        "{asked:?}"
    );
    // Nothing is ordered here.
    assert!(world.ca.ordered().is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------------------
// RenewCerts
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn the_renewal_run_renews_its_own_due_certificates_and_keeps_or_removes_on_a_gone_record(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let kind = CustomDomainKind::StatusPage;
    let now = Utc::now();
    let ordered = Flags {
        verified: true,
        ordered: true,
        provisioned: true,
        custom: false,
    };
    let due = |days: i64| {
        (
            micros(now + Duration::days(days) - Duration::days(90)),
            micros(now + Duration::days(days)),
        )
    };

    // Due, its record in place: renewed.
    let renewing = world
        .add_domain(kind, "renew.acme.test", ordered, now)
        .await?;
    world.reaches(kind, "renew.acme.test", renewing);
    let (issued, expires) = due(5);
    store_certificate(&world.pool, "renew.acme.test", issued, expires).await?;
    // Due, its record gone, still serving: kept, and the failure kept as cname-removed.
    world
        .add_domain(kind, "blip.acme.test", ordered, now)
        .await?;
    store_certificate(&world.pool, "blip.acme.test", issued, expires).await?;
    // Expired, its record gone: removed, and the domain no longer ordered.
    let dead = world
        .add_domain(kind, "dead.acme.test", ordered, now)
        .await?;
    let (issued_long_ago, expired) = due(-2);
    store_certificate(&world.pool, "dead.acme.test", issued_long_ago, expired).await?;
    // Not due yet.
    let fresh = world
        .add_domain(kind, "fresh.acme.test", ordered, now)
        .await?;
    world.reaches(kind, "fresh.acme.test", fresh);
    let (issued_recently, expires_later) = due(60);
    store_certificate(
        &world.pool,
        "fresh.acme.test",
        issued_recently,
        expires_later,
    )
    .await?;
    // A dashboard's certificate, due: not this run's.
    let board = world
        .add_domain(CustomDomainKind::Dashboard, "board.acme.test", ordered, now)
        .await?;
    world.reaches(CustomDomainKind::Dashboard, "board.acme.test", board);
    store_certificate(&world.pool, "board.acme.test", issued, expires).await?;
    // The ACME account's own record: no domain's.
    store_certificate(
        &world.pool,
        "__oneuptime_acme_account_key__",
        issued_long_ago,
        expired,
    )
    .await?;

    world.run(kind, CertificateStep::RenewCerts).await?;

    assert_eq!(world.ca.ordered(), vec!["renew.acme.test".to_string()]);
    let renewed_until = certificate_of(&world.pool, "renew.acme.test")
        .await?
        .ok_or("renewed away")?;
    assert!(renewed_until > now + Duration::days(80));

    assert_eq!(
        certificate_of(&world.pool, "blip.acme.test").await?,
        Some(expires)
    );
    let failures = failures_of(world.cache.as_ref(), &["blip.acme.test".to_string()]).await;
    let blip = failures
        .get("blip.acme.test")
        .ok_or("the CNAME failure was not kept")?;
    assert_eq!(blip.cause.as_deref(), Some("cname-removed"));
    assert!(blip
        .error
        .contains("because its CNAME record could not be verified"));

    assert_eq!(certificate_of(&world.pool, "dead.acme.test").await?, None);
    let dead_row = world.row(kind, dead).await?;
    assert!(
        !dead_row.ordered && !dead_row.provisioned && dead_row.verified,
        "{dead_row:?}"
    );

    assert_eq!(
        certificate_of(&world.pool, "fresh.acme.test").await?,
        Some(expires_later)
    );
    assert_eq!(
        certificate_of(&world.pool, "board.acme.test").await?,
        Some(expires)
    );
    assert!(
        certificate_of(&world.pool, "__oneuptime_acme_account_key__")
            .await?
            .is_some()
    );

    // The dashboards' run renews the dashboard's.
    world
        .run(CustomDomainKind::Dashboard, CertificateStep::RenewCerts)
        .await?;
    assert!(world.ca.ordered().contains(&"board.acme.test".to_string()));
    Ok(())
}

#[tokio::test]
async fn a_renewal_run_takes_the_certificates_closest_to_expiring_up_to_its_kinds_cap() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets(TARGET)).await?;
    let now = Utc::now();
    let ordered = Flags {
        verified: true,
        ordered: true,
        provisioned: true,
        custom: false,
    };
    // Twelve of each kind due: `<kind>0` expires first, and two of them have expired already.
    let kinds = [
        (CustomDomainKind::StatusPage, "page"),
        (CustomDomainKind::Dashboard, "board"),
        (CustomDomainKind::Form, "form"),
    ];
    for (kind, prefix) in kinds {
        for index in 0..12_i64 {
            let name = format!("{prefix}{index}.acme.test");
            let id = world.add_domain(kind, &name, ordered, now).await?;
            world.reaches(kind, &name, id);
            let expires_at = now + Duration::days(index - 1) - Duration::hours(1);
            store_certificate(
                &world.pool,
                &name,
                expires_at - Duration::days(90),
                expires_at,
            )
            .await?;
        }
    }
    let names = |prefix: &str, indexes: std::ops::RangeInclusive<i64>| -> Vec<String> {
        indexes
            .map(|index| format!("{prefix}{index}.acme.test"))
            .collect()
    };
    let ordered_of = |prefix: &str| -> Vec<String> {
        let mut ordered: Vec<String> = world
            .ca
            .ordered()
            .into_iter()
            .filter(|name| name.starts_with(prefix))
            .collect();
        ordered.sort_by_key(|name| (name.len(), name.clone()));
        ordered
    };

    // Status pages: ten a run, the ten that still serve before the two that have expired.
    world
        .run(CustomDomainKind::StatusPage, CertificateStep::RenewCerts)
        .await?;
    assert_eq!(ordered_of("page"), names("page", 2..=11));
    // Dashboards and forms: five a run, the five closest to expiring.
    for (kind, prefix) in [
        (CustomDomainKind::Dashboard, "board"),
        (CustomDomainKind::Form, "form"),
    ] {
        world.run(kind, CertificateStep::RenewCerts).await?;
        assert_eq!(ordered_of(prefix), names(prefix, 2..=6));
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Switched off
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn a_dashboards_jobs_do_nothing_without_its_cname_record() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(pool, targets("")).await?;
    let kind = CustomDomainKind::Dashboard;
    let id = world
        .add_domain(
            kind,
            "off.acme.test",
            Flags {
                verified: true,
                ..Flags::default()
            },
            Utc::now(),
        )
        .await?;
    world.reaches(kind, "off.acme.test", id);
    for step in CertificateStep::ALL {
        let summary = world.run(kind, step).await?;
        assert!(
            summary.contains("DASHBOARD_CNAME_RECORD is not set"),
            "{summary}"
        );
    }
    assert!(world.ca.ordered().is_empty());
    assert!(world.reach.asked().is_empty());
    assert!(!world.row(kind, id).await?.ordered);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// NotifyCustomDomainOwners
// ---------------------------------------------------------------------------------------

mod notices {
    use super::*;
    use ou_domain_core::custom_domain_certificates::jobs::{
        register_notify_executor, NoticeSettings, NOTIFY_CUSTOM_DOMAIN_OWNERS,
    };
    use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
    use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
    use ou_notifications::email_settings::{
        EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
    };
    use ou_notifications::email_store::PgEmailStore;
    use ou_notifications::email_templates::EmailRenderSettings;

    /// The emails the mail service was given, kept.
    #[derive(Debug, Default)]
    struct Outbox(Mutex<Vec<EmailMessage>>);

    #[derive(Debug)]
    struct Keeping(Arc<Outbox>);

    #[async_trait]
    impl MailTransport for Keeping {
        fn provider_name(&self) -> &'static str {
            "Keeping"
        }

        async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
            self.0 .0.lock().push(message.clone());
            Ok(None)
        }
    }

    #[async_trait]
    impl MailTransports for Keeping {
        async fn transport(
            &self,
            _server: &EmailServer,
            _timeout: Option<std::time::Duration>,
        ) -> Result<Box<dyn MailTransport>, EmailSendError> {
            Ok(Box::new(Keeping(Arc::clone(&self.0))))
        }

        fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
            Box::new(Keeping(Arc::clone(&self.0)))
        }
    }

    fn service_of(pool: &PgPool) -> Arc<PgService> {
        Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        ))
    }

    /// The project's owner, as a member of its owners' team, and the server's mail settings
    /// the owners' email goes out with.
    async fn owner(world: &World, email: &str) -> Result<Uuid, sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
                   "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
               VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.example.com', 587,
                       'certificates@example.com', 'OneUptime')
               ON CONFLICT ("_id") DO UPDATE SET
                   "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
                   "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
                   "smtpFromName" = EXCLUDED."smtpFromName""#,
        )
        .bind(Uuid::nil())
        .execute(&world.pool)
        .await?;
        let team = Uuid::new_v4();
        let user = Uuid::new_v4();
        sqlx::query(r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Owners', $3, 1)"#)
            .bind(team)
            .bind(world.project_id)
            .bind(format!("team-{}", team.simple()))
            .execute(&world.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "version")
               VALUES ($1, $2, $3, 'ProjectOwner', 'All', FALSE, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(world.project_id)
        .bind(team)
        .execute(&world.pool)
        .await?;
        sqlx::query(r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "version") VALUES ($1, 'Olive', $2, $3, TRUE, 1)"#)
            .bind(user)
            .bind(email)
            .bind(format!("usr-{}", user.simple()))
            .execute(&world.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ($1, $2, $3, $4, TRUE, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(world.project_id)
        .bind(team)
        .bind(user)
        .execute(&world.pool)
        .await?;
        Ok(user)
    }

    async fn notice_of(
        world: &World,
        kind: CustomDomainKind,
        id: Uuid,
    ) -> Result<Option<Value>, sqlx::Error> {
        let (table, _, _) = world.parent(kind);
        sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "certificateNotice" FROM "{table}" WHERE "_id" = $1"#
        )))
        .bind(id)
        .fetch_one(&world.pool)
        .await
    }

    async fn notify(
        world: &World,
        outbox: &Arc<Outbox>,
        settings: NoticeSettings,
    ) -> Result<String, Box<dyn std::error::Error>> {
        let service = service_of(&world.pool);
        let mail = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(Arc::clone(&service))),
            Arc::new(Keeping(Arc::clone(outbox))),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings {
                branding: None,
                is_billing_enabled: false,
                server_support_email: None,
                year: None,
            },
            "https://oneuptime.acme.test/admin".to_string(),
        ));
        let mut registry = DomainExecutorRegistry::new(Arc::new(InMemoryDomainExecutor::default()));
        register_notify_executor(&mut registry, &world.certs, service, Some(mail), settings);
        let spec = core_job_catalog()
            .iter()
            .find(|spec| spec.name == NOTIFY_CUSTOM_DOMAIN_OWNERS)
            .ok_or("the notice is not in the catalog")?;
        let ctx = WorkerJobContext::new(
            NOTIFY_CUSTOM_DOMAIN_OWNERS,
            QueueName::Worker,
            Value::Null,
            JobDeadline::with_timeout(std::time::Duration::from_secs(1_800)),
        );
        Ok(registry.resolve(spec).execute(spec, &ctx).await?.summary)
    }

    fn settings(may_tell: bool) -> NoticeSettings {
        NoticeSettings {
            may_tell,
            primary_host: "oneuptime.acme.test".to_string(),
            dashboard_url: Some("https://oneuptime.acme.test/dashboard".to_string()),
        }
    }

    #[tokio::test]
    async fn the_owners_hear_once_of_each_domain_whose_certificate_is_about_to_stop_working(
    ) -> TestResult {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let world = World::new(pool, targets(TARGET)).await?;
        owner(&world, "olive@acme.test").await?;
        let now = Utc::now();
        let since = micros(now - Duration::days(30));
        let ordered = Flags {
            verified: true,
            ordered: true,
            provisioned: true,
            custom: false,
        };

        // A free certificate whose renewal has failed for two days, over a CAA record: ten days left.
        let failing = world
            .add_domain(
                CustomDomainKind::StatusPage,
                "failing.acme.test",
                ordered,
                since,
            )
            .await?;
        store_certificate(
            &world.pool,
            "failing.acme.test",
            now - Duration::days(80),
            now + Duration::days(10),
        )
        .await?;
        record_failure(
            world.cache.as_ref(),
            "failing.acme.test",
            "A CAA record on failing.acme.test leaves Let's Encrypt out.",
            Some(CertificateOrderFailureCause::Caa),
            now - Duration::days(2),
        )
        .await;
        record_failure(
            world.cache.as_ref(),
            "failing.acme.test",
            "A CAA record on failing.acme.test leaves Let's Encrypt out.",
            Some(CertificateOrderFailureCause::Caa),
            now - Duration::hours(1),
        )
        .await;
        // A certificate its owner uploaded, expiring in 20 days.
        let uploaded = world
            .add_domain(
                CustomDomainKind::Form,
                "uploaded.acme.test",
                Flags {
                    custom: true,
                    verified: true,
                    ..Flags::default()
                },
                since,
            )
            .await?;
        sqlx::query(
            r#"UPDATE "FormDomain" SET "customCertificateExpiresAt" = $1 WHERE "_id" = $2"#,
        )
        .bind(now + Duration::days(20))
        .bind(uploaded)
        .execute(&world.pool)
        .await?;
        // Port 80 closed for two domains: the server's, not a project's.
        for name in ["closed-a.acme.test", "closed-b.acme.test"] {
            world
                .add_domain(CustomDomainKind::StatusPage, name, ordered, since)
                .await?;
            store_certificate(
                &world.pool,
                name,
                now - Duration::days(80),
                now + Duration::days(10),
            )
            .await?;
            record_failure(
                world.cache.as_ref(),
                name,
                "Let's Encrypt could not connect to port 80.",
                Some(CertificateOrderFailureCause::Connection),
                now - Duration::days(3),
            )
            .await;
        }
        // Healthy.
        let healthy = world
            .add_domain(
                CustomDomainKind::Dashboard,
                "healthy.acme.test",
                ordered,
                since,
            )
            .await?;
        store_certificate(
            &world.pool,
            "healthy.acme.test",
            now - Duration::days(10),
            now + Duration::days(80),
        )
        .await?;

        let outbox = Arc::new(Outbox::default());
        let summary = notify(&world, &outbox, settings(true)).await?;
        assert!(
            summary
                .contains("2 certificate notices kept, 2 domains told to the owners of 1 projects"),
            "{summary}"
        );

        // One email to the owner, naming both domains.
        let sent = outbox.0.lock().clone();
        assert_eq!(sent.len(), 1, "{sent:?}");
        let email = sent.first().ok_or("no email")?;
        assert_eq!(email.to, "olive@acme.test");
        assert_eq!(
            email.subject,
            "2 custom domains of Acme stop opening over HTTPS soon"
        );
        assert!(email.html.contains("failing.acme.test"), "{}", email.html);
        assert!(
            email
                .html
                .contains("Its certificate has failed to renew for more than a day: A CAA record"),
            "{}",
            email.html
        );
        assert!(email.html.contains("uploaded.acme.test"));
        assert!(email.html.contains(&format!(
            "https://oneuptime.acme.test/dashboard/{}/status-pages/{}/domains",
            world.project_id, world.status_page_id
        )));
        assert!(!email.html.contains("closed-a.acme.test"));

        // Each told domain's row keeps the notice, told; its updatedAt is left as it was.
        let kept = notice_of(&world, CustomDomainKind::StatusPage, failing)
            .await?
            .ok_or("no notice kept")?;
        assert_eq!(kept["state"], "renewal-failing");
        assert!(kept["toldAt"].is_string(), "{kept}");
        assert_eq!(
            world
                .row(CustomDomainKind::StatusPage, failing)
                .await?
                .updated_at,
            since
        );
        let kept_upload = notice_of(&world, CustomDomainKind::Form, uploaded)
            .await?
            .ok_or("no notice kept")?;
        assert_eq!(kept_upload["state"], "uploaded-expires-soon");
        assert_eq!(
            notice_of(&world, CustomDomainKind::Dashboard, healthy).await?,
            None
        );

        // The next run finds the same: nobody is told again.
        let again = notify(&world, &outbox, settings(true)).await?;
        assert!(
            again.contains("0 certificate notices kept, 0 domains told"),
            "{again}"
        );
        assert_eq!(outbox.0.lock().len(), 1);
        Ok(())
    }

    #[tokio::test]
    async fn with_the_emails_off_the_rows_keep_what_was_found_and_nobody_is_emailed() -> TestResult
    {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let world = World::new(pool, targets(TARGET)).await?;
        owner(&world, "olive@acme.test").await?;
        let now = Utc::now();
        let removed = world
            .add_domain(
                CustomDomainKind::Dashboard,
                "removed.acme.test",
                Flags {
                    verified: true,
                    ordered: true,
                    ..Flags::default()
                },
                now - Duration::days(5),
            )
            .await?;
        store_certificate(
            &world.pool,
            "removed.acme.test",
            now - Duration::days(60),
            now + Duration::days(30),
        )
        .await?;
        record_failure(world.cache.as_ref(), "removed.acme.test", "We could not renew the certificate of removed.acme.test because its CNAME record could not be verified.", Some(CertificateOrderFailureCause::CnameRemoved), now - Duration::days(2)).await;

        let outbox = Arc::new(Outbox::default());
        notify(&world, &outbox, settings(false)).await?;
        assert!(outbox.0.lock().is_empty());
        let kept = notice_of(&world, CustomDomainKind::Dashboard, removed)
            .await?
            .ok_or("no notice kept")?;
        assert_eq!(kept["state"], "cname-removed");
        assert!(kept["toldAt"].is_null(), "{kept}");
        Ok(())
    }
}
