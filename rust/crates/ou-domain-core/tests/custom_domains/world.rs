//! A project with a status page, a dashboard and a form on custom domains, on a fresh
//! PostgreSQL, with the in-process cache standing in for Valkey: domains made as the Custom
//! Domains API makes them, a certificate authority that keeps what it is asked to order as the
//! ACME client does, and fakes of the domains' verification addresses and of DNS.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::custom_domain_certificates::domains::{
    verification_url, CnameTargets, CustomDomainCertificates,
};
use ou_domain_core::custom_domain_certificates::jobs::{self, CertificateStep};
use ou_domain_core::custom_domain_certificates::orders::{
    CertificateAuthority, CertificateOrderError, CertificateOrderFailureCause, CertificateOrders,
};
use ou_domain_core::custom_domain_certificates::reach::{DnsLookup, DomainReach};
use ou_domain_core::custom_domains::{DnsLookupAnswer, DnsLookupFailure};
use ou_domain_core::state::CustomDomainKind;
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

pub(crate) type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) const TARGET: &str = "oneuptime.acme.test";
pub(crate) const SECRET: &str = "custom-domain-certificates-secret";

// ---------------------------------------------------------------------------------------
// Fakes: the certificate authority, the domains' verification addresses, DNS
// ---------------------------------------------------------------------------------------

/// Orders as the ACME client does: one order per call, the certificate kept in
/// `AcmeCertificate`, its row for the name replaced in place.
#[derive(Debug)]
pub(crate) struct FakeCa {
    pub(crate) pool: PgPool,
    pub(crate) lets_encrypt: bool,
    pub(crate) refusal: Mutex<Option<String>>,
    pub(crate) failing: Mutex<HashMap<String, CertificateOrderError>>,
    /// How long each order takes.
    pub(crate) takes: Mutex<std::time::Duration>,
    pub(crate) ordered: Mutex<Vec<String>>,
}

impl FakeCa {
    pub(crate) fn new(pool: PgPool) -> Self {
        Self {
            pool,
            lets_encrypt: true,
            refusal: Mutex::new(None),
            failing: Mutex::new(HashMap::new()),
            takes: Mutex::new(std::time::Duration::ZERO),
            ordered: Mutex::new(Vec::new()),
        }
    }

