//! The license server's request limits, counted as `LicenseServerRateLimit.ts`
//! counts them (`ee/Server/LicenseServer/LicenseServerRateLimit.ts`, through
//! `Common/Server/Utils/ClientRateLimitCounter.ts`).

#[path = "support/identity.rs"]
mod identity;

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use identity::Identities;
use ou_cache::{CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_config::EnvSource;
use ou_ee::license::{
    build_license_server_router, InMemoryLicenseInputsLoader, LicenseApiState, LicenseInputs,
    LicenseProvider, LicenseServerRateLimitBucket, LicenseServerRateLimitConfig,
    LicenseServerRateLimitScope, LicenseServerRateLimiter, TrustedLicenseKeyRing,
};
use ou_security::{CacheRateLimitStore, ClientIpResolver, ManualClock, RateLimitDecision};
use parking_lot::RwLock;
use serde_json::json;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;
use tower::ServiceExt;

type BoxError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), BoxError>;

/// A window long enough that no test straddles two of them.
const WINDOW_SECS: u64 = 10_000_000;

/// A cache whose reads take a while, as a remote Valkey's do, so requests that
/// arrive together all read a counter before any of them writes it.
struct SlowCache(LocalCacheBackend);

impl SlowCache {
    fn new() -> Self {
        Self(LocalCacheBackend::new(10_000))
    }
}

#[async_trait]
impl CacheBackend for SlowCache {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        tokio::time::sleep(Duration::from_millis(5)).await;
        self.0.get(key).await
    }
    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.0.set(key, value, ttl).await
    }
    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.0.delete(key).await
    }
}

#[async_trait]
impl DistributedLock for SlowCache {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        self.0.acquire(key, ttl).await
    }
    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        self.0.release(lease).await
    }
}

fn server(limiter: LicenseServerRateLimiter) -> Router {
    let loader = Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default()));
    let state = Arc::new(LicenseApiState {
        is_billing_enabled: true,
        provider: Arc::new(LicenseProvider::new(loader, TrustedLicenseKeyRing::empty())),
        signing_key: None,
        rate_limiter: Arc::new(limiter),
        licenses: RwLock::new(HashMap::new()),
        client_stored_key: RwLock::new(None),
        client_stored_token: RwLock::new(None),
    });
    build_license_server_router(state, Identities::new().auth())
}

/// Posts to `/enterprise-license/validate` naming `license_key`, from behind one
/// proxy that wrote `forwarded_for`.
async fn validate(
    router: Router,
    forwarded_for: &str,
    license_key: &str,
) -> Result<StatusCode, BoxError> {
    validate_from(router, Some(forwarded_for), None, license_key).await
}

/// Posts to `/enterprise-license/validate` naming `license_key`, over a connection
/// from `peer`, with `forwarded_for` as `X-Forwarded-For`.
async fn validate_from(
    router: Router,
    forwarded_for: Option<&str>,
    peer: Option<SocketAddr>,
    license_key: &str,
) -> Result<StatusCode, BoxError> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/enterprise-license/validate")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(forwarded_for) = forwarded_for {
        request = request.header("x-forwarded-for", forwarded_for);
    }
    let mut request = request.body(Body::from(
        json!({ "licenseKey": license_key, "instanceId": "instance-1" }).to_string(),
    ))?;
    if let Some(peer) = peer {
        request.extensions_mut().insert(ConnectInfo(peer));
    }
    Ok(router.oneshot(request).await?.status())
}

/// Requests that arrive together are counted one by one: of 40 naming one key
/// from one address, the 30 the key allows go through and the other 10 are
/// refused. Counting by reading and then writing the counter let all 40 through.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn requests_arriving_together_are_each_counted() -> TestResult {
    let router = server(LicenseServerRateLimiter::new(
        Arc::new(SlowCache::new()),
        WINDOW_SECS,
    ));
    let mut requests = JoinSet::new();
    for _ in 0..40 {
        requests.spawn(validate(router.clone(), "203.0.113.7", "LICENSE-A"));
    }
    let mut refused = 0;
    while let Some(status) = requests.join_next().await {
        if status?? == StatusCode::TOO_MANY_REQUESTS {
            refused += 1;
        }
    }
    assert_eq!(refused, 10);
    Ok(())
}

