//! The license server's routes and their request limits, pinned against
//! `ee/Server/LicenseServer/EnterpriseLicenseAPI.ts` and `LicenseServerRateLimit.ts`.

#[path = "support/identity.rs"]
mod identity;

use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{Ed25519KeyPair, KeyPair};
use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use http_body_util::BodyExt;
use identity::{Header, Identities};
use ou_cache::LocalCacheBackend;
use ou_ee::license::{
    build_license_client_router, build_license_server_router, compute_ed25519_jwk_thumbprint,
    encode_ed25519_spki_pem, verify_license_token, InMemoryLicenseInputsLoader, LicenseApiState,
    LicenseInputs, LicenseProvider, LicenseServerRateLimiter, ManagedLicenseRecord,
    StoredInstanceEntry, TrustedLicenseKeyRing, MAX_INSTANCES_PER_LICENSE,
};
use parking_lot::RwLock;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Arc, LazyLock};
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
    server_with(records, true, None)
}

fn server_with(
    records: Vec<ManagedLicenseRecord>,
    is_billing_enabled: bool,
    signing_key: Option<Arc<Ed25519KeyPair>>,
) -> (Arc<LicenseApiState>, Router) {
    let loader = Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs::default()));
    let state = Arc::new(LicenseApiState {
        is_billing_enabled,
        provider: Arc::new(LicenseProvider::new(loader, TrustedLicenseKeyRing::empty())),
        signing_key,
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
    let router = build_license_server_router(Arc::clone(&state), Identities::new().auth());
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
        assert_eq!(status, StatusCode::BAD_REQUEST);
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
    assert_eq!(status, StatusCode::BAD_REQUEST);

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
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, _) = post(
        &router,
        "/enterprise-license/validate",
        &["198.51.100.9"],
        validate("\tK2"),
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    // A request naming no credential shares the "none" bucket (60 on the license page);
    // blank email exercises the LicensePage "none" bucket without triggering the tighter
    // per-contact / per-IP email link limits (`EnterpriseLicensePageLink`, #14689).
    for _ in 0..60 {
        let (status, _) = post(
            &router,
            "/enterprise-license-page/request-link",
            &["198.51.100.10"],
            json!({"email": ""}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _) = post(
        &router,
        "/enterprise-license-page/request-link",
        &["198.51.100.10"],
        json!({"email": ""}),
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);

    // Valid email requests are additionally bounded by EnterpriseLicensePageLink (5 per contact).
    for i in 0..5 {
        let from = format!("198.51.100.{}", 30 + i);
        let (status, _) = post(
            &router,
            "/enterprise-license-page/request-link",
            &[from.as_str()],
            json!({"email": "a@example.com"}),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
    }
    let (status, _) = post(
        &router,
        "/enterprise-license-page/request-link",
        &["198.51.100.39"],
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
    assert_eq!(
        body["error"],
        "Too many instances are registered for this license. Please contact support@oneuptime.com."
    );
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

/// A signed-in master admin's session (`isAuthorizedMasterAdminMiddleware`).
static ADMIN: LazyLock<Header> = LazyLock::new(|| {
    Identities::new()
        .master_admin()
        .unwrap_or(("authorization", "no session"))
});
const INSTANCE: &str = "6f1c2b9e-0c55-4e0e-9a3d-3f6f8a1b2c4d";

async fn send(
    router: &Router,
    method: Method,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut request = Request::builder().method(method).uri(path);
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    let body = match body {
        Some(json) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(json.to_string())
        }
        None => Body::empty(),
    };
    let response = router.clone().oneshot(request.body(body)?).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

/// A signing key and the key ring that trusts it.
fn signing_key() -> Result<(Arc<Ed25519KeyPair>, TrustedLicenseKeyRing), Box<dyn std::error::Error>>
{
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new()).map_err(|_| "pkcs8")?;
    let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).map_err(|_| "key pair")?;
    let raw: [u8; 32] = key_pair.public_key().as_ref().try_into()?;
    let mut ring = TrustedLicenseKeyRing::empty();
    ring.insert_verified_pem(
        &compute_ed25519_jwk_thumbprint(&raw),
        &encode_ed25519_spki_pem(&raw),
    )?;
    Ok((Arc::new(key_pair), ring))
}

fn instance(user_count: u64, emails: &[&str], counted: bool) -> StoredInstanceEntry {
    StoredInstanceEntry {
        instance_id: String::new(),
        user_count,
        user_email_hashes: emails.iter().map(ToString::to_string).collect(),
        last_seen_at: Utc::now(),
        is_counted_towards_usage: counted,
    }
}

#[tokio::test]
async fn the_license_server_answers_only_on_the_cloud() -> TestResult {
    let (_, router) = server_with(vec![record("K", 0)], false, None);
    let routes = [
        (Method::GET, "/enterprise-license/id-K/active-usage", None),
        (
            Method::POST,
            "/enterprise-license/validate",
            Some(json!({"licenseKey": "K", "instanceId": INSTANCE})),
        ),
        (
            Method::POST,
            "/enterprise-license/report-user-count",
            Some(json!({"licenseKey": "K", "instanceId": INSTANCE, "userCount": 1})),
        ),
        (
            Method::POST,
            "/enterprise-license/id-K/offline-token",
            Some(json!({"instanceId": INSTANCE})),
        ),
        (
            Method::POST,
            "/enterprise-license/id-K/send-license-email",
            None,
        ),
        (
            Method::POST,
            "/enterprise-license/id-K/revoke-page-links",
            None,
        ),
        (
            Method::POST,
            "/enterprise-license-page/details",
            Some(json!({"token": "T"})),
        ),
        (
            Method::POST,
            "/enterprise-license-page/license-key",
            Some(json!({"token": "T"})),
        ),
        (
            Method::POST,
            "/enterprise-license-page/offline-token",
            Some(json!({"token": "T", "instanceId": INSTANCE})),
        ),
        (
            Method::POST,
            "/enterprise-license-page/request-link",
            Some(json!({"email": "a@example.com"})),
        ),
    ];
    for (method, path, body) in routes {
        let (status, _) = send(&router, method, path, &[*ADMIN], body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn operator_routes_need_a_master_admin_and_a_known_license() -> TestResult {
    let (key, _) = signing_key()?;
    let (_, router) = server_with(vec![record("K", 0)], true, Some(key));
    let routes = [
        (Method::GET, "active-usage", None),
        (
            Method::POST,
            "offline-token",
            Some(json!({"instanceId": INSTANCE})),
        ),
        (Method::POST, "send-license-email", None),
        (Method::POST, "revoke-page-links", None),
    ];
    for (method, action, body) in routes {
        let known = format!("/enterprise-license/id-K/{action}");
        let (status, _) = send(&router, method.clone(), &known, &[], body.clone()).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{action}");
        let unknown = format!("/enterprise-license/id-nobody/{action}");
        let (status, _) = send(&router, method, &unknown, &[*ADMIN], body).await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{action}");
    }
    Ok(())
}

#[tokio::test]
async fn active_usage_counts_each_user_once_across_counted_instances() -> TestResult {
    let mut license = record("K", 0);
    license
        .instances
        .insert("a".to_string(), instance(3, &[], true));
    license
        .instances
        .insert("b".to_string(), instance(5, &[], false));
    let (state, router) = server(vec![license]);
    let admin = [*ADMIN];
    let usage = || {
        send(
            &router,
            Method::GET,
            "/enterprise-license/id-K/active-usage",
            &admin,
            None,
        )
    };

    // Without user hashes, the counted instances' own counts add up.
    let (status, body) = usage().await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["aggregatedUserCount"], 3);
    assert_eq!(body["instances"].as_array().map(Vec::len), Some(2));

    // With them, each counted user once; the hashes never leave the server.
    if let Some(license) = state.licenses.write().get_mut("id-K") {
        license
            .instances
            .insert("a".to_string(), instance(3, &["h1", "h2"], true));
        license
            .instances
            .insert("c".to_string(), instance(2, &["h2"], true));
        license
            .instances
            .insert("b".to_string(), instance(5, &["h3"], false));
    }
    let (_, body) = usage().await?;
    assert_eq!(body["aggregatedUserCount"], 2);
    assert!(!body.to_string().contains("h1"));
    Ok(())
}

#[tokio::test]
async fn validation_registers_no_instance_past_the_cap() -> TestResult {
    let (_, router) = server(vec![record("FULL", MAX_INSTANCES_PER_LICENSE)]);
    let validate = |instance: &str| json!({"licenseKey": "FULL", "instanceId": instance});
    let (status, body) = post(
        &router,
        "/enterprise-license/validate",
        &["198.51.100.30"],
        validate("one-too-many"),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "Too many instances are registered for this license. Please contact support@oneuptime.com."
    );
    let (status, body) = post(
        &router,
        "/enterprise-license/validate",
        &["198.51.100.30"],
        validate("instance-3"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["licenseToken"], Value::Null);
    Ok(())
}

#[tokio::test]
async fn usage_reports_name_a_license_and_earn_no_token_once_it_expired() -> TestResult {
    let (key, _) = signing_key()?;
    let mut expired = record("OLD", 0);
    expired.expires_at = Utc::now() - ChronoDuration::days(1);
    let (_, router) = server_with(vec![expired], true, Some(key));
    let report =
        |license: &str| json!({"licenseKey": license, "instanceId": "i-1", "userCount": 2});

    let (status, body) = post(
        &router,
        "/enterprise-license/report-user-count",
        &["198.51.100.40"],
        report("OLD"),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["aggregatedUserCount"], 2);
    assert_eq!(body["licenseToken"], Value::Null);

    // An unknown key is invalid, 150 times per key and address.
    for _ in 0..150 {
        let (status, _) = post(
            &router,
            "/enterprise-license/report-user-count",
            &["198.51.100.41"],
            report("NOPE"),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    let (status, _) = post(
        &router,
        "/enterprise-license/report-user-count",
        &["198.51.100.41"],
        report("NOPE"),
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    Ok(())
}

#[tokio::test]
async fn an_offline_token_is_signed_for_one_instance() -> TestResult {
    let (key, ring) = signing_key()?;
    let mut branded = record("W", 0);
    branded.can_be_white_labelled = true;
    let (state, router) = server_with(vec![record("K", 0), branded], true, Some(key));
    let issue = |license: &str, instance_id: &str| {
        let path = format!("/enterprise-license/id-{license}/offline-token");
        let body = json!({"instanceId": instance_id});
        let router = router.clone();
        async move { send(&router, Method::POST, &path, &[*ADMIN], Some(body)).await }
    };

    let (status, body) = issue("K", "not-a-uuid").await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "instanceId must be a valid UUID");

    for (license, white_label) in [("K", None), ("W", Some(true))] {
        let (status, body) = issue(license, INSTANCE).await?;
        assert_eq!(status, StatusCode::OK);
        let token = body["licenseToken"].as_str().ok_or("no token")?;
        let (_, claims) = verify_license_token(token, &ring, Some(INSTANCE))?;
        assert_eq!(claims.instance_id.as_deref(), Some(INSTANCE));
        assert_eq!(claims.can_be_white_labelled, white_label);
    }
    let logged = state
        .licenses
        .read()
        .get("id-K")
        .map(|license| license.activity_log.clone());
    assert_eq!(
        logged,
        Some(vec![format!("OfflineTokenIssued:instance={INSTANCE}")])
    );

    Ok(())
}

#[tokio::test]
async fn license_emails_are_logged_and_page_links_revoked_once() -> TestResult {
    let mut license = record("K", 0);
    license.portal_tokens = HashMap::from([
        (LicenseServerRateLimiter::hash_key("live"), false),
        (LicenseServerRateLimiter::hash_key("dead"), true),
    ]);
    let (state, router) = server(vec![license]);

    let (status, body) = send(
        &router,
        Method::POST,
        "/enterprise-license/id-K/send-license-email",
        &[*ADMIN],
        None,
    )
    .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({"sent": true})));
    let (status, body) = send(
        &router,
        Method::POST,
        "/enterprise-license/id-K/revoke-page-links",
        &[*ADMIN],
        None,
    )
    .await?;
    assert_eq!((status, body), (StatusCode::OK, json!({"revokedCount": 1})));

    let guard = state.licenses.read();
    let license = guard.get("id-K").ok_or("license")?;
    assert_eq!(license.activity_log, vec!["LicenseEmailSent".to_string()]);
    assert!(license.portal_tokens.values().all(|revoked| *revoked));
    Ok(())
}

#[tokio::test]
async fn the_license_page_opens_only_with_a_live_link() -> TestResult {
    let (key, ring) = signing_key()?;
    let mut license = record("K", 0);
    license.portal_tokens = HashMap::from([
        (LicenseServerRateLimiter::hash_key("live"), false),
        (LicenseServerRateLimiter::hash_key("dead"), true),
    ]);
    let (_, router) = server_with(vec![license], true, Some(key));
    let page = |action: &str, body: Value| {
        let path = format!("/enterprise-license-page/{action}");
        let router = router.clone();
        async move { post(&router, &path, &["198.51.100.50"], body).await }
    };

    for token in ["dead", "unknown"] {
        for action in ["details", "license-key"] {
            let (status, body) = page(action, json!({"token": token})).await?;
            assert_eq!(status, StatusCode::NOT_FOUND, "{action}");
            assert_eq!(body["error"], "Not found");
        }
        let (status, _) = page(
            "offline-token",
            json!({"token": token, "instanceId": INSTANCE}),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    let (status, body) = page("details", json!({"token": "live"})).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["companyName"], "Acme");
    let (_, body) = page("license-key", json!({"token": "live"})).await?;
    assert_eq!(body["licenseKey"], "K");

    let (status, body) = page("offline-token", json!({"token": "live"})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "instanceId is required");
    let (status, body) = page(
        "offline-token",
        json!({"token": "live", "instanceId": "nope"}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "instanceId must be a valid UUID");
    let (status, body) = page(
        "offline-token",
        json!({"token": "live", "instanceId": INSTANCE}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    let token = body["licenseToken"].as_str().ok_or("no token")?;
    assert!(verify_license_token(token, &ring, Some(INSTANCE)).is_ok());
    Ok(())
}

#[tokio::test]
async fn the_license_page_shares_one_budget_per_link_and_address() -> TestResult {
    let (_, router) = server(Vec::new());
    let page = |action: &str, body: Value| {
        let path = format!("/enterprise-license-page/{action}");
        let router = router.clone();
        async move { post(&router, &path, &["198.51.100.60"], body).await }
    };
    for _ in 0..60 {
        let (status, _) = page("details", json!({"token": "guess"})).await?;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    for (action, body) in [
        ("details", json!({"token": "guess"})),
        ("license-key", json!({"token": "guess"})),
        (
            "offline-token",
            json!({"token": "guess", "instanceId": INSTANCE}),
        ),
    ] {
        let (status, _) = page(action, body).await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS, "{action}");
    }
    Ok(())
}

#[tokio::test]
async fn the_license_client_is_self_hosted_and_for_master_admins() -> TestResult {
    let (cloud, _) = server(Vec::new());
    let cloud_client = build_license_client_router(cloud, Identities::new().auth());
    for path in ["/global-config/license", "/global-config/license/refresh"] {
        let (status, _) = send(
            &cloud_client,
            Method::POST,
            path,
            &[*ADMIN],
            Some(json!({"licenseKey": "K"})),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }

    let (state, _) = server_with(Vec::new(), false, None);
    let client = build_license_client_router(Arc::clone(&state), Identities::new().auth());
    let (status, body) = send(
        &client,
        Method::POST,
        "/global-config/license/refresh",
        &[],
        None,
    )
    .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(body["message"], "Unauthorized: Access token is required.");
    let (status, body) = send(
        &client,
        Method::POST,
        "/global-config/license",
        &[*ADMIN],
        Some(json!({"licenseToken": "a.b.c"})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["license"]["status"], "missing");
    assert_eq!(state.client_stored_token.read().as_deref(), Some("a.b.c"));
    Ok(())
}

/// What the license server and the license client refuse, in Node's words
/// (`EnterpriseLicenseAPI`, `LicenseClientAPI`): a thrown `BadDataException`,
/// `400 {"error"}`.
#[tokio::test]
async fn license_refusals_read_as_nodes() -> TestResult {
    let (_, router) = server(vec![record("K", 0)]);
    for (path, body, message) in [
        (
            "/enterprise-license/validate",
            json!({"instanceId": INSTANCE}),
            "License key is required",
        ),
        (
            "/enterprise-license/validate",
            json!({"licenseKey": "NOPE", "instanceId": INSTANCE}),
            "License key is invalid",
        ),
        (
            "/enterprise-license/report-user-count",
            json!({"licenseKey": "  ", "instanceId": INSTANCE, "userCount": 1}),
            "License key is required",
        ),
        (
            "/enterprise-license/report-user-count",
            json!({"licenseKey": "NOPE", "instanceId": INSTANCE, "userCount": 1}),
            "License key is invalid",
        ),
    ] {
        let (status, answer) = post(&router, path, &["198.51.100.90"], body).await?;
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, json!({ "error": message })),
            "{path}"
        );
    }
    // A report's key is read trimmed.
    let (status, _) = post(
        &router,
        "/enterprise-license/report-user-count",
        &["198.51.100.91"],
        json!({"licenseKey": " K ", "instanceId": INSTANCE, "userCount": 1}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);

    let (state, _) = server_with(Vec::new(), false, None);
    let client = build_license_client_router(state, Identities::new().auth());
    for (body, message) in [
        (
            json!({"licenseKey": "K", "licenseToken": "a.b.c"}),
            "Send either a license key (online activation) or a license token (offline activation), not both.",
        ),
        (
            json!({"licenseKey": " "}),
            "License key is required. To activate an installation that cannot reach oneuptime.com, paste a signed license token instead.",
        ),
    ] {
        let (status, answer) = send(
            &client,
            Method::POST,
            "/global-config/license",
            &[*ADMIN],
            Some(body),
        )
        .await?;
        assert_eq!(
            (status, answer),
            (StatusCode::BAD_REQUEST, json!({ "error": message }))
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_license_with_under_a_second_left_is_handed_no_token() -> TestResult {
    let (key, _) = signing_key()?;
    let mut lapsing = record("LAPSING", 0);
    // Node counts the whole seconds left, so under one is already expired.
    lapsing.expires_at = Utc::now() + ChronoDuration::milliseconds(900);
    lapsing.portal_tokens = HashMap::from([(LicenseServerRateLimiter::hash_key("live"), false)]);
    let (state, router) = server_with(vec![lapsing], true, Some(key));
    let expired_offline =
        "This license has expired or has no expiry date. Renew it before issuing an offline license token.";

    // Validation refuses it before registering anything.
    let (status, body) = post(
        &router,
        "/enterprise-license/validate",
        &["198.51.100.70"],
        json!({"licenseKey": "LAPSING", "instanceId": INSTANCE}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], "License key has expired");
    let registered = |state: &LicenseApiState| {
        state
            .licenses
            .read()
            .get("id-LAPSING")
            .map(|license| license.instances.len())
    };
    assert_eq!(registered(&state), Some(0));

    // A usage report is still taken, and answered without a token.
    let (status, body) = post(
        &router,
        "/enterprise-license/report-user-count",
        &["198.51.100.70"],
        json!({"licenseKey": "LAPSING", "instanceId": INSTANCE, "userCount": 4}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["licenseToken"], Value::Null);
    assert_eq!(registered(&state), Some(1));

    // Neither the operator nor the license page can issue an offline token.
    let (status, body) = send(
        &router,
        Method::POST,
        "/enterprise-license/id-LAPSING/offline-token",
        &[*ADMIN],
        Some(json!({"instanceId": INSTANCE})),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], expired_offline);
    let (status, body) = post(
        &router,
        "/enterprise-license-page/offline-token",
        &["198.51.100.70"],
        json!({"token": "live", "instanceId": INSTANCE}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], expired_offline);
    Ok(())
}

#[tokio::test]
async fn offline_tokens_bind_the_instance_id_as_the_installation_stores_it() -> TestResult {
    let (key, ring) = signing_key()?;
    let mut license = record("K", 0);
    license.portal_tokens = HashMap::from([(LicenseServerRateLimiter::hash_key("live"), false)]);
    let (_, router) = server_with(vec![license], true, Some(key));
    let operator = |instance_id: &str| {
        let body = json!({"instanceId": instance_id});
        let router = router.clone();
        async move {
            send(
                &router,
                Method::POST,
                "/enterprise-license/id-K/offline-token",
                &[*ADMIN],
                Some(body),
            )
            .await
        }
    };
    let page = |instance_id: &str| {
        let body = json!({"token": "live", "instanceId": instance_id});
        let router = router.clone();
        async move {
            post(
                &router,
                "/enterprise-license-page/offline-token",
                &["198.51.100.80"],
                body,
            )
            .await
        }
    };

    // Padded or upper-cased, it is the installation's lower-case id.
    let written = format!(" {}\t", INSTANCE.to_uppercase());
    for (status, body) in [operator(&written).await?, page(&written).await?] {
        assert_eq!(status, StatusCode::OK);
        let token = body["licenseToken"].as_str().ok_or("no token")?;
        let (_, claims) = verify_license_token(token, &ring, Some(INSTANCE))?;
        assert_eq!(claims.instance_id.as_deref(), Some(INSTANCE));
    }

    // Other spellings of a UUID are no installation's id.
    for spelling in [
        "6f1c2b9e0c554e0e9a3d3f6f8a1b2c4d",
        "{6f1c2b9e-0c55-4e0e-9a3d-3f6f8a1b2c4d}",
        "urn:uuid:6f1c2b9e-0c55-4e0e-9a3d-3f6f8a1b2c4d",
        "6f1c2b9e-0c55-4e0e-9a3d-3f6f8a1b2c4g",
    ] {
        assert_eq!(
            operator(spelling).await?.0,
            StatusCode::BAD_REQUEST,
            "{spelling}"
        );
        assert_eq!(
            page(spelling).await?.0,
            StatusCode::BAD_REQUEST,
            "{spelling}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_license_page_link_self_serves_at_most_ten_installations() -> TestResult {
    let (key, _) = signing_key()?;
    let mut license = record("K", 0);
    license.portal_tokens = HashMap::from([(LicenseServerRateLimiter::hash_key("live"), false)]);
    // One installation already has a token, issued by an operator.
    license
        .activity_log
        .push("OfflineTokenIssued:instance=00000000-0000-4000-8000-000000000000".to_string());
    let (state, router) = server_with(vec![license], true, Some(key));
    let installation = |n: usize| format!("00000000-0000-4000-8000-{n:012}");
    let issue = |instance_id: String| {
        let router = router.clone();
        async move {
            post(
                &router,
                "/enterprise-license-page/offline-token",
                &["198.51.100.90"],
                json!({"token": "live", "instanceId": instance_id}),
            )
            .await
        }
    };

    for n in 1..10 {
        let (status, _) = issue(installation(n)).await?;
        assert_eq!(status, StatusCode::OK, "installation {n}");
    }
    let (status, body) = issue(installation(10)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        body["error"],
        "This license has offline license tokens for 10 installations already. To add another installation, write to sales@oneuptime.com."
    );
    // An installation that has one is served again, as often as it asks.
    let (status, _) = issue(installation(0)).await?;
    assert_eq!(status, StatusCode::OK);
    let issued = state
        .licenses
        .read()
        .get("id-K")
        .map(|license| license.activity_log.len());
    assert_eq!(issued, Some(11));
    Ok(())
}

#[tokio::test]
async fn without_a_signing_key_no_offline_token_is_issued() -> TestResult {
    let mut license = record("K", 0);
    license.portal_tokens = HashMap::from([(LicenseServerRateLimiter::hash_key("live"), false)]);
    let (state, router) = server(vec![license]);
    let unavailable = "Offline license tokens need EdDSA license signing, which is not configured on this server: ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY is not set. Set ENTERPRISE_LICENSE_SIGNING_PRIVATE_KEY to an Ed25519 key that this release trusts.";

    // The operator is told so before any license is looked up...
    for license in ["id-K", "id-nobody"] {
        let (status, body) = send(
            &router,
            Method::POST,
            &format!("/enterprise-license/{license}/offline-token"),
            &[*ADMIN],
            Some(json!({"instanceId": INSTANCE})),
        )
        .await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{license}");
        assert_eq!(body["error"], unavailable);
    }
    // ...and so is the license page, which records no installation for it.
    let (status, body) = post(
        &router,
        "/enterprise-license-page/offline-token",
        &["198.51.100.95"],
        json!({"token": "live", "instanceId": INSTANCE}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(body["error"], unavailable);
    let recorded = state
        .licenses
        .read()
        .get("id-K")
        .map(|license| license.activity_log.len());
    assert_eq!(recorded, Some(0));
    Ok(())
}
