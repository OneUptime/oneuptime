//! The license server's routes and their request limits, pinned against
//! `ee/Server/LicenseServer/EnterpriseLicenseAPI.ts` and `LicenseServerRateLimit.ts`.

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use ou_cache::LocalCacheBackend;
use ou_ee::license::{
    build_license_server_router, InMemoryLicenseInputsLoader, LicenseApiState, LicenseInputs,
    LicenseProvider, LicenseServerRateLimiter, ManagedLicenseRecord, StoredInstanceEntry,
    TrustedLicenseKeyRing, MAX_INSTANCES_PER_LICENSE,
};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A window long enough that no test straddles two of them.
const WINDOW_SECS: u64 = 10_000_000;

fn record(license_key: &str, instances: usize) -> ManagedLicenseRecord {
    let now = Utc::now();
    ManagedLicenseRecord {
        id: format!("id-{license_key}"),
        license_key: license_key.to_string(),
        company_name: "Acme".to_string(),
        user_limit: Some(10),
        is_evaluation: false,
        features: vec!["*".to_string()],
        expires_at: now + ChronoDuration::days(30),
        can_be_white_labelled: false,
        instances: (0..instances)
            .map(|i| {
                let instance_id = format!("instance-{i}");
                let entry = StoredInstanceEntry {
                    instance_id: instance_id.clone(),
                    user_count: 1,
                    user_email_hashes: BTreeSet::new(),
                    last_seen_at: now,
                    is_counted_towards_usage: true,
                };
                (instance_id, entry)
            })
            .collect::<BTreeMap<_, _>>(),
        portal_tokens: HashMap::new(),
        activity_log: Vec::new(),
    }
}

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

#[tokio::test]
async fn a_usage_report_registers_no_instance_past_the_cap() -> TestResult {
    let (state, router) = server(vec![record("FULL", MAX_INSTANCES_PER_LICENSE)]);
    let report =
        |instance: &str| json!({"licenseKey": "FULL", "instanceId": instance, "userCount": 3});

    let (status, body) = post(
        &router,
        "/enterprise-license/report-user-count",
        &["198.51.100.20"],
        report("one-too-many"),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "Maximum instances per license reached");
    let count = |state: &LicenseApiState| {
        state
            .licenses
            .read()
            .get("id-FULL")
            .map(|record| record.instances.len())
    };
    assert_eq!(count(&state), Some(MAX_INSTANCES_PER_LICENSE));

    // An instance already registered keeps reporting.
    let (status, body) = post(
        &router,
        "/enterprise-license/report-user-count",
        &["198.51.100.20"],
        report("instance-7"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["aggregatedUserCount"], 102);
    assert_eq!(count(&state), Some(MAX_INSTANCES_PER_LICENSE));
    Ok(())
}
