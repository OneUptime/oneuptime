//! The license server's routes and their request limits, pinned against
//! `ee/Server/LicenseServer/EnterpriseLicenseAPI.ts` and `LicenseServerRateLimit.ts`.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_cache::LocalCacheBackend;
use ou_ee::license::{
    build_license_server_router, InMemoryLicenseInputsLoader, LicenseApiState, LicenseInputs,
    LicenseProvider, LicenseServerRateLimiter, ManagedLicenseRecord, TrustedLicenseKeyRing,
};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A window long enough that no test straddles two of them.
const WINDOW_SECS: u64 = 10_000_000;

fn server(records: Vec<ManagedLicenseRecord>) -> (Arc<LicenseApiState>, Router) {
    let loader = Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default()));
    let state = Arc::new(LicenseApiState {
        is_billing_enabled: true,
        provider: Arc::new(LicenseProvider::new(loader, TrustedLicenseKeyRing::empty())),
        signing_key: None,
        rate_limiter: Arc::new(LicenseServerRateLimiter::new(
            Arc::new(LocalCacheBackend::new(10_000)),
            WINDOW_SECS,
        )),
        licenses: RwLock::new(
            records
                .into_iter()
                .map(|record| (record.id.clone(), record))
                .collect(),
        ),
        client_stored_key: RwLock::new(None),
        client_stored_token: RwLock::new(None),
    });
    let router = build_license_server_router(Arc::clone(&state));
    (state, router)
}

async fn post(
    router: &Router,
    path: &str,
    forwarded_for: &[&str],
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(header::CONTENT_TYPE, "application/json");
    for value in forwarded_for {
        request = request.header("x-forwarded-for", *value);
    }
    let response = router
        .clone()
        .oneshot(request.body(Body::from(body.to_string()))?)
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok((status, body))
}

#[tokio::test]
async fn a_forged_forwarded_for_buys_no_fresh_budget() -> TestResult {
    let (_, router) = server(Vec::new());
    let validate = |key: &str| json!({"licenseKey": key, "instanceId": "i-1"});

    // The proxy appends the address it saw; whatever the caller wrote before
    // it is the caller's own and moves nothing (30 per key and address).
    for i in 0..30 {
        let forged = format!("10.1.{i}.1, 198.51.100.7");
        let (status, _) = post(
            &router,
            "/enterprise-license/validate",
            &[&forged],
            validate("K"),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (status, _) = post(
        &router,
        "/enterprise-license/validate",
        &["10.9.9.9", "198.51.100.7"],
        validate("K"),
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    // Another address has its own budget.
    let (status, _) = post(
        &router,
        "/enterprise-license/validate",
        &["198.51.100.8"],
        validate("K"),
    )
    .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // A license key is counted trimmed: padding it is the same key.
    for i in 0..30 {
        let key = if i % 2 == 0 { " K2 " } else { "K2" };
        let (status, _) = post(
            &router,
            "/enterprise-license/validate",
            &["198.51.100.9"],
            validate(key),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    let (status, _) = post(
        &router,
        "/enterprise-license/validate",
        &["198.51.100.9"],
        validate("\tK2"),
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    // A request naming no credential shares the "none" bucket (60 on the license page).
    for _ in 0..60 {
        let (status, _) = post(
            &router,
            "/enterprise-license-page/request-link",
            &["198.51.100.10"],
            json!({"email": "a@example.com"}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _) = post(
        &router,
        "/enterprise-license-page/request-link",
        &["198.51.100.10"],
        json!({"email": "a@example.com"}),
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}