/// Posts `count` validate calls naming `license_key` from `client`, returning how
/// many were refused.
async fn refused_of(
    router: &Router,
    count: usize,
    client: &str,
    license_key: &str,
) -> Result<usize, BoxError> {
    let mut refused = 0;
    for _ in 0..count {
        if validate(router.clone(), client, license_key).await? == StatusCode::TOO_MANY_REQUESTS {
            refused += 1;
        }
    }
    Ok(refused)
}

fn local_server() -> Router {
    server(LicenseServerRateLimiter::new(
        Arc::new(LocalCacheBackend::new(10_000)),
        WINDOW_SECS,
    ))
}

/// Node counts an IPv6 client by its address, and its `/64` only in aggregate: a
/// neighbour in the same `/64` keeps its own 30 calls a key after one address
/// spends its 30. Counting the `/64` alone gave the whole network one address's
/// budget.
#[tokio::test]
async fn each_address_in_an_ipv6_64_has_its_own_budget() -> TestResult {
    let router = local_server();
    assert_eq!(
        refused_of(&router, 31, "2001:db8:1:2::1", "LICENSE-A").await?,
        1
    );
    assert_eq!(
        refused_of(&router, 30, "2001:db8:1:2::2", "LICENSE-A").await?,
        0
    );
    // The same address written differently is the same client.
    assert_eq!(
        refused_of(
            &router,
            1,
            "2001:0db8:0001:0002:0000:0000:0000:0001",
            "LICENSE-A"
        )
        .await?,
        1
    );
    Ok(())
}

/// A `/64` has room for ten addresses' worth (Node's `getIpv6NetworkRateLimit`):
/// ten addresses spend 300 calls naming one key, and an eleventh address is
/// then refused though it has spent nothing.
#[tokio::test]
async fn an_ipv6_64_has_room_for_ten_addresses() -> TestResult {
    let router = local_server();
    for host in 1..=10 {
        let client = format!("2001:db8:1:2::{host:x}");
        assert_eq!(refused_of(&router, 30, &client, "LICENSE-A").await?, 0);
    }
    assert_eq!(
        refused_of(&router, 1, "2001:db8:1:2::b", "LICENSE-A").await?,
        1
    );
    // Another /64 is counted on its own.
    assert_eq!(
        refused_of(&router, 1, "2001:db8:1:3::b", "LICENSE-A").await?,
        0
    );
    Ok(())
}

/// An IPv4 address a proxy wrote in IPv6 form is counted as that IPv4 address, as
/// Node's `getEmbeddedIpv4` counts it. Counting it as an IPv6 `/64` put every such
/// client in the one network `0:0:0:0::/64`, so one of them could lock out the rest,
/// and the same client written both ways had two budgets.
#[tokio::test]
async fn an_ipv4_address_written_in_ipv6_is_that_ipv4_address() -> TestResult {
    let router = local_server();
    assert_eq!(
        refused_of(&router, 31, "::ffff:198.51.100.1", "LICENSE-A").await?,
        1
    );
    assert_eq!(
        refused_of(&router, 1, "198.51.100.1", "LICENSE-A").await?,
        1
    );
    assert_eq!(
        refused_of(&router, 30, "::ffff:198.51.100.2", "LICENSE-A").await?,
        0
    );
    Ok(())
}

/// A limiter on a clock 250.5 seconds into a 900-second window.
fn limiter_at_250_5_seconds_into_a_window() -> LicenseServerRateLimiter {
    let clock = Arc::new(ManualClock::new(3 * 900_000 + 250_500));
    let store =
        CacheRateLimitStore::new(Arc::new(LocalCacheBackend::new(10_000))).with_clock(clock);
    LicenseServerRateLimiter::from_store(Arc::new(store), 900)
}

