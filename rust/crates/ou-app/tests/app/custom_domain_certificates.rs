//! The certificate jobs with this server's own ACME client (#14509): a status page's verified
//! domain, and the installation's own host, are ordered their certificates from a certificate
//! authority of the test's own (`ou_frontend_host::acme_testing`), which checks the HTTP-01
//! challenge the server keeps for each and issues a real certificate; the certificate is kept
//! where the ingress reads it. Nothing reaches Let's Encrypt.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_admin::certificates::{CertificateRows, EncryptionSecrets, PgCertificateRows};
use ou_admin::tls_certificates::{read_certificate_order_failure, TlsCertificateSettings};
use ou_app::custom_domain_certificates::AcmeAuthority;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::custom_domain_certificates::domains::{
    verification_url, CnameTargets, CustomDomainCertificates,
};
use ou_domain_core::custom_domain_certificates::jobs::{self, CertificateStep};
use ou_domain_core::custom_domain_certificates::orders::{
    failures_of, CertificateAuthority, CertificateOrders,
};
use ou_domain_core::custom_domain_certificates::primary_host::ENSURE_PRIMARY_HOST_CERTIFICATE;
use ou_domain_core::custom_domain_certificates::reach::{DnsLookup, DomainReach};
use ou_domain_core::custom_domains::DnsLookupAnswer;
use ou_domain_core::state::CustomDomainKind;
use ou_frontend_host::acme::AcmeProblemDetails;
use ou_frontend_host::acme_testing::{executor_for, ChallengeCheck, MockAcmeServer};
use ou_frontend_host::tls::compile_certified_key;
use ou_workers::catalog::{core_job_catalog, DomainExecutorRegistry, InMemoryDomainExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::TestResult;

const SECRET: &str = "custom-domain-certificates-app-secret";
const TARGET: &str = "oneuptime.acme.test";
/// The installation's own host.
const HOST: &str = "oneuptime.acme.test";

/// The domains answer their verification address: they reach this installation.
#[derive(Debug, Default)]
struct Reaching {
    answering: Mutex<Vec<String>>,
}

#[async_trait]
impl DomainReach for Reaching {
    async fn get(&self, url: &str, _target_label: &str) -> Result<u16, String> {
        if self
            .answering
            .lock()
            .iter()
            .any(|answering| answering == url)
        {
            Ok(200)
        } else {
            Err("connect ECONNREFUSED".to_string())
        }
    }
}

#[derive(Debug, Default)]
struct NoRecords;

#[async_trait]
impl DnsLookup for NoRecords {
    async fn resolve_cname(&self, _name: &str) -> DnsLookupAnswer {
        DnsLookupAnswer {
            values: Vec::new(),
            failure: None,
            error_code: None,
        }
    }

    async fn resolve_addresses(&self, _name: &str) -> DnsLookupAnswer {
        DnsLookupAnswer {
            values: Vec::new(),
            failure: None,
            error_code: None,
        }
    }
}

struct Installation {
    pool: PgPool,
    cache: Arc<LocalCacheBackend>,
    reach: Arc<Reaching>,
    certs: Arc<CustomDomainCertificates>,
    host: TlsCertificateSettings,
}

impl Installation {
    fn new(pool: PgPool, directory_url: String) -> Self {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let reach = Arc::new(Reaching::default());
        let mut env = EnvSource::new();
        // Free certificates are on, so the server makes its account key and keeps it,
        // encrypted with the installation's secret as every private key it keeps.
        env.set("CUSTOM_DOMAIN_CERTIFICATES", "letsencrypt");
        env.set("ENCRYPTION_SECRET", SECRET);
        env.set("HOST", HOST);
        env.set("PROVISION_SSL", "true");
        let host = TlsCertificateSettings::from_env(&env);
        let authority = AcmeAuthority::with_executor(
            env,
            pool.clone(),
            Arc::new(move |_env: &EnvSource, _over_dns: bool| Ok(executor_for(&directory_url))),
        );
        let orders = CertificateOrders::new(
            pool.clone(),
            Arc::clone(&cache) as Arc<dyn CacheBackend>,
            Some(Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>),
            Semaphore::in_process(),
            Arc::new(authority) as Arc<dyn CertificateAuthority>,
        );
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let certs = Arc::new(CustomDomainCertificates::new(
            orders,
            service,
            Arc::clone(&reach) as Arc<dyn DomainReach>,
            Arc::new(NoRecords) as Arc<dyn DnsLookup>,
            CnameTargets {
                status_page: TARGET.to_string(),
                dashboard: TARGET.to_string(),
                form: TARGET.to_string(),
            },
        ));
        Self {
            pool,
            cache,
            reach,
            certs,
            host,
        }
    }

    /// A verified status page domain, as Check now leaves it: no certificate ordered yet.
    async fn verified_status_page_domain(&self, full_domain: &str) -> Result<Uuid, sqlx::Error> {
        let project = Uuid::new_v4();
        let apex = Uuid::new_v4();
        let page = Uuid::new_v4();
        let id = Uuid::new_v4();
        let suffix = project.simple().to_string();
        sqlx::query(r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', $2, 1)"#)
            .bind(project)
            .bind(format!("acme-{suffix}"))
            .execute(&self.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "Domain" ("_id", "projectId", "domain", "domainVerificationText", "isVerified", "slug", "version")
               VALUES ($1, $2, 'acme.test', 'verify', true, $3, 1)"#,
        )
        .bind(apex)
        .bind(project)
        .bind(format!("domain-{suffix}"))
        .execute(&self.pool)
        .await?;
        sqlx::query(r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Status', $3, 1)"#)
            .bind(page)
            .bind(project)
            .bind(format!("status-{suffix}"))
            .execute(&self.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "StatusPageDomain" ("_id", "projectId", "domainId", "statusPageId", "subdomain",
                   "fullDomain", "cnameVerificationToken", "isCnameVerified", "isSslOrdered",
                   "isSslProvisioned", "isCustomCertificate", "version")
               VALUES ($1, $2, $3, $4, 'shop', $5, $6, true, false, false, false, 1)"#,
        )
        .bind(id)
        .bind(project)
        .bind(apex)
        .bind(page)
        .bind(full_domain)
        .bind(format!("token-{}", id.simple()))
        .execute(&self.pool)
        .await?;
        self.reach.answering.lock().push(verification_url(
            CustomDomainKind::StatusPage,
            "http",
            full_domain,
            &format!("token-{}", id.simple()),
        ));
        Ok(id)
    }

    async fn run(&self, step: CertificateStep) -> TestResult {
        self.run_job(&step.job_name(CustomDomainKind::StatusPage))
            .await
    }

    async fn run_job(&self, name: &str) -> TestResult {
        let mut registry = DomainExecutorRegistry::new(Arc::new(InMemoryDomainExecutor::default()));
        jobs::register_executors(&mut registry, &self.certs);
        jobs::register_primary_host_executor(&mut registry, &self.certs, self.host.clone());
        let spec = core_job_catalog()
            .iter()
            .find(|spec| spec.name == name)
            .ok_or("the job is not in the catalog")?;
        let ctx = WorkerJobContext::new(
            name,
            QueueName::Worker,
            Value::Null,
            JobDeadline::with_timeout(std::time::Duration::from_secs(600)),
        );
        registry.resolve(spec).execute(spec, &ctx).await?;
        Ok(())
    }

    async fn flags(&self, id: Uuid) -> Result<(bool, bool), sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "isCnameVerified", "isSslOrdered" FROM "StatusPageDomain" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
    }

    async fn challenges_left(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AcmeChallenge""#)
            .fetch_one(&self.pool)
            .await
    }
}

#[tokio::test]
async fn a_verified_domain_is_ordered_its_certificate_and_it_is_kept_where_the_ingress_reads_it(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let ca = MockAcmeServer::start(ChallengeCheck::Postgres(pool.clone())).await?;
    let installation = Installation::new(pool.clone(), ca.directory_url());
    let id = installation
        .verified_status_page_domain("shop.acme.test")
        .await?;

    installation.run(CertificateStep::OrderSsl).await?;

    // One order, whose HTTP-01 challenge the server kept as the CA fetches it.
    assert_eq!(ca.ordered_domains(), vec!["shop.acme.test".to_string()]);
    assert_eq!(ca.validated_domains(), vec!["shop.acme.test".to_string()]);
    // The certificate the CA issued, where the ingress reads it, with the key it was issued for.
    let rows = PgCertificateRows::new(pool.clone(), EncryptionSecrets::new(SECRET, None));
    let kept = rows
        .acme_certificate_of("shop.acme.test")
        .await?
        .ok_or("no certificate kept")?;
    let certificate = kept.certificate.ok_or("the certificate is empty")?;
    let key = kept.key.ok_or("the key is empty")?;
    compile_certified_key(&certificate, &key)?;
    // At rest, the key is OneUptime's ciphertext.
    let stored_key: String = sqlx::query_scalar(
        r#"SELECT "certificateKey" FROM "AcmeCertificate" WHERE "domain" = 'shop.acme.test'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(
        stored_key.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX),
        "the key is kept in plaintext"
    );
    let expires_at: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT "expiresAt" FROM "AcmeCertificate" WHERE "domain" = 'shop.acme.test'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert!(expires_at > Utc::now() + Duration::days(89), "{expires_at}");
    // The domain is ordered, and the challenge is gone.
    assert_eq!(installation.flags(id).await?, (true, true));
    assert_eq!(installation.challenges_left().await?, 0);
    let failures = failures_of(installation.cache.as_ref(), &["shop.acme.test".to_string()]).await;
    assert!(failures.is_empty(), "{failures:?}");
    Ok(())
}

#[tokio::test]
async fn an_order_the_ca_refuses_is_kept_with_its_reason_and_cause_and_nothing_is_stored(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let ca = MockAcmeServer::start(ChallengeCheck::Postgres(pool.clone())).await?;
    ca.fail_challenges_with(Some(AcmeProblemDetails {
        problem_type: "urn:ietf:params:acme:error:caa".to_string(),
        detail: "CAA record for acme.test prevents issuance".to_string(),
        status: Some(403),
        subproblems: Vec::new(),
    }));
    let installation = Installation::new(pool.clone(), ca.directory_url());
    let id = installation
        .verified_status_page_domain("caa.acme.test")
        .await?;

    installation.run(CertificateStep::OrderSsl).await?;

    assert_eq!(ca.ordered_domains(), vec!["caa.acme.test".to_string()]);
    let failures = failures_of(installation.cache.as_ref(), &["caa.acme.test".to_string()]).await;
    let failure = failures
        .get("caa.acme.test")
        .ok_or("the failure was not kept")?;
    assert_eq!(failure.cause.as_deref(), Some("caa"));
    assert_eq!(
        failure.error,
        "Let's Encrypt refused the certificate for caa.acme.test: CAA record for acme.test prevents issuance. Add letsencrypt.org to that CAA record (0 issue \"letsencrypt.org\"), or remove the record."
    );
    let kept: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "AcmeCertificate" WHERE "domain" = 'caa.acme.test'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(kept, 0);
    assert_eq!(installation.flags(id).await?, (true, false));
    assert_eq!(installation.challenges_left().await?, 0);

    // The next run waits out the domain's back-off: the CA is not asked again.
    installation.run(CertificateStep::OrderSsl).await?;
    assert_eq!(ca.ordered_domains().len(), 1);
    Ok(())
}

#[tokio::test]
async fn hosts_certificate_is_ordered_as_every_other_and_its_failure_kept() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let ca = MockAcmeServer::start(ChallengeCheck::Postgres(pool.clone())).await?;
    let installation = Installation::new(pool.clone(), ca.directory_url());

    // Port 80 of HOST closed: OneUptime Health reads why, and what to do about it.
    ca.fail_challenges_with(Some(AcmeProblemDetails {
        problem_type: "urn:ietf:params:acme:error:connection".to_string(),
        detail: "203.0.113.7: Fetching http://oneuptime.acme.test/: Timeout during connect"
            .to_string(),
        status: Some(400),
        subproblems: Vec::new(),
    }));
    let failed = installation.run_job(ENSURE_PRIMARY_HOST_CERTIFICATE).await;
    let failed = failed.err().ok_or("an order that failed")?.to_string();
    let kept = read_certificate_order_failure(installation.cache.as_ref(), HOST)
        .await
        .ok_or("the failure was not kept")?;
    assert_eq!(kept.cause.as_deref(), Some("connection"));
    assert!(
        kept.error
            .contains("must reach oneuptime.acme.test on port 80"),
        "{}",
        kept.error
    );
    assert!(failed.contains(&kept.error), "{failed}");

    // Opened: the next run orders it, and the failure is forgotten.
    ca.fail_challenges_with(None);
    installation
        .run_job(ENSURE_PRIMARY_HOST_CERTIFICATE)
        .await?;
    let rows = PgCertificateRows::new(pool, EncryptionSecrets::new(SECRET, None));
    let certificate = rows
        .acme_certificate_of(HOST)
        .await?
        .ok_or("no certificate kept")?;
    compile_certified_key(
        &certificate.certificate.ok_or("the certificate is empty")?,
        &certificate.key.ok_or("the key is empty")?,
    )?;
    assert!(
        read_certificate_order_failure(installation.cache.as_ref(), HOST)
            .await
            .is_none()
    );
    assert_eq!(ca.ordered_domains(), vec![HOST.to_string(); 2]);

    // Nothing more to do: the CA is not asked again.
    installation
        .run_job(ENSURE_PRIMARY_HOST_CERTIFICATE)
        .await?;
    assert_eq!(ca.ordered_domains().len(), 2);
    Ok(())
}
