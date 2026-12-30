//! WHETHER A NAME IS A CUSTOM DOMAIN OF THIS INSTALLATION (#12177), as
//! `CustomDomainAllowed.test.ts` holds it.

use std::net::SocketAddr;
use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::Request;
use ou_admin::certificates::{CustomDomainKind, EncryptionSecrets};
use ou_admin::custom_domain_allowed::{
    CustomDomainAllowedRateLimit, CustomDomainAllowedReader, CustomDomainLookup,
    PgCustomDomainLookup, RateLimitAnswer, CUSTOM_DOMAIN_ALLOWED_CACHE_MS,
    CUSTOM_DOMAIN_ALLOWED_LIMIT_PER_MINUTE,
};
use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState};
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use ou_security::{
    get_ipv6_network_64, window_index_for, ClientIpResolver, Clock as _, DistinctRefusal,
    InMemoryRateLimitStore, RateLimitStore, RateLimitStoreError,
};
use ou_testkit::{or_skip, trace_everything};
use tokio::sync::Notify;
use uuid::Uuid;

use crate::support::{
    cluster_key, cluster_key_gate, manual_clock, send, Logs, Parts, StandInDomains, TestResult,
};

const ROUTE: &str = "/api/status-page/custom-domain-allowed";

fn ask(domain: &str) -> Result<Request<Body>, axum::http::Error> {
    let query: String = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("domain", domain)
        .finish();
    Request::get(format!("{ROUTE}?{query}")).body(Body::empty())
}

fn ask_from(
    domain: &str,
    address: &str,
) -> Result<Request<Body>, Box<dyn std::error::Error + Send + Sync>> {
    let mut request = ask(domain)?;
    let peer: SocketAddr = format!("{address}:40000")
        .parse()
        .or_else(|_| format!("[{address}]:40000").parse())?;
    request.extensions_mut().insert(ConnectInfo(peer));
    Ok(request)
}

/// A table read a test holds until it lets it go.
#[derive(Debug, Default)]
struct Held {
    allowed: parking_lot::Mutex<bool>,
    reads: parking_lot::Mutex<usize>,
    started: Notify,
    go: Notify,
}

#[async_trait]
impl CustomDomainLookup for Held {
    async fn is_verified_custom_domain(&self, _domain: &str) -> Result<bool, String> {
        *self.reads.lock() += 1;
        self.started.notify_one();
        self.go.notified().await;
        Ok(*self.allowed.lock())
    }
}

#[tokio::test]
async fn answers_are_kept_a_minute_and_read_once_however_many_ask_about_a_name_at_once(
) -> TestResult {
    trace_everything();
    let (manual, clock) = manual_clock();
    let held = Arc::new(Held::default());
    let reader = CustomDomainAllowedReader::new(held.clone(), clock, 10_000);

    let both = async {
        tokio::join!(
            reader.is_allowed("status.example.com"),
            reader.is_allowed("status.example.com")
        )
    };
    let letting_go = async {
        held.started.notified().await;
        tokio::task::yield_now().await;
        held.go.notify_waiters();
    };
    let ((first, second), ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(both, letting_go)
    })
    .await?;
    assert_eq!((first, second), (false, false));
    assert_eq!(*held.reads.lock(), 1);

    // Verified meanwhile: said once the minute is over.
    *held.allowed.lock() = true;
    manual.advance_ms(CUSTOM_DOMAIN_ALLOWED_CACHE_MS);
    assert!(!reader.is_allowed("status.example.com").await);
    // The minute is over once it has passed: a millisecond past its end.
    manual.advance_ms(1);
    held.go.notify_one();
    assert!(reader.is_allowed("status.example.com").await);
    assert_eq!(*held.reads.lock(), 2);
    assert!(format!("{reader:?}").contains("CustomDomainAllowedReader"));
    Ok(())
}