/// A refusal names the counter that refused, the seconds left in the window
/// (rounded up), the `/64` when that was the counter, and whether it is the
/// first refusal of the window (the one Node logs).
#[tokio::test]
async fn a_refusal_names_its_counter_and_the_seconds_left() -> TestResult {
    // The first refusal in a window is logged: every field of that line is computed.
    ou_testkit::trace_everything();
    let limiter = limiter_at_250_5_seconds_into_a_window();
    let validate = LicenseServerRateLimitBucket::Validate;
    for _ in 0..30 {
        let decision = limiter
            .consume(validate, Some(" K "), Some("2001:db8::1"))
            .await;
        assert_eq!(decision, RateLimitDecision::Allowed);
    }
    let refusal = |is_first: bool, network: Option<&str>| RateLimitDecision::RateLimited {
        scope: LicenseServerRateLimitScope::LicenseKey,
        retry_after_seconds: 650,
        ipv6_network_64: network.map(str::to_string),
        is_first_rejection_in_window: is_first,
    };
    // The key is counted trimmed.
    let first = limiter
        .consume(validate, Some("K"), Some("2001:db8::1"))
        .await;
    assert_eq!(first, refusal(true, None));
    let second = limiter
        .consume(validate, Some("K"), Some("2001:db8::1"))
        .await;
    assert_eq!(second, refusal(false, None));

    for host in 2..=10 {
        let client = format!("2001:db8::{host:x}");
        for _ in 0..30 {
            let decision = limiter.consume(validate, Some("K"), Some(&client)).await;
            assert_eq!(decision, RateLimitDecision::Allowed);
        }
    }
    let network = Some("2001:db8:0:0::/64");
    let crossing = limiter
        .consume(validate, Some("K"), Some("2001:db8::b"))
        .await;
    assert_eq!(crossing, refusal(true, network));
    let after = limiter
        .consume(validate, Some("K"), Some("2001:db8::c"))
        .await;
    assert_eq!(after, refusal(false, network));
    Ok(())
}

/// Requests with no readable address share Node's `unknown` client, and requests
/// naming no key (or a blank one) share its `none` key.
#[tokio::test]
async fn no_address_and_no_key_each_share_one_bucket() -> TestResult {
    let limiter = limiter_at_250_5_seconds_into_a_window();
    let page = LicenseServerRateLimitBucket::LicensePage;
    for n in 0..60 {
        let credential = [None, Some(""), Some("  ")][n % 3];
        assert_eq!(
            limiter.consume(page, credential, None).await,
            RateLimitDecision::Allowed
        );
    }
    let refused = limiter.consume(page, None, None).await;
    assert!(matches!(
        refused,
        RateLimitDecision::RateLimited {
            scope: LicenseServerRateLimitScope::LicenseKey,
            ..
        }
    ));
    // The same requests from an address are counted apart.
    assert_eq!(
        limiter.consume(page, None, Some("192.0.2.1")).await,
        RateLimitDecision::Allowed
    );
    Ok(())
}

/// Posts `count` validate calls naming `LICENSE-A` over a connection from `peer`
/// with `forwarded_for`, returning how many were refused.
async fn refused_from(
    router: &Router,
    count: usize,
    forwarded_for: Option<&str>,
    peer: Option<&str>,
) -> Result<usize, BoxError> {
    let peer = peer.map(str::parse::<SocketAddr>).transpose()?;
    let mut refused = 0;
    for _ in 0..count {
        let status = validate_from(router.clone(), forwarded_for, peer, "LICENSE-A").await?;
        if status == StatusCode::TOO_MANY_REQUESTS {
            refused += 1;
        }
    }
    Ok(refused)
}

/// A request that came straight in, with no `X-Forwarded-For`, is counted by its
/// socket peer, as `resolveTrustedClientIp` counts it; one with no peer either is
/// the shared `unknown` client. All such requests used to share one bucket
/// (`127.0.0.1`), so one client could lock the others out.
#[tokio::test]
async fn a_request_with_no_forwarded_address_is_counted_by_its_peer() -> TestResult {
    let router = local_server();
    assert_eq!(
        refused_from(&router, 31, None, Some("192.0.2.1:5000")).await?,
        1
    );
    assert_eq!(
        refused_from(&router, 30, None, Some("192.0.2.2:5000")).await?,
        0
    );
    assert_eq!(refused_from(&router, 31, None, None).await?, 1);
    Ok(())
}

/// The trusted proxy's entry is read as Node's `normalizeIpCandidate` reads it: an
/// address with a port, in brackets or quotes, is that address. Such entries used
/// to be unreadable, and every client written so shared one bucket.
#[tokio::test]
async fn a_forwarded_address_with_a_port_is_that_address() -> TestResult {
    let router = local_server();
    let first = Some("198.51.100.7:1111");
    assert_eq!(refused_from(&router, 31, first, None).await?, 1);
    assert_eq!(
        refused_from(&router, 1, Some("198.51.100.7"), None).await?,
        1
    );
    assert_eq!(
        refused_from(&router, 30, Some("198.51.100.8:2222"), None).await?,
        0
    );
    let bracketed = Some("\"[2001:db8::7]:443\"");
    assert_eq!(refused_from(&router, 30, bracketed, None).await?, 0);
    assert_eq!(
        refused_from(&router, 1, Some("2001:db8::7"), None).await?,
        1
    );
    Ok(())
}

