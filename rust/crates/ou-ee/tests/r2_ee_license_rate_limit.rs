//! The license server's request limits, counted as `LicenseServerRateLimit.ts`
//! counts them (`ee/Server/LicenseServer/LicenseServerRateLimit.ts`, through
//! `Common/Server/Utils/ClientRateLimitCounter.ts`).

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use ou_cache::{CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_ee::license::{
    build_license_server_router, InMemoryLicenseInputsLoader, LicenseApiState, LicenseInputs,
    LicenseProvider, LicenseServerRateLimiter, TrustedLicenseKeyRing,
};
use parking_lot::RwLock;
use serde_json::json;
use std::collections::HashMap;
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
    build_license_server_router(state)
}

/// Posts to `/enterprise-license/validate` naming `license_key`, from behind one
/// proxy that wrote `forwarded_for`.
async fn validate(
    router: Router,
    forwarded_for: &str,
    license_key: &str,
) -> Result<StatusCode, BoxError> {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/enterprise-license/validate")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-forwarded-for", forwarded_for)
        .body(Body::from(
            json!({ "licenseKey": license_key, "instanceId": "instance-1" }).to_string(),
        ))?;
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