    pub(crate) fn ordered(&self) -> Vec<String> {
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
        let takes = *self.takes.lock();
        tokio::time::sleep(takes).await;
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
pub(crate) struct FakeReach {
    pub(crate) answers: Mutex<HashMap<String, u16>>,
    pub(crate) asked: Mutex<Vec<String>>,
}

impl FakeReach {
    pub(crate) fn answer(&self, url: &str, status: u16) {
        self.answers.lock().insert(url.to_string(), status);
    }

    pub(crate) fn asked(&self) -> Vec<String> {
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
pub(crate) struct FakeDns {
    pub(crate) cnames: Mutex<HashMap<String, String>>,
}

impl FakeDns {
    pub(crate) fn point(&self, name: &str, target: &str) {
        self.cnames
            .lock()
            .insert(name.to_string(), format!("{target}."));
    }

    pub(crate) fn remove(&self, name: &str) {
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

pub(crate) struct World {
    pub(crate) pool: PgPool,
    pub(crate) cache: Arc<dyn CacheBackend>,
    pub(crate) ca: Arc<FakeCa>,
    pub(crate) reach: Arc<FakeReach>,
    pub(crate) dns: Arc<FakeDns>,
    pub(crate) certs: Arc<CustomDomainCertificates>,
    pub(crate) project_id: Uuid,
    pub(crate) apex_id: Uuid,
    pub(crate) status_page_id: Uuid,
    pub(crate) dashboard_id: Uuid,
    pub(crate) form_id: Uuid,
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Flags {
    pub(crate) verified: bool,
    pub(crate) ordered: bool,
    pub(crate) provisioned: bool,
    pub(crate) custom: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RowNow {
    pub(crate) verified: bool,
    pub(crate) ordered: bool,
    pub(crate) provisioned: bool,
    pub(crate) updated_at: DateTime<Utc>,
}

pub(crate) fn targets(dashboard: &str) -> CnameTargets {
    CnameTargets {
        status_page: TARGET.to_string(),
        dashboard: dashboard.to_string(),
        form: TARGET.to_string(),
    }
}

/// Where a world keeps its counters, its failures and its locks.
pub(crate) struct Keeping {
    pub(crate) cache: Arc<dyn CacheBackend>,
    pub(crate) counters: Arc<dyn AtomicCacheBackend>,
    pub(crate) locks: Semaphore,
}

impl Keeping {
    /// In this process, as a server without Valkey keeps them.
    pub(crate) fn in_process() -> Self {
        let cache = Arc::new(LocalCacheBackend::new(10_000));
        Self {
            cache: Arc::clone(&cache) as Arc<dyn CacheBackend>,
            counters: cache,
            locks: Semaphore::in_process(),
        }
    }
}

impl World {
    pub(crate) async fn new(
        pool: PgPool,
        targets: CnameTargets,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let ca = FakeCa::new(pool.clone());
        Self::over(pool, targets, ca, Keeping::in_process()).await
    }

    /// A world whose certificates `ca` issues, its counts kept in `keeping`.
    pub(crate) async fn over(
        pool: PgPool,
        targets: CnameTargets,
        ca: FakeCa,
        keeping: Keeping,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let ca = Arc::new(ca);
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
            Arc::clone(&keeping.cache),
            Some(keeping.counters),
            keeping.locks,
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
            cache: keeping.cache,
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

    pub(crate) async fn seed(&self) -> Result<(), sqlx::Error> {
        let suffix = self.project_id.simple().to_string();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', $2, 1)"#)
            .bind(self.project_id)
            .bind(format!("acme-{suffix}"))
            .execute(&self.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "domainVerificationText", "isVerified", "slug", "version")
               VALUES ($1, $2, 'acme.test', $3, true, $4, 1)"#,
        )
        .bind(self.apex_id)
        .bind(self.project_id)
        .bind(format!("verify-{suffix}"))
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

    pub(crate) fn parent(&self, kind: CustomDomainKind) -> (&'static str, &'static str, Uuid) {
        match kind {
            CustomDomainKind::StatusPage => {
                ("StatusPageDomain", "statusPageId", self.status_page_id)
            }
            CustomDomainKind::Dashboard => ("DashboardDomain", "dashboardId", self.dashboard_id),
            CustomDomainKind::Form => ("FormDomain", "formId", self.form_id),
        }
    }

    /// A domain as the Custom Domains API adds it, last changed at `updated_at`.
    pub(crate) async fn add_domain(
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

    pub(crate) async fn row(
        &self,
        kind: CustomDomainKind,
        id: Uuid,
    ) -> Result<RowNow, sqlx::Error> {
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
    pub(crate) fn reaches(&self, kind: CustomDomainKind, full_domain: &str, id: Uuid) {
        self.reach.answer(
            &verification_url(kind, "http", full_domain, &token(id)),
            200,
        );
    }

    /// The domain serves its certificate: its verification address answers over HTTPS.
    pub(crate) fn serves(&self, kind: CustomDomainKind, full_domain: &str, id: Uuid) {
        self.reach.answer(
            &verification_url(kind, "https", full_domain, &token(id)),
            200,
        );
    }

    pub(crate) async fn run(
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

    pub(crate) async fn count(
        &self,
        key: &str,
    ) -> Result<Option<String>, Box<dyn std::error::Error>> {
        Ok(self.cache.get(key).await?)
    }
}

pub(crate) fn token(id: Uuid) -> String {
    format!("token-{}", id.simple())
}

pub(crate) async fn store_certificate(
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

pub(crate) async fn certificate_of(
    pool: &PgPool,
    domain: &str,
) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "expiresAt" FROM "AcmeCertificate" WHERE "domain" = $1 AND "deletedAt" IS NULL
           ORDER BY "expiresAt" DESC LIMIT 1"#,
    )
    .bind(domain)
    .fetch_optional(pool)
    .await
}

/// `at` as PostgreSQL keeps it: to the microsecond.
pub(crate) fn micros(at: DateTime<Utc>) -> DateTime<Utc> {
    DateTime::from_timestamp_micros(at.timestamp_micros()).unwrap_or(at)
}

/// A moment the CNAME sweep never checks a domain at: three days and two hours before now,
/// neither in the last hour, nor the last day, nor in the hour of the day it is now.
pub(crate) fn long_ago() -> DateTime<Utc> {
    micros(Utc::now() - Duration::days(3) - Duration::hours(2))
}
