//! The certificate jobs with this server's own ACME client (#14509): a status page's verified
//! domain, and the installation's own host, are ordered their certificates from a certificate
//! authority of the test's own (`ou_frontend_host::acme_testing`), which checks the HTTP-01
//! challenge the server keeps for each and issues a real certificate; the certificate is kept
//! where the ingress reads it. Nothing reaches Let's Encrypt.

mod pebble;

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::{Path, Query};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_admin::certificates::{CertificateRows, EncryptionSecrets, PgCertificateRows};
use ou_admin::tls_certificates::{read_certificate_order_failure, TlsCertificateSettings};
use ou_app::custom_domain_certificates::AcmeAuthority;
use ou_app::datastores::AppCache;
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::custom_domain_certificates::domains::{
    verification_url, CnameTargets, CustomDomainCertificates,
};
use ou_domain_core::custom_domain_certificates::jobs::{self, CertificateStep};
use ou_domain_core::custom_domain_certificates::orders::{
    failures_of, CertificateAuthority, CertificateOrderError, CertificateOrderOutcome,
    CertificateOrderReason, CertificateOrders, OrderCert, NEW_CERTIFICATE_ORDERS_PER_WINDOW,
};
use ou_domain_core::custom_domain_certificates::primary_host::ENSURE_PRIMARY_HOST_CERTIFICATE;
use ou_domain_core::custom_domain_certificates::reach::{DnsLookup, DomainReach};
use ou_domain_core::custom_domains::DnsLookupAnswer;
use ou_domain_core::state::CustomDomainKind;
use ou_frontend_host::acme::{AcmeOrderExecutor, AcmeProblemDetails};
use ou_frontend_host::acme_testing::{
    executor_proving_with, ChallengeCheck, MockAcmeServer, TxtRecords,
};
use ou_frontend_host::dns01::{AcmeDnsProvider, CloudflareDns};
use ou_frontend_host::tls::compile_certified_key;
use ou_workers::catalog::{core_job_catalog, DomainExecutorRegistry, InMemoryDomainExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use parking_lot::Mutex;
use serde_json::{json, Value};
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

/// Cloudflare's API, as far as a DNS-01 challenge asks it: the zone `acme.test`, and its TXT
/// records, where the certificate authority looks them up.
struct FakeCloudflare {
    url: String,
    records: TxtRecords,
    /// What it refuses a record with.
    refusing: Arc<Mutex<Option<Value>>>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for FakeCloudflare {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl FakeCloudflare {
    async fn start() -> std::io::Result<Self> {
        Self::serving_with(None).await
    }

    /// One whose records the DNS server `dns` serves, as Pebble's own takes them.
    async fn serving_with(dns: Option<pebble::DnsServer>) -> std::io::Result<Self> {
        let records = TxtRecords::default();
        let refusing: Arc<Mutex<Option<Value>>> = Arc::default();
        let zones = |Query(query): Query<HashMap<String, String>>| async move {
            let found = query.get("name").is_some_and(|name| name == "acme.test");
            let zones = if found {
                json!([{ "id": "zone-1", "name": "acme.test" }])
            } else {
                json!([])
            };
            Json(json!({ "success": true, "result": zones }))
        };
        let (added, refused) = (Arc::clone(&records), Arc::clone(&refusing));
        let serving = dns.clone();
        let add = move |Json(record): Json<Value>| {
            let (added, refused) = (Arc::clone(&added), Arc::clone(&refused));
            let serving = serving.clone();
            async move {
                if let Some(errors) = refused.lock().clone() {
                    let answer = json!({ "success": false, "errors": errors });
                    return (StatusCode::FORBIDDEN, Json(answer));
                }
                let text = |name: &str| record[name].as_str().unwrap_or_default().to_string();
                if let Some(dns) = &serving {
                    dns.set_txt(&text("name"), &text("content")).await;
                }
                added.lock().insert(text("name"), text("content"));
                let answer = json!({ "success": true, "result": { "id": text("name") } });
                (StatusCode::OK, Json(answer))
            }
        };
        let removed = Arc::clone(&records);
        let remove = move |Path(id): Path<String>| {
            let (removed, dns) = (Arc::clone(&removed), dns.clone());
            async move {
                if let Some(dns) = &dns {
                    dns.clear_txt(&id).await;
                }
                removed.lock().remove(&id);
                Json(json!({ "success": true }))
            }
        };
        let app = Router::new()
            .route("/zones", get(zones))
            .route("/zones/zone-1/dns_records", post(add))
            .route("/zones/zone-1/dns_records/{id}", delete(remove));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            url,
            records,
            refusing,
            task,
        })
    }
}

/// The settings of an installation that orders its certificates itself.
fn settings() -> EnvSource {
    let mut env = EnvSource::new();
    // Free certificates are on, so the server makes its account key and keeps it,
    // encrypted with the installation's secret as every private key it keeps.
    env.set("CUSTOM_DOMAIN_CERTIFICATES", "letsencrypt");
    env.set("ENCRYPTION_SECRET", SECRET);
    env.set("HOST", HOST);
    env.set("PROVISION_SSL", "true");
    env
}

struct Installation {
    pool: PgPool,
    cache: Arc<LocalCacheBackend>,
    reach: Arc<Reaching>,
    certs: Arc<CustomDomainCertificates>,
    host: TlsCertificateSettings,
}

/// Makes the ACME client an order is placed with, given the DNS provider that proves the name.
type ClientOf =
    dyn Fn(Option<Arc<dyn AcmeDnsProvider>>) -> Result<AcmeOrderExecutor, String> + Send + Sync;

impl Installation {
    /// One that orders from the ACME server at `directory_url`, and proves every name on
    /// port 80.
    fn new(pool: PgPool, directory_url: String) -> Self {
        Self::proving_host_with(pool, directory_url, None)
    }

    /// The same, its own host proved over DNS through `cloudflare`.
    fn proving_host_with(
        pool: PgPool,
        directory_url: String,
        cloudflare: Option<&FakeCloudflare>,
    ) -> Self {
        let client_of = move |dns| Ok(executor_proving_with(&directory_url, dns));
        Self::with_client(pool, cloudflare, Box::new(client_of))
    }

    /// The same, ordering with the client `client_of` makes.
    fn with_client(
        pool: PgPool,
        cloudflare: Option<&FakeCloudflare>,
        client_of: Box<ClientOf>,
    ) -> Self {
        let mut env = settings();
        if cloudflare.is_some() {
            env.set("ACME_DNS_PROVIDER", "cloudflare");
            env.set("ACME_DNS_CLOUDFLARE_API_TOKEN", "token-1");
        }
        let cloudflare = cloudflare.map(|fake| fake.url.clone());
        let executor_of = move |_env: &EnvSource, may_prove_over_dns: bool| {
            let dns = match cloudflare.as_ref().filter(|_| may_prove_over_dns) {
                Some(url) => Some(
                    Arc::new(CloudflareDns::new("token-1")?.with_api(url.clone()))
                        as Arc<dyn AcmeDnsProvider>,
                ),
                None => None,
            };
            client_of(dns)
        };
        let authority =
            AcmeAuthority::with_executor(env.clone(), pool.clone(), Arc::new(executor_of));
        Self::ordering_from(pool, &env, authority)
    }

    /// The one `env` sets up, ordering from `authority`.
    fn ordering_from(pool: PgPool, env: &EnvSource, authority: AcmeAuthority) -> Self {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let reach = Arc::new(Reaching::default());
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
            host: TlsCertificateSettings::from_env(env),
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
               VALUES ($1, $2, 'acme.test', $3, true, $3, 1)"#,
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

    /// The certificate of `domain` that the ingress reads, which fits its key.
    async fn certificate_of(&self, domain: &str) -> TestResult<String> {
        let rows = PgCertificateRows::new(self.pool.clone(), EncryptionSecrets::new(SECRET, None));
        let kept = rows
            .acme_certificate_of(domain)
            .await?
            .ok_or("no certificate kept")?;
        let certificate = kept.certificate.ok_or("the certificate is empty")?;
        compile_certified_key(&certificate, &kept.key.ok_or("the key is empty")?)?;
        Ok(certificate)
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
    installation.certificate_of("shop.acme.test").await?;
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
    let installation = Installation::new(pool, ca.directory_url());

    // Port 80 of HOST closed: OneUptime Health reads why, and what to do about it.
    ca.fail_challenges_with(Some(AcmeProblemDetails {
        problem_type: "urn:ietf:params:acme:error:connection".to_string(),
        detail: "203.0.113.7: Fetching http://oneuptime.acme.test/: Timeout during connect"
            .to_string(),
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
    installation.certificate_of(HOST).await?;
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

#[tokio::test]
async fn hosts_name_is_proved_through_its_dns_provider_with_port_80_closed() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cloudflare = FakeCloudflare::start().await?;
    // The CA finds nothing on port 80: the TXT record is all it has.
    let ca = MockAcmeServer::start(ChallengeCheck::Dns(Arc::clone(&cloudflare.records))).await?;
    let installation = Installation::proving_host_with(pool, ca.directory_url(), Some(&cloudflare));

    // A token that may not add the record: the reason is kept, where OneUptime Health reads it.
    *cloudflare.refusing.lock() =
        Some(json!([{ "code": 10000, "message": "Authentication error" }]));
    let refused = installation.run_job(ENSURE_PRIMARY_HOST_CERTIFICATE).await;
    assert!(refused.is_err());
    let kept = read_certificate_order_failure(installation.cache.as_ref(), HOST)
        .await
        .ok_or("the failure was not kept")?;
    assert_eq!(
        kept.error,
        "Cloudflare refused to add the TXT record _acme-challenge.oneuptime.acme.test: Authentication error (10000). Check ACME_DNS_CLOUDFLARE_API_TOKEN: an API token of the Cloudflare account whose zone holds HOST, with Zone > Zone > Read and Zone > DNS > Edit for that zone."
    );
    assert!(ca.validated_domains().is_empty());

    // One that may: the certificate is issued, and the record removed again.
    *cloudflare.refusing.lock() = None;
    installation
        .run_job(ENSURE_PRIMARY_HOST_CERTIFICATE)
        .await?;
    assert_eq!(ca.validated_domains(), vec![HOST.to_string()]);
    assert!(cloudflare.records.lock().is_empty());
    installation.certificate_of(HOST).await?;
    assert!(
        read_certificate_order_failure(installation.cache.as_ref(), HOST)
            .await
            .is_none()
    );
    Ok(())
}

/// A stand-in for Let's Encrypt, whose orders take from the installation's allowance.
#[derive(Debug, Default)]
struct LetsEncrypt {
    orders: Mutex<Vec<String>>,
}

#[async_trait]
impl CertificateAuthority for LetsEncrypt {
    fn is_lets_encrypt(&self) -> bool {
        true
    }

    async fn order_and_store(&self, domain: &str) -> Result<(), CertificateOrderError> {
        self.orders.lock().push(domain.to_string());
        Ok(())
    }
}

/// The dashboard's orders count with the cache the server hands them, which could not count:
/// each was said to be one more than the installation may place, and none was placed (#17180).
#[tokio::test]
async fn a_certificate_asked_for_in_the_dashboard_is_ordered_within_the_allowance() -> TestResult {
    // Such an order asks nothing of the database.
    let pool = PgPool::connect_lazy("postgres://127.0.0.1:1/none")?;
    let cache = Arc::new(AppCache::Local(Arc::new(LocalCacheBackend::new(1_000))));
    let lets_encrypt = Arc::new(LetsEncrypt::default());
    let orders = CertificateOrders::new(
        pool,
        Arc::clone(&cache) as Arc<dyn CacheBackend>,
        Some(cache as Arc<dyn AtomicCacheBackend>),
        Semaphore::in_process(),
        Arc::clone(&lets_encrypt) as Arc<dyn CertificateAuthority>,
    );
    let mut outcomes = Vec::new();
    for number in 0..=NEW_CERTIFICATE_ORDERS_PER_WINDOW {
        let order = OrderCert {
            domain: &format!("status-{number}.acme.test"),
            reason: CertificateOrderReason::FirstCertificate,
            validate_cname: None,
            lock: None,
            share: None,
            deadline: None,
        };
        let outcome = orders.order_cert(order).await;
        outcomes.push(outcome.map_err(|failure| failure.said())?);
    }
    assert_eq!(outcomes.pop(), Some(CertificateOrderOutcome::LimitReached));
    assert!(outcomes
        .iter()
        .all(|outcome| *outcome == CertificateOrderOutcome::Ordered));
    assert_eq!(lets_encrypt.orders.lock().len(), outcomes.len());
    Ok(())
}