#[tokio::test]
async fn a_read_that_fails_says_no_and_keeps_nothing() -> TestResult {
    let logs = Logs::capture();
    let (_, clock) = manual_clock();
    let domains = Arc::new(StandInDomains::default());
    domains
        .verified
        .lock()
        .push("status.example.com".to_string());
    *domains.failing.lock() = true;
    let reader = CustomDomainAllowedReader::new(domains.clone(), clock, 10_000);

    assert!(!reader.is_allowed("status.example.com").await);
    assert_eq!(
        logs.count("GET /status-page-api/custom-domain-allowed: whether status.example.com is a custom domain could not be read, so it answers no."),
        1
    );
    assert_eq!(logs.count("PostgreSQL does not answer"), 1);

    *domains.failing.lock() = false;
    assert!(reader.is_allowed("status.example.com").await);
    assert_eq!(domains.asked.lock().len(), 2);
    Ok(())
}

#[tokio::test]
async fn the_tables_say_which_names_are_verified_custom_domains() -> TestResult {
    trace_everything();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(
        r#"DO $$ DECLARE r record; BEGIN
             FOR r IN SELECT conrelid::regclass AS t, conname FROM pg_constraint
               WHERE contype = 'f' AND conrelid IN ('"StatusPageDomain"'::regclass,
                 '"DashboardDomain"'::regclass, '"FormDomain"'::regclass)
             LOOP EXECUTE format('ALTER TABLE %s DROP CONSTRAINT %I', r.t, r.conname); END LOOP;
           END $$"#,
    )
    .execute(&pool)
    .await?;
    let rows = [
        (
            CustomDomainKind::StatusPage,
            "status.acme-answers.com",
            true,
            false,
        ),
        (
            CustomDomainKind::Dashboard,
            "dashboard.acme-answers.com",
            true,
            false,
        ),
        (
            CustomDomainKind::Form,
            "forms.acme-answers.com",
            true,
            false,
        ),
        (
            CustomDomainKind::StatusPage,
            "unverified.acme-answers.com",
            false,
            false,
        ),
        (
            CustomDomainKind::Form,
            "deleted.acme-answers.com",
            true,
            true,
        ),
    ];
    for (kind, domain, verified, deleted) in rows {
        let owner = match kind {
            CustomDomainKind::StatusPage => "statusPageId",
            CustomDomainKind::Dashboard => "dashboardId",
            CustomDomainKind::Form => "formId",
        };
        let sql = format!(
            "INSERT INTO \"{}\" (\"version\", \"projectId\", \"domainId\", \"{owner}\", \"subdomain\", \
             \"fullDomain\", \"cnameVerificationToken\", \"isCnameVerified\", \"deletedAt\") \
             VALUES (1, $1, $2, $3, 'x', $4, 'token', $5, CASE WHEN $6 THEN now() END)",
            kind.table()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(Uuid::new_v4())
            .bind(Uuid::new_v4())
            .bind(domain)
            .bind(verified)
            .bind(deleted)
            .execute(&pool)
            .await?;
    }
    let lookup = PgCustomDomainLookup::new(pool.clone());

    for (domain, allowed) in [
        ("status.acme-answers.com", true),
        ("dashboard.acme-answers.com", true),
        ("forms.acme-answers.com", true),
        ("unverified.acme-answers.com", false),
        ("deleted.acme-answers.com", false),
        ("nobody.acme-answers.com", false),
    ] {
        assert_eq!(
            lookup.is_verified_custom_domain(domain).await?,
            allowed,
            "{domain}"
        );
    }

    // Through the route, as the app builds it over its pool.
    let router = build_admin_router(AdminState::new(
        pool.clone(),
        AdminSettings {
            host: "status.acme-answers.com".to_string(),
            encryption: EncryptionSecrets::new(Uuid::new_v4().to_string(), None),
        },
        AdminServices {
            cluster_key: cluster_key_gate(),
            rate_limit_store: None,
            client_ip: ClientIpResolver::default(),
            installation_health: None,
        },
    ));
    assert_eq!(
        send(&router, ask("Status.Acme-Answers.com.")?)
            .await?
            .status,
        200
    );
    assert_eq!(
        send(&router, ask("unverified.acme-answers.com")?)
            .await?
            .status,
        404
    );
    let primary_host = send(
        &router,
        Request::post("/api/ingress/certificates")
            .header("content-type", "application/json")
            .header(
                CLUSTER_KEY_HEADER,
                encode_cluster_key_header_value(&cluster_key()).unwrap_or_default(),
            )
            .body(Body::from("{\"set\":\"primary-host\"}"))?,
    )
    .await?;
    assert_eq!(primary_host.status, 200);
    assert_eq!(primary_host.body.lines().count(), 1);

    pool.close().await;
    assert!(lookup
        .is_verified_custom_domain("status.acme-answers.com")
        .await
        .is_err());
    Ok(())
}

#[tokio::test]
async fn answers_200_with_no_body_and_no_token_for_a_verified_domain() -> TestResult {
    trace_everything();
    let (_, clock) = manual_clock();
    let domains = Arc::new(StandInDomains::default());
    domains
        .verified
        .lock()
        .push("status.acme-answers.com".to_string());
    let mut parts = Parts::new(clock);
    parts.lookup = domains.clone();
    let router = parts.router();

    let answer = send(&router, ask("Status.Acme-Answers.com")?).await?;

    assert_eq!(answer.status, 200);
    assert_eq!(answer.body, "");
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    assert_eq!(answer.header("x-robots-tag"), Some("noindex"));
    // One name, as the tables keep it.
    assert_eq!(*domains.asked.lock(), ["status.acme-answers.com"]);
    Ok(())
}

#[tokio::test]
async fn answers_404_with_no_body_for_a_name_nobody_verified() -> TestResult {
    trace_everything();
    let (_, clock) = manual_clock();
    let domains = Arc::new(StandInDomains::default());
    let mut parts = Parts::new(clock);
    parts.lookup = domains.clone();
    let router = parts.router();

    let answer = send(&router, ask("unverified.acme-answers.com")?).await?;

    assert_eq!(answer.status, 404);
    assert_eq!(answer.body, "");
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    assert_eq!(answer.header("x-robots-tag"), Some("noindex"));
    assert_eq!(*domains.asked.lock(), ["unverified.acme-answers.com"]);
    Ok(())
}

#[tokio::test]
async fn answers_404_reading_nothing_for_a_question_that_names_no_domain() -> TestResult {
    trace_everything();
    let (_, clock) = manual_clock();
    let domains = Arc::new(StandInDomains::default());
    let mut parts = Parts::new(clock);
    parts.lookup = domains.clone();
    let router = parts.router();

    assert_eq!(
        send(&router, Request::get(ROUTE).body(Body::empty())?)
            .await?
            .status,
        404
    );
    for value in [
        "203.0.113.10",
        "2001:db8::1",
        "*.acme-answers.com",
        "status.example.com:443",
        "status.example.com/path",
        "localhost",
    ] {
        assert_eq!(send(&router, ask(value)?).await?.status, 404, "{value}");
    }
    let twice = format!("{ROUTE}?domain=a.example.com&domain=b.example.com");
    assert_eq!(
        send(&router, Request::get(twice).body(Body::empty())?)
            .await?
            .status,
        404
    );
    assert!(domains.asked.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn answers_429_to_an_address_over_its_limit_before_anything_is_read() -> TestResult {
    let logs = Logs::capture();
    let (manual, clock) = manual_clock();
    // 18 seconds into a minute: 42 to go.
    let minute_start = (manual.now_ms() / 60_000 + 1) * 60_000;
    manual.set_ms(minute_start + 18_000);
    let store: Arc<dyn RateLimitStore> =
        Arc::new(InMemoryRateLimitStore::with_clock(clock.clone()));
    let domains = Arc::new(StandInDomains::default());
    domains
        .verified
        .lock()
        .push("limited.acme-answers.com".to_string());
    let mut parts = Parts::new(clock);
    parts.lookup = domains.clone();
    parts.rate_limit_store = Some(Arc::clone(&store));
    let router = parts.router();

    for _ in 0..CUSTOM_DOMAIN_ALLOWED_LIMIT_PER_MINUTE {
        assert_eq!(
            send(
                &router,
                ask_from("limited.acme-answers.com", "198.51.100.7")?
            )
            .await?
            .status,
            200
        );
    }
    let asked_before = domains.asked.lock().len();
    for _ in 0..2 {
        let refused = send(
            &router,
            ask_from("limited.acme-answers.com", "198.51.100.7")?,
        )
        .await?;
        assert_eq!(refused.status, 429);
        assert_eq!(refused.header("retry-after"), Some("42"));
        assert_eq!(refused.header("cache-control"), Some("no-store"));
        assert_eq!(refused.body, "");
    }
    assert_eq!(domains.asked.lock().len(), asked_before);
    // The question that crossed the limit only: which address.
    assert_eq!(
        logs.count("GET /status-page-api/custom-domain-allowed: refused questions from 198.51.100.7 (custom-domain-allowed limit)."),
        1
    );
    // Another address has a limit of its own.
    assert_eq!(
        send(
            &router,
            ask_from("limited.acme-answers.com", "198.51.100.8")?
        )
        .await?
        .status,
        200
    );
    // The counter is the one Node keeps: its key, and its minute.
    let window = window_index_for(minute_start + 18_000, 60);
    assert_eq!(
        store
            .get_count(&format!("cdallowed:rl:198.51.100.7:{window}"))
            .await?,
        302
    );

    // An IPv6 /64 over its own limit: refused as the network.
    let address = "2001:db8:1:2::7";
    let network = get_ipv6_network_64(address).unwrap_or_default();
    store
        .increment_by(&format!("cdallowed:rl:{network}:{window}"), 3000, 120)
        .await?;
    assert_eq!(
        send(&router, ask_from("limited.acme-answers.com", address)?)
            .await?
            .status,
        429
    );
    assert_eq!(
        logs.count(&format!(
            "refused questions from {address} (custom-domain-allowed limit of {network})."
        )),
        1
    );
    Ok(())
}

/// A counter that cannot be reached.
#[derive(Debug)]
struct Unreachable;

fn down() -> RateLimitStoreError {
    RateLimitStoreError::Unavailable("Valkey is down".to_string())
}

#[async_trait]
impl RateLimitStore for Unreachable {
    fn now_ms(&self) -> u64 {
        0
    }

    async fn get_count(&self, _key: &str) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }

    async fn increment_by(
        &self,
        _key: &str,
        _delta: u64,
        _ttl: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }

    async fn decrement_by(
        &self,
        _key: &str,
        _delta: u64,
        _ttl: u64,
    ) -> Result<u64, RateLimitStoreError> {
        Err(down())
    }

    async fn check_and_add_distinct(
        &self,
        _address_key: &str,
        _network_key: Option<&str>,
        _value: Option<&str>,
        _address_limit: u64,
        _network_limit: u64,
        _ttl_seconds: u64,
    ) -> Result<DistinctRefusal, RateLimitStoreError> {
        Err(down())
    }

    async fn claim_once(
        &self,
        _key: &str,
        _value: &str,
        _ttl_seconds: u64,
    ) -> Result<bool, RateLimitStoreError> {
        Err(down())
    }
}

#[tokio::test]
async fn refuses_nothing_when_the_counter_cannot_be_reached_and_says_so_once_a_minute() -> TestResult
{
    let logs = Logs::capture();
    let (manual, clock) = manual_clock();
    let unavailable = "GET /status-page-api/custom-domain-allowed: the rate limit counter is unavailable, so questions are answered without a limit.";

    let down = CustomDomainAllowedRateLimit::new(Some(Arc::new(Unreachable)), clock.clone());
    assert_eq!(down.consume("198.51.100.8").await, RateLimitAnswer::Allowed);
    assert_eq!(down.consume("198.51.100.8").await, RateLimitAnswer::Allowed);
    assert_eq!(logs.count(unavailable), 1);
    assert_eq!(
        logs.count("rate limit store unavailable: Valkey is down"),
        1
    );
    manual.advance_ms(60_000);
    assert_eq!(down.consume("198.51.100.8").await, RateLimitAnswer::Allowed);
    assert_eq!(logs.count(unavailable), 2);

    // No Valkey at all: the same, without an error.
    let none = CustomDomainAllowedRateLimit::new(None, clock);
    assert_eq!(none.consume("198.51.100.9").await, RateLimitAnswer::Allowed);
    assert_eq!(logs.count(unavailable), 3);
    assert_eq!(logs.count("Valkey is down"), 2);
    assert!(format!("{none:?}").contains("CustomDomainAllowedRateLimit"));
    Ok(())
}