/// Behind `TRUSTED_PROXY_HOPS` proxies the client is the entry the outermost one
/// wrote, that many from the end; the license server read the last entry
/// whatever `TRUSTED_PROXY_HOPS` said, so behind two proxies every client was
/// counted as the inner proxy.
#[tokio::test]
async fn the_client_is_read_trusted_proxy_hops_from_the_end() -> TestResult {
    let env = EnvSource::from_pairs([("TRUSTED_PROXY_HOPS", "2")]);
    let limiter =
        LicenseServerRateLimiter::new(Arc::new(LocalCacheBackend::new(10_000)), WINDOW_SECS)
            .with_client_ip_resolver(ClientIpResolver::from_env(&env));
    let router = server(limiter);
    let first = Some("203.0.113.50, 198.51.100.7, 10.0.0.2");
    assert_eq!(refused_from(&router, 31, first, None).await?, 1);
    let second = Some("198.51.100.8, 10.0.0.2");
    assert_eq!(refused_from(&router, 30, second, None).await?, 0);
    // With fewer entries than proxies, the peer is the client.
    let peer = Some("192.0.2.9:5000");
    assert_eq!(refused_from(&router, 30, Some("10.0.0.2"), peer).await?, 0);
    Ok(())
}

/// `from_env` reads `TRUSTED_PROXY_HOPS` as Node does: a whole number from 0,
/// and 1 when unset or unreadable.
#[test]
fn from_env_reads_trusted_proxy_hops() {
    let hops = |value: Option<&str>| {
        let env = EnvSource::from_pairs(value.map(|value| ("TRUSTED_PROXY_HOPS", value)));
        let limiter =
            LicenseServerRateLimiter::from_env(Arc::new(LocalCacheBackend::new(16)), &env);
        format!("{limiter:?}")
    };
    assert!(hops(Some("0")).ends_with("client_ip: ClientIpResolver { trusted_proxy_hops: 0 } }"));
    assert!(hops(Some("3")).ends_with("client_ip: ClientIpResolver { trusted_proxy_hops: 3 } }"));
    assert!(hops(Some("-1")).ends_with("client_ip: ClientIpResolver { trusted_proxy_hops: 1 } }"));
    assert!(hops(None).ends_with("client_ip: ClientIpResolver { trusted_proxy_hops: 1 } }"));
}

/// A refusal is Node's: 429 with `Retry-After`, the seconds left in the window
/// rounded up, and `sendErrorResponse`'s `{"message"}`. It used to be a bare 429
/// with no body and no `Retry-After`.
#[tokio::test]
async fn a_refusal_says_why_and_when_to_retry() -> TestResult {
    let router = server(limiter_at_250_5_seconds_into_a_window());
    assert_eq!(
        refused_of(&router, 30, "203.0.113.7", "LICENSE-A").await?,
        0
    );
    let request = Request::builder()
        .method(Method::POST)
        .uri("/enterprise-license/validate")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", "203.0.113.7")
        .body(Body::from(
            json!({ "licenseKey": "LICENSE-A", "instanceId": "instance-1" }).to_string(),
        ))?;
    let response = router.oneshot(request).await?;
    assert_eq!(response.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        response.headers().get(header::RETRY_AFTER),
        Some(&"650".parse()?)
    );
    let body = response.into_body().collect().await?.to_bytes();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&body)?,
        json!({ "message": "Too many license requests from this address. Please try again later." })
    );
    Ok(())
}

