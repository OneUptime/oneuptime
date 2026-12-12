//! How the authorization server and `POST /mcp` count requests, pinned to Node's
//! `McpOAuthRateLimit` and `ClientRateLimitCounter` (`packages/Common/Server`): one counter per
//! address - for an IPv6 client one for its `/64` as well - incremented atomically.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use futures::future::join_all;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_mcp::*;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A cache whose writes wait a turn, as a networked store's do. Counting by reading a count and
/// writing it back one higher lets every request that read before the first write go through.
struct SlowWrites(LocalCacheBackend);

#[async_trait::async_trait]
impl CacheBackend for SlowWrites {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.0.get(key).await
    }
    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        tokio::task::yield_now().await;
        self.0.set(key, value, ttl).await
    }
    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.0.delete(key).await
    }
}

fn app_counting_in(cache: Arc<dyn CacheBackend>) -> (Arc<McpState>, Router) {
    let oauth = Arc::new(McpOAuthServer::new(
        McpOAuthConfig::new("https", "mcp.oneuptime.test", "signing-key"),
        Arc::new(CimdResolver::new()),
        Arc::new(InMemoryLiveAccessChecker::new()),
        Arc::new(McpRateLimiter::new(cache)),
    ));
    let state = Arc::new(McpState::with_components(
        Arc::new(McpCatalog::build_from_schema_ir()),
        oauth,
        WritePolicy::default(),
        Arc::new(InMemoryMcpBackend::new()),
        Arc::new(InMemoryApiKeyVerifier::new()),
    ));
    (Arc::clone(&state), build_router(state))
}

/// Registers a client from `address` (the entry our proxy appended to `X-Forwarded-For`).
async fn register_from(app: &Router, address: &str) -> Result<StatusCode, axum::http::Error> {
    let body = json!({
        "redirect_uris": ["http://127.0.0.1:9000/cb"],
        "token_endpoint_auth_method": "none"
    });
    let request = Request::builder()
        .method(Method::POST)
        .uri("/mcp/oauth/register")
        .header("content-type", "application/json")
        .header("x-forwarded-for", address)
        .body(Body::from(body.to_string()))?;
    Ok(app
        .clone()
        .oneshot(request)
        .await
        .map_or(StatusCode::INTERNAL_SERVER_ERROR, |reply| reply.status()))
}

fn count(statuses: &[StatusCode], status: StatusCode) -> usize {
    statuses.iter().filter(|s| **s == status).count()
}

#[tokio::test]
async fn requests_that_arrive_together_are_each_counted() -> TestResult {
    let (state, app) = app_counting_in(Arc::new(SlowWrites(LocalCacheBackend::new(100))));
    state
        .oauth
        .rate_limiter
        .set_limit_override(McpRateLimitBucket::Register, 3);
    let statuses: Vec<StatusCode> = join_all((0..10).map(|_| register_from(&app, "198.51.100.7")))
        .await
        .into_iter()
        .collect::<Result<_, _>>()?;
    assert_eq!(
        (
            count(&statuses, StatusCode::CREATED),
            count(&statuses, StatusCode::TOO_MANY_REQUESTS)
        ),
        (3, 7),
        "{statuses:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_ipv6_client_is_counted_by_its_address_and_by_its_64() -> TestResult {
    let (state, app) = app_counting_in(Arc::new(LocalCacheBackend::new(100)));
    state
        .oauth
        .rate_limiter
        .set_limit_override(McpRateLimitBucket::Register, 2);

    // Each address of a /64 has an address's allowance, and the /64 room for ten addresses.
    for host in 1..=10 {
        for _ in 0..2 {
            let address = format!("2001:db8:1:2::{host:x}");
            assert_eq!(
                register_from(&app, &address).await?,
                StatusCode::CREATED,
                "{address}"
            );
        }
    }
    // An address over its own limit is refused, and does not use up the /64's room...
    assert_eq!(
        register_from(&app, "2001:db8:1:2::1").await?,
        StatusCode::TOO_MANY_REQUESTS
    );
    // ...which the next address of the /64 finds full, once its request is counted.
    for address in ["2001:db8:1:2::b", "2001:db8:1:2:ffff::1"] {
        assert_eq!(
            register_from(&app, address).await?,
            StatusCode::TOO_MANY_REQUESTS,
            "{address}"
        );
    }
    // Another /64 is another network.
    assert_eq!(
        register_from(&app, "2001:db8:1:3::1").await?,
        StatusCode::CREATED
    );
    Ok(())
}

#[tokio::test]
async fn an_ipv4_address_carried_in_an_ipv6_one_is_counted_as_itself() -> TestResult {
    let (state, app) = app_counting_in(Arc::new(LocalCacheBackend::new(100)));
    state
        .oauth
        .rate_limiter
        .set_limit_override(McpRateLimitBucket::Register, 1);
    assert_eq!(
        register_from(&app, "198.51.100.7").await?,
        StatusCode::CREATED
    );
    // 6to4 (2002::/16) and NAT64 (64:ff9b::/96) carry 198.51.100.7 (c633:6407).
    for carried in ["2002:c633:6407::1", "64:ff9b::c633:6407"] {
        assert_eq!(
            register_from(&app, carried).await?,
            StatusCode::TOO_MANY_REQUESTS,
            "{carried}"
        );
    }
    Ok(())
}