/// Each bucket's window and limits can be set as Node's `getBucketConfig` reads
/// them, a whole number of at least 1 or the default; they used to be fixed.
#[test]
fn from_env_reads_each_buckets_window_and_limits() {
    let env = EnvSource::from_pairs([
        (
            "ENTERPRISE_LICENSE_VALIDATE_RATE_LIMIT_WINDOW_SECONDS",
            "60",
        ),
        (
            "ENTERPRISE_LICENSE_VALIDATE_RATE_LIMIT_PER_LICENSE_KEY_PER_WINDOW",
            " 5 ",
        ),
        (
            "ENTERPRISE_LICENSE_VALIDATE_RATE_LIMIT_PER_IP_PER_WINDOW",
            "7",
        ),
        (
            "ENTERPRISE_LICENSE_REPORT_USER_COUNT_RATE_LIMIT_PER_IP_PER_WINDOW",
            "400",
        ),
        ("ENTERPRISE_LICENSE_PAGE_RATE_LIMIT_WINDOW_SECONDS", "15m"),
        (
            "ENTERPRISE_LICENSE_PAGE_RATE_LIMIT_PER_LICENSE_KEY_PER_WINDOW",
            "0",
        ),
        ("ENTERPRISE_LICENSE_PAGE_RATE_LIMIT_PER_IP_PER_WINDOW", ""),
    ]);
    let limiter = LicenseServerRateLimiter::from_env(Arc::new(LocalCacheBackend::new(16)), &env);
    let config =
        |window_seconds, per_license_key_limit, per_ip_limit| LicenseServerRateLimitConfig {
            window_seconds,
            per_license_key_limit,
            per_ip_limit,
        };
    assert_eq!(
        limiter.config(LicenseServerRateLimitBucket::Validate),
        config(60, 5, 7)
    );
    assert_eq!(
        limiter.config(LicenseServerRateLimitBucket::ReportUserCount),
        config(900, 150, 400)
    );
    assert_eq!(
        limiter.config(LicenseServerRateLimitBucket::LicensePage),
        config(900, 60, 120)
    );
}

/// Requesting a fresh license page link is held to Node's `EnterpriseLicensePageLink`
/// per-contact and per-IP email limits (`#14689`), returning 429 with `Retry-After` and
/// `Cache-Control: no-store` in Node's exact words.
#[tokio::test]
async fn request_link_enforces_per_contact_and_per_ip_limits() -> TestResult {
    let env = EnvSource::from_pairs([
        (
            "PUBLIC_MESSAGE_RATE_LIMIT_ENTERPRISE_LICENSE_PAGE_LINKS_PER_IP",
            "3",
        ),
        (
            "PUBLIC_MESSAGE_RATE_LIMIT_ENTERPRISE_LICENSE_PAGE_LINKS_PER_CONTACT",
            "2",
        ),
    ]);
    let limiter = LicenseServerRateLimiter::from_env(Arc::new(LocalCacheBackend::new(64)), &env);
    let router = server(limiter);

    let ask = |ip: &str, email: &str| {
        let router = router.clone();
        let ip = ip.to_string();
        let email = email.to_string();
        async move {
            let req = Request::builder()
                .method(Method::POST)
                .uri("/enterprise-license-page/request-link")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-forwarded-for", ip)
                .body(Body::from(json!({ "email": email }).to_string()))?;
            let resp = router.oneshot(req).await?;
            let status = resp.status();
            let retry_after = resp.headers().get(header::RETRY_AFTER).cloned();
            let cache_control = resp.headers().get(header::CACHE_CONTROL).cloned();
            let bytes = resp.into_body().collect().await?.to_bytes();
            let body: serde_json::Value = serde_json::from_slice(&bytes)?;
            Result::<_, Box<dyn std::error::Error + Send + Sync>>::Ok((
                status,
                retry_after,
                cache_control,
                body,
            ))
        }
    };

    // Per-contact limit (2): Gmail dots and +tag share one mailbox budget.
    assert_eq!(
        ask("203.0.113.1", "a.d.a@gmail.com").await?.0,
        StatusCode::OK
    );
    assert_eq!(
        ask("203.0.113.2", "ada+work@gmail.com").await?.0,
        StatusCode::OK
    );
    let (status, retry_after, cache_control, body) = ask("203.0.113.3", "ada@gmail.com").await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(retry_after.is_some());
    assert_eq!(
        cache_control.as_ref().and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        body["error"],
        "Too many license page links asked for this email address in the last hour. Please use the link in the latest email, or try again later."
    );

    // Per-IP limit (3): three distinct addresses pass, fourth is refused.
    for addr in ["u1@example.com", "u2@example.com", "u3@example.com"] {
        assert_eq!(ask("198.51.100.44", addr).await?.0, StatusCode::OK);
    }
    let (status, retry_after, cache_control, body) = ask("198.51.100.44", "u4@example.com").await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(retry_after.is_some());
    assert_eq!(
        cache_control.as_ref().and_then(|v| v.to_str().ok()),
        Some("no-store")
    );
    assert_eq!(
        body["error"],
        "Too many license page links asked for from your network. Please wait a few minutes and try again."
    );

    // Invalid emails bypass email counting and still return 200 (no enumeration).
    assert_eq!(
        ask("198.51.100.44", "not-an-email").await?.0,
        StatusCode::OK
    );

    Ok(())
}
